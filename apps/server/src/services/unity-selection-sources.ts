import { mkdtemp, rm, stat } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { AppError, type UnitySelectionSource, type UnitySelectionSourcesResult } from "../../../../packages/core/src/contracts";
import { normalizePath } from "../../../../packages/core/src/pathnorm";
import { parseBoothUrl } from "../../../../packages/core/src/source/booth";
import { isProjectAssetPath } from "../../../../packages/core/src/unitymeta";
import { listUnityPackage } from "../../../../packages/core/src/unitypackage";
import type { Repo } from "../db/repo";
import { listAllInventoryFiles } from "./project-inventory";
import { stageUnitPackage } from "./structure";
import { baseName, UnityMcp, unityMcpBoundary, unityProjectGuard } from "./unity";

const SELECTION_CODE = [
  "var selected = UnityEditor.Selection.activeObject;",
  'if (selected == null) return "AV_SELECTION_EMPTY";',
  'if (!UnityEditor.EditorUtility.IsPersistent(selected)) return "AV_SELECTION_UNSUPPORTED";',
  "var path = UnityEditor.AssetDatabase.GetAssetPath(selected);",
  'if (string.IsNullOrEmpty(path) || UnityEditor.AssetDatabase.IsValidFolder(path)) return "AV_SELECTION_UNSUPPORTED";',
  "var guid = UnityEditor.AssetDatabase.AssetPathToGUID(path);",
  'if (string.IsNullOrEmpty(guid)) return "AV_SELECTION_UNSUPPORTED";',
  "var dataPath = UnityEngine.Application.dataPath.Replace((char)92, '/');",
  "var root = dataPath.Substring(0, dataPath.LastIndexOf('/'));",
  'return "AV_SELECTION|" + guid + "|" + System.Convert.ToBase64String(System.Text.Encoding.UTF8.GetBytes(path))',
  '    + "|" + System.Convert.ToBase64String(System.Text.Encoding.UTF8.GetBytes(root));',
].join("\n");

type EditorSelection = { guid: string; assetPath: string; projectPath: string };

function decodePath(encoded: string): string | null {
  if (encoded.length > 22000) return null;
  const bytes = Buffer.from(encoded, "base64");
  const path = bytes.toString("utf8");
  return bytes.toString("base64") === encoded && path.length > 0 && path.length <= 4096 && !/[\x00-\x1f]/.test(path) ? path : null;
}

async function readSelection(repo: Repo): Promise<EditorSelection | "empty" | "unsupported"> {
  const unity = new UnityMcp(unityMcpBoundary(repo).urls, 3500);
  try { await unity.connect(); }
  catch { throw new AppError("UPSTREAM_ERROR", "连不上 Unity。请打开编辑器并确认 Unity MCP 已连接。", 503); }

  let raw: string;
  try { raw = (await unity.csharp(SELECTION_CODE)).trim(); }
  catch { throw new AppError("UPSTREAM_ERROR", "读取 Unity 选中项失败。请确认 MCP 已连接到当前编辑器，稍后重试。", 502); }
  if (raw === "AV_SELECTION_EMPTY") return "empty";
  if (raw === "AV_SELECTION_UNSUPPORTED") return "unsupported";

  const fields = raw.split("|");
  if (fields.length === 4 && fields[0] === "AV_SELECTION" && /^[a-f\d]{32}$/i.test(fields[1]!)) {
    const assetPath = decodePath(fields[2]!)?.replace(/\\/g, "/");
    const projectPath = decodePath(fields[3]!);
    if (assetPath && projectPath) {
      if (!isProjectAssetPath(assetPath) || assetPath.split("/").some(part => part === "." || part === "..")) return "unsupported";
      return { guid: fields[1]!.toLowerCase(), assetPath, projectPath };
    }
  }
  throw new AppError("UPSTREAM_ERROR", "Unity 返回的选中项格式无法识别，请重新选择 Project 窗口里的文件。", 502);
}

const MAX_RESULTS = 60;
const MAX_HISTORY_PACKAGES = 8;
const MAX_ENTRY_BYTES = 64 * 1024 * 1024;
const MAX_PACKAGE_READ_BYTES = 256 * 1024 * 1024;
const HISTORY_TIMEOUT_MS = 6000;

