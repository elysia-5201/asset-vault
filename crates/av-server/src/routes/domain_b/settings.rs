use super::{db_stats, download_root_of, get_setting_val, log_audit, query_all_json, row_to_json, set_setting_val};
use crate::error::{ApiError, ApiResult};
use crate::state::AppState;
use av_core::error::AppError;
use av_core::pathnorm::normalize_path;
use av_db::repo::now_iso;
use axum::body::Body;
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::{header, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, patch, post};
use axum::{Json, Router};
use regex::Regex;
use rusqlite::{params, OptionalExtension};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::Path;
use std::sync::LazyLock;
use std::time::Duration;
use url::Url;

const DEFAULT_UPDATE_REPO: &str = "elysia-5201/asset-vault";
const UPDATE_REPO_KEY: &str = "update_repo";
const UPDATE_TOKEN_KEY: &str = "update_token";
const UPDATE_CACHE_KEY: &str = "update_last_check";
const UPDATE_CACHE_TTL_MS: i64 = 6 * 60 * 60 * 1000;
const UPDATE_NOTES_LIMIT: usize = 2000;
const WATCH_KEY: &str = "watch_paths";
const UNITY_MCP_URLS: &[&str] = &["http://127.0.0.1:8080/mcp", "http://127.0.0.1:14523/mcp"];

static REPO_SLUG_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+$").unwrap());
static VER_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[vV]?(\d+)\.(\d+)\.(\d+)(?:-([0-9A-Za-z.-]+))?(?:\+[0-9A-Za-z.-]+)?$").unwrap());

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/api/roots", get(list_roots).post(add_root))
        .route("/api/roots/{id}", delete(remove_root))
        .route("/api/tags", get(list_tags).post(create_tag))
        .route("/api/tags/{id}", patch(update_tag).delete(delete_tag))
        .route("/api/settings", get(get_settings).put(put_settings))
        .route("/api/update-check", get(update_check))
        .route("/api/watch", get(list_watches).post(add_watch).delete(remove_watch))
        .route("/api/admin/rematch", post(admin_rematch))
        .route("/api/admin/fix-covers", post(admin_fix_covers))
        .route("/api/media/{imageId}", get(serve_media))
        .route("/api/stats", get(get_stats))
        .route("/api/export/items.json", get(export_items_json))
}

fn is_valid_repo_slug(slug: &str) -> bool {
    if !REPO_SLUG_RE.is_match(slug) {
        return false;
    }
    let Some((owner, repo)) = slug.split_once('/') else {
        return false;
    };
    owner != "." && owner != ".." && repo != "." && repo != ".."
}

fn is_loopback_mcp_url(raw: &str) -> bool {
    let Ok(u) = Url::parse(raw) else { return false };
    let Some(host) = u.host_str() else { return false };
    let h = host.trim_start_matches('[').trim_end_matches(']').to_ascii_lowercase();
    matches!(h.as_str(), "127.0.0.1" | "localhost" | "::1")
}

fn sanitize_mcp_url(raw: &str) -> String {
    let Ok(u) = Url::parse(raw) else {
        return "<invalid-url>".to_string();
    };
    let host = u.host_str().unwrap_or("");
    let port = u.port().map(|p| format!(":{p}")).unwrap_or_default();
    format!("{}://{}{}{}", u.scheme(), host, port, u.path())
}

fn public_mcp_url(raw: &str) -> String {
    let text = raw.trim();
    if text.contains('@') {
        sanitize_mcp_url(text)
    } else {
        text.to_string()
    }
}

fn validate_unity_mcp_url(raw: &str, allow_remote: bool) -> Result<String, AppError> {
    let text = raw.trim();
    if text.is_empty() {
        return Ok(String::new());
    }
    let u = Url::parse(text).map_err(|_| {
        AppError::new("INVALID_URL", "Unity MCP 地址不是合法 URL（需要 http:// 或 https:// 开头）", 400)
    })?;
    if u.scheme() != "http" && u.scheme() != "https" {
        return Err(AppError::new(
            "INVALID_PROTOCOL",
            format!("Unity MCP 地址只接受 http/https（收到 {}:）", u.scheme()),
            400,
        ));
    }
    if u.host_str().map(|s| s.is_empty()).unwrap_or(true) {
        return Err(AppError::new("INVALID_URL", "Unity MCP 地址缺少主机名", 400));
    }
    if !u.username().is_empty() || u.password().is_some() {
        return Err(AppError::new(
            "URL_CREDENTIALS",
            format!("Unity MCP 地址不得内嵌用户名/密码：{}", sanitize_mcp_url(text)),
            400,
        ));
    }
    if !allow_remote && !is_loopback_mcp_url(text) {
        return Err(AppError::new(
            "REMOTE_NOT_ALLOWED",
            format!("拒绝把 Unity MCP 地址指到非回环主机（{}）：本工具只驱动本机 Unity。", sanitize_mcp_url(text)),
            400,
        ));
    }
    Ok(text.to_string())
}

fn parse_version(raw: &str) -> Option<(u64, u64, u64, String)> {
    let caps = VER_RE.captures(raw.trim())?;
    let major = caps.get(1)?.as_str().parse().ok()?;
    let minor = caps.get(2)?.as_str().parse().ok()?;
    let patch = caps.get(3)?.as_str().parse().ok()?;
    let pre = caps.get(4).map(|m| m.as_str().to_string()).unwrap_or_default();
    Some((major, minor, patch, pre))
}

fn strip_version_prefix(raw: &str) -> String {
    let t = raw.trim();
    t.strip_prefix('v').or_else(|| t.strip_prefix('V')).unwrap_or(t).to_string()
}

fn compare_versions(a: &str, b: &str) -> i32 {
    let (Some(pa), Some(pb)) = (parse_version(a), parse_version(b)) else {
        return 0;
    };
    for (x, y) in [(pa.0, pb.0), (pa.1, pb.1), (pa.2, pb.2)] {
        if x != y {
            return if x > y { 1 } else { -1 };
        }
    }
    match (pa.3.is_empty(), pb.3.is_empty()) {
        (true, true) => 0,
        (true, false) => 1,
        (false, true) => -1,
        (false, false) => match pa.3.cmp(&pb.3) {
            std::cmp::Ordering::Greater => 1,
            std::cmp::Ordering::Less => -1,
            std::cmp::Ordering::Equal => 0,
        },
    }
}

fn parse_watches(raw: Option<String>) -> Vec<Value> {
    let Some(s) = raw else { return Vec::new() };
    let Ok(Value::Array(arr)) = serde_json::from_str::<Value>(&s) else {
        return Vec::new();
    };
    arr.into_iter()
        .filter(|x| x.get("path").and_then(|v| v.as_str()).is_some())
        .collect()
}

// ---------- roots ----------

async fn list_roots(State(state): State<AppState>) -> ApiResult<Json<Value>> {
    let conn = state.db.conn()?;
    let roots = query_all_json(&conn, "SELECT * FROM library_roots WHERE enabled = 1 ORDER BY id", &[])?;
    let stats = db_stats(&state.db)?;
    Ok(Json(json!({ "roots": roots, "stats": stats })))
}

async fn add_root(State(state): State<AppState>, Json(body): Json<Value>) -> ApiResult<Json<Value>> {
    let path_str = body
        .get("path")
        .and_then(|v| v.as_str())
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| AppError::invalid("path 必填"))?;
    if !Path::new(path_str).exists() {
        return Err(ApiError(AppError::invalid("路径不存在")));
    }
    let mode = body.get("mode").and_then(|v| v.as_str()).unwrap_or("index_in_place");
    let pn = normalize_path(path_str);
    let conn = state.db.conn()?;
    let existing = query_all_json(&conn, "SELECT * FROM library_roots WHERE path_norm = ?1", &[&pn])?;
    if let Some(row) = existing.into_iter().next() {
        let enabled = row.get("enabled").and_then(|v| v.as_i64()).unwrap_or(0);
        if enabled == 1 {
            return Ok(Json(row));
        }
        let id = row.get("id").and_then(|v| v.as_i64()).unwrap_or(0);
        conn.execute("UPDATE library_roots SET enabled = 1 WHERE id = ?1", params![id])?;
        let updated = query_all_json(&conn, "SELECT * FROM library_roots WHERE id = ?1", &[&id])?;
        return Ok(Json(updated.into_iter().next().unwrap_or(row)));
    }
    conn.execute(
        "INSERT INTO library_roots(path, path_norm, mode, enabled, created_at) VALUES (?1, ?2, ?3, 1, ?4)",
        params![path_str, pn, mode, now_iso()],
    )?;
    let id = conn.last_insert_rowid();
    let row = query_all_json(&conn, "SELECT * FROM library_roots WHERE id = ?1", &[&id])?
        .into_iter()
        .next()
        .unwrap_or(Value::Null);
    Ok(Json(row))
}

