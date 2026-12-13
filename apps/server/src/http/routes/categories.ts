import type { FastifyInstance, FastifyReply } from "fastify";
import { evidenceToJson } from "../../../../../packages/core/src/categories/classify";
import type { ItemQuery, Repo } from "../../db/repo";
import { getCategoryConfig, recommendForItem, reclassifyCategories, setCategoryConfig } from "../../services/categories";
import { applyCategoryReview, previewCategoryReview } from "../../services/category-review";
import type { SearchReader } from "../../services/search-reader";
import { recordUndo, type UndoChange } from "../../services/undo";
import { toInt } from "../../util";
import { fail } from "../routes";

export interface CategoryRouteDeps {
  repo: Repo;
  log: (m: string) => void;
  readSearch: (task: Parameters<SearchReader["read"]>[0], reply: FastifyReply) => Promise<unknown>;
  parseItemQuery: (q: any) => ItemQuery;
  isTrue: (v: unknown) => boolean;
}

export function registerCategoryRoutes(app: FastifyInstance, deps: CategoryRouteDeps): void {
  const { repo, readSearch, parseItemQuery, isTrue } = deps;

  // ---------- 物品分类（v3；契约 docs/categories-v3.md §4/§5/§6）----------
  /** 分类树（含 itemCount）+ 统计 + 阈值配置。 */
  app.get("/api/categories", async (_req, reply) => {
    try {
      return { categories: repo.listCategories(), stats: repo.categoryStats(), config: getCategoryConfig(repo) };
    } catch (e) { return fail(reply, e); }
  });

  // ⚠️ 路由顺序：静态段 /api/categories/counts 必须注册在 /api/categories/:id* 之前，
  // 否则 "counts" 会被当成 :id。
  app.get("/api/categories/counts", async (req, reply) => {
    try { return await readSearch({ kind: "counts", query: parseItemQuery(req.query) }, reply); }
    catch (e) { return fail(reply, e); }
  });

  app.post("/api/categories", async (req, reply) => {
    try {
      const b = (req.body ?? {}) as any;
      const name = String(b?.name ?? "").trim();
      if (!name) return reply.status(400).send({ error: { code: "INVALID_INPUT", message: "name 必填" } });
      const category = repo.createCategory({
        id: b?.id === undefined || b.id === null ? undefined : String(b.id).trim(),
        name, parentId: b?.parentId === undefined || b.parentId === null ? null : String(b.parentId),
        sort: b?.sort === undefined ? undefined : toInt(b.sort, 0),
      });
      return reply.status(201).send({ category });
    } catch (e) { return fail(reply, e); }
  });

  app.patch("/api/categories/:id", async (req, reply) => {
    try {
      const id = String((req.params as any).id ?? "");
      const b = (req.body ?? {}) as any;
      const patch: { name?: string; parentId?: string | null; sort?: number; enabled?: boolean } = {};
      if (b?.name !== undefined) patch.name = String(b.name);
      if (b?.parentId !== undefined) patch.parentId = b.parentId === null ? null : String(b.parentId);
      if (b?.sort !== undefined) patch.sort = toInt(b.sort, 0);
      if (b?.enabled !== undefined) patch.enabled = isTrue(b.enabled);
      // v3 §2-3：系统分类（builtin）不可删除、不可停用。
      if (patch.enabled === false) {
        const cur = repo.categoryDefs().find((d) => d.id === id);
        if (!cur) return reply.status(404).send({ error: { code: "NOT_FOUND", message: "分类不存在: " + id } });
        if (cur.builtin) return reply.status(409).send({ error: { code: "CONFLICT", message: "系统分类不能停用: " + id } });
      }
      return { category: repo.updateCategory(id, patch) };
    } catch (e) { return fail(reply, e); }
  });

  /** 删除/合并前的影响面：{items, direct, subs, suggestions, children}（UI 二次确认要显示的数字）。 */
  app.get("/api/categories/:id/impact", async (req, reply) => {
    try { return repo.categoryImpact(String((req.params as any).id ?? "")); } catch (e) { return fail(reply, e); }
  });

  /** 子分类换父（ID 不变，契约 §6.2）→ { category }。 */
  app.post("/api/categories/:id/move", async (req, reply) => {
    try {
      const id = String((req.params as any).id ?? "");
      const b = (req.body ?? {}) as any;
      const parentId = b?.parentId === undefined || b?.parentId === null ? "" : String(b.parentId).trim();
      if (!parentId) return reply.status(400).send({ error: { code: "INVALID_INPUT", message: "parentId 必填（目标一级分类）" } });
      return { category: repo.moveCategory(id, parentId) };
    } catch (e) { return fail(reply, e); }
  });

  /** 合并分类：素材与建议先迁到 intoId 再删源（事务，绝不删素材）→ { moved, deleted }。系统分类不能作为源（409）。 */
  app.post("/api/categories/:id/merge", async (req, reply) => {
    try {
      const id = String((req.params as any).id ?? "");
      const b = (req.body ?? {}) as any;
      const intoId = b?.intoId === undefined || b?.intoId === null ? "" : String(b.intoId).trim();
      if (!intoId) return reply.status(400).send({ error: { code: "INVALID_INPUT", message: "intoId 必填（合并目标）" } });
      const r = repo.mergeCategories(id, intoId);
      return { moved: r.moved, deleted: r.deleted, movedSuggestions: r.movedSuggestions };
    } catch (e) { return fail(reply, e); }
  });

  /** 删除分类：素材先转移到 transferTo（分类 ID / none / 缺省 = 未分类）再删行，事务内完成，绝不删素材。 */
  app.delete("/api/categories/:id", async (req, reply) => {
    try {
      const id = String((req.params as any).id ?? "");
      const raw = (req.query as any)?.transferTo;
      const transferTo = raw === undefined || raw === null || String(raw).trim() === "" || String(raw).trim().toLowerCase() === "none"
        ? null : String(raw).trim();
      const r = repo.deleteCategory(id, { transferTo });
      return { moved: r.moved, movedSubs: r.movedSubs, deleted: r.deleted, movedSuggestions: r.movedSuggestions };
    } catch (e) { return fail(reply, e); }
  });

  app.get("/api/categories/review", async (req, reply) => {
    try {
      const offset = Math.max(0, toInt((req.query as { offset?: unknown }).offset, 0));
      return previewCategoryReview(repo, offset);
    } catch (e) { return fail(reply, e); }
  });
  app.post("/api/categories/review", async (req, reply) => {
    try { return applyCategoryReview(repo, (req.body as { choices?: unknown } | undefined)?.choices); }
    catch (e) { return fail(reply, e); }
  });

  app.put("/api/categories/config", async (req, reply) => {
    try {
      const b = (req.body ?? {}) as any;
      return setCategoryConfig(repo, { autoThreshold: b?.autoThreshold, suggestThreshold: b?.suggestThreshold });
    } catch (e) { return fail(reply, e); }
  });

  /** 批量重跑分类。默认不改归属（apply=false 只写建议）；apply=true 仍保护 manual/confirmed。 */
  app.post("/api/categories/reclassify", async (req, reply) => {
    try {
      const b = (req.body ?? {}) as any;
      const itemIds = Array.isArray(b?.itemIds) ? b.itemIds.map((n: any) => toInt(n, 0)).filter((n: number) => n > 0) : undefined;
      return reclassifyCategories(repo, {
        itemIds,
        onlyUncategorized: isTrue(b?.onlyUncategorized),
        apply: isTrue(b?.apply),
        all: isTrue(b?.all),
        limit: b?.limit === undefined ? undefined : toInt(b.limit, 0),
        log: deps.log,
      });
    } catch (e) { return fail(reply, e); }
  });

  // 注意：静态段必须先于 /api/items/:id/... 注册。
  /** 批量分类：set（设为某分类/清空）/ clear_sub（只移除子分类）/ resuggest（重算建议）。 */
  app.post("/api/items/category/batch", async (req, reply) => {
    try {
      const b = (req.body ?? {}) as any;
      const mode = b?.mode === undefined || b.mode === null ? "set" : String(b.mode);
      if (mode !== "set" && mode !== "clear_sub" && mode !== "resuggest") {
        return reply.status(400).send({ error: { code: "INVALID_INPUT", message: "mode 必须是 set/clear_sub/resuggest" } });
      }
      const requested: number[] = Array.isArray(b?.itemIds) ? (b.itemIds as unknown[]).map((n) => toInt(n, 0)).filter((n) => n > 0) : [];
      const ids: number[] = [...new Set(requested)];
      if (ids.length === 0) return reply.status(400).send({ error: { code: "INVALID_INPUT", message: "itemIds 必填（非空数组）" } });
      const categoryId = b?.categoryId === undefined || b?.categoryId === null ? null : String(b.categoryId);
      const subCategoryId = b?.subCategoryId === undefined || b?.subCategoryId === null ? null : String(b.subCategoryId);
      let updated = 0;
      const failed: { itemId: number; reason: string }[] = [];
      const undoChanges: UndoChange[] = [];
      repo.transaction(() => {
        for (const itemId of ids) {
          const row = repo.itemRow(itemId);
          if (!row) { failed.push({ itemId, reason: "条目不存在" }); continue; }
          try {
            const columns = mode === "resuggest"
              ? ["cat_suggest_id", "cat_suggest_sub_id", "cat_suggest_confidence", "cat_suggest_reason", "cat_suggest_evidence", "cat_suggest_at"]
              : ["cat_id", "cat_sub_id", "cat_source", "cat_confidence", "cat_reason", "cat_evidence", "cat_assigned_at", "cat_suggest_id", "cat_suggest_sub_id", "cat_suggest_confidence", "cat_suggest_reason", "cat_suggest_evidence", "cat_suggest_at"];
            const before = Object.fromEntries(columns.map((key) => [key, (row as any)[key]]));
            if (mode === "set") {
              repo.setItemCategory(itemId, { categoryId, subCategoryId, source: "manual" });
            } else if (mode === "clear_sub") {
              if (!row.cat_id) { failed.push({ itemId, reason: "条目未分类，没有子分类可移除" }); continue; }
              repo.setItemCategory(itemId, {
                categoryId: row.cat_id, subCategoryId: null, source: row.cat_source ?? "manual",
                confidence: row.cat_confidence, reason: row.cat_reason, evidence: row.cat_evidence,
              });
            } else {
              const rec = recommendForItem(repo, itemId);
              if (!rec.categoryId) repo.clearItemCategorySuggestion(itemId);
              else repo.suggestItemCategory(itemId, {
                categoryId: rec.categoryId, subCategoryId: rec.subCategoryId, confidence: rec.confidence,
                reason: rec.reason, evidence: evidenceToJson(rec),
              });
            }
            const afterRow = repo.itemRow(itemId) as any;
            const after = Object.fromEntries(columns.map((key) => [key, afterRow?.[key]]));
            undoChanges.push({ table: "items", key: { id: itemId }, before, after, columns });
            updated++;
          } catch (e) { failed.push({ itemId, reason: String((e as any)?.message ?? e) }); }
        }
        recordUndo(repo, { kind: "category_batch", label: `批量调整分类（${updated} 项）`, changes: undoChanges });
      });
      return { updated, failed, requested: requested.length };
    } catch (e) { return fail(reply, e); }
  });

  /** 批量增加或移除一个已有标签；其他标签关系保持原样。 */
  app.post("/api/items/tags/batch", async (req, reply) => {
    try {
      const b = (req.body ?? {}) as any;
      const mode = String(b?.mode ?? "");
      const tagId = toInt(b?.tagId, 0);
      const ids = [...new Set(Array.isArray(b?.itemIds) ? (b.itemIds as unknown[]).map((n) => toInt(n, 0)).filter((n) => n > 0) : [])];
      if (mode !== "add" && mode !== "remove") return reply.status(400).send({ error: { code: "INVALID_INPUT", message: "mode 必须为 add 或 remove" } });
      if (!tagId || !ids.length) return reply.status(400).send({ error: { code: "INVALID_INPUT", message: "请选择标签和至少一个素材" } });
      if (!(repo.connection.prepare("SELECT 1 FROM tags WHERE id=?").get(tagId))) return reply.status(404).send({ error: { code: "NOT_FOUND", message: "标签不存在" } });
      let updated = 0;
      const failed: { itemId: number; reason: string }[] = [];
      const undoChanges: UndoChange[] = [];
      repo.transaction(() => {
        for (const itemId of ids) {
          if (!repo.itemRow(itemId)) { failed.push({ itemId, reason: "素材不存在" }); continue; }
          const existing = repo.connection.prepare("SELECT item_id,tag_id,source FROM item_tags WHERE item_id=? AND tag_id=?").get(itemId, tagId) as { item_id: number; tag_id: number; source: string } | undefined;
          if (mode === "add" && !existing) {
            const after = { source: "manual" };
            repo.connection.prepare("INSERT INTO item_tags(item_id,tag_id,source) VALUES (?,?,?)").run(itemId, tagId, "manual");
            undoChanges.push({ table: "item_tags", key: { item_id: itemId, tag_id: tagId }, before: null, after, columns: ["source"] });
            repo.syncFts(itemId); updated++;
          } else if (mode === "remove" && existing) {
            repo.connection.prepare("DELETE FROM item_tags WHERE item_id=? AND tag_id=?").run(itemId, tagId);
            undoChanges.push({ table: "item_tags", key: { item_id: itemId, tag_id: tagId }, before: { source: existing.source }, after: null, columns: ["source"] });
            repo.syncFts(itemId); updated++;
          }
        }
        recordUndo(repo, { kind: "tag_batch", label: `批量${mode === "add" ? "添加" : "移除"}标签（${updated} 项）`, changes: undoChanges });
      });
      return { updated, failed, requested: ids.length };
    } catch (e) { return fail(reply, e); }
  });

  /** 手动设置分类（source='manual'）；categoryId=null 清除归属。子分类不属于主分类 → repo 自动清空子分类。 */
  app.post("/api/items/:id/category", async (req, reply) => {
    try {
      const id = toInt((req.params as any).id, 0);
      if (!repo.itemRow(id)) return reply.status(404).send({ error: { code: "NOT_FOUND", message: "条目不存在" } });
      const b = (req.body ?? {}) as any;
      const categoryId = b?.categoryId === undefined || b?.categoryId === null ? null : String(b.categoryId);
      const subCategoryId = b?.subCategoryId === undefined || b?.subCategoryId === null ? null : String(b.subCategoryId);
      repo.setItemCategory(id, { categoryId, subCategoryId, source: "manual" });
      return { item: repo.getItem(id) };
    } catch (e) { return fail(reply, e); }
  });

  /** 采纳当前建议：source='confirmed'，同时清掉建议。没有建议 → 400。 */
  app.post("/api/items/:id/category/accept", async (req, reply) => {
    try {
      const id = toInt((req.params as any).id, 0);
      const row = repo.itemRow(id);
      if (!row) return reply.status(404).send({ error: { code: "NOT_FOUND", message: "条目不存在" } });
      if (!row.cat_suggest_id) return reply.status(400).send({ error: { code: "INVALID_INPUT", message: "该条目没有待确认的分类建议" } });
      repo.setItemCategory(id, {
        categoryId: row.cat_suggest_id, subCategoryId: row.cat_suggest_sub_id, source: "confirmed",
        confidence: row.cat_suggest_confidence, reason: row.cat_suggest_reason, evidence: row.cat_suggest_evidence,
      });
      return { item: repo.getItem(id) };
    } catch (e) { return fail(reply, e); }
  });

  /** 忽略建议：只清建议，不动归属。 */
  app.post("/api/items/:id/category/dismiss", async (req, reply) => {
    try {
      const id = toInt((req.params as any).id, 0);
      if (!repo.itemRow(id)) return reply.status(404).send({ error: { code: "NOT_FOUND", message: "条目不存在" } });
      repo.clearItemCategorySuggestion(id);
      return { item: repo.getItem(id) };
    } catch (e) { return fail(reply, e); }
  });
}
