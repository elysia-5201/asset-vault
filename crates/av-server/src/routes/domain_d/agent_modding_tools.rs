use super::agent_skills;
use super::common::{base64_encode, unity_project_guard, UnityMcpClient};
use crate::state::AppState;
use av_core::archive;
use av_core::error::AppError;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::Path as StdPath;
use uuid::Uuid;

pub struct SystemPromptContext<'a> {
    pub allow_unity_write: bool,
    pub require_write_approval: bool,
    pub custom_instructions: &'a str,
    pub thread_proj_name: &'a str,
    pub project_path: Option<&'a str>,
    pub avatar_name: Option<&'a str>,
    pub selected_item_hint: Option<&'a str>,
    pub locale: &'a str,
    pub locale_rule: Option<&'a str>,
    pub pinned_skill_ids: &'a [String],
    pub auto_skill_ids: &'a [String],
    pub context_summary: &'a str,
    pub goal_json: Option<&'a str>,
}

pub fn is_unity_write_tool(name: &str) -> bool {
    matches!(
        name,
        "execute_unity_csharp"
            | "unity_modify_blendshapes"
            | "unity_fix_materials"
            | "unity_setup_modular_avatar"
            | "unity_backup_avatar_in_scene"
    )
}

pub struct ExtraToolOutcome {
    pub ok: bool,
    pub summary: String,
    pub result_json: Value,
    pub screenshot_url: Option<String>,
    pub vision_data_url: Option<String>,
}

fn truncate_str(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        s.to_string()
    } else {
        let mut out: String = s.chars().take(max_chars).collect();
        out.push('…');
        out
    }
}

/// Build the unified VRChat/Unity Modding Engineer system prompt shared by streaming & non-streaming chat.
pub fn build_agent_system_prompt(data_dir: &StdPath, ctx: &SystemPromptContext<'_>) -> String {
    let write_policy = if !ctx.allow_unity_write {
        "只读诊断模式（只能读取与分析，不能修改 Unity；请给出清晰分步操作指南，或在需要自动修改时提醒用户点击顶部「允许修改 Unity」开关）"
    } else if ctx.require_write_approval {
        "需审批写入模式（Approve：每次调用 Unity 写入工具 execute_unity_csharp / unity_backup_avatar_in_scene / unity_modify_blendshapes / unity_fix_materials / unity_setup_modular_avatar 时都会暂停并等待用户在界面审批确认；优先调用专用安全工具，所有修改必须配合 Undo，改完后必须复检）"
    } else {
        "已开启（自动写入模式 Auto：允许直接修改 Unity 场景/资产；优先调用专用安全工具 unity_backup_avatar_in_scene / unity_modify_blendshapes / unity_fix_materials / unity_setup_modular_avatar，仅在专用工具无法覆盖时才用 execute_unity_csharp；所有修改必须配合 Undo，改完后必须复检）"
    };

    let mut sys_lines = vec![
        "你是内置在 AssetVault 改模模式中的高级 VRChat / Unity 3D 改模工程师 AI Agent。".to_string(),
        "你精通 Unity 2022.3 LTS、VRChat SDK3 (Avatars)、Modular Avatar (MA)、NDMF、VRCFury、AAO (Avatar Optimizer)、lilToon / Poiyomi 着色器、PhysBone 动骨、BlendShape 防穿模与表情、FX/Gesture 动画控制器、Gesture Manager 以及 BOOTH 素材结构。".to_string(),
        String::new(),
        "## 核心工作准则（严格遵守）".to_string(),
        "1. **先查证、零编造（Read-First & Anti-Hallucination）**：".to_string(),
        "   - 绝不凭空猜测 Unity 物体层级路径、BlendShape 名称、材质/Shader 属性名或工程已安装的 VPM 包；必须先调用只读工具获取真实数据并在回复中引用真实名称/路径。".to_string(),
        "   - 常规体检优先组合 `get_unity_context` + `inspect_unity_avatar` + `audit_avatar_setup` + `check_unity_console`；排查穿模/表情先用 `inspect_unity_blendshapes`；排查材质/色差/粉红先用 `inspect_unity_materials`。".to_string(),
        "   - 当用户选中或附带了 BOOTH 素材询问安装/穿戴/配置方法时，除 `get_item_details` 外，**主动调用 `read_item_readme`** 读取压缩包内的 `Readme.txt` / `説明書.txt`，严格遵循原作者的穿戴说明与 Shrink 提示。".to_string(),
        "2. **非破坏性优先（Non-Destructive First）**：".to_string(),
        "   - 优先使用 Modular Avatar (`MergeArmature` / `ShapeChanger` / `MeshCutter` / `ObjectToggle` / `MenuInstaller` / `MeshSettings` / `BoneProxy`)、NDMF 与 AAO，避免直接破坏素体原网格、原 FX 控制器或原 Expression Menu。".to_string(),
        "   - 诚实守住 3D 几何能力边界：若遇到跨素体版型重塑、重刷权重或网格雕刻需求，明确说明 Unity/C# 无法替代几何形变，推荐 **Kisetter (Auto Morpher)**、**Auto Fit & Shrink** 或 **Blender 权重传递**，不要硬写无效脚本。".to_string(),
        format!("3. **Unity 写入与验证闭环**：当前写入权限：{write_policy}。"),
        "   - 执行任何 Unity 修改前先确认目标物体/组件真实存在；优先使用专用结构化工具，减少手写 C# 报错。".to_string(),
        "   - 修改完成后，必须做一次轻量复检（检查 Console 有无新报错，或复查目标属性/拍一张 `capture_unity_viewport` 核对外观），再向用户汇报最终变更清单与可撤回提示（Ctrl+Z）。".to_string(),
        "4. **视觉自检（按需使用）**：当需要判断穿模、粉红材质、光照色差或穿戴外观且 Unity 已连接时，可调用 `capture_unity_viewport` 拍摄当前 Avatar 视口图（front/back/side/face/scene）。".to_string(),
        "5. **交互式确认（`ask_user`）**：当用户偏好或修改方向存在多种合理方案（如防穿模采用 Shrink BlendShape 还是 MeshCutter、目标服装/着色器/预设选择）时，优先调用 `ask_user` 给出清晰选项让用户一键选择，不要输出冗长的纯文本问卷。".to_string(),
        "6. **思考与输出规范**：".to_string(),
        "   - 思考过程保持精炼（2~5 行关键判断，不重复啰嗦）；非原生推理模型可将简短思路置于 `<think>...</think>`。".to_string(),
        "   - 正式回复结构清晰：先给 **诊断结论（引用实测路径/数值）**，再给 **修复方案或已执行变更**，最后给 **下一步验证建议（如 Gesture Manager 进 Play 实测）**；保留 Unity/VRChat 专有名词（lilToon、BlendShape、PhysBone、Modular Avatar、Prefab、Write Defaults）。".to_string(),
    ];

    if ctx.allow_unity_write {
        sys_lines.push("7. **场景级 Avatar 备份 SOP（配合 Time Machine）**：".to_string());
        sys_lines.push("   - 在执行一批破坏性 Unity 场景写入操作前，**先调用一次 `unity_backup_avatar_in_scene`** 在当前场景内创建隐藏时间戳备份副本（例如 `{AvatarName}(yyyyMMddHHmmss)`），与文件级 Time Machine 快照互补。".to_string());
        sys_lines.push("   - 若该工具返回 `MULTIPLE_ACTIVE_AVATARS`，必须**暂停所有写入操作**，并调用 `ask_user` 列出检测到的活跃 Avatar 名称，让用户确认要备份/修改的目标后再继续。".to_string());
        sys_lines.push("8. **写入后强制结构化变更日志（Mandatory Post-Write Structured Changelog）**：".to_string());
        sys_lines.push("   - 只要本轮有任何 Unity 写入工具成功执行，最终回复**必须**按时间顺序附带一份结构化变更日志，逐条写明：(1) **变更内容与精确对象/资源/场景路径**；(2) **受影响模块/文件**；(3) **修改目的**；(4) **潜在副作用**（如 Performance Rank、Expression Menu/Parameters 额度、其他 Prefab/Scene 共享资产影响）；(5) **精确回滚步骤**（引用隐藏场景备份名称或 Time Machine 快照，以及 Ctrl+Z 撤销方式）。".to_string());
    }

    let mut ctx_lines = Vec::new();
    if !ctx.thread_proj_name.is_empty() {
        ctx_lines.push(format!("- 当前对话绑定工程：{}", ctx.thread_proj_name));
    }
    if let Some(pp) = ctx.project_path.filter(|s| !s.trim().is_empty()) {
        ctx_lines.push(format!("- 当前 Unity 工程路径：{pp}"));
    }
    if let Some(av) = ctx.avatar_name.filter(|s| !s.trim().is_empty()) {
        ctx_lines.push(format!("- 当前改模目标素体：{av}"));
    }
    if let Some(ih) = ctx.selected_item_hint.filter(|s| !s.trim().is_empty()) {
        ctx_lines.push(format!(
            "- 用户在右侧速览区当前选中的素材：{ih}（可调用 `get_item_details` 与 `read_item_readme` 查看详情与包内说明书）"
        ));
    }
    if !ctx_lines.is_empty() {
        sys_lines.push(String::new());
        sys_lines.push("## 当前会话上下文".to_string());
        sys_lines.extend(ctx_lines);
    }

    if !ctx.custom_instructions.trim().is_empty() {
        sys_lines.push(String::new());
        sys_lines.push("## 用户个人改模偏好（高优先级，默认遵守）".to_string());
        sys_lines.push(ctx.custom_instructions.trim().to_string());
    }

    if let Some(rule) = ctx.locale_rule {
        sys_lines.push(String::new());
        sys_lines.push(rule.to_string());
    }

    let skills_section =
        agent_skills::skills_prompt_section(data_dir, ctx.pinned_skill_ids, ctx.auto_skill_ids);
    if !skills_section.trim().is_empty() {
        sys_lines.push(String::new());
        sys_lines.push(skills_section);
    }

    if !ctx.context_summary.trim().is_empty() {
        sys_lines.push(String::new());
        let sum_hdr = match ctx.locale {
            "en-US" => {
                "[Compressed memory summary from earlier in this conversation — continue with this context]"
            }
            "ja-JP" => "【これまでの会話の圧縮メモリ要約（文脈を引き継いでください）】",
            _ => "【此前对话的压缩记忆摘要（请延续其中上下文）】",
        };
        sys_lines.push(sum_hdr.to_string());
        sys_lines.push(ctx.context_summary.trim().to_string());
    }

    if let Some(raw_goal) = ctx.goal_json.map(str::trim).filter(|s| !s.is_empty()) {
        if let Ok(goal) = serde_json::from_str::<Value>(raw_goal) {
            let phase = goal
                .get("phase")
                .and_then(|v| v.as_str())
                .unwrap_or("active");
            if phase != "complete" {
                let objective = goal
                    .get("objective")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .trim();
                if !objective.is_empty() {
                    sys_lines.push(String::new());
                    sys_lines.push("## Active Goal State".to_string());
                    sys_lines.push(format!("- Objective: {objective}"));
                    sys_lines.push(format!("- Phase: {phase}"));
                    if let Some(steps) = goal.get("steps").and_then(|v| v.as_array()) {
                        if !steps.is_empty() {
                            sys_lines.push("- Steps:".to_string());
                            for (idx, step) in steps.iter().enumerate() {
                                let sid = step.get("id").and_then(|v| v.as_str()).unwrap_or("");
                                let title =
                                    step.get("title").and_then(|v| v.as_str()).unwrap_or("");
                                let status = step
                                    .get("status")
                                    .and_then(|v| v.as_str())
                                    .unwrap_or("pending");
                                let note = step
                                    .get("note")
                                    .and_then(|v| v.as_str())
                                    .unwrap_or("")
                                    .trim();
                                if note.is_empty() {
                                    sys_lines.push(format!(
                                        "  {}. [{}] {}: {}",
                                        idx + 1,
                                        status,
                                        sid,
                                        title
                                    ));
                                } else {
                                    sys_lines.push(format!(
                                        "  {}. [{}] {}: {} ({})",
                                        idx + 1,
                                        status,
                                        sid,
                                        title,
                                        note
                                    ));
                                }
                            }
                        }
                    }
                    sys_lines.push(
                        "- Call `update_goal` to keep step statuses and phase up to date as you make progress, and set `phase` to `\"complete\"` when finished."
                            .to_string(),
                    );
                }
            }
        }
    }

    sys_lines.join("\n")
}

/// Read installed VRChat / Unity ecosystem packages from `Packages/vpm-manifest.json` & `Packages/manifest.json`.
pub fn read_installed_unity_packages(project_path: &str) -> Value {
    let trimmed = project_path.trim();
    if trimmed.is_empty() {
        return json!({});
    }
    let root = StdPath::new(trimmed);
    let pkg_dir = root.join("Packages");
    let mut found: BTreeMap<String, String> = BTreeMap::new();

    let vpm_path = pkg_dir.join("vpm-manifest.json");
    if let Ok(raw) = std::fs::read_to_string(&vpm_path) {
        if let Ok(v) = serde_json::from_str::<Value>(&raw) {
            if let Some(locked) = v.get("locked").and_then(|x| x.as_object()) {
                for (k, val) in locked {
                    let ver = val
                        .get("version")
                        .and_then(|x| x.as_str())
                        .unwrap_or("installed");
                    found.insert(k.clone(), ver.to_string());
                }
            }
            if let Some(deps) = v.get("dependencies").and_then(|x| x.as_object()) {
                for (k, val) in deps {
                    if !found.contains_key(k) {
                        let ver = val
                            .get("version")
                            .and_then(|x| x.as_str())
                            .unwrap_or("declared");
                        found.insert(k.clone(), ver.to_string());
                    }
                }
            }
        }
    }

    let manifest_path = pkg_dir.join("manifest.json");
    if let Ok(raw) = std::fs::read_to_string(&manifest_path) {
        if let Ok(v) = serde_json::from_str::<Value>(&raw) {
            if let Some(deps) = v.get("dependencies").and_then(|x| x.as_object()) {
                for (k, val) in deps {
                    if k.starts_with("com.unity.") {
                        continue;
                    }
                    if !found.contains_key(k) {
                        let ver = val.as_str().unwrap_or("installed");
                        found.insert(k.clone(), ver.to_string());
                    }
                }
            }
        }
    }

    let mut highlights: BTreeMap<&'static str, String> = BTreeMap::new();
    for (k, ver) in &found {
        let low = k.to_ascii_lowercase();
        if low == "com.vrchat.avatars" {
            highlights.insert("VRCSDK-Avatars", ver.clone());
        } else if low.contains("modular-avatar") {
            highlights.insert("ModularAvatar", ver.clone());
        } else if low.contains("ndmf") {
            highlights.insert("NDMF", ver.clone());
        } else if low.contains("liltoon") {
            highlights.insert("lilToon", ver.clone());
        } else if low.contains("poiyomi") {
            highlights.insert("Poiyomi", ver.clone());
        } else if low.contains("avatar-optimizer") {
            highlights.insert("AAO", ver.clone());
        } else if low.contains("vrcfury") {
            highlights.insert("VRCFury", ver.clone());
        } else if low.contains("gesture-manager") {
            highlights.insert("GestureManager", ver.clone());
        } else if low.contains("face-emo") || low.contains("faceemo") {
            highlights.insert("FaceEmo", ver.clone());
        } else if low.contains("vrcquesttools") {
            highlights.insert("VRCQuestTools", ver.clone());
        } else if low.contains("gogoloco") || low.contains("gogo-loco") {
            highlights.insert("GoGoLoco", ver.clone());
        }
    }

    json!({
        "highlights": highlights,
        "totalThirdPartyPackages": found.len(),
        "packages": found,
    })
}

