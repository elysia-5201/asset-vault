use super::config::{
    load_agent_config, locale_prompt_rule, resolve_agent_locale, UnityWritePolicy,
};
use super::llm_client::call_llm_chat_stream;
use super::super::agent_modding_tools::{self, SystemPromptContext};
use super::super::agent_skills;
use super::threads::{save_data_url_image, thread_json};
use super::tools::{agent_tool_definitions, execute_agent_tool, tool_display_label, truncate_str};
use crate::error::{ApiError, ApiResult};
use crate::state::AppState;
use av_core::error::AppError;
use av_db::repo::now_iso;
use axum::extract::{Path, State};
use axum::Json;
use rusqlite::{params, OptionalExtension};
use serde_json::{json, Value};
use std::time::Instant;

pub(super) async fn chat_in_thread(
    State(state): State<AppState>,
    Path(thread_id): Path<i64>,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    let user_text = body
        .get("message")
        .and_then(|v| v.as_str())
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| AppError::invalid("message 必填"))?;

    let ctx = body.get("context");
    let req_locale = body.get("locale").and_then(|v| v.as_str());
    let ctx_item_id = ctx.and_then(|c| c.get("selectedItemId")).and_then(|v| v.as_i64());
    let ctx_avatar = ctx.and_then(|c| c.get("avatarName")).and_then(|v| v.as_str()).map(|s| s.to_string());
    let ctx_project_path = ctx
        .and_then(|c| c.get("projectPath"))
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    let (cfg, locale, thread_proj_name, history_msgs, user_msg_id, user_msg_at, selected_item_hint) = {
        let conn = state.db.conn()?;
        let cfg = load_agent_config(&conn);
        let locale = resolve_agent_locale(&conn, req_locale);
        if !cfg.is_ready() {
            return Err(ApiError(AppError::invalid(
                "尚未配置 AI 模型接口：请点击右上角「⚙ 配置模型」填写 OpenAI 兼容 API 地址（如 DeepSeek / 硅基流动 / 本地 Ollama）与模型名称。",
            )));
        }
        let thread_row: Option<(String, String)> = conn
            .query_row(
                "SELECT project_name, title FROM agent_threads WHERE id = ?1",
                [thread_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        let Some((proj_name, cur_title)) = thread_row else {
            return Err(ApiError(AppError::not_found("对话不存在")));
        };

        let mut stmt = conn.prepare(
            "SELECT role, content FROM agent_messages WHERE thread_id = ?1 ORDER BY id DESC LIMIT 20",
        )?;
        let mut hist: Vec<(String, String)> = stmt
            .query_map([thread_id], |r| Ok((r.get(0)?, r.get(1)?)))?
            .filter_map(|r| r.ok())
            .collect();
        hist.reverse();

        let now = now_iso();
        conn.execute(
            "INSERT INTO agent_messages(thread_id, role, content, tool_calls_json, created_at) VALUES (?1, 'user', ?2, NULL, ?3)",
            params![thread_id, user_text, now],
        )?;
        let uid = conn.last_insert_rowid();

        if cur_title == "新对话" || cur_title.trim().is_empty() {
            let auto_title = truncate_str(user_text.lines().next().unwrap_or(user_text).trim(), 26);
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

        (cfg, locale, proj_name, hist, uid, now, item_hint)
    };

    let auto_skill_ids = agent_skills::match_triggered_skills(
        &state.data_dir,
        user_text,
        &[],
        cfg.allow_unity_write,
        2,
    );
    let system_prompt = agent_modding_tools::build_agent_system_prompt(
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
            pinned_skill_ids: &[],
            auto_skill_ids: &auto_skill_ids,
            context_summary: "",
            goal_json: None,
        },
    );

    let mut llm_messages: Vec<Value> = Vec::with_capacity(history_msgs.len() + 2);
    llm_messages.push(json!({ "role": "system", "content": system_prompt }));
    for (r, c) in history_msgs {
        if r == "user" || r == "assistant" {
            llm_messages.push(json!({ "role": r, "content": truncate_str(&c, 2500) }));
        }
    }
    llm_messages.push(json!({ "role": "user", "content": user_text }));

    let client = state.booth.client();
    let tools = agent_tool_definitions(cfg.allow_unity_write);
    let mut tool_log: Vec<Value> = Vec::new();
    let mut thinking_all = String::new();
    let mut final_reply = String::new();
    let mut use_tools = true;
    let mut snapshot_taken_this_turn = false;

    for _round in 0..10 {
        let mut round_thinking = String::new();
        let mut round_content = String::new();
        let turn = match call_llm_chat_stream(
            &client,
            &cfg,
            &llm_messages,
            if use_tools { Some(&tools) } else { None },
            false,
            |t| round_thinking.push_str(t),
            |c| round_content.push_str(c),
        )
        .await
        {
            Ok(v) => v,
            Err(e)
                if use_tools
                    && e.status == 400
                    && (e.message.to_ascii_lowercase().contains("tool")
                        || e.message.to_ascii_lowercase().contains("function")) =>
            {
                use_tools = false;
                round_thinking.clear();
                round_content.clear();
                call_llm_chat_stream(
                    &client,
                    &cfg,
                    &llm_messages,
                    None,
                    false,
                    |t| round_thinking.push_str(t),
                    |c| round_content.push_str(c),
                )
                .await?
            }
            Err(e) => return Err(ApiError(e)),
        };

        if !turn.thinking.trim().is_empty() {
            if !thinking_all.is_empty() {
                thinking_all.push_str("\n\n");
            }
            thinking_all.push_str(turn.thinking.trim());
        }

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
            for tc in turn.tool_calls {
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
                let t0 = Instant::now();
                let is_write = agent_modding_tools::is_unity_write_tool(&fn_name);
                if is_write && !cfg.allow_unity_write {
                    let msg = "Unity write tools are disabled (allowUnityWrite is false).";
                    let err_json = json!({
                        "error": "WRITE_POLICY_DENIED",
                        "policy": cfg.write_policy.as_str(),
                        "message": msg,
                    });
                    let preview = truncate_str(&err_json.to_string(), 600);
                    tool_log.push(json!({
                        "name": fn_name,
                        "label": label,
                        "args": parsed_args,
                        "ok": false,
                        "status": "error",
                        "summary": msg,
                        "durationMs": t0.elapsed().as_millis() as u64,
                        "preview": preview,
                    }));
                    llm_messages.push(json!({
                        "role": "tool",
                        "tool_call_id": tc_id,
                        "content": truncate_str(&err_json.to_string(), 6000),
                    }));
                    continue;
                }
                if is_write && cfg.write_policy != UnityWritePolicy::Auto {
                    let msg = match cfg.write_policy {
                        UnityWritePolicy::Approve => {
                            "Unity write policy is set to 'approve', which requires the interactive streaming UI for user approval. Use the interactive streaming UI or switch write policy to 'auto'."
                        }
                        UnityWritePolicy::ReadOnly => {
                            "Unity write tools are disabled in 'readonly' policy mode. Switch write policy to 'auto' to execute write tools."
                        }
                        UnityWritePolicy::Auto => unreachable!(),
                    };
                    let err_json = json!({
                        "error": "WRITE_POLICY_DENIED",
                        "policy": cfg.write_policy.as_str(),
                        "message": msg,
                    });
                    let preview = truncate_str(&err_json.to_string(), 600);
                    tool_log.push(json!({
                        "name": fn_name,
                        "label": label,
                        "args": parsed_args,
                        "ok": false,
                        "status": "error",
                        "summary": msg,
                        "durationMs": t0.elapsed().as_millis() as u64,
                        "preview": preview,
                    }));
                    llm_messages.push(json!({
                        "role": "tool",
                        "tool_call_id": tc_id,
                        "content": truncate_str(&err_json.to_string(), 6000),
                    }));
                    continue;
                }

                if is_write && cfg.allow_unity_write && cfg.auto_snapshot && !snapshot_taken_this_turn {
                    let snap_label = auto_snapshot_label(locale);
                    let Some(spp) = ctx_project_path
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    else {
                        let err_msg = auto_snapshot_missing_project_msg(locale);
                        let snap_summary = auto_snapshot_fail_summary(locale, err_msg);
                        let blocked_summary = auto_snapshot_blocked_summary(locale, err_msg);
                        tool_log.push(json!({
                            "kind": "tool",
                            "name": "auto_time_machine_snapshot",
                            "label": snap_label,
                            "ok": false,
                            "status": "error",
                            "summary": snap_summary,
                            "durationMs": 0u64,
                            "preview": truncate_str(err_msg, 400),
                        }));
                        let err_json = json!({
                            "error": "AUTO_SNAPSHOT_FAILED",
                            "message": format!("Auto-snapshot failed before Unity write: {err_msg}"),
                        });
                        tool_log.push(json!({
                            "name": fn_name,
                            "label": label,
                            "args": parsed_args,
                            "ok": false,
                            "status": "error",
                            "summary": blocked_summary,
                            "durationMs": t0.elapsed().as_millis() as u64,
                            "preview": truncate_str(&err_json.to_string(), 600),
                        }));
                        llm_messages.push(json!({
                            "role": "tool",
                            "tool_call_id": tc_id,
                            "content": truncate_str(&err_json.to_string(), 6000),
                        }));
                        continue;
                    };
                    let snap_name = auto_snapshot_default_name(locale);
                    let snap_note = format!("Auto snapshot before AI tool `{fn_name}`");
                    let t_snap = Instant::now();
                    let scene_dirty = probe_unity_scene_dirty(&state, spp).await;
                    match crate::routes::domain_b::timeline::create_ai_prewrite_snapshot(
                        &state,
                        spp,
                        &snap_name,
                        &snap_note,
                    )
                    .await
                    {
                        Ok(val) => {
                            snapshot_taken_this_turn = true;
                            let (snap_summary, meta) =
                                build_auto_snapshot_success_fields(locale, &val, &snap_name, scene_dirty);
                            tool_log.push(json!({
                                "kind": "tool",
                                "name": "auto_time_machine_snapshot",
                                "label": snap_label,
                                "args": Value::Object(meta),
                                "ok": true,
                                "status": "done",
                                "summary": snap_summary,
                                "durationMs": t_snap.elapsed().as_millis() as u64,
                                "preview": truncate_str(&val.to_string(), 400),
                            }));
                        }
                        Err(err_msg) => {
                            let snap_ms = t_snap.elapsed().as_millis() as u64;
                            let snap_summary = auto_snapshot_fail_summary(locale, &err_msg);
                            let blocked_summary = auto_snapshot_blocked_summary(locale, &err_msg);
                            tool_log.push(json!({
                                "kind": "tool",
                                "name": "auto_time_machine_snapshot",
                                "label": snap_label,
                                "ok": false,
                                "status": "error",
                                "summary": snap_summary,
                                "durationMs": snap_ms,
                                "preview": truncate_str(&err_msg, 400),
                            }));
                            let err_json = json!({
                                "error": "AUTO_SNAPSHOT_FAILED",
                                "message": format!("Auto-snapshot failed before Unity write: {err_msg}"),
                            });
                            tool_log.push(json!({
                                "name": fn_name,
                                "label": label,
                                "args": parsed_args,
                                "ok": false,
                                "status": "error",
                                "summary": blocked_summary,
                                "durationMs": t0.elapsed().as_millis() as u64,
                                "preview": truncate_str(&err_json.to_string(), 600),
                            }));
                            llm_messages.push(json!({
                                "role": "tool",
                                "tool_call_id": tc_id,
                                "content": truncate_str(&err_json.to_string(), 6000),
                            }));
                            continue;
                        }
                    }
                }

                let outcome = execute_agent_tool(
                    &state,
                    &cfg,
                    &fn_name,
                    &parsed_args,
                    ctx_project_path.as_deref(),
                    locale,
                )
                .await;
                let duration_ms = t0.elapsed().as_millis() as u64;
                let preview = truncate_str(&outcome.result_json.to_string(), 600);

                let mut step_entry = json!({
                    "name": fn_name,
                    "label": label,
                    "args": parsed_args,
                    "ok": outcome.ok,
                    "status": if outcome.ok { "done" } else { "error" },
                    "summary": outcome.summary,
                    "durationMs": duration_ms,
                    "preview": preview,
                });
                if let Some(ref surl) = outcome.screenshot_url {
                    step_entry["screenshotUrl"] = json!(surl);
                }
                if let Some(ug) = outcome.result_json.get("undoGroup").and_then(|v| v.as_i64()) {
                    step_entry["undoGroup"] = json!(ug);
                }
                if let Some(ugn) = outcome.result_json.get("undoGroupName").and_then(|v| v.as_str()) {
                    step_entry["undoGroupName"] = json!(ugn);
                }
                tool_log.push(step_entry);

                let tool_content = truncate_str(&outcome.result_json.to_string(), 6000);
                llm_messages.push(json!({
                    "role": "tool",
                    "tool_call_id": tc_id,
                    "content": tool_content,
                }));
            }
            continue;
        }

        final_reply = if turn.content.trim().is_empty() {
            "（AI 返回了空内容）".to_string()
        } else {
            turn.content.trim().to_string()
        };
        break;
    }

    if final_reply.is_empty() {
        llm_messages.push(json!({
            "role": "user",
            "content": "工具调用轮次已达上限。请不要再调用工具，直接基于上面已获得的诊断结果，给出清晰的简体中文总结与排查建议。"
        }));
        if let Ok(summary_turn) = call_llm_chat_stream(
            &client,
            &cfg,
            &llm_messages,
            None,
            false,
            |_| {},
            |_| {},
        )
        .await
        {
            if !summary_turn.thinking.trim().is_empty() {
                if !thinking_all.is_empty() {
                    thinking_all.push_str("\n\n");
                }
                thinking_all.push_str(summary_turn.thinking.trim());
            }
            if !summary_turn.content.trim().is_empty() {
                final_reply = summary_turn.content.trim().to_string();
            }
        }
    }
    if final_reply.is_empty() {
        final_reply = "已执行完多轮工具诊断，但模型未生成最终总结，请再追问一句以继续。".to_string();
    }

    let thinking_opt = if thinking_all.trim().is_empty() {
        None
    } else {
        Some(thinking_all.trim().to_string())
    };

    let (assistant_id, assistant_at, updated_thread) = {
        let conn = state.db.conn()?;
        let now = now_iso();
        let tc_json = if tool_log.is_empty() {
            None
        } else {
            Some(Value::Array(tool_log.clone()).to_string())
        };
        conn.execute(
            "INSERT INTO agent_messages(thread_id, role, content, thinking, tool_calls_json, created_at) VALUES (?1, 'assistant', ?2, ?3, ?4, ?5)",
            params![thread_id, final_reply, thinking_opt, tc_json, now],
        )?;
        let aid = conn.last_insert_rowid();
        let _ = conn.execute(
            "UPDATE agent_threads SET updated_at = ?1 WHERE id = ?2",
            params![now, thread_id],
        );
        let th = thread_json(&conn, thread_id)?
            .ok_or_else(|| AppError::internal("读取对话失败"))?;
        (aid, now, th)
    };

    Ok(Json(json!({
        "ok": true,
        "thread": updated_thread,
        "userMessage": {
            "id": user_msg_id,
            "threadId": thread_id,
            "role": "user",
            "content": user_text,
            "thinking": Value::Null,
            "toolCalls": [],
            "createdAt": user_msg_at,
        },
        "assistantMessage": {
            "id": assistant_id,
            "threadId": thread_id,
            "role": "assistant",
            "content": final_reply,
            "thinking": thinking_opt,
            "toolCalls": tool_log,
            "createdAt": assistant_at,
        },
    })))
}

