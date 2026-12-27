import { useEffect, useState } from "react";
import { facetKey, type CategoryReviewChoice } from "@core/categories/facets";
import { applyCategoryReview, describeError, getCategoryReview } from "../api";
import { Badge, Spinner } from "./ui";
import { useCoreT } from "../i18n/modules/categories_core";

export function CategoryReview({ onChanged, onApplied }: { onChanged: () => void; onApplied: (count: number) => void }) {
  const tc2 = useCoreT();
  const [offset, setOffset] = useState(0);
  const [generation, setGeneration] = useState(0);
  const [page, setPage] = useState<Awaited<ReturnType<typeof getCategoryReview>> | null>(null);
  const [choices, setChoices] = useState<Record<number, CategoryReviewChoice>>({});
  const [error, setError] = useState("");
  const [applying, setApplying] = useState(false);
  const selected = Object.values(choices).filter((row) => row.category || row.tags.length);
  const confident = page?.rows.filter((row) => row.proposed && row.level === "auto" && !row.protected) ?? [];

  useEffect(() => {
    const controller = new AbortController();
    getCategoryReview(offset, controller.signal).then((result) => {
      if (!controller.signal.aborted) setPage(result);
    }).catch((err) => {
      if (!controller.signal.aborted) setError(describeError(err));
    });
    return () => controller.abort();
  }, [offset, generation]);

  const load = (next: number) => {
    setPage(null); setError(""); setChoices({});
    if (next === offset) setGeneration((n) => n + 1);
    else setOffset(next);
  };
  const apply = async () => {
    setApplying(true);
    setError("");
    try {
      const { updated } = await applyCategoryReview(selected);
      onApplied(updated);
      onChanged();
      load(offset);
    } catch (err) {
      setError(describeError(err));
    } finally {
      setApplying(false);
    }
  };

  return (
    <div className="category-review">
      <div className="row wrap category-review-toolbar">
        <span className="hint">{page ? tc2("review.summary", { total: page.total, selected: selected.length }) : tc2("review.idleHint")}</span>
        <span className="spacer" />
        <button className="btn tiny" disabled={applying} onClick={() => load(offset)}>{tc2("review.regenerate")}</button>
        <button className="btn tiny" disabled={applying || !confident.length} onClick={() => setChoices((previous) => {
          const next = { ...previous };
          for (const row of confident) next[row.itemId] = { itemId: row.itemId, revision: row.revision, category: true, tags: previous[row.itemId]?.tags ?? [] };
          return next;
        })}>{tc2("review.selectConfident")}</button>
        <button className="btn primary" disabled={applying || !selected.length} onClick={() => void apply()}>{tc2("review.applySelected")}</button>
      </div>
      {error && <div className="err" role="alert">{error}</div>}
      {!page && !error && <div role="status"><Spinner /> {tc2("review.loadingPreview")}</div>}
      {page?.rows.map((row) => {
        const choice = choices[row.itemId] ?? { itemId: row.itemId, revision: row.revision, category: false, tags: [] };
        const set = (patch: Partial<CategoryReviewChoice>) =>
          setChoices((previous) => ({ ...previous, [row.itemId]: { ...choice, ...patch } }));
        return (
          <section key={row.itemId} className="category-review-item">
            <div className="row wrap"><strong>{row.title}</strong>{row.protected && <Badge tone="violet">{tc2("review.protectedBadge")}</Badge>}</div>
            <div className="hint">{tc2("review.current", { value: row.current ?? tc2("review.uncategorized") })}</div>
            {row.proposed ? (
              <label className="category-review-choice">
                <input type="checkbox" checked={choice.category} disabled={applying} onChange={(e) => set({ category: e.target.checked })} />
                <span>{tc2("review.adopt", { value: row.proposed })}</span>
                {row.level === "suggest" && <Badge tone="warn">{tc2("review.pendingConfirm")}</Badge>}
              </label>
            ) : <span className="hint">{row.level === "none" ? tc2("review.insufficientEvidence") : tc2("review.matchesCurrent")}</span>}
            {row.alternative && <div className="hint">{tc2("review.alternative", { value: row.alternative })}</div>}
            <div className="hint">{row.reason}</div>
            {row.tags.length > 0 && (
              <div className="row wrap category-review-tags">
                {row.tags.map((tag) => {
                  const key = facetKey(tag);
                  return <label key={key} className="category-review-choice" title={tag.reason}>
                    <input type="checkbox" checked={choice.tags.includes(key)} disabled={applying}
                      onChange={(e) => set({ tags: e.target.checked ? [...choice.tags, key] : choice.tags.filter((name) => name !== key) })} />
                    {tag.namespace} · {tag.name}
                  </label>;
                })}
              </div>
            )}
          </section>
        );
      })}
      {page && page.total === 0 && <div className="hint">{tc2("review.emptyLibrary")}</div>}
      {page && page.total > page.pageSize && <div className="row wrap">
        <button className="btn tiny" disabled={applying || !offset} onClick={() => load(Math.max(0, offset - page.pageSize))}>{tc2("review.prevPage")}</button>
        <span className="hint">{tc2("review.pageOf", { page: Math.floor(offset / page.pageSize) + 1, total: Math.ceil(page.total / page.pageSize) })}</span>
        <button className="btn tiny" disabled={applying || offset + page.pageSize >= page.total} onClick={() => load(offset + page.pageSize)}>{tc2("review.nextPage")}</button>
      </div>}
    </div>
  );
}