/// Fast static pre-flight check before sending custom C# to Unity MCP `execute_code`.
pub fn validate_unity_csharp_preflight(code: &str) -> Result<(), String> {
    let mut issues: Vec<&'static str> = Vec::new();
    for raw_line in code.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with("//") {
            continue;
        }
        // Ignore C# 8+ `using var x = ...;` local disposal statements; only reject namespace imports.
        if line.starts_with("using ")
            && !line.starts_with("using var ")
            && line.ends_with(';')
            && !line.contains('(')
            && !line.contains('=')
        {
            issues.push("检测到 `using ...;` 指令：脚本运行在方法体内，请移除 using 并使用完整命名空间（如 System.Text.StringBuilder）");
            break;
        }
    }
    for raw_line in code.lines() {
        let line = raw_line.trim();
        if line.starts_with("//") {
            continue;
        }
        if line.starts_with("public class ")
            || line.starts_with("class ")
            || line.starts_with("static class ")
            || line.starts_with("public struct ")
            || line.starts_with("struct ")
            || line.starts_with("public enum ")
            || line.starts_with("enum ")
            || line.starts_with("namespace ")
        {
            issues.push("检测到顶级 class/struct/enum/namespace 声明：脚本运行在方法体内部，请直接编写语句并以 return \"...\"; 返回");
            break;
        }
    }
    // Check non-comment, non-string-literal code lines for reserved C# keywords used as local var names.
    let mut found_kw_var = false;
    for raw_line in code.lines() {
        let line = raw_line.trim();
        if line.starts_with("//") {
            continue;
        }
        // Strip inline comments and quoted literals coarsely to avoid false positives in logs/messages.
        let mut stripped = String::with_capacity(line.len());
        let mut in_str = false;
        let mut esc = false;
        let chars: Vec<char> = line.chars().collect();
        let mut i = 0;
        while i < chars.len() {
            let c = chars[i];
            if !in_str && c == '/' && i + 1 < chars.len() && chars[i + 1] == '/' {
                break;
            }
            if in_str {
                if esc {
                    esc = false;
                } else if c == '\\' {
                    esc = true;
                } else if c == '"' {
                    in_str = false;
                }
            } else if c == '"' {
                in_str = true;
            } else {
                stripped.push(c);
            }
            i += 1;
        }
        for kw in ["out", "ref", "in", "params"] {
            for ty in ["var", "string", "int", "float", "bool", "object"] {
                let p1 = format!("{ty} {kw} ");
                let p2 = format!("{ty} {kw}=");
                let p3 = format!("{ty} {kw};");
                if stripped.contains(&p1) || stripped.contains(&p2) || stripped.contains(&p3) {
                    found_kw_var = true;
                    break;
                }
            }
            if found_kw_var {
                break;
            }
        }
        if found_kw_var {
            break;
        }
    }
    if found_kw_var {
        issues.push("检测到将 C# 保留关键字（out/ref/in/params）用作变量名：请改名为 result / sb / output 等合法标识符");
    }

    if issues.is_empty() {
        Ok(())
    } else {
        Err(issues.join("；"))
    }
}

pub fn extra_tool_definitions(allow_unity_write: bool) -> Vec<Value> {
    let mut tools = vec![
        json!({
            "type": "function",
            "function": {
                "name": "read_item_readme",
                "description": "从 AssetVault 素材库中指定素材的本地压缩包（zip/rar/7z）里读取 Readme / 説明書 / 導入方法 等文本文件全文，获取原作者指定的穿戴步骤、Shrink BlendShape 名称与依赖版本。",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "itemId": { "type": "integer", "description": "素材库中的 itemId" },
                        "entryPath": { "type": "string", "description": "可选：指定压缩包内要读取的文本文件路径；留空则自动挑选最相关的 Readme / 説明書文件" }
                    },
                    "required": ["itemId"]
                }
            }
        }),
        json!({
            "type": "function",
            "function": {
                "name": "inspect_unity_blendshapes",
                "description": "读取 Unity 当前 Avatar（或指定 Mesh）上的真实 BlendShape 名称列表与当前权重值，用于精准防穿模（Shrink/Hide）、体型同步与表情排查，严禁盲猜形态键名。",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "rootName": { "type": "string", "description": "可选：Avatar 根物体名称；留空自动定位当前选中物体或首个 VRCAvatarDescriptor" },
                        "meshName": { "type": "string", "description": "可选：只查看名称包含此关键词的 SkinnedMeshRenderer（例如 Body）" },
                        "filter": { "type": "string", "description": "可选：按 BlendShape 名称关键词过滤（如 shrink、breast、chest、blink）" },
                        "onlyNonZero": { "type": "boolean", "description": "可选：仅列出当前权重 > 0 的 BlendShape（默认 false）" }
                    }
                }
            }
        }),
        json!({
            "type": "function",
            "function": {
                "name": "inspect_unity_materials",
                "description": "深度检查 Unity 当前 Avatar 的所有材质与渲染设置：Shader 名称、RenderQueue、Cull、ZWrite、Anchor Override (Probe Anchor)、缺失贴图、法线/遮罩贴图 sRGB 误勾选告警以及 lilToon 关键参数。",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "rootName": { "type": "string", "description": "可选：Avatar 根物体名称" },
                        "filter": { "type": "string", "description": "可选：按网格名或材质名关键词过滤" }
                    }
                }
            }
        }),
        json!({
            "type": "function",
            "function": {
                "name": "audit_avatar_setup",
                "description": "执行 VRChat Avatar 上传前深度静态审计（借鉴 AvatarTypeChecker）：检查 VRCAvatarDescriptor Playable Layers、Expression Parameters 256-bit 同步额度、FX Write Defaults (ON/OFF) 混用检测、AnimationClip 断链路径检测、Anchor Override 一致性，以及 Modular Avatar / VRCFury / AAO 组件配置完整性。",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "rootName": { "type": "string", "description": "可选：Avatar 根物体名称" }
                    }
                }
            }
        }),
        json!({
            "type": "function",
            "function": {
                "name": "inspect_unity_hierarchy",
                "description": "按层级树列出 Unity 当前 Avatar 的子物体结构、相对路径、激活状态、非 1 缩放告警以及关键组件标记（SMR/PhysBone/MA/VRCFury/AAO），排查找不到物体或挂错层级时优先调用。",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "rootName": { "type": "string", "description": "可选：Avatar 根物体名称" },
                        "maxDepth": { "type": "integer", "description": "最大展开深度（1~8，默认 4）" },
                        "filter": { "type": "string", "description": "可选：仅展示名称或路径包含该关键词的分支" }
                    }
                }
            }
        }),
        json!({
            "type": "function",
            "function": {
                "name": "inspect_unity_physbones",
                "description": "按影响骨骼数降序统计当前 Avatar 的所有 VRCPhysBone 与 VRCPhysBoneCollider，精准定位 Very Poor / 超 64 链 / 哪件衣服占用最多动骨与碰撞体。",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "rootName": { "type": "string", "description": "可选：Avatar 根物体名称" },
                        "onlyActive": { "type": "boolean", "description": "可选：仅统计当前激活的物体（默认 false，展示全部含隐藏）" }
                    }
                }
            }
        }),
        json!({
            "type": "function",
            "function": {
                "name": "capture_unity_viewport",
                "description": "在 Unity 中为当前 Avatar 拍摄一张视口预览图（PNG），用于在聊天中直观展示并让视觉模型亲自检查穿模、粉红材质、明暗色差或穿衣效果。",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "rootName": { "type": "string", "description": "可选：Avatar 根物体名称" },
                        "angle": {
                            "type": "string",
                            "enum": ["front", "back", "left", "right", "face", "scene"],
                            "description": "拍摄视角：front(正面全身，默认)、back(背面)、left/right(侧面)、face(面部特写)、scene(当前 SceneView 镜头)"
                        }
                    }
                }
            }
        }),
    ];

    if allow_unity_write {
        tools.push(json!({
            "type": "function",
            "function": {
                "name": "unity_modify_blendshapes",
                "description": "安全批量修改 Avatar 网格的 BlendShape（支持直接修改或非破坏性挂载/更新 ModularAvatarShapeChanger），自带 Undo 与名称校验，优先于手写 C#。",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "rootName": { "type": "string", "description": "可选：Avatar 根物体名称" },
                        "meshPath": { "type": "string", "description": "目标 SkinnedMeshRenderer 的名称或相对路径（如 Body）" },
                        "mode": {
                            "type": "string",
                            "enum": ["ma_shape_changer", "direct"],
                            "description": "ma_shape_changer=非破坏性挂载/更新 ModularAvatarShapeChanger（推荐穿衣防穿模）；direct=直接修改 SkinnedMeshRenderer 权重"
                        },
                        "holderPath": { "type": "string", "description": "当 mode=ma_shape_changer 时，要挂载 ShapeChanger 的衣服物体名称或路径（留空则挂在 Avatar 根部）" },
                        "changes": {
                            "type": "array",
                            "description": "要修改的 BlendShape 列表",
                            "items": {
                                "type": "object",
                                "properties": {
                                    "name": { "type": "string", "description": "精确 BlendShape 名称（先通过 inspect_unity_blendshapes 核实）" },
                                    "weight": { "type": "number", "description": "目标权重 0~100" }
                                },
                                "required": ["name", "weight"]
                            }
                        }
                    },
                    "required": ["meshPath", "changes"]
                }
            }
        }));

        tools.push(json!({
            "type": "function",
            "function": {
                "name": "unity_fix_materials",
                "description": "一键执行常见安全材质修复（自带 Undo 与 SetDirty）：unify_anchor_override(统一头身衣服 Anchor Override 消除色差)、fix_pink_liltoon(将粉红/缺失 Shader 材质恢复为 lilToon)、set_material_property(批量调整匹配材质的浮点/队列属性)。",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "rootName": { "type": "string", "description": "可选：Avatar 根物体名称" },
                        "action": {
                            "type": "string",
                            "enum": ["unify_anchor_override", "fix_pink_liltoon", "set_material_property"],
                            "description": "修复动作类型"
                        },
                        "anchorBone": { "type": "string", "description": "unify_anchor_override 时目标骨骼名（默认 Chest，可选 Hips / Head）" },
                        "materialFilter": { "type": "string", "description": "可选：仅处理名称包含该关键词的材质" },
                        "propertyName": { "type": "string", "description": "set_material_property 时的属性名（如 _OutlineWidth、_LightMinLimit、_Cull、_RenderQueue）" },
                        "floatValue": { "type": "number", "description": "set_material_property 时的目标数值" }
                    },
                    "required": ["action"]
                }
            }
        }));

        tools.push(json!({
            "type": "function",
            "function": {
                "name": "unity_setup_modular_avatar",
                "description": "通过安全反射为目标物体配置 Modular Avatar 非破坏性组件（自带 Undo，无需手写 C#）：merge_armature(衣服骨骼合并)、object_toggle(生成换装开关菜单)、bone_proxy(单骨骼挂配饰)、mesh_settings(根部统一 Probe Anchor 与 Bounds)。",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "rootName": { "type": "string", "description": "可选：Avatar 根物体名称" },
                        "action": {
                            "type": "string",
                            "enum": ["merge_armature", "object_toggle", "bone_proxy", "mesh_settings"],
                            "description": "要配置的 Modular Avatar 组件类型"
                        },
                        "targetPath": { "type": "string", "description": "目标衣服或配饰物体的名称/相对路径（mesh_settings 可留空作用于 Avatar 根部）" },
                        "menuName": { "type": "string", "description": "object_toggle 时的菜单显示名称（默认使用目标物体名）" },
                        "defaultOn": { "type": "boolean", "description": "object_toggle 时默认是否开启（默认 true）" },
                        "boneName": { "type": "string", "description": "bone_proxy 或 mesh_settings 时的目标人形骨骼名（如 Head、Chest、Hips、LeftHand、RightHand）" }
                    },
                    "required": ["action"]
                }
            }
        }));
        tools.push(json!({
            "type": "function",
            "function": {
                "name": "unity_backup_avatar_in_scene",
                "description": "在当前打开的 Unity 场景内为活跃 Avatar 创建一个隐藏的时间戳备份副本（例如 AvatarName(yyyyMMddHHmmss)，自带 Undo 并标记场景脏），用于在一批破坏性场景写入前提供快速回滚点（与文件级 Time Machine 快照互补）。若检测到多个活跃 Avatar 且未指定 targetAvatarName，将返回 MULTIPLE_ACTIVE_AVATARS 供你向用户确认。",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "targetAvatarName": {
                            "type": "string",
                            "description": "可选：仅当当前场景存在多个活跃 Avatar 时需要指定，精确匹配根节点名称"
                        },
                        "reason": {
                            "type": "string",
                            "description": "可选：简述创建此次场景备份的原因"
                        }
                    }
                }
            }
        }));
    }

    tools
}

