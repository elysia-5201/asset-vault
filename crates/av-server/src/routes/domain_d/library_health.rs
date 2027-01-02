use crate::error::{ApiError, ApiResult};
use crate::state::AppState;
use av_core::error::AppError;
use av_core::pathnorm;
use av_db::repo::now_iso;
use axum::extract::{Path, Query, State};
use axum::http::HeaderMap;
use axum::routing::{get, post};
use axum::{Json, Router};
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::path::Path as FsPath;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};
use uuid::Uuid;

use super::common::{
    as_object, base_name, checked_absolute_path, is_hex64, parse_pos_i64_str, parse_pos_i64_val,
    require_loopback_origin, sha256_bytes, sha256_file, system_time_iso, write_audit_log,
};

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/api/library-health", get(get_library_health))
        .route(
            "/api/library-health/ownership",
            get(get_ownership).post(post_ownership_split),
        )
        .route(
            "/api/library-health/recovery/preview",
            post(post_recovery_preview),
        )
        .route(
            "/api/library-health/recovery/apply",
            post(post_recovery_apply),
        )
        .route("/api/library/maintenance", post(post_library_maintenance))
        .route("/api/library-migration/roots", get(get_migration_roots))
        .route(
            "/api/library-migration/preview",
            post(post_migration_preview),
        )
        .route("/api/library-migration/apply", post(post_migration_apply))
        .route(
            "/api/assets/{id}/relocation-candidates",
            get(get_relocation_candidates),
        )
        .route(
            "/api/assets/{id}/remove-missing",
            post(post_remove_missing_asset),
        )
        .route("/api/assets/{id}/relocate", post(post_relocate_asset))
}

const PAGE_SIZE: i64 = 24;
const HASH_SQL: &str =
    "a.container<>'dir' AND a.sha256_state='ok' AND length(a.sha256)=64 AND a.sha256 NOT GLOB '*[^0-9a-fA-F]*'";
const ACTIVE_FILES: &str = "FROM assets a JOIN items i ON i.id=a.item_id WHERE i.status<>'trashed'";
const UNLINKED: &str =
    "FROM items i WHERE i.status<>'trashed' AND (i.source_site<>'booth' OR NULLIF(TRIM(i.source_item_id),'') IS NULL)";

fn duplicates_sql() -> String {
    format!(
        "SELECT LOWER(a.sha256) AS sha256, a.size, COUNT(*) AS count {ACTIVE_FILES} \
         AND a.status='present' AND {HASH_SQL} GROUP BY LOWER(a.sha256), a.size HAVING COUNT(*)>1"
    )
}

async fn get_library_health(
    State(state): State<AppState>,
    Query(q): Query<HashMap<String, String>>,
) -> ApiResult<Json<Value>> {
    let view = q.get("view").map(|s| s.as_str()).unwrap_or("missing");
    if !matches!(view, "missing" | "duplicates" | "unlinked") {
        return Err(ApiError(AppError::invalid("体检视图 格式不正确。")));
    }
    let offset_str = q.get("offset").map(|s| s.as_str()).unwrap_or("0");
    if !offset_str.bytes().all(|b| b.is_ascii_digit()) {
        return Err(ApiError(AppError::invalid("分页位置 格式不正确。")));
    }
    let offset: i64 = offset_str
        .parse()
        .map_err(|_| AppError::invalid("分页位置 格式不正确。"))?;

    let conn = state.db.conn()?;
    let dup_sql = duplicates_sql();
    let missing_count: i64 = conn.query_row(
        &format!("SELECT COUNT(*) {ACTIVE_FILES} AND a.status='missing'"),
        [],
        |r| r.get(0),
    )?;
    let dup_count: i64 = conn.query_row(
        &format!("SELECT COUNT(*) FROM ({dup_sql})"),
        [],
        |r| r.get(0),
    )?;
    let unlinked_count: i64 = conn.query_row(
        &format!("SELECT COUNT(*) {UNLINKED}"),
        [],
        |r| r.get(0),
    )?;
    let view_total = match view {
        "missing" => missing_count,
        "duplicates" => dup_count,
        _ => unlinked_count,
    };
    let next_offset = if offset + PAGE_SIZE < view_total {
        Some(offset + PAGE_SIZE)
    } else {
        None
    };

    let mut files = Vec::new();
    let mut items = Vec::new();
    let mut groups = Vec::new();

    match view {
        "missing" => {
            let mut stmt = conn.prepare(&format!(
                "SELECT a.id, i.id, i.title, a.path, ({HASH_SQL}) {ACTIVE_FILES} \
                 AND a.status='missing' ORDER BY i.title, a.id LIMIT ?1 OFFSET ?2"
            ))?;
            files = stmt
                .query_map(params![PAGE_SIZE, offset], |r| {
                    Ok(json!({
                        "assetId": r.get::<_, i64>(0)?,
                        "itemId": r.get::<_, i64>(1)?,
                        "title": r.get::<_, String>(2)?,
                        "path": r.get::<_, String>(3)?,
                        "hasHash": r.get::<_, i64>(4)? == 1,
                    }))
                })?
                .filter_map(|x| x.ok())
                .collect();
        }
        "unlinked" => {
            let mut stmt = conn.prepare(&format!(
                "SELECT i.id, i.title {UNLINKED} ORDER BY i.title, i.id LIMIT ?1 OFFSET ?2"
            ))?;
            items = stmt
                .query_map(params![PAGE_SIZE, offset], |r| {
                    Ok(json!({
                        "itemId": r.get::<_, i64>(0)?,
                        "title": r.get::<_, String>(1)?,
                    }))
                })?
                .filter_map(|x| x.ok())
                .collect();
        }
        _ => {
            let mut g_stmt = conn.prepare(&format!(
                "{dup_sql} ORDER BY count DESC, sha256, size LIMIT ?1 OFFSET ?2"
            ))?;
            let g_rows: Vec<(String, i64, i64)> = g_stmt
                .query_map(params![PAGE_SIZE, offset], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?))
                })?
                .filter_map(|x| x.ok())
                .collect();
            let mut f_stmt = conn.prepare(&format!(
                "SELECT a.id, i.id, i.title, a.path {ACTIVE_FILES} \
                 AND a.status='present' AND {HASH_SQL} AND LOWER(a.sha256)=?1 AND a.size=?2 \
                 ORDER BY i.title, a.id LIMIT 16"
            ))?;
            for (sha, size, count) in g_rows {
                let g_files: Vec<Value> = f_stmt
                    .query_map(params![sha, size], |r| {
                        Ok(json!({
                            "assetId": r.get::<_, i64>(0)?,
                            "itemId": r.get::<_, i64>(1)?,
                            "title": r.get::<_, String>(2)?,
                            "path": r.get::<_, String>(3)?,
                        }))
                    })?
                    .filter_map(|x| x.ok())
                    .collect();
                groups.push(json!({
                    "sha256": sha,
                    "size": size,
                    "count": count,
                    "files": g_files,
                }));
            }
        }
    }

    Ok(Json(json!({
        "counts": {
            "missing": missing_count,
            "duplicates": dup_count,
            "unlinked": unlinked_count,
        },
        "items": items,
        "files": files,
        "groups": groups,
        "nextOffset": next_offset,
    })))
}

fn asset_filename_family(path: &str) -> Option<String> {
    let base = base_name(path).to_lowercase();
    let stem = base.rsplit_once('.').map(|(s, _)| s).unwrap_or(&base);
    let prefix: String = stem
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric())
        .collect();
    if prefix.len() < 3 || !prefix.as_bytes()[0].is_ascii_alphabetic() {
        return None;
    }
    let generic = [
        "asset", "backup", "bundle", "download", "model", "package", "part", "prefab", "readme",
        "texture", "unity", "version",
    ];
    let stripped = prefix.trim_end_matches(|c: char| c.is_ascii_digit());
    if generic.contains(&stripped) || stripped == "v" {
        return None;
    }
    Some(prefix)
}

