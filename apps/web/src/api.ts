/**
 * 统一 HTTP 层 —— 所有 fetch 只从这里发出（组件不得直接 fetch）。
 * 服务不可达时自动回退内置 mock（形状严格同 docs/api.md）。
 * 注意：/jobs 相关端点在 docs/api.md 未固定响应包裹形状，服务端实测返回裸 JobRow / {events}，
 *       故此处对所有列表/包裹响应做宽容归一化（裸数组、{key:[]}、{job} 三种都吃）。
 */
import type {
  AppErrorCode, ArchiveEntry, AssetRow, AvatarMatch, BoothItemMeta, ContainerKind, ItemStatus,
  CurrentImportLocation, ItemAssetScanResult, JobEventRow, JobRow, LibraryRootRow, ProjectInventoryFiles, ProjectInventoryItem,
  ProjectInventoryProject, RootMode, SourceSite, TagRow, UnityPackageAsset, UnitySelectionSourcesResult,
  LibraryHealthReport, LibraryHealthView, LibraryRecoveryPreview, LibraryRecoveryResult, LibraryRecoverySelection,
} from "@core/contracts";
import { LIMIT_BYTES } from "@core/limits";
import { getActiveLocale } from "./i18n";
import { tHelper } from "./i18n/modules/helpers";
import type { LoadoutCheck } from "@core/loadout-outfit";
import type { ReproductionRecoverySource } from "@core/project-reproduction";
import type { SearchFacet } from "@core/search-query";
import { mockHandle, mockMediaUrl, mockEntry, MockHttpError } from "./mock";
import { formatBytes } from "./util";
import type {
  AssetDetailResponse, AssetTreeResponse, AvatarCard, AvatarsResponse, BatchCategoryResponse, BoothPeekResponse,
  CategoriesResponse, CategoryConfig, CategoryCounts, CategoryImpact, CategoryNode, CategoryStatCount,
  DuplicateDiff, DuplicateFileDiff, DuplicateGroup, DuplicateGroupItem, DuplicateGroupsResponse,
  DuplicateLevel, DuplicateMatch, HealthResponse,
  ItemCardWeb, ItemDetailWeb, ItemDuplicatesResponse, ItemQuery, ItemsResponse, ItemRelatedResponse, ItemUsageResponse, JobIdResponse, JobsResponse, JobActionResponse,
  PipelineEvent, PipelineOverview, PipelineStage, PipelineTask,
  ImportExecuteAck, ImportPlan, ImportPlanUnit, ImportPrecheck, ImportRun, ImportRunPage, ImportRunUnit, PlanLatestRun, PlanRisk, RunCounts, StagingCleanupResult, StagingUsage, VerificationStats,
  WorkbenchAvatar, WorkbenchAvatarCounts, WorkbenchItem, WorkbenchItemQuery, WorkbenchItemsResponse,
  ProjectUsageResponse, ReclassifyResponse, RecomputeResponse, RelatedLevel, RelatedMatch, ScanUsageResponse,
  RootsResponse, ScanDryRunResponse, ScanPlanItem, ScanPreview, ScanPreviewCounts, ScanPreviewItem, SettingsResponse, StatsResponse, TagListRow, TagsResponse, UnityPackageResponse, WatchEntry,
  UpdateCheckResponse, ViewMode, LibraryMaintenanceResult,
  PrecheckResponse, PrecheckResult, VersionLink,
  Loadout, LoadoutDetail, LoadoutItem, LoadoutState,
  CleanupFilter, CleanupFilterRow, CleanupIgnore, CleanupIgnoresResponse, CleanupRule,
  CleanupTodosResponse, LocalSourcePolicy,
  UnityInstallApplyResult, UnityInstallOperation, UnityInstallPreview, UnityInstallProbe, UnityInstallStatus,
  UnityMcpLatestRelease,
  AgentAttachment, AgentMessage, AgentQuotaResponse, AgentSkill, AgentThread, AgentTokenUsage,
} from "./types";
import {
  installApplyBody, installCancelRequest, installPreviewRequest, installProbeRequest,
  installRollbackRequest, installStatusRequest,
} from "./unity-install-view";
export type { CategoriesResponse, CategoryConfig, CategoryNode, BatchCategoryResponse, ReclassifyResponse, ScanPreview, ScanPreviewCounts, ScanPreviewItem } from "./types";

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

export const API_BASE = "/api";

export class ApiError extends Error {
  constructor(public code: AppErrorCode, message: string, public status: number, public details?: { code?: string }) {
    super(message);
    this.name = "ApiError";
  }
}

let mode: ViewMode = "live";
let forcedMock = false;                       // ?mock=1：用户自己要 mock，别去自愈
let retryTimer: ReturnType<typeof setInterval> | null = null;
let retryTick: (() => void) | null = null;
let retryVisibilityHandler: (() => void) | null = null;
const listeners = new Set<(m: ViewMode) => void>();

export function apiMode(): ViewMode { return mode; }
export function onModeChange(cb: (m: ViewMode) => void): () => void {
  listeners.add(cb);
  return () => { listeners.delete(cb); };
}
function setMode(m: ViewMode): void {
  // mock 只在启动探测失败 / 网络层报错时进入；进去不等于判死刑 —— 起一个自愈循环往回连。
  if (m === "mock") startRetryLoop(); else stopRetryLoop();
  if (mode === m) return;
  mode = m;
  for (const cb of listeners) cb(m);
}

/** 探一次后端是否活着（不抛错）。 */
async function probeHealth(timeoutMs = 2500): Promise<boolean> {
  const t = timeoutSignal(timeoutMs);
  try { const res = await fetch(API_BASE + "/health", { signal: t.signal }); return res.ok; }
  catch { return false; }
  finally { t.cancel(); }
}

/**
 * mock 模式自愈：每 4 秒 + 窗口重新获得焦点/可见时探一次 /health，后端一回来立刻切回 live。
 * 没有这个的话，只要有一次请求失败（比如后端正在重启、或某个长请求超时），
 * 整个界面就**永久**停在内置 mock 数据上，只能手动刷新页面 —— 实测踩过（"卡住了"）。
 */
function startRetryLoop(): void {
  if (retryTimer !== null || forcedMock || typeof window === "undefined") return;
  retryTick = (): void => { void (async () => { if (mode === "mock" && await probeHealth()) setMode("live"); })(); };
  retryVisibilityHandler = (): void => { if (typeof document !== "undefined" && !document.hidden) retryTick?.(); };
  retryTimer = setInterval(retryTick, 4000);
  window.addEventListener("focus", retryTick);
  if (typeof document !== "undefined") document.addEventListener("visibilitychange", retryVisibilityHandler);
}
function stopRetryLoop(): void {
  if (retryTimer !== null) { clearInterval(retryTimer); retryTimer = null; }
  if (retryTick && typeof window !== "undefined") window.removeEventListener("focus", retryTick);
  if (retryVisibilityHandler && typeof document !== "undefined") document.removeEventListener("visibilitychange", retryVisibilityHandler);
  retryTick = null;
  retryVisibilityHandler = null;
}
/** 手动「重试连接」按钮用。 */
export async function retryConnect(): Promise<ViewMode> {
  if (await probeHealth()) setMode("live");
  return mode;
}

function queryString(params: Record<string, unknown>): string {
  const sp = new URLSearchParams();
  for (const [k, v] of Object.entries(params)) {
    if (v === undefined || v === null || v === "") continue;
    if (Array.isArray(v)) { for (const x of v) sp.append(k, String(x)); continue; }
    sp.set(k, String(v));
  }
  const s = sp.toString();
  return s ? "?" + s : "";
}

// ---------- 形状归一化（容忍裸数组 / 包裹对象 / 缺字段） ----------
function arr<T>(x: unknown): T[] { return Array.isArray(x) ? (x as T[]) : []; }
function pickArray<T>(raw: unknown, key: string): T[] {
  if (Array.isArray(raw)) return raw as T[];
  if (raw && typeof raw === "object") {
    const v = (raw as Record<string, unknown>)[key];
    if (Array.isArray(v)) return v as T[];
  }
  return [];
}
function rec(x: unknown): Record<string, unknown> {
  return x && typeof x === "object" ? (x as Record<string, unknown>) : {};
}
function numOr(x: unknown, dflt: number): number {
  const n = Number(x);
  return Number.isFinite(n) ? n : dflt;
}

function timeoutSignal(ms: number): { signal: AbortSignal; cancel: () => void } {
  const ctl = new AbortController();
  const t = ms > 0 ? setTimeout(() => ctl.abort(), ms) : null;
  return { signal: ctl.signal, cancel: () => { if (t !== null) clearTimeout(t); } };
}

/** 探测后端；不可达 → mock 模式（也可用 ?mock=1 强制）。 */
export async function initApi(): Promise<ViewMode> {
  const forced = typeof location !== "undefined" ? new URLSearchParams(location.search).get("mock") : null;
  if (forced === "1") { forcedMock = true; setMode("mock"); return mode; }
  setMode((await probeHealth(2500)) ? "live" : "mock");
  return mode;
}

interface MockResult { status: number; body: unknown }

function fromMock<T>(method: string, path: string, body?: unknown): T {
  const qi = path.indexOf("?");
  const p = qi < 0 ? path : path.slice(0, qi);
  const q = new URLSearchParams(qi < 0 ? "" : path.slice(qi + 1));
  const out: MockResult = mockHandle(method, p, q, body);
  if (out.status >= 400) {
    const err = rec(out.body).error as { code?: AppErrorCode; message?: string } | undefined;
    throw new ApiError(err?.code ?? "INVALID_INPUT", err?.message ?? tHelper("api.mockRequestFailed"), out.status);
  }
  return out.body as T;
}

async function readHttpError(res: Response, message: string, code: AppErrorCode = "INVALID_INPUT"): Promise<ApiError> {
  let details: { code?: string } | undefined;
  try {
    const body = rec(await res.json());
    const error = rec(body.error);
    if (typeof error.code === "string") code = error.code as AppErrorCode;
    if (typeof error.message === "string") message = error.message;
    if (error.details && typeof error.details === "object") details = error.details as { code?: string };
  } catch { /* 非 JSON 错误体，保留默认文案 */ }
  return new ApiError(code, message, res.status, details);
}

export async function request<T>(method: string, path: string, body?: unknown, opts: { timeoutMs?: number; signal?: AbortSignal } = {}): Promise<T> {
  if (mode === "mock") return fromMock<T>(method, path, body);
  const t = timeoutSignal(opts.timeoutMs ?? 20000);
  // 调用方取消（AbortSignal）与超时合并：任一触发都中止请求。旧调用不传 signal，行为不变。
  const signal = opts.signal
    ? (typeof AbortSignal.any === "function" ? AbortSignal.any([t.signal, opts.signal]) : opts.signal)
    : t.signal;
  try {
    const res = await fetch(API_BASE + path, {
      method,
      headers: body === undefined ? undefined : { "content-type": "application/json" },
      body: body === undefined ? undefined : JSON.stringify(body),
      signal,
    });
    if (!res.ok) throw await readHttpError(res, method + " " + path + " → HTTP " + res.status);
    if (res.status === 204) return undefined as T;
    return (await res.json()) as T;
  } catch (e) {
    if (e instanceof ApiError) throw e;
    if (e instanceof MockHttpError) throw new ApiError(e.code, e.message, e.status);
    // 调用方主动取消：不当作后端掉线（否则会误切 mock），也不触发健康探测。
    if (opts.signal?.aborted) throw new ApiError("UPSTREAM_ERROR", tHelper("api.requestCancelled"), 499);
    // 网络层失败 —— 但先确认后端是不是真的死了。
    // 反例（实测踩过）：某个请求自己超时（大压缩包列目录、BOOTH 抓取、Unity 桥探测都可能是慢的），
    // 旧逻辑会当场把整个界面切成内置 mock 数据（"10 条目 / 9 资产"），而且再也切不回来 —— 看起来就是"卡住了"。
    if (await probeHealth(1500)) {
      const aborted = (e as Error)?.name === "AbortError";
      throw new ApiError("UPSTREAM_ERROR", aborted
        ? tHelper("api.requestTimeout")
        : tHelper("api.requestFailed", { error: String((e as Error)?.message ?? e) }), 504);
    }
    setMode("mock");
    return fromMock<T>(method, path, body);
  } finally {
    t.cancel();
  }
}

const BACKEND_ERROR_MAP: ReadonlyArray<readonly [string, string, string]> = [
  ["连不上 Unity", "Cannot connect to Unity. Open Unity Editor and verify Unity MCP is connected.", "Unity に接続できません。Unity Editor を開き、Unity MCP が接続されているか確認してください。"],
  ["请从本机 AssetVault 打开 Avatar 诊断", "Please open Avatar Health diagnostics from local AssetVault.", "ローカルの AssetVault から Avatar 診断を開いてください。"],
  ["请选择 PC 或移动端平台", "Please choose either PC or Mobile platform.", "PC またはモバイルプラットフォームを選択してください。"],
  ["Unity 正在诊断，请等当前检查完成", "Unity is already running a diagnosis. Please wait for it to finish.", "Unity で診断を実行中です。完了までお待ちください。"],
  ["SDK 正在构建，请等待当前构建完成", "VRChat SDK is currently building. Please wait for it to complete.", "VRChat SDK がビルド中です。完了までお待ちください。"],
  ["SDK 正在构建另一个 Avatar", "VRChat SDK is currently building another Avatar.", "VRChat SDK で別のアバターをビルド中です。"],
  ["诊断记录已过期，请重新检查 Avatar", "Diagnosis report expired. Please run Avatar Health check again.", "診断結果の有効期限が切れました。再度チェックを実行してください。"],
  ["诊断定位记录已过期，请重新检查", "Locator record expired. Please run the check again.", "場所特定データの有効期限が切れました。再度チェックを実行してください。"],
  ["请检查场景中的 Avatar，并将 Unity 构建目标切换到所选平台", "Inspect an Avatar in the active scene and switch Unity's Build Target to the selected platform.", "シーン内のアバターを選択し、Unity のビルドターゲットを選択プラットフォームに切り替えてください。"],
  ["此 Avatar 暂无本地构建记录", "No local build record found for this Avatar yet.", "このアバターのローカルビルド記録はまだありません。"],
  ["请在 Unity 的 Hierarchy 中选中 Avatar", "Select an Avatar in Unity's Hierarchy or an Avatar Prefab in the Project window.", "Unity の Hierarchy でアバターを選択するか、Project でアバター Prefab を選択してください。"],
  ["场景中有多个 Avatar，请在 Unity 中选中要检查的对象", "Multiple Avatars found in the scene. Please select the target Avatar in Unity.", "シーン内に複数のアバターがあります。Unity で対象のアバターを選択してください。"],
  ["请退出 Play Mode，并等 Unity 编译或导入完成后再诊断", "Exit Play Mode and wait for Unity to finish compiling or importing.", "Play Mode を終了し、Unity のコンパイルやインポート完了後に再試行してください。"],
  ["所选层级太大。请直接选中单个 Avatar 后重试", "Selected hierarchy is too large. Select a single Avatar and try again.", "選択された階層が大きすぎます。単一のアバターを選択して再試行してください。"],
  ["Unity 无法执行诊断", "Unity could not execute the diagnostic script. Verify Execute Code is enabled in Unity MCP.", "Unity で診断を実行できませんでした。Unity MCP の Execute Code 設定を確認してください。"],
  ["Unity 返回了不完整或无法识别的诊断报告", "Unity returned an incomplete or invalid diagnostic report. Please retry.", "Unity から不完全な診断レポートが返されました。再試行してください。"],
  ["无法连接 VRChat SDK Builder", "Cannot reach VRChat SDK Builder. Open VRChat SDK -> Show Control Panel in Unity.", "VRChat SDK Builder に接続できません。Unity で VRChat SDK → Show Control Panel を開いてください。"],
  ["Unity 或 SDK 正忙", "Unity or VRChat SDK is busy. Please wait for the current task to finish.", "Unity または VRChat SDK が処理中です。完了後に再試行してください。"],
  ["场景中的 Avatar 已变更", "The Avatar in the scene has changed. Please re-run the check before building.", "シーン内のアバターが変更されました。ビルド前に再度診断してください。"],
  ["Unity 构建目标已切换", "Unity Build Target changed. Switch back to the selected platform and re-check.", "Unity のビルドターゲットが切り替わりました。元のプラットフォームに戻して再診断してください。"],
  ["Unity 工程已切换或编辑器重新加载", "Unity project changed or editor reloaded. Please re-run Avatar check.", "Unity プロジェクトが切り替わったか再読み込みされました。再度診断してください。"],
  ["SDK 未生成 Avatar 包", "VRChat SDK did not produce an Avatar bundle. Check the Unity Console.", "VRChat SDK がアバターバンドルを生成しませんでした。Unity Console を確認してください。"],
  ["等待 SDK 构建结果超时", "Timed out waiting for VRChat SDK build result. Check Unity Editor.", "VRChat SDK ビルド結果の待機がタイムアウトしました。Unity を確認してください。"],
  ["定位失败。请确认当前 Unity 工程与诊断报告匹配", "Locate failed. Verify the active Unity project matches the report or re-check.", "場所特定に失敗しました。開いている Unity プロジェクトを確認するか再診断してください。"],
  ["场景中找不到该对象", "Target object not found in the active Unity scene.", "現在の Unity シーンに対象オブジェクトが見つかりません。"],
  ["路径不存在", "Path does not exist.", "パスが存在しません。"],
  ["path 必填", "Path is required.", "パスは必須です。"],
  ["条目不存在", "Item not found.", "アイテムが見つかりません。"],
  ["压缩包文件不存在", "Archive file not found on disk.", "アーカイブファイルがディスク上に見つかりません。"],
  ["需要 BOOTH 登录", "BOOTH login is required.", "BOOTH へのログインが必要です。"],
];

