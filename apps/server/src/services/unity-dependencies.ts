import { AppError } from "../../../../packages/core/src/contracts";
import { unityProjectGuard, type UnityMcp } from "./unity";
import type { Repo } from "../db/repo";

export const MAX_UNITY_DEPENDENCIES = 300;

export type UnityDependencyKind = "scene" | "prefab" | "material" | "texture" | "shader" | "model" | "script" | "other";
export interface UnityDependencyNode { path: string; kind: UnityDependencyKind; direct: boolean }
export interface UnityDependencyGraph { projectPath: string; assetPath: string; nodes: UnityDependencyNode[]; truncated: boolean; complete: boolean; evidence: "live-unity-assetdatabase" }
export interface UnityReverseDependencyGraph { projectPath: string; assetPath: string; nodes: UnityDependencyNode[]; examinedAssets: number; candidateAssets: number; truncated: boolean; complete: boolean; evidence: "live-unity-assetdatabase" }
export const MAX_UNITY_REVERSE_CANDIDATES = 5000;

export interface ItemDependencyReport {
  itemId: number;
  evidenceCoverage: { projectRefs: "positive-only; completeness unknown"; projectImports: "recorded-only"; loadouts: "database-records" };
  avatarAssociations: Array<{ avatarId: number; avatarName: string; evidence: "catalog-association" }>;
  projectRefs: Array<{ projectId: number; projectName: string; projectPath: string; filePath: string; guid: string; scannedAt: string; evidence: "verified-guid-match" }>;
  projectImports: Array<{ projectId: number; projectName: string; projectPath: string; assetId: number | null; importedAt: string; evidence: "recorded-import" }>;
  loadouts: Array<{ avatarId: number; avatarName: string; loadoutId: number; loadoutName: string; state: "planned" | "imported" | "verified"; evidence: "saved-loadout" }>;
  safeCleanup: { conclusion: "unknown"; reason: string };
}

/** Positive database evidence for an item. Missing rows cannot establish non-use. */
export function itemDependencyReport(repo: Repo, itemId: number): ItemDependencyReport {
  const db = repo.connection;
  if (!db.prepare("SELECT 1 FROM items WHERE id=?").get(itemId)) throw new AppError("NOT_FOUND", "Item not found.", 404);
  const projectRefs = db.prepare(`SELECT r.project_id AS projectId,p.name AS projectName,p.path AS projectPath,r.file_path AS filePath,r.guid,r.scanned_at AS scannedAt
    FROM project_refs r JOIN projects p ON p.id=r.project_id WHERE r.item_id=? AND r.file_path IS NOT NULL ORDER BY p.name,r.file_path`).all(itemId) as any[];
  const projectImports = db.prepare(`SELECT pi.project_id AS projectId,p.name AS projectName,p.path AS projectPath,pi.asset_id AS assetId,pi.imported_at AS importedAt
    FROM project_imports pi JOIN projects p ON p.id=pi.project_id WHERE pi.item_id=? ORDER BY p.name,pi.imported_at DESC`).all(itemId) as any[];
  const loadouts = db.prepare(`SELECT a.id AS avatarId,a.name AS avatarName,l.id AS loadoutId,l.name AS loadoutName,li.state
    FROM loadout_items li JOIN loadouts l ON l.id=li.loadout_id JOIN avatars a ON a.id=l.avatar_id
    WHERE li.item_id=? AND li.deleted_at IS NULL ORDER BY a.name,l.sort,l.name`).all(itemId) as any[];
  const avatarAssociations = db.prepare(`SELECT a.id AS avatarId,a.name AS avatarName FROM item_avatars ia JOIN avatars a ON a.id=ia.avatar_id WHERE ia.item_id=? ORDER BY a.name`).all(itemId) as any[];
  return {
    itemId,
    evidenceCoverage: { projectRefs: "positive-only; completeness unknown", projectImports: "recorded-only", loadouts: "database-records" },
    avatarAssociations: avatarAssociations.map((r) => ({ avatarId: Number(r.avatarId), avatarName: String(r.avatarName), evidence: "catalog-association" as const })),
    projectRefs: projectRefs.map((r) => ({ ...r, projectId: Number(r.projectId), projectName: String(r.projectName), projectPath: String(r.projectPath), filePath: String(r.filePath), guid: String(r.guid), scannedAt: String(r.scannedAt), evidence: "verified-guid-match" as const })),
    projectImports: projectImports.map((r) => ({ ...r, projectId: Number(r.projectId), projectName: String(r.projectName), projectPath: String(r.projectPath), assetId: r.assetId == null ? null : Number(r.assetId), importedAt: String(r.importedAt), evidence: "recorded-import" as const })),
    loadouts: loadouts.map((r) => ({ ...r, avatarId: Number(r.avatarId), avatarName: String(r.avatarName), loadoutId: Number(r.loadoutId), loadoutName: String(r.loadoutName), state: r.state as "planned" | "imported" | "verified", evidence: "saved-loadout" as const })),
    safeCleanup: { conclusion: "unknown", reason: "Project reference scan completeness is not persisted; empty evidence is not proof that this item is unused." },
  };
}

