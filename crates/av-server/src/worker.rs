use crate::routes::domain_a::common::{
    attach_tags, get_setting, reindex_item_search, SEARCH_INDEX_VERSION, SEARCH_PAUSE_KEY,
};
use crate::routes::domain_c::common::{
    basename_str, create_item, ext_lowercase, get_item_by_source, iso_from_system_time,
    parse_price_yen, resolve_root_id, sha256_file_bounded, sha256_text, stem_str, upsert_asset,
};
use crate::routes::domain_d::common::{
    base_name, match_avatar_by_text, safe_json_opt, unity_endpoint_plan, unity_project_guard,
    UnityMcpClient,
};
use crate::state::AppState;
use av_core::archive::{extract_zip_entry_to_file, list_unitypackage_assets, list_zip_entries};
use av_core::booth::{extract_booth_id, is_allowed_booth_url, BoothItemMeta};
use av_core::images::{make_thumbnail, probe_image};
use av_core::pathnorm::{is_sub_path, normalize_path, path_key};
use av_db::repo::now_iso;
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::Ordering;
use std::time::Duration;
use tokio::sync::watch;
use tokio::task::JoinHandle;

const SEARCH_IDLE_MS: u64 = 1500;
const SEARCH_BUSY_MS: u64 = 50;
const SEARCH_BATCH_SIZE: i64 = 12;

const JOB_IDLE_MS: u64 = 1000;
const JOB_BUSY_MS: u64 = 100;

const MAX_GALLERY_IMAGES: usize = 12;
const MAX_IMAGE_PIXELS: u64 = 64_000_000;
const LARGE_IMAGE_BYTES: usize = 128 * 1024;
const WORKER_HOLDER: &str = "rust-worker";

struct ClaimedJob {
    id: i64,
    kind: String,
    item_id: Option<i64>,
    payload: Value,
}

