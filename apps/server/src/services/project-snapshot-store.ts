import { createHash, randomUUID } from "node:crypto";
import { constants, createReadStream, createWriteStream, type BigIntStats } from "node:fs";
import { link, lstat, mkdir, open, readFile, readdir, realpath, rename, rm, unlink, writeFile } from "node:fs/promises";
import { dirname, extname, join } from "node:path";
import { Readable, Transform } from "node:stream";
import { pipeline } from "node:stream/promises";
import { createGunzip, createGzip } from "node:zlib";
import type { ProjectSnapshot, ProjectSnapshotDeletion, ProjectTimelineDiff } from "../../../../packages/core/src/project-timeline";
import { fileFingerprintStamp, readFileFingerprints, saveFileFingerprints, SNAPSHOT_HASH, type FileFingerprints } from "./project-snapshot-fingerprints";

export const PROJECT_ROOTS = ["Assets", "Packages", "ProjectSettings"] as const;
export type ProjectFileEntry = { path: string; kind: "file" | "dir"; sha256?: string; size: number };
export type ProjectTree = { entries: ProjectFileEntry[]; fingerprint: string; bytes: number };
export type StoredProjectSnapshot = ProjectSnapshot & { tree: ProjectTree };
export type Progress = (phase: string, processed: number) => void;

const MAX_ENTRIES = 1_000_000;
const MANIFEST_LIMIT = 128 * 1024 * 1024;
const HEADER_LIMIT = 16 * 1024;
const DIFF_LIMIT = 5000;
const MIN_COMPRESS_BYTES = 512;
const COMPRESS_RATIO_THRESHOLD = 0.95;
const INCOMPRESSIBLE_EXTS = new Set([
  ".png", ".jpg", ".jpeg", ".webp", ".gif",
  ".zip", ".7z", ".rar", ".gz", ".bz2", ".xz",
  ".mp3", ".ogg", ".mp4", ".webm", ".mkv", ".avi",
  ".woff2", ".pdf",
]);
const ID = /^[a-f0-9]{8}(?:-[a-f0-9]{4}){3}-[a-f0-9]{12}$/;
const DEVICE = /^(con|prn|aux|nul|com[1-9¹²³]|lpt[1-9¹²³]) *(?:\..*)?$/i;

function shouldCompress(relativePath: string, size: number): boolean {
  if (size < MIN_COMPRESS_BYTES) return false;
  return !INCOMPRESSIBLE_EXTS.has(extname(relativePath).toLowerCase());
}

async function publishTempFile(temporary: string, target: string): Promise<boolean> {
  await directory(dirname(target), true);
  try {
    await link(temporary, target);
    return true;
  } catch (error) {
    const code = (error as NodeJS.ErrnoException).code;
    if (code === "EEXIST") return false;
    if (!["EPERM", "ENOTSUP", "EOPNOTSUPP"].includes(code ?? "")) throw error;
    if (!(await statIfPresent(target))) {
      await rename(temporary, target);
      return true;
    }
    return false;
  }
}

async function verifyGzipFile(gzPath: string, expectedHash: string, expectedSize: number): Promise<boolean> {
  try {
    const stat = await statIfPresent(gzPath);
    if (!stat?.isFile()) return false;
    const digest = createHash("sha256");
    let size = 0;
    const meter = new Transform({
      transform(chunk, _encoding, done) {
        size += chunk.length;
        if (size > expectedSize) { done(new Error("size exceeded")); return; }
        digest.update(chunk);
        done();
      },
    });
    await pipeline(createReadStream(gzPath), createGunzip(), meter);
    return size === expectedSize && digest.digest("hex") === expectedHash;
  } catch {
    return false;
  }
}

