/**
 * 扫描变更中心（M1）——把一轮扫描变成**可确认的持久化清单**，用户勾选后再应用。
 *
 * 设计边界（与 docs 一致）：
 *  - 预览只读：生成阶段不写 items/assets，只写 scan_preview_*；
 *  - 应用只做三件事：登记新文件 / 重新索引变化的文件 / 把确认缺失的资产标 missing；
 *    **不移动、不删除原始文件，也不自动合并重复项**；
 *  - 判缺沿用 M0 门控：只有完整可信的扫描才提出 missing 项；
 *  - 应用前逐条重新 stat（path + size + mtime），与预览时不一致即标 stale，绝不按旧快照写库；
 *  - 同名同尺寸只能产生"疑似重复"提示，不构成合并依据。
 *
 * v0.6.0 阶段 A：分类改为**可流式喂入**（createPreviewClassifier），走 walkCandidates 的 onBatch，
 * 避免"全量 ScannedFile 数组 + 全量 rows 数组"同时驻留；行序与语义与旧的 classifyPreview 完全一致。
 */
import { statSync } from "node:fs";
import { basename } from "node:path";
import { normalizePath } from "../../../../packages/core/src/pathnorm";
import { missingWriteGate, SKIP_DIR, walkCancelledError, walkCandidates, type ScanIssue, type ScanStats, type ScannedFile, type ScanWalkProgress } from "./scan";
import { createAssetPathInspector } from "./item-asset-scan";
import { scanChangedPaths, scanRelativeParts, type ScanChanges } from "./scan-changes";
import { now, sha256Text } from "../util";
import type { Repo } from "../db/repo";
import type { ScanApplyEntry } from "../../../../packages/core/src/scan-ownership";
import { planScanOwnership, readScanOwnership } from "./scan-ownership";

export const PREVIEW_GENERATOR_VERSION = 1;

export type PreviewChange = "new" | "unchanged" | "changed" | "missing" | "duplicate_suspected" | "unreadable" | "error";
export interface PreviewCounts { total: number; new: number; unchanged: number; changed: number; missing: number; duplicate_suspected: number; unreadable: number; error: number }
export interface PreviewRow {
  path: string; path_norm: string; change: PreviewChange;
  size?: number | null; mtime?: string | null; prevSize?: number | null; prevMtime?: string | null;
  assetId?: number | null; itemId?: number | null; container?: string | null; kind?: string | null; detail?: unknown;
}

const emptyCounts = (): PreviewCounts => ({ total: 0, new: 0, unchanged: 0, changed: 0, missing: 0, duplicate_suspected: 0, unreadable: 0, error: 0 });

/** 预览生成进度（v0.6.0 阶段 A：给上层报进度，不改变任何落库语义）。 */
export interface PreviewProgress extends ScanWalkProgress {
  phase: "walk" | "verify" | "classify" | "commit";
  rows: number;
}

export interface PreviewGenerateOptions {
  strategy?: "quick" | "full";
  changes?: ScanChanges;
  /** 每批扫描回调后、分类完成时、落库完成时各调一次；异常被吞掉（进度不许拖垮预览）。 */
  onProgress?: (p: PreviewProgress) => void;
  /** 透传给 walkCandidates 的批大小。 */
  batchSize?: number;
  /** 取消信号；中止会抛 code="CANCELLED"。 */
  signal?: AbortSignal;
  /**
   * **opt-in（默认关闭）**：本轮最多保留多少条候选（透传 walkCandidates.limit）。
   * 不传 = 完全沿用旧行为（walk 的默认上限 20000 仍是硬上限，只是不额外记"被这个 limit 截断"的说明）。
   * 显式传入且真的被截断时：state 会因 complete=false 变成 partial，scan_json 里带 limit/limitNote，
   * 供 UI 明确告诉用户"这次只看了前 N 个候选"。不改变 counts/planHash 的口径，也不需要 bump
   * PREVIEW_GENERATOR_VERSION（rows 与 state 本来就参与 planHash）。
   */
  limit?: number;
}

