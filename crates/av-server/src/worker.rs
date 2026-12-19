use crate::routes::domain_a::common::{
    attach_tags, get_setting, reindex_item_search, SEARCH_INDEX_VERSION, SEARCH_PAUSE_KEY,
};
use crate::routes::domain_c::common::{
    basename_str, create_item, ext_lowercase, get_item_by_source, iso_from_system_time,
    parse_price_yen, resolve_root_id, sha256_file_bounded, sha256_text, stem_str, upsert_asset,
};
use crate::state::AppState;
use av_core::archive::{list_unitypackage_assets, list_zip_entries};
use av_core::booth::{extract_booth_id, is_allowed_booth_url, BoothItemMeta};
use av_core::images::{make_thumbnail, probe_image};
use av_core::pathnorm::normalize_path;
use av_db::repo::now_iso;
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::path::Path;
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
