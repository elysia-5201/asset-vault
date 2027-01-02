import type {
  ArchiveEntry, AssetRow, AvatarMatch, BoothItemMeta, ContainerKind, ItemAssetScanResult,
  ItemStatus, JobRow, LibraryRootRow, RootMode, SourceSite, TagRow, UnityPackageAsset,
} from "@core/contracts";
import type { SearchFacet } from "@core/search-query";
import { tHelper } from "../i18n/modules/helpers";
import { mockEntry } from "../mock";
import type {
  AssetDetailResponse, AssetTreeResponse, AvatarCard, AvatarsResponse, BatchCategoryResponse,
  CategoriesResponse, CategoryConfig, CategoryCounts, CategoryImpact, CategoryNode, CategoryStatCount,
  DuplicateDiff, DuplicateFileDiff, DuplicateGroup, DuplicateGroupItem, DuplicateGroupsResponse,
  DuplicateLevel, DuplicateMatch,
  ItemCardWeb, ItemDetailWeb, ItemDuplicatesResponse, ItemQuery, ItemsResponse, ItemRelatedResponse,
  JobIdResponse, ReclassifyResponse, RecomputeResponse, RelatedLevel, RelatedMatch,
  StatsResponse, TagListRow, TagsResponse, UnityPackageResponse, VersionLink,
} from "../types";
import {
  API_BASE, ApiError, apiMode, arr, describeError, jobIdResponse, numOr, pickArray, queryString,
  readHttpError, rec, request, timeoutSignal,
} from "./http";
import type { PrecheckExpected } from "./maintenance";

export type { CategoriesResponse, CategoryConfig, CategoryNode, BatchCategoryResponse, ReclassifyResponse } from "../types";

/**
 * 与 /api/items 同名的筛选参数（**不含分类条件**：计数口径要求分类本身不参与过滤）。
 * GET /api/categories/counts 与 GET /api/items 共用这一份，避免两边参数走偏。
 */
function itemFilterParams(q: ItemQuery): Record<string, unknown> {
  return {
    q: q.q, avatar: q.avatar, avatarMatch: q.avatarMatch, includeUniversal: q.includeUniversal ? 1 : undefined, universalOnly: q.universalOnly ? 1 : undefined, ownedOnly: q.ownedOnly ? 1 : undefined,
    site: q.site, status: q.status, tag: q.tag, container: q.container, imported: q.imported,
    // 标签多选（docs/categories-v3.md §4）：tags=a,b + tagsMatch=any|all；旧单值 tag 保持原样
    tags: q.tags && q.tags.length ? q.tags.join(",") : undefined,
    tagsMatch: q.tagsMatch && q.tagsMatch !== "any" ? q.tagsMatch : undefined,
    composition: q.composition, component: q.component,
    favoriteOnly: q.favoriteOnly ? 1 : undefined,
  };
}

export async function listItems(q: ItemQuery, signal?: AbortSignal): Promise<ItemsResponse> {
  const raw = await request<unknown>("GET", "/items" + queryString({
    ...itemFilterParams(q),
    // 契约写法是 catIds=clothing,clothing.tops（服务端按 avatar 的方式 String(x).split(",")，逗号串两种实现都吃）
    catIds: q.categoryIds && q.categoryIds.length ? q.categoryIds.join(",") : undefined,
    catMatch: q.categoryMatch && q.categoryMatch !== "any" ? q.categoryMatch : undefined,
    uncategorized: q.uncategorized ? 1 : undefined,
    pendingCategory: q.pendingCategory ? 1 : undefined,
    sort: q.sort, limit: q.limit, offset: q.offset,
  }), undefined, { signal });
  const items = pickArray<ItemCardWeb>(raw, "items");
  const total = numOr(rec(raw).total, items.length);
  return { total, items, search: rec(raw).search as ItemsResponse["search"] };
}

export type { SearchFacet } from "@core/search-query";
export interface SearchIndexState {
  version: number; lexiconVersion: number; total: number; indexed: number; pending: number; failed: number; paused?: boolean;
  contentPending: number; contentFailed: number; contentLimited: number; pathLimitedItems: number;
}
export function getSearchSuggestions(q: string, signal?: AbortSignal): Promise<{ suggestions: { query: string; label: string }[] }> {
  return request("GET", "/search/suggestions" + queryString({ q }), undefined, { signal });
}
export function getSearchFacets(q: ItemQuery, dimension: SearchFacet, signal?: AbortSignal): Promise<{ options: { value: string; count: number }[] }> {
  return request("GET", "/search/facets" + queryString({
    ...itemFilterParams(q), dimension, catIds: q.categoryIds?.join(","), uncategorized: q.uncategorized ? 1 : undefined,
  }), undefined, { signal });
}
export function getSearchAlternatives(q: ItemQuery, signal?: AbortSignal): Promise<{
  relaxations: { query: string; removed: string; count: number }[]; index: SearchIndexState;
}> {
  return request("GET", "/search/alternatives" + queryString({
    ...itemFilterParams(q), catIds: q.categoryIds?.join(","), uncategorized: q.uncategorized ? 1 : undefined,
  }), undefined, { signal });
}
export function getSearchIndex(): Promise<SearchIndexState> { return request("GET", "/search/index"); }
export function maintainSearchIndex(action: "pause" | "resume" | "repair" | "rebuild" | "cancel-rebuild"): Promise<SearchIndexState | { jobId: number }> {
  return request("POST", "/search/index", { action });
}

