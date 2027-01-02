use super::common::*;
use crate::error::{ApiError, ApiResult};
use crate::state::AppState;
use av_core::error::AppError;
use av_db::repo::now_iso;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::Json;
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};

fn get_category_config(conn: &Connection) -> Value {
    let auto = get_setting(conn, "category_auto_threshold")
        .and_then(|s| s.parse::<f64>().ok())
        .filter(|v| v.is_finite() && *v >= 0.0 && *v <= 1.0)
        .unwrap_or(0.6);
    let suggest = get_setting(conn, "category_suggest_threshold")
        .and_then(|s| s.parse::<f64>().ok())
        .filter(|v| v.is_finite() && *v >= 0.0 && *v <= 1.0)
        .unwrap_or(0.35);
    json!({ "autoThreshold": auto, "suggestThreshold": suggest })
}

pub async fn get_categories(State(state): State<AppState>) -> ApiResult<Json<Value>> {
    let conn = state.db.conn()?;
    Ok(Json(json!({
        "categories": list_categories_tree(&conn),
        "stats": category_stats(&conn),
        "config": get_category_config(&conn),
    })))
}

pub async fn get_category_counts(
    State(state): State<AppState>,
    Query(raw): Query<HashMap<String, String>>,
) -> ApiResult<Json<Value>> {
    let mut scope = parse_item_query(&raw);
    scope.category_ids.clear();
    scope.uncategorized = false;
    scope.pending_category = false;
    let conn = state.db.conn()?;
    let (where_sql, params_v) = build_where(&conn, &scope, true);
    let sql = format!(
        "SELECT i.cat_id AS top, i.cat_sub_id AS sub, COUNT(*) AS count FROM items i{where_sql} GROUP BY i.cat_id, i.cat_sub_id"
    );
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(rusqlite::params_from_iter(params_v), |r| {
        Ok((
            r.get::<_, Option<String>>(0)?,
            r.get::<_, Option<String>>(1)?,
            r.get::<_, i64>(2)?,
        ))
    })?;
    let mut all = 0i64;
    let mut uncategorized = 0i64;
    let mut tops: HashMap<String, i64> = HashMap::new();
    let mut subs: HashMap<String, i64> = HashMap::new();
    for row in rows.flatten() {
        let (top, sub, count) = row;
        all += count;
        if top.is_none() || top.as_deref() == Some(UNCATEGORIZED_ID) {
            uncategorized += count;
        }
        if let Some(t) = top {
            *tops.entry(t).or_insert(0) += count;
            if let Some(s) = sub {
                *subs.entry(s).or_insert(0) += count;
            }
        }
    }
    tops.insert(UNCATEGORIZED_ID.to_string(), uncategorized);
    Ok(Json(json!({
        "all": all,
        "uncategorized": uncategorized,
        "tops": tops,
        "subs": subs,
    })))
}

fn find_node_in_tree(tree: &[Value], id: &str) -> Option<Value> {
    for n in tree {
        if n.get("id").and_then(|v| v.as_str()) == Some(id) {
            return Some(n.clone());
        }
        if let Some(children) = n.get("children").and_then(|v| v.as_array()) {
            for c in children {
                if c.get("id").and_then(|v| v.as_str()) == Some(id) {
                    return Some(c.clone());
                }
            }
        }
    }
    None
}

pub async fn create_category(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let name = body
        .get("name")
        .and_then(|v| v.as_str())
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| AppError::invalid("name 必填"))?;
    let parent_id = body
        .get("parentId")
        .and_then(|v| v.as_str())
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string());
    let conn = state.db.conn()?;
    let defs = category_defs(&conn);
    if let Some(ref pid) = parent_id {
        let Some(parent) = defs.iter().find(|d| d.id == *pid) else {
            return Err(ApiError(AppError::invalid(format!("父分类不存在: {pid}"))));
        };
        if parent.parent_id.is_some() {
            return Err(ApiError(AppError::invalid(format!(
                "父分类必须是主分类（分类结构固定两层）: {pid}"
            ))));
        }
    }
    let id = body
        .get("id")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| format!("c{}", &uuid::Uuid::new_v4().simple().to_string()[..8]));
    if defs.iter().any(|d| d.id == id) {
        return Err(ApiError(AppError::conflict(format!("分类 ID 已存在: {id}"))));
    }
    let sort = to_i64_val(body.get("sort")).unwrap_or_else(|| {
        if let Some(ref pid) = parent_id {
            conn.query_row(
                "SELECT COALESCE(MAX(sort), 0) + 10 FROM categories WHERE IFNULL(parent_id,'') = IFNULL(?1,'')",
                [pid],
                |r| r.get(0),
            )
            .unwrap_or(10)
        } else {
            2000
        }
    });
    let t = now_iso();
    conn.execute(
        "INSERT INTO categories(id, name, parent_id, sort, enabled, builtin, created_at, updated_at) VALUES (?1, ?2, ?3, ?4, 1, 0, ?5, ?6)",
        params![id, name, parent_id, sort, t, t],
    )?;
    log_audit(
        &conn,
        "category.create",
        "category",
        Some(&id),
        None,
        Some(json!({ "id": id, "name": name, "parentId": parent_id })),
    );
    let tree = list_categories_tree(&conn);
    let node = find_node_in_tree(&tree, &id).unwrap_or_else(|| {
        json!({
            "id": id,
            "name": name,
            "parentId": parent_id,
            "sort": sort,
            "enabled": true,
            "builtin": false,
            "itemCount": 0,
        })
    });
    Ok((StatusCode::CREATED, Json(json!({ "category": node }))))
}