fn ownership_revision(
    item: &(i64, String, String, Option<String>),
    assets: &[(i64, String, i64, Option<String>, String, Option<String>)],
) -> String {
    let payload = json!([
        item.0,
        item.1,
        item.2,
        item.3,
        assets
            .iter()
            .map(|a| json!([a.0, a.1, a.2, a.3, a.4, a.5]))
            .collect::<Vec<_>>()
    ]);
    sha256_bytes(payload.to_string().as_bytes())
}

async fn get_ownership(
    State(state): State<AppState>,
    Query(q): Query<HashMap<String, String>>,
) -> ApiResult<Json<Value>> {
    let offset_str = q.get("offset").map(|s| s.as_str()).unwrap_or("0");
    if !offset_str.bytes().all(|b| b.is_ascii_digit()) {
        return Err(ApiError(AppError::invalid("分页位置 格式不正确。")));
    }
    let offset: i64 = offset_str
        .parse()
        .map_err(|_| AppError::invalid("分页位置 格式不正确。"))?;
    let query = q.get("q").map(|s| s.trim()).unwrap_or("");
    if query.chars().count() > 200 {
        return Err(ApiError(AppError::invalid("检索 格式不正确。")));
    }

    let conn = state.db.conn()?;
    let mut stmt = conn.prepare(
        "SELECT i.id, i.uid, i.title, i.source_item_id, i.source_url \
         FROM items i JOIN (SELECT item_id FROM assets WHERE status<>'trashed' GROUP BY item_id HAVING COUNT(*)>1) a \
           ON i.id = a.item_id \
         WHERE i.status<>'trashed' AND (?1='' OR instr(lower(i.title), lower(?1))>0 OR CAST(i.id AS TEXT)=?1) \
         ORDER BY i.id LIMIT ?2 OFFSET ?3",
    )?;
    let rows: Vec<(i64, String, String, Option<String>, Option<String>)> = stmt
        .query_map(params![query, PAGE_SIZE + 1, offset], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
        })?
        .filter_map(|x| x.ok())
        .collect();
    let has_more = rows.len() as i64 > PAGE_SIZE;

    let mut candidates = Vec::new();
    for item in rows.into_iter().take(PAGE_SIZE as usize) {
        let mut a_stmt = conn.prepare(
            "SELECT id, path_norm, size, mtime, status, sha256, path \
             FROM assets WHERE item_id = ?1 AND status <> 'trashed' ORDER BY id",
        )?;
        let assets: Vec<(i64, String, i64, Option<String>, String, Option<String>, String)> = a_stmt
            .query_map([item.0], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?))
            })?
            .filter_map(|x| x.ok())
            .collect();
        let families: Vec<Option<String>> = assets
            .iter()
            .map(|a| asset_filename_family(&a.6))
            .collect();
        let mut counts: HashMap<&str, usize> = HashMap::new();
        for f in families.iter().flatten() {
            *counts.entry(f.as_str()).or_insert(0) += 1;
        }
        if query.is_empty() && (counts.len() < 2 || !counts.values().any(|&c| c > 1)) {
            continue;
        }
        let rev_assets: Vec<_> = assets
            .iter()
            .map(|a| (a.0, a.1.clone(), a.2, a.3.clone(), a.4.clone(), a.5.clone()))
            .collect();
        let rev = ownership_revision(&(item.0, item.1, item.2.clone(), item.3), &rev_assets);

        let files: Vec<Value> = assets
            .iter()
            .take(100)
            .enumerate()
            .map(|(i, a)| {
                let mut evidence: Vec<String> = Vec::new();
                if let Ok(mut s) = conn.prepare(
                    "SELECT rel_path FROM asset_units WHERE asset_id=?1 AND rel_path<>'' ORDER BY id LIMIT 2",
                ) {
                    if let Ok(it) = s.query_map([a.0], |r| r.get::<_, String>(0)) {
                        for p in it.flatten() {
                            if !evidence.contains(&p) {
                                evidence.push(p);
                            }
                        }
                    }
                }
                if evidence.len() < 2 {
                    if let Ok(mut s) = conn.prepare(
                        "SELECT entry_path FROM archive_entries WHERE asset_id=?1 AND is_dir=0 ORDER BY entry_path LIMIT 2",
                    ) {
                        if let Ok(it) = s.query_map([a.0], |r| r.get::<_, String>(0)) {
                            for p in it.flatten() {
                                if !evidence.contains(&p) && evidence.len() < 2 {
                                    evidence.push(p);
                                }
                            }
                        }
                    }
                }
                let avatars: Vec<String> = conn
                    .prepare(
                        "SELECT DISTINCT av.name FROM asset_avatars aa JOIN avatars av ON av.id=aa.avatar_id \
                         WHERE aa.asset_id=?1 LIMIT 8",
                    )
                    .ok()
                    .and_then(|mut s| {
                        s.query_map([a.0], |r| r.get::<_, String>(0))
                            .ok()
                            .map(|it| it.filter_map(|x| x.ok()).collect())
                    })
                    .unwrap_or_default();
                json!({
                    "assetId": a.0,
                    "name": base_name(&a.6),
                    "path": a.6,
                    "family": families[i],
                    "evidence": evidence,
                    "avatars": avatars,
                })
            })
            .collect();

        candidates.push(json!({
            "itemId": item.0,
            "title": item.2,
            "sourceUrl": item.4,
            "revision": rev,
            "assetCount": assets.len(),
            "files": files,
        }));
    }

    Ok(Json(json!({
        "candidates": candidates,
        "nextOffset": if has_more { Some(offset + PAGE_SIZE) } else { None },
    })))
}

