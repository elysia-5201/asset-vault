use super::config::{load_agent_config, normalize_project_key};
use super::super::agent_skills;
use super::super::common::base_name;
use crate::error::{ApiError, ApiResult};
use crate::state::AppState;
use av_core::error::AppError;
use av_db::repo::now_iso;
use axum::body::Body;
use axum::extract::{Path, Query, State};
use axum::http::{header, StatusCode};
use axum::response::Response;
use axum::Json;
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::Path as StdPath;

fn base64_decode(input: &str) -> Result<Vec<u8>, AppError> {
    let mut out = Vec::with_capacity(input.len() * 3 / 4);
    let mut buf: u32 = 0;
    let mut bits: u8 = 0;
    for b in input.bytes() {
        if b.is_ascii_whitespace() {
            continue;
        }
        if b == b'=' {
            break;
        }
        let val = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return Err(AppError::invalid("无效的图片 base64 编码")),
        };
        buf = (buf << 6) | (val as u32);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push(((buf >> bits) & 0xFF) as u8);
        }
    }
    Ok(out)
}

pub(super) const MAX_ATTACHMENTS_PER_MESSAGE: usize = 8;

pub(super) fn validate_data_url_image(data_url: &str) -> Result<(&'static str, String, Vec<u8>), AppError> {
    let trimmed = data_url.trim();
    let Some(rest) = trimmed.strip_prefix("data:") else {
        return Err(AppError::invalid("仅支持 data:image/... base64 图片格式"));
    };
    let Some((meta, b64)) = rest.split_once(',') else {
        return Err(AppError::invalid("图片 data URL 格式无效"));
    };
    let mime = meta
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    let ext = match mime.as_str() {
        "image/png" => "png",
        "image/jpeg" | "image/jpg" => "jpg",
        "image/webp" => "webp",
        "image/gif" => "gif",
        _ => return Err(AppError::invalid("仅支持 PNG / JPEG / WebP / GIF 图片附件")),
    };
    // Reject oversized base64 payloads before allocating decoded bytes.
    if b64.len() > (8 * 1024 * 1024 * 4) / 3 + 1024 {
        return Err(AppError::invalid("单张图片大小不能超过 8 MB"));
    }
    let bytes = base64_decode(b64)?;
    if bytes.is_empty() {
        return Err(AppError::invalid("图片内容为空"));
    }
    if bytes.len() > 8 * 1024 * 1024 {
        return Err(AppError::invalid("单张图片大小不能超过 8 MB"));
    }
    Ok((ext, mime, bytes))
}

pub(super) fn validate_raw_attachments(attachments: &[Value]) -> Result<(), AppError> {
    if attachments.len() > MAX_ATTACHMENTS_PER_MESSAGE {
        return Err(AppError::invalid(format!(
            "单次最多支持 {MAX_ATTACHMENTS_PER_MESSAGE} 个附件"
        )));
    }
    for att in attachments {
        let kind = att.get("kind").and_then(|v| v.as_str()).unwrap_or("");
        if kind == "image" {
            let data_url = att
                .get("dataUrl")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim();
            if data_url.is_empty() {
                return Err(AppError::invalid("图片附件缺少有效的 dataUrl"));
            }
            let _ = validate_data_url_image(data_url)?;
        } else if kind == "item" {
            let valid_id = att
                .get("itemId")
                .and_then(|v| v.as_i64())
                .is_some_and(|iid| iid > 0);
            if !valid_id {
                return Err(AppError::invalid("资产附件缺少有效的 itemId"));
            }
        }
    }
    Ok(())
}

pub(super) fn save_data_url_image(
    data_dir: &StdPath,
    data_url: &str,
) -> Result<(String, String), AppError> {
    let (ext, mime, bytes) = validate_data_url_image(data_url)?;
    let dir = data_dir.join("agent-attachments");
    std::fs::create_dir_all(&dir)
        .map_err(|e| AppError::internal(format!("创建附件目录失败：{e}")))?;
    let filename = format!("{}.{ext}", uuid::Uuid::new_v4().simple());
    let path = dir.join(&filename);
    std::fs::write(&path, &bytes)
        .map_err(|e| AppError::internal(format!("保存图片附件失败：{e}")))?;
    Ok((filename, mime))
}

