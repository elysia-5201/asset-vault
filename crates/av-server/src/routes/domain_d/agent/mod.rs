pub mod config;
mod mcp;
pub mod runtime;
mod stream;
mod threads;
mod tools;

use self::config::{get_quota_handler, test_connection};
use self::mcp::{mcp_info_handler, mcp_rpc_handler};
use self::runtime::{cancel_run_handler, resolve_interaction_handler};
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
        .route(
            "/api/agent/threads/{id}/interaction/{interactionId}",
            post(resolve_interaction_handler),
        )
        .route("/api/agent/threads/{id}/cancel", post(cancel_run_handler))
        .route("/api/mcp", get(mcp_info_handler).post(mcp_rpc_handler))
}

#[cfg(test)]
mod tests {
    use super::config::{
        infer_model_context_window, locale_prompt_rule, normalize_agent_locale, UnityWritePolicy,
    };
    use super::runtime::{
        AgentRuntimeHub, ApprovalDecision, AskUserAnswer, InteractionResponse,
    };
    use super::stream::prune_old_tool_results;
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

        assert_eq!(tool_display_label("ask_user", &empty, "zh-CN"), "向用户确认选项");
        assert_eq!(tool_display_label("ask_user", &empty, "en-US"), "Ask user to choose");
        assert_eq!(tool_display_label("ask_user", &empty, "ja-JP"), "ユーザーに選択を確認");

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

    #[test]
    fn test_unity_write_policy_from_db_migration() {
        assert_eq!(UnityWritePolicy::from_db("", "0"), UnityWritePolicy::ReadOnly);
        assert_eq!(UnityWritePolicy::from_db("", ""), UnityWritePolicy::ReadOnly);
        assert_eq!(UnityWritePolicy::from_db("", "1"), UnityWritePolicy::Approve);
        assert_eq!(UnityWritePolicy::from_db("readonly", "1"), UnityWritePolicy::ReadOnly);
        assert_eq!(UnityWritePolicy::from_db("approve", "0"), UnityWritePolicy::Approve);
        assert_eq!(UnityWritePolicy::from_db("auto", "0"), UnityWritePolicy::Auto);
        assert!(!UnityWritePolicy::ReadOnly.allows_write());
        assert!(UnityWritePolicy::Approve.allows_write());
        assert!(UnityWritePolicy::Auto.allows_write());

        assert_eq!(infer_model_context_window("gemini", "gemini-2.5-pro"), 1_000_000);
        assert_eq!(infer_model_context_window("openai", "gpt-4.1"), 1_000_000);
        assert_eq!(infer_model_context_window("anthropic", "claude-3-7-sonnet"), 200_000);
        assert_eq!(infer_model_context_window("deepseek", "deepseek-chat"), 128_000);
    }

    #[test]
    fn test_prune_old_tool_results_preserves_recent_two_rounds() {
        let long_r1 = "A".repeat(1200);
        let long_r2 = "B".repeat(1200);
        let long_r3 = "C".repeat(1200);
        let short_r1 = "short output".to_string();

        let mut msgs = vec![
            json!({ "role": "system", "content": "sys" }),
            json!({ "role": "user", "content": "fix clipping" }),
            // Round 1 (3 rounds ago -> should prune long_r1, keep short_r1)
            json!({ "role": "assistant", "content": null, "tool_calls": [{ "id": "c1" }, { "id": "c2" }] }),
            json!({ "role": "tool", "tool_call_id": "c1", "content": long_r1 }),
            json!({ "role": "tool", "tool_call_id": "c2", "content": short_r1 }),
            // Round 2 (recent 2 -> keep verbatim)
            json!({ "role": "assistant", "content": null, "tool_calls": [{ "id": "c3" }] }),
            json!({ "role": "tool", "tool_call_id": "c3", "content": long_r2 }),
            // Round 3 (recent 1 -> keep verbatim)
            json!({ "role": "assistant", "content": null, "tool_calls": [{ "id": "c4" }] }),
            json!({ "role": "tool", "tool_call_id": "c4", "content": long_r3 }),
        ];

        let report = prune_old_tool_results(&mut msgs, 2);
        assert_eq!(report.pruned_count, 1);
        assert!(report.tokens_saved > 0);
        assert!(msgs[3]["content"].as_str().unwrap().len() < 600);
        assert_eq!(msgs[4]["content"].as_str().unwrap(), "short output");
        assert_eq!(msgs[6]["content"].as_str().unwrap().len(), 1200);
        assert_eq!(msgs[8]["content"].as_str().unwrap().len(), 1200);

        // Idempotent on second call
        let report2 = prune_old_tool_results(&mut msgs, 2);
        assert_eq!(report2.pruned_count, 0);
        assert_eq!(report2.tokens_saved, 0);
    }

