use crate::routes::domain_a::ai_enrich::{ai_classify_single_item, load_ai_enrich_config};
use crate::state::AppState;
use crate::worker::lease::ClaimedJob;
use av_db::repo::now_iso;
use rusqlite::params;
use serde_json::{json, Value};
use tokio::sync::watch;

pub(crate) async fn handle_ai_classify_job(
    state: &AppState,
    job: &ClaimedJob,
    shutdown_rx: &watch::Receiver<bool>,
) -> Result<Value, String> {
    let payload: Value = job.payload.clone();
    let explicit_ids: Vec<i64> = payload
        .get("itemIds")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|x| x.as_i64().filter(|n| *n > 0))
                .take(500)
                .collect()
        })
        .unwrap_or_default();
    let only_uncat = payload
        .get("onlyUncategorized")
        .and_then(|v| v.as_bool())
        .unwrap_or(true);
    let apply = payload
        .get("apply")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let limit = payload
        .get("limit")
        .and_then(|v| v.as_i64())
        .unwrap_or(100)
        .clamp(1, 500);

    let target_ids: Vec<i64> = {
        let conn = state.db.conn().map_err(|e| e.to_string())?;
        let cfg = load_ai_enrich_config(&conn);
        if !cfg.is_configured() {
            return Err("AI 模型接口未配置".to_string());
        }
        if !explicit_ids.is_empty() {
            explicit_ids.clone()
        } else {
            let sql = if only_uncat {
                "SELECT id FROM items WHERE status <> 'trashed' \
                 AND (cat_id IS NULL OR cat_id = '') \
                 AND (cat_source IS NULL OR cat_source NOT IN ('manual','confirmed')) \
                 ORDER BY id DESC LIMIT ?1"
            } else {
                "SELECT id FROM items WHERE status <> 'trashed' \
                 AND (cat_source IS NULL OR cat_source NOT IN ('manual','confirmed')) \
                 ORDER BY id DESC LIMIT ?1"
            };
            let mut st = conn.prepare(sql).map_err(|e| e.to_string())?;
            let rows = st
                .query_map(params![limit], |r| r.get::<_, i64>(0))
                .map_err(|e| e.to_string())?;
            rows.filter_map(|r| r.ok()).collect()
        }
    };

    let total = target_ids.len();
    let mut done = 0usize;
    let mut suggested = 0usize;
    let mut applied = 0usize;
    let mut skipped = 0usize;
    let mut failed = 0usize;
    let mut consecutive_errors = 0usize;
    let mut last_error = String::new();

    let saved_explicit_ids = if explicit_ids.is_empty() {
        None
    } else {
        Some(target_ids.clone())
    };

    for iid in target_ids {
        if *shutdown_rx.borrow() {
            return Err("服务正在关闭，任务已暂停".to_string());
        }
        if let Ok(conn) = state.db.conn() {
            let cur_state: Option<String> = conn
                .query_row("SELECT state FROM jobs WHERE id = ?1", params![job.id], |r| r.get(0))
                .ok();
            if matches!(cur_state.as_deref(), Some("cancelled") | Some("paused") | Some("failed")) {
                return Err(format!("任务已被中止（当前状态: {}）", cur_state.unwrap_or_default()));
            }
        }
        match ai_classify_single_item(state, iid, apply).await {
            Ok(res) => {
                consecutive_errors = 0;
                if res.applied {
                    applied += 1;
                } else if res.suggested || res.avatars_linked > 0 || res.candidates_added > 0 {
                    suggested += 1;
                } else {
                    skipped += 1;
                }
            }
            Err(e) => {
                failed += 1;
                consecutive_errors += 1;
                last_error = e.message.clone();
            }
        }
        done += 1;
        if let Ok(conn) = state.db.conn() {
            let mut progress = json!({
                "onlyUncategorized": only_uncat,
                "apply": apply,
                "limit": limit,
                "total": total,
                "done": done,
                "suggested": suggested,
                "applied": applied,
                "skipped": skipped,
                "failed": failed,
            });
            if let Some(ref ids) = saved_explicit_ids {
                progress["itemIds"] = json!(ids);
            }
            let _ = conn.execute(
                "UPDATE jobs SET heartbeat_at = ?1, payload = ?2 WHERE id = ?3",
                params![now_iso(), progress.to_string(), job.id],
            );
        }
        if consecutive_errors >= 3 {
            return Err(format!("连续 3 条 AI 分类失败，已中止：{last_error}"));
        }
    }

    Ok(json!({
        "total": total,
        "done": done,
        "suggested": suggested,
        "applied": applied,
        "skipped": skipped,
        "failed": failed,
    }))
}
