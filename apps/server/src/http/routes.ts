import type { FastifyInstance, FastifyReply } from "fastify";
import { randomBytes, randomUUID } from "node:crypto";
import { statSync } from "node:fs";
import { join } from "node:path";
import { normalizePath } from "../../../../packages/core/src/pathnorm";
import { BoothClient, parseBoothUrl } from "../../../../packages/core/src/source/booth";
import type { ItemQuery, Repo } from "../db/repo";
import type { JobRunner } from "../jobs/runner";
import { importBoothUrl } from "../services/booth";
import { downloadBoothFile, isAllowedBoothUrl, parseProtocolUrl } from "../services/download";
import { createImportPathJobs } from "../services/import-files";
import type { MediaStore } from "../services/media";
import type { DerivedCache } from "../services/pipeline/cache";
import type { PipelineLimits } from "../services/pipeline/limits";
import type { IndexPipeline } from "../services/pipeline/pipeline";
import { walkCandidates } from "../services/scan";
import { runSearchRead, type SearchReader } from "../services/search-reader";
import { stageDownload } from "../services/stage-commit";
import { createStageTokenCodec, type StageTokenCodec } from "../services/stage-token";
import { setUnityLogger, unityEndpointPlan, UnityMcp, unityMcpBoundary } from "../services/unity";
import type { InboxWatcher } from "../services/watcher";
import { toInt } from "../util";
import { registerAssetRoutes } from "./routes/assets";
import { registerAvatarRegistrationRoutes } from "./routes/avatar-registration";
import { registerAvatarRoutes } from "./routes/avatars";
import { registerBoothCorrectionRoutes } from "./routes/booth-correction";
import { registerBoothExtensionRoutes } from "./routes/booth-extension";
import { registerBoothUpdateRoutes } from "./routes/booth-updates";
import { registerCategoryRoutes } from "./routes/categories";
import { registerCleanupRoutes } from "./routes/cleanup";
import { registerDuplicateImageRoutes } from "./routes/duplicate-images";
import { registerImportPrecheckRoutes } from "./routes/import-precheck";
import { registerImportReportRoutes } from "./routes/import-reports";
import { registerInventoryReportRoutes } from "./routes/inventory-reports";
import { registerItemRoutes } from "./routes/items";
import { registerLibraryHealthRoutes } from "./routes/library-health";
import { registerLibraryMaintenanceRoutes } from "./routes/library-maintenance";
import { registerLoadoutRoutes } from "./routes/loadouts";
import { registerMissingAssetRoutes } from "./routes/missing-assets";
import { registerOutfitCheckRoutes } from "./routes/outfit-check";
import { registerPipelineAndJobRoutes } from "./routes/pipeline";
import { registerSafeCleanupRoutes } from "./routes/safe-cleanup";
import { registerScanPreviewRoutes } from "./routes/scan-previews";
import { registerSearchRoutes } from "./routes/search";
import { registerSystemRoutes } from "./routes/settings-system";
import { registerUndoRoutes } from "./routes/undo";
import { registerUnityInstallRoutes } from "./routes/unity-install";
import { registerUnityWorkbenchRoutes } from "./routes/unity-workbench";
import { registerVersionDiffRoutes } from "./routes/version-diff";
import { registerVersionHistoryRoutes } from "./routes/version-history";

export interface RouteDeps {
  repo: Repo; media: MediaStore; booth: BoothClient; runner: JobRunner; watcher?: InboxWatcher;
  log: (m: string) => void; version: string; dbPath: string; dataDir: string;
  /** v0.6.0：后台索引流水线（未取得单写入者锁时为 null） */
  pipeline?: IndexPipeline | null;
  cache?: DerivedCache;
  limits?: PipelineLimits;
  /** task-51：构建信息（/api/health.build；开发运行可为 null） */
  build?: any;
  unityForImport?: () => UnityMcp;
  /**
   * P1-T5：stage token codec。缺省在 registerRoutes 内用进程随机密钥 + 随机 epoch 构造一次，
   * stage 下载与 commit 共用同一实例（重启即失效）。测试可注入已知 codec，不改变生产行为。
   */
  stageCodec?: StageTokenCodec;
  searchReader?: SearchReader;
}

const DEFAULT_DOWNLOAD_SUBDIR = "downloads";
export function downloadRootOf(repo: Repo, dataDir: string): string {
  const saved = repo.getSetting("download_root");
  if (saved && saved.trim()) return saved.trim();
  return join(dataDir, DEFAULT_DOWNLOAD_SUBDIR);
}

