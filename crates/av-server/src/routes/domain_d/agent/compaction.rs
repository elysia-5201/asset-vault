use super::config::{estimate_tokens, load_agent_config, record_usage_log, resolve_agent_locale};
use super::prompt_optimizer::call_llm_simple;
use super::threads::thread_json;
use super::tools::truncate_str;
use crate::error::ApiResult;
use crate::state::AppState;
use av_core::error::AppError;
use av_db::repo::now_iso;
use axum::extract::{Path, State};
use axum::Json;
use rusqlite::{params, OptionalExtension};
use serde_json::{json, Value};

const PRUNE_MARKER: &str = "[...已裁剪较早工具输出：";

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct PruneReport {
    pub pruned_count: usize,
    pub tokens_saved: u64,
}

pub(super) fn prune_old_tool_results(
    llm_messages: &mut [Value],
    keep_recent_tool_rounds: usize,
) -> PruneReport {
    let mut tool_groups: Vec<Vec<usize>> = Vec::new();
    let mut in_tool_group = false;
    for (idx, msg) in llm_messages.iter().enumerate() {
        let role = msg.get("role").and_then(|v| v.as_str()).unwrap_or("");
        if role == "tool" {
            if !in_tool_group {
                tool_groups.push(vec![idx]);
                in_tool_group = true;
            } else if let Some(last) = tool_groups.last_mut() {
                last.push(idx);
            }
        } else {
            in_tool_group = false;
        }
    }

    if tool_groups.len() <= keep_recent_tool_rounds {
        return PruneReport::default();
    }

    let cutoff = tool_groups.len() - keep_recent_tool_rounds;
    let mut report = PruneReport::default();
    for group in &tool_groups[..cutoff] {
        for &idx in group {
            let Some(content) = llm_messages[idx].get("content").and_then(|v| v.as_str()) else {
                continue;
            };
            if content.contains(PRUNE_MARKER) {
                continue;
            }
            let char_len = content.chars().count();
            if char_len <= 300 {
                continue;
            }
            let before_tokens = estimate_tokens(content);
            let preview = truncate_str(content, 260);
            let replacement = format!(
                "{preview}\n\n{PRUNE_MARKER}原长 {char_len} 字符 / 约 {before_tokens} tokens，如需完整内容可重新调用对应只读工具]"
            );
            let after_tokens = estimate_tokens(&replacement);
            llm_messages[idx]["content"] = Value::String(replacement);
            report.pruned_count += 1;
            report.tokens_saved += before_tokens.saturating_sub(after_tokens);
        }
        // Also prune any tool-injected multi-image user message immediately following an old tool group
        // so large base64 images don't accumulate across rounds and trigger 413 Payload Too Large.
        if let Some(&last_idx) = group.last() {
            let next_idx = last_idx + 1;
            if next_idx < llm_messages.len()
                && llm_messages[next_idx].get("role").and_then(|v| v.as_str()) == Some("user")
            {
                if let Some(parts) = llm_messages[next_idx].get("content").and_then(|v| v.as_array()) {
                    let img_count = parts
                        .iter()
                        .filter(|p| p.get("type").and_then(|v| v.as_str()) == Some("image_url"))
                        .count();
                    let text_header = parts
                        .iter()
                        .find_map(|p| p.get("text").and_then(|v| v.as_str()))
                        .unwrap_or("");
                    let is_tool_injected = text_header.starts_with("以下是刚才从素材压缩包提取的")
                        || text_header.starts_with("以下是刚才从 Unity 编辑器实时拍摄的")
                        || text_header.starts_with("以下是刚才工具返回的图片");
                    if img_count > 0 && is_tool_injected {
                        let saved = (img_count as u64) * 1024;
                        let replacement = format!(
                            "{}\n\n{PRUNE_MARKER}已裁剪 {img_count} 张较早工具图片 / 约 {saved} tokens，如需再次查看可重新调用对应只读工具]",
                            truncate_str(text_header, 220)
                        );
                        llm_messages[next_idx]["content"] = Value::String(replacement);
                        report.pruned_count += 1;
                        report.tokens_saved += saved;
                    }
                }
            }
        }
    }
    report
}

pub(super) struct CompactionOutcome {
    pub thread: Value,
    pub compacted_count: usize,
    pub summary: String,
    pub estimated_tokens_after: u64,
}

const MAX_COMPACT_TRANSCRIPT_CHARS: usize = 24_000;

