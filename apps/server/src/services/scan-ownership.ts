import { basename, relative } from "node:path";
import { AppError } from "../../../../packages/core/src/contracts";
import { identifyFromNames, identifyFromUrl } from "../../../../packages/core/src/identify";
import { listArchive } from "../../../../packages/core/src/archive/list";
import type { ScanOwnership, ScanOwnershipDecision, ScanOwnershipTarget } from "../../../../packages/core/src/scan-ownership";
import { sha256Text } from "../util";
import type { Repo } from "../db/repo";
import { assetFilenameFamily } from "./asset-ownership";
import { scannedFileOf } from "./scan";
import type { PreviewRow } from "./scanpreview";

const label = (path: string) => basename(path).replace(/\.[^.]+$/, "").trim().slice(0, 300) || basename(path);
const localTarget = (previewId: number, key: string, title: string): ScanOwnershipTarget =>
  ({ kind: "local", key: "scan-preview-" + previewId + "-" + sha256Text(key), title });
const invalid = (message: string) => new AppError("INVALID_INPUT", message, 400);
const conflict = (message: string) => new AppError("CONFLICT", message, 409);

function existingTarget(repo: Repo, id: number): ScanOwnershipTarget {
  const item = repo.itemRow(id);
  if (!item || item.status === "trashed") throw conflict("目标条目已变化，请重新选择");
  return { kind: "existing", itemId: item.id, title: item.title, boothId: item.source_site === "booth" ? item.source_item_id : null };
}

function sourceTarget(repo: Repo, id: string, title: string): ScanOwnershipTarget {
  const item = repo.getItemBySource("booth", id);
  return item?.status !== "trashed" && item ? existingTarget(repo, item.id) : { kind: "booth", boothId: id, title };
}

/** Freeze proposed associations before any assets can be registered. */
export function planScanOwnership(repo: Repo, previewId: number, root: string, rows: PreviewRow[]): void {
  const files = rows.filter((row) => row.change === "new" || row.change === "duplicate_suspected" || row.change === "changed");
  const parsed = files.map((row) => {
    if (!row.assetId) {
      const registered = repo.getAssetByPathNorm(row.path_norm);
      if (registered) { row.assetId = registered.id; row.itemId = registered.item_id; }
    }
    const parts = relative(root, row.path).split(/[\\/]/);
    const name = parts.pop() || basename(row.path);
    // A scan started inside a product folder can still use its name as a review hint.
    const ancestors = [basename(root), ...parts];
    const fromFile = identifyFromNames([name]).candidates;
    const fromFolder = identifyFromNames(ancestors).candidates;
    const family = assetFilenameFamily(name);
    const directoryFamily = family ? row.path_norm.slice(0, row.path_norm.lastIndexOf("/") + 1) + family : null;
    return { row, name, ancestors, fromFile, fromFolder, family, directoryFamily };
  });
  const frequencies = new Map<string, number>();
  for (const entry of parsed) {
    const key = entry.directoryFamily;
    if (key && !entry.row.itemId) frequencies.set(key, (frequencies.get(key) ?? 0) + 1);
  }
  const targets = new Map<string, ScanOwnershipTarget>();
  for (const entry of parsed) {
    const { row, name, ancestors, fromFile, fromFolder, family, directoryFamily } = entry;
    let ownership: ScanOwnership;
    if (row.itemId && row.assetId) {
      const item = repo.itemRow(row.itemId);
      const target: ScanOwnershipTarget = targets.get("item:" + row.itemId) ?? {
        kind: "existing", itemId: row.itemId, title: item?.title ?? "条目 #" + row.itemId,
        boothId: item?.source_site === "booth" ? item.source_item_id : null,
      };
      targets.set("item:" + row.itemId, target);
      ownership = { group: "item:" + row.itemId, proposed: target, evidence: ["库内已登记的归属"], review: false, editable: false };
    } else {
      const ids = [...new Set([...fromFile, ...fromFolder].map((candidate) => candidate.itemId))];
      const product = ids.length === 1 ? ids[0] : undefined;
      const common = directoryFamily && (frequencies.get(directoryFamily) ?? 0) > 1;
      const trusted = product && fromFile.length === 1 && fromFile[0].confidence >= 0.9;
      const group = product ? "booth:" + product : common ? "family:" + directoryFamily : "file:" + row.path_norm;
      const evidence = [
        ...fromFile.map((source) => "文件名商品号 " + source.itemId),
        ...fromFolder.map((source) => "目录名商品号 " + source.itemId),
        ...(common && family ? ["同目录文件名前缀 " + family] : []),
      ];
      if (ids.length > 1) evidence.push("检测到多个商品号，请核对");
      if (!evidence.length) evidence.push("按单个文件建条目");
      const title = product ? label(ancestors.find((part) => part.includes(product)) ?? name) : common && family ? family : label(name);
      const target = targets.get(group) ?? (product ? sourceTarget(repo, product, title) : localTarget(previewId, group, title));
      targets.set(group, target);
      ownership = { group, proposed: target, evidence, review: (ids.length > 0 && !trusted) || (!product && !!common), editable: true };
    }
    row.detail = { ...(row.detail as object | undefined), ownership };
  }
}

