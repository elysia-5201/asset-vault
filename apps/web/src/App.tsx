import { safeExternalUrl } from "./shared/safe-url";
import { lazy, Suspense, useCallback, useEffect, useMemo, useRef, useState, type KeyboardEvent as ReactKeyboardEvent } from "react";
import type { AvatarMatch, CategoryNode, JobRow, LibraryRootRow, TagRow } from "@core/contracts";
import {
  ApiError, acceptCategorySuggestion, apiMode, categoryApiMessage, checkAppUpdate, describeError, getCategories, getCategoryCounts, getHealth,
  getItem, getSettings, listAvatars, listItems, listJobs, listProjects, listRoots, listTags, listUndoOperations, locateItemInUnity, mediaUrl,
  onModeChange, patchItem, recordImport, redoOperation, registerProject, retryConnect, setItemCategory, undoOperation, unityStatus, updateSettings, jobAction as apiJobAction,
  type ProjectRow,
} from "./api";
import type { AvatarCard, CategoryCounts, CategoryStats, HealthResponse, ItemCardWeb, ItemsResponse, UpdateCheckResponse, ViewMode } from "./types";
import { formatBytes, formatDate, parseAtQuery, resolveAvatarNames } from "./util";
import { AvatarRail } from "./components/AvatarRail";
import { SearchBar } from "./components/SearchBar";
import { SearchTools, type SearchToolPanel } from "./components/SearchTools";
import { VirtualSearchResults } from "./components/VirtualSearchResults";
import { EMPTY_FILTERS, activeFilterCount, clearFilters, pushEscLayer, dropEscLayer, isTopEscLayer, type FilterState } from "./ui-state";
import { ItemCardView } from "./components/ItemCardView";
import { isOwnershipGalleryJob, JobsPanel } from "./components/JobsPanel";
import { ImportPanel } from "./components/ImportPanel";
import { GlobalDrop } from "./global-drop";
import type { ExternalBatch } from "./file-intake";
import type { WorkbenchFocus } from "./workbench-focus";
import type { LoadoutWorkbenchScope } from "./loadout-workbench";
import { CategoryBatchBar } from "./components/CategoryBatchBar";
import { ToolHub, type ToolHubTab } from "./components/ToolHub";
import type { LightboxSlide } from "./components/ImageLightbox";
import { Spinner, ToastHost, useDebounced, type Toast, type ToastAction } from "./components/ui";
import { useDialogKeyboard } from "./use-dialog-keyboard";
import { useUnityLiveStatus } from "./use-unity-live-status";
import { subscribeTauriTrayAction } from "./desktop-bridge";
import { normalizeTranslateTargetPref, useI18n } from "./i18n";
import { tCore, useCoreT } from "./i18n/modules/categories_core";

const IMPORTED_KEY = "av.importedItems";
const ItemDetail = lazy(() => import("./components/ItemDetail").then((module) => ({ default: module.ItemDetail })));
const AvatarWorkbench = lazy(() => import("./components/AvatarWorkbench").then((module) => ({ default: module.AvatarWorkbench })));
const SettingsPanel = lazy(() => import("./components/SettingsPanel").then((module) => ({ default: module.SettingsPanel })));
const ShortcutsModal = lazy(() => import("./components/ShortcutsModal").then((module) => ({ default: module.ShortcutsModal })));
const SafeCleanupPanel = lazy(() => import("./components/SafeCleanupPanel").then((module) => ({ default: module.SafeCleanupPanel })));
const CategoryManager = lazy(() => import("./components/CategoryManager").then((module) => ({ default: module.CategoryManager })));
const ScanPreviewPanel = lazy(() => import("./components/ScanPreviewPanel").then((module) => ({ default: module.ScanPreviewPanel })));
const DuplicatesPanel = lazy(() => import("./components/DuplicatesPanel").then((module) => ({ default: module.DuplicatesPanel })));
const CleanupPanel = lazy(() => import("./components/CleanupPanel").then((module) => ({ default: module.CleanupPanel })));
const LoadoutPanel = lazy(() => import("./components/LoadoutPanel").then((module) => ({ default: module.LoadoutPanel })));
const LibraryHealthPanel = lazy(() => import("./components/LibraryHealthPanel").then((module) => ({ default: module.LibraryHealthPanel })));
const LibraryMigrationPanel = lazy(() => import("./components/LibraryMigrationPanel").then((module) => ({ default: module.LibraryMigrationPanel })));
const BoothUpdateCenter = lazy(() => import("./components/BoothUpdateCenter").then((module) => ({ default: module.BoothUpdateCenter })));
const UndoHistoryPanel = lazy(() => import("./components/UndoHistoryPanel").then((module) => ({ default: module.UndoHistoryPanel })));
const SearchIndexPanel = lazy(() => import("./components/SearchIndexPanel").then((module) => ({ default: module.SearchIndexPanel })));
const ImageLightbox = lazy(() => import("./components/ImageLightbox").then((module) => ({ default: module.ImageLightbox })));
const ModdingWorkspace = lazy(() => import("./components/ModdingWorkspace").then((module) => ({ default: module.ModdingWorkspace })));
import type { ModdingRightTab, ModdingToolsSubTab } from "./components/ModdingWorkspace";
const HOME_SEARCH_KEY = "av.homeSearch";
const THEME_KEY = "av.theme";
const LITE_UI_KEY = "av.liteUi";
type ThemeMode = "dark" | "light" | "system";
type ResolvedTheme = "dark" | "light";
type HomeSearch = { text: string; filters: FilterState; selectedAvatarIds: number[]; avatarMatch: AvatarMatch; ownedOnly: boolean };
type MaintenanceTab = "health" | "cleanup" | "safe-cleanup" | "duplicates" | "booth-updates" | "search-index" | "undo" | "migration";

function readThemeMode(): ThemeMode {
  try {
    const v = localStorage.getItem(THEME_KEY);
    return v === "light" || v === "system" ? v : "dark";
  } catch { return "dark"; }
}

function readLiteUi(): boolean {
  try { return localStorage.getItem(LITE_UI_KEY) === "1"; } catch { return false; }
}

function getSystemTheme(): ResolvedTheme {
  if (typeof window === "undefined" || typeof window.matchMedia !== "function") return "dark";
  return window.matchMedia("(prefers-color-scheme: light)").matches ? "light" : "dark";
}

function applyThemeAttr(mode: ThemeMode, systemTheme: ResolvedTheme): void {
  if (typeof document !== "undefined") {
    document.documentElement.dataset.theme = mode === "system" ? systemTheme : mode;
  }
}

function applyLiteAttr(enabled: boolean): void {
  if (typeof document !== "undefined") {
    document.documentElement.dataset.lite = enabled ? "1" : "0";
  }
}

if (typeof document !== "undefined") {
  applyThemeAttr(readThemeMode(), getSystemTheme());
  applyLiteAttr(readLiteUi());
}

function readHomeSearch(): HomeSearch | null {
  try {
    const value = JSON.parse(localStorage.getItem(HOME_SEARCH_KEY) ?? "null") as Partial<HomeSearch> | null;
    if (!value || typeof value.text !== "string" || !value.filters || !Array.isArray(value.selectedAvatarIds)) return null;
    return { text: value.text, filters: { ...EMPTY_FILTERS, ...value.filters },
      selectedAvatarIds: value.selectedAvatarIds.filter((id): id is number => Number.isInteger(id) && id > 0),
      avatarMatch: value.avatarMatch === "all" ? "all" : "any", ownedOnly: value.ownedOnly === true };
  } catch { return null; }
}