/** 可读错误文案（含 409 状态机提示）。 */
export function describeError(e: unknown): string {
  const loc = getActiveLocale();
  const translateMsg = (msg: string): string => {
    if (loc === "zh-CN") return msg;
    for (const [zhNeedle, enText, jaText] of BACKEND_ERROR_MAP) {
      if (msg.includes(zhNeedle)) {
        return loc === "ja-JP" ? jaText : enText;
      }
    }
    return msg;
  };
  if (e instanceof ApiError) {
    const msg = translateMsg(e.message);
    // 有子码时用「<message>（<code>）」；无子码保持既有输出（旧 helper 语义不变）
    if (e.details?.code) return loc === "zh-CN" ? `${msg}（${e.details.code}）` : `${msg} (${e.details.code})`;
    if (e.code === "INVALID_TRANSITION") {
      return loc === "en-US" ? `Invalid state transition (409 INVALID_TRANSITION): ${msg}`
        : loc === "ja-JP" ? `状態遷移エラー (409 INVALID_TRANSITION): ${msg}`
          : "状态机拒绝（409 INVALID_TRANSITION）：" + msg;
    }
    if (e.code === "CONFLICT") {
      return loc === "en-US" ? `Conflict (409 CONFLICT): ${msg}`
        : loc === "ja-JP" ? `競合エラー (409 CONFLICT): ${msg}`
          : "冲突（409 CONFLICT）：" + msg;
    }
    if (e.code === "LOGIN_REQUIRED") {
      return loc === "en-US" ? `BOOTH login required (401 LOGIN_REQUIRED): ${msg}`
        : loc === "ja-JP" ? `BOOTH ログインが必要です (401 LOGIN_REQUIRED): ${msg}`
          : "需要 BOOTH 登录（401 LOGIN_REQUIRED）：" + msg;
    }
    if (e.code === "UPSTREAM_ERROR") {
      return loc === "en-US" ? `Upstream error (502 UPSTREAM_ERROR): ${msg}`
        : loc === "ja-JP" ? `アップストリームエラー (502 UPSTREAM_ERROR): ${msg}`
          : "上游错误（502 UPSTREAM_ERROR）：" + msg;
    }
    if (e.code === "NOT_FOUND") {
      return loc === "en-US" ? `Not found (404): ${msg}`
        : loc === "ja-JP" ? `見つかりません (404): ${msg}`
          : "未找到（404）：" + msg;
    }
    if (e.code === LIMIT_BYTES) {
      const sizes = /^entry too large: (\d+) bytes > maxBytes (\d+)$/.exec(e.message);
      if (sizes) {
        return loc === "en-US"
          ? `File exceeds preview limit (${formatBytes(Number(sizes[1]))} > ${formatBytes(Number(sizes[2]))})`
          : loc === "ja-JP"
            ? `ファイルサイズが上限を超えています（${formatBytes(Number(sizes[1]))} / 上限 ${formatBytes(Number(sizes[2]))}）`
            : `文件超过读取上限（文件 ${formatBytes(Number(sizes[1]))}，上限 ${formatBytes(Number(sizes[2]))}）`;
      }
    }
    return `${e.code}: ${msg}`;
  }
  if (e instanceof Error) return translateMsg(e.message);
  return translateMsg(String(e));
}

/** 图片 URL：mock 模式返回内联 data URL，live 模式走 /media/:id。 */
export function mediaUrl(imageId: number, w = 480): string {
  if (mode === "mock") return mockMediaUrl(imageId, w);
  return API_BASE + "/media/" + imageId + "?w=" + w;
}

// ---------------- 条目 ----------------
export async function getHealth(): Promise<HealthResponse> {
  const raw = await request<Partial<HealthResponse>>("GET", "/health");
  const r = rec(raw);
  return {
    ok: r.ok !== false,
    version: typeof r.version === "string" ? r.version : "?",
    dbPath: typeof r.dbPath === "string" ? r.dbPath : "",
    roots: pickArray<LibraryRootRow>(raw, "roots"),
    counts: (r.counts && typeof r.counts === "object" ? r.counts : {}) as Record<string, number>,
    build: raw?.build && typeof raw.build.version === "string" ? raw.build : null,
  };
}

/**
 * 与 /api/items 同名的筛选参数（**不含分类条件**：计数口径要求分类本身不参与过滤）。
 * GET /api/categories/counts 与 GET /api/items 共用这一份，避免两边参数走偏。
 */
function itemFilterParams(q: ItemQuery): Record<string, unknown> {
  return {
    q: q.q, avatar: q.avatar, avatarMatch: q.avatarMatch, includeUniversal: q.includeUniversal ? 1 : undefined, ownedOnly: q.ownedOnly ? 1 : undefined,
    site: q.site, status: q.status, tag: q.tag, container: q.container, imported: q.imported,
    // 标签多选（docs/categories-v3.md §4）：tags=a,b + tagsMatch=any|all；旧单值 tag 保持原样
    tags: q.tags && q.tags.length ? q.tags.join(",") : undefined,
    tagsMatch: q.tagsMatch && q.tagsMatch !== "any" ? q.tagsMatch : undefined,
    composition: q.composition, component: q.component,
    favoriteOnly: q.favoriteOnly ? 1 : undefined,
  };
}

export async function listItems(q: ItemQuery, signal?: AbortSignal): Promise<ItemsResponse> {
  const raw = await request<unknown>("GET", "/items" + queryString({
    ...itemFilterParams(q),
    // 契约写法是 catIds=clothing,clothing.tops（服务端按 avatar 的方式 String(x).split(",")，逗号串两种实现都吃）
    catIds: q.categoryIds && q.categoryIds.length ? q.categoryIds.join(",") : undefined,
    catMatch: q.categoryMatch && q.categoryMatch !== "any" ? q.categoryMatch : undefined,
    uncategorized: q.uncategorized ? 1 : undefined,
    pendingCategory: q.pendingCategory ? 1 : undefined,
    sort: q.sort, limit: q.limit, offset: q.offset,
  }), undefined, { signal });
  const items = pickArray<ItemCardWeb>(raw, "items");
  const total = numOr(rec(raw).total, items.length);
  return { total, items, search: rec(raw).search as ItemsResponse["search"] };
}

export type { SearchFacet } from "@core/search-query";
export interface SearchIndexState {
  version: number; lexiconVersion: number; total: number; indexed: number; pending: number; failed: number; paused?: boolean;
  contentPending: number; contentFailed: number; contentLimited: number; pathLimitedItems: number;
}
export function getSearchSuggestions(q: string, signal?: AbortSignal): Promise<{ suggestions: { query: string; label: string }[] }> {
  return request("GET", "/search/suggestions" + queryString({ q }), undefined, { signal });
}
export function getSearchFacets(q: ItemQuery, dimension: SearchFacet, signal?: AbortSignal): Promise<{ options: { value: string; count: number }[] }> {
  return request("GET", "/search/facets" + queryString({
    ...itemFilterParams(q), dimension, catIds: q.categoryIds?.join(","), uncategorized: q.uncategorized ? 1 : undefined,
  }), undefined, { signal });
}
export function getSearchAlternatives(q: ItemQuery, signal?: AbortSignal): Promise<{
  relaxations: { query: string; removed: string; count: number }[]; index: SearchIndexState;
}> {
  return request("GET", "/search/alternatives" + queryString({
    ...itemFilterParams(q), catIds: q.categoryIds?.join(","), uncategorized: q.uncategorized ? 1 : undefined,
  }), undefined, { signal });
}
export function getSearchIndex(): Promise<SearchIndexState> { return request("GET", "/search/index"); }
export function maintainSearchIndex(action: "pause" | "resume" | "repair" | "rebuild" | "cancel-rebuild"): Promise<SearchIndexState | { jobId: number }> {
  return request("POST", "/search/index", { action });
}

export async function getItem(id: number, signal?: AbortSignal): Promise<ItemDetailWeb> {
  const raw = await request<ItemDetailWeb>("GET", "/items/" + id, undefined, { signal });
  return {
    ...(raw as ItemDetailWeb),
    images: arr(raw?.images),
    assets: arr(raw?.assets),
    avatars: arr(raw?.avatars),
    tags: arr(raw?.tags),
  };
}
export function scanItemFiles(id: number): Promise<ItemAssetScanResult> {
  return request("POST", "/items/" + id + "/assets/scan", undefined, { timeoutMs: 60000 });
}
export function createItem(title: string, sourceUrl?: string, notes?: string): Promise<ItemCardWeb> {
  return request("POST", "/items", { title, sourceUrl, notes });
}
export function patchItem(id: number, patch: Record<string, unknown>): Promise<ItemCardWeb> {
  return request("PATCH", "/items/" + id, patch);
}
export function translateItem(
  id: number,
  opts: { fields?: ("title" | "description")[]; force?: boolean; targetLang?: string; persist?: boolean } = {},
): Promise<{ ok: boolean; itemId: number; targetLang?: string; titleZh: string | null; descriptionZh: string | null; translated: string[] }> {
  return request("POST", "/items/" + id + "/translate", {
    fields: opts.fields ?? ["title", "description"],
    force: opts.force === true,
    targetLang: opts.targetLang,
    persist: opts.persist,
  }, { timeoutMs: 60000 });
}
export function startTranslateLibrary(
  opts: { force?: boolean; includeDescription?: boolean; targetLang?: string } = {},
): Promise<{ ok: boolean; jobId: number; pendingCount: number }> {
  return request("POST", "/items/translate-library", {
    force: opts.force === true,
    includeDescription: opts.includeDescription === true,
    targetLang: opts.targetLang,
  }, { timeoutMs: 30000 });
}
export function translateText(
  text: string,
  isDescription = true,
  targetLang?: string,
): Promise<{ ok: boolean; translated: string; targetLang?: string; truncated?: boolean }> {
  return request("POST", "/translate/text", { text, isDescription, targetLang }, { timeoutMs: 60000 });
}

// ---------------- 物品分类（docs/categories.md §4） ----------------
/**
 * 后端没有分类接口时的显式判据（404 / 405 / 501 / NOT_FOUND）。
 * 需求 §4：**不得**静默 catch 成"点了没反应"——UI 必须能区分「未加载 / 后端不支持 / 失败」。
 */
export function isCategoryApiMissing(e: unknown): boolean {
  if (e instanceof ApiError) {
    return e.status === 404 || e.status === 405 || e.status === 501 || e.code === "NOT_FOUND";
  }
  // mock 模式下 request() 会把 MockHttpError 原样抛出（不经过 ApiError），这里按形状兜一层
  const err = e as { status?: unknown; code?: unknown } | null;
  if (err && typeof err === "object") {
    const st = typeof err.status === "number" ? err.status : 0;
    return st === 404 || st === 405 || st === 501 || err.code === "NOT_FOUND";
  }
  return false;
}
/** 分类相关请求的可读错误（404 时明确说「后端未提供分类接口」）。 */
export function categoryApiMessage(e: unknown, action = tHelper("api.categoryAction")): string {
  if (isCategoryApiMissing(e)) return tHelper("api.categoryApiMissing", { action, error: describeError(e) });
  return tHelper("api.categoryApiFailed", { action, error: describeError(e) });
}

const num01 = (v: unknown, dflt: number): number => {
  const n = Number(v);
  return Number.isFinite(n) ? n : dflt;
};

/** GET /api/categories → { categories 树(含 itemCount), stats, config }。 */
export async function getCategories(): Promise<CategoriesResponse> {
  const raw = rec(await request<unknown>("GET", "/categories"));
  const stats = rec(raw.stats);
  const config = rec(raw.config);
  return {
    categories: pickArray<CategoryNode>(raw, "categories"),
    stats: {
      counts: pickArray<CategoryStatCount>(stats, "counts"),
      uncategorized: numOr(stats.uncategorized, 0),
      pending: numOr(stats.pending, 0),
      total: numOr(stats.total, 0),
      missingFiles: numOr(stats.missingFiles, 0),
    },
    config: {
      autoThreshold: num01(config.autoThreshold, 0.75),
      suggestThreshold: num01(config.suggestThreshold, 0.4),
    } as CategoryConfig,
  };
}

/** 数字映射表归一化：服务端给 { id: count }，容忍数组形状 [{id,count}] 与缺字段。 */
function countMap(x: unknown): Record<string, number> {
  const out: Record<string, number> = {};
  if (Array.isArray(x)) {
    for (const e of x) {
      const r = rec(e);
      const id = typeof r.id === "string" ? r.id : "";
      if (id) out[id] = numOr(r.count, 0);
    }
    return out;
  }
  const r = rec(x);
  for (const [k, v] of Object.entries(r)) out[k] = numOr(v, 0);
  return out;
}

/**
 * GET /api/categories/counts?<与 /api/items 相同的筛选参数> → { all, uncategorized, tops, subs }
 * 一级分类栏显示的就是这份**当前筛选下**的计数（随关键词/标签/头像/来源/状态/容器/已导入/收藏变化）。
 */
export async function getCategoryCounts(q: ItemQuery = {}, signal?: AbortSignal): Promise<CategoryCounts> {
  const raw = rec(await request<unknown>("GET", "/categories/counts" + queryString(itemFilterParams(q)), undefined, { signal }));
  return {
    all: numOr(raw.all, 0),
    uncategorized: numOr(raw.uncategorized, 0),
    tops: countMap(raw.tops),
    subs: countMap(raw.subs),
  };
}

/** GET /api/categories/:id/impact → 删除/合并前的影响面（UI 二次确认要显示的数字）。 */
export async function getCategoryImpact(id: string): Promise<CategoryImpact> {
  const raw = rec(await request<unknown>("GET", "/categories/" + encodeURIComponent(id) + "/impact"));
  return {
    items: numOr(raw.items, 0),
    direct: raw.direct === undefined ? undefined : numOr(raw.direct, 0),
    subs: numOr(raw.subs, 0),
    suggestions: numOr(raw.suggestions, 0),
    children: arr<{ id: string; name: string }>(raw.children).filter((c) => c && typeof c.id === "string"),
  };
}

