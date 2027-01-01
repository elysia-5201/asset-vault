use super::assert_same_local_origin;
use crate::error::{ApiError, ApiResult};
use crate::state::{AppState, ConfirmationToken};
use av_core::error::AppError;
use av_db::migrate::SCHEMA_VERSION;
use av_db::repo::now_iso;
use axum::extract::State;
use axum::http::{HeaderMap, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use regex::Regex;
use rusqlite::{Connection, OpenFlags};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::time::{Duration, Instant};
use uuid::Uuid;

const BACKUP_DIR: &str = "backups";
const MANIFEST_NAME: &str = "assetvault-backup.json";
const SUMMARY_NAME: &str = "assetvault-backup-summary.json";
const JOURNAL_NAME: &str = "restore-transaction.json";
const DB_FILES: &[&str] = &["vault.db-wal", "vault.db-shm", "vault.db-journal", "vault.db"];

static UUID_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[a-f0-9-]{36}$").unwrap());
static STAGE_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^restore-stage-[a-f0-9-]{36}$").unwrap());
static RETAINED_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^pre-restore-[a-f0-9-]{36}$").unwrap());

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/api/backups", get(list_backups).post(create_backup))
        .route("/api/backups/preflight", post(preflight_backup))
        .route(
            "/api/backups/restore",
            get(get_restore_status).post(queue_restore).delete(cancel_restore),
        )
}

fn guard_origin(headers: &HeaderMap, method: &Method) -> Result<(), ApiError> {
    assert_same_local_origin(headers, method, "Backup actions require a loopback origin")
        .map_err(ApiError)
}

fn safe_id(raw: &str) -> Result<String, AppError> {
    if !UUID_RE.is_match(raw) {
        return Err(AppError::invalid("invalid backup id"));
    }
    Ok(raw.to_string())
}

fn is_symlink(path: &Path) -> bool {
    std::fs::symlink_metadata(path)
        .map(|m| m.file_type().is_symlink())
        .unwrap_or(false)
}

