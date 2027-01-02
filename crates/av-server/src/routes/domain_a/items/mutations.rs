use super::super::common::*;
use crate::error::{ApiError, ApiResult};
use crate::state::AppState;
use av_core::booth::extract_booth_id;
use av_core::error::AppError;
use av_db::repo::now_iso;
use axum::extract::{Path, Query, State};
use axum::Json;
use rusqlite::{params, types::Value as SqlVal, Connection, OptionalExtension};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

pub async fn create_item(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    let title = body
        .get("title")
        .and_then(|v| v.as_str())
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| AppError::invalid("title 必填"))?;
    let source_url = body.get("sourceUrl").and_then(|v| v.as_str());
    let (source_site, source_item_id, canonical_url) = if let Some(u) = source_url {
        if let Some(bid) = extract_booth_id(u) {
            ("booth", Some(bid.clone()), Some(format!("https://booth.pm/ja/items/{bid}")))
        } else {
            ("local", None, None)
        }
    } else {
        ("local", None, None)
    };
    let status = body
        .get("status")
        .and_then(|v| v.as_str())
        .unwrap_or(if source_item_id.is_some() { "active" } else { "inbox" });
    let notes = body.get("notes").and_then(|v| v.as_str());
    let t = now_iso();
    let uid = Uuid::new_v4().to_string();
    let conn = state.db.conn()?;
    conn.execute(
        "INSERT INTO items(uid, source_site, source_item_id, source_url, canonical_url, title, status, notes, created_at, updated_at) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?9)",
        params![uid, source_site, source_item_id, source_url, canonical_url, title, status, notes, t],
    )
    .map_err(|e| {
        if e.to_string().contains("UNIQUE") {
            AppError::conflict("该 BOOTH 商品已存在于素材库中")
        } else {
            AppError::internal(e.to_string())
        }
    })?;
    let id = conn.last_insert_rowid();
    sync_items_fts(&conn, id);
    let _ = super::super::classify::apply_category_evidence(&conn, id, true);
    let _ = reindex_item_search(&conn, id);
    let item = get_item_detail(&conn, id)?
        .ok_or_else(|| AppError::internal("failed to load created item"))?;
    Ok(Json(item))
}

fn update_item_status_trashed_check(conn: &Connection, id: i64, force: bool) -> Result<Value, AppError> {
    let status: Option<String> = conn
        .query_row("SELECT status FROM items WHERE id=?1", [id], |r| r.get(0))
        .optional()
        .map_err(|e| AppError::internal(e.to_string()))?;
    let Some(cur_status) = status else {
        return Err(AppError::not_found("条目不存在"));
    };
    if cur_status != "trashed" && !force && item_has_dependencies(conn, id) {
        return Err(
            AppError::conflict("此素材有工程或 Avatar 搭配记录，请先检查条目的「素材依赖」")
                .with_details(json!({ "code": "ITEM_HAS_DEPENDENCIES" })),
        );
    }
    conn.execute(
        "UPDATE items SET status='trashed', updated_at=?1 WHERE id=?2",
        params![now_iso(), id],
    )
    .map_err(|e| AppError::internal(e.to_string()))?;
    sync_items_fts(conn, id);
    item_row_json(conn, id)?.ok_or_else(|| AppError::not_found("条目不存在"))
}

fn purge_item_tx(conn: &mut Connection, id: i64, force: bool, not_trashed_msg: &str) -> Result<Value, AppError> {
    let tx = conn.transaction().map_err(|e| AppError::internal(e.to_string()))?;
    let existing: Option<(i64, String, String, String, Option<String>)> = tx
        .query_row(
            "SELECT id, title, status, source_site, source_item_id FROM items WHERE id=?1",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
        )
        .optional()
        .map_err(|e| AppError::internal(e.to_string()))?;
    let Some((eid, title, status, source_site, source_item_id)) = existing else {
        return Err(AppError::not_found("条目不存在"));
    };
    if status != "trashed" && !force {
        return Err(AppError::conflict(not_trashed_msg).with_details(json!({ "code": "NOT_TRASHED" })));
    }
    if !force && item_has_dependencies(&tx, id) {
        return Err(
            AppError::conflict("此素材有工程或 Avatar 搭配记录，请先检查条目的「素材依赖」")
                .with_details(json!({ "code": "ITEM_HAS_DEPENDENCIES" })),
        );
    }
    let t = now_iso();
    tx.execute("UPDATE items SET cover_image_id = NULL WHERE id = ?1", [id])
        .map_err(|e| AppError::internal(e.to_string()))?;
    tx.execute(
        "UPDATE items SET cover_image_id = NULL WHERE cover_image_id IN (SELECT id FROM item_images WHERE item_id = ?1)",
        [id],
    )
    .map_err(|e| AppError::internal(e.to_string()))?;
    tx.execute(
        "UPDATE loadouts SET cover_image_id = NULL, version = version + 1, updated_at = ?1 WHERE cover_image_id IN (SELECT id FROM item_images WHERE item_id = ?2)",
        params![t, id],
    )
    .map_err(|e| AppError::internal(e.to_string()))?;
    tx.execute(
        "DELETE FROM project_imports WHERE item_id = ?1 OR asset_id IN (SELECT id FROM assets WHERE item_id = ?1)",
        [id],
    )
    .map_err(|e| AppError::internal(e.to_string()))?;
    tx.execute("DELETE FROM items_fts WHERE rowid = ?1", [id])
        .map_err(|e| AppError::internal(e.to_string()))?;
    tx.execute("DELETE FROM items WHERE id = ?1", [id])
        .map_err(|e| AppError::internal(e.to_string()))?;
    log_audit(
        &tx,
        "item.purge",
        "item",
        Some(&id.to_string()),
        Some(json!({
            "id": eid,
            "title": title,
            "status": status,
            "source_site": source_site,
            "source_item_id": source_item_id,
        })),
        None,
    );
    tx.commit().map_err(|e| AppError::internal(e.to_string()))?;
    Ok(json!({ "deleted": true, "id": id }))
}

