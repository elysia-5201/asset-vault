use crate::error::{ApiError, ApiResult};
use av_core::error::AppError;
use av_core::pathnorm::{is_sub_path, normalize_path};
use av_db::pool::DbPool;
use av_db::repo::now_iso;
use chrono::{DateTime, Utc};
use regex::Regex;
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::fs::File;
use std::io::Read;
use std::path::Path;
use std::sync::LazyLock;
use uuid::Uuid;

pub const MAX_ATTEMPTS: i64 = 5;
pub const ACTIVE_JOB_STATES_SQL: &str =
    "'queued','resolving','fetching','materializing','indexing','matching','releasing','releasing_done','paused'";

static BOOTH_URL_ID_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^(?:https?://)?(?:(?:[a-z0-9-]+\.)?booth\.pm/(?:[a-z]{2}(?:-[a-z]{2})?/)?items/)([1-9][0-9]{0,15})(?:[/?#].*)?$").unwrap()
});
static BOOTH_PURE_ID_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[1-9][0-9]{0,15}$").unwrap());
static BOOTH_ID_ANY_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)(?:booth\.pm/(?:[a-z-]+/)?items/|\[?b(?:ooth)?[-_\s#]?)([1-9][0-9]{4,11})(?:\]|[^0-9]|$)").unwrap());
static BOOTH_BARE_LONG_ID_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?:^|[^0-9])([1-9][0-9]{5,8})(?:[^0-9]|$)").unwrap());
static VERSION_KEY_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)(?:^|[^a-z0-9])(?:v|ver\.?|version[\s._-]?)?(\d+\.\d+(?:\.\d+)*(?:[-_.]?(?:alpha|beta|rc|pre|patch)\d*)?)(?:[^a-z0-9]|$)").unwrap());
static DATE_TOKEN_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?:^|[^0-9])((?:19|20)\d{2})[-_.]?(\d{2})[-_.]?(\d{2})(?:[^0-9]|$)").unwrap());

#[derive(Debug, Clone)]
pub struct ParsedBoothUrl {
    pub item_id: String,
    pub canonical_url: String,
}

pub fn is_valid_booth_id(s: &str) -> bool {
    BOOTH_PURE_ID_RE.is_match(s.trim())
}

pub fn parse_booth_url(input: &str) -> Option<ParsedBoothUrl> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return None;
    }
    if BOOTH_PURE_ID_RE.is_match(trimmed) {
        return Some(ParsedBoothUrl {
            item_id: trimmed.to_string(),
            canonical_url: format!("https://booth.pm/ja/items/{trimmed}"),
        });
    }
    if let Some(caps) = BOOTH_URL_ID_RE.captures(trimmed) {
        if let Some(m) = caps.get(1) {
            let id = m.as_str().to_string();
            return Some(ParsedBoothUrl {
                item_id: id.clone(),
                canonical_url: format!("https://booth.pm/ja/items/{id}"),
            });
        }
    }
    None
}

#[derive(Debug, Clone)]
pub struct IdentifyCandidate {
    pub item_id: String,
    pub confidence: f64,
    pub method: &'static str,
    pub evidence: Vec<String>,
}

pub fn strip_date_tokens(name: &str) -> String {
    DATE_TOKEN_RE
        .replace_all(name, |caps: &regex::Captures| {
            let y: i32 = caps.get(1).and_then(|m| m.as_str().parse().ok()).unwrap_or(0);
            let m: u32 = caps.get(2).and_then(|m| m.as_str().parse().ok()).unwrap_or(0);
            let d: u32 = caps.get(3).and_then(|m| m.as_str().parse().ok()).unwrap_or(0);
            if (1900..=2099).contains(&y) && (1..=12).contains(&m) && (1..=31).contains(&d)
                && chrono::NaiveDate::from_ymd_opt(y, m, d).is_some() {
                    return " ".to_string();
                }
            caps.get(0).map(|x| x.as_str().to_string()).unwrap_or_default()
        })
        .into_owned()
}

