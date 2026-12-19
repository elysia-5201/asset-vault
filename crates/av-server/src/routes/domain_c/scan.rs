use super::common::{
    basename_str, create_job, ext_lowercase, identify_from_names, iso_from_system_time,
    list_roots_simple, parse_booth_url, parse_positive_id, sha256_text, stem_str, transition_job,
    ACTIVE_JOB_STATES_SQL,
};
use crate::error::{ApiError, ApiResult};
use crate::state::AppState;
use av_core::error::AppError;
use av_core::pathnorm::{is_sub_path, normalize_path};
use av_db::repo::now_iso;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use rusqlite::{params, Connection, OptionalExtension};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path as StdPath, PathBuf};
use uuid::Uuid;

const ARCHIVE_EXTS: &[&str] = &["zip", "7z", "rar", "unitypackage"];
const SKIP_DIRS: &[&str] = &[
    "node_modules",
    ".git",
    "$RECYCLE.BIN",
    "System Volume Information",
    ".npm-cache",
    "dist",
];
const MAX_SCAN_FILES: usize = 20_000;
const MAX_SCAN_ISSUES: usize = 100;
const SCAN_OWNER_PENDING_SQL: &str =
    "COALESCE(json_extract(detail_json,'$.ownership.review'),0)=1 AND json_extract(detail_json,'$.ownership.confirmed') IS NULL";

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/api/scan", post(scan_root))
        .route("/api/scan/previews", post(create_preview).get(list_previews))
        .route("/api/scan/previews/{id}", get(get_preview).delete(delete_preview))
        .route("/api/scan/previews/{id}/partition", post(partition_preview))
        .route("/api/scan/previews/{id}/items", get(list_preview_items).post(update_preview_items))
        .route("/api/scan/previews/{id}/ownership", post(save_ownership))
        .route("/api/scan/previews/{id}/ownership/evidence", get(ownership_evidence))
        .route("/api/scan/previews/{id}/apply", post(apply_preview))
        .route("/api/scan/previews/{id}/cancel", post(cancel_preview))
        .route("/api/scan/previews/{id}/retry", post(retry_preview))
}

#[derive(Clone)]
struct ScannedFile {
    path: String,
    size: u64,
    mtime: String,
    container: String,
    kind: String,
}

struct ScanWalkResult {
    files: usize,
    dirs: usize,
    bytes: u64,
    files_out: Vec<ScannedFile>,
    truncated: bool,
    errors: Vec<Value>,
    error_count: usize,
    root_readable: bool,
    dirs_read: usize,
    dirs_failed: usize,
    entries_stat_failed: usize,
    complete: bool,
}

fn walk_candidates_sync(root_path: &str, max_depth: usize, limit: usize) -> ApiResult<ScanWalkResult> {
    let root = StdPath::new(root_path);
    let mut res = ScanWalkResult {
        files: 0,
        dirs: 0,
        bytes: 0,
        files_out: Vec::new(),
        truncated: false,
        errors: Vec::new(),
        error_count: 0,
        root_readable: false,
        dirs_read: 0,
        dirs_failed: 0,
        entries_stat_failed: 0,
        complete: false,
    };

    let root_meta = match fs::metadata(root) {
        Ok(m) => m,
        Err(e) => {
            if e.kind() == std::io::ErrorKind::NotFound {
                return Err(ApiError(AppError::not_found(format!("路径不存在: {root_path}"))));
            }
            res.dirs_failed += 1;
            res.error_count += 1;
            res.errors.push(json!({ "path": root_path, "op": "readdir", "code": null, "message": e.to_string() }));
            return Ok(res);
        }
    };
    if !root_meta.is_dir() {
        res.dirs_failed += 1;
        res.error_count += 1;
        res.errors.push(json!({ "path": root_path, "op": "readdir", "code": "ENOTDIR", "message": format!("ENOTDIR: not a directory: {root_path}") }));
        return Ok(res);
    }

    let mut stack: Vec<(PathBuf, usize)> = vec![(root.to_path_buf(), 0)];
    while let Some((cur, depth)) = stack.pop() {
        if res.truncated {
            break;
        }
        let meta = if depth == 0 {
            root_meta.clone()
        } else {
            match fs::metadata(&cur) {
                Ok(m) => m,
                Err(e) => {
                    res.entries_stat_failed += 1;
                    res.error_count += 1;
                    if res.errors.len() < MAX_SCAN_ISSUES {
                        res.errors.push(json!({ "path": cur.to_string_lossy(), "op": "stat", "code": null, "message": e.to_string() }));
                    }
                    continue;
                }
            }
        };

        if meta.is_dir() {
            if depth > 0 {
                res.dirs += 1;
            }
            if depth > max_depth {
                continue;
            }
            let rd = match fs::read_dir(&cur) {
                Ok(r) => r,
                Err(e) => {
                    res.dirs_failed += 1;
                    res.error_count += 1;
                    if res.errors.len() < MAX_SCAN_ISSUES {
                        res.errors.push(json!({ "path": cur.to_string_lossy(), "op": "readdir", "code": null, "message": e.to_string() }));
                    }
                    continue;
                }
            };
            res.dirs_read += 1;
            if depth == 0 {
                res.root_readable = true;
            }
            let mut entries: Vec<_> = rd.filter_map(|e| e.ok()).collect();
            entries.sort_by_key(|e| e.file_name());
            for entry in entries.into_iter().rev() {
                let name = entry.file_name().to_string_lossy().to_string();
                if SKIP_DIRS.contains(&name.as_str()) {
                    continue;
                }
                stack.push((entry.path(), depth + 1));
            }
            continue;
        }

        if !meta.is_file() {
            continue;
        }
        let p_str = cur.to_string_lossy().to_string();
        let ext = ext_lowercase(&p_str);
        if !ARCHIVE_EXTS.contains(&ext.as_str()) {
            continue;
        }
        if res.files >= limit {
            res.truncated = true;
            break;
        }
        res.files += 1;
        res.bytes += meta.len();
        let kind = if ext == "unitypackage" { "unitypackage" } else { "archive" };
        let mtime = meta.modified().ok().map(iso_from_system_time).unwrap_or_else(now_iso);
        res.files_out.push(ScannedFile {
            path: p_str,
            size: meta.len(),
            mtime,
            container: ext,
            kind: kind.to_string(),
        });
    }

    res.complete = !res.truncated && res.error_count == 0 && res.root_readable;
    Ok(res)
}