async fn post_ownership_split(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    let obj = as_object(&body, "素材归属 格式不正确。")?;
    let item_id = parse_pos_i64_val(obj.get("itemId"), "记录编号")?;
    let rev = obj
        .get("revision")
        .and_then(|v| v.as_str())
        .filter(|s| is_hex64(s))
        .ok_or_else(|| AppError::invalid("预览版本 格式不正确。"))?;
    let raw_ids = obj
        .get("assetIds")
        .and_then(|v| v.as_array())
        .ok_or_else(|| AppError::invalid("文件选择 格式不正确。"))?;
    if raw_ids.is_empty() || raw_ids.len() > 100 {
        return Err(ApiError(AppError::invalid("文件选择 格式不正确。")));
    }
    let mut selected_ids = Vec::with_capacity(raw_ids.len());
    let mut selected_set = HashSet::new();
    for v in raw_ids {
        let id = parse_pos_i64_val(Some(v), "记录编号")?;
        if !selected_set.insert(id) {
            return Err(ApiError(AppError::invalid("重复文件 格式不正确。")));
        }
        selected_ids.push(id);
    }
    let dest = as_object(
        obj.get("destination").unwrap_or(&Value::Null),
        "目标条目 格式不正确。",
    )?;

    let mut conn = state.db.conn()?;
    let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let src: Option<(i64, String, String, Option<String>)> = tx
        .query_row(
            "SELECT id, uid, title, source_item_id FROM items WHERE id=?1 AND status<>'trashed'",
            [item_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .optional()?;
    let Some(src) = src else {
        return Err(ApiError(AppError::not_found("原条目不存在")));
    };
    let assets: Vec<(i64, String, i64, Option<String>, String, Option<String>)> = tx
        .prepare("SELECT id, path_norm, size, mtime, status, sha256 FROM assets WHERE item_id=?1 AND status<>'trashed' ORDER BY id")?
        .query_map([item_id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?)))?
        .filter_map(|x| x.ok())
        .collect();
    if ownership_revision(&src, &assets) != rev {
        return Err(ApiError(AppError::conflict("原条目的文件已变化，请刷新体检结果")));
    }
    if selected_ids.len() == assets.len()
        || !selected_ids.iter().all(|id| assets.iter().any(|a| a.0 == *id))
    {
        return Err(ApiError(AppError::invalid("请选择要拆分的文件，并在原条目保留至少一个文件")));
    }

    let (target_id, target_title): (i64, String) = if let Some(tid_val) = dest.get("itemId") {
        let tid = parse_pos_i64_val(Some(tid_val), "记录编号")?;
        let t: Option<String> = tx
            .query_row(
                "SELECT title FROM items WHERE id=?1 AND status<>'trashed'",
                [tid],
                |r| r.get(0),
            )
            .optional()?;
        let Some(title) = t else {
            return Err(ApiError(AppError::not_found("目标条目不存在")));
        };
        (tid, title)
    } else {
        let title = dest
            .get("title")
            .and_then(|v| v.as_str())
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty() && s.chars().count() <= 300)
            .ok_or_else(|| AppError::invalid("商品标题 格式不正确。"))?;
        let shop = dest.get("shopName").and_then(|v| v.as_str()).map(|s| s.trim().to_string());
        let cat = dest.get("categoryName").and_then(|v| v.as_str()).map(|s| s.trim().to_string());
        let booth_url = dest.get("boothUrl").and_then(|v| v.as_str()).map(|s| s.trim().to_string());
        let at = now_iso();
        let uid = Uuid::new_v4().to_string();
        tx.execute(
            "INSERT INTO items(uid, source_site, source_url, title, shop_name, category_name, status, created_at, updated_at) \
             VALUES (?1, 'local', ?2, ?3, ?4, ?5, 'active', ?6, ?6)",
            params![uid, booth_url, title, shop, cat, at],
        )?;
        (tx.last_insert_rowid(), title)
    };
    if target_id == item_id {
        return Err(ApiError(AppError::invalid("请选择另一个目标条目")));
    }

    let ph = selected_ids.iter().map(|_| "?").collect::<Vec<_>>().join(",");
    let id_vals: Vec<rusqlite::types::Value> = selected_ids
        .iter()
        .map(|&id| rusqlite::types::Value::Integer(id))
        .collect();
    let mut pv: Vec<rusqlite::types::Value> = vec![rusqlite::types::Value::Integer(target_id)];
    pv.extend(id_vals.iter().cloned());

    let mut undo_changes: Vec<Value> = selected_ids
        .iter()
        .map(|id| {
            json!({
                "table": "assets",
                "key": { "id": id },
                "columns": ["item_id"],
                "before": { "item_id": item_id },
                "after": { "item_id": target_id },
            })
        })
        .collect();

    // 0. Guard same-item invariant on asset_version_links: reject splitting only one endpoint of a version link
    {
        let mut qv = id_vals.clone();
        qv.extend(id_vals.iter().cloned());
        qv.extend(id_vals.iter().cloned());
        qv.extend(id_vals.iter().cloned());
        let has_partial_link: bool = tx
            .query_row(
                &format!(
                    "SELECT 1 FROM asset_version_links                      WHERE (asset_a_id IN ({ph}) AND asset_b_id NOT IN ({ph}))                         OR (asset_b_id IN ({ph}) AND asset_a_id NOT IN ({ph}))                      LIMIT 1"
                ),
                rusqlite::params_from_iter(qv.iter()),
                |_| Ok(true),
            )
            .optional()?
            .unwrap_or(false);
        if has_partial_link {
            return Err(ApiError(
                AppError::conflict("选中的文件与未选中文件存在版本关联，请将同一组版本文件一起拆分或先解除版本关联")
                    .with_details(json!({ "code": "PARTIAL_VERSION_LINK_SPLIT" })),
            ));
        }
    }

    // 1. Move assets first (must precede asset_version_links in both forward and undo order)
    tx.execute(
        &format!("UPDATE assets SET item_id=? WHERE id IN ({ph})"),
        rusqlite::params_from_iter(pv.iter()),
    )?;

    // 2. Snapshot and move asset_units
    let unit_rows: Vec<(i64, Option<i64>)> = {
        let mut stmt = tx.prepare(&format!(
            "SELECT id, item_id FROM asset_units WHERE asset_id IN ({ph}) AND COALESCE(item_id, -1) <> ?"
        ))?;
        let mut qv = id_vals.clone();
        qv.push(rusqlite::types::Value::Integer(target_id));
        let rows = stmt.query_map(rusqlite::params_from_iter(qv.iter()), |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, Option<i64>>(1)?))
        })?;
        rows.collect::<Result<Vec<_>, _>>()?
    };
    if !unit_rows.is_empty() {
        tx.execute(
            &format!("UPDATE asset_units SET item_id=? WHERE asset_id IN ({ph})"),
            rusqlite::params_from_iter(pv.iter()),
        )?;
        for (uid, old_item_id) in unit_rows {
            undo_changes.push(json!({
                "table": "asset_units",
                "key": { "id": uid },
                "columns": ["item_id"],
                "before": { "item_id": old_item_id },
                "after": { "item_id": target_id },
            }));
        }
    }

    // 3. Snapshot and move non-conflicting project_imports
    let pi_rows: Vec<(i64, i64, i64, Option<i64>)> = {
        let mut stmt = tx.prepare(&format!(
            "SELECT id, project_id, item_id, asset_id FROM project_imports WHERE asset_id IN ({ph}) AND item_id <> ?"
        ))?;
        let mut qv = id_vals.clone();
        qv.push(rusqlite::types::Value::Integer(target_id));
        let rows = stmt.query_map(rusqlite::params_from_iter(qv.iter()), |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
        })?;
        rows.collect::<Result<Vec<_>, _>>()?
    };
    for (pi_id, project_id, old_item_id, asset_id) in pi_rows {
        let conflict: bool = tx
            .query_row(
                "SELECT 1 FROM project_imports WHERE project_id = ?1 AND item_id = ?2 AND IFNULL(asset_id, 0) = IFNULL(?3, 0) LIMIT 1",
                params![project_id, target_id, asset_id],
                |_| Ok(true),
            )
            .optional()?
            .unwrap_or(false);
        if !conflict {
            tx.execute(
                "UPDATE project_imports SET item_id = ?1 WHERE id = ?2",
                params![target_id, pi_id],
            )?;
            undo_changes.push(json!({
                "table": "project_imports",
                "key": { "id": pi_id },
                "columns": ["item_id"],
                "before": { "item_id": old_item_id },
                "after": { "item_id": target_id },
            }));
        }
    }

    // 4. Snapshot and move non-conflicting project_refs (composite PK: project_id, item_id, guid)
    let pref_rows: Vec<(i64, i64, String, Option<i64>, Option<String>, String)> = {
        let mut stmt = tx.prepare(&format!(
            "SELECT project_id, item_id, guid, asset_id, file_path, scanned_at FROM project_refs WHERE asset_id IN ({ph}) AND item_id <> ?"
        ))?;
        let mut qv = id_vals.clone();
        qv.push(rusqlite::types::Value::Integer(target_id));
        let rows = stmt.query_map(rusqlite::params_from_iter(qv.iter()), |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?))
        })?;
        rows.collect::<Result<Vec<_>, _>>()?
    };
    for (project_id, old_item_id, guid, asset_id, file_path, scanned_at) in pref_rows {
        let conflict: bool = tx
            .query_row(
                "SELECT 1 FROM project_refs WHERE project_id = ?1 AND item_id = ?2 AND guid = ?3 LIMIT 1",
                params![project_id, target_id, guid],
                |_| Ok(true),
            )
            .optional()?
            .unwrap_or(false);
        if !conflict {
            tx.execute(
                "UPDATE project_refs SET item_id = ?1 WHERE project_id = ?2 AND item_id = ?3 AND guid = ?4",
                params![target_id, project_id, old_item_id, guid],
            )?;
            let row_vals = json!({
                "asset_id": asset_id,
                "file_path": file_path,
                "scanned_at": scanned_at,
            });
            // On undo: delete moved row at target_id, then re-insert original row at old_item_id
            undo_changes.push(json!({
                "table": "project_refs",
                "key": { "project_id": project_id, "item_id": target_id, "guid": guid },
                "columns": ["asset_id", "file_path", "scanned_at"],
                "before": Value::Null,
                "after": row_vals,
            }));
            undo_changes.push(json!({
                "table": "project_refs",
                "key": { "project_id": project_id, "item_id": old_item_id, "guid": guid },
                "columns": ["asset_id", "file_path", "scanned_at"],
                "before": row_vals,
                "after": Value::Null,
            }));
        }
    }

    // 5. Snapshot and move asset_version_links where both endpoints moved (fixed column names: asset_a_id / asset_b_id)
    let link_rows: Vec<(i64, i64)> = {
        let mut stmt = tx.prepare(&format!(
            "SELECT id, item_id FROM asset_version_links WHERE asset_a_id IN ({ph}) AND asset_b_id IN ({ph}) AND item_id <> ?"
        ))?;
        let mut qv = id_vals.clone();
        qv.extend(id_vals.iter().cloned());
        qv.push(rusqlite::types::Value::Integer(target_id));
        let rows = stmt.query_map(rusqlite::params_from_iter(qv.iter()), |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?))
        })?;
        rows.collect::<Result<Vec<_>, _>>()?
    };
    for (link_id, old_item_id) in link_rows {
        tx.execute(
            "UPDATE asset_version_links SET item_id = ?1 WHERE id = ?2",
            params![target_id, link_id],
        )?;
        undo_changes.push(json!({
            "table": "asset_version_links",
            "key": { "id": link_id },
            "columns": ["item_id"],
            "before": { "item_id": old_item_id },
            "after": { "item_id": target_id },
        }));
    }

    let undo_payload = json!({
        "version": 1,
        "kind": "ownership_split",
        "label": format!("拆分素材归属（{} 个文件）", selected_ids.len()),
        "changes": undo_changes,
    });
    tx.execute(
        "INSERT INTO undo_operations(kind, label, created_at, status, payload_json) VALUES ('ownership_split', ?1, ?2, 'available', ?3)",
        params![
            format!("拆分素材归属（{} 个文件）", selected_ids.len()),
            now_iso(),
            undo_payload.to_string()
        ],
    )?;
    let undo_id = tx.last_insert_rowid();
    crate::routes::domain_a::common::prune_undo_operations(&tx);
    write_audit_log(
        &tx,
        "user",
        "item.asset_ownership_split",
        "item",
        Some(&item_id.to_string()),
        Some(json!({ "assetIds": selected_ids })),
        Some(json!({ "itemId": target_id, "undoId": undo_id })),
    );
    tx.commit()?;
    let _ = crate::routes::domain_a::classify::match_item_avatars_db(&conn, item_id);
    let _ = crate::routes::domain_a::classify::apply_category_evidence(&conn, item_id, true);
    crate::routes::domain_a::common::mark_search_dirty(&conn, item_id);
    let _ = crate::routes::domain_a::classify::match_item_avatars_db(&conn, target_id);
    let _ = crate::routes::domain_a::classify::apply_category_evidence(&conn, target_id, true);
    crate::routes::domain_a::common::mark_search_dirty(&conn, target_id);
    Ok(Json(json!({
        "itemId": target_id,
        "title": target_title,
        "moved": selected_ids.len(),
        "undoId": undo_id,
    })))
}

