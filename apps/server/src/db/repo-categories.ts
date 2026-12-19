import type Database from "better-sqlite3";
import { UNCATEGORIZED_ID, type CategoryDef } from "../../../../packages/core/src/categories/taxonomy";
import type { CategoryAssignment, CategoryNode, CategoryRefSource, CategorySuggestion, ItemRow } from "../../../../packages/core/src/contracts";
import { scopeSearch, type SearchOmit, type SearchPlan, type SearchWhere } from "../services/search";
import { now } from "../util";
import type { ItemQuery } from "./repo";

export interface CategoriesRepoHost {
  db: Database.Database;
  stmt: (sql: string) => any;
  itemRow: (id: number) => ItemRow;
  getSetting: (key: string) => string | null;
  logAudit: (action: string, entity: string, entityId: string | null, before: unknown, after: unknown) => void;
  compileItemSearch: (q: ItemQuery, omit?: SearchOmit) => SearchPlan | undefined;
  buildWhere: (q: ItemQuery, search?: SearchPlan) => SearchWhere;
}

function parseJsonOrNull(s: string | null | undefined): unknown[] | null {
  if (!s) return null;
  try { const v = JSON.parse(s); return Array.isArray(v) ? v : null; } catch { return null; }
}

export class RepoCategories {
  private _catDefs: CategoryDef[] | null = null;
  constructor(private host: CategoriesRepoHost) {}

  categoryDefs(force = false): CategoryDef[] {
    if (!this._catDefs || force) {
      const rows = this.host.stmt("SELECT id, name, parent_id, sort, enabled, builtin FROM categories ORDER BY sort, id").all() as any[];
      this._catDefs = rows.map((r) => ({ id: r.id, name: r.name, parentId: r.parent_id ?? null, sort: r.sort ?? 0, enabled: r.enabled !== 0, builtin: r.builtin !== 0 }));
    }
    return this._catDefs;
  }

  invalidateCategories(): void { this._catDefs = null; }

  listCategories(): CategoryNode[] {
    const defs = this.categoryDefs();
    const counts = new Map<string, number>();
    for (const c of this.categoryStats().counts) counts.set(c.id, c.count);
    const build = (parentId: string | null): CategoryNode[] =>
      defs.filter((d) => d.parentId === parentId).sort((a, b) => a.sort - b.sort || a.id.localeCompare(b.id))
        .map((d) => ({ id: d.id, name: d.name, parentId: d.parentId, sort: d.sort, enabled: d.enabled, builtin: d.builtin, itemCount: counts.get(d.id) ?? 0, children: d.parentId === null ? build(d.id) : undefined }));
    const tree = build(null);
    const known = new Set(defs.map((d) => d.id));
    for (const c of counts.keys()) if (!known.has(c)) tree.push({ id: c, name: c, parentId: null, sort: 9999, enabled: false, builtin: false, itemCount: counts.get(c) ?? 0, children: [] });
    return tree;
  }

  categoryAssignment(r: any): CategoryAssignment | null {
    const id = (r?.cat_id ?? null) as string | null;
    if (!id || id === UNCATEGORIZED_ID) return null;
    const defs = this.categoryDefs();
    const cat = defs.find((d) => d.id === id) ?? null;
    const sub = r.cat_sub_id ? defs.find((d) => d.id === r.cat_sub_id) ?? null : null;
    return {
      categoryId: id, categoryName: cat?.name ?? id,
      subCategoryId: sub?.id ?? null, subCategoryName: sub?.name ?? r.cat_sub_id ?? null,
      source: (r.cat_source ?? null) as CategoryRefSource | null,
      confidence: r.cat_confidence ?? null,
      evidence: parseJsonOrNull(r.cat_evidence),
      reason: r.cat_reason ?? null,
      assignedAt: r.cat_assigned_at ?? null,
    };
  }

