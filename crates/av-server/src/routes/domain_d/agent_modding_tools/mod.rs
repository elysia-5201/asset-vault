mod definitions;
mod prompt;
mod read_tools;
mod readme_cache;
mod write_tools;
#[cfg(test)]
mod tests;

pub use definitions::{extra_tool_definitions, extra_tool_display_label};
pub use prompt::{
    build_agent_system_prompt, read_installed_unity_packages, validate_unity_csharp_preflight,
};

use super::common::UnityMcpClient;
use crate::state::AppState;
use av_core::error::AppError;
use serde_json::{json, Value};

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

#[derive(Clone, Debug)]
pub struct VisionImage {
    pub label: String,
    pub data_url: String,
}

pub struct ExtraToolOutcome {
    pub ok: bool,
    pub summary: String,
    pub result_json: Value,
    pub screenshot_url: Option<String>,
    pub vision_images: Vec<VisionImage>,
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


pub(super) fn mcp_err_msg(locale: &str, msg: &str) -> String {
    match locale {
        "en-US" => format!("Unity MCP disconnected: {msg}"),
        "ja-JP" => format!("Unity MCP 未接続: {msg}"),
        _ => format!("Unity MCP 未连接：{msg}"),
    }
}

pub(super) fn write_blocked_outcome(locale: &str) -> ExtraToolOutcome {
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
        vision_images: Vec::new(),
    }
}

pub(super) fn csharp_find_avatar_root_snippet(root_b64: &str) -> String {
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


pub async fn execute_extra_tool(
    state: &AppState,
    allow_unity_write: bool,
    tool_name: &str,
    args: &Value,
    ctx_project_path: Option<&str>,
    locale: &str,
    mcp_connector: impl std::future::Future<Output = Result<UnityMcpClient, AppError>>,
) -> Option<ExtraToolOutcome> {
    if matches!(
        tool_name,
        "unity_modify_blendshapes" | "unity_fix_materials" | "unity_setup_modular_avatar"
    ) {
        write_tools::execute_write_tool(
            allow_unity_write,
            tool_name,
            args,
            ctx_project_path,
            locale,
            mcp_connector,
        )
        .await
    } else {
        read_tools::execute_read_tool(
            state,
            tool_name,
            args,
            ctx_project_path,
            locale,
            mcp_connector,
        )
        .await
    }
}