/** 可流式喂入的预览分类器：先按批 push(文件)，最后 finish(扫描统计) 收尾得到完整 rows/counts/gate。 */
export interface PreviewClassifier {
  readonly rows: PreviewRow[];
  /** 喂入一批候选文件（行序 = 喂入顺序，与一次性 classifyPreview 完全一致）。 */
  push(files: ScannedFile[]): void;
  /** 收尾：判缺（过 missingWriteGate）+ 读取失败行 + 计数。 */
  finish(scan: Pick<ScanStats, "truncated" | "errorCount" | "readability" | "errors">, options?: {
    maxDepth: number; changesOnly: boolean; verifiedMissing?: ReadonlySet<number>;
  }): { rows: PreviewRow[]; counts: PreviewCounts; gate: { allowed: boolean; reasons: string[] } };
}

/**
 * 建一个预览分类器（读一次库内 existing 资产，之后逐批分类）。
 * 性能：疑似重复提示用「size + 小写 basename」建索引，避免旧写法 O(新文件 × 已有资产) 的 filter
 * （实测 2000×2000 已 24ms，20000×20000 会到秒级并卡住事件循环）。
 */
export function createPreviewClassifier(repo: Repo, scanPath: string): PreviewClassifier {
  const root = normalizePath(scanPath);
  const existing = repo.presentAssetsUnderPath(root);
  const byPath = new Map(existing.map((a) => [a.path_norm, a]));
  const retired = new Map(repo.safeCleanupRetiredUnderPath(root).map((a) => [a.path_norm, a]));
  const existingByNameSize = new Map<string, typeof existing>();
  for (const a of existing) {
    const key = Number(a.size) + "|" + basename(normalizePath(a.path));
    const list = existingByNameSize.get(key);
    if (list) list.push(a);
    else existingByNameSize.set(key, [a]);
  }
  const seen = new Set<string>();
  const rows: PreviewRow[] = [];

  const push = (files: ScannedFile[]): void => {
    for (const f of files) {
      const pn = normalizePath(f.path);
      seen.add(pn);
      const suppressed = retired.get(pn);
      if (suppressed && Number(suppressed.size) === f.size && (suppressed.mtime ?? "") === f.mtime) continue;
      const cur = byPath.get(pn);
      if (cur) {
        const same = Number(cur.size) === f.size && (cur.mtime ?? "") === f.mtime;
        rows.push({
          path: f.path, path_norm: pn, change: same ? "unchanged" : "changed",
          size: f.size, mtime: f.mtime, prevSize: cur.size, prevMtime: cur.mtime,
          assetId: cur.id, itemId: cur.item_id, container: f.container, kind: f.kind,
        });
        continue;
      }
      // 弱重复提示：同名 + 同尺寸的已有资产。**只提示**，用户接受后仍按新文件登记。
      const dup = existingByNameSize.get(Number(f.size) + "|" + basename(pn)) ?? [];
      rows.push({
        path: f.path, path_norm: pn, change: dup.length ? "duplicate_suspected" : "new",
        size: f.size, mtime: f.mtime, assetId: null, itemId: null, container: f.container, kind: f.kind,
        detail: dup.length ? { hint: "存在同名同尺寸的已有资产（仅供参考，不会自动合并）", matches: dup.slice(0, 5).map((a) => a.path) } : undefined,
      });
    }
  };

  const finish: PreviewClassifier["finish"] = (scan, options) => {
    // 判缺沿用 M0 门控：不完整的一轮不提出 missing（"没看到"可能只是"没读到"）
    const gate = options?.verifiedMissing ? { allowed: true, reasons: [] } : missingWriteGate(scan);
    if (gate.allowed) {
      for (const a of existing) {
        if (seen.has(a.path_norm)) continue;
        if (options) {
          const parts = scanRelativeParts(scanPath, a.path);
          if (!parts || parts.length > options.maxDepth + 1 || parts.some((segment) => SKIP_DIR.has(segment))) continue;
          if (options.verifiedMissing && !options.verifiedMissing.has(a.id)) continue;
        }
        rows.push({ path: a.path, path_norm: a.path_norm, change: "missing", prevSize: a.size, prevMtime: a.mtime, assetId: a.id, itemId: a.item_id });
      }
    }
    // 读取失败：readdir 失败记 error（目录），stat 失败记 unreadable（条目存在但读不到）
    for (const e of scan.errors) pushIssue(rows, e);

    const counts = emptyCounts();
    const result = options?.changesOnly ? rows.filter((r) => r.change !== "unchanged") : rows;
    for (const r of result) { counts.total++; counts[r.change] = (counts[r.change] ?? 0) + 1; }
    return { rows: result, counts, gate };
  };

  return { rows, push, finish };
}