export async function getItem(id: number, signal?: AbortSignal): Promise<ItemDetailWeb> {
  const raw = await request<ItemDetailWeb>("GET", "/items/" + id, undefined, { signal });
  return {
    ...(raw as ItemDetailWeb),
    images: arr(raw?.images),
    assets: arr(raw?.assets),
    avatars: arr(raw?.avatars),
    tags: arr(raw?.tags),
    avatarCandidates: arr(raw?.avatarCandidates),
  };
}
export function scanItemFiles(id: number): Promise<ItemAssetScanResult> {
  return request("POST", "/items/" + id + "/assets/scan", undefined, { timeoutMs: 60000 });
}
export function createItem(title: string, sourceUrl?: string, notes?: string): Promise<ItemCardWeb> {
  return request("POST", "/items", { title, sourceUrl, notes });
}
export function patchItem(id: number, patch: Record<string, unknown>): Promise<ItemCardWeb> {
  return request("PATCH", "/items/" + id, patch);
}
export function translateItem(
  id: number,
  opts: { fields?: ("title" | "description")[]; force?: boolean; targetLang?: string; persist?: boolean } = {},
): Promise<{ ok: boolean; itemId: number; targetLang?: string; titleZh: string | null; descriptionZh: string | null; translated: string[] }> {
  return request("POST", "/items/" + id + "/translate", {
    fields: opts.fields ?? ["title", "description"],
    force: opts.force === true,
    targetLang: opts.targetLang,
    persist: opts.persist,
  }, { timeoutMs: 60000 });
}
export function startTranslateLibrary(
  opts: { force?: boolean; includeDescription?: boolean; targetLang?: string } = {},
): Promise<{ ok: boolean; jobId: number; pendingCount: number }> {
  return request("POST", "/items/translate-library", {
    force: opts.force === true,
    includeDescription: opts.includeDescription === true,
    targetLang: opts.targetLang,
  }, { timeoutMs: 30000 });
}
export function translateText(
  text: string,
  isDescription = true,
  targetLang?: string,
): Promise<{ ok: boolean; translated: string; targetLang?: string; truncated?: boolean }> {
  return request("POST", "/translate/text", { text, isDescription, targetLang }, { timeoutMs: 60000 });
}

// ---------------- 物品分类（docs/categories.md §4） ----------------
/**
 * 后端没有分类接口时的显式判据（404 / 405 / 501 / NOT_FOUND）。
 * 需求 §4：**不得**静默 catch 成"点了没反应"——UI 必须能区分「未加载 / 后端不支持 / 失败」。
 */
export function isCategoryApiMissing(e: unknown): boolean {
  if (e instanceof ApiError) {
    return e.status === 404 || e.status === 405 || e.status === 501 || e.code === "NOT_FOUND";
  }
  // mock 模式下 request() 会把 MockHttpError 原样抛出（不经过 ApiError），这里按形状兜一层
  const err = e as { status?: unknown; code?: unknown } | null;
  if (err && typeof err === "object") {
    const st = typeof err.status === "number" ? err.status : 0;
    return st === 404 || st === 405 || st === 501 || err.code === "NOT_FOUND";
  }
  return false;
}
/** 分类相关请求的可读错误（404 时明确说「后端未提供分类接口」）。 */
export function categoryApiMessage(e: unknown, action = tHelper("api.categoryAction")): string {
  if (isCategoryApiMissing(e)) return tHelper("api.categoryApiMissing", { action, error: describeError(e) });
  return tHelper("api.categoryApiFailed", { action, error: describeError(e) });
}

const num01 = (v: unknown, dflt: number): number => {
  const n = Number(v);
  return Number.isFinite(n) ? n : dflt;
};

/** GET /api/categories → { categories 树(含 itemCount), stats, config }。 */
export async function getCategories(): Promise<CategoriesResponse> {
  const raw = rec(await request<unknown>("GET", "/categories"));
  const stats = rec(raw.stats);
  const config = rec(raw.config);
  return {
    categories: pickArray<CategoryNode>(raw, "categories"),
    stats: {
      counts: pickArray<CategoryStatCount>(stats, "counts"),
      uncategorized: numOr(stats.uncategorized, 0),
      pending: numOr(stats.pending, 0),
      total: numOr(stats.total, 0),
      missingFiles: numOr(stats.missingFiles, 0),
    },
    config: {
      autoThreshold: num01(config.autoThreshold, 0.75),
      suggestThreshold: num01(config.suggestThreshold, 0.4),
    } as CategoryConfig,
  };
}

/** 数字映射表归一化：服务端给 { id: count }，容忍数组形状 [{id,count}] 与缺字段。 */
function countMap(x: unknown): Record<string, number> {
  const out: Record<string, number> = {};
  if (Array.isArray(x)) {
    for (const e of x) {
      const r = rec(e);
      const id = typeof r.id === "string" ? r.id : "";
      if (id) out[id] = numOr(r.count, 0);
    }
    return out;
  }
  const r = rec(x);
  for (const [k, v] of Object.entries(r)) out[k] = numOr(v, 0);
  return out;
}

/**
 * GET /api/categories/counts?<与 /api/items 相同的筛选参数> → { all, uncategorized, tops, subs }
 * 一级分类栏显示的就是这份**当前筛选下**的计数（随关键词/标签/头像/来源/状态/容器/已导入/收藏变化）。
 */
export async function getCategoryCounts(q: ItemQuery = {}, signal?: AbortSignal): Promise<CategoryCounts> {
  const raw = rec(await request<unknown>("GET", "/categories/counts" + queryString(itemFilterParams(q)), undefined, { signal }));
  return {
    all: numOr(raw.all, 0),
    uncategorized: numOr(raw.uncategorized, 0),
    tops: countMap(raw.tops),
    subs: countMap(raw.subs),
  };
}

/** GET /api/categories/:id/impact → 删除/合并前的影响面（UI 二次确认要显示的数字）。 */
export async function getCategoryImpact(id: string): Promise<CategoryImpact> {
  const raw = rec(await request<unknown>("GET", "/categories/" + encodeURIComponent(id) + "/impact"));
  return {
    items: numOr(raw.items, 0),
    direct: raw.direct === undefined ? undefined : numOr(raw.direct, 0),
    subs: numOr(raw.subs, 0),
    suggestions: numOr(raw.suggestions, 0),
    children: arr<{ id: string; name: string }>(raw.children).filter((c) => c && typeof c.id === "string"),
  };
}

/** POST /api/categories/:id/move {parentId} —— 子分类换父（ID 不变）。 */
export async function moveCategory(id: string, parentId: string): Promise<CategoryNode> {
  const raw = rec(await request<unknown>("POST", "/categories/" + encodeURIComponent(id) + "/move", { parentId }));
  return rec(raw.category) as unknown as CategoryNode;
}

/** POST /api/categories/:id/merge {intoId} —— 素材与建议迁到目标后删源（事务）。 */
export async function mergeCategory(id: string, intoId: string): Promise<{ moved: number; movedSuggestions?: number; deleted: number }> {
  const raw = rec(await request<unknown>("POST", "/categories/" + encodeURIComponent(id) + "/merge", { intoId }));
  return {
    moved: numOr(raw.moved, 0),
    movedSuggestions: raw.movedSuggestions === undefined ? undefined : numOr(raw.movedSuggestions, 0),
    deleted: numOr(raw.deleted, 0),
  };
}

