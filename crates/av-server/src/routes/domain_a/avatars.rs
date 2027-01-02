use super::common::*;
use crate::error::{ApiError, ApiResult};
use crate::state::AppState;
use av_core::error::AppError;
use av_db::repo::now_iso;
use axum::extract::{Path, Query, State};
use axum::Json;
use rusqlite::{params, types::Value as SqlVal, Connection};
use serde_json::{json, Value};
use std::collections::HashMap;

pub fn list_avatars_db(conn: &Connection, owned_only: bool, q: Option<&str>) -> Vec<Value> {
    let mut w: Vec<&str> = Vec::new();
    let mut p: Vec<SqlVal> = Vec::new();
    if owned_only {
        w.push("a.owned = 1");
    }
    if let Some(qs) = q.filter(|s| !s.trim().is_empty()) {
        w.push("(a.name LIKE ? OR a.name_norm LIKE ? OR EXISTS(SELECT 1 FROM avatar_aliases al WHERE al.avatar_id=a.id AND (al.alias LIKE ? OR al.alias_norm LIKE ?)))");
        let l = format!("%{}%", qs);
        let ln = format!("%{}%", norm_key(qs));
        p.push(SqlVal::Text(l.clone()));
        p.push(SqlVal::Text(ln.clone()));
        p.push(SqlVal::Text(l));
        p.push(SqlVal::Text(ln));
    }
    let where_sql = if w.is_empty() {
        String::new()
    } else {
        format!(" WHERE {}", w.join(" AND "))
    };
    let sql = format!(
        "SELECT a.*, (SELECT COUNT(*) FROM item_avatars ia JOIN items i ON i.id=ia.item_id WHERE ia.avatar_id=a.id AND ia.match<>'exclude' AND i.status<>'trashed') AS item_count \
         FROM avatars a{where_sql} ORDER BY a.sort, a.name"
    );
    let mut by_avatar: HashMap<i64, Vec<String>> = HashMap::new();
    if let Ok(mut astmt) = conn.prepare("SELECT avatar_id, alias FROM avatar_aliases ORDER BY id") {
        if let Ok(rows) = astmt.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))) {
            for (aid, alias) in rows.flatten() {
                by_avatar.entry(aid).or_default().push(alias);
            }
        }
    }
    let Ok(mut stmt) = conn.prepare(&sql) else {
        return Vec::new();
    };
    let cols = col_names_of(&stmt);
    stmt.query_map(rusqlite::params_from_iter(p), |r| row_to_json(r, &cols))
        .ok()
        .map(|it| {
            it.filter_map(|r| r.ok())
                .map(|mut v| {
                    let id = v.get("id").and_then(|x| x.as_i64()).unwrap_or(0);
                    let owned = v.get("owned").and_then(|x| x.as_i64()).unwrap_or(0);
                    let item_count = v.get("item_count").and_then(|x| x.as_i64()).unwrap_or(0);
                    let booth_item_id = v.get("booth_item_id").cloned().unwrap_or(Value::Null);
                    let cover_path = v.get("cover_path").cloned().unwrap_or(Value::Null);
                    let aliases = by_avatar.remove(&id).unwrap_or_default();
                    if let Value::Object(ref mut m) = v {
                        m.insert("ownedBool".into(), json!(owned == 1));
                        m.insert("itemCount".into(), json!(item_count));
                        m.insert("aliases".into(), json!(aliases));
                        m.insert("boothItemId".into(), booth_item_id);
                        m.insert("coverPath".into(), cover_path);
                    }
                    v
                })
                .collect()
        })
        .unwrap_or_default()
}

pub fn list_aliases_db(conn: &Connection, avatar_id: i64) -> Vec<Value> {
    let Ok(mut stmt) = conn.prepare("SELECT * FROM avatar_aliases WHERE avatar_id=?1 ORDER BY id") else {
        return Vec::new();
    };
    let cols = col_names_of(&stmt);
    stmt.query_map([avatar_id], |r| row_to_json(r, &cols))
        .ok()
        .map(|it| it.filter_map(|r| r.ok()).collect())
        .unwrap_or_default()
}

pub async fn list_avatars(
    State(state): State<AppState>,
    Query(q): Query<HashMap<String, String>>,
) -> ApiResult<Json<Value>> {
    let conn = state.db.conn()?;
    let owned_only = is_true_str(q.get("ownedOnly").map(|s| s.as_str()));
    let qstr = q.get("q").map(|s| s.as_str());
    Ok(Json(json!({ "avatars": list_avatars_db(&conn, owned_only, qstr) })))
}