fn preview_recovery_sync(
    conn: &Connection,
    directory: &str,
    include_available: bool,
) -> ApiResult<Value> {
    let selected = checked_absolute_path(directory)?;
    let root = std::fs::canonicalize(&selected)
        .map_err(|_| AppError::invalid("请选择可访问的目录。"))?;
    if !root.is_dir() {
        return Err(ApiError(AppError::invalid("请选择可访问的目录。")));
    }
    let root_str = root.to_string_lossy().to_string();

    let mut by_size: HashMap<i64, HashMap<String, Vec<(i64, i64, String, String, String)>>> =
        HashMap::new();
    let status_filter = if include_available {
        "a.status IN ('present','missing')"
    } else {
        "a.status = 'missing'"
    };
    let mut stmt = conn.prepare(&format!(
        "SELECT a.id, a.item_id, i.title, a.path, a.status, a.size, LOWER(a.sha256) \
         {ACTIVE_FILES} AND {status_filter} AND {HASH_SQL}"
    ))?;
    for r in stmt
        .query_map([], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?,
                r.get::<_, i64>(5)?,
                r.get::<_, String>(6)?,
            ))
        })?
        .flatten()
    {
        by_size
            .entry(r.5)
            .or_default()
            .entry(r.6)
            .or_default()
            .push((r.0, r.1, r.2, r.3, r.4));
    }

    let mut visited = 0usize;
    let mut hashed = 0usize;
    let mut skipped = 0usize;
    let mut truncated = false;
    let mut groups_map: HashMap<String, (String, Vec<Value>, Vec<Value>)> = HashMap::new();
    let deadline = Instant::now() + Duration::from_secs(90);

    for entry in walkdir::WalkDir::new(&root).follow_links(false) {
        if visited >= 100_000 || Instant::now() >= deadline {
            truncated = true;
            break;
        }
        let Ok(e) = entry else {
            skipped += 1;
            continue;
        };
        visited += 1;
        if !e.file_type().is_file() {
            if !e.file_type().is_dir() {
                skipped += 1;
            }
            continue;
        }
        let Ok(meta) = e.metadata() else {
            skipped += 1;
            continue;
        };
        let sz = meta.len() as i64;
        let Some(by_hash) = by_size.get(&sz) else {
            continue;
        };
        let Ok((sha, _)) = sha256_file(e.path()) else {
            skipped += 1;
            continue;
        };
        hashed += 1;
        let Some(sources) = by_hash.get(&sha) else {
            continue;
        };
        let target_path = e.path().to_string_lossy().to_string();
        let target_norm = pathnorm::path_key(&target_path);
        let registered: Option<Value> = conn
            .query_row(
                "SELECT a.id, a.item_id, i.title, a.path FROM assets a JOIN items i ON i.id = a.item_id \
                 WHERE a.path_norm = ?1 AND a.status = 'present' AND i.status <> 'trashed' LIMIT 1",
                [&target_norm],
                |r| {
                    Ok(json!({
                        "assetId": r.get::<_, i64>(0)?,
                        "itemId": r.get::<_, i64>(1)?,
                        "title": r.get::<_, String>(2)?,
                        "path": r.get::<_, String>(3)?,
                    }))
                },
            )
            .optional()?;
        let mut target = json!({ "path": target_path });
        if let Some(reg) = registered {
            target["registered"] = reg;
        }
        let key = format!("{sz}:{sha}");
        let entry_g = groups_map.entry(key).or_insert_with(|| {
            let srcs = sources
                .iter()
                .map(|s| {
                    json!({
                        "assetId": s.0,
                        "itemId": s.1,
                        "title": s.2,
                        "path": s.3,
                        "unavailable": s.4 == "missing" || !FsPath::new(&s.3).exists(),
                    })
                })
                .collect();
            (sha.clone(), srcs, Vec::new())
        });
        entry_g.2.push(target);
    }

    let groups: Vec<Value> = groups_map
        .into_values()
        .filter(|(_, s, t)| !s.is_empty() && !t.is_empty())
        .map(|(sha, sources, targets)| {
            json!({
                "sha256": sha,
                "sources": sources,
                "targets": targets,
            })
        })
        .collect();

    Ok(json!({
        "directory": root_str,
        "groups": groups,
        "visited": visited,
        "hashed": hashed,
        "skipped": skipped,
        "truncated": truncated,
    }))
}

