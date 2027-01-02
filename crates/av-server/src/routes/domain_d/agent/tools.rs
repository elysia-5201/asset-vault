use super::config::AgentConfig;
use super::super::agent_modding_tools::{self, ExtraToolOutcome};
use super::super::agent_skills;
use super::super::common::{
    base64_encode, unity_endpoint_plan, unity_project_guard, UnityMcpClient,
};
use crate::routes::domain_a::common::{get_item_detail, list_items_impl, parse_item_query};
use crate::state::AppState;
use av_core::error::AppError;
use serde_json::{json, Value};
use std::collections::HashMap;

pub(super) fn agent_tool_definitions(allow_unity_write: bool) -> Vec<Value> {
    let mut tools = vec![
        json!({
            "type": "function",
            "function": {
                "name": "get_unity_context",
                "description": "读取当前连接的 Unity 编辑器状态、工程路径、活跃场景以及当前在 Unity 中选中的物体或资源路径。",
                "parameters": {
                    "type": "object",
                    "properties": {},
                    "additionalProperties": false
                }
            }
        }),
        json!({
            "type": "function",
            "function": {
                "name": "check_unity_console",
                "description": "读取 Unity Console 控制台最新的报错（Errors，可选含 Warnings），用于排查编译错误、Shader 报错、NDMF/MA 警告或 VRChat SDK 上传报错。",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "count": { "type": "integer", "description": "最多读取条数（默认 20）" },
                        "includeWarnings": { "type": "boolean", "description": "是否同时读取 Warning 警告日志（排查 NDMF/MA/VRCSDK 警告时传 true）" }
                    }
                }
            }
        }),
        json!({
            "type": "function",
            "function": {
                "name": "inspect_unity_avatar",
                "description": "只读诊断 Unity 当前场景中选中物体（或主 Avatar 根节点）的结构：列出 SkinnedMeshRenderer、材质与 Shader 名称、粉红/缺失 Shader、Missing Scripts 数量、PhysBone 与 Modular Avatar 组件数量、BlendShape 数量。",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "rootName": { "type": "string", "description": "可选：指定场景中 Avatar 根物体名称；留空则自动检查当前选中物体或首个 Avatar" }
                    }
                }
            }
        }),
        json!({
            "type": "function",
            "function": {
                "name": "search_vault_items",
                "description": "在本地 AssetVault 素材库中搜索素材（支持中文、日文、英文跨语言检索）。",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "query": { "type": "string", "description": "搜索关键词（支持中文/日文/英文）" },
                        "limit": { "type": "integer", "description": "返回数量上限（1-15，默认 8）" }
                    },
                    "required": ["query"]
                }
            }
        }),
        json!({
            "type": "function",
            "function": {
                "name": "get_item_details",
                "description": "读取指定素材 ID 的详细信息：原标题、中文译名、BOOTH 商品说明、适配素体、本地压缩包列表与包内文件/unitypackage 资源清单。",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "itemId": { "type": "integer", "description": "素材库中的 itemId" }
                    },
                    "required": ["itemId"]
                }
            }
        }),
        json!({
            "type": "function",
            "function": {
                "name": "ping_unity_asset",
                "description": "在 Unity Project 窗口中高亮并选中某个资源路径（如 Assets/...）。",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "assetPath": { "type": "string", "description": "以 Assets/ 开头的资源路径" }
                    },
                    "required": ["assetPath"]
                }
            }
        }),
        json!({
            "type": "function",
            "function": {
                "name": "read_skill",
                "description": "按需读取内置或用户自定义的 Unity / VRChat 改模技能文档（如 modular-avatar、vrc-outfit-fitting-clipping、vrc-preupload-audit、vrc-physbone-optimize、liltoon-shader-setup、vrc-expressions-fx、vrcfury-and-tools、unity-mcp-csharp），获取精确组件名、排查清单与最佳实践。",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "id": { "type": "string", "description": "技能 ID（见系统提示词中的可用技能列表）" }
                    },
                    "required": ["id"]
                }
            }
        }),
        json!({
            "type": "function",
            "function": {
                "name": "ask_user",
                "description": "当用户需求或偏好存在多种合理方案（例如防穿模方式选择、目标服装/着色器/预设选择）时，弹出交互式选项卡片让用户直接点选确认，避免输出冗长的纯文本问卷。",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "question": { "type": "string", "description": "简洁明确的问题" },
                        "options": {
                            "type": "array",
                            "description": "候选项列表",
                            "items": {
                                "type": "object",
                                "properties": {
                                    "id": { "type": "string" },
                                    "label": { "type": "string" },
                                    "description": { "type": "string" }
                                },
                                "required": ["id", "label"]
                            }
                        },
                        "allowCustom": { "type": "boolean", "description": "是否允许用户输入自定义文本补充" },
                        "multiSelect": { "type": "boolean", "description": "是否允许多选" }
                    },
                    "required": ["question", "options"]
                }
            }
        }),
        json!({
            "type": "function",
            "function": {
                "name": "update_goal",
                "description": "创建或更新当前多步改模任务的持久化目标与步骤进度清单（在开始复杂任务、步骤状态变更、受阻或全部完成时调用）。",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "objective": { "type": "string", "description": "当前任务的总体目标" },
                        "phase": {
                            "type": "string",
                            "enum": ["active", "paused", "blocked", "complete"],
                            "description": "任务阶段：active / paused / blocked / complete"
                        },
                        "steps": {
                            "type": "array",
                            "description": "有序步骤清单",
                            "items": {
                                "type": "object",
                                "properties": {
                                    "id": { "type": "string" },
                                    "title": { "type": "string" },
                                    "status": {
                                        "type": "string",
                                        "enum": ["pending", "in_progress", "done", "skipped", "blocked"]
                                    },
                                    "note": { "type": "string" }
                                },
                                "required": ["id", "title", "status"]
                            }
                        },
                        "maxGoalRounds": {
                            "type": "integer",
                            "description": "可选：允许的最大工具调用轮次（6-16，默认 10）"
                        }
                    },
                    "required": ["objective", "phase", "steps"]
                }
            }
        }),
    ];

    tools.extend(agent_modding_tools::extra_tool_definitions(allow_unity_write));

    if allow_unity_write {
        tools.push(json!({
            "type": "function",
            "function": {
                "name": "execute_unity_csharp",
                "description": "【兜底高级工具】在当前 Unity 编辑器中直接执行一段编辑器 C# 代码。注意：常见任务请优先使用专用工具（inspect_unity_blendshapes / inspect_unity_materials / audit_avatar_setup / unity_modify_blendshapes / unity_fix_materials / unity_setup_modular_avatar），仅在专用工具无法覆盖时才使用本工具。代码运行在方法体内：禁止写 using 语句和顶级 class/struct 声明；除 UnityEngine/UnityEditor 常用类外，System.Collections.Generic.List/HashSet、System.Text.StringBuilder、System.Linq 等请一律写完整命名空间；禁止使用 out/ref/in/params 作为变量名；修改对象务必配合 Undo.RecordObject / EditorUtility.SetDirty，并以 return \"...\" 返回结果字符串。",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "code": { "type": "string", "description": "方法体 C# 代码（无 using 语句、写全限定类型、以 return \"...\" 返回）" },
                        "reason": { "type": "string", "description": "简述此段代码的目的" }
                    },
                    "required": ["code"]
                }
            }
        }));
    }

    tools
}

