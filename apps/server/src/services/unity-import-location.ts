import { lstat, realpath } from "node:fs/promises";
import { join, posix, relative } from "node:path";
import { createHash } from "node:crypto";
import { AppError, type CurrentImportLocation } from "../../../../packages/core/src/contracts";
import { sha256FileChunked } from "../../../../packages/core/src/hash";
import { toHostPath, unityProjectGuard, type UnityMcp } from "./unity";

const MAX_ENTRIES = 500;
export const MAX_PROJECT_DIFF_ENTRIES = 20000;
const MAX_DIFF_BYTES_PER_CALL = 96 * 1024;
const INVALID_NAME = /[\\/:*?"<>|\x00-\x1f]|[. ]$/u;
const RESERVED_NAME = /^(con|prn|aux|nul|com[1-9¹²³]|lpt[1-9¹²³])(?:\.|$)/i;
const SPECIAL_FOLDERS = new Set([
  "cvs", "editor", "editor default resources", "gizmos", "plugins", "resources",
  "standard assets", "streamingassets", "webplayertemplates",
]);
const GUID = /^[a-f0-9]{32}$/i;

function validSegment(name: string): boolean {
  return !!name && !INVALID_NAME.test(name) && !RESERVED_NAME.test(name);
}

export function validateImportRootName(value: unknown): string | undefined {
  if (value === undefined || (typeof value === "string" && !value.trim())) return undefined;
  if (typeof value !== "string" || value.trim().length > 80 || !validSegment(value.trim())) {
    throw new AppError("INVALID_INPUT", "请输入有效的 Unity 文件夹名称，最多 80 个字符", 400);
  }
  return value.trim();
}

function assetPath(value: string): string | null {
  const parts = value.replace(/\\/g, "/").split("/");
  if (parts[0] !== "Assets" || parts.length < 2 || parts.slice(1).some((part) => !validSegment(part))) return null;
  return parts.join("/");
}

function protectedFolder(path: string): boolean {
  return path.split("/").slice(1).some((part) =>
    SPECIAL_FOLDERS.has(part.toLowerCase()) || part.toLowerCase().endsWith(".meta") || part.startsWith(".") || part.endsWith("~"));
}

export interface PackageEntry { guid: string; path: string; isFolder: boolean }
interface FolderMove { from: string; to: string }
export interface FolderRenamePreview { status: "ready" | "skipped"; from?: string; to?: string; message: string }

function inspectEntries(entries: PackageEntry[], name: string): { move: FolderMove; rows: PackageEntry[] } | { reason: string; from?: string; to?: string } {
  if (!entries.length || entries.length > MAX_ENTRIES) return { reason: "包内目录无法完整核对，保留原目录" };
  const rows: PackageEntry[] = [];
  for (const entry of entries) {
    const path = assetPath(entry.path);
    if (!path || !GUID.test(entry.guid)) return { reason: "包内包含无法核对的路径，保留原目录" };
    rows.push({ ...entry, path, guid: entry.guid.toLowerCase() });
  }
  if (new Set(rows.map((row) => row.guid)).size !== rows.length
    || new Set(rows.map((row) => row.path.toLowerCase())).size !== rows.length) {
    return { reason: "包内存在重复路径或 GUID，保留原目录" };
  }
  const files = rows.filter((row) => !row.isFolder);
  if (!files.length) return { reason: "包内没有可定位的文件，保留原目录" };
  const from = "Assets/" + files[0]!.path.split("/")[1];
  if (rows.some((row) => !row.path.startsWith(from + "/") && !(row.isFolder && row.path === from))) {
    return { reason: "包内素材不在同一个 Assets 一级目录下，保留原目录" };
  }
  const to = posix.join("Assets", name);
  if (from.toLowerCase() === to.toLowerCase()) return { reason: "新名称与原目录名称相同，保留原目录", from, to };
  if (protectedFolder(from) || protectedFolder(to)) return { reason: "目录属于 Unity 特殊目录，保留原目录", from, to };
  if (Buffer.byteLength(rows.map((row) => row.path).join("\n")) > 96 * 1024) {
    return { reason: "包内路径超出核对上限，保留原目录", from, to };
  }
  return { move: { from, to }, rows };
}

function literal(value: string): string {
  return 'System.Text.Encoding.UTF8.GetString(System.Convert.FromBase64String("'
    + Buffer.from(value, "utf8").toString("base64") + '"))';
}

export type ProjectImportChange =
  | { kind: "new" | "existing"; path: string }
  | { kind: "occupied" | "moved" | "parent_file"; path: string; currentPath?: string };

export type ProjectImportDiff =
  | { state: "checked"; added: number; existing: number; conflicts: number; examples: ProjectImportChange[]; existingDigest?: string }
  | { state: "unavailable"; reason: string };

/** Bind confirmation to both the imported asset and its Unity importer settings. */
async function overwriteDigest(projectPath: string, paths: string[]): Promise<string> {
  const root = await realpath(toHostPath(projectPath));
  const digest = createHash("sha256");
  const signal = AbortSignal.timeout(40_000);
  let remaining = 20 * 1024 ** 3;
  async function fingerprint(path: string, directoryAllowed = false): Promise<string> {
    signal.throwIfAborted();
    const before = await lstat(path);
    if (relative(path, await realpath(path))) throw new Error("Linked asset");
    if (directoryAllowed && before.isDirectory()) return "directory";
    if (!before.isFile() || before.size > remaining) throw new Error("Unreadable or oversized asset");
    remaining -= before.size;
    const { sha256, bytes } = await sha256FileChunked(path, { signal });
    const after = await lstat(path);
    if (!after.isFile() || after.dev !== before.dev || after.ino !== before.ino || after.size !== before.size
      || bytes !== before.size || after.mtimeMs !== before.mtimeMs || after.ctimeMs !== before.ctimeMs) {
      throw new Error("Asset changed while hashing");
    }
    return sha256;
  }
  for (const path of paths.sort()) {
    const file = join(root, path);
    digest.update(JSON.stringify([path, await fingerprint(file, true), await fingerprint(file + ".meta")]) + "\n");
  }
  return digest.digest("hex");
}

export async function checkProjectImportDiff(
  unity: UnityMcp, projectPath: string, entries: PackageEntry[],
): Promise<ProjectImportDiff> {
  const rows = entries.map((entry) => ({ guid: entry.guid.toLowerCase(), path: assetPath(entry.path) }));
  if (!rows.length || rows.length > MAX_PROJECT_DIFF_ENTRIES || rows.some((row) => !row.path || !GUID.test(row.guid))) {
    return { state: "unavailable", reason: "包内路径不完整或超出核对范围" };
  }
  if (new Set(rows.map((row) => row.guid)).size !== rows.length
    || new Set(rows.map((row) => row.path!.toLowerCase())).size !== rows.length) {
    return { state: "unavailable", reason: "包内存在重复路径或 GUID" };
  }
  const code = (manifest: string) => [
    ...unityProjectGuard(projectPath),
    'if (EditorApplication.isCompiling || EditorApplication.isUpdating || EditorApplication.isPlayingOrWillChangePlaymode) return "UNITY_BUSY";',
    "var rows = " + literal(manifest) + ".Split((char)10);",
    "var result = new System.Collections.Generic.List<string>();",
    "foreach (var row in rows) {",
    "  var fields = row.Split((char)9); var guid = fields[0]; var path = fields[1];",
    "  var current = AssetDatabase.GUIDToAssetPath(guid);",
    "  if (!System.String.IsNullOrEmpty(current) && !System.String.Equals(current, path, comparison)",
    "      && AssetDatabase.AssetPathToGUID(current, AssetPathToGUIDOptions.OnlyExistingAssets) == guid) {",
    '    result.Add("moved\\t" + current); continue;',
    "  }",
    "  var target = System.IO.Path.Combine(actualProject, path);",
    "  var targetGuid = AssetDatabase.AssetPathToGUID(path, AssetPathToGUIDOptions.OnlyExistingAssets);",
    '  if (targetGuid == guid) { result.Add("existing"); continue; }',
    '  if (!System.String.IsNullOrEmpty(targetGuid) || System.IO.File.Exists(target) || System.IO.Directory.Exists(target) || System.IO.File.Exists(target + ".meta")) {',
    '    result.Add("occupied"); continue;',
    "  }",
    "  var parent = System.IO.Path.GetDirectoryName(target);",
    "  var parentFile = false;",
    "  while (!System.String.Equals(parent, actualProject, comparison)) {",
    "    if (System.IO.File.Exists(parent)) { parentFile = true; break; }",
    "    parent = System.IO.Path.GetDirectoryName(parent);",
    "  }",
    '  result.Add(parentFile ? "parent_file" : "new");',
    "}",
    'return string.Join("\\n", result.ToArray());',
  ].join("\n");
  const statuses: string[] = [];
  let offset = 0;
  try {
    while (offset < rows.length) {
      const lines: string[] = [];
      let bytes = 0;
      while (offset < rows.length && lines.length < MAX_ENTRIES) {
        const row = rows[offset]!;
        const line = row.guid + "\t" + row.path;
        const length = Buffer.byteLength(line) + 1;
        if (length > MAX_DIFF_BYTES_PER_CALL) return { state: "unavailable", reason: "包内路径超出核对范围" };
        if (bytes + length > MAX_DIFF_BYTES_PER_CALL) break;
        lines.push(line);
        bytes += length;
        offset++;
      }
      const raw = (await unity.csharp(code(lines.join("\n")))).trim();
      if (raw === "PROJECT_MISMATCH") return { state: "unavailable", reason: "打开的 Unity 工程与所选工程不一致" };
      if (raw === "UNITY_BUSY") return { state: "unavailable", reason: "Unity 正在编译、刷新或播放，请稍后重新检查" };
      const batch = raw.split(/\r?\n/);
      if (batch.length !== lines.length) return { state: "unavailable", reason: "Unity 返回的工程差异不完整" };
      statuses.push(...batch);
    }
  } catch { return { state: "unavailable", reason: "Unity 工程未能连接或查询失败" }; }
  const added: ProjectImportChange[] = [];
  const existing: ProjectImportChange[] = [];
  const conflicts: ProjectImportChange[] = [];
  for (const [index, line] of statuses.entries()) {
    const path = rows[index]!.path!;
    const [kind, currentPath] = line.split("\t");
    if (kind === "new") added.push({ kind, path });
    else if (kind === "existing") existing.push({ kind, path });
    else if (kind === "occupied" || kind === "moved" || kind === "parent_file") {
      conflicts.push({ kind, path, ...(currentPath ? { currentPath } : {}) });
    } else return { state: "unavailable", reason: "Unity 返回了无法识别的工程差异" };
  }
  let existingDigest: string | undefined;
  try {
    if (existing.length && !conflicts.length) existingDigest = await overwriteDigest(projectPath, existing.map((entry) => entry.path));
  } catch {
    return { state: "unavailable", reason: "无法读取待覆盖的工程文件或 .meta，请检查文件状态后重试" };
  }
  return {
    state: "checked", added: added.length, existing: existing.length, conflicts: conflicts.length,
    ...(existingDigest ? { existingDigest } : {}),
    examples: [...conflicts.slice(0, 12), ...added.slice(0, 8), ...existing.slice(0, 8)],
  };
}

function folderSetup(projectPath: string, move: FolderMove, rows: PackageEntry[]): string[] {
  return [
    ...unityProjectGuard(projectPath),
    "var fromPath = " + literal(move.from) + "; var toPath = " + literal(move.to) + ";",
    "var source = System.IO.Path.Combine(actualProject, fromPath); var target = System.IO.Path.Combine(actualProject, toPath);",
    "var rows = " + literal(rows.map((row) => row.guid + "\t" + row.path).join("\n")) + ".Split((char)10);",
    "var parent = System.IO.Path.GetDirectoryName(source);",
    "while (!System.String.Equals(parent, actualProject, comparison)) {",
    '  if (System.IO.File.Exists(parent) || (System.IO.Directory.Exists(parent) && (System.IO.File.GetAttributes(parent) & System.IO.FileAttributes.ReparsePoint) != 0)) return "FOLDER_CONFLICT";',
    "  parent = System.IO.Path.GetDirectoryName(parent);",
    "}",
    "var targetExists = !System.String.IsNullOrEmpty(AssetDatabase.AssetPathToGUID(toPath, AssetPathToGUIDOptions.OnlyExistingAssets)) || System.IO.Directory.Exists(target)",
    '  || System.IO.File.Exists(target) || System.IO.File.Exists(target + ".meta");',
  ];
}

function skipReason(result: string): string {
  switch (result) {
    case "PROJECT_MISMATCH": return "当前打开的 Unity 工程和导入计划不一致";
    case "TARGET_OCCUPIED": return "目标目录已被占用，保留原目录";
    case "FOLDER_CONFLICT": return "原目录路径被占用或不可安全访问，保留原目录";
    case "SOURCE_MISSING": return "Unity 工程中找不到原目录";
    case "GUID_PATH_CHANGED": return "素材已存在于工程中或实际路径与包内记录不一致，保留原目录";
    case "UNEXPECTED_CONTENT": return "目录内含本次导入之外的文件，保留原目录";
    case "UNITY_BUSY": return "Unity 正在编译或播放，保留原目录";
    default: return "Unity 无法安全改名，请查看实际导入位置";
  }
}

function verifySourceContents(): string[] {
  return [
    'if (!AssetDatabase.IsValidFolder(fromPath)) return "SOURCE_MISSING";',
    'if (System.IO.File.Exists(source + ".meta") && (System.IO.File.GetAttributes(source + ".meta") & System.IO.FileAttributes.ReparsePoint) != 0) return "UNEXPECTED_CONTENT";',
    "var allowed = new System.Collections.Generic.HashSet<string>(comparison == System.StringComparison.OrdinalIgnoreCase ? System.StringComparer.OrdinalIgnoreCase : System.StringComparer.Ordinal);",
    "foreach (var row in rows) {",
    "  var path = row.Split((char)9)[1];",
    "  while (!System.String.Equals(path, fromPath, comparison)) {",
    '    allowed.Add(path); allowed.Add(path + ".meta");',
    '    path = path.Substring(0, path.LastIndexOf((char)47));',
    "  }",
    "}",
    "var dirs = new System.Collections.Generic.Stack<string>(); dirs.Push(source);",
    "while (dirs.Count > 0) {",
    "  var dir = dirs.Pop();",
    '  if ((System.IO.File.GetAttributes(dir) & System.IO.FileAttributes.ReparsePoint) != 0) return "UNEXPECTED_CONTENT";',
    "  foreach (var child in System.IO.Directory.EnumerateFileSystemEntries(dir)) {",
    "    var path = child.Substring(actualProject.Length + 1).Replace((char)92, (char)47);",
    "    var attributes = System.IO.File.GetAttributes(child);",
    '    if (!allowed.Contains(path) || (attributes & System.IO.FileAttributes.ReparsePoint) != 0) return "UNEXPECTED_CONTENT";',
    "    if ((attributes & System.IO.FileAttributes.Directory) != 0) dirs.Push(child);",
    "  }",
    "}",
    "foreach (var row in rows) {",
    "  var fields = row.Split((char)9);",
    '  if (!System.String.Equals(AssetDatabase.GUIDToAssetPath(fields[0]), fields[1], comparison)) return "GUID_PATH_CHANGED";',
    "}",
  ];
}

export async function prepareImportFolderRename(
  unity: UnityMcp, projectPath: string, rootFolderName: string, entries: PackageEntry[],
): Promise<FolderMove | { reason: string; from?: string; to?: string }> {
  const inspected = inspectEntries(entries, validateImportRootName(rootFolderName) ?? "");
  if ("reason" in inspected) return inspected;
  const { move, rows } = inspected;
  const script = [
    ...folderSetup(projectPath, move, rows),
    'if (EditorApplication.isCompiling || EditorApplication.isPlayingOrWillChangePlaymode) return "UNITY_BUSY";',
    'if (targetExists) return "TARGET_OCCUPIED";',
    "if (System.IO.Directory.Exists(source)) {",
    ...verifySourceContents().map((line) => "  " + line),
    "} else {",
    "  if (!System.String.IsNullOrEmpty(AssetDatabase.AssetPathToGUID(fromPath, AssetPathToGUIDOptions.OnlyExistingAssets))",
    '    || System.IO.File.Exists(source) || System.IO.File.Exists(source + ".meta")) return "FOLDER_CONFLICT";',
    "  foreach (var row in rows) {",
    "    var guid = row.Split((char)9)[0]; var current = AssetDatabase.GUIDToAssetPath(guid);",
    '    if (!System.String.IsNullOrEmpty(current) && AssetDatabase.AssetPathToGUID(current, AssetPathToGUIDOptions.OnlyExistingAssets) == guid) return "GUID_PATH_CHANGED";',
    "  }",
    "}",
    'return "AV_IMPORT_RENAME_READY";',
  ].join("\n");
  try {
    const result = (await unity.csharp(script)).trim();
    return result === "AV_IMPORT_RENAME_READY" ? move : { ...move, reason: skipReason(result) };
  } catch {
    return { ...move, reason: "未能连接 Unity 核对改名，保留原目录" };
  }
}

export function packageFolderMove(entries: PackageEntry[], name: string): FolderMove | { reason: string; from?: string; to?: string } {
  const result = inspectEntries(entries, validateImportRootName(name) ?? "");
  return "reason" in result ? result : result.move;
}

export async function finishImportFolderRename(
  unity: UnityMcp, projectPath: string, move: FolderMove, entries: PackageEntry[],
): Promise<{ status: "renamed" | "skipped" | "unknown"; message: string; from?: string; to?: string }> {
  const inspected = inspectEntries(entries, posix.basename(move.to));
  if ("reason" in inspected || inspected.move.from !== move.from || inspected.move.to !== move.to) {
    return { status: "skipped", message: "无法重新核对改名范围，保留原目录", ...move };
  }
  const script = [
    ...folderSetup(projectPath, move, inspected.rows),
    'if (EditorApplication.isCompiling || EditorApplication.isPlayingOrWillChangePlaymode) return "UNITY_BUSY";',
    "if (targetExists) {",
    '  if (System.IO.Directory.Exists(source) || !AssetDatabase.IsValidFolder(toPath)) return "TARGET_OCCUPIED";',
    "  foreach (var row in rows) {",
    "    var fields = row.Split((char)9);",
    '    if (AssetDatabase.GUIDToAssetPath(fields[0]) != toPath + fields[1].Substring(fromPath.Length)) return "TARGET_OCCUPIED";',
    "  }",
    '  return "AV_IMPORT_RENAMED";',
    "}",
    ...verifySourceContents(),
    'var error = AssetDatabase.ValidateMoveAsset(fromPath, toPath); if (!System.String.IsNullOrEmpty(error)) return "BLOCKED|" + error;',
    'var moved = AssetDatabase.MoveAsset(fromPath, toPath); if (!System.String.IsNullOrEmpty(moved)) return "BLOCKED|" + moved;',
    'return "AV_IMPORT_RENAMED";',
  ].join("\n");
  try {
    const result = (await unity.csharp(script)).trim();
    if (result === "AV_IMPORT_RENAMED") return { status: "renamed", message: "已重命名导入目录", ...move };
    if (["PROJECT_MISMATCH", "TARGET_OCCUPIED", "FOLDER_CONFLICT", "SOURCE_MISSING", "GUID_PATH_CHANGED", "UNEXPECTED_CONTENT", "UNITY_BUSY"].includes(result)) {
      return { status: "skipped", message: skipReason(result), ...move };
    }
    if (result.startsWith("BLOCKED|")) return { status: "skipped", message: "Unity 拒绝改名。" + result.slice(8, 188), ...move };
  } catch { /* Unity may have moved the folder before the response was lost. */ }
  return { status: "unknown", message: "无法确认改名结果，请查看实际导入位置", ...move };
}

async function runLocationCheck(unity: UnityMcp, projectPath: string, lines: string[]) {
  let result: string;
  try { result = (await unity.csharp([...unityProjectGuard(projectPath), ...lines].join("\n"))).trim(); }
  catch { throw new AppError("UPSTREAM_ERROR", "无法检查素材位置，请确认 Unity 编辑器及其 MCP 连接可用", 502); }
  if (result === "PROJECT_MISMATCH") throw new AppError("CONFLICT", skipReason(result), 409, { code: "PROJECT_MISMATCH" });
  if (result === "UNITY_BUSY") throw new AppError("CONFLICT", "Unity 正在处理资源，请稍后检查位置", 409);
  return result;
}

export type { CurrentImportLocation };

export async function checkUnityImportLocations(
  unity: UnityMcp, projectPath: string, locations: { guid: string; path: string }[],
): Promise<CurrentImportLocation[]> {
  if (!locations.length) return [];
  if (locations.some(({ guid }) => !GUID.test(guid))) throw new AppError("INVALID_INPUT", "素材 GUID 无效", 400);
  const guids = locations.map(({ guid }) => literal(guid.toLowerCase())).join(", ");
  const result = await runLocationCheck(unity, projectPath, [
    'if (EditorApplication.isCompiling || EditorApplication.isUpdating) return "UNITY_BUSY";',
    'var paths = new System.Collections.Generic.List<string>();',
    'foreach (var guid in new string[] { ' + guids + ' }) {',
    '  var path = AssetDatabase.GUIDToAssetPath(guid);',
    '  if (System.String.IsNullOrEmpty(path) || !path.StartsWith("Assets/", System.StringComparison.Ordinal) || AssetDatabase.AssetPathToGUID(path, AssetPathToGUIDOptions.OnlyExistingAssets) != guid) {',
    '    paths.Add("NOT_FOUND"); continue;',
    '  }',
    '  var absolute = System.IO.Path.Combine(Application.dataPath, path.Substring(7));',
    '  try { System.IO.File.GetAttributes(absolute); paths.Add(path); }',
    '  catch (System.IO.FileNotFoundException) { paths.Add("NOT_FOUND"); }',
    '  catch (System.IO.DirectoryNotFoundException) { paths.Add("NOT_FOUND"); }',
    '}',
    'return string.Join("\\n", paths.ToArray());',
  ]);
  const paths = result.split(/\r?\n/);
  if (paths.length !== locations.length) throw new AppError("UPSTREAM_ERROR", "Unity 返回的素材位置不完整", 502);
  return locations.map(({ guid, path: recorded }, index) => {
    if (paths[index] === "NOT_FOUND") return { guid, state: "missing" };
    const path = assetPath(paths[index]);
    if (!path) throw new AppError("UPSTREAM_ERROR", "Unity 返回了无法识别的素材位置", 502);
    return { guid, state: path === recorded ? "unchanged" : "moved", path };
  });
}

export async function locateUnityImportAsset(unity: UnityMcp, projectPath: string, guid: string): Promise<{ path: string }> {
  if (!GUID.test(guid)) throw new AppError("INVALID_INPUT", "素材 GUID 无效", 400);
  const result = await runLocationCheck(unity, projectPath, [
    "var requestedGuid = " + literal(guid.toLowerCase()) + ";",
    "var path = AssetDatabase.GUIDToAssetPath(requestedGuid);",
    'if (System.String.IsNullOrEmpty(path) || !path.StartsWith("Assets/", System.StringComparison.Ordinal) || AssetDatabase.AssetPathToGUID(path, AssetPathToGUIDOptions.OnlyExistingAssets) != requestedGuid) return "NOT_FOUND";',
    "var asset = AssetDatabase.LoadMainAssetAtPath(path);",
    'if (asset == null) return "NOT_FOUND";',
    "UnityEditor.Selection.activeObject = asset;",
    "UnityEditor.EditorGUIUtility.PingObject(asset);",
    "return path;",
  ]);
  if (result === "NOT_FOUND") throw new AppError("NOT_FOUND", "这个素材已不在当前 Unity 工程中", 404);
  const path = assetPath(result);
  if (!path) throw new AppError("UPSTREAM_ERROR", "Unity 返回了无法识别的素材位置", 502);
  return { path };
}