/** 条目级分类端点的响应可能是裸 ItemDetail，也可能是 { item: ItemDetail }（契约写的是后者）。 */
function detailFrom(raw: unknown): ItemDetailWeb {
  const outer = rec(raw);
  const inner = rec(outer.item);
  const pick = Array.isArray(outer.images) ? outer : Array.isArray(inner.images) ? inner : outer;
  const d = pick as unknown as ItemDetailWeb;
  return { ...d, images: arr(d.images), assets: arr(d.assets), avatars: arr(d.avatars), tags: arr(d.tags) };
}

/** POST /api/items/:id/category —— categoryId=null 清除归属（source='manual'）。 */
export async function setItemCategory(id: number, body: { categoryId: string | null; subCategoryId?: string | null }): Promise<ItemDetailWeb> {
  return detailFrom(await request<unknown>("POST", "/items/" + id + "/category", body));
}
/** POST /api/items/:id/category/accept —— 采纳当前建议（source='confirmed'，清建议）。 */
export async function acceptCategorySuggestion(id: number): Promise<ItemDetailWeb> {
  return detailFrom(await request<unknown>("POST", "/items/" + id + "/category/accept", {}));
}
/** POST /api/items/:id/category/dismiss —— 忽略建议（只清建议，不动归属）。 */
export async function dismissCategorySuggestion(id: number): Promise<ItemDetailWeb> {
  return detailFrom(await request<unknown>("POST", "/items/" + id + "/category/dismiss", {}));
}
/** POST /api/items/category/batch —— mode: set(默认) | clear_sub | resuggest。 */
export async function batchSetItemCategory(body: {
  itemIds: number[];
  categoryId?: string | null;
  subCategoryId?: string | null;
  mode?: "set" | "clear_sub" | "resuggest";
}): Promise<BatchCategoryResponse> {
  const raw = rec(await request<unknown>("POST", "/items/category/batch", body));
  return {
    updated: numOr(raw.updated, 0),
    failed: arr<{ itemId: number; reason: string }>(raw.failed),
    requested: numOr(raw.requested, body.itemIds.length),
    undoId: typeof raw.undoId === "number" ? raw.undoId : null,
  };
}

export interface UndoConflict {
  table: string;
  key: Record<string, unknown>;
  reason: string;
  columns?: string[];
}
export interface UndoOperation {
  id: number;
  kind: string;
  label: string;
  created_at: string;
  status: string;
  undone_at?: string | null;
}
export function listUndoOperations(opts?: { includeUndone?: boolean }): Promise<{ operations: UndoOperation[] }> {
  const qs = opts?.includeUndone ? "?includeUndone=1" : "";
  return request("GET", "/undo" + qs);
}
export function undoOperation(
  id: number,
  mode: "strict" | "skip_conflicts" = "strict",
): Promise<{ undone: true; id: number; restored: number; skipped?: number; conflicts?: UndoConflict[] }> {
  return request("POST", "/undo/" + id, { confirm: true, mode });
}
export function redoOperation(
  id: number,
  mode: "strict" | "skip_conflicts" = "strict",
): Promise<{ redone: true; id: number; restored: number; skipped?: number; conflicts?: UndoConflict[] }> {
  return request("POST", "/undo/" + id + "/redo", { confirm: true, mode });
}
export function batchSetItemTags(body: { itemIds: number[]; tagId: number; mode: "add" | "remove" }): Promise<{ updated: number; requested: number; failed: { itemId: number; reason: string }[]; undoId?: number | null }> {
  return request("POST", "/items/tags/batch", body);
}
export function getCategoryReview(offset: number, signal?: AbortSignal): Promise<{
  total: number; offset: number; pageSize: number; rows: import("@core/categories/facets").CategoryReviewRow[];
}> {
  return request("GET", "/categories/review" + queryString({ offset }), undefined, { signal, timeoutMs: 120000 });
}

export function applyCategoryReview(choices: import("@core/categories/facets").CategoryReviewChoice[]): Promise<{ updated: number; undoId: number | null }> {
  return request("POST", "/categories/review", { choices }, { timeoutMs: 120000 });
}

/** POST /api/categories/reclassify —— 自动分类（apply=false 只出建议；onlyUncategorized 只处理未分类）。 */
export async function reclassifyCategories(body: {
  itemIds?: number[];
  onlyUncategorized?: boolean;
  apply?: boolean;
  all?: boolean;
  limit?: number;
}): Promise<ReclassifyResponse> {
  const raw = rec(await request<unknown>("POST", "/categories/reclassify", body, { timeoutMs: 120000 }));
  return {
    scanned: numOr(raw.scanned, 0),
    applied: numOr(raw.applied, 0),
    suggested: numOr(raw.suggested, 0),
    cleared: numOr(raw.cleared, 0),
    skipped: numOr(raw.skipped, 0),
    protected: numOr(raw.protected, 0),
    results: arr<ReclassifyResponse["results"][number]>(raw.results),
    undoId: typeof raw.undoId === "number" ? raw.undoId : null,
  };
}
/** PUT /api/categories/config —— 自动/建议阈值（0..1，suggest 不得高于 auto）。 */

export async function setCategoryConfig(patch: { autoThreshold?: number; suggestThreshold?: number }): Promise<CategoryConfig> {
  const raw = rec(await request<unknown>("PUT", "/categories/config", patch));
  return { autoThreshold: num01(raw.autoThreshold, 0.75), suggestThreshold: num01(raw.suggestThreshold, 0.4) };
}
/** POST /api/categories —— 新建分类（分类树管理用；UI 暂未接线）。 */
export async function createCategory(body: { id?: string; name: string; parentId?: string | null; sort?: number }): Promise<CategoryNode> {
  const raw = rec(await request<unknown>("POST", "/categories", body));
  return (rec(raw.category) as unknown as CategoryNode);
}
/** PATCH /api/categories/:id —— 改名/排序/启停/换父级。 */
export async function updateCategory(id: string, patch: { name?: string; parentId?: string | null; sort?: number; enabled?: boolean }): Promise<CategoryNode> {
  const raw = rec(await request<unknown>("PATCH", "/categories/" + encodeURIComponent(id), patch));
  return (rec(raw.category) as unknown as CategoryNode);
}
/**
 * DELETE /api/categories/:id?transferTo=<id|none> —— 素材先转移再删；系统分类 409。
 * transferTo 缺省（undefined）时不带该参数，服务端按"未分类"处理。
 */
