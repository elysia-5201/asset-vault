/**
 * 工作台后端：容器/资源单元识别、关系建议、导入计划与执行（task-38，schema v8）。
 *
 * 硬约束（lead 验收口径）：
 *  - mixed .unitypackage 的 plan/execute 永远引用**原始整包**，绝不生成筛选包/临时拆包；
 *  - 每个单元在 import_run_items 里有独立状态，互不覆盖；
 *  - 指纹变化 → plan blocked / execute 拒绝（FINGERPRINT_CHANGED），绝不按旧快照导入；
 *  - Unity 调用返回只算 import_command_completed；verified/partial_success 是**另外**的验证结论。
 */
import { createHash } from "node:crypto";
import { closeSync, existsSync, lstatSync, mkdirSync, mkdtempSync, openSync, readFileSync, readdirSync, readSync, rmdirSync, rmSync, statSync, unlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, isAbsolute, join, relative, resolve, sep } from "node:path";
import { listArchive, readArchiveEntry, type ReadEntryOptions } from "../../../../packages/core/src/archive/list";
import {
  detectUnitAvatars, decidePolicy, relationCandidates,
  type AvatarLite, type AvatarEvidence, type StructurePolicy, type StructureUnit,
} from "../../../../packages/core/src/structure";
import { normalizePath } from "../../../../packages/core/src/pathnorm";
import { isReproductionPackagePath, type ReproductionRecoverySource } from "../../../../packages/core/src/project-reproduction";
import { listUnityPackage } from "../../../../packages/core/src/unitypackage";
import { parseMetaGuid } from "../../../../packages/core/src/unitymeta";
import { scanPaths, RISK_SCANNER_VERSION, type RiskHit, type RiskState, type RiskScanResult } from "../../../../packages/core/src/risk";
import { sha256FileWithSize } from "../../../../packages/core/src/hash";
import type { AssetRow } from "../../../../packages/core/src/contracts";
import type { Repo } from "../db/repo";
import {
  UnityMcp, unityEditorInfo, importPackagesIntoUnity,
  readUnityConsole, clearUnityConsole, sleep, baseName, unitySessionHealthy,
} from "./unity";
import { checkProjectImportDiff, finishImportFolderRename, MAX_PROJECT_DIFF_ENTRIES, packageFolderMove, prepareImportFolderRename, validateImportRootName, type FolderRenamePreview, type PackageEntry, type ProjectImportDiff } from "./unity-import-location";

const IMPORTABLE_POLICIES = new Set<StructurePolicy>(["single_unitypackage", "mixed_unitypackage"]);

function appErr(code: string, message: string, status: number): Error {
  return Object.assign(new Error(message), { code, status });
}

export interface AnalyzeItemResult {
  itemId: number;
  assets: number;
  units: number;
  relations: number;
  errors: { assetId: number; path: string; message: string }[];
}

interface UnitRowInput {
  relPath: string; format: string; kind: string; name: string; size: number; fingerprint: string | null;
  policy: StructurePolicy; importable: boolean; parseState: string; parseError?: string | null;
  avatars?: AvatarEvidence[]; evidence?: unknown;
}

function fingerprintOf(asset: { size?: number | null; mtime?: string | null; sha256?: string | null }, size?: number): string {
  return `${Number(size ?? asset.size ?? 0)}:${String(asset.mtime ?? "")}:${String(asset.sha256 ?? "").slice(0, 8)}`;
}

/**
 * Keep already indexed unit rows usable after a verified same-content relocation.
 * Only advance fingerprints that exactly represented the previous asset snapshot;
 * stale/unknown unit evidence remains stale. Plan-item fingerprints and source snapshots
 * are immutable history and deliberately are not rewritten here.
 */
export function refreshRelocatedUnitFingerprints(
  repo: Repo,
  previousAsset: Pick<AssetRow, "id" | "path" | "size" | "mtime" | "sha256" | "kind" | "container">,
  updatedAsset: Pick<AssetRow, "id" | "path" | "size" | "mtime" | "sha256" | "kind" | "container">,
): void {
  if (previousAsset.id !== updatedAsset.id) throw new Error("relocation must preserve asset identity");
  const units = repo.connection.prepare("SELECT id, rel_path, name, size, fingerprint FROM asset_units WHERE asset_id=? ORDER BY id")
    .all(previousAsset.id) as { id: number; rel_path: string; name: string; size: number; fingerprint: string | null }[];
  const oldName = baseName(previousAsset.path);
  const newName = baseName(updatedAsset.path);
  const directUnityPackage = previousAsset.kind === "unitypackage" || previousAsset.container === "unitypackage";
  const update = repo.connection.prepare("UPDATE asset_units SET fingerprint=?, rel_path=?, name=?, updated_at=? WHERE id=? AND fingerprint=?");
  for (const unit of units) {
    const oldFingerprint = fingerprintOf(previousAsset, Number(unit.size) || undefined);
    if (!unit.fingerprint || unit.fingerprint !== oldFingerprint) continue;
    const directPackageUnit = directUnityPackage && unit.rel_path === oldName && unit.name === oldName;
    const containerUnit = unit.rel_path === "" && unit.name === oldName;
    const relPath = directPackageUnit ? newName : unit.rel_path;
    const name = directPackageUnit || containerUnit ? newName : unit.name;
    update.run(fingerprintOf(updatedAsset, Number(unit.size) || undefined), relPath, name, nowIso(), unit.id, oldFingerprint);
  }
}

// ---------------------------------------------------------------- 源文件物理快照（Task 2）

/**
 * 计划必须绑定"实际物理源字节"：创建时对每个物理容器做**全内容** sha256（流式、常量内存），
 * 执行前（HTTP 预检与作业真实入口共用同一条 precheck）重新计算并与不可变快照比较。
 * - 同 size + 恢复 mtime 的内部字节变化也会被全内容摘要发现（不依赖 size/mtime/DB sha 前缀）。
 * - 每个 operation 内每个物理容器只哈希一次（容器级去重；嵌套单元共享外层容器文件）。
 * - 快照只在建计划时写入；precheck 永不更新旧快照（缺失/不匹配一律阻断并要求重建计划）。
 * 残余窗口见 task-2-report.md：预检哈希与 Unity 实际读取之间仍有 TOCTOU 窗口。
 */
export const SOURCE_SNAPSHOT_VERSION = 1;
/** 读块大小：1 MiB（常量内存；哈希值与块大小无关）。 */
export const SNAPSHOT_CHUNK_BYTES = 1 << 20;

export interface SourceContainerSnapshot {
  /** 物理容器路径（最外层原始资产文件；嵌套条目字节由该文件内容决定）。 */
  path: string;
  size: number;
  mtimeMs: number;
  sha256: string | null;
  ok: boolean;
  error: string | null;
}
export interface SourceUnitBinding { unitId: number; assetId: number; containerPath: string; relPath: string }
export interface SourceSnapshot {
  version: number; algorithm: "sha256-full"; createdAt: string;
  containers: SourceContainerSnapshot[]; units: SourceUnitBinding[];
}
/** onContainerHash 只用于测试的确定性计数（每次实际哈希一个物理容器回调一次），不是性能基准。 */
export interface SourceSnapshotOptions { onContainerHash?: (containerPath: string) => void }

interface SourceRow { unitId: number; assetId: number; relPath: string; path: string }

/** 行 → 去重后的容器任务 + 单元绑定（同一物理容器只出现一次）。 */
function collectSourceTasks(rows: SourceRow[]): { tasks: { key: string; path: string }[]; units: SourceUnitBinding[]; problems: Map<number, string> } {
  const tasks: { key: string; path: string }[] = [];
  const seen = new Set<string>();
  const units: SourceUnitBinding[] = [];
  const problems = new Map<number, string>();
  for (const row of rows) {
    const path = String(row.path ?? "");
    if (!path) {
      problems.set(row.unitId, "原始文件路径为空");
      units.push({ unitId: row.unitId, assetId: row.assetId, containerPath: "", relPath: String(row.relPath ?? "") });
      continue;
    }
    const key = normalizePath(path);
    if (!seen.has(key)) { seen.add(key); tasks.push({ key, path }); }
    units.push({ unitId: row.unitId, assetId: row.assetId, containerPath: key, relPath: String(row.relPath ?? "") });
  }
  return { tasks, units, problems };
}

function snapshotHeader(): Pick<SourceSnapshot, "version" | "algorithm" | "createdAt"> {
  return { version: SOURCE_SNAPSHOT_VERSION, algorithm: "sha256-full", createdAt: nowIso() };
}

function failedContainer(path: string, error: string): SourceContainerSnapshot {
  return { path, size: 0, mtimeMs: 0, sha256: null, ok: false, error: String(error).slice(0, 200) };
}

/** 异步流式全内容哈希（core sha256FileWithSize，1 MiB 读块）：建计划、预检、作业入口共用。 */
async function hashContainer(path: string): Promise<SourceContainerSnapshot> {
  try {
    const st = statSync(path);
    if (!st.isFile()) throw new Error("不是普通文件");
    const res = await sha256FileWithSize(path);
    return { path, size: res.bytes, mtimeMs: st.mtimeMs, sha256: res.sha256, ok: true, error: null };
  } catch (e) {
    return failedContainer(path, (e as Error)?.message ?? String(e));
  }
}

/**
 * 行 → 物理快照（异步流式，按容器去重，每容器只哈希一次）。建计划与预检/执行共用同一条实现，
 * 建计划路径因此不再有同步大文件读循环（不阻塞事件循环）。
 */
export async function buildSourceSnapshotForRows(rows: SourceRow[], opts: SourceSnapshotOptions = {}): Promise<SourceSnapshot> {
  const { tasks, units, problems } = collectSourceTasks(rows);
  const containers: SourceContainerSnapshot[] = [];
  for (const t of tasks) { opts.onContainerHash?.(t.key); containers.push(await hashContainer(t.path)); }
  for (const [unitId, message] of problems) containers.push(failedContainer("", message + "（unit " + unitId + "）"));
  return { ...snapshotHeader(), containers, units };
}

/** 执行前用快照（异步流式；从计划条目取行，按物理容器去重）。 */
export async function buildSourceSnapshot(repo: Repo, planId: number, opts: SourceSnapshotOptions = {}): Promise<SourceSnapshot> {
  const items = repo.listImportPlanItems(planId);
  const rows: SourceRow[] = items.map((it: any) => ({
    unitId: Number(it.unit_id), assetId: Number(it.asset_id),
    relPath: String(it.rel_path ?? ""), path: String(it.path ?? ""),
  }));
  return buildSourceSnapshotForRows(rows, opts);
}

export interface SourceSnapshotVerdict {
  ok: boolean;
  code: "SOURCE_CHANGED" | "SOURCE_UNAVAILABLE" | null;
  message: string;
  changedUnits: number[];
  changedPaths: string[];
  unavailablePaths: string[];
}

function shortPaths(paths: string[], max = 3): string {
  const list = [...new Set(paths.filter(Boolean))];
  if (list.length === 0) return "(未知路径)";
  return list.slice(0, max).join("；") + (list.length > max ? " 等 " + list.length + " 个文件" : "");
}

/** 计划快照 vs 当前磁盘快照：内容摘要（含 size）不一致 → 变化；容器不可读 → 不可用。 */
export function compareSourceSnapshots(stored: SourceSnapshot, current: SourceSnapshot): SourceSnapshotVerdict {
  const curUnits = new Map(current.units.map((u) => [u.unitId, u]));
  const storedUnits = new Map(stored.units.map((u) => [u.unitId, u]));
  const curContainers = new Map<string, SourceContainerSnapshot>();
  for (const c of current.containers) curContainers.set(normalizePath(c.path), c);
  const storedContainers = new Map<string, SourceContainerSnapshot>();
  for (const c of stored.containers) storedContainers.set(normalizePath(c.path), c);
  const changedUnits: number[] = [];
  const changedPaths: string[] = [];
  const unavailablePaths: string[] = [];
  const check = (binding: SourceUnitBinding) => {
    const cur = curUnits.get(binding.unitId);
    if (!cur || cur.relPath !== binding.relPath) { changedUnits.push(binding.unitId); changedPaths.push(binding.containerPath); return; }
    if (!binding.containerPath) { unavailablePaths.push("(空路径)"); return; }
    const sc = storedContainers.get(binding.containerPath);
    const cc = curContainers.get(binding.containerPath);
    if (!sc || !sc.ok || !cc || !cc.ok) { unavailablePaths.push(binding.containerPath); return; }
    if (sc.size !== cc.size || sc.sha256 === null || sc.sha256 !== cc.sha256) { changedUnits.push(binding.unitId); changedPaths.push(binding.containerPath); }
  };
  for (const b of stored.units) check(b);
  for (const b of current.units) if (!storedUnits.has(b.unitId)) { changedUnits.push(b.unitId); changedPaths.push(b.containerPath); }
  const uniq = [...new Set(changedUnits)];
  const changed = [...new Set(changedPaths)];
  const unavailable = [...new Set(unavailablePaths)];
  if (unavailable.length) {
    return {
      ok: false, code: "SOURCE_UNAVAILABLE",
      message: "源文件不可读（无法校验物理快照）：" + shortPaths(unavailable)
        + (uniq.length ? "；另有 " + uniq.length + " 个单元内容不再一致" : "")
        + "。已在任何 Unity/导入副作用前阻断；请恢复源文件后重新创建计划（不会自动补写或更新旧快照）。",
      changedUnits: uniq, changedPaths: changed, unavailablePaths: unavailable,
    };
  }
  if (uniq.length) {
    return {
      ok: false, code: "SOURCE_CHANGED",
      message: "源文件内容已变化（物理快照不一致）：" + shortPaths(changed)
        + "（单元 " + uniq.slice(0, 8).join(",") + "）。计划已阻断；不会更新旧快照，请重新创建计划以绑定当前磁盘内容。",
      changedUnits: uniq, changedPaths: changed, unavailablePaths: unavailable,
    };
  }
  return { ok: true, code: null, message: "源文件物理快照一致", changedUnits: [], changedPaths: [], unavailablePaths: [] };
}

