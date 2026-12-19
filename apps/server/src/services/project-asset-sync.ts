import chokidar, { type FSWatcher } from "chokidar";
import { lstat, open } from "node:fs/promises";
import { isAbsolute, join, relative, resolve } from "node:path";
import { AppError, type ProjectAssetSyncPage } from "../../../../packages/core/src/contracts";
import { basename, normalizePath } from "../../../../packages/core/src/pathnorm";
import { isProjectAssetPath, parseMetaGuid } from "../../../../packages/core/src/unitymeta";
import type { Repo } from "../db/repo";
import { canonicalWatchPath } from "./fs-path";
import { inventoryProjectPath } from "./project-inventory";
import { toHostPath } from "./unity";

const MAX_FILES = 200000;
const MAX_META_BYTES = 1024 * 1024;
const BATCH = 64;
const PAGE_SIZE = 40;
const META = /\.meta$/i;

function hostProjectPath(path: string) {
  return toHostPath(inventoryProjectPath(path));
}

function isAbsent(error: unknown) {
  return ["ENOENT", "ENOTDIR"].includes((error as NodeJS.ErrnoException)?.code ?? "");
}

async function readGuid(path: string): Promise<string | null> {
  try {
    const file = await lstat(path);
    if (!file.isFile()) return null;
    const metaPath = path + ".meta";
    const meta = await lstat(metaPath);
    if (!meta.isFile()) return null;
    const handle = await open(metaPath, "r");
    try {
      const size = (await handle.stat()).size;
      if (size > MAX_META_BYTES) throw new Error("Meta 文件过大");
      const bytes = Buffer.alloc(size);
      const { bytesRead } = await handle.read(bytes, 0, size, 0);
      const guid = parseMetaGuid(bytes.subarray(0, bytesRead).toString("utf8"));
      if (!guid) throw new Error("Meta 文件缺少完整 GUID");
      return guid;
    } finally { await handle.close(); }
  } catch (error) {
    if (isAbsent(error)) return null;
    throw error;
  }
}

class ProjectAssetWatch {
  private watcher: FSWatcher;
  private files = new Map<string, string>();
  private pathsByGuid = new Map<string, Set<string>>();
  private sorted: string[] | null = null;
  private pending = new Set<string>();
  private initialListReady = false;
  private initialized = false;
  private stopped = false;
  private running: Promise<void> | undefined;
  private timer: ReturnType<typeof setTimeout> | undefined;
  private problem: string | null = null;
  private failedPaths = new Set<string>();
  private lastSyncAt: string | null = null;
  private revision = 0;

  constructor(private repo: Repo, readonly projectId: number, private projectPath: string, watchProject = projectPath) {
    const root = join(watchProject, "Assets");
    this.watcher = chokidar.watch(root, {
      followSymlinks: false,
      ignored: (path) => path !== root && normalizePath(path) !== normalizePath(root)
        && !isProjectAssetPath(relative(watchProject, path).replace(META, "")),
    });
    this.watcher.on("all", (event, path) => {
      if (this.stopped) return;
      const rel = relative(watchProject, resolve(path)).replace(/\\/g, "/").replace(META, "");
      if (event === "unlinkDir" && normalizePath(path) === normalizePath(root)) {
        this.limit("工程 Assets 目录已离线");
        return;
      }
      if (!["add", "change", "unlink"].includes(event) || !isProjectAssetPath(rel)) return;
      if (!this.initialListReady && !META.test(path)) return;
      if (this.pending.size >= MAX_FILES && !this.pending.has(rel)) {
        this.limit("工程文件较多，部分变更尚未核对");
        return;
      }
      this.pending.add(rel);
      this.schedule();
    });
    this.watcher.on("error", () => this.limit("部分工程文件暂时无法读取"));
    this.watcher.on("ready", () => {
      this.initialListReady = true;
      this.schedule();
    });
  }

  private limit(problem: string) { this.problem = problem; }

  private schedule() {
    if (!this.initialListReady || this.running || this.timer || this.stopped) return;
    this.timer = setTimeout(() => {
      this.timer = undefined;
      this.running = this.flush().catch(() => {
        this.limit("工程同步未完成，可停止后重新同步");
      }).finally(() => {
        this.running = undefined;
        if (this.pending.size) this.schedule();
      });
    }, 300);
  }

