use av_core::error::AppError;
use av_core::pathnorm;
use av_db::pool::DbPool;
use av_db::repo::{get_setting, now_iso};
use axum::http::HeaderMap;
use reqwest::Client;
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::io::Read;
use std::path::Path;
use std::time::Duration;
use url::Url;

pub const UNITY_MCP_URLS: &[&str] = &[
    "http://127.0.0.1:8080/mcp",
    "http://127.0.0.1:14523/mcp",
];

pub fn write_audit_log(
    conn: &Connection,
    actor: &str,
    action: &str,
    entity: &str,
    entity_id: Option<&str>,
    before: Option<Value>,
    after: Option<Value>,
) {
    let _ = conn.execute(
        "INSERT INTO audit_log(at, actor, action, entity, entity_id, before_json, after_json) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        params![
            now_iso(),
            actor,
            action,
            entity,
            entity_id,
            before.map(|v| v.to_string()),
            after.map(|v| v.to_string()),
        ],
    );
}

pub fn safe_json(raw: Option<&str>) -> Value {
    raw.and_then(|s| serde_json::from_str(s).ok())
        .unwrap_or(Value::Null)
}

pub fn safe_json_opt(raw: &Option<String>) -> Value {
    safe_json(raw.as_deref())
}

pub fn as_object<'a>(body: &'a Value, msg: &str) -> Result<&'a Map<String, Value>, AppError> {
    body.as_object().ok_or_else(|| AppError::invalid(msg))
}

pub fn parse_pos_i64_str(raw: &str, label: &str) -> Result<i64, AppError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || !trimmed.bytes().all(|b| b.is_ascii_digit()) {
        return Err(AppError::invalid(format!("{label} 非法")));
    }
    let n: i64 = trimmed
        .parse()
        .map_err(|_| AppError::invalid(format!("{label} 非法")))?;
    if n <= 0 {
        return Err(AppError::invalid(format!("{label} 非法")));
    }
    Ok(n)
}

pub fn parse_pos_i64_val(v: Option<&Value>, label: &str) -> Result<i64, AppError> {
    match v {
        Some(Value::Number(num)) => {
            if let Some(n) = num.as_i64() {
                if n > 0 {
                    return Ok(n);
                }
            }
            if let Some(f) = num.as_f64() {
                if f.is_finite() && f.fract() == 0.0 && f >= 1.0 && f <= (i64::MAX as f64) {
                    return Ok(f as i64);
                }
            }
            Err(AppError::invalid(format!("{label} 必须是正整数")))
        }
        _ => Err(AppError::invalid(format!("{label} 必须是正整数"))),
    }
}

pub fn parse_i64_loose(raw: Option<&str>, default: i64) -> i64 {
    raw.and_then(|s| s.trim().parse::<i64>().ok())
        .unwrap_or(default)
}

pub fn is_hex64(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

pub fn is_guid32(s: &str) -> bool {
    s.len() == 32 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

pub fn norm_key(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        if ch.is_alphanumeric() {
            for lc in ch.to_lowercase() {
                out.push(lc);
            }
        }
    }
    out
}

pub fn base_name(p: &str) -> String {
    p.split(['/', '\\'])
        .rfind(|s| !s.is_empty())
        .unwrap_or(p)
        .to_string()
}

pub fn system_time_iso(t: std::time::SystemTime) -> String {
    let dt: chrono::DateTime<chrono::Utc> = t.into();
    dt.to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

pub fn sha256_bytes(bytes: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(bytes);
    hex::encode(h.finalize())
}

pub fn sha256_file(path: &Path) -> Result<(String, u64), std::io::Error> {
    let mut file = std::fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 65536];
    let mut total: u64 = 0;
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        total += n as u64;
    }
    Ok((hex::encode(hasher.finalize()), total))
}

pub fn base64_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = if chunk.len() > 1 { chunk[1] as u32 } else { 0 };
        let b2 = if chunk.len() > 2 { chunk[2] as u32 } else { 0 };
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((triple >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((triple >> 12) & 0x3f) as usize] as char);
        out.push(if chunk.len() > 1 {
            TABLE[((triple >> 6) & 0x3f) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[(triple & 0x3f) as usize] as char
        } else {
            '='
        });
    }
    out
}