async fn post_recovery_preview(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    let obj = as_object(&body, "请求 格式不正确。")?;
    let dir = obj
        .get("directory")
        .and_then(|v| v.as_str())
        .ok_or_else(|| AppError::invalid("文件或目录 格式不正确。"))?;
    let conn = state.db.conn()?;
    Ok(Json(preview_recovery_sync(&conn, dir, false)?))
}

fn ensure_root_for_path(conn: &Connection, path: &FsPath) -> ApiResult<i64> {
    let p_norm = pathnorm::path_key(&path.to_string_lossy());
    let mut stmt = conn.prepare("SELECT id, path_norm FROM library_roots WHERE enabled = 1")?;
    let mut best: Option<(i64, usize)> = None;
    for r in stmt
        .query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))?
        .flatten()
    {
        if pathnorm::is_sub_path(&r.1, &p_norm)
            && best.map(|(_, l)| r.1.len() > l).unwrap_or(true) {
                best = Some((r.0, r.1.len()));
            }
    }
    if let Some((id, _)) = best {
        return Ok(id);
    }
    let parent = path
        .parent()
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_else(|| path.to_string_lossy().to_string());
    let parent_norm = pathnorm::path_key(&parent);
    if let Some(existing) = conn
        .query_row(
            "SELECT id FROM library_roots WHERE path_norm = ?1",
            [&parent_norm],
            |r| r.get::<_, i64>(0),
        )
        .optional()?
    {
        return Ok(existing);
    }
    conn.execute(
        "INSERT INTO library_roots(path, path_norm, mode, enabled, created_at) VALUES (?1, ?2, 'index_in_place', 0, ?3)",
        params![parent, parent_norm, now_iso()],
    )?;
    Ok(conn.last_insert_rowid())
}

fn relocate_asset_inner(
    conn: &mut Connection,
    asset_id: i64,
    expected_item_id: i64,
    expected_path: &str,
    candidate_id: Option<i64>,
    expected_cand_path: Option<&str>,
    expected_cand_item_id: Option<i64>,
    new_path_str: Option<&str>,
    allow_present_source: bool,
) -> ApiResult<()> {
    let source = conn
        .query_row(
            "SELECT a.id, a.item_id, a.path, a.path_norm, a.size, a.sha256, a.sha256_state, a.status, a.container \
             FROM assets a JOIN items i ON i.id = a.item_id \
             WHERE a.id = ?1 AND i.status <> 'trashed'",
            [asset_id],
            |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, i64>(4)?,
                    r.get::<_, Option<String>>(5)?,
                    r.get::<_, String>(6)?,
                    r.get::<_, String>(7)?,
                    r.get::<_, String>(8)?,
                ))
            },
        )
        .optional()?
        .ok_or_else(|| AppError::not_found("文件记录或素材卡片不存在。"))?;

    if source.2 != expected_path || source.1 != expected_item_id {
        return Err(ApiError(AppError::conflict("文件记录已变化，请刷新素材卡片后重试。")));
    }
    if !allow_present_source && source.7 != "missing" {
        return Err(ApiError(AppError::conflict("只有标记为缺失的记录可以整理，请先扫描本条。")));
    }
    let hash = source
        .5
        .as_deref()
        .filter(|s| source.8 != "dir" && (source.6 == "ok" || source.6 == "done") && is_hex64(s))
        .map(|s| s.to_ascii_lowercase())
        .ok_or_else(|| AppError::conflict("旧记录没有可核对的 SHA-256，无法确认所选文件的内容。"))?;

    let target_path = if let Some(cid) = candidate_id {
        let cand: (i64, String, String, i64, Option<String>) = conn
            .query_row(
                "SELECT item_id, path, status, size, sha256 FROM assets WHERE id = ?1",
                [cid],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
            )
            .optional()?
            .ok_or_else(|| AppError::not_found("候选文件记录不存在。"))?;
        if let Some(exp_cp) = expected_cand_path {
            if cand.1 != exp_cp {
                return Err(ApiError(AppError::conflict("候选文件路径已变化，请重新查找。")));
            }
        }
        if let Some(exp_ci) = expected_cand_item_id {
            if cand.0 != exp_ci {
                return Err(ApiError(AppError::conflict("候选文件所属条目已变化，请重新查找。")));
            }
        }
        if cand.2 != "present"
            || cand.3 != source.4
            || cand.4.as_deref().map(|s| s.to_ascii_lowercase()).as_deref() != Some(hash.as_str())
        {
            return Err(ApiError(AppError::conflict("候选记录与缺失文件的内容不匹配，请重新查找。")));
        }
        FsPath::new(&cand.1).to_path_buf()
    } else {
        let np = checked_absolute_path(new_path_str.unwrap_or(""))?;
        
        std::fs::canonicalize(&np)
            .map_err(|_| AppError::conflict("新位置的文件不存在或不可读取。"))?
    };

    let (actual_sha, actual_bytes) = sha256_file(&target_path)
        .map_err(|_| AppError::conflict("无法读取候选文件，请检查文件和磁盘后重试。"))?;
    if actual_bytes as i64 != source.4 || actual_sha != hash {
        return Err(ApiError(AppError::conflict("候选文件的实际内容与旧记录不同，请重新索引候选文件。")));
    }
    let target_meta = std::fs::metadata(&target_path)
        .map_err(|_| AppError::conflict("无法读取候选文件元数据。"))?;
    let target_mtime = target_meta.modified().ok().map(system_time_iso);
    let target_str = target_path.to_string_lossy().to_string();
    let target_norm = pathnorm::path_key(&target_str);

    // Check for path collision with another active asset (when not replacing `candidate_id`).
    let colliding: Option<(i64, i64)> = conn
        .query_row(
            "SELECT id, item_id FROM assets WHERE path_norm = ?1 AND id <> ?2 AND status <> 'trashed'",
            params![target_norm, asset_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    if let Some((col_id, col_item_id)) = colliding {
        if candidate_id != Some(col_id) {
            return Err(ApiError(
                AppError::conflict(format!("目标路径已被条目 #{col_item_id} 的资产 #{col_id} 登记。"))
                    .with_details(json!({ "code": "PATH_CONFLICT", "assetId": col_id, "itemId": col_item_id })),
            ));
        }
    }

    let tx = conn.transaction()?;
    if let Some(cid) = candidate_id {
        tx.execute(
            "UPDATE assets SET status='trashed', path_norm=?1 WHERE id=?2",
            params![format!("assetvault:replaced:{cid}"), cid],
        )?;
        write_audit_log(
            &tx,
            "user",
            "asset.replaced",
            "asset",
            Some(&cid.to_string()),
            None,
            Some(json!({ "status": "trashed", "replacedBy": asset_id })),
        );
    }
    let root_id = ensure_root_for_path(&tx, &target_path)?;
    let at = now_iso();
    if allow_present_source {
        tx.execute(
            "UPDATE assets SET path=?1, path_norm=?2, root_id=?3, status='present', last_verified_at=?4 WHERE id=?5",
            params![target_str, target_norm, root_id, at, asset_id],
        )?;
    } else {
        tx.execute(
            "UPDATE assets SET path=?1, path_norm=?2, root_id=?3, mtime=COALESCE(?4, mtime), status='present', last_verified_at=?5 WHERE id=?6",
            params![target_str, target_norm, root_id, target_mtime, at, asset_id],
        )?;
    }
    write_audit_log(
        &tx,
        "user",
        "asset.relocate",
        "asset",
        Some(&asset_id.to_string()),
        Some(json!({ "itemId": source.1, "path": source.2 })),
        Some(json!({ "path": target_str, "candidateId": candidate_id, "sha256": hash })),
    );
    tx.commit()?;
    Ok(())
}

async fn post_recovery_apply(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    let obj = as_object(&body, "请求 格式不正确。")?;
    let dir = obj
        .get("directory")
        .and_then(|v| v.as_str())
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| AppError::invalid("文件或目录 格式不正确。"))?;
    let dir_norm = pathnorm::normalize_path(dir);
    let selections = obj
        .get("selections")
        .and_then(|v| v.as_array())
        .filter(|a| !a.is_empty() && a.len() <= 100)
        .ok_or_else(|| AppError::invalid("恢复选项 格式不正确。"))?;

    let mut conn = state.db.conn()?;
    let mut results = Vec::new();
    for sel in selections {
        let asset_id = sel.get("assetId").and_then(|v| v.as_i64()).unwrap_or(0);
        let expected_item_id = sel.get("expectedItemId").and_then(|v| v.as_i64()).unwrap_or(0);
        let expected_path = sel.get("expectedPath").and_then(|v| v.as_str()).unwrap_or("");
        let target_path = sel.pointer("/target/path").and_then(|v| v.as_str()).unwrap_or("");
        let cand_id = sel.pointer("/target/registered/assetId").and_then(|v| v.as_i64());
        if cand_id.is_none() {
            let target_norm = pathnorm::normalize_path(target_path);
            if !pathnorm::is_sub_path(&dir_norm, &target_norm) {
                results.push(json!({
                    "assetId": asset_id,
                    "ok": false,
                    "message": "目标文件不在预览指定的恢复目录内。",
                }));
                continue;
            }
        }
        match relocate_asset_inner(
            &mut conn,
            asset_id,
            expected_item_id,
            expected_path,
            cand_id,
            None,
            None,
            if cand_id.is_some() { None } else { Some(target_path) },
            false,
        ) {
            Ok(()) => results.push(json!({ "assetId": asset_id, "ok": true })),
            Err(e) => results.push(json!({ "assetId": asset_id, "ok": false, "message": e.0.message })),
        }
    }
    Ok(Json(json!({ "results": results })))
}