function blockPlanOnSourceSnapshot(repo: Repo, planId: number, detail: unknown): void {
  // 质量项：保留建计划时写入的 units 诊断，只合并 sourceSnapshot（不整列覆写 precheck_json）。
  const plan = repo.getImportPlan(planId);
  const prev = plan ? safeJson(plan.precheck_json) : null;
  const base = prev && typeof prev === "object" && !Array.isArray(prev) ? (prev as Record<string, unknown>) : {};
  repo.updateImportPlan(planId, {
    status: "blocked",
    precheck_json: JSON.stringify({ ...base, checkedAt: nowIso(), sourceSnapshot: detail }),
  });
}

/**
 * 执行前置：实际磁盘字节 vs 计划不可变快照。
 * 缺失快照（旧计划）→ SNAPSHOT_MISSING；内容变化 → SOURCE_CHANGED；不可读 → SOURCE_UNAVAILABLE；
 * 一律先把计划置 blocked（保留原因），绝不重写快照。HTTP 预检与作业执行入口都调用它。
 */
export async function assertPlanSourcesIntact(repo: Repo, planId: number, opts: SourceSnapshotOptions = {}): Promise<{ units: number; containers: number }> {
  const plan = repo.getImportPlan(planId);
  if (!plan) throw appErr("NOT_FOUND", "计划不存在", 404);
  const stored = safeJson(plan.source_snapshot_json) as SourceSnapshot | null;
  if (!stored || Number(stored.version) !== SOURCE_SNAPSHOT_VERSION || !Array.isArray(stored.containers) || !Array.isArray(stored.units)) {
    blockPlanOnSourceSnapshot(repo, planId, { state: "missing" });
    throw appErr("SNAPSHOT_MISSING", "计划缺少源文件物理快照（旧计划或字段缺失），已阻断；不会自动补写快照。请重新创建计划以绑定当前磁盘内容。", 409);
  }
  const current = await buildSourceSnapshot(repo, planId, opts);
  const verdict = compareSourceSnapshots(stored, current);
  if (!verdict.ok) {
    blockPlanOnSourceSnapshot(repo, planId, {
      state: verdict.code,
      changedUnits: verdict.changedUnits.slice(0, 50),
      changedPaths: verdict.changedPaths.slice(0, 20),
      unavailablePaths: verdict.unavailablePaths.slice(0, 20),
    });
    throw appErr(String(verdict.code), verdict.message, 409);
  }
  return { units: current.units.length, containers: current.containers.length };
}

function parseStateOf(asset: { index_state?: string | null }): "ok" | "partial" | "failed" {
  const s = String(asset.index_state ?? "pending");
  return s === "failed" ? "failed" : s === "done" ? "ok" : "partial";
}

function evidenceCount(ev: AvatarEvidence[]): number {
  return new Set(ev.filter((e) => e.level === "confirmed" || e.level === "probable").map((e) => e.avatarId)).size;
}

/** 嵌套容器发现上限（task-45：depth=3 / archives=32 / 45s / 累计解压 512MB）。 */
const NESTED_MAX_DEPTH = 3;
const NESTED_MAX_ARCHIVES = 32;
const NESTED_MAX_ENTRIES = 5000;
const NESTED_MAX_BYTES = 512 * 1024 * 1024;
const NESTED_TIME_BUDGET_MS = 45_000;
const ARCHIVE_EXT_RE = /\.(zip|7z|rar)$/i;

interface NestedDiscovery {
  /** 内层 upkg 单元（rel_path='outer::inner[:...]'） */
  packages: { relPath: string; size: number }[];
  /** 读不了/超限/深度超限的嵌套容器（落 limited/failed 单元） */
  limited: { relPath: string; reason: string; state: "limited" | "failed" }[];
}

/**
 * 在外层压缩包里递归发现 .unitypackage（task-45：depth=3）。
 * 外层 archive_entries 的 zip/7z/rar → 解出临时文件 → listArchive，递归到第 3 层容器；
 * 能展开的内层 zip 不产生 limited 占位；只有超预算/超深度/读失败才留 limited 证据。
 */
async function discoverNestedContainers(asset: any, outerArchives: { entryPath: string; size: number }[]): Promise<NestedDiscovery> {
  const out: NestedDiscovery = { packages: [], limited: [] };
  const seenPkg = new Set<string>();
  const seenLimited = new Set<string>();
  const started = Date.now();
  let opened = 0;
  let bytes = 0;
  const addLimited = (relPath: string, reason: string, state: "limited" | "failed") => {
    if (seenLimited.has(relPath)) return;
    seenLimited.add(relPath);
    out.limited.push({ relPath, reason, state });
  };

  /** 展开一个压缩包条目；level=该条目所在容器层级（外层条目=1，可展开到 3）。 */
  const expand = async (containerFile: string, parts: string[], size: number, level: number): Promise<void> => {
    const rel = parts.join("::");
    if (opened >= NESTED_MAX_ARCHIVES) return addLimited(rel, "嵌套容器数超过上限 " + NESTED_MAX_ARCHIVES, "limited");
    if (Date.now() - started > NESTED_TIME_BUDGET_MS) return addLimited(rel, "嵌套发现超过时间预算 " + NESTED_TIME_BUDGET_MS + "ms", "limited");
    if (bytes + size > NESTED_MAX_BYTES) return addLimited(rel, "累计解压超过 " + Math.round(NESTED_MAX_BYTES / 1024 / 1024) + "MB 上限", "limited");
    opened++;
    let dir: string | null = null;
    try {
      const cap = Math.max(1, NESTED_MAX_BYTES - bytes);
      const buf = await readArchiveEntry(containerFile, parts[parts.length - 1], cap);
      bytes += buf.length;
      dir = mkdtempSync(join(tmpdir(), "av-nested-"));
      const tmp = join(dir, "inner" + (ARCHIVE_EXT_RE.exec(parts[parts.length - 1])?.[0] ?? ".zip"));
      writeFileSync(tmp, buf);
      const listing = await listArchive(tmp, { maxEntries: NESTED_MAX_ENTRIES });
      for (const e of listing.entries) {
        if (e.isDir) continue;
        const childParts = [...parts, e.path];
        const childRel = childParts.join("::");
        if (/\.unitypackage$/i.test(e.path)) {
          if (!seenPkg.has(childRel)) { seenPkg.add(childRel); out.packages.push({ relPath: childRel, size: Number(e.size) || 0 }); }
          continue;
        }
        if (ARCHIVE_EXT_RE.test(e.path)) {
          if (level < NESTED_MAX_DEPTH) await expand(tmp, childParts, Number(e.size) || 0, level + 1);
          else addLimited(childRel, "嵌套深度超过 " + NESTED_MAX_DEPTH + " 层，未展开", "limited");
        }
      }
      if (listing.truncated) addLimited(rel, "内层条目数超过上限 " + NESTED_MAX_ENTRIES, "limited");
    } catch (e) {
      addLimited(rel, "无法读取内层容器：" + ((e as Error)?.message ?? String(e)).slice(0, 200), "failed");
    } finally {
      if (dir) { try { rmSync(dir, { recursive: true, force: true }); } catch { /* ignore */ } }
    }
  };

  for (const entry of outerArchives) await expand(String(asset.path), [entry.entryPath], Number(entry.size) || 0, 1);
  return out;
}

/** task-51：统一 run_item 状态机（unknown/cancelled 为终态；unknown 不自动重试）。 */
export type RunItemStatus = "queued" | "prechecking" | "blocked" | "importing" | "import_command_completed" | "verifying" | "verified" | "partial_success" | "failed" | "unknown" | "cancelled";
const RUN_ITEM_TRANSITIONS: Record<string, string[]> = {
  pending: ["queued", "blocked", "importing", "failed", "cancelled"],
  queued: ["prechecking", "blocked", "importing", "failed", "cancelled"],
  prechecking: ["blocked", "importing", "failed", "cancelled"],
  blocked: ["queued", "cancelled"],
  importing: ["import_command_completed", "failed", "unknown", "cancelled"],
  import_command_completed: ["verifying", "failed", "unknown", "cancelled"],
  verifying: ["verified", "partial_success", "failed", "unknown", "cancelled"],
  verified: [],
  partial_success: ["queued", "cancelled"],
  failed: ["queued"],
  unknown: [],
  cancelled: [],
};
export function canTransitionRunItem(from: string, to: string): boolean {
  if (from === to) return true;
  return (RUN_ITEM_TRANSITIONS[from] ?? []).includes(to);
}
/** 带状态机校验的 run_item 迁移；非法迁移抛 INVALID_TRANSITION（绝不静默写坏状态）。 */
export function transitionRunItem(repo: Repo, id: number, to: RunItemStatus, patch: { started_at?: string | null; finished_at?: string | null; error?: string | null; detail_json?: string | null } = {}): any {
  const row = repo.getImportRunItem(id);
  const from = String(row?.status ?? "pending");
  if (!canTransitionRunItem(from, to)) throw appErr("INVALID_TRANSITION", "run_item " + id + " 不允许 " + from + " → " + to, 409);
  return repo.updateImportRunItem(id, { ...patch, status: to });
}

/** task-45：按需解析 unitypackage 内容的预算（每项 ≤64 包 / 累计 512MB / 45s / 1 万条资产）。 */
const MAX_PACKAGE_PARSES = 64;
const MAX_PACKAGE_BYTES = 512 * 1024 * 1024;
const PACKAGE_PARSE_BUDGET_MS = 45_000;
const MAX_PACKAGE_ASSETS = 10_000;

interface PackageBudget { packages: number; bytes: number; started: number }
type PackagePathsResult = { ok: true; paths: string[]; guids: string[] } | { ok: false; state: "limited" | "failed"; error: string };
interface AnalyzeCtx { cache: Map<string, PackagePathsResult>; budget: PackageBudget }

/**
 * 把压缩包条目按 'outer::inner::...' 递归解出最终 .unitypackage 文件（返回磁盘路径）。
 * 调用方负责删除 dir（解析场景）；执行场景保留到 Unity 读完后由 staging 目录清理。
 */
type PackageExtractionOptions = ReadEntryOptions & { maxEntryBytes?: number };

async function extractNestedToFile(sourcePath: string, parts: string[], dir: string, options: PackageExtractionOptions = {}): Promise<string> {
  let current = sourcePath;
  for (let i = 0; i < parts.length; i++) {
    const buf = await readArchiveEntry(current, parts[i], options.maxEntryBytes ?? MAX_PACKAGE_BYTES, options);
    const last = i === parts.length - 1;
    const out = join(dir, last ? "pkg.unitypackage" : "lvl" + i + (ARCHIVE_EXT_RE.exec(parts[i])?.[0] ?? ".zip"));
    writeFileSync(out, buf);
    if (i > 0) unlinkSync(current);
    current = out;
  }
  return current;
}

/** 执行端 staging：direct 直接用原文件；压缩包条目（含 depth3 outer::inner::pkg）递归解到 staging 目录。 */
export async function stageUnitPackage(
  asset: Pick<AssetRow, "kind" | "container" | "path">,
  relPath: string,
  stagingDir: string,
  key: string,
  options?: PackageExtractionOptions,
): Promise<string> {
  const direct = String(asset.kind) === "unitypackage" || String(asset.container) === "unitypackage";
  if (direct) return String(asset.path);
  const parts = String(relPath).split("::").filter(Boolean);
  if (parts.length === 0) throw appErr("PACKAGE_PATH_REQUIRED", "缺少包内素材路径", 400);
  mkdirSync(stagingDir, { recursive: true });
  const dir = mkdtempSync(join(stagingDir, "unit-" + String(key).replace(/[^\w.-]+/g, "_") + "-"));
  try {
    return await extractNestedToFile(String(asset.path), parts, dir, options);
  } catch (error) {
    try { rmSync(dir, { recursive: true, force: true }); } catch { /* startup can adopt leftover files */ }
    throw error;
  }
}

