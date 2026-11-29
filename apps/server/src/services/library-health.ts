import { lstat, opendir, realpath, stat } from "node:fs/promises";
import { join, relative } from "node:path";
import { AppError, type AssetRow, type LibraryHealthFile, type LibraryHealthItem, type LibraryHealthReport, type LibraryHealthView,
  type LibraryRecoveryGroup, type LibraryRecoveryPreview, type LibraryRecoveryResult, type LibraryRecoverySelection, type LibraryRecoveryTarget,
} from "../../../../packages/core/src/contracts";
import { CancelledError, deadlineOf, isCancelledError, isTimeoutError } from "../../../../packages/core/src/abort";
import { sha256FileChunked } from "../../../../packages/core/src/hash";
import { normalizePath } from "../../../../packages/core/src/pathnorm";
import type { Repo } from "../db/repo";
import { createAssetPathInspector } from "./item-asset-scan";
import { checkedAbsolutePath, insideRecoveryDirectory, recoverySourceState, relocateMissingAsset, verifiedHash } from "./missing-assets";

const PAGE_SIZE = 24;
const MAX_SCAN_ENTRIES = 100_000;
const PREVIEW_TIMEOUT_MS = 90_000;
const HASH_SQL = "a.container<>'dir' AND a.sha256_state='ok' AND length(a.sha256)=64 AND a.sha256 NOT GLOB '*[^0-9a-fA-F]*'";
const ACTIVE_FILES = "FROM assets a JOIN items i ON i.id=a.item_id WHERE i.status<>'trashed'";
const UNLINKED = "FROM items i WHERE i.status<>'trashed' AND (i.source_site<>'booth' OR NULLIF(TRIM(i.source_item_id),'') IS NULL)";
const DUPLICATES = "SELECT LOWER(a.sha256) AS sha256, a.size, COUNT(*) AS count " + ACTIVE_FILES +
  " AND a.status='present' AND " + HASH_SQL + " GROUP BY LOWER(a.sha256), a.size HAVING COUNT(*)>1";
const FILE_FIELDS = "a.id AS assetId, i.id AS itemId, i.title, a.path";

export function libraryHealthReport(repo: Repo, view: LibraryHealthView, offset: number): LibraryHealthReport {
  const db = repo.connection;
  const counts = db.prepare("SELECT (SELECT COUNT(*) " + ACTIVE_FILES + " AND a.status='missing') AS missing," +
    " (SELECT COUNT(*) FROM (" + DUPLICATES + ")) AS duplicates, (SELECT COUNT(*) " + UNLINKED + ") AS unlinked").get() as LibraryHealthReport["counts"];
  const result: LibraryHealthReport = { counts, items: [], files: [], groups: [], nextOffset: offset + PAGE_SIZE < counts[view] ? offset + PAGE_SIZE : null };
  if (view === "missing") {
    const rows = db.prepare("SELECT " + FILE_FIELDS + ", (" + HASH_SQL + ") AS hasHash " + ACTIVE_FILES +
      " AND a.status='missing' ORDER BY i.title, a.id LIMIT ? OFFSET ?").all(PAGE_SIZE, offset) as (LibraryHealthFile & { hasHash: number | null })[];
    result.files = rows.map((row) => ({ ...row, hasHash: row.hasHash === 1 }));
  } else if (view === "unlinked") {
    result.items = db.prepare("SELECT i.id AS itemId, i.title " + UNLINKED +
      " ORDER BY i.title, i.id LIMIT ? OFFSET ?").all(PAGE_SIZE, offset) as LibraryHealthItem[];
  } else {
    const groups = db.prepare(DUPLICATES + " ORDER BY count DESC, sha256, size LIMIT ? OFFSET ?").all(PAGE_SIZE, offset) as
      { sha256: string; size: number; count: number }[];
    const files = db.prepare("SELECT " + FILE_FIELDS + " " + ACTIVE_FILES +
      " AND a.status='present' AND " + HASH_SQL + " AND LOWER(a.sha256)=? AND a.size=? ORDER BY i.title, a.id LIMIT 16");
    result.groups = groups.map((group) => ({ ...group, files: files.all(group.sha256, group.size) as LibraryHealthFile[] }));
  }
  return result;
}

