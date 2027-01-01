use super::common::*;
use crate::error::{ApiError, ApiResult};
use crate::state::AppState;
use av_core::archive::{list_unitypackage_assets, list_zip_entries};
use av_core::error::AppError;
use av_db::repo::now_iso;
use axum::extract::{Path, Query, State};
use axum::Json;
use rusqlite::{params, types::Value as SqlVal, Connection, OptionalExtension};
use serde_json::{json, Value};
use std::collections::{BTreeSet, HashMap};
use std::path::Path as StdPath;

const VALID_RELATIONS: &[&str] = &["a_newer", "b_newer", "same", "companion"];
const VALID_BASES: &[&str] = &["filename", "title", "manual"];
const VALID_STATES: &[&str] = &["candidate", "confirmed", "revoked"];

const LINK_SELECT_SQL: &str =
    "SELECT l.id, l.item_id, l.asset_a_id, l.asset_b_id, l.relation, l.basis, l.evidence_json, \
     l.state, l.version, l.created_at, l.updated_at, l.decided_at, \
     a.path AS a_path, a.size AS a_size, a.mtime AS a_mtime, \
     b.path AS b_path, b.size AS b_size, b.mtime AS b_mtime \
     FROM asset_version_links l JOIN assets a ON a.id=l.asset_a_id JOIN assets b ON b.id=l.asset_b_id";

fn link_row_to_dto(r: &rusqlite::Row<'_>) -> rusqlite::Result<Value> {
    let evidence_raw: Option<String> = r.get(6)?;
    let evidence = match evidence_raw {
        Some(s) => serde_json::from_str::<Value>(&s).unwrap_or(Value::String(s)),
        None => Value::Null,
    };
    let a_id: i64 = r.get(2)?;
    let b_id: i64 = r.get(3)?;
    Ok(json!({
        "id": r.get::<_, i64>(0)?,
        "itemId": r.get::<_, i64>(1)?,
        "assetAId": a_id,
        "assetBId": b_id,
        "relation": r.get::<_, String>(4)?,
        "basis": r.get::<_, String>(5)?,
        "evidence": evidence,
        "state": r.get::<_, String>(7)?,
        "version": r.get::<_, i64>(8)?,
        "createdAt": r.get::<_, String>(9)?,
        "updatedAt": r.get::<_, String>(10)?,
        "decidedAt": r.get::<_, Option<String>>(11)?,
        "assets": {
            "a": {
                "id": a_id,
                "path": r.get::<_, String>(12)?,
                "size": r.get::<_, i64>(13)?,
                "mtime": r.get::<_, Option<String>>(14)?,
            },
            "b": {
                "id": b_id,
                "path": r.get::<_, String>(15)?,
                "size": r.get::<_, i64>(16)?,
                "mtime": r.get::<_, Option<String>>(17)?,
            }
        }
    }))
}

fn get_link_dto(conn: &Connection, id: i64, item_id: i64) -> Result<Value, AppError> {
    let sql = format!("{LINK_SELECT_SQL} WHERE l.id=?1 AND l.item_id=?2");
    conn.query_row(&sql, params![id, item_id], link_row_to_dto)
        .optional()
        .map_err(|e| AppError::internal(e.to_string()))?
        .ok_or_else(|| AppError::not_found("版本关系不存在"))
}

