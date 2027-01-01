use super::common::{is_loopback_host_name, require_loopback_origin, unity_endpoint_plan, UnityMcpClient};
use super::unity_editor_prefs::{
    ensure_unity_mcp_auto_start_in_store, read_unity_mcp_editor_prefs, UnityAutoStartStoreOutcome,
};
use crate::error::ApiResult;
use crate::state::AppState;
use av_core::error::AppError;
use av_db::repo::now_iso;
use axum::extract::State;
use axum::http::HeaderMap;
use axum::routing::{get, post};
use axum::{Json, Router};
use serde_json::{json, Value};
use std::io::Read;
use std::net::ToSocketAddrs;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};
use url::Url;

const AUTO_LAUNCH_COOLDOWN: Duration = Duration::from_secs(20);
const STARTUP_WAIT_MAX: Duration = Duration::from_secs(8);
const STARTUP_POLL_INTERVAL: Duration = Duration::from_millis(250);
const DEFAULT_MCP_PACKAGE_SPEC: &str = "mcpforunityserver";
const MCP_PACKAGE_SPEC_ENV: &str = "ASSET_VAULT_UNITY_MCP_PACKAGE";
const UNITY_AUTO_START_PREF_RETRY_COOLDOWN: Duration = Duration::from_secs(30);
const UNITY_AUTO_START_PREF_KEY: &str = "MCPForUnity.AutoStartOnLoad";
const UNITY_AUTO_START_PREF_CSHARP: &str = r#"if (!UnityEditor.EditorPrefs.GetBool("MCPForUnity.AutoStartOnLoad", false)) {
    UnityEditor.EditorPrefs.SetBool("MCPForUnity.AutoStartOnLoad", true);
    return "enabled";
}
return "already_enabled";"#;

static AUTO_LAUNCH_ENABLED: AtomicBool = AtomicBool::new(true);

#[derive(Debug, Clone)]
pub struct LaunchError {
    pub code: &'static str,
    pub status: u16,
    pub message: String,
}

impl LaunchError {
    fn uvx_not_found() -> Self {
        Self {
            code: "UVX_NOT_FOUND",
            status: 503,
            message: "未找到 uvx，请先安装 uv（https://docs.astral.sh/uv/）或在 Unity 中手动启动 MCP Server。".to_string(),
        }
    }

    fn failed(message: impl Into<String>) -> Self {
        Self {
            code: "MCP_LAUNCH_FAILED",
            status: 500,
            message: message.into(),
        }
    }

    pub fn into_app_error(self) -> AppError {
        AppError::new(self.code, self.message, self.status)
    }
}

#[derive(Default)]
struct ManagedMcpState {
    child: Option<Child>,
    target_url: Option<String>,
    uvx_path: Option<String>,
    started_at: Option<String>,
    last_attempt: Option<Instant>,
    last_error: Option<String>,
    stderr_tail: Option<Arc<Mutex<String>>>,
}

static MANAGED_STATE: LazyLock<Mutex<ManagedMcpState>> =
    LazyLock::new(|| Mutex::new(ManagedMcpState::default()));

static LAUNCH_GATE: LazyLock<tokio::sync::Mutex<()>> =
    LazyLock::new(|| tokio::sync::Mutex::new(()));

#[derive(Default)]
struct AutoStartPrefSyncState {
    synced: bool,
    in_flight: bool,
    last_attempt: Option<Instant>,
}

static AUTO_START_PREF_STATE: LazyLock<Mutex<AutoStartPrefSyncState>> =
    LazyLock::new(|| Mutex::new(AutoStartPrefSyncState::default()));

struct AutoStartInFlightGuard;

impl Drop for AutoStartInFlightGuard {
    fn drop(&mut self) {
        let mut st = AUTO_START_PREF_STATE
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        st.in_flight = false;
    }
}

