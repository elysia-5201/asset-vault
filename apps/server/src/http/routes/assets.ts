import type { FastifyInstance } from "fastify";
import { lstatSync, mkdirSync, mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { extname, join } from "node:path";
import { listArchive } from "../../../../../packages/core/src/archive/list";
import { AppError, type AssetRow } from "../../../../../packages/core/src/contracts";
import { listUnityPackage, readUnityPackageAsset } from "../../../../../packages/core/src/unitypackage";
import type { Repo } from "../../db/repo";
import { indexAsset } from "../../services/indexing";
import { matchItem } from "../../services/match";
import type { MediaStore } from "../../services/media";
import { baseName, listUnityPackageCandidates, stageUnityPackage, type UnityPackageCandidate } from "../../services/unity";
import { createArchiveTempExtractor } from "../../services/archive-extract";
import { toInt } from "../../util";
import { fail } from "../routes";

/** Unity 的 .asset/.mat/.prefab/.anim … 其实都是 YAML 文本，按文本预览才有意义。 */
const UNITY_TEXT_EXT = /\.(txt|md|json|meta|yaml|yml|xml|html?|csv|log|cs|shader|cginc|hlib|hlsl|compute|uss|uxml|asmdef|asmref|inputactions|asset|mat|prefab|anim|controller|unity|preset|physicmaterial|guiskin|mixer|playable|signal|overridecontroller)$/i;

function contentTypeFor(p: string): string {
  const ext = extname(p).toLowerCase();
  if (ext === ".png") return "image/png";
  if (ext === ".webp") return "image/webp";
  if (ext === ".jpg" || ext === ".jpeg") return "image/jpeg";
  if (ext === ".gif") return "image/gif";
  if (ext === ".bmp") return "image/bmp";
  if (UNITY_TEXT_EXT.test(p)) return "text/plain; charset=utf-8";
  return "application/octet-stream";
}

export interface AssetRouteDeps {
  repo: Repo;
  media: MediaStore;
  dataDir: string;
}

export function registerAssetRoutes(app: FastifyInstance, deps: AssetRouteDeps): void {
  const { repo, media, dataDir } = deps;
  const archiveExtractor = createArchiveTempExtractor((id) => repo.getActiveAsset(id));

  /**
   * 包内路径映射只保存在内存。预览按需解出对应包，读完释放磁盘临时文件。
   */
  type PackageIndex = Map<string, { candidate?: UnityPackageCandidate; guid: string }>;
  const upkgIndex = new Map<number, { path: string; mtime: string | null; size: number; entries: PackageIndex }>();
  const UPKG_INDEX_MAX = 32;

  async function withPreviewPackage<T>(candidate: UnityPackageCandidate, read: (path: string) => Promise<T>): Promise<T> {
    const staging = join(dataDir, "unity-staging");
    mkdirSync(staging, { recursive: true });
    if (!lstatSync(staging).isDirectory()) throw new Error("Invalid Unity staging directory");
    const dir = mkdtempSync(join(staging, "preview-"));
    try {
      const staged = await stageUnityPackage(candidate, dir);
      return await read(staged.path);
    } finally { rmSync(dir, { recursive: true, force: true, maxRetries: 3 }); }
  }

  function rememberPackageIndex(asset: AssetRow, entries: PackageIndex) {
    if (!entries.size) return;
    upkgIndex.set(asset.id, { path: asset.path, mtime: asset.mtime, size: asset.size, entries });
    if (upkgIndex.size > UPKG_INDEX_MAX) {
      const oldest = upkgIndex.keys().next().value;
      if (oldest !== undefined) upkgIndex.delete(oldest);
    }
  }

  async function upkgIndexFor(a: AssetRow): Promise<PackageIndex> {
    const { id: assetId, item_id: itemId } = a;
    const cached = upkgIndex.get(assetId);
    if (cached && cached.path === a.path && cached.mtime === a.mtime && cached.size === a.size) return cached.entries;
    const map: PackageIndex = new Map();
    if (a.container === "unitypackage") {
      let rows = repo.getUnityPackageAssets(assetId) as any[];
      if (!rows.length) {
        const listing = await listUnityPackage(a.path, { maxAssets: 20000 });
        repo.replaceUnityPackageAssets(assetId, listing.assets);
        rows = repo.getUnityPackageAssets(assetId) as any[];
      }
      for (const r of rows) map.set(String(r.assetPath), { guid: String(r.guid) });
    } else if (a.container === "zip" || a.container === "7z" || a.container === "rar") {
      const cands = (await listUnityPackageCandidates(repo, itemId)).packages.filter((c) => c.assetId === assetId).slice(0, 6);
      for (const c of cands) {
        try {
          const listing = await withPreviewPackage(c, (path) => listUnityPackage(path, { maxAssets: 20000 }));
          for (const x of listing.assets) map.set(String(x.assetPath), { candidate: c, guid: String(x.guid) });
        } catch { /* 单个包失败不影响其他的 */ }
      }
    }
    // 空结果不缓存：偶发读失败（网络盘/杀软占用）不该让这个资产"永远解析不出文件"
    rememberPackageIndex(a, map);
    return map;
  }

  app.get("/api/assets/:id", async (req, reply) => {
    try {
      const a = repo.getActiveAsset(toInt((req.params as any).id, 0));
      if (!a) return reply.status(404).send({ error: { code: "NOT_FOUND", message: "资产不存在" } });
      return { asset: a, avatars: repo.listAssetAvatars(a.id) };
    } catch (e) { return fail(reply, e); }
  });

  app.get("/api/assets/:id/tree", async (req, reply) => {
    try {
      const id = toInt((req.params as any).id, 0);
      const a = repo.getActiveAsset(id);
      if (!a) return reply.status(404).send({ error: { code: "NOT_FOUND", message: "资产不存在" } });
      const nestedPath = String((req.query as any).nested ?? "");
      if (nestedPath) {
        return {
          container: "nested" as const, path: nestedPath, entries: [], ready: false,
          reason: "NESTED_NOT_CACHED", message: "嵌套目录未缓存；请用 POST /api/assets/:id/tree {nested} 显式展开",
          truncated: false, passwordProtected: false, cached: false,
        };
      }
      const entries = repo.getArchiveEntries(id);
      const rawListing = (a as any).archive_listing;
      let listing: any = null;
      if (rawListing) {
        try {
          const p = JSON.parse(String(rawListing));
          if (p && typeof p === "object" && typeof p.complete === "boolean") listing = p;
        } catch { listing = null; }
      }
      if (a.container === "unitypackage") {
        return {
          container: a.container, path: a.path, entries: [], cached: true, ready: false, reason: "NOT_APPLICABLE",
          message: "unitypackage 无归档目录；请使用 /api/assets/:id/unitypackage",
          listing: null, completeness: "not-applicable", truncated: null, stoppedReason: null, flags: [], contentReadLimited: false, mode: null,
        };
      }
      if (String((req.query as any).quick ?? "") === "1" && !entries.length && !listing &&
          (a.container === "zip" || a.container === "7z" || a.container === "rar")) {
        const quick = await listArchive(a.path, {
          metadataOnly: true,
          maxEntries: 10000,
          maxMetadataBytes: 8 * 1024 * 1024,
          timeoutMs: 10000,
        });
        if (quick.container !== a.container) {
          throw new AppError("NOT_AN_ARCHIVE", `archive format changed since indexing (${a.container} → ${quick.container})`, 400);
        }
        const quickListing = {
          mode: quick.mode,
          complete: quick.complete,
          contentReadLimited: quick.contentReadLimited,
          stoppedReason: quick.stoppedReason,
          flags: quick.flags,
        };
        return {
          container: a.container, path: a.path, entries: quick.entries, cached: false,
          ready: true, quick: true, listing: quickListing,
          completeness: quick.complete ? "complete" : "truncated",
          truncated: quick.truncated, stoppedReason: quick.stoppedReason,
          flags: quick.flags, contentReadLimited: quick.contentReadLimited,
          passwordProtected: quick.passwordProtected, note: quick.note ?? "快速元数据预览；完整索引会在后台继续。",
        };
      }
      const ready = entries.length > 0 || listing !== null;
      if (!ready) {
        return {
          container: a.container, path: a.path, entries: [], cached: false, ready: false, reason: "CACHE_MISSING",
          message: "目录缓存未就绪；请使用显式重解析（POST /api/assets/:id/reindex）",
          listing: null, completeness: "unknown", truncated: null, stoppedReason: null, flags: [], contentReadLimited: false, mode: null,
        };
      }
      return {
        container: a.container,
        path: a.path,
        entries,
        cached: true,
        ready: true,
        listing,
        completeness: listing ? (listing.complete ? "complete" : "truncated") : "unknown",
        truncated: listing ? listing.complete === false : null,
        stoppedReason: listing?.stoppedReason ?? null,
        flags: listing?.flags ?? [],
        contentReadLimited: !!listing?.contentReadLimited,
        mode: listing?.mode ?? null,
      };
    } catch (e) { return fail(reply, e); }
  });

  app.post("/api/assets/:id/tree", async (req, reply) => {
    try {
      const id = toInt((req.params as any).id, 0);
      const a = repo.getActiveAsset(id);
      if (!a) return reply.status(404).send({ error: { code: "NOT_FOUND", message: "资产不存在" } });
      const b = (req.body ?? {}) as any;
      const nestedPath = typeof b.nested === "string" ? b.nested.trim() : "";
      if (!nestedPath) return reply.status(400).send({ error: { code: "INVALID_INPUT", message: "需要 JSON body {nested:string}" } });
      const { extractArchiveEntryToFile } = await import("../../../../../packages/core/src/archive/list");
      const dir = mkdtempSync(join(tmpdir(), "av-nested-tree-"));
      const safeName = baseName(nestedPath).replace(/[^\w.\-]+/g, "_") || "nested";
      const tmp = join(dir, safeName);
      try {
        await extractArchiveEntryToFile(a.path, nestedPath, tmp, 512 * 1024 * 1024);
        const listing = await listArchive(tmp, { maxEntries: 20000 });
        return { container: "nested" as const, path: nestedPath, entries: listing.entries, truncated: listing.truncated, passwordProtected: listing.passwordProtected, cached: false };
      } finally { try { rmSync(dir, { recursive: true, force: true }); } catch { /* ignore */ } }
    } catch (e) { return fail(reply, e); }
  });

  app.get("/api/assets/:id/unitypackage", async (req, reply) => {
    try {
      const id = toInt((req.params as any).id, 0);
      const a = repo.getActiveAsset(id);
      if (!a) return reply.status(404).send({ error: { code: "NOT_FOUND", message: "资产不存在" } });
      let assets: any[] = [];
      const packages: { label: string; source: string; size: number; assets: number; note?: string }[] = [];

      if (a.container === "unitypackage") {
        assets = repo.getUnityPackageAssets(id);
        if (!assets.length) {
          const listing = await listUnityPackage(a.path, { maxAssets: 20000 });
          repo.replaceUnityPackageAssets(id, listing.assets);
          assets = repo.getUnityPackageAssets(id);
        }
        packages.push({ label: baseName(a.path), source: a.path, size: a.size, assets: assets.length });
      } else if (a.container === "zip" || a.container === "7z" || a.container === "rar") {
        const found = (await listUnityPackageCandidates(repo, a.item_id)).packages.filter((c) => c.assetId === id).slice(0, 6);
        if (found.length) {
          const idx: PackageIndex = new Map();
          for (const c of found) {
            const src = c.innerEntryPath ? c.entryPath + " › " + c.innerEntryPath : (c.entryPath ?? a.path);
            try {
              const listing = await withPreviewPackage(c, (path) => listUnityPackage(path, { maxAssets: 20000 }));
              packages.push({ label: c.label, source: src, size: c.size, assets: listing.assets.length, note: c.note });
              for (const x of listing.assets) {
                assets.push({ ...x, package: c.label });
                idx.set(String(x.assetPath), { candidate: c, guid: String(x.guid) });
              }
            } catch { packages.push({ label: c.label, source: src, size: c.size, assets: 0 }); }
          }
          if (assets.length > 20000) assets = assets.slice(0, 20000);
          rememberPackageIndex(a, idx);
        }
      }

      const byType: Record<string, number> = {};
      for (const x of assets) { const t = (x.type as string) || "other"; byType[t] = (byType[t] ?? 0) + 1; }
      return { assets, total: assets.length, byType, packages, container: a.container };
    } catch (e) { return fail(reply, e); }
  });

  app.get("/api/assets/:id/entry", async (req, reply) => {
    try {
      const id = toInt((req.params as any).id, 0);
      const p = String((req.query as any).path ?? "");
      const a = repo.getActiveAsset(id);
      if (!a) return reply.status(404).send({ error: { code: "NOT_FOUND", message: "资产不存在" } });
      if (!p) return reply.status(400).send({ error: { code: "INVALID_INPUT", message: "path 必填" } });
      const ct = contentTypeFor(p);
      if (a.container === "unitypackage" || a.container === "zip" || a.container === "7z" || a.container === "rar") {
        const idx = await upkgIndexFor(a);
        const hit = idx.get(p);
        if (hit) {
          const read = (path: string) => readUnityPackageAsset(path, hit.guid, 64 * 1024 * 1024);
          const buf = hit.candidate ? await withPreviewPackage(hit.candidate, read) : await read(a.path);
          if (buf) return reply.header("content-type", ct).send(buf);
          return reply.status(404).send({ error: { code: "NOT_FOUND", message: "包里没有这个文件（guid " + hit.guid.slice(0, 8) + " 缺少 asset 条目）" } });
        }
      }
      const { readArchiveEntry } = await import("../../../../../packages/core/src/archive/list");
      const buf = await readArchiveEntry(a.path, p, 16 * 1024 * 1024);
      return reply.header("content-type", ct).send(buf);
    } catch (e) { return fail(reply, e); }
  });

  app.post("/api/assets/:id/extract-temp", async (req, reply) => {
    try {
      const id = toInt((req.params as any).id, 0);
      const a = repo.getActiveAsset(id);
      if (!a) return reply.status(404).send({ error: { code: "NOT_FOUND", message: "资产不存在" } });
      const b = (req.body ?? {}) as { entryPrefix?: unknown; nested?: unknown };
      const result = await archiveExtractor.extract({
        assetId: id,
        entryPrefix: b.entryPrefix,
        nested: b.nested,
      });
      return { ok: true, ...result };
    } catch (e) {
      if (e instanceof Error && !(e instanceof AppError)) {
        return reply.status(400).send({ error: { code: "INVALID_INPUT", message: e.message } });
      }
      return fail(reply, e);
    }
  });

  app.post("/api/assets/:id/reindex", async (req, reply) => {
    try {
      const id = toInt((req.params as any).id, 0);
      const a = repo.getActiveAsset(id);
      if (!a) return reply.status(404).send({ error: { code: "NOT_FOUND", message: "资产不存在" } });
      const r = await indexAsset(repo, media, id, { hashMaxBytes: 8 * 1024 * 1024 * 1024 });
      await matchItem(repo, a.item_id, {});
      return r;
    } catch (e) { return fail(reply, e); }
  });
}