pub async fn list_version_links(
    State(state): State<AppState>,
    Path(item_id): Path<i64>,
    Query(q): Query<HashMap<String, String>>,
) -> ApiResult<Json<Value>> {
    if item_id <= 0 {
        return Err(ApiError(AppError::invalid("itemId 非法")));
    }
    let state_filter = q.get("state").map(|s| s.as_str()).filter(|s| !s.is_empty());
    if let Some(st) = state_filter {
        if !VALID_STATES.contains(&st) {
            return Err(ApiError(AppError::invalid("state 非法")));
        }
    }
    let limit = to_i64_str(q.get("limit").map(|s| s.as_str()), 50).clamp(1, 200);
    let offset = to_i64_str(q.get("offset").map(|s| s.as_str()), 0).max(0);
    let conn = state.db.conn()?;
    let (where_sql, mut params_v) = if let Some(st) = state_filter {
        (
            " WHERE l.item_id=? AND a.status<>'trashed' AND b.status<>'trashed' AND l.state=?",
            vec![SqlVal::Integer(item_id), SqlVal::Text(st.to_string())],
        )
    } else {
        (
            " WHERE l.item_id=? AND a.status<>'trashed' AND b.status<>'trashed'",
            vec![SqlVal::Integer(item_id)],
        )
    };
    let count_sql = format!(
        "SELECT COUNT(*) FROM asset_version_links l JOIN assets a ON a.id=l.asset_a_id JOIN assets b ON b.id=l.asset_b_id{where_sql}"
    );
    let total: i64 = conn.query_row(&count_sql, rusqlite::params_from_iter(params_v.clone()), |r| r.get(0))?;
    params_v.push(SqlVal::Integer(limit));
    params_v.push(SqlVal::Integer(offset));
    let list_sql = format!("{LINK_SELECT_SQL}{where_sql} ORDER BY l.updated_at DESC, l.id DESC LIMIT ? OFFSET ?");
    let mut stmt = conn.prepare(&list_sql)?;
    let links: Vec<Value> = stmt
        .query_map(rusqlite::params_from_iter(params_v), link_row_to_dto)?
        .filter_map(|r| r.ok())
        .collect();
    Ok(Json(json!({ "itemId": item_id, "total": total, "links": links })))
}

pub async fn create_version_link(
    State(state): State<AppState>,
    Path(item_id): Path<i64>,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    if item_id <= 0 {
        return Err(ApiError(AppError::invalid("itemId 必须是正整数")));
    }
    let a = to_pos_i64_val(body.get("assetAId"))
        .ok_or_else(|| AppError::invalid("assetAId 必须是正整数"))?;
    let b = to_pos_i64_val(body.get("assetBId"))
        .ok_or_else(|| AppError::invalid("assetBId 必须是正整数"))?;
    if a == b {
        return Err(ApiError(AppError::invalid("assetAId 与 assetBId 不能相同")));
    }
    let relation = body
        .get("relation")
        .and_then(|v| v.as_str())
        .filter(|r| VALID_RELATIONS.contains(r))
        .ok_or_else(|| AppError::invalid("relation 非法"))?;
    let basis = body
        .get("basis")
        .and_then(|v| v.as_str())
        .unwrap_or("manual");
    if !VALID_BASES.contains(&basis) {
        return Err(ApiError(AppError::invalid("basis 非法")));
    }
    let evidence_json = body
        .get("evidence")
        .filter(|v| !v.is_null())
        .map(|v| v.to_string());

    let (asset_a_id, asset_b_id, norm_rel) = if a > b {
        let swapped = match relation {
            "a_newer" => "b_newer",
            "b_newer" => "a_newer",
            other => other,
        };
        (b, a, swapped)
    } else {
        (a, b, relation)
    };

    let mut conn = state.db.conn()?;
    let tx = conn.transaction()?;
    let item_exists: Option<i64> = tx
        .query_row("SELECT 1 FROM items WHERE id=?1", [item_id], |r| r.get(0))
        .optional()?;
    if item_exists.is_none() {
        return Err(ApiError(AppError::not_found("条目不存在")));
    }
    let rows: Vec<(i64, i64)> = tx
        .prepare("SELECT id, item_id FROM assets WHERE id IN (?1, ?2) AND status<>'trashed'")?
        .query_map(params![asset_a_id, asset_b_id], |r| Ok((r.get(0)?, r.get(1)?)))?
        .filter_map(|r| r.ok())
        .collect();
    if rows.len() != 2 {
        return Err(ApiError(AppError::not_found("资产不存在")));
    }
    for (_, owner) in &rows {
        if *owner != item_id {
            return Err(ApiError(AppError::invalid("两个资产必须属于同一 item")));
        }
    }
    let at = now_iso();
    if let Err(e) = tx.execute(
        "INSERT INTO asset_version_links(item_id,asset_a_id,asset_b_id,relation,basis,evidence_json,state,version,created_at,updated_at,decided_at) \
         VALUES (?1,?2,?3,?4,?5,?6,'candidate',1,?7,?7,NULL)",
        params![item_id, asset_a_id, asset_b_id, norm_rel, basis, evidence_json, at],
    ) {
        let msg = e.to_string();
        if msg.contains("UNIQUE") {
            return Err(ApiError(
                AppError::conflict("该资产对已有版本关系")
                    .with_details(json!({ "code": "VERSION_LINK_EXISTS" })),
            ));
        }
        return Err(ApiError(AppError::invalid("资产关系不合法（同 item 约束）")));
    }
    let id = tx.last_insert_rowid();
    tx.commit()?;
    Ok(Json(get_link_dto(&conn, id, item_id)?))
}

