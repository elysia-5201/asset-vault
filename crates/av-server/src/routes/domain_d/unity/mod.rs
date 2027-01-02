use crate::state::AppState;
use axum::routing::{get, post};
use axum::Router;
use std::collections::HashMap;

mod dependencies;
mod install;
mod inventory;
mod loadout_extract;

pub fn router() -> Router<AppState> {
    Router::new()
        // Projects & usage
        .route("/api/projects", get(inventory::list_projects).post(inventory::create_project))
        .route("/api/projects/{id}/imports", post(inventory::add_project_import))
        .route("/api/projects/{id}/scan-usage", post(inventory::scan_project_usage))
        .route("/api/projects/{id}/usage", get(inventory::get_project_usage))
        .route("/api/items/{id}/usage", get(inventory::get_item_usage))
        // Project inventory (static subpaths alongside root)
        .route(
            "/api/project-inventory/sync/locate",
            post(inventory::post_inventory_sync_locate),
        )
        .route(
            "/api/project-inventory/sync",
            get(inventory::get_inventory_sync).post(inventory::post_inventory_sync),
        )
        .route(
            "/api/project-inventory/projects",
            get(inventory::get_inventory_projects),
        )
        .route("/api/project-inventory/files", get(inventory::get_inventory_files))
        .route("/api/project-inventory/locate", post(inventory::post_inventory_locate))
        .route(
            "/api/project-inventory/reproduction",
            post(inventory::post_inventory_reproduction),
        )
        .route("/api/project-inventory/export", get(inventory::get_inventory_export))
        .route("/api/project-inventory/recheck", post(inventory::post_inventory_recheck))
        .route("/api/project-inventory", get(inventory::get_inventory))
        .route(
            "/api/items/{id}/locate-in-unity",
            post(inventory::post_locate_item_in_unity),
        )
        // Unity status, selection, packages, deprecated direct import, dependencies
        .route("/api/unity/status", get(inventory::get_unity_status))
        .route(
            "/api/unity/selection-sources",
            post(inventory::post_unity_selection_sources),
        )
        .route("/api/unity/selected-folder", get(install::get_unity_selected_folder))
        .route("/api/unity/send-files", post(install::post_unity_send_files))
        .route("/api/unity/ping", post(install::post_unity_ping))
        .route(
            "/api/unity/scene-backups",
            get(install::get_unity_scene_backups),
        )
        .route(
            "/api/unity/restore-scene-backup",
            post(install::post_unity_restore_scene_backup),
        )
        .route(
            "/api/unity/undo-group",
            post(install::post_unity_undo_group),
        )
        .route(
            "/api/unity/delete-scene-backups",
            post(install::post_unity_delete_scene_backups),
        )
        .route(
            "/api/unity/avatar-loadout-extract",
            post(loadout_extract::post_unity_avatar_loadout_extract),
        )
        .route(
            "/api/unity/instantiate-prefab",
            post(loadout_extract::post_unity_instantiate_prefab),
        )
        .route("/api/unity/packages", get(install::get_unity_packages))
        .route("/api/unity/import", post(install::post_unity_import_deprecated))
        .route("/api/items/{id}/dependencies", get(dependencies::get_item_dependencies))
        .route("/api/unity/dependencies", get(dependencies::get_unity_dependencies))
        .route("/api/unity/dependents", get(dependencies::get_unity_dependents))
        // Workbench
        .route("/api/workbench/scan", post(install::post_workbench_scan))
        .route("/api/workbench/scan-all", post(install::post_workbench_scan_all))
        .route("/api/workbench/avatars", get(install::get_workbench_avatars))
        .route("/api/workbench/units", get(install::get_workbench_units))
        // Import plans
        .route(
            "/api/import-plans",
            get(install::list_import_plans).post(install::create_import_plans),
        )
        .route("/api/import-plans/{id}", get(install::get_import_plan))
        .route(
            "/api/import-plans/{id}/confirm",
            post(install::confirm_import_plan),
        )
        .route(
            "/api/import-plans/{id}/execute",
            post(install::execute_import_plan),
        )
        // Import runs
        .route("/api/import-runs", get(install::list_import_runs))
        .route("/api/import-runs/{id}", get(install::get_import_run))
        .route(
            "/api/import-runs/{id}/retry-folder-rename",
            post(install::post_retry_folder_rename),
        )
        .route("/api/import-runs/{id}/locate", post(install::post_import_run_locate))
        .route(
            "/api/import-runs/{id}/location-status",
            post(install::post_import_run_location_status),
        )
        .route("/api/import-runs/{id}/cancel", post(install::post_import_run_cancel))
        // Staging
        .route("/api/staging", get(install::get_staging))
        .route("/api/staging/cleanup", post(install::post_staging_cleanup))
}

pub(super) trait MapLen {
    fn size_or_len(&self) -> usize;
}
impl<K, V> MapLen for HashMap<K, V> {
    fn size_or_len(&self) -> usize {
        self.len()
    }
}

pub(super) fn base64_decode_utf8(input: &str) -> Option<String> {
    let clean: Vec<u8> = input.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    if !clean.len().is_multiple_of(4) || clean.len() > 22_000 {
        return None;
    }
    let val = |b: u8| -> Option<u8> {
        match b {
            b'A'..=b'Z' => Some(b - b'A'),
            b'a'..=b'z' => Some(b - b'a' + 26),
            b'0'..=b'9' => Some(b - b'0' + 52),
            b'+' => Some(62),
            b'/' => Some(63),
            _ => None,
        }
    };
    let mut out = Vec::with_capacity(clean.len() * 3 / 4);
    for chunk in clean.chunks(4) {
        let a = val(chunk[0])?;
        let b = val(chunk[1])?;
        out.push((a << 2) | (b >> 4));
        if chunk[2] != b'=' {
            let c = val(chunk[2])?;
            out.push((b << 4) | (c >> 2));
            if chunk[3] != b'=' {
                let d = val(chunk[3])?;
                out.push((c << 6) | d);
            }
        }
    }
    let s = String::from_utf8(out).ok()?;
    if s.is_empty() || s.len() > 4096 || s.chars().any(|c| (c as u32) < 0x20) {
        return None;
    }
    Some(s)
}

pub(super) fn booth_canonical_url(source_site: &str, source_url: Option<&str>, source_item_id: Option<&str>) -> Option<String> {
    if source_site != "booth" {
        return None;
    }
    source_url
        .and_then(av_core::booth::extract_booth_id)
        .or_else(|| source_item_id.and_then(av_core::booth::extract_booth_id))
        .map(|id| format!("https://booth.pm/ja/items/{id}"))
}

pub(super) fn escape_like(s: &str) -> String {
    s.replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_")
}