pub fn identify_from_names(names: &[String]) -> Vec<IdentifyCandidate> {
    let mut out: Vec<IdentifyCandidate> = Vec::new();
    let mut push = |id: &str, confidence: f64, method: &'static str, ev: String| {
        if let Some(existing) = out.iter_mut().find(|c| c.item_id == id) {
            if confidence > existing.confidence {
                existing.confidence = confidence;
                existing.method = method;
            }
            if !existing.evidence.contains(&ev) {
                existing.evidence.push(ev);
            }
        } else {
            out.push(IdentifyCandidate {
                item_id: id.to_string(),
                confidence,
                method,
                evidence: vec![ev],
            });
        }
    };

    for raw in names {
        let cleaned = strip_date_tokens(raw);
        for caps in BOOTH_ID_ANY_RE.captures_iter(&cleaned) {
            if let Some(m) = caps.get(1) {
                let id = m.as_str();
                if is_valid_booth_id(id) {
                    push(id, 0.92, "filename", format!("matched:{raw}"));
                }
            }
        }
        // Fallback: bare 6-9 digit numeric token (excluding leading zeros)
        for caps in BOOTH_BARE_LONG_ID_RE.captures_iter(&cleaned) {
            if let Some(m) = caps.get(1) {
                let id = m.as_str();
                if is_valid_booth_id(id) {
                    push(id, 0.72, "filename", format!("numeric:{raw}"));
                }
            }
        }
    }
    out.sort_by(|a, b| b.confidence.partial_cmp(&a.confidence).unwrap_or(std::cmp::Ordering::Equal));
    out
}

pub fn parse_version_key(name: &str) -> Option<String> {
    let no_date = strip_date_tokens(name);
    VERSION_KEY_RE
        .captures(&no_date)
        .and_then(|c| c.get(1))
        .map(|m| m.as_str().to_string())
}

pub fn parse_version_parts(v: &str) -> Option<(Vec<u64>, Option<(u8, u64)>)> {
    let s = v.trim().trim_start_matches(['v', 'V']);
    if s.is_empty() {
        return None;
    }
    let lower = s.to_ascii_lowercase();
    let (core, pre) = if let Some(idx) = lower.find(|c: char| c.is_ascii_alphabetic()) {
        let (c, p) = lower.split_at(idx);
        let c = c.trim_end_matches(['-', '_', '.']);
        let (rank, num_str) = if let Some(r) = p.strip_prefix("alpha") {
            (1u8, r)
        } else if let Some(r) = p.strip_prefix("beta") {
            (2u8, r)
        } else if let Some(r) = p.strip_prefix("pre") {
            (2u8, r)
        } else if let Some(r) = p.strip_prefix("rc") {
            (3u8, r)
        } else if let Some(r) = p.strip_prefix("patch") {
            (5u8, r)
        } else {
            (0u8, p)
        };
        let n: u64 = num_str.trim_start_matches(['-', '_', '.']).parse().unwrap_or(0);
        (c, Some((rank, n)))
    } else {
        (lower.as_str(), None)
    };
    let nums: Option<Vec<u64>> = core.split('.').map(|p| p.parse::<u64>().ok()).collect();
    let nums = nums?;
    if nums.is_empty() {
        return None;
    }
    Some((nums, pre))
}

pub fn compare_versions(a: &str, b: &str) -> Option<std::cmp::Ordering> {
    let (pa, pra) = parse_version_parts(a)?;
    let (pb, prb) = parse_version_parts(b)?;
    let max_len = pa.len().max(pb.len());
    for i in 0..max_len {
        let x = *pa.get(i).unwrap_or(&0);
        let y = *pb.get(i).unwrap_or(&0);
        if x != y {
            return Some(x.cmp(&y));
        }
    }
    // No prerelease (release = 4) > rc (3) > beta (2) > alpha (1); patch (5) > release (4)
    let ra = pra.unwrap_or((4, 0));
    let rb = prb.unwrap_or((4, 0));
    Some(ra.cmp(&rb))
}

/// Only allow https://booth.pm and https://*.booth.pm (matching TS download.ts).
pub fn is_allowed_booth_download_url(raw: &str) -> bool {
    let Ok(u) = url::Url::parse(raw) else {
        return false;
    };
    if u.scheme() != "https" {
        return false;
    }
    let Some(host) = u.host_str() else {
        return false;
    };
    let h = host.to_ascii_lowercase();
    h == "booth.pm" || h.ends_with(".booth.pm")
}

pub fn sha256_text(s: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(s.as_bytes());
    hex::encode(hasher.finalize())
}

pub fn sha256_file_bounded(path: &Path, max_bytes: Option<u64>, deadline: Option<std::time::Instant>) -> Result<(String, u64), &'static str> {
    let mut f = File::open(path).map_err(|_| "unreadable")?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 256 * 1024];
    let mut total: u64 = 0;
    loop {
        if let Some(dl) = deadline {
            if std::time::Instant::now() >= dl {
                return Err("budget_exceeded");
            }
        }
        let n = f.read(&mut buf).map_err(|_| "unreadable")?;
        if n == 0 {
            break;
        }
        total += n as u64;
        if let Some(cap) = max_bytes {
            if total > cap {
                return Err("budget_exceeded");
            }
        }
        hasher.update(&buf[..n]);
    }
    Ok((hex::encode(hasher.finalize()), total))
}