#[cfg(windows)]
mod win_job {
    use std::ffi::c_void;
    use std::os::windows::io::AsRawHandle;
    use std::process::Child;
    use std::sync::LazyLock;

    const JOB_OBJECT_EXTENDED_LIMIT_INFORMATION_CLASS: u32 = 9;
    const JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE: u32 = 0x0000_2000;

    #[repr(C)]
    #[derive(Default)]
    struct JobObjectBasicLimitInformation {
        per_process_user_time_limit: i64,
        per_job_user_time_limit: i64,
        limit_flags: u32,
        minimum_working_set_size: usize,
        maximum_working_set_size: usize,
        active_process_limit: u32,
        affinity: usize,
        priority_class: u32,
        scheduling_class: u32,
    }

    #[repr(C)]
    #[derive(Default)]
    struct IoCounters {
        read_operation_count: u64,
        write_operation_count: u64,
        other_operation_count: u64,
        read_transfer_count: u64,
        write_transfer_count: u64,
        other_transfer_count: u64,
    }

    #[repr(C)]
    #[derive(Default)]
    struct JobObjectExtendedLimitInformation {
        basic_limit_information: JobObjectBasicLimitInformation,
        io_info: IoCounters,
        process_memory_limit: usize,
        job_memory_limit: usize,
        peak_process_memory_used: usize,
        peak_job_memory_used: usize,
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn CreateJobObjectW(lp_job_attributes: *mut c_void, lp_name: *const u16) -> *mut c_void;
        fn SetInformationJobObject(
            h_job: *mut c_void,
            job_object_info_class: u32,
            lp_job_object_info: *const c_void,
            cb_job_object_info_length: u32,
        ) -> i32;
        fn AssignProcessToJobObject(h_job: *mut c_void, h_process: *mut c_void) -> i32;
        fn CloseHandle(h_object: *mut c_void) -> i32;
    }

    struct JobHandle(*mut c_void);

    // SAFETY: A Windows Job Object handle is an opaque kernel handle safe to share across threads.
    unsafe impl Send for JobHandle {}
    unsafe impl Sync for JobHandle {}

    static MCP_JOB: LazyLock<Option<JobHandle>> = LazyLock::new(|| unsafe {
        let handle = CreateJobObjectW(std::ptr::null_mut(), std::ptr::null());
        if handle.is_null() {
            return None;
        }
        let mut info = JobObjectExtendedLimitInformation::default();
        info.basic_limit_information.limit_flags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        let ok = SetInformationJobObject(
            handle,
            JOB_OBJECT_EXTENDED_LIMIT_INFORMATION_CLASS,
            (&info as *const JobObjectExtendedLimitInformation).cast::<c_void>(),
            std::mem::size_of::<JobObjectExtendedLimitInformation>() as u32,
        );
        if ok == 0 {
            CloseHandle(handle);
            return None;
        }
        Some(JobHandle(handle))
    });

    pub fn attach_child(child: &Child) {
        if let Some(job) = MCP_JOB.as_ref() {
            let proc_handle = child.as_raw_handle();
            // SAFETY: Both `job.0` and `proc_handle` are valid kernel handles for the duration of the call.
            let ok = unsafe { AssignProcessToJobObject(job.0, proc_handle) };
            if ok == 0 {
                tracing::debug!(
                    pid = child.id(),
                    err = %std::io::Error::last_os_error(),
                    "AssignProcessToJobObject returned 0 (process may already be in a nested job)"
                );
            }
        }
    }
}

pub fn is_auto_launch_enabled() -> bool {
    AUTO_LAUNCH_ENABLED.load(Ordering::Relaxed)
}

pub fn set_auto_launch_enabled(enabled: bool) {
    let prev = AUTO_LAUNCH_ENABLED.swap(enabled, Ordering::Relaxed);
    if !prev && enabled {
        let mut st = AUTO_START_PREF_STATE
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        st.synced = false;
        st.last_attempt = None;
    }
}

