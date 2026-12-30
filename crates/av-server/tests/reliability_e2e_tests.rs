//! Wave 2 automated reliability & recovery E2E test suite.
//! Covers full library migration (nested-path rejection, corruption guard, mtime preservation,
//! verified source deletion), backup/restore + cancel lifecycle, and worker orphan crash recovery.

use av_core::pathnorm::normalize_path;
use av_db::pool::DbPool;
use av_server::routes::domain_b::backups::apply_pending_restore;
use av_server::{start_server, ServerHandle, StartOptions};
use reqwest::Client;
use serde_json::{json, Value};
use std::io::Write;
use std::net::TcpListener;
use std::path::Path;
use std::time::Duration;
use tempfile::TempDir;

fn free_port() -> u16 {
    let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind ephemeral port");
    listener.local_addr().unwrap().port()
}

async fn boot_test_server(tmp: &Path) -> ServerHandle {
    let data_dir = tmp.join("data");
    let logs_dir = tmp.join("logs");
    let web_dist_dir = tmp.join("web-dist");
    std::fs::create_dir_all(&web_dist_dir).unwrap();
    let port = free_port();
    start_server(StartOptions {
        data_dir,
        logs_dir,
        web_dist_dir,
        version: "0.9.0-test".to_string(),
        ports: vec![port],
    })
    .await
    .expect("start_server failed")
}

fn client() -> Client {
    Client::builder().no_proxy().build().unwrap()
}

fn write_test_zip(path: &Path, entry: &str, payload: &[u8]) {
    if let Some(p) = path.parent() {
        std::fs::create_dir_all(p).unwrap();
    }
    let f = std::fs::File::create(path).unwrap();
    let mut zw = zip::ZipWriter::new(f);
    let opts = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Stored);
    zw.start_file(entry, opts).unwrap();
    zw.write_all(payload).unwrap();
    zw.finish().unwrap();
}

