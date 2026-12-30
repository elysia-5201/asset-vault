//! Wave 2 automated security & archive boundary test suite.
//! Verifies fail-closed loopback Host/Origin/Sec-Fetch-Site middleware,
//! BOOTH extension Origin + pinned ID enforcement, HTML CSP headers,
//! and zip/archive path-traversal, symlink, and zip-bomb defenses.

use av_core::archive::{extract_archive_entry_to_file, extract_archive_to_dir};
use av_server::{start_server, ServerHandle, StartOptions};
use reqwest::Client;
use serde_json::{json, Value};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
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
    std::fs::write(
        web_dist_dir.join("index.html"),
        "<!doctype html><html><head><title>AssetVault</title></head><body>ok</body></html>",
    )
    .unwrap();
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

fn raw_http_status(port: u16, raw_request: &str) -> u16 {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("connect loopback");
    stream
        .set_read_timeout(Some(std::time::Duration::from_secs(5)))
        .unwrap();
    stream.write_all(raw_request.as_bytes()).unwrap();
    stream.flush().unwrap();
    let mut buf = [0u8; 512];
    let n = stream.read(&mut buf).unwrap_or(0);
    let head = String::from_utf8_lossy(&buf[..n]);
    head.lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|code| code.parse::<u16>().ok())
        .unwrap_or(0)
}

#[tokio::test]
async fn middleware_fail_closed_host_origin_sfs_and_csp() {
    let tmp = TempDir::new().unwrap();
    let handle = boot_test_server(tmp.path()).await;
    let port = handle.port;
    let base = handle.url.clone();
    let c = client();

    // 1. Missing Host header (HTTP/1.0) on /api/health MUST fail closed with 403.
    let status_no_host = tokio::task::spawn_blocking(move || {
        raw_http_status(port, "GET /api/health HTTP/1.0\r\n\r\n")
    })
    .await
    .unwrap();
    assert_eq!(status_no_host, 403, "missing Host must be rejected");

    // 2. Wrong-port Host header MUST fail closed with 403.
    let wrong_port = if port == 9999 { 9998 } else { 9999 };
    let status_wrong_port = tokio::task::spawn_blocking(move || {
        raw_http_status(
            port,
            &format!("GET /api/health HTTP/1.1\r\nHost: 127.0.0.1:{wrong_port}\r\nConnection: close\r\n\r\n"),
        )
    })
    .await
    .unwrap();
    assert_eq!(status_wrong_port, 403, "wrong-port Host must be rejected");

    // 3. External Host (DNS rebinding attempt) MUST fail closed with 403.
    let status_evil_host = tokio::task::spawn_blocking(move || {
        raw_http_status(
            port,
            &format!("GET /api/health HTTP/1.1\r\nHost: evil.example:{port}\r\nConnection: close\r\n\r\n"),
        )
    })
    .await
    .unwrap();
    assert_eq!(status_evil_host, 403, "non-loopback Host must be rejected");

    // 4. Valid bound-port GET /api/health succeeds.
    let ok_resp = c.get(format!("{base}/api/health")).send().await.unwrap();
    assert_eq!(ok_resp.status().as_u16(), 200);

    // 5. Cross-site Origin on write request MUST fail with 403.
    let r_evil_origin = c
        .post(format!("{base}/api/pipeline/pause"))
        .header("Origin", "https://evil.example")
        .send()
        .await
        .unwrap();
    assert_eq!(r_evil_origin.status().as_u16(), 403);

    // 6. Wrong-port loopback Origin on write request MUST fail with 403.
    let r_wrong_origin = c
        .post(format!("{base}/api/pipeline/pause"))
        .header("Origin", format!("http://127.0.0.1:{wrong_port}"))
        .send()
        .await
        .unwrap();
    assert_eq!(r_wrong_origin.status().as_u16(), 403);

    // 7. Sec-Fetch-Site: cross-site on write request MUST fail with 403 even without Origin.
    let r_sfs = c
        .post(format!("{base}/api/pipeline/pause"))
        .header("Sec-Fetch-Site", "cross-site")
        .send()
        .await
        .unwrap();
    assert_eq!(r_sfs.status().as_u16(), 403);

    // 8. Same-port loopback Origin + same-origin Sec-Fetch-Site succeeds.
    let r_valid_post = c
        .post(format!("{base}/api/pipeline/pause"))
        .header("Origin", format!("http://127.0.0.1:{port}"))
        .header("Sec-Fetch-Site", "same-origin")
        .send()
        .await
        .unwrap();
    assert_eq!(r_valid_post.status().as_u16(), 200);

    // 9. Local non-browser MCP JSON-RPC POST (no Origin, valid bound-port Host) succeeds.
    let mcp_resp = c
        .post(format!("{base}/api/mcp"))
        .json(&json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {}
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(mcp_resp.status().as_u16(), 200);
    let mcp_body: Value = mcp_resp.json().await.unwrap();
    assert_eq!(mcp_body["result"]["serverInfo"]["name"], "asset-vault-mcp");

    // 10. HTML root response includes defense-in-depth CSP & framing headers.
    let html_resp = c.get(format!("{base}/")).send().await.unwrap();
    assert_eq!(html_resp.status().as_u16(), 200);
    assert!(
        html_resp
            .headers()
            .get("content-security-policy")
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v.contains("script-src 'self'") && v.contains("frame-ancestors 'none'")),
        "missing strict CSP header on HTML"
    );
    assert_eq!(
        html_resp
            .headers()
            .get("x-frame-options")
            .and_then(|v| v.to_str().ok()),
        Some("DENY")
    );
    assert_eq!(
        html_resp
            .headers()
            .get("x-content-type-options")
            .and_then(|v| v.to_str().ok()),
        Some("nosniff")
    );

    handle.shutdown().await;
}