const SOURCE_COLUMNS = `i.id AS itemId, a.id AS assetId, i.title, i.source_site AS sourceSite,
  i.source_url AS sourceUrl, i.source_item_id AS sourceItemId, a.path AS packagePath, a.status`;
const ACTIVE_SOURCE = `a.status IN ('present','missing') AND i.status <> 'trashed'`;
const CURRENT_INDEX = `(a.content_version IS NULL OR a.content_version = a.size || ':' || COALESCE(a.mtime, ''))`;

type SourceRow = Pick<UnitySelectionSource, "itemId" | "assetId" | "title" | "packagePath" | "status"> & {
  sourceSite: string;
  sourceUrl: string | null;
  sourceItemId: string | null;
};
type HistoryRow = SourceRow & { entry: string; packageBytes: number };

function sourceMatch(
  row: SourceRow, evidence: UnitySelectionSource["evidence"], entry: string | null, assetPath: string | null,
): UnitySelectionSource {
  const booth = row.sourceSite === "booth"
    ? parseBoothUrl(row.sourceUrl ?? "") ?? parseBoothUrl(row.sourceItemId ?? "")
    : null;
  return {
    itemId: row.itemId, assetId: row.assetId, title: row.title, boothUrl: booth?.canonicalUrl ?? null,
    packagePath: row.packagePath, packageEntry: entry, packageAssetPath: assetPath, status: row.status, evidence,
  };
}

async function inspectImportHistory(
  repo: Repo, projectKey: string, guid: string, add: (match: UnitySelectionSource) => void, signal?: AbortSignal,
): Promise<boolean> {
  // Walk exact package entries that reached Unity in this editor's project.
  // Their origin may be inside a ZIP/RAR/7z, which does not have a direct Unity GUID index.
  const history = repo.connection.prepare(`
    SELECT ${SOURCE_COLUMNS}, u.rel_path AS entry, u.size AS packageBytes
    FROM import_runs r
    JOIN import_plans p ON p.id=r.plan_id
    JOIN import_run_items ri ON ri.run_id=r.id
    JOIN import_plan_items pi ON pi.id=ri.plan_item_id AND pi.plan_id=r.plan_id
    JOIN assets a ON a.id=pi.asset_id
    JOIN items i ON i.id=a.item_id
    JOIN asset_units u ON u.id=pi.unit_id AND u.asset_id=a.id
    WHERE REPLACE(RTRIM(COALESCE(NULLIF(r.project_path,''), p.project_path), '/' || CHAR(92)), CHAR(92), '/') = ? COLLATE NOCASE
      AND ri.status IN ('verified','partial_success','verifying','import_command_completed')
      AND a.status='present' AND i.status <> 'trashed' AND u.kind='unitypackage'
      AND (a.container IN ('zip','rar','7z') OR (a.container='unitypackage'
        AND (NOT ${CURRENT_INDEX} OR NOT EXISTS (SELECT 1 FROM unitypackage_assets ua WHERE ua.asset_id=a.id))))
    GROUP BY a.id, u.rel_path ORDER BY MAX(ri.id) DESC LIMIT ?
  `).all(projectKey, MAX_HISTORY_PACKAGES + 1) as HistoryRow[];
  if (!history.length) return false;

  const deadline = AbortSignal.timeout(HISTORY_TIMEOUT_MS);
  const readSignal = signal ? AbortSignal.any([signal, deadline]) : deadline;
  const dir = await mkdtemp(join(tmpdir(), "av-unity-source-")).catch(() => null);
  if (!dir) return true;
  let limited = history.length > MAX_HISTORY_PACKAGES;
  try {
    for (const row of history.slice(0, MAX_HISTORY_PACKAGES)) {
      if (readSignal.aborted) return true;
      const asset = repo.getActiveAsset(row.assetId);
      if (!asset || asset.status !== "present" || asset.path !== row.packagePath || asset.item_id !== row.itemId) {
        limited = true;
        continue;
      }
      const direct = asset.container === "unitypackage";
      if (!direct && row.packageBytes > MAX_ENTRY_BYTES) {
        limited = true;
        continue;
      }
      try {
        const before = await stat(asset.path);
        if (!before.isFile() || (asset.container === "rar" && before.size > MAX_ENTRY_BYTES)) { limited = true; continue; }
        const staged = await stageUnitPackage(asset, row.entry, dir, String(asset.id), {
          maxEntryBytes: MAX_ENTRY_BYTES, signal: readSignal,
        });
        const listing = await listUnityPackage(staged, {
          maxAssets: 20000, maxTotalBytes: MAX_PACKAGE_READ_BYTES, signal: readSignal,
        });
        const after = await stat(asset.path);
        if (before.size !== after.size || before.mtimeMs !== after.mtimeMs || before.ctimeMs !== after.ctimeMs ||
            before.ino !== after.ino || before.dev !== after.dev) {
          limited = true;
          continue;
        }
        if (listing.truncated || listing.limited) limited = true;
        const hit = listing.assets.find(entry => entry.guid.toLowerCase() === guid);
        if (hit) {
          const current = repo.getActiveAsset(row.assetId);
          if (current?.status === "present" && current.path === row.packagePath && current.item_id === row.itemId) {
            add(sourceMatch(row, "imported_package", direct ? null : row.entry, hit.assetPath));
          } else limited = true;
        }
      } catch { limited = true; }
    }
    return limited;
  } finally {
    await rm(dir, { recursive: true, force: true }).catch(() => {});
  }
}

