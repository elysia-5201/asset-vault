import type { LibraryRootRow } from "@core/contracts";
import { tHelper } from "../i18n/modules/helpers";
import type { RootsResponse, SettingsResponse, UnityWritePolicy, UpdateCheckResponse, WatchEntry } from "../types";
import { apiMode, describeError, pickArray, queryString, rec, request } from "./http";

// ---------------- 检查更新 ----------------
/**
 * 检查应用更新（GET /api/update-check?force=1）。
 * 契约：**永远 200**，失败也是 {ok:false,error,current,checkedAt}；这里再做一层形状归一化。
 * 内置 mock 模式下后端不可达 → 直接返回 ok:false 的降级对象（不抛，按钮只 toast 一行）。
 */
export async function checkAppUpdate(force = false): Promise<UpdateCheckResponse> {
  const nowIso = (): string => new Date().toISOString();
  if (apiMode() === "mock") {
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
  unityMcpAutoLaunch: boolean;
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
  agentUnityWritePolicy: UnityWritePolicy;
  agentAutoSnapshot: boolean;
  aiAutoClassifyOnImport: boolean;
  aiAutoFindBoothOnImport: boolean;
  agentCustomInstructions: string;
}>) {
  return request<Partial<SettingsResponse>>("PUT", "/settings", patch, { timeoutMs: 30000 });
}
export async function listWatches(): Promise<{ watches: WatchEntry[]; activeCount?: number; activePaths?: string[] }> {
  return request<{ watches: WatchEntry[]; activeCount?: number; activePaths?: string[] }>("GET", "/watch");
}
export async function addWatch(path: string) { return request<{ watches: WatchEntry[] }>("POST", "/watch", { path }); }
export async function removeWatch(path: string) { return request<{ watches: WatchEntry[] }>("DELETE", "/watch?path=" + encodeURIComponent(path)); }

export interface UnityMcpEditorPrefsStatus {
  detected: boolean;
  store: string;
  autoStartOnLoad: boolean | null;
  useHttpTransport: boolean | null;
  httpServerLaunchConfirmed: boolean | null;
  httpUrl: string | null;
  mcpEndpoint: string | null;
}

export interface UnityMcpServerStatus {
  running: boolean;
  managed: boolean;
  pid: number | null;
  targetUrl: string | null;
  uvxPath: string | null;
  startedAt: string | null;
  lastError: string | null;
  autoLaunch: boolean;
  unityEditorAutoStartSynced?: boolean;
  unityEditorPrefs?: UnityMcpEditorPrefsStatus;
  ready?: boolean;
  stopped?: boolean;
}

export async function getUnityMcpServerStatus(): Promise<UnityMcpServerStatus> {
  return request<UnityMcpServerStatus>("GET", "/unity/mcp-server/status");
}

export async function startUnityMcpServer(): Promise<UnityMcpServerStatus> {
  return request<UnityMcpServerStatus>("POST", "/unity/mcp-server/start", {});
}

export async function stopUnityMcpServer(): Promise<UnityMcpServerStatus> {
  return request<UnityMcpServerStatus>("POST", "/unity/mcp-server/stop", {});
}
