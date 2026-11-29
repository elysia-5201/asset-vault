import type { FastifyInstance, FastifyReply } from "fastify";
import { AppError } from "../../../../../packages/core/src/contracts";
import type { Repo } from "../../db/repo";
import { maintainLibrary, MAX_LIBRARY_MAINTENANCE_ITEMS } from "../../services/library-maintenance";
import { fail } from "../routes";

export function registerLibraryMaintenanceRoutes(app: FastifyInstance, repo: Repo, log: (message: string) => void) {
  app.post("/api/library/maintenance", async (req, reply: FastifyReply) => {
    try {
      const body = (req.body && typeof req.body === "object" ? req.body : {}) as Record<string, unknown>;
      if (body.confirm !== true) throw new AppError("INVALID_INPUT", "请明确确认库维护操作。", 400);
      if (body.scope !== "all" && body.scope !== "uncategorized") throw new AppError("INVALID_INPUT", "请选择全部商品或仅未分类商品。", 400);
      const limit = body.limit === undefined ? 500 : Number(body.limit);
      const offset = body.offset === undefined ? 0 : Number(body.offset);
      if (!Number.isSafeInteger(limit) || limit < 1 || limit > MAX_LIBRARY_MAINTENANCE_ITEMS) {
        throw new AppError("INVALID_INPUT", `limit 必须为 1..${MAX_LIBRARY_MAINTENANCE_ITEMS}。`, 400);
      }
      if (!Number.isSafeInteger(offset) || offset < 0) throw new AppError("INVALID_INPUT", "offset 无效。", 400);
      return await maintainLibrary(repo, { scope: body.scope, limit, offset, log });
    } catch (err) { return fail(reply, err); }
  });
}
