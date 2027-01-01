use av_server::{start_server, StartOptions};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex,
};
use std::time::{Duration, Instant};
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Emitter, Manager, State, WebviewUrl, WebviewWindow, WebviewWindowBuilder, WindowEvent};
use tauri_plugin_dialog::DialogExt;
use tauri_plugin_opener::OpenerExt;

struct TrayHandles {
    tray: tauri::tray::TrayIcon,
    show_item: MenuItem<tauri::Wry>,
    modding_item: MenuItem<tauri::Wry>,
    scan_item: MenuItem<tauri::Wry>,
    browser_item: MenuItem<tauri::Wry>,
    data_item: MenuItem<tauri::Wry>,
    quit_item: MenuItem<tauri::Wry>,
}

struct DesktopState {
    server_url: String,
    data_dir: PathBuf,
    server_state: av_server::state::AppState,
    native_drag_active: Arc<AtomicBool>,
    quitting: Arc<AtomicBool>,
    tray_handles: Arc<Mutex<Option<TrayHandles>>>,
    current_locale: Arc<Mutex<&'static str>>,
}

fn normalize_tray_locale(raw: &str) -> &'static str {
    let low = raw.trim().to_ascii_lowercase();
    if low.starts_with("ja") {
        "ja-JP"
    } else if low.starts_with("en") {
        "en-US"
    } else {
        "zh-CN"
    }
}

fn detect_os_locale() -> &'static str {
    #[cfg(target_os = "windows")]
    {
        if let Ok(hkcu) = winreg::RegKey::predef(winreg::enums::HKEY_CURRENT_USER)
            .open_subkey("Control Panel\\International")
        {
            if let Ok(name) = hkcu.get_value::<String, _>("LocaleName") {
                return normalize_tray_locale(&name);
            }
        }
    }
    if let Ok(lang) = std::env::var("LC_ALL").or_else(|_| std::env::var("LANG")) {
        return normalize_tray_locale(&lang);
    }
    "zh-CN"
}

fn resolve_initial_tray_locale(db: &av_db::pool::DbPool) -> &'static str {
    let saved = av_db::repo::get_setting(db, "ui_locale")
        .ok()
        .flatten()
        .unwrap_or_default();
    match saved.trim() {
        "en-US" => "en-US",
        "ja-JP" => "ja-JP",
        "zh-CN" => "zh-CN",
        "system" => detect_os_locale(),
        other if !other.is_empty() => normalize_tray_locale(other),
        _ => "zh-CN",
    }
}

struct TrayStrings {
    show: &'static str,
    modding: &'static str,
    scan: &'static str,
    browser: &'static str,
    data: &'static str,
    quit: &'static str,
    tooltip: &'static str,
}

fn tray_strings(locale: &str) -> TrayStrings {
    match normalize_tray_locale(locale) {
        "en-US" => TrayStrings {
            show: "Open AssetVault Window",
            modding: "Open Modding Mode",
            scan: "Scan Library Now",
            browser: "Open in Browser (Low Memory)",
            data: "Open Data Folder",
            quit: "Quit AssetVault",
            tooltip: "AssetVault Library (Rust Core)",
        },
        "ja-JP" => TrayStrings {
            show: "AssetVault ウィンドウを開く",
            modding: "改変モードを開く",
            scan: "ライブラリを今すぐスキャン",
            browser: "ブラウザで開く（省メモリ）",
            data: "データフォルダを開く",
            quit: "AssetVault を完全に終了",
            tooltip: "AssetVault ライブラリ（Rust 軽量コア）",
        },
        _ => TrayStrings {
            show: "打开 AssetVault 窗口",
            modding: "打开改模模式",
            scan: "立即扫描素材库",
            browser: "在浏览器中打开（超低内存）",
            data: "打开数据目录",
            quit: "彻底退出 AssetVault",
            tooltip: "AssetVault 资源库（Rust 轻量内核）",
        },
    }
}

#[cfg(target_os = "windows")]
fn show_native_error_dialog(title: &str, body: &str) {
    use std::os::windows::ffi::OsStrExt;
    extern "system" {
        fn MessageBoxW(
            hwnd: *mut core::ffi::c_void,
            lp_text: *const u16,
            lp_caption: *const u16,
            u_type: u32,
        ) -> i32;
    }
    let to_wide = |s: &str| -> Vec<u16> {
        std::ffi::OsStr::new(s)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect()
    };
    let title_w = to_wide(title);
    let body_w = to_wide(body);
    const MB_OK_ICONERROR: u32 = 0x0000_0010;
    // SAFETY: `body_w` and `title_w` are NUL-terminated UTF-16 buffers valid for the duration of the modal call.
    unsafe {
        MessageBoxW(std::ptr::null_mut(), body_w.as_ptr(), title_w.as_ptr(), MB_OK_ICONERROR);
    }
}

#[cfg(not(target_os = "windows"))]
fn show_native_error_dialog(title: &str, body: &str) {
    eprintln!("[{title}] {body}");
}

fn show_startup_failure(locale: &str, stage: &str, err: &str, logs_dir: &Path) {
    tracing::error!("Fatal startup error ({stage}): {err}");
    let (title, body) = match normalize_tray_locale(locale) {
        "en-US" => (
            "AssetVault Failed to Start",
            format!(
                "AssetVault could not start ({stage}).\n\nDetails:\n{err}\n\nLogs folder:\n{}",
                logs_dir.display()
            ),
        ),
        "ja-JP" => (
            "AssetVault を起動できませんでした",
            format!(
                "AssetVault の起動中にエラーが発生しました（{stage}）。\n\n詳細：\n{err}\n\nログフォルダ：\n{}",
                logs_dir.display()
            ),
        ),
        _ => (
            "AssetVault 启动失败",
            format!(
                "AssetVault 无法启动（{stage}）。\n\n错误详情：\n{err}\n\n日志目录：\n{}",
                logs_dir.display()
            ),
        ),
    };
    show_native_error_dialog(title, &body);
}

fn desktop_dialog_text(locale: &str, key: &str) -> &'static str {
    match (normalize_tray_locale(locale), key) {
        ("en-US", "choose_import_folder") => "Choose Import Folder",
        ("ja-JP", "choose_import_folder") => "インポート先フォルダを選択",
        (_, "choose_import_folder") => "选择导入位置",

        ("en-US", "choose_missing_asset_file") => "Locate Missing Asset File",
        ("ja-JP", "choose_missing_asset_file") => "見つからないファイルの場所を選択",
        (_, "choose_missing_asset_file") => "选择丢失文件的新位置",

        ("en-US", "choose_local_images") => "Choose Local Images",
        ("ja-JP", "choose_local_images") => "ローカル画像を選択",
        (_, "choose_local_images") => "选择本地图片",

        ("en-US", "choose_local_files") => "Choose Local Files",
        ("ja-JP", "choose_local_files") => "ローカルファイルを選択",
        (_, "choose_local_files") => "选择本地文件",

        ("en-US", "filter_images") => "Image Files",
        ("ja-JP", "filter_images") => "画像ファイル",
        (_, "filter_images") => "图片文件",

        ("en-US", "filter_all") => "All Files",
        ("ja-JP", "filter_all") => "すべてのファイル",
        (_, "filter_all") => "所有文件",

        ("en-US", "export_catalog") => "Export Asset Catalog",
        ("ja-JP", "export_catalog") => "アセットカタログをエクスポート",
        (_, "export_catalog") => "导出素材目录",

        _ => "",
    }
}

