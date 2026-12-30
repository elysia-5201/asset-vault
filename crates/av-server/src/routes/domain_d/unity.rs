use crate::error::{ApiError, ApiResult};
use crate::state::AppState;
use av_core::error::AppError;
use av_core::pathnorm;
use av_db::repo::now_iso;
use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use regex::Regex;
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path as FsPath;
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

use super::common::{
    as_object, base64_encode, base_name, is_dependency_path, is_guid32,
    is_valid_project_asset_path, list_inventory_project_entries, match_avatar_by_text,
    parse_i64_loose, parse_pos_i64_str, parse_pos_i64_val, require_loopback_origin, safe_json,
    safe_json_opt, sanitize_mcp_url, unity_endpoint_plan, unity_project_guard, UnityMcpClient,
};

const ACTIVE_JOB_STATES_SQL: &str =
    "'queued','resolving','fetching','materializing','indexing','matching','releasing','releasing_done','paused'";
const INVENTORY_PAGE_SIZE: usize = 40;
const MAX_UNITY_DEPENDENCIES: usize = 300;
const MAX_UNITY_REVERSE_CANDIDATES: usize = 5000;

pub fn router() -> Router<AppState> {
    Router::new()
        // Projects & usage
        .route("/api/projects", get(list_projects).post(create_project))
        .route("/api/projects/{id}/imports", post(add_project_import))
        .route("/api/projects/{id}/scan-usage", post(scan_project_usage))
        .route("/api/projects/{id}/usage", get(get_project_usage))
        .route("/api/items/{id}/usage", get(get_item_usage))
        // Project inventory (static subpaths alongside root)
        .route(
            "/api/project-inventory/sync/locate",
            post(post_inventory_sync_locate),
        )
        .route(
            "/api/project-inventory/sync",
            get(get_inventory_sync).post(post_inventory_sync),
        )
        .route(
            "/api/project-inventory/projects",
            get(get_inventory_projects),
        )
        .route("/api/project-inventory/files", get(get_inventory_files))
        .route("/api/project-inventory/locate", post(post_inventory_locate))
        .route(
            "/api/project-inventory/reproduction",
            post(post_inventory_reproduction),
        )
        .route("/api/project-inventory/export", get(get_inventory_export))
        .route("/api/project-inventory/recheck", post(post_inventory_recheck))
        .route("/api/project-inventory", get(get_inventory))
        .route(
            "/api/items/{id}/locate-in-unity",
            post(post_locate_item_in_unity),
        )
        // Unity status, selection, packages, deprecated direct import, dependencies
        .route("/api/unity/status", get(get_unity_status))
        .route(
            "/api/unity/selection-sources",
            post(post_unity_selection_sources),
        )
        .route("/api/unity/selected-folder", get(get_unity_selected_folder))
        .route("/api/unity/send-files", post(post_unity_send_files))
        .route("/api/unity/ping", post(post_unity_ping))
        .route(
            "/api/unity/avatar-loadout-extract",
            post(post_unity_avatar_loadout_extract),
        )
        .route(
            "/api/unity/instantiate-prefab",
            post(post_unity_instantiate_prefab),
        )
        .route("/api/unity/packages", get(get_unity_packages))
        .route("/api/unity/import", post(post_unity_import_deprecated))
        .route("/api/items/{id}/dependencies", get(get_item_dependencies))
        .route("/api/unity/dependencies", get(get_unity_dependencies))
        .route("/api/unity/dependents", get(get_unity_dependents))
        // Workbench
        .route("/api/workbench/scan", post(post_workbench_scan))
        .route("/api/workbench/scan-all", post(post_workbench_scan_all))
        .route("/api/workbench/avatars", get(get_workbench_avatars))
        .route("/api/workbench/units", get(get_workbench_units))
        // Import plans
        .route(
            "/api/import-plans",
            get(list_import_plans).post(create_import_plans),
        )
        .route("/api/import-plans/{id}", get(get_import_plan))
        .route(
            "/api/import-plans/{id}/confirm",
            post(confirm_import_plan),
        )
        .route(
            "/api/import-plans/{id}/execute",
            post(execute_import_plan),
        )
        // Import runs
        .route("/api/import-runs", get(list_import_runs))
        .route("/api/import-runs/{id}", get(get_import_run))
        .route(
            "/api/import-runs/{id}/retry-folder-rename",
            post(post_retry_folder_rename),
        )
        .route("/api/import-runs/{id}/locate", post(post_import_run_locate))
        .route(
            "/api/import-runs/{id}/location-status",
            post(post_import_run_location_status),
        )
        .route("/api/import-runs/{id}/cancel", post(post_import_run_cancel))
        // Staging
        .route("/api/staging", get(get_staging))
        .route("/api/staging/cleanup", post(post_staging_cleanup))
}

// ---------- projects & usage ----------

async fn list_projects(State(state): State<AppState>) -> ApiResult<Json<Value>> {
    let conn = state.db.conn()?;
    let mut stmt = conn.prepare(
        "SELECT id, name, path, path_norm, unity_version, last_scan_at, created_at \
         FROM projects ORDER BY id",
    )?;
    let projects: Vec<Value> = stmt
        .query_map([], |r| {
            Ok(json!({
                "id": r.get::<_, i64>(0)?,
                "name": r.get::<_, String>(1)?,
                "path": r.get::<_, String>(2)?,
                "path_norm": r.get::<_, String>(3)?,
                "unity_version": r.get::<_, Option<String>>(4)?,
                "last_scan_at": r.get::<_, Option<String>>(5)?,
                "created_at": r.get::<_, String>(6)?,
            }))
        })?
        .filter_map(|x| x.ok())
        .collect();
    Ok(Json(json!({ "projects": projects })))
}

async fn create_project(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    let path_str = body
        .get("path")
        .and_then(|v| v.as_str())
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| AppError::invalid("path 必填"))?;
    let name = body
        .get("name")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| base_name(path_str));
    let p_norm = pathnorm::path_key(path_str);
    let conn = state.db.conn()?;
    if let Some(id) = conn
        .query_row(
            "SELECT id FROM projects WHERE path_norm = ?1",
            [&p_norm],
            |r| r.get::<_, i64>(0),
        )
        .optional()?
    {
        return Ok(Json(json!({ "id": id })));
    }
    conn.execute(
        "INSERT INTO projects(name, path, path_norm, created_at) VALUES (?1, ?2, ?3, ?4)",
        params![name, path_str, p_norm, now_iso()],
    )?;
    Ok(Json(json!({ "id": conn.last_insert_rowid() })))
}

async fn add_project_import(
    State(state): State<AppState>,
    Path(id_str): Path<String>,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    let project_id = parse_pos_i64_str(&id_str, "id")?;
    let item_id = parse_pos_i64_val(body.get("itemId"), "itemId")?;
    let asset_id: Option<i64> = body
        .get("assetId")
        .and_then(|v| v.as_i64())
        .filter(|&n| n > 0);
    let note = body.get("note").and_then(|v| v.as_str());
    let conn = state.db.conn()?;
    conn.execute(
        "INSERT INTO project_imports(project_id, item_id, asset_id, imported_at, note) \
         VALUES (?1, ?2, ?3, ?4, ?5) \
         ON CONFLICT(project_id, item_id, IFNULL(asset_id, 0)) DO UPDATE SET imported_at = excluded.imported_at, note = COALESCE(excluded.note, project_imports.note)",
        params![project_id, item_id, asset_id, now_iso(), note],
    )?;
    Ok(Json(json!({ "ok": true })))
}

fn meta_guid_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?m)^guid:\s*([0-9a-fA-F]{32})\s*$").unwrap())
}

async fn scan_project_usage(
    State(state): State<AppState>,
    Path(id_str): Path<String>,
    body: Option<Json<Value>>,
) -> ApiResult<Json<Value>> {
    let t0 = Instant::now();
    let project_id = parse_pos_i64_str(&id_str, "id")?;
    let budget_ms = body
        .as_ref()
        .and_then(|b| b.get("budgetMs"))
        .and_then(|v| v.as_i64())
        .filter(|&n| n > 0)
        .unwrap_or(45_000)
        .max(1000) as u64;
    let deadline = t0 + std::time::Duration::from_millis(budget_ms);

    let mut conn = state.db.conn()?;
    let project_path: Option<String> = conn
        .query_row(
            "SELECT path FROM projects WHERE id = ?1",
            [project_id],
            |r| r.get(0),
        )
        .optional()?;
    let Some(project_path) = project_path else {
        return Err(ApiError(AppError::not_found(format!(
            "工程不存在：#{project_id}"
        ))));
    };

    let assets_dir = FsPath::new(&project_path).join("Assets");
    let mut guid_map: HashMap<String, String> = HashMap::new();
    let mut scanned_files = 0usize;
    let mut truncated = false;
    if !assets_dir.is_dir() {
        truncated = true;
    } else {
        let re = meta_guid_re();
        for entry in walkdir::WalkDir::new(&assets_dir)
            .max_depth(12)
            .follow_links(false)
            .into_iter()
            .filter_entry(|e| {
                if e.file_type().is_dir() {
                    let name = e.file_name().to_string_lossy().to_ascii_lowercase();
                    return !matches!(
                        name.as_str(),
                        "library" | "temp" | "obj" | "logs" | ".git" | ".svn" | "node_modules"
                    );
                }
                true
            })
        {
            if scanned_files >= 200_000 || Instant::now() > deadline {
                truncated = true;
                break;
            }
            let Ok(e) = entry else {
                truncated = true;
                continue;
            };
            if !e.file_type().is_file() {
                continue;
            }
            scanned_files += 1;
            let name = e.file_name().to_string_lossy();
            if !name.to_ascii_lowercase().ends_with(".meta") {
                continue;
            }
            if let Ok(meta) = e.metadata() {
                if meta.len() > 1024 * 1024 {
                    truncated = true;
                    continue;
                }
            }
            let Ok(rel) = e.path().strip_prefix(&project_path) else {
                continue;
            };
            let rel_str = rel.to_string_lossy().replace('\\', "/");
            let asset_rel = &rel_str[..rel_str.len().saturating_sub(5)];
            if !is_valid_project_asset_path(asset_rel) {
                continue;
            }
            if let Ok(text) = std::fs::read_to_string(e.path()) {
                if let Some(cap) = re.captures(&text) {
                    guid_map.insert(cap[1].to_ascii_lowercase(), asset_rel.to_string());
                }
            }
        }
    }

    let mut hits: Vec<(i64, i64, String, String)> = Vec::new();
    let mut matched_guids: HashSet<String> = HashSet::new();
    let mut matched_items: HashSet<i64> = HashSet::new();
    let mut matched_assets: HashSet<i64> = HashSet::new();
    let mut remaining = false;

    if !guid_map.is_empty() {
        let mut stmt = conn.prepare(
            "SELECT ua.asset_id, a.item_id, LOWER(ua.guid) \
             FROM unitypackage_assets ua JOIN assets a ON a.id = ua.asset_id \
             WHERE a.status <> 'trashed'",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, String>(2)?,
            ))
        })?;
        for r in rows.flatten() {
            if Instant::now() > deadline {
                remaining = true;
                break;
            }
            if let Some(file_path) = guid_map.get(&r.2) {
                matched_guids.insert(r.2.clone());
                matched_items.insert(r.1);
                matched_assets.insert(r.0);
                hits.push((r.1, r.0, r.2, file_path.clone()));
            }
        }
    }

    let scanned_at = now_iso();
    let tx = conn.transaction()?;
    if !truncated && !remaining {
        tx.execute("DELETE FROM project_refs WHERE project_id = ?1", [project_id])?;
    }
    for (item_id, asset_id, guid, file_path) in &hits {
        tx.execute(
            "INSERT INTO project_refs(project_id, item_id, asset_id, guid, file_path, scanned_at) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6) \
             ON CONFLICT(project_id, item_id, guid) DO UPDATE SET file_path = excluded.file_path, scanned_at = excluded.scanned_at",
            params![project_id, item_id, asset_id, guid, file_path, scanned_at],
        )?;
    }
    let ver = std::fs::read_to_string(
        FsPath::new(&project_path)
            .join("ProjectSettings")
            .join("ProjectVersion.txt"),
    )
    .ok()
    .and_then(|t| {
        t.lines()
            .find_map(|l| l.strip_prefix("m_EditorVersion:").map(|v| v.trim().to_string()))
    });
    if let Some(v) = ver {
        tx.execute(
            "UPDATE projects SET unity_version = ?1, last_scan_at = ?2 WHERE id = ?3",
            params![v, scanned_at, project_id],
        )?;
    } else {
        tx.execute(
            "UPDATE projects SET last_scan_at = ?1 WHERE id = ?2",
            params![scanned_at, project_id],
        )?;
    }
    tx.commit()?;

    Ok(Json(json!({
        "projectId": project_id,
        "scannedFiles": scanned_files,
        "guidCount": guid_map.size_or_len(),
        "matchedGuids": matched_guids.len(),
        "matchedItems": matched_items.len(),
        "matchedAssets": matched_assets.len(),
        "truncated": truncated,
        "remaining": remaining,
        "ms": t0.elapsed().as_millis() as i64,
    })))
}

trait MapLen {
    fn size_or_len(&self) -> usize;
}
impl<K, V> MapLen for HashMap<K, V> {
    fn size_or_len(&self) -> usize {
        self.len()
    }
}

async fn get_item_usage(
    State(state): State<AppState>,
    Path(id_str): Path<String>,
) -> ApiResult<Json<Value>> {
    let item_id = parse_pos_i64_str(&id_str, "id")?;
    let conn = state.db.conn()?;
    let mut stmt = conn.prepare(
        "SELECT r.project_id, p.name, p.path, r.file_path \
         FROM project_refs r JOIN projects p ON p.id = r.project_id \
         WHERE r.item_id = ?1 AND r.file_path IS NOT NULL \
         ORDER BY r.project_id, r.file_path",
    )?;
    let mut by_proj: BTreeMap<i64, (String, String, usize, Vec<String>)> = BTreeMap::new();
    for r in stmt
        .query_map([item_id], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
            ))
        })?
        .flatten()
    {
        let e = by_proj
            .entry(r.0)
            .or_insert_with(|| (r.1, r.2, 0, Vec::new()));
        e.2 += 1;
        if e.3.len() < 20 {
            e.3.push(r.3);
        }
    }
    let projects: Vec<Value> = by_proj
        .into_iter()
        .map(|(pid, (name, path, files, paths))| {
            json!({
                "projectId": pid,
                "name": name,
                "path": path,
                "files": files,
                "paths": paths,
            })
        })
        .collect();
    Ok(Json(json!({ "itemId": item_id, "projects": projects })))
}

async fn get_project_usage(
    State(state): State<AppState>,
    Path(id_str): Path<String>,
) -> ApiResult<Json<Value>> {
    let project_id = parse_pos_i64_str(&id_str, "id")?;
    let conn = state.db.conn()?;
    let name: Option<String> = conn
        .query_row(
            "SELECT name FROM projects WHERE id = ?1",
            [project_id],
            |r| r.get(0),
        )
        .optional()?;
    let Some(name) = name else {
        return Err(ApiError(AppError::not_found("工程不存在")));
    };
    let mut stmt = conn.prepare(
        "SELECT r.item_id, i.title, r.file_path \
         FROM project_refs r JOIN items i ON i.id = r.item_id \
         WHERE r.project_id = ?1 AND r.file_path IS NOT NULL \
         ORDER BY r.item_id, r.file_path",
    )?;
    let mut by_item: HashMap<i64, (String, usize, Vec<String>)> = HashMap::new();
    for r in stmt
        .query_map([project_id], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        })?
        .flatten()
    {
        let e = by_item.entry(r.0).or_insert_with(|| (r.1, 0, Vec::new()));
        e.1 += 1;
        if e.2.len() < 20 {
            e.2.push(r.2);
        }
    }
    let mut items: Vec<(i64, String, usize, Vec<String>)> = by_item
        .into_iter()
        .map(|(iid, (t, f, ps))| (iid, t, f, ps))
        .collect();
    items.sort_by(|a, b| b.2.cmp(&a.2).then_with(|| a.0.cmp(&b.0)));
    let items_json: Vec<Value> = items
        .into_iter()
        .map(|(iid, title, files, paths)| {
            json!({ "itemId": iid, "title": title, "files": files, "paths": paths })
        })
        .collect();
    Ok(Json(json!({
        "projectId": project_id,
        "name": name,
        "items": items_json,
    })))
}

// ---------- project inventory ----------

fn require_inventory_path(raw: Option<&str>) -> Result<String, AppError> {
    let s = raw.map(|s| s.trim()).unwrap_or("");
    if s.is_empty() || s.contains('\0') {
        return Err(AppError::invalid("请选择 Unity 工程"));
    }
    Ok(s.to_string())
}

fn inventory_scope_for(conn: &Connection, proj_path: &str) -> (i64, Vec<String>) {
    let key = pathnorm::path_key(proj_path);
    let project_id = conn
        .prepare("SELECT id, path FROM projects")
        .ok()
        .and_then(|mut s| {
            s.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))
                .ok()
                .and_then(|it| {
                    it.flatten()
                        .find(|(_, p)| pathnorm::path_key(p) == key)
                        .map(|(id, _)| id)
                })
        })
        .unwrap_or(0);
    let paths: Vec<String> = conn
        .prepare(
            "SELECT DISTINCT COALESCE(NULLIF(r.project_path, ''), p.project_path) \
             FROM import_runs r JOIN import_plans p ON p.id = r.plan_id \
             WHERE EXISTS (SELECT 1 FROM import_run_items ri WHERE ri.run_id = r.id AND ri.status IN ('verified','partial_success'))",
        )
        .ok()
        .and_then(|mut s| {
            s.query_map([], |r| r.get::<_, Option<String>>(0))
                .ok()
                .map(|it| {
                    it.flatten()
                        .flatten()
                        .filter(|p| pathnorm::path_key(p) == key)
                        .collect()
                })
        })
        .unwrap_or_default();
    (project_id, paths)
}