pub fn base64_decode(input: &str) -> Option<Vec<u8>> {
    let bytes = input.as_bytes();
    if !bytes.len().is_multiple_of(4) {
        return None;
    }
    fn val(b: u8) -> Option<u8> {
        match b {
            b'A'..=b'Z' => Some(b - b'A'),
            b'a'..=b'z' => Some(b - b'a' + 26),
            b'0'..=b'9' => Some(b - b'0' + 52),
            b'+' => Some(62),
            b'/' => Some(63),
            _ => None,
        }
    }
    let mut out = Vec::with_capacity(bytes.len() / 4 * 3);
    for chunk in bytes.as_chunks::<4>().0 {
        let c0 = val(chunk[0])?;
        let c1 = val(chunk[1])?;
        out.push((c0 << 2) | (c1 >> 4));
        if chunk[2] == b'=' {
            if chunk[3] != b'=' {
                return None;
            }
            break;
        }
        let c2 = val(chunk[2])?;
        out.push((c1 << 4) | (c2 >> 2));
        if chunk[3] == b'=' {
            break;
        }
        let c3 = val(chunk[3])?;
        out.push((c2 << 6) | c3);
    }
    Some(out)
}

pub fn sanitize_mcp_url(raw: &str) -> String {
    match Url::parse(raw) {
        Ok(u) => {
            let host = u.host_str().unwrap_or("");
            let port = u.port().map(|p| format!(":{p}")).unwrap_or_default();
            format!("{}//{host}{port}{}", u.scheme(), u.path())
        }
        Err(_) => "<invalid-url>".to_string(),
    }
}

pub fn is_loopback_host_name(host: &str) -> bool {
    let h = host
        .trim()
        .trim_start_matches('[')
        .trim_end_matches(']')
        .to_ascii_lowercase();
    h == "localhost" || h == "127.0.0.1" || h == "::1" || h == "::ffff:127.0.0.1"
}

pub fn parse_authority_host(raw: &str) -> Option<String> {
    let s = raw.trim();
    if s.is_empty() {
        return None;
    }
    if let Some(rest) = s.strip_prefix('[') {
        let end = rest.find(']')?;
        let host = &rest[..end];
        let after = &rest[end + 1..];
        if !after.is_empty() {
            let port = after.strip_prefix(':')?;
            if port.is_empty() || !port.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            if port.parse::<u16>().ok()? == 0 {
                return None;
            }
        }
        return Some(host.to_string());
    }
    let colons = s.chars().filter(|&c| c == ':').count();
    if colons == 0 {
        return Some(s.to_string());
    }
    if colons == 1 {
        let (host, port) = s.split_once(':')?;
        if port.is_empty() || !port.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        if port.parse::<u16>().ok()? == 0 {
            return None;
        }
        return Some(host.to_string());
    }
    Some(s.to_string())
}

pub fn is_loopback_headers(headers: &HeaderMap) -> bool {
    let host = match headers.get("host").and_then(|v| v.to_str().ok()) {
        Some(h) => h,
        None => return false,
    };
    let parsed = match parse_authority_host(host) {
        Some(h) => h,
        None => return false,
    };
    is_loopback_host_name(&parsed)
}

pub fn require_loopback_origin(headers: &HeaderMap, msg: &str) -> Result<(), AppError> {
    let host = headers
        .get("host")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    let origin = headers
        .get("origin")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    let host_ok = parse_authority_host(host)
        .map(|h| is_loopback_host_name(&h))
        .unwrap_or(false);
    if !host_ok {
        return Err(AppError::new("INVALID_INPUT", msg, 403));
    }
    if !origin.is_empty() {
        if let Ok(u) = Url::parse(origin) {
            let expected = format!("http://{host}");
            let expected_https = format!("https://{host}");
            let origin_str = u.origin().ascii_serialization();
            if origin_str.eq_ignore_ascii_case(&expected)
                || origin_str.eq_ignore_ascii_case(&expected_https)
            {
                return Ok(());
            }
        }
        return Err(AppError::new("INVALID_INPUT", msg, 403));
    }
    Ok(())
}

pub fn checked_absolute_path(raw: &str) -> Result<String, AppError> {
    if raw.trim().is_empty() || raw.chars().any(|c| (c as u32) < 0x20) {
        return Err(AppError::invalid("请输入文件的完整本地路径。"));
    }
    let p = Path::new(raw);
    if !p.is_absolute() {
        return Err(AppError::invalid("请输入文件的完整本地路径。"));
    }
    if cfg!(windows) {
        let s = raw;
        if s.starts_with(r"\\.\") || s.starts_with(r"\\?\") || s.starts_with("//./") || s.starts_with("//?/") {
            return Err(AppError::invalid("请输入文件的完整本地路径。"));
        }
    }
    Ok(pathnorm::clean_path_buf(p).to_string_lossy().to_string())
}