async function readRenameEntries(path: string, maxAssets = 501): Promise<PackageEntry[]> {
  const listing = await listUnityPackage(path, { maxAssets, maxTotalBytes: MAX_PACKAGE_BYTES });
  if (listing.truncated || listing.limited) throw appErr("RENAME_PACKAGE_INCOMPLETE", "无法完整核对包内路径", 409);
  return listing.assets.map((entry) => ({ guid: entry.guid, path: entry.assetPath, isFolder: entry.size === null }));
}

async function readRenameSource(asset: AssetRow, relPath: string, maxAssets = 501): Promise<PackageEntry[]> {
  if (asset.kind === "unitypackage" || asset.container === "unitypackage") return readRenameEntries(asset.path, maxAssets);
  const parts = relPath.split("::").filter(Boolean);
  if (!parts.length) throw appErr("RENAME_PACKAGE_INCOMPLETE", "缺少素材包路径", 409);
  const dir = mkdtempSync(join(tmpdir(), "av-rename-"));
  try {
    const path = await extractNestedToFile(asset.path, parts, dir, { signal: AbortSignal.timeout(25_000) });
    return await readRenameEntries(path, maxAssets);
  } finally {
    try { rmSync(dir, { recursive: true, force: true }); } catch { /* temporary preview files */ }
  }
}

async function previewFolderRename(unity: UnityMcp, projectPath: string, name: string, entries: PackageEntry[]): Promise<FolderRenamePreview> {
  try {
    const result = await prepareImportFolderRename(unity, projectPath, name, entries);
    return "reason" in result
      ? { status: "skipped", from: result.from, to: result.to, message: result.reason }
      : { status: "ready", ...result, message: "导入后核对目录并改名" };
  } catch {
    return { status: "skipped", message: "无法完整读取素材包，保留原目录" };
  }
}

/**
 * 读出一个单元的 unitypackage 内 asset_path 列表（含 outer::inner 嵌套）。
 * - 直连 .unitypackage：直接读文件；
 * - 压缩包条目（rel_path 无 ::）：readArchiveEntry 解出 upkg；
 * - outer::inner：先解外层容器，再读内层 upkg。
 * 失败/超限返回 state，由调用方落 limited/failed 单元（不伪造 mixed/证据）；临时文件 finally 删除。
 */
async function readPackageAssetPaths(asset: any, relPath: string, ctx: AnalyzeCtx): Promise<PackagePathsResult> {
  const key = asset.id + "|" + relPath;
  const hit = ctx.cache.get(key);
  if (hit) return hit;
  const fail = (state: "limited" | "failed", error: string): PackagePathsResult => {
    const r: PackagePathsResult = { ok: false, state, error };
    ctx.cache.set(key, r);
    return r;
  };
  if (ctx.budget.packages >= MAX_PACKAGE_PARSES) return fail("limited", "单元解析包数超过上限 " + MAX_PACKAGE_PARSES);
  if (ctx.budget.bytes >= MAX_PACKAGE_BYTES) return fail("limited", "单元解析累计体积超过上限 " + MAX_PACKAGE_BYTES);
  if (Date.now() - ctx.budget.started > PACKAGE_PARSE_BUDGET_MS) return fail("limited", "单元解析超过时间预算 " + PACKAGE_PARSE_BUDGET_MS + "ms");
  const direct = String(asset.kind) === "unitypackage" || String(asset.container) === "unitypackage";
  let dir: string | null = null;
  let target = String(asset.path);
  let bytes = 0;
  try {
    const remainingBytes = MAX_PACKAGE_BYTES - ctx.budget.bytes;
    if (!direct) {
      const parts = relPath.split("::").filter(Boolean);
      dir = mkdtempSync(join(tmpdir(), "av-upkg-"));
      if (parts.length === 0) return fail("limited", "空嵌套路径，无法按需解析");
      target = await extractNestedToFile(String(asset.path), parts, dir, { maxEntryBytes: remainingBytes });
    }
    try { bytes = Math.max(0, statSync(target).size); } catch { bytes = 0; }
    if (bytes > remainingBytes) return fail("limited", "单元解析累计体积超过上限 " + MAX_PACKAGE_BYTES);
    const listing = await listUnityPackage(target, { maxAssets: MAX_PACKAGE_ASSETS, maxTotalBytes: remainingBytes });
    const paths = (listing.assets ?? []).map((a) => String(a.assetPath)).filter(Boolean);
    const guids = (listing.assets ?? []).map((a) => String(a.guid)).filter(Boolean);
    ctx.budget.packages++;
    ctx.budget.bytes += bytes;
    const ok: PackagePathsResult = { ok: true, paths, guids };
    ctx.cache.set(key, ok);
    return ok;
  } catch (e) {
    const code = String((e as any)?.code ?? "");
    const msg = String((e as any)?.message ?? e);
    const limited = code === "BYTES" || code === "ENTRIES" || /too many|exceed|limit|truncat/i.test(msg);
    return fail(limited ? "limited" : "failed", "解析 unitypackage 内容失败：" + msg.slice(0, 200));
  } finally {
    if (dir) { try { rmSync(dir, { recursive: true, force: true }); } catch { /* ignore */ } }
  }
}

/** 单个 asset → 单元集（直接条目读 DB；嵌套容器需要 IO，await discoverNestedContainers）。 */
function parseFailUnit(relPath: string, name: string, size: number, fingerprint: string, r: { state: string; error: string }): UnitRowInput {
  return {
    relPath, format: "unitypackage", kind: "unitypackage", name, size, fingerprint,
    policy: "unknown_structure", importable: false, parseState: r.state, parseError: r.error,
    avatars: [], evidence: { reason: r.error, contentParsed: false },
  };
}

async function unitsOfAsset(repo: Repo, asset: any, avatars: AvatarLite[], itemAvatarIds: number[], ctx: AnalyzeCtx): Promise<UnitRowInput[]> {
  const container = String(asset.container ?? "");
  const kind = String(asset.kind ?? "");
  const parseState = parseStateOf(asset);
  const parseError = asset.index_error ?? null;
  const name = baseName(asset.path);
  const directUpkg = kind === "unitypackage" || container === "unitypackage";
  const archive = ["zip", "7z", "rar"].includes(container) || kind === "archive";
  const fp = fingerprintOf(asset);

  if (directUpkg) {
    let paths = (repo.getUnityPackageAssets(asset.id) as any[]).map((r) => String(r.assetPath));
    if (paths.length === 0) {
      // task-44：没有索引结果时按需解析包内 asset_path（不能只看文件名判 mixed）。
      const parsed = await readPackageAssetPaths(asset, name, ctx);
      if (!parsed.ok) return [parseFailUnit(name, name, Number(asset.size) || 0, fp, parsed)];
      paths = parsed.paths;
    }
    const ev = detectUnitAvatars([name, ...paths], avatars, itemAvatarIds);
    // 包级解析成功即视为 ok（外层资产 index_state=partial 只说明外层没扫完，不代表这个 upkg 不可判定）
    const unitParseState = paths.length > 0 ? "ok" : parseState;
    const d = decidePolicy({ container: container || "unitypackage", kind: "unitypackage", innerUnitypackagePaths: [name], mixedAvatarCount: evidenceCount(ev), parseState: unitParseState });
    return [{
      relPath: name, format: "unitypackage", kind: "unitypackage", name, size: Number(asset.size) || 0, fingerprint: fp,
      policy: d.policy, importable: IMPORTABLE_POLICIES.has(d.policy), parseState: unitParseState, parseError,
      avatars: ev, evidence: { reason: d.reason, contentParsed: true, packagePaths: paths.length },
    }];
  }

  if (archive) {
    const entries = repo.listUnitypackageEntries(asset.id);
    // task-42：递归发现嵌套容器里的 unitypackage（depth ≤2，rel_path='outer::inner'）
    const nestedArchives = (repo.getArchiveEntries(asset.id) as any[])
      .filter((e) => !e.isDir && ARCHIVE_EXT_RE.test(String(e.path)))
      .map((e) => ({ entryPath: String(e.path), size: Number(e.size) || 0 }));
    const nested: NestedDiscovery = nestedArchives.length
      ? await discoverNestedContainers(asset, nestedArchives)
      : { packages: [], limited: [] };
    const limitedUnits: UnitRowInput[] = nested.limited.map((l) => ({
      relPath: l.relPath, format: "archive", kind: "container", name: baseName(l.relPath), size: 0,
      fingerprint: fp, policy: "unknown_structure", importable: false, parseState: l.state, parseError: l.reason,
      avatars: [], evidence: { reason: l.reason },
    }));
    const pkgRows = [
      ...entries.map((e) => ({ relPath: e.entryPath, size: Number(e.size) || 0 })),
      ...nested.packages.map((p) => ({ relPath: p.relPath, size: p.size })),
    ];
    if (pkgRows.length === 0) {
      const d = decidePolicy({ container, kind: "archive", innerUnitypackagePaths: [], mixedAvatarCount: 0, parseState });
      return [{
        relPath: "", format: container || "archive", kind: "container", name, size: Number(asset.size) || 0, fingerprint: fp,
        policy: d.policy, importable: false, parseState, parseError,
        avatars: [], evidence: { reason: d.reason },
      }, ...limitedUnits];
    }
    const units: UnitRowInput[] = [];
    for (const e of pkgRows) {
      // task-44：每个 upkg 单元（含 outer::inner）按需解析 asset_path；失败 → limited/failed，不伪造。
      const parsed = await readPackageAssetPaths(asset, e.relPath, ctx);
      if (!parsed.ok) { units.push(parseFailUnit(e.relPath, baseName(e.relPath), e.size, fingerprintOf(asset, e.size), parsed)); continue; }
      const ev = detectUnitAvatars([e.relPath, name, ...parsed.paths], avatars, itemAvatarIds);
      const unitParseState = parsed.paths.length > 0 ? "ok" : parseState;
      const d = pkgRows.length > 1
        ? decidePolicy({ container, kind: "unitypackage", innerUnitypackagePaths: [e.relPath], mixedAvatarCount: evidenceCount(ev), parseState: unitParseState })
        : decidePolicy({ container, kind: "archive", innerUnitypackagePaths: [e.relPath], mixedAvatarCount: evidenceCount(ev), parseState: unitParseState });
      units.push({
        relPath: e.relPath, format: "unitypackage", kind: "unitypackage", name: baseName(e.relPath), size: e.size,
        fingerprint: fingerprintOf(asset, e.size), policy: d.policy, importable: IMPORTABLE_POLICIES.has(d.policy),
        parseState: unitParseState, parseError, avatars: ev,
        evidence: { reason: d.reason, nested: e.relPath.includes("::"), contentParsed: true, packagePaths: parsed.paths.length },
      });
    }
    if (pkgRows.length > 1) {
      const all = new Set<number>(); for (const u of units) for (const a of u.avatars ?? []) all.add(a.avatarId);
      const d = decidePolicy({ container, kind: "archive", innerUnitypackagePaths: pkgRows.map((e) => e.relPath), mixedAvatarCount: all.size, parseState });
      units.unshift({
        relPath: "", format: container || "archive", kind: "container", name, size: Number(asset.size) || 0, fingerprint: fp,
        policy: d.policy, importable: false, parseState, parseError, avatars: [], evidence: { reason: d.reason },
      });
    }
    return [...units, ...limitedUnits];
  }

  const d = decidePolicy({ container, kind, innerUnitypackagePaths: [], mixedAvatarCount: 0, parseState });
  return [{
    relPath: "", format: container || kind || "unknown", kind: "container", name, size: Number(asset.size) || 0, fingerprint: fp,
    policy: d.policy, importable: false, parseState, parseError, avatars: [], evidence: { reason: d.reason },
  }];
}

/**
 * 分析一个条目的结构：upsert asset_units + 关系建议。
 * 解析失败只写单元上的 failed/unknown 证据（不伪造成功），不影响 assets 的索引状态。
 */
