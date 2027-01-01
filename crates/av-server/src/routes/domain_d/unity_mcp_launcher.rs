use super::common::{is_loopback_host_name, require_loopback_origin, unity_endpoint_plan};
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

static AUTO_LAUNCH_ENABLED: AtomicBool = AtomicBool::new(true);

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

pub fn is_auto_launch_enabled() -> bool {
    AUTO_LAUNCH_ENABLED.load(Ordering::Relaxed)
}

pub fn set_auto_launch_enabled(enabled: bool) {
    AUTO_LAUNCH_ENABLED.store(enabled, Ordering::Relaxed);
}

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/api/unity/mcp-server/status", get(get_mcp_server_status))
        .route("/api/unity/mcp-server/start", post(post_mcp_server_start))
        .route("/api/unity/mcp-server/stop", post(post_mcp_server_stop))
}

/// Parse a local loopback Unity MCP endpoint URL into `(http_base_url, host, port)`.
/// Refuses non-loopback or non-HTTP(S) URLs so we never attempt to spawn a server for remote hosts.
pub fn derive_http_base_url(mcp_url: &str) -> Option<(String, String, u16)> {
    let parsed = Url::parse(mcp_url.trim()).ok()?;
    if parsed.scheme() != "http" && parsed.scheme() != "https" {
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
    let base = format!("{}://{}:{}", parsed.scheme(), host_raw, port);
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

pub fn find_uvx_binary() -> Option<PathBuf> {
    #[cfg(windows)]
    let bin_names: &[&str] = &["uvx.exe", "uvx.cmd", "uvx"];
    #[cfg(not(windows))]
    let bin_names: &[&str] = &["uvx"];

    if let Some(path_var) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_var) {
            for name in bin_names {
                let candidate = dir.join(name);
                if is_executable_file(&candidate) {
                    return Some(candidate);
                }
            }
        }
    }

    let mut fallbacks: Vec<PathBuf> = Vec::new();
    if let Some(home) = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")).map(PathBuf::from) {
        fallbacks.push(home.join(".local").join("bin"));
        fallbacks.push(home.join(".cargo").join("bin"));
        #[cfg(windows)]
        {
            fallbacks.push(home.join("scoop").join("shims"));
            fallbacks.push(home.join("AppData").join("Local").join("Programs").join("uv"));
        }
    }
    #[cfg(windows)]
    if let Some(local_app) = std::env::var_os("LOCALAPPDATA") {
        fallbacks.push(PathBuf::from(local_app).join("Programs").join("uv"));
    }
    #[cfg(not(windows))]
    {
        fallbacks.push(PathBuf::from("/opt/homebrew/bin"));
        fallbacks.push(PathBuf::from("/usr/local/bin"));
    }

    for dir in fallbacks {
        for name in bin_names {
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
                st.stderr_tail = None;
                None
            }
            Ok(None) => Some(child.id()),
            Err(_) => {
                st.child = None;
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
) -> Result<(Child, Option<Arc<Mutex<String>>>), String> {
    let mut cmd = Command::new(uvx);
    cmd.args([
        "--from",
        "mcpforunityserver",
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
        .map_err(|e| format!("启动 Unity MCP 服务失败（{}）：{e}", uvx.display()))?;
    let tail = child.stderr.take().map(spawn_stderr_drain);
    Ok((child, tail))
}

/// Ensure a local Unity MCP HTTP server is running for `mcp_url`.
/// Returns `Ok(true)` if the port is now listening, `Ok(false)` if skipped (e.g. cooldown / disabled),
/// or `Err(reason)` if launch failed.
pub async fn ensure_started(mcp_url: &str, force: bool) -> Result<bool, String> {
    if !force && !is_auto_launch_enabled() {
        return Ok(false);
    }
    let Some((base_url, host, port)) = derive_http_base_url(mcp_url) else {
        return Ok(false);
    };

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

    let need_spawn = {
        let mut st = MANAGED_STATE.lock().unwrap_or_else(|e| e.into_inner());
        let alive_pid = refresh_child_alive(&mut st);
        if alive_pid.is_some() && st.target_url.as_deref() == Some(base_url.as_str()) {
            false
        } else {
            if !force {
                if let Some(last) = st.last_attempt {
                    if last.elapsed() < AUTO_LAUNCH_COOLDOWN {
                        return Ok(false);
                    }
                }
            }
            if let Some(mut old) = st.child.take() {
                kill_child_tree(&mut old);
                st.stderr_tail = None;
            }
            st.last_attempt = Some(Instant::now());
            true
        }
    };

    if need_spawn {
        let uvx = match tokio::task::spawn_blocking(find_uvx_binary)
            .await
            .ok()
            .flatten()
        {
            Some(p) => p,
            None => {
                let msg = "未找到 uvx，请先安装 uv（https://docs.astral.sh/uv/）或在 Unity 中手动启动 MCP Server。".to_string();
                let mut st = MANAGED_STATE.lock().unwrap_or_else(|e| e.into_inner());
                st.last_error = Some(msg.clone());
                return Err(msg);
            }
        };
        let uvx_display = uvx.to_string_lossy().into_owned();
        let spawn_res = tokio::task::spawn_blocking({
            let uvx_clone = uvx.clone();
            let base_clone = base_url.clone();
            move || spawn_mcp_process(&uvx_clone, &base_clone)
        })
        .await
        .map_err(|e| format!("启动线程异常：{e}"))?;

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
                st.last_error = Some(err.clone());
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
                return Err(err);
            }
        }
        tokio::time::sleep(STARTUP_POLL_INTERVAL).await;
    }

    // Still starting up (e.g. first-time uvx package download); leave running in background.
    Ok(false)
}

pub fn stop_managed_server() -> bool {
    let mut st = MANAGED_STATE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(mut child) = st.child.take() {
        kill_child_tree(&mut child);
        st.started_at = None;
        st.stderr_tail = None;
        true
    } else {
        false
    }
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
            AppError::invalid("当前配置的 Unity MCP 为远程地址，仅支持自动拉起本机回环服务").into(),
        );
    }
    let ready = ensure_started(&primary, true)
        .await
        .map_err(|msg| AppError::new("MCP_LAUNCH_FAILED", msg, 500))?;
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
    let stopped = tokio::task::spawn_blocking(stop_managed_server)
        .await
        .unwrap_or(false);
    let mut snap = status_snapshot(&state).await;
    if let Some(obj) = snap.as_object_mut() {
        obj.insert("stopped".to_string(), json!(stopped));
    }
    Ok(Json(snap))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn derive_http_base_url_allows_loopback_and_rejects_remote() {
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
        assert_eq!(derive_http_base_url("http://192.168.1.50:8080/mcp"), None);
        assert_eq!(derive_http_base_url("http://user:pass@127.0.0.1:8080/mcp"), None);
        assert_eq!(derive_http_base_url("ftp://127.0.0.1:8080/mcp"), None);
    }

    #[test]
    fn auto_launch_flag_toggles_cleanly() {
        let prev = is_auto_launch_enabled();
        set_auto_launch_enabled(false);
        assert!(!is_auto_launch_enabled());
        set_auto_launch_enabled(true);
        assert!(is_auto_launch_enabled());
        set_auto_launch_enabled(prev);
    }
}