fn current_ui_locale(state: &DesktopState) -> &'static str {
    state
        .current_locale
        .lock()
        .map(|g| *g)
        .unwrap_or("zh-CN")
}

#[tauri::command]
fn set_tray_locale(state: State<DesktopState>, locale: String) -> Result<bool, String> {
    let norm = normalize_tray_locale(&locale);
    if let Ok(mut loc) = state.current_locale.lock() {
        *loc = norm;
    }
    let ts = tray_strings(norm);
    let guard = state
        .tray_handles
        .lock()
        .map_err(|_| "tray state lock poisoned".to_string())?;
    if let Some(handles) = guard.as_ref() {
        let _ = handles.show_item.set_text(ts.show);
        let _ = handles.modding_item.set_text(ts.modding);
        let _ = handles.scan_item.set_text(ts.scan);
        let _ = handles.browser_item.set_text(ts.browser);
        let _ = handles.data_item.set_text(ts.data);
        let _ = handles.quit_item.set_text(ts.quit);
        let _ = handles.tray.set_tooltip(Some(ts.tooltip));
        return Ok(true);
    }
    Ok(false)
}

fn normalize_os_path(path: PathBuf) -> PathBuf {
    let resolved = std::fs::canonicalize(&path).unwrap_or(path);
    #[cfg(windows)]
    {
        let s = resolved.to_string_lossy();
        if let Some(unc) = s.strip_prefix(r"\\?\UNC\") {
            return PathBuf::from(format!(r"\\{unc}"));
        }
        if let Some(stripped) = s.strip_prefix(r"\\?\") {
            return PathBuf::from(stripped);
        }
    }
    resolved
}

