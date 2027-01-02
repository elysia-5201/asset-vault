use super::{query_all_json, value_ref_to_json};
use crate::error::{ApiError, ApiResult};
use crate::state::AppState;
use av_core::error::AppError;
use av_db::repo::now_iso;
use axum::extract::{Path as AxumPath, Query, State};
use axum::routing::{get, post};
use axum::{Json, Router};
use rusqlite::{params, types::Value as SqlVal, OptionalExtension};
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/api/undo", get(list_undo))
        .route("/api/undo/{id}", post(apply_undo))
        .route("/api/undo/{id}/redo", post(apply_redo))
}

fn allowed_cols(table: &str) -> Option<&'static [&'static str]> {
    match table {
        "assets" => Some(&[
            "item_id",
            "status",
            "size",
            "mtime",
            "path",
            "path_norm",
            "root_id",
            "discovered_by",
            "sha256",
        ]),
        "asset_units" => Some(&["item_id"]),
        "items" => Some(&[
            "title",
            "title_ja",
            "shop_name",
            "shop_subdomain",
            "author",
            "price_text",
            "price_yen",
            "purchased",
            "published_at",
            "category_name",
            "category_parent",
            "description",
            "adult",
            "rating",
            "favorite",
            "notes",
            "cover_image_id",
            "source_gone",
            "cat_id",
            "cat_sub_id",
            "cat_source",
            "cat_confidence",
            "cat_reason",
            "cat_evidence",
            "cat_assigned_at",
            "cat_suggest_id",
            "cat_suggest_sub_id",
            "cat_suggest_confidence",
            "cat_suggest_reason",
            "cat_suggest_evidence",
            "cat_suggest_at",
            "compat_declared_count",
            "status",
            "is_universal",
            "universal_source",
            "source_site",
            "source_item_id",
            "source_url",
            "canonical_url",
            "updated_at",
        ]),
        "item_tags" => Some(&["source"]),
        "item_images" => Some(&[
            "item_id",
            "role",
            "origin",
            "source_url",
            "file_path",
            "thumb_path",
            "width",
            "height",
            "bytes",
            "sha256",
            "position",
            "created_at",
        ]),
        "item_avatars" => Some(&["match", "confidence", "evidence", "source"]),
        "item_avatar_candidates" => Some(&[
            "item_id",
            "avatar_id",
            "canonical_key",
            "display_name",
            "booth_item_id",
            "confidence",
            "source",
            "evidence_json",
            "state",
            "created_at",
            "updated_at",
        ]),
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
        "item_avatar_candidates" => Some(&["id"]),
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
    if a == b {
        return true;
    }
    if let (Value::Number(na), Value::Number(nb)) = (a, b) {
        if let (Some(ia), Some(ib)) = (na.as_i64(), nb.as_i64()) {
            return ia == ib;
        }
        if let (Some(fa), Some(fb)) = (na.as_f64(), nb.as_f64()) {
            return fa.is_finite() && fb.is_finite() && fa == fb;
        }
    }
    false
}

/// Resolve and validate columns for a change record.
/// For relation add/remove entries with legacy empty `columns`, infer allowlisted columns
/// from the non-null `before`/`after` state so fields like `item_tags.source` are preserved.
/// For non-relation or update entries, reject empty `columns` so Pass 2 never generates `SET  WHERE`.
fn resolve_change_cols<'a>(
    c: &'a Value,
    table: &str,
    allowed: &'static [&'static str],
) -> Result<Vec<&'a str>, AppError> {
    let before = c.get("before").unwrap_or(&Value::Null);
    let after = c.get("after").unwrap_or(&Value::Null);
    let is_relation_toggle =
        relation_keys(table).is_some() && (before.is_null() || after.is_null());

    let mut cols: Vec<&'a str> = c
        .get("columns")
        .and_then(|v| v.as_array())
        .map(|arr| arr.iter().filter_map(|x| x.as_str()).collect())
        .unwrap_or_default();

    if cols.iter().any(|col| !allowed.contains(col)) {
        return Err(AppError::conflict("撤销记录包含不支持的字段"));
    }

    if cols.is_empty() {
        if !is_relation_toggle {
            return Err(AppError::conflict("撤销记录缺少可恢复字段"));
        }
        let source_obj = if !before.is_null() {
            before.as_object()
        } else {
            after.as_object()
        };
        if let Some(obj) = source_obj {
            for &col in allowed {
                if obj.contains_key(col) {
                    cols.push(col);
                }
            }
        }
    }
    Ok(cols)
}

