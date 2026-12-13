import { realpathSync } from "node:fs";
import { lstat, realpath } from "node:fs/promises";
import { dirname, relative, resolve } from "node:path";

/**
 * Returns true if any path segment from `target` up to its filesystem root is
 * missing or a symbolic link / Windows NTFS junction.
 */
export async function hasSymlinkSegment(target: string): Promise<boolean> {
  let current = resolve(target);
  while (true) {
    const info = await lstat(current).catch(() => null);
    if (!info || info.isSymbolicLink()) return true;
    const parent = dirname(current);
    if (parent === current) return false;
    current = parent;
  }
}

/**
 * Resolves a path to its canonical host form (expanding Windows 8.3 short
 * names so libuv `fs.watch` / `chokidar` won't trip `fs-event.c` assertions),
 * falling back to `resolve(target)` if unavailable.
 */
export async function canonicalWatchPath(target: string): Promise<string> {
  try { return realpathSync.native(target); } catch {
    return realpath(target).catch(() => resolve(target));
  }
}

/** Synchronous variant of `canonicalWatchPath` for sync watch setup. */
export function canonicalWatchPathSync(target: string): string {
  try { return realpathSync.native(target); } catch { return resolve(target); }
}

/**
 * Verifies that `rawPath` and its `realpath` (`canonicalPath`) refer to the
 * same real directory without passing through a symlink or NTFS junction.
 * Allows Windows 8.3 short-path aliases and drive-letter casing differences.
 */
export async function isSameRealDirectory(rawPath: string, canonicalPath: string | null): Promise<boolean> {
  if (!canonicalPath) return false;
  if (relative(rawPath, canonicalPath) === "") return true;
  return process.platform === "win32" && !(await hasSymlinkSegment(rawPath));
}