  categorySuggestion(r: any): CategorySuggestion | null {
    const id = (r?.cat_suggest_id ?? null) as string | null;
    if (!id) return null;
    const defs = this.categoryDefs();
    const cat = defs.find((d) => d.id === id) ?? null;
    const sub = r.cat_suggest_sub_id ? defs.find((d) => d.id === r.cat_suggest_sub_id) ?? null : null;
    return {
      categoryId: id, categoryName: cat?.name ?? id,
      subCategoryId: sub?.id ?? null, subCategoryName: sub?.name ?? r.cat_suggest_sub_id ?? null,
      confidence: r.cat_suggest_confidence ?? 0,
      reason: r.cat_suggest_reason ?? null,
      evidence: parseJsonOrNull(r.cat_suggest_evidence),
      suggestedAt: r.cat_suggest_at ?? null,
    };
  }

  createCategory(input: { id?: string; name: string; parentId?: string | null; sort?: number }): CategoryNode {
    const parentId = input.parentId ?? null;
    if (parentId) {
      const parent = this.categoryDefs().find((d) => d.id === parentId);
      if (!parent) throw Object.assign(new Error("父分类不存在: " + parentId), { code: "INVALID_INPUT", status: 400 });
      if (parent.parentId !== null) {
        throw Object.assign(new Error("父分类必须是主分类（分类结构固定两层）: " + parentId), { code: "INVALID_INPUT", status: 400 });
      }
    }
    const id = (input.id ?? "").trim() || ("c" + Date.now().toString(36) + Math.random().toString(36).slice(2, 6));
    if (this.categoryDefs().some((d) => d.id === id)) throw Object.assign(new Error("分类 ID 已存在: " + id), { code: "CONFLICT", status: 409 });
    const t = now();
    const sort = input.sort ?? (parentId ? (this.host.stmt("SELECT COALESCE(MAX(sort),0)+10 s FROM categories WHERE IFNULL(parent_id,'')=IFNULL(?,'')").get(parentId) as any).s : 2000);
    this.host.stmt("INSERT INTO categories(id, name, parent_id, sort, enabled, builtin, created_at, updated_at) VALUES (?,?,?,?,1,0,?,?)")
      .run(id, input.name.trim(), parentId, sort, t, t);
    this.invalidateCategories();
    this.host.logAudit("category.create", "category", id, null, { id, name: input.name, parentId });
    const node = this.listCategories().flatMap((n) => [n, ...(n.children ?? [])]).find((n) => n.id === id);
    return node ?? { id, name: input.name, parentId, sort, enabled: true, builtin: false, itemCount: 0, children: parentId ? undefined : [] };
  }

  updateCategory(id: string, patch: { name?: string; parentId?: string | null; sort?: number; enabled?: boolean }): CategoryNode {
    const defs = this.categoryDefs();
    const cur = defs.find((d) => d.id === id);
    if (!cur) throw Object.assign(new Error("分类不存在: " + id), { code: "NOT_FOUND", status: 404 });
    const sets: string[] = []; const params: unknown[] = [];
    if (patch.name !== undefined) { sets.push("name = ?"); params.push(String(patch.name).trim()); }
    if (patch.sort !== undefined) { sets.push("sort = ?"); params.push(patch.sort); }
    if (patch.enabled !== undefined) { sets.push("enabled = ?"); params.push(patch.enabled ? 1 : 0); }
    if (patch.parentId !== undefined && patch.parentId !== cur.parentId) {
      if (patch.parentId === null) {
        throw Object.assign(new Error("不支持把分类提升为一级分类（ID 已固定，请新建一级分类再合并）"), { code: "INVALID_INPUT", status: 400 });
      }
      const target = defs.find((d) => d.id === patch.parentId);
      if (!target) throw Object.assign(new Error("父分类不存在: " + patch.parentId), { code: "INVALID_INPUT", status: 400 });
      if (target.parentId !== null) throw Object.assign(new Error("目标必须是主分类（结构固定两层）: " + patch.parentId), { code: "INVALID_INPUT", status: 400 });
      const kids = defs.filter((d) => d.parentId === id).length;
      if (kids > 0) throw Object.assign(new Error("该分类下还有 " + kids + " 个子分类，不能移动"), { code: "CONFLICT", status: 409 });
      if (cur.parentId === null) throw Object.assign(new Error("一级分类不能挂到别的分类下（请新建普通子分类，或把子分类移动到目标一级下）"), { code: "INVALID_INPUT", status: 400 });
      sets.push("parent_id = ?"); params.push(patch.parentId);
    }
    if (sets.length === 0) return this.listCategories().flatMap((n) => [n, ...(n.children ?? [])]).find((n) => n.id === id)!;
    sets.push("updated_at = ?"); params.push(now(), id);
    this.host.stmt(`UPDATE categories SET ${sets.join(", ")} WHERE id = ?`).run(...params as any[]);
    this.invalidateCategories();
    this.host.logAudit("category.update", "category", id, cur, patch);
    return this.listCategories().flatMap((n) => [n, ...(n.children ?? [])]).find((n) => n.id === id)!;
  }

