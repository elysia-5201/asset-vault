import type { FastifyInstance } from "fastify";
import type { Repo } from "../db/repo";
import { exportCatalogCsv, exportCatalogJson } from "../services/catalog-export";

export function registerCatalogExportRoutes(app: FastifyInstance, repo: Repo) {
  app.get<{ Querystring: { format?: string; includeLocalPaths?: string } }>("/api/export/catalog", async (req, reply) => {
    const format = req.query.format ?? "json", include = req.query.includeLocalPaths ?? "0";
    if (format !== "json" && format !== "csv") return reply.status(400).send({ error: { code: "INVALID_INPUT", message: "format must be json or csv" } });
    if (include !== "0" && include !== "1") return reply.status(400).send({ error: { code: "INVALID_INPUT", message: "includeLocalPaths must be 0 or 1" } });
    const includeLocalPaths = include === "1", date = new Date().toISOString().slice(0, 10);
    reply.header("cache-control", "no-store").header("content-disposition", `attachment; filename="assetvault-catalog-${date}.${format}"`);
    if (format === "csv") return reply.type("text/csv; charset=utf-8").send(exportCatalogCsv(repo, includeLocalPaths));
    return reply.type("application/json; charset=utf-8").send(JSON.stringify(exportCatalogJson(repo, includeLocalPaths), null, 2));
  });
}
