import { randomUUID } from "node:crypto";
import {
  AVATAR_EXPRESSION_LIMITS, AVATAR_METRICS, type AvatarExpressionMetric, type AvatarHealthFinding,
  type AvatarHealthMetric, type AvatarHealthReport, type AvatarMetric, type AvatarPlatform, type AvatarRank,
} from "../../../../packages/core/src/avatar-health";
import { AppError } from "../../../../packages/core/src/contracts";
import { avatarHealthCode } from "./avatar-health-code";
import { baseName, unityProjectGuard, type UnityMcp } from "./unity";

type FindingLabel = Pick<AvatarHealthFinding, "area" | "severity" | "sdkLimit" | "title" | "advice">;
type Locator = { instanceId: number; assetPath: string; path: string };
export type AvatarProbe = {
  report: AvatarHealthReport; projectPath: string; rootId: number; locators: Map<string, Locator>;
  buildTarget?: { session: string; identity: string };
};

const findings: Record<string, FindingLabel> = {
  descriptor_missing: { area: "rig", severity: "warning", title: "未找到 Avatar Descriptor", advice: "选择 Avatar 根物体或 Prefab，检查根物体上的 VRC Avatar Descriptor。" },
  missing_scripts: { area: "assets", severity: "error", title: "组件脚本丢失", advice: "定位后检查 Inspector 的 Missing Script，确认应补回的包或组件。" },
  shader_missing: { area: "assets", severity: "error", title: "Shader 丢失", advice: "核对材质使用的 Shader 和对应依赖包。" },
  shader_unsupported: { area: "assets", severity: "warning", title: "Shader 在编辑器当前环境中不可用", advice: "检查 Shader 的编译错误和目标平台支持。" },
  texture_large: { area: "assets", severity: "info", title: "存在 4K 或更大的纹理", advice: "可对照实际显示效果核对 Max Size 和平台压缩设置。" },
  duplicate_material: { area: "assets", severity: "info", title: "发现配置相同的材质组", advice: "核对引用和动画用途后，考虑共用材质。" },
  empty_material: { area: "assets", severity: "warning", title: "渲染器有空材质槽", advice: "检查对应子网格是否缺少材质。" },
  mesh_missing: { area: "assets", severity: "warning", title: "渲染器未引用网格", advice: "核对 Mesh Filter 或 Skinned Mesh Renderer 上的网格引用。" },
  mesh_unreadable: { area: "assets", severity: "warning", title: "网格未启用 Read/Write", advice: "在模型导入设置中核对 Read/Write，并查看 SDK 的上传前检查。" },
  mesh_upload_read_write: { area: "assets", severity: "error", sdkLimit: "upload", title: "导入模型的网格未启用 Read/Write", advice: "在模型导入设置中开启 Read/Write，应用设置后用 SDK Builder 复核。" },
  bone_empty: { area: "rig", severity: "warning", title: "蒙皮骨骼引用为空", advice: "检查换装后是否遗漏了骨骼绑定。" },
  bone_outside: { area: "rig", severity: "warning", title: "蒙皮骨骼引用指向 Avatar 外部", advice: "确认衣物使用自身 Avatar 的骨架，并在动作或试穿中检查变形。" },
  bindpose_mismatch: { area: "rig", severity: "warning", title: "蒙皮骨骼数与绑定姿势数不一致", advice: "复核衣物网格和绑定骨架，尤其是骨架合并后的变形。" },
  playable_controller_missing: { area: "animation", severity: "warning", title: "自定义 Playable Layer 缺少控制器", advice: "在 Avatar Descriptor 的 Playable Layers 栏检查对应层。" },
  animator_parameter_conflict: { area: "animation", severity: "warning", title: "动画控制器中同名参数类型冲突", advice: "核对 Avatar 的 Playable Layers 中同名参数的类型。" },
  expression_type_conflict: { area: "expressions", severity: "warning", title: "表达式与动画参数类型不一致", advice: "核对表达式参数表和相应 Animator Controller 的类型。" },
  expression_parameter_duplicate: { area: "expressions", severity: "warning", title: "表达式参数表有重名", advice: "确认同名条目是否可以合并或改名，并同步更新引用。" },
  expression_budget: { area: "expressions", severity: "error", sdkLimit: "upload", title: "同步表达式参数超出 SDK 预算", advice: "检查同步选项和参数位宽，优先处理无需同步的参数。" },
  expression_parameter_count: { area: "expressions", severity: "error", sdkLimit: "upload", title: "自定义表达式参数总数超出上限", advice: "清理未使用的自定义参数，再用 SDK Builder 核对合并后的参数数量。" },
  expression_menu_missing: { area: "expressions", severity: "warning", title: "已启用自定义表达式，缺少菜单引用", advice: "核对 Descriptor 的 Expressions 菜单设置。" },
  expression_parameters_missing: { area: "expressions", severity: "warning", title: "已启用自定义表达式，缺少参数表", advice: "核对 Descriptor 的 Expression Parameters 设置。" },
  menu_cycle: { area: "expressions", severity: "warning", title: "表达式子菜单循环引用", advice: "检查子菜单链接是否绕回上级。" },
  menu_capacity: { area: "expressions", severity: "warning", sdkLimit: "menu", title: "表达式菜单页超出 SDK 控件上限", advice: "把超出的控件移到另一个子菜单，或在构建后核对分页结果。" },
  menu_duplicate: { area: "expressions", severity: "info", title: "同页菜单控件重名", advice: "检查同名控件会不会让实际使用时难以区分。" },
  menu_submenu_missing: { area: "expressions", severity: "warning", title: "表达式子菜单引用为空", advice: "给对应的 Sub Menu 控件指定菜单资产。" },
  ma_animator_missing: { area: "modular", severity: "warning", title: "MA Merge Animator 缺少控制器", advice: "检查 Animator 字段和对应的安装组件。" },
  ma_armature_missing: { area: "modular", severity: "warning", title: "MA Merge Armature 无法解析目标", advice: "检查 Merge Target 是否指向 Avatar 骨架中的对应骨骼。" },
  ma_armature_invalid: { area: "modular", severity: "warning", title: "MA 骨架合并目标位于不适用的层级", advice: "核对目标是否位于 Avatar 自身的骨架上，再检查衣物变形。" },
  ma_menu_missing: { area: "modular", severity: "info", title: "MA Menu Installer 暂无菜单来源", advice: "检查 Menu to Install，或核对同物体上的 MA Menu Item、MA Menu Group。" },
};

