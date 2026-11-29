import { randomUUID } from "node:crypto";
import { isAbsolute, relative, resolve, sep } from "node:path";
import { AppError, type LibraryRecoverySelection } from "../../../../packages/core/src/contracts";
import type { Repo } from "../db/repo";
import { normalizePath } from "../../../../packages/core/src/pathnorm";
import { previewLibraryRecovery, recoverLibraryFiles } from "./library-health";

const PREVIEW_LIFETIME_MS = 15 * 60_000;
const APPLY_LIMIT = 100;
export type MigrationCandidate = { assetId: number; itemId: number; title: string; oldPath: string; newPath: string; sha256: string; size: number; sourceUnavailable: boolean };
type PreviewGrant = { id: string; sourceRootId: number; sourceDirectory: string; directory: string; expires: number; candidates: MigrationCandidate[] };
const grants = new Map<string, PreviewGrant>();

function relativeInside(root: string, candidate: string) {
  const rel = relative(root, candidate);
  return rel && rel !== "." && rel !== ".." && !rel.startsWith(".." + sep) && !isAbsolute(rel) ? rel : null;
}

export async function previewLibraryMigration(repo: Repo, sourceRootId: number, directory: string, signal?: AbortSignal) {
  const sourceRoot = (repo.listRoots({ includeDisabled: true }) as { id: number; path: string }[]).find(row => row.id === sourceRootId);
  if (!sourceRoot) throw new AppError("INVALID_INPUT", "Choose a registered source root", 400);
  const sourceDirectory = resolve(sourceRoot.path);
  const report = await previewLibraryRecovery(repo, directory, signal, { includeAvailableSources: true }), destination = resolve(report.directory);
  if (normalizePath(sourceDirectory) === normalizePath(destination) || relativeInside(sourceDirectory, destination) || relativeInside(destination, sourceDirectory))
    throw new AppError("INVALID_INPUT", "Source and destination roots must be separate directories", 400);
  const targetsByHash = new Map<string, typeof report.groups[number]["targets"]>();
  for (const group of report.groups) targetsByHash.set(group.sha256, group.targets);
  const candidates: MigrationCandidate[] = [];
  let ambiguous = 0;
  for (const group of report.groups) {
    for (const source of group.sources) {
      const rel = relativeInside(sourceDirectory, resolve(source.path));
      if (!rel) continue;
      const expectedTarget = resolve(destination, rel);
      const matches = (targetsByHash.get(group.sha256) ?? []).filter(target => normalizePath(target.path) === normalizePath(expectedTarget));
      if (matches.length !== 1 || matches[0].registered) { ambiguous++; continue; }
      candidates.push({ assetId: source.assetId, itemId: source.itemId, title: source.title, oldPath: source.path,
        newPath: matches[0].path, sha256: group.sha256, size: Number(repo.getAsset(source.assetId)?.size ?? 0), sourceUnavailable: source.unavailable });
    }
  }
  candidates.sort((a, b) => a.title.localeCompare(b.title) || a.assetId - b.assetId);
  for (const [id, grant] of grants) if (grant.expires <= Date.now()) grants.delete(id);
  while (grants.size >= 25) grants.delete(grants.keys().next().value!);
  const previewId = randomUUID();
  const limited = candidates.slice(0, APPLY_LIMIT);
  grants.set(previewId, { id: previewId, sourceRootId, sourceDirectory: sourceRoot.path, directory: report.directory, expires: Date.now() + PREVIEW_LIFETIME_MS, candidates: limited });
  return { previewId, sourceRootId, sourceDirectory: sourceRoot.path, directory: report.directory, visited: report.visited, hashed: report.hashed, skipped: report.skipped,
    truncated: report.truncated || candidates.length > APPLY_LIMIT, candidates: limited, available: candidates.length,
    ambiguous, applyLimit: APPLY_LIMIT, note: "Only unique hash matches for unavailable source files are suggested; no files are moved." };
}

export async function applyLibraryMigration(repo: Repo, previewId: string, selectedAssetIds: number[], signal?: AbortSignal) {
  const grant = grants.get(previewId);
  if (!grant || grant.expires <= Date.now()) { grants.delete(previewId); throw new AppError("CONFLICT", "Migration preview expired; run preview again", 409); }
  if (!selectedAssetIds.length || selectedAssetIds.length > APPLY_LIMIT || new Set(selectedAssetIds).size !== selectedAssetIds.length)
    throw new AppError("INVALID_INPUT", `Select between 1 and ${APPLY_LIMIT} unique files`, 400);
  const byId = new Map(grant.candidates.map(row => [row.assetId, row]));
  const candidates = selectedAssetIds.map(id => {
    const candidate = byId.get(id);
    if (!candidate) throw new AppError("INVALID_INPUT", "A selected file is not part of this migration preview", 400);
    return candidate;
  });
  const pathNorm = normalizePath(grant.directory), priorRoot = repo.getRootByPathNorm(pathNorm);
  const root = repo.ensureRoot(grant.directory, "index_in_place", { enable: true });
  const selections: LibraryRecoverySelection[] = candidates.map(row => ({ assetId: row.assetId, expectedItemId: row.itemId,
    expectedPath: row.oldPath, sha256: row.sha256, acceptUnavailableSource: row.sourceUnavailable, target: { path: row.newPath } }));
  const results = await recoverLibraryFiles(repo, grant.directory, selections, signal, { allowAvailableSource: true });
  const applied = results.filter(x => x.ok).length;
  if (applied === 0) {
    if (priorRoot && priorRoot.enabled !== 1) repo.connection.prepare("UPDATE library_roots SET enabled=0 WHERE id=?").run(root.id);
    else if (!priorRoot) {
      try { repo.connection.prepare("DELETE FROM library_roots WHERE id=? AND NOT EXISTS (SELECT 1 FROM assets WHERE root_id=?)").run(root.id, root.id); }
      catch { /* retain the root if another record acquired it during recovery */ }
    }
  }
  grants.delete(previewId);
  return { results, applied, failed: results.filter(x => !x.ok).length,
    directory: grant.directory, remainingCandidates: grant.candidates.length - selectedAssetIds.length };
}