pub async fn patch_version_link(
    State(state): State<AppState>,
    Path((item_id, link_id)): Path<(i64, i64)>,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    if item_id <= 0 || link_id <= 0 {
        return Err(ApiError(AppError::invalid("itemId/linkId 必须是正整数")));
    }
    let expected_version = to_pos_i64_val(body.get("expectedVersion"))
        .ok_or_else(|| AppError::invalid("expectedVersion 必须是正整数"))?;
    let next_rel_in = body.get("relation").and_then(|v| v.as_str());
    if let Some(r) = next_rel_in {
        if !VALID_RELATIONS.contains(&r) {
            return Err(ApiError(AppError::invalid("relation 非法")));
        }
    }
    let next_state_in = body.get("state").and_then(|v| v.as_str());
    if let Some(s) = next_state_in {
        if !VALID_STATES.contains(&s) {
            return Err(ApiError(AppError::invalid("state 非法")));
        }
    }

    let mut conn = state.db.conn()?;
    let tx = conn.transaction()?;
    let cur = get_link_dto(&tx, link_id, item_id)?;
    let cur_ver = cur.get("version").and_then(|v| v.as_i64()).unwrap_or(0);
    if cur_ver != expected_version {
        return Err(ApiError(
            AppError::conflict("版本关系已被修改（expectedVersion 过期）")
                .with_details(json!({ "code": "VERSION_CONFLICT" })),
        ));
    }
    let cur_state = cur.get("state").and_then(|v| v.as_str()).unwrap_or("candidate");
    let cur_rel = cur.get("relation").and_then(|v| v.as_str()).unwrap_or("same");
    let cur_decided = cur.get("decidedAt").and_then(|v| v.as_str()).map(|s| s.to_string());
    let next_state = next_state_in.unwrap_or(cur_state);
    let next_rel = next_rel_in.unwrap_or(cur_rel);
    let state_changed = next_state != cur_state;
    let rel_changed = next_rel != cur_rel;
    if !state_changed && !rel_changed {
        return Ok(Json(cur));
    }
    let at = now_iso();
    let decided_at = if state_changed {
        Some(at.clone())
    } else {
        cur_decided
    };
    let next_ver = cur_ver + 1;
    let changes = tx.execute(
        "UPDATE asset_version_links SET relation=?1, state=?2, version=?3, updated_at=?4, decided_at=?5 \
         WHERE id=?6 AND item_id=?7 AND version=?8",
        params![next_rel, next_state, next_ver, at, decided_at, link_id, item_id, expected_version],
    )?;
    if changes != 1 {
        return Err(ApiError(
            AppError::conflict("版本关系已被修改（CAS 失败）")
                .with_details(json!({ "code": "VERSION_CONFLICT" })),
        ));
    }
    let action = if state_changed {
        match next_state {
            "confirmed" => "version_link.confirm",
            "revoked" => "version_link.revoke",
            _ => "version_link.reopen",
        }
    } else {
        "version_link.correct"
    };
    log_audit(
        &tx,
        action,
        "asset_version_link",
        Some(&link_id.to_string()),
        Some(json!({ "state": cur_state, "relation": cur_rel, "version": cur_ver })),
        Some(json!({ "state": next_state, "relation": next_rel, "version": next_ver })),
    );
    tx.commit()?;
    Ok(Json(get_link_dto(&conn, link_id, item_id)?))
}

