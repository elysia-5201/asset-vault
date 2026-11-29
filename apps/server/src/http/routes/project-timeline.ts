import { randomUUID } from "node:crypto";
import { lstat, realpath } from "node:fs/promises";
import { basename, isAbsolute, join, relative, sep } from "node:path";
import type { FastifyInstance, FastifyRequest } from "fastify";
import { AppError } from "../../../../../packages/core/src/contracts";
import { canPreviewTimelineFile } from "../../../../../packages/core/src/project-timeline";
import type {
  ProjectSnapshot, ProjectTimelineHistory, ProjectTimelineJob, ProjectTimelineOperation,
} from "../../../../../packages/core/src/project-timeline";
import type { Repo } from "../../db/repo";
import { diffProjectTrees, PROJECT_ROOTS, ProjectSnapshotStore, type ProjectFileEntry } from "../../services/project-snapshot-store";
import { hasInterruptedProjectRestore, recoverInterruptedProjectRestore, restoreProjectSnapshot } from "../../services/project-snapshot-restore";
import { previewSnapshotFile } from "../../services/project-snapshot-preview";
import { fail } from "../routes";

const LOOPBACK = new Set(["127.0.0.1", "::1", "::ffff:127.0.0.1", "localhost"]);
const UUID = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/;
const CONFIRM_MS = 15 * 60 * 1000;

interface ProjectTarget { id: number; path: string }
interface PreviewGrant { project: ProjectTarget; snapshotId: string; snapshotFingerprint: string; fingerprint: string; expires: number }
interface JobRecord {
  project: ProjectTarget;
  job: ProjectTimelineJob;
  preview?: { fromLive: boolean; toLive: boolean; files: Map<string, { before?: ProjectFileEntry; after?: ProjectFileEntry }> };
}

function sameLocalOrigin(req: FastifyRequest): boolean {
  if (!LOOPBACK.has(req.ip)) return false;
  try {
    const url = new URL("http://" + req.headers.host);
    const hostname = url.hostname.replace(/^\[|\]$/g, "");
    return LOOPBACK.has(hostname) && (req.method === "GET" || req.headers.origin === url.origin);
  } catch { return false; }
}

function inside(path: string, parent: string): boolean {
  const child = relative(parent, path);
  return child === "" || (!isAbsolute(child) && child !== ".." && !child.startsWith(".." + sep));
}

async function needUnityProject(path: string): Promise<void> {
  const [assets, settings, projectVersion] = await Promise.all([
    lstat(join(path, "Assets")).catch(() => null),
    lstat(join(path, "ProjectSettings")).catch(() => null),
    lstat(join(path, "ProjectSettings", "ProjectVersion.txt")).catch(() => null),
  ]);
  if (!assets?.isDirectory() || !settings?.isDirectory() || !projectVersion?.isFile()) {
    throw new AppError("INVALID_INPUT", "工程目录须包含 Assets 和 ProjectSettings/ProjectVersion.txt。", 400);
  }
}

function snapshotId(value: unknown): value is string {
  return typeof value === "string" && UUID.test(value);
}

function readOperation(body: unknown): ProjectTimelineOperation {
  if (body && typeof body === "object") {
    const row = body as Record<string, unknown>;
    if (row.type === "capture" && typeof row.name === "string" && row.name.trim() && row.name.trim().length <= 80
      && (row.note === undefined || (typeof row.note === "string" && row.note.length <= 1000))) {
      return { type: "capture", name: row.name.trim(), note: typeof row.note === "string" ? row.note.trim() : undefined };
    }
    if (row.type === "compare" && (row.from === "current" || snapshotId(row.from))
      && (row.to === "current" || snapshotId(row.to)) && row.from !== row.to) {
      return { type: "compare", from: row.from, to: row.to };
    }
    if (row.type === "restore" && snapshotId(row.snapshotId) && snapshotId(row.token)) {
      return { type: "restore", snapshotId: row.snapshotId, token: row.token };
    }
    if (row.type === "delete" && snapshotId(row.snapshotId) && row.confirmed === true) {
      return { type: "delete", snapshotId: row.snapshotId, confirmed: true };
    }
    if (row.type === "recover") return { type: "recover" };
  }
  throw new AppError("INVALID_INPUT", "请检查快照名称、备注或对比目标。", 400);
}

function describeSnapshot(snapshot: ProjectSnapshot): ProjectSnapshot {
  const { id, name, note, files, bytes, storedBytes, kind, createdAt } = snapshot;
  return { id, name, note, files, bytes, storedBytes, kind, createdAt };
}