fn parse_batch_ids(raw: Option<&Value>) -> Result<Vec<i64>, AppError> {
    let arr = raw
        .and_then(|v| v.as_array())
        .filter(|a| !a.is_empty() && a.len() <= 500)
        .ok_or_else(|| AppError::invalid("itemIds 需为 1..500 个有效条目编号"))?;
    let mut seen = HashSet::new();
    let mut ids = Vec::new();
    for v in arr {
        let n = to_pos_i64_val(Some(v))
            .ok_or_else(|| AppError::invalid("itemIds 含无效条目编号"))?;
        if seen.insert(n) {
            ids.push(n);
        }
    }
    Ok(ids)
}

fn snap_item_cols(conn: &Connection, id: i64, cols: &[&str]) -> Option<Value> {
    if cols.is_empty() {
        return None;
    }
    let select_list = cols
        .iter()
        .map(|c| format!("\"{c}\""))
        .collect::<Vec<_>>()
        .join(", ");
    let sql = format!("SELECT {select_list} FROM items WHERE id = ?1");
    conn.query_row(&sql, [id], |r| {
        let mut map = serde_json::Map::new();
        for (i, &col) in cols.iter().enumerate() {
            let v = match r.get_ref(i)? {
                rusqlite::types::ValueRef::Null => Value::Null,
                rusqlite::types::ValueRef::Integer(n) => json!(n),
                rusqlite::types::ValueRef::Real(f) => json!(f),
                rusqlite::types::ValueRef::Text(b) => json!(String::from_utf8_lossy(b)),
                rusqlite::types::ValueRef::Blob(b) => json!(b),
            };
            map.insert(col.to_string(), v);
        }
        Ok(Value::Object(map))
    })
    .optional()
    .ok()
    .flatten()
}

fn short_item_title(conn: &Connection, id: i64) -> String {
    let raw: String = conn
        .query_row("SELECT title FROM items WHERE id = ?1", [id], |r| r.get(0))
        .optional()
        .ok()
        .flatten()
        .unwrap_or_default();
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        format!("#{id}")
    } else if trimmed.chars().count() > 22 {
        let prefix: String = trimmed.chars().take(22).collect();
        format!("{prefix}…")
    } else {
        trimmed.to_string()
    }
}

pub async fn batch_delete_items(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    let ids = parse_batch_ids(body.get("itemIds"))?;
    let force = body.get("force").and_then(|v| v.as_bool()) == Some(true);
    let permanent = body.get("permanent").and_then(|v| v.as_bool()) == Some(true);
    let mut conn = state.db.conn()?;
    let mut deleted = 0usize;
    let mut failed = Vec::new();
    if permanent {
        for id in &ids {
            match purge_item_tx(
                &mut conn,
                *id,
                force,
                "仅允许彻底删除回收站中的素材（或显式强制删除）",
            ) {
                Ok(_) => deleted += 1,
                Err(e) => {
                    let mut f = json!({ "itemId": id, "reason": e.message });
                    if let Some(code) = e.details.as_ref().and_then(|d| d.get("code")) {
                        f["code"] = code.clone();
                    }
                    failed.push(f);
                }
            }
        }
        return Ok(Json(json!({
            "requested": ids.len(),
            "deleted": deleted,
            "failed": failed,
            "undoId": Value::Null,
        })));
    }

    let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let trash_cols = ["status", "updated_at"];
    let mut undo_changes = Vec::new();
    for id in &ids {
        let before = snap_item_cols(&tx, *id, &trash_cols);
        match update_item_status_trashed_check(&tx, *id, force) {
            Ok(_) => {
                mark_search_dirty(&tx, *id);
                let after = snap_item_cols(&tx, *id, &trash_cols);
                if let (Some(b), Some(a)) = (before, after) {
                    if b.get("status") != a.get("status") {
                        undo_changes.push(json!({
                            "table": "items",
                            "key": { "id": id },
                            "columns": trash_cols,
                            "before": b,
                            "after": a,
                        }));
                    }
                }
                deleted += 1;
            }
            Err(e) => {
                let mut f = json!({ "itemId": id, "reason": e.message });
                if let Some(code) = e.details.as_ref().and_then(|d| d.get("code")) {
                    f["code"] = code.clone();
                }
                failed.push(f);
            }
        }
    }
    let undo_id = if !undo_changes.is_empty() {
        let label = format!("批量移入回收站（{} 条）", undo_changes.len());
        record_undo(&tx, "item_trash_batch", &label, &undo_changes)
    } else {
        None
    };
    tx.commit()?;
    Ok(Json(json!({
        "requested": ids.len(),
        "deleted": deleted,
        "failed": failed,
        "undoId": undo_id,
    })))
}

