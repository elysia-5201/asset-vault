import { lstat } from "node:fs/promises";
import { join, basename as hostBasename } from "node:path";
import { AppError } from "../../../../packages/core/src/contracts";
import { basename, normalizePath } from "../../../../packages/core/src/pathnorm";
import {
  isReproductionPackagePath, REPRODUCTION_MANIFEST_BYTES,
  type ProjectReproductionManifest, type ProjectReproductionReport, type ReproductionEnvironment,
  type ReproductionFileCheck, type ReproductionItem, type ReproductionPackage, type ReproductionPackageCheck,
} from "../../../../packages/core/src/project-reproduction";
import type { Repo } from "../db/repo";
import { listInventoryEvidence, recordedInventoryLocations, type InventoryRunEvidence } from "./project-inventory";
import {
  findReproductionAssets, isReproductionFilePath, openReproductionProject, reproductionHashes,
} from "./project-reproduction-files";
import { SOURCE_SNAPSHOT_VERSION, type SourceSnapshot } from "./structure";
import { toHostPath } from "./unity";

const MAX_RECORDS = 20_000;
const MAX_CANDIDATES = 32;
const SHA256 = /^[a-f0-9]{64}$/;
const GUID = /^[a-f0-9]{32}$/;
const BOOTH_ID = /^\d{1,20}$/;

function record(value: unknown): Record<string, unknown> {
  return value && typeof value === "object" && !Array.isArray(value) ? value as Record<string, unknown> : {};
}

function invalid(): never {
  throw new AppError("INVALID_INPUT", "复现清单格式无效，或包含不支持的版本、路径或条目。", 400);
}

function boundedString(value: unknown, max: number): string {
  if (typeof value !== "string" || !value.length || value.length > max || value.includes("\0")) return invalid();
  return value;
}

function date(value: unknown): string {
  const at = boundedString(value, 64);
  if (!Number.isFinite(Date.parse(at))) return invalid();
  return at;
}

function digest(value: unknown): string | null {
  if (value === null) return null;
  if (typeof value === "string" && SHA256.test(value)) return value;
  return invalid();
}

export function readReproductionManifest(raw: unknown): ProjectReproductionManifest {
  const manifest = record(raw);
  if (manifest.format !== "assetvault-project-reproduction" || manifest.version !== 1 || !Array.isArray(manifest.items)) return invalid();
  const env = record(manifest.environment);
  const sdk: Record<string, string> = {};
  for (const [id, version] of Object.entries(record(env.sdk))) {
    if (!/^com\.vrchat\.(base|avatars|worlds)$/.test(id)) return invalid();
    sdk[id] = boundedString(version, 128);
  }
  let remaining = MAX_RECORDS - manifest.items.length;
  if (remaining < 0) return invalid();
  const items = manifest.items.map((value): ReproductionItem => {
    const row = record(value);
    if (!Array.isArray(row.packages) || !Array.isArray(row.files)) return invalid();
    remaining -= row.packages.length + row.files.length;
    if (remaining < 0) return invalid();
    const packages = row.packages.map((value): ReproductionPackage => {
      const pkg = record(value);
      const name = boundedString(pkg.name, 512);
      const innerPath = pkg.innerPath === null ? null : boundedString(pkg.innerPath, 4096);
      if (/[/\\:\r\n]/.test(name) || name === "." || name === ".." || (innerPath !== null && !isReproductionPackagePath(innerPath))) return invalid();
      return { name, innerPath, importedAt: date(pkg.importedAt), sha256: digest(pkg.sha256) };
    });
    const fileIds = new Set<string>();
    const files = row.files.map((value) => {
      const file = record(value);
      const guid = boundedString(file.guid, 32);
      const path = boundedString(file.path, 32767);
      const packageIndex = file.packageIndex;
      if (!GUID.test(guid) || !isReproductionFilePath(path) || fileIds.has(guid) ||
        (packageIndex !== null && (typeof packageIndex !== "number" || !Number.isInteger(packageIndex) || packageIndex < 0 || packageIndex >= packages.length))) return invalid();
      fileIds.add(guid);
      return { guid, path, packageIndex, sha256: digest(file.sha256), metaSha256: digest(file.metaSha256) };
    });
    const boothId = row.boothId === null ? null : boundedString(row.boothId, 20);
    if (boothId !== null && !BOOTH_ID.test(boothId)) return invalid();
    return { uid: boundedString(row.uid, 128), title: boundedString(row.title, 8192), boothId, packages, files };
  });
  return {
    format: "assetvault-project-reproduction", version: 1, capturedAt: date(manifest.capturedAt),
    projectName: boundedString(manifest.projectName, 512),
    environment: { unityVersion: env.unityVersion === null ? null : boundedString(env.unityVersion, 128), sdk }, items,
  };
}

