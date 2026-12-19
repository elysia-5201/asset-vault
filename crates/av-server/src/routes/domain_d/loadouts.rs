use crate::error::{ApiError, ApiResult};
use crate::state::AppState;
use av_core::error::AppError;
use av_db::repo::now_iso;
use axum::extract::{Path, Query, State};
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, patch, post};
use axum::{Json, Router};
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};

use super::common::{
    as_object, base_name, is_hex64, item_card, parse_pos_i64_str, parse_pos_i64_val, safe_json,
    system_time_iso, write_audit_log,
};

pub fn router() -> Router<AppState> {
    Router::new()
        .route(
            "/api/avatars/{id}/loadouts",
            get(list_loadouts).post(create_loadout),
        )
        .route("/api/loadouts/{id}/clone", post(clone_loadout))
        // Static /items/reorder registered before dynamic /items/{itemId}
        .route("/api/loadouts/{id}/items/reorder", post(reorder_items))
        .route("/api/loadouts/{id}/items", post(add_items))
        .route(
            "/api/loadouts/{id}/items/{itemId}",
            patch(patch_item).delete(remove_item),
        )
        .route("/api/loadouts/{id}/check", get(check_outfit))
        .route("/api/loadouts/{id}/collect", post(collect_outfit))
        .route(
            "/api/loadouts/{id}",
            get(get_loadout).patch(patch_loadout).delete(delete_loadout),
        )
}

fn validate_state(v: &str) -> Result<&'static str, AppError> {
    match v {
        "planned" => Ok("planned"),
        "imported" => Ok("imported"),
        "verified" => Ok("verified"),
        _ => Err(AppError::invalid("state 非法")),
    }
}

fn validate_name(v: Option<&Value>) -> Result<String, AppError> {
    let s = v
        .and_then(|x| x.as_str())
        .ok_or_else(|| AppError::invalid("name 必须是字符串"))?
        .trim()
        .to_string();
    let len = s.chars().count();
    if !(1..=80).contains(&len) {
        return Err(AppError::invalid("name 长度必须为 1..80 字符"));
    }
    Ok(s)
}

fn validate_note(v: Option<&Value>) -> Result<Option<String>, AppError> {
    match v {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => {
            if s.chars().count() > 500 {
                return Err(AppError::invalid("note 不能超过 500 字符"));
            }
            Ok(Some(s.clone()))
        }
        _ => Err(AppError::invalid("note 必须是字符串")),
    }
}

fn validate_avatar_version(v: Option<&Value>) -> Result<Option<String>, AppError> {
    match v {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => {
            if s.chars().count() > 80 {
                return Err(AppError::invalid(
                    "avatarVersion must be a string up to 80 characters or null",
                ));
            }
            Ok(Some(s.clone()))
        }
        _ => Err(AppError::invalid(
            "avatarVersion must be a string up to 80 characters or null",
        )),
    }
}

fn require_loadout(conn: &Connection, id: i64) -> Result<RawLoadout, AppError> {
    conn.query_row(
        "SELECT id, avatar_id, name, note, cover_image_id, avatar_version, sort, version, created_at, updated_at \
         FROM loadouts WHERE id = ?1",
        [id],
        |r| {
            Ok(RawLoadout {
                id: r.get(0)?,
                avatar_id: r.get(1)?,
                name: r.get(2)?,
                note: r.get(3)?,
                cover_image_id: r.get(4)?,
                avatar_version: r.get(5)?,
                sort: r.get(6)?,
                version: r.get(7)?,
                created_at: r.get(8)?,
                updated_at: r.get(9)?,
            })
        },
    )
    .optional()
    .map_err(|e| AppError::internal(e.to_string()))?
    .ok_or_else(|| AppError::not_found("清单不存在"))
}

struct RawLoadout {
    id: i64,
    avatar_id: i64,
    name: String,
    note: Option<String>,
    cover_image_id: Option<i64>,
    avatar_version: Option<String>,
    sort: i64,
    version: i64,
    created_at: String,
    updated_at: String,
}

struct RawItem {
    #[allow(dead_code)]
    loadout_id: i64,
    item_id: i64,
    state: String,
    note: Option<String>,
    package_pin_json: Option<String>,
    position: i64,
    version: i64,
    created_at: String,
    updated_at: String,
    deleted_at: Option<String>,
}

fn counts_for(conn: &Connection, loadout_id: i64) -> Result<(i64, Value, Value, i64), AppError> {
    let mut stmt = conn
        .prepare(
            "SELECT li.state, COUNT(*), SUM(CASE WHEN i.status = 'trashed' THEN 1 ELSE 0 END) \
             FROM loadout_items li JOIN items i ON i.id = li.item_id \
             WHERE li.loadout_id = ?1 AND li.deleted_at IS NULL GROUP BY li.state",
        )
        .map_err(|e| AppError::internal(e.to_string()))?;
    let mut planned = 0i64;
    let mut imported = 0i64;
    let mut verified = 0i64;
    let mut v_planned = 0i64;
    let mut v_imported = 0i64;
    let mut v_verified = 0i64;
    let mut total = 0i64;
    let mut trashed = 0i64;
    let rows = stmt
        .query_map([loadout_id], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, i64>(2)?,
            ))
        })
        .map_err(|e| AppError::internal(e.to_string()))?;
    for r in rows.flatten() {
        let (st, n, tr) = r;
        let vis = n - tr;
        match st.as_str() {
            "planned" => {
                planned += n;
                v_planned += vis;
            }
            "imported" => {
                imported += n;
                v_imported += vis;
            }
            "verified" => {
                verified += n;
                v_verified += vis;
            }
            _ => {}
        }
        total += n;
        trashed += tr;
    }
    Ok((
        total,
        json!({ "planned": planned, "imported": imported, "verified": verified }),
        json!({ "planned": v_planned, "imported": v_imported, "verified": v_verified }),
        trashed,
    ))
}

fn summary_of(conn: &Connection, r: &RawLoadout) -> Result<Value, AppError> {
    let (item_count, state_counts, _, trashed_count) = counts_for(conn, r.id)?;
    let preview: Option<i64> = conn
        .query_row(
            "SELECT COALESCE(\
                (SELECT im.id FROM item_images im JOIN items i ON i.id=im.item_id \
                 JOIN loadout_items li ON li.item_id=i.id \
                 WHERE im.id=?1 AND li.loadout_id=?2 AND li.deleted_at IS NULL AND i.status<>'trashed' LIMIT 1),\
                (SELECT COALESCE(i.cover_image_id, (SELECT im.id FROM item_images im WHERE im.item_id=i.id ORDER BY im.position, im.id LIMIT 1)) \
                 FROM loadout_items li JOIN items i ON i.id=li.item_id \
                 WHERE li.loadout_id=?2 AND li.deleted_at IS NULL AND i.status<>'trashed' \
                 AND (i.cover_image_id IS NOT NULL OR EXISTS(SELECT 1 FROM item_images im WHERE im.item_id=i.id)) \
                 ORDER BY li.position, li.item_id LIMIT 1)\
            )",
            params![r.cover_image_id, r.id],
            |row| row.get(0),
        )
        .ok()
        .flatten();
    Ok(json!({
        "id": r.id,
        "avatarId": r.avatar_id,
        "name": r.name,
        "note": r.note,
        "coverImageId": r.cover_image_id,
        "coverPreviewImageId": preview,
        "avatarVersion": r.avatar_version,
        "sort": r.sort,
        "version": r.version,
        "createdAt": r.created_at,
        "updatedAt": r.updated_at,
        "itemCount": item_count,
        "stateCounts": state_counts,
        "trashedCount": trashed_count,
    }))
}

