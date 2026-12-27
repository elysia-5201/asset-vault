import { memo, useEffect, useState, type ReactNode } from "react";
import { getSearchAlternatives, getSearchFacets, getSearchSuggestions, describeError, type SearchFacet } from "../api";
import { useI18n, type TranslationKey } from "../i18n";
import { useCoreT } from "../i18n/modules/categories_core";
import type { ItemQuery, ItemsResponse } from "../types";
import { useDebounced } from "./ui";

export type SearchToolPanel = "facets" | "saved" | null;

const FACET_LABEL_KEYS: Record<SearchFacet, TranslationKey> = {
  author: "search.facetAuthor",
  tag: "search.facetTag",
  color: "search.facetColor",
  style: "search.facetStyle",
  size: "search.facetSize",
  added: "search.facetAdded",
  updated: "search.facetUpdated",
  update: "search.facetUpdate",
  available: "search.facetAvailable",
  format: "search.facetFormat",
  site: "search.facetSite",
  status: "search.facetStatus",
  favorite: "search.facetFavorite",
  imported: "search.facetImported",
  avatar: "search.facetAvatar",
};
const FACET_VALUE_KEYS: Record<string, TranslationKey> = {
  favorite: "search.valFavorite",
  "-favorite": "search.valNotFavorite",
  imported: "search.valImported",
  "-imported": "search.valNotImported",
  update: "search.valHasUpdate",
  "-update": "search.valNoUpdate",
  present: "search.valPresent",
  missing: "search.valMissing",
  "7d": "search.val7d",
  "30d": "search.val30d",
  "90d": "search.val90d",
};
const historyKey = "assetvault.search.history";
const savedKey = "assetvault.search.saved";
function readList(key: string): string[] {
  try {
    const raw: unknown = JSON.parse(localStorage.getItem(key) ?? "[]");
    return Array.isArray(raw) ? raw.filter((v): v is string => typeof v === "string").slice(0, 12) : [];
  } catch { return []; }
}
function storeList(key: string, list: string[]) {
  try { localStorage.setItem(key, JSON.stringify(list)); } catch { /* Keep the session list. */ }
}

