use av_core::error::{AppError, AppResult};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentSkill {
    pub id: String,
    pub name: String,
    pub category: String,
    pub summary: String,
    pub triggers: Vec<String>,
    pub builtin: bool,
    pub content: String,
}

pub fn skills_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("agent-skills")
}

pub fn sanitize_skill_id(raw: &str) -> String {
    raw.trim()
        .to_ascii_lowercase()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .take(48)
        .collect()
}

pub fn builtin_skills() -> Vec<AgentSkill> {
    vec![
        AgentSkill {
            id: "modular-avatar".to_string(),
            name: "Modular Avatar (NDMF) 非破坏性穿衣与合并指南".to_string(),
            category: "穿衣与合并".to_string(),
            summary: "使用 Modular Avatar 组件非破坏性穿衣、合并骨骼、挂菜单、防穿模与排查常见故障。".to_string(),
            triggers: vec![
                "modular avatar",
                "ma",
                "穿衣",
                "合并骨骼",
                "merge armature",
                "object toggle",
                "mesh cutter",
                "shape changer",
                "menu installer",
                "ndmf",
                "穿模",
            ]
            .into_iter()
            .map(String::from)
            .collect(),
            builtin: true,
            content: r#"## Modular Avatar 核心组件（`nadena.dev.modular_avatar.core`）

1. **`ModularAvatarMergeArmature`**：将衣服 `Armature` 非破坏性合并到素体骨骼。
   - 核对 `mergeTarget` 是否指向素体根 `Armature`（通常为 `Reference -> Armature`）。
   - 若衣服骨骼带额外前缀/后缀，正确填写 `prefix` / `suffix`，并按需设置 `locked`（锁定位置模式）。
   - 合并后位置/缩放异常：先核对衣服根对象与 `Armature` 的 `Transform.localScale` 是否与素体一致（多为 `(1,1,1)` 或统一 `0.01/100` 换算）。
2. **`ModularAvatarMenuInstaller` + `ModularAvatarMenuItem`**：自动将换装/表情菜单挂入根 Expression Menu，避免破坏原始 Menu 资产。
3. **`ModularAvatarMergeAnimator`**：合并衣服/插件的 `FX` / `Gesture` / `Action` 控制器。
   - 务必勾选 **`matchAvatarWriteDefaults`**，自动对齐素体主 FX 的 Write Defaults，避免表情卡死或开关失效。
   - `layerType` 与 `pathMode`（`Relative` / `Absolute`）要与动画曲线路径一致。
4. **`ModularAvatarParameters`**：声明同步参数并检查重名与 256-bit 同步预算溢出。
5. **`ModularAvatarObjectToggle`**：配合 `ModularAvatarMenuItem` 一键控制衣服/配饰显隐，无需手写 Animator 层与 1 帧动画。
6. **`ModularAvatarMeshCutter` + `ModularAvatarShapeChanger`**：非破坏性防穿模双件套。
   - `ShapeChanger`：穿衣时自动拉高素体 `Shrink` / 压胸 / 收腰 BlendShape 至 `100`（`Set` 或 `Delete` 模式，比直接改 Body BlendShape 更干净，脱衣自动复原）。
   - `MeshCutter`：用遮罩或区域在构建时裁切被衣料完全覆盖的素体面片，既防穿模又减面。
7. **`ModularAvatarBlendshapeSync`**：把衣服上的体型/胸部 BlendShape 同步到素体 `Body`，调素体体型时衣服自动跟随。
8. **`ModularAvatarBoneProxy`**：将耳环、发饰、尾巴、道具挂到 `Head`、`Chest`、`Hand` 等单骨骼节点，无需整套 `Armature`。
9. **`ModularAvatarVisibleHeadAccessory`**：标记头饰/刘海配件在第一人称视角可见。
10. **`ModularAvatarMeshSettings`**：在 Avatar 根部或衣服上统一 `Probe Anchor`（`Anchor Override`，推荐 `Chest` 或 `Hips`）和 `Root Bone` / `Bounds`，彻底消除头身/衣服明暗色差与视角边缘闪烁消失。
11. **`ModularAvatarScaleAdjuster`**：安全微调单骨骼比例而不污染子骨骼非均匀缩放。

## 常见穿衣故障排查清单

- **衣服悬浮 / 不跟动**：`MergeArmature` 缺失、`mergeTarget` 为空，或衣服骨骼命名与素体不匹配且未配 `prefix`/`suffix`。
- **缩放翻倍 / 衣服巨大或极小**：衣服根或 `Armature` 与素体 `localScale` 不一致，或父子层级多了一层非 1 缩放节点。
- **穿模**：未挂 `ShapeChanger` 拉高素体 Shrink，或未用 `MeshCutter` 裁切遮挡面片；动骨穿模则检查衣服/素体 `PhysBone Collider` 半径与挂载。
- **头身 / 衣服明暗色差**：各 `SkinnedMeshRenderer` 的 `Anchor Override` 不一致；优先用 `unity_fix_materials(unify_anchor_override)` 或 `unity_setup_modular_avatar(mesh_settings)` 统一。
- **多套衣服 PhysBone 叠加超限**：同时激活多套未穿戴衣服会叠加 PhysBone；用 `Object Toggle` 按套装关闭未穿衣服物体。"#.to_string(),
        },
        AgentSkill {
            id: "vrc-physbone-optimize".to_string(),
            name: "VRChat Avatar 性能评级与 PhysBone 优化".to_string(),
            category: "性能优化".to_string(),
            summary: "排查 PhysBone 超限、BlendShape 膨胀、VRAM 爆满与 Very Poor 性能问题，结合 AAO 优化。".to_string(),
            triggers: vec![
                "physbone",
                "动骨",
                "性能",
                "优化",
                "超限",
                "64",
                "blendshape",
                "aao",
                "avatar optimizer",
                "vram",
                "显存",
                "上传失败",
                "very poor",
            ]
            .into_iter()
            .map(String::from)
            .collect(),
            builtin: true,
            content: r#"## VRChat Performance Rank 与常见硬性阈值

- **PhysBone Components**：PC 超过 32 即为 `Very Poor`，常见改模检查将 **64 链** 作为高风险告警阈值；Quest 上限更严（Poor 最多 8，硬限制阻断上传）。
- **Affected Transforms**：单 Avatar 受 PhysBone 影响的骨骼总数过高会严重拖慢 CPU（PC > 256 为 `Very Poor`）。
- **PhysBone Colliders**：PC > 32 为 `Very Poor`；尽量共用手/头/胸碰撞体，剔除多余小球体。
- **SkinnedMeshRenderer / Material Slots**：PC `Material Slots` > 32、`SkinnedMeshRenderer` > 16 均为 `Very Poor`。
- **Polygons**：PC > 70,000 三角面为 `Very Poor`（日常社交建议控制在 35k–70k）；Quest > 20,000 为 `Very Poor`。
- **Texture Memory (VRAM)**：PC > 150 MB 为 `Very Poor`（Quest 建议 ≤ 40 MB）；上传前优先检查 4K 未压缩贴图。

## PhysBone 数量超标修复策略

1. **合并同链与冗余 PhysBone**：例如左右碎发或同组裙摆，改用父节点 `Multi-Child` 模式或 `Ignore Transforms`，减少独立组件数量。
2. **清理重复挂载**：多套衣服共用的头发/耳朵/配饰不要重复复制 `VRCPhysBone`。
3. **按套装开关**：用 Modular Avatar `Object Toggle` 或菜单控制未穿戴衣服根对象为 Inactive，使对应 PhysBone 不参与实时解算。
4. **剔除无用 Collider**：删除作用重叠、半径过小或永不接触的 `VRCPhysBoneCollider`。

## Avatar Optimizer (AAO, `com.anatawa12.avatar-optimizer`)

- **`AAO Trace And Optimize`**：挂载在 Avatar 根部，构建时自动删除未引用骨骼、合并可合并网格、冻结静态 BlendShape、清理无用组件。
- **`AAO Merge Skinned Mesh`**：将多个衣服/素体 `SkinnedMeshRenderer` 合并为一个，显著降低 DrawCall 与 Material 切换开销。
- **`AAO Remove Mesh By BlendShape`**：构建时按指定 BlendShape（如 Shrink）永久剔除被遮挡三角面。
- **`AAO Freeze BlendShape`**：将不再变化的体型微调 BlendShape 烘焙固定，释放内存与顶点计算开销。

## BlendShape 冗余与贴图 / VRAM 优化

- **BlendShape 膨胀**：部分衣服导入时复制了 `Body` 全套数百个表情 BlendShape，但自身并未产生形变；通过 AAO 清理或工具删去零位移 shape。
- **贴图与 VRAM**：
  - 将法线、遮罩、小饰品贴图 `Max Size` 从 `2048` / `4096` 降至 `1024` 或 `512`。
  - 开启 **Crunch Compression**（品质 50–80）并保留合理的 **MipMaps**。
  - 清理场景残留的布光/渲染辅助物体（如 `PCSS` 占位球、光照 `Marker`、临时 `Camera`），防止误打包上传。"#.to_string(),
        },
        AgentSkill {
            id: "liltoon-shader-setup".to_string(),
            name: "lilToon 着色器与材质排查指南".to_string(),
            category: "材质与着色器".to_string(),
            summary: "修复粉红材质、半透明排序穿帮、sRGB 贴图错误与头身明暗色差，规范 lilToon 属性。".to_string(),
            triggers: vec![
                "liltoon",
                "shader",
                "材质",
                "粉红",
                "pink",
                "透明",
                "轮廓线",
                "outline",
                "阴影",
                "emission",
                "发光",
                "pcss",
                "poiyomi",
                "贴图",
            ]
            .into_iter()
            .map(String::from)
            .collect(),
            builtin: true,
            content: r#"## 粉红材质（Missing Shader）诊断与恢复

- 现象：材质显示亮粉红色，Inspector 中 Shader 为 `Hidden/InternalErrorShader` 或丢失引用。
- 常见原因：工程未安装 `lilToon`（或版本过低）、从 `Poiyomi` / 其他着色器迁移后未重绑、GUID 冲突。
- 恢复方案：确认 VCC/VPM 已安装 `lilToon`，将材质切回 **`lilToon`** 或对应变体：
  - 不透明默认：`lilToon`
  - 半透明（丝袜/玻璃/纱裙）：`Hidden/lilToonTransparent`
  - 镂空（蕾丝/睫毛/碎发）：`Hidden/lilToonCutout`
  - 描边：`Hidden/lilToonOutline`
  - 毛发 / 宝石：`Hidden/lilToonFur`、`Hidden/lilToonGem`

## 常用 lilToon 材质属性名

- `_MainTex`：主漫反射贴图；`_Color`：主色调叠加。
- `_BumpMap`：法线贴图（Importer 需设为 `Normal map`）。
- `_ShadowColor`：第一阴影色。
- `_OutlineWidth`：轮廓线宽度（若脸部/发丝描边过粗或穿帮，优先调小或改用 Outline Mask）。
- `_EmissionMap`：自发光贴图（需同时开启 Emission 功能开关）。
- `_Cull`：剔除模式（`Off` 双面 / `Back` 背面剔除 / `Front` 正面剔除）。
- `_ZWrite`：深度写入（半透明排序异常时重点检查）。
- `_RenderQueue`：渲染队列（通常 Opaque `2000`、Cutout `2450`、Transparent `3000`）。

## 高频材质问题排查

1. **蕾丝 / 丝袜 / 头发半透明排序穿帮**：
   - 能用 **Cutout**（`Alpha Clip`）的蕾丝/发梢优先用 Cutout，避免深度错乱。
   - 必须用 **Transparent** 时，按“内层 → 外层”微调 `RenderQueue`（如 `2990` / `3000` / `3010`），并酌情开启 `ZWrite` 或 `TwoPass` 变体。
2. **sRGB 勾选错误**：法线贴图、Metallic/Roughness、遮罩（Mask）等数据贴图 **必须取消勾选 sRGB**，否则高光发灰、阴影异常或轮廓线错位。
3. **头身 / 衣服明暗色差**：
   - 统一各网格 `SkinnedMeshRenderer.probeAnchor`（`Anchor Override`）到 `Chest` 或 `Hips`（推荐用 `ModularAvatarMeshSettings`）。
   - 统一各材质的 `LightMinLimit` / `LightMaxLimit` 与阴影强度，避免同一盏灯下头亮身暗。
4. **FakeShadow / PCSS 残留辅助物体**：排查并清理非预期的 `FakeShadow` 网格、PCSS 占位球/Marker 材质，避免上传后头顶或脚下出现黑影与怪异高光。"#.to_string(),
        },
        AgentSkill {
            id: "vrc-expressions-fx".to_string(),
            name: "VRChat 表情、FX 动画层与菜单参数规范".to_string(),
            category: "表情与动画".to_string(),
            summary: "规范 256-bit 参数额度、Write Defaults 统一、眨眼冲突修复与换装 Toggle 动画编写。".to_string(),
            triggers: vec![
                "fx",
                "animator",
                "表情",
                "gesture",
                "眨眼",
                "blink",
                "write defaults",
                "wd",
                "参数",
                "256",
                "expression",
                "menu",
                "换装动画",
            ]
            .into_iter()
            .map(String::from)
            .collect(),
            builtin: true,
            content: r#"## Expression Parameters 256-bit 同步限额

- 每个 Avatar 的 **Synced** 参数总容量为 **256 bits**：
  - `Bool` = **1 bit**
  - `Int` = **8 bits**（0–255）
  - `Float` = **8 bits**（-1.0–1.0）
- **仅勾选 `Synced` 的参数才占网络同步额度**；纯本地驱动的临时参数不要勾 `Synced`。
- 慎勾 `Saved`：频繁变动的测试参数或临时特效不建议持久化，避免下次进图状态异常。
- 接近 256-bit 时：优先把互斥的多个 `Bool` 衣服开关合并成一个 `Int` 参数（仅占 8 bits）。

## Write Defaults (WD) 混用排查

- **现象**：切换表情后脸部卡住、穿衣/脱衣动画播完自动弹回默认状态、部分 BlendShape 突然归零。
- **原则**：同一套 Avatar 控制器内 **不要混用 WD ON 与 WD OFF**。
  - 日系/常见素体多为 `WD OFF` 或全 `WD ON`；合并第三方控制器时，在 `ModularAvatarMergeAnimator` 上勾选 **`matchAvatarWriteDefaults`** 自动对齐。
  - 若使用 `WD OFF`，每个开关/表情状态都必须有明确写回默认值的 Transition/Clip，不要留空状态依赖默认复原。

## 眨眼与表情打架修复

- 表情动画控制眼睛闭合/眯眼时，必须在对应 Animator State 上添加 **`VRC Animator Tracking Control`**：
  - 表情播放时将 `Eyes & Eyelids` 设为 **`Animation`**（避免和自动眨眼叠出双层闭眼）。
  - 回到 Idle 状态时设回 **`Tracking`**。
- 若仍出现睁眼不全或眼皮抽搐，可排查 `Avatar Blink Fix` 插件配置，或统一使用 **FaceEmo** 管理表情与口型/眨眼优先级。

## 换装 Toggle 动画规范

- 优先用 **`ModularAvatarObjectToggle`** 代替手写 Animator 层与 AnimationClip。
- 必须手写时：
  - 使用 **1-frame clip**（仅 0:00 一帧，不要误开 Auto-Key 录进多余时间帧）。
  - 只录制目标物体的 `m_IsActive` 或目标 BlendShape，**严禁误录无关 Transform / Body BlendShape**。
  - 路径（Binding Path）须相对于 Avatar 根物体，避免改名或移动层级后失效。"#.to_string(),
        },
        AgentSkill {
            id: "vrcfury-and-tools".to_string(),
            name: "VRCFury、Gesture Manager 与常用改模插件排查".to_string(),
            category: "插件与工具".to_string(),
            summary: "理清 VRCFury 与 Modular Avatar 混用顺序、Gesture Manager 测试与 VCC/VPM 编译报错排查。".to_string(),
            triggers: vec![
                "vrcfury",
                "sps",
                "gesture manager",
                "faceemo",
                "gogo loco",
                "gogoloco",
                "ndmf",
                "vcc",
                "vpm",
                "报错",
                "编译",
            ]
            .into_iter()
            .map(String::from)
            .collect(),
            builtin: true,
            content: r#"## VRCFury 与 Modular Avatar 混用要点

- **VRCFury 常用组件**：`Toggle`、`Full Controller`、`Armature Link`、`SPS`（互动/对齐插座）。
- **构建顺序与冲突规避**：
  - 两者都接入 NDMF 构建管线，但不要让 VRCFury 与 MA 同时接管同一组骨骼（例如既用 `MergeArmature` 又用 `Armature Link` 绑同一件衣服）。
  - 同一个开关尽量只由一套工具控制，避免生成重名参数或双份 Menu 条目。
  - 若出现构建阶段异常，在 Console 过滤 `NDMF` / `VRCFury` / `ModularAvatar` 查看具体是哪一个插件 Pass 报错。

## Gesture Manager 场景内调试

- 在场景内挂上 `Gesture Manager`（`Tools -> Gesture Manager Emulator`）后直接点击 Play 即可模拟 Expression Menu、表情、换装与 PhysBone 抓取。
- 测试 `WD` 异常、菜单层级错误、Toggle 失效时，优先在 Gesture Manager 验证，不必反复打包上传。

## GoGo Loco / FaceEmo / Floor Adjuster 挂载问题

- **Playable Layers 冲突**：GoGo Loco 会替换 `Locomotion` / `Action` 层；若素体已有自定义动作包，确认是否叠加或重复挂载了多个 `Full Controller`。
- **FaceEmo**：尽量用它统一生成 `FX` 表情层，不要在外部再手改生成出来的临时控制器；改动后重新 Apply。
- **Floor Adjuster / 身高调节**：检查与 GoGo Loco 的蹲/躺高度偏移是否重复计算导致悬空或陷地。

## VCC / VPM 依赖与 Console 编译报错排查

1. **缺失依赖**：`CS0246`（找不到类型/命名空间）常见于工程未通过 VCC/VPM 添加 `NDMF`、`Modular Avatar`、`lilToon` 或 `VRCSDK - Avatars`。
2. **重复 DLL**：手动拖入 `.unitypackage` 与 VPM 包共存时容易触发 `CS0433`（类型同时存在于两个程序集）；优先保留 VPM 管理的版本，删去 `Assets/` 下的旧重复目录。
3. **SDK 版本不匹配**：升级 Unity 2022 后务必同步更新 VRCSDK、lilToon、NDMF 与 MA 到兼容版本，清空错误后重启一次 Unity 刷新缓存。"#.to_string(),
        },
        AgentSkill {
            id: "unity-mcp-csharp".to_string(),
            name: "Unity MCP C# 脚本安全编写规范".to_string(),
            category: "自动化脚本".to_string(),
            summary: "安全编写 execute_unity_csharp 片段：无 using、反射访问第三方组件、Undo 与返回值规范。".to_string(),
            triggers: vec![
                "csharp",
                "c#",
                "脚本",
                "自动修复",
                "批量",
                "execute_unity_csharp",
                "mcp",
            ]
            .into_iter()
            .map(String::from)
            .collect(),
            builtin: true,
            content: r#"## `execute_unity_csharp` 语法限制

脚本会在 **方法体内部** 直接编译执行，因此必须遵守：
- **禁止** `using ...;` 指令。
- **禁止** 顶级 `class` / `struct` / `enum` 声明。
- **禁止** 使用 `out` / `ref` / `in` / `params` 作为变量名。
- 除 `UnityEngine`、`UnityEditor` 外，所有 BCL 类型一律使用 **完整命名空间**：
  - `System.Collections.Generic.List<string>`
  - `System.Text.StringBuilder`
  - `System.Linq.Enumerable`
  - `System.AppDomain.CurrentDomain`
- **能用专用工具就不要手写 C#**：改 BlendShape 用 `unity_modify_blendshapes`，修材质/色差用 `unity_fix_materials`，配 MA 组件用 `unity_setup_modular_avatar`，体检用 `inspect_unity_avatar` / `inspect_unity_blendshapes` / `inspect_unity_materials` / `audit_avatar_setup`。

## 第三方组件安全访问（零编译失败）

不要直接引用 `nadena.dev.modular_avatar.core`、`VRC.SDK3.Dynamics.PhysBone` 等第三方命名空间，避免目标工程未安装某插件导致编译报错：
- **按类型名过滤 + SerializedObject**：
  ```csharp
  var comps = root.GetComponentsInChildren<Component>(true);
  foreach (var c in comps) {
      if (c != null && c.GetType().Name == "VRCPhysBone") {
          var so = new SerializedObject(c);
          // 通过 so.FindProperty("...") 读取/修改并 so.ApplyModifiedProperties()
      }
  }
  ```
- **反射查找类型**：
  ```csharp
  System.Type targetType = null;
  foreach (var asm in System.AppDomain.CurrentDomain.GetAssemblies()) {
      targetType = asm.GetType("nadena.dev.modular_avatar.core.ModularAvatarMergeArmature");
      if (targetType != null) break;
  }
  ```

## 写操作黄金法则

1. **修改前记录 Undo**：`Undo.RecordObject(obj, "descriptive action");`
2. **新增对象登记 Undo**：`Undo.RegisterCreatedObjectUndo(go, "create object");`
3. **删除对象用安全 API**：`Undo.DestroyObjectImmediate(go);`（禁止 `DestroyImmediate` 硬删）。
4. **标记资产脏状态**：修改材质、ScriptableObject 或 Prefab 后调用 `EditorUtility.SetDirty(obj);`。
5. **返回清晰摘要**：末尾显式 `return "已处理 N 项: ...";`，随后执行只读核对或控制台检查确认无报错。"#.to_string(),
        },
        AgentSkill {
            id: "vrc-outfit-fitting-clipping".to_string(),
            name: "非破坏性穿衣、防穿模与换装菜单 SOP".to_string(),
            category: "穿衣与合并".to_string(),
            summary: "标准穿衣作业流程：读素材 Readme、检查素体 Shrink BlendShape、挂 MA 组件、做菜单与跨素体适配边界判断。".to_string(),
            triggers: vec![
                "穿衣",
                "换装",
                "衣服",
                "穿模",
                "缩肉",
                "shrink",
                "outfit",
                "clipping",
                "blendshape",
                "胸",
                "体型",
                "跨素体",
                "kisetter",
                "脱衣",
                "开关菜单",
            ]
            .into_iter()
            .map(String::from)
            .collect(),
            builtin: true,
            content: r#"## 标准非破坏性穿衣 SOP（Modular Avatar 流程）

1. **先读素材说明与包内 Readme**：
   - 若用户选中/附带了衣服素材，优先调用 `get_item_details` 与 `read_item_readme`，核对作者指定的：**适配素体、推荐 Prefab（优先选带 `MA` / `ModularAvatar` 后缀的 Prefab）、需拉高的素体 Shrink BlendShape、所需 lilToon/MA 版本**。
2. **检查工程环境与骨骼层级**：
   - 调用 `get_unity_context` 确认已安装 `Modular Avatar`、`NDMF`、`lilToon`。
   - 将衣服 Prefab 放到 Avatar 根节点下（与素体 `Armature`、`Body` 同级），核对衣服 `Transform` 归零（`Position=(0,0,0), Rotation=(0,0,0), Scale=(1,1,1)`）。
   - 若衣服未自带 `ModularAvatarMergeArmature`，使用 `unity_setup_modular_avatar(action="merge_armature")` 自动绑定到素体 `Armature`。
3. **精准防穿模（零猜名）**：
   - 调用 `inspect_unity_blendshapes` 查看素体 `Body`（及衣服网格）上真实的 `Shrink` / `Hide` / `Breast` / `Chest` 等 BlendShape 名称。
   - **优先非破坏性方案**：用 `unity_modify_blendshapes(mode="ma_shape_changer")` 在衣服对象上挂载 `ModularAvatarShapeChanger`，将遮挡部位 Shrink 设为 `100`；脱掉该衣服时素体自动恢复原状。
   - 若胸型/体型有差异且衣服自带对应 BlendShape，挂载 `ModularAvatarBlendshapeSync` 同步素体 `Body` 体型参数。
   - 若局部仍穿模且无 Shrink 形态键：推荐用 `ModularAvatarMeshCutter`（涂遮罩在构建时裁面），或微调外层衣服轻微膨胀。
4. **配置换装开关菜单**：
   - 使用 `unity_setup_modular_avatar(action="object_toggle")` 为衣服创建 `ModularAvatarMenuItem` + `ModularAvatarObjectToggle`，避免手写 1 帧动画与 FX 层。
5. **收尾统一光照与验证**：
   - 用 `unity_fix_materials(action="unify_anchor_override")` 统一头/身/衣服的 `Probe Anchor` 到 `Chest` 或 `Hips`，防止换装后衣服发暗或头身色差。
   - 若模型支持视觉，调用 `capture_unity_viewport(angle="front")` 与 `back`/`side` 复查穿模与材质；并提醒用户用 **Gesture Manager** 进 Play 模式实测开关与动画。

## 能力边界提醒（跨素体改衣）

- **同素体专用衣 / 仅轻微体型差**：Unity + Modular Avatar (`ShapeChanger` / `MeshCutter` / `ScaleAdjuster`) 即可完美解决。
- **跨素体穿衣（衣服并非为当前素体制作）**：C# 脚本无法重算 3D 网格拓扑与蒙皮权重，务必明确建议用户使用专用工具：
  - Unity 内无损跨素体工具：**Kisetter（原 Auto Morpher）**、**Auto Fit & Shrink**；
  - 精细版型/硬表面修形：**Blender**（权重传递 + 形态键/雕刻修形后导出 FBX）。"#.to_string(),
        },
        AgentSkill {
            id: "vrc-preupload-audit".to_string(),
            name: "上传前全量静态审计与 Quest 适配规范".to_string(),
            category: "体检与发布".to_string(),
            summary: "上传前必查：FX 断链动画路径、Write Defaults 一致性、256-bit 参数额度、Anchor Override、性能评级与 Quest 限制。".to_string(),
            triggers: vec![
                "上传",
                "upload",
                "体检",
                "审计",
                "audit",
                "quest",
                "安卓",
                "android",
                "断链",
                "missing",
                "打包",
                "build",
                "报错",
                "检查",
            ]
            .into_iter()
            .map(String::from)
            .collect(),
            builtin: true,
            content: r#"## 上传前全量审计清单（先跑工具，再逐项给结论）

1. **先执行静态深度审计**：
   - 调用 `audit_avatar_setup` + `inspect_unity_avatar` + `check_unity_console(includeWarnings=true)`。
   - 如需核查材质细节与色差，再补跑 `inspect_unity_materials`。
2. **阻断上传的高危项（必须先修）**：
   - **Console 编译 Error**：任何 `CSxxxx` 报错都会阻止 VRCSDK 构建。
   - **Missing Scripts**：含空脚本的物体可能导致 SDK 构建失败或异常，需定位后清理。
   - **粉红 / Missing Shader 材质**：`Hidden/InternalErrorShader` 或 null 材质。
   - **Expression Parameters 超 256-bit**：Synced 参数总 bit > 256 会直接无法上传；取消本地参数 `Synced` 或合并互斥 `Bool` 为 `Int`。
3. **隐性功能故障项（高发坑）**：
   - **FX Write Defaults 混用**：同一个 FX Controller 同时存在 WD ON 与 WD OFF 状态会导致表情卡脸、脱衣反弹；检查 MA `MergeAnimator` 的 `matchAvatarWriteDefaults` 并统一主 FX。
   - **断链动画路径（Broken Animation Paths）**：重命名或移动层级后，AnimationClip 里的路径找不到对应物体/网格，导致开关或表情静默失效。
   - **Anchor Override / Bounds 不统一**：导致进暗图时头亮身黑，或拉近镜头衣服突然闪烁消失。
4. **Quest / Android 跨平台硬限制**：
   - **Shader**：仅支持 VRChat Mobile 系列（如 `VRChat/Mobile/Toon Lit`），不支持 `lilToon` / `Poiyomi`（需切材质或用 VRCQuestTools 转换）。
   - **组件限制**：禁止常规 `Light`、`Camera`、`Cloth`、`Constraints`（仅支持 VRC Constraints）；PhysBone / Collider 数量有严格上限。
   - **包体与面数**：Android 压缩后上传大小建议 ≤ 10 MB，三角面尽量 ≤ 20,000（Poor 上限，推荐用 AAO 合并网格与减面）。"#.to_string(),
        },
    ]
}

