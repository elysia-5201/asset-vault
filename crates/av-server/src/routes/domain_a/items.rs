use super::common::*;
use crate::error::{ApiError, ApiResult};
use crate::state::AppState;
use av_core::booth::extract_booth_id;
use av_core::error::AppError;
use av_core::pathnorm::normalize_path;
use av_db::repo::now_iso;
use axum::extract::{Path, Query, State};
use axum::Json;
use rusqlite::{params, types::Value as SqlVal, Connection, OptionalExtension};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::path::Path as StdPath;
use uuid::Uuid;
use walkdir::WalkDir;

const IMAGE_EXTS: &[&str] = &["png", "jpg", "jpeg", "webp", "gif", "bmp"];
const ARCHIVE_EXTS: &[&str] = &["zip", "7z", "rar", "unitypackage", "tar", "gz"];

pub async fn list_items(
    State(state): State<AppState>,
    Query(raw): Query<HashMap<String, String>>,
) -> ApiResult<Json<Value>> {
    let iq = parse_item_query(&raw);
    let res = state
        .db_blocking(move |conn| list_items_impl(conn, &iq))
        .await?;
    Ok(Json(res))
}

pub async fn get_item(
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> ApiResult<Json<Value>> {
    let detail = state
        .db_blocking(move |conn| {
            let mut detail = get_item_detail(conn, id)?
                .ok_or_else(|| AppError::not_found("条目不存在"))?;
            let mut stmt = conn
                .prepare("SELECT * FROM updates WHERE item_id=?1 ORDER BY id DESC")
                .map_err(|e| AppError::internal(e.to_string()))?;
            let cols = col_names_of(&stmt);
            let updates: Vec<Value> = stmt
                .query_map([id], |r| row_to_json(r, &cols))
                .map_err(|e| AppError::internal(e.to_string()))?
                .filter_map(|r| r.ok())
                .collect();
            if let Value::Object(ref mut m) = detail {
                m.insert("updates".into(), Value::Array(updates));
                m.insert("suggestedTags".into(), json!([]));
            }
            Ok(detail)
        })
        .await?;
    Ok(Json(detail))
}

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
    let _ = super::classify::apply_category_evidence(&conn, id, true);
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
    for id in &ids {
        let r = if permanent {
            purge_item_tx(
                &mut conn,
                *id,
                force,
                "仅允许彻底删除回收站中的素材（或显式强制删除）",
            )
        } else {
            update_item_status_trashed_check(&conn, *id, force)
        };
        match r {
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
    Ok(Json(json!({ "requested": ids.len(), "deleted": deleted, "failed": failed })))
}

pub async fn batch_restore_items(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    let ids = parse_batch_ids(body.get("itemIds"))?;
    let conn = state.db.conn()?;
    let mut restored = 0usize;
    let mut failed = Vec::new();
    for id in &ids {
        let status: Option<String> = conn
            .query_row("SELECT status FROM items WHERE id=?1", [id], |r| r.get(0))
            .optional()?;
        match status.as_deref() {
            None => failed.push(json!({ "itemId": id, "reason": "条目不存在" })),
            Some("trashed") => {
                conn.execute(
                    "UPDATE items SET status='active', updated_at=?1 WHERE id=?2",
                    params![now_iso(), id],
                )?;
                sync_items_fts(&conn, *id);
                mark_search_dirty(&conn, *id);
                restored += 1;
            }
            Some(_) => failed.push(json!({
                "itemId": id,
                "reason": "仅允许恢复回收站中的素材",
                "code": "NOT_TRASHED",
            })),
        }
    }
    Ok(Json(json!({ "requested": ids.len(), "restored": restored, "failed": failed })))
}

pub async fn patch_item(
    State(state): State<AppState>,
    Path(id): Path<i64>,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    let conn = state.db.conn()?;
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
        "status", "rating", "favorite", "notes", "cover_image_id", "compat_declared_count",
        "id_confidence", "id_match_method", "source_url", "canonical_url", "source_item_id",
        "source_site", "source_gone", "last_checked_at",
    ];
    let mut sets: Vec<String> = Vec::new();
    let mut vals: Vec<SqlVal> = Vec::new();
    let mut setting_trashed = false;
    for (k, v) in obj {
        if !ALLOWED.contains(&k.as_str()) {
            continue;
        }
        if k == "status" && v.as_str() == Some("trashed") {
            setting_trashed = true;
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
    if setting_trashed {
        let cur_status: Option<String> = conn
            .query_row("SELECT status FROM items WHERE id=?1", [id], |r| r.get(0))
            .optional()?;
        let Some(cs) = cur_status else {
            return Err(ApiError(AppError::not_found("条目不存在")));
        };
        if cs != "trashed" && item_has_dependencies(&conn, id) {
            return Err(ApiError(
                AppError::conflict("此素材有工程或 Avatar 搭配记录，请先检查条目的「素材依赖」")
                    .with_details(json!({ "code": "ITEM_HAS_DEPENDENCIES" })),
            ));
        }
    }
    if !sets.is_empty() {
        sets.push("updated_at = ?".into());
        vals.push(SqlVal::Text(now_iso()));
        vals.push(SqlVal::Integer(id));
        let sql = format!("UPDATE items SET {} WHERE id = ?", sets.join(", "));
        let changes = conn.execute(&sql, rusqlite::params_from_iter(vals))?;
        if changes > 0 {
            sync_items_fts(&conn, id);
        }
    }
    if let Some(ref tags) = tags_in {
        set_item_tags(&conn, id, tags, "manual")?;
    }
    let cat_trigger = obj.keys().any(|k| {
        matches!(
            k.as_str(),
            "title" | "title_ja" | "description" | "shop_name" | "author" | "category_name" | "category_parent" | "tags"
        )
    });
    if cat_trigger {
        let _ = super::classify::apply_category_evidence(&conn, id, true);
    }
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
        Ok(Json(update_item_status_trashed_check(&conn, id, force)?))
    }
}

pub async fn restore_item(
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> ApiResult<Json<Value>> {
    let conn = state.db.conn()?;
    let status: Option<String> = conn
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
    conn.execute(
        "UPDATE items SET status='active', updated_at=?1 WHERE id=?2",
        params![now_iso(), id],
    )?;
    sync_items_fts(&conn, id);
    mark_search_dirty(&conn, id);
    let row = item_row_json(&conn, id)?.ok_or_else(|| AppError::not_found("条目不存在"))?;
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
    let _ = super::classify::match_item_avatars_db(&conn, target_id);
    let _ = super::classify::apply_category_evidence(&conn, target_id, true);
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
    let conn = state.db.conn()?;
    let names: Vec<String> = body
        .get("tags")
        .and_then(|v| v.as_array())
        .map(|a| a.iter().filter_map(|x| x.as_str().map(|s| s.to_string())).collect())
        .unwrap_or_default();
    attach_tags(&conn, id, &names, "manual")?;
    let item = get_item_detail(&conn, id)?
        .ok_or_else(|| AppError::not_found("条目不存在"))?;
    Ok(Json(item))
}

pub async fn delete_item_tag(
    State(state): State<AppState>,
    Path((id, tag_id)): Path<(i64, i64)>,
) -> ApiResult<Json<Value>> {
    let conn = state.db.conn()?;
    if item_row_json(&conn, id)?.is_none() {
        return Err(ApiError(AppError::not_found("条目不存在")));
    }
    conn.execute(
        "DELETE FROM item_tags WHERE item_id=?1 AND tag_id=?2",
        params![id, tag_id],
    )?;
    sync_items_fts(&conn, id);
    mark_search_dirty(&conn, id);
    let item = get_item_detail(&conn, id)?
        .ok_or_else(|| AppError::not_found("条目不存在"))?;
    Ok(Json(item))
}

// ---------- Item images ----------

fn save_media_image(
    media_dir: &StdPath,
    item_id: i64,
    bytes: &[u8],
    ext: &str,
) -> Result<(String, Option<String>, Option<u32>, Option<u32>, usize, String), AppError> {
    let sha = hex::encode(Sha256::digest(bytes));
    let (mut w, mut h) = (None, None);
    let mut detected_ext: Option<&str> = None;
    if let Ok(probe) = av_core::images::probe_image(bytes, Some(64_000_000)) {
        w = Some(probe.width);
        h = Some(probe.height);
        detected_ext = match probe.format.as_str() {
            "jpeg" | "jpg" => Some("jpg"),
            "png" => Some("png"),
            "webp" => Some("webp"),
            "gif" => Some("gif"),
            _ => None,
        };
    }
    let safe_ext = detected_ext
        .or(if ext.is_empty() { None } else { Some(ext) })
        .unwrap_or("png");
    let item_dir = media_dir.join(item_id.to_string());
    std::fs::create_dir_all(&item_dir)?;
    let rel_file = format!("{item_id}/{}.{}", &sha[..16], safe_ext);
    let abs_file = media_dir.join(&rel_file);
    if !abs_file.exists() {
        std::fs::write(&abs_file, bytes)?;
    }
    let mut thumb_rel = None;
    if let Ok(th) = av_core::images::make_thumbnail(bytes, 480, "webp", Some(82), Some(64_000_000)) {
        let rel_th = format!("{item_id}/{}.thumb.webp", &sha[..16]);
        let abs_th = media_dir.join(&rel_th);
        if std::fs::write(&abs_th, &th.data).is_ok() {
            thumb_rel = Some(rel_th);
        }
    }
    Ok((rel_file, thumb_rel, w, h, bytes.len(), sha))
}

pub async fn post_item_images(
    State(state): State<AppState>,
    Path(item_id): Path<i64>,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    let conn = state.db.conn()?;
    if item_row_json(&conn, item_id)?.is_none() {
        return Err(ApiError(AppError::not_found("条目不存在")));
    }
    let media_dir = state.media_dir();
    let mut added = Vec::new();
    let mut next_pos: i64 = conn
        .query_row(
            "SELECT COALESCE(MAX(position), -1) + 1 FROM item_images WHERE item_id=?1",
            [item_id],
            |r| r.get(0),
        )
        .unwrap_or(0);

    if let Some(paths) = body.get("paths").and_then(|v| v.as_array()) {
        for pv in paths {
            let Some(p_str) = pv.as_str() else { continue; };
            let p = StdPath::new(p_str);
            if !p.is_file() {
                continue;
            }
            let ext = p
                .extension()
                .and_then(|s| s.to_str())
                .map(|s| s.to_ascii_lowercase())
                .unwrap_or_default();
            if !IMAGE_EXTS.contains(&ext.as_str()) {
                continue;
            }
            let Ok(bytes) = std::fs::read(p) else { continue; };
            let (fp, tp, w, h, nbytes, sha) = save_media_image(&media_dir, item_id, &bytes, &ext)?;
            let _ = conn.execute(
                "INSERT OR IGNORE INTO item_images(item_id, role, origin, source_url, file_path, thumb_path, width, height, bytes, sha256, position, created_at) \
                 VALUES (?1, 'user', 'user', NULL, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                params![item_id, fp, tp, w.map(|x| x as i64), h.map(|x| x as i64), nbytes as i64, sha, next_pos, now_iso()],
            );
            next_pos += 1;
            let img_id = conn.last_insert_rowid();
            if img_id > 0 {
                let mut stmt = conn.prepare("SELECT * FROM item_images WHERE id=?1")?;
                let cols = col_names_of(&stmt);
                if let Ok(v) = stmt.query_row([img_id], |r| row_to_json(r, &cols)) {
                    added.push(v);
                }
            }
        }
    }

    if let Some(url_str) = body.get("url").and_then(|v| v.as_str()).filter(|s| !s.is_empty()) {
        let resp = state
            .booth
            .http()
            .get(url_str)
            .send()
            .await
            .map_err(|e| AppError::upstream(format!("下载图片失败: {e}")))?;
        if !resp.status().is_success() {
            return Err(ApiError(AppError::upstream(format!(
                "下载图片失败: HTTP {}",
                resp.status().as_u16()
            ))));
        }
        let bytes = resp
            .bytes()
            .await
            .map_err(|e| AppError::upstream(format!("读取图片失败: {e}")))?;
        let (fp, tp, w, h, nbytes, sha) = save_media_image(&media_dir, item_id, &bytes, "jpg")?;
        let _ = conn.execute(
            "INSERT OR IGNORE INTO item_images(item_id, role, origin, source_url, file_path, thumb_path, width, height, bytes, sha256, position, created_at) \
             VALUES (?1, 'user', 'user', ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            params![item_id, url_str, fp, tp, w.map(|x| x as i64), h.map(|x| x as i64), nbytes as i64, sha, next_pos, now_iso()],
        );
        let img_id = conn.last_insert_rowid();
        if img_id > 0 {
            let mut stmt = conn.prepare("SELECT * FROM item_images WHERE id=?1")?;
            let cols = col_names_of(&stmt);
            if let Ok(v) = stmt.query_row([img_id], |r| row_to_json(r, &cols)) {
                added.push(v);
            }
        }
    }

    if !added.is_empty() && body.get("setCover").and_then(|v| v.as_bool()) != Some(false) {
        if let Some(first_id) = added[0].get("id").and_then(|v| v.as_i64()) {
            conn.execute(
                "UPDATE items SET cover_image_id=?1, updated_at=?2 WHERE id=?3",
                params![first_id, now_iso(), item_id],
            )?;
        }
    }
    Ok(Json(Value::Array(added)))
}

pub async fn reorder_item_images(
    State(state): State<AppState>,
    Path(id): Path<i64>,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    let conn = state.db.conn()?;
    if let Some(arr) = body.get("imageIds").and_then(|v| v.as_array()) {
        for (idx, v) in arr.iter().enumerate() {
            if let Some(img_id) = to_pos_i64_val(Some(v)) {
                conn.execute(
                    "UPDATE item_images SET position=?1 WHERE id=?2 AND item_id=?3",
                    params![idx as i64, img_id, id],
                )?;
            }
        }
    }
    let item = get_item_detail(&conn, id)?
        .ok_or_else(|| AppError::not_found("条目不存在"))?;
    Ok(Json(item))
}

pub struct BoothImageDownloadStats {
    pub downloaded: usize,
    pub added: usize,
    pub reused: usize,
    pub duplicates: usize,
    pub failed: usize,
}

fn infer_image_ext(url: &str, content_type: Option<&str>) -> &'static str {
    if let Some(ct) = content_type {
        let low = ct.to_ascii_lowercase();
        if low.contains("png") {
            return "png";
        }
        if low.contains("webp") {
            return "webp";
        }
        if low.contains("gif") {
            return "gif";
        }
        if low.contains("jpeg") || low.contains("jpg") {
            return "jpg";
        }
    }
    let path_part = url.split('?').next().unwrap_or(url).to_ascii_lowercase();
    if path_part.ends_with(".png") {
        "png"
    } else if path_part.ends_with(".webp") {
        "webp"
    } else if path_part.ends_with(".gif") {
        "gif"
    } else {
        "jpg"
    }
}

pub async fn download_booth_images_for_item(
    state: &AppState,
    item_id: i64,
    image_urls: &[String],
) -> BoothImageDownloadStats {
    let mut stats = BoothImageDownloadStats {
        downloaded: 0,
        added: 0,
        reused: 0,
        duplicates: 0,
        failed: 0,
    };
    if image_urls.is_empty() {
        return stats;
    }

    let (mut existing_urls, mut existing_shas, mut next_pos) = {
        let Ok(conn) = state.db.conn() else {
            return stats;
        };
        let mut urls = std::collections::HashSet::<String>::new();
        let mut shas = std::collections::HashSet::<String>::new();
        if let Ok(mut stmt) =
            conn.prepare("SELECT source_url, sha256 FROM item_images WHERE item_id=?1")
        {
            if let Ok(rows) = stmt.query_map([item_id], |r| {
                Ok((
                    r.get::<_, Option<String>>(0)?,
                    r.get::<_, Option<String>>(1)?,
                ))
            }) {
                for (u, s) in rows.flatten() {
                    if let Some(u) = u.filter(|x| !x.is_empty()) {
                        urls.insert(u);
                    }
                    if let Some(s) = s.filter(|x| !x.is_empty()) {
                        shas.insert(s);
                    }
                }
            }
        }
        let pos: i64 = conn
            .query_row(
                "SELECT COALESCE(MAX(position), -1) + 1 FROM item_images WHERE item_id=?1",
                [item_id],
                |r| r.get(0),
            )
            .unwrap_or(0);
        (urls, shas, pos)
    };

    let media_dir = state.media_dir();
    for (idx, img_url) in image_urls.iter().enumerate() {
        if existing_urls.contains(img_url) {
            stats.reused += 1;
            continue;
        }
        let resp = match state.booth.http().get(img_url).send().await {
            Ok(r) if r.status().is_success() => r,
            _ => {
                stats.failed += 1;
                continue;
            }
        };
        let ct = resp
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .map(|s| s.to_string());
        let bytes = match resp.bytes().await {
            Ok(b) if !b.is_empty() => b,
            _ => {
                stats.failed += 1;
                continue;
            }
        };
        stats.downloaded += 1;
        let ext = infer_image_ext(img_url, ct.as_deref());
        let saved = {
            let media_dir_c = media_dir.clone();
            let bytes_vec = bytes.to_vec();
            tokio::task::spawn_blocking(move || {
                save_media_image(&media_dir_c, item_id, &bytes_vec, ext)
            })
            .await
            .ok()
            .and_then(|r| r.ok())
        };
        let Some((fp, tp, w, h, nbytes, sha)) = saved else {
            stats.failed += 1;
            continue;
        };
        if existing_shas.contains(&sha) {
            stats.duplicates += 1;
            continue;
        }
        let role = if idx == 0 && existing_urls.is_empty() && stats.added == 0 {
            "cover"
        } else {
            "gallery"
        };
        if let Ok(conn) = state.db.conn() {
            let ch = conn
                .execute(
                    "INSERT OR IGNORE INTO item_images(item_id, role, origin, source_url, file_path, thumb_path, width, height, bytes, sha256, position, created_at) \
                     VALUES (?1, ?2, 'booth', ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
                    params![
                        item_id,
                        role,
                        img_url,
                        fp,
                        tp,
                        w.map(|x| x as i64),
                        h.map(|x| x as i64),
                        nbytes as i64,
                        sha,
                        next_pos,
                        now_iso()
                    ],
                )
                .unwrap_or(0);
            if ch > 0 {
                stats.added += 1;
                next_pos += 1;
                existing_urls.insert(img_url.clone());
                existing_shas.insert(sha);
            } else {
                stats.duplicates += 1;
            }
        }
    }

    if let Ok(conn) = state.db.conn() {
        let _ = conn.execute(
            "UPDATE items SET cover_image_id = ( \
                SELECT id FROM item_images WHERE item_id = ?1 ORDER BY position ASC, id ASC LIMIT 1 \
             ), updated_at = ?2 WHERE id = ?1 AND cover_image_id IS NULL",
            params![item_id, now_iso()],
        );
    }

    stats
}

pub async fn refresh_item_images(
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> ApiResult<Json<Value>> {
    let (source_site, source_item_id) = {
        let conn = state.db.conn()?;
        let row: Option<(String, Option<String>)> = conn
            .query_row(
                "SELECT source_site, source_item_id FROM items WHERE id=?1",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        row.ok_or_else(|| AppError::not_found("条目不存在"))?
    };
    if source_site != "booth" {
        return Err(ApiError(AppError::invalid("仅支持 BOOTH 条目刷新图片")));
    }
    let Some(bid) = source_item_id else {
        return Err(ApiError(AppError::invalid("条目未关联 BOOTH 商品 ID")));
    };
    let meta = state.booth.fetch_item(&bid).await?;
    let stats = download_booth_images_for_item(&state, id, &meta.images).await;
    Ok(Json(json!({
        "ok": true,
        "itemId": id,
        "downloaded": stats.downloaded,
        "added": stats.added,
        "reused": stats.reused,
        "duplicates": stats.duplicates,
        "failed": stats.failed,
        "total": meta.images.len(),
    })))
}

pub async fn delete_item_image(
    State(state): State<AppState>,
    Path((item_id, image_id)): Path<(i64, i64)>,
) -> ApiResult<Json<Value>> {
    let conn = state.db.conn()?;
    // Validate ownership
    let owner: Option<i64> = conn
        .query_row("SELECT item_id FROM item_images WHERE id=?1", [image_id], |r| r.get(0))
        .optional()?;
    if owner != Some(item_id) {
        return Err(ApiError(AppError::not_found("图片不存在或不属于该条目")));
    }
    conn.execute(
        "UPDATE items SET cover_image_id=NULL WHERE cover_image_id=?1",
        [image_id],
    )?;
    conn.execute(
        "UPDATE loadouts SET cover_image_id=NULL, version=version+1, updated_at=?1 WHERE cover_image_id=?2",
        params![now_iso(), image_id],
    )?;
    conn.execute(
        "DELETE FROM item_images WHERE id=?1 AND item_id=?2",
        params![image_id, item_id],
    )?;
    Ok(Json(json!({ "ok": true })))
}

pub async fn set_item_cover(
    State(state): State<AppState>,
    Path((item_id, image_id)): Path<(i64, i64)>,
) -> ApiResult<Json<Value>> {
    let conn = state.db.conn()?;
    let owner: Option<i64> = conn
        .query_row("SELECT item_id FROM item_images WHERE id=?1", [image_id], |r| r.get(0))
        .optional()?;
    if owner != Some(item_id) {
        return Err(ApiError(AppError::not_found("图片不存在或不属于该条目")));
    }
    conn.execute(
        "UPDATE items SET cover_image_id=?1, updated_at=?2 WHERE id=?3",
        params![image_id, now_iso(), item_id],
    )?;
    let item = get_item_detail(&conn, item_id)?
        .ok_or_else(|| AppError::not_found("条目不存在"))?;
    Ok(Json(item))
}

// ---------- Item assets ----------

fn ensure_default_root(conn: &Connection, fallback_path: &str) -> Result<i64, AppError> {
    if let Ok(Some(id)) = conn
        .query_row("SELECT id FROM library_roots ORDER BY id LIMIT 1", [], |r| r.get::<_, i64>(0))
        .optional()
    {
        return Ok(id);
    }
    let pn = normalize_path(fallback_path);
    conn.execute(
        "INSERT OR IGNORE INTO library_roots(path, path_norm, mode, enabled, created_at) VALUES (?1, ?2, 'index_in_place', 1, ?3)",
        params![fallback_path, pn, now_iso()],
    )
    .map_err(|e| AppError::internal(e.to_string()))?;
    conn.query_row("SELECT id FROM library_roots WHERE path_norm=?1", [&pn], |r| r.get(0))
        .map_err(|e| AppError::internal(e.to_string()))
}

pub async fn post_item_assets(
    State(state): State<AppState>,
    Path(item_id): Path<i64>,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    let path_str = body
        .get("path")
        .and_then(|v| v.as_str())
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| AppError::invalid("path 必填"))?;
    let p = StdPath::new(path_str);
    if !p.exists() {
        return Err(ApiError(AppError::not_found("路径不存在")));
    }
    if let Some(exp) = body.get("expected").and_then(|v| v.as_object()) {
        if !p.is_file() {
            return Err(ApiError(
                AppError::conflict("预检后源文件发生变化，请重新预检")
                    .with_details(json!({ "code": "PRECHECK_STALE" })),
            ));
        }
        let meta = std::fs::metadata(p).map_err(|_| {
            ApiError(
                AppError::conflict("预检后源文件发生变化，请重新预检")
                    .with_details(json!({ "code": "PRECHECK_STALE" })),
            )
        })?;
        if let Some(exp_size) = exp.get("size").and_then(|v| v.as_u64()) {
            if meta.len() != exp_size {
                return Err(ApiError(
                    AppError::conflict("预检后源文件大小已变化，请重新预检")
                        .with_details(json!({ "code": "PRECHECK_STALE" })),
                ));
            }
        }
        if let Some(exp_sha) = exp.get("sha256").and_then(|v| v.as_str()).filter(|s| !s.is_empty()) {
            let (actual_sha, _) = crate::routes::domain_c::common::sha256_file_bounded(p, None, None)
                .map_err(|_| {
                    ApiError(
                        AppError::conflict("校验源文件哈希失败，请重新预检")
                            .with_details(json!({ "code": "PRECHECK_STALE" })),
                    )
                })?;
            if !actual_sha.eq_ignore_ascii_case(exp_sha) {
                return Err(ApiError(
                    AppError::conflict("预检后源文件内容已变化，请重新预检")
                        .with_details(json!({ "code": "PRECHECK_STALE" })),
                ));
            }
        }
    }
    let conn = state.db.conn()?;
    if item_row_json(&conn, item_id)?.is_none() {
        return Err(ApiError(AppError::not_found("条目不存在")));
    }
    if body.get("expected").is_some() {
        let pn = normalize_path(path_str);
        if let Some((owner_item_id, owner_asset_id)) = conn
            .query_row(
                "SELECT item_id, id FROM assets WHERE path_norm = ?1 AND status <> 'trashed'",
                [&pn],
                |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)),
            )
            .optional()?
        {
            if owner_item_id != item_id {
                return Err(ApiError(
                    AppError::conflict(format!("该路径已归属条目 #{owner_item_id}"))
                        .with_details(json!({
                            "code": "PATH_OWNED_BY_OTHER_ITEM",
                            "itemId": owner_item_id,
                            "assetId": owner_asset_id,
                        })),
                ));
            }
        }
    }
    let root_id = ensure_default_root(&conn, path_str)?;
    let mut added = Vec::new();
    let now = now_iso();

    let register_one = |fp: &StdPath| -> Option<i64> {
        let meta = std::fs::metadata(fp).ok()?;
        let fp_s = fp.to_string_lossy().to_string();
        let pn = normalize_path(&fp_s);
        let ext = fp
            .extension()
            .and_then(|s| s.to_str())
            .map(|s| s.to_ascii_lowercase())
            .unwrap_or_else(|| "file".to_string());
        let kind = if ext == "unitypackage" {
            "unitypackage"
        } else if ARCHIVE_EXTS.contains(&ext.as_str()) {
            "archive"
        } else {
            "file"
        };
        let mtime = meta
            .modified()
            .ok()
            .map(|t| chrono::DateTime::<chrono::Utc>::from(t).to_rfc3339_opts(chrono::SecondsFormat::Millis, true));
        let ch = conn
            .execute(
                "INSERT OR IGNORE INTO assets(item_id, kind, container, path, path_norm, root_id, size, mtime, status, discovered_by, first_seen, index_state) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 'present', 'manual', ?9, 'pending')",
                params![item_id, kind, ext, fp_s, pn, root_id, meta.len() as i64, mtime, now],
            )
            .unwrap_or(0);
        if ch > 0 {
            Some(conn.last_insert_rowid())
        } else {
            None
        }
    };

    if p.is_dir() {
        for entry in WalkDir::new(p).max_depth(4).into_iter().filter_map(|e| e.ok()) {
            if !entry.file_type().is_file() {
                continue;
            }
            let ext = entry
                .path()
                .extension()
                .and_then(|s| s.to_str())
                .map(|s| s.to_ascii_lowercase())
                .unwrap_or_default();
            if ARCHIVE_EXTS.contains(&ext.as_str()) {
                if let Some(aid) = register_one(entry.path()) {
                    added.push(aid);
                }
            }
        }
    } else if let Some(aid) = register_one(p) {
        added.push(aid);
    }

    for aid in &added {
        let payload = json!({ "assetId": aid }).to_string();
        let _ = conn.execute(
            "INSERT INTO jobs(kind, item_id, payload, state, attempts, priority, created_at) VALUES ('reindex', ?1, ?2, 'queued', 0, 5, ?3)",
            params![item_id, payload, now],
        );
    }
    Ok(Json(json!({ "added": added.len(), "assetIds": added })))
}

fn drive_root_of(p: &StdPath) -> Option<std::path::PathBuf> {
    use std::path::{Component, PathBuf};
    let mut root = PathBuf::new();
    let mut has_root = false;
    for comp in p.components() {
        match comp {
            Component::Prefix(pfx) => root.push(pfx.as_os_str()),
            Component::RootDir => {
                root.push(comp.as_os_str());
                has_root = true;
                break;
            }
            _ => break,
        }
    }
    if has_root { Some(root) } else { None }
}

fn is_full_abs_path(path_s: &str) -> bool {
    let p = StdPath::new(path_s);
    p.is_absolute()
}

fn is_within_root(path: &StdPath, root: &StdPath, allow_eq: bool) -> bool {
    if !is_full_abs_path(&root.to_string_lossy()) {
        return false;
    }
    match path.strip_prefix(root) {
        Ok(rel) => allow_eq || !rel.as_os_str().is_empty(),
        Err(_) => false,
    }
}

fn metadata_mtime_iso(meta: &std::fs::Metadata) -> Option<String> {
    meta.modified().ok().map(|t| {
        chrono::DateTime::<chrono::Utc>::from(t)
            .to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
    })
}

pub async fn scan_item_assets(
    State(state): State<AppState>,
    Path(item_id): Path<i64>,
) -> ApiResult<Json<Value>> {
    if item_id < 1 {
        return Err(ApiError(AppError::invalid("素材条目 ID 无效")));
    }
    let conn = state.db.conn()?;
    let Some(item) = item_row_json(&conn, item_id)? else {
        return Err(ApiError(AppError::not_found("素材条目不存在")));
    };
    if item.get("status").and_then(|v| v.as_str()) == Some("trashed") {
        return Err(ApiError(AppError::not_found("素材条目不存在")));
    }

    let mut roots: HashMap<i64, String> = HashMap::new();
    if let Ok(mut stmt) = conn.prepare("SELECT id, path FROM library_roots") {
        if let Ok(rows) = stmt.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))) {
            for row in rows.flatten() {
                roots.insert(row.0, row.1);
            }
        }
    }

    let mut dir_cache: HashMap<std::path::PathBuf, bool> = HashMap::new();
    let mut is_dir_accessible = |dir: &StdPath| -> bool {
        if let Some(&cached) = dir_cache.get(dir) {
            return cached;
        }
        let ok = std::fs::metadata(dir).map(|m| m.is_dir()).unwrap_or(false);
        dir_cache.insert(dir.to_path_buf(), ok);
        ok
    };

    let assets = list_assets(&conn, item_id);
    let now = now_iso();
    let mut files: Vec<Value> = Vec::with_capacity(assets.len());

    for a in &assets {
        let Some(aid) = a.get("id").and_then(|v| v.as_i64()) else { continue; };
        let path_s = a.get("path").and_then(|v| v.as_str()).unwrap_or("");
        let container = a.get("container").and_then(|v| v.as_str()).unwrap_or("");
        let root_id = a.get("root_id").and_then(|v| v.as_i64()).unwrap_or(0);
        let old_status = a.get("status").and_then(|v| v.as_str()).unwrap_or("");
        let old_size = a.get("size").and_then(|v| v.as_i64()).unwrap_or(0);
        let old_mtime = a.get("mtime").and_then(|v| v.as_str());

        let (mut state_str, mut reason): (&'static str, Option<String>) = if !is_full_abs_path(path_s) {
            ("unavailable", Some("登记路径不是当前系统的完整路径".to_string()))
        } else {
            let p = StdPath::new(path_s);
            match std::fs::metadata(p) {
                Ok(meta) => {
                    let type_ok = if container == "dir" { meta.is_dir() } else { meta.is_file() };
                    if !type_ok {
                        ("unavailable", Some("路径类型已改变".to_string()))
                    } else if old_status == "missing"
                        && (meta.len() as i64 != old_size
                            || metadata_mtime_iso(&meta).as_deref() != old_mtime)
                    {
                        (
                            "unavailable",
                            Some("文件已出现，但与登记时的大小或修改时间不同，请重新挂接".to_string()),
                        )
                    } else {
                        ("present", None)
                    }
                }
                Err(err) if err.kind() != std::io::ErrorKind::NotFound => {
                    let code = err
                        .raw_os_error()
                        .map(|c| c.to_string())
                        .unwrap_or_else(|| format!("{:?}", err.kind()));
                    ("unavailable", Some(format!("无法访问路径（{code}）")))
                }
                Err(_) => {
                    let drive = drive_root_of(p);
                    let registered_root = roots.get(&root_id).map(|s| StdPath::new(s.as_str()));
                    let parent_root = match registered_root {
                        Some(rr) if is_within_root(p, rr, container == "dir") => Some(rr),
                        _ => drive.as_deref(),
                    };
                    let drive_ok = drive.as_deref().map(&mut is_dir_accessible).unwrap_or(false);
                    let parent_ok = parent_root.map(&mut is_dir_accessible).unwrap_or(false);
                    if !drive_ok || !parent_ok {
                        ("unavailable", Some("库根或磁盘不可访问".to_string()))
                    } else {
                        let absent = matches!(
                            std::fs::symlink_metadata(p),
                            Err(e) if e.kind() == std::io::ErrorKind::NotFound
                        );
                        if absent {
                            ("missing", None)
                        } else {
                            ("unavailable", Some("原路径仍有目录项或暂时不可访问".to_string()))
                        }
                    }
                }
            }
        };

        let mut changed = false;
        if state_str != "unavailable" && state_str != old_status {
            match conn.execute(
                "UPDATE assets SET status=?1, last_verified_at=?2 WHERE id=?3 AND status=?4",
                params![state_str, now, aid, old_status],
            ) {
                Ok(n) if n > 0 => {
                    changed = true;
                }
                Ok(_) => {
                    state_str = "unavailable";
                    reason = Some("记录已被更新，请重试".to_string());
                }
                Err(_) => {
                    state_str = "unavailable";
                    reason = Some("记录已被更新，请重试".to_string());
                }
            }
        }

        let mut obj = serde_json::Map::new();
        obj.insert("assetId".to_string(), json!(aid));
        obj.insert("path".to_string(), json!(path_s));
        obj.insert("state".to_string(), json!(state_str));
        obj.insert("changed".to_string(), json!(changed));
        if let Some(r) = reason {
            obj.insert("reason".to_string(), json!(r));
        }
        files.push(Value::Object(obj));
    }

    Ok(Json(json!({ "files": files })))
}

