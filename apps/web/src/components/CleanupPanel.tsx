/**
 * 整理待办面板（cleanup-todos spec §6.1–§6.3 / §7.2；P4-T4）。
 *
 * 真实读写已准 8 端点（apps/server/src/http/routes/cleanup.ts）：
 * 四类 rule tab + 计数、搜索、头像/分类筛选、已忽略显示、独立「已忽略管理」（含 resolved/粘性恢复）、
 * 保存筛选（应用/新增/改名/删除，PATCH 用数值 version 做 CAS，409 提示刷新并重拉）。
 *
 * 边界：
 * - local 策略必选、无「未选」态；主 UI 默认 include_local（用户 m00868 已准），每个 GET 都显式传。
 * - POST ignore 返回的是 include_local 视图，不作为所选策略的真相：成功后按当前策略重拉 todos。
 * - counts 是规则命中计数（ignored 不影响），与当前列表 total 分页口径不同；counts.<rule>.ignored 是命中子集。
 * - missing_file 是库内标记（上次扫描/确认），不是实时磁盘检查。
 * - 不自动 scan/repair/删文件/改条目状态；只提供跳详情与忽略/恢复。
 * - 父挂载（App 入口/onOpenItem）归 task34；本组件只提供可接 props，不假称已主 UI 可用。
 */
import { useCallback, useEffect, useRef, useState } from "react";
import {
  ApiError, apiMode, createCleanupFilter, deleteCleanupFilter, describeError, getCategories,
  ignoreCleanupTodo, listAvatars, listCleanupFilters, listCleanupIgnores, listCleanupTodos,
  restoreCleanupIgnore, updateCleanupFilter,
} from "../api";
import type {
  AvatarCard, CategoryNode, CleanupFilterRow, CleanupIgnoresResponse, CleanupRule,
  CleanupTodoRow, CleanupTodosResponse, LocalSourcePolicy,
} from "../types";
import {
  CLEANUP_RULES, DEFAULT_LOCAL_POLICY, MISSING_FILE_NOTE, countsCaption, countsTotal, evidenceText,
  filterBody, resolvedLabel, ruleLabel, savedFilterToState, type CleanupListState,
} from "../cleanup-view";
import { tTools, useToolsT } from "../i18n/modules/tools";
import { Badge, Section, Spinner, STATUS_LABEL, useDebounced } from "./ui";
import { ItemCardView } from "./ItemCardView";

export interface CleanupPanelProps {
  /** 跳条目详情；父挂载（task34）提供。缺省时只提示，不伪造跳转。 */
  onOpenItem?: (id: number) => void;
  onToast?: (kind: "ok" | "bad" | "info", text: string) => void;
  /** 从条目详情返回时刷新当前待办列表。 */
  refreshKey?: number;
}

/** 错误文案：mock 模式真缺能力要明示，不伪写成功。 */
function errorText(e: unknown): string {
  const base = describeError(e);
  return apiMode() === "mock" ? tTools("cleanup.mockError", { err: base }) : base;
}

function flattenCategories(nodes: CategoryNode[], depth = 0): { node: CategoryNode; depth: number }[] {
  const out: { node: CategoryNode; depth: number }[] = [];
  for (const n of nodes) {
    out.push({ node: n, depth });
    if (n.children && n.children.length > 0) out.push(...flattenCategories(n.children, depth + 1));
  }
  return out;
}

