import type { FastifyInstance } from "fastify";
import type { Repo } from "../../db/repo";
import { getRunView } from "../../services/structure";
import { fail } from "../routes";

function objectJson(value: string | null | undefined): Record<string, unknown> | null {
  try {
    const parsed: unknown = JSON.parse(value ?? "");
    return parsed && typeof parsed === "object" && !Array.isArray(parsed) ? parsed as Record<string, unknown> : null;
  } catch { return null; }
}
function jsonValue(value: string | null | undefined): unknown {
  try { return JSON.parse(value ?? "null"); } catch { return value ?? null; }
}

export function registerImportReportRoutes(app: FastifyInstance, repo: Repo): void {
  app.get<{ Params: { id: string } }>("/api/import-runs/:id/report", async (req, reply) => {
    try {
      const id = Number(req.params.id);
      if (!Number.isSafeInteger(id) || id <= 0) return reply.status(400).send({ error: { code: "INVALID_INPUT", message: "Invalid import run id" } });
      const view = getRunView(repo, id);
      if (!view) return reply.status(404).send({ error: { code: "NOT_FOUND", message: "Import run not found" } });
      const counts: Record<string, number> = {};
      const units = view.items.map((item) => {
        counts[item.status] = (counts[item.status] ?? 0) + 1;
        const detail = objectJson(item.detail_json);
        return {
          unitId: item.unit_id, name: item.unit_name, sourcePath: item.path, destination: item.rel_path,
          status: item.status, startedAt: item.started_at, finishedAt: item.finished_at, error: item.error,
          locations: Array.isArray(detail?.locations) ? detail.locations : [],
          folderRename: detail?.folderRename ?? null,
        };
      });
      const report = {
        reportVersion: 1, generatedAt: new Date().toISOString(),
        run: {
          id: view.run.id, planId: view.run.plan_id, projectId: view.run.project_id, projectPath: view.run.project_path,
          status: view.run.status, startedAt: view.run.started_at, finishedAt: view.run.finished_at,
          verificationScope: view.run.verification_scope ?? null, checkedCount: view.run.checked_count ?? 0,
          expectedCount: view.run.expected_count ?? 0, resultSummary: objectJson(view.run.summary_json),
          consoleErrors: jsonValue(view.run.console_errors),
        },
        summary: { units: units.length, byStatus: counts }, units,
      };
      return reply.header("content-type", "application/json; charset=utf-8")
        .header("content-disposition", `attachment; filename="assetvault-import-run-${id}.json"`).send(report);
    } catch (e) { return fail(reply, e); }
  });
}