pub async fn delete_version_link(
    State(state): State<AppState>,
    Path((item_id, link_id)): Path<(i64, i64)>,
) -> ApiResult<Json<Value>> {
    if item_id <= 0 || link_id <= 0 {
        return Err(ApiError(AppError::invalid("itemId/linkId 必须是正整数")));
    }
    let mut conn = state.db.conn()?;
    let tx = conn.transaction()?;
    let cur = get_link_dto(&tx, link_id, item_id)?;
    let changes = tx.execute(
        "DELETE FROM asset_version_links WHERE id=?1 AND item_id=?2",
        params![link_id, item_id],
    )?;
    if changes != 1 {
        return Err(ApiError(AppError::not_found("版本关系不存在")));
    }
    log_audit(
        &tx,
        "version_link.delete",
        "asset_version_link",
        Some(&link_id.to_string()),
        Some(json!({
            "state": cur.get("state"),
            "relation": cur.get("relation"),
            "version": cur.get("version"),
        })),
        None,
    );
    tx.commit()?;
    Ok(Json(json!({ "deleted": true })))
}

fn asset_signature(conn: &Connection, asset_id: i64) -> Option<Value> {
    let mut stmt = conn
        .prepare("SELECT file_sha, struct_hash, guid_hash, entry_count, total_size, version_key FROM asset_signatures WHERE asset_id=?1")
        .ok()?;
    let cols = col_names_of(&stmt);
    stmt.query_row([asset_id], |r| row_to_json(r, &cols))
        .optional()
        .ok()
        .flatten()
}

