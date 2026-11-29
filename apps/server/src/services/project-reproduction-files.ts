import { lstat, open, opendir, realpath } from "node:fs/promises";
import { isAbsolute, join, relative } from "node:path";
import { AppError } from "../../../../packages/core/src/contracts";
import { sha256Buffer, sha256FileChunked } from "../../../../packages/core/src/hash";
import type { ReproductionEnvironment } from "../../../../packages/core/src/project-reproduction";
import { isProjectAssetPath, parseMetaGuid } from "../../../../packages/core/src/unitymeta";
import { inventoryProjectPath } from "./project-inventory";
import { validateProjectEntryPath } from "./project-snapshot-store";
import { toHostPath } from "./unity";
import { parseUnityVersion } from "./unity-install-core";

const SDK_IDS = ["com.vrchat.base", "com.vrchat.avatars", "com.vrchat.worlds"] as const;
const VERSION = /^\d+\.\d+\.\d+(?:-[\w.-]+)?(?:\+[\w.-]+)?$/;
const MAX_ENTRIES = 300_000;
const MAX_HASH_BYTES = 20 * 1024 ** 3;
const MAX_HASH_FILES = 20_000;
const READ_LIMIT = 1024 * 1024;

export function isReproductionFilePath(path: string): boolean {
  if (!path.startsWith("Assets/") || !isProjectAssetPath(path)) return false;
  try { validateProjectEntryPath(path); return true; }
  catch { return false; }
}

async function regular(root: string, rel: string) {
  const path = join(root, rel);
  const stat = await lstat(path);
  if ((!stat.isFile() && !stat.isDirectory()) || relative(path, await realpath(path)) !== "") {
    throw new Error("Unsupported linked resource");
  }
  return { path, stat };
}

async function readSmall(root: string, rel: string) {
  const { path, stat } = await regular(root, rel);
  if (!stat.isFile() || stat.size > READ_LIMIT) throw new Error("Unsupported file size");
  const handle = await open(path, "r");
  try {
    const buffer = Buffer.allocUnsafe(stat.size + 1);
    let offset = 0;
    while (offset < buffer.length) {
      const { bytesRead } = await handle.read(buffer, offset, buffer.length - offset, offset);
      if (bytesRead === 0) break;
      offset += bytesRead;
    }
    const after = await handle.stat();
    if (offset !== stat.size || after.mtimeMs !== stat.mtimeMs || after.ctimeMs !== stat.ctimeMs || after.ino !== stat.ino) {
      throw new Error("File changed while it was being read");
    }
    return buffer.subarray(0, offset);
  } finally { await handle.close(); }
}

export async function openReproductionProject(input: string): Promise<{ root: string; environment: ReproductionEnvironment }> {
  const path = toHostPath(inventoryProjectPath(input));
  try {
    if (!isAbsolute(path) || /^[\\/]{2}|^\\\\\?\\/.test(path)) throw new Error("Invalid project path");
    const root = await realpath(path);
    if (!(await regular(root, "Assets")).stat.isDirectory()) throw new Error("Invalid Assets directory");
    const version = parseUnityVersion((await readSmall(root, "ProjectSettings/ProjectVersion.txt")).toString("utf8"));
    if (!version) throw new Error("Invalid Unity version");
    async function readJson(rel: string) {
      try { return JSON.parse((await readSmall(root, rel)).toString("utf8").replace(/^\uFEFF/, "")); }
      catch { return null; }
    }
    const [vpm, upm, ...embedded] = await Promise.all([
      readJson("Packages/vpm-manifest.json"), readJson("Packages/packages-lock.json"),
      ...SDK_IDS.map((id) => readJson("Packages/" + id + "/package.json")),
    ]);
    const sdk: Record<string, string> = {};
    for (const [index, id] of SDK_IDS.entries()) {
      const local = embedded[index];
      const candidates = [local?.name === id ? local.version : null, vpm?.locked?.[id]?.version, upm?.dependencies?.[id]?.version];
      const sdkVersion = candidates.find((value) => typeof value === "string" && VERSION.test(value));
      if (sdkVersion) sdk[id] = sdkVersion;
    }
    return { root, environment: { unityVersion: version, sdk } };
  } catch {
    throw new AppError("INVALID_INPUT", "请选择可读取的本地 Unity 工程目录，目录须包含 Assets 和有效的 ProjectVersion.txt。", 400);
  }
}

interface FoundAsset { path: string; metaSha256: string; directory: boolean }

export async function findReproductionAssets(root: string, guids: Set<string>, signal: AbortSignal) {
  const hits = new Map<string, FoundAsset[]>();
  let scanComplete = true;
  let entries = 0;
  async function walk(directory: string): Promise<void> {
    try {
      const { path } = await regular(root, directory);
      for await (const entry of await opendir(path)) {
        signal.throwIfAborted();
        if (++entries > MAX_ENTRIES) { scanComplete = false; return; }
        const rel = directory + "/" + entry.name;
        if (entry.isDirectory() || entry.isSymbolicLink()) {
          if (!isReproductionFilePath(rel)) continue;
          if (entry.isSymbolicLink()) scanComplete = false;
          else await walk(rel);
          continue;
        }
        if (!entry.isFile() || !/\.meta$/i.test(rel)) continue;
        const asset = rel.slice(0, -5);
        if (!isReproductionFilePath(asset)) continue;
        try {
          const bytes = await readSmall(root, rel);
          const guid = parseMetaGuid(bytes.toString("utf8"));
          if (!guid || !guids.has(guid)) continue;
          const { stat } = await regular(root, asset);
          const found = hits.get(guid) ?? [];
          // Two locations are enough to identify a duplicate GUID.
          if (found.length < 2) found.push({ path: asset, metaSha256: sha256Buffer(bytes), directory: stat.isDirectory() });
          hits.set(guid, found);
        } catch (err) {
          if ((err as NodeJS.ErrnoException).code !== "ENOENT") scanComplete = false;
        }
      }
    } catch {
      signal.throwIfAborted();
      scanComplete = false;
    }
  }
  if (guids.size) await walk("Assets");
  return { hits, scanComplete };
}

export function reproductionHashes(signal: AbortSignal) {
  const cache = new Map<string, string | null>();
  let remaining = MAX_HASH_BYTES;
  let limited = false;
  return {
    get limited() { return limited; },
    async read(path: string): Promise<string | null> {
      signal.throwIfAborted();
      if (cache.has(path)) return cache.get(path) ?? null;
      let sha: string | null = null;
      try {
        const before = await lstat(path);
        if (!before.isFile()) return null;
        if (before.size > remaining || cache.size >= MAX_HASH_FILES) { limited = true; return null; }
        remaining -= before.size;
        const result = await sha256FileChunked(path, { signal, timeoutMs: 45_000 });
        const after = await lstat(path);
        if (after.isFile() && before.ino === after.ino && before.size === result.bytes && before.size === after.size
          && before.mtimeMs === after.mtimeMs && before.ctimeMs === after.ctimeMs) sha = result.sha256;
      } catch {
        signal.throwIfAborted();
      }
      cache.set(path, sha);
      return sha;
    },
    async readAsset(root: string, rel: string): Promise<string | null> {
      try { return await this.read((await regular(root, rel)).path); }
      catch { signal.throwIfAborted(); return null; }
    },
  };
}
