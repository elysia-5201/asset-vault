use super::common::{get_job_json, get_setting, job_row_to_json, parse_positive_id, set_setting, transition_job, JOB_SELECT_COLS};
use crate::error::{ApiError, ApiResult};
use crate::state::AppState;
use av_core::error::AppError;
use av_db::repo::now_iso;
use axum::extract::{Path, Query, State};
use axum::routing::{get, post};
use axum::{Json, Router};
use rusqlite::{params, OptionalExtension};
use serde::Deserialize;
use serde_json::{json, Map, Value};
use std::sync::atomic::Ordering;

const PIPELINE_STAGES: &[&str] = &[
    "hash",
    "archive",
    "unitypackage",
    "thumbs",
    "meta",
    "categorize",
    "fts",
];

fn default_limits() -> Map<String, Value> {
    let v = json!({
        "hashConcurrency": 2,
        "archiveConcurrency": 1,
        "unityPackageConcurrency": 1,
        "thumbConcurrency": 2,
        "metaConcurrency": 1,
        "categorizeConcurrency": 1,
        "ftsConcurrency": 1,
        "registerBatchSize": 200,
        "maxScanFiles": 20000,
        "scanMaxDepth": 6,
        "scanDeepMaxDepth": 10,
        "hashChunkBytes": 1_048_576,
        "maxHashBytes": 8_589_934_592_i64,
        "maxArchiveBytes": 4_294_967_296_i64,
        "maxArchiveEntries": 20000,
        "maxEntryBytes": 67_108_864,
        "maxTotalReadBytes": 536_870_912,
        "maxNestedDepth": 1,
        "maxNestedBytes": 268_435_456,
        "maxUnityPackageAssets": 20000,
        "maxCompressionRatio": 200,
        "maxImageBytes": 12_582_912,
        "maxImagePixels": 40_000_000,
        "thumbMaxSize": 512,
        "maxThumbsPerAsset": 8,
        "hashTimeoutMs": 600_000,
        "archiveTimeoutMs": 600_000,
        "thumbTimeoutMs": 120_000,
        "taskMaxAttempts": 3,
        "retryBaseMs": 1000,
        "retryMaxMs": 60_000,
        "queueHighWater": 2000,
        "queueLowWater": 500,
        "progressFlushMs": 400,
        "cacheMaxBytes": 2_147_483_648_i64,
        "cacheMaxAgeDays": 30,
        "cacheKeepEntries": 100,
    });
    v.as_object().cloned().unwrap_or_default()
}

fn resolve_limits(raw: Option<&Value>) -> Map<String, Value> {
    let mut out = default_limits();
    let Some(obj) = raw.and_then(|v| v.as_object()) else {
        return out;
    };
    let keys: Vec<String> = out.keys().cloned().collect();
    for key in keys {
        let Some(v) = obj.get(&key).and_then(|x| x.as_f64()) else {
            continue;
        };
        if !v.is_finite() {
            continue;
        }
        let min: i64 = match key.as_str() {
            "taskMaxAttempts" | "maxCompressionRatio" => 1,
            "maxNestedDepth" => 0,
            _ => 1,
        };
        let max: i64 = match key.as_str() {
            "taskMaxAttempts" => 10,
            "maxNestedDepth" => 8,
            "queueHighWater" => 1_000_000,
            _ => i64::MAX / 2,
        };
        let clamped = (v.floor() as i64).clamp(min, max);
        out.insert(key, json!(clamped));
    }
    out
}

fn non_default_limits(limits: &Map<String, Value>) -> Map<String, Value> {
    let defaults = default_limits();
    let mut out = Map::new();
    for (k, v) in limits {
        if defaults.get(k) != Some(v) {
            out.insert(k.clone(), v.clone());
        }
    }
    out
}

fn load_saved_limits(state: &AppState) -> Map<String, Value> {
    let raw = get_setting(&state.db, "pipeline_limits")
        .ok()
        .flatten()
        .and_then(|s| serde_json::from_str::<Value>(&s).ok());
    resolve_limits(raw.as_ref())
}

