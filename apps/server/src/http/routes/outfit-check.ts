import type { FastifyInstance } from "fastify";
import { AppError } from "../../../../../packages/core/src/contracts";
import type { Repo } from "../../db/repo";
import { checkOutfit, collectOutfit } from "../../services/outfit-check";
import { fail } from "../routes";

function projectOf(value: unknown): string | undefined {
  if (value === undefined || value === "") return undefined;
  if (typeof value !== "string" || value.length > 4096 || value.includes("\0") || !value.trim()) {
    throw new AppError("INVALID_INPUT", "Unity 工程路径无效", 400);
  }
  return value.trim();
}

function idOf(raw: string): number {
  const id = Number(raw);
  if (!Number.isSafeInteger(id) || id <= 0) throw new AppError("INVALID_INPUT", "搭配编号无效", 400);
  return id;
}

export function registerOutfitCheckRoutes(app: FastifyInstance, repo: Repo): void {
  app.get<{ Params: { id: string }; Querystring: { projectPath?: string } }>("/api/loadouts/:id/check", async (req, reply) => {
    try {
      reply.header("Cache-Control", "no-store");
      return await checkOutfit(repo, idOf(req.params.id), projectOf(req.query.projectPath));
    } catch (error) { return fail(reply, error); }
  });
  app.post<{ Params: { id: string }; Body: { expectedVersion?: number; projectPath?: string } }>("/api/loadouts/:id/collect", async (req, reply) => {
    try {
      const version = req.body?.expectedVersion;
      if (typeof version !== "number" || !Number.isSafeInteger(version) || version <= 0) {
        throw new AppError("INVALID_INPUT", "请先刷新搭配方案", 400);
      }
      return await collectOutfit(repo, idOf(req.params.id), version, projectOf(req.body.projectPath));
    } catch (error) { return fail(reply, error); }
  });
}