pub fn iso_from_system_time(st: std::time::SystemTime) -> String {
    let dt: DateTime<Utc> = st.into();
    dt.to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

pub fn parse_iso_ms(s: &str) -> Option<i64> {
    DateTime::parse_from_rfc3339(s).ok().map(|dt| dt.timestamp_millis())
}

pub fn get_setting(db: &DbPool, key: &str) -> ApiResult<Option<String>> {
    let conn = db.conn()?;
    let val: Option<String> = conn
        .query_row("SELECT value FROM settings WHERE key = ?1", [key], |r| r.get(0))
        .optional()?;
    Ok(val.map(|v| av_core::secret::unprotect_setting_value(key, &v)))
}

pub fn set_setting(db: &DbPool, key: &str, value: Option<&str>) -> ApiResult<()> {
    let conn = db.conn()?;
    match value {
        Some(v) => {
            let stored = av_core::secret::protect_setting_value(key, v);
            conn.execute(
                "INSERT INTO settings(key, value) VALUES (?1, ?2) ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                params![key, stored],
            )?;
        }
        None => {
            conn.execute("DELETE FROM settings WHERE key = ?1", [key])?;
        }
    }
    Ok(())
}

pub fn log_audit(conn: &Connection, action: &str, entity: &str, entity_id: Option<&str>, before: Option<&Value>, after: Option<&Value>) {
    let _ = conn.execute(
        "INSERT INTO audit_log(at, actor, action, entity, entity_id, before_json, after_json) VALUES (?1, 'user', ?2, ?3, ?4, ?5, ?6)",
        params![
            now_iso(),
            action,
            entity,
            entity_id,
            before.map(|v| v.to_string()),
            after.map(|v| v.to_string()),
        ],
    );
}

pub fn download_root_of(db: &DbPool, data_dir: &Path) -> String {
    if let Ok(Some(saved)) = get_setting(db, "download_root") {
        let trimmed = saved.trim();
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
    }
    data_dir.join("downloads").to_string_lossy().to_string()
}

pub fn list_roots_simple(conn: &Connection) -> ApiResult<Vec<(i64, String, String, bool)>> {
    let mut stmt = conn.prepare("SELECT id, path, path_norm, enabled FROM library_roots ORDER BY id")?;
    let rows = stmt
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get::<_, i64>(3)? != 0)))?
        .filter_map(|r| r.ok())
        .collect();
    Ok(rows)
}

pub fn ensure_root(conn: &Connection, path: &str, mode: &str) -> ApiResult<i64> {
    let pn = normalize_path(path);
    if let Some(id) = conn
        .query_row("SELECT id FROM library_roots WHERE path_norm = ?1", [&pn], |r| r.get::<_, i64>(0))
        .optional()?
    {
        return Ok(id);
    }
    conn.execute(
        "INSERT INTO library_roots(path, path_norm, mode, enabled, created_at) VALUES (?1, ?2, ?3, 1, ?4)",
        params![path, pn, mode, now_iso()],
    )?;
    Ok(conn.last_insert_rowid())
}

pub fn resolve_root_id(conn: &Connection, path_norm: &str, fallback_root: Option<&str>) -> ApiResult<i64> {
    let roots = list_roots_simple(conn)?;
    let mut best: Option<(i64, usize)> = None;
    for (id, _p, r_norm, enabled) in &roots {
        if !*enabled || r_norm.is_empty() {
            continue;
        }
        if is_sub_path(r_norm, path_norm) {
            let len = r_norm.len();
            if best.map(|(_, bl)| len > bl).unwrap_or(true) {
                best = Some((*id, len));
            }
        }
    }
    if let Some((id, _)) = best {
        return Ok(id);
    }
    if let Some(fb) = fallback_root {
        return ensure_root(conn, fb, "index_in_place");
    }
    if let Some((id, _, _, _)) = roots.first() {
        return Ok(*id);
    }
    ensure_root(conn, ".", "index_in_place")
}

pub fn find_matching_root_id(conn: &Connection, path_norm: &str) -> Option<i64> {
    let roots = list_roots_simple(conn).ok()?;
    let mut best: Option<(i64, usize)> = None;
    for (id, _p, r_norm, enabled) in roots {
        if !enabled || r_norm.is_empty() {
            continue;
        }
        if is_sub_path(&r_norm, path_norm) {
            let len = r_norm.len();
            if best.map(|(_, bl)| len > bl).unwrap_or(true) {
                best = Some((id, len));
            }
        }
    }
    best.map(|(id, _)| id)
}

