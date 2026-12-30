import type {
  BoothItemMeta, JobEventRow, JobRow,
  LibraryHealthReport, LibraryHealthView, LibraryRecoveryPreview, LibraryRecoveryResult, LibraryRecoverySelection,
} from "@core/contracts";
import { tHelper } from "../i18n/modules/helpers";
import type {
  BoothPeekResponse, CleanupFilter, CleanupFilterRow, CleanupIgnore, CleanupIgnoresResponse,
  CleanupRule, CleanupTodosResponse, JobActionResponse, JobIdResponse, JobsResponse,
  LibraryMaintenanceResult, LocalSourcePolicy,
  PipelineEvent, PipelineOverview, PipelineStage, PipelineTask,
  PrecheckResponse, PrecheckResult,
  ScanDryRunResponse, ScanPlanItem, ScanPreview, ScanPreviewCounts, ScanPreviewItem,
} from "../types";
import { ApiError, arr, jobIdResponse, numOr, numOrNull, pickArray, queryString, rec, request } from "./http";

export type { ScanPreview, ScanPreviewCounts, ScanPreviewItem } from "../types";

// ---------- 扫描变更中心（M1）----------
export async function listScanPreviews(limit = 30) { return request<{ previews: ScanPreview[] }>("GET", "/scan/previews?limit=" + limit); }
export async function createScanPreview(input: { rootId?: number | null; path?: string; deep?: boolean; strategy?: "quick" | "full" }) {
  return request<{ previewId: number; state: string; jobId?: number; existing?: boolean }>("POST", "/scan/previews", input, { timeoutMs: 30000 });
}
export async function partitionScanPreview(id: number) {
  return request<{ sourcePreviewId: number; directoriesVisited: number; segments: { previewId: number; jobId: number; path: string; maxDepth: number; rootFilesOnly: boolean }[] }>("POST", "/scan/previews/" + id + "/partition", {}, { timeoutMs: 60000 });
}
export async function getScanPreview(id: number) {
  return request<{ preview: ScanPreview; applies: any[]; errors: any[] }>("GET", "/scan/previews/" + id);
}
export async function listScanPreviewItems(id: number, opts: { cursor?: number | null; limit?: number; change?: string } = {}) {
  const q = "?limit=" + (opts.limit ?? 100) + (opts.cursor ? "&cursor=" + opts.cursor : "") + (opts.change ? "&change=" + encodeURIComponent(opts.change) : "");
  return request<{ previewId: number; state: string; items: ScanPreviewItem[]; nextCursor: number | null; counts: ScanPreviewCounts; itemCounts: ScanPreview["itemCounts"] }>("GET", "/scan/previews/" + id + "/items" + q);
}
export async function decideScanPreviewItems(id: number, body: { keys?: string[]; change?: string; decision: "accept" | "skip" | "pending" }) {
  return request<{ updated: number; itemCounts: ScanPreview["itemCounts"] }>("POST", "/scan/previews/" + id + "/items", body);
}
export function decideScanOwnership(id: number, keys: string[], decision: import("@core/scan-ownership").ScanOwnershipDecision) {
  return request<{ updated: number; itemCounts: ScanPreview["itemCounts"] }>("POST", "/scan/previews/" + id + "/ownership", { ...decision, keys });
}
export function scanOwnershipEvidence(id: number, key: string) {
  return request<{ entries: string[] }>("GET", "/scan/previews/" + id + "/ownership/evidence?key=" + encodeURIComponent(key));
}
export async function applyScanPreview(id: number, body: { planHash?: string | null; mode?: "all"; itemKeys?: string[]; idempotencyKey?: string; selectionToken?: string }) {
  return request<{ previewId: number; applyRunId: number; jobId: number; files: number; missing: number; stale: number; requested: number }>("POST", "/scan/previews/" + id + "/apply", body, { timeoutMs: 30000 });
}
export async function cancelScanPreview(id: number) { return request<{ preview: ScanPreview }>("POST", "/scan/previews/" + id + "/cancel"); }
export async function retryScanPreview(id: number) { return request<{ jobId: number; files: number; missing: number; stale: number; retried: number }>("POST", "/scan/previews/" + id + "/retry", {}, { timeoutMs: 30000 }); }
export async function deleteScanPreview(id: number) { return request<{ deleted: boolean }>("DELETE", "/scan/previews/" + id); }

