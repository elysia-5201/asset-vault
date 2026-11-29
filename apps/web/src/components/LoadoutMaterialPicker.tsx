import { useEffect, useRef, useState } from "react";
import { COMPONENTS, CONTENTS, splitFacetKey } from "@core/categories/facets";
import { addLoadoutItems, describeError, listItems, mediaUrl } from "../api";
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
      setSubmitError(completed ? `已处理 ${completed} 项，剩余 ${selected.length - completed} 项仍保留勾选。${describeError(err)}` : describeError(err));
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
    <section className="loadout-picker" aria-label="挑选素材">
      <div className="row wrap loadout-picker-search">
        <input
          type="search"
          aria-label="搜索搭配素材"
          placeholder="搜索素材"
          value={search}
          onChange={(e) => { setSearch(e.target.value); setPage(0); }}
        />
        <select
          aria-label="素材范围"
          value={scope}
          onChange={(e) => { setScope(e.target.value as MaterialScope); setPage(0); }}
        >
          <option value="all">全部素材</option>
          <option value="compatible">适配当前模型</option>
          <option value="compatible-and-unlinked">适配当前模型及未标注素材</option>
        </select>
        <select aria-label="素材部件" value={component} onChange={(e) => { setComponent(e.target.value); setPage(0); }}>
          <option value="">全部部件</option>
          {COMPONENTS.map(({ id, label }) => <option key={id} value={id}>{label}</option>)}
        </select>
      </div>
      {searchError ? (
        <div className="row wrap">
          <span role="alert">{searchError}</span>
          <button className="btn" onClick={() => setRetry((attempt) => attempt + 1)}>重试</button>
        </div>
      ) : !result || query !== search.trim() ? (
        <div className="hint" role="status"><Spinner /> 正在读取素材…</div>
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
                  <span>{item.title}{inLoadout && <small>已在清单中</small>}
                    {included.length > 0 && <small>含{included.map((tag) => tag?.name).join("、")}</small>}
                  </span>
                </label>
                <button type="button" className="btn tiny" aria-label={`预览 ${item.title}`} onClick={() => setPreview(item)}>预览</button>
              </div>
            );
          })}
        </div>
      ) : (
        <div className="hint">{scope === "all" ? "没有找到素材，试试其他关键词。" : "此范围没有匹配的素材，可以切换到「全部素材」。"}</div>
      )}
      {result && result.total > 0 && (
        <div className="row loadout-picker-pages">
          {page > 0 && <button className="btn" onClick={() => setPage(page - 1)}>上一页</button>}
          <span className="hint">共 {result.total} 件{pageCount > 1 ? ` · 第 ${page + 1} / ${pageCount} 页` : ""}</span>
          {page + 1 < pageCount && <button className="btn" onClick={() => setPage(page + 1)}>下一页</button>}
        </div>
      )}
      {selected.length > 0 && (
        <div className="row wrap">
          {selected.map(([id, title]) => (
            <button key={id} className="btn" disabled={disabled} onClick={() => toggle(id, title)} aria-label={"取消勾选 " + title}>{title} ×</button>
          ))}
        </div>
      )}
      {submitError && <div role="alert" className="loadout-picker-error">{submitError}</div>}
      <div className="row wrap">
        <span className="hint" role="status">已选 {selected.length} 件</span>
        <span className="spacer" />
        {selected.length > 0 && <button className="btn" disabled={disabled} onClick={() => setPicked(new Map())}>清空勾选</button>}
        <button className="btn primary" disabled={disabled || !selected.length} onClick={() => void add()}>
          {selected.length ? `加入清单（${selected.length}）` : "加入清单"}
        </button>
      </div>
      {preview && <LoadoutMaterialPreview key={preview.id} item={preview} inLoadout={existingIds.has(preview.id)}
        selected={picked.has(preview.id)} disabled={disabled} onToggle={() => toggle(preview.id, preview.title)}
        onClose={() => setPreview(null)} />}
    </section>
  );
}
