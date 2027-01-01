use super::chat_sync::process_raw_attachments;
use super::compaction::{perform_thread_compaction, prune_old_tool_results};
use super::config::{
    estimate_tokens, infer_model_context_window, load_agent_config, locale_prompt_rule,
    record_usage_log, resolve_agent_locale, UnityWritePolicy,
};
use super::llm_client::{
    build_attached_items_context, call_llm_chat_stream, generate_short_title, wait_cancelled,
    TurnUsage,
};
use super::runtime::{ActiveAgentRun, ApprovalDecision, QueuedFollowup};
pub(super) use super::sse::stream_from_run;
use super::super::agent_modding_tools::{self, SystemPromptContext};
use super::super::agent_skills;
use super::super::common::base64_encode;
use super::threads::{normalize_goal_value, parse_goal_max_rounds, thread_json};
use super::tools::{
    agent_tool_definitions, execute_agent_tool, tool_display_label, truncate_str,
};
use super::xray::{
    compute_context_breakdown_with_user_idx, estimate_goal_section_tokens, estimate_messages_tokens,
};
use crate::error::ApiError;
use crate::state::AppState;
use av_core::error::AppError;
use av_db::repo::now_iso;
use axum::extract::{Path, State};
use axum::response::sse::{Event, Sse};
use axum::Json;
use rusqlite::{params, OptionalExtension};
use serde_json::{json, Value};
use std::convert::Infallible;
use std::sync::Arc;
use std::time::{Duration, Instant};