export async function analyzeItemStructure(repo: Repo, itemId: number, log: (m: string) => void = () => {}): Promise<AnalyzeItemResult> {
  if (!repo.getItem(itemId)) throw appErr("NOT_FOUND", "条目不存在: " + itemId, 404);
  const avatars: AvatarLite[] = (repo.listAvatars() as any[]).map((a) => ({ id: Number(a.id), name: String(a.name), aliases: (a.aliases ?? []).map(String) }));
  const itemAvatarIds = repo.itemAvatarIds(itemId);
  const assets = repo.listAssets(itemId);
  const ctx: AnalyzeCtx = { cache: new Map(), budget: { packages: 0, bytes: 0, started: Date.now() } };
  const errors: AnalyzeItemResult["errors"] = [];
  const relationUnits: StructureUnit[] = [];
  const allUnitIds: number[] = [];
  let unitCount = 0;

  for (const asset of assets) {
    try {
      const rows = await unitsOfAsset(repo, asset, avatars, itemAvatarIds, ctx);
      if (repo.getAsset(asset.id)?.item_id !== itemId) continue;
      const ids = repo.replaceAssetUnits(asset.id, itemId, rows);
      unitCount += rows.length;
      for (const r of rows) {
        const id = ids.get(r.relPath);
        if (!id) continue;
        allUnitIds.push(id);
        relationUnits.push({ id: String(id), name: r.name, avatarIds: (r.avatars ?? []).map((a) => a.avatarId), kind: r.kind });
      }
    } catch (e) {
      if (repo.getAsset(asset.id)?.item_id !== itemId) continue;
      const message = (e as Error)?.message ?? String(e);
      errors.push({ assetId: asset.id, path: String(asset.path), message });
      const failRel = "__error__";
      const ids = repo.replaceAssetUnits(asset.id, itemId, [{
        relPath: failRel, format: String(asset.container ?? "unknown"), kind: "container", name: baseName(asset.path),
        size: Number(asset.size) || 0, fingerprint: fingerprintOf(asset), policy: "unknown_structure", importable: false,
        parseState: "failed", parseError: message, avatars: [], evidence: { reason: message },
      }]);
      const id = ids.get(failRel); if (id) allUnitIds.push(id);
      log("structure asset " + asset.id + " failed: " + message);
    }
  }

  const ownedUnits = new Set(repo.getUnitsByIds(allUnitIds).filter((unit) => Number(unit.item_id) === itemId).map((unit) => Number(unit.id)));
  const currentUnits = relationUnits.filter((unit) => ownedUnits.has(Number(unit.id)));
  const rels = relationCandidates(currentUnits, { limitPerUnit: 8 });
  const byId = new Map(currentUnits.map((u) => [u.id, Number(u.id)]));
  const mapped = rels.flatMap((r) => {
    const from = byId.get(r.from); const to = byId.get(r.to);
    if (!from || !to) return [];
    return [{ fromUnitId: from, toUnitId: to, type: r.type, evidence: r.evidence, confidence: r.confidence }];
  });
  repo.replaceUnitRelations([...ownedUnits], mapped);
  return { itemId, assets: assets.length, units: unitCount, relations: mapped.length, errors };
}

// ---------------------------------------------------------------- 导入计划

export interface PrecheckUnit {
  unitId: number; assetId: number; path: string; name: string; policy: string;
  fingerprint: string | null; fingerprintNow: string | null; changed: boolean;
  fileExists: boolean; mixed: boolean; importable: boolean; status: string; error?: string | null;
}

export interface PlanView {
  plan: any; items: any[]; precheck: any;
  itemTitle: string | null;
  jobId: number | null;
  /** 最新一次执行批次 id（无执行过则为 null），前端据此轮询 /api/import-runs/:id。 */
  run_id: number | null;
  latestRun: { id: number; status: string; started_at: string | null; finished_at: string | null; summary: any; console_errors: any } | null;
  /** 最近一次执行失败的 {code,message,phase}（来自 latestRun.summary.error）；成功/未执行为 null。 */
  lastError: { code: string; message: string; phase?: string } | null;
  /** task-51：计划风险摘要 + 状态（clear/warning/blocked/unknown）；precheck 直接暴露给 UI。 */
  risks: PlanRiskSummary | null;
  risk_state: string | null;
}

function nowIso(): string { return new Date().toISOString(); }

function fingerprintNowOf(repo: Repo, planItem: any): string | null {
  const asset = repo.getAsset(Number(planItem.asset_id));
  if (!asset || asset.status !== "present") return null;
  // 指纹含"单元大小"（压缩包内条目与整包 size 不同）；plan_item 不冗余 size，统一从 unit 读。
  const unit = repo.getUnitsByIds([Number(planItem.unit_id)])[0];
  return fingerprintOf(asset, Number(unit?.size ?? NaN) || undefined);
}

function suggestedUnitRows(repo: Repo, selected: any[]): any[] {
  const ids = selected.map((u) => Number(u.id));
  const rels = repo.listUnitRelations(ids);
  const out: any[] = [];
  const seen = new Set(ids);
  for (const r of rels) {
    if (r.type !== "suggested_companion" || !r.to_importable) continue;
    const id = Number(r.to_unit_id);
    if (seen.has(id)) continue;
    seen.add(id);
    const u = repo.getUnitsByIds([id])[0];
    if (u && Number(u.item_id) === Number(selected[0].item_id) && u.importable) out.push(u);
  }
  return out;
}

/**
 * 建计划：只保存"原始资产路径 + 指纹 + 单元引用"。
 * mixed 单元 path 仍是 asset.path（原始整包），不会出现任何筛选/拆分产物。
 */
interface ImportPlanInput {
  unitIds: number[];
  projectPath: string;
  includeSuggested?: boolean;
  rootFolderName?: unknown;
  previewProjectDiff?: boolean;
  recoverySource?: unknown;
}

function checkedRecoverySource(raw: unknown): ReproductionRecoverySource | undefined {
  if (raw === undefined) return undefined;
  const source = raw as Partial<ReproductionRecoverySource> | null;
  if (!source || !Number.isSafeInteger(source.assetId) || Number(source.assetId) <= 0
    || typeof source.relPath !== "string" || !isReproductionPackagePath(source.relPath) || !/\.unitypackage$/i.test(source.relPath)
    || typeof source.sha256 !== "string" || !/^[a-f0-9]{64}$/.test(source.sha256)) {
    throw appErr("INVALID_INPUT", "恢复预检需要有效的原包 SHA-256 和包路径。", 400);
  }
  return { assetId: Number(source.assetId), relPath: source.relPath, sha256: source.sha256 };
}

export async function createImportPlan(repo: Repo, input: ImportPlanInput, unity?: UnityMcp): Promise<PlanView> {
  const unitIds = [...new Set((input.unitIds ?? []).map(Number).filter((n) => Number.isFinite(n) && n > 0))];
  if (unitIds.length === 0) throw appErr("INVALID_INPUT", "unitIds 不能为空", 400);
  const projectPath = String(input.projectPath ?? "").trim();
  if (!projectPath) throw appErr("INVALID_INPUT", "projectPath 不能为空", 400);
  const units = repo.getUnitsByIds(unitIds);
  if (units.length !== unitIds.length) throw appErr("INVALID_INPUT", "存在不存在的 unitId", 400);
  const recoverySource = checkedRecoverySource(input.recoverySource);
  if (recoverySource && (units.length !== 1 || input.includeSuggested || input.rootFolderName
    || Number(units[0].asset_id) !== recoverySource.assetId || units[0].rel_path !== recoverySource.relPath)) {
    throw appErr("RECOVERY_SOURCE_MISMATCH", "恢复预检只能检查复现报告匹配的原始安装包。", 409);
  }
  const bad = units.find((u) => !u.importable);
  if (bad) throw appErr("INVALID_INPUT", "单元不可导入（policy=" + bad.policy + "）: " + bad.name, 400);
  const itemIds = [...new Set(units.map((u) => Number(u.item_id)))];
  if (itemIds.length !== 1) throw appErr("INVALID_INPUT", "一次计划只能属于同一个条目", 400);
  const itemId = itemIds[0]!;

  const extras = input.includeSuggested ? suggestedUnitRows(repo, units) : [];
  const all = [...units, ...extras];
  const rootFolderName = validateImportRootName(input.rootFolderName);
  if (rootFolderName && all.length !== 1) {
    throw appErr("INVALID_INPUT", "一次只导入一个素材包时可以设置新目录名", 400);
  }
  const selectedIds = new Set(units.map((u) => Number(u.id)));
  const checkedAt = nowIso();
  const projectExists = existsSync(projectPath);
  const relPaths = new Map<number, string>();
  // 必修 2：建计划期与"可信索引"比对需要资产行（sha256/sha256_state/size）。
  const assetById = new Map<number, AssetRow>();
  const precheckUnits: PrecheckUnit[] = all.map((u) => {
    const asset = repo.getAsset(Number(u.asset_id));
    if (asset) assetById.set(Number(u.asset_id), asset);
    const fpNow = asset ? fingerprintOf(asset, Number(u.size) || undefined) : null;
    const changed = !asset || String(fpNow) !== String(u.fingerprint);
    const exists = !!asset && String((asset as any).status ?? "present") === "present" && existsSync(String(asset.path));
    const mixed = u.policy === "mixed_unitypackage";
    const suggested = !selectedIds.has(Number(u.id));
    const status = changed ? "blocked" : suggested ? "suggested" : "pending";
    const error = changed ? "指纹已变化（单元=" + u.fingerprint + "，当前=" + fpNow + "）"
      : !exists ? (asset && String((asset as any).status ?? "present") !== "present"
        ? "素材不可用（status=" + String((asset as any).status) + "）：" + String(asset.path ?? "")
        : "原始文件不存在：" + String(asset?.path ?? ""))
      : null;
    relPaths.set(Number(u.id), String(u.rel_path ?? ""));
    return {
      unitId: Number(u.id), assetId: Number(u.asset_id), path: String(asset?.path ?? ""), name: String(u.name),
      policy: String(u.policy), fingerprint: u.fingerprint ?? null, fingerprintNow: fpNow, changed, fileExists: exists,
      mixed, importable: !!u.importable, status: error ? "blocked" : status, error,
    };
  });
  // Task 2：计划绑定**实际物理源字节**（每物理容器一次全内容 sha256；建后不可改写）。
  // 必修 1：建计划路径必须异步（无同步大文件读循环），与预检/执行共用 buildSourceSnapshotForRows。
  const sourceSnapshot = await buildSourceSnapshotForRows(precheckUnits.map((u) => ({
    unitId: u.unitId, assetId: u.assetId, relPath: relPaths.get(u.unitId) ?? "", path: u.path,
  })));
  const containerByKey = new Map(sourceSnapshot.containers.map((c) => [normalizePath(c.path), c]));
  if (recoverySource && containerByKey.get(normalizePath(precheckUnits[0].path))?.sha256 !== recoverySource.sha256) {
    throw appErr("RECOVERY_SOURCE_CHANGED", "当前安装包字节与复现清单不同。请重新核对目标工程。", 409);
  }
  let snapshotFailed = false;
  for (const u of precheckUnits) {
    const c = containerByKey.get(normalizePath(u.path));
    if (c && c.ok) continue;
    snapshotFailed = true;
    if (u.error) continue; // 保留更具体的原始错误（指纹变化/文件不存在）
    u.status = "blocked";
    u.error = "源文件物理快照不可读（" + (c?.error ?? "源文件不可读") + "）：" + u.path;
  }
  // 必修 2：索引之后、建计划之前磁盘可能已被替换（DB 未动、size/mtime 可能保持）。
  // 索引摘要可信（sha256_state=ok + 完整 64 hex + size）时必须与当前磁盘字节一致；不一致则
  // SOURCE_INDEX_STALE 阻断，绝不把当前磁盘的新字节绑定到旧索引元数据后返回 ready。
  const staleUnitIds = new Set<number>();
  const stalePaths: string[] = [];
  const untrustedPaths: string[] = [];
  for (const u of precheckUnits) {
    const c = containerByKey.get(normalizePath(u.path));
    if (!c || !c.ok) continue;
    const asset = assetById.get(u.assetId);
    const idxSha = String(asset?.sha256 ?? "").toLowerCase();
    const trusted = !!asset && String(asset.sha256_state ?? "") === "ok"
      && /^[0-9a-f]{64}$/.test(idxSha) && Number(asset.size) > 0;
    if (!trusted) { if (!untrustedPaths.includes(u.path)) untrustedPaths.push(u.path); continue; }
    if (Number(asset.size) === c.size && idxSha === c.sha256) continue;
    staleUnitIds.add(u.unitId);
    stalePaths.push(u.path);
    u.status = "blocked";
    u.error = "SOURCE_INDEX_STALE：建计划前磁盘内容已与索引摘要不一致（索引 size=" + Number(asset.size)
      + " sha=" + idxSha.slice(0, 12) + "…，磁盘 size=" + c.size
      + "）；拒绝把当前磁盘字节绑定到旧索引元数据，请重新扫描该条目后再建计划。";
  }
  const warnings: string[] = [];
  if (precheckUnits.some((u) => u.mixed)) warnings.push("包含混合 .unitypackage：将导入整个原始包（不拆分、不生成筛选包）");
  if (extras.length) warnings.push("已按建议加入 " + extras.length + " 个伴生单元（status=suggested，确认后可执行）");
  if (!projectExists) warnings.push("Unity 工程路径当前不存在或不可访问：" + projectPath);
  if (snapshotFailed) warnings.push("源文件物理快照不可读：计划已阻断（不会在无快照的情况下继续）");
  if (stalePaths.length) warnings.push("建计划前磁盘已变化（SOURCE_INDEX_STALE）：" + shortPaths(stalePaths) + "；计划已阻断，不会把当前磁盘字节绑定到旧索引元数据");
  // brief 要求：无可信索引时必须显式 warnings 登记残余，不得伪称"已证明与索引一致"。
  if (untrustedPaths.length) warnings.push("以下源文件没有完整可信索引摘要（sha256_state=ok 且 64 位 sha256），建计划只记录当前磁盘哈希，无法证明与索引一致，属已知残余：" + shortPaths(untrustedPaths));
  const projectDiffs: Array<ProjectImportDiff & { unitId: number }> = [];
  const previewProjectDiff = input.previewProjectDiff || !!recoverySource;
  let folderRenamePreview: FolderRenamePreview | undefined;
  if (unity && (previewProjectDiff || rootFolderName)) {
    for (const unit of precheckUnits) {
      const asset = assetById.get(unit.assetId);
      if (!asset || unit.status === "blocked") continue;
      const entries = await readRenameSource(asset, relPaths.get(unit.unitId) ?? "",
        previewProjectDiff ? MAX_PROJECT_DIFF_ENTRIES + 1 : undefined).catch(() => null);
      if (previewProjectDiff) {
        const diff: ProjectImportDiff = entries
          ? await checkProjectImportDiff(unity, projectPath, entries)
          : { state: "unavailable", reason: "未能完整读取包内清单" };
        projectDiffs.push({ ...diff, unitId: unit.unitId });
        if (diff.state === "checked" && diff.conflicts > 0) {
          unit.status = "blocked";
          unit.error = "Unity 工程中有 " + diff.conflicts + " 处路径或 GUID 冲突";
        }
      }
      if (rootFolderName) folderRenamePreview = entries
        ? await previewFolderRename(unity, projectPath, rootFolderName, entries)
        : { status: "skipped", message: "无法完整读取素材包，保留原目录" };
    }
  }
  if (recoverySource && !unity) projectDiffs.push({ unitId: precheckUnits[0].unitId, state: "unavailable", reason: "Unity 未连接" });
  const blocked = precheckUnits.some((u) => u.status === "blocked");
  const needsConfirm = extras.length > 0 || precheckUnits.some((u) => u.mixed || u.status === "suggested");
  const status = blocked ? "blocked" : needsConfirm ? "needs_confirmation" : "ready";
  const precheck = { checkedAt, projectPath, projectExists, units: precheckUnits, warnings, rootFolderName, folderRenamePreview,
    ...(previewProjectDiff ? { projectDiffs } : {}), ...(recoverySource ? { recoverySource } : {}),
  };
  const plan = repo.createImportPlan({ itemId, projectPath, policy: precheckUnits.some((u) => u.mixed) ? "mixed_unitypackage" : "single_unitypackage", status, precheck, sourceSnapshot });
  for (const u of precheckUnits) {
    repo.addImportPlanItem({ planId: plan.id, unitId: u.unitId, assetId: u.assetId, path: u.path, policy: u.policy, fingerprint: u.fingerprint, status: u.status, error: u.error ?? null });
  }
  return getPlanView(repo, plan.id)!;
}

