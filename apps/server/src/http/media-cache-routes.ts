/** 托管缩略图缓存维护路由（独立注册；只从 server.ts 接线）。 */
import type { FastifyInstance } from "fastify";
import { join } from "node:path";
import type { Repo } from "../db/repo";
import { scanMediaCache, previewMediaCache, cleanupMediaCache, compactMediaLibrary } from "../services/media-cache";

const LOOPBACK_HOST_RE = /^(?:127\.0\.0\.1|localhost|\[::1\])(?::[0-9]{1,5})?$/i;
const LOOPBACK_ORIGIN_RE = /^https?:\/\/(?:127\.0\.0\.1|localhost|\[::1\])(?::[0-9]{1,5})?$/i;
const LOOPBACK_IPS = new Set(["127.0.0.1", "::1", "::ffff:127.0.0.1"]);

function isLoopbackRequest(req: { ip?: string; headers: { host?: string | string[]; origin?: string | string[] } }): boolean {
  if (req.ip !== undefined && !LOOPBACK_IPS.has(req.ip)) return false;
  if (req.headers.host !== undefined && !LOOPBACK_HOST_RE.test(String(req.headers.host))) return false;
  if (req.headers.origin !== undefined && !LOOPBACK_ORIGIN_RE.test(String(req.headers.origin))) return false;
  return true;
}

export function registerMediaCacheRoutes(app: FastifyInstance, deps: { repo: Repo; dataDir: string; log: (m: string) => void }): void {
  const mediaRoot = join(deps.dataDir, "media");
  app.get("/api/media-cache", async () => scanMediaCache(mediaRoot, deps.repo));
  app.post("/api/media-cache/preview", async () => previewMediaCache(mediaRoot, deps.repo));
  app.post("/api/media-cache/cleanup", async (req, reply) => {
    const b = (req.body ?? {}) as Record<string, unknown>;
    if (b.path !== undefined || b.paths !== undefined) return reply.status(400).send({ error: { code: "INVALID_INPUT", message: "不接受客户端路径" } });
    if (b.confirm !== true) return reply.status(400).send({ error: { code: "INVALID_INPUT", message: "confirm=true 必填" } });
    try { return await cleanupMediaCache(mediaRoot, deps.repo, { token: String(b.token ?? ""), confirm: true }); }
    catch (e) { return reply.status(400).send({ error: { code: "INVALID_INPUT", message: String((e as Error)?.message ?? e) } }); }
  });
  app.post("/api/media/compact", async (req, reply) => {
    if (!isLoopbackRequest(req)) {
      return reply.status(403).send({ error: { code: "FORBIDDEN", message: "仅允许本机回环访问" } });
    }
    try {
      const result = await compactMediaLibrary(mediaRoot, deps.repo);
      deps.log(`media compact: scanned=${result.scanned} compressed=${result.compressed} saved=${result.bytesSaved} emptyDirsRemoved=${result.emptyDirsRemoved}`);
      return result;
    } catch (e) {
      return reply.status(400).send({ error: { code: "INVALID_INPUT", message: String((e as Error)?.message ?? e) } });
    }
  });
}
