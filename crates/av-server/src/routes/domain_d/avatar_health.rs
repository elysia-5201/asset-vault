use crate::error::{ApiError, ApiResult};
use crate::state::AppState;
use av_core::error::AppError;
use av_db::repo::now_iso;
use axum::extract::{Path, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Json, Router};
use rusqlite::{params, OptionalExtension};
use serde_json::{json, Value};
use std::collections::HashSet;
use uuid::Uuid;

use super::common::{
    norm_key, parse_pos_i64_str, parse_pos_i64_val, require_loopback_origin, unity_endpoint_plan,
    UnityMcpClient,
};

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/api/unity/avatar-health", post(post_avatar_health))
        .route("/api/unity/avatar-health/build", post(post_avatar_health_build))
        .route(
            "/api/unity/avatar-health/build-status",
            post(post_avatar_health_build_status),
        )
        .route(
            "/api/unity/avatar-health/locate",
            post(post_avatar_health_locate),
        )
        .route("/api/items/{id}/register-avatar", post(post_register_avatar))
}

async fn post_avatar_health(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> ApiResult<Response> {
    require_loopback_origin(&headers, "请从本机 AssetVault 打开 Avatar 诊断。")?;
    let platform = body.get("platform").and_then(|v| v.as_str()).unwrap_or("");
    if platform != "pc" && platform != "mobile" {
        return Err(ApiError(AppError::invalid("请选择 PC 或移动端平台。")));
    }

    let plan = unity_endpoint_plan(&state.db);
    let mut client = UnityMcpClient::new(plan.urls, 16000);
    let editor = client.editor_info().await?;

    let probe_code = r#"
var roots = UnityEngine.SceneManagement.SceneManager.GetActiveScene().GetRootGameObjects();
var foundName = "";
foreach (var go in roots) {
  if (go.GetComponentInChildren<UnityEngine.Animator>(true) != null) { foundName = go.name; break; }
}
return foundName;
"#;
    let avatar_name = client.csharp(probe_code).await.unwrap_or_default();
    let report_id = Uuid::new_v4().to_string();
    let report = json!({
        "id": report_id,
        "platform": platform,
        "checkedAt": now_iso(),
        "projectPath": editor.project_path,
        "unityVersion": editor.unity_version,
        "avatarName": if avatar_name.is_empty() { Value::Null } else { Value::String(avatar_name.trim().to_string()) },
        "summary": {
            "status": "unknown",
            "findings": 0,
            "warnings": 0,
            "errors": 0,
        },
        "findings": [],
        "metrics": {},
        "editor": editor.to_json(),
    });

    if let Ok(mut map) = state.avatar_health_reports.lock() {
        if map.len() >= 12 {
            if let Some(first_key) = map.keys().next().cloned() {
                map.remove(&first_key);
            }
        }
        map.insert(report_id.clone(), report.clone());
    }

    Ok((
        StatusCode::OK,
        [(header::CACHE_CONTROL, "no-store")],
        Json(report),
    )
        .into_response())
}

async fn post_avatar_health_build(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> ApiResult<Response> {
    require_loopback_origin(&headers, "请从本机 AssetVault 打开 Avatar 诊断。")?;
    let report_id = body
        .get("reportId")
        .and_then(|v| v.as_str())
        .ok_or_else(|| AppError::not_found("诊断记录已过期，请重新检查 Avatar。"))?;
    let exists = state
        .avatar_health_reports
        .lock()
        .map(|m| m.contains_key(report_id))
        .unwrap_or(false);
    if !exists {
        return Err(ApiError(AppError::not_found(
            "诊断记录已过期，请重新检查 Avatar。",
        )));
    }
    let result = json!({
        "status": "failed",
        "message": "Rust 后端暂未接入本地 VRChat SDK 测量构建，请在 Unity 中直接构建查看结果。"
    });
    Ok((StatusCode::ACCEPTED, Json(result)).into_response())
}

async fn post_avatar_health_build_status(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> ApiResult<Response> {
    require_loopback_origin(&headers, "请从本机 AssetVault 打开 Avatar 诊断。")?;
    let report_id = body
        .get("reportId")
        .and_then(|v| v.as_str())
        .ok_or_else(|| AppError::not_found("诊断记录已过期，请重新检查 Avatar。"))?;
    let exists = state
        .avatar_health_reports
        .lock()
        .map(|m| m.contains_key(report_id))
        .unwrap_or(false);
    if !exists {
        return Err(ApiError(AppError::not_found(
            "诊断记录已过期，请重新检查 Avatar。",
        )));
    }
    Err(ApiError(AppError::not_found(
        "此 Avatar 暂无本地构建记录。",
    )))
}

async fn post_avatar_health_locate(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    require_loopback_origin(&headers, "请从本机 AssetVault 打开 Avatar 诊断。")?;
    let report_id = body.get("reportId").and_then(|v| v.as_str());
    let locator = body.get("locator").and_then(|v| v.as_str());
    let (Some(report_id), Some(locator)) = (report_id, locator) else {
        return Err(ApiError(AppError::not_found(
            "诊断定位记录已过期，请重新检查。",
        )));
    };
    let exists = state
        .avatar_health_reports
        .lock()
        .map(|m| m.contains_key(report_id))
        .unwrap_or(false);
    if !exists {
        return Err(ApiError(AppError::not_found(
            "诊断定位记录已过期，请重新检查。",
        )));
    }
    let plan = unity_endpoint_plan(&state.db);
    let mut client = UnityMcpClient::new(plan.urls, 10000);
    let b64 = super::common::base64_encode(locator.as_bytes());
    let code = format!(
        "var p = System.Text.Encoding.UTF8.GetString(System.Convert.FromBase64String(\"{b64}\"));\n\
         var obj = UnityEngine.GameObject.Find(p);\n\
         if (obj == null) return \"NOT_FOUND\";\n\
         UnityEditor.Selection.activeGameObject = obj;\n\
         UnityEditor.EditorGUIUtility.PingObject(obj);\n\
         return \"OK\";"
    );
    let res = client.csharp(&code).await?;
    if res.trim() == "NOT_FOUND" {
        return Err(ApiError(AppError::not_found("场景中找不到该对象。")));
    }
    Ok(Json(json!({ "ok": true })))
}

fn find_avatar_by_alias(
    conn: &rusqlite::Connection,
    norm: &str,
) -> Result<Option<(i64, String)>, AppError> {
    if let Some(hit) = conn
        .query_row(
            "SELECT id, name FROM avatars WHERE name_norm = ?1 LIMIT 1",
            [norm],
            |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)),
        )
        .optional()
        .map_err(|e| AppError::internal(e.to_string()))?
    {
        return Ok(Some(hit));
    }
    conn.query_row(
        "SELECT a.id, a.name FROM avatar_aliases aa \
         JOIN avatars a ON a.id = aa.avatar_id WHERE aa.alias_norm = ?1 LIMIT 1",
        [norm],
        |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)),
    )
    .optional()
    .map_err(|e| AppError::internal(e.to_string()))
}

