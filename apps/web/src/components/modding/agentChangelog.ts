import type { AgentMessage, AgentToolCallRecord } from "../../types";

export const UNITY_WRITE_TOOL_NAMES = new Set([
  "unity_backup_avatar_in_scene",
  "unity_modify_blendshapes",
  "unity_fix_materials",
  "unity_setup_modular_avatar",
  "execute_unity_csharp",
]);

export interface SceneBackupRef {
  backupName: string;
  originalName: string;
}

export interface AgentChangelogWriteItem {
  name: string;
  label: string;
  summary: string;
}

export interface AgentChangelogSummary {
  writes: AgentChangelogWriteItem[];
  sceneBackup: SceneBackupRef | null;
  assetPaths: string[];
  scenePaths: string[];
}

const ASSET_PATH_RX =
  /\bAssets\/[^\s`"'<>()[\]{},;*?]+\.(?:mat|prefab|controller|asset|anim|fbx|png|jpg|jpeg|tga|psd|unity|shader|vrcassets|overrideController)\b/gi;

const BACKUP_NAME_FALLBACK_RX =
  /([^\s`"'「」『』()[\]{}<>/\\][^`"'「」『』/\\]{0,80}?\(\d{14}\)(?:_\d+)?)/;

const SCENE_ARG_KEYS = [
  "targetAvatarName",
  "avatarName",
  "avatarPath",
  "objectPath",
  "targetPath",
  "outfitPath",
  "rootName",
  "gameObjectPath",
  "rendererPath",
] as const;

export function deriveOriginalNameFromBackup(backupName: string): string | null {
  const trimmed = backupName.trim();
  const m = trimmed.match(/^(.+?)\(\d{14}\)(?:_\d+)?$/);
  if (!m) return null;
  const orig = m[1]!.trim();
  return orig || null;
}

export function parseSceneBackupFromSummary(summary: string): SceneBackupRef | null {
  const s = summary.trim();
  if (!s) return null;

  // Match timestamped backup name enclosed in CJK brackets or double quotes across all locales.
  const quoted = s.match(/["\u300c]([^"\u300c\u300d/\\]+\(\d{14}\)(?:_\d+)?)["\u300d]/);
  const candidate = quoted ? quoted[1]!.trim() : s.match(BACKUP_NAME_FALLBACK_RX)?.[1]?.trim();
  if (!candidate) return null;
  const originalName = deriveOriginalNameFromBackup(candidate);
  if (!originalName) return null;
  return { backupName: candidate, originalName };
}

function collectAssetPathsFromText(text: string, out: Set<string>, limit: number): void {
  if (!text || out.size >= limit) return;
  ASSET_PATH_RX.lastIndex = 0;
  let m: RegExpExecArray | null;
  while ((m = ASSET_PATH_RX.exec(text)) !== null) {
    const cleaned = m[0].replace(/[.,;:!?)]+$/, "");
    if (cleaned.startsWith("Assets/") && !cleaned.includes("..")) {
      out.add(cleaned);
      if (out.size >= limit) break;
    }
  }
}

function collectPathsFromArgs(
  args: unknown,
  assetOut: Set<string>,
  sceneOut: Set<string>,
  assetLimit: number,
  sceneLimit: number,
): void {
  if (!args || typeof args !== "object") return;
  if (Array.isArray(args)) {
    for (const item of args) {
      if (typeof item === "string") {
        collectAssetPathsFromText(item, assetOut, assetLimit);
      } else {
        collectPathsFromArgs(item, assetOut, sceneOut, assetLimit, sceneLimit);
      }
    }
    return;
  }
  const rec = args as Record<string, unknown>;
  for (const [k, v] of Object.entries(rec)) {
    if (typeof v === "string") {
      const trimmed = v.trim();
      if (!trimmed) continue;
      if (trimmed.startsWith("Assets/")) {
        collectAssetPathsFromText(trimmed, assetOut, assetLimit);
      } else if (
        (SCENE_ARG_KEYS as readonly string[]).includes(k)
        && trimmed.length <= 160
        && !trimmed.includes("\n")
        && sceneOut.size < sceneLimit
      ) {
        sceneOut.add(trimmed.replace(/^\/+|\/+$/g, ""));
      }
    } else if (v && typeof v === "object") {
      collectPathsFromArgs(v, assetOut, sceneOut, assetLimit, sceneLimit);
    }
  }
}

export function extractAgentChangelog(message: AgentMessage): AgentChangelogSummary | null {
  if (message.role !== "assistant") return null;
  const calls: AgentToolCallRecord[] = message.toolCalls ?? [];
  const writeCalls = calls.filter(
    (c) => c.ok && UNITY_WRITE_TOOL_NAMES.has(c.name),
  );
  if (writeCalls.length === 0) return null;

  let sceneBackup: SceneBackupRef | null = null;
  const assetPaths = new Set<string>();
  const scenePaths = new Set<string>();
  const writes: AgentChangelogWriteItem[] = [];

  for (const tc of writeCalls) {
    writes.push({
      name: tc.name,
      label: tc.label || tc.name,
      summary: tc.summary,
    });
    if (tc.name === "unity_backup_avatar_in_scene") {
      const parsed = parseSceneBackupFromSummary(tc.summary);
      if (parsed) {
        sceneBackup = parsed;
        if (parsed.originalName && scenePaths.size < 8) {
          scenePaths.add(parsed.originalName);
        }
      }
    }
    collectAssetPathsFromText(tc.summary, assetPaths, 12);
    collectPathsFromArgs(tc.args, assetPaths, scenePaths, 12, 8);
  }

  collectAssetPathsFromText(message.content, assetPaths, 12);
  if (!sceneBackup) {
    const fb = message.content.match(BACKUP_NAME_FALLBACK_RX);
    if (fb) {
      const backupName = fb[1]!.trim();
      const originalName = deriveOriginalNameFromBackup(backupName);
      if (originalName) {
        sceneBackup = { backupName, originalName };
      }
    }
  }

  return {
    writes,
    sceneBackup,
    assetPaths: Array.from(assetPaths),
    scenePaths: Array.from(scenePaths),
  };
}