/// Spawn the lightweight background worker (FTS5 indexer + queued jobs runner).
/// Stops cleanly as soon as `shutdown_rx` turns `true` or is dropped.
pub fn spawn_worker(state: AppState, shutdown_rx: watch::Receiver<bool>) -> JoinHandle<()> {
    let search_state = state.clone();
    let search_rx = shutdown_rx.clone();
    let job_state = state;
    let job_rx = shutdown_rx;

    tokio::spawn(async move {
        tracing::info!("AssetVault background worker started");
        tokio::join!(
            run_search_loop(search_state, search_rx),
            run_job_loop(job_state, job_rx),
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

async fn run_job_loop(state: AppState, mut shutdown_rx: watch::Receiver<bool>) {
    loop {
        if *shutdown_rx.borrow() {
            break;
        }
        let db = state.db.clone();
        let claimed = match tokio::task::spawn_blocking(move || claim_next_job(&db)).await {
            Ok(opt) => opt,
            Err(e) => {
                tracing::warn!("job claim join error: {e}");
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
        let job_kind = job.kind.clone();
        let outcome = execute_job(&state, &job, &shutdown_rx).await;

        let db_done = state.db.clone();
        let _ = tokio::task::spawn_blocking(move || match outcome {
            Ok(detail) => finish_job_done(&db_done, job_id, &detail),
            Err(err_msg) => {
                tracing::warn!("job #{job_id} ({job_kind}) failed: {err_msg}");
                finish_job_failed(&db_done, job_id, &err_msg);
            }
        })
        .await;

        if wait_or_shutdown(&mut shutdown_rx, Duration::from_millis(JOB_BUSY_MS)).await {
            break;
        }
    }
}

fn claim_next_job(db: &av_db::pool::DbPool) -> Option<ClaimedJob> {
    let conn = db.conn().ok()?;
    let row: Option<(i64, String, Option<i64>, Option<String>)> = conn
        .query_row(
            "SELECT id, kind, item_id, payload FROM jobs \
             WHERE state = 'queued' ORDER BY priority DESC, id ASC LIMIT 1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .optional()
        .ok()
        .flatten();
    let (id, kind, item_id, payload_str) = row?;
    let t = now_iso();
    let changed = conn
        .execute(
            "UPDATE jobs SET state = 'resolving', started_at = COALESCE(started_at, ?1), \
             heartbeat_at = ?1, holder = ?2, lease_token = lease_token + 1, attempts = attempts + 1 \
             WHERE id = ?3 AND state = 'queued'",
            params![t, WORKER_HOLDER, id],
        )
        .ok()?;
    if changed != 1 {
        return None;
    }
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
    })
}

fn finish_job_done(db: &av_db::pool::DbPool, job_id: i64, detail: &Value) {
    let Ok(conn) = db.conn() else { return };
    let t = now_iso();
    let detail_str = detail.to_string();
    let _ = conn.execute(
        "UPDATE jobs SET state = 'done', finished_at = ?1, heartbeat_at = ?1, \
         error = NULL, holder = NULL, lease_until = NULL WHERE id = ?2",
        params![t, job_id],
    );
    let _ = conn.execute(
        "INSERT INTO job_events(job_id, at, from_state, to_state, event, detail) \
         VALUES (?1, ?2, 'resolving', 'done', 'succeed', ?3)",
        params![job_id, t, detail_str],
    );
}

fn finish_job_failed(db: &av_db::pool::DbPool, job_id: i64, err_msg: &str) {
    let Ok(conn) = db.conn() else { return };
    let t = now_iso();
    let _ = conn.execute(
        "UPDATE jobs SET state = 'failed', finished_at = ?1, heartbeat_at = ?1, \
         error = ?2, holder = NULL, lease_until = NULL WHERE id = ?3",
        params![t, err_msg, job_id],
    );
    let _ = conn.execute(
        "INSERT INTO job_events(job_id, at, from_state, to_state, event, detail) \
         VALUES (?1, ?2, 'resolving', 'failed', 'fail', ?3)",
        params![job_id, t, err_msg],
    );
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
        other => Ok(json!({
            "skipped": true,
            "note": format!("unhandled job kind: {other}"),
        })),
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
                    "INSERT INTO search_dirty(item_id, refresh_only) \
                     SELECT i.id, 0 FROM items i WHERE i.status <> 'trashed' \
                     AND NOT EXISTS (SELECT 1 FROM search_documents d WHERE d.item_id = i.id AND d.version = ?1) \
                     ON CONFLICT(item_id) DO NOTHING",
                    [SEARCH_INDEX_VERSION],
                )
                .map_err(|e| e.to_string())?;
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

    let db = state.db.clone();
    tokio::task::spawn_blocking(move || {
        if let Ok(conn) = db.conn() {
            let _ = conn.execute(
                "UPDATE items SET cover_image_id = ( \
                    SELECT id FROM item_images WHERE item_id = ?1 ORDER BY position ASC, id ASC LIMIT 1 \
                 ) WHERE id = ?1 AND cover_image_id IS NULL",
                [item_id],
            );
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

    let (main_path, main_len) = if let Some(ref webp) = converted_webp {
        let p = item_dir.join(format!("{prefix}.webp"));
        if !p.exists() {
            std::fs::write(&p, &webp.data).map_err(|e| e.to_string())?;
        }
        width = Some(webp.width);
        height = Some(webp.height);
        (p, webp.data.len())
    } else {
        let p = item_dir.join(format!("{prefix}.{orig_ext}"));
        if !p.exists() {
            std::fs::write(&p, bytes).map_err(|e| e.to_string())?;
        }
        (p, bytes.len())
    };

    let thumb_path = match make_thumbnail(bytes, 512, "webp", Some(82), Some(MAX_IMAGE_PIXELS)) {
        Ok(th) => {
            let tp = item_dir.join(format!("{prefix}.thumb.webp"));
            if !tp.exists() {
                if std::fs::write(&tp, &th.data).is_ok() {
                    Some(tp.to_string_lossy().into_owned())
                } else {
                    None
                }
            } else {
                Some(tp.to_string_lossy().into_owned())
            }
        }
        Err(_) => None,
    };

    Ok((
        main_path.to_string_lossy().into_owned(),
        thumb_path,
        width,
        height,
        main_len,
        sha,
    ))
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

async fn handle_import_file_job(state: &AppState, job: &ClaimedJob) -> Result<Value, String> {
    let raw_path = job
        .payload
        .get("path")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "import_file missing payload.path".to_string())?;
    let job_item_id = job.item_id;
    let payload = job.payload.clone();
    let db = state.db.clone();

    tokio::task::spawn_blocking(move || -> Result<Value, String> {
        let p = Path::new(&raw_path);
        let meta = std::fs::metadata(p).map_err(|e| format!("file not accessible ({raw_path}): {e}"))?;
        if !meta.is_file() {
            return Err(format!("path is not a regular file: {raw_path}"));
        }
        let (sha256, size) = sha256_file_bounded(p, None, None)
            .map_err(|code| format!("failed to hash file ({raw_path}): {code}"))?;
        let mtime = meta.modified().ok().map(iso_from_system_time);
        let path_norm = normalize_path(&raw_path);
        let ext = ext_lowercase(&raw_path);
        let (container, kind) = classify_file_ext(&ext);
        let parent_dir = p.parent().map(|d| d.to_string_lossy().into_owned());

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
            let root_id = resolve_root_id(&conn, &path_norm, parent_dir.as_deref())
                .map_err(|e| e.0.to_string())?;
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
                    let title = stem_str(&raw_path);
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
                let title = stem_str(&raw_path);
                create_item(&conn, None, &title, "local", None, None, None, "inbox")
                    .map_err(|e| e.0.to_string())?
            };
            let (aid, _) = upsert_asset(
                &conn,
                iid,
                kind,
                container,
                &raw_path,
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

        let indexed_entries = index_asset_contents(&conn, asset_id, p, container);
        mark_search_dirty(&conn, item_id);

        Ok(json!({
            "itemId": item_id,
            "assetId": asset_id,
            "container": container,
            "sha256": sha256,
            "indexedEntries": indexed_entries,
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
    if container == "zip" || ext == "zip" {
        match list_zip_entries(path) {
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
                let _ = conn.execute(
                    "UPDATE items SET source_gone = 0, last_checked_at = ?1 WHERE id = ?2",
                    params![t, item_id],
                );
                let mut changed = false;
                if let Some((prev_hash, prev_files, prev_price)) = prev {
                    if prev_hash.as_deref() != Some(new_hash.as_str()) {
                        changed = true;
                        let update_kind = if prev_files.as_deref() != Some(new_files_json.as_str()) {
                            "files_changed"
                        } else if prev_price.as_deref() != new_price.as_deref() {
                            "price_changed"
                        } else {
                            "content_changed"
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

async fn handle_workbench_scan_job(state: &AppState, job: &ClaimedJob) -> Result<Value, String> {
    let db = state.db.clone();
    let kind = job.kind.clone();
    let item_id = job.item_id;
    let scan_all = kind == "workbench_scan_all"
        || job.payload.get("all").and_then(|v| v.as_bool()).unwrap_or(false)
        || item_id.is_none();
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
                 WHERE status <> 'trashed' AND container IN ('unitypackage', 'zip') \
                 AND NOT EXISTS (SELECT 1 FROM asset_units u WHERE u.asset_id = assets.id) \
                 ORDER BY id ASC"
            } else {
                "SELECT id, item_id, path, container, size FROM assets \
                 WHERE status <> 'trashed' AND container IN ('unitypackage', 'zip') \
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
                     WHERE item_id = ?1 AND status <> 'trashed' \
                     AND container IN ('unitypackage', 'zip') ORDER BY id ASC",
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
            if !p.is_file() {
                continue;
            }
            assets_scanned += 1;
            let now = now_iso();
            let ext = ext_lowercase(&asset_path);
            if container == "unitypackage" || ext == "unitypackage" {
                let name = basename_str(&asset_path);
                let _ = conn.execute(
                    "INSERT INTO asset_units(asset_id, item_id, rel_path, format, kind, name, size, policy, importable, parse_state, created_at, updated_at) \
                     VALUES (?1, ?2, '', 'unitypackage', 'unitypackage', ?3, ?4, 'single_unitypackage', 1, 'ok', ?5, ?5) \
                     ON CONFLICT(asset_id, rel_path) DO UPDATE SET item_id = excluded.item_id, name = excluded.name, size = excluded.size, parse_state = 'ok', updated_at = excluded.updated_at",
                    params![asset_id, iid, name, size, now],
                );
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
            } else if container == "zip" || ext == "zip" {
                if let Ok(entries) = list_zip_entries(p) {
                    let has_arch: i64 = conn
                        .query_row(
                            "SELECT COUNT(*) FROM archive_entries WHERE asset_id = ?1",
                            [asset_id],
                            |r| r.get(0),
                        )
                        .unwrap_or(0);
                    if has_arch == 0 {
                        let _ = index_asset_contents(&conn, asset_id, p, "zip");
                    }
                    for e in entries {
                        if e.is_dir || !e.entry_path.to_ascii_lowercase().ends_with(".unitypackage") {
                            continue;
                        }
                        let name = basename_str(&e.entry_path);
                        let _ = conn.execute(
                            "INSERT INTO asset_units(asset_id, item_id, rel_path, format, kind, name, size, policy, importable, parse_state, created_at, updated_at) \
                             VALUES (?1, ?2, ?3, 'unitypackage', 'unitypackage', ?4, ?5, 'nested_unitypackage', 1, 'ok', ?6, ?6) \
                             ON CONFLICT(asset_id, rel_path) DO UPDATE SET item_id = excluded.item_id, name = excluded.name, size = excluded.size, parse_state = 'ok', updated_at = excluded.updated_at",
                            params![asset_id, iid, e.entry_path, name, e.bytes as i64, now],
                        );
                        units_upserted += 1;
                    }
                    dirty_items.insert(iid);
                }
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
    } else if scopes.iter().any(|&s| s == "sampled") {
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

    if asset_container == "zip" {
        if parts.len() == 1 {
            extract_zip_entry_to_file(Path::new(asset_path), parts[0], &dest, MAX_PACKAGE_BYTES)
                .map_err(|e| e.to_string())?;
        } else {
            let tmp = tempfile::tempdir().map_err(|e| format!("创建临时目录失败：{e}"))?;
            let mut cur_archive = PathBuf::from(asset_path);
            for (idx, part) in parts.iter().enumerate() {
                if idx + 1 == parts.len() {
                    extract_zip_entry_to_file(&cur_archive, part, &dest, MAX_PACKAGE_BYTES)
                        .map_err(|e| e.to_string())?;
                } else {
                    let next_path = tmp.path().join(format!("layer-{idx}.zip"));
                    extract_zip_entry_to_file(&cur_archive, part, &next_path, MAX_PACKAGE_BYTES)
                        .map_err(|e| e.to_string())?;
                    cur_archive = next_path;
                }
            }
        }
        register_staging_file(db, &dest, plan_id, run_id, job_id);
        return Ok(dest);
    }

    if asset_container == "7z" || asset_container == "rar" {
        let Some(seven_z) = find_7z_binary() else {
            return Err(format!(
                "暂不支持自动解压 {asset_container} 格式（未找到 7z/7za）：{asset_path}"
            ));
        };
        let tmp = tempfile::tempdir().map_err(|e| format!("创建临时目录失败：{e}"))?;
        let first_extracted = extract_7z_entry(&seven_z, Path::new(asset_path), parts[0], tmp.path())?;
        if parts.len() == 1 {
            std::fs::copy(&first_extracted, &dest)
                .map_err(|e| format!("复制解压文件到 staging 失败：{e}"))?;
        } else {
            let mut cur_archive = first_extracted;
            for (idx, part) in parts[1..].iter().enumerate() {
                if idx + 2 == parts.len() {
                    extract_zip_entry_to_file(&cur_archive, part, &dest, MAX_PACKAGE_BYTES)
                        .map_err(|e| e.to_string())?;
                } else {
                    let next_path = tmp.path().join(format!("layer-{idx}.zip"));
                    extract_zip_entry_to_file(&cur_archive, part, &next_path, MAX_PACKAGE_BYTES)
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

fn find_7z_binary() -> Option<PathBuf> {
    for cand in ["7z", "7za"] {
        if Command::new(cand)
            .arg("-h")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .is_ok()
        {
            return Some(PathBuf::from(cand));
        }
    }
    let rels = [
        "node_modules/7zip-bin/win/x64/7za.exe",
        "node_modules/7zip-bin/linux/x64/7za",
        "node_modules/7zip-bin/mac/x64/7za",
    ];
    for rel in rels {
        let p = PathBuf::from(rel);
        if p.is_file() {
            return Some(p);
        }
    }
    None
}

fn extract_7z_entry(
    seven_z: &Path,
    archive_path: &Path,
    entry_path: &str,
    out_dir: &Path,
) -> Result<PathBuf, String> {
    let status = Command::new(seven_z)
        .arg("x")
        .arg("-y")
        .arg(format!("-o{}", out_dir.display()))
        .arg(archive_path)
        .arg(entry_path)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .map_err(|e| format!("执行 7z 失败：{e}"))?;
    if !status.success() {
        return Err(format!("7z 解压失败（退出码 {:?}）：{entry_path}", status.code()));
    }
    let direct = out_dir.join(entry_path.replace('/', std::path::MAIN_SEPARATOR_STR));
    if direct.is_file() {
        return Ok(direct);
    }
    for e in walkdir::WalkDir::new(out_dir).into_iter().flatten() {
        if e.file_type().is_file() {
            return Ok(e.into_path());
        }
    }
    Err(format!("7z 解压后未找到目标文件：{entry_path}"))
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
        for (iid, title) in items {
            processed += 1;
            let mut parts = vec![title];
            if let Ok(mut stmt) = conn.prepare(
                "SELECT t.name FROM item_tags it JOIN tags t ON t.id = it.tag_id WHERE it.item_id = ?1",
            ) {
                if let Ok(rows) = stmt.query_map([iid], |r| r.get::<_, String>(0)) {
                    parts.extend(rows.flatten());
                }
            }
            if let Ok(mut stmt) = conn.prepare(
                "SELECT path FROM assets WHERE item_id = ?1 AND status <> 'trashed'",
            ) {
                if let Ok(rows) = stmt.query_map([iid], |r| r.get::<_, String>(0)) {
                    parts.extend(rows.flatten());
                }
            }
            let hay = parts.join(" ");
            if let Some(hit) = match_avatar_by_text(&conn, &hay) {
                let avatar_id = hit.get("id").and_then(|v| v.as_i64()).unwrap_or(0);
                let via = hit.get("via").and_then(|v| v.as_str()).unwrap_or("");
                if avatar_id > 0 {
                    let _ = conn.execute(
                        "INSERT INTO item_avatars(item_id, avatar_id, match, confidence, evidence, source) \
                         VALUES (?1, ?2, 'auto', 0.8, ?3, 'auto') \
                         ON CONFLICT(item_id, avatar_id) DO UPDATE SET \
                           evidence = COALESCE(excluded.evidence, item_avatars.evidence)",
                        params![iid, avatar_id, via],
                    );
                    mark_search_dirty(&conn, iid);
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
        let max_depth = if deep { 16 } else { 6 };

        if let Some(pid) = preview_id {
            if mode == "apply" {
                let apply_run_id = payload.get("applyRunId").and_then(|v| v.as_i64());
                let root_id_hint = payload.get("rootId").and_then(|v| v.as_i64());
                let mut applied = 0usize;
                let mut missing = 0usize;
                if let Some(files) = payload.get("files").and_then(|v| v.as_array()) {
                    for f in files {
                        let Some(fpath) = f.get("path").and_then(|v| v.as_str()) else { continue };
                        let p = Path::new(fpath);
                        if !p.is_file() {
                            continue;
                        }
                        let p_norm = normalize_path(fpath);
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
                        let (aid, iid) = if let Some((aid, iid)) = existing {
                            let _ = conn.execute(
                                "UPDATE assets SET size = ?1, mtime = ?2, status = 'present', last_verified_at = ?3 WHERE id = ?4",
                                params![size, mtime, now_iso(), aid],
                            );
                            (aid, iid)
                        } else {
                            let root_id = root_id_hint.or_else(|| {
                                let parent = p.parent().map(|d| d.to_string_lossy().into_owned());
                                resolve_root_id(&conn, &p_norm, parent.as_deref()).ok()
                            });
                            let root_id = match root_id {
                                Some(r) => r,
                                None => continue,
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
                                root_id,
                                size,
                                mtime.as_deref(),
                                "scan",
                            )
                            .map_err(|e| e.0.to_string())?;
                            (aid, iid)
                        };
                        let _ = index_asset_contents(&conn, aid, p, container);
                        mark_search_dirty(&conn, iid);
                        let _ = conn.execute(
                            "UPDATE scan_preview_items SET applied = 1, asset_id = ?1, item_id = ?2 \
                             WHERE preview_id = ?3 AND path_norm = ?4",
                            params![aid, iid, pid, p_norm],
                        );
                        applied += 1;
                    }
                }
                if let Some(miss_arr) = payload.get("markMissing").and_then(|v| v.as_array()) {
                    for mv in miss_arr {
                        if let Some(aid) = mv.as_i64() {
                            let _ = conn.execute(
                                "UPDATE assets SET status = 'missing' WHERE id = ?1",
                                [aid],
                            );
                            missing += 1;
                        }
                    }
                }
                let t = now_iso();
                let _ = conn.execute(
                    "UPDATE scan_previews SET state = 'applied', finished_at = ?1 WHERE id = ?2",
                    params![t, pid],
                );
                if let Some(arid) = apply_run_id {
                    let _ = conn.execute(
                        "UPDATE scan_apply_runs SET state = 'done', finished_at = ?1 WHERE id = ?2",
                        params![t, arid],
                    );
                }
                return Ok(json!({ "previewId": pid, "mode": "apply", "applied": applied, "missing": missing }));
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
            for (fpath, size, mtime, container, kind) in &files {
                let p_norm = normalize_path(fpath);
                let item_key = sha256_text(&p_norm)[..16].to_string();
                let existing: Option<(i64, i64, Option<i64>, Option<String>)> = conn
                    .query_row(
                        "SELECT id, item_id, size, mtime FROM assets WHERE path_norm = ?1",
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
            let counts = json!({
                "new": new_cnt,
                "changed": changed_cnt,
                "unchanged": unchanged_cnt,
                "total": files.len(),
            });
            let _ = conn.execute(
                "UPDATE scan_previews SET state = 'ready', complete = 1, files = ?1, dirs = ?2, \
                 bytes = ?3, counts_json = ?4, finished_at = ?5 WHERE id = ?6",
                params![
                    files.len() as i64,
                    dirs as i64,
                    total_bytes as i64,
                    counts.to_string(),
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
