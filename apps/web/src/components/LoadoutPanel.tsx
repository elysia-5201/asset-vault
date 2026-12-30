import { safeExternalUrl } from "../shared/safe-url";
/**
 * 搭配清单面板（avatar-loadouts spec §7.2；P3-T4）。
 *
 * 真实读写已准 9 端点（apps/server/src/http/routes/loadouts.ts）：
 * 清单选择/新建/改名/删除（确认「只删清单，不删素材」）、条目卡（标题/状态 chip/只读证据/备注）、
 * 移出（不删 item 与素材）、回收站开关、拖拽只提交可见行。
 *
 * 边界：
 * - 状态是手动声明（准备使用/已导入（手动）/已验证（手动）），证据只读；不一致只提示、不自动改写。
 * - counts 三口径分开：stateCounts（整份清单，含回收站条目）/ trashedCount / 当前列表 total。
 * - 改名/改状态/改备注都用详情里的数值 version 做 CAS；缺 version 就拒绝提交，不拿 0/undefined 兜底。
 * - 父挂载（AvatarRail 入口、ItemDetail 按钮）归 P1-T5/task34；本组件只提供可接 props，不假称已主 UI 可用。
 */
import { useCallback, useEffect, useMemo, useRef, useState, type CSSProperties } from "react";
import { createPortal } from "react-dom";
import {
  ApiError, cloneLoadout, collectLoadout, createLoadout, deleteLoadout, describeError, getLoadout, getLoadoutCheck, getProjectUsage, listAvatarLoadouts,
  mediaUrl, patchLoadout, patchLoadoutItem, removeLoadoutItem, reorderLoadoutItems, scanProjectUsage, type ProjectRow,
} from "../api";
import type { Loadout, LoadoutDetail, LoadoutItem, LoadoutState } from "../types";
import {
  conflictHint, countsCaption, evidenceLabel, evidenceMark, formatPackageOptions, listTotalCaption,
  reorderPayload, shortPackageLabel, stateLabel, visibleReorderIds,
} from "../loadout-view";
import { useToolsT } from "../i18n/modules/tools";
import { Badge, Section, Spinner } from "./ui";
import { LoadoutMaterialPicker } from "./LoadoutMaterialPicker";
import type { LoadoutWorkbenchScope } from "../loadout-workbench";
import type { LoadoutCheck, LoadoutCheckState, LoadoutCompatibility, LoadoutImportState, LoadoutPackageOption } from "@core/loadout-outfit";
import "./outfit.css";

const STATES: LoadoutState[] = ["planned", "imported", "verified"];
const CHECK_KEYS: Record<LoadoutCheckState, Parameters<ReturnType<typeof useToolsT>>[0]> = {
  ready: "loadout.check.ready", missing: "loadout.check.missing", needs_choice: "loadout.check.needs_choice", changed: "loadout.check.changed", unindexed: "loadout.check.unindexed",
};
const COMPAT_KEYS: Record<LoadoutCompatibility, Parameters<ReturnType<typeof useToolsT>>[0]> = {
  confirmed: "loadout.compat.confirmed", needs_confirmation: "loadout.compat.needs_confirmation", incompatible: "loadout.compat.incompatible",
};
const IMPORT_KEYS: Record<LoadoutImportState, Parameters<ReturnType<typeof useToolsT>>[0]> = {
  pending: "loadout.import.pending", importing: "loadout.import.importing", verified: "loadout.import.verified", partial_success: "loadout.import.partial_success", failed: "loadout.import.failed",
  unknown: "loadout.import.unknown", cancelled: "loadout.import.cancelled",
};

/**
 * 自定义右对齐素材包选择器：
 * 替代原生 <select>，避免超长嵌套包名撑爆窗口飞出屏幕外；
 * 自动剥离公共前缀、两行清晰展示（叶子包名 + 差异子路径），选项多时支持即时搜索。
 */
