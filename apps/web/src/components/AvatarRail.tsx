import type { AvatarMatch } from "@core/contracts";
import { useRef, useState } from "react";
import { addAlias, describeError, listAvatarAliases, removeAlias } from "../api";
import { useI18n } from "../i18n";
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
  includeUniversal: boolean;
  onIncludeUniversal: (v: boolean) => void;
  universalOnly: boolean;
  onUniversalOnly: (v: boolean) => void;
  match: AvatarMatch;
  onMatch: (m: AvatarMatch) => void;
  hits: number;
  onAliasesChanged?: () => void;
}) {
  const { t } = useI18n();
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
        <h2>{t("avatarRail.title")}</h2>
        <span className="hint">{shown.length}</span>
      </div>
      <div className="pane-body avatar-rail-controls">
        <div className="avatar-search-wrap">
          <input
            type="search"
            value={filter}
            onChange={(e) => setFilter(e.target.value)}
            placeholder={t("avatarRail.filterPlaceholder")}
            aria-label={t("avatarRail.filterPlaceholder")}
          />
          {filter && (
            <button type="button" className="avatar-search-clear" onClick={() => setFilter("")} aria-label={t("avatarRail.clearFilter")} title={t("common.clear")}>×</button>
          )}
        </div>
        <div className="row">
          <label className="chk" title={t("avatarRail.owned")}>
            <input type="checkbox" checked={props.ownedOnly} onChange={(e) => props.onOwnedOnly(e.target.checked)} />
            {t("avatarRail.owned")}
          </label>
          <span className="spacer" />
          <div className="seg">
            <button type="button" className={sortBy === "name" ? "on" : ""} aria-pressed={sortBy === "name"} onClick={() => updateSort("name")}>{t("avatarRail.sortName")}</button>
            <button type="button" className={sortBy === "count" ? "on" : ""} aria-pressed={sortBy === "count"} onClick={() => updateSort("count")}>{t("avatarRail.sortCount")}</button>
          </div>
        </div>
        <div className="row">
          <label className="chk" title={t("avatarRail.includeUniversalTitle")}>
            <input type="checkbox" checked={props.includeUniversal} onChange={(e) => props.onIncludeUniversal(e.target.checked)} />
            {t("avatarRail.includeUniversal")}
          </label>
          <span className="spacer" />
          <label className="chk" title={t("avatarRail.universalOnlyTitle")}>
            <input type="checkbox" checked={props.universalOnly} onChange={(e) => props.onUniversalOnly(e.target.checked)} />
            {t("avatarRail.universalOnly")}
          </label>
        </div>
        <div className="row">
          <div className="seg">
            <button type="button" className={props.match === "any" ? "on" : ""} aria-pressed={props.match === "any"} onClick={() => props.onMatch("any")}>{t("avatarRail.matchAny")}</button>
            <button type="button" className={props.match === "all" ? "on" : ""} aria-pressed={props.match === "all"} onClick={() => props.onMatch("all")}>{t("avatarRail.all")}</button>
          </div>
          <span className="spacer" />
          <span className="hint">{props.selected.length}</span>
          {props.selected.length > 0 && (
            <button type="button" className="btn tiny ghost" onClick={props.onClear}>{t("avatarRail.clearSelection")}</button>
          )}
        </div>
      </div>
      <div className="col-scroll">
        {props.loading && <div className="empty"><span className="spin" /> {t("common.loading")}</div>}
        {!props.loading && !shown.length && <div className="empty">{t("avatarRail.empty")}</div>}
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
                title={`${a.name} (${a.kind})\n${t("avatarRail.aliases")}: ${a.aliases.join(", ") || "—"}\n${a.owned ? t("avatarRail.ownedYes") : t("avatarRail.ownedNo")} · ${t("search.resultSummary", { total: a.itemCount })}`}
              >
                {isUrlLike(a.coverPath)
                  ? <img className="avatar-cover" src={a.coverPath as string} alt={a.name} loading="lazy" />
                  : <span className="avatar-cover" style={{ display: "grid", placeItems: "center", fontWeight: 700, color: "var(--fg-dim)" }}>{a.name.slice(0, 2)}</span>}
                <span style={{ minWidth: 0 }}>
                  <span className="avatar-name" style={{ display: "block" }}>{a.name}</span>
                  <span className="avatar-sub" style={{ display: "block" }}>
                    {a.kind} · {t("avatarRail.aliasCount", { count: a.aliases.length })}
                  </span>
                </span>
                <span className="row" style={{ gap: "6px" }}>
                  <span className={a.owned ? "owned-dot" : "unowned-dot"} title={a.owned ? t("avatarRail.ownedYes") : t("avatarRail.ownedNo")} />
                  <span className="badge" title={t("search.resultSummary", { total: a.itemCount })}>{a.itemCount}</span>
                </span>
              </button>
              <button type="button" className="btn tiny avatar-alias-toggle" disabled={aliasBusy}
                aria-label={`${t("avatarRail.aliases")}: ${a.name}`} aria-expanded={aliasAvatarId === a.id}
                title={t("avatarRail.aliases")} onClick={() => openAliases(a.id)}>{t("avatarRail.aliases")}</button>
                </div>
              {aliasAvatarId === a.id && (
                <div className="avatar-alias-editor">
                  {!aliasRows.length && <div className="hint">{t("avatarRail.noAliases")}</div>}
                  {aliasRows.map((row) => <div className="row" key={row.id}>
                    <span className="hint" style={{ flex: 1 }}>{row.alias}</span>
                    <button className="btn tiny ghost" disabled={aliasBusy} onClick={() => void deleteAlias(row)} aria-label={`${t("common.remove")} ${row.alias}`}>×</button>
                  </div>)}
                  <form className="row" onSubmit={(event) => { event.preventDefault(); void saveAlias(); }}>
                    <input type="text" aria-label={t("avatarRail.aliasPlaceholder")} value={aliasText} onChange={(e) => setAliasText(e.target.value)} placeholder={t("avatarRail.aliasPlaceholder")} />
                    <button type="submit" className="btn tiny" disabled={aliasBusy || !aliasText.trim()}>{aliasBusy ? t("common.saving") : t("avatarRail.addAlias")}</button>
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
