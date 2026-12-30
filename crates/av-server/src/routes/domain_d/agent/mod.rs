mod config;
mod mcp;
mod stream;
mod threads;
mod tools;

use self::config::{get_quota_handler, test_connection};
use self::mcp::{mcp_info_handler, mcp_rpc_handler};
use self::stream::{chat_in_thread, chat_in_thread_stream, compact_thread_handler};
use self::threads::{
    create_thread, delete_skill_handler, delete_thread, get_attachment_handler, list_messages,
    list_skills_handler, list_threads, rename_thread, save_skill_handler,
};
use crate::state::AppState;
use axum::routing::{delete, get, patch, post};
use axum::Router;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/api/agent/test-connection", post(test_connection))
        .route("/api/agent/quota", get(get_quota_handler))
        .route(
            "/api/agent/skills",
            get(list_skills_handler).post(save_skill_handler),
        )
        .route("/api/agent/skills/{id}", delete(delete_skill_handler))
        .route(
            "/api/agent/attachments/{filename}",
            get(get_attachment_handler),
        )
        .route("/api/agent/threads", get(list_threads).post(create_thread))
        .route(
            "/api/agent/threads/{id}",
            patch(rename_thread).delete(delete_thread),
        )
        .route("/api/agent/threads/{id}/messages", get(list_messages))
        .route(
            "/api/agent/threads/{id}/compact",
            post(compact_thread_handler),
        )
        .route("/api/agent/threads/{id}/chat", post(chat_in_thread))
        .route(
            "/api/agent/threads/{id}/chat/stream",
            post(chat_in_thread_stream),
        )
        .route("/api/mcp", get(mcp_info_handler).post(mcp_rpc_handler))
}

#[cfg(test)]
mod tests {
    use super::config::{locale_prompt_rule, normalize_agent_locale};
    use super::tools::tool_display_label;
    use serde_json::json;

    #[test]
    fn test_normalize_agent_locale() {
        assert_eq!(normalize_agent_locale("en"), "en-US");
        assert_eq!(normalize_agent_locale("en-GB"), "en-US");
        assert_eq!(normalize_agent_locale("ja"), "ja-JP");
        assert_eq!(normalize_agent_locale("JA-jp"), "ja-JP");
        assert_eq!(normalize_agent_locale("zh-CN"), "zh-CN");
        assert_eq!(normalize_agent_locale(""), "zh-CN");
    }

    #[test]
    fn test_locale_prompt_rule() {
        assert!(locale_prompt_rule("zh-CN").is_none());
        let en = locale_prompt_rule("en-US").unwrap();
        assert!(en.contains("in English"));
        let ja = locale_prompt_rule("ja-JP").unwrap();
        assert!(ja.contains("日本語"));
    }

    #[test]
    fn test_tool_display_label_localized() {
        let empty = json!({});
        assert!(tool_display_label("get_unity_context", &empty, "zh-CN").contains("读取 Unity"));
        assert!(tool_display_label("get_unity_context", &empty, "en-US").contains("Read Unity"));
        assert!(tool_display_label("get_unity_context", &empty, "ja-JP").contains("Unity エディタ"));

        let avatar = json!({ "rootName": "Manuka" });
        assert!(tool_display_label("inspect_unity_avatar", &avatar, "en-US").contains("Manuka"));
        assert!(tool_display_label("inspect_unity_avatar", &avatar, "ja-JP").contains("診断"));

        let search = json!({ "query": "hair" });
        assert!(tool_display_label("search_vault_items", &search, "en-US").contains("Search library"));
        assert!(tool_display_label("search_vault_items", &search, "ja-JP").contains("ライブラリ検索"));

        let skill = json!({ "id": "ma-fix" });
        assert!(tool_display_label("read_skill", &skill, "en-US").contains("Load modding skill"));
        assert!(tool_display_label("read_skill", &skill, "ja-JP").contains("改変スキル"));
    }
}
