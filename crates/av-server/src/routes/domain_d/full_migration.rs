use super::common::{
    as_object, checked_absolute_path, is_hex64, parse_pos_i64_val, require_loopback_origin,
    write_audit_log,
};
use crate::error::{ApiError, ApiResult};
use crate::state::AppState;
use av_core::error::AppError;
use av_core::pathnorm;
use av_db::repo::now_iso;
use axum::extract::{Path, State};
use axum::http::HeaderMap;
use axum::routing::{get, post};
use axum::{Json, Router};
use rusqlite::{params, Connection, OptionalExtension};
use serde::Serialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path as FsPath, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};
use uuid::Uuid;

const COPY_BUF_LEN: usize = 1024 * 1024; // 1 MiB streaming buffer

pub fn router() -> Router<AppState> {
    Router::new()
        .route(
            "/api/library-migration/full-plan",
            post(post_full_migration_plan),
        )
        .route(
            "/api/library-migration/full-start",
            post(post_full_migration_start),
        )
        .route(
            "/api/library-migration/full-active",
            get(get_full_migration_active),
        )
        .route(
            "/api/library-migration/full-status/{taskId}",
            get(get_full_migration_status),
        )
        .route(
            "/api/library-migration/full-cancel/{taskId}",
            post(post_full_migration_cancel),
        )
}

#[derive(Clone)]
struct PlannedAsset {
    asset_id: i64,
    item_id: i64,
    title: String,
    old_path: String,
    rel_path: String,
    new_path: String,
    db_sha256: Option<String>,
    size: u64,
    action: String, // "copy" | "verify_existing" | "missing_source"
}

struct FullMigrationPlanRecord {
    source_root_id: i64,
    source_path: String,
    dest_path: String,
    expires_at: Instant,
    assets: Vec<PlannedAsset>,
    total_bytes: u64,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct FullMigrationErrorItem {
    asset_id: i64,
    item_id: i64,
    title: String,
    rel_path: String,
    reason: String,
    corrupted: bool,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct FullMigrationTaskStatus {
    task_id: String,
    state: String, // "running" | "done" | "done_with_errors" | "cancelled" | "failed"
    source_path: String,
    dest_path: String,
    delete_source_after_verify: bool,
    total_files: usize,
    processed_files: usize,
    verified_ok: usize,
    reused_existing: usize,
    skipped_missing: usize,
    corrupted_count: usize,
    failed_count: usize,
    source_deleted_count: usize,
    rebound_assets: usize,
    total_bytes: u64,
    copied_bytes: u64,
    current_file: String,
    current_step: String,
    started_at: String,
    finished_at: Option<String>,
    errors: Vec<FullMigrationErrorItem>,
}

struct FullMigrationRuntime {
    status: FullMigrationTaskStatus,
    cancel: Arc<AtomicBool>,
}

fn plan_store() -> &'static Mutex<HashMap<String, FullMigrationPlanRecord>> {
    static STORE: OnceLock<Mutex<HashMap<String, FullMigrationPlanRecord>>> = OnceLock::new();
    STORE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn task_store() -> &'static Mutex<HashMap<String, FullMigrationRuntime>> {
    static STORE: OnceLock<Mutex<HashMap<String, FullMigrationRuntime>>> = OnceLock::new();
    STORE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn latest_task_id() -> &'static Mutex<Option<String>> {
    static LATEST: OnceLock<Mutex<Option<String>>> = OnceLock::new();
    LATEST.get_or_init(|| Mutex::new(None))
}

#[cfg(windows)]
fn query_free_space_bytes(path: &FsPath) -> Option<u64> {
    use std::os::windows::ffi::OsStrExt;

    #[link(name = "kernel32")]
    extern "system" {
        fn GetDiskFreeSpaceExW(
            lpDirectoryName: *const u16,
            lpFreeBytesAvailableToCaller: *mut u64,
            lpTotalNumberOfBytes: *mut u64,
            lpTotalNumberOfFreeBytes: *mut u64,
        ) -> i32;
    }

    // Walk up until an existing ancestor directory (e.g. drive root D:\) is found.
    let mut probe = path.to_path_buf();
    while !probe.exists() {
        let Some(parent) = probe.parent() else {
            break;
        };
        if parent == probe {
            break;
        }
        probe = parent.to_path_buf();
    }
    let wide: Vec<u16> = probe
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let mut avail: u64 = 0;
    let mut total: u64 = 0;
    let mut free: u64 = 0;
    // SAFETY: `wide` is NUL-terminated UTF-16 and all three output pointers are valid stack locals.
    let ok = unsafe { GetDiskFreeSpaceExW(wide.as_ptr(), &mut avail, &mut total, &mut free) };
    if ok != 0 {
        Some(avail)
    } else {
        None
    }
}

#[cfg(not(windows))]
fn query_free_space_bytes(_path: &FsPath) -> Option<u64> {
    None
}

fn hash_file_streaming(
    path: &FsPath,
    cancel: &AtomicBool,
    mut on_chunk: impl FnMut(u64),
) -> Result<(String, u64), String> {
    let mut f = File::open(path).map_err(|e| format!("无法打开文件：{e}"))?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; COPY_BUF_LEN];
    let mut total = 0u64;
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err("CANCELLED".to_string());
        }
        let n = f.read(&mut buf).map_err(|e| format!("读取文件失败：{e}"))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        total += n as u64;
        on_chunk(n as u64);
    }
    Ok((hex::encode(hasher.finalize()), total))
}