const grades: AvatarRank[] = ["excellent", "good", "medium", "poor", "veryPoor"];
const limits: Record<AvatarPlatform, Partial<Record<AvatarMetric, readonly [number, number, number, number]>>> = {
  pc: {
    triangles: [32000, 70000, 70000, 70000], materialSlots: [4, 8, 16, 32], physBones: [4, 8, 16, 32],
    bones: [75, 150, 256, 400], skinnedMeshes: [1, 2, 8, 16], basicMeshes: [4, 8, 16, 24],
    animators: [1, 4, 16, 32], particles: [0, 4, 8, 16], physBoneColliders: [4, 8, 16, 32],
  },
  mobile: {
    triangles: [7500, 10000, 15000, 20000], materialSlots: [1, 1, 2, 4], physBones: [0, 4, 6, 8],
    bones: [75, 90, 150, 150], skinnedMeshes: [1, 1, 2, 2], basicMeshes: [1, 1, 2, 2],
    animators: [1, 1, 1, 2], particles: [0, 0, 0, 2], physBoneColliders: [0, 4, 8, 16],
  },
};

function invalid(): never {
  throw new AppError("UPSTREAM_ERROR", "Unity 返回了不完整或无法识别的诊断报告，请重新检查。", 502);
}

function decode(value: string | undefined): string {
  if (typeof value !== "string" || value.length > 6000) invalid();
  const buffer = Buffer.from(value, "base64");
  if (buffer.toString("base64") !== value) invalid();
  return buffer.toString("utf8");
}

function integer(value: string | undefined, signed = false): number {
  if (value === undefined || !/^-?\d+$/.test(value)) invalid();
  const n = Number(value);
  if (!Number.isSafeInteger(n) || (!signed && n < 0) || (signed && Math.abs(n) > 2147483648)) invalid();
  return n;
}

