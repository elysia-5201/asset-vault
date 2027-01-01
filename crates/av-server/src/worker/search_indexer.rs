use crate::routes::domain_a::common::{
    get_setting, reindex_item_search, SEARCH_INDEX_VERSION, SEARCH_PAUSE_KEY,
};
use crate::state::AppState;
use rusqlite::{params, OptionalExtension};
use serde_json::{json, Value};
use std::path::Path;
use std::sync::atomic::Ordering;
use std::time::Duration;
use tokio::sync::watch;

use super::handlers::import::index_asset_contents;
use super::lease::ClaimedJob;
use super::{mark_search_dirty, wait_or_shutdown};

const SEARCH_IDLE_MS: u64 = 1500;
const SEARCH_BUSY_MS: u64 = 50;
const SEARCH_BATCH_SIZE: i64 = 12;

// =====================================================================
// 1. Search FTS5 Indexer (`search_dirty` drain)
// =====================================================================

pub(super) async fn run_search_loop(state: AppState, mut shutdown_rx: watch::Receiver<bool>) {
    loop {
        if *shutdown_rx.borrow() {
            break;
        }
        let busy = if state.search_paused.load(Ordering::Relaxed) {
            false
        } else {
            let db = state.db.clone();
            match tokio::task::spawn_blocking(move || drain_search_dirty_batch(&db)).await {
                Ok(n) => n > 0,
                Err(e) => {
                    tracing::warn!("search worker join error: {e}");
                    false
                }
            }
        };
        let delay = if busy {
            Duration::from_millis(SEARCH_BUSY_MS)
        } else {
            Duration::from_millis(SEARCH_IDLE_MS)
        };
        if wait_or_shutdown(&mut shutdown_rx, delay).await {
            break;
        }
    }
}

fn drain_search_dirty_batch(db: &av_db::pool::DbPool) -> usize {
    let Ok(conn) = db.conn() else {
        return 0;
    };
    if get_setting(&conn, SEARCH_PAUSE_KEY).as_deref() == Some("1") {
        return 0;
    }
    let item_ids: Vec<i64> = {
        let Ok(mut stmt) = conn.prepare(
            "SELECT item_id FROM search_dirty WHERE failures = 0 ORDER BY item_id ASC LIMIT ?1",
        ) else {
            return 0;
        };
        stmt.query_map([SEARCH_BATCH_SIZE], |r| r.get::<_, i64>(0))
            .ok()
            .map(|it| it.filter_map(|r| r.ok()).collect())
            .unwrap_or_default()
    };
    let count = item_ids.len();
    for item_id in item_ids {
        if let Err(e) = reindex_item_search(&conn, item_id) {
            tracing::warn!("search reindex failed for item {item_id}: {e}");
            let _ = conn.execute(
                "UPDATE search_dirty SET failures = failures + 1, error = ?1 WHERE item_id = ?2",
                params![e.to_string(), item_id],
            );
        }
    }
    count
}

// ---------- Search rebuild / repair / reindex ----------

pub(super) async fn handle_search_job(state: &AppState, job: &ClaimedJob) -> Result<Value, String> {
    let db = state.db.clone();
    let kind = job.kind.clone();
    let item_id = job.item_id;
    let payload = job.payload.clone();
    tokio::task::spawn_blocking(move || -> Result<Value, String> {
        let conn = db.conn().map_err(|e| e.to_string())?;
        let maint = payload
            .get("searchMaintenance")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        if kind == "repair_search" || maint == "repair" {
            let queued = conn
                .execute(
                    "INSERT INTO search_dirty(item_id, failures, error, refresh_only) \
                     SELECT i.id, 0, NULL, 0 FROM items i WHERE i.status <> 'trashed' \
                     AND NOT EXISTS (SELECT 1 FROM search_documents d WHERE d.item_id = i.id AND d.version = ?1) \
                     ON CONFLICT(item_id) DO UPDATE SET failures = 0, error = NULL",
                    [SEARCH_INDEX_VERSION],
                )
                .map_err(|e| e.to_string())?;
            let _ = conn.execute(
                "UPDATE search_dirty SET failures = 0, error = NULL WHERE failures > 0",
                [],
            );
            return Ok(json!({ "action": "repair_search", "queued": queued }));
        }
        if kind == "rebuild_search" || maint == "rebuild" || item_id.is_none() {
            let queued = conn
                .execute(
                    "INSERT INTO search_dirty(item_id, failures, error, refresh_only) \
                     SELECT id, 0, NULL, 0 FROM items WHERE status <> 'trashed' \
                     ON CONFLICT(item_id) DO UPDATE SET failures = 0, error = NULL, refresh_only = 0",
                    [],
                )
                .map_err(|e| e.to_string())?;
            return Ok(json!({ "action": "rebuild_search", "queued": queued }));
        }
        let Some(iid) = item_id else {
            return Err("Missing itemId for search index task".to_string());
        };
        let mut indexed_entries = 0usize;
        if let Some(asset_id) = payload.get("assetId").and_then(|v| v.as_i64()) {
            let asset_row: Option<(String, String)> = conn
                .query_row(
                    "SELECT path, container FROM assets WHERE id = ?1",
                    [asset_id],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()
                .map_err(|e| e.to_string())?;
            if let Some((ap, container)) = asset_row {
                if Path::new(&ap).is_file() {
                    indexed_entries = index_asset_contents(&conn, asset_id, Path::new(&ap), &container);
                }
            }
        }
        mark_search_dirty(&conn, iid);
        reindex_item_search(&conn, iid).map_err(|e| e.to_string())?;
        Ok(json!({
            "action": "reindex",
            "itemId": iid,
            "indexedEntries": indexed_entries,
        }))
    })
    .await
    .map_err(|e| e.to_string())?
}
