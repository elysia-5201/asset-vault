use crate::routes::domain_a::common::{
    attach_tags, get_setting, reindex_item_search, SEARCH_INDEX_VERSION, SEARCH_PAUSE_KEY,
};
use crate::routes::domain_c::common::{
    basename_str, create_item, ensure_root, ext_lowercase, find_matching_root_id,
    get_item_by_source, iso_from_system_time, parse_price_yen, resolve_root_id,
    sha256_file_bounded, sha256_text, stem_str, upsert_asset,
};
use crate::routes::domain_d::common::{
    base_name, safe_json_opt, unity_endpoint_plan, unity_project_guard,
    UnityMcpClient,
};
use crate::state::AppState;
use av_core::archive::{
    extract_archive_entry_to_file, is_archive_container, list_archive_entries,
    list_unitypackage_assets,
};
use av_core::booth::{extract_booth_id, is_allowed_booth_url, BoothItemMeta};
use av_core::images::{make_thumbnail, probe_image};
use av_core::pathnorm::{is_sub_path, normalize_path, path_key};
use av_db::repo::now_iso;
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::time::{Duration, SystemTime};
use tokio::sync::watch;
use tokio::task::JoinHandle;

const SEARCH_IDLE_MS: u64 = 1500;
const SEARCH_BUSY_MS: u64 = 50;
const SEARCH_BATCH_SIZE: i64 = 12;

const JOB_IDLE_MS: u64 = 1000;
const JOB_BUSY_MS: u64 = 100;

const MAX_GALLERY_IMAGES: usize = 40;
const MAX_IMAGE_PIXELS: u64 = 64_000_000;
const LARGE_IMAGE_BYTES: usize = 128 * 1024;
const WORKER_HOLDER: &str = "rust-worker";

const FAST_JOB_KINDS: &[&str] = &[
    "import_url",
    "check_update",
    "rebuild_search",
    "repair_search",
    "reindex",
    "match_avatars",
    "translate_library",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum JobLane {
    Fast,
    Heavy,
}

struct ClaimedJob {
    id: i64,
    kind: String,
    item_id: Option<i64>,
    payload: Value,
    lease_token: i64,
}

fn recover_orphaned_jobs(db: &av_db::pool::DbPool) {
    let Ok(conn) = db.conn() else { return };
    let t = now_iso();
    if let Ok(n) = conn.execute(
        "UPDATE jobs SET state = 'queued', holder = NULL, lease_until = NULL, heartbeat_at = ?1 \
         WHERE state = 'resolving' AND holder = ?2",
        params![t, WORKER_HOLDER],
    ) {
        if n > 0 {
            tracing::warn!("Recovered {n} orphaned resolving job(s) back to queued on worker startup");
        }
    }
}

fn recover_expired_leases(db: &av_db::pool::DbPool) -> usize {
    let Ok(conn) = db.conn() else { return 0 };
    let t = now_iso();
    let n = conn
        .execute(
            "UPDATE jobs SET state = 'queued', holder = NULL, lease_until = NULL, heartbeat_at = ?1 \
             WHERE state = 'resolving' AND lease_until IS NOT NULL AND lease_until < ?1",
            params![t],
        )
        .unwrap_or(0);
    if n > 0 {
        tracing::warn!("Requeued {n} expired-lease job(s) past lease_until");
    }
    n
}

/// Spawn the lightweight background worker (FTS5 indexer + Fast/Heavy dual-lane job runners).
/// Stops cleanly as soon as `shutdown_rx` turns `true` or is dropped.
pub fn spawn_worker(state: AppState, shutdown_rx: watch::Receiver<bool>) -> JoinHandle<()> {
    let search_state = state.clone();
    let search_rx = shutdown_rx.clone();
    let fast_state = state.clone();
    let fast_rx = shutdown_rx.clone();
    let heavy_state = state;
    let heavy_rx = shutdown_rx;

    tokio::spawn(async move {
        tracing::info!("AssetVault background worker started (fast + heavy lanes)");
        let db_recover = fast_state.db.clone();
        let _ = tokio::task::spawn_blocking(move || recover_orphaned_jobs(&db_recover)).await;
        tokio::join!(
            run_search_loop(search_state, search_rx),
            run_job_lane(fast_state, fast_rx, JobLane::Fast),
            run_job_lane(heavy_state, heavy_rx, JobLane::Heavy),
        );
        tracing::info!("AssetVault background worker stopped");
    })
}

async fn wait_or_shutdown(rx: &mut watch::Receiver<bool>, dur: Duration) -> bool {
    if *rx.borrow() {
        return true;
    }
    tokio::select! {
        _ = tokio::time::sleep(dur) => *rx.borrow(),
        res = rx.changed() => res.is_err() || *rx.borrow(),
    }
}

// =====================================================================
// 1. Search FTS5 Indexer (`search_dirty` drain)
// =====================================================================

async fn run_search_loop(state: AppState, mut shutdown_rx: watch::Receiver<bool>) {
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

// =====================================================================
// 2. Queued Jobs Runner (`jobs` table drain)
// =====================================================================

async fn run_job_lane(state: AppState, mut shutdown_rx: watch::Receiver<bool>, lane: JobLane) {
    let mut last_lease_sweep = std::time::Instant::now();
    loop {
        if *shutdown_rx.borrow() {
            break;
        }
        if state.pipeline_paused.load(Ordering::Relaxed) {
            if wait_or_shutdown(&mut shutdown_rx, Duration::from_millis(JOB_IDLE_MS)).await {
                break;
            }
            continue;
        }
        if lane == JobLane::Fast && last_lease_sweep.elapsed() >= Duration::from_secs(60) {
            last_lease_sweep = std::time::Instant::now();
            let db_sweep = state.db.clone();
            let _ = tokio::task::spawn_blocking(move || recover_expired_leases(&db_sweep)).await;
        }
        let db = state.db.clone();
        let claimed = match tokio::task::spawn_blocking(move || claim_next_job_for_lane(&db, lane)).await {
            Ok(opt) => opt,
            Err(e) => {
                tracing::warn!("job claim ({lane:?}) join error: {e}");
                None
            }
        };

        let Some(job) = claimed else {
            if wait_or_shutdown(&mut shutdown_rx, Duration::from_millis(JOB_IDLE_MS)).await {
                break;
            }
            continue;
        };

        let job_id = job.id;
        let job_lease = job.lease_token;
        let job_kind = job.kind.clone();
        let outcome = execute_job(&state, &job, &shutdown_rx).await;

        let db_done = state.db.clone();
        let _ = tokio::task::spawn_blocking(move || match outcome {
            Ok(detail) => finish_job_done(&db_done, job_id, job_lease, &detail),
            Err(err_msg) => {
                tracing::warn!("job #{job_id} ({job_kind}) failed: {err_msg}");
                finish_job_failed(&db_done, job_id, job_lease, &err_msg);
            }
        })
        .await;

        if wait_or_shutdown(&mut shutdown_rx, Duration::from_millis(JOB_BUSY_MS)).await {
            break;
        }
    }
}

fn claim_specific_job(db: &av_db::pool::DbPool, target_id: i64) -> Option<ClaimedJob> {
    let conn = db.conn().ok()?;
    let row: Option<(i64, String, Option<i64>, Option<String>)> = conn
        .query_row(
            "SELECT id, kind, item_id, payload FROM jobs WHERE id = ?1 AND state = 'queued'",
            [target_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .optional()
        .ok()
        .flatten();
    let (id, kind, item_id, payload_str) = row?;
    let t = now_iso();
    let lease_until = (chrono::Utc::now() + chrono::Duration::minutes(10))
        .to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    let changed = conn
        .execute(
            "UPDATE jobs SET state = 'resolving', started_at = COALESCE(started_at, ?1), \
             heartbeat_at = ?1, lease_until = ?2, holder = ?3, lease_token = lease_token + 1, attempts = attempts + 1 \
             WHERE id = ?4 AND state = 'queued'",
            params![t, lease_until, WORKER_HOLDER, id],
        )
        .ok()?;
    if changed != 1 {
        return None;
    }
    let lease_token: i64 = conn
        .query_row("SELECT lease_token FROM jobs WHERE id = ?1", [id], |r| r.get(0))
        .ok()?;
    let _ = conn.execute(
        "INSERT INTO job_events(job_id, at, from_state, to_state, event, detail) \
         VALUES (?1, ?2, 'queued', 'resolving', 'start', NULL)",
        params![id, t],
    );
    let payload = payload_str
        .as_deref()
        .and_then(|s| serde_json::from_str::<Value>(s).ok())
        .unwrap_or(Value::Null);
    Some(ClaimedJob {
        id,
        kind,
        item_id,
        payload,
        lease_token,
    })
}

/// Immediately claim and execute a specific queued job (used by `POST /api/jobs/{id}/run` and tests).
pub async fn run_job_by_id(state: &AppState, job_id: i64) -> Result<bool, String> {
    let db = state.db.clone();
    let claimed = tokio::task::spawn_blocking(move || claim_specific_job(&db, job_id))
        .await
        .map_err(|e| e.to_string())?;
    let Some(job) = claimed else {
        return Ok(false);
    };
    let job_lease = job.lease_token;
    let (_tx, rx) = watch::channel(false);
    let outcome = execute_job(state, &job, &rx).await;
    let db_done = state.db.clone();
    let job_kind = job.kind.clone();
    tokio::task::spawn_blocking(move || match outcome {
        Ok(detail) => finish_job_done(&db_done, job_id, job_lease, &detail),
        Err(err_msg) => {
            tracing::warn!("job #{job_id} ({job_kind}) failed: {err_msg}");
            finish_job_failed(&db_done, job_id, job_lease, &err_msg);
        }
    })
    .await
    .map_err(|e| e.to_string())?;
    Ok(true)
}

fn claim_next_job_for_lane(db: &av_db::pool::DbPool, lane: JobLane) -> Option<ClaimedJob> {
    let conn = db.conn().ok()?;
    let ph = std::iter::repeat_n("?", FAST_JOB_KINDS.len())
        .collect::<Vec<_>>()
        .join(",");
    let op = match lane {
        JobLane::Fast => "IN",
        JobLane::Heavy => "NOT IN",
    };
    let sql = format!(
        "SELECT id, kind, item_id, payload FROM jobs \
         WHERE state = 'queued' AND kind {op} ({ph}) ORDER BY priority DESC, id ASC LIMIT 1"
    );
    let kind_params: Vec<&dyn rusqlite::ToSql> = FAST_JOB_KINDS
        .iter()
        .map(|k| k as &dyn rusqlite::ToSql)
        .collect();
    let row: Option<(i64, String, Option<i64>, Option<String>)> = conn
        .query_row(&sql, kind_params.as_slice(), |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
        })
        .optional()
        .ok()
        .flatten();
    let (id, kind, item_id, payload_str) = row?;
    let t = now_iso();
    let lease_until = (chrono::Utc::now() + chrono::Duration::minutes(10))
        .to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    let changed = conn
        .execute(
            "UPDATE jobs SET state = 'resolving', started_at = COALESCE(started_at, ?1), \
             heartbeat_at = ?1, lease_until = ?2, holder = ?3, lease_token = lease_token + 1, attempts = attempts + 1 \
             WHERE id = ?4 AND state = 'queued'",
            params![t, lease_until, WORKER_HOLDER, id],
        )
        .ok()?;
    if changed != 1 {
        return None;
    }
    let lease_token: i64 = conn
        .query_row("SELECT lease_token FROM jobs WHERE id = ?1", [id], |r| r.get(0))
        .ok()?;
    let _ = conn.execute(
        "INSERT INTO job_events(job_id, at, from_state, to_state, event, detail) \
         VALUES (?1, ?2, 'queued', 'resolving', 'start', NULL)",
        params![id, t],
    );
    let payload = payload_str
        .as_deref()
        .and_then(|s| serde_json::from_str::<Value>(s).ok())
        .unwrap_or(Value::Null);
    Some(ClaimedJob {
        id,
        kind,
        item_id,
        payload,
        lease_token,
    })
}

fn finish_job_done(db: &av_db::pool::DbPool, job_id: i64, lease_token: i64, detail: &Value) {
    let Ok(conn) = db.conn() else { return };
    let t = now_iso();
    let detail_str = detail.to_string();
    let changed = conn
        .execute(
            "UPDATE jobs SET state = 'done', finished_at = ?1, heartbeat_at = ?1, \
             error = NULL, holder = NULL, lease_until = NULL WHERE id = ?2 AND state = 'resolving' AND lease_token = ?3",
            params![t, job_id, lease_token],
        )
        .unwrap_or(0);
    if changed == 1 {
        let _ = conn.execute(
            "INSERT INTO job_events(job_id, at, from_state, to_state, event, detail) \
             VALUES (?1, ?2, 'resolving', 'done', 'succeed', ?3)",
            params![job_id, t, detail_str],
        );
    }
}

fn finish_job_failed(db: &av_db::pool::DbPool, job_id: i64, lease_token: i64, err_msg: &str) {
    let Ok(conn) = db.conn() else { return };
    let t = now_iso();
    let changed = conn
        .execute(
            "UPDATE jobs SET state = 'failed', finished_at = ?1, heartbeat_at = ?1, \
             error = ?2, holder = NULL, lease_until = NULL WHERE id = ?3 AND state = 'resolving' AND lease_token = ?4",
            params![t, err_msg, job_id, lease_token],
        )
        .unwrap_or(0);
    if changed == 1 {
        let _ = conn.execute(
            "INSERT INTO job_events(job_id, at, from_state, to_state, event, detail) \
             VALUES (?1, ?2, 'resolving', 'failed', 'fail', ?3)",
            params![job_id, t, err_msg],
        );
    }
}

async fn execute_job(
    state: &AppState,
    job: &ClaimedJob,
    shutdown_rx: &watch::Receiver<bool>,
) -> Result<Value, String> {
    match job.kind.as_str() {
        "rebuild_search" | "repair_search" | "reindex" => handle_search_job(state, job).await,
        "import_url" => handle_import_url_job(state, job, shutdown_rx).await,
        "import_file" => handle_import_file_job(state, job).await,
        "check_update" => handle_check_update_job(state, job).await,
        "workbench_scan" | "workbench_scan_all" | "structure" => {
            handle_workbench_scan_job(state, job).await
        }
        "import" => handle_unity_import_job(state, job).await,
        "scan" => handle_scan_job(state, job).await,
        "match_avatars" => handle_match_avatars_job(state, job).await,
        "translate_library" => handle_translate_library_job(state, job, shutdown_rx).await,
        other => Err(format!("unhandled job kind: {other}")),
    }
}

// ---------- Search rebuild / repair / reindex ----------

async fn handle_search_job(state: &AppState, job: &ClaimedJob) -> Result<Value, String> {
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
        let iid = item_id.unwrap();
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

// ---------- import_url ----------

async fn handle_import_url_job(
    state: &AppState,
    job: &ClaimedJob,
    shutdown_rx: &watch::Receiver<bool>,
) -> Result<Value, String> {
    let raw_url = job
        .payload
        .get("url")
        .or_else(|| job.payload.get("sourceUrl"))
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "import_url missing payload.url".to_string())?;

    let booth_id = extract_booth_id(&raw_url)
        .ok_or_else(|| format!("unable to extract BOOTH item id from url: {raw_url}"))?;

    let meta = state
        .booth
        .fetch_item(&booth_id)
        .await
        .map_err(|e| e.to_string())?;

    let db = state.db.clone();
    let meta_for_db = meta.clone();
    let existing_hint = job.item_id;
    let item_id = tokio::task::spawn_blocking(move || -> Result<i64, String> {
        let conn = db.conn().map_err(|e| e.to_string())?;
        let t = now_iso();
        let item_id = if let Some(hint) = existing_hint {
            let exists: bool = conn
                .query_row("SELECT 1 FROM items WHERE id = ?1", [hint], |_| Ok(true))
                .optional()
                .map_err(|e| e.to_string())?
                .unwrap_or(false);
            if exists {
                hint
            } else {
                upsert_booth_item(&conn, &meta_for_db, &raw_url)?
            }
        } else {
            upsert_booth_item(&conn, &meta_for_db, &raw_url)?
        };
        let price_yen = parse_price_yen(meta_for_db.price.as_deref());
        let title_fallback = if meta_for_db.title.trim().is_empty() {
            format!("BOOTH #{booth_id}")
        } else {
            meta_for_db.title.clone()
        };
        conn.execute(
            "UPDATE items SET title = ?1, description = COALESCE(?2, description), \
             shop_name = COALESCE(?3, shop_name), author = COALESCE(?4, author), \
             source_site = 'booth', source_item_id = ?5, source_url = ?6, canonical_url = ?7, \
             category_name = COALESCE(?8, category_name), price_text = COALESCE(?9, price_text), \
             price_yen = COALESCE(?10, price_yen), source_gone = 0, last_checked_at = ?11, updated_at = ?11 \
             WHERE id = ?12",
            params![
                title_fallback,
                meta_for_db.description,
                meta_for_db.shop_name,
                meta_for_db.author,
                meta_for_db.item_id,
                meta_for_db.canonical_url,
                meta_for_db.canonical_url,
                meta_for_db.category_name,
                meta_for_db.price,
                price_yen,
                t,
                item_id,
            ],
        )
        .map_err(|e| e.to_string())?;
        if !meta_for_db.tags.is_empty() {
            let _ = attach_tags(&conn, item_id, &meta_for_db.tags, "auto");
        }
        record_booth_snapshot(&conn, item_id, &meta_for_db, &t);
        let _ = crate::routes::domain_a::classify::match_item_avatars_db(&conn, item_id);
        let _ = crate::routes::domain_a::classify::apply_category_evidence(&conn, item_id, true);
        Ok(item_id)
    })
    .await
    .map_err(|e| e.to_string())??;

    // Download up to 12 gallery images
    let media_dir = state.media_dir();
    let mut images_added = 0usize;
    let mut next_pos: i64 = {
        let conn = state.db.conn().map_err(|e| e.to_string())?;
        conn.query_row(
            "SELECT COALESCE(MAX(position), -1) + 1 FROM item_images WHERE item_id = ?1",
            [item_id],
            |r| r.get(0),
        )
        .unwrap_or(0)
    };

    for (idx, img_url) in meta.images.iter().take(MAX_GALLERY_IMAGES).enumerate() {
        if *shutdown_rx.borrow() {
            break;
        }
        if !is_allowed_booth_url(img_url) {
            continue;
        }
        let resp = match state.booth.http().get(img_url).send().await {
            Ok(r) if r.status().is_success() => r,
            _ => continue,
        };
        let bytes = match resp.bytes().await {
            Ok(b) if !b.is_empty() => b,
            _ => continue,
        };
        let db = state.db.clone();
        let media_dir = media_dir.clone();
        let img_url_owned = img_url.clone();
        let role = if idx == 0 { "cover" } else { "gallery" };
        let inserted = tokio::task::spawn_blocking(move || -> bool {
            let Ok((file_path, thumb_path, width, height, nbytes, sha)) =
                save_worker_image(&media_dir, item_id, &bytes)
            else {
                return false;
            };
            let Ok(conn) = db.conn() else { return false };
            let dup_sha: bool = conn
                .query_row(
                    "SELECT 1 FROM item_images WHERE item_id = ?1 AND sha256 = ?2 LIMIT 1",
                    params![item_id, sha],
                    |_| Ok(true),
                )
                .optional()
                .ok()
                .flatten()
                .unwrap_or(false);
            if dup_sha {
                return false;
            }
            conn.execute(
                "INSERT OR IGNORE INTO item_images(item_id, role, origin, source_url, file_path, thumb_path, width, height, bytes, sha256, position, created_at) \
                 VALUES (?1, ?2, 'booth', ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
                params![
                    item_id,
                    role,
                    img_url_owned,
                    file_path,
                    thumb_path,
                    width.map(|v| v as i64),
                    height.map(|v| v as i64),
                    nbytes as i64,
                    sha,
                    next_pos,
                    now_iso(),
                ],
            )
            .map(|ch| ch > 0)
            .unwrap_or(false)
        })
        .await
        .unwrap_or(false);
        if inserted {
            images_added += 1;
            next_pos += 1;
        }
    }

    // Optional Layer-2 auto-translate title into Chinese on BOOTH import
    let auto_tx = {
        let db_cfg = state.db.clone();
        tokio::task::spawn_blocking(move || {
            let conn = db_cfg.conn().ok()?;
            if !crate::routes::domain_a::common::is_auto_translate_enabled(&conn) {
                return None;
            }
            Some(crate::routes::domain_a::common::load_translate_config(&conn))
        })
        .await
        .ok()
        .flatten()
    };
    let mut translated_title_zh: Option<String> = None;
    if let Some(cfg) = auto_tx {
        if av_core::translate::needs_translation(&meta.title, &cfg.target_lang) {
            let client = state.booth.client();
            if let Ok(zh) = av_core::translate::translate_text(&client, &cfg, &meta.title, false).await {
                if !zh.trim().is_empty() {
                    translated_title_zh = Some(zh);
                }
            }
        }
    }

    let db = state.db.clone();
    tokio::task::spawn_blocking(move || {
        if let Ok(conn) = db.conn() {
            let _ = conn.execute(
                "UPDATE items SET cover_image_id = ( \
                    SELECT id FROM item_images WHERE item_id = ?1 ORDER BY position ASC, id ASC LIMIT 1 \
                 ) WHERE id = ?1 AND cover_image_id IS NULL",
                [item_id],
            );
            if let Some(ref zh) = translated_title_zh {
                let _ = conn.execute(
                    "UPDATE items SET title_zh = ?1 WHERE id = ?2 AND (title_zh IS NULL OR TRIM(title_zh) = '')",
                    params![zh, item_id],
                );
                crate::routes::domain_a::common::sync_items_fts(&conn, item_id);
            }
            mark_search_dirty(&conn, item_id);
        }
    })
    .await
    .map_err(|e| e.to_string())?;

    Ok(json!({
        "itemId": item_id,
        "boothId": meta.item_id,
        "title": meta.title,
        "imagesAdded": images_added,
    }))
}

async fn handle_translate_library_job(
    state: &AppState,
    job: &ClaimedJob,
    shutdown_rx: &watch::Receiver<bool>,
) -> Result<Value, String> {
    let force = job.payload.get("force").and_then(|v| v.as_bool()).unwrap_or(false);
    let include_desc = job
        .payload
        .get("includeDescription")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let job_target_lang = job
        .payload
        .get("targetLang")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("auto"))
        .map(|s| av_core::translate::normalize_target_lang(s).to_string());

    let (mut cfg, targets) = {
        let db = state.db.clone();
        tokio::task::spawn_blocking(move || -> Result<_, String> {
            let conn = db.conn().map_err(|e| e.to_string())?;
            let cfg = crate::routes::domain_a::common::load_translate_config(&conn);
            let sql = if force {
                "SELECT id, COALESCE(title,''), COALESCE(description,''), title_zh, description_zh FROM items WHERE status <> 'trashed' ORDER BY id ASC"
            } else {
                "SELECT id, COALESCE(title,''), COALESCE(description,''), title_zh, description_zh FROM items WHERE status <> 'trashed' AND (title_zh IS NULL OR TRIM(title_zh) = '') ORDER BY id ASC"
            };
            let mut stmt = conn.prepare(sql).map_err(|e| e.to_string())?;
            let rows: Vec<(i64, String, String, Option<String>, Option<String>)> = stmt
                .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)))
                .map_err(|e| e.to_string())?
                .filter_map(|r| r.ok())
                .collect();
            Ok((cfg, rows))
        })
        .await
        .map_err(|e| e.to_string())??
    };
    if let Some(lang) = job_target_lang {
        cfg.target_lang = lang;
    }

    let total = targets.len();
    let client = state.booth.client();
    let mut done = 0usize;
    let mut translated = 0usize;
    let mut skipped = 0usize;
    let mut failed = 0usize;
    let mut consecutive_errors = 0usize;

    // Partition into already-Chinese/skipped vs needing title translation.
    let mut to_translate: Vec<(i64, String, String, Option<String>, Option<String>)> = Vec::new();
    let mut direct_updates: Vec<(i64, Option<String>, Option<String>)> = Vec::new();

    for (iid, title, desc, cur_tz, cur_dz) in targets {
        if !title.trim().is_empty()
            && (force || cur_tz.as_deref().map(str::trim).unwrap_or("").is_empty())
        {
            if av_core::translate::needs_translation(&title, &cfg.target_lang) {
                to_translate.push((iid, title, desc, cur_tz, cur_dz));
            } else {
                direct_updates.push((iid, Some(title.trim().to_string()), cur_dz));
                skipped += 1;
                done += 1;
            }
        } else {
            skipped += 1;
            done += 1;
        }
    }

    if !direct_updates.is_empty() {
        let db = state.db.clone();
        let _ = tokio::task::spawn_blocking(move || {
            if let Ok(conn) = db.conn() {
                for (iid, tz, dz) in direct_updates {
                    let _ = conn.execute(
                        "UPDATE items SET title_zh = ?1, description_zh = ?2 WHERE id = ?3",
                        params![tz, dz, iid],
                    );
                    crate::routes::domain_a::common::sync_items_fts(&conn, iid);
                    let _ = crate::routes::domain_a::common::reindex_item_search(&conn, iid);
                }
            }
        })
        .await;
    }

    // Group title translations into URL-safe batches (<= 8 items and <= 420 chars per HTTP call).
    let mut idx = 0usize;
    while idx < to_translate.len() {
        if *shutdown_rx.borrow() {
            break;
        }
        let mut batch_end = idx;
        let mut batch_chars = 0usize;
        while batch_end < to_translate.len() && (batch_end - idx) < 8 {
            let len = to_translate[batch_end].1.chars().count();
            if batch_end > idx && batch_chars + len > 420 {
                break;
            }
            batch_chars += len;
            batch_end += 1;
        }
        let slice = &to_translate[idx..batch_end];
        let batch_titles: Vec<String> = slice.iter().map(|x| x.1.clone()).collect();

        let mut batch_res = av_core::translate::translate_batch(&client, &cfg, &batch_titles).await;
        if let Err(ref e) = batch_res {
            if e.code == "RATE_LIMITED" {
                tokio::time::sleep(Duration::from_millis(1500)).await;
                batch_res = av_core::translate::translate_batch(&client, &cfg, &batch_titles).await;
            }
        }

        let mut updates: Vec<(i64, Option<String>, Option<String>)> = Vec::new();
        match batch_res {
            Ok(zh_list) => {
                consecutive_errors = 0;
                for (row, zh) in slice.iter().zip(zh_list) {
                    let (iid, _, desc, cur_tz, cur_dz) = row;
                    let next_tz = if zh.trim().is_empty() {
                        skipped += 1;
                        cur_tz.clone()
                    } else {
                        translated += 1;
                        Some(zh.trim().to_string())
                    };
                    let mut next_dz = cur_dz.clone();
                    if include_desc
                        && !desc.trim().is_empty()
                        && (force || next_dz.as_deref().map(str::trim).unwrap_or("").is_empty())
                        && av_core::translate::needs_translation(desc, &cfg.target_lang)
                    {
                        if let Ok(dz) = av_core::translate::translate_text(&client, &cfg, desc, true).await {
                            if !dz.trim().is_empty() {
                                next_dz = Some(dz);
                            }
                        }
                    }
                    updates.push((*iid, next_tz, next_dz));
                    done += 1;
                }
            }
            Err(e) => {
                failed += slice.len();
                done += slice.len();
                consecutive_errors += 1;
                tracing::warn!("translate_library batch ({} items) failed: {}", slice.len(), e.message);
                if consecutive_errors >= 3 {
                    return Err(format!(
                        "翻译连续失败（已翻译 {translated}/{total}）：{}",
                        e.message
                    ));
                }
            }
        }

        let db = state.db.clone();
        let job_id = job.id;
        let progress_payload = json!({
            "force": force,
            "includeDescription": include_desc,
            "total": total,
            "done": done,
            "translated": translated,
            "skipped": skipped,
            "failed": failed,
        })
        .to_string();
        let _ = tokio::task::spawn_blocking(move || {
            if let Ok(conn) = db.conn() {
                for (iid, next_tz, next_dz) in updates {
                    let _ = conn.execute(
                        "UPDATE items SET title_zh = ?1, description_zh = ?2 WHERE id = ?3",
                        params![next_tz, next_dz, iid],
                    );
                    crate::routes::domain_a::common::sync_items_fts(&conn, iid);
                    let _ = crate::routes::domain_a::common::reindex_item_search(&conn, iid);
                }
                let _ = conn.execute(
                    "UPDATE jobs SET heartbeat_at = ?1, payload = ?2 WHERE id = ?3",
                    params![now_iso(), progress_payload, job_id],
                );
            }
        })
        .await;

        idx = batch_end;
        if idx < to_translate.len() {
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
    }

    Ok(json!({
        "total": total,
        "done": done,
        "translated": translated,
        "skipped": skipped,
        "failed": failed,
    }))
}