fn truncate_chars(s: &str, max_chars: usize) -> String {
    let mut out = String::new();
    for ch in s.chars().take(max_chars) {
        out.push(ch);
    }
    out
}

fn derive_summary(body: &str) -> String {
    for line in body.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let cleaned = trimmed
            .trim_start_matches('#')
            .trim_start_matches('-')
            .trim_start_matches('*')
            .trim();
        if !cleaned.is_empty() {
            return truncate_chars(cleaned, 80);
        }
    }
    String::new()
}

fn derive_name(body: &str, fallback_id: &str) -> String {
    for line in body.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("# ") {
            let heading = rest.trim();
            if !heading.is_empty() {
                return heading.to_string();
            }
        }
    }
    fallback_id.to_string()
}

fn parse_triggers(raw: &str) -> Vec<String> {
    let trimmed = raw.trim().trim_start_matches('[').trim_end_matches(']');
    trimmed
        .split(',')
        .map(|s| s.trim().trim_matches('"').trim_matches('\'').trim())
        .filter(|s| !s.is_empty())
        .map(String::from)
        .collect()
}

fn parse_skill_markdown(id: &str, raw: &str) -> AgentSkill {
    let normalized = raw.trim_start_matches('\u{feff}').replace("\r\n", "\n");
    let mut name: Option<String> = None;
    let mut category: Option<String> = None;
    let mut summary: Option<String> = None;
    let mut triggers: Vec<String> = Vec::new();
    let mut body = normalized.as_str();

    if let Some(after_open) = normalized.strip_prefix("---\n") {
        if let Some(close_idx) = after_open.find("\n---") {
            let fm = &after_open[..close_idx];
            let rest = &after_open[close_idx + 4..];
            if rest.is_empty() || rest.starts_with('\n') {
                body = rest.strip_prefix('\n').unwrap_or(rest);
                for line in fm.lines() {
                    let Some((k, v)) = line.split_once(':') else {
                        continue;
                    };
                    let key = k.trim().to_ascii_lowercase();
                    let val = v.trim();
                    if val.is_empty() {
                        continue;
                    }
                    match key.as_str() {
                        "name" => name = Some(val.to_string()),
                        "category" => category = Some(val.to_string()),
                        "summary" => summary = Some(val.to_string()),
                        "triggers" => triggers = parse_triggers(val),
                        _ => {}
                    }
                }
            }
        }
    }

    let body_trimmed = body.trim().to_string();
    let final_name = name.unwrap_or_else(|| derive_name(&body_trimmed, id));
    let final_category = category.unwrap_or_else(|| "自定义".to_string());
    let final_summary = summary.unwrap_or_else(|| derive_summary(&body_trimmed));

    AgentSkill {
        id: id.to_string(),
        name: final_name,
        category: final_category,
        summary: final_summary,
        triggers,
        builtin: false,
        content: body_trimmed,
    }
}