pub fn is_valid_project_asset_path(raw: &str) -> bool {
    let p = raw.replace('\\', "/");
    if p.len() > 512 || !p.starts_with("Assets/") || p.to_ascii_lowercase().ends_with(".meta") {
        return false;
    }
    if p.chars().any(|c| (c as u32) < 0x20) {
        return false;
    }
    !p.split('/').any(|part| part.is_empty() || part == "." || part == "..")
}

pub fn is_dependency_path(raw: &str) -> bool {
    raw.len() <= 512
        && (raw.starts_with("Assets/") || raw.starts_with("Packages/"))
        && !raw.chars().any(|c| (c as u32) < 0x20)
        && !raw.split('/').any(|part| part.is_empty() || part == "." || part == "..")
}

/// Read an `ItemCard` JSON matching `apps/server/src/db/repo.ts#toCard`.
pub fn item_card(conn: &Connection, item_id: i64) -> Result<Option<Value>, AppError> {
    let row = conn
        .query_row(
            "SELECT i.id, i.title, i.source_site, i.source_item_id, i.source_url, \
                    i.shop_name, i.status, i.favorite, i.adult, i.cover_image_id, \
                    i.compat_declared_count, i.updated_at, \
                    i.cat_id, i.cat_sub_id, i.cat_source, i.cat_confidence, i.cat_reason, i.cat_evidence, i.cat_assigned_at, \
                    i.cat_suggest_id, i.cat_suggest_sub_id, i.cat_suggest_confidence, i.cat_suggest_reason, i.cat_suggest_evidence, i.cat_suggest_at, \
                    (SELECT COUNT(*) FROM item_images im WHERE im.item_id = i.id) AS image_count, \
                    (SELECT id FROM item_images im2 WHERE im2.item_id = i.id ORDER BY im2.position, im2.id LIMIT 1) AS first_image_id, \
                    (SELECT COUNT(*) FROM assets a WHERE a.item_id = i.id AND a.status <> 'trashed') AS asset_count, \
                    (SELECT COALESCE(SUM(a.size), 0) FROM assets a WHERE a.item_id = i.id AND a.status <> 'trashed') AS total_bytes \
             FROM items i WHERE i.id = ?1",
            [item_id],
            |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, Option<String>>(3)?,
                    r.get::<_, Option<String>>(4)?,
                    r.get::<_, Option<String>>(5)?,
                    r.get::<_, String>(6)?,
                    r.get::<_, i64>(7)?,
                    r.get::<_, i64>(8)?,
                    r.get::<_, Option<i64>>(9)?,
                    r.get::<_, Option<i64>>(10)?,
                    r.get::<_, String>(11)?,
                    r.get::<_, Option<String>>(12)?,
                    r.get::<_, Option<String>>(13)?,
                    r.get::<_, Option<String>>(14)?,
                    r.get::<_, Option<f64>>(15)?,
                    r.get::<_, Option<String>>(16)?,
                    r.get::<_, Option<String>>(17)?,
                    r.get::<_, Option<String>>(18)?,
                    r.get::<_, Option<String>>(19)?,
                    r.get::<_, Option<String>>(20)?,
                    r.get::<_, Option<f64>>(21)?,
                    r.get::<_, Option<String>>(22)?,
                    r.get::<_, Option<String>>(23)?,
                    r.get::<_, Option<String>>(24)?,
                    r.get::<_, i64>(25)?,
                    r.get::<_, Option<i64>>(26)?,
                    r.get::<_, i64>(27)?,
                    r.get::<_, i64>(28)?,
                ))
            },
        )
        .optional()
        .map_err(|e| AppError::internal(e.to_string()))?;

    let Some(r) = row else {
        return Ok(None);
    };
    let cover_id = r.9.or(r.26);
    let cover_url = cover_id.map(|id| format!("/api/media/{id}?w=480"));

    let mut av_stmt = conn
        .prepare(
            "SELECT a.id, a.name, ia.match FROM item_avatars ia \
             JOIN avatars a ON a.id = ia.avatar_id WHERE ia.item_id = ?1 ORDER BY a.sort, a.id",
        )
        .map_err(|e| AppError::internal(e.to_string()))?;
    let avatars: Vec<Value> = av_stmt
        .query_map([item_id], |row| {
            Ok(json!({
                "id": row.get::<_, i64>(0)?,
                "name": row.get::<_, String>(1)?,
                "match": row.get::<_, String>(2)?,
            }))
        })
        .map_err(|e| AppError::internal(e.to_string()))?
        .filter_map(|x| x.ok())
        .collect();

    let mut tag_stmt = conn
        .prepare(
            "SELECT t.name, t.namespace FROM item_tags it \
             JOIN tags t ON t.id = it.tag_id WHERE it.item_id = ?1 ORDER BY t.sort, t.name",
        )
        .map_err(|e| AppError::internal(e.to_string()))?;
    let tags: Vec<String> = tag_stmt
        .query_map([item_id], |row| {
            let name: String = row.get(0)?;
            let ns: Option<String> = row.get(1)?;
            Ok(match ns {
                Some(ns) if !ns.is_empty() => format!("{ns}:{name}"),
                _ => name,
            })
        })
        .map_err(|e| AppError::internal(e.to_string()))?
        .filter_map(|x| x.ok())
        .collect();

    let mut col_stmt = conn
        .prepare(
            "SELECT c.id, c.name FROM collection_items ci \
             JOIN collections c ON c.id = ci.collection_id WHERE ci.item_id = ?1 ORDER BY c.sort, c.id",
        )
        .map_err(|e| AppError::internal(e.to_string()))?;
    let collections: Vec<Value> = col_stmt
        .query_map([item_id], |row| {
            Ok(json!({
                "id": row.get::<_, i64>(0)?,
                "name": row.get::<_, String>(1)?,
            }))
        })
        .map_err(|e| AppError::internal(e.to_string()))?
        .filter_map(|x| x.ok())
        .collect();

    let category = r.12.as_ref().map(|cat_id| {
        json!({
            "catId": cat_id,
            "subId": r.13,
            "source": r.14,
            "confidence": r.15,
            "reason": r.16,
            "evidence": safe_json_opt(&r.17),
            "assignedAt": r.18,
        })
    });
    let suggestion = r.19.as_ref().map(|cat_id| {
        json!({
            "catId": cat_id,
            "subId": r.20,
            "confidence": r.21,
            "reason": r.22,
            "evidence": safe_json_opt(&r.23),
            "suggestedAt": r.24,
        })
    });

    Ok(Some(json!({
        "id": r.0,
        "title": r.1,
        "sourceSite": r.2,
        "sourceItemId": r.3,
        "sourceUrl": r.4,
        "shopName": r.5,
        "status": r.6,
        "favorite": r.7,
        "adult": r.8,
        "coverImageId": cover_id,
        "coverUrl": cover_url,
        "imageCount": r.25,
        "assetCount": r.27,
        "totalBytes": r.28,
        "avatars": avatars,
        "tags": tags,
        "compatDeclaredCount": r.10,
        "collections": collections,
        "category": category,
        "suggestion": suggestion,
        "updatedAt": r.11,
    })))
}

