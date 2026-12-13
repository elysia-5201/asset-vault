import { randomBytes } from "node:crypto";
import { lstat, opendir, realpath, stat } from "node:fs/promises";
import { isAbsolute, join, relative, sep } from "node:path";
import type { Repo } from "../db/repo";
import { AppError, type AssetRow } from "../../../../packages/core/src/contracts";
import { sha256FileChunked } from "../../../../packages/core/src/hash";
import { normalizePath } from "../../../../packages/core/src/pathnorm";
import { now } from "../util";
import { isSameRealDirectory } from "./fs-path";
import { recordUndo } from "./undo";

const MAX_ASSETS = 5000;
const MAX_CANDIDATES = 1000;
const MAX_ORPHAN_ENTRIES = 50_000;
const MAX_ORPHAN_FILES = 1000;
const MAX_VERIFY_BYTES = 4 * 1024 * 1024 * 1024;
const MAX_BATCH_VERIFY_BYTES = 8 * 1024 * 1024 * 1024;
const MAX_TOKENS = 32;
export type SafeCleanupView = "duplicates" | "unused";

export async function previewOrphanFiles(repo: Repo, rootId: number) {
  const root = (repo.listRoots() as { id: number; path: string; enabled?: number }[]).find((r) => r.id === rootId);
  if (!root || root.enabled === 0) throw new AppError("INVALID_INPUT", "请选择已启用的素材库目录", 400);
  const canonicalRoot = await realpath(root.path).catch(() => null);
  if (!canonicalRoot || !(await isSameRealDirectory(root.path, canonicalRoot))) {
    throw new AppError("CONFLICT", "素材库目录已变动或暂时无法访问", 409);
  }
  const files: { path: string; size: number }[] = [];
  const directories = [canonicalRoot];
  let scanned = 0;
  let complete = true;
  const deadline = Date.now() + 15_000;
  while (directories.length) {
    if (scanned >= MAX_ORPHAN_ENTRIES || files.length >= MAX_ORPHAN_FILES || Date.now() >= deadline) { complete = false; break; }
    const directory = directories.pop()!;
    const actualDirectory = await realpath(directory).catch(() => null);
    if (!actualDirectory || relative(directory, actualDirectory) !== "" || (directory !== canonicalRoot && !insideRoot(canonicalRoot, actualDirectory))) {
      complete = false;
      continue;
    }
    const entries = await opendir(directory).catch(() => null);
    if (!entries) {
      if (directory === canonicalRoot) throw new AppError("INVALID_INPUT", "无法读取素材库目录", 400);
      complete = false;
      continue;
    }
    try {
      for await (const entry of entries) {
        if (scanned >= MAX_ORPHAN_ENTRIES || files.length >= MAX_ORPHAN_FILES || Date.now() >= deadline) { complete = false; break; }
        scanned++;
        const path = join(directory, entry.name);
        if (entry.isDirectory()) { directories.push(path); continue; }
        if (!entry.isFile()) continue;
        const before = await lstat(path).catch(() => null);
        if (!before?.isFile() || before.isSymbolicLink()) { complete = false; continue; }
        const canonical = await realpath(path).catch(() => null);
        if (!canonical || relative(path, canonical) !== "" || !insideRoot(canonicalRoot, canonical)) { complete = false; continue; }
        const displayPath = join(root.path, relative(canonicalRoot, canonical));
        if (repo.getAssetByPathNorm(normalizePath(canonical)) || (displayPath !== canonical && repo.getAssetByPathNorm(normalizePath(displayPath)))) continue;
        const after = await stat(canonical).catch(() => null);
        if (!after?.isFile() || before.size !== after.size || before.mtimeMs !== after.mtimeMs || before.ino !== after.ino || before.dev !== after.dev) { complete = false; continue; }
        files.push({ path: displayPath, size: after.size });
      }
    } catch { complete = false; }
  }
  return { files, scanned, complete, rootId, evidenceLevel: "unregistered_regular_file_candidate" as const,
    note: "仅列出未登记文件供核对。" };
}

function insideRoot(root: string, path: string) {
  const rel = relative(root, path);
  return !!rel && rel !== ".." && !rel.startsWith(".." + sep) && !isAbsolute(rel);
}
type Snapshot = { asset: AssetRow; expectedHash: string; keeperId: number };
const previews = new Map<string, { repo: Repo; createdAt: number; candidates: Map<number, Snapshot> }>();
const conflict = (message: string) => new AppError("CONFLICT", message, 409, { code: "CLEANUP_STALE" });