fn copy_and_hash_source(
    src: &FsPath,
    tmp_dst: &FsPath,
    cancel: &AtomicBool,
    mut on_chunk: impl FnMut(u64),
) -> Result<(String, u64), String> {
    let mut reader = File::open(src).map_err(|e| format!("无法打开源文件：{e}"))?;
    let mut writer = OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .open(tmp_dst)
        .map_err(|e| format!("无法创建目标临时文件：{e}"))?;

    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; COPY_BUF_LEN];
    let mut total = 0u64;
    loop {
        if cancel.load(Ordering::Relaxed) {
            drop(writer);
            let _ = std::fs::remove_file(tmp_dst);
            return Err("CANCELLED".to_string());
        }
        let n = reader.read(&mut buf).map_err(|e| {
            let _ = std::fs::remove_file(tmp_dst);
            format!("读取源文件失败：{e}")
        })?;
        if n == 0 {
            break;
        }
        writer.write_all(&buf[..n]).map_err(|e| {
            let _ = std::fs::remove_file(tmp_dst);
            format!("写入目标文件失败：{e}")
        })?;
        hasher.update(&buf[..n]);
        total += n as u64;
        on_chunk(n as u64);
    }
    writer.sync_all().map_err(|e| {
        let _ = std::fs::remove_file(tmp_dst);
        format!("落盘刷写目标文件失败：{e}")
    })?;
    // Preserve original file modification time on the migrated copy
    if let Ok(src_mtime) = std::fs::metadata(src).and_then(|m| m.modified()) {
        let _ = writer.set_modified(src_mtime);
    }
    Ok((hex::encode(hasher.finalize()), total))
}

fn ensure_root_for_dest(conn: &Connection, dest_dir: &FsPath) -> Result<i64, String> {
    let dir_str = dest_dir.to_string_lossy().to_string();
    let norm = pathnorm::path_key(&dir_str);
    let mut stmt = conn
        .prepare("SELECT id, path FROM library_roots")
        .map_err(|e| e.to_string())?;
    let rows: Vec<(i64, String)> = stmt
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .map_err(|e| e.to_string())?
        .filter_map(|x| x.ok())
        .collect();
    for (id, p) in rows {
        if pathnorm::path_key(&p) == norm {
            let _ = conn.execute("UPDATE library_roots SET enabled = 1 WHERE id = ?1", [id]);
            return Ok(id);
        }
    }
    let at = now_iso();
    conn.execute(
        "INSERT INTO library_roots(path, path_norm, mode, enabled, created_at) VALUES (?1, ?2, 'index_in_place', 1, ?3)",
        params![dir_str, norm, at],
    )
    .map_err(|e| e.to_string())?;
    Ok(conn.last_insert_rowid())
}

fn strip_prefix_case_insensitive(base: &FsPath, full: &FsPath) -> Option<PathBuf> {
    if let Ok(rel) = full.strip_prefix(base) {
        return Some(rel.to_path_buf());
    }
    let base_norm = base
        .to_string_lossy()
        .replace('\\', "/")
        .trim_end_matches('/')
        .to_string();
    let full_norm = full.to_string_lossy().replace('\\', "/");
    let base_low = base_norm.to_ascii_lowercase();
    let full_low = full_norm.to_ascii_lowercase();
    if let Some(rest) = full_low.strip_prefix(&base_low) {
        if rest.starts_with('/') {
            let orig_rest = &full_norm[base_norm.len() + 1..];
            let has_unsafe_comp = std::path::Path::new(orig_rest).components().any(|c| {
                matches!(
                    c,
                    std::path::Component::ParentDir
                        | std::path::Component::RootDir
                        | std::path::Component::Prefix(_)
                )
            });
            if !orig_rest.is_empty() && !has_unsafe_comp {
                return Some(PathBuf::from(orig_rest));
            }
        }
    }
    None
}