pub(super) fn normalize_goal_value(raw: &Value) -> Result<Value, AppError> {
    let Some(obj) = raw.as_object() else {
        return Err(AppError::invalid("goal 必须为 JSON 对象"));
    };
    let objective = obj
        .get("objective")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| AppError::invalid("goal.objective 必填"))?;

    let phase = match obj
        .get("phase")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_ascii_lowercase())
        .as_deref()
    {
        Some("active") => "active",
        Some("paused") => "paused",
        Some("blocked") => "blocked",
        Some("complete" | "completed" | "done") => "complete",
        _ => "active",
    };

    let mut steps_out: Vec<Value> = Vec::new();
    if let Some(steps) = obj.get("steps").and_then(|v| v.as_array()) {
        for (idx, step) in steps.iter().take(32).enumerate() {
            let Some(so) = step.as_object() else {
                continue;
            };
            let title = so
                .get("title")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .unwrap_or("");
            if title.is_empty() {
                continue;
            }
            let sid = so
                .get("id")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string)
                .unwrap_or_else(|| format!("s{}", idx + 1));
            let status = match so
                .get("status")
                .and_then(|v| v.as_str())
                .map(|s| s.trim().to_ascii_lowercase())
                .as_deref()
            {
                Some("pending") => "pending",
                Some("in_progress" | "in-progress" | "running") => "in_progress",
                Some("done" | "complete" | "completed") => "done",
                Some("skipped") => "skipped",
                Some("blocked") => "blocked",
                _ => "pending",
            };
            let note = so
                .get("note")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .unwrap_or("");
            steps_out.push(json!({
                "id": sid,
                "title": title,
                "status": status,
                "note": note,
            }));
        }
    }

    let max_goal_rounds = obj
        .get("maxGoalRounds")
        .or_else(|| obj.get("max_goal_rounds"))
        .and_then(|v| v.as_u64())
        .unwrap_or(14)
        .clamp(6, 16);

    Ok(json!({
        "objective": objective,
        "phase": phase,
        "steps": steps_out,
        "maxGoalRounds": max_goal_rounds,
        "updatedAt": now_iso(),
    }))
}

pub(super) fn parse_goal_max_rounds(goal_json: Option<&str>) -> Option<usize> {
    let raw = goal_json?.trim();
    if raw.is_empty() {
        return None;
    }
    let val = serde_json::from_str::<Value>(raw).ok()?;
    let phase = val.get("phase").and_then(|v| v.as_str()).unwrap_or("active");
    if phase == "complete" {
        return None;
    }
    let rounds = val
        .get("maxGoalRounds")
        .and_then(|v| v.as_u64())
        .unwrap_or(14)
        .clamp(6, 16);
    Some(rounds as usize)
}