// ---------- Item avatars ----------

pub async fn post_item_avatars(
    State(state): State<AppState>,
    Path(item_id): Path<i64>,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    let conn = state.db.conn()?;
    let m = body
        .get("match")
        .and_then(|v| v.as_str())
        .unwrap_or("any");
    if let Some(arr) = body.get("avatarIds").and_then(|v| v.as_array()) {
        for v in arr {
            if let Some(aid) = to_pos_i64_val(Some(v)) {
                conn.execute(
                    "INSERT INTO item_avatars(item_id, avatar_id, match, confidence, evidence, source) VALUES (?1, ?2, ?3, 1, NULL, 'manual') \
                     ON CONFLICT(item_id, avatar_id) DO UPDATE SET match=excluded.match, confidence=excluded.confidence, source=excluded.source",
                    params![item_id, aid, m],
                )?;
            }
        }
    }
    mark_search_dirty(&conn, item_id);
    Ok(Json(Value::Array(list_item_avatars(&conn, item_id))))
}

pub async fn prune_item_avatars(
    State(state): State<AppState>,
    Path(item_id): Path<i64>,
) -> ApiResult<Json<Value>> {
    let conn = state.db.conn()?;
    if item_row_json(&conn, item_id)?.is_none() {
        return Err(ApiError(AppError::not_found("条目不存在")));
    }
    let rows = list_item_avatars(&conn, item_id);
    const FILE_SOURCES: &[&str] = &["archive_path", "unitypackage_path", "filename"];
    let mut parsed = Vec::new();
    for r in &rows {
        let aid = r.get("avatar_id").and_then(|v| v.as_i64()).unwrap_or(0);
        let name = r.get("name").and_then(|v| v.as_str()).unwrap_or("").to_string();
        let ev_str = r.get("evidence").and_then(|v| v.as_str()).unwrap_or("");
        let sources: Vec<String> = serde_json::from_str::<Value>(ev_str)
            .ok()
            .and_then(|j| j.get("sources").and_then(|s| s.as_array()).cloned())
            .map(|arr| {
                arr.into_iter()
                    .filter_map(|x| x.as_str().map(|s| s.to_string()))
                    .collect()
            })
            .unwrap_or_default();
        let file_ev = sources.iter().any(|s| FILE_SOURCES.contains(&s.as_str()));
        parsed.push((aid, name, sources, file_ev));
    }
    if !parsed.iter().any(|p| p.3) {
        let kept: Vec<&str> = parsed.iter().map(|p| p.1.as_str()).collect();
        return Ok(Json(json!({
            "ok": true,
            "removed": [],
            "kept": kept,
            "note": "没有任何适配模型有包内证据，无从校正（先跑一次重跑头像匹配）",
        })));
    }
    let mut removed = Vec::new();
    let mut kept = Vec::new();
    for (aid, name, sources, file_ev) in parsed {
        if file_ev {
            kept.push(name);
        } else {
            conn.execute(
                "DELETE FROM item_avatars WHERE item_id=?1 AND avatar_id=?2",
                params![item_id, aid],
            )?;
            removed.push(json!({ "id": aid, "name": name, "sources": sources }));
        }
    }
    Ok(Json(json!({ "ok": true, "removed": removed, "kept": kept })))
}