fn pick_data_dir() -> PathBuf {
    if let Ok(env_dir) = std::env::var("ASSETVAULT_DATA") {
        if !env_dir.trim().is_empty() {
            return normalize_os_path(PathBuf::from(env_dir));
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(exe_dir) = exe.parent() {
            for candidate in [
                exe_dir.join("data"),
                exe_dir.join("..").join("data"),
                exe_dir.join("..").join("..").join("data"),
            ] {
                if candidate.exists() {
                    return normalize_os_path(candidate);
                }
            }
            let portable = exe_dir.join("data");
            if std::fs::create_dir_all(&portable).is_ok() {
                return normalize_os_path(portable);
            }
        }
    }
    normalize_os_path(
        dirs::data_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join("AssetVault")
            .join("data"),
    )
}

fn pick_web_dist_dir() -> PathBuf {
    if let Ok(env_dir) = std::env::var("ASSETVAULT_WEB_DIST") {
        if !env_dir.trim().is_empty() {
            return normalize_os_path(PathBuf::from(env_dir));
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(exe_dir) = exe.parent() {
            for candidate in [
                exe_dir.join("web-dist"),
                exe_dir.join("resources").join("web-dist"),
                exe_dir.join("..").join("..").join("apps").join("web").join("dist"),
                exe_dir.join("..").join("..").join("..").join("apps").join("web").join("dist"),
            ] {
                if candidate.join("index.html").exists() {
                    return normalize_os_path(candidate);
                }
            }
        }
    }
    PathBuf::from("apps/web/dist")
}

fn pick_logs_dir(data_dir: &Path) -> PathBuf {
    if let Ok(exe) = std::env::current_exe() {
        if let Some(exe_dir) = exe.parent() {
            let p = exe_dir.join("logs");
            if std::fs::create_dir_all(&p).is_ok() {
                return normalize_os_path(p);
            }
        }
    }
    normalize_os_path(data_dir.join("logs"))
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct SavedWindowBounds {
    width: Option<f64>,
    height: Option<f64>,
    x: Option<i32>,
    y: Option<i32>,
    maximized: Option<bool>,
}

fn load_window_bounds(db: &av_db::pool::DbPool) -> Option<SavedWindowBounds> {
    let raw = av_db::repo::get_setting(db, "window_bounds").ok().flatten()?;
    serde_json::from_str::<SavedWindowBounds>(&raw).ok()
}

fn save_window_bounds(win: &WebviewWindow, db: &av_db::pool::DbPool) {
    let mut bounds = load_window_bounds(db).unwrap_or_default();
    let maximized = win.is_maximized().unwrap_or(false);
    bounds.maximized = Some(maximized);
    if !maximized {
        let scale = win.scale_factor().unwrap_or(1.0).max(0.5);
        if let Ok(size) = win.inner_size() {
            let logical = size.to_logical::<f64>(scale);
            if logical.width >= 1100.0 && logical.height >= 700.0 {
                bounds.width = Some(logical.width.round());
                bounds.height = Some(logical.height.round());
            }
        }
        if let Ok(pos) = win.outer_position() {
            let logical_pos = pos.to_logical::<f64>(scale);
            let x = logical_pos.x.round() as i32;
            let y = logical_pos.y.round() as i32;
            if (-2000..=10000).contains(&x) && (-2000..=10000).contains(&y) {
                bounds.x = Some(x);
                bounds.y = Some(y);
            }
        }
    }
    if let Ok(serialized) = serde_json::to_string(&bounds) {
        let _ = av_db::repo::set_setting(db, "window_bounds", Some(&serialized));
    }
}

fn forward_protocol_urls(server_url: &str, args: impl IntoIterator<Item = String>) {
    for arg in args {
        let cleaned = arg.trim_matches('"').trim();
        if cleaned.to_ascii_lowercase().starts_with("booth-library-manager://") {
            let target = format!("{}/api/import/download", server_url);
            let raw = cleaned.to_string();
            tauri::async_runtime::spawn(async move {
                let _ = reqwest::Client::new()
                    .post(target)
                    .json(&json!({ "protocolUrl": raw }))
                    .send()
                    .await;
            });
        }
    }
}

#[cfg(windows)]
fn extract_exe_from_command(cmd: &str) -> Option<String> {
    let trimmed = cmd.trim();
    if trimmed.is_empty() {
        return None;
    }
    let exe = if let Some(rest) = trimmed.strip_prefix('"') {
        rest.split('"').next().unwrap_or("")
    } else {
        trimmed.split_whitespace().next().unwrap_or("")
    };
    let exe = exe.trim();
    if exe.is_empty() {
        None
    } else {
        Some(exe.to_string())
    }
}

fn open_http_url_in_browser(app: &AppHandle, raw: &str) -> Result<bool, String> {
    let trimmed = raw.trim();
    let parsed = url::Url::parse(trimmed).map_err(|e| format!("无效链接：{e}"))?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err("仅支持打开 http/https 外部链接".to_string());
    }
    app.opener()
        .open_url(parsed.as_str(), None::<&str>)
        .map_err(|e| format!("无法打开浏览器：{e}"))?;
    Ok(true)
}

fn is_local_app_url(url: &url::Url) -> bool {
    matches!(url.scheme(), "http" | "https")
        && matches!(url.host_str(), Some("127.0.0.1") | Some("localhost") | Some("::1"))
}

#[tauri::command]
fn open_external_url(app: AppHandle, url: String) -> Result<bool, String> {
    open_http_url_in_browser(&app, &url)
}

const DEFAULT_UPDATE_REPO: &str = "elysia-5201/asset-vault";

fn normalize_update_repo(raw: Option<&str>) -> String {
    if let Some(val) = raw {
        let trimmed = val.trim().trim_matches('/');
        let mut parts = trimmed.split('/');
        if let (Some(owner), Some(repo), None) = (parts.next(), parts.next(), parts.next()) {
            let valid = |s: &str| {
                !s.is_empty()
                    && s.chars()
                        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
            };
            if valid(owner) && valid(repo) {
                return format!("{owner}/{repo}");
            }
        }
    }
    DEFAULT_UPDATE_REPO.to_string()
}

fn is_allowed_update_url(raw: &str, allowed_repo: &str) -> Result<url::Url, String> {
    let parsed = url::Url::parse(raw.trim()).map_err(|e| format!("Invalid update URL: {e}"))?;
    if parsed.scheme() != "https" {
        return Err("Update URL must use HTTPS".to_string());
    }
    let host = parsed.host_str().unwrap_or("").to_ascii_lowercase();
    let repo_lower = normalize_update_repo(Some(allowed_repo)).to_ascii_lowercase();
    let path_lower = parsed.path().to_ascii_lowercase();
    if path_lower.split('/').any(|seg| seg == "..") {
        return Err("Invalid update URL path".to_string());
    }
    let allowed = (host == "github.com"
        && path_lower.starts_with(&format!("/{repo_lower}/releases/download/")))
        || (host == "api.github.com"
            && path_lower.starts_with(&format!("/repos/{repo_lower}/releases/assets/")));
    if !allowed {
        return Err(format!(
            "Disallowed update URL (expected release asset under {repo_lower}): {host}"
        ));
    }
    Ok(parsed)
}

fn parse_sha256_manifest(raw: &str) -> Option<String> {
    let token = raw.split_whitespace().next()?.trim();
    if token.len() == 64 && token.chars().all(|c| c.is_ascii_hexdigit()) {
        Some(token.to_ascii_lowercase())
    } else {
        None
    }
}

#[tauri::command]
async fn install_app_update(
    app: AppHandle,
    state: State<'_, DesktopState>,
    download_url: String,
    asset_name: Option<String>,
    sha256_url: Option<String>,
) -> Result<Value, String> {
    #[cfg(not(target_os = "windows"))]
    {
        let _ = (app, state, download_url, asset_name, sha256_url);
        return Err("In-app auto-update is currently supported on Windows only".to_string());
    }
    #[cfg(target_os = "windows")]
    {
        let configured_repo = av_db::repo::get_setting(&state.server_state.db, "update_repo")
            .ok()
            .flatten();
        let allowed_repo = normalize_update_repo(configured_repo.as_deref());
        let url = is_allowed_update_url(&download_url, &allowed_repo)?;
        if let Some(ref name) = asset_name {
            if !name.to_ascii_lowercase().ends_with(".zip") {
                return Err("Only portable .zip release packages support automatic installation".to_string());
            }
        } else if !url.path().to_ascii_lowercase().ends_with(".zip") {
            return Err("Only portable .zip release packages support automatic installation".to_string());
        }

        let resolved_sha_url = if let Some(raw_sha) = sha256_url.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            let parsed_sha = is_allowed_update_url(raw_sha, &allowed_repo)?;
            if !parsed_sha.path().to_ascii_lowercase().ends_with(".sha256")
                && parsed_sha.host_str() == Some("github.com")
            {
                return Err("Invalid update checksum URL (expected .sha256 asset)".to_string());
            }
            parsed_sha
        } else if url.host_str() == Some("github.com") {
            is_allowed_update_url(&format!("{}.sha256", url.as_str()), &allowed_repo)?
        } else {
            return Err("Missing .sha256 checksum URL for automatic update; please download manually from GitHub Releases".to_string());
        };

        let current_exe = std::env::current_exe().map_err(|e| e.to_string())?;
        let exe_dir = current_exe
            .parent()
            .ok_or_else(|| "Cannot resolve application directory".to_string())?
            .to_path_buf();

        let update_root = std::env::temp_dir().join(format!("assetvault-update-{}", uuid::Uuid::new_v4()));
        let staged_dir = update_root.join("staged");
        std::fs::create_dir_all(&staged_dir).map_err(|e| e.to_string())?;
        let zip_path = update_root.join("update.zip");

        let mut client_builder = reqwest::Client::builder()
            .timeout(Duration::from_secs(300))
            .user_agent(format!("AssetVault/{}", env!("CARGO_PKG_VERSION")));
        if let Some(proxy_str) = state.server_state.booth.effective_proxy() {
            if proxy_str.starts_with("http://")
                || proxy_str.starts_with("https://")
                || proxy_str.starts_with("socks5")
            {
                if let Ok(proxy) = reqwest::Proxy::all(&proxy_str) {
                    client_builder = client_builder.proxy(proxy);
                }
            }
        }
        let client = client_builder.build().map_err(|e| e.to_string())?;

        let resp = match client.get(url.as_str()).send().await {
            Ok(r) => r,
            Err(e) => {
                let _ = std::fs::remove_dir_all(&update_root);
                return Err(format!("Failed to download update: {e}"));
            }
        };
        if !resp.status().is_success() {
            let code = resp.status().as_u16();
            let _ = std::fs::remove_dir_all(&update_root);
            return Err(format!("Update download failed (HTTP {code})"));
        }
        const MAX_UPDATE_ZIP_BYTES: u64 = 256 * 1024 * 1024;
        if resp.content_length().is_some_and(|n| n > MAX_UPDATE_ZIP_BYTES) {
            let _ = std::fs::remove_dir_all(&update_root);
            return Err("Downloaded update archive exceeds maximum allowed size".to_string());
        }
        let bytes = match resp.bytes().await {
            Ok(b) => b,
            Err(e) => {
                let _ = std::fs::remove_dir_all(&update_root);
                return Err(format!("Failed to read update payload: {e}"));
            }
        };
        if bytes.len() < 1024 * 100 {
            let _ = std::fs::remove_dir_all(&update_root);
            return Err("Downloaded update archive is unexpectedly small".to_string());
        }
        if (bytes.len() as u64) > MAX_UPDATE_ZIP_BYTES {
            let _ = std::fs::remove_dir_all(&update_root);
            return Err("Downloaded update archive exceeds maximum allowed size".to_string());
        }

        // Verify SHA-256 digest against the sibling .sha256 release asset before touching disk/extracting.
        let sha_resp = match client.get(resolved_sha_url.as_str()).send().await {
            Ok(r) if r.status().is_success() => r,
            Ok(r) => {
                let code = r.status().as_u16();
                let _ = std::fs::remove_dir_all(&update_root);
                return Err(format!(
                    "Update checksum (.sha256) unavailable (HTTP {code}); please download manually from GitHub Releases"
                ));
            }
            Err(e) => {
                let _ = std::fs::remove_dir_all(&update_root);
                return Err(format!("Failed to download update checksum (.sha256): {e}"));
            }
        };
        let sha_text = match sha_resp.text().await {
            Ok(t) if t.len() <= 4096 => t,
            _ => {
                let _ = std::fs::remove_dir_all(&update_root);
                return Err("Update checksum file is invalid or oversized".to_string());
            }
        };
        let Some(expected_sha) = parse_sha256_manifest(&sha_text) else {
            let _ = std::fs::remove_dir_all(&update_root);
            return Err("Failed to parse SHA-256 digest from release checksum file".to_string());
        };
        let actual_sha = av_server::routes::domain_d::common::sha256_bytes(&bytes);
        if actual_sha != expected_sha {
            let _ = std::fs::remove_dir_all(&update_root);
            return Err(format!(
                "Update archive SHA-256 mismatch (expected {}, got {}); aborted installation",
                &expected_sha[..12],
                &actual_sha[..12]
            ));
        }

        if let Err(e) = tokio::fs::write(&zip_path, &bytes).await {
            let _ = std::fs::remove_dir_all(&update_root);
            return Err(e.to_string());
        }

        // Extract and verify portable archive contents safely on a blocking thread.
        let zip_for_extract = zip_path.clone();
        let staged_for_extract = staged_dir.clone();
        let extract_res = tokio::task::spawn_blocking(move || -> Result<(), String> {
            let file = std::fs::File::open(&zip_for_extract).map_err(|e| e.to_string())?;
            const MAX_EXTRACTED_BYTES: u64 = 512 * 1024 * 1024;
            let mut archive = zip::ZipArchive::new(file)
                .map_err(|e| format!("Invalid update zip archive: {e}"))?;
            let mut total_written: u64 = 0;
            for i in 0..archive.len() {
                let mut entry = archive.by_index(i).map_err(|e| e.to_string())?;
                let Some(rel_path) = entry.enclosed_name().map(|p| p.to_path_buf()) else {
                    continue;
                };
                let out_path = staged_for_extract.join(rel_path);
                if entry.is_dir() {
                    std::fs::create_dir_all(&out_path).map_err(|e| e.to_string())?;
                } else {
                    if let Some(parent) = out_path.parent() {
                        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
                    }
                    let mut out_file = std::fs::File::create(&out_path).map_err(|e| e.to_string())?;
                    let remaining = MAX_EXTRACTED_BYTES.saturating_sub(total_written);
                    let mut limited = std::io::Read::take(&mut entry, remaining.saturating_add(1));
                    let written = std::io::copy(&mut limited, &mut out_file).map_err(|e| e.to_string())?;
                    total_written = total_written.saturating_add(written);
                    if total_written > MAX_EXTRACTED_BYTES {
                        return Err("Extracted update archive exceeds maximum allowed size".to_string());
                    }
                }
            }
            if !staged_for_extract.join("AssetVault.exe").is_file()
                || !staged_for_extract.join("web-dist").join("index.html").is_file()
            {
                return Err("Update archive is missing AssetVault.exe or web-dist/index.html".to_string());
            }
            Ok(())
        })
        .await;
        match extract_res {
            Ok(Ok(())) => {}
            Ok(Err(e)) => {
                let _ = std::fs::remove_dir_all(&update_root);
                return Err(e);
            }
            Err(e) => {
                let _ = std::fs::remove_dir_all(&update_root);
                return Err(e.to_string());
            }
        }

        let pid = std::process::id();
        let ps_escape = |p: &Path| p.to_string_lossy().replace('\'', "''");
        let script_path = update_root.join("apply-update.ps1");
        let script_body = format!(
            "$ErrorActionPreference = 'Stop'\n\
             $targetPid = {pid}\n\
             for ($i = 0; $i -lt 60; $i++) {{\n\
               if (-not (Get-Process -Id $targetPid -ErrorAction SilentlyContinue)) {{ break }}\n\
               Start-Sleep -Milliseconds 250\n\
             }}\n\
             Start-Sleep -Milliseconds 300\n\
             $staged = '{staged}'\n\
             $exeDir = '{exe_dir}'\n\
             $exePath = '{exe_path}'\n\
             Copy-Item -Path (Join-Path $staged 'AssetVault.exe') -Destination $exePath -Force\n\
             robocopy (Join-Path $staged 'web-dist') (Join-Path $exeDir 'web-dist') /MIR /NFL /NDL /NJH /NJS /NC /NS | Out-Null\n\
             $extSrc = Join-Path $staged 'AssetVault-BOOTH-Chrome-Edge'\n\
             $extDst = Join-Path (Split-Path $exeDir -Parent) 'AssetVault-BOOTH-Chrome-Edge'\n\
             if ((Test-Path $extSrc) -and (Test-Path $extDst)) {{\n\
               robocopy $extSrc $extDst /MIR /NFL /NDL /NJH /NJS /NC /NS | Out-Null\n\
             }}\n\
             Start-Process -FilePath $exePath -WorkingDirectory $exeDir\n\
             Start-Sleep -Seconds 1\n\
             Remove-Item -Recurse -Force '{root}' -ErrorAction SilentlyContinue\n",
            staged = ps_escape(&staged_dir),
            exe_dir = ps_escape(&exe_dir),
            exe_path = ps_escape(&current_exe),
            root = ps_escape(&update_root),
        );
        // Prepend UTF-8 BOM so Windows PowerShell 5.1 decodes CJK paths correctly.
        let mut script_bytes = vec![0xEF, 0xBB, 0xBF];
        script_bytes.extend_from_slice(script_body.as_bytes());
        tokio::fs::write(&script_path, script_bytes)
            .await
            .map_err(|e| e.to_string())?;

        std::process::Command::new("powershell.exe")
            .args([
                "-NoProfile",
                "-WindowStyle",
                "Hidden",
                "-ExecutionPolicy",
                "Bypass",
                "-File",
                &script_path.to_string_lossy(),
            ])
            .spawn()
            .map_err(|e| format!("Failed to launch updater script: {e}"))?;

        state.quitting.store(true, Ordering::SeqCst);
        let app_for_exit = app.clone();
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(Duration::from_millis(350)).await;
            app_for_exit.exit(0);
        });
        Ok(json!({ "ok": true, "restarting": true }))
    }
}