#[derive(Debug, Clone)]
pub struct UnityEndpointPlan {
    pub allow_remote: bool,
    pub urls: Vec<String>,
    pub candidates: Vec<String>,
    pub dropped: Vec<String>,
}

pub fn unity_endpoint_plan(db: &DbPool) -> UnityEndpointPlan {
    let saved = get_setting(db, "unity_mcp_url")
        .ok()
        .flatten()
        .unwrap_or_default()
        .trim()
        .to_string();
    let allow_remote = get_setting(db, "unity_mcp_allow_remote")
        .ok()
        .flatten()
        .map(|v| v == "1" || v == "true")
        .unwrap_or(false);
    let auto_launch = get_setting(db, "unity_mcp_auto_launch")
        .ok()
        .flatten()
        .map(|v| v != "0" && v != "false")
        .unwrap_or(true);
    super::unity_mcp_launcher::set_auto_launch_enabled(auto_launch);

    let mut raw_candidates = Vec::new();
    if !saved.is_empty() {
        raw_candidates.push(saved.clone());
    } else if let Some(detected) = super::unity_editor_prefs::cached_detected_mcp_endpoint() {
        raw_candidates.push(detected);
    }
    for &u in UNITY_MCP_URLS {
        if !raw_candidates.iter().any(|existing| existing == u) {
            raw_candidates.push(u.to_string());
        }
    }

    let mut urls = Vec::new();
    let mut dropped = Vec::new();
    for c in raw_candidates {
        match Url::parse(&c) {
            Ok(u) => {
                let scheme_ok = u.scheme() == "http" || u.scheme() == "https";
                let no_creds = u.username().is_empty() && u.password().is_none();
                let host = u.host_str().unwrap_or("");
                let loopback = is_loopback_host_name(host);
                if scheme_ok && no_creds && !host.is_empty() && (allow_remote || loopback) {
                    urls.push(c);
                } else {
                    dropped.push(sanitize_mcp_url(&c));
                }
            }
            Err(_) => dropped.push(sanitize_mcp_url(&c)),
        }
    }
    if urls.is_empty() {
        urls = UNITY_MCP_URLS.iter().map(|s| (*s).to_string()).collect();
    }
    let candidates = urls.iter().map(|u| sanitize_mcp_url(u)).collect();
    UnityEndpointPlan {
        allow_remote,
        urls,
        candidates,
        dropped,
    }
}