fn plan_from_files(root_path: &str, files: &[ScannedFile]) -> Vec<Value> {
    let root_norm = normalize_path(root_path);
    let root_prefix = if root_norm == "/" {
        "/".to_string()
    } else {
        format!("{root_norm}/")
    };
    let mut groups: HashMap<String, (String, &'static str, Option<String>, f64, usize)> = HashMap::new();
    let mut order: Vec<String> = Vec::new();
    for f in files {
        let f_norm = normalize_path(&f.path);
        let rel = if f_norm.starts_with(&root_prefix) {
            &f_norm[root_prefix.len()..]
        } else {
            &f_norm
        };
        let mut parts: Vec<String> = rel.split('/').filter(|s| !s.is_empty()).map(|s| s.to_string()).collect();
        let file_name = parts.pop().unwrap_or_else(|| basename_str(&f.path));
        let mut names = vec![file_name.clone()];
        names.extend(parts.iter().cloned());
        let best = identify_from_names(&names).into_iter().next();
        let key = match &best {
            Some(b) => format!("booth:{}", b.item_id),
            None => format!("local:{f_norm}"),
        };
        if let Some(entry) = groups.get_mut(&key) {
            entry.4 += 1;
        } else {
            let title = match &best {
                Some(b) => parts
                    .iter()
                    .find(|p| p.contains(&b.item_id))
                    .map(|p| stem_str(p))
                    .unwrap_or_else(|| stem_str(&file_name)),
                None => stem_str(&file_name),
            };
            let (site, sid, conf) = match best {
                Some(b) => ("booth", Some(b.item_id), b.confidence),
                None => ("local", None, 0.0),
            };
            groups.insert(key.clone(), (title, site, sid, conf, 1));
            order.push(key);
        }
    }
    order
        .into_iter()
        .filter_map(|k| groups.remove(&k))
        .map(|(title, site, sid, conf, count)| {
            json!({
                "title": title,
                "sourceSite": site,
                "sourceItemId": sid,
                "confidence": conf,
                "assets": count,
            })
        })
        .collect()
}

// =====================================================================
// POST /api/scan
// =====================================================================

async fn scan_root(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    let root_id_opt = body.get("rootId").and_then(|v| v.as_i64()).filter(|n| *n > 0);
    let root_row = if let Some(rid) = root_id_opt {
        let conn = state.db.conn()?;
        list_roots_simple(&conn)?.into_iter().find(|r| r.0 == rid)
    } else {
        None
    };
    let path = body
        .get("path")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
        .or_else(|| root_row.as_ref().map(|r| r.1.clone()))
        .unwrap_or_default();
    if path.trim().is_empty() {
        return Err(ApiError(AppError::invalid("需要 rootId 或 path")));
    }
    let deep = body.get("deep").and_then(|v| v.as_bool()).unwrap_or(false);
    let dry_run = body.get("dryRun").and_then(|v| v.as_bool()).unwrap_or(false);

    if dry_run {
        let max_depth = if deep { 10 } else { 6 };
        let path_owned = path.clone();
        let stats = tokio::task::spawn_blocking(move || walk_candidates_sync(&path_owned, max_depth, MAX_SCAN_FILES))
            .await
            .map_err(|e| ApiError(AppError::internal(e.to_string())))??;
        let items = plan_from_files(&path, &stats.files_out);
        return Ok(Json(json!({
            "dryRun": true,
            "path": path,
            "files": stats.files,
            "dirs": stats.dirs,
            "bytes": stats.bytes,
            "truncated": stats.truncated,
            "complete": stats.complete,
            "errorCount": stats.error_count,
            "readability": {
                "rootReadable": stats.root_readable,
                "dirsRead": stats.dirs_read,
                "dirsFailed": stats.dirs_failed,
                "entriesStatFailed": stats.entries_stat_failed,
            },
            "errors": stats.errors,
            "items": items,
        })));
    }

    let conn = state.db.conn()?;
    let payload = json!({
        "path": path,
        "rootId": root_row.map(|r| r.0),
        "deep": deep,
    });
    let j = create_job(&conn, "scan", None, Some(&payload), 3)?;
    Ok(Json(json!({
        "jobId": j["id"],
        "state": j["state"],
    })))
}

// =====================================================================
// Scan Previews helpers
// =====================================================================

fn expire_scan_previews(conn: &Connection) {
    let at = now_iso();
    let _ = conn.execute(
        "UPDATE scan_previews SET state='expired', finished_at=?1, error=COALESCE(error,'扫描超时（无在飞作业）') \
         WHERE state IN ('ready','partial') AND expires_at IS NOT NULL AND expires_at < ?1",
        [&at],
    );
    let _ = conn.execute(
        &format!(
            "UPDATE scan_previews SET state='expired', finished_at=?1, error=COALESCE(error,'扫描超时（无在飞作业）') \
             WHERE state='scanning' AND expires_at IS NOT NULL AND expires_at < ?1 \
             AND NOT EXISTS (SELECT 1 FROM jobs j WHERE json_extract(j.payload,'$.previewId')=scan_previews.id AND j.state IN ({ACTIVE_JOB_STATES_SQL}))"
        ),
        [&at],
    );
    let _ = conn.execute(
        &format!(
            "UPDATE scan_previews SET state='failed', finished_at=?1, error=COALESCE(error,'应用中断（作业已失效）') \
             WHERE state='applying' AND (apply_job_id IS NULL OR NOT EXISTS (\
             SELECT 1 FROM jobs j WHERE j.id=scan_previews.apply_job_id AND j.state IN ({ACTIVE_JOB_STATES_SQL})))"
        ),
        [&at],
    );
    let _ = conn.execute(
        &format!(
            "UPDATE scan_apply_runs SET state='failed', finished_at=?1, detail_json=COALESCE(detail_json,'apply job dead') \
             WHERE state='running' AND (job_id IS NULL OR NOT EXISTS (\
             SELECT 1 FROM jobs j WHERE j.id=scan_apply_runs.job_id AND j.state IN ({ACTIVE_JOB_STATES_SQL})))"
        ),
        [&at],
    );
}

const PREVIEW_SELECT_COLS: &str =
    "id, uid, root_id, path, path_norm, deep, state, plan_hash, generator_version, truncated, complete, \
     files, dirs, bytes, error_count, counts_json, scan_json, error, apply_job_id, created_at, finished_at, expires_at";

fn preview_row_to_json(r: &rusqlite::Row<'_>) -> rusqlite::Result<Value> {
    let counts_json: Option<String> = r.get(15)?;
    let scan_json: Option<String> = r.get(16)?;
    let counts = counts_json
        .as_deref()
        .and_then(|s| serde_json::from_str::<Value>(s).ok())
        .unwrap_or(Value::Null);
    let scan = scan_json
        .as_deref()
        .and_then(|s| serde_json::from_str::<Value>(s).ok())
        .unwrap_or(Value::Null);
    Ok(json!({
        "id": r.get::<_, i64>(0)?,
        "uid": r.get::<_, String>(1)?,
        "root_id": r.get::<_, Option<i64>>(2)?,
        "path": r.get::<_, String>(3)?,
        "path_norm": r.get::<_, String>(4)?,
        "deep": r.get::<_, i64>(5)?,
        "state": r.get::<_, String>(6)?,
        "plan_hash": r.get::<_, Option<String>>(7)?,
        "generator_version": r.get::<_, i64>(8)?,
        "truncated": r.get::<_, i64>(9)?,
        "complete": r.get::<_, i64>(10)?,
        "files": r.get::<_, i64>(11)?,
        "dirs": r.get::<_, i64>(12)?,
        "bytes": r.get::<_, i64>(13)?,
        "error_count": r.get::<_, i64>(14)?,
        "counts_json": counts_json,
        "scan_json": scan_json,
        "counts": counts,
        "scan": scan,
        "error": r.get::<_, Option<String>>(17)?,
        "apply_job_id": r.get::<_, Option<i64>>(18)?,
        "created_at": r.get::<_, String>(19)?,
        "finished_at": r.get::<_, Option<String>>(20)?,
        "expires_at": r.get::<_, Option<String>>(21)?,
    }))
}

fn get_preview_raw(conn: &Connection, id: i64) -> ApiResult<Option<Value>> {
    let sql = format!("SELECT {PREVIEW_SELECT_COLS} FROM scan_previews WHERE id = ?1");
    Ok(conn.query_row(&sql, [id], preview_row_to_json).optional()?)
}

fn scan_preview_item_counts(conn: &Connection, preview_id: i64) -> ApiResult<Value> {
    let one = |sql: &str| -> i64 {
        conn.query_row(sql, [preview_id], |r| r.get::<_, i64>(0))
            .unwrap_or(0)
    };
    let mut stmt = conn.prepare(
        "SELECT id, change, json_extract(detail_json,'$.ownership.confirmed') \
         FROM scan_preview_items \
         WHERE preview_id=?1 AND decision='accept' AND applied=0 \
           AND change IN ('new','changed','duplicate_suspected','missing') \
         ORDER BY id",
    )?;
    let mut by_change = serde_json::Map::new();
    let mut token_arr: Vec<Value> = Vec::new();
    let mut accepted: i64 = 0;
    let mut rows = stmt.query([preview_id])?;
    while let Some(r) = rows.next()? {
        let rid: i64 = r.get(0)?;
        let change: String = r.get(1)?;
        let owner: Option<String> = r.get(2)?;
        accepted += 1;
        let prev = by_change.get(&change).and_then(|v| v.as_i64()).unwrap_or(0);
        by_change.insert(change, json!(prev + 1));
        token_arr.push(json!([rid, owner]));
    }
    let selection_token = sha256_text(&Value::Array(token_arr).to_string());
    let ownership_review = one(&format!(
        "SELECT COUNT(*) FROM scan_preview_items WHERE preview_id=?1 AND applied=0 AND decision<>'skip' AND {SCAN_OWNER_PENDING_SQL}"
    ));
    let ownership_total = one(
        "SELECT COUNT(*) FROM scan_preview_items WHERE preview_id=?1 AND change IN ('new','changed','duplicate_suspected') AND json_extract(detail_json,'$.ownership') IS NOT NULL",
    );
    Ok(json!({
        "total": one("SELECT COUNT(*) FROM scan_preview_items WHERE preview_id=?1"),
        "accepted": accepted,
        "byChange": by_change,
        "selectionToken": selection_token,
        "ownershipReview": ownership_review,
        "ownershipTotal": ownership_total,
        "applied": one("SELECT COUNT(*) FROM scan_preview_items WHERE preview_id=?1 AND applied=1"),
        "pending": one("SELECT COUNT(*) FROM scan_preview_items WHERE preview_id=?1 AND applied=0 AND decision<>'skip'"),
        "failed": one("SELECT COUNT(*) FROM scan_preview_items WHERE preview_id=?1 AND applied=0 AND error IS NOT NULL AND error NOT LIKE 'stale:%' AND change IN ('new','changed','duplicate_suspected','missing')"),
    }))
}

fn preview_view(conn: &Connection, mut p: Value) -> ApiResult<Value> {
    let pid = p.get("id").and_then(|v| v.as_i64()).unwrap_or(0);
    p["itemCounts"] = scan_preview_item_counts(conn, pid)?;
    Ok(p)
}

fn can_edit_scan_preview(conn: &Connection, preview_id: i64, state: &str) -> bool {
    if state == "ready" || state == "partial" {
        return true;
    }
    if state == "applied" || state == "partially_applied" {
        let total: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM scan_preview_items WHERE preview_id=?1 AND change IN ('new','changed','duplicate_suspected') AND json_extract(detail_json,'$.ownership') IS NOT NULL",
                [preview_id],
                |r| r.get(0),
            )
            .unwrap_or(0);
        return total > 0;
    }
    false
}