pub(super) fn process_raw_attachments(
    data_dir: &std::path::Path,
    raw_attachments: Vec<Value>,
) -> Result<(Vec<Value>, Vec<String>, Vec<i64>), AppError> {
    let mut stored_attachments: Vec<Value> = Vec::new();
    let mut turn_image_data_urls: Vec<String> = Vec::new();
    let mut attached_item_ids: Vec<i64> = Vec::new();
    for att in raw_attachments.into_iter().take(8) {
        let kind = att.get("kind").and_then(|v| v.as_str()).unwrap_or("");
        if kind == "image" {
            let data_url = att
                .get("dataUrl")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim();
            if data_url.is_empty() {
                continue;
            }
            let name = att
                .get("name")
                .and_then(|v| v.as_str())
                .unwrap_or("image.png")
                .trim()
                .to_string();
            let (filename, mime) = save_data_url_image(data_dir, data_url)?;
            stored_attachments.push(json!({
                "kind": "image",
                "name": name,
                "mime": mime,
                "filename": filename,
                "url": format!("/api/agent/attachments/{filename}"),
            }));
            turn_image_data_urls.push(data_url.to_string());
        } else if kind == "item" {
            if let Some(iid) = att.get("itemId").and_then(|v| v.as_i64()) {
                if iid > 0 && !attached_item_ids.contains(&iid) {
                    attached_item_ids.push(iid);
                    stored_attachments.push(json!({
                        "kind": "item",
                        "itemId": iid,
                        "title": att.get("title").and_then(|v| v.as_str()).unwrap_or(""),
                        "titleZh": att.get("titleZh").and_then(|v| v.as_str()),
                        "coverUrl": att.get("coverUrl").and_then(|v| v.as_str()),
                    }));
                }
            }
        }
    }
    Ok((stored_attachments, turn_image_data_urls, attached_item_ids))
}