pub fn is_unity_editor_auto_start_synced() -> bool {
    AUTO_START_PREF_STATE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .synced
}

fn should_schedule_auto_start_sync(mcp_url: &str) -> bool {
    if !is_auto_launch_enabled() || derive_http_base_url(mcp_url).is_none() {
        return false;
    }
    let mut st = AUTO_START_PREF_STATE
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if st.synced || st.in_flight {
        return false;
    }
    if let Some(last) = st.last_attempt {
        if last.elapsed() < UNITY_AUTO_START_PREF_RETRY_COOLDOWN {
            return false;
        }
    }
    st.in_flight = true;
    st.last_attempt = Some(Instant::now());
    true
}

/// Try enabling `MCPForUnity.AutoStartOnLoad` (plus HTTP transport & launch confirmation) directly
/// in the local Unity EditorPrefs store (Windows Registry) without requiring Unity to be connected.
/// Returns `true` if the store already had auto-start enabled or was updated successfully.
pub async fn ensure_unity_editor_auto_start_offline(create_if_missing: bool) -> bool {
    if !is_auto_launch_enabled() {
        return false;
    }
    if !create_if_missing && is_unity_editor_auto_start_synced() {
        return true;
    }
    let outcome = tokio::task::spawn_blocking(move || {
        ensure_unity_mcp_auto_start_in_store(create_if_missing)
    })
    .await
    .unwrap_or(UnityAutoStartStoreOutcome::StoreUnavailable);
    match outcome {
        UnityAutoStartStoreOutcome::AlreadyEnabled => {
            let mut st = AUTO_START_PREF_STATE
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            st.synced = true;
            true
        }
        UnityAutoStartStoreOutcome::Updated(keys) => {
            let mut st = AUTO_START_PREF_STATE
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            st.synced = true;
            tracing::info!(
                keys = ?keys,
                "Enabled Unity MCP Auto-Start preferences directly in Unity EditorPrefs store"
            );
            true
        }
        UnityAutoStartStoreOutcome::StoreUnavailable => false,
        UnityAutoStartStoreOutcome::Error(err) => {
            tracing::debug!(
                error = %err,
                "Direct Unity EditorPrefs store update failed; will fall back to online MCP sync"
            );
            false
        }
    }
}

/// Best-effort background sync: prefer direct Unity EditorPrefs store update (offline-capable on
/// Windows Registry), and fall back to calling `EditorPrefs.SetBool` over the active Unity MCP
/// session on platforms/environments where the direct store is unavailable.
pub fn schedule_unity_editor_auto_start_sync(mcp_url: &str) {
    if !should_schedule_auto_start_sync(mcp_url) {
        return;
    }
    let Ok(handle) = tokio::runtime::Handle::try_current() else {
        let mut st = AUTO_START_PREF_STATE
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        st.in_flight = false;
        return;
    };
    let url = mcp_url.to_string();
    handle.spawn(async move {
        let _guard = AutoStartInFlightGuard;
        if ensure_unity_editor_auto_start_offline(false).await {
            return;
        }
        let mut client = UnityMcpClient::new(vec![url.clone()], 4_000);
        if client.try_connect_once(Duration::from_secs(3)).await.is_err() {
            return;
        }
        match client.csharp(UNITY_AUTO_START_PREF_CSHARP).await {
            Ok(out) => {
                let status = out.trim().trim_matches('"');
                if matches!(status, "enabled" | "already_enabled") {
                    let mut st = AUTO_START_PREF_STATE
                        .lock()
                        .unwrap_or_else(|e| e.into_inner());
                    st.synced = true;
                    if status == "enabled" {
                        tracing::info!(
                            key = UNITY_AUTO_START_PREF_KEY,
                            "Enabled Unity MCP Auto-Start Server on Editor Load in Unity EditorPrefs"
                        );
                    }
                }
            }
            Err(err) => {
                tracing::debug!(
                    key = UNITY_AUTO_START_PREF_KEY,
                    error = %err.message,
                    "Skipped Unity EditorPrefs auto-start sync (will retry on next connection)"
                );
            }
        }
    });
}