pub async fn get_avatar(
    State(state): State<AppState>,
    Path(id): Path<i64>,
    Query(q): Query<HashMap<String, String>>,
) -> ApiResult<Json<Value>> {
    let conn = state.db.conn()?;
    let av = get_avatar_json(&conn, id)?
        .ok_or_else(|| AppError::not_found("avatar 不存在"))?;
    let aliases = list_aliases_db(&conn, id);
    let iq = ItemQuery {
        avatar_ids: vec![id],
        avatar_match: "any".into(),
        limit: to_i64_str(q.get("limit").map(|s| s.as_str()), 60).clamp(1, 500),
        offset: to_i64_str(q.get("offset").map(|s| s.as_str()), 0).max(0),
        sort: Some("updated".into()),
        ..Default::default()
    };
    let mut items_res = list_items_impl(&conn, &iq)?;
    if let Value::Object(ref mut m) = items_res {
        m.insert("avatar".into(), av);
        m.insert("aliases".into(), Value::Array(aliases));
    }
    Ok(Json(items_res))
}

pub async fn create_avatar(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    let name = body
        .get("name")
        .and_then(|v| v.as_str())
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| AppError::invalid("name 必填"))?;
    let force = is_true_val(body.get("force"));
    let conn = state.db.conn()?;
    let nn = norm_key(name);
    if !force {
        if let Some(existing) = find_avatar_by_alias(&conn, &nn) {
            let ex_name = existing.get("name").and_then(|v| v.as_str()).unwrap_or("");
            return Err(ApiError(AppError::conflict(format!(
                "已存在同名/同别名 avatar: {ex_name}"
            ))));
        }
    }
    let kind = body
        .get("kind")
        .and_then(|v| v.as_str())
        .unwrap_or("avatar");
    let owned = if is_true_val(body.get("owned")) { 1i64 } else { 0i64 };
    let booth_item_id = body
        .get("boothItemId")
        .or_else(|| body.get("booth_item_id"))
        .and_then(|v| v.as_str());
    let t = now_iso();
    conn.execute(
        "INSERT INTO avatars(name, name_norm, kind, booth_item_id, owned, sort, created_at, updated_at) VALUES (?1, ?2, ?3, ?4, ?5, 0, ?6, ?7)",
        params![name, nn, kind, booth_item_id, owned, t, t],
    )
    .map_err(|e| {
        if e.to_string().contains("UNIQUE") {
            AppError::conflict(format!("已存在同名 avatar: {name}"))
        } else {
            AppError::internal(e.to_string())
        }
    })?;
    let id = conn.last_insert_rowid();
    if let Some(aliases) = body.get("aliases").and_then(|v| v.as_array()) {
        for a in aliases {
            if let Some(al) = a.as_str().map(|s| s.trim()).filter(|s| !s.is_empty()) {
                let _ = conn.execute(
                    "INSERT OR IGNORE INTO avatar_aliases(avatar_id, alias, alias_norm, lang, source) VALUES (?1, ?2, ?3, NULL, 'seed')",
                    params![id, al, norm_key(al)],
                );
            }
        }
    }
    seed_catalog_aliases_for_avatar(&conn, id, name, booth_item_id);
    let av = get_avatar_json(&conn, id)?
        .ok_or_else(|| AppError::internal("failed to load created avatar"))?;
    Ok(Json(av))
}

pub async fn patch_avatar(
    State(state): State<AppState>,
    Path(id): Path<i64>,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    let conn = state.db.conn()?;
    let Some(obj) = body.as_object() else {
        let av = get_avatar_json(&conn, id)?
            .ok_or_else(|| AppError::not_found("avatar 不存在"))?;
        return Ok(Json(av));
    };
    let mut sets: Vec<String> = Vec::new();
    let mut p: Vec<SqlVal> = Vec::new();
    for (k, v) in obj {
        match k.as_str() {
            "name" => {
                if let Some(s) = v.as_str() {
                    sets.push("name = ?".into());
                    p.push(SqlVal::Text(s.to_string()));
                    sets.push("name_norm = ?".into());
                    p.push(SqlVal::Text(norm_key(s)));
                }
            }
            "kind" => {
                if let Some(s) = v.as_str() {
                    sets.push("kind = ?".into());
                    p.push(SqlVal::Text(s.to_string()));
                }
            }
            "booth_item_id" | "boothItemId" => {
                sets.push("booth_item_id = ?".into());
                p.push(match v.as_str() {
                    Some(s) => SqlVal::Text(s.to_string()),
                    None => SqlVal::Null,
                });
            }
            "cover_path" | "coverPath" => {
                sets.push("cover_path = ?".into());
                p.push(match v.as_str() {
                    Some(s) => SqlVal::Text(s.to_string()),
                    None => SqlVal::Null,
                });
            }
            "owned" => {
                let b = if is_true_val(Some(v)) { 1 } else { 0 };
                sets.push("owned = ?".into());
                p.push(SqlVal::Integer(b));
            }
            "sort" => {
                if let Some(n) = to_i64_val(Some(v)) {
                    sets.push("sort = ?".into());
                    p.push(SqlVal::Integer(n));
                }
            }
            _ => {}
        }
    }
    if !sets.is_empty() {
        sets.push("updated_at = ?".into());
        p.push(SqlVal::Text(now_iso()));
        p.push(SqlVal::Integer(id));
        let sql = format!("UPDATE avatars SET {} WHERE id = ?", sets.join(", "));
        conn.execute(&sql, rusqlite::params_from_iter(p))
            .map_err(|e| AppError::internal(e.to_string()))?;
    }
    let av = get_avatar_json(&conn, id)?
        .ok_or_else(|| AppError::not_found("avatar 不存在"))?;
    Ok(Json(av))
}

