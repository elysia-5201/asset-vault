import { useEffect, useRef, useState, type ReactNode } from "react";
import type { AvatarMatch, CategoryNode, ContainerKind, ItemStatus, SourceSite } from "@core/contracts";
import { COMPONENTS, COMPOSITIONS } from "@core/categories/facets";
import type { CategoryCounts, SearchExpandedTerm } from "../types";
import { CategoryBars } from "./CategoryBars";
import { CONTAINERS, CONTAINER_LABEL, SITES, SITE_LABEL, STATUSES, STATUS_LABEL, useDebounced } from "./ui";
import { getSearchSuggestions } from "../api";
import { useI18n } from "../i18n";
import { useCoreT } from "../i18n/modules/categories_core";
import {
  activeConditions, activeFilterCount, clearFilters, hasAnyCondition, removeCondition,
  type CategoryLike, type FilterState,
} from "../ui-state";

export { EMPTY_FILTERS } from "../ui-state";
export type { FilterState } from "../ui-state";

export function SearchExpandedHint(props: { expanded?: SearchExpandedTerm[]; query: string }) {
  const { t } = useI18n();
  const list = props.expanded ?? [];
  if (!list.length || !props.query.trim()) return null;
  const shortText = list.map((item) => {
    const shown = item.synonyms.slice(0, 4);
    const more = item.synonyms.length > 4 ? " …" : "";
    return `${item.term} → ${shown.join(" / ")}${more}`;
  }).join("; ");
  const fullTitle = list.map((item) => `${item.term} → ${item.synonyms.join(" / ")}`).join("\n");
  return (
    <div className="search-expanded-hint" title={fullTitle} role="status" aria-live="polite">
      <span className="search-expanded-label">{t("search.crossLangLabel")}</span>
      {shortText}
    </div>
  );
}