fn sha256_file(path: &Path) -> std::io::Result<String> {
    let mut f = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hex::encode(hasher.finalize()))
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
struct FileHash {
    path: String,
    bytes: u64,
    sha256: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct BackupManifest {
    format: u32,
    id: String,
    created_at: String,
    database: String,
    database_bytes: u64,
    database_sha256: String,
    media_files: usize,
    media_bytes: u64,
    media: Vec<FileHash>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct BackupSummary {
    id: String,
    created_at: String,
    media_files: usize,
    media_bytes: u64,
    database_bytes: u64,
}

impl From<&BackupManifest> for BackupSummary {
    fn from(m: &BackupManifest) -> Self {
        Self {
            id: m.id.clone(),
            created_at: m.created_at.clone(),
            media_files: m.media_files,
            media_bytes: m.media_bytes,
            database_bytes: m.database_bytes,
        }
    }
}

fn media_inventory(root: &Path) -> Result<Vec<FileHash>, AppError> {
    let mut out = Vec::new();
    fn walk(dir: &Path, rel: &str, out: &mut Vec<FileHash>) -> Result<(), AppError> {
        if !dir.exists() {
            return Ok(());
        }
        let st = std::fs::symlink_metadata(dir)?;
        if st.file_type().is_symlink() || !st.is_dir() {
            return Err(AppError::invalid("Backup media contains a link or non-directory"));
        }
        for entry in std::fs::read_dir(dir)? {
            let entry = entry?;
            let name = entry.file_name().to_string_lossy().into_owned();
            let abs = entry.path();
            let path = if rel.is_empty() { name } else { format!("{rel}/{name}") };
            let est = std::fs::symlink_metadata(&abs)?;
            if est.file_type().is_symlink() {
                return Err(AppError::invalid("Backup media contains a symbolic link"));
            }
            if est.is_dir() {
                walk(&abs, &path, out)?;
            } else if est.is_file() {
                let sha = sha256_file(&abs)?;
                out.push(FileHash {
                    path,
                    bytes: est.len(),
                    sha256: sha,
                });
            } else {
                return Err(AppError::invalid("Backup media contains an unsupported file"));
            }
        }
        Ok(())
    }
    walk(root, "", &mut out)?;
    out.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(out)
}

fn copy_dir_recursive(src: &Path, dst: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dst)?;
    for entry in std::fs::read_dir(src)? {
        let entry = entry?;
        let sp = entry.path();
        let dp = dst.join(entry.file_name());
        let st = std::fs::symlink_metadata(&sp)?;
        if st.file_type().is_symlink() {
            continue;
        }
        if st.is_dir() {
            copy_dir_recursive(&sp, &dp)?;
        } else if st.is_file() {
            std::fs::copy(&sp, &dp)?;
        }
    }
    Ok(())
}

fn check_db(path: &Path) -> Result<(), AppError> {
    for suffix in ["-wal", "-shm", "-journal"] {
        let side = PathBuf::from(format!("{}{}", path.to_string_lossy(), suffix));
        if side.exists() {
            return Err(AppError::invalid(format!(
                "Backup database has an unexpected SQLite sidecar: {}",
                side.file_name().unwrap_or_default().to_string_lossy()
            )));
        }
    }
    let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map_err(|e| AppError::invalid(format!("Failed to open backup db: {e}")))?;
    let integrity: String = conn
        .pragma_query_value(None, "integrity_check", |r| r.get(0))
        .unwrap_or_default();
    if integrity != "ok" {
        return Err(AppError::invalid("Backup database integrity check failed"));
    }
    let mut fk_stmt = conn
        .prepare("PRAGMA foreign_key_check")
        .map_err(|e| AppError::invalid(e.to_string()))?;
    let has_fk = fk_stmt
        .exists([])
        .map_err(|e| AppError::invalid(e.to_string()))?;
    if has_fk {
        return Err(AppError::invalid("Backup database has foreign-key violations"));
    }
    let version_str: Option<String> = conn
        .query_row("SELECT value FROM schema_meta WHERE key = 'version'", [], |r| r.get(0))
        .ok();
    let version = version_str
        .as_deref()
        .and_then(|s| s.parse::<i64>().ok())
        .unwrap_or(0);
    if version > SCHEMA_VERSION {
        return Err(AppError::invalid(format!(
            "Backup schema version {version} is newer than this AssetVault version"
        )));
    }
    Ok(())
}

fn normalize_snapshot(path: &Path) -> Result<(), AppError> {
    {
        let conn = Connection::open(path).map_err(|e| AppError::internal(e.to_string()))?;
        let _ = conn.pragma_update(None, "wal_checkpoint", "TRUNCATE");
        let _ = conn.pragma_update(None, "journal_mode", "DELETE");
    }
    for suffix in ["-wal", "-shm", "-journal"] {
        let side = PathBuf::from(format!("{}{}", path.to_string_lossy(), suffix));
        if side.exists() {
            let _ = std::fs::remove_file(&side);
        }
    }
    Ok(())
}

fn read_manifest(data_dir: &Path, id: &str) -> Result<BackupManifest, AppError> {
    let id = safe_id(id)?;
    let dir = data_dir.join(BACKUP_DIR).join(&id);
    if !dir.exists() {
        return Err(AppError::invalid("Backup was not found or is incomplete"));
    }
    if is_symlink(&dir) {
        return Err(AppError::invalid("Backup directory is a symbolic link"));
    }
    let mpath = dir.join(MANIFEST_NAME);
    if !mpath.exists() || is_symlink(&mpath) || !mpath.is_file() {
        return Err(AppError::invalid("Backup was not found or is incomplete"));
    }
    let raw = std::fs::read_to_string(&mpath)?;
    let m: BackupManifest = serde_json::from_str(&raw)
        .map_err(|_| AppError::invalid("Unsupported or invalid backup manifest"))?;
    if m.format != 1 || m.id != id || m.database != "vault.db" {
        return Err(AppError::invalid("Unsupported or invalid backup manifest"));
    }
    let db_path = dir.join("vault.db");
    let st = std::fs::symlink_metadata(&db_path)?;
    if st.file_type().is_symlink() || !st.is_file() || st.len() != m.database_bytes {
        return Err(AppError::invalid("Backup database checksum does not match"));
    }
    if sha256_file(&db_path)? != m.database_sha256 {
        return Err(AppError::invalid("Backup database checksum does not match"));
    }
    check_db(&db_path)?;
    let actual = media_inventory(&dir.join("media"))?;
    let mut expected = m.media.clone();
    expected.sort_by(|a, b| a.path.cmp(&b.path));
    let actual_bytes: u64 = actual.iter().map(|x| x.bytes).sum();
    if actual.len() != m.media_files || actual_bytes != m.media_bytes || actual != expected {
        return Err(AppError::invalid("Backup media contents or checksums do not match manifest"));
    }
    Ok(m)
}

fn atomic_json(path: &Path, val: &Value) -> std::io::Result<()> {
    let tmp = PathBuf::from(format!("{}.tmp-{}", path.to_string_lossy(), Uuid::new_v4()));
    let bytes = serde_json::to_vec_pretty(val)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    std::fs::write(&tmp, bytes)?;
    std::fs::rename(&tmp, path)
}

fn load_journal(path: &Path) -> Result<Value, AppError> {
    let raw = std::fs::read_to_string(path)?;
    let j: Value = serde_json::from_str(&raw)
        .map_err(|_| AppError::invalid("Restore transaction journal is invalid"))?;
    let format = j.get("format").and_then(|v| v.as_u64());
    let stage = j.get("stageName").and_then(|v| v.as_str()).unwrap_or("");
    let retained = j.get("retainedName").and_then(|v| v.as_str()).unwrap_or("");
    let id = j.get("id").and_then(|v| v.as_str()).unwrap_or("");
    if format != Some(1) || !STAGE_RE.is_match(stage) || !RETAINED_RE.is_match(retained) {
        return Err(AppError::invalid("Restore transaction journal is invalid"));
    }
    safe_id(id)?;
    Ok(j)
}

fn restore_status_val(data_dir: &Path) -> Value {
    let path = data_dir.join(JOURNAL_NAME);
    if !path.exists() {
        return json!({ "queued": false });
    }
    match load_journal(&path) {
        Ok(j) => json!({
            "queued": true,
            "backupId": j.get("id"),
            "queuedAt": j.get("createdAt"),
        }),
        Err(_) => json!({
            "queued": true,
            "backupId": null,
            "queuedAt": null,
        }),
    }
}

fn preflight_internal(data_dir: &Path, raw_id: &str) -> Result<(Value, String), AppError> {
    let id = safe_id(raw_id)?;
    let m = read_manifest(data_dir, &id)?;
    let db_path = data_dir.join(BACKUP_DIR).join(&id).join("vault.db");
    let conn = Connection::open_with_flags(&db_path, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map_err(|e| AppError::invalid(e.to_string()))?;
    let count = |table: &str| -> i64 {
        conn.query_row(&format!("SELECT count(*) FROM \"{table}\""), [], |r| r.get(0))
            .unwrap_or(0)
    };
    let fp_payload = json!({
        "id": m.id,
        "databaseSha256": m.database_sha256,
        "media": m.media,
    });
    let fingerprint = hex::encode(Sha256::digest(fp_payload.to_string().as_bytes()));
    let summary = BackupSummary::from(&m);
    let result = json!({
        "valid": true,
        "backup": summary,
        "summary": {
            "items": count("items"),
            "assets": count("assets"),
            "avatars": count("avatars"),
            "settings": count("settings"),
        }
    });
    Ok((result, fingerprint))
}

async fn list_backups(State(state): State<AppState>) -> ApiResult<Json<Value>> {
    let root = state.backups_dir();
    let backups = tokio::task::spawn_blocking(move || -> Result<Vec<Value>, AppError> {
        if !root.exists() {
            return Ok(Vec::new());
        }
        if is_symlink(&root) {
            return Err(AppError::invalid("Backup storage directory is a symbolic link"));
        }
        let mut backups = Vec::new();
        for entry in std::fs::read_dir(&root)? {
            let entry = entry?;
            let name = entry.file_name().to_string_lossy().into_owned();
            let dir = entry.path();
            if !UUID_RE.is_match(&name) || is_symlink(&dir) || !dir.is_dir() {
                continue;
            }
            let sp = dir.join(SUMMARY_NAME);
            if is_symlink(&sp) || !sp.is_file() {
                continue;
            }
            if let Ok(raw) = std::fs::read_to_string(&sp) {
                if let Ok(val) = serde_json::from_str::<Value>(&raw) {
                    if val.get("id").and_then(|v| v.as_str()) == Some(name.as_str()) {
                        backups.push(val);
                    }
                }
            }
        }
        Ok(backups)
    })
    .await
    .map_err(|e| AppError::internal(format!("list_backups task failed: {e}")))??;
    Ok(Json(json!({ "backups": backups })))
}

async fn get_restore_status(State(state): State<AppState>) -> Json<Value> {
    Json(restore_status_val(&state.data_dir))
}

pub fn newest_backup_timestamp(data_dir: &Path) -> Option<chrono::DateTime<chrono::Utc>> {
    let root = data_dir.join(BACKUP_DIR);
    let entries = std::fs::read_dir(&root).ok()?;
    let mut newest: Option<chrono::DateTime<chrono::Utc>> = None;
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let dir = entry.path();
        if !UUID_RE.is_match(&name) || is_symlink(&dir) || !dir.is_dir() {
            continue;
        }
        let Some(raw) = std::fs::read_to_string(dir.join(SUMMARY_NAME)).ok() else {
            continue;
        };
        let Some(v) = serde_json::from_str::<Value>(&raw).ok() else {
            continue;
        };
        let Some(created_at) = v.get("createdAt").and_then(|s| s.as_str()) else {
            continue;
        };
        if let Ok(dt) = chrono::DateTime::parse_from_rfc3339(created_at) {
            let utc = dt.with_timezone(&chrono::Utc);
            if newest.map(|cur| utc > cur).unwrap_or(true) {
                newest = Some(utc);
            }
        }
    }
    newest
}

pub fn create_backup_blocking(db: &av_db::pool::DbPool, data_dir: &Path) -> Result<Value, AppError> {
    if restore_status_val(data_dir)
        .get("queued")
        .and_then(|v| v.as_bool())
        == Some(true)
    {
        return Err(AppError::new(
            "RESTORE_QUEUED",
            "Cancel or apply the queued restore before creating another backup",
            409,
        ));
    }
    let id = Uuid::new_v4().to_string();
    let root = data_dir.join(BACKUP_DIR);
    std::fs::create_dir_all(&root)?;
    let dest = root.join(&id);
    let temp = root.join(format!("{id}.tmp-{}", Uuid::new_v4()));
    std::fs::create_dir(&temp)?;
    let work = (|| -> Result<BackupSummary, AppError> {
        let db_dest = temp.join("vault.db");
        {
            let src_conn = db.conn()?;
            let mut dst_conn =
                Connection::open(&db_dest).map_err(|e| AppError::internal(e.to_string()))?;
            let backup = rusqlite::backup::Backup::new(&src_conn, &mut dst_conn)
                .map_err(|e| AppError::internal(e.to_string()))?;
            backup
                .run_to_completion(64, Duration::from_millis(10), None)
                .map_err(|e| AppError::internal(e.to_string()))?;
        }
        normalize_snapshot(&db_dest)?;
        let live_media = data_dir.join("media");
        let temp_media = temp.join("media");
        {
            let _media_guard = super::media::media_lock()
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if live_media.exists() {
                let _ = media_inventory(&live_media)?;
                copy_dir_recursive(&live_media, &temp_media)?;
            } else {
                std::fs::create_dir_all(&temp_media)?;
            }
        }
        check_db(&db_dest)?;
        let media = media_inventory(&temp_media)?;
        let media_bytes: u64 = media.iter().map(|x| x.bytes).sum();
        let db_bytes = std::fs::metadata(&db_dest)?.len();
        let db_sha = sha256_file(&db_dest)?;
        let manifest = BackupManifest {
            format: 1,
            id: id.clone(),
            created_at: now_iso(),
            database: "vault.db".to_string(),
            database_bytes: db_bytes,
            database_sha256: db_sha,
            media_files: media.len(),
            media_bytes,
            media,
        };
        let summary = BackupSummary::from(&manifest);
        std::fs::write(
            temp.join(MANIFEST_NAME),
            serde_json::to_vec_pretty(&manifest).map_err(|e| AppError::internal(e.to_string()))?,
        )?;
        std::fs::write(
            temp.join(SUMMARY_NAME),
            serde_json::to_vec(&summary).map_err(|e| AppError::internal(e.to_string()))?,
        )?;
        std::fs::rename(&temp, &dest)?;
        let keep_count = av_db::repo::get_setting(db, "backup_keep_count")
            .ok()
            .flatten()
            .and_then(|s| s.trim().parse::<i64>().ok())
            .map(|n| n.clamp(1, 100) as usize)
            .unwrap_or(10);
        let queued_id = restore_status_val(data_dir)
            .get("backupId")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());
        if let Ok(entries) = std::fs::read_dir(&root) {
            let mut candidates: Vec<(String, String, PathBuf)> = Vec::new();
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                let dir = entry.path();
                if !UUID_RE.is_match(&name) || is_symlink(&dir) || !dir.is_dir() {
                    continue;
                }
                let created_at = std::fs::read_to_string(dir.join(SUMMARY_NAME))
                    .ok()
                    .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
                    .and_then(|v| v.get("createdAt").and_then(|s| s.as_str()).map(|s| s.to_string()))
                    .unwrap_or_default();
                candidates.push((created_at, name, dir));
            }
            if candidates.len() > keep_count {
                candidates.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
                let to_remove = candidates.len() - keep_count;
                let mut removed = 0usize;
                for (_, name, dir) in candidates {
                    if removed >= to_remove {
                        break;
                    }
                    if name == id || queued_id.as_deref() == Some(name.as_str()) {
                        continue;
                    }
                    if let Err(e) = std::fs::remove_dir_all(&dir) {
                        tracing::warn!("Failed to prune old backup {name}: {e}");
                    } else {
                        removed += 1;
                    }
                }
            }
        }
        Ok(summary)
    })();
    match work {
        Ok(summary) => Ok(json!({ "backup": summary })),
        Err(e) => {
            let _ = std::fs::remove_dir_all(&temp);
            Err(e)
        }
    }
}