function dependencies(repo: Repo, asset: Pick<AssetRow, "id" | "item_id">) {
  const db = repo.connection;
  const id = asset.id;
  const projectRefs = db.prepare(`SELECT p.id projectId,p.name projectName,p.path projectPath,r.file_path filePath,r.guid,r.scanned_at scannedAt
    FROM project_refs r JOIN projects p ON p.id=r.project_id
    WHERE r.asset_id=? OR (r.item_id=? AND r.asset_id IS NULL)
    ORDER BY r.scanned_at DESC LIMIT 20`).all(id, asset.item_id);
  const imports = db.prepare(`SELECT p.id projectId,p.name projectName,p.path projectPath,pi.imported_at importedAt
    FROM project_imports pi JOIN projects p ON p.id=pi.project_id
    WHERE pi.asset_id=? OR (pi.item_id=? AND pi.asset_id IS NULL)
    ORDER BY pi.imported_at DESC LIMIT 20`).all(id, asset.item_id);
  const tasks = db.prepare("SELECT id,state,stage FROM index_tasks WHERE asset_id=? AND state IN ('queued','running','waiting_retry') LIMIT 10").all(id);
  const loadouts = db.prepare(`SELECT l.id loadoutId,l.name loadoutName,li.state FROM loadout_items li JOIN loadouts l ON l.id=li.loadout_id
    JOIN assets a ON a.item_id=li.item_id WHERE a.id=? AND li.deleted_at IS NULL ORDER BY l.id LIMIT 20`).all(id);
  const units = db.prepare(`SELECT 1 FROM asset_units WHERE asset_id=? LIMIT 1`).get(id);
  const relations = db.prepare(`SELECT 1 FROM unit_relations r JOIN asset_units u ON u.id IN (r.from_unit_id,r.to_unit_id) WHERE u.asset_id=? LIMIT 1`).get(id);
  const version = db.prepare("SELECT 1 FROM asset_version_links WHERE state='confirmed' AND (asset_a_id=? OR asset_b_id=?) LIMIT 1").get(id, id);
  const plan = db.prepare(`SELECT 1 FROM import_plan_items i JOIN import_plans p ON p.id=i.plan_id
    WHERE i.asset_id=? AND p.status IN ('queued','running') LIMIT 1`).get(id);
  const blockers = [];
  if (projectRefs.length) blockers.push("project_guid_reference");
  if (imports.length) blockers.push("project_import_record");
  if (tasks.length) blockers.push("active_index_task");
  if (loadouts.length) blockers.push("saved_loadout_reference");
  if (relations) blockers.push("indexed_structure_dependency");
  if (version) blockers.push("confirmed_version_link");
  if (plan) blockers.push("active_import_plan");
  return { projectRefs, imports, activeTasks: tasks, savedLoadouts: loadouts, hasIndexedUnits: !!units, hasUnitRelations: !!relations, blockers };
}

async function verifiedFile(asset: AssetRow, signal: AbortSignal) {
  if (asset.status !== "present" || asset.size > MAX_VERIFY_BYTES || asset.container === "dir" || !asset.sha256 || asset.sha256_state !== "ok" || !/^[0-9a-f]{64}$/i.test(asset.sha256)) return false;
  const before = await lstat(asset.path).catch(() => null);
  if (!before?.isFile() || before.isSymbolicLink() || before.size !== asset.size || !asset.mtime || before.mtime.toISOString() !== asset.mtime) return false;
  const actual = await sha256FileChunked(asset.path, { signal });
  const after = await lstat(asset.path).catch(() => null);
  return !!after?.isFile() && !after.isSymbolicLink() && actual.bytes === asset.size && actual.sha256 === asset.sha256.toLowerCase() &&
    before.size === after.size && before.mtimeMs === after.mtimeMs && before.ctimeMs === after.ctimeMs && before.ino === after.ino && before.dev === after.dev;
}

async function statMatches(asset: AssetRow) {
  if (asset.status !== "present" || asset.container === "dir") return false;
  const st = await lstat(asset.path).catch(() => null);
  return !!st?.isFile() && !st.isSymbolicLink() && st.size === asset.size && !!asset.mtime && st.mtime.toISOString() === asset.mtime;
}