export function SearchBar(props: {
  text: string;
  onText: (s: string) => void;
  filters: FilterState;
  onFilters: (f: FilterState) => void;
  atAvatars: string[];
  unresolved: string[];
  onRemoveAt: (name: string) => void;
  loading: boolean;
  total: number;
  categories?: CategoryNode[];
  catCounts?: CategoryCounts | null;
  countsScope?: "filtered" | "global";
  catErr?: string;
  /** 当前参与筛选的头像数量（用于「清空全部」入口的显示） */
  avatarCount: number;
  /** 清空全部：搜索词 + 头像选择 + 全部筛选条件 */
  onClearAll: () => void;
  homeSearchActions?: ReactNode;
  searchSuggestions?: boolean;
  expanded?: SearchExpandedTerm[];
}) {
  const { t, tc } = useI18n();
  const tc2 = useCoreT();
  const f = props.filters;
  const [advOpen, setAdvOpen] = useState(false);
  const search = useRef<HTMLInputElement>(null);
  const [focused, setFocused] = useState(false);
  const [suggestions, setSuggestions] = useState<{ query: string; label: string }[]>([]);
  const [activeSuggestion, setActiveSuggestion] = useState(-1);
  const suggestionTerm = useDebounced(props.text, 180);
  useEffect(() => {
    const focus = (event: KeyboardEvent) => {
      if ((event.ctrlKey || event.metaKey) && event.key.toLowerCase() === "k" && !document.querySelector('[role="dialog"]:not([hidden])')) {
        event.preventDefault();
        search.current?.focus();
        search.current?.select();
      }
    };
    window.addEventListener("keydown", focus);
    return () => window.removeEventListener("keydown", focus);
  }, []);
  useEffect(() => {
    setSuggestions([]);
    setActiveSuggestion(-1);
    if (!props.searchSuggestions || !focused || !suggestionTerm.trim()) return;
    const request = new AbortController();
    getSearchSuggestions(suggestionTerm, request.signal).then((r) => {
      if (!request.signal.aborted) setSuggestions(r.suggestions);
    }).catch(() => {});
    return () => request.abort();
  }, [focused, suggestionTerm, props.searchSuggestions]);
  const visibleSuggestions = focused && suggestionTerm === props.text ? suggestions : [];
  const selectSuggestion = (query: string) => { props.onText(query); setSuggestions([]); setActiveSuggestion(-1); };
  const set = (patch: Partial<FilterState>) => props.onFilters({ ...f, ...patch });

  const cats = (props.categories ?? []) as CategoryLike[];
  const active = activeConditions(f, cats);
  const localizeCond = (c: { key: string; label: string }): string => {
    switch (c.key) {
      case "site": return `${t("search.advSite")}: ${f.site === "local" ? t("card.sourceLocal") : f.site === "other" ? t("search.siteOther") : f.site ? SITE_LABEL[f.site] : ""}`;
      case "status": return `${t("search.statusLabel")}: ${f.status === "active" ? t("search.statusActive") : f.status === "inbox" ? t("search.statusInbox") : f.status === "trashed" ? t("search.statusTrashed") : f.status === "archived" ? t("search.statusArchived") : f.status}`;
      case "container": return `${t("search.advContainer")}: ${f.container === "dir" ? t("search.containerDir") : f.container === "file" ? t("search.containerFile") : f.container}`;
      case "imported": return `${t("search.advImported")}: ${f.imported === "yes" ? t("search.valImported") : t("search.valNotImported")}`;
      case "pendingCategory": return t("search.advPending");
      case "favoriteOnly": return t("search.onlyFavorites");
      case "composition": return `${t("search.advComposition")}: ${f.composition === "合集" ? t("card.bundle") : f.composition === "套装" ? t("card.set") : (f.composition ?? "")}`;
      case "category": {
        const top = cats.find((x) => x.id === f.catTop);
        const sub = f.catSub ? (top?.children ?? []).find((x) => x.id === f.catSub) : undefined;
        const topName = f.catTop === "__uncategorized__" ? t("category.uncategorized") : tc(f.catTop, top?.name ?? f.catTop);
        const subName = f.catSub ? tc(f.catSub, sub?.name ?? f.catSub) : "";
        return `${t("category.label")}: ${topName}${subName ? " / " + subName : ""}`;
      }
      default: return c.label;
    }
  };
  const advCount = activeFilterCount(f);
  const anyCondition = hasAnyCondition(f, props.text, props.avatarCount);

  return (
    <div className="toolbar">
      <div className="sb-row-main">
        <div className="search-wrap">
          <span className="ico" aria-hidden="true">
            <svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round">
              <circle cx="11" cy="11" r="7" />
              <path d="m20 20-3.5-3.5" />
            </svg>
          </span>
          <input
            ref={search}
            type="search"
            placeholder={t("search.placeholder")}
            aria-label={t("search.placeholder")}
            aria-keyshortcuts="Control+k Meta+k"
            aria-controls={visibleSuggestions.length ? "asset-search-suggestions" : undefined}
            aria-activedescendant={activeSuggestion >= 0 && visibleSuggestions[activeSuggestion] ? "asset-search-option-" + activeSuggestion : undefined}
            value={props.text}
            onChange={(e) => props.onText(e.target.value)}
            onFocus={() => setFocused(true)}
            onBlur={() => setFocused(false)}
            onKeyDown={(e) => {
              if (e.nativeEvent.isComposing || !visibleSuggestions.length) return;
              if (e.key === "ArrowDown" || e.key === "ArrowUp") {
                e.preventDefault();
                const length = visibleSuggestions.length;
                setActiveSuggestion((i) => (i < 0 ? (e.key === "ArrowDown" ? 0 : length - 1)
                  : (i + (e.key === "ArrowDown" ? 1 : length - 1)) % length));
              } else if (e.key === "Enter" && visibleSuggestions[activeSuggestion]) {
                e.preventDefault();
                selectSuggestion(visibleSuggestions[activeSuggestion]!.query);
              } else if (e.key === "Escape") { e.preventDefault(); setSuggestions([]); setActiveSuggestion(-1); }
            }}
          />
          {!props.text && <kbd className="search-kbd" aria-hidden="true">Ctrl K</kbd>}
          {!!visibleSuggestions.length && <div className="search-suggestions" id="asset-search-suggestions" role="listbox" aria-label={tc2("search.suggestionsAria")}>
            {visibleSuggestions.map((option, index) => <button id={"asset-search-option-" + index} type="button" role="option"
              aria-selected={index === activeSuggestion} key={option.query} onMouseDown={(e) => e.preventDefault()}
              onClick={() => selectSuggestion(option.query)}>{option.label}</button>)}
          </div>}
        </div>
        <label className="sb-sort" title={t("search.sortLabel")}>
          <span className="hint">{t("search.sortLabel")}</span>
          <select aria-label={t("search.sortLabel")} value={f.sort} onChange={(e) => set({ sort: e.target.value as FilterState["sort"] })}>
            <option value="relevance">{t("search.sortRelevance")}</option>
            <option value="updated">{t("search.sortUpdated")}</option>
            <option value="title">{t("search.sortTitle")}</option>
            <option value="size">{t("search.sortSize")}</option>
          </select>
        </label>
        <button
          type="button"
          className={"btn tiny sb-adv" + (advCount > 0 || advOpen ? " on" : "")}
          aria-expanded={advOpen}
          aria-controls="sb-advanced"
          title={t("search.filterBtn")}
          onClick={() => setAdvOpen((v) => !v)}
        >
          <svg width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
            <line x1="4" y1="6" x2="20" y2="6" /><line x1="7" y1="12" x2="17" y2="12" /><line x1="10" y1="18" x2="14" y2="18" />
          </svg>
          {t("search.filterBtn")}{advCount > 0 ? " (" + advCount + ")" : ""}
        </button>
      </div>

      <SearchExpandedHint expanded={props.expanded} query={props.text} />

      {(props.atAvatars.length > 0 || props.unresolved.length > 0) && (
        <div className="chips">
          {props.atAvatars.map((n) => (
            <span className="chip" key={"at-" + n}>@{n}<button onClick={() => props.onRemoveAt(n)} title={tc2("search.removeAt", { name: n })} aria-label={tc2("search.removeAt", { name: n })}>×</button></span>
          ))}
          {props.unresolved.map((n) => (
            <span className="chip" key={"un-" + n} style={{ borderColor: "rgba(232,98,79,.5)", background: "rgba(232,98,79,.12)", color: "var(--bad)" }} title={tc2("search.unresolvedAvatarTitle")}>
              {tc2("search.unresolvedAvatar", { name: n })}
            </span>
          ))}
        </div>
      )}

      <CategoryBars
        categories={props.categories ?? []}
        counts={props.catCounts ?? null}
        countsScope={props.countsScope ?? "global"}
        catErr={props.catErr}
        top={f.catTop}
        sub={f.catSub}
        loading={props.loading}
        onPick={(top, sub) => set({ catTop: top, catSub: sub })}
        limit={8}
      />

      {(active.length > 0 || anyCondition) && (
        <div className="sb-cond-row">
          <div className="sb-cond-chips" aria-live="polite">
            {active.map((c) => {
              const condText = localizeCond(c);
              return (
              <span className="cond-chip" key={c.key}>
                <span>{condText}</span>
                <button
                  type="button"
                  onClick={() => props.onFilters(removeCondition(f, c.key))}
                  title={condText}
                  aria-label={condText}
                >×</button>
              </span>
              );
            })}
          </div>
          <span className="spacer" />
          {active.length > 0 && (
            <button
              type="button"
              className="btn tiny"
              title={tc2("search.clearFiltersOnlyTitle")}
              onClick={() => props.onFilters(clearFilters(f))}
            >{t("search.clearFilters")}</button>
          )}
          {anyCondition && (
            <button
              type="button"
              className="btn tiny danger"
              title={t("search.clearAll")}
              onClick={props.onClearAll}
            >{t("search.clearAll")}</button>
          )}
        </div>
      )}

      {advOpen && (
        <div className="filters" id="sb-advanced">
          <label>{t("search.advComposition")}
            <select value={f.composition ?? ""} onChange={(e) => set({ composition: e.target.value || undefined })}>
              <option value="">{t("common.all")}</option>
              {COMPOSITIONS.map((name) => <option key={name} value={name}>{name === "合集" ? t("card.bundle") : name === "套装" ? t("card.set") : name}</option>)}
            </select>
          </label>
          <label>{t("search.advComponent")}
            <select value={f.component ?? ""} onChange={(e) => set({ component: e.target.value || undefined })}>
              <option value="">{t("common.all")}</option>
              {COMPONENTS.map(({ id, label }) => <option key={id} value={id}>{label}</option>)}
            </select>
          </label>
          <label>{t("search.advSite")}
            <select value={f.site} onChange={(e) => set({ site: e.target.value as SourceSite | "" })}>
              <option value="">{t("common.all")}</option>
              {SITES.map((s) => (
                <option key={s} value={s}>
                  {s === "local" ? t("card.sourceLocal") : s === "other" ? t("search.siteOther") : SITE_LABEL[s]}
                </option>
              ))}
            </select>
          </label>
          <label>{t("search.statusLabel")}
            <select value={f.status} onChange={(e) => set({ status: e.target.value as ItemStatus | "" })}>
              <option value="">{t("search.statusAll")}</option>
              {STATUSES.map((s) => (
                <option key={s} value={s}>
                  {s === "active" ? t("search.statusActive") : s === "inbox" ? t("search.statusInbox") : s === "trashed" ? t("search.statusTrashed") : s === "archived" ? t("search.statusArchived") : STATUS_LABEL[s]}
                </option>
              ))}
            </select>
          </label>
          <label>{t("search.advContainer")}
            <select value={f.container} onChange={(e) => set({ container: e.target.value as ContainerKind | "" })}>
              <option value="">{t("common.all")}</option>
              {CONTAINERS.map((s) => (
                <option key={s} value={s}>
                  {s === "dir" ? t("search.containerDir") : s === "file" ? t("search.containerFile") : CONTAINER_LABEL[s]}
                </option>
              ))}
            </select>
          </label>
          <label>{t("search.advImported")}
            <select value={f.imported} onChange={(e) => set({ imported: e.target.value as FilterState["imported"] })}>
              <option value="any">{t("common.all")}</option>
              <option value="yes">{t("search.valImported")}</option>
              <option value="no">{t("search.valNotImported")}</option>
            </select>
          </label>
          <div className="filter-field">
            <span>{t("search.advFavorite")}</span>
            <label className="chk">
              <input type="checkbox" checked={f.favoriteOnly} onChange={(e) => set({ favoriteOnly: e.target.checked })} />
              {t("search.onlyFavorites")}
            </label>
          </div>
          <div className="filter-field">
            <span>{t("search.advPending")}</span>
            <label className="chk" title={t("search.onlyPending")}>
              <input type="checkbox" checked={f.pendingCategory} onChange={(e) => set({ pendingCategory: e.target.checked })} />
              {t("search.onlyPending")}
            </label>
          </div>
        </div>
      )}

      <div className="sb-count-row">
        <span className="hint">
          {props.loading ? <><span className="spin" /> {t("common.loading")}</> : <>{t("search.resultSummary", { total: props.total })}</>}
        </span>
        <span className="spacer" />
        {props.homeSearchActions}
      </div>
    </div>
  );
}