/**
 * task-49：跨 item 选择 → 按 item 分组各建一个计划；单 item 保持原 PlanView 形状。
 * 组内失败隔离：某组建计划失败只返回该组 error，不影响其它组。
 */
export async function createImportPlanBatch(
  repo: Repo,
  input: ImportPlanInput,
  unity?: UnityMcp,
): Promise<{ single: true; view: PlanView } | { single: false; plans: any[] }> {
  const ids = [...new Set((input.unitIds ?? []).map(Number).filter((n) => Number.isFinite(n) && n > 0))];
  if (ids.length === 0) throw appErr("INVALID_INPUT", "unitIds 不能为空", 400);
  if (input.recoverySource !== undefined && ids.length !== 1) throw appErr("INVALID_INPUT", "每次恢复预检仅检查一个安装包。", 400);
  if (validateImportRootName(input.rootFolderName) && ids.length !== 1) {
    throw appErr("INVALID_INPUT", "一次只导入一个素材包时可以设置新目录名", 400);
  }
  const units = repo.getUnitsByIds(ids);
  if (units.length === 0) throw appErr("INVALID_INPUT", "unitIds 全部不存在", 400);
  const byItem = new Map<number, number[]>();
  for (const u of units) {
    const itemId = Number(u.item_id);
    if (!Number.isFinite(itemId) || itemId <= 0) continue;
    const arr = byItem.get(itemId) ?? [];
    arr.push(Number(u.id));
    byItem.set(itemId, arr);
  }
  const known = new Set(units.map((u) => Number(u.id)));
  const unknown = ids.filter((id) => !known.has(id));
  if (byItem.size <= 1 && unknown.length === 0) {
    return { single: true, view: await createImportPlan(repo, { ...input, unitIds: ids }, unity) };
  }
  const plans: any[] = [];
  for (const [itemId, groupIds] of byItem) {
    try {
      const view = await createImportPlan(repo, { ...input, unitIds: groupIds }, unity);
      plans.push({ itemId, ...view });
    } catch (e) {
      plans.push({ itemId, error: { code: String((e as any)?.code ?? "ERROR"), message: String((e as any)?.message ?? e) } });
    }
  }
  if (unknown.length) plans.push({ itemId: null, error: { code: "INVALID_INPUT", message: "存在不存在的 unitId: " + unknown.join(",") } });
  return { single: false, plans };
}

export function getPlanView(repo: Repo, planId: number): PlanView | null {
  const plan = repo.getImportPlan(planId);
  if (!plan) return null;
  const latest = repo.latestImportRun(planId);
  const inflight = repo.findInflightImportJob(planId);
  const summary = latest ? safeJson(latest.summary_json) : null;
  const err = summary && typeof summary === "object" ? (summary as any).error : null;
  return {
    plan, items: repo.listImportPlanItems(planId), precheck: safeJson(plan.precheck_json), jobId: inflight ? Number(inflight.id) : null,
    itemTitle: plan.item_title ?? null,
    run_id: latest ? Number(latest.id) : null,
    latestRun: latest ? {
      id: Number(latest.id), status: String(latest.status),
      started_at: latest.started_at ?? null, finished_at: latest.finished_at ?? null,
      summary, console_errors: safeJson(latest.console_errors),
    } : null,
    lastError: err && typeof err === "object" ? { code: String(err.code ?? "ERROR"), message: String(err.message ?? ""), ...(err.phase ? { phase: String(err.phase) } : {}) } : null,
    risks: safeJson(plan.risk_json), risk_state: plan.risk_state ?? null,
  };
}

function safeJson(text: string | null | undefined): any {
  if (!text) return null;
  try { return JSON.parse(text); } catch { return null; }
}

/** 人工确认：blocked 不可确认；suggested 条目转 pending。 */
/**
 * task-51 风险确认：confirm 必须带 riskAck。warning/unknown 未 ack → 409 RISK_REQUIRES_ACK；
 * blocked 未 ack → RISK_BLOCKED（blocked 即使 ack 也不放行）。ack 时间/摘要写进 risk_json。
 */
export function confirmImportPlan(repo: Repo, planId: number, opts: { riskAck?: boolean } = {}): PlanView {
  const plan = repo.getImportPlan(planId);
  if (!plan) throw appErr("NOT_FOUND", "计划不存在", 404);
  if (plan.status === "blocked" || plan.risk_state === "blocked") {
    throw appErr("RISK_BLOCKED", "计划被风险规则阻断，不能确认执行", 409);
  }
  if (Number(plan.user_confirmed) === 1 || !["ready", "needs_confirmation"].includes(String(plan.status))) {
    throw appErr("PLAN_NOT_CONFIRMABLE", "计划已确认、已开始或已结束，不能再次确认", 409);
  }
  const riskState = String(plan.risk_state ?? "");
  const preview = safeJson(plan.precheck_json);
  const diffs = Array.isArray(preview?.projectDiffs) ? preview.projectDiffs as ProjectImportDiff[] : [];
  if (preview?.recoverySource && (diffs.length !== 1 || diffs[0].state !== "checked")) {
    throw appErr("PROJECT_DIFF_UNAVAILABLE", "请连接目标 Unity 工程并重新核对差异后再确认恢复。", 409);
  }
  const overwrites = diffs.some((diff) => diff.state === "checked" && diff.existing > 0);
  if ((riskState === "warning" || riskState === "unknown" || overwrites) && opts.riskAck !== true) {
    throw appErr("RISK_REQUIRES_ACK", "计划包含风险内容，需要显式 riskAck 确认后才能执行", 409);
  }
  let riskJson = plan.risk_json ?? null;
  if (riskState === "warning" || riskState === "unknown") {
    const prev = safeJson(plan.risk_json) ?? {};
    riskJson = JSON.stringify({ ...prev, risk_ack_at: nowIso(), risk_ack_digest: String(prev.digest ?? "") });
  }
  for (const it of repo.listImportPlanItems(planId)) {
    if (it.status === "suggested") repo.updateImportPlanItem(it.id, { status: "pending" });
  }
  repo.updateImportPlan(planId, { user_confirmed: 1, status: "ready", ...(riskJson ? { risk_json: riskJson } : {}) });
  return getPlanView(repo, planId)!;
}

// ---------------------------------------------------------------- 执行

export interface ExecuteDeps {
  repo: Repo;
  unity: UnityMcp;
  stagingDir: string;
  log?: (m: string) => void;
  /** 导入命令返回后等 Unity 落盘的毫秒数（默认 1500） */
  waitMs?: number;
  /** 触发执行的 job id（写 staging 台账） */
  jobId?: number;
}

/** task-51：扫描工程 Assets 下全部 .meta 的 guid（读不了工程 → ok=false，调用方落 unknown）。 */
export function scanProjectGuids(projectPath: string, fileLimit = 200_000, onGuid?: (guid: string, assetPath: string) => void): { ok: boolean; guids: Set<string>; files: number } {
  const root = join(projectPath, "Assets");
  if (!existsSync(root)) return { ok: false, guids: new Set(), files: 0 };
  const guids = new Set<string>();
  const stack = [root];
  let files = 0;
  while (stack.length) {
    const dir = stack.pop()!;
    let entries: import("node:fs").Dirent[];
    try { entries = readdirSync(dir, { withFileTypes: true }); } catch { return { ok: false, guids, files }; }
    const fileNames = new Set(entries.filter((entry) => entry.isFile() || entry.isDirectory())
      .map((entry) => process.platform === "win32" ? entry.name.toLowerCase() : entry.name));
    for (const e of entries) {
      const full = join(dir, e.name);
      if (e.isDirectory()) { stack.push(full); continue; }
      if (!e.isFile() || !e.name.toLowerCase().endsWith(".meta")) continue;
      if (++files > fileLimit) return { ok: false, guids, files };
      const companion = e.name.slice(0, -5);
      if (!fileNames.has(process.platform === "win32" ? companion.toLowerCase() : companion)) continue;
      try {
        const guid = parseMetaGuid(readFileSync(full, "utf8"));
        if (guid) {
          guids.add(guid);
          onGuid?.(guid, full.slice(0, -5));
        }
      } catch { return { ok: false, guids, files }; }
    }
  }
  return { ok: true, guids, files };
}

export interface VerificationCoverage {
  ok: boolean; scope: "all" | "sampled"; expected: number; checked: number;
  found: number; missing: number; missingGuids: string[]; detail?: string;
  ambiguousGuids?: string[];
  locations?: { guid: string; path: string }[];
}

/** task-51：验证覆盖。≤500 全量比对；>500 抽样 500 并标 sampled；missing=0 才算 verified。 */
export function verifyCoverage(projectPath: string, expectedGuids: string[]): VerificationCoverage {
  const all = [...new Set(expectedGuids.map((g) => String(g).trim().toLowerCase()).filter(Boolean))];
  if (all.length === 0) return { ok: false, scope: "all", expected: 0, checked: 0, found: 0, missing: 0, missingGuids: [], detail: "没有可验证的期望 GUID" };
  const scope: "all" | "sampled" = all.length <= 500 ? "all" : "sampled";
  const list = scope === "all" ? all : all.slice(0, 500);
  const wanted = new Set(list);
  const paths = new Map<string, string | null>();
  const scan = scanProjectGuids(projectPath, undefined, (guid, assetPath) => {
    if (!wanted.has(guid)) return;
    if (paths.has(guid)) { paths.set(guid, null); return; }
    try {
      const st = lstatSync(assetPath);
      if (st.isFile() || st.isDirectory()) paths.set(guid, relative(projectPath, assetPath).replace(/\\/g, "/"));
    } catch { /* a .meta without its asset is not a location */ }
  });
  if (!scan.ok) return { ok: false, scope, expected: all.length, checked: 0, found: 0, missing: list.length, missingGuids: list.slice(0, 50), detail: "无法读取工程 Assets" };
  // A GUID appearing in multiple .meta files is not proof that the imported
  // asset is present at a unique location. Keep the run unknown so a duplicate
  // GUID cannot silently turn into a verified import.
  const ambiguousGuids = [...paths].filter(([, path]) => path === null).map(([guid]) => guid);
  if (ambiguousGuids.length) {
    return {
      ok: false, scope, expected: all.length, checked: 0, found: 0, missing: 0, missingGuids: [],
      ambiguousGuids: ambiguousGuids.slice(0, 50),
      detail: "工程中有重复的目标 GUID，无法确认素材的实际位置",
    };
  }
  const missing = list.filter((g) => !paths.has(g));
  const rank = (path: string) => /\.prefab$/i.test(path) ? 0 : /\.[^/]+$/.test(path) ? 1 : 2;
  const locations = [...paths].flatMap(([guid, path]) => path ? [{ guid, path }] : [])
    .sort((a, b) => rank(a.path) - rank(b.path) || a.path.localeCompare(b.path)).slice(0, 12);
  return { ok: true, scope, expected: all.length, checked: list.length, found: list.length - missing.length, missing: missing.length, missingGuids: missing.slice(0, 50), locations };
}