export function fail(reply: FastifyReply, e: unknown): FastifyReply {
  const err = e as any;
  const status = typeof err?.status === "number"
    ? err.status
    : (typeof err?.statusCode === "number" && err.statusCode >= 400 && err.statusCode < 600 ? err.statusCode : 500);
  const code = err?.code && typeof err.code === "string" ? err.code : status === 500 ? "INTERNAL" : "INVALID_INPUT";
  if (status >= 500) deps_log(String(err?.stack ?? err));
  const payload: { error: { code: string; message: string; details?: unknown } } = { error: { code, message: String(err?.message ?? err) } };
  const details = err?.details;
  if (details && typeof details === "object") payload.error.details = details;
  return reply.status(status).send(payload);
}
let deps_log: (m: string) => void = () => {};

const isTrue = (v: unknown): boolean => v === true || v === 1 || v === "1" || v === "true";
const strParam = (v: unknown): string | undefined => (typeof v === "string" ? v : undefined);

/** 逗号分隔 / 重复键都接受（`?tags=a,b` 与 `&tags=a&tags=b` 等价）。 */
const csvParam = (v: unknown): string[] =>
  (v === undefined || v === null ? [] : (Array.isArray(v) ? v : [v]))
    .flatMap((s) => String(s ?? "").split(","))
    .map((s) => s.trim())
    .filter(Boolean);

/**
 * query → ItemQuery：/api/items 与 /api/categories/counts **共用同一个解析器**，
 * 保证「counts.all == items.total」这条自洽性不会因为两处参数漂移而破。
 */
function parseItemQuery(q: any): ItemQuery {
  return {
    q: typeof q.q === "string" ? q.q : undefined,
    avatarIds: String(q.avatar ?? "").split(",").map((s) => toInt(s, NaN)).filter((n) => Number.isFinite(n)),
    avatarMatch: q.avatarMatch === "all" ? "all" : "any",
    includeUniversal: isTrue(q.includeUniversal),
    ownedOnly: isTrue(q.ownedOnly),
    site: strParam(q.site), status: strParam(q.status), tag: strParam(q.tag), container: strParam(q.container),
    imported: q.imported === "1" || q.imported === "true" ? true : q.imported === "0" || q.imported === "false" ? false : undefined,
    collectionId: q.collection ? toInt(q.collection, 0) || undefined : undefined,
    categoryIds: csvParam(q.catIds), categoryMatch: q.catMatch === "all" ? "all" : "any",
    uncategorized: isTrue(q.uncategorized),
    pendingCategory: isTrue(q.pendingCategory),
    tagNames: csvParam(q.tags), tagMatch: q.tagsMatch === "all" ? "all" : "any",
    composition: strParam(q.composition), component: strParam(q.component),
    favoriteOnly: isTrue(q.favoriteOnly),
    sort: q.sort === "title" || q.sort === "size" || q.sort === "updated" || q.sort === "relevance" ? q.sort : undefined,
    searchDebug: isTrue(q.debug),
    limit: toInt(q.limit, 60), offset: toInt(q.offset, 0),
  };
}