#[tauri::command]
fn set_always_on_top(window: WebviewWindow, enabled: bool) -> Result<bool, String> {
    window
        .set_always_on_top(enabled)
        .map_err(|e| format!("无法切换窗口置顶：{e}"))?;
    Ok(enabled)
}

fn open_or_focus_main_window(app: &AppHandle, server_url: &str) {
    open_or_focus_main_window_with_action(app, server_url, None);
}

fn open_or_focus_main_window_with_action(app: &AppHandle, server_url: &str, action: Option<&str>) {
    if let Some(win) = app.get_webview_window("main") {
        let _ = win.unminimize();
        let _ = win.show();
        let _ = win.set_focus();
        if let Some(act) = action {
            let _ = app.emit("av:tray-action", act);
        }
        return;
    }
    let target_url = match action {
        Some(act) => format!("{}/?trayAction={}", server_url.trim_end_matches('/'), act),
        None => server_url.to_string(),
    };
    let Ok(parsed) = url::Url::parse(&target_url) else {
        return;
    };
    let saved = app
        .try_state::<DesktopState>()
        .and_then(|s| load_window_bounds(&s.server_state.db));
    let mut width = 1440.0;
    let mut height = 920.0;
    let mut saved_pos: Option<(f64, f64)> = None;
    let mut start_maximized = false;
    if let Some(b) = saved {
        if let (Some(w), Some(h)) = (b.width, b.height) {
            if w >= 1100.0 && h >= 700.0 {
                width = w;
                height = h;
            }
        }
        if let (Some(x), Some(y)) = (b.x, b.y) {
            if (-2000..=10000).contains(&x) && (-2000..=10000).contains(&y) {
                saved_pos = Some((x as f64, y as f64));
            }
        }
        start_maximized = b.maximized.unwrap_or(false);
    }

    let app_for_new_win = app.clone();
    let app_for_nav = app.clone();
    let mut builder = WebviewWindowBuilder::new(app, "main", WebviewUrl::External(parsed))
        .title("AssetVault")
        .inner_size(width, height)
        .min_inner_size(1100.0, 700.0)
        .resizable(true)
        .on_new_window(move |url, _features| {
            if matches!(url.scheme(), "http" | "https") {
                let _ = open_http_url_in_browser(&app_for_new_win, url.as_str());
            }
            tauri::webview::NewWindowResponse::Deny
        })
        .on_navigation(move |url| {
            if is_local_app_url(url) || url.as_str() == "about:blank" {
                return true;
            }
            if matches!(url.scheme(), "http" | "https") {
                let _ = open_http_url_in_browser(&app_for_nav, url.as_str());
                return false;
            }
            false
        })
        .additional_browser_args(
            "--js-flags=--max-old-space-size=128 --disable-features=BackForwardCache --disable-background-networking --disable-component-update --disable-sync",
        );
    if let Some((x, y)) = saved_pos {
        builder = builder.position(x, y);
    } else {
        builder = builder.center();
    }
    if start_maximized {
        builder = builder.maximized(true);
    }
    match builder.build() {
        Ok(win) => {
            let app_clone = app.clone();
            win.on_window_event(move |event| {
                if let WindowEvent::CloseRequested { api, .. } = event {
                    let (quitting, close_action) = if let Some(state) = app_clone.try_state::<DesktopState>() {
                        if let Some(w) = app_clone.get_webview_window("main") {
                            save_window_bounds(&w, &state.server_state.db);
                        }
                        let q = state.quitting.load(Ordering::SeqCst);
                        let ca = av_db::repo::get_setting(&state.server_state.db, "close_action")
                            .ok()
                            .flatten()
                            .unwrap_or_else(|| "tray".to_string());
                        (q, ca)
                    } else {
                        (false, "tray".to_string())
                    };
                    if !quitting {
                        if close_action.trim().eq_ignore_ascii_case("quit") {
                            if let Some(state) = app_clone.try_state::<DesktopState>() {
                                state.quitting.store(true, Ordering::SeqCst);
                            }
                            app_clone.exit(0);
                        } else {
                            // Destroy WebView2 window on close to drop RAM to ~15 MB while keeping backend & tray alive!
                            api.prevent_close();
                            if let Some(w) = app_clone.get_webview_window("main") {
                                let _ = w.destroy();
                            }
                        }
                    }
                }
            });
        }
        Err(e) => {
            tracing::error!("Failed to create main window: {e}");
        }
    }
}