  private update(path: string, guid: string | null, changed: Set<string>) {
    const before = this.files.get(path);
    if (before === (guid ?? undefined)) return;
    if (before) {
      this.files.delete(path);
      const paths = this.pathsByGuid.get(before)!;
      paths.delete(path);
      if (!paths.size) this.pathsByGuid.delete(before);
      changed.add(before);
    }
    if (guid) {
      const paths = this.pathsByGuid.get(guid) ?? new Set<string>();
      paths.add(path);
      this.pathsByGuid.set(guid, paths);
      this.files.set(path, guid);
      changed.add(guid);
    }
    this.sorted = null;
  }

  private async flush() {
    const paths = [...this.pending];
    this.pending.clear();
    const assets = await lstat(join(this.projectPath, "Assets")).catch(() => null);
    if (!assets?.isDirectory() || assets.isSymbolicLink()) {
      this.limit("工程 Assets 目录已离线");
      return;
    }
    const changed = new Set<string>();
    let hadError = false;
    for (let i = 0; i < paths.length && !this.stopped; i += BATCH) {
      await Promise.all(paths.slice(i, i + BATCH).map(async (path) => {
        try {
          const guid = await readGuid(join(this.projectPath, path));
          if (guid && !this.files.has(path) && this.files.size >= MAX_FILES) {
            hadError = true;
            this.limit("工程文件较多，清单仅显示已核对的文件");
            return;
          }
          this.failedPaths.delete(path);
          this.update(path, guid, changed);
        } catch {
          hadError = true;
          this.failedPaths.add(path);
          this.limit("部分工程文件暂时无法读取");
        }
      }));
    }
    if (this.stopped) return;
    // 初次完整索引可以核对之前关机期间消失的 GUID。部分扫描只更新已观测到的变化。
    if (!this.initialized && !this.problem) {
      const refs = this.repo.connection.prepare("SELECT DISTINCT guid FROM project_refs WHERE project_id=?").all(this.projectId) as { guid: string }[];
      for (const { guid } of refs) changed.add(guid.toLowerCase());
    }
    this.reconcile(changed);
    if (!hadError && !this.failedPaths.size && this.problem === "部分工程文件暂时无法读取") {
      this.problem = null;
    }
    if (changed.size || !this.initialized) {
      this.lastSyncAt = new Date().toISOString();
      this.revision++;
    }
    this.initialized = true;
  }

  private reconcile(changed: Set<string>) {
    if (!changed.size) return;
    const db = this.repo.connection;
    const select = db.prepare("SELECT item_id, guid FROM project_refs WHERE project_id=?");
    const remove = db.prepare("DELETE FROM project_refs WHERE project_id=? AND item_id=? AND guid=?");
    const move = db.prepare("UPDATE project_refs SET file_path=?, scanned_at=? WHERE project_id=? AND item_id=? AND guid=? AND file_path IS NOT ?");
    const link = db.prepare(`
      INSERT OR IGNORE INTO project_refs(project_id, item_id, asset_id, guid, file_path, scanned_at)
      SELECT ?, a.item_id, a.id, ?, ?, ? FROM unitypackage_assets u
      JOIN assets a ON a.id=u.asset_id JOIN items i ON i.id=a.item_id
      WHERE u.guid=? COLLATE NOCASE AND a.status='present' AND i.status<>'trashed'
        AND (a.content_version IS NULL OR a.content_version=a.size || ':' || COALESCE(a.mtime, ''))
      ORDER BY a.id
    `);
    const at = new Date().toISOString();
    db.transaction(() => {
      for (const { item_id, guid } of select.all(this.projectId) as { item_id: number; guid: string }[]) {
        const key = guid.toLowerCase();
        if (!changed.has(key)) continue;
        const paths = this.pathsByGuid.get(key);
        if (!paths?.size) remove.run(this.projectId, item_id, guid);
        else if (paths.size === 1) {
          const path = paths.values().next().value!;
          move.run(path, at, this.projectId, item_id, guid, path);
        }
      }
      for (const guid of changed) {
        const paths = this.pathsByGuid.get(guid);
        if (paths?.size === 1) link.run(this.projectId, guid, paths.values().next().value, at, guid);
      }
    })();
  }