fn upsert_booth_item(conn: &Connection, meta: &BoothItemMeta, raw_url: &str) -> Result<i64, String> {
    if let Some(existing) = get_item_by_source(conn, "booth", &meta.item_id).map_err(|e| e.0.to_string())? {
        return Ok(existing.id);
    }
    let title = if meta.title.trim().is_empty() {
        format!("BOOTH #{}", meta.item_id)
    } else {
        meta.title.clone()
    };
    create_item(
        conn,
        None,
        &title,
        "booth",
        Some(&meta.item_id),
        Some(raw_url),
        Some(&meta.canonical_url),
        "inbox",
    )
    .map_err(|e| e.0.to_string())
}

fn save_worker_image(
    media_dir: &Path,
    item_id: i64,
    bytes: &[u8],
) -> Result<(String, Option<String>, Option<u32>, Option<u32>, usize, String), String> {
    let sha = hex::encode(Sha256::digest(bytes));
    let prefix = &sha[..16];
    let item_dir = media_dir.join(item_id.to_string());
    std::fs::create_dir_all(&item_dir).map_err(|e| e.to_string())?;

    let probe = probe_image(bytes, Some(MAX_IMAGE_PIXELS)).ok();
    let orig_ext = match probe.as_ref().map(|p| p.format.as_str()) {
        Some("jpeg") => "jpg",
        Some("png") => "png",
        Some("webp") => "webp",
        Some("gif") => "gif",
        Some("bmp") => "bmp",
        _ => "jpg",
    };
    let is_gif = orig_ext == "gif";
    let (mut width, mut height) = (probe.as_ref().map(|p| p.width), probe.as_ref().map(|p| p.height));

    // Convert large non-GIF images to WebP to save disk space
    let should_convert = !is_gif
        && (bytes.len() > LARGE_IMAGE_BYTES
            || width.unwrap_or(0) > 1920
            || height.unwrap_or(0) > 1920);
    let converted_webp = if should_convert {
        make_thumbnail(bytes, 1920, "webp", Some(85), Some(MAX_IMAGE_PIXELS))
            .ok()
            .filter(|res| orig_ext != "webp" || res.data.len() < bytes.len())
            .filter(|res| res.data.len() < bytes.len())
    } else {
        None
    };

    let (main_rel, main_len) = if let Some(ref webp) = converted_webp {
        let rel = format!("{item_id}/{prefix}.webp");
        let p = media_dir.join(&rel);
        if !p.exists() {
            std::fs::write(&p, &webp.data).map_err(|e| e.to_string())?;
        }
        width = Some(webp.width);
        height = Some(webp.height);
        (rel, webp.data.len())
    } else {
        let rel = format!("{item_id}/{prefix}.{orig_ext}");
        let p = media_dir.join(&rel);
        if !p.exists() {
            std::fs::write(&p, bytes).map_err(|e| e.to_string())?;
        }
        (rel, bytes.len())
    };

    let thumb_path = match make_thumbnail(bytes, 512, "webp", Some(82), Some(MAX_IMAGE_PIXELS)) {
        Ok(th) => {
            let rel_tp = format!("{item_id}/{prefix}.thumb.webp");
            let tp = media_dir.join(&rel_tp);
            if !tp.exists() {
                if std::fs::write(&tp, &th.data).is_ok() {
                    Some(rel_tp)
                } else {
                    None
                }
            } else {
                Some(rel_tp)
            }
        }
        Err(_) => None,
    };

    Ok((main_rel, thumb_path, width, height, main_len, sha))
}