pub async fn batch_set_universal(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    let ids = parse_batch_ids(body.get("itemIds"))?;
    let Some(is_universal) = body.get("isUniversal").and_then(|v| v.as_bool()) else {
        return Err(ApiError(AppError::invalid("isUniversal (boolean) is required")));
    };
    let mut conn = state.db.conn()?;
    let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let now = now_iso();
    let flag: i64 = if is_universal { 1 } else { 0 };
    let mut updated = 0usize;
    let mut failed = Vec::new();
    let mut undo_changes = Vec::new();
    let cols = ["is_universal", "universal_source", "status", "updated_at"];
    let snap_item = |c: &rusqlite::Connection, id: i64| -> Option<Value> {
        c.query_row(
            "SELECT is_universal, universal_source, status, updated_at FROM items WHERE id=?1",
            [id],
            |r| {
                Ok(json!({
                    "is_universal": r.get::<_, i64>(0)?,
                    "universal_source": r.get::<_, Option<String>>(1)?,
                    "status": r.get::<_, String>(2)?,
                    "updated_at": r.get::<_, Option<String>>(3)?,
                }))
            },
        )
        .optional()
        .ok()
        .flatten()
    };
    for id in &ids {
        let before = snap_item(&tx, *id);
        let changed = tx.execute(
            "UPDATE items SET is_universal=?1, universal_source='manual', updated_at=?2 WHERE id=?3",
            params![flag, now, id],
        )?;
        if changed > 0 {
            log_audit(
                &tx,
                "item.universal",
                "item",
                Some(&id.to_string()),
                None,
                Some(json!({ "isUniversal": is_universal, "source": "manual" })),
            );
            if is_universal {
                auto_promote_ready_inbox_items(&tx, Some(*id));
            }
            let after = snap_item(&tx, *id);
            if let (Some(b), Some(a)) = (before, after) {
                if b != a {
                    if b.get("status") != a.get("status") {
                        sync_items_fts(&tx, *id);
                    }
                    crate::routes::domain_a::common::mark_search_dirty(&tx, *id);
                    undo_changes.push(json!({
                        "table": "items",
                        "key": { "id": id },
                        "columns": cols,
                        "before": b,
                        "after": a,
                    }));
                }
            }
            updated += 1;
        } else {
            failed.push(json!({ "itemId": id, "reason": "条目不存在" }));
        }
    }
    let undo_id = if !undo_changes.is_empty() {
        let label = if is_universal {
            format!("批量设为通用素材（{} 条）", undo_changes.len())
        } else {
            format!("批量取消通用素材（{} 条）", undo_changes.len())
        };
        crate::routes::domain_a::common::record_undo(&tx, "item_universal_batch", &label, &undo_changes)
    } else {
        None
    };
    tx.commit()?;
    Ok(Json(json!({
        "ok": true,
        "requested": ids.len(),
        "updated": updated,
        "isUniversal": is_universal,
        "failed": failed,
        "undoId": undo_id,
    })))
}

pub async fn batch_restore_items(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    let ids = parse_batch_ids(body.get("itemIds"))?;
    let mut conn = state.db.conn()?;
    let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let restore_cols = ["status", "updated_at"];
    let mut restored = 0usize;
    let mut failed = Vec::new();
    let mut undo_changes = Vec::new();
    for id in &ids {
        let before = snap_item_cols(&tx, *id, &restore_cols);
        let status: Option<String> = tx
            .query_row("SELECT status FROM items WHERE id=?1", [id], |r| r.get(0))
            .optional()?;
        match status.as_deref() {
            None => failed.push(json!({ "itemId": id, "reason": "条目不存在" })),
            Some("trashed") => {
                tx.execute(
                    "UPDATE items SET status='active', updated_at=?1 WHERE id=?2",
                    params![now_iso(), id],
                )?;
                sync_items_fts(&tx, *id);
                mark_search_dirty(&tx, *id);
                let after = snap_item_cols(&tx, *id, &restore_cols);
                if let (Some(b), Some(a)) = (before, after) {
                    if b != a {
                        undo_changes.push(json!({
                            "table": "items",
                            "key": { "id": id },
                            "columns": restore_cols,
                            "before": b,
                            "after": a,
                        }));
                    }
                }
                restored += 1;
            }
            Some(_) => failed.push(json!({
                "itemId": id,
                "reason": "仅允许恢复回收站中的素材",
                "code": "NOT_TRASHED",
            })),
        }
    }
    let undo_id = if !undo_changes.is_empty() {
        let label = format!("批量从回收站恢复（{} 条）", undo_changes.len());
        record_undo(&tx, "item_restore_batch", &label, &undo_changes)
    } else {
        None
    };
    tx.commit()?;
    Ok(Json(json!({
        "requested": ids.len(),
        "restored": restored,
        "failed": failed,
        "undoId": undo_id,
    })))
}

