export interface ProjectSnapshot {
  id: string;
  name: string;
  note: string;
  createdAt: string;
  files: number;
  bytes: number;
  storedBytes: number;
  kind: "manual" | "before_restore" | "ai_auto";
}

export interface ProjectTimelineDiff {
  added: number;
  modified: number;
  removed: number;
  total: number;
  entries: {
    path: string;
    kind: "added" | "modified" | "removed";
    beforeBytes?: number;
    afterBytes?: number;
  }[];
  truncated: boolean;
  token?: string;
}

export type ProjectTimelineOperation =
  | { type: "capture"; name: string; note?: string }
  | { type: "compare"; from: string; to: string }
  | { type: "restore"; snapshotId: string; token: string }
  | { type: "delete"; snapshotId: string; confirmed: true }
  | { type: "recover" };

export interface ProjectSnapshotDeletion {
  snapshot: ProjectSnapshot;
  reclaimedBytes: number;
  cleanupFailures: number;
}

export interface ProjectTimelineJob {
  id: string;
  operation: ProjectTimelineOperation["type"];
  state: "queued" | "running" | "done" | "failed";
  phase?: string;
  processed?: number;
  error?: string;
  result?: { snapshot?: ProjectSnapshot; diff?: ProjectTimelineDiff; backup?: ProjectSnapshot; deletion?: ProjectSnapshotDeletion };
}

export interface ProjectTimelineHistory {
  snapshots: ProjectSnapshot[];
  recoveryRequired: boolean;
  activeJob?: ProjectTimelineJob;
}

export interface ProjectTimelineDiffLine {
  kind: "ctx" | "add" | "del";
  text: string;
  oldLine: number | null;
  newLine: number | null;
}

export interface ProjectTimelineDiffHunk {
  header: string;
  oldStart: number;
  oldCount: number;
  newStart: number;
  newCount: number;
  skippedBefore: number;
  lines: ProjectTimelineDiffLine[];
}

export interface ProjectTimelineCompactDiff {
  hunks: ProjectTimelineDiffHunk[];
  added: number;
  removed: number;
  unchanged: number;
  totalOldLines: number;
  totalNewLines: number;
  truncatedDiff: boolean;
  truncatedHunks?: boolean;
}

export interface ProjectTimelineFilePreview {
  path: string;
  before: string | null;
  after: string | null;
  hasBefore?: boolean;
  hasAfter?: boolean;
  diff?: ProjectTimelineCompactDiff;
  unavailable?: string;
}

export function canPreviewTimelineFile(path: string): boolean {
  return /\.(?:anim|asmdef|asmref|asset|cginc|compute|controller|cs|hlsl|inputactions|json|mat|md|meta|overridecontroller|playable|prefab|shader|shadergraph|shadersubgraph|txt|unity|uss|uxml|xml|ya?ml)$/i.test(path);
}