fn booth_projection(meta: &BoothItemMeta) -> Value {
    json!({
        "itemId": meta.item_id,
        "url": meta.canonical_url,
        "title": meta.title,
        "priceText": meta.price,
        "images": meta.images,
        "files": meta.files.iter().map(|f| &f.name).collect::<Vec<_>>(),
    })
}

fn record_booth_snapshot(conn: &Connection, item_id: i64, meta: &BoothItemMeta, ts: &str) -> (String, String, Option<String>) {
    let proj = booth_projection(meta);
    let json_hash = sha256_text(&proj.to_string());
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
        params![item_id, ts, json_hash, files_json, meta.price, img_json],
    );
    (json_hash, files_json, meta.price.clone())
}

// ---------- import_file ----------

/// Stream-copy a local file into `dest_dir` safely:
/// - Reuses an already-identical target file (idempotent retry)
/// - Never overwrites a different-content file with the same name
/// - Copies via sibling temp file, verifies byte count & SHA-256, preserves original mtime, then atomically renames.
fn copy_file_to_destination(
    src_path: &Path,
    src_size: u64,
    src_sha256: &str,
    src_mtime: Option<SystemTime>,
    dest_dir: &Path,
    job_id: i64,
) -> Result<(PathBuf, bool), String> {
    if !dest_dir.exists() {
        std::fs::create_dir_all(dest_dir)
            .map_err(|e| format!("无法创建导入目标目录 ({}): {e}", dest_dir.display()))?;
    }
    if !dest_dir.is_dir() {
        return Err(format!("导入目标不是有效目录：{}", dest_dir.display()));
    }
    let file_name = src_path
        .file_name()
        .ok_or_else(|| format!("无法解析源文件名：{}", src_path.display()))?;
    let target_path = dest_dir.join(file_name);

    let src_norm = normalize_path(&src_path.to_string_lossy());
    let target_norm = normalize_path(&target_path.to_string_lossy());
    if src_norm == target_norm {
        return Ok((target_path, false));
    }

    if let Ok(existing_meta) = std::fs::symlink_metadata(&target_path) {
        if !existing_meta.is_file() {
            return Err(format!(
                "导入目录已有同名目录或非普通文件：{}",
                file_name.to_string_lossy()
            ));
        }
        let (existing_sha, existing_size) = sha256_file_bounded(&target_path, None, None)
            .map_err(|code| format!("校验目标目录同名文件失败 ({}): {code}", target_path.display()))?;
        if existing_size == src_size && existing_sha.eq_ignore_ascii_case(src_sha256) {
            return Ok((target_path, false));
        }
        return Err(format!(
            "导入目录已有不同内容的同名文件：{}",
            file_name.to_string_lossy()
        ));
    }

    let tmp_name = format!(".av-import-{}-{}.tmp", std::process::id(), job_id);
    let tmp_path = dest_dir.join(tmp_name);
    let copy_res: Result<(), String> = (|| {
        let mut reader = std::fs::File::open(src_path)
            .map_err(|e| format!("打开源文件失败 ({}): {e}", src_path.display()))?;
        let mut writer = std::fs::File::create(&tmp_path)
            .map_err(|e| format!("创建目标临时文件失败 ({}): {e}", tmp_path.display()))?;
        let mut buf = vec![0u8; 1024 * 1024];
        let mut hasher = Sha256::new();
        let mut copied_bytes: u64 = 0;
        loop {
            let n = reader
                .read(&mut buf)
                .map_err(|e| format!("读取源文件失败 ({}): {e}", src_path.display()))?;
            if n == 0 {
                break;
            }
            writer
                .write_all(&buf[..n])
                .map_err(|e| format!("写入目标目录失败 ({}): {e}", tmp_path.display()))?;
            hasher.update(&buf[..n]);
            copied_bytes += n as u64;
        }
        writer
            .sync_all()
            .map_err(|e| format!("落盘同步失败 ({}): {e}", tmp_path.display()))?;
        if let Some(mt) = src_mtime {
            let _ = writer.set_modified(mt);
        }
        drop(writer);

        let copied_sha = hex::encode(hasher.finalize());
        if copied_bytes != src_size || !copied_sha.eq_ignore_ascii_case(src_sha256) {
            return Err("复制校验失败：源文件在复制过程中发生变化或内容不一致".to_string());
        }
        Ok(())
    })();

    if let Err(err) = copy_res {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(err);
    }

    if let Err(rename_err) = std::fs::rename(&tmp_path, &target_path) {
        let _ = std::fs::remove_file(&tmp_path);
        if target_path.is_file() {
            if let Ok((existing_sha, existing_size)) = sha256_file_bounded(&target_path, None, None) {
                if existing_size == src_size && existing_sha.eq_ignore_ascii_case(src_sha256) {
                    return Ok((target_path, false));
                }
            }
        }
        return Err(format!(
            "将文件落位到目标目录失败 ({}): {rename_err}",
            target_path.display()
        ));
    }

    Ok((target_path, true))
}

async fn handle_import_file_job(state: &AppState, job: &ClaimedJob) -> Result<Value, String> {
    let raw_path = job
        .payload
        .get("path")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "import_file missing payload.path".to_string())?;
    let destination = job
        .payload
        .get("destination")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let job_id = job.id;
    let job_item_id = job.item_id;
    let payload = job.payload.clone();
    let db = state.db.clone();

    tokio::task::spawn_blocking(move || -> Result<Value, String> {
        let src_path = Path::new(&raw_path);
        let meta = std::fs::metadata(src_path)
            .map_err(|e| format!("file not accessible ({raw_path}): {e}"))?;
        if !meta.is_file() {
            return Err(format!("path is not a regular file: {raw_path}"));
        }
        let (sha256, size) = sha256_file_bounded(src_path, None, None)
            .map_err(|code| format!("failed to hash file ({raw_path}): {code}"))?;
        if let Some(exp) = payload.get("expected").and_then(|v| v.as_object()) {
            if let Some(exp_size) = exp.get("size").and_then(|v| v.as_u64()) {
                if size != exp_size {
                    return Err(format!(
                        "PRECHECK_STALE: 预检后源文件大小已变化 ({raw_path}: expected {exp_size}, actual {size})"
                    ));
                }
            }
            if let Some(exp_sha) = exp.get("sha256").and_then(|v| v.as_str()).filter(|s| !s.is_empty()) {
                if !sha256.eq_ignore_ascii_case(exp_sha) {
                    return Err(format!(
                        "PRECHECK_STALE: 预检后源文件内容已变化 ({raw_path})"
                    ));
                }
            }
        }
        let src_mtime_sys = meta.modified().ok();

        let (effective_path, copied) = if let Some(ref dest_dir_str) = destination {
            copy_file_to_destination(
                src_path,
                size,
                &sha256,
                src_mtime_sys,
                Path::new(dest_dir_str),
                job_id,
            )?
        } else {
            (PathBuf::from(&raw_path), false)
        };

        let effective_path_str = effective_path.to_string_lossy().into_owned();
        let eff_meta = std::fs::metadata(&effective_path).unwrap_or(meta);
        let mtime = eff_meta.modified().ok().or(src_mtime_sys).map(iso_from_system_time);
        let path_norm = normalize_path(&effective_path_str);
        let ext = ext_lowercase(&effective_path_str);
        let (container, kind) = classify_file_ext(&ext);
        let parent_dir = effective_path
            .parent()
            .map(|d| d.to_string_lossy().into_owned());

        let conn = db.conn().map_err(|e| e.to_string())?;
        let existing_asset: Option<(i64, i64)> = conn
            .query_row(
                "SELECT id, item_id FROM assets WHERE path_norm = ?1",
                [&path_norm],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(|e| e.to_string())?;

        let (item_id, asset_id) = if let Some((aid, iid)) = existing_asset {
            let t = now_iso();
            conn.execute(
                "UPDATE assets SET size = ?1, mtime = ?2, sha256 = ?3, sha256_state = 'done', \
                 status = 'present', last_verified_at = ?4 WHERE id = ?5",
                params![size as i64, mtime, sha256, t, aid],
            )
            .map_err(|e| e.to_string())?;
            (iid, aid)
        } else {
            let root_id = if let Some(ref dest_dir_str) = destination {
                match find_matching_root_id(&conn, &path_norm) {
                    Some(rid) => rid,
                    None => ensure_root(&conn, dest_dir_str, "managed")
                        .map_err(|e| e.0.to_string())?,
                }
            } else if let Some(gid) = payload.pointer("/group/rootId").and_then(|v| v.as_i64()).filter(|&n| n > 0) {
                gid
            } else {
                let fallback_root = payload
                    .pointer("/group/rootPath")
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.trim().is_empty())
                    .or(parent_dir.as_deref());
                resolve_root_id(&conn, &path_norm, fallback_root)
                    .map_err(|e| e.0.to_string())?
            };
            let iid = if let Some(hint) = job_item_id {
                hint
            } else if let Some(bid) = payload
                .pointer("/booth/itemId")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
            {
                if let Some(found) = get_item_by_source(&conn, "booth", bid).map_err(|e| e.0.to_string())? {
                    found.id
                } else {
                    let title = stem_str(&effective_path_str);
                    create_item(
                        &conn,
                        None,
                        &title,
                        "booth",
                        Some(bid),
                        Some(&format!("https://booth.pm/ja/items/{bid}")),
                        Some(&format!("https://booth.pm/ja/items/{bid}")),
                        "inbox",
                    )
                    .map_err(|e| e.0.to_string())?
                }
            } else {
                let title = stem_str(&effective_path_str);
                create_item(&conn, None, &title, "local", None, None, None, "inbox")
                    .map_err(|e| e.0.to_string())?
            };
            let (aid, _) = upsert_asset(
                &conn,
                iid,
                kind,
                container,
                &effective_path_str,
                &path_norm,
                root_id,
                size as i64,
                mtime.as_deref(),
                "import_file",
            )
            .map_err(|e| e.0.to_string())?;
            conn.execute(
                "UPDATE assets SET sha256 = ?1, sha256_state = 'done' WHERE id = ?2",
                params![sha256, aid],
            )
            .map_err(|e| e.to_string())?;
            (iid, aid)
        };

        let indexed_entries = index_asset_contents(&conn, asset_id, &effective_path, container);
        let _ = crate::routes::domain_a::classify::match_item_avatars_db(&conn, item_id);
        let _ = crate::routes::domain_a::classify::apply_category_evidence(&conn, item_id, true);
        mark_search_dirty(&conn, item_id);

        // If user pasted a BOOTH link during local file import, automatically enqueue
        // an import_url job to fetch full BOOTH metadata, description, tags, and images.
        let mut booth_fetch_job_id: Option<i64> = None;
        if let Some(bid) = payload
            .pointer("/booth/itemId")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
        {
            let img_cnt: i64 = conn
                .query_row(
                    "SELECT COUNT(*) FROM item_images WHERE item_id = ?1",
                    [item_id],
                    |r| r.get(0),
                )
                .unwrap_or(0);
            let has_desc: bool = conn
                .query_row(
                    "SELECT COALESCE(TRIM(description), '') <> '' FROM items WHERE id = ?1",
                    [item_id],
                    |r| r.get::<_, i64>(0),
                )
                .map(|v| v != 0)
                .unwrap_or(false);
            let already_queued: bool = conn
                .query_row(
                    "SELECT 1 FROM jobs WHERE kind = 'import_url' AND item_id = ?1 \
                     AND state IN ('queued', 'running', 'fetching') LIMIT 1",
                    [item_id],
                    |_| Ok(true),
                )
                .optional()
                .unwrap_or(None)
                .unwrap_or(false);
            if (!has_desc || img_cnt == 0) && !already_queued {
                let booth_url = payload
                    .pointer("/booth/canonicalUrl")
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.is_empty())
                    .map(|s| s.to_string())
                    .unwrap_or_else(|| format!("https://booth.pm/ja/items/{bid}"));
                let url_payload = json!({ "url": booth_url }).to_string();
                if conn
                    .execute(
                        "INSERT INTO jobs(kind, item_id, payload, state, attempts, priority, created_at) \
                         VALUES ('import_url', ?1, ?2, 'queued', 0, 10, ?3)",
                        params![item_id, url_payload, now_iso()],
                    )
                    .is_ok()
                {
                    booth_fetch_job_id = Some(conn.last_insert_rowid());
                }
            }
        }

        Ok(json!({
            "itemId": item_id,
            "assetId": asset_id,
            "path": effective_path_str,
            "copied": copied,
            "container": container,
            "sha256": sha256,
            "indexedEntries": indexed_entries,
            "boothFetchJobId": booth_fetch_job_id,
        }))
    })
    .await
    .map_err(|e| e.to_string())?
}

fn classify_file_ext(ext: &str) -> (&'static str, &'static str) {
    match ext {
        "unitypackage" => ("unitypackage", "package"),
        "zip" => ("zip", "archive"),
        "rar" => ("rar", "archive"),
        "7z" => ("7z", "archive"),
        "tar" | "gz" | "tgz" => ("tar", "archive"),
        "png" | "jpg" | "jpeg" | "webp" | "gif" | "psd" | "tif" | "tiff" => ("file", "image"),
        "fbx" | "blend" | "obj" | "glb" | "gltf" => ("file", "model"),
        _ => ("file", "other"),
    }
}