fn evidence_for(conn: &Connection, item_ids: &[i64]) -> HashMap<i64, Value> {
    let mut map: HashMap<i64, (bool, bool, bool, Option<String>, Option<String>, Option<String>)> =
        HashMap::new();
    for &id in item_ids {
        map.insert(id, (false, false, false, None, None, None));
    }
    if item_ids.is_empty() {
        return HashMap::new();
    }
    let ph = item_ids.iter().map(|_| "?").collect::<Vec<_>>().join(",");
    let params_vec: Vec<rusqlite::types::Value> =
        item_ids.iter().map(|&id| rusqlite::types::Value::Integer(id)).collect();

    if let Ok(mut stmt) = conn.prepare(&format!(
        "SELECT item_id, MAX(imported_at) FROM project_imports WHERE item_id IN ({ph}) GROUP BY item_id"
    )) {
        if let Ok(rows) = stmt.query_map(rusqlite::params_from_iter(params_vec.iter()), |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, Option<String>>(1)?))
        }) {
            for (iid, at) in rows.flatten() {
                if let Some(e) = map.get_mut(&iid) {
                    e.0 = true;
                    e.3 = at;
                }
            }
        }
    }
    if let Ok(mut stmt) = conn.prepare(&format!(
        "SELECT item_id, MAX(scanned_at) FROM project_refs WHERE item_id IN ({ph}) GROUP BY item_id"
    )) {
        if let Ok(rows) = stmt.query_map(rusqlite::params_from_iter(params_vec.iter()), |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, Option<String>>(1)?))
        }) {
            for (iid, at) in rows.flatten() {
                if let Some(e) = map.get_mut(&iid) {
                    e.1 = true;
                    e.4 = at;
                }
            }
        }
    }
    if let Ok(mut stmt) = conn.prepare(&format!(
        "SELECT p.item_id, MAX(r.finished_at) FROM import_runs r \
         JOIN import_plans p ON p.id = r.plan_id \
         WHERE r.status = 'verified' AND p.item_id IN ({ph}) GROUP BY p.item_id"
    )) {
        if let Ok(rows) = stmt.query_map(rusqlite::params_from_iter(params_vec.iter()), |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, Option<String>>(1)?))
        }) {
            for (iid, at) in rows.flatten() {
                if let Some(e) = map.get_mut(&iid) {
                    e.2 = true;
                    e.5 = at;
                }
            }
        }
    }

    map.into_iter()
        .map(|(k, v)| {
            (
                k,
                json!({
                    "registered": v.0,
                    "referenced": v.1,
                    "verified": v.2,
                    "registeredAt": v.3,
                    "referencedAt": v.4,
                    "verifiedAt": v.5,
                }),
            )
        })
        .collect()
}

fn item_response(
    conn: &Connection,
    row: &RawItem,
    evidence: &Value,
) -> Result<Value, AppError> {
    let card = item_card(conn, row.item_id)?
        .ok_or_else(|| AppError::internal(format!("清单项引用的条目不存在: {}", row.item_id)))?;

    let mut ast_stmt = conn
        .prepare(
            "SELECT a.id, a.path, a.size, a.kind, a.container, a.status, a.sha256, s.version_key \
             FROM assets a LEFT JOIN asset_signatures s ON s.asset_id = a.id \
             WHERE a.item_id = ?1 AND a.status <> 'trashed' ORDER BY a.id",
        )
        .map_err(|e| AppError::internal(e.to_string()))?;
    let all_assets: Vec<Value> = ast_stmt
        .query_map([row.item_id], |r| {
            Ok(json!({
                "assetId": r.get::<_, i64>(0)?,
                "path": r.get::<_, String>(1)?,
                "size": r.get::<_, i64>(2)?,
                "kind": r.get::<_, String>(3)?,
                "container": r.get::<_, String>(4)?,
                "status": r.get::<_, String>(5)?,
                "sha256": r.get::<_, Option<String>>(6)?,
                "versionKey": r.get::<_, Option<String>>(7)?,
            }))
        })
        .map_err(|e| AppError::internal(e.to_string()))?
        .filter_map(|x| x.ok())
        .collect();
    let total_assets = all_assets.len();
    let truncated = total_assets > 40;
    let assets_slice: Vec<Value> = all_assets.into_iter().take(40).collect();

    Ok(json!({
        "itemId": row.item_id,
        "state": row.state,
        "note": row.note,
        "packagePin": safe_json(row.package_pin_json.as_deref()),
        "position": row.position,
        "version": row.version,
        "createdAt": row.created_at,
        "updatedAt": row.updated_at,
        "evidence": evidence,
        "item": card,
        "assetMetadata": {
            "total": total_assets,
            "truncated": truncated,
            "assets": assets_slice,
        }
    }))
}

fn validate_cover_image(conn: &Connection, loadout_id: i64, v: &Value) -> Result<Option<i64>, AppError> {
    if v.is_null() {
        return Ok(None);
    }
    let id = parse_pos_i64_val(Some(v), "coverImageId")?;
    let exists: Option<i64> = conn
        .query_row(
            "SELECT 1 FROM item_images im JOIN items i ON i.id = im.item_id \
             JOIN loadout_items li ON li.item_id = i.id \
             WHERE im.id = ?1 AND i.status <> 'trashed' AND li.loadout_id = ?2 AND li.deleted_at IS NULL",
            params![id, loadout_id],
            |r| r.get(0),
        )
        .optional()
        .map_err(|e| AppError::internal(e.to_string()))?;
    if exists.is_none() {
        return Err(AppError::invalid(
            "coverImageId must belong to an active item in this outfit",
        ));
    }
    Ok(Some(id))
}

async fn list_loadouts(
    State(state): State<AppState>,
    Path(id_str): Path<String>,
) -> ApiResult<Json<Value>> {
    let avatar_id = parse_pos_i64_str(&id_str, "avatarId")?;
    let conn = state.db.conn()?;
    let exists: Option<i64> = conn
        .query_row("SELECT 1 FROM avatars WHERE id = ?1", [avatar_id], |r| r.get(0))
        .optional()?;
    if exists.is_none() {
        return Err(ApiError(AppError::not_found("模型不存在")));
    }
    let mut stmt = conn.prepare(
        "SELECT id, avatar_id, name, note, cover_image_id, avatar_version, sort, version, created_at, updated_at \
         FROM loadouts WHERE avatar_id = ?1 ORDER BY sort, id",
    )?;
    let rows: Vec<RawLoadout> = stmt
        .query_map([avatar_id], |r| {
            Ok(RawLoadout {
                id: r.get(0)?,
                avatar_id: r.get(1)?,
                name: r.get(2)?,
                note: r.get(3)?,
                cover_image_id: r.get(4)?,
                avatar_version: r.get(5)?,
                sort: r.get(6)?,
                version: r.get(7)?,
                created_at: r.get(8)?,
                updated_at: r.get(9)?,
            })
        })?
        .filter_map(|x| x.ok())
        .collect();
    let mut loadouts = Vec::with_capacity(rows.len());
    for r in &rows {
        loadouts.push(summary_of(&conn, r)?);
    }
    Ok(Json(json!({ "loadouts": loadouts })))
}

async fn create_loadout(
    State(state): State<AppState>,
    Path(id_str): Path<String>,
    Json(body): Json<Value>,
) -> ApiResult<Response> {
    let avatar_id = parse_pos_i64_str(&id_str, "avatarId")?;
    let obj = as_object(&body, "请求体必须是对象")?;
    let name = validate_name(obj.get("name"))?;
    let note = validate_note(obj.get("note"))?;
    if let Some(c) = obj.get("coverImageId") {
        if !c.is_null() {
            return Err(ApiError(AppError::invalid(
                "Set coverImageId after adding an item to the outfit",
            )));
        }
    }
    let avatar_version = validate_avatar_version(obj.get("avatarVersion"))?;

    let conn = state.db.conn()?;
    let exists: Option<i64> = conn
        .query_row("SELECT 1 FROM avatars WHERE id = ?1", [avatar_id], |r| r.get(0))
        .optional()?;
    if exists.is_none() {
        return Err(ApiError(AppError::not_found("模型不存在")));
    }
    let at = now_iso();
    let res = conn.execute(
        "INSERT INTO loadouts(avatar_id, name, note, cover_image_id, avatar_version, sort, version, created_at, updated_at) \
         VALUES (?1, ?2, ?3, NULL, ?4, 0, 1, ?5, ?5)",
        params![avatar_id, name, note, avatar_version, at],
    );
    if let Err(e) = res {
        let msg = e.to_string();
        if msg.contains("UNIQUE") {
            return Err(ApiError(
                AppError::conflict("同名清单已存在")
                    .with_details(json!({ "code": "LOADOUT_NAME_TAKEN" })),
            ));
        }
        return Err(ApiError(AppError::internal(msg)));
    }
    let id = conn.last_insert_rowid();
    write_audit_log(
        &conn,
        "user",
        "loadout.create",
        "loadout",
        Some(&id.to_string()),
        None,
        Some(json!({ "avatarId": avatar_id, "name": name, "note": note })),
    );
    let row = require_loadout(&conn, id)?;
    let summary = summary_of(&conn, &row)?;
    Ok((StatusCode::CREATED, Json(json!({ "loadout": summary }))).into_response())
}