pub async fn patch_category(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    let conn = state.db.conn()?;
    let defs = category_defs(&conn);
    let cur = defs
        .iter()
        .find(|d| d.id == id)
        .ok_or_else(|| AppError::not_found(format!("分类不存在: {id}")))?
        .clone();

    let enabled_in = body.get("enabled").map(|v| is_true_val(Some(v)));
    if enabled_in == Some(false) && cur.builtin {
        return Err(ApiError(AppError::conflict(format!("系统分类不能停用: {id}"))));
    }
    let mut sets: Vec<String> = Vec::new();
    let mut p: Vec<rusqlite::types::Value> = Vec::new();
    if let Some(name) = body.get("name").and_then(|v| v.as_str()) {
        sets.push("name = ?".into());
        p.push(rusqlite::types::Value::Text(name.trim().to_string()));
    }
    if let Some(sort) = to_i64_val(body.get("sort")) {
        sets.push("sort = ?".into());
        p.push(rusqlite::types::Value::Integer(sort));
    }
    if let Some(en) = enabled_in {
        sets.push("enabled = ?".into());
        p.push(rusqlite::types::Value::Integer(if en { 1 } else { 0 }));
    }
    if let Some(pv) = body.get("parentId") {
        let next_parent = pv.as_str().map(|s| s.to_string());
        if next_parent != cur.parent_id {
            let Some(ref target_id) = next_parent else {
                return Err(ApiError(AppError::invalid(
                    "不支持把分类提升为一级分类（ID 已固定，请新建一级分类再合并）",
                )));
            };
            let Some(target) = defs.iter().find(|d| d.id == *target_id) else {
                return Err(ApiError(AppError::invalid(format!("父分类不存在: {target_id}"))));
            };
            if target.parent_id.is_some() {
                return Err(ApiError(AppError::invalid(format!(
                    "目标必须是主分类（结构固定两层）: {target_id}"
                ))));
            }
            let kids = defs.iter().filter(|d| d.parent_id.as_deref() == Some(&id)).count();
            if kids > 0 {
                return Err(ApiError(AppError::conflict(format!(
                    "该分类下还有 {kids} 个子分类，不能移动"
                ))));
            }
            if cur.parent_id.is_none() {
                return Err(ApiError(AppError::invalid(
                    "一级分类不能挂到别的分类下",
                )));
            }
            sets.push("parent_id = ?".into());
            p.push(rusqlite::types::Value::Text(target_id.clone()));
        }
    }
    if !sets.is_empty() {
        sets.push("updated_at = ?".into());
        p.push(rusqlite::types::Value::Text(now_iso()));
        p.push(rusqlite::types::Value::Text(id.clone()));
        let sql = format!("UPDATE categories SET {} WHERE id = ?", sets.join(", "));
        conn.execute(&sql, rusqlite::params_from_iter(p))?;
        log_audit(&conn, "category.update", "category", Some(&id), None, Some(body));
    }
    let tree = list_categories_tree(&conn);
    let node = find_node_in_tree(&tree, &id)
        .ok_or_else(|| AppError::not_found(format!("分类不存在: {id}")))?;
    Ok(Json(json!({ "category": node })))
}

pub async fn get_category_impact(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> ApiResult<Json<Value>> {
    let conn = state.db.conn()?;
    let defs = category_defs(&conn);
    let self_def = defs
        .iter()
        .find(|d| d.id == id)
        .ok_or_else(|| AppError::not_found(format!("分类不存在: {id}")))?;
    let direct: i64 = if self_def.parent_id.is_none() {
        conn.query_row(
            "SELECT COUNT(*) FROM items WHERE status<>'trashed' AND cat_id=?1",
            [&id],
            |r| r.get(0),
        )?
    } else {
        conn.query_row(
            "SELECT COUNT(*) FROM items WHERE status<>'trashed' AND cat_sub_id=?1",
            [&id],
            |r| r.get(0),
        )?
    };
    let items: i64 = if self_def.parent_id.is_none() {
        conn.query_row(
            "SELECT COUNT(*) FROM items WHERE status<>'trashed' AND (cat_id=?1 OR cat_sub_id IN (SELECT id FROM categories WHERE parent_id=?1))",
            [&id],
            |r| r.get(0),
        )?
    } else {
        direct
    };
    let suggestions: i64 = conn.query_row(
        "SELECT COUNT(*) FROM items WHERE cat_suggest_id=?1 OR cat_suggest_sub_id=?1",
        [&id],
        |r| r.get(0),
    )?;
    let children: Vec<Value> = defs
        .iter()
        .filter(|d| d.parent_id.as_deref() == Some(&id))
        .map(|d| json!({ "id": d.id, "name": d.name }))
        .collect();
    Ok(Json(json!({
        "items": items,
        "direct": direct,
        "subs": children.len(),
        "suggestions": suggestions,
        "children": children,
    })))
}

pub async fn move_category(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    let parent_id = body
        .get("parentId")
        .and_then(|v| v.as_str())
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| AppError::invalid("parentId 必填（目标一级分类）"))?;
    let conn = state.db.conn()?;
    let defs = category_defs(&conn);
    let self_def = defs
        .iter()
        .find(|d| d.id == id)
        .ok_or_else(|| AppError::not_found(format!("分类不存在: {id}")))?;
    if self_def.parent_id.is_none() {
        return Err(ApiError(AppError::invalid(
            "只支持把子分类移动到另一个一级分类下（一级骨架不可移动）",
        )));
    }
    let target = defs
        .iter()
        .find(|d| d.id == parent_id)
        .ok_or_else(|| AppError::invalid(format!("目标分类不存在: {parent_id}")))?;
    if target.parent_id.is_some() {
        return Err(ApiError(AppError::invalid(format!(
            "目标必须是一级分类: {parent_id}"
        ))));
    }
    if target.id != self_def.parent_id.as_deref().unwrap_or("") {
        conn.execute(
            "UPDATE categories SET parent_id=?1, updated_at=?2 WHERE id=?3",
            params![parent_id, now_iso(), id],
        )?;
        log_audit(
            &conn,
            "category.move",
            "category",
            Some(&id),
            Some(json!({ "parentId": self_def.parent_id })),
            Some(json!({ "parentId": parent_id })),
        );
    }
    let tree = list_categories_tree(&conn);
    let cat = find_node_in_tree(&tree, &id)
        .ok_or_else(|| AppError::not_found(format!("分类不存在: {id}")))?;
    Ok(Json(json!({ "category": cat })))
}