async fn post_full_migration_plan(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    require_loopback_origin(&headers, "Migration actions require a loopback origin")?;
    let obj = as_object(&body, "请选择源库目录并填写目标素材目录")?;
    let source_root_id = parse_pos_i64_val(obj.get("sourceRootId"), "sourceRootId")?;
    let raw_dest = obj
        .get("directory")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| AppError::invalid("请填写有效的目标素材目录路径"))?;
    let dest_str = checked_absolute_path(raw_dest)?;
    let dest_pb = PathBuf::from(&dest_str);

    let (source_path, raw_rows): (
        String,
        Vec<(i64, i64, String, String, i64, Option<String>, Option<i64>)>,
    ) = {
        let conn = state.db.conn()?;
        let source_path: Option<String> = conn
            .query_row(
                "SELECT path FROM library_roots WHERE id = ?1",
                [source_root_id],
                |r| r.get(0),
            )
            .optional()?;
        let Some(source_path) = source_path else {
            return Err(ApiError(AppError::invalid("所选源库目录不存在")));
        };

        let canonical_or_ancestor = |p: &std::path::Path| -> String {
            if let Ok(c) = std::fs::canonicalize(p) {
                return pathnorm::path_key(&c.to_string_lossy());
            }
            let mut cur = p.to_path_buf();
            let mut tail = Vec::new();
            while !cur.exists() {
                let Some(name) = cur.file_name() else { break };
                tail.push(name.to_os_string());
                if !cur.pop() {
                    break;
                }
            }
            let mut base = std::fs::canonicalize(&cur).unwrap_or(cur);
            for seg in tail.into_iter().rev() {
                base.push(seg);
            }
            pathnorm::path_key(&base.to_string_lossy())
        };
        let src_norm = canonical_or_ancestor(std::path::Path::new(&source_path));
        let dst_norm = canonical_or_ancestor(&dest_pb);
        if src_norm == dst_norm
            || pathnorm::is_sub_path(&src_norm, &dst_norm)
            || pathnorm::is_sub_path(&dst_norm, &src_norm)
        {
            return Err(ApiError(AppError::invalid(
                "目标目录不能与源库目录相同，也不能互相嵌套",
            )));
        }
        if dest_pb.exists() && !dest_pb.is_dir() {
            return Err(ApiError(AppError::invalid("目标路径已存在但不是文件夹")));
        }

        let mut stmt = conn.prepare(
            "SELECT a.id, a.item_id, COALESCE(i.title, ''), a.path, a.size, a.sha256, a.root_id \
             FROM assets a JOIN items i ON i.id = a.item_id \
             WHERE i.status <> 'trashed' AND a.status <> 'trashed' AND a.container <> 'dir' \
             ORDER BY a.id ASC",
        )?;
        let rows = stmt
            .query_map([], |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                    r.get(6)?,
                ))
            })?
            .filter_map(|x| x.ok())
            .collect();
        (source_path, rows)
    };

    let src_base = FsPath::new(&source_path);
    let mut planned: Vec<PlannedAsset> = Vec::new();
    let mut copy_count = 0usize;
    let mut already_at_dest_count = 0usize;
    let mut missing_source_count = 0usize;
    let mut total_bytes: u64 = 0;
    let mut bytes_to_copy: u64 = 0;
    let mut seen_targets = HashSet::new();

    for (asset_id, item_id, title, old_path, db_size, db_sha, root_id) in raw_rows {
        let in_root = root_id == Some(source_root_id) || pathnorm::is_sub_path(&source_path, &old_path);
        if !in_root {
            continue;
        }
        let Some(rel_pb) = strip_prefix_case_insensitive(src_base, FsPath::new(&old_path)) else {
            continue;
        };
        let rel_str = rel_pb.to_string_lossy().replace('\\', "/");
        let new_pb = dest_pb.join(&rel_pb);
        let new_str = new_pb.to_string_lossy().to_string();
        if !seen_targets.insert(pathnorm::path_key(&new_str)) {
            continue;
        }

        let clean_sha = db_sha
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| is_hex64(s));

        let src_meta = tokio::fs::metadata(&old_path).await.ok().filter(|m| m.is_file());
        let (size, action) = match src_meta {
            Some(m) => {
                let sz = m.len();
                total_bytes = total_bytes.saturating_add(sz);
                if new_pb.exists() {
                    already_at_dest_count += 1;
                    (sz, "verify_existing".to_string())
                } else {
                    copy_count += 1;
                    bytes_to_copy = bytes_to_copy.saturating_add(sz);
                    (sz, "copy".to_string())
                }
            }
            None => {
                missing_source_count += 1;
                (db_size.max(0) as u64, "missing_source".to_string())
            }
        };

        planned.push(PlannedAsset {
            asset_id,
            item_id,
            title,
            old_path,
            rel_path: rel_str,
            new_path: new_str,
            db_sha256: clean_sha,
            size,
            action,
        });
    }

    let dest_exists = dest_pb.exists();
    let dest_free_bytes = query_free_space_bytes(&dest_pb);
    // Require at least bytes_to_copy + 64 MiB safety headroom
    let headroom = 64 * 1024 * 1024u64;
    let space_sufficient = match dest_free_bytes {
        Some(free) => free >= bytes_to_copy.saturating_add(headroom),
        None => true,
    };

    let mut warnings: Vec<String> = Vec::new();
    if !space_sufficient {
        warnings.push(format!(
            "目标磁盘可用空间不足：需要约 {}（含安全冗余），当前仅剩 {}，无法开始迁移。",
            format_bytes_human(bytes_to_copy.saturating_add(headroom)),
            format_bytes_human(dest_free_bytes.unwrap_or(0))
        ));
    }
    if missing_source_count > 0 {
        warnings.push(format!(
            "检测到 {missing_source_count} 个记录的源文件当前在源盘不存在，迁移时会自动跳过这些缺失记录。"
        ));
    }
    if already_at_dest_count > 0 {
        warnings.push(format!(
            "目标目录中已存在 {already_at_dest_count} 个同名文件：迁移时将逐一计算 SHA-256，仅在内容完全一致时复用并改绑，若内容不一致或损坏会拒绝覆盖并标错。"
        ));
    }
    if !dest_exists {
        warnings.push("目标目录尚不存在，确认迁移后将自动创建该目录。".to_string());
    }

    let sample_items: Vec<Value> = planned
        .iter()
        .take(80)
        .map(|a| {
            json!({
                "assetId": a.asset_id,
                "itemId": a.item_id,
                "title": a.title,
                "relPath": a.rel_path,
                "size": a.size,
                "action": a.action,
            })
        })
        .collect();

    let total_assets = planned.len();
    let plan_id = Uuid::new_v4().to_string();
    if let Ok(mut store) = plan_store().lock() {
        store.retain(|_, p| p.expires_at > Instant::now());
        if store.len() >= 16 {
            if let Some(k) = store.keys().next().cloned() {
                store.remove(&k);
            }
        }
        store.insert(
            plan_id.clone(),
            FullMigrationPlanRecord {
                source_root_id,
                source_path: source_path.clone(),
                dest_path: dest_str.clone(),
                expires_at: Instant::now() + Duration::from_secs(20 * 60),
                assets: planned,
                total_bytes,
            },
        );
    }

    Ok(Json(json!({
        "planId": plan_id,
        "sourceRootId": source_root_id,
        "sourcePath": source_path,
        "destPath": dest_str,
        "destExists": dest_exists,
        "destFreeBytes": dest_free_bytes,
        "spaceSufficient": space_sufficient,
        "totalAssets": total_assets,
        "copyCount": copy_count,
        "alreadyAtDestCount": already_at_dest_count,
        "missingSourceCount": missing_source_count,
        "totalBytes": total_bytes,
        "bytesToCopy": bytes_to_copy,
        "warnings": warnings,
        "sampleItems": sample_items,
    })))
}