export async function findUnitySelectionSources(repo: Repo, signal?: AbortSignal): Promise<UnitySelectionSourcesResult> {
  const selected = await readSelection(repo);
  if (typeof selected === "string") return { state: selected, selection: null, matches: [], limited: false };
  const { guid, assetPath, projectPath } = selected;
  const projectKey = normalizePath(projectPath);
  const db = repo.connection;
  const indexed = db.prepare(`
    SELECT ${SOURCE_COLUMNS}, u.asset_path AS indexedPath
    FROM unitypackage_assets u JOIN assets a ON a.id=u.asset_id JOIN items i ON i.id=a.item_id
    WHERE u.guid=? COLLATE NOCASE AND a.container='unitypackage' AND ${ACTIVE_SOURCE} AND ${CURRENT_INDEX}
    ORDER BY (a.status='present') DESC, i.title, a.id LIMIT ?
  `).all(guid, MAX_RESULTS + 1) as (SourceRow & { indexedPath: string })[];
  const references = db.prepare(`
    SELECT ${SOURCE_COLUMNS} FROM project_refs r
    JOIN assets a ON a.id=r.asset_id AND a.item_id=r.item_id JOIN items i ON i.id=a.item_id
    WHERE r.project_id=(SELECT id FROM projects WHERE path_norm=?) AND r.guid=? COLLATE NOCASE
      AND ${ACTIVE_SOURCE} AND (a.mtime IS NULL OR r.scanned_at >= a.mtime)
    ORDER BY (a.status='present') DESC, r.scanned_at DESC, a.id LIMIT ?
  `).all(projectKey, guid, MAX_RESULTS + 1) as SourceRow[];
  const matches = new Map<string, UnitySelectionSource>();
  for (const row of indexed) matches.set(String(row.assetId), sourceMatch(row, "package_index", null, row.indexedPath));
  for (const row of references) {
    if (!matches.has(String(row.assetId))) matches.set(String(row.assetId), sourceMatch(row, "project_reference", null, null));
  }
  const historyLimited = signal?.aborted || await inspectImportHistory(repo, projectKey, guid, match => {
    if (match.packageEntry) matches.delete(String(match.assetId));
    matches.set(match.packageEntry ? match.assetId + "|" + match.packageEntry : String(match.assetId), match);
  }, signal);

  const ordered = [...matches.values()].sort((a, b) =>
    Number(b.status === "present") - Number(a.status === "present") || a.title.localeCompare(b.title) || a.assetId - b.assetId,
  );
  return {
    state: "selected", selection: { guid, assetPath, projectName: baseName(projectPath) },
    matches: ordered.slice(0, MAX_RESULTS),
    limited: historyLimited || indexed.length > MAX_RESULTS || references.length > MAX_RESULTS || ordered.length > MAX_RESULTS,
  };
}