pub fn mcp_package_spec() -> String {
    std::env::var(MCP_PACKAGE_SPEC_ENV)
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| DEFAULT_MCP_PACKAGE_SPEC.to_string())
}

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/api/unity/mcp-server/status", get(get_mcp_server_status))
        .route("/api/unity/mcp-server/start", post(post_mcp_server_start))
        .route("/api/unity/mcp-server/stop", post(post_mcp_server_stop))
}

/// Parse a local loopback Unity MCP endpoint URL into `(http_base_url, dial_host, port)`.
/// Refuses non-loopback or non-HTTP URLs (`https://` is rejected because `mcpforunityserver --transport http`
/// only serves plaintext HTTP on loopback).
pub fn derive_http_base_url(mcp_url: &str) -> Option<(String, String, u16)> {
    let parsed = Url::parse(mcp_url.trim()).ok()?;
    if parsed.scheme() != "http" {
        return None;
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return None;
    }
    let host_raw = parsed.host_str()?;
    if !is_loopback_host_name(host_raw) {
        return None;
    }
    let port = parsed.port_or_known_default()?;
    let base = format!("http://{host_raw}:{port}");
    let dial_host = host_raw
        .trim_start_matches('[')
        .trim_end_matches(']')
        .to_string();
    Some((base, dial_host, port))
}

fn is_executable_file(path: &Path) -> bool {
    std::fs::metadata(path)
        .map(|m| m.is_file())
        .unwrap_or(false)
}

fn candidate_uvx_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(path_var) = std::env::var_os("PATH") {
        dirs.extend(std::env::split_paths(&path_var));
    }
    if let Some(home) = std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
    {
        dirs.push(home.join(".local").join("bin"));
        dirs.push(home.join(".cargo").join("bin"));
        #[cfg(windows)]
        {
            dirs.push(home.join("scoop").join("shims"));
            dirs.push(home.join("AppData").join("Local").join("Programs").join("uv"));
        }
    }
    #[cfg(windows)]
    if let Some(local_app) = std::env::var_os("LOCALAPPDATA") {
        dirs.push(PathBuf::from(local_app).join("Programs").join("uv"));
    }
    #[cfg(not(windows))]
    {
        dirs.push(PathBuf::from("/opt/homebrew/bin"));
        dirs.push(PathBuf::from("/usr/local/bin"));
    }
    dirs
}

pub fn find_uvx_binary() -> Option<PathBuf> {
    let dirs = candidate_uvx_dirs();
    // On Windows, only match real Windows executables (.exe first across all dirs, then .cmd),
    // never extensionless POSIX shell scripts (e.g. from Git Bash / MSYS2).
    #[cfg(windows)]
    let bin_names: &[&str] = &["uvx.exe", "uvx.cmd"];
    #[cfg(not(windows))]
    let bin_names: &[&str] = &["uvx"];

    for name in bin_names {
        for dir in &dirs {
            let candidate = dir.join(name);
            if is_executable_file(&candidate) {
                return Some(candidate);
            }
        }
    }
    None
}

fn tcp_port_listening(host: &str, port: u16) -> bool {
    let Ok(addrs) = (host, port).to_socket_addrs() else {
        return false;
    };
    for addr in addrs {
        if std::net::TcpStream::connect_timeout(&addr, Duration::from_millis(200)).is_ok() {
            return true;
        }
    }
    false
}

