import Fastify, { type FastifyInstance } from "fastify";
import fastifyStatic from "@fastify/static";
import { createWriteStream, existsSync, mkdirSync, readFileSync } from "node:fs";
import { join } from "node:path";
import { finished } from "node:stream/promises";
import { fileURLToPath } from "node:url";
import { openDatabase } from "./db/migrate";
import { Repo } from "./db/repo";
import { seedAvatars } from "./db/seed";
import { MediaStore } from "./services/media";
import { JobRunner } from "./jobs/runner";
import { InboxWatcher } from "./services/watcher";
import { ScanChanges } from "./services/scan-changes";
import { registerRoutes } from "./http/routes";
import { registerMediaCacheRoutes } from "./http/media-cache-routes";
import { registerBackupRoutes } from "./http/backup-routes";
import { registerLibraryMigrationRoutes } from "./http/library-migration-routes";
import { registerCatalogExportRoutes } from "./http/catalog-export-routes";
import { registerProjectTimelineRoutes } from "./http/routes/project-timeline";
import { applyPendingRestore, restoreStatus } from "./services/backup";
import { openDataSession } from "./services/data-sessions";
import { BoothClient } from "../../../packages/core/src/source/booth";
import { DEFAULT_TAGS, TAGS_SEED_VERSION } from "../../../packages/core/src/categories/default-tags";
import { DerivedCache } from "./services/pipeline/cache";
import { IndexPipeline } from "./services/pipeline/pipeline";
import { resolveLimits, limitsHash } from "./services/pipeline/limits";
import { acquirePipelineLock, type PipelineLock } from "./services/pipeline/lock";
import { adoptLegacyStaging, sweepStaging } from "./services/structure";
import { recoverInterruptedOperations } from "./services/unity-install";
import { assertLocalListenHost } from "./listen-host";
import { startSearchIndexWorker } from "./services/search-index";
import { SearchReader } from "./services/search-reader";
export { createArchiveDragStaging } from "./services/archive-drag";
export { createArchiveTempExtractor } from "./services/archive-extract";
export { runSearchIndexWorker } from "./services/search-index";
export { runSearchReadWorker } from "./services/search-reader";

export const repoRoot = fileURLToPath(new URL("../../../", import.meta.url));

/** task-51：构建信息（apps/desktop/build/build-info.json；源码/开发运行可能不存在）。 */
export function readBuildInfo(): any {
  try { return JSON.parse(readFileSync(join(repoRoot, "apps", "desktop", "build", "build-info.json"), "utf8")); }
  catch { return null; }
}

export interface StartOptions {
  port?: number;
  host?: string;
  dataDir?: string;
  version?: string;
  /** 额外日志出口（Electron 里可打到窗口） */
  onLog?: (line: string) => void;
  /** 是否监听端口（Electron 也可只跑服务不监听，默认监听） */
  listen?: boolean;
  /** 打包成单文件 bundle 后，import.meta.url 不再指向源码树：这些路径可显式覆盖 */
  schemaFile?: string;
  seedFile?: string;
  webDistDir?: string;
  logsDir?: string;
}

export interface AssetVaultHandle {
  app: FastifyInstance | null;
  repo: Repo;
  media: MediaStore;
  booth: BoothClient;
  runner: JobRunner;
  watcher: InboxWatcher;
  pipeline: IndexPipeline | null;
  cache: DerivedCache;
  dataDir: string;
  port: number;
  url: string;
  log: (m: string) => void;
  close: () => Promise<void>;
}