export function registerRoutes(app: FastifyInstance, deps: RouteDeps): void {
  deps_log = deps.log;
  setUnityLogger(deps.log);
  const { repo, media, booth } = deps;
  const readSearch = async (task: Parameters<SearchReader["read"]>[0], reply: FastifyReply) => {
    if (!deps.searchReader) return runSearchRead(repo, task);
    const controller = new AbortController();
    const cancel = () => controller.abort();
    reply.raw.once("close", cancel);
    try { return await deps.searchReader.read(task, controller.signal); }
    finally { reply.raw.off("close", cancel); }
  };
  /** P1-T5：stage 下载与 commit 共用同一 codec（进程内一次构造；epoch 随进程变化）。 */
  const stageCodec = deps.stageCodec ?? createStageTokenCodec(randomBytes(32), randomUUID());
  const inventoryUnity = () => deps.unityForImport?.() ?? new UnityMcp(unityMcpBoundary(repo).urls, 8000);
  const publicMcpPlan = (r: typeof repo) => {
    const p = unityEndpointPlan(r);
    return { allowRemote: p.allowRemote, candidates: p.candidates, dropped: p.dropped };
  };

  // ---------- health ----------
  app.get("/api/health", async () => ({
    ok: true, version: deps.version, dbPath: deps.dbPath,
    roots: repo.listRoots(), counts: repo.stats(),
    unity_mcp: publicMcpPlan(repo),
    build: deps.build ?? null,
  }));

  // ---------- core domain routes ----------
  registerSearchRoutes(app, { repo, readSearch, parseItemQuery });
  registerItemRoutes(app, { repo, media, booth, log: deps.log, readSearch, parseItemQuery });
  registerAssetRoutes(app, { repo, media, dataDir: deps.dataDir });
  registerAvatarRoutes(app, repo);

  // ---------- booth / import / scan ----------
  app.get("/api/booth/peek", async (req, reply) => {
    try {
      const url = String((req.query as any).url ?? "");
      const parsed = parseBoothUrl(url);
      if (!parsed) return reply.status(400).send({ error: { code: "INVALID_INPUT", message: "不是有效的 BOOTH 链接" } });
      const meta = await booth.fetchItem(parsed.itemId);
      const existing = repo.getItemBySource("booth", meta.itemId);
      const inLibrary = existing && existing.status !== "trashed"
        ? { itemId: existing.id, status: existing.status, title: existing.title }
        : null;
      return {
        itemId: meta.itemId,
        title: meta.title,
        description: (meta.description ?? "").slice(0, 2000),
        priceText: meta.priceText,
        priceYen: meta.priceYen,
        publishedAt: meta.publishedAt,
        isAdult: meta.isAdult,
        url: meta.url || parsed.canonicalUrl,
        shop: meta.shop,
        tags: meta.tags,
        category: meta.category,
        images: meta.images,
        variations: meta.variations,
        files: meta.variations.flatMap((v) => v.files.map((f) => ({ name: f.name, size: f.file_size ?? null }))),
        canonicalUrl: parsed.canonicalUrl,
        inLibrary,
      };
    } catch (e) { return fail(reply, e); }
  });
  app.post("/api/import/url", async (req, reply) => {
    try {
      const url = String((req.body as any)?.url ?? "");
      const j = repo.createJob("import_url", null, { url }, 10);
      return { jobId: j.id, state: j.state };
    } catch (e) { return fail(reply, e); }
  });
  app.post("/api/import/paths", async (req, reply) => {
    try {
      return createImportPathJobs({ repo }, (req.body ?? {}) as any);
    } catch (e) { return fail(reply, e); }
  });
  app.post("/api/import/download", async (req, reply) => {
    try {
      const b = (req.body ?? {}) as any;
      const protocol = b.protocolUrl ? parseProtocolUrl(String(b.protocolUrl)) : null;
      const dlUrl: string = protocol?.dlUrl ?? String(b.url ?? "");
      const itemId: string | null = protocol?.itemId ?? (b.itemId ? String(b.itemId) : null);
      const fileName: string | null = b.fileName ?? protocol?.fileName ?? null;
      if (!dlUrl) return reply.status(400).send({ error: { code: "INVALID_INPUT", message: "缺少 url/protocolUrl，或其 dlurl 不是合法的 https 下载地址" } });
      if (!isAllowedBoothUrl(dlUrl)) return reply.status(400).send({ error: { code: "INVALID_INPUT", message: "只接受 BOOTH 的 https 下载地址" } });
      if (b.stage === true) {
        return await stageDownload(
          { repo, media, booth, codec: stageCodec, log: deps.log, dataDir: deps.dataDir, downloadRoot: downloadRootOf(repo, deps.dataDir) },
          { url: dlUrl, itemId, fileName, downloadRoot: b.downloadRoot },
        );
      }
      let validatedItemId: string | null = protocol?.itemId ?? null;
      if (!protocol && b.itemId !== undefined && b.itemId !== null && b.itemId !== "") {
        const rawItemId = String(b.itemId);
        if (!/^[0-9]{1,12}$/.test(rawItemId)) {
          return reply.status(400).send({ error: { code: "INVALID_INPUT", message: "itemId 必须是 1-12 位数字" } });
        }
        validatedItemId = rawItemId;
      }
      const configuredRoot = downloadRootOf(repo, deps.dataDir);
      let root = configuredRoot;
      if (b.downloadRoot !== undefined && b.downloadRoot !== null) {
        if (typeof b.downloadRoot !== "string") {
          return reply.status(400).send({ error: { code: "INVALID_INPUT", message: "downloadRoot 必须是字符串路径" } });
        }
        const rawRoot = b.downloadRoot.trim();
        if (rawRoot !== "") {
          const candidateNorm = normalizePath(rawRoot);
          const allowedRoots = [
            configuredRoot,
            ...(repo.listRoots() as any[]).map((r) => String(r.path)),
          ];
          const matched = allowedRoots.find((p) => normalizePath(p) === candidateNorm);
          if (!matched) {
            return reply.status(400).send({ error: { code: "INVALID_INPUT", message: "downloadRoot 只能是服务端配置的下载根或已启用的素材库根目录" } });
          }
          root = matched;
        }
      }
      const destDir = join(root, validatedItemId ? "b" + validatedItemId : "b-unknown");
      const dl = await downloadBoothFile({ dlUrl, destDir, fileName, log: deps.log });

      let targetItem: number | null = null;
      let images = 0;
      if (validatedItemId) {
        try {
          const meta = await importBoothUrl(repo, deps.media, booth, "https://booth.pm/ja/items/" + validatedItemId);
          targetItem = meta.itemId; images = meta.images;
        } catch (e) { deps.log("download: 元数据抓取失败（文件已保存）: " + String((e as Error).message)); }
      }
      if (targetItem === null) {
        const row = repo.createItem({ title: dl.fileName.replace(/\.[^.]+$/, ""), source_site: "local", status: "inbox" });
        targetItem = row.id;
      }
      const st2 = statSync(dl.path);
      const container = (dl.fileName.match(/\.([^.]+)$/)?.[1] ?? "file").toLowerCase() as any;
      const rootRow = repo.listRoots()[0] ?? repo.ensureRoot(destDir, "index_in_place");
      const up = repo.upsertAsset({
        item_id: targetItem, kind: container === "unitypackage" ? "unitypackage" : "archive", container,
        path: dl.path, path_norm: normalizePath(dl.path), root_id: (rootRow as any).id, size: st2.size,
        mtime: st2.mtime.toISOString(), discovered_by: "download",
      });
      const job = repo.createJob("reindex", targetItem, { assetId: up.asset.id }, 5);
      deps.log("download ok: " + dl.path + " (" + dl.bytes + "B) -> item " + targetItem + " job " + job.id);
      return { itemId: targetItem, path: dl.path, bytes: dl.bytes, fileName: dl.fileName, images, assetId: up.asset.id, jobId: job.id };
    } catch (e) { return fail(reply, e); }
  });
  app.post("/api/scan", async (req, reply) => {
    try {
      const b = (req.body ?? {}) as any;
      const rootRow = b.rootId ? (repo.listRoots() as any[]).find((r) => r.id === toInt(b.rootId, 0)) : null;
      const p = b.path ?? rootRow?.path;
      if (!p) return reply.status(400).send({ error: { code: "INVALID_INPUT", message: "需要 rootId 或 path" } });
      if (b.dryRun) {
        const { planFromFiles } = await import("../services/scan");
        const stats = await walkCandidates(String(p), { maxDepth: b.deep ? 10 : 6 });
        const plans = planFromFiles(String(p), stats.filesOut);
        return { dryRun: true, path: p, files: stats.files, dirs: stats.dirs, bytes: stats.bytes, truncated: stats.truncated,
          complete: stats.complete, errorCount: stats.errorCount, readability: stats.readability, errors: stats.errors,
          items: plans.map((x) => ({ title: x.title, sourceSite: x.sourceSite, sourceItemId: x.sourceItemId, confidence: x.confidence, assets: x.assets.length })) };
      }
      const j = repo.createJob("scan", null, { path: p, rootId: rootRow?.id ?? null, deep: !!b.deep }, 3);
      return { jobId: j.id, state: j.state };
    } catch (e) { return fail(reply, e); }
  });

  // ---------- 扫描变更中心 / 流水线 / 系统与 Unity 工作台 / 分类 ----------
  registerScanPreviewRoutes(app, deps);
  registerPipelineAndJobRoutes(app, deps);
  registerSystemRoutes(app, { repo, media, watcher: deps.watcher, log: deps.log, version: deps.version, dbPath: deps.dbPath, dataDir: deps.dataDir });
  registerUnityWorkbenchRoutes(app, { repo, dataDir: deps.dataDir, unityForImport: deps.unityForImport, inventoryUnity });
  registerCategoryRoutes(app, { repo, log: deps.log, readSearch, parseItemQuery, isTrue });

  // ---------- feature123 & 扩展功能独立路由模块 ----------
  registerImportPrecheckRoutes(app, { repo, codec: stageCodec, media, booth, log: deps.log });
  registerLoadoutRoutes(app, { repo, log: deps.log });
  registerOutfitCheckRoutes(app, repo);
  registerCleanupRoutes(app, { repo, log: deps.log });
  registerMissingAssetRoutes(app, repo);
  registerLibraryHealthRoutes(app, repo);
  registerLibraryMaintenanceRoutes(app, repo, deps.log);
  registerUndoRoutes(app, repo);
  registerAvatarRegistrationRoutes(app, { repo, log: deps.log });
  registerBoothCorrectionRoutes(app, { repo, booth, log: deps.log });
  registerBoothExtensionRoutes(app, repo);
  registerBoothUpdateRoutes(app, repo);
  registerInventoryReportRoutes(app, { repo, unity: inventoryUnity });
  registerImportReportRoutes(app, repo);
  registerVersionDiffRoutes(app, repo);
  registerVersionHistoryRoutes(app, repo);
  registerDuplicateImageRoutes(app, repo, join(deps.dataDir, "media"));
  registerSafeCleanupRoutes(app, repo);

  // ---------- Unity 一键安装（T3）：只读 probe/status + 预览/应用/回滚 ----------
  registerUnityInstallRoutes(app, { repo, dataDir: deps.dataDir, log: deps.log });
}