/** 把扫描结果与库内现有资产对齐，产出逐条变化（一次性版本；行序/语义与 createPreviewClassifier 一致）。 */
export function classifyPreview(
  repo: Repo,
  scanPath: string,
  files: ScannedFile[],
  scan: Pick<ScanStats, "truncated" | "errorCount" | "readability" | "errors">,
): { rows: PreviewRow[]; counts: PreviewCounts; gate: { allowed: boolean; reasons: string[] } } {
  const c = createPreviewClassifier(repo, scanPath);
  c.push(files);
  return c.finish(scan);
}

function pushIssue(rows: PreviewRow[], e: ScanIssue): void {
  rows.push({
    path: e.path, path_norm: normalizePath(e.path), change: e.op === "stat" ? "unreadable" : "error",
    detail: { op: e.op, code: e.code, message: e.message },
  });
}

async function verifiedScopedMissing(repo: Repo, root: string, maxDepth: number, scopes: string[], files: ScannedFile[], limit: number, signal?: AbortSignal) {
  const seen = new Set(files.map((file) => normalizePath(file.path)));
  const verified = new Set<number>();
  const inspect = createAssetPathInspector(repo);
  for (const scope of scopes) {
    for (const found of repo.presentAssetsUnderPath(normalizePath(scope))) {
      if (signal?.aborted) throw walkCancelledError();
      if (verified.has(found.id) || seen.has(found.path_norm)) continue;
      const parts = scanRelativeParts(root, found.path);
      if (!parts || parts.length > maxDepth + 1 || parts.some((name) => SKIP_DIR.has(name))) continue;
      const asset = repo.getAsset(found.id);
      if (!asset || asset.path_norm !== found.path_norm || asset.status !== "present") continue;
      const current = await inspect(asset);
      if (current.state === "unavailable") return null;
      if (current.state === "missing") verified.add(asset.id);
      if (verified.size + files.length > limit) return null;
    }
  }
  return verified;
}

/**
 * 生成预览（在 scan job 里跑）：遍历 → 对齐 → 落库 → 状态 ready/partial/failed + planHash。
 * v0.6.0 阶段 A：走 walkCandidates 的 onBatch 流式分类（每批一次 push），可选 onProgress 报进度；
 * 落库仍是一次 replaceScanPreviewItems（预览是快照语义，repo 不做增量接口）。
 *
 * v0.6.1-A：**limit 是 opt-in**（见 PreviewGenerateOptions.limit）。不传时行为与之前逐字节一致；
 * 显式传入且被截断时才在 scan_json 记 limit/limitNote（state 由 complete=false 自然变 partial）。
 * rows 仍需要全量驻留（要一次落库），因此本函数的内存上界由 limit 决定，而不是由调用方"随手不传"决定。
 */
