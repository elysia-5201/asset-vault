pub mod backups;
pub mod export;
pub mod media;
pub mod settings;
pub mod timeline;
pub mod undo;

use crate::error::ApiResult;
use crate::middleware::{is_loopback_host, is_loopback_origin};
use crate::state::AppState;
use av_core::error::AppError;
use av_db::pool::DbPool;
use av_db::repo::now_iso;
use axum::http::{HeaderMap, Method};
use axum::Router;
use rusqlite::types::ValueRef;
use rusqlite::{params, OptionalExtension, Row};
use serde_json::{json, Map, Value};
use std::path::{Path, PathBuf};

/// Domain B: Media, Media-Cache, Duplicate-Images, Project-Timeline, Backup, Catalog-Export, Settings/System, Tags, Undo.
pub fn router() -> Router<AppState> {
    Router::new()
        .merge(settings::router())
        .merge(media::router())
        .merge(timeline::router())
        .merge(backups::router())
        .merge(export::router())
        .merge(undo::router())
}

/// Read setting directly against schema.sql (`settings(key, value)`).
pub fn get_setting_val(db: &DbPool, key: &str) -> ApiResult<Option<String>> {
    let conn = db.conn()?;
    let val = conn
        .query_row("SELECT value FROM settings WHERE key = ?1", [key], |r| r.get::<_, String>(0))
        .optional()?;
    Ok(val.map(|v| av_core::secret::unprotect_setting_value(key, &v)))
}

/// Write setting directly against schema.sql (`settings(key, value)` without `updated_at`).
pub fn set_setting_val(db: &DbPool, key: &str, value: Option<&str>) -> ApiResult<()> {
    let conn = db.conn()?;
    match value {
        Some(v) => {
            let stored = av_core::secret::protect_setting_value(key, v);
            conn.execute(
                "INSERT INTO settings(key, value) VALUES (?1, ?2) \
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                params![key, stored],
            )?;
        }
        None => {
            conn.execute("DELETE FROM settings WHERE key = ?1", [key])?;
        }
    }
    Ok(())
}

/// Log audit entry matching schema.sql `audit_log(at, actor, action, entity, entity_id, before_json, after_json)`.
pub fn log_audit(
    conn: &rusqlite::Connection,
    action: &str,
    entity: &str,
    entity_id: Option<&str>,
    before: Option<Value>,
    after: Option<Value>,
) {
    let before_s = before.map(|v| v.to_string());
    let after_s = after.map(|v| v.to_string());
    let _ = conn.execute(
        "INSERT INTO audit_log(at, actor, action, entity, entity_id, before_json, after_json) \
         VALUES (?1, 'user', ?2, ?3, ?4, ?5, ?6)",
        params![now_iso(), action, entity, entity_id, before_s, after_s],
    );
}

/// Stats shape matching TS `repo.stats()`.
pub fn db_stats(db: &DbPool) -> ApiResult<Value> {
    let conn = db.conn()?;
    let one = |sql: &str| -> rusqlite::Result<i64> { conn.query_row(sql, [], |r| r.get(0)) };
    let items = one("SELECT COUNT(*) FROM items WHERE status <> 'trashed'")?;
    let assets = one("SELECT COUNT(*) FROM assets WHERE status <> 'trashed'")?;
    let bytes = one("SELECT COALESCE(SUM(size), 0) FROM assets WHERE status <> 'trashed'")?;
    let avatars = one("SELECT COUNT(*) FROM avatars")?;
    let inbox = one("SELECT COUNT(*) FROM items WHERE status = 'inbox'")?;
    let missing = one("SELECT COUNT(*) FROM assets WHERE status = 'missing'")?;

    let mut cat_stmt = conn.prepare(
        "SELECT COALESCE(category_name, '(未分类)') AS name, COUNT(*) AS count \
         FROM items WHERE status <> 'trashed' GROUP BY 1 ORDER BY count DESC LIMIT 40",
    )?;
    let by_category: Vec<Value> = cat_stmt
        .query_map([], |r| {
            Ok(json!({ "name": r.get::<_, String>(0)?, "count": r.get::<_, i64>(1)? }))
        })?
        .filter_map(|r| r.ok())
        .collect();

    let mut av_stmt = conn.prepare(
        "SELECT a.id, a.name, COUNT(ia.item_id) AS count \
         FROM avatars a \
         JOIN item_avatars ia ON ia.avatar_id = a.id \
         JOIN items i ON i.id = ia.item_id AND i.status <> 'trashed' \
         GROUP BY a.id ORDER BY count DESC LIMIT 60",
    )?;
    let by_avatar: Vec<Value> = av_stmt
        .query_map([], |r| {
            Ok(json!({
                "id": r.get::<_, i64>(0)?,
                "name": r.get::<_, String>(1)?,
                "count": r.get::<_, i64>(2)?
            }))
        })?
        .filter_map(|r| r.ok())
        .collect();

    Ok(json!({
        "items": items,
        "assets": assets,
        "bytes": bytes,
        "avatars": avatars,
        "inbox": inbox,
        "missing": missing,
        "byCategory": by_category,
        "byAvatar": by_avatar,
    }))
}

