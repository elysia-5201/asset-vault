use av_core::error::{AppError, AppResult};
use rusqlite::Connection;
use std::collections::HashSet;

pub const SCHEMA_VERSION: i64 = 16;
pub const SCHEMA_SQL: &str = include_str!("schema.sql");

fn table_columns(conn: &Connection, table: &str) -> AppResult<HashSet<String>> {
    let mut stmt = conn
        .prepare(&format!("PRAGMA table_info({table})"))
        .map_err(|e| AppError::internal(format!("pragma table_info({table}): {e}")))?;
    let rows = stmt
        .query_map([], |row| row.get::<_, String>(1))
        .map_err(|e| AppError::internal(format!("table_info query: {e}")))?;
    let mut set = HashSet::new();
    for name in rows.flatten() {
        set.insert(name);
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
    ("items", "title_zh", "TEXT"),
    ("items", "description_zh", "TEXT"),
    ("items", "is_universal", "INTEGER NOT NULL DEFAULT 0"),
    ("items", "universal_source", "TEXT"),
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
    ("agent_messages", "thinking", "TEXT"),
    ("agent_messages", "attachments_json", "TEXT"),
    ("agent_messages", "prompt_tokens", "INTEGER NOT NULL DEFAULT 0"),
    ("agent_messages", "completion_tokens", "INTEGER NOT NULL DEFAULT 0"),
    ("agent_messages", "reasoning_tokens", "INTEGER NOT NULL DEFAULT 0"),
    ("agent_threads", "title_locked", "INTEGER NOT NULL DEFAULT 0"),
    ("agent_threads", "context_summary", "TEXT"),
    ("agent_threads", "compacted_before_id", "INTEGER NOT NULL DEFAULT 0"),
    ("agent_threads", "last_prompt_tokens", "INTEGER NOT NULL DEFAULT 0"),
    ("agent_threads", "total_prompt_tokens", "INTEGER NOT NULL DEFAULT 0"),
    ("agent_threads", "total_completion_tokens", "INTEGER NOT NULL DEFAULT 0"),
    ("agent_threads", "total_reasoning_tokens", "INTEGER NOT NULL DEFAULT 0"),
    ("agent_threads", "goal_json", "TEXT"),
    ("agent_threads", "goal_revision", "INTEGER NOT NULL DEFAULT 0"),
    ("agent_threads", "last_context_breakdown_json", "TEXT"),
];

pub fn migrate(conn: &Connection) -> AppResult<()> {
    if !table_columns(conn, "schema_meta")?.is_empty() {
        let existing: Option<String> = conn
            .query_row("SELECT value FROM schema_meta WHERE key = 'version'", [], |r| r.get(0))
            .ok();
        if let Some(ver) = existing.and_then(|s| s.trim().parse::<i64>().ok()) {
            if ver > SCHEMA_VERSION {
                return Err(AppError::internal(format!(
                    "Database schema version {ver} is newer than supported version {SCHEMA_VERSION}; please upgrade AssetVault"
                )));
            }
        }
    }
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

    conn.execute_batch(
        r#"
        CREATE TABLE IF NOT EXISTS agent_threads (
          id INTEGER PRIMARY KEY AUTOINCREMENT,
          project_key TEXT NOT NULL,
          project_name TEXT NOT NULL DEFAULT '',
          title TEXT NOT NULL DEFAULT '新对话',
          title_locked INTEGER NOT NULL DEFAULT 0,
          context_summary TEXT,
          compacted_before_id INTEGER NOT NULL DEFAULT 0,
          last_prompt_tokens INTEGER NOT NULL DEFAULT 0,
          total_prompt_tokens INTEGER NOT NULL DEFAULT 0,
          total_completion_tokens INTEGER NOT NULL DEFAULT 0,
          total_reasoning_tokens INTEGER NOT NULL DEFAULT 0,
          goal_json TEXT,
          goal_revision INTEGER NOT NULL DEFAULT 0,
          last_context_breakdown_json TEXT,
          created_at TEXT NOT NULL,
          updated_at TEXT NOT NULL
        );
        CREATE INDEX IF NOT EXISTS ix_agent_threads_project ON agent_threads(project_key, updated_at DESC);

        CREATE TABLE IF NOT EXISTS agent_messages (
          id INTEGER PRIMARY KEY AUTOINCREMENT,
          thread_id INTEGER NOT NULL REFERENCES agent_threads(id) ON DELETE CASCADE,
          role TEXT NOT NULL,
          content TEXT NOT NULL DEFAULT '',
          thinking TEXT,
          tool_calls_json TEXT,
          attachments_json TEXT,
          prompt_tokens INTEGER NOT NULL DEFAULT 0,
          completion_tokens INTEGER NOT NULL DEFAULT 0,
          reasoning_tokens INTEGER NOT NULL DEFAULT 0,
          created_at TEXT NOT NULL
        );
        CREATE INDEX IF NOT EXISTS ix_agent_messages_thread ON agent_messages(thread_id, id ASC);

        CREATE TABLE IF NOT EXISTS agent_usage_logs (
          id INTEGER PRIMARY KEY AUTOINCREMENT,
          thread_id INTEGER,
          provider TEXT NOT NULL DEFAULT '',
          model TEXT NOT NULL DEFAULT '',
          prompt_tokens INTEGER NOT NULL DEFAULT 0,
          completion_tokens INTEGER NOT NULL DEFAULT 0,
          reasoning_tokens INTEGER NOT NULL DEFAULT 0,
          cached_tokens INTEGER NOT NULL DEFAULT 0,
          created_at TEXT NOT NULL
        );
        CREATE INDEX IF NOT EXISTS ix_agent_usage_created ON agent_usage_logs(created_at DESC);
        "#,
    )
    .map_err(|e| AppError::internal(format!("exec agent tables migration: {e}")))?;

    // Seed built-in v4 categories idempotently (never overwrites existing user customizations).
    let now = crate::repo::now_iso();
    for cat in av_core::taxonomy::DEFAULT_TAXONOMY {
        conn.execute(
            "INSERT OR IGNORE INTO categories(id, name, parent_id, sort, enabled, builtin, created_at, updated_at) \
             VALUES (?1, ?2, ?3, ?4, 1, 1, ?5, ?5)",
            rusqlite::params![cat.id, cat.name, cat.parent_id, cat.sort, now],
        )
        .map_err(|e| AppError::internal(format!("seed category {}: {e}", cat.id)))?;
    }

    // Idempotent backfill for universal assets (only touches items never manually decided).
    conn.execute_batch(
        r#"
        UPDATE items
        SET is_universal = 1, universal_source = 'auto'
        WHERE universal_source IS NULL
          AND is_universal = 0
          AND (
            cat_id IN ('shaders', 'tools', 'effects', 'audio', 'ui')
            OR (
              cat_id IN ('animation', 'avatar_features')
              AND NOT EXISTS (
                SELECT 1 FROM item_avatars ia
                WHERE ia.item_id = items.id AND ia.match <> 'exclude'
              )
            )
          );
        "#,
    )
    .map_err(|e| AppError::internal(format!("backfill universal assets: {e}")))?;

    conn.execute(
        "INSERT INTO schema_meta(key, value) VALUES ('version', ?1) ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        [SCHEMA_VERSION.to_string()],
    )
    .map_err(|e| AppError::internal(format!("update schema version: {e}")))?;
    Ok(())
}