fn check_insert_parents_exist(
    tx: &rusqlite::Transaction<'_>,
    table: &str,
    key_obj: &Map<String, Value>,
    target_state: &Value,
) -> rusqlite::Result<bool> {
    match table {
        "item_tags" => {
            let item_id = key_obj.get("item_id").and_then(|v| v.as_i64()).unwrap_or(0);
            let tag_id = key_obj.get("tag_id").and_then(|v| v.as_i64()).unwrap_or(0);
            let item_ok: bool = tx
                .query_row("SELECT 1 FROM items WHERE id = ?1", [item_id], |_| Ok(true))
                .optional()?
                .unwrap_or(false);
            let tag_ok: bool = tx
                .query_row("SELECT 1 FROM tags WHERE id = ?1", [tag_id], |_| Ok(true))
                .optional()?
                .unwrap_or(false);
            Ok(item_ok && tag_ok)
        }
        "item_avatars" => {
            let item_id = key_obj.get("item_id").and_then(|v| v.as_i64()).unwrap_or(0);
            let avatar_id = key_obj.get("avatar_id").and_then(|v| v.as_i64()).unwrap_or(0);
            let item_ok: bool = tx
                .query_row("SELECT 1 FROM items WHERE id = ?1", [item_id], |_| Ok(true))
                .optional()?
                .unwrap_or(false);
            let av_ok: bool = tx
                .query_row("SELECT 1 FROM avatars WHERE id = ?1", [avatar_id], |_| Ok(true))
                .optional()?
                .unwrap_or(false);
            Ok(item_ok && av_ok)
        }
        "project_refs" => {
            let proj_id = key_obj.get("project_id").and_then(|v| v.as_i64()).unwrap_or(0);
            let item_id = key_obj.get("item_id").and_then(|v| v.as_i64()).unwrap_or(0);
            let proj_ok: bool = tx
                .query_row("SELECT 1 FROM projects WHERE id = ?1", [proj_id], |_| Ok(true))
                .optional()?
                .unwrap_or(false);
            let item_ok: bool = tx
                .query_row("SELECT 1 FROM items WHERE id = ?1", [item_id], |_| Ok(true))
                .optional()?
                .unwrap_or(false);
            let asset_ok = match target_state.get("asset_id").and_then(|v| v.as_i64()) {
                Some(aid) => tx
                    .query_row("SELECT 1 FROM assets WHERE id = ?1", [aid], |_| Ok(true))
                    .optional()?
                    .unwrap_or(false),
                None => true,
            };
            Ok(proj_ok && item_ok && asset_ok)
        }
        "item_images" => {
            let item_id = target_state.get("item_id").and_then(|v| v.as_i64()).unwrap_or(0);
            let item_ok: bool = tx
                .query_row("SELECT 1 FROM items WHERE id = ?1", [item_id], |_| Ok(true))
                .optional()?
                .unwrap_or(false);
            Ok(item_ok)
        }
        _ => Ok(true),
    }
}

fn map_constraint_err(
    err: rusqlite::Error,
    stale_code: &str,
    stale_msg: &str,
    table: &str,
    key_obj: &Map<String, Value>,
) -> ApiError {
    if let rusqlite::Error::SqliteFailure(ref sqlite_err, _) = err {
        if sqlite_err.code == rusqlite::ErrorCode::ConstraintViolation {
            return ApiError(AppError::conflict(stale_msg).with_details(json!({
                "code": stale_code,
                "table": table,
                "key": key_obj,
                "reason": "constraint_violation",
            })));
        }
    }
    ApiError(AppError::internal(err.to_string()))
}