#[tokio::test]
async fn booth_extension_auth_enforces_origin_and_pinned_id() {
    let tmp = TempDir::new().unwrap();
    let handle = boot_test_server(tmp.path()).await;
    let base = handle.url.clone();
    let c = client();

    let ext_a = "chrome-extension://aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    let ext_b = "chrome-extension://bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

    // 1. POST /status without Origin MUST be rejected with 403.
    let r_no_origin = c
        .post(format!("{base}/api/booth-extension/status"))
        .header("X-AssetVault-Extension", "booth-status-v1")
        .json(&json!({ "itemIds": ["12345"] }))
        .send()
        .await
        .unwrap();
    assert_eq!(r_no_origin.status().as_u16(), 403);

    // 2. POST /status with web Origin MUST be rejected with 403.
    let r_web_origin = c
        .post(format!("{base}/api/booth-extension/status"))
        .header("X-AssetVault-Extension", "booth-status-v1")
        .header("Origin", "https://booth.pm")
        .json(&json!({ "itemIds": ["12345"] }))
        .send()
        .await
        .unwrap();
    assert_eq!(r_web_origin.status().as_u16(), 403);

    // 3. POST /status with valid chrome-extension Origin succeeds when unpinned.
    let r_ok = c
        .post(format!("{base}/api/booth-extension/status"))
        .header("X-AssetVault-Extension", "booth-status-v1")
        .header("Origin", ext_a)
        .json(&json!({ "itemIds": ["12345"] }))
        .send()
        .await
        .unwrap();
    assert_eq!(r_ok.status().as_u16(), 200);

    // 4. Pin extension ID `aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa` in settings:
    //    ext_b MUST be rejected (403) while ext_a still succeeds (200).
    av_db::repo::set_setting(
        &handle.state.db,
        "booth_extension_id",
        Some("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"),
    )
    .unwrap();

    let r_other = c
        .post(format!("{base}/api/booth-extension/status"))
        .header("X-AssetVault-Extension", "booth-status-v1")
        .header("Origin", ext_b)
        .json(&json!({ "itemIds": ["12345"] }))
        .send()
        .await
        .unwrap();
    assert_eq!(r_other.status().as_u16(), 403);

    let r_pinned = c
        .post(format!("{base}/api/booth-extension/status"))
        .header("X-AssetVault-Extension", "booth-status-v1")
        .header("Origin", ext_a)
        .json(&json!({ "itemIds": ["12345"] }))
        .send()
        .await
        .unwrap();
    assert_eq!(r_pinned.status().as_u16(), 200);

    handle.shutdown().await;
}