fn refresh_child_alive(st: &mut ManagedMcpState) -> Option<u32> {
    if let Some(child) = st.child.as_mut() {
        match child.try_wait() {
            Ok(Some(status)) => {
                let tail = st
                    .stderr_tail
                    .as_ref()
                    .and_then(|buf| buf.lock().ok().map(|g| g.trim().to_string()))
                    .unwrap_or_default();
                let msg = if tail.is_empty() {
                    format!("Unity MCP 服务进程已退出（{status}）")
                } else {
                    format!("Unity MCP 服务进程已退出（{status}）：{tail}")
                };
                st.last_error = Some(msg);
                st.child = None;
                st.target_url = None;
                st.started_at = None;
                st.stderr_tail = None;
                None
            }
            Ok(None) => Some(child.id()),
            Err(_) => {
                st.child = None;
                st.target_url = None;
                st.started_at = None;
                st.stderr_tail = None;
                None
            }
        }
    } else {
        None
    }
}

fn kill_child_tree(child: &mut Child) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let pid = child.id().to_string();
        let _ = Command::new("taskkill")
            .args(["/PID", &pid, "/T", "/F"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .status();
    }
    let _ = child.kill();
    let _ = child.wait();
}

fn take_managed_child() -> Option<Child> {
    let mut st = MANAGED_STATE.lock().unwrap_or_else(|e| e.into_inner());
    let child = st.child.take();
    st.target_url = None;
    st.started_at = None;
    st.stderr_tail = None;
    child
}

fn spawn_stderr_drain(mut stderr: std::process::ChildStderr) -> Arc<Mutex<String>> {
    const MAX_TAIL_BYTES: usize = 512;
    let buf = Arc::new(Mutex::new(String::new()));
    let buf_clone = Arc::clone(&buf);
    let _ = std::thread::Builder::new()
        .name("unity-mcp-stderr".to_string())
        .spawn(move || {
            let mut chunk = [0u8; 512];
            while let Ok(n) = stderr.read(&mut chunk) {
                if n == 0 {
                    break;
                }
                let text = String::from_utf8_lossy(&chunk[..n]);
                if let Ok(mut guard) = buf_clone.lock() {
                    guard.push_str(&text);
                    if guard.len() > MAX_TAIL_BYTES {
                        let mut cut = guard.len() - MAX_TAIL_BYTES;
                        while !guard.is_char_boundary(cut) {
                            cut += 1;
                        }
                        guard.drain(..cut);
                    }
                }
            }
        });
    buf
}

fn spawn_mcp_process(
    uvx: &Path,
    http_base_url: &str,
) -> Result<(Child, Option<Arc<Mutex<String>>>), LaunchError> {
    let pkg = mcp_package_spec();
    let mut cmd = Command::new(uvx);
    cmd.args([
        "--from",
        pkg.as_str(),
        "mcp-for-unity",
        "--transport",
        "http",
        "--http-url",
        http_base_url,
    ])
    .stdin(Stdio::null())
    .stdout(Stdio::null())
    .stderr(Stdio::piped());

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }

    let mut child = cmd
        .spawn()
        .map_err(|e| LaunchError::failed(format!("启动 Unity MCP 服务失败（{}）：{e}", uvx.display())))?;

    #[cfg(windows)]
    win_job::attach_child(&child);

    let tail = child.stderr.take().map(spawn_stderr_drain);
    Ok((child, tail))
}