pub(super) fn thread_json(conn: &Connection, id: i64) -> Result<Option<Value>, AppError> {
    let row = conn
        .query_row(
            "SELECT t.id, t.project_key, t.project_name, t.title, t.created_at, t.updated_at, \
             (SELECT COUNT(*) FROM agent_messages m WHERE m.thread_id = t.id) AS msg_cnt, \
             COALESCE(t.title_locked, 0), t.context_summary, COALESCE(t.compacted_before_id, 0), \
             COALESCE(t.last_prompt_tokens, 0), COALESCE(t.total_prompt_tokens, 0), \
             COALESCE(t.total_completion_tokens, 0), COALESCE(t.total_reasoning_tokens, 0), \
             t.goal_json, t.last_context_breakdown_json, COALESCE(t.goal_revision, 0) \
             FROM agent_threads t WHERE t.id = ?1",
            [id],
            |r| {
                let goal_raw: Option<String> = r.get(14)?;
                let goal = goal_raw
                    .as_deref()
                    .and_then(|s| serde_json::from_str::<Value>(s).ok())
                    .unwrap_or(Value::Null);
                let breakdown_raw: Option<String> = r.get(15)?;
                let context_breakdown = breakdown_raw
                    .as_deref()
                    .and_then(|s| serde_json::from_str::<Value>(s).ok())
                    .unwrap_or(Value::Null);
                Ok(json!({
                    "id": r.get::<_, i64>(0)?,
                    "projectKey": r.get::<_, String>(1)?,
                    "projectName": r.get::<_, String>(2)?,
                    "title": r.get::<_, String>(3)?,
                    "createdAt": r.get::<_, String>(4)?,
                    "updatedAt": r.get::<_, String>(5)?,
                    "messageCount": r.get::<_, i64>(6)?,
                    "titleLocked": r.get::<_, i64>(7)? != 0,
                    "contextSummary": r.get::<_, Option<String>>(8)?,
                    "compactedBeforeId": r.get::<_, i64>(9)?,
                    "lastPromptTokens": r.get::<_, i64>(10)?,
                    "totalPromptTokens": r.get::<_, i64>(11)?,
                    "totalCompletionTokens": r.get::<_, i64>(12)?,
                    "totalReasoningTokens": r.get::<_, i64>(13)?,
                    "goal": goal,
                    "goalRevision": r.get::<_, i64>(16)?,
                    "contextBreakdown": context_breakdown,
                }))
            },
        )
        .optional()
        .map_err(|e| AppError::internal(e.to_string()))?;
    Ok(row)
}

pub(super) async fn list_threads(
    State(state): State<AppState>,
    Query(q): Query<HashMap<String, String>>,
) -> ApiResult<Json<Value>> {
    let raw_path = q.get("projectPath").map(|s| s.as_str());
    let project_key = normalize_project_key(raw_path);
    let project_name = q
        .get("projectName")
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| {
            if project_key == "__global__" {
                "全局会话".to_string()
            } else {
                base_name(raw_path.unwrap_or(""))
            }
        });

    let conn = state.db.conn()?;
    let cfg = load_agent_config(&conn);
    let mut stmt = conn.prepare(
        "SELECT t.id, t.project_key, t.project_name, t.title, t.created_at, t.updated_at, \
         (SELECT COUNT(*) FROM agent_messages m WHERE m.thread_id = t.id) AS msg_cnt, \
         COALESCE(t.title_locked, 0), t.context_summary, COALESCE(t.compacted_before_id, 0), \
         COALESCE(t.last_prompt_tokens, 0), COALESCE(t.total_prompt_tokens, 0), \
         COALESCE(t.total_completion_tokens, 0), COALESCE(t.total_reasoning_tokens, 0), \
         t.goal_json, t.last_context_breakdown_json, COALESCE(t.goal_revision, 0) \
         FROM agent_threads t WHERE t.project_key = ?1 ORDER BY t.updated_at DESC, t.id DESC LIMIT 100",
    )?;
    let threads: Vec<Value> = stmt
        .query_map([&project_key], |r| {
            let goal_raw: Option<String> = r.get(14)?;
            let goal = goal_raw
                .as_deref()
                .and_then(|s| serde_json::from_str::<Value>(s).ok())
                .unwrap_or(Value::Null);
            let breakdown_raw: Option<String> = r.get(15)?;
            let context_breakdown = breakdown_raw
                .as_deref()
                .and_then(|s| serde_json::from_str::<Value>(s).ok())
                .unwrap_or(Value::Null);
            Ok(json!({
                "id": r.get::<_, i64>(0)?,
                "projectKey": r.get::<_, String>(1)?,
                "projectName": r.get::<_, String>(2)?,
                "title": r.get::<_, String>(3)?,
                "createdAt": r.get::<_, String>(4)?,
                "updatedAt": r.get::<_, String>(5)?,
                "messageCount": r.get::<_, i64>(6)?,
                "titleLocked": r.get::<_, i64>(7)? != 0,
                "contextSummary": r.get::<_, Option<String>>(8)?,
                "compactedBeforeId": r.get::<_, i64>(9)?,
                "lastPromptTokens": r.get::<_, i64>(10)?,
                "totalPromptTokens": r.get::<_, i64>(11)?,
                "totalCompletionTokens": r.get::<_, i64>(12)?,
                "totalReasoningTokens": r.get::<_, i64>(13)?,
                "goal": goal,
                "goalRevision": r.get::<_, i64>(16)?,
                "contextBreakdown": context_breakdown,
            }))
        })?
        .filter_map(|r| r.ok())
        .collect();

    Ok(Json(json!({
        "projectKey": project_key,
        "projectName": project_name,
        "threads": threads,
        "configReady": cfg.is_ready(),
        "provider": cfg.provider,
        "model": cfg.model,
        "unityWritePolicy": cfg.write_policy.as_str(),
        "allowUnityWrite": cfg.allow_unity_write,
    })))
}