#[derive(Debug, Clone)]
pub struct ItemBrief {
    pub id: i64,
    pub title: String,
    pub status: String,
    pub source_site: String,
    pub source_item_id: Option<String>,
    pub source_url: Option<String>,
    pub canonical_url: Option<String>,
    pub source_gone: bool,
}

pub fn get_item_by_source(conn: &Connection, site: &str, source_item_id: &str) -> ApiResult<Option<ItemBrief>> {
    let row = conn
        .query_row(
            "SELECT id, title, status, source_site, source_item_id, source_url, canonical_url, source_gone \
             FROM items WHERE source_site = ?1 AND source_item_id = ?2 \
             ORDER BY CASE WHEN status = 'trashed' THEN 1 ELSE 0 END, id LIMIT 1",
            params![site, source_item_id],
            |r| {
                Ok(ItemBrief {
                    id: r.get(0)?,
                    title: r.get(1)?,
                    status: r.get(2)?,
                    source_site: r.get(3)?,
                    source_item_id: r.get(4)?,
                    source_url: r.get(5)?,
                    canonical_url: r.get(6)?,
                    source_gone: r.get::<_, i64>(7)? != 0,
                })
            },
        )
        .optional()?;
    Ok(row)
}

pub fn create_item(
    conn: &Connection,
    uid: Option<&str>,
    title: &str,
    source_site: &str,
    source_item_id: Option<&str>,
    source_url: Option<&str>,
    canonical_url: Option<&str>,
    status: &str,
) -> ApiResult<i64> {
    let t = now_iso();
    let uid_val = uid.map(|s| s.to_string()).unwrap_or_else(|| Uuid::new_v4().to_string());
    conn.execute(
        "INSERT INTO items(uid, source_site, source_item_id, source_url, canonical_url, title, status, created_at, updated_at) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        params![uid_val, source_site, source_item_id, source_url, canonical_url, title, status, t, t],
    )?;
    Ok(conn.last_insert_rowid())
}

