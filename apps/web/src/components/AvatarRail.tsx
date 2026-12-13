import type { AvatarMatch } from "@core/contracts";
import { useRef, useState } from "react";
import { addAlias, describeError, listAvatarAliases, removeAlias } from "../api";
import type { AvatarAliasRow, AvatarCard } from "../types";

const byAvatarName = new Intl.Collator("en", { sensitivity: "base", numeric: true });
const AVATAR_SORT_KEY = "av.avatarRailSort";
type AvatarSort = "name" | "count";
function readAvatarSort(): AvatarSort {
  try { return localStorage.getItem(AVATAR_SORT_KEY) === "count" ? "count" : "name"; } catch { return "name"; }
}

function isUrlLike(s: string | null): boolean {
  return !!s && /^(https?:|data:|blob:|\/)/i.test(s);
}

export function AvatarRail(props: {
  avatars: AvatarCard[];
  loading: boolean;
  selected: number[];
  onToggle: (id: number) => void;
  onClear: () => void;
  ownedOnly: boolean;
  onOwnedOnly: (v: boolean) => void;
  match: AvatarMatch;
  onMatch: (m: AvatarMatch) => void;
  hits: number;
  /** 打开搭配清单，未传时禁用。 */
  onOpenLoadouts?: () => void;
  onAliasesChanged?: () => void;
}) {
  const sel = new Set(props.selected);
  const [filter, setFilter] = useState("");
  const [sortBy, setSortBy] = useState<AvatarSort>(readAvatarSort);
  const updateSort = (next: AvatarSort) => {
    setSortBy(next);
    try { localStorage.setItem(AVATAR_SORT_KEY, next); } catch { /* ignore */ }
  };
  const needle = filter.trim().toLowerCase();
  const shown = (props.ownedOnly ? props.avatars.filter((a) => a.owned) : [...props.avatars])
    .filter((a) => !needle || a.name.toLowerCase().includes(needle) || a.aliases.some((al) => al.toLowerCase().includes(needle)))
    .sort((a, b) => sortBy === "count"
      ? (b.itemCount - a.itemCount) || byAvatarName.compare(a.name, b.name)
      : byAvatarName.compare(a.name, b.name));
  const [aliasAvatarId, setAliasAvatarId] = useState<number | null>(null);
  const [aliasRows, setAliasRows] = useState<AvatarAliasRow[]>([]);
  const [aliasText, setAliasText] = useState("");
  const [aliasBusy, setAliasBusy] = useState(false);
  const [aliasError, setAliasError] = useState("");
  const aliasRequest = useRef(0);
  const openAliases = (id: number) => {
    if (aliasBusy) return;
    const request = ++aliasRequest.current;
    setAliasError(""); setAliasText(""); setAliasRows([]);
    if (aliasAvatarId === id) { setAliasAvatarId(null); return; }
    setAliasAvatarId(id);
    void listAvatarAliases(id).then((rows) => {
      if (aliasRequest.current === request) setAliasRows(rows);
    }).catch((e) => { if (aliasRequest.current === request) setAliasError(describeError(e)); });
  };
  const saveAlias = async () => {
    if (aliasAvatarId === null || !aliasText.trim() || aliasBusy) return;
    setAliasBusy(true); setAliasError("");
    try {
      await addAlias(aliasAvatarId, aliasText.trim());
      ++aliasRequest.current;
      setAliasRows(await listAvatarAliases(aliasAvatarId));
      setAliasText(""); props.onAliasesChanged?.();
    } catch (e) { setAliasError(describeError(e)); }
    finally { setAliasBusy(false); }
  };
  const deleteAlias = async (row: AvatarAliasRow) => {
    if (aliasAvatarId === null || aliasBusy) return;
    setAliasBusy(true); setAliasError("");
    try {
      await removeAlias(aliasAvatarId, row.id);
      setAliasRows((current) => current.filter((x) => x.id !== row.id)); props.onAliasesChanged?.();
    } catch (e) { setAliasError(describeError(e)); }
    finally { setAliasBusy(false); }
  };
  return (
    <>
      <div className="pane-head">
        <h2>头像轨</h2>
        <span className="hint">{shown.length}</span>
        <span className="spacer" />
        <button
          className="btn tiny"
          disabled={!props.onOpenLoadouts}
          onClick={props.onOpenLoadouts}
          title="打开搭配清单并选择模型"
        >搭配</button>
      </div>
      <div className="pane-body avatar-rail-controls">
        <div className="avatar-search-wrap">
          <input
            type="search"
            value={filter}
            onChange={(e) => setFilter(e.target.value)}
            placeholder="筛选头像或别名…"
            aria-label="筛选头像或别名"
          />
          {filter && (
            <button type="button" className="avatar-search-clear" onClick={() => setFilter("")} aria-label="清空头像筛选" title="清空">×</button>
          )}
        </div>
        <div className="row">
          <label className="chk" title="只看已拥有（owned=1）的头像">
            <input type="checkbox" checked={props.ownedOnly} onChange={(e) => props.onOwnedOnly(e.target.checked)} />
            只看已拥有
          </label>
          <span className="spacer" />
          <div className="seg" title="头像列表排序">
            <button type="button" className={sortBy === "name" ? "on" : ""} aria-pressed={sortBy === "name"} onClick={() => updateSort("name")}>名称</button>
            <button type="button" className={sortBy === "count" ? "on" : ""} aria-pressed={sortBy === "count"} onClick={() => updateSort("count")}>数量</button>
          </div>
        </div>
        <div className="row" title="多选头像时的语义：任一 / 全部">
          <span className="hint">匹配</span>
          <div className="seg">
            <button type="button" className={props.match === "any" ? "on" : ""} aria-pressed={props.match === "any"} onClick={() => props.onMatch("any")}>任一</button>
            <button type="button" className={props.match === "all" ? "on" : ""} aria-pressed={props.match === "all"} onClick={() => props.onMatch("all")}>全部</button>
          </div>
          <span className="spacer" />
          <span className="hint">已选 {props.selected.length}</span>
          {props.selected.length > 0 && (
            <button type="button" className="btn tiny ghost" onClick={props.onClear}>清空</button>
          )}
        </div>
      </div>
      <div className="col-scroll">
        {props.loading && <div className="empty"><span className="spin" /> 载入头像…</div>}
        {!props.loading && !shown.length && <div className="empty">没有匹配的头像</div>}
        <div className="avatar-list">
          {shown.map((a) => {
            const on = sel.has(a.id);
            return (
              <div key={a.id}>
                <div className="avatar-row-entry">
              <button
                className={"avatar-row" + (on ? " on" : "")}
                aria-pressed={on}
                onClick={() => props.onToggle(a.id)}
                title={`${a.name}（${a.kind}）\n别名：${a.aliases.join("、") || "—"}\n拥有：${a.owned ? "是" : "否"}\n命中条目：${a.itemCount}`}
              >
                {isUrlLike(a.coverPath)
                  ? <img className="avatar-cover" src={a.coverPath as string} alt={a.name} loading="lazy" />
                  : <span className="avatar-cover" style={{ display: "grid", placeItems: "center", fontWeight: 700, color: "var(--fg-dim)" }}>{a.name.slice(0, 2)}</span>}
                <span style={{ minWidth: 0 }}>
                  <span className="avatar-name" style={{ display: "block" }}>{a.name}</span>
                  <span className="avatar-sub" style={{ display: "block" }}>
                    {a.kind} · {a.aliases.length} 别名
                  </span>
                </span>
                <span className="row" style={{ gap: "6px" }}>
                  <span className={a.owned ? "owned-dot" : "unowned-dot"} title={a.owned ? "已拥有" : "未拥有"} />
                  <span className="badge" title="命中条目数">{a.itemCount}</span>
                </span>
              </button>
              <button type="button" className="btn tiny avatar-alias-toggle" disabled={aliasBusy}
                aria-label={`编辑 ${a.name} 的别名`} aria-expanded={aliasAvatarId === a.id}
                title="编辑别名" onClick={() => openAliases(a.id)}>别名</button>
                </div>
              {aliasAvatarId === a.id && (
                <div className="avatar-alias-editor">
                  {aliasRows.map((row) => <div className="row" key={row.id}>
                    <span className="hint" style={{ flex: 1 }}>{row.alias}</span>
                    <button className="btn tiny ghost" disabled={aliasBusy} onClick={() => void deleteAlias(row)} aria-label={`移除别名 ${row.alias}`}>×</button>
                  </div>)}
                  <form className="row" onSubmit={(event) => { event.preventDefault(); void saveAlias(); }}>
                    <input type="text" aria-label="新别名" value={aliasText} onChange={(e) => setAliasText(e.target.value)} placeholder="输入别名" />
                    <button type="submit" className="btn tiny" disabled={aliasBusy || !aliasText.trim()}>{aliasBusy ? "保存中…" : "添加"}</button>
                  </form>
                  {aliasError && <div className="hint" role="alert">{aliasError}</div>}
                </div>
              )}
              </div>
            );
          })}
        </div>
      </div>
    </>
  );
}