async fn post_library_maintenance(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    let obj = as_object(&body, "请明确确认库维护操作。")?;
    if obj.get("confirm").and_then(|v| v.as_bool()) != Some(true) {
        return Err(ApiError(AppError::invalid("请明确确认库维护操作。")));
    }
    let scope = obj.get("scope").and_then(|v| v.as_str()).unwrap_or("");
    if scope != "all" && scope != "uncategorized" {
        return Err(ApiError(AppError::invalid("请选择全部商品或仅未分类商品。")));
    }
    let limit = obj
        .get("limit")
        .and_then(|v| v.as_i64())
        .unwrap_or(500)
        .clamp(1, 5000);
    let offset = obj.get("offset").and_then(|v| v.as_i64()).unwrap_or(0).max(0);

    let conn = state.db.conn()?;
    let where_sql = if scope == "uncategorized" {
        "status <> 'trashed' AND cat_id IS NULL"
    } else {
        "status <> 'trashed'"
    };
    let total_in_scope: i64 =
        conn.query_row(&format!("SELECT COUNT(*) FROM items WHERE {where_sql}"), [], |r| {
            r.get(0)
        })?;
    let eff_offset = if scope == "all" { offset } else { 0 };
    let item_ids: Vec<i64> = {
        let mut stmt = conn.prepare(&format!(
            "SELECT id FROM items WHERE {where_sql} ORDER BY title COLLATE NOCASE ASC, id ASC LIMIT ?1 OFFSET ?2"
        ))?;
        let rows: Vec<i64> = stmt
            .query_map(params![limit, eff_offset], |r| r.get(0))?
            .filter_map(|r| r.ok())
            .collect();
        rows
    };
    let scanned = item_ids.len() as i64;
    let mut matched_items = 0usize;
    let mut avatar_links_added = 0usize;
    let mut category_applied = 0usize;
    let mut category_suggested = 0usize;
    let mut protected = 0usize;
    let mut skipped = 0usize;
    let mut errors: Vec<Value> = Vec::new();

    for item_id in &item_ids {
        let before_av: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM item_avatars WHERE item_id = ?1",
                [item_id],
                |r| r.get(0),
            )
            .unwrap_or(0);
        match crate::routes::domain_a::classify::match_item_avatars_db(&conn, *item_id) {
            Ok(_) => {
                matched_items += 1;
                let after_av: i64 = conn
                    .query_row(
                        "SELECT COUNT(*) FROM item_avatars WHERE item_id = ?1",
                        [item_id],
                        |r| r.get(0),
                    )
                    .unwrap_or(before_av);
                if after_av > before_av {
                    avatar_links_added += (after_av - before_av) as usize;
                }
            }
            Err(e) => {
                errors.push(json!({ "itemId": item_id, "step": "match_avatars", "message": e.message }));
            }
        }
        match crate::routes::domain_a::classify::apply_category_evidence(&conn, *item_id, true) {
            Ok(res) => {
                if res.applied {
                    category_applied += 1;
                } else if res.suggested {
                    category_suggested += 1;
                } else if res.protected {
                    protected += 1;
                } else {
                    skipped += 1;
                }
            }
            Err(e) => {
                errors.push(json!({ "itemId": item_id, "step": "classify", "message": e.message }));
            }
        }
        crate::routes::domain_a::common::mark_search_dirty(&conn, *item_id);
    }

    let next_offset = if eff_offset + scanned < total_in_scope && scanned > 0 {
        Some(eff_offset + scanned)
    } else {
        None
    };

    Ok(Json(json!({
        "scope": scope,
        "scanned": scanned,
        "matched": matched_items,
        "avatarLinksAdded": avatar_links_added,
        "categoryApplied": category_applied,
        "categorySuggested": category_suggested,
        "protected": protected,
        "skipped": skipped,
        "errors": errors,
        "totalInScope": total_in_scope,
        "nextOffset": next_offset,
    })))
}

// ---------- library-migration ----------

#[derive(Clone)]
struct MigrationCandidate {
    asset_id: i64,
    item_id: i64,
    title: String,
    old_path: String,
    new_path: String,
    sha256: String,
    size: i64,
    source_unavailable: bool,
}

struct MigrationGrant {
    directory: String,
    expires_at: Instant,
    candidates: Vec<MigrationCandidate>,
}

fn migration_grants() -> &'static Mutex<HashMap<String, MigrationGrant>> {
    static STORE: OnceLock<Mutex<HashMap<String, MigrationGrant>>> = OnceLock::new();
    STORE.get_or_init(|| Mutex::new(HashMap::new()))
}

async fn get_migration_roots(State(state): State<AppState>) -> ApiResult<Json<Value>> {
    let conn = state.db.conn()?;
    let mut stmt = conn.prepare(
        "SELECT r.id, r.path, r.path_norm, r.mode, r.enabled, r.created_at, \
         (SELECT COUNT(*) FROM assets a JOIN items i ON i.id = a.item_id \
          WHERE i.status <> 'trashed' AND a.status <> 'trashed' AND a.container <> 'dir' \
          AND a.root_id = r.id) AS asset_count \
         FROM library_roots r ORDER BY r.id",
    )?;
    let roots: Vec<Value> = stmt
        .query_map([], |r| {
            Ok(json!({
                "id": r.get::<_, i64>(0)?,
                "path": r.get::<_, String>(1)?,
                "path_norm": r.get::<_, String>(2)?,
                "mode": r.get::<_, String>(3)?,
                "enabled": r.get::<_, i64>(4)?,
                "created_at": r.get::<_, String>(5)?,
                "assetCount": r.get::<_, i64>(6)?,
            }))
        })?
        .filter_map(|x| x.ok())
        .collect();
    Ok(Json(json!({ "roots": roots })))
}