/** POST /api/categories/:id/move {parentId} —— 子分类换父（ID 不变）。 */
export async function moveCategory(id: string, parentId: string): Promise<CategoryNode> {
  const raw = rec(await request<unknown>("POST", "/categories/" + encodeURIComponent(id) + "/move", { parentId }));
  return rec(raw.category) as unknown as CategoryNode;
}

/** POST /api/categories/:id/merge {intoId} —— 素材与建议迁到目标后删源（事务）。 */
export async function mergeCategory(id: string, intoId: string): Promise<{ moved: number; movedSuggestions?: number; deleted: number }> {
  const raw = rec(await request<unknown>("POST", "/categories/" + encodeURIComponent(id) + "/merge", { intoId }));
  return {
    moved: numOr(raw.moved, 0),
    movedSuggestions: raw.movedSuggestions === undefined ? undefined : numOr(raw.movedSuggestions, 0),
    deleted: numOr(raw.deleted, 0),
  };
}

/** 条目级分类端点的响应可能是裸 ItemDetail，也可能是 { item: ItemDetail }（契约写的是后者）。 */
function detailFrom(raw: unknown): ItemDetailWeb {
  const outer = rec(raw);
  const inner = rec(outer.item);
  const pick = Array.isArray(outer.images) ? outer : Array.isArray(inner.images) ? inner : outer;
  const d = pick as unknown as ItemDetailWeb;
  return { ...d, images: arr(d.images), assets: arr(d.assets), avatars: arr(d.avatars), tags: arr(d.tags) };
}

/** POST /api/items/:id/category —— categoryId=null 清除归属（source='manual'）。 */
export async function setItemCategory(id: number, body: { categoryId: string | null; subCategoryId?: string | null }): Promise<ItemDetailWeb> {
  return detailFrom(await request<unknown>("POST", "/items/" + id + "/category", body));
}
/** POST /api/items/:id/category/accept —— 采纳当前建议（source='confirmed'，清建议）。 */
export async function acceptCategorySuggestion(id: number): Promise<ItemDetailWeb> {
  return detailFrom(await request<unknown>("POST", "/items/" + id + "/category/accept", {}));
}
/** POST /api/items/:id/category/dismiss —— 忽略建议（只清建议，不动归属）。 */
export async function dismissCategorySuggestion(id: number): Promise<ItemDetailWeb> {
  return detailFrom(await request<unknown>("POST", "/items/" + id + "/category/dismiss", {}));
}
/** POST /api/items/category/batch —— mode: set(默认) | clear_sub | resuggest。 */
export async function batchSetItemCategory(body: {
  itemIds: number[];
  categoryId?: string | null;
  subCategoryId?: string | null;
  mode?: "set" | "clear_sub" | "resuggest";
}): Promise<BatchCategoryResponse> {
  const raw = rec(await request<unknown>("POST", "/items/category/batch", body));
  return {
    updated: numOr(raw.updated, 0),
    failed: arr<{ itemId: number; reason: string }>(raw.failed),
    requested: numOr(raw.requested, body.itemIds.length),
  };
}

export interface UndoOperation { id: number; kind: string; label: string; created_at: string; status: string }
export function listUndoOperations(): Promise<{ operations: UndoOperation[] }> {
  return request("GET", "/undo");
}
export function undoOperation(id: number): Promise<{ undone: true; id: number; restored: number }> {
  return request("POST", "/undo/" + id, { confirm: true });
}
export function batchSetItemTags(body: { itemIds: number[]; tagId: number; mode: "add" | "remove" }): Promise<{ updated: number; requested: number; failed: { itemId: number; reason: string }[] }> {
  return request("POST", "/items/tags/batch", body);
}
export function getCategoryReview(offset: number, signal?: AbortSignal): Promise<{
  total: number; offset: number; pageSize: number; rows: import("@core/categories/facets").CategoryReviewRow[];
}> {
  return request("GET", "/categories/review" + queryString({ offset }), undefined, { signal, timeoutMs: 120000 });
}

export function applyCategoryReview(choices: import("@core/categories/facets").CategoryReviewChoice[]): Promise<{ updated: number; undoId: number | null }> {
  return request("POST", "/categories/review", { choices }, { timeoutMs: 120000 });
}

/** POST /api/categories/reclassify —— 自动分类（apply=false 只出建议；onlyUncategorized 只处理未分类）。 */
export async function reclassifyCategories(body: {
  itemIds?: number[];
  onlyUncategorized?: boolean;
  apply?: boolean;
  all?: boolean;
  limit?: number;
}): Promise<ReclassifyResponse> {
  const raw = rec(await request<unknown>("POST", "/categories/reclassify", body, { timeoutMs: 120000 }));
  return {
    scanned: numOr(raw.scanned, 0),
    applied: numOr(raw.applied, 0),
    suggested: numOr(raw.suggested, 0),
    cleared: numOr(raw.cleared, 0),
    skipped: numOr(raw.skipped, 0),
    protected: numOr(raw.protected, 0),
    results: arr<ReclassifyResponse["results"][number]>(raw.results),
  };
}
/** PUT /api/categories/config —— 自动/建议阈值（0..1，suggest 不得高于 auto）。 */
export function maintainLibrary(body: { scope: "all" | "uncategorized"; limit: number; offset?: number }): Promise<LibraryMaintenanceResult> {
  return request("POST", "/library/maintenance", { ...body, confirm: true }, { timeoutMs: 0 });
}
export async function setCategoryConfig(patch: { autoThreshold?: number; suggestThreshold?: number }): Promise<CategoryConfig> {
  const raw = rec(await request<unknown>("PUT", "/categories/config", patch));
  return { autoThreshold: num01(raw.autoThreshold, 0.75), suggestThreshold: num01(raw.suggestThreshold, 0.4) };
}
/** POST /api/categories —— 新建分类（分类树管理用；UI 暂未接线）。 */
export async function createCategory(body: { id?: string; name: string; parentId?: string | null; sort?: number }): Promise<CategoryNode> {
  const raw = rec(await request<unknown>("POST", "/categories", body));
  return (rec(raw.category) as unknown as CategoryNode);
}
/** PATCH /api/categories/:id —— 改名/排序/启停/换父级。 */
export async function updateCategory(id: string, patch: { name?: string; parentId?: string | null; sort?: number; enabled?: boolean }): Promise<CategoryNode> {
  const raw = rec(await request<unknown>("PATCH", "/categories/" + encodeURIComponent(id), patch));
  return (rec(raw.category) as unknown as CategoryNode);
}
/**
 * DELETE /api/categories/:id?transferTo=<id|none> —— 素材先转移再删；系统分类 409。
 * transferTo 缺省（undefined）时不带该参数，服务端按"未分类"处理。
 */
export function deleteCategory(id: string, transferTo?: string | null): Promise<{ moved: number; movedSubs: number; deleted?: number }> {
  const q = transferTo === undefined ? "" : "?transferTo=" + encodeURIComponent(transferTo === null ? "none" : transferTo);
  return request("DELETE", "/categories/" + encodeURIComponent(id) + q);
}
export function deleteItem(id: number, opts?: { force?: boolean; permanent?: boolean }): Promise<unknown> {
  const qs = queryString({
    force: opts?.force ? "1" : undefined,
    permanent: opts?.permanent ? "1" : undefined,
  });
  return request("DELETE", "/items/" + id + qs);
}
export function restoreItem(id: number): Promise<ItemCardWeb> { return request("POST", "/items/" + id + "/restore"); }
export function batchDeleteItems(body: { itemIds: number[]; force?: boolean; permanent?: boolean }): Promise<{
  requested: number;
  deleted: number;
  failed: { itemId: number; reason: string; code?: string }[];
}> {
  return request("POST", "/items/batch-delete", body);
}
export function batchRestoreItems(body: { itemIds: number[] }): Promise<{
  requested: number;
  restored: number;
  failed: { itemId: number; reason: string }[];
}> {
  return request("POST", "/items/batch-restore", body);
}
export function addImages(id: number, body: { paths?: string[]; url?: string; role?: string; origin?: string }): Promise<unknown> {
  return request("POST", "/items/" + id + "/images", body);
}
export function refreshItemImages(id: number): Promise<{ downloaded: number; added: number; failed: number }> {
  return request("POST", "/items/" + id + "/images/refresh", undefined, { timeoutMs: 180000 });
}
export function deleteImage(id: number, imageId: number): Promise<unknown> { return request("DELETE", "/items/" + id + "/images/" + imageId); }
export function setCover(id: number, imageId: number): Promise<unknown> { return request("POST", "/items/" + id + "/images/" + imageId + "/cover"); }
export function addAsset(id: number, path: string): Promise<AssetRow> { return request("POST", "/items/" + id + "/assets", { path }); }
export interface AssetRelocationCandidate {
  assetId: number;
  itemId: number;
  title: string;
  path: string;
}
export async function getAssetRelocationCandidates(assetId: number): Promise<{ candidates: AssetRelocationCandidate[]; reason?: string }> {
  const raw = rec(await request<unknown>("GET", "/assets/" + assetId + "/relocation-candidates"));
  const candidates = arr<unknown>(raw.candidates).map((value) => {
    const candidate = rec(value);
    return {
      assetId: numOr(candidate.assetId, 0), itemId: numOr(candidate.itemId, 0),
      title: String(candidate.title ?? ""), path: String(candidate.path ?? ""),
    };
  }).filter((candidate) => candidate.assetId > 0 && candidate.itemId > 0 && candidate.path !== "");
  return { candidates, reason: typeof raw.reason === "string" ? raw.reason : undefined };
}
export function relocateMissingAsset(assetId: number, body: { expectedItemId: number; expectedPath: string } & ({
  candidateId: number;
  expectedCandidatePath: string; expectedCandidateItemId: number;
} | { newPath: string })): Promise<{ ok: true }> {
  // Hashing the candidate can take longer than the normal API deadline on large or slow disks.
  return request("POST", "/assets/" + assetId + "/relocate", body, { timeoutMs: 0 });
}
export function removeMissingAsset(assetId: number, body: { expectedItemId: number; expectedPath: string }): Promise<{ ok: true }> {
  return request("POST", "/assets/" + assetId + "/remove-missing", body);
}
/**
 * POST /items/:id/assets 的 expected 强验版本（import-precheck spec §6.3/§9.1）。
 *
 * 只登记用户刚在预检卡里看过的**单个文件**（path + expected），不提交原目录；
 * 服务端在任何业务写入前重验 size/mtime（有 sha256 时强制重算）并过严格 owner 门：
 * 陈旧 → 409 details.code=PRECHECK_STALE；属于另一个条目 → 409 PATH_OWNED_BY_OTHER_ITEM。
 * 旧 addAsset(id, path) 的调用方/响应/legacy 行为保持不变。
 */
export async function addAssetWithExpected(
  id: number, path: string, expected: PrecheckExpected,
): Promise<{ added: number; assetIds: number[] }> {
  const raw = rec(await request<unknown>("POST", "/items/" + id + "/assets", { path, expected }));
  return { added: numOr(raw.added, 0), assetIds: arr<unknown>(raw.assetIds).map((x) => numOr(x, 0)) };
}
/** 套装/合集 */
export function getCollections(): Promise<{ collections: { id: number; name: string; itemCount: number }[] }> { return request("GET", "/collections"); }
export interface CollectionMember { id: number; title: string; status: ItemStatus; sourceSite: SourceSite }
/** 套装成员（用于"把套装里的其他条目合并到本条"）。 */
export function getCollection(id: number): Promise<{ id: number; itemIds: number[]; items: CollectionMember[] }> {
  return request("GET", "/collections/" + id);
}
export function createCollection(name: string, itemIds?: number[]): Promise<{ id: number; name: string; itemCount: number }> { return request("POST", "/collections", { name, itemIds }); }
/** 删掉整个套装（只删分组，不动条目本身）。 */
export function deleteCollection(id: number): Promise<unknown> { return request("DELETE", "/collections/" + id); }
export function addToCollection(id: number, itemIds: number[]): Promise<unknown> { return request("POST", "/collections/" + id + "/items", { itemIds }); }
export function removeFromCollection(id: number, itemId: number): Promise<unknown> { return request("DELETE", "/collections/" + id + "/items/" + itemId); }
/** 合并条目：把 source 的压缩包/图片/模型/标签/历史并到 target，source 进回收站 */
export function mergeItems(sourceId: number, targetId: number): Promise<unknown> { return request("POST", "/items/merge", { sourceId, targetId }); }
/** 把已有（扫库建出来的）本地条目关联到 BOOTH 商品：补元数据 + 抓图集。merge=true 时合并到已存在的同商品条目。 */
// ---------- Unity 编辑器桥（把素材真正导入当前打开的工程）----------
export interface UnityEditorInfoWeb {
  endpoint: string; serverName: string; dataPath: string; projectPath: string; projectName: string;
  unityVersion: string; isPlaying: boolean; isCompiling: boolean; scenePath: string;
}
/** 从包名/工程路径里认出来的 avatar。 */
export interface UnityAvatarHintWeb { id: number; name: string; via: string }
export interface UnityStatusWeb {
  ok: boolean; endpoint: string; serverName?: string; error?: string; editor?: UnityEditorInfoWeb;
  projectAvatar?: UnityAvatarHintWeb | null; projectId?: number | null; registered?: boolean;
  /** 边界过滤后**可连接**的候选（已脱敏：回环，或显式 allow_remote 放行的远端） */
  candidates: string[];
  /** 因非回环被丢弃的端点数（>0 时前端提示"已忽略"） */
  dropped?: number;
  /** 是否显式允许非回环端点 */
  allowRemote?: boolean;
}
export interface UnityPackageWeb {
  key: string; label: string; assetId: number; container: string; sourcePath: string;
  entryPath: string | null; innerEntryPath: string | null; size: number; note?: string;
  /** 这个包是给哪个 avatar 的（认不出来是 null） */
  avatar?: UnityAvatarHintWeb | null;
  /** 是否匹配"当前打开那个工程"的 avatar */
  matched?: boolean;
}
/** 探测当前打开的 Unity 编辑器（MCP for Unity）。Unity 没开时返回 {ok:false}，不抛错。 */
export function unityStatus(options: { monitor?: boolean; signal?: AbortSignal } = {}): Promise<UnityStatusWeb> {
  return request("GET", options.monitor ? "/unity/status?monitor=1" : "/unity/status", undefined, { timeoutMs: 12000, signal: options.signal });
}

export function getUnitySelectionSources(signal?: AbortSignal): Promise<UnitySelectionSourcesResult> {
  return request("POST", "/unity/selection-sources", undefined, { timeoutMs: 32000, signal });
}
/** 这个条目里能导入 Unity 的 .unitypackage（压缩包内的、zip 套 zip 的都列）。传 projectPath 时会标出"哪些是当前工程那个 avatar 的"。 */
export function unityPackages(itemId: number, projectPath?: string | null, refresh = false): Promise<{ itemId: number; projectAvatar: UnityAvatarHintWeb | null; scanErrors?: number; packages: UnityPackageWeb[] }> {
  return request("GET", "/unity/packages" + queryString({ itemId, project: projectPath ?? undefined, refresh: refresh ? 1 : undefined }), undefined, { timeoutMs: 150000 });
}
/*
 * task-1：旧 `POST /unity/import` 直导接口已弃用（后端 409 UNITY_IMPORT_REQUIRES_PLAN）——
 * 它绕过 计划快照 → 风险确认 → 作业验证。导入统一走 /import-plans（createImportPlans →
 * confirmImportPlan → executeImportPlan，即「头像工作台」链路）。
 */