async fn create_backup(State(state): State<AppState>, headers: HeaderMap) -> Response {
    if let Err(e) = guard_origin(&headers, &Method::POST) {
        return e.into_response();
    }
    if restore_status_val(&state.data_dir)
        .get("queued")
        .and_then(|v| v.as_bool())
        == Some(true)
    {
        return ApiError(AppError::new(
            "RESTORE_QUEUED",
            "Cancel or apply the queued restore before creating another backup",
            409,
        ))
        .into_response();
    }
    let db = state.db.clone();
    let data_dir = state.data_dir.clone();
    let res = tokio::task::spawn_blocking(move || create_backup_blocking(&db, &data_dir)).await;

    match res {
        Ok(Ok(val)) => (StatusCode::OK, Json(val)).into_response(),
        Ok(Err(e)) => ApiError(AppError::new("BACKUP_FAILED", e.message, 500)).into_response(),
        Err(e) => ApiError(AppError::new("BACKUP_FAILED", e.to_string(), 500)).into_response(),
    }
}

async fn preflight_backup(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    if let Err(e) = guard_origin(&headers, &Method::POST) {
        return e.into_response();
    }
    let raw_id = body
        .get("backupId")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let data_dir = state.data_dir.clone();
    let res = tokio::task::spawn_blocking(move || preflight_internal(&data_dir, &raw_id)).await;
    let (mut result, fingerprint) = match res {
        Ok(Ok(v)) => v,
        Ok(Err(e)) => return ApiError(AppError::new("BACKUP_INVALID", e.message, 400)).into_response(),
        Err(e) => return ApiError(AppError::new("BACKUP_INVALID", e.to_string(), 400)).into_response(),
    };
    let backup_id = result
        .pointer("/backup/id")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let token = format!(
        "{}{}",
        hex::encode(Uuid::new_v4().as_bytes()),
        &hex::encode(Uuid::new_v4().as_bytes())[..16]
    );
    {
        let mut tokens = state.confirm_tokens.lock().unwrap_or_else(|e| e.into_inner());
        let now = Instant::now();
        tokens.retain(|_, v| v.expires_at > now);
        if tokens.len() >= 500 {
            if let Some(k) = tokens.keys().next().cloned() {
                tokens.remove(&k);
            }
        }
        tokens.insert(
            token.clone(),
            ConfirmationToken {
                payload: json!({
                    "kind": "backup_restore",
                    "id": backup_id,
                    "fingerprint": fingerprint,
                }),
                expires_at: now + Duration::from_secs(5 * 60),
            },
        );
    }
    if let Some(obj) = result.as_object_mut() {
        obj.insert("confirmationToken".to_string(), Value::String(token));
    }
    (StatusCode::OK, Json(result)).into_response()
}