pub(super) async fn create_thread(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    let raw_path = body.get("projectPath").and_then(|v| v.as_str());
    let project_key = normalize_project_key(raw_path);
    let project_name = body
        .get("projectName")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| {
            if project_key == "__global__" {
                "全局会话".to_string()
            } else {
                base_name(raw_path.unwrap_or(""))
            }
        });
    let title = body
        .get("title")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "新对话".to_string());

    let now = now_iso();
    let conn = state.db.conn()?;
    conn.execute(
        "INSERT INTO agent_threads(project_key, project_name, title, created_at, updated_at) VALUES (?1, ?2, ?3, ?4, ?4)",
        params![project_key, project_name, title, now],
    )?;
    let id = conn.last_insert_rowid();
    let thread = thread_json(&conn, id)?
        .ok_or_else(|| AppError::internal("创建对话失败"))?;
    Ok(Json(json!({ "thread": thread })))
}

pub(super) async fn rename_thread(
    State(state): State<AppState>,
    Path(id): Path<i64>,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    let title = body
        .get("title")
        .and_then(|v| v.as_str())
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| AppError::invalid("title 必填"))?;
    let conn = state.db.conn()?;
    let changed = conn.execute(
        "UPDATE agent_threads SET title = ?1, title_locked = 1, updated_at = ?2 WHERE id = ?3",
        params![title, now_iso(), id],
    )?;
    if changed == 0 {
        return Err(ApiError(AppError::not_found("对话不存在")));
    }
    let thread = thread_json(&conn, id)?
        .ok_or_else(|| AppError::not_found("对话不存在"))?;
    Ok(Json(json!({ "thread": thread })))
}