pub async fn delete_item_avatar(
    State(state): State<AppState>,
    Path((item_id, avatar_id)): Path<(i64, i64)>,
) -> ApiResult<Json<Value>> {
    let conn = state.db.conn()?;
    conn.execute(
        "DELETE FROM item_avatars WHERE item_id=?1 AND avatar_id=?2",
        params![item_id, avatar_id],
    )?;
    mark_search_dirty(&conn, item_id);
    Ok(Json(json!({ "ok": true })))
}

fn run_match_item(conn: &Connection, item_id: i64) -> Result<Value, AppError> {
    super::classify::match_item_avatars_db(conn, item_id)
}

pub async fn match_item_avatars(
    State(state): State<AppState>,
    Path(item_id): Path<i64>,
) -> ApiResult<Json<Value>> {
    let conn = state.db.conn()?;
    Ok(Json(run_match_item(&conn, item_id)?))
}

pub async fn link_booth(
    State(state): State<AppState>,
    Path(id): Path<i64>,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    let url = body
        .get("url")
        .and_then(|v| v.as_str())
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| AppError::invalid("url 必填"))?;
    let bid = extract_booth_id(url)
        .ok_or_else(|| AppError::invalid("不是有效的 BOOTH 链接"))?;
    let meta = state.booth.fetch_item(&bid).await?;
    let matched = {
        let conn = state.db.conn()?;
        if item_row_json(&conn, id)?.is_none() {
            return Err(ApiError(AppError::not_found("条目不存在")));
        }
        let conflict: Option<i64> = conn
            .query_row(
                "SELECT id FROM items WHERE source_site='booth' AND source_item_id=?1 AND id<>?2",
                params![bid, id],
                |r| r.get(0),
            )
            .optional()?;
        if let Some(cid) = conflict {
            if body.get("merge").and_then(|v| v.as_bool()) != Some(true) {
                return Err(ApiError(
                    AppError::conflict(format!("该 BOOTH 商品已绑定到条目 #{cid}"))
                        .with_details(json!({ "conflictItemId": cid })),
                ));
            }
            // Merge conflicting BOOTH item `cid` into `id` and detach its source_item_id before updating `id`.
            let t = now_iso();
            conn.execute("UPDATE assets SET item_id=?1 WHERE item_id=?2", params![id, cid])?;
            let _ = conn.execute("UPDATE asset_units SET item_id=?1 WHERE item_id=?2", params![id, cid]);
            let _ = conn.execute("UPDATE OR IGNORE item_tags SET item_id=?1 WHERE item_id=?2", params![id, cid]);
            let _ = conn.execute("DELETE FROM item_tags WHERE item_id=?1", [cid]);
            let _ = conn.execute("UPDATE OR IGNORE item_avatars SET item_id=?1 WHERE item_id=?2", params![id, cid]);
            let _ = conn.execute("DELETE FROM item_avatars WHERE item_id=?1", [cid]);
            let _ = conn.execute("UPDATE OR IGNORE collection_items SET item_id=?1 WHERE item_id=?2", params![id, cid]);
            let _ = conn.execute("DELETE FROM collection_items WHERE item_id=?1", [cid]);
            let _ = conn.execute("UPDATE OR IGNORE loadout_items SET item_id=?1 WHERE item_id=?2", params![id, cid]);
            let _ = conn.execute("UPDATE project_imports SET item_id=?1 WHERE item_id=?2", params![id, cid]);
            let _ = conn.execute("UPDATE project_refs SET item_id=?1 WHERE item_id=?2", params![id, cid]);
            let _ = conn.execute("UPDATE asset_version_links SET item_id=?1 WHERE item_id=?2", params![id, cid]);
            let _ = conn.execute("UPDATE item_images SET item_id=?1 WHERE item_id=?2", params![id, cid]);
            conn.execute(
                "UPDATE items SET source_site='local', source_item_id=NULL, status='trashed', \
                 notes=TRIM(COALESCE(notes,'') || char(10) || ?1), updated_at=?2 WHERE id=?3",
                params![format!("已通过 BOOTH 链接合并到 #{id}"), t, cid],
            )?;
            sync_items_fts(&conn, cid);
            mark_search_dirty(&conn, cid);
        }
        conn.execute(
            "UPDATE items SET source_site='booth', source_item_id=?1, source_url=?2, canonical_url=?2, \
             title=CASE WHEN title='' OR source_site='local' THEN ?3 ELSE title END, \
             shop_name=COALESCE(?4, shop_name), \
             author=COALESCE(?5, author), category_name=COALESCE(?6, category_name), \
             price_text=COALESCE(?7, price_text), description=COALESCE(?8, description), updated_at=?9 WHERE id=?10",
            params![
                meta.item_id,
                meta.canonical_url,
                meta.title,
                meta.shop_name,
                meta.author,
                meta.category_name,
                meta.price,
                meta.description,
                now_iso(),
                id
            ],
        )?;
        if !meta.tags.is_empty() {
            attach_tags(&conn, id, &meta.tags, "auto")?;
        }
        let matched = run_match_item(&conn, id)?;
        let _ = super::classify::apply_category_evidence(&conn, id, true);
        let _ = reindex_item_search(&conn, id);
        matched
    };

    // Automatically download BOOTH cover & gallery images and set cover if missing.
    let img_stats = download_booth_images_for_item(&state, id, &meta.images).await;

    // Optional Layer-2 auto-translate title into configured target language when enabled.
    let auto_tx_cfg = {
        state.db.conn().ok().and_then(|conn| {
            if !is_auto_translate_enabled(&conn) {
                return None;
            }
            Some(load_translate_config(&conn))
        })
    };
    if let Some(tx_cfg) = auto_tx_cfg {
        if av_core::translate::needs_translation(&meta.title, &tx_cfg.target_lang) {
            let client = state.booth.client();
            if let Ok(zh) =
                av_core::translate::translate_text(&client, &tx_cfg, &meta.title, false).await
            {
                if !zh.trim().is_empty() {
                    if let Ok(conn) = state.db.conn() {
                        let _ = conn.execute(
                            "UPDATE items SET title_zh = ?1 WHERE id = ?2 AND (title_zh IS NULL OR TRIM(title_zh) = '')",
                            params![zh, id],
                        );
                        sync_items_fts(&conn, id);
                    }
                }
            }
        }
    }

    Ok(Json(json!({
        "itemId": id,
        "meta": meta,
        "images": img_stats.added,
        "imageStats": {
            "downloaded": img_stats.downloaded,
            "added": img_stats.added,
            "reused": img_stats.reused,
            "duplicates": img_stats.duplicates,
            "failed": img_stats.failed,
        },
        "matched": matched,
    })))
}