pub fn parse_mcp_body(text: &str) -> Option<Value> {
    let t = text.trim();
    if t.is_empty() {
        return None;
    }
    if t.starts_with('{') {
        return serde_json::from_str(t).ok();
    }
    let mut last: Option<&str> = None;
    for line in t.lines() {
        if let Some(data) = line.strip_prefix("data:") {
            last = Some(data.trim());
        }
    }
    last.and_then(|s| serde_json::from_str(s).ok())
}

#[derive(Debug, Clone)]
pub struct UnityEditorInfo {
    pub endpoint: String,
    pub server_name: String,
    pub data_path: String,
    pub project_path: String,
    pub project_name: String,
    pub unity_version: String,
    pub is_playing: bool,
    pub is_compiling: bool,
    pub scene_path: String,
}

impl UnityEditorInfo {
    pub fn to_json(&self) -> Value {
        json!({
            "endpoint": self.endpoint,
            "serverName": self.server_name,
            "dataPath": self.data_path,
            "projectPath": self.project_path,
            "projectName": self.project_name,
            "unityVersion": self.unity_version,
            "isPlaying": self.is_playing,
            "isCompiling": self.is_compiling,
            "scenePath": self.scene_path,
        })
    }
}

#[derive(Debug, Clone)]
pub struct McpSession {
    pub url: String,
    pub sid: String,
    pub server_name: String,
    #[allow(dead_code)]
    pub server_version: String,
}

pub struct UnityMcpClient {
    urls: Vec<String>,
    timeout: Duration,
    client: Client,
    pub session: Option<McpSession>,
    next_id: u64,
}

impl UnityMcpClient {
    pub fn new(urls: Vec<String>, timeout_ms: u64) -> Self {
        let client = Client::builder()
            .no_proxy()
            .timeout(Duration::from_millis(timeout_ms))
            .build()
            .unwrap_or_else(|_| Client::new());
        Self {
            urls,
            timeout: Duration::from_millis(timeout_ms),
            client,
            session: None,
            next_id: 1,
        }
    }

    pub fn endpoint(&self) -> String {
        self.session
            .as_ref()
            .map(|s| s.url.clone())
            .or_else(|| self.urls.first().cloned())
            .unwrap_or_else(|| UNITY_MCP_URLS[0].to_string())
    }

    pub fn server_name(&self) -> String {
        self.session
            .as_ref()
            .map(|s| s.server_name.clone())
            .unwrap_or_default()
    }

    async fn post_json(
        &self,
        url: &str,
        payload: &Value,
        sid: Option<&str>,
        timeout: Duration,
    ) -> Result<(u16, Option<Value>, Option<String>), String> {
        let mut req = self
            .client
            .post(url)
            .timeout(timeout)
            .header("content-type", "application/json")
            .header("accept", "application/json, text/event-stream");
        if let Some(s) = sid {
            req = req.header("mcp-session-id", s);
        }
        let resp = req.json(payload).send().await.map_err(|e| e.to_string())?;
        let status = resp.status().as_u16();
        let out_sid = resp
            .headers()
            .get("mcp-session-id")
            .and_then(|v| v.to_str().ok())
            .map(|s| s.to_string());
        let text = resp.text().await.map_err(|e| e.to_string())?;
        Ok((status, parse_mcp_body(&text), out_sid))
    }

    pub(super) async fn try_connect_once(&mut self, probe_timeout: Duration) -> Result<McpSession, Vec<String>> {
        let mut errors = Vec::new();
        for url in self.urls.clone() {
            let id = self.next_id;
            self.next_id += 1;
            let init_payload = json!({
                "jsonrpc": "2.0",
                "id": id,
                "method": "initialize",
                "params": {
                    "protocolVersion": "2025-06-18",
                    "capabilities": {},
                    "clientInfo": { "name": "asset-vault", "version": "0.1.0" }
                }
            });
            match self.post_json(&url, &init_payload, None, probe_timeout).await {
                Ok((status, json_body, sid)) => {
                    let info = json_body
                        .as_ref()
                        .and_then(|v| v.pointer("/result/serverInfo"));
                    if let (200, Some(sid), Some(info)) = (status, sid, info) {
                        let notif = json!({
                            "jsonrpc": "2.0",
                            "method": "notifications/initialized"
                        });
                        let _ = self.post_json(&url, &notif, Some(&sid), probe_timeout).await;
                        let session = McpSession {
                            url,
                            sid,
                            server_name: info
                                .get("name")
                                .and_then(|v| v.as_str())
                                .unwrap_or("")
                                .to_string(),
                            server_version: info
                                .get("version")
                                .and_then(|v| v.as_str())
                                .unwrap_or("")
                                .to_string(),
                        };
                        self.session = Some(session.clone());
                        return Ok(session);
                    }
                    let err_msg = json_body
                        .as_ref()
                        .and_then(|v| v.pointer("/error/message"))
                        .and_then(|v| v.as_str())
                        .unwrap_or("");
                    errors.push(format!("{}: HTTP {status} {err_msg}", sanitize_mcp_url(&url)));
                }
                Err(e) => {
                    errors.push(format!("{}: {e}", sanitize_mcp_url(&url)));
                }
            }
        }
        Err(errors)
    }

