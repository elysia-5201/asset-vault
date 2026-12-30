use super::agent_modding_tools::{self, ExtraToolOutcome, SystemPromptContext};
use super::agent_skills;
use super::common::{
    base64_encode, base_name, unity_endpoint_plan, unity_project_guard, UnityMcpClient,
};
use crate::error::{ApiError, ApiResult};
use crate::routes::domain_a::common::{get_item_detail, list_items_impl, parse_item_query};
use crate::state::AppState;
use av_core::error::AppError;
use av_db::repo::now_iso;
use axum::body::Body;
use axum::extract::{Path, Query, State};
use axum::http::{header, StatusCode};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::Response;
use axum::routing::{delete, get, patch, post};
use axum::{Json, Router};
use futures_util::StreamExt;
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};
use std::convert::Infallible;
use std::path::Path as StdPath;
use std::time::{Duration, Instant};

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

#[derive(Debug, Clone)]
struct AgentConfig {
    provider: String,
    api_base: String,
    api_key: String,
    model: String,
    allow_unity_write: bool,
    auto_snapshot: bool,
    custom_instructions: String,
}

impl AgentConfig {
    fn is_ready(&self) -> bool {
        !self.api_base.trim().is_empty()
    }
}

fn normalize_project_key(raw: Option<&str>) -> String {
    let trimmed = raw.unwrap_or("").trim();
    if trimmed.is_empty() {
        return "__global__".to_string();
    }
    trimmed
        .replace('\\', "/")
        .trim_end_matches('/')
        .to_ascii_lowercase()
}

fn load_setting(conn: &Connection, key: &str) -> String {
    conn.query_row("SELECT value FROM settings WHERE key = ?1", [key], |r| {
        r.get::<_, String>(0)
    })
    .ok()
    .map(|v| av_core::secret::unprotect_setting_value(key, &v))
    .unwrap_or_default()
    .trim()
    .to_string()
}

fn normalize_agent_locale(raw: &str) -> &'static str {
    let low = raw.trim().to_ascii_lowercase();
    if low.starts_with("en") {
        "en-US"
    } else if low.starts_with("ja") {
        "ja-JP"
    } else {
        "zh-CN"
    }
}

fn resolve_agent_locale(conn: &Connection, req_locale: Option<&str>) -> &'static str {
    if let Some(raw) = req_locale.map(str::trim).filter(|s| !s.is_empty()) {
        return normalize_agent_locale(raw);
    }
    let db_val = load_setting(conn, "ui_locale");
    normalize_agent_locale(&db_val)
}

fn locale_prompt_rule(locale: &str) -> Option<&'static str> {
    match locale {
        "en-US" => Some(
            "Language requirement: Respond, reason, and summarize all steps clearly and concisely in English (preserving Unity/VRChat/BOOTH proper names and asset paths verbatim).",
        ),
        "ja-JP" => Some(
            "言語要件：Unity / VRChat / BOOTH の固有名詞やアセットパスはそのまま保持し、自然で簡潔な日本語で回答・説明してください。",
        ),
        _ => None,
    }
}

fn load_agent_config(conn: &Connection) -> AgentConfig {
    let provider = {
        let p = load_setting(conn, "agent_provider").to_ascii_lowercase();
        if p.is_empty() { "deepseek".to_string() } else { p }
    };
    let mut api_base = load_setting(conn, "agent_api_base");
    let mut api_key = load_setting(conn, "agent_api_key");
    let mut model = load_setting(conn, "agent_model");
    let allow_unity_write = load_setting(conn, "agent_allow_unity_write") == "1";
    let auto_snapshot = load_setting(conn, "agent_auto_snapshot") != "0";
    let custom_instructions = load_setting(conn, "agent_custom_instructions");

    // Also inspect ai_providers_json for active provider if flat keys are empty.
    if api_base.is_empty() {
        let raw_map = load_setting(conn, "ai_providers_json");
        if let Some(obj) = serde_json::from_str::<Value>(&raw_map)
            .ok()
            .and_then(|v| v.get(&provider).and_then(|p| p.as_object().cloned()))
        {
            api_base = obj.get("apiBase").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
            if api_key.is_empty() {
                api_key = obj.get("apiKey").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
            }
            if model.is_empty() {
                model = obj.get("model").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
            }
        }
    }

    // Smart fallback: if agent API isn't separately configured, reuse OpenAI translation settings if present.
    if api_base.is_empty() {
        let tx_base = load_setting(conn, "translate_api_base");
        if !tx_base.is_empty() {
            api_base = tx_base;
            if api_key.is_empty() {
                api_key = load_setting(conn, "translate_api_key");
            }
            if model.is_empty() {
                model = load_setting(conn, "translate_model");
            }
        }
    }

    if model.is_empty() {
        model = if api_base.to_ascii_lowercase().contains("deepseek") || provider == "deepseek" {
            "deepseek-chat".to_string()
        } else {
            "gpt-4o-mini".to_string()
        };
    }

    AgentConfig {
        provider,
        api_base,
        api_key,
        model,
        allow_unity_write,
        auto_snapshot,
        custom_instructions,
    }
}

fn build_openai_endpoint(api_base: &str) -> String {
    let base = api_base.trim().trim_end_matches('/');
    if base.ends_with("/chat/completions") {
        return base.to_string();
    }
    if let Ok(parsed) = url::Url::parse(base) {
        let p = parsed.path().trim_matches('/');
        if !p.is_empty() {
            return format!("{base}/chat/completions");
        }
    }
    format!("{base}/v1/chat/completions")
}

fn estimate_tokens(text: &str) -> u64 {
    if text.trim().is_empty() {
        return 0;
    }
    let mut sum = 0.0f64;
    for ch in text.chars() {
        if (ch as u32) >= 0x2E80 {
            sum += 0.72;
        } else {
            sum += 0.28;
        }
    }
    (sum.round() as u64).max(1)
}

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

fn save_data_url_image(
    data_dir: &StdPath,
    data_url: &str,
) -> Result<(String, String), AppError> {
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
    let dir = data_dir.join("agent-attachments");
    std::fs::create_dir_all(&dir)
        .map_err(|e| AppError::internal(format!("创建附件目录失败：{e}")))?;
    let filename = format!("{}.{ext}", uuid::Uuid::new_v4().simple());
    let path = dir.join(&filename);
    std::fs::write(&path, &bytes)
        .map_err(|e| AppError::internal(format!("保存图片附件失败：{e}")))?;
    Ok((filename, mime))
}

fn thread_json(conn: &Connection, id: i64) -> Result<Option<Value>, AppError> {
    let row = conn
        .query_row(
            "SELECT t.id, t.project_key, t.project_name, t.title, t.created_at, t.updated_at, \
             (SELECT COUNT(*) FROM agent_messages m WHERE m.thread_id = t.id) AS msg_cnt, \
             COALESCE(t.title_locked, 0), t.context_summary, COALESCE(t.compacted_before_id, 0), \
             COALESCE(t.last_prompt_tokens, 0), COALESCE(t.total_prompt_tokens, 0), \
             COALESCE(t.total_completion_tokens, 0), COALESCE(t.total_reasoning_tokens, 0) \
             FROM agent_threads t WHERE t.id = ?1",
            [id],
            |r| {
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
                }))
            },
        )
        .optional()
        .map_err(|e| AppError::internal(e.to_string()))?;
    Ok(row)
}

async fn list_threads(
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
         COALESCE(t.total_completion_tokens, 0), COALESCE(t.total_reasoning_tokens, 0) \
         FROM agent_threads t WHERE t.project_key = ?1 ORDER BY t.updated_at DESC, t.id DESC LIMIT 100",
    )?;
    let threads: Vec<Value> = stmt
        .query_map([&project_key], |r| {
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
        "allowUnityWrite": cfg.allow_unity_write,
    })))
}

