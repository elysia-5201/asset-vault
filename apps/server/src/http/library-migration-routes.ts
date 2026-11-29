import type { FastifyInstance, FastifyReply } from "fastify";
import { AppError } from "../../../../packages/core/src/contracts";
import type { Repo } from "../db/repo";
import { applyLibraryMigration, previewLibraryMigration } from "../services/library-migration";
import { fail } from "./routes";

function invalid(message: string) { return new AppError("INVALID_INPUT", message, 400); }
function localOrigin(origin: string | undefined, host: string | undefined) {
  if (!origin) return false;
  try {
    const u = new URL(origin), h = new URL("http://" + (host ?? ""));
    return u.protocol === "http:" && new Set(["localhost", "127.0.0.1", "::1"]).has(u.hostname.replace(/^\[|\]$/g, "")) && u.host.toLowerCase() === h.host.toLowerCase();
  } catch { return false; }
}
async function withAbort<T>(reply: FastifyReply, run: (signal: AbortSignal) => Promise<T>) {
  const abort = new AbortController(), onClose = () => { if (!reply.raw.writableEnded) abort.abort(); };
  reply.raw.once("close", onClose);
  try { return await run(abort.signal); } catch (e) { return fail(reply, e); }
  finally { reply.raw.off("close", onClose); }
}

export function registerLibraryMigrationRoutes(app: FastifyInstance, repo: Repo, options: { ownsDataDir: boolean }) {
  app.addHook("preHandler", async (req, reply) => {
    if (req.url.startsWith("/api/library-migration") && req.method !== "GET" && !localOrigin(req.headers.origin, req.headers.host))
      return reply.status(403).send({ error: { code: "ORIGIN_DENIED", message: "Migration actions require a loopback origin" } });
  });
  app.get("/api/library-migration/roots", async () => ({ roots: repo.listRoots({ includeDisabled: true }) }));
  app.post("/api/library-migration/preview", (req, reply) => withAbort(reply, async signal => {
    const body = req.body as Record<string, unknown> | null;
    if (!body || !Number.isSafeInteger(body.sourceRootId) || Number(body.sourceRootId) <= 0 || typeof body.directory !== "string" || !body.directory.trim() || body.directory.includes("\0"))
      throw invalid("Choose a registered source root and an existing destination directory");
    return previewLibraryMigration(repo, Number(body.sourceRootId), body.directory, signal);
  }));
  app.post("/api/library-migration/apply", (req, reply) => withAbort(reply, async signal => {
    if (!options.ownsDataDir) return reply.status(409).send({ error: { code: "DATA_DIR_BUSY", message: "Migration apply requires exclusive data directory ownership" } });
    const body = req.body as Record<string, unknown> | null;
    if (!body || typeof body.previewId !== "string" || !Array.isArray(body.selections) || body.selections.some(x => !Number.isSafeInteger(x) || Number(x) <= 0))
      throw invalid("Migration preview and selected asset IDs are required");
    return applyLibraryMigration(repo, body.previewId, body.selections as number[], signal);
  }));
}
