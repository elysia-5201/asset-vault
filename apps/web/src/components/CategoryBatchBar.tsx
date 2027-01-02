/**
 * 批量分类操作条（docs/categories.md §7）：复选框选择模式下的批量主分类 / 子分类 / 移除子分类 /
 * 重新生成建议 / 仅对未分类批量；执行前显示将影响的条数，失败逐条反馈。
 */
import { useEffect, useMemo, useState } from "react";
import type { CategoryNode } from "@core/contracts";
import { addLoadoutItems, batchDeleteItems, batchRestoreItems, batchSetItemCategory, batchSetItemTags, batchSetItemUniversal, categoryApiMessage, createLoadout, describeError, listAvatarLoadouts, listTags, startAiClassifyBatch } from "../api";
import type { AvatarCard, Loadout, TagListRow } from "../types";
import type { ToastAction } from "./ui";
import { UndoBar } from "./UndoBar";
import { useCoreT } from "../i18n/modules/categories_core";

const NEW_LOADOUT_VALUE = "__new__";
type BatchPanel = "category" | "tags" | "loadout" | null;

export function CategoryBatchBar(props: {
  /** 当前选中的条目 id（选择模式） */
  selectedIds: number[];
  /** 选中条目里「未分类」的那些（cat_id IS NULL） */
  uncategorizedIds: number[];
  categories: CategoryNode[];
  /** 可选目标模型列表，用于批量加入搭配清单 */
  avatars?: AvatarCard[];
  /** 左栏单选模型时默认预选 */
  selectedAvatarId?: number | null;
  /** 后端未提供分类接口时的显式提示（空 = 正常） */
  catErr?: string;
  onClearSelection: () => void;
  onExitSelectMode: () => void;
  onToast: (kind: "ok" | "bad" | "info", text: string, action?: ToastAction) => void;
  onUndoById?: (undoId: number, label?: string) => void | Promise<void>;
  onUndoLatest?: () => void;
  onUndone?: () => void;
  undoVersion?: number;
  onOpenLoadout?: (avatarId: number) => void;
  /** 当前是否处于回收站筛选视图 */
  isTrashView?: boolean;
  /** 结果中未成功的条目可留在选择中重试。 */
  onDone: (failedIds: number[]) => void;
}) {
  const tc2 = useCoreT();
  const [catId, setCatId] = useState("");
  const [subId, setSubId] = useState("");
  const [onlyUncat, setOnlyUncat] = useState(false);
  const [busy, setBusy] = useState(false);
  const [failed, setFailed] = useState<{ itemId: number; reason: string }[] | null>(null);
  const [note, setNote] = useState("");
  const [tags, setTags] = useState<TagListRow[]>([]);
  const [tagId, setTagId] = useState("");
  const [tagBusy, setTagBusy] = useState(false);
  const [loadoutAvatarId, setLoadoutAvatarId] = useState(() => (props.selectedAvatarId ? String(props.selectedAvatarId) : ""));
  const [avatarTouched, setAvatarTouched] = useState(false);
  const [loadouts, setLoadouts] = useState<Loadout[]>([]);
  const [loadoutsLoading, setLoadoutsLoading] = useState(false);
  const [loadoutId, setLoadoutId] = useState("");
  const [newLoadoutName, setNewLoadoutName] = useState("");
  const [loadoutBusy, setLoadoutBusy] = useState(false);
  const [deleteBusy, setDeleteBusy] = useState(false);
  const [historyVersion, setHistoryVersion] = useState(0);
  const [activePanel, setActivePanel] = useState<BatchPanel>(null);

  const togglePanel = (panel: Exclude<BatchPanel, null>) => {
    setActivePanel((prev) => (prev === panel ? null : panel));
  };

  useEffect(() => { let active = true; listTags().then((r) => { if (active) setTags(r.tags); }).catch(() => { if (active) setTags([]); }); return () => { active = false; }; }, []);

  useEffect(() => {
    if (avatarTouched) return;
    setLoadoutAvatarId(props.selectedAvatarId ? String(props.selectedAvatarId) : "");
  }, [props.selectedAvatarId, avatarTouched]);

  useEffect(() => {
    const avatarId = Number(loadoutAvatarId);
    if (!Number.isInteger(avatarId) || avatarId <= 0) {
      setLoadouts([]);
      setLoadoutId("");
      setLoadoutsLoading(false);
      return;
    }
    let active = true;
    setLoadoutsLoading(true);
    listAvatarLoadouts(avatarId)
      .then((r) => {
        if (!active) return;
        setLoadouts(r.loadouts);
        setLoadoutId((prev) => {
          if (prev === NEW_LOADOUT_VALUE) return prev;
          if (prev && r.loadouts.some((l) => String(l.id) === prev)) return prev;
          return r.loadouts.length ? String(r.loadouts[0]!.id) : NEW_LOADOUT_VALUE;
        });
      })
      .catch(() => {
        if (!active) return;
        setLoadouts([]);
        setLoadoutId(NEW_LOADOUT_VALUE);
      })
      .finally(() => { if (active) setLoadoutsLoading(false); });
    return () => { active = false; };
  }, [loadoutAvatarId]);

  const tops = useMemo(() => props.categories.filter((t) => t.enabled).sort((a, b) => a.sort - b.sort), [props.categories]);
  const subs = useMemo(() => {
    const t = tops.find((x) => x.id === catId);
    return (t?.children ?? []).filter((c) => c.enabled).sort((a, b) => a.sort - b.sort);
  }, [tops, catId]);

  const anyBusy = busy || tagBusy || loadoutBusy || deleteBusy;

  const targets = onlyUncat ? props.uncategorizedIds : props.selectedIds;
  const category = tops.find((c) => c.id === catId);
  const subCategory = subs.find((c) => c.id === subId);

  const run = (action: "set" | "clear_category" | "clear_sub" | "resuggest") => {
    if (anyBusy || !targets.length || (action === "set" && (!category || (subId && !subCategory)))) return;
    const name = action === "set" ? tc2("batch.setCat")
      : action === "clear_category" ? tc2("batch.clearCat")
      : action === "clear_sub" ? tc2("batch.clearSub") : tc2("batch.resuggest");
    const targetName = category?.name + (subCategory ? " › " + subCategory.name : "");
    const prompt = action === "set" ? tc2("batch.confirmSet", { count: targets.length, target: targetName })
      : action === "clear_category" ? tc2("batch.confirmClearCat", { count: targets.length })
      : action === "clear_sub" ? tc2("batch.confirmClearSub", { count: targets.length })
      : tc2("batch.confirmResuggest", { count: targets.length });
    if (!window.confirm(prompt)) return;
    setBusy(true); setFailed(null); setNote("");
    batchSetItemCategory({
      itemIds: targets,
      categoryId: action === "clear_category" ? null : action === "set" ? category!.id : undefined,
      subCategoryId: action === "clear_category" ? null : action === "set" ? subCategory?.id ?? null : undefined,
      mode: action === "clear_category" ? "set" : action,
    })
      .then((r) => {
        setHistoryVersion((v) => v + 1);
        setFailed(r.failed);
        setNote(tc2("batch.resultNote", { req: r.requested, ok: r.updated, fail: r.failed.length }));
        const undoAction: ToastAction | undefined = r.updated > 0
          ? (r.undoId && props.onUndoById
            ? { label: tc2("batch.undo"), onClick: () => props.onUndoById!(r.undoId!, name) }
            : props.onUndoLatest
              ? { label: tc2("batch.undo"), onClick: props.onUndoLatest }
              : undefined)
          : undefined;
        props.onToast(
          r.failed.length ? "bad" : "ok",
          tc2("batch.toastResult", { name, ok: r.updated, req: r.requested, fail: r.failed.length ? tc2("batch.toastFailSuffix", { fail: r.failed.length }) : "" }),
          undoAction,
        );
        props.onDone(r.failed.map((f) => f.itemId));
      })
      .catch((e) => props.onToast("bad", categoryApiMessage(e, tc2("batch.catFailAction"))))
      .finally(() => setBusy(false));
  };

  const runTag = async (mode: "add" | "remove") => {
    if (anyBusy || !targets.length || !tagId) return;
    const tag = tags.find((t) => t.id === Number(tagId));
    const tagDisplay = tag ? (tag.namespace ? tag.namespace + ":" : "") + tag.name : "";
    if (!tag || !window.confirm(tc2(mode === "add" ? "batch.confirmAddTag" : "batch.confirmRemoveTag", { count: targets.length, tag: tagDisplay }))) return;
    setTagBusy(true);
    try {
      const r = await batchSetItemTags({ itemIds: targets, tagId: tag.id, mode });
      setHistoryVersion((v) => v + 1);
      const undoAction: ToastAction | undefined = r.updated > 0
        ? (r.undoId && props.onUndoById
          ? { label: tc2("batch.undo"), onClick: () => props.onUndoById!(r.undoId!, tagDisplay) }
          : props.onUndoLatest
            ? { label: tc2("batch.undo"), onClick: props.onUndoLatest }
            : undefined)
        : undefined;
      props.onToast(
        r.failed.length ? "bad" : "ok",
        tc2(mode === "add" ? "batch.toastAddTag" : "batch.toastRemoveTag", {
          ok: r.updated, req: r.requested, fail: r.failed.length ? tc2("batch.toastTagFailSuffix", { fail: r.failed.length }) : "",
        }),
        undoAction,
      );
      props.onDone(r.failed.map((f) => f.itemId));
    } catch (e) { props.onToast("bad", categoryApiMessage(e, tc2("batch.tagFailAction"))); }
    finally { setTagBusy(false); }
  };

  const runLoadout = async () => {
    const avatarId = Number(loadoutAvatarId);
    if (anyBusy || !targets.length || !Number.isInteger(avatarId) || avatarId <= 0) return;
    const creating = loadoutId === NEW_LOADOUT_VALUE;
    const trimmedName = newLoadoutName.trim();
    const existing = creating ? null : loadouts.find((l) => String(l.id) === loadoutId);
    if (creating ? !trimmedName : !existing) return;
    const confirmMsg = creating
      ? tc2("batch.confirmNewLoadout", { count: targets.length, name: trimmedName })
      : tc2("batch.confirmExistingLoadout", { count: targets.length, name: existing!.name });
    if (!window.confirm(confirmMsg)) return;
    setLoadoutBusy(true);
    try {
      let targetId: number;
      let targetName: string;
      if (creating) {
        const created = await createLoadout(avatarId, { name: trimmedName });
        targetId = created.loadout.id;
        targetName = created.loadout.name;
        setNewLoadoutName("");
        setLoadoutId(String(targetId));
      } else {
        targetId = existing!.id;
        targetName = existing!.name;
      }
      const res = await addLoadoutItems(targetId, { itemIds: targets });
      const refreshed = await listAvatarLoadouts(avatarId).catch(() => null);
      if (refreshed) setLoadouts(refreshed.loadouts);
      const parts = [
        res.added > 0 ? tc2("batch.loadoutAdded", { count: res.added }) : "",
        res.revived > 0 ? tc2("batch.loadoutRevived", { count: res.revived }) : "",
        res.existing > 0 ? tc2("batch.loadoutExisting", { count: res.existing }) : "",
      ].filter(Boolean).join(", ") || tc2("batch.loadoutProcessed", { count: targets.length });
      props.onToast(
        "ok",
        tc2("batch.loadoutToast", { name: targetName, parts }),
        props.onOpenLoadout ? { label: tc2("batch.viewLoadout"), onClick: () => props.onOpenLoadout?.(avatarId) } : undefined,
      );
      props.onDone([]);
    } catch (e) {
      props.onToast("bad", tc2("batch.loadoutFail", { err: describeError(e) }));
    } finally {
      setLoadoutBusy(false);
    }
  };

  const runBatchDelete = async (permanent: boolean) => {
    const ids = props.selectedIds;
    if (anyBusy || !ids.length) return;
    const prompt = permanent
      ? tc2("batch.confirmPermanentDelete", { count: ids.length })
      : tc2("batch.confirmTrash", { count: ids.length });
    if (!window.confirm(prompt)) return;
    setDeleteBusy(true);
    setFailed(null);
    setNote("");
    try {
      const r = await batchDeleteItems({ itemIds: ids, permanent, force: permanent });
      let totalDeleted = r.deleted;
      let remainingFailed = r.failed;
      let lastUndoId = r.undoId ?? null;
      if (!permanent && remainingFailed.length > 0) {
        const depIds = remainingFailed.filter((f) => f.code === "ITEM_HAS_DEPENDENCIES").map((f) => f.itemId);
        if (depIds.length > 0 && window.confirm(tc2("batch.confirmTrashDeps", { count: depIds.length }))) {
          const r2 = await batchDeleteItems({ itemIds: depIds, force: true });
          totalDeleted += r2.deleted;
          if (r2.undoId) lastUndoId = r2.undoId;
          const retriedSet = new Set(depIds);
          remainingFailed = [...remainingFailed.filter((f) => !retriedSet.has(f.itemId)), ...r2.failed];
        }
      }
      setHistoryVersion((v) => v + 1);
      setFailed(remainingFailed);
      setNote(tc2("batch.resultNote", { req: ids.length, ok: totalDeleted, fail: remainingFailed.length }));
      const actionLabel = permanent ? tc2("batch.batchPermanentLabel") : tc2("batch.moveToTrash", { count: ids.length });
      const undoAction: ToastAction | undefined = !permanent && totalDeleted > 0 && lastUndoId && props.onUndoById
        ? { label: tc2("batch.undo"), onClick: () => props.onUndoById!(lastUndoId!, actionLabel) }
        : undefined;
      props.onToast(
        remainingFailed.length ? "bad" : "ok",
        tc2("batch.toastDeleted", {
          label: actionLabel,
          ok: totalDeleted,
          total: ids.length,
          tail: remainingFailed.length ? tc2("batch.toastDeleteFail", { fail: remainingFailed.length }) : tc2("batch.toastDeleteKept"),
        }),
        undoAction,
      );
      props.onDone(remainingFailed.map((f) => f.itemId));
    } catch (e) {
      props.onToast("bad", tc2("batch.deleteFailAction", { label: permanent ? tc2("batch.batchPermanentLabel") : tc2("batch.batchDeleteLabel"), err: describeError(e) }));
    } finally {
      setDeleteBusy(false);
    }
  };

  const runBatchRestore = async () => {
    const ids = props.selectedIds;
    if (anyBusy || !ids.length) return;
    if (!window.confirm(tc2("batch.confirmRestore", { count: ids.length }))) return;
    setDeleteBusy(true);
    setFailed(null);
    setNote("");
    try {
      const r = await batchRestoreItems({ itemIds: ids });
      setHistoryVersion((v) => v + 1);
      setFailed(r.failed);
      setNote(tc2("batch.restoreResultNote", { req: r.requested, ok: r.restored, fail: r.failed.length }));
      const undoAction: ToastAction | undefined = r.restored > 0 && r.undoId && props.onUndoById
        ? { label: tc2("batch.undo"), onClick: () => props.onUndoById!(r.undoId!, tc2("batch.restoreSelected", { count: r.restored })) }
        : undefined;
      props.onToast(
        r.failed.length ? "bad" : "ok",
        tc2("batch.toastRestored", { ok: r.restored, req: r.requested, tail: r.failed.length ? tc2("batch.toastDeleteFail", { fail: r.failed.length }) : "" }),
        undoAction,
      );
      props.onDone(r.failed.map((f) => f.itemId));
    } catch (e) {
      props.onToast("bad", tc2("batch.restoreFail", { err: describeError(e) }));
    } finally {
      setDeleteBusy(false);
    }
  };

  const runBatchUniversal = async (isUniversal: boolean) => {
    const ids = props.selectedIds;
    if (anyBusy || !ids.length) return;
    setBusy(true);
    setFailed(null);
    setNote("");
    try {
      const r = await batchSetItemUniversal({ itemIds: ids, isUniversal });
      setHistoryVersion((v) => v + 1);
      setFailed(r.failed);
      const universalLabel = tc2(isUniversal ? "batch.universalSetBtn" : "batch.universalUnsetBtn");
      const undoAction: ToastAction | undefined = r.updated > 0 && r.undoId && props.onUndoById
        ? { label: tc2("batch.undo"), onClick: () => props.onUndoById!(r.undoId!, universalLabel) }
        : undefined;
      props.onToast(
        r.failed.length ? "bad" : "ok",
        tc2(isUniversal ? "batch.universalToastOn" : "batch.universalToastOff", { ok: r.updated, req: r.requested }),
        undoAction,
      );
      props.onDone(r.failed.map((f) => f.itemId));
    } catch (e) {
      props.onToast("bad", tc2("batch.universalFail", { err: describeError(e) }));
    } finally {
      setBusy(false);
    }
  };

  const hasAvatars = Boolean(props.avatars && props.avatars.length > 0);

  return (
    <div className="batch-bar">
      <div className="batch-bar-compact">
        <div className="batch-bar-group">
          <b className="batch-bar-title">{tc2("batch.title")}</b>
          <span className="batch-count-badge">
            {tc2("batch.selectedCount", { count: props.selectedIds.length })}
            {props.uncategorizedIds.length ? tc2("batch.selectedUncat", { count: props.uncategorizedIds.length }) : ""}
          </span>
        </div>

        <span className="batch-bar-divider" aria-hidden="true" />

        <div className="batch-pills" role="toolbar" aria-label={tc2("batch.title")}>
          <button
            type="button"
            className={"batch-pill" + (activePanel === "category" ? " on" : "")}
            aria-expanded={activePanel === "category"}
            disabled={anyBusy}
            onClick={() => togglePanel("category")}
          >
            {tc2("batch.mainCat")}
          </button>
          <button
            type="button"
            className={"batch-pill" + (activePanel === "tags" ? " on" : "")}
            aria-expanded={activePanel === "tags"}
            disabled={anyBusy}
            onClick={() => togglePanel("tags")}
          >
            {tc2("batch.tagsTitle")}
          </button>
          <button
            type="button"
            className="batch-pill"
            disabled={anyBusy || !props.selectedIds.length}
            onClick={() => void runBatchUniversal(true)}
          >
            {tc2("batch.universalSetBtn")}
          </button>
          <button
            type="button"
            className="batch-pill"
            disabled={anyBusy || !props.selectedIds.length}
            onClick={() => void runBatchUniversal(false)}
          >
            {tc2("batch.universalUnsetBtn")}
          </button>
          {hasAvatars && (
            <button
              type="button"
              className={"batch-pill" + (activePanel === "loadout" ? " on" : "")}
              aria-expanded={activePanel === "loadout"}
              disabled={anyBusy}
              onClick={() => togglePanel("loadout")}
            >
              {tc2("batch.loadoutTitle")}
            </button>
          )}
        </div>

        <span className="batch-bar-divider" aria-hidden="true" />

        <div className="batch-bar-group">
          {props.isTrashView ? (
            <>
              <button
                type="button"
                className="btn tiny primary"
                disabled={anyBusy || !props.selectedIds.length}
                onClick={() => void runBatchRestore()}
              >
                {tc2("batch.restoreSelected", { count: props.selectedIds.length })}
              </button>
              <button
                type="button"
                className="btn tiny danger"
                disabled={anyBusy || !props.selectedIds.length}
                title={tc2("batch.recordsOnlyHint")}
                onClick={() => void runBatchDelete(true)}
              >
                {tc2("batch.permanentDelete", { count: props.selectedIds.length })}
              </button>
            </>
          ) : (
            <button
              type="button"
              className="btn tiny danger"
              disabled={anyBusy || !props.selectedIds.length}
              title={tc2("batch.recordsOnlyHint")}
              onClick={() => void runBatchDelete(false)}
            >
              {tc2("batch.moveToTrash", { count: props.selectedIds.length })}
            </button>
          )}
          {deleteBusy && <span className="spin" />}
        </div>

        <div className="batch-undo-inline">
          <UndoBar onToast={props.onToast} onUndone={props.onUndone} refreshKey={historyVersion + (props.undoVersion ?? 0)} />
        </div>

        <span className="spacer" />

        <div className="batch-bar-group">
          <button type="button" className="btn tiny" onClick={props.onClearSelection} disabled={anyBusy || !props.selectedIds.length}>
            {tc2("batch.clearSelection")}
          </button>
          <button type="button" className="btn tiny" onClick={props.onExitSelectMode} disabled={anyBusy}>
            {tc2("batch.exit")}
          </button>
        </div>
      </div>

      {props.catErr && <div className="err batch-bar-feedback">{props.catErr}</div>}

      {activePanel === "category" && (
        <div className="batch-bar-subpanel">
          <div className="row wrap" style={{ gap: "6px", alignItems: "flex-end" }}>
            <label className="cat-field">{tc2("batch.mainCat")}
              <select value={catId} disabled={anyBusy} onChange={(e) => { setCatId(e.target.value); setSubId(""); }}>
                <option value="">{tc2("batch.pickMainCat")}</option>
                {tops.map((t) => <option key={t.id} value={t.id}>{t.name}</option>)}
              </select>
            </label>
            <label className="cat-field">{tc2("batch.subCat")}
              <select value={subId} onChange={(e) => setSubId(e.target.value)} disabled={anyBusy || !category}>
                <option value="">{tc2("batch.unspecified")}</option>
                {subs.map((c) => <option key={c.id} value={c.id}>{c.name}</option>)}
              </select>
            </label>
            <label className="row" style={{ gap: "4px", alignItems: "center", cursor: "pointer" }} title={tc2("batch.onlyUncatTitle")}>
              <input type="checkbox" checked={onlyUncat} disabled={anyBusy} onChange={(e) => setOnlyUncat(e.target.checked)} />
              <span className="hint">{tc2("batch.onlyUncat", { count: props.uncategorizedIds.length })}</span>
            </label>
            <span className="hint">{tc2("batch.willAffectPrefix")}<b style={{ color: "var(--fg)" }}>{targets.length}</b>{tc2("batch.willAffectSuffix")}</span>
            <button type="button" className="btn tiny primary" disabled={anyBusy || !targets.length || !category || (!!subId && !subCategory)} onClick={() => run("set")}>{tc2("batch.setCat")}</button>
            <details className="batch-secondary">
              <summary>{tc2("batch.otherCatActions")}</summary>
              <div className="row wrap">
                <button type="button" className="btn tiny" disabled={anyBusy || !targets.length} onClick={() => run("resuggest")}>{tc2("batch.resuggest")}</button>
                <button type="button" className="btn tiny" disabled={anyBusy || !targets.length} onClick={() => {
                  if (anyBusy || !targets.length) return;
                  setBusy(true);
                  startAiClassifyBatch({ itemIds: targets, onlyUncategorized: onlyUncat, apply: false })
                    .then((res) => {
                      if (!res.jobId) {
                        props.onToast("info", tc2("batch.aiClassifyNone"));
                      } else {
                        props.onToast("ok", tc2("batch.aiClassifyQueued", { count: res.pendingCount ?? targets.length }));
                      }
                    })
                    .catch((e) => props.onToast("bad", describeError(e)))
                    .finally(() => setBusy(false));
                }}>{tc2("batch.aiClassifyBtn")}</button>
                <button type="button" className="btn tiny" disabled={anyBusy || !targets.length} onClick={() => run("clear_sub")}>{tc2("batch.clearSub")}</button>
                <button type="button" className="btn tiny danger" disabled={anyBusy || !targets.length} onClick={() => run("clear_category")}>{tc2("batch.clearCat")}</button>
              </div>
            </details>
            {busy && <span className="spin" />}
          </div>
        </div>
      )}

      {activePanel === "tags" && (
        <div className="batch-bar-subpanel">
          <div className="row wrap" style={{ gap: "6px", alignItems: "center" }}>
            <b>{tc2("batch.tagsTitle")}</b>
            <select aria-label={tc2("batch.pickTagAria")} value={tagId} disabled={anyBusy || !tags.length} onChange={(e) => setTagId(e.target.value)}>
              <option value="">{tc2("batch.pickExistingTag")}</option>
              {tags.map((t) => <option key={t.id} value={t.id}>{t.namespace ? t.namespace + ":" : ""}{t.name}</option>)}
            </select>
            <button type="button" className="btn tiny primary" disabled={anyBusy || !targets.length || !tagId} onClick={() => void runTag("add")}>{tc2("batch.add")}</button>
            <button type="button" className="btn tiny" disabled={anyBusy || !targets.length || !tagId} onClick={() => void runTag("remove")}>{tc2("batch.remove")}</button>
            {tagBusy && <span className="spin" />}
          </div>
        </div>
      )}

      {activePanel === "loadout" && hasAvatars && props.avatars && (
        <div className="batch-bar-subpanel">
          <div className="row wrap batch-loadout" style={{ gap: "6px", alignItems: "center" }}>
            <b>{tc2("batch.loadoutTitle")}</b>
            <select
              aria-label={tc2("batch.pickAvatarAria")}
              value={loadoutAvatarId}
              disabled={anyBusy}
              onChange={(e) => { setAvatarTouched(true); setLoadoutAvatarId(e.target.value); }}
            >
              <option value="">{tc2("batch.pickAvatar")}</option>
              {props.avatars.map((a) => <option key={a.id} value={a.id}>{a.name}</option>)}
            </select>
            <select
              aria-label={tc2("batch.pickLoadoutAria")}
              value={loadoutId}
              disabled={anyBusy || !loadoutAvatarId || loadoutsLoading}
              onChange={(e) => setLoadoutId(e.target.value)}
            >
              {!loadoutAvatarId && <option value="">{tc2("batch.pickAvatarFirst")}</option>}
              {loadoutAvatarId && loadoutsLoading && <option value="">{tc2("batch.loadingLoadouts")}</option>}
              {loadoutAvatarId && !loadoutsLoading && (
                <>
                  {loadouts.map((l) => (
                    <option key={l.id} value={l.id}>{tc2("batch.loadoutOption", { name: l.name, count: l.itemCount })}</option>
                  ))}
                  <option value={NEW_LOADOUT_VALUE}>{tc2("batch.newLoadoutOption")}</option>
                </>
              )}
            </select>
            {loadoutAvatarId && loadoutId === NEW_LOADOUT_VALUE && (
              <input
                className="batch-loadout-input"
                aria-label={tc2("batch.newLoadoutAria")}
                placeholder={tc2("batch.newLoadoutPlaceholder")}
                value={newLoadoutName}
                disabled={anyBusy}
                onChange={(e) => setNewLoadoutName(e.target.value)}
                onKeyDown={(e) => { if (e.key === "Enter") { e.preventDefault(); void runLoadout(); } }}
              />
            )}
            <button
              type="button"
              className="btn tiny primary"
              disabled={
                anyBusy
                || !targets.length
                || !loadoutAvatarId
                || loadoutsLoading
                || (loadoutId === NEW_LOADOUT_VALUE ? !newLoadoutName.trim() : !loadoutId)
              }
              onClick={() => void runLoadout()}
            >
              {tc2("batch.addToLoadout")}
            </button>
            {loadoutBusy && <span className="spin" />}
          </div>
        </div>
      )}

      {note && <div className="hint batch-bar-feedback">{note}</div>}
      {failed && failed.length > 0 && (
        <div className="cat-failed">
          <div className="hint">{tc2("batch.failedListTitle")}</div>
          {failed.slice(0, 50).map((f) => (
            <div className="cat-fail-row" key={f.itemId}>
              <span className="mono">#{f.itemId}</span>
              <span className="why">{f.reason}</span>
            </div>
          ))}
          {failed.length > 50 && <div className="hint">{tc2("batch.moreFailed", { count: failed.length - 50 })}</div>}
        </div>
      )}
    </div>
  );
}
