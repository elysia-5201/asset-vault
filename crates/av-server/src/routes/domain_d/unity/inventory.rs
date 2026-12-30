use crate::error::{ApiError, ApiResult};
use crate::state::AppState;
use av_core::error::AppError;
use av_core::pathnorm;
use av_db::repo::now_iso;
use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use regex::Regex;
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path as FsPath;
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

use super::super::common::{
    base_name, is_guid32, is_valid_project_asset_path, list_inventory_project_entries,
    match_avatar_by_text, parse_pos_i64_str, parse_pos_i64_val, require_loopback_origin,
    safe_json, safe_json_opt, sanitize_mcp_url, unity_endpoint_plan, unity_project_guard,
    UnityMcpClient,
};
use super::{base64_decode_utf8, booth_canonical_url, escape_like, MapLen};

const INVENTORY_PAGE_SIZE: usize = 40;

// ---------- projects & usage ----------

pub(super) async fn list_projects(State(state): State<AppState>) -> ApiResult<Json<Value>> {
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

pub(super) async fn create_project(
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

pub(super) async fn add_project_import(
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

pub(super) async fn scan_project_usage(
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

pub(super) async fn get_item_usage(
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

pub(super) async fn get_project_usage(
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

pub(super) fn require_inventory_path(raw: Option<&str>) -> Result<String, AppError> {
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

pub(super) fn list_all_inventory_files(conn: &Connection, proj_path: &str, item_id: i64) -> Vec<Value> {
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

pub(super) async fn get_inventory_sync(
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

pub(super) async fn post_inventory_sync(Json(body): Json<Value>) -> ApiResult<Json<Value>> {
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

pub(super) async fn locate_unity_guid(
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

pub(super) async fn check_unity_locations(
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

pub(super) async fn post_inventory_sync_locate(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    let path = require_inventory_path(body.get("path").and_then(|v| v.as_str()))?;
    let guid = body.get("guid").and_then(|v| v.as_str()).unwrap_or("");
    Ok(Json(locate_unity_guid(&state, &path, guid).await?))
}

pub(super) async fn get_inventory_projects(State(state): State<AppState>) -> ApiResult<Json<Value>> {
    let conn = state.db.conn()?;
    let projects: Vec<Value> = list_inventory_project_entries(&conn)
        .into_iter()
        .map(|(path, name)| json!({ "path": path, "name": name }))
        .collect();
    Ok(Json(json!({ "projects": projects })))
}

pub(super) async fn get_inventory(
    State(state): State<AppState>,
    Query(q): Query<HashMap<String, String>>,
) -> ApiResult<Json<Value>> {
    let path = require_inventory_path(q.get("path").map(|s| s.as_str()))?;
    let conn = state.db.conn()?;
    Ok(Json(json!({ "items": list_inventory_items_vec(&conn, &path) })))
}

pub(super) async fn get_inventory_files(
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

pub(super) async fn post_inventory_locate(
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

pub(super) async fn post_locate_item_in_unity(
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

pub(super) async fn post_inventory_reproduction(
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

pub(super) async fn get_inventory_export(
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

pub(super) async fn post_inventory_recheck(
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

pub(super) async fn get_unity_status(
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

pub(super) fn lookup_guid_sources(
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

pub(super) async fn post_unity_selection_sources(State(state): State<AppState>) -> ApiResult<Json<Value>> {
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