/// Ensure a local Unity MCP HTTP server is running for `mcp_url`.
/// Returns `Ok(true)` if the port is now listening, `Ok(false)` if skipped (e.g. cooldown / disabled),
/// or `Err(LaunchError)` if launch failed.
pub async fn ensure_started(mcp_url: &str, force: bool) -> Result<bool, LaunchError> {
    if !force && !is_auto_launch_enabled() {
        return Ok(false);
    }
    let Some((base_url, host, port)) = derive_http_base_url(mcp_url) else {
        return Ok(false);
    };

    if is_auto_launch_enabled() {
        let _ = ensure_unity_editor_auto_start_offline(false).await;
    }

    let _gate = LAUNCH_GATE.lock().await;

    let already_listening = tokio::task::spawn_blocking({
        let h = host.clone();
        move || tcp_port_listening(&h, port)
    })
    .await
    .unwrap_or(false);
    if already_listening {
        return Ok(true);
    }

    let (need_spawn, old_child) = {
        let mut st = MANAGED_STATE.lock().unwrap_or_else(|e| e.into_inner());
        let alive_pid = refresh_child_alive(&mut st);
        if alive_pid.is_some() && st.target_url.as_deref() == Some(base_url.as_str()) {
            (false, None)
        } else {
            if !force {
                if let Some(last) = st.last_attempt {
                    if last.elapsed() < AUTO_LAUNCH_COOLDOWN {
                        return Ok(false);
                    }
                }
            }
            let old = st.child.take();
            if old.is_some() {
                st.target_url = None;
                st.started_at = None;
                st.stderr_tail = None;
            }
            st.last_attempt = Some(Instant::now());
            (true, old)
        }
    };

    if let Some(mut old) = old_child {
        let _ = tokio::task::spawn_blocking(move || kill_child_tree(&mut old)).await;
    }

    if need_spawn {
        let uvx = match tokio::task::spawn_blocking(find_uvx_binary)
            .await
            .ok()
            .flatten()
        {
            Some(p) => p,
            None => {
                let err = LaunchError::uvx_not_found();
                let mut st = MANAGED_STATE.lock().unwrap_or_else(|e| e.into_inner());
                st.last_error = Some(err.message.clone());
                return Err(err);
            }
        };
        let uvx_display = uvx.to_string_lossy().into_owned();
        let spawn_res = tokio::task::spawn_blocking({
            let uvx_clone = uvx.clone();
            let base_clone = base_url.clone();
            move || spawn_mcp_process(&uvx_clone, &base_clone)
        })
        .await
        .map_err(|e| LaunchError::failed(format!("启动线程异常：{e}")))?;

        match spawn_res {
            Ok((child, stderr_tail)) => {
                let pid = child.id();
                tracing::info!(
                    pid,
                    url = %base_url,
                    uvx = %uvx_display,
                    "Auto-launched local Unity MCP HTTP server"
                );
                let mut st = MANAGED_STATE.lock().unwrap_or_else(|e| e.into_inner());
                st.child = Some(child);
                st.stderr_tail = stderr_tail;
                st.target_url = Some(base_url.clone());
                st.uvx_path = Some(uvx_display);
                st.started_at = Some(now_iso());
                st.last_error = None;
            }
            Err(err) => {
                let mut st = MANAGED_STATE.lock().unwrap_or_else(|e| e.into_inner());
                st.last_error = Some(err.message.clone());
                return Err(err);
            }
        }
    }

    let deadline = Instant::now() + STARTUP_WAIT_MAX;
    while Instant::now() < deadline {
        let listening = tokio::task::spawn_blocking({
            let h = host.clone();
            move || tcp_port_listening(&h, port)
        })
        .await
        .unwrap_or(false);
        if listening {
            return Ok(true);
        }
        {
            let mut st = MANAGED_STATE.lock().unwrap_or_else(|e| e.into_inner());
            if refresh_child_alive(&mut st).is_none() {
                let err = st
                    .last_error
                    .clone()
                    .unwrap_or_else(|| "Unity MCP 服务启动后立即退出".to_string());
                return Err(LaunchError::failed(err));
            }
        }
        tokio::time::sleep(STARTUP_POLL_INTERVAL).await;
    }

    // Still starting up (e.g. first-time uvx package download); leave running in background.
    Ok(false)
}

/// Synchronous stop used during `ServerHandle::shutdown()` after the HTTP server has drained.
pub fn stop_managed_server() -> bool {
    if let Some(mut child) = take_managed_child() {
        kill_child_tree(&mut child);
        true
    } else {
        false
    }
}