pub fn upsert_asset(
    conn: &Connection,
    item_id: i64,
    kind: &str,
    container: &str,
    path: &str,
    path_norm: &str,
    root_id: i64,
    size: i64,
    mtime: Option<&str>,
    discovered_by: &str,
) -> ApiResult<(i64, bool)> {
    let t = now_iso();
    let existing: Option<(i64, i64, Option<String>)> = conn
        .query_row(
            "SELECT id, size, mtime FROM assets WHERE path_norm = ?1",
            [path_norm],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;
    if let Some((id, prev_size, prev_mtime)) = existing {
        let same = prev_size == size && prev_mtime.as_deref() == mtime;
        conn.execute(
            "UPDATE assets SET item_id=?1, kind=?2, container=?3, path=?4, root_id=?5, size=?6, mtime=?7, \
             status='present', last_verified_at=?8, index_state=CASE WHEN ?9 THEN index_state ELSE 'pending' END \
             WHERE id=?10",
            params![item_id, kind, container, path, root_id, size, mtime, t, same, id],
        )?;
        crate::routes::domain_a::common::auto_promote_ready_inbox_items(conn, Some(item_id));
        Ok((id, false))
    } else {
        conn.execute(
            "INSERT INTO assets(item_id, kind, container, path, path_norm, root_id, size, mtime, status, discovered_by, first_seen, last_verified_at, index_state) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 'present', ?9, ?10, ?10, 'pending')",
            params![item_id, kind, container, path, path_norm, root_id, size, mtime, discovered_by, t],
        )?;
        let aid = conn.last_insert_rowid();
        crate::routes::domain_a::common::auto_promote_ready_inbox_items(conn, Some(item_id));
        Ok((aid, true))
    }
}

pub fn job_row_to_json(r: &rusqlite::Row<'_>) -> rusqlite::Result<Value> {
    Ok(json!({
        "id": r.get::<_, i64>(0)?,
        "kind": r.get::<_, String>(1)?,
        "item_id": r.get::<_, Option<i64>>(2)?,
        "payload": r.get::<_, Option<String>>(3)?,
        "state": r.get::<_, String>(4)?,
        "attempts": r.get::<_, i64>(5)?,
        "priority": r.get::<_, i64>(6)?,
        "error": r.get::<_, Option<String>>(7)?,
        "created_at": r.get::<_, String>(8)?,
        "started_at": r.get::<_, Option<String>>(9)?,
        "finished_at": r.get::<_, Option<String>>(10)?,
        "holder": r.get::<_, Option<String>>(11)?,
        "lease_until": r.get::<_, Option<String>>(12)?,
        "lease_token": r.get::<_, i64>(13)?,
        "heartbeat_at": r.get::<_, Option<String>>(14)?,
    }))
}

pub const JOB_SELECT_COLS: &str =
    "id, kind, item_id, payload, state, attempts, priority, error, created_at, started_at, finished_at, holder, lease_until, lease_token, heartbeat_at";

pub fn get_job_json(conn: &Connection, id: i64) -> ApiResult<Option<Value>> {
    let sql = format!("SELECT {JOB_SELECT_COLS} FROM jobs WHERE id = ?1");
    let row = conn.query_row(&sql, [id], job_row_to_json).optional()?;
    Ok(row)
}

pub fn create_job(
    conn: &Connection,
    kind: &str,
    item_id: Option<i64>,
    payload: Option<&Value>,
    priority: i64,
) -> ApiResult<Value> {
    if let Some(iid) = item_id {
        let sql = format!(
            "SELECT {JOB_SELECT_COLS} FROM jobs WHERE item_id = ?1 AND kind = ?2 AND state IN ({ACTIVE_JOB_STATES_SQL}) LIMIT 1"
        );
        if let Some(existing) = conn.query_row(&sql, params![iid, kind], job_row_to_json).optional()? {
            return Ok(existing);
        }
    }
    let payload_str = payload.map(|v| v.to_string());
    conn.execute(
        "INSERT INTO jobs(kind, item_id, payload, state, attempts, priority, created_at) VALUES (?1, ?2, ?3, 'queued', 0, ?4, ?5)",
        params![kind, item_id, payload_str, priority, now_iso()],
    )?;
    let id = conn.last_insert_rowid();
    get_job_json(conn, id)?.ok_or_else(|| ApiError(AppError::internal("created job missing")))
}

pub fn resolve_job_transition(state: &str, event: &str, attempts: i64) -> Option<&'static str> {
    match (state, event) {
        ("queued", "start") => Some("resolving"),
        ("queued", "stop") => Some("releasing"),
        ("resolving", "resolve_ok") => Some("fetching"),
        ("resolving", "stop") => Some("releasing"),
        ("fetching", "fetch_ok") => Some("materializing"),
        ("fetching", "stop") => Some("releasing"),
        ("materializing", "commit") => Some("indexing"),
        ("materializing", "stop") => Some("releasing"),
        ("indexing", "index_ok") => Some("matching"),
        ("indexing", "stop") => Some("releasing"),
        ("matching", "match_ok") => Some("releasing_done"),
        ("matching", "stop") => Some("releasing"),
        ("releasing", "fail") => Some("failed"),
        ("releasing", "hold") => Some("paused"),
        ("releasing", "cancel_apply") => Some("cancelled"),
        ("releasing", "give_up") => Some("abandoned"),
        ("releasing_done", "succeed") => Some("done"),
        ("paused", "resume") => Some("queued"),
        ("failed", "retry") => {
            if attempts < MAX_ATTEMPTS {
                Some("queued")
            } else {
                Some("abandoned")
            }
        }
        ("failed", "abandon") => Some("abandoned"),
        _ => None,
    }
}

