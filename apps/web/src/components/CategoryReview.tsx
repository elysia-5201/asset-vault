import { useEffect, useState } from "react";
import { facetKey, type CategoryReviewChoice } from "@core/categories/facets";
import { applyCategoryReview, describeError, getCategoryReview } from "../api";
import { Badge, Spinner } from "./ui";

export function CategoryReview({ onChanged, onApplied }: { onChanged: () => void; onApplied: (count: number) => void }) {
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
        <span className="hint">{page ? "全库 " + page.total + " 件 · 本页勾选 " + selected.length + " 件" : "按商品预览分类和标签建议"}</span>
        <span className="spacer" />
        <button className="btn tiny" disabled={applying} onClick={() => load(offset)}>重新生成</button>
        <button className="btn tiny" disabled={applying || !confident.length} onClick={() => setChoices((previous) => {
          const next = { ...previous };
          for (const row of confident) next[row.itemId] = { itemId: row.itemId, revision: row.revision, category: true, tags: previous[row.itemId]?.tags ?? [] };
          return next;
        })}>勾选本页明确分类</button>
        <button className="btn primary" disabled={applying || !selected.length} onClick={() => void apply()}>应用所选</button>
      </div>
      {error && <div className="err" role="alert">{error}</div>}
      {!page && !error && <div role="status"><Spinner /> 正在读取预览…</div>}
      {page?.rows.map((row) => {
        const choice = choices[row.itemId] ?? { itemId: row.itemId, revision: row.revision, category: false, tags: [] };
        const set = (patch: Partial<CategoryReviewChoice>) =>
          setChoices((previous) => ({ ...previous, [row.itemId]: { ...choice, ...patch } }));
        return (
          <section key={row.itemId} className="category-review-item">
            <div className="row wrap"><strong>{row.title}</strong>{row.protected && <Badge tone="violet">已手动分类或确认</Badge>}</div>
            <div className="hint">当前 · {row.current ?? "未分类"}</div>
            {row.proposed ? (
              <label className="category-review-choice">
                <input type="checkbox" checked={choice.category} disabled={applying} onChange={(e) => set({ category: e.target.checked })} />
                <span>采用 {row.proposed}</span>
                {row.level === "suggest" && <Badge tone="warn">待确认</Badge>}
              </label>
            ) : <span className="hint">{row.level === "none" ? "分类证据不足" : "分类建议与当前一致"}</span>}
            {row.alternative && <div className="hint">其他候选 · {row.alternative}</div>}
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
      {page && page.total === 0 && <div className="hint">素材库暂无条目</div>}
      {page && page.total > page.pageSize && <div className="row wrap">
        <button className="btn tiny" disabled={applying || !offset} onClick={() => load(Math.max(0, offset - page.pageSize))}>上一页</button>
        <span className="hint">第 {Math.floor(offset / page.pageSize) + 1} / {Math.ceil(page.total / page.pageSize)} 页</span>
        <button className="btn tiny" disabled={applying || offset + page.pageSize >= page.total} onClick={() => load(offset + page.pageSize)}>下一页</button>
      </div>}
    </div>
  );
}