async fn remove_root(State(state): State<AppState>, AxumPath(id_raw): AxumPath<String>) -> ApiResult<Json<Value>> {
    let id = id_raw.parse::<i64>().unwrap_or(0);
    let conn = state.db.conn()?;
    conn.execute("UPDATE library_roots SET enabled = 0 WHERE id = ?1", params![id])?;
    Ok(Json(json!({ "ok": true })))
}

// ---------- tags ----------

fn load_tags(conn: &rusqlite::Connection) -> rusqlite::Result<Vec<Value>> {
    let mut tags = query_all_json(
        conn,
        "SELECT t.*, (SELECT COUNT(*) FROM item_tags it WHERE it.tag_id = t.id) AS itemCount \
         FROM tags t ORDER BY t.namespace, t.name",
        &[],
    )?;
    tags.sort_by(|a, b| {
        let nsa = a.get("namespace").and_then(|v| v.as_str()).unwrap_or("");
        let nsb = b.get("namespace").and_then(|v| v.as_str()).unwrap_or("");
        let sa = a.get("sort").and_then(|v| v.as_i64()).unwrap_or(0);
        let sb = b.get("sort").and_then(|v| v.as_i64()).unwrap_or(0);
        let na = a.get("name").and_then(|v| v.as_str()).unwrap_or("");
        let nb = b.get("name").and_then(|v| v.as_str()).unwrap_or("");
        nsa.cmp(nsb).then(sa.cmp(&sb)).then(na.cmp(nb))
    });
    Ok(tags)
}

fn tag_by_id(conn: &rusqlite::Connection, id: i64) -> Value {
    query_all_json(
        conn,
        "SELECT t.*, (SELECT COUNT(*) FROM item_tags it WHERE it.tag_id = t.id) AS itemCount \
         FROM tags t WHERE t.id = ?1",
        &[&id],
    )
    .ok()
    .and_then(|v| v.into_iter().next())
    .unwrap_or_else(|| {
        json!({
            "id": id,
            "name": "",
            "namespace": null,
            "color": null,
            "sort": 0,
            "itemCount": 0
        })
    })
}

async fn list_tags(State(state): State<AppState>) -> ApiResult<Json<Value>> {
    let conn = state.db.conn()?;
    Ok(Json(json!({ "tags": load_tags(&conn)? })))
}

async fn create_tag(State(state): State<AppState>, Json(body): Json<Value>) -> ApiResult<Response> {
    let name = body
        .get("name")
        .and_then(|v| v.as_str())
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| AppError::invalid("name 必填"))?;
    let namespace: Option<String> = match body.get("namespace") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => Some(s.clone()),
        Some(other) => Some(other.to_string().trim_matches('"').to_string()),
    };
    let color: Option<String> = match body.get("color") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => Some(s.clone()),
        Some(other) => Some(other.to_string().trim_matches('"').to_string()),
    };
    let conn = state.db.conn()?;
    let existing_id: Option<i64> = conn
        .query_row(
            "SELECT id FROM tags WHERE IFNULL(namespace, '') = IFNULL(?1, '') AND name = ?2",
            params![namespace, name],
            |r| r.get(0),
        )
        .optional()?;
    if let Some(eid) = existing_id {
        let tag = tag_by_id(&conn, eid);
        return Ok((StatusCode::OK, Json(json!({ "tag": tag, "id": eid }))).into_response());
    }
    conn.execute(
        "INSERT INTO tags(name, namespace, color, sort) VALUES (?1, ?2, ?3, 0)",
        params![name, namespace, color],
    )?;
    let id = conn.last_insert_rowid();
    let tag = tag_by_id(&conn, id);
    Ok((StatusCode::CREATED, Json(json!({ "tag": tag, "id": id }))).into_response())
}

async fn update_tag(
    State(state): State<AppState>,
    AxumPath(id_raw): AxumPath<String>,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    let id = id_raw.parse::<i64>().unwrap_or(0);
    let conn = state.db.conn()?;
    let cur = query_all_json(&conn, "SELECT * FROM tags WHERE id = ?1", &[&id])?
        .into_iter()
        .next()
        .ok_or_else(|| AppError::not_found(format!("标签不存在: {id}")))?;
    let cur_ns = cur.get("namespace").and_then(|v| v.as_str()).map(|s| s.to_string());
    let mut sets: Vec<&str> = Vec::new();
    let mut vals: Vec<rusqlite::types::Value> = Vec::new();

    if let Some(name_v) = body.get("name") {
        let name = name_v.as_str().map(|s| s.trim()).unwrap_or("");
        if name.is_empty() {
            return Err(ApiError(AppError::invalid("标签名不能为空")));
        }
        let dup: Option<i64> = conn
            .query_row(
                "SELECT id FROM tags WHERE IFNULL(namespace, '') = IFNULL(?1, '') AND name = ?2 AND id <> ?3",
                params![cur_ns, name, id],
                |r| r.get(0),
            )
            .optional()?;
        if let Some(dup_id) = dup {
            return Err(ApiError(AppError::conflict(format!("已有同名标签（id={dup_id}），可以合并到它"))));
        }
        sets.push("name = ?");
        vals.push(rusqlite::types::Value::Text(name.to_string()));
    }
    if let Some(color_v) = body.get("color") {
        sets.push("color = ?");
        match color_v {
            Value::Null => vals.push(rusqlite::types::Value::Null),
            Value::String(s) => vals.push(rusqlite::types::Value::Text(s.clone())),
            other => vals.push(rusqlite::types::Value::Text(other.to_string())),
        }
    }
    if let Some(sort_v) = body.get("sort") {
        let s = sort_v.as_i64().unwrap_or(0);
        sets.push("sort = ?");
        vals.push(rusqlite::types::Value::Integer(s));
    }

    if !sets.is_empty() {
        vals.push(rusqlite::types::Value::Integer(id));
        let sql = format!("UPDATE tags SET {} WHERE id = ?", sets.join(", "));
        conn.execute(&sql, rusqlite::params_from_iter(vals))?;
        let id_str = id.to_string();
        log_audit(
            &conn,
            "tag.update",
            "tag",
            Some(&id_str),
            Some(json!({ "name": cur.get("name"), "color": cur.get("color") })),
            Some(body),
        );
    }
    Ok(Json(json!({ "tag": tag_by_id(&conn, id) })))
}

async fn delete_tag(State(state): State<AppState>, AxumPath(id_raw): AxumPath<String>) -> ApiResult<Json<Value>> {
    let id = id_raw.parse::<i64>().unwrap_or(0);
    let mut conn = state.db.conn()?;
    let cur = query_all_json(&conn, "SELECT * FROM tags WHERE id = ?1", &[&id])?
        .into_iter()
        .next()
        .ok_or_else(|| AppError::not_found(format!("标签不存在: {id}")))?;
    let tx = conn.transaction()?;
    let removed = tx.execute("DELETE FROM item_tags WHERE tag_id = ?1", params![id])?;
    tx.execute("DELETE FROM tags WHERE id = ?1", params![id])?;
    let id_str = id.to_string();
    log_audit(
        &tx,
        "tag.delete",
        "tag",
        Some(&id_str),
        Some(json!({ "name": cur.get("name") })),
        Some(json!({ "removed": removed })),
    );
    tx.commit()?;
    Ok(Json(json!({ "removed": removed })))
}