pub fn transition_job(conn: &Connection, id: i64, event: &str, detail: Option<&str>) -> ApiResult<Value> {
    let row: Option<(String, i64, Option<String>, Option<String>)> = conn
        .query_row(
            "SELECT state, attempts, started_at, error FROM jobs WHERE id = ?1",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .optional()?;
    let Some((state, attempts, started_at, prev_error)) = row else {
        return Err(ApiError(AppError::not_found("job not found")));
    };
    let Some(to) = resolve_job_transition(&state, event, attempts) else {
        return Err(ApiError(AppError::new(
            "INVALID_TRANSITION",
            format!("非法转移: {state} --{event}-->"),
            409,
        )));
    };
    let t = now_iso();
    let new_attempts = if event == "retry" && to == "queued" {
        attempts + 1
    } else {
        attempts
    };
    let new_started = started_at.or_else(|| if to == "resolving" { Some(t.clone()) } else { None });
    let finished = if matches!(to, "done" | "cancelled" | "abandoned" | "failed") {
        Some(t.clone())
    } else {
        None
    };
    let err_val = if to == "failed" {
        detail.map(|s| s.to_string()).or(prev_error)
    } else if to == "done" {
        None
    } else {
        prev_error
    };
    let release: i64 = if matches!(to, "done" | "failed" | "cancelled" | "abandoned" | "paused") {
        1
    } else {
        0
    };
    let changes = conn.execute(
        "UPDATE jobs SET state=?1, attempts=?2, started_at=?3, finished_at=?4, error=?5, \
         holder=CASE WHEN ?6=1 THEN NULL ELSE holder END, lease_until=CASE WHEN ?6=1 THEN NULL ELSE lease_until END \
         WHERE id=?7 AND state=?8",
        params![to, new_attempts, new_started, finished, err_val, release, id, state],
    )?;
    if changes != 1 {
        return Err(ApiError(AppError::conflict("状态已被并发修改")));
    }
    conn.execute(
        "INSERT INTO job_events(job_id, at, from_state, to_state, event, detail) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![id, t, state, to, event, detail],
    )?;
    get_job_json(conn, id)?.ok_or_else(|| ApiError(AppError::internal("job vanished")))
}

pub fn load_item_detail_json(conn: &Connection, item_id: i64) -> ApiResult<Option<Value>> {
    let item: Option<Value> = conn
        .query_row(
            "SELECT id, uid, source_site, source_item_id, source_url, canonical_url, title, title_ja, \
             shop_name, shop_subdomain, author, price_text, price_yen, purchased, purchased_at, published_at, \
             category_name, category_parent, description, adult, status, rating, favorite, notes, cover_image_id, \
             compat_declared_count, id_confidence, id_match_method, source_gone, last_checked_at, \
             cat_id, cat_sub_id, cat_source, cat_confidence, cat_reason, cat_evidence, cat_assigned_at, \
             created_at, updated_at FROM items WHERE id = ?1",
            [item_id],
            |r| {
                Ok(json!({
                    "id": r.get::<_, i64>(0)?,
                    "uid": r.get::<_, String>(1)?,
                    "source_site": r.get::<_, String>(2)?,
                    "source_item_id": r.get::<_, Option<String>>(3)?,
                    "source_url": r.get::<_, Option<String>>(4)?,
                    "canonical_url": r.get::<_, Option<String>>(5)?,
                    "title": r.get::<_, String>(6)?,
                    "title_ja": r.get::<_, Option<String>>(7)?,
                    "shop_name": r.get::<_, Option<String>>(8)?,
                    "shop_subdomain": r.get::<_, Option<String>>(9)?,
                    "author": r.get::<_, Option<String>>(10)?,
                    "price_text": r.get::<_, Option<String>>(11)?,
                    "price_yen": r.get::<_, Option<i64>>(12)?,
                    "purchased": r.get::<_, i64>(13)?,
                    "purchased_at": r.get::<_, Option<String>>(14)?,
                    "published_at": r.get::<_, Option<String>>(15)?,
                    "category_name": r.get::<_, Option<String>>(16)?,
                    "category_parent": r.get::<_, Option<String>>(17)?,
                    "description": r.get::<_, Option<String>>(18)?,
                    "adult": r.get::<_, i64>(19)?,
                    "status": r.get::<_, String>(20)?,
                    "rating": r.get::<_, Option<i64>>(21)?,
                    "favorite": r.get::<_, i64>(22)?,
                    "notes": r.get::<_, Option<String>>(23)?,
                    "cover_image_id": r.get::<_, Option<i64>>(24)?,
                    "compat_declared_count": r.get::<_, Option<i64>>(25)?,
                    "id_confidence": r.get::<_, Option<f64>>(26)?,
                    "id_match_method": r.get::<_, Option<String>>(27)?,
                    "source_gone": r.get::<_, i64>(28)?,
                    "last_checked_at": r.get::<_, Option<String>>(29)?,
                    "cat_id": r.get::<_, Option<String>>(30)?,
                    "cat_sub_id": r.get::<_, Option<String>>(31)?,
                    "cat_source": r.get::<_, Option<String>>(32)?,
                    "cat_confidence": r.get::<_, Option<f64>>(33)?,
                    "cat_reason": r.get::<_, Option<String>>(34)?,
                    "cat_evidence": r.get::<_, Option<String>>(35)?,
                    "cat_assigned_at": r.get::<_, Option<String>>(36)?,
                    "created_at": r.get::<_, String>(37)?,
                    "updated_at": r.get::<_, String>(38)?,
                }))
            },
        )
        .optional()?;
    let Some(item) = item else {
        return Ok(None);
    };
    let mut assets_stmt = conn.prepare(
        "SELECT id, item_id, kind, container, path, path_norm, root_id, size, mtime, sha256, sha256_state, \
         status, discovered_by, first_seen, last_verified_at, index_state, index_error, indexed_at \
         FROM assets WHERE item_id = ?1 ORDER BY id",
    )?;
    let assets: Vec<Value> = assets_stmt
        .query_map([item_id], |r| {
            Ok(json!({
                "id": r.get::<_, i64>(0)?,
                "item_id": r.get::<_, i64>(1)?,
                "kind": r.get::<_, String>(2)?,
                "container": r.get::<_, String>(3)?,
                "path": r.get::<_, String>(4)?,
                "path_norm": r.get::<_, String>(5)?,
                "root_id": r.get::<_, i64>(6)?,
                "size": r.get::<_, i64>(7)?,
                "mtime": r.get::<_, Option<String>>(8)?,
                "sha256": r.get::<_, Option<String>>(9)?,
                "sha256_state": r.get::<_, String>(10)?,
                "status": r.get::<_, String>(11)?,
                "discovered_by": r.get::<_, String>(12)?,
                "first_seen": r.get::<_, String>(13)?,
                "last_verified_at": r.get::<_, Option<String>>(14)?,
                "index_state": r.get::<_, String>(15)?,
                "index_error": r.get::<_, Option<String>>(16)?,
                "indexed_at": r.get::<_, Option<String>>(17)?,
            }))
        })?
        .filter_map(|r| r.ok())
        .collect();
    let mut images_stmt = conn.prepare(
        "SELECT id, item_id, role, origin, source_url, file_path, thumb_path, width, height, bytes, position \
         FROM item_images WHERE item_id = ?1 ORDER BY position, id",
    )?;
    let images: Vec<Value> = images_stmt
        .query_map([item_id], |r| {
            Ok(json!({
                "id": r.get::<_, i64>(0)?,
                "item_id": r.get::<_, i64>(1)?,
                "role": r.get::<_, String>(2)?,
                "origin": r.get::<_, String>(3)?,
                "source_url": r.get::<_, Option<String>>(4)?,
                "file_path": r.get::<_, Option<String>>(5)?,
                "thumb_path": r.get::<_, Option<String>>(6)?,
                "width": r.get::<_, Option<i64>>(7)?,
                "height": r.get::<_, Option<i64>>(8)?,
                "bytes": r.get::<_, Option<i64>>(9)?,
                "position": r.get::<_, i64>(10)?,
            }))
        })?
        .filter_map(|r| r.ok())
        .collect();
    let mut tags_stmt = conn.prepare(
        "SELECT t.id, t.name, t.namespace, t.color, it.source \
         FROM tags t JOIN item_tags it ON it.tag_id = t.id WHERE it.item_id = ?1 ORDER BY t.sort, t.name",
    )?;
    let tags: Vec<Value> = tags_stmt
        .query_map([item_id], |r| {
            Ok(json!({
                "id": r.get::<_, i64>(0)?,
                "name": r.get::<_, String>(1)?,
                "namespace": r.get::<_, Option<String>>(2)?,
                "color": r.get::<_, Option<String>>(3)?,
                "source": r.get::<_, String>(4)?,
            }))
        })?
        .filter_map(|r| r.ok())
        .collect();
    let mut avatars_stmt = conn.prepare(
        "SELECT a.id, a.name, a.kind, ia.match, ia.confidence, ia.evidence, ia.source \
         FROM avatars a JOIN item_avatars ia ON ia.avatar_id = a.id WHERE ia.item_id = ?1 ORDER BY ia.confidence DESC, a.sort, a.name",
    )?;
    let avatars: Vec<Value> = avatars_stmt
        .query_map([item_id], |r| {
            Ok(json!({
                "id": r.get::<_, i64>(0)?,
                "name": r.get::<_, String>(1)?,
                "kind": r.get::<_, String>(2)?,
                "match": r.get::<_, String>(3)?,
                "confidence": r.get::<_, f64>(4)?,
                "evidence": r.get::<_, Option<String>>(5)?,
                "source": r.get::<_, String>(6)?,
            }))
        })?
        .filter_map(|r| r.ok())
        .collect();
    let mut coll_stmt = conn.prepare(
        "SELECT c.id, c.name, c.kind FROM collections c JOIN collection_items ci ON ci.collection_id = c.id WHERE ci.item_id = ?1 ORDER BY c.sort, c.name",
    )?;
    let collections: Vec<Value> = coll_stmt
        .query_map([item_id], |r| {
            Ok(json!({
                "id": r.get::<_, i64>(0)?,
                "name": r.get::<_, String>(1)?,
                "kind": r.get::<_, String>(2)?,
            }))
        })?
        .filter_map(|r| r.ok())
        .collect();

    Ok(Some(json!({
        "item": item,
        "assets": assets,
        "images": images,
        "tags": tags,
        "avatars": avatars,
        "collections": collections,
    })))
}

pub fn basename_str(p: &str) -> String {
    let norm = p.replace('\\', "/");
    let trimmed = norm.trim_end_matches('/');
    trimmed.rsplit('/').next().unwrap_or(trimmed).to_string()
}

pub fn ext_lowercase(p: &str) -> String {
    let b = basename_str(p);
    match b.rfind('.') {
        Some(idx) if idx > 0 && idx + 1 < b.len() => b[idx + 1..].to_ascii_lowercase(),
        _ => String::new(),
    }
}

pub fn stem_str(p: &str) -> String {
    let b = basename_str(p);
    match b.rfind('.') {
        Some(idx) if idx > 0 => b[..idx].to_string(),
        _ => b,
    }
}

pub fn is_absolute_path(p: &str) -> bool {
    if p.starts_with('/') || p.starts_with("\\\\") {
        return true;
    }
    let bytes = p.as_bytes();
    bytes.len() >= 3 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' && (bytes[2] == b'\\' || bytes[2] == b'/')
}

pub fn parse_positive_id(raw: &str, label: &str) -> ApiResult<i64> {
    let id = raw
        .parse::<i64>()
        .map_err(|_| ApiError(AppError::invalid(format!("{label} 非法"))))?;
    if id <= 0 {
        return Err(ApiError(AppError::invalid(format!("{label} 非法"))));
    }
    Ok(id)
}

pub fn parse_price_yen(price_text: Option<&str>) -> Option<i64> {
    let s = price_text?;
    let digits: String = s.chars().filter(|c| c.is_ascii_digit()).collect();
    if digits.is_empty() {
        return None;
    }
    digits.parse::<i64>().ok()
}

pub fn attach_booth_meta_best_effort(conn: &Connection, item_id: i64, meta: &av_core::booth::BoothItemMeta) {
    let t = now_iso();
    let price_yen = parse_price_yen(meta.price.as_deref());
    let _ = conn.execute(
        "UPDATE items SET \
         title = CASE WHEN title = '' OR title = ?1 THEN ?2 ELSE title END, \
         shop_name = COALESCE(?3, shop_name), \
         author = COALESCE(?4, author), \
         price_text = COALESCE(?5, price_text), \
         price_yen = COALESCE(?6, price_yen), \
         category_name = COALESCE(?7, category_name), \
         description = COALESCE(?8, description), \
         source_url = COALESCE(?9, source_url), \
         canonical_url = COALESCE(?9, canonical_url), \
         last_checked_at = ?10, updated_at = ?10 \
         WHERE id = ?11",
        params![
            meta.item_id,
            meta.title,
            meta.shop_name,
            meta.author,
            meta.price,
            price_yen,
            meta.category_name,
            meta.description,
            meta.canonical_url,
            t,
            item_id,
        ],
    );
    let proj = json!({
        "itemId": meta.item_id,
        "url": meta.canonical_url,
        "title": meta.title,
        "priceText": meta.price,
        "images": meta.images,
        "files": meta.files.iter().map(|f| &f.name).collect::<Vec<_>>(),
    });
    let files_json = serde_json::to_string(
        &meta
            .files
            .iter()
            .map(|f| json!({ "name": f.name, "size": f.size_text }))
            .collect::<Vec<_>>(),
    )
    .unwrap_or_else(|_| "[]".to_string());
    let img_json = serde_json::to_string(&meta.images).unwrap_or_else(|_| "[]".to_string());
    let _ = conn.execute(
        "INSERT INTO source_snapshots(item_id, captured_at, provider, json_hash, files_json, price_text, image_urls_json) \
         VALUES (?1, ?2, 'booth', ?3, ?4, ?5, ?6)",
        params![
            item_id,
            t,
            sha256_text(&proj.to_string()),
            files_json,
            meta.price,
            img_json,
        ],
    );
    if !meta.tags.is_empty() {
        let _ = crate::routes::domain_a::common::attach_tags(conn, item_id, &meta.tags, "auto");
    }
    let _ = crate::routes::domain_a::classify::match_item_avatars_db(conn, item_id);
    let _ = crate::routes::domain_a::classify::apply_category_evidence(conn, item_id, true);
    crate::routes::domain_a::common::mark_search_dirty(conn, item_id);
}
