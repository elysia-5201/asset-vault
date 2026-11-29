import { createHash } from "node:crypto";
import { AppError, type ItemDetail } from "../../../../packages/core/src/contracts";
import { evidenceToJson } from "../../../../packages/core/src/categories/classify";
import { categoryPath } from "../../../../packages/core/src/categories/taxonomy";
import { facetKey, recommendCategoryFacets, splitFacetKey, type CategoryReviewChoice, type CategoryReviewRow } from "../../../../packages/core/src/categories/facets";
import type { Repo } from "../db/repo";
import { collectEvidence, recommendForItem } from "./categories";
import { recordUndo, type UndoChange } from "./undo";

const PAGE_SIZE = 50;
const categoryColumns = [
  "cat_id", "cat_sub_id", "cat_source", "cat_confidence", "cat_reason", "cat_evidence", "cat_assigned_at",
  "cat_suggest_id", "cat_suggest_sub_id", "cat_suggest_confidence", "cat_suggest_reason", "cat_suggest_evidence", "cat_suggest_at",
] as const;
const categoryFields = (row: ItemDetail["item"]) => Object.fromEntries(categoryColumns.map((key) => [key, row[key]]));

function evaluate(repo: Repo, detail: ItemDetail) {
  const input = collectEvidence(repo, detail.id, detail);
  const rec = recommendForItem(repo, detail.id, { input });
  const { item } = detail;
  const defs = repo.categoryDefs();
  const path = (id: string | null) => categoryPath(id, defs).map((d) => d.name).join(" › ") || null;
  const changed = rec.categoryId && rec.level !== "none" && (rec.categoryId !== item.cat_id || rec.subCategoryId !== item.cat_sub_id);
  const tags = recommendCategoryFacets(input, rec).filter((tag) => !detail.tags.includes(facetKey(tag)));
  const alternative = rec.alternative;
  const revision = createHash("sha256").update(JSON.stringify([
    detail.id, categoryFields(item), rec.categoryId, rec.subCategoryId, rec.confidence, rec.level, rec.evidence, tags,
  ])).digest("hex");
  const row: CategoryReviewRow = {
    itemId: detail.id, title: detail.title, current: path(item.cat_sub_id ?? item.cat_id),
    proposed: changed ? path(rec.subCategoryId ?? rec.categoryId) : null,
    alternative: alternative ? path(alternative.subCategoryId ?? alternative.categoryId) : null,
    protected: item.cat_source === "manual" || item.cat_source === "confirmed",
    level: rec.level, reason: rec.reason, tags, revision,
  };
  return { row, rec };
}

export function previewCategoryReview(repo: Repo, offset: number): { total: number; offset: number; pageSize: number; rows: CategoryReviewRow[] } {
  const page = repo.listItems({ limit: PAGE_SIZE, offset, sort: "title" });
  const rows = page.items.flatMap((item) => {
    const detail = repo.getItem(item.id);
    return detail && detail.status !== "trashed" ? [evaluate(repo, detail).row] : [];
  });
  return { total: page.total, offset, pageSize: PAGE_SIZE, rows };
}

export function applyCategoryReview(repo: Repo, raw: unknown): { updated: number; undoId: number | null } {
  if (!Array.isArray(raw) || !raw.length || raw.length > PAGE_SIZE) {
    throw new AppError("INVALID_INPUT", "请选择本页要应用的分类或标签", 400);
  }
  const choices: CategoryReviewChoice[] = raw;
  const seen = new Set<number>();
  for (const choice of choices) {
    if (!choice || !Number.isSafeInteger(choice.itemId) || choice.itemId <= 0 || seen.has(choice.itemId)
      || typeof choice.revision !== "string" || typeof choice.category !== "boolean"
      || !Array.isArray(choice.tags) || choice.tags.some((t) => typeof t !== "string")
      || (!choice.category && !choice.tags.length)) {
      throw new AppError("INVALID_INPUT", "分类预览选项无效", 400);
    }
    seen.add(choice.itemId);
  }
  return repo.connection.transaction(() => {
    const changes: UndoChange[] = [];
    for (const choice of choices) {
      const detail = repo.getItem(choice.itemId);
      if (!detail || detail.status === "trashed") throw new AppError("CONFLICT", "素材已变化，请重新生成预览", 409);
      const { row, rec } = evaluate(repo, detail);
      if (row.revision !== choice.revision) throw new AppError("CONFLICT", "素材或分类建议已变化，请重新生成预览", 409);
      if (choice.category) {
        if (!row.proposed || !rec.categoryId) throw new AppError("INVALID_INPUT", "该素材没有可采纳的分类", 400);
        const after = repo.setItemCategory(choice.itemId, {
          categoryId: rec.categoryId, subCategoryId: rec.subCategoryId, source: "confirmed",
          confidence: rec.confidence, reason: rec.reason, evidence: evidenceToJson(rec),
        });
        changes.push({ table: "items", key: { id: choice.itemId }, columns: [...categoryColumns], before: categoryFields(detail.item), after: categoryFields(after) });
      }
      const keys = [...new Set(choice.tags)];
      if (keys.some((key) => !row.tags.some((tag) => facetKey(tag) === key))) {
        throw new AppError("INVALID_INPUT", "标签与预览不一致", 400);
      }
      if (keys.length) {
        repo.attachTags(choice.itemId, keys, "manual");
        for (const key of keys) {
          const { name, namespace } = splitFacetKey(key)!;
          changes.push({ table: "item_tags", key: { item_id: choice.itemId, tag_id: repo.ensureTag(name, namespace) },
            columns: ["source"], before: null, after: { source: "manual" } });
        }
      }
    }
    const undoId = recordUndo(repo, { kind: "category_batch", label: "应用分类预览（" + choices.length + " 件）", changes });
    return { updated: choices.length, undoId };
  }).immediate();
}
