import type { FastifyInstance } from "fastify";
import { basename, join } from "node:path";
import { AppError } from "../../../../../packages/core/src/contracts";
import { normalizePath } from "../../../../../packages/core/src/pathnorm";
import type { Repo } from "../../db/repo";
import { associateLoadoutImportPlans, validateLoadoutImportRequest, validateLoadoutImportUnits } from "../../services/loadout-imports";
import { ProjectAssetSync } from "../../services/project-asset-sync";
import { inventoryProjectPath, listInventoryFiles, listInventoryItems, listInventoryProjects, requireInventoryFile } from "../../services/project-inventory";
import { itemUsage, projectUsage, scanProjectUsage } from "../../services/projectusage";
import {
  applyPlanRisk, cancelImportRun, confirmImportPlan, createImportPlanBatch,
  getPlanView, getRunView, precheckImportPlanWithRisk, retryImportFolderRename, sweepStaging,
} from "../../services/structure";
import {
  listUnityPackageCandidates, matchAvatarByText, redactUrlCredentials, sanitizeMcpUrl,
  unityEditorInfo, unityEndpointPlan, UnityMcp, unityMcpBoundary, type UnityEndpointPlan,
} from "../../services/unity";
import { checkUnityImportLocations, locateUnityImportAsset } from "../../services/unity-import-location";
import { findUnitySelectionSources, locateItemInUnity } from "../../services/unity-selection-sources";
import { toInt } from "../../util";
import { fail } from "../routes";
import { registerAvatarHealthRoutes } from "./avatar-health";
import { registerUnityDependencyRoutes } from "./unity-dependencies";

const UNITY_IMPORT_MIGRATION = {
  plan: "POST /api/import-plans {unitIds, projectPath}",
  confirm: "POST /api/import-plans/:id/confirm {riskAck:true}",
  execute: "POST /api/import-plans/:id/execute → 202 {jobId, planId}",
  workbench: "前端「头像工作台」：按单元勾选 → 看风险 → 确认 → 执行",
};

export interface UnityWorkbenchRouteDeps {
  repo: Repo;
  dataDir: string;
  unityForImport?: () => UnityMcp;
  inventoryUnity: () => UnityMcp;
}