    #[test]
    fn test_compaction_lock_mutual_exclusion_and_raii_drop() {
        let hub = AgentRuntimeHub::new();
        let guard1 = hub.try_lock_compaction(42);
        assert!(guard1.is_some());
        // Same thread is blocked while guard1 is alive
        assert!(hub.try_lock_compaction(42).is_none());
        // Different thread can still lock independently
        let guard_other = hub.try_lock_compaction(99);
        assert!(guard_other.is_some());
        drop(guard1);
        // After RAII drop, thread 42 can be locked again
        let guard2 = hub.try_lock_compaction(42);
        assert!(guard2.is_some());
    }

    #[tokio::test]
    async fn test_active_agent_run_approval_ask_user_and_cancel() {
        let hub = AgentRuntimeHub::new();
        let run = hub.start_run(7);

        // 1. ApproveOnce
        let (id1, rx1) = run.request_approval(json!({ "toolName": "unity_fix_materials" }));
        assert!(run.pending_interaction_payload().is_some());
        hub.resolve_interaction(
            7,
            &id1,
            InteractionResponse::Approval(ApprovalDecision::ApproveOnce),
        )
        .unwrap();
        assert_eq!(rx1.await.unwrap(), ApprovalDecision::ApproveOnce);
        assert!(!run.is_tool_approved("unity_fix_materials"));

        // 2. ApproveSession with per-tool scoping
        let (id2, rx2) = run.request_approval(json!({ "toolName": "unity_fix_materials" }));
        hub.resolve_interaction(
            7,
            &id2,
            InteractionResponse::Approval(ApprovalDecision::ApproveSession),
        )
        .unwrap();
        assert_eq!(rx2.await.unwrap(), ApprovalDecision::ApproveSession);
        run.approve_tool("unity_fix_materials");
        assert!(run.is_tool_approved("unity_fix_materials"));
        assert!(!run.is_tool_approved("execute_unity_csharp"));

        // 3. Reject with reason
        let (id3, rx3) = run.request_approval(json!({ "toolName": "execute_unity_csharp" }));
        hub.resolve_interaction(
            7,
            &id3,
            InteractionResponse::Approval(ApprovalDecision::Reject {
                reason: Some("too risky".to_string()),
            }),
        )
        .unwrap();
        assert_eq!(
            rx3.await.unwrap(),
            ApprovalDecision::Reject {
                reason: Some("too risky".to_string())
            }
        );

        // 4. AskUser resolution
        let (id4, rx4) = run.request_ask_user(json!({ "question": "Pick fix" }));
        hub.resolve_interaction(
            7,
            &id4,
            InteractionResponse::AskUser(AskUserAnswer {
                selected_ids: vec!["shrink".to_string()],
                custom_text: Some("keep sleeves".to_string()),
            }),
        )
        .unwrap();
        let ans = rx4.await.unwrap();
        assert_eq!(ans.selected_ids, vec!["shrink".to_string()]);
        assert_eq!(ans.custom_text.as_deref(), Some("keep sleeves"));

        // 5. Cancel wakes pending interaction and watch channel immediately
        let mut cancel_rx = run.subscribe_cancel();
        let (_id5, rx5) = run.request_ask_user(json!({ "question": "Wait forever" }));
        assert!(hub.cancel_run(7));
        assert!(run.is_cancelled());
        cancel_rx.changed().await.unwrap();
        assert!(*cancel_rx.borrow());
        assert!(rx5.await.is_err());
    }
}