async fn clone_loadout(
    State(state): State<AppState>,
    Path(id_str): Path<String>,
    Json(body): Json<Value>,
) -> ApiResult<Response> {
    let lid = parse_pos_i64_str(&id_str, "id")?;
    let obj = as_object(&body, "请求体必须是对象")?;
    let name = validate_name(obj.get("name"))?;
    let mut conn = state.db.conn()?;
    let tx = conn.transaction()?;
    let src = require_loadout(&tx, lid)?;
    let note = if obj.contains_key("note") {
        validate_note(obj.get("note"))?
    } else {
        src.note.clone()
    };
    let at = now_iso();
    let res = tx.execute(
        "INSERT INTO loadouts(avatar_id, name, note, cover_image_id, avatar_version, sort, version, created_at, updated_at) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, 1, ?7, ?7)",
        params![
            src.avatar_id,
            name,
            note,
            src.cover_image_id,
            src.avatar_version,
            src.sort,
            at
        ],
    );
    if let Err(e) = res {
        let msg = e.to_string();
        if msg.contains("UNIQUE") {
            return Err(ApiError(
                AppError::conflict("Loadout name already exists")
                    .with_details(json!({ "code": "LOADOUT_NAME_TAKEN" })),
            ));
        }
        return Err(ApiError(AppError::internal(msg)));
    }
    let new_id = tx.last_insert_rowid();
    let mut stmt = tx.prepare(
        "SELECT li.item_id, li.state, li.note, li.position, li.package_pin_json \
         FROM loadout_items li JOIN items i ON i.id = li.item_id \
         WHERE li.loadout_id = ?1 AND li.deleted_at IS NULL AND i.status <> 'trashed' \
         ORDER BY li.position, li.item_id",
    )?;
    let entries: Vec<(i64, String, Option<String>, i64, Option<String>)> = stmt
        .query_map([lid], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
        })?
        .filter_map(|x| x.ok())
        .collect();
    drop(stmt);
    let copied = entries.len();
    for (item_id, st, n, pos, pin) in entries {
        tx.execute(
            "INSERT INTO loadout_items(loadout_id, item_id, state, note, position, package_pin_json, version, created_at, updated_at, deleted_at) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, 1, ?7, ?7, NULL)",
            params![new_id, item_id, st, n, pos, pin, at],
        )?;
    }
    if let Some(cov) = src.cover_image_id {
        if validate_cover_image(&tx, new_id, &json!(cov)).is_err() {
            let _ = tx.execute(
                "UPDATE loadouts SET cover_image_id = NULL WHERE id = ?1",
                [new_id],
            );
        }
    }
    write_audit_log(
        &tx,
        "user",
        "loadout.clone",
        "loadout",
        Some(&new_id.to_string()),
        Some(json!({ "sourceLoadoutId": lid })),
        Some(json!({ "name": name, "copied": copied })),
    );
    let row = require_loadout(&tx, new_id)?;
    let summary = summary_of(&tx, &row)?;
    tx.commit()?;
    Ok((
        StatusCode::CREATED,
        Json(json!({ "loadout": summary, "copied": copied })),
    )
        .into_response())
}

async fn get_loadout(
    State(state): State<AppState>,
    Path(id_str): Path<String>,
    Query(q): Query<HashMap<String, String>>,
) -> ApiResult<Json<Value>> {
    let lid = parse_pos_i64_str(&id_str, "id")?;
    let state_filter = match q.get("state").filter(|s| !s.is_empty()) {
        Some(s) => Some(validate_state(s)?),
        None => None,
    };
    let include_trashed = match q.get("includeTrashedItems").map(|s| s.as_str()) {
        None | Some("") | Some("0") | Some("false") => false,
        Some("1") | Some("true") => true,
        _ => return Err(ApiError(AppError::invalid("includeTrashedItems 只接受 0|1"))),
    };
    let limit = q
        .get("limit")
        .filter(|s| !s.is_empty())
        .and_then(|s| s.parse::<i64>().ok())
        .unwrap_or(100)
        .clamp(1, 500);
    let offset = q
        .get("offset")
        .filter(|s| !s.is_empty())
        .and_then(|s| s.parse::<i64>().ok())
        .unwrap_or(0)
        .max(0);

    let conn = state.db.conn()?;
    let raw = require_loadout(&conn, lid)?;
    let mut where_sql = String::from("li.loadout_id = ?1 AND li.deleted_at IS NULL");
    if state_filter.is_some() {
        where_sql.push_str(" AND li.state = ?2");
    }
    if !include_trashed {
        where_sql.push_str(" AND i.status <> 'trashed'");
    }
    let total: i64 = if let Some(st) = state_filter {
        conn.query_row(
            &format!(
                "SELECT COUNT(*) FROM loadout_items li JOIN items i ON i.id = li.item_id WHERE {where_sql}"
            ),
            params![lid, st],
            |r| r.get(0),
        )?
    } else {
        conn.query_row(
            &format!(
                "SELECT COUNT(*) FROM loadout_items li JOIN items i ON i.id = li.item_id WHERE {where_sql}"
            ),
            [lid],
            |r| r.get(0),
        )?
    };
    let rows: Vec<RawItem> = if let Some(st) = state_filter {
        let mut stmt = conn.prepare(&format!(
            "SELECT li.loadout_id, li.item_id, li.state, li.note, li.package_pin_json, \
                    li.position, li.version, li.created_at, li.updated_at, li.deleted_at \
             FROM loadout_items li JOIN items i ON i.id = li.item_id \
             WHERE {where_sql} ORDER BY li.position, li.item_id LIMIT ?3 OFFSET ?4"
        ))?;
        let out = stmt
            .query_map(params![lid, st, limit, offset], |r| {
                Ok(RawItem {
                    loadout_id: r.get(0)?,
                    item_id: r.get(1)?,
                    state: r.get(2)?,
                    note: r.get(3)?,
                    package_pin_json: r.get(4)?,
                    position: r.get(5)?,
                    version: r.get(6)?,
                    created_at: r.get(7)?,
                    updated_at: r.get(8)?,
                    deleted_at: r.get(9)?,
                })
            })?
            .filter_map(|x| x.ok())
            .collect();
        out
    } else {
        let mut stmt = conn.prepare(&format!(
            "SELECT li.loadout_id, li.item_id, li.state, li.note, li.package_pin_json, \
                    li.position, li.version, li.created_at, li.updated_at, li.deleted_at \
             FROM loadout_items li JOIN items i ON i.id = li.item_id \
             WHERE {where_sql} ORDER BY li.position, li.item_id LIMIT ?2 OFFSET ?3"
        ))?;
        let out = stmt
            .query_map(params![lid, limit, offset], |r| {
                Ok(RawItem {
                    loadout_id: r.get(0)?,
                    item_id: r.get(1)?,
                    state: r.get(2)?,
                    note: r.get(3)?,
                    package_pin_json: r.get(4)?,
                    position: r.get(5)?,
                    version: r.get(6)?,
                    created_at: r.get(7)?,
                    updated_at: r.get(8)?,
                    deleted_at: r.get(9)?,
                })
            })?
            .filter_map(|x| x.ok())
            .collect();
        out
    };

    let item_ids: Vec<i64> = rows.iter().map(|r| r.item_id).collect();
    let ev = evidence_for(&conn, &item_ids);
    let empty_ev = json!({
        "registered": false, "referenced": false, "verified": false,
        "registeredAt": null, "referencedAt": null, "verifiedAt": null
    });
    let mut items_out = Vec::with_capacity(rows.len());
    for r in &rows {
        items_out.push(item_response(&conn, r, ev.get(&r.item_id).unwrap_or(&empty_ev))?);
    }

    let (_, state_counts, visible_state_counts, trashed_count) = counts_for(&conn, lid)?;
    let summary = summary_of(&conn, &raw)?;
    Ok(Json(json!({
        "loadout": summary,
        "total": total,
        "stateCounts": state_counts,
        "visibleStateCounts": visible_state_counts,
        "trashedCount": trashed_count,
        "items": items_out,
    })))
}