export function registerProjectTimelineRoutes(app: FastifyInstance, deps: {
  repo: Repo; dataDir: string; ownsDataDir: boolean; log: (message: string) => void;
}): void {
  const store = new ProjectSnapshotStore(deps.dataDir);
  const jobs = new Map<string, JobRecord>();
  const grants = new Map<string, PreviewGrant>();
  let pending: Promise<void> | undefined;
  let active: JobRecord | undefined;
  const prefix = "/api/projects/:id/timeline";

  function assertLocal(req: FastifyRequest): void {
    if (!sameLocalOrigin(req)) throw new AppError("INVALID_INPUT", "请从本机 AssetVault 使用工程时间机器。", 403, { code: "ORIGIN_DENIED" });
  }

  async function projectLocation(raw: string): Promise<string> {
    if (!isAbsolute(raw) || raw.includes("\0")) throw new AppError("INVALID_INPUT", "请输入 Unity 工程文件夹的完整路径。", 400);
    const path = await realpath(raw).catch(() => null);
    if (!path) throw new AppError("NOT_FOUND", "工程文件夹已移动或无法访问。", 404);
    const dataPath = await realpath(deps.dataDir);
    if (inside(path, dataPath) || PROJECT_ROOTS.some((root) => inside(dataPath, join(path, root)))) {
      throw new AppError("INVALID_INPUT", "请选择与 AssetVault 数据目录分开的工程。", 400);
    }
    return path;
  }

  async function registeredProject(raw: string): Promise<ProjectTarget> {
    const id = Number(raw);
    if (!/^\d+$/.test(raw) || !Number.isSafeInteger(id) || id <= 0) throw new AppError("INVALID_INPUT", "请选择已登记的 Unity 工程。", 400);
    const row = deps.repo.connection.prepare("SELECT path FROM projects WHERE id=?").get(id) as { path: string } | undefined;
    if (!row) throw new AppError("NOT_FOUND", "未找到已登记的 Unity 工程。", 404);
    return { id, path: await projectLocation(row.path) };
  }

  async function execute(record: JobRecord, operation: ProjectTimelineOperation, grant?: PreviewGrant) {
    const { project, job } = record;
    const progress = (phase: string, processed: number) => { job.phase = phase; job.processed = processed; };
    switch (operation.type) {
      case "capture": {
        const snapshot = await store.save(project.id, project.path, operation.name, operation.note ?? "", "manual", progress);
        return { snapshot: describeSnapshot(snapshot) };
      }
      case "compare": {
        const tree = async (id: string) => id === "current"
          ? store.scanCurrent(project.id, project.path, progress)
          : (await store.read(project.id, project.path, id)).tree;
        const from = await tree(operation.from);
        const to = await tree(operation.to);
        const diff = diffProjectTrees(from, to);
        const paths = new Set(diff.entries.map((entry) => entry.path).filter(canPreviewTimelineFile));
        const files = new Map<string, { before?: ProjectFileEntry; after?: ProjectFileEntry }>();
        for (const entry of from.entries) if (paths.has(entry.path) && entry.kind === "file") files.set(entry.path, { before: entry });
        for (const entry of to.entries) {
          if (paths.has(entry.path) && entry.kind === "file") files.set(entry.path, { ...files.get(entry.path), after: entry });
        }
        record.preview = { fromLive: operation.from === "current", toLive: operation.to === "current", files };
        if (operation.to !== "current" || from.fingerprint === to.fingerprint) return { diff };
        const now = Date.now();
        for (const [token, value] of grants) if (value.expires <= now) grants.delete(token);
        const token = randomUUID();
        grants.set(token, { project, snapshotId: operation.from, snapshotFingerprint: from.fingerprint, fingerprint: to.fingerprint, expires: now + CONFIRM_MS });
        while (grants.size > 50) grants.delete(grants.keys().next().value!);
        return { diff: { ...diff, token } };
      }
      case "restore": {
        const snapshot = await store.read(project.id, project.path, operation.snapshotId);
        if (!grant || snapshot.tree.fingerprint !== grant.snapshotFingerprint) throw new AppError("CONFLICT", "快照已变化，请重新预览。", 409);
        const backup = await restoreProjectSnapshot(store, project.id, project.path, snapshot, grant.fingerprint, progress);
        return { snapshot: describeSnapshot(snapshot), backup: describeSnapshot(backup) };
      }
      case "delete": {
        const deletion = await store.deleteSnapshot(project.id, project.path, operation.snapshotId, progress);
        for (const [token, candidate] of grants) {
          if (candidate.project.id === project.id && candidate.snapshotId === operation.snapshotId) grants.delete(token);
        }
        return { deletion };
      }
      case "recover":
        await recoverInterruptedProjectRestore(project.path, progress);
        return {};
    }
  }

  app.addHook("onClose", async () => { await pending; });

  app.post<{ Body: { path?: unknown } }>("/api/project-timeline/register", async (req, reply) => {
    try {
      assertLocal(req);
      if (typeof req.body?.path !== "string") throw new AppError("INVALID_INPUT", "请输入 Unity 工程路径。", 400);
      const path = await projectLocation(req.body.path.trim());
      await needUnityProject(path);
      return { id: deps.repo.ensureProject(basename(path), path) };
    } catch (error) { return fail(reply, error); }
  });

  app.get<{ Params: { id: string } }>(prefix, async (req, reply) => {
    try {
      assertLocal(req);
      const project = await registeredProject(req.params.id);
      const activeJob = active?.project.id === project.id ? active.job : undefined;
      const recoveryRequired = !activeJob && await hasInterruptedProjectRestore(project.path);
      const snapshots = (await store.list(project.id, project.path)).map(describeSnapshot);
      reply.header("cache-control", "no-store");
      return { snapshots, recoveryRequired, ...(activeJob ? { activeJob } : {}) } satisfies ProjectTimelineHistory;
    } catch (error) { return fail(reply, error); }
  });

  app.get<{ Params: { id: string; jobId: string } }>(prefix + "/jobs/:jobId", async (req, reply) => {
    try {
      assertLocal(req);
      const record = jobs.get(req.params.jobId);
      if (!record || String(record.project.id) !== req.params.id) throw new AppError("NOT_FOUND", "这项快照任务已结束或服务已重启，请刷新历史。", 404);
      reply.header("cache-control", "no-store");
      return record.job;
    } catch (error) { return fail(reply, error); }
  });

  app.get<{ Params: { id: string; jobId: string }; Querystring: { path?: string } }>(prefix + "/jobs/:jobId/file", async (req, reply) => {
    try {
      assertLocal(req);
      const path = req.query.path;
      const record = jobs.get(req.params.jobId);
      if (!record || String(record.project.id) !== req.params.id || record.job.state !== "done" || !record.preview || typeof path !== "string") {
        throw new AppError("NOT_FOUND", "请先比较工程快照。", 404);
      }
      const file = record.preview.files.get(path);
      if (!file) throw new AppError("NOT_FOUND", "这条比较记录没有该文件的文本预览。", 404);
      reply.header("cache-control", "no-store");
      return await previewSnapshotFile(store, record.project.path, path, file.before, file.after, record.preview.fromLive, record.preview.toLive);
    } catch (error) { return fail(reply, error); }
  });

  app.post<{ Params: { id: string }; Body: unknown }>(prefix + "/jobs", async (req, reply) => {
    try {
      assertLocal(req);
      if (!deps.ownsDataDir) throw new AppError("CONFLICT", "请在主 AssetVault 窗口执行快照任务。", 409, { code: "DATA_DIR_BUSY" });
      const operation = readOperation(req.body);
      const project = await registeredProject(req.params.id);
      const recovering = await hasInterruptedProjectRestore(project.path);
      if (operation.type !== "recover") {
        if (recovering) throw new AppError("CONFLICT", "发现中断的恢复，请先撤销这次恢复。", 409);
        if (operation.type !== "delete") await needUnityProject(project.path);
      } else if (!recovering) throw new AppError("CONFLICT", "当前没有中断的恢复。", 409);
      if (active) throw new AppError("CONFLICT", "已有工程快照任务在运行，请等它完成。", 409, { code: "DATA_DIR_BUSY" });
      let grant: PreviewGrant | undefined;
      if (operation.type === "restore") {
        grant = grants.get(operation.token);
        if (!grant || grant.snapshotId !== operation.snapshotId || grant.project.id !== project.id
          || grant.project.path !== project.path || grant.expires <= Date.now()) {
          throw new AppError("CONFLICT", "请重新预览恢复差异后再确认。", 409, { code: "CONFIRMATION_REQUIRED" });
        }
        grants.delete(operation.token);
      }
      const job: ProjectTimelineJob = { id: randomUUID(), operation: operation.type, state: "queued" };
      const record = { project, job };
      active = record;
      jobs.set(job.id, record);
      while (jobs.size > 60) jobs.delete(jobs.keys().next().value!);
      pending = new Promise<void>((resolve) => setImmediate(resolve)).then(async () => {
        job.state = "running";
        try {
          job.result = await execute(record, operation, grant);
          job.state = "done";
        } catch (error) {
          job.error = error instanceof Error ? error.message : String(error);
          job.state = "failed";
          deps.log("project timeline " + job.operation + " (" + job.id + "): " + job.error);
        } finally { active = undefined; pending = undefined; }
      });
      return reply.status(202).send(job);
    } catch (error) { return fail(reply, error); }
  });
}