export function maintainLibrary(body: { scope: "all" | "uncategorized"; limit: number; offset?: number }): Promise<LibraryMaintenanceResult> {
  return request("POST", "/library/maintenance", { ...body, confirm: true }, { timeoutMs: 0 });
}

// ---------------- 导入 / 扫描 ----------------
export async function boothPeek(url: string, opts: { signal?: AbortSignal } = {}): Promise<BoothPeekResponse> {
  const raw = await request<BoothPeekResponse>("GET", "/booth/peek" + queryString({ url }), undefined, opts);
  const r = rec(raw);
  const images = arr<unknown>(r.images)
    .map((im) => {
      if (typeof im === "string") return im ? { original: im, resized: im } : null;
      const o = rec(im);
      const original = typeof o.original === "string" ? o.original : typeof o.resized === "string" ? o.resized : "";
      if (!original) return null;
      return {
        original,
        resized: typeof o.resized === "string" ? o.resized : original,
        caption: typeof o.caption === "string" ? o.caption : o.caption === null ? null : undefined,
      };
    })
    .filter((im): im is NonNullable<typeof im> => im !== null);
  const tags = arr<unknown>(r.tags)
    .map((t) => {
      if (typeof t === "string") return t ? { name: t } : null;
      const o = rec(t);
      const name = typeof o.name === "string" ? o.name : "";
      if (!name) return null;
      return { name, url: typeof o.url === "string" ? o.url : undefined };
    })
    .filter((t): t is NonNullable<typeof t> => t !== null);
  const normalizeFile = (f: unknown) => {
    const fo = rec(f);
    const name = typeof fo.name === "string" ? fo.name : "";
    if (!name) return null;
    const sz = fo.file_size ?? fo.size;
    return {
      name,
      file_name: typeof fo.file_name === "string" ? fo.file_name : undefined,
      file_extension: typeof fo.file_extension === "string" ? fo.file_extension : undefined,
      file_size: typeof sz === "string" ? sz : typeof sz === "number" ? String(sz) : undefined,
      url: typeof fo.url === "string" ? fo.url : "",
    };
  };
  const rawVariations = arr<unknown>(r.variations);
  const flatFiles = arr<unknown>(r.files).map(normalizeFile).filter((f): f is NonNullable<typeof f> => f !== null);
  const variations = rawVariations.length > 0
    ? rawVariations.map((v, i) => {
        const o = rec(v);
        return {
          id: numOr(o.id, i),
          price: numOr(o.price, 0),
          name: typeof o.name === "string" ? o.name : o.name === null ? null : undefined,
          files: arr<unknown>(o.files).map(normalizeFile).filter((f): f is NonNullable<typeof f> => f !== null),
        };
      })
    : (flatFiles.length > 0 ? [{ id: 0, price: numOr(r.priceYen, 0), name: null, files: flatFiles }] : []);
  const libRaw = r.inLibrary && typeof r.inLibrary === "object" ? rec(r.inLibrary) : null;
  const libId = libRaw ? numOr(libRaw.itemId ?? libRaw.id, 0) : 0;
  const inLibrary = libId > 0
    ? { itemId: libId, title: typeof libRaw?.title === "string" ? libRaw.title : "" }
    : null;
  const shopRaw = r.shop && typeof r.shop === "object" ? rec(r.shop) : null;
  const shop = shopRaw && typeof shopRaw.name === "string"
    ? { name: shopRaw.name, subdomain: typeof shopRaw.subdomain === "string" ? shopRaw.subdomain : "" }
    : null;
  const catRaw = r.category && typeof r.category === "object" ? rec(r.category) : null;
  const category = catRaw && typeof catRaw.name === "string"
    ? {
        id: typeof catRaw.id === "number" ? catRaw.id : undefined,
        name: catRaw.name,
        parent: catRaw.parent && typeof catRaw.parent === "object" && typeof rec(catRaw.parent).name === "string"
          ? { name: String(rec(catRaw.parent).name) }
          : null,
      }
    : null;
  return {
    ...(raw as BoothPeekResponse),
    itemId: typeof r.itemId === "string" ? r.itemId : String(r.itemId ?? ""),
    title: typeof r.title === "string" ? r.title : "",
    description: typeof r.description === "string" ? r.description : "",
    priceText: typeof r.priceText === "string" ? r.priceText : null,
    priceYen: typeof r.priceYen === "number" && Number.isFinite(r.priceYen) ? r.priceYen : null,
    publishedAt: typeof r.publishedAt === "string" ? r.publishedAt : null,
    isAdult: Boolean(r.isAdult),
    url: typeof r.url === "string" ? r.url : typeof r.canonicalUrl === "string" ? r.canonicalUrl : url,
    shop,
    category,
    images,
    tags,
    variations,
    inLibrary,
  };
}
export async function importUrl(url: string, downloadImages = true): Promise<JobIdResponse> {
  return jobIdResponse(await request<unknown>("POST", "/import/url", { url, downloadImages }));
}
export async function importPaths(paths: string[]): Promise<JobIdResponse> {
  return jobIdResponse(await request<unknown>("POST", "/import/paths", { paths }));
}