function LoadoutPackagePicker(props: {
  itemTitle: string;
  options: LoadoutPackageOption[];
  selectedUnitId: number | null;
  pinnedLabel: string | null;
  disabled: boolean;
  onSelect: (unitId: number | null) => void;
}) {
  const tt = useToolsT();
  const [open, setOpen] = useState(false);
  const [query, setQuery] = useState("");
  const [pos, setPos] = useState<CSSProperties | null>(null);
  const triggerRef = useRef<HTMLButtonElement>(null);
  const popoverRef = useRef<HTMLDivElement>(null);

  const formatted = useMemo(() => formatPackageOptions(props.options), [props.options]);
  const selected = formatted.find((o) => o.unitId === props.selectedUnitId) ?? null;
  const filtered = useMemo(() => {
    const q = query.trim().toLowerCase();
    if (!q) return formatted;
    return formatted.filter((o) => o.name.toLowerCase().includes(q) || o.subpath.toLowerCase().includes(q) || o.fullLabel.toLowerCase().includes(q));
  }, [formatted, query]);

  const computePos = useCallback(() => {
    const rect = triggerRef.current?.getBoundingClientRect();
    if (!rect || typeof window === "undefined") return;
    const width = Math.min(440, Math.max(260, window.innerWidth - 24));
    const left = Math.max(12, Math.min(rect.right - width, window.innerWidth - width - 12));
    const spaceBelow = window.innerHeight - rect.bottom - 14;
    const openUp = spaceBelow < 240 && rect.top > spaceBelow;
    const maxHeight = Math.max(150, Math.min(340, openUp ? rect.top - 16 : spaceBelow));
    setPos(openUp
      ? { left, bottom: window.innerHeight - rect.top + 6, width, maxHeight }
      : { left, top: rect.bottom + 6, width, maxHeight });
  }, []);

  useEffect(() => {
    if (!open) return;
    computePos();
    const onPointerDown = (e: PointerEvent) => {
      const target = e.target as Node | null;
      if (!target) return;
      if (triggerRef.current?.contains(target) || popoverRef.current?.contains(target)) return;
      setOpen(false);
    };
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        e.preventDefault();
        e.stopImmediatePropagation();
        setOpen(false);
        triggerRef.current?.focus();
      }
    };
    const onScrollOrResize = (e: Event) => {
      if (e.type === "scroll" && popoverRef.current?.contains(e.target as Node | null)) return;
      computePos();
    };
    document.addEventListener("pointerdown", onPointerDown, true);
    window.addEventListener("keydown", onKeyDown, true);
    window.addEventListener("resize", onScrollOrResize);
    window.addEventListener("scroll", onScrollOrResize, true);
    return () => {
      document.removeEventListener("pointerdown", onPointerDown, true);
      window.removeEventListener("keydown", onKeyDown, true);
      window.removeEventListener("resize", onScrollOrResize);
      window.removeEventListener("scroll", onScrollOrResize, true);
    };
  }, [open, computePos]);

  const triggerText = selected
    ? selected.name
    : props.pinnedLabel
      ? shortPackageLabel(props.pinnedLabel)
      : tt("loadout.pkg.select", { count: props.options.length });

  return (
    <>
      <button
        ref={triggerRef}
        type="button"
        className={`btn tiny outfit-pkg-trigger${selected ? " pinned" : ""}`}
        aria-label={tt("loadout.pkg.aria", { title: props.itemTitle })}
        aria-haspopup="listbox"
        aria-expanded={open}
        disabled={props.disabled}
        title={selected?.fullLabel ?? props.pinnedLabel ?? tt("loadout.pkg.candidatesTitle", { count: props.options.length })}
        onClick={() => { setQuery(""); setOpen((v) => !v); }}
      >
        <span className="outfit-pkg-trigger-label">{triggerText}</span>
        <span className="outfit-pkg-caret" aria-hidden="true">▾</span>
      </button>
      {open && pos && (() => {
        const popover = (
          <div
            ref={popoverRef}
            className="outfit-pkg-popover"
            style={pos}
            role="dialog"
            aria-label={tt("loadout.pkg.dialogAria", { title: props.itemTitle })}
            onClick={(e) => e.stopPropagation()}
          >
            <div className="outfit-pkg-pop-head">
              <span className="hint">{tt("loadout.pkg.candidates", { count: formatted.length })}</span>
              {props.pinnedLabel && (
                <button
                  type="button"
                  className="btn tiny ghost"
                  onClick={() => { setOpen(false); props.onSelect(null); }}
                >
                  {tt("loadout.pkg.unpin")}
                </button>
              )}
            </div>
            {formatted.length >= 5 && (
              <div className="outfit-pkg-search">
                <input
                  type="search"
                  autoFocus
                  placeholder={tt("loadout.pkg.filterPlaceholder")}
                  value={query}
                  onChange={(e) => setQuery(e.target.value)}
                />
              </div>
            )}
            <div className="outfit-pkg-list" role="listbox">
              {filtered.map((opt) => {
                const active = opt.unitId === props.selectedUnitId;
                return (
                  <button
                    key={opt.unitId}
                    type="button"
                    role="option"
                    aria-selected={active}
                    className={`outfit-pkg-opt${active ? " on" : ""}`}
                    title={opt.fullLabel}
                    onClick={() => { setOpen(false); props.onSelect(opt.unitId); }}
                  >
                    <span className="outfit-pkg-opt-top">
                      <span className="outfit-pkg-name">{opt.name}</span>
                      {active && <span className="outfit-pkg-check">✓</span>}
                    </span>
                    {opt.subpath && <span className="outfit-pkg-path">{opt.subpath}</span>}
                  </button>
                );
              })}
              {filtered.length === 0 && <div className="hint" style={{ padding: "12px", textAlign: "center" }}>{tt("loadout.pkg.noMatch")}</div>}
            </div>
          </div>
        );
        return typeof document !== "undefined" ? createPortal(popover, document.body) : popover;
      })()}
    </>
  );
}
type ProjectUsage = { id: number; refs: Map<number, number> } | { id: number; error: string };

export interface LoadoutPanelProps {
  /** 面板只操作当前模型的清单。 */
  avatarId: number;
  /** 父可指定初始清单；缺省选第一份。 */
  initialLoadoutId?: number | null;
  onToast?: (kind: "ok" | "bad" | "info", text: string) => void;
  /** 清单/条目变化后通知父刷新（例如头像轨计数）。 */
  onChanged?: () => void;
  onOpenWorkbench?: (scope: LoadoutWorkbenchScope) => void;
  projects?: ProjectRow[];
  onRegisterCurrentProject?: () => Promise<number>;
  onOpenItem?: (itemId: number) => void;
  active?: boolean;
}