fn list_inventory_items_vec(conn: &Connection, proj_path: &str) -> Vec<Value> {
    let (project_id, paths) = inventory_scope_for(conn, proj_path);
    let paths_json = serde_json::to_string(&paths).unwrap_or_else(|_| "[]".to_string());
    conn.prepare(
        "WITH evidence(item_id, kind, at) AS ( \
            SELECT p.item_id, ri.status, COALESCE(ri.finished_at, r.finished_at, r.started_at) \
            FROM import_run_items ri JOIN import_runs r ON r.id = ri.run_id JOIN import_plans p ON p.id = r.plan_id \
            WHERE ri.status IN ('verified','partial_success') \
              AND COALESCE(NULLIF(r.project_path, ''), p.project_path) IN (SELECT value FROM json_each(?1)) \
            UNION ALL SELECT item_id, 'scanned', MAX(scanned_at) FROM project_refs WHERE project_id = ?2 GROUP BY item_id \
            UNION ALL SELECT item_id, 'manual', MAX(imported_at) FROM project_imports WHERE project_id = ?2 GROUP BY item_id \
         ) SELECT i.id, i.title, \
                  MAX(CASE WHEN e.kind='verified' THEN e.at END), \
                  MAX(CASE WHEN e.kind='partial_success' THEN e.at END), \
                  MAX(CASE WHEN e.kind='scanned' THEN e.at END), \
                  MAX(CASE WHEN e.kind='manual' THEN e.at END) \
           FROM evidence e JOIN items i ON i.id = e.item_id WHERE i.status <> 'trashed' \
           GROUP BY i.id ORDER BY MAX(e.at) DESC, i.id DESC",
    )
    .ok()
    .and_then(|mut s| {
        s.query_map(params![paths_json, project_id], |r| {
            Ok(json!({
                "itemId": r.get::<_, i64>(0)?,
                "title": r.get::<_, String>(1)?,
                "verifiedAt": r.get::<_, Option<String>>(2)?,
                "partialAt": r.get::<_, Option<String>>(3)?,
                "scannedAt": r.get::<_, Option<String>>(4)?,
                "recordedAt": r.get::<_, Option<String>>(5)?,
            }))
        })
        .ok()
        .map(|it| it.filter_map(|x| x.ok()).collect())
    })
    .unwrap_or_default()
}

fn list_all_inventory_files(conn: &Connection, proj_path: &str, item_id: i64) -> Vec<Value> {
    let (project_id, paths) = inventory_scope_for(conn, proj_path);
    let paths_json = serde_json::to_string(&paths).unwrap_or_else(|_| "[]".to_string());
    let mut map: HashMap<String, (String, String)> = HashMap::new();

    if let Ok(mut s) = conn.prepare(
        "SELECT ri.detail_json, COALESCE(ri.finished_at, r.finished_at, r.started_at, '') \
         FROM import_run_items ri JOIN import_runs r ON r.id = ri.run_id \
         JOIN import_plans p ON p.id = r.plan_id JOIN items i ON i.id = p.item_id \
         WHERE p.item_id = ?1 AND i.status <> 'trashed' AND ri.status IN ('verified','partial_success') \
           AND COALESCE(NULLIF(r.project_path, ''), p.project_path) IN (SELECT value FROM json_each(?2)) \
         ORDER BY r.id DESC, ri.id DESC",
    ) {
        if let Ok(rows) = s.query_map(params![item_id, paths_json], |r| {
            Ok((r.get::<_, Option<String>>(0)?, r.get::<_, String>(1)?))
        }) {
            for (detail, at) in rows.flatten() {
                let val = safe_json(detail.as_deref());
                if let Some(locs) = val.get("locations").and_then(|v| v.as_array()) {
                    for loc in locs {
                        let guid = loc.get("guid").and_then(|v| v.as_str()).unwrap_or("");
                        let path = loc.get("path").and_then(|v| v.as_str()).unwrap_or("");
                        if is_guid32(guid) && is_valid_project_asset_path(path) {
                            let g = guid.to_ascii_lowercase();
                            let prev = map.get(&g);
                            if prev.map(|(_, pat)| pat < &at).unwrap_or(true) {
                                map.insert(g, (path.replace('\\', "/"), at.clone()));
                            }
                        }
                    }
                }
            }
        }
    }
    if let Ok(mut s) = conn.prepare(
        "SELECT r.guid, r.file_path, r.scanned_at FROM project_refs r \
         JOIN items i ON i.id = r.item_id \
         WHERE r.project_id = ?1 AND r.item_id = ?2 AND i.status <> 'trashed'",
    ) {
        if let Ok(rows) = s.query_map(params![project_id, item_id], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, Option<String>>(1)?,
                r.get::<_, String>(2)?,
            ))
        }) {
            for (guid, path_opt, at) in rows.flatten() {
                if let Some(path) = path_opt {
                    if is_guid32(&guid) && is_valid_project_asset_path(&path) {
                        let g = guid.to_ascii_lowercase();
                        let prev = map.get(&g);
                        if prev.map(|(_, pat)| pat < &at).unwrap_or(true) {
                            map.insert(g, (path.replace('\\', "/"), at));
                        }
                    }
                }
            }
        }
    }

    let mut list: Vec<(String, String)> = map.into_iter().map(|(g, (p, _))| (p, g)).collect();
    list.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    list.into_iter()
        .map(|(p, g)| json!({ "guid": g, "path": p }))
        .collect()
}

fn sync_enabled_map() -> &'static Mutex<HashMap<String, bool>> {
    static MAP: OnceLock<Mutex<HashMap<String, bool>>> = OnceLock::new();
    MAP.get_or_init(|| Mutex::new(HashMap::new()))
}

fn sync_page(proj_path: &str, offset: usize) -> Value {
    let key = pathnorm::path_key(proj_path);
    let enabled = sync_enabled_map()
        .lock()
        .ok()
        .and_then(|m| m.get(&key).copied())
        .unwrap_or(false);
    json!({
        "path": proj_path,
        "enabled": enabled,
        "status": if enabled { "watching" } else { "idle" },
        "offset": offset,
        "total": 0,
        "files": [],
        "nextOffset": null,
        "previousOffset": if offset > 0 { Some(offset.saturating_sub(INVENTORY_PAGE_SIZE)) } else { None },
    })
}

async fn get_inventory_sync(
    Query(q): Query<HashMap<String, String>>,
) -> ApiResult<Response> {
    let path = require_inventory_path(q.get("path").map(|s| s.as_str()))?;
    let offset = q
        .get("offset")
        .and_then(|s| s.parse::<usize>().ok())
        .unwrap_or(0);
    Ok((
        StatusCode::OK,
        [(header::CACHE_CONTROL, "no-store")],
        Json(sync_page(&path, offset)),
    )
        .into_response())
}

async fn post_inventory_sync(Json(body): Json<Value>) -> ApiResult<Json<Value>> {
    let path = require_inventory_path(body.get("path").and_then(|v| v.as_str()))?;
    let enabled = body
        .get("enabled")
        .and_then(|v| v.as_bool())
        .ok_or_else(|| AppError::invalid("同步状态无效"))?;
    let key = pathnorm::path_key(&path);
    if let Ok(mut m) = sync_enabled_map().lock() {
        m.insert(key, enabled);
    }
    Ok(Json(sync_page(&path, 0)))
}

async fn locate_unity_guid(
    state: &AppState,
    project_path: &str,
    guid: &str,
) -> Result<Value, AppError> {
    if !is_guid32(guid) {
        return Err(AppError::invalid("素材 GUID 无效"));
    }
    let plan = unity_endpoint_plan(&state.db);
    let mut client = UnityMcpClient::new(plan.urls, 8000);
    let guard = unity_project_guard(project_path);
    let g_low = guid.to_ascii_lowercase();
    let code = format!(
        "{guard}\n\
         var p = AssetDatabase.GUIDToAssetPath(\"{g_low}\");\n\
         if (string.IsNullOrEmpty(p)) return \"MISSING\";\n\
         var obj = AssetDatabase.LoadMainAssetAtPath(p);\n\
         if (obj == null) return \"MISSING\";\n\
         Selection.activeObject = obj;\n\
         EditorGUIUtility.PingObject(obj);\n\
         return \"OK|\" + p;"
    );
    let raw = client.csharp(&code).await?;
    let trimmed = raw.trim();
    if trimmed == "PROJECT_MISMATCH" {
        return Err(AppError::conflict("当前打开的 Unity 工程与所选工程不一致"));
    }
    if trimmed == "MISSING" {
        return Err(AppError::not_found("Unity 工程中找不到该素材"));
    }
    let path = trimmed.strip_prefix("OK|").unwrap_or("");
    Ok(json!({ "ok": true, "guid": g_low, "path": path }))
}

async fn check_unity_locations(
    state: &AppState,
    project_path: &str,
    files: &[Value],
) -> Result<Vec<Value>, AppError> {
    if files.is_empty() {
        return Ok(Vec::new());
    }
    let plan = unity_endpoint_plan(&state.db);
    let mut client = UnityMcpClient::new(plan.urls, 10000);
    let guard = unity_project_guard(project_path);
    let guids: Vec<String> = files
        .iter()
        .filter_map(|f| f.get("guid").and_then(|v| v.as_str()).map(|s| s.to_ascii_lowercase()))
        .collect();
    let joined = guids.join(",");
    let code = format!(
        "{guard}\n\
         var list = \"{joined}\".Split(',');\n\
         var lines = new System.Collections.Generic.List<string>();\n\
         foreach (var g in list) {{\n\
           var p = AssetDatabase.GUIDToAssetPath(g);\n\
           if (!string.IsNullOrEmpty(p) && AssetDatabase.AssetPathToGUID(p, AssetPathToGUIDOptions.OnlyExistingAssets) == g) {{\n\
             lines.Add(g + \"|\" + p);\n\
           }} else {{\n\
             lines.Add(g + \"|\");\n\
           }}\n\
         }}\n\
         return string.Join(\"\\n\", lines.ToArray());"
    );
    let raw = client.csharp(&code).await?;
    if raw.trim() == "PROJECT_MISMATCH" {
        return Err(AppError::conflict("当前打开的 Unity 工程与所选工程不一致"));
    }
    let mut found_map: HashMap<String, String> = HashMap::new();
    for line in raw.lines() {
        if let Some((g, p)) = line.split_once('|') {
            if !p.is_empty() {
                found_map.insert(g.to_ascii_lowercase(), p.to_string());
            }
        }
    }
    let mut out = Vec::with_capacity(files.len());
    for f in files {
        let g = f
            .get("guid")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        let rec_path = f.get("path").and_then(|v| v.as_str()).unwrap_or("");
        match found_map.get(&g) {
            None => out.push(json!({ "guid": g, "state": "missing" })),
            Some(cur) if cur.eq_ignore_ascii_case(rec_path) => {
                out.push(json!({ "guid": g, "state": "unchanged", "path": cur }));
            }
            Some(cur) => {
                out.push(json!({ "guid": g, "state": "moved", "path": cur }));
            }
        }
    }
    Ok(out)
}

async fn post_inventory_sync_locate(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    let path = require_inventory_path(body.get("path").and_then(|v| v.as_str()))?;
    let guid = body.get("guid").and_then(|v| v.as_str()).unwrap_or("");
    Ok(Json(locate_unity_guid(&state, &path, guid).await?))
}

async fn get_inventory_projects(State(state): State<AppState>) -> ApiResult<Json<Value>> {
    let conn = state.db.conn()?;
    let projects: Vec<Value> = list_inventory_project_entries(&conn)
        .into_iter()
        .map(|(path, name)| json!({ "path": path, "name": name }))
        .collect();
    Ok(Json(json!({ "projects": projects })))
}

async fn get_inventory(
    State(state): State<AppState>,
    Query(q): Query<HashMap<String, String>>,
) -> ApiResult<Json<Value>> {
    let path = require_inventory_path(q.get("path").map(|s| s.as_str()))?;
    let conn = state.db.conn()?;
    Ok(Json(json!({ "items": list_inventory_items_vec(&conn, &path) })))
}

async fn get_inventory_files(
    State(state): State<AppState>,
    Query(q): Query<HashMap<String, String>>,
) -> ApiResult<Json<Value>> {
    let path = require_inventory_path(q.get("path").map(|s| s.as_str()))?;
    let item_id = parse_pos_i64_str(q.get("itemId").map(|s| s.as_str()).unwrap_or(""), "素材编号")?;
    let offset = q
        .get("offset")
        .and_then(|s| s.parse::<usize>().ok())
        .unwrap_or(0);
    let files = {
        let conn = state.db.conn()?;
        list_all_inventory_files(&conn, &path, item_id)
    };
    let total = files.len();
    let page_offset = if total == 0 {
        0
    } else {
        offset.min(((total - 1) / INVENTORY_PAGE_SIZE) * INVENTORY_PAGE_SIZE)
    };
    let slice: Vec<Value> = files
        .into_iter()
        .skip(page_offset)
        .take(INVENTORY_PAGE_SIZE)
        .collect();
    let mut out = json!({
        "files": slice,
        "total": total,
        "offset": page_offset,
        "previousOffset": if page_offset > 0 { Some(page_offset.saturating_sub(INVENTORY_PAGE_SIZE)) } else { None },
        "nextOffset": if page_offset + INVENTORY_PAGE_SIZE < total { Some(page_offset + INVENTORY_PAGE_SIZE) } else { None },
    });
    if q.get("check").map(|s| s.as_str()) == Some("1") {
        let cur = check_unity_locations(&state, &path, &slice).await?;
        out["current"] = json!(cur);
    }
    Ok(Json(out))
}

async fn post_inventory_locate(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    let path = require_inventory_path(body.get("path").and_then(|v| v.as_str()))?;
    let item_id = parse_pos_i64_val(body.get("itemId"), "素材编号")?;
    let guid = body.get("guid").and_then(|v| v.as_str()).unwrap_or("");
    if !is_guid32(guid) {
        return Err(ApiError(AppError::invalid("素材 GUID 无效")));
    }
    {
        let conn = state.db.conn()?;
        let files = list_all_inventory_files(&conn, &path, item_id);
        let found = files.iter().any(|f| {
            f.get("guid")
                .and_then(|v| v.as_str())
                .map(|g| g.eq_ignore_ascii_case(guid))
                .unwrap_or(false)
        });
        if !found {
            return Err(ApiError(AppError::not_found(
                "所选素材没有在这个工程登记此 GUID",
            )));
        }
    }
    Ok(Json(locate_unity_guid(&state, &path, guid).await?))
}

async fn post_locate_item_in_unity(
    State(state): State<AppState>,
    Path(id_str): Path<String>,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    let item_id = parse_pos_i64_str(&id_str, "素材编号")?;
    let project_path = require_inventory_path(body.get("projectPath").and_then(|v| v.as_str()))?;
    let guid = {
        let conn = state.db.conn()?;
        let files = list_all_inventory_files(&conn, &project_path, item_id);
        files
            .first()
            .and_then(|f| f.get("guid").and_then(|v| v.as_str()))
            .map(|s| s.to_string())
            .ok_or_else(|| AppError::not_found("未找到该素材在此工程中的 GUID 记录"))?
    };
    Ok(Json(locate_unity_guid(&state, &project_path, &guid).await?))
}

async fn post_inventory_reproduction(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    require_loopback_origin(&headers, "请从本机 AssetVault 页面运行工程复现检查。")?;
    let path = require_inventory_path(body.get("path").and_then(|v| v.as_str()))?;
    let conn = state.db.conn()?;
    let items = list_inventory_items_vec(&conn, &path);
    Ok(Json(json!({
        "checkedAt": now_iso(),
        "project": { "path": path, "name": base_name(&path) },
        "summary": {
            "total": items.len(),
            "ready": 0,
            "missing": 0,
            "unknown": items.len(),
        },
        "items": items,
    })))
}

async fn get_inventory_export(
    State(state): State<AppState>,
    Query(q): Query<HashMap<String, String>>,
) -> ApiResult<Response> {
    let path = require_inventory_path(q.get("path").map(|s| s.as_str()))?;
    let conn = state.db.conn()?;
    let registered = list_inventory_project_entries(&conn)
        .iter()
        .any(|(p, _)| pathnorm::path_key(p) == pathnorm::path_key(&path));
    if !registered {
        return Err(ApiError(AppError::not_found("Project has no inventory records")));
    }
    let raw_items = list_inventory_items_vec(&conn, &path);
    let items: Vec<Value> = raw_items
        .into_iter()
        .map(|mut item| {
            let iid = item.get("itemId").and_then(|v| v.as_i64()).unwrap_or(0);
            item["files"] = json!(list_all_inventory_files(&conn, &path, iid));
            item
        })
        .collect();
    let report = json!({
        "exportedAt": now_iso(),
        "project": { "path": path, "name": base_name(&path) },
        "itemCount": items.len(),
        "items": items,
    });
    Ok((
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, "application/json; charset=utf-8"),
            (
                header::CONTENT_DISPOSITION,
                "attachment; filename=\"assetvault-project-inventory.json\"",
            ),
        ],
        serde_json::to_string_pretty(&report).unwrap_or_default(),
    )
        .into_response())
}

async fn post_inventory_recheck(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    let path = require_inventory_path(body.get("path").and_then(|v| v.as_str()))?;
    let records: Vec<(i64, String, Value)> = {
        let conn = state.db.conn()?;
        let registered = list_inventory_project_entries(&conn)
            .iter()
            .any(|(p, _)| pathnorm::path_key(p) == pathnorm::path_key(&path));
        if !registered {
            return Err(ApiError(AppError::not_found("Project has no inventory records")));
        }
        let items = list_inventory_items_vec(&conn, &path);
        let mut out = Vec::new();
        for item in items {
            let iid = item.get("itemId").and_then(|v| v.as_i64()).unwrap_or(0);
            let title = item
                .get("title")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            for f in list_all_inventory_files(&conn, &path, iid) {
                out.push((iid, title.clone(), f));
            }
        }
        out
    };
    if records.len() > 5000 {
        return Err(ApiError(AppError::new(
            "INVALID_INPUT",
            "Bulk recheck is limited to 5000 recorded GUIDs; export and check smaller items individually",
            413,
        )));
    }
    let mut results = Vec::with_capacity(records.len());
    let mut unchanged = 0usize;
    let mut moved = 0usize;
    let mut missing = 0usize;
    for chunk in records.chunks(100) {
        let files: Vec<Value> = chunk.iter().map(|(_, _, f)| f.clone()).collect();
        let checked = check_unity_locations(&state, &path, &files).await?;
        for ((iid, title, f), row) in chunk.iter().zip(checked) {
            let st = row
                .get("state")
                .and_then(|v| v.as_str())
                .unwrap_or("missing");
            match st {
                "unchanged" => unchanged += 1,
                "moved" => moved += 1,
                _ => missing += 1,
            }
            let mut item = json!({
                "itemId": iid,
                "title": title,
                "guid": row.get("guid").cloned().unwrap_or(Value::Null),
                "recordedPath": f.get("path").cloned().unwrap_or(Value::Null),
                "state": st,
            });
            if st != "missing" {
                item["path"] = row.get("path").cloned().unwrap_or(Value::Null);
            }
            results.push(item);
        }
    }
    Ok(Json(json!({
        "checkedAt": now_iso(),
        "project": { "path": path },
        "total": results.len(),
        "unchanged": unchanged,
        "moved": moved,
        "missing": missing,
        "results": results,
    })))
}

// ---------- Unity status / selection / packages / deps ----------

