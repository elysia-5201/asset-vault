#[cfg(target_os = "windows")]
use av_core::secret::{is_protected_secret, DPAPI_PREFIX};
use av_db::pool::DbPool;
use av_server::maintenance_daemon::{
    maybe_run_scheduled_backup, migrate_plaintext_secrets_to_dpapi, run_db_quick_check,
};
use av_server::routes::domain_d::avatar_health::{parse_avatar_health, parse_build_state};
use av_server::routes::domain_d::common::base64_encode;
use av_server::state::AppState;
use av_server::watch_daemon::{
    enqueue_watched_file, is_watchable_archive, spawn_watch_daemon_with_timing,
};
use av_server::{start_server, StartOptions};
use serde_json::{json, Value};
use std::path::Path;
use std::time::Duration;
use tempfile::TempDir;
use tokio::sync::watch;

#[tokio::test]
async fn index_html_sets_no_store_cache_control() {
    let tmp = TempDir::new().unwrap();
    let data_dir = tmp.path().join("data");
    let logs_dir = tmp.path().join("logs");
    let web_dir = tmp.path().join("web-dist");
    std::fs::create_dir_all(&web_dir).unwrap();
    std::fs::write(
        web_dir.join("index.html"),
        "<!doctype html><html><title>AssetVault</title><body>ok</body></html>",
    )
    .unwrap();

    let handle = start_server(StartOptions {
        data_dir,
        logs_dir,
        web_dist_dir: web_dir,
        version: "0.8.0-test".to_string(),
        ports: (18420..18440).collect(),
    })
    .await
    .expect("start test server");

    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    for path in ["/", "/index.html"] {
        let resp = client
            .get(format!("{}{path}", handle.url))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status().as_u16(), 200, "GET {path} should succeed");
        let cc = resp
            .headers()
            .get("cache-control")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        assert!(
            cc.contains("no-store") && cc.contains("no-cache"),
            "GET {path} missing no-store/no-cache header, got: {cc:?}"
        );
    }

    handle.shutdown().await;
}

#[tokio::test]
async fn watch_daemon_enqueues_new_archive_and_ignores_temp_files() {
    assert!(is_watchable_archive(Path::new("outfit.zip")));
    assert!(is_watchable_archive(Path::new("hair.UNITYPACKAGE")));
    assert!(is_watchable_archive(Path::new("pack.7z")));
    assert!(is_watchable_archive(Path::new("pack.rar")));
    assert!(!is_watchable_archive(Path::new("download.zip.crdownload")));
    assert!(!is_watchable_archive(Path::new("download.part")));
    assert!(!is_watchable_archive(Path::new("notes.txt")));
    assert!(!is_watchable_archive(Path::new(".hidden.zip")));

    let tmp = TempDir::new().unwrap();
    let watch_dir = tmp.path().join("inbox");
    std::fs::create_dir_all(&watch_dir).unwrap();

    let db = DbPool::open(&tmp.path().join("vault.db")).unwrap();
    let watch_json = json!([{ "path": watch_dir.to_string_lossy(), "enabled": true }]).to_string();
    av_db::repo::set_setting(&db, "watch_paths", Some(&watch_json)).unwrap();

    let state = AppState::new(
        db.clone(),
        tmp.path().to_path_buf(),
        tmp.path().join("logs"),
        tmp.path().join("web"),
        "0.8.0-test".to_string(),
        0,
    );

    let (tx, rx) = watch::channel(false);
    let daemon = spawn_watch_daemon_with_timing(
        state.clone(),
        rx,
        Duration::from_millis(120),
        Duration::from_millis(40),
    );

    // Wait briefly for watcher registration.
    tokio::time::sleep(Duration::from_millis(250)).await;
    let active_len = state.active_watches.lock().unwrap().len();
    assert_eq!(active_len, 1, "watch daemon should register enabled folder");

    // Drop an ignored temp file and a real archive file.
    std::fs::write(watch_dir.join("partial.zip.crdownload"), b"partial").unwrap();
    let archive_path = watch_dir.join("new_dress.zip");
    std::fs::write(&archive_path, b"PK\x03\x04dummy-zip-payload").unwrap();

    // Wait up to 4 seconds for the daemon to queue the import_file job.
    let mut queued_count: i64 = 0;
    for _ in 0..40 {
        tokio::time::sleep(Duration::from_millis(100)).await;
        let conn = db.conn().unwrap();
        queued_count = conn
            .query_row(
                "SELECT COUNT(*) FROM jobs WHERE kind = 'import_file' AND state = 'queued'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        if queued_count > 0 {
            break;
        }
    }
    assert_eq!(queued_count, 1, "watch daemon should enqueue exactly 1 import_file job");

    // Calling enqueue_watched_file again must deduplicate against active job.
    assert!(
        enqueue_watched_file(&db, &archive_path).is_none(),
        "duplicate enqueue must be suppressed"
    );

    let _ = tx.send(true);
    daemon.await.unwrap();
}