export async function generateScanPreview(
  repo: Repo,
  previewId: number,
  log: (m: string) => void = () => {},
  opts: PreviewGenerateOptions = {},
): Promise<{ state: string; counts: PreviewCounts; gate: { allowed: boolean; reasons: string[] } }> {
  const p = repo.getScanPreview(previewId);
  if (!p) throw new Error("预览不存在: " + previewId);
  const deep = !!p.deep;
  let priorScan: any = {};
  try { priorScan = p.scan_json ? JSON.parse(p.scan_json) : {}; } catch { priorScan = {}; }
  const partition = priorScan.partition && typeof priorScan.partition === "object" ? priorScan.partition : null;
  const maxDepth = Number.isInteger(partition?.maxDepth) ? Math.max(0, Math.min(10, partition.maxDepth)) : deep ? 10 : 6;
  const walkMaxDepth = partition?.rootFilesOnly === true ? 0 : maxDepth;
  const notify = (q: PreviewProgress): void => { try { opts.onProgress?.(q); } catch { /* 进度回调不许拖垮预览 */ } };
  notify({ phase: "walk", path: p.path, files: 0, dirs: 0, bytes: 0, errors: 0, rows: 0 });
  const tracked = !partition && opts.strategy ? (await opts.changes?.open(p.path, maxDepth) ?? null) : null;
  const pending = opts.strategy === "quick" && tracked?.pending();
  const limit = opts.limit ?? 20000;
  const delta = pending && tracked && await scanChangedPaths(p.path, tracked.canonical, pending, maxDepth, limit, opts.signal,
    (progress) => notify({ ...progress, phase: "verify", rows: 0 }));
  const verifiedMissing = delta && await verifiedScopedMissing(repo, p.path, maxDepth, delta.scopes, delta.stats.filesOut, limit, opts.signal);
  const quick = !!(verifiedMissing && tracked && await tracked.current());
  const fallbackReason = opts.strategy === "quick" && !quick
    ? !tracked ? "watch_unavailable"
      : !pending ? "no_current_process_baseline"
        : !delta ? "changed_paths_unverified"
          : !verifiedMissing ? "missing_scope_unverified" : "watch_continuity_lost"
    : null;
  const classifier = createPreviewClassifier(repo, p.path);
  let linked = false;
  if (!quick) tracked?.reset();
  const scan = quick && delta ? delta.stats : await walkCandidates(p.path, {
    maxDepth: walkMaxDepth,
    batchSize: opts.batchSize,
    signal: opts.signal,
    ...(opts.limit === undefined ? {} : { limit: opts.limit }),
    onLink: () => { linked = true; },
    onProgress: (progress) => notify({ ...progress, phase: "walk", rows: classifier.rows.length }),
    onBatch: (files) => classifier.push(files),
  });
  if (quick) classifier.push(scan.filesOut);
  if (opts.signal?.aborted) throw walkCancelledError();
  const summaryProgress = { path: p.path, files: scan.files, dirs: scan.dirs, bytes: scan.bytes, errors: scan.errorCount };
  notify({ ...summaryProgress, phase: "classify", rows: classifier.rows.length });
  const { rows, counts, gate } = classifier.finish(scan, { maxDepth: walkMaxDepth, changesOnly: quick,
    verifiedMissing: quick && verifiedMissing ? verifiedMissing : undefined,
  });
  notify({ ...summaryProgress, phase: "commit", rows: rows.length });
  const rootReadable = scan.readability.rootReadable;
  const state = !rootReadable ? "failed" : scan.complete || quick ? "ready" : "partial";
  planScanOwnership(repo, previewId, p.path, rows);
  const planHash = sha256Text(JSON.stringify({
    v: PREVIEW_GENERATOR_VERSION, path: normalizePath(p.path), deep, maxDepth: walkMaxDepth, rootFilesOnly: partition?.rootFilesOnly === true, state,
    items: rows.map((r) => [r.path_norm, r.change]).sort((a, b) => String(a[0]).localeCompare(String(b[0]))),
  }));
  // v0.6.1 FIX-01：终态 CAS（scanning→ready/partial/failed）。被取消/被清扫后迟到的结果整体丢弃，
  // 不再写条目/错误，也不把 cancelled 覆盖回 ready。
  const updated = repo.updateScanPreviewIf(previewId, ["scanning"], {
    state, plan_hash: planHash,
    truncated: scan.truncated ? 1 : 0, complete: scan.complete ? 1 : 0,
    files: scan.files, dirs: scan.dirs, bytes: scan.bytes, error_count: scan.errorCount,
    counts_json: JSON.stringify(counts),
    scan_json: JSON.stringify({
      ...(partition ? { partition } : {}),
      readability: scan.readability, missingProposed: gate.allowed, reasons: gate.reasons,
      ...(opts.strategy && { strategy: quick ? "quick" : "full", fallback: opts.strategy === "quick" && !quick, ...(fallbackReason ? { fallbackReason } : {}) }),
      // opt-in 上限说明：只有调用方显式传 limit 才写这两个字段（不传 = 旧行为，scan_json 不多任何键）
      ...(opts.limit === undefined ? {} : {
        limit: opts.limit,
        limitNote: scan.truncated ? "仅扫描了前 " + opts.limit + " 个候选（truncated），本轮不是完整树" : null,
      }),
    }),
    error: rootReadable ? null : "根目录不可读（readdir 失败），本轮结果不可用于判缺",
    finished_at: now(),
  });
  if (!updated) {
    const cur = repo.getScanPreview(previewId);
    log("preview " + previewId + ": result discarded (state=" + (cur?.state ?? "gone") + ")");
    return { state: String(cur?.state ?? "cancelled"), counts, gate };
  }
  repo.replaceScanPreviewItems(previewId, rows);
  if (scan.errors.length) {
    repo.addScanPreviewErrors(previewId, scan.errors.map((e) => ({ stage: "walk:" + e.op, path: e.path, code: e.code, message: e.message })));
  }
  if (!quick && scan.complete && !linked) {
    await tracked?.saveBaseline(rows.filter((row) => row.change !== "unchanged").map((row) => row.path));
  }
  log("preview " + previewId + ": state=" + state + " files=" + scan.files + " counts=" + JSON.stringify(counts) + (gate.allowed ? "" : " missingSkipped(" + gate.reasons.join(",") + ")"));
  return { state, counts, gate };
}