function isDependencyPath(path: string): boolean {
  return path.length <= 512 && /^(Assets|Packages)\//.test(path) && !/[\x00-\x1f]/.test(path)
    && !path.split("/").some((part) => !part || part === "." || part === "..");
}

export function normalizeUnityAssetPath(raw: unknown): string {
  if (typeof raw !== "string") throw new AppError("INVALID_INPUT", "请选择 Unity 素材路径", 400);
  const path = raw.trim().replace(/\\/g, "/");
  if (!isDependencyPath(path)) throw new AppError("INVALID_INPUT", "素材路径必须在 Assets 或 Packages 中", 400);
  return path;
}

export function dependencyKind(path: string): UnityDependencyKind {
  const ext = path.slice(path.lastIndexOf(".")).toLowerCase();
  if (ext === ".unity") return "scene";
  if (ext === ".prefab") return "prefab";
  if (ext === ".mat") return "material";
  if ([".png", ".jpg", ".jpeg", ".tga", ".psd", ".tif", ".tiff", ".exr", ".hdr", ".cubemap"].includes(ext)) return "texture";
  if ([".shader", ".shadergraph", ".shadersubgraph"].includes(ext)) return "shader";
  if ([".fbx", ".obj", ".blend", ".dae", ".3ds"].includes(ext)) return "model";
  if (ext === ".cs") return "script";
  return "other";
}

export function parseUnityDependencyOutput(raw: string, projectPath: string, assetPath: string): UnityDependencyGraph {
  const paths = new Map<string, boolean>();
  const rows = raw.split(/\r?\n/);
  let malformed = false;
  for (const row of rows) {
    if (!row || row === "AV_DEPENDENCIES" || row === "TRUNCATED") continue;
    if (!/^[DT]\|/.test(row)) { malformed = true; continue; }
    let path: string;
    try { path = decodeURIComponent(row.slice(2)); } catch { malformed = true; continue; }
    if (!isDependencyPath(path)) { malformed = true; continue; }
    if (path === assetPath) continue;
    paths.set(path, row[0] === "D" || paths.get(path) === true);
  }
  const truncated = paths.size > MAX_UNITY_DEPENDENCIES || rows.includes("TRUNCATED");
  const sorted = [...paths].sort(([a, directA], [b, directB]) => Number(directB) - Number(directA) || a.localeCompare(b));
  return {
    projectPath, assetPath,
    nodes: sorted.slice(0, MAX_UNITY_DEPENDENCIES).map(([path, direct]) => ({ path, kind: dependencyKind(path), direct })),
    truncated, complete: !truncated && !malformed, evidence: "live-unity-assetdatabase",
  };
}

export async function readUnityDependencyGraph(unity: UnityMcp, projectPath: string, rawAssetPath: unknown): Promise<UnityDependencyGraph> {
  const assetPath = normalizeUnityAssetPath(rawAssetPath);
  const encoded = Buffer.from(assetPath, "utf8").toString("base64");
  const code = [
    ...unityProjectGuard(projectPath),
    'var assetPath = System.Text.Encoding.UTF8.GetString(System.Convert.FromBase64String("' + encoded + '"));',
    'if (System.String.IsNullOrEmpty(AssetDatabase.AssetPathToGUID(assetPath, AssetPathToGUIDOptions.OnlyExistingAssets))) return "ASSET_NOT_FOUND";',
    "var directDeps = new System.Collections.Generic.HashSet<string>(AssetDatabase.GetDependencies(assetPath, false));",
    'var rows = new System.Collections.Generic.List<string> { "AV_DEPENDENCIES" };',
    "var deps = AssetDatabase.GetDependencies(assetPath, true);",
    "foreach (var group in new bool[] { true, false }) {",
    "  foreach (var p in deps) {",
    '    if (p == assetPath || !(p.StartsWith("Assets/", System.StringComparison.Ordinal) || p.StartsWith("Packages/", System.StringComparison.Ordinal)) || directDeps.Contains(p) != group) continue;',
    '    if (rows.Count > ' + MAX_UNITY_DEPENDENCIES + ') { rows.Add("TRUNCATED"); return string.Join("\\n", rows.ToArray()); }',
    '    rows.Add((group ? "D|" : "T|") + System.Uri.EscapeDataString(p));',
    "  }",
    "}",
    'return string.Join("\\n", rows.ToArray());',
  ].join("\n");
  let raw: string;
  try { raw = (await unity.csharp(code)).trim(); }
  catch { throw new AppError("UPSTREAM_ERROR", "无法读取 Unity 依赖，请确认编辑器已连接", 502); }
  if (raw === "PROJECT_MISMATCH") throw new AppError("CONFLICT", "当前打开的 Unity 工程与所选工程不一致", 409);
  if (raw === "ASSET_NOT_FOUND") throw new AppError("NOT_FOUND", "Unity 工程中找不到该素材", 404);
  if (!/^AV_DEPENDENCIES(?:\r?\n|$)/.test(raw)) throw new AppError("UPSTREAM_ERROR", "Unity 返回的依赖清单不完整", 502);
  return parseUnityDependencyOutput(raw, projectPath, assetPath);
}