pub async fn merge_categories(
    State(state): State<AppState>,
    Path(from_id): Path<String>,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    let into_id = body
        .get("intoId")
        .and_then(|v| v.as_str())
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| AppError::invalid("intoId 必填（合并目标）"))?;
    if from_id == into_id {
        return Err(ApiError(AppError::invalid("不能合并到自己")));
    }
    let mut conn = state.db.conn()?;
    let defs = category_defs(&conn);
    let from = defs
        .iter()
        .find(|d| d.id == from_id)
        .ok_or_else(|| AppError::not_found(format!("分类不存在: {from_id}")))?
        .clone();
    let into = defs
        .iter()
        .find(|d| d.id == into_id)
        .ok_or_else(|| AppError::not_found(format!("分类不存在: {into_id}")))?
        .clone();
    if from.builtin {
        return Err(ApiError(AppError::conflict(
            "系统分类不能作为合并源（可以合并到系统分类）",
        )));
    }
    let from_top = from.parent_id.is_none();
    let into_top = into.parent_id.is_none();
    if from_top != into_top {
        return Err(ApiError(AppError::invalid(
            "只能同级合并（一级↔一级、子↔子）",
        )));
    }
    let t = now_iso();
    let tx = conn.transaction()?;
    let mut moved_suggestions = 0usize;
    let mut deleted = 0usize;
    let moved: usize = if from_top {
        let mut ids: HashSet<i64> = tx
            .prepare("SELECT id FROM items WHERE cat_id=?1")?
            .query_map([&from_id], |r| r.get(0))?
            .filter_map(|r| r.ok())
            .collect();
        tx.execute(
            "UPDATE items SET cat_id=?1, updated_at=?2 WHERE cat_id=?3",
            params![into.id, t, from_id],
        )?;
        moved_suggestions += tx.execute(
            "UPDATE items SET cat_suggest_id=?1, cat_suggest_sub_id=NULL WHERE cat_suggest_id=?2",
            params![into.id, from_id],
        )?;
        for kid in defs.iter().filter(|d| d.parent_id.as_deref() == Some(&from_id)) {
            let k_ids: Vec<i64> = tx
                .prepare("SELECT id FROM items WHERE cat_sub_id=?1")?
                .query_map([&kid.id], |r| r.get(0))?
                .filter_map(|r| r.ok())
                .collect();
            ids.extend(k_ids);
            tx.execute(
                "UPDATE items SET cat_sub_id=NULL, updated_at=?1 WHERE cat_sub_id=?2",
                params![t, kid.id],
            )?;
            tx.execute(
                "UPDATE items SET cat_suggest_sub_id=NULL WHERE cat_suggest_sub_id=?1",
                [&kid.id],
            )?;
            deleted += tx.execute("DELETE FROM categories WHERE id=?1", [&kid.id])?;
        }
        ids.len()
    } else {
        let m = tx.execute(
            "UPDATE items SET cat_sub_id=?1, updated_at=?2 WHERE cat_sub_id=?3",
            params![into.id, t, from_id],
        )?;
        moved_suggestions += tx.execute(
            "UPDATE items SET cat_suggest_sub_id=?1 WHERE cat_suggest_sub_id=?2",
            params![into.id, from_id],
        )?;
        m
    };
    deleted += tx.execute("DELETE FROM categories WHERE id=?1", [&from_id])?;
    log_audit(
        &tx,
        "category.merge",
        "category",
        Some(&from_id),
        Some(json!({ "from": from_id })),
        Some(json!({ "into": into_id, "moved": moved, "movedSuggestions": moved_suggestions, "deleted": deleted })),
    );
    tx.commit()?;
    Ok(Json(json!({
        "moved": moved,
        "deleted": deleted,
        "movedSuggestions": moved_suggestions,
    })))
}