pub async fn patch_item(
    State(state): State<AppState>,
    Path(id): Path<i64>,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    let mut conn = state.db.conn()?;
    let Some(obj) = body.as_object() else {
        let d = get_item_detail(&conn, id)?.ok_or_else(|| AppError::not_found("条目不存在"))?;
        return Ok(Json(d));
    };
    let tags_in: Option<Vec<String>> = obj.get("tags").and_then(|v| v.as_array()).map(|a| {
        a.iter()
            .filter_map(|x| x.as_str().map(|s| s.to_string()))
            .collect()
    });
    const ALLOWED: &[&str] = &[
        "title", "title_ja", "shop_name", "shop_subdomain", "author", "price_text", "price_yen",
        "purchased", "published_at", "category_name", "category_parent", "description", "adult",
        "status", "rating", "favorite", "notes", "cover_image_id", "compat_declared_count", "is_universal",
        "id_confidence", "id_match_method", "source_url", "canonical_url", "source_item_id",
        "source_site", "source_gone", "last_checked_at",
    ];
    const UNDO_PATCH_ALLOWED: &[&str] = &[
        "title", "title_ja", "shop_name", "shop_subdomain", "author", "price_text", "price_yen",
        "purchased", "published_at", "category_name", "category_parent", "description", "adult",
        "status", "rating", "favorite", "notes", "cover_image_id", "compat_declared_count", "is_universal",
        "source_url", "canonical_url", "source_item_id", "source_site", "source_gone",
    ];
    const CAT_EXTRA_COLS: &[&str] = &[
        "cat_id", "cat_sub_id", "cat_source", "cat_confidence", "cat_reason", "cat_evidence", "cat_assigned_at",
        "cat_suggest_id", "cat_suggest_sub_id", "cat_suggest_confidence", "cat_suggest_reason",
        "cat_suggest_evidence", "cat_suggest_at", "is_universal", "universal_source", "status", "updated_at",
    ];
    let mut sets: Vec<String> = Vec::new();
    let mut vals: Vec<SqlVal> = Vec::new();
    let mut setting_trashed = false;
    let mut snap_cols: Vec<&'static str> = Vec::new();
    let push_col = |cols: &mut Vec<&'static str>, c: &'static str| {
        if !cols.contains(&c) {
            cols.push(c);
        }
    };
    for (k, v) in obj {
        if !ALLOWED.contains(&k.as_str()) {
            continue;
        }
        if let Some(&allowed_col) = UNDO_PATCH_ALLOWED.iter().find(|&&c| c == k.as_str()) {
            push_col(&mut snap_cols, allowed_col);
        }
        if k == "status" && v.as_str() == Some("trashed") {
            setting_trashed = true;
        }
        if k == "is_universal" {
            let flag = match v {
                Value::Bool(b) => i64::from(*b),
                Value::Number(n) if n.as_i64() == Some(0) || n.as_i64() == Some(1) => {
                    n.as_i64().unwrap_or(0)
                }
                _ => {
                    return Err(ApiError(AppError::invalid(
                        "is_universal 必须为布尔值或 0/1",
                    )));
                }
            };
            sets.push("is_universal = ?".to_string());
            vals.push(SqlVal::Integer(flag));
            push_col(&mut snap_cols, "universal_source");
            continue;
        }
        let sql_v = match v {
            Value::Null => SqlVal::Null,
            Value::Bool(b) => SqlVal::Integer(if *b { 1 } else { 0 }),
            Value::Number(n) => {
                if let Some(i) = n.as_i64() {
                    SqlVal::Integer(i)
                } else if let Some(f) = n.as_f64() {
                    SqlVal::Real(f)
                } else {
                    SqlVal::Null
                }
            }
            Value::String(s) => SqlVal::Text(s.clone()),
            other => SqlVal::Text(other.to_string()),
        };
        sets.push(format!("{k} = ?"));
        vals.push(sql_v);
    }
    let cat_trigger = obj.keys().any(|k| {
        matches!(
            k.as_str(),
            "title" | "title_ja" | "description" | "shop_name" | "author" | "category_name" | "category_parent" | "tags"
        )
    });
    if !snap_cols.is_empty() || cat_trigger {
        push_col(&mut snap_cols, "status");
        push_col(&mut snap_cols, "updated_at");
    }
    if cat_trigger {
        for &c in CAT_EXTRA_COLS {
            push_col(&mut snap_cols, c);
        }
    }

    let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let exists: Option<String> = tx
        .query_row("SELECT status FROM items WHERE id=?1", [id], |r| r.get(0))
        .optional()?;
    let Some(cur_status) = exists else {
        return Err(ApiError(AppError::not_found("条目不存在")));
    };
    if setting_trashed && cur_status != "trashed" && item_has_dependencies(&tx, id) {
        return Err(ApiError(
            AppError::conflict("此素材有工程或 Avatar 搭配记录，请先检查条目的「素材依赖」")
                .with_details(json!({ "code": "ITEM_HAS_DEPENDENCIES" })),
        ));
    }

    let before_snap = snap_item_cols(&tx, id, &snap_cols);
    let before_tags: HashMap<i64, String> = if tags_in.is_some() {
        let mut stmt = tx.prepare("SELECT tag_id, source FROM item_tags WHERE item_id = ?1")?;
        let rows = stmt.query_map([id], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))?;
        rows.filter_map(|r| r.ok()).collect()
    } else {
        HashMap::new()
    };

    if obj.contains_key("is_universal") {
        sets.push("universal_source = ?".into());
        vals.push(SqlVal::Text("manual".into()));
    }
    if !sets.is_empty() {
        sets.push("updated_at = ?".into());
        vals.push(SqlVal::Text(now_iso()));
        vals.push(SqlVal::Integer(id));
        let sql = format!("UPDATE items SET {} WHERE id = ?", sets.join(", "));
        let changes = tx.execute(&sql, rusqlite::params_from_iter(vals))?;
        if changes > 0 {
            sync_items_fts(&tx, id);
        }
    }
    if let Some(ref tags) = tags_in {
        set_item_tags(&tx, id, tags, "manual")?;
    }
    if cat_trigger {
        let _ = super::super::classify::apply_category_evidence(&tx, id, true);
    }
    let explicitly_set_inbox = obj.get("status").and_then(|v| v.as_str()) == Some("inbox");
    if !explicitly_set_inbox {
        auto_promote_ready_inbox_items(&tx, Some(id));
    }

    let mut undo_changes = Vec::new();
    let after_snap = snap_item_cols(&tx, id, &snap_cols);
    if let (Some(b), Some(a)) = (before_snap, after_snap) {
        if b != a {
            undo_changes.push(json!({
                "table": "items",
                "key": { "id": id },
                "columns": snap_cols,
                "before": b,
                "after": a,
            }));
        }
    }
    if tags_in.is_some() {
        let after_tags: HashMap<i64, String> = {
            let mut stmt = tx.prepare("SELECT tag_id, source FROM item_tags WHERE item_id = ?1")?;
            let rows = stmt.query_map([id], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))?;
            rows.filter_map(|r| r.ok()).collect()
        };
        for (&tid, old_src) in &before_tags {
            if !after_tags.contains_key(&tid) {
                undo_changes.push(json!({
                    "table": "item_tags",
                    "key": { "item_id": id, "tag_id": tid },
                    "columns": ["source"],
                    "before": { "source": old_src },
                    "after": Value::Null,
                }));
            }
        }
        for (&tid, new_src) in &after_tags {
            if !before_tags.contains_key(&tid) {
                undo_changes.push(json!({
                    "table": "item_tags",
                    "key": { "item_id": id, "tag_id": tid },
                    "columns": ["source"],
                    "before": Value::Null,
                    "after": { "source": new_src },
                }));
            }
        }
    }
    if !undo_changes.is_empty() {
        let label = if obj.len() == 1 && obj.contains_key("favorite") {
            let fav = obj.get("favorite").and_then(|v| v.as_bool().or_else(|| v.as_i64().map(|n| n != 0))).unwrap_or(false);
            if fav { "收藏素材".to_string() } else { "取消收藏".to_string() }
        } else if obj.len() == 1 && obj.contains_key("status") {
            match obj.get("status").and_then(|v| v.as_str()) {
                Some("active") => "标记为已整理".to_string(),
                Some("inbox") => "移入待整理".to_string(),
                Some("trashed") => format!("移入回收站：{}", short_item_title(&tx, id)),
                Some("archived") => "归档素材".to_string(),
                _ => "更新素材状态".to_string(),
            }
        } else if obj.len() == 1 && obj.contains_key("notes") {
            "修改备注".to_string()
        } else if obj.len() == 1 && obj.contains_key("title") {
            "修改标题".to_string()
        } else if obj.len() == 1 && obj.contains_key("is_universal") {
            let univ = obj.get("is_universal").and_then(|v| v.as_bool().or_else(|| v.as_i64().map(|n| n != 0))).unwrap_or(false);
            if univ { "设为通用素材".to_string() } else { "取消通用素材".to_string() }
        } else {
            format!("编辑素材：{}", short_item_title(&tx, id))
        };
        let _ = record_undo(&tx, "item_edit", &label, &undo_changes);
    }
    tx.commit()?;

    let _ = reindex_item_search(&conn, id);
    let item = get_item_detail(&conn, id)?
        .ok_or_else(|| AppError::not_found("条目不存在"))?;
    Ok(Json(item))
}

