import type { AgentMessage, AgentToolCallRecord } from "../../types";

export const UNITY_WRITE_TOOL_NAMES = new Set([
  "unity_backup_avatar_in_scene",
  "unity_modify_blendshapes",
  "unity_fix_materials",
  "unity_setup_modular_avatar",
  "execute_unity_csharp",
]);

export const AUTO_TIME_MACHINE_SNAPSHOT_TOOL = "auto_time_machine_snapshot";

export interface SceneBackupRef {
  backupName: string;
  originalName: string;
}

export interface TimeMachineSnapshotRef {
  snapshotId: string;
  projectId: number;
  name: string;
  files?: number;
  createdAt?: string;
  sceneDirty?: boolean;
}

export interface AgentChangelogWriteItem {
  name: string;
  label: string;
  summary: string;
  undoGroup?: number;
  undoGroupName?: string;
}

export interface AgentChangelogSummary {
  writes: AgentChangelogWriteItem[];
  sceneBackup: SceneBackupRef | null;
  timeMachineSnapshot: TimeMachineSnapshotRef | null;
  firstUndoGroup: number | null;
  firstUndoGroupName: string | null;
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

function parseTimeMachineSnapshotObj(obj: unknown): TimeMachineSnapshotRef | null {
  if (!obj || typeof obj !== "object" || Array.isArray(obj)) return null;
  const rec = obj as Record<string, unknown>;
  const rawId = typeof rec.snapshotId === "string"
    ? rec.snapshotId
    : typeof rec.id === "string"
      ? rec.id
      : "";
  const snapshotId = rawId.trim();
  const projectId = typeof rec.projectId === "number" && Number.isInteger(rec.projectId) && rec.projectId > 0
    ? rec.projectId
    : 0;
  const name = typeof rec.name === "string" ? rec.name.trim() : "";
  if (!snapshotId || !projectId || !name) return null;
  const files = typeof rec.files === "number" && Number.isFinite(rec.files) && rec.files >= 0
    ? rec.files
    : undefined;
  const createdAt = typeof rec.createdAt === "string" && rec.createdAt.trim()
    ? rec.createdAt.trim()
    : undefined;
  const sceneDirty = rec.sceneDirty === true ? true : undefined;
  return {
    snapshotId,
    projectId,
    name,
    ...(files !== undefined ? { files } : {}),
    ...(createdAt !== undefined ? { createdAt } : {}),
    ...(sceneDirty ? { sceneDirty: true } : {}),
  };
}

export function parseTimeMachineSnapshotFromToolCall(
  tc: AgentToolCallRecord,
): TimeMachineSnapshotRef | null {
  if (!tc.ok || tc.name !== AUTO_TIME_MACHINE_SNAPSHOT_TOOL) return null;
  const fromArgs = parseTimeMachineSnapshotObj(tc.args);
  if (fromArgs) return fromArgs;
  if (typeof tc.preview === "string") {
    const trimmed = tc.preview.trim();
    if (trimmed.startsWith("{")) {
      try {
        const parsed = JSON.parse(trimmed) as unknown;
        const fromPreview = parseTimeMachineSnapshotObj(parsed);
        if (fromPreview) return fromPreview;
      } catch {
        // Ignore truncated or non-JSON preview strings.
      }
    }
  }
  return null;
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
  let timeMachineSnapshot: TimeMachineSnapshotRef | null = null;
  let seenWrite = false;
  for (const tc of calls) {
    if (tc.ok && UNITY_WRITE_TOOL_NAMES.has(tc.name)) {
      seenWrite = true;
    }
    if (!seenWrite && tc.name === AUTO_TIME_MACHINE_SNAPSHOT_TOOL) {
      const parsed = parseTimeMachineSnapshotFromToolCall(tc);
      if (parsed) {
        // Prefer the snapshot captured immediately before the first write in this turn.
        timeMachineSnapshot = parsed;
      }
    }
  }

  const parseUndoGroup = (tc: AgentToolCallRecord): { group?: number; name?: string } => {
    if (typeof tc.undoGroup === "number" && Number.isInteger(tc.undoGroup) && tc.undoGroup >= 0) {
      return {
        group: tc.undoGroup,
        name: typeof tc.undoGroupName === "string" && tc.undoGroupName.trim() ? tc.undoGroupName.trim() : undefined,
      };
    }
    if (typeof tc.preview === "string" && tc.preview.trim().startsWith("{")) {
      try {
        const obj = JSON.parse(tc.preview) as Record<string, unknown>;
        if (typeof obj.undoGroup === "number" && Number.isInteger(obj.undoGroup) && obj.undoGroup >= 0) {
          return {
            group: obj.undoGroup,
            name: typeof obj.undoGroupName === "string" && obj.undoGroupName.trim() ? obj.undoGroupName.trim() : undefined,
          };
        }
      } catch {
        // Ignore truncated JSON preview.
      }
    }
    return {};
  };

  const assetPaths = new Set<string>();
  const scenePaths = new Set<string>();
  const writes: AgentChangelogWriteItem[] = [];
  let firstUndoGroup: number | null = null;
  let firstUndoGroupName: string | null = null;

  for (const tc of writeCalls) {
    const ug = parseUndoGroup(tc);
    if (ug.group !== undefined && (firstUndoGroup === null || ug.group < firstUndoGroup)) {
      firstUndoGroup = ug.group;
      firstUndoGroupName = ug.name ?? null;
    }
    writes.push({
      name: tc.name,
      label: tc.label || tc.name,
      summary: tc.summary,
      ...(ug.group !== undefined ? { undoGroup: ug.group } : {}),
      ...(ug.name ? { undoGroupName: ug.name } : {}),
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
    timeMachineSnapshot,
    firstUndoGroup,
    firstUndoGroupName,
    assetPaths: Array.from(assetPaths),
    scenePaths: Array.from(scenePaths),
  };
}


export interface TimelineDriftEntry {
  path: string;
  kind: "added" | "modified" | "removed";
  beforeBytes?: number;
  afterBytes?: number;
}

export interface PartitionedTimelineDrift {
  aiTouched: TimelineDriftEntry[];
  otherChanges: TimelineDriftEntry[];
}

function normalizeProjectRelPath(p: string): string {
  return p
    .trim()
    .replace(/\\/g, "/")
    .replace(/\/{2,}/g, "/")
    .replace(/^(?:\.\/|\/)+/, "")
    .toLowerCase();
}

export function partitionTimelineDriftEntries(
  entries: readonly TimelineDriftEntry[],
  assetPaths: readonly string[],
  scenePaths: readonly string[],
): PartitionedTimelineDrift {
  const exactSet = new Set<string>();
  for (const ap of assetPaths) {
    const norm = normalizeProjectRelPath(ap);
    if (!norm) continue;
    exactSet.add(norm);
    exactSet.add(norm + ".meta");
  }
  for (const sp of scenePaths) {
    const norm = normalizeProjectRelPath(sp);
    if (!norm) continue;
    if (norm.startsWith("assets/") || norm.endsWith(".unity")) {
      exactSet.add(norm);
      exactSet.add(norm + ".meta");
    }
  }
  const aiTouched: TimelineDriftEntry[] = [];
  const otherChanges: TimelineDriftEntry[] = [];
  for (const entry of entries) {
    const norm = normalizeProjectRelPath(entry.path);
    if (exactSet.has(norm)) {
      aiTouched.push(entry);
    } else {
      otherChanges.push(entry);
    }
  }
  return { aiTouched, otherChanges };
}
