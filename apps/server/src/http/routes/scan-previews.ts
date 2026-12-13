import type { FastifyInstance } from "fastify";
import { AppError } from "../../../../../packages/core/src/contracts";
import { isSubPath, normalizePath } from "../../../../../packages/core/src/pathnorm";
import { canEditScanPreview, saveScanOwnership, scanOwnershipPackageEvidence } from "../../services/scan-ownership";
import { buildApplyPlan } from "../../services/scanpreview";
import { planScanSegments } from "../../services/scan-segments";
import { now, toInt } from "../../util";
import { fail, type RouteDeps } from "../routes";

export function registerScanPreviewRoutes(app: FastifyInstance, deps: Pick<RouteDeps, "repo" | "runner">): void {
  const { repo } = deps;

  // 预览 = 一轮扫描的"会发生什么"快照；确认后 apply 只做 登记新文件 / 重索引变化文件 / 标记确认缺失，
  // 不移动、不删除原始文件，也不自动合并重复项。设计见 docs/scan-preview.md。
  const previewView = (p: any) => ({
    ...p,
    counts: p.counts_json ? JSON.parse(p.counts_json) : null,
    scan: p.scan_json ? JSON.parse(p.scan_json) : null,
    progress: deps.runner?.progressForPreview?.(p.id),
    itemCounts: repo.scanPreviewItemCounts(p.id),
  });
  const previewOr404 = (id: number) => {
    const p = repo.getScanPreview(id);
    if (!p) return null;
    return p;
  };

  app.post("/api/scan/previews", async (req, reply) => {
    try {
      repo.expireScanPreviews(); // FIX-01：先清扫过期/失联的 scanning，避免复用一个永远 scanning 的旧预览
      const b = (req.body ?? {}) as any;
      const rootRow = b.rootId ? (repo.listRoots() as any[]).find((r) => r.id === toInt(b.rootId, 0)) : null;
      const path = String(b.path ?? rootRow?.path ?? "").trim();
      if (!path) return reply.status(400).send({ error: { code: "INVALID_INPUT", message: "需要 rootId 或 path" } });
      const deep = !!b.deep;
      const strategy = b.strategy === "quick" || b.strategy === "full" ? b.strategy : undefined;
      if (b.strategy !== undefined && !strategy) throw new AppError("INVALID_INPUT", "未知的扫描方式。", 400);
      const result = repo.transaction(() => {
        const prior = repo.findActiveScanPreview(normalizePath(path), deep);
        const preview = repo.createScanPreview({ rootId: rootRow?.id ?? null, path, deep, refresh: strategy !== undefined });
        if (prior?.id === preview.id) return { previewId: preview.id, state: preview.state, existing: true };
        const job = repo.createJob("scan", null, { mode: "preview", previewId: preview.id, path: preview.path, rootId: preview.root_id, deep, strategy }, 3);
        return { previewId: preview.id, state: preview.state, jobId: job.id, existing: false };
      });
      return reply.status(result.existing ? 200 : 202).send(result);
    } catch (e) { return fail(reply, e); }
  });

  app.post("/api/scan/previews/:id/partition", async (req, reply) => {
    try {
      const id = toInt((req.params as any).id, 0);
      const preview = repo.getScanPreview(id);
      if (!preview) return reply.status(404).send({ error: { code: "NOT_FOUND", message: "扫描预览不存在" } });
      if (preview.state !== "partial" || Number(preview.truncated) !== 1) {
        return reply.status(409).send({ error: { code: "PREVIEW_NOT_PARTITIONABLE", message: "只能拆分因达到文件上限而不完整的预览" } });
      }
      let previous: any = {};
      try { previous = preview.scan_json ? JSON.parse(preview.scan_json) : {}; } catch { previous = {}; }
      if (previous.partition?.rootFilesOnly === true) {
        return reply.status(409).send({ error: { code: "FLAT_SEGMENT_LIMIT", message: "此分段是超过单段上限的平铺文件集合；请按子目录整理，或提高扫描上限" } });
      }
      const maxDepth = Number.isInteger(previous.partition?.maxDepth) ? Number(previous.partition.maxDepth) : (preview.deep ? 10 : 6);
      const planned = await planScanSegments(String(preview.path), maxDepth);
      if (planned.segments.length < 2) {
        return reply.status(409).send({ error: { code: "FLAT_SEGMENT_LIMIT", message: "此目录没有可拆分的子目录，直接文件数超过单段上限" } });
      }
      const segments = repo.connection.transaction(() => {
        const activePreviews = repo.connection.prepare("SELECT id,path_norm FROM scan_previews WHERE state IN ('scanning','ready','partial','applying')").all() as { id: number; path_norm: string }[];
        const all = planned.segments.map((segment) => {
          const deep = segment.rootFilesOnly ? !!preview.deep : segment.maxDepth > 6;
          const segmentPath = normalizePath(segment.path);
          const conflict = activePreviews.find((row) => row.id !== preview.id && (isSubPath(segmentPath, row.path_norm) || isSubPath(row.path_norm, segmentPath)));
          if (conflict) throw Object.assign(new Error(`路径与活动预览 #${conflict.id} 重叠：${segment.path}；请先完成或删除该预览`), { code: "SEGMENT_PREVIEW_CONFLICT", previewId: conflict.id });
          return { ...segment, deep };
        });
        const sessionId = Number(preview.id);
        repo.updateScanPreview(preview.id, { state: "expired", finished_at: now(), scan_json: JSON.stringify({ ...previous, partitionSession: { id: sessionId, state: "partitioned", segmentCount: all.length } }) });
        return all.map((segment, index) => {
          const child = repo.createScanPreview({ rootId: preview.root_id ?? null, path: segment.path, deep: segment.deep });
          const partition = { sessionId, sourcePreviewId: preview.id, index: index + 1, total: all.length, maxDepth: segment.maxDepth, rootFilesOnly: segment.rootFilesOnly };
          repo.updateScanPreview(child.id, { scan_json: JSON.stringify({ partition }) });
          const job = repo.createJob("scan", null, { mode: "preview", previewId: child.id, path: child.path, rootId: child.root_id, deep: segment.deep, strategy: "full", partition }, 3);
          return { previewId: child.id, jobId: job.id, path: child.path, maxDepth: segment.maxDepth, rootFilesOnly: segment.rootFilesOnly };
        });
      }).immediate();
      return reply.status(202).send({ sourcePreviewId: id, directoriesVisited: planned.directoriesVisited, segments });
    } catch (e) {
      const code = String((e as any)?.code ?? "");
      const status = code === "SEGMENT_PREVIEW_CONFLICT" ? 409 : code === "SEGMENT_LIMIT" ? 413 : code === "SEGMENT_LINK" || code === "SEGMENT_READ_ERROR" ? 409 : undefined;
      if (status) {
        const message = code === "SEGMENT_PREVIEW_CONFLICT" ? String((e as any)?.message ?? e)
          : code === "SEGMENT_LIMIT" ? "目录结构拆分数量超过安全上限，请在更深层目录重新拆分"
            : code === "SEGMENT_LINK" ? "检测到符号链接，无法证明分段覆盖完整范围；未创建分段"
              : "无法读取完整目录结构，未创建分段";
        return reply.status(status).send({ error: { code: code || "SEGMENT_FAILED", message, previewId: (e as any)?.previewId } });
      }
      return fail(reply, e);
    }
  });

  app.get("/api/scan/previews", async (req, reply) => {
    try {
      repo.expireScanPreviews();
      const q = req.query as any;
      return { previews: (repo.listScanPreviews(toInt(q.limit, 50)) as any[]).map(previewView) };
    } catch (e) { return fail(reply, e); }
  });

  app.get("/api/scan/previews/:id", async (req, reply) => {
    try {
      const id = toInt((req.params as any).id, 0);
      const p = previewOr404(id);
      if (!p) return reply.status(404).send({ error: { code: "NOT_FOUND", message: "预览不存在" } });
      return {
        preview: previewView(p),
        applies: repo.listScanApplyRuns(id),
        errors: repo.listScanPreviewErrors(id, 100),
      };
    } catch (e) { return fail(reply, e); }
  });

  app.get("/api/scan/previews/:id/items", async (req, reply) => {
    try {
      const id = toInt((req.params as any).id, 0);
      const p = previewOr404(id);
      if (!p) return reply.status(404).send({ error: { code: "NOT_FOUND", message: "预览不存在" } });
      const q = req.query as any;
      const page = repo.listScanPreviewItems(id, { cursor: toInt(q.cursor, 0) || undefined, limit: toInt(q.limit, 100), change: q.change ? String(q.change) : undefined });
      return { previewId: id, state: p.state, items: page.items, nextCursor: page.nextCursor, counts: repo.countScanPreviewItems(id), itemCounts: repo.scanPreviewItemCounts(id) };
    } catch (e) { return fail(reply, e); }
  });

  app.post("/api/scan/previews/:id/ownership", async (req, reply) => {
    try {
      const id = toInt((req.params as { id: string }).id, 0);
      if (!previewOr404(id)) throw new AppError("NOT_FOUND", "扫描预览不存在", 404);
      const b = (req.body ?? {}) as { keys?: unknown; action?: unknown; title?: unknown; itemId?: unknown; reference?: unknown };
      if (!Array.isArray(b.keys) || !b.keys.length || b.keys.length > 500 || b.keys.some((key) => typeof key !== "string" || !key || key.length > 32768)) {
        throw new AppError("INVALID_INPUT", "请选择本次要核对归属的文件", 400);
      }
      const keys: string[] = [...new Set(b.keys)];
      const action = b.action;
      const title = typeof b.title === "string" ? b.title : undefined;
      let updated: number;
      if (action === "confirm" || action === "separate") updated = saveScanOwnership(repo, id, keys, { action });
      else if (action === "merge" && title !== undefined) updated = saveScanOwnership(repo, id, keys, { action, title });
      else if (action === "existing" && typeof b.itemId === "number" && Number.isSafeInteger(b.itemId) && b.itemId > 0) {
        updated = saveScanOwnership(repo, id, keys, { action, itemId: b.itemId });
      } else if (action === "booth" && typeof b.reference === "string" && b.reference.length < 1000) {
        updated = saveScanOwnership(repo, id, keys, { action, reference: b.reference, title });
      } else throw new AppError("INVALID_INPUT", "选择有效的归属操作与目标", 400);
      return { updated, itemCounts: repo.scanPreviewItemCounts(id) };
    } catch (e) { return fail(reply, e); }
  });

  app.get("/api/scan/previews/:id/ownership/evidence", async (req, reply) => {
    try {
      const id = toInt((req.params as { id: string }).id, 0);
      const { key } = req.query as { key?: unknown };
      if (typeof key !== "string" || !key) throw new AppError("INVALID_INPUT", "需要扫描文件键", 400);
      return { entries: await scanOwnershipPackageEvidence(repo, id, key) };
    } catch (e) { return fail(reply, e); }
  });

  /** 勾选/取消：{keys:[path_norm...], decision:'accept'|'skip'|'pending'} 或 {change:'new', decision} 批量按类型。 */
  app.post("/api/scan/previews/:id/items", async (req, reply) => {
    try {
      const id = toInt((req.params as any).id, 0);
      const p = previewOr404(id);
      if (!p) return reply.status(404).send({ error: { code: "NOT_FOUND", message: "预览不存在" } });
      if (!canEditScanPreview(repo, id, p.state)) return reply.status(409).send({ error: { code: "PREVIEW_NOT_READY", message: "预览当前状态不可修改: " + p.state } });
      const b = (req.body ?? {}) as any;
      const decision = b.decision === "skip" ? "skip" : b.decision === "pending" ? "pending" : "accept";
      const keys: string[] = Array.isArray(b.keys) ? b.keys.map(String) : [];
      const changed = keys.length === 0 && b.change
        ? repo.setScanPreviewDecisionsByChange(id, String(b.change) === "changes" ? ["new", "changed"] : String(b.change).split(","), decision)
        : repo.setScanPreviewDecisions(id, keys, decision);
      return { updated: changed, itemCounts: repo.scanPreviewItemCounts(id) };
    } catch (e) { return fail(reply, e); }
  });

  /** 应用：可带 planHash（过期即 409）、idempotencyKey（重复提交返回同一批次）。 */
  app.post("/api/scan/previews/:id/apply", async (req, reply) => {
    try {
      const id = toInt((req.params as any).id, 0);
      repo.expireScanPreviews();
      const p = previewOr404(id);
      if (!p) return reply.status(404).send({ error: { code: "NOT_FOUND", message: "预览不存在" } });
      const b = (req.body ?? {}) as any;
      const idem = b.idempotencyKey ? String(b.idempotencyKey) : null;
      if (idem) { const run = repo.findScanApplyRunByKey(id, idem); if (run) return { previewId: id, applyRunId: run.id, jobId: run.job_id, existing: true }; }
      if (p.state === "applying") return reply.status(409).send({ error: { code: "PREVIEW_NOT_READY", message: "该预览正在应用中" } });
      if (!canEditScanPreview(repo, id, p.state)) return reply.status(409).send({ error: { code: "PREVIEW_NOT_READY", message: "预览当前状态不可应用: " + p.state } });
      if (p.expires_at && p.expires_at < now()) { repo.updateScanPreview(id, { state: "expired", finished_at: now() }); return reply.status(410).send({ error: { code: "PREVIEW_EXPIRED", message: "预览已过期，请重新扫描" } }); }
      if (b.planHash && p.plan_hash && String(b.planHash) !== String(p.plan_hash)) {
        return reply.status(409).send({ error: { code: "STALE_PREVIEW", message: "预览内容已变化（planHash 不一致），请重新扫描" } });
      }
      if (b.selectionToken !== undefined && (b.mode === "all" || Array.isArray(b.itemKeys)
        || b.selectionToken !== repo.scanPreviewItemCounts(id).selectionToken)) {
        return reply.status(409).send({ error: { code: "STALE_PREVIEW", message: "已勾选的变化发生变动，请刷新预览后确认" } });
      }
      if (b.mode === "all") {
        repo.setScanPreviewDecisionsByChange(id, ["new", "changed", "duplicate_suspected", "missing"], "accept");
      } else if (Array.isArray(b.itemKeys) && b.itemKeys.length) {
        repo.setScanPreviewDecisions(id, b.itemKeys.map(String), "accept");
      }
      const plan = buildApplyPlan(repo, id);
      for (const s of plan.stale) repo.setScanPreviewItemResult(s.id, false, "stale: " + s.reason);
      if (plan.files.length === 0 && plan.missingIds.length === 0) {
        return reply.status(400).send({ error: { code: "INVALID_INPUT", message: "没有可应用的条目（未勾选、或全部因文件变化而过期）", stale: plan.stale.length } });
      }
      const run = repo.createScanApplyRun({ previewId: id, idempotencyKey: idem, requested: plan.requested });
      const job = repo.createJob("scan", null, {
        mode: "apply", previewId: id, applyRunId: run.id, path: p.path, rootId: p.root_id, deep: !!p.deep,
        files: plan.files, markMissing: plan.missingIds, applyItems: plan.items, staleCount: plan.stale.length,
      }, 5);
      repo.updateScanApplyRun(run.id, { job_id: job.id });
      repo.updateScanPreview(id, { state: "applying", apply_job_id: job.id });
      return reply.status(202).send({ previewId: id, applyRunId: run.id, jobId: job.id, files: plan.files.length, missing: plan.missingIds.length, stale: plan.stale.length, requested: plan.requested });
    } catch (e) { return fail(reply, e); }
  });

  app.post("/api/scan/previews/:id/cancel", async (req, reply) => {
    try {
      const id = toInt((req.params as any).id, 0);
      repo.expireScanPreviews();
      const p = previewOr404(id);
      if (!p) return reply.status(404).send({ error: { code: "NOT_FOUND", message: "预览不存在" } });
      if (p.state === "applying") return reply.status(409).send({ error: { code: "CONFLICT", message: "应用已开始，无法取消（可对失败项重试）" } });
      if (!["ready", "partial", "scanning"].includes(p.state)) return reply.status(409).send({ error: { code: "CONFLICT", message: "当前状态不可取消: " + p.state } });
      // FIX-01：取消生成中的 job（payload.previewId），再 CAS 预览 → cancelled。
      // 即使 job 已并发完成/暂停导致转移失败，预览 CAS 也会让生成器迟到的结果整体丢弃。
      const active = repo.findActiveJobByPreview(id);
      if (active) {
        try {
          const afterStop = repo.transitionJob(active.id, "stop");
          if (afterStop.state === "releasing") repo.transitionJob(active.id, "cancel_apply");
        } catch { /* 并发状态变化：忽略，预览 CAS 兜底 */ }
      }
      const updated = repo.updateScanPreviewIf(id, ["scanning", "ready", "partial"], { state: "cancelled", finished_at: now() });
      return { preview: previewView(updated ?? repo.getScanPreview(id)) };
    } catch (e) { return fail(reply, e); }
  });

  /** 重试：把失败/未应用项重新勾选后走同一套 apply（已成功项不会重复写入）。 */
  app.post("/api/scan/previews/:id/retry", async (req, reply) => {
    try {
      const id = toInt((req.params as any).id, 0);
      repo.expireScanPreviews();
      const p = previewOr404(id);
      if (!p) return reply.status(404).send({ error: { code: "NOT_FOUND", message: "预览不存在" } });
      // FIX-01 门禁：只允许 ready/partial（applying 且 job 已死会被上面的 sweep 变成 failed，不可重试）
      if (!["ready", "partial", "partially_applied", "failed"].includes(p.state)) {
        return reply.status(409).send({ error: { code: "PREVIEW_NOT_READY", message: "当前状态不可重试: " + p.state } });
      }
      const rows = repo.listFailedScanPreviewItems(id);
      const keys = rows.map((x: any) => x.item_key);
      if (keys.length === 0) return reply.status(400).send({ error: { code: "INVALID_INPUT", message: "没有可重试的条目" } });
      repo.setScanPreviewDecisions(id, keys, "accept");
      const plan = buildApplyPlan(repo, id, { retryFailedOnly: true });
      for (const s of plan.stale) repo.setScanPreviewItemResult(s.id, false, "stale: " + s.reason);
      if (plan.files.length === 0 && plan.missingIds.length === 0) return reply.status(400).send({ error: { code: "INVALID_INPUT", message: "可重试的条目都已过期（文件变化），请重新扫描" } });
      const run = repo.createScanApplyRun({ previewId: id, idempotencyKey: null, requested: plan.requested });
      const job = repo.createJob("scan", null, {
        mode: "apply", previewId: id, applyRunId: run.id, path: p.path, rootId: p.root_id, deep: !!p.deep,
        files: plan.files, markMissing: plan.missingIds, applyItems: plan.items, staleCount: plan.stale.length,
      }, 5);
      repo.updateScanApplyRun(run.id, { job_id: job.id });
      repo.updateScanPreview(id, { state: "applying", apply_job_id: job.id });
      return reply.status(202).send({ previewId: id, applyRunId: run.id, jobId: job.id, files: plan.files.length, missing: plan.missingIds.length, stale: plan.stale.length, requested: plan.requested, retried: plan.items.length });
    } catch (e) { return fail(reply, e); }
  });

  app.delete("/api/scan/previews/:id", async (req, reply) => {
    try {
      const id = toInt((req.params as any).id, 0);
      repo.expireScanPreviews();
      const p = previewOr404(id);
      if (!p) return reply.status(404).send({ error: { code: "NOT_FOUND", message: "预览不存在" } });
      // FIX-01：applying 只有在 apply job 仍活着时才禁止删除；job 已死（sweep 之前的状态）允许清理
      if (p.state === "applying" && repo.isJobActive(p.apply_job_id)) {
        return reply.status(409).send({ error: { code: "CONFLICT", message: "应用进行中，不能删除预览" } });
      }
      return { deleted: repo.deleteScanPreview(id) };
    } catch (e) { return fail(reply, e); }
  });
}