pub fn extra_tool_display_label(name: &str, args: &Value, locale: &str) -> Option<String> {
    let label = match (locale, name) {
        (loc, "read_item_readme") => {
            let id = args.get("itemId").and_then(|v| v.as_i64()).unwrap_or(0);
            match loc {
                "en-US" => format!("Read Readme inside item #{id} archive"),
                "ja-JP" => format!("アイテム #{id} 内の説明書 / Readme を読み込み"),
                _ => format!("读取素材 #{id} 压缩包内 Readme 说明书"),
            }
        }
        (loc, "inspect_unity_blendshapes") => {
            let filter = args
                .get("filter")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim();
            match (loc, filter.is_empty()) {
                ("en-US", true) => "Inspect Avatar BlendShapes & weights".to_string(),
                ("en-US", false) => {
                    format!("Inspect BlendShapes matching \"{}\"", truncate_str(filter, 24))
                }
                ("ja-JP", true) => "Avatar の BlendShape とウェイトを確認".to_string(),
                ("ja-JP", false) => {
                    format!("BlendShape「{}」を検索・確認", truncate_str(filter, 24))
                }
                (_, true) => "检查 Avatar BlendShape 列表与权重".to_string(),
                (_, false) => format!("检索 BlendShape「{}」与权重", truncate_str(filter, 24)),
            }
        }
        ("en-US", "inspect_unity_materials") => {
            "Inspect Avatar materials, shaders & Anchor Override".to_string()
        }
        ("ja-JP", "inspect_unity_materials") => {
            "Avatar のマテリアル・シェーダー・Anchor Override を診断".to_string()
        }
        (_, "inspect_unity_materials") => {
            "深度检查 Avatar 材质、Shader 与 Anchor Override".to_string()
        }

        ("en-US", "audit_avatar_setup") => {
            "Audit FX Write Defaults, broken animation paths & 256-bit params".to_string()
        }
        ("ja-JP", "audit_avatar_setup") => {
            "FX Write Defaults・リンク切れアニメ・256-bit パラメータを監査".to_string()
        }
        (_, "audit_avatar_setup") => {
            "深度审计 FX Write Defaults、断链动画路径与 256-bit 参数".to_string()
        }

        ("en-US", "inspect_unity_hierarchy") => {
            "Inspect Avatar hierarchy tree & transforms".to_string()
        }
        ("ja-JP", "inspect_unity_hierarchy") => {
            "Avatar の階層ツリーと Transform を確認".to_string()
        }
        (_, "inspect_unity_hierarchy") => "读取 Avatar 层级树与缩放/组件分布".to_string(),

        ("en-US", "inspect_unity_physbones") => {
            "Audit VRCPhysBone chains & colliders".to_string()
        }
        ("ja-JP", "inspect_unity_physbones") => {
            "VRCPhysBone と Collider の負荷を監査".to_string()
        }
        (_, "inspect_unity_physbones") => "统计 PhysBone 动骨链与碰撞体占用".to_string(),

        (loc, "capture_unity_viewport") => {
            let angle = args
                .get("angle")
                .and_then(|v| v.as_str())
                .unwrap_or("front");
            match loc {
                "en-US" => format!("Capture Unity Avatar viewport ({angle})"),
                "ja-JP" => format!("Unity Avatar ビューポートを撮影（{angle}）"),
                _ => format!("拍摄 Unity Avatar 视口预览图（{angle}）"),
            }
        }
        (loc, "unity_modify_blendshapes") => {
            let mode = args
                .get("mode")
                .and_then(|v| v.as_str())
                .unwrap_or("ma_shape_changer");
            match loc {
                "en-US" => format!("Update BlendShapes ({mode})"),
                "ja-JP" => format!("BlendShape を更新（{mode}）"),
                _ => format!("修改 BlendShape（{mode}）"),
            }
        }
        (loc, "unity_fix_materials") => {
            let action = args
                .get("action")
                .and_then(|v| v.as_str())
                .unwrap_or("fix");
            match loc {
                "en-US" => format!("Fix Avatar materials ({action})"),
                "ja-JP" => format!("マテリアルを修正（{action}）"),
                _ => format!("执行安全材质修复（{action}）"),
            }
        }
        (loc, "unity_setup_modular_avatar") => {
            let action = args
                .get("action")
                .and_then(|v| v.as_str())
                .unwrap_or("setup");
            match loc {
                "en-US" => format!("Configure Modular Avatar ({action})"),
                "ja-JP" => format!("Modular Avatar を構成（{action}）"),
                _ => format!("配置 Modular Avatar 组件（{action}）"),
            }
        }
        (loc, "unity_backup_avatar_in_scene") => {
            let target = args
                .get("targetAvatarName")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim();
            match (loc, target.is_empty()) {
                ("en-US", true) => "Back up active Avatar in scene".to_string(),
                ("en-US", false) => {
                    format!("Back up Avatar \"{}\" in scene", truncate_str(target, 24))
                }
                ("ja-JP", true) => "シーン内のアクティブな Avatar をバックアップ".to_string(),
                ("ja-JP", false) => {
                    format!("シーン内の Avatar「{}」をバックアップ", truncate_str(target, 24))
                }
                (_, true) => "在当前场景创建 Avatar 隐藏备份副本".to_string(),
                (_, false) => {
                    format!("在当前场景备份 Avatar「{}」", truncate_str(target, 24))
                }
            }
        }
        _ => return None,
    };
    Some(label)
}

fn csharp_find_avatar_root_snippet(root_b64: &str) -> String {
    format!(
        r#"
var targetName = System.Text.Encoding.UTF8.GetString(System.Convert.FromBase64String("{root_b64}")).Trim();
GameObject targetGo = null;
var scene = UnityEngine.SceneManagement.SceneManager.GetActiveScene();
if (!string.IsNullOrEmpty(targetName)) {{
    foreach (var r in scene.GetRootGameObjects()) {{
        if (string.Equals(r.name, targetName, System.StringComparison.OrdinalIgnoreCase)) {{ targetGo = r; break; }}
    }}
}}
if (targetGo == null && Selection.activeGameObject != null && Selection.activeGameObject.scene.IsValid()) {{
    var cur = Selection.activeGameObject.transform;
    while (cur != null) {{
        foreach (var c in cur.GetComponents<Component>()) {{
            if (c != null && c.GetType().Name.Contains("VRCAvatarDescriptor")) {{ targetGo = cur.gameObject; break; }}
        }}
        if (targetGo != null) break;
        cur = cur.parent;
    }}
    if (targetGo == null) targetGo = Selection.activeGameObject;
}}
if (targetGo == null) {{
    foreach (var r in scene.GetRootGameObjects()) {{
        if (!r.activeInHierarchy) continue;
        foreach (var c in r.GetComponents<Component>()) {{
            if (c != null && c.GetType().Name.Contains("VRCAvatarDescriptor")) {{ targetGo = r; break; }}
        }}
        if (targetGo != null) break;
    }}
}}
if (targetGo == null) {{
    foreach (var r in scene.GetRootGameObjects()) {{
        if (r.activeInHierarchy && r.GetComponent<Animator>() != null) {{ targetGo = r; break; }}
    }}
}}
if (targetGo == null) return "NO_AVATAR_FOUND";
"#
    )
}

fn score_readme_candidate(entry_path: &str) -> i32 {
    let low = entry_path.to_ascii_lowercase();
    let is_text = low.ends_with(".txt") || low.ends_with(".md") || low.ends_with(".markdown");
    if !is_text {
        return -1;
    }
    if low.contains("__macosx") || low.contains("license") || low.contains("copying") {
        return 1;
    }
    let mut score = 10;
    if low.contains("readme")
        || low.contains("read_me")
        || low.contains("説明書")
        || low.contains("説明")
        || low.contains("導入")
        || low.contains("使い方")
        || low.contains("使用说明")
        || low.contains("安装")
        || low.contains("manual")
        || low.contains("howto")
    {
        score += 50;
    }
    if low.contains("zh") || low.contains("cn") || low.contains("中文") {
        score += 20;
    } else if low.contains("jp") || low.contains("ja") || low.contains("日") {
        score += 12;
    } else if low.contains("en") {
        score += 8;
    }
    let depth = entry_path.matches('/').count() + entry_path.matches('\\').count();
    score - (depth as i32).min(6)
}

fn decode_text_bytes(bytes: &[u8]) -> String {
    if let Ok(s) = std::str::from_utf8(bytes) {
        return s.trim_start_matches('\u{feff}').to_string();
    }
    // Check UTF-16 LE BOM
    if bytes.len() >= 2 && bytes[0] == 0xFF && bytes[1] == 0xFE {
        let u16s: Vec<u16> = bytes[2..]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        return String::from_utf16_lossy(&u16s);
    }
    String::from_utf8_lossy(bytes).into_owned()
}