export function deleteCategory(id: string, transferTo?: string | null): Promise<{ moved: number; movedSubs: number; deleted?: number }> {
  const q = transferTo === undefined ? "" : "?transferTo=" + encodeURIComponent(transferTo === null ? "none" : transferTo);
  return request("DELETE", "/categories/" + encodeURIComponent(id) + q);
}
export function deleteItem(id: number, opts?: { force?: boolean; permanent?: boolean }): Promise<unknown> {
  const qs = queryString({
    force: opts?.force ? "1" : undefined,
    permanent: opts?.permanent ? "1" : undefined,
  });
  return request("DELETE", "/items/" + id + qs);
}
export function restoreItem(id: number): Promise<ItemCardWeb> { return request("POST", "/items/" + id + "/restore"); }
export function batchDeleteItems(body: { itemIds: number[]; force?: boolean; permanent?: boolean }): Promise<{
  requested: number;
  deleted: number;
  failed: { itemId: number; reason: string; code?: string }[];
  undoId?: number | null;
}> {
  return request("POST", "/items/batch-delete", body);
}
export function batchRestoreItems(body: { itemIds: number[] }): Promise<{
  requested: number;
  restored: number;
  failed: { itemId: number; reason: string }[];
  undoId?: number | null;
}> {
  return request("POST", "/items/batch-restore", body);
}
export function batchSetItemUniversal(body: { itemIds: number[]; isUniversal: boolean }): Promise<{
  ok: boolean;
  requested: number;
  updated: number;
  isUniversal: boolean;
  failed: { itemId: number; reason: string }[];
  undoId?: number | null;
}> {
  return request("POST", "/items/batch-universal", body);
}
export function addImages(id: number, body: { paths?: string[]; url?: string; role?: string; origin?: string }): Promise<unknown> {
  return request("POST", "/items/" + id + "/images", body);
}
export function refreshItemImages(id: number): Promise<{ downloaded: number; added: number; failed: number }> {
  return request("POST", "/items/" + id + "/images/refresh", undefined, { timeoutMs: 180000 });
}
export function deleteImage(id: number, imageId: number): Promise<unknown> { return request("DELETE", "/items/" + id + "/images/" + imageId); }
export function setCover(id: number, imageId: number): Promise<unknown> { return request("POST", "/items/" + id + "/images/" + imageId + "/cover"); }
export function addAsset(id: number, path: string): Promise<AssetRow> { return request("POST", "/items/" + id + "/assets", { path }); }
export interface AssetRelocationCandidate {
  assetId: number;
  itemId: number;
  title: string;
  path: string;
}
export async function getAssetRelocationCandidates(assetId: number): Promise<{ candidates: AssetRelocationCandidate[]; reason?: string }> {
  const raw = rec(await request<unknown>("GET", "/assets/" + assetId + "/relocation-candidates"));
  const candidates = arr<unknown>(raw.candidates).map((value) => {
    const candidate = rec(value);
    return {
      assetId: numOr(candidate.assetId, 0), itemId: numOr(candidate.itemId, 0),
      title: String(candidate.title ?? ""), path: String(candidate.path ?? ""),
    };
  }).filter((candidate) => candidate.assetId > 0 && candidate.itemId > 0 && candidate.path !== "");
  return { candidates, reason: typeof raw.reason === "string" ? raw.reason : undefined };
}
export function relocateMissingAsset(assetId: number, body: { expectedItemId: number; expectedPath: string } & ({
  candidateId: number;
  expectedCandidatePath: string; expectedCandidateItemId: number;
} | { newPath: string })): Promise<{ ok: true }> {
  // Hashing the candidate can take longer than the normal API deadline on large or slow disks.
  return request("POST", "/assets/" + assetId + "/relocate", body, { timeoutMs: 0 });
}
export function removeMissingAsset(assetId: number, body: { expectedItemId: number; expectedPath: string }): Promise<{ ok: true }> {
  return request("POST", "/assets/" + assetId + "/remove-missing", body);
}
/**
 * POST /items/:id/assets 的 expected 强验版本（import-precheck spec §6.3/§9.1）。
 *
 * 只登记用户刚在预检卡里看过的**单个文件**（path + expected），不提交原目录；
 * 服务端在任何业务写入前重验 size/mtime（有 sha256 时强制重算）并过严格 owner 门：
 * 陈旧 → 409 details.code=PRECHECK_STALE；属于另一个条目 → 409 PATH_OWNED_BY_OTHER_ITEM。
 * 旧 addAsset(id, path) 的调用方/响应/legacy 行为保持不变。
 */
export async function addAssetWithExpected(
  id: number, path: string, expected: PrecheckExpected,
): Promise<{ added: number; assetIds: number[] }> {
  const raw = rec(await request<unknown>("POST", "/items/" + id + "/assets", { path, expected }));
  return { added: numOr(raw.added, 0), assetIds: arr<unknown>(raw.assetIds).map((x) => numOr(x, 0)) };
}
/** 套装/合集 */
export function getCollections(): Promise<{ collections: { id: number; name: string; itemCount: number }[] }> { return request("GET", "/collections"); }
export interface CollectionMember { id: number; title: string; status: ItemStatus; sourceSite: SourceSite }
/** 套装成员（用于"把套装里的其他条目合并到本条"）。 */
export function getCollection(id: number): Promise<{ id: number; itemIds: number[]; items: CollectionMember[] }> {
  return request("GET", "/collections/" + id);
}
export function createCollection(name: string, itemIds?: number[]): Promise<{ id: number; name: string; itemCount: number }> { return request("POST", "/collections", { name, itemIds }); }
/** 删掉整个套装（只删分组，不动条目本身）。 */
export function deleteCollection(id: number): Promise<unknown> { return request("DELETE", "/collections/" + id); }
export function addToCollection(id: number, itemIds: number[]): Promise<unknown> { return request("POST", "/collections/" + id + "/items", { itemIds }); }
export function removeFromCollection(id: number, itemId: number): Promise<unknown> { return request("DELETE", "/collections/" + id + "/items/" + itemId); }
/** 合并条目：把 source 的压缩包/图片/模型/标签/历史并到 target，source 进回收站 */
export function mergeItems(sourceId: number, targetId: number): Promise<unknown> { return request("POST", "/items/merge", { sourceId, targetId }); }

