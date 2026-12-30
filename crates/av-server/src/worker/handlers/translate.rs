use crate::state::AppState;
use av_db::repo::now_iso;
use rusqlite::params;
use serde_json::{json, Value};
use std::time::Duration;
use tokio::sync::watch;

use crate::worker::lease::ClaimedJob;

pub(in crate::worker) async fn handle_translate_library_job(
    state: &AppState,
    job: &ClaimedJob,
    shutdown_rx: &watch::Receiver<bool>,
) -> Result<Value, String> {
    let force = job.payload.get("force").and_then(|v| v.as_bool()).unwrap_or(false);
    let include_desc = job
        .payload
        .get("includeDescription")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let job_target_lang = job
        .payload
        .get("targetLang")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("auto"))
        .map(|s| av_core::translate::normalize_target_lang(s).to_string());

    let (mut cfg, targets) = {
        let db = state.db.clone();
        tokio::task::spawn_blocking(move || -> Result<_, String> {
            let conn = db.conn().map_err(|e| e.to_string())?;
            let cfg = crate::routes::domain_a::common::load_translate_config(&conn);
            let sql = if force {
                "SELECT id, COALESCE(title,''), COALESCE(description,''), title_zh, description_zh FROM items WHERE status <> 'trashed' ORDER BY id ASC"
            } else {
                "SELECT id, COALESCE(title,''), COALESCE(description,''), title_zh, description_zh FROM items WHERE status <> 'trashed' AND (title_zh IS NULL OR TRIM(title_zh) = '') ORDER BY id ASC"
            };
            let mut stmt = conn.prepare(sql).map_err(|e| e.to_string())?;
            let rows: Vec<(i64, String, String, Option<String>, Option<String>)> = stmt
                .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)))
                .map_err(|e| e.to_string())?
                .filter_map(|r| r.ok())
                .collect();
            Ok((cfg, rows))
        })
        .await
        .map_err(|e| e.to_string())??
    };
    if let Some(lang) = job_target_lang {
        cfg.target_lang = lang;
    }

    let total = targets.len();
    let client = state.booth.client();
    let mut done = 0usize;
    let mut translated = 0usize;
    let mut skipped = 0usize;
    let mut failed = 0usize;
    let mut consecutive_errors = 0usize;

    // Partition into already-Chinese/skipped vs needing title translation.
    let mut to_translate: Vec<(i64, String, String, Option<String>, Option<String>)> = Vec::new();
    let mut direct_updates: Vec<(i64, Option<String>, Option<String>)> = Vec::new();

    for (iid, title, desc, cur_tz, cur_dz) in targets {
        if !title.trim().is_empty()
            && (force || cur_tz.as_deref().map(str::trim).unwrap_or("").is_empty())
        {
            if av_core::translate::needs_translation(&title, &cfg.target_lang) {
                to_translate.push((iid, title, desc, cur_tz, cur_dz));
            } else {
                direct_updates.push((iid, Some(title.trim().to_string()), cur_dz));
                skipped += 1;
                done += 1;
            }
        } else {
            skipped += 1;
            done += 1;
        }
    }

    if !direct_updates.is_empty() {
        let db = state.db.clone();
        let _ = tokio::task::spawn_blocking(move || {
            if let Ok(conn) = db.conn() {
                for (iid, tz, dz) in direct_updates {
                    let _ = conn.execute(
                        "UPDATE items SET title_zh = ?1, description_zh = ?2 WHERE id = ?3",
                        params![tz, dz, iid],
                    );
                    crate::routes::domain_a::common::sync_items_fts(&conn, iid);
                    let _ = crate::routes::domain_a::common::reindex_item_search(&conn, iid);
                }
            }
        })
        .await;
    }

    // Group title translations into URL-safe batches (<= 8 items and <= 420 chars per HTTP call).
    let mut idx = 0usize;
    while idx < to_translate.len() {
        if *shutdown_rx.borrow() {
            break;
        }
        let mut batch_end = idx;
        let mut batch_chars = 0usize;
        while batch_end < to_translate.len() && (batch_end - idx) < 8 {
            let len = to_translate[batch_end].1.chars().count();
            if batch_end > idx && batch_chars + len > 420 {
                break;
            }
            batch_chars += len;
            batch_end += 1;
        }
        let slice = &to_translate[idx..batch_end];
        let batch_titles: Vec<String> = slice.iter().map(|x| x.1.clone()).collect();

        let mut batch_res = av_core::translate::translate_batch(&client, &cfg, &batch_titles).await;
        if let Err(ref e) = batch_res {
            if e.code == "RATE_LIMITED" {
                tokio::time::sleep(Duration::from_millis(1500)).await;
                batch_res = av_core::translate::translate_batch(&client, &cfg, &batch_titles).await;
            }
        }

        let mut updates: Vec<(i64, Option<String>, Option<String>)> = Vec::new();
        match batch_res {
            Ok(zh_list) => {
                consecutive_errors = 0;
                for (row, zh) in slice.iter().zip(zh_list) {
                    let (iid, _, desc, cur_tz, cur_dz) = row;
                    let next_tz = if zh.trim().is_empty() {
                        skipped += 1;
                        cur_tz.clone()
                    } else {
                        translated += 1;
                        Some(zh.trim().to_string())
                    };
                    let mut next_dz = cur_dz.clone();
                    if include_desc
                        && !desc.trim().is_empty()
                        && (force || next_dz.as_deref().map(str::trim).unwrap_or("").is_empty())
                        && av_core::translate::needs_translation(desc, &cfg.target_lang)
                    {
                        if let Ok(dz) = av_core::translate::translate_text(&client, &cfg, desc, true).await {
                            if !dz.trim().is_empty() {
                                next_dz = Some(dz);
                            }
                        }
                    }
                    updates.push((*iid, next_tz, next_dz));
                    done += 1;
                }
            }
            Err(e) => {
                failed += slice.len();
                done += slice.len();
                consecutive_errors += 1;
                tracing::warn!("translate_library batch ({} items) failed: {}", slice.len(), e.message);
                if consecutive_errors >= 3 {
                    return Err(format!(
                        "翻译连续失败（已翻译 {translated}/{total}）：{}",
                        e.message
                    ));
                }
            }
        }

        let db = state.db.clone();
        let job_id = job.id;
        let progress_payload = json!({
            "force": force,
            "includeDescription": include_desc,
            "total": total,
            "done": done,
            "translated": translated,
            "skipped": skipped,
            "failed": failed,
        })
        .to_string();
        let _ = tokio::task::spawn_blocking(move || {
            if let Ok(conn) = db.conn() {
                for (iid, next_tz, next_dz) in updates {
                    let _ = conn.execute(
                        "UPDATE items SET title_zh = ?1, description_zh = ?2 WHERE id = ?3",
                        params![next_tz, next_dz, iid],
                    );
                    crate::routes::domain_a::common::sync_items_fts(&conn, iid);
                    let _ = crate::routes::domain_a::common::reindex_item_search(&conn, iid);
                }
                let _ = conn.execute(
                    "UPDATE jobs SET heartbeat_at = ?1, payload = ?2 WHERE id = ?3",
                    params![now_iso(), progress_payload, job_id],
                );
            }
        })
        .await;

        idx = batch_end;
        if idx < to_translate.len() {
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
    }

    Ok(json!({
        "total": total,
        "done": done,
        "translated": translated,
        "skipped": skipped,
        "failed": failed,
    }))
}
