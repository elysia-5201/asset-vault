use av_server::{start_server, StartOptions};
use std::path::PathBuf;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "av_server=info,av_db=info".into()),
        )
        .init();

    let data_dir = std::env::var("ASSETVAULT_DATA")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("data"));
    let logs_dir = std::env::var("ASSETVAULT_LOGS")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("logs"));
    let web_dist_dir = std::env::var("ASSETVAULT_WEB_DIST")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("apps/web/dist"));
    let ports = std::env::var("PORT")
        .ok()
        .and_then(|s| s.parse::<u16>().ok())
        .map(|p| vec![p])
        .unwrap_or_else(|| vec![7317, 7318, 7319, 7320, 7321]);

    let handle = start_server(StartOptions {
        data_dir,
        logs_dir,
        web_dist_dir,
        version: env!("CARGO_PKG_VERSION").to_string(),
        ports,
    })
    .await?;

    println!("AssetVault Rust backend up on {}", handle.url);
    tokio::signal::ctrl_c().await?;
    handle.shutdown().await;
    Ok(())
}