export interface ApplyPlan {
  files: string[];
  missingIds: { id: number; pathNorm: string }[];
  items: ScanApplyEntry[];
  stale: { id: number; path: string; reason: string }[];
  requested: number;
}

/**
 * 应用前重验：逐条重新 stat，与预览快照（size + mtime）不一致 → stale（不写库，要求重新预览）。
 * 只做元数据核对：size+mtime 一致不等于内容绝对没变（首版不额外哈希，避免大量 IO）。
 */
export function buildApplyPlan(repo: Repo, previewId: number, opts: { itemKeys?: string[]; retryFailedOnly?: boolean } = {}): ApplyPlan {
  const items = repo.scanPreviewItemsForApply(previewId, { keys: opts.itemKeys, retryFailedOnly: opts.retryFailedOnly });
  const plan: ApplyPlan = { files: [], missingIds: [], items: [], stale: [], requested: items.length };
  for (const it of items) {
    if (it.change === "missing") {
      // 预览说"资产已消失"：应用前确认它仍然不存在（又出现了 → stale，别再标缺失）
      if (it.path && fileExists(it.path)) {
        plan.stale.push({ id: it.id, path: it.path, reason: "文件又出现了（预览已过期）" });
        continue;
      }
      if (it.asset_id) {
        const asset = repo.getAsset(Number(it.asset_id));
        // A retained asset ID may have been explicitly relocated since this
        // preview. Never let the old path decision affect its new location.
        if (!asset || asset.status !== "present" || normalizePath(asset.path) !== normalizePath(it.path_norm)) {
          plan.stale.push({ id: it.id, path: it.path, reason: "素材路径或状态已变化，预览已过期" });
          continue;
        }
        plan.missingIds.push({ id: Number(it.asset_id), pathNorm: it.path_norm });
        plan.items.push({ id: it.id, pathNorm: it.path_norm, change: it.change, assetId: Number(it.asset_id) });
        continue;
      }
      plan.items.push({ id: it.id, pathNorm: it.path_norm, change: it.change });
      continue;
    }
    const st = statSafe(it.path);
    if (!st) { plan.stale.push({ id: it.id, path: it.path, reason: "文件已不存在" }); continue; }
    if (Number(it.size) !== st.size || (it.mtime ?? "") !== st.mtime) {
      plan.stale.push({ id: it.id, path: it.path, reason: "文件已变化（size/mtime 与预览不一致）" });
      continue;
    }
    const ownership = readScanOwnership(it.detail_json);
    if (ownership?.review && !ownership.confirmed) continue;
    plan.files.push(it.path);
    plan.items.push({
      id: it.id, pathNorm: it.path_norm, change: it.change, assetId: it.asset_id ?? undefined,
      ownership: ownership ? { target: ownership.confirmed ?? ownership.proposed, size: st.size, mtime: st.mtime, confirmed: !!ownership.confirmed } : undefined,
    });
  }
  return plan;
}