pub async fn delete_item(
    State(state): State<AppState>,
    Path(id): Path<i64>,
    Query(q): Query<HashMap<String, String>>,
) -> ApiResult<Json<Value>> {
    let force = is_true_str(q.get("force").map(|s| s.as_str()));
    let permanent = is_true_str(q.get("permanent").map(|s| s.as_str()));
    let mut conn = state.db.conn()?;
    if permanent {
        Ok(Json(purge_item_tx(
            &mut conn,
            id,
            force,
            "请先将素材移入回收站，再执行彻底删除",
        )?))
    } else {
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let trash_cols = ["status", "updated_at"];
        let before = snap_item_cols(&tx, id, &trash_cols);
        let row = update_item_status_trashed_check(&tx, id, force)?;
        mark_search_dirty(&tx, id);
        let after = snap_item_cols(&tx, id, &trash_cols);
        if let (Some(b), Some(a)) = (before, after) {
            if b.get("status") != a.get("status") {
                let label = format!("移入回收站：{}", short_item_title(&tx, id));
                let _ = record_undo(
                    &tx,
                    "item_trash",
                    &label,
                    &[json!({
                        "table": "items",
                        "key": { "id": id },
                        "columns": trash_cols,
                        "before": b,
                        "after": a,
                    })],
                );
            }
        }
        tx.commit()?;
        Ok(Json(row))
    }
}

