use crate::error::ApiError;
use crate::state::AppState;
use av_core::error::AppError;
use axum::extract::{Request, State};
use axum::http::{header, HeaderMap, HeaderValue, Method};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use regex::Regex;
use std::sync::LazyLock;

static LOOPBACK_HOST_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^(?:127\.0\.0\.1|localhost|\[::1\])(?::[0-9]{1,5})?$").unwrap());
static LOOPBACK_ORIGIN_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^(?:https?://(?:127\.0\.0\.1|localhost|\[::1\]|tauri\.localhost)(?::[0-9]{1,5})?|tauri://localhost)$").unwrap());
static CHROME_EXT_ORIGIN_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^chrome-extension://([a-p]{32})$").unwrap());
static CHROME_EXT_ID_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[a-p]{32}$").unwrap());

const HTML_CSP: &str = "default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data: blob:; font-src 'self' data:; connect-src 'self'; object-src 'none'; base-uri 'self'; frame-ancestors 'none'";

pub fn is_loopback_host(host: &str) -> bool {
    LOOPBACK_HOST_RE.is_match(host)
}

pub fn is_bound_loopback_host(host: &str, expected_port: u16) -> bool {
    let trimmed = host.trim();
    if !LOOPBACK_HOST_RE.is_match(trimmed) {
        return false;
    }
    let Some((host_part, port_str)) = trimmed.rsplit_once(':') else {
        return false;
    };
    let Ok(port) = port_str.parse::<u16>() else {
        return false;
    };
    if port != expected_port {
        return false;
    }
    matches!(
        host_part.to_ascii_lowercase().as_str(),
        "127.0.0.1" | "localhost" | "[::1]"
    )
}

pub fn is_loopback_origin(origin: &str) -> bool {
    LOOPBACK_ORIGIN_RE.is_match(origin)
}

pub fn is_bound_loopback_origin(origin: &str, expected_port: u16) -> bool {
    let trimmed = origin.trim();
    let low = trimmed.to_ascii_lowercase();
    if matches!(
        low.as_str(),
        "tauri://localhost" | "https://tauri.localhost" | "http://tauri.localhost"
    ) {
        return true;
    }
    let Ok(parsed) = url::Url::parse(trimmed) else {
        return false;
    };
    if !matches!(parsed.scheme(), "http" | "https") {
        return false;
    }
    let host = parsed.host_str().unwrap_or("").to_ascii_lowercase();
    let host_ok = matches!(host.as_str(), "127.0.0.1" | "localhost" | "[::1]");
    host_ok && parsed.port_or_known_default() == Some(expected_port)
}

pub fn is_chrome_ext_origin(origin: &str) -> bool {
    CHROME_EXT_ORIGIN_RE.is_match(origin)
}

fn extract_chrome_ext_id(origin: &str) -> Option<&str> {
    CHROME_EXT_ORIGIN_RE
        .captures(origin)
        .and_then(|c| c.get(1))
        .map(|m| m.as_str())
}

/// Global fail-closed loopback guard for `/api/*` (exempting `/api/booth-extension/*`),
/// plus defense-in-depth security headers on HTML responses.
pub async fn loopback_api_guard(
    State(state): State<AppState>,
    req: Request,
    next: Next,
) -> Response {
    let path = req.uri().path();
    if path.starts_with("/api/") && !path.starts_with("/api/booth-extension/") {
        let host = match req.headers().get(header::HOST) {
            Some(hv) => match hv.to_str() {
                Ok(s) => s,
                Err(_) => {
                    return ApiError(AppError::forbidden("Host 请求头包含非法字符")).into_response();
                }
            },
            None => {
                return ApiError(AppError::forbidden("缺少本机 Host 请求头")).into_response();
            }
        };
        if !is_bound_loopback_host(host, state.port) {
            return ApiError(AppError::forbidden("仅允许当前本机端口 Host 访问")).into_response();
        }

        let m = req.method();
        if m != Method::GET && m != Method::HEAD && m != Method::OPTIONS {
            if let Some(origin_hv) = req.headers().get(header::ORIGIN) {
                let Ok(origin) = origin_hv.to_str() else {
                    return ApiError(AppError::forbidden("Origin 请求头包含非法字符")).into_response();
                };
                if !is_bound_loopback_origin(origin, state.port) {
                    return ApiError(AppError::forbidden("仅允许当前本机端口 Origin 发起写请求"))
                        .into_response();
                }
            } else if let Some(ref_hv) = req.headers().get(header::REFERER) {
                let Ok(referer) = ref_hv.to_str() else {
                    return ApiError(AppError::forbidden("Referer 请求头包含非法字符")).into_response();
                };
                if !is_bound_loopback_origin(referer, state.port) {
                    return ApiError(AppError::forbidden("仅允许当前本机端口 Referer 发起写请求"))
                        .into_response();
                }
            }
            if let Some(sfs_hv) = req.headers().get("sec-fetch-site") {
                let Ok(sfs) = sfs_hv.to_str() else {
                    return ApiError(AppError::forbidden("Sec-Fetch-Site 请求头非法")).into_response();
                };
                let sfs_low = sfs.trim().to_ascii_lowercase();
                if !matches!(sfs_low.as_str(), "same-origin" | "none") {
                    return ApiError(AppError::forbidden("已拦截跨站写请求（Sec-Fetch-Site）"))
                        .into_response();
                }
            }
        }
    }

    let mut resp = next.run(req).await;
    let is_html = resp
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|ct| ct.to_ascii_lowercase().starts_with("text/html"));
    if is_html {
        let headers = resp.headers_mut();
        headers
            .entry(header::CONTENT_SECURITY_POLICY)
            .or_insert_with(|| HeaderValue::from_static(HTML_CSP));
        headers
            .entry(header::X_FRAME_OPTIONS)
            .or_insert_with(|| HeaderValue::from_static("DENY"));
        headers
            .entry(header::X_CONTENT_TYPE_OPTIONS)
            .or_insert_with(|| HeaderValue::from_static("nosniff"));
        headers
            .entry(header::REFERRER_POLICY)
            .or_insert_with(|| HeaderValue::from_static("no-referrer"));
    }
    resp
}