export async function previewSafeCleanup(repo: Repo, view: SafeCleanupView = "duplicates") {
  const db = repo.connection;
  const total = Number((db.prepare("SELECT COUNT(*) n FROM assets a JOIN items i ON i.id=a.item_id WHERE a.status='present' AND i.status<>'trashed'").get() as any).n);
  const rows = db.prepare(`SELECT a.* FROM assets a JOIN items i ON i.id=a.item_id WHERE a.status='present' AND i.status<>'trashed'
    ORDER BY a.id LIMIT ?`).all(MAX_ASSETS) as AssetRow[];
  const examined = rows.length;
  const buckets = new Map<string, AssetRow[]>();
  for (const row of rows) {
    if (row.container === "dir" || row.sha256_state !== "ok" || !row.sha256 || !/^[0-9a-f]{64}$/i.test(row.sha256)) continue;
    const key = `${row.size}:${row.sha256!.toLowerCase()}`;
    const bucket = buckets.get(key) ?? []; bucket.push(row); buckets.set(key, bucket);
  }
  const candidates: any[] = [];
  const selected = new Map<number, Snapshot>();
  let statMatched = 0;
  let viewTruncated = false;
  for (const group of view === "duplicates" ? buckets.values() : []) {
    if (group.length < 2) continue;
    const valid: AssetRow[] = [];
    for (const row of group) { if (await statMatches(row)) { valid.push(row); statMatched++; } }
    if (valid.length < 2) continue;
    const members = valid.map((asset) => ({ asset, deps: dependencies(repo, asset) }));
    const keeper = (members.find(({ deps }) => deps.blockers.length > 0) ?? members[0]).asset;
    for (const { asset: duplicate, deps } of members) {
      if (duplicate.id === keeper.id) continue;
      const blockers = [...deps.blockers];
      if (duplicate.size > MAX_VERIFY_BYTES) blockers.push("file_verification_limit");
      const eligible = blockers.length === 0;
      const owner = repo.itemRow(duplicate.item_id);
      candidates.push({ assetId: duplicate.id, itemId: duplicate.item_id, title: owner?.title ?? "", path: duplicate.path, size: duplicate.size,
        mtime: duplicate.mtime, sha256: duplicate.sha256!.toLowerCase(), keeperAssetId: keeper.id, keeperPath: keeper.path,
        evidenceLevel: "filesystem_stat_and_catalog_digest", reasons: ["possible_duplicate_cached_digest"], blockers, dependencies: deps,
        executable: eligible, canTrash: eligible });
      if (eligible) selected.set(duplicate.id, { asset: duplicate, expectedHash: duplicate.sha256!.toLowerCase(), keeperId: keeper.id });
    }
  }
  if (view === "unused") {
    candidates.length = 0;
    for (const row of rows) {
      if (candidates.length >= MAX_CANDIDATES) { viewTruncated = true; break; }
      if (!(await statMatches(row))) continue;
      const deps = dependencies(repo, row);
      if (deps.blockers.length) continue;
      candidates.push({ assetId: row.id, itemId: row.item_id, title: repo.itemRow(row.item_id)?.title ?? "", path: row.path,
        size: row.size, mtime: row.mtime, evidenceLevel: "catalog_only_no_known_refs", reasons: ["no_known_usage_reference"],
        blockers: ["usage_coverage_unknown"], dependencies: deps, executable: false, canTrash: false });
    }
    selected.clear();
  }
  const candidateTotal = candidates.length;
  if (candidates.length > MAX_CANDIDATES) {
    viewTruncated = true;
    const shown = new Set(candidates.slice(0, MAX_CANDIDATES).map((candidate) => candidate.assetId));
    for (const id of selected.keys()) if (!shown.has(id)) selected.delete(id);
    candidates.length = MAX_CANDIDATES;
  }
  const token = randomBytes(24).toString("hex");
  previews.set(token, { repo, createdAt: Date.now(), candidates: selected });
  while (previews.size > MAX_TOKENS) previews.delete(previews.keys().next().value!);
  for (const [key, value] of previews) if (Date.now() - value.createdAt > 15 * 60_000) previews.delete(key);
  return { token, view, generatedAt: now(), coverage: { totalAssets: total, examined, hashEligible: rows.filter((row) => row.container !== "dir" && row.sha256_state === "ok" && !!row.sha256).length,
    statMatched, skipped: total - examined, candidatesReturned: candidates.length, candidateTotal, candidatesTruncated: viewTruncated || candidateTotal > MAX_CANDIDATES,
    complete: total <= MAX_ASSETS, evidenceScope: "catalogued_assets_only" }, candidates,
    conclusion: view === "unused" ? "unknown" : undefined,
    notes: { unused: "在已登记的范围内暂无使用证据，工程扫描可能不完整或已过时。",
      orphanFiles: "未登记文件请通过库目录单独检查。",
      deletion: "清理会将文件记录移入回收站，原文件保留在原路径。" } };
}