pub async fn delete_category(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Query(q): Query<HashMap<String, String>>,
) -> ApiResult<Json<Value>> {
    let transfer_to = q
        .get("transferTo")
        .map(|s| s.trim())
        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("none"))
        .map(|s| s.to_string());
    let mut conn = state.db.conn()?;
    let defs = category_defs(&conn);
    let self_def = defs
        .iter()
        .find(|d| d.id == id)
        .ok_or_else(|| AppError::not_found(format!("分类不存在: {id}")))?
        .clone();
    if self_def.builtin {
        return Err(ApiError(AppError::conflict(
            "内置分类不能删除，请改用停用（enabled=false）",
        )));
    }
    let kids = defs.iter().filter(|d| d.parent_id.as_deref() == Some(&id)).count();
    if kids > 0 {
        return Err(ApiError(AppError::conflict(format!(
            "该分类下还有 {kids} 个子分类，请先删除或移动"
        ))));
    }
    let mut t_top: Option<String> = None;
    let mut t_sub: Option<String> = None;
    if let Some(ref tt) = transfer_to {
        let Some(target) = defs.iter().find(|d| d.id == *tt) else {
            return Err(ApiError(AppError::invalid(format!("转移目标不存在: {tt}"))));
        };
        if target.parent_id.is_none() {
            t_top = if target.id == UNCATEGORIZED_ID {
                None
            } else {
                Some(target.id.clone())
            };
        } else {
            t_top = target.parent_id.clone();
            t_sub = Some(target.id.clone());
        }
    }
    let explicit_uncat = transfer_to.is_some() && t_top.is_none() && t_sub.is_none();
    let t = now_iso();
    let tx = conn.transaction()?;
    let moved_subs = if transfer_to.is_none() {
        tx.execute(
            "UPDATE items SET cat_sub_id=NULL, updated_at=?1 WHERE cat_sub_id=?2",
            params![t, id],
        )?
    } else if explicit_uncat {
        tx.execute(
            "UPDATE items SET cat_id=NULL, cat_sub_id=NULL, cat_source=NULL, cat_confidence=NULL, cat_reason=NULL, cat_evidence=NULL, cat_assigned_at=NULL, updated_at=?1 WHERE cat_sub_id=?2",
            params![t, id],
        )?
    } else {
        tx.execute(
            "UPDATE items SET cat_id=?1, cat_sub_id=?2, cat_source='manual', cat_assigned_at=?3, updated_at=?3 WHERE cat_sub_id=?4",
            params![t_top, t_sub, t, id],
        )?
    };
    let moved = if t_top.is_none() && t_sub.is_none() {
        tx.execute(
            "UPDATE items SET cat_id=NULL, cat_sub_id=NULL, cat_source=NULL, cat_confidence=NULL, cat_reason=NULL, cat_evidence=NULL, cat_assigned_at=NULL, updated_at=?1 WHERE cat_id=?2",
            params![t, id],
        )?
    } else {
        tx.execute(
            "UPDATE items SET cat_id=?1, cat_sub_id=?2, cat_source='manual', cat_assigned_at=?3, updated_at=?3 WHERE cat_id=?4",
            params![t_top, t_sub, t, id],
        )?
    };
    let moved_suggestions = if t_top.is_none() {
        tx.execute(
            "UPDATE items SET cat_suggest_id=NULL, cat_suggest_sub_id=NULL, cat_suggest_confidence=NULL, cat_suggest_reason=NULL, cat_suggest_evidence=NULL, cat_suggest_at=NULL WHERE cat_suggest_id=?1 OR cat_suggest_sub_id=?1",
            [&id],
        )?
    } else {
        tx.execute(
            "UPDATE items SET cat_suggest_id=?1, cat_suggest_sub_id=?2 WHERE cat_suggest_id=?3 OR cat_suggest_sub_id=?3",
            params![t_top, t_sub, id],
        )?
    };
    let deleted = tx.execute("DELETE FROM categories WHERE id=?1", [&id])?;
    log_audit(
        &tx,
        "category.delete",
        "category",
        Some(&id),
        None,
        Some(json!({ "moved": moved, "movedSubs": moved_subs, "movedSuggestions": moved_suggestions, "transferTo": transfer_to })),
    );
    tx.commit()?;
    Ok(Json(json!({
        "moved": moved,
        "movedSubs": moved_subs,
        "deleted": deleted,
        "movedSuggestions": moved_suggestions,
    })))
}

pub async fn get_category_review(
    State(state): State<AppState>,
    Query(q): Query<HashMap<String, String>>,
) -> ApiResult<Json<Value>> {
    let offset = to_i64_str(q.get("offset").map(|s| s.as_str()), 0).max(0);
    let conn = state.db.conn()?;
    let page_size = 50i64;
    let total: i64 = conn.query_row("SELECT COUNT(*) FROM items WHERE status<>'trashed'", [], |r| r.get(0))?;
    let defs = category_defs(&conn);
    let mut stmt = conn.prepare(
        "SELECT id, title, cat_id, cat_sub_id, cat_source, cat_suggest_id, cat_suggest_sub_id, cat_suggest_reason \
         FROM items WHERE status<>'trashed' ORDER BY title COLLATE NOCASE ASC, id ASC LIMIT ?1 OFFSET ?2",
    )?;
    let cat_path = |id: Option<&str>| -> Option<String> {
        let cid = id?;
        let d = defs.iter().find(|x| x.id == cid)?;
        if let Some(ref pid) = d.parent_id {
            if let Some(p) = defs.iter().find(|x| x.id == *pid) {
                return Some(format!("{} › {}", p.name, d.name));
            }
        }
        Some(d.name.clone())
    };
    let rows: Vec<Value> = stmt
        .query_map(params![page_size, offset], |r| {
            let item_id: i64 = r.get(0)?;
            let title: String = r.get(1)?;
            let cat_id: Option<String> = r.get(2)?;
            let cat_sub_id: Option<String> = r.get(3)?;
            let cat_source: Option<String> = r.get(4)?;
            let sug_id: Option<String> = r.get(5)?;
            let sug_sub_id: Option<String> = r.get(6)?;
            let sug_reason: Option<String> = r.get(7)?;
            let current = cat_path(cat_sub_id.as_deref().or(cat_id.as_deref()));
            let proposed = cat_path(sug_sub_id.as_deref().or(sug_id.as_deref()));
            let protected = matches!(cat_source.as_deref(), Some("manual") | Some("confirmed"));
            Ok(json!({
                "itemId": item_id,
                "title": title,
                "current": current,
                "proposed": proposed,
                "alternative": Value::Null,
                "protected": protected,
                "level": if proposed.is_some() { "suggest" } else { "none" },
                "reason": sug_reason.unwrap_or_default(),
                "tags": [],
                "revision": format!("{item_id}:{}:{}", cat_id.unwrap_or_default(), sug_id.unwrap_or_default()),
            }))
        })?
        .filter_map(|r| r.ok())
        .collect();
    Ok(Json(json!({
        "total": total,
        "offset": offset,
        "pageSize": page_size,
        "rows": rows,
    })))
}

