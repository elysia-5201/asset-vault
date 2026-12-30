use super::is_loopback_request;
use crate::error::{ApiError, ApiResult};
use crate::state::{AppState, ConfirmationToken};
use av_core::error::AppError;
use av_core::images::make_thumbnail;
use av_core::pathnorm::{normalize_path, path_key};
use axum::extract::{Query, State};
use axum::http::HeaderMap;
use axum::routing::{get, post};
use axum::{Json, Router};
use image::GenericImageView;
use regex::Regex;
use rusqlite::{params, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use uuid::Uuid;

const MEDIA_CACHE_MIN_AGE_MS: i64 = 24 * 3600 * 1000;
const TOKEN_TTL_SECS: u64 = 5 * 60;
const IMAGE_EXTS: &[&str] = &["avif", "bmp", "gif", "jpeg", "jpg", "png", "tif", "tiff", "webp"];
const CACHE_EXT_OK: &[&str] = &[".jpg", ".jpeg", ".png", ".webp", ".gif", ".thumb.webp"];

static NAME_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[0-9a-f]{16}(?:\.thumb\.webp|_480\.webp|\.[a-z0-9]+)$").unwrap());
static DECIMAL_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\d+$").unwrap());
static MIN_SIM_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(?:0(?:\.\d+)?|1(?:\.0+)?)$").unwrap());
static MEDIA_LOCK: LazyLock<Mutex<()>> = LazyLock::new(|| Mutex::new(()));

pub(crate) fn media_lock() -> &'static Mutex<()> {
    &MEDIA_LOCK
}

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/api/media-cache", get(get_media_cache))
        .route("/api/media-cache/preview", post(preview_media_cache))
        .route("/api/media-cache/cleanup", post(cleanup_media_cache))
        .route("/api/media/compact", post(compact_media))
        .route("/api/duplicates/images", get(duplicate_images))
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn mtime_ms(meta: &std::fs::Metadata) -> i64 {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn is_symlink(path: &Path) -> bool {
    std::fs::symlink_metadata(path)
        .map(|m| m.file_type().is_symlink())
        .unwrap_or(false)
}

fn link_blocked_reason(root: &Path) -> Option<&'static str> {
    let mut cur = std::env::current_dir()
        .map(|cwd| if root.is_absolute() { root.to_path_buf() } else { cwd.join(root) })
        .unwrap_or_else(|_| root.to_path_buf());
    loop {
        if let Ok(meta) = std::fs::symlink_metadata(&cur) {
            if meta.file_type().is_symlink() {
                return Some("ROOT_LINK_UNSUPPORTED");
            }
        } else {
            return None;
        }
        match cur.parent() {
            Some(p) if p != cur => cur = p.to_path_buf(),
            _ => break,
        }
    }
    None
}

fn ref_key(p: &str) -> String {
    path_key(p)
}

fn ext_after_first_dot(name: &str) -> &str {
    match name.find('.') {
        Some(i) => &name[i..],
        None => "",
    }
}

fn resolve_stored_media(media_root: &Path, raw: &str) -> PathBuf {
    let p = Path::new(raw);
    if p.is_absolute() {
        p.to_path_buf()
    } else {
        media_root.join(p)
    }
}