async fn test_connection(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    let req_provider = body
        .get("provider")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty());
    let req_base = body
        .get("apiBase")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let req_key = body
        .get("apiKey")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let req_model = body
        .get("model")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    let cfg = {
        let conn = state.db.conn()?;
        let saved = load_agent_config(&conn);
        let pid = req_provider.clone().unwrap_or_else(|| saved.provider.clone());
        // Look up saved credentials for the requested vendor if user left apiKey blank in the form.
        let raw_map = load_setting(&conn, "ai_providers_json");
        let saved_vendor = serde_json::from_str::<Value>(&raw_map)
            .ok()
            .and_then(|v| v.get(&pid).and_then(|p| p.as_object().cloned()));
        let saved_vendor_base = saved_vendor
            .as_ref()
            .and_then(|o| o.get("apiBase"))
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        let saved_vendor_key = saved_vendor
            .as_ref()
            .and_then(|o| o.get("apiKey"))
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        let saved_vendor_model = saved_vendor
            .as_ref()
            .and_then(|o| o.get("model"))
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_string();

        let saved_effective_base = if !saved_vendor_base.is_empty() {
            saved_vendor_base.clone()
        } else {
            saved.api_base.clone()
        };
        let caller_overrode_origin = req_base.as_deref().is_some_and(|rb| {
            let r_origin = url::Url::parse(rb.trim())
                .ok()
                .map(|u| u.origin().ascii_serialization());
            let s_origin = url::Url::parse(saved_effective_base.trim())
                .ok()
                .map(|u| u.origin().ascii_serialization());
            r_origin != s_origin
        });
        let api_base = req_base
            .or(if !saved_vendor_base.is_empty() { Some(saved_vendor_base) } else { None })
            .unwrap_or(saved.api_base);
        // Never send a stored API key to a caller-supplied apiBase with a different origin.
        let api_key = if let Some(k) = req_key {
            k
        } else if caller_overrode_origin {
            String::new()
        } else if !saved_vendor_key.is_empty() {
            saved_vendor_key
        } else if pid == saved.provider {
            saved.api_key
        } else {
            String::new()
        };
        let model = req_model
            .or(if !saved_vendor_model.is_empty() { Some(saved_vendor_model) } else { None })
            .unwrap_or(saved.model);

        AgentConfig {
            provider: pid,
            api_base,
            api_key,
            model,
            allow_unity_write: false,
            auto_snapshot: false,
            custom_instructions: String::new(),
        }
    };

    if !cfg.is_ready() {
        return Err(ApiError(AppError::invalid("请先填写 API 地址")));
    }

    let endpoint = build_openai_endpoint(&cfg.api_base);
    let parsed_ep = url::Url::parse(&endpoint)
        .map_err(|_| AppError::invalid("API 地址格式无效"))?;
    if !av_core::translate::is_allowed_api_endpoint(&parsed_ep) {
        return Err(ApiError(AppError::invalid(
            "公网 API 地址必须使用 HTTPS（仅本机与局域网地址允许 HTTP）",
        )));
    }
    let client = state.booth.client();
    let started = std::time::Instant::now();
    let test_body = json!({
        "model": cfg.model,
        "messages": [
            { "role": "user", "content": "请回复 OK" }
        ],
        "max_tokens": 16,
        "temperature": 0.0,
    });
    let mut req = client
        .post(&endpoint)
        .timeout(Duration::from_secs(25))
        .json(&test_body);
    if !cfg.api_key.trim().is_empty() {
        req = req.bearer_auth(cfg.api_key.trim());
    }
    let resp = req
        .send()
        .await
        .map_err(|e| AppError::upstream(format!("连接失败：{e}")))?;
    let latency_ms = started.elapsed().as_millis() as u64;
    let status = resp.status();
    let text = resp.text().await.unwrap_or_default();
    if !status.is_success() {
        return Err(ApiError(AppError::upstream(format!(
            "HTTP {}：{}",
            status.as_u16(),
            truncate_str(text.trim(), 200)
        ))));
    }
    let reply = serde_json::from_str::<Value>(&text)
        .ok()
        .and_then(|v| {
            v.pointer("/choices/0/message/content")
                .or_else(|| v.pointer("/choices/0/message/reasoning_content"))
                .and_then(|s| s.as_str())
                .map(|s| truncate_str(s.trim(), 60))
        })
        .unwrap_or_else(|| "OK".to_string());

    Ok(Json(json!({
        "ok": true,
        "provider": cfg.provider,
        "model": cfg.model,
        "endpoint": endpoint,
        "latencyMs": latency_ms,
        "reply": reply,
    })))
}

