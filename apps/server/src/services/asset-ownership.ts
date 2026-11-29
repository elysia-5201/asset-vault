import { createHash } from "node:crypto";
import { AppError, type AssetRow, type ItemRow } from "../../../../packages/core/src/contracts";
import type { OwnershipCandidate, OwnershipReport, OwnershipResult, OwnershipSelection } from "../../../../packages/core/src/asset-ownership";
import { parseBoothUrl } from "../../../../packages/core/src/source/booth";
import type { Repo } from "../db/repo";
import { applyCategoryEvidence } from "./categories";
import { refreshCachedItemAvatars } from "./match";
import { recordUndo, type UndoChange } from "./undo";

const PAGE_SIZE = 24;
const MAX_FILES = 100;
const basename = (path: string) => path.split(/[\\/]/).pop() ?? path;
const marks = (ids: number[]) => ids.map(() => "?").join(",");
const conflict = (message: string) => new AppError("CONFLICT", message, 409);
const invalid = (message: string) => new AppError("INVALID_INPUT", message, 400);

export function assetFilenameFamily(path: string): string | null {
  const stem = basename(path).normalize("NFKC").toLowerCase().replace(/\.[^.]+$/, "");
  const family = /^[a-z][a-z0-9]{2,}/.exec(stem)?.[0];
  return family && !/^(?:asset|backup|bundle|download|model|package|part|prefab|readme|texture|unity|version|v\d+)\d*$/.test(family) ? family : null;
}

function ownershipRevision(item: ItemRow, assets: AssetRow[]): string {
  return createHash("sha256").update(JSON.stringify([item.id, item.uid, item.title, item.source_item_id,
    assets.map((asset) => [asset.id, asset.path_norm, asset.size, asset.mtime, asset.status, asset.sha256])])).digest("hex");
}

export function inspectOwnership(repo: Repo, offset: number, itemQuery = ""): OwnershipReport {
  const db = repo.connection;
  const query = itemQuery.trim();
  const rows = db.prepare(`SELECT i.* FROM items i JOIN (
    SELECT item_id FROM assets WHERE status<>'trashed' GROUP BY item_id HAVING COUNT(*)>1
  ) a ON i.id=a.item_id WHERE i.status<>'trashed' AND (?='' OR instr(lower(i.title),lower(?))>0 OR CAST(i.id AS TEXT)=?)
    ORDER BY i.id LIMIT ? OFFSET ?`).all(query, query, query, PAGE_SIZE + 1, offset) as ItemRow[];
  const candidates: OwnershipCandidate[] = [];
  const sample = db.prepare(`SELECT rel_path AS path FROM asset_units WHERE asset_id=? AND rel_path<>'' ORDER BY id LIMIT 2`);
  const packages = db.prepare(`SELECT entry_path AS path FROM archive_entries WHERE asset_id=? AND LOWER(entry_path) LIKE '%.unitypackage' ORDER BY entry_path LIMIT 2`);
  const entries = db.prepare("SELECT entry_path AS path FROM archive_entries WHERE asset_id=? AND is_dir=0 ORDER BY entry_path LIMIT 2");
  for (const item of rows.slice(0, PAGE_SIZE)) {
    const assets = repo.listAssets(item.id);
    const families = assets.map((asset) => assetFilenameFamily(asset.path));
    const counts = new Map<string, number>();
    for (const family of families) if (family) counts.set(family, (counts.get(family) ?? 0) + 1);
    if (!query && (counts.size < 2 || ![...counts.values()].some((count) => count > 1))) continue;
    candidates.push({
      itemId: item.id, title: item.title, sourceUrl: item.source_url,
      revision: ownershipRevision(item, assets), assetCount: assets.length,
      files: assets.slice(0, MAX_FILES).map((asset, i) => {
        const paths = [...sample.all(asset.id), ...packages.all(asset.id)] as { path: string }[];
        if (!paths.length) paths.push(...entries.all(asset.id) as { path: string }[]);
        const avatars = repo.listAssetAvatars(asset.id);
        return { assetId: asset.id, name: basename(asset.path), path: asset.path, family: families[i] ?? null,
          evidence: [...new Set(paths.map((row) => row.path))].slice(0, 2),
          avatars: [...new Set<string>(avatars.map((row) => row.name))].slice(0, 8) };
      }),
    });
  }
  return { candidates, nextOffset: rows.length > PAGE_SIZE ? offset + PAGE_SIZE : null };
}

