mod chat_sync;
mod compaction;
pub mod config;
mod llm_client;
mod mcp;
mod prompt_optimizer;
pub mod runtime;
mod sse;
mod stream;
mod threads;
mod tools;
mod xray;

use self::compaction::compact_thread_handler;
use self::config::{get_quota_handler, test_connection};
use self::mcp::{mcp_info_handler, mcp_rpc_handler};
use self::prompt_optimizer::optimize_prompt_handler;
use self::runtime::{
    attach_run_stream_handler, cancel_run_handler, delete_followup_handler,
    enqueue_followup_handler, get_run_status_handler, resolve_interaction_handler,
    steer_run_handler,
};
use self::chat_sync::chat_in_thread;
use self::stream::chat_in_thread_stream;
use self::threads::{
    create_thread, delete_skill_handler, delete_thread, delete_thread_goal,
    get_attachment_handler, list_messages, list_skills_handler, list_threads, put_thread_goal,
    record_rollback_note, rename_thread, save_skill_handler,
};
use crate::state::AppState;
use axum::routing::{delete, get, patch, post, put};
use axum::Router;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/api/agent/test-connection", post(test_connection))
        .route("/api/agent/optimize-prompt", post(optimize_prompt_handler))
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
            "/api/agent/threads/{id}/rollback-note",
            post(record_rollback_note),
        )
        .route(
            "/api/agent/threads/{id}/compact",
            post(compact_thread_handler),
        )
        .route(
            "/api/agent/threads/{id}/goal",
            put(put_thread_goal).delete(delete_thread_goal),
        )
        .route("/api/agent/threads/{id}/run", get(get_run_status_handler))
        .route(
            "/api/agent/threads/{id}/stream",
            get(attach_run_stream_handler),
        )
        .route("/api/agent/threads/{id}/steer", post(steer_run_handler))
        .route(
            "/api/agent/threads/{id}/queue",
            post(enqueue_followup_handler),
        )
        .route(
            "/api/agent/threads/{id}/queue/{qid}",
            delete(delete_followup_handler),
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
    use super::compaction::prune_old_tool_results;
    use super::config::{
        infer_model_context_window, locale_prompt_rule, normalize_agent_locale, UnityWritePolicy,
    };
    use super::runtime::{
        AgentRuntimeHub, ApprovalDecision, AskUserAnswer, InteractionResponse,
    };
    use super::threads::{normalize_goal_value, parse_goal_max_rounds, thread_json};
    use super::tools::tool_display_label;
    use super::xray::compute_context_breakdown;
    use rusqlite::{params, Connection};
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

    #[tokio::test]
    async fn test_active_agent_run_ring_buffer_subscribe_from_replay_and_live() {
        let hub = AgentRuntimeHub::new();
        let run = hub.start_run(11);

        let s1 = run.emit("start", &json!({ "step": 1 }));
        let s2 = run.emit("content", &json!({ "delta": "hello" }));
        let s3 = run.emit("content", &json!({ "delta": " world" }));
        assert_eq!((s1, s2, s3), (1, 2, 3));
        assert_eq!(run.last_seq(), 3);

        // Subscribe after seq=1 -> must replay seq 2 and 3, then receive live seq 4 and 5
        let (replayed, mut rx, already_finished) = run.subscribe_from(1);
        assert!(!already_finished);
        assert_eq!(replayed.len(), 2);
        assert_eq!(replayed[0].seq, 2);
        assert_eq!(replayed[1].seq, 3);

        let s4 = run.emit("done", &json!({ "ok": true }));
        let s5 = run.emit("run_end", &json!({ "reason": "completed" }));
        run.mark_finished();
        assert_eq!((s4, s5), (4, 5));

        let live1 = rx.recv().await.unwrap();
        let live2 = rx.recv().await.unwrap();
        assert_eq!(live1.seq, 4);
        assert_eq!(live1.event, "done");
        assert_eq!(live2.seq, 5);
        assert_eq!(live2.event, "run_end");

        // Post-finish reconnect still replays final events and reports already_finished = true
        let (tail, _rx2, finished_flag) = run.subscribe_from(3);
        assert!(finished_flag);
        assert_eq!(tail.len(), 2);
        assert_eq!(tail[0].seq, 4);
        assert_eq!(tail[1].seq, 5);
        assert!(hub.get_run(11).is_some());
    }

    #[test]
    fn test_active_agent_run_steer_and_followup_queues() {
        let hub = AgentRuntimeHub::new();
        let run = hub.start_run(22);

        // Steer queue: push, list, drain
        let st1 = run.push_steer("先不要改发型".to_string(), vec![]);
        let st2 = run.push_steer("只修裙子穿模".to_string(), vec![json!({"kind":"item","itemId":5})]);
        assert_eq!(run.list_steers().len(), 2);
        assert_eq!(run.snapshot_status()["pendingSteers"].as_array().unwrap().len(), 2);

        let drained = run.drain_steers();
        assert_eq!(drained.len(), 2);
        assert_eq!(drained[0].id, st1.id);
        assert_eq!(drained[1].id, st2.id);
        assert!(run.drain_steers().is_empty());

        // Followup queue: push, remove, pop
        let (f1, list1) = run.push_followup("下一步检查 PhysBone".to_string(), vec![]);
        assert_eq!(list1.len(), 1);
        let (f2, list2) = run.push_followup("最后拍一张正面图".to_string(), vec![]);
        assert_eq!(list2.len(), 2);
        let (f3, list3) = run.push_followup("多余项".to_string(), vec![]);
        assert_eq!(list3.len(), 3);

        let (removed, after_rm) = run.remove_followup(&f3.id);
        assert!(removed);
        assert_eq!(after_rm.len(), 2);
        let (removed_again, _) = run.remove_followup(&f3.id);
        assert!(!removed_again);

        let (popped1, rem1) = run.pop_followup().unwrap();
        assert_eq!(popped1.id, f1.id);
        assert_eq!(rem1, 1);
        let (popped2, rem2) = run.pop_followup().unwrap();
        assert_eq!(popped2.id, f2.id);
        assert_eq!(rem2, 0);
        assert!(run.pop_followup().is_none());
    }

    #[test]
    fn test_normalize_goal_value_and_db_persistence_across_compaction() {
        // Clamping maxGoalRounds to 6..=16 and normalizing phase/status
        let low = normalize_goal_value(&json!({
            "objective": "修复 Manuka 穿模",
            "phase": "unknown_phase",
            "maxGoalRounds": 2,
            "steps": [
                { "id": "s1", "title": "检查 BlendShape", "status": "completed", "note": "ok" },
                { "title": "应用 ShapeChanger", "status": "in-progress" }
            ]
        }))
        .unwrap();
        assert_eq!(low["phase"], "active");
        assert_eq!(low["maxGoalRounds"], 6);
        assert_eq!(low["steps"][0]["status"], "done");
        assert_eq!(low["steps"][1]["id"], "s2");
        assert_eq!(low["steps"][1]["status"], "in_progress");
        assert!(low["updatedAt"].as_str().is_some_and(|s| !s.is_empty()));

        let high = normalize_goal_value(&json!({
            "objective": "全量体检",
            "phase": "complete",
            "maxGoalRounds": 99,
            "steps": []
        }))
        .unwrap();
        assert_eq!(high["phase"], "complete");
        assert_eq!(high["maxGoalRounds"], 16);
        assert_eq!(parse_goal_max_rounds(Some(&low.to_string())), Some(6));
        assert_eq!(parse_goal_max_rounds(Some(&high.to_string())), None);

        // Verify DB migration + thread_json returns goal + compaction UPDATE preserves goal_json
        let conn = Connection::open_in_memory().unwrap();
        av_db::migrate::migrate(&conn).unwrap();
        conn.execute(
            "INSERT INTO agent_threads(project_key, project_name, title, goal_json, created_at, updated_at) \
             VALUES ('__global__', 'Test', 'Goal Thread', ?1, '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z')",
            params![low.to_string()],
        )
        .unwrap();
        let tid = conn.last_insert_rowid();

        let th_before = thread_json(&conn, tid).unwrap().unwrap();
        assert_eq!(th_before["goal"]["objective"], "修复 Manuka 穿模");
        assert_eq!(th_before["goal"]["maxGoalRounds"], 6);

        // Simulate the exact SQL update performed by perform_thread_compaction
        conn.execute(
            "UPDATE agent_threads SET context_summary = ?1, compacted_before_id = ?2, \
             last_prompt_tokens = ?3, total_prompt_tokens = COALESCE(total_prompt_tokens,0) + ?4, \
             total_completion_tokens = COALESCE(total_completion_tokens,0) + ?5, \
             updated_at = ?6 WHERE id = ?7",
            params!["compacted summary", 10i64, 500i64, 100i64, 50i64, "2026-01-02T00:00:00Z", tid],
        )
        .unwrap();

        let th_after = thread_json(&conn, tid).unwrap().unwrap();
        assert_eq!(th_after["contextSummary"], "compacted summary");
        assert_eq!(th_after["goal"]["objective"], "修复 Manuka 穿模");
        assert_eq!(th_after["goal"]["steps"].as_array().unwrap().len(), 2);

        // Localized update_goal display label
        let empty = json!({});
        assert_eq!(tool_display_label("update_goal", &empty, "zh-CN"), "更新任务目标与进度");
        assert_eq!(tool_display_label("update_goal", &empty, "en-US"), "Update task goal & checklist");
        assert_eq!(tool_display_label("update_goal", &empty, "ja-JP"), "タスク目標と進捗を更新");
    }

    #[test]
    fn test_compute_context_breakdown_segments_and_pruned_saved() {
        let sys_text = "You are AssetVault AI Modding Agent. Follow non-destructive Modular Avatar rules. Active Goal: fix skirt clipping.";
        let prior_user = "先帮我检查一下 Manuka 衣服的穿模点";
        let prior_asst = "好的，我先查看场景层级和 BlendShape 列表。";
        let attached_ctx = "\n\n【用户附带的素材】\n- itemId=42 《水手服裙子》";
        let cur_user = format!("请修一下裙子穿模{attached_ctx}");
        let tc_args = r#"{"rootName":"Manuka","includeBlendShapes":true}"#;
        let tool_out = r#"{"ok":true,"meshes":["Body","Skirt_01"],"blendshapes":["Shrink_Skirt"]}"#;

        let msgs = vec![
            json!({ "role": "system", "content": sys_text }),
            json!({ "role": "user", "content": prior_user }),
            json!({ "role": "assistant", "content": prior_asst }),
            json!({ "role": "user", "content": cur_user }),
            json!({
                "role": "assistant",
                "content": null,
                "tool_calls": [{
                    "id": "call_1",
                    "type": "function",
                    "function": { "name": "inspect_unity_avatar", "arguments": tc_args }
                }]
            }),
            json!({ "role": "tool", "tool_call_id": "call_1", "content": tool_out }),
        ];

        let goal_tokens = 12u64;
        let attachments_tokens = 20u64;
        let pruned_saved = 180u64;

        let bd = compute_context_breakdown(&msgs, goal_tokens, attachments_tokens, pruned_saved);
        let sys_skills = bd["systemAndSkills"].as_u64().unwrap();
        let goal = bd["goal"].as_u64().unwrap();
        let att = bd["attachmentsAndReadme"].as_u64().unwrap();
        let tools = bd["toolOutputs"].as_u64().unwrap();
        let history = bd["history"].as_u64().unwrap();
        let pruned = bd["prunedSaved"].as_u64().unwrap();
        let total = bd["totalEstimated"].as_u64().unwrap();

        assert!(sys_skills > 0);
        assert_eq!(goal, goal_tokens);
        assert_eq!(att, attachments_tokens);
        assert!(tools > 0);
        assert!(history > 0);
        assert_eq!(pruned, pruned_saved);
        assert_eq!(total, sys_skills + goal + att + tools + history);

        // Oversized goal_tokens clamps systemAndSkills at 0; oversized attachments_tokens
        // clamps current user message without erasing prior history.
        let bd_clamped = compute_context_breakdown(&msgs, 9999, 9999, 0);
        assert_eq!(bd_clamped["systemAndSkills"].as_u64().unwrap(), 0);
        assert!(bd_clamped["history"].as_u64().unwrap() > 0);

        // Verify thread_json returns contextBreakdown after saving last_context_breakdown_json
        let conn = Connection::open_in_memory().unwrap();
        av_db::migrate::migrate(&conn).unwrap();
        conn.execute(
            "INSERT INTO agent_threads(project_key, project_name, title, created_at, updated_at) \
             VALUES ('__global__', 'Test', 'Breakdown Thread', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z')",
            [],
        )
        .unwrap();
        let tid = conn.last_insert_rowid();

        let th_before = thread_json(&conn, tid).unwrap().unwrap();
        assert!(th_before["contextBreakdown"].is_null());

        conn.execute(
            "UPDATE agent_threads SET last_context_breakdown_json = ?1 WHERE id = ?2",
            params![bd.to_string(), tid],
        )
        .unwrap();

        let th_after = thread_json(&conn, tid).unwrap().unwrap();
        assert_eq!(th_after["contextBreakdown"]["goal"], goal_tokens);
        assert_eq!(th_after["contextBreakdown"]["prunedSaved"], pruned_saved);
        assert_eq!(th_after["contextBreakdown"]["totalEstimated"], total);
    }

    #[test]
    fn test_try_start_run_rejects_duplicate_and_remove_run_cancels() {
        let hub = AgentRuntimeHub::new();
        let run1 = hub
            .try_start_run(101)
            .expect("first try_start_run should succeed");
        assert!(!run1.is_cancelled());

        // Duplicate start while unfinished must be rejected
        assert!(hub.try_start_run(101).is_none());

        // remove_run must cancel and remove the active run
        assert!(hub.remove_run(101));
        assert!(run1.is_cancelled());
        assert!(hub.get_run(101).is_none());

        // Removing again returns false
        assert!(!hub.remove_run(101));

        // After removal, try_start_run succeeds again with a fresh run
        let run2 = hub
            .try_start_run(101)
            .expect("try_start_run after remove_run should succeed");
        assert_ne!(run1.run_id, run2.run_id);
        assert!(!run2.is_cancelled());
    }

    #[test]
    fn test_try_finish_if_idle_and_queue_rejects_after_finish() {
        let hub = AgentRuntimeHub::new();
        let run = hub.try_start_run(202).unwrap();

        // Queued followup prevents finishing
        let (_f, _flist) = run
            .try_push_followup("check physbones".to_string(), vec![])
            .expect("followup push before finish should succeed");
        assert!(!run.try_finish_if_idle());

        // Drain followup; now queued steer still prevents finishing
        assert!(run.pop_followup().is_some());
        let _s = run
            .try_push_steer("pause after read".to_string(), vec![])
            .expect("steer push before finish should succeed");
        assert!(!run.try_finish_if_idle());

        // Once both queues are drained, try_finish_if_idle succeeds
        let drained = run.drain_steers();
        assert_eq!(drained.len(), 1);
        assert!(run.try_finish_if_idle());

        // After finish, both steer and followup pushes are rejected with "run_finished"
        assert_eq!(
            run.try_push_steer("too late".to_string(), vec![]).unwrap_err(),
            "run_finished"
        );
        assert_eq!(
            run.try_push_followup("too late".to_string(), vec![])
                .unwrap_err(),
            "run_finished"
        );
    }

    #[tokio::test]
    async fn test_emit_interaction_sets_seq_atomically_and_validates_ask_user() {
        let hub = AgentRuntimeHub::new();
        let run = hub.try_start_run(303).unwrap();

        // 1. emit_approval_request assigns seq > 0 atomically and is replayable from seq=0
        let approval_id = "appr-1".to_string();
        let (appr_seq, appr_rx) =
            run.emit_approval_request(approval_id.clone(), json!({ "toolName": "ma_setup" }));
        assert!(appr_seq > 0);
        let replay_appr = run
            .pending_interaction_for_replay_with_seq(0)
            .expect("approval interaction should be replayable from seq=0");
        assert_eq!(replay_appr.0, appr_seq);
        assert_eq!(replay_appr.1, "approval_request");
        assert_eq!(replay_appr.2["interactionId"], approval_id);

        hub.resolve_interaction(
            303,
            &approval_id,
            InteractionResponse::Approval(ApprovalDecision::ApproveOnce),
        )
        .unwrap();
        assert_eq!(appr_rx.await.unwrap(), ApprovalDecision::ApproveOnce);

        // 2. emit_ask_user_request assigns seq > 0 atomically and is replayable from seq=0
        let ask_id = "ask-1".to_string();
        let (ask_seq, ask_rx) = run.emit_ask_user_request(
            ask_id.clone(),
            json!({
                "question": "Select one option",
                "multiSelect": false,
                "allowCustom": false,
                "options": [
                    { "id": "opt_a", "label": "A" },
                    { "id": "opt_b", "label": "B" }
                ]
            }),
        );
        assert!(ask_seq > appr_seq);
        let replay_ask = run
            .pending_interaction_for_replay_with_seq(0)
            .expect("ask_user interaction should be replayable from seq=0");
        assert_eq!(replay_ask.0, ask_seq);
        assert_eq!(replay_ask.1, "ask_user_request");
        assert_eq!(replay_ask.2["interactionId"], ask_id);

        // Reject multi-select when multiSelect: false
        assert!(hub
            .resolve_interaction(
                303,
                &ask_id,
                InteractionResponse::AskUser(AskUserAnswer {
                    selected_ids: vec!["opt_a".to_string(), "opt_b".to_string()],
                    custom_text: None,
                }),
            )
            .is_err());

        // Reject customText when allowCustom: false
        assert!(hub
            .resolve_interaction(
                303,
                &ask_id,
                InteractionResponse::AskUser(AskUserAnswer {
                    selected_ids: vec!["opt_a".to_string()],
                    custom_text: Some("custom answer".to_string()),
                }),
            )
            .is_err());

        // Reject unknown option ID
        assert!(hub
            .resolve_interaction(
                303,
                &ask_id,
                InteractionResponse::AskUser(AskUserAnswer {
                    selected_ids: vec!["opt_unknown".to_string()],
                    custom_text: None,
                }),
            )
            .is_err());

        // Reject empty answer
        assert!(hub
            .resolve_interaction(
                303,
                &ask_id,
                InteractionResponse::AskUser(AskUserAnswer {
                    selected_ids: vec![],
                    custom_text: Some("   ".to_string()),
                }),
            )
            .is_err());

        // PendingInteraction must have been restored on every validation failure,
        // so a subsequent valid answer still succeeds.
        assert!(run.pending_interaction_payload().is_some());
        hub.resolve_interaction(
            303,
            &ask_id,
            InteractionResponse::AskUser(AskUserAnswer {
                selected_ids: vec!["opt_b".to_string()],
                custom_text: None,
            }),
        )
        .expect("valid answer after validation failures should succeed");

        let ans = ask_rx.await.unwrap();
        assert_eq!(ans.selected_ids, vec!["opt_b".to_string()]);
        assert!(ans.custom_text.is_none());
    }

    #[test]
    fn test_goal_revision_cas_and_migration_v15() {
        let conn = Connection::open_in_memory().unwrap();
        av_db::migrate::migrate(&conn).unwrap();

        assert_eq!(av_db::migrate::SCHEMA_VERSION, 17);
        let schema_ver: String = conn
            .query_row(
                "SELECT value FROM schema_meta WHERE key = 'version'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(schema_ver, "17");

        let has_goal_rev_col: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM pragma_table_info('agent_threads') WHERE name = 'goal_revision'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(has_goal_rev_col, 1);

        conn.execute(
            "INSERT INTO agent_threads(project_key, project_name, title, created_at, updated_at) \
             VALUES ('__global__', 'Test', 'CAS Thread', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z')",
            [],
        )
        .unwrap();
        let tid = conn.last_insert_rowid();

        let initial_rev: i64 = conn
            .query_row(
                "SELECT goal_revision FROM agent_threads WHERE id = ?1",
                [tid],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(initial_rev, 0);

        // Matching revision succeeds and increments goal_revision
        let goal_v1 = json!({ "objective": "step 1", "phase": "active", "steps": [] }).to_string();
        let updated = conn
            .execute(
                "UPDATE agent_threads SET goal_json = ?1, goal_revision = goal_revision + 1 \
                 WHERE id = ?2 AND goal_revision = ?3",
                params![goal_v1, tid, initial_rev],
            )
            .unwrap();
        assert_eq!(updated, 1);

        let rev_after: i64 = conn
            .query_row(
                "SELECT goal_revision FROM agent_threads WHERE id = ?1",
                [tid],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(rev_after, 1);

        // Stale revision affects 0 rows
        let goal_stale = json!({ "objective": "stale", "phase": "active", "steps": [] }).to_string();
        let stale_updated = conn
            .execute(
                "UPDATE agent_threads SET goal_json = ?1, goal_revision = goal_revision + 1 \
                 WHERE id = ?2 AND goal_revision = ?3",
                params![goal_stale, tid, initial_rev],
            )
            .unwrap();
        assert_eq!(stale_updated, 0);

        // Stored goal remains v1
        let stored_goal: String = conn
            .query_row(
                "SELECT goal_json FROM agent_threads WHERE id = ?1",
                [tid],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(stored_goal, goal_v1);
    }
}
