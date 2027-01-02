use crate::state::AppState;
use rusqlite::Connection;
use serde_json::Value;
use std::sync::atomic::Ordering;
use std::time::Duration;
use tokio::sync::watch;
use tokio::task::JoinHandle;

pub(crate) mod handlers;
mod lease;
mod search_indexer;

use handlers::import::{handle_check_update_job, handle_import_file_job, handle_import_url_job};
use handlers::scan::{handle_match_avatars_job, handle_scan_job, handle_workbench_scan_job};
use handlers::ai_classify::handle_ai_classify_job;
use handlers::ai_find_booth::handle_ai_find_booth_job;
use handlers::translate::handle_translate_library_job;
use handlers::unity::handle_unity_import_job;
use lease::{
    claim_next_job_for_lane, claim_specific_job, finish_job_done, finish_job_failed,
    recover_expired_leases, recover_orphaned_jobs, renew_job_lease, ClaimedJob, JobLane,
};
use search_indexer::{handle_search_job, run_search_loop};

const JOB_IDLE_MS: u64 = 1000;
const JOB_BUSY_MS: u64 = 100;
const LEASE_RENEW_INTERVAL_SECS: u64 = 180;

/// Spawn the lightweight background worker (FTS5 indexer + Fast/Heavy dual-lane job runners).
/// Each loop runs in its own supervised task so a panic in one lane cannot bring down the others.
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

        let search_task = tokio::spawn(run_search_loop(search_state, search_rx));
        let fast_task = tokio::spawn(run_job_lane(fast_state, fast_rx, JobLane::Fast));
        let heavy_task = tokio::spawn(run_job_lane(heavy_state, heavy_rx, JobLane::Heavy));

        if let Err(e) = search_task.await {
            tracing::error!("AssetVault search indexer task panicked: {e}");
        }
        if let Err(e) = fast_task.await {
            tracing::error!("AssetVault fast job lane task panicked: {e}");
        }
        if let Err(e) = heavy_task.await {
            tracing::error!("AssetVault heavy job lane task panicked: {e}");
        }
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

/// Run a single job inside an isolated task with a background lease-renewal heartbeat
/// so long-running jobs (>10 min) never expire mid-execution and a handler panic is caught cleanly.
async fn execute_job_isolated(
    state: &AppState,
    job: ClaimedJob,
    shutdown_rx: &watch::Receiver<bool>,
) -> Result<Value, String> {
    let db_renew = state.db.clone();
    let job_id = job.id;
    let lease_token = job.lease_token;
    let renew_handle = tokio::spawn(async move {
        let mut interval = tokio::time::interval(Duration::from_secs(LEASE_RENEW_INTERVAL_SECS));
        interval.tick().await; // skip immediate tick
        loop {
            interval.tick().await;
            let db_step = db_renew.clone();
            let ok = tokio::task::spawn_blocking(move || renew_job_lease(&db_step, job_id, lease_token))
                .await
                .unwrap_or(false);
            if !ok {
                break;
            }
        }
    });

    let exec_state = state.clone();
    let exec_rx = shutdown_rx.clone();
    let exec_res = tokio::spawn(async move { execute_job(&exec_state, &job, &exec_rx).await }).await;
    renew_handle.abort();

    match exec_res {
        Ok(outcome) => outcome,
        Err(join_err) => Err(format!("job panicked: {join_err}")),
    }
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
        let outcome = execute_job_isolated(&state, job, &shutdown_rx).await;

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
    let job_kind = job.kind.clone();
    let (_tx, rx) = watch::channel(false);
    let outcome = execute_job_isolated(state, job, &rx).await;
    let db_done = state.db.clone();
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
        "ai_classify" => handle_ai_classify_job(state, job, shutdown_rx).await,
        "ai_find_booth" => handle_ai_find_booth_job(state, job, shutdown_rx).await,
        other => Err(format!("unhandled job kind: {other}")),
    }
}

fn mark_search_dirty(conn: &Connection, item_id: i64) {
    let _ = conn.execute(
        "INSERT INTO search_dirty(item_id, failures, error, refresh_only) \
         VALUES (?1, 0, NULL, 0) \
         ON CONFLICT(item_id) DO UPDATE SET failures = 0, error = NULL, refresh_only = 0",
        [item_id],
    );
}