async fn patch_loadout(
    State(state): State<AppState>,
    Path(id_str): Path<String>,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    let lid = parse_pos_i64_str(&id_str, "id")?;
    let obj = as_object(&body, "请求体必须是对象")?;
    let expected_version = parse_pos_i64_val(obj.get("expectedVersion"), "expectedVersion")?;

    let mut conn = state.db.conn()?;
    let tx = conn.transaction()?;
    let cur = require_loadout(&tx, lid)?;
    if cur.version != expected_version {
        return Err(ApiError(
            AppError::conflict("清单已被修改（expectedVersion 过期）")
                .with_details(json!({ "code": "LOADOUT_VERSION_CONFLICT" })),
        ));
    }
    let next_name = if obj.contains_key("name") {
        validate_name(obj.get("name"))?
    } else {
        cur.name.clone()
    };
    let next_note = if obj.contains_key("note") {
        validate_note(obj.get("note"))?
    } else {
        cur.note.clone()
    };
    let next_sort = if let Some(v) = obj.get("sort") {
        v.as_i64()
            .ok_or_else(|| AppError::invalid("sort 必须是整数"))?
    } else {
        cur.sort
    };
    let next_cover = if let Some(v) = obj.get("coverImageId") {
        validate_cover_image(&tx, lid, v)?
    } else {
        cur.cover_image_id
    };
    let next_avatar_ver = if obj.contains_key("avatarVersion") {
        validate_avatar_version(obj.get("avatarVersion"))?
    } else {
        cur.avatar_version.clone()
    };

    if next_name != cur.name
        || next_note != cur.note
        || next_sort != cur.sort
        || next_cover != cur.cover_image_id
        || next_avatar_ver != cur.avatar_version
    {
        let at = now_iso();
        let next_ver = cur.version + 1;
        let res = tx.execute(
            "UPDATE loadouts SET name=?1, note=?2, sort=?3, cover_image_id=?4, avatar_version=?5, \
             version=?6, updated_at=?7 WHERE id=?8 AND version=?9",
            params![
                next_name,
                next_note,
                next_sort,
                next_cover,
                next_avatar_ver,
                next_ver,
                at,
                lid,
                expected_version
            ],
        );
        match res {
            Ok(0) => {
                return Err(ApiError(
                    AppError::conflict("清单已被修改（CAS 失败）")
                        .with_details(json!({ "code": "LOADOUT_VERSION_CONFLICT" })),
                ));
            }
            Err(e) => {
                if e.to_string().contains("UNIQUE") {
                    return Err(ApiError(
                        AppError::conflict("同名清单已存在")
                            .with_details(json!({ "code": "LOADOUT_NAME_TAKEN" })),
                    ));
                }
                return Err(ApiError(AppError::internal(e.to_string())));
            }
            Ok(_) => {}
        }
        write_audit_log(
            &tx,
            "user",
            "loadout.update",
            "loadout",
            Some(&lid.to_string()),
            Some(json!({ "name": cur.name, "note": cur.note, "sort": cur.sort, "version": cur.version })),
            Some(json!({ "name": next_name, "note": next_note, "sort": next_sort, "version": next_ver })),
        );
    }
    let updated = require_loadout(&tx, lid)?;
    let summary = summary_of(&tx, &updated)?;
    tx.commit()?;
    Ok(Json(json!({ "loadout": summary })))
}

async fn delete_loadout(
    State(state): State<AppState>,
    Path(id_str): Path<String>,
) -> ApiResult<Json<Value>> {
    let lid = parse_pos_i64_str(&id_str, "id")?;
    let mut conn = state.db.conn()?;
    let tx = conn.transaction()?;
    let cur = require_loadout(&tx, lid)?;
    tx.execute("DELETE FROM loadouts WHERE id = ?1", [lid])?;
    write_audit_log(
        &tx,
        "user",
        "loadout.delete",
        "loadout",
        Some(&lid.to_string()),
        Some(json!({ "avatarId": cur.avatar_id, "name": cur.name })),
        None,
    );
    tx.commit()?;
    Ok(Json(json!({ "deleted": true })))
}

fn read_item_row(conn: &Connection, lid: i64, iid: i64) -> Result<Option<RawItem>, AppError> {
    conn.query_row(
        "SELECT loadout_id, item_id, state, note, package_pin_json, position, version, created_at, updated_at, deleted_at \
         FROM loadout_items WHERE loadout_id = ?1 AND item_id = ?2",
        params![lid, iid],
        |r| {
            Ok(RawItem {
                loadout_id: r.get(0)?,
                item_id: r.get(1)?,
                state: r.get(2)?,
                note: r.get(3)?,
                package_pin_json: r.get(4)?,
                position: r.get(5)?,
                version: r.get(6)?,
                created_at: r.get(7)?,
                updated_at: r.get(8)?,
                deleted_at: r.get(9)?,
            })
        },
    )
    .optional()
    .map_err(|e| AppError::internal(e.to_string()))
}