export function CleanupPanel(props: CleanupPanelProps) {
  const tt = useToolsT();
  const [rule, setRule] = useState<CleanupRule | null>(null);
  const [q, setQ] = useState("");
  const debouncedQ = useDebounced(q, 300);
  const [avatarIds, setAvatarIds] = useState<number[]>([]);
  const [categoryIds, setCategoryIds] = useState<string[]>([]);
  const [ignored, setIgnored] = useState<"hide" | "show" | "only">("hide");
  const [sort, setSort] = useState<"updated" | "title">("updated");
  const [policy, setPolicy] = useState<LocalSourcePolicy>(DEFAULT_LOCAL_POLICY);
  const [limit, setLimit] = useState(50);
  const [offset, setOffset] = useState(0);
  const [data, setData] = useState<CleanupTodosResponse | null>(null);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState("");
  const [busy, setBusy] = useState("");
  const [avatars, setAvatars] = useState<AvatarCard[]>([]);
  const [categories, setCategories] = useState<CategoryNode[]>([]);
  const [filters, setFilters] = useState<CleanupFilterRow[]>([]);
  const [selectedFilterId, setSelectedFilterId] = useState<number | null>(null);
  const [filterName, setFilterName] = useState("");
  const [renaming, setRenaming] = useState("");
  const [confirmDeleteFilter, setConfirmDeleteFilter] = useState<number | null>(null);
  const [managementOpen, setManagementOpen] = useState(false);
  const [resolvedFilter, setResolvedFilter] = useState<"any" | "true" | "false">("any");
  const [ignores, setIgnores] = useState<CleanupIgnoresResponse | null>(null);
  const [ignoresLoading, setIgnoresLoading] = useState(false);
  const [ignoresError, setIgnoresError] = useState("");
  const todoRequest = useRef(0);
  const ignoreRequest = useRef(0);

  const toast = (kind: "ok" | "bad" | "info", text: string) => props.onToast?.(kind, text);

  /** 当前 UI 条件 → 保存筛选 JSON 的共同来源（策略必选）。 */
  const listState: CleanupListState = {
    rule, q, avatarIds, categoryIds, ignored, sort,
    localSourcePolicy: policy, limit, offset,
  };

  const reloadTodos = useCallback(() => {
    const request = ++todoRequest.current;
    setLoading(true); setError("");
    listCleanupTodos({
      rule: rule ?? undefined, ignored, q: debouncedQ, avatarIds, categoryIds, sort,
      localSourcePolicy: policy, limit, offset,
    })
      .then((result) => { if (request === todoRequest.current) setData(result); })
      .catch((e) => { if (request === todoRequest.current) setError(errorText(e)); })
      .finally(() => { if (request === todoRequest.current) setLoading(false); });
  }, [rule, debouncedQ, avatarIds, categoryIds, ignored, sort, policy, limit, offset]);

  const reloadIgnores = useCallback(() => {
    const request = ++ignoreRequest.current;
    if (!managementOpen) { setIgnores(null); setIgnoresLoading(false); setIgnoresError(""); return; }
    setIgnoresLoading(true); setIgnoresError("");
    listCleanupIgnores({ resolved: resolvedFilter, localSourcePolicy: policy, limit: 100 })
      .then((result) => { if (request === ignoreRequest.current) setIgnores(result); })
      .catch((e) => { if (request === ignoreRequest.current) setIgnoresError(errorText(e)); })
      .finally(() => { if (request === ignoreRequest.current) setIgnoresLoading(false); });
  }, [managementOpen, resolvedFilter, policy]);

  const reloadFilters = useCallback(() => {
    listCleanupFilters()
      .then((res) => setFilters(res.filters))
      .catch((e) => toast("bad", errorText(e)));
  }, [props.onToast]);

  useEffect(() => { reloadTodos(); }, [reloadTodos, props.refreshKey]);
  useEffect(() => { reloadIgnores(); }, [reloadIgnores, props.refreshKey]);
  useEffect(() => { reloadFilters(); }, [reloadFilters]);
  useEffect(() => { setConfirmDeleteFilter(null); }, [selectedFilterId]);
  useEffect(() => {
    // 过滤选项失败不阻塞列表；不伪造选项。
    listAvatars().then((res) => setAvatars(res.avatars)).catch(() => { /* 选项降级 */ });
    getCategories().then((res) => setCategories(res.categories)).catch(() => { /* 选项降级 */ });
  }, []);

  const openItem = (id: number) => {
    if (props.onOpenItem) props.onOpenItem(id);
    else toast("info", tt("cleanup.openItemFallback"));
  };

  const favoriteHint = () => toast("info", tt("cleanup.favoriteHint"));

  /** 忽略：POST 后按所选策略重拉 todos（POST 的 resolved 是 include_local 视图，不当真相）。 */
  const ignoreRow = (row: CleanupTodoRow) => {
    setBusy("ignore:" + row.item.id + ":" + row.rule);
    ignoreCleanupTodo({ itemId: row.item.id, rule: row.rule })
      .then(() => {
        toast("ok", tt("cleanup.ignoredToast"));
        reloadTodos();
        if (managementOpen) reloadIgnores();
      })
      .catch((e) => toast("bad", errorText(e)))
      .finally(() => setBusy(""));
  };

  /** 恢复=删忽略行；问题仍在则回到列表，问题已解决则自然不出现。 */
  const restoreIgnore = (itemId: number, rule: CleanupRule) => {
    setBusy("restore:" + itemId + ":" + rule);
    restoreCleanupIgnore(itemId, rule)
      .then(() => {
        toast("ok", tt("cleanup.restoredToast"));
        reloadTodos();
        if (managementOpen) reloadIgnores();
      })
      .catch((e) => toast("bad", errorText(e)))
      .finally(() => setBusy(""));
  };

  /** 保存当前条件：filter 用服务端实际键，策略取当前所选（不是硬编码 include_local）。 */
  const saveFilter = () => {
    const name = filterName.trim();
    if (!name) { toast("bad", tt("cleanup.filterNameRequired")); return; }
    setBusy("save-filter");
    createCleanupFilter({ name, filter: filterBody(listState) })
      .then((res) => {
        toast("ok", tt("cleanup.filterSaved", { name: res.filter.name }));
        setFilterName("");
        setSelectedFilterId(res.filter.id);
        reloadFilters();
      })
      .catch((e) => toast("bad", errorText(e)))
      .finally(() => setBusy(""));
  };

  /** 改名：必须用列表里的数值 version 做 CAS；409 提示刷新并重拉，不静默覆盖。 */
  const renameFilter = () => {
    const target = filters.find((f) => f.id === selectedFilterId);
    if (!target) { toast("bad", tt("cleanup.selectFilterToRename")); return; }
    const name = renaming.trim();
    if (!name) { toast("bad", tt("cleanup.filterNameRequired")); return; }
    setBusy("rename-filter");
    updateCleanupFilter(target.id, { name, expectedVersion: target.version })
      .then((res) => {
        toast("ok", tt("cleanup.filterRenamed", { name: res.filter.name }));
        setRenaming("");
        reloadFilters();
      })
      .catch((e) => {
        if (e instanceof ApiError && e.status === 409) {
          toast("bad", tt("common.conflictReload", { err: describeError(e) }));
          reloadFilters();
        } else toast("bad", errorText(e));
      })
      .finally(() => setBusy(""));
  };

  const deleteFilter = () => {
    const target = filters.find((f) => f.id === selectedFilterId);
    if (!target) { toast("bad", tt("cleanup.selectFilterToDelete")); return; }
    setBusy("delete-filter");
    deleteCleanupFilter(target.id)
      .then(() => {
        toast("ok", tt("cleanup.filterDeleted", { name: target.name }));
        if (selectedFilterId === target.id) setSelectedFilterId(null);
        setConfirmDeleteFilter(null);
        reloadFilters();
      })
      .catch((e) => toast("bad", errorText(e)))
      .finally(() => setBusy(""));
  };

  /** 应用保存筛选：恢复条件（策略必选），offset 归零。 */
  const applyFilter = (id: number) => {
    const target = filters.find((f) => f.id === id);
    if (!target) return;
    const next = savedFilterToState(target.filter);
    setRule(next.rule ?? null);
    setQ(next.q ?? "");
    setAvatarIds(next.avatarIds ?? []);
    setCategoryIds(next.categoryIds ?? []);
    setIgnored(next.ignored ?? "hide");
    setSort(next.sort ?? "updated");
    setPolicy(next.localSourcePolicy);
    setLimit(next.limit ?? 50);
    setOffset(0);
    setSelectedFilterId(id);
    toast("info", tt("cleanup.filterApplied", { name: target.name }));
  };

  const total = data?.total ?? 0;
  const shown = data?.items.length ?? 0;
  const from = shown === 0 ? 0 : offset + 1;
  const to = offset + shown;
  const catOptions = flattenCategories(categories);

  return (
    <Section
      title={<>{tt("cleanup.title")} {data && <Badge tone="muted">{data.total}</Badge>}</>}
      right={<button className="btn tiny" onClick={() => { reloadTodos(); reloadFilters(); reloadIgnores(); }} disabled={loading}>{loading ? "…" : tt("common.refresh")}</button>}
    >
      {error && <div className="hint" style={{ color: "var(--bad)" }}>{error}</div>}

      <div className="row wrap" style={{ gap: "6px" }}>
        <div className="seg">
          <button className={rule === null ? "on" : ""} onClick={() => { setRule(null); setOffset(0); }}>{tt("cleanup.all")} {data ? countsTotal(data.counts) : "…"}</button>
          {CLEANUP_RULES.map((r) => (
            <button key={r} className={rule === r ? "on" : ""} onClick={() => { setRule(r); setOffset(0); }}>
              {ruleLabel(r)} {data ? data.counts[r].total : "…"}
            </button>
          ))}
        </div>
        <span className="spacer" />
        <label className="chk" title={tt("cleanup.localPolicyTitle")}>
          {tt("cleanup.localItems")}
          <select
            value={policy}
            onChange={(e) => { setPolicy(e.target.value === "exclude_local" ? "exclude_local" : "include_local"); setOffset(0); }}
            title={tt("cleanup.localPolicyTitle")}
          >
            <option value="exclude_local">{tt("cleanup.excludeLocal")}</option>
            <option value="include_local">{tt("cleanup.includeLocal")}</option>
          </select>
        </label>
      </div>

      {data && <div className="hint" style={{ marginTop: "4px" }}>{countsCaption(data.counts)}</div>}
      {data && (
        <div className="hint">
          {tt("cleanup.pagingHint", { total: data.total })}
          {ignored === "only" ? tt("cleanup.ignoredOnlyHint") : ""}
        </div>
      )}

      <div className="row wrap" style={{ gap: "6px", marginTop: "8px" }}>
        <input type="search" aria-label={tt("cleanup.searchAria")} value={q} placeholder={tt("cleanup.searchPlaceholder")} onChange={(e) => { setQ(e.target.value); setOffset(0); }} />
      </div>

      <details className="batch-secondary" style={{ marginTop: "6px" }}>
        <summary>{tt("cleanup.advanced")}</summary>
      <div className="row wrap" style={{ gap: "6px", marginTop: "6px" }}>
        <select
          multiple
          size={3}
          value={avatarIds.map(String)}
          onChange={(e) => { setAvatarIds(Array.from(e.target.selectedOptions).map((o) => Number(o.value)).filter((n) => Number.isFinite(n))); setOffset(0); }}
          title={tt("cleanup.avatarFilterTitle")}
        >
          {avatars.map((a) => <option key={a.id} value={a.id}>{a.name}</option>)}
        </select>
        <select
          multiple
          size={3}
          value={categoryIds}
          onChange={(e) => { setCategoryIds(Array.from(e.target.selectedOptions).map((o) => o.value)); setOffset(0); }}
          title={tt("cleanup.categoryFilterTitle")}
        >
          {catOptions.map(({ node, depth }) => (
            <option key={node.id} value={node.id}>{"　".repeat(depth) + node.name}</option>
          ))}
        </select>
        <select
          value={ignored}
          onChange={(e) => { setIgnored(e.target.value === "show" ? "show" : e.target.value === "only" ? "only" : "hide"); setOffset(0); }}
          title={tt("cleanup.ignoredFilterTitle")}
        >
          <option value="hide">{tt("cleanup.ignoredHide")}</option>
          <option value="show">{tt("cleanup.ignoredShow")}</option>
          <option value="only">{tt("cleanup.ignoredOnly")}</option>
        </select>
        <select value={sort} onChange={(e) => { setSort(e.target.value === "title" ? "title" : "updated"); setOffset(0); }} title={tt("cleanup.sortTitle")}>
          <option value="updated">{tt("cleanup.sortUpdated")}</option>
          <option value="title">{tt("cleanup.sortName")}</option>
        </select>
      </div>

      <div className="row wrap" style={{ gap: "6px", marginTop: "6px" }}>
        <select
          value={selectedFilterId ?? ""}
          onChange={(e) => { const id = Number(e.target.value); if (id > 0) applyFilter(id); else setSelectedFilterId(null); }}
          title={tt("cleanup.applyFilterTitle")}
        >
          <option value="">{tt("cleanup.selectSavedFilter")}</option>
          {filters.map((f) => <option key={f.id} value={f.id}>{f.name} (v{f.version})</option>)}
        </select>
        <input value={filterName} placeholder={tt("cleanup.newFilterPlaceholder")} onChange={(e) => setFilterName(e.target.value)} />
        <button className="btn tiny" disabled={busy !== ""} onClick={saveFilter}>{busy === "save-filter" ? <Spinner /> : tt("cleanup.saveFilter")}</button>
        <input value={renaming} placeholder={tt("cleanup.renamePlaceholder")} onChange={(e) => setRenaming(e.target.value)} />
        <button className="btn tiny" disabled={busy !== "" || selectedFilterId === null} onClick={renameFilter}>{tt("cleanup.renameBtn")}</button>
        {confirmDeleteFilter !== null && confirmDeleteFilter === selectedFilterId
          ? <button className="btn tiny danger" disabled={busy !== ""} onClick={deleteFilter}>{tt("cleanup.confirmDeleteFilter")}</button>
          : <button className="btn tiny danger" disabled={busy !== "" || selectedFilterId === null} onClick={() => setConfirmDeleteFilter(selectedFilterId)}>{tt("cleanup.deleteFilter")}</button>}
      </div>

      <div className="row wrap" style={{ gap: "6px", marginTop: "6px" }}>
        <button className="btn tiny" onClick={() => setManagementOpen((v) => !v)}>{managementOpen ? tt("cleanup.closeIgnoreMgmt") : tt("cleanup.openIgnoreMgmt")}</button>
        {managementOpen && (
          <select
            value={resolvedFilter}
            onChange={(e) => setResolvedFilter(e.target.value === "true" ? "true" : e.target.value === "false" ? "false" : "any")}
            title={tt("cleanup.resolvedFilterTitle")}
          >
            <option value="any">{tt("cleanup.resolvedAny")}</option>
            <option value="true">{tt("cleanup.resolvedTrue")}</option>
            <option value="false">{tt("cleanup.resolvedFalse")}</option>
          </select>
        )}
      </div>

      {managementOpen && (
        <div style={{ borderTop: "1px solid var(--line-soft)", marginTop: "6px", paddingTop: "6px" }}>
          <div className="hint">
            {tt("cleanup.ignoreMgmtHint")}
          </div>
          {ignoresError && <div className="hint" style={{ color: "var(--bad)" }}>{ignoresError}</div>}
          {ignoresLoading && <div className="hint"><Spinner /> {tt("cleanup.loadingIgnores")}</div>}
          {ignores && ignores.ignores.length === 0 && <div className="hint">{tt("cleanup.noIgnores")}</div>}
          {ignores && ignores.ignores.map((ig) => (
            <div key={ig.itemId + ":" + ig.rule} style={{ borderTop: "1px solid var(--line-soft)", padding: "4px 0" }}>
              <div className="row wrap" style={{ gap: "6px" }}>
                <b>{ig.item.title}</b>
                <Badge tone="warn">{ruleLabel(ig.rule)}</Badge>
                <span className="hint">#{ig.itemId} · {STATUS_LABEL[ig.item.status]}</span>
                <span className="hint">{resolvedLabel(ig.resolved)}</span>
                {ig.note && <span className="hint">{tt("cleanup.notePrefix", { note: ig.note })}</span>}
                <span className="spacer" />
                <button className="btn tiny" disabled={busy !== ""} onClick={() => restoreIgnore(ig.itemId, ig.rule)}>{tt("cleanup.restore")}</button>
              </div>
            </div>
          ))}
        </div>
      )}

      </details>

      {!loading && !error && data && data.items.length === 0 && (
        <div className="hint" style={{ marginTop: "6px" }}>{tt("cleanup.empty")}</div>
      )}

      {data && data.items.length > 0 && (
        <div className="grid" style={{ padding: "8px 0" }}>
          {data.items.map((row) => (
            <div key={row.item.id + ":" + row.rule} style={{ display: "flex", flexDirection: "column", gap: "4px", minWidth: 0 }}>
              <ItemCardView item={row.item} onOpen={openItem} onToggleFavorite={favoriteHint} imported={false} />
              <div className="row wrap" style={{ gap: "4px" }}>
                <Badge tone="warn">{ruleLabel(row.rule)}</Badge>
                {row.ignored && <Badge tone="muted">{tt("cleanup.ignoredBadge")}</Badge>}
                {row.ignored && resolvedLabel(row.resolved) !== "" && <span className="hint">{resolvedLabel(row.resolved)}</span>}
                <span className="spacer" />
                {row.ignored
                  ? <button className="btn tiny" disabled={busy !== ""} onClick={() => restoreIgnore(row.item.id, row.rule)}>{tt("cleanup.restore")}</button>
                  : <button className="btn tiny" disabled={busy !== ""} onClick={() => ignoreRow(row)}>{tt("cleanup.ignore")}</button>}
              </div>
              <div className="hint">{tt("cleanup.evidencePrefix", { text: evidenceText(row) })}</div>
              {row.rule === "missing_file" && <div className="hint" style={{ color: "var(--warn)" }}>{MISSING_FILE_NOTE}</div>}
            </div>
          ))}
        </div>
      )}

      <div className="row wrap" style={{ gap: "6px", marginTop: "4px" }}>
        <span className="hint">{tt("cleanup.pageRange", { from, to, total })}</span>
        <span className="spacer" />
        <button className="btn tiny" disabled={offset <= 0 || loading} onClick={() => setOffset(Math.max(0, offset - limit))}>{tt("common.prevPage")}</button>
        <button className="btn tiny" disabled={loading || offset + shown >= total} onClick={() => setOffset(offset + limit)}>{tt("common.nextPage")}</button>
      </div>
    </Section>
  );
}