#[test]
fn archive_rejects_traversal_symlinks_and_zip_bomb() {
    let tmp = TempDir::new().unwrap();
    let archive_path = tmp.path().join("adversarial.zip");
    let dest_dir = tmp.path().join("extract-out");
    std::fs::create_dir_all(&dest_dir).unwrap();

    {
        let file = std::fs::File::create(&archive_path).unwrap();
        let mut zw = zip::ZipWriter::new(file);
        let stored = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Stored);

        // Safe regular file
        zw.start_file("safe/readme.txt", stored).unwrap();
        zw.write_all(b"hello safe").unwrap();

        // Path traversal attempts
        zw.start_file("../escaped.txt", stored).unwrap();
        zw.write_all(b"should not escape").unwrap();
        zw.start_file("nested/../../escaped2.txt", stored).unwrap();
        zw.write_all(b"should not escape 2").unwrap();
        zw.start_file("C:/Windows/evil.txt", stored).unwrap();
        zw.write_all(b"drive prefix").unwrap();

        // Unix symlink entry (S_IFLNK = 0o120000)
        zw.add_symlink("safe/evil_link", "../../outside", stored)
            .unwrap();

        zw.finish().unwrap();
    }

    // 1. Direct single-entry symlink extraction MUST fail.
    let single_link_dest = tmp.path().join("single-link");
    let link_res = extract_archive_entry_to_file(
        &archive_path,
        "safe/evil_link",
        &single_link_dest,
        1024 * 1024,
    );
    assert!(link_res.is_err(), "symlink entry extraction must fail");
    assert!(!single_link_dest.exists());

    // 2. Directory extraction extracts ONLY the safe file; no traversal or symlink escapes.
    let (count, bytes) = extract_archive_to_dir(&archive_path, None, &dest_dir, 1024 * 1024).unwrap();
    assert_eq!(count, 1);
    assert_eq!(bytes, b"hello safe".len() as u64);
    assert_eq!(
        std::fs::read_to_string(dest_dir.join("safe/readme.txt")).unwrap(),
        "hello safe"
    );
    assert!(!tmp.path().join("escaped.txt").exists());
    assert!(!tmp.path().join("escaped2.txt").exists());
    assert!(!dest_dir.join("safe/evil_link").exists());

    // 3. Zip-bomb cap: highly compressible 256 KiB payload with 4 KiB max_total_bytes MUST NOT exceed cap.
    let bomb_path = tmp.path().join("bomb.zip");
    let bomb_dest = tmp.path().join("bomb-out");
    {
        let file = std::fs::File::create(&bomb_path).unwrap();
        let mut zw = zip::ZipWriter::new(file);
        let deflated = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated);
        zw.start_file("huge.bin", deflated).unwrap();
        zw.write_all(&vec![b'A'; 256 * 1024]).unwrap();
        zw.finish().unwrap();
    }
    let single_bomb = tmp.path().join("single-bomb.bin");
    let bomb_err = extract_archive_entry_to_file(&bomb_path, "huge.bin", &single_bomb, 4096)
        .expect_err("oversized entry must return TOO_LARGE");
    assert_eq!(bomb_err.code, "TOO_LARGE");
    assert!(!single_bomb.exists(), "oversized temp file must be cleaned up");

    let (b_count, b_bytes) = extract_archive_to_dir(&bomb_path, None, &bomb_dest, 4096).unwrap();
    assert_eq!(b_count, 0);
    assert_eq!(b_bytes, 0);
    assert!(!bomb_dest.join("huge.bin").exists());
}