#[test]
fn avatar_health_parser_and_build_state_contract() {
    let session = "0123456789abcdef0123456789abcdef";
    let identity = "GlobalObjectId_V1-2-0123456789abcdef0123456789abcdef-123456-0";
    let raw = format!(
        "AV_HEALTH_1\n\
         B|{session}|{identity}\n\
         M|triangles|42000\n\
         M|materialSlots|6\n\
         M|materials|5\n\
         M|textureBytes|52428800\n\
         M|textures|8\n\
         M|physBones|4\n\
         M|bones|120\n\
         M|skinnedMeshes|2\n\
         M|basicMeshes|1\n\
         M|animators|1\n\
         M|particles|0\n\
         M|physBoneColliders|2\n\
         M|objects|180\n\
         M|syncedExpressionBits|64\n\
         M|expressionParameterCount|12\n\
         I|shader_missing|{}|{}|{}|0\n\
         I|texture_large|{}|{}|{}|0\n\
         C|shader_missing|1\n\
         C|texture_large|1\n\
         R|{}|{}|{}|1001|1|0|pc|Good\n",
        base64_encode(b"Mat_Broken"),
        base64_encode(b"Assets/Mat_Broken.mat"),
        base64_encode(b"Assets/Mat_Broken.mat"),
        base64_encode(b"Tex_4K (4096 x 4096)"),
        base64_encode(b"Assets/Tex_4K.png"),
        base64_encode(b"Assets/Tex_4K.png"),
        base64_encode(b"Manuka_Custom"),
        base64_encode(b"D:/Unity/ManukaProject"),
        base64_encode(b"Manuka_Custom"),
    );

    let probe = parse_avatar_health(&raw, "pc").expect("parse valid AV_HEALTH_1 report");
    let report = &probe["report"];
    assert_eq!(report["avatarName"], "Manuka_Custom");
    assert_eq!(report["projectName"], "ManukaProject");
    assert_eq!(report["canBuildLocally"], true);
    assert_eq!(report["sdkRank"], "good");
    assert_eq!(report["expressionUsage"]["syncedExpressionBits"], 64);
    assert_eq!(report["metrics"].as_array().unwrap().len(), 13);

    let findings = report["findings"].as_array().unwrap();
    assert_eq!(findings.len(), 2);
    // Error must sort before info.
    assert_eq!(findings[0]["key"], "shader_missing");
    assert_eq!(findings[0]["severity"], "error");
    assert_eq!(findings[1]["key"], "texture_large");
    assert_eq!(findings[1]["severity"], "info");

    // Verify build state parser.
    assert_eq!(parse_build_state("RUNNING").unwrap()["status"], "running");
    let done = parse_build_state("DONE|12345678|23456789").unwrap();
    assert_eq!(done["status"], "succeeded");
    assert_eq!(done["downloadBytes"], 12345678);
    assert_eq!(done["uncompressedBytes"], 23456789);

    let err_b64 = base64_encode(b"Failed pushing to https://user:secret@example.com/upload");
    let err_state = parse_build_state(&format!("ERROR|{err_b64}")).unwrap();
    assert_eq!(err_state["status"], "failed");
    let err_msg = err_state["message"].as_str().unwrap();
    assert!(err_msg.contains("https://***@example.com/upload"));
    assert!(!err_msg.contains("secret"));

    assert_eq!(
        parse_build_state("SDK_UNAVAILABLE").unwrap()["status"],
        "failed"
    );
    assert_eq!(parse_build_state("BUSY").unwrap()["status"], "failed");
    assert!(parse_build_state("DONE|0|10").is_none());
}