fn is_job_active(conn: &Connection, job_id: Option<i64>) -> bool {
    let Some(jid) = job_id else {
        return false;
    };
    let sql = format!("SELECT 1 FROM jobs WHERE id = ?1 AND state IN ({ACTIVE_JOB_STATES_SQL})");
    conn.query_row(&sql, [jid], |r| r.get::<_, i64>(0))
        .optional()
        .ok()
        .flatten()
        .is_some()
}

fn find_active_preview(conn: &Connection, path_norm: &str, deep: bool) -> ApiResult<Option<Value>> {
    let sql = format!(
        "SELECT {PREVIEW_SELECT_COLS} FROM scan_previews \
         WHERE path_norm=?1 AND deep=?2 AND state IN ('scanning','ready','partial','applying') \
         ORDER BY id DESC LIMIT 1"
    );
    Ok(conn
        .query_row(&sql, params![path_norm, if deep { 1i64 } else { 0i64 }], preview_row_to_json)
        .optional()?)
}

fn create_scan_preview_row(
    conn: &Connection,
    root_id: Option<i64>,
    path: &str,
    deep: bool,
    refresh: bool,
) -> ApiResult<(Value, bool)> {
    let pn = normalize_path(path);
    if let Some(active) = find_active_preview(conn, &pn, deep)? {
        let st = active.get("state").and_then(|v| v.as_str()).unwrap_or("");
        if !refresh || (st != "ready" && st != "partial") {
            return Ok((active, true));
        }
        let aid = active.get("id").and_then(|v| v.as_i64()).unwrap_or(0);
        conn.execute(
            "UPDATE scan_previews SET state='expired', scan_json=json_set(COALESCE(scan_json,'{}'),'$.superseded',1) WHERE id=?1",
            [aid],
        )?;
    }
    let now = now_iso();
    let expires = (chrono::Utc::now() + chrono::Duration::hours(24))
        .to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    conn.execute(
        "INSERT INTO scan_previews(uid, root_id, path, path_norm, deep, state, generator_version, created_at, expires_at) \
         VALUES (?1, ?2, ?3, ?4, ?5, 'scanning', 1, ?6, ?7)",
        params![Uuid::new_v4().to_string(), root_id, path, pn, if deep { 1i64 } else { 0i64 }, now, expires],
    )?;
    let id = conn.last_insert_rowid();
    let row = get_preview_raw(conn, id)?.ok_or_else(|| ApiError(AppError::internal("created preview missing")))?;
    Ok((row, false))
}

// =====================================================================
// Scan Previews Routes (12 routes)
// =====================================================================