#[tokio::test]
async fn booth_extension_malformed_pinned_id_fails_closed() {
    let tmp = TempDir::new().unwrap();
    let handle = start_server(StartOptions {
        data_dir: tmp.path().join("data"),
        logs_dir: tmp.path().join("logs"),
        web_dist_dir: tmp.path().join("web"),
        version: "0.9.0-test".to_string(),
        ports: (18711..18730).collect(),
    })
    .await
    .expect("start server");

    av_db::repo::set_setting(&handle.state.db, "booth_extension_id", Some("NOT_A_VALID_EXT_ID")).unwrap();

    let c = reqwest::Client::builder().no_proxy().build().unwrap();
    let ext_a = "chrome-extension://aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    let resp = c
        .post(format!("{}/api/booth-extension/status", handle.url))
        .header("X-AssetVault-Extension", "booth-status-v1")
        .header("Origin", ext_a)
        .json(&json!({ "itemIds": ["12345"] }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 403);

    handle.shutdown().await;
}

#[tokio::test]
async fn mcp_enforces_bearer_token_batch_cap_and_write_project_guard() {
    let tmp = TempDir::new().unwrap();
    let handle = start_server(StartOptions {
        data_dir: tmp.path().join("data"),
        logs_dir: tmp.path().join("logs"),
        web_dist_dir: tmp.path().join("web"),
        version: "0.9.0-test".to_string(),
        ports: (18731..18750).collect(),
    })
    .await
    .expect("start server");

    let c = reqwest::Client::builder().no_proxy().build().unwrap();
    let mcp_url = format!("{}/api/mcp", handle.url);

    // 1. Oversized batch (>20) -> 400 Bad Request
    let oversized: Vec<serde_json::Value> = (0..21)
        .map(|i| json!({ "jsonrpc": "2.0", "id": i, "method": "ping" }))
        .collect();
    let r_batch = c.post(&mcp_url).json(&oversized).send().await.unwrap();
    assert_eq!(r_batch.status().as_u16(), 400);

    // 2a. Legacy agent_allow_unity_write=1 resolves to Approve policy -> /api/mcp blocks writes (-32004)
    av_db::repo::set_setting(&handle.state.db, "agent_allow_unity_write", Some("1")).unwrap();
    let r_write_approve: serde_json::Value = c
        .post(&mcp_url)
        .json(&json!({
            "jsonrpc": "2.0",
            "id": 98,
            "method": "tools/call",
            "params": {
                "name": "execute_unity_csharp",
                "arguments": { "code": "return \"ok\";", "reason": "test" }
            }
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(r_write_approve["error"]["code"], -32004);

    // 2b. Auto policy without expectedProjectPath -> fail closed (-32602)
    av_db::repo::set_setting(&handle.state.db, "agent_unity_write_policy", Some("auto")).unwrap();
    let r_write_no_proj: serde_json::Value = c
        .post(&mcp_url)
        .json(&json!({
            "jsonrpc": "2.0",
            "id": 99,
            "method": "tools/call",
            "params": {
                "name": "execute_unity_csharp",
                "arguments": { "code": "return \"ok\";", "reason": "test" }
            }
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(r_write_no_proj["error"]["code"], -32602);

    // 3. Configure mcp_api_token -> missing/wrong Bearer returns 401, valid Bearer returns 200
    av_db::repo::set_setting(&handle.state.db, "mcp_api_token", Some("super-secret-mcp-token")).unwrap();
    let r_no_auth = c
        .post(&mcp_url)
        .json(&json!({ "jsonrpc": "2.0", "id": 1, "method": "ping" }))
        .send()
        .await
        .unwrap();
    assert_eq!(r_no_auth.status().as_u16(), 401);

    let r_bad_auth = c
        .post(&mcp_url)
        .bearer_auth("wrong-token")
        .json(&json!({ "jsonrpc": "2.0", "id": 1, "method": "ping" }))
        .send()
        .await
        .unwrap();
    assert_eq!(r_bad_auth.status().as_u16(), 401);

    let r_ok_auth = c
        .post(&mcp_url)
        .bearer_auth("super-secret-mcp-token")
        .json(&json!({ "jsonrpc": "2.0", "id": 1, "method": "ping" }))
        .send()
        .await
        .unwrap();
    assert_eq!(r_ok_auth.status().as_u16(), 200);

    handle.shutdown().await;
}