export const SearchTools = memo(function SearchTools(props: {
  panel: SearchToolPanel;
  text: string;
  query: ItemQuery;
  result: ItemsResponse["search"];
  loading: boolean;
  total: number;
  onText: (text: string) => void;
  homeSearchActions?: ReactNode;
}) {
  const { t } = useI18n();
  const tc2 = useCoreT();
  const { panel } = props;
  const [facet, setFacet] = useState<SearchFacet>("author");
  const [options, setOptions] = useState<{ value: string; count: number }[]>([]);
  const [history, setHistory] = useState(() => readList(historyKey));
  const [saved, setSaved] = useState(() => readList(savedKey));
  const [message, setMessage] = useState("");
  const [alternatives, setAlternatives] = useState<Awaited<ReturnType<typeof getSearchAlternatives>>>();
  const [related, setRelated] = useState<{ query: string; label: string }[]>([]);
  const settled = useDebounced(props.text, 700);
  const offset = props.text.length - props.text.trimStart().length;
  const replace = (start: number, end: number) => props.onText((props.text.slice(0, start + offset) + props.text.slice(end + offset)).trim());

  useEffect(() => {
    const text = settled.trim();
    if (!text) return;
    setHistory((before) => {
      if (before[0] === text) return before;
      const next = [text, ...before.filter((v) => v !== text)].slice(0, 12);
      storeList(historyKey, next);
      return next;
    });
  }, [settled]);

  useEffect(() => {
    setMessage("");
    if (panel !== "facets") return;
    const request = new AbortController();
    setOptions([]);
    getSearchFacets(props.query, facet, request.signal).then((data) => setOptions(data.options))
      .catch((error) => { if (!request.signal.aborted) setMessage(describeError(error)); });
    return () => request.abort();
  }, [panel, facet, props.query]);

  useEffect(() => {
    setAlternatives(undefined); setRelated([]);
    if (props.loading || props.total || !props.query.q?.trim()) return;
    const request = new AbortController();
    getSearchAlternatives(props.query, request.signal).then((data) => {
      if (!request.signal.aborted) setAlternatives(data);
    }).catch(() => {});
    getSearchSuggestions(props.query.q, request.signal).then((r) => {
      if (!request.signal.aborted) setRelated(r.suggestions);
    }).catch(() => {});
    return () => request.abort();
  }, [props.loading, props.total, props.query]);

  const addFacet = (value: string) => {
    const field = facet === "update" ? "has" : ["available", "favorite", "imported"].includes(facet) ? "is" : facet;
    const exclude = (facet === "favorite" || facet === "imported" || facet === "update") && value.startsWith("-");
    const queryValue = facet === "available" && value === "present" ? "available" : exclude ? value.slice(1) : value;
    const escaped = /\s/u.test(queryValue) ? '"' + queryValue.replace(/"/gu, '\\"') + '"' : queryValue;
    props.onText([props.text.trim(), (exclude ? "-" : "") + field + ":" + escaped].filter(Boolean).join(" "));
  };
  const toggleSave = () => {
    const text = props.text.trim();
    if (!text) return;
    const next = saved.includes(text) ? saved.filter((v) => v !== text) : [text, ...saved].slice(0, 12);
    setSaved(next); storeList(savedKey, next);
  };
  const current = props.query.q === props.text.trim() ? props.result : undefined;
  const visibleIntents = current ? current.intents.filter((v) => v.label !== "插件") : [];
  const hasParsedTokens = !!current && (current.filters.length > 0 || visibleIntents.length > 0);
  const showEmptyHelp = !props.loading && !props.total && !!props.query.q
    && (!!alternatives?.index.pending || !!alternatives?.index.contentPending || !!alternatives?.relaxations.some((v) => v.count > 0) || related.length > 0);

  if (!panel && !hasParsedTokens && !message && !showEmptyHelp) return null;

  const edit = (start: number, end: number) => {
    const input = document.querySelector<HTMLInputElement>('.search-wrap input[type="search"]');
    input?.focus();
    input?.setSelectionRange(start + offset, end + offset);
  };

  return <section className="search-tools" aria-label={tc2("searchTools.aria")}>
    {hasParsedTokens && current && <div className="row wrap">
      {current.filters.map((filter) => <span className="chip" key={filter.start + ":" + filter.end}>
        <button type="button" onClick={() => edit(filter.start, filter.end)} title={tc2("searchTools.editFilter")}>{props.text.slice(filter.start + offset, filter.end + offset)}</button>
        <button type="button" onClick={() => replace(filter.start, filter.end)} title={tc2("searchTools.removeFilter")} aria-label={tc2("searchTools.removeFilter")}>×</button></span>)}
      {visibleIntents.map((v) => <button type="button" className="chip search-intent" key={v.start + ":" + v.end + ":" + v.text}
        onClick={() => replace(v.start, v.end)} title={tc2("searchTools.removeTerm")}>{v.label} ×</button>)}
    </div>}
    {panel === "facets" && <div className="search-facets-panel">
      <select className="facet-select" aria-label={t("search.exploreFacets")} value={facet} onChange={(e) => { setMessage(""); setFacet(e.target.value as SearchFacet); }}>
        {(Object.keys(FACET_LABEL_KEYS) as SearchFacet[]).map((id) => <option key={id} value={id}>{t(FACET_LABEL_KEYS[id])}</option>)}
      </select>
      <div className="row wrap" style={{ flex: 1, minWidth: 0 }}>
        {options.map((v) => <button type="button" className="btn tiny" key={v.value} onClick={() => addFacet(v.value)}>{FACET_VALUE_KEYS[v.value] ? t(FACET_VALUE_KEYS[v.value]) : v.value} · {v.count}</button>)}
        {!options.length && !message && <span className="hint">{t("search.noFacetItems")}</span>}
      </div>
    </div>}
    {panel === "saved" && <div className="search-saved">
      <div className="row wrap">
        <button type="button" className="btn tiny" disabled={!props.text.trim()} onClick={toggleSave}>
          {saved.includes(props.text.trim()) ? t("search.unsaveCurrentQuery") : t("search.saveCurrentQuery")}
        </button>
        {props.homeSearchActions}
      </div>
      {!!saved.length && <div className="row wrap"><span className="hint">{t("search.savedQueries")}</span>{saved.map((q) => <button type="button" className="chip" key={q} onClick={() => props.onText(q)}>{q}</button>)}</div>}
      {!!history.length && <div className="row wrap"><span className="hint">{t("search.recentQueries")}</span>{history.map((q) => <button type="button" className="chip" key={q} onClick={() => props.onText(q)}>{q}</button>)}
        <button type="button" className="btn tiny ghost" onClick={() => { setHistory([]); storeList(historyKey, []); }}>{t("search.clearHistory")}</button></div>}
      {!saved.length && !history.length && <span className="hint">{t("search.noHistory")}</span>}
    </div>}
    {message && <div className="hint" role="status">{message}</div>}
    {showEmptyHelp && <div className="row wrap" aria-label={tc2("searchTools.suggestionsAria")}>
      {alternatives && alternatives.index.pending > 0 && <span className="hint">{tc2("searchTools.indexPending", { count: alternatives.index.pending })}</span>}
      {alternatives && alternatives.index.contentPending > 0 && <span className="hint">{tc2("searchTools.contentPending", { count: alternatives.index.contentPending })}</span>}
      {alternatives?.relaxations.filter((v) => v.count > 0).map((v) => <button type="button" className="btn tiny" key={v.query}
        onClick={() => props.onText(v.query)}>{tc2("searchTools.relaxSuggestion", { removed: v.removed, count: v.count })}</button>)}
      {related.slice(0, 4).map((v) => <button type="button" className="btn tiny" key={v.query} onClick={() => props.onText(v.query)}>{v.label}</button>)}
    </div>}
  </section>;
});