/** 把已有（扫库建出来的）本地条目关联到 BOOTH 商品：补元数据 + 抓图集。merge=true 时合并到已存在的同商品条目。 */
export function linkBooth(id: number, url: string, merge = false): Promise<unknown> {
  return request("POST", "/items/" + id + "/link-booth", { url, merge });
}
/** 追加标签（api.md v1.1：POST /items/:id/tags {tags}）→ ItemDetail */
export function addItemTags(id: number, tags: string[]): Promise<unknown> { return request("POST", "/items/" + id + "/tags", { tags }); }
/** 删除单个标签（api.md v1.1：DELETE /items/:id/tags/:tagId）→ ItemDetail */
export function removeItemTag(id: number, tagId: number | string): Promise<unknown> { return request("DELETE", "/items/" + id + "/tags/" + encodeURIComponent(String(tagId))); }
/** 缩略图重排（api.md v1.1：POST /items/:id/images/reorder {imageIds}）→ ItemDetail */
export function reorderImages(id: number, imageIds: number[]): Promise<unknown> { return request("POST", "/items/" + id + "/images/reorder", { imageIds }); }
export function addItemAvatars(id: number, avatarIds: number[], match: AvatarMatch): Promise<unknown> {
  return request("POST", "/items/" + id + "/avatars", { avatarIds, match });
}
export function removeItemAvatar(id: number, avatarId: number): Promise<unknown> { return request("DELETE", "/items/" + id + "/avatars/" + avatarId); }
export function acceptAvatarCandidate(
  itemId: number,
  candId: number,
): Promise<{ ok: boolean; avatarId: number; created: boolean }> {
  return request("POST", `/items/${itemId}/avatar-candidates/${candId}/accept`, {});
}
export function dismissAvatarCandidate(itemId: number, candId: number): Promise<{ ok: boolean }> {
  return request("POST", `/items/${itemId}/avatar-candidates/${candId}/dismiss`, {});
}
/** 按素材内容校正：只保留有包内证据（archive_path/unitypackage_path/filename）的适配模型。 */
export function pruneItemAvatars(id: number): Promise<{ ok: boolean; removed: { id: number; name: string; sources: string[] }[]; kept: string[]; note?: string }> {
  return request("POST", "/items/" + id + "/avatars/prune", {});
}


export async function checkUpdate(id: number): Promise<JobIdResponse> {
  return jobIdResponse(await request<unknown>("POST", "/items/" + id + "/check-update"));
}
export async function matchAvatars(id: number): Promise<JobIdResponse> {
  return jobIdResponse(await request<unknown>("POST", "/items/" + id + "/match-avatars"));
}

// ---------------- 头像 ----------------
export async function listAvatars(q?: { q?: string; ownedOnly?: boolean }): Promise<AvatarsResponse> {
  const raw = await request<unknown>("GET", "/avatars" + queryString({ q: q?.q, ownedOnly: q?.ownedOnly ? 1 : undefined }));
  return { avatars: pickArray<AvatarCard>(raw, "avatars") };
}
export async function getAvatarItems(id: number, q?: ItemQuery): Promise<ItemsResponse> {
  const raw = await request<unknown>("GET", "/avatars/" + id + queryString({ q: q?.q, ownedOnly: q?.ownedOnly ? 1 : undefined, limit: q?.limit }));
  const items = pickArray<ItemCardWeb>(raw, "items");
  return { total: numOr(rec(raw).total, items.length), items };
}
export function createAvatar(body: { name: string; aliases?: string[]; kind?: string; owned?: boolean; boothItemId?: string }): Promise<AvatarCard> {
  return request("POST", "/avatars", body);
}
export function patchAvatar(id: number, patch: Record<string, unknown>): Promise<AvatarCard> { return request("PATCH", "/avatars/" + id, patch); }
export async function listAvatarAliases(id: number): Promise<import("../types").AvatarAliasRow[]> {
  const raw = await request<unknown>("GET", "/avatars/" + id + "?limit=1");
  return arr<import("../types").AvatarAliasRow>(rec(raw).aliases);
}
export function addAlias(id: number, alias: string, lang?: string, source?: string): Promise<unknown> {
  return request("POST", "/avatars/" + id + "/aliases", { alias, lang, source });
}
export function removeAlias(id: number, aliasId: number): Promise<unknown> { return request("DELETE", "/avatars/" + id + "/aliases/" + aliasId); }

// ---------------- 资产 ----------------
export async function getAsset(id: number): Promise<AssetDetailResponse> {
  const raw = await request<AssetDetailResponse>("GET", "/assets/" + id);
  return { ...(raw as AssetDetailResponse), avatars: arr(raw?.avatars) };
}
export async function getAssetTree(id: number, opts: { nested?: string; quick?: boolean } = {}): Promise<AssetTreeResponse> {
  // root 目录只读 GET；嵌套展开是显式动作，走 POST（GET 不再解包/写临时文件）。
  const raw = opts.nested
    ? await request<AssetTreeResponse>("POST", "/assets/" + id + "/tree", { nested: opts.nested })
    : await request<AssetTreeResponse>("GET", "/assets/" + id + "/tree" + (opts.quick ? "?quick=1" : ""));
  return {
    ...(raw as AssetTreeResponse),
    entries: arr<ArchiveEntry>(raw?.entries),
    // 目录完整性：null/缺失 = 未知（旧条目），不冒充完整
    listing: (raw?.listing ?? null) as AssetTreeResponse["listing"],
  } as AssetTreeResponse;
}
export async function getUnityPackage(id: number): Promise<UnityPackageResponse> {
  const raw = await request<UnityPackageResponse>("GET", "/assets/" + id + "/unitypackage");
  const assets = arr<UnityPackageAsset>(raw?.assets);
  const byTypeRaw = rec(raw).byType;
  const byType = byTypeRaw && typeof byTypeRaw === "object" && !Array.isArray(byTypeRaw)
    ? (byTypeRaw as Record<string, number>)
    : undefined;
  const pkgs = rec(raw).packages;
  return {
    ...(raw as UnityPackageResponse), assets, total: numOr(rec(raw).total, assets.length), byType,
    packages: Array.isArray(pkgs) ? (pkgs as UnityPackageResponse["packages"]) : undefined,
    container: typeof rec(raw).container === "string" ? String(rec(raw).container) : undefined,
  };
}
export async function reindexAsset(id: number): Promise<JobIdResponse> {
  return jobIdResponse(await request<unknown>("POST", "/assets/" + id + "/reindex"));
}
export async function extractAssetTemp(
  id: number,
  opts: { entryPrefix?: string; nested?: string } = {},
): Promise<{ ok: true; dir: string; files: number; bytes: number; reused: boolean }> {
  return await request("POST", "/assets/" + id + "/extract-temp", opts);
}

export interface EntryPreview { contentType: string; url: string | null; text: string | null; bytes?: number }