pub async fn version_diff(
    State(state): State<AppState>,
    Path(item_id): Path<i64>,
    Query(q): Query<HashMap<String, String>>,
) -> ApiResult<Json<Value>> {
    let asset_a_id = q
        .get("assetAId")
        .and_then(|s| s.parse::<i64>().ok())
        .unwrap_or(0);
    let asset_b_id = q
        .get("assetBId")
        .and_then(|s| s.parse::<i64>().ok())
        .unwrap_or(0);
    if item_id <= 0 || asset_a_id <= 0 || asset_b_id <= 0 || asset_a_id == asset_b_id {
        return Err(ApiError(AppError::invalid("Choose two distinct assets from this item")));
    }
    let conn = state.db.conn()?;
    let a = get_asset_json(&conn, asset_a_id, false)?
        .ok_or_else(|| AppError::not_found("Version diff assets must belong to the selected item"))?;
    let b = get_asset_json(&conn, asset_b_id, false)?
        .ok_or_else(|| AppError::not_found("Version diff assets must belong to the selected item"))?;
    if a.get("item_id").and_then(|v| v.as_i64()) != Some(item_id)
        || b.get("item_id").and_then(|v| v.as_i64()) != Some(item_id)
    {
        return Err(ApiError(AppError::not_found(
            "Version diff assets must belong to the selected item",
        )));
    }
    let sig_a = asset_signature(&conn, asset_a_id);
    let sig_b = asset_signature(&conn, asset_b_id);
    let a_path = a.get("path").and_then(|v| v.as_str()).unwrap_or("").to_string();
    let b_path = b.get("path").and_then(|v| v.as_str()).unwrap_or("").to_string();
    let a_sha = a.get("sha256").and_then(|v| v.as_str());
    let b_sha = b.get("sha256").and_then(|v| v.as_str());
    let a_status = a.get("status").and_then(|v| v.as_str()).unwrap_or("");
    let b_status = b.get("status").and_then(|v| v.as_str()).unwrap_or("");

    let mut report = json!({
        "itemId": item_id,
        "generatedAt": now_iso(),
        "a": {
            "assetId": asset_a_id,
            "path": a_path,
            "size": a.get("size").cloned().unwrap_or(json!(0)),
            "sha256": a.get("sha256").cloned().unwrap_or(Value::Null),
            "signature": sig_a,
        },
        "b": {
            "assetId": asset_b_id,
            "path": b_path,
            "size": b.get("size").cloned().unwrap_or(json!(0)),
            "sha256": b.get("sha256").cloned().unwrap_or(Value::Null),
            "signature": sig_b,
        },
        "content": Value::Null,
    });

    if a_status != "present" || b_status != "present" {
        report["content"] = json!({
            "kind": "unavailable",
            "reason": "One or both recorded assets are not present",
        });
        return Ok(Json(report));
    }

    let ext_a = StdPath::new(&a_path)
        .extension()
        .and_then(|s| s.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    let ext_b = StdPath::new(&b_path)
        .extension()
        .and_then(|s| s.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();

    if ext_a == "unitypackage" && ext_b == "unitypackage" {
        let la = list_unitypackage_assets(StdPath::new(&a_path)).unwrap_or_default();
        let lb = list_unitypackage_assets(StdPath::new(&b_path)).unwrap_or_default();
        let map_a: HashMap<String, _> = la.iter().map(|e| (e.guid.to_lowercase(), e)).collect();
        let map_b: HashMap<String, _> = lb.iter().map(|e| (e.guid.to_lowercase(), e)).collect();
        let mut guids = BTreeSet::new();
        guids.extend(map_a.keys().cloned());
        guids.extend(map_b.keys().cloned());
        let mut added = 0i64;
        let mut removed = 0i64;
        let mut path_changed = 0i64;
        let mut same_path = 0i64;
        let mut entries = Vec::new();
        for guid in guids {
            let left = map_a.get(&guid);
            let right = map_b.get(&guid);
            let st = match (left, right) {
                (None, Some(_)) => {
                    added += 1;
                    "added"
                }
                (Some(_), None) => {
                    removed += 1;
                    "removed"
                }
                (Some(l), Some(r)) if l.asset_path != r.asset_path => {
                    path_changed += 1;
                    "path_changed"
                }
                _ => {
                    same_path += 1;
                    "present_in_both"
                }
            };
            entries.push(json!({
                "guid": guid,
                "state": st,
                "aPath": left.map(|x| x.asset_path.as_str()),
                "bPath": right.map(|x| x.asset_path.as_str()),
                "aType": Value::Null,
                "bType": Value::Null,
                "aSize": left.map(|x| x.bytes),
                "bSize": right.map(|x| x.bytes),
                "aContentSha256": Value::Null,
                "bContentSha256": Value::Null,
                "contentChanged": Value::Null,
            }));
        }
        report["content"] = json!({
            "kind": "unitypackage",
            "truncated": false,
            "limitedA": false,
            "limitedB": false,
            "counts": {
                "a": la.len(),
                "b": lb.len(),
                "added": added,
                "removed": removed,
                "pathChanged": path_changed,
                "samePath": same_path,
                "contentChanged": 0,
                "sameContent": 0,
                "unknownContent": same_path + path_changed,
                "byType": {},
            },
            "entries": entries,
        });
        return Ok(Json(report));
    }

    if ext_a == "zip" && ext_b == "zip" {
        if let (Ok(la), Ok(lb)) = (
            list_zip_entries(StdPath::new(&a_path)),
            list_zip_entries(StdPath::new(&b_path)),
        ) {
            let map_a: HashMap<String, _> = la
                .iter()
                .filter(|e| !e.is_dir)
                .map(|e| (e.entry_path.clone(), e))
                .collect();
            let map_b: HashMap<String, _> = lb
                .iter()
                .filter(|e| !e.is_dir)
                .map(|e| (e.entry_path.clone(), e))
                .collect();
            let mut paths = BTreeSet::new();
            paths.extend(map_a.keys().cloned());
            paths.extend(map_b.keys().cloned());
            let mut added = 0i64;
            let mut removed = 0i64;
            let mut size_changed = 0i64;
            let mut same_path = 0i64;
            let mut entries = Vec::new();
            for p in paths {
                let left = map_a.get(&p);
                let right = map_b.get(&p);
                let st = match (left, right) {
                    (None, Some(_)) => {
                        added += 1;
                        "added"
                    }
                    (Some(_), None) => {
                        removed += 1;
                        "removed"
                    }
                    (Some(l), Some(r)) if l.bytes != r.bytes => {
                        size_changed += 1;
                        same_path += 1;
                        "size_changed"
                    }
                    _ => {
                        same_path += 1;
                        "same"
                    }
                };
                entries.push(json!({
                    "path": p,
                    "category": Value::Null,
                    "nestedPackage": p.to_ascii_lowercase().ends_with(".unitypackage"),
                    "state": st,
                    "sizeA": left.map(|x| x.bytes),
                    "sizeB": right.map(|x| x.bytes),
                    "contentChanged": Value::Null,
                    "contentHashStatus": "not_compared",
                }));
            }
            report["content"] = json!({
                "kind": "archive",
                "containerA": "zip",
                "containerB": "zip",
                "truncatedA": false,
                "truncatedB": false,
                "limitedA": false,
                "limitedB": false,
                "passwordProtectedA": false,
                "passwordProtectedB": false,
                "counts": {
                    "a": map_a.len(),
                    "b": map_b.len(),
                    "added": added,
                    "removed": removed,
                    "sizeChanged": size_changed,
                    "samePath": same_path,
                    "contentChanged": 0,
                    "sameContent": 0,
                    "unknownContent": 0,
                    "byCategory": {
                        "material": { "changed": 0, "same": 0, "unknown": 0 },
                        "texture": { "changed": 0, "same": 0, "unknown": 0 },
                        "model": { "changed": 0, "same": 0, "unknown": 0 },
                    }
                },
                "nestedPackages": [],
                "entries": entries,
            });
            return Ok(Json(report));
        }
    }

    let same_file_hash = match (a_sha, b_sha) {
        (Some(sa), Some(sb)) if !sa.is_empty() && !sb.is_empty() => Value::Bool(sa == sb),
        _ => Value::Null,
    };
    let same_struct = match (
        sig_a.as_ref().and_then(|s| s.get("struct_hash")).and_then(|v| v.as_str()),
        sig_b.as_ref().and_then(|s| s.get("struct_hash")).and_then(|v| v.as_str()),
    ) {
        (Some(sa), Some(sb)) if !sa.is_empty() && !sb.is_empty() => Value::Bool(sa == sb),
        _ => Value::Null,
    };
    let same_guid = match (
        sig_a.as_ref().and_then(|s| s.get("guid_hash")).and_then(|v| v.as_str()),
        sig_b.as_ref().and_then(|s| s.get("guid_hash")).and_then(|v| v.as_str()),
    ) {
        (Some(sa), Some(sb)) if !sa.is_empty() && !sb.is_empty() => Value::Bool(sa == sb),
        _ => Value::Null,
    };
    report["content"] = json!({
        "kind": "signature",
        "sameFileHash": same_file_hash,
        "sameStructure": same_struct,
        "sameGuidSet": same_guid,
        "note": "Archive entry paths can only be compared for Unity packages.",
    });
    Ok(Json(report))
}

pub async fn list_version_history(
    State(state): State<AppState>,
    Path(item_id): Path<i64>,
    Query(q): Query<HashMap<String, String>>,
) -> ApiResult<Json<Value>> {
    if item_id <= 0 {
        return Err(ApiError(AppError::invalid("Invalid item id")));
    }
    let limit = match q.get("limit") {
        Some(raw) => {
            let n = raw
                .parse::<i64>()
                .map_err(|_| AppError::invalid("limit must be between 1 and 500"))?;
            if !(1..=500).contains(&n) {
                return Err(ApiError(AppError::invalid("limit must be between 1 and 500")));
            }
            n
        }
        None => 100,
    };
    let conn = state.db.conn()?;
    let mut stmt = conn.prepare(
        "SELECT h.id, h.link_id, h.event_type, h.changed_at, h.before_json, h.after_json, h.rollback_of, \
         a.path AS asset_a_path, b.path AS asset_b_path \
         FROM asset_version_link_history h \
         LEFT JOIN asset_version_links l ON l.id = h.link_id \
         LEFT JOIN assets a ON a.id = json_extract(COALESCE(h.after_json, h.before_json), '$.assetAId') \
         LEFT JOIN assets b ON b.id = json_extract(COALESCE(h.after_json, h.before_json), '$.assetBId') \
         WHERE h.item_id = ?1 ORDER BY h.id DESC LIMIT ?2",
    )?;
    let events: Vec<Value> = stmt
        .query_map(params![item_id, limit], |r| {
            let before_s: Option<String> = r.get(4)?;
            let after_s: Option<String> = r.get(5)?;
            Ok(json!({
                "id": r.get::<_, i64>(0)?,
                "linkId": r.get::<_, i64>(1)?,
                "eventType": r.get::<_, String>(2)?,
                "changedAt": r.get::<_, String>(3)?,
                "before": before_s.and_then(|s| serde_json::from_str::<Value>(&s).ok()),
                "after": after_s.and_then(|s| serde_json::from_str::<Value>(&s).ok()),
                "rollbackOf": r.get::<_, Option<i64>>(6)?,
                "assetAPath": r.get::<_, Option<String>>(7)?,
                "assetBPath": r.get::<_, Option<String>>(8)?,
            }))
        })?
        .filter_map(|r| r.ok())
        .collect();
    Ok(Json(json!({ "itemId": item_id, "events": events })))
}

pub async fn rollback_version_history(
    State(state): State<AppState>,
    Path((item_id, event_id)): Path<(i64, i64)>,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    if item_id <= 0 || event_id <= 0 {
        return Err(ApiError(AppError::invalid("Invalid rollback identifiers")));
    }
    let confirmed = body.get("confirm").and_then(|v| v.as_bool()) == Some(true);
    let Some(expected_version) = to_pos_i64_val(body.get("expectedVersion")) else {
        return Err(ApiError(AppError::invalid(
            "confirm: true and expectedVersion are required",
        )));
    };
    if !confirmed {
        return Err(ApiError(AppError::invalid(
            "confirm: true and expectedVersion are required",
        )));
    }

    let mut conn = state.db.conn()?;
    let tx = conn.transaction()?;
    let event: Option<(i64, i64, Option<String>, Option<String>)> = tx
        .query_row(
            "SELECT id, link_id, before_json, after_json FROM asset_version_link_history WHERE id=?1 AND item_id=?2",
            params![event_id, item_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .optional()?;
    let Some((ev_id, link_id, before_json, after_json)) = event else {
        return Err(ApiError(AppError::not_found("Version history event not found")));
    };
    let latest_id: Option<i64> = tx
        .query_row(
            "SELECT id FROM asset_version_link_history WHERE link_id=?1 ORDER BY id DESC LIMIT 1",
            [link_id],
            |r| r.get(0),
        )
        .optional()?;
    if latest_id != Some(ev_id) {
        return Err(ApiError(
            AppError::conflict("Only the latest relationship change can be rolled back")
                .with_details(json!({ "code": "VERSION_HISTORY_STALE" })),
        ));
    }
    let link_row: Option<(String, String, String, i64, Option<String>, i64, i64)> = tx
        .query_row(
            "SELECT relation, basis, state, version, evidence_json, asset_a_id, asset_b_id FROM asset_version_links WHERE id=?1 AND item_id=?2",
            params![link_id, item_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?)),
        )
        .optional()?;
    let Some((l_rel, l_basis, l_state, l_ver, l_ev, l_a, l_b)) = link_row else {
        return Err(ApiError(
            AppError::conflict("The version relationship no longer exists")
                .with_details(json!({ "code": "VERSION_LINK_MISSING" })),
        ));
    };
    if l_ver != expected_version {
        return Err(ApiError(
            AppError::conflict("The version relationship changed; refresh before rollback")
                .with_details(json!({ "code": "VERSION_LINK_STALE" })),
        ));
    }
    let after: Value = after_json
        .as_deref()
        .and_then(|s| serde_json::from_str(s).ok())
        .ok_or_else(|| {
            AppError::conflict("This history entry has no rollback state")
                .with_details(json!({ "code": "VERSION_HISTORY_NO_SNAPSHOT" }))
        })?;
    let matches = after.get("relation").and_then(|v| v.as_str()) == Some(l_rel.as_str())
        && after.get("basis").and_then(|v| v.as_str()) == Some(l_basis.as_str())
        && after.get("state").and_then(|v| v.as_str()) == Some(l_state.as_str())
        && after.get("version").and_then(|v| v.as_i64()) == Some(l_ver)
        && after.get("evidence").and_then(|v| v.as_str()).unwrap_or("") == l_ev.as_deref().unwrap_or("");
    if !matches {
        return Err(ApiError(
            AppError::conflict("Current relationship differs from the recorded change")
                .with_details(json!({ "code": "VERSION_HISTORY_STALE" })),
        ));
    }
    let before: Option<Value> = before_json.as_deref().and_then(|s| serde_json::from_str(s).ok());
    let now = now_iso();
    let new_rel = before
        .as_ref()
        .and_then(|b| b.get("relation").and_then(|v| v.as_str()))
        .unwrap_or(&l_rel);
    let new_basis = before
        .as_ref()
        .and_then(|b| b.get("basis").and_then(|v| v.as_str()))
        .unwrap_or(&l_basis);
    let new_state = before
        .as_ref()
        .and_then(|b| b.get("state").and_then(|v| v.as_str()))
        .unwrap_or("revoked");
    let new_ev = match before.as_ref() {
        Some(b) => b.get("evidence").and_then(|v| v.as_str()).map(|s| s.to_string()),
        None => l_ev.clone(),
    };
    let decided_at = if new_state == "candidate" {
        None
    } else {
        Some(now.clone())
    };
    let changed = tx.execute(
        "UPDATE asset_version_links SET relation=?1, basis=?2, evidence_json=?3, state=?4, version=version+1, updated_at=?5, decided_at=?6 \
         WHERE id=?7 AND item_id=?8 AND version=?9",
        params![new_rel, new_basis, new_ev, new_state, now, decided_at, link_id, item_id, expected_version],
    )?;
    if changed != 1 {
        return Err(ApiError(
            AppError::conflict("The version relationship changed during rollback")
                .with_details(json!({ "code": "VERSION_LINK_STALE" })),
        ));
    }
    let new_snap = json!({
        "relation": new_rel,
        "basis": new_basis,
        "state": new_state,
        "version": l_ver + 1,
        "updatedAt": now,
        "decidedAt": decided_at,
        "evidence": new_ev,
        "assetAId": l_a,
        "assetBId": l_b,
    })
    .to_string();
    tx.execute(
        "INSERT INTO asset_version_link_history(item_id,link_id,event_type,changed_at,before_json,after_json,rollback_of) \
         VALUES (?1,?2,'rollback',?3,?4,?5,?6)",
        params![item_id, link_id, now, after_json, new_snap, ev_id],
    )?;
    let rollback_event_id = tx.last_insert_rowid();
    tx.commit()?;
    Ok(Json(json!({
        "rolledBack": true,
        "eventId": event_id,
        "rollbackEventId": rollback_event_id,
        "linkId": link_id,
    })))
}