pub(super) fn truncate_str(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        s.to_string()
    } else {
        let mut out: String = s.chars().take(max_chars).collect();
        out.push('…');
        out
    }
}

pub(super) fn tool_display_label(name: &str, args: &Value, locale: &str) -> String {
    if let Some(extra) = agent_modding_tools::extra_tool_display_label(name, args, locale) {
        return extra;
    }
    match (locale, name) {
        ("en-US", "get_unity_context") => {
            "Read Unity editor and selection context".to_string()
        }
        ("ja-JP", "get_unity_context") => {
            "Unity エディタと選択コンテキストを取得".to_string()
        }
        (_, "get_unity_context") => "读取 Unity 编辑器与当前选中上下文".to_string(),

        ("en-US", "check_unity_console") => "Check Unity console errors".to_string(),
        ("ja-JP", "check_unity_console") => "Unity コンソールエラーを確認".to_string(),
        (_, "check_unity_console") => "检查 Unity 控制台报错".to_string(),

        (loc, "inspect_unity_avatar") => {
            let root = args
                .get("rootName")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim();
            match (loc, root.is_empty()) {
                ("en-US", true) => "Inspect current scene Avatar structure & materials".to_string(),
                ("en-US", false) => {
                    format!("Inspect Avatar \"{}\" structure & materials", truncate_str(root, 24))
                }
                ("ja-JP", true) => "現在のシーンの Avatar 構造とマテリアルを診断".to_string(),
                ("ja-JP", false) => {
                    format!("Avatar「{}」の構造とマテリアルを診断", truncate_str(root, 24))
                }
                (_, true) => "诊断当前场景 Avatar 结构与材质".to_string(),
                (_, false) => format!("诊断 Avatar「{}」结构与材质", truncate_str(root, 24)),
            }
        }
        (loc, "search_vault_items") => {
            let q = args
                .get("query")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim();
            match loc {
                "en-US" => format!("Search library for \"{}\"", truncate_str(q, 24)),
                "ja-JP" => format!("ライブラリ検索「{}」", truncate_str(q, 24)),
                _ => format!("搜索素材库「{}」", truncate_str(q, 24)),
            }
        }
        (loc, "get_item_details") => {
            let id = args.get("itemId").and_then(|v| v.as_i64()).unwrap_or(0);
            match loc {
                "en-US" => format!("Read item #{id} notes & file list"),
                "ja-JP" => format!("アイテム #{id} の説明とファイル一覧を取得"),
                _ => format!("读取素材 #{id} 说明与文件清单"),
            }
        }
        (loc, "ping_unity_asset") => {
            let p = args
                .get("assetPath")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim();
            match loc {
                "en-US" => format!("Locate \"{}\" in Unity", truncate_str(p, 36)),
                "ja-JP" => format!("Unity で「{}」をハイライト表示", truncate_str(p, 36)),
                _ => format!("在 Unity 高亮定位「{}」", truncate_str(p, 36)),
            }
        }
        (loc, "read_skill") => {
            let sid = args
                .get("id")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim();
            match loc {
                "en-US" => format!("Load modding skill \"{}\"", truncate_str(sid, 32)),
                "ja-JP" => format!("改変スキル「{}」を読み込み", truncate_str(sid, 32)),
                _ => format!("加载改模技能「{}」", truncate_str(sid, 32)),
            }
        }
        (loc, "execute_unity_csharp") => {
            let r = args
                .get("reason")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim();
            match (loc, r.is_empty()) {
                ("en-US", true) => "Run Unity editor fix script".to_string(),
                ("en-US", false) => format!("Run Unity action: {}", truncate_str(r, 36)),
                ("ja-JP", true) => "Unity エディタ修正スクリプトを実行".to_string(),
                ("ja-JP", false) => format!("Unity 操作を実行: {}", truncate_str(r, 36)),
                (_, true) => "执行 Unity 编辑器修复脚本".to_string(),
                (_, false) => format!("执行 Unity 操作：{}", truncate_str(r, 36)),
            }
        }
        ("en-US", "ask_user") => "Ask user to choose".to_string(),
        ("ja-JP", "ask_user") => "ユーザーに選択を確認".to_string(),
        (_, "ask_user") => "向用户确认选项".to_string(),

        ("en-US", "update_goal") => "Update task goal & checklist".to_string(),
        ("ja-JP", "update_goal") => "タスク目標と進捗を更新".to_string(),
        (_, "update_goal") => "更新任务目标与进度".to_string(),

        ("en-US", other) => format!("Call tool {other}"),
        ("ja-JP", other) => format!("ツール {other} を呼び出し"),
        (_, other) => format!("调用工具 {other}"),
    }
}

const MCP_READ_TIMEOUT_MS: u64 = 25_000;
const MCP_WRITE_TIMEOUT_MS: u64 = 130_000;

fn is_heavy_mcp_tool(name: &str) -> bool {
    agent_modding_tools::is_unity_write_tool(name)
        || matches!(
            name,
            "inspect_unity_avatar"
                | "inspect_unity_blendshapes"
                | "inspect_unity_materials"
                | "audit_avatar_setup"
                | "inspect_unity_hierarchy"
                | "inspect_unity_physbones"
                | "capture_unity_viewport"
        )
}

pub(super) async fn connect_mcp_with_timeout(
    state: &AppState,
    timeout_ms: u64,
) -> Result<UnityMcpClient, AppError> {
    let plan = unity_endpoint_plan(&state.db);
    let mut mcp = UnityMcpClient::new(plan.urls, timeout_ms);
    if let Err(_first_err) = mcp.connect().await {
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        mcp.connect().await?;
    }
    Ok(mcp)
}

pub(super) async fn connect_mcp(state: &AppState) -> Result<UnityMcpClient, AppError> {
    connect_mcp_with_timeout(state, MCP_READ_TIMEOUT_MS).await
}

pub(super) async fn execute_agent_tool(
    state: &AppState,
    cfg: &AgentConfig,
    tool_name: &str,
    args: &Value,
    ctx_project_path: Option<&str>,
    locale: &str,
) -> ExtraToolOutcome {
    let mcp_timeout_ms = if is_heavy_mcp_tool(tool_name) {
        MCP_WRITE_TIMEOUT_MS
    } else {
        MCP_READ_TIMEOUT_MS
    };
    if let Some(outcome) = agent_modding_tools::execute_extra_tool(
        state,
        cfg.allow_unity_write,
        tool_name,
        args,
        ctx_project_path,
        locale,
        connect_mcp_with_timeout(state, mcp_timeout_ms),
    )
    .await
    {
        return outcome;
    }
    let (ok, summary, result_json) =
        execute_core_agent_tool(state, cfg, tool_name, args, ctx_project_path, locale).await;
    ExtraToolOutcome {
        ok,
        summary,
        result_json,
        screenshot_url: None,
        vision_images: Vec::new(),
    }
}