async function readableDirectory(path: string) {
  const full = checkedAbsolutePath(path);
  const dir = await realpath(full).catch(() => null);
  if (!dir || !(await stat(dir).catch(() => null))?.isDirectory()) {
    throw new AppError("INVALID_INPUT", "请选择可访问的目录。", 400);
  }
  return dir;
}

function recoveryTarget(repo: Repo, path: string, requestedPath: string, hash: string, size: number): LibraryRecoveryTarget | null {
  const registered = repo.getAssetByPathNorm(normalizePath(path));
  const alias = path === requestedPath ? undefined : repo.getAssetByPathNorm(normalizePath(requestedPath));
  if (registered && alias && registered.id !== alias.id) return null;
  const record = registered ?? alias;
  if (!record) return { path };
  const item = repo.itemRow(record.item_id);
  if (!item || item.status === "trashed" || record.status !== "present" || record.size !== size || verifiedHash(record) !== hash) return null;
  const link = repo.connection.prepare("SELECT 1 FROM asset_version_links WHERE asset_a_id=? OR asset_b_id=? LIMIT 1").get(record.id, record.id);
  if (link) return null;
  return { path, registered: { assetId: record.id, itemId: record.item_id, title: item.title, path: record.path } };
}

type RecoverySource = AssetRow & { title: string };

export async function previewLibraryRecovery(repo: Repo, directory: string, signal?: AbortSignal, options: { includeAvailableSources?: boolean } = {}): Promise<LibraryRecoveryPreview> {
  const selected = checkedAbsolutePath(directory);
  const root = await readableDirectory(directory);
  const report: LibraryRecoveryPreview = { directory: root, groups: [], visited: 0, hashed: 0, skipped: 0, truncated: false };
  const sources = new Map<number, Map<string, RecoverySource[]>>();
  const rows = repo.connection.prepare("SELECT a.*, i.title " + ACTIVE_FILES +
    " AND a.status IN ('present','missing') AND " + HASH_SQL).iterate() as Iterable<RecoverySource>;
  for (const row of rows) {
    const hash = verifiedHash(row)!;
    let byHash = sources.get(row.size);
    if (!byHash) { byHash = new Map(); sources.set(row.size, byHash); }
    const same = byHash.get(hash);
    if (same) same.push(row);
    else byHash.set(hash, [row]);
  }

  const inspect = createAssetPathInspector(repo);
  const groups = new Map<string, LibraryRecoveryGroup>();
  const deadline = deadlineOf({ signal, timeoutMs: PREVIEW_TIMEOUT_MS }, "预览搬迁匹配")!;
  const directories = [root];
  try {
    while (directories.length && !report.truncated) {
      deadline.check();
      const directory = directories.pop()!;
      const current = await realpath(directory).catch(() => null);
      if (!current || relative(directory, current) !== "" || (directory !== root && !insideRecoveryDirectory(root, current))) {
        report.skipped++;
        continue;
      }
      const entries = await opendir(directory).catch(() => null);
      if (!entries) {
        if (directory === root) throw new AppError("INVALID_INPUT", "无法读取所选目录。", 400);
        report.skipped++;
        continue;
      }
      try {
        for await (const entry of entries) {
          deadline.check();
          if (report.visited >= MAX_SCAN_ENTRIES) { report.truncated = true; break; }
          report.visited++;
          const path = join(directory, entry.name);
          if (entry.isDirectory()) { directories.push(path); continue; }
          if (!entry.isFile()) { report.skipped++; continue; }
          const before = await lstat(path).catch(() => null);
          if (!before?.isFile()) { report.skipped++; continue; }
          const size = sources.get(before.size);
          if (!size) continue;
          const canonical = await realpath(path).catch(() => null);
          if (!canonical || relative(path, canonical) !== "" || !insideRecoveryDirectory(root, canonical)) { report.skipped++; continue; }
          let match;
          try { match = await sha256FileChunked(canonical, { signal, timeoutMs: Math.max(1, deadline.remainingMs() ?? PREVIEW_TIMEOUT_MS) }); }
          catch (err) {
            if (isCancelledError(err) || isTimeoutError(err)) throw err;
            report.skipped++;
            continue;
          }
          report.hashed++;
          const old = size.get(match.sha256);
          if (!old) continue;
          const after = await lstat(canonical).catch(() => null);
          if (!after?.isFile() || before.size !== match.bytes || before.size !== after.size || before.mtimeMs !== after.mtimeMs ||
            before.ctimeMs !== after.ctimeMs || before.dev !== after.dev || before.ino !== after.ino) {
            report.skipped++;
            continue;
          }
          const target = recoveryTarget(repo, canonical, join(selected, relative(root, canonical)), match.sha256, match.bytes);
          if (!target) { report.skipped++; continue; }
          const key = match.bytes + ":" + match.sha256;
          let group = groups.get(key);
          if (!group) {
            const matched: LibraryRecoveryGroup["sources"] = [];
            for (const asset of old) {
              deadline.check();
              const state = await recoverySourceState(asset, inspect);
              if (state) matched.push({ assetId: asset.id, itemId: asset.item_id, title: asset.title, path: asset.path, unavailable: state === "unavailable" });
              else if (options.includeAvailableSources && (await inspect(asset)).state === "present")
                matched.push({ assetId: asset.id, itemId: asset.item_id, title: asset.title, path: asset.path, unavailable: false });
            }
            group = { sha256: match.sha256, sources: matched, targets: [] };
            groups.set(key, group);
          }
          if (group.sources.length) group.targets.push(target);
        }
      } catch (err) {
        if (isCancelledError(err) || isTimeoutError(err)) throw err;
        report.skipped++;
      }
    }
  } catch (err) {
    if (!isTimeoutError(err)) throw err;
    report.truncated = true;
  } finally { deadline.dispose(); }
  report.groups = [...groups.values()].filter((group) => group.sources.length && group.targets.length);
  return report;
}