pub(super) fn auto_snapshot_label(locale: &str) -> &'static str {
    match locale {
        "en-US" => "Auto-create Time Machine safety snapshot",
        "ja-JP" => "タイムマシン安全スナップショットを自動作成",
        _ => "自动创建时间机器安全快照（防改炸）",
    }
}

pub(super) fn auto_snapshot_default_name(locale: &str) -> String {
    let ts_short = chrono::Local::now().format("%m-%d %H:%M").to_string();
    match locale {
        "en-US" => format!("Before AI edit · {ts_short}"),
        "ja-JP" => format!("AI 編集前 · {ts_short}"),
        _ => format!("AI 修改前 · {ts_short}"),
    }
}

pub(super) fn auto_snapshot_missing_project_msg(locale: &str) -> &'static str {
    match locale {
        "en-US" => "Unity projectPath is required before writing in auto-snapshot mode",
        "ja-JP" => "自動スナップショットモードで書き込むには Unity プロジェクトパスが必要です",
        _ => "自动快照模式下执行写入前必须先指定 Unity 工程路径",
    }
}

pub(super) fn auto_snapshot_fail_summary(locale: &str, err_msg: &str) -> String {
    match locale {
        "en-US" => format!("Auto-snapshot failed; blocked Unity write: {err_msg}"),
        "ja-JP" => format!("自動スナップショットに失敗したため書き込みをブロック: {err_msg}"),
        _ => format!("自动快照失败，已拦截 Unity 写入：{err_msg}"),
    }
}