pub async fn delete_avatar(
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> ApiResult<Json<Value>> {
    let conn = state.db.conn()?;
    conn.execute("DELETE FROM avatars WHERE id = ?1", [id])?;
    Ok(Json(json!({ "ok": true })))
}

pub async fn add_alias(
    State(state): State<AppState>,
    Path(id): Path<i64>,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    let alias = body
        .get("alias")
        .and_then(|v| v.as_str())
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| AppError::invalid("alias 必填"))?;
    let lang = body.get("lang").and_then(|v| v.as_str());
    let source = body
        .get("source")
        .and_then(|v| v.as_str())
        .unwrap_or("user");
    let conn = state.db.conn()?;
    let an = norm_key(alias);
    if let Err(e) = conn.execute(
        "INSERT INTO avatar_aliases(avatar_id, alias, alias_norm, lang, source) VALUES (?1, ?2, ?3, ?4, ?5)",
        params![id, alias, an, lang, source],
    ) {
        if e.to_string().contains("UNIQUE") {
            let other_name = find_avatar_by_alias(&conn, &an)
                .and_then(|v| v.get("name").and_then(|n| n.as_str()).map(|s| s.to_string()))
                .unwrap_or_else(|| "其他".to_string());
            return Err(ApiError(AppError::conflict(format!(
                "别名已被 {other_name} 占用（待确认，不静默合并）"
            ))));
        }
        return Err(ApiError(AppError::internal(e.to_string())));
    }
    let aid = conn.last_insert_rowid();
    let mut stmt = conn.prepare("SELECT * FROM avatar_aliases WHERE id = ?1")?;
    let cols = col_names_of(&stmt);
    let row = stmt.query_row([aid], |r| row_to_json(r, &cols))?;
    Ok(Json(row))
}

pub async fn delete_alias(
    State(state): State<AppState>,
    Path((id, alias_id)): Path<(i64, i64)>,
) -> ApiResult<Json<Value>> {
    let conn = state.db.conn()?;
    conn.execute(
        "DELETE FROM avatar_aliases WHERE id = ?1 AND avatar_id = ?2",
        params![alias_id, id],
    )?;
    Ok(Json(json!({ "ok": true })))
}

pub async fn merge_avatars(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    let from_id = to_pos_i64_val(body.get("fromId")).unwrap_or(0);
    let into_id = to_pos_i64_val(body.get("intoId")).unwrap_or(0);
    if from_id == 0 || into_id == 0 || from_id == into_id {
        return Err(ApiError(AppError::invalid("fromId/intoId 非法")));
    }
    let mut conn = state.db.conn()?;
    let tx = conn.transaction()?;
    tx.execute(
        "UPDATE OR IGNORE item_avatars SET avatar_id = ?1 WHERE avatar_id = ?2",
        params![into_id, from_id],
    )?;
    tx.execute("DELETE FROM item_avatars WHERE avatar_id = ?1", [from_id])?;
    tx.execute(
        "UPDATE OR IGNORE asset_avatars SET avatar_id = ?1 WHERE avatar_id = ?2",
        params![into_id, from_id],
    )?;
    tx.execute("DELETE FROM asset_avatars WHERE avatar_id = ?1", [from_id])?;
    tx.execute(
        "UPDATE OR IGNORE avatar_aliases SET avatar_id = ?1 WHERE avatar_id = ?2",
        params![into_id, from_id],
    )?;
    tx.execute("DELETE FROM avatar_aliases WHERE avatar_id = ?1", [from_id])?;
    tx.execute("DELETE FROM avatars WHERE id = ?1", [from_id])?;
    tx.execute(
        "UPDATE avatars SET updated_at = ?1 WHERE id = ?2",
        params![now_iso(), into_id],
    )?;
    tx.commit()?;
    let av = get_avatar_json(&conn, into_id)?
        .ok_or_else(|| AppError::not_found("目标 avatar 不存在"))?;
    Ok(Json(av))
}
