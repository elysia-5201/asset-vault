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
use tauri::{AppHandle, Manager, State, WebviewUrl, WebviewWindow, WebviewWindowBuilder, WindowEvent};
use tauri_plugin_dialog::DialogExt;

struct DesktopState {
    server_url: String,
    data_dir: PathBuf,
    server_state: av_server::state::AppState,
    native_drag_active: Arc<AtomicBool>,
    quitting: Arc<AtomicBool>,
}

fn pick_data_dir() -> PathBuf {
    if let Ok(env_dir) = std::env::var("ASSETVAULT_DATA") {
        if !env_dir.trim().is_empty() {
            return PathBuf::from(env_dir);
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
                    return candidate;
                }
            }
            let portable = exe_dir.join("data");
            if std::fs::create_dir_all(&portable).is_ok() {
                return portable;
            }
        }
    }
    dirs::data_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("AssetVault")
        .join("data")
}

fn pick_web_dist_dir() -> PathBuf {
    if let Ok(env_dir) = std::env::var("ASSETVAULT_WEB_DIST") {
        if !env_dir.trim().is_empty() {
            return PathBuf::from(env_dir);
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
                    return candidate;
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
                return p;
            }
        }
    }
    data_dir.join("logs")
}

fn open_or_focus_main_window(app: &AppHandle, server_url: &str) {
    if let Some(win) = app.get_webview_window("main") {
        let _ = win.unminimize();
        let _ = win.show();
        let _ = win.set_focus();
        return;
    }
    let Ok(parsed) = url::Url::parse(server_url) else {
        return;
    };
    let builder = WebviewWindowBuilder::new(app, "main", WebviewUrl::External(parsed))
        .title("AssetVault 资源库")
        .inner_size(1440.0, 920.0)
        .min_inner_size(1100.0, 700.0)
        .resizable(true)
        .center()
        .additional_browser_args(
            "--js-flags=--max-old-space-size=128 --disable-features=BackForwardCache --disable-background-networking --disable-component-update --disable-sync",
        );
    match builder.build() {
        Ok(win) => {
            let app_clone = app.clone();
            win.on_window_event(move |event| {
                if let WindowEvent::CloseRequested { api, .. } = event {
                    let quitting = app_clone
                        .try_state::<DesktopState>()
                        .map(|s| s.quitting.load(Ordering::SeqCst))
                        .unwrap_or(false);
                    if !quitting {
                        // Destroy WebView2 window on close to drop RAM to ~15 MB while keeping backend & tray alive!
                        api.prevent_close();
                        if let Some(w) = app_clone.get_webview_window("main") {
                            let _ = w.destroy();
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
async fn choose_import_folder(app: AppHandle, default_path: Option<String>) -> Option<String> {
    let mut dialog = app.dialog().file().set_title("选择导入位置");
    if let Some(p) = default_path {
        let pb = PathBuf::from(&p);
        if pb.is_absolute() && pb.exists() {
            dialog = dialog.set_directory(pb);
        }
    }
    dialog
        .blocking_pick_folder()
        .and_then(|p| p.into_path().ok())
        .map(|p| p.to_string_lossy().to_string())
}

#[tauri::command]
async fn choose_missing_asset_file(app: AppHandle) -> Option<String> {
    app.dialog()
        .file()
        .set_title("选择丢失文件的新位置")
        .blocking_pick_file()
        .and_then(|p| p.into_path().ok())
        .map(|p| p.to_string_lossy().to_string())
}

#[derive(Deserialize)]
struct LocalFilesOpts {
    kind: Option<String>,
}

#[tauri::command]
async fn choose_local_files(app: AppHandle, options: Option<LocalFilesOpts>) -> Vec<String> {
    let is_images = options.and_then(|o| o.kind).as_deref() == Some("images");
    let mut dialog = app
        .dialog()
        .file()
        .set_title(if is_images { "选择本地图片" } else { "选择本地文件" });
    if is_images {
        dialog = dialog
            .add_filter("图片文件", &["png", "jpg", "jpeg", "webp", "gif", "bmp", "avif"])
            .add_filter("所有文件", &["*"]);
        dialog
            .blocking_pick_files()
            .unwrap_or_default()
            .into_iter()
            .filter_map(|p| p.into_path().ok())
            .map(|p| p.to_string_lossy().to_string())
            .collect()
    } else {
        dialog
            .blocking_pick_file()
            .and_then(|p| p.into_path().ok())
            .map(|p| vec![p.to_string_lossy().to_string()])
            .unwrap_or_default()
    }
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
    let pb = PathBuf::from(&asset.path);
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
    let mut dialog = app
        .dialog()
        .file()
        .set_title("导出素材目录")
        .set_file_name(&default_name)
        .add_filter(format.to_uppercase(), &[format.as_str()]);
    if let Some(dl) = dirs::download_dir() {
        dialog = dialog.set_directory(dl);
    }
    let Some(target) = dialog.blocking_save_file().and_then(|p| p.into_path().ok()) else {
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
    #[allow(dead_code)]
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
    let client = reqwest::Client::new();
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
    let dest_clone = dest.clone();
    let extract_res = tokio::task::spawn_blocking(move || {
        av_core::archive::extract_zip_entry_to_file(
            &archive_clone,
            &entry_path,
            &dest_clone,
            512 * 1024 * 1024,
        )
    })
    .await
    .map_err(|e| e.to_string())?;

    if let Err(e) = extract_res {
        return Ok(json!({ "error": e.message }));
    }

    if let Ok(mut map) = state.server_state.drag_tokens.lock() {
        let now = Instant::now();
        map.retain(|_, v| now.duration_since(v.created_at) < Duration::from_secs(120));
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

    let item = drag::DragItem::Files(vec![file_path]);
    let icon = drag::Image::Raw(include_bytes!("../icons/icon.png").to_vec());
    let res = drag::start_drag(
        &window,
        item,
        icon,
        |_result, _cursor| {},
        drag::Options::default(),
    );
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

pub fn run() {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "asset_vault_desktop=info,av_server=info".into()),
        )
        .init();

    let data_dir = pick_data_dir();
    let logs_dir = pick_logs_dir(&data_dir);
    let web_dist_dir = pick_web_dist_dir();

    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("build tokio runtime");

    let handle = rt
        .block_on(start_server(StartOptions {
            data_dir: data_dir.clone(),
            logs_dir,
            web_dist_dir,
            version: env!("CARGO_PKG_VERSION").to_string(),
            ports: vec![7317, 7318, 7319, 7320, 7321],
        }))
        .expect("start embedded AssetVault Rust server");

    let server_url = handle.url.clone();
    let server_state = handle.state.clone();
    let handle_holder = Arc::new(Mutex::new(Some(handle)));
    let handle_for_exit = handle_holder.clone();
    let quitting = Arc::new(AtomicBool::new(false));
    let quitting_tray = quitting.clone();

    let desktop_state = DesktopState {
        server_url: server_url.clone(),
        data_dir: data_dir.clone(),
        server_state,
        native_drag_active: Arc::new(AtomicBool::new(false)),
        quitting,
    };

    let url_for_single = server_url.clone();
    let url_for_setup = server_url.clone();

    let app = tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_single_instance::init(move |app, argv, _cwd| {
            open_or_focus_main_window(app, &url_for_single);
            for arg in argv {
                let cleaned = arg.trim_matches('"').trim();
                if cleaned.to_ascii_lowercase().starts_with("booth-library-manager://") {
                    let target = format!("{}/api/import/download", url_for_single);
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
        ])
        .setup(move |app| {
            let show_item = MenuItem::with_id(app, "show", "打开 AssetVault 窗口", true, None::<&str>)?;
            let browser_item = MenuItem::with_id(app, "open_browser", "在浏览器中打开（超低内存）", true, None::<&str>)?;
            let data_item = MenuItem::with_id(app, "open_data", "打开数据目录", true, None::<&str>)?;
            let sep = PredefinedMenuItem::separator(app)?;
            let quit_item = MenuItem::with_id(app, "quit", "彻底退出 AssetVault", true, None::<&str>)?;
            let menu = Menu::with_items(app, &[&show_item, &browser_item, &data_item, &sep, &quit_item])?;

            let url_click = url_for_setup.clone();
            let url_menu = url_for_setup.clone();
            let url_browser = url_for_setup.clone();
            let data_dir_menu = data_dir.clone();
            let quitting_menu = quitting_tray.clone();

            let _tray = TrayIconBuilder::new()
                .icon(app.default_window_icon().cloned().expect("default icon"))
                .tooltip("AssetVault 资源库（Rust 轻量内核）")
                .menu(&menu)
                .show_menu_on_left_click(false)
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
                    "open_browser" => {
                        #[cfg(target_os = "windows")]
                        {
                            let _ = std::process::Command::new("cmd")
                                .args(["/c", "start", "", &url_browser])
                                .spawn();
                        }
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

            let start_in_tray = std::env::args().any(|a| a == "--tray" || a == "--minimized");
            if !start_in_tray {
                open_or_focus_main_window(app.handle(), &url_for_setup);
            }
            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("error building AssetVault Tauri application");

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
