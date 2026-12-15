export type AvatarPlatform = "pc" | "mobile";
export type AvatarRank = "excellent" | "good" | "medium" | "poor" | "veryPoor";
export type AvatarIssueSeverity = "error" | "warning" | "info";
export type AvatarHealthPreset = "practical" | "official";
export type AvatarPracticalLevel = "light" | "normal" | "heavy" | "extreme";

// VRChat Creator Docs: Avatar Size Limits and Animator Parameters.
export const AVATAR_BUNDLE_LIMITS_MB = {
  pc: { download: 200, uncompressed: 500 },
  mobile: { download: 10, uncompressed: 40 },
} as const;
export const AVATAR_EXPRESSION_LIMITS = { syncedExpressionBits: 256, expressionParameterCount: 8192 } as const;
export type AvatarExpressionMetric = keyof typeof AVATAR_EXPRESSION_LIMITS;

const MB = 1024 * 1024;

/**
 * PC 实战（改模/多穿搭常用）分级阈值：[轻量化上限, 正常上限, 偏重上限]（超过第 3 档为「过重」）。
 * 正常 BOOTH PC 模型通常在 10 万~25 万面、15~36 材质槽、80~180 MB 显存区间，
 * 超过 VRChat 官方 70k 推荐线并不会影响上传，此标准用来聚焦真正拖慢帧率/爆显存的瓶颈。
 */
export const AVATAR_PRACTICAL_PC_LIMITS: Partial<Record<AvatarMetric, readonly [number, number, number]>> = {
  triangles: [120_000, 250_000, 450_000],
  textureBytes: [80 * MB, 180 * MB, 350 * MB],
  materialSlots: [16, 36, 64],
  materials: [12, 28, 50],
  physBones: [16, 40, 72],
  bones: [200, 380, 550],
  skinnedMeshes: [12, 24, 40],
  basicMeshes: [12, 24, 40],
  physBoneColliders: [16, 36, 64],
  animators: [4, 12, 24],
  particles: [4, 12, 24],
};

/** VRChat 官方纹理显存分级参考（用于官方模式补齐显存评价）。 */
export const AVATAR_OFFICIAL_TEXTURE_LIMITS: Record<AvatarPlatform, readonly [number, number, number, number]> = {
  pc: [40 * MB, 75 * MB, 110 * MB, 150 * MB],
  mobile: [10 * MB, 18 * MB, 25 * MB, 40 * MB],
};

export interface EvaluatedMetric {
  label: string;
  tone: "ok" | "info" | "warn" | "bad" | "muted";
  ratio: number;
  hint: string;
  practicalLevel?: AvatarPracticalLevel;
}

export interface AvatarHealthTip {
  id: string;
  tone: "bad" | "warn" | "ok";
  title: string;
  detail: string;
}

export interface AvatarHealthSummary {
  headline: string;
  tone: "ok" | "warn" | "bad";
  subtext: string;
  blockers: number;
  heavyCount: number;
  extremeCount: number;
  tips: AvatarHealthTip[];
}

const OFFICIAL_RANK_LABEL: Record<AvatarRank, string> = {
  excellent: "优秀", good: "良好", medium: "中等", poor: "较差", veryPoor: "很差",
};
const PRACTICAL_LEVEL_LABEL: Record<AvatarPracticalLevel, string> = {
  light: "轻量化", normal: "正常范围", heavy: "偏重", extreme: "过重",
};
const OFFICIAL_GRADES: AvatarRank[] = ["excellent", "good", "medium", "poor", "veryPoor"];

function formatLimitVal(key: AvatarMetric, val: number): string {
  if (key === "textureBytes") return `${Math.round(val / MB)} MB`;
  if (val >= 10000 && val % 1000 === 0) return `${(val / 10000).toFixed(val % 10000 === 0 ? 0 : 1)}万`;
  return val.toLocaleString();
}