pub fn router() -> Router<AppState> {
    Router::new()
        // Jobs (9 routes)
        .route("/api/jobs", get(list_jobs))
        .route("/api/jobs/{id}", get(get_job))
        .route("/api/jobs/{id}/events", get(job_events))
        .route("/api/jobs/{id}/pause", post(job_pause))
        .route("/api/jobs/{id}/cancel", post(job_cancel))
        .route("/api/jobs/{id}/retry", post(job_retry))
        .route("/api/jobs/{id}/abandon", post(job_abandon))
        .route("/api/jobs/{id}/resume", post(job_resume))
        .route("/api/jobs/{id}/run", post(job_run))
        // Pipeline (13 routes)
        .route("/api/pipeline", get(pipeline_stats))
        .route("/api/pipeline/tasks", get(pipeline_tasks))
        .route("/api/pipeline/events", get(pipeline_events))
        .route("/api/pipeline/tasks/{id}", get(pipeline_task_detail))
        .route("/api/pipeline/tasks/{id}/retry", post(pipeline_task_retry))
        .route("/api/pipeline/tasks/{id}/cancel", post(pipeline_task_cancel))
        .route("/api/pipeline/assets/{id}/reindex", post(pipeline_asset_reindex))
        .route("/api/pipeline/assets/{id}/boost", post(pipeline_asset_boost))
        .route("/api/pipeline/pause", post(pipeline_pause))
        .route("/api/pipeline/resume", post(pipeline_resume))
        .route("/api/pipeline/gc", post(pipeline_gc))
        .route("/api/pipeline/limits", get(pipeline_get_limits).put(pipeline_put_limits))
}

#[derive(Deserialize)]
struct JobsQuery {
    state: Option<String>,
    limit: Option<i64>,
}

fn list_jobs_rows(conn: &rusqlite::Connection, state_filter: Option<&str>, limit: i64) -> ApiResult<Vec<Value>> {
    let lim = limit.clamp(1, 500);
    if let Some(st) = state_filter.filter(|s| !s.trim().is_empty()) {
        let sql = format!("SELECT {JOB_SELECT_COLS} FROM jobs WHERE state = ?1 ORDER BY priority DESC, id DESC LIMIT ?2");
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt
            .query_map(params![st, lim], job_row_to_json)?
            .filter_map(|r| r.ok())
            .collect();
        Ok(rows)
    } else {
        let sql = format!("SELECT {JOB_SELECT_COLS} FROM jobs ORDER BY id DESC LIMIT ?1");
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt
            .query_map([lim], job_row_to_json)?
            .filter_map(|r| r.ok())
            .collect();
        Ok(rows)
    }
}

async fn list_jobs(State(state): State<AppState>, Query(q): Query<JobsQuery>) -> ApiResult<Json<Value>> {
    let st_filter = q.state.clone();
    let limit = q.limit.unwrap_or(100);
    let jobs = state
        .db_blocking(move |conn| list_jobs_rows(conn, st_filter.as_deref(), limit).map_err(|e| e.0))
        .await?;
    Ok(Json(json!({ "jobs": jobs })))
}

async fn get_job(State(state): State<AppState>, Path(id_raw): Path<String>) -> ApiResult<Json<Value>> {
    let id = parse_positive_id(&id_raw, "job id")?;
    let conn = state.db.conn()?;
    let job = get_job_json(&conn, id)?.ok_or_else(|| ApiError(AppError::not_found("job not found")))?;
    Ok(Json(json!({ "job": job })))
}

async fn job_events(State(state): State<AppState>, Path(id_raw): Path<String>) -> ApiResult<Json<Value>> {
    let id = parse_positive_id(&id_raw, "job id")?;
    let conn = state.db.conn()?;
    let mut stmt = conn.prepare(
        "SELECT id, job_id, at, from_state, to_state, event, detail FROM job_events WHERE job_id = ?1 ORDER BY id",
    )?;
    let events: Vec<Value> = stmt
        .query_map([id], |r| {
            Ok(json!({
                "id": r.get::<_, i64>(0)?,
                "job_id": r.get::<_, i64>(1)?,
                "at": r.get::<_, String>(2)?,
                "from_state": r.get::<_, Option<String>>(3)?,
                "to_state": r.get::<_, String>(4)?,
                "event": r.get::<_, String>(5)?,
                "detail": r.get::<_, Option<String>>(6)?,
            }))
        })?
        .filter_map(|r| r.ok())
        .collect();
    Ok(Json(json!({ "events": events })))
}