/// Async stop serialized with `LAUNCH_GATE` so it cannot race with an in-flight `ensure_started()`.
pub async fn stop_managed_server_async() -> bool {
    let _gate = LAUNCH_GATE.lock().await;
    let Some(mut child) = take_managed_child() else {
        return false;
    };
    let _ = tokio::task::spawn_blocking(move || kill_child_tree(&mut child)).await;
    true
}

async fn status_snapshot(state: &AppState) -> Value {
    let plan = unity_endpoint_plan(&state.db);
    let primary = plan.urls.first().cloned().unwrap_or_default();
    let parsed = derive_http_base_url(&primary);
    let port_open = if let Some((_, ref host, port)) = parsed {
        let h = host.clone();
        tokio::task::spawn_blocking(move || tcp_port_listening(&h, port))
            .await
            .unwrap_or(false)
    } else {
        false
    };
    let uvx_detected = tokio::task::spawn_blocking(find_uvx_binary)
        .await
        .ok()
        .flatten()
        .map(|p| p.to_string_lossy().into_owned());
    let editor_prefs = tokio::task::spawn_blocking(read_unity_mcp_editor_prefs)
        .await
        .unwrap_or_default();

    let (managed, pid, target_url, started_at, last_error) = {
        let mut st = MANAGED_STATE.lock().unwrap_or_else(|e| e.into_inner());
        let pid = refresh_child_alive(&mut st);
        (
            pid.is_some(),
            pid,
            st.target_url
                .clone()
                .or_else(|| parsed.map(|(b, _, _)| b)),
            st.started_at.clone(),
            st.last_error.clone(),
        )
    };

    json!({
        "running": port_open,
        "managed": managed,
        "pid": pid,
        "targetUrl": target_url,
        "uvxPath": uvx_detected,
        "startedAt": started_at,
        "lastError": last_error,
        "autoLaunch": is_auto_launch_enabled(),
        "unityEditorAutoStartSynced": is_unity_editor_auto_start_synced() || editor_prefs.auto_start_on_load == Some(true),
        "unityEditorPrefs": editor_prefs,
    })
}

async fn get_mcp_server_status(State(state): State<AppState>) -> ApiResult<Json<Value>> {
    Ok(Json(status_snapshot(&state).await))
}

