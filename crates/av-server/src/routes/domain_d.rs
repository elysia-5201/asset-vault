pub mod agent;
mod agent_modding_tools;
mod agent_skills;
pub mod avatar_health;
mod avatar_health_code;
mod cleanup;
pub mod common;
mod full_migration;
mod library_health;
mod loadouts;
mod unity;
pub mod unity_editor_prefs;
mod unity_install;
pub mod unity_mcp_launcher;

use crate::state::AppState;
use axum::Router;

/// Domain D: Unity Workbench, Loadouts, Unity Install/MCP, Avatar Health/Registration,
/// Cleanup, Safe-Cleanup, Library Health/Migration, Missing Assets, Modding AI Agent.
pub fn router() -> Router<AppState> {
    Router::new()
        .merge(agent::router())
        .merge(unity::router())
        .merge(loadouts::router())
        .merge(unity_install::router())
        .merge(unity_mcp_launcher::router())
        .merge(avatar_health::router())
        .merge(cleanup::router())
        .merge(full_migration::router())
        .merge(library_health::router())
}