// ---------- settings ----------

fn settings_payload(state: &AppState) -> ApiResult<Value> {
    let mcp_url = get_setting_val(&state.db, "unity_mcp_url")?.unwrap_or_default();
    let allow_remote = get_setting_val(&state.db, "unity_mcp_allow_remote")?.unwrap_or_default() == "1";
    let auto_launch = get_setting_val(&state.db, "unity_mcp_auto_launch")?
        .map(|v| v != "0" && v != "false")
        .unwrap_or(true);
    let update_repo = get_setting_val(&state.db, UPDATE_REPO_KEY)?.unwrap_or_default().trim().to_string();
    let update_token_set = !get_setting_val(&state.db, UPDATE_TOKEN_KEY)?.unwrap_or_default().trim().is_empty();
    let watches = parse_watches(get_setting_val(&state.db, WATCH_KEY)?);

    let close_action = match get_setting_val(&state.db, "close_action")?
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase()
        .as_str()
    {
        "quit" => "quit",
        _ => "tray",
    };
    let start_minimized = get_setting_val(&state.db, "start_minimized")?.unwrap_or_default() == "1";
    let proxy_mode = match get_setting_val(&state.db, "proxy_mode")?
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase()
        .as_str()
    {
        "manual" => "manual",
        "direct" => "direct",
        _ => "system",
    };
    let proxy_url = get_setting_val(&state.db, "proxy_url")?.unwrap_or_default().trim().to_string();
    let lite_ui = get_setting_val(&state.db, "lite_ui")?.unwrap_or_default() == "1";
    let auto_check_update = get_setting_val(&state.db, "auto_check_update")?.unwrap_or_default() == "1";
    let backup_keep_count = get_setting_val(&state.db, "backup_keep_count")?
        .and_then(|s| s.trim().parse::<i64>().ok())
        .map(|n| n.clamp(1, 100))
        .unwrap_or(10);
    let auto_backup_interval_days = get_setting_val(&state.db, "auto_backup_interval_days")?
        .and_then(|s| s.trim().parse::<i64>().ok())
        .map(|n| n.clamp(0, 90))
        .unwrap_or(0);
    let db_health = state.db_health.lock().ok().and_then(|g| g.clone());
    let theme_mode = match get_setting_val(&state.db, "theme_mode")?
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase()
        .as_str()
    {
        "light" => "light",
        "system" => "system",
        _ => "dark",
    };
    let ui_locale = match get_setting_val(&state.db, "ui_locale")?
        .unwrap_or_default()
        .trim()
    {
        "zh-CN" => "zh-CN",
        "en-US" => "en-US",
        "ja-JP" => "ja-JP",
        "system" => "system",
        _ => "zh-CN",
    };
    let search_synonyms_custom = get_setting_val(&state.db, "search_synonyms_custom")?.unwrap_or_default();
    let translate_enabled = !matches!(
        get_setting_val(&state.db, "translate_enabled")?.as_deref().map(str::trim),
        Some("0") | Some("false")
    );
    let translate_provider = match get_setting_val(&state.db, "translate_provider")?
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase()
        .as_str()
    {
        "openai" => "openai",
        _ => "google",
    };
    let translate_target_lang = match get_setting_val(&state.db, "translate_target_lang")?
        .unwrap_or_default()
        .trim()
    {
        "zh-CN" => "zh-CN",
        "zh-TW" => "zh-TW",
        "en" => "en",
        "ja" => "ja",
        "ko" => "ko",
        _ => "auto",
    };
    let translate_api_base = get_setting_val(&state.db, "translate_api_base")?
        .unwrap_or_default()
        .trim()
        .to_string();
    let translate_api_key_set = !get_setting_val(&state.db, "translate_api_key")?
        .unwrap_or_default()
        .trim()
        .is_empty();
    let translate_model = get_setting_val(&state.db, "translate_model")?
        .unwrap_or_default()
        .trim()
        .to_string();
    let agent_provider = {
        let p = get_setting_val(&state.db, "agent_provider")?
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase();
        if p.is_empty() { "deepseek".to_string() } else { p }
    };
    let mut raw_providers: serde_json::Map<String, Value> = get_setting_val(&state.db, "ai_providers_json")?
        .as_deref()
        .and_then(|s| serde_json::from_str::<Value>(s).ok())
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default();
    let agent_api_base = get_setting_val(&state.db, "agent_api_base")?
        .unwrap_or_default()
        .trim()
        .to_string();
    let agent_api_key_raw = get_setting_val(&state.db, "agent_api_key")?
        .unwrap_or_default()
        .trim()
        .to_string();
    let agent_api_key_set = !agent_api_key_raw.is_empty();
    let agent_model = get_setting_val(&state.db, "agent_model")?
        .unwrap_or_default()
        .trim()
        .to_string();
    let agent_write_policy_raw =
        get_setting_val(&state.db, "agent_unity_write_policy")?.unwrap_or_default();
    let agent_allow_unity_write_raw =
        get_setting_val(&state.db, "agent_allow_unity_write")?.unwrap_or_default();
    let agent_write_policy = crate::routes::domain_d::agent::config::UnityWritePolicy::from_db(
        &agent_write_policy_raw,
        &agent_allow_unity_write_raw,
    );
    let agent_allow_unity_write = agent_write_policy.allows_write();
    let agent_auto_snapshot =
        get_setting_val(&state.db, "agent_auto_snapshot")?.unwrap_or_default() != "0";
    let ai_auto_classify_on_import =
        get_setting_val(&state.db, "ai_auto_classify_on_import")?.as_deref() == Some("1");
    let ai_auto_find_booth_on_import =
        get_setting_val(&state.db, "ai_auto_find_booth_on_import")?.as_deref() == Some("1");
    let agent_custom_instructions =
        get_setting_val(&state.db, "agent_custom_instructions")?.unwrap_or_default();

    // Backfill active provider entry into aiProviders view if only legacy flat keys exist.
    if !agent_api_base.is_empty() && !raw_providers.contains_key(&agent_provider) {
        raw_providers.insert(
            agent_provider.clone(),
            json!({
                "apiBase": agent_api_base,
                "apiKey": agent_api_key_raw,
                "model": agent_model,
            }),
        );
    }
    let mut public_providers = serde_json::Map::new();
    for (pid, pv) in &raw_providers {
        let obj = pv.as_object();
        let pb = obj.and_then(|o| o.get("apiBase")).and_then(|v| v.as_str()).unwrap_or("").trim();
        let pm = obj.and_then(|o| o.get("model")).and_then(|v| v.as_str()).unwrap_or("").trim();
        let pk_set = !obj.and_then(|o| o.get("apiKey")).and_then(|v| v.as_str()).unwrap_or("").trim().is_empty();
        public_providers.insert(
            pid.clone(),
            json!({
                "apiBase": pb,
                "model": pm,
                "apiKeySet": pk_set,
            }),
        );
    }
    let translate_stats = state
        .db
        .conn()
        .map(|c| crate::routes::domain_a::common::translate_stats(&c))
        .unwrap_or_else(|_| json!({ "total": 0, "translatedTitles": 0, "untranslatedTitles": 0 }));

    let mut payload = json!({
        "downloadRoot": download_root_of(&state.db, &state.data_dir),
        "dataDir": state.data_dir.to_string_lossy(),
        "dbPath": state.db.path().to_string_lossy(),
        "watchPaths": watches,
        "unityMcpUrl": public_mcp_url(&mcp_url),
        "unityMcpAutoLaunch": auto_launch,
        "unityMcpAllowRemote": allow_remote,
        "unityMcpCandidates": UNITY_MCP_URLS,
        "updateRepo": update_repo,
        "updateTokenSet": update_token_set,
        "closeAction": close_action,
        "startMinimized": start_minimized,
        "proxyMode": proxy_mode,
        "proxyUrl": proxy_url,
        "effectiveProxy": state.booth.effective_proxy(),
        "liteUi": lite_ui,
        "autoCheckUpdate": auto_check_update,
        "backupKeepCount": backup_keep_count,
        "autoBackupIntervalDays": auto_backup_interval_days,
        "dbHealth": db_health,
        "secretsEncrypted": av_core::secret::dpapi_supported(),
        "themeMode": theme_mode,
        "uiLocale": ui_locale,
        "searchSynonymsCustom": search_synonyms_custom,
        "searchSynonymsBuiltinCount": av_core::synonyms::builtin_group_count(),
    });
    if let Some(m) = payload.as_object_mut() {
        m.insert("translateEnabled".into(), json!(translate_enabled));
        m.insert("translateProvider".into(), json!(translate_provider));
        m.insert("translateTargetLang".into(), json!(translate_target_lang));
        m.insert("translateApiBase".into(), json!(translate_api_base));
        m.insert("translateApiKeySet".into(), json!(translate_api_key_set));
        m.insert("translateModel".into(), json!(translate_model));
        m.insert("translateStats".into(), translate_stats);
        m.insert("agentProvider".into(), json!(agent_provider));
        m.insert("aiProviders".into(), Value::Object(public_providers));
        m.insert("agentApiBase".into(), json!(agent_api_base));
        m.insert("agentApiKeySet".into(), json!(agent_api_key_set));
        m.insert("agentModel".into(), json!(agent_model));
        m.insert(
            "agentUnityWritePolicy".into(),
            json!(agent_write_policy.as_str()),
        );
        m.insert("agentAllowUnityWrite".into(), json!(agent_allow_unity_write));
        m.insert("agentAutoSnapshot".into(), json!(agent_auto_snapshot));
        m.insert("aiAutoClassifyOnImport".into(), json!(ai_auto_classify_on_import));
        m.insert("aiAutoFindBoothOnImport".into(), json!(ai_auto_find_booth_on_import));
        m.insert("agentCustomInstructions".into(), json!(agent_custom_instructions));
        m.insert("mcpEndpointUrl".into(), json!(format!("{}/api/mcp", state.url.trim_end_matches('/'))));
        m.insert("serverUrl".into(), json!(state.url));
        m.insert("serverPort".into(), json!(state.port));
        m.insert("logsDir".into(), json!(state.logs_dir.to_string_lossy()));
        m.insert("backupsDir".into(), json!(state.backups_dir().to_string_lossy()));
    }
    Ok(payload)
}