// ---------------- feature123：导入预检 / 接受列表 / stage 下载 / 版本关系 ----------------
// 只增量添加本模块已准端点：沿用 request/错误包装/请求头/API_BASE，不另造传输层。
// 旧 legacy 入口（importPaths/importUrl）保持原样，不强行改返回形状。

/** 导入时回传的 expected（spec §6.3）：size+mtime 必填，sha256 只在本次哈希成功时带。 */
export interface PrecheckExpected { size: number; mtime: string; sha256?: string }

/** POST /api/import/paths 的 files 元素：只带当前文件 + group，不带原目录 paths（执行阶段不递归）。 */
export interface AcceptedFilePayload {
  path: string;
  expected: PrecheckExpected;
  group?: { rootPath: string; rootId: number | null };
}

/** POST /api/import/precheck —— 只读预检（不写库/不建 job）。 */
export async function precheckPaths(body: {
  paths: string[];
  source?: { site?: string; itemId?: string; title?: string };
  budget?: { maxBytes?: number; maxMs?: number };
}): Promise<PrecheckResponse> {
  const raw = rec(await request<unknown>("POST", "/import/precheck", body, { timeoutMs: 60000 }));
  const budget = rec(raw.budget);
  return {
    checkedAt: typeof raw.checkedAt === "string" ? raw.checkedAt : "",
    budget: {
      maxBytes: numOr(budget.maxBytes, 0), maxMs: numOr(budget.maxMs, 0),
      usedBytes: numOr(budget.usedBytes, 0), usedMs: numOr(budget.usedMs, 0),
      truncated: budget.truncated === true,
    },
    results: arr<PrecheckResult>(raw.results),
  };
}

/** POST /api/import/paths 的新形状：只提交用户看过的 files（每项带 expected），不递归原目录。 */
export async function importAcceptedFiles(files: AcceptedFilePayload[], options: { destination?: string; boothUrl?: string } = {}): Promise<{ jobIds: number[]; duplicates: string[]; legacy: boolean }> {
  const raw = rec(await request<unknown>("POST", "/import/paths", { files, ...options }));
  return {
    jobIds: arr<unknown>(raw.jobIds).map((x) => numOr(x, 0)),
    duplicates: arr<unknown>(raw.duplicates).map((x) => String(x)),
    legacy: raw.legacy === true,
  };
}

export interface StageDownloadBody { url: string; itemId?: string | null; fileName?: string | null; downloadRoot?: string }

/** stage=true 的同步响应（spec §6.4）：不返回可回传路径，只有不透明 stageToken。 */
export interface StageDownloadResponse {
  staged: true;
  stageToken: string;
  bytes: number;
  fileName: string;
  precheck: PrecheckResponse;
  meta?: BoothItemMeta;
}

/**
 * POST /api/import/download —— 主 UI 固定 stage=true。
 * 旧 legacy 响应（{itemId,path,jobId}）不能冒充 stage：直接报错，不返回 jobId、不自动 commit。
 */
