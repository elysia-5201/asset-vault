use crate::pool::DbPool;
use av_core::error::{AppError, AppResult};
use chrono::Utc;
use rusqlite::{params, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub fn now_iso() -> String {
    Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DbStats {
    pub items: i64,
    pub assets: i64,
    pub images: i64,
    pub avatars: i64,
    pub tags: i64,
    pub total_bytes: i64,
    pub missing_assets: i64,
    pub trashed_items: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AssetPathRow {
    pub id: i64,
    pub item_id: i64,
    pub path: String,
    pub status: String,
    pub kind: Option<String>,
    pub size_bytes: Option<i64>,
}

pub fn get_setting(db: &DbPool, key: &str) -> AppResult<Option<String>> {
    let conn = db.conn()?;
    let raw: Option<String> = conn
        .query_row("SELECT value FROM settings WHERE key = ?1", [key], |r| r.get(0))
        .optional()
        .map_err(|e| AppError::internal(format!("get_setting({key}): {e}")))?;
    Ok(raw.map(|v| av_core::secret::unprotect_setting_value(key, &v)))
}

pub fn set_setting(db: &DbPool, key: &str, value: Option<&str>) -> AppResult<()> {
    let conn = db.conn()?;
    match value {
        Some(v) => {
            let stored = av_core::secret::protect_setting_value(key, v);
            conn.execute(
                "INSERT INTO settings(key, value) VALUES (?1, ?2) \
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                params![key, stored],
            )
            .map_err(|e| AppError::internal(format!("set_setting({key}): {e}")))?;
        }
        None => {
            conn.execute("DELETE FROM settings WHERE key = ?1", [key])
                .map_err(|e| AppError::internal(format!("delete_setting({key}): {e}")))?;
        }
    }
    Ok(())
}

pub fn get_asset_path_row(db: &DbPool, asset_id: i64) -> AppResult<Option<AssetPathRow>> {
    let conn = db.conn()?;
    conn.query_row(
        "SELECT id, item_id, path, status, kind, size FROM assets WHERE id = ?1",
        [asset_id],
        |r| {
            Ok(AssetPathRow {
                id: r.get(0)?,
                item_id: r.get(1)?,
                path: r.get(2)?,
                status: r.get(3)?,
                kind: r.get(4)?,
                size_bytes: r.get(5)?,
            })
        },
    )
    .optional()
    .map_err(|e| AppError::internal(format!("get_asset_path_row({asset_id}): {e}")))
}

pub fn stats(db: &DbPool) -> AppResult<DbStats> {
    let conn = db.conn()?;
    let q = |sql: &str| -> AppResult<i64> {
        conn.query_row(sql, [], |r| r.get(0))
            .map_err(|e| AppError::internal(format!("stats query: {e}")))
    };
    Ok(DbStats {
        items: q("SELECT COUNT(*) FROM items WHERE status <> 'trashed'")?,
        assets: q("SELECT COUNT(*) FROM assets WHERE status <> 'trashed'")?,
        images: q("SELECT COUNT(*) FROM item_images")?,
        avatars: q("SELECT COUNT(*) FROM avatars")?,
        tags: q("SELECT COUNT(*) FROM tags")?,
        total_bytes: q("SELECT COALESCE(SUM(size), 0) FROM assets WHERE status = 'present'")?,
        missing_assets: q("SELECT COUNT(*) FROM assets WHERE status = 'missing'")?,
        trashed_items: q("SELECT COUNT(*) FROM items WHERE status = 'trashed'")?,
    })
}

pub fn write_audit(db: &DbPool, action: &str, entity: &str, entity_id: Option<i64>, after: Value) {
    if let Ok(conn) = db.conn() {
        let _ = conn.execute(
            "INSERT INTO audit_log(at, actor, action, entity, entity_id, after_json) VALUES (?1, 'user', ?2, ?3, ?4, ?5)",
            params![now_iso(), action, entity, entity_id.map(|v| v.to_string()), after.to_string()],
        );
    }
}