    pub async fn connect(&mut self) -> Result<McpSession, AppError> {
        if let Some(s) = self.session.clone() {
            return Ok(s);
        }
        let probe_timeout = self.timeout.min(Duration::from_secs(5));
        let mut errors = match self.try_connect_once(probe_timeout).await {
            Ok(session) => {
                super::unity_mcp_launcher::schedule_unity_editor_auto_start_sync(&session.url);
                return Ok(session);
            }
            Err(errs) => errs,
        };

        if super::unity_mcp_launcher::is_auto_launch_enabled() {
            if let Some(primary) = self.urls.first().cloned() {
                match super::unity_mcp_launcher::ensure_started(&primary, false).await {
                    Ok(true) => {
                        match self.try_connect_once(probe_timeout).await {
                            Ok(session) => {
                                super::unity_mcp_launcher::schedule_unity_editor_auto_start_sync(&session.url);
                                return Ok(session);
                            }
                            Err(retry_errs) => errors = retry_errs,
                        }
                    }
                    Ok(false) => {}
                    Err(launch_err) => {
                        errors.push(format!("自动拉起失败：{}", launch_err.message));
                    }
                }
            }
        }

        Err(AppError::new(
            "UPSTREAM_ERROR",
            format!("连不上 Unity MCP（{}）", errors.join("；")),
            503,
        ))
    }