/** 执行前置校验（路由与 runner 共用）：blocked/confirm/指纹；不产生任何副作用。 */
/** task-51：计划级风险摘要（包内路径 + 外层 archive_entries；扫描器版本/摘要用于执行前一致性校验）。 */
export interface PlanRiskSummary {
  scannerVersion: number;
  digest: string;
  state: RiskState;
  hits: RiskHit[];
  scanned: number;
  truncated: boolean;
  itemDigests: Record<string, string>;
  generatedAt: string;
}
function digestOf(text: string): string { return createHash("sha256").update(text).digest("hex").slice(0, 16); }

/** 计算计划的当前风险（只读；不写库）。包内路径解析失败按 unknown，绝不猜 clear。 */
export async function computePlanRisk(repo: Repo, planId: number): Promise<PlanRiskSummary> {
  const items = repo.listImportPlanItems(planId);
  const ctx: AnalyzeCtx = { cache: new Map(), budget: { packages: 0, bytes: 0, started: Date.now() } };
  const all: string[] = [];
  const itemDigests: Record<string, string> = {};
  let incomplete = false;
  for (const it of items) {
    const asset = repo.getAsset(Number(it.asset_id));
    if (!asset) { incomplete = true; continue; }
    const direct = String(asset.kind) === "unitypackage" || String(asset.container) === "unitypackage";
    all.push(String(asset.path));
    let paths: string[] = [];
    if (direct) {
      paths = (repo.getUnityPackageAssets(asset.id) as any[]).map((r) => String(r.assetPath));
    }
    if (paths.length === 0) {
      const parsed = await readPackageAssetPaths(asset, String(it.rel_path ?? ""), ctx);
      if (parsed.ok) paths = parsed.paths; else incomplete = true;
    }
    // 外层容器条目同样是 Unity 包可能携带的内容
    if (!direct) paths.push(...(repo.getArchiveEntries(asset.id) as any[]).map((e) => String(e.path)));
    itemDigests[String(it.id)] = digestOf([...paths].sort().join("\n"));
    all.push(...paths);
  }
  // task-51/56：magic 检测只读真实磁盘文件前 ≤8B（包内虚拟路径读不到就返回 null，不猜）
  const magicReader = (p: string): string | null => {
    try {
      if (!existsSync(p) || !statSync(p).isFile()) return null;
      const fd = openSync(p, "r");
      try { const b = Buffer.alloc(8); const n = readSync(fd, b, 0, 8, 0); return b.subarray(0, n).toString("latin1"); }
      finally { closeSync(fd); }
    } catch { return null; }
  };
  const scan: RiskScanResult = scanPaths([...new Set(all)], { incomplete, magic: magicReader });
  return {
    scannerVersion: RISK_SCANNER_VERSION,
    digest: digestOf(items.map((it: any) => it.id + ":" + (itemDigests[String(it.id)] ?? "")).sort().join("|") + "|v" + RISK_SCANNER_VERSION),
    state: scan.state, hits: scan.hits.slice(0, 200), scanned: scan.scanned, truncated: scan.truncated,
    itemDigests, generatedAt: nowIso(),
  };
}

/** 建计划后写入风险；warning/unknown 要求人工确认，blocked 直接阻断（已确认计划不改状态）。 */
export async function applyPlanRisk(repo: Repo, planId: number): Promise<PlanView | null> {
  const risk = await computePlanRisk(repo, planId);
  const plan = repo.getImportPlan(planId);
  if (!plan) return null;
  let status = String(plan.status);
  if (!plan.user_confirmed && status !== "blocked") {
    if (risk.state === "blocked") status = "blocked";
    else if (risk.state === "warning" || risk.state === "unknown") status = "needs_confirmation";
  }
  repo.updateImportPlan(planId, { risk_json: JSON.stringify(risk), risk_state: risk.state, status });
  return getPlanView(repo, planId);
}

/**
 * 执行前 precheck（含风险重扫）：风险扫描器版本/摘要与计划快照不一致 → 写回新风险并 blocked。
 * 返回 risks 供 UI/日志；风险一致才允许继续执行。
 */
export async function precheckImportPlanWithRisk(repo: Repo, planId: number): Promise<{ plan: any; items: any[]; changed: any[]; risks: PlanRiskSummary }> {
  const checked = precheckImportPlan(repo, planId);
  // Task 2：先校验**实际磁盘字节**与计划不可变快照一致（HTTP 预检与作业真实入口共用此路径）。
  // 失败即在任何风险重扫/Unity/暂存/导入副作用之前阻断（计划置 blocked，旧快照永不更新）。
  await assertPlanSourcesIntact(repo, planId);
  const current = await computePlanRisk(repo, planId);
  const stored = safeJson(checked.plan.risk_json) as PlanRiskSummary | null;
  if (!stored) {
    // 计划由旧版本/服务直建时没有风险快照：先补扫一次；warning/unknown 要求确认，blocked 阻断。
    let status = String(checked.plan.status);
    if (!checked.plan.user_confirmed) {
      if (current.state === "blocked") status = "blocked";
      else if (current.state === "warning" || current.state === "unknown") status = "needs_confirmation";
    }
    repo.updateImportPlan(planId, { risk_json: JSON.stringify(current), risk_state: current.state, status });
    if (status === "blocked") throw appErr("RISK_BLOCKED", "包内风险规则阻断导入", 409);
    if (status === "needs_confirmation" && !checked.plan.user_confirmed) throw appErr("CONFIRM_REQUIRED", "风险扫描需要人工确认后才能执行", 409);
    return { ...checked, plan: { ...checked.plan, risk_json: JSON.stringify(current), risk_state: current.state, status }, risks: current };
  }
  const mismatch = Number(stored.scannerVersion) !== current.scannerVersion || String(stored.digest) !== current.digest || String(checked.plan.risk_state ?? "") !== current.state;
  if (mismatch) {
    const existingPrecheck = safeJson(checked.plan.precheck_json);
    const mergedPrecheck = {
      ...(existingPrecheck && typeof existingPrecheck === "object" && !Array.isArray(existingPrecheck) ? existingPrecheck : {}),
      checkedAt: nowIso(),
      riskChanged: true,
      previous: { scannerVersion: stored.scannerVersion, digest: stored.digest, state: stored.state },
      current: { scannerVersion: current.scannerVersion, digest: current.digest, state: current.state },
    };
    repo.updateImportPlan(planId, {
      risk_json: JSON.stringify(current), risk_state: current.state, status: "blocked",
      precheck_json: JSON.stringify(mergedPrecheck),
    });
    throw appErr("RISK_CHANGED", "风险扫描与计划快照不一致（版本/摘要变化），已阻断，请重新确认", 409);
  }
  return { ...checked, risks: stored };
}

export function precheckImportPlan(repo: Repo, planId: number): { plan: any; items: any[]; changed: any[] } {
  const plan = repo.getImportPlan(planId);
  if (!plan) throw appErr("NOT_FOUND", "计划不存在", 404);
  if (plan.status === "blocked") throw appErr("PLAN_BLOCKED", "计划已被阻断（precheck 失败）", 409);
  if (plan.risk_state === "blocked") throw appErr("RISK_BLOCKED", "计划被风险规则阻断，不能执行", 409);
  if (!plan.user_confirmed && (plan.risk_state === "warning" || plan.risk_state === "unknown")) {
    throw appErr("RISK_REQUIRES_ACK", "计划包含风险内容，需要 riskAck 确认后才能执行", 409);
  }
  if (!plan.user_confirmed && plan.status === "needs_confirmation") throw appErr("CONFIRM_REQUIRED", "计划需要人工确认后才能执行", 409);
  // 已执行/失败/执行中的计划不允许再次执行（外部副作用不可重放；需要重跑请重新建计划）
  if (!["ready", "needs_confirmation"].includes(String(plan.status))) {
    throw appErr("PLAN_NOT_EXECUTABLE", "计划当前状态不可执行: " + plan.status + "（不会自动/重复导入）", 409);
  }
  const items = repo.listImportPlanItems(planId).filter((it: any) => it.status !== "failed");
  if (items.length === 0) throw appErr("INVALID_INPUT", "计划没有可执行条目", 400);
  const changed = items.filter((it: any) => fingerprintNowOf(repo, it) !== it.fingerprint);
  if (changed.length) {
    repo.updateImportPlan(planId, { status: "blocked", precheck_json: JSON.stringify({ checkedAt: nowIso(), fingerprintChanged: changed.map((c: any) => c.id) }) });
    throw appErr("FINGERPRINT_CHANGED", "原始文件指纹已变化，计划已阻断（" + changed.length + " 项）", 409);
  }
  return { plan, items, changed: [] };
}

/** 作业失败/中断：把未完成的 run 标 interrupted、计划标 failed，防止自动重试外部导入。 */
export function markImportInterrupted(repo: Repo, planId: number, reason: string): void {
  const run = repo.latestImportRun(planId);
  if (run && (run.status === "running" || run.status === "pending")) {
    repo.updateImportRun(run.id, { status: "interrupted", finished_at: nowIso(), summary_json: JSON.stringify({ reason: String(reason).slice(0, 300) }) });
  }
  repo.updateImportPlan(planId, { status: "failed" });
}

/**
 * task-46：前置失败（Unity 离线/工程不匹配/指纹变化等）也要留下可审计的 failed run + 逐项 run_items，
 * 否则 plan=failed 但 run_id=null、用户看不到原因。
 */
function recordPreflightFailure(repo: Repo, planId: number, err: unknown): void {
  try {
    const plan = repo.getImportPlan(planId);
    if (!plan) return;
    const code = String((err as any)?.code ?? "ERROR");
    const message = String((err as Error)?.message ?? err);
    const items = repo.listImportPlanItems(planId);
    const run = repo.createImportRun({ planId, projectPath: plan.project_path });
    for (const it of items) {
      const ri = repo.addImportRunItem({ runId: run.id, planItemId: it.id, unitId: it.unit_id });
      repo.updateImportRunItem(ri.id, {
        status: "failed", started_at: nowIso(), finished_at: nowIso(),
        error: code + ": " + message, detail_json: JSON.stringify({ phase: "preflight" }),
      });
    }
    repo.updateImportRun(run.id, {
      status: "failed", finished_at: nowIso(),
      console_errors: JSON.stringify([code + ": " + message]),
      summary_json: JSON.stringify({ phase: "preflight", error: { code, message }, total: items.length, failed: items.length }),
    });
    // precheck 已把计划置 blocked（风险/指纹）时保留 blocked 语义，只有真正执行失败才落 failed
    const cur = repo.getImportPlan(planId);
    if (cur && !["blocked", "needs_confirmation"].includes(String(cur.status))) repo.updateImportPlan(planId, { status: "failed" });
  } catch { /* 审计记录失败不掩盖原始错误 */ }
}

/** task-51：staging 台账清理。verified/partial_success 结束即清理；unknown/failed 保留（供 7 天 sweep）。 */
export function cleanupStagingForRun(repo: Repo, runId: number, status: string, stagingDir: string): { removed: number; failed: number; kept: number } {
  const rows = repo.listStagingFiles({ runId, limit: 2000 });
  if (!["verified", "partial_success"].includes(status)) {
    for (const row of rows) {
      if (row.state === "in_use") repo.updateStagingFile(row.id, { state: "stale", last_used_at: nowIso() });
    }
    return { removed: 0, failed: 0, kept: rows.length };
  }
  let removed = 0; let failed = 0;
  for (const row of rows) {
    const path = String(row.path);
    repo.updateStagingFile(row.id, { state: "cleanup_pending" });
    try {
      const unsafe = unsafeStagingPath(stagingDir, path);
      if (unsafe) throw new Error(unsafe);
      removeStagedFile(stagingDir, path);
      repo.deleteStagingFile(row.id);
      removed++;
    }
    catch (e) {
      if ((e as any)?.code === "ENOENT") { repo.deleteStagingFile(row.id); removed++; continue; }
      failed++;
      repo.updateStagingFile(row.id, { state: "cleanup_failed", cleanup_error: String((e as Error)?.message ?? e).slice(0, 300), cleanup_attempts: Number(row.cleanup_attempts ?? 0) + 1 });
    }
  }
  return { removed, failed, kept: rows.length - removed - failed };
}

