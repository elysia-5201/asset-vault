use super::{query_all_json, value_ref_to_json};
use crate::error::{ApiError, ApiResult};
use crate::state::AppState;
use av_core::error::AppError;
use av_db::repo::now_iso;
use axum::extract::{Path as AxumPath, State};
use axum::routing::{get, post};
use axum::{Json, Router};
use rusqlite::{params, types::Value as SqlVal, OptionalExtension};
use serde_json::{json, Map, Value};
use std::collections::HashSet;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/api/undo", get(list_undo))
        .route("/api/undo/{id}", post(apply_undo))
}

fn allowed_cols(table: &str) -> Option<&'static [&'static str]> {
    match table {
        "assets" => Some(&["item_id", "status", "size", "mtime", "path", "path_norm", "root_id", "discovered_by", "sha256"]),
        "asset_units" => Some(&["item_id"]),
        "items" => Some(&[
            "cat_id", "cat_sub_id", "cat_source", "cat_confidence", "cat_reason", "cat_evidence", "cat_assigned_at",
            "cat_suggest_id", "cat_suggest_sub_id", "cat_suggest_confidence", "cat_suggest_reason",
            "cat_suggest_evidence", "cat_suggest_at", "compat_declared_count", "status",
            "is_universal", "universal_source",
            "source_site", "source_item_id", "source_url", "canonical_url", "updated_at",
        ]),
        "item_tags" => Some(&["source"]),
        "item_images" => Some(&[
            "item_id", "role", "origin", "source_url", "file_path", "thumb_path",
            "width", "height", "bytes", "sha256", "position", "created_at",
        ]),
        "item_avatars" => Some(&["match", "confidence", "evidence", "source"]),
        "asset_version_links" => Some(&["item_id"]),
        "asset_version_link_history" => Some(&["item_id"]),
        "project_imports" => Some(&["item_id"]),
        "project_refs" => Some(&["asset_id", "file_path", "scanned_at"]),
        "import_plans" => Some(&["status", "version"]),
        _ => None,
    }
}

fn relation_keys(table: &str) -> Option<&'static [&'static str]> {
    match table {
        "item_tags" => Some(&["item_id", "tag_id"]),
        "item_avatars" => Some(&["item_id", "avatar_id"]),
        "project_refs" => Some(&["project_id", "item_id", "guid"]),
        _ => None,
    }
}

fn json_to_sql(v: &Value) -> SqlVal {
    match v {
        Value::Null => SqlVal::Null,
        Value::Bool(b) => SqlVal::Integer(if *b { 1 } else { 0 }),
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                SqlVal::Integer(i)
            } else {
                SqlVal::Real(n.as_f64().unwrap_or(0.0))
            }
        }
        Value::String(s) => SqlVal::Text(s.clone()),
        other => SqlVal::Text(other.to_string()),
    }
}

fn json_eq(a: &Value, b: &Value) -> bool {
    a == b
}

fn scan_is_settled(conn: &rusqlite::Connection, applied_by: Option<&str>) -> bool {
    let Some(s) = applied_by else { return false };
    let Ok(job_id) = s.trim().parse::<i64>() else { return false };
    if job_id <= 0 {
        return false;
    }
    let state: Option<String> = conn
        .query_row("SELECT state FROM jobs WHERE id = ?1", params![job_id], |r| r.get(0))
        .optional()
        .unwrap_or(None);
    let Some(st) = state else { return false };
    if !matches!(st.as_str(), "done" | "failed" | "cancelled" | "abandoned") {
        return false;
    }
    let active: Option<i64> = conn
        .query_row(
            "SELECT 1 FROM index_tasks WHERE job_id = ?1 AND state IN ('queued','running','waiting_retry') LIMIT 1",
            params![job_id],
            |r| r.get(0),
        )
        .optional()
        .unwrap_or(None);
    active.is_none()
}

