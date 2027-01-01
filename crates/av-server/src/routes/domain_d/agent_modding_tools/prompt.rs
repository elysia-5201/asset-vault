use super::super::agent_skills;
use super::SystemPromptContext;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::Path as StdPath;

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
        "   - 当用户选中或附带了 BOOTH 素材询问安装/穿戴/配置方法时，除 `get_item_details` 外，**主动调用 `read_item_readme`** 读取压缩包内的 `Readme.txt` / `説明書.txt` 或图片版说明书（PNG/JPG/WebP），严格遵循原作者的穿戴说明与 Shrink 提示。".to_string(),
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