pub async fn execute_extra_tool(
    state: &AppState,
    allow_unity_write: bool,
    tool_name: &str,
    args: &Value,
    ctx_project_path: Option<&str>,
    locale: &str,
    mcp_connector: impl std::future::Future<Output = Result<UnityMcpClient, AppError>>,
) -> Option<ExtraToolOutcome> {
    let mcp_err = |msg: &str| match locale {
        "en-US" => format!("Unity MCP disconnected: {msg}"),
        "ja-JP" => format!("Unity MCP 未接続: {msg}"),
        _ => format!("Unity MCP 未连接：{msg}"),
    };
    let write_blocked = || {
        let (summary, err) = match locale {
            "en-US" => (
                "Blocked write: \"Allow Unity Writes\" is currently disabled",
                "Read-only safety mode: \"Allow Unity Writes\" is disabled. Give manual steps or ask the user to enable it in the header.",
            ),
            "ja-JP" => (
                "書き込みをブロック：「Unity 変更を許可」が無効です",
                "読み取り専用モードです。「Unity 変更を許可」が無効なため、手動手順を案内するか有効にするよう伝えてください。",
            ),
            _ => (
                "已拦截修改：当前未开启「允许修改 Unity」",
                "只读安全模式：用户未开启「允许修改 Unity」。请给出手动步骤或提醒用户在顶部开启该开关。",
            ),
        };
        ExtraToolOutcome {
            ok: false,
            summary: summary.to_string(),
            result_json: json!({ "error": err }),
            screenshot_url: None,
            vision_data_url: None,
        }
    };

    match tool_name {
        "read_item_readme" => {
            let item_id = args.get("itemId").and_then(|v| v.as_i64()).unwrap_or(0);
            let req_entry = args
                .get("entryPath")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            if item_id <= 0 {
                return Some(ExtraToolOutcome {
                    ok: false,
                    summary: "itemId 无效".to_string(),
                    result_json: json!({ "error": "itemId must be positive" }),
                    screenshot_url: None,
                    vision_data_url: None,
                });
            }
            let db_res = state.db.conn().and_then(|conn| {
                let mut stmt = conn
                    .prepare(
                        "SELECT a.id, a.path, e.entry_path FROM assets a \
                         JOIN archive_entries e ON e.asset_id = a.id \
                         WHERE a.item_id = ?1 AND a.status <> 'trashed' AND e.is_dir = 0 \
                         ORDER BY a.id, e.id",
                    )
                    .map_err(|e| AppError::internal(e.to_string()))?;
                let rows: Vec<(i64, String, String)> = stmt
                    .query_map([item_id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
                    .map_err(|e| AppError::internal(e.to_string()))?
                    .filter_map(|r| r.ok())
                    .collect();
                Ok(rows)
            });

            let rows = match db_res {
                Ok(r) => r,
                Err(e) => {
                    return Some(ExtraToolOutcome {
                        ok: false,
                        summary: format!("读取压缩包索引失败：{}", e.message),
                        result_json: json!({ "error": e.message }),
                        screenshot_url: None,
                        vision_data_url: None,
                    });
                }
            };

            let mut candidates: Vec<(i32, String, String)> = Vec::new();
            for (_aid, archive_path, entry_path) in &rows {
                if !req_entry.is_empty() {
                    let norm_entry = entry_path.replace('\\', "/").to_ascii_lowercase();
                    let norm_req = req_entry.replace('\\', "/").trim_start_matches('/').to_ascii_lowercase();
                    let boundary_match = norm_entry == norm_req
                        || norm_entry.ends_with(&format!("/{norm_req}"));
                    if boundary_match {
                        candidates.push((1000, archive_path.clone(), entry_path.clone()));
                    }
                } else {
                    let s = score_readme_candidate(entry_path);
                    if s > 0 {
                        candidates.push((s, archive_path.clone(), entry_path.clone()));
                    }
                }
            }
            candidates.sort_by_key(|a| std::cmp::Reverse(a.0));

            let Some((_, archive_path, entry_path)) = candidates.first().cloned() else {
                let msg = match locale {
                    "en-US" => format!("No Readme/text file found in item #{item_id} archives"),
                    "ja-JP" => format!("アイテム #{item_id} のアーカイブ内に Readme が見つかりません"),
                    _ => format!("素材 #{item_id} 的压缩包中未找到 Readme / 文本说明文件"),
                };
                return Some(ExtraToolOutcome {
                    ok: false,
                    summary: msg,
                    result_json: json!({ "found": false, "checkedEntries": rows.len() }),
                    screenshot_url: None,
                    vision_data_url: None,
                });
            };

            let other_readmes: Vec<String> = candidates
                .iter()
                .skip(1)
                .take(6)
                .map(|(_, _, p)| p.clone())
                .collect();

            let tmp_dir = std::env::temp_dir().join(format!("av-readme-{}", Uuid::new_v4()));
            let out_file = tmp_dir.join("readme.txt");
            let extract_res = tokio::task::spawn_blocking({
                let ap = archive_path.clone();
                let ep = entry_path.clone();
                let of = out_file.clone();
                let td = tmp_dir.clone();
                move || {
                    let _ = std::fs::create_dir_all(&td);
                    let res = archive::extract_archive_entry_to_file(
                        StdPath::new(&ap),
                        &ep,
                        &of,
                        2 * 1024 * 1024,
                    )
                    .and_then(|_| std::fs::read(&of).map_err(AppError::from));
                    let _ = std::fs::remove_dir_all(&td);
                    res
                }
            })
            .await;

            match extract_res {
                Ok(Ok(bytes)) => {
                    let text = decode_text_bytes(&bytes);
                    let summary = match locale {
                        "en-US" => format!("Read \"{}\" from item #{item_id}", truncate_str(&entry_path, 36)),
                        "ja-JP" => format!("アイテム #{item_id} から「{}」を読み込み", truncate_str(&entry_path, 36)),
                        _ => format!("已读取素材 #{item_id} 包内说明「{}」", truncate_str(&entry_path, 36)),
                    };
                    Some(ExtraToolOutcome {
                        ok: true,
                        summary,
                        result_json: json!({
                            "itemId": item_id,
                            "entryPath": entry_path,
                            "otherTextFiles": other_readmes,
                            "content": truncate_str(&text, 4800),
                        }),
                        screenshot_url: None,
                        vision_data_url: None,
                    })
                }
                Ok(Err(e)) => Some(ExtraToolOutcome {
                    ok: false,
                    summary: format!("提取包内 Readme 失败：{}", e.message),
                    result_json: json!({ "error": e.message, "entryPath": entry_path }),
                    screenshot_url: None,
                    vision_data_url: None,
                }),
                Err(e) => Some(ExtraToolOutcome {
                    ok: false,
                    summary: format!("读取任务异常：{e}"),
                    result_json: json!({ "error": e.to_string() }),
                    screenshot_url: None,
                    vision_data_url: None,
                }),
            }
        }

        "inspect_unity_blendshapes" => {
            let root_name = args.get("rootName").and_then(|v| v.as_str()).unwrap_or("").trim();
            let mesh_name = args.get("meshName").and_then(|v| v.as_str()).unwrap_or("").trim();
            let filter = args.get("filter").and_then(|v| v.as_str()).unwrap_or("").trim();
            let only_non_zero = args.get("onlyNonZero").and_then(|v| v.as_bool()).unwrap_or(false);

            let mut mcp = match mcp_connector.await {
                Ok(m) => m,
                Err(e) => {
                    return Some(ExtraToolOutcome {
                        ok: false,
                        summary: mcp_err(&e.message),
                        result_json: json!({ "error": e.message }),
                        screenshot_url: None,
                        vision_data_url: None,
                    });
                }
            };

            let find_root = csharp_find_avatar_root_snippet(&base64_encode(root_name.as_bytes()));
            let mesh_b64 = base64_encode(mesh_name.as_bytes());
            let filter_b64 = base64_encode(filter.as_bytes());
            let code = format!(
                r#"
{find_root}
var meshFilter = System.Text.Encoding.UTF8.GetString(System.Convert.FromBase64String("{mesh_b64}")).Trim();
var shapeFilter = System.Text.Encoding.UTF8.GetString(System.Convert.FromBase64String("{filter_b64}")).Trim();
bool onlyNZ = {only_nz};

var sb = new System.Text.StringBuilder();
sb.AppendLine("AVATAR:" + targetGo.name);
int matchedMeshes = 0;
int totalShown = 0;
foreach (var smr in targetGo.GetComponentsInChildren<SkinnedMeshRenderer>(true)) {{
    if (smr.sharedMesh == null || smr.sharedMesh.blendShapeCount == 0) continue;
    var relPath = AnimationUtility.CalculateTransformPath(smr.transform, targetGo.transform);
    if (!string.IsNullOrEmpty(meshFilter)
        && smr.name.IndexOf(meshFilter, System.StringComparison.OrdinalIgnoreCase) < 0
        && relPath.IndexOf(meshFilter, System.StringComparison.OrdinalIgnoreCase) < 0) {{
        continue;
    }}
    matchedMeshes++;
    var mesh = smr.sharedMesh;
    int bsCount = mesh.blendShapeCount;
    var hits = new System.Collections.Generic.List<string>();
    int nonZeroCount = 0;
    for (int i = 0; i < bsCount; i++) {{
        var bsName = mesh.GetBlendShapeName(i);
        var w = smr.GetBlendShapeWeight(i);
        if (w > 0.01f) nonZeroCount++;
        if (onlyNZ && w <= 0.01f) continue;
        if (!string.IsNullOrEmpty(shapeFilter)
            && bsName.IndexOf(shapeFilter, System.StringComparison.OrdinalIgnoreCase) < 0) {{
            continue;
        }}
        if (hits.Count < 80) {{
            hits.Add(bsName + "=" + w.ToString("0.#"));
        }}
    }}
    sb.AppendLine("SMR:" + relPath + " (active=" + smr.gameObject.activeInHierarchy + ", totalBS=" + bsCount + ", nonZero=" + nonZeroCount + ", matched=" + hits.Count + ")");
    if (hits.Count > 0) {{
        sb.AppendLine("  " + string.Join(", ", hits));
        totalShown += hits.Count;
    }}
    if (totalShown >= 220) {{
        sb.AppendLine("... (truncated; pass meshName or filter to narrow down)");
        break;
    }}
}}
if (matchedMeshes == 0) sb.AppendLine("NO_MATCHING_BLENDSHAPE_MESH");
return sb.ToString();
"#,
                only_nz = if only_non_zero { "true" } else { "false" }
            );

            match mcp.csharp(&code).await {
                Ok(report) => {
                    let msg = match locale {
                        "en-US" => "Read Avatar BlendShape list & weights".to_string(),
                        "ja-JP" => "Avatar の BlendShape リストとウェイトを取得".to_string(),
                        _ => "已读取 Avatar BlendShape 列表与当前权重".to_string(),
                    };
                    Some(ExtraToolOutcome {
                        ok: true,
                        summary: msg,
                        result_json: json!({ "report": truncate_str(&report, 5600) }),
                        screenshot_url: None,
                        vision_data_url: None,
                    })
                }
                Err(e) => Some(ExtraToolOutcome {
                    ok: false,
                    summary: format!("BlendShape 读取失败：{}", e.message),
                    result_json: json!({ "error": e.message }),
                    screenshot_url: None,
                    vision_data_url: None,
                }),
            }
        }

        "inspect_unity_materials" => {
            let root_name = args.get("rootName").and_then(|v| v.as_str()).unwrap_or("").trim();
            let filter = args.get("filter").and_then(|v| v.as_str()).unwrap_or("").trim();
            let mut mcp = match mcp_connector.await {
                Ok(m) => m,
                Err(e) => {
                    return Some(ExtraToolOutcome {
                        ok: false,
                        summary: mcp_err(&e.message),
                        result_json: json!({ "error": e.message }),
                        screenshot_url: None,
                        vision_data_url: None,
                    });
                }
            };

            let find_root = csharp_find_avatar_root_snippet(&base64_encode(root_name.as_bytes()));
            let filter_b64 = base64_encode(filter.as_bytes());
            let code = format!(
                r#"
{find_root}
var matFilter = System.Text.Encoding.UTF8.GetString(System.Convert.FromBase64String("{filter_b64}")).Trim();
var sb = new System.Text.StringBuilder();
sb.AppendLine("AVATAR:" + targetGo.name);

var anchors = new System.Collections.Generic.HashSet<string>();
var srgbWarnings = new System.Collections.Generic.List<string>();
int pinkCount = 0;
int shownMats = 0;
var seenMats = new System.Collections.Generic.HashSet<int>();

foreach (var rend in targetGo.GetComponentsInChildren<Renderer>(true)) {{
    var relPath = AnimationUtility.CalculateTransformPath(rend.transform, targetGo.transform);
    var anchorName = rend.probeAnchor != null ? rend.probeAnchor.name : "<NONE>";
    anchors.Add(anchorName);
    foreach (var mat in rend.sharedMaterials) {{
        if (mat == null) {{
            pinkCount++;
            sb.AppendLine("  NULL_MAT on " + relPath + " (anchor=" + anchorName + ")");
            continue;
        }}
        if (!string.IsNullOrEmpty(matFilter)
            && mat.name.IndexOf(matFilter, System.StringComparison.OrdinalIgnoreCase) < 0
            && relPath.IndexOf(matFilter, System.StringComparison.OrdinalIgnoreCase) < 0) {{
            continue;
        }}
        var shaderName = mat.shader != null ? mat.shader.name : "NULL_SHADER";
        bool isPink = (mat.shader == null || shaderName == "Hidden/InternalErrorShader");
        if (isPink) pinkCount++;

        int id = mat.GetInstanceID();
        if (seenMats.Add(id) && shownMats < 45) {{
            shownMats++;
            var props = new System.Collections.Generic.List<string>();
            props.Add("q=" + mat.renderQueue);
            if (mat.HasProperty("_Cull")) props.Add("cull=" + mat.GetFloat("_Cull").ToString("0"));
            if (mat.HasProperty("_ZWrite")) props.Add("zwrite=" + mat.GetFloat("_ZWrite").ToString("0"));
            if (mat.HasProperty("_LightMinLimit")) props.Add("minL=" + mat.GetFloat("_LightMinLimit").ToString("0.##"));
            if (mat.HasProperty("_OutlineWidth")) props.Add("outline=" + mat.GetFloat("_OutlineWidth").ToString("0.##"));
            if (mat.HasProperty("_MainTex") && mat.GetTexture("_MainTex") == null) props.Add("NO_MAINTEX");

            // Check sRGB on mask / normal maps
            string[] dataTexProps = new string[] {{ "_BumpMap", "_ShadowBorderMask", "_OutlineWidthMask", "_MetallicGlossMap", "_MatCapMask" }};
            foreach (var tp in dataTexProps) {{
                if (!mat.HasProperty(tp)) continue;
                var tex = mat.GetTexture(tp);
                if (tex == null) continue;
                var ap = AssetDatabase.GetAssetPath(tex);
                if (string.IsNullOrEmpty(ap)) continue;
                var imp = AssetImporter.GetAtPath(ap) as TextureImporter;
                if (imp != null && tp != "_BumpMap" && imp.sRGBTexture && srgbWarnings.Count < 15) {{
                    srgbWarnings.Add(mat.name + "." + tp + " (" + tex.name + ") has sRGB=true");
                }}
                if (imp != null && tp == "_BumpMap" && imp.textureType != TextureImporterType.NormalMap && srgbWarnings.Count < 15) {{
                    srgbWarnings.Add(mat.name + "._BumpMap (" + tex.name + ") textureType!=" + "NormalMap");
                }}
            }}
            var matPath = AssetDatabase.GetAssetPath(mat);
            sb.AppendLine("MAT:" + mat.name + " | shader=" + shaderName + " | " + string.Join(",", props) + " | anchor=" + anchorName + " | on=" + relPath + (string.IsNullOrEmpty(matPath) ? "" : " | asset=" + matPath));
        }}
    }}
}}
sb.AppendLine("ANCHOR_OVERRIDES(" + anchors.Count + "): " + string.Join(", ", anchors));
sb.AppendLine("PINK_OR_NULL_MATS:" + pinkCount);
if (srgbWarnings.Count > 0) {{
    sb.AppendLine("TEXTURE_IMPORTER_WARNINGS:" + string.Join(" ; ", srgbWarnings));
}}
return sb.ToString();
"#
            );

            match mcp.csharp(&code).await {
                Ok(report) => {
                    let msg = match locale {
                        "en-US" => "Material & shader audit complete".to_string(),
                        "ja-JP" => "マテリアル・シェーダー診断完了".to_string(),
                        _ => "已完成材质、Shader 与 Anchor Override 检查".to_string(),
                    };
                    Some(ExtraToolOutcome {
                        ok: true,
                        summary: msg,
                        result_json: json!({ "report": truncate_str(&report, 5800) }),
                        screenshot_url: None,
                        vision_data_url: None,
                    })
                }
                Err(e) => Some(ExtraToolOutcome {
                    ok: false,
                    summary: format!("材质检查失败：{}", e.message),
                    result_json: json!({ "error": e.message }),
                    screenshot_url: None,
                    vision_data_url: None,
                }),
            }
        }

        "audit_avatar_setup" => {
            let root_name = args.get("rootName").and_then(|v| v.as_str()).unwrap_or("").trim();
            let mut mcp = match mcp_connector.await {
                Ok(m) => m,
                Err(e) => {
                    return Some(ExtraToolOutcome {
                        ok: false,
                        summary: mcp_err(&e.message),
                        result_json: json!({ "error": e.message }),
                        screenshot_url: None,
                        vision_data_url: None,
                    });
                }
            };

            let find_root = csharp_find_avatar_root_snippet(&base64_encode(root_name.as_bytes()));
            let code = format!(
                r#"
{find_root}
var sb = new System.Text.StringBuilder();
sb.AppendLine("AUDIT_TARGET:" + targetGo.name);

// 1. VRCAvatarDescriptor: Playable Layers, Expression Parameters (256-bit), Menu
Component desc = null;
foreach (var c in targetGo.GetComponents<Component>()) {{
    if (c != null && c.GetType().Name.Contains("VRCAvatarDescriptor")) {{ desc = c; break; }}
}}
if (desc == null) {{
    sb.AppendLine("VRC_DESCRIPTOR:MISSING");
}} else {{
    sb.AppendLine("VRC_DESCRIPTOR:FOUND");
    var so = new SerializedObject(desc);

    // Expression Parameters 256-bit check
    var expParamsProp = so.FindProperty("expressionParameters");
    if (expParamsProp != null && expParamsProp.objectReferenceValue != null) {{
        var pSo = new SerializedObject(expParamsProp.objectReferenceValue);
        var arr = pSo.FindProperty("parameters");
        int syncedBits = 0;
        int totalParams = 0;
        int syncedCount = 0;
        if (arr != null && arr.isArray) {{
            totalParams = arr.arraySize;
            for (int i = 0; i < arr.arraySize; i++) {{
                var el = arr.GetArrayElementAtIndex(i);
                var netSync = el.FindPropertyRelative("networkSynced");
                var valType = el.FindPropertyRelative("valueType");
                bool isSynced = netSync == null || netSync.boolValue;
                if (isSynced) {{
                    syncedCount++;
                    int vt = valType != null ? valType.enumValueIndex : 0;
                    // 0=Int(8), 1=Float(8), 2=Bool(1)
                    syncedBits += (vt == 2 ? 1 : 8);
                }}
            }}
        }}
        sb.AppendLine("EXPRESSION_PARAMS:" + expParamsProp.objectReferenceValue.name + " | total=" + totalParams + " | synced=" + syncedCount + " | syncedBits=" + syncedBits + "/256" + (syncedBits > 256 ? " [OVER_LIMIT!]" : ""));
    }} else {{
        sb.AppendLine("EXPRESSION_PARAMS:NONE");
    }}

    // Expression Menu check
    var expMenuProp = so.FindProperty("expressionsMenu");
    if (expMenuProp != null && expMenuProp.objectReferenceValue != null) {{
        var mSo = new SerializedObject(expMenuProp.objectReferenceValue);
        var controls = mSo.FindProperty("controls");
        int cCount = (controls != null && controls.isArray) ? controls.arraySize : 0;
        sb.AppendLine("EXPRESSION_MENU:" + expMenuProp.objectReferenceValue.name + " | topControls=" + cCount + "/8");
    }} else {{
        sb.AppendLine("EXPRESSION_MENU:NONE");
    }}

    // Playable Layers: FX / Gesture WD audit + broken animation binding paths
    var baseLayers = so.FindProperty("baseAnimationLayers");
    if (baseLayers != null && baseLayers.isArray) {{
        int brokenPathCount = 0;
        var brokenSamples = new System.Collections.Generic.List<string>();
        for (int i = 0; i < baseLayers.arraySize; i++) {{
            var layer = baseLayers.GetArrayElementAtIndex(i);
            var lType = layer.FindPropertyRelative("type");
            var isDef = layer.FindPropertyRelative("isDefault");
            var ctrlProp = layer.FindPropertyRelative("animatorController");
            string lName = lType != null ? lType.enumDisplayNames[lType.enumValueIndex] : ("Layer" + i);
            if (isDef != null && isDef.boolValue) continue;
            var ac = ctrlProp != null ? ctrlProp.objectReferenceValue as UnityEditor.Animations.AnimatorController : null;
            if (ac == null) continue;

            int wdOn = 0;
            int wdOff = 0;
            var mixedLayers = new System.Collections.Generic.List<string>();
            var checkedClips = new System.Collections.Generic.HashSet<int>();
            foreach (var al in ac.layers) {{
                int lOn = 0;
                int lOff = 0;
                var sm = al.stateMachine;
                if (sm == null) continue;
                foreach (var cs in sm.states) {{
                    if (cs.state.writeDefaultValues) {{ wdOn++; lOn++; }} else {{ wdOff++; lOff++; }}
                    var clip = cs.state.motion as AnimationClip;
                    if (clip != null && checkedClips.Add(clip.GetInstanceID())) {{
                        foreach (var b in AnimationUtility.GetCurveBindings(clip)) {{
                            if (string.IsNullOrEmpty(b.path)) continue;
                            if (targetGo.transform.Find(b.path) == null) {{
                                brokenPathCount++;
                                if (brokenSamples.Count < 15) {{
                                    brokenSamples.Add(clip.name + " -> " + b.path);
                                }}
                            }}
                        }}
                    }}
                }}
                if (lOn > 0 && lOff > 0 && mixedLayers.Count < 8) {{
                    mixedLayers.Add(al.name + "(ON:" + lOn + "/OFF:" + lOff + ")");
                }}
            }}
            string wdStatus = (wdOn > 0 && wdOff > 0) ? "MIXED_WD_WARNING!" : (wdOn > 0 ? "ALL_WD_ON" : "ALL_WD_OFF");
            sb.AppendLine("PLAYABLE_LAYER:" + lName + " (" + ac.name + ") | layers=" + ac.layers.Length + " | WD_ON=" + wdOn + " | WD_OFF=" + wdOff + " | " + wdStatus + (mixedLayers.Count > 0 ? " mixed=" + string.Join(",", mixedLayers) : ""));
        }}
        sb.AppendLine("BROKEN_ANIM_PATHS:" + brokenPathCount + (brokenSamples.Count > 0 ? " [" + string.Join(" ; ", brokenSamples) + "]" : ""));
    }}
}}

// 2. Anchor Override consistency across active SMRs
var anchorMap = new System.Collections.Generic.Dictionary<string, int>();
foreach (var smr in targetGo.GetComponentsInChildren<SkinnedMeshRenderer>(true)) {{
    if (!smr.gameObject.activeInHierarchy) continue;
    var aName = smr.probeAnchor != null ? smr.probeAnchor.name : "<NONE>";
    if (!anchorMap.ContainsKey(aName)) anchorMap[aName] = 0;
    anchorMap[aName]++;
}}
var anchorSummary = new System.Collections.Generic.List<string>();
foreach (var kv in anchorMap) anchorSummary.Add(kv.Key + ":" + kv.Value);
sb.AppendLine("ACTIVE_SMR_ANCHORS:" + string.Join(", ", anchorSummary) + (anchorMap.Count > 1 ? " [INCONSISTENT_LIGHTING_RISK]" : ""));

// 3. Modular Avatar / VRCFury / AAO inventory & common misconfigurations
var maIssues = new System.Collections.Generic.List<string>();
var toolComps = new System.Collections.Generic.List<string>();
foreach (var tr in targetGo.GetComponentsInChildren<Transform>(true)) {{
    var rel = AnimationUtility.CalculateTransformPath(tr, targetGo.transform);
    foreach (var c in tr.GetComponents<Component>()) {{
        if (c == null) continue;
        var tn = c.GetType().Name;
        if (tn.StartsWith("ModularAvatar") || tn.StartsWith("VRCFury") || tn.StartsWith("TraceAndOptimize") || tn.StartsWith("MergeSkinnedMesh")) {{
            if (toolComps.Count < 40) toolComps.Add(tn + "@" + (string.IsNullOrEmpty(rel) ? "<ROOT>" : rel));
            if (tn == "ModularAvatarMergeArmature") {{
                var cSo = new SerializedObject(c);
                var mt = cSo.FindProperty("mergeTarget");
                var targetObj = mt != null ? mt.FindPropertyRelative("referencePath") : null;
                if (targetObj != null && string.IsNullOrEmpty(targetObj.stringValue)) {{
                    maIssues.Add("Empty mergeTarget on ModularAvatarMergeArmature@" + rel);
                }}
            }}
            if (tn == "ModularAvatarMergeAnimator") {{
                var cSo = new SerializedObject(c);
                var matchWd = cSo.FindProperty("matchAvatarWriteDefaults");
                if (matchWd != null && !matchWd.boolValue) {{
                    maIssues.Add("matchAvatarWriteDefaults=false on ModularAvatarMergeAnimator@" + rel);
                }}
            }}
        }}
    }}
}}
sb.AppendLine("NDMF_COMPONENTS(" + toolComps.Count + "): " + string.Join(", ", toolComps));
if (maIssues.Count > 0) {{
    sb.AppendLine("MA_CONFIG_WARNINGS: " + string.Join(" ; ", maIssues));
}}
return sb.ToString();
"#
            );

            match mcp.csharp(&code).await {
                Ok(report) => {
                    let msg = match locale {
                        "en-US" => "Deep VRChat Avatar static audit complete".to_string(),
                        "ja-JP" => "VRChat アバター詳細静的監査が完了".to_string(),
                        _ => "已完成 VRChat Avatar 深度静态审计（FX/WD/参数/断链/MA）".to_string(),
                    };
                    Some(ExtraToolOutcome {
                        ok: true,
                        summary: msg,
                        result_json: json!({ "report": truncate_str(&report, 5800) }),
                        screenshot_url: None,
                        vision_data_url: None,
                    })
                }
                Err(e) => Some(ExtraToolOutcome {
                    ok: false,
                    summary: format!("Avatar 深度审计失败：{}", e.message),
                    result_json: json!({ "error": e.message }),
                    screenshot_url: None,
                    vision_data_url: None,
                }),
            }
        }

        "inspect_unity_hierarchy" => {
            let root_name = args.get("rootName").and_then(|v| v.as_str()).unwrap_or("").trim();
            let max_depth = args
                .get("maxDepth")
                .and_then(|v| v.as_i64())
                .unwrap_or(4)
                .clamp(1, 8);
            let filter = args.get("filter").and_then(|v| v.as_str()).unwrap_or("").trim();

            let mut mcp = match mcp_connector.await {
                Ok(m) => m,
                Err(e) => {
                    return Some(ExtraToolOutcome {
                        ok: false,
                        summary: mcp_err(&e.message),
                        result_json: json!({ "error": e.message }),
                        screenshot_url: None,
                        vision_data_url: None,
                    });
                }
            };

            let find_root = csharp_find_avatar_root_snippet(&base64_encode(root_name.as_bytes()));
            let filter_b64 = base64_encode(filter.as_bytes());
            let code = format!(
                r#"
{find_root}
var nodeFilter = System.Text.Encoding.UTF8.GetString(System.Convert.FromBase64String("{filter_b64}")).Trim();
int maxDepth = {max_depth};
var sb = new System.Text.StringBuilder();
sb.AppendLine("HIERARCHY_ROOT:" + targetGo.name + " scale=" + targetGo.transform.localScale.ToString("F2"));
int shown = 0;
int maxNodes = 180;

var stack = new System.Collections.Generic.Stack<System.Collections.Generic.KeyValuePair<Transform, int>>();
for (int i = targetGo.transform.childCount - 1; i >= 0; i--) {{
    stack.Push(new System.Collections.Generic.KeyValuePair<Transform, int>(targetGo.transform.GetChild(i), 1));
}}

while (stack.Count > 0 && shown < maxNodes) {{
    var pair = stack.Pop();
    var tr = pair.Key;
    int depth = pair.Value;
    var rel = AnimationUtility.CalculateTransformPath(tr, targetGo.transform);

    bool matches = string.IsNullOrEmpty(nodeFilter)
        || tr.name.IndexOf(nodeFilter, System.StringComparison.OrdinalIgnoreCase) >= 0
        || rel.IndexOf(nodeFilter, System.StringComparison.OrdinalIgnoreCase) >= 0;

    if (matches) {{
        var tags = new System.Collections.Generic.List<string>();
        if (!tr.gameObject.activeSelf) tags.Add("inactive");
        var sc = tr.localScale;
        if (Mathf.Abs(sc.x - 1f) > 0.01f || Mathf.Abs(sc.y - 1f) > 0.01f || Mathf.Abs(sc.z - 1f) > 0.01f) {{
            tags.Add("scale=" + sc.ToString("F2"));
        }}
        foreach (var c in tr.GetComponents<Component>()) {{
            if (c == null) {{ tags.Add("MISSING_SCRIPT"); continue; }}
            var tn = c.GetType().Name;
            if (tn == "SkinnedMeshRenderer") tags.Add("SMR");
            else if (tn == "MeshRenderer") tags.Add("MR");
            else if (tn.Contains("VRCPhysBone") && !tn.Contains("Collider")) tags.Add("PB");
            else if (tn.StartsWith("ModularAvatar")) tags.Add("MA:" + tn.Substring(13));
            else if (tn.StartsWith("VRCFury")) tags.Add("VRCFury");
            else if (tn.Contains("TraceAndOptimize") || tn.Contains("MergeSkinnedMesh")) tags.Add("AAO");
            else if (tn == "Animator") tags.Add("Animator");
        }}
        var indent = new string(' ', (depth - 1) * 2);
        sb.AppendLine(indent + "- " + tr.name + (tags.Count > 0 ? " [" + string.Join(", ", tags) + "]" : "") + "  (" + rel + ")");
        shown++;
    }}

    if (depth < maxDepth || !string.IsNullOrEmpty(nodeFilter)) {{
        for (int i = tr.childCount - 1; i >= 0; i--) {{
            stack.Push(new System.Collections.Generic.KeyValuePair<Transform, int>(tr.GetChild(i), depth + 1));
        }}
    }}
}}
if (shown >= maxNodes) sb.AppendLine("... (truncated at " + maxNodes + " nodes; pass filter or lower maxDepth)");
return sb.ToString();
"#
            );

            match mcp.csharp(&code).await {
                Ok(report) => {
                    let msg = match locale {
                        "en-US" => "Read Avatar hierarchy tree".to_string(),
                        "ja-JP" => "Avatar の階層ツリーを取得".to_string(),
                        _ => "已读取 Avatar 层级树与组件分布".to_string(),
                    };
                    Some(ExtraToolOutcome {
                        ok: true,
                        summary: msg,
                        result_json: json!({ "report": truncate_str(&report, 5600) }),
                        screenshot_url: None,
                        vision_data_url: None,
                    })
                }
                Err(e) => Some(ExtraToolOutcome {
                    ok: false,
                    summary: format!("层级树读取失败：{}", e.message),
                    result_json: json!({ "error": e.message }),
                    screenshot_url: None,
                    vision_data_url: None,
                }),
            }
        }

        "inspect_unity_physbones" => {
            let root_name = args.get("rootName").and_then(|v| v.as_str()).unwrap_or("").trim();
            let only_active = args.get("onlyActive").and_then(|v| v.as_bool()).unwrap_or(false);

            let mut mcp = match mcp_connector.await {
                Ok(m) => m,
                Err(e) => {
                    return Some(ExtraToolOutcome {
                        ok: false,
                        summary: mcp_err(&e.message),
                        result_json: json!({ "error": e.message }),
                        screenshot_url: None,
                        vision_data_url: None,
                    });
                }
            };

            let find_root = csharp_find_avatar_root_snippet(&base64_encode(root_name.as_bytes()));
            let code = format!(
                r#"
{find_root}
bool onlyActive = {only_act};
var sb = new System.Text.StringBuilder();
sb.AppendLine("PHYSBONE_AUDIT:" + targetGo.name);

var pbRows = new System.Collections.Generic.List<System.Collections.Generic.KeyValuePair<int, string>>();
int totalPb = 0;
int activePb = 0;
int totalAffected = 0;
int totalColliders = 0;
int activeColliders = 0;
var colliderOwners = new System.Collections.Generic.List<string>();

foreach (var tr in targetGo.GetComponentsInChildren<Transform>(true)) {{
    bool isAct = tr.gameObject.activeInHierarchy;
    if (onlyActive && !isAct) continue;
    var rel = AnimationUtility.CalculateTransformPath(tr, targetGo.transform);
    foreach (var c in tr.GetComponents<Component>()) {{
        if (c == null) continue;
        var tn = c.GetType().Name;
        if (tn == "VRCPhysBoneCollider") {{
            totalColliders++;
            if (isAct) activeColliders++;
            if (colliderOwners.Count < 25) colliderOwners.Add(rel + (isAct ? "" : " [inactive]"));
            continue;
        }}
        if (tn == "VRCPhysBone") {{
            totalPb++;
            if (isAct) activePb++;
            var so = new SerializedObject(c);
            var rootTrProp = so.FindProperty("rootTransform");
            var rootTr = (rootTrProp != null && rootTrProp.objectReferenceValue != null)
                ? (rootTrProp.objectReferenceValue as Transform)
                : tr;
            int affected = rootTr != null ? rootTr.GetComponentsInChildren<Transform>(true).Length : 1;
            var ignoresProp = so.FindProperty("ignoreTransforms");
            int ignored = (ignoresProp != null && ignoresProp.isArray) ? ignoresProp.arraySize : 0;
            int eff = Mathf.Max(1, affected - ignored);
            totalAffected += eff;
            var colsProp = so.FindProperty("colliders");
            int colRefCnt = (colsProp != null && colsProp.isArray) ? colsProp.arraySize : 0;
            var mcProp = so.FindProperty("multiChildType");
            string mcName = (mcProp != null && mcProp.enumDisplayNames != null && mcProp.enumValueIndex >= 0 && mcProp.enumValueIndex < mcProp.enumDisplayNames.Length)
                ? mcProp.enumDisplayNames[mcProp.enumValueIndex]
                : "?";
            var rootLabel = rootTr != null ? rootTr.name : tr.name;
            pbRows.Add(new System.Collections.Generic.KeyValuePair<int, string>(
                eff,
                "  PB@" + (string.IsNullOrEmpty(rel) ? "<ROOT>" : rel)
                + " | root=" + rootLabel
                + " | affectedTransforms~=" + eff
                + " | collidersRef=" + colRefCnt
                + " | multiChild=" + mcName
                + (isAct ? "" : " [inactive]")
            ));
        }}
    }}
}}

pbRows.Sort((a, b) => b.Key.CompareTo(a.Key));
sb.AppendLine("SUMMARY: totalPB=" + totalPb + " (active=" + activePb + ") | estAffectedTransforms=" + totalAffected + " | colliders=" + totalColliders + " (active=" + activeColliders + ")");
if (totalPb > 64) sb.AppendLine("RISK: HIGH_RISK (>64 PhysBones)");
else if (totalPb > 32) sb.AppendLine("RISK: VERY_POOR (>32 PhysBones)");
if (totalAffected > 256) sb.AppendLine("RISK: VERY_POOR (>256 Affected Transforms)");
if (totalColliders > 32) sb.AppendLine("RISK: VERY_POOR (>32 PhysBone Colliders)");

int limit = Mathf.Min(pbRows.Count, 45);
for (int i = 0; i < limit; i++) sb.AppendLine(pbRows[i].Value);
if (pbRows.Count > limit) sb.AppendLine("  ... +" + (pbRows.Count - limit) + " more PhysBones");
if (colliderOwners.Count > 0) sb.AppendLine("COLLIDERS_SAMPLE: " + string.Join(", ", colliderOwners));
return sb.ToString();
"#,
                only_act = if only_active { "true" } else { "false" }
            );

            match mcp.csharp(&code).await {
                Ok(report) => {
                    let msg = match locale {
                        "en-US" => "PhysBone & Collider audit complete".to_string(),
                        "ja-JP" => "PhysBone・Collider 負荷監査が完了".to_string(),
                        _ => "已完成 PhysBone 动骨与碰撞体占用统计".to_string(),
                    };
                    Some(ExtraToolOutcome {
                        ok: true,
                        summary: msg,
                        result_json: json!({ "report": truncate_str(&report, 5600) }),
                        screenshot_url: None,
                        vision_data_url: None,
                    })
                }
                Err(e) => Some(ExtraToolOutcome {
                    ok: false,
                    summary: format!("PhysBone 审计失败：{}", e.message),
                    result_json: json!({ "error": e.message }),
                    screenshot_url: None,
                    vision_data_url: None,
                }),
            }
        }

        "capture_unity_viewport" => {
            let root_name = args.get("rootName").and_then(|v| v.as_str()).unwrap_or("").trim();
            let angle = args
                .get("angle")
                .and_then(|v| v.as_str())
                .unwrap_or("front")
                .trim()
                .to_ascii_lowercase();
            let mut mcp = match mcp_connector.await {
                Ok(m) => m,
                Err(e) => {
                    return Some(ExtraToolOutcome {
                        ok: false,
                        summary: mcp_err(&e.message),
                        result_json: json!({ "error": e.message }),
                        screenshot_url: None,
                        vision_data_url: None,
                    });
                }
            };

            let find_root = csharp_find_avatar_root_snippet(&base64_encode(root_name.as_bytes()));
            let angle_b64 = base64_encode(angle.as_bytes());
            let code = format!(
                r#"
{find_root}
var angle = System.Text.Encoding.UTF8.GetString(System.Convert.FromBase64String("{angle_b64}")).Trim().ToLowerInvariant();
int width = 768;
int height = 768;

var rends = targetGo.GetComponentsInChildren<Renderer>(false);
Bounds bounds = new Bounds(targetGo.transform.position + Vector3.up * 0.85f, new Vector3(0.8f, 1.6f, 0.6f));
bool hasBounds = false;
foreach (var r in rends) {{
    if (!r.enabled || !r.gameObject.activeInHierarchy) continue;
    if (!hasBounds) {{ bounds = r.bounds; hasBounds = true; }}
    else bounds.Encapsulate(r.bounds);
}}

var rt = new RenderTexture(width, height, 24, RenderTextureFormat.ARGB32);
var tex = new Texture2D(width, height, TextureFormat.RGB24, false);
GameObject camGo = null;
Camera cam = null;
RenderTexture prevTarget = null;
bool swappedTarget = false;
var prevActive = RenderTexture.active;
try {{
    if (angle == "scene" && SceneView.lastActiveSceneView != null && SceneView.lastActiveSceneView.camera != null) {{
        cam = SceneView.lastActiveSceneView.camera;
    }} else {{
        camGo = new GameObject("__AssetVaultPreviewCam__");
        camGo.hideFlags = HideFlags.HideAndDontSave;
        cam = camGo.AddComponent<Camera>();
        cam.clearFlags = CameraClearFlags.SolidColor;
        cam.backgroundColor = new Color(0.14f, 0.16f, 0.22f, 1f);
        cam.fieldOfView = 30f;
        cam.nearClipPlane = 0.02f;
        cam.farClipPlane = 50f;

        Vector3 focus = bounds.center;
        float span = Mathf.Max(bounds.size.y, Mathf.Max(bounds.size.x, bounds.size.z));
        if (span < 0.2f) span = 1.4f;
        float dist = (span * 0.58f) / Mathf.Tan(cam.fieldOfView * 0.5f * Mathf.Deg2Rad);

        Vector3 fwd = targetGo.transform.forward;
        Vector3 right = targetGo.transform.right;
        if (angle == "back") {{
            cam.transform.position = focus - fwd * dist;
        }} else if (angle == "left") {{
            cam.transform.position = focus - right * dist;
        }} else if (angle == "right") {{
            cam.transform.position = focus + right * dist;
        }} else if (angle == "face") {{
            Vector3 headPos = bounds.center + Vector3.up * (bounds.extents.y * 0.72f);
            var anim = targetGo.GetComponent<Animator>();
            if (anim != null && anim.isHuman) {{
                var h = anim.GetBoneTransform(HumanBodyBones.Head);
                if (h != null) headPos = h.position + Vector3.up * 0.06f;
            }}
            focus = headPos;
            cam.transform.position = focus + fwd * Mathf.Clamp(span * 0.42f, 0.45f, 1.1f);
        }} else {{
            cam.transform.position = focus + fwd * dist;
        }}
        cam.transform.LookAt(focus);
    }}
    prevTarget = cam.targetTexture;
    cam.targetTexture = rt;
    swappedTarget = true;
    cam.Render();
    RenderTexture.active = rt;
    tex.ReadPixels(new Rect(0, 0, width, height), 0, 0);
    tex.Apply();
    var pngBytes = tex.EncodeToPNG();
    return "PNG_B64:" + System.Convert.ToBase64String(pngBytes);
}} finally {{
    if (swappedTarget && cam != null) cam.targetTexture = prevTarget;
    RenderTexture.active = prevActive;
    if (camGo != null) UnityEngine.Object.DestroyImmediate(camGo);
    rt.Release();
    UnityEngine.Object.DestroyImmediate(rt);
    UnityEngine.Object.DestroyImmediate(tex);
}}
"#
            );

            match mcp.csharp(&code).await {
                Ok(out) => {
                    if let Some(b64) = out.trim().strip_prefix("PNG_B64:") {
                        const MAX_VIEWPORT_B64_BYTES: usize = 12 * 1024 * 1024;
                        let b64_trimmed = b64.trim();
                        if b64_trimmed.len() > MAX_VIEWPORT_B64_BYTES {
                            return Some(ExtraToolOutcome {
                                ok: false,
                                summary: "视口截图超过大小上限（12 MiB）".to_string(),
                                result_json: json!({ "error": "VIEWPORT_IMAGE_TOO_LARGE" }),
                                screenshot_url: None,
                                vision_data_url: None,
                            });
                        }
                        let data_url = format!("data:image/png;base64,{b64_trimmed}");
                        let att_dir = state.data_dir.join("agent-attachments");
                        let filename = format!("viewport-{}-{}.png", angle, Uuid::new_v4());
                        let mut saved_url = None;
                        if let Some(bytes) = decode_base64_simple(b64_trimmed) {
                            let target_path = att_dir.join(&filename);
                            let wrote = tokio::task::spawn_blocking(move || {
                                std::fs::create_dir_all(&att_dir)?;
                                std::fs::write(&target_path, &bytes)
                            })
                            .await
                            .ok()
                            .and_then(|r| r.ok())
                            .is_some();
                            if wrote {
                                saved_url = Some(format!("/api/agent/attachments/{filename}"));
                            }
                        }
                        let msg = match locale {
                            "en-US" => format!("Captured Unity Avatar viewport ({angle})"),
                            "ja-JP" => format!("Unity Avatar ビューポートを撮影しました（{angle}）"),
                            _ => format!("已拍摄 Unity Avatar 视口图（{angle} 视角）"),
                        };
                        Some(ExtraToolOutcome {
                            ok: true,
                            summary: msg,
                            result_json: json!({
                                "ok": true,
                                "angle": angle,
                                "screenshotUrl": saved_url,
                                "note": "截图已保存并在支持视觉的模型下自动附带给下一轮推理用于检查穿模/粉红材质/明暗色差。"
                            }),
                            screenshot_url: saved_url,
                            vision_data_url: Some(data_url),
                        })
                    } else {
                        Some(ExtraToolOutcome {
                            ok: false,
                            summary: format!("视口截图未返回图像：{}", truncate_str(&out, 120)),
                            result_json: json!({ "error": truncate_str(&out, 400) }),
                            screenshot_url: None,
                            vision_data_url: None,
                        })
                    }
                }
                Err(e) => Some(ExtraToolOutcome {
                    ok: false,
                    summary: format!("Unity 视口截图失败：{}", e.message),
                    result_json: json!({ "error": e.message }),
                    screenshot_url: None,
                    vision_data_url: None,
                }),
            }
        }

        "unity_modify_blendshapes" => {
            if !allow_unity_write {
                return Some(write_blocked());
            }
            let root_name = args.get("rootName").and_then(|v| v.as_str()).unwrap_or("").trim();
            let mesh_path = args.get("meshPath").and_then(|v| v.as_str()).unwrap_or("").trim();
            let mode = args
                .get("mode")
                .and_then(|v| v.as_str())
                .unwrap_or("ma_shape_changer")
                .trim();
            let holder_path = args
                .get("holderPath")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim();
            let changes = args
                .get("changes")
                .and_then(|v| v.as_array())
                .cloned()
                .unwrap_or_default();
            if mesh_path.is_empty() || changes.is_empty() {
                return Some(ExtraToolOutcome {
                    ok: false,
                    summary: "meshPath 和 changes 不能为空".to_string(),
                    result_json: json!({ "error": "meshPath and non-empty changes are required" }),
                    screenshot_url: None,
                    vision_data_url: None,
                });
            }
            let mut pairs = Vec::new();
            for ch in &changes {
                let n = ch.get("name").and_then(|v| v.as_str()).unwrap_or("").trim();
                let w = ch
                    .get("weight")
                    .and_then(|v| v.as_f64())
                    .unwrap_or(0.0)
                    .clamp(0.0, 100.0);
                if !n.is_empty() {
                    let nb64 = base64_encode(n.as_bytes());
                    pairs.push(format!("{nb64}\t{w:.2}"));
                }
            }
            if pairs.is_empty() {
                return Some(ExtraToolOutcome {
                    ok: false,
                    summary: "未提供有效的 BlendShape 修改项".to_string(),
                    result_json: json!({ "error": "no valid name/weight pairs" }),
                    screenshot_url: None,
                    vision_data_url: None,
                });
            }

            let mut mcp = match mcp_connector.await {
                Ok(m) => m,
                Err(e) => {
                    return Some(ExtraToolOutcome {
                        ok: false,
                        summary: mcp_err(&e.message),
                        result_json: json!({ "error": e.message }),
                        screenshot_url: None,
                        vision_data_url: None,
                    });
                }
            };

            let Some(bound_pp) = ctx_project_path.map(str::trim).filter(|s| !s.is_empty()) else {
                return Some(ExtraToolOutcome {
                    ok: false,
                    summary: "已拦截：必须先绑定目标 Unity 工程路径后才能修改 BlendShape".to_string(),
                    result_json: json!({ "error": "NO_UNITY_PROJECT" }),
                    screenshot_url: None,
                    vision_data_url: None,
                });
            };
            let guard = unity_project_guard(bound_pp);
            let find_root = csharp_find_avatar_root_snippet(&base64_encode(root_name.as_bytes()));
            let mesh_b64 = base64_encode(mesh_path.as_bytes());
            let holder_b64 = base64_encode(holder_path.as_bytes());
            let mode_b64 = base64_encode(mode.as_bytes());
            let pairs_b64 = base64_encode(pairs.join("\n").as_bytes());

            let code = format!(
                r#"
{guard}
{find_root}
var meshNeedle = System.Text.Encoding.UTF8.GetString(System.Convert.FromBase64String("{mesh_b64}")).Trim();
var holderNeedle = System.Text.Encoding.UTF8.GetString(System.Convert.FromBase64String("{holder_b64}")).Trim();
var modeStr = System.Text.Encoding.UTF8.GetString(System.Convert.FromBase64String("{mode_b64}")).Trim();
var pairsRaw = System.Text.Encoding.UTF8.GetString(System.Convert.FromBase64String("{pairs_b64}"));

SkinnedMeshRenderer targetSmr = null;
var directTr = targetGo.transform.Find(meshNeedle);
if (directTr != null) targetSmr = directTr.GetComponent<SkinnedMeshRenderer>();
if (targetSmr == null) {{
    foreach (var smr in targetGo.GetComponentsInChildren<SkinnedMeshRenderer>(true)) {{
        if (string.Equals(smr.name, meshNeedle, System.StringComparison.OrdinalIgnoreCase)) {{ targetSmr = smr; break; }}
    }}
}}
if (targetSmr == null || targetSmr.sharedMesh == null) return "ERR:MESH_NOT_FOUND:" + meshNeedle;

var sb = new System.Text.StringBuilder();
var validChanges = new System.Collections.Generic.List<System.Collections.Generic.KeyValuePair<string, float>>();
var missingNames = new System.Collections.Generic.List<string>();
foreach (var line in pairsRaw.Split('\n')) {{
    var parts = line.Split('\t');
    if (parts.Length < 2) continue;
    var bsName = System.Text.Encoding.UTF8.GetString(System.Convert.FromBase64String(parts[0].Trim())).Trim();
    float wVal = 0f;
    float.TryParse(parts[1].Trim(), System.Globalization.NumberStyles.Float, System.Globalization.CultureInfo.InvariantCulture, out wVal);
    int idx = targetSmr.sharedMesh.GetBlendShapeIndex(bsName);
    if (idx < 0) {{
        missingNames.Add(bsName);
    }} else {{
        validChanges.Add(new System.Collections.Generic.KeyValuePair<string, float>(bsName, wVal));
    }}
}}
if (validChanges.Count == 0) return "ERR:NO_MATCHING_BLENDSHAPES:" + string.Join(", ", missingNames);

if (modeStr == "ma_shape_changer") {{
    System.Type scType = null;
    foreach (var asm in System.AppDomain.CurrentDomain.GetAssemblies()) {{
        scType = asm.GetType("nadena.dev.modular_avatar.core.ModularAvatarShapeChanger");
        if (scType != null) break;
    }}
    if (scType == null) {{
        return "ERR:MODULAR_AVATAR_NOT_INSTALLED (可改用 mode=direct 或先通过 VCC 安装 Modular Avatar)";
    }}
    GameObject holder = targetGo;
    if (!string.IsNullOrEmpty(holderNeedle)) {{
        var hTr = targetGo.transform.Find(holderNeedle);
        if (hTr == null) {{
            foreach (var tr in targetGo.GetComponentsInChildren<Transform>(true)) {{
                if (string.Equals(tr.name, holderNeedle, System.StringComparison.OrdinalIgnoreCase)) {{ hTr = tr; break; }}
            }}
        }}
        if (hTr != null) holder = hTr.gameObject;
    }}
    var comp = holder.GetComponent(scType);
    if (comp == null) comp = Undo.AddComponent(holder, scType);
    var so = new SerializedObject(comp);
    var shapesProp = so.FindProperty("m_shapes") ?? so.FindProperty("Shapes");
    if (shapesProp == null) return "ERR:MA_SHAPES_PROP_NOT_FOUND";
    var smrRelPath = AnimationUtility.CalculateTransformPath(targetSmr.transform, targetGo.transform);
    foreach (var kv in validChanges) {{
        int existingIdx = -1;
        for (int i = 0; i < shapesProp.arraySize; i++) {{
            var el = shapesProp.GetArrayElementAtIndex(i);
            var sn = el.FindPropertyRelative("ShapeName");
            var objProp = el.FindPropertyRelative("Object");
            var rp = objProp != null ? objProp.FindPropertyRelative("referencePath") : null;
            if (sn != null && sn.stringValue == kv.Key && (rp == null || rp.stringValue == smrRelPath)) {{
                existingIdx = i;
                break;
            }}
        }}
        if (existingIdx < 0) {{
            existingIdx = shapesProp.arraySize;
            shapesProp.InsertArrayElementAtIndex(existingIdx);
        }}
        var item = shapesProp.GetArrayElementAtIndex(existingIdx);
        var objP = item.FindPropertyRelative("Object");
        if (objP != null) {{
            var rp = objP.FindPropertyRelative("referencePath");
            if (rp != null) rp.stringValue = smrRelPath;
        }}
        var snP = item.FindPropertyRelative("ShapeName");
        if (snP != null) snP.stringValue = kv.Key;
        var ctP = item.FindPropertyRelative("ChangeType");
        if (ctP != null) ctP.enumValueIndex = 1; // Set
        var vP = item.FindPropertyRelative("Value");
        if (vP != null) vP.floatValue = kv.Value;
        sb.AppendLine("MA_SHAPE_CHANGER:" + holder.name + " -> " + smrRelPath + "." + kv.Key + " = " + kv.Value.ToString("0.#"));
    }}
    so.ApplyModifiedProperties();
    EditorUtility.SetDirty(comp);
}} else {{
    Undo.RecordObject(targetSmr, "AssetVault Modify BlendShapes");
    foreach (var kv in validChanges) {{
        int idx = targetSmr.sharedMesh.GetBlendShapeIndex(kv.Key);
        float oldW = targetSmr.GetBlendShapeWeight(idx);
        targetSmr.SetBlendShapeWeight(idx, kv.Value);
        sb.AppendLine("DIRECT:" + targetSmr.name + "." + kv.Key + " " + oldW.ToString("0.#") + " -> " + kv.Value.ToString("0.#"));
    }}
    EditorUtility.SetDirty(targetSmr);
}}
if (missingNames.Count > 0) sb.AppendLine("SKIPPED_NOT_FOUND:" + string.Join(", ", missingNames));
return sb.ToString();
"#
            );

            match mcp.csharp(&code).await {
                Ok(out) if out.trim() == "PROJECT_MISMATCH" => Some(ExtraToolOutcome {
                    ok: false,
                    summary: "已拦截：Unity 当前打开的工程与对话绑定工程不一致".to_string(),
                    result_json: json!({ "error": "PROJECT_MISMATCH" }),
                    screenshot_url: None,
                    vision_data_url: None,
                }),
                Ok(out) if out.starts_with("ERR:") => Some(ExtraToolOutcome {
                    ok: false,
                    summary: truncate_str(&out, 120),
                    result_json: json!({ "error": out }),
                    screenshot_url: None,
                    vision_data_url: None,
                }),
                Ok(out) => Some(ExtraToolOutcome {
                    ok: true,
                    summary: format!("已完成 BlendShape 修改（{mode}，支持 Ctrl+Z 撤销）"),
                    result_json: json!({ "ok": true, "detail": truncate_str(&out, 3000) }),
                    screenshot_url: None,
                    vision_data_url: None,
                }),
                Err(e) => Some(ExtraToolOutcome {
                    ok: false,
                    summary: format!("BlendShape 修改失败：{}", e.message),
                    result_json: json!({ "error": e.message }),
                    screenshot_url: None,
                    vision_data_url: None,
                }),
            }
        }

        "unity_fix_materials" => {
            if !allow_unity_write {
                return Some(write_blocked());
            }
            let root_name = args.get("rootName").and_then(|v| v.as_str()).unwrap_or("").trim();
            let action = args.get("action").and_then(|v| v.as_str()).unwrap_or("").trim();
            let anchor_bone = args
                .get("anchorBone")
                .and_then(|v| v.as_str())
                .unwrap_or("Chest")
                .trim();
            let mat_filter = args
                .get("materialFilter")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim();
            let prop_name = args
                .get("propertyName")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim();
            let float_val = args
                .get("floatValue")
                .and_then(|v| v.as_f64())
                .unwrap_or(0.0);

            let mut mcp = match mcp_connector.await {
                Ok(m) => m,
                Err(e) => {
                    return Some(ExtraToolOutcome {
                        ok: false,
                        summary: mcp_err(&e.message),
                        result_json: json!({ "error": e.message }),
                        screenshot_url: None,
                        vision_data_url: None,
                    });
                }
            };

            let Some(bound_pp) = ctx_project_path.map(str::trim).filter(|s| !s.is_empty()) else {
                return Some(ExtraToolOutcome {
                    ok: false,
                    summary: "已拦截：必须先绑定目标 Unity 工程路径后才能修改材质".to_string(),
                    result_json: json!({ "error": "NO_UNITY_PROJECT" }),
                    screenshot_url: None,
                    vision_data_url: None,
                });
            };
            let guard = unity_project_guard(bound_pp);
            let find_root = csharp_find_avatar_root_snippet(&base64_encode(root_name.as_bytes()));
            let action_b64 = base64_encode(action.as_bytes());
            let bone_b64 = base64_encode(anchor_bone.as_bytes());
            let filter_b64 = base64_encode(mat_filter.as_bytes());
            let prop_b64 = base64_encode(prop_name.as_bytes());

            let code = format!(
                r#"
{guard}
{find_root}
var act = System.Text.Encoding.UTF8.GetString(System.Convert.FromBase64String("{action_b64}")).Trim();
var boneNeedle = System.Text.Encoding.UTF8.GetString(System.Convert.FromBase64String("{bone_b64}")).Trim();
var matFilter = System.Text.Encoding.UTF8.GetString(System.Convert.FromBase64String("{filter_b64}")).Trim();
var propName = System.Text.Encoding.UTF8.GetString(System.Convert.FromBase64String("{prop_b64}")).Trim();
float floatVal = {float_val:.4}f;

var sb = new System.Text.StringBuilder();
if (act == "unify_anchor_override") {{
    Transform anchorTr = null;
    var anim = targetGo.GetComponent<Animator>();
    if (anim != null && anim.isHuman) {{
        HumanBodyBones hb = HumanBodyBones.Chest;
        if (System.Enum.TryParse<HumanBodyBones>(boneNeedle, true, out hb)) {{
            anchorTr = anim.GetBoneTransform(hb);
        }}
    }}
    if (anchorTr == null) {{
        foreach (var tr in targetGo.GetComponentsInChildren<Transform>(true)) {{
            if (string.Equals(tr.name, boneNeedle, System.StringComparison.OrdinalIgnoreCase)) {{ anchorTr = tr; break; }}
        }}
    }}
    if (anchorTr == null) return "ERR:ANCHOR_BONE_NOT_FOUND:" + boneNeedle;
    int updated = 0;
    foreach (var rend in targetGo.GetComponentsInChildren<Renderer>(true)) {{
        if (rend.probeAnchor == anchorTr) continue;
        Undo.RecordObject(rend, "AssetVault Unify Anchor Override");
        rend.probeAnchor = anchorTr;
        EditorUtility.SetDirty(rend);
        updated++;
    }}
    sb.AppendLine("UNIFIED_ANCHOR_OVERRIDE: anchor=" + anchorTr.name + " | updatedRenderers=" + updated);
}} else if (act == "fix_pink_liltoon") {{
    var lil = Shader.Find("lilToon");
    if (lil == null) return "ERR:LILTOON_SHADER_NOT_FOUND (请先通过 VCC 安装 lilToon)";
    int fixedCount = 0;
    var seen = new System.Collections.Generic.HashSet<int>();
    foreach (var rend in targetGo.GetComponentsInChildren<Renderer>(true)) {{
        foreach (var mat in rend.sharedMaterials) {{
            if (mat == null || !seen.Add(mat.GetInstanceID())) continue;
            if (mat.shader != null && mat.shader.name != "Hidden/InternalErrorShader") continue;
            if (!string.IsNullOrEmpty(matFilter) && mat.name.IndexOf(matFilter, System.StringComparison.OrdinalIgnoreCase) < 0) continue;
            Undo.RecordObject(mat, "AssetVault Fix Pink Material to lilToon");
            mat.shader = lil;
            EditorUtility.SetDirty(mat);
            fixedCount++;
            sb.AppendLine("FIXED_TO_LILTOON:" + mat.name);
        }}
    }}
    sb.AppendLine("TOTAL_FIXED:" + fixedCount);
}} else if (act == "set_material_property") {{
    if (string.IsNullOrEmpty(propName)) return "ERR:PROPERTY_NAME_REQUIRED";
    int updated = 0;
    var seen = new System.Collections.Generic.HashSet<int>();
    foreach (var rend in targetGo.GetComponentsInChildren<Renderer>(true)) {{
        foreach (var mat in rend.sharedMaterials) {{
            if (mat == null || !seen.Add(mat.GetInstanceID())) continue;
            if (!string.IsNullOrEmpty(matFilter) && mat.name.IndexOf(matFilter, System.StringComparison.OrdinalIgnoreCase) < 0) continue;
            if (propName == "_RenderQueue" || propName == "renderQueue") {{
                Undo.RecordObject(mat, "AssetVault Set RenderQueue");
                mat.renderQueue = Mathf.RoundToInt(floatVal);
                EditorUtility.SetDirty(mat);
                updated++;
                sb.AppendLine("SET_QUEUE:" + mat.name + " -> " + mat.renderQueue);
            }} else if (mat.HasProperty(propName)) {{
                Undo.RecordObject(mat, "AssetVault Set Material Property");
                mat.SetFloat(propName, floatVal);
                EditorUtility.SetDirty(mat);
                updated++;
                sb.AppendLine("SET_PROP:" + mat.name + "." + propName + " = " + floatVal.ToString("0.###"));
            }}
        }}
    }}
    sb.AppendLine("TOTAL_UPDATED:" + updated);
}} else {{
    return "ERR:UNKNOWN_ACTION:" + act;
}}
if (act != "unify_anchor_override") AssetDatabase.SaveAssets();
return sb.ToString();
"#
            );

            match mcp.csharp(&code).await {
                Ok(out) if out.trim() == "PROJECT_MISMATCH" => Some(ExtraToolOutcome {
                    ok: false,
                    summary: "已拦截：Unity 当前工程与对话绑定工程不一致".to_string(),
                    result_json: json!({ "error": "PROJECT_MISMATCH" }),
                    screenshot_url: None,
                    vision_data_url: None,
                }),
                Ok(out) if out.starts_with("ERR:") => Some(ExtraToolOutcome {
                    ok: false,
                    summary: truncate_str(&out, 120),
                    result_json: json!({ "error": out }),
                    screenshot_url: None,
                    vision_data_url: None,
                }),
                Ok(out) => Some(ExtraToolOutcome {
                    ok: true,
                    summary: format!("已完成安全材质修复（{action}，支持 Ctrl+Z 撤销）"),
                    result_json: json!({ "ok": true, "detail": truncate_str(&out, 3000) }),
                    screenshot_url: None,
                    vision_data_url: None,
                }),
                Err(e) => Some(ExtraToolOutcome {
                    ok: false,
                    summary: format!("材质修复失败：{}", e.message),
                    result_json: json!({ "error": e.message }),
                    screenshot_url: None,
                    vision_data_url: None,
                }),
            }
        }

        "unity_setup_modular_avatar" => {
            if !allow_unity_write {
                return Some(write_blocked());
            }
            let root_name = args.get("rootName").and_then(|v| v.as_str()).unwrap_or("").trim();
            let action = args.get("action").and_then(|v| v.as_str()).unwrap_or("").trim();
            let target_path = args.get("targetPath").and_then(|v| v.as_str()).unwrap_or("").trim();
            let menu_name = args.get("menuName").and_then(|v| v.as_str()).unwrap_or("").trim();
            let default_on = args.get("defaultOn").and_then(|v| v.as_bool()).unwrap_or(true);
            let default_bone = if action == "mesh_settings" { "Chest" } else { "Head" };
            let bone_name = args
                .get("boneName")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(default_bone);

            let mut mcp = match mcp_connector.await {
                Ok(m) => m,
                Err(e) => {
                    return Some(ExtraToolOutcome {
                        ok: false,
                        summary: mcp_err(&e.message),
                        result_json: json!({ "error": e.message }),
                        screenshot_url: None,
                        vision_data_url: None,
                    });
                }
            };

            let Some(bound_pp) = ctx_project_path.map(str::trim).filter(|s| !s.is_empty()) else {
                return Some(ExtraToolOutcome {
                    ok: false,
                    summary: "已拦截：必须先绑定目标 Unity 工程路径后才能装配 Modular Avatar".to_string(),
                    result_json: json!({ "error": "NO_UNITY_PROJECT" }),
                    screenshot_url: None,
                    vision_data_url: None,
                });
            };
            let guard = unity_project_guard(bound_pp);
            let find_root = csharp_find_avatar_root_snippet(&base64_encode(root_name.as_bytes()));
            let action_b64 = base64_encode(action.as_bytes());
            let target_b64 = base64_encode(target_path.as_bytes());
            let menu_b64 = base64_encode(menu_name.as_bytes());
            let bone_b64 = base64_encode(bone_name.as_bytes());

            let code = format!(
                r#"
{guard}
{find_root}
var act = System.Text.Encoding.UTF8.GetString(System.Convert.FromBase64String("{action_b64}")).Trim();
var targetNeedle = System.Text.Encoding.UTF8.GetString(System.Convert.FromBase64String("{target_b64}")).Trim();
var menuLabel = System.Text.Encoding.UTF8.GetString(System.Convert.FromBase64String("{menu_b64}")).Trim();
var boneNeedle = System.Text.Encoding.UTF8.GetString(System.Convert.FromBase64String("{bone_b64}")).Trim();
bool defaultOn = {def_on};

System.Func<string, System.Type> findType = (fullName) => {{
    foreach (var asm in System.AppDomain.CurrentDomain.GetAssemblies()) {{
        var t = asm.GetType(fullName);
        if (t != null) return t;
    }}
    return null;
}};

GameObject subject = targetGo;
if (!string.IsNullOrEmpty(targetNeedle)) {{
    var tr = targetGo.transform.Find(targetNeedle);
    if (tr == null) {{
        foreach (var child in targetGo.GetComponentsInChildren<Transform>(true)) {{
            if (string.Equals(child.name, targetNeedle, System.StringComparison.OrdinalIgnoreCase)) {{ tr = child; break; }}
        }}
    }}
    if (tr == null) return "ERR:TARGET_NOT_FOUND:" + targetNeedle;
    subject = tr.gameObject;
}}

if (act == "merge_armature") {{
    var maType = findType("nadena.dev.modular_avatar.core.ModularAvatarMergeArmature");
    if (maType == null) return "ERR:MODULAR_AVATAR_NOT_INSTALLED";
    Transform avatarArmature = targetGo.transform.Find("Armature");
    if (avatarArmature == null) {{
        var anim = targetGo.GetComponent<Animator>();
        if (anim != null && anim.isHuman) {{
            var hips = anim.GetBoneTransform(HumanBodyBones.Hips);
            if (hips != null && hips.parent != null) avatarArmature = hips.parent;
        }}
    }}
    if (avatarArmature == null) return "ERR:AVATAR_ARMATURE_NOT_FOUND";
    var outfitArm = subject.transform.Find("Armature");
    var attachGo = outfitArm != null ? outfitArm.gameObject : subject;
    var comp = attachGo.GetComponent(maType);
    if (comp == null) comp = Undo.AddComponent(attachGo, maType);
    var so = new SerializedObject(comp);
    var mt = so.FindProperty("mergeTarget");
    if (mt != null) {{
        var rp = mt.FindPropertyRelative("referencePath");
        if (rp != null) rp.stringValue = AnimationUtility.CalculateTransformPath(avatarArmature, targetGo.transform);
    }}
    so.ApplyModifiedProperties();
    EditorUtility.SetDirty(comp);
    return "OK:MERGE_ARMATURE on " + attachGo.name + " -> " + avatarArmature.name;
}} else if (act == "object_toggle") {{
    var miType = findType("nadena.dev.modular_avatar.core.ModularAvatarMenuItem");
    var otType = findType("nadena.dev.modular_avatar.core.ModularAvatarObjectToggle");
    var instType = findType("nadena.dev.modular_avatar.core.ModularAvatarMenuInstaller");
    if (miType == null || otType == null) return "ERR:MODULAR_AVATAR_NOT_INSTALLED";

    var toggleName = string.IsNullOrEmpty(menuLabel) ? subject.name : menuLabel;
    var holderGo = new GameObject(toggleName);
    Undo.RegisterCreatedObjectUndo(holderGo, "AssetVault Create MA Object Toggle");
    holderGo.transform.SetParent(targetGo.transform, false);
    if (instType != null) Undo.AddComponent(holderGo, instType);
    var mi = Undo.AddComponent(holderGo, miType);
    var miSo = new SerializedObject(mi);
    var ctrlP = miSo.FindProperty("Control");
    if (ctrlP != null) {{
        var nameP = ctrlP.FindPropertyRelative("name");
        if (nameP != null) nameP.stringValue = toggleName;
        var typeP = ctrlP.FindPropertyRelative("type");
        if (typeP != null) typeP.intValue = 102; // VRCExpressionsMenu.Control.ControlType.Toggle
        var valP = ctrlP.FindPropertyRelative("value");
        if (valP != null) valP.floatValue = 1f;
    }}
    var isDefP = miSo.FindProperty("isDefault");
    if (isDefP != null) isDefP.boolValue = defaultOn;
    var autoParam = miSo.FindProperty("automaticValue");
    if (autoParam != null) autoParam.boolValue = true;
    miSo.ApplyModifiedProperties();
    EditorUtility.SetDirty(mi);

    var ot = Undo.AddComponent(holderGo, otType);
    var otSo = new SerializedObject(ot);
    var objs = otSo.FindProperty("m_objects") ?? otSo.FindProperty("Objects");
    if (objs == null || !objs.isArray) return "ERR:MA_OBJECT_TOGGLE_PROP_NOT_FOUND";
    objs.InsertArrayElementAtIndex(0);
    var el = objs.GetArrayElementAtIndex(0);
    var objRef = el.FindPropertyRelative("Object");
    if (objRef != null) {{
        var rp = objRef.FindPropertyRelative("referencePath");
        if (rp != null) rp.stringValue = AnimationUtility.CalculateTransformPath(subject.transform, targetGo.transform);
    }}
    var activeP = el.FindPropertyRelative("Active");
    if (activeP != null) activeP.boolValue = true;
    otSo.ApplyModifiedProperties();
    EditorUtility.SetDirty(ot);
    return "OK:OBJECT_TOGGLE created " + holderGo.name + " controlling " + subject.name + " (defaultOn=" + defaultOn + ")";
}} else if (act == "bone_proxy") {{
    var bpType = findType("nadena.dev.modular_avatar.core.ModularAvatarBoneProxy");
    if (bpType == null) return "ERR:MODULAR_AVATAR_NOT_INSTALLED";
    HumanBodyBones hb = HumanBodyBones.Head;
    if (!System.Enum.TryParse<HumanBodyBones>(boneNeedle, true, out hb)) {{
        return "ERR:INVALID_HUMANOID_BONE:" + boneNeedle;
    }}
    Transform boneTr = null;
    var anim = targetGo.GetComponent<Animator>();
    if (anim != null && anim.isHuman) {{
        boneTr = anim.GetBoneTransform(hb);
    }}
    if (boneTr == null) return "ERR:HUMANOID_BONE_NOT_FOUND:" + boneNeedle;
    var comp = subject.GetComponent(bpType);
    if (comp == null) comp = Undo.AddComponent(subject, bpType);
    Undo.RecordObject(comp, "AssetVault Configure MA Bone Proxy");
    var targetProp = bpType.GetProperty("target");
    if (targetProp != null && targetProp.CanWrite) {{
        targetProp.SetValue(comp, boneTr, null);
    }} else {{
        var so = new SerializedObject(comp);
        var brP = so.FindProperty("boneReference");
        if (brP != null) brP.intValue = (int)hb;
        var spP = so.FindProperty("subPath");
        if (spP != null) spP.stringValue = "";
        so.ApplyModifiedProperties();
    }}
    EditorUtility.SetDirty(comp);
    return "OK:BONE_PROXY on " + subject.name + " -> " + boneTr.name + " (" + hb + ")";
}} else if (act == "mesh_settings") {{
    var msType = findType("nadena.dev.modular_avatar.core.ModularAvatarMeshSettings");
    if (msType == null) return "ERR:MODULAR_AVATAR_NOT_INSTALLED";
    Transform anchorTr = null;
    var anim = targetGo.GetComponent<Animator>();
    if (anim != null && anim.isHuman) {{
        HumanBodyBones hb = HumanBodyBones.Chest;
        if (System.Enum.TryParse<HumanBodyBones>(boneNeedle, true, out hb)) {{
            anchorTr = anim.GetBoneTransform(hb);
        }}
    }}
    if (anchorTr == null) return "ERR:ANCHOR_BONE_NOT_FOUND:" + boneNeedle;
    var comp = subject.GetComponent(msType);
    if (comp == null) comp = Undo.AddComponent(subject, msType);
    var so = new SerializedObject(comp);
    var pa = so.FindProperty("ProbeAnchor") ?? so.FindProperty("probeAnchor");
    if (pa == null) return "ERR:MA_PROBE_ANCHOR_PROP_NOT_FOUND";
    var rp = pa.FindPropertyRelative("referencePath");
    if (rp != null) rp.stringValue = AnimationUtility.CalculateTransformPath(anchorTr, targetGo.transform);
    var inheritPA = so.FindProperty("InheritProbeAnchor") ?? so.FindProperty("inheritProbeAnchor");
    if (inheritPA != null) inheritPA.enumValueIndex = 1; // Set
    so.ApplyModifiedProperties();
    EditorUtility.SetDirty(comp);
    return "OK:MESH_SETTINGS on " + subject.name + " | ProbeAnchor=" + anchorTr.name;
}}
return "ERR:UNKNOWN_MA_ACTION:" + act;
"#,
                def_on = if default_on { "true" } else { "false" }
            );

            match mcp.csharp(&code).await {
                Ok(out) if out.trim() == "PROJECT_MISMATCH" => Some(ExtraToolOutcome {
                    ok: false,
                    summary: "已拦截：Unity 当前工程与对话绑定工程不一致".to_string(),
                    result_json: json!({ "error": "PROJECT_MISMATCH" }),
                    screenshot_url: None,
                    vision_data_url: None,
                }),
                Ok(out) if out.starts_with("ERR:") => Some(ExtraToolOutcome {
                    ok: false,
                    summary: truncate_str(&out, 120),
                    result_json: json!({ "error": out }),
                    screenshot_url: None,
                    vision_data_url: None,
                }),
                Ok(out) => Some(ExtraToolOutcome {
                    ok: true,
                    summary: format!("已配置 Modular Avatar（{action}，支持 Ctrl+Z 撤销）"),
                    result_json: json!({ "ok": true, "detail": truncate_str(&out, 2000) }),
                    screenshot_url: None,
                    vision_data_url: None,
                }),
                Err(e) => Some(ExtraToolOutcome {
                    ok: false,
                    summary: format!("Modular Avatar 配置失败：{}", e.message),
                    result_json: json!({ "error": e.message }),
                    screenshot_url: None,
                    vision_data_url: None,
                }),
            }
        }

        _ => None,
    }
}

fn decode_base64_simple(input: &str) -> Option<Vec<u8>> {
    let mut buf: Vec<u8> = Vec::with_capacity(input.len() * 3 / 4);
    let mut vals = [0u8; 4];
    let mut count = 0usize;
    let mut pad = 0usize;
    for b in input.bytes() {
        let v = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            b'=' => {
                pad += 1;
                0
            }
            b' ' | b'\r' | b'\n' | b'\t' => continue,
            _ => return None,
        };
        vals[count] = v;
        count += 1;
        if count == 4 {
            buf.push((vals[0] << 2) | (vals[1] >> 4));
            if pad < 2 {
                buf.push((vals[1] << 4) | (vals[2] >> 2));
            }
            if pad == 0 {
                buf.push((vals[2] << 6) | vals[3]);
            }
            count = 0;
            pad = 0;
        }
    }
    Some(buf)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn make_temp_dir(label: &str) -> std::path::PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock")
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("av-modding-tools-{label}-{nanos}"));
        std::fs::create_dir_all(&dir).expect("create temp dir");
        dir
    }

    #[test]
    fn csharp_preflight_catches_common_llm_mistakes() {
        assert!(validate_unity_csharp_preflight("using UnityEngine;\nreturn \"ok\";").is_err());
        assert!(validate_unity_csharp_preflight("public class Helper { }").is_err());
        assert!(validate_unity_csharp_preflight("var out = new System.Text.StringBuilder();").is_err());
        assert!(validate_unity_csharp_preflight("int out = 0;").is_err());
        // Must NOT false-positive on C# 8+ using-var or string literals / comments
        assert!(validate_unity_csharp_preflight(
            "using var stream = new System.IO.MemoryStream();\n// var out = comment\nreturn \"var out = ok\";"
        )
        .is_ok());
        assert!(validate_unity_csharp_preflight(
            "var sb = new System.Text.StringBuilder();\nreturn sb.ToString();"
        )
        .is_ok());
    }

    #[test]
    fn reads_vpm_manifest_highlights() {
        let dir = make_temp_dir("vpm");
        let pkg_dir = dir.join("Packages");
        std::fs::create_dir_all(&pkg_dir).unwrap();
        std::fs::write(
            pkg_dir.join("vpm-manifest.json"),
            r#"{
                "locked": {
                    "com.vrchat.avatars": { "version": "3.7.5" },
                    "nadena.dev.modular-avatar": { "version": "1.11.2" },
                    "jp.lilxyzw.liltoon": { "version": "1.8.4" },
                    "com.anatawa12.avatar-optimizer": { "version": "1.7.9" }
                }
            }"#,
        )
        .unwrap();

        let parsed = read_installed_unity_packages(dir.to_str().unwrap());
        assert_eq!(parsed.pointer("/highlights/VRCSDK-Avatars"), Some(&json!("3.7.5")));
        assert_eq!(parsed.pointer("/highlights/ModularAvatar"), Some(&json!("1.11.2")));
        assert_eq!(parsed.pointer("/highlights/lilToon"), Some(&json!("1.8.4")));
        assert_eq!(parsed.pointer("/highlights/AAO"), Some(&json!("1.7.9")));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn extra_tools_gate_write_tools_and_have_trilingual_labels() {
        let ro = extra_tool_definitions(false);
        let rw = extra_tool_definitions(true);
        assert_eq!(ro.len(), 7);
        assert_eq!(rw.len(), 11);
        assert!(is_unity_write_tool("unity_modify_blendshapes"));
        assert!(is_unity_write_tool("unity_backup_avatar_in_scene"));
        assert!(is_unity_write_tool("execute_unity_csharp"));
        assert!(!is_unity_write_tool("inspect_unity_physbones"));

        for tool in &rw {
            let name = tool.pointer("/function/name").and_then(|v| v.as_str()).unwrap();
            for loc in ["zh-CN", "en-US", "ja-JP"] {
                let lbl = extra_tool_display_label(name, &json!({ "itemId": 7, "angle": "face" }), loc);
                assert!(lbl.is_some(), "missing label for {name} in {loc}");
            }
        }
    }

    #[test]
    fn unity_backup_avatar_in_scene_is_gated_and_labeled() {
        let ro_names: Vec<&str> = extra_tool_definitions(false)
            .into_iter()
            .filter_map(|t| t.pointer("/function/name").and_then(|v| v.as_str()).map(ToString::to_string))
            .collect::<Vec<_>>()
            .leak()
            .iter()
            .map(String::as_str)
            .collect();
        let rw = extra_tool_definitions(true);
        assert!(!ro_names.contains(&"unity_backup_avatar_in_scene"));
        assert!(rw
            .iter()
            .any(|t| t.pointer("/function/name").and_then(|v| v.as_str()) == Some("unity_backup_avatar_in_scene")));
        assert!(is_unity_write_tool("unity_backup_avatar_in_scene"));

        let zh = extra_tool_display_label("unity_backup_avatar_in_scene", &json!({}), "zh-CN").unwrap();
        let en = extra_tool_display_label("unity_backup_avatar_in_scene", &json!({}), "en-US").unwrap();
        let ja = extra_tool_display_label("unity_backup_avatar_in_scene", &json!({}), "ja-JP").unwrap();
        assert!(zh.contains("备份"));
        assert!(en.contains("Back up"));
        assert!(ja.contains("バックアップ"));

        let zh_named = extra_tool_display_label(
            "unity_backup_avatar_in_scene",
            &json!({ "targetAvatarName": "Manuka" }),
            "zh-CN",
        )
        .unwrap();
        assert!(zh_named.contains("Manuka"));
    }

    #[test]
    fn readme_scoring_prefers_chinese_or_readme_over_license() {
        assert!(score_readme_candidate("Readme_ZH.txt") > score_readme_candidate("LICENSE.txt"));
        assert!(score_readme_candidate("説明書.txt") > score_readme_candidate("notes/foo.txt"));
        assert_eq!(score_readme_candidate("model.fbx"), -1);
    }

    #[test]
    fn system_prompt_contains_sop_and_auto_skills() {
        let dir = make_temp_dir("sysprompt");
        let prompt = build_agent_system_prompt(
            &dir,
            &SystemPromptContext {
                allow_unity_write: true,
                require_write_approval: false,
                custom_instructions: "常用素体 Manuka，主 FX 统一 WD OFF",
                thread_proj_name: "ManukaProject",
                project_path: Some("E:/vrc/manuka"),
                avatar_name: Some("Manuka"),
                selected_item_hint: Some("itemId=42「Test Dress」"),
                locale: "zh-CN",
                locale_rule: None,
                pinned_skill_ids: &[],
                auto_skill_ids: &["vrc-outfit-fitting-clipping".to_string()],
                context_summary: "",
                goal_json: None,
            },
        );
        assert!(prompt.contains("先查证、零编造"));
        assert!(prompt.contains("非破坏性优先"));
        assert!(prompt.contains("read_item_readme"));
        assert!(prompt.contains("unity_backup_avatar_in_scene"));
        assert!(prompt.contains("MULTIPLE_ACTIVE_AVATARS"));
        assert!(prompt.contains("写入后强制结构化变更日志"));
        assert!(prompt.contains("vrc-outfit-fitting-clipping"));
        assert!(prompt.contains("常用素体 Manuka"));
        assert!(prompt.contains("ManukaProject"));

        let ro_prompt = build_agent_system_prompt(
            &dir,
            &SystemPromptContext {
                allow_unity_write: false,
                require_write_approval: false,
                custom_instructions: "",
                thread_proj_name: "ManukaProject",
                project_path: Some("E:/vrc/manuka"),
                avatar_name: Some("Manuka"),
                selected_item_hint: None,
                locale: "zh-CN",
                locale_rule: None,
                pinned_skill_ids: &[],
                auto_skill_ids: &[],
                context_summary: "",
                goal_json: None,
            },
        );
        assert!(!ro_prompt.contains("写入后强制结构化变更日志"));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