fn format_bytes_human(n: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;
    let f = n as f64;
    if f >= GB {
        format!("{:.2} GB", f / GB)
    } else if f >= MB {
        format!("{:.1} MB", f / MB)
    } else if f >= KB {
        format!("{:.1} KB", f / KB)
    } else {
        format!("{n} B")
    }
}

fn update_task(task_id: &str, f: impl FnOnce(&mut FullMigrationTaskStatus)) {
    if let Ok(mut store) = task_store().lock() {
        if let Some(rt) = store.get_mut(task_id) {
            f(&mut rt.status);
        }
    }
}

async fn post_full_migration_start(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    require_loopback_origin(&headers, "Migration actions require a loopback origin")?;
    let obj = as_object(&body, "请求参数无效")?;
    if obj.get("confirm").and_then(|v| v.as_bool()) != Some(true) {
        return Err(ApiError(AppError::invalid("必须手动确认后才能开始全量迁移")));
    }
    let plan_id = obj
        .get("planId")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| AppError::invalid("缺少 planId，请先生成迁移计划"))?;
    let delete_source = obj
        .get("deleteSourceAfterVerify")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);

    // Ensure no other full migration is currently running
    if let Ok(store) = task_store().lock() {
        if store.values().any(|rt| rt.status.state == "running") {
            return Err(ApiError(AppError::conflict(
                "当前已有正在执行的全量迁移任务，请等待其完成或先中止",
            )));
        }
    }

    let plan = {
        let mut store = plan_store()
            .lock()
            .map_err(|_| AppError::internal("plan store lock failed"))?;
        let Some(p) = store.remove(plan_id) else {
            return Err(ApiError(AppError::conflict(
                "迁移计划已过期或已执行，请重新点击「扫描并生成全量迁移计划」",
            )));
        };
        if p.expires_at <= Instant::now() {
            return Err(ApiError(AppError::conflict("迁移计划已过期，请重新生成")));
        }
        p
    };

    let task_id = Uuid::new_v4().to_string();
    let cancel = Arc::new(AtomicBool::new(false));
    let initial_status = FullMigrationTaskStatus {
        task_id: task_id.clone(),
        state: "running".to_string(),
        source_path: plan.source_path.clone(),
        dest_path: plan.dest_path.clone(),
        delete_source_after_verify: delete_source,
        total_files: plan.assets.len(),
        processed_files: 0,
        verified_ok: 0,
        reused_existing: 0,
        skipped_missing: 0,
        corrupted_count: 0,
        failed_count: 0,
        source_deleted_count: 0,
        rebound_assets: 0,
        total_bytes: plan.total_bytes,
        copied_bytes: 0,
        current_file: String::new(),
        current_step: "正在初始化目标目录…".to_string(),
        started_at: now_iso(),
        finished_at: None,
        errors: Vec::new(),
    };

    if let Ok(mut store) = task_store().lock() {
        store.insert(
            task_id.clone(),
            FullMigrationRuntime {
                status: initial_status.clone(),
                cancel: cancel.clone(),
            },
        );
    }
    if let Ok(mut latest) = latest_task_id().lock() {
        *latest = Some(task_id.clone());
    }

    let state_bg = state.clone();
    let tid = task_id.clone();
    tokio::task::spawn_blocking(move || {
        run_full_migration_blocking(state_bg, tid, plan, delete_source, cancel);
    });

    Ok(Json(json!({ "task": initial_status })))
}