fn index_asset_contents(conn: &Connection, asset_id: i64, path: &Path, container: &str) -> usize {
    let ext = ext_lowercase(&path.to_string_lossy());
    let now = now_iso();
    if is_archive_container(container) || matches!(ext.as_str(), "zip" | "rar" | "7z") {
        match list_archive_entries(path) {
            Ok(entries) => {
                let count = entries.len();
                let _ = conn.execute("DELETE FROM archive_entries WHERE asset_id = ?1", [asset_id]);
                for e in &entries {
                    let e_ext = if e.is_dir {
                        None
                    } else {
                        let ex = ext_lowercase(&e.entry_path);
                        if ex.is_empty() { None } else { Some(ex) }
                    };
                    let _ = conn.execute(
                        "INSERT OR IGNORE INTO archive_entries(asset_id, entry_path, entry_size, is_dir, ext) \
                         VALUES (?1, ?2, ?3, ?4, ?5)",
                        params![asset_id, e.entry_path, e.bytes as i64, if e.is_dir { 1 } else { 0 }, e_ext],
                    );
                }
                let listing_json = serde_json::json!({
                    "mode": "metadata",
                    "complete": true,
                    "contentReadLimited": false,
                    "stoppedReason": serde_json::Value::Null,
                    "flags": [],
                    "listedEntries": count,
                })
                .to_string();
                let _ = conn.execute(
                    "UPDATE assets SET index_state = 'done', index_error = NULL, indexed_at = ?1, archive_listing = ?2 WHERE id = ?3",
                    params![now, listing_json, asset_id],
                );
                count
            }
            Err(e) => {
                let _ = conn.execute(
                    "UPDATE assets SET index_state = 'failed', index_error = ?1 WHERE id = ?2",
                    params![e.to_string(), asset_id],
                );
                0
            }
        }
    } else if container == "unitypackage" || ext == "unitypackage" {
        match list_unitypackage_assets(path) {
            Ok(assets) => {
                let count = assets.len();
                let _ = conn.execute("DELETE FROM unitypackage_assets WHERE asset_id = ?1", [asset_id]);
                for a in &assets {
                    let e_ext = {
                        let ex = ext_lowercase(&a.asset_path);
                        if ex.is_empty() { None } else { Some(ex) }
                    };
                    let _ = conn.execute(
                        "INSERT OR IGNORE INTO unitypackage_assets(asset_id, guid, asset_path, type, size, has_preview) \
                         VALUES (?1, ?2, ?3, ?4, ?5, 0)",
                        params![asset_id, a.guid, a.asset_path, e_ext, a.bytes as i64],
                    );
                }
                let _ = conn.execute(
                    "UPDATE assets SET index_state = 'done', index_error = NULL, indexed_at = ?1 WHERE id = ?2",
                    params![now, asset_id],
                );
                count
            }
            Err(e) => {
                let _ = conn.execute(
                    "UPDATE assets SET index_state = 'failed', index_error = ?1 WHERE id = ?2",
                    params![e.to_string(), asset_id],
                );
                0
            }
        }
    } else {
        0
    }
}

// ---------- check_update ----------

async fn handle_check_update_job(state: &AppState, job: &ClaimedJob) -> Result<Value, String> {
    let item_id = job
        .item_id
        .or_else(|| job.payload.get("itemId").and_then(|v| v.as_i64()))
        .ok_or_else(|| "check_update missing item_id".to_string())?;

    let (source_site, source_item_id) = {
        let db = state.db.clone();
        tokio::task::spawn_blocking(move || -> Result<(String, Option<String>), String> {
            let conn = db.conn().map_err(|e| e.to_string())?;
            let row = conn
                .query_row(
                    "SELECT source_site, source_item_id FROM items WHERE id = ?1",
                    [item_id],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()
                .map_err(|e| e.to_string())?;
            row.ok_or_else(|| format!("item not found: {item_id}"))
        })
        .await
        .map_err(|e| e.to_string())??
    };

    if source_site != "booth" {
        return Ok(json!({ "itemId": item_id, "skipped": true, "reason": "not a booth item" }));
    }
    let Some(booth_id) = source_item_id.filter(|s| !s.trim().is_empty()) else {
        return Ok(json!({ "itemId": item_id, "skipped": true, "reason": "missing source_item_id" }));
    };

    match state.booth.fetch_item(&booth_id).await {
        Ok(meta) => {
            let db = state.db.clone();
            tokio::task::spawn_blocking(move || -> Result<Value, String> {
                let conn = db.conn().map_err(|e| e.to_string())?;
                let t = now_iso();
                let prev: Option<(Option<String>, Option<String>, Option<String>)> = conn
                    .query_row(
                        "SELECT json_hash, files_json, price_text FROM source_snapshots \
                         WHERE item_id = ?1 ORDER BY id DESC LIMIT 1",
                        [item_id],
                        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                    )
                    .optional()
                    .map_err(|e| e.to_string())?;
                let (new_hash, new_files_json, new_price) =
                    record_booth_snapshot(&conn, item_id, &meta, &t);
                let new_price_yen = parse_price_yen(new_price.as_deref());
                let _ = conn.execute(
                    "UPDATE items SET source_gone = 0, last_checked_at = ?1, \
                     price_text = COALESCE(?2, price_text), price_yen = COALESCE(?3, price_yen) WHERE id = ?4",
                    params![t, new_price, new_price_yen, item_id],
                );
                let mut changed = false;
                if let Some((prev_hash, prev_files, prev_price)) = prev {
                    if prev_hash.as_deref() != Some(new_hash.as_str()) {
                        changed = true;
                        let update_kind = if prev_files.as_deref() != Some(new_files_json.as_str()) {
                            let prev_len = prev_files
                                .as_deref()
                                .and_then(|s| serde_json::from_str::<Vec<Value>>(s).ok())
                                .map(|v| v.len())
                                .unwrap_or(0);
                            if meta.files.len() > prev_len {
                                "new_file"
                            } else {
                                "file_changed"
                            }
                        } else if prev_price.as_deref() != new_price.as_deref() {
                            "price_changed"
                        } else {
                            "file_changed"
                        };
                        let detail = json!({
                            "boothId": booth_id,
                            "title": meta.title,
                            "prevPrice": prev_price,
                            "price": new_price,
                            "filesCount": meta.files.len(),
                        });
                        let _ = conn.execute(
                            "INSERT INTO updates(item_id, detected_at, kind, detail_json, applied) \
                             VALUES (?1, ?2, ?3, ?4, 0)",
                            params![item_id, t, update_kind, detail.to_string()],
                        );
                    }
                }
                Ok(json!({
                    "itemId": item_id,
                    "boothId": booth_id,
                    "changed": changed,
                }))
            })
            .await
            .map_err(|e| e.to_string())?
        }
        Err(e) if e.status == 404 => {
            let db = state.db.clone();
            tokio::task::spawn_blocking(move || -> Result<Value, String> {
                let conn = db.conn().map_err(|e| e.to_string())?;
                let t = now_iso();
                let _ = conn.execute(
                    "UPDATE items SET source_gone = 1, last_checked_at = ?1 WHERE id = ?2",
                    params![t, item_id],
                );
                let detail = json!({ "boothId": booth_id, "status": 404 });
                let _ = conn.execute(
                    "INSERT INTO updates(item_id, detected_at, kind, detail_json, applied) \
                     VALUES (?1, ?2, 'source_gone', ?3, 0)",
                    params![item_id, t, detail.to_string()],
                );
                Ok(json!({ "itemId": item_id, "boothId": booth_id, "sourceGone": true }))
            })
            .await
            .map_err(|e| e.to_string())?
        }
        Err(e) => Err(e.to_string()),
    }
}

// ---------- workbench_scan / workbench_scan_all / structure ----------

fn summarize_non_upkg_entries(entries: &[av_core::archive::ArchiveEntryInfo]) -> String {
    let mut file_count = 0usize;
    let mut ext_counts: std::collections::BTreeMap<String, usize> = std::collections::BTreeMap::new();
    for e in entries {
        if e.is_dir {
            continue;
        }
        file_count += 1;
        let ext = ext_lowercase(&e.entry_path);
        let key = if ext.is_empty() {
            "无扩展名".to_string()
        } else {
            format!(".{ext}")
        };
        *ext_counts.entry(key).or_insert(0) += 1;
    }
    if file_count == 0 {
        return "压缩包为空（未找到 .unitypackage 文件）".to_string();
    }
    let mut top: Vec<(String, usize)> = ext_counts.into_iter().collect();
    top.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    let kinds: Vec<String> = top
        .into_iter()
        .take(4)
        .map(|(k, c)| format!("{k}×{c}"))
        .collect();
    format!(
        "压缩包内不含 .unitypackage（共 {file_count} 个文件：{}），无法通过 UnityPackage 直接导入；请到素材详情页解压或直接将包内文件拖入 Unity Project",
        kinds.join("、")
    )
}

fn cleanup_stale_asset_units(conn: &Connection, asset_id: i64, keep_rel_paths: &[String]) {
    if keep_rel_paths.is_empty() {
        let _ = conn.execute("DELETE FROM asset_units WHERE asset_id = ?1", [asset_id]);
        return;
    }
    let ph = std::iter::repeat_n("?", keep_rel_paths.len())
        .collect::<Vec<_>>()
        .join(",");
    let sql = format!("DELETE FROM asset_units WHERE asset_id = ? AND rel_path NOT IN ({ph})");
    let mut params_v: Vec<rusqlite::types::Value> = Vec::with_capacity(keep_rel_paths.len() + 1);
    params_v.push(rusqlite::types::Value::Integer(asset_id));
    for rp in keep_rel_paths {
        params_v.push(rusqlite::types::Value::Text(rp.clone()));
    }
    let _ = conn.execute(&sql, rusqlite::params_from_iter(params_v.iter()));
}

async fn handle_workbench_scan_job(state: &AppState, job: &ClaimedJob) -> Result<Value, String> {
    let db = state.db.clone();
    let kind = job.kind.clone();
    let item_id = job.item_id.or_else(|| {
        job.payload
            .get("itemId")
            .and_then(|v| v.as_i64())
            .filter(|&n| n > 0)
    });
    let explicit_all = kind == "workbench_scan_all"
        || job.payload.get("all").and_then(|v| v.as_bool()).unwrap_or(false);
    let scan_all = explicit_all || (kind != "structure" && item_id.is_none());
    if !scan_all && item_id.is_none() {
        return Err("structure job missing itemId".to_string());
    }
    let only_missing = job
        .payload
        .get("onlyMissing")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);

    tokio::task::spawn_blocking(move || -> Result<Value, String> {
        let conn = db.conn().map_err(|e| e.to_string())?;
        let assets: Vec<(i64, i64, String, String, i64)> = if scan_all {
            let sql = if only_missing {
                "SELECT id, item_id, path, container, size FROM assets \
                 WHERE status <> 'trashed' \
                 AND NOT EXISTS (SELECT 1 FROM asset_units u WHERE u.asset_id = assets.id) \
                 ORDER BY id ASC"
            } else {
                "SELECT id, item_id, path, container, size FROM assets \
                 WHERE status <> 'trashed' \
                 ORDER BY id ASC"
            };
            let mut stmt = conn.prepare(sql).map_err(|e| e.to_string())?;
            let rows = stmt
                .query_map([], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
                })
                .map_err(|e| e.to_string())?
                .filter_map(|r| r.ok())
                .collect();
            rows
        } else {
            let iid = item_id.unwrap();
            let mut stmt = conn
                .prepare(
                    "SELECT id, item_id, path, container, size FROM assets \
                     WHERE item_id = ?1 AND status <> 'trashed' ORDER BY id ASC",
                )
                .map_err(|e| e.to_string())?;
            let rows = stmt
                .query_map([iid], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
                })
                .map_err(|e| e.to_string())?
                .filter_map(|r| r.ok())
                .collect();
            rows
        };

        let mut assets_scanned = 0usize;
        let mut units_upserted = 0usize;
        let mut dirty_items = std::collections::HashSet::new();

        for (asset_id, iid, asset_path, container, size) in assets {
            let p = Path::new(&asset_path);
            let now = now_iso();
            let name = basename_str(&asset_path);
            let ext = ext_lowercase(&asset_path);
            assets_scanned += 1;

            if !p.exists() {
                let reason = "本地源文件缺失或已被移动，无法分析结构";
                let ev = json!({ "reason": reason, "summary": reason }).to_string();
                let fmt = if container.trim().is_empty() { "unknown" } else { container.as_str() };
                let _ = conn.execute(
                    "INSERT INTO asset_units(asset_id, item_id, rel_path, format, kind, name, size, policy, importable, parse_state, parse_error, evidence_json, created_at, updated_at) \
                     VALUES (?1, ?2, '', ?3, 'container', ?4, ?5, 'unknown_structure', 0, 'failed', ?6, ?7, ?8, ?8) \
                     ON CONFLICT(asset_id, rel_path) DO UPDATE SET item_id = excluded.item_id, format = excluded.format, kind = 'container', name = excluded.name, size = excluded.size, policy = 'unknown_structure', importable = 0, parse_state = 'failed', parse_error = excluded.parse_error, evidence_json = excluded.evidence_json, updated_at = excluded.updated_at",
                    params![asset_id, iid, fmt, name, size, reason, ev, now],
                );
                cleanup_stale_asset_units(&conn, asset_id, &[String::new()]);
                units_upserted += 1;
                dirty_items.insert(iid);
                continue;
            }

            if !p.is_file() {
                let reason = "该资产是本地目录而非单个 .unitypackage，请直接打开目录或在素材详情页定位文件";
                let ev = json!({ "reason": reason, "summary": reason }).to_string();
                let _ = conn.execute(
                    "INSERT INTO asset_units(asset_id, item_id, rel_path, format, kind, name, size, policy, importable, parse_state, parse_error, evidence_json, created_at, updated_at) \
                     VALUES (?1, ?2, '', 'folder', 'container', ?3, ?4, 'unknown_structure', 0, 'ok', NULL, ?5, ?6, ?6) \
                     ON CONFLICT(asset_id, rel_path) DO UPDATE SET item_id = excluded.item_id, format = 'folder', kind = 'container', name = excluded.name, size = excluded.size, policy = 'unknown_structure', importable = 0, parse_state = 'ok', parse_error = NULL, evidence_json = excluded.evidence_json, updated_at = excluded.updated_at",
                    params![asset_id, iid, name, size, ev, now],
                );
                cleanup_stale_asset_units(&conn, asset_id, &[String::new()]);
                units_upserted += 1;
                dirty_items.insert(iid);
                continue;
            }

            if container == "unitypackage" || ext == "unitypackage" {
                let _ = conn.execute(
                    "INSERT INTO asset_units(asset_id, item_id, rel_path, format, kind, name, size, policy, importable, parse_state, parse_error, created_at, updated_at) \
                     VALUES (?1, ?2, '', 'unitypackage', 'unitypackage', ?3, ?4, 'single_unitypackage', 1, 'ok', NULL, ?5, ?5) \
                     ON CONFLICT(asset_id, rel_path) DO UPDATE SET item_id = excluded.item_id, name = excluded.name, size = excluded.size, policy = 'single_unitypackage', importable = 1, parse_state = 'ok', parse_error = NULL, updated_at = excluded.updated_at",
                    params![asset_id, iid, name, size, now],
                );
                cleanup_stale_asset_units(&conn, asset_id, &[String::new()]);
                units_upserted += 1;
                let has_upkg: i64 = conn
                    .query_row(
                        "SELECT COUNT(*) FROM unitypackage_assets WHERE asset_id = ?1",
                        [asset_id],
                        |r| r.get(0),
                    )
                    .unwrap_or(0);
                if has_upkg == 0 {
                    let _ = index_asset_contents(&conn, asset_id, p, "unitypackage");
                }
                dirty_items.insert(iid);
            } else if is_archive_container(&container) || matches!(ext.as_str(), "zip" | "rar" | "7z") {
                let target_container = if is_archive_container(&container) {
                    container.as_str()
                } else {
                    ext.as_str()
                };
                match list_archive_entries(p) {
                    Ok(entries) => {
                        let has_arch: i64 = conn
                            .query_row(
                                "SELECT COUNT(*) FROM archive_entries WHERE asset_id = ?1",
                                [asset_id],
                                |r| r.get(0),
                            )
                            .unwrap_or(0);
                        if has_arch == 0 {
                            let _ = index_asset_contents(&conn, asset_id, p, target_container);
                        }

                        let mut found_pkgs: Vec<(String, String, i64, bool)> = Vec::new();
                        let mut nested_archives: Vec<(String, u64)> = Vec::new();
                        for e in &entries {
                            if e.is_dir {
                                continue;
                            }
                            let low = e.entry_path.to_ascii_lowercase();
                            if low.ends_with(".unitypackage") {
                                found_pkgs.push((
                                    e.entry_path.clone(),
                                    basename_str(&e.entry_path),
                                    e.bytes as i64,
                                    false,
                                ));
                            } else if (low.ends_with(".zip") || low.ends_with(".rar") || low.ends_with(".7z"))
                                && e.bytes <= 512 * 1024 * 1024
                                && nested_archives.len() < 8
                            {
                                nested_archives.push((e.entry_path.clone(), e.bytes));
                            }
                        }

                        if !nested_archives.is_empty() {
                            if let Ok(td) = tempfile::tempdir() {
                                for (idx, (nested_path, _)) in nested_archives.iter().enumerate() {
                                    let nested_ext = ext_lowercase(nested_path);
                                    let tmp_file = td.path().join(format!(
                                        "nested-{idx}.{}",
                                        if nested_ext.is_empty() { "zip" } else { nested_ext.as_str() }
                                    ));
                                    if extract_archive_entry_to_file(p, nested_path, &tmp_file, 512 * 1024 * 1024).is_ok() {
                                        if let Ok(inner_entries) = list_archive_entries(&tmp_file) {
                                            for ie in inner_entries {
                                                if !ie.is_dir && ie.entry_path.to_ascii_lowercase().ends_with(".unitypackage") {
                                                    found_pkgs.push((
                                                        format!("{nested_path}::{}", ie.entry_path),
                                                        basename_str(&ie.entry_path),
                                                        ie.bytes as i64,
                                                        true,
                                                    ));
                                                }
                                            }
                                        }
                                        let _ = std::fs::remove_file(&tmp_file);
                                    }
                                }
                            }
                        }

                        if found_pkgs.is_empty() {
                            let reason = summarize_non_upkg_entries(&entries);
                            let ev = json!({ "reason": reason, "summary": reason }).to_string();
                            let _ = conn.execute(
                                "INSERT INTO asset_units(asset_id, item_id, rel_path, format, kind, name, size, policy, importable, parse_state, parse_error, evidence_json, created_at, updated_at) \
                                 VALUES (?1, ?2, '', ?3, 'container', ?4, ?5, 'unknown_structure', 0, 'ok', NULL, ?6, ?7, ?7) \
                                 ON CONFLICT(asset_id, rel_path) DO UPDATE SET item_id = excluded.item_id, format = excluded.format, kind = 'container', name = excluded.name, size = excluded.size, policy = 'unknown_structure', importable = 0, parse_state = 'ok', parse_error = NULL, evidence_json = excluded.evidence_json, updated_at = excluded.updated_at",
                                params![asset_id, iid, target_container, name, size, ev, now],
                            );
                            cleanup_stale_asset_units(&conn, asset_id, &[String::new()]);
                            units_upserted += 1;
                        } else {
                            let pkg_policy = if found_pkgs.len() == 1 {
                                "single_unitypackage"
                            } else {
                                "nested_unitypackage"
                            };
                            let mut keep_paths: Vec<String> = Vec::with_capacity(found_pkgs.len());
                            for (rel_path, pkg_name, pkg_size, is_nested) in found_pkgs {
                                let ev = json!({
                                    "nested": is_nested,
                                    "reason": if is_nested { "从内层压缩包发现的 .unitypackage" } else { "从压缩包内发现的 .unitypackage" }
                                })
                                .to_string();
                                let _ = conn.execute(
                                    "INSERT INTO asset_units(asset_id, item_id, rel_path, format, kind, name, size, policy, importable, parse_state, parse_error, evidence_json, created_at, updated_at) \
                                     VALUES (?1, ?2, ?3, 'unitypackage', 'unitypackage', ?4, ?5, ?6, 1, 'ok', NULL, ?7, ?8, ?8) \
                                     ON CONFLICT(asset_id, rel_path) DO UPDATE SET item_id = excluded.item_id, format = 'unitypackage', kind = 'unitypackage', name = excluded.name, size = excluded.size, policy = excluded.policy, importable = 1, parse_state = 'ok', parse_error = NULL, evidence_json = excluded.evidence_json, updated_at = excluded.updated_at",
                                    params![asset_id, iid, rel_path, pkg_name, pkg_size, pkg_policy, ev, now],
                                );
                                keep_paths.push(rel_path);
                                units_upserted += 1;
                            }
                            cleanup_stale_asset_units(&conn, asset_id, &keep_paths);
                        }
                        dirty_items.insert(iid);
                    }
                    Err(e) => {
                        let reason = format!("读取压缩包目录失败：{e}");
                        let ev = json!({ "reason": reason, "summary": reason }).to_string();
                        let _ = conn.execute(
                            "INSERT INTO asset_units(asset_id, item_id, rel_path, format, kind, name, size, policy, importable, parse_state, parse_error, evidence_json, created_at, updated_at) \
                             VALUES (?1, ?2, '', ?3, 'container', ?4, ?5, 'unknown_structure', 0, 'failed', ?6, ?7, ?8, ?8) \
                             ON CONFLICT(asset_id, rel_path) DO UPDATE SET item_id = excluded.item_id, format = excluded.format, kind = 'container', name = excluded.name, size = excluded.size, policy = 'unknown_structure', importable = 0, parse_state = 'failed', parse_error = excluded.parse_error, evidence_json = excluded.evidence_json, updated_at = excluded.updated_at",
                            params![asset_id, iid, target_container, name, size, reason, ev, now],
                        );
                        cleanup_stale_asset_units(&conn, asset_id, &[String::new()]);
                        units_upserted += 1;
                        dirty_items.insert(iid);
                    }
                }
            } else {
                let label = if ext.is_empty() {
                    if container.trim().is_empty() { "文件" } else { container.as_str() }
                } else {
                    ext.as_str()
                };
                let reason = format!(
                    "该资产为 {label} 散装文件（非 .unitypackage），无法通过 UnityPackage 直接导入；请前往素材详情页「按住拖到 Unity Project」或定位源文件后手动拖入"
                );
                let ev = json!({ "reason": reason, "summary": reason }).to_string();
                let fmt = if ext.is_empty() { container.as_str() } else { ext.as_str() };
                let _ = conn.execute(
                    "INSERT INTO asset_units(asset_id, item_id, rel_path, format, kind, name, size, policy, importable, parse_state, parse_error, evidence_json, created_at, updated_at) \
                     VALUES (?1, ?2, '', ?3, 'container', ?4, ?5, 'unknown_structure', 0, 'ok', NULL, ?6, ?7, ?7) \
                     ON CONFLICT(asset_id, rel_path) DO UPDATE SET item_id = excluded.item_id, format = excluded.format, kind = 'container', name = excluded.name, size = excluded.size, policy = 'unknown_structure', importable = 0, parse_state = 'ok', parse_error = NULL, evidence_json = excluded.evidence_json, updated_at = excluded.updated_at",
                    params![asset_id, iid, fmt, name, size, ev, now],
                );
                cleanup_stale_asset_units(&conn, asset_id, &[String::new()]);
                units_upserted += 1;
                dirty_items.insert(iid);
            }
        }

        for iid in dirty_items {
            mark_search_dirty(&conn, iid);
        }

        Ok(json!({
            "assetsScanned": assets_scanned,
            "unitsUpserted": units_upserted,
            "all": scan_all,
        }))
    })
    .await
    .map_err(|e| e.to_string())?
}