async fn queue_restore(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    if let Err(e) = guard_origin(&headers, &Method::POST) {
        return e.into_response();
    }
    if restore_status_val(&state.data_dir).get("queued").and_then(|v| v.as_bool()) == Some(true) {
        return ApiError(AppError::new("RESTORE_QUEUED", "A restore is already queued", 409)).into_response();
    }
    let backup_id = body.get("backupId").and_then(|v| v.as_str()).unwrap_or("").to_string();
    let token = body.get("confirmationToken").and_then(|v| v.as_str()).unwrap_or("");
    let grant = {
        let mut tokens = state.confirm_tokens.lock().unwrap_or_else(|e| e.into_inner());
        tokens.remove(token)
    };
    let Some(grant) = grant else {
        return ApiError(AppError::new(
            "CONFIRMATION_REQUIRED",
            "Run preflight again and confirm the selected backup",
            400,
        ))
        .into_response();
    };
    if Instant::now() > grant.expires_at
        || grant.payload.get("kind").and_then(|v| v.as_str()) != Some("backup_restore")
        || grant.payload.get("id").and_then(|v| v.as_str()) != Some(backup_id.as_str())
    {
        return ApiError(AppError::new(
            "CONFIRMATION_REQUIRED",
            "Run preflight again and confirm the selected backup",
            400,
        ))
        .into_response();
    }
    let expected_fp = grant
        .payload
        .get("fingerprint")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let data_dir = state.data_dir.clone();
    let res = tokio::task::spawn_blocking(move || -> Result<Value, AppError> {
        let (check, fp) = preflight_internal(&data_dir, &backup_id)?;
        if fp != expected_fp {
            return Err(AppError::invalid(
                "Backup changed after preflight; validate it again before confirming restore",
            ));
        }
        let jpath = data_dir.join(JOURNAL_NAME);
        if jpath.exists() {
            return Err(AppError::invalid("A restore is already queued or in progress"));
        }
        let stage_name = format!("restore-stage-{}", Uuid::new_v4());
        let retained_name = format!("pre-restore-{}", Uuid::new_v4());
        let mut components = BTreeMap::new();
        for name in DB_FILES.iter().chain(&["media"]) {
            components.insert((*name).to_string(), json!({ "state": "pending", "incoming": false }));
        }
        let journal = json!({
            "format": 1,
            "id": check.pointer("/backup/id").cloned().unwrap_or(Value::Null),
            "createdAt": now_iso(),
            "stageName": stage_name,
            "retainedName": retained_name,
            "stageReady": false,
            "components": components,
        });
        atomic_json(&jpath, &journal)?;
        Ok(json!({
            "queued": true,
            "restartRequired": true,
            "backup": check.get("backup").cloned().unwrap_or(Value::Null),
            "summary": check.get("summary").cloned().unwrap_or(Value::Null),
        }))
    })
    .await;

    match res {
        Ok(Ok(val)) => (StatusCode::OK, Json(val)).into_response(),
        Ok(Err(e)) => ApiError(AppError::new("RESTORE_QUEUE_FAILED", e.message, 400)).into_response(),
        Err(e) => ApiError(AppError::new("RESTORE_QUEUE_FAILED", e.to_string(), 400)).into_response(),
    }
}