export function validateProjectEntryPath(path: string): void {
  if (typeof path !== "string" || path.length > 32767 || path.includes("\\")) throw new Error("快照的工程相对路径无效。");
  const parts = path.split("/");
  if (!PROJECT_ROOTS.some((root) => root === parts[0]) || parts.some((part) =>
    !part || part === "." || part === ".." || /[<>:"|?*\x00-\x1f]/.test(part) || /[. ]$/.test(part) || DEVICE.test(part))) {
    throw new Error("快照包含不安全的工程相对路径。" + path);
  }
}

async function statIfPresent(path: string): Promise<BigIntStats | null> {
  try { return await lstat(path, { bigint: true }); }
  catch (error) {
    if ((error as NodeJS.ErrnoException).code === "ENOENT") return null;
    throw error;
  }
}

async function directory(path: string, create = false): Promise<void> {
  if (create) {
    try { await mkdir(path); }
    catch (error) { if ((error as NodeJS.ErrnoException).code !== "EEXIST") throw error; }
  }
  if (!(await lstat(path)).isDirectory()) throw new Error("快照目录无效或为链接。" + path);
}

function sameStat(a: BigIntStats, b: BigIntStats): boolean {
  return a.dev === b.dev && a.ino === b.ino && a.size === b.size && a.birthtimeNs === b.birthtimeNs
    && a.mtimeNs === b.mtimeNs && a.ctimeNs === b.ctimeNs;
}

function fingerprint(entries: ProjectFileEntry[]): string {
  return createHash("sha256").update(JSON.stringify(entries)).digest("hex");
}

function validateTree(tree: ProjectTree): void {
  if (!tree || !Array.isArray(tree.entries) || tree.entries.length > MAX_ENTRIES || !Number.isSafeInteger(tree.bytes) || tree.bytes < 0) {
    throw new Error("快照文件清单无效。");
  }
  let bytes = 0;
  const foldedPaths = new Set<string>();
  const dirs = new Set<string>();
  for (const entry of tree.entries) {
    validateProjectEntryPath(entry?.path);
    const folded = entry.path.normalize("NFC").toLowerCase();
    if (foldedPaths.has(folded) || !Number.isSafeInteger(entry.size) || entry.size < 0) throw new Error("快照含重复或无效文件。" + entry.path);
    foldedPaths.add(folded);
    if (entry.kind === "dir" && entry.size === 0 && entry.sha256 === undefined) {
      dirs.add(entry.path);
    } else if (entry.kind === "file" && entry.path.includes("/") && SNAPSHOT_HASH.test(entry.sha256 ?? "")) {
      bytes += entry.size;
    } else throw new Error("快照含无效的文件记录。" + entry.path);
  }
  for (const entry of tree.entries) {
    const slash = entry.path.lastIndexOf("/");
    if (slash >= 0 && !dirs.has(entry.path.slice(0, slash))) throw new Error("快照文件缺少上级目录。" + entry.path);
  }
  if (!dirs.has("Assets") || !dirs.has("ProjectSettings") || bytes !== tree.bytes || fingerprint(tree.entries) !== tree.fingerprint) {
    throw new Error("快照清单校验失败。");
  }
}

function comparisonEntries(tree: ProjectTree) {
  const nonemptyDirs = new Set(tree.entries.map((entry) => entry.path.slice(0, entry.path.lastIndexOf("/"))));
  return new Map(tree.entries.flatMap((entry) => entry.kind === "file"
    ? [[entry.path, entry] as const]
    : nonemptyDirs.has(entry.path) ? [] : [[entry.path + "/", entry] as const]));
}

export function diffProjectTrees(from: ProjectTree, to: ProjectTree): ProjectTimelineDiff {
  const previous = comparisonEntries(from);
  const current = comparisonEntries(to);
  const entries: ProjectTimelineDiff["entries"] = [];
  let added = 0, modified = 0, removed = 0;
  function push(entry: ProjectTimelineDiff["entries"][number]) {
    if (entries.length < DIFF_LIMIT) entries.push(entry);
  }
  for (const [path, entry] of current) {
    const old = previous.get(path);
    if (!old) {
      added++;
      push({ path, kind: "added", afterBytes: entry.kind === "file" ? entry.size : undefined });
    } else if (old.sha256 !== entry.sha256) {
      modified++;
      push({ path, kind: "modified", beforeBytes: old.size, afterBytes: entry.size });
    }
  }
  for (const [path, entry] of previous) {
    if (current.has(path)) continue;
    removed++;
    push({ path, kind: "removed", beforeBytes: entry.kind === "file" ? entry.size : undefined });
  }
  const total = added + modified + removed;
  entries.sort((a, b) => a.path.localeCompare(b.path));
  return { added, modified, removed, total, entries, truncated: total > entries.length };
}

function validSummary(value: ProjectSnapshot, id: string): boolean {
  return value?.id === id && typeof value.name === "string" && typeof value.note === "string"
    && typeof value.createdAt === "string" && Number.isFinite(Date.parse(value.createdAt))
    && (value.kind === "manual" || value.kind === "before_restore")
    && [value.files, value.bytes, value.storedBytes].every((count) => Number.isSafeInteger(count) && count >= 0);
}

export class ProjectSnapshotStore {
  private readonly base: string;
  private readonly objects: string;

  constructor(dataDir: string) {
    this.base = join(dataDir, "project-snapshots");
    this.objects = join(this.base, "objects");
  }

  objectPath(hash: string): string {
    if (!SNAPSHOT_HASH.test(hash)) throw new Error("快照内容指纹无效。");
    return join(this.objects, hash.slice(0, 2), hash);
  }

  objectCompressedPath(hash: string): string {
    return this.objectPath(hash) + ".gz";
  }

  async resolveObject(hash: string, expectedSize: number): Promise<{ path: string; compressed: boolean; storedBytes: number }> {
    const rawPath = this.objectPath(hash);
    const gzPath = rawPath + ".gz";
    for (const dir of [this.base, this.objects, dirname(rawPath)]) await directory(dir);
    const gzStat = await statIfPresent(gzPath);
    if (gzStat) {
      if (gzStat.isFile()) return { path: gzPath, compressed: true, storedBytes: Number(gzStat.size) };
      throw new Error("快照文件缺失或大小不符。");
    }
    const rawStat = await statIfPresent(rawPath);
    if (rawStat && Number.isSafeInteger(expectedSize) && expectedSize >= 0 && rawStat.isFile() && rawStat.size === BigInt(expectedSize)) {
      return { path: rawPath, compressed: false, storedBytes: Number(rawStat.size) };
    }
    throw new Error("快照文件缺失或大小不符。");
  }

  async objectSource(hash: string, size: number): Promise<string> {
    const path = this.objectPath(hash);
    for (const dir of [this.base, this.objects, dirname(path)]) await directory(dir);
    const stat = await lstat(path);
    if (!stat.isFile() || stat.size !== size) throw new Error("快照文件缺失或大小不符。");
    return path;
  }

  async openObjectStream(hash: string, expectedSize: number): Promise<Readable> {
    if (!Number.isSafeInteger(expectedSize) || expectedSize < 0) throw new Error("快照文件大小无效。");
    const resolved = await this.resolveObject(hash, expectedSize);
    const handle = await open(resolved.path, constants.O_RDONLY | (process.platform === "win32" ? 0 : constants.O_NOFOLLOW));
    try {
      const stat = await handle.stat({ bigint: true });
      if (!stat.isFile() || (!resolved.compressed && stat.size !== BigInt(expectedSize))) {
        await handle.close();
        throw new Error("快照文件缺失或大小不符。");
      }
    } catch (error) {
      await handle.close().catch(() => {});
      throw error;
    }
    const source = handle.createReadStream();
    const digest = createHash("sha256");
    let bytes = 0;
    const verify = new Transform({
      transform(chunk, _encoding, done) {
        bytes += chunk.length;
        if (bytes > expectedSize) { done(new Error("快照文件校验失败。")); return; }
        digest.update(chunk);
        done(null, chunk);
      },
      flush(done) {
        if (bytes !== expectedSize || digest.digest("hex") !== hash) {
          done(new Error("快照文件校验失败。"));
          return;
        }
        done();
      },
    });
    if (!resolved.compressed) {
      source.on("error", (error) => verify.destroy(error));
      verify.on("close", () => { if (!source.destroyed) source.destroy(); });
      return source.pipe(verify);
    }
    const gunzip = createGunzip();
    source.on("error", (error) => { gunzip.destroy(error); verify.destroy(error); });
    gunzip.on("error", (error) => verify.destroy(error));
    verify.on("close", () => {
      if (!gunzip.destroyed) gunzip.destroy();
      if (!source.destroyed) source.destroy();
    });
    return source.pipe(gunzip).pipe(verify);
  }

  async readObjectBuffer(hash: string, expectedSize: number, maxBytes?: number): Promise<Buffer> {
    if (!Number.isSafeInteger(expectedSize) || expectedSize < 0) throw new Error("快照文件大小无效。");
    if (maxBytes !== undefined && expectedSize > maxBytes) throw new Error("快照文件超出允许读取的大小。");
    const stream = await this.openObjectStream(hash, expectedSize);
    const chunks: Buffer[] = [];
    let total = 0;
    for await (const chunk of stream) {
      const buf = Buffer.isBuffer(chunk) ? chunk : Buffer.from(chunk);
      total += buf.length;
      if (total > expectedSize) throw new Error("快照文件校验失败。");
      chunks.push(buf);
    }
    if (total !== expectedSize) throw new Error("快照文件校验失败。");
    return Buffer.concat(chunks, total);
  }

  private projectDir(id: number): string {
    if (!Number.isSafeInteger(id) || id <= 0) throw new Error("工程编号无效。");
    return join(this.base, "project-" + id);
  }

  private async projectIdentity(projectPath: string): Promise<string> {
    const path = await realpath(projectPath);
    await directory(path);
    return path;
  }

  private async snapshotDir(projectId: number, projectPath: string, create = false): Promise<string | null> {
    const dir = this.projectDir(projectId);
    if (!create && !(await statIfPresent(this.base))) return null;
    if (create) await mkdir(dirname(this.base), { recursive: true });
    await directory(this.base, create);
    if (!create && !(await statIfPresent(dir))) return null;
    await directory(dir, create);
    const identityPath = join(dir, "project-path.json");
    const identityStat = await statIfPresent(identityPath);
    if (identityStat) {
      if (!identityStat.isFile() || identityStat.size > 64 * 1024) throw new Error("快照的工程地址记录无效。");
      const identity = JSON.parse(await readFile(identityPath, "utf8")) as { path: string };
      if (identity.path !== projectPath) throw new Error("工程登记路径已变化，快照仍属于原工程。");
    } else if (create) {
      const temporary = join(dir, ".identity-" + randomUUID());
      try {
        await writeFile(temporary, JSON.stringify({ path: projectPath }), { flag: "wx" });
        await rename(temporary, identityPath);
      } finally { await rm(temporary, { force: true }); }
    } else return null;
    const snapshots = join(dir, "snapshots");
    if (!create && !(await statIfPresent(snapshots))) return null;
    await directory(snapshots, create);
    return snapshots;
  }

  async scanCurrent(projectId: number, projectPath: string, progress?: Progress): Promise<ProjectTree> {
    const canonical = await this.projectIdentity(projectPath);
    const snapshots = await this.snapshotDir(projectId, canonical);
    const cached = snapshots ? await readFileFingerprints(dirname(snapshots), canonical) : undefined;
    return this.scan(canonical, { progress, cached });
  }

  async scan(projectPath: string, options: {
    store?: boolean; progress?: Progress; cached?: FileFingerprints; remember?: FileFingerprints;
  } = {}): Promise<ProjectTree & { storedBytes: number }> {
    const startedAt = BigInt(Date.now()) * 1_000_000n;
    const root = await this.projectIdentity(projectPath);
    const entries: ProjectFileEntry[] = [];
    const stamps: { path: string; stat: BigIntStats; relativePath: string }[] = [];
    let bytes = 0, storedBytes = 0;
    if (options.store) {
      await directory(this.base, true);
      await directory(this.objects, true);
    }
    const walk = async (path: string, relativePath: string, stat: BigIntStats) => {
      validateProjectEntryPath(relativePath);
      if (entries.length >= MAX_ENTRIES) throw new Error("此工程的快照条目超过 100 万项。");
      stamps.push({ path, stat, relativePath });
      if (stat.isDirectory()) {
        entries.push({ path: relativePath, kind: "dir", size: 0 });
        for (const child of (await readdir(path)).sort()) {
          const childPath = join(path, child);
          await walk(childPath, relativePath + "/" + child, await lstat(childPath, { bigint: true }));
        }
        return;
      }
      if (!stat.isFile()) throw new Error("快照只支持普通文件与目录。" + relativePath);
      const size = Number(stat.size);
      const stamp = options.cached || options.remember ? fileFingerprintStamp(stat, startedAt) : undefined;
      const cached = stamp && options.cached?.get(relativePath);
      let hash: string | undefined;
      if (cached && cached.stamp === stamp) {
        // Object eviction or a malformed object falls back to reading the live file.
        if (await this.resolveObject(cached.hash, size).catch(() => null)) hash = cached.hash;
      }
      if (!hash) {
        const result = await this.readContent(path, stat, relativePath, options.store === true);
        hash = result.hash;
        if (result.stored) storedBytes += result.storedBytes;
      }
      if (stamp) options.remember?.set(relativePath, { stamp, hash });
      entries.push({ path: relativePath, kind: "file", sha256: hash, size });
      bytes += size;
      options.progress?.("scan", entries.length);
    };
    for (const name of PROJECT_ROOTS) {
      const path = join(root, name);
      const stat = await statIfPresent(path);
      if (name === "Packages" && !stat) continue;
      if (!stat?.isDirectory()) throw new Error("Unity 工程目录缺失或无效。" + name);
      await walk(path, name, stat);
    }
    for (const stamp of stamps) {
      const current = await statIfPresent(stamp.path);
      if (!current || !sameStat(current, stamp.stat)) throw new Error("扫描期间文件有变化，请保存后重试。" + stamp.relativePath);
    }
    if (!entries.some((entry) => entry.path === "Packages") && await statIfPresent(join(root, "Packages"))) {
      throw new Error("扫描期间 Packages 目录有变化，请重新扫描。");
    }
    if (await realpath(projectPath) !== root) throw new Error("扫描期间工程路径有变化。");
    entries.sort((a, b) => a.path < b.path ? -1 : a.path > b.path ? 1 : 0);
    const tree = { entries, bytes, fingerprint: fingerprint(entries) };
    validateTree(tree);
    return { ...tree, storedBytes };
  }

  private async readContent(path: string, expected: BigIntStats, relativePath: string, store: boolean) {
    const size = Number(expected.size);
    const tryCompress = store && shouldCompress(relativePath, size);
    const temporary = store ? join(this.objects, ".capture-" + randomUUID() + (tryCompress ? ".gz" : "")) : undefined;
    const rawFallbackTemp = tryCompress ? join(this.objects, ".capture-" + randomUUID()) : undefined;
    const handle = await open(path, constants.O_RDONLY | (process.platform === "win32" ? 0 : constants.O_NOFOLLOW));
    try {
      if (!sameStat(expected, await handle.stat({ bigint: true }))) throw new Error("扫描期间文件有变化。" + relativePath);
      const input = handle.createReadStream({ autoClose: false });
      const digest = createHash("sha256");
      if (temporary && tryCompress) {
        const hashStream = new Transform({ transform(chunk, _encoding, done) { digest.update(chunk); done(null, chunk); } });
        await pipeline(input, hashStream, createGzip({ level: 6 }), createWriteStream(temporary, { flags: "wx" }));
      } else if (temporary) {
        const hashStream = new Transform({ transform(chunk, _encoding, done) { digest.update(chunk); done(null, chunk); } });
        await pipeline(input, hashStream, createWriteStream(temporary, { flags: "wx" }));
      } else {
        for await (const chunk of input) digest.update(chunk);
      }
      if (!sameStat(expected, await handle.stat({ bigint: true }))) throw new Error("扫描期间文件有变化。" + relativePath);
      const hash = digest.digest("hex");
      if (!temporary) return { hash, stored: false, storedBytes: 0 };

      const existing = await this.resolveObject(hash, size).catch(() => null);
      if (existing) return { hash, stored: false, storedBytes: 0 };

      if (tryCompress) {
        const gzStat = await lstat(temporary);
        if (gzStat.size < size * COMPRESS_RATIO_THRESHOLD) {
          const target = this.objectCompressedPath(hash);
          const stored = await publishTempFile(temporary, target);
          const verified = await this.resolveObject(hash, size);
          return { hash, stored, storedBytes: stored ? verified.storedBytes : 0 };
        }
        const fallbackInput = handle.createReadStream({ start: 0, autoClose: false });
        const fallbackDigest = createHash("sha256");
        const fallbackHashStream = new Transform({ transform(chunk, _encoding, done) { fallbackDigest.update(chunk); done(null, chunk); } });
        await pipeline(fallbackInput, fallbackHashStream, createWriteStream(rawFallbackTemp!, { flags: "wx" }));
        if (!sameStat(expected, await handle.stat({ bigint: true })) || fallbackDigest.digest("hex") !== hash) {
          throw new Error("扫描期间文件有变化。" + relativePath);
        }
        const target = this.objectPath(hash);
        const stored = await publishTempFile(rawFallbackTemp!, target);
        await this.resolveObject(hash, size);
        return { hash, stored, storedBytes: stored ? size : 0 };
      }

      const target = this.objectPath(hash);
      const stored = await publishTempFile(temporary, target);
      await this.resolveObject(hash, size);
      return { hash, stored, storedBytes: stored ? size : 0 };
    } finally {
      await handle.close();
      if (temporary) await rm(temporary, { force: true });
      if (rawFallbackTemp) await rm(rawFallbackTemp, { force: true });
    }
  }

  async save(projectId: number, projectPath: string, name: string, note: string, kind: ProjectSnapshot["kind"],
    progress?: Progress, expectedFingerprint?: string): Promise<StoredProjectSnapshot> {
    const canonical = await this.projectIdentity(projectPath);
    const snapshots = (await this.snapshotDir(projectId, canonical, true))!;
    // Restore safety snapshots are always fully hashed, even if the preview used the cache.
    const useCache = kind === "manual" && expectedFingerprint === undefined;
    const cached = useCache ? await readFileFingerprints(dirname(snapshots), canonical) : undefined;
    const remember = useCache ? new Map<string, { stamp: string; hash: string }>() : undefined;
    const { storedBytes, ...tree } = await this.scan(canonical, { store: true, progress, cached, remember });
    if (expectedFingerprint && expectedFingerprint !== tree.fingerprint) throw new Error("工程自预览后已变化，请重新比较。");
    const id = randomUUID();
    const summary: ProjectSnapshot = { id, name, note, kind, createdAt: new Date().toISOString(),
      files: tree.entries.filter((entry) => entry.kind === "file").length, bytes: tree.bytes, storedBytes };
    const header = '{"summary":' + JSON.stringify(summary) + ',\n';
    const manifest = header + '"tree":' + JSON.stringify(tree) + '}\n';
    if (Buffer.byteLength(manifest) > MANIFEST_LIMIT) throw new Error("工程快照清单超过 128 MB。");
    const temporary = join(snapshots, "." + id + ".tmp");
    try {
      await writeFile(temporary, manifest, { flag: "wx" });
      await rename(temporary, join(snapshots, id + ".json"));
    } finally { await rm(temporary, { force: true }); }
    if (remember) await saveFileFingerprints(dirname(snapshots), canonical, remember);
    return { ...summary, tree };
  }

  async list(projectId: number, projectPath: string): Promise<ProjectSnapshot[]> {
    const dir = await this.snapshotDir(projectId, await this.projectIdentity(projectPath));
    if (!dir) return [];
    const summaries: ProjectSnapshot[] = [];
    for (const name of await readdir(dir)) {
      const id = name.slice(0, -5);
      if (!name.endsWith(".json") || !ID.test(id)) continue;
      const path = join(dir, name);
      if (!(await lstat(path)).isFile()) throw new Error("发现无效的快照文件。");
      const handle = await open(path, "r");
      try {
        const buffer = Buffer.alloc(HEADER_LIMIT);
        const { bytesRead } = await handle.read(buffer, 0, buffer.length, 0);
        const first = buffer.subarray(0, bytesRead).toString("utf8").split("\n", 1)[0];
        if (!first.startsWith('{"summary":') || !first.endsWith(",")) throw new Error("快照摘要无法读取。");
        const { summary } = JSON.parse(first.slice(0, -1) + "}") as { summary: ProjectSnapshot };
        if (!validSummary(summary, id)) throw new Error("快照摘要无效。");
        summaries.push(summary);
      } finally { await handle.close(); }
    }
    return summaries.sort((a, b) => b.createdAt.localeCompare(a.createdAt));
  }

  async read(projectId: number, projectPath: string, id: string): Promise<StoredProjectSnapshot> {
    if (!ID.test(id)) throw new Error("快照编号无效。");
    const dir = await this.snapshotDir(projectId, await this.projectIdentity(projectPath));
    if (!dir) throw new Error("找不到此工程快照。");
    return this.readManifest(dir, id);
  }

  private async readManifest(dir: string, id: string): Promise<StoredProjectSnapshot> {
    const path = join(dir, id + ".json");
    const stat = await statIfPresent(path);
    if (!stat?.isFile() || stat.size > MANIFEST_LIMIT) throw new Error("快照清单不存在或无法读取。");
    const { summary, tree } = JSON.parse(await readFile(path, "utf8")) as { summary: ProjectSnapshot; tree: ProjectTree };
    if (!validSummary(summary, id)) throw new Error("快照摘要无效。");
    validateTree(tree);
    if (summary.bytes !== tree.bytes || summary.files !== tree.entries.filter((entry) => entry.kind === "file").length) {
      throw new Error("快照统计与文件清单不符。");
    }
    return { ...summary, tree };
  }

  async deleteSnapshot(projectId: number, projectPath: string, id: string, progress?: Progress): Promise<ProjectSnapshotDeletion> {
    if (!ID.test(id)) throw new Error("快照编号无效。");
    const dir = await this.snapshotDir(projectId, await this.projectIdentity(projectPath));
    if (!dir) throw new Error("找不到此工程快照。");
    const { tree, ...snapshot } = await this.readManifest(dir, id);
    const unused = new Map<string, number>();
    for (const file of tree.entries) if (file.sha256) unused.set(file.sha256, file.size);

    // Objects are shared by all project histories. Check references before removing the manifest.
    let checked = 0;
    progress?.("delete_checking", checked);
    for (const project of await readdir(this.base)) {
      if (!unused.size || !/^project-\d+$/.test(project)) continue;
      const projectDir = join(this.base, project);
      await directory(projectDir);
      const otherDir = join(projectDir, "snapshots");
      if (!(await statIfPresent(otherDir))) continue;
      await directory(otherDir);
      for (const name of await readdir(otherDir)) {
        const otherId = name.slice(0, -5);
        if (!unused.size) break;
        if (!name.endsWith(".json") || !ID.test(otherId) || (otherDir === dir && otherId === id)) continue;
        const other = await this.readManifest(otherDir, otherId);
        for (const file of other.tree.entries) if (file.sha256) unused.delete(file.sha256);
        progress?.("delete_checking", ++checked);
      }
    }
    await unlink(join(dir, id + ".json"));

    let reclaimedBytes = 0, cleanupFailures = 0, processed = 0;
    progress?.("delete_reclaiming", processed);
    for (const [hash, bytes] of unused) {
      try {
        const rawPath = this.objectPath(hash);
        const gzPath = rawPath + ".gz";
        for (const dir of [this.base, this.objects, dirname(rawPath)]) await directory(dir);
        let removedAny = false;
        const gzStat = await statIfPresent(gzPath);
        if (gzStat) {
          if (!gzStat.isFile()) throw new Error("快照文件无效。");
          await unlink(gzPath);
          reclaimedBytes += Number(gzStat.size);
          removedAny = true;
        }
        const rawStat = await statIfPresent(rawPath);
        if (rawStat) {
          if (!rawStat.isFile() || rawStat.size !== BigInt(bytes)) throw new Error("快照文件缺失或大小不符。");
          await unlink(rawPath);
          reclaimedBytes += Number(rawStat.size);
          removedAny = true;
        }
        if (!removedAny) throw Object.assign(new Error("ENOENT"), { code: "ENOENT" });
      } catch (error) {
        if ((error as NodeJS.ErrnoException).code !== "ENOENT") cleanupFailures++;
      }
      progress?.("delete_reclaiming", ++processed);
    }
    return { snapshot, reclaimedBytes, cleanupFailures };
  }

  async compactObjects(progress?: Progress): Promise<{
    scanned: number;
    compressed: number;
    orphansRemoved: number;
    bytesBefore: number;
    bytesAfter: number;
    bytesSaved: number;
  }> {
    let scanned = 0, compressed = 0, orphansRemoved = 0, bytesBefore = 0, bytesAfter = 0;
    if (!(await statIfPresent(this.base)) || !(await statIfPresent(this.objects))) {
      return { scanned, compressed, orphansRemoved, bytesBefore, bytesAfter, bytesSaved: 0 };
    }
    await directory(this.base);
    await directory(this.objects);

    const referenced = new Map<string, number>();
    let manifestsChecked = 0;
    progress?.("compact_scanning_manifests", manifestsChecked);
    for (const project of await readdir(this.base)) {
      if (!/^project-\d+$/.test(project)) continue;
      const projectDir = join(this.base, project);
      await directory(projectDir);
      const snapshotsDir = join(projectDir, "snapshots");
      if (!(await statIfPresent(snapshotsDir))) continue;
      await directory(snapshotsDir);
      for (const name of await readdir(snapshotsDir)) {
        const id = name.slice(0, -5);
        if (!name.endsWith(".json") || !ID.test(id)) continue;
        const manifest = await this.readManifest(snapshotsDir, id);
        for (const entry of manifest.tree.entries) {
          if (entry.sha256) referenced.set(entry.sha256, entry.size);
        }
        progress?.("compact_scanning_manifests", ++manifestsChecked);
      }
    }

    progress?.("compact_objects", scanned);
    for (const shard of await readdir(this.objects)) {
      if (shard.startsWith(".capture-") || shard.startsWith(".compact-")) continue;
      if (!/^[a-f0-9]{2}$/.test(shard)) continue;
      const shardDir = join(this.objects, shard);
      const shardStat = await statIfPresent(shardDir);
      if (!shardStat?.isDirectory()) continue;

      for (const name of await readdir(shardDir)) {
        if (name.startsWith(".capture-") || name.startsWith(".compact-")) continue;
        const isGz = name.endsWith(".gz");
        const hash = isGz ? name.slice(0, -3) : name;
        if (!SNAPSHOT_HASH.test(hash) || hash.slice(0, 2) !== shard) continue;

        const filePath = join(shardDir, name);
        const stat = await statIfPresent(filePath);
        if (!stat?.isFile()) continue;

        const fileBytes = Number(stat.size);
        bytesBefore += fileBytes;
        scanned++;

        const expectedSize = referenced.get(hash);
        if (expectedSize === undefined) {
          await unlink(filePath);
          orphansRemoved++;
          progress?.("compact_objects", scanned);
          continue;
        }

        if (isGz) {
          bytesAfter += fileBytes;
          progress?.("compact_objects", scanned);
          continue;
        }

        if (stat.size !== BigInt(expectedSize)) {
          bytesAfter += fileBytes;
          progress?.("compact_objects", scanned);
          continue;
        }

        const gzPath = filePath + ".gz";
        if (await statIfPresent(gzPath)) {
          if (await verifyGzipFile(gzPath, hash, expectedSize)) {
            await unlink(filePath);
          } else {
            bytesAfter += fileBytes;
          }
          progress?.("compact_objects", scanned);
          continue;
        }

        if (expectedSize >= MIN_COMPRESS_BYTES) {
          const tempGz = join(shardDir, ".compact-" + randomUUID() + ".gz");
          try {
            await pipeline(createReadStream(filePath), createGzip({ level: 6 }), createWriteStream(tempGz, { flags: "wx" }));
            const gzStat = await lstat(tempGz);
            if (gzStat.size < expectedSize * COMPRESS_RATIO_THRESHOLD && await verifyGzipFile(tempGz, hash, expectedSize)) {
              const published = await publishTempFile(tempGz, gzPath);
              if (published || await verifyGzipFile(gzPath, hash, expectedSize)) {
                await unlink(filePath);
                compressed++;
                bytesAfter += published ? gzStat.size : Number((await lstat(gzPath)).size);
              } else {
                bytesAfter += fileBytes;
              }
            } else {
              bytesAfter += fileBytes;
            }
          } finally {
            await rm(tempGz, { force: true });
          }
        } else {
          bytesAfter += fileBytes;
        }
        progress?.("compact_objects", scanned);
      }
    }

    return { scanned, compressed, orphansRemoved, bytesBefore, bytesAfter, bytesSaved: Math.max(0, bytesBefore - bytesAfter) };
  }
}