pub(super) fn auto_snapshot_blocked_summary(locale: &str, err_msg: &str) -> String {
    match locale {
        "en-US" => format!("Blocked Unity write because pre-write auto-snapshot failed: {err_msg}"),
        "ja-JP" => format!(
            "書き込み前の自動スナップショットに失敗したため Unity 書き込みをブロックしました: {err_msg}"
        ),
        _ => format!("已拦截 Unity 写入：写前自动快照失败（{err_msg}）"),
    }
}

pub(super) async fn probe_unity_scene_dirty(state: &AppState, project_path: &str) -> bool {
    let plan = crate::routes::domain_d::common::unity_endpoint_plan(&state.db);
    let mut client = crate::routes::domain_d::common::UnityMcpClient::new(plan.urls, 3_000);
    let guard = crate::routes::domain_d::common::unity_project_guard(project_path);
    let code = format!(
        "{guard}\nvar sc = UnityEngine.SceneManagement.SceneManager.GetActiveScene(); return (sc.IsValid() && sc.isDirty) ? \"DIRTY\" : \"CLEAN\";"
    );
    let fut = async {
        client.connect().await.ok()?;
        client.csharp(&code).await.ok()
    };
    match tokio::time::timeout(std::time::Duration::from_secs(3), fut).await {
        Ok(Some(out)) => out.trim() == "DIRTY",
        _ => false,
    }
}