pub(super) async fn perform_thread_compaction(
    state: &AppState,
    thread_id: i64,
    compact_all: bool,
    req_locale: Option<&str>,
    keep_from_id: Option<i64>,
) -> Result<CompactionOutcome, AppError> {
    let _lock = state
        .agent_runtime
        .try_lock_compaction(thread_id)
        .ok_or_else(|| AppError::conflict("该对话正在执行上下文压缩，请稍候"))?;

    let req_locale_owned = req_locale.map(str::to_string);
    let (cfg, locale, prev_summary, prev_compacted_id, uncompacted) = state
        .db_blocking(move |conn| {
            let cfg = load_agent_config(conn);
            let locale = resolve_agent_locale(conn, req_locale_owned.as_deref());
            if !cfg.is_ready() {
                return Err(AppError::invalid("尚未配置 AI 模型 API，无法执行上下文压缩"));
            }
            let row: Option<(Option<String>, i64)> = conn
                .query_row(
                    "SELECT context_summary, COALESCE(compacted_before_id, 0) FROM agent_threads WHERE id = ?1",
                    [thread_id],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()
                .map_err(|e| AppError::internal(e.to_string()))?;
            let Some((prev_sum, prev_cid)) = row else {
                return Err(AppError::not_found("对话不存在"));
            };
            let mut stmt = conn
                .prepare(
                    "SELECT id, role, content FROM agent_messages WHERE thread_id = ?1 AND id > ?2 ORDER BY id ASC",
                )
                .map_err(|e| AppError::internal(e.to_string()))?;
            let rows: Vec<(i64, String, String)> = stmt
                .query_map(params![thread_id, prev_cid], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?))
                })
                .map_err(|e| AppError::internal(e.to_string()))?
                .filter_map(|r| r.ok())
                .collect();
            Ok((cfg, locale, prev_sum.unwrap_or_default(), prev_cid, rows))
        })
        .await?;

    if uncompacted.len() < 2 {
        return Err(AppError::invalid(
            "当前未压缩的消息少于 2 条，暂无需压缩",
        ));
    }

    let mut split_idx = if !compact_all && uncompacted.len() >= 4 {
        uncompacted.len() - 2
    } else {
        uncompacted.len()
    };
    if let Some(kid) = keep_from_id {
        let keep_idx = uncompacted
            .iter()
            .position(|(id, _, _)| *id >= kid)
            .unwrap_or(uncompacted.len());
        split_idx = split_idx.min(keep_idx);
    }
    if split_idx == 0 {
        return Err(AppError::invalid(
            "当前没有可安全压缩的历史消息（已保留本轮活跃消息）",
        ));
    }
    let to_compact = &uncompacted[..split_idx];
    let kept = &uncompacted[split_idx..];
    let new_compacted_before_id = to_compact
        .last()
        .map(|(id, _, _)| *id)
        .unwrap_or(prev_compacted_id);

    let mut transcript = String::new();
    let (prev_hdr, turn_hdr, user_lbl, asst_lbl, compact_sys) = match locale {
        "en-US" => (
            "[Previously compacted context summary]\n",
            "[Conversation turns to merge and compact]\n",
            "User",
            "Assistant",
            "You are the context compaction engine for the VRChat/Unity modding AI assistant. Distill the conversation history into a concise, structured English working-memory summary (under 700 words) preserving:\n1. Current Unity project, scene, Avatar base, and key configuration state\n2. Identified issues (pink materials, PhysBone limits, Missing Script, Shader/MA components, etc.) with exact object/asset paths\n3. Changes already executed and decisions made by the user\n4. Referenced AssetVault item IDs/names and remaining TODOs\nOutput only the summary body with no preamble.",
        ),
        "ja-JP" => (
            "【これまでの圧縮済みコンテキスト要約】\n",
            "【今回統合・圧縮する会話ログ】\n",
            "ユーザー",
            "AIアシスタント",
            "あなたは VRChat/Unity 改変 AI アシスタントのコンテキスト圧縮エンジンです。会話履歴を簡潔で構造化された日本語の作業メモリ要約（900文字以内）に整理し、以下を必ず残してください：\n1. 現在の Unity プロジェクト／シーン／Avatar 素体と主要設定状態\n2. 発見された問題（ピンクマテリアル、PhysBone 超過、Missing Script、Shader/MA コンポーネント等）と具体的なオブジェクト／パス名\n3. 実行済みの変更とユーザーの決定事項\n4. 参照された AssetVault アイテム ID・名称と残りの TODO\n挨拶なしで要約本文のみを出力してください。",
        ),
        _ => (
            "【此前已压缩的上下文摘要】\n",
            "【本次需要合并压缩的对话记录】\n",
            "用户",
            "AI助手",
            "你是 VRChat/Unity 改模 AI 助手的上下文压缩引擎。请将历史对话提炼成精炼、结构化的简体中文工作记忆摘要（不超过 900 字），必须保留：\n1. 当前 Unity 工程/场景/Avatar 素体与核心配置状态\n2. 已发现的问题（如粉红材质、PhysBone 超限、Missing Script、Shader/MA 组件等）及具体物体/路径名\n3. 已经执行过的修改或用户做出的决定\n4. 引用过的 AssetVault 素材 ID/名称与待办事项\n直接输出摘要正文，不要寒暄。",
        ),
    };
    if !prev_summary.trim().is_empty() {
        transcript.push_str(prev_hdr);
        transcript.push_str(prev_summary.trim());
        transcript.push_str("\n\n");
    }
    transcript.push_str(turn_hdr);

    let remaining_budget = MAX_COMPACT_TRANSCRIPT_CHARS
        .saturating_sub(transcript.chars().count())
        .saturating_sub(120);
    let mut selected_entries: Vec<String> = Vec::new();
    let mut used_chars = 0usize;
    let mut omitted_count = 0usize;
    for (_, role, content) in to_compact.iter().rev() {
        let who = if role == "user" { user_lbl } else { asst_lbl };
        let entry = format!("{who}: {}\n\n", truncate_str(content, 1600));
        let entry_chars = entry.chars().count();
        if used_chars + entry_chars > remaining_budget && !selected_entries.is_empty() {
            omitted_count += 1;
            continue;
        }
        used_chars += entry_chars;
        selected_entries.push(entry);
    }
    selected_entries.reverse();
    if omitted_count > 0 {
        transcript.push_str(&match locale {
            "en-US" => format!("[Note: {omitted_count} older message(s) omitted due to compaction budget]\n\n"),
            "ja-JP" => format!("【注：{omitted_count} 件の古いメッセージは予算上限のため省略】\n\n"),
            _ => format!("【注：因压缩长度上限，已省略更早的 {omitted_count} 条消息】\n\n"),
        });
    }
    for entry in selected_entries {
        transcript.push_str(&entry);
    }

    let msgs = vec![
        json!({
            "role": "system",
            "content": compact_sys
        }),
        json!({
            "role": "user",
            "content": transcript,
        }),
    ];

    let client = state.booth.client();
    let (summary, usage) = call_llm_simple(&client, &cfg, &msgs, 1200, 60).await?;
    if summary.trim().is_empty() {
        return Err(AppError::upstream("上下文压缩返回了空摘要"));
    }

    let mut est_after = estimate_tokens(&summary) + 600;
    for (_, _, c) in kept {
        est_after += estimate_tokens(c);
    }

    let summary_for_db = summary.clone();
    let cfg_for_db = cfg.clone();
    let usage_for_db = usage.clone();
    let updated_thread = state
        .db_blocking(move |conn| {
            let now = now_iso();
            conn.execute(
                "UPDATE agent_threads SET context_summary = ?1, compacted_before_id = ?2, \
                 last_prompt_tokens = ?3, total_prompt_tokens = COALESCE(total_prompt_tokens,0) + ?4, \
                 total_completion_tokens = COALESCE(total_completion_tokens,0) + ?5, \
                 updated_at = ?6 WHERE id = ?7",
                params![
                    summary_for_db,
                    new_compacted_before_id,
                    est_after as i64,
                    usage_for_db.prompt_tokens as i64,
                    usage_for_db.completion_tokens as i64,
                    now,
                    thread_id,
                ],
            )
            .map_err(|e| AppError::internal(e.to_string()))?;
            record_usage_log(
                conn,
                Some(thread_id),
                &cfg_for_db,
                usage_for_db.prompt_tokens,
                usage_for_db.completion_tokens,
                usage_for_db.reasoning_tokens,
                usage_for_db.cached_tokens,
            );
            thread_json(conn, thread_id)?.ok_or_else(|| AppError::not_found("对话不存在"))
        })
        .await?;

    Ok(CompactionOutcome {
        thread: updated_thread,
        compacted_count: to_compact.len(),
        summary,
        estimated_tokens_after: est_after,
    })
}

pub(super) async fn compact_thread_handler(
    State(state): State<AppState>,
    Path(thread_id): Path<i64>,
    body: Option<Json<Value>>,
) -> ApiResult<Json<Value>> {
    let compact_all = body
        .as_ref()
        .and_then(|b| b.get("compactAll"))
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let req_locale = body
        .as_ref()
        .and_then(|b| b.get("locale"))
        .and_then(|v| v.as_str());

    let outcome =
        perform_thread_compaction(&state, thread_id, compact_all, req_locale, None).await?;

    Ok(Json(json!({
        "ok": true,
        "thread": outcome.thread,
        "compactedCount": outcome.compacted_count,
        "summary": outcome.summary,
        "estimatedTokensAfter": outcome.estimated_tokens_after,
    })))
}