/** 按当前评估标准（PC 实战 / VRChat 官方）计算单项指标的评级、进度条比例和刻度说明。 */
export function evaluateAvatarMetric(
  metric: AvatarHealthMetric,
  platform: AvatarPlatform,
  preset: AvatarHealthPreset,
): EvaluatedMetric {
  const usePractical = platform === "pc" && preset === "practical";
  if (usePractical) {
    const thresholds = AVATAR_PRACTICAL_PC_LIMITS[metric.key];
    if (!thresholds) {
      return { label: "参考项", tone: "muted", ratio: 0, hint: "" };
    }
    const [light, normal, heavy] = thresholds;
    const level: AvatarPracticalLevel = metric.value <= light
      ? "light"
      : metric.value <= normal
        ? "normal"
        : metric.value <= heavy
          ? "heavy"
          : "extreme";
    const tone: EvaluatedMetric["tone"] = level === "light"
      ? "ok"
      : level === "normal"
        ? "info"
        : level === "heavy"
          ? "warn"
          : "bad";
    return {
      label: PRACTICAL_LEVEL_LABEL[level],
      tone,
      ratio: Math.min(1, metric.value / heavy),
      hint: `正常 ≤ ${formatLimitVal(metric.key, normal)} · 过重 > ${formatLimitVal(metric.key, heavy)}`,
      practicalLevel: level,
    };
  }

  let rank = metric.rank;
  let refLimit = metric.referenceLimit;
  if (!rank && metric.key === "textureBytes") {
    const t = AVATAR_OFFICIAL_TEXTURE_LIMITS[platform];
    const idx = t.findIndex((lim) => metric.value <= lim);
    rank = idx >= 0 ? OFFICIAL_GRADES[idx]! : "veryPoor";
    refLimit = t[3];
  }
  if (!rank) return { label: "", tone: "muted", ratio: 0, hint: "" };
  const tone: EvaluatedMetric["tone"] = rank === "veryPoor"
    ? "bad"
    : rank === "poor" || rank === "medium"
      ? "warn"
      : "ok";
  return {
    label: OFFICIAL_RANK_LABEL[rank],
    tone,
    ratio: refLimit ? Math.min(1, metric.value / refLimit) : 0,
    hint: refLimit ? `官方 Poor 上限 ${formatLimitVal(metric.key, refLimit)}` : "",
  };
}