async fn get_unity_status(
    State(state): State<AppState>,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    let plan = unity_endpoint_plan(&state.db);
    let timeout_ms = if q.get("monitor").map(|s| s.as_str()) == Some("1") {
        2200
    } else {
        8000
    };
    let mut client = UnityMcpClient::new(plan.urls.clone(), timeout_ms);
    let base_endpoint = sanitize_mcp_url(&client.endpoint());
    let body = match client.editor_info().await {
        Ok(editor) if !editor.project_path.is_empty() => {
            let (proj_id, proj_avatar) = match state.db.conn() {
                Ok(conn) => {
                    let key = pathnorm::path_key(&editor.project_path);
                    let pid = conn
                        .prepare("SELECT id, path FROM projects")
                        .ok()
                        .and_then(|mut s| {
                            s.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))
                                .ok()
                                .and_then(|it| {
                                    it.flatten()
                                        .find(|(_, p)| pathnorm::path_key(p) == key)
                                        .map(|(id, _)| id)
                                })
                        });
                    let av = match_avatar_by_text(&conn, &editor.project_path);
                    (pid, av)
                }
                Err(_) => (None, None),
            };
            json!({
                "ok": true,
                "endpoint": editor.endpoint,
                "candidates": plan.candidates,
                "dropped": plan.dropped.len(),
                "allowRemote": plan.allow_remote,
                "serverName": client.server_name(),
                "editor": editor.to_json(),
                "projectAvatar": proj_avatar,
                "projectId": proj_id,
                "registered": proj_id.is_some(),
            })
        }
        Ok(_) => json!({
            "ok": false,
            "endpoint": base_endpoint,
            "candidates": plan.candidates,
            "dropped": plan.dropped.len(),
            "allowRemote": plan.allow_remote,
            "serverName": "",
            "error": "Unity 未返回当前工程",
            "projectAvatar": null,
        }),
        Err(e) => json!({
            "ok": false,
            "endpoint": base_endpoint,
            "candidates": plan.candidates,
            "dropped": plan.dropped.len(),
            "allowRemote": plan.allow_remote,
            "serverName": "",
            "error": e.message,
            "projectAvatar": null,
        }),
    };
    (
        StatusCode::OK,
        [(header::CACHE_CONTROL, "no-store")],
        Json(body),
    )
        .into_response()
}

fn base64_decode_utf8(input: &str) -> Option<String> {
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

fn booth_canonical_url(source_site: &str, source_url: Option<&str>, source_item_id: Option<&str>) -> Option<String> {
    if source_site != "booth" {
        return None;
    }
    source_url
        .and_then(av_core::booth::extract_booth_id)
        .or_else(|| source_item_id.and_then(av_core::booth::extract_booth_id))
        .map(|id| format!("https://booth.pm/ja/items/{id}"))
}

fn escape_like(s: &str) -> String {
    s.replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_")
}

fn lookup_guid_sources(
    conn: &Connection,
    project_path: &str,
    project_key: &str,
    guid: &str,
    asset_path: &str,
) -> Result<(Vec<Value>, bool), AppError> {
    let mut by_key: std::collections::HashMap<String, Value> = std::collections::HashMap::new();
    let mut limited = false;

    // 1) Indexed unitypackage_assets (direct .unitypackage AND indexed archives)
    let mut idx_stmt = conn
        .prepare(
            "SELECT i.id, a.id, i.title, i.source_site, i.source_url, i.source_item_id, a.path, a.status, u.asset_path \
             FROM unitypackage_assets u JOIN assets a ON a.id = u.asset_id JOIN items i ON i.id = a.item_id \
             WHERE LOWER(u.guid) = ?1 AND a.status IN ('present','missing') AND i.status <> 'trashed' \
             ORDER BY (a.status='present') DESC, i.title, a.id LIMIT 61",
        )
        .map_err(|e| AppError::internal(e.to_string()))?;
    let idx_rows: Vec<_> = idx_stmt
        .query_map([guid], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, Option<String>>(4)?,
                r.get::<_, Option<String>>(5)?,
                r.get::<_, String>(6)?,
                r.get::<_, String>(7)?,
                r.get::<_, String>(8)?,
            ))
        })
        .map_err(|e| AppError::internal(e.to_string()))?
        .flatten()
        .collect();
    if idx_rows.len() > 60 {
        limited = true;
    }
    for (item_id, asset_id, title, site, surl, sid, pkg_path, status, indexed_path) in idx_rows.into_iter().take(60) {
        let booth_url = booth_canonical_url(&site, surl.as_deref(), sid.as_deref());
        by_key.insert(
            asset_id.to_string(),
            json!({
                "itemId": item_id,
                "assetId": asset_id,
                "title": title,
                "boothUrl": booth_url,
                "packagePath": pkg_path,
                "packageEntry": null,
                "packageAssetPath": indexed_path,
                "status": status,
                "evidence": "package_index",
            }),
        );
    }

    // 2) project_refs for current project
    let mut ref_stmt = conn
        .prepare(
            "SELECT i.id, a.id, i.title, i.source_site, i.source_url, i.source_item_id, a.path, a.status \
             FROM project_refs r \
             JOIN assets a ON a.id = r.asset_id AND a.item_id = r.item_id \
             JOIN items i ON i.id = a.item_id \
             WHERE r.project_id = (SELECT id FROM projects WHERE LOWER(path_norm) = LOWER(?1) LIMIT 1) \
               AND LOWER(r.guid) = ?2 AND a.status IN ('present','missing') AND i.status <> 'trashed' \
             ORDER BY (a.status='present') DESC, r.scanned_at DESC, a.id LIMIT 61",
        )
        .map_err(|e| AppError::internal(e.to_string()))?;
    let ref_rows: Vec<_> = ref_stmt
        .query_map(params![project_key, guid], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, Option<String>>(4)?,
                r.get::<_, Option<String>>(5)?,
                r.get::<_, String>(6)?,
                r.get::<_, String>(7)?,
            ))
        })
        .map_err(|e| AppError::internal(e.to_string()))?
        .flatten()
        .collect();
    if ref_rows.len() > 60 {
        limited = true;
    }
    for (item_id, asset_id, title, site, surl, sid, pkg_path, status) in ref_rows.into_iter().take(60) {
        let k = asset_id.to_string();
        by_key.entry(k).or_insert_with(|| {
            let booth_url = booth_canonical_url(&site, surl.as_deref(), sid.as_deref());
            json!({
                    "itemId": item_id,
                    "assetId": asset_id,
                    "title": title,
                    "boothUrl": booth_url,
                    "packagePath": pkg_path,
                    "packageEntry": null,
                    "packageAssetPath": null,
                    "status": status,
                    "evidence": "project_reference",
                })
        });
    }

    // 3) Verified/partial import_run_items locations in this project
    let mut run_stmt = conn
        .prepare(
            "SELECT i.id, a.id, i.title, i.source_site, i.source_url, i.source_item_id, a.path, a.status, u.rel_path, ri.detail_json \
             FROM import_runs r \
             JOIN import_plans p ON p.id = r.plan_id \
             JOIN import_run_items ri ON ri.run_id = r.id \
             JOIN import_plan_items pi ON pi.id = ri.plan_item_id AND pi.plan_id = r.plan_id \
             JOIN assets a ON a.id = pi.asset_id \
             JOIN items i ON i.id = a.item_id \
             JOIN asset_units u ON u.id = pi.unit_id AND u.asset_id = a.id \
             WHERE ri.status IN ('verified','partial_success','verifying','import_command_completed') \
               AND a.status IN ('present','missing') AND i.status <> 'trashed' \
               AND REPLACE(RTRIM(COALESCE(NULLIF(r.project_path,''), p.project_path), '/' || CHAR(92)), CHAR(92), '/') = ?1 COLLATE NOCASE \
             ORDER BY ri.id DESC LIMIT 100",
        )
        .map_err(|e| AppError::internal(e.to_string()))?;
    let run_rows: Vec<_> = run_stmt
        .query_map([project_key], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, Option<String>>(4)?,
                r.get::<_, Option<String>>(5)?,
                r.get::<_, String>(6)?,
                r.get::<_, String>(7)?,
                r.get::<_, String>(8)?,
                r.get::<_, Option<String>>(9)?,
            ))
        })
        .map_err(|e| AppError::internal(e.to_string()))?
        .flatten()
        .collect();
    for (item_id, asset_id, title, site, surl, sid, pkg_path, status, rel_path, detail_raw) in run_rows {
        let detail = safe_json_opt(&detail_raw);
        let mut matched_path: Option<String> = None;
        if let Some(locs) = detail.get("locations").and_then(|v| v.as_array()) {
            for loc in locs {
                let g = loc.get("guid").and_then(|v| v.as_str()).unwrap_or("");
                if g.eq_ignore_ascii_case(guid) {
                    matched_path = loc.get("path").and_then(|v| v.as_str()).map(|s| s.to_string());
                    break;
                }
            }
        } else if let Some(locs_obj) = detail.get("locations").and_then(|v| v.as_object()) {
            for (k, v) in locs_obj {
                if k.eq_ignore_ascii_case(guid) {
                    matched_path = v.as_str().map(|s| s.to_string());
                    break;
                }
            }
        }
        if let Some(mp) = matched_path {
            let entry_opt = if rel_path.is_empty() { None } else { Some(rel_path.clone()) };
            let key = match &entry_opt {
                Some(e) => {
                    by_key.remove(&asset_id.to_string());
                    format!("{asset_id}|{e}")
                }
                None => asset_id.to_string(),
            };
            let booth_url = booth_canonical_url(&site, surl.as_deref(), sid.as_deref());
            by_key.insert(
                key,
                json!({
                    "itemId": item_id,
                    "assetId": asset_id,
                    "title": title,
                    "boothUrl": booth_url,
                    "packagePath": pkg_path,
                    "packageEntry": entry_opt,
                    "packageAssetPath": mp,
                    "status": status,
                    "evidence": "imported_package",
                }),
            );
        }
    }

    // 4) Fallback for non-unitypackage files (e.g. PNG/PSD/FBX dragged from .7z/.zip/.rar or loose assets)
    // where Unity generates a brand-new GUID on import. Match by filename + exact byte size.
    if by_key.is_empty() {
        let file_name = asset_path
            .rsplit('/')
            .next()
            .unwrap_or("")
            .trim();
        if !file_name.is_empty() {
            let disk_path = std::path::Path::new(project_path).join(asset_path);
            let disk_size = std::fs::metadata(&disk_path)
                .ok()
                .filter(|m| m.is_file())
                .map(|m| m.len());
            let file_name_lower = file_name.to_lowercase();
            let esc = escape_like(&file_name_lower);
            let pat_slash = format!("%/{esc}");
            let pat_bslash = format!("%\\\\{esc}");

            // 4a) Match indexed archive_entries (.zip / .rar / .7z)
            if let Ok(mut arch_stmt) = conn.prepare(
                "SELECT i.id, a.id, i.title, i.source_site, i.source_url, i.source_item_id, a.path, a.status, e.entry_path, e.entry_size \
                 FROM archive_entries e \
                 JOIN assets a ON a.id = e.asset_id \
                 JOIN items i ON i.id = a.item_id \
                 WHERE e.is_dir = 0 AND a.status IN ('present','missing') AND i.status <> 'trashed' \
                   AND (LOWER(e.entry_path) = ?1 OR LOWER(e.entry_path) LIKE ?2 ESCAPE '\\' OR LOWER(e.entry_path) LIKE ?3 ESCAPE '\\') \
                 ORDER BY (a.status='present') DESC, i.title, a.id LIMIT 60",
            ) {
                let arch_rows: Vec<_> = arch_stmt
                    .query_map(params![&file_name_lower, &pat_slash, &pat_bslash], |r| {
                        Ok((
                            r.get::<_, i64>(0)?,
                            r.get::<_, i64>(1)?,
                            r.get::<_, String>(2)?,
                            r.get::<_, String>(3)?,
                            r.get::<_, Option<String>>(4)?,
                            r.get::<_, Option<String>>(5)?,
                            r.get::<_, String>(6)?,
                            r.get::<_, String>(7)?,
                            r.get::<_, String>(8)?,
                            r.get::<_, i64>(9)?,
                        ))
                    })
                    .ok()
                    .into_iter()
                    .flatten()
                    .flatten()
                    .filter(|row| {
                        let base = row.8.replace('\\', "/");
                        let leaf = base.rsplit('/').next().unwrap_or("");
                        leaf.to_lowercase() == file_name_lower
                    })
                    .collect();

                let exact_size_hits: Vec<_> = if let Some(dsz) = disk_size.filter(|&s| s > 0) {
                    arch_rows
                        .iter()
                        .filter(|row| row.9 > 0 && row.9 as u64 == dsz)
                        .cloned()
                        .collect()
                } else {
                    Vec::new()
                };

                let chosen_arch = if !exact_size_hits.is_empty() {
                    exact_size_hits
                } else if disk_size.is_some() {
                    let unknown_sz: Vec<_> = arch_rows.into_iter().filter(|row| row.9 <= 0).collect();
                    if unknown_sz.len() <= 8 { unknown_sz } else { Vec::new() }
                } else if arch_rows.len() <= 8 {
                    arch_rows
                } else {
                    Vec::new()
                };

                for (item_id, asset_id, title, site, surl, sid, pkg_path, status, entry_path, _entry_size) in chosen_arch {
                    let booth_url = booth_canonical_url(&site, surl.as_deref(), sid.as_deref());
                    let key = format!("{asset_id}|{entry_path}");
                    by_key.insert(
                        key,
                        json!({
                            "itemId": item_id,
                            "assetId": asset_id,
                            "title": title,
                            "boothUrl": booth_url,
                            "packagePath": pkg_path,
                            "packageEntry": entry_path,
                            "packageAssetPath": null,
                            "status": status,
                            "evidence": "archive_file",
                        }),
                    );
                }
            }

            // 4b) Match standalone loose asset files (non-archive, non-unitypackage)
            if let Ok(mut loose_stmt) = conn.prepare(
                "SELECT i.id, a.id, i.title, i.source_site, i.source_url, i.source_item_id, a.path, a.status, a.size \
                 FROM assets a JOIN items i ON i.id = a.item_id \
                 WHERE a.status IN ('present','missing') AND i.status <> 'trashed' \
                   AND a.container NOT IN ('zip', 'rar', '7z', 'unitypackage') \
                   AND (LOWER(a.path) = ?1 OR LOWER(a.path) LIKE ?2 ESCAPE '\\' OR LOWER(a.path) LIKE ?3 ESCAPE '\\') \
                 ORDER BY (a.status='present') DESC, i.title, a.id LIMIT 40",
            ) {
                let loose_rows: Vec<_> = loose_stmt
                    .query_map(params![&file_name_lower, &pat_slash, &pat_bslash], |r| {
                        Ok((
                            r.get::<_, i64>(0)?,
                            r.get::<_, i64>(1)?,
                            r.get::<_, String>(2)?,
                            r.get::<_, String>(3)?,
                            r.get::<_, Option<String>>(4)?,
                            r.get::<_, Option<String>>(5)?,
                            r.get::<_, String>(6)?,
                            r.get::<_, String>(7)?,
                            r.get::<_, i64>(8)?,
                        ))
                    })
                    .ok()
                    .into_iter()
                    .flatten()
                    .flatten()
                    .filter(|row| {
                        let base = row.6.replace('\\', "/");
                        let leaf = base.rsplit('/').next().unwrap_or("");
                        leaf.to_lowercase() == file_name_lower
                    })
                    .collect();

                let exact_loose: Vec<_> = if let Some(dsz) = disk_size.filter(|&s| s > 0) {
                    loose_rows
                        .iter()
                        .filter(|row| row.8 > 0 && row.8 as u64 == dsz)
                        .cloned()
                        .collect()
                } else {
                    Vec::new()
                };
                let chosen_loose = if !exact_loose.is_empty() {
                    exact_loose
                } else if disk_size.is_none() && loose_rows.len() <= 8 {
                    loose_rows
                } else {
                    Vec::new()
                };

                for (item_id, asset_id, title, site, surl, sid, pkg_path, status, _sz) in chosen_loose {
                    let booth_url = booth_canonical_url(&site, surl.as_deref(), sid.as_deref());
                    by_key.entry(asset_id.to_string()).or_insert_with(|| {
                        json!({
                            "itemId": item_id,
                            "assetId": asset_id,
                            "title": title,
                            "boothUrl": booth_url,
                            "packagePath": pkg_path,
                            "packageEntry": null,
                            "packageAssetPath": null,
                            "status": status,
                            "evidence": "loose_file",
                        })
                    });
                }
            }
        }
    }

    let mut ordered: Vec<Value> = by_key.into_values().collect();
    ordered.sort_by(|a, b| {
        let pa = a.get("status").and_then(|v| v.as_str()) == Some("present");
        let pb = b.get("status").and_then(|v| v.as_str()) == Some("present");
        pb.cmp(&pa)
            .then_with(|| {
                let ta = a.get("title").and_then(|v| v.as_str()).unwrap_or("");
                let tb = b.get("title").and_then(|v| v.as_str()).unwrap_or("");
                ta.cmp(tb)
            })
            .then_with(|| {
                let ia = a.get("assetId").and_then(|v| v.as_i64()).unwrap_or(0);
                let ib = b.get("assetId").and_then(|v| v.as_i64()).unwrap_or(0);
                ia.cmp(&ib)
            })
    });
    if ordered.len() > 60 {
        limited = true;
        ordered.truncate(60);
    }
    Ok((ordered, limited))
}

