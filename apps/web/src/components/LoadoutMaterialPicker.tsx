import { useEffect, useRef, useState } from "react";
import { COMPONENTS, CONTENTS, splitFacetKey } from "@core/categories/facets";
import { addLoadoutItems, describeError, listItems, mediaUrl } from "../api";
import { useToolsT } from "../i18n/modules/tools";
import type { ItemCardWeb, ItemsResponse, LoadoutItem } from "../types";
import { LoadoutMaterialPreview } from "./LoadoutMaterialPreview";
import { Spinner, useDebounced } from "./ui";

const PAGE_SIZE = 24;
const ADD_BATCH_SIZE = 200;
type MaterialScope = "all" | "compatible" | "compatible-and-unlinked";

export function LoadoutMaterialPicker(props: {
  avatarId: number;
  loadoutId: number;
  existingItems: LoadoutItem[];
  disabled: boolean;
  onSaving: (saving: boolean) => void;
  onAdded: (count: number, existing: number) => void;
}) {
  const tt = useToolsT();
  const { avatarId, loadoutId, existingItems, disabled, onSaving, onAdded } = props;
  const [search, setSearch] = useState("");
  const query = useDebounced(search.trim(), 250);
  const [scope, setScope] = useState<MaterialScope>("all");
  const [component, setComponent] = useState("");
  const [page, setPage] = useState(0);
  const [result, setResult] = useState<ItemsResponse | null>(null);
  const [searchError, setSearchError] = useState("");
  const [submitError, setSubmitError] = useState("");
  const [retry, setRetry] = useState(0);
  const [picked, setPicked] = useState<Map<number, string>>(() => new Map());
  const [preview, setPreview] = useState<ItemCardWeb | null>(null);
  const saving = useRef(false);

  useEffect(() => {
    setResult(null);
    setSearchError("");
    if (query !== search.trim()) return;
    let active = true;
    listItems({
      avatar: scope === "all" ? undefined : [avatarId],
      includeUniversal: scope === "compatible-and-unlinked",
      q: query || undefined,
      component: component || undefined,
      limit: PAGE_SIZE,
      offset: page * PAGE_SIZE,
    }).then((response) => {
      if (active) setResult(response);
    }).catch((err) => {
      if (active) setSearchError(describeError(err));
    });
    return () => { active = false; };
  }, [avatarId, scope, page, query, search, retry, component]);

  const existingIds = new Set(existingItems.map((item) => item.itemId));
  const selected = Array.from(picked).filter(([id]) => !existingIds.has(id));
  const pageCount = Math.max(1, Math.ceil((result?.total ?? 0) / PAGE_SIZE));

  const toggle = (id: number, title: string) => {
    setPicked((current) => {
      const next = new Map(current);
      if (!next.delete(id)) next.set(id, title);
      return next;
    });
  };

  const add = async () => {
    if (disabled || saving.current || !selected.length) return;
    saving.current = true;
    onSaving(true);
    setSubmitError("");
    let added = 0;
    let existing = 0;
    let completed = 0;
    try {
      for (let offset = 0; offset < selected.length; offset += ADD_BATCH_SIZE) {
        const batch = selected.slice(offset, offset + ADD_BATCH_SIZE);
        const result = await addLoadoutItems(loadoutId, { itemIds: batch.map(([id]) => id) });
        added += result.added + result.revived;
        existing += result.existing;
        completed += batch.length;
      }
    } catch (err) {
      setSubmitError(completed ? tt("picker.partialError", { done: completed, remaining: selected.length - completed, err: describeError(err) }) : describeError(err));
    } finally {
      if (completed) {
        const done = new Set(selected.slice(0, completed).map(([id]) => id));
        setPicked((current) => new Map([...current].filter(([id]) => !done.has(id))));
        onAdded(added, existing);
      }
      saving.current = false;
      onSaving(false);
    }
  };

  return (
    <section className="loadout-picker" aria-label={tt("picker.aria")}>
      <div className="row wrap loadout-picker-search">
        <input
          type="search"
          aria-label={tt("picker.searchAria")}
          placeholder={tt("picker.searchPlaceholder")}
          value={search}
          onChange={(e) => { setSearch(e.target.value); setPage(0); }}
        />
        <select
          aria-label={tt("picker.scopeAria")}
          value={scope}
          onChange={(e) => { setScope(e.target.value as MaterialScope); setPage(0); }}
        >
          <option value="all">{tt("picker.scopeAll")}</option>
          <option value="compatible">{tt("picker.scopeCompatible")}</option>
          <option value="compatible-and-unlinked">{tt("picker.scopeCompatibleAndUnlinked")}</option>
        </select>
        <select aria-label={tt("picker.componentAria")} value={component} onChange={(e) => { setComponent(e.target.value); setPage(0); }}>
          <option value="">{tt("picker.allComponents")}</option>
          {COMPONENTS.map(({ id, label }) => <option key={id} value={id}>{label}</option>)}
        </select>
      </div>
      {searchError ? (
        <div className="row wrap">
          <span role="alert">{searchError}</span>
          <button className="btn" onClick={() => setRetry((attempt) => attempt + 1)}>{tt("common.retry")}</button>
        </div>
      ) : !result || query !== search.trim() ? (
        <div className="hint" role="status"><Spinner /> {tt("picker.loading")}</div>
      ) : result.items.length ? (
        <div className="loadout-materials">
          {result.items.map((item) => {
            const inLoadout = existingIds.has(item.id);
            const cover = item.coverImageId ? mediaUrl(item.coverImageId, 96) : item.coverUrl;
            const included = item.tags.map(splitFacetKey).filter((tag) => tag?.namespace === CONTENTS);
            return (
              <div key={item.id} className="loadout-material">
                <label className="loadout-material-choice">
                  <input
                    type="checkbox"
                    checked={inLoadout || picked.has(item.id)}
                    disabled={disabled || inLoadout}
                    onChange={() => toggle(item.id, item.title)}
                  />
                  {cover && <img src={cover} alt="" loading="lazy" />}
                  <span>{item.title}{inLoadout && <small>{tt("picker.inLoadout")}</small>}
                    {included.length > 0 && <small>{tt("picker.includesPrefix")}{included.map((tag) => tag?.name).join(tt("picker.includesSep"))}</small>}
                  </span>
                </label>
                <button type="button" className="btn tiny" aria-label={tt("picker.previewAria", { title: item.title })} onClick={() => setPreview(item)}>{tt("picker.preview")}</button>
              </div>
            );
          })}
        </div>
      ) : (
        <div className="hint">{scope === "all" ? tt("picker.emptyAll") : tt("picker.emptyScope")}</div>
      )}
      {result && result.total > 0 && (
        <div className="row loadout-picker-pages">
          {page > 0 && <button className="btn" onClick={() => setPage(page - 1)}>{tt("common.prevPage")}</button>}
          <span className="hint">{tt("picker.total", { total: result.total })}{pageCount > 1 ? tt("picker.pageInfo", { page: page + 1, pages: pageCount }) : ""}</span>
          {page + 1 < pageCount && <button className="btn" onClick={() => setPage(page + 1)}>{tt("common.nextPage")}</button>}
        </div>
      )}
      {selected.length > 0 && (
        <div className="row wrap">
          {selected.map(([id, title]) => (
            <button key={id} className="btn" disabled={disabled} onClick={() => toggle(id, title)} aria-label={tt("picker.deselectAria", { title })}>{title} ×</button>
          ))}
        </div>
      )}
      {submitError && <div role="alert" className="loadout-picker-error">{submitError}</div>}
      <div className="row wrap">
        <span className="hint" role="status">{tt("picker.selectedCount", { count: selected.length })}</span>
        <span className="spacer" />
        {selected.length > 0 && <button className="btn" disabled={disabled} onClick={() => setPicked(new Map())}>{tt("picker.clear")}</button>}
        <button className="btn primary" disabled={disabled || !selected.length} onClick={() => void add()}>
          {selected.length ? tt("picker.addCount", { count: selected.length }) : tt("picker.add")}
        </button>
      </div>
      {preview && <LoadoutMaterialPreview key={preview.id} item={preview} inLoadout={existingIds.has(preview.id)}
        selected={picked.has(preview.id)} disabled={disabled} onToggle={() => toggle(preview.id, preview.title)}
        onClose={() => setPreview(null)} />}
    </section>
  );
}