fn mark_search_dirty(conn: &Connection, item_id: i64) {
    let _ = conn.execute(
        "INSERT INTO search_dirty(item_id, failures, error, refresh_only) \
         VALUES (?1, 0, NULL, 0) \
         ON CONFLICT(item_id) DO UPDATE SET failures = 0, error = NULL, refresh_only = 0",
        [item_id],
    );
}

// ---------- import (Unity import plan execution) ----------

const MAX_PACKAGE_BYTES: u64 = 2 * 1024 * 1024 * 1024;
const VERIFY_SAMPLE_LIMIT: usize = 500;

struct LoadedImportPlan {
    id: i64,
    item_id: i64,
    project_path: String,
    status: String,
    #[allow(dead_code)]
    precheck: Value,
    items: Vec<LoadedPlanItem>,
}

struct LoadedPlanItem {
    plan_item_id: i64,
    unit_id: i64,
    asset_id: i64,
    rel_path: String,
    policy: String,
    #[allow(dead_code)]
    unit_kind: String,
    unit_name: String,
    asset_path: String,
    asset_container: String,
    #[allow(dead_code)]
    asset_status: String,
}

struct CoverageResult {
    scope: &'static str,
    expected: usize,
    checked: usize,
    found: usize,
    missing: usize,
    missing_guids: Vec<String>,
    locations: Vec<Value>,
}