export function LoadoutPanel(props: LoadoutPanelProps) {
  const tt = useToolsT();
  const [loadouts, setLoadouts] = useState<Loadout[]>([]);
  const [selectedId, setSelectedId] = useState<number | null>(props.initialLoadoutId ?? null);
  const [loadedDetail, setDetail] = useState<LoadoutDetail | null>(null);
  const detail = loadedDetail?.loadout.id === selectedId ? loadedDetail : null;
  const detailRequest = useRef(0);
  const [loading, setLoading] = useState(true);
  const [detailLoading, setDetailLoading] = useState(false);
  const [error, setError] = useState("");
  const [busy, setBusy] = useState("");
  const [includeTrashed, setIncludeTrashed] = useState(false);
  const [newName, setNewName] = useState("");
  const [cloneName, setCloneName] = useState("");
  const [renaming, setRenaming] = useState("");
  const [confirmDelete, setConfirmDelete] = useState<number | null>(null);
  const [noteDraft, setNoteDraft] = useState<Record<number, string>>({});
  const [expandedRows, setExpandedRows] = useState<Record<number, boolean>>({});
  const [dragId, setDragId] = useState<number | null>(null);
  const [pickingFor, setPickingFor] = useState<number | null>(null);
  const [workbenchSelection, setWorkbenchSelection] = useState<number[]>([]);
  const [selectedProjectId, setSelectedProjectId] = useState<number | null>(null);
  const project = props.projects?.find((row) => row.id === selectedProjectId);
  const projectId = project?.id;
  const [usage, setUsage] = useState<ProjectUsage | null>(null);
  const [usageRevision, setUsageRevision] = useState(0);
  const [scanning, setScanning] = useState(false);
  const [scanNotice, setScanNotice] = useState("");
  const [registering, setRegistering] = useState(false);
  const [checked, setChecked] = useState<{ report: LoadoutCheck; projectPath?: string } | null>(null);
  const [checking, setChecking] = useState(false);
  const [checkError, setCheckError] = useState("");
  const [checkRevision, setCheckRevision] = useState(0);
  const [avatarVersionDraft, setAvatarVersionDraft] = useState("");
  const projectPath = project?.path || undefined;
  const detailVersion = detail?.loadout.version;
  const check = checked?.report.loadoutId === selectedId && checked?.report.version === detailVersion
    && checked.projectPath === projectPath ? checked.report : null;
  const currentUsage = usage?.id === projectId ? usage : null;
  const projectRefs = currentUsage && "refs" in currentUsage ? currentUsage.refs : null;

  const toast = (kind: "ok" | "bad" | "info", text: string) => props.onToast?.(kind, text);

  useEffect(() => {
    if (projectId === undefined) return;
    const controller = new AbortController();
    getProjectUsage(projectId, controller.signal).then(({ items }) => {
      if (controller.signal.aborted) return;
      const refs = new Map(items.filter((item) => item.files > 0).map((item) => [item.itemId, item.files]));
      setUsage({ id: projectId, refs });
    }).catch((e) => {
      if (!controller.signal.aborted) setUsage({ id: projectId, error: describeError(e) });
    });
    return () => controller.abort();
  }, [projectId, usageRevision]);

  const reloadUsage = () => {
    setUsage(null);
    setUsageRevision((n) => n + 1);
  };

  const selectProject = (id: number | null) => {
    if (id === selectedProjectId) return;
    setSelectedProjectId(id);
    setUsage(null);
    setScanNotice("");
  };

  const register = async () => {
    if (!props.onRegisterCurrentProject || registering) return;
    setRegistering(true);
    try {
      selectProject(await props.onRegisterCurrentProject());
    } catch (e) {
      toast("bad", describeError(e));
    } finally {
      setRegistering(false);
    }
  };

  const scan = async () => {
    if (!project || scanning) return;
    setScanning(true);
    setScanNotice("");
    try {
      const result = await scanProjectUsage(project.id);
      if (result.truncated || result.remaining) {
        setScanNotice(tt("loadout.scanPartialNotice"));
      }
      reloadUsage();
    } catch (e) {
      toast("bad", tt("loadout.scanFailed", { err: describeError(e) }));
    } finally {
      setScanning(false);
    }
  };

  const loadList = useCallback(() => {
    setLoading(true); setError("");
    listAvatarLoadouts(props.avatarId)
      .then((res) => {
        setLoadouts(res.loadouts);
        setSelectedId((cur) => {
          if (cur !== null && res.loadouts.some((l) => l.id === cur)) return cur;
          const wanted = props.initialLoadoutId;
          if (wanted !== undefined && wanted !== null && res.loadouts.some((l) => l.id === wanted)) return wanted;
          return res.loadouts.length ? res.loadouts[0].id : null;
        });
      })
      .catch((e) => setError(describeError(e)))
      .finally(() => setLoading(false));
  }, [props.avatarId, props.initialLoadoutId]);

  const loadDetail = useCallback(() => {
    const request = ++detailRequest.current;
    if (selectedId === null) { setDetail(null); setDetailLoading(false); return; }
    setDetailLoading(true); setError("");
    const loadAll = async () => {
      const options = { includeTrashedItems: includeTrashed, limit: 500 };
      const first = await getLoadout(selectedId, options);
      const items = [...first.items];
      const seen = new Set(items.map((item) => item.itemId));
      while (items.length < first.total && request === detailRequest.current) {
        const page = await getLoadout(selectedId, { ...options, offset: items.length });
        if (page.total !== first.total || page.loadout.version !== first.loadout.version || !page.items.length
          || page.items.some((item) => seen.has(item.itemId))) throw new Error(tt("loadout.updatedReload"));
        for (const item of page.items) seen.add(item.itemId);
        items.push(...page.items);
      }
      return { ...first, items };
    };
    loadAll()
      .then((res) => { if (request === detailRequest.current) setDetail(res); })
      .catch((e) => { if (request === detailRequest.current) setError(describeError(e)); })
      .finally(() => { if (request === detailRequest.current) setDetailLoading(false); });
  }, [selectedId, includeTrashed]);

  useEffect(() => { loadList(); }, [loadList]);
  useEffect(() => {
    setWorkbenchSelection([]);
    setRenaming("");
    setConfirmDelete(null);
    setNoteDraft({});
    setExpandedRows({});
  }, [selectedId]);
  useEffect(() => { setAvatarVersionDraft(detail?.loadout.avatarVersion ?? ""); }, [selectedId, detail?.loadout.avatarVersion]);
  useEffect(() => {
    if (props.active === false || selectedId === null || detailVersion === undefined) { setChecking(false); return; }
    const controller = new AbortController();
    setChecking(true);
    setCheckError("");
    void getLoadoutCheck(selectedId, projectPath, controller.signal)
      .then((report) => { if (!controller.signal.aborted) setChecked({ report, projectPath }); })
      .catch((error) => { if (!controller.signal.aborted) setCheckError(describeError(error)); })
      .finally(() => { if (!controller.signal.aborted) setChecking(false); });
    return () => controller.abort();
  }, [props.active, selectedId, detailVersion, projectPath, checkRevision]);
  useEffect(() => {
    loadDetail();
    return () => { detailRequest.current += 1; };
  }, [loadDetail]);

  /** 统一执行：409 明确「已被其他操作修改，请刷新」并重载（本地 version 已过期）。 */
  const run = (key: string, p: Promise<unknown>, okText: string, after?: () => void) => {
    setBusy(key);
    p.then(() => { toast("ok", okText); after?.(); loadList(); loadDetail(); props.onChanged?.(); })
      .catch((e) => {
        if (e instanceof ApiError && e.status === 409) {
          toast("bad", tt("common.conflictReload", { err: describeError(e) }));
          loadList(); loadDetail();
        } else toast("bad", describeError(e));
      })
      .finally(() => setBusy(""));
  };

  const create = () => {
    const name = newName.trim();
    if (!name) { toast("bad", tt("loadout.nameRequired")); return; }
    setBusy("create");
    createLoadout(props.avatarId, { name })
      .then((res) => {
        setNewName("");
        setSelectedId(res.loadout.id);
        setPickingFor(res.loadout.id);
        toast("ok", tt("loadout.created", { name: res.loadout.name }));
        loadList();
        props.onChanged?.();
      })
      .catch((e) => toast("bad", describeError(e)))
      .finally(() => setBusy(""));
  };

  const clone = () => {
    if (!detail) return;
    const name = (cloneName || `${detail.loadout.name} ${tt("loadout.copySuffix")}`).trim();
    if (!name) { toast("bad", tt("loadout.cloneNameRequired")); return; }
    setBusy("clone");
    cloneLoadout(detail.loadout.id, { name })
      .then(({ loadout, copied }) => {
        setCloneName(""); setSelectedId(loadout.id); loadList();
        toast("ok", tt("loadout.cloned", { copied }));
        props.onChanged?.();
      })
      .catch((e) => toast("bad", describeError(e)))
      .finally(() => setBusy(""));
  };

  const cloneCard = (source: Loadout) => {
    if (busy !== "") return;
    const base = Array.from(source.name).slice(0, 68).join("");
    const names = new Set(loadouts.map((loadout) => loadout.name.toLowerCase()));
    const suffixLabel = tt("loadout.copySuffix");
    let name = base + " " + suffixLabel;
    for (let suffix = 2; names.has(name.toLowerCase()); suffix++) name = base + " " + suffixLabel + " " + suffix;
    setBusy("clone-card:" + source.id);
    cloneLoadout(source.id, { name })
      .then(({ loadout, copied }) => {
        setSelectedId(loadout.id); loadList();
        toast("ok", tt("loadout.clonedCard", { copied }));
        props.onChanged?.();
      })
      .catch((e) => toast("bad", describeError(e)))
      .finally(() => setBusy(""));
  };

  const rename = () => {
    if (!detail) return;
    const name = renaming.trim();
    if (!name) { toast("bad", tt("loadout.nameRequired")); return; }
    const version = detail.loadout.version;
    // 真正 CAS：必须用详情里的数值 version；缺就拒绝，不拿 0/undefined 兜底。
    if (typeof version !== "number") { toast("bad", tt("loadout.missingVersion")); return; }
    run("rename", patchLoadout(detail.loadout.id, { name, expectedVersion: version }), tt("loadout.renamed", { name }), () => setRenaming(""));
  };

  const saveOutfitMetadata = (patch: { coverImageId?: number | null; avatarVersion?: string | null }) => {
    if (!detail || typeof detail.loadout.version !== "number") return;
    run("outfit-meta", patchLoadout(detail.loadout.id, { ...patch, expectedVersion: detail.loadout.version }), tt("loadout.settingsSaved"), () => {
      if (patch.avatarVersion !== undefined) setAvatarVersionDraft(patch.avatarVersion ?? "");
    });
  };

  const refreshCheck = () => setCheckRevision((before) => before + 1);

  const collect = async () => {
    if (!detail || typeof detail.loadout.version !== "number" || busy !== "") return;
    setBusy("collect");
    try {
      const result = await collectLoadout(detail.loadout.id, { expectedVersion: detail.loadout.version, projectPath });
      setChecked({ report: result, projectPath }); loadList(); loadDetail(); props.onChanged?.();
      toast("ok", result.collected ? tt("loadout.collected", { count: result.collected }) : tt("loadout.collectNeedsAction"));
    } catch (e) {
      toast("bad", describeError(e));
      if (e instanceof ApiError && e.status === 409) { loadList(); loadDetail(); }
    }
    finally { setBusy(""); }
  };

  /**
   * 删除清单：成功后只清选择/详情/错误并刷新列表，**不走 run 的详情重载** ——
   * run 的 loadDetail 闭包持有删除前的 selectedId，会 GET 已删 id 触发 404 横幅。
   */
  const removeLoadout = (l: Loadout) => {
    setConfirmDelete(null);
    setBusy("delete:" + l.id);
    return deleteLoadout(l.id)
      .then(() => {
        toast("ok", tt("loadout.deleted", { name: l.name }));
        if (selectedId === l.id) { setSelectedId(null); setDetail(null); setError(""); }
        loadList();
        props.onChanged?.();
      })
      .catch((e) => toast("bad", describeError(e)))
      .finally(() => setBusy(""));
  };

  const setState = (it: LoadoutItem, state: LoadoutState) => {
    if (!detail) return;
    run("state:" + it.itemId, patchLoadoutItem(detail.loadout.id, it.itemId, { state, expectedVersion: it.version }),
      tt("loadout.stateChanged", { state: stateLabel(state) }));
  };

  const saveNote = (it: LoadoutItem) => {
    if (!detail) return;
    const raw = noteDraft[it.itemId] ?? it.note ?? "";
    const note = raw.trim();
    run("note:" + it.itemId, patchLoadoutItem(detail.loadout.id, it.itemId, { note: note === "" ? null : note, expectedVersion: it.version }),
      tt("loadout.noteSaved"), () => {
        setNoteDraft((prev) => {
          if (!(it.itemId in prev)) return prev;
          const next = { ...prev };
          delete next[it.itemId];
          return next;
        });
      });
  };

  const removeItem = (it: LoadoutItem) => {
    if (!detail) return;
    run("remove:" + it.itemId, removeLoadoutItem(detail.loadout.id, it.itemId), tt("loadout.itemRemoved"),
      () => setWorkbenchSelection((ids) => ids.filter((id) => id !== it.itemId)));
  };

  /** 拖拽：只在当前可见行内换位，提交 visibleIds + hiddenIds=[]（不先加载隐藏行）。 */
  const dropOn = (targetId: number) => {
    if (!detail || dragId === null) return;
    // 截断门（handler 侧）：只显示前 limit 行时，提交的可见集不完整，server 会判 400；直接拒绝。
    if (detail.total > detail.items.length) {
      setDragId(null);
      toast("bad", tt("loadout.reorderTruncated", { shown: detail.items.length, total: detail.total }));
      return;
    }
    const ids = visibleReorderIds(detail.items);
    const from = ids.indexOf(dragId);
    const to = ids.indexOf(targetId);
    setDragId(null);
    if (from < 0 || to < 0 || from === to) return;
    const next = ids.slice();
    const moved = next.splice(from, 1)[0];
    next.splice(to, 0, moved);
    run("reorder", reorderLoadoutItems(detail.loadout.id, reorderPayload(next, [])), tt("loadout.reordered"));
  };

  const selected = loadouts.find((l) => l.id === selectedId) ?? null;
  const availableItems = detail?.items.filter((it) => it.item.status !== "trashed") ?? [];
  const selectedItems = availableItems.filter((it) => workbenchSelection.includes(it.itemId));
  const categoryCounts = availableItems.reduce<Record<string, number>>((counts, it) => {
    const name = it.item.category?.categoryName || tt("common.uncategorized");
    counts[name] = (counts[name] ?? 0) + 1;
    return counts;
  }, {});
  const coverOptions = availableItems.filter((it) => it.item.coverImageId && it.item.coverUrl);
  const selectedCover = coverOptions.find((it) => it.item.coverImageId === detail?.loadout.coverImageId);
  const fallbackCover = coverOptions[0];
  const checkedItems = check ? new Map(check.items.map((row) => [row.itemId, row])) : null;
  const readyItems = availableItems.filter((item) => {
    const checked = checkedItems?.get(item.itemId);
    return checked?.state === "ready" && checked.compatibility !== "incompatible";
  });
  const retryItems = readyItems.filter((item) => {
    const status = checkedItems?.get(item.itemId)?.importState;
    return status === "failed" || status === "partial_success";
  });
  const unconfirmedItems = projectRefs ? availableItems.filter((it) => !projectRefs.has(it.itemId)) : [];
  const canSend = !!detail && !detailLoading && busy === "" && !registering && !scanning
    && !checking && !checkError && (!project || !!project.path.trim());
  const sendToWorkbench = (items: LoadoutItem[]) => {
    if (!canSend || !detail || !items.length) return;
    props.onOpenWorkbench?.({
      id: detail.loadout.id,
      name: detail.loadout.name,
      avatarId: props.avatarId,
      expectedVersion: detail.loadout.version,
      avatarVersion: detail.loadout.avatarVersion ?? null,
      items: items.map((it) => ({ id: it.itemId, title: it.item.title, packagePin: it.packagePin ?? null,
        compatibility: checkedItems?.get(it.itemId)?.compatibility })),
      project: project && { name: project.name, path: project.path },
    });
  };
  const toggleWorkbenchItem = (itemId: number) => {
    setWorkbenchSelection((ids) => ids.includes(itemId) ? ids.filter((id) => id !== itemId) : [...ids, itemId]);
  };
  const toggleRowExpanded = (itemId: number) => {
    setExpandedRows((prev) => ({ ...prev, [itemId]: !prev[itemId] }));
  };
  const needsCollect = !!check && check.importReady < check.total;
  return (
    <Section
      title={<>{tt("loadout.title")} {loadouts.length > 0 && <Badge tone="muted">{loadouts.length}</Badge>}</>}
      right={
        <div className="outfit-head-actions">
          <form className="outfit-create-form" onSubmit={(e) => { e.preventDefault(); if (!loading && busy === "" && newName.trim()) create(); }}>
            <input type="text" value={newName} aria-label={tt("loadout.newNameAria")} placeholder={tt("loadout.newNamePlaceholder")} maxLength={80} onChange={(e) => setNewName(e.target.value)} />
            <button className="btn tiny" disabled={loading || busy !== "" || !newName.trim()}>{busy === "create" ? <Spinner /> : tt("loadout.create")}</button>
          </form>
          <button className="btn tiny ghost" onClick={() => { loadList(); loadDetail(); refreshCheck(); if (project) reloadUsage(); }}
            disabled={loading || detailLoading || busy !== "" || scanning}>{loading || detailLoading ? "…" : tt("common.refresh")}</button>
        </div>
      }
    >
      {error && <div className="err-text" role="alert">{error}</div>}

      {loadouts.length > 0 && <div className="outfit-card-grid" aria-label={tt("loadout.cardsAria")}>
        {loadouts.map((l) => {
          const isSelected = l.id === selectedId;
          const coverItem = isSelected ? selectedCover ?? fallbackCover : null;
          const imageId = l.coverPreviewImageId ?? l.coverImageId;
          const image = coverItem?.item.coverUrl ?? (imageId ? mediaUrl(imageId, 480) : undefined);
          return <article key={l.id} className={`outfit-card${isSelected ? " selected" : ""}`}>
            <button type="button" className="outfit-card-pick" aria-pressed={isSelected} disabled={busy !== ""} onClick={() => setSelectedId(l.id)}>
              <span className="outfit-cover">{image ? <img src={image} alt="" loading="lazy" /> : <span className="outfit-cover-fallback">{l.name.slice(0, 2)}</span>}</span>
              <span className="outfit-card-content">
                <b className="outfit-card-name" title={l.name}>{l.name}</b>
                <span className="outfit-card-meta">{tt("loadout.itemCount", { count: l.itemCount })}{l.avatarVersion ? ` · ${l.avatarVersion}` : ""}</span>
                {isSelected && Object.keys(categoryCounts).length > 0 && (
                  <span className="outfit-categories">{Object.entries(categoryCounts).map(([name, count]) => `${name} ${count}`).join(" · ")}</span>
                )}
              </span>
            </button>
            <div className="outfit-card-actions">
              {isSelected && check && <span className="hint">{tt("loadout.localProgress", { ready: check.localReady, total: check.total })}</span>}
              <span className="spacer" />
              <button className="btn tiny ghost" disabled={busy !== ""} onClick={() => cloneCard(l)} title={tt("loadout.cloneCardTitle", { name: l.name })}>{tt("common.copy")}</button>
            </div>
          </article>;
        })}
      </div>}

      {!loading && !error && loadouts.length === 0 && (
        <div className="empty" style={{ padding: "24px 12px" }}>{tt("loadout.emptyList")}</div>
      )}

      {selected && detail && (
        <div className="outfit-workspace">
          {/* 统一顶栏：标题 + 核心状态 + 主动作 */}
          <div className="outfit-bar">
            <div className="outfit-bar-main">
              <div className="outfit-bar-title">
                <b>{selected.name}</b>
                {detail.loadout.avatarVersion && <Badge tone="muted">{detail.loadout.avatarVersion}</Badge>}
                {check && (
                  <div className="outfit-pills" role="status">
                    <Badge tone={check.localReady === check.total && check.total ? "ok" : "warn"}>{tt("loadout.localProgress", { ready: check.localReady, total: check.total })}</Badge>
                    <Badge tone={check.importReady === check.total && check.total ? "ok" : "muted"}>{tt("loadout.importReady", { ready: check.importReady, total: check.total })}</Badge>
                    {project && <Badge tone={check.verified === check.total && check.total ? "ok" : "muted"}>{tt("loadout.verifiedProgress", { verified: check.verified, total: check.total })}</Badge>}
                  </div>
                )}
              </div>
              <div className="outfit-bar-btns">
                <button className="btn tiny" disabled={!detail || busy !== ""} aria-expanded={pickingFor === selected.id}
                  onClick={() => setPickingFor(pickingFor === selected.id ? null : selected.id)}>
                  {pickingFor === selected.id ? tt("loadout.closePicker") : tt("loadout.addAssets")}
                </button>
                <button className="btn tiny ghost" disabled={checking || detailLoading || busy !== ""} onClick={refreshCheck} title={tt("loadout.recheckTitle")}>
                  {checking ? tt("loadout.checking") : tt("loadout.recheck")}
                </button>
                <button
                  className={`btn tiny${needsCollect ? " primary" : ""}`}
                  disabled={detailLoading || busy !== "" || !availableItems.length || detailVersion === undefined}
                  onClick={() => void collect()}
                  title={tt("loadout.collectTitle")}
                >
                  {busy === "collect" ? <Spinner /> : tt("loadout.collect")}
                </button>
                {props.onOpenWorkbench && readyItems.length > 0 && (
                  <button className="btn tiny primary" disabled={!canSend} onClick={() => sendToWorkbench(readyItems)}>
                    {check && readyItems.length === check.total ? tt("loadout.importAll") : tt("loadout.importReadyCount", { count: readyItems.length })}
                  </button>
                )}
              </div>
            </div>

            {/* 第二行：Unity 工程 + 勾选批操作（单行紧凑） */}
            <div className="outfit-bar-sub">
              {props.projects && (
                <div className="outfit-proj-inline">
                  <label htmlFor="loadout-project" className="hint">{tt("loadout.unityProject")}</label>
                  <select id="loadout-project" value={projectId ?? ""} title={project?.path} disabled={scanning || registering}
                    onChange={(e) => selectProject(e.target.value ? Number(e.target.value) : null)}>
                    <option value="">{tt("loadout.noProject")}</option>
                    {props.projects.map((p) => <option key={p.id} value={p.id} title={p.path}>{p.name}</option>)}
                  </select>
                  {project && (
                    <button className="btn tiny" disabled={scanning || registering || !project.path.trim()} onClick={() => void scan()}>
                      {scanning ? tt("loadout.scanning") : tt("loadout.scanRefs")}
                    </button>
                  )}
                  {props.onRegisterCurrentProject && (
                    <button className="btn tiny ghost" disabled={registering || scanning} onClick={() => void register()}>
                      {registering ? tt("loadout.registering") : tt("loadout.registerCurrentProject")}
                    </button>
                  )}
                  {projectRefs && (
                    <span className="hint" role="status">
                      {tt("loadout.projectRefSummary", { referenced: availableItems.length - unconfirmedItems.length, unconfirmed: unconfirmedItems.length })}
                    </span>
                  )}
                </div>
              )}

              <span className="spacer" />

              {props.onOpenWorkbench && availableItems.length > 0 && (
                <div className="outfit-sel-inline">
                  <label className="chk">
                    <input
                      type="checkbox"
                      checked={selectedItems.length === availableItems.length && availableItems.length > 0}
                      disabled={detailLoading || busy !== ""}
                      onChange={() => setWorkbenchSelection(selectedItems.length === availableItems.length ? [] : availableItems.map((item) => item.itemId))}
                    />
                    <span>{tt("loadout.selectAll", { selected: selectedItems.length, total: availableItems.length })}</span>
                  </label>
                  {projectRefs && unconfirmedItems.length > 0 && (
                    <button className="btn tiny" disabled={!canSend} onClick={() => sendToWorkbench(unconfirmedItems)}>{tt("loadout.sendUnconfirmed", { count: unconfirmedItems.length })}</button>
                  )}
                  {retryItems.length > 0 && (
                    <button className="btn tiny" disabled={!canSend} onClick={() => sendToWorkbench(retryItems)}>{tt("loadout.retryFailed", { count: retryItems.length })}</button>
                  )}
                  {selectedItems.length > 0 && (
                    <button className="btn tiny" disabled={!canSend} onClick={() => sendToWorkbench(selectedItems)}>{tt("loadout.openInWorkbench", { count: selectedItems.length })}</button>
                  )}
                </div>
              )}
            </div>

            {checkError && <div className="err-text" role="alert">{checkError}</div>}
            {project && !currentUsage && <div className="hint" role="status">{tt("loadout.loadingRefs")}</div>}
            {currentUsage && "error" in currentUsage && (
              <div className="row wrap" style={{ gap: "6px" }}>
                <span className="err-text" role="alert">{currentUsage.error}</span>
                <button className="btn tiny" disabled={scanning} onClick={reloadUsage}>{tt("common.retry")}</button>
              </div>
            )}
            {scanNotice && <div className="hint">{scanNotice}</div>}

            {/* 低频设置全部收进单一折叠区 */}
            <details className="loadout-settings">
              <summary>
                <span>{tt("loadout.settings")}</span>
                <span className="hint" style={{ marginLeft: "8px", fontWeight: 400 }}>
                  {countsCaption({ stateCounts: detail.stateCounts, trashedCount: detail.trashedCount })}
                  {" · "}{listTotalCaption(detail.total, { state: null, includeTrashed })}
                  {detail.trashedCount > 0 && !includeTrashed ? tt("loadout.trashedHidden") : ""}
                </span>
              </summary>
              <div className="outfit-settings-grid">
                <div className="outfit-setting-row">
                  <span className="hint">{tt("loadout.cover")}</span>
                  <select aria-label={tt("loadout.cover")} value={detail.loadout.coverImageId ?? ""} disabled={busy !== ""}
                    onChange={(e) => saveOutfitMetadata({ coverImageId: e.target.value ? Number(e.target.value) : null })}>
                    <option value="">{tt("loadout.coverAuto")}</option>
                    {coverOptions.map((it) => <option key={it.item.coverImageId} value={it.item.coverImageId!}>{it.item.title}</option>)}
                  </select>
                </div>
                <div className="outfit-setting-row">
                  <label htmlFor="outfit-avatar-version" className="hint">{tt("loadout.avatarVersion")}</label>
                  <input id="outfit-avatar-version" value={avatarVersionDraft} maxLength={80} placeholder={tt("loadout.avatarVersionPlaceholder")} onChange={(e) => setAvatarVersionDraft(e.target.value)} />
                  <button className="btn tiny" disabled={busy !== "" || avatarVersionDraft.trim() === (detail.loadout.avatarVersion ?? "")} onClick={() => saveOutfitMetadata({ avatarVersion: avatarVersionDraft.trim() || null })}>{tt("common.save")}</button>
                </div>
                <div className="outfit-setting-row">
                  <span className="hint">{tt("loadout.rename")}</span>
                  <input type="text" value={renaming} aria-label={tt("loadout.renameAria")} placeholder={selected.name} maxLength={80} onChange={(e) => setRenaming(e.target.value)} />
                  <button className="btn tiny" disabled={busy !== "" || !renaming.trim()} onClick={rename}>{tt("loadout.renameBtn")}</button>
                </div>
                <form className="outfit-setting-row" onSubmit={(e) => { e.preventDefault(); if (busy === "") clone(); }}>
                  <span className="hint">{tt("loadout.saveAsCopy")}</span>
                  <input type="text" value={cloneName} aria-label={tt("loadout.copyNameAria")} placeholder={`${selected.name} ${tt("loadout.copySuffix")}`} maxLength={80} onChange={(e) => setCloneName(e.target.value)} />
                  <button className="btn tiny" disabled={busy !== ""}>{busy === "clone" ? <Spinner /> : tt("common.copy")}</button>
                </form>
                <div className="outfit-setting-foot">
                  <label className="chk">
                    <input type="checkbox" checked={includeTrashed} onChange={(e) => setIncludeTrashed(e.target.checked)} disabled={busy !== ""} />
                    {tt("loadout.showTrashed")}
                  </label>
                  <span className="spacer" />
                  {confirmDelete === selected.id
                    ? <><button className="btn tiny" onClick={() => setConfirmDelete(null)}>{tt("common.cancel")}</button><button className="btn tiny danger" disabled={busy !== ""} onClick={() => removeLoadout(selected)}>{tt("loadout.confirmDelete")}</button></>
                    : <button className="btn tiny danger" disabled={busy !== ""} onClick={() => setConfirmDelete(selected.id)}>{tt("loadout.deleteLoadout")}</button>}
                </div>
              </div>
            </details>
          </div>

          {pickingFor === selected.id && (
            <LoadoutMaterialPicker
              key={selected.id}
              avatarId={props.avatarId}
              loadoutId={selected.id}
              existingItems={detail.items}
              disabled={busy !== "" || detailLoading}
              onSaving={(saving) => setBusy(saving ? "add" : "")}
              onAdded={(count, existing) => {
                toast("ok", existing ? tt("loadout.addedWithExistingToast", { count, existing }) : tt("loadout.addedToast", { count }));
                loadList(); loadDetail(); refreshCheck(); props.onChanged?.();
              }}
            />
          )}

          {detail.items.length === 0 && pickingFor !== selectedId && (
            <div className="empty" style={{ padding: "24px 12px" }}>{tt("loadout.emptyItems")}</div>
          )}

          {/* 合并后的统一素材清单：每件素材仅出现一次 */}
          {detail.items.length > 0 && (
            <div className="outfit-list" role="list" aria-label={tt("loadout.listAria")}>
              {detail.items.map((it) => {
                const row = checkedItems?.get(it.itemId);
                const hint = conflictHint(it.state, it.evidence);
                const trashed = it.item.status === "trashed";
                const files = projectRefs?.get(it.itemId);
                const expanded = !!expandedRows[it.itemId];
                const savedNote = it.note?.trim() || "";
                const draftNote = noteDraft[it.itemId] ?? it.note ?? "";
                const noteDirty = draftNote.trim() !== savedNote;
                const checkTone = row?.state === "ready" ? "ok" : row?.state === "missing" ? "bad" : "warn";
                const subParts: string[] = [];
                if (row?.pin) subParts.push(shortPackageLabel(row.pin.label) + (row.pin.versionKey ? ` · ${row.pin.versionKey}` : ""));
                else if (row?.evidence) subParts.push(row.evidence);
                return (
                  <div
                    key={it.itemId}
                    role="listitem"
                    className={`outfit-row${expanded ? " expanded" : ""}${trashed ? " trashed" : ""}`}
                    draggable={!detailLoading && busy === ""}
                    onDragStart={() => setDragId(it.itemId)}
                    onDragOver={(e) => e.preventDefault()}
                    onDrop={() => dropOn(it.itemId)}
                  >
                    <div className="outfit-row-main">
                      <span className="outfit-drag-handle" title={tt("loadout.dragTitle")}>⋮⋮</span>
                      {props.onOpenWorkbench && (
                        <input
                          type="checkbox"
                          aria-label={tt("loadout.importCheckboxAria", { title: it.item.title })}
                          checked={!trashed && workbenchSelection.includes(it.itemId)}
                          disabled={trashed || detailLoading || busy !== ""}
                          onChange={() => toggleWorkbenchItem(it.itemId)}
                        />
                      )}
                      <button
                        type="button"
                        className="outfit-thumb-btn"
                        disabled={!props.onOpenItem}
                        onClick={() => props.onOpenItem?.(it.itemId)}
                        title={props.onOpenItem ? tt("loadout.openDetailTitle") : it.item.title}
                      >
                        {it.item.coverUrl
                          ? <img className="outfit-item-thumb" src={it.item.coverUrl} alt="" loading="lazy" />
                          : <span className="outfit-item-thumb placeholder">{tt("loadout.noImage")}</span>}
                      </button>

                      <div className="outfit-row-info">
                        <div className="outfit-row-title-line">
                          {props.onOpenItem
                            ? <button type="button" className="outfit-title-link" onClick={() => props.onOpenItem?.(it.itemId)} title={it.item.title}>{it.item.title}</button>
                            : <b className="outfit-item-title" title={it.item.title}>{it.item.title}</b>}
                          {it.item.category?.categoryName && <Badge tone="muted">{it.item.category.categoryName}</Badge>}
                          {row && (
                            <Badge tone={checkTone} title={`${tt(CHECK_KEYS[row.state])} · ${tt(COMPAT_KEYS[row.compatibility])}`}>
                              {tt(CHECK_KEYS[row.state])}
                            </Badge>
                          )}
                          {row && row.compatibility === "incompatible" && <Badge tone="bad">{tt("loadout.compat.incompatible")}</Badge>}
                          {row?.importState && row.importState !== "pending" && (
                            <Badge tone={row.importState === "verified" ? "ok" : row.importState === "failed" ? "bad" : "warn"}>
                              {tt(IMPORT_KEYS[row.importState])}
                            </Badge>
                          )}
                          {trashed && <Badge tone="bad">{tt("loadout.trashed")}</Badge>}
                          {projectRefs && !trashed && (
                            <Badge tone={files ? "ok" : "muted"}>{files ? tt("loadout.refCount", { count: files }) : tt("loadout.unconfirmed")}</Badge>
                          )}
                        </div>

                        {(subParts.length > 0 || savedNote || hint) && (
                          <div className="outfit-row-sub">
                            {subParts.length > 0 && <span className="outfit-sub-pin" title={subParts.join(" · ")}>{subParts.join(" · ")}</span>}
                            {savedNote && <span className="outfit-sub-note" title={savedNote}>{tt("loadout.notePrefix", { note: savedNote })}</span>}
                            {hint && <span className="outfit-sub-warn" title={hint}>⚠ {hint}</span>}
                          </div>
                        )}
                      </div>

                      <div className="outfit-row-controls">
                        {row && row.options.length > 0 && (
                          <LoadoutPackagePicker
                            itemTitle={it.item.title}
                            options={row.options}
                            selectedUnitId={row.unitId}
                            pinnedLabel={row.pin?.label ?? null}
                            disabled={busy !== "" || row.compatibility === "incompatible"}
                            onSelect={(unitId) => {
                              run(`package:${it.itemId}`, patchLoadoutItem(detail.loadout.id, it.itemId, { packageUnitId: unitId, expectedVersion: it.version }),
                                unitId ? tt("loadout.pinned") : tt("loadout.unpinned"));
                            }}
                          />
                        )}
                        {row?.unitId && detail.loadout.avatarVersion && row.compatibility === "needs_confirmation" && (
                          <button
                            type="button"
                            className="btn tiny"
                            disabled={busy !== ""}
                            onClick={() => run(`compat:${it.itemId}`, patchLoadoutItem(detail.loadout.id, it.itemId, {
                              packageUnitId: row.unitId, expectedVersion: it.version, confirmAvatarVersion: true,
                            }), tt("loadout.compatSaved"))}
                          >
                            {tt("loadout.confirmCompat")}
                          </button>
                        )}
                        {(row?.state === "missing" || row?.state === "unindexed") && props.onOpenItem && (
                          <button type="button" className="btn tiny" disabled={busy !== ""} onClick={() => props.onOpenItem?.(it.itemId)}>{tt("loadout.openAsset")}</button>
                        )}
                        {row?.state === "missing" && it.item.sourceSite === "booth" && safeExternalUrl(it.item.sourceUrl) && (
                          <a className="btn tiny" href={safeExternalUrl(it.item.sourceUrl)!} target="_blank" rel="noreferrer">BOOTH</a>
                        )}
                        <select
                          className={`outfit-state-select state-${it.state}`}
                          aria-label={tt("loadout.stateAria", { title: it.item.title })}
                          value={it.state}
                          disabled={busy !== ""}
                          onChange={(e) => setState(it, e.target.value as LoadoutState)}
                          title={tt("loadout.stateTitle")}
                        >
                          {STATES.map((s) => <option key={s} value={s}>{stateLabel(s)}</option>)}
                        </select>
                        <button
                          type="button"
                          className={`btn tiny ghost outfit-expand-btn${expanded ? " on" : ""}`}
                          aria-expanded={expanded}
                          onClick={() => toggleRowExpanded(it.itemId)}
                          title={tt("loadout.expandTitle")}
                        >
                          {savedNote ? tt("loadout.note") : tt("loadout.more")} {expanded ? "▴" : "▾"}
                        </button>
                        <button
                          type="button"
                          className="btn tiny ghost outfit-remove-btn"
                          disabled={busy !== ""}
                          onClick={() => removeItem(it)}
                          title={tt("loadout.removeTitle")}
                        >
                          {tt("loadout.remove")}
                        </button>
                      </div>
                    </div>

                    {expanded && (
                      <div className="outfit-row-drawer">
                        <div className="outfit-note-row">
                          <input
                            type="text"
                            value={draftNote}
                            placeholder={tt("loadout.notePlaceholder")}
                            onChange={(e) => setNoteDraft((s) => ({ ...s, [it.itemId]: e.target.value }))}
                            onKeyDown={(e) => { if (e.key === "Enter" && busy === "" && noteDirty) { e.preventDefault(); saveNote(it); } }}
                          />
                          <button className={`btn tiny${noteDirty ? " primary" : ""}`} disabled={busy !== "" || !noteDirty} onClick={() => saveNote(it)}>
                            {tt("loadout.saveNote")}
                          </button>
                        </div>

                        <div className="outfit-meta-strip">
                          <span className="hint mono">#{it.itemId} · v{it.version}</span>
                          {row && <span className="hint">{tt(COMPAT_KEYS[row.compatibility])}</span>}
                          {!project && (
                            <span className="hint">
                              {tt("loadout.evidencePrefix")}{evidenceLabel("registered")} {evidenceMark(it.evidence.registered)} · {evidenceLabel("referenced")} {evidenceMark(it.evidence.referenced)} · {evidenceLabel("verified")} {evidenceMark(it.evidence.verified)}
                            </span>
                          )}
                          {hint && <span className="hint" style={{ color: "var(--warn)" }}>{hint}</span>}
                        </div>

                        {!!it.assetMetadata?.total && (
                          <details className="outfit-meta-files">
                            <summary className="hint">{tt("loadout.filesSummary", { total: it.assetMetadata.total })}{it.assetMetadata.truncated ? tt("loadout.filesTruncated") : ""}</summary>
                            <div className="outfit-meta-file-list">
                              {it.assetMetadata.assets.map((asset) => (
                                <div key={asset.assetId} className="mono hint" style={{ wordBreak: "break-all" }}>
                                  #{asset.assetId} · {asset.status} · {asset.size} B · {asset.versionKey ?? tt("loadout.versionUnknown")} · {asset.path}
                                </div>
                              ))}
                            </div>
                          </details>
                        )}
                      </div>
                    )}
                  </div>
                );
              })}
            </div>
          )}
        </div>
      )}
    </Section>
  );
}