/**
 * apply 收尾（在 scan job 的 matching 之后调用）：逐条判定"真的登记成功了吗"。
 * 判定依据是**库里的现状**（asset 是否按该路径存在），而不是"跑过没报错"；索引失败由 job 事件里的
 * partial_failures（target=asset:<id>）反查，二者任一不满足即记为失败并允许之后单项重试。
 */
export function finalizeApplyRun(
  repo: Repo,
  payload: { applyRunId: number; previewId: number; applyItems?: ScanApplyEntry[]; staleCount?: number },
  visibleFailures: { kind: string; target: string; message: string }[],
  log: (m: string) => void = () => {},
): { applied: number; failed: number; state: string } {
  const failedAssets = new Set(visibleFailures.filter((f) => f.target.startsWith("asset:"))
    .map((f) => Number(f.target.slice("asset:".length))).filter((n) => Number.isFinite(n)));
  const failedPreviewItems = new Map(visibleFailures.filter((f) => f.target.startsWith("scan_preview_item:"))
    .map((f) => [Number(f.target.slice("scan_preview_item:".length)), f.message] as const));
  let applied = 0; let failed = 0;
  for (const it of payload.applyItems ?? []) {
    if (it.change === "missing") {
      if (failedPreviewItems.has(it.id) || (it.assetId && failedAssets.has(it.assetId))) {
        repo.setScanPreviewItemResult(it.id, false, "缺失决策未应用：路径或扫描范围已变化");
        failed++;
      } else { repo.setScanPreviewItemResult(it.id, true, null); applied++; }
      continue;
    }
    const a = repo.getAssetByPathNorm(it.pathNorm);
    const failure = failedPreviewItems.get(it.id);
    if (a && !failedAssets.has(a.id) && !failure) { repo.setScanPreviewItemResult(it.id, true, null); applied++; }
    else {
      repo.setScanPreviewItemResult(it.id, false, failure ?? (a ? "索引失败（见 job 事件的 partial_failures）" : "登记失败（文件可能在执行期间消失）"));
      failed++;
    }
  }
  const counts = repo.scanPreviewItemCounts(payload.previewId);
  const state = applied > 0 && failed === 0 ? "applied" : applied > 0 ? "partially_applied" : "failed";
  // v0.6.1 FIX-01：被取消/被清扫（不再是 applying/running）时丢弃迟到的收尾结果。
  const preview = repo.updateScanPreviewIf(payload.previewId, ["applying"], { state, finished_at: now() });
  if (!preview) {
    const cur = repo.getScanPreview(payload.previewId);
    log("apply " + payload.applyRunId + ": discarded (preview state=" + (cur?.state ?? "gone") + ")");
    return { applied, failed, state: String(cur?.state ?? "cancelled") };
  }
  const run = repo.updateScanApplyRunIf(payload.applyRunId, ["running"], {
    state: failed === 0 ? "done" : (applied > 0 ? "partial" : "failed"),
    applied, failed, stale: payload.staleCount ?? 0, finished_at: now(), detail_json: JSON.stringify(counts),
  });
  if (!run) log("apply " + payload.applyRunId + ": run state changed, finalization discarded");
  log("apply " + payload.applyRunId + ": applied=" + applied + " failed=" + failed + " stale=" + (payload.staleCount ?? 0) + " -> " + state);
  return { applied, failed, state };
}

function statSafe(p: string): { size: number; mtime: string } | null {
  try { const st = statSync(p); return st.isFile() ? { size: st.size, mtime: st.mtime.toISOString() } : null; } catch { return null; }
}
function fileExists(p: string): boolean { try { return statSync(p).isFile(); } catch { return false; } }