export function readScanOwnership(detail: string | null): ScanOwnership | undefined {
  return detail ? (JSON.parse(detail) as { ownership?: ScanOwnership } | null)?.ownership : undefined;
}

export function findScanOwnershipItem(repo: Repo, target: ScanOwnershipTarget): number | null {
  if (target.kind === "existing") {
    const current = existingTarget(repo, target.itemId);
    if (current.kind !== "existing" || current.boothId !== target.boothId) throw conflict("目标商品来源已变化");
    return target.itemId;
  }
  const item = target.kind === "booth"
    ? repo.getItemBySource("booth", target.boothId)
    : repo.getItemByUid(target.key);
  if (item?.status === "trashed") throw conflict("目标条目已在回收站");
  if (target.kind === "local" && item && item.source_site !== "local") throw conflict("目标商品来源已变化");
  return item?.id ?? null;
}

export function createScanOwnershipItem(repo: Repo, target: Exclude<ScanOwnershipTarget, { kind: "existing" }>, confirmed: boolean): number {
  if (target.kind === "local") return repo.createItem({ uid: target.key, title: target.title, source_site: "local", status: "inbox" }).id;
  const url = "https://booth.pm/ja/items/" + target.boothId;
  return repo.createItem({
    title: target.title, source_site: "booth", source_item_id: target.boothId,
    source_url: url, canonical_url: url, id_confidence: confirmed ? 100 : 0.9,
    id_match_method: confirmed ? "manual" : "filename", status: "active",
  }).id;
}

export function saveScanOwnership(repo: Repo, previewId: number, keys: string[], decision: ScanOwnershipDecision): number {
  return repo.connection.transaction(() => {
    if (!canEditScanPreview(repo, previewId, repo.getScanPreview(previewId)?.state)) throw conflict("此预览当前不可编辑");
    const select = repo.connection.prepare("SELECT id,path,detail_json FROM scan_preview_items WHERE preview_id=? AND item_key=? AND applied=0 AND change IN ('new','duplicate_suspected')");
    const update = repo.connection.prepare("UPDATE scan_preview_items SET detail_json=json_set(detail_json,'$.ownership.confirmed',json(?)) WHERE id=?");
    const title = "title" in decision && typeof decision.title === "string" ? decision.title.trim() : "";
    if (title.length > 300 || title.includes("\0")) throw invalid("商品名称最多 300 个字符");
    let target: ScanOwnershipTarget | undefined;
    if (decision.action === "existing") target = existingTarget(repo, decision.itemId);
    else if (decision.action === "booth") {
      const found = identifyFromUrl(decision.reference);
      if (!found) throw invalid("请输入 BOOTH 商品链接或商品号");
      target = sourceTarget(repo, found.itemId, title || "BOOTH #" + found.itemId);
    } else if (decision.action === "merge") {
      if (!title) throw invalid("请输入合并后的商品名称");
      target = localTarget(previewId, "merge:" + JSON.stringify([...keys].sort()), title);
    }
    for (const key of keys) {
      const row = select.get(previewId, key) as { id: number; path: string; detail_json: string | null } | undefined;
      const ownership = row && readScanOwnership(row.detail_json);
      if (!row || !ownership?.editable) throw conflict("选中的文件已变化，请刷新扫描预览");
      const chosen = target ?? (decision.action === "separate" ? localTarget(previewId, "separate:" + key, label(row.path)) : ownership.proposed);
      update.run(JSON.stringify(chosen), row.id);
    }
    return keys.length;
  }).immediate();
}

export function canEditScanPreview(repo: Repo, id: number, state: string | undefined): boolean {
  return state === "ready" || state === "partial" || (["applied", "partially_applied"].includes(state ?? "") && repo.scanPreviewItemCounts(id).ownershipTotal > 0);
}

export async function scanOwnershipPackageEvidence(repo: Repo, previewId: number, key: string): Promise<string[]> {
  const row = repo.connection.prepare("SELECT path,asset_id,container,size,mtime FROM scan_preview_items WHERE preview_id=? AND item_key=? AND change IN ('new','duplicate_suspected','changed')")
    .get(previewId, key) as { path: string; asset_id: number | null; container: string | null; size: number; mtime: string } | undefined;
  if (!row) throw new AppError("NOT_FOUND", "扫描文件不存在", 404);
  const current = scannedFileOf(row.path);
  if (!current || current.size !== row.size || current.mtime !== row.mtime) throw conflict("文件已变化，请重新扫描");
  const cached = row.asset_id ? repo.getArchiveEntries(row.asset_id, 20) : [];
  const entries = cached.length ? cached : ["zip", "rar", "7z"].includes(row.container ?? "")
    ? (await listArchive(row.path, { maxEntries: 60, metadataOnly: true, maxMetadataBytes: 4 * 1024 * 1024, timeoutMs: 2500 })).entries : [];
  const files = entries.filter((entry) => !entry.isDir).map((entry) => String(entry.path));
  return [...files.filter((path) => /\.unitypackage$/i.test(path)), ...files.filter((path) => !/\.unitypackage$/i.test(path))].slice(0, 6);
}