#[tokio::test]
async fn avatar_health_build_endpoints_enforce_origin_and_report_lookup() {
    let tmp = TempDir::new().unwrap();
    let handle = start_server(StartOptions {
        data_dir: tmp.path().join("data"),
        logs_dir: tmp.path().join("logs"),
        web_dist_dir: tmp.path().join("web"),
        version: "0.8.0-test".to_string(),
        ports: (18441..18460).collect(),
    })
    .await
    .expect("start test server");

    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    // Cross-origin request -> 403
    let r_bad_origin = client
        .post(format!("{}/api/unity/avatar-health/build", handle.url))
        .header("Origin", "https://evil.example")
        .json(&json!({ "reportId": "missing-id" }))
        .send()
        .await
        .unwrap();
    assert_eq!(r_bad_origin.status().as_u16(), 403);

    // With matching loopback Origin -> 404 (expired/unknown reportId)
    let r_missing = client
        .post(format!("{}/api/unity/avatar-health/build", handle.url))
        .header("Origin", &handle.url)
        .json(&json!({ "reportId": "missing-id" }))
        .send()
        .await
        .unwrap();
    assert_eq!(r_missing.status().as_u16(), 404);
    let body: Value = r_missing.json().await.unwrap();
    assert_eq!(body["error"]["code"], "NOT_FOUND");

    let r_status_missing = client
        .post(format!("{}/api/unity/avatar-health/build-status", handle.url))
        .header("Origin", &handle.url)
        .json(&json!({ "reportId": "missing-id" }))
        .send()
        .await
        .unwrap();
    assert_eq!(r_status_missing.status().as_u16(), 404);

    handle.shutdown().await;
}