  deleteCategory(id: string, opts: { transferTo?: string | null } = {}): { moved: number; movedSubs: number; movedSuggestions: number; deleted: number } {
    const defs = this.categoryDefs();
    const self = defs.find((d) => d.id === id);
    if (!self) throw Object.assign(new Error("分类不存在: " + id), { code: "NOT_FOUND", status: 404 });
    if (self.builtin) throw Object.assign(new Error("内置分类不能删除，请改用停用（enabled=false）"), { code: "CONFLICT", status: 409 });
    const kids = defs.filter((d) => d.parentId === id).length;
    if (kids > 0) throw Object.assign(new Error(`该分类下还有 ${kids} 个子分类，请先删除或移动`), { code: "CONFLICT", status: 409 });
    const transferTo = opts.transferTo ?? null;
    let tTop: string | null = null; let tSub: string | null = null;
    if (transferTo) {
      const target = this.categoryDefs().find((d) => d.id === transferTo);
      if (!target) throw Object.assign(new Error("转移目标不存在: " + transferTo), { code: "INVALID_INPUT", status: 400 });
      if (target.parentId === null) tTop = target.id === UNCATEGORIZED_ID ? null : target.id;
      else { tTop = target.parentId; tSub = target.id; }
    }
    const explicitUncat = transferTo !== null && tTop === null && tSub === null;
    const clearAll = "UPDATE items SET cat_id=NULL, cat_sub_id=NULL, cat_source=NULL, cat_confidence=NULL, cat_reason=NULL, cat_evidence=NULL, cat_assigned_at=NULL, updated_at=? WHERE ";
    const tx = this.host.db.transaction(() => {
      const t = now();
      const movedSubs = transferTo === null
        ? this.host.stmt("UPDATE items SET cat_sub_id=NULL, updated_at=? WHERE cat_sub_id=?").run(t, id).changes
        : explicitUncat
          ? this.host.stmt(clearAll + "cat_sub_id=?").run(t, id).changes
          : this.host.stmt("UPDATE items SET cat_id=?, cat_sub_id=?, cat_source='manual', cat_assigned_at=?, updated_at=? WHERE cat_sub_id=?").run(tTop, tSub, t, t, id).changes;
      const moved = (tTop === null && tSub === null)
        ? this.host.stmt(clearAll + "cat_id=?").run(t, id).changes
        : this.host.stmt("UPDATE items SET cat_id=?, cat_sub_id=?, cat_source='manual', cat_assigned_at=?, updated_at=? WHERE cat_id=?").run(tTop, tSub, t, t, id).changes;
      const movedSuggestions = tTop === null
        ? this.host.stmt(`UPDATE items SET cat_suggest_id=NULL, cat_suggest_sub_id=NULL, cat_suggest_confidence=NULL, cat_suggest_reason=NULL,
            cat_suggest_evidence=NULL, cat_suggest_at=NULL WHERE cat_suggest_id=? OR cat_suggest_sub_id=?`).run(id, id).changes
        : this.host.stmt("UPDATE items SET cat_suggest_id=?, cat_suggest_sub_id=? WHERE cat_suggest_id=? OR cat_suggest_sub_id=?").run(tTop, tSub, id, id).changes;
      const deleted = this.host.stmt("DELETE FROM categories WHERE id=?").run(id).changes;
      this.host.logAudit("category.delete", "category", id, defs.find((d) => d.id === id) ?? null, { moved, movedSubs, movedSuggestions, transferTo });
      return { moved, movedSubs, movedSuggestions, deleted };
    });
    const r = tx();
    this.invalidateCategories();
    return r;
  }

