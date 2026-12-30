use super::super::common::*;
use crate::error::ApiResult;
use crate::state::AppState;
use av_core::error::AppError;
use av_db::repo::now_iso;
use axum::extract::{Path, Query, State};
use axum::Json;
use rusqlite::params;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};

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