    pub async fn list_tools(&mut self) -> Result<Vec<Value>, AppError> {
        let s = self.connect().await?;
        let id = self.next_id;
        self.next_id += 1;
        let payload = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": "tools/list",
            "params": {}
        });
        let (status, json_body, _) = self
            .post_json(&s.url, &payload, Some(&s.sid), self.timeout)
            .await
            .map_err(AppError::upstream)?;
        if status != 200 {
            return Err(AppError::upstream(format!(
                "Unity MCP tools/list HTTP {status}"
            )));
        }
        Ok(json_body
            .and_then(|v| v.pointer("/result/tools").cloned())
            .and_then(|v| v.as_array().cloned())
            .unwrap_or_default())
    }

    fn is_session_lost(status: u16, msg: &str) -> bool {
        if status == 404 {
            return true;
        }
        let low = msg.to_ascii_lowercase();
        low.contains("session") || low.contains("initialized")
    }

    pub async fn call_tool(
        &mut self,
        name: &str,
        args: Value,
    ) -> Result<(bool, String, Value), AppError> {
        let mut retried = false;
        loop {
            let s = self.connect().await?;
            let id = self.next_id;
            self.next_id += 1;
            let payload = json!({
                "jsonrpc": "2.0",
                "id": id,
                "method": "tools/call",
                "params": {
                    "name": name,
                    "arguments": args,
                }
            });
            let (status, json_body, _) = self
                .post_json(&s.url, &payload, Some(&s.sid), self.timeout)
                .await
                .map_err(AppError::upstream)?;
            if status == 404 && !retried {
                retried = true;
                self.session = None;
                continue;
            }
            if status != 200 {
                return Err(AppError::upstream(format!(
                    "Unity MCP {name} HTTP {status}"
                )));
            }
            let body = json_body.ok_or_else(|| AppError::upstream("Unity MCP 返回空响应"))?;
            if let Some(msg) = body.pointer("/error/message").and_then(|v| v.as_str()) {
                if Self::is_session_lost(status, msg) && !retried {
                    retried = true;
                    self.session = None;
                    continue;
                }
                return Err(AppError::upstream(msg.to_string()));
            }
            let result = body.get("result").cloned().unwrap_or(Value::Null);
            let is_error = result
                .get("isError")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let structured = result
                .get("structuredContent")
                .cloned()
                .unwrap_or(Value::Null);
            let text = result
                .get("content")
                .and_then(|v| v.as_array())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|c| c.get("text").and_then(|t| t.as_str()))
                        .collect::<Vec<_>>()
                        .join("\n")
                })
                .unwrap_or_default();
            return Ok((is_error, text, structured));
        }
    }

    pub async fn clear_console(&mut self) -> bool {
        self.call_tool("read_console", json!({ "action": "clear" }))
            .await
            .is_ok()
    }

    pub async fn session_healthy(&mut self) -> bool {
        self.call_tool(
            "read_console",
            json!({ "action": "get", "types": [], "count": "1", "format": "plain" }),
        )
        .await
        .is_ok()
    }

    pub async fn read_console_errors(&mut self, count: usize) -> Vec<String> {
        self.read_console_logs(count, false).await
    }

    pub async fn read_console_logs(
        &mut self,
        count: usize,
        include_warnings: bool,
    ) -> Vec<String> {
        let types = if include_warnings {
            json!(["error", "warning"])
        } else {
            json!(["error"])
        };
        let Ok((_, text, structured)) = self
            .call_tool(
                "read_console",
                json!({
                    "action": "get",
                    "types": types,
                    "count": count.to_string(),
                    "format": "plain"
                }),
            )
            .await
        else {
            return Vec::new();
        };
        let clean_strs = |items: Vec<String>| -> Vec<String> {
            items
                .into_iter()
                .map(|s| s.trim_end().to_string())
                .filter(|s| !s.is_empty())
                .take(count)
                .collect()
        };
        if let Some(d) = structured.get("data") {
            if let Some(arr) = d.as_array() {
                let items = arr
                    .iter()
                    .map(|v| match v {
                        Value::String(s) => s.clone(),
                        other => other.to_string(),
                    })
                    .collect();
                return clean_strs(items);
            }
            if let Some(s) = d.as_str() {
                return clean_strs(s.lines().map(|l| l.to_string()).collect());
            }
        }
        let trimmed = text.trim();
        if trimmed.starts_with('{') {
            if let Ok(j) = serde_json::from_str::<Value>(trimmed) {
                if let Some(d) = j.get("data") {
                    if let Some(arr) = d.as_array() {
                        let items = arr
                            .iter()
                            .map(|v| match v {
                                Value::String(s) => s.clone(),
                                other => other.to_string(),
                            })
                            .collect();
                        return clean_strs(items);
                    }
                    if let Some(s) = d.as_str() {
                        return clean_strs(s.lines().map(|l| l.to_string()).collect());
                    }
                }
            }
        }
        clean_strs(trimmed.lines().map(|l| l.to_string()).collect())
    }

    pub async fn csharp(&mut self, code: &str) -> Result<String, AppError> {
        let (is_error, text, structured) = self
            .call_tool(
                "execute_code",
                json!({
                    "action": "execute",
                    "code": code,
                    "safety_checks": true
                }),
            )
            .await?;
        if is_error || structured.get("success").and_then(|v| v.as_bool()) == Some(false) {
            let mut msg = structured
                .get("message")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
                .unwrap_or(if text.is_empty() {
                    "Unity 执行 C# 失败"
                } else {
                    &text
                })
                .to_string();
            // Append detailed compiler/runtime diagnostics when available (e.g. CS0246 errors).
            let detail = structured
                .pointer("/data/errors")
                .or_else(|| structured.pointer("/data/diagnostics"))
                .or_else(|| structured.pointer("/data/error"))
                .or_else(|| structured.get("error"))
                .or_else(|| structured.get("data"));
            if let Some(d) = detail {
                let ds = match d {
                    Value::String(s) => s.trim().to_string(),
                    Value::Null => String::new(),
                    other => other.to_string(),
                };
                if !ds.is_empty() && ds != "{}" && ds != "[]" && !msg.contains(&ds) {
                    let clipped: String = ds.chars().take(1200).collect();
                    msg = format!("{msg} | 详情: {clipped}");
                }
            } else if !text.trim().is_empty() && !msg.contains(text.trim()) {
                let clipped: String = text.trim().chars().take(1200).collect();
                msg = format!("{msg} | 详情: {clipped}");
            }
            return Err(AppError::upstream(msg));
        }
        if let Some(val) = structured.pointer("/data/result") {
            return Ok(match val {
                Value::String(s) => s.clone(),
                Value::Null => String::new(),
                other => other.to_string(),
            });
        }
        Ok(text)
    }

    pub async fn editor_info(&mut self) -> Result<UnityEditorInfo, AppError> {
        let code = "var dp = Application.dataPath.Replace(System.IO.Path.DirectorySeparatorChar, '/');\n\
            var proj = dp.Substring(0, dp.Length - 6);\n\
            return dp + \"|\" + proj + \"|\" + Application.unityVersion + \"|\" + (EditorApplication.isPlaying ? \"1\" : \"0\") + \"|\" + (EditorApplication.isCompiling ? \"1\" : \"0\") + \"|\" + UnityEngine.SceneManagement.SceneManager.GetActiveScene().path;";
        let raw = self.csharp(code).await?;
        let parts: Vec<&str> = raw.split('|').collect();
        let data_path = parts.first().copied().unwrap_or("").to_string();
        let project_path = parts.get(1).copied().unwrap_or("").to_string();
        let unity_version = parts.get(2).copied().unwrap_or("").to_string();
        let is_playing = parts.get(3).copied() == Some("1");
        let is_compiling = parts.get(4).copied() == Some("1");
        let scene_path = parts.get(5).copied().unwrap_or("").to_string();
        Ok(UnityEditorInfo {
            endpoint: sanitize_mcp_url(&self.endpoint()),
            server_name: self.server_name(),
            project_name: base_name(&project_path),
            data_path,
            project_path,
            unity_version,
            is_playing,
            is_compiling,
            scene_path,
        })
    }
}

