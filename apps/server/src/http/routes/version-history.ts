import type { FastifyInstance } from "fastify";
import type { Repo } from "../../db/repo";
import { fail } from "../routes";
import { listVersionHistory, rollbackVersionHistory } from "../../services/version-history";

export function registerVersionHistoryRoutes(app: FastifyInstance, repo: Repo): void {
  app.get<{ Params: { id: string }; Querystring: { limit?: string } }>("/api/items/:id/version-history", async (req, reply) => {
    try {
      if (!/^\d+$/.test(req.params.id)) return reply.status(400).send({ error: { code: "INVALID_INPUT", message: "Invalid item id" } });
      const itemId = Number(req.params.id);
      const limit = req.query.limit === undefined ? 100 : Number(req.query.limit);
      if (!Number.isSafeInteger(limit) || limit < 1 || limit > 500) return reply.status(400).send({ error: { code: "INVALID_INPUT", message: "limit must be between 1 and 500" } });
      return listVersionHistory(repo, itemId, limit);
    } catch (err) { return fail(reply, err); }
  });
  app.post<{ Params: { id: string; eventId: string }; Body: { confirm?: unknown; expectedVersion?: unknown } }>("/api/items/:id/version-history/:eventId/rollback", async (req, reply) => {
    try {
      if (!/^\d+$/.test(req.params.id) || !/^\d+$/.test(req.params.eventId)) return reply.status(400).send({ error: { code: "INVALID_INPUT", message: "Invalid rollback identifiers" } });
      if (req.body?.confirm !== true || !Number.isSafeInteger(req.body.expectedVersion) || Number(req.body.expectedVersion) < 1) {
        return reply.status(400).send({ error: { code: "INVALID_INPUT", message: "confirm: true and expectedVersion are required" } });
      }
      return rollbackVersionHistory(repo, Number(req.params.id), Number(req.params.eventId), Number(req.body.expectedVersion));
    } catch (err) { return fail(reply, err); }
  });
}