pub async fn post_category_review(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    let choices = body
        .get("choices")
        .and_then(|v| v.as_array())
        .filter(|a| !a.is_empty() && a.len() <= 50)
        .ok_or_else(|| AppError::invalid("请选择本页要应用的分类或标签"))?;
    let mut seen_item_ids = HashSet::new();
    for ch in choices {
        let item_id = to_pos_i64_val(ch.get("itemId"))
            .ok_or_else(|| AppError::invalid("分类预览选项无效"))?;
        if !seen_item_ids.insert(item_id) {
            return Err(ApiError(AppError::invalid("分类预览选项包含重复的条目")));
        }
    }
    let mut conn = state.db.conn()?;
    let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let mut updated = 0usize;
    let mut undo_changes = Vec::new();
    for ch in choices {
        let item_id = to_pos_i64_val(ch.get("itemId"))
            .ok_or_else(|| AppError::invalid("分类预览选项无效"))?;
        let apply_cat = ch.get("category").and_then(|v| v.as_bool()).unwrap_or(false);
        let tags: Vec<String> = ch
            .get("tags")
            .and_then(|v| v.as_array())
            .map(|a| a.iter().filter_map(|x| x.as_str().map(|s| s.to_string())).collect())
            .unwrap_or_default();
        let before_snap = snapshot_item_reclassify(&tx, item_id);
        if let Some(expected_rev) = ch.get("revision").and_then(|v| v.as_str()).filter(|s| !s.is_empty()) {
            let cur_cat = before_snap
                .as_ref()
                .and_then(|s| s.get("cat_id"))
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let cur_sug = before_snap
                .as_ref()
                .and_then(|s| s.get("cat_suggest_id"))
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let cur_rev = format!("{item_id}:{cur_cat}:{cur_sug}");
            if cur_rev != expected_rev {
                return Err(ApiError(
                    AppError::conflict("分类预览已过期，请刷新后重新应用")
                        .with_details(json!({ "code": "REVIEW_STALE", "itemId": item_id })),
                ));
            }
        }
        let mut changed = false;
        if apply_cat {
            let sug: Option<(Option<String>, Option<String>, Option<f64>, Option<String>, Option<String>)> = tx
                .query_row(
                    "SELECT cat_suggest_id, cat_suggest_sub_id, cat_suggest_confidence, cat_suggest_reason, cat_suggest_evidence FROM items WHERE id=?1",
                    [item_id],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
                )
                .optional()?;
            if let Some((Some(sid), ssub, sconf, sreason, sev)) = sug {
                let _ = set_item_category_db(
                    &tx,
                    item_id,
                    Some(&sid),
                    ssub.as_deref(),
                    "confirmed",
                    sconf,
                    sreason.as_deref(),
                    sev.as_deref(),
                )?;
                let after_snap = snapshot_item_reclassify(&tx, item_id);
                if let (Some(b), Some(a)) = (before_snap.clone(), after_snap) {
                    if b != a {
                        undo_changes.push(json!({
                            "table": "items",
                            "key": { "id": item_id },
                            "columns": RECLASSIFY_UNDO_COLS,
                            "before": b,
                            "after": a,
                        }));
                    }
                }
                changed = true;
            }
        }
        if !tags.is_empty() {
            let existing_tag_ids: std::collections::HashSet<i64> = {
                let mut stmt = tx.prepare("SELECT tag_id FROM item_tags WHERE item_id = ?1")?;
                let rows = stmt.query_map([item_id], |r| r.get::<_, i64>(0))?;
                rows.filter_map(|r| r.ok()).collect()
            };
            attach_tags(&tx, item_id, &tags, "manual")?;
            let after_tag_ids: Vec<(i64, String)> = {
                let mut stmt = tx.prepare("SELECT tag_id, source FROM item_tags WHERE item_id = ?1")?;
                let rows = stmt.query_map([item_id], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))?;
                rows.filter_map(|r| r.ok()).collect()
            };
            for (tid, src) in after_tag_ids {
                if !existing_tag_ids.contains(&tid) {
                    undo_changes.push(json!({
                        "table": "item_tags",
                        "key": { "item_id": item_id, "tag_id": tid },
                        "columns": ["source"],
                        "before": Value::Null,
                        "after": { "source": src },
                    }));
                    changed = true;
                }
            }
        }
        if changed {
            updated += 1;
        }
    }
    let undo_id = if !undo_changes.is_empty() {
        record_undo(
            &tx,
            "category_batch",
            &format!("应用分类预览（{updated} 件）"),
            &undo_changes,
        )
    } else {
        None
    };
    tx.commit()?;
    Ok(Json(json!({ "updated": updated, "undoId": undo_id })))
}

pub async fn put_category_config(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    let conn = state.db.conn()?;
    if let Some(a) = body.get("autoThreshold").and_then(|v| v.as_f64()) {
        if !(0.0..=1.0).contains(&a) {
            return Err(ApiError(AppError::invalid("autoThreshold 需在 0..1 之间")));
        }
        set_setting(&conn, "category_auto_threshold", &a.to_string())?;
    }
    if let Some(s) = body.get("suggestThreshold").and_then(|v| v.as_f64()) {
        if !(0.0..=1.0).contains(&s) {
            return Err(ApiError(AppError::invalid("suggestThreshold 需在 0..1 之间")));
        }
        set_setting(&conn, "category_suggest_threshold", &s.to_string())?;
    }
    Ok(Json(get_category_config(&conn)))
}

const RECLASSIFY_UNDO_COLS: &[&str] = &[
    "cat_id", "cat_sub_id", "cat_source", "cat_confidence", "cat_reason", "cat_evidence", "cat_assigned_at",
    "cat_suggest_id", "cat_suggest_sub_id", "cat_suggest_confidence", "cat_suggest_reason",
    "cat_suggest_evidence", "cat_suggest_at", "is_universal", "universal_source", "status", "updated_at",
];