async fn create_preview(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> Response {
    let res: ApiResult<(StatusCode, Value)> = (|| {
        let conn = state.db.conn()?;
        expire_scan_previews(&conn);
        let root_id_opt = body.get("rootId").and_then(|v| v.as_i64()).filter(|n| *n > 0);
        let root_row = if let Some(rid) = root_id_opt {
            list_roots_simple(&conn)?.into_iter().find(|r| r.0 == rid)
        } else {
            None
        };
        let path = body
            .get("path")
            .and_then(|v| v.as_str())
            .map(|s| s.trim().to_string())
            .or_else(|| root_row.as_ref().map(|r| r.1.clone()))
            .unwrap_or_default();
        if path.is_empty() {
            return Err(ApiError(AppError::invalid("需要 rootId 或 path")));
        }
        let deep = body.get("deep").and_then(|v| v.as_bool()).unwrap_or(false);
        let strategy = match body.get("strategy") {
            None | Some(Value::Null) => None,
            Some(Value::String(s)) if s == "quick" || s == "full" => Some(s.clone()),
            _ => return Err(ApiError(AppError::invalid("未知的扫描方式。"))),
        };
        let tx = conn.unchecked_transaction()?;
        let (preview, existing) = create_scan_preview_row(
            &tx,
            root_row.as_ref().map(|r| r.0),
            &path,
            deep,
            strategy.is_some(),
        )?;
        let pid = preview.get("id").and_then(|v| v.as_i64()).unwrap_or(0);
        let st = preview.get("state").cloned().unwrap_or(json!("scanning"));
        if existing {
            tx.commit()?;
            return Ok((
                StatusCode::OK,
                json!({ "previewId": pid, "state": st, "existing": true }),
            ));
        }
        let job_payload = json!({
            "mode": "preview",
            "previewId": pid,
            "path": path,
            "rootId": root_row.as_ref().map(|r| r.0),
            "deep": deep,
            "strategy": strategy,
        });
        let job = create_job(&tx, "scan", None, Some(&job_payload), 3)?;
        tx.commit()?;
        Ok((
            StatusCode::ACCEPTED,
            json!({
                "previewId": pid,
                "state": st,
                "jobId": job["id"],
                "existing": false,
            }),
        ))
    })();

    match res {
        Ok((status, payload)) => (status, Json(payload)).into_response(),
        Err(e) => e.into_response(),
    }
}

struct PlannedSegment {
    path: String,
    max_depth: usize,
    root_files_only: bool,
}

fn plan_scan_segments(root: &str, max_depth: usize) -> Result<(Vec<PlannedSegment>, usize), (&'static str, String)> {
    let max_segments: usize = 180;
    let max_directories: usize = 50_000;
    let cut_depth = max_depth.saturating_sub(6).max(1);
    let mut segments = vec![PlannedSegment {
        path: root.to_string(),
        max_depth: 0,
        root_files_only: true,
    }];
    let mut dirs_visited: usize = 1;

    fn descend(
        dir: &StdPath,
        depth: usize,
        max_depth: usize,
        cut_depth: usize,
        max_segments: usize,
        max_directories: usize,
        segments: &mut Vec<PlannedSegment>,
        dirs_visited: &mut usize,
    ) -> Result<(), (&'static str, String)> {
        if *dirs_visited >= max_directories {
            return Err(("SEGMENT_LIMIT", "目录结构拆分数量超过安全上限，请在更深层目录重新拆分".to_string()));
        }
        let rd = fs::read_dir(dir).map_err(|_| ("SEGMENT_READ_ERROR", "无法读取完整目录结构，未创建分段".to_string()))?;
        let mut children = Vec::new();
        for entry_res in rd {
            let entry = entry_res.map_err(|_| ("SEGMENT_READ_ERROR", "无法读取完整目录结构，未创建分段".to_string()))?;
            let ft = entry.file_type().map_err(|_| ("SEGMENT_READ_ERROR", "无法读取完整目录结构，未创建分段".to_string()))?;
            if ft.is_symlink() {
                return Err(("SEGMENT_LINK", "检测到符号链接，无法证明分段覆盖完整范围；未创建分段".to_string()));
            }
            let name = entry.file_name().to_string_lossy().to_string();
            if ft.is_dir() && !SKIP_DIRS.contains(&name.as_str()) {
                children.push(entry.path());
            }
        }
        if depth >= cut_depth || children.is_empty() || depth >= max_depth {
            if segments.len() >= max_segments {
                return Err(("SEGMENT_LIMIT", "目录结构拆分数量超过安全上限，请在更深层目录重新拆分".to_string()));
            }
            segments.push(PlannedSegment {
                path: dir.to_string_lossy().to_string(),
                max_depth: max_depth.saturating_sub(depth),
                root_files_only: false,
            });
            return Ok(());
        }
        for child in children {
            *dirs_visited += 1;
            if depth + 1 >= cut_depth || depth + 1 >= max_depth {
                if segments.len() >= max_segments {
                    return Err(("SEGMENT_LIMIT", "目录结构拆分数量超过安全上限，请在更深层目录重新拆分".to_string()));
                }
                segments.push(PlannedSegment {
                    path: child.to_string_lossy().to_string(),
                    max_depth: max_depth.saturating_sub(depth + 1),
                    root_files_only: false,
                });
            } else {
                descend(&child, depth + 1, max_depth, cut_depth, max_segments, max_directories, segments, dirs_visited)?;
            }
        }
        Ok(())
    }

    let root_path = StdPath::new(root);
    let rd = fs::read_dir(root_path).map_err(|_| ("SEGMENT_READ_ERROR", "无法读取完整目录结构，未创建分段".to_string()))?;
    let mut root_children = Vec::new();
    for entry_res in rd {
        let entry = entry_res.map_err(|_| ("SEGMENT_READ_ERROR", "无法读取完整目录结构，未创建分段".to_string()))?;
        let ft = entry.file_type().map_err(|_| ("SEGMENT_READ_ERROR", "无法读取完整目录结构，未创建分段".to_string()))?;
        if ft.is_symlink() {
            return Err(("SEGMENT_LINK", "检测到符号链接，无法证明分段覆盖完整范围；未创建分段".to_string()));
        }
        let name = entry.file_name().to_string_lossy().to_string();
        if ft.is_dir() && !SKIP_DIRS.contains(&name.as_str()) {
            root_children.push(entry.path());
        }
    }
    for child in root_children {
        if dirs_visited >= max_directories {
            return Err(("SEGMENT_LIMIT", "目录结构拆分数量超过安全上限，请在更深层目录重新拆分".to_string()));
        }
        dirs_visited += 1;
        if cut_depth <= 1 || max_depth <= 1 {
            if segments.len() >= max_segments {
                return Err(("SEGMENT_LIMIT", "目录结构拆分数量超过安全上限，请在更深层目录重新拆分".to_string()));
            }
            segments.push(PlannedSegment {
                path: child.to_string_lossy().to_string(),
                max_depth: max_depth.saturating_sub(1),
                root_files_only: false,
            });
        } else {
            descend(&child, 1, max_depth, cut_depth, max_segments, max_directories, &mut segments, &mut dirs_visited)?;
        }
    }
    Ok((segments, dirs_visited))
}

async fn partition_preview(
    State(state): State<AppState>,
    Path(id_raw): Path<String>,
) -> Response {
    let res: Result<(StatusCode, Value), ApiError> = (|| {
        let id = parse_positive_id(&id_raw, "preview id")?;
        let conn = state.db.conn()?;
        let preview = get_preview_raw(&conn, id)?
            .ok_or_else(|| ApiError(AppError::not_found("扫描预览不存在")))?;
        let st = preview.get("state").and_then(|v| v.as_str()).unwrap_or("");
        let truncated = preview.get("truncated").and_then(|v| v.as_i64()).unwrap_or(0);
        if st != "partial" || truncated != 1 {
            return Err(ApiError(AppError::new(
                "PREVIEW_NOT_PARTITIONABLE",
                "只能拆分因达到文件上限而不完整的预览",
                409,
            )));
        }
        let previous = preview.get("scan").cloned().unwrap_or_else(|| json!({}));
        if previous.pointer("/partition/rootFilesOnly").and_then(|v| v.as_bool()) == Some(true) {
            return Err(ApiError(AppError::new(
                "FLAT_SEGMENT_LIMIT",
                "此分段是超过单段上限的平铺文件集合；请按子目录整理，或提高扫描上限",
                409,
            )));
        }
        let deep = preview.get("deep").and_then(|v| v.as_i64()).unwrap_or(0) != 0;
        let max_depth = previous
            .pointer("/partition/maxDepth")
            .and_then(|v| v.as_u64())
            .map(|n| n as usize)
            .unwrap_or(if deep { 10 } else { 6 });
        let preview_path = preview.get("path").and_then(|v| v.as_str()).unwrap_or("");
        let root_id = preview.get("root_id").and_then(|v| v.as_i64());

        let (planned, dirs_visited) = plan_scan_segments(preview_path, max_depth).map_err(|(code, msg)| {
            let status = if code == "SEGMENT_LIMIT" { 413 } else { 409 };
            ApiError(AppError::new(code, msg, status))
        })?;
        if planned.len() < 2 {
            return Err(ApiError(AppError::new(
                "FLAT_SEGMENT_LIMIT",
                "此目录没有可拆分的子目录，直接文件数超过单段上限",
                409,
            )));
        }

        let tx = conn.unchecked_transaction()?;
        let mut stmt = tx.prepare(
            "SELECT id, path_norm FROM scan_previews WHERE state IN ('scanning','ready','partial','applying')",
        )?;
        let active_rows: Vec<(i64, String)> = stmt
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .filter_map(|r| r.ok())
            .collect();
        drop(stmt);

        for seg in &planned {
            let seg_norm = normalize_path(&seg.path);
            if let Some((cid, _)) = active_rows.iter().find(|(aid, anorm)| {
                *aid != id && (is_sub_path(&seg_norm, anorm) || is_sub_path(anorm, &seg_norm))
            }) {
                return Err(ApiError(
                    AppError::new(
                        "SEGMENT_PREVIEW_CONFLICT",
                        format!("路径与活动预览 #{cid} 重叠：{}；请先完成或删除该预览", seg.path),
                        409,
                    )
                    .with_details(json!({ "previewId": cid })),
                ));
            }
        }

        let mut updated_prev = if previous.is_object() { previous } else { json!({}) };
        updated_prev["partitionSession"] = json!({
            "id": id,
            "state": "partitioned",
            "segmentCount": planned.len(),
        });
        tx.execute(
            "UPDATE scan_previews SET state='expired', finished_at=?1, scan_json=?2 WHERE id=?3",
            params![now_iso(), updated_prev.to_string(), id],
        )?;

        let mut segments_out = Vec::with_capacity(planned.len());
        let total = planned.len();
        for (idx, seg) in planned.into_iter().enumerate() {
            let seg_deep = if seg.root_files_only { deep } else { seg.max_depth > 6 };
            let (child, _) = create_scan_preview_row(&tx, root_id, &seg.path, seg_deep, false)?;
            let child_id = child.get("id").and_then(|v| v.as_i64()).unwrap_or(0);
            let partition = json!({
                "sessionId": id,
                "sourcePreviewId": id,
                "index": idx + 1,
                "total": total,
                "maxDepth": seg.max_depth,
                "rootFilesOnly": seg.root_files_only,
            });
            tx.execute(
                "UPDATE scan_previews SET scan_json=?1 WHERE id=?2",
                params![json!({ "partition": partition }).to_string(), child_id],
            )?;
            let job_payload = json!({
                "mode": "preview",
                "previewId": child_id,
                "path": seg.path,
                "rootId": root_id,
                "deep": seg_deep,
                "strategy": "full",
                "partition": partition,
            });
            let job = create_job(&tx, "scan", None, Some(&job_payload), 3)?;
            segments_out.push(json!({
                "previewId": child_id,
                "jobId": job["id"],
                "path": seg.path,
                "maxDepth": seg.max_depth,
                "rootFilesOnly": seg.root_files_only,
            }));
        }
        tx.commit()?;
        Ok((
            StatusCode::ACCEPTED,
            json!({
                "sourcePreviewId": id,
                "directoriesVisited": dirs_visited,
                "segments": segments_out,
            }),
        ))
    })();

    match res {
        Ok((status, payload)) => (status, Json(payload)).into_response(),
        Err(e) => e.into_response(),
    }
}

#[derive(Deserialize)]
struct ListPreviewsQuery {
    limit: Option<i64>,
}

async fn list_previews(
    State(state): State<AppState>,
    Query(q): Query<ListPreviewsQuery>,
) -> ApiResult<Json<Value>> {
    let conn = state.db.conn()?;
    expire_scan_previews(&conn);
    let lim = q.limit.unwrap_or(50).clamp(1, 200);
    let sql = format!("SELECT {PREVIEW_SELECT_COLS} FROM scan_previews ORDER BY id DESC LIMIT ?1");
    let mut stmt = conn.prepare(&sql)?;
    let raws: Vec<Value> = stmt
        .query_map([lim], preview_row_to_json)?
        .filter_map(|r| r.ok())
        .collect();
    let mut previews = Vec::with_capacity(raws.len());
    for p in raws {
        previews.push(preview_view(&conn, p)?);
    }
    Ok(Json(json!({ "previews": previews })))
}

async fn get_preview(
    State(state): State<AppState>,
    Path(id_raw): Path<String>,
) -> ApiResult<Json<Value>> {
    let id = parse_positive_id(&id_raw, "preview id")?;
    let conn = state.db.conn()?;
    let p = get_preview_raw(&conn, id)?.ok_or_else(|| ApiError(AppError::not_found("预览不存在")))?;
    let preview = preview_view(&conn, p)?;
    let mut applies_stmt = conn.prepare(
        "SELECT id, preview_id, job_id, idempotency_key, state, requested, applied, failed, stale, skipped, detail_json, created_at, finished_at \
         FROM scan_apply_runs WHERE preview_id = ?1 ORDER BY id DESC LIMIT 20",
    )?;
    let applies: Vec<Value> = applies_stmt
        .query_map([id], |r| {
            Ok(json!({
                "id": r.get::<_, i64>(0)?,
                "preview_id": r.get::<_, i64>(1)?,
                "job_id": r.get::<_, Option<i64>>(2)?,
                "idempotency_key": r.get::<_, Option<String>>(3)?,
                "state": r.get::<_, String>(4)?,
                "requested": r.get::<_, i64>(5)?,
                "applied": r.get::<_, i64>(6)?,
                "failed": r.get::<_, i64>(7)?,
                "stale": r.get::<_, i64>(8)?,
                "skipped": r.get::<_, i64>(9)?,
                "detail_json": r.get::<_, Option<String>>(10)?,
                "created_at": r.get::<_, String>(11)?,
                "finished_at": r.get::<_, Option<String>>(12)?,
            }))
        })?
        .filter_map(|r| r.ok())
        .collect();
    let mut err_stmt = conn.prepare(
        "SELECT id, preview_id, at, stage, path, code, message FROM scan_preview_errors WHERE preview_id = ?1 ORDER BY id LIMIT 100",
    )?;
    let errors: Vec<Value> = err_stmt
        .query_map([id], |r| {
            Ok(json!({
                "id": r.get::<_, i64>(0)?,
                "preview_id": r.get::<_, i64>(1)?,
                "at": r.get::<_, String>(2)?,
                "stage": r.get::<_, String>(3)?,
                "path": r.get::<_, Option<String>>(4)?,
                "code": r.get::<_, Option<String>>(5)?,
                "message": r.get::<_, Option<String>>(6)?,
            }))
        })?
        .filter_map(|r| r.ok())
        .collect();
    Ok(Json(json!({
        "preview": preview,
        "applies": applies,
        "errors": errors,
    })))
}

#[derive(Deserialize)]
struct PreviewItemsQuery {
    cursor: Option<i64>,
    limit: Option<i64>,
    change: Option<String>,
}

async fn list_preview_items(
    State(state): State<AppState>,
    Path(id_raw): Path<String>,
    Query(q): Query<PreviewItemsQuery>,
) -> ApiResult<Json<Value>> {
    let id = parse_positive_id(&id_raw, "preview id")?;
    let conn = state.db.conn()?;
    let p = get_preview_raw(&conn, id)?.ok_or_else(|| ApiError(AppError::not_found("预览不存在")))?;
    let p_state = p.get("state").cloned().unwrap_or(Value::Null);

    let limit = q.limit.unwrap_or(100).clamp(1, 500);
    let mut conds = vec!["preview_id = ?".to_string()];
    let mut vals: Vec<rusqlite::types::Value> = vec![rusqlite::types::Value::Integer(id)];
    if let Some(ch) = q.change.filter(|s| !s.trim().is_empty()) {
        if ch == "ownership" || ch == "ownership_review" {
            conds.push("json_extract(detail_json,'$.ownership') IS NOT NULL".to_string());
            if ch == "ownership_review" {
                conds.push(format!("applied=0 AND decision<>'skip' AND {SCAN_OWNER_PENDING_SQL}"));
            }
        } else {
            let changes: Vec<String> = if ch == "changes" {
                vec!["new".to_string(), "changed".to_string()]
            } else {
                ch.split(',').filter(|s| !s.is_empty()).map(|s| s.to_string()).collect()
            };
            if !changes.is_empty() {
                let ph = std::iter::repeat("?").take(changes.len()).collect::<Vec<_>>().join(",");
                conds.push(format!("change IN ({ph})"));
                for c in changes {
                    vals.push(rusqlite::types::Value::Text(c));
                }
            }
        }
    }
    if let Some(cur) = q.cursor.filter(|c| *c > 0) {
        conds.push("id > ?".to_string());
        vals.push(rusqlite::types::Value::Integer(cur));
    }
    vals.push(rusqlite::types::Value::Integer(limit + 1));
    let sql = format!(
        "SELECT id, preview_id, item_key, path, path_norm, change, size, mtime, prev_size, prev_mtime, \
         asset_id, item_id, container, kind, decision, applied, error, detail_json, created_at \
         FROM scan_preview_items WHERE {} ORDER BY id LIMIT ?",
        conds.join(" AND ")
    );
    let mut stmt = conn.prepare(&sql)?;
    let params_refs: Vec<&dyn rusqlite::ToSql> = vals.iter().map(|v| v as &dyn rusqlite::ToSql).collect();
    let mut items: Vec<Value> = stmt
        .query_map(params_refs.as_slice(), |r| {
            Ok(json!({
                "id": r.get::<_, i64>(0)?,
                "preview_id": r.get::<_, i64>(1)?,
                "item_key": r.get::<_, String>(2)?,
                "path": r.get::<_, String>(3)?,
                "path_norm": r.get::<_, String>(4)?,
                "change": r.get::<_, String>(5)?,
                "size": r.get::<_, Option<i64>>(6)?,
                "mtime": r.get::<_, Option<String>>(7)?,
                "prev_size": r.get::<_, Option<i64>>(8)?,
                "prev_mtime": r.get::<_, Option<String>>(9)?,
                "asset_id": r.get::<_, Option<i64>>(10)?,
                "item_id": r.get::<_, Option<i64>>(11)?,
                "container": r.get::<_, Option<String>>(12)?,
                "kind": r.get::<_, Option<String>>(13)?,
                "decision": r.get::<_, String>(14)?,
                "applied": r.get::<_, i64>(15)?,
                "error": r.get::<_, Option<String>>(16)?,
                "detail_json": r.get::<_, Option<String>>(17)?,
                "created_at": r.get::<_, String>(18)?,
            }))
        })?
        .filter_map(|r| r.ok())
        .collect();
    let next_cursor = if items.len() > limit as usize {
        items.truncate(limit as usize);
        items.last().and_then(|v| v.get("id")).and_then(|v| v.as_i64())
    } else {
        None
    };

    let mut counts_stmt = conn.prepare(
        "SELECT change, COUNT(*) FROM scan_preview_items WHERE preview_id = ?1 GROUP BY change",
    )?;
    let mut counts = serde_json::Map::new();
    let mut crows = counts_stmt.query([id])?;
    while let Some(r) = crows.next()? {
        counts.insert(r.get::<_, String>(0)?, json!(r.get::<_, i64>(1)?));
    }

    Ok(Json(json!({
        "previewId": id,
        "state": p_state,
        "items": items,
        "nextCursor": next_cursor,
        "counts": counts,
        "itemCounts": scan_preview_item_counts(&conn, id)?,
    })))
}

async fn save_ownership(
    State(state): State<AppState>,
    Path(id_raw): Path<String>,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    let id = parse_positive_id(&id_raw, "preview id")?;
    let keys_arr = body
        .get("keys")
        .and_then(|v| v.as_array())
        .ok_or_else(|| ApiError(AppError::invalid("请选择本次要核对归属的文件")))?;
    if keys_arr.is_empty() || keys_arr.len() > 500 {
        return Err(ApiError(AppError::invalid("请选择本次要核对归属的文件")));
    }
    let mut keys = Vec::new();
    let mut seen = HashSet::new();
    for k in keys_arr {
        let Some(s) = k.as_str() else {
            return Err(ApiError(AppError::invalid("请选择本次要核对归属的文件")));
        };
        if s.is_empty() || s.len() > 32768 {
            return Err(ApiError(AppError::invalid("请选择本次要核对归属的文件")));
        }
        if seen.insert(s.to_string()) {
            keys.push(s.to_string());
        }
    }
    let action = body.get("action").and_then(|v| v.as_str()).unwrap_or("");
    let title = body.get("title").and_then(|v| v.as_str()).map(|s| s.trim().to_string());
    if let Some(ref t) = title {
        if t.chars().count() > 300 || t.contains('\0') {
            return Err(ApiError(AppError::invalid("商品名称最多 300 个字符")));
        }
    }

    let conn = state.db.conn()?;
    let p = get_preview_raw(&conn, id)?.ok_or_else(|| ApiError(AppError::not_found("扫描预览不存在")))?;
    let p_state = p.get("state").and_then(|v| v.as_str()).unwrap_or("");
    if !can_edit_scan_preview(&conn, id, p_state) {
        return Err(ApiError(AppError::conflict("此预览当前不可编辑")));
    }

    let local_target = |key: &str, t: &str| -> Value {
        json!({
            "kind": "local",
            "key": format!("scan-preview-{id}-{}", sha256_text(key)),
            "title": t,
        })
    };
    let existing_target = |conn: &Connection, iid: i64| -> ApiResult<Value> {
        let row: Option<(i64, String, String, String, Option<String>)> = conn
            .query_row(
                "SELECT id, title, status, source_site, source_item_id FROM items WHERE id = ?1",
                [iid],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
            )
            .optional()?;
        let Some((rid, rtitle, rstatus, rsite, rsid)) = row else {
            return Err(ApiError(AppError::conflict("目标条目已变化，请重新选择")));
        };
        if rstatus == "trashed" {
            return Err(ApiError(AppError::conflict("目标条目已变化，请重新选择")));
        }
        Ok(json!({
            "kind": "existing",
            "itemId": rid,
            "title": rtitle,
            "boothId": if rsite == "booth" { rsid } else { None },
        }))
    };

    let tx = conn.unchecked_transaction()?;
    let fixed_target: Option<Value> = match action {
        "confirm" | "separate" => None,
        "merge" => {
            let t = title.as_deref().filter(|s| !s.is_empty()).ok_or_else(|| {
                ApiError(AppError::invalid("请输入合并后的商品名称"))
            })?;
            let mut sorted = keys.clone();
            sorted.sort();
            let merge_key = format!("merge:{}", serde_json::to_string(&sorted).unwrap_or_default());
            Some(local_target(&merge_key, t))
        }
        "existing" => {
            let iid = body.get("itemId").and_then(|v| v.as_i64()).filter(|n| *n > 0)
                .ok_or_else(|| ApiError(AppError::invalid("选择有效的归属操作与目标")))?;
            Some(existing_target(&tx, iid)?)
        }
        "booth" => {
            let reference = body.get("reference").and_then(|v| v.as_str()).filter(|s| s.len() < 1000)
                .ok_or_else(|| ApiError(AppError::invalid("选择有效的归属操作与目标")))?;
            let parsed = parse_booth_url(reference)
                .ok_or_else(|| ApiError(AppError::invalid("请输入 BOOTH 商品链接或商品号")))?;
            let row: Option<(i64, String)> = tx
                .query_row(
                    "SELECT id, status FROM items WHERE source_site='booth' AND source_item_id=?1 LIMIT 1",
                    [&parsed.item_id],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()?;
            if let Some((rid, rstatus)) = row {
                if rstatus != "trashed" {
                    Some(existing_target(&tx, rid)?)
                } else {
                    let t = title.clone().filter(|s| !s.is_empty()).unwrap_or_else(|| format!("BOOTH #{}", parsed.item_id));
                    Some(json!({ "kind": "booth", "boothId": parsed.item_id, "title": t }))
                }
            } else {
                let t = title.clone().filter(|s| !s.is_empty()).unwrap_or_else(|| format!("BOOTH #{}", parsed.item_id));
                Some(json!({ "kind": "booth", "boothId": parsed.item_id, "title": t }))
            }
        }
        _ => return Err(ApiError(AppError::invalid("选择有效的归属操作与目标"))),
    };

    for key in &keys {
        let row: Option<(i64, String, Option<String>)> = tx
            .query_row(
                "SELECT id, path, detail_json FROM scan_preview_items \
                 WHERE preview_id=?1 AND item_key=?2 AND applied=0 AND change IN ('new','duplicate_suspected')",
                params![id, key],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?;
        let Some((row_id, row_path, detail_raw)) = row else {
            return Err(ApiError(AppError::conflict("选中的文件已变化，请刷新扫描预览")));
        };
        let ownership = detail_raw
            .as_deref()
            .and_then(|s| serde_json::from_str::<Value>(s).ok())
            .and_then(|v| v.get("ownership").cloned());
        let editable = ownership
            .as_ref()
            .and_then(|o| o.get("editable"))
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        if !editable {
            return Err(ApiError(AppError::conflict("选中的文件已变化，请刷新扫描预览")));
        }
        let chosen = if let Some(ref ft) = fixed_target {
            ft.clone()
        } else if action == "separate" {
            local_target(&format!("separate:{key}"), &stem_str(&row_path))
        } else {
            ownership
                .as_ref()
                .and_then(|o| o.get("proposed"))
                .cloned()
                .unwrap_or(Value::Null)
        };
        tx.execute(
            "UPDATE scan_preview_items SET detail_json=json_set(detail_json,'$.ownership.confirmed',json(?1)) WHERE id=?2",
            params![chosen.to_string(), row_id],
        )?;
    }
    tx.commit()?;
    Ok(Json(json!({
        "updated": keys.len(),
        "itemCounts": scan_preview_item_counts(&conn, id)?,
    })))
}

#[derive(Deserialize)]
struct EvidenceQuery {
    key: Option<String>,
}

async fn ownership_evidence(
    State(state): State<AppState>,
    Path(id_raw): Path<String>,
    Query(q): Query<EvidenceQuery>,
) -> ApiResult<Json<Value>> {
    let id = parse_positive_id(&id_raw, "preview id")?;
    let key = q.key.filter(|s| !s.is_empty())
        .ok_or_else(|| ApiError(AppError::invalid("需要扫描文件键")))?;
    let conn = state.db.conn()?;
    let row: Option<(String, Option<i64>, Option<String>, Option<i64>, Option<String>)> = conn
        .query_row(
            "SELECT path, asset_id, container, size, mtime FROM scan_preview_items \
             WHERE preview_id=?1 AND item_key=?2 AND change IN ('new','duplicate_suspected','changed')",
            params![id, key],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
        )
        .optional()?;
    let Some((path, asset_id, _container, expected_size, expected_mtime)) = row else {
        return Err(ApiError(AppError::not_found("扫描文件不存在")));
    };
    let meta = fs::metadata(&path).map_err(|_| ApiError(AppError::conflict("文件已变化，请重新扫描")))?;
    let disk_mtime = meta.modified().ok().map(iso_from_system_time).unwrap_or_default();
    if !meta.is_file()
        || expected_size.map(|s| s != meta.len() as i64).unwrap_or(false)
        || expected_mtime.as_deref().map(|m| m != disk_mtime).unwrap_or(false)
    {
        return Err(ApiError(AppError::conflict("文件已变化，请重新扫描")));
    }
    let entries: Vec<String> = if let Some(aid) = asset_id {
        let mut stmt = conn.prepare(
            "SELECT entry_path FROM archive_entries WHERE asset_id = ?1 AND is_dir = 0 ORDER BY id LIMIT 20",
        )?;
        let list: Vec<String> = stmt
            .query_map([aid], |r| r.get::<_, String>(0))?
            .filter_map(|r| r.ok())
            .collect();
        let mut upkg: Vec<String> = list.iter().filter(|s| s.to_ascii_lowercase().ends_with(".unitypackage")).cloned().collect();
        let rest: Vec<String> = list.into_iter().filter(|s| !s.to_ascii_lowercase().ends_with(".unitypackage")).collect();
        upkg.extend(rest);
        upkg.truncate(6);
        upkg
    } else {
        vec![]
    };
    Ok(Json(json!({ "entries": entries })))
}

async fn update_preview_items(
    State(state): State<AppState>,
    Path(id_raw): Path<String>,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    let id = parse_positive_id(&id_raw, "preview id")?;
    let conn = state.db.conn()?;
    let p = get_preview_raw(&conn, id)?.ok_or_else(|| ApiError(AppError::not_found("预览不存在")))?;
    let p_state = p.get("state").and_then(|v| v.as_str()).unwrap_or("");
    if !can_edit_scan_preview(&conn, id, p_state) {
        return Err(ApiError(AppError::new(
            "PREVIEW_NOT_READY",
            format!("预览当前状态不可修改: {p_state}"),
            409,
        )));
    }
    let decision = match body.get("decision").and_then(|v| v.as_str()) {
        Some("skip") => "skip",
        Some("pending") => "pending",
        _ => "accept",
    };
    let keys: Vec<String> = body
        .get("keys")
        .and_then(|v| v.as_array())
        .map(|arr| arr.iter().filter_map(|v| v.as_str().map(|s| s.to_string())).collect())
        .unwrap_or_default();

    let updated = if keys.is_empty() {
        if let Some(ch) = body.get("change").and_then(|v| v.as_str()) {
            let changes: Vec<&str> = if ch == "changes" {
                vec!["new", "changed"]
            } else {
                ch.split(',').collect()
            };
            set_decisions_by_change(&conn, id, &changes, decision)?
        } else {
            0
        }
    } else {
        set_decisions_by_keys(&conn, id, &keys, decision)?
    };

    Ok(Json(json!({
        "updated": updated,
        "itemCounts": scan_preview_item_counts(&conn, id)?,
    })))
}

fn set_decisions_by_keys(conn: &Connection, preview_id: i64, keys: &[String], decision: &str) -> ApiResult<usize> {
    if keys.is_empty() {
        return Ok(0);
    }
    let guard = if decision == "accept" {
        format!(" AND NOT ({SCAN_OWNER_PENDING_SQL})")
    } else {
        String::new()
    };
    let sql = format!("UPDATE scan_preview_items SET decision=?1 WHERE preview_id=?2 AND item_key=?3 AND applied=0{guard}");
    let tx = conn.unchecked_transaction()?;
    let mut n = 0usize;
    for k in keys {
        n += tx.execute(&sql, params![decision, preview_id, k])?;
    }
    tx.commit()?;
    Ok(n)
}

fn set_decisions_by_change(conn: &Connection, preview_id: i64, changes: &[&str], decision: &str) -> ApiResult<usize> {
    let valid_changes: Vec<&str> = changes
        .iter()
        .copied()
        .filter(|c| {
            matches!(
                *c,
                "new" | "unchanged" | "changed" | "missing" | "duplicate_suspected" | "unreadable" | "error"
            )
        })
        .collect();
    if valid_changes.is_empty() {
        return Ok(0);
    }
    let ph = std::iter::repeat("?").take(valid_changes.len()).collect::<Vec<_>>().join(",");
    let guard = if decision == "accept" {
        format!(" AND NOT ({SCAN_OWNER_PENDING_SQL})")
    } else {
        String::new()
    };
    let sql = format!(
        "UPDATE scan_preview_items SET decision=? WHERE preview_id=? AND applied=0 AND change IN ({ph}){guard}"
    );
    let mut vals: Vec<rusqlite::types::Value> = vec![
        rusqlite::types::Value::Text(decision.to_string()),
        rusqlite::types::Value::Integer(preview_id),
    ];
    for c in valid_changes {
        vals.push(rusqlite::types::Value::Text(c.to_string()));
    }
    let params_refs: Vec<&dyn rusqlite::ToSql> = vals.iter().map(|v| v as &dyn rusqlite::ToSql).collect();
    Ok(conn.execute(&sql, params_refs.as_slice())?)
}

struct ApplyPlan {
    files: Vec<String>,
    missing_ids: Vec<Value>,
    items: Vec<Value>,
    stale: Vec<(i64, String)>,
    requested: usize,
}

fn build_apply_plan(conn: &Connection, preview_id: i64, retry_failed_only: bool) -> ApiResult<ApplyPlan> {
    let sql = if retry_failed_only {
        "SELECT id, path, path_norm, change, size, mtime, asset_id, detail_json \
         FROM scan_preview_items \
         WHERE preview_id=?1 AND decision='accept' AND applied=0 \
           AND change IN ('new','changed','duplicate_suspected','missing') \
           AND error IS NOT NULL AND error NOT LIKE 'stale:%' ORDER BY id"
    } else {
        "SELECT id, path, path_norm, change, size, mtime, asset_id, detail_json \
         FROM scan_preview_items \
         WHERE preview_id=?1 AND decision='accept' AND applied=0 \
           AND change IN ('new','changed','duplicate_suspected','missing') ORDER BY id"
    };
    let mut stmt = conn.prepare(sql)?;
    let rows: Vec<(i64, String, String, String, Option<i64>, Option<String>, Option<i64>, Option<String>)> = stmt
        .query_map([preview_id], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?, r.get(7)?))
        })?
        .filter_map(|r| r.ok())
        .collect();
    let requested = rows.len();
    let mut plan = ApplyPlan {
        files: Vec::new(),
        missing_ids: Vec::new(),
        items: Vec::new(),
        stale: Vec::new(),
        requested,
    };

    for (rid, path, path_norm, change, size_opt, mtime_opt, asset_id_opt, detail_raw) in rows {
        if change == "missing" {
            if StdPath::new(&path).is_file() {
                plan.stale.push((rid, "文件又出现了（预览已过期）".to_string()));
                continue;
            }
            if let Some(aid) = asset_id_opt {
                let asset: Option<(String, String)> = conn
                    .query_row("SELECT status, path FROM assets WHERE id=?1", [aid], |r| {
                        Ok((r.get(0)?, r.get(1)?))
                    })
                    .optional()?;
                let valid = asset
                    .map(|(st, ap)| st == "present" && normalize_path(&ap) == normalize_path(&path_norm))
                    .unwrap_or(false);
                if !valid {
                    plan.stale.push((rid, "素材路径或状态已变化，预览已过期".to_string()));
                    continue;
                }
                plan.missing_ids.push(json!({ "id": aid, "pathNorm": path_norm }));
                plan.items.push(json!({ "id": rid, "pathNorm": path_norm, "change": change, "assetId": aid }));
            } else {
                plan.items.push(json!({ "id": rid, "pathNorm": path_norm, "change": change }));
            }
            continue;
        }
        let meta = match fs::metadata(&path) {
            Ok(m) if m.is_file() => m,
            _ => {
                plan.stale.push((rid, "文件已不存在".to_string()));
                continue;
            }
        };
        let disk_mtime = meta.modified().ok().map(iso_from_system_time).unwrap_or_default();
        if size_opt.unwrap_or(-1) != meta.len() as i64 || mtime_opt.as_deref().unwrap_or("") != disk_mtime {
            plan.stale.push((rid, "文件已变化（size/mtime 与预览不一致）".to_string()));
            continue;
        }
        let ownership = detail_raw
            .as_deref()
            .and_then(|s| serde_json::from_str::<Value>(s).ok())
            .and_then(|v| v.get("ownership").cloned());
        if let Some(ref o) = ownership {
            let review = o.get("review").and_then(|v| v.as_bool()).unwrap_or(false);
            let confirmed = o.get("confirmed").map(|v| !v.is_null()).unwrap_or(false);
            if review && !confirmed {
                continue;
            }
        }
        plan.files.push(path);
        plan.items.push(json!({
            "id": rid,
            "pathNorm": path_norm,
            "change": change,
            "assetId": asset_id_opt,
            "ownership": ownership.map(|o| {
                let confirmed = o.get("confirmed").filter(|v| !v.is_null()).cloned();
                let target = confirmed.clone().unwrap_or_else(|| o.get("proposed").cloned().unwrap_or(Value::Null));
                json!({
                    "target": target,
                    "size": meta.len(),
                    "mtime": disk_mtime,
                    "confirmed": confirmed.is_some(),
                })
            }),
        }));
    }
    Ok(plan)
}

