import { lazy, Suspense, useCallback, useEffect, useMemo, useRef, useState, type KeyboardEvent as ReactKeyboardEvent } from "react";
import type { AvatarMatch, CategoryNode, JobRow, LibraryRootRow, TagRow, UnitySelectionSource } from "@core/contracts";
import {
  apiMode, categoryApiMessage, checkAppUpdate, describeError, getCategories, getCategoryCounts, getHealth,
  listAvatars, listItems, listJobs, listProjects, listRoots, listTags, locateItemInUnity,
  onModeChange, patchItem, recordImport, registerProject, retryConnect, unityStatus, jobAction as apiJobAction,
  type ProjectRow,
} from "./api";
import type { AvatarCard, CategoryCounts, CategoryStats, HealthResponse, ItemCardWeb, ItemsResponse, UpdateCheckResponse, ViewMode } from "./types";
import { formatBytes, formatDate, parseAtQuery, resolveAvatarNames } from "./util";
import { AvatarRail } from "./components/AvatarRail";
import { CategoryManager } from "./components/CategoryManager";
import { SearchBar } from "./components/SearchBar";
import { SearchTools } from "./components/SearchTools";
import { VirtualSearchResults } from "./components/VirtualSearchResults";
import { EMPTY_FILTERS, clearFilters, pushEscLayer, dropEscLayer, isTopEscLayer, type FilterState } from "./ui-state";
import { ItemCardView } from "./components/ItemCardView";
import { UnitySelectionLookup } from "./components/UnitySelectionLookup";
import { ProjectInventoryPanel } from "./components/ProjectInventoryPanel";
import { ProjectTimeline } from "./components/ProjectTimeline";
import { AvatarHealthPanel } from "./components/AvatarHealthPanel";
import { LibraryHealthPanel } from "./components/LibraryHealthPanel";
import { LibraryMigrationPanel } from "./components/LibraryMigrationPanel";
import { BoothUpdateCenter } from "./components/BoothUpdateCenter";
import { UndoHistoryPanel } from "./components/UndoHistoryPanel";
import { isOwnershipGalleryJob, JobsPanel } from "./components/JobsPanel";
import { ImportPanel } from "./components/ImportPanel";
import { GlobalDrop } from "./global-drop";
import type { ExternalBatch } from "./file-intake";
import { DuplicatesPanel } from "./components/DuplicatesPanel";
import type { WorkbenchFocus } from "./workbench-focus";
import type { LoadoutWorkbenchScope } from "./loadout-workbench";
import { ScanPreviewPanel } from "./components/ScanPreviewPanel";
import { LoadoutPanel } from "./components/LoadoutPanel";
import { CleanupPanel } from "./components/CleanupPanel";
import { CategoryBatchBar } from "./components/CategoryBatchBar";
import { Spinner, ToastHost, useDebounced, type Toast } from "./components/ui";
import { useDialogKeyboard } from "./use-dialog-keyboard";
import { useUnityLiveStatus } from "./use-unity-live-status";

