use av_core::error::{AppError, AppResult};
use rusqlite::Connection;
use std::collections::HashSet;

pub const SCHEMA_VERSION: i64 = 14;
pub const SCHEMA_SQL: &str = include_str!("../../../apps/server/src/db/schema.sql");

fn table_columns(conn: &Connection, table: &str) -> AppResult<HashSet<String>> {
    let mut stmt = conn
        .prepare(&format!("PRAGMA table_info({table})"))
        .map_err(|e| AppError::internal(format!("pragma table_info({table}): {e}")))?;
    let rows = stmt
        .query_map([], |row| row.get::<_, String>(1))
        .map_err(|e| AppError::internal(format!("table_info query: {e}")))?;
    let mut set = HashSet::new();
    for r in rows {
        if let Ok(name) = r {
            set.insert(name);
        }
    }
    Ok(set)
}

const COLUMN_MIGRATIONS: &[(&str, &str, &str)] = &[
    ("loadouts", "cover_image_id", "INTEGER"),
    ("loadouts", "avatar_version", "TEXT"),
    ("loadout_items", "package_pin_json", "TEXT"),
    ("items", "cat_id", "TEXT"),
    ("items", "cat_sub_id", "TEXT"),
    ("items", "cat_source", "TEXT"),
    ("items", "cat_confidence", "REAL"),
    ("items", "cat_reason", "TEXT"),
    ("items", "cat_evidence", "TEXT"),
    ("items", "cat_assigned_at", "TEXT"),
    ("items", "cat_suggest_id", "TEXT"),
    ("items", "cat_suggest_sub_id", "TEXT"),
    ("items", "cat_suggest_confidence", "REAL"),
    ("items", "cat_suggest_reason", "TEXT"),
    ("items", "cat_suggest_evidence", "TEXT"),
    ("items", "cat_suggest_at", "TEXT"),
    ("assets", "index_state", "TEXT NOT NULL DEFAULT 'pending'"),
    ("assets", "index_error", "TEXT"),
    ("assets", "indexed_at", "TEXT"),
    ("assets", "content_version", "TEXT"),
    ("assets", "archive_listing", "TEXT"),
    ("jobs", "holder", "TEXT"),
    ("jobs", "lease_until", "TEXT"),
    ("jobs", "lease_token", "INTEGER NOT NULL DEFAULT 0"),
    ("jobs", "heartbeat_at", "TEXT"),
    ("cache_entries", "weak", "INTEGER NOT NULL DEFAULT 0"),
    ("index_tasks", "owner", "TEXT"),
    ("index_tasks", "lease_token", "INTEGER NOT NULL DEFAULT 0"),
    ("index_tasks", "job_id", "INTEGER"),
    ("import_plans", "risk_json", "TEXT"),
    ("import_plans", "risk_state", "TEXT"),
    ("import_plans", "source_snapshot_json", "TEXT"),
    ("import_runs", "verification_scope", "TEXT"),
    ("import_runs", "checked_count", "INTEGER NOT NULL DEFAULT 0"),
    ("import_runs", "expected_count", "INTEGER NOT NULL DEFAULT 0"),
];

pub fn migrate(conn: &Connection) -> AppResult<()> {
    for &(table, col, ddl) in COLUMN_MIGRATIONS {
        let cols = table_columns(conn, table)?;
        if cols.is_empty() || cols.contains(col) {
            continue;
        }
        conn.execute(&format!("ALTER TABLE {table} ADD COLUMN {col} {ddl}"), [])
            .map_err(|e| AppError::internal(format!("alter {table}.{col}: {e}")))?;
    }
    conn.execute_batch(SCHEMA_SQL)
        .map_err(|e| AppError::internal(format!("exec schema.sql: {e}")))?;

    conn.execute(
        "INSERT INTO schema_meta(key, value) VALUES ('version', ?1) ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        [SCHEMA_VERSION.to_string()],
    )
    .map_err(|e| AppError::internal(format!("update schema version: {e}")))?;
    Ok(())
}
