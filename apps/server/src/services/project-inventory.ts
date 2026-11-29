import { AppError, type ProjectInventoryFile, type ProjectInventoryFiles, type ProjectInventoryItem, type ProjectInventoryProject } from "../../../../packages/core/src/contracts";
import { basename, normalizePath } from "../../../../packages/core/src/pathnorm";
import { isProjectAssetPath } from "../../../../packages/core/src/unitymeta";
import type { Repo } from "../db/repo";
import { toHostPath } from "./unity";

const PAGE_SIZE = 40;
const runProject = "COALESCE(NULLIF(r.project_path, ''), p.project_path)";
const acceptedRunItems = "ri.status IN ('verified', 'partial_success')";
const guidPattern = /^[a-f0-9]{32}$/i;
interface RegisteredProject { id: number; name: string; path: string }

export function inventoryProjectPath(path: string): string {
  return process.platform === "win32" ? path.replace(/^\/mnt\/([a-z])(?:\/|$)/i, "$1:/") : path;
}

function projectKey(path: string) {
  return normalizePath(toHostPath(inventoryProjectPath(path)));
}

function historicalPaths(repo: Repo): string[] {
  const rows = repo.connection.prepare(
    "SELECT DISTINCT " + runProject + " AS path FROM import_runs r JOIN import_plans p ON p.id=r.plan_id " +
    "WHERE EXISTS (SELECT 1 FROM import_run_items ri WHERE ri.run_id=r.id AND " + acceptedRunItems + ")",
  ).all() as { path: string }[];
  return rows.map((row) => row.path).filter(Boolean);
}

export function listInventoryProjects(repo: Repo): ProjectInventoryProject[] {
  const projects = new Map<string, ProjectInventoryProject>();
  for (const { path, name } of repo.listProjects() as RegisteredProject[]) {
    if (path) projects.set(projectKey(path), { path: inventoryProjectPath(path), name });
  }
  for (const path of historicalPaths(repo)) {
    const key = projectKey(path);
    if (!projects.has(key)) projects.set(key, { path: inventoryProjectPath(path), name: basename(path) || path });
  }
  return [...projects.values()].sort((a, b) => a.name.localeCompare(b.name) || a.path.localeCompare(b.path));
}

function scopeFor(repo: Repo, path: string) {
  const key = projectKey(path);
  const registered = (repo.listProjects() as RegisteredProject[]).find((project) => projectKey(project.path) === key);
  const paths = historicalPaths(repo).filter((candidate) => projectKey(candidate) === key);
  return { projectId: registered?.id ?? 0, paths: JSON.stringify(paths) };
}

export function listInventoryItems(repo: Repo, path: string): ProjectInventoryItem[] {
  return inventoryItems(repo, scopeFor(repo, path));
}

type InventoryScope = ReturnType<typeof scopeFor>;

function inventoryItems(repo: Repo, scope: InventoryScope): ProjectInventoryItem[] {
  return repo.connection.prepare(
    "WITH evidence(item_id, kind, at) AS (" +
    " SELECT p.item_id, ri.status, COALESCE(ri.finished_at, r.finished_at, r.started_at)" +
    " FROM import_run_items ri JOIN import_runs r ON r.id=ri.run_id JOIN import_plans p ON p.id=r.plan_id" +
    " WHERE " + acceptedRunItems + " AND " + runProject + " IN (SELECT value FROM json_each(@paths))" +
    " UNION ALL SELECT item_id, 'scanned', MAX(scanned_at) FROM project_refs WHERE project_id=@projectId GROUP BY item_id" +
    " UNION ALL SELECT item_id, 'manual', MAX(imported_at) FROM project_imports WHERE project_id=@projectId GROUP BY item_id" +
    ") SELECT i.id AS itemId, i.title," +
    " MAX(CASE WHEN e.kind='verified' THEN e.at END) AS verifiedAt," +
    " MAX(CASE WHEN e.kind='partial_success' THEN e.at END) AS partialAt," +
    " MAX(CASE WHEN e.kind='scanned' THEN e.at END) AS scannedAt," +
    " MAX(CASE WHEN e.kind='manual' THEN e.at END) AS recordedAt" +
    " FROM evidence e JOIN items i ON i.id=e.item_id WHERE i.status<>'trashed'" +
    " GROUP BY i.id ORDER BY MAX(e.at) DESC, i.id DESC",
  ).all(scope) as ProjectInventoryItem[];
}

export interface InventoryRunEvidence {
  itemId: number;
  planId: number;
  unitId: number;
  assetId: number;
  sourcePath: string | null;
  detail: string | null;
  recordedAt: string;
}