async fn post_mcp_server_start(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> ApiResult<Json<Value>> {
    require_loopback_origin(&headers, "只允许本机回环操作 Unity MCP 服务")?;
    let plan = unity_endpoint_plan(&state.db);
    let Some(primary) = plan.urls.first().cloned() else {
        return Err(AppError::invalid("未配置有效的本机 Unity MCP 地址").into());
    };
    if derive_http_base_url(&primary).is_none() {
        return Err(
            AppError::invalid("当前配置的 Unity MCP 地址不支持本机自动拉起（仅支持 http:// 回环地址）").into(),
        );
    }
    let ready = ensure_started(&primary, true)
        .await
        .map_err(|e| e.into_app_error())?;
    let mut snap = status_snapshot(&state).await;
    if let Some(obj) = snap.as_object_mut() {
        obj.insert("ready".to_string(), json!(ready));
    }
    Ok(Json(snap))
}

async fn post_mcp_server_stop(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> ApiResult<Json<Value>> {
    require_loopback_origin(&headers, "只允许本机回环操作 Unity MCP 服务")?;
    let stopped = stop_managed_server_async().await;
    let mut snap = status_snapshot(&state).await;
    if let Some(obj) = snap.as_object_mut() {
        obj.insert("stopped".to_string(), json!(stopped));
    }
    Ok(Json(snap))
}

#[cfg(test)]
mod tests {
    use super::*;

    static TEST_GLOBAL_LOCK: LazyLock<Mutex<()>> = LazyLock::new(|| Mutex::new(()));

    #[test]
    fn derive_http_base_url_allows_http_loopback_and_rejects_https_or_remote() {
        assert_eq!(
            derive_http_base_url("http://127.0.0.1:8080/mcp"),
            Some(("http://127.0.0.1:8080".to_string(), "127.0.0.1".to_string(), 8080))
        );
        assert_eq!(
            derive_http_base_url("http://localhost:8081/mcp/"),
            Some(("http://localhost:8081".to_string(), "localhost".to_string(), 8081))
        );
        assert_eq!(
            derive_http_base_url("http://[::1]:8080/mcp"),
            Some(("http://[::1]:8080".to_string(), "::1".to_string(), 8080))
        );
        assert_eq!(derive_http_base_url("https://127.0.0.1:8080/mcp"), None);
        assert_eq!(derive_http_base_url("http://192.168.1.50:8080/mcp"), None);
        assert_eq!(derive_http_base_url("http://user:pass@127.0.0.1:8080/mcp"), None);
        assert_eq!(derive_http_base_url("ftp://127.0.0.1:8080/mcp"), None);
    }

    #[test]
    fn auto_launch_flag_toggles_cleanly() {
        let _lock = TEST_GLOBAL_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let prev = is_auto_launch_enabled();
        set_auto_launch_enabled(false);
        assert!(!is_auto_launch_enabled());
        set_auto_launch_enabled(true);
        assert!(is_auto_launch_enabled());
        set_auto_launch_enabled(prev);
    }

    #[test]
    fn take_managed_child_clears_stale_target_url_and_metadata() {
        {
            let mut st = MANAGED_STATE.lock().unwrap_or_else(|e| e.into_inner());
            st.target_url = Some("http://127.0.0.1:8089".to_string());
            st.started_at = Some("2027-01-01T00:00:00Z".to_string());
            st.stderr_tail = Some(Arc::new(Mutex::new("sample stderr".to_string())));
        }
        assert!(take_managed_child().is_none());
        let st = MANAGED_STATE.lock().unwrap_or_else(|e| e.into_inner());
        assert!(st.target_url.is_none());
        assert!(st.started_at.is_none());
        assert!(st.stderr_tail.is_none());
    }

    #[test]
    fn uvx_not_found_error_uses_503_and_dedicated_code() {
        let err = LaunchError::uvx_not_found().into_app_error();
        assert_eq!(err.code, "UVX_NOT_FOUND");
        assert_eq!(err.status, 503);
    }

    #[test]
    fn default_package_spec_falls_back_to_mcpforunityserver() {
        if std::env::var(MCP_PACKAGE_SPEC_ENV).is_err() {
            assert_eq!(mcp_package_spec(), "mcpforunityserver");
        }
    }

    #[test]
    fn unity_auto_start_pref_sync_guards_remote_disabled_and_resets_on_reenable() {
        let _lock = TEST_GLOBAL_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        assert!(UNITY_AUTO_START_PREF_CSHARP.contains(UNITY_AUTO_START_PREF_KEY));
        assert!(UNITY_AUTO_START_PREF_CSHARP.contains("EditorPrefs.SetBool"));

        let prev = is_auto_launch_enabled();
        {
            let mut st = AUTO_START_PREF_STATE
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            st.synced = false;
            st.in_flight = false;
            st.last_attempt = None;
        }

        set_auto_launch_enabled(true);
        assert!(!should_schedule_auto_start_sync("http://192.168.1.50:8080/mcp"));
        assert!(!should_schedule_auto_start_sync("https://127.0.0.1:8080/mcp"));

        set_auto_launch_enabled(false);
        assert!(!should_schedule_auto_start_sync("http://127.0.0.1:8080/mcp"));

        {
            let mut st = AUTO_START_PREF_STATE
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            st.synced = true;
        }
        assert!(is_unity_editor_auto_start_synced());
        set_auto_launch_enabled(true);
        assert!(!is_unity_editor_auto_start_synced());

        {
            let mut st = AUTO_START_PREF_STATE
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            st.synced = false;
            st.in_flight = false;
            st.last_attempt = None;
        }
        set_auto_launch_enabled(prev);
    }
}