pub async fn restore_item(
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> ApiResult<Json<Value>> {
    let mut conn = state.db.conn()?;
    let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let restore_cols = ["status", "updated_at"];
    let before = snap_item_cols(&tx, id, &restore_cols);
    let status: Option<String> = tx
        .query_row("SELECT status FROM items WHERE id=?1", [id], |r| r.get(0))
        .optional()?;
    let Some(st) = status else {
        return Err(ApiError(AppError::not_found("条目不存在")));
    };
    if st != "trashed" {
        return Err(ApiError(
            AppError::conflict("仅允许恢复回收站中的素材")
                .with_details(json!({ "code": "NOT_TRASHED" })),
        ));
    }
    tx.execute(
        "UPDATE items SET status='active', updated_at=?1 WHERE id=?2",
        params![now_iso(), id],
    )?;
    sync_items_fts(&tx, id);
    mark_search_dirty(&tx, id);
    let after = snap_item_cols(&tx, id, &restore_cols);
    if let (Some(b), Some(a)) = (before, after) {
        if b != a {
            let label = format!("从回收站恢复：{}", short_item_title(&tx, id));
            let _ = record_undo(
                &tx,
                "item_restore",
                &label,
                &[json!({
                    "table": "items",
                    "key": { "id": id },
                    "columns": restore_cols,
                    "before": b,
                    "after": a,
                })],
            );
        }
    }
    let row = item_row_json(&tx, id)?.ok_or_else(|| AppError::not_found("条目不存在"))?;
    tx.commit()?;
    Ok(Json(row))
}

pub async fn merge_items(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    let source_id = to_pos_i64_val(body.get("sourceId")).unwrap_or(0);
    let target_id = to_pos_i64_val(body.get("targetId")).unwrap_or(0);
    if source_id == 0 || target_id == 0 {
        return Err(ApiError(AppError::invalid("sourceId/targetId 必填")));
    }
    if source_id == target_id {
        return Err(ApiError(AppError::invalid("不能合并到自己")));
    }
    let mut conn = state.db.conn()?;
    let src = item_row_json(&conn, source_id)?
        .ok_or_else(|| AppError::not_found("条目不存在"))?;
    let tgt = item_row_json(&conn, target_id)?
        .ok_or_else(|| AppError::not_found("条目不存在"))?;
    let t = now_iso();
    let tx = conn.transaction()?;

    // Move assets and version links
    let moved_assets = tx.execute(
        "UPDATE assets SET item_id=?1 WHERE item_id=?2",
        params![target_id, source_id],
    )?;
    let moved_links = tx.execute(
        "UPDATE asset_version_links SET item_id=?1 WHERE item_id=?2",
        params![target_id, source_id],
    )?;
    log_audit(
        &tx,
        "merge.version_links_moved",
        "item",
        Some(&target_id.to_string()),
        Some(json!({ "sourceItemId": source_id })),
        Some(json!({ "links": moved_links })),
    );

    // Move cleanup ignores
    let moved_ignores = tx.execute(
        "INSERT OR IGNORE INTO cleanup_ignores(item_id, rule, note, ignored_at) SELECT ?1, rule, note, ignored_at FROM cleanup_ignores WHERE item_id=?2",
        params![target_id, source_id],
    )?;
    tx.execute("DELETE FROM cleanup_ignores WHERE item_id=?1", [source_id])?;

    // Ensure target has cover if missing
    if tgt.get("cover_image_id").and_then(|v| v.as_i64()).is_none() {
        let first_img: Option<i64> = tx
            .query_row(
                "SELECT id FROM item_images WHERE item_id=?1 ORDER BY position, id LIMIT 1",
                [target_id],
                |r| r.get(0),
            )
            .optional()?;
        if let Some(fid) = first_img {
            tx.execute("UPDATE items SET cover_image_id=?1 WHERE id=?2", params![fid, target_id])?;
        }
    }

    // Merge avatars (manual/confirmed wins over auto)
    let src_avs: Vec<(i64, String, f64, Option<String>, String)> = tx
        .prepare("SELECT avatar_id, match, confidence, evidence, source FROM item_avatars WHERE item_id=?1")?
        .query_map([source_id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)))?
        .filter_map(|r| r.ok())
        .collect();
    for (aid, m, conf, ev, src_kind) in src_avs {
        let cur: Option<String> = tx
            .query_row(
                "SELECT source FROM item_avatars WHERE item_id=?1 AND avatar_id=?2",
                params![target_id, aid],
                |r| r.get(0),
            )
            .optional()?;
        match cur.as_deref() {
            None => {
                tx.execute(
                    "INSERT INTO item_avatars(item_id, avatar_id, match, confidence, evidence, source) VALUES (?1,?2,?3,?4,?5,?6)",
                    params![target_id, aid, m, conf, ev, src_kind],
                )?;
            }
            Some("auto") if src_kind != "auto" => {
                tx.execute(
                    "UPDATE item_avatars SET source=?1, confidence=?2, evidence=?3 WHERE item_id=?4 AND avatar_id=?5",
                    params![src_kind, conf, ev, target_id, aid],
                )?;
            }
            _ => {}
        }
    }
    tx.execute("DELETE FROM item_avatars WHERE item_id=?1", [source_id])?;

    // Merge tags
    tx.execute(
        "INSERT OR IGNORE INTO item_tags(item_id, tag_id, source) SELECT ?1, tag_id, source FROM item_tags WHERE item_id=?2",
        params![target_id, source_id],
    )?;
    tx.execute("DELETE FROM item_tags WHERE item_id=?1", [source_id])?;

    // Merge updates, snapshots, imports, refs, plans
    tx.execute("UPDATE updates SET item_id=?1 WHERE item_id=?2", params![target_id, source_id])?;
    tx.execute("UPDATE source_snapshots SET item_id=?1 WHERE item_id=?2", params![target_id, source_id])?;
    tx.execute("UPDATE OR IGNORE project_imports SET item_id=?1 WHERE item_id=?2", params![target_id, source_id])?;
    tx.execute("DELETE FROM project_imports WHERE item_id=?1", [source_id])?;
    tx.execute("UPDATE OR IGNORE project_refs SET item_id=?1 WHERE item_id=?2", params![target_id, source_id])?;
    tx.execute("DELETE FROM project_refs WHERE item_id=?1", [source_id])?;
    tx.execute("UPDATE import_plans SET item_id=?1 WHERE item_id=?2", params![target_id, source_id])?;

    // Merge loadout_items
    let moved_loadouts = tx.execute(
        "UPDATE OR IGNORE loadout_items SET item_id=?1 WHERE item_id=?2",
        params![target_id, source_id],
    )?;
    tx.execute("DELETE FROM loadout_items WHERE item_id=?1", [source_id])?;

    // Inherit booth metadata if target lacks source_item_id
    if tgt.get("source_item_id").and_then(|v| v.as_str()).is_none()
        && src.get("source_item_id").and_then(|v| v.as_str()).is_some()
    {
        for k in [
            "source_site", "source_item_id", "source_url", "canonical_url", "shop_name",
            "shop_subdomain", "author", "price_text", "price_yen", "category_name", "category_parent",
        ] {
            if tgt.get(k).map(|v| v.is_null()).unwrap_or(true) {
                if let Some(sv) = src.get(k).filter(|v| !v.is_null()) {
                    let sql = format!("UPDATE items SET {k}=?1 WHERE id=?2");
                    match sv {
                        Value::String(s) => {
                            let _ = tx.execute(&sql, params![s, target_id]);
                        }
                        Value::Number(n) => {
                            let _ = tx.execute(&sql, params![n.as_i64(), target_id]);
                        }
                        _ => {}
                    }
                }
            }
        }
    }

    // Category inheritance
    let mut category_inherited = false;
    let mut category_conflicts = Vec::new();
    let src_cat = src.get("cat_id").and_then(|v| v.as_str());
    let tgt_cat = tgt.get("cat_id").and_then(|v| v.as_str());
    if let Some(sc) = src_cat {
        match tgt_cat {
            None => {
                tx.execute(
                    "UPDATE items SET cat_id=?1, cat_sub_id=?2, cat_source=?3, cat_confidence=?4, cat_reason=?5, cat_evidence=?6, cat_assigned_at=?7 WHERE id=?8",
                    params![
                        sc,
                        src.get("cat_sub_id").and_then(|v| v.as_str()),
                        src.get("cat_source").and_then(|v| v.as_str()).unwrap_or("migrated"),
                        src.get("cat_confidence").and_then(|v| v.as_f64()),
                        src.get("cat_reason").and_then(|v| v.as_str()),
                        src.get("cat_evidence").and_then(|v| v.as_str()),
                        src.get("cat_assigned_at").and_then(|v| v.as_str()).unwrap_or(&t),
                        target_id
                    ],
                )?;
                category_inherited = true;
            }
            Some(tc) if tc != sc => {
                let s_user = matches!(src.get("cat_source").and_then(|v| v.as_str()), Some("manual") | Some("confirmed"));
                let t_user = matches!(tgt.get("cat_source").and_then(|v| v.as_str()), Some("manual") | Some("confirmed"));
                if s_user && !t_user {
                    tx.execute(
                        "UPDATE items SET cat_id=?1, cat_sub_id=?2, cat_source=?3, cat_confidence=?4, cat_reason=?5, cat_evidence=?6, cat_assigned_at=?7 WHERE id=?8",
                        params![
                            sc,
                            src.get("cat_sub_id").and_then(|v| v.as_str()),
                            src.get("cat_source").and_then(|v| v.as_str()),
                            src.get("cat_confidence").and_then(|v| v.as_f64()),
                            src.get("cat_reason").and_then(|v| v.as_str()),
                            src.get("cat_evidence").and_then(|v| v.as_str()),
                            t,
                            target_id
                        ],
                    )?;
                    category_inherited = true;
                } else if s_user && t_user {
                    category_conflicts.push(json!({
                        "categoryId": sc,
                        "sourceCategoryId": sc,
                        "targetCategoryId": tc,
                        "kept": "target",
                    }));
                }
            }
            _ => {}
        }
    }

    let tgt_title = tgt.get("title").and_then(|v| v.as_str()).unwrap_or("");
    let merge_note = format!("已合并到 #{target_id}《{tgt_title}》");
    let existing_notes = src.get("notes").and_then(|v| v.as_str()).unwrap_or("").trim();
    let new_notes = if existing_notes.is_empty() {
        merge_note
    } else {
        format!("{existing_notes}\n{merge_note}")
    };
    tx.execute(
        "UPDATE items SET status='trashed', notes=?1, updated_at=?2 WHERE id=?3",
        params![new_notes, t, source_id],
    )?;
    tx.execute(
        "UPDATE items SET updated_at=?1 WHERE id=?2",
        params![t, target_id],
    )?;
    tx.commit()?;
    sync_items_fts(&conn, target_id);
    sync_items_fts(&conn, source_id);
    let _ = super::super::classify::match_item_avatars_db(&conn, target_id);
    let _ = super::super::classify::apply_category_evidence(&conn, target_id, true);
    mark_search_dirty(&conn, target_id);
    mark_search_dirty(&conn, source_id);
    let target = get_item_detail(&conn, target_id)?;
    Ok(Json(json!({
        "movedAssets": moved_assets,
        "movedImages": 0,
        "targetId": target_id,
        "categoryInherited": category_inherited,
        "categoryConflicts": category_conflicts,
        "loadoutMerge": { "moved": moved_loadouts },
        "cleanupIgnoresMoved": moved_ignores,
        "target": target,
    })))
}

