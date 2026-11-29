import { createHash } from "node:crypto";
import { mkdtemp, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { listArchive, readArchiveEntry, detectContainer } from "../../../../packages/core/src/archive/list";
import { listUnityPackage } from "../../../../packages/core/src/unitypackage";

const LIST_BUDGET = { maxEntries: 5000, maxEntryBytes: 64 * 1024 * 1024, maxTotalBytes: 512 * 1024 * 1024, metadataOnly: true, maxMetadataBytes: 32 * 1024 * 1024, timeoutMs: 15_000 } as const;
const ENTRY_HASH_MAX = 8 * 1024 * 1024;
const TOTAL_HASH_BUDGET = 32 * 1024 * 1024;
const HASH_ENTRY_MAX = 24;
const MAX_NESTED_PACKAGES = 2;
const MAX_NESTED_PACKAGE_BYTES = 24 * 1024 * 1024;
const TARGET_EXTS = new Set([".mat", ".fbx", ".obj", ".blend", ".dae", ".3ds", ".max", ".png", ".jpg", ".jpeg", ".tga", ".psd", ".tif", ".tiff", ".bmp", ".exr", ".hdr", ".gif", ".webp"]);

function category(path: string): "material" | "texture" | "model" | null {
  const ext = path.slice(path.lastIndexOf("/") + 1).toLowerCase().match(/\.[^.]+$/)?.[0] ?? "";
  if (ext === ".mat") return "material";
  if ([".png", ".jpg", ".jpeg", ".tga", ".psd", ".tif", ".tiff", ".bmp", ".exr", ".hdr", ".gif", ".webp"].includes(ext)) return "texture";
  if ([".fbx", ".obj", ".blend", ".dae", ".3ds", ".max"].includes(ext)) return "model";
  return null;
}
const sha = (data: Buffer) => createHash("sha256").update(data).digest("hex");

async function nestedPackageDiff(path: string, aBytes: Buffer, bBytes: Buffer): Promise<unknown> {
  const dir = await mkdtemp(join(tmpdir(), "asset-vault-version-diff-"));
  try {
    const aFile = join(dir, "a.unitypackage"), bFile = join(dir, "b.unitypackage");
    await Promise.all([writeFile(aFile, aBytes), writeFile(bFile, bBytes)]);
    const opts = { maxAssets: 1000, maxEntryBytes: 8 * 1024 * 1024, maxTotalBytes: 64 * 1024 * 1024, includeContentHashes: true, timeoutMs: 8000 };
    const [a, b] = await Promise.all([listUnityPackage(aFile, opts), listUnityPackage(bFile, opts)]);
    const am = new Map(a.assets.map((asset) => [asset.guid.toLowerCase(), asset]));
    const bm = new Map(b.assets.map((asset) => [asset.guid.toLowerCase(), asset]));
    const entries = [...new Set([...am.keys(), ...bm.keys()])].sort().map((guid) => {
      const left = am.get(guid), right = bm.get(guid);
      const contentChanged = left && right && left.contentSha256 && right.contentSha256 ? left.contentSha256 !== right.contentSha256 : null;
      return { guid, state: !left ? "added" : !right ? "removed" : left.assetPath !== right.assetPath ? "path_changed" : contentChanged ? "content_changed" : "same", pathA: left?.assetPath ?? null, pathB: right?.assetPath ?? null, type: right?.type ?? left?.type ?? null, sizeA: left?.size ?? null, sizeB: right?.size ?? null, contentChanged };
    });
    return { path, truncated: a.truncated || b.truncated, limitedA: a.limited, limitedB: b.limited,
      counts: { added: entries.filter((e) => e.state === "added").length, removed: entries.filter((e) => e.state === "removed").length,
        pathChanged: entries.filter((e) => e.state === "path_changed").length, contentChanged: entries.filter((e) => e.contentChanged === true).length,
        unknownContent: entries.filter((e) => e.contentChanged === null && e.state !== "added" && e.state !== "removed").length }, entries };
  } finally { await rm(dir, { recursive: true, force: true }); }
}

/** Bounded metadata diff for ordinary archives. It does not extract files to user locations. */
export async function diffOrdinaryArchives(pathA: string, pathB: string): Promise<Record<string, unknown> | null> {
  const kindA = detectContainer(pathA), kindB = detectContainer(pathB);
  if (!["zip", "rar", "7z"].includes(kindA ?? "") || !["zip", "rar", "7z"].includes(kindB ?? "")) return null;
  const [a, b] = await Promise.all([listArchive(pathA, LIST_BUDGET), listArchive(pathB, LIST_BUDGET)]);
  const mapA = new Map(a.entries.filter((e) => !e.isDir).map((e) => [e.path.replace(/\\/g, "/"), e]));
  const mapB = new Map(b.entries.filter((e) => !e.isDir).map((e) => [e.path.replace(/\\/g, "/"), e]));
  const keys = [...new Set([...mapA.keys(), ...mapB.keys()])].sort();
  const entries = keys.map((path) => {
    const left = mapA.get(path), right = mapB.get(path);
    const type = category(path);
    const nestedPackage = path.toLowerCase().endsWith(".unitypackage");
    return { path, category: type, nestedPackage, state: !left ? "added" : !right ? "removed" : left.size !== right.size ? "size_changed" : "same",
      sizeA: left?.size ?? null, sizeB: right?.size ?? null, contentChanged: null as boolean | null, contentHashStatus: (type || nestedPackage) && left && right && left.size === right.size ? "pending" : "not_compared" };
  });
  const aIndex = new Map(entries.map((e, i) => [e.path, i]));
  let bytesHashed = 0, entriesHashed = 0, budgetExceeded = false;
  const nestedPackages: unknown[] = [];
  const beganAt = Date.now();
  for (const entry of entries) {
    if (!entry.contentHashStatus || entry.contentHashStatus !== "pending") continue;
    const left = mapA.get(entry.path)!, right = mapB.get(entry.path)!;
    const i = aIndex.get(entry.path)!;
    if (entry.nestedPackage) {
      if (nestedPackages.length >= MAX_NESTED_PACKAGES || left.size > MAX_NESTED_PACKAGE_BYTES || right.size > MAX_NESTED_PACKAGE_BYTES || bytesHashed + left.size + right.size > TOTAL_HASH_BUDGET || Date.now() - beganAt > 12_000) {
        budgetExceeded = true; entries[i].contentHashStatus = "unknown_budget"; continue;
      }
      try {
        const [ab, bb] = await Promise.all([
          readArchiveEntry(pathA, left.path, MAX_NESTED_PACKAGE_BYTES, { timeoutMs: 5000 }),
          readArchiveEntry(pathB, right.path, MAX_NESTED_PACKAGE_BYTES, { timeoutMs: 5000 }),
        ]);
        bytesHashed += ab.length + bb.length;
        const detail = await nestedPackageDiff(entry.path, ab, bb);
        nestedPackages.push(detail);
        entries[i].contentHashStatus = "nested_compared";
        entries[i].contentChanged = sha(ab) !== sha(bb);
      } catch { entries[i].contentHashStatus = "unknown_nested"; }
      continue;
    }
    if (!TARGET_EXTS.has(entry.path.slice(entry.path.lastIndexOf("/") + 1).toLowerCase().match(/\.[^.]+$/)?.[0] ?? "")) continue;
    if (entriesHashed >= HASH_ENTRY_MAX || left.size > ENTRY_HASH_MAX || bytesHashed + left.size * 2 > TOTAL_HASH_BUDGET || Date.now() - beganAt > 12_000) {
      budgetExceeded = true; entries[i].contentHashStatus = "unknown_budget"; continue;
    }
    try {
      const [ab, bb] = await Promise.all([
        readArchiveEntry(pathA, left.path, ENTRY_HASH_MAX, { timeoutMs: 4000 }),
        readArchiveEntry(pathB, right.path, ENTRY_HASH_MAX, { timeoutMs: 4000 }),
      ]);
      bytesHashed += ab.length + bb.length; entriesHashed++;
      entries[i].contentChanged = sha(ab) !== sha(bb);
      entries[i].contentHashStatus = "compared";
    } catch { entries[i].contentHashStatus = "unknown_read"; }
  }
  const byCategory = { material: { changed: 0, same: 0, unknown: 0 }, texture: { changed: 0, same: 0, unknown: 0 }, model: { changed: 0, same: 0, unknown: 0 } };
  for (const entry of entries) {
    if (!entry.category) continue;
    const row = byCategory[entry.category];
    if (entry.contentChanged === true) row.changed++;
    else if (entry.contentChanged === false) row.same++;
    else row.unknown++;
  }
  return { kind: "archive", containerA: kindA, containerB: kindB, truncatedA: a.truncated, truncatedB: b.truncated,
    limitedA: a.limited, limitedB: b.limited, passwordProtectedA: a.passwordProtected, passwordProtectedB: b.passwordProtected,
    counts: { a: mapA.size, b: mapB.size, added: entries.filter((e) => e.state === "added").length,
      removed: entries.filter((e) => e.state === "removed").length, sizeChanged: entries.filter((e) => e.state === "size_changed").length,
      samePath: entries.filter((e) => e.state === "same" || e.state === "size_changed").length,
      contentChanged: entries.filter((e) => e.contentChanged === true).length, sameContent: entries.filter((e) => e.contentChanged === false).length,
      unknownContent: entries.filter((e) => e.contentChanged === null && (e.category !== null || e.nestedPackage)).length, byCategory },
    hashLimits: { maxEntries: HASH_ENTRY_MAX, maxEntryBytes: ENTRY_HASH_MAX, totalSourceBytes: TOTAL_HASH_BUDGET, entriesHashed, bytesHashed, budgetExceeded }, nestedPackages, entries };
}
