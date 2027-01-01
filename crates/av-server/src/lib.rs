#![allow(clippy::type_complexity, clippy::too_many_arguments)]

pub mod error;
pub mod maintenance_daemon;
pub mod middleware;
pub mod routes;
pub mod state;
pub mod watch_daemon;
pub mod worker;

use av_core::error::{AppError, AppResult};
use av_db::pool::DbPool;
use axum::extract::DefaultBodyLimit;
use axum::middleware as axum_mw;
use state::AppState;
use std::net::SocketAddr;
use std::path::PathBuf;
use tokio::net::TcpListener;
use tokio::sync::watch;

pub struct StartOptions {
    pub data_dir: PathBuf,
    pub logs_dir: PathBuf,
    pub web_dist_dir: PathBuf,
    pub version: String,
    pub ports: Vec<u16>,
}

impl Default for StartOptions {
    fn default() -> Self {
        Self {
            data_dir: PathBuf::from("data"),
            logs_dir: PathBuf::from("logs"),
            web_dist_dir: PathBuf::from("apps/web/dist"),
            version: env!("CARGO_PKG_VERSION").to_string(),
            ports: vec![7317, 7318, 7319, 7320, 7321],
        }
    }
}

pub struct ServerHandle {
    pub state: AppState,
    pub port: u16,
    pub url: String,
    shutdown_tx: Option<watch::Sender<bool>>,
    join_handle: Option<tokio::task::JoinHandle<()>>,
    worker_handle: Option<tokio::task::JoinHandle<()>>,
    watch_handle: Option<tokio::task::JoinHandle<()>>,
    maintenance_handle: Option<tokio::task::JoinHandle<()>>,
}

impl ServerHandle {
    pub async fn shutdown(mut self) {
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(true);
        }
        if let Some(mh) = self.maintenance_handle.take() {
            let _ = mh.await;
        }
        if let Some(wch) = self.watch_handle.take() {
            let _ = wch.await;
        }
        if let Some(wh) = self.worker_handle.take() {
            let _ = wh.await;
        }
        if let Some(jh) = self.join_handle.take() {
            let _ = jh.await;
        }
        routes::domain_d::unity_mcp_launcher::stop_managed_server();
        self.state.db.checkpoint_truncate();
    }
}

pub async fn start_server(opts: StartOptions) -> AppResult<ServerHandle> {
    std::fs::create_dir_all(&opts.data_dir)?;
    std::fs::create_dir_all(&opts.logs_dir)?;

    match routes::domain_b::backups::apply_pending_restore(&opts.data_dir) {
        Ok(true) => tracing::info!("Applied queued backup restore before opening vault.db"),
        Ok(false) => {}
        Err(e) => {
            tracing::error!("Failed to apply queued backup restore: {}", e.message);
            return Err(e);
        }
    }

    let db_path = opts.data_dir.join("vault.db");
    let db = DbPool::open(&db_path)?;

    if let Ok(conn) = db.conn() {
        let promoted = routes::domain_a::common::auto_promote_ready_inbox_items(&conn, None);
        if promoted > 0 {
            tracing::info!("Auto-promoted {promoted} ready inbox item(s) to active on startup");
        }
    }

    let mut bound: Option<(TcpListener, u16)> = None;
    let mut last_err = String::new();
    for port in &opts.ports {
        let addr: SocketAddr = ([127, 0, 0, 1], *port).into();
        match TcpListener::bind(addr).await {
            Ok(listener) => {
                bound = Some((listener, *port));
                break;
            }
            Err(e) => {
                last_err = e.to_string();
            }
        }
    }
    let (listener, port) = bound
        .ok_or_else(|| AppError::internal(format!("no free port in {:?}: {last_err}", opts.ports)))?;

    let state = AppState::new(
        db,
        opts.data_dir,
        opts.logs_dir,
        opts.web_dist_dir,
        opts.version,
        port,
    );

    let router = routes::build_router(state.clone())
        .layer(DefaultBodyLimit::max(64 * 1024 * 1024))
        .layer(axum_mw::from_fn_with_state(
            state.clone(),
            middleware::loopback_api_guard,
        ));

    let (shutdown_tx, mut shutdown_rx) = watch::channel(false);
    let worker_handle = worker::spawn_worker(state.clone(), shutdown_rx.clone());
    let watch_handle = watch_daemon::spawn_watch_daemon(state.clone(), shutdown_rx.clone());
    let maintenance_handle =
        maintenance_daemon::spawn_maintenance_daemon(state.clone(), shutdown_rx.clone());
    let url = format!("http://127.0.0.1:{port}");
    tracing::info!("AssetVault Rust server listening on {url}");

    let join_handle = tokio::spawn(async move {
        let server = axum::serve(listener, router).with_graceful_shutdown(async move {
            while !*shutdown_rx.borrow() {
                if shutdown_rx.changed().await.is_err() {
                    break;
                }
            }
        });
        if let Err(e) = server.await {
            tracing::error!("HTTP server error: {e}");
        }
    });

    Ok(ServerHandle {
        state,
        port,
        url,
        shutdown_tx: Some(shutdown_tx),
        join_handle: Some(join_handle),
        worker_handle: Some(worker_handle),
        watch_handle: Some(watch_handle),
        maintenance_handle: Some(maintenance_handle),
    })
}