function sourcePackage(run: InventoryRunEvidence, snapshot: SourceSnapshot | null): ReproductionPackage | null {
  if (!run.sourcePath || !Number.isFinite(Date.parse(run.recordedAt))) return null;
  const name = basename(run.sourcePath);
  if (!name || /[/\\:\r\n\0]/.test(name) || name === "." || name === ".." || name.length > 512) return null;
  const key = normalizePath(run.sourcePath);
  const unit = snapshot?.units.find((row) => row && row.unitId === run.unitId && row.assetId === run.assetId && row.containerPath === key);
  const container = unit && snapshot?.containers.find((row) => row && typeof row.path === "string" && normalizePath(row.path) === key);
  return {
    name, importedAt: run.recordedAt, innerPath: typeof unit?.relPath === "string" && isReproductionPackagePath(unit.relPath) ? unit.relPath : null,
    sha256: container?.ok && typeof container.sha256 === "string" && SHA256.test(container.sha256) ? container.sha256 : null,
  };
}

function readSourceSnapshot(raw: string | null | undefined): SourceSnapshot | null {
  try {
    const value = JSON.parse(raw ?? "null");
    if (value?.version === SOURCE_SNAPSHOT_VERSION && value.algorithm === "sha256-full"
      && Array.isArray(value.units) && Array.isArray(value.containers)) return value;
  } catch { /* A legacy plan may lack a readable source snapshot. */ }
  return null;
}

function captureManifest(repo: Repo, path: string, projectName: string, environment: ReproductionEnvironment): ProjectReproductionManifest {
  const evidence = listInventoryEvidence(repo, path);
  const snapshotForPlan = repo.connection.prepare("SELECT source_snapshot_json FROM import_plans WHERE id=?");
  const itemRows = repo.connection.prepare("SELECT uid, title, source_site, source_item_id FROM items WHERE id=?");
  const grouped = new Map<number, InventoryRunEvidence[]>();
  for (const row of evidence.runs) {
    const rows = grouped.get(row.itemId) ?? [];
    if (!grouped.has(row.itemId)) grouped.set(row.itemId, rows);
    rows.push(row);
  }
  const snapshots = new Map<number, SourceSnapshot | null>();
  const items = evidence.items.map(({ itemId }): ReproductionItem => {
    const row = itemRows.get(itemId) as { uid: string; title: string; source_site: string; source_item_id: string | null };
    const packages: ReproductionPackage[] = [];
    const indices = new Map<string, number>();
    const fileSources = new Map<string, { index: number; at: string }>();
    for (const run of grouped.get(itemId) ?? []) {
      if (!snapshots.has(run.planId)) {
        const plan = snapshotForPlan.get(run.planId) as { source_snapshot_json: string | null } | undefined;
        snapshots.set(run.planId, readSourceSnapshot(plan?.source_snapshot_json));
      }
      const pkg = sourcePackage(run, snapshots.get(run.planId) ?? null);
      if (!pkg) continue;
      const key = JSON.stringify([pkg.name, pkg.innerPath, pkg.sha256]);
      let index = indices.get(key);
      if (index === undefined) {
        index = packages.length;
        indices.set(key, index);
        packages.push(pkg);
      } else if (packages[index].importedAt < pkg.importedAt) packages[index] = pkg;
      for (const file of recordedInventoryLocations(run)) {
        const previous = fileSources.get(file.guid);
        if (!previous || previous.at < run.recordedAt) fileSources.set(file.guid, { index, at: run.recordedAt });
      }
    }
    const files = (evidence.files.get(itemId) ?? []).filter((file) => isReproductionFilePath(file.path)).map((file) => ({
      ...file, sha256: null, metaSha256: null, packageIndex: fileSources.get(file.guid)?.index ?? null,
    }));
    return {
      uid: row.uid, title: row.title || "未命名素材",
      boothId: row.source_site === "booth" && BOOTH_ID.test(row.source_item_id ?? "") ? row.source_item_id : null,
      packages, files,
    };
  });
  const manifest: ProjectReproductionManifest = {
    format: "assetvault-project-reproduction", version: 1, capturedAt: new Date().toISOString(), projectName, environment, items,
  };
  if (items.reduce((sum, item) => sum + item.files.length + item.packages.length + 1, 0) > MAX_RECORDS) {
    throw new AppError("INVALID_INPUT", "工程复现清单超过 20,000 条记录。", 413);
  }
  return manifest;
}

type LocalPackage = NonNullable<ReproductionPackageCheck["local"]>;