async fn post_migration_preview(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    require_loopback_origin(&headers, "Migration actions require a loopback origin")?;
    let obj = as_object(&body, "Choose a registered source root and an existing destination directory")?;
    let source_root_id = parse_pos_i64_val(obj.get("sourceRootId"), "sourceRootId")?;
    let directory = obj
        .get("directory")
        .and_then(|v| v.as_str())
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| AppError::invalid("Choose a registered source root and an existing destination directory"))?;

    let conn = state.db.conn()?;
    let source_path: Option<String> = conn
        .query_row(
            "SELECT path FROM library_roots WHERE id = ?1",
            [source_root_id],
            |r| r.get(0),
        )
        .optional()?;
    let Some(source_path) = source_path else {
        return Err(ApiError(AppError::invalid("Choose a registered source root")));
    };
    let report = preview_recovery_sync(&conn, directory, true)?;
    let dest_dir = report.get("directory").and_then(|v| v.as_str()).unwrap_or("").to_string();
    let src_norm = pathnorm::path_key(&source_path);
    let dst_norm = pathnorm::path_key(&dest_dir);
    if src_norm == dst_norm
        || pathnorm::is_sub_path(&src_norm, &dst_norm)
        || pathnorm::is_sub_path(&dst_norm, &src_norm)
    {
        return Err(ApiError(AppError::invalid(
            "Source and destination roots must be separate directories",
        )));
    }

    let mut candidates = Vec::new();
    let mut ambiguous = 0usize;
    if let Some(groups) = report.get("groups").and_then(|v| v.as_array()) {
        for g in groups {
            let sha = g.get("sha256").and_then(|v| v.as_str()).unwrap_or("").to_string();
            let srcs = g.get("sources").and_then(|v| v.as_array()).cloned().unwrap_or_default();
            let tgts = g.get("targets").and_then(|v| v.as_array()).cloned().unwrap_or_default();
            for s in srcs {
                let old_path = s.get("path").and_then(|v| v.as_str()).unwrap_or("");
                if !pathnorm::is_sub_path(&source_path, old_path) {
                    continue;
                }
                let asset_id = s.get("assetId").and_then(|v| v.as_i64()).unwrap_or(0);
                let item_id = s.get("itemId").and_then(|v| v.as_i64()).unwrap_or(0);
                let title = s.get("title").and_then(|v| v.as_str()).unwrap_or("").to_string();
                let unavail = s.get("unavailable").and_then(|v| v.as_bool()).unwrap_or(false);
                let rel = FsPath::new(old_path)
                    .strip_prefix(FsPath::new(&source_path))
                    .ok();
                let Some(rel) = rel else {
                    continue;
                };
                let expected_target = pathnorm::path_key(&FsPath::new(&dest_dir).join(rel).to_string_lossy());
                let matches: Vec<&Value> = tgts
                    .iter()
                    .filter(|t| {
                        t.get("path")
                            .and_then(|v| v.as_str())
                            .map(|p| pathnorm::path_key(p) == expected_target)
                            .unwrap_or(false)
                    })
                    .collect();
                if matches.len() != 1 || matches[0].get("registered").is_some() {
                    ambiguous += 1;
                    continue;
                }
                let new_path = matches[0].get("path").and_then(|v| v.as_str()).unwrap_or("").to_string();
                let size: i64 = conn
                    .query_row("SELECT size FROM assets WHERE id=?1", [asset_id], |r| r.get(0))
                    .unwrap_or(0);
                candidates.push(MigrationCandidate {
                    asset_id,
                    item_id,
                    title,
                    old_path: old_path.to_string(),
                    new_path,
                    sha256: sha.clone(),
                    size,
                    source_unavailable: unavail,
                });
            }
        }
    }
    candidates.sort_by(|a, b| a.title.cmp(&b.title).then_with(|| a.asset_id.cmp(&b.asset_id)));
    let available = candidates.len();
    let limited: Vec<MigrationCandidate> = candidates.into_iter().take(100).collect();
    let preview_id = Uuid::new_v4().to_string();
    let out_cands: Vec<Value> = limited
        .iter()
        .map(|c| {
            json!({
                "assetId": c.asset_id,
                "itemId": c.item_id,
                "title": c.title,
                "oldPath": c.old_path,
                "newPath": c.new_path,
                "sha256": c.sha256,
                "size": c.size,
                "sourceUnavailable": c.source_unavailable,
            })
        })
        .collect();
    if let Ok(mut store) = migration_grants().lock() {
        store.retain(|_, g| g.expires_at > Instant::now());
        if store.len() >= 25 {
            if let Some(k) = store.keys().next().cloned() {
                store.remove(&k);
            }
        }
        store.insert(
            preview_id.clone(),
            MigrationGrant {
                directory: dest_dir.clone(),
                expires_at: Instant::now() + Duration::from_secs(15 * 60),
                candidates: limited,
            },
        );
    }

    Ok(Json(json!({
        "previewId": preview_id,
        "sourceRootId": source_root_id,
        "sourceDirectory": source_path,
        "directory": dest_dir,
        "visited": report.get("visited").cloned().unwrap_or(json!(0)),
        "hashed": report.get("hashed").cloned().unwrap_or(json!(0)),
        "skipped": report.get("skipped").cloned().unwrap_or(json!(0)),
        "truncated": report.get("truncated").and_then(|v| v.as_bool()).unwrap_or(false) || available > 100,
        "candidates": out_cands,
        "available": available,
        "ambiguous": ambiguous,
        "applyLimit": 100,
        "note": "Only unique hash matches for unavailable source files are suggested; no files are moved.",
    })))
}

async fn post_migration_apply(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    require_loopback_origin(&headers, "Migration actions require a loopback origin")?;
    let obj = as_object(&body, "Migration preview and selected asset IDs are required")?;
    let preview_id = obj
        .get("previewId")
        .and_then(|v| v.as_str())
        .ok_or_else(|| AppError::invalid("Migration preview and selected asset IDs are required"))?;
    let raw_sel = obj
        .get("selections")
        .and_then(|v| v.as_array())
        .ok_or_else(|| AppError::invalid("Migration preview and selected asset IDs are required"))?;
    let mut sel_ids = Vec::with_capacity(raw_sel.len());
    let mut seen = HashSet::new();
    for v in raw_sel {
        let id = parse_pos_i64_val(Some(v), "selections[]")?;
        if !seen.insert(id) {
            return Err(ApiError(AppError::invalid("Select between 1 and 100 unique files")));
        }
        sel_ids.push(id);
    }
    if sel_ids.is_empty() || sel_ids.len() > 100 {
        return Err(ApiError(AppError::invalid("Select between 1 and 100 unique files")));
    }

    let grant = {
        let mut store = migration_grants()
            .lock()
            .map_err(|_| AppError::internal("migration lock failed"))?;
        let Some(g) = store.remove(preview_id) else {
            return Err(ApiError(AppError::conflict("Migration preview expired; run preview again")));
        };
        if g.expires_at <= Instant::now() {
            return Err(ApiError(AppError::conflict("Migration preview expired; run preview again")));
        }
        g
    };

    let by_id: HashMap<i64, &MigrationCandidate> =
        grant.candidates.iter().map(|c| (c.asset_id, c)).collect();
    let mut chosen = Vec::with_capacity(sel_ids.len());
    for id in &sel_ids {
        let c = by_id.get(id).ok_or_else(|| {
            AppError::invalid("A selected file is not part of this migration preview")
        })?;
        chosen.push(*c);
    }

    let mut conn = state.db.conn()?;
    let mut results = Vec::new();
    let mut applied = 0usize;
    let mut failed = 0usize;
    for c in chosen {
        match relocate_asset_inner(
            &mut conn,
            c.asset_id,
            c.item_id,
            &c.old_path,
            None,
            None,
            None,
            Some(&c.new_path),
            true,
        ) {
            Ok(()) => {
                applied += 1;
                results.push(json!({ "assetId": c.asset_id, "ok": true }));
            }
            Err(e) => {
                failed += 1;
                results.push(json!({ "assetId": c.asset_id, "ok": false, "message": e.0.message }));
            }
        }
    }
    Ok(Json(json!({
        "results": results,
        "applied": applied,
        "failed": failed,
        "directory": grant.directory,
        "remainingCandidates": grant.candidates.len().saturating_sub(sel_ids.len()),
    })))
}