/** 结合错误项与实战/官方指标，生成简洁的总览结论与真正可落地的优先优化建议。 */
export function summarizeAvatarHealth(report: AvatarHealthReport, preset: AvatarHealthPreset): AvatarHealthSummary {
  const effectivePreset: AvatarHealthPreset = report.platform === "pc" ? preset : "official";
  const metricMap = new Map(report.metrics.map((m) => [m.key, m]));
  const blockers = report.findings
    .filter((f) => f.severity === "error" || f.sdkLimit === "upload")
    .reduce((sum, f) => sum + f.count, 0);

  let heavyCount = 0;
  let extremeCount = 0;
  for (const m of report.metrics) {
    const ev = evaluateAvatarMetric(m, report.platform, effectivePreset);
    if (effectivePreset === "practical") {
      if (ev.practicalLevel === "heavy") heavyCount++;
      else if (ev.practicalLevel === "extreme") extremeCount++;
    } else if (ev.tone === "bad") {
      extremeCount++;
    } else if (ev.tone === "warn") {
      heavyCount++;
    }
  }

  const tips: AvatarHealthTip[] = [];
  if (blockers > 0) {
    tips.push({
      id: "blockers",
      tone: "bad",
      title: `先修复 ${blockers} 处严重错误 / 上传阻断项`,
      detail: "下方「检查结果」已标出 Missing Script、丢失 Shader、Read/Write 或同步参数超预算，点击「在 Unity 中定位」可逐个处理。",
    });
  }

  const texBytes = metricMap.get("textureBytes")?.value ?? 0;
  if (report.platform === "pc" && texBytes > 180 * MB) {
    tips.push({
      id: "vram",
      tone: texBytes > 350 * MB ? "bad" : "warn",
      title: `纹理显存占用${texBytes > 350 * MB ? "过重" : "偏高"}（${Math.round(texBytes / MB)} MB）`,
      detail: "显存是多人房间卡顿与爆显存的首要元凶。建议把非面部/主服装的 4K 贴图 Max Size 降到 2048 或 1024，并开启 Crunch 压缩（质量 50–75），通常可立减一半显存。",
    });
  }

  const tris = metricMap.get("triangles")?.value ?? 0;
  if (report.platform === "pc" && tris > 250_000) {
    tips.push({
      id: "tris",
      tone: tris > 450_000 ? "bad" : "warn",
      title: `模型三角面${tris > 450_000 ? "过重" : "偏高"}（${tris.toLocaleString()} 面）`,
      detail: "建议检查是否保留了未隐藏的备用换装网格或高模饰品；可使用 Avatar Optimizer (AAO) 的 Remove Mesh By BlendShape / Merge Skinned Mesh 自动剔除被遮挡的素体面数。",
    });
  }

  const slots = metricMap.get("materialSlots")?.value ?? 0;
  if (report.platform === "pc" && slots > 36) {
    tips.push({
      id: "slots",
      tone: slots > 64 ? "bad" : "warn",
      title: `材质槽数量${slots > 64 ? "过重" : "偏多"}（${slots} 个）`,
      detail: "材质槽过多会显著增加渲染 Draw Call。可用 AAO 或 d4rkAvatarOptimizer 合并同 Shader 网格，并清理未使用的材质槽。",
    });
  }

  const pb = metricMap.get("physBones")?.value ?? 0;
  if (report.platform === "pc" && pb > 40) {
    tips.push({
      id: "physbones",
      tone: pb > 72 ? "bad" : "warn",
      title: `PhysBone 组件${pb > 72 ? "过重" : "偏多"}（${pb} 个）`,
      detail: "可将相邻裙摆、发束或饰品的动骨合并挂在同一个父级 PhysBone 根组件下，并用 Ignore Transforms 排除不动骨骼，能明显减轻 CPU 物理开销。",
    });
  }

  if (tips.length === 0) {
    tips.push({
      id: "healthy",
      tone: "ok",
      title: effectivePreset === "practical" ? "模型处于 PC 实战舒适区" : "各项核心指标表现良好",
      detail: effectivePreset === "practical"
        ? "无上传阻断项，显存、面数、材质槽与动骨均在日常社交推荐范围内（超过官方 70k 面在 PC 端属正常现象，可直接构建测试）。"
        : "核心指标均符合当前平台规范，可以放心构建并上传。",
    });
  }

  if (blockers > 0) {
    return {
      headline: `发现 ${blockers} 处严重问题需先处理`,
      tone: "bad",
      subtext: "存在会影响上传或显示异常的错误项，建议先按下方列表定位修复。",
      blockers,
      heavyCount,
      extremeCount,
      tips,
    };
  }
  if (extremeCount > 0) {
    return {
      headline: effectivePreset === "practical" ? `可上传，但有 ${extremeCount} 项性能过重` : `有 ${extremeCount} 项超出官方 Poor 上限`,
      tone: "bad",
      subtext: effectivePreset === "practical"
        ? "不会阻断 PC 上传，但建议优先优化下方标红的显存/面数/材质槽瓶颈。"
        : "若面向 PC 日常穿搭，可切换到「PC 实战」标准查看真正需要减负的瓶颈。",
      blockers,
      heavyCount,
      extremeCount,
      tips,
    };
  }
  if (heavyCount > 0) {
    return {
      headline: effectivePreset === "practical" ? `整体良好 · ${heavyCount} 项略偏重` : `存在 ${heavyCount} 项官方中等/较差指标`,
      tone: "warn",
      subtext: effectivePreset === "practical"
        ? "日常 PC 游玩完全可用，想进大房间更流畅可顺手按下方建议轻量化。"
        : "可按需优化，或切至「PC 实战」查看日常改模参考线。",
      blockers,
      heavyCount,
      extremeCount,
      tips,
    };
  }
  return {
    headline: effectivePreset === "practical" ? "PC 实战舒适 · 可直接构建" : "符合官方推荐标准",
    tone: "ok",
    subtext: "无上传阻断项，所有核心性能指标均在推荐区间内。",
    blockers,
    heavyCount,
    extremeCount,
    tips,
  };
}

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