async fn create_thread(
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

async fn rename_thread(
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

async fn delete_thread(
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> ApiResult<Json<Value>> {
    let conn = state.db.conn()?;
    let _ = conn.execute("DELETE FROM agent_messages WHERE thread_id = ?1", [id]);
    let changed = conn.execute("DELETE FROM agent_threads WHERE id = ?1", [id])?;
    if changed == 0 {
        return Err(ApiError(AppError::not_found("对话不存在")));
    }
    Ok(Json(json!({ "ok": true })))
}

async fn list_messages(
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

fn agent_tool_definitions(allow_unity_write: bool) -> Vec<Value> {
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

fn truncate_str(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        s.to_string()
    } else {
        let mut out: String = s.chars().take(max_chars).collect();
        out.push('…');
        out
    }
}

fn tool_display_label(name: &str, args: &Value, locale: &str) -> String {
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
        ("en-US", other) => format!("Call tool {other}"),
        ("ja-JP", other) => format!("ツール {other} を呼び出し"),
        (_, other) => format!("调用工具 {other}"),
    }
}

struct ThinkTagSplitter {
    in_think: bool,
    pending: String,
    trim_next_content_ws: bool,
}

impl ThinkTagSplitter {
    fn new() -> Self {
        Self {
            in_think: false,
            pending: String::new(),
            trim_next_content_ws: false,
        }
    }

    fn longest_tag_prefix_suffix(s: &str, tag: &str) -> usize {
        let max_check = (tag.len() - 1).min(s.len());
        for len in (1..=max_check).rev() {
            if s.is_char_boundary(s.len() - len) && s.ends_with(&tag[..len]) {
                return len;
            }
        }
        0
    }

    fn push<FT, FC>(&mut self, chunk: &str, mut on_think: FT, mut on_content: FC)
    where
        FT: FnMut(&str),
        FC: FnMut(&str),
    {
        self.pending.push_str(chunk);
        loop {
            if !self.in_think {
                if let Some(pos) = self.pending.find("<think>") {
                    let before = self.pending[..pos].to_string();
                    self.pending.drain(..pos + "<think>".len());
                    if !before.is_empty() {
                        let slice = if self.trim_next_content_ws {
                            let t = before.trim_start_matches(['\r', '\n']);
                            if !t.is_empty() {
                                self.trim_next_content_ws = false;
                            }
                            t
                        } else {
                            before.as_str()
                        };
                        if !slice.is_empty() {
                            on_content(slice);
                        }
                    }
                    self.in_think = true;
                    continue;
                }
                let keep = Self::longest_tag_prefix_suffix(&self.pending, "<think>");
                let emit_len = self.pending.len() - keep;
                if emit_len > 0 {
                    let out = self.pending[..emit_len].to_string();
                    self.pending.drain(..emit_len);
                    let slice = if self.trim_next_content_ws {
                        let t = out.trim_start_matches(['\r', '\n']);
                        if !t.is_empty() {
                            self.trim_next_content_ws = false;
                        }
                        t
                    } else {
                        out.as_str()
                    };
                    if !slice.is_empty() {
                        on_content(slice);
                    }
                }
                break;
            } else {
                if let Some(pos) = self.pending.find("</think>") {
                    let inside = self.pending[..pos].to_string();
                    self.pending.drain(..pos + "</think>".len());
                    if !inside.is_empty() {
                        on_think(&inside);
                    }
                    self.in_think = false;
                    self.trim_next_content_ws = true;
                    continue;
                }
                let keep = Self::longest_tag_prefix_suffix(&self.pending, "</think>");
                let emit_len = self.pending.len() - keep;
                if emit_len > 0 {
                    let out = self.pending[..emit_len].to_string();
                    self.pending.drain(..emit_len);
                    if !out.is_empty() {
                        on_think(&out);
                    }
                }
                break;
            }
        }
    }

    fn flush<FT, FC>(&mut self, mut on_think: FT, mut on_content: FC)
    where
        FT: FnMut(&str),
        FC: FnMut(&str),
    {
        if self.pending.is_empty() {
            return;
        }
        let rest = std::mem::take(&mut self.pending);
        if self.in_think {
            on_think(&rest);
        } else {
            let slice = if self.trim_next_content_ws {
                rest.trim_start_matches(['\r', '\n'])
            } else {
                rest.as_str()
            };
            if !slice.is_empty() {
                on_content(slice);
            }
        }
    }
}

#[derive(Debug, Clone, Default)]
struct TurnUsage {
    prompt_tokens: u64,
    completion_tokens: u64,
    reasoning_tokens: u64,
    cached_tokens: u64,
    has_usage: bool,
    has_reasoning_exact: bool,
}

fn extract_usage_from_value(val: &Value) -> TurnUsage {
    let Some(u) = val.get("usage").and_then(|x| x.as_object()) else {
        return TurnUsage::default();
    };
    let prompt_tokens = u.get("prompt_tokens").and_then(|x| x.as_u64()).unwrap_or(0);
    let completion_tokens = u
        .get("completion_tokens")
        .and_then(|x| x.as_u64())
        .unwrap_or(0);
    let reasoning_opt = u
        .get("completion_tokens_details")
        .and_then(|d| d.get("reasoning_tokens"))
        .and_then(|x| x.as_u64())
        .or_else(|| u.get("reasoning_tokens").and_then(|x| x.as_u64()));
    let cached_tokens = u
        .get("prompt_tokens_details")
        .and_then(|d| d.get("cached_tokens"))
        .and_then(|x| x.as_u64())
        .or_else(|| u.get("prompt_cache_hit_tokens").and_then(|x| x.as_u64()))
        .unwrap_or(0);
    TurnUsage {
        prompt_tokens,
        completion_tokens,
        reasoning_tokens: reasoning_opt.unwrap_or(0),
        cached_tokens,
        has_usage: prompt_tokens > 0 || completion_tokens > 0,
        has_reasoning_exact: reasoning_opt.map(|n| n > 0).unwrap_or(false),
    }
}

struct StreamedLlmTurn {
    thinking: String,
    content: String,
    tool_calls: Vec<Value>,
    usage: TurnUsage,
}

async fn call_llm_chat_stream<FT, FC>(
    client: &reqwest::Client,
    cfg: &AgentConfig,
    messages: &[Value],
    tools: Option<&[Value]>,
    has_images: bool,
    mut on_thinking: FT,
    mut on_content: FC,
) -> Result<StreamedLlmTurn, AppError>
where
    FT: FnMut(&str),
    FC: FnMut(&str),
{
    let endpoint = build_openai_endpoint(&cfg.api_base);
    let build_body = |include_stream_options: bool| {
        let mut body = json!({
            "model": cfg.model,
            "messages": messages,
            "temperature": 0.3,
            "stream": true,
        });
        if include_stream_options {
            body["stream_options"] = json!({ "include_usage": true });
        }
        if let Some(t) = tools {
            if !t.is_empty() {
                body["tools"] = Value::Array(t.to_vec());
                body["tool_choice"] = json!("auto");
            }
        }
        body
    };

    let send_once = |include_stream_options: bool| {
        let mut req = client
            .post(&endpoint)
            .timeout(Duration::from_secs(120))
            .json(&build_body(include_stream_options));
        let key = cfg.api_key.trim();
        if !key.is_empty() {
            req = req.bearer_auth(key);
        }
        req.send()
    };

    let mut resp = send_once(true)
        .await
        .map_err(|e| AppError::upstream(format!("AI 接口请求失败：{e}")))?;

    if resp.status() == reqwest::StatusCode::BAD_REQUEST {
        let err_text = resp.text().await.unwrap_or_default();
        let low = err_text.to_ascii_lowercase();
        if low.contains("stream_options") || low.contains("include_usage") {
            resp = send_once(false)
                .await
                .map_err(|e| AppError::upstream(format!("AI 接口请求失败：{e}")))?;
        } else {
            let preview = truncate_str(err_text.trim(), 240);
            if has_images
                && (low.contains("image")
                    || low.contains("vision")
                    || low.contains("multimodal")
                    || low.contains("unknown variant")
                    || low.contains("content")
                    || low.contains("unsupported"))
            {
                return Err(AppError::new(
                    "VISION_UNSUPPORTED",
                    format!(
                        "当前模型（{}）不支持图片输入，请点击右上角「⚙ API 设置」切换到支持视觉的模型（如 Gemini 2.5 / GPT-4o / Claude / Qwen-VL）后重试。原始错误：{}",
                        cfg.model, preview
                    ),
                    400,
                ));
            }
            return Err(AppError::new(
                "UPSTREAM_ERROR",
                format!("AI 接口返回 HTTP 400：{}", preview),
                400,
            ));
        }
    }

    let status = resp.status();
    let content_type = resp
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_ascii_lowercase();

    if !status.is_success() {
        let text = resp.text().await.unwrap_or_default();
        let preview = truncate_str(text.trim(), 240);
        let low = text.to_ascii_lowercase();
        if has_images
            && status == reqwest::StatusCode::BAD_REQUEST
            && (low.contains("image")
                || low.contains("vision")
                || low.contains("multimodal")
                || low.contains("unknown variant")
                || low.contains("unsupported"))
        {
            return Err(AppError::new(
                "VISION_UNSUPPORTED",
                format!(
                    "当前模型（{}）不支持图片输入，请点击右上角「⚙ API 设置」切换到支持视觉的模型（如 Gemini 2.5 / GPT-4o / Claude / Qwen-VL）后重试。原始错误：{}",
                    cfg.model, preview
                ),
                400,
            ));
        }
        return Err(AppError::new(
            if status == reqwest::StatusCode::TOO_MANY_REQUESTS {
                "RATE_LIMITED"
            } else {
                "UPSTREAM_ERROR"
            },
            format!("AI 接口返回 HTTP {}：{}", status.as_u16(), preview),
            status.as_u16(),
        ));
    }

    // Fallback if a provider ignores stream:true and replies with plain application/json.
    if content_type.contains("application/json") {
        let text = resp
            .text()
            .await
            .map_err(|e| AppError::upstream(format!("读取 AI 响应失败：{e}")))?;
        let val = serde_json::from_str::<Value>(&text)
            .map_err(|e| AppError::upstream(format!("解析 AI 响应 JSON 失败：{e}")))?;
        let usage = extract_usage_from_value(&val);
        let msg = val
            .pointer("/choices/0/message")
            .cloned()
            .ok_or_else(|| AppError::upstream("AI 响应缺少 choices[0].message"))?;
        let mut thinking = String::new();
        let mut content = String::new();
        if let Some(rc) = msg.get("reasoning_content").and_then(|v| v.as_str()) {
            if !rc.is_empty() {
                thinking.push_str(rc);
                on_thinking(rc);
            }
        }
        if let Some(c) = msg.get("content").and_then(|v| v.as_str()) {
            let mut splitter = ThinkTagSplitter::new();
            splitter.push(
                c,
                |t| {
                    thinking.push_str(t);
                    on_thinking(t);
                },
                |s| {
                    content.push_str(s);
                    on_content(s);
                },
            );
            splitter.flush(
                |t| {
                    thinking.push_str(t);
                    on_thinking(t);
                },
                |s| {
                    content.push_str(s);
                    on_content(s);
                },
            );
        }
        let tool_calls = msg
            .get("tool_calls")
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default();
        return Ok(StreamedLlmTurn {
            thinking,
            content,
            tool_calls,
            usage,
        });
    }

    let mut thinking = String::new();
    let mut content = String::new();
    let mut splitter = ThinkTagSplitter::new();
    let mut tc_acc: BTreeMap<usize, (String, String, String)> = BTreeMap::new();
    let mut usage = TurnUsage::default();
    let mut buf = String::new();
    let mut byte_stream = resp.bytes_stream();

    while let Some(chunk_res) = byte_stream.next().await {
        let bytes = chunk_res.map_err(|e| AppError::upstream(format!("AI 流读取失败：{e}")))?;
        buf.push_str(&String::from_utf8_lossy(&bytes));
        while let Some(nl) = buf.find('\n') {
            let line = buf[..nl].trim().to_string();
            buf.drain(..=nl);
            if line.is_empty() || line.starts_with(':') {
                continue;
            }
            let Some(data) = line.strip_prefix("data:").map(str::trim) else {
                continue;
            };
            if data == "[DONE]" {
                continue;
            }
            let Ok(v) = serde_json::from_str::<Value>(data) else {
                continue;
            };
            // Parse usage even on final chunk where choices is empty!
            let frame_usage = extract_usage_from_value(&v);
            if frame_usage.has_usage || frame_usage.has_reasoning_exact {
                usage = frame_usage;
            }
            let Some(delta) = v.pointer("/choices/0/delta") else {
                continue;
            };
            if let Some(rc) = delta
                .get("reasoning_content")
                .or_else(|| delta.get("reasoning"))
                .and_then(|x| x.as_str())
            {
                if !rc.is_empty() {
                    thinking.push_str(rc);
                    on_thinking(rc);
                }
            }
            if let Some(c) = delta.get("content").and_then(|x| x.as_str()) {
                if !c.is_empty() {
                    splitter.push(
                        c,
                        |t| {
                            thinking.push_str(t);
                            on_thinking(t);
                        },
                        |s| {
                            content.push_str(s);
                            on_content(s);
                        },
                    );
                }
            }
            if let Some(tcs) = delta.get("tool_calls").and_then(|x| x.as_array()) {
                for tc in tcs {
                    let idx = tc.get("index").and_then(|x| x.as_u64()).unwrap_or(0) as usize;
                    let entry = tc_acc
                        .entry(idx)
                        .or_insert_with(|| (String::new(), String::new(), String::new()));
                    if let Some(id) = tc.get("id").and_then(|x| x.as_str()) {
                        if !id.is_empty() {
                            entry.0 = id.to_string();
                        }
                    }
                    if let Some(name) = tc.pointer("/function/name").and_then(|x| x.as_str()) {
                        entry.1.push_str(name);
                    }
                    if let Some(args) = tc.pointer("/function/arguments").and_then(|x| x.as_str()) {
                        entry.2.push_str(args);
                    }
                }
            }
        }
    }

    splitter.flush(
        |t| {
            thinking.push_str(t);
            on_thinking(t);
        },
        |s| {
            content.push_str(s);
            on_content(s);
        },
    );

    let tool_calls: Vec<Value> = tc_acc
        .into_iter()
        .filter(|(_, (_, name, _))| !name.is_empty())
        .map(|(idx, (id, name, arguments))| {
            let call_id = if id.is_empty() {
                format!("call_{idx}")
            } else {
                id
            };
            json!({
                "id": call_id,
                "type": "function",
                "function": {
                    "name": name,
                    "arguments": if arguments.is_empty() { "{}".to_string() } else { arguments },
                }
            })
        })
        .collect();

    Ok(StreamedLlmTurn {
        thinking,
        content,
        tool_calls,
        usage,
    })
}

async fn connect_mcp(state: &AppState) -> Result<UnityMcpClient, AppError> {
    let plan = unity_endpoint_plan(&state.db);
    let mut mcp = UnityMcpClient::new(plan.urls, 15_000);
    mcp.connect().await?;
    Ok(mcp)
}

async fn execute_agent_tool(
    state: &AppState,
    cfg: &AgentConfig,
    tool_name: &str,
    args: &Value,
    ctx_project_path: Option<&str>,
    locale: &str,
) -> ExtraToolOutcome {
    if let Some(outcome) = agent_modding_tools::execute_extra_tool(
        state,
        cfg.allow_unity_write,
        tool_name,
        args,
        ctx_project_path,
        locale,
        connect_mcp(state),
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
        vision_data_url: None,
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
            let mut mcp = match connect_mcp(state).await {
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
            let target_project_path = if let Some(pp) = ctx_project_path.filter(|s| !s.trim().is_empty()) {
                pp.to_string()
            } else {
                match mcp.editor_info().await {
                    Ok(info) if !info.project_path.trim().is_empty() => info.project_path,
                    _ => {
                        let msg = match locale {
                            "en-US" => "Blocked execution: no active Unity project detected; open a Unity project first",
                            "ja-JP" => "実行をブロック：アクティブな Unity プロジェクトが検出されません。先にプロジェクトを開いてください",
                            _ => "已拦截执行：未检测到当前打开的 Unity 工程，请先打开目标工程",
                        };
                        return (false, msg.to_string(), json!({ "error": "NO_UNITY_PROJECT" }));
                    }
                }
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

async fn list_skills_handler(State(state): State<AppState>) -> ApiResult<Json<Value>> {
    let skills = agent_skills::list_skills(&state.data_dir);
    Ok(Json(json!({ "skills": skills })))
}

async fn save_skill_handler(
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

async fn delete_skill_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> ApiResult<Json<Value>> {
    agent_skills::delete_custom_skill(&state.data_dir, &id)?;
    Ok(Json(json!({ "ok": true })))
}

async fn get_attachment_handler(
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
    let bytes = std::fs::read(&path)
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

fn record_usage_log(
    conn: &Connection,
    thread_id: Option<i64>,
    cfg: &AgentConfig,
    prompt_tokens: u64,
    completion_tokens: u64,
    reasoning_tokens: u64,
    cached_tokens: u64,
) {
    if prompt_tokens == 0 && completion_tokens == 0 && reasoning_tokens == 0 {
        return;
    }
    let _ = conn.execute(
        "INSERT INTO agent_usage_logs(thread_id, provider, model, prompt_tokens, completion_tokens, reasoning_tokens, cached_tokens, created_at) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        params![
            thread_id,
            cfg.provider,
            cfg.model,
            prompt_tokens as i64,
            completion_tokens as i64,
            reasoning_tokens as i64,
            cached_tokens as i64,
            now_iso(),
        ],
    );
}

fn query_usage_totals(conn: &Connection, since_prefix: Option<&str>) -> Value {
    let row: (i64, i64, i64, i64, i64) = if let Some(prefix) = since_prefix {
        conn.query_row(
            "SELECT COALESCE(SUM(prompt_tokens),0), COALESCE(SUM(completion_tokens),0), \
             COALESCE(SUM(reasoning_tokens),0), COALESCE(SUM(cached_tokens),0), COUNT(*) \
             FROM agent_usage_logs WHERE created_at >= ?1",
            [prefix],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
        )
        .unwrap_or((0, 0, 0, 0, 0))
    } else {
        conn.query_row(
            "SELECT COALESCE(SUM(prompt_tokens),0), COALESCE(SUM(completion_tokens),0), \
             COALESCE(SUM(reasoning_tokens),0), COALESCE(SUM(cached_tokens),0), COUNT(*) \
             FROM agent_usage_logs",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
        )
        .unwrap_or((0, 0, 0, 0, 0))
    };
    json!({
        "promptTokens": row.0,
        "completionTokens": row.1,
        "reasoningTokens": row.2,
        "cachedTokens": row.3,
        "requests": row.4,
    })
}

fn origin_of(api_base: &str) -> Option<String> {
    let parsed = url::Url::parse(api_base.trim()).ok()?;
    let host = parsed.host_str()?;
    let mut origin = format!("{}://{host}", parsed.scheme());
    if let Some(port) = parsed.port() {
        origin.push_str(&format!(":{port}"));
    }
    Some(origin)
}

async fn query_provider_balance(client: &reqwest::Client, cfg: &AgentConfig) -> Value {
    let now = now_iso();
    let provider = cfg.provider.to_ascii_lowercase();
    let key = cfg.api_key.trim();
    if !cfg.is_ready() {
        return json!({
            "supported": false,
            "note": "尚未配置 AI API",
            "checkedAt": now,
        });
    }
    let origin = origin_of(&cfg.api_base).unwrap_or_default();

    match provider.as_str() {
        "deepseek" => {
            if key.is_empty() {
                return json!({ "supported": true, "available": false, "error": "未填写 DeepSeek API Key", "checkedAt": now });
            }
            let url = if origin.is_empty() {
                "https://api.deepseek.com/user/balance".to_string()
            } else {
                format!("{origin}/user/balance")
            };
            match client
                .get(&url)
                .bearer_auth(key)
                .timeout(Duration::from_secs(10))
                .send()
                .await
            {
                Ok(resp) if resp.status().is_success() => {
                    let v: Value = resp.json().await.unwrap_or(Value::Null);
                    let avail = v.get("is_available").and_then(|x| x.as_bool()).unwrap_or(true);
                    let info = v
                        .get("balance_infos")
                        .and_then(|x| x.as_array())
                        .and_then(|arr| {
                            arr.iter()
                                .find(|i| i.get("currency").and_then(|c| c.as_str()) == Some("CNY"))
                                .or_else(|| arr.first())
                        });
                    if let Some(b) = info {
                        json!({
                            "supported": true,
                            "available": avail,
                            "currency": b.get("currency").and_then(|x| x.as_str()).unwrap_or("CNY"),
                            "totalBalance": b.get("total_balance").and_then(|x| x.as_str()).unwrap_or("0"),
                            "grantedBalance": b.get("granted_balance").and_then(|x| x.as_str()),
                            "toppedUpBalance": b.get("topped_up_balance").and_then(|x| x.as_str()),
                            "checkedAt": now,
                        })
                    } else {
                        json!({ "supported": true, "available": avail, "note": "余额信息为空", "checkedAt": now })
                    }
                }
                Ok(resp) => json!({
                    "supported": true,
                    "available": false,
                    "error": format!("余额接口返回 HTTP {}", resp.status().as_u16()),
                    "checkedAt": now,
                }),
                Err(e) => json!({
                    "supported": true,
                    "available": false,
                    "error": format!("查询余额失败：{e}"),
                    "checkedAt": now,
                }),
            }
        }
        "siliconflow" => {
            if key.is_empty() {
                return json!({ "supported": true, "available": false, "error": "未填写硅基流动 API Key", "checkedAt": now });
            }
            let url = if origin.is_empty() {
                "https://api.siliconflow.cn/v1/user/info".to_string()
            } else {
                format!("{origin}/v1/user/info")
            };
            match client
                .get(&url)
                .bearer_auth(key)
                .timeout(Duration::from_secs(10))
                .send()
                .await
            {
                Ok(resp) if resp.status().is_success() => {
                    let v: Value = resp.json().await.unwrap_or(Value::Null);
                    let total = v
                        .pointer("/data/totalBalance")
                        .or_else(|| v.pointer("/data/balance"))
                        .and_then(|x| x.as_str().map(|s| s.to_string()).or_else(|| x.as_f64().map(|n| format!("{n:.2}"))))
                        .unwrap_or_else(|| "0".to_string());
                    let granted = v
                        .pointer("/data/balance")
                        .and_then(|x| x.as_str().map(|s| s.to_string()).or_else(|| x.as_f64().map(|n| format!("{n:.2}"))));
                    let topped = v
                        .pointer("/data/chargeBalance")
                        .and_then(|x| x.as_str().map(|s| s.to_string()).or_else(|| x.as_f64().map(|n| format!("{n:.2}"))));
                    json!({
                        "supported": true,
                        "available": true,
                        "currency": "CNY",
                        "totalBalance": total,
                        "grantedBalance": granted,
                        "toppedUpBalance": topped,
                        "checkedAt": now,
                    })
                }
                Ok(resp) => json!({
                    "supported": true,
                    "available": false,
                    "error": format!("余额接口返回 HTTP {}", resp.status().as_u16()),
                    "checkedAt": now,
                }),
                Err(e) => json!({
                    "supported": true,
                    "available": false,
                    "error": format!("查询余额失败：{e}"),
                    "checkedAt": now,
                }),
            }
        }
        "openrouter" => {
            if key.is_empty() {
                return json!({ "supported": true, "available": false, "error": "未填写 OpenRouter API Key", "checkedAt": now });
            }
            match client
                .get("https://openrouter.ai/api/v1/credits")
                .bearer_auth(key)
                .timeout(Duration::from_secs(10))
                .send()
                .await
            {
                Ok(resp) if resp.status().is_success() => {
                    let v: Value = resp.json().await.unwrap_or(Value::Null);
                    let total = v.pointer("/data/total_credits").and_then(|x| x.as_f64()).unwrap_or(0.0);
                    let used = v.pointer("/data/total_usage").and_then(|x| x.as_f64()).unwrap_or(0.0);
                    let remain = (total - used).max(0.0);
                    json!({
                        "supported": true,
                        "available": remain > 0.0,
                        "currency": "USD",
                        "totalBalance": format!("{remain:.4}"),
                        "note": format!("已用 ${used:.4} / 总额 ${total:.4}"),
                        "checkedAt": now,
                    })
                }
                Ok(resp) => json!({
                    "supported": true,
                    "available": false,
                    "error": format!("余额接口返回 HTTP {}", resp.status().as_u16()),
                    "checkedAt": now,
                }),
                Err(e) => json!({
                    "supported": true,
                    "available": false,
                    "error": format!("查询余额失败：{e}"),
                    "checkedAt": now,
                }),
            }
        }
        "moonshot" => {
            if key.is_empty() {
                return json!({ "supported": true, "available": false, "error": "未填写 Moonshot API Key", "checkedAt": now });
            }
            let url = if origin.is_empty() {
                "https://api.moonshot.cn/v1/users/me/balance".to_string()
            } else {
                format!("{origin}/v1/users/me/balance")
            };
            match client
                .get(&url)
                .bearer_auth(key)
                .timeout(Duration::from_secs(10))
                .send()
                .await
            {
                Ok(resp) if resp.status().is_success() => {
                    let v: Value = resp.json().await.unwrap_or(Value::Null);
                    let avail_bal = v
                        .pointer("/data/available_balance")
                        .and_then(|x| x.as_f64().map(|n| format!("{n:.2}")).or_else(|| x.as_str().map(|s| s.to_string())))
                        .unwrap_or_else(|| "0".to_string());
                    let cash = v
                        .pointer("/data/cash_balance")
                        .and_then(|x| x.as_f64().map(|n| format!("{n:.2}")));
                    let voucher = v
                        .pointer("/data/voucher_balance")
                        .and_then(|x| x.as_f64().map(|n| format!("{n:.2}")));
                    json!({
                        "supported": true,
                        "available": true,
                        "currency": "CNY",
                        "totalBalance": avail_bal,
                        "toppedUpBalance": cash,
                        "grantedBalance": voucher,
                        "checkedAt": now,
                    })
                }
                Ok(resp) => json!({
                    "supported": true,
                    "available": false,
                    "error": format!("余额接口返回 HTTP {}", resp.status().as_u16()),
                    "checkedAt": now,
                }),
                Err(e) => json!({
                    "supported": true,
                    "available": false,
                    "error": format!("查询余额失败：{e}"),
                    "checkedAt": now,
                }),
            }
        }
        "custom" => {
            if key.is_empty() || origin.is_empty() || origin.contains("127.0.0.1") || origin.contains("localhost") {
                return json!({
                    "supported": false,
                    "note": "当前自定义接口未提供标准余额查询，已显示本地 Token 统计",
                    "checkedAt": now,
                });
            }
            // Best-effort OneAPI / NewAPI compatible billing probe
            let sub_url = format!("{origin}/v1/dashboard/billing/subscription");
            let sub_res = client
                .get(&sub_url)
                .bearer_auth(key)
                .timeout(Duration::from_secs(6))
                .send()
                .await;
            if let Ok(resp) = sub_res {
                if resp.status().is_success() {
                    if let Ok(sub_val) = resp.json::<Value>().await {
                        if let Some(limit) = sub_val.get("hard_limit_usd").and_then(|x| x.as_f64()) {
                            let usage_url = format!("{origin}/v1/dashboard/billing/usage");
                            let used_usd = match client
                                .get(&usage_url)
                                .bearer_auth(key)
                                .timeout(Duration::from_secs(6))
                                .send()
                                .await
                            {
                                Ok(ur) if ur.status().is_success() => ur
                                    .json::<Value>()
                                    .await
                                    .ok()
                                    .and_then(|uv| uv.get("total_usage").and_then(|x| x.as_f64()))
                                    .map(|cents| cents / 100.0)
                                    .unwrap_or(0.0),
                                _ => 0.0,
                            };
                            let remain = (limit - used_usd).max(0.0);
                            return json!({
                                "supported": true,
                                "available": remain > 0.0,
                                "currency": "USD",
                                "totalBalance": format!("{remain:.2}"),
                                "note": format!("已用 ${used_usd:.2} / 总额 ${limit:.2}"),
                                "checkedAt": now,
                            });
                        }
                    }
                }
            }
            json!({
                "supported": false,
                "note": "当前自定义接口未开放余额接口，已显示本地 Token 统计",
                "checkedAt": now,
            })
        }
        "ollama" => json!({
            "supported": false,
            "note": "本地 Ollama 免费运行，无云端额度消耗",
            "checkedAt": now,
        }),
        _ => json!({
            "supported": false,
            "note": "该厂商不提供 API Key 余额查询，已显示本地 Token 统计",
            "checkedAt": now,
        }),
    }
}

async fn get_quota_handler(
    State(state): State<AppState>,
    Query(q): Query<HashMap<String, String>>,
) -> ApiResult<Json<Value>> {
    let thread_id = q.get("threadId").and_then(|s| s.parse::<i64>().ok());
    let refresh_balance = q
        .get("refreshBalance")
        .map(|s| s == "1" || s.eq_ignore_ascii_case("true"))
        .unwrap_or(true);

    let (cfg, today, all_time, thread_stats) = {
        let conn = state.db.conn()?;
        let cfg = load_agent_config(&conn);
        let today_prefix = format!("{}T00:00:00", chrono::Local::now().format("%Y-%m-%d"));
        let today = query_usage_totals(&conn, Some(&today_prefix));
        let all_time = query_usage_totals(&conn, None);
        let t_stats = thread_id.and_then(|tid| {
            conn.query_row(
                "SELECT id, COALESCE(last_prompt_tokens,0), COALESCE(total_prompt_tokens,0), \
                 COALESCE(total_completion_tokens,0), COALESCE(total_reasoning_tokens,0), \
                 COALESCE(compacted_before_id,0), context_summary \
                 FROM agent_threads WHERE id = ?1",
                [tid],
                |r| {
                    let summary: Option<String> = r.get(6)?;
                    let has_summary = summary.as_deref().map(|s| !s.trim().is_empty()).unwrap_or(false);
                    Ok(json!({
                        "id": r.get::<_, i64>(0)?,
                        "lastPromptTokens": r.get::<_, i64>(1)?,
                        "totalPromptTokens": r.get::<_, i64>(2)?,
                        "totalCompletionTokens": r.get::<_, i64>(3)?,
                        "totalReasoningTokens": r.get::<_, i64>(4)?,
                        "compactedBeforeId": r.get::<_, i64>(5)?,
                        "hasSummary": has_summary,
                        "contextSummary": summary,
                    }))
                },
            )
            .ok()
        });
        (cfg, today, all_time, t_stats)
    };

    let balance = if refresh_balance {
        let client = state.booth.client();
        query_provider_balance(&client, &cfg).await
    } else {
        json!({ "supported": false, "note": "点击刷新可查询实时余额" })
    };

    Ok(Json(json!({
        "provider": cfg.provider,
        "model": cfg.model,
        "balance": balance,
        "today": today,
        "allTime": all_time,
        "thread": thread_stats,
    })))
}

async fn call_llm_simple(
    client: &reqwest::Client,
    cfg: &AgentConfig,
    messages: &[Value],
    max_tokens: u32,
    timeout_secs: u64,
) -> Result<(String, TurnUsage), AppError> {
    let endpoint = build_openai_endpoint(&cfg.api_base);
    let body = json!({
        "model": cfg.model,
        "messages": messages,
        "temperature": 0.2,
        "max_tokens": max_tokens,
    });
    let mut req = client
        .post(&endpoint)
        .timeout(Duration::from_secs(timeout_secs))
        .json(&body);
    let key = cfg.api_key.trim();
    if !key.is_empty() {
        req = req.bearer_auth(key);
    }
    let resp = req
        .send()
        .await
        .map_err(|e| AppError::upstream(format!("AI 请求失败：{e}")))?;
    let status = resp.status();
    let text = resp
        .text()
        .await
        .map_err(|e| AppError::upstream(format!("读取 AI 响应失败：{e}")))?;
    if !status.is_success() {
        return Err(AppError::upstream(format!(
            "AI 接口返回 HTTP {}：{}",
            status.as_u16(),
            truncate_str(text.trim(), 200)
        )));
    }
    let val = serde_json::from_str::<Value>(&text)
        .map_err(|e| AppError::upstream(format!("解析 AI 响应 JSON 失败：{e}")))?;
    let usage = extract_usage_from_value(&val);
    let raw_content = val
        .pointer("/choices/0/message/content")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    // Strip any <think>...</think> wrapper if a reasoning model emits inline tags
    let mut clean = String::new();
    let mut splitter = ThinkTagSplitter::new();
    splitter.push(&raw_content, |_| {}, |s| clean.push_str(s));
    splitter.flush(|_| {}, |s| clean.push_str(s));
    Ok((clean.trim().to_string(), usage))
}

async fn generate_short_title(
    client: &reqwest::Client,
    cfg: &AgentConfig,
    user_text: &str,
    assistant_reply: &str,
    locale: &str,
) -> Option<String> {
    let (sys_prompt, user_prompt, max_len) = match locale {
        "en-US" => (
            "You generate short conversation titles. Output only the concise English title itself.",
            format!(
                "Based on this Unity/VRChat modding exchange, write a concise English title (3-7 words, no quotes, no trailing punctuation, no numbering, output only the title):\n\nUser: {}\n\nAssistant summary: {}",
                truncate_str(user_text, 240),
                truncate_str(assistant_reply, 360)
            ),
            48,
        ),
        "ja-JP" => (
            "会話タイトル生成アシスタントです。短い日本語タイトルのみを出力してください。",
            format!(
                "以下の Unity/VRChat 改変の会話から、簡潔な日本語タイトル（6〜16文字、引用符・句点・番号なし、タイトル本文のみ）を作成してください：\n\nユーザー：{}\n\nアシスタント要約：{}",
                truncate_str(user_text, 240),
                truncate_str(assistant_reply, 360)
            ),
            24,
        ),
        _ => (
            "你是对话标题生成助手，只输出简短中文标题本身。",
            format!(
                "请根据下面这轮 Unity/VRChat 改模对话，提炼一个简洁的中文主题标题（6~14字，不要引号、不要句号、不要编号、直接输出标题本身）：\n\n用户：{}\n\n助手摘要：{}",
                truncate_str(user_text, 240),
                truncate_str(assistant_reply, 360)
            ),
            24,
        ),
    };
    let msgs = vec![
        json!({ "role": "system", "content": sys_prompt }),
        json!({ "role": "user", "content": user_prompt }),
    ];
    let (raw, _) = call_llm_simple(client, cfg, &msgs, 48, 12).await.ok()?;
    let first_line = raw
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("");
    let cleaned = first_line
        .trim_matches(|c: char| {
            matches!(
                c,
                '"' | '\'' | '“' | '”' | '‘' | '’' | '《' | '》' | '「' | '」' | '。' | '.' | ':' | '：' | '-' | '*' | '#'
            )
        })
        .trim();
    if cleaned.chars().count() < 2 {
        return None;
    }
    Some(truncate_str(cleaned, max_len))
}

async fn compact_thread_handler(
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

    let (cfg, locale, prev_summary, prev_compacted_id, uncompacted) = {
        let conn = state.db.conn()?;
        let cfg = load_agent_config(&conn);
        let locale = resolve_agent_locale(&conn, req_locale);
        if !cfg.is_ready() {
            return Err(ApiError(AppError::invalid("尚未配置 AI 模型 API，无法执行上下文压缩")));
        }
        let row: Option<(Option<String>, i64)> = conn
            .query_row(
                "SELECT context_summary, COALESCE(compacted_before_id, 0) FROM agent_threads WHERE id = ?1",
                [thread_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        let Some((prev_sum, prev_cid)) = row else {
            return Err(ApiError(AppError::not_found("对话不存在")));
        };
        let mut stmt = conn.prepare(
            "SELECT id, role, content FROM agent_messages WHERE thread_id = ?1 AND id > ?2 ORDER BY id ASC",
        )?;
        let rows: Vec<(i64, String, String)> = stmt
            .query_map(params![thread_id, prev_cid], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?))
            })?
            .filter_map(|r| r.ok())
            .collect();
        (cfg, locale, prev_sum.unwrap_or_default(), prev_cid, rows)
    };

    if uncompacted.len() < 2 {
        return Err(ApiError(AppError::invalid(
            "当前未压缩的消息少于 2 条，暂无需压缩",
        )));
    }

    let split_idx = if !compact_all && uncompacted.len() >= 4 {
        uncompacted.len() - 2
    } else {
        uncompacted.len()
    };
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
    for (_, role, content) in to_compact {
        let who = if role == "user" { user_lbl } else { asst_lbl };
        transcript.push_str(&format!("{who}: {}\n\n", truncate_str(content, 1600)));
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
        return Err(ApiError(AppError::upstream("上下文压缩返回了空摘要")));
    }

    let mut est_after = estimate_tokens(&summary) + 600;
    for (_, _, c) in kept {
        est_after += estimate_tokens(c);
    }

    let updated_thread = {
        let conn = state.db.conn()?;
        let now = now_iso();
        conn.execute(
            "UPDATE agent_threads SET context_summary = ?1, compacted_before_id = ?2, \
             last_prompt_tokens = ?3, total_prompt_tokens = COALESCE(total_prompt_tokens,0) + ?4, \
             total_completion_tokens = COALESCE(total_completion_tokens,0) + ?5, \
             updated_at = ?6 WHERE id = ?7",
            params![
                summary,
                new_compacted_before_id,
                est_after as i64,
                usage.prompt_tokens as i64,
                usage.completion_tokens as i64,
                now,
                thread_id,
            ],
        )?;
        record_usage_log(
            &conn,
            Some(thread_id),
            &cfg,
            usage.prompt_tokens,
            usage.completion_tokens,
            usage.reasoning_tokens,
            usage.cached_tokens,
        );
        thread_json(&conn, thread_id)?.ok_or_else(|| AppError::not_found("对话不存在"))?
    };

    Ok(Json(json!({
        "ok": true,
        "thread": updated_thread,
        "compactedCount": to_compact.len(),
        "summary": summary,
        "estimatedTokensAfter": est_after,
    })))
}

fn build_attached_items_context(conn: &Connection, item_ids: &[i64]) -> String {
    let mut blocks = Vec::new();
    for &iid in item_ids {
        let row: Option<(String, String, String, String, String, String)> = conn
            .query_row(
                "SELECT COALESCE(i.title,''), COALESCE(i.title_zh,''), COALESCE(i.shop_name,''), \
                 COALESCE(i.source_url,''), COALESCE(c.name,''), COALESCE(i.description,'') \
                 FROM items i LEFT JOIN categories c ON c.id = i.cat_id WHERE i.id = ?1",
                [iid],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?)),
            )
            .ok();
        let Some((title, title_zh, shop, url, cat, desc)) = row else {
            continue;
        };
        let mut files = Vec::new();
        if let Ok(mut stmt) = conn.prepare(
            "SELECT path, kind FROM assets WHERE item_id = ?1 ORDER BY id ASC LIMIT 8",
        ) {
            if let Ok(iter) = stmt.query_map([iid], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
            }) {
                for f in iter.flatten() {
                    files.push(format!("{} ({})", base_name(&f.0), f.1));
                }
            }
        }
        let mut b = format!("- 素材 #{iid}：《{title}》");
        if !title_zh.trim().is_empty() && title_zh.trim() != title.trim() {
            b.push_str(&format!("（中文译名：{title_zh}）"));
        }
        if !cat.trim().is_empty() {
            b.push_str(&format!(" | 分类：{cat}"));
        }
        if !shop.trim().is_empty() {
            b.push_str(&format!(" | 店铺：{shop}"));
        }
        if !url.trim().is_empty() {
            b.push_str(&format!(" | 链接：{url}"));
        }
        if !files.is_empty() {
            b.push_str(&format!("\n  本地文件：{}", files.join("、")));
        }
        if !desc.trim().is_empty() {
            b.push_str(&format!("\n  商品说明摘录：{}", truncate_str(desc.trim(), 700)));
        }
        blocks.push(b);
    }
    if blocks.is_empty() {
        String::new()
    } else {
        format!("\n\n【用户本次拖入附带的素材】\n{}", blocks.join("\n"))
    }
}

async fn chat_in_thread(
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

fn sse_json(event_name: &str, payload: &Value) -> Result<Event, Infallible> {
    Ok(Event::default()
        .event(event_name)
        .data(payload.to_string()))
}

async fn chat_in_thread_stream(
    State(state): State<AppState>,
    Path(thread_id): Path<i64>,
    Json(body): Json<Value>,
) -> Result<Sse<impl futures_util::Stream<Item = Result<Event, Infallible>>>, ApiError> {
    let regenerate = body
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

    // Process attachments: persist pasted images to disk, keep dataUrls for this LLM turn, collect itemIds.
    let mut stored_attachments: Vec<Value> = Vec::new();
    let mut turn_image_data_urls: Vec<String> = Vec::new();
    let mut attached_item_ids: Vec<i64> = Vec::new();
    if !regenerate {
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
                let (filename, mime) = save_data_url_image(&state.data_dir, data_url)?;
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
    }

    let ctx = body.get("context");
    let req_locale = body.get("locale").and_then(|v| v.as_str());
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
        title_locked,
        prior_assistant_count,
        context_summary,
        history_msgs,
        user_msg_id,
        user_msg_at,
        initial_thread,
        selected_item_hint,
        attached_items_context,
    ) = {
        let conn = state.db.conn()?;
        let cfg = load_agent_config(&conn);
        let locale = resolve_agent_locale(&conn, req_locale);
        if !cfg.is_ready() {
            return Err(ApiError(AppError::invalid(
                "尚未配置 AI 模型 API：请前往「设置 → AI 模型与多厂商 API」选择厂商并填写 API Key。",
            )));
        }
        let thread_row: Option<(String, String, i64, Option<String>, i64)> = conn
            .query_row(
                "SELECT project_name, title, COALESCE(title_locked, 0), context_summary, COALESCE(compacted_before_id, 0) \
                 FROM agent_threads WHERE id = ?1",
                [thread_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
            )
            .optional()?;
        let Some((proj_name, cur_title, t_locked, ctx_summary, compacted_before_id)) = thread_row else {
            return Err(ApiError(AppError::not_found("对话不存在")));
        };

        let (uid, u_created, hist) = if regenerate {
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
                return Err(ApiError(AppError::invalid("上一条提问已被压缩归档，请发送新消息继续对话")));
            }
            // Note: Do NOT delete prior assistant messages here; delete them atomically right before
            // inserting the newly generated reply so failures/aborts never destroy the old answer.
            user_text = last_content;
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
                                    .unwrap_or("image/png");
                                let fpath = state.data_dir.join("agent-attachments").join(fname);
                                if let Ok(bytes) = std::fs::read(&fpath) {
                                    turn_image_data_urls.push(format!(
                                        "data:{mime};base64,{}",
                                        base64_encode(&bytes)
                                    ));
                                }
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
            (last_uid, last_at, h)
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
            (new_uid, now, h)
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
            hist,
            uid,
            u_created,
            th,
            item_hint,
            attached_ctx,
        )
    };
    let has_images = !turn_image_data_urls.is_empty();

    let (tx, rx) = tokio::sync::mpsc::channel::<Result<Event, Infallible>>(128);

    tokio::spawn(async move {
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
        if tx
            .send(sse_json(
                "start",
                &json!({ "thread": initial_thread, "userMessage": user_msg_json }),
            ))
            .await
            .is_err()
        {
            return;
        }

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
        let system_prompt = agent_modding_tools::build_agent_system_prompt(
            &state.data_dir,
            &SystemPromptContext {
                allow_unity_write: cfg.allow_unity_write,
                custom_instructions: &cfg.custom_instructions,
                thread_proj_name: &thread_proj_name,
                project_path: ctx_project_path.as_deref(),
                avatar_name: ctx_avatar.as_deref(),
                selected_item_hint: selected_item_hint.as_deref(),
                locale,
                locale_rule: locale_prompt_rule(locale),
                pinned_skill_ids: &skill_ids,
                auto_skill_ids: &auto_skill_ids,
                context_summary: &context_summary,
            },
        );

        let mut llm_messages: Vec<Value> = Vec::with_capacity(history_msgs.len() + 2);
        llm_messages.push(json!({ "role": "system", "content": system_prompt }));
        for (r, c, att_raw) in history_msgs {
            if r == "user" || r == "assistant" {
                let mut msg_txt = truncate_str(&c, 2500);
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

        let client = state.booth.client();
        let tools = agent_tool_definitions(cfg.allow_unity_write);
        let mut tool_log: Vec<Value> = Vec::new();
        let mut thinking_all = String::new();
        let mut final_reply = String::new();
        let mut use_tools = true;
        let mut step_seq = 0usize;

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
        for round in 0..10 {
            if tx.is_closed() {
                return;
            }
            step_seq += 1;
            let llm_step_id = format!("llm-{step_seq}");
            let llm_label = if round == 0 {
                format!("第 {} 步 · 分析问题与规划思路", round + 1)
            } else {
                format!("第 {} 步 · 汇总工具结果并推理", round + 1)
            };
            let _ = tx
                .send(sse_json(
                    "step",
                    &json!({
                        "id": llm_step_id,
                        "kind": "llm",
                        "label": llm_label,
                        "status": "running",
                    }),
                ))
                .await;

            let round_start = Instant::now();
            let tx_think = tx.clone();
            let tx_content = tx.clone();
            let mut need_think_sep = !thinking_all.is_empty();
            let call_res = call_llm_chat_stream(
                &client,
                &cfg,
                &llm_messages,
                if use_tools { Some(&tools) } else { None },
                has_images || round_has_tool_images,
                |t| {
                    if need_think_sep && !t.trim().is_empty() {
                        need_think_sep = false;
                        let _ = tx_think.try_send(sse_json("thinking", &json!({ "delta": "\n\n" })));
                    }
                    let _ = tx_think.try_send(sse_json("thinking", &json!({ "delta": t })));
                },
                |c| {
                    let _ = tx_content.try_send(sse_json("content", &json!({ "delta": c })));
                },
            )
            .await;

            let turn = match call_res {
                Ok(v) => v,
                Err(e) if round_has_tool_images && !has_images && e.code == "VISION_UNSUPPORTED" => {
                    // Graceful fallback for text-only models after capture_unity_viewport:
                    // strip tool-captured image_url parts and retry as text-only so the user still sees the thumbnail.
                    round_has_tool_images = false;
                    for msg in &mut llm_messages {
                        if let Some(arr) = msg.get("content").and_then(|v| v.as_array()) {
                            let text_only: Vec<String> = arr
                                .iter()
                                .filter_map(|p| p.get("text").and_then(|t| t.as_str()).map(String::from))
                                .collect();
                            if !text_only.is_empty() {
                                msg["content"] = json!(format!(
                                    "{} (注：当前模型不支持视觉输入，截图已展示给用户查看)",
                                    text_only.join("\n")
                                ));
                            }
                        }
                    }
                    let tx_t2 = tx.clone();
                    let tx_c2 = tx.clone();
                    match call_llm_chat_stream(
                        &client,
                        &cfg,
                        &llm_messages,
                        if use_tools { Some(&tools) } else { None },
                        false,
                        |t| {
                            let _ = tx_t2.try_send(sse_json("thinking", &json!({ "delta": t })));
                        },
                        |c| {
                            let _ = tx_c2.try_send(sse_json("content", &json!({ "delta": c })));
                        },
                    )
                    .await
                    {
                        Ok(v) => v,
                        Err(err2) => {
                            let _ = tx
                                .send(sse_json(
                                    "step",
                                    &json!({
                                        "id": llm_step_id,
                                        "kind": "llm",
                                        "label": llm_label,
                                        "status": "error",
                                        "summary": err2.message,
                                        "durationMs": round_start.elapsed().as_millis() as u64,
                                    }),
                                ))
                                .await;
                            let _ = tx
                                .send(sse_json("error", &json!({ "message": err2.message })))
                                .await;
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
                    let tx_t2 = tx.clone();
                    let tx_c2 = tx.clone();
                    match call_llm_chat_stream(
                        &client,
                        &cfg,
                        &llm_messages,
                        None,
                        has_images || round_has_tool_images,
                        |t| {
                            let _ = tx_t2.try_send(sse_json("thinking", &json!({ "delta": t })));
                        },
                        |c| {
                            let _ = tx_c2.try_send(sse_json("content", &json!({ "delta": c })));
                        },
                    )
                    .await
                    {
                        Ok(v) => v,
                        Err(err2) => {
                            let _ = tx
                                .send(sse_json(
                                    "step",
                                    &json!({
                                        "id": llm_step_id,
                                        "kind": "llm",
                                        "label": llm_label,
                                        "status": "error",
                                        "summary": err2.message,
                                        "durationMs": round_start.elapsed().as_millis() as u64,
                                    }),
                                ))
                                .await;
                            let _ = tx
                                .send(sse_json("error", &json!({ "message": err2.message })))
                                .await;
                            return;
                        }
                    }
                }
                Err(e) => {
                    let _ = tx
                        .send(sse_json(
                            "step",
                            &json!({
                                "id": llm_step_id,
                                "kind": "llm",
                                "label": llm_label,
                                "status": "error",
                                "summary": e.message,
                                "durationMs": round_start.elapsed().as_millis() as u64,
                            }),
                        ))
                        .await;
                    let _ = tx
                        .send(sse_json("error", &json!({ "message": e.message })))
                        .await;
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
            let _ = tx
                .send(sse_json(
                    "step",
                    &json!({
                        "id": llm_step_id,
                        "kind": "llm",
                        "label": llm_label,
                        "status": "done",
                        "summary": round_summary,
                        "durationMs": round_ms,
                    }),
                ))
                .await;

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
                let mut pending_vision_shots: Vec<(String, String)> = Vec::new();
                for tc in turn.tool_calls {
                    if tx.is_closed() {
                        return;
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

                    let _ = tx
                        .send(sse_json(
                            "step",
                            &json!({
                                "id": tool_step_id,
                                "kind": "tool",
                                "name": fn_name,
                                "label": label,
                                "args": parsed_args,
                                "status": "running",
                            }),
                        ))
                        .await;

                    // Auto-snapshot with Time Machine before the first Unity write tool in this turn
                    if cfg.allow_unity_write
                        && cfg.auto_snapshot
                        && !snapshot_taken_this_turn
                        && agent_modding_tools::is_unity_write_tool(&fn_name)
                    {
                        snapshot_taken_this_turn = true;
                        let snap_project_path = match ctx_project_path.clone() {
                            Some(p) if !p.trim().is_empty() => Some(p),
                            _ => match connect_mcp(&state).await {
                                Ok(mut m) => m.editor_info().await.ok().map(|i| i.project_path),
                                Err(_) => None,
                            },
                        };
                        if let Some(ref spp) = snap_project_path.filter(|s| !s.trim().is_empty()) {
                            step_seq += 1;
                            let snap_step_id = format!("tool-snap-{step_seq}");
                            let snap_label = match locale {
                                "en-US" => "Auto-create Time Machine safety snapshot",
                                "ja-JP" => "タイムマシン安全スナップショットを自動作成",
                                _ => "自动创建时间机器安全快照（防改炸）",
                            };
                            let _ = tx
                                .send(sse_json(
                                    "step",
                                    &json!({
                                        "id": snap_step_id,
                                        "kind": "tool",
                                        "name": "auto_time_machine_snapshot",
                                        "label": snap_label,
                                        "status": "running",
                                    }),
                                ))
                                .await;
                            let ts_short = chrono::Local::now().format("%m-%d %H:%M").to_string();
                            let snap_name = format!("AI 修改前 · {ts_short}");
                            let snap_note = format!("Auto snapshot before AI tool `{fn_name}`");
                            let t_snap = Instant::now();
                            let snap_res = crate::routes::domain_b::timeline::create_ai_prewrite_snapshot(
                                &state,
                                spp,
                                &snap_name,
                                &snap_note,
                            )
                            .await;
                            let snap_ms = t_snap.elapsed().as_millis() as u64;
                            let (snap_ok, snap_summary, snap_preview) = match snap_res {
                                Ok(val) => {
                                    let files = val.get("files").and_then(|v| v.as_u64()).unwrap_or(0);
                                    let sum = match locale {
                                        "en-US" => format!("Saved snapshot \"{snap_name}\" ({files} files)"),
                                        "ja-JP" => format!("スナップショット「{snap_name}」を保存（{files} ファイル）"),
                                        _ => format!("已拍时间机器快照「{snap_name}」（{files} 个文件）"),
                                    };
                                    (true, sum, val.to_string())
                                }
                                Err(err_msg) => {
                                    let sum = match locale {
                                        "en-US" => format!("Skipped auto-snapshot: {err_msg}"),
                                        "ja-JP" => format!("自動スナップショットをスキップ: {err_msg}"),
                                        _ => format!("跳过自动快照：{err_msg}"),
                                    };
                                    (false, sum, err_msg)
                                }
                            };
                            let snap_rec = json!({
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
                            let _ = tx.send(sse_json("step", &snap_rec)).await;
                            tool_log.push(snap_rec);
                        }
                    }

                    let t0 = Instant::now();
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

                    let mut step_record = json!({
                        "id": tool_step_id,
                        "kind": "tool",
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
                        step_record["screenshotUrl"] = json!(surl);
                    }
                    if let Some(vdata) = outcome.vision_data_url {
                        pending_vision_shots.push((outcome.summary.clone(), vdata));
                    }
                    let _ = tx.send(sse_json("step", &step_record)).await;
                    tool_log.push(step_record);

                    let tool_content = truncate_str(&outcome.result_json.to_string(), 6000);
                    llm_messages.push(json!({
                        "role": "tool",
                        "tool_call_id": tc_id,
                        "content": tool_content,
                    }));
                }
                if !pending_vision_shots.is_empty() {
                    round_has_tool_images = true;
                    let mut parts = vec![json!({
                        "type": "text",
                        "text": "以下是刚才从 Unity 编辑器实时拍摄的 Avatar 视口图，请结合画面检查穿模、粉红材质、明暗色差或穿戴效果："
                    })];
                    for (_desc, data_url) in pending_vision_shots.into_iter().take(2) {
                        parts.push(json!({
                            "type": "image_url",
                            "image_url": { "url": data_url }
                        }));
                    }
                    llm_messages.push(json!({ "role": "user", "content": parts }));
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

        if final_reply.is_empty() && !tx.is_closed() {
            step_seq += 1;
            let sum_step_id = format!("llm-summary-{step_seq}");
            let sum_label = "汇总已获取结果并生成最终结论";
            let _ = tx
                .send(sse_json(
                    "step",
                    &json!({
                        "id": sum_step_id,
                        "kind": "llm",
                        "label": sum_label,
                        "status": "running",
                    }),
                ))
                .await;
            llm_messages.push(json!({
                "role": "user",
                "content": "工具调用轮次已达上限。请不要再调用工具，直接基于上面已获得的诊断结果，给出清晰的简体中文总结与排查建议。"
            }));
            let t_sum = Instant::now();
            let tx_t = tx.clone();
            let tx_c = tx.clone();
            let mut need_sep = !thinking_all.is_empty();
            match call_llm_chat_stream(
                &client,
                &cfg,
                &llm_messages,
                None,
                has_images || round_has_tool_images,
                |t| {
                    if need_sep && !t.trim().is_empty() {
                        need_sep = false;
                        let _ = tx_t.try_send(sse_json("thinking", &json!({ "delta": "\n\n" })));
                    }
                    let _ = tx_t.try_send(sse_json("thinking", &json!({ "delta": t })));
                },
                |c| {
                    let _ = tx_c.try_send(sse_json("content", &json!({ "delta": c })));
                },
            )
            .await
            {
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
                    let _ = tx
                        .send(sse_json(
                            "step",
                            &json!({
                                "id": sum_step_id,
                                "kind": "llm",
                                "label": sum_label,
                                "status": "done",
                                "summary": "已输出最终总结",
                                "durationMs": t_sum.elapsed().as_millis() as u64,
                            }),
                        ))
                        .await;
                }
                Err(e) => {
                    let _ = tx
                        .send(sse_json(
                            "step",
                            &json!({
                                "id": sum_step_id,
                                "kind": "llm",
                                "label": sum_label,
                                "status": "error",
                                "summary": e.message,
                                "durationMs": t_sum.elapsed().as_millis() as u64,
                            }),
                        ))
                        .await;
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

        // Fallback token estimates when upstream omits usage or reasoning_tokens
        if last_prompt_tokens == 0 {
            let mut est = 0u64;
            for m in &llm_messages {
                if let Some(s) = m.get("content").and_then(|v| v.as_str()) {
                    est += estimate_tokens(s);
                } else if let Some(arr) = m.get("content").and_then(|v| v.as_array()) {
                    for part in arr {
                        if let Some(t) = part.get("text").and_then(|v| v.as_str()) {
                            est += estimate_tokens(t);
                        } else if part.get("type").and_then(|v| v.as_str()) == Some("image_url") {
                            est += 1024;
                        }
                    }
                }
            }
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

        let usage_json = json!({
            "promptTokens": sum_prompt_tokens,
            "completionTokens": sum_completion_tokens,
            "reasoningTokens": sum_reasoning_tokens,
            "reasoningExact": any_reasoning_exact,
            "cachedTokens": sum_cached_tokens,
            "totalTokens": sum_prompt_tokens + sum_completion_tokens,
        });
        let _ = tx.send(sse_json("usage", &usage_json)).await;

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
                 total_reasoning_tokens = COALESCE(total_reasoning_tokens, 0) + ?5 \
                 WHERE id = ?6",
                params![
                    now,
                    next_context_tokens as i64,
                    sum_prompt_tokens as i64,
                    sum_completion_tokens as i64,
                    sum_reasoning_tokens as i64,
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
                let _ = tx
                    .send(sse_json(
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
                    ))
                    .await;

                // Auto-name the thread after the first assistant reply if user hasn't manually renamed it.
                if !title_locked && prior_assistant_count == 0 && !tx.is_closed() {
                    if let Some(auto_title) =
                        generate_short_title(&client, &cfg, &user_text, &final_reply, locale).await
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
                                    let _ = tx
                                        .send(sse_json("title", &json!({ "thread": titled_thread })))
                                        .await;
                                }
                            }
                        }
                    }
                }
            }
            Err(e) => {
                let _ = tx
                    .send(sse_json("error", &json!({ "message": e.message })))
                    .await;
            }
        }
    });

    let stream = futures_util::stream::unfold(rx, |mut rx| async move {
        rx.recv().await.map(|ev| (ev, rx))
    });
    Ok(Sse::new(stream).keep_alive(KeepAlive::default()))
}

// ---------- Standard MCP Server Endpoint (/api/mcp) ----------

async fn mcp_info_handler(State(state): State<AppState>) -> ApiResult<Json<Value>> {
    let cfg = {
        let conn = state.db.conn()?;
        load_agent_config(&conn)
    };
    let tools = agent_tool_definitions(cfg.allow_unity_write);
    Ok(Json(json!({
        "name": "asset-vault-mcp",
        "version": state.version,
        "protocolVersion": "2024-11-05",
        "endpoint": format!("{}/api/mcp", state.url.trim_end_matches('/')),
        "allowUnityWrite": cfg.allow_unity_write,
        "toolCount": tools.len(),
    })))
}

async fn mcp_rpc_dispatch(state: &AppState, req: Value) -> Option<Value> {
    let has_id = req.as_object().is_some_and(|o| o.contains_key("id"));
    let id = req.get("id").cloned().unwrap_or(Value::Null);
    let method = req.get("method").and_then(|v| v.as_str()).unwrap_or("");
    let params_val = req.get("params").cloned().unwrap_or_else(|| json!({}));

    // Per JSON-RPC 2.0 & MCP Streamable HTTP spec, notifications (requests without `id`)
    // MUST NOT produce a JSON-RPC response body.
    if !has_id {
        return None;
    }

    let cfg = match state.db.conn() {
        Ok(conn) => load_agent_config(&conn),
        Err(e) => {
            return Some(json!({
                "jsonrpc": "2.0",
                "id": id,
                "error": { "code": -32603, "message": format!("DB error: {e}") }
            }));
        }
    };

    let resp = match method {
        "initialize" => json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": {
                "protocolVersion": "2024-11-05",
                "capabilities": {
                    "tools": { "listChanged": false }
                },
                "serverInfo": {
                    "name": "asset-vault-mcp",
                    "version": state.version
                },
                "instructions": "AssetVault VRChat/Unity Modding & BOOTH Asset Library MCP Server. Use read_item_readme, inspect_unity_avatar, audit_avatar_setup, inspect_unity_blendshapes, inspect_unity_materials, inspect_unity_physbones, inspect_unity_hierarchy, and capture_unity_viewport before any Unity write."
            }
        }),
        "notifications/initialized" | "ping" => json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": {}
        }),
        "tools/list" => {
            let defs = agent_tool_definitions(cfg.allow_unity_write);
            let mcp_tools: Vec<Value> = defs
                .into_iter()
                .filter_map(|t| {
                    let f = t.get("function")?;
                    Some(json!({
                        "name": f.get("name")?,
                        "description": f.get("description").cloned().unwrap_or_else(|| json!("")),
                        "inputSchema": f.get("parameters").cloned().unwrap_or_else(|| json!({ "type": "object", "properties": {} }))
                    }))
                })
                .collect();
            json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": { "tools": mcp_tools }
            })
        }
        "tools/call" => {
            let name = params_val
                .get("name")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim();
            let args = params_val
                .get("arguments")
                .cloned()
                .unwrap_or_else(|| json!({}));
            if name.is_empty() {
                return Some(json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "error": { "code": -32602, "message": "Missing tool name" }
                }));
            }
            let locale = state
                .db
                .conn()
                .ok()
                .map(|c| resolve_agent_locale(&c, None))
                .unwrap_or("zh-CN");
            // Apply the same Time Machine pre-write auto-snapshot guard for external MCP write calls.
            if cfg.allow_unity_write
                && cfg.auto_snapshot
                && agent_modding_tools::is_unity_write_tool(name)
            {
                if let Ok(mut m) = connect_mcp(state).await {
                    if let Ok(info) = m.editor_info().await {
                        if !info.project_path.trim().is_empty() {
                            let ts_short = chrono::Local::now().format("%m-%d %H:%M").to_string();
                            let snap_name = format!("AI(MCP) 修改前 · {ts_short}");
                            let snap_note = format!("Auto snapshot before external MCP tool `{name}`");
                            let _ = crate::routes::domain_b::timeline::create_ai_prewrite_snapshot(
                                state,
                                &info.project_path,
                                &snap_name,
                                &snap_note,
                            )
                            .await;
                        }
                    }
                }
            }
            let outcome = execute_agent_tool(state, &cfg, name, &args, None, locale).await;
            let text_payload = serde_json::to_string_pretty(&outcome.result_json)
                .unwrap_or_else(|_| outcome.result_json.to_string());
            let mut content = vec![json!({
                "type": "text",
                "text": format!("{}\n\n{}", outcome.summary, text_payload)
            })];
            if let Some(ref vurl) = outcome.vision_data_url {
                if let Some(b64) = vurl.strip_prefix("data:image/png;base64,") {
                    content.push(json!({
                        "type": "image",
                        "data": b64,
                        "mimeType": "image/png"
                    }));
                }
            }
            json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": {
                    "content": content,
                    "isError": !outcome.ok
                }
            })
        }
        other => json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": { "code": -32601, "message": format!("Method not found: {other}") }
        }),
    };
    Some(resp)
}

async fn mcp_rpc_handler(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> Response {
    if let Some(arr) = body.as_array() {
        let mut out = Vec::new();
        for item in arr {
            if let Some(resp) = mcp_rpc_dispatch(&state, item.clone()).await {
                out.push(resp);
            }
        }
        if out.is_empty() {
            return Response::builder()
                .status(StatusCode::ACCEPTED)
                .body(Body::empty())
                .unwrap();
        }
        return Response::builder()
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(Value::Array(out).to_string()))
            .unwrap();
    }
    match mcp_rpc_dispatch(&state, body).await {
        Some(resp) => Response::builder()
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(resp.to_string()))
            .unwrap(),
        None => Response::builder()
            .status(StatusCode::ACCEPTED)
            .body(Body::empty())
            .unwrap(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