// ---------- missing-assets ----------

async fn get_relocation_candidates(
    State(state): State<AppState>,
    Path(id_str): Path<String>,
) -> ApiResult<Json<Value>> {
    let asset_id = parse_pos_i64_str(&id_str, "文件编号")?;
    let conn = state.db.conn()?;
    let row = conn
        .query_row(
            "SELECT a.item_id, a.status, a.size, a.sha256, a.sha256_state, a.container \
             FROM assets a JOIN items i ON i.id = a.item_id WHERE a.id = ?1 AND i.status <> 'trashed'",
            [asset_id],
            |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, i64>(2)?,
                    r.get::<_, Option<String>>(3)?,
                    r.get::<_, String>(4)?,
                    r.get::<_, String>(5)?,
                ))
            },
        )
        .optional()?
        .ok_or_else(|| AppError::not_found("文件记录或素材卡片不存在。"))?;
    if row.1 != "missing" {
        return Err(ApiError(AppError::conflict(
            "只有标记为缺失的记录可以整理，请先扫描本条。",
        )));
    }
    let Some(hash) = row
        .3
        .as_deref()
        .filter(|s| row.5 != "dir" && row.4 == "ok" && is_hex64(s))
        .map(|s| s.to_ascii_lowercase())
    else {
        return Ok(Json(json!({
            "candidates": [],
            "reason": "旧记录没有可核对的 SHA-256，无法根据内容重新定位。",
        })));
    };
    let mut stmt = conn.prepare(
        "SELECT a.id, a.item_id, i.title, a.path FROM assets a JOIN items i ON i.id = a.item_id \
         WHERE a.sha256 IS NOT NULL AND a.sha256 = ?1 COLLATE NOCASE AND a.sha256_state = 'ok' \
           AND a.size = ?2 AND a.status = 'present' AND a.container <> 'dir' AND a.id <> ?3 \
           AND i.status <> 'trashed' \
         ORDER BY (a.item_id = ?4) DESC, i.title, a.path, a.id",
    )?;
    let candidates: Vec<Value> = stmt
        .query_map(params![hash, row.2, asset_id, row.0], |r| {
            Ok(json!({
                "assetId": r.get::<_, i64>(0)?,
                "itemId": r.get::<_, i64>(1)?,
                "title": r.get::<_, String>(2)?,
                "path": r.get::<_, String>(3)?,
            }))
        })?
        .filter_map(|x| x.ok())
        .collect();
    if candidates.is_empty() {
        Ok(Json(json!({
            "candidates": [],
            "reason": "已登记的文件中没有内容相同的副本。可以直接选择新位置的文件。",
        })))
    } else {
        Ok(Json(json!({ "candidates": candidates })))
    }
}

async fn post_remove_missing_asset(
    State(state): State<AppState>,
    Path(id_str): Path<String>,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    let asset_id = parse_pos_i64_str(&id_str, "文件编号")?;
    let obj = as_object(&body, "请求体必须是对象")?;
    let expected_path = obj
        .get("expectedPath")
        .and_then(|v| v.as_str())
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| AppError::invalid("expectedPath 格式不正确。"))?;
    let expected_item_id = parse_pos_i64_val(obj.get("expectedItemId"), "expectedItemId")?;

    let mut conn = state.db.conn()?;
    let tx = conn.transaction()?;
    let row = tx
        .query_row(
            "SELECT a.item_id, a.path, a.path_norm, a.status FROM assets a \
             JOIN items i ON i.id = a.item_id WHERE a.id = ?1 AND i.status <> 'trashed'",
            [asset_id],
            |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?, r.get::<_, String>(3)?)),
        )
        .optional()?
        .ok_or_else(|| AppError::not_found("文件记录或素材卡片不存在。"))?;
    if row.1 != expected_path || row.0 != expected_item_id {
        return Err(ApiError(AppError::conflict("文件记录已变化，请刷新素材卡片后重试。")));
    }
    if row.3 == "trashed" && row.2 == format!("assetvault:removed:{asset_id}") {
        return Ok(Json(json!({ "ok": true })));
    }
    if row.3 != "missing" {
        return Err(ApiError(AppError::conflict(
            "只有标记为缺失的记录可以整理，请先扫描本条。",
        )));
    }
    if FsPath::new(&row.1).exists() {
        return Err(ApiError(AppError::conflict(
            "旧路径的文件已重新出现，请扫描本条刷新状态。",
        )));
    }
    let at = now_iso();
    tx.execute(
        "UPDATE assets SET status='trashed', path_norm=?1 WHERE id=?2",
        params![format!("assetvault:removed:{asset_id}"), asset_id],
    )?;
    tx.execute("UPDATE items SET updated_at=?1 WHERE id=?2", params![at, row.0])?;
    crate::routes::domain_a::common::auto_promote_ready_inbox_items(&tx, Some(row.0));
    write_audit_log(
        &tx,
        "user",
        "asset.remove_missing",
        "asset",
        Some(&asset_id.to_string()),
        Some(json!({ "itemId": row.0, "path": row.1, "status": row.3 })),
        Some(json!({ "status": "trashed" })),
    );
    tx.commit()?;
    Ok(Json(json!({ "ok": true })))
}

async fn post_relocate_asset(
    State(state): State<AppState>,
    Path(id_str): Path<String>,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    let asset_id = parse_pos_i64_str(&id_str, "文件编号")?;
    let obj = as_object(&body, "请求体必须是对象")?;
    let expected_path = obj
        .get("expectedPath")
        .and_then(|v| v.as_str())
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| AppError::invalid("expectedPath 格式不正确。"))?;
    let expected_item_id = parse_pos_i64_val(obj.get("expectedItemId"), "expectedItemId")?;

    let mut conn = state.db.conn()?;
    if let Some(np) = obj.get("newPath") {
        if obj.contains_key("candidateId") {
            return Err(ApiError(AppError::invalid("新位置 格式不正确。")));
        }
        let new_path = np
            .as_str()
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .ok_or_else(|| AppError::invalid("newPath 格式不正确。"))?;
        relocate_asset_inner(
            &mut conn,
            asset_id,
            expected_item_id,
            expected_path,
            None,
            None,
            None,
            Some(new_path),
            false,
        )?;
    } else {
        let cand_id = parse_pos_i64_val(obj.get("candidateId"), "candidateId")?;
        let exp_cand_path = obj
            .get("expectedCandidatePath")
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| AppError::invalid("expectedCandidatePath 格式不正确。"))?;
        let exp_cand_item_id =
            parse_pos_i64_val(obj.get("expectedCandidateItemId"), "expectedCandidateItemId")?;
        relocate_asset_inner(
            &mut conn,
            asset_id,
            expected_item_id,
            expected_path,
            Some(cand_id),
            Some(exp_cand_path),
            Some(exp_cand_item_id),
            None,
            false,
        )?;
    }
    crate::routes::domain_a::common::auto_promote_ready_inbox_items(&conn, Some(expected_item_id));
    Ok(Json(json!({ "ok": true })))
}
