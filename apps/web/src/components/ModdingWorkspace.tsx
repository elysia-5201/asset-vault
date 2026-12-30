import { lazy, Suspense, useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState, type CSSProperties, type PointerEvent as ReactPointerEvent, type ReactNode } from "react";
import type { CategoryNode, UnitySelectionSource } from "@core/contracts";
import {
  addLoadoutItems,
  createLoadout,
  describeError,
  extractUnityAvatarLoadout,
  getInventoryItems,
  getItem,
  getUnitySelectedFolder,
  getUnitySelectionSources,
  listItems,
  mediaUrl,
  pingUnityAsset,
  translateItem,
  type ProjectRow,
  type UnityAvatarLoadoutExtractResult,
} from "../api";
import {
  getProjectTimelineJob,
  startProjectTimelineJob,
} from "../project-timeline-api";
import type { AvatarCard, ItemCardWeb, ItemDetailWeb, SearchExpandedTerm } from "../types";
import type { UnityLiveStatus } from "../use-unity-live-status";
import type { LoadoutWorkbenchScope } from "../loadout-workbench";
import type { WorkbenchFocus } from "../workbench-focus";
import { formatBytes } from "../util";
import {
  getTranslateTargetLabel, matchesTranslateTargetLang,
  shouldShowTranslatedSubtitle, useI18n,
} from "../i18n";
import { tWorkbench, useWorkbenchT } from "../i18n/modules/workbench";
import { ArchiveView } from "./ArchiveView";
import { Badge, SITE_LABEL, Spinner, type ToastAction } from "./ui";
import { useDebounced } from "./ui";
import { SearchExpandedHint } from "./SearchBar";

const AvatarWorkbench = lazy(() => import("./AvatarWorkbench").then((m) => ({ default: m.AvatarWorkbench })));
const UnitySelectionLookup = lazy(() => import("./UnitySelectionLookup").then((m) => ({ default: m.UnitySelectionLookup })));
const ProjectTimeline = lazy(() => import("./ProjectTimeline").then((m) => ({ default: m.ProjectTimeline })));
const ProjectInventoryPanel = lazy(() => import("./ProjectInventoryPanel").then((m) => ({ default: m.ProjectInventoryPanel })));
const AvatarHealthPanel = lazy(() => import("./AvatarHealthPanel").then((m) => ({ default: m.AvatarHealthPanel })));
const ImportHistoryPanel = lazy(() => import("./ImportHistoryPanel").then((m) => ({ default: m.ImportHistoryPanel })));
const UnityMcpPanel = lazy(() => import("./UnityMcpPanel").then((m) => ({ default: m.UnityMcpPanel })));
const LoadoutPanel = lazy(() => import("./LoadoutPanel").then((m) => ({ default: m.LoadoutPanel })));
const ModdingAgentPanel = lazy(() => import("./ModdingAgentPanel").then((m) => ({ default: m.ModdingAgentPanel })));

export type ModdingRightTab = "inspect" | "agent" | "workbench" | "lookup" | "timeline" | "tools";
export type ModdingToolsSubTab = "inventory" | "avatar-health" | "history" | "mcp-install";
type LeftScope = "avatar" | "installed" | "loadouts" | "all";

const VIRTUAL_MOD_GRID_THRESHOLD = 60;
const MOD_GRID_MIN_COL = 230;
const MOD_GRID_GAP = 10;
const MOD_GRID_ROW_HEIGHT = 176;
const MOD_GRID_OVERSCAN_ROWS = 3;

function VirtualModGrid({ items, render }: {
  items: ItemCardWeb[];
  render: (item: ItemCardWeb) => ReactNode;
}) {
  const rootRef = useRef<HTMLDivElement>(null);
  const [win, setWin] = useState({
    columns: 1,
    start: 0,
    end: 12,
  });

  useLayoutEffect(() => {
    const root = rootRef.current;
    const scroller = root?.closest(".mod-left-body");
    if (!root || !scroller) return;

    const stride = MOD_GRID_ROW_HEIGHT + MOD_GRID_GAP;
    let frame = 0;
    const update = () => {
      frame = 0;
      const width = Math.max(0, root.clientWidth);
      const columns = Math.max(1, Math.floor((width + MOD_GRID_GAP) / (MOD_GRID_MIN_COL + MOD_GRID_GAP)));
      const rows = Math.max(1, Math.ceil(items.length / columns));
      const above = Math.max(0, scroller.getBoundingClientRect().top - root.getBoundingClientRect().top);
      const firstVisibleRow = Math.floor(above / stride);
      const visibleRowCount = Math.max(1, Math.ceil(scroller.clientHeight / stride));
      const start = Math.max(0, firstVisibleRow - MOD_GRID_OVERSCAN_ROWS);
      const end = Math.min(rows, firstVisibleRow + visibleRowCount + MOD_GRID_OVERSCAN_ROWS);

      setWin((prev) => {
        if (prev.columns === columns && prev.start === start && prev.end === end) {
          return prev;
        }
        return { columns, start, end };
      });
    };

    const schedule = () => {
      if (!frame) frame = requestAnimationFrame(update);
    };

    // Only observe the scroll container (never rootRef, whose height depends on items.length)
    // and never re-measure variable child heights so scroll/resize cannot enter a feedback loop.
    const observer = new ResizeObserver(schedule);
    observer.observe(scroller);
    scroller.addEventListener("scroll", schedule, { passive: true });
    update();

    return () => {
      cancelAnimationFrame(frame);
      observer.disconnect();
      scroller.removeEventListener("scroll", schedule);
    };
  }, [items]);

  const stride = MOD_GRID_ROW_HEIGHT + MOD_GRID_GAP;
  const rows = Math.max(1, Math.ceil(items.length / win.columns));
  const start = Math.min(win.start, Math.max(0, rows - 1));
  const end = Math.max(start + 1, Math.min(rows, win.end));
  const slice = items.slice(start * win.columns, end * win.columns);
  const totalHeight = items.length ? rows * stride - MOD_GRID_GAP : 0;

  return (
    <div ref={rootRef} style={{ position: "relative", width: "100%", height: totalHeight }}>
      <div
        className="mod-grid mod-grid-virtual"
        style={{
          position: "absolute",
          left: 0,
          right: 0,
          top: start * stride,
          gridTemplateColumns: `repeat(${win.columns}, minmax(0, 1fr))`,
          gridAutoRows: `${MOD_GRID_ROW_HEIGHT}px`,
        }}
      >
        {slice.map(render)}
      </div>
    </div>
  );
}