export async function stageDownload(body: StageDownloadBody, opts: { signal?: AbortSignal } = {}): Promise<StageDownloadResponse> {
  const raw = rec(await request<unknown>("POST", "/import/download", { ...body, stage: true }, { timeoutMs: 300000, signal: opts.signal }));
  if (raw.staged !== true || typeof raw.stageToken !== "string" || raw.stageToken === "") {
    throw new ApiError("UPSTREAM_ERROR", tHelper("api.stageShapeInvalid"), 502);
  }
  const pre = rec(raw.precheck);
  const budget = rec(pre.budget);
  return {
    staged: true,
    stageToken: raw.stageToken,
    bytes: numOr(raw.bytes, 0),
    fileName: typeof raw.fileName === "string" ? raw.fileName : "",
    precheck: {
      checkedAt: typeof pre.checkedAt === "string" ? pre.checkedAt : "",
      budget: {
        maxBytes: numOr(budget.maxBytes, 0), maxMs: numOr(budget.maxMs, 0),
        usedBytes: numOr(budget.usedBytes, 0), usedMs: numOr(budget.usedMs, 0),
        truncated: budget.truncated === true,
      },
      results: arr<PrecheckResult>(pre.results),
    },
    meta: raw.meta === undefined || raw.meta === null ? undefined : (raw.meta as BoothItemMeta),
  };
}

export interface StageCommitResponse {
  replayed: boolean;
  decision: "import" | "skip";
  itemId: number | null;
  assetId: number | null;
  skipped: boolean;
}

/** POST /api/import/download/commit —— 公开 body 只有 {stageToken, decision}（不回传路径/token）。 */
export async function commitStage(stageToken: string, decision: "import" | "skip"): Promise<StageCommitResponse> {
  const raw = rec(await request<unknown>("POST", "/import/download/commit", { stageToken, decision }, { timeoutMs: 60000 }));
  return {
    replayed: raw.replayed === true,
    decision: raw.decision === "skip" ? "skip" : "import",
    itemId: raw.itemId === undefined || raw.itemId === null ? null : numOr(raw.itemId, 0),
    assetId: raw.assetId === undefined || raw.assetId === null ? null : numOr(raw.assetId, 0),
    skipped: raw.skipped === true,
  };
}

export async function scan(body: { rootId?: number; path?: string; deep?: boolean }): Promise<JobIdResponse> {
  return jobIdResponse(await request<unknown>("POST", "/scan", body));
}
/** POST /scan {dryRun:true} —— 只读预览待入库条目（服务端实测支持；api.md 未列，故单独入口） */
export async function scanDryRun(body: { rootId?: number; path?: string; deep?: boolean }): Promise<ScanDryRunResponse> {
  const raw = await request<unknown>("POST", "/scan", { ...body, dryRun: true });
  return { items: pickArray<ScanPlanItem>(raw, "items") };
}

// ---------------- 作业 ----------------
export async function listJobs(state?: string, limit = 50): Promise<JobsResponse> {
  const raw = await request<unknown>("GET", "/jobs" + queryString({ state, limit }));
  return { jobs: pickArray<JobRow>(raw, "jobs") };
}
export async function getJob(id: number): Promise<JobRow> {
  const { job } = await request<{ job: JobRow }>("GET", "/jobs/" + id);
  return job;
}
export async function jobEvents(id: number): Promise<JobEventRow[]> {
  return pickArray<JobEventRow>(await request<unknown>("GET", "/jobs/" + id + "/events"), "events");
}
/** 服务端实测返回裸 JobRow；mock 返回 {job}。两种都归一化为 {job}。 */
export async function jobAction(id: number, action: "pause" | "resume" | "cancel" | "retry" | "abandon"): Promise<JobActionResponse> {
  const raw = await request<unknown>("POST", "/jobs/" + id + "/" + action);
  const r = rec(raw);
  const job = (r.job && typeof r.job === "object" ? r.job : raw) as JobRow;
  return { job };
}

// ---------------- 索引流水线（v0.6.0 §13）----------------
/**
 * 端点固定形状见 lead 的冻结契约（GET /api/pipeline）。缺字段一律补默认值：
 * 面板宁可显示 0 / 「—」，也不能因为后端少一个键就整块崩掉。
 */
