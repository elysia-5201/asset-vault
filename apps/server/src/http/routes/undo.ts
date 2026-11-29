import type { FastifyInstance } from "fastify";
import type { Repo } from "../../db/repo";
import { fail } from "../routes";
import { listUndoOperations, undoOperation } from "../../services/undo";

export function registerUndoRoutes(app: FastifyInstance, repo: Repo): void {
  app.get("/api/undo", async (_req, reply) => {
    try { return { operations: listUndoOperations(repo) }; }
    catch (err) { return fail(reply, err); }
  });
  app.post<{ Params: { id: string } }>("/api/undo/:id", async (req, reply) => {
    try {
      if (!req.body || typeof req.body !== "object" || (req.body as { confirm?: unknown }).confirm !== true) {
        return reply.status(400).send({ error: { code: "INVALID_INPUT", message: "请确认撤销（confirm: true）" } });
      }
      if (!/^\d+$/.test(req.params.id)) return reply.status(400).send({ error: { code: "INVALID_INPUT", message: "撤銷記錄編號無效" } });
      const id = Number(req.params.id);
      if (!Number.isSafeInteger(id) || id < 1) return reply.status(400).send({ error: { code: "INVALID_INPUT", message: "撤銷記錄編號無效" } });
      return undoOperation(repo, id);
    } catch (err) { return fail(reply, err); }
  });
}
