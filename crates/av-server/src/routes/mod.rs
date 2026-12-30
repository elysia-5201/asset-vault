pub mod domain_a;
pub mod domain_b;
pub mod domain_c;
pub mod domain_d;

use crate::error::ApiError;
use crate::state::AppState;
use av_core::error::AppError;
use axum::extract::State;
use axum::http::{header, StatusCode, Uri};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use serde_json::json;
use tower_http::services::ServeDir;

async fn api_health(State(state): State<AppState>) -> Result<Json<serde_json::Value>, ApiError> {
    let db_for_stats = state.db.clone();
    let (counts, roots, allow_remote, configured_url) = state
        .db_blocking(move |conn| {
            let counts = av_db::repo::stats(&db_for_stats)?;
            let mut stmt = conn
                .prepare("SELECT id, path, mode, enabled FROM library_roots ORDER BY id")
                .map_err(|e| AppError::internal(e.to_string()))?;
            let roots: Vec<serde_json::Value> = stmt
                .query_map([], |r| {
                    Ok(json!({
                        "id": r.get::<_, i64>(0)?,
                        "path": r.get::<_, String>(1)?,
                        "mode": r.get::<_, String>(2)?,
                        "enabled": r.get::<_, i64>(3)? != 0
                    }))
                })
                .map_err(|e| AppError::internal(e.to_string()))?
                .filter_map(|r| r.ok())
                .collect();
            let allow_remote = av_db::repo::get_setting(&db_for_stats, "unity_mcp_allow_remote")?
                .map(|v| v == "1" || v == "true")
                .unwrap_or(false);
            let configured_url = av_db::repo::get_setting(&db_for_stats, "unity_mcp_url")?;
            Ok((counts, roots, allow_remote, configured_url))
        })
        .await?;
    let candidates: Vec<String> = match configured_url {
        Some(u) if !u.trim().is_empty() => vec![u],
        _ => vec!["http://127.0.0.1:8080/mcp".to_string()],
    };
    let db_health = state
        .db_health
        .lock()
        .ok()
        .and_then(|g| g.clone());
    Ok(Json(json!({
        "ok": true,
        "engine": "rust",
        "version": state.version,
        "dbPath": state.db.path().to_string_lossy(),
        "dbHealth": db_health,
        "secretsEncrypted": av_core::secret::dpapi_supported(),
        "roots": roots,
        "counts": counts,
        "unity_mcp": {
            "allowRemote": allow_remote,
            "candidates": candidates,
            "dropped": []
        },
        "build": {
            "engine": "tauri2-rust",
            "version": state.version
        }
    })))
}

async fn serve_index_html(state: &AppState) -> Response {
    let index = state.web_dist_dir.join("index.html");
    if let Ok(bytes) = tokio::fs::read(&index).await {
        return (
            StatusCode::OK,
            [
                (header::CONTENT_TYPE, "text/html; charset=utf-8"),
                (header::CACHE_CONTROL, "no-store, no-cache, must-revalidate"),
                (header::PRAGMA, "no-cache"),
            ],
            bytes,
        )
            .into_response();
    }
    Html(
        "<!doctype html><meta charset=\"utf-8\"><title>AssetVault</title>\
         <body style=\"font:14px/1.6 system-ui;padding:2rem\">\
         <h1>AssetVault Rust API Ready</h1>\
         <p>Web bundle missing: run npm run build:web</p></body>",
    )
    .into_response()
}

async fn index_handler(State(state): State<AppState>) -> Response {
    serve_index_html(&state).await
}

async fn fallback_handler(State(state): State<AppState>, uri: Uri) -> Response {
    let path = uri.path();
    if path.starts_with("/api/") {
        return ApiError(AppError::not_found(format!("no route {path}"))).into_response();
    }
    serve_index_html(&state).await
}

pub fn build_router(state: AppState) -> Router {
    let api_router = Router::new()
        .route("/", get(index_handler))
        .route("/index.html", get(index_handler))
        .route("/api/health", get(api_health))
        .merge(domain_a::router())
        .merge(domain_b::router())
        .merge(domain_c::router())
        .merge(domain_d::router());

    let serve_dir = ServeDir::new(&state.web_dist_dir).append_index_html_on_directories(false);

    api_router
        .fallback_service(serve_dir.fallback(get(fallback_handler).with_state(state.clone())))
        .with_state(state)
}