function inventoryRuns(repo: Repo, scope: InventoryScope, itemId: number | null) {
  return repo.connection.prepare(
    "SELECT p.item_id AS itemId, p.id AS planId, pi.unit_id AS unitId, pi.asset_id AS assetId, pi.path AS sourcePath," +
    " ri.detail_json AS detail, COALESCE(ri.finished_at, r.finished_at, r.started_at, '') AS recordedAt" +
    " FROM import_run_items ri JOIN import_runs r ON r.id=ri.run_id" +
    " JOIN import_plans p ON p.id=r.plan_id JOIN items i ON i.id=p.item_id" +
    " JOIN import_plan_items pi ON pi.id=ri.plan_item_id" +
    " WHERE " + (itemId === null ? "" : "p.item_id=@itemId AND ") + "i.status<>'trashed' AND " + acceptedRunItems +
    " AND " + runProject + " IN (SELECT value FROM json_each(@paths)) ORDER BY r.id DESC, ri.id DESC",
  ).iterate(itemId === null ? scope : { ...scope, itemId }) as Iterable<InventoryRunEvidence>;
}

function normalizeLocation(entry: unknown): ProjectInventoryFile | null {
  if (!entry || typeof entry !== "object") return null;
  const { guid, path } = entry as { guid?: unknown; path?: unknown };
  if (typeof guid !== "string" || !guidPattern.test(guid) || typeof path !== "string") return null;
  const normalized = path.replace(/\\/g, "/").replace(/^\.\//, "");
  const segments = normalized.split("/");
  if (!isProjectAssetPath(normalized) || segments.some((part) => !part || part === "." || part === "..")) return null;
  return { guid: guid.toLowerCase(), path: "Assets/" + segments.slice(1).join("/") };
}

export function recordedInventoryLocations(row: InventoryRunEvidence): ProjectInventoryFile[] {
  try {
    const locations: unknown = JSON.parse(row.detail ?? "null")?.locations;
    if (Array.isArray(locations)) return locations.map(normalizeLocation).filter((entry) => entry !== null);
  } catch { /* Older runs can lack a structured location record. */ }
  return [];
}

function inventoryFileMap(repo: Repo, scope: InventoryScope, runs: Iterable<InventoryRunEvidence>, itemId: number | null) {
  const items = new Map<number, Map<string, { file: ProjectInventoryFile; recordedAt: string }>>();
  function add(id: number, file: ProjectInventoryFile, recordedAt: string) {
    const files = items.get(id) ?? new Map<string, { file: ProjectInventoryFile; recordedAt: string }>();
    if (!items.has(id)) items.set(id, files);
    const previous = files.get(file.guid);
    if (!previous || previous.recordedAt < recordedAt) files.set(file.guid, { file, recordedAt });
  }
  for (const row of runs) for (const file of recordedInventoryLocations(row)) add(row.itemId, file, row.recordedAt);
  const refs = repo.connection.prepare(
    "SELECT r.item_id, r.guid, r.file_path AS path, r.scanned_at FROM project_refs r JOIN items i ON i.id=r.item_id" +
    " WHERE r.project_id=@projectId AND " + (itemId === null ? "" : "r.item_id=@itemId AND ") + "i.status<>'trashed'",
  ).iterate(itemId === null ? scope : { ...scope, itemId }) as Iterable<{ item_id: number; guid: string; path: string | null; scanned_at: string }>;
  for (const entry of refs) {
    const file = normalizeLocation(entry);
    if (file) add(entry.item_id, file, entry.scanned_at);
  }
  return new Map([...items].map(([id, files]) => [id, [...files.values()].map(({ file }) => file)
    .sort((a, b) => a.path.localeCompare(b.path) || a.guid.localeCompare(b.guid))]));
}

export function listInventoryEvidence(repo: Repo, path: string) {
  const scope = scopeFor(repo, path);
  const items = inventoryItems(repo, scope);
  const runs = [...inventoryRuns(repo, scope, null)];
  return { items, runs, files: inventoryFileMap(repo, scope, runs, null) };
}

function inventoryFiles(repo: Repo, path: string, itemId: number): ProjectInventoryFile[] {
  const scope = scopeFor(repo, path);
  return inventoryFileMap(repo, scope, inventoryRuns(repo, scope, itemId), itemId).get(itemId) ?? [];
}

/** All recorded GUID paths for a project item. Used by bounded bulk recheck and export routes. */
export function listAllInventoryFiles(repo: Repo, path: string, itemId: number): ProjectInventoryFile[] {
  return inventoryFiles(repo, path, itemId);
}

export function listInventoryFiles(repo: Repo, path: string, itemId: number, offset: number): ProjectInventoryFiles {
  const files = inventoryFiles(repo, path, itemId);
  const pageOffset = Math.min(offset, Math.floor(Math.max(0, files.length - 1) / PAGE_SIZE) * PAGE_SIZE);
  return {
    files: files.slice(pageOffset, pageOffset + PAGE_SIZE), total: files.length, offset: pageOffset,
    previousOffset: pageOffset > 0 ? Math.max(0, pageOffset - PAGE_SIZE) : null,
    nextOffset: pageOffset + PAGE_SIZE < files.length ? pageOffset + PAGE_SIZE : null,
  };
}

export function requireInventoryFile(repo: Repo, path: string, itemId: number, guid: string): void {
  if (!guidPattern.test(guid)) throw new AppError("INVALID_INPUT", "素材 GUID 无效", 400);
  if (!inventoryFiles(repo, path, itemId).some((file) => file.guid === guid.toLowerCase())) {
    throw new AppError("NOT_FOUND", "所选素材没有在这个工程登记此 GUID", 404);
  }
}