export function linkBooth(id: number, url: string, merge = false): Promise<unknown> {
  return request("POST", "/items/" + id + "/link-booth", { url, merge });
}
/** 追加标签（api.md v1.1：POST /items/:id/tags {tags}）→ ItemDetail */
export function addItemTags(id: number, tags: string[]): Promise<unknown> { return request("POST", "/items/" + id + "/tags", { tags }); }
/** 删除单个标签（api.md v1.1：DELETE /items/:id/tags/:tagId）→ ItemDetail */
export function removeItemTag(id: number, tagId: number | string): Promise<unknown> { return request("DELETE", "/items/" + id + "/tags/" + encodeURIComponent(String(tagId))); }
/** 缩略图重排（api.md v1.1：POST /items/:id/images/reorder {imageIds}）→ ItemDetail */
export function reorderImages(id: number, imageIds: number[]): Promise<unknown> { return request("POST", "/items/" + id + "/images/reorder", { imageIds }); }
export function addItemAvatars(id: number, avatarIds: number[], match: AvatarMatch): Promise<unknown> {
  return request("POST", "/items/" + id + "/avatars", { avatarIds, match });
}
export function removeItemAvatar(id: number, avatarId: number): Promise<unknown> { return request("DELETE", "/items/" + id + "/avatars/" + avatarId); }
/** 按素材内容校正：只保留有包内证据（archive_path/unitypackage_path/filename）的适配模型。 */
export function pruneItemAvatars(id: number): Promise<{ ok: boolean; removed: { id: number; name: string; sources: string[] }[]; kept: string[]; note?: string }> {
  return request("POST", "/items/" + id + "/avatars/prune", {});
}

function jobIdResponse(raw: unknown): JobIdResponse {
  const r = rec(raw);
  const out: JobIdResponse = { jobId: numOr(r.jobId, 0) };
  if (r.itemId !== undefined && r.itemId !== null) out.itemId = numOr(r.itemId, 0);
  return out;
}
export async function checkUpdate(id: number): Promise<JobIdResponse> {
  return jobIdResponse(await request<unknown>("POST", "/items/" + id + "/check-update"));
}
export async function matchAvatars(id: number): Promise<JobIdResponse> {
  return jobIdResponse(await request<unknown>("POST", "/items/" + id + "/match-avatars"));
}

// ---------------- 检查更新 ----------------
/**
 * 检查应用更新（GET /api/update-check?force=1）。
 * 契约：**永远 200**，失败也是 {ok:false,error,current,checkedAt}；这里再做一层形状归一化。
 * 内置 mock 模式下后端不可达 → 直接返回 ok:false 的降级对象（不抛，按钮只 toast 一行）。
 */
export async function checkAppUpdate(force = false): Promise<UpdateCheckResponse> {
  const nowIso = (): string => new Date().toISOString();
  if (mode === "mock") {
    return { ok: false, error: tHelper("api.updateMockMode"), current: "?", checkedAt: nowIso() };
  }
  try {
    const raw = rec(await request<unknown>("GET", "/update-check" + queryString({ force: force ? 1 : undefined })));
    if (raw.ok === false) {
      return {
        ok: false,
        error: typeof raw.error === "string" && raw.error ? raw.error : tHelper("api.updateFailedNoReason"),
        current: typeof raw.current === "string" ? raw.current : "?",
        checkedAt: typeof raw.checkedAt === "string" ? raw.checkedAt : nowIso(),
      };
    }
    return {
      ok: true,
      current: typeof raw.current === "string" ? raw.current : "?",
      checkedAt: typeof raw.checkedAt === "string" ? raw.checkedAt : nowIso(),
      latest: typeof raw.latest === "string" ? raw.latest : undefined,
      hasUpdate: raw.hasUpdate === true,
      publishedAt: typeof raw.publishedAt === "string" ? raw.publishedAt : null,
      url: typeof raw.url === "string" ? raw.url : undefined,
      notes: typeof raw.notes === "string" ? raw.notes : "",
      assetName: typeof raw.assetName === "string" ? raw.assetName : null,
      assetSize: Number.isFinite(Number(raw.assetSize)) ? Number(raw.assetSize) : null,
      fromCache: raw.fromCache === true,
    };
  } catch (e) {
    return { ok: false, error: describeError(e), current: "?", checkedAt: nowIso() };
  }
}

export interface BoothUpdateRow {
  id: number; itemId: number; title: string; sourceItemId: string | null;
  detectedAt: string; kind: string; detailJson: string | null; applied: number;
}
export async function listBoothUpdates(limit = 100) {
  return request<{ updates: BoothUpdateRow[] }>("GET", "/booth-updates?limit=" + Math.max(1, Math.min(250, Math.floor(limit))));
}

// ---------------- 头像 ----------------
export async function listAvatars(q?: { q?: string; ownedOnly?: boolean }): Promise<AvatarsResponse> {
  const raw = await request<unknown>("GET", "/avatars" + queryString({ q: q?.q, ownedOnly: q?.ownedOnly ? 1 : undefined }));
  return { avatars: pickArray<AvatarCard>(raw, "avatars") };
}
export async function getAvatarItems(id: number, q?: ItemQuery): Promise<ItemsResponse> {
  const raw = await request<unknown>("GET", "/avatars/" + id + queryString({ q: q?.q, ownedOnly: q?.ownedOnly ? 1 : undefined, limit: q?.limit }));
  const items = pickArray<ItemCardWeb>(raw, "items");
  return { total: numOr(rec(raw).total, items.length), items };
}
export function createAvatar(body: { name: string; aliases?: string[]; kind?: string; owned?: boolean; boothItemId?: string }): Promise<AvatarCard> {
  return request("POST", "/avatars", body);
}
export function patchAvatar(id: number, patch: Record<string, unknown>): Promise<AvatarCard> { return request("PATCH", "/avatars/" + id, patch); }
export async function listAvatarAliases(id: number): Promise<import("./types").AvatarAliasRow[]> {
  const raw = await request<unknown>("GET", "/avatars/" + id + "?limit=1");
  return arr<import("./types").AvatarAliasRow>(rec(raw).aliases);
}
export function addAlias(id: number, alias: string, lang?: string, source?: string): Promise<unknown> {
  return request("POST", "/avatars/" + id + "/aliases", { alias, lang, source });
}
export function removeAlias(id: number, aliasId: number): Promise<unknown> { return request("DELETE", "/avatars/" + id + "/aliases/" + aliasId); }

// ---------------- 资产 ----------------
export async function getAsset(id: number): Promise<AssetDetailResponse> {
  const raw = await request<AssetDetailResponse>("GET", "/assets/" + id);
  return { ...(raw as AssetDetailResponse), avatars: arr(raw?.avatars) };
}
export async function getAssetTree(id: number, opts: { nested?: string; quick?: boolean } = {}): Promise<AssetTreeResponse> {
  // root 目录只读 GET；嵌套展开是显式动作，走 POST（GET 不再解包/写临时文件）。
  const raw = opts.nested
    ? await request<AssetTreeResponse>("POST", "/assets/" + id + "/tree", { nested: opts.nested })
    : await request<AssetTreeResponse>("GET", "/assets/" + id + "/tree" + (opts.quick ? "?quick=1" : ""));
  return {
    ...(raw as AssetTreeResponse),
    entries: arr<ArchiveEntry>(raw?.entries),
    // 目录完整性：null/缺失 = 未知（旧条目），不冒充完整
    listing: (raw?.listing ?? null) as AssetTreeResponse["listing"],
  } as AssetTreeResponse;
}
export async function getUnityPackage(id: number): Promise<UnityPackageResponse> {
  const raw = await request<UnityPackageResponse>("GET", "/assets/" + id + "/unitypackage");
  const assets = arr<UnityPackageAsset>(raw?.assets);
  const byTypeRaw = rec(raw).byType;
  const byType = byTypeRaw && typeof byTypeRaw === "object" && !Array.isArray(byTypeRaw)
    ? (byTypeRaw as Record<string, number>)
    : undefined;
  const pkgs = rec(raw).packages;
  return {
    ...(raw as UnityPackageResponse), assets, total: numOr(rec(raw).total, assets.length), byType,
    packages: Array.isArray(pkgs) ? (pkgs as UnityPackageResponse["packages"]) : undefined,
    container: typeof rec(raw).container === "string" ? String(rec(raw).container) : undefined,
  };
}
export async function reindexAsset(id: number): Promise<JobIdResponse> {
  return jobIdResponse(await request<unknown>("POST", "/assets/" + id + "/reindex"));
}
export async function extractAssetTemp(
  id: number,
  opts: { entryPrefix?: string; nested?: string } = {},
): Promise<{ ok: true; dir: string; files: number; bytes: number; reused: boolean }> {
  return await request("POST", "/assets/" + id + "/extract-temp", opts);
}

export interface EntryPreview { contentType: string; url: string | null; text: string | null; bytes?: number }