async fn handle_unity_import_job(state: &AppState, job: &ClaimedJob) -> Result<Value, String> {
    let plan_id = job
        .payload
        .get("planId")
        .and_then(|v| v.as_i64())
        .filter(|&n| n > 0)
        .ok_or_else(|| "import job missing valid payload.planId".to_string())?;

    let db = state.db.clone();
    let plan = tokio::task::spawn_blocking(move || -> Result<LoadedImportPlan, String> {
        let conn = db.conn().map_err(|e| e.to_string())?;
        let row = conn
            .query_row(
                "SELECT id, item_id, project_path, status, precheck_json \
                 FROM import_plans WHERE id = ?1",
                [plan_id],
                |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, i64>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, String>(3)?,
                        r.get::<_, Option<String>>(4)?,
                    ))
                },
            )
            .optional()
            .map_err(|e| e.to_string())?
            .ok_or_else(|| format!("导入计划不存在：#{plan_id}"))?;

        if row.3 == "running" {
            let active_run: Option<i64> = conn
                .query_row(
                    "SELECT id FROM import_runs WHERE plan_id = ?1 AND status = 'running' \
                     ORDER BY id DESC LIMIT 1",
                    [plan_id],
                    |r| r.get(0),
                )
                .optional()
                .map_err(|e| e.to_string())?;
            if let Some(rid) = active_run {
                let t = now_iso();
                let _ = conn.execute(
                    "UPDATE import_runs SET status = 'interrupted', finished_at = ?1, \
                     summary_json = ?2 WHERE id = ?3",
                    params![
                        t,
                        json!({ "reason": "previous import job lost/interrupted" }).to_string(),
                        rid
                    ],
                );
                let _ = conn.execute(
                    "UPDATE import_plans SET status = 'failed' WHERE id = ?1",
                    [plan_id],
                );
                return Err(
                    "该计划已有未完成的执行（已标记 interrupted），不会自动重试外部导入"
                        .to_string(),
                );
            }
        }

        let mut stmt = conn
            .prepare(
                "SELECT pi.id, pi.unit_id, pi.asset_id, u.rel_path, u.policy, u.kind, u.name, \
                        a.path, a.container, a.status \
                 FROM import_plan_items pi \
                 JOIN asset_units u ON u.id = pi.unit_id \
                 JOIN assets a ON a.id = pi.asset_id \
                 WHERE pi.plan_id = ?1 ORDER BY pi.id ASC",
            )
            .map_err(|e| e.to_string())?;
        let items: Vec<LoadedPlanItem> = stmt
            .query_map([plan_id], |r| {
                Ok(LoadedPlanItem {
                    plan_item_id: r.get(0)?,
                    unit_id: r.get(1)?,
                    asset_id: r.get(2)?,
                    rel_path: r.get(3)?,
                    policy: r.get(4)?,
                    unit_kind: r.get(5)?,
                    unit_name: r.get(6)?,
                    asset_path: r.get(7)?,
                    asset_container: r.get(8)?,
                    asset_status: r.get(9)?,
                })
            })
            .map_err(|e| e.to_string())?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string())?;

        Ok(LoadedImportPlan {
            id: row.0,
            item_id: row.1,
            project_path: row.2,
            status: row.3,
            precheck: safe_json_opt(&row.4),
            items,
        })
    })
    .await
    .map_err(|e| e.to_string())??;

    if plan.items.is_empty() {
        set_import_plan_status(&state.db, plan.id, "failed").await;
        return Err("导入计划中没有可执行的单元".to_string());
    }
    let _ = plan.status;

    // Connect to Unity MCP & verify active project path matches the plan.
    let endpoint_plan = unity_endpoint_plan(&state.db);
    let mut unity = UnityMcpClient::new(endpoint_plan.urls, 120_000);
    let editor = match unity.editor_info().await {
        Ok(info) => info,
        Err(e) => {
            set_import_plan_status(&state.db, plan.id, "failed").await;
            return Err(e.to_string());
        }
    };
    if editor.project_path.trim().is_empty() {
        set_import_plan_status(&state.db, plan.id, "failed").await;
        return Err("Unity 编辑器不可用或未返回工程路径".to_string());
    }
    if path_key(&editor.project_path) != path_key(&plan.project_path) {
        set_import_plan_status(&state.db, plan.id, "failed").await;
        return Err(format!(
            "Unity 当前工程与计划不一致：编辑器={}，计划={}",
            editor.project_path, plan.project_path
        ));
    }

    // Create import_runs & import_run_items rows, find/create projects row.
    let db = state.db.clone();
    let project_path = plan.project_path.clone();
    let run_plan_id = plan.id;
    let plan_item_pairs: Vec<(i64, i64)> = plan
        .items
        .iter()
        .map(|it| (it.plan_item_id, it.unit_id))
        .collect();
    let (project_id, run_id, run_item_ids) =
        tokio::task::spawn_blocking(move || -> Result<(i64, i64, Vec<i64>), String> {
            let mut conn = db.conn().map_err(|e| e.to_string())?;
            let tx = conn.transaction().map_err(|e| e.to_string())?;
            let p_norm = path_key(&project_path);
            let t = now_iso();
            let project_id = match tx
                .query_row(
                    "SELECT id FROM projects WHERE path_norm = ?1",
                    [&p_norm],
                    |r| r.get::<_, i64>(0),
                )
                .optional()
                .map_err(|e| e.to_string())?
            {
                Some(id) => id,
                None => {
                    let pname = base_name(&project_path);
                    tx.execute(
                        "INSERT INTO projects(name, path, path_norm, created_at) \
                         VALUES (?1, ?2, ?3, ?4)",
                        params![pname, project_path, p_norm, t],
                    )
                    .map_err(|e| e.to_string())?;
                    tx.last_insert_rowid()
                }
            };
            tx.execute(
                "INSERT INTO import_runs(plan_id, project_id, project_path, status, started_at, checked_count, expected_count) \
                 VALUES (?1, ?2, ?3, 'running', ?4, 0, 0)",
                params![run_plan_id, project_id, project_path, t],
            )
            .map_err(|e| e.to_string())?;
            let run_id = tx.last_insert_rowid();
            let mut run_item_ids = Vec::with_capacity(plan_item_pairs.len());
            for (plan_item_id, unit_id) in plan_item_pairs {
                tx.execute(
                    "INSERT INTO import_run_items(run_id, plan_item_id, unit_id, status) \
                     VALUES (?1, ?2, ?3, 'queued')",
                    params![run_id, plan_item_id, unit_id],
                )
                .map_err(|e| e.to_string())?;
                run_item_ids.push(tx.last_insert_rowid());
            }
            tx.execute(
                "UPDATE import_plans SET status = 'running' WHERE id = ?1",
                [run_plan_id],
            )
            .map_err(|e| e.to_string())?;
            tx.commit().map_err(|e| e.to_string())?;
            Ok((project_id, run_id, run_item_ids))
        })
        .await
        .map_err(|e| e.to_string())??;

    let staging_dir = state.staging_dir();
    let total = plan.items.len();
    let mut console_all: Vec<String> = Vec::new();
    let mut verified = 0usize;
    let mut partial = 0usize;
    let mut failed = 0usize;
    let mut unknown = 0usize;
    let mut cancelled = 0usize;
    let mut checked_total = 0usize;
    let mut expected_total = 0usize;
    let mut scopes: Vec<&'static str> = Vec::new();

    for (it, &run_item_id) in plan.items.iter().zip(run_item_ids.iter()) {
        if is_import_run_cancelled(&state.db, run_id).await {
            cancelled += 1;
            update_run_item(
                &state.db,
                run_item_id,
                "cancelled",
                None,
                Some(now_iso()),
                Some("CANCELLED: user cancelled".to_string()),
                Some(json!({ "phase": "staging", "possible_side_effect": false })),
            )
            .await;
            continue;
        }

        // Stage package file on disk
        let db_stage = state.db.clone();
        let stage_dir_c = staging_dir.clone();
        let asset_id = it.asset_id;
        let asset_path = it.asset_path.clone();
        let asset_container = it.asset_container.clone();
        let rel_path = it.rel_path.clone();
        let unit_name = it.unit_name.clone();
        let job_id = job.id;
        let staged_res = tokio::task::spawn_blocking(move || {
            stage_unit_package_sync(
                &db_stage,
                &stage_dir_c,
                asset_id,
                &asset_path,
                &asset_container,
                &rel_path,
                &unit_name,
                run_plan_id,
                run_id,
                job_id,
            )
        })
        .await
        .map_err(|e| e.to_string())?;

        let staged_path = match staged_res {
            Ok(p) => p,
            Err(err_msg) => {
                failed += 1;
                update_run_item(
                    &state.db,
                    run_item_id,
                    "failed",
                    None,
                    Some(now_iso()),
                    Some(err_msg),
                    Some(json!({
                        "phase": "staging",
                        "possible_side_effect": false,
                        "policy": it.policy,
                        "relPath": it.rel_path,
                    })),
                )
                .await;
                continue;
            }
        };
        let staged_path_str = staged_path.to_string_lossy().to_string();

        if is_import_run_cancelled(&state.db, run_id).await {
            cancelled += 1;
            update_run_item(
                &state.db,
                run_item_id,
                "cancelled",
                None,
                Some(now_iso()),
                Some("CANCELLED: user cancelled".to_string()),
                Some(json!({ "phase": "staging", "possible_side_effect": false })),
            )
            .await;
            continue;
        }

        // Send AssetDatabase.ImportPackage to Unity
        update_run_item(
            &state.db,
            run_item_id,
            "importing",
            Some(now_iso()),
            None,
            None,
            None,
        )
        .await;
        let _ = unity.clear_console().await;

        let escaped = staged_path_str.replace('"', "\"\"");
        let guard = unity_project_guard(&plan.project_path);
        let code = format!(
            "{guard}\
var ps = new string[] {{ @\"{escaped}\" }};\n\
var lines = new System.Collections.Generic.List<string>();\n\
foreach (var p in ps) {{\n\
  if (!System.IO.File.Exists(p)) {{ lines.Add(\"MISSING|\" + p); continue; }}\n\
  try {{ AssetDatabase.ImportPackage(p, false); lines.Add(\"QUEUED|\" + p + \"|\" + new System.IO.FileInfo(p).Length); }}\n\
  catch (System.Exception e) {{ lines.Add(\"ERROR|\" + p + \"|\" + e.Message.Replace(System.Environment.NewLine, \" \")); }}\n\
}}\n\
return string.Join(System.Environment.NewLine, lines.ToArray());"
        );

        let raw = match unity.csharp(&code).await {
            Ok(s) => s,
            Err(e) => {
                let msg = e.to_string();
                let low = msg.to_ascii_lowercase();
                let disconnected = low.contains("upstream")
                    || low.contains("http")
                    || low.contains("session")
                    || low.contains("connect")
                    || low.contains("timeout")
                    || low.contains("abort")
                    || low.contains("disconnect");
                if disconnected {
                    unknown += 1;
                    update_run_item(
                        &state.db,
                        run_item_id,
                        "unknown",
                        None,
                        Some(now_iso()),
                        Some(format!("UNKNOWN: {msg}")),
                        Some(json!({
                            "phase": "importing",
                            "possible_side_effect": true,
                            "stagedPath": staged_path_str,
                            "policy": it.policy,
                            "relPath": it.rel_path,
                        })),
                    )
                    .await;
                } else {
                    failed += 1;
                    update_run_item(
                        &state.db,
                        run_item_id,
                        "failed",
                        None,
                        Some(now_iso()),
                        Some(msg),
                        Some(json!({
                            "phase": "importing",
                            "possible_side_effect": false,
                            "stagedPath": staged_path_str,
                            "policy": it.policy,
                            "relPath": it.rel_path,
                        })),
                    )
                    .await;
                }
                continue;
            }
        };

        let mut queued_lines = Vec::new();
        let mut failed_lines = Vec::new();
        if raw.trim() == "PROJECT_MISMATCH" {
            failed_lines.push("当前打开的 Unity 工程和导入计划不一致".to_string());
        }
        for line in raw.lines() {
            let mut parts = line.splitn(2, '|');
            let tag = parts.next().unwrap_or("");
            let rest = parts.next().unwrap_or("");
            match tag {
                "QUEUED" => queued_lines.push(rest.to_string()),
                "ERROR" | "MISSING" => failed_lines.push(rest.to_string()),
                _ => {}
            }
        }
        if !failed_lines.is_empty() {
            failed += 1;
            update_run_item(
                &state.db,
                run_item_id,
                "failed",
                None,
                Some(now_iso()),
                Some(failed_lines.join("; ")),
                Some(json!({
                    "phase": "importing",
                    "possible_side_effect": false,
                    "stagedPath": staged_path_str,
                    "raw": raw,
                    "policy": it.policy,
                    "relPath": it.rel_path,
                })),
            )
            .await;
            continue;
        }
        if queued_lines.is_empty() {
            unknown += 1;
            update_run_item(
                &state.db,
                run_item_id,
                "unknown",
                None,
                Some(now_iso()),
                Some("UNKNOWN: Unity 没有返回可识别的导入结果".to_string()),
                Some(json!({
                    "phase": "importing",
                    "possible_side_effect": true,
                    "stagedPath": staged_path_str,
                    "raw": raw,
                    "policy": it.policy,
                    "relPath": it.rel_path,
                })),
            )
            .await;
            continue;
        }

        update_run_item(
            &state.db,
            run_item_id,
            "import_command_completed",
            None,
            None,
            None,
            Some(json!({
                "stagedPath": staged_path_str,
                "queued": queued_lines,
                "raw": raw,
            })),
        )
        .await;
        update_run_item(&state.db, run_item_id, "verifying", None, None, None, None).await;

        if is_import_run_cancelled(&state.db, run_id).await {
            cancelled += 1;
            update_run_item(
                &state.db,
                run_item_id,
                "cancelled",
                None,
                Some(now_iso()),
                Some("CANCELLED: user cancelled".to_string()),
                Some(json!({ "phase": "verifying", "possible_side_effect": true })),
            )
            .await;
            continue;
        }

        tokio::time::sleep(Duration::from_millis(1800)).await;
        if !unity.session_healthy().await {
            unknown += 1;
            update_run_item(
                &state.db,
                run_item_id,
                "unknown",
                None,
                Some(now_iso()),
                Some("UNKNOWN: Unity 会话在导入命令发出后断开（可能已产生副作用）".to_string()),
                Some(json!({
                    "phase": "verifying",
                    "possible_side_effect": true,
                    "stagedPath": staged_path_str,
                    "policy": it.policy,
                    "relPath": it.rel_path,
                })),
            )
            .await;
            continue;
        }

        let errs = unity.read_console_errors(20).await;
        console_all.extend(errs.iter().cloned());

        // Verify GUID coverage (retry scan once if Unity is still refreshing)
        let mut cov = verify_guid_coverage(
            state.db.clone(),
            plan.project_path.clone(),
            staged_path.clone(),
            it.asset_id,
        )
        .await;
        if cov.found == 0 && cov.expected > 0 {
            tokio::time::sleep(Duration::from_millis(2000)).await;
            cov = verify_guid_coverage(
                state.db.clone(),
                plan.project_path.clone(),
                staged_path.clone(),
                it.asset_id,
            )
            .await;
        }

        if cov.expected == 0 {
            unknown += 1;
            update_run_item(
                &state.db,
                run_item_id,
                "unknown",
                None,
                Some(now_iso()),
                Some("UNKNOWN: 没有可验证的期望 GUID".to_string()),
                Some(json!({
                    "phase": "verifying",
                    "possible_side_effect": true,
                    "stagedPath": staged_path_str,
                    "consoleErrors": errs,
                    "policy": it.policy,
                    "relPath": it.rel_path,
                })),
            )
            .await;
            continue;
        }

        checked_total += cov.checked;
        expected_total += cov.expected;
        scopes.push(cov.scope);

        let detail = json!({
            "stagedPath": staged_path_str,
            "consoleErrors": errs,
            "verificationScope": cov.scope,
            "checked": cov.checked,
            "expected": cov.expected,
            "found": cov.found,
            "missing": cov.missing,
            "missingGuids": cov.missing_guids,
            "policy": it.policy,
            "relPath": it.rel_path,
            "locations": cov.locations,
        });
        let item_status = if cov.missing == 0 && errs.is_empty() {
            verified += 1;
            "verified"
        } else {
            partial += 1;
            "partial_success"
        };
        update_run_item(
            &state.db,
            run_item_id,
            item_status,
            None,
            Some(now_iso()),
            None,
            Some(detail),
        )
        .await;

        let db_imp = state.db.clone();
        let imp_item_id = plan.item_id;
        let imp_asset_id = it.asset_id;
        let _ = tokio::task::spawn_blocking(move || {
            if let Ok(conn) = db_imp.conn() {
                let _ = conn.execute(
                    "INSERT INTO project_imports(project_id, item_id, asset_id, imported_at, note) \
                     VALUES (?1, ?2, ?3, ?4, ?5) \
                     ON CONFLICT(project_id, item_id, IFNULL(asset_id, 0)) \
                     DO UPDATE SET imported_at = excluded.imported_at",
                    params![
                        project_id,
                        imp_item_id,
                        imp_asset_id,
                        now_iso(),
                        "auto-import"
                    ],
                );
            }
        })
        .await;
    }

    // Finalize run & plan + cleanup staged files
    let was_cancelled = is_import_run_cancelled(&state.db, run_id).await;
    let final_status = if was_cancelled {
        "cancelled"
    } else if unknown > 0 {
        "unknown"
    } else if failed == total {
        "failed"
    } else if verified == total {
        "verified"
    } else {
        "partial_success"
    };
    let verification_scope: Option<&str> = if scopes.is_empty() {
        None
    } else if scopes.contains(&"sampled") {
        Some("sampled")
    } else {
        Some("all")
    };
    let plan_status = if matches!(final_status, "verified" | "partial_success") {
        "executed"
    } else {
        final_status
    };
    let summary = json!({
        "total": total,
        "verified": verified,
        "partial_success": partial,
        "failed": failed,
        "unknown": unknown,
        "cancelled": cancelled,
        "verificationScope": verification_scope,
        "checked": checked_total,
        "expected": expected_total,
        "phase": if was_cancelled { "cancelled" } else { "done" },
    });
    let console_trimmed: Vec<String> = console_all.into_iter().take(100).collect();

    let db_fin = state.db.clone();
    let final_status_s = final_status.to_string();
    let plan_status_s = plan_status.to_string();
    let scope_opt = verification_scope.map(|s| s.to_string());
    let summary_s = summary.to_string();
    let console_s = serde_json::to_string(&console_trimmed).unwrap_or_else(|_| "[]".to_string());
    let staging_dir_s = staging_dir.to_string_lossy().to_string();
    let should_clean = matches!(final_status, "verified" | "partial_success");

    tokio::task::spawn_blocking(move || {
        let Ok(conn) = db_fin.conn() else { return };
        let t = now_iso();
        let _ = conn.execute(
            "UPDATE import_runs SET status = ?1, finished_at = ?2, console_errors = ?3, \
             verification_scope = ?4, checked_count = ?5, expected_count = ?6, summary_json = ?7 \
             WHERE id = ?8",
            params![
                final_status_s,
                t,
                console_s,
                scope_opt,
                checked_total as i64,
                expected_total as i64,
                summary_s,
                run_id,
            ],
        );
        let _ = conn.execute(
            "UPDATE import_plans SET status = ?1 WHERE id = ?2",
            params![plan_status_s, run_plan_id],
        );
        let staged_rows: Vec<(i64, String)> = conn
            .prepare("SELECT id, path FROM staging_files WHERE run_id = ?1 AND state = 'in_use'")
            .ok()
            .and_then(|mut s| {
                s.query_map([run_id], |r| Ok((r.get(0)?, r.get(1)?)))
                    .ok()
                    .map(|it| it.filter_map(|r| r.ok()).collect())
            })
            .unwrap_or_default();
        for (sid, spath) in staged_rows {
            if should_clean {
                if is_sub_path(&staging_dir_s, &spath) {
                    let _ = std::fs::remove_file(&spath);
                }
                let _ = conn.execute(
                    "UPDATE staging_files SET state = 'cleaned', last_used_at = ?1 WHERE id = ?2",
                    params![t, sid],
                );
            } else {
                let _ = conn.execute(
                    "UPDATE staging_files SET state = 'stale', last_used_at = ?1 WHERE id = ?2",
                    params![t, sid],
                );
            }
        }
    })
    .await
    .map_err(|e| e.to_string())?;

    Ok(json!({
        "runId": run_id,
        "planId": run_plan_id,
        "status": final_status,
        "total": total,
        "verified": verified,
        "partial_success": partial,
        "failed": failed,
        "unknown": unknown,
        "cancelled": cancelled,
    }))
}

async fn set_import_plan_status(db: &av_db::pool::DbPool, plan_id: i64, status: &str) {
    let db = db.clone();
    let status = status.to_string();
    let _ = tokio::task::spawn_blocking(move || {
        if let Ok(conn) = db.conn() {
            let _ = conn.execute(
                "UPDATE import_plans SET status = ?1 WHERE id = ?2",
                params![status, plan_id],
            );
        }
    })
    .await;
}

async fn is_import_run_cancelled(db: &av_db::pool::DbPool, run_id: i64) -> bool {
    let db = db.clone();
    tokio::task::spawn_blocking(move || {
        db.conn()
            .ok()
            .and_then(|conn| {
                conn.query_row(
                    "SELECT status FROM import_runs WHERE id = ?1",
                    [run_id],
                    |r| r.get::<_, String>(0),
                )
                .ok()
            })
            .as_deref()
            == Some("cancelled")
    })
    .await
    .unwrap_or(false)
}