function metricValue(key: AvatarMetric, value: number, platform: AvatarPlatform): AvatarHealthMetric {
  const thresholds = limits[platform][key];
  if (!thresholds) return { key, value };
  const rank = grades[thresholds.findIndex((limit) => value <= limit)] ?? "veryPoor";
  const referenceLimit = thresholds[3];
  // VRChat strips limited components when mobile avatars exceed these counts.
  const mobileComponent = platform === "mobile" && (key === "physBones" || key === "physBoneColliders");
  return { key, value, rank, referenceLimit, ...(mobileComponent ? { runtimeLimit: referenceLimit } : {}) };
}

function validAssetPath(path: string): boolean {
  return /^(Assets|Packages)\/.+/.test(path) && !/[\x00-\x1f\\]/.test(path)
    && !path.split("/").some((part) => !part || part === "." || part === "..");
}

export function parseAvatarHealth(raw: string, platform: AvatarPlatform): AvatarProbe {
  if (raw.length > 512 * 1024) invalid();
  const lines = raw.trim().split(/\r?\n/);
  if (lines.shift() !== "AV_HEALTH_1") invalid();
  const measures = new Map<AvatarMetric, number>();
  const expressionUsage: Partial<Record<AvatarExpressionMetric, number>> = {};
  const counts = new Map<string, number>();
  const examples = new Map<string, AvatarHealthFinding["examples"]>();
  const locators = new Map<string, Locator>();
  let header: string[] | undefined;
  let buildTarget: AvatarProbe["buildTarget"];
  for (const line of lines) {
    const row = line.split("|");
    const key = row[1];
    switch (row[0]) {
      case "B":
        if (buildTarget || row.length !== 3 || !/^[0-9a-f]{32}$/.test(key) ||
          !/^GlobalObjectId_V1-2-[0-9a-f]{32}-\d{1,20}-\d{1,20}$/.test(row[2]!)) invalid();
        buildTarget = { session: key!, identity: row[2]! };
        break;
      case "M":
        if (row.length !== 3) invalid();
        if (Object.hasOwn(AVATAR_EXPRESSION_LIMITS, key)) {
          const expressionKey = key as AvatarExpressionMetric;
          if (Object.hasOwn(expressionUsage, expressionKey)) invalid();
          expressionUsage[expressionKey] = integer(row[2]);
          break;
        }
        if (!(AVATAR_METRICS as readonly string[]).includes(key) || measures.has(key as AvatarMetric)) invalid();
        measures.set(key as AvatarMetric, integer(row[2]));
        break;
      case "C":
        if (row.length !== 3 || !Object.hasOwn(findings, key) || counts.has(key)) invalid();
        counts.set(key, integer(row[2]));
        break;
      case "I": {
        if (row.length !== 6 || !Object.hasOwn(findings, key)) invalid();
        const list = examples.get(key) ?? [];
        if (list.length >= 5) invalid();
        const path = decode(row[3]);
        const detail = decode(row[2]);
        const assetPath = decode(row[4]);
        const instanceId = integer(row[5], true);
        let locator: string | undefined;
        if (instanceId || validAssetPath(assetPath)) {
          locator = String(locators.size);
          locators.set(locator, { instanceId, assetPath, path });
        }
        list.push({ detail, path, ...(locator === undefined ? {} : { locator }) });
        examples.set(key, list);
        break;
      }
      case "R":
        if (header || row.length !== 9) invalid();
        header = row;
        break;
      default: invalid();
    }
  }
  if (!header || measures.size !== AVATAR_METRICS.length || [...examples.keys()].some((key) => !counts.has(key))) invalid();
  const avatarName = decode(header[1]), projectPath = decode(header[2]), location = decode(header[3]);
  const rootId = integer(header[4], true);
  const editorPlatform = header[7];
  if (!avatarName || !rootId || !/^(?:[a-z]:[\\/]|\/|\\\\)/i.test(projectPath) || /[\x00-\x1f]/.test(projectPath)
    || !["0", "1"].includes(header[5]) || !["0", "1"].includes(header[6])
    || (editorPlatform !== "pc" && editorPlatform !== "mobile" && editorPlatform !== "other")) invalid();
  const normalizedGrade = header[8].toLowerCase();
  const sdkRank = editorPlatform === platform ? grades.find((grade) => grade.toLowerCase() === normalizedGrade) : undefined;
  const ordered = [...counts].map(([key, count]): AvatarHealthFinding => ({
    key, ...findings[key], count, examples: examples.get(key) ?? [],
  })).sort((a, b) => ["error", "warning", "info"].indexOf(a.severity) - ["error", "warning", "info"].indexOf(b.severity));

  return { projectPath, rootId, locators, buildTarget, report: {
    id: randomUUID(), checkedAt: new Date().toISOString(), avatarName, projectName: baseName(projectPath), location,
    platform, editorPlatform, hasDescriptor: header[5] === "1", limited: header[6] === "1",
    canBuildLocally: !!buildTarget,
    ...(sdkRank ? { sdkRank } : {}),
    metrics: AVATAR_METRICS.map((key) => metricValue(key, measures.get(key)!, platform)),
    ...(Object.keys(expressionUsage).length ? { expressionUsage } : {}), findings: ordered,
  } };
}