/// Authorize BOOTH Chrome/Edge extension requests with port-bound Host, protocol header,
/// strict extension Origin verification, and optional pinned extension ID (`settings.booth_extension_id`).
pub fn authorize_booth_extension(
    state: &AppState,
    headers: &HeaderMap,
    require_ext_origin: bool,
) -> Result<(), ApiError> {
    let host = headers
        .get(header::HOST)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    if !is_bound_loopback_host(host, state.port) {
        return Err(ApiError(AppError::forbidden("仅允许当前本机端口 Host 访问")));
    }
    let proto = headers
        .get("x-assetvault-extension")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    if proto != "booth-status-v1" {
        return Err(ApiError(AppError::forbidden("缺少或无效的扩展协议头")));
    }
    let raw_pinned = av_db::repo::get_setting(&state.db, "booth_extension_id")
        .ok()
        .flatten()
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty());
    let pinned_id: Option<String> = match raw_pinned {
        Some(id) if CHROME_EXT_ID_RE.is_match(&id) => Some(id),
        Some(_) => {
            return Err(ApiError(AppError::forbidden(
                "已配置的 booth_extension_id 格式无效，已拒绝访问",
            )));
        }
        None => None,
    };

    match headers.get(header::ORIGIN) {
        Some(origin_hv) => {
            let Ok(origin) = origin_hv.to_str() else {
                return Err(ApiError(AppError::forbidden("扩展 Origin 请求头非法")));
            };
            let Some(ext_id) = extract_chrome_ext_id(origin) else {
                return Err(ApiError(AppError::forbidden("不允许的扩展 Origin")));
            };
            if let Some(ref pinned) = pinned_id {
                if ext_id != pinned {
                    return Err(ApiError(AppError::forbidden(
                        "该扩展 ID 未在 AssetVault 授权白名单中",
                    )));
                }
            }
        }
        None if require_ext_origin || pinned_id.is_some() => {
            return Err(ApiError(AppError::forbidden("缺少扩展 Origin 头")));
        }
        None => {
            if let Some(sfs) = headers.get("sec-fetch-site").and_then(|v| v.to_str().ok()) {
                if !matches!(sfs.trim().to_ascii_lowercase().as_str(), "none" | "same-origin") {
                    return Err(ApiError(AppError::forbidden("已拦截非扩展跨站探测请求")));
                }
            }
        }
    }
    Ok(())
}
