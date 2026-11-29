import { randomUUID } from "node:crypto";
import type { FastifyInstance, FastifyRequest } from "fastify";
import type { AvatarLocalBuild } from "../../../../../packages/core/src/avatar-health";
import { AppError } from "../../../../../packages/core/src/contracts";
import { diagnoseAvatar, locateAvatarFinding, type AvatarProbe } from "../../services/avatar-health";
import { measureAvatarBuild } from "../../services/avatar-local-build";
import type { UnityMcp } from "../../services/unity";
import { fail } from "../routes";

function requireLocalEditor(req: FastifyRequest): void {
  const loopback = new Set(["localhost", "127.0.0.1", "::1", "::ffff:127.0.0.1"]);
  if (loopback.has(req.ip)) {
    try {
      const host = new URL("http://" + (req.headers.host ?? "invalid"));
      if (loopback.has(host.hostname.replace(/^\[|\]$/g, "")) && req.headers.origin === host.origin) return;
    } catch { /* Invalid Host header. */ }
  }
  throw new AppError("INVALID_INPUT", "请从本机 AssetVault 打开 Avatar 诊断。", 403);
}

export function registerAvatarHealthRoutes(app: FastifyInstance, unity: () => Pick<UnityMcp, "connect" | "csharp">): void {
  const reports = new Map<string, { probe: AvatarProbe; expires: number }>();
  let diagnosing = false;
  let build: { probe: AvatarProbe; result: AvatarLocalBuild } | undefined;
  const shutdown = new AbortController();
  app.addHook("onClose", async () => { shutdown.abort(); });
  const buildFor = (probe: AvatarProbe) => {
    const target = build?.probe;
    if (probe.buildTarget && target?.buildTarget &&
        target.buildTarget.session === probe.buildTarget.session &&
        target.buildTarget.identity === probe.buildTarget.identity &&
        target.report.platform === probe.report.platform) return build?.result;
  };

  app.post<{ Body: { platform?: unknown } }>("/api/unity/avatar-health", async (req, reply) => {
    try {
      requireLocalEditor(req);
      const platform = req.body?.platform;
      if (platform !== "pc" && platform !== "mobile") throw new AppError("INVALID_INPUT", "请选择 PC 或移动端平台。", 400);
      if (diagnosing) throw new AppError("CONFLICT", "Unity 正在诊断，请等当前检查完成。", 409);
      if (build?.result.status === "running") {
        if (build.probe.report.platform !== platform) throw new AppError("CONFLICT", "SDK 正在构建，请等待当前构建完成。", 409);
        reply.header("cache-control", "no-store");
        return { ...build.probe.report, localBuild: build.result };
      }
      diagnosing = true;
      try {
        const probe = await diagnoseAvatar(unity(), platform);
        const now = Date.now();
        for (const [key, state] of reports) if (state.expires < now) reports.delete(key);
        reports.set(probe.report.id, { probe, expires: now + 20 * 60_000 });
        while (reports.size > 12) reports.delete(reports.keys().next().value!);
        reply.header("cache-control", "no-store");
        const localBuild = buildFor(probe);
        return { ...probe.report, ...(localBuild ? { localBuild } : {}) };
      } finally { diagnosing = false; }
    } catch (error) { return fail(reply, error); }
  });

  function requireReport(reportId: unknown) {
    const entry = typeof reportId === "string" ? reports.get(reportId) : undefined;
    if (!entry || entry.expires < Date.now()) throw new AppError("NOT_FOUND", "诊断记录已过期，请重新检查 Avatar。", 404);
    return entry.probe;
  }

  app.post<{ Body: { reportId?: unknown } }>("/api/unity/avatar-health/build", async (req, reply) => {
    try {
      requireLocalEditor(req);
      const probe = requireReport(req.body?.reportId);
      if (!probe.buildTarget) throw new AppError("INVALID_INPUT", "请检查场景中的 Avatar，并将 Unity 构建目标切换到所选平台。", 400);
      if (build?.result.status === "running") {
        const running = buildFor(probe);
        if (running) return reply.code(202).send(running);
        throw new AppError("CONFLICT", "SDK 正在构建另一个 Avatar。", 409);
      }
      if (diagnosing) throw new AppError("CONFLICT", "Unity 正在诊断，请等待检查完成。", 409);
      const client = unity();
      const job: { probe: AvatarProbe; result: AvatarLocalBuild } = { probe, result: { status: "running" } };
      build = job;
      reports.get(probe.report.id)!.expires = Date.now() + 30 * 60_000;
      void measureAvatarBuild(client, probe, randomUUID(), shutdown.signal).then(
        (result) => { job.result = result; },
        () => { job.result = { status: "failed", message: "无法读取 SDK 构建结果，请查看 Unity Console。" }; },
      );
      return reply.code(202).send(job.result);
    } catch (error) { return fail(reply, error); }
  });

  app.post<{ Body: { reportId?: unknown } }>("/api/unity/avatar-health/build-status", async (req, reply) => {
    try {
      requireLocalEditor(req);
      const probe = requireReport(req.body?.reportId);
      const result = buildFor(probe);
      if (!result) throw new AppError("NOT_FOUND", "此 Avatar 暂无本地构建记录。", 404);
      reply.header("cache-control", "no-store");
      return result;
    } catch (error) { return fail(reply, error); }
  });

  app.post<{ Body: { reportId?: unknown; locator?: unknown } }>("/api/unity/avatar-health/locate", async (req, reply) => {
    try {
      requireLocalEditor(req);
      const { reportId, locator } = req.body ?? {};
      const entry = typeof reportId === "string" ? reports.get(reportId) : undefined;
      if (!entry || entry.expires < Date.now() || typeof locator !== "string") {
        throw new AppError("NOT_FOUND", "诊断定位记录已过期，请重新检查。", 404);
      }
      await locateAvatarFinding(unity(), entry.probe, locator);
      return { ok: true };
    } catch (error) { return fail(reply, error); }
  });
}
