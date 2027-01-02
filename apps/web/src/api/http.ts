/**
 * 统一 HTTP 层 —— 所有 fetch 只从这里发出（组件不得直接 fetch）。
 * 服务不可达时自动回退内置 mock（形状严格同 docs/api.md）。
 * 注意：/jobs 相关端点在 docs/api.md 未固定响应包裹形状，服务端实测返回裸 JobRow / {events}，
 *       故此处对所有列表/包裹响应做宽容归一化（裸数组、{key:[]}、{job} 三种都吃）。
 */
import type { AppErrorCode, LibraryRootRow } from "@core/contracts";
import { LIMIT_BYTES } from "@core/limits";
import { getActiveLocale } from "../i18n";
import { tHelper } from "../i18n/modules/helpers";
import { mockHandle, mockMediaUrl, MockHttpError } from "../mock";
import { formatBytes } from "../util";
import type { HealthResponse, JobIdResponse, ViewMode } from "../types";

export const API_BASE = "/api";

export class ApiError extends Error {
  constructor(
    public code: AppErrorCode,
    message: string,
    public status: number,
    public details?: { code?: string; applicable?: number; skipped?: number; conflicts?: unknown[] },
  ) {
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

export function queryString(params: Record<string, unknown>): string {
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
export function arr<T>(x: unknown): T[] { return Array.isArray(x) ? (x as T[]) : []; }
export function pickArray<T>(raw: unknown, key: string): T[] {
  if (Array.isArray(raw)) return raw as T[];
  if (raw && typeof raw === "object") {
    const v = (raw as Record<string, unknown>)[key];
    if (Array.isArray(v)) return v as T[];
  }
  return [];
}
export function rec(x: unknown): Record<string, unknown> {
  return x && typeof x === "object" ? (x as Record<string, unknown>) : {};
}
export function numOr(x: unknown, dflt: number): number {
  const n = Number(x);
  return Number.isFinite(n) ? n : dflt;
}

export function timeoutSignal(ms: number): { signal: AbortSignal; cancel: () => void } {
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

export async function readHttpError(res: Response, message: string, code: AppErrorCode = "INVALID_INPUT"): Promise<ApiError> {
  let details: ApiError["details"];
  try {
    const body = rec(await res.json());
    const error = rec(body.error);
    if (typeof error.code === "string") code = error.code as AppErrorCode;
    if (typeof error.message === "string") message = error.message;
    if (error.details && typeof error.details === "object") details = error.details as ApiError["details"];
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
  ["拆分归属撤销必须整体执行", "Ownership split undo must be applied atomically and cannot skip conflicts.", "分割の取り消しは一括実行が必要で、競合スキップには対応していません。"],
  ["这条记录当前不可重做", "This record cannot be redone right now.", "この履歴は現在やり直しできません。"],
  ["这条撤销记录已不可用", "This undo record is no longer available.", "この取り消し履歴はすでに利用できません。"],
  ["记录已有更新，未执行重做", "Records have changed since then; redo was not applied.", "記録が更新されているためやり直しを実行しませんでした。"],
  ["记录已有更新，未执行撤销", "Records have changed since then; undo was not applied.", "記録が更新されているため取り消しを実行しませんでした。"],
  ["选中的文件与未选中文件存在版本关联", "Selected files have version links with unselected files; split the whole group or unlink first.", "選択ファイルと未選択ファイルの間にバージョン関連があります。まとめて分割するか関連を解除してください。"],
  ["关联条目已删除或已移入回收站", "A related item was deleted or moved to trash; cannot apply split undo/redo.", "関連アイテムが削除またはゴミ箱へ移動されているため、分割履歴を操作できません。"],
  ["分类预览选项包含重复的条目", "Category review choices contain duplicate items.", "カテゴリプレビューの選択肢に重複するアイテムが含まれています。"],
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

export function numOrNull(x: unknown): number | null { return x === null || x === undefined ? null : numOr(x, 0); }

export function jobIdResponse(raw: unknown): JobIdResponse {
  const r = rec(raw);
  const out: JobIdResponse = { jobId: numOr(r.jobId, 0) };
  if (r.itemId !== undefined && r.itemId !== null) out.itemId = numOr(r.itemId, 0);
  return out;
}
