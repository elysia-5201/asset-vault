mod avatar_health;
mod cleanup;
pub mod common;
mod library_health;
mod loadouts;
mod unity;
mod unity_install;

use crate::state::AppState;
use axum::Router;

/// Domain D: Unity Workbench, Loadouts, Unity Install/MCP, Avatar Health/Registration,
/// Cleanup, Safe-Cleanup, Library Health/Migration, Missing Assets.
pub fn router() -> Router<AppState> {
    Router::new()
        .merge(unity::router())
        .merge(loadouts::router())
        .merge(unity_install::router())
        .merge(avatar_health::router())
        .merge(cleanup::router())
        .merge(library_health::router())
}