/** 起一个 AssetVault 实例（CLI 与 Electron 共用；Electron 里在同一进程内调用）。 */
export async function startAssetVault(opts: StartOptions = {}): Promise<AssetVaultHandle> {
  const dataDir = opts.dataDir ?? process.env.ASSETVAULT_DATA ?? join(repoRoot, "data");
  const logsDir = opts.logsDir ?? join(repoRoot, "logs");
  mkdirSync(dataDir, { recursive: true });
  mkdirSync(logsDir, { recursive: true });
  const dbPath = join(dataDir, "vault.db");
  const mediaDir = join(dataDir, "media");
  const logStream = createWriteStream(join(logsDir, "server.log"), { flags: "a" });
  const log = (m: string) => {
    const line = "[" + new Date().toISOString() + "] " + m;
    logStream.write(line + "\n");
    opts.onLog?.(line);
    if (process.env.ASSETVAULT_VERBOSE) console.log(line);
  };

  let session;
  try { session = openDataSession(dataDir); }
  catch (error) { logStream.end(); throw error; }
  // Secondary HTTP-only instances also hold database sessions. Keep the marker
  // in place until publication finishes, so a new instance cannot open SQLite mid-restore.
  const pendingRestore = restoreStatus(dataDir).queued;
  const lock: PipelineLock = opts.listen !== false || pendingRestore
    ? acquirePipelineLock(dataDir) : { acquired: false, reason: "embedded mode", release: () => {} };
  try {
    if (pendingRestore) {
      if (!lock.acquired || session.hasOtherSession()) throw new Error("有其他 AssetVault 实例仍在使用此素材库。请完全退出后再恢复。");
      await applyPendingRestore(dataDir, log);
    }
  } catch (error) {
    session.release(); lock.release(); logStream.end();
    throw error;
  }

  try { await recoverInterruptedOperations({ dataDir, log }); }
  catch (e) { log("unity-install recovery failed: " + String((e as Error)?.message ?? e)); }

  let db;
  try { db = openDatabase(dbPath, opts.schemaFile); }
  catch (error) { session.release(); lock.release(); logStream.end(); throw error; }
  const repo = new Repo(db);
  const seeded = seedAvatars(repo, opts.seedFile);
  // v3 §4-2：默认标签**只播种一次**（settings.tags_seed_version）——用户删掉的不会被复活。
  const seededTags = repo.seedDefaultTags(DEFAULT_TAGS, TAGS_SEED_VERSION);
  const media = new MediaStore(mediaDir);
  const boothProxyUrl = process.env.HTTPS_PROXY || process.env.https_proxy || process.env.HTTP_PROXY || process.env.http_proxy || process.env.ALL_PROXY || process.env.all_proxy || undefined;
  const booth = new BoothClient({ minIntervalMs: 700, proxyUrl: boothProxyUrl });

  // ---- v0.6.0 流水线：限制 → 缓存 → 单写入者锁 → pipeline ----
  let limitsRaw: unknown = null;
  try { limitsRaw = JSON.parse(repo.getSetting("pipeline_limits") ?? "null"); } catch { limitsRaw = null; }
  const limits = resolveLimits(limitsRaw);
  const cache = new DerivedCache(join(dataDir, "cache"), repo, log);
  const pipeline = opts.listen !== false && lock.acquired ? new IndexPipeline({ repo, media, cache, limits, log }) : null;
  if (!lock.acquired) log("pipeline disabled: " + (lock.reason ?? "lock not acquired") + "（本实例不启动后台索引）");
  log("pipeline limits v" + limitsHash(limits) + " hash=" + limits.hashConcurrency + " archive=" + limits.archiveConcurrency + " thumbs=" + limits.thumbConcurrency + " cache=" + limits.cacheMaxBytes + "B");

  // FIX-01：启动清扫失联的预览/应用（scanning 超时无作业、applying 作业已死、apply_runs 跑飞）。
  // 与 jobs 恢复解耦：scan_previews 不参与 jobs 恢复，否则会永久停在 scanning。
  const sweptPreviews = repo.expireScanPreviews();
  if (sweptPreviews) log("scan previews swept: " + sweptPreviews + " row(s) -> expired/failed");
  // task-51：启动清理 >7 天且非活跃的 Unity staging（路径必须在本实例 unity-staging 内、拒符号链接）
  const stagingDir = join(dataDir, "unity-staging");
  const cleanStaging = () => {
    const swept = sweepStaging(repo, stagingDir);
    if (swept.candidates || swept.failed) log("unity staging swept: removed=" + swept.removed + " failed=" + swept.failed + " skipped=" + swept.skipped);
  };
  if (lock.acquired) cleanStaging();
  // task-57：收养历史未登记 staging（stale）；放在 sweep 之后，避免刚收养就被启动 sweep 删掉
  if (lock.acquired) {
    const adopted = adoptLegacyStaging(repo, stagingDir);
    if (adopted.adopted || adopted.skipped) log("unity staging adopted legacy: adopted=" + adopted.adopted + " skipped=" + adopted.skipped + (adopted.errors.length ? " errors=" + adopted.errors.slice(0, 3).join("; ") : ""));
  }
  const recovered = lock.acquired && opts.listen !== false ? repo.recoverInFlight() : 0;

  let app: FastifyInstance | null = null;
  let stagingTimer: NodeJS.Timeout | undefined;
  let searchIndexer: ReturnType<typeof startSearchIndexWorker> | undefined;
  const searchReader = new SearchReader(import.meta.url, dbPath, log);
  const watcher = new InboxWatcher(repo, log);
  const scanChanges = new ScanChanges();
  const runner = new JobRunner({ repo, media, booth, log, pipeline: pipeline ?? undefined, limits, dataDir, scanChanges });
  const close = async () => {
    clearInterval(stagingTimer);
    await Promise.resolve(runner.stop());
    await searchIndexer?.terminate().catch(() => {});
    await searchReader.close().catch(() => {});
    scanChanges.close();
    try { await pipeline?.stop(); } catch { /* noop */ }
    try { await watcher.close(); } catch { /* noop */ }
    try { await app?.close(); } catch { /* noop */ }
    try { db.pragma("wal_checkpoint(TRUNCATE)"); } catch { /* noop */ }
    try { db.close(); } catch { /* noop */ }
    session.release();
    lock.release();
    logStream.end();
    await finished(logStream, { cleanup: true }).catch(() => {});
  };

  if (opts.listen !== false) {
    const fastify = Fastify({ logger: false, bodyLimit: 64 * 1024 * 1024 });
    const LOOPBACK_HOST_RE = /^(?:127\.0\.0\.1|localhost|\[::1\])(?::[0-9]{1,5})?$/i;
    const LOOPBACK_ORIGIN_RE = /^https?:\/\/(?:127\.0\.0\.1|localhost|\[::1\])(?::[0-9]{1,5})?$/i;
    fastify.addHook("onRequest", async (req, reply) => {
      const urlPath = (req.url ?? "").split("?", 1)[0] ?? "";
      if (!urlPath.startsWith("/api/") || urlPath.startsWith("/api/booth-extension/")) return;
      const host = req.headers.host;
      if (host !== undefined && !LOOPBACK_HOST_RE.test(String(host))) {
        return reply.status(403).send({ error: { code: "FORBIDDEN", message: "仅允许本机回环 Host 访问" } });
      }
      const method = req.method.toUpperCase();
      if (method !== "GET" && method !== "HEAD" && method !== "OPTIONS") {
        const origin = req.headers.origin;
        if (origin !== undefined && !LOOPBACK_ORIGIN_RE.test(String(origin))) {
          return reply.status(403).send({ error: { code: "FORBIDDEN", message: "仅允许本机回环 Origin 发起写请求" } });
        }
      }
    });
    registerRoutes(fastify, { repo, media, booth, runner, watcher, log, version: opts.version ?? "0.1.0", dbPath, dataDir, pipeline, cache,
      limits, build: readBuildInfo(), searchReader });
    registerBackupRoutes(fastify, { db, dataDir, log, ownsDataDir: lock.acquired });
    registerLibraryMigrationRoutes(fastify, repo, { ownsDataDir: lock.acquired });
    registerCatalogExportRoutes(fastify, repo);
    registerProjectTimelineRoutes(fastify, { repo, dataDir, log, ownsDataDir: lock.acquired });
    registerMediaCacheRoutes(fastify, { repo, dataDir, log });
    const distDir = opts.webDistDir ?? join(repoRoot, "apps", "web", "dist");
    if (existsSync(join(distDir, "index.html"))) {
      // wildcard 默认 true：否则 /assets/* 不注册，全部落到 SPA 兜底 → JS 以 text/html 返回导致白屏
      await fastify.register(fastifyStatic, { root: distDir, prefix: "/" });
      fastify.setNotFoundHandler((req, reply) => {
        if (req.url.startsWith("/api/")) return reply.status(404).send({ error: { code: "NOT_FOUND", message: "no route " + req.url } });
        return reply.sendFile("index.html");
      });
      log("static web served from " + distDir);
    } else {
      fastify.setNotFoundHandler((req, reply) => {
        if (req.url.startsWith("/api/")) return reply.status(404).send({ error: { code: "NOT_FOUND", message: "no route " + req.url } });
        return reply.header("content-type", "text/html; charset=utf-8").send("<!doctype html><meta charset=\"utf-8\"><title>AssetVault</title><body style=\"font:14px/1.6 system-ui;padding:2rem\"><h1>AssetVault API 已就绪</h1><p>前端未构建：npx vite build --config apps/web/vite.config.ts</p>");
      });
    }
    const port = opts.port ?? Number(process.env.PORT ?? 7317);
    // task-1 C：本机工具没有账号/token 体系 → 非回环监听默认拒绝（显式 ASSETVAULT_ALLOW_REMOTE_LISTEN=1 才放行）。
    const host = assertLocalListenHost(opts.host ?? process.env.HOST ?? "127.0.0.1", {
      allowRemote: process.env.ASSETVAULT_ALLOW_REMOTE_LISTEN === "1",
    });
    app = fastify;
    try { await fastify.listen({ port, host }); }
    catch (e) { await close(); throw e; }
    // v6 租约：只有取得单写入者锁的实例才跑 jobs。未取得锁的实例只提供 HTTP 接口，
    // 否则两个进程会同时领取/接管作业（recoverInFlight 本来就在 lock 分支内）。
    if (lock.acquired) {
      runner.start(400);
      searchIndexer = startSearchIndexWorker(import.meta.url, dbPath, log);
      stagingTimer = setInterval(() => {
        try { cleanStaging(); }
        catch (error) { log("unity staging sweep failed: " + String(error)); }
      }, 60 * 60 * 1000).unref();
    }
    pipeline?.start();
    watcher.sync();
    log("AssetVault up on http://" + host + ":" + port + " (db=" + dbPath + ", seeded=" + seeded + ", recovered=" + recovered + ")");
    if (seededTags > 0) log("default tags seeded: " + seededTags + " (v" + TAGS_SEED_VERSION + ")");
    if (process.env.ASSETVAULT_VERBOSE) console.log("AssetVault up on http://" + host + ":" + port);
    return {
      app, repo, media, booth, runner, watcher, pipeline, cache, dataDir, port, url: "http://" + host + ":" + port, log,
      close,
    };
  }

  log("AssetVault embedded mode (db=" + dbPath + ", seeded=" + seeded + ", tagsSeeded=" + seededTags + ")");
  return {
    app: null, repo, media, booth, runner, watcher, pipeline, cache, dataDir, port: 0, url: "", log,
    close,
  };
}