export async function recoverLibraryFiles(repo: Repo, directory: string, selections: LibraryRecoverySelection[], signal?: AbortSignal, options: { allowAvailableSource?: boolean } = {}):
  Promise<LibraryRecoveryResult[]> {
  const root = await readableDirectory(directory);
  if (relative(checkedAbsolutePath(directory), root) !== "") throw new AppError("CONFLICT", "预览目录已发生变化，请重新预览。", 409);
  const targetPaths = new Set<string>();
  const sourceIds = new Set<number>();
  for (const { assetId, target } of selections) {
    const key = normalizePath(checkedAbsolutePath(target.path));
    if (targetPaths.has(key) || sourceIds.has(assetId)) throw new AppError("INVALID_INPUT", "每条旧记录和每个目标文件只能选一次。", 400);
    if (!insideRecoveryDirectory(root, target.path)) throw new AppError("INVALID_INPUT", "目标文件须位于所选目录内。", 400);
    targetPaths.add(key);
    sourceIds.add(assetId);
  }
  const results: LibraryRecoveryResult[] = [];
  for (const selection of selections) {
    if (signal?.aborted) throw new CancelledError("已停止批量关联。");
    try {
      const { assetId, sha256, expectedItemId, expectedPath, target, acceptUnavailableSource } = selection;
      const exists = repo.getAsset(assetId);
      // A disconnected caller can safely repeat a batch after some rows already committed.
      if (!(exists && exists.item_id === expectedItemId && exists.status === "present" &&
        verifiedHash(exists) === sha256 && normalizePath(exists.path) === normalizePath(target.path) &&
        normalizePath(expectedPath) !== normalizePath(target.path))) {
        const row = target.registered;
        await relocateMissingAsset(repo, assetId, { expectedItemId, expectedPath, ...(row
          ? { candidateId: row.assetId, expectedCandidatePath: row.path, expectedCandidateItemId: row.itemId }
        : { newPath: target.path }) }, signal, { directory: root, targetPath: target.path, sha256, acceptUnavailableSource: !!acceptUnavailableSource, allowAvailableSource: !!options.allowAvailableSource });
      }
      results.push({ assetId, ok: true });
    } catch (err) {
      if (isCancelledError(err)) throw err;
      results.push({ assetId: selection.assetId, ok: false, message: err instanceof AppError ? err.message : "无法重新关联此文件。" });
    }
  }
  return results;
}