/** 从压缩包内直读单文件（图片 → objectURL；文本 → 前 64KB 文本）。 */
export async function readEntry(
  assetId: number,
  path: string,
  opts?: { package?: string; guid?: string; nested?: string },
): Promise<EntryPreview> {
  const params = new URLSearchParams({ path });
  if (opts?.package) params.set("package", opts.package);
  if (opts?.guid) params.set("guid", opts.guid);
  if (opts?.nested) params.set("nested", opts.nested);
  const q = "?" + params.toString();
  if (apiMode() === "mock") {
    const r = mockEntry(assetId, path);
    return { contentType: r.contentType, url: r.dataUrl, text: r.text };
  }
  const t = timeoutSignal(20000);
  try {
    const res = await fetch(API_BASE + "/assets/" + assetId + "/entry" + q, { signal: t.signal });
    if (!res.ok) {
      throw await readHttpError(res, tHelper("api.readEntryFailed", { status: res.status }), res.status === 404 ? "NOT_FOUND" : "INVALID_INPUT");
    }
    const ct = res.headers.get("content-type") ?? "application/octet-stream";
    if (ct.startsWith("image/")) {
      const blob = await res.blob();
      return { contentType: ct, url: URL.createObjectURL(blob), text: null, bytes: blob.size };
    }
    const buf = await res.arrayBuffer();
    const text = new TextDecoder("utf-8", { fatal: false }).decode(buf.slice(0, 65536));
    return { contentType: ct, url: null, text, bytes: buf.byteLength };
  } catch (e) {
    if (e instanceof ApiError) throw e;
    const r = mockEntry(assetId, path);
    return { contentType: r.contentType, url: r.dataUrl, text: r.text };
  } finally {
    t.cancel();
  }
}

export type VersionLinkRelation = VersionLink["relation"];
export type VersionLinkBasis = VersionLink["basis"];
export type VersionLinkState = VersionLink["state"];

/** GET /api/items/:id/version-links —— 纯读；state 筛选 + 分页。 */
export async function listVersionLinks(itemId: number, q: { state?: VersionLinkState; limit?: number; offset?: number } = {}): Promise<{ itemId: number; total: number; links: VersionLink[] }> {
  const raw = rec(await request<unknown>("GET", "/items/" + itemId + "/version-links" + queryString({ state: q.state, limit: q.limit, offset: q.offset })));
  return { itemId: numOr(raw.itemId, itemId), total: numOr(raw.total, 0), links: arr<VersionLink>(raw.links) };
}

export interface VersionDiffReport {
  itemId: number; generatedAt: string;
  a: { assetId: number; path: string; size: number; sha256: string | null; signature: unknown };
  b: { assetId: number; path: string; size: number; sha256: string | null; signature: unknown };
  content: null | { kind: "unavailable"; reason: string } | { kind: "signature"; sameFileHash: boolean | null; sameStructure: boolean | null; sameGuidSet: boolean | null; note: string }
    | { kind: "archive"; containerA: string; containerB: string; truncatedA: boolean; truncatedB: boolean; limitedA: unknown; limitedB: unknown; passwordProtectedA: boolean; passwordProtectedB: boolean;
      counts: { a: number; b: number; added: number; removed: number; sizeChanged: number; samePath: number; contentChanged: number; sameContent: number; unknownContent: number;
        byCategory: Record<"material" | "texture" | "model", { changed: number; same: number; unknown: number }> };
      hashLimits: { maxEntries: number; maxEntryBytes: number; totalSourceBytes: number; entriesHashed: number; bytesHashed: number; budgetExceeded: boolean };
      nestedPackages: unknown[]; entries: { path: string; category: "material" | "texture" | "model" | null; nestedPackage: boolean; state: string; sizeA: number | null; sizeB: number | null; contentChanged: boolean | null; contentHashStatus: string }[] }
    | { kind: "unitypackage"; truncated: boolean; limitedA: unknown; limitedB: unknown; counts: { a: number; b: number; added: number; removed: number; pathChanged: number; samePath: number; contentChanged: number; sameContent: number; unknownContent: number; byType: Record<string, { added: number; removed: number; contentChanged: number }> }; entries: { guid: string; state: string; aPath: string | null; bPath: string | null; aType: string | null; bType: string | null; aSize: number | null; bSize: number | null; aContentSha256: string | null; bContentSha256: string | null; contentChanged: boolean | null }[] };
}
export function getVersionDiff(itemId: number, assetAId: number, assetBId: number): Promise<VersionDiffReport> {
  return request("GET", "/items/" + itemId + "/version-diff" + queryString({ assetAId, assetBId }), undefined, { timeoutMs: 120000 });
}

/** POST /api/items/:id/version-links —— 建候选（人工声明，不冒充 proven）。 */
export async function createVersionLink(itemId: number, body: {
  assetAId: number; assetBId: number; relation: VersionLinkRelation; basis?: VersionLinkBasis; evidence?: unknown;
}): Promise<VersionLink> {
  return request<VersionLink>("POST", "/items/" + itemId + "/version-links", body);
}

/** PATCH /api/items/:id/version-links/:linkId —— 确认/更正/撤销；expectedVersion 必填（CAS）。 */
export async function patchVersionLink(itemId: number, linkId: number, body: {
  relation?: VersionLinkRelation; state?: VersionLinkState; expectedVersion: number;
}): Promise<VersionLink> {
  return request<VersionLink>("PATCH", "/items/" + itemId + "/version-links/" + linkId, body);
}

/** DELETE /api/items/:id/version-links/:linkId —— 删除记录（审计留痕）。 */
export async function deleteVersionLink(itemId: number, linkId: number): Promise<{ deleted: boolean }> {
  const raw = rec(await request<unknown>("DELETE", "/items/" + itemId + "/version-links/" + linkId));
  return { deleted: raw.deleted === true };
}