pub fn unity_project_guard(project_path: &str) -> String {
    let norm = pathnorm::normalize_path(project_path);
    let b64 = base64_encode(norm.as_bytes());
    format!(
        "var __expected = System.Text.Encoding.UTF8.GetString(System.Convert.FromBase64String(\"{b64}\"));\n\
         var __dp = Application.dataPath.Replace('\\\\', '/');\n\
         var __cur = __dp.Substring(0, __dp.Length - 6).TrimEnd('/').ToLowerInvariant();\n\
         if (__cur != __expected.TrimEnd('/').ToLowerInvariant()) return \"PROJECT_MISMATCH\";\n"
    )
}

pub fn match_avatar_by_text(conn: &Connection, text: &str) -> Option<Value> {
    let tokens: HashSet<String> = text
        .split(|c: char| !c.is_alphanumeric())
        .map(norm_key)
        .filter(|s| !s.is_empty())
        .collect();
    if tokens.is_empty() {
        return None;
    }
    let mut stmt = conn
        .prepare("SELECT id, name FROM avatars ORDER BY id")
        .ok()?;
    let avatars: Vec<(i64, String)> = stmt
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .ok()?
        .filter_map(|r| r.ok())
        .collect();
    let mut alias_stmt = conn
        .prepare("SELECT avatar_id, alias FROM avatar_aliases")
        .ok()?;
    let aliases: Vec<(i64, String)> = alias_stmt
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .ok()?
        .filter_map(|r| r.ok())
        .collect();

    let mut best: Option<Value> = None;
    let mut best_len = 0usize;
    for (id, name) in &avatars {
        let candidates = std::iter::once(name.as_str()).chain(
            aliases
                .iter()
                .filter(|(aid, _)| aid == id)
                .map(|(_, a)| a.as_str()),
        );
        for raw in candidates {
            let k = norm_key(raw);
            if k.chars().count() < 3 || k.chars().count() <= best_len {
                continue;
            }
            if tokens.contains(&k) {
                best_len = k.chars().count();
                best = Some(json!({ "id": id, "name": name, "via": raw }));
            }
        }
    }
    best
}

pub fn list_inventory_project_entries(conn: &Connection) -> Vec<(String, String)> {
    let mut by_key: std::collections::BTreeMap<String, (String, String)> =
        std::collections::BTreeMap::new();
    if let Ok(mut stmt) = conn.prepare("SELECT name, path FROM projects ORDER BY id") {
        if let Ok(rows) = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))) {
            for r in rows.flatten() {
                if !r.1.is_empty() {
                    let key = pathnorm::path_key(&r.1);
                    by_key.insert(key, (r.1, r.0));
                }
            }
        }
    }
    if let Ok(mut stmt) = conn.prepare(
        "SELECT DISTINCT COALESCE(NULLIF(r.project_path, ''), p.project_path) AS path \
         FROM import_runs r JOIN import_plans p ON p.id = r.plan_id \
         WHERE EXISTS (SELECT 1 FROM import_run_items ri WHERE ri.run_id = r.id AND ri.status IN ('verified','partial_success'))",
    ) {
        if let Ok(rows) = stmt.query_map([], |r| r.get::<_, Option<String>>(0)) {
            for r in rows.flatten().flatten() {
                if !r.is_empty() {
                    let key = pathnorm::path_key(&r);
                    by_key.entry(key).or_insert_with(|| {
                        let name = base_name(&r);
                        (r, name)
                    });
                }
            }
        }
    }
    let mut out: Vec<(String, String)> = by_key.into_values().collect();
    out.sort_by(|a, b| a.1.cmp(&b.1).then_with(|| a.0.cmp(&b.0)));
    out
}