export async function diagnoseAvatar(unity: Pick<UnityMcp, "connect" | "csharp">, platform: AvatarPlatform): Promise<AvatarProbe> {
  try { await unity.connect(); }
  catch { throw new AppError("UPSTREAM_ERROR", "连不上 Unity。请打开编辑器并确认 MCP for Unity 已连接。", 503); }
  let raw: string;
  try { raw = (await unity.csharp(avatarHealthCode(platform))).trim(); }
  catch { throw new AppError("UPSTREAM_ERROR", "Unity 无法执行诊断。请确认当前编辑器的 MCP for Unity 支持并启用了 Execute Code。", 502); }
  if (raw === "AV_HEALTH_EMPTY") throw new AppError("INVALID_INPUT", "请在 Unity 的 Hierarchy 中选中 Avatar，或在 Project 中选中 Avatar Prefab。", 400);
  if (raw === "AV_HEALTH_CHOOSE") throw new AppError("INVALID_INPUT", "场景中有多个 Avatar，请在 Unity 中选中要检查的对象。", 400);
  if (raw === "AV_HEALTH_BUSY") throw new AppError("CONFLICT", "请退出 Play Mode，并等 Unity 编译或导入完成后再诊断。", 409);
  if (raw === "AV_HEALTH_TOO_LARGE") throw new AppError("INVALID_INPUT", "所选层级太大。请直接选中单个 Avatar 后重试。", 413);
  return parseAvatarHealth(raw, platform);
}

export async function locateAvatarFinding(unity: Pick<UnityMcp, "csharp">, probe: AvatarProbe, key: string): Promise<void> {
  const target = probe.locators.get(key);
  if (!target) throw new AppError("NOT_FOUND", "诊断定位记录已过期，请重新检查。", 404);
  const encodedPath = Buffer.from(target.path, "utf8").toString("base64");
  const encodedAsset = Buffer.from(target.assetPath, "utf8").toString("base64");
  const body = target.instanceId ? [
    "var root = UnityEditor.EditorUtility.InstanceIDToObject(" + probe.rootId + ") as UnityEngine.GameObject;",
    "var obj = UnityEditor.EditorUtility.InstanceIDToObject(" + target.instanceId + ") as UnityEngine.GameObject;",
    'if (root == null || obj == null || (root != obj && !obj.transform.IsChildOf(root.transform))) return "NOT_FOUND";',
    'var path = root == obj ? root.name : root.name + "/" + UnityEditor.AnimationUtility.CalculateTransformPath(obj.transform, root.transform);',
    'if (path != System.Text.Encoding.UTF8.GetString(System.Convert.FromBase64String("' + encodedPath + '"))) return "NOT_FOUND";',
  ] : [
    'var path = System.Text.Encoding.UTF8.GetString(System.Convert.FromBase64String("' + encodedAsset + '"));',
    'var obj = UnityEditor.AssetDatabase.LoadMainAssetAtPath(path); if (obj == null) return "NOT_FOUND";',
  ];
  const result = await unity.csharp([
    ...unityProjectGuard(probe.projectPath),
    ...body,
    'UnityEditor.Selection.activeObject = obj; UnityEditor.EditorGUIUtility.PingObject(obj); return "OK";',
  ].join("\n")).catch(() => null);
  if (result?.trim() !== "OK") throw new AppError("NOT_FOUND", "定位失败。请确认当前 Unity 工程与诊断报告匹配，或重新检查。", 404);
}
