import type { FastifyInstance, FastifyReply } from "fastify";
import { readFileSync, statSync } from "node:fs";
import { extname } from "node:path";
import { AppError, normKey } from "../../../../../packages/core/src/contracts";
import { normalizePath } from "../../../../../packages/core/src/pathnorm";
import { productKeysOf, relateItems } from "../../../../../packages/core/src/related";
import { BoothClient, parseBoothUrl } from "../../../../../packages/core/src/source/booth";
import type { ItemQuery, Repo } from "../../db/repo";
import { importBoothUrl, refreshBoothImages } from "../../services/booth";
import { applyCategoryEvidence, suggestTagsFor } from "../../services/categories";
import { findDuplicatesForItem, listDuplicateGroups, recomputeSignatures } from "../../services/dedupe";
import { verifyExpectedOrThrow } from "../../services/import-files";
import { scanItemAssets } from "../../services/item-asset-scan";
import { matchItem } from "../../services/match";
import type { MediaStore } from "../../services/media";
import { registerAssets, walkCandidates } from "../../services/scan";
import type { SearchReader } from "../../services/search-reader";
import { itemDependencyReport } from "../../services/unity-dependencies";
import { toInt } from "../../util";
import { fail } from "../routes";

const IMAGE_EXT = new Set([".png", ".jpg", ".jpeg", ".webp", ".gif", ".bmp"]);

/** 触发分类重跑的元数据字段（§5-4）：只有"分类证据用得到"的字段变了才重跑，纯 UI 开关不算。 */
const CATEGORY_TRIGGER_FIELDS = [
  "title", "title_ja", "titleJa", "description",
  "category_name", "categoryName", "category_parent", "categoryParent",
  "shop_name", "shopName", "author",
] as const;

export interface ItemRouteDeps {
  repo: Repo;
  media: MediaStore;
  booth: BoothClient;
  log: (m: string) => void;
  readSearch: (task: Parameters<SearchReader["read"]>[0], reply: FastifyReply) => Promise<unknown>;
  parseItemQuery: (q: any) => ItemQuery;
}