function stagingPathParts(root: string, path: string): string[] {
  const rel = relative(resolve(root), resolve(path));
  if (!rel || isAbsolute(rel) || rel === ".." || rel.startsWith(".." + sep)) return [];
  return rel.split(sep);
}

function unsafeStagingPath(root: string, path: string): string | null {
  const parts = stagingPathParts(root, path);
  if (parts.length === 0) return "越界路径，拒绝清理";
  let current = resolve(root);
  for (let depth = 0; depth <= parts.length; depth++) {
    const stat = lstatSync(current);
    if (stat.isSymbolicLink()) return "符号链接，拒绝清理";
    if (depth === parts.length ? !stat.isFile() : !stat.isDirectory()) return "路径类型不符，拒绝清理";
    if (depth < parts.length) current = join(current, parts[depth]);
  }
  return null;
}

function removeStagedFile(root: string, path: string): void {
  unlinkSync(path);
  let parent = dirname(resolve(path));
  while (stagingPathParts(root, parent).length > 0) {
    try { rmdirSync(parent); } catch { break; }
    parent = dirname(parent);
  }
}

export interface StagingSweepResult { candidates: number; removed: number; failed: number; skipped: number; errors: string[] }

/**
 * task-51：清理过期 staging（默认 >7 天且非活跃）。安全边界：
 * 路径必须在 stagingDir 内、拒绝符号链接、只删已登记行；dryRun 只报告不写库/不删文件。
 */
export function sweepStaging(repo: Repo, stagingDir: string, opts: { olderThanDays?: number; dryRun?: boolean; now?: number } = {}): StagingSweepResult {
  const days = Math.max(0, Number(opts.olderThanDays ?? 7));
  const dryRun = opts.dryRun === true;
  const nowMs = Number(opts.now ?? Date.now());
  const cutoff = new Date(nowMs - days * 86_400_000).toISOString();
  const rows = repo.listStaleStagingFiles(cutoff, 1000);
  const res: StagingSweepResult = { candidates: 0, removed: 0, failed: 0, skipped: 0, errors: [] };
  for (const row of rows) {
    const path = String(row.path);
    // Recheck the run before touching either its file or its registration.
    const run = row.run_id ? repo.getImportRun(Number(row.run_id)) : null;
    if (run && (run.status === "running" || run.status === "prechecking")) { res.skipped++; continue; }
    try {
      const unsafe = unsafeStagingPath(stagingDir, path);
      if (unsafe) {
        res.skipped++;
        res.errors.push(unsafe + ": " + path);
        if (!dryRun) repo.updateStagingFile(row.id, { cleanup_error: unsafe });
        continue;
      }
    } catch (e) {
      if ((e as any)?.code === "ENOENT") { res.candidates++; if (!dryRun) { repo.deleteStagingFile(row.id); res.removed++; } continue; }
      res.failed++; res.errors.push("无法 stat: " + path); continue;
    }
    res.candidates++;
    if (dryRun) continue;
    try { removeStagedFile(stagingDir, path); repo.deleteStagingFile(row.id); res.removed++; }
    catch (e) {
      res.failed++;
      repo.updateStagingFile(row.id, { state: "cleanup_failed", cleanup_error: String((e as Error)?.message ?? e).slice(0, 300), cleanup_attempts: Number(row.cleanup_attempts ?? 0) + 1 });
    }
  }
  return res;
}

/**
 * task-57：启动收养历史 staging 文件（生产可能已有未登记文件）。
 * 递归扫描 stagingDir：只认普通文件（拒符号链接/目录），跳过已登记 path_norm；登记 state='stale'，
 * last_used_at 用文件 mtime（过期判断基于历史时间）；返回收养数量。
 */
export function adoptLegacyStaging(repo: Repo, stagingDir: string, opts: { maxFiles?: number; maxDepth?: number } = {}): { adopted: number; skipped: number; errors: string[] } {
  const maxFiles = Math.max(1, Number(opts.maxFiles ?? 5000));
  const maxDepth = Math.max(1, Number(opts.maxDepth ?? 8));
  const res = { adopted: 0, skipped: 0, errors: [] as string[] };
  if (!existsSync(stagingDir)) return res;
  const root = lstatSync(stagingDir);
  if (root.isSymbolicLink() || !root.isDirectory()) {
    return { adopted: 0, skipped: 1, errors: ["暂存目录类型不符，拒绝收养: " + stagingDir] };
  }
  const walk = (dir: string, depth: number): void => {
    if (depth > maxDepth || res.adopted >= maxFiles) return;
    let entries: import("node:fs").Dirent[];
    try { entries = readdirSync(dir, { withFileTypes: true }); } catch { res.errors.push("无法读取目录 " + dir); res.skipped++; return; }
    for (const e of entries) {
      if (res.adopted >= maxFiles) return;
      const full = join(dir, e.name);
      if (e.isSymbolicLink()) { res.skipped++; res.errors.push("符号链接，拒绝收养: " + full); continue; }
      if (e.isDirectory()) { walk(full, depth + 1); continue; }
      if (!e.isFile()) { res.skipped++; continue; }
      let st: import("node:fs").Stats;
      try { st = lstatSync(full); } catch { res.skipped++; continue; }
      if (!st.isFile()) { res.skipped++; continue; }
      if (stagingPathParts(stagingDir, full).length === 0) { res.skipped++; res.errors.push("越界路径，拒绝收养: " + full); continue; }
      const existing = repo.getStagingFileByPath(full);
      if (existing) { res.skipped++; continue; }
      try {
        const row = repo.registerStagingFile({ path: full, size: Number(st.size) || 0, state: "stale" });
        repo.updateStagingFile(row.id, { last_used_at: new Date(st.mtimeMs).toISOString() });
        res.adopted++;
      } catch (e) { res.skipped++; res.errors.push("登记失败 " + full + ": " + String((e as Error)?.message ?? e)); }
    }
  };
  walk(stagingDir, 0);
  return res;
}

export function sweepStagingOnStartup(repo: Repo, stagingDir: string): StagingSweepResult {
  return sweepStaging(repo, stagingDir, { olderThanDays: 7, dryRun: false });
}

/** 执行计划：逐单元独立状态；命令返回 ≠ 验证成功。 */
export async function executeImportPlan(deps: ExecuteDeps, planId: number): Promise<{ run: any; items: any[] }> {
  const plan = deps.repo.getImportPlan(planId);
  if (!plan) throw appErr("NOT_FOUND", "计划不存在", 404);
  return withUnityProjectWrite(String(plan.project_path), () => runImportPlan(deps, planId));
}

const unityProjectWrites = new Map<string, Promise<unknown>>();

async function withUnityProjectWrite<T>(projectPath: string, run: () => Promise<T>): Promise<T> {
  const key = normalizePath(projectPath);
  const previous = unityProjectWrites.get(key) ?? Promise.resolve();
  const pending = previous.catch(() => undefined).then(run);
  unityProjectWrites.set(key, pending);
  try { return await pending; }
  finally { if (unityProjectWrites.get(key) === pending) unityProjectWrites.delete(key); }
}