function destinationItem(repo: Repo, destination: OwnershipSelection["destination"]): { item: ItemRow; created: boolean } {
  if ("itemId" in destination) {
    const item = repo.itemRow(destination.itemId);
    if (!item || item.status === "trashed") throw new AppError("NOT_FOUND", "目标条目不存在", 404);
    return { item, created: false };
  }
  const source = destination.boothUrl ? parseBoothUrl(destination.boothUrl) : null;
  if (destination.boothUrl && !source) throw invalid("请输入有效的 BOOTH 商品链接");
  if (source) {
    const existing = repo.getItemBySource("booth", source.itemId);
    if (existing) throw conflict("BOOTH 商品已关联到条目 #" + existing.id + "，请选用已有条目");
  }
  return { created: true, item: repo.createItem({
    title: destination.title, source_site: source ? "booth" : "local", source_item_id: source?.itemId,
    source_url: source?.canonicalUrl, canonical_url: source?.canonicalUrl,
    id_confidence: source ? 100 : undefined, id_match_method: source ? "manual" : undefined,
    shop_name: destination.shopName, category_name: destination.categoryName, status: "active",
  }) };
}

type RecordRow = Record<string, unknown>;
const pick = (row: RecordRow, columns: string[]) => Object.fromEntries(columns.map((key) => [key, row[key]]));
const avatarColumns = ["match", "confidence", "evidence", "source"];

