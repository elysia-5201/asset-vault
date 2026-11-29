import type { FastifyInstance } from "fastify";
import { AppError } from "../../../../../packages/core/src/contracts";
import { inventoryProjectPath } from "../../services/project-inventory";
import { readUnityDependencyGraph, readUnityDirectDependents } from "../../services/unity-dependencies";
import { itemDependencyReport } from "../../services/unity-dependencies";
import type { Repo } from "../../db/repo";
import type { UnityMcp } from "../../services/unity";
import { fail } from "../routes";

export function registerUnityDependencyRoutes(app: FastifyInstance, deps: { unity: () => UnityMcp; repo: Repo }): void {
  app.get<{ Params: { id: string } }>("/api/items/:id/dependencies", async (req, reply) => {
    try {
      const id = Number(req.params.id);
      if (!Number.isSafeInteger(id) || id <= 0) throw new AppError("INVALID_INPUT", "素材编号无效", 400);
      if (!deps.repo.itemRow(id)) throw new AppError("NOT_FOUND", "素材条目不存在", 404);
      return itemDependencyReport(deps.repo, id);
    } catch (error) { return fail(reply, error); }
  });
  app.get<{ Querystring: { path?: string; assetPath?: string } }>("/api/unity/dependencies", async (req, reply) => {
    try {
      if (typeof req.query.path !== "string" || !req.query.path.trim() || req.query.path.includes("\0")) {
        throw new AppError("INVALID_INPUT", "请选择 Unity 工程", 400);
      }
      const path = inventoryProjectPath(req.query.path.trim());
      return await readUnityDependencyGraph(deps.unity(), path, req.query.assetPath);
    } catch (error) { return fail(reply, error); }
  });
  app.get<{ Querystring: { path?: string; assetPath?: string } }>("/api/unity/dependents", async (req, reply) => {
    try {
      if (typeof req.query.path !== "string" || !req.query.path.trim() || req.query.path.includes("\0")) {
        throw new AppError("INVALID_INPUT", "Choose a Unity project.", 400);
      }
      const path = inventoryProjectPath(req.query.path.trim());
      return await readUnityDirectDependents(deps.unity(), path, req.query.assetPath);
    } catch (error) { return fail(reply, error); }
  });
}