async fn get_settings(State(state): State<AppState>) -> ApiResult<Json<Value>> {
    Ok(Json(settings_payload(&state)?))
}

async fn put_settings(State(state): State<AppState>, Json(body): Json<Value>) -> ApiResult<Json<Value>> {
    let cur_allow_remote = get_setting_val(&state.db, "unity_mcp_allow_remote")?.unwrap_or_default() == "1";
    let cur_unity_url = get_setting_val(&state.db, "unity_mcp_url")?.unwrap_or_default();
    let next_allow_remote = body
        .get("unityMcpAllowRemote")
        .and_then(|v| v.as_bool())
        .unwrap_or(cur_allow_remote);
    let next_auto_launch = body.get("unityMcpAutoLaunch").and_then(|v| v.as_bool());

    let next_unity_url: Option<String> = match body.get("unityMcpUrl").and_then(|v| v.as_str()) {
        Some(raw) => Some(validate_unity_mcp_url(raw, next_allow_remote)?),
        None => None,
    };

    let next_update_repo: Option<String> = match body.get("updateRepo").and_then(|v| v.as_str()) {
        Some(raw) => {
            let v = raw.trim();
            if !v.is_empty() && !is_valid_repo_slug(v) {
                return Err(ApiError(AppError::invalid("updateRepo 形状应为 owner/repo")));
            }
            Some(v.to_string())
        }
        None => None,
    };

    let next_download_root: Option<String> = match body.get("downloadRoot") {
        Some(Value::Null) => Some(String::new()),
        Some(Value::String(s)) => Some(s.trim().to_string()),
        _ => None,
    };

    let next_update_token: Option<String> = body
        .get("updateToken")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string());

    let next_close_action: Option<String> = match body.get("closeAction") {
        Some(Value::String(s)) => {
            let v = s.trim().to_ascii_lowercase();
            if v != "tray" && v != "quit" {
                return Err(ApiError(AppError::invalid("closeAction 只能是 tray 或 quit")));
            }
            Some(v)
        }
        Some(_) => return Err(ApiError(AppError::invalid("closeAction 只能是 tray 或 quit"))),
        None => None,
    };

    let next_theme_mode: Option<String> = match body.get("themeMode") {
        Some(Value::String(s)) => {
            let v = s.trim().to_ascii_lowercase();
            if v != "dark" && v != "light" && v != "system" {
                return Err(ApiError(AppError::invalid("themeMode 只能是 dark、light 或 system")));
            }
            Some(v)
        }
        Some(_) => return Err(ApiError(AppError::invalid("themeMode 只能是 dark、light 或 system"))),
        None => None,
    };

    let next_ui_locale: Option<String> = match body.get("uiLocale") {
        Some(Value::String(s)) => {
            let v = s.trim();
            if !matches!(v, "system" | "zh-CN" | "en-US" | "ja-JP") {
                return Err(ApiError(AppError::invalid(
                    "uiLocale 只能是 system、zh-CN、en-US 或 ja-JP",
                )));
            }
            Some(v.to_string())
        }
        Some(_) => {
            return Err(ApiError(AppError::invalid(
                "uiLocale 只能是 system、zh-CN、en-US 或 ja-JP",
            )))
        }
        None => None,
    };

    let has_proxy_mode = body.get("proxyMode").is_some();
    let has_proxy_url = body.get("proxyUrl").is_some();
    let next_proxy_mode_opt: Option<String> = match body.get("proxyMode") {
        Some(Value::String(s)) => {
            let v = s.trim().to_ascii_lowercase();
            if v != "system" && v != "manual" && v != "direct" {
                return Err(ApiError(AppError::invalid("proxyMode 只能是 system、manual 或 direct")));
            }
            Some(v)
        }
        Some(_) => return Err(ApiError(AppError::invalid("proxyMode 只能是 system、manual 或 direct"))),
        None => None,
    };
    let next_proxy_url_opt: Option<String> = match body.get("proxyUrl") {
        Some(Value::Null) => Some(String::new()),
        Some(Value::String(s)) => Some(s.trim().to_string()),
        Some(_) => return Err(ApiError(AppError::invalid("proxyUrl 必须是字符串"))),
        None => None,
    };

    let next_start_minimized = body.get("startMinimized").and_then(|v| v.as_bool());
    let next_lite_ui = body.get("liteUi").and_then(|v| v.as_bool());
    let next_auto_check_update = body.get("autoCheckUpdate").and_then(|v| v.as_bool());
    let next_auto_backup_interval_days: Option<i64> = body
        .get("autoBackupIntervalDays")
        .and_then(|v| v.as_i64())
        .map(|n| n.clamp(0, 90));
    let next_search_synonyms_custom: Option<String> = match body.get("searchSynonymsCustom") {
        Some(Value::Null) => Some(String::new()),
        Some(Value::String(s)) => Some(s.replace("\r\n", "\n").trim().to_string()),
        Some(_) => return Err(ApiError(AppError::invalid("searchSynonymsCustom 必须是字符串"))),
        None => None,
    };
    let next_translate_enabled = body.get("translateEnabled").and_then(|v| v.as_bool());
    let next_translate_provider: Option<String> = match body.get("translateProvider") {
        Some(Value::String(s)) => {
            let v = s.trim().to_ascii_lowercase();
            if v != "google" && v != "openai" {
                return Err(ApiError(AppError::invalid("translateProvider 只能是 google 或 openai")));
            }
            Some(v)
        }
        Some(_) => return Err(ApiError(AppError::invalid("translateProvider 只能是 google 或 openai"))),
        None => None,
    };
    let next_translate_target_lang: Option<String> = match body.get("translateTargetLang") {
        Some(Value::String(s)) => {
            let v = s.trim();
            if !matches!(v, "auto" | "zh-CN" | "zh-TW" | "en" | "ja" | "ko") {
                return Err(ApiError(AppError::invalid(
                    "translateTargetLang 只能是 auto、zh-CN、zh-TW、en、ja 或 ko",
                )));
            }
            Some(v.to_string())
        }
        Some(_) => {
            return Err(ApiError(AppError::invalid(
                "translateTargetLang 只能是 auto、zh-CN、zh-TW、en、ja 或 ko",
            )))
        }
        None => None,
    };
    let next_translate_api_base: Option<String> = match body.get("translateApiBase") {
        Some(Value::Null) => Some(String::new()),
        Some(Value::String(s)) => Some(s.trim().to_string()),
        Some(_) => return Err(ApiError(AppError::invalid("translateApiBase 必须是字符串"))),
        None => None,
    };
    let next_translate_api_key: Option<String> = match body.get("translateApiKey") {
        Some(Value::Null) => Some(String::new()),
        Some(Value::String(s)) => {
            let t = s.trim().to_string();
            if t.is_empty() { None } else { Some(t) }
        }
        Some(_) => return Err(ApiError(AppError::invalid("translateApiKey 必须是字符串"))),
        None => None,
    };
    let next_translate_model: Option<String> = match body.get("translateModel") {
        Some(Value::Null) => Some(String::new()),
        Some(Value::String(s)) => Some(s.trim().to_string()),
        Some(_) => return Err(ApiError(AppError::invalid("translateModel 必须是字符串"))),
        None => None,
    };
    let next_agent_provider: Option<String> = match body.get("agentProvider") {
        Some(Value::String(s)) => {
            let v = s.trim().to_ascii_lowercase();
            if v.is_empty() { None } else { Some(v) }
        }
        Some(_) => return Err(ApiError(AppError::invalid("agentProvider 必须是字符串"))),
        None => None,
    };
    let next_ai_provider_updates = body.get("aiProviderUpdates").and_then(|v| v.as_object()).cloned();
    let next_agent_api_base: Option<String> = match body.get("agentApiBase") {
        Some(Value::Null) => Some(String::new()),
        Some(Value::String(s)) => Some(s.trim().to_string()),
        Some(_) => return Err(ApiError(AppError::invalid("agentApiBase 必须是字符串"))),
        None => None,
    };
    let next_agent_api_key: Option<String> = match body.get("agentApiKey") {
        Some(Value::Null) => Some(String::new()),
        Some(Value::String(s)) => {
            let t = s.trim().to_string();
            if t.is_empty() { None } else { Some(t) }
        }
        Some(_) => return Err(ApiError(AppError::invalid("agentApiKey 必须是字符串"))),
        None => None,
    };
    let next_agent_model: Option<String> = match body.get("agentModel") {
        Some(Value::Null) => Some(String::new()),
        Some(Value::String(s)) => Some(s.trim().to_string()),
        Some(_) => return Err(ApiError(AppError::invalid("agentModel 必须是字符串"))),
        None => None,
    };
    let next_agent_write_policy: Option<String> = match body.get("agentUnityWritePolicy") {
        Some(Value::String(s)) => {
            let v = s.trim().to_ascii_lowercase();
            if !matches!(v.as_str(), "readonly" | "approve" | "auto") {
                return Err(ApiError(AppError::invalid(
                    "agentUnityWritePolicy 只能是 readonly、approve 或 auto",
                )));
            }
            Some(v)
        }
        Some(_) => {
            return Err(ApiError(AppError::invalid(
                "agentUnityWritePolicy 只能是 readonly、approve 或 auto",
            )))
        }
        None => None,
    };
    let next_agent_allow_unity_write = body.get("agentAllowUnityWrite").and_then(|v| v.as_bool());
    let next_agent_auto_snapshot = body.get("agentAutoSnapshot").and_then(|v| v.as_bool());
    let next_ai_auto_classify = body.get("aiAutoClassifyOnImport").and_then(|v| v.as_bool());
    let next_ai_auto_find_booth = body.get("aiAutoFindBoothOnImport").and_then(|v| v.as_bool());
    let next_agent_custom_instructions: Option<String> = match body.get("agentCustomInstructions") {
        Some(Value::Null) => Some(String::new()),
        Some(Value::String(s)) => {
            let trimmed: String = s.trim().chars().take(4000).collect();
            Some(trimmed)
        }
        Some(_) => return Err(ApiError(AppError::invalid("agentCustomInstructions 必须是字符串"))),
        None => None,
    };
    let next_backup_keep_count = match body.get("backupKeepCount") {
        Some(v) => {
            let n = v
                .as_i64()
                .ok_or_else(|| ApiError(AppError::invalid("backupKeepCount 必须是整数")))?;
            Some(n.clamp(1, 100))
        }
        None => None,
    };

    // Validate and reload proxy live before persisting to DB.
    if has_proxy_mode || has_proxy_url {
        let cur_proxy_mode = get_setting_val(&state.db, "proxy_mode")?
            .unwrap_or_else(|| "system".to_string());
        let cur_proxy_url = get_setting_val(&state.db, "proxy_url")?.unwrap_or_default();
        let eff_mode = next_proxy_mode_opt.as_deref().unwrap_or(cur_proxy_mode.as_str());
        let eff_url = next_proxy_url_opt.as_deref().unwrap_or(cur_proxy_url.as_str());
        state
            .booth
            .reload_proxy(eff_mode, Some(eff_url))
            .map_err(ApiError)?;
    }

    if let Some(ref dr) = next_download_root {
        if !dr.is_empty() {
            tokio::fs::create_dir_all(dr).await?;
        }
        set_setting_val(&state.db, "download_root", Some(dr))?;
    }
    if let Some(ref url) = next_unity_url {
        set_setting_val(&state.db, "unity_mcp_url", Some(url))?;
    }
    if body.get("unityMcpAllowRemote").and_then(|v| v.as_bool()).is_some() {
        set_setting_val(&state.db, "unity_mcp_allow_remote", Some(if next_allow_remote { "1" } else { "" }))?;
        if !next_allow_remote {
            let saved = get_setting_val(&state.db, "unity_mcp_url")?.unwrap_or_default();
            if !saved.trim().is_empty() && !is_loopback_mcp_url(saved.trim()) {
                set_setting_val(&state.db, "unity_mcp_url", Some(""))?;
            }
        }
    }
    if let Some(enabled) = next_auto_launch {
        set_setting_val(&state.db, "unity_mcp_auto_launch", Some(if enabled { "1" } else { "0" }))?;
        crate::routes::domain_d::unity_mcp_launcher::set_auto_launch_enabled(enabled);
    }
    let unity_url_changed = next_unity_url
        .as_deref()
        .is_some_and(|u| u.trim() != cur_unity_url.trim());
    if unity_url_changed || next_auto_launch == Some(false) {
        crate::routes::domain_d::unity_mcp_launcher::stop_managed_server_async().await;
    }
    if let Some(ref repo) = next_update_repo {
        set_setting_val(&state.db, UPDATE_REPO_KEY, Some(repo))?;
    }
    if let Some(ref tok) = next_update_token {
        set_setting_val(&state.db, UPDATE_TOKEN_KEY, Some(tok))?;
    }
    if let Some(ref ca) = next_close_action {
        set_setting_val(&state.db, "close_action", Some(ca))?;
    }
    if let Some(v) = next_start_minimized {
        set_setting_val(&state.db, "start_minimized", Some(if v { "1" } else { "0" }))?;
    }
    if let Some(ref pm) = next_proxy_mode_opt {
        set_setting_val(&state.db, "proxy_mode", Some(pm))?;
    }
    if let Some(ref pu) = next_proxy_url_opt {
        set_setting_val(&state.db, "proxy_url", Some(pu))?;
    }
    if let Some(v) = next_lite_ui {
        set_setting_val(&state.db, "lite_ui", Some(if v { "1" } else { "0" }))?;
    }
    if let Some(v) = next_auto_check_update {
        set_setting_val(&state.db, "auto_check_update", Some(if v { "1" } else { "0" }))?;
    }
    if let Some(n) = next_backup_keep_count {
        set_setting_val(&state.db, "backup_keep_count", Some(&n.to_string()))?;
    }
    if let Some(days) = next_auto_backup_interval_days {
        set_setting_val(&state.db, "auto_backup_interval_days", Some(&days.to_string()))?;
        if days > 0 {
            state.maintenance_wakeup.notify_one();
        }
    }
    if let Some(ref tm) = next_theme_mode {
        set_setting_val(&state.db, "theme_mode", Some(tm))?;
    }
    if let Some(ref loc) = next_ui_locale {
        set_setting_val(&state.db, "ui_locale", Some(loc))?;
    }
    if let Some(ref syn) = next_search_synonyms_custom {
        set_setting_val(&state.db, "search_synonyms_custom", Some(syn))?;
    }
    if let Some(v) = next_translate_enabled {
        set_setting_val(&state.db, "translate_enabled", Some(if v { "1" } else { "0" }))?;
    }
    if let Some(ref p) = next_translate_provider {
        set_setting_val(&state.db, "translate_provider", Some(p))?;
    }
    if let Some(ref tl) = next_translate_target_lang {
        set_setting_val(&state.db, "translate_target_lang", Some(tl))?;
    }
    if let Some(ref b) = next_translate_api_base {
        set_setting_val(&state.db, "translate_api_base", Some(b))?;
    }
    if let Some(ref k) = next_translate_api_key {
        set_setting_val(&state.db, "translate_api_key", Some(k))?;
    }
    if let Some(ref m) = next_translate_model {
        set_setting_val(&state.db, "translate_model", Some(m))?;
    }
    let prev_agent_provider = {
        let cur = get_setting_val(&state.db, "agent_provider")?
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase();
        if cur.is_empty() { "deepseek".to_string() } else { cur }
    };
    if let Some(ref p) = next_agent_provider {
        set_setting_val(&state.db, "agent_provider", Some(p))?;
    }
    if next_ai_provider_updates.is_some()
        || next_agent_provider.is_some()
        || next_agent_api_base.is_some()
        || next_agent_api_key.is_some()
        || next_agent_model.is_some()
    {
        let active_pid = next_agent_provider.clone().unwrap_or_else(|| prev_agent_provider.clone());
        let mut map: serde_json::Map<String, Value> = get_setting_val(&state.db, "ai_providers_json")?
            .as_deref()
            .and_then(|s| serde_json::from_str::<Value>(s).ok())
            .and_then(|v| v.as_object().cloned())
            .unwrap_or_default();

        // Preserve legacy flat agent_* credentials under the previous provider before switching away.
        if !map.contains_key(&prev_agent_provider) {
            let legacy_base = get_setting_val(&state.db, "agent_api_base")?.unwrap_or_default();
            let legacy_key = get_setting_val(&state.db, "agent_api_key")?.unwrap_or_default();
            let legacy_model = get_setting_val(&state.db, "agent_model")?.unwrap_or_default();
            if !legacy_base.trim().is_empty() || !legacy_key.trim().is_empty() || !legacy_model.trim().is_empty() {
                map.insert(
                    prev_agent_provider.clone(),
                    json!({
                        "apiBase": legacy_base.trim(),
                        "apiKey": legacy_key.trim(),
                        "model": legacy_model.trim(),
                    }),
                );
            }
        }

        if let Some(ref updates) = next_ai_provider_updates {
            for (pid, uv) in updates {
                let Some(uobj) = uv.as_object() else { continue; };
                let pid_clean = pid.trim().to_ascii_lowercase();
                if pid_clean.is_empty() { continue; }
                let mut cur_entry = map
                    .get(&pid_clean)
                    .and_then(|v| v.as_object().cloned())
                    .unwrap_or_default();
                if let Some(v) = uobj.get("apiBase") {
                    match v {
                        Value::Null => { cur_entry.insert("apiBase".into(), json!("")); }
                        Value::String(s) => { cur_entry.insert("apiBase".into(), json!(s.trim())); }
                        _ => {}
                    }
                }
                if let Some(v) = uobj.get("model") {
                    match v {
                        Value::Null => { cur_entry.insert("model".into(), json!("")); }
                        Value::String(s) => { cur_entry.insert("model".into(), json!(s.trim())); }
                        _ => {}
                    }
                }
                if let Some(v) = uobj.get("apiKey") {
                    match v {
                        Value::Null => { cur_entry.insert("apiKey".into(), json!("")); }
                        Value::String(s) if !s.trim().is_empty() => {
                            cur_entry.insert("apiKey".into(), json!(s.trim()));
                        }
                        _ => {}
                    }
                }
                map.insert(pid_clean, Value::Object(cur_entry));
            }
        }

        // Also mirror direct flat fields into the active provider entry if passed.
        if next_agent_api_base.is_some() || next_agent_api_key.is_some() || next_agent_model.is_some() {
            let mut cur_entry = map
                .get(&active_pid)
                .and_then(|v| v.as_object().cloned())
                .unwrap_or_default();
            if let Some(ref b) = next_agent_api_base {
                cur_entry.insert("apiBase".into(), json!(b));
            }
            if let Some(ref k) = next_agent_api_key {
                cur_entry.insert("apiKey".into(), json!(k));
            }
            if let Some(ref m) = next_agent_model {
                cur_entry.insert("model".into(), json!(m));
            }
            map.insert(active_pid.clone(), Value::Object(cur_entry));
        }

        let serialized = Value::Object(map.clone()).to_string();
        set_setting_val(&state.db, "ai_providers_json", Some(&serialized))?;

        // Keep flat agent_* keys synced with the active provider so agent & translation stay consistent.
        if let Some(active_obj) = map.get(&active_pid).and_then(|v| v.as_object()) {
            let ab = active_obj.get("apiBase").and_then(|v| v.as_str()).unwrap_or("");
            let ak = active_obj.get("apiKey").and_then(|v| v.as_str()).unwrap_or("");
            let am = active_obj.get("model").and_then(|v| v.as_str()).unwrap_or("");
            set_setting_val(&state.db, "agent_api_base", Some(ab))?;
            set_setting_val(&state.db, "agent_api_key", Some(ak))?;
            set_setting_val(&state.db, "agent_model", Some(am))?;
        } else {
            // Switching to an unconfigured provider must clear stale flat keys from the previous provider
            // unless explicit flat overrides were provided in the same request.
            let ab = next_agent_api_base.as_deref().unwrap_or("");
            let ak = next_agent_api_key.as_deref().unwrap_or("");
            let am = next_agent_model.as_deref().unwrap_or("");
            set_setting_val(&state.db, "agent_api_base", Some(ab))?;
            set_setting_val(&state.db, "agent_api_key", Some(ak))?;
            set_setting_val(&state.db, "agent_model", Some(am))?;
        }
    }
    if let Some(ref policy) = next_agent_write_policy {
        set_setting_val(&state.db, "agent_unity_write_policy", Some(policy))?;
        let allow = policy != "readonly";
        set_setting_val(
            &state.db,
            "agent_allow_unity_write",
            Some(if allow { "1" } else { "0" }),
        )?;
    } else if let Some(v) = next_agent_allow_unity_write {
        set_setting_val(
            &state.db,
            "agent_allow_unity_write",
            Some(if v { "1" } else { "0" }),
        )?;
        if !v {
            set_setting_val(&state.db, "agent_unity_write_policy", Some("readonly"))?;
        } else {
            let cur_raw = get_setting_val(&state.db, "agent_unity_write_policy")?
                .unwrap_or_default();
            let cur_policy = crate::routes::domain_d::agent::config::UnityWritePolicy::from_db(
                &cur_raw,
                "0",
            );
            if cur_policy == crate::routes::domain_d::agent::config::UnityWritePolicy::ReadOnly {
                set_setting_val(&state.db, "agent_unity_write_policy", Some("approve"))?;
            }
        }
    }
    if let Some(v) = next_agent_auto_snapshot {
        set_setting_val(&state.db, "agent_auto_snapshot", Some(if v { "1" } else { "0" }))?;
    }
    if let Some(v) = next_ai_auto_classify {
        set_setting_val(&state.db, "ai_auto_classify_on_import", Some(if v { "1" } else { "0" }))?;
    }
    if let Some(v) = next_ai_auto_find_booth {
        set_setting_val(&state.db, "ai_auto_find_booth_on_import", Some(if v { "1" } else { "0" }))?;
    }
    if let Some(ref ci) = next_agent_custom_instructions {
        set_setting_val(&state.db, "agent_custom_instructions", Some(ci))?;
    }

    Ok(Json(settings_payload(&state)?))
}

