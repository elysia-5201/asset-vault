import type {
  CurrentImportLocation, ProjectInventoryFiles, ProjectInventoryItem, ProjectInventoryProject,
  UnitySelectionSourcesResult,
} from "@core/contracts";
import type { LoadoutCheck } from "@core/loadout-outfit";
import type { ReproductionRecoverySource } from "@core/project-reproduction";
import { tHelper } from "../i18n/modules/helpers";
import type {
  ImportExecuteAck, ImportPlan, ImportPlanUnit, ImportPrecheck, ImportRun, ImportRunPage, ImportRunUnit,
  ItemUsageResponse, Loadout, LoadoutDetail, LoadoutItem, LoadoutState,
  PlanLatestRun, PlanRisk, ProjectUsageResponse, RunCounts, ScanUsageResponse,
  StagingCleanupResult, StagingUsage,
  UnityInstallApplyResult, UnityInstallOperation, UnityInstallPreview, UnityInstallProbe, UnityInstallStatus,
  UnityMcpLatestRelease, VerificationStats,
  WorkbenchAvatar, WorkbenchAvatarCounts, WorkbenchItem, WorkbenchItemQuery, WorkbenchItemsResponse,
} from "../types";
import {
  installApplyBody, installCancelRequest, installPreviewRequest, installProbeRequest,
  installRollbackRequest, installStatusRequest,
} from "../unity-install-view";
import { API_BASE, arr, numOr, numOrNull, pickArray, queryString, rec, request } from "./http";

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

export function reorderLoadoutItems(id: number, itemIds: number[]): Promise<{ items: LoadoutItem[] }> {
  return request("POST", "/loadouts/" + id + "/items/reorder", { itemIds });
}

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

export function pingUnityAsset(body: { itemId?: number; assetPath?: string; sceneObjectPath?: string }): Promise<{ ok: boolean; pingedPath: string }> {
  return request("POST", "/unity/ping", body, { timeoutMs: 10000 });
}

export interface UnityRestoreSceneBackupResult {
  ok: boolean;
  restoredName: string;
  backupName: string;
  deactivatedPrevious: boolean;
  scenePath: string;
}

export function restoreUnitySceneBackup(body: {
  backupName: string;
  originalName?: string;
  projectPath?: string;
}): Promise<UnityRestoreSceneBackupResult> {
  return request("POST", "/unity/restore-scene-backup", body, { timeoutMs: 32000 });
}

export interface UnityUndoGroupResult {
  ok: boolean;
  revertedToGroup: number;
  targetGroup: number;
  previousGroup: number;
}

export function undoUnityGroup(body: {
  group: number;
  projectPath: string;
}): Promise<UnityUndoGroupResult> {
  return request("POST", "/unity/undo-group", body, { timeoutMs: 32000 });
}

export interface UnitySceneBackupItem {
  backupName: string;
  originalName: string;
  timestamp: string;
  childCount: number;
}

export interface UnitySceneBackupsResult {
  ok: boolean;
  sceneName: string;
  scenePath: string;
  backups: UnitySceneBackupItem[];
}

export interface UnityDeleteSceneBackupsResult {
  ok: boolean;
  deleted: string[];
  notFound: string[];
}

export function listUnitySceneBackups(projectPath: string): Promise<UnitySceneBackupsResult> {
  const qs = new URLSearchParams({ projectPath }).toString();
  return request("GET", `/unity/scene-backups?${qs}`, undefined, { timeoutMs: 22000 });
}

export function deleteUnitySceneBackups(body: {
  projectPath: string;
  backupNames: string[];
}): Promise<UnityDeleteSceneBackupsResult> {
  return request("POST", "/unity/delete-scene-backups", body, { timeoutMs: 32000 });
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