async fn post_unity_selection_sources(State(state): State<AppState>) -> ApiResult<Json<Value>> {
    let plan = unity_endpoint_plan(&state.db);
    let mut client = UnityMcpClient::new(plan.urls, 6000);
    if client.connect().await.is_err() {
        return Err(ApiError(AppError::new(
            "UPSTREAM_ERROR",
            "连不上 Unity。请打开编辑器并确认 Unity MCP 已连接。",
            503,
        )));
    }
    let code = concat!(
        "var dataPath = UnityEngine.Application.dataPath.Replace((char)92, '/');\n",
        "var root = dataPath.Substring(0, dataPath.LastIndexOf('/'));\n",
        "var guids = UnityEditor.Selection.assetGUIDs;\n",
        "var objs = UnityEditor.Selection.objects;\n",
        "if ((guids == null || guids.Length == 0) && (objs == null || objs.Length == 0)) return \"AV_SELECTION_EMPTY\";\n",
        "var seen = new System.Collections.Generic.HashSet<string>(System.StringComparer.OrdinalIgnoreCase);\n",
        "var pairs = new System.Collections.Generic.List<string>();\n",
        "int skipped = 0;\n",
        "bool truncated = false;\n",
        "System.Action<string, string> addPair = (g, p) => {\n",
        "  if (string.IsNullOrEmpty(g) || string.IsNullOrEmpty(p)) return;\n",
        "  p = p.Replace((char)92, '/');\n",
        "  if (!p.StartsWith(\"Assets/\", System.StringComparison.Ordinal)) { skipped++; return; }\n",
        "  if (UnityEditor.AssetDatabase.IsValidFolder(p)) return;\n",
        "  if (pairs.Count >= 60) { truncated = true; return; }\n",
        "  if (seen.Add(g)) pairs.Add(g + \":\" + System.Convert.ToBase64String(System.Text.Encoding.UTF8.GetBytes(p)));\n",
        "};\n",
        "if (guids != null && guids.Length > 0) {\n",
        "  foreach (var g in guids) {\n",
        "    if (pairs.Count >= 60) { truncated = true; break; }\n",
        "    var p = UnityEditor.AssetDatabase.GUIDToAssetPath(g);\n",
        "    if (string.IsNullOrEmpty(p)) { skipped++; continue; }\n",
        "    if (UnityEditor.AssetDatabase.IsValidFolder(p)) {\n",
        "      var childGuids = UnityEditor.AssetDatabase.FindAssets(\"\", new string[] { p });\n",
        "      int folderAdded = 0;\n",
        "      foreach (var cg in childGuids) {\n",
        "        if (folderAdded >= 12 || pairs.Count >= 60) { truncated = true; break; }\n",
        "        var cp = UnityEditor.AssetDatabase.GUIDToAssetPath(cg);\n",
        "        if (!string.IsNullOrEmpty(cp) && !UnityEditor.AssetDatabase.IsValidFolder(cp)) { addPair(cg, cp); folderAdded++; }\n",
        "      }\n",
        "      if (folderAdded == 0) skipped++;\n",
        "    } else {\n",
        "      addPair(g, p);\n",
        "    }\n",
        "  }\n",
        "}\n",
        "if (pairs.Count == 0 && objs != null && objs.Length > 0) {\n",
        "  foreach (var obj in objs) {\n",
        "    if (obj == null) continue;\n",
        "    if (pairs.Count >= 60) { truncated = true; break; }\n",
        "    string p = null;\n",
        "    if (UnityEditor.EditorUtility.IsPersistent(obj)) p = UnityEditor.AssetDatabase.GetAssetPath(obj);\n",
        "    if (string.IsNullOrEmpty(p)) { try { p = UnityEditor.PrefabUtility.GetPrefabAssetPathOfNearestInstanceRoot(obj); } catch {} }\n",
        "    if (string.IsNullOrEmpty(p) || UnityEditor.AssetDatabase.IsValidFolder(p)) { skipped++; continue; }\n",
        "    var g = UnityEditor.AssetDatabase.AssetPathToGUID(p);\n",
        "    if (string.IsNullOrEmpty(g)) { skipped++; continue; }\n",
        "    addPair(g, p);\n",
        "  }\n",
        "}\n",
        "if (pairs.Count == 0) return \"AV_SELECTION_UNSUPPORTED\";\n",
        "return \"AV_SELECTIONS|\" + System.Convert.ToBase64String(System.Text.Encoding.UTF8.GetBytes(root)) + \"|\" + skipped + \"|\" + (truncated ? \"1\" : \"0\") + \"|\" + string.Join(\";\", pairs.ToArray());"
    );
    let raw = client
        .csharp(code)
        .await
        .map_err(|_| {
            AppError::new(
                "UPSTREAM_ERROR",
                "读取 Unity 选中项失败。请确认 MCP 已连接到当前编辑器，稍后重试。",
                502,
            )
        })?;
    let trimmed = raw.trim();
    if trimmed == "AV_SELECTION_EMPTY" {
        return Ok(Json(json!({
            "state": "empty",
            "selection": null,
            "matches": [],
            "limited": false,
        })));
    }
    if trimmed == "AV_SELECTION_UNSUPPORTED" {
        return Ok(Json(json!({
            "state": "unsupported",
            "selection": null,
            "matches": [],
            "limited": false,
        })));
    }

    let fields: Vec<&str> = trimmed.splitn(5, '|').collect();
    if fields.len() != 5 || fields[0] != "AV_SELECTIONS" {
        return Err(ApiError(AppError::new(
            "UPSTREAM_ERROR",
            "Unity 返回的选中项格式无法识别，请重新选择 Project 窗口里的文件。",
            502,
        )));
    }
    let Some(project_path) = base64_decode_utf8(fields[1]) else {
        return Err(ApiError(AppError::new("UPSTREAM_ERROR", "无法解析工程路径。", 502)));
    };
    let skipped_count = fields[2].parse::<usize>().unwrap_or(0);
    let csharp_truncated = fields[3] == "1";

    let mut selected_pairs: Vec<(String, String)> = Vec::new();
    for item in fields[4].split(';') {
        let Some((g_raw, p_b64)) = item.split_once(':') else { continue };
        if !is_guid32(g_raw) {
            continue;
        }
        let Some(p_raw) = base64_decode_utf8(p_b64) else { continue };
        let p = p_raw.replace('\\', "/");
        if !p.starts_with("Assets/") || p.split('/').any(|part| part == "." || part == "..") {
            continue;
        }
        selected_pairs.push((g_raw.to_ascii_lowercase(), p));
    }
    if selected_pairs.is_empty() {
        return Ok(Json(json!({
            "state": "unsupported",
            "selection": null,
            "matches": [],
            "limited": false,
        })));
    }

    let project_key = pathnorm::normalize_path(&project_path);
    let project_name = base_name(&project_path);

    let db = state.db.clone();
    let project_path_clone = project_path.clone();
    let project_key_clone = project_key.clone();
    let project_name_clone = project_name.clone();
    let (selections_out, combined_matches, any_limited) =
        tokio::task::spawn_blocking(move || -> Result<(Vec<Value>, Vec<Value>, bool), AppError> {
            let conn = db.conn()?;
            let mut selections_out = Vec::with_capacity(selected_pairs.len());
            let mut merged: std::collections::HashMap<String, (Value, Vec<String>)> =
                std::collections::HashMap::new();
            let mut merge_order: Vec<String> = Vec::new();
            let mut any_limited = csharp_truncated;

            for (guid, asset_path) in selected_pairs {
                let (matches, lim) = lookup_guid_sources(
                    &conn,
                    &project_path_clone,
                    &project_key_clone,
                    &guid,
                    &asset_path,
                )?;
                if lim {
                    any_limited = true;
                }
                for m in &matches {
                    let asset_id = m.get("assetId").and_then(|v| v.as_i64()).unwrap_or(0);
                    let entry = m.get("packageEntry").and_then(|v| v.as_str()).unwrap_or("");
                    let key = format!("{asset_id}:{entry}");
                    if let Some((_, paths)) = merged.get_mut(&key) {
                        if !paths.contains(&asset_path) {
                            paths.push(asset_path.clone());
                        }
                    } else {
                        merge_order.push(key.clone());
                        merged.insert(key, (m.clone(), vec![asset_path.clone()]));
                    }
                }
                selections_out.push(json!({
                    "guid": guid,
                    "assetPath": asset_path,
                    "projectName": project_name_clone,
                    "matches": matches,
                    "limited": lim,
                }));
            }

            let mut combined = Vec::with_capacity(merge_order.len());
            for key in merge_order {
                if let Some((mut val, paths)) = merged.remove(&key) {
                    if let Some(obj) = val.as_object_mut() {
                        obj.insert("matchedSelectionPaths".to_string(), json!(paths));
                    }
                    combined.push(val);
                }
            }
            if combined.len() > 100 {
                any_limited = true;
                combined.truncate(100);
            }
            Ok((selections_out, combined, any_limited))
        })
        .await
        .map_err(|e| AppError::internal(e.to_string()))??;

    let first_sel = selections_out
        .first()
        .map(|s| {
            json!({
                "guid": s.get("guid").cloned().unwrap_or(Value::Null),
                "assetPath": s.get("assetPath").cloned().unwrap_or(Value::Null),
                "projectName": project_name,
            })
        })
        .unwrap_or(Value::Null);

    Ok(Json(json!({
        "state": "selected",
        "selection": first_sel,
        "selections": selections_out,
        "matches": combined_matches,
        "limited": any_limited,
        "skippedCount": skipped_count,
    })))
}

async fn get_unity_packages(
    State(state): State<AppState>,
    Query(q): Query<HashMap<String, String>>,
) -> ApiResult<Json<Value>> {
    let item_id = parse_i64_loose(q.get("itemId").map(|s| s.as_str()), 0);
    if item_id <= 0 {
        return Err(ApiError(AppError::invalid("itemId 必填")));
    }
    let conn = state.db.conn()?;
    let proj_avatar = q
        .get("project")
        .filter(|s| !s.trim().is_empty())
        .and_then(|p| match_avatar_by_text(&conn, p));
    let proj_avatar_id = proj_avatar
        .as_ref()
        .and_then(|v| v.get("id").and_then(|x| x.as_i64()));

    let mut stmt = conn.prepare(
        "SELECT id, container, path, size FROM assets WHERE item_id = ?1 AND status = 'present' ORDER BY id",
    )?;
    let mut packages = Vec::new();
    for r in stmt
        .query_map([item_id], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, i64>(3)?,
            ))
        })?
        .flatten()
    {
        if r.1 == "unitypackage" {
            let av = match_avatar_by_text(&conn, &r.2);
            let matched = av
                .as_ref()
                .and_then(|v| v.get("id").and_then(|x| x.as_i64()))
                .map(|aid| Some(aid) == proj_avatar_id && proj_avatar_id.is_some())
                .unwrap_or(false);
            packages.push(json!({
                "key": format!("{}:", r.0),
                "label": base_name(&r.2),
                "assetId": r.0,
                "container": r.1,
                "sourcePath": r.2,
                "entryPath": null,
                "innerEntryPath": null,
                "size": r.3,
                "avatar": av,
                "matched": matched,
            }));
        } else if matches!(r.1.as_str(), "zip" | "7z" | "rar") {
            let mut e_stmt = conn.prepare(
                "SELECT entry_path, entry_size FROM archive_entries \
                 WHERE asset_id = ?1 AND is_dir = 0 AND LOWER(entry_path) LIKE '%.unitypackage' \
                 ORDER BY entry_path",
            )?;
            for (ep, esz) in e_stmt
                .query_map([r.0], |er| Ok((er.get::<_, String>(0)?, er.get::<_, i64>(1)?)))?
                .flatten()
            {
                let av = match_avatar_by_text(&conn, &ep);
                let matched = av
                    .as_ref()
                    .and_then(|v| v.get("id").and_then(|x| x.as_i64()))
                    .map(|aid| Some(aid) == proj_avatar_id && proj_avatar_id.is_some())
                    .unwrap_or(false);
                packages.push(json!({
                    "key": format!("{}:{ep}", r.0),
                    "label": format!("{} › {}", base_name(&r.2), base_name(&ep)),
                    "assetId": r.0,
                    "container": r.1,
                    "sourcePath": r.2,
                    "entryPath": ep,
                    "innerEntryPath": null,
                    "size": esz,
                    "avatar": av,
                    "matched": matched,
                }));
            }
        }
    }
    Ok(Json(json!({
        "itemId": item_id,
        "projectAvatar": proj_avatar,
        "scanErrors": 0,
        "packages": packages,
    })))
}

async fn post_unity_import_deprecated() -> Response {
    (
        StatusCode::CONFLICT,
        Json(json!({
            "error": {
                "code": "UNITY_IMPORT_REQUIRES_PLAN",
                "message": "直接导入接口已弃用：它跳过计划快照、风险确认与作业验证。请改用 /api/import-plans（建计划 → confirm → execute），或从前端「头像工作台」导入。",
                "migration": {
                    "plan": "POST /api/import-plans {unitIds, projectPath}",
                    "confirm": "POST /api/import-plans/:id/confirm {riskAck:true}",
                    "execute": "POST /api/import-plans/:id/execute → 202 {jobId, planId}",
                    "workbench": "前端「头像工作台」：按单元勾选 → 看风险 → 确认 → 执行",
                }
            }
        })),
    )
        .into_response()
}

async fn get_item_dependencies(
    State(state): State<AppState>,
    Path(id_str): Path<String>,
) -> ApiResult<Json<Value>> {
    let item_id = parse_pos_i64_str(&id_str, "素材编号")?;
    let conn = state.db.conn()?;
    let exists: Option<i64> = conn
        .query_row("SELECT 1 FROM items WHERE id = ?1", [item_id], |r| r.get(0))
        .optional()?;
    if exists.is_none() {
        return Err(ApiError(AppError::not_found("素材条目不存在")));
    }
    let project_refs: Vec<Value> = conn
        .prepare(
            "SELECT r.project_id, p.name, p.path, r.file_path, r.guid, r.scanned_at \
             FROM project_refs r JOIN projects p ON p.id = r.project_id \
             WHERE r.item_id = ?1 AND r.file_path IS NOT NULL ORDER BY p.name, r.file_path",
        )?
        .query_map([item_id], |r| {
            Ok(json!({
                "projectId": r.get::<_, i64>(0)?,
                "projectName": r.get::<_, String>(1)?,
                "projectPath": r.get::<_, String>(2)?,
                "filePath": r.get::<_, String>(3)?,
                "guid": r.get::<_, String>(4)?,
                "scannedAt": r.get::<_, String>(5)?,
                "evidence": "verified-guid-match",
            }))
        })?
        .filter_map(|x| x.ok())
        .collect();
    let project_imports: Vec<Value> = conn
        .prepare(
            "SELECT pi.project_id, p.name, p.path, pi.asset_id, pi.imported_at \
             FROM project_imports pi JOIN projects p ON p.id = pi.project_id \
             WHERE pi.item_id = ?1 ORDER BY p.name, pi.imported_at DESC",
        )?
        .query_map([item_id], |r| {
            Ok(json!({
                "projectId": r.get::<_, i64>(0)?,
                "projectName": r.get::<_, String>(1)?,
                "projectPath": r.get::<_, String>(2)?,
                "assetId": r.get::<_, Option<i64>>(3)?,
                "importedAt": r.get::<_, String>(4)?,
                "evidence": "recorded-import",
            }))
        })?
        .filter_map(|x| x.ok())
        .collect();
    let loadouts: Vec<Value> = conn
        .prepare(
            "SELECT a.id, a.name, l.id, l.name, li.state \
             FROM loadout_items li JOIN loadouts l ON l.id = li.loadout_id \
             JOIN avatars a ON a.id = l.avatar_id \
             WHERE li.item_id = ?1 AND li.deleted_at IS NULL ORDER BY a.name, l.sort, l.name",
        )?
        .query_map([item_id], |r| {
            Ok(json!({
                "avatarId": r.get::<_, i64>(0)?,
                "avatarName": r.get::<_, String>(1)?,
                "loadoutId": r.get::<_, i64>(2)?,
                "loadoutName": r.get::<_, String>(3)?,
                "state": r.get::<_, String>(4)?,
                "evidence": "saved-loadout",
            }))
        })?
        .filter_map(|x| x.ok())
        .collect();
    let avatar_assocs: Vec<Value> = conn
        .prepare(
            "SELECT a.id, a.name FROM item_avatars ia JOIN avatars a ON a.id = ia.avatar_id \
             WHERE ia.item_id = ?1 ORDER BY a.name",
        )?
        .query_map([item_id], |r| {
            Ok(json!({
                "avatarId": r.get::<_, i64>(0)?,
                "avatarName": r.get::<_, String>(1)?,
                "evidence": "catalog-association",
            }))
        })?
        .filter_map(|x| x.ok())
        .collect();

    Ok(Json(json!({
        "itemId": item_id,
        "evidenceCoverage": {
            "projectRefs": "positive-only; completeness unknown",
            "projectImports": "recorded-only",
            "loadouts": "database-records",
        },
        "avatarAssociations": avatar_assocs,
        "projectRefs": project_refs,
        "projectImports": project_imports,
        "loadouts": loadouts,
        "safeCleanup": {
            "conclusion": "unknown",
            "reason": "Project reference scan completeness is not persisted; empty evidence is not proof that this item is unused.",
        }
    })))
}

fn dependency_kind(path: &str) -> &'static str {
    let ext = path
        .rsplit_once('.')
        .map(|(_, e)| e.to_ascii_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        "unity" => "scene",
        "prefab" => "prefab",
        "mat" => "material",
        "png" | "jpg" | "jpeg" | "tga" | "psd" | "tif" | "tiff" | "exr" | "hdr" | "cubemap" => "texture",
        "shader" | "shadergraph" | "shadersubgraph" => "shader",
        "fbx" | "obj" | "blend" | "dae" | "3ds" => "model",
        "cs" => "script",
        _ => "other",
    }
}

async fn get_unity_dependencies(
    State(state): State<AppState>,
    Query(q): Query<HashMap<String, String>>,
) -> ApiResult<Json<Value>> {
    let project_path = require_inventory_path(q.get("path").map(|s| s.as_str()))?;
    let asset_path = q
        .get("assetPath")
        .map(|s| s.trim().replace('\\', "/"))
        .filter(|s| is_dependency_path(s))
        .ok_or_else(|| AppError::invalid("素材路径必须在 Assets 或 Packages 中"))?;
    let b64 = base64_encode(asset_path.as_bytes());
    let guard = unity_project_guard(&project_path);
    let code = format!(
        "{guard}\n\
         var assetPath = System.Text.Encoding.UTF8.GetString(System.Convert.FromBase64String(\"{b64}\"));\n\
         if (System.String.IsNullOrEmpty(AssetDatabase.AssetPathToGUID(assetPath, AssetPathToGUIDOptions.OnlyExistingAssets))) return \"ASSET_NOT_FOUND\";\n\
         var directDeps = new System.Collections.Generic.HashSet<string>(AssetDatabase.GetDependencies(assetPath, false));\n\
         var rows = new System.Collections.Generic.List<string> {{ \"AV_DEPENDENCIES\" }};\n\
         foreach (var p in AssetDatabase.GetDependencies(assetPath, true)) {{\n\
           if (p == assetPath || !(p.StartsWith(\"Assets/\") || p.StartsWith(\"Packages/\"))) continue;\n\
           if (rows.Count > {MAX_UNITY_DEPENDENCIES}) {{ rows.Add(\"TRUNCATED\"); break; }}\n\
           rows.Add((directDeps.Contains(p) ? \"D|\" : \"T|\") + p);\n\
         }}\n\
         return string.Join(\"\\n\", rows.ToArray());"
    );
    let plan = unity_endpoint_plan(&state.db);
    let mut client = UnityMcpClient::new(plan.urls, 10000);
    let raw = client
        .csharp(&code)
        .await
        .map_err(|_| AppError::upstream("无法读取 Unity 依赖，请确认编辑器已连接"))?;
    let trimmed = raw.trim();
    if trimmed == "PROJECT_MISMATCH" {
        return Err(ApiError(AppError::conflict(
            "当前打开的 Unity 工程与所选工程不一致",
        )));
    }
    if trimmed == "ASSET_NOT_FOUND" {
        return Err(ApiError(AppError::not_found("Unity 工程中找不到该素材")));
    }
    let mut nodes_map: HashMap<String, bool> = HashMap::new();
    let mut truncated = false;
    for line in trimmed.lines() {
        if line == "AV_DEPENDENCIES" || line.is_empty() {
            continue;
        }
        if line == "TRUNCATED" {
            truncated = true;
            continue;
        }
        if let Some(rest) = line.strip_prefix("D|") {
            if is_dependency_path(rest) && rest != asset_path {
                nodes_map.insert(rest.to_string(), true);
            }
        } else if let Some(rest) = line.strip_prefix("T|") {
            if is_dependency_path(rest) && rest != asset_path {
                nodes_map.entry(rest.to_string()).or_insert(false);
            }
        }
    }
    let mut sorted: Vec<(String, bool)> = nodes_map.into_iter().collect();
    sorted.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    let nodes: Vec<Value> = sorted
        .into_iter()
        .take(MAX_UNITY_DEPENDENCIES)
        .map(|(p, direct)| json!({ "path": p, "kind": dependency_kind(&p), "direct": direct }))
        .collect();
    Ok(Json(json!({
        "projectPath": project_path,
        "assetPath": asset_path,
        "nodes": nodes,
        "truncated": truncated,
        "complete": !truncated,
        "evidence": "live-unity-assetdatabase",
    })))
}