export async function executeSafeCleanup(repo: Repo, token: string, ids: number[]) {
  const preview = previews.get(token);
  if (!preview || preview.repo !== repo || Date.now() - preview.createdAt > 15 * 60_000) throw conflict("清理预览已过期，请重新检查");
  if (!ids.length || ids.length > 100 || new Set(ids).size !== ids.length) throw new AppError("INVALID_INPUT", "请选择 1 到 100 条不同的文件记录", 400);
  const results: { assetId: number; ok: boolean; reasonCode?: string; reason?: string; undoId?: number | null }[] = [];
  let bytesToVerify = 0;
  const signal = AbortSignal.timeout(90_000);
  for (const id of ids) {
    const snap = preview.candidates.get(id);
    if (!snap) { results.push({ assetId: id, ok: false, reasonCode: "not_executable_in_preview" }); continue; }
    try {
      bytesToVerify += 2 * snap.asset.size;
      if (bytesToVerify > MAX_BATCH_VERIFY_BYTES || signal.aborted) throw Object.assign(new AppError("INVALID_INPUT", "本批复核超过时间或大小上限，请减少选中的文件", 400), { cleanupReason: "batch_verification_budget_exceeded" });
      if (!(await verifiedFile(snap.asset, signal))) throw Object.assign(conflict("文件已变化或内容指纹不符，请重新检查"), { cleanupReason: "file_changed" });
      const current = repo.getAsset(id);
      const keeper = repo.getAsset(snap.keeperId);
      if (!current || !keeper || current.status !== "present" || current.item_id !== snap.asset.item_id || current.path !== snap.asset.path ||
        current.size !== snap.asset.size || current.mtime !== snap.asset.mtime || current.sha256?.toLowerCase() !== snap.expectedHash ||
        keeper.status !== "present" || keeper.size !== current.size || keeper.sha256?.toLowerCase() !== snap.expectedHash || !(await verifiedFile(keeper, signal))) throw Object.assign(conflict("要保留的副本或重复证据已变化，请重新检查"), { cleanupReason: "duplicate_evidence_changed" });
      const undoId = repo.connection.transaction(() => {
        const latest = repo.getAsset(id);
        const latestKeeper = repo.getAsset(snap.keeperId);
        const owner = latest && repo.itemRow(latest.item_id);
        const keeperOwner = latestKeeper && repo.itemRow(latestKeeper.item_id);
        if (!latest || !latestKeeper || latest.status !== "present" || latest.path !== snap.asset.path || latest.item_id !== snap.asset.item_id ||
          latest.size !== snap.asset.size || latest.mtime !== snap.asset.mtime || latest.sha256?.toLowerCase() !== snap.expectedHash ||
          !owner || owner.status === "trashed" || latestKeeper.status !== "present" || latestKeeper.size !== latest.size ||
          latestKeeper.path !== keeper.path || latestKeeper.mtime !== keeper.mtime || latestKeeper.sha256_state !== "ok" ||
          latestKeeper.sha256?.toLowerCase() !== snap.expectedHash || !keeperOwner || keeperOwner.status === "trashed") {
          throw Object.assign(conflict("清理条件已经变化，请重新检查"), { cleanupReason: "safety_recheck_failed" });
        }
        if (dependencies(repo, latest).blockers.length) throw Object.assign(conflict("该文件已有依赖或导入记录"), { cleanupReason: "dependency_appeared" });
        const changed = repo.connection.prepare("UPDATE assets SET status='trashed' WHERE id=? AND status='present' AND item_id=? AND path=? AND size=? AND mtime IS ? AND sha256=? AND sha256_state='ok'")
          .run(id, latest.item_id, latest.path, latest.size, latest.mtime, latest.sha256);
        if (!changed.changes) throw conflict("文件登记已被其他操作更新");
        const undo = recordUndo(repo, { kind: "safe_cleanup", label: "移入回收站：重复文件记录", changes: [
          { table: "assets", key: { id }, before: { status: latest.status }, after: { status: "trashed" }, columns: ["status"] },
        ] });
        repo.logAudit("asset.safe_cleanup", "asset", String(id), { status: current.status, path: current.path }, { status: "trashed", undoId: undo });
        return undo;
      }).immediate();
      results.push({ assetId: id, ok: true, undoId });
      preview.candidates.delete(id);
    } catch (e) {
      const code = (e as { cleanupReason?: string })?.cleanupReason ?? (e instanceof AppError ? e.details?.code as string : "cleanup_failed");
      results.push({ assetId: id, ok: false, reasonCode: code, reason: e instanceof AppError ? e.message : "文件复核未完成，请重新检查" });
    }
  }
  return { results, undoIds: results.flatMap((r) => r.ok && r.undoId ? [r.undoId] : []), undoRoute: "/api/undo" };
}
