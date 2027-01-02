//! End-to-end integration tests for AssetVault Rust backend write paths.
//! Every test uses an isolated temporary directory & SQLite DB — never touches real user data.

use av_server::{start_server, ServerHandle, StartOptions};
use reqwest::Client;
use serde_json::{json, Value};
use std::io::Write;
use std::net::TcpListener;
use std::path::Path;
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
        version: "0.8.0-test".to_string(),
        ports: vec![port],
    })
    .await
    .expect("start_server failed")
}

fn write_minimal_zip(path: &Path, entry_name: &str, content: &[u8]) {
    let file = std::fs::File::create(path).expect("create zip");
    let mut zip = zip::ZipWriter::new(file);
    let options = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Stored);
    zip.start_file(entry_name, options).expect("start_file");
    zip.write_all(content).expect("write zip entry");
    zip.finish().expect("finish zip");
}

fn write_test_png(path: &Path) {
    let img = image::RgbaImage::from_fn(24, 24, |x, y| {
        image::Rgba([(x * 10) as u8, (y * 10) as u8, 180, 255])
    });
    img.save(path).expect("save png");
}

fn client() -> Client {
    Client::builder().no_proxy().build().unwrap()
}

/// 1. Import local file with `destination` copies file to target dir, registers destination path,
///    triggers alias-aware avatar match & category classification, and rejects stale `expected`.
#[tokio::test]
async fn e2e_import_copy_to_destination_and_classify() {
    let tmp = TempDir::new().unwrap();
    let handle = boot_test_server(tmp.path()).await;
    let c = client();
    let base = handle.url.clone();

    // Pause background job loop to verify both pause works and `POST /api/jobs/{id}/run` executes deterministically.
    let res = c.post(format!("{base}/api/pipeline/pause")).send().await.unwrap();
    assert!(res.status().is_success());

    // Register avatar Salt with JP alias ソルト
    let av: Value = c
        .post(format!("{base}/api/avatars"))
        .json(&json!({ "name": "Salt", "aliases": ["ソルト"] }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(av.get("id").and_then(|v| v.as_i64()).unwrap_or(0) > 0);

    let src_dir = tmp.path().join("downloads");
    let dst_dir = tmp.path().join("vault-lib");
    std::fs::create_dir_all(&src_dir).unwrap();
    std::fs::create_dir_all(&dst_dir).unwrap();

    let src_zip = src_dir.join("FacialTracking_Salt_v1.zip");
    write_minimal_zip(&src_zip, "Salt_FT/readme.txt", b"facial tracking for salt");

    // Precheck
    let pre: Value = c
        .post(format!("{base}/api/import/precheck"))
        .json(&json!({ "paths": [src_zip.to_string_lossy()] }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let row = &pre["results"][0];
    let exp = json!({
        "size": row["size"],
        "mtime": row["mtime"],
        "sha256": row["hash"]["sha256"],
    });

    // Submit import with `destination`
    let imp: Value = c
        .post(format!("{base}/api/import/paths"))
        .json(&json!({
            "files": [{ "path": src_zip.to_string_lossy(), "expected": exp }],
            "destination": dst_dir.to_string_lossy(),
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let job_id = imp["jobIds"][0].as_i64().expect("jobId");

    // Trigger job via `POST /api/jobs/{id}/run` (previously stubbed to processed: 0!)
    let run_res: Value = c
        .post(format!("{base}/api/jobs/{job_id}/run"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(run_res["processed"].as_i64(), Some(1));

    // Verify file was physically copied to destination directory!
    let copied_zip = dst_dir.join("FacialTracking_Salt_v1.zip");
    assert!(copied_zip.is_file(), "file must be copied into destination dir");
    assert_eq!(std::fs::read(&copied_zip).unwrap(), std::fs::read(&src_zip).unwrap());

    // Verify DB registered the DESTINATION path (not original downloads path), matched avatar & classified!
    let items: Value = c
        .get(format!("{base}/api/items"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let item_id = items["items"][0]["id"].as_i64().expect("imported item");
    let detail: Value = c
        .get(format!("{base}/api/items/{item_id}"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let reg_path = detail["assets"][0]["path"].as_str().unwrap_or("");
    assert!(
        reg_path.to_ascii_lowercase().contains("vault-lib"),
        "registered path must be inside destination dir, got: {reg_path}"
    );
    assert_eq!(detail["item"]["cat_id"].as_str(), Some("animation"));
    assert_eq!(detail["item"]["cat_sub_id"].as_str(), Some("animation.expression"));
    let avatars = detail["avatars"].as_array().expect("avatars array");
    assert!(
        avatars.iter().any(|a| a["name"].as_str() == Some("Salt")),
        "must auto-match Salt avatar, got: {avatars:?}"
    );

    // Verify stale `expected` fails job cleanly
    let stale_zip = src_dir.join("StaleCheck.zip");
    write_minimal_zip(&stale_zip, "a.txt", b"v1");
    let imp_stale: Value = c
        .post(format!("{base}/api/import/paths"))
        .json(&json!({
            "files": [{ "path": stale_zip.to_string_lossy(), "expected": { "size": 999999, "mtime": "2026-01-01T00:00:00.000Z" } }],
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let stale_job_id = imp_stale["jobIds"][0].as_i64().unwrap();
    let _ = c
        .post(format!("{base}/api/jobs/{stale_job_id}/run"))
        .send()
        .await
        .unwrap();
    let job_detail: Value = c
        .get(format!("{base}/api/jobs/{stale_job_id}"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let job_obj = job_detail.get("job").unwrap_or(&job_detail);
    assert_eq!(job_obj["state"].as_str(), Some("failed"), "job_detail={job_detail}");
    assert!(
        job_obj["error"].as_str().unwrap_or("").contains("PRECHECK_STALE"),
        "expected PRECHECK_STALE error, got: {job_detail}"
    );

    handle.shutdown().await;
}

/// 2. Scan preview -> apply actually imports new files AND marks deleted files missing (was 0/0 silent no-op!).
#[tokio::test]
async fn e2e_scan_preview_and_apply_imports_new_and_marks_missing() {
    let tmp = TempDir::new().unwrap();
    let handle = boot_test_server(tmp.path()).await;
    let c = client();
    let base = handle.url.clone();

    let _ = c.post(format!("{base}/api/pipeline/pause")).send().await.unwrap();

    let lib_dir = tmp.path().join("scan-lib");
    std::fs::create_dir_all(&lib_dir).unwrap();
    let zip1 = lib_dir.join("R18Part_For_Salt.zip");
    let zip2 = lib_dir.join("WillBeDeleted.zip");
    write_minimal_zip(&zip1, "a.txt", b"r18part");
    write_minimal_zip(&zip2, "b.txt", b"deleted-later");

    // Register root
    let root: Value = c
        .post(format!("{base}/api/roots"))
        .json(&json!({ "path": lib_dir.to_string_lossy() }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let root_id = root["id"].as_i64().expect("root id");

    // 1st preview
    let prev1: Value = c
        .post(format!("{base}/api/scan/previews"))
        .json(&json!({ "rootId": root_id }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let pid1 = prev1["previewId"].as_i64().expect("preview 1 id");
    let pjob1 = prev1["jobId"].as_i64().expect("preview 1 jobId");
    let _ = c.post(format!("{base}/api/jobs/{pjob1}/run")).send().await.unwrap();

    let p1_detail: Value = c
        .get(format!("{base}/api/scan/previews/{pid1}"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(p1_detail["preview"]["state"].as_str(), Some("ready"));
    assert_eq!(p1_detail["preview"]["counts"]["new"].as_i64(), Some(2));
    assert!(
        !p1_detail["preview"]["plan_hash"].as_str().unwrap_or("").is_empty(),
        "plan_hash must be populated: {p1_detail}"
    );

    // Apply all pending changes in preview 1
    let app1: Value = c
        .post(format!("{base}/api/scan/previews/{pid1}/apply"))
        .json(&json!({ "mode": "all" }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let ajob1 = app1["jobId"].as_i64().unwrap_or_else(|| panic!("apply 1 jobId missing: {app1}"));
    let _ = c.post(format!("{base}/api/jobs/{ajob1}/run")).send().await.unwrap();

    let items: Value = c
        .get(format!("{base}/api/items"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        items["items"].as_array().map(|a| a.len()),
        Some(2),
        "apply must actually import both files (not 0!)"
    );

    // Delete zip2 from disk and run 2nd scan preview to detect missing
    std::fs::remove_file(&zip2).unwrap();
    let prev2: Value = c
        .post(format!("{base}/api/scan/previews"))
        .json(&json!({ "rootId": root_id }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let pid2 = prev2["previewId"].as_i64().unwrap();
    let pjob2 = prev2["jobId"].as_i64().unwrap();
    let _ = c.post(format!("{base}/api/jobs/{pjob2}/run")).send().await.unwrap();

    let p2_detail: Value = c
        .get(format!("{base}/api/scan/previews/{pid2}"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        p2_detail["preview"]["counts"]["missing"].as_i64(),
        Some(1),
        "preview 2 must detect 1 missing asset"
    );

    // Apply all (including mark_missing) in preview 2
    let app2: Value = c
        .post(format!("{base}/api/scan/previews/{pid2}/apply"))
        .json(&json!({ "mode": "all" }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let ajob2 = app2["jobId"].as_i64().unwrap_or_else(|| panic!("apply 2 jobId missing: {app2}"));
    let _ = c.post(format!("{base}/api/jobs/{ajob2}/run")).send().await.unwrap();

    // Verify DB asset status is ACTUALLY 'missing'
    let missing_cnt: i64 = handle
        .state
        .db
        .conn()
        .unwrap()
        .query_row("SELECT COUNT(*) FROM assets WHERE status = 'missing'", [], |r| r.get(0))
        .unwrap();
    assert_eq!(missing_cnt, 1, "apply must actually mark missing asset in DB");

    handle.shutdown().await;
}

/// 3. Backup -> mutate DB -> queue restore -> restart server -> verify restore actually applied on boot!
#[tokio::test]
async fn e2e_backup_create_queue_restore_and_apply_on_restart() {
    let tmp = TempDir::new().unwrap();
    let handle = boot_test_server(tmp.path()).await;
    let c = client();
    let base = handle.url.clone();

    // Create initial item before backup
    let item1: Value = c
        .post(format!("{base}/api/items"))
        .json(&json!({ "title": "Before Backup Item" }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(item1["item"]["title"].as_str(), Some("Before Backup Item"));

    // Create backup
    let bk: Value = c
        .post(format!("{base}/api/backups"))
        .header("Origin", &base)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let backup_id = bk["backup"]["id"].as_str().expect("backup id").to_string();

    // Create 2nd item AFTER backup
    let _ = c
        .post(format!("{base}/api/items"))
        .json(&json!({ "title": "After Backup Item" }))
        .send()
        .await
        .unwrap();

    // Preflight + Queue restore
    let pf: Value = c
        .post(format!("{base}/api/backups/preflight"))
        .header("Origin", &base)
        .json(&json!({ "backupId": backup_id }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let token = pf["confirmationToken"].as_str().expect("confirm token");

    let q: Value = c
        .post(format!("{base}/api/backups/restore"))
        .header("Origin", &base)
        .json(&json!({ "backupId": backup_id, "confirmationToken": token }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(q["queued"].as_bool(), Some(true));

    // Shut down and restart on the SAME data_dir!
    handle.shutdown().await;
    let handle2 = boot_test_server(tmp.path()).await;
    let base2 = handle2.url.clone();

    // Restore journal must be cleared and NOT stuck queued
    let rst: Value = c
        .get(format!("{base2}/api/backups/restore"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(rst["queued"].as_bool(), Some(false));

    // Only "Before Backup Item" should exist now!
    let items: Value = c
        .get(format!("{base2}/api/items"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let arr = items["items"].as_array().unwrap();
    assert_eq!(arr.len(), 1);
    assert_eq!(arr[0]["title"].as_str(), Some("Before Backup Item"));

    // Subsequent backup must succeed (no permanent 409 RESTORE_QUEUED)
    let bk2 = c
        .post(format!("{base2}/api/backups"))
        .header("Origin", &base2)
        .send()
        .await
        .unwrap();
    assert!(bk2.status().is_success(), "creating new backup after restore must succeed");

    handle2.shutdown().await;
}

/// 4. Media save uses unified relative `{item_id}/{sha16}.{ext}` + `.thumb.webp`, serves 200 on full & thumb,
///    and is recognized by `GET /api/media-cache` without unknown files.
#[tokio::test]
async fn e2e_media_save_serve_and_cache_recognition() {
    let tmp = TempDir::new().unwrap();
    let handle = boot_test_server(tmp.path()).await;
    let c = client();
    let base = handle.url.clone();

    let created: Value = c
        .post(format!("{base}/api/items"))
        .json(&json!({ "title": "Media Test Item" }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let item_id = created["item"]["id"].as_i64().unwrap();

    let png_path = tmp.path().join("sample.png");
    write_test_png(&png_path);

    let uploaded: Value = c
        .post(format!("{base}/api/items/{item_id}/images"))
        .json(&json!({ "paths": [png_path.to_string_lossy()] }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let img = &uploaded[0];
    let img_id = img["id"].as_i64().expect("img id");
    let fp = img["file_path"].as_str().unwrap_or("");
    let tp = img["thumb_path"].as_str().unwrap_or("");
    assert!(fp.starts_with(&format!("{item_id}/")) && fp.ends_with(".png"), "fp={fp}");
    assert!(tp.starts_with(&format!("{item_id}/")) && tp.ends_with(".thumb.webp"), "tp={tp}");

    // Full image & thumbnail both serve HTTP 200
    let r_full = c.get(format!("{base}/api/media/{img_id}")).send().await.unwrap();
    assert_eq!(r_full.status().as_u16(), 200);
    let r_thumb = c.get(format!("{base}/api/media/{img_id}?w=240")).send().await.unwrap();
    assert_eq!(r_thumb.status().as_u16(), 200);

    // Media cache scanner recognizes both files (0 unknown!)
    let cache: Value = c
        .get(format!("{base}/api/media-cache"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(cache["totalFiles"].as_u64().unwrap_or(0) >= 2);
    assert_eq!(cache["protected"]["unknown"].as_u64(), Some(0));

    handle.shutdown().await;
}

/// 5. Library maintenance, category batch undo, and admin rematch all perform real DB work.
#[tokio::test]
async fn e2e_category_batch_undo_maintenance_and_rematch() {
    let tmp = TempDir::new().unwrap();
    let handle = boot_test_server(tmp.path()).await;
    let c = client();
    let base = handle.url.clone();

    // Register avatar Salt
    let _ = c
        .post(format!("{base}/api/avatars"))
        .json(&json!({ "name": "Salt", "aliases": ["ソルト"] }))
        .send()
        .await
        .unwrap();

    // Create item directly in DB without classification/avatar so maintenance does real work
    let created: Value = c
        .post(format!("{base}/api/items"))
        .json(&json!({ "title": "R18Part For Salt ソルト" }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let item_id = created["item"]["id"].as_i64().unwrap();
    {
        let conn = handle.state.db.conn().unwrap();
        conn.execute(
            "UPDATE items SET cat_id = NULL, cat_sub_id = NULL, cat_source = NULL WHERE id = ?1",
            [item_id],
        )
        .unwrap();
        conn.execute("DELETE FROM item_avatars WHERE item_id = ?1", [item_id]).unwrap();
    }

    // Run library maintenance (previously hardcoded 0s!)
    let maint: Value = c
        .post(format!("{base}/api/library/maintenance"))
        .json(&json!({ "confirm": true, "scope": "all" }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(maint["avatarLinksAdded"].as_u64().unwrap_or(0) >= 1, "maint={maint}");
    assert!(maint["categoryApplied"].as_u64().unwrap_or(0) >= 1, "maint={maint}");

    // Batch override category to clothing -> then undo -> verify restored back to models!
    let batch: Value = c
        .post(format!("{base}/api/items/category/batch"))
        .json(&json!({
            "itemIds": [item_id],
            "mode": "set",
            "categoryId": "clothing",
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let undo_id = batch["undoId"].as_i64().expect("undoId");

    let mid: Value = c.get(format!("{base}/api/items/{item_id}")).send().await.unwrap().json().await.unwrap();
    assert_eq!(mid["item"]["cat_id"].as_str(), Some("clothing"));

    let undo_res = c
        .post(format!("{base}/api/undo/{undo_id}"))
        .json(&json!({ "confirm": true }))
        .send()
        .await
        .unwrap();
    assert!(undo_res.status().is_success(), "undo must succeed: {:?}", undo_res.text().await);

    let after_undo: Value = c.get(format!("{base}/api/items/{item_id}")).send().await.unwrap().json().await.unwrap();
    assert_eq!(after_undo["item"]["cat_id"].as_str(), Some("models"));
    assert_eq!(after_undo["item"]["cat_sub_id"].as_str(), Some("models.avatar_extension"));

    // Clear avatar link and verify `POST /api/admin/rematch` restores it via full matcher
    handle
        .state
        .db
        .conn()
        .unwrap()
        .execute("DELETE FROM item_avatars WHERE item_id = ?1", [item_id])
        .unwrap();
    let rematch: Value = c
        .post(format!("{base}/api/admin/rematch"))
        .json(&json!({}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(rematch["matched"].as_u64().unwrap_or(0) >= 1, "rematch={rematch}");

    handle.shutdown().await;
}

/// 6. Trashed assets stay hidden & are not resurrected by scan; safe-cleanup blocks trashing duplicate
///    if the keeper file is missing on disk.
#[tokio::test]
async fn e2e_trashed_assets_hidden_and_safe_cleanup_keeper_disk_guard() {
    let tmp = TempDir::new().unwrap();
    let handle = boot_test_server(tmp.path()).await;
    let c = client();
    let base = handle.url.clone();

    let dir = tmp.path().join("dups");
    std::fs::create_dir_all(&dir).unwrap();
    let keeper_path = dir.join("keeper.zip");
    let dup_path = dir.join("dup.zip");
    let trashed_path = dir.join("trashed.zip");
    write_minimal_zip(&keeper_path, "same.txt", b"identical-duplicate-payload");
    std::fs::copy(&keeper_path, &dup_path).unwrap();
    write_minimal_zip(&trashed_path, "t.txt", b"trashed-asset");

    let (sha, size) = av_server::routes::domain_c::common::sha256_file_bounded(&keeper_path, None, None).unwrap();

    // Seed items + assets directly in temp DB
    let (item1, dup_aid) = {
        let conn = handle.state.db.conn().unwrap();
        let now = av_db::repo::now_iso();
        conn.execute(
            "INSERT INTO library_roots(path, path_norm, mode, enabled, created_at) VALUES (?1, ?2, 'index_in_place', 1, ?3)",
            rusqlite::params![dir.to_string_lossy().to_string(), av_core::pathnorm::normalize_path(&dir.to_string_lossy()), now],
        ).unwrap();
        let root_id = conn.last_insert_rowid();

        conn.execute(
            "INSERT INTO items(uid, source_site, title, status, created_at, updated_at) VALUES ('u1', 'local', 'Keeper Item', 'active', ?1, ?1)",
            [&now],
        ).unwrap();
        let item1 = conn.last_insert_rowid();
        conn.execute(
            "INSERT INTO items(uid, source_site, title, status, created_at, updated_at) VALUES ('u2', 'local', 'Dup Item', 'active', ?1, ?1)",
            [&now],
        ).unwrap();
        let item2 = conn.last_insert_rowid();

        let kp_s = keeper_path.to_string_lossy().to_string();
        let dp_s = dup_path.to_string_lossy().to_string();
        let tp_s = trashed_path.to_string_lossy().to_string();

        conn.execute(
            "INSERT INTO assets(item_id, kind, container, path, path_norm, root_id, size, sha256, sha256_state, status, discovered_by, first_seen, index_state) \
             VALUES (?1, 'archive', 'zip', ?2, ?3, ?4, ?5, ?6, 'ok', 'present', 'scan', ?7, 'done')",
            rusqlite::params![item1, kp_s, av_core::pathnorm::normalize_path(&kp_s), root_id, size as i64, sha, now],
        ).unwrap();
        conn.execute(
            "INSERT INTO assets(item_id, kind, container, path, path_norm, root_id, size, sha256, sha256_state, status, discovered_by, first_seen, index_state) \
             VALUES (?1, 'archive', 'zip', ?2, ?3, ?4, ?5, ?6, 'ok', 'present', 'scan', ?7, 'done')",
            rusqlite::params![item2, dp_s, av_core::pathnorm::normalize_path(&dp_s), root_id, size as i64, sha, now],
        ).unwrap();
        let dup_aid = conn.last_insert_rowid();
        conn.execute(
            "INSERT INTO assets(item_id, kind, container, path, path_norm, root_id, size, sha256, sha256_state, status, discovered_by, first_seen, index_state) \
             VALUES (?1, 'archive', 'zip', ?2, ?3, ?4, 10, NULL, 'pending', 'trashed', 'scan', ?5, 'done')",
            rusqlite::params![item1, tp_s, av_core::pathnorm::normalize_path(&tp_s), root_id, now],
        ).unwrap();
        (item1, dup_aid)
    };

    // 1. Trashed asset must NOT appear in item detail and must NOT be resurrected by assets/scan
    let d1: Value = c.get(format!("{base}/api/items/{item1}")).send().await.unwrap().json().await.unwrap();
    assert_eq!(d1["assets"].as_array().unwrap().len(), 1);
    let _ = c.post(format!("{base}/api/items/{item1}/assets/scan")).send().await.unwrap();
    let d2: Value = c.get(format!("{base}/api/items/{item1}")).send().await.unwrap().json().await.unwrap();
    assert_eq!(d2["assets"].as_array().unwrap().len(), 1, "trashed asset must not be resurrected");

    // 2. Preview safe-cleanup duplicates, then DELETE keeper on disk before executing!
    let preview: Value = c
        .post(format!("{base}/api/safe-cleanup/preview"))
        .json(&json!({}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let preview_id = preview["previewId"].as_str().unwrap_or("").to_string();
    if !preview_id.is_empty() {
        std::fs::remove_file(&keeper_path).unwrap();
        let exec: Value = c
            .post(format!("{base}/api/safe-cleanup/execute"))
            .json(&json!({ "previewId": preview_id, "assetIds": [dup_aid], "confirm": true }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let r0 = &exec["results"][0];
        assert_eq!(r0["ok"].as_bool(), Some(false), "must refuse to trash duplicate when keeper vanished on disk: {exec}");
        assert_eq!(r0["reasonCode"].as_str(), Some("duplicate_evidence_changed"));
    }

    handle.shutdown().await;
}

/// 7. Universal assets E2E: `includeUniversal`, `universalOnly`, explicit `exclude` guard,
///    `POST /api/items/batch-universal`, and manual lock protection against auto re-classification.
#[tokio::test]
async fn e2e_universal_assets_filtering_exclude_guard_batch_and_manual_lock() {
    let tmp = TempDir::new().unwrap();
    let handle = boot_test_server(tmp.path()).await;
    let c = client();
    let base = handle.url.clone();

    let av_kikyo: Value = c
        .post(format!("{base}/api/avatars"))
        .json(&json!({ "name": "Kikyo", "aliases": ["桔梗"] }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let kikyo_id = av_kikyo["id"].as_i64().expect("kikyo_id");

    let av_manuka: Value = c
        .post(format!("{base}/api/avatars"))
        .json(&json!({ "name": "Manuka", "aliases": ["マヌカ"] }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let manuka_id = av_manuka["id"].as_i64().expect("manuka_id");

    let (item_av, item_univ, item_excluded) = {
        let conn = handle.state.db.conn().unwrap();
        let now = av_db::repo::now_iso();
        conn.execute(
            "INSERT INTO items(uid, source_site, title, status, is_universal, universal_source, created_at, updated_at) \
             VALUES ('u-av', 'local', 'Kikyo Dress', 'active', 0, NULL, ?1, ?1)",
            [&now],
        )
        .unwrap();
        let item_av = conn.last_insert_rowid();
        conn.execute(
            "INSERT INTO item_avatars(item_id, avatar_id, source, confidence) VALUES (?1, ?2, 'manual', 1.0)",
            rusqlite::params![item_av, kikyo_id],
        )
        .unwrap();

        conn.execute(
            "INSERT INTO items(uid, source_site, title, description, status, cat_id, is_universal, universal_source, created_at, updated_at) \
             VALUES ('u-univ', 'local', 'lilToon Shader Pack', '通用全模型可用 Shader', 'active', 'tools', 1, 'auto', ?1, ?1)",
            [&now],
        )
        .unwrap();
        let item_univ = conn.last_insert_rowid();

        conn.execute(
            "INSERT INTO items(uid, source_site, title, status, cat_id, is_universal, universal_source, created_at, updated_at) \
             VALUES ('u-excl', 'local', 'Universal Ring (No Kikyo)', 'active', 'accessories', 1, 'auto', ?1, ?1)",
            [&now],
        )
        .unwrap();
        let item_excluded = conn.last_insert_rowid();
        conn.execute(
            "INSERT INTO item_avatars(item_id, avatar_id, match, source, confidence) VALUES (?1, ?2, 'exclude', 'manual', 1.0)",
            rusqlite::params![item_excluded, kikyo_id],
        )
        .unwrap();
        (item_av, item_univ, item_excluded)
    };

    let fetch_ids = |query: String| {
        let c = c.clone();
        let base = base.clone();
        async move {
            let res: Value = c
                .get(format!("{base}/api/items?{query}"))
                .send()
                .await
                .unwrap()
                .json()
                .await
                .unwrap();
            let mut ids: Vec<i64> = res["items"]
                .as_array()
                .unwrap()
                .iter()
                .filter_map(|it| it["id"].as_i64())
                .collect();
            ids.sort_unstable();
            ids
        }
    };

    // 1. avatarId without includeUniversal -> only Kikyo's item
    assert_eq!(
        fetch_ids(format!("avatar={kikyo_id}&includeUniversal=0")).await,
        vec![item_av]
    );

    // 2. avatarId with includeUniversal=1 -> Kikyo's item + item_univ, but NOT item_excluded!
    let mut expected_kikyo_plus_univ = vec![item_av, item_univ];
    expected_kikyo_plus_univ.sort_unstable();
    assert_eq!(
        fetch_ids(format!("avatar={kikyo_id}&includeUniversal=1")).await,
        expected_kikyo_plus_univ
    );

    // 3. Manuka with includeUniversal=1 -> both universal items (exclude was Kikyo-specific)
    let mut expected_manuka = vec![item_univ, item_excluded];
    expected_manuka.sort_unstable();
    assert_eq!(
        fetch_ids(format!("avatar={manuka_id}&includeUniversal=1")).await,
        expected_manuka
    );

    // 4. universalOnly=1 -> only universal items
    assert_eq!(fetch_ids("universalOnly=1".to_string()).await, expected_manuka);

    // 5. Batch set item_av as universal via POST /api/items/batch-universal
    let batch_res: Value = c
        .post(format!("{base}/api/items/batch-universal"))
        .json(&json!({ "itemIds": [item_av], "isUniversal": true }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(batch_res["updated"].as_u64(), Some(1), "batch_res={batch_res}");
    assert_eq!(batch_res["isUniversal"].as_bool(), Some(true));

    let mut all_three = vec![item_av, item_univ, item_excluded];
    all_three.sort_unstable();
    assert_eq!(fetch_ids("universalOnly=1".to_string()).await, all_three);

    // 6. Manual lock: PATCH item_univ to is_universal=0, then run reclassify -> must stay 0!
    let patch_res = c
        .patch(format!("{base}/api/items/{item_univ}"))
        .json(&json!({ "is_universal": 0 }))
        .send()
        .await
        .unwrap();
    assert!(patch_res.status().is_success());

    let detail_after_patch: Value = c
        .get(format!("{base}/api/items/{item_univ}"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(detail_after_patch["item"]["is_universal"].as_i64(), Some(0));
    assert_eq!(
        detail_after_patch["item"]["universal_source"].as_str(),
        Some("manual")
    );

    let reclassify_res = c
        .post(format!("{base}/api/categories/reclassify"))
        .json(&json!({}))
        .send()
        .await
        .unwrap();
    assert!(reclassify_res.status().is_success());

    let detail_after_reclassify: Value = c
        .get(format!("{base}/api/items/{item_univ}"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        detail_after_reclassify["item"]["is_universal"].as_i64(),
        Some(0),
        "manual is_universal=0 lock must survive admin/reclassify"
    );

    handle.shutdown().await;
}

/// 8. Inbox auto-promote E2E: an `inbox` item stays `inbox` while missing any of the 5 core fields,
///    and automatically promotes to `active` once completed (via universal toggle or cover upload).
#[tokio::test]
async fn e2e_inbox_auto_promote_on_complete_metadata_and_universal_synergy() {
    let tmp = TempDir::new().unwrap();
    let handle = boot_test_server(tmp.path()).await;
    let c = client();
    let base = handle.url.clone();

    let files_dir = tmp.path().join("inbox-files");
    std::fs::create_dir_all(&files_dir).unwrap();
    let zip1 = files_dir.join("shader.zip");
    let zip2 = files_dir.join("outfit.zip");
    let png_path = files_dir.join("cover.png");
    write_minimal_zip(&zip1, "shader.txt", b"shader");
    write_minimal_zip(&zip2, "outfit.txt", b"outfit");
    write_test_png(&png_path);

    let av: Value = c
        .post(format!("{base}/api/avatars"))
        .json(&json!({ "name": "Shinano" }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let av_id = av["id"].as_i64().expect("av_id");

    let (item_missing_univ, item_missing_cover) = {
        let conn = handle.state.db.conn().unwrap();
        let now = av_db::repo::now_iso();
        conn.execute(
            "INSERT INTO library_roots(path, path_norm, mode, enabled, created_at) VALUES (?1, ?2, 'index_in_place', 1, ?3)",
            rusqlite::params![
                files_dir.to_string_lossy().to_string(),
                av_core::pathnorm::normalize_path(&files_dir.to_string_lossy()),
                now
            ],
        )
        .unwrap();
        let root_id = conn.last_insert_rowid();

        // Item 1: has category, source_url, present asset, and cover image; missing avatar/universal
        conn.execute(
            "INSERT INTO items(uid, source_site, source_url, title, status, cat_id, is_universal, created_at, updated_at) \
             VALUES ('inbox-1', 'booth', 'https://booth.pm/en/items/900001', 'Shader Pack', 'inbox', 'tools', 0, ?1, ?1)",
            [&now],
        )
        .unwrap();
        let item1 = conn.last_insert_rowid();
        let z1 = zip1.to_string_lossy().to_string();
        conn.execute(
            "INSERT INTO assets(item_id, kind, container, path, path_norm, root_id, size, status, discovered_by, first_seen, index_state) \
             VALUES (?1, 'archive', 'zip', ?2, ?3, ?4, 128, 'present', 'manual', ?5, 'done')",
            rusqlite::params![item1, z1, av_core::pathnorm::normalize_path(&z1), root_id, now],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO item_images(item_id, role, origin, file_path, bytes, position, created_at) \
             VALUES (?1, 'cover', 'user', 'dummy/cover.png', 100, 0, ?2)",
            rusqlite::params![item1, now],
        )
        .unwrap();

        // Item 2: has category, avatar, source_url, present asset; missing cover image
        conn.execute(
            "INSERT INTO items(uid, source_site, source_url, title, status, cat_id, is_universal, created_at, updated_at) \
             VALUES ('inbox-2', 'booth', 'https://booth.pm/en/items/900002', 'Shinano Dress', 'inbox', 'clothing', 0, ?1, ?1)",
            [&now],
        )
        .unwrap();
        let item2 = conn.last_insert_rowid();
        conn.execute(
            "INSERT INTO item_avatars(item_id, avatar_id, source, confidence) VALUES (?1, ?2, 'manual', 1.0)",
            rusqlite::params![item2, av_id],
        )
        .unwrap();
        let z2 = zip2.to_string_lossy().to_string();
        conn.execute(
            "INSERT INTO assets(item_id, kind, container, path, path_norm, root_id, size, status, discovered_by, first_seen, index_state) \
             VALUES (?1, 'archive', 'zip', ?2, ?3, ?4, 128, 'present', 'manual', ?5, 'done')",
            rusqlite::params![item2, z2, av_core::pathnorm::normalize_path(&z2), root_id, now],
        )
        .unwrap();

        (item1, item2)
    };

    // Confirm both start as `inbox`
    let d1_before: Value = c.get(format!("{base}/api/items/{item_missing_univ}")).send().await.unwrap().json().await.unwrap();
    assert_eq!(d1_before["item"]["status"].as_str(), Some("inbox"));
    let d2_before: Value = c.get(format!("{base}/api/items/{item_missing_cover}")).send().await.unwrap().json().await.unwrap();
    assert_eq!(d2_before["item"]["status"].as_str(), Some("inbox"));

    // Completing item 1 by marking it universal auto-promotes inbox -> active
    let patch_res = c
        .patch(format!("{base}/api/items/{item_missing_univ}"))
        .json(&json!({ "is_universal": 1 }))
        .send()
        .await
        .unwrap();
    assert!(patch_res.status().is_success());
    let d1_after: Value = c.get(format!("{base}/api/items/{item_missing_univ}")).send().await.unwrap().json().await.unwrap();
    assert_eq!(
        d1_after["item"]["status"].as_str(),
        Some("active"),
        "marking complete inbox item as universal must auto-promote it to active"
    );

    // Completing item 2 by adding a local cover image auto-promotes inbox -> active
    let img_res = c
        .post(format!("{base}/api/items/{item_missing_cover}/images"))
        .json(&json!({ "paths": [png_path.to_string_lossy()] }))
        .send()
        .await
        .unwrap();
    assert!(img_res.status().is_success());
    let d2_after: Value = c.get(format!("{base}/api/items/{item_missing_cover}")).send().await.unwrap().json().await.unwrap();
    assert_eq!(
        d2_after["item"]["status"].as_str(),
        Some("active"),
        "adding cover image to otherwise-complete inbox item must auto-promote it to active"
    );

    // Item 3: complete except for one missing asset -> removing the missing record auto-promotes inbox -> active
    let missing_path = files_dir.join("vanished.zip").to_string_lossy().to_string();
    let (item_with_missing, missing_aid) = {
        let conn = handle.state.db.conn().unwrap();
        let now = av_db::repo::now_iso();
        let root_id: i64 = conn
            .query_row("SELECT id FROM library_roots LIMIT 1", [], |r| r.get(0))
            .unwrap();
        conn.execute(
            "INSERT INTO items(uid, source_site, source_url, title, status, cat_id, is_universal, created_at, updated_at) \
             VALUES ('inbox-3', 'booth', 'https://booth.pm/en/items/900003', 'Hair Pack', 'inbox', 'hair', 1, ?1, ?1)",
            [&now],
        )
        .unwrap();
        let item3 = conn.last_insert_rowid();
        let present_p = files_dir.join("hair_ok.zip");
        write_minimal_zip(&present_p, "hair.txt", b"hair");
        let p_str = present_p.to_string_lossy().to_string();
        conn.execute(
            "INSERT INTO assets(item_id, kind, container, path, path_norm, root_id, size, status, discovered_by, first_seen, index_state) \
             VALUES (?1, 'archive', 'zip', ?2, ?3, ?4, 64, 'present', 'manual', ?5, 'done')",
            rusqlite::params![item3, p_str, av_core::pathnorm::normalize_path(&p_str), root_id, now],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO assets(item_id, kind, container, path, path_norm, root_id, size, status, discovered_by, first_seen, index_state) \
             VALUES (?1, 'archive', 'zip', ?2, ?3, ?4, 64, 'missing', 'manual', ?5, 'done')",
            rusqlite::params![item3, missing_path, av_core::pathnorm::normalize_path(&missing_path), root_id, now],
        )
        .unwrap();
        let missing_aid = conn.last_insert_rowid();
        conn.execute(
            "INSERT INTO item_images(item_id, role, origin, file_path, bytes, position, created_at) \
             VALUES (?1, 'cover', 'booth', 'dummy/hair.png', 100, 0, ?2)",
            rusqlite::params![item3, now],
        )
        .unwrap();
        (item3, missing_aid)
    };
    let rm_res = c
        .post(format!("{base}/api/assets/{missing_aid}/remove-missing"))
        .json(&json!({ "expectedPath": missing_path, "expectedItemId": item_with_missing }))
        .send()
        .await
        .unwrap();
    assert!(rm_res.status().is_success());
    let d3_after: Value = c.get(format!("{base}/api/items/{item_with_missing}")).send().await.unwrap().json().await.unwrap();
    assert_eq!(
        d3_after["item"]["status"].as_str(),
        Some("active"),
        "removing last missing asset from otherwise-complete inbox item must auto-promote it to active"
    );

    handle.shutdown().await;
}


/// 9. Phase 1 Undo regression E2E: ownership_split moves and undoes all 5 tables
///    (assets, asset_units, project_imports, project_refs, asset_version_links).
#[tokio::test]
async fn e2e_ownership_split_undo_restores_all_five_tables() {
    let tmp = TempDir::new().unwrap();
    let handle = boot_test_server(tmp.path()).await;
    let c = client();
    let base = handle.url.clone();

    let (src_item, dst_item, a1, a2, unit_id, pi_id, link_id, proj_id) = {
        let conn = handle.state.db.conn().unwrap();
        let now = av_db::repo::now_iso();
        let root_dir = tmp.path().join("split-root");
        std::fs::create_dir_all(&root_dir).unwrap();
        conn.execute(
            "INSERT INTO library_roots(path, path_norm, mode, enabled, created_at) VALUES (?1, ?2, 'index_in_place', 1, ?3)",
            rusqlite::params![
                root_dir.to_string_lossy().to_string(),
                av_core::pathnorm::normalize_path(&root_dir.to_string_lossy()),
                now
            ],
        )
        .unwrap();
        let root_id = conn.last_insert_rowid();

        conn.execute(
            "INSERT INTO items(uid, source_site, title, status, created_at, updated_at) VALUES ('split-src', 'local', 'Source Pack', 'active', ?1, ?1)",
            [&now],
        )
        .unwrap();
        let src_item = conn.last_insert_rowid();
        conn.execute(
            "INSERT INTO items(uid, source_site, title, status, created_at, updated_at) VALUES ('split-dst', 'local', 'Target Pack', 'active', ?1, ?1)",
            [&now],
        )
        .unwrap();
        let dst_item = conn.last_insert_rowid();

        let p1 = root_dir.join("alpha_coat_v1.zip").to_string_lossy().to_string();
        let p2 = root_dir.join("alpha_coat_v2.zip").to_string_lossy().to_string();
        let p3 = root_dir.join("beta_hair.zip").to_string_lossy().to_string();
        conn.execute(
            "INSERT INTO assets(item_id, kind, container, path, path_norm, root_id, size, status, discovered_by, first_seen, index_state) \
             VALUES (?1, 'archive', 'zip', ?2, ?3, ?4, 100, 'present', 'manual', ?5, 'done')",
            rusqlite::params![src_item, p1, av_core::pathnorm::normalize_path(&p1), root_id, now],
        )
        .unwrap();
        let a1 = conn.last_insert_rowid();
        conn.execute(
            "INSERT INTO assets(item_id, kind, container, path, path_norm, root_id, size, status, discovered_by, first_seen, index_state) \
             VALUES (?1, 'archive', 'zip', ?2, ?3, ?4, 100, 'present', 'manual', ?5, 'done')",
            rusqlite::params![src_item, p2, av_core::pathnorm::normalize_path(&p2), root_id, now],
        )
        .unwrap();
        let a2 = conn.last_insert_rowid();
        conn.execute(
            "INSERT INTO assets(item_id, kind, container, path, path_norm, root_id, size, status, discovered_by, first_seen, index_state) \
             VALUES (?1, 'archive', 'zip', ?2, ?3, ?4, 100, 'present', 'manual', ?5, 'done')",
            rusqlite::params![src_item, p3, av_core::pathnorm::normalize_path(&p3), root_id, now],
        )
        .unwrap();

        conn.execute(
            "INSERT INTO asset_units(asset_id, item_id, rel_path, format, kind, name, size, created_at, updated_at) \
             VALUES (?1, ?2, 'inner.unitypackage', 'unitypackage', 'package', 'Inner', 50, ?3, ?3)",
            rusqlite::params![a1, src_item, now],
        )
        .unwrap();
        let unit_id = conn.last_insert_rowid();

        let proj_dir = tmp.path().join("unity-proj");
        std::fs::create_dir_all(&proj_dir).unwrap();
        conn.execute(
            "INSERT INTO projects(name, path, path_norm, created_at) VALUES ('TestProj', ?1, ?2, ?3)",
            rusqlite::params![
                proj_dir.to_string_lossy().to_string(),
                av_core::pathnorm::normalize_path(&proj_dir.to_string_lossy()),
                now
            ],
        )
        .unwrap();
        let proj_id = conn.last_insert_rowid();

        conn.execute(
            "INSERT INTO project_imports(project_id, item_id, asset_id, imported_at) VALUES (?1, ?2, ?3, ?4)",
            rusqlite::params![proj_id, src_item, a1, now],
        )
        .unwrap();
        let pi_id = conn.last_insert_rowid();

        conn.execute(
            "INSERT INTO project_refs(project_id, item_id, asset_id, guid, file_path, scanned_at) VALUES (?1, ?2, ?3, 'guid-abc-123', 'Assets/Foo.prefab', ?4)",
            rusqlite::params![proj_id, src_item, a1, now],
        )
        .unwrap();

        conn.execute(
            "INSERT INTO asset_version_links(item_id, asset_a_id, asset_b_id, relation, basis, state, created_at, updated_at) \
             VALUES (?1, ?2, ?3, 'b_newer', 'manual', 'confirmed', ?4, ?4)",
            rusqlite::params![src_item, a1, a2, now],
        )
        .unwrap();
        let link_id = conn.last_insert_rowid();

        (src_item, dst_item, a1, a2, unit_id, pi_id, link_id, proj_id)
    };

    // Fetch ownership revision first
    let own_info: Value = c
        .get(format!("{base}/api/library-health/ownership"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let revision = own_info["candidates"]
        .as_array()
        .and_then(|arr| arr.iter().find(|x| x["itemId"].as_i64() == Some(src_item)))
        .and_then(|x| x["revision"].as_str())
        .unwrap_or_else(|| panic!("ownership revision not found in {own_info}"))
        .to_string();

    // Execute ownership_split
    let split_res = c
        .post(format!("{base}/api/library-health/ownership"))
        .json(&json!({
            "itemId": src_item,
            "revision": revision,
            "assetIds": [a1, a2],
            "destination": { "mode": "existing", "itemId": dst_item }
        }))
        .send()
        .await
        .unwrap();
    let split_status = split_res.status();
    let split_text = split_res.text().await.unwrap();
    assert!(split_status.is_success(), "split failed: {split_status} body={split_text}");
    let split_body: Value = serde_json::from_str(&split_text).unwrap();
    let undo_id = split_body["undoId"].as_i64().expect("undoId");

    // Verify all 5 tables moved to dst_item
    {
        let conn = handle.state.db.conn().unwrap();
        let a1_item: i64 = conn.query_row("SELECT item_id FROM assets WHERE id=?1", [a1], |r| r.get(0)).unwrap();
        let u_item: i64 = conn.query_row("SELECT item_id FROM asset_units WHERE id=?1", [unit_id], |r| r.get(0)).unwrap();
        let pi_item: i64 = conn.query_row("SELECT item_id FROM project_imports WHERE id=?1", [pi_id], |r| r.get(0)).unwrap();
        let pref_item: i64 = conn.query_row("SELECT item_id FROM project_refs WHERE project_id=?1 AND guid='guid-abc-123'", [proj_id], |r| r.get(0)).unwrap();
        let link_item: i64 = conn.query_row("SELECT item_id FROM asset_version_links WHERE id=?1", [link_id], |r| r.get(0)).unwrap();
        assert_eq!(a1_item, dst_item);
        assert_eq!(u_item, dst_item);
        assert_eq!(pi_item, dst_item);
        assert_eq!(pref_item, dst_item);
        assert_eq!(link_item, dst_item);
    }

    // Verify ownership_split rejects skip_conflicts (UNDO_ATOMIC_ONLY)
    let split_skip = c
        .post(format!("{base}/api/undo/{undo_id}"))
        .json(&json!({ "confirm": true, "mode": "skip_conflicts" }))
        .send()
        .await
        .unwrap();
    assert_eq!(split_skip.status(), reqwest::StatusCode::CONFLICT);
    let split_skip_body: Value = split_skip.json().await.unwrap();
    assert_eq!(split_skip_body["error"]["details"]["code"].as_str(), Some("UNDO_ATOMIC_ONLY"));

    // Undo the split
    let undo_res = c
        .post(format!("{base}/api/undo/{undo_id}"))
        .json(&json!({ "confirm": true }))
        .send()
        .await
        .unwrap();
    assert!(undo_res.status().is_success(), "undo failed: {:?}", undo_res.text().await);

    // Verify all 5 tables restored to src_item
    {
        let conn = handle.state.db.conn().unwrap();
        let a1_item: i64 = conn.query_row("SELECT item_id FROM assets WHERE id=?1", [a1], |r| r.get(0)).unwrap();
        let a2_item: i64 = conn.query_row("SELECT item_id FROM assets WHERE id=?1", [a2], |r| r.get(0)).unwrap();
        let u_item: i64 = conn.query_row("SELECT item_id FROM asset_units WHERE id=?1", [unit_id], |r| r.get(0)).unwrap();
        let pi_item: i64 = conn.query_row("SELECT item_id FROM project_imports WHERE id=?1", [pi_id], |r| r.get(0)).unwrap();
        let pref_item: i64 = conn.query_row("SELECT item_id FROM project_refs WHERE project_id=?1 AND guid='guid-abc-123'", [proj_id], |r| r.get(0)).unwrap();
        let link_item: i64 = conn.query_row("SELECT item_id FROM asset_version_links WHERE id=?1", [link_id], |r| r.get(0)).unwrap();
        assert_eq!(a1_item, src_item);
        assert_eq!(a2_item, src_item);
        assert_eq!(u_item, src_item);
        assert_eq!(pi_item, src_item);
        assert_eq!(pref_item, src_item);
        assert_eq!(link_item, src_item);
    }

    // Trashing dst_item must block redo with 409 REDO_STALE instead of moving assets into a trashed item
    {
        let conn = handle.state.db.conn().unwrap();
        conn.execute("UPDATE items SET status = 'trashed' WHERE id = ?1", [dst_item]).unwrap();
    }
    let blocked_redo = c
        .post(format!("{base}/api/undo/{undo_id}/redo"))
        .json(&json!({ "confirm": true }))
        .send()
        .await
        .unwrap();
    assert_eq!(blocked_redo.status(), reqwest::StatusCode::CONFLICT);
    let blocked_redo_body: Value = blocked_redo.json().await.unwrap();
    assert_eq!(blocked_redo_body["error"]["details"]["code"].as_str(), Some("REDO_STALE"));

    // Restore dst_item -> redo succeeds cleanly across all 5 tables
    {
        let conn = handle.state.db.conn().unwrap();
        conn.execute("UPDATE items SET status = 'active' WHERE id = ?1", [dst_item]).unwrap();
    }
    let redo_res = c
        .post(format!("{base}/api/undo/{undo_id}/redo"))
        .json(&json!({ "confirm": true }))
        .send()
        .await
        .unwrap();
    assert!(redo_res.status().is_success(), "ownership_split redo failed: {:?}", redo_res.text().await);
    {
        let conn = handle.state.db.conn().unwrap();
        let a1_item: i64 = conn.query_row("SELECT item_id FROM assets WHERE id=?1", [a1], |r| r.get(0)).unwrap();
        let link_item: i64 = conn.query_row("SELECT item_id FROM asset_version_links WHERE id=?1", [link_id], |r| r.get(0)).unwrap();
        assert_eq!(a1_item, dst_item);
        assert_eq!(link_item, dst_item);
    }

    handle.shutdown().await;
}

/// 10. Phase 1 Undo regression E2E: batch_item_tags & post_category_review tag undo.
#[tokio::test]
async fn e2e_batch_item_tags_and_category_review_undo() {
    let tmp = TempDir::new().unwrap();
    let handle = boot_test_server(tmp.path()).await;
    let c = client();
    let base = handle.url.clone();

    let (item_id, tag_id) = {
        let conn = handle.state.db.conn().unwrap();
        let now = av_db::repo::now_iso();
        conn.execute(
            "INSERT INTO items(uid, source_site, title, status, created_at, updated_at) VALUES ('tag-undo-1', 'local', 'Tag Test Outfit', 'active', ?1, ?1)",
            [&now],
        )
        .unwrap();
        let item_id = conn.last_insert_rowid();
        conn.execute("INSERT INTO tags(name) VALUES ('summer')", []).unwrap();
        let tag_id = conn.last_insert_rowid();
        (item_id, tag_id)
    };

    // 1. batch_item_tags add -> undo -> tag removed
    let add_res: Value = c
        .post(format!("{base}/api/items/tags/batch"))
        .json(&json!({ "itemIds": [item_id], "tagId": tag_id, "mode": "add" }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let add_undo_id = add_res["undoId"].as_i64().unwrap_or_else(|| panic!("batch add must return undoId, got: {add_res}"));

    let undo_add = c
        .post(format!("{base}/api/undo/{add_undo_id}"))
        .json(&json!({ "confirm": true }))
        .send()
        .await
        .unwrap();
    assert!(undo_add.status().is_success(), "batch_item_tags add undo failed");
    {
        let conn = handle.state.db.conn().unwrap();
        let cnt: i64 = conn
            .query_row("SELECT COUNT(*) FROM item_tags WHERE item_id=?1 AND tag_id=?2", rusqlite::params![item_id, tag_id], |r| r.get(0))
            .unwrap();
        assert_eq!(cnt, 0, "tag should be removed after undo");
    }

    // 2. post_category_review with category + tags -> undo -> both category and tag reverted
    let rev_res: Value = c
        .post(format!("{base}/api/categories/review"))
        .json(&json!({
            "choices": [{
                "itemId": item_id,
                "categoryId": "clothing",
                "tags": ["winter-coat"]
            }]
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let rev_undo_id = rev_res["undoId"].as_i64().expect("category review must return undoId");

    let undo_rev = c
        .post(format!("{base}/api/undo/{rev_undo_id}"))
        .json(&json!({ "confirm": true }))
        .send()
        .await
        .unwrap();
    assert!(undo_rev.status().is_success(), "category review undo failed");
    {
        let conn = handle.state.db.conn().unwrap();
        let cat_id: Option<String> = conn
            .query_row("SELECT cat_id FROM items WHERE id=?1", [item_id], |r| r.get(0))
            .unwrap();
        let tag_cnt: i64 = conn
            .query_row("SELECT COUNT(*) FROM item_tags WHERE item_id=?1", [item_id], |r| r.get(0))
            .unwrap();
        assert_eq!(cat_id, None, "category should be reverted");
        assert_eq!(tag_cnt, 0, "tags added during category review should be reverted");
    }

    handle.shutdown().await;
}

#[tokio::test]
async fn e2e_batch_universal_and_undo() {
    let tmp = TempDir::new().unwrap();
    let handle = boot_test_server(tmp.path()).await;
    let c = client();
    let base = handle.url.clone();

    let item_id = {
        let conn = handle.state.db.conn().unwrap();
        let now = av_db::repo::now_iso();
        conn.execute(
            "INSERT INTO items(uid, title, status, is_universal, universal_source, created_at, updated_at) \
             VALUES ('univ-undo-1', 'Universal Test Asset', 'active', 0, NULL, ?1, ?1)",
            [&now],
        )
        .unwrap();
        conn.last_insert_rowid()
    };

    let res: Value = c
        .post(format!("{base}/api/items/batch-universal"))
        .json(&json!({ "itemIds": [item_id], "isUniversal": true }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(res["updated"].as_u64(), Some(1));
    let undo_id = res["undoId"].as_i64().expect("batch-universal must return undoId");

    {
        let conn = handle.state.db.conn().unwrap();
        let (univ, src): (i64, Option<String>) = conn
            .query_row(
                "SELECT is_universal, universal_source FROM items WHERE id = ?1",
                [item_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(univ, 1);
        assert_eq!(src.as_deref(), Some("manual"));
    }

    let undo_resp = c
        .post(format!("{base}/api/undo/{undo_id}"))
        .json(&json!({ "confirm": true }))
        .send()
        .await
        .unwrap();
    assert!(undo_resp.status().is_success(), "undo of batch-universal must succeed");

    {
        let conn = handle.state.db.conn().unwrap();
        let (univ, src): (i64, Option<String>) = conn
            .query_row(
                "SELECT is_universal, universal_source FROM items WHERE id = ?1",
                [item_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(univ, 0, "is_universal must be restored to 0");
        assert_eq!(src, None, "universal_source must be restored to NULL");
    }

    handle.shutdown().await;
}

#[tokio::test]
async fn e2e_reclassify_categories_and_undo() {
    let tmp = TempDir::new().unwrap();
    let handle = boot_test_server(tmp.path()).await;
    let c = client();
    let base = handle.url.clone();

    let item_id = {
        let conn = handle.state.db.conn().unwrap();
        let now = av_db::repo::now_iso();
        conn.execute(
            "INSERT INTO items(uid, title, status, cat_id, created_at, updated_at) \
             VALUES ('reclass-undo-1', '【VRChat】ロングヘア髪型 Hairstyle Hair', 'active', NULL, ?1, ?1)",
            [&now],
        )
        .unwrap();
        conn.last_insert_rowid()
    };

    let res: Value = c
        .post(format!("{base}/api/categories/reclassify"))
        .json(&json!({ "itemIds": [item_id], "apply": true }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(res["scanned"].as_u64(), Some(1));
    let undo_id = res["undoId"]
        .as_i64()
        .unwrap_or_else(|| panic!("reclassify must return undoId, got: {res}"));

    {
        let conn = handle.state.db.conn().unwrap();
        let (cat_id, sug_id): (Option<String>, Option<String>) = conn
            .query_row(
                "SELECT cat_id, cat_suggest_id FROM items WHERE id = ?1",
                [item_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert!(
            cat_id.is_some() || sug_id.is_some(),
            "reclassify must actually classify or suggest before testing undo"
        );
    }

    let undo_resp = c
        .post(format!("{base}/api/undo/{undo_id}"))
        .json(&json!({ "confirm": true }))
        .send()
        .await
        .unwrap();
    assert!(undo_resp.status().is_success(), "undo of category reclassify must succeed");

    {
        let conn = handle.state.db.conn().unwrap();
        let (cat_id, sug_id): (Option<String>, Option<String>) = conn
            .query_row(
                "SELECT cat_id, cat_suggest_id FROM items WHERE id = ?1",
                [item_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(cat_id, None, "cat_id must be restored to NULL after undo");
        assert_eq!(sug_id, None, "cat_suggest_id must be restored to NULL after undo");
    }

    handle.shutdown().await;
}

#[tokio::test]
async fn e2e_partial_undo_redo_and_retention_pruning() {
    let tmp = TempDir::new().unwrap();
    let handle = boot_test_server(tmp.path()).await;
    let c = client();
    let base = handle.url.clone();

    let (item1, item2, item3) = {
        let conn = handle.state.db.conn().unwrap();
        let now = av_db::repo::now_iso();
        conn.execute(
            "INSERT INTO items(uid, title, status, is_universal, created_at, updated_at) VALUES ('p3-1', 'A', 'active', 0, ?1, ?1)",
            [&now],
        ).unwrap();
        let i1 = conn.last_insert_rowid();
        conn.execute(
            "INSERT INTO items(uid, title, status, is_universal, created_at, updated_at) VALUES ('p3-2', 'B', 'active', 0, ?1, ?1)",
            [&now],
        ).unwrap();
        let i2 = conn.last_insert_rowid();
        conn.execute(
            "INSERT INTO items(uid, title, status, is_universal, created_at, updated_at) VALUES ('p3-3', 'C', 'active', 0, ?1, ?1)",
            [&now],
        ).unwrap();
        let i3 = conn.last_insert_rowid();
        (i1, i2, i3)
    };

    // Batch set universal on all 3 items
    let batch: Value = c
        .post(format!("{base}/api/items/batch-universal"))
        .json(&json!({ "itemIds": [item1, item2, item3], "isUniversal": true }))
        .send().await.unwrap().json().await.unwrap();
    let undo_id = batch["undoId"].as_i64().expect("undoId");

    // Mutate item2 externally so it conflicts on undo
    {
        let conn = handle.state.db.conn().unwrap();
        conn.execute("UPDATE items SET is_universal = 0, universal_source = 'auto' WHERE id = ?1", [item2]).unwrap();
    }

    // Strict undo must fail 409 UNDO_STALE with applicable=2 & skipped=1
    let strict_resp = c
        .post(format!("{base}/api/undo/{undo_id}"))
        .json(&json!({ "confirm": true, "mode": "strict" }))
        .send().await.unwrap();
    assert_eq!(strict_resp.status(), reqwest::StatusCode::CONFLICT);
    let strict_body: Value = strict_resp.json().await.unwrap();
    assert_eq!(strict_body["error"]["details"]["code"].as_str(), Some("UNDO_STALE"));
    assert_eq!(strict_body["error"]["details"]["applicable"].as_u64(), Some(2));
    assert_eq!(strict_body["error"]["details"]["skipped"].as_u64(), Some(1));

    // Partial undo (skip_conflicts) must restore item1 & item3, skip item2
    let partial_resp: Value = c
        .post(format!("{base}/api/undo/{undo_id}"))
        .json(&json!({ "confirm": true, "mode": "skip_conflicts" }))
        .send().await.unwrap().json().await.unwrap();
    assert_eq!(partial_resp["undone"].as_bool(), Some(true));
    assert_eq!(partial_resp["restored"].as_u64(), Some(2));
    assert_eq!(partial_resp["skipped"].as_u64(), Some(1));

    // GET /api/undo?includeUndone=1 must include the undone operation
    let hist: Value = c
        .get(format!("{base}/api/undo?includeUndone=1"))
        .send().await.unwrap().json().await.unwrap();
    assert!(hist["operations"].as_array().unwrap().iter().any(|op| op["id"].as_i64() == Some(undo_id) && op["status"].as_str() == Some("undone")));

    // Verify items_fts still indexes item1 after undo (regression check for sync_items_fts)
    {
        let conn = handle.state.db.conn().unwrap();
        let fts_hits: i64 = conn
            .query_row("SELECT COUNT(*) FROM items_fts WHERE rowid = ?1", [item1], |r| r.get(0))
            .unwrap();
        assert_eq!(fts_hits, 1, "item1 must remain in items_fts after undo");
    }

    // Mutate item3 before redo -> partial redo (skip_conflicts) applies ONLY item1, preserving applied_indices=[0]
    {
        let conn = handle.state.db.conn().unwrap();
        conn.execute("UPDATE items SET is_universal = 1, universal_source = 'auto' WHERE id = ?1", [item3]).unwrap();
    }
    let strict_redo = c
        .post(format!("{base}/api/undo/{undo_id}/redo"))
        .json(&json!({ "confirm": true, "mode": "strict" }))
        .send().await.unwrap();
    assert_eq!(strict_redo.status(), reqwest::StatusCode::CONFLICT);
    let strict_redo_body: Value = strict_redo.json().await.unwrap();
    assert_eq!(strict_redo_body["error"]["details"]["code"].as_str(), Some("REDO_STALE"));
    assert_eq!(strict_redo_body["error"]["details"]["applicable"].as_u64(), Some(1));

    let partial_redo: Value = c
        .post(format!("{base}/api/undo/{undo_id}/redo"))
        .json(&json!({ "confirm": true, "mode": "skip_conflicts" }))
        .send().await.unwrap().json().await.unwrap();
    assert_eq!(partial_redo["redone"].as_bool(), Some(true));
    assert_eq!(partial_redo["restored"].as_u64(), Some(1));
    assert_eq!(partial_redo["skipped"].as_u64(), Some(1));

    // Subsequent strict undo must ONLY undo item1 (not fail on diverged item2/item3!)
    let second_undo: Value = c
        .post(format!("{base}/api/undo/{undo_id}"))
        .json(&json!({ "confirm": true, "mode": "strict" }))
        .send().await.unwrap().json().await.unwrap();
    assert_eq!(second_undo["undone"].as_bool(), Some(true));
    assert_eq!(second_undo["restored"].as_u64(), Some(1));
    assert_eq!(second_undo["skipped"].as_u64(), Some(0));

    {
        let conn = handle.state.db.conn().unwrap();
        let u1: i64 = conn.query_row("SELECT is_universal FROM items WHERE id=?1", [item1], |r| r.get(0)).unwrap();
        let u2: i64 = conn.query_row("SELECT is_universal FROM items WHERE id=?1", [item2], |r| r.get(0)).unwrap();
        let u3: i64 = conn.query_row("SELECT is_universal FROM items WHERE id=?1", [item3], |r| r.get(0)).unwrap();
        assert_eq!((u1, u2, u3), (0, 0, 1));
    }

    // All-conflict redo returns 409 REDO_STALE with applicable=0
    {
        let conn = handle.state.db.conn().unwrap();
        conn.execute("UPDATE items SET is_universal = 1, universal_source = 'auto' WHERE id = ?1", [item1]).unwrap();
    }
    let zero_applicable = c
        .post(format!("{base}/api/undo/{undo_id}/redo"))
        .json(&json!({ "confirm": true, "mode": "strict" }))
        .send().await.unwrap();
    assert_eq!(zero_applicable.status(), reqwest::StatusCode::CONFLICT);
    let zero_body: Value = zero_applicable.json().await.unwrap();
    assert_eq!(zero_body["error"]["details"]["applicable"].as_u64(), Some(0));

    // Retention pruning & >200-change chunking
    {
        let conn = handle.state.db.conn().unwrap();
        let old_ts = "2020-01-01T00:00:00.000Z";
        conn.execute(
            "INSERT INTO undo_operations(kind, label, created_at, status, payload_json, applied_by) \
             VALUES ('test_old', 'expired', ?1, 'available', '{\"version\":1,\"changes\":[]}', 'user')",
            [old_ts],
        ).unwrap();
        let old_id = conn.last_insert_rowid();
        let now = av_db::repo::now_iso();
        for n in 0..205 {
            conn.execute(
                "INSERT INTO undo_operations(kind, label, created_at, status, payload_json, applied_by) \
                 VALUES ('test_bulk', ?1, ?2, 'available', '{\"version\":1,\"changes\":[]}', 'user')",
                rusqlite::params![format!("bulk-{n}"), &now],
            ).unwrap();
        }
        let chunked_changes: Vec<Value> = (0..210)
            .map(|_| json!({ "table": "items", "key": { "id": item1 }, "before": { "is_universal": 1 }, "after": { "is_universal": 1 }, "columns": ["is_universal"] }))
            .collect();
        let chunk_op_id = av_server::routes::domain_a::common::record_undo(
            &conn,
            "test_chunked",
            "trigger chunk + prune via record_undo",
            &chunked_changes,
        )
        .expect("chunked record_undo must return id");
        let chunk_cnt: i64 = conn
            .query_row("SELECT COUNT(*) FROM undo_operation_chunks WHERE operation_id = ?1", [chunk_op_id], |r| r.get(0))
            .unwrap();
        assert_eq!(chunk_cnt, 1, "210 changes must spill 10 changes into 1 chunk row");
        let total: i64 = conn.query_row("SELECT COUNT(*) FROM undo_operations", [], |r| r.get(0)).unwrap();
        assert!(total <= 200, "retention pruning must cap undo_operations at 200 rows, got {total}");
        let old_exists: i64 = conn.query_row("SELECT COUNT(*) FROM undo_operations WHERE id=?1", [old_id], |r| r.get(0)).unwrap();
        assert_eq!(old_exists, 0, "expired row older than 30 days must be pruned");
    }

    handle.shutdown().await;
}

#[tokio::test]
async fn e2e_undo_hardening_category_status_parent_fk_and_empty_cols() {
    let tmp = TempDir::new().unwrap();
    let handle = boot_test_server(tmp.path()).await;
    let c = client();
    let base = handle.url.clone();

    let (inbox_item, tag_item1, tag_item2, tag_id) = {
        let conn = handle.state.db.conn().unwrap();
        let now = av_db::repo::now_iso();
        let root_dir = tmp.path().join("undo-harden-root");
        std::fs::create_dir_all(&root_dir).unwrap();
        conn.execute(
            "INSERT INTO library_roots(path, path_norm, mode, enabled, created_at) VALUES (?1, ?2, 'index_in_place', 1, ?3)",
            rusqlite::params![
                root_dir.to_string_lossy().to_string(),
                av_core::pathnorm::normalize_path(&root_dir.to_string_lossy()),
                now
            ],
        ).unwrap();
        let root_id = conn.last_insert_rowid();
        // Inbox item that already has source_url, cover, present asset & universal flag so setting category auto-promotes it to 'active'
        conn.execute(
            "INSERT INTO items(uid, source_site, source_item_id, source_url, title, status, is_universal, created_at, updated_at) \
             VALUES ('cat-inbox-1', 'booth', '123456', 'https://booth.pm/ja/items/123456', 'Auto Promote Item', 'inbox', 1, ?1, ?1)",
            [&now],
        ).unwrap();
        let inbox_item = conn.last_insert_rowid();
        let p_a = root_dir.join("a.zip").to_string_lossy().to_string();
        conn.execute(
            "INSERT INTO assets(item_id, kind, container, path, path_norm, root_id, size, status, discovered_by, first_seen, index_state) \
             VALUES (?1, 'archive', 'zip', ?2, ?3, ?4, 10, 'present', 'manual', ?5, 'done')",
            rusqlite::params![inbox_item, p_a, av_core::pathnorm::normalize_path(&p_a), root_id, now],
        ).unwrap();
        conn.execute(
            "INSERT INTO item_images(item_id, role, origin, file_path, thumb_path, position, created_at) \
             VALUES (?1, 'cover', 'local', 'c.png', 't.png', 0, ?2)",
            rusqlite::params![inbox_item, now],
        ).unwrap();
        let cov = conn.last_insert_rowid();
        conn.execute("UPDATE items SET cover_image_id = ?1 WHERE id = ?2", rusqlite::params![cov, inbox_item]).unwrap();

        conn.execute(
            "INSERT INTO items(uid, source_site, title, status, created_at, updated_at) \
             VALUES ('fk-tag-1', 'local', 'FK Tag Item 1', 'active', ?1, ?1)",
            [&now],
        ).unwrap();
        let t1 = conn.last_insert_rowid();
        conn.execute(
            "INSERT INTO items(uid, source_site, title, status, created_at, updated_at) \
             VALUES ('fk-tag-2', 'local', 'FK Tag Item 2', 'active', ?1, ?1)",
            [&now],
        ).unwrap();
        let t2 = conn.last_insert_rowid();
        conn.execute("INSERT INTO tags(name) VALUES ('temp-tag')", []).unwrap();
        let tag_id = conn.last_insert_rowid();
        conn.execute("INSERT INTO item_tags(item_id, tag_id, source) VALUES (?1, ?2, 'auto')", rusqlite::params![t1, tag_id]).unwrap();
        conn.execute("INSERT INTO item_tags(item_id, tag_id, source) VALUES (?1, ?2, 'auto')", rusqlite::params![t2, tag_id]).unwrap();
        (inbox_item, t1, t2, tag_id)
    };

    // 1. batch_item_category auto-promotes inbox -> active; undo must restore BOTH cat_id=NULL AND status='inbox'
    let cat_res: Value = c
        .post(format!("{base}/api/items/category/batch"))
        .json(&json!({ "itemIds": [inbox_item], "mode": "set", "categoryId": "clothing" }))
        .send().await.unwrap().json().await.unwrap();
    let cat_undo_id = cat_res["undoId"].as_i64().expect("batch_item_category must return undoId");
    {
        let conn = handle.state.db.conn().unwrap();
        let st: String = conn.query_row("SELECT status FROM items WHERE id = ?1", [inbox_item], |r| r.get(0)).unwrap();
        assert_eq!(st, "active", "setting category on ready inbox item must auto-promote");
    }
    let undo_cat = c
        .post(format!("{base}/api/undo/{cat_undo_id}"))
        .json(&json!({ "confirm": true }))
        .send().await.unwrap();
    assert!(undo_cat.status().is_success());
    {
        let conn = handle.state.db.conn().unwrap();
        let (st, cid): (String, Option<String>) = conn
            .query_row("SELECT status, cat_id FROM items WHERE id = ?1", [inbox_item], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap();
        assert_eq!(st, "inbox", "undoing batch_item_category must revert auto-promoted status back to inbox");
        assert_eq!(cid, None);
    }

    // 2. Removing tags and then deleting one parent item must yield 409 parent_missing (NOT 500) and allow skip_conflicts
    let rem_res: Value = c
        .post(format!("{base}/api/items/tags/batch"))
        .json(&json!({ "itemIds": [tag_item1, tag_item2], "tagId": tag_id, "mode": "remove" }))
        .send().await.unwrap().json().await.unwrap();
    let tag_undo_id = rem_res["undoId"].as_i64().expect("tag remove undoId");
    {
        let conn = handle.state.db.conn().unwrap();
        conn.execute("DELETE FROM items WHERE id = ?1", [tag_item1]).unwrap();
    }
    let strict_fk = c
        .post(format!("{base}/api/undo/{tag_undo_id}"))
        .json(&json!({ "confirm": true, "mode": "strict" }))
        .send().await.unwrap();
    assert_eq!(strict_fk.status(), reqwest::StatusCode::CONFLICT, "missing parent must be 409, not 500");
    let strict_fk_body: Value = strict_fk.json().await.unwrap();
    assert_eq!(strict_fk_body["error"]["details"]["applicable"].as_u64(), Some(1));

    let skip_fk: Value = c
        .post(format!("{base}/api/undo/{tag_undo_id}"))
        .json(&json!({ "confirm": true, "mode": "skip_conflicts" }))
        .send().await.unwrap().json().await.unwrap();
    assert_eq!(skip_fk["undone"].as_bool(), Some(true));
    assert_eq!(skip_fk["restored"].as_u64(), Some(1));
    assert_eq!(skip_fk["skipped"].as_u64(), Some(1));

    // 3. Corrupt empty columns on non-relation table must return 409 (never 500 invalid SQL)
    let bad_op_id = {
        let conn = handle.state.db.conn().unwrap();
        let payload = json!({
            "version": 1,
            "changes": [{
                "table": "items",
                "key": { "id": tag_item2 },
                "columns": [],
                "before": { "status": "active" },
                "after": { "status": "active" }
            }]
        });
        conn.execute(
            "INSERT INTO undo_operations(kind, label, created_at, status, payload_json, applied_by) \
             VALUES ('corrupt_empty_cols', 'corrupt', ?1, 'available', ?2, 'user')",
            rusqlite::params![av_db::repo::now_iso(), payload.to_string()],
        ).unwrap();
        conn.last_insert_rowid()
    };
    let bad_resp = c
        .post(format!("{base}/api/undo/{bad_op_id}"))
        .json(&json!({ "confirm": true }))
        .send().await.unwrap();
    assert_eq!(bad_resp.status(), reqwest::StatusCode::CONFLICT, "empty columns on non-relation must return 409, not 500");

    handle.shutdown().await;
}

#[tokio::test]
async fn e2e_step_undo_redo_everyday_single_item_and_trash_stack() {
    let tmp = TempDir::new().unwrap();
    let handle = boot_test_server(tmp.path()).await;
    let c = client();
    let base = handle.url.clone();

    let (item_id, avatar_id) = {
        let conn = handle.state.db.conn().unwrap();
        let now = av_db::repo::now_iso();
        conn.execute(
            "INSERT INTO items(uid, source_site, title, status, favorite, notes, created_at, updated_at) \
             VALUES ('step-undo-1', 'local', 'Orig Title', 'active', 0, '', ?1, ?1)",
            [&now],
        ).unwrap();
        let iid = conn.last_insert_rowid();
        conn.execute(
            "INSERT INTO avatars(name, name_norm, owned, created_at, updated_at) VALUES ('Manuka', 'manuka', 1, ?1, ?1)",
            [&now],
        ).unwrap();
        let aid = conn.last_insert_rowid();
        (iid, aid)
    };

    // Step 1: Favorite toggle
    let r1 = c.patch(format!("{base}/api/items/{item_id}")).json(&json!({ "favorite": 1 })).send().await.unwrap();
    assert!(r1.status().is_success());
    // Step 2: Edit notes
    let r2 = c.patch(format!("{base}/api/items/{item_id}")).json(&json!({ "notes": "my note" })).send().await.unwrap();
    assert!(r2.status().is_success());
    // Step 3: Set category
    let r3 = c.post(format!("{base}/api/items/{item_id}/category")).json(&json!({ "categoryId": "clothing" })).send().await.unwrap();
    assert!(r3.status().is_success());
    // Step 4: Add tag
    let r4 = c.post(format!("{base}/api/items/{item_id}/tags")).json(&json!({ "tags": ["casual"] })).send().await.unwrap();
    assert!(r4.status().is_success());
    // Step 5: Add avatar
    let r5 = c.post(format!("{base}/api/items/{item_id}/avatars")).json(&json!({ "avatarIds": [avatar_id], "match": "direct" })).send().await.unwrap();
    assert!(r5.status().is_success());
    // Step 6: Batch soft-trash (returns undoId)
    let r6: Value = c
        .post(format!("{base}/api/items/batch-delete"))
        .json(&json!({ "itemIds": [item_id] }))
        .send().await.unwrap().json().await.unwrap();
    assert_eq!(r6["deleted"].as_u64(), Some(1));
    assert!(r6["undoId"].as_i64().is_some(), "soft batch-delete must return undoId");

    // Fetch all 6 available ops (LIFO order: id DESC)
    let ops_resp: Value = c.get(format!("{base}/api/undo")).send().await.unwrap().json().await.unwrap();
    let ops = ops_resp["operations"].as_array().unwrap();
    assert_eq!(ops.len(), 6, "all 6 single-step / trash operations must be recorded in undo_operations");

    // Simulate pressing Ctrl+Z 6 times in LIFO order
    let mut undone_ids = Vec::new();
    for op in ops {
        let oid = op["id"].as_i64().unwrap();
        let u = c
            .post(format!("{base}/api/undo/{oid}"))
            .json(&json!({ "confirm": true, "mode": "strict" }))
            .send().await.unwrap();
        assert!(u.status().is_success(), "step undo #{oid} ({}) failed: {:?}", op["label"], u.text().await);
        undone_ids.push(oid);
    }

    // Verify item is 100% back to initial state
    {
        let conn = handle.state.db.conn().unwrap();
        let (status, fav, notes, cat_id): (String, i64, Option<String>, Option<String>) = conn
            .query_row(
                "SELECT status, favorite, notes, cat_id FROM items WHERE id = ?1",
                [item_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            ).unwrap();
        let tag_cnt: i64 = conn.query_row("SELECT COUNT(*) FROM item_tags WHERE item_id = ?1", [item_id], |r| r.get(0)).unwrap();
        let av_cnt: i64 = conn.query_row("SELECT COUNT(*) FROM item_avatars WHERE item_id = ?1", [item_id], |r| r.get(0)).unwrap();
        assert_eq!(status, "active");
        assert_eq!(fav, 0);
        assert_eq!(notes.as_deref(), Some(""));
        assert_eq!(cat_id, None);
        assert_eq!(tag_cnt, 0);
        assert_eq!(av_cnt, 0);
    }

    // Simulate pressing Ctrl+Y 6 times in reverse-LIFO order (reapplying Step 1 -> Step 6)
    for &oid in undone_ids.iter().rev() {
        let rd = c
            .post(format!("{base}/api/undo/{oid}/redo"))
            .json(&json!({ "confirm": true, "mode": "strict" }))
            .send().await.unwrap();
        assert!(rd.status().is_success(), "step redo #{oid} failed: {:?}", rd.text().await);
    }

    // Verify item is back to post-Step-6 state
    {
        let conn = handle.state.db.conn().unwrap();
        let (status, fav, notes, cat_id): (String, i64, Option<String>, Option<String>) = conn
            .query_row(
                "SELECT status, favorite, notes, cat_id FROM items WHERE id = ?1",
                [item_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            ).unwrap();
        let tag_cnt: i64 = conn.query_row("SELECT COUNT(*) FROM item_tags WHERE item_id = ?1", [item_id], |r| r.get(0)).unwrap();
        let av_cnt: i64 = conn.query_row("SELECT COUNT(*) FROM item_avatars WHERE item_id = ?1", [item_id], |r| r.get(0)).unwrap();
        assert_eq!(status, "trashed");
        assert_eq!(fav, 1);
        assert_eq!(notes.as_deref(), Some("my note"));
        assert_eq!(cat_id.as_deref(), Some("clothing"));
        assert_eq!(tag_cnt, 1);
        assert_eq!(av_cnt, 1);
    }

    handle.shutdown().await;
}

/// 11. Phase 1 AI classification + compatible avatar suggestion E2E (mock OpenAI server):
///     - Single-item suggest writes cat_suggest_id, links registered avatar, adds unregistered candidate, and supports Undo.
///     - Manual-locked item (cat_source='manual', universal_source='manual') is protected even with apply=true.
///     - Batch endpoint enqueues `ai_classify` job and worker executes it with progress updates.
#[tokio::test]
async fn e2e_ai_classify_single_and_batch_with_mock_llm() {
    use axum::{routing::post as axum_post, Json as AxumJson, Router as AxumRouter};

    // Start local mock OpenAI chat completions server
    let mock_app = AxumRouter::new().route(
        "/v1/chat/completions",
        axum_post(|| async {
            AxumJson(json!({
                "id": "chatcmpl-mock-1",
                "choices": [{
                    "index": 0,
                    "message": {
                        "role": "assistant",
                        "content": "{\"cat_id\":\"clothing\",\"cat_sub_id\":null,\"cat_confidence\":0.92,\"is_universal\":false,\"avatars\":[{\"name\":\"Shinano\",\"confidence\":0.95,\"evidence\":\"Title mentions Shinano\"},{\"name\":\"Mamehinata\",\"confidence\":0.88,\"evidence\":\"Compatible with Mamehinata\"}],\"reason\":\"Summer dress outfit for Shinano\"}"
                    }
                }]
            }))
        }),
    );
    let mock_listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let mock_addr = mock_listener.local_addr().unwrap();
    let mock_task = tokio::spawn(async move {
        let _ = axum::serve(mock_listener, mock_app).await;
    });

    let tmp = TempDir::new().unwrap();
    let handle = boot_test_server(tmp.path()).await;
    let c = client();
    let base = handle.url.clone();

    // Pause background worker so we can drive batch job deterministically
    let _ = c.post(format!("{base}/api/pipeline/pause")).send().await.unwrap();

    // Configure AI settings pointing to our local mock server
    {
        let conn = handle.state.db.conn().unwrap();
        for (k, v) in [
            ("agent_api_base", format!("http://{mock_addr}/v1")),
            ("agent_api_key", "sk-test-mock".to_string()),
            ("agent_model", "mock-model".to_string()),
        ] {
            conn.execute(
                "INSERT INTO settings(key, value) VALUES (?1, ?2) \
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                rusqlite::params![k, v],
            )
            .unwrap();
        }
    }

    // Register Shinano in avatars table (Mamehinata remains unregistered -> goes to candidates)
    let av: Value = c
        .post(format!("{base}/api/avatars"))
        .json(&json!({ "name": "Shinano" }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let shinano_id = av["id"].as_i64().expect("shinano avatar id");

    // Seed 2 items: item_open (unclassified) and item_manual (manually locked)
    let (item_open, item_manual) = {
        let conn = handle.state.db.conn().unwrap();
        let now = av_db::repo::now_iso();
        conn.execute(
            "INSERT INTO items(uid, source_site, title, status, created_at, updated_at) \
             VALUES ('ai-cls-1', 'local', 'Summer Dress for Shinano', 'active', ?1, ?1)",
            [&now],
        )
        .unwrap();
        let id1 = conn.last_insert_rowid();
        conn.execute(
            "INSERT INTO items(uid, source_site, title, status, cat_id, cat_source, is_universal, universal_source, created_at, updated_at) \
             VALUES ('ai-cls-2', 'local', 'Locked Hair Asset', 'active', 'hair', 'manual', 1, 'manual', ?1, ?1)",
            [&now],
        )
        .unwrap();
        let id2 = conn.last_insert_rowid();
        (id1, id2)
    };

    // 1. Single-item suggest mode (apply=false)
    let resp1: Value = c
        .post(format!("{base}/api/items/{item_open}/ai-classify"))
        .json(&json!({ "apply": false }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(resp1["categoryId"].as_str(), Some("clothing"), "resp1={resp1}");
    assert_eq!(resp1["suggested"].as_bool(), Some(true));
    assert_eq!(resp1["applied"].as_bool(), Some(false));
    assert_eq!(resp1["avatarsLinked"].as_u64(), Some(1));
    assert_eq!(resp1["candidatesAdded"].as_u64(), Some(1));
    let undo_id = resp1["undoId"].as_i64().expect("undoId must be returned");

    {
        let conn = handle.state.db.conn().unwrap();
        let (cat_id, suggest_id): (Option<String>, Option<String>) = conn
            .query_row(
                "SELECT cat_id, cat_suggest_id FROM items WHERE id = ?1",
                [item_open],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(cat_id, None, "suggest mode must not overwrite cat_id");
        assert_eq!(suggest_id.as_deref(), Some("clothing"));
        let av_src: String = conn
            .query_row(
                "SELECT source FROM item_avatars WHERE item_id = ?1 AND avatar_id = ?2",
                rusqlite::params![item_open, shinano_id],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(av_src, "auto");
        let cand_cnt: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM item_avatar_candidates WHERE item_id = ?1 AND state = 'pending'",
                [item_open],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(cand_cnt, 1, "unregistered avatar must be added as pending candidate");
    }

    // 2. Undo single-item AI classification -> restores cat_suggest_id=NULL & removes AI avatar link
    let undo_res = c
        .post(format!("{base}/api/undo/{undo_id}"))
        .json(&json!({ "confirm": true, "mode": "strict" }))
        .send()
        .await
        .unwrap();
    assert!(undo_res.status().is_success(), "undo failed: {:?}", undo_res.text().await);
    {
        let conn = handle.state.db.conn().unwrap();
        let suggest_id: Option<String> = conn
            .query_row("SELECT cat_suggest_id FROM items WHERE id = ?1", [item_open], |r| r.get(0))
            .unwrap();
        let av_cnt: i64 = conn
            .query_row("SELECT COUNT(*) FROM item_avatars WHERE item_id = ?1", [item_open], |r| r.get(0))
            .unwrap();
        let cand_cnt_after: i64 = conn
            .query_row("SELECT COUNT(*) FROM item_avatar_candidates WHERE item_id = ?1", [item_open], |r| r.get(0))
            .unwrap();
        assert_eq!(suggest_id, None, "undo must clear cat_suggest_id");
        assert_eq!(av_cnt, 0, "undo must remove AI-linked item_avatars row");
        assert_eq!(cand_cnt_after, 0, "undo must remove AI-inserted item_avatar_candidates row");
    }

    // 3. Manual-locked item protection even with apply=true
    let resp2: Value = c
        .post(format!("{base}/api/items/{item_manual}/ai-classify"))
        .json(&json!({ "apply": true }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(resp2["protected"].as_bool(), Some(true), "manual item must be protected: {resp2}");
    assert_eq!(resp2["applied"].as_bool(), Some(false));
    {
        let conn = handle.state.db.conn().unwrap();
        let (cat_id, cat_source, is_univ): (Option<String>, Option<String>, i64) = conn
            .query_row(
                "SELECT cat_id, cat_source, is_universal FROM items WHERE id = ?1",
                [item_manual],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap();
        assert_eq!(cat_id.as_deref(), Some("hair"));
        assert_eq!(cat_source.as_deref(), Some("manual"));
        assert_eq!(is_univ, 1);
    }

    // 4. Batch enqueue + deterministic worker run with apply=true
    let batch_resp: Value = c
        .post(format!("{base}/api/items/ai-classify/batch"))
        .json(&json!({ "itemIds": [item_open], "apply": true }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let job_id = batch_resp["jobId"].as_i64().expect("batch jobId");
    let run_res = c
        .post(format!("{base}/api/jobs/{job_id}/run"))
        .send()
        .await
        .unwrap();
    assert!(run_res.status().is_success(), "batch job run failed: {:?}", run_res.text().await);

    {
        let conn = handle.state.db.conn().unwrap();
        let (cat_id, cat_source): (Option<String>, Option<String>) = conn
            .query_row(
                "SELECT cat_id, cat_source FROM items WHERE id = ?1",
                [item_open],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(cat_id.as_deref(), Some("clothing"));
        assert_eq!(cat_source.as_deref(), Some("auto"));
    }

    mock_task.abort();
    handle.shutdown().await;
}

/// 12. Phase 2 AI BOOTH Link Search & Verification E2E (mock LLM + mock BOOTH server):
///     - L1 extracts BOOTH ID from README.txt inside a local zip archive.
///     - L2 distills query via LLM, recalls second candidate from mock BOOTH search HTML, fetches JSON meta.
///     - L3 scores and ranks candidates via LLM and returns Top-3 sorted by score desc.
#[tokio::test]
async fn e2e_ai_find_booth_local_signal_and_search_with_mocks() {
    use axum::{
        extract::Path as AxumPath,
        http::header,
        response::{Html, IntoResponse},
        routing::{get as axum_get, post as axum_post},
        Json as AxumJson, Router as AxumRouter,
    };

    // Mock OpenAI server: returns query distillation for query prompt, rankings for verification prompt
    let mock_llm = AxumRouter::new().route(
        "/v1/chat/completions",
        axum_post(|AxumJson(req): AxumJson<Value>| async move {
            let sys = req
                .pointer("/messages/0/content")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let content = if sys.contains("search queries") {
                r#"{"queries":["Starlight Dress"]}"#
            } else {
                r#"{"rankings":[{"booth_item_id":"6747912","score":0.96,"reason":"压缩包 README 含精确商品链接且标题一致"},{"booth_item_id":"7111222","score":0.42,"reason":"仅关键词部分相似"}]}"#
            };
            AxumJson(json!({
                "id": "chatcmpl-booth-mock",
                "choices": [{
                    "index": 0,
                    "message": { "role": "assistant", "content": content }
                }]
            }))
        }),
    );
    let llm_listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let llm_addr = llm_listener.local_addr().unwrap();
    let llm_task = tokio::spawn(async move {
        let _ = axum::serve(llm_listener, mock_llm).await;
    });

    // Mock BOOTH server: search HTML + item JSON endpoints
    let mock_booth = AxumRouter::new()
        .route(
            "/ja/search/{query}",
            axum_get(|| async {
                Html(
                    r#"<html><body>
                        <a href="https://booth.pm/ja/items/7111222">Other Dress</a>
                        <a href="/ja/items/6747912">Starlight Dress</a>
                    </body></html>"#,
                )
            }),
        )
        .route(
            "/ja/items/{id_json}",
            axum_get(|AxumPath(id_json): AxumPath<String>| async move {
                let id = id_json.trim_end_matches(".json");
                let payload = if id == "6747912" {
                    json!({
                        "name": "Starlight Dress for Shinano",
                        "description": "Cute dress",
                        "price": "¥ 1,500",
                        "shop": { "name": "MoonAtelier" },
                        "category": { "name": "3D Clothing" },
                        "tags": [{ "name": "Shinano" }, { "name": "VRChat" }],
                        "images": [{ "original": "https://booth.pximg.net/test-starlight.png" }],
                        "variations": []
                    })
                } else {
                    json!({
                        "name": "Unrelated Accessory",
                        "description": "Something else",
                        "price": "¥ 500",
                        "shop": { "name": "OtherShop" },
                        "category": { "name": "3D Props" },
                        "tags": [{ "name": "VRChat" }],
                        "images": [],
                        "variations": []
                    })
                };
                ([(header::CONTENT_TYPE, "application/json")], payload.to_string()).into_response()
            }),
        );
    let booth_listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let booth_addr = booth_listener.local_addr().unwrap();
    let booth_task = tokio::spawn(async move {
        let _ = axum::serve(booth_listener, mock_booth).await;
    });

    let tmp = TempDir::new().unwrap();
    let handle = boot_test_server(tmp.path()).await;

    // Prepare local zip with README containing a BOOTH URL
    let lib_dir = tmp.path().join("booth-lib");
    std::fs::create_dir_all(&lib_dir).unwrap();
    let zip_path = lib_dir.join("Starlight_Dress_v1.zip");
    write_minimal_zip(
        &zip_path,
        "Starlight/README.txt",
        b"Official page: https://booth.pm/ja/items/6747912\nThanks for purchasing!",
    );

    let item_id = {
        let conn = handle.state.db.conn().unwrap();
        let now = av_db::repo::now_iso();
        for (k, v) in [
            ("agent_api_base", format!("http://{llm_addr}/v1")),
            ("agent_api_key", "sk-test-booth".to_string()),
            ("agent_model", "mock-model".to_string()),
        ] {
            conn.execute(
                "INSERT INTO settings(key, value) VALUES (?1, ?2) \
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                rusqlite::params![k, v],
            )
            .unwrap();
        }
        conn.execute(
            "INSERT INTO library_roots(path, path_norm, mode, enabled, created_at) VALUES (?1, ?2, 'index_in_place', 1, ?3)",
            rusqlite::params![
                lib_dir.to_string_lossy().to_string(),
                av_core::pathnorm::normalize_path(&lib_dir.to_string_lossy()),
                now
            ],
        )
        .unwrap();
        let root_id = conn.last_insert_rowid();
        conn.execute(
            "INSERT INTO items(uid, source_site, title, status, created_at, updated_at) \
             VALUES ('booth-find-1', 'local', 'Starlight Dress', 'active', ?1, ?1)",
            [&now],
        )
        .unwrap();
        let item_id = conn.last_insert_rowid();
        let zstr = zip_path.to_string_lossy().to_string();
        conn.execute(
            "INSERT INTO assets(item_id, kind, container, path, path_norm, root_id, size, status, discovered_by, first_seen, index_state) \
             VALUES (?1, 'archive', 'zip', ?2, ?3, ?4, 256, 'present', 'manual', ?5, 'done')",
            rusqlite::params![item_id, zstr, av_core::pathnorm::normalize_path(&zstr), root_id, now],
        )
        .unwrap();
        let asset_id = conn.last_insert_rowid();
        conn.execute(
            "INSERT INTO archive_entries(asset_id, entry_path, is_dir) VALUES (?1, 'Starlight/README.txt', 0)",
            [asset_id],
        )
        .unwrap();
        item_id
    };

    let res = av_server::routes::domain_a::ai_enrich::ai_find_booth_for_item_at(
        &handle.state,
        item_id,
        &format!("http://{booth_addr}"),
    )
    .await
    .expect("ai_find_booth_for_item_at must succeed");

    assert_eq!(res.local_signal_ids, vec!["6747912"]);
    assert_eq!(res.queries, vec!["Starlight Dress"]);
    assert_eq!(res.candidates.len(), 2);
    assert_eq!(res.candidates[0].booth_item_id, "6747912");
    assert_eq!(res.candidates[0].source, "local_signal");
    assert!(res.candidates[0].score > 0.9);
    assert_eq!(res.candidates[0].url, "https://booth.pm/ja/items/6747912");
    assert_eq!(res.candidates[1].booth_item_id, "7111222");
    assert_eq!(res.candidates[1].source, "booth_search");

    llm_task.abort();
    booth_task.abort();
    handle.shutdown().await;
}

/// 13. Phase 3 Automated Low-Noise Pipeline E2E:
///     - Settings default to false; PATCH persists true.
///     - `maybe_enqueue_auto_ai_jobs` enqueues deduplicated suggest-only `ai_classify` and `ai_find_booth` jobs
///       only for unclassified / missing-BOOTH items when AI is configured.
#[tokio::test]
async fn e2e_phase3_auto_ai_pipeline_settings_and_dedup() {
    let tmp = TempDir::new().unwrap();
    let handle = boot_test_server(tmp.path()).await;
    let c = client();
    let base = handle.url.clone();

    // 1. Verify opt-in defaults are false
    let s0: Value = c.get(format!("{base}/api/settings")).send().await.unwrap().json().await.unwrap();
    assert_eq!(s0["aiAutoClassifyOnImport"].as_bool(), Some(false));
    assert_eq!(s0["aiAutoFindBoothOnImport"].as_bool(), Some(false));

    // 2. Enable both toggles + configure AI endpoint via settings
    let p_res = c
        .put(format!("{base}/api/settings"))
        .json(&json!({
            "aiAutoClassifyOnImport": true,
            "aiAutoFindBoothOnImport": true,
        }))
        .send()
        .await
        .unwrap();
    assert!(p_res.status().is_success());

    let s1: Value = c.get(format!("{base}/api/settings")).send().await.unwrap().json().await.unwrap();
    assert_eq!(s1["aiAutoClassifyOnImport"].as_bool(), Some(true));
    assert_eq!(s1["aiAutoFindBoothOnImport"].as_bool(), Some(true));

    // 3. Seed AI config + 2 items (1 eligible, 1 manual-locked + already bound)
    let (item_open, item_locked) = {
        let conn = handle.state.db.conn().unwrap();
        let now = av_db::repo::now_iso();
        for (k, v) in [
            ("agent_api_base", "http://127.0.0.1:11434/v1"),
            ("agent_model", "mock-model"),
        ] {
            conn.execute(
                "INSERT INTO settings(key, value) VALUES (?1, ?2) \
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                rusqlite::params![k, v],
            )
            .unwrap();
        }
        conn.execute(
            "INSERT INTO items(uid, source_site, title, status, created_at, updated_at) \
             VALUES ('p3-open', 'local', 'Mystery Dress', 'active', ?1, ?1)",
            [&now],
        )
        .unwrap();
        let id1 = conn.last_insert_rowid();
        conn.execute(
            "INSERT INTO items(uid, source_site, source_url, title, status, cat_id, cat_source, created_at, updated_at) \
             VALUES ('p3-locked', 'booth', 'https://booth.pm/ja/items/123456', 'Bound Outfit', 'active', 'clothing', 'manual', ?1, ?1)",
            [&now],
        )
        .unwrap();
        let id2 = conn.last_insert_rowid();

        // Call twice to verify deduplication
        av_server::routes::domain_a::ai_enrich::maybe_enqueue_auto_ai_jobs(&conn, id1);
        av_server::routes::domain_a::ai_enrich::maybe_enqueue_auto_ai_jobs(&conn, id1);
        av_server::routes::domain_a::ai_enrich::maybe_enqueue_auto_ai_jobs(&conn, id2);
        (id1, id2)
    };

    {
        let conn = handle.state.db.conn().unwrap();
        let cls_cnt: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM jobs WHERE kind = 'ai_classify' AND payload LIKE ?1",
                [format!("%[{item_open}]%")],
                |r| r.get(0),
            )
            .unwrap();
        let booth_cnt: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM jobs WHERE kind = 'ai_find_booth' AND payload LIKE ?1",
                [format!("%\"itemId\":{item_open}%")],
                |r| r.get(0),
            )
            .unwrap();
        let locked_cnt: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM jobs WHERE (kind = 'ai_classify' OR kind = 'ai_find_booth') AND payload LIKE ?1",
                [format!("%{item_locked}%")],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(cls_cnt, 1, "must enqueue exactly 1 deduplicated ai_classify job");
        assert_eq!(booth_cnt, 1, "must enqueue exactly 1 deduplicated ai_find_booth job");
        assert_eq!(locked_cnt, 0, "must skip manual-locked and already-bound items");

        let cls_payload: String = conn
            .query_row(
                "SELECT payload FROM jobs WHERE kind = 'ai_classify' AND payload LIKE ?1",
                [format!("%[{item_open}]%")],
                |r| r.get(0),
            )
            .unwrap();
        let parsed: Value = serde_json::from_str(&cls_payload).unwrap();
        assert_eq!(parsed["apply"].as_bool(), Some(false), "auto-enqueued classify must be suggest-only");
    }

    handle.shutdown().await;
}
