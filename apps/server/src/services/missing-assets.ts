import { lstat, realpath, stat } from "node:fs/promises";
import { dirname, isAbsolute, parse, relative, resolve, sep } from "node:path";
import { AppError, type AssetRow } from "../../../../packages/core/src/contracts";
import { CancelledError, isCancelledError } from "../../../../packages/core/src/abort";
import { sha256FileChunked } from "../../../../packages/core/src/hash";
import { isSubPath, normalizePath } from "../../../../packages/core/src/pathnorm";
import type { Repo } from "../db/repo";
import { now } from "../util";
import { createAssetPathInspector } from "./item-asset-scan";
import { refreshRelocatedUnitFingerprints } from "./structure";

export interface MissingAssetExpectation { expectedPath: string; expectedItemId: number }
export type RelocationExpectation = MissingAssetExpectation & ({
  candidateId: number;
  expectedCandidatePath: string;
  expectedCandidateItemId: number;
} | { newPath: string });
interface Candidate { assetId: number; itemId: number; title: string; path: string }

const conflict = (message: string) => new AppError("CONFLICT", message, 409);
const changed = () => conflict("文件记录已变化，请刷新素材卡片后重试。");

function getRecord(repo: Repo, id: number) {
  const asset = repo.getAsset(id);
  const owner = asset && repo.itemRow(asset.item_id);
  if (!asset || !owner || owner.status === "trashed") throw new AppError("NOT_FOUND", "文件记录或素材卡片不存在。", 404);
  return asset;
}

function checkSelection(asset: AssetRow, expectedPath: string, expectedItemId: number) {
  if (asset.path !== expectedPath || asset.item_id !== expectedItemId) throw changed();
}

function checkMissing(asset: AssetRow) {
  if (asset.status !== "missing") throw conflict("只有标记为缺失的记录可以整理，请先扫描本条。");
}

export function verifiedHash(asset: AssetRow) {
  return asset.container !== "dir" && asset.sha256_state === "ok" && asset.sha256 && /^[0-9a-f]{64}$/i.test(asset.sha256)
    ? asset.sha256.toLowerCase() : null;
}

export function relocationCandidates(repo: Repo, id: number): { candidates: Candidate[]; reason?: string } {
  const source = getRecord(repo, id);
  checkMissing(source);
  const hash = verifiedHash(source);
  if (!hash) return { candidates: [], reason: "旧记录没有可核对的 SHA-256，无法根据内容重新定位。" };
  const candidates = repo.connection.prepare(`
    SELECT a.id AS assetId, a.item_id AS itemId, i.title, a.path
    FROM assets a JOIN items i ON i.id=a.item_id
    WHERE a.sha256 IS NOT NULL AND a.sha256=? COLLATE NOCASE AND a.sha256_state='ok' AND a.size=?
      AND a.status='present' AND a.container<>'dir' AND a.id<>? AND i.status<>'trashed'
    ORDER BY (a.item_id=?) DESC, i.title, a.path, a.id
  `).all(hash, source.size, id, source.item_id) as Candidate[];
  return candidates.length ? { candidates } : {
    candidates, reason: "已登记的文件中没有内容相同的副本。可以直接选择新位置的文件。",
  };
}

async function verifyOldPath(repo: Repo, asset: AssetRow) {
  const result = await createAssetPathInspector(repo)(asset);
  if (result.state !== "missing") throw conflict(result.reason ?? "旧路径的文件已重新出现，请扫描本条刷新状态。");
}

// 文件读取期间允许其他任务运行，写入前在同一事务内重读双方的归属和内容身份。
function verifyRecord(repo: Repo, original: AssetRow) {
  const current = getRecord(repo, original.id);
  if (current.status !== original.status || current.item_id !== original.item_id || current.path !== original.path ||
    current.path_norm !== original.path_norm || current.root_id !== original.root_id || current.size !== original.size ||
    current.mtime !== original.mtime || current.sha256 !== original.sha256 || current.sha256_state !== original.sha256_state ||
    current.container !== original.container) throw changed();
  const busy = repo.connection.prepare(`
    SELECT 1 FROM index_tasks WHERE asset_id=? AND state='running'
    UNION ALL
    SELECT 1 FROM import_runs r JOIN import_plan_items pi ON pi.plan_id=r.plan_id WHERE r.status='running' AND pi.asset_id=?
    LIMIT 1
  `).get(current.id, current.id);
  if (busy) throw conflict("该文件正在索引或导入，请在任务完成后重试。");
}

// 历史记录通过资产 ID 引用此行。释放唯一的路径键，保留当时的可读路径与所有外键。
function retire(repo: Repo, asset: AssetRow, replacedBy?: number) {
  const key = replacedBy === undefined ? "assetvault:removed:" + asset.id : "assetvault:replaced:" + asset.id;
  repo.connection.prepare("UPDATE assets SET status='trashed', path_norm=? WHERE id=?").run(key, asset.id);
  repo.logAudit(replacedBy === undefined ? "asset.remove_missing" : "asset.replaced", "asset", String(asset.id),
    { itemId: asset.item_id, path: asset.path, status: asset.status }, { status: "trashed", replacedBy });
}