// ---------- update-check ----------

async fn update_check(
    State(state): State<AppState>,
    Query(q): Query<HashMap<String, String>>,
) -> Json<Value> {
    let force = matches!(q.get("force").map(|s| s.as_str()), Some("1") | Some("true"));
    let current = state.version.clone();
    let checked_at = now_iso();
    let failed = |err: String| {
        Json(json!({
            "ok": false,
            "error": err,
            "current": current,
            "checkedAt": checked_at,
        }))
    };

    if parse_version(&current).is_none() {
        return failed(format!("当前应用版本号无法解析：{current}"));
    }

    let raw_repo = get_setting_val(&state.db, UPDATE_REPO_KEY)
        .ok()
        .flatten()
        .unwrap_or_default();
    let candidate_slug = if raw_repo.trim().is_empty() {
        DEFAULT_UPDATE_REPO
    } else {
        raw_repo.trim()
    };
    if !is_valid_repo_slug(candidate_slug) {
        return failed(format!("settings.{UPDATE_REPO_KEY} 形状不合法（应为 owner/repo）：{raw_repo}"));
    }
    let slug = candidate_slug.to_string();

    if !force {
        if let Ok(Some(cache_raw)) = get_setting_val(&state.db, UPDATE_CACHE_KEY) {
            if let Ok(cached) = serde_json::from_str::<Value>(&cache_raw) {
                let c_repo = cached.get("repo").and_then(|v| v.as_str()).unwrap_or("");
                let c_at = cached.get("checkedAt").and_then(|v| v.as_str()).unwrap_or("");
                if c_repo == slug {
                    if let Ok(ts) = chrono::DateTime::parse_from_rfc3339(c_at) {
                        let age_ms = (chrono::Utc::now() - ts.with_timezone(&chrono::Utc)).num_milliseconds();
                        if (0..UPDATE_CACHE_TTL_MS).contains(&age_ms) {
                            if let Some(mut payload) = cached.get("payload").and_then(|v| v.as_object()).cloned() {
                                payload.insert("fromCache".to_string(), Value::Bool(true));
                                payload.insert("checkedAt".to_string(), Value::String(c_at.to_string()));
                                return Json(Value::Object(payload));
                            }
                        }
                    }
                }
            }
        }
    }

    let token = get_setting_val(&state.db, UPDATE_TOKEN_KEY)
        .ok()
        .flatten()
        .unwrap_or_default()
        .trim()
        .to_string();
    let url = format!("https://api.github.com/repos/{slug}/releases/latest");
    let mut req = state
        .booth
        .client()
        .get(&url)
        .timeout(Duration::from_secs(8))
        .header("user-agent", "AssetVault-UpdateCheck")
        .header("accept", "application/vnd.github+json");
    if !token.is_empty() {
        req = req.header("authorization", format!("Bearer {token}"));
    }

    let resp = match req.send().await {
        Ok(r) => r,
        Err(e) => return failed(e.to_string()),
    };
    let status = resp.status().as_u16();
    if !resp.status().is_success() {
        let msg = if status == 404 {
            format!("仓库或 Release 不存在：{slug}（还没发布过 Release？）")
        } else if status == 403 || status == 429 {
            format!("GitHub API 限流（HTTP {status}）：稍后重试，或配置 settings.{UPDATE_TOKEN_KEY}")
        } else {
            format!("GitHub API HTTP {status}")
        };
        return failed(msg);
    }
    let rel: Value = match resp.json().await {
        Ok(v) => v,
        Err(e) => return failed(e.to_string()),
    };
    let tag = rel.get("tag_name").and_then(|v| v.as_str()).unwrap_or("").trim();
    if parse_version(tag).is_none() {
        let shown = if tag.is_empty() { "(空)" } else { tag };
        return failed(format!("Release tag 无法解析为版本号：{shown}"));
    }
    let latest = strip_version_prefix(tag);
    let assets = rel.get("assets").and_then(|v| v.as_array());
    let asset = assets.and_then(|arr| {
        arr.iter()
            .find(|a| {
                a.get("name")
                    .and_then(|v| v.as_str())
                    .map(|n| {
                        let low = n.to_ascii_lowercase();
                        low.ends_with(".zip") && (low.contains("portable") || low.contains("win-x64"))
                    })
                    .unwrap_or(false)
            })
            .or_else(|| {
                arr.iter().find(|a| {
                    a.get("name")
                        .and_then(|v| v.as_str())
                        .map(|n| n.to_ascii_lowercase().ends_with(".zip"))
                        .unwrap_or(false)
                })
            })
            .or_else(|| arr.first())
    });
    let notes: String = rel
        .get("body")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .chars()
        .take(UPDATE_NOTES_LIMIT)
        .collect();
    let html_url = rel
        .get("html_url")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string())
        .unwrap_or_else(|| format!("https://github.com/{slug}/releases/tag/{tag}"));
    let download_url = asset
        .and_then(|a| a.get("browser_download_url"))
        .and_then(|v| v.as_str())
        .filter(|s| s.starts_with("https://"));
    let sha256_url = asset
        .and_then(|a| a.get("name").and_then(|v| v.as_str()))
        .and_then(|name| {
            let target = format!("{name}.sha256").to_ascii_lowercase();
            assets.and_then(|arr| {
                arr.iter().find(|a| {
                    a.get("name")
                        .and_then(|v| v.as_str())
                        .is_some_and(|n| n.to_ascii_lowercase() == target)
                })
            })
        })
        .and_then(|a| a.get("browser_download_url"))
        .and_then(|v| v.as_str())
        .filter(|s| s.starts_with("https://"));
    let payload = json!({
        "ok": true,
        "current": current,
        "latest": latest,
        "hasUpdate": compare_versions(&latest, &current) > 0,
        "publishedAt": rel.get("published_at").and_then(|v| v.as_str()),
        "url": html_url,
        "downloadUrl": download_url,
        "sha256Url": sha256_url,
        "notes": notes,
        "assetName": asset.and_then(|a| a.get("name")).and_then(|v| v.as_str()),
        "assetSize": asset.and_then(|a| a.get("size")).and_then(|v| v.as_i64()),
        "checkedAt": checked_at,
        "fromCache": false,
    });
    let cache_obj = json!({ "repo": slug, "checkedAt": checked_at, "payload": payload }).to_string();
    let _ = set_setting_val(&state.db, UPDATE_CACHE_KEY, Some(&cache_obj));
    Json(payload)
}