async fn apply_preview(
    State(state): State<AppState>,
    Path(id_raw): Path<String>,
    body: Option<Json<Value>>,
) -> Response {
    let b = body.map(|Json(v)| v).unwrap_or_else(|| json!({}));
    let res: ApiResult<(StatusCode, Value)> = (|| {
        let id = parse_positive_id(&id_raw, "preview id")?;
        let conn = state.db.conn()?;
        expire_scan_previews(&conn);
        let p = get_preview_raw(&conn, id)?.ok_or_else(|| ApiError(AppError::not_found("预览不存在")))?;
        let idem = b.get("idempotencyKey").and_then(|v| v.as_str()).filter(|s| !s.is_empty());
        if let Some(key) = idem {
            let existing: Option<(i64, Option<i64>)> = conn
                .query_row(
                    "SELECT id, job_id FROM scan_apply_runs WHERE preview_id=?1 AND idempotency_key=?2",
                    params![id, key],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()?;
            if let Some((run_id, jid)) = existing {
                return Ok((
                    StatusCode::OK,
                    json!({ "previewId": id, "applyRunId": run_id, "jobId": jid, "existing": true }),
                ));
            }
        }
        let p_state = p.get("state").and_then(|v| v.as_str()).unwrap_or("");
        if p_state == "applying" {
            return Err(ApiError(AppError::new("PREVIEW_NOT_READY", "该预览正在应用中", 409)));
        }
        if !can_edit_scan_preview(&conn, id, p_state) {
            return Err(ApiError(AppError::new(
                "PREVIEW_NOT_READY",
                format!("预览当前状态不可应用: {p_state}"),
                409,
            )));
        }
        if let Some(exp) = p.get("expires_at").and_then(|v| v.as_str()) {
            if exp < now_iso().as_str() {
                conn.execute(
                    "UPDATE scan_previews SET state='expired', finished_at=?1 WHERE id=?2",
                    params![now_iso(), id],
                )?;
                return Err(ApiError(AppError::new("PREVIEW_EXPIRED", "预览已过期，请重新扫描", 410)));
            }
        }
        if let (Some(req_hash), Some(cur_hash)) = (
            b.get("planHash").and_then(|v| v.as_str()),
            p.get("plan_hash").and_then(|v| v.as_str()),
        ) {
            if req_hash != cur_hash {
                return Err(ApiError(AppError::new(
                    "STALE_PREVIEW",
                    "预览内容已变化（planHash 不一致），请重新扫描",
                    409,
                )));
            }
        }
        let mode = b.get("mode").and_then(|v| v.as_str());
        let item_keys = b.get("itemKeys").and_then(|v| v.as_array());
        if let Some(tok) = b.get("selectionToken").and_then(|v| v.as_str()) {
            let cur_counts = scan_preview_item_counts(&conn, id)?;
            let cur_tok = cur_counts.get("selectionToken").and_then(|v| v.as_str()).unwrap_or("");
            if mode == Some("all") || item_keys.is_some() || tok != cur_tok {
                return Err(ApiError(AppError::new(
                    "STALE_PREVIEW",
                    "已勾选的变化发生变动，请刷新预览后确认",
                    409,
                )));
            }
        }
        if mode == Some("all") {
            set_decisions_by_change(&conn, id, &["new", "changed", "duplicate_suspected", "missing"], "accept")?;
        } else if let Some(arr) = item_keys {
            let keys: Vec<String> = arr.iter().filter_map(|v| v.as_str().map(|s| s.to_string())).collect();
            if !keys.is_empty() {
                set_decisions_by_keys(&conn, id, &keys, "accept")?;
            }
        }

        let plan = build_apply_plan(&conn, id, false)?;
        for (sid, reason) in &plan.stale {
            conn.execute(
                "UPDATE scan_preview_items SET applied=0, error=?1 WHERE id=?2",
                params![format!("stale: {reason}"), sid],
            )?;
        }
        if plan.files.is_empty() && plan.missing_ids.is_empty() {
            return Err(ApiError(
                AppError::invalid("没有可应用的条目（未勾选、或全部因文件变化而过期）")
                    .with_details(json!({ "stale": plan.stale.len() })),
            ));
        }

        conn.execute(
            "INSERT INTO scan_apply_runs(preview_id, job_id, idempotency_key, state, requested, created_at) \
             VALUES (?1, NULL, ?2, 'running', ?3, ?4)",
            params![id, idem, plan.requested as i64, now_iso()],
        )?;
        let run_id = conn.last_insert_rowid();
        let job_payload = json!({
            "mode": "apply",
            "previewId": id,
            "applyRunId": run_id,
            "path": p.get("path"),
            "rootId": p.get("root_id"),
            "deep": p.get("deep").and_then(|v| v.as_i64()).unwrap_or(0) != 0,
            "files": plan.files,
            "markMissing": plan.missing_ids,
            "applyItems": plan.items,
            "staleCount": plan.stale.len(),
        });
        let job = create_job(&conn, "scan", None, Some(&job_payload), 5)?;
        let jid = job["id"].as_i64().unwrap_or(0);
        conn.execute("UPDATE scan_apply_runs SET job_id=?1 WHERE id=?2", params![jid, run_id])?;
        conn.execute("UPDATE scan_previews SET state='applying', apply_job_id=?1 WHERE id=?2", params![jid, id])?;
        Ok((
            StatusCode::ACCEPTED,
            json!({
                "previewId": id,
                "applyRunId": run_id,
                "jobId": jid,
                "files": plan.files.len(),
                "missing": plan.missing_ids.len(),
                "stale": plan.stale.len(),
                "requested": plan.requested,
            }),
        ))
    })();

    match res {
        Ok((status, payload)) => (status, Json(payload)).into_response(),
        Err(e) => e.into_response(),
    }
}

async fn cancel_preview(
    State(state): State<AppState>,
    Path(id_raw): Path<String>,
) -> ApiResult<Json<Value>> {
    let id = parse_positive_id(&id_raw, "preview id")?;
    let conn = state.db.conn()?;
    expire_scan_previews(&conn);
    let p = get_preview_raw(&conn, id)?.ok_or_else(|| ApiError(AppError::not_found("预览不存在")))?;
    let p_state = p.get("state").and_then(|v| v.as_str()).unwrap_or("");
    if p_state == "applying" {
        return Err(ApiError(AppError::conflict("应用已开始，无法取消（可对失败项重试）")));
    }
    if !matches!(p_state, "ready" | "partial" | "scanning") {
        return Err(ApiError(AppError::conflict(format!("当前状态不可取消: {p_state}"))));
    }
    let active_job_id: Option<i64> = conn
        .query_row(
            &format!(
                "SELECT id FROM jobs WHERE json_extract(payload,'$.previewId')=?1 AND state IN ({ACTIVE_JOB_STATES_SQL}) ORDER BY id DESC LIMIT 1"
            ),
            [id],
            |r| r.get(0),
        )
        .optional()?;
    if let Some(jid) = active_job_id {
        if let Ok(j) = transition_job(&conn, jid, "stop", None) {
            if j.get("state").and_then(|v| v.as_str()) == Some("releasing") {
                let _ = transition_job(&conn, jid, "cancel_apply", None);
            }
        }
    }
    conn.execute(
        "UPDATE scan_previews SET state='cancelled', finished_at=?1 WHERE id=?2 AND state IN ('scanning','ready','partial')",
        params![now_iso(), id],
    )?;
    let updated = get_preview_raw(&conn, id)?
        .ok_or_else(|| ApiError(AppError::not_found("预览不存在")))?;
    Ok(Json(json!({ "preview": preview_view(&conn, updated)? })))
}

async fn retry_preview(
    State(state): State<AppState>,
    Path(id_raw): Path<String>,
) -> Response {
    let res: ApiResult<(StatusCode, Value)> = (|| {
        let id = parse_positive_id(&id_raw, "preview id")?;
        let conn = state.db.conn()?;
        expire_scan_previews(&conn);
        let p = get_preview_raw(&conn, id)?.ok_or_else(|| ApiError(AppError::not_found("预览不存在")))?;
        let p_state = p.get("state").and_then(|v| v.as_str()).unwrap_or("");
        if !matches!(p_state, "ready" | "partial" | "partially_applied" | "failed") {
            return Err(ApiError(AppError::new(
                "PREVIEW_NOT_READY",
                format!("当前状态不可重试: {p_state}"),
                409,
            )));
        }
        let mut stmt = conn.prepare(
            "SELECT item_key FROM scan_preview_items \
             WHERE preview_id=?1 AND applied=0 AND error IS NOT NULL AND error NOT LIKE 'stale:%' \
               AND change IN ('new','changed','duplicate_suspected','missing') ORDER BY id",
        )?;
        let keys: Vec<String> = stmt
            .query_map([id], |r| r.get::<_, String>(0))?
            .filter_map(|r| r.ok())
            .collect();
        if keys.is_empty() {
            return Err(ApiError(AppError::invalid("没有可重试的条目")));
        }
        set_decisions_by_keys(&conn, id, &keys, "accept")?;
        let plan = build_apply_plan(&conn, id, true)?;
        for (sid, reason) in &plan.stale {
            conn.execute(
                "UPDATE scan_preview_items SET applied=0, error=?1 WHERE id=?2",
                params![format!("stale: {reason}"), sid],
            )?;
        }
        if plan.files.is_empty() && plan.missing_ids.is_empty() {
            return Err(ApiError(AppError::invalid("可重试的条目都已过期（文件变化），请重新扫描")));
        }
        conn.execute(
            "INSERT INTO scan_apply_runs(preview_id, job_id, idempotency_key, state, requested, created_at) \
             VALUES (?1, NULL, NULL, 'running', ?2, ?3)",
            params![id, plan.requested as i64, now_iso()],
        )?;
        let run_id = conn.last_insert_rowid();
        let job_payload = json!({
            "mode": "apply",
            "previewId": id,
            "applyRunId": run_id,
            "path": p.get("path"),
            "rootId": p.get("root_id"),
            "deep": p.get("deep").and_then(|v| v.as_i64()).unwrap_or(0) != 0,
            "files": plan.files,
            "markMissing": plan.missing_ids,
            "applyItems": plan.items,
            "staleCount": plan.stale.len(),
        });
        let job = create_job(&conn, "scan", None, Some(&job_payload), 5)?;
        let jid = job["id"].as_i64().unwrap_or(0);
        conn.execute("UPDATE scan_apply_runs SET job_id=?1 WHERE id=?2", params![jid, run_id])?;
        conn.execute("UPDATE scan_previews SET state='applying', apply_job_id=?1 WHERE id=?2", params![jid, id])?;
        Ok((
            StatusCode::ACCEPTED,
            json!({
                "previewId": id,
                "applyRunId": run_id,
                "jobId": jid,
                "files": plan.files.len(),
                "missing": plan.missing_ids.len(),
                "stale": plan.stale.len(),
                "requested": plan.requested,
                "retried": plan.items.len(),
            }),
        ))
    })();

    match res {
        Ok((status, payload)) => (status, Json(payload)).into_response(),
        Err(e) => e.into_response(),
    }
}

async fn delete_preview(
    State(state): State<AppState>,
    Path(id_raw): Path<String>,
) -> ApiResult<Json<Value>> {
    let id = parse_positive_id(&id_raw, "preview id")?;
    let conn = state.db.conn()?;
    expire_scan_previews(&conn);
    let p = get_preview_raw(&conn, id)?.ok_or_else(|| ApiError(AppError::not_found("预览不存在")))?;
    let p_state = p.get("state").and_then(|v| v.as_str()).unwrap_or("");
    let apply_job_id = p.get("apply_job_id").and_then(|v| v.as_i64());
    if p_state == "applying" && is_job_active(&conn, apply_job_id) {
        return Err(ApiError(AppError::conflict("应用进行中，不能删除预览")));
    }
    let deleted = conn.execute("DELETE FROM scan_previews WHERE id = ?1", [id])? > 0;
    Ok(Json(json!({ "deleted": deleted })))
}
