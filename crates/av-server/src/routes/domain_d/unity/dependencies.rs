use crate::error::{ApiError, ApiResult};
use crate::state::AppState;
use av_core::error::AppError;
use axum::extract::{Path, Query, State};
use axum::Json;
use rusqlite::OptionalExtension;
use serde_json::{json, Value};
use std::collections::HashMap;

use super::inventory::require_inventory_path;
use super::super::common::{
    base64_encode, is_dependency_path, parse_pos_i64_str, unity_endpoint_plan,
    unity_project_guard, UnityMcpClient,
};

const MAX_UNITY_DEPENDENCIES: usize = 300;
const MAX_UNITY_REVERSE_CANDIDATES: usize = 5000;

pub(super) async fn get_item_dependencies(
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

pub(super) async fn get_unity_dependencies(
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

pub(super) async fn get_unity_dependents(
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