export function applyOwnershipSplit(repo: Repo, selection: OwnershipSelection): OwnershipResult {
  const db = repo.connection;
  return db.transaction(() => {
    const source = repo.itemRow(selection.itemId);
    if (!source || source.status === "trashed") throw new AppError("NOT_FOUND", "原条目不存在", 404);
    const assets = repo.listAssets(source.id);
    if (ownershipRevision(source, assets) !== selection.revision) throw conflict("原条目的文件已变化，请刷新体检结果");
    const selected = new Set(selection.assetIds);
    if (!selected.size || selected.size === assets.length || selected.size > MAX_FILES || selection.assetIds.some((id) => !assets.some((asset) => asset.id === id))) {
      throw invalid("请选择要拆分的文件，并在原条目保留至少一个文件");
    }
    const ids = [...selected];
    const ph = marks(ids);
    const { item: target, created } = destinationItem(repo, selection.destination);
    if (source.id === target.id) throw invalid("请选择另一个目标条目");
    const running = db.prepare(`SELECT 1 FROM index_tasks WHERE asset_id IN (${ph}) AND state IN ('queued','running','waiting_retry') LIMIT 1`).get(...ids)
      || db.prepare("SELECT 1 FROM jobs WHERE item_id IN (?,?) AND state NOT IN ('done','failed','cancelled','abandoned') LIMIT 1").get(source.id, target.id);
    if (running) throw conflict("相关素材正在处理，请等索引或导入任务结束后再拆分");
    if (db.prepare(`SELECT 1 FROM loadout_items WHERE item_id=? AND deleted_at IS NULL AND
        CASE WHEN json_valid(package_pin_json) THEN json_extract(package_pin_json,'$.assetId') END IN (${ph}) LIMIT 1`).get(source.id, ...ids)) {
      throw conflict("选中的文件已被搭配方案锁定，请先在搭配中解除包锁定");
    }
    const plans = db.prepare(`SELECT DISTINCT h.id,h.status,h.version FROM import_plans h JOIN import_plan_items p ON p.plan_id=h.id
      WHERE p.asset_id IN (${ph}) AND h.status IN ('planned','ready','needs_confirmation','executing')`).all(...ids) as { id: number; status: string; version: number }[];
    if (plans.some((plan) => plan.status === "executing")) throw conflict("相关导入正在执行，请等执行结束");
    const links = db.prepare(`SELECT id,asset_a_id,asset_b_id FROM asset_version_links WHERE asset_a_id IN (${ph}) OR asset_b_id IN (${ph})`).all(...ids, ...ids) as { id: number; asset_a_id: number; asset_b_id: number }[];
    if (links.some((link) => !selected.has(link.asset_a_id) || !selected.has(link.asset_b_id))) throw conflict("所选文件有版本关系，请同时选择关联的文件");
    for (const assetId of ids) repo.assertAssetOwnerChange(assetId, target.id, { merge: true });

    const changes: UndoChange[] = [];
    const moveOwners = (table: "assets" | "asset_version_links" | "asset_version_link_history" | "project_imports", where: string, args: number[]) => {
      const rows = db.prepare(`SELECT id,item_id FROM ${table} WHERE ${where}`).all(...args) as { id: number; item_id: number }[];
      const update = db.prepare(`UPDATE ${table} SET item_id=? WHERE id=?`);
      for (const row of rows) {
        update.run(target.id, row.id);
        changes.push({ table, key: { id: row.id }, columns: ["item_id"], before: { item_id: row.item_id }, after: { item_id: target.id } });
      }
    };
    db.prepare(`UPDATE assets SET item_id=? WHERE id IN (${ph})`).run(target.id, ...ids);
    const assetColumns = ["item_id", "path", "status", "size", "mtime", "sha256"];
    for (const asset of assets.filter((file) => selected.has(file.id))) {
      const before = pick({ ...asset }, assetColumns);
      changes.push({ table: "assets", key: { id: asset.id }, columns: assetColumns, before, after: { ...before, item_id: target.id } });
    }
    db.prepare(`UPDATE asset_units SET item_id=? WHERE asset_id IN (${ph})`).run(target.id, ...ids);
    if (links.length) {
      const linkIds = links.map((link) => link.id);
      moveOwners("asset_version_links", `id IN (${marks(linkIds)})`, linkIds);
      moveOwners("asset_version_link_history", `link_id IN (${marks(linkIds)})`, linkIds);
    }
    if (db.prepare(`SELECT 1 FROM project_imports a JOIN project_imports b ON a.project_id=b.project_id AND a.asset_id=b.asset_id
      WHERE a.item_id=? AND b.item_id=? AND a.asset_id IN (${ph}) LIMIT 1`).get(source.id, target.id, ...ids)) {
      throw conflict("目标条目已有同一文件的导入记录，请先核对工程记录");
    }
    moveOwners("project_imports", `item_id=? AND asset_id IN (${ph})`, [source.id, ...ids]);
    const refs = db.prepare(`SELECT project_id,guid,asset_id,file_path,scanned_at FROM project_refs WHERE item_id=? AND asset_id IN (${ph})`)
      .all(source.id, ...ids) as (RecordRow & { project_id: number; guid: string })[];
    const refColumns = ["asset_id", "file_path", "scanned_at"];
    for (const ref of refs) {
      if (db.prepare("SELECT 1 FROM project_refs WHERE project_id=? AND item_id=? AND guid=?").get(ref.project_id, target.id, ref.guid)) {
        throw conflict("目标条目在同一工程已有相同 GUID 的引用记录，请先核对工程记录");
      }
      db.prepare("UPDATE project_refs SET item_id=? WHERE project_id=? AND item_id=? AND guid=?").run(target.id, ref.project_id, source.id, ref.guid);
      const key = { project_id: ref.project_id, guid: ref.guid };
      const fields = pick(ref, refColumns);
      changes.push({ table: "project_refs", key: { ...key, item_id: target.id }, columns: refColumns, before: null, after: fields });
      changes.push({ table: "project_refs", key: { ...key, item_id: source.id }, columns: refColumns, before: fields, after: null });
    }
    for (const plan of plans) {
      const after = { status: "blocked", version: plan.version + 1 };
      db.prepare("UPDATE import_plans SET status=?,version=? WHERE id=?").run(after.status, after.version, plan.id);
      changes.push({ table: "import_plans", key: { id: plan.id }, columns: ["status", "version"], before: pick(plan, ["status", "version"]), after });
    }
    for (const item of [source, target]) {
      const before = new Map(repo.listItemAvatars(item.id).map((row) => [Number(row.avatar_id), pick(row, avatarColumns)]));
      refreshCachedItemAvatars(repo, item.id);
      const category = applyCategoryEvidence(repo, item.id);
      if (!category.ok) throw new Error("无法重算素材分类：" + category.error);
      const after = new Map(repo.listItemAvatars(item.id).map((row) => [Number(row.avatar_id), pick(row, avatarColumns)]));
      for (const id of new Set([...before.keys(), ...after.keys()])) {
        changes.push({ table: "item_avatars", key: { item_id: item.id, avatar_id: id }, columns: avatarColumns, before: before.get(id) ?? null, after: after.get(id) ?? null });
      }
      const columns = ["compat_declared_count", "updated_at", ...Object.keys(item).filter((key) => key.startsWith("cat_"))];
      const willRemove = created && item.id === target.id;
      if (willRemove) columns.push("status", "source_site", "source_item_id", "source_url", "canonical_url");
      const old = pick({ ...item }, columns);
      if (willRemove) Object.assign(old, { status: "trashed", source_site: "local", source_item_id: null, source_url: null, canonical_url: null });
      changes.push({ table: "items", key: { id: item.id }, columns, before: old, after: pick({ ...repo.itemRow(item.id) }, columns) });
    }
    const undoId = recordUndo(repo, { kind: "ownership_split", label: `拆分素材归属（${ids.length} 个文件）`, changes });
    if (!undoId) throw new Error("未能生成归属撤销记录");
    const keptAssetIds = assets.filter((asset) => !selected.has(asset.id)).map((asset) => asset.id);
    repo.logAudit("item.asset_ownership_split", "item", String(source.id), { assetIds: ids }, { itemId: target.id, keptAssetIds, undoId });
    const galleryJobId = created && target.source_site === "booth" && target.source_item_id
      ? repo.createJob("import_url", target.id, { ownershipGallery: { undoId, boothId: target.source_item_id } }).id
      : undefined;
    return { itemId: target.id, title: target.title, moved: ids.length, undoId, galleryJobId };
  }).immediate();
}
