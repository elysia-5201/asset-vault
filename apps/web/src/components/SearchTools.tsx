import { memo, useEffect, useState, type ReactNode } from "react";
import { getSearchAlternatives, getSearchFacets, getSearchSuggestions, describeError, type SearchFacet } from "../api";
import type { ItemQuery, ItemsResponse } from "../types";
import { useDebounced } from "./ui";

export type SearchToolPanel = "facets" | "saved" | null;

const facetLabels: Record<SearchFacet, string> = {
  author: "作者 / 店铺",
  tag: "标签",
  color: "颜色",
  style: "风格",
  size: "文件大小",
  added: "入库时间",
  updated: "更新时间",
  update: "版本状态",
  available: "可用状态",
  format: "文件格式",
  site: "来源",
  status: "状态",
  favorite: "收藏",
  imported: "Unity 导入",
  avatar: "Avatar（按命中统计）",
};
const facetValues: Record<string, string> = {
  favorite: "已收藏", "-favorite": "未收藏", imported: "已导入", "-imported": "未导入",
  update: "有更新", "-update": "无待处理更新", present: "可用", missing: "文件缺失",
  "7d": "过去 7 天", "30d": "过去 30 天", "90d": "过去 90 天",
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
    const input = document.querySelector<HTMLInputElement>('input[aria-label="搜索素材"]');
    input?.focus();
    input?.setSelectionRange(start + offset, end + offset);
  };

  return <section className="search-tools" aria-label="搜索工具">
    {hasParsedTokens && current && <div className="row wrap">
      {current.filters.map((filter) => <span className="chip" key={filter.start + ":" + filter.end}>
        <button type="button" onClick={() => edit(filter.start, filter.end)} title="编辑此筛选条件">{props.text.slice(filter.start + offset, filter.end + offset)}</button>
        <button type="button" onClick={() => replace(filter.start, filter.end)} title="移除此筛选条件" aria-label="移除此筛选条件">×</button></span>)}
      {visibleIntents.map((v) => <button type="button" className="chip search-intent" key={v.start + ":" + v.end + ":" + v.text}
        onClick={() => replace(v.start, v.end)} title="移除此搜索词">{v.label} ×</button>)}
    </div>}
    {panel === "facets" && <div className="search-facets-panel">
      <select className="facet-select" aria-label="探索维度" value={facet} onChange={(e) => { setMessage(""); setFacet(e.target.value as SearchFacet); }}>
        {Object.entries(facetLabels).map(([id, label]) => <option key={id} value={id}>{label}</option>)}
      </select>
      <div className="row wrap" style={{ flex: 1, minWidth: 0 }}>
        {options.map((v) => <button type="button" className="btn tiny" key={v.value} onClick={() => addFacet(v.value)}>{facetValues[v.value] ?? v.value} · {v.count}</button>)}
        {!options.length && !message && <span className="hint">当前维度暂无统计项</span>}
      </div>
    </div>}
    {panel === "saved" && <div className="search-saved">
      <div className="row wrap">
        <button type="button" className="btn tiny" disabled={!props.text.trim()} onClick={toggleSave}>
          {saved.includes(props.text.trim()) ? "取消收藏当前词" : "收藏当前搜索词"}
        </button>
        {props.homeSearchActions}
      </div>
      {!!saved.length && <div className="row wrap"><span className="hint">已收藏</span>{saved.map((q) => <button type="button" className="chip" key={q} onClick={() => props.onText(q)}>{q}</button>)}</div>}
      {!!history.length && <div className="row wrap"><span className="hint">最近</span>{history.map((q) => <button type="button" className="chip" key={q} onClick={() => props.onText(q)}>{q}</button>)}
        <button type="button" className="btn tiny ghost" onClick={() => { setHistory([]); storeList(historyKey, []); }}>清空历史</button></div>}
      {!saved.length && !history.length && <span className="hint">暂无收藏或最近搜索记录</span>}
    </div>}
    {message && <div className="hint" role="status">{message}</div>}
    {showEmptyHelp && <div className="row wrap" aria-label="搜索建议">
      {alternatives && alternatives.index.pending > 0 && <span className="hint">有 {alternatives.index.pending} 条索引尚未完成</span>}
      {alternatives && alternatives.index.contentPending > 0 && <span className="hint">有 {alternatives.index.contentPending} 个包的内容尚未解析完整</span>}
      {alternatives?.relaxations.filter((v) => v.count > 0).map((v) => <button type="button" className="btn tiny" key={v.query}
        onClick={() => props.onText(v.query)}>移除「{v.removed}」后可找到 {v.count} 条</button>)}
      {related.slice(0, 4).map((v) => <button type="button" className="btn tiny" key={v.query} onClick={() => props.onText(v.query)}>{v.label}</button>)}
    </div>}
  </section>;
});