async fn cancel_restore(State(state): State<AppState>, headers: HeaderMap) -> Response {
    if let Err(e) = guard_origin(&headers, &Method::DELETE) {
        return e.into_response();
    }
    let path = state.data_dir.join(JOURNAL_NAME);
    if !path.exists() {
        return (StatusCode::OK, Json(json!({ "cancelled": false }))).into_response();
    }
    let j = match load_journal(&path) {
        Ok(v) => v,
        Err(e) => return ApiError(AppError::new("RESTORE_CANCEL_FAILED", e.message, 409)).into_response(),
    };
    let stage_ready = j.get("stageReady").and_then(|v| v.as_bool()).unwrap_or(false);
    let any_started = j
        .get("components")
        .and_then(|v| v.as_object())
        .map(|obj| {
            obj.values()
                .any(|c| c.get("state").and_then(|s| s.as_str()) != Some("pending"))
        })
        .unwrap_or(false);
    let stage_name = j.get("stageName").and_then(|v| v.as_str()).unwrap_or("");
    let stage_path = state.data_dir.join(stage_name);
    let stage_tmp = state.data_dir.join(format!("{stage_name}.tmp"));
    if stage_ready || any_started || stage_path.exists() || stage_tmp.exists() {
        return ApiError(AppError::new(
            "RESTORE_CANCEL_FAILED",
            "Restore preparation or recovery has started; keep the journal and restart AssetVault to resume safely",
            409,
        ))
        .into_response();
    }
    let _ = tokio::fs::remove_file(&path).await;
    (StatusCode::OK, Json(json!({ "cancelled": true }))).into_response()
}