async fn get_unity_dependents(
    State(state): State<AppState>,
    Query(q): Query<HashMap<String, String>>,
) -> ApiResult<Json<Value>> {
    let project_path = require_inventory_path(q.get("path").map(|s| s.as_str()))?;
    let asset_path = q
        .get("assetPath")
        .map(|s| s.trim().replace('\\', "/"))
        .filter(|s| is_dependency_path(s))
        .ok_or_else(|| AppError::invalid("素材路径必须在 Assets 或 Packages 中"))?;
    let b64 = base64_encode(asset_path.as_bytes());
    let guard = unity_project_guard(&project_path);
    let code = format!(
        "{guard}\n\
         var target = System.Text.Encoding.UTF8.GetString(System.Convert.FromBase64String(\"{b64}\"));\n\
         if (System.String.IsNullOrEmpty(AssetDatabase.AssetPathToGUID(target, AssetPathToGUIDOptions.OnlyExistingAssets))) return \"ASSET_NOT_FOUND\";\n\
         var cands = new System.Collections.Generic.List<string>();\n\
         foreach (var p in AssetDatabase.GetAllAssetPaths()) if ((p.StartsWith(\"Assets/\") || p.StartsWith(\"Packages/\")) && !AssetDatabase.IsValidFolder(p) && p.EndsWith(\".mat\", System.StringComparison.OrdinalIgnoreCase)) cands.Add(p);\n\
         cands.Sort(System.StringComparer.Ordinal);\n\
         var rows = new System.Collections.Generic.List<string> {{ \"AV_REVERSE_DEPENDENCIES\" }};\n\
         int examined = 0; int found = 0;\n\
         foreach (var c in cands) {{ if (examined >= {MAX_UNITY_REVERSE_CANDIDATES}) break; examined++; if (c == target) continue; if (System.Array.IndexOf(AssetDatabase.GetDependencies(c, false), target) >= 0) {{ found++; if (found <= {MAX_UNITY_DEPENDENCIES}) rows.Add(\"R|\" + c); }} }}\n\
         rows.Insert(1, \"COVERAGE|\" + examined + \"|\" + cands.Count + \"|\" + found);\n\
         if (examined < cands.Count || found > {MAX_UNITY_DEPENDENCIES}) rows.Add(\"TRUNCATED\");\n\
         return string.Join(\"\\n\", rows.ToArray());"
    );
    let plan = unity_endpoint_plan(&state.db);
    let mut client = UnityMcpClient::new(plan.urls, 15000);
    let raw = client
        .csharp(&code)
        .await
        .map_err(|_| AppError::upstream("Unity direct reference scan failed; usage is unknown."))?;
    let trimmed = raw.trim();
    if trimmed == "PROJECT_MISMATCH" {
        return Err(ApiError(AppError::conflict(
            "The open Unity project does not match the selected project.",
        )));
    }
    if trimmed == "ASSET_NOT_FOUND" {
        return Err(ApiError(AppError::not_found(
            "The selected asset was not found in Unity.",
        )));
    }
    let mut examined_assets = 0usize;
    let mut candidate_assets = 0usize;
    let mut truncated = false;
    let mut nodes = Vec::new();
    for line in trimmed.lines() {
        if let Some(rest) = line.strip_prefix("COVERAGE|") {
            let parts: Vec<&str> = rest.split('|').collect();
            examined_assets = parts.first().and_then(|s| s.parse().ok()).unwrap_or(0);
            candidate_assets = parts.get(1).and_then(|s| s.parse().ok()).unwrap_or(0);
        } else if line == "TRUNCATED" {
            truncated = true;
        } else if let Some(p) = line.strip_prefix("R|") {
            if is_dependency_path(p) {
                nodes.push(json!({ "path": p, "kind": dependency_kind(p), "direct": true }));
            }
        }
    }
    Ok(Json(json!({
        "projectPath": project_path,
        "assetPath": asset_path,
        "nodes": nodes,
        "examinedAssets": examined_assets,
        "candidateAssets": candidate_assets,
        "truncated": truncated,
        "complete": !truncated,
        "evidence": "live-unity-assetdatabase",
    })))
}

// ---------- workbench ----------

async fn post_workbench_scan(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> ApiResult<Response> {
    let item_id = parse_i64_loose(None, 0).max(
        body.get("itemId")
            .and_then(|v| v.as_i64())
            .unwrap_or(0),
    );
    let conn = state.db.conn()?;
    if item_id <= 0
        || conn
            .query_row("SELECT 1 FROM items WHERE id = ?1", [item_id], |r| r.get::<_, i64>(0))
            .optional()?
            .is_none()
    {
        return Err(ApiError(AppError::invalid("itemId 无效或条目不存在")));
    }
    if let Some((jid, st)) = conn
        .query_row(
            &format!(
                "SELECT id, state FROM jobs WHERE kind='structure' AND item_id=?1 \
                 AND state IN ({ACTIVE_JOB_STATES_SQL}) ORDER BY id DESC LIMIT 1"
            ),
            [item_id],
            |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)),
        )
        .optional()?
    {
        return Ok((
            StatusCode::ACCEPTED,
            Json(json!({ "jobId": jid, "itemId": item_id, "state": st, "reused": true })),
        )
            .into_response());
    }
    let refresh = body.get("refresh").and_then(|v| v.as_bool()).unwrap_or(false);
    let payload = json!({ "itemId": item_id, "refresh": refresh });
    conn.execute(
        "INSERT INTO jobs(kind, item_id, payload, state, priority, created_at) \
         VALUES ('structure', ?1, ?2, 'queued', 20, ?3)",
        params![item_id, payload.to_string(), now_iso()],
    )?;
    let job_id = conn.last_insert_rowid();
    Ok((
        StatusCode::ACCEPTED,
        Json(json!({ "jobId": job_id, "itemId": item_id, "state": "queued" })),
    )
        .into_response())
}

async fn post_workbench_scan_all(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> ApiResult<Response> {
    let only_missing = body
        .get("onlyMissing")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let conn = state.db.conn()?;
    if let Some(jid) = conn
        .query_row(
            &format!(
                "SELECT id FROM jobs WHERE kind='structure' AND item_id IS NULL \
                 AND json_extract(payload,'$.all')=1 AND state IN ({ACTIVE_JOB_STATES_SQL}) \
                 ORDER BY id DESC LIMIT 1"
            ),
            [],
            |r| r.get::<_, i64>(0),
        )
        .optional()?
    {
        return Ok((
            StatusCode::CONFLICT,
            Json(json!({ "error": { "code": "CONFLICT", "message": "已有批量结构分析作业在跑", "jobId": jid } })),
        )
            .into_response());
    }
    let payload = json!({ "all": true, "onlyMissing": only_missing });
    conn.execute(
        "INSERT INTO jobs(kind, item_id, payload, state, priority, created_at) \
         VALUES ('structure', NULL, ?1, 'queued', 15, ?2)",
        params![payload.to_string(), now_iso()],
    )?;
    let job_id = conn.last_insert_rowid();
    Ok((
        StatusCode::ACCEPTED,
        Json(json!({ "jobId": job_id, "onlyMissing": only_missing })),
    )
        .into_response())
}

async fn get_workbench_avatars(
    State(state): State<AppState>,
    Query(q): Query<HashMap<String, String>>,
) -> ApiResult<Json<Value>> {
    let item_id = q
        .get("itemId")
        .and_then(|s| s.parse::<i64>().ok())
        .filter(|&n| n > 0);
    let conn = state.db.conn()?;

    let mut map: HashMap<i64, (String, HashSet<i64>, HashSet<i64>, HashSet<i64>, HashSet<i64>)> =
        HashMap::new();
    {
        let mut s = conn.prepare("SELECT id, name FROM avatars ORDER BY sort, id")?;
        for (id, name) in s
            .query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))?
            .flatten()
        {
            map.insert(id, (name, HashSet::new(), HashSet::new(), HashSet::new(), HashSet::new()));
        }
    }

    let sql = if item_id.is_some() {
        "SELECT id, avatar_json, policy FROM asset_units WHERE item_id = ?1 LIMIT 2000"
    } else {
        "SELECT id, avatar_json, policy FROM asset_units LIMIT 2000"
    };
    let mut s = conn.prepare(sql)?;
    let rows: Vec<(i64, Option<String>, String)> = if let Some(iid) = item_id {
        s.query_map([iid], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .filter_map(|x| x.ok())
            .collect()
    } else {
        s.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .filter_map(|x| x.ok())
            .collect()
    };
    for (uid, av_json, policy) in rows {
        let av_val = safe_json(av_json.as_deref());
        if let Some(arr) = av_val.as_array() {
            for a in arr {
                let Some(aid) = a.get("avatarId").and_then(|v| v.as_i64()).filter(|&n| n > 0) else {
                    continue;
                };
                let level = a.get("level").and_then(|v| v.as_str()).unwrap_or("unknown");
                let entry = map.entry(aid).or_insert_with(|| {
                    let name = conn
                        .query_row("SELECT name FROM avatars WHERE id=?1", [aid], |r| r.get::<_, String>(0))
                        .unwrap_or_else(|_| format!("#{aid}"));
                    (name, HashSet::new(), HashSet::new(), HashSet::new(), HashSet::new())
                });
                match level {
                    "confirmed" => {
                        entry.1.insert(uid);
                    }
                    "probable" => {
                        entry.2.insert(uid);
                    }
                    _ => {
                        entry.3.insert(uid);
                    }
                }
                if policy == "mixed_unitypackage" {
                    entry.4.insert(uid);
                }
            }
        }
    }

    let mut out: Vec<(i64, String, usize, usize, usize, usize)> = map
        .into_iter()
        .map(|(id, (name, c, p, u, m))| (id, name, c.len(), p.len(), u.len(), m.len()))
        .collect();
    out.sort_by(|a, b| (b.2 + b.3).cmp(&(a.2 + a.3)).then_with(|| a.1.cmp(&b.1)));
    let json_list: Vec<Value> = out
        .into_iter()
        .map(|(id, name, c, p, u, m)| {
            json!({
                "avatar": { "id": id, "name": name },
                "counts": { "confirmed": c, "probable": p, "unknown": u, "mixed": m }
            })
        })
        .collect();
    Ok(Json(Value::Array(json_list)))
}

async fn get_workbench_units(
    State(state): State<AppState>,
    Query(q): Query<HashMap<String, String>>,
) -> ApiResult<Json<Value>> {
    let item_id = q.get("itemId").and_then(|s| s.parse::<i64>().ok()).filter(|&n| n > 0);
    let avatar_id = q.get("avatarId").and_then(|s| s.parse::<i64>().ok()).filter(|&n| n > 0);
    let policy = q.get("policy").map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
    let level = q.get("level").map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
    let item_status = q.get("itemStatus").map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
    let search_q = q.get("q").map(|s| s.trim().to_lowercase()).filter(|s| !s.is_empty());
    let limit = q
        .get("limit")
        .and_then(|s| s.parse::<i64>().ok())
        .unwrap_or(1000)
        .clamp(1, 2000);
    let offset = q
        .get("offset")
        .and_then(|s| s.parse::<i64>().ok())
        .unwrap_or(0)
        .max(0);

    let conn = state.db.conn()?;
    let mut clauses: Vec<String> = Vec::new();
    let mut params_v: Vec<rusqlite::types::Value> = Vec::new();
    if let Some(iid) = item_id {
        clauses.push("u.item_id = ?".to_string());
        params_v.push(rusqlite::types::Value::Integer(iid));
    }
    if let Some(pol) = policy {
        clauses.push("u.policy = ?".to_string());
        params_v.push(rusqlite::types::Value::Text(pol));
    }
    if let Some(ist) = item_status {
        clauses.push("i.status = ?".to_string());
        params_v.push(rusqlite::types::Value::Text(ist));
    }
    let where_sql = if clauses.is_empty() {
        String::new()
    } else {
        format!(" WHERE {}", clauses.join(" AND "))
    };
    params_v.push(rusqlite::types::Value::Integer(limit));
    params_v.push(rusqlite::types::Value::Integer(offset));

    let mut stmt = conn.prepare(&format!(
        "SELECT u.id, u.asset_id, u.item_id, u.rel_path, u.format, u.kind, u.name, u.size, \
                u.fingerprint, u.policy, u.importable, u.parse_state, u.parse_error, \
                u.avatar_json, u.evidence_json, u.updated_at, \
                i.title, i.status, i.cover_image_id, \
                (SELECT id FROM item_images im WHERE im.item_id = i.id ORDER BY im.position, im.id LIMIT 1), \
                a.path, a.kind, a.container, a.size, a.status \
         FROM asset_units u \
         JOIN assets a ON a.id = u.asset_id \
         LEFT JOIN items i ON i.id = u.item_id \
         {where_sql} ORDER BY u.id DESC LIMIT ? OFFSET ?"
    ))?;

    let mut out = Vec::new();
    let rows = stmt.query_map(rusqlite::params_from_iter(params_v.iter()), |r| {
        Ok((
            r.get::<_, i64>(0)?,
            r.get::<_, i64>(1)?,
            r.get::<_, Option<i64>>(2)?,
            r.get::<_, String>(3)?,
            r.get::<_, String>(4)?,
            r.get::<_, String>(5)?,
            r.get::<_, String>(6)?,
            r.get::<_, i64>(7)?,
            r.get::<_, Option<String>>(8)?,
            r.get::<_, String>(9)?,
            r.get::<_, i64>(10)?,
            r.get::<_, String>(11)?,
            r.get::<_, Option<String>>(12)?,
            r.get::<_, Option<String>>(13)?,
            r.get::<_, Option<String>>(14)?,
            r.get::<_, String>(15)?,
            r.get::<_, Option<String>>(16)?,
            r.get::<_, Option<String>>(17)?,
            r.get::<_, Option<i64>>(18)?,
            r.get::<_, Option<i64>>(19)?,
            r.get::<_, String>(20)?,
            r.get::<_, String>(21)?,
            r.get::<_, String>(22)?,
            r.get::<_, i64>(23)?,
            r.get::<_, String>(24)?,
        ))
    })?;
    for r in rows.flatten() {
        let avatars = safe_json_opt(&r.13);
        if let Some(aid) = avatar_id {
            let matched = avatars
                .as_array()
                .map(|arr| {
                    arr.iter().any(|a| {
                        a.get("avatarId").and_then(|v| v.as_i64()) == Some(aid)
                            && level
                                .as_deref()
                                .map(|lv| a.get("level").and_then(|v| v.as_str()) == Some(lv))
                                .unwrap_or(true)
                    })
                })
                .unwrap_or(false);
            if !matched {
                continue;
            }
        }
        if let Some(ref sq) = search_q {
            let hay = format!(
                "{} {} {}",
                r.6,
                r.3,
                r.16.as_deref().unwrap_or("")
            )
            .to_lowercase();
            if !hay.contains(sq.as_str()) {
                continue;
            }
        }
        let available = r.24 == "present";
        out.push(json!({
            "id": r.0,
            "assetId": r.1,
            "itemId": r.2,
            "relPath": r.3,
            "format": r.4,
            "kind": r.5,
            "name": r.6,
            "size": r.7,
            "fingerprint": r.8,
            "policy": r.9,
            "importable": r.10 != 0 && available,
            "mixed": r.9 == "mixed_unitypackage",
            "variantIds": [],
            "parseState": r.11,
            "parseError": r.12,
            "avatars": if avatars.is_array() { avatars } else { json!([]) },
            "evidence": safe_json_opt(&r.14),
            "item": r.2.map(|iid| json!({
                "id": iid,
                "title": r.16.unwrap_or_default(),
                "status": r.17,
            })),
            "coverImageId": r.18.or(r.19),
            "asset": {
                "id": r.1,
                "path": r.20,
                "kind": r.21,
                "container": r.22,
                "size": r.23,
                "status": r.24,
            },
            "available": available,
            "updatedAt": r.15,
        }));
    }
    Ok(Json(Value::Array(out)))
}

// ---------- import plans & runs ----------

fn get_plan_view(conn: &Connection, plan_id: i64) -> Option<Value> {
    let plan = conn
        .query_row(
            "SELECT p.id, p.item_id, p.project_path, p.policy, p.status, p.user_confirmed, \
                    p.precheck_json, p.risk_json, p.risk_state, p.created_at, p.version, i.title \
             FROM import_plans p LEFT JOIN items i ON i.id = p.item_id WHERE p.id = ?1",
            [plan_id],
            |r| {
                Ok((
                    json!({
                        "id": r.get::<_, i64>(0)?,
                        "item_id": r.get::<_, i64>(1)?,
                        "project_path": r.get::<_, String>(2)?,
                        "policy": r.get::<_, Option<String>>(3)?,
                        "status": r.get::<_, String>(4)?,
                        "user_confirmed": r.get::<_, i64>(5)?,
                        "precheck_json": r.get::<_, Option<String>>(6)?,
                        "risk_json": r.get::<_, Option<String>>(7)?,
                        "risk_state": r.get::<_, Option<String>>(8)?,
                        "created_at": r.get::<_, String>(9)?,
                        "version": r.get::<_, i64>(10)?,
                        "item_title": r.get::<_, Option<String>>(11)?,
                    }),
                    r.get::<_, Option<String>>(6)?,
                    r.get::<_, Option<String>>(7)?,
                    r.get::<_, Option<String>>(8)?,
                    r.get::<_, Option<String>>(11)?,
                ))
            },
        )
        .optional()
        .ok()??;

    let items: Vec<Value> = conn
        .prepare(
            "SELECT pi.id, pi.plan_id, pi.unit_id, pi.asset_id, pi.path, pi.policy, pi.fingerprint, \
                    pi.status, pi.error, au.rel_path, au.kind, au.name, au.parse_state, \
                    au.avatar_json, au.evidence_json, a.path, a.kind, a.container \
             FROM import_plan_items pi JOIN asset_units au ON au.id = pi.unit_id \
             JOIN assets a ON a.id = pi.asset_id WHERE pi.plan_id = ?1 ORDER BY pi.id",
        )
        .ok()
        .and_then(|mut s| {
            s.query_map([plan_id], |r| {
                Ok(json!({
                    "id": r.get::<_, i64>(0)?,
                    "plan_id": r.get::<_, i64>(1)?,
                    "unit_id": r.get::<_, i64>(2)?,
                    "asset_id": r.get::<_, i64>(3)?,
                    "path": r.get::<_, String>(4)?,
                    "policy": r.get::<_, Option<String>>(5)?,
                    "fingerprint": r.get::<_, Option<String>>(6)?,
                    "status": r.get::<_, String>(7)?,
                    "error": r.get::<_, Option<String>>(8)?,
                    "rel_path": r.get::<_, String>(9)?,
                    "unit_kind": r.get::<_, String>(10)?,
                    "unit_name": r.get::<_, String>(11)?,
                    "parse_state": r.get::<_, String>(12)?,
                    "avatar_json": r.get::<_, Option<String>>(13)?,
                    "evidence_json": r.get::<_, Option<String>>(14)?,
                    "asset_path": r.get::<_, String>(15)?,
                    "asset_kind": r.get::<_, String>(16)?,
                    "asset_container": r.get::<_, String>(17)?,
                }))
            })
            .ok()
            .map(|it| it.filter_map(|x| x.ok()).collect())
        })
        .unwrap_or_default();

    let latest_run = conn
        .query_row(
            "SELECT id, status, started_at, finished_at, summary_json, console_errors \
             FROM import_runs WHERE plan_id = ?1 ORDER BY id DESC LIMIT 1",
            [plan_id],
            |r| {
                let sum_raw: Option<String> = r.get(4)?;
                let ce_raw: Option<String> = r.get(5)?;
                Ok(json!({
                    "id": r.get::<_, i64>(0)?,
                    "status": r.get::<_, String>(1)?,
                    "started_at": r.get::<_, String>(2)?,
                    "finished_at": r.get::<_, Option<String>>(3)?,
                    "summary": safe_json_opt(&sum_raw),
                    "console_errors": safe_json_opt(&ce_raw),
                }))
            },
        )
        .optional()
        .ok()
        .flatten();

    let job_id: Option<i64> = conn
        .query_row(
            &format!(
                "SELECT id FROM jobs WHERE kind='import' AND json_extract(payload,'$.planId')=?1 \
                 AND state IN ({ACTIVE_JOB_STATES_SQL}) ORDER BY id DESC LIMIT 1"
            ),
            [plan_id],
            |r| r.get(0),
        )
        .optional()
        .ok()
        .flatten();

    let run_id = latest_run
        .as_ref()
        .and_then(|lr| lr.get("id").and_then(|v| v.as_i64()));

    Some(json!({
        "plan": plan.0,
        "items": items,
        "precheck": safe_json_opt(&plan.1),
        "jobId": job_id,
        "itemTitle": plan.4,
        "run_id": run_id,
        "latestRun": latest_run,
        "lastError": null,
        "risks": safe_json_opt(&plan.2),
        "risk_state": plan.3,
    }))
}