fn is_builtin_id(id: &str) -> bool {
    builtin_skills()
        .iter()
        .any(|s| s.id.eq_ignore_ascii_case(id))
}

pub fn list_skills(data_dir: &Path) -> Vec<AgentSkill> {
    let mut skills = builtin_skills();
    let dir = skills_dir(data_dir);
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return skills;
    };

    let mut custom = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let is_md = path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("md"));
        if !is_md {
            continue;
        }
        let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
            continue;
        };
        let clean_id = sanitize_skill_id(stem);
        if clean_id.is_empty() || is_builtin_id(&clean_id) {
            continue;
        }
        let Ok(raw) = std::fs::read_to_string(&path) else {
            continue;
        };
        custom.push(parse_skill_markdown(&clean_id, &raw));
    }

    custom.sort_by(|a, b| a.id.cmp(&b.id));
    skills.extend(custom);
    skills
}

pub fn get_skill(data_dir: &Path, id: &str) -> Option<AgentSkill> {
    let target = id.trim();
    if target.is_empty() {
        return None;
    }
    list_skills(data_dir)
        .into_iter()
        .find(|s| s.id.eq_ignore_ascii_case(target))
}

pub fn save_custom_skill(
    data_dir: &Path,
    id: &str,
    name: &str,
    category: &str,
    summary: &str,
    triggers: &[String],
    content: &str,
) -> AppResult<AgentSkill> {
    let clean_id = sanitize_skill_id(id);
    if clean_id.is_empty() {
        return Err(AppError::invalid("技能 ID 不能为空，且需包含字母、数字、- 或 _"));
    }
    if is_builtin_id(&clean_id) {
        return Err(AppError::invalid(format!(
            "不能覆盖内置技能 ID: {clean_id}"
        )));
    }

    let clean_name = name.trim();
    if clean_name.is_empty() {
        return Err(AppError::invalid("技能名称不能为空"));
    }

    let clean_content = content.trim();
    if clean_content.is_empty() {
        return Err(AppError::invalid("技能内容不能为空"));
    }

    let clean_category = {
        let c = category.trim();
        if c.is_empty() { "自定义" } else { c }
    };

    let clean_summary = {
        let s = summary.trim();
        if s.is_empty() {
            derive_summary(clean_content)
        } else {
            s.to_string()
        }
    };

    let clean_triggers: Vec<String> = triggers
        .iter()
        .map(|t| t.trim())
        .filter(|t| !t.is_empty())
        .map(String::from)
        .collect();

    let dir = skills_dir(data_dir);
    std::fs::create_dir_all(&dir)?;

    let mut doc = String::new();
    doc.push_str("---\n");
    doc.push_str(&format!("name: {clean_name}\n"));
    doc.push_str(&format!("category: {clean_category}\n"));
    doc.push_str(&format!("summary: {clean_summary}\n"));
    if !clean_triggers.is_empty() {
        doc.push_str(&format!("triggers: {}\n", clean_triggers.join(", ")));
    }
    doc.push_str("---\n\n");
    doc.push_str(clean_content);
    doc.push('\n');

    let path = dir.join(format!("{clean_id}.md"));
    std::fs::write(&path, doc)?;

    Ok(AgentSkill {
        id: clean_id,
        name: clean_name.to_string(),
        category: clean_category.to_string(),
        summary: clean_summary,
        triggers: clean_triggers,
        builtin: false,
        content: clean_content.to_string(),
    })
}