async fn job_pause(State(state): State<AppState>, Path(id_raw): Path<String>) -> ApiResult<Json<Value>> {
    let id = parse_positive_id(&id_raw, "job id")?;
    let conn = state.db.conn()?;
    let j = transition_job(&conn, id, "stop", None)?;
    if j.get("state").and_then(|v| v.as_str()) == Some("releasing") {
        let paused = transition_job(&conn, id, "hold", None)?;
        return Ok(Json(paused));
    }
    Ok(Json(j))
}

async fn job_cancel(State(state): State<AppState>, Path(id_raw): Path<String>) -> ApiResult<Json<Value>> {
    let id = parse_positive_id(&id_raw, "job id")?;
    let conn = state.db.conn()?;
    let j = transition_job(&conn, id, "stop", None)?;
    if j.get("state").and_then(|v| v.as_str()) == Some("releasing") {
        let cancelled = transition_job(&conn, id, "cancel_apply", None)?;
        return Ok(Json(cancelled));
    }
    Ok(Json(j))
}

async fn job_retry(State(state): State<AppState>, Path(id_raw): Path<String>) -> ApiResult<Json<Value>> {
    let id = parse_positive_id(&id_raw, "job id")?;
    let conn = state.db.conn()?;
    Ok(Json(transition_job(&conn, id, "retry", None)?))
}

async fn job_abandon(State(state): State<AppState>, Path(id_raw): Path<String>) -> ApiResult<Json<Value>> {
    let id = parse_positive_id(&id_raw, "job id")?;
    let conn = state.db.conn()?;
    Ok(Json(transition_job(&conn, id, "abandon", None)?))
}

async fn job_resume(State(state): State<AppState>, Path(id_raw): Path<String>) -> ApiResult<Json<Value>> {
    let id = parse_positive_id(&id_raw, "job id")?;
    let conn = state.db.conn()?;
    Ok(Json(transition_job(&conn, id, "resume", None)?))
}

async fn job_run(State(state): State<AppState>, Path(id_raw): Path<String>) -> ApiResult<Json<Value>> {
    let id = parse_positive_id(&id_raw, "job id")?;
    let ran = crate::worker::run_job_by_id(&state, id)
        .await
        .map_err(AppError::internal)?;
    let conn = state.db.conn()?;
    let jobs = list_jobs_rows(&conn, None, 10)?;
    Ok(Json(json!({ "processed": if ran { 1 } else { 0 }, "jobs": jobs })))
}

