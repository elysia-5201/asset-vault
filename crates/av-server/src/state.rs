use av_core::booth::BoothClient;
use av_core::error::{AppError, AppResult};
use av_db::pool::{DbConn, DbPool};
use serde_json::Value;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Instant;

#[derive(Debug, Clone)]
pub struct StagedToken {
    pub path: PathBuf,
    pub created_at: Instant,
}

#[derive(Debug, Clone)]
pub struct ConfirmationToken {
    pub payload: Value,
    pub expires_at: Instant,
}

#[derive(Clone)]
pub struct AppState {
    pub db: DbPool,
    pub data_dir: PathBuf,
    pub logs_dir: PathBuf,
    pub web_dist_dir: PathBuf,
    pub version: String,
    pub port: u16,
    pub url: String,
    pub booth: BoothClient,
    pub drag_tokens: Arc<Mutex<HashMap<String, StagedToken>>>,
    pub confirm_tokens: Arc<Mutex<HashMap<String, ConfirmationToken>>>,
    pub timeline_jobs: Arc<Mutex<HashMap<String, Value>>>,
    pub avatar_health_reports: Arc<Mutex<HashMap<String, Value>>>,
    pub avatar_health_build: Arc<Mutex<Option<Value>>>,
    pub avatar_health_diagnosing: Arc<std::sync::atomic::AtomicBool>,
    pub pipeline_paused: Arc<std::sync::atomic::AtomicBool>,
    pub search_paused: Arc<std::sync::atomic::AtomicBool>,
    pub watch_reload: Arc<tokio::sync::Notify>,
    pub active_watches: Arc<Mutex<Vec<String>>>,
    pub db_health: Arc<Mutex<Option<Value>>>,
    pub maintenance_wakeup: Arc<tokio::sync::Notify>,
    pub agent_runtime: Arc<crate::routes::domain_d::agent::runtime::AgentRuntimeHub>,
}

impl AppState {
    pub fn new(
        db: DbPool,
        data_dir: PathBuf,
        logs_dir: PathBuf,
        web_dist_dir: PathBuf,
        version: String,
        port: u16,
    ) -> Self {
        let booth = BoothClient::from_env();
        let proxy_mode = av_db::repo::get_setting(&db, "proxy_mode")
            .ok()
            .flatten()
            .unwrap_or_else(|| "system".to_string());
        let proxy_url = av_db::repo::get_setting(&db, "proxy_url")
            .ok()
            .flatten()
            .unwrap_or_default();
        if let Err(e) = booth.reload_proxy(&proxy_mode, Some(&proxy_url)) {
            tracing::warn!("Failed to apply saved proxy settings (mode={proxy_mode}): {e}");
            let _ = booth.reload_proxy("system", None);
        }
        Self {
            db,
            data_dir,
            logs_dir,
            web_dist_dir,
            version,
            port,
            url: format!("http://127.0.0.1:{port}"),
            booth,
            drag_tokens: Arc::new(Mutex::new(HashMap::new())),
            confirm_tokens: Arc::new(Mutex::new(HashMap::new())),
            timeline_jobs: Arc::new(Mutex::new(HashMap::new())),
            avatar_health_reports: Arc::new(Mutex::new(HashMap::new())),
            avatar_health_build: Arc::new(Mutex::new(None)),
            avatar_health_diagnosing: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            pipeline_paused: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            search_paused: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            watch_reload: Arc::new(tokio::sync::Notify::new()),
            active_watches: Arc::new(Mutex::new(Vec::new())),
            db_health: Arc::new(Mutex::new(None)),
            maintenance_wakeup: Arc::new(tokio::sync::Notify::new()),
            agent_runtime: Arc::new(
                crate::routes::domain_d::agent::runtime::AgentRuntimeHub::new(),
            ),
        }
    }

    pub fn media_dir(&self) -> PathBuf {
        self.data_dir.join("media")
    }

    pub fn snapshots_dir(&self) -> PathBuf {
        self.data_dir.join("project-snapshots")
    }

    pub fn backups_dir(&self) -> PathBuf {
        self.data_dir.join("backups")
    }

    pub fn staging_dir(&self) -> PathBuf {
        self.data_dir.join("unity-staging")
    }

    /// Execute a synchronous SQLite closure on Tokio's blocking thread pool so
    /// heavy queries never starve async HTTP/SSE/WebSocket worker threads.
    pub async fn db_blocking<F, T>(&self, f: F) -> AppResult<T>
    where
        F: FnOnce(&DbConn) -> AppResult<T> + Send + 'static,
        T: Send + 'static,
    {
        let db = self.db.clone();
        tokio::task::spawn_blocking(move || {
            let conn = db.conn()?;
            f(&conn)
        })
        .await
        .map_err(|e| AppError::internal(format!("db blocking task join failed: {e}")))?
    }
}