pub(super) fn build_auto_snapshot_success_fields(
    locale: &str,
    val: &Value,
    fallback_name: &str,
    scene_dirty: bool,
) -> (String, serde_json::Map<String, Value>) {
    let files = val.get("files").and_then(|v| v.as_u64());
    let actual_name = val
        .get("name")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(fallback_name);
    let mut summary = match (locale, files) {
        ("en-US", Some(n)) => format!("Saved snapshot \"{actual_name}\" ({n} files)"),
        ("en-US", None) => format!("Saved snapshot \"{actual_name}\""),
        ("ja-JP", Some(n)) => format!("スナップショット「{actual_name}」を保存（{n} ファイル）"),
        ("ja-JP", None) => format!("スナップショット「{actual_name}」を保存"),
        (_, Some(n)) => format!("已拍时间机器快照「{actual_name}」（{n} 个文件）"),
        (_, None) => format!("已拍时间机器快照「{actual_name}」"),
    };
    if scene_dirty {
        let warn = match locale {
            "en-US" => " — Warning: active Unity scene has unsaved changes not captured on disk",
            "ja-JP" => " — 注意：現在の Unity シーンに未保存の変更があります",
            _ => "（提示：Unity 当前场景有未保存改动，快照仅包含已落盘文件）",
        };
        summary.push_str(warn);
    }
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
    if scene_dirty {
        meta.insert("sceneDirty".to_string(), json!(true));
    }
    (summary, meta)
}