pub(super) async fn chat_in_thread_stream(
    State(state): State<AppState>,
    Path(thread_id): Path<i64>,
    Json(body): Json<Value>,
) -> Result<Sse<impl futures_util::Stream<Item = Result<Event, Infallible>>>, ApiError> {
    let mut regenerate = body
        .get("regenerate")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);

    let raw_message = body
        .get("message")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .unwrap_or_default();

    let raw_attachments: Vec<Value> = body
        .get("attachments")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();

    let skill_ids: Vec<String> = body
        .get("skillIds")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|x| x.as_str().map(|s| s.trim().to_string()))
                .filter(|s| !s.is_empty())
                .collect()
        })
        .unwrap_or_default();

    if !regenerate && raw_message.is_empty() && raw_attachments.is_empty() {
        return Err(ApiError(AppError::invalid("请输入问题或附带素材/图片")));
    }
    let mut user_text = if raw_message.is_empty() {
        "请帮我查看并分析我附带的素材或图片。".to_string()
    } else {
        raw_message
    };

    let (mut stored_attachments, mut turn_image_data_urls, mut attached_item_ids) = if !regenerate {
        process_raw_attachments(&state.data_dir, raw_attachments)?
    } else {
        (Vec::new(), Vec::new(), Vec::new())
    };

    let ctx = body.get("context");
    let req_locale = body.get("locale").and_then(|v| v.as_str());
    let req_context_window = body
        .get("contextWindow")
        .and_then(|v| v.as_u64())
        .map(|w| w.clamp(8_192, 2_000_000));
    let ctx_item_id = ctx.and_then(|c| c.get("selectedItemId")).and_then(|v| v.as_i64());
    let ctx_avatar = ctx
        .and_then(|c| c.get("avatarName"))
        .and_then(|v| v.as_str())
        .map(|s| s.to_string());
    let ctx_project_path = ctx
        .and_then(|c| c.get("projectPath"))
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    let (
        cfg,
        locale,
        thread_proj_name,
        mut title_locked,
        mut prior_assistant_count,
        mut context_summary,
        mut active_goal_json,
        mut history_msgs,
        mut user_msg_id,
        mut user_msg_at,
        mut initial_thread,
        selected_item_hint,
        mut attached_items_context,
        regen_images,
    ) = {
        let conn = state.db.conn()?;
        let cfg = load_agent_config(&conn);
        let locale = resolve_agent_locale(&conn, req_locale);
        if !cfg.is_ready() {
            return Err(ApiError(AppError::invalid(
                "尚未配置 AI 模型 API：请前往「设置 → AI 模型与多厂商 API」选择厂商并填写 API Key。",
            )));
        }
        let thread_row: Option<(String, String, i64, Option<String>, i64, Option<String>)> = conn
            .query_row(
                "SELECT project_name, title, COALESCE(title_locked, 0), context_summary, \
                 COALESCE(compacted_before_id, 0), goal_json \
                 FROM agent_threads WHERE id = ?1",
                [thread_id],
                |r| {
                    Ok((
                        r.get(0)?,
                        r.get(1)?,
                        r.get(2)?,
                        r.get(3)?,
                        r.get(4)?,
                        r.get(5)?,
                    ))
                },
            )
            .optional()?;
        let Some((proj_name, cur_title, t_locked, ctx_summary, compacted_before_id, goal_json)) =
            thread_row
        else {
            return Err(ApiError(AppError::not_found("对话不存在")));
        };

        let (uid, u_created, hist, regen_images) = if regenerate {
            let last_user: Option<(i64, String, Option<String>, String)> = conn
                .query_row(
                    "SELECT id, content, attachments_json, created_at FROM agent_messages \
                     WHERE thread_id = ?1 AND role = 'user' ORDER BY id DESC LIMIT 1",
                    [thread_id],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
                )
                .optional()?;
            let Some((last_uid, last_content, last_att_raw, last_at)) = last_user else {
                return Err(ApiError(AppError::invalid("当前对话暂无可重新生成的提问")));
            };
            if compacted_before_id > 0 && last_uid <= compacted_before_id {
                return Err(ApiError(AppError::invalid(
                    "上一条提问已被压缩归档，请发送新消息继续对话",
                )));
            }
            user_text = last_content;
            let mut regen_images: Vec<(String, std::path::PathBuf)> = Vec::new();
            if let Some(ar) = last_att_raw.as_deref() {
                if let Ok(Value::Array(arr)) = serde_json::from_str::<Value>(ar) {
                    for a in arr {
                        let k = a.get("kind").and_then(|v| v.as_str()).unwrap_or("");
                        if k == "item" {
                            if let Some(iid) = a.get("itemId").and_then(|v| v.as_i64()) {
                                if iid > 0 && !attached_item_ids.contains(&iid) {
                                    attached_item_ids.push(iid);
                                }
                            }
                        } else if k == "image" {
                            if let Some(fname) = a.get("filename").and_then(|v| v.as_str()) {
                                let mime = a
                                    .get("mime")
                                    .and_then(|v| v.as_str())
                                    .unwrap_or("image/png")
                                    .to_string();
                                let fpath = state.data_dir.join("agent-attachments").join(fname);
                                regen_images.push((mime, fpath));
                            }
                        }
                        stored_attachments.push(a);
                    }
                }
            }
            let mut stmt = conn.prepare(
                "SELECT role, content, attachments_json FROM agent_messages \
                 WHERE thread_id = ?1 AND id > ?2 AND id < ?3 ORDER BY id DESC LIMIT 30",
            )?;
            let mut h: Vec<(String, String, Option<String>)> = stmt
                .query_map(params![thread_id, compacted_before_id, last_uid], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?))
                })?
                .filter_map(|r| r.ok())
                .collect();
            h.reverse();
            (last_uid, last_at, h, regen_images)
        } else {
            let mut stmt = conn.prepare(
                "SELECT role, content, attachments_json FROM agent_messages \
                 WHERE thread_id = ?1 AND id > ?2 ORDER BY id DESC LIMIT 30",
            )?;
            let mut h: Vec<(String, String, Option<String>)> = stmt
                .query_map(params![thread_id, compacted_before_id], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?))
                })?
                .filter_map(|r| r.ok())
                .collect();
            h.reverse();

            let att_json = if stored_attachments.is_empty() {
                None
            } else {
                Some(Value::Array(stored_attachments.clone()).to_string())
            };
            let now = now_iso();
            conn.execute(
                "INSERT INTO agent_messages(thread_id, role, content, thinking, tool_calls_json, attachments_json, created_at) \
                 VALUES (?1, 'user', ?2, NULL, NULL, ?3, ?4)",
                params![thread_id, user_text, att_json, now],
            )?;
            let new_uid = conn.last_insert_rowid();
            if t_locked == 0 && (cur_title == "新对话" || cur_title.trim().is_empty()) {
                let auto_title =
                    truncate_str(user_text.lines().next().unwrap_or(&user_text).trim(), 24);
                let _ = conn.execute(
                    "UPDATE agent_threads SET title = ?1, updated_at = ?2 WHERE id = ?3",
                    params![auto_title, now, thread_id],
                );
            } else {
                let _ = conn.execute(
                    "UPDATE agent_threads SET updated_at = ?1 WHERE id = ?2",
                    params![now, thread_id],
                );
            }
            (new_uid, now, h, Vec::new())
        };

        let prior_asst_cnt: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM agent_messages WHERE thread_id = ?1 AND role = 'assistant'",
                [thread_id],
                |r| r.get(0),
            )
            .unwrap_or(0);

        let th = thread_json(&conn, thread_id)?
            .ok_or_else(|| AppError::not_found("对话不存在"))?;

        let item_hint: Option<String> = ctx_item_id.and_then(|iid| {
            conn.query_row(
                "SELECT COALESCE(title,''), COALESCE(title_zh,'') FROM items WHERE id=?1",
                [iid],
                |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
            )
            .ok()
            .map(|(t, tz)| {
                if tz.trim().is_empty() || tz.trim() == t.trim() {
                    format!("itemId={iid}「{t}」")
                } else {
                    format!("itemId={iid}「{t} / {tz}」")
                }
            })
        });

        let attached_ctx = build_attached_items_context(&conn, &attached_item_ids);

        (
            cfg,
            locale,
            proj_name,
            t_locked != 0,
            prior_asst_cnt,
            ctx_summary.unwrap_or_default(),
            goal_json,
            hist,
            uid,
            u_created,
            th,
            item_hint,
            attached_ctx,
            regen_images,
        )
    };

    for (mime, fpath) in regen_images {
        if let Ok(bytes) = tokio::fs::read(&fpath).await {
            turn_image_data_urls.push(format!("data:{mime};base64,{}", base64_encode(&bytes)));
        }
    }

    let context_window = req_context_window
        .unwrap_or_else(|| infer_model_context_window(&cfg.provider, &cfg.model));

    let Some(run) = state.agent_runtime.try_start_run(thread_id) else {
        return Err(ApiError(AppError::conflict(
            "该对话当前已有正在运行的任务，请等待完成或先取消后再试",
        )));
    };
    let run_bg = Arc::clone(&run);

    tokio::spawn(async move {
        struct RunFinishGuard {
            run: Arc<ActiveAgentRun>,
            reason: &'static str,
        }
        impl Drop for RunFinishGuard {
            fn drop(&mut self) {
                self.run.emit(
                    "run_end",
                    &json!({
                        "runId": self.run.run_id,
                        "reason": self.reason,
                    }),
                );
                self.run.mark_finished();
            }
        }

        let mut run_guard = RunFinishGuard {
            run: Arc::clone(&run_bg),
            reason: "error",
        };
        let mut cancel_rx = run_bg.subscribe_cancel();
        let client = state.booth.client();
        let tools = agent_tool_definitions(cfg.allow_unity_write);

        loop {
            let has_images = !turn_image_data_urls.is_empty();
            let user_msg_json = json!({
                "id": user_msg_id,
                "threadId": thread_id,
                "role": "user",
                "content": user_text,
                "thinking": Value::Null,
                "toolCalls": [],
                "attachments": stored_attachments,
                "createdAt": user_msg_at,
            });
            let start_payload = json!({
                "runId": run_bg.run_id,
                "thread": initial_thread,
                "userMessage": user_msg_json,
            });
            run_bg.emit("start", &start_payload);

            let trigger_probe = format!(
                "{}\n{}\n{}",
                user_text,
                selected_item_hint.as_deref().unwrap_or(""),
                attached_items_context
            );
            let auto_skill_ids = agent_skills::match_triggered_skills(
                &state.data_dir,
                &trigger_probe,
                &skill_ids,
                cfg.allow_unity_write,
                2,
            );
            let build_sys_prompt = |summary: &str, goal: Option<&str>| {
                agent_modding_tools::build_agent_system_prompt(
                    &state.data_dir,
                    &SystemPromptContext {
                        allow_unity_write: cfg.allow_unity_write,
                        require_write_approval: cfg.write_policy == UnityWritePolicy::Approve,
                        custom_instructions: &cfg.custom_instructions,
                        thread_proj_name: &thread_proj_name,
                        project_path: ctx_project_path.as_deref(),
                        avatar_name: ctx_avatar.as_deref(),
                        selected_item_hint: selected_item_hint.as_deref(),
                        locale,
                        locale_rule: locale_prompt_rule(locale),
                        pinned_skill_ids: &skill_ids,
                        auto_skill_ids: &auto_skill_ids,
                        context_summary: summary,
                        goal_json: goal,
                    },
                )
            };

            let system_prompt = build_sys_prompt(&context_summary, active_goal_json.as_deref());

            let mut llm_messages: Vec<Value> = Vec::with_capacity(history_msgs.len() + 2);
            llm_messages.push(json!({ "role": "system", "content": system_prompt }));
            for (r, c, att_raw) in &history_msgs {
                if r == "user" || r == "assistant" {
                    let mut msg_txt = truncate_str(c, 2500);
                    if r == "user" {
                        if let Some(ar) = att_raw.as_deref() {
                            if let Ok(Value::Array(arr)) = serde_json::from_str::<Value>(ar) {
                                let notes: Vec<String> = arr
                                    .iter()
                                    .filter_map(|a| match a.get("kind").and_then(|k| k.as_str()) {
                                        Some("item") => Some(format!(
                                            "[附带素材 #{} 《{}》]",
                                            a.get("itemId").and_then(|v| v.as_i64()).unwrap_or(0),
                                            a.get("title").and_then(|v| v.as_str()).unwrap_or("")
                                        )),
                                        Some("image") => Some(format!(
                                            "[附带历史图片：{}]",
                                            a.get("name").and_then(|v| v.as_str()).unwrap_or("image")
                                        )),
                                        _ => None,
                                    })
                                    .collect();
                                if !notes.is_empty() {
                                    msg_txt.push_str(&format!("\n{}", notes.join(" ")));
                                }
                            }
                        }
                    }
                    llm_messages.push(json!({ "role": r, "content": msg_txt }));
                }
            }

            let enriched_user_text = format!("{user_text}{attached_items_context}");
            let mut current_turn_start_idx = llm_messages.len();
            let mut enriched_user_msg_idx: Option<usize> = Some(current_turn_start_idx);
            if has_images {
                let mut parts = vec![json!({ "type": "text", "text": enriched_user_text })];
                for data_url in &turn_image_data_urls {
                    parts.push(json!({
                        "type": "image_url",
                        "image_url": { "url": data_url }
                    }));
                }
                llm_messages.push(json!({ "role": "user", "content": parts }));
            } else {
                llm_messages.push(json!({ "role": "user", "content": enriched_user_text }));
            }

            let mut tool_log: Vec<Value> = Vec::new();
            let mut thinking_all = String::new();
            let mut final_reply = String::new();
            let mut use_tools = true;
            let mut step_seq = 0usize;
            let mut total_pruned_saved: u64 = 0;
            let mut auto_compacted_this_turn = false;

            let mut last_prompt_tokens: u64 = 0;
            let mut sum_prompt_tokens: u64 = 0;
            let mut sum_completion_tokens: u64 = 0;
            let mut sum_reasoning_tokens: u64 = 0;
            let mut sum_cached_tokens: u64 = 0;
            let mut any_reasoning_exact = false;

            let accumulate_usage = |u: &TurnUsage,
                                    last_p: &mut u64,
                                    sum_p: &mut u64,
                                    sum_c: &mut u64,
                                    sum_r: &mut u64,
                                    sum_ca: &mut u64,
                                    any_rx: &mut bool| {
                if u.prompt_tokens > 0 {
                    *last_p = u.prompt_tokens;
                    *sum_p += u.prompt_tokens;
                }
                *sum_c += u.completion_tokens;
                *sum_r += u.reasoning_tokens;
                *sum_ca += u.cached_tokens;
                if u.has_reasoning_exact {
                    *any_rx = true;
                }
            };

            let mut round_has_tool_images = false;
            let mut snapshot_taken_this_turn = false;
            let mut attachments_tokens = estimate_tokens(&attached_items_context)
                + selected_item_hint
                    .as_deref()
                    .map(estimate_tokens)
                    .unwrap_or(0)
                + (turn_image_data_urls.len() as u64) * 1024;
            let mut max_rounds = parse_goal_max_rounds(active_goal_json.as_deref())
                .unwrap_or(10)
                .clamp(6, 16);
            let mut round = 0usize;

            while round < max_rounds {
                if run_bg.is_cancelled() {
                    break;
                }

                // Reload goal_json each round so mid-run user edits/deletes aren't overwritten by stale cache.
                if let Ok(latest_goal_json) = state
                    .db_blocking(move |conn| {
                        conn.query_row(
                            "SELECT goal_json FROM agent_threads WHERE id = ?1",
                            [thread_id],
                            |r| r.get::<_, Option<String>>(0),
                        )
                        .optional()
                        .map(|opt| opt.flatten())
                        .map_err(|e| AppError::internal(e.to_string()))
                    })
                    .await
                {
                    if latest_goal_json != active_goal_json {
                        active_goal_json = latest_goal_json;
                        max_rounds = parse_goal_max_rounds(active_goal_json.as_deref())
                            .unwrap_or(10)
                            .clamp(6, 16);
                        let new_sys =
                            build_sys_prompt(&context_summary, active_goal_json.as_deref());
                        if let Some(sys_msg) = llm_messages.first_mut() {
                            sys_msg["content"] = json!(new_sys);
                        }
                    }
                }

                // Drain mid-run user steer corrections before each LLM round.
                let steers = run_bg.drain_steers();
                for steer in steers {
                    let (steer_stored, steer_images, _steer_item_ids) =
                        match process_raw_attachments(&state.data_dir, steer.attachments) {
                            Ok(v) => v,
                            Err(e) => {
                                tracing::warn!("Ignoring malformed steer attachments: {}", e.message);
                                (Vec::new(), Vec::new(), Vec::new())
                            }
                        };
                    let steer_att_json = if steer_stored.is_empty() {
                        None
                    } else {
                        Some(Value::Array(steer_stored.clone()).to_string())
                    };
                    let steer_now = now_iso();
                    let steer_msg_id = state
                        .db
                        .conn()
                        .ok()
                        .and_then(|conn| {
                            conn.execute(
                                "INSERT INTO agent_messages(thread_id, role, content, thinking, tool_calls_json, attachments_json, created_at) \
                                 VALUES (?1, 'user', ?2, NULL, NULL, ?3, ?4)",
                                params![thread_id, steer.message, steer_att_json, steer_now],
                            )
                            .ok()?;
                            let sid = conn.last_insert_rowid();
                            let _ = conn.execute(
                                "UPDATE agent_threads SET updated_at = ?1 WHERE id = ?2",
                                params![steer_now, thread_id],
                            );
                            Some(sid)
                        })
                        .unwrap_or(0);
                    let steer_user_msg = json!({
                        "id": steer_msg_id,
                        "threadId": thread_id,
                        "role": "user",
                        "content": steer.message,
                        "thinking": Value::Null,
                        "toolCalls": [],
                        "attachments": steer_stored,
                        "createdAt": steer_now,
                    });
                    run_bg.emit(
                        "steer_applied",
                        &json!({
                            "id": steer.id,
                            "message": steer.message,
                            "userMessage": steer_user_msg,
                        }),
                    );
                    if steer_images.is_empty() {
                        llm_messages.push(json!({
                            "role": "user",
                            "content": format!("[用户中途纠偏] {}", steer.message),
                        }));
                    } else {
                        round_has_tool_images = true;
                        attachments_tokens += (steer_images.len() as u64) * 1024;
                        let mut parts = vec![json!({
                            "type": "text",
                            "text": format!("[用户中途纠偏] {}", steer.message)
                        })];
                        for data_url in steer_images {
                            parts.push(json!({
                                "type": "image_url",
                                "image_url": { "url": data_url }
                            }));
                        }
                        llm_messages.push(json!({ "role": "user", "content": parts }));
                    }
                }

                // Stage 1: prune older tool results (>2 rounds ago, >300 chars) in-place.
                let prune_report = prune_old_tool_results(&mut llm_messages, 2);
                if prune_report.pruned_count > 0 {
                    total_pruned_saved += prune_report.tokens_saved;
                    let prune_payload = json!({
                        "prunedCount": prune_report.pruned_count,
                        "tokensSaved": prune_report.tokens_saved,
                        "totalPrunedSaved": total_pruned_saved,
                    });
                    run_bg.emit("context_pruned", &prune_payload);
                }

                // Stage 2: automatic compaction when estimated context >= 75% of model window.
                let est_tokens = estimate_messages_tokens(&llm_messages);
                if !auto_compacted_this_turn
                    && est_tokens.saturating_mul(100) >= context_window.saturating_mul(75)
                {
                    let uncompacted_count: i64 = state
                        .db
                        .conn()
                        .ok()
                        .and_then(|c| {
                            let cid: i64 = c
                                .query_row(
                                    "SELECT COALESCE(compacted_before_id, 0) FROM agent_threads WHERE id = ?1",
                                    [thread_id],
                                    |r| r.get(0),
                                )
                                .unwrap_or(0);
                            c.query_row(
                                "SELECT COUNT(*) FROM agent_messages WHERE thread_id = ?1 AND id > ?2",
                                params![thread_id, cid],
                                |r| r.get(0),
                            )
                            .ok()
                        })
                        .unwrap_or(0);
                    if uncompacted_count >= 4 {
                        match perform_thread_compaction(
                            &state,
                            thread_id,
                            false,
                            Some(locale),
                            Some(user_msg_id),
                        )
                        .await
                        {
                            Ok(outcome) => {
                                auto_compacted_this_turn = true;
                                context_summary = outcome.summary.clone();
                                let new_sys =
                                    build_sys_prompt(&context_summary, active_goal_json.as_deref());
                                if let Some(sys_msg) = llm_messages.first_mut() {
                                    sys_msg["content"] = json!(new_sys);
                                }
                                if current_turn_start_idx > 1
                                    && current_turn_start_idx < llm_messages.len()
                                {
                                    let drained = current_turn_start_idx - 1;
                                    llm_messages.drain(1..current_turn_start_idx);
                                    current_turn_start_idx = 1;
                                    if let Some(ref mut e_idx) = enriched_user_msg_idx {
                                        *e_idx = e_idx.saturating_sub(drained);
                                    }
                                }
                                let compact_payload = json!({
                                    "thread": outcome.thread,
                                    "compactedCount": outcome.compacted_count,
                                    "summary": outcome.summary,
                                    "estimatedTokensAfter": outcome.estimated_tokens_after,
                                    "prunedTokensSaved": total_pruned_saved,
                                    "automatic": true,
                                });
                                run_bg.emit("compacted", &compact_payload);
                            }
                            Err(e) => {
                                auto_compacted_this_turn = true;
                                step_seq += 1;
                                let warn_label = match locale {
                                    "en-US" => "Auto context compaction skipped (failed)",
                                    "ja-JP" => "自動コンテキスト圧縮をスキップ（失敗）",
                                    _ => "自动上下文压缩失败，本轮跳过重试",
                                };
                                run_bg.emit(
                                    "step",
                                    &json!({
                                        "id": format!("tool-compact-{step_seq}"),
                                        "kind": "status",
                                        "name": "auto_compaction",
                                        "label": warn_label,
                                        "ok": false,
                                        "status": "error",
                                        "summary": truncate_str(&e.message, 200),
                                    }),
                                );
                            }
                        }
                    }
                }

                step_seq += 1;
                let llm_step_id = format!("llm-{step_seq}");
                let llm_label = if round == 0 {
                    format!("第 {} 步 · 分析问题与规划思路", round + 1)
                } else {
                    format!("第 {} 步 · 汇总工具结果并推理", round + 1)
                };
                run_bg.emit(
                    "step",
                    &json!({
                        "id": llm_step_id,
                        "kind": "llm",
                        "label": llm_label,
                        "status": "running",
                    }),
                );

                let round_start = Instant::now();
                let run_think = Arc::clone(&run_bg);
                let run_content = Arc::clone(&run_bg);
                let mut need_think_sep = !thinking_all.is_empty();
                let call_fut = call_llm_chat_stream(
                    &client,
                    &cfg,
                    &llm_messages,
                    if use_tools { Some(&tools) } else { None },
                    has_images || round_has_tool_images,
                    |t| {
                        if need_think_sep && !t.trim().is_empty() {
                            need_think_sep = false;
                            run_think.emit("thinking", &json!({ "delta": "\n\n" }));
                        }
                        run_think.emit("thinking", &json!({ "delta": t }));
                    },
                    |c| {
                        run_content.emit("content", &json!({ "delta": c }));
                    },
                );
                let call_res = tokio::select! {
                    biased;
                    _ = wait_cancelled(&mut cancel_rx) => None,
                    res = call_fut => Some(res),
                };
                let Some(call_res) = call_res else {
                    run_bg.emit(
                        "step",
                        &json!({
                            "id": llm_step_id,
                            "kind": "llm",
                            "label": llm_label,
                            "status": "error",
                            "summary": "已由用户取消",
                            "durationMs": round_start.elapsed().as_millis() as u64,
                        }),
                    );
                    break;
                };

                let turn = match call_res {
                    Ok(v) => v,
                    Err(e)
                        if round_has_tool_images
                            && !has_images
                            && e.code == "VISION_UNSUPPORTED" =>
                    {
                        round_has_tool_images = false;
                        for msg in &mut llm_messages {
                            if let Some(arr) = msg.get("content").and_then(|v| v.as_array()) {
                                let text_only: Vec<String> = arr
                                    .iter()
                                    .filter_map(|p| {
                                        p.get("text").and_then(|t| t.as_str()).map(String::from)
                                    })
                                    .collect();
                                if !text_only.is_empty() {
                                    msg["content"] = json!(format!(
                                        "{} (注：当前模型不支持视觉输入，无法直接读取图片内容；请切换支持视觉的模型，或改用文本说明/文字描述继续)",
                                        text_only.join("\n")
                                    ));
                                }
                            }
                        }
                        let rt2 = Arc::clone(&run_bg);
                        let rc2 = Arc::clone(&run_bg);
                        let retry_fut = call_llm_chat_stream(
                            &client,
                            &cfg,
                            &llm_messages,
                            if use_tools { Some(&tools) } else { None },
                            false,
                            |t| {
                                rt2.emit("thinking", &json!({ "delta": t }));
                            },
                            |c| {
                                rc2.emit("content", &json!({ "delta": c }));
                            },
                        );
                        let Some(retry_res) = (tokio::select! {
                            biased;
                            _ = wait_cancelled(&mut cancel_rx) => None,
                            res = retry_fut => Some(res),
                        }) else {
                            run_bg.emit(
                                "step",
                                &json!({
                                    "id": llm_step_id,
                                    "kind": "llm",
                                    "label": llm_label,
                                    "status": "error",
                                    "summary": "已由用户取消",
                                    "durationMs": round_start.elapsed().as_millis() as u64,
                                }),
                            );
                            break;
                        };
                        match retry_res {
                            Ok(v) => v,
                            Err(err2) => {
                                run_bg.emit(
                                    "step",
                                    &json!({
                                        "id": llm_step_id,
                                        "kind": "llm",
                                        "label": llm_label,
                                        "status": "error",
                                        "summary": err2.message,
                                        "durationMs": round_start.elapsed().as_millis() as u64,
                                    }),
                                );
                                run_bg.emit("error", &json!({ "message": err2.message }));
                                run_guard.reason = "error";
                                return;
                            }
                        }
                    }
                    Err(e)
                        if use_tools
                            && e.status == 400
                            && e.code != "VISION_UNSUPPORTED"
                            && (e.message.to_ascii_lowercase().contains("tool")
                                || e.message.to_ascii_lowercase().contains("function")) =>
                    {
                        use_tools = false;
                        let rt2 = Arc::clone(&run_bg);
                        let rc2 = Arc::clone(&run_bg);
                        let retry_fut = call_llm_chat_stream(
                            &client,
                            &cfg,
                            &llm_messages,
                            None,
                            has_images || round_has_tool_images,
                            |t| {
                                rt2.emit("thinking", &json!({ "delta": t }));
                            },
                            |c| {
                                rc2.emit("content", &json!({ "delta": c }));
                            },
                        );
                        let Some(retry_res) = (tokio::select! {
                            biased;
                            _ = wait_cancelled(&mut cancel_rx) => None,
                            res = retry_fut => Some(res),
                        }) else {
                            run_bg.emit(
                                "step",
                                &json!({
                                    "id": llm_step_id,
                                    "kind": "llm",
                                    "label": llm_label,
                                    "status": "error",
                                    "summary": "已由用户取消",
                                    "durationMs": round_start.elapsed().as_millis() as u64,
                                }),
                            );
                            break;
                        };
                        match retry_res {
                            Ok(v) => v,
                            Err(err2) => {
                                run_bg.emit(
                                    "step",
                                    &json!({
                                        "id": llm_step_id,
                                        "kind": "llm",
                                        "label": llm_label,
                                        "status": "error",
                                        "summary": err2.message,
                                        "durationMs": round_start.elapsed().as_millis() as u64,
                                    }),
                                );
                                run_bg.emit("error", &json!({ "message": err2.message }));
                                run_guard.reason = "error";
                                return;
                            }
                        }
                    }
                    Err(e) => {
                        run_bg.emit(
                            "step",
                            &json!({
                                "id": llm_step_id,
                                "kind": "llm",
                                "label": llm_label,
                                "status": "error",
                                "summary": e.message,
                                "durationMs": round_start.elapsed().as_millis() as u64,
                            }),
                        );
                        run_bg.emit("error", &json!({ "message": e.message }));
                        run_guard.reason = "error";
                        return;
                    }
                };

                accumulate_usage(
                    &turn.usage,
                    &mut last_prompt_tokens,
                    &mut sum_prompt_tokens,
                    &mut sum_completion_tokens,
                    &mut sum_reasoning_tokens,
                    &mut sum_cached_tokens,
                    &mut any_reasoning_exact,
                );

                let round_ms = round_start.elapsed().as_millis() as u64;
                if !turn.thinking.trim().is_empty() {
                    if !thinking_all.is_empty() {
                        thinking_all.push_str("\n\n");
                    }
                    thinking_all.push_str(turn.thinking.trim());
                }

                let round_summary = if !turn.tool_calls.is_empty() {
                    format!("决定调用 {} 个工具继续排查", turn.tool_calls.len())
                } else {
                    "已生成回答".to_string()
                };
                run_bg.emit(
                    "step",
                    &json!({
                        "id": llm_step_id,
                        "kind": "llm",
                        "label": llm_label,
                        "status": "done",
                        "summary": round_summary,
                        "durationMs": round_ms,
                    }),
                );

                if !turn.tool_calls.is_empty() {
                    let mut assistant_msg = json!({
                        "role": "assistant",
                        "content": if turn.content.is_empty() { Value::Null } else { json!(turn.content) },
                        "tool_calls": turn.tool_calls,
                    });
                    if !turn.thinking.trim().is_empty() {
                        assistant_msg["reasoning_content"] = json!(turn.thinking.trim());
                    }
                    llm_messages.push(assistant_msg);
                    let mut pending_vision_shots: Vec<(String, String, String)> = Vec::new();
                    for tc in turn.tool_calls {
                        if run_bg.is_cancelled() {
                            break;
                        }
                        step_seq += 1;
                        let tool_step_id = format!("tool-{step_seq}");
                        let tc_id = tc
                            .get("id")
                            .and_then(|v| v.as_str())
                            .unwrap_or("call_0")
                            .to_string();
                        let fn_name = tc
                            .pointer("/function/name")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string();
                        let raw_args = tc
                            .pointer("/function/arguments")
                            .and_then(|v| v.as_str())
                            .unwrap_or("{}");
                        let parsed_args =
                            serde_json::from_str::<Value>(raw_args).unwrap_or_else(|_| json!({}));
                        let label = tool_display_label(&fn_name, &parsed_args, locale);

                        run_bg.emit(
                            "step",
                            &json!({
                                "id": tool_step_id,
                                "kind": "tool",
                                "name": fn_name,
                                "label": label,
                                "args": parsed_args,
                                "status": "running",
                            }),
                        );

                        // Inline persistent Goal state update
                        if fn_name == "update_goal" {
                            let t0 = Instant::now();
                            let (ok, summary, result_json) = match normalize_goal_value(&parsed_args)
                            {
                                Ok(normalized_goal) => {
                                    let goal_str = normalized_goal.to_string();
                                    let db_res = state.db.conn().and_then(|conn| {
                                        conn.execute(
                                            "UPDATE agent_threads SET goal_json = ?1, goal_revision = COALESCE(goal_revision, 0) + 1, updated_at = ?2 WHERE id = ?3",
                                            params![goal_str, now_iso(), thread_id],
                                        )
                                        .map_err(|e| AppError::internal(e.to_string()))?;
                                        thread_json(&conn, thread_id)?
                                            .ok_or_else(|| AppError::not_found("对话不存在"))
                                    });
                                    match db_res {
                                        Ok(updated_th) => {
                                            active_goal_json = Some(goal_str);
                                            max_rounds = parse_goal_max_rounds(
                                                active_goal_json.as_deref(),
                                            )
                                            .unwrap_or(10)
                                            .clamp(6, 16);
                                            let new_sys = build_sys_prompt(
                                                &context_summary,
                                                active_goal_json.as_deref(),
                                            );
                                            if let Some(sys_msg) = llm_messages.first_mut() {
                                                sys_msg["content"] = json!(new_sys);
                                            }
                                            run_bg.emit(
                                                "goal_updated",
                                                &json!({
                                                    "thread": updated_th,
                                                    "goal": normalized_goal,
                                                }),
                                            );
                                            let phase = normalized_goal
                                                .get("phase")
                                                .and_then(|v| v.as_str())
                                                .unwrap_or("active");
                                            let sum = match locale {
                                                "en-US" => {
                                                    format!("Updated task goal (phase: {phase})")
                                                }
                                                "ja-JP" => {
                                                    format!("タスク目標を更新（phase: {phase}）")
                                                }
                                                _ => format!("已更新任务目标与进度（状态：{phase}）"),
                                            };
                                            (
                                                true,
                                                sum,
                                                json!({ "ok": true, "goal": normalized_goal }),
                                            )
                                        }
                                        Err(e) => (
                                            false,
                                            format!("保存任务目标失败：{}", e.message),
                                            json!({ "ok": false, "error": e.message }),
                                        ),
                                    }
                                }
                                Err(e) => (
                                    false,
                                    format!("任务目标格式无效：{}", e.message),
                                    json!({ "ok": false, "error": e.message }),
                                ),
                            };
                            let duration_ms = t0.elapsed().as_millis() as u64;
                            let preview = truncate_str(&result_json.to_string(), 600);
                            let step_record = json!({
                                "id": tool_step_id,
                                "kind": "tool",
                                "name": fn_name,
                                "label": label,
                                "args": parsed_args,
                                "ok": ok,
                                "status": if ok { "done" } else { "error" },
                                "summary": summary,
                                "durationMs": duration_ms,
                                "preview": preview,
                            });
                            run_bg.emit("step", &step_record);
                            tool_log.push(step_record);
                            llm_messages.push(json!({
                                "role": "tool",
                                "tool_call_id": tc_id,
                                "content": truncate_str(&result_json.to_string(), 6000),
                            }));
                            continue;
                        }

                        // Interactive ask_user suspend-resume
                        if fn_name == "ask_user" {
                            let t0 = Instant::now();
                            let question = parsed_args
                                .get("question")
                                .and_then(|v| v.as_str())
                                .unwrap_or("")
                                .trim()
                                .to_string();
                            let options = parsed_args
                                .get("options")
                                .cloned()
                                .unwrap_or_else(|| json!([]));
                            let allow_custom = parsed_args
                                .get("allowCustom")
                                .and_then(|v| v.as_bool())
                                .unwrap_or(true);
                            let multi_select = parsed_args
                                .get("multiSelect")
                                .and_then(|v| v.as_bool())
                                .unwrap_or(false);
                            let mut ask_payload = json!({
                                "question": question,
                                "options": options,
                                "allowCustom": allow_custom,
                                "multiSelect": multi_select,
                            });
                            let interaction_id = uuid::Uuid::new_v4().to_string();
                            ask_payload["interactionId"] = json!(interaction_id);
                            let (_req_seq, answer_rx) = run_bg.emit_ask_user_request(
                                interaction_id.clone(),
                                ask_payload,
                            );

                            enum AskWaitResult {
                                Answered(super::runtime::AskUserAnswer),
                                Cancelled,
                                Timeout,
                            }
                            let wait_res = tokio::select! {
                                res = answer_rx => match res {
                                    Ok(ans) => AskWaitResult::Answered(ans),
                                    Err(_) => {
                                        if run_bg.is_cancelled() {
                                            AskWaitResult::Cancelled
                                        } else {
                                            AskWaitResult::Timeout
                                        }
                                    }
                                },
                                _ = async {
                                    while !*cancel_rx.borrow() {
                                        if cancel_rx.changed().await.is_err() {
                                            break;
                                        }
                                    }
                                } => AskWaitResult::Cancelled,
                                _ = tokio::time::sleep(Duration::from_secs(600)) => AskWaitResult::Timeout,
                            };
                            run_bg.clear_interaction(&interaction_id);
                            let duration_ms = t0.elapsed().as_millis() as u64;

                            let (outcome_ok, outcome_summary, outcome_result_json, status_str) =
                                match wait_res {
                                    AskWaitResult::Answered(ans) => {
                                        let chosen = if !ans.selected_ids.is_empty() {
                                            ans.selected_ids.join(", ")
                                        } else {
                                            ans.custom_text.clone().unwrap_or_default()
                                        };
                                        let sum = match locale {
                                            "en-US" => {
                                                format!("User selected: {}", truncate_str(&chosen, 60))
                                            }
                                            "ja-JP" => format!(
                                                "ユーザーの選択: {}",
                                                truncate_str(&chosen, 60)
                                            ),
                                            _ => format!("用户已选择：{}", truncate_str(&chosen, 60)),
                                        };
                                        (
                                            true,
                                            sum,
                                            json!({
                                                "ok": true,
                                                "selectedIds": ans.selected_ids,
                                                "customText": ans.custom_text,
                                            }),
                                            "answered",
                                        )
                                    }
                                    AskWaitResult::Cancelled => {
                                        let sum = match locale {
                                            "en-US" => "User cancelled the prompt".to_string(),
                                            "ja-JP" => "ユーザーが確認をキャンセルしました".to_string(),
                                            _ => "用户已取消本次交互确认".to_string(),
                                        };
                                        (
                                            false,
                                            sum,
                                            json!({ "error": "USER_CANCELLED" }),
                                            "cancelled",
                                        )
                                    }
                                    AskWaitResult::Timeout => {
                                        let sum = match locale {
                                            "en-US" => {
                                                "Timed out waiting for user selection".to_string()
                                            }
                                            "ja-JP" => {
                                                "ユーザー選択の待機がタイムアウトしました".to_string()
                                            }
                                            _ => "等待用户选择超时（10 分钟）".to_string(),
                                        };
                                        (
                                            false,
                                            sum,
                                            json!({ "error": "INTERACTION_TIMEOUT" }),
                                            "timeout",
                                        )
                                    }
                                };

                            let resolved_payload = json!({
                                "interactionId": interaction_id,
                                "kind": "ask_user",
                                "status": status_str,
                            });
                            run_bg.emit("interaction_resolved", &resolved_payload);

                            let preview = truncate_str(&outcome_result_json.to_string(), 600);
                            let step_record = json!({
                                "id": tool_step_id,
                                "kind": "tool",
                                "name": fn_name,
                                "label": label,
                                "args": parsed_args,
                                "ok": outcome_ok,
                                "status": if outcome_ok { "done" } else { "error" },
                                "summary": outcome_summary,
                                "durationMs": duration_ms,
                                "preview": preview,
                            });
                            run_bg.emit("step", &step_record);
                            tool_log.push(step_record);

                            let tool_content = truncate_str(&outcome_result_json.to_string(), 6000);
                            llm_messages.push(json!({
                                "role": "tool",
                                "tool_call_id": tc_id,
                                "content": tool_content,
                            }));
                            if run_bg.is_cancelled() {
                                break;
                            }
                            continue;
                        }

                        // Write approval suspend-resume when policy == Approve
                        let mut approval_reject_err: Option<(String, Option<String>)> = None;
                        if cfg.write_policy == UnityWritePolicy::Approve
                            && agent_modding_tools::is_unity_write_tool(&fn_name)
                            && !run_bg.is_tool_approved(&fn_name)
                        {
                            if let Some(bound_pp) = ctx_project_path
                                .as_deref()
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                            {
                                let reason = parsed_args
                                    .get("reason")
                                    .and_then(|v| v.as_str())
                                    .unwrap_or("")
                                    .trim()
                                    .to_string();
                                let code_preview = if fn_name == "execute_unity_csharp" {
                                    parsed_args
                                        .get("code")
                                        .and_then(|v| v.as_str())
                                        .map(|s| truncate_str(s, 1500))
                                } else {
                                    None
                                };
                                let args_summary = truncate_str(&parsed_args.to_string(), 600);
                                let mut approval_payload = json!({
                                    "toolName": fn_name,
                                    "label": label,
                                    "targetProject": bound_pp,
                                    "reason": reason,
                                    "codePreview": code_preview,
                                    "argsSummary": args_summary,
                                    "autoSnapshotEnabled": cfg.auto_snapshot,
                                });
                                let interaction_id = uuid::Uuid::new_v4().to_string();
                                approval_payload["interactionId"] = json!(interaction_id);
                                let (_req_seq, decision_rx) = run_bg.emit_approval_request(
                                    interaction_id.clone(),
                                    approval_payload,
                                );

                                enum ApprovalWaitResult {
                                    Decided(ApprovalDecision),
                                    Cancelled,
                                    Timeout,
                                }
                                let wait_res = tokio::select! {
                                    res = decision_rx => match res {
                                        Ok(dec) => ApprovalWaitResult::Decided(dec),
                                        Err(_) => {
                                            if run_bg.is_cancelled() {
                                                ApprovalWaitResult::Cancelled
                                            } else {
                                                ApprovalWaitResult::Timeout
                                            }
                                        }
                                    },
                                    _ = async {
                                        while !*cancel_rx.borrow() {
                                            if cancel_rx.changed().await.is_err() {
                                                break;
                                            }
                                        }
                                    } => ApprovalWaitResult::Cancelled,
                                    _ = tokio::time::sleep(Duration::from_secs(600)) => ApprovalWaitResult::Timeout,
                                };
                                run_bg.clear_interaction(&interaction_id);

                                let resolved_status = match wait_res {
                                    ApprovalWaitResult::Decided(ApprovalDecision::ApproveOnce) => {
                                        "approved_once"
                                    }
                                    ApprovalWaitResult::Decided(
                                        ApprovalDecision::ApproveSession,
                                    ) => {
                                        run_bg.approve_tool(&fn_name);
                                        "approved_session"
                                    }
                                    ApprovalWaitResult::Decided(ApprovalDecision::Reject {
                                        reason,
                                    }) => {
                                        let sum = match (locale, reason.as_deref()) {
                                            ("en-US", Some(r)) => {
                                                format!("User rejected write: {r}")
                                            }
                                            ("en-US", None) => {
                                                "User rejected this Unity write".to_string()
                                            }
                                            ("ja-JP", Some(r)) => {
                                                format!("ユーザーが書き込みを拒否しました: {r}")
                                            }
                                            ("ja-JP", None) => {
                                                "ユーザーがこの Unity 書き込みを拒否しました"
                                                    .to_string()
                                            }
                                            (_, Some(r)) => format!("用户拒绝了此次写入：{r}"),
                                            (_, None) => "用户拒绝了此次 Unity 写入".to_string(),
                                        };
                                        approval_reject_err = Some((sum, reason));
                                        "rejected"
                                    }
                                    ApprovalWaitResult::Cancelled => {
                                        let sum = match locale {
                                            "en-US" => "Cancelled before Unity write".to_string(),
                                            "ja-JP" => {
                                                "Unity 書き込み前にキャンセルされました".to_string()
                                            }
                                            _ => "已取消本次 Unity 写入".to_string(),
                                        };
                                        approval_reject_err =
                                            Some((sum, Some("cancelled".to_string())));
                                        "cancelled"
                                    }
                                    ApprovalWaitResult::Timeout => {
                                        let sum = match locale {
                                            "en-US" => "Approval timed out (10 min)".to_string(),
                                            "ja-JP" => {
                                                "承認待機がタイムアウトしました（10分）".to_string()
                                            }
                                            _ => "等待写入审批超时（10 分钟）".to_string(),
                                        };
                                        approval_reject_err =
                                            Some((sum, Some("timeout".to_string())));
                                        "timeout"
                                    }
                                };

                                let resolved_payload = json!({
                                    "interactionId": interaction_id,
                                    "kind": "approval",
                                    "status": resolved_status,
                                });
                                run_bg.emit("interaction_resolved", &resolved_payload);
                            }
                        }

                        if let Some((reject_summary, reject_reason)) = approval_reject_err {
                            let reject_json = json!({
                                "error": "USER_REJECTED",
                                "reason": reject_reason,
                                "message": reject_summary,
                            });
                            let preview = truncate_str(&reject_json.to_string(), 600);
                            let step_record = json!({
                                "id": tool_step_id,
                                "kind": "tool",
                                "name": fn_name,
                                "label": label,
                                "args": parsed_args,
                                "ok": false,
                                "status": "error",
                                "summary": reject_summary,
                                "durationMs": 0u64,
                                "preview": preview,
                            });
                            run_bg.emit("step", &step_record);
                            tool_log.push(step_record);

                            llm_messages.push(json!({
                                "role": "tool",
                                "tool_call_id": tc_id,
                                "content": truncate_str(&reject_json.to_string(), 6000),
                            }));
                            if run_bg.is_cancelled() {
                                break;
                            }
                            continue;
                        }

                        // Auto-snapshot with Time Machine before the first Unity write tool in this turn
                        let mut snapshot_block_err: Option<String> = None;
                        if cfg.allow_unity_write
                            && cfg.auto_snapshot
                            && !snapshot_taken_this_turn
                            && agent_modding_tools::is_unity_write_tool(&fn_name)
                        {
                            if let Some(spp) = ctx_project_path
                                .as_deref()
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                            {
                                step_seq += 1;
                                let snap_step_id = format!("tool-snap-{step_seq}");
                                let snap_label = match locale {
                                    "en-US" => "Auto-create Time Machine safety snapshot",
                                    "ja-JP" => "タイムマシン安全スナップショットを自動作成",
                                    _ => "自动创建时间机器安全快照（防改炸）",
                                };
                                run_bg.emit(
                                    "step",
                                    &json!({
                                        "id": snap_step_id,
                                        "kind": "tool",
                                        "name": "auto_time_machine_snapshot",
                                        "label": snap_label,
                                        "status": "running",
                                    }),
                                );
                                let ts_short =
                                    chrono::Local::now().format("%m-%d %H:%M").to_string();
                                let snap_name = match locale {
                                    "en-US" => format!("Before AI edit · {ts_short}"),
                                    "ja-JP" => format!("AI 編集前 · {ts_short}"),
                                    _ => format!("AI 修改前 · {ts_short}"),
                                };
                                let snap_note = format!("Auto snapshot before AI tool `{fn_name}`");
                                let t_snap = Instant::now();
                                let snap_res =
                                    crate::routes::domain_b::timeline::create_ai_prewrite_snapshot(
                                        &state,
                                        spp,
                                        &snap_name,
                                        &snap_note,
                                    )
                                    .await;
                                let snap_ms = t_snap.elapsed().as_millis() as u64;
                                let (snap_ok, snap_summary, snap_preview, snap_args) = match snap_res {
                                    Ok(val) => {
                                        snapshot_taken_this_turn = true;
                                        let files = val.get("files").and_then(|v| v.as_u64());
                                        let actual_name = val
                                            .get("name")
                                            .and_then(|v| v.as_str())
                                            .map(str::trim)
                                            .filter(|s| !s.is_empty())
                                            .unwrap_or(&snap_name);
                                        let files_num = files.unwrap_or(0);
                                        let sum = match locale {
                                            "en-US" => format!(
                                                "Saved snapshot \"{actual_name}\" ({files_num} files)"
                                            ),
                                            "ja-JP" => format!(
                                                "スナップショット「{actual_name}」を保存（{files_num} ファイル）"
                                            ),
                                            _ => format!(
                                                "已拍时间机器快照「{actual_name}」（{files_num} 个文件）"
                                            ),
                                        };
                                        let mut meta = serde_json::Map::new();
                                        if let Some(id) = val.get("id").filter(|v| !v.is_null()) {
                                            meta.insert("snapshotId".to_string(), id.clone());
                                        }
                                        if let Some(pid) = val.get("projectId").filter(|v| !v.is_null()) {
                                            meta.insert("projectId".to_string(), pid.clone());
                                        }
                                        meta.insert("name".to_string(), json!(actual_name));
                                        if let Some(f) = files {
                                            meta.insert("files".to_string(), json!(f));
                                        }
                                        if let Some(sb) = val.get("storedBytes").filter(|v| !v.is_null()) {
                                            meta.insert("storedBytes".to_string(), sb.clone());
                                        }
                                        if let Some(ca) = val.get("createdAt").filter(|v| !v.is_null()) {
                                            meta.insert("createdAt".to_string(), ca.clone());
                                        }
                                        (true, sum, val.to_string(), Some(Value::Object(meta)))
                                    }
                                    Err(err_msg) => {
                                        let sum = match locale {
                                            "en-US" => format!(
                                                "Auto-snapshot failed; blocked Unity write: {err_msg}"
                                            ),
                                            "ja-JP" => format!(
                                                "自動スナップショットに失敗したため書き込みをブロック: {err_msg}"
                                            ),
                                            _ => format!("自动快照失败，已拦截 Unity 写入：{err_msg}"),
                                        };
                                        snapshot_block_err = Some(err_msg.clone());
                                        (false, sum, err_msg, None)
                                    }
                                };
                                let mut snap_rec = json!({
                                    "id": snap_step_id,
                                    "kind": "tool",
                                    "name": "auto_time_machine_snapshot",
                                    "label": snap_label,
                                    "ok": snap_ok,
                                    "status": if snap_ok { "done" } else { "error" },
                                    "summary": snap_summary,
                                    "durationMs": snap_ms,
                                    "preview": truncate_str(&snap_preview, 400),
                                });
                                if let Some(meta) = snap_args {
                                    snap_rec["args"] = meta;
                                }
                                run_bg.emit("step", &snap_rec);
                                tool_log.push(snap_rec);
                            }
                        }

                        let (
                            outcome_ok,
                            outcome_summary,
                            outcome_result_json,
                            outcome_screenshot_url,
                            outcome_vision_images,
                            duration_ms,
                        ) = if let Some(err_msg) = snapshot_block_err {
                            let blocked_summary = match locale {
                                "en-US" => format!(
                                    "Blocked Unity write because pre-write auto-snapshot failed: {err_msg}"
                                ),
                                "ja-JP" => format!(
                                    "書き込み前の自動スナップショットに失敗したため Unity 書き込みをブロックしました: {err_msg}"
                                ),
                                _ => format!("已拦截 Unity 写入：写前自动快照失败（{err_msg}）"),
                            };
                            (
                                false,
                                blocked_summary,
                                json!({
                                    "error": "AUTO_SNAPSHOT_FAILED",
                                    "message": format!("Auto-snapshot failed before Unity write: {err_msg}"),
                                }),
                                None,
                                Vec::new(),
                                0u64,
                            )
                        } else {
                            let t0 = Instant::now();
                            let tool_fut = execute_agent_tool(
                                &state,
                                &cfg,
                                &fn_name,
                                &parsed_args,
                                ctx_project_path.as_deref(),
                                locale,
                            );
                            let is_write_tool = agent_modding_tools::is_unity_write_tool(&fn_name);
                            let Some(outcome) = (if is_write_tool {
                                // Never drop an in-flight Unity write tool mid-execution: Unity's main thread
                                // would still finish mutating the scene while history loses the actual outcome.
                                Some(tool_fut.await)
                            } else {
                                tokio::select! {
                                    biased;
                                    _ = wait_cancelled(&mut cancel_rx) => None,
                                    res = tool_fut => Some(res),
                                }
                            }) else {
                                run_bg.emit(
                                    "step",
                                    &json!({
                                        "id": tool_step_id,
                                        "kind": "tool",
                                        "name": fn_name,
                                        "label": label,
                                        "args": parsed_args,
                                        "ok": false,
                                        "status": "error",
                                        "summary": "已由用户取消",
                                        "durationMs": t0.elapsed().as_millis() as u64,
                                    }),
                                );
                                let cancel_payload = json!({
                                    "threadId": thread_id,
                                    "runId": run_bg.run_id,
                                });
                                run_bg.emit("cancelled", &cancel_payload);
                                run_guard.reason = "cancelled";
                                return;
                            };
                            let duration_ms = t0.elapsed().as_millis() as u64;
                            (
                                outcome.ok,
                                outcome.summary,
                                outcome.result_json,
                                outcome.screenshot_url,
                                outcome.vision_images,
                                duration_ms,
                            )
                        };
                        let preview = truncate_str(&outcome_result_json.to_string(), 600);

                        let mut step_record = json!({
                            "id": tool_step_id,
                            "kind": "tool",
                            "name": fn_name,
                            "label": label,
                            "args": parsed_args,
                            "ok": outcome_ok,
                            "status": if outcome_ok { "done" } else { "error" },
                            "summary": outcome_summary,
                            "durationMs": duration_ms,
                            "preview": preview,
                        });
                        if let Some(ref surl) = outcome_screenshot_url {
                            step_record["screenshotUrl"] = json!(surl);
                        }
                        for vimg in outcome_vision_images {
                            pending_vision_shots.push((fn_name.clone(), vimg.label, vimg.data_url));
                        }
                        run_bg.emit("step", &step_record);
                        tool_log.push(step_record);

                        let tool_content = truncate_str(&outcome_result_json.to_string(), 6000);
                        llm_messages.push(json!({
                            "role": "tool",
                            "tool_call_id": tc_id,
                            "content": tool_content,
                        }));

                        if run_bg.is_cancelled() {
                            let cancel_payload = json!({
                                "threadId": thread_id,
                                "runId": run_bg.run_id,
                            });
                            run_bg.emit("cancelled", &cancel_payload);
                            run_guard.reason = "cancelled";
                            return;
                        }
                    }
                    if !pending_vision_shots.is_empty() {
                        round_has_tool_images = true;
                        let shots: Vec<_> = pending_vision_shots.into_iter().take(4).collect();
                        let has_readme = shots.iter().any(|(t, _, _)| t == "read_item_readme");
                        let has_viewport = shots.iter().any(|(t, _, _)| t != "read_item_readme");
                        let labels: Vec<String> = shots
                            .iter()
                            .enumerate()
                            .map(|(idx, (_, lbl, _))| format!("[图{}] {}", idx + 1, lbl))
                            .collect();
                        let header = match (has_readme, has_viewport) {
                            (true, false) => format!(
                                "以下是刚才从素材压缩包提取的图片版说明书（{}），请仔细阅读每张图中的文字、步骤与参数数值（如 BlendShape 名称与权重）：",
                                labels.join("、")
                            ),
                            (false, true) => format!(
                                "以下是刚才从 Unity 编辑器实时拍摄的 Avatar 视口图（{}），请结合画面检查穿模、粉红材质、明暗色差或穿戴效果：",
                                labels.join("、")
                            ),
                            _ => format!(
                                "以下是刚才工具返回的图片（{}），请仔细阅读其中的文字、参数数值与画面细节：",
                                labels.join("、")
                            ),
                        };
                        let mut parts = vec![json!({
                            "type": "text",
                            "text": header
                        })];
                        attachments_tokens += (shots.len() as u64) * 1024;
                        for (_tool, _desc, data_url) in shots {
                            parts.push(json!({
                                "type": "image_url",
                                "image_url": { "url": data_url }
                            }));
                        }
                        llm_messages.push(json!({ "role": "user", "content": parts }));
                    }
                    let round_goal_tokens =
                        estimate_goal_section_tokens(active_goal_json.as_deref());
                    let round_breakdown = compute_context_breakdown_with_user_idx(
                        &llm_messages,
                        round_goal_tokens,
                        attachments_tokens,
                        total_pruned_saved,
                        enriched_user_msg_idx,
                    );
                    run_bg.emit(
                        "usage",
                        &json!({
                            "promptTokens": sum_prompt_tokens,
                            "completionTokens": sum_completion_tokens,
                            "reasoningTokens": sum_reasoning_tokens,
                            "reasoningExact": any_reasoning_exact,
                            "cachedTokens": sum_cached_tokens,
                            "totalTokens": sum_prompt_tokens + sum_completion_tokens,
                            "breakdown": round_breakdown,
                        }),
                    );
                    round += 1;
                    continue;
                }

                final_reply = if turn.content.trim().is_empty() {
                    "（AI 返回了空内容）".to_string()
                } else {
                    turn.content.trim().to_string()
                };
                break;
            }

            if run_bg.is_cancelled() {
                let cancel_payload = json!({
                    "threadId": thread_id,
                    "runId": run_bg.run_id,
                });
                run_bg.emit("cancelled", &cancel_payload);
                run_guard.reason = "cancelled";
                return;
            }

            if final_reply.is_empty() {
                step_seq += 1;
                let sum_step_id = format!("llm-summary-{step_seq}");
                let sum_label = "汇总已获取结果并生成最终结论";
                run_bg.emit(
                    "step",
                    &json!({
                        "id": sum_step_id,
                        "kind": "llm",
                        "label": sum_label,
                        "status": "running",
                    }),
                );
                llm_messages.push(json!({
                    "role": "user",
                    "content": "工具调用轮次已达上限。请不要再调用工具，直接基于上面已获得的诊断结果，给出清晰的简体中文总结与排查建议。"
                }));
                let t_sum = Instant::now();
                let rt = Arc::clone(&run_bg);
                let rc = Arc::clone(&run_bg);
                let mut need_sep = !thinking_all.is_empty();
                let sum_fut = call_llm_chat_stream(
                    &client,
                    &cfg,
                    &llm_messages,
                    None,
                    has_images || round_has_tool_images,
                    |t| {
                        if need_sep && !t.trim().is_empty() {
                            need_sep = false;
                            rt.emit("thinking", &json!({ "delta": "\n\n" }));
                        }
                        rt.emit("thinking", &json!({ "delta": t }));
                    },
                    |c| {
                        rc.emit("content", &json!({ "delta": c }));
                    },
                );
                let Some(sum_res) = (tokio::select! {
                    biased;
                    _ = wait_cancelled(&mut cancel_rx) => None,
                    res = sum_fut => Some(res),
                }) else {
                    run_bg.emit(
                        "step",
                        &json!({
                            "id": sum_step_id,
                            "kind": "llm",
                            "label": sum_label,
                            "status": "error",
                            "summary": "已由用户取消",
                            "durationMs": t_sum.elapsed().as_millis() as u64,
                        }),
                    );
                    let cancel_payload = json!({
                        "threadId": thread_id,
                        "runId": run_bg.run_id,
                    });
                    run_bg.emit("cancelled", &cancel_payload);
                    run_guard.reason = "cancelled";
                    return;
                };
                match sum_res {
                    Ok(sum_turn) => {
                        accumulate_usage(
                            &sum_turn.usage,
                            &mut last_prompt_tokens,
                            &mut sum_prompt_tokens,
                            &mut sum_completion_tokens,
                            &mut sum_reasoning_tokens,
                            &mut sum_cached_tokens,
                            &mut any_reasoning_exact,
                        );
                        if !sum_turn.thinking.trim().is_empty() {
                            if !thinking_all.is_empty() {
                                thinking_all.push_str("\n\n");
                            }
                            thinking_all.push_str(sum_turn.thinking.trim());
                        }
                        if !sum_turn.content.trim().is_empty() {
                            final_reply = sum_turn.content.trim().to_string();
                        }
                        run_bg.emit(
                            "step",
                            &json!({
                                "id": sum_step_id,
                                "kind": "llm",
                                "label": sum_label,
                                "status": "done",
                                "summary": "已输出最终总结",
                                "durationMs": t_sum.elapsed().as_millis() as u64,
                            }),
                        );
                    }
                    Err(e) => {
                        run_bg.emit(
                            "step",
                            &json!({
                                "id": sum_step_id,
                                "kind": "llm",
                                "label": sum_label,
                                "status": "error",
                                "summary": e.message,
                                "durationMs": t_sum.elapsed().as_millis() as u64,
                            }),
                        );
                    }
                }
            }

            if final_reply.is_empty() {
                final_reply =
                    "已执行完多轮工具诊断，但模型未生成最终总结，请再追问一句以继续。".to_string();
            }
            let thinking_opt = if thinking_all.trim().is_empty() {
                None
            } else {
                Some(thinking_all.trim().to_string())
            };

            if last_prompt_tokens == 0 {
                let est = estimate_messages_tokens(&llm_messages);
                last_prompt_tokens = est;
                if sum_prompt_tokens == 0 {
                    sum_prompt_tokens = est;
                }
            }
            if sum_reasoning_tokens == 0 && thinking_opt.is_some() {
                sum_reasoning_tokens = estimate_tokens(thinking_opt.as_deref().unwrap_or(""));
            }
            if sum_completion_tokens == 0 {
                sum_completion_tokens = estimate_tokens(&final_reply) + sum_reasoning_tokens;
            }
            let next_context_tokens = last_prompt_tokens + estimate_tokens(&final_reply);
            let final_goal_tokens = estimate_goal_section_tokens(active_goal_json.as_deref());
            let breakdown = compute_context_breakdown_with_user_idx(
                &llm_messages,
                final_goal_tokens,
                attachments_tokens,
                total_pruned_saved,
                enriched_user_msg_idx,
            );

            let usage_json = json!({
                "promptTokens": sum_prompt_tokens,
                "completionTokens": sum_completion_tokens,
                "reasoningTokens": sum_reasoning_tokens,
                "reasoningExact": any_reasoning_exact,
                "cachedTokens": sum_cached_tokens,
                "totalTokens": sum_prompt_tokens + sum_completion_tokens,
                "breakdown": breakdown,
            });
            run_bg.emit("usage", &usage_json);

            let breakdown_str = breakdown.to_string();
            let saved = state.db.conn().and_then(|conn| {
                let now = now_iso();
                let tc_json = if tool_log.is_empty() {
                    None
                } else {
                    Some(Value::Array(tool_log.clone()).to_string())
                };
                if regenerate {
                    let _ = conn.execute(
                        "DELETE FROM agent_messages WHERE thread_id = ?1 AND id > ?2",
                        params![thread_id, user_msg_id],
                    );
                }
                conn.execute(
                    "INSERT INTO agent_messages(thread_id, role, content, thinking, tool_calls_json, prompt_tokens, completion_tokens, reasoning_tokens, created_at) \
                     VALUES (?1, 'assistant', ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                    params![
                        thread_id,
                        final_reply,
                        thinking_opt,
                        tc_json,
                        sum_prompt_tokens as i64,
                        sum_completion_tokens as i64,
                        sum_reasoning_tokens as i64,
                        now
                    ],
                )
                .map_err(|e| AppError::internal(e.to_string()))?;
                let aid = conn.last_insert_rowid();
                let _ = conn.execute(
                    "UPDATE agent_threads SET updated_at = ?1, last_prompt_tokens = ?2, \
                     total_prompt_tokens = COALESCE(total_prompt_tokens, 0) + ?3, \
                     total_completion_tokens = COALESCE(total_completion_tokens, 0) + ?4, \
                     total_reasoning_tokens = COALESCE(total_reasoning_tokens, 0) + ?5, \
                     last_context_breakdown_json = ?6 \
                     WHERE id = ?7",
                    params![
                        now,
                        next_context_tokens as i64,
                        sum_prompt_tokens as i64,
                        sum_completion_tokens as i64,
                        sum_reasoning_tokens as i64,
                        breakdown_str,
                        thread_id
                    ],
                );
                record_usage_log(
                    &conn,
                    Some(thread_id),
                    &cfg,
                    sum_prompt_tokens,
                    sum_completion_tokens,
                    sum_reasoning_tokens,
                    sum_cached_tokens,
                );
                let th = thread_json(&conn, thread_id)?
                    .ok_or_else(|| AppError::internal("读取对话失败"))?;
                Ok((aid, now, th))
            });

            match saved {
                Ok((assistant_id, assistant_at, updated_thread)) => {
                    run_bg.emit(
                        "done",
                        &json!({
                            "thread": updated_thread,
                            "usage": usage_json,
                            "assistantMessage": {
                                "id": assistant_id,
                                "threadId": thread_id,
                                "role": "assistant",
                                "content": final_reply,
                                "thinking": thinking_opt,
                                "toolCalls": tool_log,
                                "promptTokens": sum_prompt_tokens,
                                "completionTokens": sum_completion_tokens,
                                "reasoningTokens": sum_reasoning_tokens,
                                "createdAt": assistant_at,
                            },
                        }),
                    );

                    // Auto-name the thread after the first assistant reply if user hasn't manually renamed it.
                    if !title_locked && prior_assistant_count == 0 && !run_bg.is_cancelled() {
                        if let Some(auto_title) =
                            generate_short_title(&client, &cfg, &user_text, &final_reply, locale)
                                .await
                        {
                            if let Ok(conn) = state.db.conn() {
                                let still_unlocked: bool = conn
                                    .query_row(
                                        "SELECT COALESCE(title_locked, 0) FROM agent_threads WHERE id = ?1",
                                        [thread_id],
                                        |r| r.get::<_, i64>(0),
                                    )
                                    .map(|v| v == 0)
                                    .unwrap_or(false);
                                if still_unlocked {
                                    let _ = conn.execute(
                                        "UPDATE agent_threads SET title = ?1 WHERE id = ?2",
                                        params![auto_title, thread_id],
                                    );
                                    if let Ok(Some(titled_thread)) = thread_json(&conn, thread_id) {
                                        run_bg.emit("title", &json!({ "thread": titled_thread }));
                                    }
                                }
                            }
                        }
                    }
                    prior_assistant_count += 1;
                }
                Err(e) => {
                    run_bg.emit("error", &json!({ "message": e.message }));
                    run_guard.reason = "error";
                    return;
                }
            }

            if run_bg.is_cancelled() {
                run_guard.reason = "cancelled";
                return;
            }

            // Seamlessly dequeue and run any queued follow-up message (or late steer arriving at shutdown)!
            let (followup, remaining_followup, synthetic_steers) = {
                let mut found = None;
                let mut finished = false;
                for _ in 0..8 {
                    if let Some((f, remaining)) = run_bg.pop_followup() {
                        found = Some((f, Some(remaining), Vec::new()));
                        break;
                    }
                    if run_bg.try_finish_if_idle() {
                        finished = true;
                        break;
                    }
                    // A follow-up may have arrived between pop_followup and try_finish_if_idle.
                    if let Some((f, remaining)) = run_bg.pop_followup() {
                        found = Some((f, Some(remaining), Vec::new()));
                        break;
                    }
                    // Drain any late steer items into a synthetic follow-up turn so we never replay the prior turn.
                    let late_steers = run_bg.drain_steers();
                    if !late_steers.is_empty() {
                        let combined_message = late_steers
                            .iter()
                            .map(|s| s.message.trim())
                            .filter(|m| !m.is_empty())
                            .collect::<Vec<_>>()
                            .join("\n\n");
                        let combined_attachments: Vec<Value> = late_steers
                            .iter()
                            .flat_map(|s| s.attachments.iter().cloned())
                            .collect();
                        let first = &late_steers[0];
                        let synthetic = QueuedFollowup {
                            id: first.id.clone(),
                            message: combined_message,
                            attachments: combined_attachments,
                            created_at: first.created_at.clone(),
                        };
                        found = Some((synthetic, None, late_steers));
                        break;
                    }
                }
                if finished {
                    run_guard.reason = "completed";
                    break;
                }
                let Some(next) = found else {
                    // Spurious race persisted across bounded retries; finish safely without replaying prior turn.
                    run_bg.mark_finished();
                    run_guard.reason = "completed";
                    break;
                };
                next
            };
            if let Some(remaining) = remaining_followup {
                run_bg.emit(
                    "queue_dequeued",
                    &json!({
                        "id": followup.id,
                        "message": followup.message,
                        "remaining": remaining,
                    }),
                );
                run_bg.emit(
                    "queue_updated",
                    &json!({ "queuedFollowups": run_bg.list_followups() }),
                );
            }

            let (next_stored, next_images, next_item_ids) =
                match process_raw_attachments(&state.data_dir, followup.attachments) {
                    Ok(v) => v,
                    Err(e) => {
                        run_bg.emit("error", &json!({ "message": e.message }));
                        run_guard.reason = "error";
                        return;
                    }
                };
            let next_text = if followup.message.trim().is_empty() {
                "请帮我查看并分析我附带的素材或图片。".to_string()
            } else {
                followup.message
            };

            let reload_res = state.db.conn().and_then(|conn| {
                let (t_locked, ctx_sum, comp_id, goal_j): (i64, Option<String>, i64, Option<String>) =
                    conn.query_row(
                        "SELECT COALESCE(title_locked, 0), context_summary, \
                         COALESCE(compacted_before_id, 0), goal_json \
                         FROM agent_threads WHERE id = ?1",
                        [thread_id],
                        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
                    )
                    .map_err(|e| AppError::internal(e.to_string()))?;

                let mut stmt = conn
                    .prepare(
                        "SELECT role, content, attachments_json FROM agent_messages \
                         WHERE thread_id = ?1 AND id > ?2 ORDER BY id DESC LIMIT 30",
                    )
                    .map_err(|e| AppError::internal(e.to_string()))?;
                let mut h: Vec<(String, String, Option<String>)> = stmt
                    .query_map(params![thread_id, comp_id], |r| {
                        Ok((r.get(0)?, r.get(1)?, r.get(2)?))
                    })
                    .map_err(|e| AppError::internal(e.to_string()))?
                    .filter_map(|r| r.ok())
                    .collect();
                h.reverse();

                let att_json = if next_stored.is_empty() {
                    None
                } else {
                    Some(Value::Array(next_stored.clone()).to_string())
                };
                let now = now_iso();
                conn.execute(
                    "INSERT INTO agent_messages(thread_id, role, content, thinking, tool_calls_json, attachments_json, created_at) \
                     VALUES (?1, 'user', ?2, NULL, NULL, ?3, ?4)",
                    params![thread_id, next_text, att_json, now],
                )
                .map_err(|e| AppError::internal(e.to_string()))?;
                let new_uid = conn.last_insert_rowid();
                let _ = conn.execute(
                    "UPDATE agent_threads SET updated_at = ?1 WHERE id = ?2",
                    params![now, thread_id],
                );
                let th = thread_json(&conn, thread_id)?
                    .ok_or_else(|| AppError::not_found("对话不存在"))?;
                let att_ctx = build_attached_items_context(&conn, &next_item_ids);
                Ok((t_locked != 0, ctx_sum.unwrap_or_default(), goal_j, h, new_uid, now, th, att_ctx))
            });

            match reload_res {
                Ok((tl, cs, gj, h, uid, uat, th, actx)) => {
                    regenerate = false;
                    title_locked = tl;
                    context_summary = cs;
                    active_goal_json = gj;
                    history_msgs = h;
                    user_msg_id = uid;
                    user_msg_at = uat;
                    initial_thread = th;
                    attached_items_context = actx;
                    user_text = next_text;
                    stored_attachments = next_stored;
                    turn_image_data_urls = next_images;
                    if !synthetic_steers.is_empty() {
                        let steer_user_msg = json!({
                            "id": user_msg_id,
                            "threadId": thread_id,
                            "role": "user",
                            "content": user_text,
                            "thinking": Value::Null,
                            "toolCalls": [],
                            "attachments": stored_attachments,
                            "createdAt": user_msg_at,
                        });
                        for steer in &synthetic_steers {
                            run_bg.emit(
                                "steer_applied",
                                &json!({
                                    "id": steer.id,
                                    "message": steer.message,
                                    "userMessage": steer_user_msg,
                                }),
                            );
                        }
                    }
                }
                Err(e) => {
                    run_bg.emit("error", &json!({ "message": e.message }));
                    run_guard.reason = "error";
                    return;
                }
            }
        }
    });

    Ok(stream_from_run(run, 0))
}