/** Finds direct assets that reference the selected asset. A capped scan is always explicitly partial. */
export async function readUnityDirectDependents(unity: UnityMcp, projectPath: string, rawAssetPath: unknown): Promise<UnityReverseDependencyGraph> {
  const assetPath = normalizeUnityAssetPath(rawAssetPath);
  const encoded = Buffer.from(assetPath, "utf8").toString("base64");
  const code = [
    ...unityProjectGuard(projectPath),
    'var target = System.Text.Encoding.UTF8.GetString(System.Convert.FromBase64String("' + encoded + '"));',
    'if (System.String.IsNullOrEmpty(AssetDatabase.AssetPathToGUID(target, AssetPathToGUIDOptions.OnlyExistingAssets))) return "ASSET_NOT_FOUND";',
    'var candidates = new System.Collections.Generic.List<string>();',
    'foreach (var p in AssetDatabase.GetAllAssetPaths()) if ((p.StartsWith("Assets/", System.StringComparison.Ordinal) || p.StartsWith("Packages/", System.StringComparison.Ordinal)) && !AssetDatabase.IsValidFolder(p) && System.String.Equals(System.IO.Path.GetExtension(p), ".mat", System.StringComparison.OrdinalIgnoreCase)) candidates.Add(p);',
    'candidates.Sort(System.StringComparer.Ordinal);',
    'var rows = new System.Collections.Generic.List<string> { "AV_REVERSE_DEPENDENCIES" };',
    'var examined = 0; var found = 0; var limit = ' + MAX_UNITY_REVERSE_CANDIDATES + ';',
    'foreach (var candidate in candidates) { if (examined >= limit) break; examined++; if (candidate == target) continue;',
    '  var deps = AssetDatabase.GetDependencies(candidate, false); if (System.Array.IndexOf(deps, target) < 0) continue;',
    '  found++; if (found <= ' + MAX_UNITY_DEPENDENCIES + ') rows.Add("R|" + System.Uri.EscapeDataString(candidate));',
    '}',
    'rows.Insert(1, "COVERAGE|" + examined + "|" + candidates.Count + "|" + found);',
    'if (examined < candidates.Count || found > ' + MAX_UNITY_DEPENDENCIES + ') rows.Add("TRUNCATED");',
    'return string.Join("\\n", rows.ToArray());',
  ].join("\n");
  let raw: string;
  try { raw = (await unity.csharp(code)).trim(); }
  catch { throw new AppError("UPSTREAM_ERROR", "Unity direct reference scan failed; usage is unknown.", 502); }
  if (raw === "PROJECT_MISMATCH") throw new AppError("CONFLICT", "The open Unity project does not match the selected project.", 409);
  if (raw === "ASSET_NOT_FOUND") throw new AppError("NOT_FOUND", "The selected asset was not found in Unity.", 404);
  const rows = raw.split(/\r?\n/);
  if (rows[0] !== "AV_REVERSE_DEPENDENCIES") throw new AppError("UPSTREAM_ERROR", "Unity returned an invalid direct reference report.", 502);
  const coverage = /^COVERAGE\|(\d+)\|(\d+)\|(\d+)$/.exec(rows[1] ?? "");
  if (!coverage) throw new AppError("UPSTREAM_ERROR", "Unity omitted reference scan coverage.", 502);
  const examinedAssets = Number(coverage[1]);
  const candidateAssets = Number(coverage[2]);
  const declaredFound = Number(coverage[3]);
  const paths = new Set<string>();
  let malformed = false;
  for (const row of rows.slice(2)) {
    if (!row || row === "TRUNCATED") continue;
    if (!row.startsWith("R|")) { malformed = true; continue; }
    try { const p = decodeURIComponent(row.slice(2)); if (isDependencyPath(p)) paths.add(p); else malformed = true; }
    catch { malformed = true; }
  }
  const truncated = rows.includes("TRUNCATED") || examinedAssets < candidateAssets || declaredFound > MAX_UNITY_DEPENDENCIES;
  const nodes = [...paths].sort().slice(0, MAX_UNITY_DEPENDENCIES).map((path) => ({ path, kind: dependencyKind(path), direct: true }));
  return { projectPath, assetPath, nodes, examinedAssets, candidateAssets, truncated, complete: !truncated && !malformed && nodes.length === declaredFound, evidence: "live-unity-assetdatabase" };
}