// ---------- watch ----------

async fn list_watches(State(state): State<AppState>) -> ApiResult<Json<Value>> {
    let watches = parse_watches(get_setting_val(&state.db, WATCH_KEY)?);
    let active_paths = state
        .active_watches
        .lock()
        .map(|v| v.clone())
        .unwrap_or_default();
    Ok(Json(json!({
        "watches": watches,
        "activeCount": active_paths.len(),
        "activePaths": active_paths,
    })))
}

async fn add_watch(State(state): State<AppState>, Json(body): Json<Value>) -> ApiResult<Json<Value>> {
    let p = body
        .get("path")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    if p.is_empty() {
        return Err(ApiError(AppError::invalid("path 必填")));
    }
    if !Path::new(&p).exists() {
        return Err(ApiError(AppError::invalid("路径不存在")));
    }
    let enabled = body.get("enabled").and_then(|v| v.as_bool()).unwrap_or(true);
    let mut entries: Vec<Value> = parse_watches(get_setting_val(&state.db, WATCH_KEY)?)
        .into_iter()
        .filter(|e| e.get("path").and_then(|v| v.as_str()) != Some(&p))
        .collect();
    entries.push(json!({ "path": p, "enabled": enabled }));
    set_setting_val(&state.db, WATCH_KEY, Some(&serde_json::to_string(&entries).unwrap_or_else(|_| "[]".into())))?;
    state.watch_reload.notify_one();
    Ok(Json(json!({ "watches": entries })))
}