#[test]
fn dpapi_secret_storage_migration_and_db_maintenance() {
    let tmp = TempDir::new().unwrap();
    let data_dir = tmp.path().join("data");
    std::fs::create_dir_all(&data_dir).unwrap();
    let db = DbPool::open(&data_dir.join("vault.db")).unwrap();

    // 1. Simulate legacy plaintext secret written directly into SQLite.
    {
        let conn = db.conn().unwrap();
        conn.execute(
            "INSERT INTO settings(key, value) VALUES ('agent_api_key', 'sk-legacy-plain-123')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO settings(key, value) VALUES ('ui_locale', 'en-US')",
            [],
        )
        .unwrap();
    }

    // Legacy plaintext reads seamlessly before migration.
    assert_eq!(
        av_db::repo::get_setting(&db, "agent_api_key").unwrap().as_deref(),
        Some("sk-legacy-plain-123")
    );

    // 2. Startup migration encrypts sensitive rows with DPAPI while leaving non-sensitive intact.
    let _migrated = migrate_plaintext_secrets_to_dpapi(&db);
    #[cfg(target_os = "windows")]
    {
        assert_eq!(_migrated, 1);
        let raw_in_db: String = db
            .conn()
            .unwrap()
            .query_row("SELECT value FROM settings WHERE key = 'agent_api_key'", [], |r| r.get(0))
            .unwrap();
        assert!(is_protected_secret(&raw_in_db), "expected DPAPI prefix, got: {raw_in_db}");
        assert!(raw_in_db.starts_with(DPAPI_PREFIX));
        // Transparent read returns original plaintext.
        assert_eq!(
            av_db::repo::get_setting(&db, "agent_api_key").unwrap().as_deref(),
            Some("sk-legacy-plain-123")
        );
        // Non-sensitive setting remains plaintext.
        let raw_locale: String = db
            .conn()
            .unwrap()
            .query_row("SELECT value FROM settings WHERE key = 'ui_locale'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(raw_locale, "en-US");
        // Re-running migration is idempotent.
        assert_eq!(migrate_plaintext_secrets_to_dpapi(&db), 0);
    }

    // 3. DB quick_check + optimize returns ok.
    let health = run_db_quick_check(&db);
    assert_eq!(health["ok"], true);
    assert_eq!(health["result"], "ok");

    // 4. Scheduled auto-backup: off by default (0 days), creates backup when enabled (7 days), skips immediate re-run.
    assert!(maybe_run_scheduled_backup(&db, &data_dir).is_none());
    av_db::repo::set_setting(&db, "auto_backup_interval_days", Some("7")).unwrap();
    let created = maybe_run_scheduled_backup(&db, &data_dir);
    assert!(created.is_some(), "expected scheduled backup to be created when none exist");
    assert!(
        maybe_run_scheduled_backup(&db, &data_dir).is_none(),
        "expected scheduled backup to skip when fresh backup already exists"
    );
}

#[tokio::test]
async fn mcp_server_endpoint_and_agent_preferences_contract() {
    let tmp = TempDir::new().unwrap();
    let data_dir = tmp.path().join("data");
    let logs_dir = tmp.path().join("logs");
    let web_dir = tmp.path().join("web-dist");
    std::fs::create_dir_all(&data_dir).unwrap();
    std::fs::create_dir_all(&web_dir).unwrap();
    let handle = start_server(StartOptions {
        data_dir,
        logs_dir,
        web_dist_dir: web_dir,
        version: "0.8.0-test".to_string(),
        ports: (18460..18480).collect(),
    })
    .await
    .unwrap();

    let client = reqwest::Client::builder().no_proxy().build().unwrap();

    // 1. Settings round-trip for agentAutoSnapshot, agentCustomInstructions, and mcpEndpointUrl
    let s0: Value = client
        .get(format!("{}/api/settings", handle.url))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(s0["agentAutoSnapshot"], true);
    assert!(s0["mcpEndpointUrl"].as_str().unwrap_or("").ends_with("/api/mcp"));

    let s1: Value = client
        .put(format!("{}/api/settings", handle.url))
        .json(&json!({
            "agentAutoSnapshot": false,
            "agentCustomInstructions": "常用素体 Manuka，优先 Modular Avatar"
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(s1["agentAutoSnapshot"], false);
    assert_eq!(s1["agentCustomInstructions"], "常用素体 Manuka，优先 Modular Avatar");

    // 2. GET /api/mcp discovery
    let info: Value = client
        .get(format!("{}/api/mcp", handle.url))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(info["name"], "asset-vault-mcp");
    assert!(info["toolCount"].as_u64().unwrap_or(0) >= 14);

    // 3. POST /api/mcp initialize + tools/list + tools/call (read_skill)
    let init_res: Value = client
        .post(format!("{}/api/mcp", handle.url))
        .json(&json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {}
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(init_res["result"]["serverInfo"]["name"], "asset-vault-mcp");

    let list_res: Value = client
        .post(format!("{}/api/mcp", handle.url))
        .json(&json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/list",
            "params": {}
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let tools = list_res["result"]["tools"].as_array().unwrap();
    assert!(tools.iter().any(|t| t["name"] == "inspect_unity_physbones"));
    assert!(tools.iter().any(|t| t["name"] == "inspect_unity_hierarchy"));
    assert!(tools.iter().any(|t| t["name"] == "audit_avatar_setup"));
    assert!(tools.iter().any(|t| t["name"] == "read_item_readme"));

    let call_res: Value = client
        .post(format!("{}/api/mcp", handle.url))
        .json(&json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/call",
            "params": {
                "name": "read_skill",
                "arguments": { "id": "modular-avatar" }
            }
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(call_res["result"]["isError"], false);
    let txt = call_res["result"]["content"][0]["text"].as_str().unwrap_or("");
    assert!(txt.contains("ModularAvatarMergeArmature"));

    // 4. JSON-RPC 2.0 notification (no `id`) -> 202 Accepted with empty body
    let notif_resp = client
        .post(format!("{}/api/mcp", handle.url))
        .json(&json!({
            "jsonrpc": "2.0",
            "method": "notifications/initialized"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(notif_resp.status().as_u16(), 202);
    assert!(notif_resp.text().await.unwrap().is_empty());

    // 5. Switching to an unconfigured provider clears stale flat agent_* keys
    let s_set_ds: Value = client
        .put(format!("{}/api/settings", handle.url))
        .json(&json!({
            "agentProvider": "deepseek",
            "aiProviderUpdates": {
                "deepseek": { "apiBase": "https://api.deepseek.com/v1", "apiKey": "sk-ds-123", "model": "deepseek-chat" }
            }
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(s_set_ds["agentApiKeySet"], true);

    let s_switch_oa: Value = client
        .put(format!("{}/api/settings", handle.url))
        .json(&json!({ "agentProvider": "openai" }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(s_switch_oa["agentProvider"], "openai");
    assert_eq!(s_switch_oa["agentApiBase"], "");
    assert_eq!(s_switch_oa["agentApiKeySet"], false);

    handle.shutdown().await;
}