fn scan_is_settled(conn: &rusqlite::Connection, applied_by: Option<&str>) -> bool {
    let Some(s) = applied_by else { return false };
    let Ok(job_id) = s.trim().parse::<i64>() else {
        return false;
    };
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

async fn list_undo(
    State(state): State<AppState>,
    Query(q): Query<HashMap<String, String>>,
) -> ApiResult<Json<Value>> {
    let conn = state.db.conn()?;
    let include_undone = q
        .get("includeUndone")
        .map(|s| s == "1" || s.eq_ignore_ascii_case("true"))
        .unwrap_or(false);
    let sql = if include_undone {
        "SELECT u.id, u.kind, u.label, u.created_at, u.status, u.undone_at \
         FROM undo_operations u \
         WHERE u.status IN ('available', 'undone') AND (u.kind <> 'scan' OR ( \
           u.applied_by IS NOT NULL \
           AND EXISTS(SELECT 1 FROM jobs j WHERE j.id = CAST(u.applied_by AS INTEGER) AND j.state IN ('done','failed','cancelled','abandoned')) \
           AND NOT EXISTS(SELECT 1 FROM index_tasks t WHERE t.job_id = CAST(u.applied_by AS INTEGER) AND t.state IN ('queued','running','waiting_retry')) \
         )) ORDER BY u.id DESC LIMIT 40"
    } else {
        "SELECT u.id, u.kind, u.label, u.created_at, u.status, u.undone_at \
         FROM undo_operations u \
         WHERE u.status = 'available' AND (u.kind <> 'scan' OR ( \
           u.applied_by IS NOT NULL \
           AND EXISTS(SELECT 1 FROM jobs j WHERE j.id = CAST(u.applied_by AS INTEGER) AND j.state IN ('done','failed','cancelled','abandoned')) \
           AND NOT EXISTS(SELECT 1 FROM index_tasks t WHERE t.job_id = CAST(u.applied_by AS INTEGER) AND t.state IN ('queued','running','waiting_retry')) \
         )) ORDER BY u.id DESC LIMIT 20"
    };
    let ops = query_all_json(&conn, sql, &[])?;
    Ok(Json(json!({ "operations": ops })))
}

async fn apply_undo(
    State(state): State<AppState>,
    AxumPath(id_raw): AxumPath<String>,
    body: Option<Json<Value>>,
) -> ApiResult<Json<Value>> {
    execute_undo_or_redo(state, id_raw, body, false).await
}

async fn apply_redo(
    State(state): State<AppState>,
    AxumPath(id_raw): AxumPath<String>,
    body: Option<Json<Value>>,
) -> ApiResult<Json<Value>> {
    execute_undo_or_redo(state, id_raw, body, true).await
}

async fn execute_undo_or_redo(
    state: AppState,
    id_raw: String,
    body: Option<Json<Value>>,
    is_redo: bool,
) -> ApiResult<Json<Value>> {
    let confirmed = body
        .as_ref()
        .and_then(|Json(v)| v.get("confirm"))
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    if !confirmed {
        let msg = if is_redo {
            "请确认重做（confirm: true）"
        } else {
            "请确认撤销（confirm: true）"
        };
        return Err(ApiError(AppError::invalid(msg)));
    }
    let mode = body
        .as_ref()
        .and_then(|Json(v)| v.get("mode"))
        .and_then(|v| v.as_str())
        .unwrap_or("strict");
    if !matches!(mode, "strict" | "skip_conflicts") {
        return Err(ApiError(AppError::invalid("mode 必须是 strict 或 skip_conflicts")));
    }
    if id_raw.is_empty() || !id_raw.chars().all(|c| c.is_ascii_digit()) {
        return Err(ApiError(AppError::invalid("撤销记录编号无效")));
    }
    let id = id_raw
        .parse::<i64>()
        .ok()
        .filter(|n| *n >= 1)
        .ok_or_else(|| AppError::invalid("撤销记录编号无效"))?;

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
    let expected_status = if is_redo { "undone" } else { "available" };
    if status != expected_status {
        let (code, msg) = if is_redo {
            ("REDO_NOT_AVAILABLE", "这条记录当前不可重做")
        } else {
            ("UNDO_NOT_AVAILABLE", "这条撤销记录已不可用")
        };
        return Err(ApiError(
            AppError::conflict(msg).with_details(json!({ "code": code })),
        ));
    }
    if mode == "skip_conflicts" && kind == "ownership_split" {
        return Err(ApiError(
            AppError::conflict("拆分归属撤销必须整体执行，不支持跳过冲突")
                .with_details(json!({ "code": "UNDO_ATOMIC_ONLY" })),
        ));
    }
    if kind == "scan" && !scan_is_settled(&tx, applied_by.as_deref()) {
        return Err(ApiError(
            AppError::conflict("扫描任务或索引任务仍在运行，请稍后再操作")
                .with_details(json!({ "code": "UNDO_SCAN_ACTIVE" })),
        ));
    }

    let mut payload: Value = serde_json::from_str(&payload_json)
        .map_err(|_| AppError::conflict("撤销记录格式无效"))?;
    if payload.get("version").and_then(|v| v.as_i64()) != Some(1) {
        return Err(ApiError(AppError::conflict("撤销记录版本不受支持")));
    }
    let prev_applied_indices: Option<HashSet<usize>> = payload
        .get("applied_indices")
        .and_then(|v| v.as_array())
        .map(|arr| arr.iter().filter_map(|x| x.as_u64().map(|n| n as usize)).collect());
    let mut changes: Vec<Value> = payload
        .get("changes")
        .and_then(|v| v.as_array())
        .cloned()
        .ok_or_else(|| AppError::conflict("撤销记录版本不受支持"))?;

    {
        let mut stmt = tx.prepare(
            "SELECT payload_json FROM undo_operation_chunks WHERE operation_id = ?1 ORDER BY id",
        )?;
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

    let stale_code = if is_redo { "REDO_STALE" } else { "UNDO_STALE" };
    let stale_msg = if is_redo {
        "记录已有更新，未执行重做"
    } else {
        "记录已有更新，未执行撤销"
    };

    // Pass 1: validate schema & partition changes into applicable vs conflicts
    let mut applicable: Vec<&Value> = Vec::with_capacity(changes.len());
    let mut applicable_indices: Vec<usize> = Vec::with_capacity(changes.len());
    let mut conflicts: Vec<Value> = Vec::new();
    for (idx, c) in changes.iter().enumerate() {
        if let Some(ref set) = prev_applied_indices {
            if !set.contains(&idx) {
                continue;
            }
        }
        let table = c.get("table").and_then(|v| v.as_str()).unwrap_or("");
        let allowed = allowed_cols(table)
            .ok_or_else(|| AppError::conflict("撤销记录包含不支持的字段"))?;
        let cols = resolve_change_cols(c, table, allowed)?;
        let key_obj = c
            .get("key")
            .and_then(|v| v.as_object())
            .ok_or_else(|| AppError::conflict("撤销记录标识无效"))?;
        let expected_keys = relation_keys(table).unwrap_or(&["id"]);
        if key_obj.len() != expected_keys.len()
            || expected_keys.iter().any(|k| !key_obj.contains_key(*k))
        {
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
        let select_sql = if cols.is_empty() {
            format!("SELECT 1 FROM {table} WHERE {where_clause}")
        } else {
            let quoted_cols = cols
                .iter()
                .map(|c| format!("\"{c}\""))
                .collect::<Vec<_>>()
                .join(", ");
            format!("SELECT {quoted_cols} FROM {table} WHERE {where_clause}")
        };
        let current: Option<Map<String, Value>> = tx
            .query_row(&select_sql, rusqlite::params_from_iter(key_vals), |r| {
                let mut m = Map::new();
                for (i, col) in cols.iter().enumerate() {
                    m.insert((*col).to_string(), value_ref_to_json(r.get_ref(i)?));
                }
                Ok(m)
            })
            .optional()?;

        let before = c.get("before").unwrap_or(&Value::Null);
        let after = c.get("after").unwrap_or(&Value::Null);
        let expected_state = if is_redo { before } else { after };
        let target_state = if is_redo { after } else { before };
        let expected_missing = expected_state.is_null();
        if expected_missing && current.is_some() {
            conflicts.push(json!({
                "table": table,
                "key": key_obj,
                "reason": "unexpected_exists",
            }));
            continue;
        }
        if expected_missing && !target_state.is_null() {
            let parents_ok = check_insert_parents_exist(&tx, table, key_obj, target_state)?;
            if !parents_ok {
                conflicts.push(json!({
                    "table": table,
                    "key": key_obj,
                    "reason": "parent_missing",
                }));
                continue;
            }
        }
        if !expected_missing {
            let Some(cur_map) = current else {
                conflicts.push(json!({
                    "table": table,
                    "key": key_obj,
                    "reason": "missing",
                }));
                continue;
            };
            let exp_obj = expected_state.as_object();
            let mut changed_cols = Vec::new();
            for col in &cols {
                let expected = exp_obj.and_then(|o| o.get(*col)).unwrap_or(&Value::Null);
                let actual = cur_map.get(*col).unwrap_or(&Value::Null);
                if !json_eq(actual, expected) {
                    changed_cols.push(*col);
                }
            }
            if !changed_cols.is_empty() {
                conflicts.push(json!({
                    "table": table,
                    "key": key_obj,
                    "reason": "value_changed",
                    "columns": changed_cols,
                }));
                continue;
            }
        }
        applicable.push(c);
        applicable_indices.push(idx);
    }

    if (mode == "strict" && !conflicts.is_empty()) || applicable.is_empty() {
        let first_table = conflicts
            .first()
            .and_then(|v| v.get("table"))
            .cloned()
            .unwrap_or(Value::Null);
        let first_key = conflicts
            .first()
            .and_then(|v| v.get("key"))
            .cloned()
            .unwrap_or(Value::Null);
        return Err(ApiError(AppError::conflict(stale_msg).with_details(json!({
            "code": stale_code,
            "table": first_table,
            "key": first_key,
            "applicable": applicable.len(),
            "skipped": conflicts.len(),
            "conflicts": conflicts,
        }))));
    }

    // Safety guard for ownership_split: block if items are missing/trashed or moved assets have active tasks/plans or structure jobs.
    if kind == "ownership_split" {
        let mut split_asset_ids: Vec<i64> = Vec::new();
        let mut split_item_ids: HashSet<i64> = HashSet::new();
        for c in &applicable {
            if c.get("table").and_then(|v| v.as_str()) == Some("assets") {
                if let Some(aid) = c.pointer("/key/id").and_then(|v| v.as_i64()) {
                    split_asset_ids.push(aid);
                }
                if let Some(bid) = c.pointer("/before/item_id").and_then(|v| v.as_i64()) {
                    split_item_ids.insert(bid);
                }
                if let Some(aid_item) = c.pointer("/after/item_id").and_then(|v| v.as_i64()) {
                    split_item_ids.insert(aid_item);
                }
            }
        }
        for sid in &split_item_ids {
            let item_active: bool = tx
                .query_row(
                    "SELECT 1 FROM items WHERE id = ?1 AND status <> 'trashed' LIMIT 1",
                    params![sid],
                    |_| Ok(true),
                )
                .optional()?
                .unwrap_or(false);
            if !item_active {
                return Err(ApiError(
                    AppError::conflict("关联条目已删除或已移入回收站，无法操作拆分记录")
                        .with_details(json!({ "code": stale_code, "itemId": sid })),
                ));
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
                    AppError::conflict("关联资产存在进行中的索引或导入计划，无法操作拆分记录")
                        .with_details(json!({ "code": stale_code, "assetId": aid })),
                ));
            }
        }
        for sid in &split_item_ids {
            let active_struct: bool = tx
                .query_row(
                    "SELECT 1 FROM jobs WHERE kind = 'structure' AND state NOT IN ('done','failed','cancelled','abandoned') \
                     AND (item_id IS NULL OR item_id = ?1) LIMIT 1",
                    params![sid],
                    |_| Ok(true),
                )
                .optional()?
                .unwrap_or(false);
            if active_struct {
                return Err(ApiError(
                    AppError::conflict("关联条目正在进行结构扫描，请稍后再操作")
                        .with_details(json!({ "code": stale_code, "itemId": sid })),
                ));
            }
        }
    }

    // Pass 2: apply applicable changes
    let mut retagged: HashSet<i64> = HashSet::new();
    let mut moved_assets: Vec<i64> = Vec::new();
    let mut explicit_asset_unit_ids: HashSet<i64> = HashSet::new();
    let mut search_dirty_items: HashSet<i64> = HashSet::new();

    for c in &applicable {
        let table = c.get("table").and_then(|v| v.as_str()).unwrap_or("");
        let allowed = allowed_cols(table)
            .ok_or_else(|| AppError::conflict("撤销记录包含不支持的字段"))?;
        let cols = resolve_change_cols(c, table, allowed)?;
        let expected_keys = relation_keys(table).unwrap_or(&["id"]);
        let Some(key_obj) = c.get("key").and_then(|v| v.as_object()) else {
            return Err(ApiError(AppError::invalid("Undo record missing key object")));
        };
        let key_vals: Vec<SqlVal> = expected_keys
            .iter()
            .map(|k| json_to_sql(key_obj.get(*k).unwrap_or(&Value::Null)))
            .collect();
        let predicate = expected_keys
            .iter()
            .map(|k| format!("{k} = ?"))
            .collect::<Vec<_>>()
            .join(" AND ");
        let before = c.get("before").unwrap_or(&Value::Null);
        let after = c.get("after").unwrap_or(&Value::Null);
        let target_state = if is_redo { after } else { before };

        if table == "item_tags" {
            if let Some(iid) = key_obj.get("item_id").and_then(|v| v.as_i64()) {
                retagged.insert(iid);
            }
        }
        if table == "item_avatars" {
            if let Some(iid) = key_obj.get("item_id").and_then(|v| v.as_i64()) {
                search_dirty_items.insert(iid);
            }
        }
        if table == "items" {
            if let Some(iid) = key_obj.get("id").and_then(|v| v.as_i64()) {
                retagged.insert(iid);
            }
        }
        if table == "asset_units" {
            if let Some(uid) = key_obj.get("id").and_then(|v| v.as_i64()) {
                explicit_asset_unit_ids.insert(uid);
            }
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
            if !is_redo {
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
                            .with_details(json!({ "code": stale_code })),
                    ));
                }
                let img_id = key_obj.get("id").and_then(|v| v.as_i64()).unwrap_or(0);
                let item_id = after.get("item_id").and_then(|v| v.as_i64()).unwrap_or(0);
                tx.execute(
                    "DELETE FROM item_images WHERE id = ?1 AND item_id = ?2",
                    params![img_id, item_id],
                )
                .map_err(|e| map_constraint_err(e, stale_code, stale_msg, table, key_obj))?;
            } else {
                if kind != "ownership_split" || !before.is_null() || after.is_null() {
                    return Err(ApiError(
                        AppError::conflict("不支持重做该图集记录")
                            .with_details(json!({ "code": stale_code })),
                    ));
                }
                let mut ins_cols: Vec<&str> = expected_keys.to_vec();
                ins_cols.extend(cols.iter().copied());
                let marks = vec!["?"; ins_cols.len()].join(", ");
                let mut ins_vals = key_vals;
                for col in &cols {
                    ins_vals.push(json_to_sql(after.get(*col).unwrap_or(&Value::Null)));
                }
                let sql = format!("INSERT INTO item_images({}) VALUES ({marks})", ins_cols.join(", "));
                tx.execute(&sql, rusqlite::params_from_iter(ins_vals))
                    .map_err(|e| map_constraint_err(e, stale_code, stale_msg, table, key_obj))?;
            }
            continue;
        }
        if relation_keys(table).is_some() && (before.is_null() || after.is_null()) {
            if target_state.is_null() {
                let sql = format!("DELETE FROM {table} WHERE {predicate}");
                tx.execute(&sql, rusqlite::params_from_iter(key_vals))
                    .map_err(|e| map_constraint_err(e, stale_code, stale_msg, table, key_obj))?;
            } else {
                let mut ins_cols: Vec<&str> = expected_keys.to_vec();
                ins_cols.extend(cols.iter().copied());
                let quoted_ins_cols = ins_cols
                    .iter()
                    .map(|c| format!("\"{c}\""))
                    .collect::<Vec<_>>()
                    .join(", ");
                let marks = vec!["?"; ins_cols.len()].join(", ");
                let mut ins_vals = key_vals;
                for col in &cols {
                    ins_vals.push(json_to_sql(target_state.get(*col).unwrap_or(&Value::Null)));
                }
                let sql = format!("INSERT INTO {table}({quoted_ins_cols}) VALUES ({marks})");
                tx.execute(&sql, rusqlite::params_from_iter(ins_vals))
                    .map_err(|e| map_constraint_err(e, stale_code, stale_msg, table, key_obj))?;
            }
            continue;
        }
        let set_clause = cols
            .iter()
            .map(|col| format!("\"{col}\" = ?"))
            .collect::<Vec<_>>()
            .join(", ");
        let mut upd_vals: Vec<SqlVal> = cols
            .iter()
            .map(|col| json_to_sql(target_state.get(*col).unwrap_or(&Value::Null)))
            .collect();
        upd_vals.extend(key_vals);
        let sql = format!("UPDATE {table} SET {set_clause} WHERE {predicate}");
        tx.execute(&sql, rusqlite::params_from_iter(upd_vals))
            .map_err(|e| map_constraint_err(e, stale_code, stale_msg, table, key_obj))?;

        if table == "assets" {
            let prev_state = if is_redo { before } else { after };
            let restored_from_trashed = prev_state.get("status").and_then(|v| v.as_str()) == Some("trashed")
                && target_state.get("status").and_then(|v| v.as_str()) != Some("trashed");
            let size_changed = before.get("size") != after.get("size");
            let mtime_changed = before.get("mtime") != after.get("mtime");
            if restored_from_trashed || size_changed || mtime_changed {
                let aid = key_obj.get("id").and_then(|v| v.as_i64()).unwrap_or(0);
                tx.execute(
                    "UPDATE assets SET sha256 = NULL, sha256_state = 'pending', index_state = 'pending', \
                     index_error = NULL, indexed_at = NULL, content_version = NULL, archive_listing = NULL WHERE id = ?1",
                    params![aid],
                )?;
            }
        }
    }

    // Sync any asset_units (e.g. newly scanned after ownership_split) that were not explicitly tracked in undo_changes.
    for aid in moved_assets {
        if explicit_asset_unit_ids.is_empty() {
            let _ = tx.execute(
                "UPDATE asset_units SET item_id = (SELECT a.item_id FROM assets a WHERE a.id = asset_units.asset_id) WHERE asset_id = ?1",
                params![aid],
            );
        } else {
            let mut unit_ids: Vec<i64> = explicit_asset_unit_ids.iter().copied().collect();
            unit_ids.sort_unstable();
            let ph = unit_ids.iter().map(|_| "?").collect::<Vec<_>>().join(",");
            let mut pv: Vec<SqlVal> = vec![SqlVal::Integer(aid)];
            pv.extend(unit_ids.into_iter().map(SqlVal::Integer));
            let sql = format!(
                "UPDATE asset_units SET item_id = (SELECT a.item_id FROM assets a WHERE a.id = asset_units.asset_id) \
                 WHERE asset_id = ? AND id NOT IN ({ph})"
            );
            let _ = tx.execute(&sql, rusqlite::params_from_iter(pv));
        }
    }
    for iid in retagged {
        crate::routes::domain_a::common::sync_items_fts(&tx, iid);
        crate::routes::domain_a::common::mark_search_dirty(&tx, iid);
    }
    for iid in search_dirty_items {
        crate::routes::domain_a::common::mark_search_dirty(&tx, iid);
    }

    if let Some(obj) = payload.as_object_mut() {
        if applicable_indices.len() < changes.len() {
            obj.insert("applied_indices".into(), json!(applicable_indices));
        } else {
            obj.remove("applied_indices");
        }
    }
    let updated_payload = payload.to_string();

    let updated = if is_redo {
        tx.execute(
            "UPDATE undo_operations SET status = 'available', undone_at = NULL, payload_json = ?1 WHERE id = ?2 AND status = 'undone'",
            params![updated_payload, id],
        )?
    } else {
        tx.execute(
            "UPDATE undo_operations SET status = 'undone', undone_at = ?1, payload_json = ?2 WHERE id = ?3 AND status = 'available'",
            params![now_iso(), updated_payload, id],
        )?
    };
    if updated != 1 {
        return Err(ApiError(AppError::conflict("撤销记录已被其他操作更新")));
    }
    tx.commit()?;

    if is_redo {
        Ok(Json(json!({
            "redone": true,
            "id": id,
            "restored": applicable.len(),
            "skipped": conflicts.len(),
            "conflicts": conflicts,
        })))
    } else {
        Ok(Json(json!({
            "undone": true,
            "id": id,
            "restored": applicable.len(),
            "skipped": conflicts.len(),
            "conflicts": conflicts,
        })))
    }
}