// ---------- Item tags ----------

pub async fn post_item_tags(
    State(state): State<AppState>,
    Path(id): Path<i64>,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    let mut conn = state.db.conn()?;
    let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    if item_row_json(&tx, id)?.is_none() {
        return Err(ApiError(AppError::not_found("条目不存在")));
    }
    let names: Vec<String> = body
        .get("tags")
        .and_then(|v| v.as_array())
        .map(|a| a.iter().filter_map(|x| x.as_str().map(|s| s.to_string())).collect())
        .unwrap_or_default();
    let existing_tag_ids: HashSet<i64> = {
        let mut stmt = tx.prepare("SELECT tag_id FROM item_tags WHERE item_id = ?1")?;
        let rows = stmt.query_map([id], |r| r.get::<_, i64>(0))?;
        rows.filter_map(|r| r.ok()).collect()
    };
    attach_tags(&tx, id, &names, "manual")?;
    let after_tags: Vec<(i64, String)> = {
        let mut stmt = tx.prepare("SELECT tag_id, source FROM item_tags WHERE item_id = ?1")?;
        let rows = stmt.query_map([id], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))?;
        rows.filter_map(|r| r.ok()).collect()
    };
    let mut undo_changes = Vec::new();
    for (tid, src) in after_tags {
        if !existing_tag_ids.contains(&tid) {
            undo_changes.push(json!({
                "table": "item_tags",
                "key": { "item_id": id, "tag_id": tid },
                "columns": ["source"],
                "before": Value::Null,
                "after": { "source": src },
            }));
        }
    }
    if !undo_changes.is_empty() {
        let _ = record_undo(&tx, "item_tags", "添加标签", &undo_changes);
    }
    tx.commit()?;
    let item = get_item_detail(&conn, id)?
        .ok_or_else(|| AppError::not_found("条目不存在"))?;
    Ok(Json(item))
}