fn run_full_migration_blocking(
    state: AppState,
    task_id: String,
    plan: FullMigrationPlanRecord,
    delete_source: bool,
    cancel: Arc<AtomicBool>,
) {
    let db = state.db;
    let dest_root_pb = PathBuf::from(&plan.dest_path);
    if let Err(e) = std::fs::create_dir_all(&dest_root_pb) {
        update_task(&task_id, |s| {
            s.state = "failed".to_string();
            s.current_step = format!("无法创建目标目录：{e}");
            s.finished_at = Some(now_iso());
            s.errors.push(FullMigrationErrorItem {
                asset_id: 0,
                item_id: 0,
                title: "目标目录".to_string(),
                rel_path: plan.dest_path.clone(),
                reason: format!("无法创建目标目录：{e}"),
                corrupted: false,
            });
        });
        return;
    }

    let dest_root_id = match db
        .conn()
        .map_err(|e| e.to_string())
        .and_then(|conn| ensure_root_for_dest(&conn, &dest_root_pb))
    {
        Ok(id) => id,
        Err(e) => {
            update_task(&task_id, |s| {
                s.state = "failed".to_string();
                s.current_step = format!("登记目标库目录失败：{e}");
                s.finished_at = Some(now_iso());
            });
            return;
        }
    };

    let mut cancelled = false;
    for asset in &plan.assets {
        if cancel.load(Ordering::Relaxed) {
            cancelled = true;
            break;
        }

        update_task(&task_id, |s| {
            s.current_file = asset.rel_path.clone();
            s.current_step = "正在检查源文件…".to_string();
        });

        let src_pb = FsPath::new(&asset.old_path);
        let dst_pb = FsPath::new(&asset.new_path);

        if !src_pb.exists() || !src_pb.is_file() {
            update_task(&task_id, |s| {
                s.processed_files += 1;
                s.skipped_missing += 1;
            });
            continue;
        }

        if let Some(parent) = dst_pb.parent() {
            if let Err(e) = std::fs::create_dir_all(parent) {
                update_task(&task_id, |s| {
                    s.processed_files += 1;
                    s.failed_count += 1;
                    s.errors.push(FullMigrationErrorItem {
                        asset_id: asset.asset_id,
                        item_id: asset.item_id,
                        title: asset.title.clone(),
                        rel_path: asset.rel_path.clone(),
                        reason: format!("创建子目录失败：{e}"),
                        corrupted: false,
                    });
                });
                continue;
            }
        }

        let mut reused = false;
        let final_sha: String;
        let final_bytes: u64;

        if dst_pb.exists() {
            // Existing target file: independently hash BOTH source and destination!
            update_task(&task_id, |s| {
                s.current_step = "目标已存在，正在双向校验 SHA-256…".to_string();
            });
            let src_res = hash_file_streaming(src_pb, &cancel, |_| {});
            let dst_res = match &src_res {
                Ok(_) => hash_file_streaming(dst_pb, &cancel, |n| {
                    update_task(&task_id, |s| {
                        s.copied_bytes = s.copied_bytes.saturating_add(n);
                    });
                }),
                Err(e) => Err(e.clone()),
            };
            match (src_res, dst_res) {
                (Err(e), _) | (_, Err(e)) if e == "CANCELLED" => {
                    cancelled = true;
                    break;
                }
                (Err(e), _) | (_, Err(e)) => {
                    update_task(&task_id, |s| {
                        s.processed_files += 1;
                        s.failed_count += 1;
                        s.errors.push(FullMigrationErrorItem {
                            asset_id: asset.asset_id,
                            item_id: asset.item_id,
                            title: asset.title.clone(),
                            rel_path: asset.rel_path.clone(),
                            reason: e,
                            corrupted: false,
                        });
                    });
                    continue;
                }
                (Ok((src_sha, src_len)), Ok((dst_sha, dst_len))) => {
                    if src_len != dst_len || src_sha != dst_sha {
                        update_task(&task_id, |s| {
                            s.processed_files += 1;
                            s.corrupted_count += 1;
                            s.failed_count += 1;
                            s.errors.push(FullMigrationErrorItem {
                                asset_id: asset.asset_id,
                                item_id: asset.item_id,
                                title: asset.title.clone(),
                                rel_path: asset.rel_path.clone(),
                                reason: format!(
                                    "目标同名文件校验不一致（可能已损坏或不是同一文件）：源={}({}) vs 目标={}({})，已拒绝覆盖",
                                    src_sha.get(..12).unwrap_or(&src_sha), src_len, dst_sha.get(..12).unwrap_or(&dst_sha), dst_len
                                ),
                                corrupted: true,
                            });
                        });
                        continue;
                    }
                    if let Some(ref db_sha) = asset.db_sha256 {
                        if db_sha != &dst_sha {
                            update_task(&task_id, |s| {
                                s.processed_files += 1;
                                s.corrupted_count += 1;
                                s.failed_count += 1;
                                s.errors.push(FullMigrationErrorItem {
                                    asset_id: asset.asset_id,
                                    item_id: asset.item_id,
                                    title: asset.title.clone(),
                                    rel_path: asset.rel_path.clone(),
                                    reason: format!(
                                        "文件与数据库历史 SHA-256 不一致（源文件可能已损坏）：库={} vs 实际={}",
                                        db_sha.get(..12).unwrap_or(db_sha), dst_sha.get(..12).unwrap_or(&dst_sha)
                                    ),
                                    corrupted: true,
                                });
                            });
                            continue;
                        }
                    }
                    reused = true;
                    final_sha = dst_sha;
                    final_bytes = dst_len;
                }
            }
        } else {
            // Stream-copy into temporary file + independent full read-back SHA-256 verification
            let tmp_pb = PathBuf::from(format!("{}.avmig.tmp", asset.new_path));
            update_task(&task_id, |s| {
                s.current_step = "正在复制到目标目录…".to_string();
            });
            let copy_res = copy_and_hash_source(src_pb, &tmp_pb, &cancel, |n| {
                update_task(&task_id, |s| {
                    s.copied_bytes = s.copied_bytes.saturating_add(n);
                });
            });
            let (src_sha, src_len) = match copy_res {
                Ok(v) => v,
                Err(e) if e == "CANCELLED" => {
                    cancelled = true;
                    break;
                }
                Err(e) => {
                    update_task(&task_id, |s| {
                        s.processed_files += 1;
                        s.failed_count += 1;
                        s.errors.push(FullMigrationErrorItem {
                            asset_id: asset.asset_id,
                            item_id: asset.item_id,
                            title: asset.title.clone(),
                            rel_path: asset.rel_path.clone(),
                            reason: e,
                            corrupted: false,
                        });
                    });
                    continue;
                }
            };

            // Independent full read-back from disk to detect write corruption / bad sectors!
            update_task(&task_id, |s| {
                s.current_step = "正在回读目标文件校验 SHA-256（检测损坏）…".to_string();
            });
            let verify_res = hash_file_streaming(&tmp_pb, &cancel, |_| {});
            let (dst_sha, dst_len) = match verify_res {
                Ok(v) => v,
                Err(e) if e == "CANCELLED" => {
                    let _ = std::fs::remove_file(&tmp_pb);
                    cancelled = true;
                    break;
                }
                Err(e) => {
                    let _ = std::fs::remove_file(&tmp_pb);
                    update_task(&task_id, |s| {
                        s.processed_files += 1;
                        s.corrupted_count += 1;
                        s.failed_count += 1;
                        s.errors.push(FullMigrationErrorItem {
                            asset_id: asset.asset_id,
                            item_id: asset.item_id,
                            title: asset.title.clone(),
                            rel_path: asset.rel_path.clone(),
                            reason: format!("回读目标文件失败（疑似坏道或写入损坏）：{e}"),
                            corrupted: true,
                        });
                    });
                    continue;
                }
            };

            if dst_len != src_len || dst_sha != src_sha {
                let _ = std::fs::remove_file(&tmp_pb);
                update_task(&task_id, |s| {
                    s.processed_files += 1;
                    s.corrupted_count += 1;
                    s.failed_count += 1;
                    s.errors.push(FullMigrationErrorItem {
                        asset_id: asset.asset_id,
                        item_id: asset.item_id,
                        title: asset.title.clone(),
                        rel_path: asset.rel_path.clone(),
                        reason: format!(
                            "复制后回读校验不一致（写入损坏！已清除损坏副本并保留原文件）：源={}({}) vs 目标={}({})",
                            src_sha.get(..12).unwrap_or(&src_sha), src_len, dst_sha.get(..12).unwrap_or(&dst_sha), dst_len
                        ),
                        corrupted: true,
                    });
                });
                continue;
            }

            if let Some(ref db_sha) = asset.db_sha256 {
                if db_sha != &dst_sha {
                    let _ = std::fs::remove_file(&tmp_pb);
                    update_task(&task_id, |s| {
                        s.processed_files += 1;
                        s.corrupted_count += 1;
                        s.failed_count += 1;
                        s.errors.push(FullMigrationErrorItem {
                            asset_id: asset.asset_id,
                            item_id: asset.item_id,
                            title: asset.title.clone(),
                            rel_path: asset.rel_path.clone(),
                            reason: format!(
                                "源文件与数据库原始 SHA-256 不一致（源文件可能已损坏，已中止该文件迁移）：库={} vs 实际={}",
                                db_sha.get(..12).unwrap_or(db_sha), dst_sha.get(..12).unwrap_or(&dst_sha)
                            ),
                            corrupted: true,
                        });
                    });
                    continue;
                }
            }

            if let Err(e) = std::fs::rename(&tmp_pb, dst_pb) {
                let _ = std::fs::remove_file(&tmp_pb);
                update_task(&task_id, |s| {
                    s.processed_files += 1;
                    s.failed_count += 1;
                    s.errors.push(FullMigrationErrorItem {
                        asset_id: asset.asset_id,
                        item_id: asset.item_id,
                        title: asset.title.clone(),
                        rel_path: asset.rel_path.clone(),
                        reason: format!("重命名落盘文件失败：{e}"),
                        corrupted: false,
                    });
                });
                continue;
            }
            final_sha = dst_sha;
            final_bytes = dst_len;
        }

        // Atomic DB rebind for this verified file (preserve items.updated_at & assets.mtime!)
        update_task(&task_id, |s| {
            s.current_step = "校验通过，正在更新数据库路径…".to_string();
        });
        let target_norm = pathnorm::path_key(&asset.new_path);

        let rebind_res: Result<(), String> = db
            .conn()
            .map_err(|e| e.to_string())
            .and_then(|mut conn| {
                let tx = conn.transaction().map_err(|e| e.to_string())?;
                let at = now_iso();
                tx.execute(
                    "UPDATE assets SET path = ?1, path_norm = ?2, root_id = ?3, size = ?4, \
                     sha256 = ?5, sha256_state = 'ok', \
                     status = 'present', last_verified_at = ?6 WHERE id = ?7",
                    params![
                        asset.new_path,
                        target_norm,
                        dest_root_id,
                        final_bytes as i64,
                        final_sha,
                        at,
                        asset.asset_id,
                    ],
                )
                .map_err(|e| format!("更新数据库记录失败：{e}"))?;
                write_audit_log(
                    &tx,
                    "user",
                    "asset.migrate_full",
                    "asset",
                    Some(&asset.asset_id.to_string()),
                    Some(json!({ "itemId": asset.item_id, "path": asset.old_path })),
                    Some(json!({ "path": asset.new_path, "sha256": final_sha, "reused": reused })),
                );
                tx.commit().map_err(|e| format!("提交数据库事务失败：{e}"))
            });

        if let Err(e) = rebind_res {
            update_task(&task_id, |s| {
                s.processed_files += 1;
                s.failed_count += 1;
                s.errors.push(FullMigrationErrorItem {
                    asset_id: asset.asset_id,
                    item_id: asset.item_id,
                    title: asset.title.clone(),
                    rel_path: asset.rel_path.clone(),
                    reason: e,
                    corrupted: false,
                });
            });
            continue;
        }

        // Only delete source file if user explicitly enabled delete_source AND verification + DB commit both succeeded
        let mut deleted_src = false;
        if delete_source && dst_pb.exists() {
            let src_is_symlink = std::fs::symlink_metadata(src_pb)
                .map(|m| m.file_type().is_symlink())
                .unwrap_or(true);
            let dst_is_symlink = std::fs::symlink_metadata(dst_pb)
                .map(|m| m.file_type().is_symlink())
                .unwrap_or(true);
            let same_underlying = match (std::fs::canonicalize(src_pb), std::fs::canonicalize(dst_pb)) {
                (Ok(sc), Ok(dc)) => sc == dc,
                _ => true,
            };
            if !src_is_symlink && !dst_is_symlink && !same_underlying {
                if std::fs::remove_file(src_pb).is_ok() {
                    deleted_src = true;
                }
            } else {
                tracing::warn!(
                    "full_migration: skipped deleting source {} because source/dest share underlying file or involve symlinks",
                    src_pb.display()
                );
            }
        }

        update_task(&task_id, |s| {
            s.processed_files += 1;
            s.verified_ok += 1;
            s.rebound_assets += 1;
            if reused {
                s.reused_existing += 1;
            }
            if deleted_src {
                s.source_deleted_count += 1;
            }
        });
    }

    // If all assets from source_root_id have been migrated cleanly and 0 remain on source_root_id,
    // leave source_root_id record intact for auditability; user can disable it in Settings anytime.
    let _ = plan.source_root_id;

    update_task(&task_id, |s| {
        s.finished_at = Some(now_iso());
        s.current_file.clear();
        if cancelled {
            s.state = "cancelled".to_string();
            s.current_step = "已安全中止（已完成校验的文件已生效，未完成副本已清理）".to_string();
        } else if s.failed_count > 0 || s.corrupted_count > 0 {
            s.state = "done_with_errors".to_string();
            s.current_step = format!(
                "迁移完成，但存在 {} 个异常/损坏文件（已跳过改绑并保留原记录）",
                s.failed_count
            );
        } else {
            s.state = "done".to_string();
            s.current_step = "全量迁移与 SHA-256 一致性校验全部通过！".to_string();
        }
    });
}