  setItemCategory(itemId: number, input: { categoryId: string | null; subCategoryId?: string | null; source: CategoryRefSource; confidence?: number | null; reason?: string | null; evidence?: string | null }): ItemRow {
    const defs = this.categoryDefs();
    let catId = input.categoryId ?? null;
    let subId = input.subCategoryId ?? null;
    if (catId) {
      const cat = defs.find((d) => d.id === catId);
      if (!cat) throw Object.assign(new Error("分类不存在: " + catId), { code: "INVALID_INPUT", status: 400 });
      if (cat.parentId !== null) { subId = cat.id; catId = cat.parentId; }
      if (subId) {
        const sub = defs.find((d) => d.id === subId);
        if (!sub || sub.parentId !== catId) subId = null;
      }
    } else {
      subId = null;
    }
    const before = this.host.stmt("SELECT cat_id, cat_sub_id, cat_source FROM items WHERE id=?").get(itemId) as any;
    const t = now();
    this.host.stmt(`UPDATE items SET cat_id=?, cat_sub_id=?, cat_source=?, cat_confidence=?, cat_reason=?, cat_evidence=?, cat_assigned_at=?,
        cat_suggest_id=NULL, cat_suggest_sub_id=NULL, cat_suggest_confidence=NULL, cat_suggest_reason=NULL, cat_suggest_evidence=NULL, cat_suggest_at=NULL,
        updated_at=? WHERE id=?`)
      .run(catId, subId, catId ? input.source : null, catId ? (input.confidence ?? (input.source === "manual" ? 1 : null)) : null,
        catId ? (input.reason ?? null) : null, catId ? (input.evidence ?? null) : null, catId ? t : null, t, itemId);
    this.host.logAudit("item.category", "item", String(itemId), before ?? null, { catId, subId, source: input.source });
    return this.host.itemRow(itemId);
  }

  suggestItemCategory(itemId: number, rec: { categoryId: string; subCategoryId?: string | null; confidence: number; reason?: string | null; evidence?: string | null }): void {
    const defs = this.categoryDefs();
    if (!defs.some((d) => d.id === rec.categoryId)) return;
    let subId = rec.subCategoryId ?? null;
    if (subId && !defs.some((d) => d.id === subId && d.parentId === rec.categoryId)) subId = null;
    this.host.stmt(`UPDATE items SET cat_suggest_id=?, cat_suggest_sub_id=?, cat_suggest_confidence=?, cat_suggest_reason=?, cat_suggest_evidence=?, cat_suggest_at=? WHERE id=?`)
      .run(rec.categoryId, subId, rec.confidence, rec.reason ?? null, rec.evidence ?? null, now(), itemId);
  }

  clearItemCategorySuggestion(itemId: number): void {
    this.host.stmt(`UPDATE items SET cat_suggest_id=NULL, cat_suggest_sub_id=NULL, cat_suggest_confidence=NULL, cat_suggest_reason=NULL, cat_suggest_evidence=NULL, cat_suggest_at=NULL WHERE id=?`).run(itemId);
  }

  applyAutoCategory(itemId: number, rec: { categoryId: string; subCategoryId?: string | null; confidence: number; reason?: string | null; evidence?: string | null }): { applied: boolean; protected: boolean } {
    const cur = this.host.stmt("SELECT cat_id, cat_source FROM items WHERE id=?").get(itemId) as any;
    const userDecided = cur && (cur.cat_source === "manual" || cur.cat_source === "confirmed");
    if (userDecided) {
      if (cur.cat_id !== rec.categoryId) this.suggestItemCategory(itemId, rec);
      else this.clearItemCategorySuggestion(itemId);
      return { applied: false, protected: true };
    }
    this.setItemCategory(itemId, { categoryId: rec.categoryId, subCategoryId: rec.subCategoryId ?? null, source: "auto", confidence: rec.confidence, reason: rec.reason ?? null, evidence: rec.evidence ?? null });
    return { applied: true, protected: false };
  }