#[tauri::command]
fn get_desktop_prefs(state: State<'_, DesktopState>) -> Result<Value, String> {
    let current_exe = std::env::current_exe()
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_default();

    #[cfg(windows)]
    let (autostart, protocol_exe) = {
        use winreg::enums::HKEY_CURRENT_USER;
        use winreg::RegKey;
        let hkcu = RegKey::predef(HKEY_CURRENT_USER);
        let auto = hkcu
            .open_subkey(r"Software\Microsoft\Windows\CurrentVersion\Run")
            .ok()
            .and_then(|k| k.get_value::<String, _>("AssetVault").ok())
            .map(|v| !v.trim().is_empty())
            .unwrap_or(false);
        let proto_exe = hkcu
            .open_subkey(r"Software\Classes\booth-library-manager\shell\open\command")
            .ok()
            .and_then(|k| k.get_value::<String, _>("").ok())
            .and_then(|v| extract_exe_from_command(&v));
        (auto, proto_exe)
    };
    #[cfg(not(windows))]
    let (autostart, protocol_exe): (bool, Option<String>) = (false, None);

    Ok(json!({
        "autostart": autostart,
        "protocolRegistered": protocol_exe.is_some(),
        "protocolExe": protocol_exe,
        "currentExe": current_exe,
        "dataDir": state.data_dir.to_string_lossy(),
        "logsDir": state.server_state.logs_dir.to_string_lossy(),
        "serverUrl": state.server_url,
        "serverPort": state.server_state.port,
    }))
}

#[tauri::command]
fn set_autostart(enabled: bool, start_minimized: bool) -> Result<Value, String> {
    #[cfg(windows)]
    {
        use winreg::enums::HKEY_CURRENT_USER;
        use winreg::RegKey;
        let hkcu = RegKey::predef(HKEY_CURRENT_USER);
        let (key, _) = hkcu
            .create_subkey(r"Software\Microsoft\Windows\CurrentVersion\Run")
            .map_err(|e| e.to_string())?;
        if enabled {
            let exe = std::env::current_exe().map_err(|e| e.to_string())?;
            let val = if start_minimized {
                format!("\"{}\" --tray", exe.to_string_lossy())
            } else {
                format!("\"{}\"", exe.to_string_lossy())
            };
            key.set_value("AssetVault", &val).map_err(|e| e.to_string())?;
        } else {
            let _ = key.delete_value("AssetVault");
        }
        Ok(json!({ "ok": true, "autostart": enabled }))
    }
    #[cfg(not(windows))]
    {
        let _ = (enabled, start_minimized);
        Err("仅支持 Windows 开机自启".to_string())
    }
}

#[tauri::command]
fn register_protocol() -> Result<Value, String> {
    #[cfg(windows)]
    {
        use winreg::enums::HKEY_CURRENT_USER;
        use winreg::RegKey;
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        let exe_str = exe.to_string_lossy().to_string();
        let hkcu = RegKey::predef(HKEY_CURRENT_USER);
        let (proto_key, _) = hkcu
            .create_subkey(r"Software\Classes\booth-library-manager")
            .map_err(|e| e.to_string())?;
        proto_key
            .set_value("", &"URL:AssetVault BOOTH Protocol")
            .map_err(|e| e.to_string())?;
        proto_key
            .set_value("URL Protocol", &"")
            .map_err(|e| e.to_string())?;
        let (cmd_key, _) = hkcu
            .create_subkey(r"Software\Classes\booth-library-manager\shell\open\command")
            .map_err(|e| e.to_string())?;
        cmd_key
            .set_value("", &format!("\"{exe_str}\" \"%1\""))
            .map_err(|e| e.to_string())?;
        Ok(json!({ "ok": true, "exe": exe_str }))
    }
    #[cfg(not(windows))]
    {
        Err("仅支持 Windows 协议注册".to_string())
    }
}

#[tauri::command]
fn open_directory(state: State<'_, DesktopState>, path: String) -> Result<bool, String> {
    let trimmed = path.trim();
    if trimmed.is_empty() {
        return Err("目录路径不能为空".to_string());
    }
    if trimmed.starts_with(r"\\") || trimmed.to_ascii_uppercase().starts_with(r"\\?\UNC\") {
        return Err("不支持打开网络 UNC 路径".to_string());
    }
    let pb = PathBuf::from(trimmed);
    let norm = av_core::pathnorm::normalize_path(trimmed);
    let known_dirs = [
        state.data_dir.to_string_lossy().to_string(),
        state.server_state.logs_dir.to_string_lossy().to_string(),
        state.server_state.backups_dir().to_string_lossy().to_string(),
    ];
    let is_known = known_dirs
        .iter()
        .any(|d| av_core::pathnorm::normalize_path(d) == norm);
    if !pb.exists() {
        if is_known {
            std::fs::create_dir_all(&pb).map_err(|e| e.to_string())?;
        } else {
            return Err("目录不存在".to_string());
        }
    }
    if !pb.is_dir() {
        return Err("路径不是目录".to_string());
    }
    #[cfg(target_os = "windows")]
    {
        std::process::Command::new("explorer.exe")
            .arg(&pb)
            .spawn()
            .map_err(|e| e.to_string())?;
    }
    Ok(true)
}