export async function removeMissingAsset(repo: Repo, id: number, expected: MissingAssetExpectation) {
  const source = getRecord(repo, id);
  checkSelection(source, expected.expectedPath, expected.expectedItemId);
  if (source.status === "trashed" && source.path_norm === "assetvault:removed:" + id) return { ok: true };
  checkMissing(source);
  await verifyOldPath(repo, source);
  repo.transaction(() => {
    verifyRecord(repo, source);
    retire(repo, source);
    repo.connection.prepare("UPDATE items SET updated_at=? WHERE id=?").run(now(), source.item_id);
  });
  return { ok: true };
}

export function checkedAbsolutePath(path: string) {
  const drive = parse(path).root;
  if (!isAbsolute(path) || /[\x00-\x1f]/.test(path) ||
    (process.platform === "win32" && (drive.length === 1 || /^[/\\]{2}[.?][/\\]/.test(path) || path.slice(drive.length).includes(":"))))
    throw new AppError("INVALID_INPUT", "请输入文件的完整本地路径。", 400);
  return resolve(path);
}

export function insideRecoveryDirectory(directory: string, path: string): boolean {
  const rel = relative(directory, path);
  return rel !== "" && rel !== ".." && !rel.startsWith(".." + sep) && !isAbsolute(rel);
}

export async function recoverySourceState(asset: AssetRow, inspect: ReturnType<typeof createAssetPathInspector>): Promise<"missing" | "unavailable" | null> {
  try { checkedAbsolutePath(asset.path); } catch { return null; }
  const result = await inspect(asset);
  if (result.state === "missing") return "missing";
  if (result.state === "present") return null;
  // A moved library root may no longer exist. Only allow the explicit recovery workflow
  // to offer a match in that case, and leave unreadable entries and broken links alone.
  const absent = await lstat(asset.path).then(() => false, (err: NodeJS.ErrnoException) => err.code === "ENOENT");
  return absent ? "unavailable" : null;
}

interface RecoveryScope { directory: string; targetPath: string; sha256: string; acceptUnavailableSource: boolean; allowAvailableSource?: boolean }

async function verifyRecoveryTarget(directory: string, path: string) {
  const [root, target] = await Promise.all([realpath(directory), realpath(path)]).catch(() => {
    throw conflict("预览目录或目标文件已不可访问，请重新预览。");
  });
  if (relative(directory, root) !== "" || relative(path, target) !== "" || !insideRecoveryDirectory(root, target)) {
    throw conflict("目标路径已变化或不在所选目录内，请重新预览。");
  }
  if (!(await lstat(path).catch(() => null))?.isFile()) throw conflict("目标不是可直接访问的普通文件，请重新预览。");
}

async function statCandidate(path: string, size: number) {
  const st = await stat(path).catch(() => null);
  if (!st?.isFile() || st.size !== size) throw conflict("所选文件不可读取，或大小与旧记录不同。");
  return st;
}