/// Apply a queued backup restore (`restore-transaction.json`) BEFORE opening SQLite.
/// Returns `Ok(true)` if a restore was applied, `Ok(false)` if none was queued.
pub fn apply_pending_restore(data_dir: &Path) -> Result<bool, AppError> {
    let jpath = data_dir.join(JOURNAL_NAME);
    if !jpath.exists() {
        return Ok(false);
    }
    let raw = std::fs::read_to_string(&jpath)?;
    let mut journal: Value = serde_json::from_str(&raw)
        .map_err(|_| AppError::invalid("Restore transaction journal is invalid JSON"))?;
    let id = journal
        .get("id")
        .and_then(|v| v.as_str())
        .ok_or_else(|| AppError::invalid("Restore journal missing backup id"))?;
    let id = safe_id(id)?;
    let stage_name = journal
        .get("stageName")
        .and_then(|v| v.as_str())
        .ok_or_else(|| AppError::invalid("Restore journal missing stageName"))?
        .to_string();
    let retained_name = journal
        .get("retainedName")
        .and_then(|v| v.as_str())
        .ok_or_else(|| AppError::invalid("Restore journal missing retainedName"))?
        .to_string();
    if !STAGE_RE.is_match(&stage_name) || !RETAINED_RE.is_match(&retained_name) {
        return Err(AppError::invalid("Restore journal contains unsafe directory names"));
    }

    let backup_dir = data_dir.join(BACKUP_DIR).join(&id);
    let stage_dir = data_dir.join(&stage_name);
    let retained_dir = data_dir.join(&retained_name);

    let stage_ready = journal
        .get("stageReady")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);

    if !stage_ready {
        // Re-validate backup archive & checksums before touching live data.
        let _ = preflight_internal(data_dir, &id)?;
        if stage_dir.exists() {
            std::fs::remove_dir_all(&stage_dir)?;
        }
        std::fs::create_dir_all(&stage_dir)?;
        let src_db = backup_dir.join("vault.db");
        let staged_db = stage_dir.join("vault.db");
        std::fs::copy(&src_db, &staged_db)?;
        check_db(&staged_db)?;

        let src_media = backup_dir.join("media");
        let staged_media = stage_dir.join("media");
        if src_media.exists() {
            copy_dir_recursive(&src_media, &staged_media)?;
        } else {
            std::fs::create_dir_all(&staged_media)?;
        }
        journal["stageReady"] = Value::Bool(true);
        atomic_json(&jpath, &journal)?;
    }

    std::fs::create_dir_all(&retained_dir)?;
    let mut moved_to_retained: Vec<String> = Vec::new();
    let mut swapped_in: Vec<String> = Vec::new();

    let swap_res: Result<(), AppError> = (|| {
        for name in DB_FILES.iter().chain(&["media"]) {
            let live = data_dir.join(name);
            let backup_slot = retained_dir.join(name);
            if live.exists() && !backup_slot.exists() {
                std::fs::rename(&live, &backup_slot)?;
                moved_to_retained.push((*name).to_string());
            }
        }
        let staged_db = stage_dir.join("vault.db");
        let live_db = data_dir.join("vault.db");
        if staged_db.exists() {
            std::fs::rename(&staged_db, &live_db)?;
            swapped_in.push("vault.db".to_string());
        }
        let staged_media = stage_dir.join("media");
        let live_media = data_dir.join("media");
        if staged_media.exists() {
            std::fs::rename(&staged_media, &live_media)?;
            swapped_in.push("media".to_string());
        }
        check_db(&live_db)?;
        Ok(())
    })();

    if let Err(err) = swap_res {
        // Best-effort rollback from retained_dir so live data is not left half-restored.
        for name in swapped_in.iter().rev() {
            let live = data_dir.join(name);
            let stage_slot = stage_dir.join(name);
            if live.exists() && !stage_slot.exists() {
                let _ = std::fs::rename(&live, &stage_slot);
            }
        }
        for name in moved_to_retained.iter().rev() {
            let live = data_dir.join(name);
            let backup_slot = retained_dir.join(name);
            if backup_slot.exists() && !live.exists() {
                let _ = std::fs::rename(&backup_slot, &live);
            }
        }
        return Err(err);
    }

    let _ = std::fs::remove_dir_all(&stage_dir);
    let _ = std::fs::remove_file(&jpath);
    Ok(true)
}