fn sync_fts_item(conn: &rusqlite::Connection, item_id: i64) {
    let _ = conn.execute("DELETE FROM items_fts WHERE rowid = ?1", params![item_id]);
    let _ = conn.execute(
        "INSERT INTO items_fts(rowid, title, shop_name, author, description, notes, tags_text) \
         SELECT i.id, COALESCE(i.title, ''), COALESCE(i.shop_name, ''), COALESCE(i.author, ''), \
                COALESCE(i.description, ''), COALESCE(i.notes, ''), \
                COALESCE((SELECT GROUP_CONCAT(t.name, ' ') FROM item_tags it JOIN tags t ON t.id = it.tag_id WHERE it.item_id = i.id), '') \
         FROM items i WHERE i.id = ?1",
        params![item_id],
    );
}

async fn list_undo(State(state): State<AppState>) -> ApiResult<Json<Value>> {
    let conn = state.db.conn()?;
    let ops = query_all_json(
        &conn,
        "SELECT u.id, u.kind, u.label, u.created_at, u.status, u.undone_at \
         FROM undo_operations u \
         WHERE u.status = 'available' AND (u.kind <> 'scan' OR ( \
           u.applied_by IS NOT NULL \
           AND EXISTS(SELECT 1 FROM jobs j WHERE j.id = CAST(u.applied_by AS INTEGER) AND j.state IN ('done','failed','cancelled','abandoned')) \
           AND NOT EXISTS(SELECT 1 FROM index_tasks t WHERE t.job_id = CAST(u.applied_by AS INTEGER) AND t.state IN ('queued','running','waiting_retry')) \
         )) ORDER BY u.id DESC LIMIT 20",
        &[],
    )?;
    Ok(Json(json!({ "operations": ops })))
}