const URL_RE = /(https?:\/\/[^\s<>"'）)\]]+)/gu;

function renderLinkedText(text: string) {
  const parts = text.split(URL_RE);
  return parts.map((part, idx) =>
    idx % 2 === 1
      ? <a key={idx} href={part} target="_blank" rel="noreferrer">{part}</a>
      : <span key={idx}>{part}</span>,
  );
}

const RIGHT_TAB_ORDER_KEY = "av.modding.rightTabOrder";
const DEFAULT_RIGHT_TABS: ModdingRightTab[] = ["inspect", "agent", "workbench", "lookup", "timeline", "tools"];
const TAB_DRAG_THRESHOLD_PX = 5;

function readInitialRightTabOrder(): ModdingRightTab[] {
  try {
    const raw = window.localStorage.getItem(RIGHT_TAB_ORDER_KEY);
    if (!raw) return [...DEFAULT_RIGHT_TABS];
    const parsed: unknown = JSON.parse(raw);
    if (!Array.isArray(parsed)) return [...DEFAULT_RIGHT_TABS];
    const validSet = new Set<string>(DEFAULT_RIGHT_TABS);
    const seen = new Set<ModdingRightTab>();
    const result: ModdingRightTab[] = [];
    for (const entry of parsed) {
      if (typeof entry === "string" && validSet.has(entry)) {
        const tab = entry as ModdingRightTab;
        if (!seen.has(tab)) {
          seen.add(tab);
          result.push(tab);
        }
      }
    }
    for (const tab of DEFAULT_RIGHT_TABS) {
      if (!seen.has(tab)) {
        result.push(tab);
      }
    }
    return result;
  } catch {
    return [...DEFAULT_RIGHT_TABS];
  }
}

function saveRightTabOrder(order: ModdingRightTab[]): void {
  try {
    window.localStorage.setItem(RIGHT_TAB_ORDER_KEY, JSON.stringify(order));
  } catch {
    /* ignore storage errors */
  }
}

const SPLIT_STORAGE_KEY = "av.modding.splitPct";
const SPLIT_DEFAULT_PCT = 54;
const SPLIT_MIN_PCT = 28;
const SPLIT_MAX_PCT = 74;

function clampSplitPct(val: number): number {
  if (!Number.isFinite(val)) return SPLIT_DEFAULT_PCT;
  return Math.min(SPLIT_MAX_PCT, Math.max(SPLIT_MIN_PCT, val));
}

function readInitialSplitPct(): number {
  try {
    const raw = window.localStorage.getItem(SPLIT_STORAGE_KEY);
    if (!raw) return SPLIT_DEFAULT_PCT;
    return clampSplitPct(Number(raw));
  } catch {
    return SPLIT_DEFAULT_PCT;
  }
}

function saveSplitPct(val: number): void {
  try {
    window.localStorage.setItem(SPLIT_STORAGE_KEY, String(Math.round(clampSplitPct(val) * 10) / 10));
  } catch {
    /* ignore storage errors */
  }
}

function normalizePathKey(raw: string): string {
  return raw.trim().replace(/[\\/]+/g, "/").replace(/\/+$/u, "").toLowerCase();
}

function guessAvatarForProject(
  editorAvatarId: number | null | undefined,
  projectName: string | undefined,
  avatars: AvatarCard[],
): number | null {
  if (editorAvatarId && avatars.some((a) => a.id === editorAvatarId)) {
    return editorAvatarId;
  }
  const needle = (projectName ?? "").trim().toLowerCase();
  if (!needle) return null;
  const exact = avatars.find((a) =>
    a.name.trim().toLowerCase() === needle
    || (a.aliases ?? []).some((al) => al.trim().toLowerCase() === needle),
  );
  if (exact) return exact.id;
  const partial = avatars.find((a) => {
    const n = a.name.trim().toLowerCase();
    return n.length >= 2 && (needle.includes(n) || n.includes(needle));
  });
  return partial ? partial.id : null;
}

export function ModdingWorkspace(props: {
  avatars: AvatarCard[];
  categories: CategoryNode[];
  projects: ProjectRow[];
  unity: UnityLiveStatus;
  initialTab?: ModdingRightTab;
  initialToolsSub?: ModdingToolsSubTab;
  initialItemId?: number | null;
  onOpenItemDetail: (itemId: number) => void;
  onRegisterCurrentProject: () => Promise<number>;
  onProjectsChanged: () => Promise<void>;
  onLibraryChanged: () => void;
  onOpenAiSettings?: () => void;
  agentConfigRevision?: number;
  onToast: (kind: "ok" | "bad" | "info", text: string, action?: ToastAction) => void;
}) {
  const { locale, translateTargetLang, t, tc } = useI18n();
  const tw = useWorkbenchT();
  const rightTabLabels = useMemo<Record<ModdingRightTab, string>>(() => ({
    inspect: `📄 ${t("modding.tabInspect")}`,
    agent: `🤖 ${t("modding.tabAgent")}`,
    workbench: `📦 ${t("modding.tabWorkbench")}`,
    lookup: `🎯 ${t("modding.tabLookup")}`,
    timeline: `⏱ ${t("modding.tabTimeline")}`,
    tools: `🩺 ${t("modding.tabTools")}`,
  }), [t]);
  const editor = props.unity.status?.ok ? props.unity.status.editor : null;
  const editorPath = editor?.projectPath?.trim() ?? "";
  const editorName = editor?.projectName?.trim() || (editorPath ? editorPath.split(/[\\/]/u).filter(Boolean).at(-1) : "") || "";
  const unityPhase = editor?.isCompiling ? tw("mw.phaseCompiling")
    : editor?.isPlaying ? tw("mw.phasePlaying") : null;

  // Auto-matched avatar for active Unity project (user can override manually)
  const autoAvatarId = useMemo(
    () => guessAvatarForProject(props.unity.status?.projectAvatar?.id, editorName, props.avatars),
    [props.unity.status?.projectAvatar?.id, editorName, props.avatars],
  );
  const [manualAvatarId, setManualAvatarId] = useState<number | "all" | null>(null);
  const lastProjectKeyRef = useRef(normalizePathKey(editorPath));
  useEffect(() => {
    const nextKey = normalizePathKey(editorPath);
    if (!nextKey) return;
    if (lastProjectKeyRef.current && lastProjectKeyRef.current !== nextKey) {
      setManualAvatarId(null);
    }
    lastProjectKeyRef.current = nextKey;
  }, [editorPath]);
  const activeAvatarId = manualAvatarId === "all" ? null : (manualAvatarId ?? autoAvatarId);
  const activeAvatar = useMemo(
    () => props.avatars.find((a) => a.id === activeAvatarId) ?? null,
    [props.avatars, activeAvatarId],
  );

  // Left browser state
  const [scope, setScope] = useState<LeftScope>(() => (autoAvatarId ? "avatar" : "all"));
  const scopeAutoSynced = useRef(false);
  useEffect(() => {
    if (!scopeAutoSynced.current && autoAvatarId) {
      scopeAutoSynced.current = true;
      setScope("avatar");
    }
  }, [autoAvatarId]);

  const [query, setQuery] = useState("");
  const debouncedQ = useDebounced(query, 220);
  const [categoryId, setCategoryId] = useState<string>("");
  const [onlyNotInstalled, setOnlyNotInstalled] = useState(false);
  const leftBodyRef = useRef<HTMLDivElement | null>(null);
  useEffect(() => {
    if (leftBodyRef.current) leftBodyRef.current.scrollTop = 0;
  }, [scope, categoryId, query, activeAvatarId, onlyNotInstalled]);

  const [items, setItems] = useState<ItemCardWeb[]>([]);
  const [total, setTotal] = useState(0);
  const [expandedTerms, setExpandedTerms] = useState<SearchExpandedTerm[]>([]);
  const [itemsLoading, setItemsLoading] = useState(false);
  const [itemsErr, setItemsErr] = useState("");

  // Installed items map for active Unity project
  const [installedIds, setInstalledIds] = useState<Set<number>>(() => new Set());
  const [inventoryRev, setInventoryRev] = useState(0);
  useEffect(() => {
    if (!editorPath) {
      setInstalledIds(new Set());
      return;
    }
    const ctl = new AbortController();
    void getInventoryItems(editorPath, ctl.signal)
      .then((res) => {
        if (ctl.signal.aborted) return;
        const set = new Set<number>();
        for (const it of res.items ?? []) {
          if (it.itemId > 0) set.add(it.itemId);
        }
        setInstalledIds(set);
      })
      .catch(() => {
        if (!ctl.signal.aborted) setInstalledIds(new Set());
      });
    return () => ctl.abort();
  }, [editorPath, inventoryRev]);

  // Load items for left browser
  useEffect(() => {
    if (scope === "loadouts") return;
    const ctl = new AbortController();
    setItemsLoading(true);
    setItemsErr("");
    void listItems(
      {
        q: debouncedQ.trim() || undefined,
        avatar: scope === "avatar" && activeAvatarId ? [activeAvatarId] : undefined,
        avatarMatch: scope === "avatar" && activeAvatarId ? "any" : undefined,
        includeUniversal: scope === "avatar" && activeAvatarId ? true : undefined,
        categoryIds: categoryId ? [categoryId] : undefined,
        limit: (scope === "installed" || onlyNotInstalled) ? 500 : 240,
        sort: "updated",
      },
      ctl.signal,
    )
      .then((res) => {
        if (ctl.signal.aborted) return;
        setItems(res.items);
        setTotal(res.total);
        setExpandedTerms(res.search?.expanded ?? []);
      })
      .catch((e) => {
        if (!ctl.signal.aborted) setItemsErr(describeError(e));
      })
      .finally(() => {
        if (!ctl.signal.aborted) setItemsLoading(false);
      });
    return () => ctl.abort();
  }, [scope, debouncedQ, activeAvatarId, categoryId, onlyNotInstalled]);

  const visibleItems = useMemo(() => {
    let list = items;
    if (scope === "installed") {
      list = list.filter((it) => installedIds.has(it.id));
    } else if (onlyNotInstalled && installedIds.size > 0) {
      list = list.filter((it) => !installedIds.has(it.id));
    }
    return list;
  }, [items, scope, onlyNotInstalled, installedIds]);

  // Right pane state
  const [rightTab, setRightTab] = useState<ModdingRightTab>(props.initialTab ?? "inspect");
  const [visitedTabs, setVisitedTabs] = useState<Set<ModdingRightTab>>(
    () => new Set([props.initialTab ?? "inspect"]),
  );
  useEffect(() => {
    setVisitedTabs((prev) => {
      if (prev.has(rightTab)) return prev;
      const next = new Set(prev);
      next.add(rightTab);
      return next;
    });
  }, [rightTab]);
  const [tabOrder, setTabOrder] = useState<ModdingRightTab[]>(() => readInitialRightTabOrder());
  const [draggingTab, setDraggingTab] = useState<ModdingRightTab | null>(null);
  const tabBtnRefs = useRef<Partial<Record<ModdingRightTab, HTMLButtonElement | null>>>({});
  const suppressTabClickRef = useRef(false);
  const tabDragCleanupRef = useRef<(() => void) | null>(null);
  useEffect(() => () => { tabDragCleanupRef.current?.(); }, []);
  const [toolsSub, setToolsSub] = useState<ModdingToolsSubTab>(props.initialToolsSub ?? "inventory");
  const [selectedItemId, setSelectedItemId] = useState<number | null>(props.initialItemId ?? null);
  const [selectedDetail, setSelectedDetail] = useState<ItemDetailWeb | null>(null);
  const [detailLoading, setDetailLoading] = useState(false);
  const [detailErr, setDetailErr] = useState("");
  const [descExpanded, setDescExpanded] = useState(false);
  const [localTitleZh, setLocalTitleZh] = useState<string | null>(null);
  const [descByLang, setDescByLang] = useState<Record<string, string>>({});
  const [showDescZh, setShowDescZh] = useState(false);
  const [translating, setTranslating] = useState(false);

  const [workbenchFocus, setWorkbenchFocus] = useState<WorkbenchFocus | null>(null);
  const [workbenchLoadout, setWorkbenchLoadout] = useState<LoadoutWorkbenchScope | null>(null);
  const [lookupKey, setLookupKey] = useState(0);
  const [timelineRefresh, setTimelineRefresh] = useState(0);

  // Pointer drag-and-drop from left cards into right pane (immune to Tauri WebView2 IDropTarget)
  const [dragCard, setDragCard] = useState<{
    item: { id: number; title: string; titleZh?: string | null; coverUrl?: string | null };
    x: number;
    y: number;
    target: "inspect" | "workbench" | "agent" | null;
  } | null>(null);
  const [pendingAgentItem, setPendingAgentItem] = useState<{
    id: number;
    title: string;
    titleZh?: string | null;
    coverUrl?: string | null;
    seq: number;
  } | null>(null);
  const clearPendingAgentItem = useCallback(() => setPendingAgentItem(null), []);
  const inspectTabRef = useRef<HTMLButtonElement | null>(null);
  const workbenchTabRef = useRef<HTMLButtonElement | null>(null);
  const agentTabRef = useRef<HTMLButtonElement | null>(null);
  const rightPaneRef = useRef<HTMLElement | null>(null);
  const rightTabRef = useRef<ModdingRightTab>(rightTab);
  rightTabRef.current = rightTab;
  const suppressCardClickRef = useRef(false);
  const dragCleanupRef = useRef<(() => void) | null>(null);
  useEffect(() => () => { dragCleanupRef.current?.(); }, []);

  // Draggable vertical split divider between left asset browser and right tools pane
  const [splitPct, setSplitPct] = useState<number>(() => readInitialSplitPct());
  const [resizingSplit, setResizingSplit] = useState(false);
  const splitContainerRef = useRef<HTMLDivElement | null>(null);
  const splitResizeCleanupRef = useRef<(() => void) | null>(null);
  useEffect(() => () => { splitResizeCleanupRef.current?.(); }, []);

  const startTabDrag = (e: ReactPointerEvent<HTMLButtonElement>, tabId: ModdingRightTab) => {
    if (e.button !== 0) return;
    tabDragCleanupRef.current?.();

    const startX = e.clientX;
    const startY = e.clientY;
    let lastClientX = e.clientX;
    let dragging = false;
    const initialOrder = [...tabOrder];
    let currentOrder = [...tabOrder];

    const cleanup = () => {
      window.removeEventListener("pointermove", onMove);
      window.removeEventListener("pointerup", onUp);
      window.removeEventListener("pointercancel", onCancel);
      window.removeEventListener("keydown", onKeyDown);
      document.body.classList.remove("mod-dragging-cursor");
      tabDragCleanupRef.current = null;
      setDraggingTab(null);
    };

    const onMove = (ev: PointerEvent) => {
      if (!dragging) {
        const dist = Math.hypot(ev.clientX - startX, ev.clientY - startY);
        if (dist <= TAB_DRAG_THRESHOLD_PX) return;
        dragging = true;
        setDraggingTab(tabId);
        document.body.classList.add("mod-dragging-cursor");
      }
      ev.preventDefault();
      const dx = ev.clientX - lastClientX;
      lastClientX = ev.clientX;
      const currentIdx = currentOrder.indexOf(tabId);
      if (currentIdx === -1) return;

      let nextIdx = currentIdx;
      if (dx > 0) {
        for (let i = currentIdx + 1; i < currentOrder.length; i++) {
          const el = tabBtnRefs.current[currentOrder[i]];
          if (!el) continue;
          const r = el.getBoundingClientRect();
          if (ev.clientX > r.left + r.width / 2) nextIdx = i;
        }
      } else if (dx < 0) {
        for (let i = currentIdx - 1; i >= 0; i--) {
          const el = tabBtnRefs.current[currentOrder[i]];
          if (!el) continue;
          const r = el.getBoundingClientRect();
          if (ev.clientX < r.left + r.width / 2) nextIdx = i;
        }
      }

      if (nextIdx !== currentIdx) {
        const updated = [...currentOrder];
        const [moved] = updated.splice(currentIdx, 1);
        updated.splice(nextIdx, 0, moved);
        currentOrder = updated;
        setTabOrder(updated);
      }
    };

    const suppressNextClick = () => {
      suppressTabClickRef.current = true;
      window.setTimeout(() => { suppressTabClickRef.current = false; }, 0);
    };

    const onUp = () => {
      const didDrag = dragging;
      cleanup();
      if (didDrag) {
        suppressNextClick();
        saveRightTabOrder(currentOrder);
      }
    };

    const onCancel = () => {
      const didDrag = dragging;
      cleanup();
      if (didDrag) {
        suppressNextClick();
        setTabOrder(initialOrder);
      }
    };

    const onKeyDown = (ev: KeyboardEvent) => {
      if (ev.key !== "Escape") return;
      const didDrag = dragging;
      cleanup();
      if (didDrag) {
        suppressNextClick();
        setTabOrder(initialOrder);
      }
    };

    tabDragCleanupRef.current = cleanup;
    window.addEventListener("pointermove", onMove);
    window.addEventListener("pointerup", onUp);
    window.addEventListener("pointercancel", onCancel);
    window.addEventListener("keydown", onKeyDown);
  };

  const resetSplitPct = () => {
    setSplitPct(SPLIT_DEFAULT_PCT);
    saveSplitPct(SPLIT_DEFAULT_PCT);
  };

  const startSplitResize = (e: ReactPointerEvent<HTMLDivElement>) => {
    if (e.button !== 0) return;
    const container = splitContainerRef.current;
    if (!container) return;
    e.preventDefault();
    splitResizeCleanupRef.current?.();

    let latestPct = splitPct;
    setResizingSplit(true);
    document.body.classList.add("mod-resizing-col");

    const computePct = (clientX: number): number => {
      const rect = container.getBoundingClientRect();
      if (rect.width <= 0) return latestPct;
      return clampSplitPct(((clientX - rect.left) / rect.width) * 100);
    };

    const onMove = (ev: PointerEvent) => {
      latestPct = computePct(ev.clientX);
      setSplitPct(latestPct);
    };

    const cleanup = () => {
      window.removeEventListener("pointermove", onMove);
      window.removeEventListener("pointerup", onUp);
      window.removeEventListener("pointercancel", onUp);
      document.body.classList.remove("mod-resizing-col");
      splitResizeCleanupRef.current = null;
      setResizingSplit(false);
    };

    const onUp = () => {
      cleanup();
      saveSplitPct(latestPct);
    };

    splitResizeCleanupRef.current = cleanup;
    window.addEventListener("pointermove", onMove);
    window.addEventListener("pointerup", onUp);
    window.addEventListener("pointercancel", onUp);
  };

  // Tier-1 #1: live Unity selected folder display for direct file send
  const [unityTargetFolder, setUnityTargetFolder] = useState<string>("");
  const refreshTargetFolder = useCallback(() => {
    if (!editorPath) { setUnityTargetFolder(""); return; }
    void getUnitySelectedFolder()
      .then((r) => setUnityTargetFolder(r.folder))
      .catch(() => {});
  }, [editorPath]);
  useEffect(() => {
    if (rightTab === "inspect" && editorPath) refreshTargetFolder();
  }, [rightTab, editorPath, selectedItemId, refreshTargetFolder]);

  // Tier-1 #2a: Ping item directly in Unity Project window
  const [pingingId, setPingingId] = useState<number | null>(null);
  const doPingItem = async (itemId: number) => {
    if (pingingId !== null) return;
    setPingingId(itemId);
    try {
      const res = await pingUnityAsset({ itemId });
      props.onToast("ok", tWorkbench("mw.pingedToast", { path: res.pingedPath }));
    } catch (e) {
      props.onToast("bad", describeError(e));
    } finally {
      setPingingId(null);
    }
  };

  // Tier-1 #2b: Auto-Follow Unity Selection toggle
  const [autoFollow, setAutoFollow] = useState(false);
  const [lastFollowedLabel, setLastFollowedLabel] = useState("");
  const lastSelectionSig = useRef<string>("");
  useEffect(() => {
    if (!autoFollow || !editorPath) return;
    let alive = true;
    let busyPoll = false;
    const poll = async () => {
      if (busyPoll || document.visibilityState !== "visible") return;
      busyPoll = true;
      try {
        const res = await getUnitySelectionSources();
        if (!alive || res.state !== "selected" || !res.selection) return;
        const sig = `${res.selection.guid}|${res.selection.assetPath}`;
        if (sig === lastSelectionSig.current) return;
        lastSelectionSig.current = sig;
        const hit = res.matches[0];
        if (hit) {
          setSelectedItemId(hit.itemId);
          setRightTab("inspect");
          setLastFollowedLabel(hit.title);
        }
      } catch {
        /* 跟随轮询静默忽略瞬时通信错误 */
      } finally {
        busyPoll = false;
      }
    };
    void poll();
    const timer = window.setInterval(() => {
      if (document.visibilityState === "visible") void poll();
    }, 2000);
    return () => { alive = false; window.clearInterval(timer); };
  }, [autoFollow, editorPath]);

  // Tier-1 #3: Reverse-extract current Unity Avatar outfit into a Loadout
  const [extractBusy, setExtractBusy] = useState(false);
  const [extractResult, setExtractResult] = useState<UnityAvatarLoadoutExtractResult | null>(null);
  const [extractPickedIds, setExtractPickedIds] = useState<Set<number>>(() => new Set());
  const [extractName, setExtractName] = useState("");
  const [extractSaving, setExtractSaving] = useState(false);

  const runExtractLoadout = async () => {
    if (extractBusy) return;
    if (!editorPath) {
      props.onToast("info", tw("mw.needUnityMcp"));
      setRightTab("tools");
      setToolsSub("mcp-install");
      return;
    }
    setExtractBusy(true);
    try {
      const res = await extractUnityAvatarLoadout();
      setExtractResult(res);
      setExtractPickedIds(new Set(res.matchedItems.map((m) => m.itemId)));
      const now = new Date();
      const mm = String(now.getMonth() + 1).padStart(2, "0");
      const dd = String(now.getDate()).padStart(2, "0");
      setExtractName(tWorkbench("mw.extractName", { root: res.avatarRootName, date: `${mm}-${dd}` }));
      setRightTab("inspect");
      if (!res.matchedItems.length) {
        props.onToast("info", tWorkbench("mw.extractNoMatch", { root: res.avatarRootName, count: res.scannedAssetsCount }));
      } else {
        props.onToast("ok", tWorkbench("mw.extractMatched", { root: res.avatarRootName, count: res.matchedItems.length }));
      }
    } catch (e) {
      props.onToast("bad", tWorkbench("mw.extractErr", { err: describeError(e) }));
    } finally {
      setExtractBusy(false);
    }
  };

  const saveExtractedLoadout = async () => {
    if (extractSaving || !extractResult) return;
    const targetAvatar = activeAvatarId ?? props.avatars[0]?.id ?? null;
    if (!targetAvatar) {
      props.onToast("bad", tw("mw.needAvatar"));
      return;
    }
    const name = extractName.trim();
    const ids = [...extractPickedIds];
    if (!name || !ids.length) {
      props.onToast("bad", tw("mw.needLoadoutName"));
      return;
    }
    setExtractSaving(true);
    try {
      const created = await createLoadout(targetAvatar, { name });
      await addLoadoutItems(created.loadout.id, { itemIds: ids });
      props.onToast("ok", tWorkbench("mw.loadoutSaved", { name: created.loadout.name, count: ids.length }));
      setExtractResult(null);
      setScope("loadouts");
      props.onLibraryChanged();
    } catch (e) {
      props.onToast("bad", tWorkbench("mw.loadoutSaveErr", { err: describeError(e) }));
    } finally {
      setExtractSaving(false);
    }
  };

  // Sync external initial tab/sub when parent requests jump into modding workspace
  useEffect(() => {
    if (props.initialTab) setRightTab(props.initialTab);
  }, [props.initialTab]);
  useEffect(() => {
    if (props.initialToolsSub) setToolsSub(props.initialToolsSub);
  }, [props.initialToolsSub]);
  useEffect(() => {
    if (props.initialItemId) {
      setSelectedItemId(props.initialItemId);
      setRightTab("inspect");
    }
  }, [props.initialItemId]);

  // Load selected item detail for inline right-pane inspector
  const loadSelectedDetail = useCallback((id: number) => {
    const ctl = new AbortController();
    setDetailLoading(true);
    setDetailErr("");
    setDescExpanded(false);
    setLocalTitleZh(null);
    setDescByLang({});
    setShowDescZh(false);
    setTranslating(false);
    void getItem(id, ctl.signal)
      .then((d) => {
        if (!ctl.signal.aborted) setSelectedDetail(d);
      })
      .catch((e) => {
        if (!ctl.signal.aborted) setDetailErr(describeError(e));
      })
      .finally(() => {
        if (!ctl.signal.aborted) setDetailLoading(false);
      });
    return () => ctl.abort();
  }, []);

  useEffect(() => {
    if (!selectedItemId) {
      setSelectedDetail(null);
      return;
    }
    return loadSelectedDetail(selectedItemId);
  }, [selectedItemId, loadSelectedDetail]);

  // Always-on-top toggle (Tauri desktop)
  const canPin = typeof window !== "undefined" && typeof window.assetVaultDesktop?.setAlwaysOnTop === "function";
  const [pinned, setPinned] = useState(false);
  const togglePin = async () => {
    if (!canPin) return;
    const next = !pinned;
    try {
      await window.assetVaultDesktop!.setAlwaysOnTop!(next);
      setPinned(next);
      props.onToast("info", next ? tWorkbench("mw.pinnedOn") : tWorkbench("mw.pinnedOff"));
    } catch (e) {
      props.onToast("bad", describeError(e));
    }
  };
  useEffect(() => {
    return () => {
      if (canPin) {
        void window.assetVaultDesktop?.setAlwaysOnTop?.(false).catch(() => {});
      }
    };
  }, [canPin]);

  // One-click Quick Snapshot
  const mountedRef = useRef(true);
  useEffect(() => {
    mountedRef.current = true;
    return () => { mountedRef.current = false; };
  }, []);
  const [snapBusy, setSnapBusy] = useState(false);
  const runQuickSnapshot = async () => {
    if (snapBusy) return;
    if (!editorPath) {
      props.onToast("info", tw("mw.needUnityMcp"));
      setRightTab("tools");
      setToolsSub("mcp-install");
      return;
    }
    setSnapBusy(true);
    try {
      const matchedProj = props.projects.find((p) => normalizePathKey(p.path) === normalizePathKey(editorPath));
      const projectId = matchedProj ? matchedProj.id : await props.onRegisterCurrentProject();
      if (!mountedRef.current) return;
      const now = new Date();
      const hh = String(now.getHours()).padStart(2, "0");
      const mm = String(now.getMinutes()).padStart(2, "0");
      const label = tWorkbench("mw.snapLabel", { time: `${hh}:${mm}` });
      const job = await startProjectTimelineJob(projectId, { type: "capture", name: label, note: editor?.scenePath ? tWorkbench("mw.snapNote", { scene: editor.scenePath }) : "" });
      if (!mountedRef.current) return;
      props.onToast("info", tWorkbench("mw.snapStarted", { label }));
      // Poll until complete
      for (let i = 0; i < 120; i++) {
        await new Promise((r) => setTimeout(r, 1000));
        if (!mountedRef.current) return;
        const st = await getProjectTimelineJob(projectId, job.id);
        if (!mountedRef.current) return;
        if (st.state === "done") {
          props.onToast("ok", tWorkbench("mw.snapSaved", { label }));
          setTimelineRefresh((n) => n + 1);
          break;
        }
        if (st.state === "failed") {
          props.onToast("bad", tWorkbench("mw.snapFailed", { err: st.error || tWorkbench("mw.unknownErr") }));
          break;
        }
      }
    } catch (e) {
      if (mountedRef.current) {
        props.onToast("bad", tWorkbench("mw.snapFailed", { err: describeError(e) }));
      }
    } finally {
      if (mountedRef.current) setSnapBusy(false);
    }
  };

  const openInspectItem = (id: number) => {
    setSelectedItemId(id);
    setRightTab("inspect");
  };

  const clearInspectSelection = () => {
    setSelectedItemId(null);
    setSelectedDetail(null);
    setDetailErr("");
    setDescExpanded(false);
    setLocalTitleZh(null);
    setDescByLang({});
    setShowDescZh(false);
    setTranslating(false);
    setLastFollowedLabel("");
  };

  const openImportForItem = (it: { id: number; title: string }) => {
    setWorkbenchLoadout(null);
    setWorkbenchFocus({ itemId: it.id, title: it.title, assetIds: [], units: [] });
    setRightTab("workbench");
  };

  const pointInEl = (x: number, y: number, el: HTMLElement | null) => {
    if (!el) return false;
    const r = el.getBoundingClientRect();
    return x >= r.left && x <= r.right && y >= r.top && y <= r.bottom;
  };

  const resolveDropTarget = (x: number, y: number): "inspect" | "workbench" | "agent" | null => {
    if (pointInEl(x, y, agentTabRef.current)) return "agent";
    if (pointInEl(x, y, workbenchTabRef.current)) return "workbench";
    if (pointInEl(x, y, inspectTabRef.current)) return "inspect";
    if (pointInEl(x, y, rightPaneRef.current)) {
      if (rightTabRef.current === "agent") return "agent";
      if (rightTabRef.current === "workbench") return "workbench";
      return "inspect";
    }
    return null;
  };

  const startCardPointerDrag = (e: ReactPointerEvent<HTMLDivElement>, it: ItemCardWeb) => {
    if (e.button !== 0) return;
    const el = e.target as HTMLElement | null;
    if (el?.closest("button, a, input, select, textarea, label")) return;
    dragCleanupRef.current?.();
    const startX = e.clientX;
    const startY = e.clientY;
    let active = false;
    const payload = { id: it.id, title: it.title, titleZh: it.titleZh ?? null, coverUrl: it.coverUrl ?? null };

    const cleanup = () => {
      window.removeEventListener("pointermove", onMove);
      window.removeEventListener("pointerup", onUp);
      window.removeEventListener("pointercancel", onCancel);
      window.removeEventListener("keydown", onKeyDown);
      document.body.classList.remove("mod-dragging-cursor");
      dragCleanupRef.current = null;
      setDragCard(null);
    };

    const onMove = (ev: PointerEvent) => {
      const dx = ev.clientX - startX;
      const dy = ev.clientY - startY;
      if (!active && Math.hypot(dx, dy) < 6) return;
      if (!active) {
        active = true;
        document.body.classList.add("mod-dragging-cursor");
      }
      ev.preventDefault();
      const target = resolveDropTarget(ev.clientX, ev.clientY);
      setDragCard({ item: payload, x: ev.clientX, y: ev.clientY, target });
    };

    const onUp = (ev: PointerEvent) => {
      const wasActive = active;
      const finalTarget = wasActive ? resolveDropTarget(ev.clientX, ev.clientY) : null;
      cleanup();
      if (wasActive) {
        suppressCardClickRef.current = true;
        window.setTimeout(() => { suppressCardClickRef.current = false; }, 80);
        if (finalTarget === "agent") {
          setPendingAgentItem({
            id: payload.id,
            title: payload.title,
            titleZh: payload.titleZh,
            coverUrl: payload.coverUrl,
            seq: Date.now(),
          });
          setRightTab("agent");
        } else if (finalTarget === "inspect") {
          openInspectItem(payload.id);
        } else if (finalTarget === "workbench") {
          openImportForItem({ id: payload.id, title: payload.title });
        }
      }
    };

    const onCancel = () => {
      cleanup();
    };

    const onKeyDown = (ev: KeyboardEvent) => {
      if (ev.key === "Escape") {
        cleanup();
      }
    };

    dragCleanupRef.current = cleanup;
    window.addEventListener("pointermove", onMove, { passive: false });
    window.addEventListener("pointerup", onUp);
    window.addEventListener("pointercancel", onCancel);
    window.addEventListener("keydown", onKeyDown);
  };

  const handleLookupChoose = (source: UnitySelectionSource) => {
    setSelectedItemId(source.itemId);
    setRightTab("inspect");
    props.onToast("ok", tWorkbench("mw.locatedItem", { title: source.title }));
  };

  const topCategories = useMemo(
    () => props.categories.filter((c) => c.enabled).sort((a, b) => a.sort - b.sort).slice(0, 8),
    [props.categories],
  );

  const canReveal = typeof window !== "undefined" && typeof window.assetVaultDesktop?.revealLibraryFile === "function";

  return (
    <div className="mod-workspace">
      {/* 顶部改模状态与一键操作条 */}
      <div className="mod-command-bar">
        <div className="mod-unity-target">
          <button
            type="button"
            className={"badge badge-btn " + (editor ? "ok" : "warn")}
            onClick={() => { setRightTab("tools"); setToolsSub("mcp-install"); }}
            title={editor ? [editorPath, editor.unityVersion, editor.scenePath].filter(Boolean).join("\n") : tw("mw.configMcpTitle")}
          >
            <span className={"mod-dot " + (editor ? "on" : "off")} />
            {editor ? `${t("modding.projectConnected", { name: editorName })}${unityPhase ? " · " + unityPhase : ""}` : t("modding.projectDisconnected")}
          </button>
          {editor?.scenePath && (
            <span className="hint mono mod-scene-pill" title={editor.scenePath}>{editor.scenePath}</span>
          )}
          <button
            type="button"
            className="btn tiny ghost"
            disabled={props.unity.checking}
            onClick={() => { void props.unity.refresh(); setInventoryRev((n) => n + 1); }}
            title={tw("mw.redetectTitle")}
          >
            {props.unity.checking ? t("common.loading") : t("common.refresh")}
          </button>
        </div>

        <label className="mod-avatar-select">
          <span className="hint">{t("modding.avatarLabel")}</span>
          <select
            aria-label={t("modding.avatarLabel")}
            value={activeAvatarId === null ? "all" : String(activeAvatarId)}
            onChange={(e) => {
              const v = e.target.value;
              setManualAvatarId(v === "all" ? "all" : Number(v));
              if (v !== "all" && scope === "all") setScope("avatar");
            }}
          >
            <option value="all">{t("modding.avatarAuto")}</option>
            {props.avatars.map((a) => (
              <option key={a.id} value={a.id}>
                {a.name}{a.id === autoAvatarId ? t("modding.currentProjectTag") : ""}
              </option>
            ))}
          </select>
        </label>

        <span className="spacer" />

        <div className="mod-quick-actions">
          <button
            type="button"
            className="btn tiny primary"
            disabled={snapBusy || !editor}
            onClick={() => void runQuickSnapshot()}
            title={t("modding.quickSnap")}
          >
            {snapBusy ? <><Spinner /> {t("modding.snapping")}</> : `📸 ${t("modding.quickSnap")}`}
          </button>
          <button
            type="button"
            className={"btn tiny" + (autoFollow ? " primary" : "")}
            disabled={!editor}
            aria-pressed={autoFollow}
            onClick={() => {
              const next = !autoFollow;
              setAutoFollow(next);
              if (next) lastSelectionSig.current = "";
              props.onToast("info", next ? t("modding.autoFollow") + ": ON" : t("modding.autoFollow") + ": OFF");
            }}
            title={t("modding.autoFollow")}
          >
            🔄 {t("modding.autoFollow")}
          </button>
          <button
            type="button"
            className="btn tiny"
            disabled={extractBusy || !editor}
            onClick={() => void runExtractLoadout()}
            title={t("modding.extractOutfit")}
          >
            {extractBusy ? <><Spinner /> {t("common.loading")}</> : `👗 ${t("modding.extractOutfit")}`}
          </button>
          {canPin && (
            <button
              type="button"
              className={"btn tiny" + (pinned ? " primary" : "")}
              aria-pressed={pinned}
              onClick={() => void togglePin()}
              title={pinned ? t("modding.pinned") : t("modding.pin")}
            >
              {pinned ? `📌 ${t("modding.pinned")}` : `📌 ${t("modding.pin")}`}
            </button>
          )}
        </div>
      </div>

      {/* 双屏大工作区主体：左取料 + 右随身工具 */}
      <div
        ref={splitContainerRef}
        className="mod-split"
        style={{ "--mod-left-pct": `${splitPct}%` } as CSSProperties}
      >
        {/* 左侧：快速取料区 */}
        <section className="mod-left" aria-label={tw("mw.leftAria")}>
          <div className="mod-left-head">
            <div className="seg" role="tablist" aria-label={tw("mw.scopeAria")}>
              <button
                type="button"
                role="tab"
                aria-selected={scope === "avatar"}
                className={scope === "avatar" ? "on" : ""}
                disabled={!activeAvatarId}
                onClick={() => setScope("avatar")}
                title={activeAvatar ? tw("mw.avatarScopeTitle", { name: activeAvatar.name }) : tw("mw.selectAvatarFirst")}
              >
                {activeAvatar ? `${t("modding.scopeAdapted")} · ${activeAvatar.name}` : t("modding.scopeAdapted")}
              </button>
              <button
                type="button"
                role="tab"
                aria-selected={scope === "installed"}
                className={scope === "installed" ? "on" : ""}
                onClick={() => setScope("installed")}
              >
                {t("modding.scopeInstalled")}{installedIds.size > 0 ? ` (${installedIds.size})` : ""}
              </button>
              <button
                type="button"
                role="tab"
                aria-selected={scope === "loadouts"}
                className={scope === "loadouts" ? "on" : ""}
                onClick={() => setScope("loadouts")}
              >
                {t("modding.scopeLoadouts")}
              </button>
              <button
                type="button"
                role="tab"
                aria-selected={scope === "all"}
                className={scope === "all" ? "on" : ""}
                onClick={() => setScope("all")}
              >
                {t("modding.scopeAll")}
              </button>
            </div>
            {scope !== "loadouts" && (
              <>
                <div className="mod-search-row">
                  <input
                    type="search"
                    aria-label={t("modding.searchPlaceholder")}
                    placeholder={t("modding.searchPlaceholder")}
                    value={query}
                    onChange={(e) => setQuery(e.target.value)}
                  />
                  {scope !== "installed" && installedIds.size > 0 && (
                    <label className="chk" style={{ whiteSpace: "nowrap" }}>
                      <input
                        type="checkbox"
                        checked={onlyNotInstalled}
                        onChange={(e) => setOnlyNotInstalled(e.target.checked)}
                      />
                      {t("modding.onlyNotInstalled")}
                    </label>
                  )}
                </div>
                <SearchExpandedHint expanded={expandedTerms} query={query} />
              </>
            )}
            {scope !== "loadouts" && topCategories.length > 0 && (
              <div className="mod-cat-strip">
                <button
                  type="button"
                  className={"cat-chip" + (categoryId === "" ? " on" : "")}
                  onClick={() => setCategoryId("")}
                >
                  {t("common.all")}
                </button>
                {topCategories.map((c) => (
                  <button
                    key={c.id}
                    type="button"
                    className={"cat-chip" + (categoryId === c.id ? " on" : "")}
                    onClick={() => setCategoryId(categoryId === c.id ? "" : c.id)}
                  >
                    {tc(c.id, c.name)}
                  </button>
                ))}
                <span className="spacer" />
                <span className="hint">{t("search.resultSummary", { total: visibleItems.length })}{scope === "all" && total > visibleItems.length ? ` / ${total}` : ""}</span>
              </div>
            )}
          </div>

          <div ref={leftBodyRef} className="mod-left-body">
            {scope === "loadouts" ? (
              <div className="mod-loadouts-wrap">
                {activeAvatarId === null ? (
                  <div className="empty">{t("modding.emptyLoadoutsHint")}</div>
                ) : (
                  <Suspense fallback={<div className="pane-body"><Spinner /></div>}>
                    <LoadoutPanel
                      key={activeAvatarId}
                      avatarId={activeAvatarId}
                      active={true}
                      projects={props.projects}
                      onRegisterCurrentProject={props.onRegisterCurrentProject}
                      onToast={props.onToast}
                      onChanged={props.onLibraryChanged}
                      onOpenItem={(id) => openInspectItem(id)}
                      onOpenWorkbench={(loadoutScope) => {
                        setWorkbenchFocus(null);
                        setWorkbenchLoadout(loadoutScope);
                        setRightTab("workbench");
                      }}
                    />
                  </Suspense>
                )}
              </div>
            ) : itemsErr ? (
              <div className="pane-body"><div className="err">{itemsErr}</div></div>
            ) : itemsLoading && !visibleItems.length ? (
              <div className="empty"><Spinner /> {t("common.loading")}</div>
            ) : !visibleItems.length ? (
              <div className="empty">
                {scope === "installed"
                  ? t("modding.emptyInstalled")
                  : t("modding.emptyFiltered")}
              </div>
            ) : (
              (() => {
                const renderModCard = (it: ItemCardWeb) => {
                  const isSel = selectedItemId === it.id;
                  const isDragging = dragCard?.item.id === it.id;
                  const isInstalled = installedIds.has(it.id);
                  const catId = it.category?.subCategoryId || it.category?.categoryId || null;
                  const rawCatLabel = it.category?.subCategoryName || it.category?.categoryName || null;
                  const catLabel = rawCatLabel ? tc(catId, rawCatLabel) : null;
                  return (
                    <div
                      key={it.id}
                      className={"mod-card" + (isSel ? " on" : "") + (isDragging ? " dragging" : "")}
                      onPointerDown={(e) => startCardPointerDrag(e, it)}
                      onClick={() => {
                        if (suppressCardClickRef.current) return;
                        openInspectItem(it.id);
                      }}
                      title={it.title}
                    >
                      <div className="mod-card-thumb">
                        {it.coverUrl ? <img src={it.coverUrl} alt="" loading="lazy" decoding="async" draggable={false} /> : <div className="empty">{t("card.noImage")}</div>}
                        {isInstalled && <span className="mod-installed-pill">{t("modding.inProjectBadge")}</span>}
                      </div>
                      <div className="mod-card-info">
                        <div className="mod-card-title">{it.title}</div>
                        {shouldShowTranslatedSubtitle(it.titleZh, it.title, locale) && (
                          <div className="mod-card-title-zh" title={it.titleZh ?? undefined}>{it.titleZh}</div>
                        )}
                        <div className="mod-card-meta">
                          {catLabel && <Badge tone="busy">{catLabel}</Badge>}
                          <span className="hint">{t("modding.filesCount", { count: it.assetCount })} · {formatBytes(it.totalBytes)}</span>
                        </div>
                        <div className="mod-card-actions" onClick={(e) => e.stopPropagation()}>
                          <button
                            type="button"
                            className="btn tiny primary"
                            onClick={() => openImportForItem({ id: it.id, title: it.title })}
                            title={t("card.importUnity")}
                          >
                            {t("modding.cardImport")}
                          </button>
                          {isInstalled && editor && (
                            <button
                              type="button"
                              className="btn tiny ghost"
                              disabled={pingingId === it.id}
                              onClick={() => void doPingItem(it.id)}
                              title={t("inv.locateInUnity")}
                            >
                              {pingingId === it.id ? t("modding.cardLocating") : t("modding.cardLocate")}
                            </button>
                          )}
                          <button
                            type="button"
                            className="btn tiny ghost"
                            onClick={() => props.onOpenItemDetail(it.id)}
                            title={t("modding.openFullDetail")}
                          >
                            {t("modding.cardDetail")}
                          </button>
                        </div>
                      </div>
                    </div>
                  );
                };
                if (visibleItems.length > VIRTUAL_MOD_GRID_THRESHOLD) {
                  return <VirtualModGrid items={visibleItems} render={renderModCard} />;
                }
                return <div className="mod-grid">{visibleItems.map(renderModCard)}</div>;
              })()
            )}
          </div>
        </section>

        <div
          className={"mod-splitter" + (resizingSplit ? " active" : "")}
          role="separator"
          aria-orientation="vertical"
          aria-label={tw("mw.resizerAria")}
          title={tw("mw.resizerTitle")}
          onPointerDown={startSplitResize}
          onDoubleClick={resetSplitPct}
        />

        {/* 右侧：随身改模工具区（无弹窗遮挡） */}
        <aside
          ref={rightPaneRef}
          className={"mod-right" + (dragCard ? " drop-ready" : "") + (dragCard?.target ? " drop-over" : "")}
          aria-label={tw("mw.rightAria")}
        >
          <div className="mod-right-tabs" role="tablist">
            {tabOrder.map((tab) => {
              const isDropSlot = tab === "inspect" || tab === "workbench" || tab === "agent";
              return (
                <button
                  key={tab}
                  ref={(el) => {
                    tabBtnRefs.current[tab] = el;
                    if (tab === "inspect") inspectTabRef.current = el;
                    if (tab === "workbench") workbenchTabRef.current = el;
                    if (tab === "agent") agentTabRef.current = el;
                  }}
                  type="button"
                  role="tab"
                  aria-selected={rightTab === tab}
                  className={
                    "mod-rtab"
                    + (rightTab === tab ? " on" : "")
                    + (draggingTab === tab ? " tab-dragging" : "")
                    + (isDropSlot && dragCard ? " drop-target" : "")
                    + (isDropSlot && dragCard?.target === tab ? " drop-hover" : "")
                  }
                  onPointerDown={(e) => startTabDrag(e, tab)}
                  onClick={() => {
                    if (suppressTabClickRef.current) {
                      suppressTabClickRef.current = false;
                      return;
                    }
                    setRightTab(tab);
                  }}
                >
                  {rightTabLabels[tab]}
                </button>
              );
            })}
          </div>

          <div className="mod-right-body hub-pane">
            {dragCard && (
              <div className={"mod-drop-overlay" + (dragCard.target ? " active" : "")} aria-hidden="true">
                <div className="mod-drop-overlay-box">
                  <div className="mod-drop-overlay-icon">
                    {dragCard.target === "agent" ? "🤖" : dragCard.target === "workbench" ? "📦" : "📄"}
                  </div>
                  <div className="mod-drop-overlay-title">
                    {dragCard.target === "agent"
                      ? `🤖 ${t("modding.dropToAgent")}`
                      : dragCard.target === "workbench"
                        ? t("modding.dropToWorkbench")
                        : t("modding.dropToInspect")}
                  </div>
                  <div className="mod-drop-overlay-sub">
                    {dragCard.target === "agent"
                      ? t("modding.aiDropSub")
                      : dragCard.item.title}
                  </div>
                </div>
              </div>
            )}
            {rightTab === "inspect" && (
              <div className="mod-inspect-scroll">
                {autoFollow && lastFollowedLabel && (
                  <div className="notice" style={{ marginBottom: "10px", padding: "6px 10px" }}>
                    {tw("mw.followingPrefix")}<b>{lastFollowedLabel}</b>
                  </div>
                )}
                {extractResult && (
                  <div className="section" style={{ marginBottom: "12px", padding: "12px", border: "1px solid var(--accent)", borderRadius: "var(--radius)", background: "var(--bg-card)" }}>
                    <div className="row wrap" style={{ marginBottom: "6px" }}>
                      <b>{tw("mw.extractTitle", { root: extractResult.avatarRootName })}</b>
                      <span className="hint">{tw("mw.extractStats", { scanned: extractResult.scannedAssetsCount, matched: extractResult.matchedItems.length })}</span>
                      <span className="spacer" />
                      <button type="button" className="btn tiny ghost" onClick={() => setExtractResult(null)}>{tw("mw.close")}</button>
                    </div>
                    {!extractResult.matchedItems.length ? (
                      <div className="hint">{tw("mw.extractEmptyHint")}</div>
                    ) : (
                      <>
                        <div className="row wrap" style={{ gap: "6px", marginBottom: "8px" }}>
                          <input
                            type="text"
                            aria-label={tw("mw.loadoutNameAria")}
                            value={extractName}
                            onChange={(e) => setExtractName(e.target.value)}
                            placeholder={tw("mw.loadoutNamePlaceholder")}
                            style={{ flex: 1, minWidth: "160px" }}
                          />
                          <button
                            type="button"
                            className="btn tiny primary"
                            disabled={extractSaving || !extractName.trim() || extractPickedIds.size === 0}
                            onClick={() => void saveExtractedLoadout()}
                          >
                            {extractSaving ? tw("mw.savingLoadout") : tw("mw.saveAsLoadout", { count: extractPickedIds.size })}
                          </button>
                        </div>
                        <div style={{ display: "grid", gap: "6px", maxHeight: "260px", overflow: "auto" }}>
                          {extractResult.matchedItems.map((m) => (
                            <label key={m.itemId} className="row" style={{ gap: "8px", padding: "5px 6px", borderRadius: "7px", background: "var(--surface-inset)", cursor: "pointer" }}>
                              <input
                                type="checkbox"
                                checked={extractPickedIds.has(m.itemId)}
                                onChange={(e) => {
                                  const checked = e.target.checked;
                                  setExtractPickedIds((prev) => {
                                    const next = new Set(prev);
                                    if (checked) next.add(m.itemId);
                                    else next.delete(m.itemId);
                                    return next;
                                  });
                                }}
                              />
                              {m.coverImageId && <img src={mediaUrl(m.coverImageId, 96)} alt="" style={{ width: "30px", height: "30px", borderRadius: "5px", objectFit: "cover", flex: "none" }} />}
                              <div style={{ flex: 1, minWidth: 0 }}>
                                <div style={{ fontWeight: 600, fontSize: "12px", overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap" }}>{m.title}</div>
                                <div className="hint mono" style={{ fontSize: "11px", overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap" }} title={m.matchedPaths.join("\n")}>
                                  {tw("mw.matchMeta", { count: m.matchedCount, path: m.matchedPaths[0] ?? "" })}
                                </div>
                              </div>
                              <button type="button" className="btn tiny ghost" onClick={(e) => { e.preventDefault(); openInspectItem(m.itemId); }}>{tw("mw.view")}</button>
                            </label>
                          ))}
                        </div>
                      </>
                    )}
                  </div>
                )}
                {!selectedItemId ? (
                  <div className="mod-inspect-empty">
                    <div className="mod-inspect-empty-title">{t("modding.inspectEmptyTitle")}</div>
                    <p className="hint">{t("modding.inspectEmptyHint")}</p>
                    <ul className="hint mod-tips-list">
                      <li>{t("modding.inspectTip1")}</li>
                      <li>{t("modding.inspectTip2")}</li>
                      <li>{t("modding.inspectTip3")}</li>
                    </ul>
                    <div className="row wrap" style={{ marginTop: "12px", gap: "8px" }}>
                      <button type="button" className="btn primary" onClick={() => setRightTab("workbench")}>{t("modding.openWorkbench")}</button>
                      <button type="button" className="btn" disabled={!editor} onClick={() => { setRightTab("lookup"); setLookupKey((k) => k + 1); }}>{t("modding.lookupSelection")}</button>
                    </div>
                  </div>
                ) : detailLoading && !selectedDetail ? (
                  <div className="empty">
                    <Spinner /> {t("common.loading")}
                    <button type="button" className="btn tiny ghost" style={{ marginLeft: "8px" }} onClick={clearInspectSelection}>{t("modding.clearInspect")}</button>
                  </div>
                ) : detailErr ? (
                  <div className="pane-body">
                    <div className="err">{detailErr}</div>
                    <button type="button" className="btn tiny" style={{ marginTop: "8px" }} onClick={clearInspectSelection}>{t("modding.clearInspect")}</button>
                  </div>
                ) : selectedDetail ? (() => {
                  const resolvedTitleZh = (localTitleZh ?? selectedDetail.titleZh ?? selectedDetail.item.title_zh ?? "").trim();
                  const displayTitleZh = shouldShowTranslatedSubtitle(resolvedTitleZh, selectedDetail.item.title, locale) ? resolvedTitleZh : "";
                  const storedDesc = (selectedDetail.descriptionZh ?? selectedDetail.item.description_zh ?? "").trim();
                  const storedDescMatches = matchesTranslateTargetLang(storedDesc, translateTargetLang);
                  const resolvedDescForLang = (descByLang[translateTargetLang] ?? (storedDescMatches ? storedDesc : "")).trim();
                  const origDesc = (selectedDetail.item.description ?? "").trim();
                  const shownDesc = showDescZh && resolvedDescForLang ? resolvedDescForLang : origDesc;
                  const toggleTranslateDesc = async () => {
                    if (translating) return;
                    if (showDescZh) {
                      setShowDescZh(false);
                      return;
                    }
                    if (resolvedDescForLang) {
                      setShowDescZh(true);
                      return;
                    }
                    setTranslating(true);
                    try {
                      const res = await translateItem(selectedDetail.item.id, {
                        fields: ["title", "description"],
                        targetLang: translateTargetLang,
                        force: true,
                        persist: true,
                      });
                      if (res.titleZh !== undefined) setLocalTitleZh(res.titleZh);
                      const textOut = (res.descriptionZh ?? "").trim();
                      if (textOut) {
                        setDescByLang((prev) => ({ ...prev, [translateTargetLang]: textOut }));
                        setShowDescZh(true);
                      } else {
                        props.onToast("info", t("settings.translateTargetLang") + ": " + getTranslateTargetLabel(translateTargetLang));
                      }
                    } catch (e) {
                      props.onToast("bad", describeError(e));
                    } finally {
                      setTranslating(false);
                    }
                  };
                  return (
                  <div className="mod-inspect-content">
                    <div className="mod-inspect-hero">
                      <div className="mod-inspect-cover">
                        {selectedDetail.images[0]
                          ? <img src={mediaUrl(selectedDetail.item.cover_image_id ?? selectedDetail.images[0].id, 240)} alt="" />
                          : <div className="empty">{t("card.noImage")}</div>}
                      </div>
                      <div className="mod-inspect-meta">
                        <div className="mod-inspect-title-row">
                          <div style={{ flex: 1, minWidth: 0 }}>
                            <h3 className="mod-inspect-title">{selectedDetail.item.title}</h3>
                            {displayTitleZh && <div className="detail-title-zh" title={displayTitleZh}>{displayTitleZh}</div>}
                          </div>
                          <button
                            type="button"
                            className="btn tiny ghost mod-inspect-clear"
                            onClick={clearInspectSelection}
                            title={t("modding.clearInspect")}
                          >
                            ✕ {t("modding.clearInspect")}
                          </button>
                        </div>
                        <div className="row wrap" style={{ gap: "6px" }}>
                          {selectedDetail.item.source_url ? (
                            <a className="btn tiny" href={selectedDetail.item.source_url} target="_blank" rel="noreferrer">
                              {selectedDetail.item.source_site === "local" ? t("card.sourceLocal") : SITE_LABEL[selectedDetail.item.source_site]} {selectedDetail.item.source_item_id ?? ""} ↗
                            </a>
                          ) : (
                            <Badge tone="muted">{selectedDetail.item.source_site === "local" ? t("card.sourceLocal") : SITE_LABEL[selectedDetail.item.source_site]}</Badge>
                          )}
                          {selectedDetail.item.shop_name && <span className="hint">{selectedDetail.item.shop_name}</span>}
                          {installedIds.has(selectedDetail.item.id) && <Badge tone="ok">{t("modding.inProjectBadge")}</Badge>}
                        </div>
                        <div className="row wrap" style={{ gap: "6px", marginTop: "6px" }}>
                          <button
                            type="button"
                            className="btn tiny primary"
                            onClick={() => openImportForItem({ id: selectedDetail.item.id, title: selectedDetail.item.title })}
                          >
                            {t("card.importUnity")}
                          </button>
                          {editor && (
                            <button
                              type="button"
                              className="btn tiny"
                              disabled={pingingId === selectedDetail.item.id}
                              onClick={() => void doPingItem(selectedDetail.item.id)}
                              title={t("inv.locateInUnity")}
                            >
                              {pingingId === selectedDetail.item.id ? t("modding.cardLocating") : `🎯 ${t("inv.locateInUnity")}`}
                            </button>
                          )}
                          <button
                            type="button"
                            className="btn tiny"
                            onClick={() => props.onOpenItemDetail(selectedDetail.item.id)}
                          >
                            {t("modding.openFullDetail")}
                          </button>
                          {canReveal && selectedDetail.assets[0] && (
                            <button
                              type="button"
                              className="btn tiny ghost"
                              onClick={() => void window.assetVaultDesktop?.revealLibraryFile?.(selectedDetail.assets[0]!.id)}
                            >
                              {t("modding.openSourceDir")}
                            </button>
                          )}
                        </div>
                      </div>
                    </div>

                    {origDesc && (
                      <div className={"item-detail-desc-card" + (descExpanded ? " expanded" : "")}>
                        <div className="item-detail-desc-head">
                          <span>{t("detail.description")}{showDescZh && resolvedDescForLang ? ` (${getTranslateTargetLabel(translateTargetLang)})` : ""}</span>
                          <div className="item-detail-desc-actions">
                            <button
                              type="button"
                              className={"btn tiny" + (showDescZh ? " primary" : " ghost")}
                              disabled={translating}
                              onClick={() => void toggleTranslateDesc()}
                            >
                              {translating ? t("modding.translating") : showDescZh ? t("modding.showOriginal") : t("modding.translateDesc")}
                            </button>
                            {shownDesc.length > 260 && (
                              <button type="button" className="btn tiny ghost" onClick={() => setDescExpanded((v) => !v)}>
                                {descExpanded ? t("modding.collapse") : t("modding.expandAll")}
                              </button>
                            )}
                          </div>
                        </div>
                        <div className="item-detail-desc-scroll">
                          <div className="item-detail-description">{renderLinkedText(shownDesc)}</div>
                        </div>
                      </div>
                    )}

                    <div className="mod-inspect-files">
                      <div className="row wrap" style={{ marginBottom: "6px", gap: "6px" }}>
                        <b>{t("modding.localFilesCount", { count: selectedDetail.assets.length })}</b>
                        {editor && (
                          <>
                            <span className="hint mono" style={{ overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap", maxWidth: "280px" }} title={unityTargetFolder || "Assets"}>
                              {t("modding.sendTarget")}{unityTargetFolder || "Assets"}
                            </span>
                            <button type="button" className="btn tiny ghost" onClick={refreshTargetFolder} title={t("modding.refreshTarget")}>
                              {t("modding.refreshTarget")}
                            </button>
                          </>
                        )}
                      </div>
                      {!selectedDetail.assets.length ? (
                        <div className="hint">{t("modding.noLocalFiles")}</div>
                      ) : (
                        selectedDetail.assets.map((asset) => (
                          <ArchiveView key={asset.id} asset={asset} unityConnected={!!editor} onToast={props.onToast} />
                        ))
                      )}
                    </div>
                  </div>
                  );
                })() : null}
              </div>
            )}

            {(visitedTabs.has("agent") || rightTab === "agent") && (
              <div className="hub-pane" style={{ display: rightTab === "agent" ? "flex" : "none" }}>
                <Suspense fallback={<div className="pane-body"><Spinner /></div>}>
                  <ModdingAgentPanel
                    projectPath={editorPath}
                    projectName={editorName}
                    unityConnected={!!editor}
                    selectedItemId={selectedItemId}
                    selectedItemTitle={selectedDetail?.item.title ?? null}
                    activeAvatarName={activeAvatar?.name ?? null}
                    onOpenInspectItem={openInspectItem}
                    onOpenAiSettings={props.onOpenAiSettings}
                    configRefreshKey={props.agentConfigRevision}
                    onToast={props.onToast}
                    pendingAttachItem={pendingAgentItem}
                    onClearPendingAttachItem={clearPendingAgentItem}
                  />
                </Suspense>
              </div>
            )}

            {(visitedTabs.has("workbench") || rightTab === "workbench") && (
              <div className="hub-pane" style={{ display: rightTab === "workbench" ? "flex" : "none" }}>
                <Suspense fallback={<div className="pane-body"><Spinner /></div>}>
                  <AvatarWorkbench
                    embedded
                    key={`wb-${workbenchFocus?.itemId ?? "all"}-${workbenchLoadout?.id ?? "none"}`}
                    focus={workbenchFocus}
                    loadout={workbenchLoadout}
                    projects={props.projects}
                    unity={props.unity}
                    initialAvatarId={activeAvatarId}
                    onImported={() => setInventoryRev((r) => r + 1)}
                    onClose={() => { setWorkbenchFocus(null); setWorkbenchLoadout(null); setRightTab("inspect"); }}
                    onToast={props.onToast}
                  />
                </Suspense>
              </div>
            )}

            {rightTab === "lookup" && (
              <Suspense fallback={<div className="pane-body"><Spinner /></div>}>
                <UnitySelectionLookup
                  key={lookupKey}
                  onClose={() => setRightTab("inspect")}
                  onChoose={handleLookupChoose}
                />
              </Suspense>
            )}

            {rightTab === "timeline" && (
              <Suspense fallback={<div className="pane-body"><Spinner /></div>}>
                <ProjectTimeline
                  embedded
                  projects={props.projects}
                  preferredProjectPath={editorPath || null}
                  refreshSignal={timelineRefresh}
                  onClose={() => setRightTab("inspect")}
                  onRegisterCurrentProject={props.onRegisterCurrentProject}
                  onProjectsChanged={props.onProjectsChanged}
                />
              </Suspense>
            )}

            {rightTab === "tools" && (
              <div className="mod-tools-wrap">
                <div className="mod-tools-subbar">
                  <div className="seg">
                    <button type="button" className={toolsSub === "inventory" ? "on" : ""} onClick={() => setToolsSub("inventory")}>{t("modding.toolsInventory")}</button>
                    <button type="button" className={toolsSub === "avatar-health" ? "on" : ""} onClick={() => setToolsSub("avatar-health")}>{t("modding.toolsHealth")}</button>
                    <button type="button" className={toolsSub === "history" ? "on" : ""} onClick={() => setToolsSub("history")}>{t("modding.toolsHistory")}</button>
                    <button type="button" className={toolsSub === "mcp-install" ? "on" : ""} onClick={() => setToolsSub("mcp-install")}>{t("modding.toolsMcp")}</button>
                  </div>
                </div>
                <div className="mod-tools-pane hub-pane">
                  <Suspense fallback={<div className="pane-body"><Spinner /></div>}>
                    {toolsSub === "inventory" && (
                      <ProjectInventoryPanel
                        embedded
                        unity={props.unity}
                        onClose={() => setRightTab("inspect")}
                        hidden={false}
                        onRecover={(focus) => {
                          setWorkbenchLoadout(null);
                          setWorkbenchFocus(focus);
                          setRightTab("workbench");
                        }}
                        onOpenItem={(id) => openInspectItem(id)}
                      />
                    )}
                    {toolsSub === "avatar-health" && (
                      <AvatarHealthPanel embedded unity={props.unity} onClose={() => setRightTab("inspect")} />
                    )}
                    {toolsSub === "history" && (
                      <ImportHistoryPanel embedded onClose={() => setRightTab("inspect")} />
                    )}
                    {toolsSub === "mcp-install" && (
                      <UnityMcpPanel
                        embedded
                        projects={props.projects}
                        unity={props.unity}
                        onClose={() => setRightTab("inspect")}
                        onToast={props.onToast}
                      />
                    )}
                  </Suspense>
                </div>
              </div>
            )}
          </div>
        </aside>
      </div>
      {dragCard && (
        <div
          className={"mod-drag-ghost" + (dragCard.target ? " hit" : "")}
          style={{ left: `${dragCard.x + 14}px`, top: `${dragCard.y + 14}px` }}
          aria-hidden="true"
        >
          <div className="mod-drag-ghost-thumb">
            {dragCard.item.coverUrl
              ? <img src={dragCard.item.coverUrl} alt="" draggable={false} />
              : <span>{tw("mw.assetFallback")}</span>}
          </div>
          <div className="mod-drag-ghost-body">
            <div className="mod-drag-ghost-title">{dragCard.item.title}</div>
            <div className="mod-drag-ghost-hint">
              {dragCard.target === "agent"
                ? `🤖 ${t("modding.dropToAgent")}`
                : dragCard.target === "workbench"
                  ? `📦 ${t("modding.dropToWorkbench")}`
                  : `📄 ${t("modding.dropToInspect")}`}
            </div>
          </div>
        </div>
      )}
    </div>
  );
}