export async function listTags(): Promise<TagsResponse> {
  const raw = pickArray<TagListRow>(await request<unknown>("GET", "/tags"), "tags");
  return {
    tags: raw.map((t) => ({
      id: numOr(t.id, 0),
      name: typeof t.name === "string" ? t.name : String(t.name ?? ""),
      namespace: typeof t.namespace === "string" ? t.namespace : null,
      color: typeof t.color === "string" ? t.color : null,
      sort: numOr(t.sort, 0),
      itemCount: t.itemCount === undefined ? undefined : numOr(t.itemCount, 0),
    })),
  };
}
/** POST /api/tags {name,color?} —— 幂等：同名（同一 namespace）直接返回已存在的那个。 */
export async function createTag(body: { name: string; color?: string | null; namespace?: string | null }): Promise<TagListRow> {
  const raw = rec(await request<unknown>("POST", "/tags", body));
  const tag = rec(raw.tag ?? raw);
  return {
    id: numOr(tag.id, 0), name: String(tag.name ?? body.name),
    namespace: typeof tag.namespace === "string" ? tag.namespace : null,
    color: typeof tag.color === "string" ? tag.color : null, sort: numOr(tag.sort, 0),
    itemCount: tag.itemCount === undefined ? undefined : numOr(tag.itemCount, 0),
  };
}
/** PATCH /api/tags/:id {name?,color?} —— 素材关联按 id 跟随，改名不丢关联。 */
export async function updateTag(id: number, patch: { name?: string; color?: string | null }): Promise<TagListRow> {
  const raw = rec(await request<unknown>("PATCH", "/tags/" + id, patch));
  const tag = rec(raw.tag ?? raw);
  return {
    id: numOr(tag.id, id), name: String(tag.name ?? ""),
    namespace: typeof tag.namespace === "string" ? tag.namespace : null,
    color: typeof tag.color === "string" ? tag.color : null, sort: numOr(tag.sort, 0),
    itemCount: tag.itemCount === undefined ? undefined : numOr(tag.itemCount, 0),
  };
}
/** DELETE /api/tags/:id → { removed }（同时删 item_tags 关联；不删素材、不删文件）。 */
export async function deleteTag(id: number): Promise<{ removed: number }> {
  const raw = rec(await request<unknown>("DELETE", "/tags/" + id));
  return { removed: numOr(raw.removed, 0) };
}
export function getStats(): Promise<StatsResponse> { return request("GET", "/stats"); }

// ---------------- 疑似重复 ----------------
/**
 * 后端契约（已冻结）：
 *   GET  /items/:id/duplicates?min&limit → { itemId, min, matches }
 *   GET  /duplicates?min&limit           → { min, groups }
 *   POST /duplicates/recompute           → { scanned, updated }
 * 后端可能还没上线（mock 模式下这些路由一律 404），故全部字段做归一化 + 调用方负责静默兜底。
 */
const DUP_LEVELS: DuplicateLevel[] = ["exact", "same-content", "near"];

function dupLevel(x: unknown): DuplicateLevel {
  return typeof x === "string" && (DUP_LEVELS as string[]).includes(x) ? (x as DuplicateLevel) : "near";
}
function dupStr(x: unknown): string { return typeof x === "string" ? x : ""; }
function dupStrOrNull(x: unknown): string | null { return typeof x === "string" && x ? x : null; }

function dupFiles(x: unknown): DuplicateFileDiff[] {
  return arr<unknown>(x).map((e) => {
    const er = rec(e);
    return { path: dupStr(er.path), size: numOr(er.size, 0) };
  });
}
function dupDiff(x: unknown): DuplicateDiff {
  const r = rec(x);
  return { added: dupFiles(r.added), removed: dupFiles(r.removed), changed: dupFiles(r.changed) };
}
function dupMatch(x: unknown): DuplicateMatch {
  const r = rec(x);
  return {
    otherAssetId: numOr(r.otherAssetId, 0),
    otherItemId: numOr(r.otherItemId, 0),
    otherTitle: dupStr(r.otherTitle),
    otherPath: dupStr(r.otherPath),
    otherVersionKey: dupStrOrNull(r.otherVersionKey),
    similarity: numOr(r.similarity, 0),
    level: dupLevel(r.level),
    reason: dupStr(r.reason),
    diff: dupDiff(r.diff),
  };
}
function dupGroupItem(x: unknown): DuplicateGroupItem {
  const r = rec(x);
  return {
    itemId: numOr(r.itemId, 0),
    title: dupStr(r.title),
    assetId: numOr(r.assetId, 0),
    path: dupStr(r.path),
    size: numOr(r.size, 0),
    versionKey: dupStrOrNull(r.versionKey),
  };
}

/** 某个条目在库里的疑似重复（min 默认服务端 0.9）。 */
export async function getItemDuplicates(itemId: number, min?: number): Promise<ItemDuplicatesResponse> {
  const raw = await request<unknown>("GET", "/items/" + itemId + "/duplicates" + queryString({ min }));
  const r = rec(raw);
  return {
    itemId: numOr(r.itemId, itemId),
    min: numOr(r.min, min ?? 0.9),
    matches: pickArray<unknown>(raw, "matches").map(dupMatch),
  };
}

/** 库级重复组（跨条目的疑似重复聚类）。 */
export async function getDuplicateGroups(min?: number, limit = 100, includeSameItem = false): Promise<DuplicateGroupsResponse> {
  const raw = await request<unknown>("GET", "/duplicates" + queryString({ min, limit, includeSameItem: includeSameItem ? 1 : undefined }));
  const r = rec(raw);
  const groups: DuplicateGroup[] = pickArray<unknown>(raw, "groups").map((g) => {
    const gr = rec(g);
    return {
      key: dupStr(gr.key),
      similarity: numOr(gr.similarity, 0),
      kind: gr.kind === "exact-file" || gr.kind === "similar-content" || gr.kind === "similar-image" || gr.kind === "booth-version" ? gr.kind : undefined,
      items: pickArray<unknown>(g, "items").map(dupGroupItem),
    };
  });
  return { min: numOr(r.min, min ?? 0.9), groups };
}

export function getSimilarImageGroups(options: { min?: number; limit?: number; offset?: number } = {}): Promise<{
  groups: DuplicateGroup[];
  scanned: number;
  candidates: number;
  offset: number;
  nextOffset: number | null;
  min: number;
}> {
  return request("GET", "/duplicates/images" + queryString(options), undefined, { timeoutMs: 60000 });
}

function relLevel(x: unknown): RelatedLevel { return x === "same-product" ? "same-product" : "likely"; }
function relatedMatch(x: unknown): RelatedMatch {
  const r = rec(x);
  return {
    itemId: numOr(r.itemId, 0),
    title: dupStr(r.title),
    score: numOr(r.score, 0),
    level: relLevel(r.level),
    shared: arr<unknown>(r.shared).map((s) => String(s)).filter(Boolean),
    reason: dupStr(r.reason),
    assetCount: numOr(r.assetCount, 0),
    imageCount: numOr(r.imageCount, 0),
  };
}

/**
 * 疑似同商品（模型包 / 材质包 / DLC 分开打包）：后端端点不存在（mock/旧版）或请求失败时由调用方静默。
 */