export default function App() {
  useDialogKeyboard();
  const { t, setLocalePreference, setTranslateTargetPref } = useI18n();
  const tc2 = useCoreT();
  const [themeMode, setThemeMode] = useState<ThemeMode>(readThemeMode);
  const [systemTheme, setSystemTheme] = useState<ResolvedTheme>(getSystemTheme);
  const [liteUi, setLiteUi] = useState<boolean>(readLiteUi);
  const resolvedTheme: ResolvedTheme = themeMode === "system" ? systemTheme : themeMode;
  useEffect(() => {
    if (typeof window === "undefined" || typeof window.matchMedia !== "function") return;
    const mq = window.matchMedia("(prefers-color-scheme: light)");
    const onChange = (ev: MediaQueryListEvent) => setSystemTheme(ev.matches ? "light" : "dark");
    setSystemTheme(mq.matches ? "light" : "dark");
    if (typeof mq.addEventListener === "function") {
      mq.addEventListener("change", onChange);
      return () => mq.removeEventListener("change", onChange);
    }
    mq.addListener(onChange);
    return () => mq.removeListener(onChange);
  }, []);
  useEffect(() => {
    applyThemeAttr(themeMode, systemTheme);
    try { localStorage.setItem(THEME_KEY, themeMode); } catch { /* 忽略 */ }
  }, [themeMode, systemTheme]);
  useEffect(() => {
    applyLiteAttr(liteUi);
    try { localStorage.setItem(LITE_UI_KEY, liteUi ? "1" : "0"); } catch { /* 忽略 */ }
  }, [liteUi]);
  const [savedHome, setSavedHome] = useState<HomeSearch | null>(readHomeSearch);
  const [mode, setMode] = useState<ViewMode>(apiMode());
  const unity = useUnityLiveStatus(mode === "live");
  const currentEditor = unity.status?.ok ? unity.status.editor : undefined;
  const unityPhase = currentEditor?.isCompiling ? tc2("app.unityCompiling") : currentEditor?.isPlaying ? tc2("app.unityPlaying") : "";
  const [toasts, setToasts] = useState<Toast[]>([]);
  const [undoVersion, setUndoVersion] = useState(0);
  const undoStepBusyRef = useRef(false);
  const redoStackRef = useRef<number[]>([]);
  const knownMaxUndoIdRef = useRef(0);
  const toastSeq = useRef(1);
  const toastTimers = useRef<Map<number, ReturnType<typeof setTimeout>>>(new Map());
  useEffect(() => () => {
    for (const timer of toastTimers.current.values()) clearTimeout(timer);
    toastTimers.current.clear();
  }, []);
  const dismissToast = useCallback((id: number) => {
    const timer = toastTimers.current.get(id);
    if (timer !== undefined) {
      clearTimeout(timer);
      toastTimers.current.delete(id);
    }
    setToasts((t) => t.filter((x) => x.id !== id));
  }, []);
  const toast = useCallback((kind: "ok" | "bad" | "info", text: string, action?: ToastAction) => {
    const id = toastSeq.current++;
    const ttl = kind === "bad" ? 9000 : action ? 8000 : 4500;
    const countdownMs = action ? ttl : undefined;
    setToasts((t) => {
      const evicted = t.length >= 5 ? t.slice(0, t.length - 4) : [];
      for (const old of evicted) {
        const oldTimer = toastTimers.current.get(old.id);
        if (oldTimer !== undefined) {
          clearTimeout(oldTimer);
          toastTimers.current.delete(old.id);
        }
      }
      return [...t.slice(-4), { id, kind, text, action, countdownMs }];
    });
    const timer = setTimeout(() => {
      toastTimers.current.delete(id);
      setToasts((t) => t.filter((x) => x.id !== id));
    }, ttl);
    toastTimers.current.set(id, timer);
  }, []);

  // 全局拖入/粘贴批次（N2）：带单调 id 的队列。ImportPanel 按 id 消费，App 按 id CAS 移除，
  // 因此同 tick 的 A+B 不会互相覆盖，清空回调也不会抹掉更晚的新批次。
  const [externalBatches, setExternalBatches] = useState<ExternalBatch[]>([]);
  const batchSeq = useRef(0);
  const [avatars, setAvatars] = useState<AvatarCard[]>([]);
  const [avatarsLoading, setAvatarsLoading] = useState(true);
  const [items, setItems] = useState<ItemCardWeb[]>([]);
  const [total, setTotal] = useState(0);
  const [itemsLoading, setItemsLoading] = useState(true);
  const [itemsErr, setItemsErr] = useState("");
  const [tags, setTags] = useState<TagRow[]>([]);
  const [roots, setRoots] = useState<LibraryRootRow[]>([]);
  const [projects, setProjects] = useState<ProjectRow[]>([]);
  const [jobs, setJobs] = useState<JobRow[]>([]);
  const [jobsLoading, setJobsLoading] = useState(false);
  const [jobsAuto, setJobsAuto] = useState(true);
  const [health, setHealth] = useState<HealthResponse | null>(null);

  const [text, setText] = useState(() => savedHome?.text ?? "");
  const debounced = useDebounced(text, 180);
  const [searchListView, setSearchListView] = useState(false);
  const [searchToolPanel, setSearchToolPanel] = useState<SearchToolPanel>(null);
  const [searchInfo, setSearchInfo] = useState<ItemsResponse["search"]>();
  const [selectedAvatarIds, setSelectedAvatarIds] = useState<number[]>(() => savedHome?.selectedAvatarIds ?? []);
  const [avatarMatch, setAvatarMatch] = useState<AvatarMatch>(() => savedHome?.avatarMatch ?? "any");
  const [ownedOnly, setOwnedOnly] = useState(() => savedHome?.ownedOnly ?? false);
  const [includeUniversal, setIncludeUniversal] = useState<boolean>(() => {
    try { return localStorage.getItem("av.includeUniversal") !== "0"; } catch { return true; }
  });
  const updateIncludeUniversal = useCallback((v: boolean) => {
    setIncludeUniversal(v);
    try { localStorage.setItem("av.includeUniversal", v ? "1" : "0"); } catch { /* ignore */ }
  }, []);
  const [universalOnly, setUniversalOnly] = useState(false);
  const updateUniversalOnly = useCallback((v: boolean) => {
    setUniversalOnly(v);
    if (v) setSelectedAvatarIds([]);
  }, []);
  const [filters, setFilters] = useState<FilterState>(() => savedHome?.filters ?? { ...EMPTY_FILTERS });
  /** 分类树 + 统计（供筛选区与管理页用）；catErr 非空时显式提示后端未提供分类接口 */
  const [categories, setCategories] = useState<CategoryNode[]>([]);
  const [catStats, setCatStats] = useState<CategoryStats | null>(null);
  const [catErr, setCatErr] = useState("");
  /** **当前筛选下**的分类计数（GET /api/categories/counts）；null = 端点不可用 → 退回树上的全局 itemCount */
  /** 分类管理浮层 */
  const [managerOpen, setManagerOpen] = useState(false);
  /** 批量分类：选择模式（独立复选框，不复用整卡点击） */
  const [selectMode, setSelectMode] = useState(false);
  const [batchSelection, setBatchSelection] = useState<{ scope: string; ids: number[] }>({ scope: "", ids: [] });
  const [selectedItemId, setSelectedItemId] = useState<number | null>(null);
  /** 统一工具中心（库维护中心 / Unity 工具箱）：同抽屉内 Tab 切换，避免 10+ 独立弹窗割裂。 */
  const [workspaceMode, setWorkspaceMode] = useState<"library" | "modding">("library");
  const [moddingInit, setModdingInit] = useState<{ tab?: ModdingRightTab; toolsSub?: ModdingToolsSubTab; itemId?: number | null; seq: number }>({ seq: 0 });
  const enterModdingMode = useCallback((tab?: ModdingRightTab, toolsSub?: ModdingToolsSubTab, itemId?: number | null) => {
    setMaintenanceTab(null);
    setWorkbenchOpen(false);
    setSideOpen(false);
    setModdingInit((prev) => ({ tab, toolsSub, itemId, seq: prev.seq + 1 }));
    setWorkspaceMode("modding");
  }, []);
  const [maintenanceTab, setMaintenanceTab] = useState<MaintenanceTab | null>(null);
  const closeMaintenanceHub = useCallback(() => setMaintenanceTab(null), []);

  useEffect(() => {
    const url = new URL(window.location.href);
    const raw = url.searchParams.get("openItem");
    if (!raw || !/^\d+$/.test(raw)) return;
    const id = Number(raw);
    if (!Number.isSafeInteger(id) || id <= 0) return;
    setSelectedItemId(id);
    url.searchParams.delete("openItem");
    window.history.replaceState(window.history.state, "", url.pathname + url.search + url.hash);
  }, []);
  const [importedIds, setImportedIds] = useState<number[]>([]);
  const [sideTab, setSideTab] = useState<"import" | "jobs">("import");
  /** 扫描变更中心（M1）：先预览、确认后再写库。 */
  const [previewPanel, setPreviewPanel] = useState(false);
  const [scanRootId, setScanRootId] = useState<number>();
  const openScanPanel = (rootId?: number) => { setScanRootId(rootId); setPreviewPanel(true); };
  /** Avatar 素材工作台：选 Avatar → 素材清单 → 导入计划 → 执行状态（task-39）。 */
  const [workbenchOpen, setWorkbenchOpen] = useState(false);
  /** 从条目详情打开时的选包上下文（null = 顶部按钮打开，不预选）。 */
  const [workbenchFocus, setWorkbenchFocus] = useState<WorkbenchFocus | null>(null);
  const [workbenchLoadout, setWorkbenchLoadout] = useState<LoadoutWorkbenchScope | null>(null);
  /** 设置面板：库根 / 收件箱监听 / 下载与集成。 */
  const [settingsPanel, setSettingsPanel] = useState(false);
  const [settingsFocus, setSettingsFocus] = useState<string | null>(null);
  const [agentConfigRev, setAgentConfigRev] = useState(0);
  const [cleanupRefreshKey, setCleanupRefreshKey] = useState(0);
  const closeItemDetail = () => {
    setSelectedItemId(null);
    if (maintenanceTab === "cleanup") {
      setCleanupRefreshKey((key) => key + 1);
    }
  };
  /** 搭配清单面板（avatar-loadouts §7.2：头像轨「搭配」入口，按选中模型打开）。 */
  const [loadoutOpen, setLoadoutOpen] = useState(false);
  const [loadoutAvatarId, setLoadoutAvatarId] = useState<number | null>(null);
  const [cardLightbox, setCardLightbox] = useState<{ title: string; slides: LightboxSlide[]; loadingMore: boolean } | null>(null);
  const cardLightboxSeq = useRef(0);
  /** 右侧导入/作业侧栏：默认收起，按需打开；打开/关闭不丢筛选与头像选择。 */
  const [sideOpen, setSideOpen] = useState(false);
  const sideToggleRef = useRef<HTMLButtonElement | null>(null);
  /** 顶条工具菜单使用 details，点菜单项后自动收起。 */
  const moreToolsRef = useRef<HTMLDetailsElement | null>(null);
  const [moreToolsOpen, setMoreToolsOpen] = useState(false);
  const closeMoreTools = useCallback(() => {
    setMoreToolsOpen(false);
    const menu = moreToolsRef.current;
    if (!menu) return;
    menu.open = false;
    menu.querySelector("summary")?.focus();
  }, []);
  const navigateTools = (event: ReactKeyboardEvent<HTMLDetailsElement>) => {
    if (!["ArrowDown", "ArrowUp", "Home", "End"].includes(event.key)) return;
    const buttons = Array.from(event.currentTarget.querySelectorAll<HTMLButtonElement>(".more-menu button:not(:disabled)"));
    if (!buttons.length) return;
    event.preventDefault();
    const current = buttons.indexOf(document.activeElement as HTMLButtonElement);
    const last = buttons.length - 1;
    const next = event.key === "Home" ? 0 : event.key === "End" ? last : event.key === "ArrowDown"
      ? (current + 1) % buttons.length : current <= 0 ? last : current - 1;
    if (!event.currentTarget.open) {
      event.currentTarget.open = true;
      setMoreToolsOpen(true);
    }
    buttons[next]?.focus();
  };
  /** 中栏顶条实测高度：侧栏从这里向下展开，不写死像素。 */
  const mainHeadRef = useRef<HTMLDivElement | null>(null);
  const [sideTop, setSideTop] = useState(47);
  /** 检查更新：正在请求 / 有更新时的面板数据（无更新只 toast，不弹面板）。 */
  const [updateBusy, setUpdateBusy] = useState(false);
  const [updateInstalling, setUpdateInstalling] = useState(false);
  const [updateInfo, setUpdateInfo] = useState<UpdateCheckResponse | null>(null);
  const [updateBadge, setUpdateBadge] = useState<UpdateCheckResponse | null>(null);
  const [shortcutsOpen, setShortcutsOpen] = useState(false);
  const autoUpdateCheckedRef = useRef(false);

  useEffect(() => {
    try {
      const raw = localStorage.getItem(IMPORTED_KEY);
      if (raw) {
        const parsed: unknown = JSON.parse(raw);
        if (Array.isArray(parsed)) setImportedIds(parsed.filter((id): id is number => typeof id === "number" && Number.isInteger(id) && id > 0));
      }
    } catch { /* 忽略 */ }
    return onModeChange((m) => { setMode(m); toast("info", m === "mock" ? tCore("app.mockSwitched") : tCore("app.reconnected")); });
  }, [toast]);

  const loadAvatars = useCallback(() => {
    setAvatarsLoading(true);
    listAvatars().then((r) => setAvatars(r.avatars)).catch((e) => toast("bad", describeError(e))).finally(() => setAvatarsLoading(false));
  }, [toast]);

  const loadJobs = useCallback(() => {
    setJobsLoading(true);
    listJobs(undefined, 50).then((r) => setJobs(r.jobs)).catch((e) => toast("bad", describeError(e))).finally(() => setJobsLoading(false));
  }, [toast]);

  const loadCategories = useCallback(() => {
    getCategories()
      .then((r) => { setCategories(r.categories); setCatStats(r.stats); setCatErr(""); })
      .catch((e) => { setCategories([]); setCatStats(null); setCatErr(categoryApiMessage(e, tCore("catEdit.loadTree"))); });
  }, []);

  const loadProjects = useCallback(async () => {
    const { projects } = await listProjects();
    setProjects(projects);
  }, []);

  const registerCurrentProject = useCallback(async () => {
    const status = await unityStatus();
    const path = status.ok ? status.editor?.projectPath?.trim() : "";
    if (!path) throw new Error(tCore("app.unityProjectRequired"));
    const id = await registerProject(path, status.editor?.projectName?.trim() || undefined);
    await loadProjects();
    return id;
  }, [loadProjects]);

  const loadMeta = useCallback(() => {
    getHealth().then(setHealth).catch(() => setHealth(null));
    listTags().then((r) => setTags(r.tags)).catch(() => setTags([]));
    listRoots().then((r) => setRoots(r.roots)).catch(() => setRoots([]));
    void loadProjects().catch(() => setProjects([]));
  }, [loadProjects]);

  useEffect(() => { loadAvatars(); loadMeta(); loadJobs(); loadCategories(); }, [mode, loadAvatars, loadMeta, loadJobs, loadCategories]);

  // 启动时读取后端设置，同步轻量省内存模式、主题模式，并按 autoCheckUpdate 执行一次静默更新检查。
  const syncAppSettings = useCallback((isBoot = false) => {
    if (mode !== "live") return;
    getSettings()
      .then((s) => {
        if (typeof s.liteUi === "boolean") {
          setLiteUi(s.liteUi);
          applyLiteAttr(s.liteUi);
          try { localStorage.setItem(LITE_UI_KEY, s.liteUi ? "1" : "0"); } catch { /* 忽略 */ }
        }
        if (s.themeMode === "dark" || s.themeMode === "light" || s.themeMode === "system") {
          setThemeMode(s.themeMode);
          try { localStorage.setItem(THEME_KEY, s.themeMode); } catch { /* 忽略 */ }
        }
        if (s.uiLocale === "system" || s.uiLocale === "zh-CN" || s.uiLocale === "en-US" || s.uiLocale === "ja-JP") {
          setLocalePreference(s.uiLocale);
        }
        if (s.translateTargetLang) {
          setTranslateTargetPref(normalizeTranslateTargetPref(s.translateTargetLang));
        }
        if (isBoot && s.autoCheckUpdate && !autoUpdateCheckedRef.current) {
          autoUpdateCheckedRef.current = true;
          checkAppUpdate(false)
            .then((r) => {
              if (r.ok && r.hasUpdate) {
                setUpdateBadge(r);
                toast("info", tCore("app.newVersionToast", { latest: r.latest, current: r.current }), {
                  label: tCore("app.view"),
                  onClick: () => setUpdateInfo(r),
                });
              }
            })
            .catch(() => { /* 静默 */ });
        }
      })
      .catch(() => { /* 旧后端或离线时保留本地缓存 */ });
  }, [mode, toast, setLocalePreference]);

  useEffect(() => {
    syncAppSettings(true);
  }, [syncAppSettings]);

  const doCheckUpdate = useCallback(() => {
    if (updateBusy) return;
    setUpdateBusy(true);
    checkAppUpdate(true)
      .then((r) => {
        if (!r.ok) { toast("bad", tCore("app.updateCheckFail", { err: r.error ?? tCore("app.unknownReason") })); return; }
        if (r.hasUpdate) { setUpdateBadge(r); setUpdateInfo(r); return; }
        setUpdateBadge(null);
        toast("ok", tCore("app.upToDate", { ver: r.current }));
      })
      .catch((e) => toast("bad", tCore("app.updateCheckFail", { err: describeError(e) })))
      .finally(() => setUpdateBusy(false));
  }, [updateBusy, toast]);

  const doInstallUpdate = useCallback(() => {
    const fn = window.assetVaultDesktop?.installAppUpdate;
    const dlUrl = updateInfo?.downloadUrl;
    if (!fn || !dlUrl || updateInstalling) return;
    setUpdateInstalling(true);
    fn(dlUrl, updateInfo?.assetName ?? null, updateInfo?.sha256Url ?? null)
      .then(() => {
        toast("ok", tCore("app.updateRestarting"));
      })
      .catch((e) => {
        toast("bad", tCore("app.updateInstallFail", { err: describeError(e) }));
        setUpdateInstalling(false);
      });
  }, [updateInfo, updateInstalling, toast]);

  // Global keyboard shortcut for Keyboard Shortcuts Cheat-Sheet (? or Ctrl+/)
  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      if ((e.ctrlKey || e.metaKey) && e.key === "/") {
        e.preventDefault();
        setShortcutsOpen((v) => !v);
        return;
      }
      if (e.key === "?" && !e.ctrlKey && !e.metaKey && !e.altKey) {
        const target = e.target as HTMLElement | null;
        const tag = target?.tagName?.toLowerCase();
        if (tag === "input" || tag === "textarea" || tag === "select" || target?.isContentEditable) return;
        e.preventDefault();
        setShortcutsOpen((v) => !v);
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, []);

  // Tray quick actions (both live event and cold-start ?trayAction=... query param)
  useEffect(() => {
    const applyTrayAction = (action: "modding" | "scan") => {
      if (action === "modding") {
        enterModdingMode();
      } else if (action === "scan") {
        setWorkspaceMode("library");
        setScanRootId(undefined);
        setPreviewPanel(true);
      }
    };
    try {
      const url = new URL(window.location.href);
      const qAct = url.searchParams.get("trayAction");
      if (qAct === "modding" || qAct === "scan") {
        applyTrayAction(qAct);
        url.searchParams.delete("trayAction");
        window.history.replaceState(window.history.state, "", url.pathname + url.search + url.hash);
      }
    } catch { /* ignore */ }
    return subscribeTauriTrayAction(applyTrayAction);
  }, [enterModdingMode]);

  /** 卡片标签的颜色点：GET /api/tags 的 color 按名字索引（颜色不是身份，改名后自动跟随） */
  const tagColors = useMemo(() => {
    const m: Record<string, string> = {};
    for (const t of tags) if (t.color) m[t.name] = t.color;
    return m;
  }, [tags]);

  const parsed = useMemo(() => parseAtQuery(debounced), [debounced]);
  const resolved = useMemo(() => resolveAvatarNames(parsed.avatars, avatars), [parsed, avatars]);
  const effAvatarIds = useMemo(() => {
    const s = new Set(selectedAvatarIds);
    for (const id of resolved.ids) s.add(id);
    return [...s];
  }, [selectedAvatarIds, resolved.ids]);

  /**
   * 分类栏 → 查询参数：选一级 = 命中它（含其下所有子分类）；选二级 = 命中该子分类；
   * 系统分类「未分类」= uncategorized=1（cat_id 为空，与旧语义等价）。
   */
  const catQuery = useMemo(() => {
    const top = filters.catTop;
    if (!top || top === "uncategorized") {
      return { categoryIds: undefined as string[] | undefined, uncategorized: top === "uncategorized" };
    }
    return { categoryIds: [filters.catSub || top], uncategorized: false };
  }, [filters.catTop, filters.catSub]);

  /** 除分类以外的全部筛选（/api/items 与 /api/categories/counts 共用这一份口径）。 */
  const scopedAvatars = mode === "live" ? selectedAvatarIds : effAvatarIds;
  const searchText = mode === "live" ? debounced.trim() : parsed.q;
  const commonQuery = useMemo(() => ({
    q: searchText || undefined,
    avatar: scopedAvatars.length ? scopedAvatars : undefined,
    avatarMatch, ownedOnly,
    includeUniversal: scopedAvatars.length ? includeUniversal : undefined,
    universalOnly: universalOnly || undefined,
    site: filters.site, status: filters.status,
    container: filters.container,
    composition: filters.composition, component: filters.component,
    favoriteOnly: filters.favoriteOnly || undefined,
    imported: (filters.imported === "any" ? undefined : filters.imported === "yes" ? 1 : 0) as 1 | 0 | undefined,
  }), [searchText, scopedAvatars.join(","), avatarMatch, ownedOnly, includeUniversal, universalOnly, filters.site, filters.status, filters.container, filters.favoriteOnly, filters.imported, filters.composition, filters.component]);
  const searchScope = useMemo(() => ({
    ...commonQuery, categoryIds: catQuery.categoryIds, uncategorized: catQuery.uncategorized || undefined,
    pendingCategory: filters.pendingCategory || undefined,
  }), [commonQuery, catQuery, filters.pendingCategory]);
  const searchGlobally = useCallback(() => {
    setSelectedAvatarIds([]);
    setFilters((current) => clearFilters(current));
  }, []);

  const [loadedCounts, setLoadedCounts] = useState<{ query: typeof commonQuery; mode: typeof mode; counts: CategoryCounts } | null>(null);
  const catCounts = loadedCounts?.query === commonQuery && loadedCounts.mode === mode ? loadedCounts.counts : null;
  const queryScope = JSON.stringify([commonQuery, catQuery, filters.pendingCategory, filters.sort]);
  const searchScroller = useRef<HTMLDivElement>(null);
  useEffect(() => { if (searchScroller.current) searchScroller.current.scrollTop = 0; }, [queryScope]);
  const batchScope = JSON.stringify([text, queryScope]);
  const [itemsScope, setItemsScope] = useState("");
  useEffect(() => {
    if (batchSelection.scope === batchScope || !batchSelection.ids.length) return;
    setBatchSelection({ scope: batchScope, ids: [] });
    toast("info", tCore("app.selectionClearedOnFilter"));
  }, [batchSelection, batchScope, toast]);

  /**
   * 列表分页：首屏 120 条，之后按 offset 累加（无限滚动 + 「加载更多」按钮兜底）。
   * - token 防串台：筛选一变，旧请求的响应直接丢弃（否则慢请求会把新结果覆盖回去）；
   * - append 用 itemsRef 取当前长度，避免把 items 塞进依赖导致每次加载都重建回调；
   * - 按 id 去重：即便服务端排序抖动，也不会出现重复卡片。
   */
  const PAGE_SIZE = 120;
  const itemsRef = useRef<ItemCardWeb[]>([]);
  const loadToken = useRef(0);
  const itemsRequest = useRef<AbortController | null>(null);
  const [loadingMore, setLoadingMore] = useState(false);
  const refreshingToken = useRef(0);
  useEffect(() => { itemsRef.current = items; }, [items]);

  // Refresh the loaded window in place so focus and job completion do not
  // collapse a multi-page browse back to page one or flash the loading state.
  const refreshLoadedItems = useCallback(async () => {
    if (itemsLoading || (refreshingToken.current && refreshingToken.current === loadToken.current)) return;
    const token = ++loadToken.current;
    itemsRequest.current?.abort();
    const controller = new AbortController();
    itemsRequest.current = controller;
    refreshingToken.current = token;
    const loadedCount = Math.max(PAGE_SIZE, itemsRef.current.length);
    setLoadingMore(false);
    const query = {
      ...commonQuery,
      categoryIds: catQuery.categoryIds,
      uncategorized: catQuery.uncategorized || undefined,
      pendingCategory: filters.pendingCategory || undefined,
      sort: filters.sort,
    };
    try {
      const refreshed: ItemCardWeb[] = [];
      const seen = new Set<number>();
      let count = loadedCount;
      let total = 0;
      let offset = 0;
      while (offset < count) {
        const page = await listItems({ ...query, limit: Math.min(500, count - offset), offset }, controller.signal);
        if (token !== loadToken.current) return;
        total = page.total;
        if (offset === 0) setSearchInfo(page.search);
        count = Math.min(loadedCount, total);
        if (!page.items.length) break;
        offset += page.items.length;
        for (const item of page.items) if (!seen.has(item.id)) {
          seen.add(item.id);
          refreshed.push(item);
        }
      }
      setTotal(total);
      itemsRef.current = refreshed;
      setItems(refreshed);
      setItemsScope(queryScope);
      setItemsErr("");
    } catch {
      // Preserve the visible list during a transient background refresh failure.
    } finally {
      if (refreshingToken.current === token) refreshingToken.current = 0;
    }
  }, [commonQuery, catQuery, filters.pendingCategory, filters.sort, queryScope, itemsLoading]);

  const loadItems = useCallback((opts: { append?: boolean } = {}) => {
    const append = !!opts.append;
    const token = ++loadToken.current;
    itemsRequest.current?.abort();
    const controller = new AbortController();
    itemsRequest.current = controller;
    if (append) setLoadingMore(true); else setItemsLoading(true);
    setItemsErr("");
    listItems({
      ...commonQuery,
      // 组合筛选：分类 + 关键词 + 标签(ANY/ALL) + avatar(ANY/ALL) + 来源 + 状态 + 容器 + 已导入 + 收藏
      categoryIds: catQuery.categoryIds,
      uncategorized: catQuery.uncategorized || undefined,
      pendingCategory: filters.pendingCategory || undefined,
      sort: filters.sort, limit: PAGE_SIZE, offset: append ? itemsRef.current.length : 0,
    }, controller.signal)
      .then((r) => {
        if (token !== loadToken.current) return;      // 过期响应：筛选已变
        setItemsScope(queryScope);
        setTotal(r.total);
        setSearchInfo(r.search);
        setItems((prev) => {
          if (!append) { itemsRef.current = r.items; return r.items; }
          const seen = new Set(prev.map((x) => x.id));
          const next = [...prev, ...r.items.filter((x) => !seen.has(x.id))];
          itemsRef.current = next;
          return next;
        });
      })
      .catch((e) => { if (token === loadToken.current) setItemsErr(describeError(e)); })
      .finally(() => { if (token !== loadToken.current) return; setItemsLoading(false); setLoadingMore(false); });
  }, [commonQuery, catQuery, filters.pendingCategory, filters.sort, queryScope]);
  const loadMore = useCallback(() => loadItems({ append: true }), [loadItems]);
  useEffect(() => { loadItems(); return () => itemsRequest.current?.abort(); }, [loadItems]);

  /** 滚到底部自动续页（哨兵进入视口附近触发；不支持 IntersectionObserver 时只靠按钮）。 */
  const sentinelRef = useRef<HTMLDivElement | null>(null);
  useEffect(() => {
    const el = sentinelRef.current;
    if (!el || typeof IntersectionObserver === "undefined") return;
    if (items.length >= total) return;
    const io = new IntersectionObserver((entries) => {
      if (entries.some((e) => e.isIntersecting)) loadMore();
    }, { root: null, rootMargin: "500px 0px" });
    io.observe(el);
    return () => io.disconnect();
  }, [items.length, total, loadMore]);

  // 分类计数：随**其它**筛选变化（分类选择本身不参与，否则只会剩被选中的那个分类）。
  // 筛选切换时取消上一轮请求。当前计数未就绪时显示分类树上的全局计数。
  const countsRequest = useRef<AbortController | null>(null);
  const loadCounts = useCallback(() => {
    countsRequest.current?.abort();
    const controller = new AbortController();
    countsRequest.current = controller;
    getCategoryCounts(commonQuery, controller.signal)
      .then((counts) => { if (!controller.signal.aborted) setLoadedCounts({ query: commonQuery, mode, counts }); })
      .catch(() => { if (!controller.signal.aborted) setLoadedCounts(null); });
  }, [commonQuery, mode]);
  useEffect(() => {
    loadCounts();
    return () => countsRequest.current?.abort();
  }, [loadCounts]);
  const refreshLibrary = () => { loadItems(); loadJobs(); loadMeta(); loadAvatars(); loadCategories(); loadCounts(); };
  const refreshAfterScan = useCallback(() => { void refreshLoadedItems(); loadMeta(); loadCounts(); }, [refreshLoadedItems, loadMeta, loadCounts]);
  const refreshCategoryResults = useRef({ loadItems, loadCounts });
  useEffect(() => { refreshCategoryResults.current = { loadItems, loadCounts }; }, [loadItems, loadCounts]);

  const seenWatchJobs = useRef<Set<number> | null>(null);
  const jobsPollPending = useRef(false);
  const pollJobs = useCallback(() => {
    if (jobsPollPending.current) return;
    jobsPollPending.current = true;
    listJobs(undefined, 50).then(({ jobs: next }) => {
      const watchJobs = next.filter((j) => {
        if (j.kind !== "import_file") return false;
        try {
          const p = typeof j.payload === "string" ? JSON.parse(j.payload) : j.payload;
          return p && (p as { source?: string }).source === "watch";
        } catch {
          return false;
        }
      });
      if (seenWatchJobs.current === null) {
        seenWatchJobs.current = new Set(watchJobs.map((j) => j.id));
      } else {
        for (const wj of watchJobs) {
          if (!seenWatchJobs.current.has(wj.id)) {
            seenWatchJobs.current.add(wj.id);
            let name = `#${wj.id}`;
            try {
              const p = typeof wj.payload === "string" ? JSON.parse(wj.payload) : wj.payload;
              const rawPath = String((p as { path?: string })?.path ?? "");
              const base = rawPath.split(/[\\/]/).filter(Boolean).pop();
              if (base) name = base;
            } catch { /* ignore */ }
            toast("info", tCore("app.watchQueuedToast", { name }), {
              label: tCore("app.viewJobs"),
              onClick: () => { setSideOpen(true); setSideTab("jobs"); },
            });
          }
        }
      }
      setJobs((current) => JSON.stringify(current) === JSON.stringify(next) ? current : next);
    }).catch(() => { /* Preserve the current list during a transient polling failure. */ })
      .finally(() => { jobsPollPending.current = false; });
  }, [toast]);
  useEffect(() => {
    if (!jobsAuto) return;
    const t = setInterval(() => {
      if (document.visibilityState === "visible") pollJobs();
    }, 3000);
    return () => clearInterval(t);
  }, [jobsAuto, mode, pollJobs]);

  // 作业结束与窗口重新可见时同步已加载的卡片。
  const busyJobs = useMemo(() => jobs.filter((j) => !["done", "failed", "cancelled", "abandoned"].includes(j.state)).length, [jobs]);
  const refreshAfterOwnership = useCallback(() => {
    refreshAfterScan();
    pollJobs();
  }, [refreshAfterScan, pollJobs]);
  const completedGalleryJobs = useMemo(() => jobs.filter((job) => job.state === "done" && isOwnershipGalleryJob(job)), [jobs]);
  const detailGalleryJobId = completedGalleryJobs.find((job) => job.item_id === selectedItemId)?.id;
  const seenGalleryJobs = useRef(new Set<number>());
  const seenDoneJobs = useRef<Set<number> | null>(null);
  const prevBusy = useRef(0);
  useEffect(() => {
    const doneIds = jobs.filter((job) => job.state === "done").map((job) => job.id);
    const hasNewDone = seenDoneJobs.current !== null && doneIds.some((id) => !seenDoneJobs.current!.has(id));
    if (seenDoneJobs.current === null && jobs.length > 0) {
      seenDoneJobs.current = new Set(doneIds);
    } else if (seenDoneJobs.current !== null) {
      for (const id of doneIds) seenDoneJobs.current.add(id);
    }
    const galleryCompleted = completedGalleryJobs.some((job) => !seenGalleryJobs.current.has(job.id));
    if (galleryCompleted || hasNewDone || (prevBusy.current > 0 && busyJobs === 0)) {
      void refreshLoadedItems();
      loadMeta();
      loadCategories();
      loadAvatars();
      refreshCategoryResults.current.loadCounts();
    }
    seenGalleryJobs.current = new Set(completedGalleryJobs.map((job) => job.id));
    prevBusy.current = busyJobs;
  }, [jobs, busyJobs, completedGalleryJobs, refreshLoadedItems, loadMeta, loadCategories, loadAvatars]);

  useEffect(() => {
    const refresh = () => {
      if (document.visibilityState !== "visible") return;
      void refreshLoadedItems();
      pollJobs();
    };
    const onVisible = () => { if (document.visibilityState === "visible") refresh(); };
    window.addEventListener("focus", refresh);
    document.addEventListener("visibilitychange", onVisible);
    return () => { window.removeEventListener("focus", refresh); document.removeEventListener("visibilitychange", onVisible); };
  }, [refreshLoadedItems, mode, pollJobs]);

  // 「已导入」由服务端按 project_imports 过滤（GET /items?imported=1|0）；
  // 本地登记只用于卡片徽标（ItemCard 无 imported 字段）。
  const shownItems = items;

  const batchReady = text === debounced && itemsScope === queryScope && !itemsErr;
  const visibleIds = useMemo(() => new Set(items.map((item) => item.id)), [items]);
  const selectedIds = batchReady && batchSelection.scope === batchScope
    ? batchSelection.ids.filter((id) => visibleIds.has(id))
    : [];
  const clearBatchSelection = () => setBatchSelection({ scope: batchScope, ids: [] });
  const toggleSelect = useCallback((id: number) => {
    if (!batchReady || !visibleIds.has(id)) return;
    setBatchSelection((before) => {
      const ids = before.scope === batchScope ? before.ids.filter((key) => visibleIds.has(key)) : [];
      return { scope: batchScope, ids: ids.includes(id) ? ids.filter((key) => key !== id) : [...ids, id] };
    });
  }, [batchReady, batchScope, visibleIds]);
  /** 选中项里「未分类」的（cat_id IS NULL）——「仅对未分类批量」用 */
  const uncategorizedSelected = useMemo(
    () => items.filter((i) => selectedIds.includes(i.id) && !(i.category?.categoryId)).map((i) => i.id),
    [items, selectedIds],
  );

  const toggleAvatar = (id: number) => { setUniversalOnly(false); setSelectedAvatarIds((s) => (s.includes(id) ? s.filter((x) => x !== id) : [...s, id])); }

  const removeAtName = (name: string) => {
    const escaped = name.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
    const re = new RegExp("(^|\\s)@(?:\"" + escaped + "\"|'" + escaped + "'|" + escaped + ")(?=\\s|$)", "i");
    setText((t) => t.replace(re, "$1").replace(/\s+/g, " ").trim());
    const hit = resolved.ids.find((id) => avatars.find((a) => a.id === id)?.name === name);
    if (hit) setSelectedAvatarIds((s) => s.filter((x) => x !== hit));
  };

  const toggleFavorite = useCallback((item: ItemCardWeb) => {
    patchItem(item.id, { favorite: item.favorite ? 0 : 1 })
      .then(() => { loadItems(); toast("ok", item.favorite ? tCore("app.unfavorited") : tCore("app.favorited")); })
      .catch((e) => toast("bad", describeError(e)));
  }, [loadItems, toast]);

  const refreshAfterUndoRedo = useCallback(() => {
    setUndoVersion((v) => v + 1);
    refreshCategoryResults.current.loadItems();
    refreshCategoryResults.current.loadCounts();
    loadCategories();
    loadMeta();
    loadAvatars();
  }, [loadAvatars, loadCategories, loadMeta]);

  const runRedoById = useCallback(async (undoId: number, fallbackLabel?: string) => {
    if (undoStepBusyRef.current) return;
    undoStepBusyRef.current = true;
    try {
      await redoOperation(undoId, "strict");
      redoStackRef.current = redoStackRef.current.filter((id) => id !== undoId);
      refreshAfterUndoRedo();
      toast("ok", tCore("app.redone", { label: fallbackLabel || `#${undoId}` }));
    } catch (e) {
      const openHist = e instanceof ApiError && e.status === 409 && e.details?.code === "REDO_STALE"
        ? { label: tCore("app.undoHistoryBtn"), onClick: () => setMaintenanceTab("undo") }
        : undefined;
      toast("bad", describeError(e), openHist);
    } finally {
      undoStepBusyRef.current = false;
    }
  }, [refreshAfterUndoRedo, toast]);

  const runUndoById = useCallback(async (undoId: number, fallbackLabel?: string) => {
    if (undoStepBusyRef.current) return;
    undoStepBusyRef.current = true;
    try {
      await undoOperation(undoId, "strict");
      redoStackRef.current = [...redoStackRef.current.filter((id) => id !== undoId), undoId];
      if (undoId > knownMaxUndoIdRef.current) knownMaxUndoIdRef.current = undoId;
      refreshAfterUndoRedo();
      toast("ok", tCore("app.undone", { label: fallbackLabel || `#${undoId}` }), {
        label: tCore("app.undoRedoBtn"),
        onClick: () => void runRedoById(undoId, fallbackLabel),
      });
    } catch (e) {
      const openHist = e instanceof ApiError && e.status === 409 && e.details?.code === "UNDO_STALE"
        ? { label: tCore("app.undoHistoryBtn"), onClick: () => setMaintenanceTab("undo") }
        : undefined;
      toast("bad", describeError(e), openHist);
    } finally {
      undoStepBusyRef.current = false;
    }
  }, [refreshAfterUndoRedo, runRedoById, toast]);

  const stepUndo = useCallback(async () => {
    if (undoStepBusyRef.current) return;
    undoStepBusyRef.current = true;
    try {
      const { operations } = await listUndoOperations({ includeUndone: true });
      const maxOpId = operations.reduce((m, op) => (op.id > m ? op.id : m), 0);
      if (knownMaxUndoIdRef.current > 0 && maxOpId > knownMaxUndoIdRef.current) {
        redoStackRef.current = [];
      }
      knownMaxUndoIdRef.current = maxOpId;
      const latest = operations.find((op) => op.status === "available");
      if (!latest) {
        toast("info", tCore("app.noUndo"));
        return;
      }
      await undoOperation(latest.id, "strict");
      redoStackRef.current = [...redoStackRef.current.filter((id) => id !== latest.id), latest.id];
      refreshAfterUndoRedo();
      toast("ok", tCore("app.undone", { label: latest.label }), {
        label: tCore("app.undoRedoBtn"),
        onClick: () => void runRedoById(latest.id, latest.label),
      });
    } catch (e) {
      const openHist = e instanceof ApiError && e.status === 409 && e.details?.code === "UNDO_STALE"
        ? { label: tCore("app.undoHistoryBtn"), onClick: () => setMaintenanceTab("undo") }
        : undefined;
      toast("bad", describeError(e), openHist);
    } finally {
      undoStepBusyRef.current = false;
    }
  }, [refreshAfterUndoRedo, runRedoById, toast]);

  const stepRedo = useCallback(async () => {
    if (undoStepBusyRef.current) return;
    undoStepBusyRef.current = true;
    try {
      const { operations } = await listUndoOperations({ includeUndone: true });
      const maxOpId = operations.reduce((m, op) => (op.id > m ? op.id : m), 0);
      if (knownMaxUndoIdRef.current > 0 && maxOpId > knownMaxUndoIdRef.current) {
        redoStackRef.current = [];
      }
      knownMaxUndoIdRef.current = maxOpId;

      const byId = new Map(operations.map((op) => [op.id, op]));
      let target: (typeof operations)[number] | undefined;
      while (redoStackRef.current.length > 0) {
        const candId = redoStackRef.current[redoStackRef.current.length - 1]!;
        const cand = byId.get(candId);
        if (cand && cand.status === "undone") {
          target = cand;
          break;
        }
        redoStackRef.current.pop();
      }
      if (!target) {
        const latestAvail = operations.find((op) => op.status === "available");
        const candidates = operations
          .filter((op) => (
            op.status === "undone"
            && Boolean(op.undone_at)
            && (!latestAvail || (op.id > latestAvail.id && op.undone_at! > latestAvail.created_at))
          ))
          .sort((a, b) => (b.undone_at ?? "").localeCompare(a.undone_at ?? "") || b.id - a.id);
        target = candidates[0];
      }
      if (!target) {
        toast("info", tCore("app.noRedo"));
        return;
      }
      await redoOperation(target.id, "strict");
      redoStackRef.current = redoStackRef.current.filter((id) => id !== target!.id);
      refreshAfterUndoRedo();
      toast("ok", tCore("app.redone", { label: target.label }), {
        label: tCore("batch.undo"),
        onClick: () => void runUndoById(target!.id, target!.label),
      });
    } catch (e) {
      const openHist = e instanceof ApiError && e.status === 409 && e.details?.code === "REDO_STALE"
        ? { label: tCore("app.undoHistoryBtn"), onClick: () => setMaintenanceTab("undo") }
        : undefined;
      toast("bad", describeError(e), openHist);
    } finally {
      undoStepBusyRef.current = false;
    }
  }, [refreshAfterUndoRedo, runUndoById, toast]);

  const undoLatest = useCallback(async () => {
    await stepUndo();
  }, [stepUndo]);

  // Global Ctrl+Z / Ctrl+Shift+Z / Ctrl+Y step undo & redo for library actions
  useEffect(() => {
    const onUndoKey = (e: KeyboardEvent) => {
      if (e.isComposing || mode !== "live" || workspaceMode !== "library") return;
      if (!(e.ctrlKey || e.metaKey) || e.altKey) return;
      const key = e.key.toLowerCase();
      const isUndo = !e.shiftKey && key === "z";
      const isRedo = (e.shiftKey && key === "z") || (!e.shiftKey && key === "y");
      if (!isUndo && !isRedo) return;
      if (
        previewPanel || settingsPanel || loadoutOpen || !!updateInfo
        || shortcutsOpen || cardLightbox !== null || managerOpen
        || workbenchOpen || maintenanceTab !== null
      ) {
        return;
      }
      const target = e.target as HTMLElement | null;
      const tag = target?.tagName?.toLowerCase();
      if (
        tag === "input"
        || tag === "textarea"
        || tag === "select"
        || target?.isContentEditable
        || Boolean(target?.closest?.("input, textarea, select, [contenteditable='true']"))
      ) {
        return;
      }
      e.preventDefault();
      if (e.repeat) return;
      if (isUndo) void stepUndo();
      else void stepRedo();
    };
    window.addEventListener("keydown", onUndoKey);
    return () => window.removeEventListener("keydown", onUndoKey);
  }, [
    mode, workspaceMode, previewPanel, settingsPanel, loadoutOpen, updateInfo,
    shortcutsOpen, cardLightbox, managerOpen, workbenchOpen, maintenanceTab,
    stepUndo, stepRedo,
  ]);

  const openCardWorkbench = useCallback((item: ItemCardWeb) => {
    setWorkbenchLoadout(null);
    setWorkbenchFocus({ itemId: item.id, title: item.title, assetIds: [], units: [] });
    setWorkbenchOpen(true);
  }, []);

  const acceptCardSuggestion = useCallback((item: ItemCardWeb) => {
    const sug = item.suggestion;
    if (!sug) return;
    const prevCatId = item.category?.categoryId ?? null;
    const prevSubId = item.category?.subCategoryId ?? null;
    const label = sug.subCategoryName ?? sug.categoryName ?? sug.categoryId;
    acceptCategorySuggestion(item.id)
      .then(() => {
        refreshCategoryResults.current.loadItems();
        refreshCategoryResults.current.loadCounts();
        loadCategories();
        toast("ok", tCore("app.acceptedSuggestion", { label }), {
          label: tCore("batch.undo"),
          onClick: async () => {
            try {
              await setItemCategory(item.id, { categoryId: prevCatId, subCategoryId: prevSubId });
              refreshCategoryResults.current.loadItems();
              refreshCategoryResults.current.loadCounts();
              loadCategories();
              toast("ok", tCore("app.restoredPrevCat"));
            } catch (err) { toast("bad", categoryApiMessage(err, tCore("batch.undo"))); }
          },
        });
      })
      .catch((e) => toast("bad", categoryApiMessage(e, tCore("catEdit.acceptAction"))));
  }, [loadCategories, toast]);

  const canRevealFile = typeof window !== "undefined" && typeof window.assetVaultDesktop?.revealLibraryFile === "function";
  const revealCardFile = useCallback((item: ItemCardWeb) => {
    const reveal = typeof window !== "undefined" ? window.assetVaultDesktop?.revealLibraryFile : undefined;
    if (!reveal) return;
    getItem(item.id)
      .then(async (detail) => {
        const asset = detail.assets.find((a) => a.status === "present") ?? detail.assets[0];
        if (!asset) { toast("bad", tCore("app.noLocalFile")); return; }
        const ok = await reveal(asset.id);
        if (!ok) toast("bad", tCore("app.fileMissing"));
      })
      .catch((e) => toast("bad", describeError(e)));
  }, [toast]);

  const doJobAction = async (id: number, action: "pause" | "resume" | "cancel" | "retry" | "abandon"): Promise<string> => {
    const r = await apiJobAction(id, action);
    const job: Partial<JobRow> = r.job ?? {};
    // 服务端可能返回裸 JobRow（实测）或 {job}；两者都容错，形状异常时回拉列表
    if (typeof job.id === "number" && typeof job.state === "string") {
      setJobs((js) => js.map((j) => (j.id === id ? (job as JobRow) : j)));
    } else {
      loadJobs();
    }
    return "Job #" + id + " " + action + " → " + (job.state ?? tCore("app.jobSubmitted")) +
      (typeof job.attempts === "number" ? " (attempts=" + job.attempts + ")" : "");
  };

  const markImported = (itemId: number, projectId: number) => {
    recordImport(projectId, itemId)
      .then(() => {
        setImportedIds((prev) => {
          const next = prev.includes(itemId) ? prev : [...prev, itemId];
          try { localStorage.setItem(IMPORTED_KEY, JSON.stringify(next)); } catch { /* 忽略 */ }
          return next;
        });
        toast("ok", tCore("app.recordedImport", { item: itemId, proj: projectId }));
      })
      .catch((e) => toast("bad", describeError(e)));
  };

  // 顶条高度变化（换行/缩放）时侧栏顶边跟随。
  useEffect(() => {
    const el = mainHeadRef.current;
    if (!el || typeof ResizeObserver === "undefined") return;
    const update = () => setSideTop(el.getBoundingClientRect().bottom);
    update();
    const ro = new ResizeObserver(update);
    ro.observe(el);
    return () => ro.disconnect();
  }, []);
  // 「更多工具」菜单：外点 / Escape 收起，Escape 焦点回入口。
  useEffect(() => {
    if (!moreToolsOpen) return;
    pushEscLayer("more-tools");
    const onDown = (e: MouseEvent) => { if (!moreToolsRef.current?.contains(e.target as Node)) setMoreToolsOpen(false); };
    const onKey = (e: KeyboardEvent) => {
      if (e.key !== "Escape") return;
      // 只关最上层：侧栏/分类弹层后打开时先让它们关，Esc 不连锁关掉下面的层。
      if (!isTopEscLayer("more-tools")) return;
      closeMoreTools();
      e.stopImmediatePropagation();
    };
    document.addEventListener("mousedown", onDown);
    document.addEventListener("keydown", onKey);
    return () => {
      dropEscLayer("more-tools");
      document.removeEventListener("mousedown", onDown);
      document.removeEventListener("keydown", onKey);
    };
  }, [closeMoreTools, moreToolsOpen]);
  const refreshAfterItemChange = useCallback(() => {
    refreshCategoryResults.current.loadItems();
    refreshCategoryResults.current.loadCounts();
    loadCategories();
    loadAvatars();
    loadMeta();
  }, [loadCategories, loadAvatars, loadMeta]);
  const onGlobalDropPaths = useCallback((paths: string[]) => {
    // F8/N2：追加带 id 的批次而不是替换（连续拖入不丢 A）；并切到「导入」tab + 打开侧栏。
    const id = ++batchSeq.current;
    setExternalBatches((prev) => [...prev, { id, paths }]);
    setSideTab("import");
    setSideOpen(true);
  }, []);
  const closeSide = useCallback(() => { setSideOpen(false); sideToggleRef.current?.focus(); }, []);
  // Esc 收起侧栏并把焦点还给入口按钮（打开时不抢焦点，避免打断浏览）。
  useEffect(() => {
    if (!sideOpen) return;
    pushEscLayer("side-panel");
    const onKey = (e: KeyboardEvent) => {
      if (e.key !== "Escape") return;
      // 只关最上层：其上有菜单/弹层时先关那一层。
      if (!isTopEscLayer("side-panel")) return;
      closeSide();
      e.stopImmediatePropagation();
    };
    document.addEventListener("keydown", onKey);
    return () => { dropEscLayer("side-panel"); document.removeEventListener("keydown", onKey); };
  }, [sideOpen, closeSide]);
  /**
   * 前景模态（条目详情 / 素材工作台）打开时登记为 Esc 栈顶：
   * 背景的侧栏、「更多工具」与「更多分类」弹层都不再响应 Escape，也不会把焦点抢回背景。
   * 这两个模态自身不处理 Escape（保持原行为：只能点「关闭」按钮或 backdrop 关闭），
   * 因此登记后按 Esc 等价于无操作；模态关闭即出栈，原来的 Esc 层级照常工作
   * （关掉详情后按 Esc 仍会关侧栏/分类弹层并把焦点还给对应入口）。
   */
  const modalOpen = selectedItemId !== null || workbenchOpen || managerOpen || maintenanceTab !== null
    || previewPanel || settingsPanel || loadoutOpen || !!updateInfo || shortcutsOpen || cardLightbox !== null;
  useEffect(() => {
    if (!modalOpen) return;
    pushEscLayer("foreground-modal");
    return () => { dropEscLayer("foreground-modal"); };
  }, [modalOpen]);
  // 「清空全部」：搜索词 + 头像选择 + 全部筛选条件一起清；与只清筛选的按钮语义分开。
  const clearAll = useCallback(() => {
    setFilters((current) => clearFilters(current));
    setText("");
    setSelectedAvatarIds([]);
    setOwnedOnly(false);
    setAvatarMatch("any");
  }, []);

  const saveHomeSearch = () => {
    const value: HomeSearch = { text, filters: { ...filters }, selectedAvatarIds: [...selectedAvatarIds], avatarMatch, ownedOnly };
    try { localStorage.setItem(HOME_SEARCH_KEY, JSON.stringify(value)); setSavedHome(value); toast("ok", tCore("app.savedHomeSearch")); }
    catch { toast("bad", tCore("app.saveHomeSearchFail")); }
  };
  const applyHomeSearch = () => {
    if (!savedHome) return;
    setText(savedHome.text); setFilters(savedHome.filters); setSelectedAvatarIds(savedHome.selectedAvatarIds);
    setAvatarMatch(savedHome.avatarMatch); setOwnedOnly(savedHome.ownedOnly);
  };

  const openCardLightbox = useCallback((item: ItemCardWeb) => {
    const seq = ++cardLightboxSeq.current;
    const coverSrc = item.coverImageId ? mediaUrl(item.coverImageId, 1600) : (item.coverUrl ?? null);
    const initialSlides: LightboxSlide[] = coverSrc
      ? [{ id: item.coverImageId ?? "cover", src: coverSrc, thumbSrc: item.coverUrl ?? coverSrc, label: item.title }]
      : [];
    setCardLightbox({ title: item.title, slides: initialSlides, loadingMore: item.imageCount > 1 || !coverSrc });
    if (item.imageCount <= 1 && coverSrc) return;
    getItem(item.id)
      .then((detail) => {
        if (cardLightboxSeq.current !== seq) return;
        const sorted = [...detail.images].sort((a, b) => a.position - b.position);
        const coverIdx = Math.max(0, sorted.findIndex((im) => im.id === (detail.coverImageId ?? item.coverImageId)));
        const ordered = [...sorted.slice(coverIdx), ...sorted.slice(0, coverIdx)];
        const slides: LightboxSlide[] = ordered.length
          ? ordered.map((im, i) => ({
              id: im.id,
              src: mediaUrl(im.id, 1600),
              thumbSrc: im.thumbUrl ?? mediaUrl(im.id, 240),
              label: tCore("app.slideLabel", { title: detail.title, idx: i + 1 }),
              meta: [im.width && im.height ? `${im.width} × ${im.height}` : "", im.role].filter(Boolean).join(" · "),
            }))
          : initialSlides;
        setCardLightbox((cur) => (cur ? { ...cur, title: detail.title, slides, loadingMore: false } : null));
      })
      .catch(() => {
        if (cardLightboxSeq.current !== seq) return;
        setCardLightbox((cur) => (cur ? { ...cur, loadingMore: false } : null));
      });
  }, []);

  const maintenanceTabs: ToolHubTab<MaintenanceTab>[] = useMemo(() => [
    { id: "health", label: t("maintenance.tabHealth"), hint: tc2("app.hintHealth") },
    { id: "cleanup", label: t("maintenance.tabTodos"), hint: tc2("app.hintTodos") },
    { id: "safe-cleanup", label: t("maintenance.tabSafeCleanup"), hint: tc2("app.hintSafeCleanup"), disabled: mode === "mock" },
    { id: "duplicates", label: t("maintenance.tabDuplicates"), hint: tc2("app.hintDuplicates") },
    { id: "booth-updates", label: t("maintenance.tabBoothUpdates"), hint: tc2("app.hintBoothUpdates") },
    { id: "search-index", label: t("maintenance.tabSearchIndex"), hint: tc2("app.hintSearchIndex"), disabled: mode === "mock" },
    { id: "undo", label: t("maintenance.tabUndo"), hint: tc2("app.hintUndo") },
    { id: "migration", label: t("maintenance.tabMigration"), hint: tc2("app.hintMigration") },
  ], [mode, t, tc2]);

  const selectedItemIdx = useMemo(
    () => (selectedItemId === null ? -1 : items.findIndex((item) => item.id === selectedItemId)),
    [items, selectedItemId],
  );
  const prevItemId = selectedItemIdx > 0 ? items[selectedItemIdx - 1]!.id : null;
  const nextItemId = selectedItemIdx >= 0 && selectedItemIdx < items.length - 1 ? items[selectedItemIdx + 1]!.id : null;
  const selectedItemPosition = selectedItemIdx >= 0 ? { index: selectedItemIdx + 1, total: items.length } : null;

  const counts = health?.counts;
  const inFlight = jobs.filter((j) => ["queued", "resolving", "fetching", "materializing", "indexing", "matching", "releasing", "releasing_done"].includes(j.state)).length;

  return (
    <div className={"app" + (workspaceMode === "modding" ? " modding-mode" : "")}>
      {workspaceMode === "library" && (
        <div className="col rail">
          <div className="brand">
            <span className="logo" aria-hidden="true">
              <svg width="17" height="17" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2.1" strokeLinecap="round" strokeLinejoin="round">
                <path d="M12 2 3 7l9 5 9-5-9-5Z" />
                <path d="m3 12 9 5 9-5" />
                <path d="m3 17 9 5 9-5" />
              </svg>
            </span>
            <span style={{ minWidth: 0 }}>
              <div className="t">AssetVault</div>
              <div className="s" title={mode === "live" && typeof location !== "undefined" ? tc2("app.backendHost", { host: location.host }) : undefined}>
                {mode === "live"
                  ? (counts && typeof counts.items === "number"
                    ? t("nav.brandStats", { items: counts.items, assets: counts.assets })
                    : t("nav.localConnected"))
                  : t("nav.offlineDemo")}
              </div>
            </span>
            <span className="spacer" />
            {mode === "mock" && <span className="mode-pill mock">MOCK</span>}
          </div>
          <AvatarRail
            avatars={avatars} loading={avatarsLoading} selected={effAvatarIds} onToggle={toggleAvatar}
            onClear={() => { setSelectedAvatarIds([]); setText((t) => t.replace(/@(?:"[^"]+"|'[^']+'|[^\s@]+)/g, "").replace(/\s+/g, " ").trim()); }}
            ownedOnly={ownedOnly} onOwnedOnly={setOwnedOnly} includeUniversal={includeUniversal} onIncludeUniversal={updateIncludeUniversal} universalOnly={universalOnly} onUniversalOnly={updateUniversalOnly} match={avatarMatch} onMatch={setAvatarMatch} hits={total}
            onAliasesChanged={loadAvatars}
          />
        </div>
      )}

      <div className="col">
        <div className="main-head" ref={mainHeadRef}>
          <div className="seg mode-switch" role="tablist" aria-label={tc2("app.workModeAria")}>
            <button
              type="button"
              role="tab"
              aria-selected={workspaceMode === "library"}
              className={workspaceMode === "library" ? "on" : ""}
              onClick={() => setWorkspaceMode("library")}
            >
              {t("nav.modeLibrary")}
            </button>
            <button
              type="button"
              role="tab"
              aria-selected={workspaceMode === "modding"}
              className={workspaceMode === "modding" ? "on" : ""}
              onClick={() => enterModdingMode()}
              title={tc2("app.moddingTitle")}
            >
              <span className={"mod-dot " + (currentEditor ? "on" : "off")} />
              {t("nav.modeModding")}{currentEditor?.projectName ? ` · ${currentEditor.projectName}` : ""}
            </button>
          </div>
          {workspaceMode === "library" && (
            <button
              type="button"
              className={"badge badge-btn unity-live-status " + (currentEditor ? "ok" : "muted")}
              role="status"
              onClick={() => currentEditor ? enterModdingMode() : enterModdingMode("tools", "mcp-install")}
              title={currentEditor
                ? [currentEditor.projectPath, currentEditor.unityVersion, currentEditor.scenePath, tc2("app.unityClickModding")].filter(Boolean).join("\n")
                : (unity.status?.error ? unity.status.error + "\n" : "") + tc2("app.unityClickSetup")}
            >
              {currentEditor
                ? [t("nav.unityConnected", { project: currentEditor.projectName || currentEditor.projectPath }), unityPhase].filter(Boolean).join(" · ")
                : unity.checking ? tc2("app.unityChecking") : t("nav.unityDisconnected")}
            </button>
          )}
          {updateBadge?.hasUpdate && (
            <button
              type="button"
              className="badge badge-btn ok"
              onClick={() => setUpdateInfo(updateBadge)}
              title={tc2("app.newVersionToast", { latest: updateBadge.latest, current: updateBadge.current })}
            >
              {t("nav.newVersion", { version: updateBadge.latest })}
            </button>
          )}
          <span className="spacer" />
          <div className="main-actions">
            <button
              className="btn tiny"
              title={t("nav.scanLibraryTitle")}
              onClick={() => openScanPanel()}
            >
              <svg width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
                <path d="M3 7V5a2 2 0 0 1 2-2h2" /><path d="M17 3h2a2 2 0 0 1 2 2v2" /><path d="M21 17v2a2 2 0 0 1-2 2h-2" /><path d="M7 21H5a2 2 0 0 1-2-2v-2" /><line x1="7" y1="12" x2="17" y2="12" />
              </svg>
              {t("nav.scanLibrary")}
            </button>
            <details className="more-tools" ref={moreToolsRef} open={moreToolsOpen} onKeyDown={navigateTools}
              onToggle={(e) => setMoreToolsOpen(e.currentTarget.open)}>
              <summary className="btn tiny" aria-haspopup="menu" aria-expanded={moreToolsOpen} title={t("nav.moreToolsTitle")}>
                <svg width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
                  <circle cx="12" cy="12" r="1.5" /><circle cx="19" cy="12" r="1.5" /><circle cx="5" cy="12" r="1.5" />
                </svg>
                {t("nav.moreTools")}
              </summary>
              <div className="more-menu" role="menu">
                <div role="group" aria-label={t("nav.toolsGroup")}>
                  <div className="more-menu-label" aria-hidden="true">{t("nav.toolsGroup")}</div>
                  <button role="menuitem" onClick={() => { closeMoreTools(); setMaintenanceTab("health"); }}>{t("nav.maintenanceHub")}</button>
                  <button role="menuitem" onClick={() => { closeMoreTools(); clearBatchSelection(); setSelectMode(true); }}>{t("nav.batchOrganize")}</button>
                  <button role="menuitem" onClick={() => { closeMoreTools(); setManagerOpen(true); }}>{t("nav.categoryManager")}</button>
                </div>
                <div role="group" aria-label={t("nav.appGroup")}>
                  <div className="more-menu-label" aria-hidden="true">{t("nav.appGroup")}</div>
                  <button role="menuitem" onClick={() => { closeMoreTools(); setSettingsPanel(true); }}>{t("nav.settings")}</button>
                  <button role="menuitem" onClick={() => { closeMoreTools(); setShortcutsOpen(true); }}>{tc2("nav.shortcuts")}</button>
                  <button role="menuitem" onClick={() => { closeMoreTools(); refreshLibrary(); }}>{t("nav.refreshAll")}</button>
                  {mode === "mock" && (
                    <button role="menuitem" onClick={() => { closeMoreTools(); void retryConnect().then((m) => { if (m === "mock") toast("bad", tCore("app.stillUnreachable")); }); }}>{t("nav.reconnect")}</button>
                  )}
                </div>
              </div>
            </details>
          </div>
          <button
            type="button"
            className="btn ghost icon-btn"
            aria-label={resolvedTheme === "dark" ? t("nav.themeToLight") : t("nav.themeToDark")}
            title={resolvedTheme === "dark" ? t("nav.themeToLight") : t("nav.themeToDark")}
            onClick={() => {
              const next: ThemeMode = resolvedTheme === "dark" ? "light" : "dark";
              setThemeMode(next);
              if (mode === "live") void updateSettings({ themeMode: next }).catch(() => { /* 忽略 */ });
            }}
          >
            {resolvedTheme === "dark" ? (
              <svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
                <circle cx="12" cy="12" r="4" /><path d="M12 2v2" /><path d="M12 20v2" /><path d="m4.93 4.93 1.41 1.41" /><path d="m17.66 17.66 1.41 1.41" /><path d="M2 12h2" /><path d="M20 12h2" /><path d="m6.34 17.66-1.41 1.41" /><path d="m19.07 4.93-1.41 1.41" />
              </svg>
            ) : (
              <svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
                <path d="M12 3a6 6 0 0 0 9 9 9 9 0 1 1-9-9Z" />
              </svg>
            )}
          </button>
          <button
            ref={sideToggleRef}
            type="button"
            className={"btn side-toggle" + (sideOpen ? " on" : "")}
            aria-expanded={sideOpen}
            aria-controls="side-panel"
            onClick={() => setSideOpen((v) => !v)}
            title={tc2("app.sideToggleTitle")}
          >
            <svg width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
              <path d="M21 15v4a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2v-4" /><polyline points="7 10 12 15 17 10" /><line x1="12" y1="15" x2="12" y2="3" />
            </svg>
            {t("nav.importJobs")} <span className={"badge " + (inFlight ? "busy" : "muted")} title={tc2("app.inFlightTitle")}>{inFlight}</span>
          </button>
        </div>
        {workspaceMode === "modding" ? (
          <Suspense fallback={<div className="empty"><Spinner /> {tc2("app.enteringModding")}</div>}>
            <ModdingWorkspace
              avatars={avatars}
              categories={categories}
              projects={projects}
              unity={unity}
              initialTab={moddingInit.tab}
              initialToolsSub={moddingInit.toolsSub}
              initialItemId={moddingInit.itemId}
              onOpenItemDetail={(id) => setSelectedItemId(id)}
              onRegisterCurrentProject={registerCurrentProject}
              onProjectsChanged={loadProjects}
              onLibraryChanged={refreshAfterItemChange}
              onOpenAiSettings={() => { setSettingsFocus("ai-providers"); setSettingsPanel(true); }}
              agentConfigRevision={agentConfigRev}
              onToast={toast}
            />
          </Suspense>
        ) : (
        <>
        <SearchBar
          text={text} onText={setText} filters={filters} onFilters={setFilters}
          atAvatars={mode === "mock" ? parsed.avatars : []} unresolved={mode === "mock" ? resolved.unresolved : []} onRemoveAt={removeAtName}
          searchSuggestions={mode === "live"}
          expanded={itemsScope === queryScope ? searchInfo?.expanded : undefined}
          loading={itemsLoading} total={total}
          categories={categories} catCounts={catCounts}
          countsScope={catCounts ? "filtered" : "global"} catErr={catErr}
          avatarCount={effAvatarIds.length} onClearAll={clearAll}
          homeSearchActions={mode === "live" ? (
            <div className="row wrap" style={{ gap: "5px" }}>
              {text.trim() && (effAvatarIds.length > 0 || filters.catTop !== "" || activeFilterCount(filters) > 0) && (
                <button type="button" className="btn tiny" onClick={searchGlobally} title={t("search.searchAll")}>{t("search.searchAll")}</button>
              )}
              <button
                type="button"
                className={"btn tiny ghost" + (searchToolPanel === "facets" ? " on" : "")}
                aria-expanded={searchToolPanel === "facets"}
                title={t("search.exploreFacets")}
                onClick={() => setSearchToolPanel((cur) => (cur === "facets" ? null : "facets"))}
              >{t("search.exploreFacets")}</button>
              <button
                type="button"
                className={"btn tiny ghost" + (searchToolPanel === "saved" ? " on" : "")}
                aria-expanded={searchToolPanel === "saved"}
                title={t("search.history")}
                onClick={() => setSearchToolPanel((cur) => (cur === "saved" ? null : "saved"))}
              >{t("search.history")}</button>
              <div className="seg" role="group" aria-label={t("search.viewCards")}>
                <button type="button" className={!searchListView ? "on" : ""} onClick={() => setSearchListView(false)}>{t("search.viewCards")}</button>
                <button type="button" className={searchListView ? "on" : ""} onClick={() => setSearchListView(true)}>{t("search.viewList")}</button>
              </div>
            </div>
          ) : (
            <>
              {savedHome && <button type="button" className="btn tiny" onClick={applyHomeSearch}>{t("search.applyHome")}</button>}
              <button type="button" className="btn tiny" onClick={saveHomeSearch}>{t("search.saveHome")}</button>
            </>
          )}
        />
        {mode === "live" && (
          <SearchTools
            panel={searchToolPanel}
            text={text}
            query={searchScope}
            result={itemsScope === queryScope ? searchInfo : undefined}
            loading={itemsLoading || !!itemsErr || text !== debounced}
            total={total}
            onText={setText}
            homeSearchActions={<>
              {savedHome && <button type="button" className="btn tiny" onClick={applyHomeSearch}>{t("search.applyHome")}</button>}
              <button type="button" className="btn tiny" onClick={saveHomeSearch}>{t("search.saveHome")}</button>
            </>}
          />
        )}
        {selectMode && (
          <CategoryBatchBar
            selectedIds={selectedIds}
            uncategorizedIds={uncategorizedSelected}
            categories={categories}
            avatars={avatars}
            selectedAvatarId={effAvatarIds.length === 1 ? effAvatarIds[0] : null}
            isTrashView={filters.status === "trashed"}
            catErr={catErr}
            onClearSelection={clearBatchSelection}
            onExitSelectMode={() => { setSelectMode(false); clearBatchSelection(); }}
            onToast={toast}
            onUndoById={runUndoById}
            onUndoLatest={undoLatest}
            undoVersion={undoVersion}
            onUndone={() => {
              refreshCategoryResults.current.loadItems();
              refreshCategoryResults.current.loadCounts();
              loadCategories();
              loadMeta();
              loadAvatars();
            }}
            onOpenLoadout={(avatarId) => { setLoadoutAvatarId(avatarId); setLoadoutOpen(true); }}
            onDone={(failedIds) => {
              refreshCategoryResults.current.loadItems();
              refreshCategoryResults.current.loadCounts();
              loadCategories();
              loadMeta();
              loadAvatars();
              setBatchSelection((before) => before.scope === batchScope
                ? { scope: batchScope, ids: before.ids.filter((id) => failedIds.includes(id)) }
                : before);
            }}
          />
        )}
        <div className="col-scroll" ref={searchScroller}>
          {itemsErr && <div className="pane-body"><div className="err">{itemsErr}</div></div>}
          {!itemsErr && !itemsLoading && !shownItems.length && (
            <div className="empty">
              {t("search.emptyTitle")}
              <div className="hint" style={{ marginTop: "6px" }}>{mode === "mock" ? tc2("app.mockEmptyHint") : t("search.emptyHint")}</div>
            </div>
          )}
          {itemsLoading && !shownItems.length && <div className="empty"><Spinner /> {t("common.loading")}</div>}
          {(!selectMode || batchReady) && <VirtualSearchResults items={shownItems} list={searchListView} render={(it) => (
              <ItemCardView
                key={it.id} item={it} onOpen={setSelectedItemId} onToggleFavorite={toggleFavorite}
                imported={importedIds.includes(it.id) || filters.imported === "yes"}
                selectMode={selectMode} selected={selectedIds.includes(it.id)} onToggleSelect={toggleSelect}
                onPreviewImages={openCardLightbox}
                onOpenWorkbench={openCardWorkbench}
                onAcceptSuggestion={acceptCardSuggestion}
                onRevealFile={canRevealFile ? revealCardFile : undefined}
                tagColors={tagColors} searchText={searchText}
              />
            )} />}
          {selectMode && !batchReady && !itemsErr && <div className="empty"><Spinner /> {tc2("app.loadingFilteredItems")}</div>}
          {shownItems.length < total && (
            <div ref={sentinelRef} style={{ display: "flex", justifyContent: "center", padding: "2px 12px 14px" }}>
              <button className="btn tiny" disabled={loadingMore} onClick={loadMore}>
                {loadingMore ? t("common.loading") : t("search.loadMore", { left: total - shownItems.length })}
              </button>
            </div>
          )}
          {shownItems.length > 0 && (
            <div className="hint" style={{ padding: "0 12px 16px" }}>
              {t("search.resultSummary", { total })} · {shownItems.length} / {total} · {t("search.sortLabel")} {filters.sort} · {jobsAuto ? t("search.footerJobsAutoOn") : t("search.footerJobsAutoOff")}
              {shownItems.length < total ? ` · ${t("search.footerScrollMore")}` : ""}
            </div>
          )}
        </div>
        </>
        )}
      </div>

      <aside
        id="side-panel"
        className={"side-panel" + (sideOpen ? " open" : "")}
        aria-hidden={!sideOpen}
        aria-label={tc2("app.sidePanelAria")}
        style={{ top: sideTop }}
      >
        <div className="pane-head" style={{ gap: "6px" }}>
          <div className="seg">
            <button className={sideTab === "import" ? "on" : ""} onClick={() => setSideTab("import")}>{t("import.tabImport")}</button>
            <button className={sideTab === "jobs" ? "on" : ""} onClick={() => setSideTab("jobs")}>{t("import.tabJobs")} {inFlight ? "(" + inFlight + ")" : ""}</button>
          </div>
          <span className="spacer" />
          <button className="btn tiny" onClick={refreshLibrary}>{t("nav.refreshAll")}</button>
          <button className="btn tiny" onClick={closeSide} title={t("nav.closeDrawer")} aria-label={t("nav.closeDrawer")}>{t("common.close")}</button>
        </div>
        {/* H2：两个面板都常驻，切 tab 只切 display——切到「作业」再回来，草稿/预检卡/勾选/在飞门都还在。 */}
        <div style={{ display: sideTab === "import" ? "flex" : "none", flexDirection: "column", flex: 1, minHeight: 0 }}>
          <ImportPanel roots={roots} onToast={toast} onJobsChanged={loadJobs} onDataChanged={() => { loadItems(); loadMeta(); loadAvatars(); loadCategories(); refreshCategoryResults.current.loadCounts(); }} mode={mode} onOpenItem={setSelectedItemId} onOpenScan={() => openScanPanel()}
            externalBatches={externalBatches} onExternalPathsConsumed={(id) => setExternalBatches((prev) => prev.filter((b) => b.id !== id))} />
        </div>
        <div style={{ display: sideTab === "jobs" ? "flex" : "none", flexDirection: "column", flex: 1, minHeight: 0 }}>
          <JobsPanel jobs={jobs} loading={jobsLoading} auto={jobsAuto} onAuto={setJobsAuto} onRefresh={loadJobs} onAction={doJobAction} onToast={toast} />
        </div>
      </aside>

      {/* App 级单例：任意页拖入/粘贴都走同一入口（G1 C4）。 */}
      <GlobalDrop
        onPaths={onGlobalDropPaths}
        onToast={toast}
      />

      {/* 有更新才弹的居中面板：当前版本 → 最新版本 + Release 链接 + notes 前 500 字 + 资产文件名/大小 */}
      {updateInfo && (
        <div className="backdrop app-update-backdrop" onClick={() => setUpdateInfo(null)}>
          <div className="drawer update-panel" role="dialog" aria-label={tc2("app.updateDialogTitle")} onClick={(e) => e.stopPropagation()}>
            <div className="drawer-head">
              <h3>{tc2("app.updateDialogTitle")}</h3>
              {updateInfo.fromCache && <span className="badge muted" title={tc2("app.updateCachedTitle")}>{tc2("app.updateCached")}</span>}
              <span className="spacer" />
              <button className="btn" data-dialog-close onClick={() => setUpdateInfo(null)}>{t("common.close")}</button>
            </div>
            <div className="update-body">
              <div className="update-vers">
                <span className="mono">v{updateInfo.current}</span>
                <span className="update-arrow">→</span>
                <span className="mono update-latest">v{updateInfo.latest}</span>
              </div>
              <div className="hint">
                {updateInfo.publishedAt ? tc2("app.updatePublishedAt", { date: formatDate(updateInfo.publishedAt) }) : tc2("app.updatePublishedUnknown")}
                {updateInfo.assetName ? " · " + updateInfo.assetName + (updateInfo.assetSize ? " (" + formatBytes(updateInfo.assetSize) + ")" : "") : ""}
              </div>
              {updateInfo.notes ? (
                <div className="pre">{updateInfo.notes.slice(0, 500)}</div>
              ) : (
                <div className="hint">{tc2("app.updateNoNotes")}</div>
              )}
              <div className="row wrap" style={{ gap: "6px" }}>
                {window.assetVaultDesktop?.installAppUpdate && updateInfo.downloadUrl && (
                  <button
                    type="button"
                    className="btn tiny primary"
                    disabled={updateInstalling}
                    onClick={doInstallUpdate}
                  >
                    {updateInstalling ? <><Spinner /> {tc2("app.installingUpdate")}</> : tc2("app.installUpdateBtn")}
                  </button>
                )}
                {safeExternalUrl(updateInfo.url) && (
                  <a className="btn tiny" href={safeExternalUrl(updateInfo.url)!} target="_blank" rel="noreferrer">{tc2("app.openRelease")}</a>
                )}
                <span className="spacer" />
                <button className="btn tiny" disabled={updateBusy || updateInstalling} onClick={doCheckUpdate}>{updateBusy ? tc2("app.checking") : tc2("app.checkAgain")}</button>
              </div>
            </div>
          </div>
        </div>
      )}

      {shortcutsOpen && (
        <Suspense fallback={<div className="pane-body"><Spinner /></div>}>
          <ShortcutsModal onClose={() => setShortcutsOpen(false)} />
        </Suspense>
      )}

      {managerOpen && (
        <Suspense fallback={<div className="pane-body"><Spinner /></div>}>
          <CategoryManager
            categories={categories} catStats={catStats} catErr={catErr} tags={tags}
            onClose={() => setManagerOpen(false)}
            onToast={toast}
            onChanged={() => { loadCategories(); loadItems(); loadCounts(); loadMeta(); }}
          />
        </Suspense>
      )}

      {/* 查重面板先渲染：点条目打开详情时，详情（后渲染、同 z-index）盖在它上面，关掉详情即回到面板 */}
      {settingsPanel && (
        <Suspense fallback={<div className="pane-body"><Spinner /></div>}>
          <SettingsPanel
            hidden={previewPanel || !!updateInfo}
            focusSection={settingsFocus}
            onClose={() => { setSettingsPanel(false); setSettingsFocus(null); setAgentConfigRev((n) => n + 1); }}
            onToast={toast}
            onChanged={() => { loadMeta(); loadItems(); syncAppSettings(false); void unity.refresh(); setAgentConfigRev((n) => n + 1); }}
            onThemeModeChange={setThemeMode}
            onLiteUiChange={setLiteUi}
            onOpenScan={openScanPanel}
            onCheckUpdate={doCheckUpdate}
            checkingUpdate={updateBusy}
          />
        </Suspense>
      )}
      {previewPanel && (
        <Suspense fallback={<div className="pane-body"><Spinner /></div>}>
          <ScanPreviewPanel roots={roots} initialRootId={scanRootId} onJobsChanged={loadJobs} onClose={() => setPreviewPanel(false)} onToast={toast} onChanged={refreshAfterScan} />
        </Suspense>
      )}
      {maintenanceTab !== null && (
        <ToolHub
          id="maintenance"
          title={t("maintenance.title")}
          tabs={maintenanceTabs}
          activeTab={maintenanceTab}
          onSelectTab={setMaintenanceTab}
          onClose={closeMaintenanceHub}
          hidden={selectedItemId !== null || workbenchOpen}
        >
          <Suspense fallback={<div className="pane-body"><Spinner /></div>}>
            {maintenanceTab === "health" && (
              <LibraryHealthPanel
                onClose={closeMaintenanceHub}
                onChanged={refreshAfterOwnership}
                onOpenScan={() => { closeMaintenanceHub(); openScanPanel(); }}
                onOpenItem={(id) => setSelectedItemId(id)}
                onJumpMaintenance={(tab) => setMaintenanceTab(tab)}
              />
            )}
            {maintenanceTab === "cleanup" && (
              <div className="hub-raw-scroll">
                <CleanupPanel
                  refreshKey={cleanupRefreshKey}
                  onOpenItem={(id) => setSelectedItemId(id)}
                  onToast={toast}
                />
              </div>
            )}
            {maintenanceTab === "safe-cleanup" && (
              <SafeCleanupPanel
                roots={roots}
                onClose={closeMaintenanceHub}
                onChanged={() => {
                  refreshAfterScan();
                  toast("ok", tCore("app.cleanupRecorded"), { label: tCore("batch.undo"), onClick: undoLatest });
                }}
                onOpenItem={(id) => setSelectedItemId(id)}
              />
            )}
            {maintenanceTab === "duplicates" && (
              <DuplicatesPanel
                onClose={closeMaintenanceHub}
                onOpenItem={(id) => setSelectedItemId(id)}
                onToast={toast}
              />
            )}
            {maintenanceTab === "booth-updates" && (
              <BoothUpdateCenter
                onClose={closeMaintenanceHub}
                onOpenItem={(id) => setSelectedItemId(id)}
              />
            )}
            {maintenanceTab === "search-index" && (
              <SearchIndexPanel onRefresh={refreshAfterScan} />
            )}
            {maintenanceTab === "undo" && (
              <UndoHistoryPanel onClose={closeMaintenanceHub} onChanged={refreshAfterScan} onToast={toast} />
            )}
            {maintenanceTab === "migration" && (
              <LibraryMigrationPanel onClose={closeMaintenanceHub} onChanged={refreshAfterScan} />
            )}
          </Suspense>
        </ToolHub>
      )}
      {loadoutOpen && (
        <div className="backdrop" style={workbenchOpen ? { display: "none" } : undefined} onClick={() => setLoadoutOpen(false)}>
          <div className="drawer" role="dialog" aria-label={tc2("app.loadoutTitle")} onClick={(e) => e.stopPropagation()}>
            <div className="drawer-head">
              <h3>{tc2("app.loadoutTitle")}</h3>
              <select
                aria-label={tc2("app.loadoutAvatarAria")}
                value={loadoutAvatarId ?? ""}
                onChange={(e) => setLoadoutAvatarId(e.target.value === "" ? null : Number(e.target.value))}
              >
                <option value="">{tc2("app.selectAvatar")}</option>
                {avatars.map((avatar) => <option key={avatar.id} value={avatar.id}>{avatar.name}</option>)}
              </select>
              <span className="spacer" />
              <button className="btn" data-dialog-close onClick={() => setLoadoutOpen(false)}>{t("common.close")}</button>
            </div>
            <div className="drawer-body" style={{ gridTemplateColumns: "1fr" }}>
              <div className="left" style={{ borderRight: "none" }}>
                {loadoutAvatarId === null ? (
                  <div className="hint">{avatarsLoading ? tc2("app.loadingAvatars") : avatars.length ? tc2("app.loadoutPickHint") : tc2("app.noAvatars")}</div>
                ) : (
                  <Suspense fallback={<div className="pane-body"><Spinner /></div>}>
                    <LoadoutPanel
                      key={loadoutAvatarId}
                      avatarId={loadoutAvatarId}
                      active={!workbenchOpen}
                      projects={projects}
                      onRegisterCurrentProject={registerCurrentProject}
                      onToast={toast}
                      onChanged={() => { loadAvatars(); loadItems(); }}
                      onOpenItem={(id) => { setLoadoutOpen(false); setSelectedItemId(id); }}
                      onOpenWorkbench={(scope) => { setWorkbenchLoadout(scope); setWorkbenchOpen(true); }}
                    />
                  </Suspense>
                )}
              </div>
            </div>
          </div>
        </div>
      )}
      {selectedItemId !== null && (
        <Suspense fallback={<div className="pane-body"><Spinner /></div>}>
          <ItemDetail
            key={"item-detail:" + selectedItemId}
            hidden={workbenchOpen}
            currentUnityProjectPath={currentEditor?.projectPath}
            onLocateInUnity={locateItemInUnity}
            itemId={selectedItemId} avatars={avatars} projects={projects} onClose={closeItemDetail}
            galleryRevision={detailGalleryJobId}
            refreshKey={undoVersion}
            onChanged={refreshAfterItemChange} onToast={toast} importedIds={importedIds} onMarkImported={markImported}
            onOpenItem={setSelectedItemId}
            prevItemId={prevItemId}
            nextItemId={nextItemId}
            itemPosition={selectedItemPosition}
            onOpenWorkbench={(focus) => { setWorkbenchFocus(focus); setWorkbenchOpen(true); }}
            selectedAvatarId={effAvatarIds.length === 1 ? effAvatarIds[0] : null}
            onAvatarRegistered={() => { loadAvatars(); }}
          />
        </Suspense>
      )}

      {workbenchOpen && (
        <Suspense fallback={<div className="pane-body"><Spinner /></div>}>
          <AvatarWorkbench
            key={"workbench:" + (workbenchLoadout ? "loadout:" + workbenchLoadout.id : (workbenchFocus?.itemId ?? "library"))}
            focus={workbenchFocus}
            loadout={workbenchLoadout}
            projects={projects}
            unity={unity}
            initialAvatarId={effAvatarIds.length === 1 ? effAvatarIds[0] : null}
            onClose={() => { setWorkbenchOpen(false); setWorkbenchFocus(null); setWorkbenchLoadout(null); }}
            onToast={toast}
          />
        </Suspense>
      )}

      {cardLightbox && (
        <Suspense fallback={null}>
          <ImageLightbox
            title={cardLightbox.title}
            slides={cardLightbox.slides}
            loadingMore={cardLightbox.loadingMore}
            onClose={() => { cardLightboxSeq.current++; setCardLightbox(null); }}
          />
        </Suspense>
      )}

      <ToastHost toasts={toasts} onClose={dismissToast} />
    </div>
  );
}

