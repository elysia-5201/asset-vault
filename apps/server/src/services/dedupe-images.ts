import { existsSync, lstatSync, realpathSync } from "node:fs";
import { extname, isAbsolute, relative, resolve, sep } from "node:path";
import sharp from "sharp";
import type { DuplicateGroup, DuplicateGroupItem } from "./dedupe";
import type { Repo } from "../db/repo";

const IMAGE_EXTS = new Set([".avif", ".bmp", ".gif", ".jpeg", ".jpg", ".png", ".tif", ".tiff", ".webp"]);

export interface SimilarImagePage {
  groups: DuplicateGroup[];
  scanned: number;
  candidates: number;
  offset: number;
  nextOffset: number | null;
  min: number;
}
interface Candidate { itemId: number; title: string; assetId: number; path: string; size: number; versionKey: null; sha256: string | null; managed: boolean }
interface Hash { candidate: Candidate; bits: bigint; ratio: number }

function managedPath(path: string, mediaRoot: string): boolean {
  try {
    if (lstatSync(mediaRoot).isSymbolicLink() || lstatSync(path).isSymbolicLink()) return false;
    const root = realpathSync(mediaRoot);
    const file = realpathSync(path);
    const rel = relative(root, file);
    return !!rel && rel !== ".." && !rel.startsWith(".." + sep) && !isAbsolute(rel);
  } catch { return false; }
}

function hamming(a: bigint, b: bigint): number {
  let x = a ^ b, n = 0;
  while (x) { n++; x &= x - 1n; }
  return n;
}

async function hashImage(candidate: Candidate): Promise<Hash | null> {
  try {
    const input = sharp(candidate.path, { failOn: "none", limitInputPixels: 40_000_000 }).rotate().flatten({ background: "#fff" }).removeAlpha();
    const metadata = await input.metadata();
    if (!metadata.width || !metadata.height) return null;
    const ratio = metadata.width / metadata.height;
    if (!Number.isFinite(ratio) || ratio < 0.12 || ratio > 8) return null;
    const { data, info } = await input.resize(9, 8, { fit: "fill" }).greyscale().raw().toBuffer({ resolveWithObject: true });
    if (info.width !== 9 || info.height !== 8 || info.channels !== 1 || data.length < 72) return null;
    let min = 255, max = 0, mean = 0;
    for (let i = 0; i < 72; i++) { const v = data[i]!; min = Math.min(min, v); max = Math.max(max, v); mean += v; }
    mean /= 72;
    let variance = 0;
    for (let i = 0; i < 72; i++) variance += (data[i]! - mean) ** 2;
    // Flat thumbnails (blank tiles, transparent canvases, many icons) produce noisy matches.
    if (max - min < 12 || variance / 72 < 18) return null;
    let bits = 0n;
    for (let y = 0; y < 8; y++) for (let x = 0; x < 8; x++) {
      bits <<= 1n;
      if (data[y * 9 + x]! > data[y * 9 + x + 1]!) bits |= 1n;
    }
    return { candidate, bits, ratio };
  } catch { return null; }
}

/**
 * Bounded perceptual scan. Only reads existing local files; managed item images must
 * resolve inside dataDir/media. Loose image assets are also eligible when present.
 * Every request inspects at most 400 candidates and compares only within that page.
 */