async fn remove_watch(
    State(state): State<AppState>,
    Query(q): Query<HashMap<String, String>>,
) -> ApiResult<Json<Value>> {
    let p = q.get("path").map(|s| s.as_str()).unwrap_or("");
    let entries: Vec<Value> = parse_watches(get_setting_val(&state.db, WATCH_KEY)?)
        .into_iter()
        .filter(|e| e.get("path").and_then(|v| v.as_str()) != Some(p))
        .collect();
    set_setting_val(&state.db, WATCH_KEY, Some(&serde_json::to_string(&entries).unwrap_or_else(|_| "[]".into())))?;
    state.watch_reload.notify_one();
    Ok(Json(json!({ "watches": entries })))
}

// ---------- maintenance ----------

async fn admin_rematch(State(state): State<AppState>, body: Option<Json<Value>>) -> ApiResult<Json<Value>> {
    let limit = body
        .and_then(|Json(v)| v.get("limit").and_then(|x| x.as_i64()))
        .unwrap_or(100_000)
        .max(1);
    let conn = state.db.conn()?;
    let mut stmt = conn.prepare("SELECT id FROM items WHERE status <> 'trashed' ORDER BY updated_at DESC LIMIT ?1")?;
    let ids: Vec<i64> = stmt
        .query_map(params![limit], |r| r.get(0))?
        .filter_map(|r| r.ok())
        .collect();

    let mut done = 0usize;
    let mut errors = 0usize;
    let mut total_matched = 0usize;
    for item_id in &ids {
        match crate::routes::domain_a::classify::match_item_avatars_db(&conn, *item_id) {
            Ok(m) => {
                done += 1;
                total_matched += m.get("hits").and_then(|v| v.as_array()).map(|a| a.len()).unwrap_or(0);
                crate::routes::domain_a::common::mark_search_dirty(&conn, *item_id);
            }
            Err(_) => {
                errors += 1;
            }
        }
    }
    Ok(Json(json!({
        "requeued": done,
        "matched": total_matched,
        "errors": errors,
        "total": ids.len(),
    })))
}

