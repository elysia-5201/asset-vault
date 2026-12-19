use crate::error::ApiError;
use av_core::error::AppError;
use axum::extract::Request;
use axum::http::{HeaderMap, Method};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use std::sync::LazyLock;
use regex::Regex;

static LOOPBACK_HOST_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^(?:127\.0\.0\.1|localhost|\[::1\])(?::[0-9]{1,5})?$").unwrap());
static LOOPBACK_ORIGIN_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^https?://(?:127\.0\.0\.1|localhost|\[::1\]|tauri\.localhost)(?::[0-9]{1,5})?$").unwrap());
static CHROME_EXT_ORIGIN_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^chrome-extension://[a-p]{32}$").unwrap());

pub fn is_loopback_host(host: &str) -> bool {
    LOOPBACK_HOST_RE.is_match(host)
}

pub fn is_loopback_origin(origin: &str) -> bool {
    LOOPBACK_ORIGIN_RE.is_match(origin)
}

pub fn is_chrome_ext_origin(origin: &str) -> bool {
    CHROME_EXT_ORIGIN_RE.is_match(origin)
}

/// Global loopback guard for `/api/*` (exempting `/api/booth-extension/*`).
pub async fn loopback_api_guard(req: Request, next: Next) -> Response {
    let path = req.uri().path();
    if path.starts_with("/api/") && !path.starts_with("/api/booth-extension/") {
        if let Some(host) = req.headers().get("host").and_then(|v| v.to_str().ok()) {
            if !is_loopback_host(host) {
                return ApiError(AppError::forbidden("仅允许本机回环 Host 访问")).into_response();
            }
        }
        let m = req.method();
        if m != Method::GET && m != Method::HEAD && m != Method::OPTIONS {
            if let Some(origin) = req.headers().get("origin").and_then(|v| v.to_str().ok()) {
                if !is_loopback_origin(origin) {
                    return ApiError(AppError::forbidden("仅允许本机回环 Origin 发起写请求")).into_response();
                }
            }
        }
    }
    next.run(req).await
}

/// Authorize BOOTH Chrome/Edge extension requests.
pub fn authorize_booth_extension(headers: &HeaderMap, require_ext_origin: bool) -> Result<(), ApiError> {
    let host = headers.get("host").and_then(|v| v.to_str().ok()).unwrap_or("");
    if !is_loopback_host(host) {
        return Err(ApiError(AppError::forbidden("仅允许本机回环 Host 访问")));
    }
    let proto = headers
        .get("x-assetvault-extension")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    if proto != "booth-status-v1" {
        return Err(ApiError(AppError::forbidden("缺少或无效的扩展协议头")));
    }
    match headers.get("origin").and_then(|v| v.to_str().ok()) {
        Some(origin) => {
            if !is_chrome_ext_origin(origin) {
                return Err(ApiError(AppError::forbidden("不允许的扩展 Origin")));
            }
        }
        None if require_ext_origin => {
            return Err(ApiError(AppError::forbidden("缺少扩展 Origin 头")));
        }
        None => {}
    }
    Ok(())
}