export async function findSimilarImageGroups(
  repo: Repo,
  mediaRoot: string,
  opts: { minSimilarity?: number; limit?: number; offset?: number } = {},
): Promise<SimilarImagePage> {
  const min = Math.max(0.75, Math.min(0.99, Number.isFinite(opts.minSimilarity) ? Number(opts.minSimilarity) : 0.9));
  const limit = Math.max(1, Math.min(400, Math.floor(opts.limit ?? 400)));
  const offset = Math.max(0, Math.floor(opts.offset ?? 0));
  const db = repo.connection;
  const imageExt = `(lower(thumb_path) GLOB '*.jpg' OR lower(thumb_path) GLOB '*.jpeg' OR lower(thumb_path) GLOB '*.png' OR lower(thumb_path) GLOB '*.webp' OR lower(thumb_path) GLOB '*.gif' OR lower(thumb_path) GLOB '*.avif' OR lower(thumb_path) GLOB '*.tif' OR lower(thumb_path) GLOB '*.tiff' OR lower(thumb_path) GLOB '*.bmp' OR lower(file_path) GLOB '*.jpg' OR lower(file_path) GLOB '*.jpeg' OR lower(file_path) GLOB '*.png' OR lower(file_path) GLOB '*.webp' OR lower(file_path) GLOB '*.gif' OR lower(file_path) GLOB '*.avif' OR lower(file_path) GLOB '*.tif' OR lower(file_path) GLOB '*.tiff' OR lower(file_path) GLOB '*.bmp')`;
  const assetExt = `(lower(a.path) GLOB '*.jpg' OR lower(a.path) GLOB '*.jpeg' OR lower(a.path) GLOB '*.png' OR lower(a.path) GLOB '*.webp' OR lower(a.path) GLOB '*.gif' OR lower(a.path) GLOB '*.avif' OR lower(a.path) GLOB '*.tif' OR lower(a.path) GLOB '*.tiff' OR lower(a.path) GLOB '*.bmp')`;
  const candidateSql = `SELECT x.item_id, i.title, -x.id AS asset_id, x.thumb_path, x.file_path, x.bytes AS size, x.sha256, 1 AS managed
      FROM item_images x JOIN items i ON i.id=x.item_id WHERE i.status <> 'trashed' AND ${imageExt}
    UNION ALL
    SELECT a.item_id, i.title, a.id AS asset_id, NULL AS thumb_path, a.path AS file_path, a.size, a.sha256, 0 AS managed
      FROM assets a JOIN items i ON i.id=a.item_id WHERE a.status='present' AND i.status <> 'trashed' AND ${assetExt}`;
  const candidates = Number((db.prepare(`SELECT COUNT(*) AS n FROM (${candidateSql})`).get() as { n: number }).n);
  const rows = db.prepare(`SELECT * FROM (${candidateSql}) ORDER BY item_id, asset_id LIMIT ? OFFSET ?`).all(limit, offset) as any[];
  const byKey = new Map<string, Candidate>();
  const add = (r: any, path: string): void => {
    if (!path || !IMAGE_EXTS.has(extname(path).toLowerCase()) || !existsSync(path)) return;
    const managed = Boolean(r.managed);
    if (managed && !managedPath(path, mediaRoot)) return;
    const key = resolve(path).toLowerCase();
    const cur = byKey.get(key);
    const c: Candidate = { itemId: Number(r.item_id), title: String(r.title ?? ""), assetId: Number(r.asset_id), path,
      size: Number(r.size) || 0, versionKey: null, sha256: r.sha256 ? String(r.sha256) : null, managed };
    if (!cur || (managed && !cur.managed)) byKey.set(key, c);
  };
  for (const r of rows) {
    if (r.managed) {
      const thumb = String(r.thumb_path ?? ""), original = String(r.file_path ?? "");
      if (thumb && existsSync(thumb) && managedPath(thumb, mediaRoot)) add(r, thumb);
      else add(r, original);
    } else add(r, String(r.file_path ?? ""));
  }
  const page = [...byKey.values()].sort((a, b) => a.itemId - b.itemId || a.assetId - b.assetId);
  const hashes: Hash[] = [];
  for (let i = 0; i < page.length; i += 4) {
    const batch = await Promise.all(page.slice(i, i + 4).map(hashImage));
    for (const h of batch) if (h) hashes.push(h);
  }
  const maxDistance = Math.floor((1 - min) * 64);
  const groups: DuplicateGroup[] = [];
  for (let i = 0; i < hashes.length && groups.length < 100; i++) {
    for (let j = i + 1; j < hashes.length && groups.length < 100; j++) {
      const a = hashes[i]!, b = hashes[j]!;
      if (a.candidate.path.toLowerCase() === b.candidate.path.toLowerCase() || (a.candidate.sha256 && b.candidate.sha256 && a.candidate.sha256 === b.candidate.sha256)) continue;
      if (Math.abs(Math.log(a.ratio / b.ratio)) > 0.18) continue;
      const distance = hamming(a.bits, b.bits);
      if (distance > maxDistance) continue;
      const items: DuplicateGroupItem[] = [a.candidate, b.candidate].map((x) => ({ itemId: x.itemId, title: x.title,
        assetId: x.assetId, path: x.path, size: x.size, versionKey: null }));
      groups.push({ key: `imgdup:${Math.min(a.candidate.assetId, b.candidate.assetId)}:${Math.max(a.candidate.assetId, b.candidate.assetId)}`,
        similarity: 1 - distance / 64, items, kind: "similar-image" });
    }
  }
  groups.sort((a, b) => b.similarity - a.similarity || (a.key < b.key ? -1 : 1));
  return { groups, scanned: page.length, candidates, offset,
    nextOffset: null, min };
}
