use av_db::repo::now_iso;
use rusqlite::{params, OptionalExtension};
use serde_json::Value;

const WORKER_HOLDER: &str = "rust-worker";
const LEASE_DURATION_MINUTES: i64 = 10;

/// Only genuinely fast, lightweight jobs belong in the Fast lane so heavy
/// indexing, avatar matching, or multi-minute LLM translation jobs cannot starve them.
const FAST_JOB_KINDS: &[&str] = &["import_url", "check_update"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum JobLane {
    Fast,
    Heavy,
}

#[derive(Clone)]
pub(super) struct ClaimedJob {
    pub(super) id: i64,
    pub(super) kind: String,
    pub(super) item_id: Option<i64>,
    pub(super) payload: Value,
    pub(super) lease_token: i64,
}

fn next_lease_until_iso() -> String {
    (chrono::Utc::now() + chrono::Duration::minutes(LEASE_DURATION_MINUTES))
        .to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

pub(super) fn recover_orphaned_jobs(db: &av_db::pool::DbPool) {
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

pub(super) fn recover_expired_leases(db: &av_db::pool::DbPool) -> usize {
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

pub(super) fn renew_job_lease(db: &av_db::pool::DbPool, job_id: i64, lease_token: i64) -> bool {
    let Ok(conn) = db.conn() else { return false };
    let t = now_iso();
    let lease_until = next_lease_until_iso();
    conn.execute(
        "UPDATE jobs SET lease_until = ?1, heartbeat_at = ?2 \
         WHERE id = ?3 AND state = 'resolving' AND lease_token = ?4",
        params![lease_until, t, job_id, lease_token],
    )
    .map(|n| n == 1)
    .unwrap_or(false)
}

pub(super) fn claim_specific_job(db: &av_db::pool::DbPool, target_id: i64) -> Option<ClaimedJob> {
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
    let lease_until = next_lease_until_iso();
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

pub(super) fn claim_next_job_for_lane(db: &av_db::pool::DbPool, lane: JobLane) -> Option<ClaimedJob> {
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
    let lease_until = next_lease_until_iso();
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

pub(super) fn finish_job_done(db: &av_db::pool::DbPool, job_id: i64, lease_token: i64, detail: &Value) {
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

pub(super) fn finish_job_failed(db: &av_db::pool::DbPool, job_id: i64, lease_token: i64, err_msg: &str) {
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
