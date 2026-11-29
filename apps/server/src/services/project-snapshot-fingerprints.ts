import { createHash, randomUUID } from "node:crypto";
import type { BigIntStats } from "node:fs";
import { lstat, readFile, rename, rm, writeFile } from "node:fs/promises";
import { join } from "node:path";

export const SNAPSHOT_HASH = /^[a-f0-9]{64}$/;
const NS_PER_MS = 1_000_000n;
const MAX_CACHE_BYTES = 128 * 1024 * 1024;

export type FileFingerprints = Map<string, { stamp: string; hash: string }>;

export function fileFingerprintStamp(stat: BigIntStats, startedAt: bigint): string | undefined {
  // Coarse or missing change times and just-written files must be read in full.
  if (stat.ino <= 0n || stat.ctimeNs <= 0n || stat.ctimeNs % NS_PER_MS === 0n
    || stat.ctimeNs >= startedAt || stat.mtimeNs >= startedAt) return;
  return [stat.dev, stat.ino, stat.birthtimeNs, stat.size, stat.mtimeNs, stat.ctimeNs].join(":");
}

function cacheFile(directory: string): string {
  return join(directory, "file-fingerprints-v1.json");
}

export async function readFileFingerprints(directory: string, project: string): Promise<FileFingerprints> {
  try {
    const file = cacheFile(directory);
    const stat = await lstat(file);
    if (!stat.isFile() || stat.size > MAX_CACHE_BYTES) return new Map();
    const { digest, payload } = JSON.parse(await readFile(file, "utf8")) as { digest: string; payload: string };
    if (typeof payload !== "string" || createHash("sha256").update(payload).digest("hex") !== digest) return new Map();
    const parsed = JSON.parse(payload) as { project: string; files: [string, string, string][] };
    if (parsed.project !== project || !Array.isArray(parsed.files)) return new Map();
    const entries: FileFingerprints = new Map();
    for (const [path, stamp, hash] of parsed.files) {
      if (typeof path === "string" && typeof stamp === "string" && typeof hash === "string" && SNAPSHOT_HASH.test(hash)) {
        entries.set(path, { stamp, hash });
      }
    }
    return entries;
  } catch { return new Map(); }
}

export async function saveFileFingerprints(directory: string, project: string, entries: FileFingerprints): Promise<void> {
  const file = cacheFile(directory);
  const temporary = file + "." + randomUUID() + ".tmp";
  try {
    const payload = JSON.stringify({ project, files: Array.from(entries, ([path, { stamp, hash }]) => [path, stamp, hash]) });
    if (Buffer.byteLength(payload) > MAX_CACHE_BYTES) return;
    const digest = createHash("sha256").update(payload).digest("hex");
    const content = JSON.stringify({ digest, payload });
    if (Buffer.byteLength(content) > MAX_CACHE_BYTES) return;
    await writeFile(temporary, content, { flag: "wx" });
    await rename(temporary, file);
  } catch { /* Derived cache: continue using the published snapshot if cache I/O fails. */ }
  finally { await rm(temporary, { force: true }).catch(() => undefined); }
}