pub async fn delete_item_tag(
    State(state): State<AppState>,
    Path((id, tag_id)): Path<(i64, i64)>,
) -> ApiResult<Json<Value>> {
    let mut conn = state.db.conn()?;
    let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    if item_row_json(&tx, id)?.is_none() {
        return Err(ApiError(AppError::not_found("条目不存在")));
    }
    let existing_src: Option<String> = tx
        .query_row(
            "SELECT source FROM item_tags WHERE item_id=?1 AND tag_id=?2",
            params![id, tag_id],
            |r| r.get(0),
        )
        .optional()?;
    let deleted = tx.execute(
        "DELETE FROM item_tags WHERE item_id=?1 AND tag_id=?2",
        params![id, tag_id],
    )?;
    if deleted > 0 {
        sync_items_fts(&tx, id);
        mark_search_dirty(&tx, id);
        if let Some(old_src) = existing_src {
            let _ = record_undo(
                &tx,
                "item_tags",
                "移除标签",
                &[json!({
                    "table": "item_tags",
                    "key": { "item_id": id, "tag_id": tag_id },
                    "columns": ["source"],
                    "before": { "source": old_src },
                    "after": Value::Null,
                })],
            );
        }
    }
    tx.commit()?;
    let item = get_item_detail(&conn, id)?
        .ok_or_else(|| AppError::not_found("条目不存在"))?;
    Ok(Json(item))
}

// ---------- Collections ----------

pub async fn create_collection(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    let name = body
        .get("name")
        .and_then(|v| v.as_str())
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| AppError::invalid("name 必填"))?;
    let conn = state.db.conn()?;
    let id: i64 = match conn
        .query_row("SELECT id FROM collections WHERE name=?1", [name], |r| r.get(0))
        .optional()?
    {
        Some(ex) => ex,
        None => {
            conn.execute(
                "INSERT INTO collections(name, kind, sort, created_at) VALUES (?1, 'manual', 0, ?2)",
                params![name, now_iso()],
            )?;
            conn.last_insert_rowid()
        }
    };
    if let Some(arr) = body.get("itemIds").and_then(|v| v.as_array()) {
        for v in arr {
            if let Some(iid) = to_pos_i64_val(Some(v)) {
                let _ = conn.execute(
                    "INSERT OR IGNORE INTO collection_items(collection_id, item_id, position) VALUES (?1, ?2, 0)",
                    params![id, iid],
                );
            }
        }
    }
    let count: i64 = conn.query_row(
        "SELECT COUNT(*) FROM collection_items WHERE collection_id=?1",
        [id],
        |r| r.get(0),
    )?;
    Ok(Json(json!({ "id": id, "name": name, "itemCount": count })))
}

pub async fn delete_collection(
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> ApiResult<Json<Value>> {
    let conn = state.db.conn()?;
    conn.execute("DELETE FROM collections WHERE id=?1", [id])?;
    Ok(Json(json!({ "ok": true })))
}

pub async fn add_collection_items(
    State(state): State<AppState>,
    Path(id): Path<i64>,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    let conn = state.db.conn()?;
    let mut added = 0usize;
    if let Some(arr) = body.get("itemIds").and_then(|v| v.as_array()) {
        for v in arr {
            if let Some(iid) = to_pos_i64_val(Some(v)) {
                added += conn
                    .execute(
                        "INSERT OR IGNORE INTO collection_items(collection_id, item_id, position) VALUES (?1, ?2, 0)",
                        params![id, iid],
                    )
                    .unwrap_or(0);
            }
        }
    }
    let count: i64 = conn.query_row(
        "SELECT COUNT(*) FROM collection_items WHERE collection_id=?1",
        [id],
        |r| r.get(0),
    )?;
    Ok(Json(json!({ "added": added, "itemCount": count })))
}

pub async fn remove_collection_item(
    State(state): State<AppState>,
    Path((id, item_id)): Path<(i64, i64)>,
) -> ApiResult<Json<Value>> {
    let conn = state.db.conn()?;
    conn.execute(
        "DELETE FROM collection_items WHERE collection_id=?1 AND item_id=?2",
        params![id, item_id],
    )?;
    Ok(Json(json!({ "ok": true })))
}