async fn list_import_plans(
    State(state): State<AppState>,
    Query(q): Query<HashMap<String, String>>,
) -> ApiResult<Json<Value>> {
    let limit = q
        .get("limit")
        .and_then(|s| s.parse::<i64>().ok())
        .unwrap_or(50)
        .clamp(1, 100);
    let item_id = q
        .get("itemId")
        .and_then(|s| s.parse::<i64>().ok())
        .filter(|&n| n > 0);
    let conn = state.db.conn()?;
    let ids: Vec<i64> = if let Some(iid) = item_id {
        let mut s = conn.prepare(
            "SELECT id FROM import_plans WHERE item_id = ?1 \
             AND status IN ('planned','ready','needs_confirmation','executing','executed','failed','blocked') \
             ORDER BY id DESC LIMIT ?2",
        )?;
        let out = s
            .query_map(params![iid, limit], |r| r.get(0))?
            .filter_map(|x| x.ok())
            .collect();
        out
    } else {
        let mut s = conn.prepare(
            "SELECT id FROM import_plans \
             WHERE status IN ('planned','ready','needs_confirmation','executing','executed','failed','blocked') \
             ORDER BY id DESC LIMIT ?1",
        )?;
        let out = s
            .query_map([limit], |r| r.get(0))?
            .filter_map(|x| x.ok())
            .collect();
        out
    };
    let plans: Vec<Value> = ids
        .iter()
        .filter_map(|&id| get_plan_view(&conn, id))
        .collect();
    Ok(Json(json!({ "total": plans.len(), "plans": plans })))
}

async fn create_import_plans(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> ApiResult<Response> {
    let obj = as_object(&body, "请求体必须是对象")?;
    let project_path = require_inventory_path(obj.get("projectPath").and_then(|v| v.as_str()))?;
    let raw_units = obj
        .get("unitIds")
        .and_then(|v| v.as_array())
        .ok_or_else(|| AppError::invalid("unitIds 必填"))?;
    let unit_ids: Vec<i64> = raw_units
        .iter()
        .filter_map(|v| v.as_i64())
        .filter(|&n| n > 0)
        .collect();
    if unit_ids.is_empty() {
        return Err(ApiError(AppError::invalid("请至少选择一个单元")));
    }

    let mut conn = state.db.conn()?;
    let tx = conn.transaction()?;
    let ph = unit_ids.iter().map(|_| "?").collect::<Vec<_>>().join(",");
    let pv: Vec<rusqlite::types::Value> = unit_ids
        .iter()
        .map(|&id| rusqlite::types::Value::Integer(id))
        .collect();
    let mut by_item: BTreeMap<i64, Vec<(i64, i64, String, String, Option<String>)>> = BTreeMap::new();
    {
        let mut s = tx.prepare(&format!(
            "SELECT u.id, u.asset_id, u.item_id, a.path, u.policy, u.fingerprint \
             FROM asset_units u JOIN assets a ON a.id = u.asset_id WHERE u.id IN ({ph})"
        ))?;
        for r in s
            .query_map(rusqlite::params_from_iter(pv.iter()), |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, i64>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, String>(4)?,
                    r.get::<_, Option<String>>(5)?,
                ))
            })?
            .flatten()
        {
            by_item.entry(r.2).or_default().push((r.0, r.1, r.3, r.4, r.5));
        }
    }
    if by_item.is_empty() {
        return Err(ApiError(AppError::invalid("所选单元不存在")));
    }
    let root_folder = obj.get("rootFolderName").and_then(|v| v.as_str());
    let mut created_ids = Vec::new();
    for (item_id, units) in by_item {
        let precheck = json!({
            "projectPath": project_path,
            "rootFolderName": root_folder,
            "unitCount": units.len(),
        });
        tx.execute(
            "INSERT INTO import_plans(item_id, project_path, status, user_confirmed, precheck_json, risk_state, created_at, version) \
             VALUES (?1, ?2, 'needs_confirmation', 0, ?3, 'unknown', ?4, 1)",
            params![item_id, project_path, precheck.to_string(), now_iso()],
        )?;
        let plan_id = tx.last_insert_rowid();
        for (uid, aid, path, pol, fp) in units {
            tx.execute(
                "INSERT INTO import_plan_items(plan_id, unit_id, asset_id, path, policy, fingerprint, status) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'pending')",
                params![plan_id, uid, aid, path, pol, fp],
            )?;
        }
        created_ids.push((item_id, plan_id));
    }
    if let Some(loadout_id) = body
        .pointer("/outfit/loadoutId")
        .and_then(|v| v.as_i64())
        .filter(|&n| n > 0)
    {
        let lv: i64 = tx
            .query_row(
                "SELECT version FROM loadouts WHERE id = ?1",
                [loadout_id],
                |r| r.get(0),
            )
            .optional()?
            .unwrap_or(1);
        let av = body
            .pointer("/outfit/avatarVersion")
            .and_then(|v| v.as_str());
        let at = now_iso();
        for (_, plan_id) in &created_ids {
            let _ = tx.execute(
                "INSERT OR IGNORE INTO loadout_import_plans(loadout_id, plan_id, loadout_version, avatar_version, created_at) \
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![loadout_id, plan_id, lv, av, at],
            );
        }
    }
    tx.commit()?;

    if created_ids.len() == 1 {
        let view = get_plan_view(&conn, created_ids[0].1).unwrap_or(Value::Null);
        Ok((StatusCode::CREATED, Json(view)).into_response())
    } else {
        let plans: Vec<Value> = created_ids
            .into_iter()
            .filter_map(|(iid, pid)| {
                let mut v = get_plan_view(&conn, pid)?;
                v["itemId"] = json!(iid);
                Some(v)
            })
            .collect();
        Ok((StatusCode::CREATED, Json(json!({ "plans": plans }))).into_response())
    }
}

async fn get_import_plan(
    State(state): State<AppState>,
    Path(id_str): Path<String>,
) -> ApiResult<Json<Value>> {
    let plan_id = parse_pos_i64_str(&id_str, "id")?;
    let conn = state.db.conn()?;
    get_plan_view(&conn, plan_id)
        .map(Json)
        .ok_or_else(|| ApiError(AppError::not_found("计划不存在")))
}

async fn confirm_import_plan(
    State(state): State<AppState>,
    Path(id_str): Path<String>,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    let plan_id = parse_pos_i64_str(&id_str, "id")?;
    let risk_ack = body.get("riskAck").and_then(|v| v.as_bool()).unwrap_or(false);
    let conn = state.db.conn()?;
    let row = conn
        .query_row(
            "SELECT status, user_confirmed, risk_state FROM import_plans WHERE id = ?1",
            [plan_id],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, Option<String>>(2)?,
                ))
            },
        )
        .optional()?
        .ok_or_else(|| AppError::not_found("计划不存在"))?;
    if row.0 == "blocked" || row.2.as_deref() == Some("blocked") {
        return Err(ApiError(AppError::new(
            "RISK_BLOCKED",
            "计划被风险规则阻断，不能确认执行",
            409,
        )));
    }
    if row.1 == 1 || !matches!(row.0.as_str(), "ready" | "needs_confirmation") {
        return Err(ApiError(AppError::new(
            "PLAN_NOT_CONFIRMABLE",
            "计划已确认、已开始或已结束，不能再次确认",
            409,
        )));
    }
    if matches!(row.2.as_deref(), Some("warning") | Some("unknown")) && !risk_ack {
        return Err(ApiError(AppError::new(
            "RISK_REQUIRES_ACK",
            "该计划存在待确认风险，需要 riskAck:true",
            409,
        )));
    }
    conn.execute(
        "UPDATE import_plans SET status = 'ready', user_confirmed = 1, version = version + 1 WHERE id = ?1",
        [plan_id],
    )?;
    get_plan_view(&conn, plan_id)
        .map(Json)
        .ok_or_else(|| ApiError(AppError::not_found("计划不存在")))
}

async fn execute_import_plan(
    State(state): State<AppState>,
    Path(id_str): Path<String>,
) -> ApiResult<Response> {
    let plan_id = parse_pos_i64_str(&id_str, "id")?;
    let conn = state.db.conn()?;
    let plan = conn
        .query_row(
            "SELECT item_id, status, user_confirmed FROM import_plans WHERE id = ?1",
            [plan_id],
            |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?, r.get::<_, i64>(2)?)),
        )
        .optional()?
        .ok_or_else(|| AppError::not_found("计划不存在"))?;
    if plan.2 != 1 {
        return Err(ApiError(AppError::conflict("请先确认导入计划")));
    }
    if let Some(jid) = conn
        .query_row(
            &format!(
                "SELECT id FROM jobs WHERE kind='import' AND json_extract(payload,'$.planId')=?1 \
                 AND state IN ({ACTIVE_JOB_STATES_SQL}) ORDER BY id DESC LIMIT 1"
            ),
            [plan_id],
            |r| r.get::<_, i64>(0),
        )
        .optional()?
    {
        return Ok((
            StatusCode::CONFLICT,
            Json(json!({ "error": { "code": "CONFLICT", "message": "该计划已有执行作业在跑", "jobId": jid } })),
        )
            .into_response());
    }
    let payload = json!({ "planId": plan_id });
    conn.execute(
        "INSERT INTO jobs(kind, item_id, payload, state, priority, created_at) \
         VALUES ('import', ?1, ?2, 'queued', 40, ?3)",
        params![plan.0, payload.to_string(), now_iso()],
    )?;
    let job_id = conn.last_insert_rowid();
    Ok((
        StatusCode::ACCEPTED,
        Json(json!({ "jobId": job_id, "planId": plan_id })),
    )
        .into_response())
}

fn get_run_view(conn: &Connection, run_id: i64) -> Option<Value> {
    let run = conn
        .query_row(
            "SELECT id, plan_id, project_id, project_path, status, started_at, finished_at, \
                    console_errors, summary_json, verification_scope, checked_count, expected_count \
             FROM import_runs WHERE id = ?1",
            [run_id],
            |r| {
                Ok(json!({
                    "id": r.get::<_, i64>(0)?,
                    "plan_id": r.get::<_, i64>(1)?,
                    "project_id": r.get::<_, Option<i64>>(2)?,
                    "project_path": r.get::<_, Option<String>>(3)?,
                    "status": r.get::<_, String>(4)?,
                    "started_at": r.get::<_, String>(5)?,
                    "finished_at": r.get::<_, Option<String>>(6)?,
                    "console_errors": r.get::<_, Option<String>>(7)?,
                    "summary_json": r.get::<_, Option<String>>(8)?,
                    "verification_scope": r.get::<_, Option<String>>(9)?,
                    "checked_count": r.get::<_, i64>(10)?,
                    "expected_count": r.get::<_, i64>(11)?,
                }))
            },
        )
        .optional()
        .ok()??;
    let items: Vec<Value> = conn
        .prepare(
            "SELECT id, run_id, plan_item_id, unit_id, status, started_at, finished_at, error, detail_json \
             FROM import_run_items WHERE run_id = ?1 ORDER BY id",
        )
        .ok()
        .and_then(|mut s| {
            s.query_map([run_id], |r| {
                Ok(json!({
                    "id": r.get::<_, i64>(0)?,
                    "run_id": r.get::<_, i64>(1)?,
                    "plan_item_id": r.get::<_, i64>(2)?,
                    "unit_id": r.get::<_, i64>(3)?,
                    "status": r.get::<_, String>(4)?,
                    "started_at": r.get::<_, Option<String>>(5)?,
                    "finished_at": r.get::<_, Option<String>>(6)?,
                    "error": r.get::<_, Option<String>>(7)?,
                    "detail_json": r.get::<_, Option<String>>(8)?,
                }))
            })
            .ok()
            .map(|it| it.filter_map(|x| x.ok()).collect())
        })
        .unwrap_or_default();
    Some(json!({ "run": run, "items": items }))
}

async fn list_import_runs(
    State(state): State<AppState>,
    Query(q): Query<HashMap<String, String>>,
) -> ApiResult<Json<Value>> {
    let limit = q
        .get("limit")
        .and_then(|s| s.parse::<i64>().ok())
        .unwrap_or(20)
        .clamp(1, 100);
    let offset = q
        .get("offset")
        .and_then(|s| s.parse::<i64>().ok())
        .unwrap_or(0)
        .max(0);
    let conn = state.db.conn()?;
    let total: i64 = conn.query_row("SELECT COUNT(*) FROM import_runs", [], |r| r.get(0))?;
    let mut stmt = conn.prepare(
        "SELECT id, plan_id, project_id, project_path, status, started_at, finished_at, \
                console_errors, summary_json, verification_scope, checked_count, expected_count \
         FROM import_runs ORDER BY id DESC LIMIT ?1 OFFSET ?2",
    )?;
    let runs: Vec<Value> = stmt
        .query_map(params![limit, offset], |r| {
            Ok(json!({
                "id": r.get::<_, i64>(0)?,
                "plan_id": r.get::<_, i64>(1)?,
                "project_id": r.get::<_, Option<i64>>(2)?,
                "project_path": r.get::<_, Option<String>>(3)?,
                "status": r.get::<_, String>(4)?,
                "started_at": r.get::<_, String>(5)?,
                "finished_at": r.get::<_, Option<String>>(6)?,
                "console_errors": r.get::<_, Option<String>>(7)?,
                "summary_json": r.get::<_, Option<String>>(8)?,
                "verification_scope": r.get::<_, Option<String>>(9)?,
                "checked_count": r.get::<_, i64>(10)?,
                "expected_count": r.get::<_, i64>(11)?,
            }))
        })?
        .filter_map(|x| x.ok())
        .collect();
    Ok(Json(json!({
        "runs": runs,
        "total": total,
        "limit": limit,
        "offset": offset,
    })))
}

async fn get_import_run(
    State(state): State<AppState>,
    Path(id_str): Path<String>,
) -> ApiResult<Json<Value>> {
    let run_id = parse_pos_i64_str(&id_str, "id")?;
    let conn = state.db.conn()?;
    get_run_view(&conn, run_id)
        .map(Json)
        .ok_or_else(|| ApiError(AppError::not_found("执行记录不存在")))
}

async fn post_retry_folder_rename(
    State(state): State<AppState>,
    Path(id_str): Path<String>,
) -> ApiResult<Json<Value>> {
    let run_id = parse_pos_i64_str(&id_str, "id")?;
    let conn = state.db.conn()?;
    let view = get_run_view(&conn, run_id)
        .ok_or_else(|| AppError::not_found("执行记录不存在"))?;
    let retry_name = view.get("retryFolderName").and_then(|v| v.as_str());
    if retry_name.is_none() {
        return Err(ApiError(AppError::conflict("这次导入没有待补做的目录改名")));
    }
    Ok(Json(view))
}

async fn post_import_run_locate(
    State(state): State<AppState>,
    Path(id_str): Path<String>,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    let run_id = parse_pos_i64_str(&id_str, "id")?;
    let guid = body.get("guid").and_then(|v| v.as_str()).unwrap_or("");
    if !is_guid32(guid) {
        return Err(ApiError(AppError::invalid("素材 GUID 无效")));
    }
    let project_path = {
        let conn = state.db.conn()?;
        let view = get_run_view(&conn, run_id)
            .ok_or_else(|| AppError::not_found("这次导入没有记录该素材的位置"))?;
        let recorded = view
            .get("items")
            .and_then(|v| v.as_array())
            .map(|items| {
                items.iter().any(|it| {
                    let dj = safe_json(it.get("detail_json").and_then(|v| v.as_str()));
                    dj.get("locations")
                        .and_then(|l| l.as_array())
                        .map(|locs| {
                            locs.iter().any(|l| {
                                l.get("guid")
                                    .and_then(|g| g.as_str())
                                    .map(|g| g.eq_ignore_ascii_case(guid))
                                    .unwrap_or(false)
                            })
                        })
                        .unwrap_or(false)
                })
            })
            .unwrap_or(false);
        if !recorded {
            return Err(ApiError(AppError::not_found("这次导入没有记录该素材的位置")));
        }
        view.pointer("/run/project_path")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string()
    };
    Ok(Json(locate_unity_guid(&state, &project_path, guid).await?))
}