/** 单条任务归一化：{task:{...}} 与裸任务两种都吃（服务端历史上两种都返回过）。 */
function taskOf(raw: unknown): PipelineTask {
  const outer = rec(raw);
  const o = outer.task && typeof outer.task === "object" ? rec(outer.task) : outer;
  return {
    id: numOr(o.id, 0), asset_id: numOr(o.asset_id, 0), item_id: numOrNull(o.item_id),
    stage: String(o.stage ?? ""), state: String(o.state ?? ""),
    priority: numOr(o.priority, 0), attempts: numOr(o.attempts, 0), max_attempts: numOr(o.max_attempts, 0),
    bytes_done: numOr(o.bytes_done, 0), bytes_total: numOrNull(o.bytes_total),
    items_done: numOr(o.items_done, 0), items_total: numOrNull(o.items_total),
    error_code: typeof o.error_code === "string" ? o.error_code : null,
    error: typeof o.error === "string" ? o.error : null,
    created_at: String(o.created_at ?? ""),
    started_at: typeof o.started_at === "string" ? o.started_at : null,
    finished_at: typeof o.finished_at === "string" ? o.finished_at : null,
    next_retry_at: typeof o.next_retry_at === "string" ? o.next_retry_at : null,
    path: typeof o.path === "string" ? o.path : null,
    size: numOrNull(o.size),
  };
}

export async function getPipeline(): Promise<PipelineOverview> {
  const r = rec(await request<unknown>("GET", "/pipeline"));
  const stages = arr<unknown>(r.stages).map((s) => {
    const o = rec(s);
    return {
      stage: String(o.stage ?? "") as PipelineStage,
      queued: numOr(o.queued, 0), running: numOr(o.running, 0), waitingRetry: numOr(o.waitingRetry, 0),
      failed: numOr(o.failed, 0), done: numOr(o.done, 0), skipped: numOr(o.skipped, 0),
      avgMs: numOrNull(o.avgMs),
    };
  });
  const cache = rec(r.cache);
  const mem = rec(r.memory);
  const le = r.lastError ? rec(r.lastError) : null;
  return {
    started: r.started === true,
    paused: r.paused === true,
    startedAt: typeof r.startedAt === "string" ? r.startedAt : "",
    running: numOr(r.running, 0), queued: numOr(r.queued, 0), waitingRetry: numOr(r.waitingRetry, 0),
    failed: numOr(r.failed, 0), done: numOr(r.done, 0), cancelled: numOr(r.cancelled, 0), skipped: numOr(r.skipped, 0),
    stages,
    cache: {
      entries: numOr(cache.entries, 0), bytes: numOr(cache.bytes, 0), hits: numOr(cache.hits, 0),
      hitRate: numOr(cache.hitRate, 0), maxBytes: numOr(cache.maxBytes, 0),
    },
    memory: {
      rss: numOr(mem.rss, 0), heapUsed: numOr(mem.heapUsed, 0),
      heapTotal: numOr(mem.heapTotal, 0), external: numOr(mem.external, 0),
    },
    processed: numOr(r.processed, 0), failures: numOr(r.failures, 0),
    lastError: le
      ? { at: String(le.at ?? ""), stage: String(le.stage ?? ""), assetId: numOr(le.assetId, 0), message: String(le.message ?? "") }
      : null,
    limits: rec(r.limits), nonDefaultLimits: rec(r.nonDefaultLimits),
  };
}

export async function listPipelineTasks(q: { state?: string; stage?: string; assetId?: number; limit?: number } = {}): Promise<PipelineTask[]> {
  const raw = await request<unknown>("GET", "/pipeline/tasks" + queryString({
    state: q.state, stage: q.stage, assetId: q.assetId, limit: q.limit ?? 50,
  }));
  return pickArray<unknown>(raw, "tasks").map(taskOf);
}