async fn apply_undo(
    State(state): State<AppState>,
    AxumPath(id_raw): AxumPath<String>,
    body: Option<Json<Value>>,
) -> ApiResult<Json<Value>> {
    let confirmed = body
        .as_ref()
        .and_then(|Json(v)| v.get("confirm"))
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    if !confirmed {
        return Err(ApiError(AppError::invalid("请确认撤销（confirm: true）")));
    }
    if id_raw.is_empty() || !id_raw.chars().all(|c| c.is_ascii_digit()) {
        return Err(ApiError(AppError::invalid("撤銷記錄編號無效")));
    }
    let id = id_raw
        .parse::<i64>()
        .ok()
        .filter(|n| *n >= 1)
        .ok_or_else(|| AppError::invalid("撤銷記錄編號無效"))?;

    let mut conn = state.db.conn()?;
    let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let row: Option<(String, String, String, Option<String>)> = tx
        .query_row(
            "SELECT status, payload_json, kind, applied_by FROM undo_operations WHERE id = ?1",
            params![id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .optional()?;
    let Some((status, payload_json, kind, applied_by)) = row else {
        return Err(ApiError(AppError::not_found("撤销记录不存在")));
    };
    if status != "available" {
        return Err(ApiError(
            AppError::conflict("这条撤销记录已不可用").with_details(json!({ "code": "UNDO_NOT_AVAILABLE" })),
        ));
    }
    if kind == "scan" && !scan_is_settled(&tx, applied_by.as_deref()) {
        return Err(ApiError(
            AppError::conflict("扫描任务或索引任务仍在运行，请稍后再撤销")
                .with_details(json!({ "code": "UNDO_SCAN_ACTIVE" })),
        ));
    }

    let payload: Value = serde_json::from_str(&payload_json)
        .map_err(|_| AppError::conflict("撤销记录格式无效"))?;
    if payload.get("version").and_then(|v| v.as_i64()) != Some(1) {
        return Err(ApiError(AppError::conflict("撤销记录版本不受支持")));
    }
    let mut changes: Vec<Value> = payload
        .get("changes")
        .and_then(|v| v.as_array())
        .cloned()
        .ok_or_else(|| AppError::conflict("撤销记录版本不受支持"))?;

    {
        let mut stmt = tx.prepare("SELECT payload_json FROM undo_operation_chunks WHERE operation_id = ?1 ORDER BY id")?;
        let chunk_rows = stmt.query_map(params![id], |r| r.get::<_, String>(0))?;
        for ch in chunk_rows {
            let parsed: Value = serde_json::from_str(&ch?)
                .map_err(|_| AppError::conflict("撤销记录分段无效"))?;
            if parsed.get("version").and_then(|v| v.as_i64()) != Some(1) {
                return Err(ApiError(AppError::conflict("撤销记录分段无效")));
            }
            let arr = parsed
                .get("changes")
                .and_then(|v| v.as_array())
                .ok_or_else(|| AppError::conflict("撤销记录分段无效"))?;
            changes.extend(arr.iter().cloned());
        }
    }

    for c in &changes {
        let table = c.get("table").and_then(|v| v.as_str()).unwrap_or("");
        let allowed = allowed_cols(table)
            .ok_or_else(|| AppError::conflict("撤销记录包含不支持的字段"))?;
        let cols: Vec<&str> = c
            .get("columns")
            .and_then(|v| v.as_array())
            .map(|arr| arr.iter().filter_map(|x| x.as_str()).collect())
            .unwrap_or_default();
        if cols.iter().any(|col| !allowed.contains(col)) {
            return Err(ApiError(AppError::conflict("撤销记录包含不支持的字段")));
        }
        let key_obj = c
            .get("key")
            .and_then(|v| v.as_object())
            .ok_or_else(|| AppError::conflict("撤销记录标识无效"))?;
        let expected_keys = relation_keys(table).unwrap_or(&["id"]);
        if key_obj.len() != expected_keys.len() || expected_keys.iter().any(|k| !key_obj.contains_key(*k)) {
            return Err(ApiError(AppError::conflict("撤销记录标识无效")));
        }
        let where_clause = expected_keys
            .iter()
            .map(|k| format!("{k} = ?"))
            .collect::<Vec<_>>()
            .join(" AND ");
        let key_vals: Vec<SqlVal> = expected_keys
            .iter()
            .map(|k| json_to_sql(&key_obj[*k]))
            .collect();
        let select_sql = format!("SELECT {} FROM {table} WHERE {where_clause}", cols.join(", "));
        let current: Option<Map<String, Value>> = tx
            .query_row(&select_sql, rusqlite::params_from_iter(key_vals), |r| {
                let mut m = Map::new();
                for (i, col) in cols.iter().enumerate() {
                    m.insert((*col).to_string(), value_ref_to_json(r.get_ref(i)?));
                }
                Ok(m)
            })
            .optional()?;
        let after = c.get("after").unwrap_or(&Value::Null);
        let expected_missing = after.is_null();
        if expected_missing && current.is_some() {
            return Err(ApiError(
                AppError::conflict("记录已有更新，未执行撤销")
                    .with_details(json!({ "code": "UNDO_STALE", "table": table, "key": key_obj })),
            ));
        }
        if !expected_missing {
            let Some(cur_map) = current else {
                return Err(ApiError(
                    AppError::conflict("记录已有更新，未执行撤销")
                        .with_details(json!({ "code": "UNDO_STALE", "table": table, "key": key_obj })),
                ));
            };
            let after_obj = after.as_object();
            for col in &cols {
                let expected = after_obj.and_then(|o| o.get(*col)).unwrap_or(&Value::Null);
                let actual = cur_map.get(*col).unwrap_or(&Value::Null);
                if !json_eq(actual, expected) {
                    return Err(ApiError(
                        AppError::conflict("记录已有更新，未执行撤销")
                            .with_details(json!({ "code": "UNDO_STALE", "table": table, "key": key_obj })),
                    ));
                }
            }
        }
    }

    // Safety guard for ownership_split undo: block if moved assets have active tasks/plans or structure jobs.
    if kind == "ownership_split" {
        let mut split_asset_ids: Vec<i64> = Vec::new();
        let mut dest_item_id: Option<i64> = None;
        for c in &changes {
            if c.get("table").and_then(|v| v.as_str()) == Some("assets") {
                if let Some(aid) = c.pointer("/key/id").and_then(|v| v.as_i64()) {
                    split_asset_ids.push(aid);
                }
                if dest_item_id.is_none() {
                    dest_item_id = c.pointer("/after/item_id").and_then(|v| v.as_i64());
                }
            }
        }
        for aid in &split_asset_ids {
            let active_idx: bool = tx
                .query_row(
                    "SELECT 1 FROM index_tasks WHERE asset_id = ?1 AND state IN ('queued','running','waiting_retry') LIMIT 1",
                    params![aid],
                    |_| Ok(true),
                )
                .optional()?
                .unwrap_or(false);
            let active_plan: bool = tx
                .query_row(
                    "SELECT 1 FROM import_plan_items ipi JOIN import_plans ip ON ip.id = ipi.plan_id WHERE ipi.asset_id = ?1 AND ip.status IN ('planned','ready','needs_confirmation','executing') LIMIT 1",
                    params![aid],
                    |_| Ok(true),
                )
                .optional()?
                .unwrap_or(false);
            if active_idx || active_plan {
                return Err(ApiError(
                    AppError::conflict("关联资产存在进行中的索引或导入计划，无法撤销拆分")
                        .with_details(json!({ "code": "UNDO_STALE", "assetId": aid })),
                ));
            }
        }
        if let Some(dest_id) = dest_item_id {
            let active_struct: bool = tx
                .query_row(
                    "SELECT 1 FROM jobs WHERE kind = 'structure' AND state NOT IN ('done','failed','cancelled','abandoned') \
                     AND (item_id IS NULL OR item_id = ?1) LIMIT 1",
                    params![dest_id],
                    |_| Ok(true),
                )
                .optional()?
                .unwrap_or(false);
            if active_struct {
                return Err(ApiError(
                    AppError::conflict("目标条目正在进行结构扫描，请稍后再撤销")
                        .with_details(json!({ "code": "UNDO_STALE", "itemId": dest_id })),
                ));
            }
        }
    }

    let mut retagged: HashSet<i64> = HashSet::new();
    let mut moved_assets: Vec<i64> = Vec::new();
    let mut has_explicit_asset_units = false;
    let mut search_dirty_items: HashSet<i64> = HashSet::new();
    for c in &changes {
        let table = c.get("table").and_then(|v| v.as_str()).unwrap_or("");
        let cols: Vec<&str> = c
            .get("columns")
            .and_then(|v| v.as_array())
            .map(|arr| arr.iter().filter_map(|x| x.as_str()).collect())
            .unwrap_or_default();
        let expected_keys = relation_keys(table).unwrap_or(&["id"]);
        let Some(key_obj) = c.get("key").and_then(|v| v.as_object()) else {
            return Err(ApiError(AppError::invalid("Undo record missing key object")));
        };
        let key_vals: Vec<SqlVal> = expected_keys
            .iter()
            .map(|k| json_to_sql(key_obj.get(*k).unwrap_or(&Value::Null)))
            .collect();
        let predicate = expected_keys.iter().map(|k| format!("{k} = ?")).collect::<Vec<_>>().join(" AND ");
        let before = c.get("before").unwrap_or(&Value::Null);
        let after = c.get("after").unwrap_or(&Value::Null);

        if table == "item_tags" {
            if let Some(iid) = key_obj.get("item_id").and_then(|v| v.as_i64()) {
                retagged.insert(iid);
            }
        }
        if table == "items" {
            if let Some(iid) = key_obj.get("id").and_then(|v| v.as_i64()) {
                retagged.insert(iid);
            }
        }
        if table == "asset_units" {
            has_explicit_asset_units = true;
        }
        if table == "assets" && cols.contains(&"item_id") {
            if let Some(iid) = before.get("item_id").and_then(|v| v.as_i64()) {
                search_dirty_items.insert(iid);
            }
            if let Some(iid) = after.get("item_id").and_then(|v| v.as_i64()) {
                search_dirty_items.insert(iid);
            }
            if kind == "ownership_split" {
                if let Some(aid) = key_obj.get("id").and_then(|v| v.as_i64()) {
                    moved_assets.push(aid);
                }
            }
        }
        if table == "item_images" {
            let cover_used: Option<i64> = tx
                .query_row(
                    "SELECT 1 FROM items WHERE cover_image_id = ?1 LIMIT 1",
                    params![key_obj.get("id").and_then(|v| v.as_i64()).unwrap_or(0)],
                    |r| r.get(0),
                )
                .optional()?;
            if kind != "ownership_split" || !before.is_null() || after.is_null() || cover_used.is_some() {
                return Err(ApiError(
                    AppError::conflict("此图集已有新的使用或封面设置，请先核对")
                        .with_details(json!({ "code": "UNDO_STALE" })),
                ));
            }
            let img_id = key_obj.get("id").and_then(|v| v.as_i64()).unwrap_or(0);
            let item_id = after.get("item_id").and_then(|v| v.as_i64()).unwrap_or(0);
            tx.execute("DELETE FROM item_images WHERE id = ?1 AND item_id = ?2", params![img_id, item_id])?;
            continue;
        }
        if relation_keys(table).is_some() && (before.is_null() || after.is_null()) {
            if before.is_null() {
                let sql = format!("DELETE FROM {table} WHERE {predicate}");
                tx.execute(&sql, rusqlite::params_from_iter(key_vals))?;
            } else {
                let mut ins_cols: Vec<&str> = expected_keys.to_vec();
                ins_cols.extend(cols.iter().copied());
                let marks = vec!["?"; ins_cols.len()].join(", ");
                let mut ins_vals = key_vals;
                for col in &cols {
                    ins_vals.push(json_to_sql(before.get(*col).unwrap_or(&Value::Null)));
                }
                let sql = format!("INSERT INTO {table}({}) VALUES ({marks})", ins_cols.join(", "));
                tx.execute(&sql, rusqlite::params_from_iter(ins_vals))?;
            }
            continue;
        }
        let set_clause = cols.iter().map(|col| format!("{col} = ?")).collect::<Vec<_>>().join(", ");
        let mut upd_vals: Vec<SqlVal> = cols
            .iter()
            .map(|col| json_to_sql(before.get(*col).unwrap_or(&Value::Null)))
            .collect();
        upd_vals.extend(key_vals);
        let sql = format!("UPDATE {table} SET {set_clause} WHERE {predicate}");
        tx.execute(&sql, rusqlite::params_from_iter(upd_vals))?;

        if table == "assets" {
            let status_was_trashed = before.get("status").and_then(|v| v.as_str()) == Some("trashed");
            let size_changed = before.get("size") != after.get("size");
            let mtime_changed = before.get("mtime") != after.get("mtime");
            if status_was_trashed || size_changed || mtime_changed {
                let aid = key_obj.get("id").and_then(|v| v.as_i64()).unwrap_or(0);
                tx.execute(
                    "UPDATE assets SET sha256 = NULL, sha256_state = 'pending', index_state = 'pending', \
                     index_error = NULL, indexed_at = NULL, content_version = NULL, archive_listing = NULL WHERE id = ?1",
                    params![aid],
                )?;
            }
        }
    }

    if !has_explicit_asset_units {
        for aid in moved_assets {
            let _ = tx.execute(
                "UPDATE asset_units SET item_id = (SELECT a.item_id FROM assets a WHERE a.id = asset_units.asset_id) WHERE asset_id = ?1",
                params![aid],
            );
        }
    }
    for iid in retagged {
        sync_fts_item(&tx, iid);
        crate::routes::domain_a::common::mark_search_dirty(&tx, iid);
    }
    for iid in search_dirty_items {
        crate::routes::domain_a::common::mark_search_dirty(&tx, iid);
    }
    let updated = tx.execute(
        "UPDATE undo_operations SET status = 'undone', undone_at = ?1 WHERE id = ?2 AND status = 'available'",
        params![now_iso(), id],
    )?;
    if updated != 1 {
        return Err(ApiError(AppError::conflict("撤销记录已被其他操作更新")));
    }
    tx.commit()?;
    Ok(Json(json!({ "undone": true, "id": id, "restored": changes.len() })))
}