pub fn delete_custom_skill(data_dir: &Path, id: &str) -> AppResult<()> {
    let clean_id = sanitize_skill_id(id);
    if clean_id.is_empty() {
        return Err(AppError::invalid("技能 ID 不能为空"));
    }
    if is_builtin_id(&clean_id) {
        return Err(AppError::invalid(format!(
            "不能删除内置技能: {clean_id}"
        )));
    }

    let path = skills_dir(data_dir).join(format!("{clean_id}.md"));
    if !path.is_file() {
        return Err(AppError::not_found(format!("未找到自定义技能: {clean_id}")));
    }
    std::fs::remove_file(&path)?;
    Ok(())
}

pub fn match_triggered_skills(
    data_dir: &Path,
    query_text: &str,
    pinned_ids: &[String],
    allow_unity_write: bool,
    max_auto: usize,
) -> Vec<String> {
    let all = list_skills(data_dir);
    let q_lower = query_text.to_ascii_lowercase();
    let pinned_lower: Vec<String> = pinned_ids
        .iter()
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
        .collect();

    let mut scored: Vec<(usize, usize, String)> = Vec::new();
    for (idx, skill) in all.iter().enumerate() {
        let id_low = skill.id.to_ascii_lowercase();
        if pinned_lower.contains(&id_low) {
            continue;
        }
        let mut score = 0usize;
        for trig in &skill.triggers {
            let t = trig.trim().to_ascii_lowercase();
            if t.is_empty() {
                continue;
            }
            if t.len() <= 2 {
                // Short ASCII triggers like "ma", "fx", "wd", "c#" require token boundary checks
                // so words like "material" don't falsely match "ma".
                let is_boundary = |b: Option<u8>| -> bool {
                    match b {
                        None => true,
                        Some(ch) => !ch.is_ascii_alphanumeric() && ch != b'_',
                    }
                };
                let bytes = q_lower.as_bytes();
                let mut pos = 0;
                while let Some(rel) = q_lower[pos..].find(&t) {
                    let abs = pos + rel;
                    let before = if abs == 0 { None } else { Some(bytes[abs - 1]) };
                    let after = bytes.get(abs + t.len()).copied();
                    if is_boundary(before) && is_boundary(after) {
                        score += 2;
                        break;
                    }
                    pos = abs + t.len();
                }
            } else if q_lower.contains(&t) {
                score += if t.chars().count() >= 4 { 3 } else { 2 };
            }
        }
        if score > 0 {
            scored.push((score, idx, skill.id.clone()));
        }
    }

    scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    let mut chosen: Vec<String> = scored
        .into_iter()
        .take(max_auto)
        .map(|(_, _, id)| id)
        .collect();

    // Always inject unity-mcp-csharp safety rules when Unity write mode is enabled
    // so the model avoids syntax/reflection/Undo mistakes on round 1.
    if allow_unity_write
        && !pinned_lower.iter().any(|p| p == "unity-mcp-csharp")
        && !chosen.iter().any(|c| c.eq_ignore_ascii_case("unity-mcp-csharp"))
    {
        chosen.push("unity-mcp-csharp".to_string());
    }

    chosen
}