fn current_ui_locale_from_app(app: &AppHandle) -> &'static str {
    app.try_state::<DesktopState>()
        .map(|s| current_ui_locale(&s))
        .unwrap_or("zh-CN")
}

#[tauri::command]
async fn choose_import_folder(app: AppHandle, default_path: Option<String>) -> Option<String> {
    let loc = current_ui_locale_from_app(&app);
    let mut dialog = app
        .dialog()
        .file()
        .set_title(desktop_dialog_text(loc, "choose_import_folder"));
    if let Some(p) = default_path {
        let pb = PathBuf::from(&p);
        if pb.is_absolute() && pb.exists() {
            dialog = dialog.set_directory(pb);
        }
    }
    tokio::task::spawn_blocking(move || {
        dialog
            .blocking_pick_folder()
            .and_then(|p| p.into_path().ok())
            .map(|p| p.to_string_lossy().to_string())
    })
    .await
    .ok()
    .flatten()
}

#[tauri::command]
async fn choose_missing_asset_file(app: AppHandle) -> Option<String> {
    let loc = current_ui_locale_from_app(&app);
    let dialog = app
        .dialog()
        .file()
        .set_title(desktop_dialog_text(loc, "choose_missing_asset_file"));
    tokio::task::spawn_blocking(move || {
        dialog
            .blocking_pick_file()
            .and_then(|p| p.into_path().ok())
            .map(|p| p.to_string_lossy().to_string())
    })
    .await
    .ok()
    .flatten()
}

#[derive(Deserialize)]
struct LocalFilesOpts {
    kind: Option<String>,
}

#[tauri::command]
async fn choose_local_files(app: AppHandle, options: Option<LocalFilesOpts>) -> Vec<String> {
    let loc = current_ui_locale_from_app(&app);
    let is_images = options.and_then(|o| o.kind).as_deref() == Some("images");
    let mut dialog = app.dialog().file().set_title(desktop_dialog_text(
        loc,
        if is_images { "choose_local_images" } else { "choose_local_files" },
    ));
    if is_images {
        dialog = dialog
            .add_filter(
                desktop_dialog_text(loc, "filter_images"),
                &["png", "jpg", "jpeg", "webp", "gif", "bmp", "avif"],
            )
            .add_filter(desktop_dialog_text(loc, "filter_all"), &["*"]);
    }
    tokio::task::spawn_blocking(move || {
        dialog
            .blocking_pick_files()
            .unwrap_or_default()
            .into_iter()
            .filter_map(|p| p.into_path().ok())
            .map(|p| p.to_string_lossy().to_string())
            .collect()
    })
    .await
    .unwrap_or_default()
}

#[tauri::command]
async fn reveal_library_file(state: State<'_, DesktopState>, asset_id: i64) -> Result<bool, String> {
    if asset_id <= 0 {
        return Ok(false);
    }
    let row = av_db::repo::get_asset_path_row(&state.server_state.db, asset_id)
        .map_err(|e| e.message)?;
    let Some(asset) = row else {
        return Ok(false);
    };
    if asset.status != "present" {
        return Ok(false);
    }
    let raw_trimmed = asset.path.trim();
    if raw_trimmed.starts_with("\\") || raw_trimmed.starts_with("//") {
        return Err("不允许定位网络 UNC 路径".to_string());
    }
    let pb = PathBuf::from(raw_trimmed);
    if !pb.is_absolute() || !pb.exists() {
        return Ok(false);
    }
    #[cfg(target_os = "windows")]
    {
        let arg = format!("/select,{}", pb.to_string_lossy());
        let _ = std::process::Command::new("explorer.exe").arg(arg).spawn();
        Ok(true)
    }
    #[cfg(not(target_os = "windows"))]
    {
        Ok(false)
    }
}

