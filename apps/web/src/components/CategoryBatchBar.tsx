/**
 * 批量分类操作条（docs/categories.md §7）：复选框选择模式下的批量主分类 / 子分类 / 移除子分类 /
 * 重新生成建议 / 仅对未分类批量；执行前显示将影响的条数，失败逐条反馈。
 */
import { useEffect, useMemo, useState } from "react";
import type { CategoryNode } from "@core/contracts";
import { addLoadoutItems, batchDeleteItems, batchRestoreItems, batchSetItemCategory, batchSetItemTags, categoryApiMessage, createLoadout, describeError, listAvatarLoadouts, listTags } from "../api";
import type { AvatarCard, Loadout, TagListRow } from "../types";
import type { ToastAction } from "./ui";
import { UndoBar } from "./UndoBar";

const NEW_LOADOUT_VALUE = "__new__";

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
  onUndoLatest?: () => void;
  onUndone?: () => void;
  onOpenLoadout?: (avatarId: number) => void;
  /** 当前是否处于回收站筛选视图 */
  isTrashView?: boolean;
  /** 结果中未成功的条目可留在选择中重试。 */
  onDone: (failedIds: number[]) => void;
}) {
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
    const name = action === "set" ? "设置分类"
      : action === "clear_category" ? "清除分类归属"
      : action === "clear_sub" ? "移除子分类" : "重新生成分类建议";
    const targetName = category?.name + (subCategory ? " › " + subCategory.name : "");
    const prompt = action === "set" ? "将 " + targets.length + " 条素材设为「" + targetName + "」？"
      : action === "clear_category" ? "将 " + targets.length + " 条素材设为未分类？"
      : action === "clear_sub" ? "移除 " + targets.length + " 条素材的子分类，保留主分类？"
      : "为 " + targets.length + " 条素材重新生成分类建议？现有分类会保留。";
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
        setNote("请求 " + r.requested + " 条 · 成功 " + r.updated + " 条 · 失败 " + r.failed.length + " 条");
        props.onToast(
          r.failed.length ? "bad" : "ok",
          name + "：成功 " + r.updated + " / " + r.requested + (r.failed.length ? "，失败 " + r.failed.length + " 条（见下方明细）" : ""),
          r.updated > 0 && props.onUndoLatest ? { label: "撤销", onClick: props.onUndoLatest } : undefined,
        );
        props.onDone(r.failed.map((f) => f.itemId));
      })
      .catch((e) => props.onToast("bad", categoryApiMessage(e, "批量分类")))
      .finally(() => setBusy(false));
  };

  const runTag = async (mode: "add" | "remove") => {
    if (anyBusy || !targets.length || !tagId) return;
    const tag = tags.find((t) => t.id === Number(tagId));
    if (!tag || !window.confirm(`${mode === "add" ? "为" : "从"} ${targets.length} 个素材${mode === "add" ? "添加" : "移除"}标签“${tag.namespace ? tag.namespace + ":" : ""}${tag.name}”？`)) return;
    setTagBusy(true);
    try {
      const r = await batchSetItemTags({ itemIds: targets, tagId: tag.id, mode });
      setHistoryVersion((v) => v + 1);
      props.onToast(
        r.failed.length ? "bad" : "ok",
        `${mode === "add" ? "添加" : "移除"}标签：成功 ${r.updated}/${r.requested}${r.failed.length ? `，失败 ${r.failed.length} 项` : ""}`,
        r.updated > 0 && props.onUndoLatest ? { label: "撤销", onClick: props.onUndoLatest } : undefined,
      );
      props.onDone(r.failed.map((f) => f.itemId));
    } catch (e) { props.onToast("bad", categoryApiMessage(e, "批量标签操作")); }
    finally { setTagBusy(false); }
  };

  const runLoadout = async () => {
    const avatarId = Number(loadoutAvatarId);
    if (anyBusy || !targets.length || !Number.isInteger(avatarId) || avatarId <= 0) return;
    const creating = loadoutId === NEW_LOADOUT_VALUE;
    const trimmedName = newLoadoutName.trim();
    const existing = creating ? null : loadouts.find((l) => String(l.id) === loadoutId);
    if (creating ? !trimmedName : !existing) return;
    const targetLabel = creating ? `新搭配清单「${trimmedName}」` : `搭配清单「${existing!.name}」`;
    if (!window.confirm(`将 ${targets.length} 条素材加入${targetLabel}？`)) return;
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
        res.added > 0 ? `新增 ${res.added}` : "",
        res.revived > 0 ? `恢复 ${res.revived}` : "",
        res.existing > 0 ? `已在清单 ${res.existing}` : "",
      ].filter(Boolean).join("，") || `共处理 ${targets.length} 条`;
      props.onToast(
        "ok",
        `已加入「${targetName}」：${parts}`,
        props.onOpenLoadout ? { label: "查看清单", onClick: () => props.onOpenLoadout?.(avatarId) } : undefined,
      );
      props.onDone([]);
    } catch (e) {
      props.onToast("bad", "批量加入搭配清单失败：" + describeError(e));
    } finally {
      setLoadoutBusy(false);
    }
  };

  const runBatchDelete = async (permanent: boolean) => {
    const ids = props.selectedIds;
    if (anyBusy || !ids.length) return;
    const prompt = permanent
      ? `彻底删除选中的 ${ids.length} 条素材记录？\n此操作不可撤销，但不会删除你硬盘上的原始文件。`
      : `将选中的 ${ids.length} 条素材移入回收站？\n仅移除素材库记录，硬盘原文件保留，可随时在「筛选 → 状态 → 回收站」恢复。`;
    if (!window.confirm(prompt)) return;
    setDeleteBusy(true);
    setFailed(null);
    setNote("");
    try {
      const r = await batchDeleteItems({ itemIds: ids, permanent, force: permanent });
      let totalDeleted = r.deleted;
      let remainingFailed = r.failed;
      if (!permanent && remainingFailed.length > 0) {
        const depIds = remainingFailed.filter((f) => f.code === "ITEM_HAS_DEPENDENCIES").map((f) => f.itemId);
        if (depIds.length > 0 && window.confirm(`其中 ${depIds.length} 条素材关联了 Unity 工程或搭配清单，是否仍将它们一并移入回收站？（不删硬盘原文件）`)) {
          const r2 = await batchDeleteItems({ itemIds: depIds, force: true });
          totalDeleted += r2.deleted;
          const retriedSet = new Set(depIds);
          remainingFailed = [...remainingFailed.filter((f) => !retriedSet.has(f.itemId)), ...r2.failed];
        }
      }
      setHistoryVersion((v) => v + 1);
      setFailed(remainingFailed);
      setNote(`请求 ${ids.length} 条 · 成功 ${totalDeleted} 条 · 失败 ${remainingFailed.length} 条`);
      props.onToast(
        remainingFailed.length ? "bad" : "ok",
        (permanent ? "彻底删除" : "移入回收站") + `：成功 ${totalDeleted}/${ids.length}` + (remainingFailed.length ? `，失败 ${remainingFailed.length} 条` : "（硬盘原文件未动）"),
      );
      props.onDone(remainingFailed.map((f) => f.itemId));
    } catch (e) {
      props.onToast("bad", (permanent ? "批量彻底删除" : "批量删除") + "失败：" + describeError(e));
    } finally {
      setDeleteBusy(false);
    }
  };

  const runBatchRestore = async () => {
    const ids = props.selectedIds;
    if (anyBusy || !ids.length) return;
    if (!window.confirm(`从回收站恢复选中的 ${ids.length} 条素材？`)) return;
    setDeleteBusy(true);
    setFailed(null);
    setNote("");
    try {
      const r = await batchRestoreItems({ itemIds: ids });
      setHistoryVersion((v) => v + 1);
      setFailed(r.failed);
      setNote(`请求 ${r.requested} 条 · 恢复 ${r.restored} 条 · 失败 ${r.failed.length} 条`);
      props.onToast(
        r.failed.length ? "bad" : "ok",
        `批量恢复：成功 ${r.restored}/${r.requested}` + (r.failed.length ? `，失败 ${r.failed.length} 条` : ""),
      );
      props.onDone(r.failed.map((f) => f.itemId));
    } catch (e) {
      props.onToast("bad", "批量恢复失败：" + describeError(e));
    } finally {
      setDeleteBusy(false);
    }
  };

  return (
    <div className="batch-bar">
      <UndoBar onToast={props.onToast} onUndone={props.onUndone} refreshKey={historyVersion} />
      <div className="row wrap" style={{ gap: "6px", alignItems: "center" }}>
        <b>批量整理</b>
        <span className="hint">已选 {props.selectedIds.length} 条{props.uncategorizedIds.length ? "（其中未分类 " + props.uncategorizedIds.length + " 条）" : ""}</span>
        <span className="spacer" />
        <button className="btn tiny" onClick={props.onClearSelection} disabled={anyBusy || !props.selectedIds.length}>清空选择</button>
        <button className="btn tiny" onClick={props.onExitSelectMode} disabled={anyBusy}>退出批量整理</button>
      </div>

      {props.catErr && <div className="err" style={{ marginTop: "5px" }}>{props.catErr}</div>}

      <div className="row wrap" style={{ gap: "6px", alignItems: "flex-end", marginTop: "6px" }}>
        <label className="cat-field">主分类
          <select value={catId} disabled={anyBusy} onChange={(e) => { setCatId(e.target.value); setSubId(""); }}>
            <option value="">选择主分类</option>
            {tops.map((t) => <option key={t.id} value={t.id}>{t.name}</option>)}
          </select>
        </label>
        <label className="cat-field">子分类
          <select value={subId} onChange={(e) => setSubId(e.target.value)} disabled={anyBusy || !category}>
            <option value="">（不指定）</option>
            {subs.map((c) => <option key={c.id} value={c.id}>{c.name}</option>)}
          </select>
        </label>
        <label className="row" style={{ gap: "4px", alignItems: "center", cursor: "pointer" }} title="只处理选中项里尚未归属任何分类的条目">
          <input type="checkbox" checked={onlyUncat} disabled={anyBusy} onChange={(e) => setOnlyUncat(e.target.checked)} />
          <span className="hint">仅对未分类（{props.uncategorizedIds.length} 条）</span>
        </label>
      </div>

      <div className="row wrap" style={{ gap: "5px", alignItems: "center", marginTop: "6px" }}>
        <span className="hint">将影响 <b style={{ color: "var(--fg)" }}>{targets.length}</b> 条</span>
        <button className="btn tiny primary" disabled={anyBusy || !targets.length || !category || (!!subId && !subCategory)} onClick={() => run("set")}>设置分类</button>
        <details className="batch-secondary">
          <summary>其他分类操作</summary>
          <div className="row wrap">
            <button className="btn tiny" disabled={anyBusy || !targets.length} onClick={() => run("resuggest")}>重新生成建议</button>
            <button className="btn tiny" disabled={anyBusy || !targets.length} onClick={() => run("clear_sub")}>仅移除子分类</button>
            <button className="btn tiny danger" disabled={anyBusy || !targets.length} onClick={() => run("clear_category")}>清除分类归属</button>
          </div>
        </details>
        {busy && <span className="spin" />}
      </div>

      <div className="row wrap" style={{ gap: "6px", alignItems: "center", marginTop: "8px" }}>
        <b>批量标签</b>
        <select aria-label="选择标签" value={tagId} disabled={anyBusy || !tags.length} onChange={(e) => setTagId(e.target.value)}>
          <option value="">选择已有标签</option>
          {tags.map((t) => <option key={t.id} value={t.id}>{t.namespace ? t.namespace + ":" : ""}{t.name}</option>)}
        </select>
        <button className="btn tiny primary" disabled={anyBusy || !targets.length || !tagId} onClick={() => void runTag("add")}>添加</button>
        <button className="btn tiny" disabled={anyBusy || !targets.length || !tagId} onClick={() => void runTag("remove")}>移除</button>
        {tagBusy && <span className="spin" />}
      </div>

      {props.avatars && props.avatars.length > 0 && (
        <div className="row wrap batch-loadout" style={{ gap: "6px", alignItems: "center", marginTop: "8px" }}>
          <b>批量搭配</b>
          <select
            aria-label="选择目标模型"
            value={loadoutAvatarId}
            disabled={anyBusy}
            onChange={(e) => { setAvatarTouched(true); setLoadoutAvatarId(e.target.value); }}
          >
            <option value="">选择模型…</option>
            {props.avatars.map((a) => <option key={a.id} value={a.id}>{a.name}</option>)}
          </select>
          <select
            aria-label="选择搭配清单"
            value={loadoutId}
            disabled={anyBusy || !loadoutAvatarId || loadoutsLoading}
            onChange={(e) => setLoadoutId(e.target.value)}
          >
            {!loadoutAvatarId && <option value="">请先选模型</option>}
            {loadoutAvatarId && loadoutsLoading && <option value="">读取清单中…</option>}
            {loadoutAvatarId && !loadoutsLoading && (
              <>
                {loadouts.map((l) => (
                  <option key={l.id} value={l.id}>{l.name}（{l.itemCount} 项）</option>
                ))}
                <option value={NEW_LOADOUT_VALUE}>＋ 新建搭配清单…</option>
              </>
            )}
          </select>
          {loadoutAvatarId && loadoutId === NEW_LOADOUT_VALUE && (
            <input
              className="batch-loadout-input"
              aria-label="新搭配清单名称"
              placeholder="输入新清单名…"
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
            加入清单
          </button>
          {loadoutBusy && <span className="spin" />}
        </div>
      )}

      <div className="row wrap" style={{ gap: "6px", alignItems: "center", marginTop: "8px" }}>
        <b>{props.isTrashView ? "回收站操作" : "批量删除"}</b>
        {props.isTrashView ? (
          <>
            <button type="button" className="btn tiny primary" disabled={anyBusy || !props.selectedIds.length} onClick={() => void runBatchRestore()}>
              恢复所选（{props.selectedIds.length}）
            </button>
            <button type="button" className="btn tiny danger" disabled={anyBusy || !props.selectedIds.length} onClick={() => void runBatchDelete(true)}>
              彻底删除记录（{props.selectedIds.length}）
            </button>
          </>
        ) : (
          <button type="button" className="btn tiny danger" disabled={anyBusy || !props.selectedIds.length} onClick={() => void runBatchDelete(false)}>
            移入回收站（{props.selectedIds.length}）
          </button>
        )}
        <span className="hint">仅操作素材库记录，不删硬盘原文件</span>
        {deleteBusy && <span className="spin" />}
      </div>

      {note && <div className="hint" style={{ marginTop: "5px" }}>{note}</div>}
      {failed && failed.length > 0 && (
        <div className="cat-failed">
          <div className="hint">失败明细（逐条）：</div>
          {failed.slice(0, 50).map((f) => (
            <div className="cat-fail-row" key={f.itemId}>
              <span className="mono">#{f.itemId}</span>
              <span className="why">{f.reason}</span>
            </div>
          ))}
          {failed.length > 50 && <div className="hint">…还有 {failed.length - 50} 条</div>}
        </div>
      )}
    </div>
  );
}