  categoryStats(): {
    counts: { id: string; name: string; parentId: string | null; count: number; topCount: number; owned: number; favorite: number }[];
    uncategorized: number; pending: number; total: number; missingFiles: number;
  } {
    const defs = this.categoryDefs();
    const one = (sql: string) => (this.host.stmt(sql).get() as any).v as number;
    const directTop = new Map<string, { count: number; owned: number; favorite: number }>();
    const directSub = new Map<string, { count: number; owned: number; favorite: number }>();
    const ownedExpr = "EXISTS(SELECT 1 FROM item_avatars ia JOIN avatars av ON av.id=ia.avatar_id WHERE ia.item_id=i.id AND av.owned=1)";
    const rows = this.host.stmt(`SELECT i.cat_id AS top, i.cat_sub_id AS sub, COUNT(*) AS c,
        SUM(CASE WHEN ${ownedExpr} THEN 1 ELSE 0 END) AS owned,
        SUM(CASE WHEN i.favorite=1 THEN 1 ELSE 0 END) AS fav
      FROM items i WHERE i.status<>'trashed' AND i.cat_id IS NOT NULL GROUP BY i.cat_id, i.cat_sub_id`).all() as any[];
    for (const r of rows) {
      const rec = { count: r.c as number, owned: (r.owned ?? 0) as number, favorite: (r.fav ?? 0) as number };
      const t = directTop.get(r.top) ?? { count: 0, owned: 0, favorite: 0 };
      directTop.set(r.top, { count: t.count + rec.count, owned: t.owned + rec.owned, favorite: t.favorite + rec.favorite });
      if (r.sub) {
        const s = directSub.get(r.sub) ?? { count: 0, owned: 0, favorite: 0 };
        directSub.set(r.sub, { count: s.count + rec.count, owned: s.owned + rec.owned, favorite: s.favorite + rec.favorite });
      }
    }
    const uncategorizedCount = one("SELECT COUNT(*) v FROM items WHERE status<>'trashed' AND (cat_id IS NULL OR cat_id = 'uncategorized')");
    const counts = defs.map((d) => {
      const direct = d.parentId === null ? directTop.get(d.id) : directSub.get(d.id);
      const c = d.id === UNCATEGORIZED_ID ? uncategorizedCount : (direct?.count ?? 0);
      return { id: d.id, name: d.name, parentId: d.parentId, count: c, topCount: c, owned: direct?.owned ?? 0, favorite: direct?.favorite ?? 0 };
    });
    return {
      counts,
      uncategorized: uncategorizedCount,
      pending: one("SELECT COUNT(*) v FROM items WHERE status<>'trashed' AND cat_suggest_id IS NOT NULL"),
      total: one("SELECT COUNT(*) v FROM items WHERE status<>'trashed'"),
      missingFiles: one("SELECT COUNT(DISTINCT a.item_id) v FROM assets a JOIN items i ON i.id=a.item_id WHERE a.status='missing' AND i.status<>'trashed'"),
    };
  }

  categoryCounts(q: ItemQuery = {}): { all: number; uncategorized: number; tops: Record<string, number>; subs: Record<string, number> } {
    const scope = { ...q, categoryIds: undefined, categoryMatch: undefined, uncategorized: false, pendingCategory: false };
    const search = this.host.compileItemSearch(scope, "type");
    const { prefix, sql: where, params } = scopeSearch(search, this.host.buildWhere(scope, search));
    const rows = this.host.stmt(prefix + `SELECT i.cat_id AS top, i.cat_sub_id AS sub, COUNT(*) count
      FROM items i${search?.join ?? ""}${where} GROUP BY i.cat_id, i.cat_sub_id`).all(...params) as {
      top: string | null; sub: string | null; count: number;
    }[];
    let all = 0;
    let uncategorized = 0;
    const tops: Record<string, number> = {}; const subs: Record<string, number> = {};
    for (const { top, sub, count } of rows) {
      all += count;
      if (top === null || top === UNCATEGORIZED_ID) uncategorized += count;
      if (!top) continue;
      tops[top] = (tops[top] ?? 0) + count;
      if (sub) subs[sub] = (subs[sub] ?? 0) + count;
    }
    tops[UNCATEGORIZED_ID] = uncategorized;
    return { all, uncategorized, tops, subs };
  }