pub(super) async fn delete_thread(
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> ApiResult<Json<Value>> {
    state.agent_runtime.remove_run(id);
    let conn = state.db.conn()?;
    let _ = conn.execute("DELETE FROM agent_messages WHERE thread_id = ?1", [id]);
    let changed = conn.execute("DELETE FROM agent_threads WHERE id = ?1", [id])?;
    if changed == 0 {
        return Err(ApiError(AppError::not_found("对话不存在")));
    }
    Ok(Json(json!({ "ok": true })))
}

fn parse_expected_revision(body: Option<&Value>, query: &HashMap<String, String>) -> Option<i64> {
    body.and_then(|b| {
        b.get("expectedRevision")
            .or_else(|| b.get("expected_revision"))
            .and_then(|v| v.as_i64())
    })
    .or_else(|| {
        query
            .get("expectedRevision")
            .or_else(|| query.get("expected_revision"))
            .and_then(|s| s.trim().parse::<i64>().ok())
    })
}

pub(super) async fn put_thread_goal(
    State(state): State<AppState>,
    Path(id): Path<i64>,
    Query(q): Query<HashMap<String, String>>,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    let raw = body.get("goal").filter(|v| v.is_object()).unwrap_or(&body);
    let normalized = normalize_goal_value(raw)?;
    let expected_revision = parse_expected_revision(Some(&body), &q);
    let goal_str = normalized.to_string();
    let conn = state.db.conn()?;
    let changed = if let Some(rev) = expected_revision {
        conn.execute(
            "UPDATE agent_threads SET goal_json = ?1, goal_revision = COALESCE(goal_revision, 0) + 1, updated_at = ?2 WHERE id = ?3 AND COALESCE(goal_revision, 0) = ?4",
            params![goal_str, now_iso(), id, rev],
        )?
    } else {
        conn.execute(
            "UPDATE agent_threads SET goal_json = ?1, goal_revision = COALESCE(goal_revision, 0) + 1, updated_at = ?2 WHERE id = ?3",
            params![goal_str, now_iso(), id],
        )?
    };
    if changed == 0 {
        if let Some(rev) = expected_revision {
            let current: Option<i64> = conn
                .query_row(
                    "SELECT COALESCE(goal_revision, 0) FROM agent_threads WHERE id = ?1",
                    [id],
                    |r| r.get(0),
                )
                .optional()
                .map_err(|e| AppError::internal(e.to_string()))?;
            if let Some(cur) = current {
                return Err(ApiError(AppError::conflict(format!(
                    "goal 版本冲突（当前版本 {cur}，期望版本 {rev}）"
                ))));
            }
        }
        return Err(ApiError(AppError::not_found("对话不存在")));
    }
    let thread = thread_json(&conn, id)?
        .ok_or_else(|| AppError::not_found("对话不存在"))?;
    let goal_revision = thread.get("goalRevision").cloned().unwrap_or(json!(0));
    Ok(Json(json!({
        "ok": true,
        "thread": thread,
        "goal": normalized,
        "goalRevision": goal_revision,
    })))
}

pub(super) async fn delete_thread_goal(
    State(state): State<AppState>,
    Path(id): Path<i64>,
    Query(q): Query<HashMap<String, String>>,
    body: Option<Json<Value>>,
) -> ApiResult<Json<Value>> {
    let expected_revision = parse_expected_revision(body.as_ref().map(|j| &j.0), &q);
    let conn = state.db.conn()?;
    let changed = if let Some(rev) = expected_revision {
        conn.execute(
            "UPDATE agent_threads SET goal_json = NULL, goal_revision = COALESCE(goal_revision, 0) + 1, updated_at = ?1 WHERE id = ?2 AND COALESCE(goal_revision, 0) = ?3",
            params![now_iso(), id, rev],
        )?
    } else {
        conn.execute(
            "UPDATE agent_threads SET goal_json = NULL, goal_revision = COALESCE(goal_revision, 0) + 1, updated_at = ?1 WHERE id = ?2",
            params![now_iso(), id],
        )?
    };
    if changed == 0 {
        if let Some(rev) = expected_revision {
            let current: Option<i64> = conn
                .query_row(
                    "SELECT COALESCE(goal_revision, 0) FROM agent_threads WHERE id = ?1",
                    [id],
                    |r| r.get(0),
                )
                .optional()
                .map_err(|e| AppError::internal(e.to_string()))?;
            if let Some(cur) = current {
                return Err(ApiError(AppError::conflict(format!(
                    "goal 版本冲突（当前版本 {cur}，期望版本 {rev}）"
                ))));
            }
        }
        return Err(ApiError(AppError::not_found("对话不存在")));
    }
    let thread = thread_json(&conn, id)?
        .ok_or_else(|| AppError::not_found("对话不存在"))?;
    let goal_revision = thread.get("goalRevision").cloned().unwrap_or(json!(0));
    Ok(Json(json!({
        "ok": true,
        "thread": thread,
        "goalRevision": goal_revision,
    })))
}

pub(super) async fn list_messages(
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> ApiResult<Json<Value>> {
    let conn = state.db.conn()?;
    let thread = thread_json(&conn, id)?
        .ok_or_else(|| AppError::not_found("对话不存在"))?;
    let mut stmt = conn.prepare(
        "SELECT id, thread_id, role, content, thinking, tool_calls_json, created_at, \
         attachments_json, COALESCE(prompt_tokens, 0), COALESCE(completion_tokens, 0), COALESCE(reasoning_tokens, 0) \
         FROM agent_messages WHERE thread_id = ?1 ORDER BY id ASC LIMIT 300",
    )?;
    let messages: Vec<Value> = stmt
        .query_map([id], |r| {
            let thinking: Option<String> = r.get(4)?;
            let tc_raw: Option<String> = r.get(5)?;
            let tc: Value = tc_raw
                .as_deref()
                .and_then(|s| serde_json::from_str::<Value>(s).ok())
                .unwrap_or_else(|| json!([]));
            let att_raw: Option<String> = r.get(7)?;
            let attachments: Value = att_raw
                .as_deref()
                .and_then(|s| serde_json::from_str::<Value>(s).ok())
                .unwrap_or_else(|| json!([]));
            Ok(json!({
                "id": r.get::<_, i64>(0)?,
                "threadId": r.get::<_, i64>(1)?,
                "role": r.get::<_, String>(2)?,
                "content": r.get::<_, String>(3)?,
                "thinking": thinking,
                "toolCalls": tc,
                "createdAt": r.get::<_, String>(6)?,
                "attachments": attachments,
                "promptTokens": r.get::<_, i64>(8)?,
                "completionTokens": r.get::<_, i64>(9)?,
                "reasoningTokens": r.get::<_, i64>(10)?,
            }))
        })?
        .filter_map(|r| r.ok())
        .collect();
    Ok(Json(json!({
        "thread": thread,
        "messages": messages,
    })))
}

pub(super) async fn record_rollback_note(
    State(state): State<AppState>,
    Path(id): Path<i64>,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    let action = body
        .get("action")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .unwrap_or("rollback");
    if action != "rollback" && action != "redo" {
        return Err(ApiError(AppError::invalid("action 必须是 rollback 或 redo")));
    }
    let sanitize_meta = |raw: &str, max_chars: usize| -> String {
        raw.chars()
            .map(|c| if c.is_control() { ' ' } else { c })
            .collect::<String>()
            .trim()
            .chars()
            .take(max_chars)
            .collect()
    };
    let snapshot_id_owned = body
        .get("snapshotId")
        .and_then(|v| v.as_str())
        .map(|s| sanitize_meta(s, 128))
        .filter(|s| !s.is_empty())
        .ok_or_else(|| AppError::invalid("缺少 snapshotId"))?;
    let snapshot_id = snapshot_id_owned.as_str();
    let snapshot_name_owned = body
        .get("snapshotName")
        .and_then(|v| v.as_str())
        .map(|s| sanitize_meta(s, 200))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| snapshot_id_owned.clone());
    let snapshot_name = snapshot_name_owned.as_str();
    let backup_snapshot_id = body
        .get("backupSnapshotId")
        .and_then(|v| v.as_str())
        .map(|s| sanitize_meta(s, 128))
        .filter(|s| !s.is_empty());
    let backup_snapshot_name = body
        .get("backupSnapshotName")
        .and_then(|v| v.as_str())
        .map(|s| sanitize_meta(s, 200))
        .filter(|s| !s.is_empty());
    let locale = body
        .get("locale")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .unwrap_or("zh-CN");

    let content = match (action, locale) {
        ("redo", l) if l.starts_with("en") => format!(
            "[Time Machine Redo] The user undid the previous rollback and restored the project to pre-restore backup \"{snapshot_name}\" (snapshotId: {snapshot_id}). Project files on disk now match that state."
        ),
        ("redo", l) if l.starts_with("ja") => format!(
            "[Time Machine Redo] ユーザーは直前のロールバックを取り消し、復元前バックアップ「{snapshot_name}」（snapshotId: {snapshot_id}）へ戻しました。ディスク上のプロジェクトファイルはこの状態になっています。"
        ),
        ("redo", _) => format!(
            "[Time Machine Redo] 用户撤销了刚才的回滚，已将工程恢复至恢复前备份「{snapshot_name}」（snapshotId: {snapshot_id}）。当前磁盘上的工程文件已回到该状态。"
        ),
        (_, l) if l.starts_with("en") => format!(
            "[Time Machine Rollback] The user rolled back the Unity project on disk to snapshot \"{snapshot_name}\" (snapshotId: {snapshot_id}). Any prior file edits after this snapshot have been reverted; re-read affected files before making further changes."
        ),
        (_, l) if l.starts_with("ja") => format!(
            "[Time Machine Rollback] ユーザーはディスク上の Unity プロジェクトをスナップショット「{snapshot_name}」（snapshotId: {snapshot_id}）へロールバックしました。このスナップショット以降の変更は巻き戻されているため、次の操作前に対象ファイルを再確認してください。"
        ),
        _ => format!(
            "[Time Machine Rollback] 用户已通过时间机器将磁盘上的 Unity 工程回滚至快照「{snapshot_name}」（snapshotId: {snapshot_id}）。该快照之后的文件写入均已撤销，后续操作前请先重新读取受影响的文件状态。"
        ),
    };

    let meta = json!([{
        "kind": "rollback_note",
        "action": action,
        "snapshotId": snapshot_id,
        "snapshotName": snapshot_name,
        "backupSnapshotId": backup_snapshot_id,
        "backupSnapshotName": backup_snapshot_name,
    }]);
    let meta_str = meta.to_string();
    let now = now_iso();

    let mut conn = state.db.conn()?;
    let tx = conn.transaction()?;
    let exists: Option<i64> = tx
        .query_row("SELECT id FROM agent_threads WHERE id = ?1", [id], |r| r.get(0))
        .optional()?;
    if exists.is_none() {
        return Err(ApiError(AppError::not_found("对话不存在")));
    }
    tx.execute(
        "INSERT INTO agent_messages(thread_id, role, content, tool_calls_json, created_at)          VALUES (?1, 'user', ?2, ?3, ?4)",
        params![id, content, meta_str, now],
    )?;
    let msg_id = tx.last_insert_rowid();
    tx.execute(
        "UPDATE agent_threads SET updated_at = ?1 WHERE id = ?2",
        params![now, id],
    )?;
    tx.commit()?;

    let thread = thread_json(&conn, id)?;
    Ok(Json(json!({
        "ok": true,
        "message": {
            "id": msg_id,
            "threadId": id,
            "role": "user",
            "content": content,
            "thinking": Value::Null,
            "toolCalls": meta,
            "createdAt": now,
            "attachments": [],
            "promptTokens": 0,
            "completionTokens": 0,
            "reasoningTokens": 0,
        },
        "thread": thread,
    })))
}

pub(super) async fn list_skills_handler(State(state): State<AppState>) -> ApiResult<Json<Value>> {
    let skills = agent_skills::list_skills(&state.data_dir);
    Ok(Json(json!({ "skills": skills })))
}

pub(super) async fn save_skill_handler(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    let id = body.get("id").and_then(|v| v.as_str()).unwrap_or("");
    let name = body.get("name").and_then(|v| v.as_str()).unwrap_or("");
    let category = body
        .get("category")
        .and_then(|v| v.as_str())
        .unwrap_or("自定义");
    let summary = body.get("summary").and_then(|v| v.as_str()).unwrap_or("");
    let content = body.get("content").and_then(|v| v.as_str()).unwrap_or("");
    let triggers: Vec<String> = body
        .get("triggers")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|x| x.as_str().map(|s| s.trim().to_string()))
                .filter(|s| !s.is_empty())
                .collect()
        })
        .unwrap_or_default();
    let skill = agent_skills::save_custom_skill(
        &state.data_dir,
        id,
        name,
        category,
        summary,
        &triggers,
        content,
    )?;
    Ok(Json(json!({ "skill": skill })))
}

pub(super) async fn delete_skill_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> ApiResult<Json<Value>> {
    agent_skills::delete_custom_skill(&state.data_dir, &id)?;
    Ok(Json(json!({ "ok": true })))
}

pub(super) async fn get_attachment_handler(
    State(state): State<AppState>,
    Path(filename): Path<String>,
) -> Result<Response, ApiError> {
    if filename.is_empty()
        || filename.contains('/')
        || filename.contains('\\')
        || filename.contains("..")
    {
        return Err(ApiError(AppError::invalid("无效的附件文件名")));
    }
    let path = state.data_dir.join("agent-attachments").join(&filename);
    let bytes = tokio::fs::read(&path)
        .await
        .map_err(|_| ApiError(AppError::not_found("附件不存在")))?;
    let mime = mime_guess::from_path(&path)
        .first_or_octet_stream()
        .to_string();
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, mime)
        .header(header::CACHE_CONTROL, "public, max-age=31536000, immutable")
        .body(Body::from(bytes))
        .map_err(|e| ApiError(AppError::internal(e.to_string())))
}
