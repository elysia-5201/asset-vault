use crate::routes::domain_a::ai_enrich::ai_find_booth_for_item_at;
use crate::state::AppState;
use crate::worker::lease::ClaimedJob;
use av_db::repo::now_iso;
use rusqlite::params;
use serde_json::{json, Value};
use tokio::sync::watch;

pub(crate) async fn handle_ai_find_booth_job(
    state: &AppState,
    job: &ClaimedJob,
    shutdown_rx: &watch::Receiver<bool>,
) -> Result<Value, String> {
    let item_id = job
        .payload
        .get("itemId")
        .and_then(|v| v.as_i64())
        .filter(|n| *n > 0)
        .ok_or_else(|| "ai_find_booth 任务缺少有效的 itemId".to_string())?;

    if *shutdown_rx.borrow() {
        return Err("服务正在关闭，任务已暂停".to_string());
    }

    // Skip if item was deleted or already bound to a BOOTH URL
    let should_skip = {
        let conn = state.db.conn().map_err(|e| e.to_string())?;
        let existing: Option<(String, Option<String>)> = conn
            .query_row(
                "SELECT status, source_url FROM items WHERE id = ?1",
                params![item_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .ok();
        match existing {
            None => true,
            Some((st, src)) => st == "trashed" || src.map(|s| !s.trim().is_empty()).unwrap_or(false),
        }
    };
    if should_skip {
        return Ok(json!({ "itemId": item_id, "skipped": true, "candidates": 0 }));
    }

    let result = ai_find_booth_for_item_at(state, item_id, "https://booth.pm")
        .await
        .map_err(|e| e.message)?;

    if *shutdown_rx.borrow() {
        return Err("服务正在关闭，任务已暂停".to_string());
    }

    let count = result.candidates.len();
    if let Some(top) = result.candidates.first() {
        if let Ok(conn) = state.db.conn() {
            let score_pct = if top.score.is_finite() {
                (top.score.clamp(0.0, 1.0) * 100.0).round() as i64
            } else {
                0
            };
            let summary = format!("{} (#{}, {}%) — {}", top.title, top.booth_item_id, score_pct, top.url);
            if let Err(err) = conn.execute(
                "INSERT INTO item_updates(item_id, kind, detail, created_at) VALUES (?1, 'ai_booth_candidate', ?2, ?3)",
                params![item_id, summary, now_iso()],
            ) {
                tracing::warn!(item_id, error = %err, "failed to record ai_booth_candidate item_update");
            }
        }
    }

    Ok(json!({
        "itemId": item_id,
        "queries": result.queries,
        "localSignalIds": result.local_signal_ids,
        "candidates": count,
    }))
}