/** 从压缩包内直读单文件（图片 → objectURL；文本 → 前 64KB 文本）。 */
export async function readEntry(
  assetId: number,
  path: string,
  opts?: { package?: string; guid?: string; nested?: string },
): Promise<EntryPreview> {
  const params = new URLSearchParams({ path });
  if (opts?.package) params.set("package", opts.package);
  if (opts?.guid) params.set("guid", opts.guid);
  if (opts?.nested) params.set("nested", opts.nested);
  const q = "?" + params.toString();
  if (mode === "mock") {
    const r = mockEntry(assetId, path);
    return { contentType: r.contentType, url: r.dataUrl, text: r.text };
  }
  const t = timeoutSignal(20000);
  try {
    const res = await fetch(API_BASE + "/assets/" + assetId + "/entry" + q, { signal: t.signal });
    if (!res.ok) {
      throw await readHttpError(res, tHelper("api.readEntryFailed", { status: res.status }), res.status === 404 ? "NOT_FOUND" : "INVALID_INPUT");
    }
    const ct = res.headers.get("content-type") ?? "application/octet-stream";
    if (ct.startsWith("image/")) {
      const blob = await res.blob();
      return { contentType: ct, url: URL.createObjectURL(blob), text: null, bytes: blob.size };
    }
    const buf = await res.arrayBuffer();
    const text = new TextDecoder("utf-8", { fatal: false }).decode(buf.slice(0, 65536));
    return { contentType: ct, url: null, text, bytes: buf.byteLength };
  } catch (e) {
    if (e instanceof ApiError) throw e;
    const r = mockEntry(assetId, path);
    return { contentType: r.contentType, url: r.dataUrl, text: r.text };
  } finally {
    t.cancel();
  }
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

export type VersionLinkRelation = VersionLink["relation"];
export type VersionLinkBasis = VersionLink["basis"];
export type VersionLinkState = VersionLink["state"];

/** GET /api/items/:id/version-links —— 纯读；state 筛选 + 分页。 */
export async function listVersionLinks(itemId: number, q: { state?: VersionLinkState; limit?: number; offset?: number } = {}): Promise<{ itemId: number; total: number; links: VersionLink[] }> {
  const raw = rec(await request<unknown>("GET", "/items/" + itemId + "/version-links" + queryString({ state: q.state, limit: q.limit, offset: q.offset })));
  return { itemId: numOr(raw.itemId, itemId), total: numOr(raw.total, 0), links: arr<VersionLink>(raw.links) };
}

export interface VersionDiffReport {
  itemId: number; generatedAt: string;
  a: { assetId: number; path: string; size: number; sha256: string | null; signature: unknown };
  b: { assetId: number; path: string; size: number; sha256: string | null; signature: unknown };
  content: null | { kind: "unavailable"; reason: string } | { kind: "signature"; sameFileHash: boolean | null; sameStructure: boolean | null; sameGuidSet: boolean | null; note: string }
    | { kind: "archive"; containerA: string; containerB: string; truncatedA: boolean; truncatedB: boolean; limitedA: unknown; limitedB: unknown; passwordProtectedA: boolean; passwordProtectedB: boolean;
      counts: { a: number; b: number; added: number; removed: number; sizeChanged: number; samePath: number; contentChanged: number; sameContent: number; unknownContent: number;
        byCategory: Record<"material" | "texture" | "model", { changed: number; same: number; unknown: number }> };
      hashLimits: { maxEntries: number; maxEntryBytes: number; totalSourceBytes: number; entriesHashed: number; bytesHashed: number; budgetExceeded: boolean };
      nestedPackages: unknown[]; entries: { path: string; category: "material" | "texture" | "model" | null; nestedPackage: boolean; state: string; sizeA: number | null; sizeB: number | null; contentChanged: boolean | null; contentHashStatus: string }[] }
    | { kind: "unitypackage"; truncated: boolean; limitedA: unknown; limitedB: unknown; counts: { a: number; b: number; added: number; removed: number; pathChanged: number; samePath: number; contentChanged: number; sameContent: number; unknownContent: number; byType: Record<string, { added: number; removed: number; contentChanged: number }> }; entries: { guid: string; state: string; aPath: string | null; bPath: string | null; aType: string | null; bType: string | null; aSize: number | null; bSize: number | null; aContentSha256: string | null; bContentSha256: string | null; contentChanged: boolean | null }[] };
}
export function getVersionDiff(itemId: number, assetAId: number, assetBId: number): Promise<VersionDiffReport> {
  return request("GET", "/items/" + itemId + "/version-diff" + queryString({ assetAId, assetBId }), undefined, { timeoutMs: 120000 });
}

/** POST /api/items/:id/version-links —— 建候选（人工声明，不冒充 proven）。 */
export async function createVersionLink(itemId: number, body: {
  assetAId: number; assetBId: number; relation: VersionLinkRelation; basis?: VersionLinkBasis; evidence?: unknown;
}): Promise<VersionLink> {
  return request<VersionLink>("POST", "/items/" + itemId + "/version-links", body);
}

/** PATCH /api/items/:id/version-links/:linkId —— 确认/更正/撤销；expectedVersion 必填（CAS）。 */
export async function patchVersionLink(itemId: number, linkId: number, body: {
  relation?: VersionLinkRelation; state?: VersionLinkState; expectedVersion: number;
}): Promise<VersionLink> {
  return request<VersionLink>("PATCH", "/items/" + itemId + "/version-links/" + linkId, body);
}

/** DELETE /api/items/:id/version-links/:linkId —— 删除记录（审计留痕）。 */
export async function deleteVersionLink(itemId: number, linkId: number): Promise<{ deleted: boolean }> {
  const raw = rec(await request<unknown>("DELETE", "/items/" + itemId + "/version-links/" + linkId));
  return { deleted: raw.deleted === true };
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
function numOrNull(x: unknown): number | null { return x === null || x === undefined ? null : numOr(x, 0); }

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

// ---------------- 工程 ----------------
export interface ProjectRow { id: number; name: string; path: string; created_at: string }
export async function listProjects(): Promise<{ projects: ProjectRow[] }> {
  return { projects: pickArray<ProjectRow>(await request<unknown>("GET", "/projects"), "projects") };
}
export async function registerProject(path: string, name?: string): Promise<number> {
  const { id } = await request<{ id: number }>("POST", "/projects", { name, path });
  if (!Number.isSafeInteger(id) || id <= 0) throw new Error(tHelper("api.missingProjectId"));
  return id;
}

export function recordImport(projectId: number, itemId: number, assetId?: number): Promise<unknown> {
  return request("POST", "/projects/" + projectId + "/imports", { itemId, assetId });
}

export function getInventoryProjects(signal?: AbortSignal): Promise<{ projects: ProjectInventoryProject[] }> {
  return request("GET", "/project-inventory/projects", undefined, { signal });
}

export function getProjectAssetSync(path: string, q: string, offset: number, signal?: AbortSignal): Promise<import("@core/contracts").ProjectAssetSyncPage> {
  return request("GET", "/project-inventory/sync" + queryString({ path, q, offset }), undefined, { signal });
}

export function setProjectAssetSync(path: string, enabled: boolean): Promise<import("@core/contracts").ProjectAssetSyncPage> {
  return request("POST", "/project-inventory/sync", { path, enabled });
}

export function locateSyncedProjectAsset(path: string, guid: string): Promise<{ path: string }> {
  return request("POST", "/project-inventory/sync/locate", { path, guid }, { timeoutMs: 30000 });
}

export function locateItemInUnity(itemId: number, projectPath: string): Promise<{ path: string }> {
  return request("POST", "/items/" + itemId + "/locate-in-unity", { projectPath }, { timeoutMs: 30000 });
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

export function getInventoryItems(path: string, signal?: AbortSignal): Promise<{ items: ProjectInventoryItem[] }> {
  return request("GET", "/project-inventory" + queryString({ path }), undefined, { signal });
}

export function getInventoryFiles(path: string, itemId: number, offset: number, check: boolean, signal?: AbortSignal):
  Promise<ProjectInventoryFiles & { current?: CurrentImportLocation[] }> {
  return request("GET", "/project-inventory/files" + queryString({ path, itemId, offset, check: check ? "1" : undefined }), undefined, { signal });
}

export function locateInventoryFile(path: string, itemId: number, guid: string): Promise<{ path: string }> {
  return request("POST", "/project-inventory/locate", { path, itemId, guid });
}

export function recheckProjectInventory(path: string): Promise<{
  checkedAt: string; total: number; unchanged: number; moved: number; missing: number;
  results: { itemId: number; title: string; guid: string; recordedPath: string; state: string; path?: string }[];
}> {
  return request("POST", "/project-inventory/recheck", { path }, { timeoutMs: 0 });
}

export function downloadProjectInventory(path: string): void {
  window.location.assign(API_BASE + "/project-inventory/export" + queryString({ path }));
}

export function runProjectReproduction(
  path: string,
  manifest: import("@core/project-reproduction").ProjectReproductionManifest | undefined,
  signal: AbortSignal,
): Promise<import("@core/project-reproduction").ProjectReproductionReport> {
  return request("POST", "/project-inventory/reproduction", { path, manifest }, { signal, timeoutMs: 190_000 });
}

/** 一次读取所选工程已记录的 GUID 匹配。空结果表示没有引用证据。 */
export async function getProjectUsage(projectId: number, signal?: AbortSignal): Promise<ProjectUsageResponse> {
  const usage = await request<ProjectUsageResponse>("GET", "/projects/" + projectId + "/usage", undefined, { signal });
  if (usage?.projectId !== projectId || !Array.isArray(usage.items)) {
    throw new Error(tHelper("api.missingProjectUsage"));
  }
  return usage;
}

/**
 * 这个条目被哪些工程**真的用到**（GUID 求交，不是 project_imports 的登记）。
 * 后端没有这个端点（旧版）或还没扫过 → 返回空数组，调用方静默（不弹错、不崩）。
 * 形状一律经 rec/arr/numOr 归一化：裸数组、{projects:[]}、缺字段都吃。
 */
export async function itemUsage(itemId: number): Promise<ItemUsageResponse> {
  const raw = await request<unknown>("GET", "/items/" + itemId + "/usage", undefined, { timeoutMs: 15000 });
  const r = rec(raw);
  const projects = arr<Record<string, unknown>>(r.projects).map((p) => ({
    projectId: numOr(p.projectId, 0),
    name: typeof p.name === "string" ? p.name : "",
    path: typeof p.path === "string" ? p.path : "",
    files: numOr(p.files, 0),
    paths: arr<unknown>(p.paths).map((x) => String(x)),
  }));
  return { itemId: numOr(r.itemId, itemId), projects };
}

/**
 * 扫这个工程 Assets/ 的 GUID 并与素材库求交（会写 project_refs；后端可能要跑几十秒 → 120s 超时）。
 * 未实现的旧后端 → 404 ApiError，调用方自己兜住。
 */
export async function scanProjectUsage(projectId: number): Promise<ScanUsageResponse> {
  const raw = await request<unknown>("POST", "/projects/" + projectId + "/scan-usage", undefined, { timeoutMs: 120000 });
  const r = rec(raw);
  return {
    projectId: numOr(r.projectId, projectId),
    scannedFiles: numOr(r.scannedFiles, 0),
    guidCount: numOr(r.guidCount, 0),
    matchedGuids: numOr(r.matchedGuids, 0),
    matchedItems: numOr(r.matchedItems, 0),
    matchedAssets: numOr(r.matchedAssets, 0),
    truncated: r.truncated === true,
    remaining: r.remaining === true,
    ms: numOr(r.ms, 0),
  };
}

// ---------------- 其它 ----------------
export async function listRoots(): Promise<RootsResponse> {
  return { roots: pickArray<LibraryRootRow>(await request<unknown>("GET", "/roots"), "roots") };
}
/** GET /api/tags —— v3 起契约补 color/sort/itemCount（缺 itemCount 时前端只不显示计数）。 */
export async function addRoot(path: string, mode?: string): Promise<LibraryRootRow> {
  return request<LibraryRootRow>("POST", "/roots", { path, mode });
}
export async function removeRoot(id: number): Promise<{ ok: boolean }> { return request<{ ok: boolean }>("DELETE", "/roots/" + id); }
export async function getSettings(): Promise<SettingsResponse> { return request<SettingsResponse>("GET", "/settings"); }
export async function updateSettings(patch: Partial<{
  downloadRoot: string;
  unityMcpUrl: string;
  unityMcpAllowRemote: boolean;
  updateRepo: string;
  updateToken: string;
  closeAction: "tray" | "quit";
  startMinimized: boolean;
  proxyMode: "system" | "manual" | "direct";
  proxyUrl: string;
  liteUi: boolean;
  autoCheckUpdate: boolean;
  backupKeepCount: number;
  autoBackupIntervalDays: number;
  themeMode: "dark" | "light" | "system";
  uiLocale: "system" | "zh-CN" | "en-US" | "ja-JP";
  searchSynonymsCustom: string;
  translateEnabled: boolean;
  translateProvider: "google" | "openai";
  translateTargetLang: "auto" | "zh-CN" | "zh-TW" | "en" | "ja" | "ko";
  translateApiBase: string;
  translateApiKey: string;
  translateModel: string;
  agentProvider: string;
  aiProviderUpdates: Record<string, { apiBase?: string; apiKey?: string | null; model?: string }>;
  agentApiBase: string;
  agentApiKey: string;
  agentModel: string;
  agentAllowUnityWrite: boolean;
  agentAutoSnapshot: boolean;
  agentCustomInstructions: string;
}>) {
  return request<Partial<SettingsResponse>>("PUT", "/settings", patch, { timeoutMs: 30000 });
}
export async function listWatches(): Promise<{ watches: WatchEntry[]; activeCount?: number; activePaths?: string[] }> {
  return request<{ watches: WatchEntry[]; activeCount?: number; activePaths?: string[] }>("GET", "/watch");
}
export async function addWatch(path: string) { return request<{ watches: WatchEntry[] }>("POST", "/watch", { path }); }
export async function removeWatch(path: string) { return request<{ watches: WatchEntry[] }>("DELETE", "/watch?path=" + encodeURIComponent(path)); }

export async function listTags(): Promise<TagsResponse> {
  const raw = pickArray<TagListRow>(await request<unknown>("GET", "/tags"), "tags");
  return {
    tags: raw.map((t) => ({
      id: numOr(t.id, 0),
      name: typeof t.name === "string" ? t.name : String(t.name ?? ""),
      namespace: typeof t.namespace === "string" ? t.namespace : null,
      color: typeof t.color === "string" ? t.color : null,
      sort: numOr(t.sort, 0),
      itemCount: t.itemCount === undefined ? undefined : numOr(t.itemCount, 0),
    })),
  };
}
/** POST /api/tags {name,color?} —— 幂等：同名（同一 namespace）直接返回已存在的那个。 */
export async function createTag(body: { name: string; color?: string | null; namespace?: string | null }): Promise<TagListRow> {
  const raw = rec(await request<unknown>("POST", "/tags", body));
  const tag = rec(raw.tag ?? raw);
  return {
    id: numOr(tag.id, 0), name: String(tag.name ?? body.name),
    namespace: typeof tag.namespace === "string" ? tag.namespace : null,
    color: typeof tag.color === "string" ? tag.color : null, sort: numOr(tag.sort, 0),
    itemCount: tag.itemCount === undefined ? undefined : numOr(tag.itemCount, 0),
  };
}
/** PATCH /api/tags/:id {name?,color?} —— 素材关联按 id 跟随，改名不丢关联。 */
export async function updateTag(id: number, patch: { name?: string; color?: string | null }): Promise<TagListRow> {
  const raw = rec(await request<unknown>("PATCH", "/tags/" + id, patch));
  const tag = rec(raw.tag ?? raw);
  return {
    id: numOr(tag.id, id), name: String(tag.name ?? ""),
    namespace: typeof tag.namespace === "string" ? tag.namespace : null,
    color: typeof tag.color === "string" ? tag.color : null, sort: numOr(tag.sort, 0),
    itemCount: tag.itemCount === undefined ? undefined : numOr(tag.itemCount, 0),
  };
}
/** DELETE /api/tags/:id → { removed }（同时删 item_tags 关联；不删素材、不删文件）。 */
export async function deleteTag(id: number): Promise<{ removed: number }> {
  const raw = rec(await request<unknown>("DELETE", "/tags/" + id));
  return { removed: numOr(raw.removed, 0) };
}
export function getStats(): Promise<StatsResponse> { return request("GET", "/stats"); }

// ---------------- 疑似重复 ----------------
/**
 * 后端契约（已冻结）：
 *   GET  /items/:id/duplicates?min&limit → { itemId, min, matches }
 *   GET  /duplicates?min&limit           → { min, groups }
 *   POST /duplicates/recompute           → { scanned, updated }
 * 后端可能还没上线（mock 模式下这些路由一律 404），故全部字段做归一化 + 调用方负责静默兜底。
 */
const DUP_LEVELS: DuplicateLevel[] = ["exact", "same-content", "near"];

function dupLevel(x: unknown): DuplicateLevel {
  return typeof x === "string" && (DUP_LEVELS as string[]).includes(x) ? (x as DuplicateLevel) : "near";
}
function dupStr(x: unknown): string { return typeof x === "string" ? x : ""; }
function dupStrOrNull(x: unknown): string | null { return typeof x === "string" && x ? x : null; }

function dupFiles(x: unknown): DuplicateFileDiff[] {
  return arr<unknown>(x).map((e) => {
    const er = rec(e);
    return { path: dupStr(er.path), size: numOr(er.size, 0) };
  });
}
function dupDiff(x: unknown): DuplicateDiff {
  const r = rec(x);
  return { added: dupFiles(r.added), removed: dupFiles(r.removed), changed: dupFiles(r.changed) };
}
function dupMatch(x: unknown): DuplicateMatch {
  const r = rec(x);
  return {
    otherAssetId: numOr(r.otherAssetId, 0),
    otherItemId: numOr(r.otherItemId, 0),
    otherTitle: dupStr(r.otherTitle),
    otherPath: dupStr(r.otherPath),
    otherVersionKey: dupStrOrNull(r.otherVersionKey),
    similarity: numOr(r.similarity, 0),
    level: dupLevel(r.level),
    reason: dupStr(r.reason),
    diff: dupDiff(r.diff),
  };
}
function dupGroupItem(x: unknown): DuplicateGroupItem {
  const r = rec(x);
  return {
    itemId: numOr(r.itemId, 0),
    title: dupStr(r.title),
    assetId: numOr(r.assetId, 0),
    path: dupStr(r.path),
    size: numOr(r.size, 0),
    versionKey: dupStrOrNull(r.versionKey),
  };
}

/** 某个条目在库里的疑似重复（min 默认服务端 0.9）。 */
export async function getItemDuplicates(itemId: number, min?: number): Promise<ItemDuplicatesResponse> {
  const raw = await request<unknown>("GET", "/items/" + itemId + "/duplicates" + queryString({ min }));
  const r = rec(raw);
  return {
    itemId: numOr(r.itemId, itemId),
    min: numOr(r.min, min ?? 0.9),
    matches: pickArray<unknown>(raw, "matches").map(dupMatch),
  };
}

/** 库级重复组（跨条目的疑似重复聚类）。 */
export async function getDuplicateGroups(min?: number, limit = 100, includeSameItem = false): Promise<DuplicateGroupsResponse> {
  const raw = await request<unknown>("GET", "/duplicates" + queryString({ min, limit, includeSameItem: includeSameItem ? 1 : undefined }));
  const r = rec(raw);
  const groups: DuplicateGroup[] = pickArray<unknown>(raw, "groups").map((g) => {
    const gr = rec(g);
    return {
      key: dupStr(gr.key),
      similarity: numOr(gr.similarity, 0),
      kind: gr.kind === "exact-file" || gr.kind === "similar-content" || gr.kind === "similar-image" || gr.kind === "booth-version" ? gr.kind : undefined,
      items: pickArray<unknown>(g, "items").map(dupGroupItem),
    };
  });
  return { min: numOr(r.min, min ?? 0.9), groups };
}

export function getSimilarImageGroups(options: { min?: number; limit?: number; offset?: number } = {}): Promise<{
  groups: DuplicateGroup[];
  scanned: number;
  candidates: number;
  offset: number;
  nextOffset: number | null;
  min: number;
}> {
  return request("GET", "/duplicates/images" + queryString(options), undefined, { timeoutMs: 60000 });
}

function relLevel(x: unknown): RelatedLevel { return x === "same-product" ? "same-product" : "likely"; }
function relatedMatch(x: unknown): RelatedMatch {
  const r = rec(x);
  return {
    itemId: numOr(r.itemId, 0),
    title: dupStr(r.title),
    score: numOr(r.score, 0),
    level: relLevel(r.level),
    shared: arr<unknown>(r.shared).map((s) => String(s)).filter(Boolean),
    reason: dupStr(r.reason),
    assetCount: numOr(r.assetCount, 0),
    imageCount: numOr(r.imageCount, 0),
  };
}

/**
 * 疑似同商品（模型包 / 材质包 / DLC 分开打包）：后端端点不存在（mock/旧版）或请求失败时由调用方静默。
 */
export async function getRelatedItems(itemId: number, min?: number): Promise<ItemRelatedResponse> {
  const raw = await request<unknown>("GET", "/items/" + itemId + "/related" + queryString({ min }));
  const r = rec(raw);
  return {
    itemId: numOr(r.itemId, itemId),
    min: numOr(r.min, min ?? 0.6),
    matches: pickArray<unknown>(raw, "matches").map(relatedMatch),
  };
}

/** 重算全部资产的重复签名（可能很慢，给 120s 超时）。 */
export async function recomputeSignatures(): Promise<RecomputeResponse> {
  const raw = await request<unknown>("POST", "/duplicates/recompute", undefined, { timeoutMs: 120000 });
  const r = rec(raw);
  return { scanned: numOr(r.scanned, 0), updated: numOr(r.updated, 0) };
}

export type { ArchiveEntry, AssetRow, BoothItemMeta, ContainerKind, ItemStatus, JobRow, LibraryRootRow, RootMode, SourceSite, TagRow };

// ---------------- Avatar 素材工作台（task-39） ----------------
/**
 * 契约由任务板固定（后端并行实现）。前端只做**宽容归一化**：
 * 字段同时吃 camelCase / snake_case，裸数组与 {key:[]} 都吃，缺字段补默认值。
 * ⚠️ 这里不定义任何新状态：单元执行状态（planned/importing/.../unknown）全部原样透传。
 */
function errOf(x: unknown): { code: string; message: string } | null {
  if (typeof x === "string" && x) return { code: "UNKNOWN", message: x };
  if (!x || typeof x !== "object") return null;
  const o = rec(x);
  const code = typeof o.code === "string" ? o.code : "";
  const message = typeof o.message === "string" ? o.message : "";
  return code || message ? { code: code || "UNKNOWN", message } : null;
}
function strField(o: Record<string, unknown>, a: string, b: string): string | null {
  const v = o[a] ?? o[b];
  return typeof v === "string" && v ? v : null;
}
function numField(o: Record<string, unknown>, a: string, b: string): number | null {
  const v = o[a] ?? o[b];
  if (v === null || v === undefined) return null;
  const n = Number(v);
  return Number.isFinite(n) ? n : null;
}

function workbenchAvatarOf(raw: unknown): WorkbenchAvatar {
  const o = rec(raw);
  // 后端形状：{ avatar: { id, name }, counts: { confirmed, probable, unknown, mixed } }
  const av = o.avatar && typeof o.avatar === "object" ? rec(o.avatar) : o;
  const c = rec(o.counts);
  const counts: WorkbenchAvatarCounts = {
    total: numOr(c.total, 0),
    confirmed: numOr(c.confirmed, 0),
    probable: numOr(c.probable, 0),
    unknown: numOr(c.unknown, 0),
    mixed: numOr(c.mixed, 0),
  };
  if (c.suggested !== undefined) counts.suggested = numOr(c.suggested, 0);
  for (const [k, v] of Object.entries(c)) if (counts[k] === undefined && Number.isFinite(Number(v))) counts[k] = Number(v);
  if (!counts.total) counts.total = counts.confirmed + counts.probable + counts.unknown + counts.mixed;
  return {
    id: numOr(av.id, 0),
    name: String(av.name ?? ("avatar #" + String(av.id ?? "?"))),
    kind: typeof av.kind === "string" ? av.kind : null,
    owned: numOr(av.owned, 0),
    coverPath: typeof av.coverPath === "string" ? av.coverPath : null,
    counts,
  };
}

/**
 * GET /api/workbench/units 的单元行 → WorkbenchItem。
 * 后端行形状：{ id, assetId, itemId, relPath, format, kind, name, size, fingerprint, policy, importable,
 *   mixed, parseState, parseError, avatars:[{avatarId,via,level,hits}], evidence, item:{id,title,status},
 *   asset:{id,path,kind,container,size}, updatedAt }（旧的扁平形状也继续兼容）。
 * unitId 一律用后端的数字 id —— 导入计划的 unitIds 要把它原样发回去。
 */
function workbenchItemOf(raw: unknown, idx: number): WorkbenchItem {
  const o = rec(raw);
  const itemRec = o.item && typeof o.item === "object" ? rec(o.item) : null;
  const assetRec = o.asset && typeof o.asset === "object" ? rec(o.asset) : null;
  const itemId = numOr(o.itemId ?? o.item_id ?? itemRec?.id, 0);
  const assetId = numField(o, "assetId", "asset_id") ?? (assetRec ? (numOr(assetRec.id, 0) || null) : null);
  const relPath = strField(o, "relPath", "rel_path");
  const avatars = arr<unknown>(o.avatars).map((x) => rec(x));
  const avatar0 = avatars.length ? avatars[0] : null;
  const level = (typeof avatar0?.level === "string" && avatar0.level)
    || (typeof o.level === "string" && o.level)
    || "unknown";
  const ev = o.evidence && typeof o.evidence === "object" ? rec(o.evidence) : null;
  const hits = avatars.flatMap((a) => arr<unknown>(a.hits).map(String)).slice(0, 6);
  const sources = avatars.map((a) => String(a.via ?? "")).filter(Boolean);
  const unitId = String(o.unitId ?? o.unit_id ?? o.id ?? o.key ?? "") ||
    [itemId, assetId === null ? "-" : assetId, relPath ?? "", idx].join(":");
  const parseState = typeof o.parseState === "string" ? o.parseState : strField(o, "parse_state", "parse_state");
  const parseError = strField(o, "parseError", "parse_error");
  return {
    unitId,
    itemId,
    assetId,
    title: String(o.title ?? itemRec?.title ?? o.name ?? ("item #" + itemId)),
    sourceSite: strField(o, "sourceSite", "source_site"),
    sourceItemId: strField(o, "sourceItemId", "source_item_id"),
    shopName: strField(o, "shopName", "shop_name"),
    coverImageId: numField(o, "coverImageId", "cover_image_id") ?? (itemRec ? numField(itemRec, "coverImageId", "cover_image_id") : null),
    packageName: strField(o, "packageName", "package_name") ?? (typeof o.name === "string" ? o.name : null),
    relPath,
    containerPath: strField(o, "containerPath", "container_path") ?? (assetRec ? strField(assetRec, "path", "path") : null),
    avatarId: avatar0 ? numField(avatar0, "avatarId", "avatar_id") : numField(o, "avatarId", "avatar_id"),
    avatarName: avatar0 ? (typeof avatar0.name === "string" ? avatar0.name : null) : strField(o, "avatarName", "avatar_name"),
    avatarMatches: avatars.flatMap((a) => {
      const id = numField(a, "avatarId", "avatar_id");
      return id === null ? [] : [{ id, name: String(a.name ?? ""), level: String(a.level ?? "unknown") }];
    }),
    variantIds: arr<unknown>(o.variantIds).map(String),
    assetStatus: assetRec ? strField(assetRec, "status", "status") : null,
    kind: strField(o, "kind", "kind"),
    level,
    evidence: ev
      ? { level: typeof ev.level === "string" ? ev.level : level, summary: String(ev.summary ?? ev.reason ?? ""), sources: arr<string>(ev.sources) }
      : (hits.length || sources.length ? { level, summary: hits.join(" / "), sources } : null),
    // 后端 policy：single_unitypackage / mixed_unitypackage / multi_package_container / unknown_structure
    policy: typeof o.policy === "string" && o.policy ? o.policy : "unknown_structure",
    mixed: o.mixed === true || o.policy === "mixed_unitypackage",
    importable: o.importable === true && o.available !== false,
    parseState: parseState ?? null,
    suggested: o.suggested === true || level === "probable" || level === "weak",
    confirmed: o.confirmed === true || level === "confirmed",
    error: errOf(o.error) ?? (parseError ? { code: "PARSE_" + String(parseState ?? "failed").toUpperCase(), message: parseError } : null),
  };
}

function planUnitOf(raw: unknown, idx: number): ImportPlanUnit {
  const o = rec(raw);
  const itemId = numOr(o.itemId ?? o.item_id, 0);
  const unitId = String(o.unitId ?? o.unit_id ?? o.key ?? "") || [itemId, idx].join(":");
  const path = strField(o, "packagePath", "package_path") ?? strField(o, "path", "path");
  const baseName = path ? (path.split(/[\\/]/).pop() ?? path) : null;
  const relPath = strField(o, "relPath", "rel_path");
  return {
    unitId,
    itemId,
    assetId: numField(o, "assetId", "asset_id"),
    title: String(o.title ?? o.name ?? (relPath ? relPath.split(/[\\/:]/).at(-1) : null) ?? baseName ?? tHelper("api.packageLabel", { id: unitId })),
    packagePath: path,
    relPath,
    policy: typeof o.policy === "string" && o.policy ? o.policy : "unknown_structure",
    mixed: o.mixed === true || o.policy === "mixed_unitypackage",
    suggested: o.suggested === true || o.status === "suggested",
    state: String(o.state ?? o.status ?? "pending"),
    error: errOf(o.error),
  };
}
function precheckOf(raw: unknown): ImportPrecheck {
  const o = rec(raw);
  const warnings = arr<unknown>(o.warnings).map((x) => String(x));
  const errors = arr<unknown>(o.errors).map((x) => errOf(x)).filter((x): x is { code: string; message: string } => !!x);
  return { ok: o.ok !== false && errors.length === 0, status: typeof o.status === "string" ? o.status : "", warnings, errors };
}
/**
 * 风险扫描归一化：兼容扁平 { risk_state, risk_hits, risk_scan } 与嵌套 { risk:{state,hits,scan} }。
 * 后端还没上这条字段时返回 state=""、hits=[]，UI 据此显示「未提供风险扫描」而不是假装 clear。
 */
function riskOf(raw: unknown): PlanRisk {
  const r = raw && typeof raw === "object" ? rec(raw) : {};
  const scan = r.scan && typeof r.scan === "object" ? rec(r.scan) : {};
  return {
    state: typeof r.state === "string" ? r.state : "",
    hits: arr<unknown>(r.hits).map((h) => {
      const o = rec(h);
      return { path: String(o.path ?? ""), type: String(o.type ?? ""), reason: String(o.reason ?? "") };
    }),
    scan: {
      scope: typeof scan.scope === "string" ? scan.scope : null,
      truncated: scan.truncated === true,
      files: numOrNull(scan.files),
      dirs: numOrNull(scan.dirs),
    },
  };
}
/**
 * 校验覆盖度归一化。后端有**两种形状**：
 * - 嵌套（旧）：{ verification: { scope, checked, expected, found, missing } }（类似 cov 对象）
 * - 扁平（现网）：{ verificationScope, checked, expected, found, missing }（summary_json / detail_json）
 * 没给的计数保持 null（未知，展示成「未提供」）；显式 0 保留。
 */
function verificationOf(raw: unknown): VerificationStats | null {
  if (!raw || typeof raw !== "object") return null;
  const outer = rec(raw);
  const nested = outer.verification && typeof outer.verification === "object" ? rec(outer.verification) : null;
  const v = nested ?? outer;
  const scopeRaw = v.scope ?? v.verificationScope;
  const scope = typeof scopeRaw === "string" ? scopeRaw : "";
  const checked = numOrNull(v.checked ?? v.checked_count);
  const expected = numOrNull(v.expected ?? v.expected_count);
  const found = numOrNull(v.found);
  const missing = numOrNull(v.missing);
  if (!scope && checked === null && expected === null && found === null && missing === null) return null;
  return { scope: scope || "unknown", checked, expected, found, missing };
}

/** 控制台消息归一化：null = 未提供；[] = 明确 0 条（不要把缺字段当 0）。 */
function consoleErrorsOf(raw: unknown): string[] | null {
  const x = jsonOf(raw);
  if (!Array.isArray(x)) return null;
  return x
    .map((e) => (typeof e === "string" ? e : e && typeof e === "object" ? String(rec(e).message ?? JSON.stringify(e)) : String(e)))
    .filter((s) => s.length > 0);
}

/** run 的单元计数（summary_json 扁平形状）；缺字段为 null。 */
function runCountsOf(raw: unknown): RunCounts {
  const o = rec(jsonOf(raw));
  return {
    total: numOrNull(o.total),
    verified: numOrNull(o.verified),
    partialSuccess: numOrNull(o.partial_success ?? o.partialSuccess),
    failed: numOrNull(o.failed),
    unknown: numOrNull(o.unknown),
    cancelled: numOrNull(o.cancelled),
  };
}

/**
 * 计划视图里的「最近一次执行」。只绑定同一 plan：latestRun.id 必须与 plan 的 run_id 一致，
 * 否则返回 null（保守未知）—— 不拿别的 plan 的 run 或过期 run 充数。
 */
function latestRunOf(outer: Record<string, unknown>, runId: number | null): PlanLatestRun | null {
  const lrRaw = outer.latestRun;
  if (!lrRaw || typeof lrRaw !== "object") return null;
  const lr = rec(lrRaw);
  const id = numOr(lr.id ?? lr.runId, 0);
  if (id <= 0) return null;
  if (runId !== null && runId !== id) return null;
  const summary = jsonOf(lr.summary);
  return {
    id,
    status: String(lr.status ?? lr.state ?? ""),
    startedAt: strField(lr, "startedAt", "started_at"),
    finishedAt: strField(lr, "finishedAt", "finished_at"),
    verification: verificationOf(lr.verification) ?? verificationOf(summary),
    consoleErrors: consoleErrorsOf(lr.console_errors ?? lr.consoleErrors),
    counts: runCountsOf(summary),
  };
}

/** precheck 可能以 precheck_json 字符串落库（repo 里就是 TEXT）。 */
function jsonOf(x: unknown): unknown {
  if (typeof x !== "string") return x;
  try { return JSON.parse(x) as unknown; } catch { return null; }
}
/**
 * 计划视图归一化。后端返回 PlanView = { plan, items, precheck }（items 是 import_plan_items）。
 * 所以 units 要从**外层** items 取，precheck 从外层 precheck 取（plan 行里只有 precheck_json）。
 */
function planOf(raw: unknown): ImportPlan {
  const outer = rec(raw);
  const p = outer.plan && typeof outer.plan === "object" ? rec(outer.plan) : outer;
  const unitsSrc = outer.items ?? outer.units ?? p.units ?? p.items ?? p.plan_items;
  const precheckSrc = outer.precheck ?? p.precheck ?? p.precheck_json;
  const rename = rec(rec(jsonOf(precheckSrc)).folderRenamePreview);
  const projectDiffs: NonNullable<ImportPlan["projectDiffs"]> = [];
  for (const value of arr<unknown>(rec(jsonOf(precheckSrc)).projectDiffs)) {
    const diff = rec(value);
    const unitId = String(diff.unitId ?? "");
    if (!/^\d+$/.test(unitId)) continue;
    if (diff.state === "unavailable") {
      projectDiffs.push({ unitId, state: "unavailable", reason: String(diff.reason ?? tHelper("api.projectDiffUnavailable")) });
    } else if (diff.state === "checked") {
      const examples = arr<unknown>(diff.examples).flatMap((value) => {
        const entry = rec(value);
        const kind = entry.kind;
        if ((kind !== "new" && kind !== "existing" && kind !== "moved" && kind !== "occupied" && kind !== "parent_file")
          || typeof entry.path !== "string") return [];
        return [{ kind, path: entry.path, currentPath: typeof entry.currentPath === "string" ? entry.currentPath : undefined } as const];
      });
      projectDiffs.push({ unitId, state: "checked", added: numOr(diff.added, 0), existing: numOr(diff.existing, 0),
        conflicts: numOr(diff.conflicts, 0), examples });
    }
  }
  // run_id / latestRun.id 任一即可接上轮询；latestRun 的绑定校验在 latestRunOf 里做。
  const runId = numField(p, "runId", "run_id")
    ?? numField(outer, "runId", "run_id")
    ?? (outer.latestRun && typeof outer.latestRun === "object" ? numField(rec(outer.latestRun), "id", "id") : null)
    ?? (outer.run && typeof outer.run === "object" ? numField(rec(outer.run), "id", "id") : null);
  const latestRun = latestRunOf(outer, runId);
  return {
    id: numOr(p.id ?? p.planId, 0),
    itemId: numField(p, "itemId", "item_id"),
    itemTitle: strField(outer, "itemTitle", "item_title"),
    state: String(p.state ?? p.status ?? ""),
    avatarId: numField(p, "avatarId", "avatar_id"),
    avatarName: strField(p, "avatarName", "avatar_name"),
    projectPath: strField(p, "projectPath", "project_path"),
    projectName: strField(p, "projectName", "project_name"),
    rootFolderName: strField(rec(jsonOf(precheckSrc)), "rootFolderName", "rootFolderName") ?? undefined,
    ...(projectDiffs.length ? { projectDiffs } : {}),
    ...((rename.status === "ready" || rename.status === "skipped") && typeof rename.message === "string"
      ? { folderRenamePreview: {
        status: rename.status, message: rename.message,
        from: typeof rename.from === "string" ? rename.from : undefined,
        to: typeof rename.to === "string" ? rename.to : undefined,
      } } : {}),
    precheck: precheckOf(jsonOf(precheckSrc)),
    units: arr<unknown>(unitsSrc).map(planUnitOf),
    mixedWarning: strField(p, "mixedWarning", "mixed_warning"),
    risk: riskOf(
      (p.risk ?? outer.risk ?? (outer.risks && { ...rec(outer.risks), state: outer.risk_state ?? p.risk_state ?? rec(outer.risks).state }))
      ?? { state: p.risk_state ?? outer.risk_state, hits: p.risk_hits ?? outer.risk_hits, scan: p.risk_scan ?? outer.risk_scan },
    ),
    verification: verificationOf(outer.verification ?? p.verification) ?? latestRun?.verification ?? null,
    // run 是在 import job 里建出来的：后端若在 plan 视图里暴露 run_id / latestRun.id 就能自动接上轮询
    runId,
    latestRun,
    jobId: numField(p, "jobId", "job_id") ?? numField(outer, "jobId", "job_id"),
    createdAt: strField(p, "createdAt", "created_at"),
    error: errOf(outer.lastError ?? p.error ?? outer.error),
  };
}
function runUnitOf(raw: unknown, idx: number): ImportRunUnit {
  const o = rec(raw);
  const detail = rec(jsonOf(o.detail_json));
  const rename = rec(detail.folderRename);
  const itemId = numOr(o.itemId ?? o.item_id, 0);
  return {
    unitId: String(o.unitId ?? o.unit_id ?? o.key ?? "") || [itemId, idx].join(":"),
    itemId,
    title: String(o.title ?? o.name ?? o.rel_path ?? ("item #" + itemId)),
    // 后端 import_run_items.status：importing / import_command_completed / verifying / verified / partial_success / failed
    state: String(o.state ?? o.status ?? "unknown"),
    error: errOf(o.error),
    startedAt: strField(o, "startedAt", "started_at"),
    finishedAt: strField(o, "finishedAt", "finished_at"),
    // detail_json：verified/partial_success 是扁平形状；unknown 分支是嵌套 verification
    verification: verificationOf(o.verification) ?? verificationOf(detail),
    consoleErrors: consoleErrorsOf(detail.consoleErrors ?? o.consoleErrors),
    ...(Array.isArray(detail.locations) ? { locations: detail.locations.filter((x): x is { guid: string; path: string } => {
      const location = rec(x);
      return typeof location.guid === "string" && typeof location.path === "string";
    }) } : {}),
    ...((rename.status === "renamed" || rename.status === "skipped" || rename.status === "unknown") && typeof rename.message === "string"
      ? { folderRename: {
        status: rename.status, message: rename.message,
        from: typeof rename.from === "string" ? rename.from : undefined,
        to: typeof rename.to === "string" ? rename.to : undefined,
      } } : {}),
  };
}
function runOf(raw: unknown): ImportRun {
  const outer = rec(raw);
  const o = outer.run && typeof outer.run === "object" ? rec(outer.run) : outer;
  return {
    id: numOr(o.id ?? o.runId, 0),
    planId: numOr(o.planId ?? o.plan_id, 0),
    retryFolderName: typeof outer.retryFolderName === "string" ? outer.retryFolderName : undefined,
    state: String(o.state ?? o.status ?? ""),
    // getRunView 返回**外层** { run, items }；o 是 run 行，没有 units，不能只看 o
    units: arr<unknown>(o.units ?? o.items ?? o.run_items ?? outer.items ?? outer.units).map(runUnitOf),
    error: errOf(o.error),
    startedAt: strField(o, "startedAt", "started_at"),
    finishedAt: strField(o, "finishedAt", "finished_at"),
    // summary_json 是扁平形状（verificationScope/checked/expected）；run 行还有 verification_scope 列兜底
    verification: verificationOf(o.verification) ?? verificationOf(jsonOf(o.summary_json)) ?? verificationOf(o),
    counts: runCountsOf(o.summary_json),
    consoleErrors: consoleErrorsOf(o.console_errors ?? o.consoleErrors)
      ?? consoleErrorsOf(rec(jsonOf(o.summary_json)).consoleErrors),
  };
}

/**
 * GET /api/workbench/avatars?itemId= —— 按 Avatar 聚合的单元证据计数。
 * 后端返回**裸数组** [{ avatar:{id,name}, counts:{confirmed,probable,unknown,mixed} }]。
 */
export async function workbenchAvatars(itemId?: number): Promise<WorkbenchAvatar[]> {
  const raw = await request<unknown>("GET", "/workbench/avatars" + queryString({ itemId }));
  return pickArray<unknown>(raw, "avatars").map(workbenchAvatarOf);
}
/**
 * GET /api/workbench/units —— 资源单元视图。
 */
export async function workbenchItems(q: WorkbenchItemQuery = {}): Promise<WorkbenchItemsResponse> {
  const raw = await request<unknown>("GET", "/workbench/units" + queryString({
    itemId: q.itemId, avatarId: q.avatarId, policy: q.policy || undefined, level: q.level || undefined,
    itemStatus: q.itemStatus || undefined, limit: q.limit ?? 500, q: q.q || undefined, offset: q.offset,
  }));
  const items = pickArray<unknown>(raw, "items").map(workbenchItemOf);
  return { items, total: items.length };
}
/**
 * POST /api/import-plans —— 生成导入计划（只读预检，不动 Unity）。
 * 后端**只认** `{ unitIds, projectPath, includeSuggested }`，且一次计划只能属于同一个 item（跨 item 报 400）。
 * 返回 **201 PlanView** `{plan, items, precheck}`；这里归一化成 ImportPlan[]（通常 1 个）。
 */
export async function createImportPlans(body: {
  projectPath: string;
  unitIds: string[];
  outfit?: { loadoutId: number; expectedVersion: number };
  /** 通过验证后改名的新素材目录。 */
  rootFolderName?: string;
  /** 是否把伴生单元作为 suggested 一起放进计划（会以未勾选状态出现） */
  includeSuggested?: boolean;
  previewProjectDiff?: boolean;
  recoverySource?: ReproductionRecoverySource;
}): Promise<{ plans: ImportPlan[]; errors: { itemId: number | null; message: string }[] }> {
  const raw = await request<unknown>("POST", "/import-plans", {
    unitIds: body.unitIds.map((n) => Number(n)).filter((n) => Number.isFinite(n) && n > 0),
    projectPath: body.projectPath,
    includeSuggested: body.includeSuggested === true,
    ...(body.previewProjectDiff ? { previewProjectDiff: true } : {}),
    ...(body.rootFolderName === undefined ? {} : { rootFolderName: body.rootFolderName }),
    ...(body.outfit ? { outfit: body.outfit } : {}),
    ...(body.recoverySource ? { recoverySource: body.recoverySource } : {}),
  }, { timeoutMs: body.previewProjectDiff || body.recoverySource ? 90000 : body.rootFolderName ? 60000 : 30000 });
  const r = rec(raw);
  // 三种返回都吃：{plan,items,precheck} / {plans:[...]} / 裸数组
  const list = Array.isArray(r.plans) ? arr<unknown>(r.plans) : Array.isArray(raw) ? arr<unknown>(raw) : [raw];
  const plans = list.map(planOf);
  return {
    plans: plans.filter((p) => p.id > 0),
    errors: plans.filter((p) => p.id <= 0).map((p) => ({
      itemId: p.itemId, message: p.error?.message ?? tHelper("api.noImportCheckResult"),
    })),
  };
}

export async function locateImportRunAsset(runId: number, guid: string): Promise<{ path: string }> {
  return request<{ path: string }>("POST", "/import-runs/" + runId + "/locate", { guid });
}
export type ImportLocationStatus = { guid: string; state: "unchanged" | "moved"; path: string } | { guid: string; state: "missing" };
export async function checkImportRunLocations(runId: number, unitId: string): Promise<{ locations: ImportLocationStatus[] }> {
  return request("POST", "/import-runs/" + runId + "/location-status", { unitId });
}
export async function retryImportRunFolderRename(runId: number): Promise<ImportRun> {
  const result = await request<unknown>("POST", "/import-runs/" + runId + "/retry-folder-rename", {}, { timeoutMs: 60000 });
  return runOf(result);
}
export async function listImportPlans(itemId?: number): Promise<ImportPlan[]> {
  const raw = await request<unknown>("GET", "/import-plans" + queryString({ itemId, limit: 40 }));
  return pickArray<unknown>(raw, "plans").map(planOf);
}
/** GET /api/import-plans/:id —— 计划状态 + precheck + 每单元。 */
export async function getImportPlan(id: number): Promise<ImportPlan> {
  return planOf(await request<unknown>("GET", "/import-plans/" + id));
}
/**
 * POST /api/import-plans/:id/confirm —— **只做人工确认**（suggested → pending、user_confirmed=1、状态回 ready）。
 * 它不执行导入；执行是下一个 execute。返回 PlanView。
 */
export async function confirmImportPlan(id: number, riskAck: boolean): Promise<{ plan: ImportPlan }> {
  const raw = await request<unknown>("POST", "/import-plans/" + id + "/confirm", { riskAck });
  return { plan: planOf(raw) };
}
/**
 * POST /api/import-plans/:id/execute —— Job 化执行：**202 {jobId, planId}**，不返回 run。
 * 拿到 jobId 后轮询 GET /import-plans/:id 与（plan 暴露 run_id 后）GET /import-runs/:id。
 */
export async function executeImportPlan(id: number): Promise<ImportExecuteAck> {
  const raw = await request<unknown>("POST", "/import-plans/" + id + "/execute", {});
  const r = rec(raw);
  return {
    jobId: numField(r, "jobId", "job_id"),
    planId: numField(r, "planId", "plan_id") ?? id,
    runId: numField(r, "runId", "run_id"),
  };
}

/**
 * POST /api/workbench/scan-all —— 批量结构分析（默认只补缺单元），返回 **202 {jobId, state}**。
 * 完成后重新读取素材列表与 Avatar 筛选项。
 */
export async function scanAllWorkbench(onlyMissing = true): Promise<{ jobId: number; state: string }> {
  const raw = await request<unknown>("POST", "/workbench/scan-all", { onlyMissing }, { timeoutMs: 30000 });
  const r = rec(raw);
  return { jobId: numOr(r.jobId ?? r.job_id, 0), state: String(r.state ?? "") };
}
export function analyzeWorkbenchItem(itemId: number, refresh = false): Promise<{ jobId: number }> {
  return request("POST", "/workbench/scan", { itemId, refresh });
}
/** GET /api/import-runs/:id —— 执行进度（每单元 state 原样透传）。 */
export async function getImportRun(id: number): Promise<ImportRun> {
  return runOf(await request<unknown>("GET", "/import-runs/" + id));
}
/**
 * GET /api/import-runs —— 只读执行历史列表（服务器分页；limit 默认 20、上限 100）。
 * 后端没给 total 时保持 null（未知），不拿本页条数冒充总数。
 */
export async function listImportRuns(q: { limit?: number; offset?: number } = {}): Promise<ImportRunPage> {
  const raw = await request<unknown>("GET", "/import-runs" + queryString({ limit: q.limit, offset: q.offset }));
  const r = rec(raw);
  return {
    runs: pickArray<unknown>(raw, "runs").map(runOf),
    total: numOrNull(r.total),
    limit: numOr(r.limit, q.limit ?? 20),
    offset: numOr(r.offset, q.offset ?? 0),
  };
}

export function downloadImportRunReport(id: number): void {
  window.location.assign(API_BASE + "/import-runs/" + id + "/report");
}

// ---------------- staging（unity-staging 缓存，设置面板） ----------------
/** GET /api/staging —— 落地缓存用量（字节 / 文件数 / 目录数）。 */
export async function stagingUsage(): Promise<StagingUsage> {
  const raw = await request<unknown>("GET", "/staging");
  const r = rec(raw);
  const u = r.usage && typeof r.usage === "object" ? rec(r.usage) : r;
  return { bytes: numOr(u.bytes, 0), files: numOr(u.files, 0), dirs: numOrNull(u.dirs) };
}
/**
 * POST /api/staging/cleanup —— dryRun=true 只预览；false 真删（olderThanDays 天以前的）。
 * 只动 <dataDir>/unity-staging，不碰素材；失败条目数由 failed 返回。
 */
export async function stagingCleanup(olderThanDays: number, dryRun: boolean): Promise<StagingCleanupResult> {
  const raw = await request<unknown>("POST", "/staging/cleanup", {
    dryRun, olderThanDays: Math.max(0, Math.floor(olderThanDays)),
  }, { timeoutMs: 60000 });
  const r = rec(raw);
  const s = r.result && typeof r.result === "object" ? rec(r.result) : r;
  return {
    dryRun: dryRun && s.dryRun !== false,
    olderThanDays: numOr(s.olderThanDays, olderThanDays),
    files: numOr(s.files ?? s.removedFiles, 0),
    bytes: numOr(s.bytes ?? s.removedBytes, 0),
    failed: numOr(s.failed, 0),
  };
}

// ---------------- media cache（托管缩略图缓存维护） ----------------
export async function mediaCacheUsage(): Promise<import("./types").MediaCacheUsage> { return request("GET", "/media-cache"); }
export async function mediaCachePreview(): Promise<import("./types").MediaCachePreview> { return request("POST", "/media-cache/preview", {}); }
export async function mediaCacheCleanup(token: string): Promise<import("./types").MediaCacheCleanupResult> { return request("POST", "/media-cache/cleanup", { token, confirm: true }); }
export interface MediaCompactResult { scanned: number; compressed: number; emptyDirsRemoved: number; bytesBefore: number; bytesAfter: number; bytesSaved: number }
export async function compactMediaLibrary(): Promise<MediaCompactResult> { return request("POST", "/media/compact", {}, { timeoutMs: 300000 }); }

// ---------- 搭配清单（avatar-loadouts spec §6.1；P3-T4 增量，复用既有 request/ApiError/AbortSignal 约定） ----------
// 只加本模块已准端点；不改旧调用行为、不建第二套传输层。
// 注意：Loadout.version 在 list/detail 上可选（spec §5.1），真正 PATCH 必须传详情里的数值 version，
// 这里不做 undefined/0 兜底 —— 由调用方（面板）从详情取，缺就拒绝提交。

export interface LoadoutPatchBody {
  name?: string;
  note?: string | null;
  sort?: number;
  coverImageId?: number | null;
  avatarVersion?: string | null;
  expectedVersion: number;
}

export interface LoadoutItemPatchBody {
  state?: LoadoutState;
  note?: string | null;
  position?: number;
  packageUnitId?: number | null;
  confirmAvatarVersion?: boolean;
  expectedVersion: number;
}

export function listAvatarLoadouts(avatarId: number): Promise<{ loadouts: Loadout[] }> {
  return request("GET", "/avatars/" + avatarId + "/loadouts");
}

export function createLoadout(avatarId: number, body: { name: string; note?: string | null; avatarVersion?: string | null }): Promise<{ loadout: Loadout }> {
  return request("POST", "/avatars/" + avatarId + "/loadouts", body);
}
export function cloneLoadout(id: number, body: { name: string; note?: string | null }): Promise<{ loadout: Loadout; copied: number }> {
  return request("POST", "/loadouts/" + id + "/clone", body);
}

/** 详情：includeTrashedItems 只指「item 当前在回收站」，墓碑行永不返回（spec §6.2）。 */
export function getLoadout(
  id: number,
  q: { state?: LoadoutState; limit?: number; offset?: number; includeTrashedItems?: boolean } = {},
): Promise<LoadoutDetail> {
  return request("GET", "/loadouts/" + id + queryString({
    state: q.state,
    limit: q.limit,
    offset: q.offset,
    includeTrashedItems: q.includeTrashedItems === undefined ? undefined : q.includeTrashedItems ? 1 : 0,
  }));
}

export function patchLoadout(id: number, body: LoadoutPatchBody): Promise<{ loadout: Loadout }> {
  return request("PATCH", "/loadouts/" + id, body);
}

export function getLoadoutCheck(id: number, projectPath?: string, signal?: AbortSignal): Promise<LoadoutCheck> {
  return request("GET", "/loadouts/" + id + "/check" + queryString({ projectPath }), undefined, { signal, timeoutMs: 30000 });
}

export function collectLoadout(id: number, body: { expectedVersion: number; projectPath?: string }): Promise<LoadoutCheck> {
  return request("POST", "/loadouts/" + id + "/collect", body, { timeoutMs: 45000 });
}

export function deleteLoadout(id: number): Promise<{ deleted: boolean }> {
  return request("DELETE", "/loadouts/" + id);
}

export function addLoadoutItems(
  id: number,
  body: { itemIds: number[]; state?: LoadoutState; note?: string | null },
): Promise<{ added: number; revived: number; existing: number; items: LoadoutItem[] }> {
  return request("POST", "/loadouts/" + id + "/items", body);
}

export function patchLoadoutItem(id: number, itemId: number, body: LoadoutItemPatchBody): Promise<{ item: LoadoutItem }> {
  return request("PATCH", "/loadouts/" + id + "/items/" + itemId, body);
}

export function removeLoadoutItem(id: number, itemId: number): Promise<{ removed: 0 | 1 }> {
  return request("DELETE", "/loadouts/" + id + "/items/" + itemId);
}

// ---------- 条目设为模型本体（SALT 首次确认；契约 salt-approval-and-contract.md） ----------
// 新建与复用是两个互斥请求体：复用只带 existingAvatarId，绝不混传 name/aliases，也不用 force。

export interface RegisterAvatarNewBody {
  name: string;
  aliases?: string[];
  owned: boolean;
}

export interface RegisterAvatarReuseBody {
  existingAvatarId: number;
  owned: boolean;
}

export interface RegisterAvatarResult {
  avatarId: number;
  created: boolean;
}

export function registerAvatar(
  itemId: number,
  body: RegisterAvatarNewBody | RegisterAvatarReuseBody,
): Promise<RegisterAvatarResult> {
  return request("POST", "/items/" + itemId + "/register-avatar", body);
}

export interface AvatarConflict {
  code: "AVATAR_NAME_CONFLICT" | "AVATAR_ALIAS_CONFLICT";
  avatarId: number;
  avatarName: string;
}

/**
 * 409 冲突识别：只认 details.code 为两种 AVATAR_*_CONFLICT 且带合法 avatarId/avatarName 的响应。
 * 其它错误（400/404/500/普通 409）返回 null —— 调用方据此决定「提示复用」还是「普通报错」。
 */
// ---------- Unity 一键安装（spec 2026-11-05-unity-mcp-install-design §7-§10） ----------
// 请求体由 unity-install-view 的 builder 统一构造，避免 UI/传输两处漂移。
// 超时：preview/apply/probe 30000（要读工程/探测 Editor），status 10000（只读磁盘）。

export function unityInstallLatest(refresh = false): Promise<UnityMcpLatestRelease> {
  return request("GET", "/unity/install/latest" + (refresh ? "?refresh=1" : ""), undefined, { timeoutMs: 12000 });
}

export function unityInstallPreview(projectPath: string, targetVersion?: string): Promise<UnityInstallPreview> {
  return request("POST", "/unity/install/preview", installPreviewRequest(projectPath, targetVersion), { timeoutMs: 30000 });
}

export function unityInstallApply(previewId: string, confirmReplace = false): Promise<UnityInstallApplyResult> {
  return request("POST", "/unity/install/apply", installApplyBody(previewId, confirmReplace), { timeoutMs: 30000 });
}

export function unityInstallOperation(operationId: string): Promise<UnityInstallOperation> {
  return request("GET", "/unity/install/operations/" + operationId);
}

export function unityInstallRollback(operationId: string): Promise<UnityInstallOperation> {
  // 路径身份来自 installRollbackRequest；wire body 按 spec §10 固定 {confirm:true}。
  const target = installRollbackRequest(operationId);
  return request("POST", "/unity/install/operations/" + target.operationId + "/rollback", { confirm: true }, { timeoutMs: 30000 });
}

export function unityInstallCancelPreview(previewId: string): Promise<{ cancelled: boolean }> {
  const target = installCancelRequest(previewId);
  return request("POST", "/unity/install/previews/" + target.previewId + "/cancel");
}

export function unityInstallStatus(projectPath: string, targetVersion?: string): Promise<UnityInstallStatus> {
  return request("GET", "/unity/install/status" + queryString(installStatusRequest(projectPath, targetVersion)), undefined, { timeoutMs: 10000 });
}

export function unityInstallProbe(input: { previewId?: string; operationId?: string }): Promise<UnityInstallProbe> {
  return request("POST", "/unity/install/probe", installProbeRequest(input), { timeoutMs: 30000 });
}

export function avatarConflictOf(e: unknown): AvatarConflict | null {
  if (!(e instanceof ApiError) || e.status !== 409) return null;
  const d = e.details as { code?: unknown; avatarId?: unknown; avatarName?: unknown } | undefined;
  if (!d || typeof d !== "object") return null;
  const code = d.code;
  if (code !== "AVATAR_NAME_CONFLICT" && code !== "AVATAR_ALIAS_CONFLICT") return null;
  const avatarId = Number(d.avatarId);
  if (!Number.isInteger(avatarId) || avatarId <= 0) return null;
  if (typeof d.avatarName !== "string" || d.avatarName === "") return null;
  return { code, avatarId, avatarName: d.avatarName };
}

export function reorderLoadoutItems(id: number, itemIds: number[]): Promise<{ items: LoadoutItem[] }> {
  return request("POST", "/loadouts/" + id + "/items/reorder", { itemIds });
}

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

// ---------- BOOTH 更正（frozen-interface-B1.md；只新更正模式，不动旧 link-booth/PATCH） ----------
// DTO 按冻结接口自定义在本文件（不改 types.ts）；错误 details 由既有 request 原样透传。

export interface BoothCorrectionBinding {
  sourceSite: SourceSite | null;
  sourceItemId: string | null;
  sourceUrl: string | null;
  canonicalUrl: string | null;
  sourceGone: boolean;
}

export interface BoothCorrectionTarget {
  itemId: string;
  url: string;
  canonicalUrl: string;
  title: string;
  shop: { name: string; subdomain: string } | null;
  priceText: string | null;
  priceYen: number | null;
  publishedAt: string | null;
  isAdult: boolean;
  category: { name: string; parent: string | null } | null;
  tags: string[];
  imageCount: number;
  fileCount: number;
}

export interface BoothCorrectionPreview {
  itemId: number;
  current: BoothCorrectionBinding;
  target: BoothCorrectionTarget;
  willChange: string[];
  willPreserve: string[];
  conflict: null | { itemId: number; title: string };
}

export interface BoothCorrectionConfirmBody {
  url: string;
  expectedSourceSite: SourceSite | null;
  expectedSourceItemId: string | null;
  expectedSourceUrl: string | null;
  expectedTargetItemId: string;
  confirm: true;
}

export interface BoothCorrectionConfirmResult {
  changed: boolean;
  itemId: number;
  previousBinding: BoothCorrectionBinding;
  currentBinding: BoothCorrectionBinding;
  item: ItemDetailWeb;
}

export function boothCorrectionPreview(itemId: number, url: string): Promise<BoothCorrectionPreview> {
  return request("POST", "/items/" + itemId + "/booth-correction/preview", { url }, { timeoutMs: 30000 });
}

export function boothCorrectionConfirm(itemId: number, body: BoothCorrectionConfirmBody): Promise<BoothCorrectionConfirmResult> {
  return request("POST", "/items/" + itemId + "/booth-correction/confirm", body, { timeoutMs: 30000 });
}

// ---------------- 改模模式 Tier-1 Unity MCP 快捷接口 ----------------

export interface UnitySelectedFolderResult {
  ok: boolean;
  projectPath: string;
  folder: string;
  hasSelection: boolean;
}

export interface UnitySendFilesResult {
  ok: boolean;
  targetFolder: string;
  count: number;
  assetPaths: string[];
}

export interface UnityExtractedLoadoutItem {
  itemId: number;
  title: string;
  boothUrl: string | null;
  coverImageId: number | null;
  evidence: string;
  matchedCount: number;
  matchedPaths: string[];
}

export interface UnityAvatarLoadoutExtractResult {
  ok: boolean;
  avatarRootName: string;
  projectPath: string;
  scannedAssetsCount: number;
  matchedItems: UnityExtractedLoadoutItem[];
}

export function getUnitySelectedFolder(signal?: AbortSignal): Promise<UnitySelectedFolderResult> {
  return request("GET", "/unity/selected-folder", undefined, { signal, timeoutMs: 10000 });
}

export function sendFilesToUnity(body: {
  assetId: number;
  entries?: string[];
  nested?: string | null;
  targetFolder?: string;
  overwrite?: boolean;
}): Promise<UnitySendFilesResult> {
  return request("POST", "/unity/send-files", body, { timeoutMs: 30000 });
}

export function pingUnityAsset(body: { itemId?: number; assetPath?: string }): Promise<{ ok: boolean; pingedPath: string }> {
  return request("POST", "/unity/ping", body, { timeoutMs: 10000 });
}

export function extractUnityAvatarLoadout(): Promise<UnityAvatarLoadoutExtractResult> {
  return request("POST", "/unity/avatar-loadout-extract", {}, { timeoutMs: 25000 });
}

export function instantiateUnityPrefab(
  prefabPath: string,
  parentToSelected = true,
): Promise<{ ok: boolean; prefabPath: string; instanceName: string; parentName: string | null }> {
  return request("POST", "/unity/instantiate-prefab", { prefabPath, parentToSelected }, { timeoutMs: 15000 });
}

// ---------------- 改模模式 AI Agent 接口 ----------------

export interface AgentThreadsResponse {
  projectKey: string;
  projectName: string;
  threads: AgentThread[];
  configReady: boolean;
  provider?: string;
  model: string;
  allowUnityWrite: boolean;
}

export interface AgentTestConnectionResponse {
  ok: boolean;
  provider: string;
  model: string;
  endpoint: string;
  latencyMs: number;
  reply: string;
}

export function testAgentConnection(opts: {
  provider?: string;
  apiBase?: string;
  apiKey?: string;
  model?: string;
}): Promise<AgentTestConnectionResponse> {
  return request<AgentTestConnectionResponse>("POST", "/agent/test-connection", opts, { timeoutMs: 30000 });
}

export function listAgentThreads(projectPath?: string, projectName?: string): Promise<AgentThreadsResponse> {
  return request<AgentThreadsResponse>(
    "GET",
    "/agent/threads" + queryString({ projectPath: projectPath || undefined, projectName: projectName || undefined }),
  );
}

export function createAgentThread(body: { projectPath?: string; projectName?: string; title?: string }): Promise<{ thread: AgentThread }> {
  return request("POST", "/agent/threads", body);
}

export function renameAgentThread(id: number, title: string): Promise<{ thread: AgentThread }> {
  return request("PATCH", "/agent/threads/" + id, { title });
}

export function deleteAgentThread(id: number): Promise<{ ok: boolean }> {
  return request("DELETE", "/agent/threads/" + id);
}

export function getAgentMessages(threadId: number): Promise<{ thread: AgentThread; messages: AgentMessage[] }> {
  return request("GET", "/agent/threads/" + threadId + "/messages");
}

export function listAgentSkills(): Promise<{ skills: AgentSkill[] }> {
  return request("GET", "/agent/skills");
}

export function saveAgentSkill(body: {
  id: string;
  name: string;
  category?: string;
  summary?: string;
  triggers?: string[];
  content: string;
}): Promise<{ skill: AgentSkill }> {
  return request("POST", "/agent/skills", body);
}

export function deleteAgentSkill(id: string): Promise<{ ok: boolean }> {
  return request("DELETE", "/agent/skills/" + encodeURIComponent(id));
}

export function getAgentQuota(opts?: { threadId?: number | null; refreshBalance?: boolean }): Promise<AgentQuotaResponse> {
  return request(
    "GET",
    "/agent/quota" + queryString({
      threadId: opts?.threadId ?? undefined,
      refreshBalance: opts?.refreshBalance ? 1 : undefined,
    }),
  );
}

export function compactAgentThread(
  threadId: number,
  opts?: { compactAll?: boolean },
): Promise<{ ok: boolean; thread: AgentThread; compactedCount: number; summary: string; estimatedTokensAfter: number }> {
  return request("POST", "/agent/threads/" + threadId + "/compact", opts ?? {}, { timeoutMs: 90000 });
}

export interface AgentStreamStep {
  id: string;
  kind: "llm" | "tool";
  name?: string;
  label: string;
  status: "running" | "done" | "error";
  summary?: string;
  args?: unknown;
  durationMs?: number;
  preview?: string;
  screenshotUrl?: string;
}

export interface AgentStreamHandlers {
  onStart?: (data: { thread: AgentThread; userMessage: AgentMessage }) => void;
  onTitle?: (data: { thread: AgentThread }) => void;
  onThinking?: (delta: string) => void;
  onContent?: (delta: string) => void;
  onStep?: (step: AgentStreamStep) => void;
  onUsage?: (usage: AgentTokenUsage) => void;
  onDone?: (data: { thread: AgentThread; assistantMessage: AgentMessage }) => void;
  onError?: (message: string) => void;
}

function dispatchSseFrame(frame: string, handlers: AgentStreamHandlers): void {
  const lines = frame.split("\n");
  let eventName = "message";
  const dataLines: string[] = [];
  for (const rawLine of lines) {
    if (!rawLine || rawLine.startsWith(":")) continue;
    if (rawLine.startsWith("event:")) {
      eventName = rawLine.slice(6).trim();
    } else if (rawLine.startsWith("data:")) {
      dataLines.push(rawLine.slice(5).trimStart());
    }
  }
  if (!dataLines.length) return;
  const rawData = dataLines.join("\n");
  let payload: unknown;
  try {
    payload = JSON.parse(rawData);
  } catch {
    return;
  }
  const obj = rec(payload);
  switch (eventName) {
    case "start":
      if (obj.thread && obj.userMessage) {
        handlers.onStart?.({
          thread: obj.thread as AgentThread,
          userMessage: obj.userMessage as AgentMessage,
        });
      }
      break;
    case "title":
      if (obj.thread) {
        handlers.onTitle?.({
          thread: obj.thread as AgentThread,
        });
      }
      break;
    case "thinking":
      if (typeof obj.delta === "string") handlers.onThinking?.(obj.delta);
      break;
    case "content":
      if (typeof obj.delta === "string") handlers.onContent?.(obj.delta);
      break;
    case "step":
      if (typeof obj.id === "string" && typeof obj.label === "string") {
        handlers.onStep?.(obj as unknown as AgentStreamStep);
      }
      break;
    case "usage":
      handlers.onUsage?.(obj as unknown as AgentTokenUsage);
      break;
    case "done":
      if (obj.thread && obj.assistantMessage) {
        handlers.onDone?.({
          thread: obj.thread as AgentThread,
          assistantMessage: obj.assistantMessage as AgentMessage,
        });
      }
      break;
    case "error":
      handlers.onError?.(typeof obj.message === "string" ? obj.message : tHelper("api.streamError"));
      break;
    default:
      break;
  }
}

export async function streamAgentChat(
  threadId: number,
  body: {
    message?: string;
    regenerate?: boolean;
    locale?: string;
    context?: { selectedItemId?: number | null; avatarName?: string | null; projectPath?: string | null };
    skillIds?: string[];
    attachments?: AgentAttachment[];
  },
  handlers: AgentStreamHandlers,
  signal?: AbortSignal,
): Promise<void> {
  const path = "/agent/threads/" + threadId + "/chat/stream";
  const res = await fetch(API_BASE + path, {
    method: "POST",
    headers: {
      "content-type": "application/json",
      accept: "text/event-stream",
    },
    body: JSON.stringify(body),
    signal,
  });
  if (!res.ok) {
    throw await readHttpError(res, "POST " + path + " → HTTP " + res.status);
  }
  if (!res.body) {
    throw new ApiError("UPSTREAM_ERROR", tHelper("api.noReadableStream"), 502);
  }

  const reader = res.body.getReader();
  const decoder = new TextDecoder("utf-8");
  let buffer = "";
  try {
    for (;;) {
      const { value, done } = await reader.read();
      if (done) break;
      buffer += decoder.decode(value, { stream: true });
      buffer = buffer.replace(/\r\n/g, "\n");
      let sepIdx = buffer.indexOf("\n\n");
      while (sepIdx >= 0) {
        const frame = buffer.slice(0, sepIdx);
        buffer = buffer.slice(sepIdx + 2);
        if (frame.trim()) dispatchSseFrame(frame, handlers);
        sepIdx = buffer.indexOf("\n\n");
      }
    }
    buffer += decoder.decode();
    buffer = buffer.replace(/\r\n/g, "\n");
    if (buffer.trim()) {
      for (const frame of buffer.split("\n\n")) {
        if (frame.trim()) dispatchSseFrame(frame, handlers);
      }
    }
  } finally {
    try { reader.releaseLock(); } catch { /* ignore */ }
  }
}

export function sendAgentChat(
  threadId: number,
  body: {
    message: string;
    context?: { selectedItemId?: number | null; avatarName?: string | null; projectPath?: string | null };
  },
): Promise<{ ok: boolean; thread: AgentThread; userMessage: AgentMessage; assistantMessage: AgentMessage }> {
  return request("POST", "/agent/threads/" + threadId + "/chat", body, { timeoutMs: 120000 });
}