const IMPORTED_KEY = "av.importedItems";
const ItemDetail = lazy(() => import("./components/ItemDetail").then((module) => ({ default: module.ItemDetail })));
const AvatarWorkbench = lazy(() => import("./components/AvatarWorkbench").then((module) => ({ default: module.AvatarWorkbench })));
const SettingsPanel = lazy(() => import("./components/SettingsPanel").then((module) => ({ default: module.SettingsPanel })));
const SafeCleanupPanel = lazy(() => import("./components/SafeCleanupPanel").then((module) => ({ default: module.SafeCleanupPanel })));
const HOME_SEARCH_KEY = "av.homeSearch";
type HomeSearch = { text: string; filters: FilterState; selectedAvatarIds: number[]; avatarMatch: AvatarMatch; ownedOnly: boolean };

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
  const [savedHome, setSavedHome] = useState<HomeSearch | null>(readHomeSearch);
  const [mode, setMode] = useState<ViewMode>(apiMode());
  const unity = useUnityLiveStatus(mode === "live");
  const currentEditor = unity.status?.ok ? unity.status.editor : undefined;
  const unityPhase = currentEditor?.isCompiling ? "编译中" : currentEditor?.isPlaying ? "运行中" : "";
  const [toasts, setToasts] = useState<Toast[]>([]);
  const toastSeq = useRef(1);
  const toast = useCallback((kind: "ok" | "bad" | "info", text: string) => {
    const id = toastSeq.current++;
    setToasts((t) => [...t.slice(-4), { id, kind, text }]);
    setTimeout(() => setToasts((t) => t.filter((x) => x.id !== id)), kind === "bad" ? 9000 : 4500);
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
  const [searchInfo, setSearchInfo] = useState<ItemsResponse["search"]>();
  const [selectedAvatarIds, setSelectedAvatarIds] = useState<number[]>(() => savedHome?.selectedAvatarIds ?? []);
  const [avatarMatch, setAvatarMatch] = useState<AvatarMatch>(() => savedHome?.avatarMatch ?? "any");
  const [ownedOnly, setOwnedOnly] = useState(() => savedHome?.ownedOnly ?? false);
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
  const [unityLookupOpen, setUnityLookupOpen] = useState(false);
  const [inventoryOpen, setInventoryOpen] = useState(false);
  const [projectTimelineOpen, setProjectTimelineOpen] = useState(false);
  const [avatarHealthOpen, setAvatarHealthOpen] = useState(false);
  const closeInventory = useCallback(() => setInventoryOpen(false), []);
  const [libraryHealthOpen, setLibraryHealthOpen] = useState(false);
  const closeLibraryHealth = useCallback(() => setLibraryHealthOpen(false), []);
  const [safeCleanupOpen, setSafeCleanupOpen] = useState(false);
  const closeSafeCleanup = useCallback(() => setSafeCleanupOpen(false), []);
  const [libraryMigrationOpen, setLibraryMigrationOpen] = useState(false);
  const [boothUpdatesOpen, setBoothUpdatesOpen] = useState(false);
  const [undoHistoryOpen, setUndoHistoryOpen] = useState(false);
  const closeUndoHistory = useCallback(() => setUndoHistoryOpen(false), []);
  const [unitySource, setUnitySource] = useState<UnitySelectionSource | null>(null);
  const openUnitySource = useCallback((source: UnitySelectionSource) => {
    setUnityLookupOpen(false); setUnitySource(source); setSelectedItemId(source.itemId);
  }, []);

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
  /** 库级「查重」面板开关。 */
  const [dupPanel, setDupPanel] = useState(false);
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
  /** 整理待办面板（cleanup-todos §7.1：更多工具 → 整理待办）。 */
  const [cleanupOpen, setCleanupOpen] = useState(false);
  const [cleanupItemOpen, setCleanupItemOpen] = useState(false);
  const [cleanupRefreshKey, setCleanupRefreshKey] = useState(0);
  const closeItemDetail = () => {
    setSelectedItemId(null);
    setUnitySource(null);
    if (cleanupItemOpen) {
      setCleanupItemOpen(false);
      setCleanupRefreshKey((key) => key + 1);
    }
  };
  /** 搭配清单面板（avatar-loadouts §7.2：头像轨「搭配」入口，按选中模型打开）。 */
  const [loadoutOpen, setLoadoutOpen] = useState(false);
  const [loadoutAvatarId, setLoadoutAvatarId] = useState<number | null>(null);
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
  const closeUnityLookup = useCallback(() => {
    setUnityLookupOpen(false);
    moreToolsRef.current?.querySelector("summary")?.focus();
  }, []);
  /** 中栏顶条实测高度：侧栏从这里向下展开，不写死像素。 */
  const mainHeadRef = useRef<HTMLDivElement | null>(null);
  const [sideTop, setSideTop] = useState(47);
  /** 检查更新：正在请求 / 有更新时的面板数据（无更新只 toast，不弹面板）。 */
  const [updateBusy, setUpdateBusy] = useState(false);
  const [updateInfo, setUpdateInfo] = useState<UpdateCheckResponse | null>(null);

  useEffect(() => {
    try { const raw = localStorage.getItem(IMPORTED_KEY); if (raw) setImportedIds(JSON.parse(raw) as number[]); } catch { /* 忽略 */ }
    return onModeChange((m) => { setMode(m); toast("info", m === "mock" ? "API 不可达，已切到内置 mock 数据（每 4 秒自动重连）" : "已连回后端，数据已刷新"); });
  }, [toast]);

  const persistImported = useCallback((ids: number[]) => {
    setImportedIds(ids);
    try { localStorage.setItem(IMPORTED_KEY, JSON.stringify(ids)); } catch { /* 忽略 */ }
  }, []);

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
      .catch((e) => { setCategories([]); setCatStats(null); setCatErr(categoryApiMessage(e, "加载分类")); });
  }, []);

  const loadProjects = useCallback(async () => {
    const { projects } = await listProjects();
    setProjects(projects);
  }, []);

  const registerCurrentProject = useCallback(async () => {
    const status = await unityStatus();
    const path = status.ok ? status.editor?.projectPath?.trim() : "";
    if (!path) throw new Error("请先打开目标 Unity 工程并连接 MCP for Unity");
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

  // 启动后**静默**检查一次更新：有更新才弹面板，失败/已是最新都不打扰（离线可用性优先）。
  // 依赖 mode：内置 mock 模式下后端不可达，等切回 live 再试。
  useEffect(() => {
    if (mode !== "live") return;
    let alive = true;
    checkAppUpdate(false)
      .then((r) => { if (alive && r.ok && r.hasUpdate) setUpdateInfo(r); })
      .catch(() => { /* 静默 */ });
    return () => { alive = false; };
  }, [mode]);

  const doCheckUpdate = useCallback(() => {
    if (updateBusy) return;
    setUpdateBusy(true);
    checkAppUpdate(true)
      .then((r) => {
        if (!r.ok) { toast("bad", "检查更新失败：" + (r.error ?? "未知原因")); return; }
        if (r.hasUpdate) { setUpdateInfo(r); return; }
        toast("ok", "已是最新（v" + r.current + "）");
      })
      .catch((e) => toast("bad", "检查更新失败：" + describeError(e)))
      .finally(() => setUpdateBusy(false));
  }, [updateBusy, toast]);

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
    site: filters.site, status: filters.status,
    container: filters.container,
    composition: filters.composition, component: filters.component,
    favoriteOnly: filters.favoriteOnly || undefined,
    imported: (filters.imported === "any" ? undefined : filters.imported === "yes" ? 1 : 0) as 1 | 0 | undefined,
  }), [searchText, scopedAvatars.join(","), avatarMatch, ownedOnly, filters.site, filters.status, filters.container, filters.favoriteOnly, filters.imported, filters.composition, filters.component]);
  const searchScope = useMemo(() => ({
    ...commonQuery, categoryIds: catQuery.categoryIds, uncategorized: catQuery.uncategorized || undefined,
    pendingCategory: filters.pendingCategory || undefined,
  }), [commonQuery, catQuery, filters.pendingCategory]);
  const searchGlobally = useCallback(() => {
    setSelectedAvatarIds([]);
    setFilters((current) => ({ ...current, catTop: "", catSub: "" }));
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
    toast("info", "筛选已变化，已清空批量选择");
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

  const jobsPollPending = useRef(false);
  const pollJobs = useCallback(() => {
    if (jobsPollPending.current) return;
    jobsPollPending.current = true;
    listJobs(undefined, 50).then(({ jobs: next }) => {
      setJobs((current) => JSON.stringify(current) === JSON.stringify(next) ? current : next);
    }).catch(() => { /* Preserve the current list during a transient polling failure. */ })
      .finally(() => { jobsPollPending.current = false; });
  }, []);
  useEffect(() => {
    if (!jobsAuto || avatarHealthOpen) return;
    const t = setInterval(() => {
      if (document.visibilityState === "visible") pollJobs();
    }, 3000);
    return () => clearInterval(t);
  }, [jobsAuto, avatarHealthOpen, mode, pollJobs]);

  // 作业结束与窗口重新可见时同步已加载的卡片。
  const busyJobs = useMemo(() => jobs.filter((j) => !["done", "failed", "cancelled", "abandoned"].includes(j.state)).length, [jobs]);
  const refreshAfterOwnership = useCallback(() => {
    refreshAfterScan();
    pollJobs();
  }, [refreshAfterScan, pollJobs]);
  const completedGalleryJobs = useMemo(() => jobs.filter((job) => job.state === "done" && isOwnershipGalleryJob(job)), [jobs]);
  const detailGalleryJobId = completedGalleryJobs.find((job) => job.item_id === selectedItemId)?.id;
  const seenGalleryJobs = useRef(new Set<number>());
  const prevBusy = useRef(0);
  useEffect(() => {
    const galleryCompleted = completedGalleryJobs.some((job) => !seenGalleryJobs.current.has(job.id));
    if (galleryCompleted || (prevBusy.current > 0 && busyJobs === 0)) void refreshLoadedItems();
    seenGalleryJobs.current = new Set(completedGalleryJobs.map((job) => job.id));
    prevBusy.current = busyJobs;
  }, [busyJobs, completedGalleryJobs, refreshLoadedItems]);

  const refreshOnLibraryFocus = useRef(false);
  useEffect(() => {
    const refresh = () => {
      if (document.visibilityState !== "visible") return;
      if (avatarHealthOpen) {
        refreshOnLibraryFocus.current = true;
        return;
      }
      refreshOnLibraryFocus.current = false;
      void refreshLoadedItems();
      pollJobs();
    };
    if (!avatarHealthOpen && refreshOnLibraryFocus.current) refresh();
    const onVisible = () => { if (document.visibilityState === "visible") refresh(); };
    window.addEventListener("focus", refresh);
    document.addEventListener("visibilitychange", onVisible);
    return () => { window.removeEventListener("focus", refresh); document.removeEventListener("visibilitychange", onVisible); };
  }, [refreshLoadedItems, mode, pollJobs, avatarHealthOpen]);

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

  const toggleAvatar = (id: number) => setSelectedAvatarIds((s) => (s.includes(id) ? s.filter((x) => x !== id) : [...s, id]));

  const removeAtName = (name: string) => {
    const re = new RegExp("@(\"|')?" + name.replace(/[.*+?^${}()|[\]\\]/g, "\\$&") + "(\"|')?", "i");
    setText((t) => t.replace(re, "").replace(/\s+/g, " ").trim());
    const hit = resolved.ids.find((id) => avatars.find((a) => a.id === id)?.name === name);
    if (hit) setSelectedAvatarIds((s) => s.filter((x) => x !== hit));
  };

  const toggleFavorite = useCallback((item: ItemCardWeb) => {
    patchItem(item.id, { favorite: item.favorite ? 0 : 1 })
      .then(() => { loadItems(); toast("ok", item.favorite ? "已取消收藏" : "已收藏"); })
      .catch((e) => toast("bad", describeError(e)));
  }, [loadItems, toast]);

  const doJobAction = async (id: number, action: "pause" | "resume" | "cancel" | "retry" | "abandon"): Promise<string> => {
    const r = await apiJobAction(id, action);
    const job: Partial<JobRow> = r.job ?? {};
    // 服务端可能返回裸 JobRow（实测）或 {job}；两者都容错，形状异常时回拉列表
    if (typeof job.id === "number" && typeof job.state === "string") {
      setJobs((js) => js.map((j) => (j.id === id ? (job as JobRow) : j)));
    } else {
      loadJobs();
    }
    return "作业 #" + id + " " + action + " → " + (job.state ?? "已提交") +
      (typeof job.attempts === "number" ? "（attempts=" + job.attempts + "）" : "");
  };

  const markImported = (itemId: number, projectId: number) => {
    recordImport(projectId, itemId)
      .then(() => { persistImported([...new Set([...importedIds, itemId])]); toast("ok", "已登记导入：item #" + itemId + " → project #" + projectId); })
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
  const modalOpen = selectedItemId !== null || workbenchOpen || managerOpen || dupPanel
    || previewPanel || settingsPanel || cleanupOpen || loadoutOpen || libraryHealthOpen || undoHistoryOpen
    || unityLookupOpen || inventoryOpen || projectTimelineOpen || avatarHealthOpen || libraryMigrationOpen || boothUpdatesOpen || safeCleanupOpen || !!updateInfo;
  useEffect(() => {
    if (!modalOpen) return;
    pushEscLayer("foreground-modal");
    return () => { dropEscLayer("foreground-modal"); };
  }, [modalOpen]);
  useEffect(() => {
    if (!modalOpen) return;
    const onEscape = (event: KeyboardEvent) => {
      if (event.key !== "Escape" || !isTopEscLayer("foreground-modal")) return;
      if (boothUpdatesOpen) setBoothUpdatesOpen(false);
      else if (libraryMigrationOpen) setLibraryMigrationOpen(false);
      else return;
      event.stopImmediatePropagation();
    };
    document.addEventListener("keydown", onEscape);
    return () => document.removeEventListener("keydown", onEscape);
  }, [modalOpen, boothUpdatesOpen, libraryMigrationOpen]);
  // 「清空全部」：搜索词 + 头像选择 + 全部筛选条件一起清；与只清筛选的按钮语义分开。
  const clearAll = useCallback(() => {
    setFilters(clearFilters(filters));
    setText("");
    setSelectedAvatarIds([]);
  }, [filters]);

  const saveHomeSearch = () => {
    const value: HomeSearch = { text, filters: { ...filters }, selectedAvatarIds: [...selectedAvatarIds], avatarMatch, ownedOnly };
    try { localStorage.setItem(HOME_SEARCH_KEY, JSON.stringify(value)); setSavedHome(value); toast("ok", "已保存为首页搜索。"); }
    catch { toast("bad", "无法在此浏览器中保存首页搜索。"); }
  };
  const applyHomeSearch = () => {
    if (!savedHome) return;
    setText(savedHome.text); setFilters(savedHome.filters); setSelectedAvatarIds(savedHome.selectedAvatarIds);
    setAvatarMatch(savedHome.avatarMatch); setOwnedOnly(savedHome.ownedOnly);
  };

  const openLoadouts = useCallback(() => {
    setLoadoutAvatarId(effAvatarIds.length === 1 ? effAvatarIds[0] : null);
    setLoadoutOpen(true);
  }, [effAvatarIds]);

  const counts = health?.counts;
  const inFlight = jobs.filter((j) => ["queued", "resolving", "fetching", "materializing", "indexing", "matching", "releasing", "releasing_done"].includes(j.state)).length;

  return (
    <div className="app">
      <div className="col rail" inert={avatarHealthOpen}>
        <div className="brand">
          <span className="logo">AV</span>
          <span style={{ minWidth: 0 }}>
            <div className="t">AssetVault</div>
            <div className="s">
              {mode === "live" ? "后端 " + (typeof location !== "undefined" ? location.host : "") : "内置 mock 数据 · 正在重连"}
              {counts && typeof counts.items === "number" ? " · " + counts.items + " 条目 / " + counts.assets + " 资产" : ""}
            </div>
          </span>
          <span className="spacer" />
          <span className={"mode-pill " + mode}>{mode === "live" ? "LIVE" : "MOCK"}</span>

        </div>
        <AvatarRail
          avatars={avatars} loading={avatarsLoading} selected={effAvatarIds} onToggle={toggleAvatar}
          onClear={() => { setSelectedAvatarIds([]); setText((t) => t.replace(/@(?:"[^"]+"|'[^']+'|[^\s@]+)/g, "").replace(/\s+/g, " ").trim()); }}
          ownedOnly={ownedOnly} onOwnedOnly={setOwnedOnly} match={avatarMatch} onMatch={setAvatarMatch} hits={total}
          onOpenLoadouts={openLoadouts}
            onAliasesChanged={loadAvatars}
        />
      </div>

      <div className="col" inert={avatarHealthOpen}>
        <div className="main-head" ref={mainHeadRef}>
          <h1>素材库</h1>
          <span className={"badge unity-live-status " + (currentEditor ? "ok" : "muted")} role="status"
            title={currentEditor
              ? [currentEditor.projectPath, currentEditor.unityVersion, currentEditor.scenePath].filter(Boolean).join("\n")
              : unity.status?.error || "打开 Unity 工程并连接 MCP for Unity"}>
            {currentEditor
              ? ["Unity", currentEditor.projectName || currentEditor.projectPath, unityPhase].filter(Boolean).join(" · ")
              : unity.checking ? "正在检测 Unity…" : "Unity 未连接"}
          </span>
          <span className="spacer" />
          <div className="main-actions">
            <button
              className="btn tiny"
              title="Avatar 素材工作台：按 Avatar 看素材证据与打包策略，勾选进导入清单，生成导入计划并跟踪每单元状态"
              onClick={() => { setWorkbenchFocus(null); setWorkbenchOpen(true); }}
            >素材工作台</button>
            <details className="more-tools" ref={moreToolsRef} open={moreToolsOpen} onKeyDown={navigateTools}
              onToggle={(e) => setMoreToolsOpen(e.currentTarget.open)}>
              <summary className="btn tiny" aria-haspopup="menu" aria-expanded={moreToolsOpen} title="工具与设置">更多工具 ▾</summary>
              <div className="more-menu" role="menu">
                <div role="group" aria-label="库维护">
                  <div className="more-menu-label" aria-hidden="true">库维护</div>
                  <button role="menuitem" onClick={() => { closeMoreTools(); setLibraryHealthOpen(true); }}>素材库体检</button>
                  <button role="menuitem" onClick={() => { closeMoreTools(); setLibraryMigrationOpen(true); }}>迁移素材库</button>
                  <button role="menuitem" onClick={() => { closeMoreTools(); setBoothUpdatesOpen(true); }}>BOOTH 更新中心</button>
                  <button role="menuitem" onClick={() => { closeMoreTools(); setUndoHistoryOpen(true); }}>撤销记录</button>
                  <button role="menuitem" onClick={() => { closeMoreTools(); openScanPanel(); }}>扫描库</button>
                  <button role="menuitem" onClick={() => { closeMoreTools(); setDupPanel(true); }}>库级查重</button>
                </div>
                <div role="group" aria-label="Unity">
                  <div className="more-menu-label" aria-hidden="true">Unity</div>
                  <button role="menuitem" onClick={() => { closeMoreTools(); setUnityLookupOpen(true); }}>查选中项</button>
                  <button role="menuitem" onClick={() => { closeMoreTools(); setInventoryOpen(true); }}>工程素材清单</button>
                  <button role="menuitem" onClick={() => { closeMoreTools(); setProjectTimelineOpen(true); }}>Unity 工程时间机器</button>
                  <button role="menuitem" onClick={() => { closeMoreTools(); setAvatarHealthOpen(true); }}>Avatar 健康与性能诊断</button>
                </div>
                <div role="group" aria-label="素材整理">
                  <div className="more-menu-label" aria-hidden="true">素材整理</div>
                  <button role="menuitem" onClick={() => { closeMoreTools(); setCleanupOpen(true); }}>整理待办</button>
                  <button role="menuitem" disabled={mode === "mock"} onClick={() => { closeMoreTools(); setSafeCleanupOpen(true); }}>安全清理</button>
                  <button role="menuitem" onClick={() => { closeMoreTools(); setManagerOpen(true); }}>分类与标签</button>
                </div>
                <div role="group" aria-label="应用">
                  <div className="more-menu-label" aria-hidden="true">应用</div>
                  <button role="menuitem" onClick={() => { closeMoreTools(); setSettingsPanel(true); }}>设置</button>
                  <button role="menuitem" onClick={() => { closeMoreTools(); refreshLibrary(); }}>全部刷新</button>
                  {mode === "mock" && (
                    <button role="menuitem" onClick={() => { closeMoreTools(); void retryConnect().then((m) => { if (m === "mock") toast("bad", "还是连不上后端，继续每 4 秒重试…"); }); }}>重连</button>
                  )}
                </div>
              </div>
            </details>
          </div>
          {!selectMode && <button className="btn tiny" onClick={() => { clearBatchSelection(); setSelectMode(true); }}>批量分类</button>}
          <button
            ref={sideToggleRef}
            type="button"
            className={"btn side-toggle" + (sideOpen ? " on" : "")}
            aria-expanded={sideOpen}
            aria-controls="side-panel"
            onClick={() => setSideOpen((v) => !v)}
            title="打开/收起导入与作业侧栏（不丢当前筛选与头像选择）"
          >
            导入 / 作业 <span className="badge muted" title="进行中的作业数">{inFlight}</span>
            <span className="hint">{inFlight ? "进行中" : "空闲"}</span>
          </button>
        </div>
        <SearchBar
          text={text} onText={setText} filters={filters} onFilters={setFilters}
          atAvatars={mode === "mock" ? parsed.avatars : []} unresolved={mode === "mock" ? resolved.unresolved : []} onRemoveAt={removeAtName}
          searchSuggestions={mode === "live"}
          loading={itemsLoading} total={total}
          categories={categories} catCounts={catCounts}
          countsScope={catCounts ? "filtered" : "global"} catErr={catErr}
          avatarCount={effAvatarIds.length} onClearAll={clearAll}
          homeSearchActions={<>
            {savedHome && <button type="button" className="btn tiny" onClick={applyHomeSearch}>恢复首页搜索</button>}
            <button type="button" className="btn tiny" onClick={saveHomeSearch}>{savedHome ? "更新首页搜索" : "保存为首页搜索"}</button>
          </>}
        />
        {mode === "live" && <SearchTools text={text} query={searchScope} result={itemsScope === queryScope ? searchInfo : undefined}
          loading={itemsLoading || !!itemsErr || text !== debounced} total={total} onText={setText}
          listView={searchListView} onListView={setSearchListView} onGlobal={searchGlobally} onRefresh={refreshAfterScan} />}
        {selectMode && (
          <CategoryBatchBar
            selectedIds={selectedIds}
            uncategorizedIds={uncategorizedSelected}
            categories={categories}
            catErr={catErr}
            onClearSelection={clearBatchSelection}
            onExitSelectMode={() => { setSelectMode(false); clearBatchSelection(); }}
            onToast={toast}
            onDone={(failedIds) => {
              refreshCategoryResults.current.loadItems();
              refreshCategoryResults.current.loadCounts();
              loadCategories();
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
              当前条件没有匹配的素材
              <div className="hint" style={{ marginTop: "6px" }}>{mode === "mock" ? "当前是内置 mock 数据（后端不可达）：左栏「更多工具 → 重连」，或等它每 4 秒自动重连。" : "可检查条件标签，或查看搜索建议和索引状态。"}</div>
            </div>
          )}
          {itemsLoading && !shownItems.length && <div className="empty"><Spinner /> 载入条目…</div>}
          {(!selectMode || batchReady) && <VirtualSearchResults items={shownItems} list={searchListView} render={(it) => (
              <ItemCardView
                key={it.id} item={it} onOpen={setSelectedItemId} onToggleFavorite={toggleFavorite}
                imported={importedIds.includes(it.id) || filters.imported === "yes"}
                selectMode={selectMode} selected={selectedIds.includes(it.id)} onToggleSelect={toggleSelect}
                tagColors={tagColors} searchText={searchText}
              />
            )} />}
          {selectMode && !batchReady && !itemsErr && <div className="empty"><Spinner /> 加载当前筛选的素材…</div>}
          {shownItems.length < total && (
            <div ref={sentinelRef} style={{ display: "flex", justifyContent: "center", padding: "2px 12px 14px" }}>
              <button className="btn tiny" disabled={loadingMore} onClick={loadMore}>
                {loadingMore ? "载入中…" : "加载更多（还有 " + (total - shownItems.length) + " 条）"}
              </button>
            </div>
          )}
          {shownItems.length > 0 && (
            <div className="hint" style={{ padding: "0 12px 16px" }}>
              已加载 {shownItems.length} / {total} 条 · 排序 {filters.sort} · {jobsAuto ? "作业自动刷新中" : "作业自动刷新已关"}
              {shownItems.length < total ? " · 滚动到底自动加载" : ""}
            </div>
          )}
        </div>
      </div>

      <aside
        id="side-panel"
        inert={avatarHealthOpen}
        className={"side-panel" + (sideOpen ? " open" : "")}
        aria-hidden={!sideOpen}
        aria-label="导入与作业侧栏"
        style={{ top: sideTop }}
      >
        <div className="pane-head" style={{ gap: "6px" }}>
          <div className="seg">
            <button className={sideTab === "import" ? "on" : ""} onClick={() => setSideTab("import")}>导入</button>
            <button className={sideTab === "jobs" ? "on" : ""} onClick={() => setSideTab("jobs")}>作业 {inFlight ? "(" + inFlight + ")" : ""}</button>
          </div>
          <span className="spacer" />
          <button className="btn tiny" onClick={refreshLibrary}>全部刷新</button>
          <button className="btn tiny" onClick={closeSide} title="收起侧栏（Esc）" aria-label="收起侧栏">收起</button>
        </div>
        {/* H2：两个面板都常驻，切 tab 只切 display——切到「作业」再回来，草稿/预检卡/勾选/在飞门都还在。 */}
        <div style={{ display: sideTab === "import" ? "flex" : "none", flexDirection: "column", flex: 1, minHeight: 0 }}>
          <ImportPanel roots={roots} onToast={toast} onJobsChanged={loadJobs} onDataChanged={() => { loadItems(); loadMeta(); }} mode={mode} onOpenItem={setSelectedItemId} onOpenScan={() => openScanPanel()}
            externalBatches={externalBatches} onExternalPathsConsumed={(id) => setExternalBatches((prev) => prev.filter((b) => b.id !== id))} />
        </div>
        <div style={{ display: sideTab === "jobs" ? "flex" : "none", flexDirection: "column", flex: 1, minHeight: 0 }}>
          <JobsPanel jobs={jobs} loading={jobsLoading} auto={jobsAuto} onAuto={setJobsAuto} onRefresh={loadJobs} onAction={doJobAction} onToast={toast} />
        </div>
      </aside>

      {/* App 级单例：任意页拖入/粘贴都走同一入口（G1 C4）。 */}
      <GlobalDrop
        onPaths={(paths) => {
          // F8/N2：追加带 id 的批次而不是替换（连续拖入不丢 A）；并切到「导入」tab + 打开侧栏。
          const id = ++batchSeq.current;
          setExternalBatches((prev) => [...prev, { id, paths }]);
          setSideTab("import");
          setSideOpen(true);
        }}
        onToast={toast}
      />

      {/* 有更新才弹的居中面板：当前版本 → 最新版本 + Release 链接 + notes 前 500 字 + 资产文件名/大小 */}
      {updateInfo && (
        <div className="backdrop app-update-backdrop" onClick={() => setUpdateInfo(null)}>
          <div className="drawer update-panel" role="dialog" aria-label="发现新版本" onClick={(e) => e.stopPropagation()}>
            <div className="drawer-head">
              <h3>发现新版本</h3>
              {updateInfo.fromCache && <span className="badge muted" title="6 小时内已检查过，本次直接读缓存">缓存</span>}
              <span className="spacer" />
              <button className="btn" data-dialog-close onClick={() => setUpdateInfo(null)}>关闭</button>
            </div>
            <div className="update-body">
              <div className="update-vers">
                <span className="mono">v{updateInfo.current}</span>
                <span className="update-arrow">→</span>
                <span className="mono update-latest">v{updateInfo.latest}</span>
              </div>
              <div className="hint">
                {updateInfo.publishedAt ? "发布于 " + formatDate(updateInfo.publishedAt) : "发布时间未知"}
                {updateInfo.assetName ? " · 资产 " + updateInfo.assetName + (updateInfo.assetSize ? "（" + formatBytes(updateInfo.assetSize) + "）" : "") : ""}
              </div>
              {updateInfo.notes ? (
                <div className="pre">{updateInfo.notes.slice(0, 500)}</div>
              ) : (
                <div className="hint">这个 Release 没有写说明。</div>
              )}
              <div className="row">
                {updateInfo.url && (
                  <a className="btn tiny" href={updateInfo.url} target="_blank" rel="noreferrer">打开 Release 页面</a>
                )}
                <span className="spacer" />
                <button className="btn tiny" disabled={updateBusy} onClick={doCheckUpdate}>{updateBusy ? "检查中…" : "再检查一次"}</button>
              </div>
            </div>
          </div>
        </div>
      )}

      {managerOpen && (
        <CategoryManager
          categories={categories} catStats={catStats} catErr={catErr} tags={tags}
          onClose={() => setManagerOpen(false)}
          onToast={toast}
          onChanged={() => { loadCategories(); loadItems(); loadCounts(); loadMeta(); }}
        />
      )}

      {/* 查重面板先渲染：点条目打开详情时，详情（后渲染、同 z-index）盖在它上面，关掉详情即回到面板 */}
      {settingsPanel && (
        <Suspense fallback={<div className="pane-body"><Spinner /></div>}>
          <SettingsPanel hidden={previewPanel || !!updateInfo} onClose={() => setSettingsPanel(false)} onToast={toast} onChanged={() => { loadMeta(); loadItems(); void unity.refresh(); }}
            onOpenScan={openScanPanel} onCheckUpdate={doCheckUpdate} checkingUpdate={updateBusy} />
        </Suspense>
      )}
      {previewPanel && (
        <ScanPreviewPanel roots={roots} initialRootId={scanRootId} onJobsChanged={loadJobs} onClose={() => setPreviewPanel(false)} onToast={toast} onChanged={refreshAfterScan} />
      )}
      {dupPanel && (
        <DuplicatesPanel onClose={() => setDupPanel(false)} onOpenItem={setSelectedItemId} onToast={toast} />
      )}
      {cleanupOpen && (
        <div className="backdrop" hidden={cleanupItemOpen} onClick={() => setCleanupOpen(false)}>
          <div className="drawer" role="dialog" aria-label="整理待办" onClick={(e) => e.stopPropagation()}>
            <div className="drawer-head">
              <h3>整理待办</h3>
              <span className="spacer" />
              <button className="btn" data-dialog-close onClick={() => setCleanupOpen(false)}>关闭</button>
            </div>
            <div className="drawer-body" style={{ gridTemplateColumns: "1fr" }}>
              <div className="left" style={{ borderRight: "none" }}>
                <CleanupPanel refreshKey={cleanupRefreshKey} onOpenItem={(id) => { setCleanupItemOpen(true); setSelectedItemId(id); }} onToast={toast} />
              </div>
            </div>
          </div>
        </div>
      )}
      {loadoutOpen && (
        <div className="backdrop" style={workbenchOpen ? { display: "none" } : undefined} onClick={() => setLoadoutOpen(false)}>
          <div className="drawer" role="dialog" aria-label="搭配清单" onClick={(e) => e.stopPropagation()}>
            <div className="drawer-head">
              <h3>搭配清单</h3>
              <select
                aria-label="搭配模型"
                value={loadoutAvatarId ?? ""}
                onChange={(e) => setLoadoutAvatarId(e.target.value === "" ? null : Number(e.target.value))}
              >
                <option value="">选择模型</option>
                {avatars.map((avatar) => <option key={avatar.id} value={avatar.id}>{avatar.name}</option>)}
              </select>
              <span className="spacer" />
              <button className="btn" data-dialog-close onClick={() => setLoadoutOpen(false)}>关闭</button>
            </div>
            <div className="drawer-body" style={{ gridTemplateColumns: "1fr" }}>
              <div className="left" style={{ borderRight: "none" }}>
                {loadoutAvatarId === null ? (
                  <div className="hint">{avatarsLoading ? "正在读取模型…" : avatars.length ? "选择模型后即可查看搭配或新建清单。" : "还没有模型。"}</div>
                ) : (
                  <LoadoutPanel
                    key={loadoutAvatarId}
                    avatarId={loadoutAvatarId}
                    active={!workbenchOpen}
                    projects={projects}
                    onRegisterCurrentProject={registerCurrentProject}
                    onToast={toast}
                    onChanged={() => { loadAvatars(); loadItems(); }}
                    onOpenItem={(id) => { setLoadoutOpen(false); setUnitySource(null); setSelectedItemId(id); }}
                    onOpenWorkbench={(scope) => { setWorkbenchLoadout(scope); setWorkbenchOpen(true); }}
                  />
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
            onChanged={loadItems} onToast={toast} importedIds={importedIds} onMarkImported={markImported}
            onOpenItem={setSelectedItemId}
            onOpenWorkbench={(focus) => { setWorkbenchFocus(focus); setWorkbenchOpen(true); }}
            selectedAvatarId={effAvatarIds.length === 1 ? effAvatarIds[0] : null}
            onAvatarRegistered={() => { loadAvatars(); }}
            unitySource={unitySource?.itemId === selectedItemId ? unitySource : null}
          />
        </Suspense>
      )}

      {/* 保留来源窗口的状态，工作台打开时只显示工作台的遮罩。 */}
      {unityLookupOpen && <UnitySelectionLookup onClose={closeUnityLookup} onChoose={openUnitySource} />}
      {inventoryOpen && <ProjectInventoryPanel unity={unity} onClose={closeInventory} hidden={workbenchOpen}
        onRecover={(focus) => { setWorkbenchFocus(focus); setWorkbenchOpen(true); }} onOpenItem={(id) => {
        closeInventory(); setUnitySource(null); setSelectedItemId(id);
      }} />}

      {projectTimelineOpen && <ProjectTimeline projects={projects} onClose={() => setProjectTimelineOpen(false)}
        onRegisterCurrentProject={registerCurrentProject} onProjectsChanged={loadProjects} />}
      {avatarHealthOpen && <AvatarHealthPanel onClose={() => setAvatarHealthOpen(false)} />}
      {libraryHealthOpen && <LibraryHealthPanel onClose={closeLibraryHealth} onChanged={refreshAfterOwnership} onOpenScan={() => { closeLibraryHealth(); openScanPanel(); }} onOpenItem={(id) => {
        closeLibraryHealth(); setUnitySource(null); setSelectedItemId(id);
      }} />}
      {safeCleanupOpen && (
        <Suspense fallback={<div className="pane-body"><Spinner /></div>}>
          <SafeCleanupPanel roots={roots} onClose={closeSafeCleanup} onChanged={refreshAfterScan}
            onOpenItem={(id) => { closeSafeCleanup(); setUnitySource(null); setSelectedItemId(id); }} />
        </Suspense>
      )}

      {libraryMigrationOpen && <LibraryMigrationPanel onClose={() => setLibraryMigrationOpen(false)} onChanged={refreshAfterScan} />}
      {boothUpdatesOpen && <BoothUpdateCenter onClose={() => setBoothUpdatesOpen(false)} onOpenItem={(id) => {
        setBoothUpdatesOpen(false); setUnitySource(null); setSelectedItemId(id);
      }} />}
      {undoHistoryOpen && <UndoHistoryPanel onClose={closeUndoHistory} onChanged={refreshAfterScan} onToast={toast} />}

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

      <ToastHost toasts={toasts} onClose={(id) => setToasts((t) => t.filter((x) => x.id !== id))} />
    </div>
  );
}