async fn add_items(
    State(state): State<AppState>,
    Path(id_str): Path<String>,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    let lid = parse_pos_i64_str(&id_str, "id")?;
    let obj = as_object(&body, "请求体必须是对象")?;
    let raw_ids = obj
        .get("itemIds")
        .and_then(|v| v.as_array())
        .ok_or_else(|| AppError::invalid("itemIds 必须为 1..200 个"))?;
    if raw_ids.is_empty() || raw_ids.len() > 200 {
        return Err(ApiError(AppError::invalid("itemIds 必须为 1..200 个")));
    }
    let mut ids: Vec<i64> = Vec::new();
    for v in raw_ids {
        let id = parse_pos_i64_val(Some(v), "itemIds[]")?;
        if !ids.contains(&id) {
            ids.push(id);
        }
    }
    let state_in = match obj.get("state") {
        Some(v) if !v.is_null() => Some(validate_state(
            v.as_str().ok_or_else(|| AppError::invalid("state 非法"))?,
        )?),
        _ => None,
    };
    let note_present = obj.contains_key("note");
    let note_in = if note_present {
        validate_note(obj.get("note"))?
    } else {
        None
    };

    let mut conn = state.db.conn()?;
    let tx = conn.transaction()?;
    require_loadout(&tx, lid)?;
    let ph = ids.iter().map(|_| "?").collect::<Vec<_>>().join(",");
    let pv: Vec<rusqlite::types::Value> =
        ids.iter().map(|&i| rusqlite::types::Value::Integer(i)).collect();
    let found_count: i64 = tx.query_row(
        &format!("SELECT COUNT(*) FROM items WHERE id IN ({ph})"),
        rusqlite::params_from_iter(pv.iter()),
        |r| r.get(0),
    )?;
    if found_count as usize != ids.len() {
        return Err(ApiError(AppError::not_found("条目不存在")));
    }

    let at = now_iso();
    let mut added = 0i64;
    let mut revived = 0i64;
    let mut existing = 0i64;
    for &iid in &ids {
        let cur = read_item_row(&tx, lid, iid)?;
        match cur {
            None => {
                tx.execute(
                    "INSERT INTO loadout_items(loadout_id, item_id, state, note, position, version, created_at, updated_at, deleted_at) \
                     VALUES (?1, ?2, ?3, ?4, 0, 1, ?5, ?5, NULL)",
                    params![lid, iid, state_in.unwrap_or("planned"), note_in, at],
                )?;
                added += 1;
            }
            Some(ref r) if r.deleted_at.is_none() => {
                existing += 1;
            }
            Some(ref r) => {
                let pos: i64 = tx.query_row(
                    "SELECT COALESCE(MAX(position), -1) + 1 FROM loadout_items WHERE loadout_id = ?1 AND deleted_at IS NULL",
                    [lid],
                    |row| row.get(0),
                )?;
                let next_note = if note_present {
                    note_in.clone()
                } else {
                    r.note.clone()
                };
                let changed = tx.execute(
                    "UPDATE loadout_items SET deleted_at = NULL, state = ?1, note = ?2, position = ?3, \
                     version = version + 1, updated_at = ?4 \
                     WHERE loadout_id = ?5 AND item_id = ?6 AND deleted_at IS NOT NULL",
                    params![state_in.unwrap_or("planned"), next_note, pos, at, lid, iid],
                )?;
                if changed != 1 {
                    return Err(ApiError(
                        AppError::conflict("清单项已被修改（复活 CAS 失败）")
                            .with_details(json!({ "code": "LOADOUT_ITEM_VERSION_CONFLICT" })),
                    ));
                }
                revived += 1;
            }
        }
    }
    let ev = evidence_for(&tx, &ids);
    let empty_ev = json!({
        "registered": false, "referenced": false, "verified": false,
        "registeredAt": null, "referencedAt": null, "verifiedAt": null
    });
    let mut items_out = Vec::with_capacity(ids.len());
    for &iid in &ids {
        if let Some(row) = read_item_row(&tx, lid, iid)? {
            items_out.push(item_response(&tx, &row, ev.get(&iid).unwrap_or(&empty_ev))?);
        }
    }
    write_audit_log(
        &tx,
        "user",
        "loadout.item.add",
        "loadout",
        Some(&lid.to_string()),
        None,
        Some(json!({ "itemIds": ids, "added": added, "revived": revived, "existing": existing })),
    );
    tx.commit()?;
    Ok(Json(json!({
        "added": added,
        "revived": revived,
        "existing": existing,
        "items": items_out,
    })))
}

async fn reorder_items(
    State(state): State<AppState>,
    Path(id_str): Path<String>,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    let lid = parse_pos_i64_str(&id_str, "id")?;
    let obj = as_object(&body, "请求体必须是对象")?;
    let raw_ids = obj
        .get("itemIds")
        .and_then(|v| v.as_array())
        .ok_or_else(|| AppError::invalid("itemIds 必须是数组"))?;
    let mut ids = Vec::with_capacity(raw_ids.len());
    let mut seen = HashSet::new();
    for v in raw_ids {
        let id = parse_pos_i64_val(Some(v), "itemIds[]")?;
        if !seen.insert(id) {
            return Err(ApiError(AppError::invalid("itemIds 不能重复")));
        }
        ids.push(id);
    }

    let mut conn = state.db.conn()?;
    let tx = conn.transaction()?;
    require_loadout(&tx, lid)?;
    let mut stmt = tx.prepare(
        "SELECT li.loadout_id, li.item_id, li.state, li.note, li.package_pin_json, \
                li.position, li.version, li.created_at, li.updated_at, li.deleted_at, i.status \
         FROM loadout_items li JOIN items i ON i.id = li.item_id \
         WHERE li.loadout_id = ?1 AND li.deleted_at IS NULL ORDER BY li.position, li.item_id",
    )?;
    let active: Vec<(RawItem, String)> = stmt
        .query_map([lid], |r| {
            Ok((
                RawItem {
                    loadout_id: r.get(0)?,
                    item_id: r.get(1)?,
                    state: r.get(2)?,
                    note: r.get(3)?,
                    package_pin_json: r.get(4)?,
                    position: r.get(5)?,
                    version: r.get(6)?,
                    created_at: r.get(7)?,
                    updated_at: r.get(8)?,
                    deleted_at: r.get(9)?,
                },
                r.get::<_, String>(10)?,
            ))
        })?
        .filter_map(|x| x.ok())
        .collect();
    drop(stmt);

    let by_id: HashMap<i64, &RawItem> = active.iter().map(|(r, _)| (r.item_id, r)).collect();
    for &id in &ids {
        if !by_id.contains_key(&id) {
            return Err(ApiError(AppError::invalid(
                "itemIds 含不属于该清单的活跃行",
            )));
        }
    }
    let visible: Vec<i64> = active
        .iter()
        .filter(|(_, s)| s != "trashed")
        .map(|(r, _)| r.item_id)
        .collect();
    let hidden: Vec<i64> = active
        .iter()
        .filter(|(_, s)| s == "trashed")
        .map(|(r, _)| r.item_id)
        .collect();

    if !(visible.is_empty() && ids.is_empty()) {
        let vis_set: HashSet<i64> = visible.iter().copied().collect();
        let is_vis_shape = ids.len() == visible.len() && ids.iter().all(|id| vis_set.contains(id));
        let is_full_shape = ids.len() == active.len();
        if !is_vis_shape && !is_full_shape {
            return Err(ApiError(AppError::invalid(
                "reorder 形状非法（少行/多行/含墓碑行）",
            )));
        }
        let mut order = ids.clone();
        if is_vis_shape {
            order.extend(hidden);
        }
        let at = now_iso();
        for (idx, item_id) in order.iter().enumerate() {
            let row = by_id[item_id];
            if row.position == idx as i64 {
                continue;
            }
            let changed = tx.execute(
                "UPDATE loadout_items SET position = ?1, version = version + 1, updated_at = ?2 \
                 WHERE loadout_id = ?3 AND item_id = ?4 AND version = ?5 AND deleted_at IS NULL",
                params![idx as i64, at, lid, item_id, row.version],
            )?;
            if changed != 1 {
                return Err(ApiError(
                    AppError::conflict("清单项已被修改（reorder CAS 失败）")
                        .with_details(json!({ "code": "LOADOUT_ITEM_VERSION_CONFLICT" })),
                ));
            }
        }
        write_audit_log(
            &tx,
            "user",
            "loadout.item.reorder",
            "loadout",
            Some(&lid.to_string()),
            None,
            Some(json!({ "itemIds": order })),
        );
    }

    let mut reload_stmt = tx.prepare(
        "SELECT li.loadout_id, li.item_id, li.state, li.note, li.package_pin_json, \
                li.position, li.version, li.created_at, li.updated_at, li.deleted_at \
         FROM loadout_items li WHERE li.loadout_id = ?1 AND li.deleted_at IS NULL \
         ORDER BY li.position, li.item_id",
    )?;
    let reloaded: Vec<RawItem> = reload_stmt
        .query_map([lid], |r| {
            Ok(RawItem {
                loadout_id: r.get(0)?,
                item_id: r.get(1)?,
                state: r.get(2)?,
                note: r.get(3)?,
                package_pin_json: r.get(4)?,
                position: r.get(5)?,
                version: r.get(6)?,
                created_at: r.get(7)?,
                updated_at: r.get(8)?,
                deleted_at: r.get(9)?,
            })
        })?
        .filter_map(|x| x.ok())
        .collect();
    drop(reload_stmt);
    let r_ids: Vec<i64> = reloaded.iter().map(|r| r.item_id).collect();
    let ev = evidence_for(&tx, &r_ids);
    let empty_ev = json!({
        "registered": false, "referenced": false, "verified": false,
        "registeredAt": null, "referencedAt": null, "verifiedAt": null
    });
    let mut items_out = Vec::with_capacity(reloaded.len());
    for r in &reloaded {
        items_out.push(item_response(&tx, r, ev.get(&r.item_id).unwrap_or(&empty_ev))?);
    }
    tx.commit()?;
    Ok(Json(json!({ "items": items_out })))
}