async fn post_import_run_location_status(
    State(state): State<AppState>,
    Path(id_str): Path<String>,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    let run_id = parse_pos_i64_str(&id_str, "id")?;
    let unit_id_str = body
        .get("unitId")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
        .ok_or_else(|| AppError::invalid("导入单元无效"))?;
    let (project_path, locs) = {
        let conn = state.db.conn()?;
        let view = get_run_view(&conn, run_id)
            .ok_or_else(|| AppError::not_found("导入单元不存在"))?;
        let unit = view
            .get("items")
            .and_then(|v| v.as_array())
            .and_then(|arr| {
                arr.iter().find(|it| {
                    it.get("unit_id")
                        .and_then(|u| u.as_i64())
                        .map(|n| n.to_string())
                        .as_deref()
                        == Some(unit_id_str)
                })
            })
            .ok_or_else(|| AppError::not_found("导入单元不存在"))?;
        let dj = safe_json(unit.get("detail_json").and_then(|v| v.as_str()));
        let locations: Vec<Value> = dj
            .get("locations")
            .and_then(|l| l.as_array())
            .map(|arr| {
                arr.iter()
                    .filter(|e| {
                        e.get("path").and_then(|p| p.as_str()).is_some()
                            && e.get("guid")
                                .and_then(|g| g.as_str())
                                .map(is_guid32)
                                .unwrap_or(false)
                    })
                    .take(12)
                    .cloned()
                    .collect()
            })
            .unwrap_or_default();
        let proj = view
            .pointer("/run/project_path")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        (proj, locations)
    };
    let checked = check_unity_locations(&state, &project_path, &locs).await?;
    Ok(Json(json!({ "locations": checked })))
}

async fn post_import_run_cancel(
    State(state): State<AppState>,
    Path(id_str): Path<String>,
) -> ApiResult<Json<Value>> {
    let run_id = parse_pos_i64_str(&id_str, "id")?;
    let conn = state.db.conn()?;
    let exists: Option<i64> = conn
        .query_row("SELECT id FROM import_runs WHERE id = ?1", [run_id], |r| r.get(0))
        .optional()?;
    if exists.is_none() {
        return Err(ApiError(AppError::not_found("执行记录不存在")));
    }
    conn.execute(
        "UPDATE import_runs SET status = 'cancelled', finished_at = ?1 WHERE id = ?2 AND status IN ('queued','running')",
        params![now_iso(), run_id],
    )?;
    conn.execute(
        "UPDATE import_run_items SET status = 'cancelled', finished_at = ?1 WHERE run_id = ?2 AND status IN ('pending','running')",
        params![now_iso(), run_id],
    )?;
    Ok(Json(
        get_run_view(&conn, run_id).unwrap_or_else(|| json!({ "cancelled": true })),
    ))
}

// ---------- staging ----------

async fn get_staging(
    State(state): State<AppState>,
    Query(q): Query<HashMap<String, String>>,
) -> ApiResult<Json<Value>> {
    let st_filter = q.get("state").map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
    let run_id = q.get("runId").and_then(|s| s.parse::<i64>().ok()).filter(|&n| n > 0);
    let plan_id = q.get("planId").and_then(|s| s.parse::<i64>().ok()).filter(|&n| n > 0);
    let limit = q
        .get("limit")
        .and_then(|s| s.parse::<i64>().ok())
        .unwrap_or(500)
        .clamp(1, 2000);

    let conn = state.db.conn()?;
    let mut clauses = Vec::new();
    let mut pv: Vec<rusqlite::types::Value> = Vec::new();
    if let Some(s) = st_filter {
        clauses.push("state = ?".to_string());
        pv.push(rusqlite::types::Value::Text(s));
    }
    if let Some(r) = run_id {
        clauses.push("run_id = ?".to_string());
        pv.push(rusqlite::types::Value::Integer(r));
    }
    if let Some(p) = plan_id {
        clauses.push("plan_id = ?".to_string());
        pv.push(rusqlite::types::Value::Integer(p));
    }
    let where_sql = if clauses.is_empty() {
        String::new()
    } else {
        format!(" WHERE {}", clauses.join(" AND "))
    };
    pv.push(rusqlite::types::Value::Integer(limit));
    let mut stmt = conn.prepare(&format!(
        "SELECT id, path_norm, path, size, plan_id, run_id, job_id, state, created_at, last_used_at, cleanup_error, cleanup_attempts \
         FROM staging_files{where_sql} ORDER BY id DESC LIMIT ?"
    ))?;
    let files: Vec<Value> = stmt
        .query_map(rusqlite::params_from_iter(pv.iter()), |r| {
            Ok(json!({
                "id": r.get::<_, i64>(0)?,
                "path_norm": r.get::<_, String>(1)?,
                "path": r.get::<_, String>(2)?,
                "size": r.get::<_, i64>(3)?,
                "plan_id": r.get::<_, Option<i64>>(4)?,
                "run_id": r.get::<_, Option<i64>>(5)?,
                "job_id": r.get::<_, Option<i64>>(6)?,
                "state": r.get::<_, String>(7)?,
                "created_at": r.get::<_, String>(8)?,
                "last_used_at": r.get::<_, String>(9)?,
                "cleanup_error": r.get::<_, Option<String>>(10)?,
                "cleanup_attempts": r.get::<_, i64>(11)?,
            }))
        })?
        .filter_map(|x| x.ok())
        .collect();
    Ok(Json(json!({
        "stagingDir": state.staging_dir().to_string_lossy(),
        "files": files,
    })))
}

async fn post_staging_cleanup(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    let older_than_days = body
        .get("olderThanDays")
        .and_then(|v| v.as_f64())
        .unwrap_or(7.0)
        .max(0.0);
    let dry_run = body
        .get("dryRun")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let cutoff = chrono::Utc::now() - chrono::Duration::seconds((older_than_days * 86400.0) as i64);
    let cutoff_iso = cutoff.to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    let staging_dir = state.staging_dir().to_string_lossy().to_string();

    let conn = state.db.conn()?;
    let mut stmt = conn.prepare(
        "SELECT id, path, size, last_used_at FROM staging_files \
         WHERE state <> 'in_use' AND last_used_at <= ?1",
    )?;
    let candidates: Vec<(i64, String, i64, String)> = stmt
        .query_map([&cutoff_iso], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
        .filter_map(|x| x.ok())
        .collect();
    drop(stmt);

    let mut removed = 0usize;
    let mut freed_bytes = 0i64;
    let mut errors = Vec::new();
    for (id, path, size, _) in &candidates {
        if !pathnorm::is_sub_path(&staging_dir, path) {
            continue;
        }
        if dry_run {
            removed += 1;
            freed_bytes += *size;
            continue;
        }
        let fs_path = FsPath::new(path);
        let del_ok = if fs_path.exists() {
            std::fs::remove_file(fs_path)
                .map(|_| true)
                .unwrap_or_else(|e| {
                    errors.push(json!({ "id": id, "path": path, "error": e.to_string() }));
                    false
                })
        } else {
            true
        };
        if del_ok {
            let _ = conn.execute("DELETE FROM staging_files WHERE id = ?1", [id]);
            removed += 1;
            freed_bytes += *size;
        } else {
            let _ = conn.execute(
                "UPDATE staging_files SET cleanup_attempts = cleanup_attempts + 1 WHERE id = ?1",
                [id],
            );
        }
    }

    Ok(Json(json!({
        "dryRun": dry_run,
        "olderThanDays": older_than_days,
        "candidates": candidates.len(),
        "removed": removed,
        "freedBytes": freed_bytes,
        "errors": errors,
    })))
}

// ---------- Modding Mode Tier-1 Unity MCP Endpoints ----------

async fn query_unity_selected_folder(state: &AppState) -> Result<(String, String, bool), AppError> {
    let plan = unity_endpoint_plan(&state.db);
    let mut client = UnityMcpClient::new(plan.urls, 6000);
    if client.connect().await.is_err() {
        return Err(AppError::new(
            "UPSTREAM_ERROR",
            "连不上 Unity。请打开编辑器并确认 Unity MCP 已连接。",
            503,
        ));
    }
    let code = concat!(
        "var dataPath = UnityEngine.Application.dataPath.Replace((char)92, '/');\n",
        "var root = dataPath.Substring(0, dataPath.LastIndexOf('/'));\n",
        "string folder = \"Assets\";\n",
        "bool hasSel = false;\n",
        "var guids = UnityEditor.Selection.assetGUIDs;\n",
        "if (guids != null && guids.Length > 0) {\n",
        "  foreach (var g in guids) {\n",
        "    var p = UnityEditor.AssetDatabase.GUIDToAssetPath(g);\n",
        "    if (string.IsNullOrEmpty(p)) continue;\n",
        "    p = p.Replace((char)92, '/');\n",
        "    if (!p.StartsWith(\"Assets\", System.StringComparison.Ordinal)) continue;\n",
        "    if (UnityEditor.AssetDatabase.IsValidFolder(p)) { folder = p; hasSel = true; break; }\n",
        "    var idx = p.LastIndexOf('/');\n",
        "    if (idx > 0) { folder = p.Substring(0, idx); hasSel = true; break; }\n",
        "  }\n",
        "}\n",
        "return \"AV_FOLDER|\" + (hasSel ? \"1\" : \"0\") + \"|\" + System.Convert.ToBase64String(System.Text.Encoding.UTF8.GetBytes(root)) + \"|\" + System.Convert.ToBase64String(System.Text.Encoding.UTF8.GetBytes(folder));"
    );
    let raw = client
        .csharp(code)
        .await
        .map_err(|_| AppError::new("UPSTREAM_ERROR", "读取 Unity 选中目录失败。", 502))?;
    let parts: Vec<&str> = raw.trim().splitn(4, '|').collect();
    if parts.len() != 4 || parts[0] != "AV_FOLDER" {
        return Err(AppError::new("UPSTREAM_ERROR", "无法解析 Unity 选中目录响应。", 502));
    }
    let has_sel = parts[1] == "1";
    let root = base64_decode_utf8(parts[2]).ok_or_else(|| AppError::internal("decode project root"))?;
    let folder = base64_decode_utf8(parts[3]).ok_or_else(|| AppError::internal("decode folder"))?;
    Ok((root, folder, has_sel))
}

fn validate_unity_assets_folder(folder: &str) -> Result<String, AppError> {
    let norm = folder.trim().replace('\\', "/");
    let trimmed = norm.trim_end_matches('/');
    if trimmed != "Assets" && !trimmed.starts_with("Assets/") {
        return Err(AppError::invalid("目标目录必须位于 Unity 的 Assets/ 下"));
    }
    if trimmed.split('/').any(|s| s == "." || s == ".." || s.contains('\0')) {
        return Err(AppError::invalid("目标目录路径非法"));
    }
    Ok(trimmed.to_string())
}

fn pick_unique_dest(dir: &FsPath, file_name: &str, overwrite: bool) -> std::path::PathBuf {
    let safe = av_core::pathnorm::sanitize_file_name(file_name);
    let initial = dir.join(&safe);
    if overwrite || !initial.exists() {
        return initial;
    }
    let stem = FsPath::new(&safe)
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| safe.clone());
    let ext = FsPath::new(&safe)
        .extension()
        .map(|s| format!(".{}", s.to_string_lossy()))
        .unwrap_or_default();
    for idx in 1..=99 {
        let cand = dir.join(format!("{stem} ({idx}){ext}"));
        if !cand.exists() {
            return cand;
        }
    }
    dir.join(format!("{stem}_{}{ext}", chrono::Utc::now().timestamp()))
}

async fn get_unity_selected_folder(State(state): State<AppState>) -> ApiResult<Json<Value>> {
    let (project_path, folder, has_selection) = query_unity_selected_folder(&state).await?;
    Ok(Json(json!({
        "ok": true,
        "projectPath": project_path,
        "folder": folder,
        "hasSelection": has_selection,
    })))
}

async fn post_unity_send_files(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    let asset_id = parse_pos_i64_val(body.get("assetId"), "资产编号")?;
    let overwrite = body.get("overwrite").and_then(|v| v.as_bool()).unwrap_or(false);
    let nested_opt = body
        .get("nested")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let requested_entries: Vec<String> = body
        .get("entries")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().map(|s| s.trim().to_string()))
                .filter(|s| !s.is_empty())
                .collect()
        })
        .unwrap_or_default();
    let explicit_folder = body
        .get("targetFolder")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    let (project_root, sel_folder, _has_sel) = query_unity_selected_folder(&state).await?;
    let target_folder = match explicit_folder {
        Some(f) => validate_unity_assets_folder(&f)?,
        None => validate_unity_assets_folder(&sel_folder)?,
    };

    let (asset_path, container) = {
        let conn = state.db.conn()?;
        let row: Option<(String, String, String)> = conn
            .query_row(
                "SELECT path, container, status FROM assets WHERE id = ?1",
                [asset_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?;
        let Some((p, c, st)) = row else {
            return Err(ApiError(AppError::not_found("本地资产不存在")));
        };
        if st != "present" || !FsPath::new(&p).is_file() {
            return Err(ApiError(AppError::not_found("本地源文件不存在或已缺失")));
        }
        (p, c)
    };

    let target_dir_fs = {
        let mut p = std::path::PathBuf::from(&project_root);
        for seg in target_folder.split('/') {
            p.push(seg);
        }
        p
    };
    let target_folder_clone = target_folder.clone();
    let project_assets_root = std::path::PathBuf::from(&project_root).join("Assets");
    let written_paths: Vec<String> = tokio::task::spawn_blocking(move || -> Result<Vec<String>, AppError> {
        let assets_canon = std::fs::canonicalize(&project_assets_root)
            .map_err(|e| AppError::invalid(format!("Unity 工程 Assets 目录不可用：{e}")))?;
        std::fs::create_dir_all(&target_dir_fs)?;
        let target_canon = std::fs::canonicalize(&target_dir_fs)
            .map_err(|e| AppError::invalid(format!("目标目录不可访问：{e}")))?;
        if !target_canon.starts_with(&assets_canon) {
            return Err(AppError::invalid("目标目录解析后超出 Unity 工程 Assets 目录范围，已拦截"));
        }
        let mut out_asset_paths: Vec<String> = Vec::new();
        let src_path = FsPath::new(&asset_path);

        if av_core::archive::is_archive_container(&container) {
            if requested_entries.is_empty() {
                return Err(AppError::invalid("请先勾选要发送到 Unity 的包内文件"));
            }
            if let Some(nested) = nested_opt {
                let td = tempfile::tempdir().map_err(|e| AppError::internal(e.to_string()))?;
                let nested_ext = FsPath::new(&nested)
                    .extension()
                    .and_then(|s| s.to_str())
                    .map(|s| s.to_ascii_lowercase())
                    .filter(|e| matches!(e.as_str(), "zip" | "rar" | "7z"))
                    .unwrap_or_else(|| "zip".to_string());
                let nested_tmp = td.path().join(format!("nested.{nested_ext}"));
                av_core::archive::extract_archive_entry_to_file(
                    src_path,
                    &nested,
                    &nested_tmp,
                    512 * 1024 * 1024,
                )?;
                for entry in requested_entries.iter().take(100) {
                    let leaf = FsPath::new(entry)
                        .file_name()
                        .map(|s| s.to_string_lossy().to_string())
                        .unwrap_or_else(|| "file.bin".to_string());
                    let dest = pick_unique_dest(&target_dir_fs, &leaf, overwrite);
                    av_core::archive::extract_archive_entry_to_file(
                        &nested_tmp,
                        entry,
                        &dest,
                        256 * 1024 * 1024,
                    )?;
                    let final_name = dest.file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or(leaf);
                    out_asset_paths.push(format!("{target_folder_clone}/{final_name}"));
                }
            } else {
                for entry in requested_entries.iter().take(100) {
                    let leaf = FsPath::new(entry)
                        .file_name()
                        .map(|s| s.to_string_lossy().to_string())
                        .unwrap_or_else(|| "file.bin".to_string());
                    let dest = pick_unique_dest(&target_dir_fs, &leaf, overwrite);
                    av_core::archive::extract_archive_entry_to_file(
                        src_path,
                        entry,
                        &dest,
                        256 * 1024 * 1024,
                    )?;
                    let final_name = dest.file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or(leaf);
                    out_asset_paths.push(format!("{target_folder_clone}/{final_name}"));
                }
            }
        } else {
            let leaf = src_path
                .file_name()
                .map(|s| s.to_string_lossy().to_string())
                .unwrap_or_else(|| "file.bin".to_string());
            let dest = pick_unique_dest(&target_dir_fs, &leaf, overwrite);
            std::fs::copy(src_path, &dest)?;
            let final_name = dest.file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or(leaf);
            out_asset_paths.push(format!("{target_folder_clone}/{final_name}"));
        }
        Ok(out_asset_paths)
    })
    .await
    .map_err(|e| AppError::internal(e.to_string()))??;

    // Refresh Unity AssetDatabase and ping the first dropped file!
    if let Some(first_path) = written_paths.first() {
        let plan = unity_endpoint_plan(&state.db);
        let mut client = UnityMcpClient::new(plan.urls, 15_000);
        if client.connect().await.is_ok() {
            let b64 = base64_encode(first_path.as_bytes());
            let code = format!(
                concat!(
                    "UnityEditor.AssetDatabase.Refresh(UnityEditor.ImportAssetOptions.ForceSynchronousImport);\n",
                    "var targetPath = System.Text.Encoding.UTF8.GetString(System.Convert.FromBase64String(\"{}\"));\n",
                    "var loaded = UnityEditor.AssetDatabase.LoadMainAssetAtPath(targetPath);\n",
                    "if (loaded != null) {{\n",
                    "  UnityEditor.EditorUtility.FocusProjectWindow();\n",
                    "  UnityEditor.Selection.activeObject = loaded;\n",
                    "  UnityEditor.EditorGUIUtility.PingObject(loaded);\n",
                    "}}\n",
                    "return loaded != null ? \"OK\" : \"REFRESHED\";"
                ),
                b64
            );
            let _ = client.csharp(&code).await;
        }
    }

    Ok(Json(json!({
        "ok": true,
        "targetFolder": target_folder,
        "count": written_paths.len(),
        "assetPaths": written_paths,
    })))
}

async fn ping_unity_asset_path(state: &AppState, asset_path: &str) -> Result<String, AppError> {
    if !is_valid_project_asset_path(asset_path) {
        return Err(AppError::invalid("无效的 Unity 资产路径"));
    }
    let plan = unity_endpoint_plan(&state.db);
    let mut client = UnityMcpClient::new(plan.urls, 6000);
    if client.connect().await.is_err() {
        return Err(AppError::new(
            "UPSTREAM_ERROR",
            "连不上 Unity。请打开编辑器并确认 Unity MCP 已连接。",
            503,
        ));
    }
    let b64 = base64_encode(asset_path.as_bytes());
    let code = format!(
        concat!(
            "var targetPath = System.Text.Encoding.UTF8.GetString(System.Convert.FromBase64String(\"{}\"));\n",
            "var loaded = UnityEditor.AssetDatabase.LoadMainAssetAtPath(targetPath);\n",
            "if (loaded == null) return \"NOT_FOUND\";\n",
            "UnityEditor.EditorUtility.FocusProjectWindow();\n",
            "UnityEditor.Selection.activeObject = loaded;\n",
            "UnityEditor.EditorGUIUtility.PingObject(loaded);\n",
            "return \"OK\";"
        ),
        b64
    );
    let res = client
        .csharp(&code)
        .await
        .map_err(|_| AppError::new("UPSTREAM_ERROR", "在 Unity 中定位资产失败。", 502))?;
    if res.trim() != "OK" {
        return Err(AppError::not_found(format!("当前 Unity 工程中未找到：{asset_path}")));
    }
    Ok(asset_path.to_string())
}

async fn post_unity_ping(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    if let Some(ap) = body
        .get("assetPath")
        .and_then(|v| v.as_str())
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
    {
        let pinged = ping_unity_asset_path(&state, ap).await?;
        return Ok(Json(json!({ "ok": true, "pingedPath": pinged })));
    }

    let item_id = parse_pos_i64_val(body.get("itemId"), "素材编号")?;
    let (project_root, _folder, _has_sel) = query_unity_selected_folder(&state).await?;

    // Collect candidate GUIDs (preferring .prefab first) & archive basenames from DB
    let (candidate_guids, candidate_stems) = {
        let conn = state.db.conn()?;
        let mut guids: Vec<String> = Vec::new();
        let mut seen = HashSet::new();
        for f in list_all_inventory_files(&conn, &project_root, item_id) {
            if let Some(g) = f.get("guid").and_then(|v| v.as_str()) {
                let gl = g.to_ascii_lowercase();
                if is_guid32(&gl) && seen.insert(gl.clone()) {
                    guids.push(gl);
                }
            }
        }
        if let Ok(mut stmt) = conn.prepare(
            "SELECT u.guid, u.asset_path FROM unitypackage_assets u \
             JOIN assets a ON a.id = u.asset_id \
             WHERE a.item_id = ?1 AND a.status <> 'trashed' \
             ORDER BY (LOWER(u.asset_path) LIKE '%.prefab') DESC, (LOWER(u.asset_path) LIKE '%.mat') DESC, u.id ASC LIMIT 120",
        ) {
            let rows = stmt.query_map([item_id], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)));
            if let Ok(iter) = rows {
                for (g, _) in iter.flatten() {
                    let gl = g.to_ascii_lowercase();
                    if is_guid32(&gl) && seen.insert(gl.clone()) {
                        guids.push(gl);
                    }
                }
            }
        }
        let mut stems: Vec<String> = Vec::new();
        let mut stem_seen = HashSet::new();
        if let Ok(mut stmt) = conn.prepare(
            "SELECT e.entry_path FROM archive_entries e \
             JOIN assets a ON a.id = e.asset_id \
             WHERE a.item_id = ?1 AND a.status <> 'trashed' AND e.is_dir = 0 LIMIT 40",
        ) {
            if let Ok(iter) = stmt.query_map([item_id], |r| r.get::<_, String>(0)) {
                for ep in iter.flatten() {
                    let leaf = ep.replace('\\', "/");
                    let name = leaf.rsplit('/').next().unwrap_or("").trim();
                    if !name.is_empty() && stem_seen.insert(name.to_lowercase()) {
                        stems.push(name.to_string());
                    }
                }
            }
        }
        (guids, stems)
    };

    let plan = unity_endpoint_plan(&state.db);
    let mut client = UnityMcpClient::new(plan.urls, 8000);
    if client.connect().await.is_err() {
        return Err(ApiError(AppError::new(
            "UPSTREAM_ERROR",
            "连不上 Unity。请打开编辑器并确认 Unity MCP 已连接。",
            503,
        )));
    }

    let guids_csv = candidate_guids.iter().take(120).cloned().collect::<Vec<_>>().join(",");
    let stems_b64 = candidate_stems
        .iter()
        .take(20)
        .map(|s| base64_encode(s.as_bytes()))
        .collect::<Vec<_>>()
        .join(",");

    let code = format!(
        concat!(
            "string foundPath = null;\n",
            "var guidCsv = \"{}\";\n",
            "if (!string.IsNullOrEmpty(guidCsv)) {{\n",
            "  foreach (var g in guidCsv.Split(',')) {{\n",
            "    if (string.IsNullOrEmpty(g)) continue;\n",
            "    var p = UnityEditor.AssetDatabase.GUIDToAssetPath(g);\n",
            "    if (!string.IsNullOrEmpty(p) && p.StartsWith(\"Assets/\", System.StringComparison.Ordinal)) {{\n",
            "      var obj = UnityEditor.AssetDatabase.LoadMainAssetAtPath(p);\n",
            "      if (obj != null) {{ foundPath = p; break; }}\n",
            "    }}\n",
            "  }}\n",
            "}}\n",
            "if (foundPath == null) {{\n",
            "  var namesCsv = \"{}\";\n",
            "  if (!string.IsNullOrEmpty(namesCsv)) {{\n",
            "    foreach (var b64 in namesCsv.Split(',')) {{\n",
            "      if (string.IsNullOrEmpty(b64)) continue;\n",
            "      var fileName = System.Text.Encoding.UTF8.GetString(System.Convert.FromBase64String(b64));\n",
            "      var stem = System.IO.Path.GetFileNameWithoutExtension(fileName);\n",
            "      if (string.IsNullOrEmpty(stem)) continue;\n",
            "      var hits = UnityEditor.AssetDatabase.FindAssets(stem, new string[] {{ \"Assets\" }});\n",
            "      foreach (var hg in hits) {{\n",
            "        var hp = UnityEditor.AssetDatabase.GUIDToAssetPath(hg);\n",
            "        if (string.IsNullOrEmpty(hp)) continue;\n",
            "        var leaf = System.IO.Path.GetFileName(hp);\n",
            "        if (string.Equals(leaf, fileName, System.StringComparison.OrdinalIgnoreCase)) {{\n",
            "          foundPath = hp;\n",
            "          break;\n",
            "        }}\n",
            "      }}\n",
            "      if (foundPath != null) break;\n",
            "    }}\n",
            "  }}\n",
            "}}\n",
            "if (foundPath == null) return \"NOT_FOUND\";\n",
            "var target = UnityEditor.AssetDatabase.LoadMainAssetAtPath(foundPath);\n",
            "if (target != null) {{\n",
            "  UnityEditor.EditorUtility.FocusProjectWindow();\n",
            "  UnityEditor.Selection.activeObject = target;\n",
            "  UnityEditor.EditorGUIUtility.PingObject(target);\n",
            "}}\n",
            "return \"OK|\" + System.Convert.ToBase64String(System.Text.Encoding.UTF8.GetBytes(foundPath));"
        ),
        guids_csv, stems_b64
    );

    let raw = client
        .csharp(&code)
        .await
        .map_err(|_| AppError::new("UPSTREAM_ERROR", "在 Unity 中定位素材失败。", 502))?;
    let trimmed = raw.trim();
    if let Some(b64) = trimmed.strip_prefix("OK|") {
        let pinged = base64_decode_utf8(b64).unwrap_or_default();
        return Ok(Json(json!({ "ok": true, "pingedPath": pinged })));
    }
    Err(ApiError(AppError::not_found(
        "当前 Unity 工程中未找到该素材的文件（可能尚未导入当前工程）",
    )))
}

