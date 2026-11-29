import type { FastifyInstance } from "fastify";
import { CancelledError, TimeoutError } from "../../../../../packages/core/src/abort";
import { AppError } from "../../../../../packages/core/src/contracts";
import { normalizePath } from "../../../../../packages/core/src/pathnorm";
import { REPRODUCTION_MANIFEST_BYTES } from "../../../../../packages/core/src/project-reproduction";
import type { Repo } from "../../db/repo";
import { listAllInventoryFiles, listInventoryItems, listInventoryProjects, inventoryProjectPath } from "../../services/project-inventory";
import { readReproductionManifest, reproduceProject } from "../../services/project-reproduction";
import { checkUnityImportLocations } from "../../services/unity-import-location";
import type { UnityMcp } from "../../services/unity";
import { fail } from "../routes";

const BATCH_SIZE = 100;
const MAX_BULK_FILES = 5000;
const LOOPBACK = new Set(["127.0.0.1", "::1", "::ffff:127.0.0.1", "localhost"]);

export function registerInventoryReportRoutes(app: FastifyInstance, deps: { repo: Repo; unity: () => UnityMcp }): void {
  let reproductionRunning = false;
  app.post<{ Body: { path?: unknown; manifest?: unknown } }>("/api/project-inventory/reproduction",
    { bodyLimit: REPRODUCTION_MANIFEST_BYTES + 64 * 1024 }, async (req, reply) => {
      try {
        const host = new URL("http://" + req.headers.host);
        if (!LOOPBACK.has(req.ip) || !LOOPBACK.has(host.hostname.replace(/^\[|\]$/g, "")) || req.headers.origin !== host.origin) {
          throw new AppError("INVALID_INPUT", "请从本机 AssetVault 页面运行工程复现检查。", 403, { code: "ORIGIN_DENIED" });
        }
        const path = req.body?.path;
        if (typeof path !== "string" || !path.trim() || path.length > 32767 || /[\x00-\x1f]/.test(path)) {
          throw new AppError("INVALID_INPUT", "请选择要检查的 Unity 工程。", 400);
        }
        if (reproductionRunning) throw new AppError("CONFLICT", "另一项工程复现检查正在运行。", 409);
        const manifest = req.body?.manifest === undefined ? undefined : readReproductionManifest(req.body.manifest);
        const disconnected = new AbortController();
        const timeout = AbortSignal.timeout(180_000);
        const close = () => { if (!reply.raw.writableEnded) disconnected.abort(); };
        reply.raw.once("close", close);
        reproductionRunning = true;
        try { return await reproduceProject(deps.repo, path.trim(), manifest, AbortSignal.any([disconnected.signal, timeout])); }
        catch (error) {
          if (timeout.aborted) throw new TimeoutError("检查超过三分钟，请在磁盘空闲后重试。");
          if (disconnected.signal.aborted) throw new CancelledError("已取消工程复现检查。");
          throw error;
        } finally {
          reproductionRunning = false;
          reply.raw.off("close", close);
        }
      } catch (error) { return fail(reply, error); }
    });

  function projectPath(raw: unknown): string {
    if (typeof raw !== "string" || !raw.trim() || raw.includes("\0")) throw new AppError("INVALID_INPUT", "Choose a registered Unity project", 400);
    const path = inventoryProjectPath(raw.trim());
    if (!listInventoryProjects(deps.repo).some((p) => normalizePath(p.path) === normalizePath(path))) {
      throw new AppError("NOT_FOUND", "Project has no inventory records", 404);
    }
    return path;
  }

  app.get<{ Querystring: { path?: string } }>("/api/project-inventory/export", async (req, reply) => {
    try {
      const path = projectPath(req.query.path);
      const items = listInventoryItems(deps.repo, path).map((item) => ({
        ...item,
        files: listAllInventoryFiles(deps.repo, path, item.itemId),
      }));
      const parts = path.split(/[\\/]/).filter(Boolean);
      const report = { exportedAt: new Date().toISOString(), project: { path, name: parts[parts.length - 1] ?? path }, itemCount: items.length, items };
      return reply.header("content-type", "application/json; charset=utf-8")
        .header("content-disposition", 'attachment; filename="assetvault-project-inventory.json"').send(report);
    } catch (e) { return fail(reply, e); }
  });

  app.post<{ Body: { path?: unknown } }>("/api/project-inventory/recheck", async (req, reply) => {
    try {
      const path = projectPath(req.body?.path);
      const items = listInventoryItems(deps.repo, path);
      const records = items.flatMap((item) => listAllInventoryFiles(deps.repo, path, item.itemId).map((file) => ({ itemId: item.itemId, title: item.title, ...file })));
      if (records.length > MAX_BULK_FILES) throw new AppError("INVALID_INPUT", `Bulk recheck is limited to ${MAX_BULK_FILES} recorded GUIDs; export and check smaller items individually`, 413);
      const current: Array<{ itemId: number; title: string; guid: string; recordedPath: string; state: string; path?: string }> = [];
      for (let i = 0; i < records.length; i += BATCH_SIZE) {
        const batch = records.slice(i, i + BATCH_SIZE);
        const checked = await checkUnityImportLocations(deps.unity(), path, batch);
        current.push(...checked.map((row, j) => ({ itemId: batch[j].itemId, title: batch[j].title, guid: row.guid, recordedPath: batch[j].path, state: row.state, ...(row.state === "missing" ? {} : { path: row.path }) })));
      }
      return {
        checkedAt: new Date().toISOString(), project: { path }, total: current.length,
        unchanged: current.filter((row) => row.state === "unchanged").length,
        moved: current.filter((row) => row.state === "moved").length,
        missing: current.filter((row) => row.state === "missing").length,
        results: current,
      };
    } catch (e) { return fail(reply, e); }
  });
}