fn pin_unit_for_item(
    conn: &Connection,
    loadout_id: i64,
    item_id: i64,
    unit_id: i64,
    confirm_avatar_version: bool,
) -> Result<String, AppError> {
    let row = conn
        .query_row(
            "SELECT u.asset_id, u.rel_path, u.name, u.policy, u.importable, \
                    a.sha256, a.sha256_state, a.status, a.size, a.path, a.mtime, s.version_key, l.avatar_version \
             FROM asset_units u \
             JOIN assets a ON a.id = u.asset_id \
             JOIN items i ON i.id = u.item_id AND i.status <> 'trashed' \
             JOIN loadouts l ON l.id = ?3 \
             LEFT JOIN asset_signatures s ON s.asset_id = a.id \
             WHERE u.id = ?1 AND u.item_id = ?2 AND a.item_id = u.item_id \
               AND NOT EXISTS (SELECT 1 FROM item_avatars ia WHERE ia.item_id = u.item_id AND ia.avatar_id = l.avatar_id AND ia.match = 'exclude')",
            params![unit_id, item_id, loadout_id],
            |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, i64>(4)?,
                    r.get::<_, Option<String>>(5)?,
                    r.get::<_, String>(6)?,
                    r.get::<_, String>(7)?,
                    r.get::<_, i64>(8)?,
                    r.get::<_, String>(9)?,
                    r.get::<_, Option<String>>(10)?,
                    r.get::<_, Option<String>>(11)?,
                    r.get::<_, Option<String>>(12)?,
                ))
            },
        )
        .optional()
        .map_err(|e| AppError::internal(e.to_string()))?
        .ok_or_else(|| AppError::not_found("package unit does not belong to this item"))?;

    if row.4 == 0 || row.3 == "incompatible" || row.7 != "present" {
        return Err(AppError::invalid("package unit is unavailable for import"));
    }
    let sha = row.5.as_deref().unwrap_or("");
    if row.6 != "ok" || !is_hex64(sha) {
        return Err(AppError::conflict("package source has no current verified SHA-256")
            .with_details(json!({ "code": "PACKAGE_HASH_UNVERIFIED" })));
    }
    let meta = std::fs::symlink_metadata(&row.9).map_err(|_| {
        AppError::conflict("package source file is unavailable")
            .with_details(json!({ "code": "PACKAGE_SOURCE_STALE" }))
    })?;
    let mtime_iso = meta.modified().ok().map(system_time_iso);
    if !meta.is_file() || meta.len() as i64 != row.8 || row.10.is_none() || mtime_iso != row.10 {
        return Err(AppError::conflict("package source changed since it was verified")
            .with_details(json!({ "code": "PACKAGE_SOURCE_STALE" })));
    }
    let mut pin = json!({
        "assetId": row.0,
        "relPath": row.1,
        "sha256": sha.to_ascii_lowercase(),
        "size": row.8,
        "label": format!("{} › {}", base_name(&row.9), row.1),
        "versionKey": row.11,
        "avatarVersion": row.12,
    });
    if confirm_avatar_version && row.12.is_some() {
        pin["confirmedForAvatarVersion"] = Value::Bool(true);
    }
    Ok(pin.to_string())
}

async fn patch_item(
    State(state): State<AppState>,
    Path((id_str, item_id_str)): Path<(String, String)>,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    let lid = parse_pos_i64_str(&id_str, "loadoutId")?;
    let iid = parse_pos_i64_str(&item_id_str, "itemId")?;
    let obj = as_object(&body, "请求体必须是对象")?;
    let expected_version = parse_pos_i64_val(obj.get("expectedVersion"), "expectedVersion")?;
    let confirm_av = match obj.get("confirmAvatarVersion") {
        None => false,
        Some(Value::Bool(b)) => *b,
        _ => return Err(ApiError(AppError::invalid("confirmAvatarVersion must be boolean"))),
    };

    let mut conn = state.db.conn()?;
    let tx = conn.transaction()?;
    require_loadout(&tx, lid)?;
    let cur = read_item_row(&tx, lid, iid)?
        .filter(|r| r.deleted_at.is_none())
        .ok_or_else(|| AppError::not_found("清单项不存在"))?;
    if cur.version != expected_version {
        return Err(ApiError(
            AppError::conflict("清单项已被修改（expectedVersion 过期）")
                .with_details(json!({ "code": "LOADOUT_ITEM_VERSION_CONFLICT" })),
        ));
    }

    let next_state = match obj.get("state") {
        Some(v) if !v.is_null() => validate_state(
            v.as_str().ok_or_else(|| AppError::invalid("state 非法"))?,
        )?
        .to_string(),
        _ => cur.state.clone(),
    };
    let next_note = if obj.contains_key("note") {
        validate_note(obj.get("note"))?
    } else {
        cur.note.clone()
    };
    let next_pos = match obj.get("position") {
        Some(v) => {
            let n = v
                .as_i64()
                .ok_or_else(|| AppError::invalid("position 必须是非负整数"))?;
            if n < 0 {
                return Err(ApiError(AppError::invalid("position 必须是非负整数")));
            }
            n
        }
        None => cur.position,
    };
    let next_pin = if let Some(v) = obj.get("packageUnitId") {
        if v.is_null() {
            None
        } else {
            let unit_id = parse_pos_i64_val(Some(v), "packageUnitId")?;
            Some(pin_unit_for_item(&tx, lid, iid, unit_id, confirm_av)?)
        }
    } else {
        cur.package_pin_json.clone()
    };

    if next_state != cur.state
        || next_note != cur.note
        || next_pos != cur.position
        || next_pin != cur.package_pin_json
    {
        let at = now_iso();
        let next_ver = cur.version + 1;
        let changed = tx.execute(
            "UPDATE loadout_items SET state=?1, note=?2, position=?3, package_pin_json=?4, \
             version=?5, updated_at=?6 WHERE loadout_id=?7 AND item_id=?8 AND version=?9 AND deleted_at IS NULL",
            params![next_state, next_note, next_pos, next_pin, next_ver, at, lid, iid, expected_version],
        )?;
        if changed != 1 {
            return Err(ApiError(
                AppError::conflict("清单项已被修改（CAS 失败）")
                    .with_details(json!({ "code": "LOADOUT_ITEM_VERSION_CONFLICT" })),
            ));
        }
        if next_pin != cur.package_pin_json {
            let _ = tx.execute(
                "UPDATE loadouts SET version = version + 1, updated_at = ?1 WHERE id = ?2",
                params![at, lid],
            );
        }
        write_audit_log(
            &tx,
            "user",
            "loadout.item.update",
            "loadout_item",
            Some(&format!("{lid}:{iid}")),
            Some(json!({ "state": cur.state, "note": cur.note, "position": cur.position, "version": cur.version })),
            Some(json!({ "state": next_state, "note": next_note, "position": next_pos, "version": next_ver })),
        );
    }

    let updated = read_item_row(&tx, lid, iid)?
        .ok_or_else(|| AppError::not_found("清单项不存在"))?;
    let ev = evidence_for(&tx, &[iid]);
    let empty_ev = json!({
        "registered": false, "referenced": false, "verified": false,
        "registeredAt": null, "referencedAt": null, "verifiedAt": null
    });
    let resp = item_response(&tx, &updated, ev.get(&iid).unwrap_or(&empty_ev))?;
    tx.commit()?;
    Ok(Json(json!({ "item": resp })))
}