export async function relocateMissingAsset(repo: Repo, id: number, expected: RelocationExpectation, signal?: AbortSignal, recovery?: RecoveryScope) {
  const source = getRecord(repo, id);
  checkSelection(source, expected.expectedPath, expected.expectedItemId);
  if (!recovery) checkMissing(source);
  else if (source.status !== "missing" && source.status !== "present") throw changed();
  const hash = verifiedHash(source);
  if (!hash) throw conflict("旧记录没有可核对的 SHA-256，无法确认所选文件的内容。");
  if (recovery && hash !== recovery.sha256) throw changed();
  let candidate: AssetRow | undefined;
  let path: string;
  if ("newPath" in expected) {
    const selected = checkedAbsolutePath(expected.newPath);
    path = recovery ? selected : await realpath(selected).catch(() => { throw conflict("新位置的文件不存在或不可读取。"); });
    if (repo.getAssetByPathNorm(normalizePath(selected)) || repo.getAssetByPathNorm(normalizePath(path)))
      throw conflict("所选路径已有登记。请从相同文件列表选择，或先检查该路径的登记状态。");
  } else {
    candidate = getRecord(repo, expected.candidateId);
    checkSelection(candidate, expected.expectedCandidatePath, expected.expectedCandidateItemId);
    path = recovery ? recovery.targetPath : candidate.path;
    if (recovery && relative(candidate.path, path) !== "" && await realpath(candidate.path).then(
      (actual) => relative(actual, path) !== "", () => true,
    )) throw changed();
    if (!isAbsolute(path) || (process.platform === "win32" && parse(path).root.length === 1))
      throw conflict("候选记录的路径不完整，请重新登记文件。");
  }
  const newKey = normalizePath(path);
  if (newKey === normalizePath(source.path) || candidate?.id === id ||
    (candidate && (candidate.status !== "present" || verifiedHash(candidate) !== hash || source.size !== candidate.size)))
    throw conflict("候选记录与缺失文件的内容不匹配，请重新查找。");

  if (recovery) await verifyRecoveryTarget(recovery.directory, path);
  const before = await statCandidate(path, source.size);
  let actual;
  try { actual = await sha256FileChunked(path, { signal }); }
  catch (err) {
    if (isCancelledError(err)) throw err;
    throw conflict("无法读取候选文件，请检查文件和磁盘后重试。");
  }
  if (actual.sha256 !== hash || actual.bytes !== source.size) throw conflict("候选文件的实际内容与旧记录不同，请重新索引候选文件。");
  let sourceBefore: Awaited<ReturnType<typeof statCandidate>> | null = null;
  if (recovery) {
    const inspectSource = createAssetPathInspector(repo);
    const availability = await inspectSource(source);
    const recoveryState = await recoverySourceState(source, inspectSource);
    if (!recoveryState && recovery.allowAvailableSource && availability.state === "present") {
      sourceBefore = await statCandidate(source.path, source.size);
      const sourceHash = await sha256FileChunked(source.path, { signal });
      if (sourceHash.sha256 !== hash || sourceHash.bytes !== source.size) throw conflict("source file content does not match its recorded hash");
      const sourceAfterHash = await statCandidate(source.path, source.size);
      if (sourceBefore.dev !== sourceAfterHash.dev || sourceBefore.ino !== sourceAfterHash.ino || sourceBefore.mtimeMs !== sourceAfterHash.mtimeMs || sourceBefore.ctimeMs !== sourceAfterHash.ctimeMs)
        throw conflict("source file changed while validating; preview again");
    }
    const state = recoveryState ?? (recovery.allowAvailableSource && availability.state === "present" ? "missing" : null);
    if (!state) throw conflict("旧路径仍有文件，或无法确认是否缺失，请重新预览。");
    if (state === "unavailable" && !recovery.acceptUnavailableSource)
      throw conflict("旧位置已不可访问，请重新预览后手动确认该项。");
    await verifyRecoveryTarget(recovery.directory, path);
  } else await verifyOldPath(repo, source);
  const after = await statCandidate(path, source.size);
  if (before.dev !== after.dev || before.ino !== after.ino || before.mtimeMs !== after.mtimeMs ||
    before.ctimeMs !== after.ctimeMs) throw conflict("候选文件在核对期间发生变化，请重试。");
  if (signal?.aborted) throw new CancelledError("已取消重新定位。");
  if (sourceBefore) {
    const sourceAfter = await statCandidate(source.path, source.size);
    if (sourceBefore.dev !== sourceAfter.dev || sourceBefore.ino !== sourceAfter.ino || sourceBefore.mtimeMs !== sourceAfter.mtimeMs || sourceBefore.ctimeMs !== sourceAfter.ctimeMs)
      throw conflict("source file changed during apply; preview again");
  }
  repo.transaction(() => {
    verifyRecord(repo, source);
    const pathOwner = repo.getAssetByPathNorm(newKey);
    if (pathOwner && pathOwner.id !== candidate?.id) throw conflict("新路径已有其他文件登记，请刷新卡片后重试。");
    if (candidate) {
      verifyRecord(repo, candidate);
      if (repo.connection.prepare("SELECT 1 FROM asset_version_links WHERE asset_a_id=? OR asset_b_id=? LIMIT 1").get(candidate.id, candidate.id))
        throw conflict("候选文件有关联的版本记录。可以保留候选文件并移除旧记录，或先在候选素材中处理版本关系。");
      retire(repo, candidate, source.id);
    }
    const rootId = candidate?.root_id ?? registeredRootForPath(repo, path, newKey);
    const at = now();
    repo.connection.prepare(`
      UPDATE assets SET path=?, path_norm=?, root_id=?, mtime=?, status='present', last_verified_at=? WHERE id=?
    `).run(path, newKey, rootId, after.mtime.toISOString(), at, source.id);
    const updatedSource = repo.getAsset(source.id);
    if (updatedSource) refreshRelocatedUnitFingerprints(repo, source, updatedSource);
    repo.connection.prepare("UPDATE items SET updated_at=? WHERE id IN (?,?)").run(at, source.item_id, candidate?.item_id ?? source.item_id);
    repo.logAudit("asset.relocate", "asset", String(source.id), { itemId: source.item_id, path: source.path },
      { path, candidateId: candidate?.id, candidateItemId: candidate?.item_id, sha256: hash });
  });
  return { ok: true };
}

function registeredRootForPath(repo: Repo, path: string, pathNorm: string): number {
  const roots = repo.listRoots() as { id: number; path_norm: string }[];
  const match = roots.filter((root) => isSubPath(pathNorm, root.path_norm))
    .sort((a, b) => b.path_norm.length - a.path_norm.length)[0];
  return match?.id ?? Number(repo.ensureRoot(dirname(path), "index_in_place", { enable: false }).id);
}