fn load_ref_keys(conn: &rusqlite::Connection, media_root: &Path) -> HashSet<String> {
    let mut set = HashSet::new();
    if let Ok(mut stmt) = conn.prepare("SELECT file_path, thumb_path FROM item_images") {
        if let Ok(rows) = stmt.query_map([], |r| {
            Ok((r.get::<_, Option<String>>(0)?, r.get::<_, Option<String>>(1)?))
        }) {
            for r in rows.flatten() {
                if let Some(fp) = r.0.filter(|s| !s.is_empty()) {
                    set.insert(ref_key(&fp));
                    let resolved = resolve_stored_media(media_root, &fp);
                    set.insert(ref_key(&resolved.to_string_lossy()));
                }
                if let Some(tp) = r.1.filter(|s| !s.is_empty()) {
                    set.insert(ref_key(&tp));
                    let resolved = resolve_stored_media(media_root, &tp);
                    set.insert(ref_key(&resolved.to_string_lossy()));
                }
            }
        }
    }
    set
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct MediaCacheCandidate {
    path: String,
    size: u64,
    mtime_ms: i64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct MediaCacheProtected {
    referenced: usize,
    recent: usize,
    unknown: usize,
    symlink: usize,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct MediaCacheScan {
    media_root: String,
    total_files: usize,
    total_bytes: u64,
    candidates: Vec<MediaCacheCandidate>,
    protected: MediaCacheProtected,
    scanned_at: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    blocked_reason: Option<String>,
}

fn scan_media_cache(media_root: &Path, conn: &rusqlite::Connection) -> MediaCacheScan {
    let now = now_ms();
    let root_str = media_root.to_string_lossy().into_owned();
    let mut out = MediaCacheScan {
        media_root: root_str,
        total_files: 0,
        total_bytes: 0,
        candidates: Vec::new(),
        protected: MediaCacheProtected {
            referenced: 0,
            recent: 0,
            unknown: 0,
            symlink: 0,
        },
        scanned_at: now,
        blocked_reason: None,
    };
    if let Some(reason) = link_blocked_reason(media_root) {
        out.blocked_reason = Some(reason.to_string());
        return out;
    }
    if !media_root.is_dir() {
        return out;
    }
    let refs = load_ref_keys(conn, media_root);
    let mut scan_containers: Vec<PathBuf> = vec![media_root.to_path_buf()];
    let legacy_items_dir = media_root.join("items");
    if legacy_items_dir.is_dir() && !is_symlink(&legacy_items_dir) {
        scan_containers.push(legacy_items_dir);
    }
    for container in scan_containers {
        let Ok(dirs) = std::fs::read_dir(&container) else { continue };
        let is_root = container == media_root;
        for entry in dirs.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if is_root && name == "items" {
                continue;
            }
            if !DECIMAL_RE.is_match(&name) {
                out.protected.unknown += 1;
                continue;
            }
            let dp = entry.path();
            let Ok(st) = std::fs::symlink_metadata(&dp) else { continue };
            if st.file_type().is_symlink() {
                out.protected.symlink += 1;
                continue;
            }
            if !st.is_dir() {
                out.protected.unknown += 1;
                continue;
            }
            let Ok(files) = std::fs::read_dir(&dp) else { continue };
            for fentry in files.flatten() {
                let fname = fentry.file_name().to_string_lossy().into_owned();
                let fp = fentry.path();
                let Ok(fst) = std::fs::symlink_metadata(&fp) else { continue };
                if fst.file_type().is_symlink() {
                    out.protected.symlink += 1;
                    continue;
                }
                if !fst.is_file() {
                    out.protected.unknown += 1;
                    continue;
                }
                let size = fst.len();
                out.total_files += 1;
                out.total_bytes += size;
                let ext = ext_after_first_dot(&fname);
                if !NAME_RE.is_match(&fname) || !CACHE_EXT_OK.contains(&ext) {
                    out.protected.unknown += 1;
                    continue;
                }
                let mt = mtime_ms(&fst);
                if now - mt < MEDIA_CACHE_MIN_AGE_MS {
                    out.protected.recent += 1;
                    continue;
                }
                let fp_str = fp.to_string_lossy().into_owned();
                if refs.contains(&ref_key(&fp_str)) {
                    out.protected.referenced += 1;
                    continue;
                }
                out.candidates.push(MediaCacheCandidate {
                    path: fp_str,
                    size,
                    mtime_ms: mt,
                });
            }
        }
    }
    out
}

fn remove_empty_numeric_dirs(root: &Path) -> usize {
    let mut removed = 0usize;
    let Ok(dirs) = std::fs::read_dir(root) else { return 0 };
    for entry in dirs.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if !DECIMAL_RE.is_match(&name) {
            continue;
        }
        let dp = entry.path();
        if let Ok(st) = std::fs::symlink_metadata(&dp) {
            if st.file_type().is_symlink() || !st.is_dir() {
                continue;
            }
            if let Ok(mut rd) = std::fs::read_dir(&dp) {
                if rd.next().is_none() && std::fs::remove_dir(&dp).is_ok() {
                    removed += 1;
                }
            }
        }
    }
    removed
}

async fn get_media_cache(State(state): State<AppState>) -> ApiResult<Json<Value>> {
    let conn = state.db.conn()?;
    let scan = scan_media_cache(&state.media_dir(), &conn);
    Ok(Json(serde_json::to_value(scan).unwrap_or_else(|_| json!({}))))
}

async fn preview_media_cache(State(state): State<AppState>) -> ApiResult<Json<Value>> {
    let conn = state.db.conn()?;
    let scan = scan_media_cache(&state.media_dir(), &conn);
    let token = hex::encode(Uuid::new_v4().as_bytes());
    let expires_at_ms = scan.scanned_at + (TOKEN_TTL_SECS as i64) * 1000;
    let expires_instant = Instant::now() + Duration::from_secs(TOKEN_TTL_SECS);
    {
        let mut tokens = state.confirm_tokens.lock().unwrap_or_else(|e| e.into_inner());
        let now_inst = Instant::now();
        tokens.retain(|_, v| v.expires_at > now_inst);
        if tokens.len() >= 100 {
            if let Some(k) = tokens.keys().next().cloned() {
                tokens.remove(&k);
            }
        }
        tokens.insert(
            token.clone(),
            ConfirmationToken {
                payload: json!({
                    "kind": "media_cache",
                    "root": scan.media_root,
                    "blockedReason": scan.blocked_reason,
                    "candidates": scan.candidates,
                }),
                expires_at: expires_instant,
            },
        );
    }
    let mut val = serde_json::to_value(&scan).unwrap_or_else(|_| json!({}));
    if let Some(obj) = val.as_object_mut() {
        obj.insert("token".to_string(), Value::String(token));
        obj.insert("expiresAt".to_string(), Value::from(expires_at_ms));
    }
    Ok(Json(val))
}

async fn cleanup_media_cache(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    if body.get("path").is_some() || body.get("paths").is_some() {
        return Err(ApiError(AppError::invalid("不接受客户端路径")));
    }
    if body.get("confirm").and_then(|v| v.as_bool()) != Some(true) {
        return Err(ApiError(AppError::invalid("confirm=true 必填")));
    }
    let token = body.get("token").and_then(|v| v.as_str()).unwrap_or("");
    let rec = {
        let mut tokens = state.confirm_tokens.lock().unwrap_or_else(|e| e.into_inner());
        tokens.remove(token)
    }
    .ok_or_else(|| AppError::invalid("invalid token"))?;

    if Instant::now() > rec.expires_at {
        return Err(ApiError(AppError::invalid("token expired")));
    }
    if rec.payload.get("kind").and_then(|v| v.as_str()) != Some("media_cache") {
        return Err(ApiError(AppError::invalid("invalid token")));
    }
    let candidates: Vec<MediaCacheCandidate> = rec
        .payload
        .get("candidates")
        .cloned()
        .and_then(|v| serde_json::from_value(v).ok())
        .unwrap_or_default();
    if rec.payload.get("blockedReason").and_then(|v| v.as_str()).is_some() {
        return Ok(Json(json!({
            "deleted": 0,
            "failed": 0,
            "skipped": candidates.len(),
            "bytesFreed": 0
        })));
    }
    let root_str = rec
        .payload
        .get("root")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let db = state.db.clone();
    let result = tokio::task::spawn_blocking(move || -> Value {
        let _guard = MEDIA_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let Ok(conn) = db.conn() else {
            return json!({ "deleted": 0, "failed": candidates.len(), "skipped": 0, "bytesFreed": 0 });
        };
        let refs = load_ref_keys(&conn, Path::new(&root_str));
        let mut deleted = 0usize;
        let mut failed = 0usize;
        let mut skipped = 0usize;
        let mut bytes_freed = 0u64;
        for c in candidates {
            let p = Path::new(&c.path);
            let st = match std::fs::symlink_metadata(p) {
                Ok(s) => s,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    skipped += 1;
                    continue;
                }
                Err(_) => {
                    failed += 1;
                    continue;
                }
            };
            if st.file_type().is_symlink() || !st.is_file() {
                skipped += 1;
                continue;
            }
            if st.len() != c.size || mtime_ms(&st) != c.mtime_ms {
                skipped += 1;
                continue;
            }
            if refs.contains(&ref_key(&c.path)) {
                skipped += 1;
                continue;
            }
            match std::fs::remove_file(p) {
                Ok(()) => {
                    deleted += 1;
                    bytes_freed += c.size;
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => skipped += 1,
                Err(_) => failed += 1,
            }
        }
        remove_empty_numeric_dirs(Path::new(&root_str));
        json!({
            "deleted": deleted,
            "failed": failed,
            "skipped": skipped,
            "bytesFreed": bytes_freed,
        })
    })
    .await
    .map_err(|e| AppError::internal(e.to_string()))?;

    Ok(Json(result))
}

fn has_link_between(root_key: &str, file_path: &Path) -> bool {
    let mut cur = match file_path.parent() {
        Some(p) => p.to_path_buf(),
        None => return true,
    };
    loop {
        let Ok(st) = std::fs::symlink_metadata(&cur) else {
            return true;
        };
        if st.file_type().is_symlink() || !st.is_dir() {
            return true;
        }
        if ref_key(&cur.to_string_lossy()) == root_key {
            return false;
        }
        match cur.parent() {
            Some(p) if p != cur => cur = p.to_path_buf(),
            _ => return true,
        }
    }
}

fn atomic_write(file: &Path, data: &[u8]) -> std::io::Result<()> {
    let tmp = PathBuf::from(format!(
        "{}.tmp-{}-{}",
        file.to_string_lossy(),
        std::process::id(),
        &Uuid::new_v4().simple().to_string()[..8]
    ));
    let res = (|| {
        std::fs::write(&tmp, data)?;
        std::fs::rename(&tmp, file)
    })();
    if res.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    res
}

async fn compact_media(State(state): State<AppState>, headers: HeaderMap) -> ApiResult<Json<Value>> {
    if !is_loopback_request(&headers) {
        return Err(ApiError(AppError::forbidden("仅允许本机回环访问")));
    }
    let media_root = state.media_dir();
    let db = state.db.clone();
    let result = tokio::task::spawn_blocking(move || -> Result<Value, AppError> {
        let _guard = MEDIA_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(reason) = link_blocked_reason(&media_root) {
            return Err(AppError::invalid(reason));
        }
        let conn = db.conn()?;
        let root_key = ref_key(&media_root.to_string_lossy());
        let root_prefix = if root_key.ends_with('/') {
            root_key.clone()
        } else {
            format!("{root_key}/")
        };

        let mut ref_counts: HashMap<String, i64> = HashMap::new();
        let bump = |map: &mut HashMap<String, i64>, p: &str, delta: i64| {
            let k = ref_key(p);
            let next = map.get(&k).copied().unwrap_or(0) + delta;
            if next <= 0 {
                map.remove(&k);
            } else {
                map.insert(k, next);
            }
        };
        {
            let mut stmt = conn.prepare("SELECT file_path, thumb_path FROM item_images")
                .map_err(|e| AppError::internal(e.to_string()))?;
            let rows = stmt
                .query_map([], |r| {
                    Ok((r.get::<_, Option<String>>(0)?, r.get::<_, Option<String>>(1)?))
                })
                .map_err(|e| AppError::internal(e.to_string()))?;
            for r in rows.flatten() {
                if let Some(fp) = r.0.filter(|s| !s.is_empty()) {
                    let abs = resolve_stored_media(&media_root, &fp);
                    bump(&mut ref_counts, &abs.to_string_lossy(), 1);
                }
                if let Some(tp) = r.1.filter(|s| !s.is_empty()) {
                    let abs = resolve_stored_media(&media_root, &tp);
                    bump(&mut ref_counts, &abs.to_string_lossy(), 1);
                }
            }
        }

        let rows: Vec<(i64, String)> = {
            let mut stmt = conn
                .prepare("SELECT id, file_path FROM item_images WHERE file_path IS NOT NULL")
                .map_err(|e| AppError::internal(e.to_string()))?;
            let out: Vec<(i64, String)> = stmt
                .query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))
                .map_err(|e| AppError::internal(e.to_string()))?
                .filter_map(|r| r.ok())
                .collect();
            out
        };

        let mut scanned = 0usize;
        let mut compressed = 0usize;
        let mut bytes_before = 0u64;
        let mut bytes_after = 0u64;

        for (img_id, file_path) in rows {
            let was_relative = !Path::new(&file_path).is_absolute();
            let abs_fp = resolve_stored_media(&media_root, &file_path);
            let abs_fp_str = abs_fp.to_string_lossy().into_owned();
            let file_key = ref_key(&abs_fp_str);
            if !file_key.starts_with(&root_prefix) {
                continue;
            }
            let fp = abs_fp.as_path();
            let ext = fp
                .extension()
                .and_then(|s| s.to_str())
                .map(|s| format!(".{}", s.to_ascii_lowercase()))
                .unwrap_or_default();
            if ext == ".gif" {
                continue;
            }
            if has_link_between(&root_key, fp) {
                continue;
            }
            let Ok(st) = std::fs::symlink_metadata(fp) else { continue };
            if st.file_type().is_symlink() || !st.is_file() {
                continue;
            }
            let orig_size = st.len();
            scanned += 1;
            bytes_before += orig_size;

            let should_compress = ((ext == ".png" || ext == ".jpg" || ext == ".jpeg") && orig_size > 128 * 1024)
                || (ext == ".webp" && orig_size > 512 * 1024);
            if !should_compress {
                bytes_after += orig_size;
                continue;
            }

            let Ok(buf) = std::fs::read(fp) else {
                bytes_after += orig_size;
                continue;
            };
            let converted = match make_thumbnail(&buf, 1920, "webp", Some(85), None) {
                Ok(c) => c,
                Err(_) => {
                    bytes_after += orig_size;
                    continue;
                }
            };
            if (converted.data.len() as f64) >= (orig_size as f64) * 0.85 {
                bytes_after += orig_size;
                continue;
            }
            let new_db_path_str = if ext == ".webp" {
                file_path.clone()
            } else {
                let stem = &file_path[..file_path.len() - ext.len()];
                format!("{stem}.webp")
            };
            let new_abs_path = if was_relative {
                media_root.join(&new_db_path_str)
            } else {
                PathBuf::from(&new_db_path_str)
            };
            let new_abs_str = new_abs_path.to_string_lossy().into_owned();
            if new_db_path_str != file_path {
                if let Ok(nst) = std::fs::symlink_metadata(&new_abs_path) {
                    if nst.file_type().is_symlink() || !nst.is_file() {
                        bytes_after += orig_size;
                        continue;
                    }
                }
            }
            if atomic_write(&new_abs_path, &converted.data).is_err() {
                bytes_after += orig_size;
                continue;
            }
            let _ = conn.execute(
                "UPDATE item_images SET file_path = ?1, bytes = ?2, width = COALESCE(?3, width), height = COALESCE(?4, height) WHERE id = ?5",
                params![new_db_path_str, converted.data.len() as i64, converted.width as i64, converted.height as i64, img_id],
            );
            if new_db_path_str != file_path {
                bump(&mut ref_counts, &abs_fp_str, -1);
                bump(&mut ref_counts, &new_abs_str, 1);
                if !ref_counts.contains_key(&file_key) {
                    let _ = std::fs::remove_file(fp);
                }
            }
            compressed += 1;
            bytes_after += converted.data.len() as u64;
        }

        // Remove unreferenced orphan files in numeric dirs (both `<media>/<id>` and `<media>/items/<id>`)
        let active_refs = load_ref_keys(&conn, &media_root);
        let mut orphan_containers: Vec<PathBuf> = vec![media_root.clone()];
        let legacy_items_dir = media_root.join("items");
        if legacy_items_dir.is_dir() && !is_symlink(&legacy_items_dir) {
            orphan_containers.push(legacy_items_dir);
        }
        for container in orphan_containers {
            if let Ok(dirs) = std::fs::read_dir(&container) {
                for entry in dirs.flatten() {
                    let dname = entry.file_name().to_string_lossy().into_owned();
                    if !DECIMAL_RE.is_match(&dname) {
                        continue;
                    }
                    let dp = entry.path();
                    if is_symlink(&dp) || !dp.is_dir() {
                        continue;
                    }
                    if let Ok(files) = std::fs::read_dir(&dp) {
                        for fentry in files.flatten() {
                            let fname = fentry.file_name().to_string_lossy().into_owned();
                            let fp = fentry.path();
                            if is_symlink(&fp) || !fp.is_file() {
                                continue;
                            }
                            if NAME_RE.is_match(&fname) && !active_refs.contains(&ref_key(&fp.to_string_lossy())) {
                                // Keep recent files (<24h) safe
                                if let Ok(meta) = std::fs::symlink_metadata(&fp) {
                                    if now_ms() - mtime_ms(&meta) >= MEDIA_CACHE_MIN_AGE_MS {
                                        let _ = std::fs::remove_file(&fp);
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }

        let empty_dirs_removed = remove_empty_numeric_dirs(&media_root);
        let bytes_saved = bytes_before.saturating_sub(bytes_after);
        Ok(json!({
            "scanned": scanned,
            "compressed": compressed,
            "emptyDirsRemoved": empty_dirs_removed,
            "bytesBefore": bytes_before,
            "bytesAfter": bytes_after,
            "bytesSaved": bytes_saved,
        }))
    })
    .await
    .map_err(|e| AppError::internal(e.to_string()))??;

    Ok(Json(result))
}

// ---------- duplicate images ----------

#[derive(Clone)]
struct ImgCandidate {
    item_id: i64,
    title: String,
    asset_id: i64,
    path: String,
    size: i64,
    sha256: Option<String>,
    managed: bool,
}

struct ImgHash {
    candidate: ImgCandidate,
    bits: u64,
    ratio: f64,
}

fn is_image_ext(path: &str) -> bool {
    Path::new(path)
        .extension()
        .and_then(|s| s.to_str())
        .map(|s| IMAGE_EXTS.contains(&s.to_ascii_lowercase().as_str()))
        .unwrap_or(false)
}

fn is_managed_path(path: &Path, media_root: &Path) -> bool {
    if is_symlink(media_root) || is_symlink(path) {
        return false;
    }
    let (Ok(root), Ok(file)) = (std::fs::canonicalize(media_root), std::fs::canonicalize(path)) else {
        return false;
    };
    file.starts_with(&root) && file != root
}

fn dhash_image(path: &Path) -> Option<(u64, f64)> {
    let bytes = std::fs::read(path).ok()?;
    let img = image::load_from_memory(&bytes).ok()?;
    let (w, h) = img.dimensions();
    if w == 0 || h == 0 {
        return None;
    }
    let ratio = w as f64 / h as f64;
    if !ratio.is_finite() || !(0.12..=8.0).contains(&ratio) {
        return None;
    }
    let small = img
        .resize_exact(9, 8, image::imageops::FilterType::Triangle)
        .to_luma8();
    let raw = small.as_raw();
    if raw.len() < 72 {
        return None;
    }
    let mut min_v = 255u8;
    let mut max_v = 0u8;
    let mut sum = 0f64;
    for &v in &raw[..72] {
        min_v = min_v.min(v);
        max_v = max_v.max(v);
        sum += v as f64;
    }
    let mean = sum / 72.0;
    let var: f64 = raw[..72].iter().map(|&v| (v as f64 - mean).powi(2)).sum::<f64>() / 72.0;
    if max_v.saturating_sub(min_v) < 12 || var < 18.0 {
        return None;
    }
    let mut bits = 0u64;
    for y in 0..8 {
        for x in 0..8 {
            bits <<= 1;
            if raw[y * 9 + x] > raw[y * 9 + x + 1] {
                bits |= 1;
            }
        }
    }
    Some((bits, ratio))
}

async fn duplicate_images(
    State(state): State<AppState>,
    Query(q): Query<HashMap<String, String>>,
) -> ApiResult<Json<Value>> {
    let min_str = q.get("min").map(|s| s.as_str()).unwrap_or("0.9");
    let limit_str = q.get("limit").map(|s| s.as_str()).unwrap_or("100");
    let offset_str = q.get("offset").map(|s| s.as_str()).unwrap_or("0");
    if !MIN_SIM_RE.is_match(min_str) || !DECIMAL_RE.is_match(limit_str) || !DECIMAL_RE.is_match(offset_str) {
        return Err(ApiError(AppError::invalid("Invalid image duplicate scan parameters")));
    }
    let min = min_str.parse::<f64>().unwrap_or(0.9).clamp(0.75, 0.99);
    let limit = limit_str.parse::<i64>().unwrap_or(100).clamp(1, 400);
    let offset = offset_str.parse::<i64>().unwrap_or(0).max(0);

    let db = state.db.clone();
    let media_root = state.media_dir();
    let res = tokio::task::spawn_blocking(move || -> Result<Value, AppError> {
        let conn = db.conn()?;
        let image_ext = "(lower(thumb_path) GLOB '*.jpg' OR lower(thumb_path) GLOB '*.jpeg' OR lower(thumb_path) GLOB '*.png' OR lower(thumb_path) GLOB '*.webp' OR lower(thumb_path) GLOB '*.gif' OR lower(thumb_path) GLOB '*.avif' OR lower(thumb_path) GLOB '*.tif' OR lower(thumb_path) GLOB '*.tiff' OR lower(thumb_path) GLOB '*.bmp' OR lower(file_path) GLOB '*.jpg' OR lower(file_path) GLOB '*.jpeg' OR lower(file_path) GLOB '*.png' OR lower(file_path) GLOB '*.webp' OR lower(file_path) GLOB '*.gif' OR lower(file_path) GLOB '*.avif' OR lower(file_path) GLOB '*.tif' OR lower(file_path) GLOB '*.tiff' OR lower(file_path) GLOB '*.bmp')";
        let asset_ext = "(lower(a.path) GLOB '*.jpg' OR lower(a.path) GLOB '*.jpeg' OR lower(a.path) GLOB '*.png' OR lower(a.path) GLOB '*.webp' OR lower(a.path) GLOB '*.gif' OR lower(a.path) GLOB '*.avif' OR lower(a.path) GLOB '*.tif' OR lower(a.path) GLOB '*.tiff' OR lower(a.path) GLOB '*.bmp')";
        let cand_sql = format!(
            "SELECT x.item_id, i.title, -x.id AS asset_id, x.thumb_path, x.file_path, COALESCE(x.bytes, 0) AS size, x.sha256, 1 AS managed \
             FROM item_images x JOIN items i ON i.id = x.item_id WHERE i.status <> 'trashed' AND {image_ext} \
             UNION ALL \
             SELECT a.item_id, i.title, a.id AS asset_id, NULL AS thumb_path, a.path AS file_path, COALESCE(a.size, 0) AS size, a.sha256, 0 AS managed \
             FROM assets a JOIN items i ON i.id = a.item_id WHERE a.status = 'present' AND i.status <> 'trashed' AND {asset_ext}"
        );
        let candidates: i64 = conn
            .query_row(&format!("SELECT COUNT(*) FROM ({cand_sql})"), [], |r| r.get(0))
            .optional()
            .map_err(|e| AppError::internal(e.to_string()))?
            .unwrap_or(0);

        let mut stmt = conn
            .prepare(&format!("SELECT * FROM ({cand_sql}) ORDER BY item_id, asset_id LIMIT ?1 OFFSET ?2"))
            .map_err(|e| AppError::internal(e.to_string()))?;
        let rows = stmt
            .query_map(params![limit, offset], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, Option<String>>(1)?.unwrap_or_default(),
                    r.get::<_, i64>(2)?,
                    r.get::<_, Option<String>>(3)?,
                    r.get::<_, Option<String>>(4)?,
                    r.get::<_, i64>(5)?,
                    r.get::<_, Option<String>>(6)?,
                    r.get::<_, i64>(7)? != 0,
                ))
            })
            .map_err(|e| AppError::internal(e.to_string()))?;

        let mut by_key: HashMap<String, ImgCandidate> = HashMap::new();
        for row in rows.flatten() {
            let (item_id, title, asset_id, thumb_opt, file_opt, size, sha256, managed) = row;
            let chosen = if managed {
                let th_abs = thumb_opt
                    .as_deref()
                    .filter(|s| !s.is_empty())
                    .map(|s| resolve_stored_media(&media_root, s));
                let fp_abs = file_opt
                    .as_deref()
                    .filter(|s| !s.is_empty())
                    .map(|s| resolve_stored_media(&media_root, s));
                if let Some(thp) = th_abs.filter(|p| p.exists() && is_managed_path(p, &media_root)) {
                    thp.to_string_lossy().into_owned()
                } else if let Some(fpp) = fp_abs {
                    fpp.to_string_lossy().into_owned()
                } else {
                    String::new()
                }
            } else {
                file_opt.unwrap_or_default()
            };
            if chosen.is_empty() || !is_image_ext(&chosen) || !Path::new(&chosen).exists() {
                continue;
            }
            if managed && !is_managed_path(Path::new(&chosen), &media_root) {
                continue;
            }
            let key = normalize_path(&chosen).to_ascii_lowercase();
            let replace = match by_key.get(&key) {
                None => true,
                Some(cur) => managed && !cur.managed,
            };
            if replace {
                by_key.insert(
                    key,
                    ImgCandidate {
                        item_id,
                        title,
                        asset_id,
                        path: chosen,
                        size,
                        sha256,
                        managed,
                    },
                );
            }
        }

        let mut page: Vec<ImgCandidate> = by_key.into_values().collect();
        page.sort_by(|a, b| a.item_id.cmp(&b.item_id).then(a.asset_id.cmp(&b.asset_id)));

        let mut hashes = Vec::new();
        for c in &page {
            if let Some((bits, ratio)) = dhash_image(Path::new(&c.path)) {
                hashes.push(ImgHash {
                    candidate: c.clone(),
                    bits,
                    ratio,
                });
            }
        }

        let max_distance = ((1.0 - min) * 64.0).floor() as u32;
        let mut groups: Vec<(f64, String, Value)> = Vec::new();
        'outer: for i in 0..hashes.len() {
            for j in (i + 1)..hashes.len() {
                if groups.len() >= 100 {
                    break 'outer;
                }
                let a = &hashes[i];
                let b = &hashes[j];
                if a.candidate.path.eq_ignore_ascii_case(&b.candidate.path) {
                    continue;
                }
                if let (Some(sa), Some(sb)) = (&a.candidate.sha256, &b.candidate.sha256) {
                    if sa == sb {
                        continue;
                    }
                }
                if (a.ratio / b.ratio).ln().abs() > 0.18 {
                    continue;
                }
                let dist = (a.bits ^ b.bits).count_ones();
                if dist > max_distance {
                    continue;
                }
                let sim = 1.0 - (dist as f64 / 64.0);
                let lo = a.candidate.asset_id.min(b.candidate.asset_id);
                let hi = a.candidate.asset_id.max(b.candidate.asset_id);
                let key = format!("imgdup:{lo}:{hi}");
                let grp = json!({
                    "key": key,
                    "similarity": sim,
                    "kind": "similar-image",
                    "items": [
                        {
                            "itemId": a.candidate.item_id,
                            "title": a.candidate.title,
                            "assetId": a.candidate.asset_id,
                            "path": a.candidate.path,
                            "size": a.candidate.size,
                            "versionKey": null,
                        },
                        {
                            "itemId": b.candidate.item_id,
                            "title": b.candidate.title,
                            "assetId": b.candidate.asset_id,
                            "path": b.candidate.path,
                            "size": b.candidate.size,
                            "versionKey": null,
                        }
                    ]
                });
                groups.push((sim, key, grp));
            }
        }
        groups.sort_by(|a, b| {
            b.0.partial_cmp(&a.0)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| a.1.cmp(&b.1))
        });
        let group_values: Vec<Value> = groups.into_iter().map(|x| x.2).collect();
        Ok(json!({
            "groups": group_values,
            "scanned": page.len(),
            "candidates": candidates,
            "offset": offset,
            "nextOffset": null,
            "min": min,
        }))
    })
    .await
    .map_err(|e| AppError::internal(e.to_string()))??;

    Ok(Json(res))
}