async fn remove_item(
    State(state): State<AppState>,
    Path((id_str, item_id_str)): Path<(String, String)>,
) -> ApiResult<Json<Value>> {
    let lid = parse_pos_i64_str(&id_str, "loadoutId")?;
    let iid = parse_pos_i64_str(&item_id_str, "itemId")?;
    let mut conn = state.db.conn()?;
    let tx = conn.transaction()?;
    require_loadout(&tx, lid)?;
    let exists: Option<i64> = tx
        .query_row("SELECT 1 FROM items WHERE id = ?1", [iid], |r| r.get(0))
        .optional()?;
    if exists.is_none() {
        return Err(ApiError(AppError::not_found("条目不存在")));
    }
    let at = now_iso();
    let changed = tx.execute(
        "UPDATE loadout_items SET deleted_at = ?1, version = version + 1, updated_at = ?1 \
         WHERE loadout_id = ?2 AND item_id = ?3 AND deleted_at IS NULL",
        params![at, lid, iid],
    )?;
    if changed == 1 {
        write_audit_log(
            &tx,
            "user",
            "loadout.item.remove",
            "loadout_item",
            Some(&format!("{lid}:{iid}")),
            None,
            Some(json!({ "deletedAt": at })),
        );
    }
    tx.commit()?;
    Ok(Json(json!({ "removed": if changed == 1 { 1 } else { 0 } })))
}

fn inspect_outfit(
    conn: &Connection,
    loadout_id: i64,
    project_path: Option<&str>,
) -> ApiResult<(Value, Vec<(i64, i64, i64)>)> {
    let outfit = require_loadout(conn, loadout_id)?;
    let mut m_stmt = conn.prepare(
        "SELECT li.item_id, li.version, li.package_pin_json, i.status, ia.match \
         FROM loadout_items li JOIN items i ON i.id = li.item_id \
         LEFT JOIN item_avatars ia ON ia.item_id = i.id AND ia.avatar_id = ?1 \
         WHERE li.loadout_id = ?2 AND li.deleted_at IS NULL ORDER BY li.position, li.item_id",
    )?;
    let members: Vec<(i64, i64, Option<String>, String, Option<String>)> = m_stmt
        .query_map(params![outfit.avatar_id, loadout_id], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
        })?
        .filter_map(|x| x.ok())
        .collect();

    let mut f_stmt = conn.prepare(
        "SELECT a.id, a.item_id, a.path, a.size, a.mtime, a.container, a.sha256, a.sha256_state, s.version_key \
         FROM loadout_items li JOIN items i ON i.id = li.item_id AND i.status <> 'trashed' \
         JOIN assets a ON a.item_id = i.id LEFT JOIN asset_signatures s ON s.asset_id = a.id \
         WHERE li.loadout_id = ?1 AND li.deleted_at IS NULL AND a.status = 'present'",
    )?;
    let files: Vec<(i64, i64, String, i64, Option<String>, String, Option<String>, String, Option<String>)> =
        f_stmt
            .query_map([loadout_id], |r| {
                Ok((
                    r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?,
                    r.get(5)?, r.get(6)?, r.get(7)?, r.get(8)?,
                ))
            })?
            .filter_map(|x| x.ok())
            .collect();

    let mut avail: HashMap<i64, (bool, bool)> = HashMap::new();
    let mut files_by_id: HashMap<i64, &_> = HashMap::new();
    let mut files_by_item: HashMap<i64, Vec<&_>> = HashMap::new();
    for f in &files {
        let meta = std::fs::metadata(&f.2).ok();
        let local = match meta.as_ref() {
            Some(m) if f.5 == "dir" => m.is_dir(),
            Some(m) => m.is_file(),
            None => false,
        };
        let fp = match meta.as_ref() {
            Some(m) if m.is_file() => {
                m.len() as i64 == f.3
                    && f.4.is_some()
                    && m.modified().ok().map(system_time_iso) == f.4
                    && f.7 == "ok"
                    && f.6.as_deref().map(is_hex64).unwrap_or(false)
            }
            _ => false,
        };
        avail.insert(f.0, (local, fp));
        files_by_id.insert(f.0, f);
        files_by_item.entry(f.1).or_default().push(f);
    }

    let mut u_stmt = conn.prepare(
        "SELECT u.id, u.asset_id, u.rel_path, u.policy, u.avatar_json, u.item_id \
         FROM loadout_items li JOIN items i ON i.id = li.item_id AND i.status <> 'trashed' \
         JOIN assets a ON a.item_id = i.id AND a.status = 'present' \
         JOIN asset_units u ON u.asset_id = a.id AND u.item_id = i.id \
         WHERE li.loadout_id = ?1 AND li.deleted_at IS NULL AND u.importable = 1 \
         ORDER BY a.id, u.rel_path, u.id",
    )?;
    let mut units_by_item: HashMap<i64, Vec<(i64, i64, String, String, Option<String>)>> =
        HashMap::new();
    let unit_rows = u_stmt
        .query_map([loadout_id], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, Option<String>>(4)?,
                r.get::<_, i64>(5)?,
            ))
        })?
        .filter_map(|x| x.ok());
    for (uid, aid, rel, pol, avj, iid) in unit_rows {
        units_by_item.entry(iid).or_default().push((uid, aid, rel, pol, avj));
    }

    // Verified state lookup from loadout_import_plans if project_path supplied
    let mut verified_pins: HashSet<(i64, String, String)> = HashSet::new();
    let mut imported_pins: HashSet<(i64, String, String)> = HashSet::new();
    if let Some(proj) = project_path {
        let proj_key = av_core::pathnorm::path_key(proj);
        if let Ok(mut stmt) = conn.prepare(
            "SELECT pi.asset_id, au.rel_path, r.status, COALESCE(NULLIF(r.project_path, ''), p.project_path), \
                    a.sha256 \
             FROM loadout_import_plans lip \
             JOIN import_plans p ON p.id = lip.plan_id \
             JOIN import_runs r ON r.plan_id = p.id \
             JOIN import_run_items ri ON ri.run_id = r.id \
             JOIN import_plan_items pi ON pi.id = ri.plan_item_id \
             JOIN asset_units au ON au.id = pi.unit_id \
             JOIN assets a ON a.id = pi.asset_id \
             WHERE lip.loadout_id = ?1",
        ) {
            if let Ok(rows) = stmt.query_map([loadout_id], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, Option<String>>(3)?,
                    r.get::<_, Option<String>>(4)?,
                ))
            }) {
                for (aid, rel, st, rp, sha) in rows.flatten() {
                    if let (Some(rp), Some(sha)) = (rp, sha) {
                        if av_core::pathnorm::path_key(&rp) == proj_key {
                            let k = (aid, rel, sha.to_ascii_lowercase());
                            if st == "verified" {
                                verified_pins.insert(k);
                            } else if st == "partial_success" || st == "executing" {
                                imported_pins.insert(k);
                            }
                        }
                    }
                }
            }
        }
    }

    let mut auto_picks: Vec<(i64, i64, i64)> = Vec::new();
    let mut items_out = Vec::with_capacity(members.len());
    let mut local_ready = 0i64;
    let mut import_ready = 0i64;
    let mut verified_count = 0i64;

    for (item_id, member_ver, pin_raw, item_status, avatar_match) in members {
        let pin_val: Value = safe_json(pin_raw.as_deref());
        let unpinned = pin_raw.is_none();
        let excluded = avatar_match.as_deref() == Some("exclude");
        let pin_asset_id = pin_val.get("assetId").and_then(|v| v.as_i64());
        let pin_rel = pin_val.get("relPath").and_then(|v| v.as_str()).unwrap_or("");
        let pin_sha = pin_val
            .get("sha256")
            .and_then(|v| v.as_str())
            .map(|s| s.to_ascii_lowercase())
            .unwrap_or_default();
        let pin_size = pin_val.get("size").and_then(|v| v.as_i64()).unwrap_or(-1);

        let local_available = if let Some(paid) = pin_asset_id {
            files_by_id
                .get(&paid)
                .map(|f| f.1 == item_id && avail.get(&paid).map(|a| a.0).unwrap_or(false))
                .unwrap_or(false)
        } else {
            files_by_item
                .get(&item_id)
                .map(|fs| fs.iter().any(|f| avail.get(&f.0).map(|a| a.0).unwrap_or(false)))
                .unwrap_or(false)
        };
        if local_available {
            local_ready += 1;
        }

        let candidates: Vec<&(i64, i64, String, String, Option<String>)> = units_by_item
            .get(&item_id)
            .map(|us| {
                us.iter()
                    .filter(|u| avail.get(&u.1).map(|a| a.1).unwrap_or(false))
                    .collect()
            })
            .unwrap_or_default();

        let confirmed_av = |av_json: Option<&str>| -> bool {
            let v: Value = safe_json(av_json);
            v.as_array()
                .map(|arr| {
                    arr.iter().any(|e| {
                        e.get("avatarId").and_then(|x| x.as_i64()) == Some(outfit.avatar_id)
                            && e.get("level").and_then(|x| x.as_str()) == Some("confirmed")
                    })
                })
                .unwrap_or(false)
        };

        let mut options = Vec::with_capacity(candidates.len());
        let mut pinned_unit_id: Option<i64> = None;
        let mut pinned_compat: Option<&str> = None;
        for u in &candidates {
            let f = files_by_id[&u.1];
            let label = if u.2.is_empty() {
                base_name(&f.2)
            } else {
                format!("{} › {}", base_name(&f.2), u.2)
            };
            let compat = if excluded {
                "incompatible"
            } else if confirmed_av(u.4.as_deref()) && outfit.avatar_version.is_none() {
                "confirmed"
            } else {
                "needs_confirmation"
            };
            options.push(json!({
                "unitId": u.0,
                "assetId": f.0,
                "label": label,
                "compatibility": compat,
                "versionKey": f.8,
            }));
            if !unpinned
                && pin_asset_id == Some(u.1)
                && pin_rel == u.2
                && pin_size == f.3
                && f.6.as_deref().map(|s| s.eq_ignore_ascii_case(&pin_sha)).unwrap_or(false)
            {
                pinned_unit_id = Some(u.0);
                pinned_compat = Some(compat);
            }
        }

        let compat = if excluded {
            "incompatible"
        } else if pinned_unit_id.is_some()
            && outfit.avatar_version.is_some()
            && pin_val.get("avatarVersion").and_then(|v| v.as_str()) == outfit.avatar_version.as_deref()
            && pin_val.get("confirmedForAvatarVersion").and_then(|v| v.as_bool()) == Some(true)
        {
            "confirmed"
        } else if let Some(pc) = pinned_compat {
            pc
        } else if options.len() == 1 {
            options[0]
                .get("compatibility")
                .and_then(|v| v.as_str())
                .unwrap_or("needs_confirmation")
        } else {
            "needs_confirmation"
        };

        if unpinned
            && !excluded
            && candidates.len() == 1
            && candidates[0].3 == "single_unitypackage"
            && confirmed_av(candidates[0].4.as_deref())
        {
            auto_picks.push((item_id, candidates[0].0, member_ver));
        }

        let state_str = if item_status == "trashed" || !local_available {
            "missing"
        } else if !unpinned {
            if pinned_unit_id.is_some() {
                "ready"
            } else {
                "changed"
            }
        } else if !options.is_empty() {
            "needs_choice"
        } else {
            "unindexed"
        };
        if state_str == "ready" && compat != "incompatible" {
            import_ready += 1;
        }
        let mut import_state = "pending";
        let mut is_verified = false;
        if project_path.is_some() && state_str == "ready" {
            if let Some(paid) = pin_asset_id {
                let k = (paid, pin_rel.to_string(), pin_sha.clone());
                if verified_pins.contains(&k) {
                    import_state = "verified";
                    is_verified = true;
                    verified_count += 1;
                } else if imported_pins.contains(&k) {
                    import_state = "partial_success";
                }
            }
        }
        let evidence = if excluded {
            Some("素材已被标为不适配此 Avatar")
        } else if state_str == "changed" {
            Some("已锁定的包或文件指纹发生变化，请重新选择")
        } else if state_str == "unindexed" {
            Some("请先分析包内结构并完成文件指纹计算")
        } else if outfit.avatar_version.is_some() && compat != "confirmed" {
            Some("目标 Avatar 版本待确认")
        } else if state_str == "needs_choice" && options.len() > 1 {
            Some("有多个包可选，请指定这套搭配使用的包")
        } else {
            None
        };

        let mut item_json = json!({
            "itemId": item_id,
            "state": state_str,
            "compatibility": compat,
            "pin": if unpinned { Value::Null } else { pin_val },
            "unitId": pinned_unit_id,
            "options": options,
            "verified": is_verified,
            "localAvailable": local_available,
        });
        if project_path.is_some() {
            item_json["importState"] = json!(import_state);
        }
        if let Some(ev) = evidence {
            item_json["evidence"] = json!(ev);
        }
        items_out.push(item_json);
    }

    let check = json!({
        "loadoutId": loadout_id,
        "version": outfit.version,
        "avatarVersion": outfit.avatar_version,
        "total": items_out.len(),
        "localReady": local_ready,
        "importReady": import_ready,
        "verified": verified_count,
        "items": items_out,
    });
    Ok((check, auto_picks))
}

