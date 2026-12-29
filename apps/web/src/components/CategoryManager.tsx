/**
 * 分类管理（v3 §6/§8）：顶栏入口打开的浮层。
 *
 * 左侧一级列表（素材数 / 系统标记 / 启用状态），点选后右侧显示其子分类与编辑区：
 * 新增一级 / 新增子分类 / 重命名 / 上移下移 / 子分类移动到另一个一级 / 启用停用 / 删除 / 合并。
 * 删除与合并前先 GET /api/categories/:id/impact 显示影响面并要求二次确认；转移目标可选（某分类 / 未分类）。
 * 系统分类（builtin=true）不可删除、不可停用（按钮禁用并说明）；标签管理在同一浮层的第二个页签。
 */
import { useMemo, useState } from "react";
import type { CategoryNode, TagRow } from "@core/contracts";
import { UNCATEGORIZED_ID } from "@core/categories/taxonomy";
import {
  apiMode, categoryApiMessage, createCategory, createTag, deleteCategory, deleteTag,
  getCategoryImpact, mergeCategory, moveCategory, updateCategory, updateTag,
} from "../api";
import type { CategoryImpact, CategoryStats, TagListRow } from "../types";
import { Badge, Spinner } from "./ui";
import { CategoryReview } from "./CategoryReview";
import { useCoreT } from "../i18n/modules/categories_core";

const bySort = (a: { sort: number; id: string }, b: { sort: number; id: string }): number => a.sort - b.sort || a.id.localeCompare(b.id);