#[tauri::command]
async fn export_catalog(
    app: AppHandle,
    state: State<'_, DesktopState>,
    format: String,
    include_local_paths: bool,
) -> Result<bool, String> {
    if format != "json" && format != "csv" {
        return Err("无效的目录导出请求".to_string());
    }
    let date = chrono::Utc::now().format("%Y-%m-%d").to_string();
    let default_name = format!("assetvault-catalog-{date}.{format}");
    let loc = current_ui_locale(&state);
    let mut dialog = app
        .dialog()
        .file()
        .set_title(desktop_dialog_text(loc, "export_catalog"))
        .set_file_name(&default_name)
        .add_filter(format.to_uppercase(), &[format.as_str()]);
    if let Some(dl) = dirs::download_dir() {
        dialog = dialog.set_directory(dl);
    }
    let target_opt = tokio::task::spawn_blocking(move || {
        dialog.blocking_save_file().and_then(|p| p.into_path().ok())
    })
    .await
    .map_err(|e| e.to_string())?;
    let Some(target) = target_opt else {
        return Ok(false);
    };
    let url = format!(
        "{}/api/export/catalog?format={}&includeLocalPaths={}",
        state.server_url,
        format,
        if include_local_paths { "1" } else { "0" }
    );
    let resp = reqwest::get(&url).await.map_err(|e| e.to_string())?;
    if !resp.status().is_success() {
        return Err(format!("目录导出失败（HTTP {}）", resp.status().as_u16()));
    }
    let bytes = resp.bytes().await.map_err(|e| e.to_string())?;
    tokio::fs::write(&target, &bytes).await.map_err(|e| e.to_string())?;
    Ok(true)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ArchiveDragEntry {
    asset_id: i64,
    entry_path: String,
    nested: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ArchiveExtractReq {
    asset_id: i64,
    entry_prefix: Option<String>,
    nested: Option<String>,
}

#[tauri::command]
async fn extract_archive_and_open(
    state: State<'_, DesktopState>,
    req: ArchiveExtractReq,
) -> Result<Value, String> {
    let url = format!("{}/api/assets/{}/extract-temp", state.server_url, req.asset_id);
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(60))
        .build()
        .unwrap_or_else(|_| reqwest::Client::new());
    let resp = client
        .post(&url)
        .json(&json!({ "entryPrefix": req.entry_prefix, "nested": req.nested }))
        .send()
        .await
        .map_err(|e| e.to_string())?;
    let body: Value = resp.json().await.map_err(|e| e.to_string())?;
    if let Some(dir) = body.get("dir").and_then(|v| v.as_str()) {
        #[cfg(target_os = "windows")]
        {
            let _ = std::process::Command::new("explorer.exe").arg(dir).spawn();
        }
        return Ok(body);
    }
    let msg = body
        .pointer("/error/message")
        .and_then(|v| v.as_str())
        .unwrap_or("解压失败");
    Ok(json!({ "ok": false, "error": msg }))
}

#[tauri::command]
async fn prepare_archive_drag(
    state: State<'_, DesktopState>,
    entry: ArchiveDragEntry,
) -> Result<Value, String> {
    let row = match av_db::repo::get_asset_path_row(&state.server_state.db, entry.asset_id) {
        Ok(Some(r)) if r.status == "present" => r,
        _ => return Ok(json!({ "error": "本地素材文件不可用" })),
    };
    let archive_path = PathBuf::from(&row.path);
    if !archive_path.exists() {
        return Ok(json!({ "error": "压缩包文件不存在" }));
    }
    let file_name = Path::new(&entry.entry_path)
        .file_name()
        .map(|s| av_core::pathnorm::sanitize_file_name(&s.to_string_lossy()))
        .unwrap_or_else(|| "file.bin".to_string());
    let token = uuid::Uuid::new_v4().to_string();
    let stage_dir = state.data_dir.join("drag-staging").join(&token);
    let dest = stage_dir.join(&file_name);

    let archive_clone = archive_path.clone();
    let entry_path = entry.entry_path.clone();
    let nested_opt = entry.nested.clone().filter(|s| !s.trim().is_empty());
    let stage_dir_clone = stage_dir.clone();
    let dest_clone = dest.clone();
    let extract_res = tokio::task::spawn_blocking(move || {
        if let Some(nested) = nested_opt {
            let nested_ext = Path::new(&nested)
                .extension()
                .and_then(|s| s.to_str())
                .map(|s| s.to_ascii_lowercase())
                .filter(|e| matches!(e.as_str(), "zip" | "rar" | "7z"))
                .unwrap_or_else(|| "zip".to_string());
            let nested_tmp = stage_dir_clone.join(format!(".nested.{nested_ext}"));
            av_core::archive::extract_archive_entry_to_file(
                &archive_clone,
                &nested,
                &nested_tmp,
                512 * 1024 * 1024,
            )?;
            let res = av_core::archive::extract_archive_entry_to_file(
                &nested_tmp,
                &entry_path,
                &dest_clone,
                512 * 1024 * 1024,
            );
            let _ = std::fs::remove_file(&nested_tmp);
            res
        } else {
            av_core::archive::extract_archive_entry_to_file(
                &archive_clone,
                &entry_path,
                &dest_clone,
                512 * 1024 * 1024,
            )
        }
    })
    .await
    .map_err(|e| e.to_string())?;

    if let Err(e) = extract_res {
        return Ok(json!({ "error": e.message }));
    }

    if let Ok(mut map) = state.server_state.drag_tokens.lock() {
        let now = Instant::now();
        map.retain(|_, v| {
            let keep = now.duration_since(v.created_at) < Duration::from_secs(120);
            if !keep {
                if let Some(parent) = v.path.parent() {
                    let _ = std::fs::remove_dir_all(parent);
                }
            }
            keep
        });
        map.insert(
            token.clone(),
            av_server::state::StagedToken {
                path: dest,
                created_at: now,
            },
        );
    }
    Ok(json!({ "token": token }))
}

#[derive(Serialize)]
struct DragResult {
    ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    retry: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}

#[tauri::command]
async fn start_archive_drag(
    window: WebviewWindow,
    state: State<'_, DesktopState>,
    token: String,
) -> Result<DragResult, String> {
    if state.native_drag_active.swap(true, Ordering::SeqCst) {
        return Ok(DragResult {
            ok: false,
            retry: None,
            error: Some("已有一个文件正在拖动".to_string()),
        });
    }
    let staged = state
        .server_state
        .drag_tokens
        .lock()
        .ok()
        .and_then(|m| m.get(&token).map(|s| s.path.clone()));
    let Some(file_path) = staged.filter(|p| p.exists()) else {
        state.native_drag_active.store(false, Ordering::SeqCst);
        return Ok(DragResult {
            ok: false,
            retry: Some(true),
            error: Some("文件需要重新准备".to_string()),
        });
    };

    let clean_path = normalize_os_path(file_path);
    let win_clone = window.clone();
    let (tx, rx) = tokio::sync::oneshot::channel::<Result<(), String>>();
    let dispatch_res = window.run_on_main_thread(move || {
        let item = drag::DragItem::Files(vec![clean_path]);
        let icon = drag::Image::Raw(include_bytes!("../icons/icon.png").to_vec());
        let res = drag::start_drag(
            &win_clone,
            item,
            icon,
            |_result, _cursor| {},
            drag::Options::default(),
        )
        .map_err(|e| e.to_string());
        let _ = tx.send(res);
    });
    let res = match dispatch_res {
        Ok(()) => rx
            .await
            .unwrap_or_else(|_| Err("主线程拖动任务未返回结果".to_string())),
        Err(e) => Err(e.to_string()),
    };
    state.native_drag_active.store(false, Ordering::SeqCst);
    match res {
        Ok(()) => Ok(DragResult {
            ok: true,
            retry: None,
            error: None,
        }),
        Err(e) => Ok(DragResult {
            ok: false,
            retry: None,
            error: Some(format!("系统未能启动文件拖动: {e}")),
        }),
    }
}

const MAX_LOG_BYTES: u64 = 5 * 1024 * 1024;

#[derive(Clone)]
struct RollingFileMakeWriter {
    log_path: PathBuf,
    lock: Arc<Mutex<Option<std::fs::File>>>,
}

impl RollingFileMakeWriter {
    fn new(logs_dir: &Path) -> Self {
        let _ = std::fs::create_dir_all(logs_dir);
        let log_path = logs_dir.join("assetvault.log");
        let file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&log_path)
            .ok();
        Self {
            log_path,
            lock: Arc::new(Mutex::new(file)),
        }
    }

    fn rotate_if_needed(log_path: &Path, guard: &mut Option<std::fs::File>) {
        let too_big = guard
            .as_ref()
            .and_then(|f| f.metadata().ok())
            .map(|m| m.len() >= MAX_LOG_BYTES)
            .unwrap_or(false);
        if !too_big {
            return;
        }
        *guard = None;
        let rot2 = log_path.with_extension("log.2");
        let rot1 = log_path.with_extension("log.1");
        let _ = std::fs::remove_file(&rot2);
        if rot1.exists() {
            let _ = std::fs::rename(&rot1, &rot2);
        }
        if log_path.exists() {
            let _ = std::fs::rename(log_path, &rot1);
        }
        *guard = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(log_path)
            .ok();
    }
}

struct RollingFileGuard {
    log_path: PathBuf,
    lock: Arc<Mutex<Option<std::fs::File>>>,
}

impl std::io::Write for RollingFileGuard {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        if let Ok(mut guard) = self.lock.lock() {
            RollingFileMakeWriter::rotate_if_needed(&self.log_path, &mut guard);
            if guard.is_none() {
                *guard = std::fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(&self.log_path)
                    .ok();
            }
            if let Some(ref mut f) = *guard {
                let _ = f.write_all(buf);
                let _ = f.flush();
            }
        }
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        if let Ok(mut guard) = self.lock.lock() {
            if let Some(ref mut f) = *guard {
                let _ = f.flush();
            }
        }
        Ok(())
    }
}

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for RollingFileMakeWriter {
    type Writer = RollingFileGuard;

    fn make_writer(&'a self) -> Self::Writer {
        RollingFileGuard {
            log_path: self.log_path.clone(),
            lock: self.lock.clone(),
        }
    }
}