async fn update_run_item(
    db: &av_db::pool::DbPool,
    run_item_id: i64,
    status: &str,
    started_at: Option<String>,
    finished_at: Option<String>,
    error: Option<String>,
    detail: Option<Value>,
) {
    let db = db.clone();
    let status = status.to_string();
    let detail_s = detail.map(|v| v.to_string());
    let _ = tokio::task::spawn_blocking(move || {
        let Ok(conn) = db.conn() else { return };
        let _ = conn.execute(
            "UPDATE import_run_items \
             SET status = ?1, \
                 started_at = COALESCE(?2, started_at), \
                 finished_at = COALESCE(?3, finished_at), \
                 error = COALESCE(?4, error), \
                 detail_json = COALESCE(?5, detail_json) \
             WHERE id = ?6",
            params![status, started_at, finished_at, error, detail_s, run_item_id],
        );
    })
    .await;
}

fn sanitize_staged_filename(raw_name: &str, rel_path: &str) -> String {
    let hash8 = &sha256_text(rel_path)[..8];
    let base = basename_str(if raw_name.trim().is_empty() {
        rel_path
    } else {
        raw_name
    });
    let mut safe: String = base
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || matches!(c, '.' | '-' | '_') {
                c
            } else {
                '_'
            }
        })
        .collect();
    if safe.is_empty() {
        safe = "package.unitypackage".to_string();
    }
    if safe.to_ascii_lowercase().ends_with(".unitypackage") {
        let split = safe.len() - ".unitypackage".len();
        format!("{}-{hash8}{}", &safe[..split], &safe[split..])
    } else {
        format!("{safe}-{hash8}.unitypackage")
    }
}

fn register_staging_file(
    db: &av_db::pool::DbPool,
    dest: &Path,
    plan_id: i64,
    run_id: i64,
    job_id: i64,
) {
    let Ok(conn) = db.conn() else { return };
    let path_str = dest.to_string_lossy().to_string();
    let p_norm = path_key(&path_str);
    let size = std::fs::metadata(dest).map(|m| m.len() as i64).unwrap_or(0);
    let t = now_iso();
    let _ = conn.execute(
        "INSERT INTO staging_files(path_norm, path, size, plan_id, run_id, job_id, state, created_at, last_used_at) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'in_use', ?7, ?7) \
         ON CONFLICT(path_norm) DO UPDATE SET \
           size = excluded.size, plan_id = excluded.plan_id, run_id = excluded.run_id, \
           job_id = excluded.job_id, state = 'in_use', last_used_at = excluded.last_used_at, \
           cleanup_error = NULL",
        params![p_norm, path_str, size, plan_id, run_id, job_id, t],
    );
}

#[allow(clippy::too_many_arguments)]
fn stage_unit_package_sync(
    db: &av_db::pool::DbPool,
    staging_dir: &Path,
    asset_id: i64,
    asset_path: &str,
    asset_container: &str,
    rel_path: &str,
    unit_name: &str,
    plan_id: i64,
    run_id: i64,
    job_id: i64,
) -> Result<PathBuf, String> {
    if asset_container == "unitypackage" || rel_path.trim().is_empty() {
        let p = PathBuf::from(asset_path);
        if !p.is_file() {
            return Err(format!("文件不存在：{asset_path}"));
        }
        return Ok(p);
    }

    let parts: Vec<&str> = rel_path
        .split("::")
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .collect();
    if parts.is_empty() {
        return Err("缺少包内素材路径".to_string());
    }

    let dest_dir = staging_dir.join(asset_id.to_string());
    std::fs::create_dir_all(&dest_dir).map_err(|e| format!("创建 staging 目录失败：{e}"))?;
    let dest = dest_dir.join(sanitize_staged_filename(unit_name, rel_path));

    if is_archive_container(asset_container) {
        if parts.len() == 1 {
            extract_archive_entry_to_file(Path::new(asset_path), parts[0], &dest, MAX_PACKAGE_BYTES)
                .map_err(|e| e.to_string())?;
        } else {
            let tmp = tempfile::tempdir().map_err(|e| format!("创建临时目录失败：{e}"))?;
            let mut cur_archive = PathBuf::from(asset_path);
            for (idx, part) in parts.iter().enumerate() {
                if idx + 1 == parts.len() {
                    extract_archive_entry_to_file(&cur_archive, part, &dest, MAX_PACKAGE_BYTES)
                        .map_err(|e| e.to_string())?;
                } else {
                    let layer_ext = Path::new(part)
                        .extension()
                        .and_then(|s| s.to_str())
                        .map(|s| s.to_ascii_lowercase())
                        .filter(|e| matches!(e.as_str(), "zip" | "rar" | "7z"))
                        .unwrap_or_else(|| "zip".to_string());
                    let next_path = tmp.path().join(format!("layer-{idx}.{layer_ext}"));
                    extract_archive_entry_to_file(&cur_archive, part, &next_path, MAX_PACKAGE_BYTES)
                        .map_err(|e| e.to_string())?;
                    cur_archive = next_path;
                }
            }
        }
        register_staging_file(db, &dest, plan_id, run_id, job_id);
        return Ok(dest);
    }

    Err(format!("不支持的容器类型：{asset_container}"))
}

fn parse_meta_guid(meta_path: &Path) -> Option<String> {
    let mut file = std::fs::File::open(meta_path).ok()?;
    let mut buf = [0u8; 512];
    let n = file.read(&mut buf).ok()?;
    let text = String::from_utf8_lossy(&buf[..n]);
    for line in text.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("guid:") {
            let g = rest.trim();
            if g.len() == 32 && g.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Some(g.to_ascii_lowercase());
            }
        }
    }
    None
}

fn scan_project_meta_guids(project_path: &str) -> HashMap<String, String> {
    let assets_dir = Path::new(project_path).join("Assets");
    let mut map = HashMap::new();
    if !assets_dir.is_dir() {
        return map;
    }
    let root = Path::new(project_path);
    for entry in walkdir::WalkDir::new(&assets_dir)
        .max_depth(12)
        .follow_links(false)
        .into_iter()
        .filter_entry(|e| {
            if e.file_type().is_dir() {
                let name = e.file_name().to_string_lossy().to_ascii_lowercase();
                return !matches!(
                    name.as_str(),
                    "library" | "temp" | "obj" | "logs" | ".git" | ".svn" | "node_modules"
                );
            }
            true
        })
        .flatten()
    {
        if !entry.file_type().is_file() {
            continue;
        }
        let name = entry.file_name().to_string_lossy();
        if !name.to_ascii_lowercase().ends_with(".meta") {
            continue;
        }
        let Ok(rel) = entry.path().strip_prefix(root) else {
            continue;
        };
        let rel_str = rel.to_string_lossy().replace('\\', "/");
        if rel_str.len() <= 5 {
            continue;
        }
        let asset_rel = &rel_str[..rel_str.len() - 5];
        if let Some(guid) = parse_meta_guid(entry.path()) {
            map.insert(guid, asset_rel.to_string());
        }
    }
    map
}

async fn verify_guid_coverage(
    db: av_db::pool::DbPool,
    project_path: String,
    staged_path: PathBuf,
    asset_id: i64,
) -> CoverageResult {
    tokio::task::spawn_blocking(move || {
        let mut expected_set: Vec<String> = Vec::new();
        let mut seen: HashSet<String> = HashSet::new();

        if let Ok(assets) = list_unitypackage_assets(&staged_path) {
            for a in assets {
                let g = a.guid.trim().to_ascii_lowercase();
                if g.len() == 32 && g.bytes().all(|b| b.is_ascii_hexdigit()) && seen.insert(g.clone()) {
                    expected_set.push(g);
                }
            }
        }
        if expected_set.is_empty() {
            if let Ok(conn) = db.conn() {
                if let Ok(mut stmt) = conn.prepare(
                    "SELECT LOWER(guid) FROM unitypackage_assets WHERE asset_id = ?1",
                ) {
                    if let Ok(rows) = stmt.query_map([asset_id], |r| r.get::<_, String>(0)) {
                        for g in rows.flatten() {
                            let g = g.trim().to_ascii_lowercase();
                            if g.len() == 32
                                && g.bytes().all(|b| b.is_ascii_hexdigit())
                                && seen.insert(g.clone())
                            {
                                expected_set.push(g);
                            }
                        }
                    }
                }
            }
        }

        let expected = expected_set.len();
        if expected == 0 {
            return CoverageResult {
                scope: "all",
                expected: 0,
                checked: 0,
                found: 0,
                missing: 0,
                missing_guids: Vec::new(),
                locations: Vec::new(),
            };
        }

        let scope = if expected <= VERIFY_SAMPLE_LIMIT {
            "all"
        } else {
            "sampled"
        };
        let list = &expected_set[..expected.min(VERIFY_SAMPLE_LIMIT)];
        let guid_map = scan_project_meta_guids(&project_path);

        let mut missing_guids = Vec::new();
        let mut loc_pairs: Vec<(String, String)> = Vec::new();
        for g in list {
            match guid_map.get(g) {
                Some(p) => loc_pairs.push((g.clone(), p.clone())),
                None => missing_guids.push(g.clone()),
            }
        }
        let rank = |p: &str| {
            let low = p.to_ascii_lowercase();
            if low.ends_with(".prefab") {
                0
            } else if p.rsplit('/').next().unwrap_or(p).contains('.') {
                1
            } else {
                2
            }
        };
        loc_pairs.sort_by(|a, b| rank(&a.1).cmp(&rank(&b.1)).then_with(|| a.1.cmp(&b.1)));
        let locations: Vec<Value> = loc_pairs
            .into_iter()
            .take(50)
            .map(|(g, p)| json!({ "guid": g, "path": p }))
            .collect();

        let checked = list.len();
        let missing = missing_guids.len();
        let found = checked.saturating_sub(missing);
        missing_guids.truncate(50);

        CoverageResult {
            scope,
            expected,
            checked,
            found,
            missing,
            missing_guids,
            locations,
        }
    })
    .await
    .unwrap_or(CoverageResult {
        scope: "all",
        expected: 0,
        checked: 0,
        found: 0,
        missing: 0,
        missing_guids: Vec::new(),
        locations: Vec::new(),
    })
}

// ---------- match_avatars ----------