pub async fn check_item_update(
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> ApiResult<Json<Value>> {
    let conn = state.db.conn()?;
    let payload = json!({ "url": Value::Null }).to_string();
    conn.execute(
        "INSERT INTO jobs(kind, item_id, payload, state, attempts, priority, created_at) VALUES ('check_update', ?1, ?2, 'queued', 0, 5, ?3)",
        params![id, payload, now_iso()],
    )?;
    let job_id = conn.last_insert_rowid();
    Ok(Json(json!({ "jobId": job_id, "state": "queued" })))
}

// ---------- Collections ----------

pub async fn list_collections(State(state): State<AppState>) -> ApiResult<Json<Value>> {
    let conn = state.db.conn()?;
    let mut stmt = conn.prepare(
        "SELECT c.*, (SELECT COUNT(*) FROM collection_items ci WHERE ci.collection_id=c.id) AS itemCount FROM collections c ORDER BY c.sort, c.name",
    )?;
    let cols = col_names_of(&stmt);
    let collections: Vec<Value> = stmt
        .query_map([], |r| row_to_json(r, &cols))?
        .filter_map(|r| r.ok())
        .collect();
    Ok(Json(json!({ "collections": collections })))
}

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

pub async fn get_collection(
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> ApiResult<Json<Value>> {
    let conn = state.db.conn()?;
    let mut stmt = conn.prepare(
        "SELECT item_id FROM collection_items WHERE collection_id=?1 ORDER BY position, item_id",
    )?;
    let ids: Vec<i64> = stmt
        .query_map([id], |r| r.get(0))?
        .filter_map(|r| r.ok())
        .collect();
    let mut items = Vec::new();
    for iid in &ids {
        if let Ok(Some(d)) = get_item_detail(&conn, *iid) {
            items.push(d);
        }
    }
    Ok(Json(json!({ "id": id, "itemIds": ids, "items": items })))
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

// ---------- Related & Duplicates ----------

pub async fn get_related_items(
    State(state): State<AppState>,
    Path(id): Path<i64>,
    Query(q): Query<HashMap<String, String>>,
) -> ApiResult<Json<Value>> {
    let conn = state.db.conn()?;
    let self_item = get_item_detail(&conn, id)?
        .ok_or_else(|| AppError::not_found("条目不存在"))?;
    let min = q
        .get("min")
        .and_then(|s| s.parse::<f64>().ok())
        .filter(|v| v.is_finite())
        .unwrap_or(0.6)
        .clamp(0.0, 1.0);
    let limit = to_i64_str(q.get("limit").map(|s| s.as_str()), 10).clamp(1, 100) as usize;
    let self_title = self_item.get("title").and_then(|v| v.as_str()).unwrap_or("");
    let self_norm = norm_key(self_title);
    let self_shop = self_item
        .get("shopName")
        .and_then(|v| v.as_str())
        .unwrap_or("");

    let mut stmt = conn.prepare(
        "SELECT i.id, i.title, i.shop_name, \
         (SELECT COUNT(*) FROM assets a WHERE a.item_id=i.id AND a.status<>'trashed') AS asset_count, \
         (SELECT COUNT(*) FROM item_images im WHERE im.item_id=i.id) AS image_count \
         FROM items i WHERE i.status<>'trashed' AND i.id<>?1 LIMIT 1000",
    )?;
    let rows: Vec<(i64, String, Option<String>, i64, i64)> = stmt
        .query_map([id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)))?
        .filter_map(|r| r.ok())
        .collect();
    let mut matches = Vec::new();
    for (oid, otitle, _oshop, ac, ic) in rows {
        let onorm = norm_key(&otitle);
        if self_norm.is_empty() || onorm.is_empty() {
            continue;
        }
        let score = if self_norm == onorm {
            1.0
        } else if (self_norm.len() >= 4 && onorm.contains(&self_norm))
            || (onorm.len() >= 4 && self_norm.contains(&onorm))
        {
            0.75
        } else {
            0.0
        };
        if score >= min {
            let level = if score >= 1.0 { "same-product" } else { "likely" };
            let reason = if !self_shop.is_empty() {
                format!("标题高度相似（店铺：{self_shop}）")
            } else {
                "标题高度相似".to_string()
            };
            matches.push(json!({
                "itemId": oid,
                "title": otitle,
                "score": score,
                "level": level,
                "shared": [self_title],
                "reason": reason,
                "assetCount": ac,
                "imageCount": ic,
            }));
        }
    }
    matches.sort_by(|a, b| {
        let sa = a.get("score").and_then(|v| v.as_f64()).unwrap_or(0.0);
        let sb = b.get("score").and_then(|v| v.as_f64()).unwrap_or(0.0);
        sb.partial_cmp(&sa).unwrap_or(std::cmp::Ordering::Equal)
    });
    matches.truncate(limit);
    Ok(Json(json!({ "itemId": id, "min": min, "matches": matches })))
}

pub async fn get_item_duplicates(
    State(state): State<AppState>,
    Path(id): Path<i64>,
    Query(q): Query<HashMap<String, String>>,
) -> ApiResult<Json<Value>> {
    let min = q
        .get("min")
        .and_then(|s| s.parse::<f64>().ok())
        .filter(|v| v.is_finite())
        .unwrap_or(0.9)
        .clamp(0.0, 1.0);
    let limit = to_i64_str(q.get("limit").map(|s| s.as_str()), 20).clamp(1, 200);
    let conn = state.db.conn()?;
    let mut stmt = conn.prepare(
        "SELECT b.id, b.item_id, i.title, b.path, s2.version_key, \
         CASE WHEN s1.file_sha IS NOT NULL AND s1.file_sha=s2.file_sha THEN 1.0 \
              WHEN s1.guid_hash IS NOT NULL AND s1.guid_hash=s2.guid_hash THEN 0.96 \
              ELSE 0.92 END AS sim \
         FROM assets a \
         JOIN asset_signatures s1 ON s1.asset_id=a.id \
         JOIN asset_signatures s2 ON s2.asset_id<>s1.asset_id AND ( \
           (s1.file_sha IS NOT NULL AND s1.file_sha=s2.file_sha) OR \
           (s1.guid_hash IS NOT NULL AND s1.guid_hash=s2.guid_hash) OR \
           (s1.struct_hash IS NOT NULL AND s1.struct_hash=s2.struct_hash)) \
         JOIN assets b ON b.id=s2.asset_id AND b.status<>'trashed' \
         JOIN items i ON i.id=b.item_id AND i.status<>'trashed' \
         WHERE a.item_id=?1 AND a.status<>'trashed' AND b.item_id<>?1 \
         ORDER BY sim DESC LIMIT ?2",
    )?;
    let matches: Vec<Value> = stmt
        .query_map(params![id, limit], |r| {
            let sim: f64 = r.get(5)?;
            let level = if sim >= 1.0 { "exact" } else if sim >= 0.95 { "same-content" } else { "near" };
            Ok(json!({
                "otherAssetId": r.get::<_, i64>(0)?,
                "otherItemId": r.get::<_, i64>(1)?,
                "otherTitle": r.get::<_, String>(2)?,
                "otherPath": r.get::<_, String>(3)?,
                "otherVersionKey": r.get::<_, Option<String>>(4)?,
                "similarity": sim,
                "level": level,
                "reason": if sim >= 1.0 { "文件哈希完全相同" } else { "内容或结构高度相似" },
                "diff": { "added": [], "removed": [], "changed": [] },
            }))
        })?
        .filter_map(|r| r.ok())
        .filter(|m| m.get("similarity").and_then(|v| v.as_f64()).unwrap_or(0.0) >= min)
        .collect();
    Ok(Json(json!({ "itemId": id, "min": min, "matches": matches })))
}

pub async fn get_duplicates(
    State(state): State<AppState>,
    Query(q): Query<HashMap<String, String>>,
) -> ApiResult<Json<Value>> {
    let min = q
        .get("min")
        .and_then(|s| s.parse::<f64>().ok())
        .filter(|v| v.is_finite())
        .unwrap_or(0.9)
        .clamp(0.0, 1.0);
    let limit = to_i64_str(q.get("limit").map(|s| s.as_str()), 100).clamp(1, 1000) as usize;
    let include_same_item = is_true_str(q.get("includeSameItem").map(|s| s.as_str()));
    let conn = state.db.conn()?;
    let mut stmt = conn.prepare(
        "SELECT COALESCE(NULLIF(a.sha256,''), s.file_sha) AS sha, a.id, a.item_id, i.title, a.path, a.size, s.version_key \
         FROM assets a \
         JOIN items i ON i.id=a.item_id AND i.status<>'trashed' \
         LEFT JOIN asset_signatures s ON s.asset_id=a.id \
         WHERE a.status<>'trashed' AND COALESCE(NULLIF(a.sha256,''), s.file_sha) IS NOT NULL",
    )?;
    let mut by_sha: HashMap<String, Vec<Value>> = HashMap::new();
    let rows = stmt.query_map([], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, i64>(1)?,
            r.get::<_, i64>(2)?,
            r.get::<_, String>(3)?,
            r.get::<_, String>(4)?,
            r.get::<_, i64>(5)?,
            r.get::<_, Option<String>>(6)?,
        ))
    })?;
    for row in rows.flatten() {
        let (sha, aid, iid, title, path, size, vkey) = row;
        by_sha.entry(sha).or_default().push(json!({
            "itemId": iid,
            "title": title,
            "assetId": aid,
            "path": path,
            "size": size,
            "versionKey": vkey,
        }));
    }
    let mut groups = Vec::new();
    for (sha, items) in by_sha {
        if items.len() < 2 {
            continue;
        }
        if !include_same_item {
            let distinct: HashSet<i64> = items
                .iter()
                .filter_map(|x| x.get("itemId").and_then(|v| v.as_i64()))
                .collect();
            if distinct.len() < 2 {
                continue;
            }
        }
        groups.push(json!({
            "key": sha,
            "similarity": 1.0,
            "kind": "exact-file",
            "items": items,
        }));
        if groups.len() >= limit {
            break;
        }
    }
    Ok(Json(json!({ "min": min, "groups": groups })))
}

