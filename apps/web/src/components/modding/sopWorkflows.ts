import type { AgentSkill } from "../../types";

export type SopLocale = "zh-CN" | "en-US" | "ja-JP";

export interface ModdingSopWorkflowDef {
  id: string;
  icon: string;
  skillIds: string[];
  label: Record<SopLocale, string>;
  desc: Record<SopLocale, string>;
  prompt: Record<SopLocale, string>;
}

export interface ResolvedSopWorkflow {
  id: string;
  icon: string;
  skillIds: string[];
  matchedSkills: AgentSkill[];
  label: string;
  desc: string;
  prompt: string;
}

export const MODDING_SOP_WORKFLOWS: ModdingSopWorkflowDef[] = [
  {
    id: "ma-outfit-align",
    icon: "👗",
    skillIds: ["modular-avatar", "vrc-outfit-fitting-clipping"],
    label: {
      "zh-CN": "MA 换装对齐",
      "en-US": "MA Outfit Align",
      "ja-JP": "MA 衣装フィット",
    },
    desc: {
      "zh-CN": "检查素体与衣服骨骼缩放、配置 MergeArmature / ShapeChanger / MeshCutter 防穿模并统一 Anchor Override",
      "en-US": "Verify avatar/outfit armature scale, set up MergeArmature, ShapeChanger/MeshCutter anti-clipping, and unify Anchor Override",
      "ja-JP": "素体・衣装のボーン倍率確認、MergeArmature・ShapeChanger/MeshCutter 貫通対策、Anchor Override 統一を実行",
    },
    prompt: {
      "zh-CN":
        "请按 Modular Avatar 非破坏性穿衣 SOP 检查当前场景中的 Avatar 与待穿戴服装：\n1. 先检查场景激活模型并做好场景级隐藏备份；\n2. 核对服装根对象与 Armature 缩放、`MergeArmature` 目标与前缀/后缀；\n3. 配置防穿模（`ShapeChanger` 素体 Shrink 或 `MeshCutter`）并统一 `ModularAvatarMeshSettings`（Anchor Override / Bounds）；\n4. 如需写入先说明改动方案，完成后输出结构化变更日志与回滚步骤。",
      "en-US":
        "Follow the Modular Avatar non-destructive outfit fitting SOP for the active avatar and target outfit:\n1. Inspect the active scene avatar and create a hidden scene backup before writes;\n2. Verify root/Armature scale, `MergeArmature` target, and prefix/suffix;\n3. Configure anti-clipping (`ShapeChanger` shrink or `MeshCutter`) and unify `ModularAvatarMeshSettings` (Anchor Override / Bounds);\n4. Summarize the plan before writing and output a structured post-write changelog with rollback steps.",
      "ja-JP":
        "Modular Avatar の非破壊着せ替え SOP に従って、現在のシーンの Avatar と衣装を確認・調整してください：\n1. アクティブな Avatar を確認し、書き込み前にシーン内の非表示バックアップを作成；\n2. 衣装ルートと Armature のスケール、`MergeArmature` のターゲットと prefix/suffix を確認；\n3. 貫通対策（`ShapeChanger` / `MeshCutter`）と `ModularAvatarMeshSettings`（Anchor Override / Bounds）を統一；\n4. 変更前に手順を提示し、完了後は構造化変更ログとロールバック手順を出力してください。",
    },
  },
  {
    id: "liltoon-batch-fix",
    icon: "🎨",
    skillIds: ["liltoon-shader-setup"],
    label: {
      "zh-CN": "lilToon 材质修复",
      "en-US": "lilToon Batch Fix",
      "ja-JP": "lilToon 材質修正",
    },
    desc: {
      "zh-CN": "批量排查粉红丢失着色器、半透明渲染队列穿帮、sRGB 贴图错误与头身明暗色差",
      "en-US": "Batch-fix pink/missing shaders, transparent render-queue sorting, sRGB texture flags, and head-body lighting mismatches",
      "ja-JP": "ピンク化シェーダー、半透明描画順、sRGB 設定ミス、頭と体の明暗差を一括診断・修正",
    },
    prompt: {
      "zh-CN":
        "请按 lilToon 材质排查 SOP 对当前 Avatar 执行材质体检与批量修复：\n1. 检查并列出所有粉红/缺失 Shader、半透明 RenderQueue 冲突、法线/遮罩误开 sRGB 以及头身 Anchor Override 不一致项；\n2. 给出最小改动修复清单，写入前先做场景级隐藏备份；\n3. 批量修复后核验效果并输出结构化变更日志。",
      "en-US":
        "Run the lilToon material audit and batch-fix SOP on the active avatar:\n1. Detect pink/missing shaders, transparent RenderQueue conflicts, wrong sRGB flags on normal/mask maps, and inconsistent Anchor Overrides;\n2. Present a minimal fix plan and create a hidden scene backup before writing;\n3. Apply the batch fixes, verify results, and output a structured changelog.",
      "ja-JP":
        "lilToon マテリアル診断 SOP に従って現在の Avatar を点検・一括修正してください：\n1. ピンク化/欠損シェーダー、半透明 RenderQueue 競合、法線/マスクの sRGB 誤設定、Anchor Override 不一致を一覧化；\n2. 最小変更の修正案を提示し、書き込み前にシーン内バックアップを作成；\n3. 一括修正後に結果を検証し、構造化変更ログを出力してください。",
    },
  },
  {
    id: "physbone-perf-downgrade",
    icon: "⚡",
    skillIds: ["vrc-physbone-optimize"],
    label: {
      "zh-CN": "PhysBone / 性能降级",
      "en-US": "PhysBone & Perf",
      "ja-JP": "PhysBone / 軽量化",
    },
    desc: {
      "zh-CN": "体检 PhysBone 链数、面数、材质槽与 VRAM，结合 AAO 制定降级到 Good / Medium 的非破坏方案",
      "en-US": "Audit PhysBones, polygons, material slots, and VRAM, then build a non-destructive AAO downgrade plan toward Good/Medium",
      "ja-JP": "PhysBone・ポリゴン・マテリアル・VRAM を診断し、AAO で Good / Medium 目標の軽量化案を作成",
    },
    prompt: {
      "zh-CN":
        "请按 VRChat 性能优化 SOP 对当前 Avatar 做全面性能体检并制定降级方案：\n1. 统计 PhysBone 组件数、Affected Transforms、Collider、三角面数、材质槽和贴图 VRAM，标出触发 Poor / Very Poor 的瓶颈项；\n2. 结合合并冗余 PhysBone、AAO（Trace And Optimize / Merge Skinned Mesh）与贴图 MaxSize/Crunch 压缩给出分级优化方案；\n3. 若目标评级不明确先向我确认，写入前做好场景备份，完成后输出优化前后对比与变更日志。",
      "en-US":
        "Run the VRChat performance optimization SOP on the active avatar:\n1. Audit PhysBone components, Affected Transforms, Colliders, polygons, material slots, and texture VRAM, highlighting Poor/Very Poor bottlenecks;\n2. Propose a tiered non-destructive plan using PhysBone consolidation, AAO (Trace And Optimize / Merge Skinned Mesh), and texture MaxSize/Crunch settings;\n3. Ask me to confirm the target rank if needed, create a scene backup before writes, and report before/after metrics with a changelog.",
      "ja-JP":
        "VRChat パフォーマンス最適化 SOP に従って現在の Avatar を診断・軽量化してください：\n1. PhysBone 数・Affected Transforms・Collider・ポリゴン数・マテリアル枠・VRAM を集計し、Poor / Very Poor 要因を特定；\n2. 冗長 PhysBone 統合、AAO（Trace And Optimize / Merge Skinned Mesh）、テクスチャ MaxSize/Crunch 圧縮の段階案を提示；\n3. 目標ランクが未指定なら確認し、書き込み前にバックアップを作成した上で前後比較と変更ログを出力してください。",
    },
  },
  {
    id: "expression-menu-gen",
    icon: "😊",
    skillIds: ["vrc-expressions-fx"],
    label: {
      "zh-CN": "表情菜单生成",
      "en-US": "Expression Menu",
      "ja-JP": "表情メニュー作成",
    },
    desc: {
      "zh-CN": "扫描 Body BlendShape 与现有 FX / Write Defaults / 参数预算，生成非破坏性 MA 表情菜单",
      "en-US": "Inspect Body BlendShapes, FX Write Defaults, and 256-bit parameter budget to generate a non-destructive MA expression menu",
      "ja-JP": "Body BlendShape・FX の Write Defaults・256-bit パラメータ予算を確認し、非破壊 MA 表情メニューを作成",
    },
    prompt: {
      "zh-CN":
        "请按 VRChat 表情与 FX 菜单 SOP 为当前 Avatar 规划并生成非破坏性表情/开关菜单：\n1. 扫描 Body 常用表情 BlendShape 以及现有 FX 控制器的 Write Defaults 规范与 256-bit 同步参数剩余预算；\n2. 若我未指定具体表情或开关清单，先用提问卡让我勾选需要加入菜单的项目；\n3. 写入前做好场景备份，优先使用 Modular Avatar（`MenuInstaller` + `MergeAnimator` 并勾选 `matchAvatarWriteDefaults`）挂载，完成后输出变更日志。",
      "en-US":
        "Follow the VRChat Expressions & FX SOP to plan and build a non-destructive expression/toggle menu for the active avatar:\n1. Inspect Body expression BlendShapes, existing FX Write Defaults convention, and remaining 256-bit parameter budget;\n2. If I have not specified exact expressions or toggles, ask me to choose them via an interactive question card;\n3. Back up the scene avatar before writes, prefer Modular Avatar (`MenuInstaller` + `MergeAnimator` with `matchAvatarWriteDefaults`), and output a structured changelog.",
      "ja-JP":
        "VRChat 表情・FX メニュー SOP に従って、現在の Avatar 向けに非破壊の表情/トグルメニューを作成してください：\n1. Body の表情 BlendShape、既存 FX の Write Defaults 方針、256-bit パラメータ残量を確認；\n2. 具体的な表情やトグルが未指定の場合は、質問カードで対象を選択させてください；\n3. 書き込み前にシーンバックアップを作成し、Modular Avatar（`MenuInstaller` + `MergeAnimator`・`matchAvatarWriteDefaults` 有効）で組み込み、変更ログを出力してください。",
    },
  },
];