  categoryImpact(id: string): { items: number; direct: number; subs: number; suggestions: number; children: { id: string; name: string }[] } {
    const defs = this.categoryDefs();
    const self = defs.find((d) => d.id === id);
    if (!self) throw Object.assign(new Error("分类不存在: " + id), { code: "NOT_FOUND", status: 404 });
    const one = (sql: string, ...p: unknown[]) => (this.host.stmt(sql).get(...p as any[]) as any).c as number;
    const direct = self.parentId === null
      ? one("SELECT COUNT(*) c FROM items WHERE status<>'trashed' AND cat_id=?", id)
      : one("SELECT COUNT(*) c FROM items WHERE status<>'trashed' AND cat_sub_id=?", id);
    const items = self.parentId === null
      ? one("SELECT COUNT(*) c FROM items WHERE status<>'trashed' AND (cat_id=? OR cat_sub_id IN (SELECT id FROM categories WHERE parent_id=?))", id, id)
      : direct;
    return {
      items, direct,
      subs: defs.filter((d) => d.parentId === id).length,
      suggestions: one("SELECT COUNT(*) c FROM items WHERE cat_suggest_id=? OR cat_suggest_sub_id=?", id, id),
      children: defs.filter((d) => d.parentId === id).map((d) => ({ id: d.id, name: d.name })),
    };
  }

  moveCategory(id: string, parentId: string): CategoryDef {
    const defs = this.categoryDefs();
    const self = defs.find((d) => d.id === id);
    if (!self) throw Object.assign(new Error("分类不存在: " + id), { code: "NOT_FOUND", status: 404 });
    if (self.parentId === null) throw Object.assign(new Error("只支持把子分类移动到另一个一级分类下（一级骨架不可移动）"), { code: "INVALID_INPUT", status: 400 });
    const target = defs.find((d) => d.id === parentId);
    if (!target) throw Object.assign(new Error("目标分类不存在: " + parentId), { code: "INVALID_INPUT", status: 400 });
    if (target.parentId !== null) throw Object.assign(new Error("目标必须是一级分类: " + parentId), { code: "INVALID_INPUT", status: 400 });
    if (target.id === self.parentId) return self;
    this.host.stmt("UPDATE categories SET parent_id=?, updated_at=? WHERE id=?").run(parentId, now(), id);
    this.invalidateCategories();
    this.host.logAudit("category.move", "category", id, { parentId: self.parentId }, { parentId });
    return this.categoryDefs().find((d) => d.id === id)!;
  }

  mergeCategories(fromId: string, intoId: string): { moved: number; movedSuggestions: number; deleted: number } {
    if (fromId === intoId) throw Object.assign(new Error("不能合并到自己"), { code: "INVALID_INPUT", status: 400 });
    const defs = this.categoryDefs();
    const from = defs.find((d) => d.id === fromId); const into = defs.find((d) => d.id === intoId);
    if (!from || !into) throw Object.assign(new Error("分类不存在: " + (from ? intoId : fromId)), { code: "NOT_FOUND", status: 404 });
    if (from.builtin) throw Object.assign(new Error("系统分类不能作为合并源（可以合并到系统分类）"), { code: "CONFLICT", status: 409 });
    const fromTop = from.parentId === null; const intoTop = into.parentId === null;
    if (fromTop !== intoTop) throw Object.assign(new Error("只能同级合并（一级↔一级、子↔子）"), { code: "INVALID_INPUT", status: 400 });
    const tx = this.host.db.transaction(() => {
      const t = now();
      let moved = 0; let movedSuggestions = 0; let deleted = 0;
      if (fromTop) {
        const movedIds = new Set(
          (this.host.stmt("SELECT id FROM items WHERE cat_id=?").all(fromId) as { id: number }[]).map((r) => r.id),
        );
        this.host.stmt("UPDATE items SET cat_id=?, updated_at=? WHERE cat_id=?").run(into.id, t, fromId);
        movedSuggestions += this.host.stmt("UPDATE items SET cat_suggest_id=?, cat_suggest_sub_id=NULL WHERE cat_suggest_id=?").run(into.id, fromId).changes;
        for (const kid of defs.filter((d) => d.parentId === fromId).map((d) => d.id)) {
          for (const r of this.host.stmt("SELECT id FROM items WHERE cat_sub_id=?").all(kid) as { id: number }[]) movedIds.add(r.id);
          this.host.stmt("UPDATE items SET cat_sub_id=NULL, updated_at=? WHERE cat_sub_id=?").run(t, kid);
          this.host.stmt("UPDATE items SET cat_suggest_sub_id=NULL WHERE cat_suggest_sub_id=?").run(kid);
          deleted += this.host.stmt("DELETE FROM categories WHERE id=?").run(kid).changes;
        }
        moved = movedIds.size;
      } else {
        moved += this.host.stmt("UPDATE items SET cat_sub_id=?, updated_at=? WHERE cat_sub_id=?").run(into.id, t, fromId).changes;
        movedSuggestions += this.host.stmt("UPDATE items SET cat_suggest_sub_id=? WHERE cat_suggest_sub_id=?").run(into.id, fromId).changes;
      }
      deleted += this.host.stmt("DELETE FROM categories WHERE id=?").run(fromId).changes;
      this.host.logAudit("category.merge", "category", fromId, { from: fromId }, { into: intoId, moved, movedSuggestions, deleted });
      return { moved, movedSuggestions, deleted };
    });
    const r = tx();
    this.invalidateCategories();
    return r;
  }