function localLibrary(repo: Repo, hashes: ReturnType<typeof reproductionHashes>) {
  const byUid = repo.connection.prepare("SELECT id FROM items WHERE uid=? AND status<>'trashed'");
  const eligible = "a.status='present' AND i.status<>'trashed'";
  const columns = "a.id AS assetId, a.item_id AS itemId, a.path";
  const byHash = repo.connection.prepare(
    "SELECT " + columns + " FROM assets a JOIN items i ON i.id=a.item_id WHERE " + eligible + " AND a.sha256=@sha" +
    " UNION SELECT " + columns + " FROM asset_signatures s JOIN assets a ON a.id=s.asset_id JOIN items i ON i.id=a.item_id" +
    " WHERE " + eligible + " AND s.file_sha=@sha LIMIT " + (MAX_CANDIDATES + 1),
  );
  const byItem = repo.connection.prepare(
    "SELECT " + columns + " FROM assets a JOIN items i ON i.id=a.item_id WHERE " + eligible + " AND a.item_id=? ORDER BY a.id",
  );
  return {
    itemId(item: ReproductionItem): number | null {
      const sameUid = byUid.get(item.uid) as { id: number } | undefined;
      if (sameUid) return sameUid.id;
      const sameBooth = item.boothId && repo.getItemBySource("booth", item.boothId);
      return sameBooth && sameBooth.status !== "trashed" ? sameBooth.id : null;
    },
    async compare(pkg: ReproductionPackage, itemId: number | null): Promise<ReproductionPackageCheck> {
      if (!pkg.sha256) return { state: "unknown" };
      const candidates = new Map<number, LocalPackage>();
      const name = pkg.name.toLowerCase();
      if (itemId !== null) {
        for (const asset of byItem.iterate(itemId) as Iterable<LocalPackage>) {
          if (basename(asset.path).toLowerCase() === name) candidates.set(asset.assetId, asset);
          if (candidates.size > MAX_CANDIDATES) break;
        }
      }
      // Hash hits take priority, including renamed files or copies attached to other catalog items.
      const exactCandidates = byHash.all({ sha: pkg.sha256 }) as LocalPackage[];
      const all = new Map(exactCandidates.map((asset) => [asset.assetId, asset]));
      for (const [id, asset] of candidates) if (!all.has(id)) all.set(id, asset);
      let different: LocalPackage | undefined;
      let incomplete = all.size > MAX_CANDIDATES;
      for (const asset of [...all.values()].slice(0, MAX_CANDIDATES)) {
        const localPath = toHostPath(asset.path);
        const current = await hashes.read(localPath);
        if (current === pkg.sha256) return { state: "exact", local: asset };
        if (current === null) {
          const missing = await lstat(localPath).then(() => false, (err: NodeJS.ErrnoException) =>
            err.code === "ENOENT" || err.code === "ENOTDIR");
          if (!missing) incomplete = true;
        }
        else if (candidates.has(asset.assetId) && !different) different = asset;
      }
      if (incomplete) return { state: "unknown" };
      return different ? { state: "different", local: different } : { state: "missing" };
    },
  };
}

export async function reproduceProject(
  repo: Repo, path: string, manifest: ProjectReproductionManifest | undefined, signal: AbortSignal,
): Promise<ProjectReproductionReport> {
  const { root, environment } = await openReproductionProject(path);
  const created = manifest === undefined;
  manifest ??= captureManifest(repo, path, hostBasename(root), environment);
  const guids = new Set(manifest.items.flatMap((item) => item.files.map((file) => file.guid)));
  const { hits, scanComplete } = await findReproductionAssets(root, guids, signal);
  const hashes = reproductionHashes(signal);
  const library = localLibrary(repo, hashes);
  const items: ProjectReproductionReport["items"] = [];
  for (const item of manifest.items) {
    const itemId = library.itemId(item);
    const files: ReproductionFileCheck[] = [];
    for (const file of item.files) {
      const found = hits.get(file.guid);
      if (!found?.length) { files.push({ state: scanComplete ? "missing" : "unknown" }); continue; }
      if (found.length > 1) { files.push({ state: "ambiguous" }); continue; }
      const hit = found[0];
      const moved = process.platform === "win32" ? hit.path.toLowerCase() !== file.path.toLowerCase() : hit.path !== file.path;
      const sha256 = !hit.directory && (created || file.sha256) ? await hashes.readAsset(root, hit.path) : null;
      let state: ReproductionFileCheck["state"] = "present";
      if (created) {
        file.path = hit.path;
        file.sha256 = sha256;
        file.metaSha256 = hit.metaSha256;
      } else if ((file.metaSha256 && file.metaSha256 !== hit.metaSha256)
        || (file.sha256 && (hit.directory || (sha256 && file.sha256 !== sha256)))) state = "changed";
      else if (file.sha256 && !sha256) state = "unknown";
      else if (file.sha256 || (hit.directory && file.metaSha256)) state = "unchanged";
      files.push({ state, actualPath: hit.path, moved: !created && moved });
    }
    const packages: ReproductionPackageCheck[] = [];
    for (const pkg of item.packages) packages.push(await library.compare(pkg, itemId));
    items.push({ itemId, files, packages });
  }
  if (created && Buffer.byteLength(JSON.stringify(manifest), "utf8") > REPRODUCTION_MANIFEST_BYTES) {
    throw new AppError("INVALID_INPUT", "工程复现清单超过 8 MB，无法导出。", 413);
  }
  return { created, manifest, environment, scanComplete, hashLimited: hashes.limited, items };
}