export async function listPipelineEvents(after = 0, limit = 200): Promise<PipelineEvent[]> {
  const raw = await request<unknown>("GET", "/pipeline/events" + queryString({ after, limit }));
  return pickArray<unknown>(raw, "events").map((e) => {
    const o = rec(e);
    return {
      id: numOr(o.id, 0), at: String(o.at ?? ""),
      task_id: numOrNull(o.task_id), asset_id: numOrNull(o.asset_id), item_id: numOrNull(o.item_id),
      stage: typeof o.stage === "string" ? o.stage : null,
      event: String(o.event ?? ""),
      detail: typeof o.detail === "string" ? o.detail : null,
    };
  });
}

export async function retryPipelineTask(id: number): Promise<PipelineTask> {
  return taskOf(await request<unknown>("POST", "/pipeline/tasks/" + id + "/retry", {}));
}
export async function cancelPipelineTask(id: number): Promise<PipelineTask> {
  return taskOf(await request<unknown>("POST", "/pipeline/tasks/" + id + "/cancel", {}));
}
/** 单个资产重排全部阶段 → {queued} */
export async function reindexPipelineAsset(assetId: number, priority?: number): Promise<{ queued: number }> {
  const r = rec(await request<unknown>("POST", "/pipeline/assets/" + assetId + "/reindex", priority === undefined ? {} : { priority }));
  return { queued: numOr(r.queued, 0) };
}
/** 把该资产的排队任务提到队头 → {boosted} */
export async function boostPipelineAsset(assetId: number): Promise<{ boosted: number }> {
  const r = rec(await request<unknown>("POST", "/pipeline/assets/" + assetId + "/boost", {}));
  return { boosted: numOr(r.boosted, 0) };
}
export async function pausePipeline(): Promise<{ paused: boolean }> {
  const r = rec(await request<unknown>("POST", "/pipeline/pause", {}));
  return { paused: r.paused !== false };
}
export async function resumePipeline(): Promise<{ paused: boolean }> {
  const r = rec(await request<unknown>("POST", "/pipeline/resume", {}));
  return { paused: r.paused === true };
}
export async function gcPipeline(): Promise<{ removed: number; bytes: number }> {
  const r = rec(await request<unknown>("POST", "/pipeline/gc", {}));
  return { removed: numOr(r.removed, 0), bytes: numOr(r.bytes, 0) };
}

export function getAssetOwnership(offset: number, q: string, signal?: AbortSignal): Promise<import("@core/asset-ownership").OwnershipReport> {
  return request("GET", "/library-health/ownership" + queryString({ offset, q: q || undefined }), undefined, { signal });
}

export function applyAssetOwnership(selection: import("@core/asset-ownership").OwnershipSelection): Promise<import("@core/asset-ownership").OwnershipResult> {
  return request("POST", "/library-health/ownership", selection);
}

export function getLibraryHealth(view: LibraryHealthView, offset: number, signal?: AbortSignal): Promise<LibraryHealthReport> {
  return request("GET", "/library-health" + queryString({ view, offset }), undefined, { signal });
}

export function previewLibraryRecovery(directory: string, signal: AbortSignal): Promise<LibraryRecoveryPreview> {
  return request("POST", "/library-health/recovery/preview", { directory }, { timeoutMs: 120_000, signal });
}

export function applyLibraryRecovery(directory: string, selections: LibraryRecoverySelection[]):
  Promise<{ results: LibraryRecoveryResult[] }> {
  return request("POST", "/library-health/recovery/apply", { directory, selections }, { timeoutMs: 0 });
}

// ---------------- media cache（托管缩略图缓存维护） ----------------
export async function mediaCacheUsage(): Promise<import("../types").MediaCacheUsage> { return request("GET", "/media-cache"); }
export async function mediaCachePreview(): Promise<import("../types").MediaCachePreview> { return request("POST", "/media-cache/preview", {}); }
export async function mediaCacheCleanup(token: string): Promise<import("../types").MediaCacheCleanupResult> { return request("POST", "/media-cache/cleanup", { token, confirm: true }); }
export interface MediaCompactResult { scanned: number; compressed: number; emptyDirsRemoved: number; bytesBefore: number; bytesAfter: number; bytesSaved: number }
export async function compactMediaLibrary(): Promise<MediaCompactResult> { return request("POST", "/media/compact", {}, { timeoutMs: 300000 }); }

