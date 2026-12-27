//! Background database maintenance daemon:
//! - Startup & periodic lightweight SQLite `PRAGMA quick_check(1)` + `PRAGMA optimize`
//! - One-time transparent migration of legacy plaintext secrets in `settings` to Windows DPAPI
//! - Opt-in scheduled automatic backups (`auto_backup_interval_days`) with existing retention pruning

use crate::routes::domain_b::backups::{create_backup_blocking, newest_backup_timestamp};
use crate::state::AppState;
use av_core::secret::{dpapi_supported, is_protected_secret, is_sensitive_setting_key, protect_secret};
use av_db::pool::DbPool;
use av_db::repo::now_iso;
use chrono::Utc;
use rusqlite::params;
use serde_json::{json, Value};
use std::path::Path;
use std::time::Duration;
use tokio::sync::watch;

pub fn run_db_quick_check(db: &DbPool) -> Value {
    let checked_at = now_iso();
    let Ok(conn) = db.conn() else {
        return json!({
            "ok": false,
            "result": "failed to acquire DB connection",
            "checkedAt": checked_at,
        });
    };
    let check_res: Result<String, _> =
        conn.query_row("PRAGMA quick_check(1)", [], |r| r.get::<_, String>(0));
    let _ = conn.execute_batch("PRAGMA optimize;");
    match check_res {
        Ok(msg) if msg.eq_ignore_ascii_case("ok") => json!({
            "ok": true,
            "result": "ok",
            "checkedAt": checked_at,
        }),
        Ok(msg) => {
            tracing::warn!("SQLite PRAGMA quick_check reported issue: {msg}");
            json!({
                "ok": false,
                "result": msg,
                "checkedAt": checked_at,
            })
        }
        Err(e) => {
            tracing::warn!("SQLite PRAGMA quick_check failed: {e}");
            json!({
                "ok": false,
                "result": e.to_string(),
                "checkedAt": checked_at,
            })
        }
    }
}

/// Transparently encrypt any legacy plaintext sensitive settings rows with Windows DPAPI.
pub fn migrate_plaintext_secrets_to_dpapi(db: &DbPool) -> usize {
    if !dpapi_supported() {
        return 0;
    }
    let Ok(conn) = db.conn() else {
        return 0;
    };
    let rows: Vec<(String, String)> = {
        let Ok(mut stmt) = conn.prepare("SELECT key, value FROM settings") else {
            return 0;
        };
        let Ok(iter) = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
        else {
            return 0;
        };
        iter.flatten().collect()
    };
    let mut migrated = 0usize;
    for (key, value) in rows {
        if !is_sensitive_setting_key(&key) || value.trim().is_empty() || is_protected_secret(&value) {
            continue;
        }
        let protected = protect_secret(&value);
        if is_protected_secret(&protected)
            && conn
                .execute(
                    "UPDATE settings SET value = ?1 WHERE key = ?2",
                    params![protected, key],
                )
                .is_ok()
        {
            migrated += 1;
        }
    }
    if migrated > 0 {
        tracing::info!("Encrypted {migrated} legacy plaintext secret setting(s) with Windows DPAPI");
    }
    migrated
}

pub fn maybe_run_scheduled_backup(db: &DbPool, data_dir: &Path) -> Option<Value> {
    let interval_days: i64 = av_db::repo::get_setting(db, "auto_backup_interval_days")
        .ok()
        .flatten()
        .and_then(|s| s.trim().parse::<i64>().ok())
        .unwrap_or(0)
        .clamp(0, 90);
    if interval_days <= 0 {
        return None;
    }
    let threshold = chrono::Duration::days(interval_days);
    if let Some(last) = newest_backup_timestamp(data_dir) {
        if Utc::now().signed_duration_since(last) < threshold {
            return None;
        }
    }
    match create_backup_blocking(db, data_dir) {
        Ok(val) => {
            tracing::info!("Scheduled auto-backup created (interval={interval_days}d)");
            Some(val)
        }
        Err(e) => {
            tracing::warn!("Scheduled auto-backup skipped/failed: {}", e.message);
            None
        }
    }
}

pub fn spawn_maintenance_daemon(
    state: AppState,
    mut shutdown_rx: watch::Receiver<bool>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        // Immediate startup quick-check & plaintext secret DPAPI migration.
        let db_init = state.db.clone();
        let health = tokio::task::spawn_blocking(move || {
            let _ = migrate_plaintext_secrets_to_dpapi(&db_init);
            run_db_quick_check(&db_init)
        })
        .await
        .ok();
        if let Some(h) = health {
            if let Ok(mut guard) = state.db_health.lock() {
                *guard = Some(h);
            }
        }

        // Wait briefly after startup before checking scheduled backup so boot stays instant.
        tokio::select! {
            _ = tokio::time::sleep(Duration::from_secs(20)) => {}
            _ = shutdown_rx.changed() => {
                if *shutdown_rx.borrow() { return; }
            }
            _ = state.maintenance_wakeup.notified() => {}
        }

        let run_backup_check = |st: &AppState| {
            let db = st.db.clone();
            let dir = st.data_dir.clone();
            async move {
                let _ = tokio::task::spawn_blocking(move || maybe_run_scheduled_backup(&db, &dir)).await;
            }
        };

        run_backup_check(&state).await;

        let mut tick = tokio::time::interval(Duration::from_secs(6 * 3600));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        tick.tick().await; // consume initial immediate tick

        loop {
            tokio::select! {
                _ = shutdown_rx.changed() => {
                    if *shutdown_rx.borrow() {
                        break;
                    }
                }
                _ = state.maintenance_wakeup.notified() => {
                    run_backup_check(&state).await;
                }
                _ = tick.tick() => {
                    let db = state.db.clone();
                    if let Ok(h) = tokio::task::spawn_blocking(move || run_db_quick_check(&db)).await {
                        if let Ok(mut guard) = state.db_health.lock() {
                            *guard = Some(h);
                        }
                    }
                    run_backup_check(&state).await;
                }
            }
        }
        tracing::info!("maintenance: daemon shut down cleanly");
    })
}