pub async fn recompute_duplicates(State(state): State<AppState>) -> ApiResult<Json<Value>> {
    let conn = state.db.conn()?;
    let mut stmt = conn.prepare(
        "SELECT id, size, sha256 FROM assets WHERE status<>'trashed' LIMIT 5000",
    )?;
    let rows: Vec<(i64, i64, Option<String>)> = stmt
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .filter_map(|r| r.ok())
        .collect();
    let scanned = rows.len();
    let mut updated = 0usize;
    let now = now_iso();
    for (aid, size, sha) in rows {
        if let Some(ref s) = sha.filter(|x| !x.is_empty()) {
            let ch = conn
                .execute(
                    "INSERT INTO asset_signatures(asset_id, file_sha, entry_count, total_size, computed_at) \
                     VALUES (?1, ?2, 0, ?3, ?4) \
                     ON CONFLICT(asset_id) DO UPDATE SET file_sha=excluded.file_sha, total_size=excluded.total_size, computed_at=excluded.computed_at",
                    params![aid, s, size, now],
                )
                .unwrap_or(0);
            if ch > 0 {
                updated += 1;
            }
        }
    }
    Ok(Json(json!({ "scanned": scanned, "updated": updated })))
}

pub async fn translate_item_handler(
    State(state): State<AppState>,
    Path(id): Path<i64>,
    body: Option<Json<Value>>,
) -> ApiResult<Json<Value>> {
    let payload = body.map(|b| b.0).unwrap_or_else(|| json!({}));
    let force = payload.get("force").and_then(|v| v.as_bool()).unwrap_or(false);
    let explicit_lang = payload
        .get("targetLang")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("auto"))
        .map(|s| av_core::translate::normalize_target_lang(s).to_string());
    let persist = payload.get("persist").and_then(|v| v.as_bool()).unwrap_or(true);
    let fields: Vec<String> = payload
        .get("fields")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|x| x.as_str().map(|s| s.to_ascii_lowercase()))
                .collect()
        })
        .filter(|v: &Vec<String>| !v.is_empty())
        .unwrap_or_else(|| vec!["title".to_string(), "description".to_string()]);
    let want_title = fields.iter().any(|f| f == "title");
    let want_desc = fields.iter().any(|f| f == "description");

    let (title, desc, cur_title_zh, cur_desc_zh, mut cfg) = {
        let conn = state.db.conn()?;
        let row: Option<(String, String, Option<String>, Option<String>)> = conn
            .query_row(
                "SELECT COALESCE(title,''), COALESCE(description,''), title_zh, description_zh FROM items WHERE id=?1",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional()?;
        let Some((t, d, tz, dz)) = row else {
            return Err(ApiError(AppError::not_found("条目不存在")));
        };
        let cfg = load_translate_config(&conn);
        (t, d, tz, dz, cfg)
    };
    let force_run = force || explicit_lang.is_some();
    if let Some(ref lang) = explicit_lang {
        cfg.target_lang = lang.clone();
    }

    let client = state.booth.client();
    let mut next_title_zh = cur_title_zh;
    let mut next_desc_zh = cur_desc_zh;
    let mut translated_fields: Vec<&str> = Vec::new();

    if want_title && !title.trim().is_empty() && (force_run || next_title_zh.as_deref().map(str::trim).unwrap_or("").is_empty()) {
        if av_core::translate::needs_translation(&title, &cfg.target_lang) {
            let zh = av_core::translate::translate_text(&client, &cfg, &title, false).await?;
            if !zh.trim().is_empty() {
                next_title_zh = Some(zh);
                translated_fields.push("title");
            }
        } else {
            next_title_zh = Some(title.trim().to_string());
        }
    }

    if want_desc && !desc.trim().is_empty() && (force_run || next_desc_zh.as_deref().map(str::trim).unwrap_or("").is_empty()) {
        if av_core::translate::needs_translation(&desc, &cfg.target_lang) {
            let zh = av_core::translate::translate_text(&client, &cfg, &desc, true).await?;
            if !zh.trim().is_empty() {
                next_desc_zh = Some(zh);
                translated_fields.push("description");
            }
        } else {
            next_desc_zh = Some(desc.trim().to_string());
        }
    }

    if persist {
        let conn = state.db.conn()?;
        let now = now_iso();
        conn.execute(
            "UPDATE items SET title_zh=?1, description_zh=?2, updated_at=?3 WHERE id=?4",
            params![next_title_zh, next_desc_zh, now, id],
        )?;
        sync_items_fts(&conn, id);
        let _ = reindex_item_search(&conn, id);
    }

    Ok(Json(json!({
        "ok": true,
        "itemId": id,
        "targetLang": cfg.target_lang,
        "titleZh": next_title_zh,
        "descriptionZh": next_desc_zh,
        "translated": translated_fields,
    })))
}