async fn wait_migration_done(c: &Client, base: &str, task_id: &str) -> Value {
    for _ in 0..80 {
        let raw: Value = c
            .get(format!("{base}/api/library-migration/full-status/{task_id}"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let st = raw.get("task").cloned().unwrap_or(raw);
        let state = st.get("state").and_then(|v| v.as_str()).unwrap_or("");
        if state != "running" {
            return st;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("migration task {task_id} timed out");
}

#[tokio::test]
async fn e2e_full_migration_rejects_nested_guards_corruption_and_preserves_mtime() {
    let tmp = TempDir::new().unwrap();
    let handle = boot_test_server(tmp.path()).await;
    let base = handle.url.clone();
    let origin = format!("http://127.0.0.1:{}", handle.port);
    let c = client();

    let src_root = tmp.path().join("src_lib");
    let dst_root = tmp.path().join("dst_lib");
    std::fs::create_dir_all(&src_root).unwrap();
    std::fs::create_dir_all(&dst_root).unwrap();

    let src_file = src_root.join("Outfits").join("Dress_v1.zip");
    write_test_zip(&src_file, "Dress/readme.txt", b"authentic outfit bytes 1234567890");
    let orig_bytes = std::fs::read(&src_file).unwrap();
    let orig_sha = av_server::routes::domain_d::common::sha256_bytes(&orig_bytes);

    // Give the source file a distinct older mtime so we can verify timestamp preservation.
    let older_time = std::time::SystemTime::now() - Duration::from_secs(3600 * 48);
    {
        let f = std::fs::OpenOptions::new().write(true).open(&src_file).unwrap();
        let _ = f.set_modified(older_time);
    }
    let expected_mtime = std::fs::metadata(&src_file).unwrap().modified().unwrap();

    // Seed library root, item, and present asset directly in isolated DB.
    let root_id: i64 = {
        let conn = handle.state.db.conn().unwrap();
        let now = "2026-01-01T00:00:00.000Z";
        let src_root_str = src_root.to_string_lossy().to_string();
        conn.execute(
            "INSERT INTO library_roots(path, path_norm, mode, enabled, created_at) VALUES (?1, ?2, 'watch', 1, ?3)",
            rusqlite::params![src_root_str, normalize_path(&src_root_str), now],
        )
        .unwrap();
        let rid = conn.last_insert_rowid();
        conn.execute(
            "INSERT INTO items(uid, title, source_site, status, created_at, updated_at) VALUES ('uid-mig-1', 'Test Dress', 'local', 'organized', ?1, ?1)",
            [now],
        )
        .unwrap();
        let iid = conn.last_insert_rowid();
        let src_file_str = src_file.to_string_lossy().to_string();
        conn.execute(
            "INSERT INTO assets(item_id, kind, container, path, path_norm, root_id, size, mtime, sha256, sha256_state, status, discovered_by, first_seen) \
             VALUES (?1, 'archive', 'zip', ?2, ?3, ?4, ?5, ?6, ?7, 'done', 'present', 'test', ?6)",
            rusqlite::params![
                iid,
                src_file_str,
                normalize_path(&src_file_str),
                rid,
                orig_bytes.len() as i64,
                now,
                orig_sha
            ],
        )
        .unwrap();
        rid
    };

    // 1. Nested destination inside source root MUST be rejected with 400.
    let nested_dir = src_root.join("SubTarget");
    let r_nested = c
        .post(format!("{base}/api/library-migration/full-plan"))
        .header("Origin", &origin)
        .json(&json!({ "sourceRootId": root_id, "directory": nested_dir.to_string_lossy() }))
        .send()
        .await
        .unwrap();
    assert_eq!(r_nested.status().as_u16(), 400, "nested migration destination must be rejected");

    // 2. Pre-existing mismatched/corrupted file at destination MUST NOT be overwritten and MUST NOT delete source.
    let dst_file = dst_root.join("Outfits").join("Dress_v1.zip");
    std::fs::create_dir_all(dst_file.parent().unwrap()).unwrap();
    std::fs::write(&dst_file, b"CORRUPTED_DIFFERENT_BYTES").unwrap();

    let plan_bad: Value = c
        .post(format!("{base}/api/library-migration/full-plan"))
        .header("Origin", &origin)
        .json(&json!({ "sourceRootId": root_id, "directory": dst_root.to_string_lossy() }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let plan_bad_id = plan_bad["planId"].as_str().expect("planId");

    let start_bad: Value = c
        .post(format!("{base}/api/library-migration/full-start"))
        .header("Origin", &origin)
        .json(&json!({ "planId": plan_bad_id, "confirm": true, "deleteSourceAfterVerify": true }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let bad_tid = start_bad["task"]["taskId"]
        .as_str()
        .or_else(|| start_bad["taskId"].as_str())
        .expect("taskId");
    let st_bad = wait_migration_done(&c, &base, bad_tid).await;
    assert_eq!(st_bad["corruptedCount"].as_u64(), Some(1));
    assert_eq!(st_bad["sourceDeletedCount"].as_u64(), Some(0));
    assert!(src_file.exists(), "source file must remain intact on destination conflict");
    assert_eq!(
        std::fs::read(&dst_file).unwrap(),
        b"CORRUPTED_DIFFERENT_BYTES",
        "existing mismatched destination file must not be clobbered"
    );

    // 3. Clean destination migration copies, verifies SHA-256, preserves mtime, rebinds DB, and deletes source.
    std::fs::remove_file(&dst_file).unwrap();
    let plan_ok: Value = c
        .post(format!("{base}/api/library-migration/full-plan"))
        .header("Origin", &origin)
        .json(&json!({ "sourceRootId": root_id, "directory": dst_root.to_string_lossy() }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let plan_ok_id = plan_ok["planId"].as_str().expect("planId");

    let start_ok: Value = c
        .post(format!("{base}/api/library-migration/full-start"))
        .header("Origin", &origin)
        .json(&json!({ "planId": plan_ok_id, "confirm": true, "deleteSourceAfterVerify": true }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let ok_tid = start_ok["task"]["taskId"]
        .as_str()
        .or_else(|| start_ok["taskId"].as_str())
        .expect("taskId");
    let st_ok = wait_migration_done(&c, &base, ok_tid).await;
    assert_eq!(st_ok["state"].as_str(), Some("done"));
    assert_eq!(st_ok["verifiedOk"].as_u64(), Some(1));
    assert_eq!(st_ok["sourceDeletedCount"].as_u64(), Some(1));
    assert_eq!(st_ok["corruptedCount"].as_u64(), Some(0));
    assert!(!src_file.exists(), "verified source file should be removed");
    assert_eq!(std::fs::read(&dst_file).unwrap(), orig_bytes);

    let migrated_mtime = std::fs::metadata(&dst_file).unwrap().modified().unwrap();
    let delta = migrated_mtime
        .duration_since(expected_mtime)
        .or_else(|_| expected_mtime.duration_since(migrated_mtime))
        .unwrap_or(Duration::ZERO);
    assert!(
        delta <= Duration::from_secs(2),
        "migrated file mtime drifted by {delta:?}"
    );

    let db_path: String = handle
        .state
        .db
        .conn()
        .unwrap()
        .query_row("SELECT path FROM assets LIMIT 1", [], |r| r.get(0))
        .unwrap();
    assert_eq!(normalize_path(&db_path), normalize_path(&dst_file.to_string_lossy()));

    handle.shutdown().await;
}

#[tokio::test]
async fn e2e_backup_preflight_queue_cancel_and_apply_restore() {
    let tmp = TempDir::new().unwrap();
    let handle = boot_test_server(tmp.path()).await;
    let base = handle.url.clone();
    let data_dir = handle.state.data_dir.clone();
    let origin = format!("http://127.0.0.1:{}", handle.port);
    let c = client();

    // Seed an item before backup.
    let item_id: i64 = {
        let conn = handle.state.db.conn().unwrap();
        let now = "2026-01-01T00:00:00.000Z";
        conn.execute(
            "INSERT INTO items(uid, title, source_site, status, created_at, updated_at) VALUES ('uid-bak-1', 'Before Backup', 'local', 'organized', ?1, ?1)",
            [now],
        )
        .unwrap();
        conn.last_insert_rowid()
    };

    // 1. Create backup
    let created_resp = c
        .post(format!("{base}/api/backups"))
        .header("Origin", &origin)
        .json(&json!({}))
        .send()
        .await
        .unwrap();
    assert!(created_resp.status().is_success(), "backup creation failed");
    let created: Value = created_resp.json().await.unwrap();
    let backup_id = created["backup"]["id"]
        .as_str()
        .or_else(|| created["id"].as_str())
        .expect("backup id")
        .to_string();

    // Mutate item after backup
    {
        let conn = handle.state.db.conn().unwrap();
        conn.execute(
            "UPDATE items SET title = 'After Mutation' WHERE id = ?1",
            [item_id],
        )
        .unwrap();
    }

    // 2. Preflight -> Queue restore -> Cancel restore
    let pre1: Value = c
        .post(format!("{base}/api/backups/preflight"))
        .header("Origin", &origin)
        .json(&json!({ "backupId": backup_id }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let tok1 = pre1["confirmationToken"].as_str().expect("confirmationToken");

    let q1 = c
        .post(format!("{base}/api/backups/restore"))
        .header("Origin", &origin)
        .json(&json!({ "backupId": backup_id, "confirmationToken": tok1 }))
        .send()
        .await
        .unwrap();
    assert!(q1.status().is_success(), "queue_restore failed");

    let cancel_resp = c
        .delete(format!("{base}/api/backups/restore"))
        .header("Origin", &origin)
        .send()
        .await
        .unwrap();
    assert!(
        cancel_resp.status().is_success(),
        "cancel_restore should succeed when no stage dir exists yet"
    );

    // 3. Re-queue restore, shut down server cleanly, and apply pending restore on next boot.
    let pre2: Value = c
        .post(format!("{base}/api/backups/preflight"))
        .header("Origin", &origin)
        .json(&json!({ "backupId": backup_id }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let tok2 = pre2["confirmationToken"].as_str().expect("confirmationToken 2");
    let q2 = c
        .post(format!("{base}/api/backups/restore"))
        .header("Origin", &origin)
        .json(&json!({ "backupId": backup_id, "confirmationToken": tok2 }))
        .send()
        .await
        .unwrap();
    assert!(q2.status().is_success(), "second queue_restore failed");

    handle.shutdown().await;

    let applied = apply_pending_restore(&data_dir).expect("apply_pending_restore");
    assert!(applied, "expected queued restore to be applied");

    // Verify restored database contains original title.
    let db = DbPool::open(&data_dir.join("vault.db")).unwrap();
    let restored_title: String = db
        .conn()
        .unwrap()
        .query_row("SELECT title FROM items WHERE id = ?1", [item_id], |r| r.get(0))
        .unwrap();
    assert_eq!(restored_title, "Before Backup");
}

#[tokio::test]
async fn e2e_worker_recovers_orphaned_resolving_job_on_startup() {
    let tmp = TempDir::new().unwrap();
    let data_dir = tmp.path().join("data");
    std::fs::create_dir_all(&data_dir).unwrap();

    // Pre-seed a DB with an orphaned job left in `resolving` state from a simulated crash.
    let orphan_id: i64 = {
        let db = DbPool::open(&data_dir.join("vault.db")).unwrap();
        let conn = db.conn().unwrap();
        let now = "2026-01-01T00:00:00.000Z";
        conn.execute(
            "INSERT INTO jobs(kind, item_id, payload, state, attempts, priority, holder, lease_token, created_at, started_at) \
             VALUES ('rebuild_search', NULL, '{}', 'resolving', 1, 5, 'rust-worker', 7, ?1, ?1)",
            [now],
        )
        .unwrap();
        conn.last_insert_rowid()
    };

    let handle = boot_test_server(tmp.path()).await;

    // Poll until worker recovers the orphaned job and finishes executing it.
    let mut final_state = String::new();
    let mut final_lease = 0i64;
    for _ in 0..60 {
        let (st, lease): (String, i64) = handle
            .state
            .db
            .conn()
            .unwrap()
            .query_row(
                "SELECT state, lease_token FROM jobs WHERE id = ?1",
                [orphan_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        final_state = st;
        final_lease = lease;
        if final_state == "done" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    assert_eq!(final_state, "done", "orphaned resolving job should recover and complete");
    assert!(final_lease > 7, "recovered job should increment lease_token (got {final_lease})");

    handle.shutdown().await;
}

#[tokio::test]
async fn e2e_worker_handles_heavy_and_fast_lanes_with_failure_isolation() {
    let tmp = TempDir::new().unwrap();
    let handle = boot_test_server(tmp.path()).await;

    let (bad_id, ok_id): (i64, i64) = {
        let conn = handle.state.db.conn().unwrap();
        let now = "2026-01-01T00:00:00.000Z";
        // Unknown job kind fails in Heavy lane without stalling subsequent Heavy jobs.
        conn.execute(
            "INSERT INTO jobs(kind, item_id, payload, state, attempts, priority, created_at)              VALUES ('nonexistent_kind_for_test', NULL, '{}', 'queued', 0, 10, ?1)",
            [now],
        )
        .unwrap();
        let bad = conn.last_insert_rowid();
        // Rebuild search now runs in Heavy lane and should complete right after the failed job.
        conn.execute(
            "INSERT INTO jobs(kind, item_id, payload, state, attempts, priority, created_at)              VALUES ('rebuild_search', NULL, '{}', 'queued', 0, 5, ?1)",
            [now],
        )
        .unwrap();
        let ok = conn.last_insert_rowid();
        (bad, ok)
    };

    let mut bad_state = String::new();
    let mut ok_state = String::new();
    for _ in 0..80 {
        let conn = handle.state.db.conn().unwrap();
        bad_state = conn
            .query_row("SELECT state FROM jobs WHERE id = ?1", [bad_id], |r| r.get(0))
            .unwrap();
        ok_state = conn
            .query_row("SELECT state FROM jobs WHERE id = ?1", [ok_id], |r| r.get(0))
            .unwrap();
        if bad_state == "failed" && ok_state == "done" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    assert_eq!(bad_state, "failed", "unknown job kind should fail cleanly");
    assert_eq!(ok_state, "done", "subsequent heavy job must still complete after prior failure");

    handle.shutdown().await;
}