  refreshLibraryLinks() {
    if (!this.initialized || this.stopped) return;
    const all = new Set(this.pathsByGuid.keys());
    if (!this.problem) {
      const refs = this.repo.connection.prepare("SELECT DISTINCT guid FROM project_refs WHERE project_id=?").all(this.projectId) as { guid: string }[];
      for (const { guid } of refs) all.add(guid.toLowerCase());
    }
    this.reconcile(all);
    this.revision++;
  }

  page(query: string, offset: number): ProjectAssetSyncPage {
    const needle = query.trim().toLowerCase();
    this.sorted ??= [...this.files.keys()].sort((a, b) => a.localeCompare(b));
    const matching = needle ? this.sorted.filter((path) => path.toLowerCase().includes(needle)) : this.sorted;
    const start = Math.min(offset, Math.max(0, Math.floor((matching.length - 1) / PAGE_SIZE) * PAGE_SIZE));
    return {
      state: this.problem ? "limited" : this.initialized ? "watching" : "indexing",
      active: true, problem: this.problem, lastSyncAt: this.lastSyncAt, revision: this.revision,
      files: matching.slice(start, start + PAGE_SIZE).map((path) => {
        const guid = this.files.get(path)!;
        return { path, guid, ambiguous: (this.pathsByGuid.get(guid)?.size ?? 0) > 1 };
      }),
      fileCount: this.files.size, total: matching.length, offset: start, pageSize: PAGE_SIZE,
    };
  }

  hasUniqueFile(guid: string) { return this.pathsByGuid.get(guid)?.size === 1; }

  async close() {
    this.stopped = true;
    clearTimeout(this.timer);
    await this.watcher.close();
    await this.running;
  }
}

export class ProjectAssetSync {
  private watches = new Map<string, ProjectAssetWatch>();
  private closed = false;
  constructor(private repo: Repo) {}

  async start(path: string) {
    const native = hostProjectPath(path);
    if (!isAbsolute(native)) throw new AppError("INVALID_INPUT", "请选择本机 Unity 工程目录", 400);
    const key = normalizePath(native);
    if (this.watches.has(key)) return;
    const [assets, version] = await Promise.all([
      lstat(join(native, "Assets")).catch(() => null),
      lstat(join(native, "ProjectSettings", "ProjectVersion.txt")).catch(() => null),
    ]);
    if (!assets?.isDirectory() || assets.isSymbolicLink() || !version?.isFile()) {
      throw new AppError("INVALID_INPUT", "找不到 Unity 工程的 Assets 或 ProjectVersion.txt", 400);
    }
    const watchProject = await canonicalWatchPath(native);
    if (this.closed) throw new AppError("UPSTREAM_ERROR", "AssetVault 正在关闭", 503);
    if (this.watches.has(key)) return;
    const projectId = this.repo.ensureProject(basename(path) || path, path);
    this.watches.set(key, new ProjectAssetWatch(this.repo, projectId, native, watchProject));
  }

  async stop(path: string) {
    const key = normalizePath(hostProjectPath(path));
    const watch = this.watches.get(key);
    this.watches.delete(key);
    await watch?.close();
  }

  page(path: string, query = "", offset = 0): ProjectAssetSyncPage {
    return this.watches.get(normalizePath(hostProjectPath(path)))?.page(query, offset) ?? {
      active: false, state: "idle", problem: null, lastSyncAt: null, revision: 0,
      files: [], fileCount: 0, total: 0, offset: 0, pageSize: PAGE_SIZE,
    };
  }

  requireFile(path: string, guid: string) {
    if (!/^[a-f0-9]{32}$/i.test(guid)) throw new AppError("INVALID_INPUT", "素材 GUID 无效", 400);
    if (!this.watches.get(normalizePath(hostProjectPath(path)))?.hasUniqueFile(guid.toLowerCase())) {
      throw new AppError("NOT_FOUND", "同步清单中找不到唯一的素材位置", 404);
    }
  }

  refreshLibraryLinks(projectId: number) {
    for (const watch of this.watches.values()) if (watch.projectId === projectId) watch.refreshLibraryLinks();
  }

  async close() {
    this.closed = true;
    const watches = [...this.watches.values()];
    this.watches.clear();
    await Promise.all(watches.map((watch) => watch.close()));
  }
}