async fn post_unity_avatar_loadout_extract(State(state): State<AppState>) -> ApiResult<Json<Value>> {
    let plan = unity_endpoint_plan(&state.db);
    let mut client = UnityMcpClient::new(plan.urls, 15_000);
    if client.connect().await.is_err() {
        return Err(ApiError(AppError::new(
            "UPSTREAM_ERROR",
            "连不上 Unity。请打开编辑器并确认 Unity MCP 已连接。",
            503,
        )));
    }

    let code = concat!(
        "var dataPath = UnityEngine.Application.dataPath.Replace((char)92, '/');\n",
        "var root = dataPath.Substring(0, dataPath.LastIndexOf('/'));\n",
        "UnityEngine.GameObject targetGo = null;\n",
        "var activeGo = UnityEditor.Selection.activeGameObject;\n",
        "if (activeGo != null && !UnityEditor.EditorUtility.IsPersistent(activeGo)) {\n",
        "  targetGo = activeGo;\n",
        "} else {\n",
        "  var scene = UnityEngine.SceneManagement.SceneManager.GetActiveScene();\n",
        "  if (scene.IsValid()) {\n",
        "    foreach (var r in scene.GetRootGameObjects()) {\n",
        "      if (!r.activeInHierarchy) continue;\n",
        "      foreach (var comp in r.GetComponents<UnityEngine.Component>()) {\n",
        "        if (comp != null && comp.GetType().Name.Contains(\"VRCAvatarDescriptor\")) { targetGo = r; break; }\n",
        "      }\n",
        "      if (targetGo != null) break;\n",
        "    }\n",
        "    if (targetGo == null) {\n",
        "      foreach (var r in scene.GetRootGameObjects()) {\n",
        "        var anim = r.GetComponent<UnityEngine.Animator>();\n",
        "        if (anim != null && anim.avatar != null) { targetGo = r; break; }\n",
        "      }\n",
        "    }\n",
        "  }\n",
        "}\n",
        "if (targetGo == null) return \"AV_NO_AVATAR\";\n",
        "var seen = new System.Collections.Generic.HashSet<string>(System.StringComparer.OrdinalIgnoreCase);\n",
        "var pairs = new System.Collections.Generic.List<string>();\n",
        "System.Action<string> addPath = (p) => {\n",
        "  if (string.IsNullOrEmpty(p) || pairs.Count >= 400) return;\n",
        "  p = p.Replace((char)92, '/');\n",
        "  if (!p.StartsWith(\"Assets/\", System.StringComparison.Ordinal)) return;\n",
        "  var low = p.ToLowerInvariant();\n",
        "  if (low.EndsWith(\".cs\") || low.EndsWith(\".dll\") || low.EndsWith(\".shader\") || low.EndsWith(\".cginc\") || low.EndsWith(\".hlsl\")) return;\n",
        "  if (UnityEditor.AssetDatabase.IsValidFolder(p)) return;\n",
        "  var g = UnityEditor.AssetDatabase.AssetPathToGUID(p);\n",
        "  if (string.IsNullOrEmpty(g) || !seen.Add(g)) return;\n",
        "  pairs.Add(g + \":\" + System.Convert.ToBase64String(System.Text.Encoding.UTF8.GetBytes(p)));\n",
        "};\n",
        "foreach (var tr in targetGo.GetComponentsInChildren<UnityEngine.Transform>(true)) {\n",
        "  try {\n",
        "    var prefPath = UnityEditor.PrefabUtility.GetPrefabAssetPathOfNearestInstanceRoot(tr.gameObject);\n",
        "    addPath(prefPath);\n",
        "  } catch {}\n",
        "}\n",
        "var deps = UnityEditor.EditorUtility.CollectDependencies(new UnityEngine.Object[] { targetGo });\n",
        "foreach (var dep in deps) {\n",
        "  if (dep == null) continue;\n",
        "  if (UnityEditor.EditorUtility.IsPersistent(dep)) {\n",
        "    addPath(UnityEditor.AssetDatabase.GetAssetPath(dep));\n",
        "  }\n",
        "}\n",
        "return \"AV_EXTRACT|\" + System.Convert.ToBase64String(System.Text.Encoding.UTF8.GetBytes(root)) + \"|\" + System.Convert.ToBase64String(System.Text.Encoding.UTF8.GetBytes(targetGo.name)) + \"|\" + string.Join(\";\", pairs.ToArray());"
    );

    let raw = client
        .csharp(code)
        .await
        .map_err(|_| AppError::new("UPSTREAM_ERROR", "扫描场景 Avatar 依赖失败。", 502))?;
    let trimmed = raw.trim();
    if trimmed == "AV_NO_AVATAR" {
        return Err(ApiError(AppError::not_found(
            "未检测到场景中的 Avatar，请先在 Unity Hierarchy 中选中 Avatar 根节点。",
        )));
    }
    let parts: Vec<&str> = trimmed.splitn(4, '|').collect();
    if parts.len() != 4 || parts[0] != "AV_EXTRACT" {
        return Err(ApiError(AppError::new("UPSTREAM_ERROR", "无法解析 Avatar 扫描结果。", 502)));
    }
    let project_path = base64_decode_utf8(parts[1]).ok_or_else(|| AppError::internal("decode project root"))?;
    let avatar_root_name = base64_decode_utf8(parts[2]).unwrap_or_else(|| "Avatar".to_string());
    let project_key = pathnorm::normalize_path(&project_path);

    let mut pairs: Vec<(String, String)> = Vec::new();
    for item in parts[3].split(';') {
        let Some((g_raw, p_b64)) = item.split_once(':') else { continue };
        if !is_guid32(g_raw) {
            continue;
        }
        let Some(p_raw) = base64_decode_utf8(p_b64) else { continue };
        let p = p_raw.replace('\\', "/");
        if p.starts_with("Assets/") && !p.split('/').any(|s| s == "." || s == "..") {
            pairs.push((g_raw.to_ascii_lowercase(), p));
        }
    }

    let scanned_count = pairs.len();
    let db = state.db.clone();
    let project_path_c = project_path.clone();
    let project_key_c = project_key.clone();
    let matched_items = tokio::task::spawn_blocking(move || -> Result<Vec<Value>, AppError> {
        let conn = db.conn()?;
        let mut by_item: HashMap<i64, (String, Option<String>, String, Vec<String>)> = HashMap::new();
        for (guid, asset_path) in pairs {
            let (hits, _) = lookup_guid_sources(&conn, &project_path_c, &project_key_c, &guid, &asset_path)?;
            for h in hits {
                let item_id = h.get("itemId").and_then(|v| v.as_i64()).unwrap_or(0);
                if item_id <= 0 {
                    continue;
                }
                let title = h.get("title").and_then(|v| v.as_str()).unwrap_or("").to_string();
                let booth_url = h.get("boothUrl").and_then(|v| v.as_str()).map(|s| s.to_string());
                let evidence = h.get("evidence").and_then(|v| v.as_str()).unwrap_or("package_index").to_string();
                let entry = by_item
                    .entry(item_id)
                    .or_insert_with(|| (title, booth_url, evidence, Vec::new()));
                if !entry.3.contains(&asset_path) && entry.3.len() < 12 {
                    entry.3.push(asset_path.clone());
                }
            }
        }

        let mut list: Vec<Value> = Vec::with_capacity(by_item.len());
        for (item_id, (title, booth_url, evidence, paths)) in by_item {
            let cover_image_id: Option<i64> = conn
                .query_row(
                    "SELECT COALESCE(i.cover_image_id, (SELECT id FROM item_images im WHERE im.item_id = i.id ORDER BY im.position, im.id LIMIT 1)) \
                     FROM items i WHERE i.id = ?1",
                    [item_id],
                    |r| r.get(0),
                )
                .ok()
                .flatten();
            list.push(json!({
                "itemId": item_id,
                "title": title,
                "boothUrl": booth_url,
                "coverImageId": cover_image_id,
                "evidence": evidence,
                "matchedCount": paths.len(),
                "matchedPaths": paths,
            }));
        }
        list.sort_by(|a, b| {
            let ca = a.get("matchedCount").and_then(|v| v.as_u64()).unwrap_or(0);
            let cb = b.get("matchedCount").and_then(|v| v.as_u64()).unwrap_or(0);
            cb.cmp(&ca).then_with(|| {
                let ta = a.get("title").and_then(|v| v.as_str()).unwrap_or("");
                let tb = b.get("title").and_then(|v| v.as_str()).unwrap_or("");
                ta.cmp(tb)
            })
        });
        Ok(list)
    })
    .await
    .map_err(|e| AppError::internal(e.to_string()))??;

    Ok(Json(json!({
        "ok": true,
        "avatarRootName": avatar_root_name,
        "projectPath": project_path,
        "scannedAssetsCount": scanned_count,
        "matchedItems": matched_items,
    })))
}

async fn post_unity_instantiate_prefab(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    let prefab_path = body
        .get("prefabPath")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().replace('\\', "/"))
        .ok_or_else(|| AppError::invalid("缺少 prefabPath"))?;
    if !is_valid_project_asset_path(&prefab_path) || !prefab_path.to_ascii_lowercase().ends_with(".prefab") {
        return Err(ApiError(AppError::invalid("prefabPath 必须是 Assets/ 下的 .prefab 文件")));
    }
    let parent_to_selected = body
        .get("parentToSelected")
        .and_then(|v| v.as_bool())
        .unwrap_or(true);

    let plan = unity_endpoint_plan(&state.db);
    let mut client = UnityMcpClient::new(plan.urls, 10_000);
    if client.connect().await.is_err() {
        return Err(ApiError(AppError::new(
            "UPSTREAM_ERROR",
            "连不上 Unity。请打开编辑器并确认 Unity MCP 已连接。",
            503,
        )));
    }

    let b64 = base64_encode(prefab_path.as_bytes());
    let code = format!(
        concat!(
            "var targetPath = System.Text.Encoding.UTF8.GetString(System.Convert.FromBase64String(\"{}\"));\n",
            "var prefab = UnityEditor.AssetDatabase.LoadAssetAtPath<UnityEngine.GameObject>(targetPath);\n",
            "if (prefab == null) return \"NOT_FOUND\";\n",
            "var inst = UnityEditor.PrefabUtility.InstantiatePrefab(prefab) as UnityEngine.GameObject;\n",
            "if (inst == null) return \"INSTANTIATE_FAILED\";\n",
            "string parentName = \"\";\n",
            "if ({}) {{\n",
            "  var selGo = UnityEditor.Selection.activeGameObject;\n",
            "  if (selGo != null && !UnityEditor.EditorUtility.IsPersistent(selGo)) {{\n",
            "    inst.transform.SetParent(selGo.transform, false);\n",
            "    parentName = selGo.name;\n",
            "  }}\n",
            "}}\n",
            "UnityEditor.Undo.RegisterCreatedObjectUndo(inst, \"AssetVault Instantiate Prefab\");\n",
            "UnityEditor.Selection.activeGameObject = inst;\n",
            "UnityEditor.EditorGUIUtility.PingObject(inst);\n",
            "return \"OK|\" + System.Convert.ToBase64String(System.Text.Encoding.UTF8.GetBytes(inst.name)) + \"|\" + System.Convert.ToBase64String(System.Text.Encoding.UTF8.GetBytes(parentName));"
        ),
        b64,
        if parent_to_selected { "true" } else { "false" }
    );

    let raw = client
        .csharp(&code)
        .await
        .map_err(|_| AppError::new("UPSTREAM_ERROR", "在 Unity 场景中实例化 Prefab 失败。", 502))?;
    let trimmed = raw.trim();
    if let Some(rest) = trimmed.strip_prefix("OK|") {
        let mut sp = rest.splitn(2, '|');
        let inst_name = sp.next().and_then(base64_decode_utf8).unwrap_or_default();
        let parent_name = sp.next().and_then(base64_decode_utf8).filter(|s| !s.is_empty());
        return Ok(Json(json!({
            "ok": true,
            "prefabPath": prefab_path,
            "instanceName": inst_name,
            "parentName": parent_name,
        })));
    }
    if trimmed == "NOT_FOUND" {
        return Err(ApiError(AppError::not_found(format!("当前 Unity 工程中未找到 Prefab：{prefab_path}"))));
    }
    Err(ApiError(AppError::internal(format!("实例化 Prefab 失败：{trimmed}"))))
}