// ---------- 整理待办（cleanup-todos spec §6.1–§6.3；P4-T4 增量，复用既有 request/ApiError/AbortSignal） ----------
// 只加本模块已准 8 端点；不改旧调用行为、不建第二套传输层。
// localSourcePolicy 三个入口（todos/ignores/保存筛选）都必填：这里不做默认兜底，缺就由服务端 400
// INVALID_INPUT + details.code=LOCAL_POLICY_REQUIRED；主 UI 默认 include_local 由面板显式传入。

export interface CleanupTodosQuery {
  rule?: CleanupRule;
  ignored?: "hide" | "show" | "only";
  q?: string;
  /** UI 数组 → query 的 avatar CSV（命中任一）。 */
  avatarIds?: number[];
  /** UI 数组 → query 的 category CSV（命中任一）。 */
  categoryIds?: string[];
  sort?: "updated" | "title";
  localSourcePolicy: LocalSourcePolicy;
  limit?: number;
  offset?: number;
}

/** GET /api/cleanup/todos —— 纯读；total 是当前列表行数，counts 是规则命中计数。 */
export function listCleanupTodos(q: CleanupTodosQuery): Promise<CleanupTodosResponse> {
  return request("GET", "/cleanup/todos" + queryString({
    rule: q.rule,
    ignored: q.ignored,
    q: q.q,
    avatar: q.avatarIds && q.avatarIds.length > 0 ? q.avatarIds.join(",") : undefined,
    category: q.categoryIds && q.categoryIds.length > 0 ? q.categoryIds.join(",") : undefined,
    sort: q.sort,
    localSourcePolicy: q.localSourcePolicy,
    limit: q.limit,
    offset: q.offset,
  }));
}

/** GET /api/cleanup/ignores —— 独立列出全部忽略行（含归档/回收站）；策略必填。 */
export function listCleanupIgnores(q: {
  resolved?: "any" | "true" | "false";
  localSourcePolicy: LocalSourcePolicy;
  limit?: number;
  offset?: number;
}): Promise<CleanupIgnoresResponse> {
  return request("GET", "/cleanup/ignores" + queryString({
    resolved: q.resolved,
    localSourcePolicy: q.localSourcePolicy,
    limit: q.limit,
    offset: q.offset,
  }));
}

/** POST /api/cleanup/ignore —— 幂等 upsert；返回行的 resolved 是 include_local 视图，调用方需按所选策略重拉。 */
export function ignoreCleanupTodo(body: { itemId: number; rule: CleanupRule; note?: string | null }): Promise<{ ignore: CleanupIgnore }> {
  return request("POST", "/cleanup/ignore", body);
}

/** DELETE /api/cleanup/ignore/:itemId/:rule —— 恢复=删忽略行；幂等 0/1，不 404。 */
export function restoreCleanupIgnore(itemId: number, rule: CleanupRule): Promise<{ removed: 0 | 1 }> {
  return request("DELETE", "/cleanup/ignore/" + itemId + "/" + rule);
}

/** GET /api/cleanup/filters —— 纯读。 */
export function listCleanupFilters(): Promise<{ filters: CleanupFilterRow[] }> {
  return request("GET", "/cleanup/filters");
}

/** POST /api/cleanup/filters —— 201 {filter}；同名 409；filter 严格校验（localSourcePolicy 必填）。 */
export function createCleanupFilter(body: { name: string; filter: CleanupFilter }): Promise<{ filter: CleanupFilterRow }> {
  return request("POST", "/cleanup/filters", body);
}

/** PATCH /api/cleanup/filters/:id —— expectedVersion 必填；CAS 失败/同名 409。 */
export function updateCleanupFilter(
  id: number,
  body: { name?: string; filter?: CleanupFilter; expectedVersion: number },
): Promise<{ filter: CleanupFilterRow }> {
  return request("PATCH", "/cleanup/filters/" + id, body);
}

/** DELETE /api/cleanup/filters/:id —— 幂等 0/1，不 404。 */
export function deleteCleanupFilter(id: number): Promise<{ deleted: 0 | 1 }> {
  return request("DELETE", "/cleanup/filters/" + id);
}
