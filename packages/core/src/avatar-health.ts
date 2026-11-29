export type AvatarPlatform = "pc" | "mobile";
export type AvatarRank = "excellent" | "good" | "medium" | "poor" | "veryPoor";
export type AvatarIssueSeverity = "error" | "warning" | "info";

// VRChat Creator Docs: Avatar Size Limits and Animator Parameters.
export const AVATAR_BUNDLE_LIMITS_MB = {
  pc: { download: 200, uncompressed: 500 },
  mobile: { download: 10, uncompressed: 40 },
} as const;
export const AVATAR_EXPRESSION_LIMITS = { syncedExpressionBits: 256, expressionParameterCount: 8192 } as const;
export type AvatarExpressionMetric = keyof typeof AVATAR_EXPRESSION_LIMITS;

export type AvatarLocalBuild =
  | { status: "running" }
  | { status: "failed"; message: string }
  | { status: "succeeded"; builtAt: string; downloadBytes: number; uncompressedBytes?: number };

export const AVATAR_METRICS = [
  "triangles", "materialSlots", "materials", "textureBytes", "textures", "physBones", "bones", "skinnedMeshes",
  "basicMeshes", "animators", "particles", "physBoneColliders", "objects",
] as const;
export type AvatarMetric = typeof AVATAR_METRICS[number];

export interface AvatarHealthMetric {
  key: AvatarMetric;
  value: number;
  rank?: AvatarRank;
  referenceLimit?: number;
  runtimeLimit?: number;
}

export interface AvatarHealthFinding {
  key: string;
  area: "assets" | "rig" | "animation" | "expressions" | "modular";
  severity: AvatarIssueSeverity;
  sdkLimit?: "upload" | "menu";
  title: string;
  advice: string;
  count: number;
  examples: Array<{ detail: string; path: string; locator?: string }>;
}

export interface AvatarHealthReport {
  id: string;
  checkedAt: string;
  avatarName: string;
  projectName: string;
  location: string;
  platform: AvatarPlatform;
  editorPlatform: "pc" | "mobile" | "other";
  hasDescriptor: boolean;
  sdkRank?: AvatarRank;
  limited: boolean;
  metrics: AvatarHealthMetric[];
  expressionUsage?: Partial<Record<AvatarExpressionMetric, number>>;
  findings: AvatarHealthFinding[];
  canBuildLocally?: boolean;
  localBuild?: AvatarLocalBuild;
}