pub async fn start_translate_library(
    State(state): State<AppState>,
    body: Option<Json<Value>>,
) -> ApiResult<Json<Value>> {
    let payload = body.map(|b| b.0).unwrap_or_else(|| json!({}));
    let force = payload.get("force").and_then(|v| v.as_bool()).unwrap_or(false);
    let include_description = payload
        .get("includeDescription")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let target_lang = payload
        .get("targetLang")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("auto"))
        .map(|s| av_core::translate::normalize_target_lang(s).to_string());

    let conn = state.db.conn()?;
    let pending: i64 = if force {
        conn.query_row("SELECT COUNT(*) FROM items WHERE status <> 'trashed'", [], |r| r.get(0))
            .unwrap_or(0)
    } else {
        conn.query_row(
            "SELECT COUNT(*) FROM items WHERE status <> 'trashed' AND (title_zh IS NULL OR TRIM(title_zh) = '')",
            [],
            |r| r.get(0),
        )
        .unwrap_or(0)
    };

    let existing: Option<i64> = conn
        .query_row(
            "SELECT id FROM jobs WHERE kind = 'translate_library' AND state IN ('queued','resolving','fetching','indexing') ORDER BY id DESC LIMIT 1",
            [],
            |r| r.get(0),
        )
        .optional()?;
    if let Some(job_id) = existing {
        return Ok(Json(json!({
            "ok": true,
            "jobId": job_id,
            "pendingCount": pending,
            "reused": true,
        })));
    }

    let now = now_iso();
    let job_payload = json!({
        "force": force,
        "includeDescription": include_description,
        "targetLang": target_lang,
        "total": pending,
        "done": 0,
    })
    .to_string();
    conn.execute(
        "INSERT INTO jobs(kind, item_id, payload, state, attempts, priority, created_at) VALUES ('translate_library', NULL, ?1, 'queued', 0, 3, ?2)",
        params![job_payload, now],
    )?;
    let job_id = conn.last_insert_rowid();
    Ok(Json(json!({
        "ok": true,
        "jobId": job_id,
        "pendingCount": pending,
    })))
}

pub async fn translate_text_handler(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    let raw_text = body
        .get("text")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim();
    if raw_text.is_empty() {
        return Err(ApiError(AppError::invalid("text 必填")));
    }
    let clipped: String = raw_text.chars().take(20_000).collect();
    let is_desc = body
        .get("isDescription")
        .and_then(|v| v.as_bool())
        .unwrap_or(true);
    let explicit_lang = body
        .get("targetLang")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("auto"))
        .map(|s| av_core::translate::normalize_target_lang(s).to_string());
    let mut cfg = {
        let conn = state.db.conn()?;
        load_translate_config(&conn)
    };
    if let Some(lang) = explicit_lang {
        cfg.target_lang = lang;
    }
    let client = state.booth.client();
    let translated = av_core::translate::translate_text(&client, &cfg, &clipped, is_desc).await?;
    Ok(Json(json!({
        "ok": true,
        "translated": translated,
        "targetLang": cfg.target_lang,
        "truncated": raw_text.chars().count() > 20_000,
    })))
}