async fn admin_fix_covers(State(state): State<AppState>) -> ApiResult<Json<Value>> {
    let mut conn = state.db.conn()?;
    let rows: Vec<(i64, Option<i64>)> = {
        let mut stmt = conn.prepare(
            "SELECT i.id AS item_id, \
             (SELECT id FROM item_images im WHERE im.item_id = i.id ORDER BY im.position, im.id LIMIT 1) AS img \
             FROM items i WHERE i.cover_image_id IS NULL",
        )?;
        let out: Vec<(i64, Option<i64>)> = stmt
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .filter_map(|r| r.ok())
            .collect();
        out
    };
    let mut fixed = 0usize;
    let tx = conn.transaction()?;
    for (item_id, img_opt) in rows {
        if let Some(img_id) = img_opt {
            tx.execute("UPDATE items SET cover_image_id = ?1 WHERE id = ?2", params![img_id, item_id])?;
            fixed += 1;
        }
    }
    tx.commit()?;
    Ok(Json(json!({ "fixed": fixed })))
}

// ---------- media serving ----------

fn resolve_media_path(media_dir: &Path, raw: &str) -> Option<std::path::PathBuf> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let p = Path::new(trimmed);
    if p.is_absolute() {
        if p.exists() {
            return Some(p.to_path_buf());
        }
        // Portable fallback: if an older absolute path came from a moved data/media dir,
        // try extracting the tail after `/media/` and resolving inside current media_dir.
        let norm = trimmed.replace('\\', "/");
        if let Some(pos) = norm.to_ascii_lowercase().rfind("/media/") {
            let tail = norm[pos + 7..].trim_start_matches('/');
            if !tail.is_empty() && !tail.contains("..") {
                let candidate = media_dir.join(tail);
                if candidate.exists() {
                    return Some(candidate);
                }
            }
        }
        return None;
    }
    if trimmed.contains("..") {
        return None;
    }
    let candidate = media_dir.join(trimmed);
    if candidate.exists() {
        Some(candidate)
    } else {
        None
    }
}

async fn serve_media(
    State(state): State<AppState>,
    AxumPath(image_id_raw): AxumPath<String>,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    let image_id = match image_id_raw.parse::<i64>() {
        Ok(id) if id > 0 => id,
        _ => return ApiError(AppError::not_found("图片不存在")).into_response(),
    };
    let conn = match state.db.conn() {
        Ok(c) => c,
        Err(e) => return ApiError(e).into_response(),
    };
    let row: Option<(Option<String>, Option<String>)> = conn
        .query_row(
            "SELECT thumb_path, file_path FROM item_images WHERE id = ?1",
            params![image_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
        .unwrap_or(None);
    let Some((thumb_path, file_path)) = row else {
        return ApiError(AppError::not_found("图片不存在")).into_response();
    };
    let media_dir = state.media_dir();
    let want_thumb = q.get("w").map(|s| !s.trim().is_empty()).unwrap_or(false);
    let resolved = if want_thumb {
        thumb_path
            .as_deref()
            .and_then(|p| resolve_media_path(&media_dir, p))
            .or_else(|| file_path.as_deref().and_then(|p| resolve_media_path(&media_dir, p)))
    } else {
        file_path
            .as_deref()
            .and_then(|p| resolve_media_path(&media_dir, p))
            .or_else(|| thumb_path.as_deref().and_then(|p| resolve_media_path(&media_dir, p)))
    };
    let Some(path) = resolved else {
        return ApiError(AppError::not_found("图片文件缺失")).into_response();
    };
    let lp = path.to_string_lossy().to_ascii_lowercase();
    let ct = if lp.ends_with(".webp") {
        "image/webp"
    } else if lp.ends_with(".png") {
        "image/png"
    } else if lp.ends_with(".gif") {
        "image/gif"
    } else if lp.ends_with(".avif") {
        "image/avif"
    } else {
        "image/jpeg"
    };
    let bytes = match tokio::fs::read(&path).await {
        Ok(b) => b,
        Err(_) => return ApiError(AppError::not_found("图片文件缺失")).into_response(),
    };
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, HeaderValue::from_static(ct))
        .header(header::CACHE_CONTROL, HeaderValue::from_static("public, max-age=86400"))
        .body(Body::from(bytes))
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
}

// ---------- stats / export ----------

async fn get_stats(State(state): State<AppState>) -> ApiResult<Json<Value>> {
    Ok(Json(db_stats(&state.db)?))
}

async fn export_items_json(State(state): State<AppState>) -> ApiResult<Response> {
    let conn = state.db.conn()?;
    let items = query_all_json(&conn, "SELECT * FROM items ORDER BY id", &[])?;
    let mut av_stmt = conn.prepare("SELECT * FROM avatars ORDER BY sort, id")?;
    let av_cols: Vec<String> = av_stmt.column_names().map(|s| s.to_string()).collect();
    let avatars: Vec<Value> = av_stmt
        .query_map([], |r| row_to_json(r, &av_cols))?
        .filter_map(|r| r.ok())
        .collect();
    let payload = json!({
        "exportedAt": now_iso(),
        "items": items,
        "avatars": avatars,
    });
    let body = serde_json::to_vec(&payload).map_err(|e| AppError::internal(e.to_string()))?;
    Ok(Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "application/json; charset=utf-8")
        .header(header::CONTENT_DISPOSITION, "attachment; filename=\"assetvault-items.json\"")
        .body(Body::from(body))
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response()))
}