async fn check_outfit(
    State(state): State<AppState>,
    Path(id_str): Path<String>,
    Query(q): Query<HashMap<String, String>>,
) -> ApiResult<Response> {
    let lid = parse_pos_i64_str(&id_str, "搭配编号")?;
    let project_path = q
        .get("projectPath")
        .map(|s| s.trim())
        .filter(|s| !s.is_empty());
    let conn = state.db.conn()?;
    let (check, _) = inspect_outfit(&conn, lid, project_path)?;
    Ok((
        StatusCode::OK,
        [(header::CACHE_CONTROL, "no-store")],
        Json(check),
    )
        .into_response())
}

async fn collect_outfit(
    State(state): State<AppState>,
    Path(id_str): Path<String>,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    let lid = parse_pos_i64_str(&id_str, "搭配编号")?;
    let obj = as_object(&body, "请先刷新搭配方案")?;
    let expected_version = parse_pos_i64_val(obj.get("expectedVersion"), "请先刷新搭配方案")?;
    let project_path = obj
        .get("projectPath")
        .and_then(|v| v.as_str())
        .map(|s| s.trim())
        .filter(|s| !s.is_empty());

    let mut conn = state.db.conn()?;
    let cur = require_loadout(&conn, lid)?;
    if cur.version != expected_version {
        return Err(ApiError(
            AppError::conflict("搭配方案已更新，请刷新后重试")
                .with_details(json!({ "code": "LOADOUT_VERSION_CONFLICT" })),
        ));
    }
    let (_, auto_picks) = inspect_outfit(&conn, lid, project_path)?;
    let tx = conn.transaction()?;
    let latest = require_loadout(&tx, lid)?;
    if latest.version != expected_version {
        return Err(ApiError(
            AppError::conflict("搭配方案已更新，请刷新后重试")
                .with_details(json!({ "code": "LOADOUT_VERSION_CONFLICT" })),
        ));
    }
    let mut collected = 0usize;
    for (item_id, unit_id, item_ver) in auto_picks {
        if let Ok(pin_json) = pin_unit_for_item(&tx, lid, item_id, unit_id, false) {
            let changed = tx.execute(
                "UPDATE loadout_items SET package_pin_json = ?1, version = version + 1, updated_at = ?2 \
                 WHERE loadout_id = ?3 AND item_id = ?4 AND version = ?5 AND deleted_at IS NULL",
                params![pin_json, now_iso(), lid, item_id, item_ver],
            )?;
            if changed == 1 {
                collected += 1;
            }
        }
    }
    if collected > 0 {
        tx.execute(
            "UPDATE loadouts SET version = version + 1, updated_at = ?1 WHERE id = ?2",
            params![now_iso(), lid],
        )?;
    }
    tx.commit()?;
    let (mut check, _) = inspect_outfit(&conn, lid, project_path)?;
    check["collected"] = json!(collected);
    Ok(Json(check))
}