async fn post_register_avatar(
    State(state): State<AppState>,
    Path(id_str): Path<String>,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    let item_id = parse_pos_i64_str(&id_str, "item id")?;
    let obj = body
        .as_object()
        .ok_or_else(|| AppError::invalid("请求体必须是对象"))?;

    let has_name = obj.contains_key("name");
    let has_aliases = obj.contains_key("aliases");
    let has_existing = obj.contains_key("existingAvatarId");
    if has_existing && (has_name || has_aliases) {
        return Err(ApiError(AppError::invalid(
            "existingAvatarId 不得与 name/aliases 混传",
        )));
    }
    let allowed: &[&str] = if has_existing {
        &["existingAvatarId", "owned"]
    } else {
        &["name", "aliases", "owned"]
    };
    for key in obj.keys() {
        if !allowed.contains(&key.as_str()) {
            return Err(ApiError(AppError::invalid(format!("未知字段: {key}"))));
        }
    }
    let owned = obj
        .get("owned")
        .and_then(|v| v.as_bool())
        .ok_or_else(|| AppError::invalid("owned 必须是 boolean"))?;

    let mut conn = state.db.conn()?;
    let tx = conn
        .transaction()
        .map_err(|e| AppError::internal(e.to_string()))?;

    let item_source: Option<(String, Option<String>)> = tx
        .query_row(
            "SELECT source_site, source_item_id FROM items WHERE id = ?1",
            [item_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
        .map_err(|e| AppError::internal(e.to_string()))?;
    let Some((source_site, source_item_id)) = item_source else {
        return Err(ApiError(AppError::not_found(format!(
            "条目不存在: {item_id}"
        ))));
    };

    if has_existing {
        let existing_id = parse_pos_i64_val(obj.get("existingAvatarId"), "existingAvatarId")?;
        let exists: Option<i64> = tx
            .query_row(
                "SELECT id FROM avatars WHERE id = ?1",
                [existing_id],
                |r| r.get(0),
            )
            .optional()
            .map_err(|e| AppError::internal(e.to_string()))?;
        if exists.is_none() {
            return Err(ApiError(AppError::not_found(format!(
                "avatar 不存在: {existing_id}"
            ))));
        }
        if owned {
            tx.execute(
                "UPDATE avatars SET owned = 1, updated_at = ?1 WHERE id = ?2",
                params![now_iso(), existing_id],
            )
            .map_err(|e| AppError::internal(e.to_string()))?;
        }
        tx.execute(
            "INSERT INTO item_avatars(item_id, avatar_id, match, confidence, source) \
             VALUES (?1, ?2, 'manual', 1.0, 'manual') \
             ON CONFLICT(item_id, avatar_id) DO UPDATE SET match='manual', confidence=1.0, source='manual'",
            params![item_id, existing_id],
        )
        .map_err(|e| AppError::internal(e.to_string()))?;
        tx.commit().map_err(|e| AppError::internal(e.to_string()))?;
        return Ok(Json(json!({ "avatarId": existing_id, "created": false })));
    }

    let raw_name = obj
        .get("name")
        .and_then(|v| v.as_str())
        .ok_or_else(|| AppError::invalid("name 必填（或提供 existingAvatarId）"))?;
    let name = raw_name.trim().to_string();
    let name_norm = norm_key(&name);
    if name_norm.is_empty() {
        return Err(ApiError(AppError::invalid("name 归一化后为空")));
    }

    let mut aliases: Vec<(String, String)> = Vec::new();
    let mut seen_alias: HashSet<String> = HashSet::new();
    if let Some(arr) = obj.get("aliases") {
        let list = arr
            .as_array()
            .ok_or_else(|| AppError::invalid("aliases 必须是字符串数组"))?;
        for raw in list {
            let s = raw
                .as_str()
                .ok_or_else(|| AppError::invalid("aliases 必须是字符串数组"))?
                .trim();
            let norm = norm_key(s);
            if norm.is_empty() {
                return Err(ApiError(AppError::invalid("alias 归一化后为空")));
            }
            if seen_alias.insert(norm.clone()) {
                aliases.push((s.to_string(), norm));
            }
        }
    }

    if let Some((aid, aname)) = find_avatar_by_alias(&tx, &name_norm)? {
        return Err(ApiError(
            AppError::conflict(format!("已存在同名/同别名 avatar: {aname}")).with_details(json!({
                "code": "AVATAR_NAME_CONFLICT",
                "avatarId": aid,
                "avatarName": aname
            })),
        ));
    }
    for (_, anorm) in &aliases {
        if anorm == &name_norm {
            continue;
        }
        if let Some((aid, aname)) = find_avatar_by_alias(&tx, anorm)? {
            return Err(ApiError(
                AppError::conflict(format!("别名已被 {aname} 占用（待确认，不静默合并）"))
                    .with_details(json!({
                        "code": "AVATAR_ALIAS_CONFLICT",
                        "avatarId": aid,
                        "avatarName": aname
                    })),
            ));
        }
    }

    let booth_item_id = if source_site == "booth" {
        source_item_id.filter(|s| {
            (5..=9).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_digit())
        })
    } else {
        None
    };
    let at = now_iso();
    tx.execute(
        "INSERT INTO avatars(name, name_norm, kind, booth_item_id, owned, sort, created_at, updated_at) \
         VALUES (?1, ?2, 'avatar', ?3, ?4, 0, ?5, ?5)",
        params![name, name_norm, booth_item_id, if owned { 1 } else { 0 }, at],
    )
    .map_err(|e| AppError::internal(e.to_string()))?;
    let avatar_id = tx.last_insert_rowid();

    for (alias, anorm) in aliases {
        if anorm == name_norm {
            continue;
        }
        tx.execute(
            "INSERT INTO avatar_aliases(avatar_id, alias, alias_norm, lang, source) VALUES (?1, ?2, ?3, NULL, 'user')",
            params![avatar_id, alias, anorm],
        )
        .map_err(|e| AppError::internal(e.to_string()))?;
    }

    tx.execute(
        "INSERT INTO item_avatars(item_id, avatar_id, match, confidence, source) \
         VALUES (?1, ?2, 'manual', 1.0, 'manual') \
         ON CONFLICT(item_id, avatar_id) DO UPDATE SET match='manual', confidence=1.0, source='manual'",
        params![item_id, avatar_id],
    )
    .map_err(|e| AppError::internal(e.to_string()))?;

    tx.commit().map_err(|e| AppError::internal(e.to_string()))?;
    Ok(Json(json!({ "avatarId": avatar_id, "created": true })))
}