pub fn skills_prompt_section(
    data_dir: &Path,
    pinned_ids: &[String],
    auto_ids: &[String],
) -> String {
    let all = list_skills(data_dir);
    let mut out = String::new();
    out.push_str("## 可用改模技能库（按需调用 `read_skill(id)` 获取完整指南）\n\n");
    for skill in &all {
        out.push_str(&format!(
            "- {}（{}）：{}\n",
            skill.id, skill.name, skill.summary
        ));
    }

    let mut seen = Vec::new();
    for raw_id in pinned_ids {
        let needle = raw_id.trim();
        if needle.is_empty() {
            continue;
        }
        let lower = needle.to_ascii_lowercase();
        if seen.contains(&lower) {
            continue;
        }
        if let Some(skill) = all.iter().find(|s| s.id.eq_ignore_ascii_case(needle)) {
            seen.push(lower);
            out.push_str(&format!(
                "\n### 已置顶改模技能：{} ({})\n{}\n",
                skill.name, skill.id, skill.content
            ));
        }
    }

    for raw_id in auto_ids {
        let needle = raw_id.trim();
        if needle.is_empty() {
            continue;
        }
        let lower = needle.to_ascii_lowercase();
        if seen.contains(&lower) {
            continue;
        }
        if let Some(skill) = all.iter().find(|s| s.id.eq_ignore_ascii_case(needle)) {
            seen.push(lower);
            out.push_str(&format!(
                "\n### 自动匹配激活技能：{} ({})\n{}\n",
                skill.name, skill.id, skill.content
            ));
        }
    }

    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn make_temp_dir(label: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock")
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("av-agent-skills-{label}-{nanos}"));
        std::fs::create_dir_all(&dir).expect("create temp dir");
        dir
    }

    #[test]
    fn builtin_skills_count_and_lookup() {
        let builtins = builtin_skills();
        assert_eq!(builtins.len(), 8);

        let temp = make_temp_dir("lookup");
        let ma = get_skill(&temp, "MODULAR-AVATAR").expect("should find builtin case-insensitively");
        assert_eq!(ma.id, "modular-avatar");
        assert!(ma.builtin);
        assert!(ma.content.contains("ModularAvatarMergeArmature"));
        assert!(get_skill(&temp, "vrc-outfit-fitting-clipping").is_some());
        assert!(get_skill(&temp, "vrc-preupload-audit").is_some());
        assert!(get_skill(&temp, "nonexistent-skill").is_none());

        let _ = std::fs::remove_dir_all(&temp);
    }

    #[test]
    fn prompt_section_lists_all_and_expands_pinned_and_auto() {
        let temp = make_temp_dir("prompt");
        let section = skills_prompt_section(
            &temp,
            &["liltoon-shader-setup".to_string()],
            &["vrc-outfit-fitting-clipping".to_string(), "liltoon-shader-setup".to_string()],
        );
        assert!(section.contains("read_skill(id)"));
        assert!(section.contains("- modular-avatar（"));
        assert!(section.contains("- vrc-outfit-fitting-clipping（"));
        assert!(section.contains("### 已置顶改模技能：lilToon 着色器与材质排查指南 (liltoon-shader-setup)"));
        assert!(section.contains("### 自动匹配激活技能：非破坏性穿衣、防穿模与换装菜单 SOP (vrc-outfit-fitting-clipping)"));
        // Deduplicated: liltoon should not appear twice
        assert_eq!(section.matches("(liltoon-shader-setup)").count(), 1);

        let _ = std::fs::remove_dir_all(&temp);
    }

    #[test]
    fn auto_trigger_matching_respects_boundaries_and_write_mode() {
        let temp = make_temp_dir("trigger");
        // "material" should NOT falsely match short trigger "ma"
        let m1 = match_triggered_skills(&temp, "check pink liltoon material", &[], false, 2);
        assert!(m1.contains(&"liltoon-shader-setup".to_string()));
        assert!(!m1.contains(&"modular-avatar".to_string()));
        assert!(!m1.contains(&"unity-mcp-csharp".to_string()));

        // Write mode auto-adds unity-mcp-csharp
        let m2 = match_triggered_skills(&temp, "帮我穿衣服防穿模做换装菜单", &[], true, 2);
        assert!(m2.contains(&"vrc-outfit-fitting-clipping".to_string()));
        assert!(m2.contains(&"unity-mcp-csharp".to_string()));

        let _ = std::fs::remove_dir_all(&temp);
    }

    #[test]
    fn custom_skill_save_list_and_delete() {
        let temp = make_temp_dir("custom");

        // Cannot overwrite or delete builtin
        assert!(save_custom_skill(
            &temp,
            "modular-avatar",
            "Bad",
            "",
            "",
            &[],
            "body"
        )
        .is_err());
        assert!(delete_custom_skill(&temp, "modular-avatar").is_err());

        let saved = save_custom_skill(
            &temp,
            "  My_Custom! Skill  ",
            "我的自定义技能",
            "实验",
            "用于测试自定义技能读写。",
            &["custom".to_string(), "测试".to_string()],
            "## 步骤\n\n- 检查对象名称",
        )
        .expect("save should succeed");
        assert_eq!(saved.id, "my_customskill");
        assert!(!saved.builtin);

        let all = list_skills(&temp);
        assert_eq!(all.len(), 9);
        let reloaded = get_skill(&temp, "my_customskill").expect("should reload custom skill");
        assert_eq!(reloaded.name, "我的自定义技能");
        assert_eq!(reloaded.category, "实验");
        assert_eq!(reloaded.triggers, vec!["custom", "测试"]);
        assert!(reloaded.content.contains("检查对象名称"));

        delete_custom_skill(&temp, "my_customskill").expect("delete should succeed");
        assert_eq!(list_skills(&temp).len(), 8);
        assert!(delete_custom_skill(&temp, "my_customskill").is_err());

        let _ = std::fs::remove_dir_all(&temp);
    }
}