export function registerItemRoutes(app: FastifyInstance, deps: ItemRouteDeps): void {
  const { repo, media, booth, readSearch, parseItemQuery } = deps;
  const itemAssetScans = new Map<number, ReturnType<typeof scanItemAssets>>();
  const boothImageRefreshes = new Map<number, ReturnType<typeof refreshBoothImages>>();

  app.get("/api/items", async (req, reply) => {
    try {
      return await readSearch({ kind: "items", query: parseItemQuery(req.query) }, reply);
    } catch (e) { return fail(reply, e); }
  });

  app.get("/api/items/:id", async (req, reply) => {
    try {
      const d = repo.getItem(toInt((req.params as any).id, 0));
      if (!d) return reply.status(404).send({ error: { code: "NOT_FOUND", message: "条目不存在" } });
      return { ...d, updates: repo.listUpdates(d.id), suggestedTags: suggestTagsFor(repo, d.id, 6, d) };
    } catch (e) { return fail(reply, e); }
  });

  app.post("/api/items", async (req, reply) => {
    try {
      const b = req.body as any;
      if (!b?.title) return reply.status(400).send({ error: { code: "INVALID_INPUT", message: "title 必填" } });
      let sourceSite: any = "local"; let sourceItemId: string | null = null;
      if (b.sourceUrl) { const p = parseBoothUrl(String(b.sourceUrl)); if (p) { sourceSite = "booth"; sourceItemId = p.itemId; } }
      const created = repo.createItem({ title: String(b.title), source_site: sourceSite, source_item_id: sourceItemId, source_url: b.sourceUrl ?? null, notes: b.notes ?? null, status: b.status ?? (sourceItemId ? "active" : "inbox") });
      try { applyCategoryEvidence(repo, created.id, { log: deps.log }); }
      catch (e) { deps.log("category: POST item " + created.id + " 分类失败（已忽略）: " + String((e as any)?.message ?? e)); }
      return repo.getItem(created.id) ?? created;
    } catch (e) { return fail(reply, e); }
  });

  function updateItemWithTrashCheck(id: number, patch: Parameters<Repo["updateItem"]>[1], opts?: { force?: boolean }) {
    if (patch.status !== "trashed") return repo.updateItem(id, patch);
    return repo.connection.transaction(() => {
      const item = repo.itemRow(id);
      if (!item) throw new AppError("NOT_FOUND", "条目不存在", 404);
      if (item.status !== "trashed" && !opts?.force) {
        const usage = itemDependencyReport(repo, id);
        if (usage.projectRefs.length || usage.projectImports.length || usage.loadouts.length) {
          throw new AppError("CONFLICT", "此素材有工程或 Avatar 搭配记录，请先检查条目的「素材依赖」", 409, { code: "ITEM_HAS_DEPENDENCIES" });
        }
      }
      return repo.updateItem(id, patch);
    }).immediate();
  }

  function purgeItemWithChecks(id: number, opts?: { force?: boolean; notTrashedMessage?: string }) {
    return repo.connection.transaction(() => {
      const row = repo.itemRow(id);
      if (!row) throw new AppError("NOT_FOUND", "条目不存在", 404);
      if (row.status !== "trashed" && !opts?.force) {
        throw new AppError("CONFLICT", opts?.notTrashedMessage ?? "请先将素材移入回收站，再执行彻底删除", 409, { code: "NOT_TRASHED" });
      }
      if (!opts?.force) {
        const usage = itemDependencyReport(repo, id);
        if (usage.projectRefs.length || usage.projectImports.length || usage.loadouts.length) {
          throw new AppError("CONFLICT", "此素材有工程或 Avatar 搭配记录，请先检查条目的「素材依赖」", 409, { code: "ITEM_HAS_DEPENDENCIES" });
        }
      }
      return repo.purgeItem(id);
    }).immediate();
  }

  function parseBatchItemIds(raw: unknown): number[] {
    if (!Array.isArray(raw) || raw.length === 0 || raw.length > 500) {
      throw new AppError("INVALID_INPUT", "itemIds 需为 1..500 个有效条目编号", 400);
    }
    const ids: number[] = [];
    const seen = new Set<number>();
    for (const v of raw) {
      const n = Number(v);
      if (!Number.isInteger(n) || n <= 0) throw new AppError("INVALID_INPUT", "itemIds 含无效条目编号", 400);
      if (!seen.has(n)) { seen.add(n); ids.push(n); }
    }
    return ids;
  }

  app.post("/api/items/batch-delete", async (req, reply) => {
    try {
      const b = (req.body ?? {}) as { itemIds?: unknown; force?: unknown; permanent?: unknown };
      const ids = parseBatchItemIds(b.itemIds);
      const force = b.force === true;
      const permanent = b.permanent === true;
      let deleted = 0;
      const failed: { itemId: number; reason: string; code?: string }[] = [];
      for (const id of ids) {
        try {
          if (permanent) {
            purgeItemWithChecks(id, { force, notTrashedMessage: "仅允许彻底删除回收站中的素材（或显式强制删除）" });
          } else {
            updateItemWithTrashCheck(id, { status: "trashed" }, { force });
          }
          deleted++;
        } catch (e) {
          const ae = e instanceof AppError ? e : null;
          failed.push({
            itemId: id,
            reason: ae ? ae.message : String((e as Error)?.message ?? e),
            ...(ae?.details?.code ? { code: String(ae.details.code) } : {}),
          });
        }
      }
      return { requested: ids.length, deleted, failed };
    } catch (e) { return fail(reply, e); }
  });

  app.post("/api/items/batch-restore", async (req, reply) => {
    try {
      const b = (req.body ?? {}) as { itemIds?: unknown };
      const ids = parseBatchItemIds(b.itemIds);
      let restored = 0;
      const failed: { itemId: number; reason: string; code?: string }[] = [];
      for (const id of ids) {
        try {
          const row = repo.itemRow(id);
          if (!row) throw new AppError("NOT_FOUND", "条目不存在", 404);
          if (row.status !== "trashed") {
            throw new AppError("CONFLICT", "仅允许恢复回收站中的素材", 409, { code: "NOT_TRASHED" });
          }
          repo.updateItem(id, { status: "active" });
          restored++;
        } catch (e) {
          const ae = e instanceof AppError ? e : null;
          failed.push({
            itemId: id,
            reason: ae ? ae.message : String((e as Error)?.message ?? e),
            ...(ae?.details?.code ? { code: String(ae.details.code) } : {}),
          });
        }
      }
      return { requested: ids.length, restored, failed };
    } catch (e) { return fail(reply, e); }
  });

  app.patch("/api/items/:id", async (req, reply) => {
    try {
      const id = toInt((req.params as any).id, 0);
      const body = (req.body ?? {}) as any;
      const tags = Array.isArray(body.tags) ? body.tags.map(String) : null;
      const patch = { ...body };
      delete patch.tags;
      if (Object.keys(patch).length > 0) updateItemWithTrashCheck(id, patch);
      if (tags) repo.setItemTags(id, tags, "manual");
      if (CATEGORY_TRIGGER_FIELDS.some((k) => (body as any)[k] !== undefined)) {
        try { applyCategoryEvidence(repo, id, { log: deps.log }); }
        catch (e) { deps.log("category: PATCH item " + id + " 分类失败（已忽略）: " + String((e as any)?.message ?? e)); }
      }
      return repo.getItem(id);
    } catch (e) { return fail(reply, e); }
  });

  app.post("/api/items/:id/tags", async (req, reply) => {
    try {
      const id = toInt((req.params as any).id, 0);
      const names = ((req.body as any)?.tags ?? []).map(String);
      repo.attachTags(id, names, "manual");
      return repo.getItem(id);
    } catch (e) { return fail(reply, e); }
  });

  app.delete("/api/items/:id/tags/:tagId", async (req, reply) => {
    try {
      const id = toInt((req.params as any).id, 0);
      const tagId = toInt((req.params as any).tagId, 0);
      if (!repo.itemRow(id)) return reply.status(404).send({ error: { code: "NOT_FOUND", message: "条目不存在" } });
      repo.removeItemTag(id, tagId);
      return repo.getItem(id);
    } catch (e) { return fail(reply, e); }
  });

  app.post("/api/items/:id/images/reorder", async (req, reply) => {
    try {
      const id = toInt((req.params as any).id, 0);
      const ids = ((req.body as any)?.imageIds ?? []).map((n: any) => toInt(n, 0)).filter(Boolean);
      repo.reorderImages(id, ids);
      return repo.getItem(id);
    } catch (e) { return fail(reply, e); }
  });

  app.delete("/api/items/:id", async (req, reply) => {
    try {
      const id = toInt((req.params as any).id, 0);
      const q = (req.query ?? {}) as { force?: string; permanent?: string };
      const force = q.force === "1" || q.force === "true";
      const permanent = q.permanent === "1" || q.permanent === "true";
      if (permanent) {
        return purgeItemWithChecks(id, { force });
      }
      return updateItemWithTrashCheck(id, { status: "trashed" }, { force });
    }
    catch (e) { return fail(reply, e); }
  });

  app.post("/api/items/:id/restore", async (req, reply) => {
    try {
      const id = toInt((req.params as any).id, 0);
      const row = repo.itemRow(id);
      if (!row) throw new AppError("NOT_FOUND", "条目不存在", 404);
      if (row.status !== "trashed") {
        throw new AppError("CONFLICT", "仅允许恢复回收站中的素材", 409, { code: "NOT_TRASHED" });
      }
      return repo.updateItem(id, { status: "active" });
    }
    catch (e) { return fail(reply, e); }
  });

  app.post("/api/items/:id/images", async (req, reply) => {
    try {
      const itemId = toInt((req.params as any).id, 0);
      const b = (req.body ?? {}) as any;
      const added = [];
      if (Array.isArray(b.paths)) {
        for (const p of b.paths) {
          const st = statSync(String(p));
          if (!st.isFile()) continue;
          const ext = extname(String(p)).toLowerCase();
          if (!IMAGE_EXT.has(ext) && !IMAGE_EXT.has("." + ext)) continue;
          const saved = await media.saveImage(itemId, readFileSync(String(p)), ext.slice(1));
          added.push(repo.addImage(itemId, { role: "user", origin: "user", file_path: saved.filePath, thumb_path: saved.thumbPath, width: saved.width, height: saved.height, bytes: saved.bytes, sha256: saved.sha256 }));
        }
      }
      if (b.url) {
        const r = await booth.fetchImage(String(b.url));
        const saved = await media.saveImage(itemId, r.bytes, "jpg");
        added.push(repo.addImage(itemId, { role: "user", origin: "user", source_url: String(b.url), file_path: saved.filePath, thumb_path: saved.thumbPath, width: saved.width, height: saved.height, bytes: saved.bytes, sha256: saved.sha256 }));
      }
      if (added.length > 0 && b.setCover !== false) repo.setCover(itemId, added[0]!.id);
      return added;
    } catch (e) { return fail(reply, e); }
  });

  app.post<{ Params: { id: string } }>("/api/items/:id/images/refresh", async (req, reply) => {
    const id = toInt(req.params.id, 0);
    try {
      let pending = boothImageRefreshes.get(id);
      if (!pending) {
        pending = refreshBoothImages(repo, media, booth, id).finally(() => boothImageRefreshes.delete(id));
        boothImageRefreshes.set(id, pending);
      }
      return await pending;
    } catch (e) { return fail(reply, e); }
  });

  app.delete("/api/items/:id/images/:imageId", async (req, reply) => {
    try { repo.deleteImage(toInt((req.params as any).id, 0), toInt((req.params as any).imageId, 0)); return { ok: true }; }
    catch (e) { return fail(reply, e); }
  });

  app.post("/api/items/:id/images/:imageId/cover", async (req, reply) => {
    try { repo.setCover(toInt((req.params as any).id, 0), toInt((req.params as any).imageId, 0)); return repo.getItem(toInt((req.params as any).id, 0)); }
    catch (e) { return fail(reply, e); }
  });

  app.post("/api/items/:id/assets", async (req, reply) => {
    try {
      const itemId = toInt((req.params as any).id, 0);
      const p = String((req.body as any)?.path ?? "");
      if (!p) return reply.status(400).send({ error: { code: "INVALID_INPUT", message: "path 必填" } });
      await verifyExpectedOrThrow({ repo }, itemId, p, (req.body as any)?.expected);
      const st = statSync(p);
      const rootRow = repo.listRoots()[0] ?? repo.ensureRoot(p, "index_in_place");
      const added: number[] = [];
      if (st.isDirectory()) {
        const stats = await walkCandidates(p, { maxDepth: 4 });
        for (const f of stats.filesOut) { const r = registerAssets(repo, (rootRow as any).id, p, itemId, f, "manual"); if (r.created) added.push(r.id); }
      } else {
        const container = (extname(p).slice(1).toLowerCase() || "file") as any;
        const r = repo.upsertAsset({ item_id: itemId, kind: container === "unitypackage" ? "unitypackage" : "archive", container, path: p, path_norm: normalizePath(p), root_id: (rootRow as any).id, size: st.size, mtime: st.mtime.toISOString(), discovered_by: "manual" });
        if (r.created) added.push(r.asset.id);
      }
      for (const id of added) repo.createJob("reindex", itemId, { assetId: id }, 5);
      return { added: added.length, assetIds: added };
    } catch (e) { return fail(reply, e); }
  });

  app.post("/api/items/:id/assets/scan", async (req, reply) => {
    const { id } = req.params as { id: string };
    const itemId = Number(id);
    if (!/^\d+$/.test(id) || !Number.isSafeInteger(itemId) || itemId < 1) {
      return reply.status(400).send({ error: { code: "INVALID_INPUT", message: "素材条目 ID 无效" } });
    }
    try {
      let scan = itemAssetScans.get(itemId);
      if (!scan) {
        scan = scanItemAssets(repo, itemId).finally(() => { itemAssetScans.delete(itemId); });
        itemAssetScans.set(itemId, scan);
      }
      return await scan;
    } catch (e) { return fail(reply, e); }
  });

  app.post("/api/items/:id/avatars", async (req, reply) => {
    try {
      const itemId = toInt((req.params as any).id, 0);
      const b = (req.body ?? {}) as any;
      const ids = (b.avatarIds ?? []).map((n: any) => toInt(n, NaN)).filter((n: number) => Number.isFinite(n));
      repo.setItemAvatars(itemId, ids, "manual", b.match ?? "any", 1);
      return repo.listItemAvatars(itemId);
    } catch (e) { return fail(reply, e); }
  });

  app.post("/api/items/:id/avatars/prune", async (req, reply) => {
    try {
      const itemId = toInt((req.params as any).id, 0);
      if (!repo.getItem(itemId)) return reply.status(404).send({ error: { code: "NOT_FOUND", message: "条目不存在" } });
      const FILE_SOURCES = ["archive_path", "unitypackage_path", "filename"];
      const rows = repo.listItemAvatars(itemId) as any[];
      const parsed = rows.map((a) => {
        let sources: string[] = [];
        try { const j = JSON.parse(String(a.evidence ?? "")); if (Array.isArray(j.sources)) sources = j.sources.map((s: any) => String(s)); } catch { /* 证据不是 JSON 就没有 sources */ }
        return { id: Number(a.avatar_id), name: String(a.name ?? ""), sources, fileEvidence: sources.some((s) => FILE_SOURCES.includes(s)) };
      });
      if (!parsed.some((p) => p.fileEvidence)) {
        return { ok: true, removed: [], kept: parsed.map((p) => p.name), note: "没有任何适配模型有包内证据，无从校正（先跑一次重跑头像匹配）" };
      }
      const drop = parsed.filter((p) => !p.fileEvidence);
      for (const d of drop) repo.removeItemAvatar(itemId, d.id);
      deps.log("prune avatars: item " + itemId + " removed=" + drop.map((d) => d.name).join(",") + " kept=" + parsed.filter((p) => p.fileEvidence).map((p) => p.name).join(","));
      return {
        ok: true,
        removed: drop.map((d) => ({ id: d.id, name: d.name, sources: d.sources })),
        kept: parsed.filter((p) => p.fileEvidence).map((p) => p.name),
      };
    } catch (e) { return fail(reply, e); }
  });

  app.delete("/api/items/:id/avatars/:avatarId", async (req, reply) => {
    try { repo.removeItemAvatar(toInt((req.params as any).id, 0), toInt((req.params as any).avatarId, 0)); return { ok: true }; }
    catch (e) { return fail(reply, e); }
  });

  app.post("/api/items/:id/link-booth", async (req, reply) => {
    try {
      const id = toInt((req.params as any).id, 0);
      const b = (req.body ?? {}) as any;
      const url = String(b?.url ?? "");
      if (!url) return reply.status(400).send({ error: { code: "INVALID_INPUT", message: "url 必填" } });
      const out = await importBoothUrl(repo, media, booth, url, { targetItemId: id, onConflict: b.merge ? "merge" : "error" });
      const matched = await matchItem(repo, out.itemId, {});
      deps.log("link-booth: item " + id + " -> booth " + out.meta.itemId + " images=" + out.images + " avatars+" + matched.addedItem);
      return { ...out, matched };
    } catch (e) {
      const err = e as any;
      if (err?.conflictItemId) {
        return reply.status(409).send({ error: { code: "CONFLICT", message: err.message, conflictItemId: err.conflictItemId } });
      }
      return fail(reply, e);
    }
  });

  app.post("/api/items/:id/match-avatars", async (req, reply) => {
    try {
      const itemId = toInt((req.params as any).id, 0);
      return await matchItem(repo, itemId, {});
    } catch (e) { return fail(reply, e); }
  });

  app.post("/api/items/:id/check-update", async (req, reply) => {
    try { const j = repo.createJob("check_update", toInt((req.params as any).id, 0), { url: null }, 5); return { jobId: j.id, state: j.state }; }
    catch (e) { return fail(reply, e); }
  });

  // ---------- 套装 / 合集（collection）与条目合并 ----------
  app.get("/api/collections", async () => ({ collections: repo.listCollections() }));
  app.post("/api/collections", async (req, reply) => {
    try {
      const b = (req.body ?? {}) as any;
      const name = String(b?.name ?? "").trim();
      if (!name) return reply.status(400).send({ error: { code: "INVALID_INPUT", message: "name 必填" } });
      const id = repo.ensureCollection(name);
      if (Array.isArray(b.itemIds) && b.itemIds.length) repo.addToCollection(id, b.itemIds.map((n: any) => toInt(n, 0)).filter(Boolean));
      return { id, name, itemCount: repo.collectionItems(id).length };
    } catch (e) { return fail(reply, e); }
  });
  app.get("/api/collections/:id", async (req, reply) => {
    try {
      const id = toInt((req.params as any).id, 0);
      const ids = repo.collectionItems(id);
      const items = ids.map((i) => repo.getItem(i)).filter(Boolean);
      return { id, itemIds: ids, items };
    } catch (e) { return fail(reply, e); }
  });
  app.post("/api/collections/:id/items", async (req, reply) => {
    try {
      const id = toInt((req.params as any).id, 0);
      const itemIds = ((req.body as any)?.itemIds ?? []).map((n: any) => toInt(n, 0)).filter(Boolean);
      const added = repo.addToCollection(id, itemIds);
      return { added, itemCount: repo.collectionItems(id).length };
    } catch (e) { return fail(reply, e); }
  });
  app.delete("/api/collections/:id/items/:itemId", async (req, reply) => {
    try { repo.removeFromCollection(toInt((req.params as any).id, 0), toInt((req.params as any).itemId, 0)); return { ok: true }; }
    catch (e) { return fail(reply, e); }
  });
  app.delete("/api/collections/:id", async (req, reply) => {
    try { repo.deleteCollection(toInt((req.params as any).id, 0)); return { ok: true }; }
    catch (e) { return fail(reply, e); }
  });

  app.post("/api/items/merge", async (req, reply) => {
    try {
      const b = (req.body ?? {}) as any;
      const sourceId = toInt(b.sourceId, 0), targetId = toInt(b.targetId, 0);
      if (!sourceId || !targetId) return reply.status(400).send({ error: { code: "INVALID_INPUT", message: "sourceId/targetId 必填" } });
      const r = repo.mergeItems(sourceId, targetId);
      await matchItem(repo, targetId, {});
      deps.log("merge: item " + sourceId + " -> " + targetId + " assets=" + r.movedAssets + " images=" + r.movedImages);
      return { ...r, target: repo.getItem(targetId) };
    } catch (e) { return fail(reply, e); }
  });

  // ---------- 疑似同商品 & 智能查重 ----------
  const relatedEntryNames = (itemId: number): string[] => {
    const out = new Set<string>();
    for (const a of repo.listAssets(itemId)) {
      if (a.container === "unitypackage") {
        for (const u of repo.getUnityPackageAssets(a.id) as any[]) {
          const seg = String(u?.assetPath ?? "").split(/[\\/]/).filter(Boolean)[0];
          if (seg) out.add(seg);
        }
      } else if (a.container === "zip" || a.container === "7z" || a.container === "rar") {
        for (const en of repo.getArchiveEntries(a.id) as any[]) {
          const p = String(en?.path ?? "");
          if (!p || p.includes("/") || p.includes("\\")) continue;
          out.add(p);
        }
      }
    }
    return [...out];
  };

  app.get("/api/items/:id/related", async (req, reply) => {
    try {
      const id = toInt((req.params as any).id, 0);
      const self = repo.getItem(id);
      if (!self) return reply.status(404).send({ error: { code: "NOT_FOUND", message: "条目不存在" } });
      const q = req.query as any;
      const rawMin = Number(q.min);
      const min = Number.isFinite(rawMin) ? Math.min(1, Math.max(0, rawMin)) : 0.6;
      const limit = Math.min(100, Math.max(1, toInt(q.limit, 10)));
      const cards: any[] = [];
      for (let offset = 0; ; offset += 500) {
        const page = repo.listItems({ limit: 500, offset, includeTrashed: false });
        for (const card of page.items) if (card.id !== id) cards.push(card);
        if (page.items.length === 0 || offset + 500 >= page.total) break;
      }
      const df = new Map<string, number>();
      for (const c of cards) for (const t of new Set<string>((c.tags ?? []).map((x: any) => String(x)))) df.set(t, (df.get(t) ?? 0) + 1);
      const commonCut = Math.max(3, Math.ceil(cards.length * 0.3));
      const rareTags = (tags: unknown): string[] => (Array.isArray(tags) ? tags.map((t) => String(t)) : []).filter((t) => (df.get(t) ?? 0) < commonCut);

      const avatarKeys = new Set<string>();
      for (const a of repo.listAvatars() as any[]) {
        avatarKeys.add(normKey(String(a.name ?? "")));
        for (const al of a.aliases ?? []) avatarKeys.add(normKey(String(al)));
      }
      const entriesById = new Map<number, string[]>();
      for (const card of cards) entriesById.set(card.id, relatedEntryNames(card.id));
      const selfEntries = relatedEntryNames(id);

      const keyDf = new Map<string, number>();
      const bump = (texts: string[]): void => {
        for (const k of new Set(texts.flatMap((t) => productKeysOf(t)).map((k) => normKey(k)))) keyDf.set(k, (keyDf.get(k) ?? 0) + 1);
      };
      for (const card of cards) bump([...rareTags(card.tags), ...(entriesById.get(card.id) ?? [])]);
      bump([...rareTags(self.tags), ...selfEntries]);
      const keyCut = Math.max(3, Math.ceil((cards.length + 1) * 0.3));
      const ignoreKeys = new Set<string>(avatarKeys);
      for (const [k, n] of keyDf) if (n >= keyCut) ignoreKeys.add(k);

      const selfInput = { itemId: id, title: self.title, tags: rareTags(self.tags), entryNames: selfEntries };

      const matches: { itemId: number; title: string; score: number; level: string; shared: string[]; reason: string; assetCount: number; imageCount: number }[] = [];
      for (const card of cards) {
        const m = relateItems(selfInput, { itemId: card.id, title: card.title, tags: rareTags(card.tags), entryNames: entriesById.get(card.id) ?? [] }, min, { ignoreKeys });
        if (!m) continue;
        matches.push({ itemId: card.id, title: card.title, score: m.score, level: m.level, shared: m.shared, reason: m.reason, assetCount: card.assetCount, imageCount: card.imageCount });
      }
      matches.sort((a, b) => b.score - a.score || a.itemId - b.itemId);
      return { itemId: id, min, matches: matches.slice(0, limit) };
    } catch (e) { return fail(reply, e); }
  });

  app.get("/api/items/:id/duplicates", async (req, reply) => {
    try {
      const id = toInt((req.params as any).id, 0);
      const q = req.query as any;
      const rawMin = Number(q.min);
      const min = Number.isFinite(rawMin) ? Math.min(1, Math.max(0, rawMin)) : 0.9;
      const limit = Math.min(200, Math.max(1, toInt(q.limit, 20)));
      const rescan = q.rescan === "1" || q.rescan === "true";
      const matches = await findDuplicatesForItem(repo, id, { minSimilarity: min, limit, rescan });
      return { itemId: id, min, matches };
    } catch (e) { return fail(reply, e); }
  });

  app.get("/api/duplicates", async (req, reply) => {
    try {
      const q = req.query as any;
      const rawMin = Number(q.min);
      const min = Number.isFinite(rawMin) ? Math.min(1, Math.max(0, rawMin)) : 0.9;
      const limit = Math.min(1000, Math.max(1, toInt(q.limit, 100)));
      const recompute = q.recompute === "1" || q.recompute === "true";
      const includeSameItem = q.includeSameItem === "1" || q.includeSameItem === "true";
      const groups = await listDuplicateGroups(repo, { minSimilarity: min, limit, recompute, includeSameItem });
      return { min, groups };
    } catch (e) { return fail(reply, e); }
  });

  app.post("/api/duplicates/recompute", async (_req, reply) => {
    try {
      const r = await recomputeSignatures(repo, { budgetMs: 45000 });
      deps.log("duplicates recompute: scanned=" + r.scanned + " updated=" + r.updated + " remaining=" + r.remaining + " ms=" + r.ms);
      return { scanned: r.scanned, updated: r.updated };
    } catch (e) { return fail(reply, e); }
  });
}