export function CategoryManager(props: {
  categories: CategoryNode[];
  catStats?: CategoryStats | null;
  catErr?: string;
  tags: TagRow[];
  onClose: () => void;
  onToast: (kind: "ok" | "bad" | "info", text: string) => void;
  /** 分类/标签写成功后：刷新分类树、计数与列表 */
  onChanged: () => void;
}) {
  const tc2 = useCoreT();
  const [tab, setTab] = useState<"cats" | "tags" | "review">("cats");
  const [selId, setSelId] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [newTop, setNewTop] = useState("");
  const [newSub, setNewSub] = useState("");
  const [rename, setRename] = useState("");
  const [renameFor, setRenameFor] = useState<string | null>(null);
  const [moveTo, setMoveTo] = useState("");
  const [mergeInto, setMergeInto] = useState("");
  const [transferTo, setTransferTo] = useState("none");
  const [impact, setImpact] = useState<{ id: string; name: string; kind: "delete" | "merge"; data: CategoryImpact } | null>(null);
  // 标签：新建表单 + 每行的编辑草稿 + 删除二次确认
  const [tagName, setTagName] = useState("");
  const [tagColor, setTagColor] = useState("#4da3ff");
  const [tagEdits, setTagEdits] = useState<Record<number, { name: string; color: string }>>({});
  const [tagDeleteId, setTagDeleteId] = useState<number | null>(null);

  const tops = useMemo(() => [...props.categories].sort(bySort), [props.categories]);
  const findNode = (id: string | null): CategoryNode | null => {
    if (!id) return null;
    for (const t of tops) {
      if (t.id === id) return t;
      const c = (t.children ?? []).find((x) => x.id === id);
      if (c) return c;
    }
    return null;
  };
  const sel = findNode(selId);
  const impactNode = impact ? findNode(impact.id) : null;
  const selParent = sel?.parentId ? findNode(sel.parentId) : null;
  const siblings = (parentId: string | null | undefined): CategoryNode[] =>
    parentId ? [...(findNode(parentId)?.children ?? [])].sort(bySort) : tops;
  const sameLevel = (node: CategoryNode): CategoryNode[] =>
    siblings(node.parentId).filter((n) => n.id !== node.id);

  const run = (p: Promise<unknown>, okText: string, failAction: string, after?: () => void) => {
    setBusy(true);
    p.then(() => { props.onToast("ok", okText); props.onChanged(); after?.(); })
      .catch((e) => props.onToast("bad", categoryApiMessage(e, failAction)))
      .finally(() => setBusy(false));
  };

  /** 上移/下移：只和相邻节点交换 sort；两者 sort 相同时重排整个同级列表。 */
  const shift = (node: CategoryNode, dir: -1 | 1) => {
    const list = siblings(node.parentId);
    const i = list.findIndex((n) => n.id === node.id);
    const j = i + dir;
    if (i < 0 || j < 0 || j >= list.length) return;
    const a = list[i]; const b = list[j];
    setBusy(true);
    let jobs: Promise<unknown>[];
    if (a.sort === b.sort) {
      const reordered = [...list];
      reordered[i] = b;
      reordered[j] = a;
      jobs = reordered.map((n, idx) => updateCategory(n.id, { sort: (idx + 1) * 10 }));
    } else {
      jobs = [updateCategory(a.id, { sort: b.sort }), updateCategory(b.id, { sort: a.sort })];
    }
    Promise.all(jobs)
      .then(() => { props.onToast("ok", tc2(dir < 0 ? "catMgr.movedUp" : "catMgr.movedDown", { name: node.name })); props.onChanged(); })
      .catch((e) => props.onToast("bad", categoryApiMessage(e, tc2("catMgr.sortFail"))))
      .finally(() => setBusy(false));
  };

  const openImpact = (node: CategoryNode, kind: "delete" | "merge") => {
    setBusy(true);
    getCategoryImpact(node.id)
      .then((data) => { setImpact({ id: node.id, name: node.name, kind, data }); setTransferTo("none"); setMergeInto(""); })
      .catch((e) => props.onToast("bad", categoryApiMessage(e, kind === "delete" ? tc2("catMgr.readDeleteImpact") : tc2("catMgr.readMergeImpact"))))
      .finally(() => setBusy(false));
  };

  const doDelete = () => {
    if (!impact) return;
    const target = transferTo === "none" ? null : transferTo;
    run(
      deleteCategory(impact.id, transferTo === "none" ? "none" : target),
      tc2("catMgr.deletedToast", { name: impact.name }),
      tc2("catMgr.delete"),
      () => { setImpact(null); setSelId(null); },
    );
  };
  const doMerge = () => {
    if (!impact || !mergeInto) return;
    run(mergeCategory(impact.id, mergeInto), tc2("catMgr.mergedToast", { name: impact.name }), tc2("catMgr.mergeBtn"), () => { setImpact(null); setSelId(null); });
  };

  const selectedTags: TagListRow[] = props.tags as TagListRow[];

  return (
    <div className="backdrop" onClick={() => { if (!busy) props.onClose(); }}>
      <div className="drawer cat-manager" role="dialog" aria-label={tc2("catMgr.title")} onClick={(e) => e.stopPropagation()}>
        <div className="drawer-head">
          <h3>{tc2("catMgr.title")}</h3>
          <div className="seg">
            <button className={tab === "cats" ? "on" : ""} onClick={() => setTab("cats")}>{tc2("catMgr.tabCats")}</button>
            <button className={tab === "tags" ? "on" : ""} onClick={() => setTab("tags")}>{tc2("catMgr.tabTags")}</button>
            <button className={tab === "review" ? "on" : ""} disabled={apiMode() === "mock"} title={apiMode() === "mock" ? tc2("catMgr.reviewMockTitle") : undefined} onClick={() => setTab("review")}>{tc2("catMgr.tabReview")}</button>
          </div>
          {busy && <Spinner />}
          <span className="spacer" />
          <button className="btn tiny" onClick={() => { props.onChanged(); }}>{tc2("catMgr.refresh")}</button>
          <button className="btn" data-dialog-close onClick={props.onClose}>{tc2("catMgr.close")}</button>
        </div>

        {tab === "review" ? (
          <CategoryReview onChanged={props.onChanged} onApplied={(count) => props.onToast("ok", tc2("catMgr.reviewApplied", { count }))} />
        ) : tab === "cats" ? (
          <div className="drawer-body">
            <div className="left">
              {props.catErr ? <div className="err">{props.catErr}</div> : null}
              <div className="row" style={{ gap: "5px" }}>
                <input
                  type="text" placeholder={tc2("catMgr.newTopPlaceholder")} value={newTop}
                  onChange={(e) => setNewTop(e.target.value)}
                  onKeyDown={(e) => { if (e.key === "Enter" && !busy && !e.nativeEvent.isComposing && newTop.trim()) { run(createCategory({ name: newTop.trim() }), tc2("catMgr.addedTop", { name: newTop.trim() }), tc2("catMgr.addTopAction"), () => setNewTop("")); } }}
                />
                <button
                  className="btn tiny" disabled={busy || !newTop.trim()}
                  onClick={() => run(createCategory({ name: newTop.trim() }), tc2("catMgr.addedTop", { name: newTop.trim() }), tc2("catMgr.addTopAction"), () => setNewTop(""))}
                >{tc2("catMgr.addTop")}</button>
              </div>

              <div className="cat-manager-list">
                {tops.map((t) => (
                  <button
                    key={t.id}
                    className={"cat-mgr-row" + (selId === t.id ? " on" : "")}
                    onClick={() => { setSelId(t.id); setRenameFor(null); setImpact(null); }}
                    title={t.id + " · " + (t.builtin ? tc2("catMgr.systemBadge") : tc2("catMgr.customBadge"))}
                  >
                    <span className="nm">{t.name}</span>
                    <span className="n">{t.itemCount}</span>
                    {t.builtin && <span className="mark" title={tc2("catMgr.systemTitle")}>{tc2("catMgr.system")}</span>}
                    {!t.enabled && <span className="mark off" title={tc2("catMgr.disabledTitle")}>{tc2("catMgr.disabledShort")}</span>}
                  </button>
                ))}
              </div>
              <div className="hint">
                {tc2("catMgr.summary", { tops: tops.length, subs: tops.reduce((n, t) => n + (t.children?.length ?? 0), 0) })}
                {props.catStats ? tc2("catMgr.summaryStats", { total: props.catStats.total, uncat: props.catStats.uncategorized, pending: props.catStats.pending }) : ""}
              </div>
            </div>

            <div className="right">
              {!sel && <div className="hint">{tc2("catMgr.pickHint")}</div>}

              {sel && (
                <>
                  <div className="row wrap" style={{ gap: "6px", alignItems: "center" }}>
                    <b>{selParent ? selParent.name + " › " + sel.name : sel.name}</b>
                    {sel.builtin ? <Badge tone="violet" title={tc2("catMgr.systemTitle")}>{tc2("catMgr.systemBadge")}</Badge> : <Badge tone="muted">{tc2("catMgr.customBadge")}</Badge>}
                    <Badge tone={sel.enabled ? "ok" : "warn"}>{sel.enabled ? tc2("catMgr.enabled") : tc2("catMgr.disabled")}</Badge>
                    <span className="hint">{tc2("catMgr.metaCount", { count: sel.itemCount })}<span className="mono">{sel.id}</span></span>
                  </div>

                  <div className="row wrap" style={{ gap: "5px", alignItems: "center" }}>
                    <input
                      type="text" style={{ maxWidth: "220px" }}
                      placeholder={tc2("catMgr.renamePlaceholder")}
                      value={renameFor === sel.id ? rename : sel.name}
                      onFocus={() => { setRenameFor(sel.id); setRename(sel.name); }}
                      onChange={(e) => { setRenameFor(sel.id); setRename(e.target.value); }}
                    />
                    <button
                      className="btn tiny"
                      disabled={busy || renameFor !== sel.id || !rename.trim() || rename.trim() === sel.name}
                      onClick={() => run(updateCategory(sel.id, { name: rename.trim() }), tc2("catMgr.renamed", { name: rename.trim() }), tc2("catMgr.rename"), () => setRenameFor(null))}
                    >{tc2("catMgr.rename")}</button>
                    <button className="btn tiny" disabled={busy} title={tc2("catMgr.sortTitle")} onClick={() => shift(sel, -1)}>{tc2("catMgr.moveUp")}</button>
                    <button className="btn tiny" disabled={busy} title={tc2("catMgr.sortTitle")} onClick={() => shift(sel, 1)}>{tc2("catMgr.moveDown")}</button>
                    <button
                      className="btn tiny" disabled={busy || sel.builtin}
                      title={sel.builtin ? tc2("catMgr.sysNoDisableTitle") : tc2("catMgr.disableTitle")}
                      onClick={() => run(updateCategory(sel.id, { enabled: !sel.enabled }), sel.enabled ? tc2("catMgr.disabledToast", { name: sel.name }) : tc2("catMgr.enabledToast", { name: sel.name }), tc2("catMgr.toggleFail"))}
                    >{sel.enabled ? tc2("catMgr.disable") : tc2("catMgr.enable")}</button>
                  </div>

                  {selParent && (
                    <div className="row wrap" style={{ gap: "5px", alignItems: "center" }}>
                      <span className="hint">{tc2("catMgr.moveToLabel")}</span>
                      <select style={{ maxWidth: "220px" }} value={moveTo} onChange={(e) => setMoveTo(e.target.value)}>
                        <option value="">{tc2("catMgr.moveToPlaceholder")}</option>
                        {tops.filter((t) => t.id !== sel.parentId && t.id !== UNCATEGORIZED_ID).map((t) => (
                          <option key={t.id} value={t.id}>{t.name}</option>
                        ))}
                      </select>
                      <button
                        className="btn tiny" disabled={busy || !moveTo}
                        title="POST /api/categories/:id/move"
                        onClick={() => run(moveCategory(sel.id, moveTo), tc2("catMgr.movedToast", { name: sel.name }), tc2("catMgr.moveFail"), () => setMoveTo(""))}
                      >{tc2("catMgr.moveBtn")}</button>
                    </div>
                  )}

                  {sel.parentId === null && (
                    <div>
                      <div className="hint" style={{ marginBottom: "4px" }}>{tc2("catMgr.subsHeader", { count: (sel.children ?? []).length })}</div>
                      <div className="cat-manager-list">
                        {[...(sel.children ?? [])].sort(bySort).map((c) => (
                          <div key={c.id} className={"cat-mgr-row sub" + (selId === c.id ? " on" : "")}>
                            <button className="nm link" onClick={() => { setSelId(c.id); setRenameFor(null); setImpact(null); }} title={tc2("catMgr.editNamed", { name: c.name })}>{c.name}</button>
                            <span className="n">{c.itemCount}</span>
                            {c.builtin && <span className="mark">{tc2("catMgr.system")}</span>}
                            {!c.enabled && <span className="mark off">{tc2("catMgr.disabledShort")}</span>}
                            <span className="spacer" />
                            <button className="btn tiny" disabled={busy} onClick={() => shift(c, -1)} title={tc2("catMgr.moveUp")}>↑</button>
                            <button className="btn tiny" disabled={busy} onClick={() => shift(c, 1)} title={tc2("catMgr.moveDown")}>↓</button>
                            <button className="btn tiny" disabled={busy || c.builtin} onClick={() => run(updateCategory(c.id, { enabled: !c.enabled }), c.enabled ? tc2("catMgr.disabledToast", { name: c.name }) : tc2("catMgr.enabledToast", { name: c.name }), tc2("catMgr.toggleSubFail"))}>{c.enabled ? tc2("catMgr.disable") : tc2("catMgr.enable")}</button>
                            <button className="btn tiny danger" disabled={busy || c.builtin} title={c.builtin ? tc2("catMgr.sysNoDisableTitle") : tc2("catMgr.dangerHint")} onClick={() => openImpact(c, "delete")}>{tc2("catMgr.delete")}</button>
                          </div>
                        ))}
                        {(sel.children ?? []).length === 0 && <div className="hint">{tc2("catMgr.noSubs")}</div>}
                      </div>
                      <div className="row" style={{ gap: "5px", marginTop: "6px" }}>
                        <input type="text" placeholder={tc2("catMgr.newSubPlaceholder")} value={newSub} onChange={(e) => setNewSub(e.target.value)} />
                        <button
                          className="btn tiny" disabled={busy || !newSub.trim()}
                          onClick={() => run(createCategory({ name: newSub.trim(), parentId: sel.id }), tc2("catMgr.addedSub", { name: newSub.trim() }), tc2("catMgr.addSub"), () => setNewSub(""))}
                        >{tc2("catMgr.addSub")}</button>
                      </div>
                    </div>
                  )}

                  <div className="cat-danger">
                    <div className="row wrap" style={{ gap: "5px", alignItems: "center" }}>
                      <span className="hint">{tc2("catMgr.dangerHint")}</span>
                      <button className="btn tiny danger" disabled={busy || sel.builtin} title={sel.builtin ? tc2("catMgr.sysNoDisableTitle") : undefined} onClick={() => openImpact(sel, "delete")}>{tc2("catMgr.deleteBtn")}</button>
                      <button className="btn tiny danger" disabled={busy || sel.builtin} title={sel.builtin ? tc2("catMgr.sysNoDisableTitle") : undefined} onClick={() => openImpact(sel, "merge")}>{tc2("catMgr.mergeBtn")}</button>
                    </div>
                    {sel.builtin && <div className="hint" style={{ marginTop: "3px" }}>{tc2("catMgr.sysNoDeleteHint")}</div>}
                  </div>

                  {/* 影响面确认面板：子分类行上的「删除」按钮也会走到这里（impact.id 未必等于当前选中的 sel.id） */}
                  {impact && (
                    <div className="cat-confirm">
                      <b>{tc2(impact.kind === "delete" ? "catMgr.confirmDelete" : "catMgr.confirmMerge", { name: impact.name })}</b>
                      <div className="hint">
                        {tc2("catMgr.impactLabel", { id: impact.id })}{tc2("catMgr.impactItems")}<b>{impact.data.items}</b>
                        {typeof impact.data.direct === "number" ? tc2("catMgr.impactDirect", { count: impact.data.direct }) : ""}{tc2("catMgr.impactSubs")}<b>{impact.data.subs}</b>
                        {tc2("catMgr.impactPending")}<b>{impact.data.suggestions}</b>{tc2("catMgr.impactSafeNote")}
                      </div>
                      {impact.kind === "delete" ? (
                        <div className="row wrap" style={{ gap: "5px", alignItems: "center" }}>
                          <span className="hint">{tc2("catMgr.transferTo")}</span>
                          <select style={{ maxWidth: "240px" }} value={transferTo} onChange={(e) => setTransferTo(e.target.value)}>
                            <option value="none">{tc2("catMgr.transferNone")}</option>
                            {tops.filter((t) => t.id !== impact.id).map((t) => (
                              <option key={t.id} value={t.id}>{t.builtin ? tc2("catMgr.topPrefix") : ""}{t.name}</option>
                            ))}
                            {tops.flatMap((t) => (t.children ?? []).filter((c) => c.id !== impact.id).map((c) => (
                              <option key={c.id} value={c.id}>{t.name} › {c.name}</option>
                            )))}
                          </select>
                          <button className="btn tiny danger" disabled={busy} onClick={doDelete}>{tc2("catMgr.confirmDeleteBtn")}</button>
                          <button className="btn tiny" disabled={busy} onClick={() => setImpact(null)}>{tc2("catMgr.cancel")}</button>
                        </div>
                      ) : (
                        <div className="row wrap" style={{ gap: "5px", alignItems: "center" }}>
                          <span className="hint">{tc2("catMgr.mergeIntoLabel")}</span>
                          <select style={{ maxWidth: "240px" }} value={mergeInto} onChange={(e) => setMergeInto(e.target.value)}>
                            <option value="">{tc2("catMgr.pickTarget")}</option>
                            {(impactNode ? sameLevel(impactNode) : []).map((n) => <option key={n.id} value={n.id}>{n.name}</option>)}
                          </select>
                          <button className="btn tiny danger" disabled={busy || !mergeInto} onClick={doMerge}>{tc2("catMgr.confirmMergeBtn")}</button>
                          <button className="btn tiny" disabled={busy} onClick={() => setImpact(null)}>{tc2("catMgr.cancel")}</button>
                        </div>
                      )}
                    </div>
                  )}
                </>
              )}
            </div>
          </div>
        ) : (
          <div className="drawer-body">
            <div className="left">
              <div className="row" style={{ gap: "5px" }}>
                <input type="text" placeholder={tc2("catMgr.newTagPlaceholder")} value={tagName} onChange={(e) => setTagName(e.target.value)} />
                <input type="color" style={{ width: "42px", padding: "1px" }} value={tagColor} onChange={(e) => setTagColor(e.target.value)} title={tc2("catMgr.tagColorTitle")} />
                <button
                  className="btn tiny" disabled={busy || !tagName.trim()}
                  title="POST /api/tags"
                  onClick={() => run(createTag({ name: tagName.trim(), color: tagColor }), tc2("catMgr.createdTag", { name: tagName.trim() }), tc2("catMgr.createTag"), () => setTagName(""))}
                >{tc2("catMgr.createTag")}</button>
              </div>
              <div className="hint">{tc2("catMgr.tagHint")}</div>
            </div>
            <div className="right">
              <div className="cat-manager-list">
                {selectedTags.map((t) => {
                  const draft = tagEdits[t.id] ?? { name: t.name, color: t.color ?? "#4da3ff" };
                  const dirty = draft.name !== t.name || draft.color !== (t.color ?? "#4da3ff");
                  return (
                    <div className="tag-mgr-row" key={t.id}>
                      <input
                        type="color" value={draft.color} style={{ width: "36px", padding: "1px" }}
                        onChange={(e) => setTagEdits((m) => ({ ...m, [t.id]: { ...draft, color: e.target.value } }))}
                        title={tc2("catMgr.changeColor")}
                      />
                      <input
                        type="text" value={draft.name}
                        onChange={(e) => setTagEdits((m) => ({ ...m, [t.id]: { ...draft, name: e.target.value } }))}
                      />
                      <span className="n" title={tc2("catMgr.tagUseCount")}>{t.itemCount ?? "?"}</span>
                      {t.namespace && <span className="mark">{t.namespace}</span>}
                      <button
                        className="btn tiny" disabled={busy || !dirty || !draft.name.trim()}
                        title="PATCH /api/tags/:id"
                        onClick={() => run(updateTag(t.id, { name: draft.name.trim(), color: draft.color }), tc2("catMgr.updatedTag", { name: draft.name.trim() }), tc2("catMgr.save"), () => setTagEdits((m) => { const next = { ...m }; delete next[t.id]; return next; }))}
                      >{tc2("catMgr.save")}</button>
                      {tagDeleteId === t.id ? (
                        <>
                          <span className="hint">{tc2("catMgr.confirmDeleteTag", { count: t.itemCount ?? 0 })}</span>
                          <button className="btn tiny danger" disabled={busy} onClick={() => run(deleteTag(t.id), tc2("catMgr.deletedTag", { name: t.name }), tc2("catMgr.delete"), () => setTagDeleteId(null))}>{tc2("catMgr.confirmDeleteBtn")}</button>
                          <button className="btn tiny" onClick={() => setTagDeleteId(null)}>{tc2("catMgr.cancel")}</button>
                        </>
                      ) : (
                        <button className="btn tiny danger" disabled={busy} onClick={() => setTagDeleteId(t.id)}>{tc2("catMgr.delete")}</button>
                      )}
                    </div>
                  );
                })}
                {!selectedTags.length && <div className="hint">{tc2("catMgr.noTags")}</div>}
              </div>
            </div>
          </div>
        )}
      </div>
    </div>
  );
}