export function registerUnityWorkbenchRoutes(app: FastifyInstance, deps: UnityWorkbenchRouteDeps): void {
  const { repo, inventoryUnity } = deps;

  const avatarLite = () => (repo.listAvatars() as any[]).map((a) => ({ id: Number(a.id), name: String(a.name), aliases: (a.aliases ?? []) as string[] }));
  const projectAvatarOf = (projectPath?: string | null) => (projectPath ? matchAvatarByText(avatarLite(), String(projectPath)) : null);
  const unityEndpoints = () => unityEndpointPlan(repo);

  // ---------- projects & usage ----------
  app.get("/api/projects", async () => ({ projects: repo.listProjects() }));
  app.post("/api/projects", async (req, reply) => {
    try { const b = (req.body ?? {}) as any; return { id: repo.ensureProject(String(b.name ?? basename(String(b.path))), String(b.path)) }; }
    catch (e) { return fail(reply, e); }
  });
  app.post("/api/projects/:id/imports", async (req, reply) => {
    try {
      const b = (req.body ?? {}) as any;
      repo.addProjectImport(toInt((req.params as any).id, 0), toInt(b.itemId, 0), b.assetId ? toInt(b.assetId, 0) : null, b.note ?? null);
      return { ok: true };
    } catch (e) { return fail(reply, e); }
  });

  const projectAssetSync = new ProjectAssetSync(repo);
  app.addHook("onClose", () => projectAssetSync.close());

  app.post("/api/projects/:id/scan-usage", async (req, reply) => {
    try {
      const b = (req.body ?? {}) as any;
      const budgetMs = b?.budgetMs !== undefined ? toInt(b.budgetMs, 0) : 0;
      const id = toInt((req.params as any).id, 0);
      const report = await scanProjectUsage(repo, id, budgetMs > 0 ? { budgetMs } : {});
      projectAssetSync.refreshLibraryLinks(id);
      return report;
    } catch (e) { return fail(reply, e); }
  });
  app.get("/api/items/:id/usage", async (req, reply) => {
    try {
      const itemId = toInt((req.params as any).id, 0);
      if (!itemId) return reply.status(400).send({ error: { code: "INVALID_INPUT", message: "id 非法" } });
      return { itemId, projects: itemUsage(repo, itemId) };
    } catch (e) { return fail(reply, e); }
  });
  app.get("/api/projects/:id/usage", async (req, reply) => {
    try {
      const projectId = toInt((req.params as any).id, 0);
      const p = (repo.listProjects() as any[]).find((x) => Number(x.id) === projectId);
      if (!p) return reply.status(404).send({ error: { code: "NOT_FOUND", message: "工程不存在" } });
      return { projectId, name: String(p.name ?? ""), items: projectUsage(repo, projectId) };
    } catch (e) { return fail(reply, e); }
  });

  function inventoryPath(value: unknown): string {
    if (typeof value !== "string" || !value.trim() || value.includes("\0")) {
      throw new AppError("INVALID_INPUT", "请选择 Unity 工程", 400);
    }
    return inventoryProjectPath(value.trim());
  }
  function inventoryItemId(value: unknown): number {
    const id = typeof value === "string" || typeof value === "number" ? Number(value) : NaN;
    if (!Number.isSafeInteger(id) || id <= 0) throw new AppError("INVALID_INPUT", "素材编号无效", 400);
    return id;
  }

  registerUnityDependencyRoutes(app, { repo, unity: inventoryUnity });
  registerAvatarHealthRoutes(app, () => deps.unityForImport?.() ?? new UnityMcp(unityMcpBoundary(repo).urls, 16000));

  app.get<{ Querystring: { path?: string; q?: string; offset?: string } }>("/api/project-inventory/sync", async (req, reply) => {
    try {
      reply.header("cache-control", "no-store");
      const path = inventoryPath(req.query.path);
      const offset = Number(req.query.offset ?? 0);
      if (!Number.isSafeInteger(offset) || offset < 0) throw new AppError("INVALID_INPUT", "页码无效", 400);
      return projectAssetSync.page(path, typeof req.query.q === "string" ? req.query.q.slice(0, 200) : "", offset);
    } catch (e) { return fail(reply, e); }
  });
  app.post<{ Body: { path?: unknown; enabled?: unknown } }>("/api/project-inventory/sync", async (req, reply) => {
    try {
      const body = req.body ?? {};
      const path = inventoryPath(body.path);
      if (body.enabled === true) await projectAssetSync.start(path);
      else if (body.enabled === false) await projectAssetSync.stop(path);
      else throw new AppError("INVALID_INPUT", "同步状态无效", 400);
      return projectAssetSync.page(path);
    } catch (e) { return fail(reply, e); }
  });
  app.post<{ Params: { id: string }; Body: { projectPath?: unknown } }>("/api/items/:id/locate-in-unity", async (req, reply) => {
    try {
      return await locateItemInUnity(repo, inventoryUnity(), inventoryItemId(req.params.id), inventoryPath(req.body?.projectPath));
    } catch (e) { return fail(reply, e); }
  });
  app.post<{ Body: { path?: unknown; guid?: unknown } }>("/api/project-inventory/sync/locate", async (req, reply) => {
    try {
      const path = inventoryPath(req.body?.path);
      const guid = typeof req.body?.guid === "string" ? req.body.guid : "";
      projectAssetSync.requireFile(path, guid);
      return await locateUnityImportAsset(inventoryUnity(), path, guid);
    } catch (e) { return fail(reply, e); }
  });
  app.get("/api/project-inventory/projects", async () => ({ projects: listInventoryProjects(repo) }));
  app.get<{ Querystring: { path?: string } }>("/api/project-inventory", async (req, reply) => {
    try { return { items: listInventoryItems(repo, inventoryPath(req.query.path)) }; }
    catch (e) { return fail(reply, e); }
  });
  app.get<{ Querystring: { path?: string; itemId?: string; offset?: string; check?: string } }>("/api/project-inventory/files", async (req, reply) => {
    try {
      const path = inventoryPath(req.query.path);
      const offset = Number(req.query.offset ?? 0);
      if (!Number.isSafeInteger(offset) || offset < 0) throw new AppError("INVALID_INPUT", "页码无效", 400);
      const files = listInventoryFiles(repo, path, inventoryItemId(req.query.itemId), offset);
      if (req.query.check !== "1") return files;
      return { ...files, current: await checkUnityImportLocations(inventoryUnity(), path, files.files) };
    } catch (e) { return fail(reply, e); }
  });
  app.post<{ Body: { path?: unknown; itemId?: unknown; guid?: unknown } }>("/api/project-inventory/locate", async (req, reply) => {
    try {
      const body = req.body ?? {};
      const path = inventoryPath(body.path);
      const guid = typeof body.guid === "string" ? body.guid : "";
      requireInventoryFile(repo, path, inventoryItemId(body.itemId), guid);
      return await locateUnityImportAsset(inventoryUnity(), path, guid);
    } catch (e) { return fail(reply, e); }
  });

  // ---------- Unity status / selection / packages ----------
  async function readUnityStatus(u: UnityMcp, plan: UnityEndpointPlan) {
    const base = { endpoint: sanitizeMcpUrl(u.endpoint), candidates: plan.candidates, dropped: plan.dropped.length, allowRemote: plan.allowRemote };
    try {
      const editor = await unityEditorInfo(u);
      if (!editor.projectPath) throw new Error("Unity 未返回当前工程");
      const proj = (repo.listProjects() as any[]).find((p) => p.path_norm === normalizePath(editor.projectPath));
      return { ok: true, ...base, endpoint: editor.endpoint, serverName: u.serverName, editor, projectAvatar: projectAvatarOf(editor.projectPath), projectId: proj?.id ?? null, registered: !!proj };
    } catch (e) {
      return { ok: false, ...base, serverName: "", error: redactUrlCredentials(String((e as Error)?.message ?? e)), projectAvatar: null };
    }
  }
  let statusMonitor: {
    key: string;
    client: UnityMcp;
    pending?: ReturnType<typeof readUnityStatus>;
  } | undefined;
  app.get<{ Querystring: { monitor?: string } }>("/api/unity/status", async (req, reply) => {
    reply.header("cache-control", "no-store");
    const plan = unityEndpoints();
    if (req.query.monitor !== "1") return readUnityStatus(new UnityMcp(plan.urls, 8000), plan);

    const key = JSON.stringify([plan.urls, plan.allowRemote, plan.dropped]);
    if (statusMonitor?.key !== key) statusMonitor = { key, client: new UnityMcp(plan.urls, 2200) };
    const monitor = statusMonitor;
    monitor.pending ??= readUnityStatus(monitor.client, plan).then((status) => {
      if (!status.ok) monitor.client = new UnityMcp(plan.urls, 2200);
      return status;
    }).finally(() => { monitor.pending = undefined; });
    return monitor.pending;
  });

  app.post("/api/unity/selection-sources", async (_req, reply) => {
    const abort = new AbortController();
    const onClose = () => { if (!reply.raw.writableEnded) abort.abort(); };
    reply.raw.once("close", onClose);
    try { return await findUnitySelectionSources(repo, abort.signal); }
    catch (err) { return fail(reply, err); }
    finally { reply.raw.off("close", onClose); }
  });

  app.get("/api/unity/packages", async (req, reply) => {
    try {
      const q = req.query as any;
      const itemId = toInt(q.itemId, 0);
      if (!itemId) return reply.status(400).send({ error: { code: "INVALID_INPUT", message: "itemId 必填" } });
      const projectAvatar = projectAvatarOf(q.project ? String(q.project) : null);
      const scan = await listUnityPackageCandidates(repo, itemId, {
        avatars: avatarLite(), projectAvatarId: projectAvatar?.id ?? null,
        refresh: q.refresh === "1" || q.refresh === "true",
      });
      return {
        itemId, projectAvatar, scanErrors: scan.scanErrors,
        packages: scan.packages.map((p) => ({ ...p, avatar: p.avatar ?? null, matched: !!p.matched })),
      };
    } catch (e) { return fail(reply, e); }
  });

  app.post("/api/unity/import", async (_req, reply) => reply.status(409).send({
    error: {
      code: "UNITY_IMPORT_REQUIRES_PLAN",
      message: "直接导入接口已弃用：它跳过计划快照、风险确认与作业验证。请改用 /api/import-plans（建计划 → confirm → execute），或从前端「头像工作台」导入。",
      migration: UNITY_IMPORT_MIGRATION,
    },
  }));

  // ---------- 工作台 / 导入计划 / 执行记录 / staging ----------
  app.post("/api/workbench/scan", async (req, reply) => {
    try {
      const b = (req.body ?? {}) as any;
      const itemId = toInt(b.itemId, 0);
      if (!itemId || !repo.getItem(itemId)) {
        return reply.status(400).send({ error: { code: "INVALID_INPUT", message: "itemId 无效或条目不存在" } });
      }
      const active = repo.findInflightStructureJob(itemId);
      if (active) return reply.status(202).send({ jobId: active.id, itemId, state: active.state, reused: true });
      let job: any;
      try {
        job = repo.createJob("structure", itemId, { itemId, refresh: b.refresh === true }, 20);
      } catch (e) {
        if (String((e as any)?.code ?? "").includes("SQLITE_CONSTRAINT")) {
          const existing = repo.findInflightStructureJob(itemId);
          if (existing) return reply.status(202).send({ jobId: existing.id, itemId, state: existing.state, reused: true });
        }
        throw e;
      }
      return reply.status(202).send({ jobId: job.id, itemId, state: job.state });
    } catch (e) { return fail(reply, e); }
  });

  app.post("/api/workbench/scan-all", async (req, reply) => {
    try {
      const b = (req.body ?? {}) as any;
      const onlyMissing = b.onlyMissing === true;
      const inflight = repo.findInflightStructureAllJob();
      if (inflight) {
        return reply.status(409).send({ error: { code: "CONFLICT", message: "已有批量结构分析作业在跑", jobId: inflight.id } });
      }
      const job = repo.createJob("structure", null, { all: true, onlyMissing }, 15);
      return reply.status(202).send({ jobId: job.id, onlyMissing });
    } catch (e) { return fail(reply, e); }
  });

  app.get("/api/workbench/avatars", async (req) => {
    const q = req.query as any;
    const itemId = q.itemId ? toInt(q.itemId, 0) || undefined : undefined;
    return repo.workbenchAvatarCounts(itemId);
  });

  app.get("/api/workbench/units", async (req) => {
    const q = req.query as any;
    const rows = repo.listUnits({
      itemId: q.itemId ? toInt(q.itemId, 0) || undefined : undefined,
      avatarId: q.avatarId ? toInt(q.avatarId, 0) || undefined : undefined,
      policy: q.policy ? String(q.policy) : undefined,
      level: q.level ? String(q.level) : undefined,
      itemStatus: q.itemStatus ? String(q.itemStatus) : undefined,
      q: q.q ? String(q.q).slice(0, 200) : undefined,
      limit: q.limit ? Math.min(2000, toInt(q.limit, 1000)) : 1000,
      offset: q.offset ? Math.max(0, toInt(q.offset, 0)) : 0,
    });
    const safe = (t: any) => { try { return JSON.parse(String(t ?? "null")); } catch { return null; } };
    const variants = repo.listUnitVariantIds(rows.map((u) => Number(u.id)));
    return rows.map((u) => ({
      id: Number(u.id), assetId: Number(u.asset_id), itemId: u.item_id ?? null,
      relPath: String(u.rel_path), format: String(u.format), kind: String(u.kind), name: String(u.name),
      size: Number(u.size) || 0, fingerprint: u.fingerprint ?? null,
      policy: String(u.policy), importable: !!u.importable && String(u.asset_status ?? "present") === "present", mixed: u.policy === "mixed_unitypackage",
      variantIds: variants.get(Number(u.id)) ?? [],
      parseState: String(u.parse_state), parseError: u.parse_error ?? null,
      avatars: safe(u.avatar_json) ?? [], evidence: safe(u.evidence_json),
      item: u.item_id ? { id: Number(u.item_id), title: u.item_title ?? "", status: u.item_status ?? null } : null,
      coverImageId: u.cover_image_id ?? u.first_image_id ?? null,
      asset: { id: Number(u.asset_id), path: u.asset_path ?? "", kind: u.asset_kind ?? null, container: u.asset_container ?? null, size: Number(u.asset_size) || 0, status: u.asset_status ?? null },
      available: String(u.asset_status ?? "present") === "present",
      updatedAt: u.updated_at,
    }));
  });

  app.post("/api/import-plans", async (req, reply) => {
    try {
      const b = (req.body ?? {}) as any;
      const outfit = b.outfit && typeof b.outfit === "object" ? b.outfit : null;
      const outfitRequest = outfit ? { loadoutId: toInt(outfit.loadoutId, 0), expectedVersion: toInt(outfit.expectedVersion, -1) } : null;
      if (outfitRequest) {
        if (outfitRequest.loadoutId <= 0 || outfitRequest.expectedVersion < 0) throw Object.assign(new Error("Invalid outfit import scope."), { code: "INVALID_INPUT", status: 400 });
        validateLoadoutImportRequest(repo, outfitRequest);
      }
      const unitIds = Array.isArray(b.unitIds) ? b.unitIds.map((n: any) => toInt(n, 0)).filter((n: number) => n > 0) : [];
      if (outfitRequest) validateLoadoutImportUnits(repo, outfitRequest, unitIds);
      const batch = await createImportPlanBatch(repo, {
        unitIds, projectPath: String(b.projectPath ?? ""), includeSuggested: !outfitRequest && b.includeSuggested === true,
        rootFolderName: b.rootFolderName, previewProjectDiff: b.previewProjectDiff === true, recoverySource: b.recoverySource,
      }, deps.unityForImport?.() ?? new UnityMcp(unityMcpBoundary(repo).urls, 5000));
      if (outfitRequest) {
        const views = batch.single ? [batch.view] : batch.plans;
        const planIds = views.flatMap((view) => view?.plan?.id ? [Number(view.plan.id)] : []);
        try {
          associateLoadoutImportPlans(repo, outfitRequest, planIds);
        } catch (error) {
          repo.connection.transaction(() => {
            for (const id of planIds) repo.updateImportPlan(id, { status: "blocked" });
          }).immediate();
          throw error;
        }
      }
      if (batch.single) {
        const withRisk = (await applyPlanRisk(repo, batch.view.plan.id)) ?? batch.view;
        return reply.status(201).send(withRisk);
      }
      const plans = [];
      for (const p of batch.plans) {
        if (p?.plan?.id) {
          const view = (await applyPlanRisk(repo, p.plan.id)) ?? p;
          plans.push({ itemId: p.itemId, ...view });
        } else plans.push(p);
      }
      return reply.status(201).send({ plans });
    } catch (e) { return fail(reply, e); }
  });

  app.get("/api/import-plans", async (req, reply) => {
    try {
      const q = req.query as any;
      const itemId = q.itemId ? toInt(q.itemId, 0) || undefined : undefined;
      const rows = repo.listImportPlans(q.limit ? toInt(q.limit, 50) : 50, itemId);
      return { plans: rows.map((p) => getPlanView(repo, Number(p.id))).filter(Boolean), total: rows.length };
    } catch (e) { return fail(reply, e); }
  });

  app.get("/api/import-plans/:id", async (req, reply) => {
    try {
      const view = getPlanView(repo, toInt((req.params as any).id, 0));
      if (!view) return reply.status(404).send({ error: { code: "NOT_FOUND", message: "计划不存在" } });
      return view;
    } catch (e) { return fail(reply, e); }
  });

  app.post("/api/import-plans/:id/confirm", async (req, reply) => {
    try {
      const b = (req.body ?? {}) as any;
      return confirmImportPlan(repo, toInt((req.params as any).id, 0), { riskAck: b.riskAck === true });
    } catch (e) { return fail(reply, e); }
  });

  app.post("/api/import-plans/:id/execute", async (req, reply) => {
    try {
      const planId = toInt((req.params as any).id, 0);
      const pre = await precheckImportPlanWithRisk(repo, planId);
      const inflight = repo.findInflightImportJob(planId);
      if (inflight) {
        return reply.status(409).send({ error: { code: "CONFLICT", message: "该计划已有执行作业在跑", jobId: inflight.id } });
      }
      const job = repo.createJob("import", Number(pre.plan.item_id), { planId }, 40);
      return reply.status(202).send({ jobId: job.id, planId });
    } catch (e) { return fail(reply, e); }
  });

  app.get("/api/import-runs", async (req, reply) => {
    try {
      const q = (req.query ?? {}) as any;
      const limit = Math.min(100, Math.max(1, Math.floor(toInt(q.limit, 20))));
      const rawOffset = toInt(q.offset, 0);
      const offset = Number.isSafeInteger(rawOffset) && rawOffset > 0 ? rawOffset : 0;
      return { runs: repo.listImportRuns({ limit, offset }), total: repo.countImportRuns(), limit, offset };
    } catch (e) { return fail(reply, e); }
  });

  app.get("/api/import-runs/:id", async (req, reply) => {
    try {
      const view = getRunView(repo, toInt((req.params as any).id, 0));
      if (!view) return reply.status(404).send({ error: { code: "NOT_FOUND", message: "执行记录不存在" } });
      return view;
    } catch (e) { return fail(reply, e); }
  });

  app.post("/api/import-runs/:id/retry-folder-rename", async (req, reply) => {
    try {
      const unity = deps.unityForImport?.() ?? new UnityMcp(unityMcpBoundary(repo).urls, 8000);
      return await retryImportFolderRename(repo, unity, toInt((req.params as any).id, 0));
    } catch (e) { return fail(reply, e); }
  });

  app.post("/api/import-runs/:id/locate", async (req, reply) => {
    try {
      const { guid } = (req.body ?? {}) as { guid?: unknown };
      if (typeof guid !== "string" || !/^[a-f0-9]{32}$/.test(guid)) {
        return reply.status(400).send({ error: { code: "INVALID_INPUT", message: "素材 GUID 无效" } });
      }
      const view = getRunView(repo, toInt((req.params as any).id, 0));
      const recorded = view?.items.some((item) => {
        try {
          const locations = JSON.parse(item.detail_json ?? "{}")?.locations;
          return Array.isArray(locations) && locations.some((location) => location?.guid === guid);
        } catch { return false; }
      });
      if (!view || !recorded) {
        return reply.status(404).send({ error: { code: "NOT_FOUND", message: "这次导入没有记录该素材的位置" } });
      }
      const unity = deps.unityForImport?.() ?? new UnityMcp(unityMcpBoundary(repo).urls, 8000);
      return await locateUnityImportAsset(unity, String(view.run.project_path), guid);
    } catch (e) { return fail(reply, e); }
  });

  app.post("/api/import-runs/:id/location-status", async (req, reply) => {
    try {
      const { unitId } = (req.body ?? {}) as { unitId?: unknown };
      if (typeof unitId !== "string" || !/^\d+$/.test(unitId)) {
        return reply.status(400).send({ error: { code: "INVALID_INPUT", message: "导入单元无效" } });
      }
      const view = getRunView(repo, toInt((req.params as any).id, 0));
      const unit = view?.items.find((item) => String(item.unit_id) === unitId);
      if (!view || !unit) {
        return reply.status(404).send({ error: { code: "NOT_FOUND", message: "导入单元不存在" } });
      }
      let recorded: unknown;
      try { recorded = JSON.parse(unit.detail_json ?? "{}")?.locations; } catch { /* Older records may be incomplete. */ }
      const locations = Array.isArray(recorded) ? recorded.filter((entry) =>
        typeof entry?.path === "string" && typeof entry?.guid === "string" && /^[a-f0-9]{32}$/i.test(entry.guid),
      ).slice(0, 12) : [];
      const unity = deps.unityForImport?.() ?? new UnityMcp(unityMcpBoundary(repo).urls, 8000);
      return { locations: await checkUnityImportLocations(unity, String(view.run.project_path), locations) };
    } catch (e) { return fail(reply, e); }
  });

  app.post("/api/import-runs/:id/cancel", async (req, reply) => {
    try { return cancelImportRun(repo, toInt((req.params as any).id, 0)); }
    catch (e) { return fail(reply, e); }
  });

  app.get("/api/staging", async (req, reply) => {
    try {
      const q = req.query as any;
      const files = repo.listStagingFiles({
        state: q.state ? String(q.state) : undefined,
        runId: q.runId ? toInt(q.runId, 0) || undefined : undefined,
        planId: q.planId ? toInt(q.planId, 0) || undefined : undefined,
        limit: q.limit ? toInt(q.limit, 500) : 500,
      });
      return { stagingDir: join(deps.dataDir, "unity-staging"), files };
    } catch (e) { return fail(reply, e); }
  });

  app.post("/api/staging/cleanup", async (req, reply) => {
    try {
      const b = (req.body ?? {}) as any;
      return sweepStaging(repo, join(deps.dataDir, "unity-staging"), {
        olderThanDays: b.olderThanDays !== undefined ? Number(b.olderThanDays) : 7,
        dryRun: b.dryRun === true,
      });
    } catch (e) { return fail(reply, e); }
  });
}
