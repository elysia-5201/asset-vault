use crate::error::{ApiError, ApiResult};
use crate::state::AppState;
use av_core::error::AppError;
use av_core::pathnorm;
use axum::extract::State;
use axum::Json;
use serde_json::{json, Value};
use std::collections::HashMap;

use super::base64_decode_utf8;
use super::inventory::lookup_guid_sources;
use super::super::common::{
    base64_encode, is_guid32, is_valid_project_asset_path, unity_endpoint_plan, UnityMcpClient,
};

pub(super) async fn post_unity_avatar_loadout_extract(State(state): State<AppState>) -> ApiResult<Json<Value>> {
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

pub(super) async fn post_unity_instantiate_prefab(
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