async fn pipeline_stats(State(state): State<AppState>) -> ApiResult<Json<Value>> {
    let limits = load_saved_limits(&state);
    let non_default = non_default_limits(&limits);
    let cache_max_bytes = limits
        .get("cacheMaxBytes")
        .and_then(|v| v.as_i64())
        .unwrap_or(2_147_483_648);
    let paused = state.pipeline_paused.load(Ordering::Relaxed);
    let conn = state.db.conn()?;
    let mut stmt = conn.prepare("SELECT stage, state, COUNT(*) FROM index_tasks GROUP BY stage, state")?;
    let counts: Vec<(String, String, i64)> = stmt
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .filter_map(|r| r.ok())
        .collect();
    let sum_state = |st: &str| -> i64 {
        counts
            .iter()
            .filter(|(_, s, _)| s == st)
            .map(|(_, _, c)| *c)
            .sum()
    };
    let stages: Vec<Value> = PIPELINE_STAGES
        .iter()
        .map(|stage| {
            let at = |st: &str| -> i64 {
                counts
                    .iter()
                    .filter(|(sg, s, _)| sg == stage && s == st)
                    .map(|(_, _, c)| *c)
                    .sum()
            };
            json!({
                "stage": stage,
                "queued": at("queued"),
                "running": at("running"),
                "waitingRetry": at("waiting_retry"),
                "failed": at("failed"),
                "done": at("done"),
                "skipped": at("skipped"),
                "avgMs": Value::Null,
            })
        })
        .collect();

    let (cache_entries, cache_bytes, cache_hits, cache_oldest): (i64, i64, i64, Option<String>) = conn
        .query_row(
            "SELECT COUNT(*), COALESCE(SUM(bytes), 0), COALESCE(SUM(hits), 0), MIN(last_used_at) FROM cache_entries",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .unwrap_or((0, 0, 0, None));
    let hit_rate = if cache_entries > 0 {
        cache_hits as f64 / (cache_entries + cache_hits) as f64
    } else {
        0.0
    };

    Ok(Json(json!({
        "started": false,
        "paused": paused,
        "startedAt": "",
        "running": sum_state("running"),
        "queued": sum_state("queued"),
        "waitingRetry": sum_state("waiting_retry"),
        "failed": sum_state("failed"),
        "done": sum_state("done"),
        "cancelled": sum_state("cancelled"),
        "skipped": sum_state("skipped"),
        "stages": stages,
        "cache": {
            "entries": cache_entries,
            "bytes": cache_bytes,
            "hits": cache_hits,
            "hitRate": hit_rate,
            "maxBytes": cache_max_bytes,
            "oldest": cache_oldest,
        },
        "memory": {
            "rss": 0,
            "heapUsed": 0,
            "heapTotal": 0,
            "external": 0,
        },
        "processed": 0,
        "failures": 0,
        "lastError": Value::Null,
        "limits": limits,
        "nonDefaultLimits": non_default,
    })))
}

#[derive(Deserialize)]
struct TasksQuery {
    state: Option<String>,
    stage: Option<String>,
    #[serde(rename = "assetId")]
    asset_id: Option<i64>,
    limit: Option<i64>,
}

const TASK_SELECT_COLS: &str =
    "t.id, t.asset_id, t.item_id, t.stage, t.state, t.priority, t.attempts, t.max_attempts, \
     t.depends_on, t.fingerprint, t.version_key, t.bytes_done, t.bytes_total, t.items_done, t.items_total, \
     t.error_code, t.error, t.created_at, t.started_at, t.finished_at, t.next_retry_at, \
     t.owner, t.lease_token, t.job_id, a.path, a.size";

fn task_row_to_json(r: &rusqlite::Row<'_>) -> rusqlite::Result<Value> {
    Ok(json!({
        "id": r.get::<_, i64>(0)?,
        "asset_id": r.get::<_, i64>(1)?,
        "item_id": r.get::<_, Option<i64>>(2)?,
        "stage": r.get::<_, String>(3)?,
        "state": r.get::<_, String>(4)?,
        "priority": r.get::<_, i64>(5)?,
        "attempts": r.get::<_, i64>(6)?,
        "max_attempts": r.get::<_, i64>(7)?,
        "depends_on": r.get::<_, Option<i64>>(8)?,
        "fingerprint": r.get::<_, Option<String>>(9)?,
        "version_key": r.get::<_, Option<String>>(10)?,
        "bytes_done": r.get::<_, i64>(11)?,
        "bytes_total": r.get::<_, i64>(12)?,
        "items_done": r.get::<_, i64>(13)?,
        "items_total": r.get::<_, i64>(14)?,
        "error_code": r.get::<_, Option<String>>(15)?,
        "error": r.get::<_, Option<String>>(16)?,
        "created_at": r.get::<_, String>(17)?,
        "started_at": r.get::<_, Option<String>>(18)?,
        "finished_at": r.get::<_, Option<String>>(19)?,
        "next_retry_at": r.get::<_, Option<String>>(20)?,
        "owner": r.get::<_, Option<String>>(21)?,
        "lease_token": r.get::<_, i64>(22)?,
        "job_id": r.get::<_, Option<i64>>(23)?,
        "path": r.get::<_, Option<String>>(24)?,
        "size": r.get::<_, Option<i64>>(25)?,
    }))
}

async fn pipeline_tasks(
    State(state): State<AppState>,
    Query(q): Query<TasksQuery>,
) -> ApiResult<Json<Value>> {
    let conn = state.db.conn()?;
    let mut conds: Vec<String> = Vec::new();
    let mut vals: Vec<rusqlite::types::Value> = Vec::new();
    if let Some(st) = q.state.filter(|s| !s.trim().is_empty()) {
        conds.push("t.state = ?".to_string());
        vals.push(rusqlite::types::Value::Text(st));
    }
    if let Some(sg) = q.stage.filter(|s| !s.trim().is_empty()) {
        conds.push("t.stage = ?".to_string());
        vals.push(rusqlite::types::Value::Text(sg));
    }
    if let Some(aid) = q.asset_id.filter(|id| *id > 0) {
        conds.push("t.asset_id = ?".to_string());
        vals.push(rusqlite::types::Value::Integer(aid));
    }
    let where_sql = if conds.is_empty() {
        String::new()
    } else {
        format!(" WHERE {}", conds.join(" AND "))
    };
    let lim = q.limit.unwrap_or(100).clamp(1, 500);
    vals.push(rusqlite::types::Value::Integer(lim));
    let sql = format!(
        "SELECT {TASK_SELECT_COLS} FROM index_tasks t LEFT JOIN assets a ON a.id = t.asset_id{where_sql} ORDER BY t.id DESC LIMIT ?"
    );
    let mut stmt = conn.prepare(&sql)?;
    let params_refs: Vec<&dyn rusqlite::ToSql> = vals.iter().map(|v| v as &dyn rusqlite::ToSql).collect();
    let tasks: Vec<Value> = stmt
        .query_map(params_refs.as_slice(), task_row_to_json)?
        .filter_map(|r| r.ok())
        .collect();
    Ok(Json(json!({ "tasks": tasks })))
}

#[derive(Deserialize)]
struct EventsQuery {
    limit: Option<i64>,
    after: Option<i64>,
}

async fn pipeline_events(
    State(state): State<AppState>,
    Query(q): Query<EventsQuery>,
) -> ApiResult<Json<Value>> {
    let limit = q.limit.unwrap_or(100).clamp(1, 500);
    let after = q.after.unwrap_or(0).max(0);
    let conn = state.db.conn()?;
    let mut stmt = conn.prepare(
        "SELECT id, at, task_id, asset_id, item_id, stage, event, detail \
         FROM pipeline_events WHERE id > ?1 ORDER BY id DESC LIMIT ?2",
    )?;
    let events: Vec<Value> = stmt
        .query_map(params![after, limit], |r| {
            Ok(json!({
                "id": r.get::<_, i64>(0)?,
                "at": r.get::<_, String>(1)?,
                "task_id": r.get::<_, Option<i64>>(2)?,
                "asset_id": r.get::<_, Option<i64>>(3)?,
                "item_id": r.get::<_, Option<i64>>(4)?,
                "stage": r.get::<_, Option<String>>(5)?,
                "event": r.get::<_, String>(6)?,
                "detail": r.get::<_, Option<String>>(7)?,
            }))
        })?
        .filter_map(|r| r.ok())
        .collect();
    Ok(Json(json!({ "events": events })))
}

async fn pipeline_task_detail(
    State(state): State<AppState>,
    Path(id_raw): Path<String>,
) -> ApiResult<Json<Value>> {
    let id = parse_positive_id(&id_raw, "task id")?;
    let conn = state.db.conn()?;
    let sql = format!(
        "SELECT {TASK_SELECT_COLS} FROM index_tasks t LEFT JOIN assets a ON a.id = t.asset_id WHERE t.id = ?1"
    );
    let task = conn
        .query_row(&sql, [id], task_row_to_json)
        .optional()?
        .ok_or_else(|| ApiError(AppError::not_found("任务不存在")))?;
    let asset_id = task.get("asset_id").and_then(|v| v.as_i64()).unwrap_or(0);
    let asset: Option<Value> = if asset_id > 0 {
        conn.query_row(
            "SELECT id, item_id, kind, container, path, path_norm, root_id, size, mtime, sha256, \
             sha256_state, status, discovered_by, first_seen, last_verified_at, index_state, index_error, indexed_at \
             FROM assets WHERE id = ?1",
            [asset_id],
            |r| {
                Ok(json!({
                    "id": r.get::<_, i64>(0)?,
                    "item_id": r.get::<_, i64>(1)?,
                    "kind": r.get::<_, String>(2)?,
                    "container": r.get::<_, String>(3)?,
                    "path": r.get::<_, String>(4)?,
                    "path_norm": r.get::<_, String>(5)?,
                    "root_id": r.get::<_, i64>(6)?,
                    "size": r.get::<_, i64>(7)?,
                    "mtime": r.get::<_, Option<String>>(8)?,
                    "sha256": r.get::<_, Option<String>>(9)?,
                    "sha256_state": r.get::<_, String>(10)?,
                    "status": r.get::<_, String>(11)?,
                    "discovered_by": r.get::<_, String>(12)?,
                    "first_seen": r.get::<_, String>(13)?,
                    "last_verified_at": r.get::<_, Option<String>>(14)?,
                    "index_state": r.get::<_, String>(15)?,
                    "index_error": r.get::<_, Option<String>>(16)?,
                    "indexed_at": r.get::<_, Option<String>>(17)?,
                }))
            },
        )
        .optional()?
    } else {
        None
    };
    Ok(Json(json!({ "task": task, "asset": asset })))
}

async fn pipeline_task_retry(
    State(state): State<AppState>,
    Path(id_raw): Path<String>,
) -> ApiResult<Json<Value>> {
    let id = parse_positive_id(&id_raw, "task id")?;
    let conn = state.db.conn()?;
    let exists: Option<i64> = conn
        .query_row("SELECT id FROM index_tasks WHERE id = ?1", [id], |r| r.get(0))
        .optional()?;
    if exists.is_none() {
        return Err(ApiError(AppError::not_found("任务不存在")));
    }
    conn.execute(
        "UPDATE index_tasks SET state='queued', attempts=0, error=NULL, error_code=NULL, \
         started_at=NULL, finished_at=NULL, next_retry_at=NULL, owner=NULL \
         WHERE id=?1 AND state IN ('failed','cancelled','waiting_retry')",
        [id],
    )?;
    let sql = format!(
        "SELECT {TASK_SELECT_COLS} FROM index_tasks t LEFT JOIN assets a ON a.id = t.asset_id WHERE t.id = ?1"
    );
    let task = conn.query_row(&sql, [id], task_row_to_json)?;
    Ok(Json(json!({ "task": task })))
}

async fn pipeline_task_cancel(
    State(state): State<AppState>,
    Path(id_raw): Path<String>,
) -> ApiResult<Json<Value>> {
    let id = parse_positive_id(&id_raw, "task id")?;
    let conn = state.db.conn()?;
    let exists: Option<i64> = conn
        .query_row("SELECT id FROM index_tasks WHERE id = ?1", [id], |r| r.get(0))
        .optional()?;
    if exists.is_none() {
        return Err(ApiError(AppError::not_found("任务不存在")));
    }
    conn.execute(
        "UPDATE index_tasks SET state='cancelled', finished_at=?1, owner=NULL \
         WHERE id=?2 AND state IN ('queued','running','waiting_retry')",
        params![now_iso(), id],
    )?;
    let sql = format!(
        "SELECT {TASK_SELECT_COLS} FROM index_tasks t LEFT JOIN assets a ON a.id = t.asset_id WHERE t.id = ?1"
    );
    let task = conn.query_row(&sql, [id], task_row_to_json)?;
    Ok(Json(json!({ "task": task })))
}

async fn pipeline_asset_reindex(
    State(state): State<AppState>,
    Path(id_raw): Path<String>,
    body: Option<Json<Value>>,
) -> ApiResult<Json<Value>> {
    let id = parse_positive_id(&id_raw, "asset id")?;
    let priority = body
        .as_ref()
        .and_then(|Json(v)| v.get("priority"))
        .and_then(|v| v.as_i64())
        .unwrap_or(100);
    let conn = state.db.conn()?;
    let item_id: Option<i64> = conn
        .query_row(
            "SELECT item_id FROM assets WHERE id = ?1 AND status <> 'trashed'",
            [id],
            |r| r.get(0),
        )
        .optional()?;
    let Some(item_id) = item_id else {
        return Err(ApiError(AppError::not_found("资产不存在")));
    };
    let t = now_iso();
    conn.execute(
        "UPDATE assets SET index_state='pending', index_error=NULL WHERE id=?1",
        [id],
    )?;
    let mut queued = 0i64;
    let mut tasks = Vec::new();
    let mut prev_id: Option<i64> = None;
    for stage in PIPELINE_STAGES {
        let existing: Option<i64> = conn
            .query_row(
                "SELECT id FROM index_tasks WHERE asset_id=?1 AND stage=?2 AND state IN ('queued','running','waiting_retry')",
                params![id, stage],
                |r| r.get(0),
            )
            .optional()?;
        if let Some(tid) = existing {
            conn.execute(
                "UPDATE index_tasks SET priority = MAX(priority, ?1) WHERE id = ?2",
                params![priority, tid],
            )?;
            prev_id = Some(tid);
            continue;
        }
        conn.execute(
            "INSERT INTO index_tasks(asset_id, item_id, stage, state, priority, depends_on, created_at) \
             VALUES (?1, ?2, ?3, 'queued', ?4, ?5, ?6)",
            params![id, item_id, stage, priority, prev_id, t],
        )?;
        let tid = conn.last_insert_rowid();
        queued += 1;
        prev_id = Some(tid);
        tasks.push(json!({ "id": tid, "asset_id": id, "stage": stage, "state": "queued", "priority": priority }));
    }
    Ok(Json(json!({ "queued": queued, "assetId": id, "tasks": tasks })))
}

async fn pipeline_asset_boost(
    State(state): State<AppState>,
    Path(id_raw): Path<String>,
    body: Option<Json<Value>>,
) -> ApiResult<Json<Value>> {
    let id = parse_positive_id(&id_raw, "asset id")?;
    let priority = body
        .as_ref()
        .and_then(|Json(v)| v.get("priority"))
        .and_then(|v| v.as_i64())
        .unwrap_or(100);
    let conn = state.db.conn()?;
    let n = conn.execute(
        "UPDATE index_tasks SET priority = MAX(priority, ?1) \
         WHERE asset_id = ?2 AND state IN ('queued','waiting_retry')",
        params![priority, id],
    )?;
    Ok(Json(json!({ "boosted": n })))
}

async fn pipeline_pause(State(state): State<AppState>) -> Json<Value> {
    state.pipeline_paused.store(true, Ordering::Relaxed);
    Json(json!({ "paused": true, "enabled": true }))
}

async fn pipeline_resume(State(state): State<AppState>) -> Json<Value> {
    state.pipeline_paused.store(false, Ordering::Relaxed);
    Json(json!({ "paused": false, "enabled": true }))
}

async fn pipeline_gc(State(state): State<AppState>) -> ApiResult<Json<Value>> {
    let limits = load_saved_limits(&state);
    let max_bytes = limits
        .get("cacheMaxBytes")
        .and_then(|v| v.as_i64())
        .unwrap_or(2_147_483_648);
    let max_age_days = limits
        .get("cacheMaxAgeDays")
        .and_then(|v| v.as_i64())
        .unwrap_or(30);
    let keep_entries = limits
        .get("cacheKeepEntries")
        .and_then(|v| v.as_i64())
        .unwrap_or(100);
    let cutoff = (chrono::Utc::now() - chrono::Duration::days(max_age_days))
        .to_rfc3339_opts(chrono::SecondsFormat::Millis, true);

    let rows: Vec<(String, String, i64, String)> = {
        let conn = state.db.conn()?;
        let mut stmt = conn.prepare(
            "SELECT key, file_path, bytes, last_used_at FROM cache_entries ORDER BY last_used_at DESC",
        )?;
        let out = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
            .filter_map(|r| r.ok())
            .collect();
        out
    };
    let mut total_bytes: i64 = rows.iter().map(|r| r.2).sum();
    let mut removed: i64 = 0;
    let mut freed_bytes: i64 = 0;
    let mut removed_keys: Vec<String> = Vec::new();
    for (idx, (key, file_path, bytes, last_used)) in rows.into_iter().enumerate() {
        if (idx as i64) < keep_entries {
            continue;
        }
        let expired = last_used < cutoff;
        let over_cap = total_bytes > max_bytes;
        if expired || over_cap {
            let _ = tokio::fs::remove_file(&file_path).await;
            removed_keys.push(key);
            total_bytes -= bytes;
            freed_bytes += bytes;
            removed += 1;
        }
    }
    if !removed_keys.is_empty() {
        let conn = state.db.conn()?;
        for key in removed_keys {
            let _ = conn.execute("DELETE FROM cache_entries WHERE key = ?1", [key]);
        }
    }
    Ok(Json(json!({
        "removed": removed,
        "freedBytes": freed_bytes,
        "remainingBytes": total_bytes.max(0),
    })))
}

async fn pipeline_get_limits(State(state): State<AppState>) -> Json<Value> {
    let limits = load_saved_limits(&state);
    let non_default = non_default_limits(&limits);
    Json(json!({
        "limits": limits,
        "nonDefault": non_default,
    }))
}

async fn pipeline_put_limits(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    if !body.is_object() {
        return Err(ApiError(AppError::invalid("需要对象")));
    }
    let resolved = resolve_limits(Some(&body));
    let non_default = non_default_limits(&resolved);
    let serialized = serde_json::to_string(&resolved)
        .map_err(|e| ApiError(AppError::internal(e.to_string())))?;
    set_setting(&state.db, "pipeline_limits", Some(&serialized))?;
    Ok(Json(json!({
        "saved": true,
        "restartRequired": true,
        "limits": resolved,
        "nonDefault": non_default,
    })))
}