fn snapshot_item_reclassify(conn: &rusqlite::Connection, item_id: i64) -> Option<Value> {
    conn.query_row(
        "SELECT cat_id, cat_sub_id, cat_source, cat_confidence, cat_reason, cat_evidence, cat_assigned_at, \
         cat_suggest_id, cat_suggest_sub_id, cat_suggest_confidence, cat_suggest_reason, \
         cat_suggest_evidence, cat_suggest_at, is_universal, universal_source, status, updated_at \
         FROM items WHERE id=?1",
        [item_id],
        |r| {
            Ok(json!({
                "cat_id": r.get::<_, Option<String>>(0)?,
                "cat_sub_id": r.get::<_, Option<String>>(1)?,
                "cat_source": r.get::<_, Option<String>>(2)?,
                "cat_confidence": r.get::<_, Option<f64>>(3)?,
                "cat_reason": r.get::<_, Option<String>>(4)?,
                "cat_evidence": r.get::<_, Option<String>>(5)?,
                "cat_assigned_at": r.get::<_, Option<String>>(6)?,
                "cat_suggest_id": r.get::<_, Option<String>>(7)?,
                "cat_suggest_sub_id": r.get::<_, Option<String>>(8)?,
                "cat_suggest_confidence": r.get::<_, Option<f64>>(9)?,
                "cat_suggest_reason": r.get::<_, Option<String>>(10)?,
                "cat_suggest_evidence": r.get::<_, Option<String>>(11)?,
                "cat_suggest_at": r.get::<_, Option<String>>(12)?,
                "is_universal": r.get::<_, i64>(13)?,
                "universal_source": r.get::<_, Option<String>>(14)?,
                "status": r.get::<_, String>(15)?,
                "updated_at": r.get::<_, Option<String>>(16)?,
            }))
        },
    )
    .optional()
    .ok()
    .flatten()
}

pub async fn reclassify_categories(
    State(state): State<AppState>,
    body: Option<Json<Value>>,
) -> ApiResult<Json<Value>> {
    let b = body.map(|Json(v)| v).unwrap_or_else(|| json!({}));
    let db = state.db.clone();
    let payload = tokio::task::spawn_blocking(move || -> ApiResult<Value> {
        let only_uncat = is_true_val(b.get("onlyUncategorized"));
        let all_flag = is_true_val(b.get("all"));
        let apply = is_true_val(b.get("apply"));
        let limit = to_i64_val(b.get("limit")).unwrap_or(500).clamp(1, 5000);

        let explicit_ids: Vec<i64> = b
            .get("itemIds")
            .and_then(|v| v.as_array())
            .map(|arr| {
                let mut seen = HashSet::new();
                let mut out = Vec::new();
                for v in arr {
                    if let Some(id) = to_pos_i64_val(Some(v)) {
                        if seen.insert(id) {
                            out.push(id);
                        }
                    }
                }
                out
            })
            .unwrap_or_default();

        let mut conn = db.conn()?;
        let ids: Vec<i64> = if !explicit_ids.is_empty() {
            explicit_ids.into_iter().take(limit as usize).collect()
        } else if only_uncat || all_flag {
            let mut sql = "SELECT id FROM items WHERE status<>'trashed'".to_string();
            if only_uncat {
                sql.push_str(" AND (cat_id IS NULL OR cat_id='uncategorized')");
            }
            sql.push_str(&format!(" ORDER BY id DESC LIMIT {limit}"));
            let mut stmt = conn.prepare(&sql)?;
            let rows: Vec<i64> = stmt
                .query_map([], |r| r.get::<_, i64>(0))?
                .filter_map(|r| r.ok())
                .collect();
            rows
        } else {
            // Backward-safe default if caller sends empty body: scan uncategorized
            let mut stmt = conn.prepare(&format!(
                "SELECT id FROM items WHERE status<>'trashed' AND (cat_id IS NULL OR cat_id='uncategorized') ORDER BY id DESC LIMIT {limit}"
            ))?;
            let rows: Vec<i64> = stmt
                .query_map([], |r| r.get::<_, i64>(0))?
                .filter_map(|r| r.ok())
                .collect();
            rows
        };

        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let mut applied = 0usize;
        let mut suggested = 0usize;
        let mut cleared = 0usize;
        let mut skipped = 0usize;
        let mut protected = 0usize;
        let mut results = Vec::with_capacity(ids.len());
        let mut undo_changes = Vec::new();

        for item_id in &ids {
            let before_snap = snapshot_item_reclassify(&tx, *item_id);
            match super::classify::apply_category_evidence(&tx, *item_id, apply) {
                Ok(out) => {
                    if out.applied {
                        applied += 1;
                        sync_items_fts(&tx, *item_id);
                    } else if out.suggested {
                        suggested += 1;
                    } else if out.cleared {
                        cleared += 1;
                    } else {
                        skipped += 1;
                    }
                    if out.protected {
                        protected += 1;
                    }
                    let after_snap = snapshot_item_reclassify(&tx, *item_id);
                    if let (Some(b), Some(a)) = (before_snap, after_snap) {
                        if b != a {
                            if !out.applied {
                                sync_items_fts(&tx, *item_id);
                            }
                            crate::routes::domain_a::common::mark_search_dirty(&tx, *item_id);
                            undo_changes.push(json!({
                                "table": "items",
                                "key": { "id": item_id },
                                "columns": RECLASSIFY_UNDO_COLS,
                                "before": b,
                                "after": a,
                            }));
                        }
                    }
                    results.push(json!({
                        "itemId": out.item_id,
                        "categoryId": out.category_id,
                        "subCategoryId": out.sub_category_id,
                        "confidence": out.confidence,
                        "level": out.level,
                        "applied": out.applied,
                        "protected": out.protected,
                        "reason": out.reason,
                    }));
                }
                Err(e) => {
                    skipped += 1;
                    results.push(json!({
                        "itemId": item_id,
                        "categoryId": Value::Null,
                        "subCategoryId": Value::Null,
                        "confidence": 0.0,
                        "level": "none",
                        "applied": false,
                        "protected": false,
                        "reason": e.message,
                    }));
                }
            }
        }

        let undo_id = if !undo_changes.is_empty() {
            let label = if apply {
                format!("自动重分类并应用（{} 条）", undo_changes.len())
            } else {
                format!("自动重分类建议（{} 条）", undo_changes.len())
            };
            record_undo(&tx, "category_reclassify", &label, &undo_changes)
        } else {
            None
        };
        tx.commit()?;

        Ok(json!({
            "scanned": ids.len(),
            "applied": applied,
            "suggested": suggested,
            "cleared": cleared,
            "skipped": skipped,
            "protected": protected,
            "results": results,
            "undoId": undo_id,
        }))
    })
    .await
    .map_err(|e| AppError::internal(format!("重分类任务异常中止：{e}")))??;

    Ok(Json(payload))
}