  private tagRow(id: number) {
    return this.host.stmt("SELECT t.*, (SELECT COUNT(*) FROM item_tags it WHERE it.tag_id=t.id) AS itemCount FROM tags t WHERE t.id=?").get(id);
  }

  updateTag(id: number, patch: { name?: string; color?: string | null; sort?: number }): any {
    const cur = this.tagRow(id) as any;
    if (!cur) throw Object.assign(new Error("标签不存在: " + id), { code: "NOT_FOUND", status: 404 });
    const sets: string[] = []; const params: unknown[] = [];
    if (patch.name !== undefined) {
      const name = String(patch.name).trim();
      if (!name) throw Object.assign(new Error("标签名不能为空"), { code: "INVALID_INPUT", status: 400 });
      const dup = this.host.stmt("SELECT id FROM tags WHERE IFNULL(namespace,'')=IFNULL(?,'') AND name=? AND id<>?").get(cur.namespace, name, id) as any;
      if (dup) throw Object.assign(new Error("已有同名标签（id=" + dup.id + "），可以合并到它"), { code: "CONFLICT", status: 409 });
      sets.push("name = ?"); params.push(name);
    }
    if (patch.color !== undefined) { sets.push("color = ?"); params.push(patch.color); }
    if (patch.sort !== undefined) { sets.push("sort = ?"); params.push(patch.sort); }
    if (sets.length === 0) return this.tagRow(id);
    params.push(id);
    this.host.stmt("UPDATE tags SET " + sets.join(", ") + " WHERE id=?").run(...params as any[]);
    this.host.logAudit("tag.update", "tag", String(id), { name: cur.name, color: cur.color }, patch);
    return this.tagRow(id);
  }

  deleteTag(id: number): { removed: number } {
    const cur = this.tagRow(id) as any;
    if (!cur) throw Object.assign(new Error("标签不存在: " + id), { code: "NOT_FOUND", status: 404 });
    const tx = this.host.db.transaction(() => {
      const removed = this.host.stmt("DELETE FROM item_tags WHERE tag_id=?").run(id).changes;
      this.host.stmt("DELETE FROM tags WHERE id=?").run(id);
      this.host.logAudit("tag.delete", "tag", String(id), { name: cur.name }, { removed });
      return { removed };
    });
    return tx();
  }

  seedDefaultTags(tags: readonly { name: string; color?: string; namespace?: string; sort?: number }[], version: string): number {
    if (this.host.getSetting("tags_seed_version") === version) return 0;
    const tx = this.host.db.transaction(() => {
      let added = 0;
      for (const t of tags) {
        const exists = this.host.stmt("SELECT id FROM tags WHERE IFNULL(namespace,'')=IFNULL(?,'') AND name=?").get(t.namespace ?? null, t.name) as any;
        if (exists) continue;
        this.host.stmt("INSERT INTO tags(name, namespace, color, sort) VALUES (?,?,?,?)").run(t.name, t.namespace ?? null, t.color ?? null, t.sort ?? 0);
        added++;
      }
      this.host.stmt("INSERT INTO settings(key, value) VALUES ('tags_seed_version', ?) ON CONFLICT(key) DO UPDATE SET value=excluded.value").run(version);
      return added;
    });
    return tx();
  }
}