async fn execute_core_agent_tool(
    state: &AppState,
    cfg: &AgentConfig,
    tool_name: &str,
    args: &Value,
    ctx_project_path: Option<&str>,
    locale: &str,
) -> (bool, String, Value) {
    let mcp_err_msg = |msg: &str| match locale {
        "en-US" => format!("Unity MCP disconnected: {msg}"),
        "ja-JP" => format!("Unity MCP 未接続: {msg}"),
        _ => format!("Unity MCP 未连接：{msg}"),
    };
    match tool_name {
        "get_unity_context" => {
            let mut mcp = match connect_mcp(state).await {
                Ok(m) => m,
                Err(e) => {
                    return (
                        false,
                        mcp_err_msg(&e.message),
                        json!({ "connected": false, "error": e.message }),
                    );
                }
            };
            let info = match mcp.editor_info().await {
                Ok(i) => i,
                Err(e) => {
                    let msg = match locale {
                        "en-US" => format!("Failed to read Unity status: {}", e.message),
                        "ja-JP" => format!("Unity 状態の取得に失敗: {}", e.message),
                        _ => format!("读取 Unity 状态失败：{}", e.message),
                    };
                    return (
                        false,
                        msg,
                        json!({ "connected": false, "error": e.message }),
                    );
                }
            };
            let sel_code = r#"
var sb = new System.Text.StringBuilder();
var activeGo = Selection.activeGameObject;
if (activeGo != null) sb.AppendLine("ACTIVE_GO:" + activeGo.name);
foreach (var obj in Selection.objects) {
    if (obj == null) continue;
    var ap = AssetDatabase.GetAssetPath(obj);
    sb.AppendLine("SEL:" + obj.GetType().Name + "|" + obj.name + "|" + (ap ?? ""));
}
var scene = UnityEngine.SceneManagement.SceneManager.GetActiveScene();
foreach (var root in scene.GetRootGameObjects()) {
    sb.AppendLine("ROOT:" + root.name + (root.activeSelf ? "" : " [inactive]"));
}
return sb.ToString();
"#;
            let sel_raw = mcp.csharp(sel_code).await.unwrap_or_default();
            let scene_label = if info.scene_path.is_empty() {
                match locale {
                    "en-US" => "unsaved scene",
                    "ja-JP" => "未保存シーン",
                    _ => "未保存场景",
                }
            } else {
                &info.scene_path
            };
            let summary = match locale {
                "en-US" => format!(
                    "Connected to Unity {} (project: {}, scene: {})",
                    info.unity_version, info.project_name, scene_label
                ),
                "ja-JP" => format!(
                    "Unity {} に接続中（プロジェクト: {}、シーン: {}）",
                    info.unity_version, info.project_name, scene_label
                ),
                _ => format!(
                    "已连接 Unity {}（工程：{}，场景：{}）",
                    info.unity_version, info.project_name, scene_label
                ),
            };
            let installed_pkgs =
                agent_modding_tools::read_installed_unity_packages(&info.project_path);
            (
                true,
                summary,
                json!({
                    "connected": true,
                    "projectName": info.project_name,
                    "projectPath": info.project_path,
                    "unityVersion": info.unity_version,
                    "scenePath": info.scene_path,
                    "isPlaying": info.is_playing,
                    "isCompiling": info.is_compiling,
                    "installedPackages": installed_pkgs,
                    "selectionAndRoots": truncate_str(&sel_raw, 3000),
                }),
            )
        }

        "check_unity_console" => {
            let count = args
                .get("count")
                .and_then(|v| v.as_u64())
                .unwrap_or(20)
                .clamp(1, 50) as usize;
            let include_warnings = args
                .get("includeWarnings")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let mut mcp = match connect_mcp(state).await {
                Ok(m) => m,
                Err(e) => {
                    return (
                        false,
                        mcp_err_msg(&e.message),
                        json!({ "error": e.message }),
                    );
                }
            };
            let errors = mcp.read_console_logs(count, include_warnings).await;
            let summary = if errors.is_empty() {
                match locale {
                    "en-US" => "No matching logs in Unity Console".to_string(),
                    "ja-JP" => "Unity コンソールに該当ログはありません".to_string(),
                    _ => "Unity 控制台当前无报错/告警日志".to_string(),
                }
            } else {
                match locale {
                    "en-US" => format!("Found {} Unity Console log(s)", errors.len()),
                    "ja-JP" => format!("Unity コンソールで {} 件のログを検出", errors.len()),
                    _ => format!("读取到 {} 条 Unity 控制台日志", errors.len()),
                }
            };
            (
                true,
                summary,
                json!({
                    "includeWarnings": include_warnings,
                    "errorCount": errors.len(),
                    "errors": errors,
                }),
            )
        }

        "inspect_unity_avatar" => {
            let root_name = args
                .get("rootName")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim();
            let root_b64 = base64_encode(root_name.as_bytes());
            let mut mcp = match connect_mcp_with_timeout(state, MCP_WRITE_TIMEOUT_MS).await {
                Ok(m) => m,
                Err(e) => {
                    return (
                        false,
                        format!("Unity MCP 未连接：{}", e.message),
                        json!({ "error": e.message }),
                    );
                }
            };
            let diag_code = format!(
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
    targetGo = Selection.activeGameObject;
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

var sb = new System.Text.StringBuilder();
sb.AppendLine("TARGET:" + targetGo.name + " (active=" + targetGo.activeInHierarchy + ")");

int missingScripts = 0;
int physBones = 0;
int maComponents = 0;
int vrcFuryComponents = 0;
var missingScriptPaths = new System.Collections.Generic.List<string>();
foreach (var tr in targetGo.GetComponentsInChildren<Transform>(true)) {{
    var comps = tr.GetComponents<Component>();
    foreach (var c in comps) {{
        if (c == null) {{
            missingScripts++;
            if (missingScriptPaths.Count < 15) missingScriptPaths.Add(tr.name);
        }} else {{
            var tn = c.GetType().Name;
            if (tn.Contains("VRCPhysBone") && !tn.Contains("Collider")) physBones++;
            if (tn.StartsWith("ModularAvatar")) maComponents++;
            if (tn.StartsWith("VRCFury")) vrcFuryComponents++;
        }}
    }}
}}
sb.AppendLine("MISSING_SCRIPTS:" + missingScripts + (missingScriptPaths.Count > 0 ? " [" + string.Join(", ", missingScriptPaths) + "]" : ""));
sb.AppendLine("PHYSBONES:" + physBones + " | MODULAR_AVATAR:" + maComponents + " | VRCFURY:" + vrcFuryComponents);

var smrs = targetGo.GetComponentsInChildren<SkinnedMeshRenderer>(true);
var mrs = targetGo.GetComponentsInChildren<MeshRenderer>(true);
int totalBlendShapes = 0;
int brokenMaterials = 0;
int missingMeshes = 0;
int missingMainTex = 0;
int activeSmr = 0;
bool hasAvatarDesc = false;
foreach (var c in targetGo.GetComponents<Component>()) {{
    if (c != null && c.GetType().Name.Contains("VRCAvatarDescriptor")) hasAvatarDesc = true;
}}
sb.AppendLine("VRC_AVATAR_DESCRIPTOR:" + hasAvatarDesc + " | SMR_COUNT:" + smrs.Length + " | MR_COUNT:" + mrs.Length);
int shownSmr = 0;
foreach (var smr in smrs) {{
    if (smr.gameObject.activeInHierarchy && smr.enabled) activeSmr++;
    if (smr.sharedMesh == null) missingMeshes++;
    int bs = smr.sharedMesh != null ? smr.sharedMesh.blendShapeCount : 0;
    totalBlendShapes += bs;
    var mats = smr.sharedMaterials;
    var matDesc = new System.Collections.Generic.List<string>();
    foreach (var mat in mats) {{
        if (mat == null) {{
            brokenMaterials++;
            matDesc.Add("NULL_MAT");
        }} else if (mat.shader == null || mat.shader.name == "Hidden/InternalErrorShader") {{
            brokenMaterials++;
            matDesc.Add(mat.name + "[ERROR_SHADER]");
        }} else {{
            string texTag = "";
            if (mat.HasProperty("_MainTex") && mat.GetTexture("_MainTex") == null) {{
                missingMainTex++;
                texTag = ",noMainTex";
            }}
            matDesc.Add(mat.name + "(" + mat.shader.name + texTag + ")");
        }}
    }}
    if (shownSmr < 30) {{
        sb.AppendLine("  SMR:" + smr.name + " active=" + smr.gameObject.activeInHierarchy + (smr.sharedMesh == null ? " [NULL_MESH]" : "") + " bs=" + bs + " mats=" + string.Join(", ", matDesc));
        shownSmr++;
    }}
}}
int shownMr = 0;
foreach (var mr in mrs) {{
    var mf = mr.GetComponent<MeshFilter>();
    if (mf == null || mf.sharedMesh == null) missingMeshes++;
    var mats = mr.sharedMaterials;
    var matDesc = new System.Collections.Generic.List<string>();
    foreach (var mat in mats) {{
        if (mat == null) {{
            brokenMaterials++;
            matDesc.Add("NULL_MAT");
        }} else if (mat.shader == null || mat.shader.name == "Hidden/InternalErrorShader") {{
            brokenMaterials++;
            matDesc.Add(mat.name + "[ERROR_SHADER]");
        }} else {{
            matDesc.Add(mat.name + "(" + mat.shader.name + ")");
        }}
    }}
    if (shownMr < 15) {{
        sb.AppendLine("  MR:" + mr.name + " active=" + mr.gameObject.activeInHierarchy + " mats=" + string.Join(", ", matDesc));
        shownMr++;
    }}
}}
sb.AppendLine("SUMMARY: activeSMR=" + activeSmr + " | totalBlendShapes=" + totalBlendShapes + " | missingMeshes=" + missingMeshes + " | brokenOrPinkMaterials=" + brokenMaterials + " | matsWithoutMainTex=" + missingMainTex);
return sb.ToString();
"#
            );
            match mcp.csharp(&diag_code).await {
                Ok(report) => {
                    let fallback = match locale {
                        "en-US" => "Avatar diagnostics complete",
                        "ja-JP" => "Avatar 診断完了",
                        _ => "完成 Avatar 结构诊断",
                    };
                    let first = report.lines().next().unwrap_or(fallback);
                    let msg = match locale {
                        "en-US" => format!("Avatar diagnostics complete ({})", truncate_str(first, 60)),
                        "ja-JP" => format!("Avatar 診断完了（{}）", truncate_str(first, 60)),
                        _ => format!("已完成 Avatar 诊断（{}）", truncate_str(first, 60)),
                    };
                    (
                        true,
                        msg,
                        json!({ "report": truncate_str(&report, 5500) }),
                    )
                }
                Err(e) => {
                    let msg = match locale {
                        "en-US" => format!("Avatar diagnostics failed: {}", e.message),
                        "ja-JP" => format!("Avatar 診断に失敗: {}", e.message),
                        _ => format!("Avatar 诊断失败：{}", e.message),
                    };
                    (false, msg, json!({ "error": e.message }))
                }
            }
        }

        "search_vault_items" => {
            let query = args
                .get("query")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim();
            let limit = args
                .get("limit")
                .and_then(|v| v.as_i64())
                .unwrap_or(8)
                .clamp(1, 15);
            let mut raw = HashMap::new();
            raw.insert("q".to_string(), query.to_string());
            raw.insert("limit".to_string(), limit.to_string());
            let iq = parse_item_query(&raw);
            let res = state
                .db
                .conn()
                .and_then(|conn| list_items_impl(&conn, &iq));
            match res {
                Ok(v) => {
                    let total = v.get("total").and_then(|x| x.as_i64()).unwrap_or(0);
                    let compact: Vec<Value> = v
                        .get("items")
                        .and_then(|x| x.as_array())
                        .map(|arr| {
                            arr.iter()
                                .map(|it| {
                                    json!({
                                        "id": it.get("id"),
                                        "title": it.get("title"),
                                        "titleZh": it.get("titleZh"),
                                        "shopName": it.get("shopName"),
                                        "category": it.pointer("/category/subCategoryName").or_else(|| it.pointer("/category/categoryName")),
                                        "avatars": it.get("avatars"),
                                        "assetCount": it.get("assetCount"),
                                    })
                                })
                                .collect()
                        })
                        .unwrap_or_default();
                    let msg = match locale {
                        "en-US" => format!(
                            "Search \"{query}\" matched {total} item(s) (returned {})",
                            compact.len()
                        ),
                        "ja-JP" => format!(
                            "検索「{query}」で {total} 件ヒット（{} 件取得）",
                            compact.len()
                        ),
                        _ => format!("搜索「{query}」命中 {total} 条（返回 {} 条）", compact.len()),
                    };
                    (
                        true,
                        msg,
                        json!({ "total": total, "items": compact }),
                    )
                }
                Err(e) => {
                    let msg = match locale {
                        "en-US" => format!("Library search failed: {}", e.message),
                        "ja-JP" => format!("ライブラリ検索に失敗: {}", e.message),
                        _ => format!("搜索素材库失败：{}", e.message),
                    };
                    (false, msg, json!({ "error": e.message }))
                }
            }
        }

        "get_item_details" => {
            let item_id = args.get("itemId").and_then(|v| v.as_i64()).unwrap_or(0);
            if item_id <= 0 {
                let msg = match locale {
                    "en-US" => "Invalid itemId",
                    "ja-JP" => "itemId が無効です",
                    _ => "itemId 无效",
                };
                return (
                    false,
                    msg.to_string(),
                    json!({ "error": "itemId must be a positive integer" }),
                );
            }
            let detail_res = state.db.conn().and_then(|conn| {
                let d = get_item_detail(&conn, item_id)?;
                let mut entries: Vec<String> = Vec::new();
                if let Ok(mut stmt) = conn.prepare(
                    "SELECT e.entry_path FROM assets a JOIN archive_entries e ON e.asset_id=a.id \
                     WHERE a.item_id=?1 AND a.status<>'trashed' AND e.is_dir=0 ORDER BY e.id LIMIT 45",
                ) {
                    if let Ok(rows) = stmt.query_map([item_id], |r| r.get::<_, String>(0)) {
                        entries.extend(rows.filter_map(|r| r.ok()));
                    }
                }
                let mut upkg_paths: Vec<String> = Vec::new();
                if let Ok(mut stmt) = conn.prepare(
                    "SELECT u.asset_path FROM assets a JOIN unitypackage_assets u ON u.asset_id=a.id \
                     WHERE a.item_id=?1 AND a.status<>'trashed' ORDER BY u.id LIMIT 45",
                ) {
                    if let Ok(rows) = stmt.query_map([item_id], |r| r.get::<_, String>(0)) {
                        upkg_paths.extend(rows.filter_map(|r| r.ok()));
                    }
                }
                Ok((d, entries, upkg_paths))
            });
            match detail_res {
                Ok((Some(d), entries, upkg_paths)) => {
                    let title = d
                        .pointer("/item/title")
                        .and_then(|v| v.as_str())
                        .unwrap_or("");
                    let title_zh = d
                        .pointer("/item/title_zh")
                        .and_then(|v| v.as_str())
                        .unwrap_or("");
                    let desc = d
                        .pointer("/item/description")
                        .and_then(|v| v.as_str())
                        .unwrap_or("");
                    let desc_zh = d
                        .pointer("/item/description_zh")
                        .and_then(|v| v.as_str())
                        .unwrap_or("");
                    let assets: Vec<Value> = d
                        .get("assets")
                        .and_then(|v| v.as_array())
                        .map(|arr| {
                            arr.iter()
                                .map(|a| {
                                    json!({
                                        "id": a.get("id"),
                                        "container": a.get("container"),
                                        "path": a.get("path"),
                                        "size": a.get("size"),
                                    })
                                })
                                .collect()
                        })
                        .unwrap_or_default();
                    let msg = match locale {
                        "en-US" => format!(
                            "Loaded item #{item_id} \"{}\" details & files",
                            truncate_str(title, 32)
                        ),
                        "ja-JP" => format!(
                            "アイテム #{item_id}「{}」の詳細とファイル一覧を取得",
                            truncate_str(title, 32)
                        ),
                        _ => format!("已读取素材 #{item_id}「{}」详情与文件列表", truncate_str(title, 32)),
                    };
                    (
                        true,
                        msg,
                        json!({
                            "id": item_id,
                            "title": title,
                            "titleZh": title_zh,
                            "shopName": d.pointer("/item/shop_name"),
                            "sourceUrl": d.pointer("/item/source_url"),
                            "category": d.get("category"),
                            "avatars": d.get("avatars"),
                            "description": truncate_str(desc, 2600),
                            "descriptionZh": truncate_str(desc_zh, 2600),
                            "assets": assets,
                            "archiveEntriesSample": entries,
                            "unitypackageAssetsSample": upkg_paths,
                        }),
                    )
                }
                Ok((None, _, _)) => {
                    let msg = match locale {
                        "en-US" => format!("Item #{item_id} not found"),
                        "ja-JP" => format!("アイテム #{item_id} が見つかりません"),
                        _ => format!("未找到素材 #{item_id}"),
                    };
                    (false, msg, json!({ "error": "item not found" }))
                }
                Err(e) => {
                    let msg = match locale {
                        "en-US" => format!("Failed to read item details: {}", e.message),
                        "ja-JP" => format!("アイテム詳細の取得に失敗: {}", e.message),
                        _ => format!("读取素材详情失败：{}", e.message),
                    };
                    (false, msg, json!({ "error": e.message }))
                }
            }
        }

        "ping_unity_asset" => {
            let asset_path = args
                .get("assetPath")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim();
            if asset_path.is_empty() {
                let msg = match locale {
                    "en-US" => "assetPath is required",
                    "ja-JP" => "assetPath が空です",
                    _ => "assetPath 不能为空",
                };
                return (
                    false,
                    msg.to_string(),
                    json!({ "error": "assetPath required" }),
                );
            }
            let mut mcp = match connect_mcp(state).await {
                Ok(m) => m,
                Err(e) => {
                    return (
                        false,
                        mcp_err_msg(&e.message),
                        json!({ "error": e.message }),
                    );
                }
            };
            let b64 = base64_encode(asset_path.as_bytes());
            let code = format!(
                "var p = System.Text.Encoding.UTF8.GetString(System.Convert.FromBase64String(\"{b64}\"));\n\
                 var obj = AssetDatabase.LoadMainAssetAtPath(p);\n\
                 if (obj == null) return \"NOT_FOUND\";\n\
                 EditorGUIUtility.PingObject(obj);\n\
                 Selection.activeObject = obj;\n\
                 return \"OK:\" + p;"
            );
            match mcp.csharp(&code).await {
                Ok(r) if r.starts_with("OK:") => {
                    let msg = match locale {
                        "en-US" => format!("Located in Unity Project window: {asset_path}"),
                        "ja-JP" => format!("Unity Project ウィンドウで選択: {asset_path}"),
                        _ => format!("已在 Unity Project 窗口定位：{asset_path}"),
                    };
                    (true, msg, json!({ "ok": true, "path": asset_path }))
                }
                Ok(r) => {
                    let msg = match locale {
                        "en-US" => format!("Asset not found in Unity project: {asset_path}"),
                        "ja-JP" => format!("Unity プロジェクト内にアセットが見つかりません: {asset_path}"),
                        _ => format!("Unity 工程中未找到资源：{asset_path}"),
                    };
                    (false, msg, json!({ "ok": false, "detail": r }))
                }
                Err(e) => {
                    let msg = match locale {
                        "en-US" => format!("Failed to locate asset: {}", e.message),
                        "ja-JP" => format!("アセットの選択に失敗: {}", e.message),
                        _ => format!("定位失败：{}", e.message),
                    };
                    (false, msg, json!({ "error": e.message }))
                }
            }
        }

        "execute_unity_csharp" => {
            if !cfg.allow_unity_write {
                let (summary, err) = match locale {
                    "en-US" => (
                        "Blocked write: \"Allow Unity Writes\" is currently disabled",
                        "Read-only safety mode: \"Allow Unity Writes\" is disabled. Provide manual steps or ask the user to enable it in the header.",
                    ),
                    "ja-JP" => (
                        "書き込みをブロック：「Unity 変更を許可」が無効です",
                        "読み取り専用モードです。「Unity 変更を許可」が無効なため、手動手順を案内するかヘッダーで有効にするよう伝えてください。",
                    ),
                    _ => (
                        "已拦截修改：当前未开启「允许修改 Unity」",
                        "只读安全模式：用户未开启「允许修改 Unity」。请给出清晰的手动操作步骤或提醒用户在助手顶部开启该开关。",
                    ),
                };
                return (
                    false,
                    summary.to_string(),
                    json!({ "error": err }),
                );
            }
            let code = args.get("code").and_then(|v| v.as_str()).unwrap_or("").trim();
            let default_reason = match locale {
                "en-US" => "Run Unity fix script",
                "ja-JP" => "Unity 修正スクリプトを実行",
                _ => "执行 Unity 修复脚本",
            };
            let reason = args
                .get("reason")
                .and_then(|v| v.as_str())
                .unwrap_or(default_reason);
            if code.is_empty() {
                let msg = match locale {
                    "en-US" => "code is required",
                    "ja-JP" => "code が空です",
                    _ => "code 不能为空",
                };
                return (
                    false,
                    msg.to_string(),
                    json!({ "error": "code required" }),
                );
            }
            if let Err(syntax_hint) = agent_modding_tools::validate_unity_csharp_preflight(code) {
                let msg = match locale {
                    "en-US" => format!("Pre-flight C# syntax check failed: {syntax_hint}"),
                    "ja-JP" => format!("C# 事前構文チェック失敗: {syntax_hint}"),
                    _ => format!("C# 预检未通过：{syntax_hint}"),
                };
                return (
                    false,
                    msg,
                    json!({
                        "error": syntax_hint,
                        "hint": "请按上述提示修正代码后重试，或优先使用专用工具（unity_modify_blendshapes / unity_fix_materials / unity_setup_modular_avatar）。"
                    }),
                );
            }
            let mut mcp = match connect_mcp_with_timeout(state, MCP_WRITE_TIMEOUT_MS).await {
                Ok(m) => m,
                Err(e) => {
                    return (
                        false,
                        mcp_err_msg(&e.message),
                        json!({ "error": e.message }),
                    );
                }
            };
            let Some(target_project_path) = ctx_project_path
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string)
            else {
                let msg = match locale {
                    "en-US" => "Blocked execution: a bound Unity project path is required before executing C#",
                    "ja-JP" => "実行をブロック：C# を実行するには紐付け済みの Unity プロジェクトパスが必要です",
                    _ => "已拦截执行：必须先绑定目标 Unity 工程路径后才能执行 C#",
                };
                return (false, msg.to_string(), json!({ "error": "NO_UNITY_PROJECT" }));
            };
            let guarded = format!("{}\n{code}", unity_project_guard(&target_project_path));
            match mcp.csharp(&guarded).await {
                Ok(out) if out.trim() == "PROJECT_MISMATCH" => {
                    let msg = match locale {
                        "en-US" => "Blocked execution: open Unity project does not match this thread's bound project",
                        "ja-JP" => "実行をブロック：現在開いている Unity プロジェクトがこのスレッドの紐付け先と一致しません",
                        _ => "已拦截执行：当前打开的 Unity 工程与对话绑定的工程不一致",
                    };
                    (false, msg.to_string(), json!({ "error": "PROJECT_MISMATCH" }))
                }
                Ok(out) => {
                    let msg = match locale {
                        "en-US" => format!("Executed in Unity: {reason}"),
                        "ja-JP" => format!("Unity で実行しました: {reason}"),
                        _ => format!("已在 Unity 执行：{reason}"),
                    };
                    (true, msg, json!({ "ok": true, "result": truncate_str(&out, 4000) }))
                }
                Err(e) => {
                    let msg = match locale {
                        "en-US" => format!("Unity C# execution failed: {}", e.message),
                        "ja-JP" => format!("Unity C# の実行に失敗: {}", e.message),
                        _ => format!("Unity C# 执行失败：{}", e.message),
                    };
                    (false, msg, json!({ "error": e.message }))
                }
            }
        }

        "unity_backup_avatar_in_scene" => {
            if !cfg.allow_unity_write {
                let (summary, err) = match locale {
                    "en-US" => (
                        "Blocked scene backup: \"Allow Unity Writes\" is currently disabled",
                        "Read-only safety mode: \"Allow Unity Writes\" is disabled. Enable it in the header before backing up the scene avatar.",
                    ),
                    "ja-JP" => (
                        "バックアップをブロック：「Unity 変更を許可」が無効です",
                        "読み取り専用モードです。「Unity 変更を許可」を有効にしてから実行してください。",
                    ),
                    _ => (
                        "已拦截备份：当前未开启「允许修改 Unity」",
                        "只读安全模式：用户未开启「允许修改 Unity」。",
                    ),
                };
                return (false, summary.to_string(), json!({ "error": err }));
            }
            let Some(target_project_path) = ctx_project_path
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string)
            else {
                let msg = match locale {
                    "en-US" => "Blocked backup: a bound Unity project path is required",
                    "ja-JP" => "バックアップをブロック：紐付け済みの Unity プロジェクトパスが必要です",
                    _ => "已拦截备份：必须先绑定目标 Unity 工程路径后才能执行场景备份",
                };
                return (false, msg.to_string(), json!({ "error": "NO_UNITY_PROJECT" }));
            };

            let target_avatar_name = args
                .get("targetAvatarName")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim();
            let reason = args
                .get("reason")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim();
            let target_b64 = base64_encode(target_avatar_name.as_bytes());

            let mut mcp = match connect_mcp_with_timeout(state, MCP_WRITE_TIMEOUT_MS).await {
                Ok(m) => m,
                Err(e) => {
                    return (
                        false,
                        mcp_err_msg(&e.message),
                        json!({ "error": e.message }),
                    );
                }
            };

            let body = format!(
                r#"
var targetName = System.Text.Encoding.UTF8.GetString(System.Convert.FromBase64String("{target_b64}")).Trim();
var scene = UnityEngine.SceneManagement.SceneManager.GetActiveScene();
var scenePath = scene.path ?? "";
var backupSuffixRx = new System.Text.RegularExpressions.Regex(@"\(\d{{14}}\)(?:_\d+)?$");

System.Type vrcDescType = null;
foreach (var asm in System.AppDomain.CurrentDomain.GetAssemblies()) {{
    var t = asm.GetType("VRC.SDK3.Avatars.Components.VRCAvatarDescriptor");
    if (t != null && t.FullName == "VRC.SDK3.Avatars.Components.VRCAvatarDescriptor") {{
        vrcDescType = t;
        break;
    }}
}}

var activeAvatars = new System.Collections.Generic.List<GameObject>();
foreach (var r in scene.GetRootGameObjects()) {{
    if (!r.activeSelf || !r.activeInHierarchy) continue;
    if (backupSuffixRx.IsMatch(r.name)) continue;
    bool isAvatar = false;
    if (vrcDescType != null) {{
        if (r.GetComponent(vrcDescType) != null) isAvatar = true;
    }} else {{
        if (r.GetComponent<Animator>() != null) isAvatar = true;
    }}
    if (isAvatar) activeAvatars.Add(r);
}}

if (activeAvatars.Count == 0) {{
    return "ERR_NO_ACTIVE_AVATAR|" + System.Convert.ToBase64String(System.Text.Encoding.UTF8.GetBytes(scenePath));
}}

GameObject targetGo = null;
if (!string.IsNullOrEmpty(targetName)) {{
    foreach (var go in activeAvatars) {{
        if (string.Equals(go.name, targetName, System.StringComparison.Ordinal)) {{
            targetGo = go;
            break;
        }}
    }}
}}

if (targetGo == null) {{
    if (activeAvatars.Count == 1 && string.IsNullOrEmpty(targetName)) {{
        targetGo = activeAvatars[0];
    }} else if (!string.IsNullOrEmpty(targetName)) {{
        var names = new System.Collections.Generic.List<string>();
        foreach (var go in activeAvatars) {{
            names.Add(System.Convert.ToBase64String(System.Text.Encoding.UTF8.GetBytes(go.name)));
        }}
        return "ERR_AVATAR_NOT_FOUND|" + System.Convert.ToBase64String(System.Text.Encoding.UTF8.GetBytes(scenePath)) + "|" + string.Join(",", names);
    }} else {{
        var names = new System.Collections.Generic.List<string>();
        foreach (var go in activeAvatars) {{
            names.Add(System.Convert.ToBase64String(System.Text.Encoding.UTF8.GetBytes(go.name)));
        }}
        return "ERR_MULTIPLE_ACTIVE_AVATARS|" + System.Convert.ToBase64String(System.Text.Encoding.UTF8.GetBytes(scenePath)) + "|" + string.Join(",", names);
    }}
}}

var origName = targetGo.name;
var ts = System.DateTime.Now.ToString("yyyyMMddHHmmss");
var baseBackupName = origName + "(" + ts + ")";
var existingNames = new System.Collections.Generic.HashSet<string>(System.StringComparer.OrdinalIgnoreCase);
foreach (var root in scene.GetRootGameObjects()) {{
    existingNames.Add(root.name);
}}
var backupName = baseBackupName;
var suffix = 2;
while (existingNames.Contains(backupName)) {{
    backupName = baseBackupName + "_" + suffix;
    suffix++;
}}
var undoGroupBefore = Undo.GetCurrentGroup();
Undo.IncrementCurrentGroup();
Undo.SetCurrentGroupName("AssetVault: Backup Avatar");
var undoGroup = Undo.GetCurrentGroup();
var backupGo = UnityEngine.Object.Instantiate(targetGo);
backupGo.name = backupName;
backupGo.tag = "EditorOnly";
Undo.RegisterCreatedObjectUndo(backupGo, "AssetVault Backup Avatar In Scene");
backupGo.SetActive(false);
Undo.CollapseUndoOperations(undoGroup);
UnityEditor.SceneManagement.EditorSceneManager.MarkSceneDirty(scene);

return "OK|"
    + System.Convert.ToBase64String(System.Text.Encoding.UTF8.GetBytes(origName)) + "|"
    + System.Convert.ToBase64String(System.Text.Encoding.UTF8.GetBytes(backupName)) + "|"
    + System.Convert.ToBase64String(System.Text.Encoding.UTF8.GetBytes(scenePath)) + "|"
    + undoGroupBefore + "|"
    + System.Convert.ToBase64String(System.Text.Encoding.UTF8.GetBytes("AssetVault: Backup Avatar"));
"#
            );

            let guarded = format!("{}\n{body}", unity_project_guard(&target_project_path));
            let decode_b64 = |s: &str| -> String {
                let bytes: Vec<u8> = s.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
                let mut out = Vec::with_capacity(bytes.len() * 3 / 4);
                let mut vals = [0u8; 4];
                let mut n = 0usize;
                let mut pad = 0usize;
                for b in bytes {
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
                        _ => return String::new(),
                    };
                    vals[n] = v;
                    n += 1;
                    if n == 4 {
                        out.push((vals[0] << 2) | (vals[1] >> 4));
                        if pad < 2 {
                            out.push((vals[1] << 4) | (vals[2] >> 2));
                        }
                        if pad == 0 {
                            out.push((vals[2] << 6) | vals[3]);
                        }
                        n = 0;
                        pad = 0;
                    }
                }
                String::from_utf8_lossy(&out).into_owned()
            };

            match mcp.csharp(&guarded).await {
                Ok(out) if out.trim() == "PROJECT_MISMATCH" => {
                    let msg = match locale {
                        "en-US" => "Blocked backup: open Unity project does not match this thread's bound project",
                        "ja-JP" => "バックアップをブロック：現在開いている Unity プロジェクトがこのスレッドの紐付け先と一致しません",
                        _ => "已拦截备份：当前打开的 Unity 工程与对话绑定的工程不一致",
                    };
                    (false, msg.to_string(), json!({ "error": "PROJECT_MISMATCH" }))
                }
                Ok(out) if out.trim().starts_with("ERR_NO_ACTIVE_AVATAR|") => {
                    let scene_path = out
                        .trim()
                        .split('|')
                        .nth(1)
                        .map(decode_b64)
                        .unwrap_or_default();
                    let msg = match locale {
                        "en-US" => "No active Avatar found in the current open scene",
                        "ja-JP" => "現在のシーン内にアクティブな Avatar が見つかりません",
                        _ => "当前打开的场景中未检测到活跃 Avatar",
                    };
                    (
                        false,
                        msg.to_string(),
                        json!({
                            "ok": false,
                            "error": "NO_ACTIVE_AVATAR",
                            "scenePath": scene_path,
                        }),
                    )
                }
                Ok(out) if out.trim().starts_with("ERR_MULTIPLE_ACTIVE_AVATARS|") => {
                    let parts: Vec<&str> = out.trim().split('|').collect();
                    let scene_path = parts.get(1).copied().map(decode_b64).unwrap_or_default();
                    let active_avatars: Vec<String> = parts
                        .get(2)
                        .copied()
                        .unwrap_or("")
                        .split(',')
                        .filter(|s| !s.is_empty())
                        .map(decode_b64)
                        .collect();
                    let msg = match locale {
                        "en-US" => format!(
                            "Multiple active Avatars found ({}); pause writes and ask the user which one to back up",
                            active_avatars.join(", ")
                        ),
                        "ja-JP" => format!(
                            "複数のアクティブな Avatar が見つかりました（{}）。書き込みを一時停止し、ユーザーにバックアップ対象を確認してください",
                            active_avatars.join(", ")
                        ),
                        _ => format!(
                            "检测到多个活跃 Avatar（{}），请暂停写入并使用 ask_user 向用户确认目标",
                            active_avatars.join("、")
                        ),
                    };
                    (
                        false,
                        msg,
                        json!({
                            "ok": false,
                            "error": "MULTIPLE_ACTIVE_AVATARS",
                            "scenePath": scene_path,
                            "activeAvatars": active_avatars,
                        }),
                    )
                }
                Ok(out) if out.trim().starts_with("ERR_AVATAR_NOT_FOUND|") => {
                    let parts: Vec<&str> = out.trim().split('|').collect();
                    let scene_path = parts.get(1).copied().map(decode_b64).unwrap_or_default();
                    let active_avatars: Vec<String> = parts
                        .get(2)
                        .copied()
                        .unwrap_or("")
                        .split(',')
                        .filter(|s| !s.is_empty())
                        .map(decode_b64)
                        .collect();
                    let msg = match locale {
                        "en-US" => format!(
                            "Active Avatar \"{target_avatar_name}\" not found in current scene (available: {})",
                            active_avatars.join(", ")
                        ),
                        "ja-JP" => format!(
                            "現在のシーン内に指定されたアクティブな Avatar「{target_avatar_name}」が見つかりません（候補：{}）",
                            active_avatars.join(", ")
                        ),
                        _ => format!(
                            "当前场景中未找到名为「{target_avatar_name}」的活跃 Avatar（可用：{}）",
                            active_avatars.join("、")
                        ),
                    };
                    (
                        false,
                        msg.clone(),
                        json!({
                            "ok": false,
                            "error": "AVATAR_NOT_FOUND",
                            "errorCode": "AVATAR_NOT_FOUND",
                            "targetAvatarName": target_avatar_name,
                            "activeAvatars": active_avatars,
                            "scenePath": scene_path,
                            "message": msg,
                        }),
                    )
                }
                Ok(out) if out.trim().starts_with("OK|") => {
                    let parts: Vec<&str> = out.trim().split('|').collect();
                    let original_name = parts.get(1).copied().map(decode_b64).unwrap_or_default();
                    let backup_name = parts.get(2).copied().map(decode_b64).unwrap_or_default();
                    let scene_path = parts.get(3).copied().map(decode_b64).unwrap_or_default();
                    let msg = match locale {
                        "en-US" => format!("Created hidden scene backup \"{backup_name}\" for \"{original_name}\""),
                        "ja-JP" => format!("「{original_name}」の非表示バックアップ「{backup_name}」をシーン内に作成しました"),
                        _ => format!("已在场景内创建隐藏备份「{backup_name}」（原对象：{original_name}，支持 Ctrl+Z 撤销）"),
                    };
                    let undo_group = parts.get(4).and_then(|s| s.trim().parse::<i64>().ok());
                    let undo_group_name = parts
                        .get(5)
                        .copied()
                        .map(decode_b64)
                        .filter(|s| !s.is_empty());
                    let mut payload = json!({
                        "ok": true,
                        "originalName": original_name,
                        "backupName": backup_name,
                        "scenePath": scene_path,
                    });
                    if let Some(g) = undo_group {
                        payload["undoGroup"] = json!(g);
                    }
                    if let Some(ref n) = undo_group_name {
                        payload["undoGroupName"] = json!(n);
                    }
                    if !reason.is_empty() {
                        payload["reason"] = json!(reason);
                    }
                    (true, msg, payload)
                }
                Ok(out) => {
                    let msg = match locale {
                        "en-US" => format!("Unexpected scene backup output: {}", truncate_str(&out, 120)),
                        "ja-JP" => format!("シーンバックアップの応答が不正です: {}", truncate_str(&out, 120)),
                        _ => format!("场景备份返回异常结果：{}", truncate_str(&out, 120)),
                    };
                    (false, msg, json!({ "ok": false, "error": truncate_str(&out, 500) }))
                }
                Err(e) => {
                    let msg = match locale {
                        "en-US" => format!("Scene avatar backup failed: {}", e.message),
                        "ja-JP" => format!("シーン内 Avatar バックアップに失敗: {}", e.message),
                        _ => format!("场景 Avatar 备份失败：{}", e.message),
                    };
                    (false, msg, json!({ "ok": false, "error": e.message }))
                }
            }
        }

        "read_skill" => {
            let sid = args
                .get("id")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim();
            if sid.is_empty() {
                let msg = match locale {
                    "en-US" => "Missing skill id",
                    "ja-JP" => "skill id が指定されていません",
                    _ => "缺少 skill id",
                };
                return (
                    false,
                    msg.to_string(),
                    json!({ "error": "id is required" }),
                );
            }
            match agent_skills::get_skill(&state.data_dir, sid) {
                Some(sk) => {
                    let msg = match locale {
                        "en-US" => format!("Loaded skill \"{}\"", sk.name),
                        "ja-JP" => format!("スキル「{}」を読み込みました", sk.name),
                        _ => format!("已加载技能「{}」", sk.name),
                    };
                    (
                        true,
                        msg,
                        json!({
                            "id": sk.id,
                            "name": sk.name,
                            "category": sk.category,
                            "summary": sk.summary,
                            "content": sk.content,
                        }),
                    )
                }
                None => {
                    let avail: Vec<String> = agent_skills::list_skills(&state.data_dir)
                        .into_iter()
                        .map(|s| s.id)
                        .collect();
                    let msg = match locale {
                        "en-US" => format!("Skill not found: {sid}"),
                        "ja-JP" => format!("スキル {sid} が見つかりません"),
                        _ => format!("未找到技能 {sid}"),
                    };
                    (
                        false,
                        msg,
                        json!({ "error": "skill not found", "availableIds": avail }),
                    )
                }
            }
        }

        "ask_user" => {
            let msg = match locale {
                "en-US" => "Interactive ask_user card is only available in streaming chat; please ask the user directly in your reply.",
                "ja-JP" => "対話型 ask_user カードはストリーミングチャットでのみ利用可能です。回答内で直接ユーザーに質問してください。",
                _ => "交互式选项卡片仅在流式对话中可用；请直接在回复中简明向用户确认选项。",
            };
            (
                false,
                msg.to_string(),
                json!({ "error": "ASK_USER_UNAVAILABLE_NON_STREAMING", "message": msg }),
            )
        }

        other => {
            let msg = match locale {
                "en-US" => format!("Unknown tool: {other}"),
                "ja-JP" => format!("不明なツール: {other}"),
                _ => format!("未知工具：{other}"),
            };
            (
                false,
                msg,
                json!({ "error": format!("unknown tool: {other}") }),
            )
        }
    }
}