pub fn download_root_of(db: &DbPool, data_dir: &Path) -> String {
    if let Ok(Some(saved)) = get_setting_val(db, "download_root") {
        let trimmed = saved.trim();
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
    }
    data_dir.join("downloads").to_string_lossy().into_owned()
}

pub fn value_ref_to_json(v: ValueRef<'_>) -> Value {
    match v {
        ValueRef::Null => Value::Null,
        ValueRef::Integer(i) => Value::from(i),
        ValueRef::Real(f) => serde_json::Number::from_f64(f)
            .map(Value::Number)
            .unwrap_or(Value::Null),
        ValueRef::Text(bytes) => Value::String(String::from_utf8_lossy(bytes).into_owned()),
        ValueRef::Blob(bytes) => Value::String(hex::encode(bytes)),
    }
}

pub fn row_to_json(row: &Row<'_>, col_names: &[String]) -> rusqlite::Result<Value> {
    let mut map = Map::with_capacity(col_names.len());
    for (idx, name) in col_names.iter().enumerate() {
        let val = value_ref_to_json(row.get_ref(idx)?);
        map.insert(name.clone(), val);
    }
    Ok(Value::Object(map))
}

pub fn query_all_json(
    conn: &rusqlite::Connection,
    sql: &str,
    params: &[&dyn rusqlite::ToSql],
) -> rusqlite::Result<Vec<Value>> {
    let mut stmt = conn.prepare(sql)?;
    let col_names: Vec<String> = stmt.column_names().iter().map(|s| s.to_string()).collect();
    let rows = stmt.query_map(params, |r| row_to_json(r, &col_names))?;
    let mut out = Vec::new();
    for r in rows {
        out.push(r?);
    }
    Ok(out)
}

pub fn is_loopback_request(headers: &HeaderMap) -> bool {
    if let Some(host) = headers.get("host").and_then(|v| v.to_str().ok()) {
        if !is_loopback_host(host) {
            return false;
        }
    }
    if let Some(origin) = headers.get("origin").and_then(|v| v.to_str().ok()) {
        if !is_loopback_origin(origin) {
            return false;
        }
    }
    true
}

pub fn assert_same_local_origin(headers: &HeaderMap, method: &Method, msg: &str) -> Result<(), AppError> {
    let host = headers.get("host").and_then(|v| v.to_str().ok()).unwrap_or("");
    if !host.is_empty() && !is_loopback_host(host) {
        return Err(AppError::new("ORIGIN_DENIED", msg, 403));
    }
    if method != Method::GET && method != Method::HEAD && method != Method::OPTIONS {
        if let Some(origin) = headers.get("origin").and_then(|v| v.to_str().ok()) {
            if !is_loopback_origin(origin) {
                return Err(AppError::new("ORIGIN_DENIED", msg, 403));
            }
        }
    }
    Ok(())
}

/// Strip Windows verbatim prefix `\\?\` so canonical paths match Node's `fs.realpath()`.
pub fn clean_realpath(path: &Path) -> std::io::Result<PathBuf> {
    let canon = std::fs::canonicalize(path)?;
    Ok(strip_verbatim_prefix(canon))
}

pub fn strip_verbatim_prefix(p: PathBuf) -> PathBuf {
    let s = p.to_string_lossy();
    if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
        return PathBuf::from(format!(r"\\{rest}"));
    }
    if let Some(rest) = s.strip_prefix(r"\\?\") {
        return PathBuf::from(rest);
    }
    p
}