async fn get_full_migration_status(
    Path(task_id): Path<String>,
) -> ApiResult<Json<Value>> {
    let store = task_store()
        .lock()
        .map_err(|_| AppError::internal("task store lock failed"))?;
    let Some(rt) = store.get(&task_id) else {
        return Err(ApiError(AppError::not_found("迁移任务不存在")));
    };
    Ok(Json(json!({ "task": rt.status })))
}

async fn get_full_migration_active() -> ApiResult<Json<Value>> {
    let latest = latest_task_id().lock().ok().and_then(|g| g.clone());
    let task = latest.and_then(|tid| {
        task_store()
            .lock()
            .ok()
            .and_then(|s| s.get(&tid).map(|rt| rt.status.clone()))
    });
    Ok(Json(json!({ "task": task })))
}

async fn post_full_migration_cancel(
    headers: HeaderMap,
    Path(task_id): Path<String>,
) -> ApiResult<Json<Value>> {
    require_loopback_origin(&headers, "Migration actions require a loopback origin")?;
    let mut store = task_store()
        .lock()
        .map_err(|_| AppError::internal("task store lock failed"))?;
    let Some(rt) = store.get_mut(&task_id) else {
        return Err(ApiError(AppError::not_found("迁移任务不存在")));
    };
    rt.cancel.store(true, Ordering::Relaxed);
    rt.status.current_step = "正在安全中止当前文件…".to_string();
    Ok(Json(json!({ "ok": true, "task": rt.status })))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn streaming_copy_and_readback_verify_matches_and_detects_corruption() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("src.bin");
        let tmp = dir.path().join("dst.bin.avmig.tmp");
        let payload: Vec<u8> = (0..128_000u32).map(|i| (i % 251) as u8).collect();
        std::fs::write(&src, &payload).unwrap();

        let cancel = AtomicBool::new(false);
        let (src_sha, src_len) = copy_and_hash_source(&src, &tmp, &cancel, |_| {}).unwrap();
        let (dst_sha, dst_len) = hash_file_streaming(&tmp, &cancel, |_| {}).unwrap();
        assert_eq!(src_len, payload.len() as u64);
        assert_eq!(src_len, dst_len);
        assert_eq!(src_sha, dst_sha);

        // Simulate 1-byte bit flip corruption on target copy and ensure read-back catches it
        let mut corrupted = std::fs::read(&tmp).unwrap();
        corrupted[4096] ^= 0xFF;
        std::fs::write(&tmp, &corrupted).unwrap();
        let (bad_sha, bad_len) = hash_file_streaming(&tmp, &cancel, |_| {}).unwrap();
        assert_eq!(bad_len, src_len);
        assert_ne!(bad_sha, src_sha);
    }
}