export async function getRelatedItems(itemId: number, min?: number): Promise<ItemRelatedResponse> {
  const raw = await request<unknown>("GET", "/items/" + itemId + "/related" + queryString({ min }));
  const r = rec(raw);
  return {
    itemId: numOr(r.itemId, itemId),
    min: numOr(r.min, min ?? 0.6),
    matches: pickArray<unknown>(raw, "matches").map(relatedMatch),
  };
}

/** 重算全部资产的重复签名（可能很慢，给 120s 超时）。 */
export async function recomputeSignatures(): Promise<RecomputeResponse> {
  const raw = await request<unknown>("POST", "/duplicates/recompute", undefined, { timeoutMs: 120000 });
  const r = rec(raw);
  return { scanned: numOr(r.scanned, 0), updated: numOr(r.updated, 0) };
}

export type { ArchiveEntry, AssetRow, BoothItemMeta, ContainerKind, ItemStatus, JobRow, LibraryRootRow, RootMode, SourceSite, TagRow };

// ---------- 条目设为模型本体（SALT 首次确认；契约 salt-approval-and-contract.md） ----------
// 新建与复用是两个互斥请求体：复用只带 existingAvatarId，绝不混传 name/aliases，也不用 force。

export interface RegisterAvatarNewBody {
  name: string;
  aliases?: string[];
  owned: boolean;
}

export interface RegisterAvatarReuseBody {
  existingAvatarId: number;
  owned: boolean;
}

export interface RegisterAvatarResult {
  avatarId: number;
  created: boolean;
}

export function registerAvatar(
  itemId: number,
  body: RegisterAvatarNewBody | RegisterAvatarReuseBody,
): Promise<RegisterAvatarResult> {
  return request("POST", "/items/" + itemId + "/register-avatar", body);
}

export interface AvatarConflict {
  code: "AVATAR_NAME_CONFLICT" | "AVATAR_ALIAS_CONFLICT";
  avatarId: number;
  avatarName: string;
}

/**
 * 409 冲突识别：只认 details.code 为两种 AVATAR_*_CONFLICT 且带合法 avatarId/avatarName 的响应。
 * 其它错误（400/404/500/普通 409）返回 null —— 调用方据此决定「提示复用」还是「普通报错」。
 */
export function avatarConflictOf(e: unknown): AvatarConflict | null {
  if (!(e instanceof ApiError) || e.status !== 409) return null;
  const d = e.details as { code?: unknown; avatarId?: unknown; avatarName?: unknown } | undefined;
  if (!d || typeof d !== "object") return null;
  const code = d.code;
  if (code !== "AVATAR_NAME_CONFLICT" && code !== "AVATAR_ALIAS_CONFLICT") return null;
  const avatarId = Number(d.avatarId);
  if (!Number.isInteger(avatarId) || avatarId <= 0) return null;
  if (typeof d.avatarName !== "string" || d.avatarName === "") return null;
  return { code, avatarId, avatarName: d.avatarName };
}

// ---------- BOOTH 更正（frozen-interface-B1.md；只新更正模式，不动旧 link-booth/PATCH） ----------
// DTO 按冻结接口自定义在本文件（不改 types.ts）；错误 details 由既有 request 原样透传。

export interface BoothCorrectionBinding {
  sourceSite: SourceSite | null;
  sourceItemId: string | null;
  sourceUrl: string | null;
  canonicalUrl: string | null;
  sourceGone: boolean;
}

export interface BoothCorrectionTarget {
  itemId: string;
  url: string;
  canonicalUrl: string;
  title: string;
  shop: { name: string; subdomain: string } | null;
  priceText: string | null;
  priceYen: number | null;
  publishedAt: string | null;
  isAdult: boolean;
  category: { name: string; parent: string | null } | null;
  tags: string[];
  imageCount: number;
  fileCount: number;
}

export interface BoothCorrectionPreview {
  itemId: number;
  current: BoothCorrectionBinding;
  target: BoothCorrectionTarget;
  willChange: string[];
  willPreserve: string[];
  conflict: null | { itemId: number; title: string };
}

export interface BoothCorrectionConfirmBody {
  url: string;
  expectedSourceSite: SourceSite | null;
  expectedSourceItemId: string | null;
  expectedSourceUrl: string | null;
  expectedTargetItemId: string;
  confirm: true;
}

export interface BoothCorrectionConfirmResult {
  changed: boolean;
  itemId: number;
  previousBinding: BoothCorrectionBinding;
  currentBinding: BoothCorrectionBinding;
  item: ItemDetailWeb;
}

export function boothCorrectionPreview(itemId: number, url: string): Promise<BoothCorrectionPreview> {
  return request("POST", "/items/" + itemId + "/booth-correction/preview", { url }, { timeoutMs: 30000 });
}

export function boothCorrectionConfirm(itemId: number, body: BoothCorrectionConfirmBody): Promise<BoothCorrectionConfirmResult> {
  return request("POST", "/items/" + itemId + "/booth-correction/confirm", body, { timeoutMs: 30000 });
}

export interface AiClassifyResult {
  itemId: number;
  categoryId: string | null;
  subCategoryId: string | null;
  confidence: number;
  reason: string;
  applied: boolean;
  suggested: boolean;
  protected: boolean;
  isUniversal: boolean | null;
  avatarsLinked: number;
  candidatesAdded: number;
  undoId?: number | null;
}

export const aiClassifyItem = (id: number, body: { apply?: boolean } = {}) =>
  request<AiClassifyResult>("POST", `/items/${id}/ai-classify`, body, { timeoutMs: 75000 });

export const startAiClassifyBatch = (body: { itemIds?: number[]; onlyUncategorized?: boolean; apply?: boolean; limit?: number } = {}) =>
  request<{ ok: boolean; jobId: number | null; pendingCount?: number; reused?: boolean }>("POST", "/items/ai-classify/batch", body);

export interface AiBoothCandidate {
  boothItemId: string;
  url: string;
  title: string;
  shopName: string | null;
  price: string | null;
  thumbnailUrl: string | null;
  score: number;
  source: string;
  reason: string;
}

export interface AiFindBoothResult {
  itemId: number;
  queries: string[];
  localSignalIds: string[];
  candidates: AiBoothCandidate[];
}

export const aiFindBoothItem = (id: number) =>
  request<AiFindBoothResult>("POST", `/items/${id}/ai-find-booth`, {}, { timeoutMs: 75000 });