/** Select and ping this item's first verified asset in the currently connected editor. */
export async function locateItemInUnity(
  repo: Repo, unity: UnityMcp, itemId: number, projectPath: string,
): Promise<{ path: string }> {
  const item = repo.connection.prepare("SELECT status FROM items WHERE id=?").get(itemId) as { status: string } | undefined;
  if (!item || item.status === "trashed") throw new AppError("NOT_FOUND", "素材卡片已移除或不存在", 404);
  const locateOrder = (path: string) => /\.prefab$/i.test(path) ? 0 : /\.[^/]+$/.test(path) ? 1 : 2;
  const refs = listAllInventoryFiles(repo, projectPath, itemId)
    .sort((a, b) => locateOrder(a.path) - locateOrder(b.path)).slice(0, 200);
  const indexed = repo.connection.prepare(`
    SELECT DISTINCT ua.guid, ua.asset_path AS path FROM unitypackage_assets ua
    JOIN assets a ON a.id=ua.asset_id
    WHERE a.item_id=? AND a.status='present' AND a.container='unitypackage'
      AND (a.content_version IS NULL OR a.content_version=a.size || ':' || COALESCE(a.mtime,''))
    ORDER BY (LOWER(ua.asset_path) LIKE '%.prefab') DESC, ua.asset_path LIMIT 300
  `).all(itemId) as { guid: string; path: string }[];
  const guids = [...new Set([...refs, ...indexed].map(x => x.guid.toLowerCase()).filter(x => /^[a-f0-9]{32}$/.test(x)))].slice(0, 500);
  if (!guids.length) throw new AppError("NOT_FOUND", "这条素材暂无可用于定位的 Unity GUID", 404);
  const manifest = Buffer.from(guids.join("\n"), "utf8").toString("base64");
  const code = [
    ...unityProjectGuard(projectPath),
    'if (EditorApplication.isCompiling || EditorApplication.isUpdating) return "UNITY_BUSY";',
    'var guids = System.Text.Encoding.UTF8.GetString(System.Convert.FromBase64String("' + manifest + '")).Split(new char[] { (char)10 }, System.StringSplitOptions.RemoveEmptyEntries);',
    'foreach (var guid in guids) {',
    '  var path = AssetDatabase.GUIDToAssetPath(guid);',
    '  if (System.String.IsNullOrEmpty(path) || !path.StartsWith("Assets/", System.StringComparison.Ordinal) || AssetDatabase.IsValidFolder(path) || AssetDatabase.AssetPathToGUID(path, AssetPathToGUIDOptions.OnlyExistingAssets) != guid) continue;',
    '  var asset = AssetDatabase.LoadMainAssetAtPath(path); if (asset == null) continue;',
    '  UnityEditor.Selection.activeObject = asset; UnityEditor.EditorGUIUtility.PingObject(asset); return path;',
    '}',
    'return "NOT_FOUND";',
  ].join("\n");
  let result: string;
  try { result = (await unity.csharp(code)).trim(); }
  catch { throw new AppError("UPSTREAM_ERROR", "无法在当前 Unity 编辑器定位，请检查连接", 502); }
  if (result === "PROJECT_MISMATCH") throw new AppError("CONFLICT", "当前 Unity 工程已切换，请重新定位", 409, { code: "PROJECT_MISMATCH" });
  if (result === "UNITY_BUSY") throw new AppError("CONFLICT", "Unity 正在刷新或编译，请稍后重试", 409);
  if (result === "NOT_FOUND") throw new AppError("NOT_FOUND", "当前 Unity 工程中没有找到此素材的文件", 404);
  if (!isProjectAssetPath(result) || result.split("/").some(part => part === "." || part === "..")) {
    throw new AppError("UPSTREAM_ERROR", "Unity 返回的素材路径无效", 502);
  }
  return { path: result };
}