pub async fn batch_item_category(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    let mode = body
        .get("mode")
        .and_then(|v| v.as_str())
        .unwrap_or("set");
    if !matches!(mode, "set" | "clear_sub" | "resuggest") {
        return Err(ApiError(AppError::invalid("mode 必须是 set/clear_sub/resuggest")));
    }
    let raw_ids = body
        .get("itemIds")
        .and_then(|v| v.as_array())
        .ok_or_else(|| AppError::invalid("itemIds 必填（非空数组）"))?;
    let mut seen = HashSet::new();
    let mut ids = Vec::new();
    for v in raw_ids {
        if let Some(n) = to_pos_i64_val(Some(v)) {
            if seen.insert(n) {
                ids.push(n);
            }
        }
    }
    if ids.is_empty() {
        return Err(ApiError(AppError::invalid("itemIds 必填（非空数组）")));
    }
    let category_id = body.get("categoryId").and_then(|v| v.as_str());
    let sub_category_id = body.get("subCategoryId").and_then(|v| v.as_str());

    let mut conn = state.db.conn()?;
    let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let mut updated = 0usize;
    let mut failed = Vec::new();
    let mut undo_changes = Vec::new();
    for item_id in ids {
        let existing: Option<(Option<String>, Option<String>, Option<f64>, Option<String>, Option<String>)> = tx
            .query_row(
                "SELECT cat_id, cat_source, cat_confidence, cat_reason, cat_evidence FROM items WHERE id=?1",
                [item_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
            )
            .optional()?;
        let Some((cur_cat, cur_src, cur_conf, cur_reason, cur_ev)) = existing else {
            failed.push(json!({ "itemId": item_id, "reason": "条目不存在" }));
            continue;
        };
        let before_snap = snapshot_item_reclassify(&tx, item_id);
        let res = match mode {
            "set" => set_item_category_db(
                &tx,
                item_id,
                category_id,
                sub_category_id,
                "manual",
                None,
                None,
                None,
            ),
            "clear_sub" => {
                if let Some(ref cid) = cur_cat {
                    set_item_category_db(
                        &tx,
                        item_id,
                        Some(cid),
                        None,
                        cur_src.as_deref().unwrap_or("manual"),
                        cur_conf,
                        cur_reason.as_deref(),
                        cur_ev.as_deref(),
                    )
                } else {
                    failed.push(json!({ "itemId": item_id, "reason": "条目未分类，没有子分类可移除" }));
                    continue;
                }
            }
            "resuggest" => {
                super::classify::apply_category_evidence(&tx, item_id, false).map(|_| Value::Null)
            }
            _ => unreachable!(),
        };
        match res {
            Ok(_) => {
                let after_snap = snapshot_item_reclassify(&tx, item_id);
                if let (Some(b), Some(a)) = (before_snap, after_snap) {
                    if b != a {
                        undo_changes.push(json!({
                            "table": "items",
                            "key": { "id": item_id },
                            "columns": RECLASSIFY_UNDO_COLS,
                            "before": b,
                            "after": a,
                        }));
                    }
                }
                updated += 1;
            }
            Err(e) => failed.push(json!({ "itemId": item_id, "reason": e.message })),
        }
    }
    let undo_id = if !undo_changes.is_empty() {
        record_undo(
            &tx,
            "category_batch",
            &format!("批量调整分类（{updated} 项）"),
            &undo_changes,
        )
    } else {
        None
    };
    tx.commit()?;
    Ok(Json(json!({
        "updated": updated,
        "failed": failed,
        "requested": raw_ids.len(),
        "undoId": undo_id,
    })))
}

pub async fn batch_item_tags(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    let mode = body.get("mode").and_then(|v| v.as_str()).unwrap_or("");
    if !matches!(mode, "add" | "remove") {
        return Err(ApiError(AppError::invalid("mode 必须为 add 或 remove")));
    }
    let tag_id = to_pos_i64_val(body.get("tagId")).unwrap_or(0);
    let mut seen = HashSet::new();
    let mut ids = Vec::new();
    if let Some(arr) = body.get("itemIds").and_then(|v| v.as_array()) {
        for v in arr {
            if let Some(n) = to_pos_i64_val(Some(v)) {
                if seen.insert(n) {
                    ids.push(n);
                }
            }
        }
    }
    if tag_id == 0 || ids.is_empty() {
        return Err(ApiError(AppError::invalid("请选择标签和至少一个素材")));
    }
    let mut conn = state.db.conn()?;
    let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let tag_exists: Option<i64> = tx
        .query_row("SELECT 1 FROM tags WHERE id=?1", [tag_id], |r| r.get(0))
        .optional()?;
    if tag_exists.is_none() {
        return Err(ApiError(AppError::not_found("标签不存在")));
    }
    let mut updated = 0usize;
    let mut failed = Vec::new();
    let mut undo_changes = Vec::new();
    for item_id in &ids {
        let item_exists: Option<i64> = tx
            .query_row("SELECT 1 FROM items WHERE id=?1", [item_id], |r| r.get(0))
            .optional()?;
        if item_exists.is_none() {
            failed.push(json!({ "itemId": item_id, "reason": "素材不存在" }));
            continue;
        }
        let existing: Option<String> = tx
            .query_row(
                "SELECT source FROM item_tags WHERE item_id=?1 AND tag_id=?2",
                params![item_id, tag_id],
                |r| r.get(0),
            )
            .optional()?;
        if mode == "add" && existing.is_none() {
            tx.execute(
                "INSERT INTO item_tags(item_id, tag_id, source) VALUES (?1, ?2, 'manual')",
                params![item_id, tag_id],
            )?;
            sync_items_fts(&tx, *item_id);
            undo_changes.push(json!({
                "table": "item_tags",
                "key": { "item_id": item_id, "tag_id": tag_id },
                "columns": ["source"],
                "before": Value::Null,
                "after": { "source": "manual" },
            }));
            updated += 1;
        } else if mode == "remove" {
            if let Some(old_src) = existing {
                tx.execute(
                    "DELETE FROM item_tags WHERE item_id=?1 AND tag_id=?2",
                    params![item_id, tag_id],
                )?;
                sync_items_fts(&tx, *item_id);
                undo_changes.push(json!({
                    "table": "item_tags",
                    "key": { "item_id": item_id, "tag_id": tag_id },
                    "columns": ["source"],
                    "before": { "source": old_src },
                    "after": Value::Null,
                }));
                updated += 1;
            }
        }
    }
    let undo_id = if !undo_changes.is_empty() {
        record_undo(
            &tx,
            "tag_batch",
            &format!("批量{}标签（{updated} 项）", if mode == "add" { "添加" } else { "移除" }),
            &undo_changes,
        )
    } else {
        None
    };
    tx.commit()?;
    Ok(Json(json!({
        "updated": updated,
        "failed": failed,
        "requested": ids.len(),
        "undoId": undo_id,
    })))
}

pub async fn set_item_category(
    State(state): State<AppState>,
    Path(id): Path<i64>,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    let mut conn = state.db.conn()?;
    let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let Some(before_snap) = snapshot_item_reclassify(&tx, id) else {
        return Err(ApiError(AppError::not_found("条目不存在")));
    };
    let category_id = body.get("categoryId").and_then(|v| v.as_str());
    let sub_category_id = body.get("subCategoryId").and_then(|v| v.as_str());
    set_item_category_db(&tx, id, category_id, sub_category_id, "manual", None, None, None)?;
    if let Some(after_snap) = snapshot_item_reclassify(&tx, id) {
        if before_snap != after_snap {
            let label = if category_id.is_some() { "修改分类" } else { "清空分类" };
            let _ = record_undo(
                &tx,
                "item_category",
                label,
                &[json!({
                    "table": "items",
                    "key": { "id": id },
                    "columns": RECLASSIFY_UNDO_COLS,
                    "before": before_snap,
                    "after": after_snap,
                })],
            );
        }
    }
    tx.commit()?;
    let item = get_item_detail(&conn, id)?
        .ok_or_else(|| AppError::not_found("条目不存在"))?;
    Ok(Json(json!({ "item": item })))
}

pub async fn accept_item_category(
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> ApiResult<Json<Value>> {
    let mut conn = state.db.conn()?;
    let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let Some(before_snap) = snapshot_item_reclassify(&tx, id) else {
        return Err(ApiError(AppError::not_found("条目不存在")));
    };
    let sug: Option<(Option<String>, Option<String>, Option<f64>, Option<String>, Option<String>)> = tx
        .query_row(
            "SELECT cat_suggest_id, cat_suggest_sub_id, cat_suggest_confidence, cat_suggest_reason, cat_suggest_evidence FROM items WHERE id=?1",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
        )
        .optional()?;
    let Some((sug_id, sug_sub, sug_conf, sug_reason, sug_ev)) = sug else {
        return Err(ApiError(AppError::not_found("条目不存在")));
    };
    let Some(sid) = sug_id else {
        return Err(ApiError(AppError::invalid("该条目没有待确认的分类建议")));
    };
    set_item_category_db(
        &tx,
        id,
        Some(&sid),
        sug_sub.as_deref(),
        "confirmed",
        sug_conf,
        sug_reason.as_deref(),
        sug_ev.as_deref(),
    )?;
    if let Some(after_snap) = snapshot_item_reclassify(&tx, id) {
        if before_snap != after_snap {
            let _ = record_undo(
                &tx,
                "item_category",
                "接受分类建议",
                &[json!({
                    "table": "items",
                    "key": { "id": id },
                    "columns": RECLASSIFY_UNDO_COLS,
                    "before": before_snap,
                    "after": after_snap,
                })],
            );
        }
    }
    tx.commit()?;
    let item = get_item_detail(&conn, id)?
        .ok_or_else(|| AppError::not_found("条目不存在"))?;
    Ok(Json(json!({ "item": item })))
}

pub async fn dismiss_item_category(
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> ApiResult<Json<Value>> {
    let mut conn = state.db.conn()?;
    let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let Some(before_snap) = snapshot_item_reclassify(&tx, id) else {
        return Err(ApiError(AppError::not_found("条目不存在")));
    };
    tx.execute(
        "UPDATE items SET cat_suggest_id=NULL, cat_suggest_sub_id=NULL, cat_suggest_confidence=NULL, cat_suggest_reason=NULL, cat_suggest_evidence=NULL, cat_suggest_at=NULL WHERE id=?1",
        [id],
    )?;
    if let Some(after_snap) = snapshot_item_reclassify(&tx, id) {
        if before_snap != after_snap {
            let _ = record_undo(
                &tx,
                "item_category",
                "忽略分类建议",
                &[json!({
                    "table": "items",
                    "key": { "id": id },
                    "columns": RECLASSIFY_UNDO_COLS,
                    "before": before_snap,
                    "after": after_snap,
                })],
            );
        }
    }
    tx.commit()?;
    let item = get_item_detail(&conn, id)?
        .ok_or_else(|| AppError::not_found("条目不存在"))?;
    Ok(Json(json!({ "item": item })))
}
