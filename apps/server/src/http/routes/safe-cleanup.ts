import type { FastifyInstance, FastifyReply } from "fastify";
import { AppError } from "../../../../../packages/core/src/contracts";
import type { Repo } from "../../db/repo";
import { executeSafeCleanup, previewOrphanFiles, previewSafeCleanup, type SafeCleanupView } from "../../services/safe-cleanup";
import { fail } from "../routes";

export function registerSafeCleanupRoutes(app: FastifyInstance, repo: Repo) {
  app.post("/api/safe-cleanup/preview", async (req, reply) => {
    try {
      const body = req.body as Record<string, unknown> | null;
      const view = body?.view ?? "duplicates";
      if (view !== "duplicates" && view !== "unused") throw new AppError("INVALID_INPUT", "view must be duplicates or unused.", 400);
      return await previewSafeCleanup(repo, view as SafeCleanupView);
    }
    catch (err) { return fail(reply, err); }
  });
  app.post("/api/safe-cleanup/orphans", async (req, reply) => {
    try {
      const body = req.body as Record<string, unknown> | null;
      const rootId = body?.rootId;
      if (typeof rootId !== "number" || !Number.isSafeInteger(rootId) || rootId <= 0) throw new AppError("INVALID_INPUT", "rootId must be a positive integer.", 400);
      return await previewOrphanFiles(repo, rootId);
    } catch (err) { return fail(reply, err); }
  });
  app.post("/api/safe-cleanup/execute", async (req, reply: FastifyReply) => {
    try {
      const body = req.body as Record<string, unknown> | null;
      if (!body || typeof body !== "object" || Array.isArray(body) || typeof body.token !== "string" || !Array.isArray(body.assetIds) ||
        !body.assetIds.every((id) => typeof id === "number" && Number.isSafeInteger(id) && id > 0)) {
        throw new AppError("INVALID_INPUT", "Provide a preview token and assetIds.", 400);
      }
      return await executeSafeCleanup(repo, body.token, body.assetIds as number[]);
    } catch (err) { return fail(reply, err); }
  });
}
