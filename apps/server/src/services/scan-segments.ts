import { readdir } from "node:fs/promises";
import { join } from "node:path";
import { SKIP_DIR } from "./scan";

export interface ScanSegment { path: string; maxDepth: number; rootFilesOnly: boolean }
export interface ScanSegmentPlan { segments: ScanSegment[]; directoriesVisited: number }

/**
 * Partition a bounded-depth scan into independently complete directory scopes.
 * Files directly in the original root get their own maxDepth=0 segment. Descendant
 * directories are cut where the remaining depth fits one normal scan (six levels),
 * or at a leaf before that point. No traversal cursor or unvisited path is skipped.
 */
export async function planScanSegments(root: string, maxDepth: number, opts: { maxSegments?: number; maxDirectories?: number } = {}): Promise<ScanSegmentPlan> {
  const maxSegments = Math.max(1, Math.min(180, opts.maxSegments ?? 180));
  const maxDirectories = Math.max(1, Math.min(100_000, opts.maxDirectories ?? 50_000));
  const cutDepth = Math.max(1, maxDepth - 6);
  const segments: ScanSegment[] = [{ path: root, maxDepth: 0, rootFilesOnly: true }];
  let directoriesVisited = 1;
  const add = (segment: ScanSegment) => {
    if (segments.length >= maxSegments) throw Object.assign(new Error(`partition exceeds ${maxSegments} segments`), { code: "SEGMENT_LIMIT" });
    segments.push(segment);
  };

  const descend = async (dir: string, depth: number): Promise<void> => {
    if (directoriesVisited >= maxDirectories) throw Object.assign(new Error(`partition exceeds ${maxDirectories} directories`), { code: "SEGMENT_LIMIT" });
    let entries;
    try { entries = await readdir(dir, { withFileTypes: true }); }
    catch (error) { throw Object.assign(new Error(`cannot enumerate segment directory: ${dir}`), { code: "SEGMENT_READ_ERROR", cause: error }); }
    if (entries.some((entry) => entry.isSymbolicLink())) throw Object.assign(new Error(`symbolic links block safe partition planning: ${dir}`), { code: "SEGMENT_LINK" });
    const children = entries.filter((entry) => !SKIP_DIR.has(entry.name) && entry.isDirectory());
    if (depth >= cutDepth || children.length === 0 || depth >= maxDepth) {
      add({ path: dir, maxDepth: Math.max(0, maxDepth - depth), rootFilesOnly: false });
      return;
    }
    for (const child of children) {
      const childPath = join(dir, child.name);
      directoriesVisited++;
      if (depth + 1 >= cutDepth || depth + 1 >= maxDepth) {
        add({ path: childPath, maxDepth: Math.max(0, maxDepth - depth - 1), rootFilesOnly: false });
      } else {
        await descend(childPath, depth + 1);
      }
    }
  };

  // A flat directory cannot be subdivided safely by position. Keep its root files
  // in one bounded segment and disclose the remaining cap if that segment truncates.
  const rootEntries = await readdir(root, { withFileTypes: true }).catch((error) => {
    throw Object.assign(new Error(`cannot enumerate scan root: ${root}`), { code: "SEGMENT_READ_ERROR", cause: error });
  });
  const rootChildren = rootEntries.filter((entry) => !SKIP_DIR.has(entry.name) && entry.isDirectory());
  if (rootEntries.some((entry) => entry.isSymbolicLink())) throw Object.assign(new Error(`symbolic links block safe partition planning: ${root}`), { code: "SEGMENT_LINK" });
  for (const child of rootChildren) {
    if (directoriesVisited >= maxDirectories) throw Object.assign(new Error(`partition exceeds ${maxDirectories} directories`), { code: "SEGMENT_LIMIT" });
    const childPath = join(root, child.name);
    directoriesVisited++;
    if (cutDepth <= 1 || maxDepth <= 1) add({ path: childPath, maxDepth: Math.max(0, maxDepth - 1), rootFilesOnly: false });
    else await descend(childPath, 1);
  }
  return { segments, directoriesVisited };
}
