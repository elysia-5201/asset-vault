import { watch, type FSWatcher } from "node:fs";
import { lstat, opendir, readdir, realpath } from "node:fs/promises";
import { basename, dirname, isAbsolute, join, relative, resolve, sep } from "node:path";
import { normalizePath } from "../../../../packages/core/src/pathnorm";
import { archiveCandidate, SKIP_DIR, walkCancelledError, walkCandidates, type ScannedFile, type ScanStats, type ScanWalkProgress } from "./scan";

const MAX_ROOTS = 8;
const MAX_PATHS = 2048;
const MAX_BASELINE_AGE = 12 * 60 * 60 * 1000;

async function inspectRoot(path: string) {
  try {
    const entry = await lstat(path);
    if (!entry.isDirectory()) return null;
    const canonical = await realpath(path);
    const dir = await opendir(path);
    await dir.close();
    return { canonical, identity: JSON.stringify([canonical, entry.dev, entry.ino, entry.birthtimeMs]) };
  } catch { return null; }
}

export function scanRelativeParts(root: string, path: string) {
  const rel = relative(root, path);
  if (!rel || isAbsolute(rel) || rel === ".." || rel.startsWith(".." + sep)) return null;
  return rel.split(sep);
}

interface TrackedRoot {
  watcher: FSWatcher;
  identity: string;
  paths: Set<string>;
  baselineAt: number;
  invalid: boolean;
}

export class ScanChanges {
  private roots = new Map<string, TrackedRoot>();
  private stopped = false;

  close() {
    this.stopped = true;
    for (const entry of this.roots.values()) entry.watcher.close();
    this.roots.clear();
  }

  async open(path: string, maxDepth: number) {
    if (this.stopped || !isAbsolute(path)) return null;
    const root = resolve(path);
    const info = await inspectRoot(root);
    if (this.stopped) return null;
    const key = root + "\0" + maxDepth;
    let entry = this.roots.get(key);
    if (!entry || !info || entry.identity !== info.identity || entry.invalid) {
      entry?.watcher.close();
      this.roots.delete(key);
      if (!info) return null;
      try {
        const watcher = watch(info.canonical, { recursive: true, persistent: false });
        const tracker: TrackedRoot = { watcher, identity: info.identity, paths: new Set(), baselineAt: 0, invalid: false };
        const invalidate = () => { tracker.invalid = true; watcher.close(); };
        watcher.on("error", invalidate);
        watcher.on("close", () => { tracker.invalid = true; });
        watcher.on("change", (_event, filename) => {
          if (tracker.invalid) return;
          if (typeof filename !== "string" || !filename || isAbsolute(filename)) { invalidate(); return; }
          const child = join(root, filename);
          const parts = scanRelativeParts(root, child);
          if (!parts) { invalidate(); return; }
          if (parts.length > maxDepth + 1 || parts.some((name) => SKIP_DIR.has(name))) return;
          tracker.paths.add(child);
          if (tracker.paths.size > MAX_PATHS) invalidate();
        });
        this.roots.set(key, tracker);
        entry = tracker;
        if (this.roots.size > MAX_ROOTS) {
          const oldest = this.roots.keys().next().value!;
          this.roots.get(oldest)?.watcher.close();
          this.roots.delete(oldest);
        }
      } catch { return null; }
    }
    const tracked = entry;
    const current = async () => !this.stopped && !tracked.invalid &&
      (await inspectRoot(root))?.identity === info.identity && !this.stopped && !tracked.invalid;
    return {
      pending: () => !tracked.invalid && tracked.baselineAt > Date.now() - MAX_BASELINE_AGE ? [...tracked.paths] : null,
      reset: () => { tracked.baselineAt = 0; tracked.paths.clear(); },
      saveBaseline: async (unapplied: string[]) => {
        if (!await current()) return;
        for (const file of unapplied) {
          const parts = scanRelativeParts(root, file);
          if (parts && parts.length <= maxDepth + 1 && !parts.some((name) => SKIP_DIR.has(name))) tracked.paths.add(file);
          if (tracked.paths.size > MAX_PATHS) { tracked.invalid = true; tracked.watcher.close(); return; }
        }
        tracked.baselineAt = Date.now();
      },
      current,
      canonical: info.canonical,
    };
  }
}

export interface ChangedPathsScan {
  stats: ScanStats;
  /** Only these paths and their descendants were evaluated for potential removal. */
  scopes: string[];
}

// ENOENT can also come from a dangling Windows junction. Require an accessible
// ancestor to confirm the first missing path segment is absent from its listing.
async function entryAbsent(root: string, path: string) {
  let child = path;
  while (scanRelativeParts(root, child)) {
    const parent = dirname(child);
    const names = await readdir(parent).catch((error: NodeJS.ErrnoException) => error);
    if (!(names instanceof Error)) {
      const key = normalizePath(basename(child));
      return !names.some((name) => normalizePath(name) === key);
    }
    if (names.code !== "ENOENT") return false;
    child = parent;
  }
  return false;
}

export async function scanChangedPaths(
  root: string, canonicalRoot: string, paths: string[], maxDepth: number, limit: number, signal?: AbortSignal,
  onProgress?: (progress: ScanWalkProgress) => void,
): Promise<ChangedPathsScan | null> {
  const stats: ScanStats = {
    files: 0, dirs: 0, bytes: 0, filesOut: [], truncated: false, errors: [], errorCount: 0, complete: false,
    readability: { rootReadable: true, dirsRead: 0, dirsFailed: 0, entriesStatFailed: 0 },
  };
  const scopes: string[] = [];
  for (const path of paths.slice().sort((a, b) => a.length - b.length)) {
    if (signal?.aborted) throw walkCancelledError();
    if (scopes.some((parent) => path === parent || scanRelativeParts(parent, path))) continue;
    const parts = scanRelativeParts(root, path);
    if (!parts || parts.length > maxDepth + 1 || parts.some((name) => SKIP_DIR.has(name))) continue;
    onProgress?.({ path, files: stats.filesOut.length, dirs: stats.dirs, bytes: stats.bytes, errors: 0 });
    const entry = await lstat(path).catch((error: NodeJS.ErrnoException) => error);
    if (entry instanceof Error) {
      if (entry.code !== "ENOENT" || !await entryAbsent(root, path)) return null;
      scopes.push(path);
      continue;
    }
    const canonical = await realpath(path).catch(() => null);
    if (!canonical || entry.isSymbolicLink() || relative(join(canonicalRoot, ...parts), canonical) !== "") return null;
    scopes.push(path);
    if (entry.isDirectory()) {
      if (parts.length > maxDepth) continue;
      let linked = false;
      const scan = await walkCandidates(path, { maxDepth: maxDepth - parts.length, limit: limit - stats.filesOut.length, signal,
        onProgress: (p) => onProgress?.({ ...p, dirs: stats.dirs + p.dirs, files: stats.filesOut.length + p.files, bytes: stats.bytes + p.bytes }),
        onLink: () => { linked = true; },
      }).catch((error: NodeJS.ErrnoException) => {
        if (error.code === "CANCELLED") throw error;
        return null;
      });
      if (!scan?.complete || linked) return null;
      stats.dirs += scan.dirs + 1;
      stats.readability.dirsRead += scan.readability.dirsRead;
      stats.bytes += scan.bytes;
      for (const file of scan.filesOut) stats.filesOut.push(file);
    } else {
      const file = archiveCandidate(path, entry);
      if (file) {
        stats.filesOut.push(file);
        stats.bytes += file.size;
      }
    }
    if (stats.filesOut.length > limit) return null;
  }
  stats.files = stats.filesOut.length;
  return { stats, scopes };
}