async fn handle_match_avatars_job(state: &AppState, job: &ClaimedJob) -> Result<Value, String> {
    let db = state.db.clone();
    let target_item_id = job
        .item_id
        .or_else(|| job.payload.get("itemId").and_then(|v| v.as_i64()));
    tokio::task::spawn_blocking(move || -> Result<Value, String> {
        let conn = db.conn().map_err(|e| e.to_string())?;
        let items: Vec<(i64, String)> = if let Some(iid) = target_item_id {
            let row: Option<(i64, String)> = conn
                .query_row(
                    "SELECT id, title FROM items WHERE id = ?1 AND status <> 'trashed'",
                    [iid],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()
                .map_err(|e| e.to_string())?;
            row.into_iter().collect()
        } else {
            let mut stmt = conn
                .prepare("SELECT id, title FROM items WHERE status <> 'trashed' ORDER BY id ASC")
                .map_err(|e| e.to_string())?;
            let rows = stmt
                .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
                .map_err(|e| e.to_string())?
                .filter_map(|r| r.ok())
                .collect();
            rows
        };

        let mut processed = 0usize;
        let mut matched = 0usize;
        for (iid, _title) in items {
            processed += 1;
            if let Ok(res) = crate::routes::domain_a::classify::match_item_avatars_db(&conn, iid) {
                let added = res.get("addedItem").and_then(|v| v.as_u64()).unwrap_or(0);
                let removed = res.get("removedItem").and_then(|v| v.as_u64()).unwrap_or(0);
                if added > 0 || removed > 0 {
                    mark_search_dirty(&conn, iid);
                }
                if added > 0 {
                    matched += 1;
                }
            }
        }
        Ok(json!({ "processed": processed, "matched": matched }))
    })
    .await
    .map_err(|e| e.to_string())?
}

// ---------- scan ----------

const SCAN_ARCHIVE_EXTS: &[&str] = &["zip", "7z", "rar", "unitypackage"];
const SCAN_SKIP_DIRS: &[&str] = &[
    "node_modules",
    ".git",
    "$RECYCLE.BIN",
    "System Volume Information",
    ".npm-cache",
    "dist",
];

fn walk_scan_archives(root_path: &str, max_depth: usize) -> (Vec<(String, u64, String, String, String)>, usize, u64) {
    let root = Path::new(root_path);
    let mut files = Vec::new();
    let mut dirs = 0usize;
    let mut total_bytes = 0u64;
    if !root.is_dir() {
        return (files, dirs, total_bytes);
    }
    for entry in walkdir::WalkDir::new(root)
        .max_depth(max_depth)
        .follow_links(false)
        .into_iter()
        .filter_entry(|e| {
            if e.file_type().is_dir() {
                let name = e.file_name().to_string_lossy();
                return !SCAN_SKIP_DIRS.iter().any(|s| name.eq_ignore_ascii_case(s));
            }
            true
        })
        .flatten()
    {
        if entry.file_type().is_dir() {
            dirs += 1;
            continue;
        }
        if !entry.file_type().is_file() {
            continue;
        }
        let path_str = entry.path().to_string_lossy().to_string();
        let ext = ext_lowercase(&path_str);
        if !SCAN_ARCHIVE_EXTS.contains(&ext.as_str()) {
            continue;
        }
        let Ok(meta) = entry.metadata() else { continue };
        let size = meta.len();
        let mtime = meta.modified().ok().map(iso_from_system_time).unwrap_or_else(now_iso);
        let (container, kind) = classify_file_ext(&ext);
        total_bytes += size;
        files.push((path_str, size, mtime, container.to_string(), kind.to_string()));
        if files.len() >= 20_000 {
            break;
        }
    }
    (files, dirs, total_bytes)
}

async fn handle_scan_job(state: &AppState, job: &ClaimedJob) -> Result<Value, String> {
    let db = state.db.clone();
    let payload = job.payload.clone();
    tokio::task::spawn_blocking(move || -> Result<Value, String> {
        let conn = db.conn().map_err(|e| e.to_string())?;
        let mode = payload.get("mode").and_then(|v| v.as_str()).unwrap_or("");
        let preview_id = payload.get("previewId").and_then(|v| v.as_i64()).filter(|&n| n > 0);
        let deep = payload.get("deep").and_then(|v| v.as_bool()).unwrap_or(false);
        let part_root_only = payload
            .pointer("/partition/rootFilesOnly")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let part_max_depth = payload
            .pointer("/partition/maxDepth")
            .and_then(|v| v.as_u64())
            .map(|d| d.clamp(1, 32) as usize);
        let max_depth = if part_root_only {
            1
        } else if let Some(d) = part_max_depth {
            d
        } else if deep {
            16
        } else {
            6
        };

        if let Some(pid) = preview_id {
            if mode == "apply" {
                let apply_run_id = payload.get("applyRunId").and_then(|v| v.as_i64());
                let root_id_hint = payload.get("rootId").and_then(|v| v.as_i64());
                let mut applied = 0usize;
                let mut missing = 0usize;
                let mut stale = 0usize;
                let mut failed = 0usize;
                if let Some(files) = payload.get("files").and_then(|v| v.as_array()) {
                    for f in files {
                        let Some(fpath) = f
                            .as_str()
                            .or_else(|| f.get("path").and_then(|v| v.as_str()))
                        else {
                            continue;
                        };
                        let p = Path::new(fpath);
                        let p_norm = normalize_path(fpath);
                        if !p.is_file() {
                            stale += 1;
                            let _ = conn.execute(
                                "UPDATE scan_preview_items SET error = '文件在应用前已不存在' \
                                 WHERE preview_id = ?1 AND path_norm = ?2",
                                params![pid, p_norm],
                            );
                            continue;
                        }
                        let ext = ext_lowercase(fpath);
                        let (container, kind) = classify_file_ext(&ext);
                        let meta = std::fs::metadata(p).ok();
                        let size = meta.as_ref().map(|m| m.len() as i64).unwrap_or(0);
                        let mtime = meta.and_then(|m| m.modified().ok()).map(iso_from_system_time);
                        let existing: Option<(i64, i64)> = conn
                            .query_row(
                                "SELECT id, item_id FROM assets WHERE path_norm = ?1",
                                [&p_norm],
                                |r| Ok((r.get(0)?, r.get(1)?)),
                            )
                            .optional()
                            .map_err(|e| e.to_string())?;
                        let res: Result<(i64, i64), String> = if let Some((aid, iid)) = existing {
                            let _ = conn.execute(
                                "UPDATE assets SET size = ?1, mtime = ?2, status = 'present', last_verified_at = ?3 WHERE id = ?4",
                                params![size, mtime, now_iso(), aid],
                            );
                            Ok((aid, iid))
                        } else {
                            let root_id = root_id_hint.or_else(|| {
                                let parent = p.parent().map(|d| d.to_string_lossy().into_owned());
                                resolve_root_id(&conn, &p_norm, parent.as_deref()).ok()
                            });
                            match root_id {
                                None => Err("无法解析资产所属库目录".to_string()),
                                Some(root_id) => {
                                    let title = stem_str(fpath);
                                    create_item(&conn, None, &title, "local", None, None, None, "inbox")
                                        .map_err(|e| e.0.to_string())
                                        .and_then(|iid| {
                                            upsert_asset(
                                                &conn,
                                                iid,
                                                kind,
                                                container,
                                                fpath,
                                                &p_norm,
                                                root_id,
                                                size,
                                                mtime.as_deref(),
                                                "scan",
                                            )
                                            .map_err(|e| e.0.to_string())
                                            .map(|(aid, _)| (aid, iid))
                                        })
                                }
                            }
                        };
                        match res {
                            Ok((aid, iid)) => {
                                let _ = index_asset_contents(&conn, aid, p, container);
                                let _ = crate::routes::domain_a::classify::match_item_avatars_db(&conn, iid);
                                let _ = crate::routes::domain_a::classify::apply_category_evidence(&conn, iid, true);
                                mark_search_dirty(&conn, iid);
                                let _ = conn.execute(
                                    "UPDATE scan_preview_items SET applied = 1, error = NULL, asset_id = ?1, item_id = ?2 \
                                     WHERE preview_id = ?3 AND path_norm = ?4",
                                    params![aid, iid, pid, p_norm],
                                );
                                applied += 1;
                            }
                            Err(err_msg) => {
                                failed += 1;
                                let _ = conn.execute(
                                    "UPDATE scan_preview_items SET error = ?1 \
                                     WHERE preview_id = ?2 AND path_norm = ?3",
                                    params![err_msg, pid, p_norm],
                                );
                            }
                        }
                    }
                }
                if let Some(miss_arr) = payload.get("markMissing").and_then(|v| v.as_array()) {
                    for mv in miss_arr {
                        let aid_opt = mv
                            .as_i64()
                            .or_else(|| mv.get("id").and_then(|v| v.as_i64()));
                        if let Some(aid) = aid_opt {
                            let ch = conn
                                .execute(
                                    "UPDATE assets SET status = 'missing' WHERE id = ?1 AND status <> 'trashed'",
                                    [aid],
                                )
                                .unwrap_or(0);
                            let _ = conn.execute(
                                "UPDATE scan_preview_items SET applied = 1, error = NULL \
                                 WHERE preview_id = ?1 AND asset_id = ?2 AND change = 'missing'",
                                params![pid, aid],
                            );
                            if ch > 0 {
                                missing += 1;
                            }
                        }
                    }
                }
                let t = now_iso();
                let preview_state = if failed > 0 || stale > 0 {
                    "partially_applied"
                } else {
                    "applied"
                };
                let _ = conn.execute(
                    "UPDATE scan_previews SET state = ?1, finished_at = ?2 WHERE id = ?3",
                    params![preview_state, t, pid],
                );
                if let Some(arid) = apply_run_id {
                    let run_state = if failed > 0 && applied == 0 && missing == 0 {
                        "failed"
                    } else {
                        "done"
                    };
                    let _ = conn.execute(
                        "UPDATE scan_apply_runs SET state = ?1, applied = ?2, failed = ?3, stale = ?4, finished_at = ?5 WHERE id = ?6",
                        params![run_state, (applied + missing) as i64, failed as i64, stale as i64, t, arid],
                    );
                }
                return Ok(json!({
                    "previewId": pid,
                    "mode": "apply",
                    "applied": applied,
                    "missing": missing,
                    "stale": stale,
                    "failed": failed,
                }));
            }

            // Preview mode: walk target path and populate scan_preview_items
            let preview_path: String = conn
                .query_row(
                    "SELECT path FROM scan_previews WHERE id = ?1",
                    [pid],
                    |r| r.get(0),
                )
                .map_err(|e| format!("scan_preview #{pid} not found: {e}"))?;
            let (files, dirs, total_bytes) = walk_scan_archives(&preview_path, max_depth);
            let t = now_iso();
            let mut new_cnt = 0usize;
            let mut changed_cnt = 0usize;
            let mut unchanged_cnt = 0usize;
            let mut missing_cnt = 0usize;
            let mut seen_norms: HashSet<String> = HashSet::with_capacity(files.len());
            let mut hash_entries: Vec<String> = Vec::with_capacity(files.len());
            for (fpath, size, mtime, container, kind) in &files {
                let p_norm = normalize_path(fpath);
                seen_norms.insert(p_norm.clone());
                let item_key = sha256_text(&p_norm)[..16].to_string();
                let existing: Option<(i64, i64, Option<i64>, Option<String>)> = conn
                    .query_row(
                        "SELECT id, item_id, size, mtime FROM assets WHERE path_norm = ?1 AND status <> 'trashed'",
                        [&p_norm],
                        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
                    )
                    .optional()
                    .map_err(|e| e.to_string())?;
                let (change, prev_size, prev_mtime, aid, iid) = match existing {
                    None => {
                        new_cnt += 1;
                        ("new", None, None, None, None)
                    }
                    Some((aid, iid, ps, pm)) => {
                        if ps != Some(*size as i64) || pm.as_deref() != Some(mtime.as_str()) {
                            changed_cnt += 1;
                            ("changed", ps, pm, Some(aid), Some(iid))
                        } else {
                            unchanged_cnt += 1;
                            ("unchanged", ps, pm, Some(aid), Some(iid))
                        }
                    }
                };
                hash_entries.push(format!("{change}:{p_norm}:{size}:{mtime}"));
                let decision = if change == "unchanged" { "skip" } else { "pending" };
                let _ = conn.execute(
                    "INSERT INTO scan_preview_items(preview_id, item_key, path, path_norm, change, size, mtime, prev_size, prev_mtime, asset_id, item_id, container, kind, decision, applied, created_at) \
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, 0, ?15) \
                     ON CONFLICT(preview_id, item_key) DO UPDATE SET \
                       size = excluded.size, mtime = excluded.mtime, change = excluded.change, \
                       prev_size = excluded.prev_size, prev_mtime = excluded.prev_mtime, \
                       asset_id = excluded.asset_id, item_id = excluded.item_id",
                    params![
                        pid,
                        item_key,
                        fpath,
                        p_norm,
                        change,
                        *size as i64,
                        mtime,
                        prev_size,
                        prev_mtime,
                        aid,
                        iid,
                        container,
                        kind,
                        decision,
                        t,
                    ],
                );
            }
            // Detect existing DB assets under preview_path that are missing on disk
            let preview_norm = normalize_path(&preview_path);
            let db_assets: Vec<(i64, i64, String, String, Option<i64>, Option<String>, String, String)> = conn
                .prepare(
                    "SELECT id, item_id, path, path_norm, size, mtime, container, kind \
                     FROM assets WHERE status = 'present'",
                )
                .ok()
                .and_then(|mut s| {
                    s.query_map([], |r| {
                        Ok((
                            r.get(0)?,
                            r.get(1)?,
                            r.get(2)?,
                            r.get(3)?,
                            r.get(4)?,
                            r.get(5)?,
                            r.get(6)?,
                            r.get(7)?,
                        ))
                    })
                    .ok()
                    .map(|it| it.filter_map(|r| r.ok()).collect())
                })
                .unwrap_or_default();
            for (aid, iid, apath, apnorm, asize, amtime, acontainer, akind) in db_assets {
                if !is_sub_path(&preview_norm, &apnorm) || seen_norms.contains(&apnorm) {
                    continue;
                }
                if Path::new(&apath).exists() {
                    continue;
                }
                missing_cnt += 1;
                let item_key = sha256_text(&format!("missing:{apnorm}"))[..16].to_string();
                hash_entries.push(format!("missing:{apnorm}:{aid}"));
                let _ = conn.execute(
                    "INSERT INTO scan_preview_items(preview_id, item_key, path, path_norm, change, size, mtime, prev_size, prev_mtime, asset_id, item_id, container, kind, decision, applied, created_at) \
                     VALUES (?1, ?2, ?3, ?4, 'missing', ?5, ?6, ?5, ?6, ?7, ?8, ?9, ?10, 'pending', 0, ?11) \
                     ON CONFLICT(preview_id, item_key) DO UPDATE SET asset_id = excluded.asset_id, item_id = excluded.item_id",
                    params![pid, item_key, apath, apnorm, asize, amtime, aid, iid, acontainer, akind, t],
                );
            }
            hash_entries.sort();
            let plan_hash = sha256_text(&hash_entries.join("\n"));
            let truncated = files.len() >= 20_000;
            let counts = json!({
                "new": new_cnt,
                "changed": changed_cnt,
                "unchanged": unchanged_cnt,
                "missing": missing_cnt,
                "total": files.len() + missing_cnt,
            });
            let _ = conn.execute(
                "UPDATE scan_previews SET state = 'ready', complete = ?1, truncated = ?2, files = ?3, dirs = ?4, \
                 bytes = ?5, counts_json = ?6, plan_hash = ?7, finished_at = ?8 WHERE id = ?9",
                params![
                    if truncated { 0i64 } else { 1i64 },
                    if truncated { 1i64 } else { 0i64 },
                    files.len() as i64,
                    dirs as i64,
                    total_bytes as i64,
                    counts.to_string(),
                    plan_hash,
                    t,
                    pid,
                ],
            );
            return Ok(json!({
                "previewId": pid,
                "mode": "preview",
                "files": files.len(),
                "dirs": dirs,
                "bytes": total_bytes,
                "counts": counts,
                "planHash": plan_hash,
            }));
        }

        // Direct scan by rootId or path
        let target_path = if let Some(p) = payload
            .get("path")
            .and_then(|v| v.as_str())
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
        {
            p.to_string()
        } else if let Some(rid) = payload.get("rootId").and_then(|v| v.as_i64()) {
            conn.query_row(
                "SELECT path FROM library_roots WHERE id = ?1",
                [rid],
                |r| r.get::<_, String>(0),
            )
            .map_err(|e| format!("library_root #{rid} not found: {e}"))?
        } else {
            return Err("scan job missing payload.previewId, payload.rootId, or payload.path".to_string());
        };
        let root_id_opt = payload.get("rootId").and_then(|v| v.as_i64());
        let (files, dirs, total_bytes) = walk_scan_archives(&target_path, max_depth);
        let mut added = 0usize;
        let mut updated = 0usize;
        for (fpath, size, mtime, container, kind) in &files {
            let p_norm = normalize_path(fpath);
            let existing: Option<(i64, i64)> = conn
                .query_row(
                    "SELECT id, item_id FROM assets WHERE path_norm = ?1",
                    [&p_norm],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()
                .map_err(|e| e.to_string())?;
            if let Some((aid, iid)) = existing {
                let _ = conn.execute(
                    "UPDATE assets SET size = ?1, mtime = ?2, status = 'present', last_verified_at = ?3 WHERE id = ?4",
                    params![*size as i64, mtime, now_iso(), aid],
                );
                mark_search_dirty(&conn, iid);
                updated += 1;
            } else {
                let rid = match root_id_opt {
                    Some(r) => r,
                    None => resolve_root_id(&conn, &p_norm, Some(&target_path))
                        .map_err(|e| e.0.to_string())?,
                };
                let title = stem_str(fpath);
                let iid = create_item(&conn, None, &title, "local", None, None, None, "inbox")
                    .map_err(|e| e.0.to_string())?;
                let (aid, _) = upsert_asset(
                    &conn,
                    iid,
                    kind,
                    container,
                    fpath,
                    &p_norm,
                    rid,
                    *size as i64,
                    Some(mtime.as_str()),
                    "scan",
                )
                .map_err(|e| e.0.to_string())?;
                let _ = index_asset_contents(&conn, aid, Path::new(fpath), container);
                let _ = crate::routes::domain_a::classify::match_item_avatars_db(&conn, iid);
                let _ = crate::routes::domain_a::classify::apply_category_evidence(&conn, iid, true);
                mark_search_dirty(&conn, iid);
                added += 1;
            }
        }
        Ok(json!({
            "path": target_path,
            "files": files.len(),
            "dirs": dirs,
            "bytes": total_bytes,
            "added": added,
            "updated": updated,
        }))
    })
    .await
    .map_err(|e| e.to_string())?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copy_file_to_destination_copies_reuses_and_blocks_conflicts() {
        let base = std::env::temp_dir().join(format!("av-copy-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let src_dir = base.join("src");
        let dst_dir = base.join("dst");
        std::fs::create_dir_all(&src_dir).unwrap();
        std::fs::create_dir_all(&dst_dir).unwrap();

        let src_file = src_dir.join("sample.zip");
        std::fs::write(&src_file, b"hello-assetvault-copy").unwrap();
        let (sha, size) = sha256_file_bounded(&src_file, None, None).unwrap();
        let mt = std::fs::metadata(&src_file).unwrap().modified().ok();

        // 1. First copy succeeds and creates file in dst_dir
        let (target, copied) =
            copy_file_to_destination(&src_file, size, &sha, mt, &dst_dir, 1).unwrap();
        assert!(copied);
        assert_eq!(target, dst_dir.join("sample.zip"));
        assert_eq!(std::fs::read(&target).unwrap(), b"hello-assetvault-copy");

        // 2. Identical retry reuses existing target without failing
        let (target2, copied2) =
            copy_file_to_destination(&src_file, size, &sha, mt, &dst_dir, 2).unwrap();
        assert!(!copied2);
        assert_eq!(target2, target);

        // 3. Different-content collision is rejected without overwriting
        std::fs::write(&target, b"different-existing-file").unwrap();
        let err = copy_file_to_destination(&src_file, size, &sha, mt, &dst_dir, 3)
            .expect_err("must reject colliding different file");
        assert!(err.contains("不同内容的同名文件"));
        assert_eq!(std::fs::read(&target).unwrap(), b"different-existing-file");

        let _ = std::fs::remove_dir_all(&base);
    }
}