pub fn run() {
    let data_dir = pick_data_dir();
    let logs_dir = pick_logs_dir(&data_dir);
    let web_dist_dir = pick_web_dist_dir();

    let log_writer = RollingFileMakeWriter::new(&logs_dir);
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "asset_vault_desktop=info,av_server=info".into()),
        )
        .with_ansi(false)
        .with_writer(log_writer)
        .init();

    tracing::info!(
        "AssetVault desktop starting v{} (data={}, logs={}, web_dist={})",
        env!("CARGO_PKG_VERSION"),
        data_dir.display(),
        logs_dir.display(),
        web_dist_dir.display()
    );

    let boot_locale = detect_os_locale();
    let rt = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(e) => {
            show_startup_failure(boot_locale, "Tokio runtime", &e.to_string(), &logs_dir);
            return;
        }
    };

    let handle = match rt.block_on(start_server(StartOptions {
        data_dir: data_dir.clone(),
        logs_dir: logs_dir.clone(),
        web_dist_dir,
        version: env!("CARGO_PKG_VERSION").to_string(),
        ports: vec![7317, 7318, 7319, 7320, 7321],
    })) {
        Ok(h) => h,
        Err(e) => {
            show_startup_failure(boot_locale, "Embedded HTTP Server / SQLite", &e.to_string(), &logs_dir);
            return;
        }
    };

    let server_url = handle.url.clone();
    let server_state = handle.state.clone();
    let handle_holder = Arc::new(Mutex::new(Some(handle)));
    let handle_for_exit = handle_holder.clone();
    let quitting = Arc::new(AtomicBool::new(false));
    let quitting_tray = quitting.clone();

    let tray_handles = Arc::new(Mutex::new(None));
    let tray_handles_setup = tray_handles.clone();
    let initial_tray_locale = resolve_initial_tray_locale(&server_state.db);

    let desktop_state = DesktopState {
        server_url: server_url.clone(),
        data_dir: data_dir.clone(),
        server_state,
        native_drag_active: Arc::new(AtomicBool::new(false)),
        quitting,
        tray_handles,
        current_locale: Arc::new(Mutex::new(initial_tray_locale)),
    };

    let url_for_single = server_url.clone();
    let url_for_setup = server_url.clone();

    let app = tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_single_instance::init(move |app, argv, _cwd| {
            open_or_focus_main_window(app, &url_for_single);
            forward_protocol_urls(&url_for_single, argv);
        }))
        .manage(desktop_state)
        .invoke_handler(tauri::generate_handler![
            choose_import_folder,
            choose_missing_asset_file,
            choose_local_files,
            reveal_library_file,
            export_catalog,
            extract_archive_and_open,
            prepare_archive_drag,
            start_archive_drag,
            get_desktop_prefs,
            set_autostart,
            register_protocol,
            open_directory,
            open_external_url,
            set_always_on_top,
            set_tray_locale,
            install_app_update,
        ])
        .setup(move |app| {
            let ts = tray_strings(initial_tray_locale);
            let show_item = MenuItem::with_id(app, "show", ts.show, true, None::<&str>)?;
            let modding_item = MenuItem::with_id(app, "open_modding", ts.modding, true, None::<&str>)?;
            let scan_item = MenuItem::with_id(app, "scan_library", ts.scan, true, None::<&str>)?;
            let sep1 = PredefinedMenuItem::separator(app)?;
            let browser_item = MenuItem::with_id(app, "open_browser", ts.browser, true, None::<&str>)?;
            let data_item = MenuItem::with_id(app, "open_data", ts.data, true, None::<&str>)?;
            let sep2 = PredefinedMenuItem::separator(app)?;
            let quit_item = MenuItem::with_id(app, "quit", ts.quit, true, None::<&str>)?;
            let menu = Menu::with_items(
                app,
                &[
                    &show_item,
                    &modding_item,
                    &scan_item,
                    &sep1,
                    &browser_item,
                    &data_item,
                    &sep2,
                    &quit_item,
                ],
            )?;

            let url_click = url_for_setup.clone();
            let url_menu = url_for_setup.clone();
            let url_browser = url_for_setup.clone();
            let data_dir_menu = data_dir.clone();
            let quitting_menu = quitting_tray.clone();

            let mut tray_builder = TrayIconBuilder::new()
                .tooltip(ts.tooltip)
                .menu(&menu)
                .show_menu_on_left_click(false);
            if let Some(icon) = app.default_window_icon().cloned() {
                tray_builder = tray_builder.icon(icon);
            }
            let tray = tray_builder
                .on_tray_icon_event(move |tray, event| {
                    if let TrayIconEvent::Click {
                        button: MouseButton::Left,
                        button_state: MouseButtonState::Up,
                        ..
                    } = event
                    {
                        open_or_focus_main_window(tray.app_handle(), &url_click);
                    }
                })
                .on_menu_event(move |app_handle, event| match event.id().as_ref() {
                    "show" => open_or_focus_main_window(app_handle, &url_menu),
                    "open_modding" => {
                        open_or_focus_main_window_with_action(app_handle, &url_menu, Some("modding"))
                    }
                    "scan_library" => {
                        open_or_focus_main_window_with_action(app_handle, &url_menu, Some("scan"))
                    }
                    "open_browser" => {
                        let _ = open_http_url_in_browser(app_handle, &url_browser);
                    }
                    "open_data" => {
                        #[cfg(target_os = "windows")]
                        {
                            let _ = std::process::Command::new("explorer.exe")
                                .arg(&data_dir_menu)
                                .spawn();
                        }
                    }
                    "quit" => {
                        quitting_menu.store(true, Ordering::SeqCst);
                        app_handle.exit(0);
                    }
                    _ => {}
                })
                .build(app)?;

            if let Ok(mut guard) = tray_handles_setup.lock() {
                *guard = Some(TrayHandles {
                    tray,
                    show_item,
                    modding_item,
                    scan_item,
                    browser_item,
                    data_item,
                    quit_item,
                });
            }

            let start_minimized_pref = app
                .try_state::<DesktopState>()
                .and_then(|s| av_db::repo::get_setting(&s.server_state.db, "start_minimized").ok().flatten())
                .map(|v| v == "1")
                .unwrap_or(false);
            let args: Vec<String> = std::env::args().collect();
            let start_in_tray = start_minimized_pref
                || args.iter().any(|a| a == "--tray" || a == "--minimized");
            if !start_in_tray {
                open_or_focus_main_window(app.handle(), &url_for_setup);
            }
            forward_protocol_urls(&url_for_setup, args);
            Ok(())
        })
        .build(tauri::generate_context!());

    let app = match app {
        Ok(a) => a,
        Err(e) => {
            show_startup_failure(initial_tray_locale, "Tauri Window Shell", &e.to_string(), &logs_dir);
            if let Ok(mut guard) = handle_for_exit.lock() {
                if let Some(h) = guard.take() {
                    rt.block_on(h.shutdown());
                }
            }
            return;
        }
    };

    app.run(move |_app_handle, event| {
        if let tauri::RunEvent::ExitRequested { api, code, .. } = event {
            if code.is_none() {
                // Keep running in system tray when main window is destroyed!
                api.prevent_exit();
            }
        } else if let tauri::RunEvent::Exit = event {
            if let Ok(mut guard) = handle_for_exit.lock() {
                if let Some(h) = guard.take() {
                    rt.block_on(h.shutdown());
                }
            }
        }
    });
}