function normalizeSopLocale(locale: string): SopLocale {
  if (locale === "en-US" || locale === "ja-JP" || locale === "zh-CN") {
    return locale;
  }
  if (locale.startsWith("ja")) return "ja-JP";
  if (locale.startsWith("en")) return "en-US";
  return "zh-CN";
}

export function resolveSopWorkflows(skills: AgentSkill[], locale: string): ResolvedSopWorkflow[] {
  const loc = normalizeSopLocale(locale);
  const byId = new Map(skills.map((s) => [s.id, s]));
  return MODDING_SOP_WORKFLOWS.map((def) => {
    const matchedSkills = def.skillIds
      .map((id) => byId.get(id))
      .filter((s): s is AgentSkill => Boolean(s));
    const resolvedIds =
      matchedSkills.length > 0 ? matchedSkills.map((s) => s.id) : def.skillIds;
    return {
      id: def.id,
      icon: def.icon,
      skillIds: resolvedIds,
      matchedSkills,
      label: def.label[loc],
      desc: def.desc[loc],
      prompt: def.prompt[loc],
    };
  });
}

const ALL_SOP_PROMPTS = new Set(
  MODDING_SOP_WORKFLOWS.flatMap((w) => Object.values(w.prompt).map((p) => p.trim())),
);

export function isSopTemplateText(text: string): boolean {
  return ALL_SOP_PROMPTS.has(text.trim());
}
