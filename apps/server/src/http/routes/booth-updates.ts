import type { FastifyInstance } from "fastify";
import type { Repo } from "../../db/repo";

export function registerBoothUpdateRoutes(app: FastifyInstance, repo: Repo): void {
  app.get("/api/booth-updates", async (req) => {
    const raw = Number((req.query as { limit?: string }).limit ?? 100);
    const limit = Number.isFinite(raw) ? Math.max(1, Math.min(250, Math.floor(raw))) : 100;
    return { updates: repo.listRecentUpdates(limit) };
  });
}