async function runImportPlan(deps: ExecuteDeps, planId: number): Promise<{ run: any; items: any[] }> {
  const { repo, unity } = deps;
  const log = deps.log ?? (() => {});
  const current = repo.getImportPlan(planId);
  if (!current) throw appErr("NOT_FOUND", "计划不存在", 404);
  // 崩溃/租约丢失后的自动重领：已有未完成 run → 标 interrupted 并拒绝重跑（外部副作用不可重放）。
  if (current.status === "running") {
    const existing = repo.latestImportRun(planId);
    if (existing && existing.status === "running") {
      repo.updateImportRun(existing.id, { status: "interrupted", finished_at: nowIso(), summary_json: JSON.stringify({ reason: "previous import job lost/interrupted" }) });
      repo.updateImportPlan(planId, { status: "failed" });
      throw appErr("PLAN_INTERRUPTED", "该计划已有未完成的执行（已标记 interrupted），不会自动重试外部导入", 409);
    }
  }
  let checked: { plan: any; items: any[] };
  try {
    checked = await precheckImportPlanWithRisk(repo, planId);
  } catch (e) {
    recordPreflightFailure(repo, planId, e);
    throw e;
  }
  const { plan, items } = checked;
  const renamePrecheck = safeJson(plan.precheck_json);
  const configuredName: unknown = renamePrecheck?.rootFolderName;
  const rootFolderName = items.length === 1 && typeof configuredName === "string" ? configuredName : undefined;

  let editor: any;
  try {
    editor = await unityEditorInfo(unity);
    if (!editor?.projectPath) throw appErr("UNITY_UNAVAILABLE", "Unity 编辑器不可用或未返回工程路径", 409);
    if (normalizePath(String(editor.projectPath)) !== normalizePath(String(plan.project_path))) {
      throw appErr("PROJECT_MISMATCH", "Unity 当前工程与计划不一致：编辑器=" + editor.projectPath + "，计划=" + plan.project_path, 409);
    }
  } catch (e) {
    recordPreflightFailure(repo, planId, e);
    throw e;
  }

  const run = repo.createImportRun({ planId, projectPath: plan.project_path });
  const runItems = items.map((it: any) => ({ it, ri: repo.addImportRunItem({ runId: run.id, planItemId: it.id, unitId: it.unit_id }) }));
  repo.updateImportPlan(planId, { status: "running" });
  const consoleAll: string[] = [];
  let verified = 0; let partial = 0; let failed = 0; let unknown = 0; let cancelled = 0;
  let checkedTotal = 0; let expectedTotal = 0; const scopes: string[] = [];
  const verifyCtx: AnalyzeCtx = { cache: new Map(), budget: { packages: 0, bytes: 0, started: Date.now() } };

  for (const { it, ri } of runItems) {
    if (String(repo.getImportRun(run.id)?.status) === "cancelled") { cancelled++; continue; }
    let phase = "staging";
    let commandSent = false;
    let folderRename: Awaited<ReturnType<typeof finishImportFolderRename>> | undefined;
    try {
      const asset = repo.getAsset(Number(it.asset_id));
      if (!asset) throw appErr("NOT_FOUND", "资产不存在: " + it.asset_id, 404);
      // task-45：depth3 的 outer::inner::pkg 也递归解到 staging（原包内容，不生成筛选包）
      const stagedPath = await stageUnitPackage(asset, String(it.rel_path ?? ""), deps.stagingDir, String(it.unit_id));
      if (stagedPath !== asset.path) {
        let stagedSize = 0;
        try { stagedSize = statSync(stagedPath).size; } catch { /* 记录 0 也保留台账 */ }
        repo.registerStagingFile({ path: stagedPath, size: stagedSize, planId, runId: run.id, jobId: deps.jobId ?? null, state: "in_use" });
      }
      const preview = (renamePrecheck?.projectDiffs as Array<ProjectImportDiff & { unitId: number }> | undefined)
        ?.find((diff) => diff.unitId === Number(it.unit_id));
      let parsedEntries: PackageEntry[] | undefined;
      if (preview) {
        phase = "project_diff";
        parsedEntries = await readRenameEntries(stagedPath, MAX_PROJECT_DIFF_ENTRIES + 1);
        const diff = await checkProjectImportDiff(unity, String(plan.project_path), parsedEntries);
        if (diff.state === "unavailable") throw appErr("PROJECT_DIFF_UNAVAILABLE", "无法再次核对工程差异：" + diff.reason, 409);
        if (diff.conflicts > 0) {
          const first = diff.examples[0]?.path;
          throw appErr("PROJECT_DIFF_CONFLICT", "Unity 导入前发现 " + diff.conflicts + " 处路径或 GUID 冲突" + (first ? "，例如 " + first : ""), 409);
        }
        if (diff.existing > 0 && (preview.state !== "checked" || diff.existingDigest !== preview.existingDigest
          || !preview.existingDigest)) {
          throw appErr("PROJECT_DIFF_CHANGED", "待覆盖的工程文件已变化，请重新检查导入", 409);
        }
      }
      let rename: { move: { from: string; to: string }; entries: PackageEntry[] } | undefined;
      if (rootFolderName) {
        try {
          const preview = renamePrecheck?.folderRenamePreview as FolderRenamePreview | undefined;
          if (preview?.status === "skipped") {
            folderRename = { status: "skipped", message: preview.message, from: preview.from, to: preview.to };
          } else {
            const entries = parsedEntries ?? await readRenameEntries(stagedPath);
            const prepared = await prepareImportFolderRename(unity, String(plan.project_path), rootFolderName, entries);
            if ("reason" in prepared) folderRename = { status: "skipped", message: prepared.reason, from: prepared.from, to: prepared.to };
            else rename = { move: prepared, entries };
          }
        } catch {
          folderRename = { status: "skipped", message: "未能核对包内目录或当前 Unity 工程，保留原目录" };
        }
      }
      if (String(repo.getImportRun(run.id)?.status) === "cancelled") {
        cancelled++;
        transitionRunItem(repo, ri.id, "cancelled", { finished_at: nowIso(), error: "CANCELLED: user cancelled", detail_json: JSON.stringify({ phase: "staging", possible_side_effect: false }) });
        continue;
      }
      phase = "importing";
      transitionRunItem(repo, ri.id, "importing", { started_at: nowIso() });
      await clearUnityConsole(unity);
      const guardedProject = String(plan.project_path);
      const r = await importPackagesIntoUnity(unity, [stagedPath], guardedProject);
      if (r.failed.length > 0) {
        failed++;
        transitionRunItem(repo, ri.id, "failed", { finished_at: nowIso(), error: r.failed.join("; "), detail_json: JSON.stringify({ stagedPath, raw: r.raw, phase: "importing", possible_side_effect: false }) });
        continue;
      }
      if (r.queued.length === 0 && r.failed.length === 0) {
        commandSent = true;
        throw appErr("IMPORT_RESULT_UNKNOWN", "Unity 没有返回可识别的导入结果", 502);
      }
      commandSent = true; phase = "verifying";
      transitionRunItem(repo, ri.id, "import_command_completed", { detail_json: JSON.stringify({ stagedPath, queued: r.queued, raw: r.raw }) });
      transitionRunItem(repo, ri.id, "verifying");
      if (String(repo.getImportRun(run.id)?.status) === "cancelled") {
        cancelled++;
        transitionRunItem(repo, ri.id, "cancelled", { finished_at: nowIso(), error: "CANCELLED: user cancelled", detail_json: JSON.stringify({ phase: "verifying", possible_side_effect: true }) });
        continue;
      }
      await sleep(deps.waitMs ?? 1500);
      // 命令已发：先探活，读控制台内部会吞网络错误，不能作为断线判据
      if (!(await unitySessionHealthy(unity))) throw appErr("UNITY_DISCONNECTED", "Unity 会话在导入命令发出后断开（可能已产生副作用）", 409);
      const errs = await readUnityConsole(unity, ["error"], 20);
      consoleAll.push(...errs);
      // task-51：expected GUID ≤500 全量、>500 抽样；工程 .meta 全量扫描后比对
      let expectedGuids = rename?.entries.map((entry) => entry.guid) ?? repo.listUnitypackageGuids(Number(it.asset_id));
      if (expectedGuids.length === 0) {
        const parsed = await readPackageAssetPaths(asset, String(it.rel_path ?? ""), verifyCtx);
        if (parsed.ok) expectedGuids = parsed.guids;
      }
      const projectPath = String(plan.project_path);
      const cov = verifyCoverage(projectPath, expectedGuids);
      let locations = cov.locations;
      if (rename && cov.ok && cov.scope === "all" && cov.missing === 0 && errs.length === 0
        && repo.getImportRun(run.id)?.status !== "cancelled") {
        folderRename = await finishImportFolderRename(unity, projectPath, rename.move, rename.entries);
        if (folderRename.status !== "skipped") locations = verifyCoverage(projectPath, expectedGuids).locations;
      } else if (rename) {
        folderRename = { status: "skipped", message: "导入未通过完整验证或已取消，保留原目录", ...rename.move };
      }
      if (!cov.ok) {
        unknown++;
        const cur = String(repo.getImportRunItem(ri.id)?.status ?? "verifying");
        if (canTransitionRunItem(cur, "unknown")) {
          repo.updateImportRunItem(ri.id, {
            status: "unknown", finished_at: nowIso(), error: "UNKNOWN: " + (cov.detail ?? "无法验证"),
            detail_json: JSON.stringify({ phase: "verifying", possible_side_effect: true, verification: cov, policy: it.policy, relPath: it.rel_path, folderRename }),
          });
        }
        continue;
      }
      checkedTotal += cov.checked; expectedTotal += cov.expected; scopes.push(cov.scope);
      const detail = { stagedPath, consoleErrors: errs, verificationScope: cov.scope, checked: cov.checked, expected: cov.expected, found: cov.found, missing: cov.missing, missingGuids: cov.missingGuids, policy: it.policy, relPath: it.rel_path, locations, folderRename };
      if (cov.missing === 0 && errs.length === 0) {
        verified++;
        transitionRunItem(repo, ri.id, "verified", { finished_at: nowIso(), detail_json: JSON.stringify(detail) });
      } else {
        partial++;
        transitionRunItem(repo, ri.id, "partial_success", { finished_at: nowIso(), detail_json: JSON.stringify(detail) });
      }
    } catch (e) {
      const msg = (e as Error)?.message ?? String(e);
      const code = String((e as any)?.code ?? "");
      const unityCallPhase = phase === "importing" || phase === "verifying";
      const disconnected = commandSent || (unityCallPhase && /UPSTREAM|HTTP|session|connect|socket|ECONN|timeout|abort|disconnect/i.test(msg + " " + code));
      if (disconnected) {
        // 命令可能已送达：unknown（可能产生副作用），绝不自动重试
        unknown++;
        const curStatus = String(repo.getImportRunItem(ri.id)?.status ?? "importing");
        try {
          if (canTransitionRunItem(curStatus, "unknown")) {
            repo.updateImportRunItem(ri.id, { status: "unknown", finished_at: nowIso(), error: "UNKNOWN: " + msg, detail_json: JSON.stringify({ phase, possible_side_effect: commandSent, relPath: it.rel_path, policy: it.policy, folderRename }) });
          }
        } catch { /* 状态已终态 */ }
        log("import plan " + planId + " unit " + it.unit_id + " unknown: " + msg);
      } else {
        failed++;
        const curStatus = String(repo.getImportRunItem(ri.id)?.status ?? "importing");
        if (canTransitionRunItem(curStatus, "failed")) {
          repo.updateImportRunItem(ri.id, { status: "failed", finished_at: nowIso(), error: msg,
            detail_json: JSON.stringify({ relPath: it.rel_path, policy: it.policy, phase, possible_side_effect: false }) });
        }
        log("import plan " + planId + " unit " + it.unit_id + " failed: " + msg);
      }
    }
  }

  const runNow = repo.getImportRun(run.id);
  const wasCancelled = String(runNow?.status) === "cancelled";
  const status = wasCancelled ? "cancelled"
    : unknown > 0 ? "unknown"
    : failed === runItems.length ? "failed"
    : verified === runItems.length ? "verified"
    : "partial_success";
  const verificationScope = scopes.length === 0 ? null : scopes.some((s) => s === "sampled") ? "sampled" : "all";
  const updatedRun = repo.updateImportRun(run.id, {
    status, finished_at: nowIso(), console_errors: JSON.stringify(consoleAll.slice(0, 100)),
    verification_scope: verificationScope, checked_count: checkedTotal, expected_count: expectedTotal,
    summary_json: JSON.stringify({ total: runItems.length, verified, partial_success: partial, failed, unknown, cancelled, verificationScope, checked: checkedTotal, expected: expectedTotal, phase: wasCancelled ? "cancelled" : "done" }),
  });
  // verified/partial_success 结束后清 staging；unknown/failed 保留（7 天后 sweep）
  cleanupStagingForRun(repo, run.id, status, deps.stagingDir);
  const planStatus = status === "verified" || status === "partial_success" ? "executed" : status;
  repo.updateImportPlan(planId, { status: planStatus });
  return { run: updatedRun, items: repo.listImportRunItems(run.id) };
}

/**
 * task-51：取消执行（不自动重试）。已进入导入/验证阶段的 item 标 possible_side_effect=true。
 * 幂等：终态 run 原样返回。
 */
export function cancelImportRun(repo: Repo, runId: number): { run: any; items: any[] } {
  const run = repo.getImportRun(runId);
  if (!run) throw appErr("NOT_FOUND", "执行记录不存在", 404);
  const terminal = ["verified", "partial_success", "failed", "unknown", "cancelled", "interrupted"];
  if (!terminal.includes(String(run.status))) {
    let possible = false;
    for (const it of repo.listImportRunItems(runId)) {
      if (["verified", "partial_success", "failed", "unknown", "cancelled"].includes(String(it.status))) continue;
      const phase = String(it.status);
      const sideEffect = ["importing", "import_command_completed", "verifying"].includes(phase);
      if (sideEffect) possible = true;
      if (canTransitionRunItem(phase, "cancelled")) {
        repo.updateImportRunItem(it.id, {
          status: "cancelled", finished_at: nowIso(), error: "CANCELLED: user cancelled",
          detail_json: JSON.stringify({ phase, possible_side_effect: sideEffect }),
        });
      }
    }
    repo.updateImportRun(runId, {
      status: "cancelled", finished_at: nowIso(),
      summary_json: JSON.stringify({ phase: "cancelled", possible_side_effect: possible }),
    });
  }
  return getRunView(repo, runId)!;
}

interface ImportRunView { run: any; items: any[]; retryFolderName?: string }

export function getRunView(repo: Repo, runId: number): ImportRunView | null {
  const run = repo.getImportRun(runId);
  if (!run) return null;
  const items = repo.listImportRunItems(runId);
  const item = items.length === 1 ? items[0] : undefined;
  const renameStatus = safeJson(item?.detail_json)?.folderRename?.status;
  if (run.status !== "verified" || item?.status !== "verified" || !["skipped", "unknown"].includes(renameStatus)) return { run, items };
  const name: unknown = safeJson(repo.getImportPlan(Number(run.plan_id))?.precheck_json)?.rootFolderName;
  return { run, items, retryFolderName: typeof name === "string" && name ? name : undefined };
}

/** 补做已验证导入的改名，按记录里的物理包快照与当前工程重新核对。 */
export async function retryImportFolderRename(repo: Repo, unity: UnityMcp, runId: number): Promise<ImportRunView> {
  const run = repo.getImportRun(runId);
  if (!run) throw appErr("NOT_FOUND", "执行记录不存在", 404);
  return withUnityProjectWrite(String(run.project_path), async () => {
    const view = getRunView(repo, runId)!;
    const item = view.items[0];
    const detail = safeJson(item?.detail_json);
    if (view.run.status === "verified" && detail?.folderRename?.status === "renamed") return view;
    if (!view.retryFolderName) throw appErr("CONFLICT", "这次导入没有待补做的目录改名", 409);
    const plan = repo.getImportPlan(Number(view.run.plan_id));
    const stored = safeJson(plan?.source_snapshot_json) as SourceSnapshot | null;
    const planItems = plan ? repo.listImportPlanItems(plan.id) : [];
    const source = planItems[0];
    if (!plan || normalizePath(String(plan.project_path)) !== normalizePath(String(view.run.project_path))
      || !stored || stored.version !== SOURCE_SNAPSHOT_VERSION || !Array.isArray(stored.units) || !Array.isArray(stored.containers)
      || stored.units.length !== 1 || planItems.length !== 1 || source.id !== item.plan_item_id
      || source.unit_id !== item.unit_id || stored.units[0]?.assetId !== Number(source.asset_id)) {
      throw appErr("CONFLICT", "找不到与这次导入一致的素材包记录", 409);
    }
    const asset = repo.getAsset(Number(source.asset_id));
    if (!asset || asset.status !== "present" || normalizePath(asset.path) !== normalizePath(String(source.path))) {
      throw appErr("SOURCE_UNAVAILABLE", "原素材包不在导入时记录的位置", 409);
    }
    const verdict = compareSourceSnapshots(stored, await buildSourceSnapshot(repo, plan.id));
    if (!verdict.ok) throw appErr(verdict.code ?? "SOURCE_CHANGED", "原素材包已变化或不可读，无法核对改名范围", 409);
    let entries: PackageEntry[];
    try { entries = await readRenameSource(asset, String(source.rel_path ?? "")); }
    catch { throw appErr("RENAME_PACKAGE_INCOMPLETE", "无法完整读取导入时的素材包", 409); }
    const move = packageFolderMove(entries, view.retryFolderName);
    const folderRename = "reason" in move
      ? { status: "skipped" as const, message: move.reason, from: move.from, to: move.to }
      : await finishImportFolderRename(unity, String(view.run.project_path), move, entries);
    let locations = detail.locations;
    if (folderRename.status === "renamed") {
      const coverage = verifyCoverage(String(view.run.project_path), entries.map((entry) => entry.guid));
      locations = coverage.locations ?? locations;
    }
    repo.updateImportRunItem(item.id, { detail_json: JSON.stringify({ ...detail, locations, folderRename }) });
    return getRunView(repo, runId)!;
  });
}
