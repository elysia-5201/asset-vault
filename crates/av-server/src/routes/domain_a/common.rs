use av_core::error::AppError;
use av_core::search_query::{normalize_search, search_token, short_terms, typo_keys, variants};
use av_db::repo::now_iso;
use rusqlite::{params, types::Value as SqlVal, Connection, OptionalExtension, Row};
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};

pub const UNCATEGORIZED_ID: &str = "uncategorized";
pub const SEARCH_INDEX_VERSION: i64 = 1;
pub const SEARCH_PAUSE_KEY: &str = "search_index_paused";
pub const SEARCH_FACETS: &[&str] = &[
    "avatar", "author", "tag", "color", "style", "site", "status", "format", "available", "size",
    "added", "updated", "favorite", "imported", "update",
];

pub fn is_true_str(v: Option<&str>) -> bool {
    matches!(v, Some("1") | Some("true") | Some("TRUE") | Some("True"))
}

pub fn is_true_val(v: Option<&Value>) -> bool {
    match v {
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_i64() == Some(1),
        Some(Value::String(s)) => matches!(s.as_str(), "1" | "true" | "TRUE" | "True"),
        _ => false,
    }
}

pub fn to_i64_str(v: Option<&str>, default: i64) -> i64 {
    v.and_then(|s| s.trim().parse::<f64>().ok())
        .filter(|f| f.is_finite())
        .map(|f| f as i64)
        .unwrap_or(default)
}

pub fn to_i64_val(v: Option<&Value>) -> Option<i64> {
    match v {
        Some(Value::Number(n)) => n.as_i64().or_else(|| n.as_f64().map(|f| f as i64)),
        Some(Value::String(s)) => s.trim().parse::<i64>().ok(),
        _ => None,
    }
}

pub fn to_pos_i64_val(v: Option<&Value>) -> Option<i64> {
    to_i64_val(v).filter(|n| *n > 0)
}

pub fn csv_param(raw: &HashMap<String, String>, key: &str) -> Vec<String> {
    raw.get(key)
        .map(|s| {
            s.split(',')
                .map(|p| p.trim().to_string())
                .filter(|p| !p.is_empty())
                .collect()
        })
        .unwrap_or_default()
}

/// Normalize avatar/alias key matching `packages/core/src/contracts.ts::normKey`.
pub fn norm_key(s: &str) -> String {
    normalize_search(s)
        .chars()
        .filter(|c| {
            !c.is_whitespace()
                && !matches!(
                    c,
                    '\u{3000}' | '·' | '・' | '.' | ',' | '_' | '-' | '/' | '\\'
                )
        })
        .collect()
}

/// Write audit log matching `apps/server/src/db/schema.sql`.
pub fn log_audit(
    conn: &Connection,
    action: &str,
    entity: &str,
    entity_id: Option<&str>,
    before: Option<Value>,
    after: Option<Value>,
) {
    let b = before.map(|v| v.to_string());
    let a = after.map(|v| v.to_string());
    let _ = conn.execute(
        "INSERT INTO audit_log(at, actor, action, entity, entity_id, before_json, after_json) VALUES (?1, 'user', ?2, ?3, ?4, ?5, ?6)",
        params![now_iso(), action, entity, entity_id, b, a],
    );
}

/// Record an undo operation matching `apps/server/src/services/undo.ts`.
pub const UNDO_RETENTION_MAX_ROWS: i64 = 200;
pub const UNDO_RETENTION_MAX_DAYS: i64 = 30;
pub const UNDO_CHUNK_SIZE: usize = 200;

/// Prune old undo_operations beyond the 200-row / 30-day retention budget (best-effort).
pub fn prune_undo_operations(conn: &Connection) {
    let cutoff = (chrono::Utc::now() - chrono::Duration::days(UNDO_RETENTION_MAX_DAYS))
        .format("%Y-%m-%dT%H:%M:%S%.3fZ")
        .to_string();
    let _ = conn.execute(
        "DELETE FROM undo_operation_chunks \
         WHERE operation_id IN ( \
           SELECT id FROM undo_operations \
           WHERE created_at < ?1 \
              OR id NOT IN (SELECT id FROM undo_operations ORDER BY id DESC LIMIT ?2) \
         )",
        params![&cutoff, UNDO_RETENTION_MAX_ROWS],
    );
    let _ = conn.execute(
        "DELETE FROM undo_operations \
         WHERE created_at < ?1 \
            OR id NOT IN (SELECT id FROM undo_operations ORDER BY id DESC LIMIT ?2)",
        params![&cutoff, UNDO_RETENTION_MAX_ROWS],
    );
}

pub fn record_undo(conn: &Connection, kind: &str, label: &str, changes: &[Value]) -> Option<i64> {
    if changes.is_empty() {
        return None;
    }
    let head_len = changes.len().min(UNDO_CHUNK_SIZE);
    let payload = json!({ "version": 1, "changes": &changes[..head_len] }).to_string();
    let op_id = conn
        .execute(
            "INSERT INTO undo_operations(kind, label, created_at, status, payload_json, applied_by) VALUES (?1, ?2, ?3, 'available', ?4, 'user')",
            params![kind, label, now_iso(), payload],
        )
        .ok()
        .map(|_| conn.last_insert_rowid())?;
    for chunk in changes[head_len..].chunks(UNDO_CHUNK_SIZE) {
        let chunk_payload = json!({ "version": 1, "changes": chunk }).to_string();
        if conn
            .execute(
                "INSERT INTO undo_operation_chunks(operation_id, payload_json) VALUES (?1, ?2)",
                params![op_id, chunk_payload],
            )
            .is_err()
        {
            let _ = conn.execute("DELETE FROM undo_operations WHERE id = ?1", params![op_id]);
            return None;
        }
    }
    prune_undo_operations(conn);
    Some(op_id)
}

pub fn row_to_json(row: &Row<'_>, col_names: &[String]) -> rusqlite::Result<Value> {
    let mut map = Map::new();
    for (i, name) in col_names.iter().enumerate() {
        let val = match row.get_ref(i)? {
            rusqlite::types::ValueRef::Null => Value::Null,
            rusqlite::types::ValueRef::Integer(n) => json!(n),
            rusqlite::types::ValueRef::Real(f) => json!(f),
            rusqlite::types::ValueRef::Text(b) => json!(String::from_utf8_lossy(b).into_owned()),
            rusqlite::types::ValueRef::Blob(b) => json!(hex::encode(b)),
        };
        map.insert(name.clone(), val);
    }
    Ok(Value::Object(map))
}

pub fn col_names_of(stmt: &rusqlite::Statement<'_>) -> Vec<String> {
    stmt.column_names().map(|s| s.to_string()).collect()
}

pub fn get_setting(conn: &Connection, key: &str) -> Option<String> {
    conn.query_row("SELECT value FROM settings WHERE key = ?1", [key], |r| r.get::<_, String>(0))
        .optional()
        .ok()
        .flatten()
        .map(|v| av_core::secret::unprotect_setting_value(key, &v))
}

pub fn set_setting(conn: &Connection, key: &str, value: &str) -> rusqlite::Result<()> {
    let stored = av_core::secret::protect_setting_value(key, value);
    conn.execute(
        "INSERT INTO settings(key, value) VALUES (?1, ?2) ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        params![key, stored],
    )?;
    Ok(())
}

// ---------- ItemQuery ----------

#[derive(Debug, Clone, Default)]
pub struct ItemQuery {
    pub q: Option<String>,
    pub avatar_ids: Vec<i64>,
    pub avatar_match: String,
    pub include_universal: bool,
    pub universal_only: bool,
    pub owned_only: bool,
    pub site: Option<String>,
    pub status: Option<String>,
    pub include_trashed: bool,
    pub tag: Option<String>,
    pub container: Option<String>,
    pub imported: Option<bool>,
    pub collection_id: Option<i64>,
    pub category_ids: Vec<String>,
    pub category_match: String,
    pub uncategorized: bool,
    pub pending_category: bool,
    pub tag_names: Vec<String>,
    pub tag_match: String,
    pub composition: Option<String>,
    pub component: Option<String>,
    pub favorite_only: bool,
    pub sort: Option<String>,
    pub search_debug: bool,
    pub limit: i64,
    pub offset: i64,
}

pub fn parse_item_query(raw: &HashMap<String, String>) -> ItemQuery {
    let avatar_ids = raw
        .get("avatar")
        .map(|s| {
            s.split(',')
                .filter_map(|p| p.trim().parse::<i64>().ok())
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    let imported = match raw.get("imported").map(|s| s.as_str()) {
        Some("1") | Some("true") => Some(true),
        Some("0") | Some("false") => Some(false),
        _ => None,
    };
    let collection_id = raw
        .get("collection")
        .and_then(|s| s.trim().parse::<i64>().ok())
        .filter(|n| *n > 0);
    let sort = match raw.get("sort").map(|s| s.as_str()) {
        Some("title") => Some("title".to_string()),
        Some("size") => Some("size".to_string()),
        Some("updated") => Some("updated".to_string()),
        Some("relevance") => Some("relevance".to_string()),
        _ => None,
    };
    let limit = to_i64_str(raw.get("limit").map(|s| s.as_str()), 60).clamp(1, 500);
    let offset = to_i64_str(raw.get("offset").map(|s| s.as_str()), 0).max(0);
    ItemQuery {
        q: raw.get("q").cloned().filter(|s| !s.is_empty()),
        avatar_ids,
        avatar_match: if raw.get("avatarMatch").map(|s| s.as_str()) == Some("all") {
            "all".into()
        } else {
            "any".into()
        },
        include_universal: is_true_str(raw.get("includeUniversal").map(|s| s.as_str())),
        universal_only: is_true_str(raw.get("universalOnly").map(|s| s.as_str())),
        owned_only: is_true_str(raw.get("ownedOnly").map(|s| s.as_str())),
        site: raw.get("site").cloned().filter(|s| !s.is_empty()),
        status: raw.get("status").cloned().filter(|s| !s.is_empty()),
        include_trashed: false,
        tag: raw.get("tag").cloned().filter(|s| !s.is_empty()),
        container: raw.get("container").cloned().filter(|s| !s.is_empty()),
        imported,
        collection_id,
        category_ids: csv_param(raw, "catIds"),
        category_match: if raw.get("catMatch").map(|s| s.as_str()) == Some("all") {
            "all".into()
        } else {
            "any".into()
        },
        uncategorized: is_true_str(raw.get("uncategorized").map(|s| s.as_str())),
        pending_category: is_true_str(raw.get("pendingCategory").map(|s| s.as_str())),
        tag_names: csv_param(raw, "tags"),
        tag_match: if raw.get("tagsMatch").map(|s| s.as_str()) == Some("all") {
            "all".into()
        } else {
            "any".into()
        },
        composition: raw.get("composition").cloned().filter(|s| !s.is_empty()),
        component: raw.get("component").cloned().filter(|s| !s.is_empty()),
        favorite_only: is_true_str(raw.get("favoriteOnly").map(|s| s.as_str())),
        sort,
        search_debug: is_true_str(raw.get("debug").map(|s| s.as_str())),
        limit,
        offset,
    }
}

// ---------- Categories helpers ----------

#[derive(Debug, Clone)]
pub struct CatDef {
    pub id: String,
    pub name: String,
    pub parent_id: Option<String>,
    pub sort: i64,
    pub enabled: bool,
    pub builtin: bool,
}

pub fn category_defs(conn: &Connection) -> Vec<CatDef> {
    let Ok(mut stmt) =
        conn.prepare("SELECT id, name, parent_id, sort, enabled, builtin FROM categories ORDER BY sort, id")
    else {
        return Vec::new();
    };
    stmt.query_map([], |r| {
        Ok(CatDef {
            id: r.get(0)?,
            name: r.get(1)?,
            parent_id: r.get(2)?,
            sort: r.get::<_, Option<i64>>(3)?.unwrap_or(0),
            enabled: r.get::<_, i64>(4)? != 0,
            builtin: r.get::<_, i64>(5)? != 0,
        })
    })
    .ok()
    .map(|it| it.filter_map(|r| r.ok()).collect())
    .unwrap_or_default()
}

fn parse_json_array_or_null(s: Option<&str>) -> Value {
    s.and_then(|raw| serde_json::from_str::<Value>(raw).ok())
        .filter(|v| v.is_array())
        .unwrap_or(Value::Null)
}

pub fn category_assignment(defs: &[CatDef], row: &Value) -> Value {
    let Some(id) = row.get("cat_id").and_then(|v| v.as_str()) else {
        return Value::Null;
    };
    if id.is_empty() || id == UNCATEGORIZED_ID {
        return Value::Null;
    }
    let cat = defs.iter().find(|d| d.id == id);
    let sub_id_raw = row.get("cat_sub_id").and_then(|v| v.as_str());
    let sub = sub_id_raw.and_then(|sid| defs.iter().find(|d| d.id == sid));
    json!({
        "categoryId": id,
        "categoryName": cat.map(|c| c.name.as_str()).unwrap_or(id),
        "subCategoryId": sub.map(|s| s.id.as_str()),
        "subCategoryName": sub.map(|s| s.name.as_str()).or(sub_id_raw),
        "source": row.get("cat_source").cloned().unwrap_or(Value::Null),
        "confidence": row.get("cat_confidence").cloned().unwrap_or(Value::Null),
        "evidence": parse_json_array_or_null(row.get("cat_evidence").and_then(|v| v.as_str())),
        "reason": row.get("cat_reason").cloned().unwrap_or(Value::Null),
        "assignedAt": row.get("cat_assigned_at").cloned().unwrap_or(Value::Null),
    })
}

pub fn category_suggestion(defs: &[CatDef], row: &Value) -> Value {
    let Some(id) = row.get("cat_suggest_id").and_then(|v| v.as_str()) else {
        return Value::Null;
    };
    if id.is_empty() {
        return Value::Null;
    }
    let cat = defs.iter().find(|d| d.id == id);
    let sub_id_raw = row.get("cat_suggest_sub_id").and_then(|v| v.as_str());
    let sub = sub_id_raw.and_then(|sid| defs.iter().find(|d| d.id == sid));
    json!({
        "categoryId": id,
        "categoryName": cat.map(|c| c.name.as_str()).unwrap_or(id),
        "subCategoryId": sub.map(|s| s.id.as_str()),
        "subCategoryName": sub.map(|s| s.name.as_str()).or(sub_id_raw),
        "confidence": row.get("cat_suggest_confidence").and_then(|v| v.as_f64()).unwrap_or(0.0),
        "reason": row.get("cat_suggest_reason").cloned().unwrap_or(Value::Null),
        "evidence": parse_json_array_or_null(row.get("cat_suggest_evidence").and_then(|v| v.as_str())),
        "suggestedAt": row.get("cat_suggest_at").cloned().unwrap_or(Value::Null),
    })
}

pub fn category_stats(conn: &Connection) -> Value {
    let defs = category_defs(conn);
    let mut direct_top: HashMap<String, (i64, i64, i64)> = HashMap::new();
    let mut direct_sub: HashMap<String, (i64, i64, i64)> = HashMap::new();
    if let Ok(mut stmt) = conn.prepare(
        "SELECT i.cat_id AS top, i.cat_sub_id AS sub, COUNT(*) AS c, \
         SUM(CASE WHEN EXISTS(SELECT 1 FROM item_avatars ia JOIN avatars av ON av.id=ia.avatar_id WHERE ia.item_id=i.id AND av.owned=1) THEN 1 ELSE 0 END) AS owned, \
         SUM(CASE WHEN i.favorite=1 THEN 1 ELSE 0 END) AS fav \
         FROM items i WHERE i.status<>'trashed' AND i.cat_id IS NOT NULL GROUP BY i.cat_id, i.cat_sub_id",
    ) {
        if let Ok(rows) = stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, Option<String>>(1)?,
                r.get::<_, i64>(2)?,
                r.get::<_, Option<i64>>(3)?.unwrap_or(0),
                r.get::<_, Option<i64>>(4)?.unwrap_or(0),
            ))
        }) {
            for (top, sub, c, owned, fav) in rows.flatten() {
                let e = direct_top.entry(top).or_insert((0, 0, 0));
                e.0 += c;
                e.1 += owned;
                e.2 += fav;
                if let Some(s) = sub {
                    let se = direct_sub.entry(s).or_insert((0, 0, 0));
                    se.0 += c;
                    se.1 += owned;
                    se.2 += fav;
                }
            }
        }
    }
    let q_one = |sql: &str| -> i64 { conn.query_row(sql, [], |r| r.get(0)).unwrap_or(0) };
    let uncategorized = q_one(
        "SELECT COUNT(*) FROM items WHERE status<>'trashed' AND (cat_id IS NULL OR cat_id = 'uncategorized')",
    );
    let counts: Vec<Value> = defs
        .iter()
        .map(|d| {
            let direct = if d.parent_id.is_none() {
                direct_top.get(&d.id)
            } else {
                direct_sub.get(&d.id)
            };
            let c = if d.id == UNCATEGORIZED_ID {
                uncategorized
            } else {
                direct.map(|x| x.0).unwrap_or(0)
            };
            json!({
                "id": d.id,
                "name": d.name,
                "parentId": d.parent_id,
                "count": c,
                "topCount": c,
                "owned": direct.map(|x| x.1).unwrap_or(0),
                "favorite": direct.map(|x| x.2).unwrap_or(0),
            })
        })
        .collect();
    json!({
        "counts": counts,
        "uncategorized": uncategorized,
        "pending": q_one("SELECT COUNT(*) FROM items WHERE status<>'trashed' AND cat_suggest_id IS NOT NULL"),
        "total": q_one("SELECT COUNT(*) FROM items WHERE status<>'trashed'"),
        "missingFiles": q_one("SELECT COUNT(DISTINCT a.item_id) FROM assets a JOIN items i ON i.id=a.item_id WHERE a.status='missing' AND i.status<>'trashed'"),
    })
}

pub fn list_categories_tree(conn: &Connection) -> Vec<Value> {
    let defs = category_defs(conn);
    let stats = category_stats(conn);
    let mut counts: HashMap<String, i64> = HashMap::new();
    if let Some(arr) = stats.get("counts").and_then(|v| v.as_array()) {
        for c in arr {
            if let (Some(id), Some(n)) = (
                c.get("id").and_then(|v| v.as_str()),
                c.get("count").and_then(|v| v.as_i64()),
            ) {
                counts.insert(id.to_string(), n);
            }
        }
    }
    fn build(defs: &[CatDef], counts: &HashMap<String, i64>, parent_id: Option<&str>) -> Vec<Value> {
        let mut items: Vec<&CatDef> = defs
            .iter()
            .filter(|d| d.parent_id.as_deref() == parent_id)
            .collect();
        items.sort_by(|a, b| a.sort.cmp(&b.sort).then_with(|| a.id.cmp(&b.id)));
        items
            .into_iter()
            .map(|d| {
                let mut obj = json!({
                    "id": d.id,
                    "name": d.name,
                    "parentId": d.parent_id,
                    "sort": d.sort,
                    "enabled": d.enabled,
                    "builtin": d.builtin,
                    "itemCount": counts.get(&d.id).copied().unwrap_or(0),
                });
                if d.parent_id.is_none() {
                    obj["children"] = Value::Array(build(defs, counts, Some(&d.id)));
                }
                obj
            })
            .collect()
    }
    let mut tree = build(&defs, &counts, None);
    let known: HashSet<&str> = defs.iter().map(|d| d.id.as_str()).collect();
    for (id, c) in &counts {
        if !known.contains(id.as_str()) {
            tree.push(json!({
                "id": id,
                "name": id,
                "parentId": Value::Null,
                "sort": 9999,
                "enabled": false,
                "builtin": false,
                "itemCount": c,
                "children": [],
            }));
        }
    }
    tree
}

pub fn set_item_category_db(
    conn: &Connection,
    item_id: i64,
    category_id: Option<&str>,
    sub_category_id: Option<&str>,
    source: &str,
    confidence: Option<f64>,
    reason: Option<&str>,
    evidence: Option<&str>,
) -> Result<Value, AppError> {
    let defs = category_defs(conn);
    let mut cat_id = category_id.map(|s| s.to_string()).filter(|s| !s.is_empty());
    let mut sub_id = sub_category_id.map(|s| s.to_string()).filter(|s| !s.is_empty());
    if let Some(ref cid) = cat_id.clone() {
        let Some(cat) = defs.iter().find(|d| d.id == *cid) else {
            return Err(AppError::invalid(format!("分类不存在: {cid}")));
        };
        if let Some(ref pid) = cat.parent_id {
            sub_id = Some(cat.id.clone());
            cat_id = Some(pid.clone());
        }
        if let Some(ref sid) = sub_id {
            let valid = defs
                .iter()
                .any(|d| d.id == *sid && d.parent_id.as_deref() == cat_id.as_deref());
            if !valid {
                sub_id = None;
            }
        }
    } else {
        sub_id = None;
    }
    let before: Option<Value> = conn
        .query_row(
            "SELECT cat_id, cat_sub_id, cat_source FROM items WHERE id = ?1",
            [item_id],
            |r| {
                Ok(json!({
                    "cat_id": r.get::<_, Option<String>>(0)?,
                    "cat_sub_id": r.get::<_, Option<String>>(1)?,
                    "cat_source": r.get::<_, Option<String>>(2)?,
                }))
            },
        )
        .optional()
        .map_err(|e| AppError::internal(e.to_string()))?;
    let t = now_iso();
    let src_val = if cat_id.is_some() { Some(source) } else { None };
    let conf_val = if cat_id.is_some() {
        confidence.or(if source == "manual" { Some(1.0) } else { None })
    } else {
        None
    };
    let assigned_at = if cat_id.is_some() { Some(t.as_str()) } else { None };
    conn.execute(
        "UPDATE items SET cat_id=?1, cat_sub_id=?2, cat_source=?3, cat_confidence=?4, cat_reason=?5, cat_evidence=?6, cat_assigned_at=?7, \
         cat_suggest_id=NULL, cat_suggest_sub_id=NULL, cat_suggest_confidence=NULL, cat_suggest_reason=NULL, cat_suggest_evidence=NULL, cat_suggest_at=NULL, \
         updated_at=?8 WHERE id=?9",
        params![
            cat_id,
            sub_id,
            src_val,
            conf_val,
            if cat_id.is_some() { reason } else { None },
            if cat_id.is_some() { evidence } else { None },
            assigned_at,
            t,
            item_id
        ],
    )
    .map_err(|e| AppError::internal(e.to_string()))?;
    log_audit(
        conn,
        "item.category",
        "item",
        Some(&item_id.to_string()),
        before,
        Some(json!({ "catId": cat_id, "subId": sub_id, "source": source })),
    );
    if cat_id.is_some() {
        auto_promote_ready_inbox_items(conn, Some(item_id));
    }
    mark_search_dirty(conn, item_id);
    item_row_json(conn, item_id)?.ok_or_else(|| AppError::not_found("条目不存在"))
}

/// Automatically promote `inbox` items to `active` once all core metadata is present:
/// primary category, universal flag or at least one non-excluded compatible avatar, cover/gallery image,
/// source URL (or `source_gone = 1`), and at least one present local asset with no missing assets.
pub fn auto_promote_ready_inbox_items(conn: &Connection, item_id: Option<i64>) -> usize {
    let ts = now_iso();
    let res = match item_id {
        Some(id) => conn.execute(
            "UPDATE items \
             SET status = 'active', updated_at = ?1 \
             WHERE id = ?2 \
               AND status = 'inbox' \
               AND TRIM(COALESCE(cat_id, '')) <> '' \
               AND (TRIM(COALESCE(source_url, '')) <> '' OR source_gone = 1) \
               AND (items.is_universal = 1 OR EXISTS (SELECT 1 FROM item_avatars ia WHERE ia.item_id = items.id AND ia.match <> 'exclude')) \
               AND EXISTS (SELECT 1 FROM item_images im WHERE im.item_id = items.id) \
               AND EXISTS (SELECT 1 FROM assets a WHERE a.item_id = items.id AND a.status = 'present') \
               AND NOT EXISTS (SELECT 1 FROM assets a WHERE a.item_id = items.id AND a.status = 'missing')",
            params![ts, id],
        ),
        None => conn.execute(
            "UPDATE items \
             SET status = 'active', updated_at = ?1 \
             WHERE status = 'inbox' \
               AND TRIM(COALESCE(cat_id, '')) <> '' \
               AND (TRIM(COALESCE(source_url, '')) <> '' OR source_gone = 1) \
               AND (items.is_universal = 1 OR EXISTS (SELECT 1 FROM item_avatars ia WHERE ia.item_id = items.id AND ia.match <> 'exclude')) \
               AND EXISTS (SELECT 1 FROM item_images im WHERE im.item_id = items.id) \
               AND EXISTS (SELECT 1 FROM assets a WHERE a.item_id = items.id AND a.status = 'present') \
               AND NOT EXISTS (SELECT 1 FROM assets a WHERE a.item_id = items.id AND a.status = 'missing')",
            params![ts],
        ),
    };
    res.unwrap_or(0)
}

// ---------- Tags helpers ----------

pub fn split_facet_key(raw: &str) -> Option<(String, String)> {
    let idx = raw.find(':')?;
    let ns = raw[..idx].trim();
    let name = raw[idx + 1..].trim();
    if ns.is_empty() || name.is_empty() {
        return None;
    }
    if matches!(ns, "color" | "style" | "composition" | "contents" | "feature" | "meta") {
        Some((ns.to_string(), name.to_string()))
    } else {
        None
    }
}

pub fn ensure_tag(conn: &Connection, name: &str, namespace: Option<&str>) -> rusqlite::Result<i64> {
    if let Some(id) = conn
        .query_row(
            "SELECT id FROM tags WHERE IFNULL(namespace,'') = IFNULL(?1,'') AND name = ?2",
            params![namespace, name],
            |r| r.get::<_, i64>(0),
        )
        .optional()?
    {
        return Ok(id);
    }
    conn.execute(
        "INSERT INTO tags(name, namespace, color, sort) VALUES (?1, ?2, NULL, 0)",
        params![name, namespace],
    )?;
    Ok(conn.last_insert_rowid())
}

pub fn sync_items_fts(conn: &Connection, item_id: i64) {
    let row: Option<(String, String, String, String, String, String, String)> = conn
        .query_row(
            "SELECT COALESCE(title,''), COALESCE(title_zh,''), COALESCE(shop_name,''), COALESCE(author,''), COALESCE(description,''), COALESCE(description_zh,''), COALESCE(notes,'') FROM items WHERE id=?1",
            [item_id],
            |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                    r.get(6)?,
                ))
            },
        )
        .optional()
        .ok()
        .flatten();
    let Some((title, title_zh, shop, author, desc, desc_zh, notes)) = row else {
        return;
    };
    let full_title = if title_zh.trim().is_empty() {
        title
    } else {
        format!("{title}\n{title_zh}")
    };
    let full_desc = if desc_zh.trim().is_empty() {
        desc
    } else {
        format!("{desc}\n{desc_zh}")
    };
    let tags = item_tags_for(conn, &[item_id])
        .remove(&item_id)
        .unwrap_or_default()
        .join(" ");
    let _ = conn.execute("DELETE FROM items_fts WHERE rowid = ?1", [item_id]);
    let _ = conn.execute(
        "INSERT INTO items_fts(rowid, title, shop_name, author, description, notes, tags_text) VALUES (?1,?2,?3,?4,?5,?6,?7)",
        params![item_id, full_title, shop, author, full_desc, notes, tags],
    );
}

pub fn mark_search_dirty(conn: &Connection, item_id: i64) {
    let _ = conn.execute(
        "INSERT INTO search_dirty(item_id, refresh_only, failures, error) VALUES (?1, 0, 0, NULL) \
         ON CONFLICT(item_id) DO UPDATE SET failures = 0, error = NULL",
        [item_id],
    );
}

pub fn attach_tags(conn: &Connection, item_id: i64, names: &[String], source: &str) -> rusqlite::Result<()> {
    for raw in names {
        let key = raw.trim();
        if key.is_empty() {
            continue;
        }
        let tag_id = if source == "manual" {
            if let Some((ns, nm)) = split_facet_key(key) {
                ensure_tag(conn, &nm, Some(&ns))?
            } else {
                ensure_tag(conn, key, None)?
            }
        } else {
            ensure_tag(conn, key, None)?
        };
        conn.execute(
            "INSERT OR IGNORE INTO item_tags(item_id, tag_id, source) VALUES (?1, ?2, ?3)",
            params![item_id, tag_id, source],
        )?;
    }
    sync_items_fts(conn, item_id);
    mark_search_dirty(conn, item_id);
    Ok(())
}

pub fn set_item_tags(conn: &Connection, item_id: i64, names: &[String], source: &str) -> rusqlite::Result<()> {
    let mut existing: HashMap<String, (i64, String)> = HashMap::new();
    {
        let mut stmt = conn.prepare(
            "SELECT t.id, t.name, t.namespace, it.source FROM item_tags it JOIN tags t ON t.id=it.tag_id WHERE it.item_id=?1",
        )?;
        let rows = stmt.query_map([item_id], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, Option<String>>(2)?,
                r.get::<_, String>(3)?,
            ))
        })?;
        for r in rows.flatten() {
            let k = match r.2 {
                Some(ns) if !ns.is_empty() => format!("{ns}:{}", r.1),
                _ => r.1,
            };
            existing.insert(k, (r.0, r.3));
        }
    }
    conn.execute("DELETE FROM item_tags WHERE item_id = ?1", [item_id])?;
    for raw in names {
        let key = raw.trim();
        if key.is_empty() {
            continue;
        }
        let (tag_id, src) = if let Some((tid, old_src)) = existing.get(key) {
            (*tid, old_src.as_str())
        } else if source == "manual" {
            if let Some((ns, nm)) = split_facet_key(key) {
                (ensure_tag(conn, &nm, Some(&ns))?, source)
            } else {
                (ensure_tag(conn, key, None)?, source)
            }
        } else {
            (ensure_tag(conn, key, None)?, source)
        };
        conn.execute(
            "INSERT OR IGNORE INTO item_tags(item_id, tag_id, source) VALUES (?1, ?2, ?3)",
            params![item_id, tag_id, src],
        )?;
    }
    sync_items_fts(conn, item_id);
    mark_search_dirty(conn, item_id);
    Ok(())
}

// ---------- Search / Items query builder ----------

pub fn escape_like(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for c in input.chars() {
        if matches!(c, '\\' | '%' | '_') {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

pub fn fts_phrase(input: &str) -> String {
    format!("\"{}\"", input.replace('"', "\"\""))
}

pub fn load_custom_synonyms(conn: &Connection) -> Vec<Vec<String>> {
    let raw: String = conn
        .query_row(
            "SELECT value FROM settings WHERE key = 'search_synonyms_custom'",
            [],
            |r| r.get(0),
        )
        .ok()
        .unwrap_or_default();
    av_core::synonyms::parse_custom_synonyms(&raw)
}

pub fn load_translate_config(conn: &Connection) -> av_core::translate::TranslateConfig {
    let get_s = |k: &str| -> String {
        get_setting(conn, k).unwrap_or_default().trim().to_string()
    };
    let provider = match get_s("translate_provider").to_ascii_lowercase().as_str() {
        "openai" => "openai".to_string(),
        _ => "google".to_string(),
    };
    let mut api_base = get_s("translate_api_base");
    let mut api_key = get_s("translate_api_key");
    let mut model = get_s("translate_model");
    if provider == "openai" && api_base.is_empty() {
        let agent_base = get_s("agent_api_base");
        if !agent_base.is_empty() {
            api_base = agent_base;
            if api_key.is_empty() {
                api_key = get_s("agent_api_key");
            }
            if model.is_empty() {
                model = get_s("agent_model");
            }
        }
    }
    let raw_target = get_s("translate_target_lang");
    let target_lang = if raw_target.is_empty() || raw_target.eq_ignore_ascii_case("auto") {
        match get_s("ui_locale").as_str() {
            "en-US" => "en".to_string(),
            "ja-JP" => "ja".to_string(),
            _ => "zh-CN".to_string(),
        }
    } else {
        av_core::translate::normalize_target_lang(&raw_target).to_string()
    };
    av_core::translate::TranslateConfig {
        provider,
        api_base,
        api_key,
        model,
        target_lang,
    }
}

pub fn is_auto_translate_enabled(conn: &Connection) -> bool {
    let val: Option<String> = conn
        .query_row(
            "SELECT value FROM settings WHERE key = 'translate_enabled'",
            [],
            |r| r.get(0),
        )
        .ok();
    !matches!(val.as_deref().map(str::trim), Some("0") | Some("false"))
}

pub fn translate_stats(conn: &Connection) -> Value {
    let total: i64 = conn
        .query_row("SELECT COUNT(*) FROM items WHERE status <> 'trashed'", [], |r| r.get(0))
        .unwrap_or(0);
    let translated_titles: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM items WHERE status <> 'trashed' AND title_zh IS NOT NULL AND TRIM(title_zh) <> ''",
            [],
            |r| r.get(0),
        )
        .unwrap_or(0);
    json!({
        "total": total,
        "translatedTitles": translated_titles,
        "untranslatedTitles": (total - translated_titles).max(0),
    })
}

fn append_free_text_variant_clauses(
    v: &str,
    is_primary: bool,
    ors: &mut Vec<String>,
    pv: &mut Vec<SqlVal>,
) {
    let norm = normalize_search(v);
    let like = format!("%{}%", escape_like(v));
    ors.push("i.title LIKE ? ESCAPE '\\'".to_string());
    pv.push(SqlVal::Text(like.clone()));
    ors.push("COALESCE(i.title_ja,'') LIKE ? ESCAPE '\\'".to_string());
    pv.push(SqlVal::Text(like.clone()));
    ors.push("COALESCE(i.title_zh,'') LIKE ? ESCAPE '\\'".to_string());
    pv.push(SqlVal::Text(like.clone()));
    if is_primary {
        ors.push("COALESCE(i.shop_name,'') LIKE ? ESCAPE '\\'".to_string());
        pv.push(SqlVal::Text(like.clone()));
        ors.push("COALESCE(i.author,'') LIKE ? ESCAPE '\\'".to_string());
        pv.push(SqlVal::Text(like.clone()));
    }
    ors.push("COALESCE(i.description,'') LIKE ? ESCAPE '\\'".to_string());
    pv.push(SqlVal::Text(like.clone()));
    ors.push("COALESCE(i.description_zh,'') LIKE ? ESCAPE '\\'".to_string());
    pv.push(SqlVal::Text(like.clone()));
    ors.push("COALESCE(i.notes,'') LIKE ? ESCAPE '\\'".to_string());
    pv.push(SqlVal::Text(like.clone()));
    ors.push("EXISTS (SELECT 1 FROM item_tags it JOIN tags t ON t.id=it.tag_id WHERE it.item_id=i.id AND t.name LIKE ? ESCAPE '\\')".to_string());
    pv.push(SqlVal::Text(like.clone()));
    ors.push("EXISTS (SELECT 1 FROM categories c WHERE (c.id = i.cat_id OR c.id = i.cat_sub_id) AND c.name LIKE ? ESCAPE '\\')".to_string());
    pv.push(SqlVal::Text(like.clone()));
    ors.push("EXISTS (SELECT 1 FROM item_avatars ia JOIN avatars av ON av.id=ia.avatar_id WHERE ia.item_id=i.id AND ia.match<>'exclude' AND (av.name LIKE ? ESCAPE '\\' OR EXISTS (SELECT 1 FROM avatar_aliases al WHERE al.avatar_id=av.id AND al.alias LIKE ? ESCAPE '\\')))".to_string());
    pv.push(SqlVal::Text(like.clone()));
    pv.push(SqlVal::Text(like.clone()));
    if is_primary {
        ors.push("EXISTS (SELECT 1 FROM assets a WHERE a.item_id=i.id AND a.status<>'trashed' AND a.path LIKE ? ESCAPE '\\')".to_string());
        pv.push(SqlVal::Text(like));
    }
    if norm.chars().count() >= 3 {
        ors.push("i.id IN (SELECT rowid FROM search_text_fts WHERE search_text_fts MATCH ?)".to_string());
        pv.push(SqlVal::Text(fts_phrase(&norm)));
        if is_primary {
            ors.push("i.id IN (SELECT rowid FROM items_fts WHERE items_fts MATCH ?)".to_string());
            pv.push(SqlVal::Text(fts_phrase(v)));
            let typos = typo_keys(&norm);
            if !typos.is_empty() {
                ors.push("i.id IN (SELECT rowid FROM search_terms_fts WHERE search_terms_fts MATCH ?)".to_string());
                pv.push(SqlVal::Text(format!("typos : ({})", typos.join(" OR "))));
            }
        }
    } else if !norm.is_empty() {
        let st = search_token(&norm);
        ors.push("i.id IN (SELECT rowid FROM search_terms_fts WHERE search_terms_fts MATCH ?)".to_string());
        pv.push(SqlVal::Text(st));
    }
}

pub fn build_search_clause(
    raw_q: &str,
    custom_synonyms: &[Vec<String>],
) -> Option<(String, Vec<SqlVal>, Vec<Value>)> {
    let trimmed = raw_q.trim();
    if trimmed.is_empty() {
        return None;
    }
    // Check for pure numeric Booth ID
    if trimmed.chars().all(|c| c.is_ascii_digit()) && trimmed.len() >= 5 {
        return Some((
            "((i.source_site='booth' AND i.source_item_id=?) OR i.title LIKE ? ESCAPE '\\')".to_string(),
            vec![
                SqlVal::Text(trimmed.to_string()),
                SqlVal::Text(format!("%{}%", escape_like(trimmed))),
            ],
            Vec::new(),
        ));
    }
    let mut clauses = Vec::new();
    let mut vals: Vec<SqlVal> = Vec::new();
    let mut expanded_meta: Vec<Value> = Vec::new();
    for tok in trimmed.split_whitespace() {
        if let Some((k, v)) = tok.split_once(':') {
            let val = v.trim_matches('"');
            if val.is_empty() {
                continue;
            }
            let (exclude, field) = if let Some(rest) = k.strip_prefix('-') {
                (true, rest.to_lowercase())
            } else {
                (false, k.to_lowercase())
            };
            let (mut sql, mut p) = match field.as_str() {
                "site" => ("i.source_site = ?".to_string(), vec![SqlVal::Text(val.to_string())]),
                "status" => ("i.status = ?".to_string(), vec![SqlVal::Text(val.to_string())]),
                "id" => (
                    "(i.source_site='booth' AND i.source_item_id = ?)".to_string(),
                    vec![SqlVal::Text(val.to_string())],
                ),
                "author" => {
                    let like = format!("%{}%", escape_like(val));
                    (
                        "(i.author LIKE ? ESCAPE '\\' OR i.shop_name LIKE ? ESCAPE '\\')".to_string(),
                        vec![SqlVal::Text(like.clone()), SqlVal::Text(like)],
                    )
                }
                "tag" | "color" | "style" => (
                    "EXISTS (SELECT 1 FROM item_tags it JOIN tags t ON t.id=it.tag_id WHERE it.item_id=i.id AND t.name COLLATE NOCASE = ?)".to_string(),
                    vec![SqlVal::Text(val.to_string())],
                ),
                "type" => (
                    "(i.cat_id = ? OR i.cat_sub_id = ?)".to_string(),
                    vec![SqlVal::Text(val.to_string()), SqlVal::Text(val.to_string())],
                ),
                "avatar" => {
                    let variants = av_core::synonyms::expand_query_term(val, custom_synonyms);
                    if variants.len() > 1 {
                        expanded_meta.push(json!({
                            "term": val,
                            "synonyms": variants[1..].to_vec(),
                        }));
                    }
                    let mut av_ors = Vec::new();
                    let mut av_pv = Vec::new();
                    for vv in &variants {
                        let nk = normalize_search(vv);
                        let nkey = norm_key(vv);
                        av_ors.push("(lower(av.name)=? OR av.name_norm=? OR EXISTS(SELECT 1 FROM avatar_aliases al WHERE al.avatar_id=av.id AND (lower(al.alias)=? OR al.alias_norm=?)))".to_string());
                        av_pv.push(SqlVal::Text(nk.clone()));
                        av_pv.push(SqlVal::Text(nkey.clone()));
                        av_pv.push(SqlVal::Text(nk));
                        av_pv.push(SqlVal::Text(nkey));
                    }
                    (
                        format!(
                            "EXISTS (SELECT 1 FROM item_avatars ia JOIN avatars av ON av.id=ia.avatar_id WHERE ia.item_id=i.id AND ia.match<>'exclude' AND ({}))",
                            av_ors.join(" OR ")
                        ),
                        av_pv,
                    )
                }
                "is" => match val.to_lowercase().as_str() {
                    "favorite" => ("i.favorite = 1".to_string(), vec![]),
                    "imported" => ("EXISTS (SELECT 1 FROM project_imports pi WHERE pi.item_id=i.id)".to_string(), vec![]),
                    "missing" => ("EXISTS (SELECT 1 FROM assets a WHERE a.item_id=i.id AND a.status='missing')".to_string(), vec![]),
                    "available" => ("EXISTS (SELECT 1 FROM assets a WHERE a.item_id=i.id AND a.status='present')".to_string(), vec![]),
                    _ => continue,
                },
                "has" => match val.to_lowercase().as_str() {
                    "update" => ("EXISTS (SELECT 1 FROM updates u WHERE u.item_id=i.id AND u.applied=0)".to_string(), vec![]),
                    "image" | "cover" => ("EXISTS (SELECT 1 FROM item_images im WHERE im.item_id=i.id)".to_string(), vec![]),
                    _ => continue,
                },
                "format" => {
                    let ext = val.trim_start_matches('.').to_lowercase();
                    let tok = format!("formats:{}", search_token(&ext));
                    let like = format!("%.{}", escape_like(&ext));
                    (
                        "(i.id IN (SELECT rowid FROM search_terms_fts WHERE search_terms_fts MATCH ?) OR EXISTS (SELECT 1 FROM assets a WHERE a.item_id=i.id AND a.status<>'trashed' AND lower(a.path) LIKE ? ESCAPE '\\'))".to_string(),
                        vec![SqlVal::Text(tok), SqlVal::Text(like)],
                    )
                }
                _ => {
                    // Treat as free text token
                    let clean = tok.trim_matches('"');
                    let variants = av_core::synonyms::expand_query_term(clean, custom_synonyms);
                    if variants.len() > 1 {
                        expanded_meta.push(json!({
                            "term": clean,
                            "synonyms": variants[1..].to_vec(),
                        }));
                    }
                    let mut ors = Vec::new();
                    let mut pv = Vec::new();
                    for (idx, vv) in variants.iter().enumerate() {
                        append_free_text_variant_clauses(vv, idx == 0, &mut ors, &mut pv);
                    }
                    (format!("({})", ors.join(" OR ")), pv)
                }
            };
            if exclude {
                sql = format!("NOT COALESCE(({sql}), 0)");
            }
            clauses.push(sql);
            vals.append(&mut p);
        } else {
            let clean = tok.trim_matches('"');
            if clean.is_empty() {
                continue;
            }
            let variants = av_core::synonyms::expand_query_term(clean, custom_synonyms);
            if variants.len() > 1 {
                expanded_meta.push(json!({
                    "term": clean,
                    "synonyms": variants[1..].to_vec(),
                }));
            }
            let mut ors = Vec::new();
            let mut pv = Vec::new();
            for (idx, vv) in variants.iter().enumerate() {
                append_free_text_variant_clauses(vv, idx == 0, &mut ors, &mut pv);
            }
            clauses.push(format!("({})", ors.join(" OR ")));
            vals.append(&mut pv);
        }
    }
    if clauses.is_empty() {
        None
    } else {
        Some((clauses.join(" AND "), vals, expanded_meta))
    }
}

pub fn build_where_with_meta(
    conn: &Connection,
    q: &ItemQuery,
    include_search: bool,
) -> (String, Vec<SqlVal>, Vec<Value>) {
    let mut w: Vec<String> = Vec::new();
    let mut params: Vec<SqlVal> = Vec::new();
    let mut expanded_meta: Vec<Value> = Vec::new();
    let q_requests_trashed = q
        .q
        .as_deref()
        .map(|s| s.to_lowercase().contains("status:trashed"))
        .unwrap_or(false);
    if !q.include_trashed && q.status.as_deref() != Some("trashed") && !q_requests_trashed {
        w.push("i.status <> 'trashed'".to_string());
    }
    if let Some(ref st) = q.status {
        w.push("i.status = ?".to_string());
        params.push(SqlVal::Text(st.clone()));
    }
    if let Some(ref site) = q.site {
        w.push("i.source_site = ?".to_string());
        params.push(SqlVal::Text(site.clone()));
    }
    if include_search {
        if let Some(ref rq) = q.q {
            let custom = load_custom_synonyms(conn);
            if let Some((sql, mut sp, mut exp)) = build_search_clause(rq, &custom) {
                w.push(format!("({sql})"));
                params.append(&mut sp);
                expanded_meta.append(&mut exp);
            }
        }
    }
    if let Some(ref comp) = q.component {
        w.push("(i.cat_sub_id = ? OR EXISTS (SELECT 1 FROM item_tags it JOIN tags t ON t.id=it.tag_id WHERE it.item_id=i.id AND t.namespace='contents' AND t.name = ?))".to_string());
        params.push(SqlVal::Text(comp.clone()));
        params.push(SqlVal::Text(comp.clone()));
    }
    if let Some(ref cmp) = q.composition {
        w.push("EXISTS (SELECT 1 FROM item_tags it JOIN tags t ON t.id=it.tag_id WHERE it.item_id=i.id AND t.namespace='composition' AND t.name = ?)".to_string());
        params.push(SqlVal::Text(cmp.clone()));
    }
    if let Some(ref tag) = q.tag {
        w.push("EXISTS (SELECT 1 FROM item_tags it JOIN tags t ON t.id=it.tag_id WHERE it.item_id=i.id AND t.name = ?)".to_string());
        params.push(SqlVal::Text(tag.clone()));
    }
    if let Some(ref container) = q.container {
        w.push("EXISTS (SELECT 1 FROM assets a WHERE a.item_id=i.id AND a.status<>'trashed' AND a.container = ?)".to_string());
        params.push(SqlVal::Text(container.clone()));
    }
    if q.owned_only {
        w.push("EXISTS (SELECT 1 FROM item_avatars ia JOIN avatars av ON av.id=ia.avatar_id WHERE ia.item_id=i.id AND av.owned=1)".to_string());
    }
    if let Some(cid) = q.collection_id {
        w.push("EXISTS (SELECT 1 FROM collection_items ci WHERE ci.item_id=i.id AND ci.collection_id = ?)".to_string());
        params.push(SqlVal::Integer(cid));
    }
    match q.imported {
        Some(true) => w.push("EXISTS (SELECT 1 FROM project_imports pi WHERE pi.item_id=i.id)".to_string()),
        Some(false) => w.push("NOT EXISTS (SELECT 1 FROM project_imports pi WHERE pi.item_id=i.id)".to_string()),
        None => {}
    }
    if !q.avatar_ids.is_empty() {
        let ph = vec!["?"; q.avatar_ids.len()].join(",");
        let universal = if q.include_universal {
            " OR i.is_universal = 1"
        } else {
            ""
        };
        let exclude_guard = format!(
            " AND NOT EXISTS (SELECT 1 FROM item_avatars ex WHERE ex.item_id=i.id AND ex.match='exclude' AND ex.avatar_id IN ({ph}))"
        );
        if q.avatar_match == "all" {
            w.push(format!(
                "(((SELECT COUNT(DISTINCT ia.avatar_id) FROM item_avatars ia WHERE ia.item_id=i.id AND ia.match<>'exclude' AND ia.avatar_id IN ({ph})) = {}{universal}){exclude_guard})",
                q.avatar_ids.len()
            ));
        } else {
            w.push(format!(
                "((EXISTS (SELECT 1 FROM item_avatars ia WHERE ia.item_id=i.id AND ia.match<>'exclude' AND ia.avatar_id IN ({ph})){universal}){exclude_guard})"
            ));
        }
        for id in &q.avatar_ids {
            params.push(SqlVal::Integer(*id));
        }
        for id in &q.avatar_ids {
            params.push(SqlVal::Integer(*id));
        }
    }
    if !q.category_ids.is_empty() {
        if q.category_match == "all" {
            for cid in &q.category_ids {
                w.push("(i.cat_id = ? OR i.cat_sub_id = ?)".to_string());
                params.push(SqlVal::Text(cid.clone()));
                params.push(SqlVal::Text(cid.clone()));
            }
        } else {
            let ph = vec!["?"; q.category_ids.len()].join(",");
            w.push(format!("(i.cat_id IN ({ph}) OR i.cat_sub_id IN ({ph}))"));
            for cid in &q.category_ids {
                params.push(SqlVal::Text(cid.clone()));
            }
            for cid in &q.category_ids {
                params.push(SqlVal::Text(cid.clone()));
            }
        }
    }
    if q.uncategorized {
        w.push("(i.cat_id IS NULL OR i.cat_id = 'uncategorized')".to_string());
    }
    if !q.tag_names.is_empty() {
        let ph = vec!["?"; q.tag_names.len()].join(",");
        if q.tag_match == "all" {
            w.push(format!(
                "(SELECT COUNT(DISTINCT t.name) FROM item_tags it JOIN tags t ON t.id=it.tag_id WHERE it.item_id=i.id AND t.name IN ({ph})) = {}",
                q.tag_names.len()
            ));
        } else {
            w.push(format!(
                "EXISTS (SELECT 1 FROM item_tags it JOIN tags t ON t.id=it.tag_id WHERE it.item_id=i.id AND t.name IN ({ph}))"
            ));
        }
        for tn in &q.tag_names {
            params.push(SqlVal::Text(tn.clone()));
        }
    }
    if q.universal_only {
        w.push("i.is_universal = 1".to_string());
    }
    if q.favorite_only {
        w.push("i.favorite = 1".to_string());
    }
    if q.pending_category {
        w.push("i.cat_suggest_id IS NOT NULL".to_string());
    }
    let sql = if w.is_empty() {
        String::new()
    } else {
        format!(" WHERE {}", w.join(" AND "))
    };
    (sql, params, expanded_meta)
}

pub fn build_where(conn: &Connection, q: &ItemQuery, include_search: bool) -> (String, Vec<SqlVal>) {
    let (sql, params, _) = build_where_with_meta(conn, q, include_search);
    (sql, params)
}

pub fn item_avatars_for(conn: &Connection, ids: &[i64]) -> HashMap<i64, Vec<Value>> {
    let mut map: HashMap<i64, Vec<Value>> = HashMap::new();
    if ids.is_empty() {
        return map;
    }
    let ph = vec!["?"; ids.len()].join(",");
    let sql = format!(
        "SELECT ia.item_id, av.id, av.name, ia.match FROM item_avatars ia JOIN avatars av ON av.id=ia.avatar_id WHERE ia.item_id IN ({ph}) ORDER BY av.sort, av.name"
    );
    let p: Vec<SqlVal> = ids.iter().map(|i| SqlVal::Integer(*i)).collect();
    if let Ok(mut stmt) = conn.prepare(&sql) {
        if let Ok(rows) = stmt.query_map(rusqlite::params_from_iter(p), |r| {
            Ok((
                r.get::<_, i64>(0)?,
                json!({
                    "id": r.get::<_, i64>(1)?,
                    "name": r.get::<_, String>(2)?,
                    "match": r.get::<_, String>(3)?,
                }),
            ))
        }) {
            for (item_id, v) in rows.flatten() {
                map.entry(item_id).or_default().push(v);
            }
        }
    }
    map
}

pub fn item_tags_for(conn: &Connection, ids: &[i64]) -> HashMap<i64, Vec<String>> {
    let mut map: HashMap<i64, Vec<String>> = HashMap::new();
    if ids.is_empty() {
        return map;
    }
    let ph = vec!["?"; ids.len()].join(",");
    let sql = format!(
        "SELECT it.item_id, t.name, t.namespace FROM item_tags it JOIN tags t ON t.id=it.tag_id WHERE it.item_id IN ({ph})"
    );
    let p: Vec<SqlVal> = ids.iter().map(|i| SqlVal::Integer(*i)).collect();
    if let Ok(mut stmt) = conn.prepare(&sql) {
        if let Ok(rows) = stmt.query_map(rusqlite::params_from_iter(p), |r| {
            let item_id: i64 = r.get(0)?;
            let name: String = r.get(1)?;
            let ns: Option<String> = r.get(2)?;
            let label = match ns {
                Some(n) if !n.is_empty() => format!("{n}:{name}"),
                _ => name,
            };
            Ok((item_id, label))
        }) {
            for (item_id, label) in rows.flatten() {
                map.entry(item_id).or_default().push(label);
            }
        }
    }
    map
}

pub fn to_card(defs: &[CatDef], r: &Value, avatars: Vec<Value>, tags: Vec<String>) -> Value {
    let cover_id = r
        .get("cover_image_id")
        .and_then(|v| v.as_i64())
        .or_else(|| r.get("first_image_id").and_then(|v| v.as_i64()));
    let cover_url = cover_id.map(|cid| format!("/api/media/{cid}?w=480"));
    let collections: Vec<Value> = r
        .get("collection_names")
        .and_then(|v| v.as_str())
        .map(|raw| {
            raw.split('\u{1f}')
                .filter_map(|part| {
                    let (id_s, name) = part.split_once('\u{1e}')?;
                    Some(json!({ "id": id_s.parse::<i64>().unwrap_or(0), "name": name }))
                })
                .collect()
        })
        .unwrap_or_default();
    json!({
        "id": r.get("id").cloned().unwrap_or(Value::Null),
        "title": r.get("title").cloned().unwrap_or(json!("")),
        "titleZh": r.get("title_zh").cloned().unwrap_or(Value::Null),
        "sourceSite": r.get("source_site").cloned().unwrap_or(json!("local")),
        "sourceItemId": r.get("source_item_id").cloned().unwrap_or(Value::Null),
        "sourceUrl": r.get("source_url").cloned().unwrap_or(Value::Null),
        "shopName": r.get("shop_name").cloned().unwrap_or(Value::Null),
        "status": r.get("status").cloned().unwrap_or(json!("inbox")),
        "favorite": r.get("favorite").cloned().unwrap_or(json!(0)),
        "adult": r.get("adult").cloned().unwrap_or(json!(0)),
        "isUniversal": r.get("is_universal").and_then(|v| v.as_i64()).unwrap_or(0) != 0,
        "universalSource": r.get("universal_source").cloned().unwrap_or(Value::Null),
        "coverImageId": cover_id,
        "coverUrl": cover_url,
        "imageCount": r.get("image_count").and_then(|v| v.as_i64()).unwrap_or(0),
        "assetCount": r.get("asset_count").and_then(|v| v.as_i64()).unwrap_or(0),
        "totalBytes": r.get("total_bytes").and_then(|v| v.as_i64()).unwrap_or(0),
        "avatars": avatars,
        "tags": tags,
        "compatDeclaredCount": r.get("compat_declared_count").cloned().unwrap_or(Value::Null),
        "updatedAt": r.get("updated_at").cloned().unwrap_or(Value::Null),
        "collections": collections,
        "category": category_assignment(defs, r),
        "suggestion": category_suggestion(defs, r),
    })
}

pub fn list_items_impl(conn: &Connection, q: &ItemQuery) -> Result<Value, AppError> {
    let (where_sql, params, expanded_meta) = build_where_with_meta(conn, q, true);
    let limit = q.limit.clamp(1, 500);
    let offset = q.offset.max(0);
    let order = match q.sort.as_deref() {
        Some("title") => "i.title COLLATE NOCASE ASC, i.id ASC",
        Some("size") => "total_bytes DESC, i.id DESC",
        _ => "i.updated_at DESC, i.id DESC",
    };

    let count_sql = format!("SELECT COUNT(*) FROM items i{where_sql}");
    let total: i64 = conn
        .query_row(&count_sql, rusqlite::params_from_iter(params.clone()), |r| r.get(0))
        .map_err(|e| AppError::internal(format!("list_items count: {e}")))?;

    let list_sql = format!(
        "SELECT i.*, \
         (SELECT COUNT(*) FROM item_images im WHERE im.item_id=i.id) AS image_count, \
         (SELECT id FROM item_images im2 WHERE im2.item_id=i.id ORDER BY im2.position, im2.id LIMIT 1) AS first_image_id, \
         (SELECT COUNT(*) FROM assets a WHERE a.item_id=i.id AND a.status<>'trashed') AS asset_count, \
         (SELECT COALESCE(SUM(a.size),0) FROM assets a WHERE a.item_id=i.id AND a.status<>'trashed') AS total_bytes, \
         (SELECT GROUP_CONCAT(c.id || char(30) || c.name, char(31)) FROM collection_items ci JOIN collections c ON c.id=ci.collection_id WHERE ci.item_id=i.id) AS collection_names \
         FROM items i{where_sql} ORDER BY {order} LIMIT ? OFFSET ?"
    );
    let mut query_params = params;
    query_params.push(SqlVal::Integer(limit));
    query_params.push(SqlVal::Integer(offset));

    let mut stmt = conn
        .prepare(&list_sql)
        .map_err(|e| AppError::internal(format!("list_items prepare: {e}")))?;
    let cols = col_names_of(&stmt);
    let rows: Vec<Value> = stmt
        .query_map(rusqlite::params_from_iter(query_params), |r| row_to_json(r, &cols))
        .map_err(|e| AppError::internal(format!("list_items query: {e}")))?
        .filter_map(|r| r.ok())
        .collect();

    let ids: Vec<i64> = rows
        .iter()
        .filter_map(|r| r.get("id").and_then(|v| v.as_i64()))
        .collect();
    let mut av_map = item_avatars_for(conn, &ids);
    let mut tag_map = item_tags_for(conn, &ids);
    let defs = category_defs(conn);
    let items: Vec<Value> = rows
        .iter()
        .map(|r| {
            let id = r.get("id").and_then(|v| v.as_i64()).unwrap_or(0);
            to_card(
                &defs,
                r,
                av_map.remove(&id).unwrap_or_default(),
                tag_map.remove(&id).unwrap_or_default(),
            )
        })
        .collect();

    let mut out = json!({
        "total": total,
        "items": items,
        "limit": limit,
        "offset": offset,
    });
    if let Some(ref rq) = q.q {
        if !rq.trim().is_empty() {
            out["search"] = json!({
                "filters": [],
                "intents": [],
                "expanded": expanded_meta,
            });
            out["query"] = json!(rq);
        }
    }
    Ok(out)
}

pub fn item_row_json(conn: &Connection, id: i64) -> Result<Option<Value>, AppError> {
    let mut stmt = conn
        .prepare("SELECT * FROM items WHERE id = ?1")
        .map_err(|e| AppError::internal(e.to_string()))?;
    let cols = col_names_of(&stmt);
    stmt.query_row([id], |r| row_to_json(r, &cols))
        .optional()
        .map_err(|e| AppError::internal(e.to_string()))
}

pub fn list_images(conn: &Connection, item_id: i64) -> Vec<Value> {
    let Ok(mut stmt) = conn.prepare(
        "SELECT * FROM item_images WHERE item_id = ?1 ORDER BY position, id",
    ) else {
        return Vec::new();
    };
    let cols = col_names_of(&stmt);
    stmt.query_map([item_id], |r| row_to_json(r, &cols))
        .ok()
        .map(|it| it.filter_map(|r| r.ok()).collect())
        .unwrap_or_default()
}

pub fn list_assets(conn: &Connection, item_id: i64) -> Vec<Value> {
    let Ok(mut stmt) = conn.prepare("SELECT * FROM assets WHERE item_id = ?1 AND status <> 'trashed' ORDER BY id") else {
        return Vec::new();
    };
    let cols = col_names_of(&stmt);
    stmt.query_map([item_id], |r| row_to_json(r, &cols))
        .ok()
        .map(|it| it.filter_map(|r| r.ok()).collect())
        .unwrap_or_default()
}

pub fn collections_of_item(conn: &Connection, item_id: i64) -> Vec<Value> {
    let Ok(mut stmt) = conn.prepare(
        "SELECT c.id, c.name FROM collection_items ci JOIN collections c ON c.id=ci.collection_id WHERE ci.item_id=?1 ORDER BY c.name",
    ) else {
        return Vec::new();
    };
    stmt.query_map([item_id], |r| {
        Ok(json!({ "id": r.get::<_, i64>(0)?, "name": r.get::<_, String>(1)? }))
    })
    .ok()
    .map(|it| it.filter_map(|r| r.ok()).collect())
    .unwrap_or_default()
}

pub fn get_item_detail(conn: &Connection, id: i64) -> Result<Option<Value>, AppError> {
    let mut stmt = conn
        .prepare(
            "SELECT i.*, \
             (SELECT COUNT(*) FROM item_images im WHERE im.item_id=i.id) AS image_count, \
             (SELECT id FROM item_images im2 WHERE im2.item_id=i.id ORDER BY im2.position, im2.id LIMIT 1) AS first_image_id, \
             (SELECT COUNT(*) FROM assets a WHERE a.item_id=i.id AND a.status<>'trashed') AS asset_count, \
             (SELECT COALESCE(SUM(a.size),0) FROM assets a WHERE a.item_id=i.id AND a.status<>'trashed') AS total_bytes, \
             (SELECT GROUP_CONCAT(c.id || char(30) || c.name, char(31)) FROM collection_items ci JOIN collections c ON c.id=ci.collection_id WHERE ci.item_id=i.id) AS collection_names \
             FROM items i WHERE i.id = ?1",
        )
        .map_err(|e| AppError::internal(e.to_string()))?;
    let cols = col_names_of(&stmt);
    let Some(r) = stmt
        .query_row([id], |row| row_to_json(row, &cols))
        .optional()
        .map_err(|e| AppError::internal(e.to_string()))?
    else {
        return Ok(None);
    };
    let images = list_images(conn, id);
    let assets = list_assets(conn, id);
    let avatars: Vec<Value> = conn
        .prepare(
            "SELECT av.id, av.name, ia.match, ia.confidence, ia.evidence, ia.source \
             FROM item_avatars ia JOIN avatars av ON av.id = ia.avatar_id WHERE ia.item_id = ?1 ORDER BY av.sort, av.name",
        )
        .ok()
        .and_then(|mut s| {
            s.query_map([id], |row| {
                Ok(json!({
                    "id": row.get::<_, i64>(0)?,
                    "name": row.get::<_, String>(1)?,
                    "match": row.get::<_, String>(2)?,
                    "confidence": row.get::<_, Option<f64>>(3)?,
                    "evidence": row.get::<_, Option<String>>(4)?,
                    "source": row.get::<_, Option<String>>(5)?,
                }))
            })
            .ok()
            .map(|it| it.filter_map(|x| x.ok()).collect())
        })
        .unwrap_or_default();
    let tags = item_tags_for(conn, &[id]).remove(&id).unwrap_or_default();
    let defs = category_defs(conn);
    let mut card = to_card(&defs, &r, avatars, tags);
    let collections = collections_of_item(conn, id);
    let avatar_candidates = list_item_avatar_candidates(conn, id);
    if let Value::Object(ref mut m) = card {
        m.insert("item".into(), r.clone());
        m.insert("images".into(), Value::Array(images));
        m.insert("assets".into(), Value::Array(assets));
        m.insert("notes".into(), r.get("notes").cloned().unwrap_or(Value::Null));
        m.insert("description".into(), r.get("description").cloned().unwrap_or(Value::Null));
        m.insert("titleZh".into(), r.get("title_zh").cloned().unwrap_or(Value::Null));
        m.insert("descriptionZh".into(), r.get("description_zh").cloned().unwrap_or(Value::Null));
        m.insert("collections".into(), Value::Array(collections));
        m.insert("avatarCandidates".into(), Value::Array(avatar_candidates));
    }
    Ok(Some(card))
}

/// Auto-seed multilingual aliases (and backfill `booth_item_id` if absent) from `av_core::avatar_catalog`
/// whenever an avatar is registered. Uses `INSERT OR IGNORE` so user aliases are never overwritten.
pub fn seed_catalog_aliases_for_avatar(
    conn: &Connection,
    avatar_id: i64,
    name: &str,
    booth_item_id: Option<&str>,
) {
    let entry = booth_item_id
        .and_then(av_core::avatar_catalog::lookup_by_booth_id)
        .or_else(|| av_core::avatar_catalog::lookup_by_name_or_alias(name));
    let Some(cat) = entry else {
        return;
    };
    if booth_item_id.map(|s| s.trim().is_empty()).unwrap_or(true) {
        if let Some(&bid) = cat.booth_item_ids.first() {
            let _ = conn.execute(
                "UPDATE avatars SET booth_item_id = ?1 WHERE id = ?2 AND (booth_item_id IS NULL OR TRIM(booth_item_id) = '')",
                params![bid, avatar_id],
            );
        }
    }
    let name_norm = norm_key(name);
    for (alias, lang) in cat.aliases {
        let an = norm_key(alias);
        if an.is_empty() || an == name_norm {
            continue;
        }
        let _ = conn.execute(
            "INSERT OR IGNORE INTO avatar_aliases(avatar_id, alias, alias_norm, lang, source) \
             VALUES (?1, ?2, ?3, ?4, 'catalog')",
            params![avatar_id, alias, an, lang],
        );
    }
}

pub fn list_item_avatar_candidates(conn: &Connection, item_id: i64) -> Vec<Value> {
    let Ok(mut stmt) = conn.prepare(
        "SELECT id, item_id, avatar_id, canonical_key, display_name, booth_item_id, confidence, source, evidence_json, state \
         FROM item_avatar_candidates \
         WHERE item_id = ?1 AND state = 'pending' \
         ORDER BY confidence DESC, display_name ASC",
    ) else {
        return Vec::new();
    };
    stmt.query_map([item_id], |r| {
        let ev_raw: Option<String> = r.get(8)?;
        let evidence: Vec<String> = ev_raw
            .as_deref()
            .and_then(|s| serde_json::from_str::<Vec<String>>(s).ok())
            .unwrap_or_default();
        Ok(json!({
            "id": r.get::<_, i64>(0)?,
            "itemId": r.get::<_, i64>(1)?,
            "avatarId": r.get::<_, Option<i64>>(2)?,
            "canonicalKey": r.get::<_, Option<String>>(3)?,
            "displayName": r.get::<_, String>(4)?,
            "boothItemId": r.get::<_, Option<String>>(5)?,
            "confidence": r.get::<_, f64>(6)?,
            "source": r.get::<_, String>(7)?,
            "evidence": evidence,
            "state": r.get::<_, String>(9)?,
        }))
    })
    .ok()
    .map(|it| it.filter_map(|r| r.ok()).collect())
    .unwrap_or_default()
}

pub fn item_has_dependencies(conn: &Connection, item_id: i64) -> bool {
    let refs: i64 = conn
        .query_row("SELECT COUNT(*) FROM project_refs WHERE item_id = ?1", [item_id], |r| r.get(0))
        .unwrap_or(0);
    let imports: i64 = conn
        .query_row("SELECT COUNT(*) FROM project_imports WHERE item_id = ?1", [item_id], |r| r.get(0))
        .unwrap_or(0);
    let loadouts: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM loadout_items WHERE item_id = ?1 AND deleted_at IS NULL",
            [item_id],
            |r| r.get(0),
        )
        .unwrap_or(0);
    refs > 0 || imports > 0 || loadouts > 0
}

pub fn list_item_avatars(conn: &Connection, item_id: i64) -> Vec<Value> {
    let Ok(mut stmt) = conn.prepare(
        "SELECT ia.*, a.name, a.name_norm FROM item_avatars ia JOIN avatars a ON a.id=ia.avatar_id WHERE ia.item_id=?1 ORDER BY a.name",
    ) else {
        return Vec::new();
    };
    let cols = col_names_of(&stmt);
    stmt.query_map([item_id], |r| row_to_json(r, &cols))
        .ok()
        .map(|it| it.filter_map(|r| r.ok()).collect())
        .unwrap_or_default()
}

pub fn get_asset_json(conn: &Connection, asset_id: i64, active_only: bool) -> Result<Option<Value>, AppError> {
    let sql = if active_only {
        "SELECT * FROM assets WHERE id = ?1 AND status <> 'trashed'"
    } else {
        "SELECT * FROM assets WHERE id = ?1"
    };
    let mut stmt = conn.prepare(sql).map_err(|e| AppError::internal(e.to_string()))?;
    let cols = col_names_of(&stmt);
    stmt.query_row([asset_id], |r| row_to_json(r, &cols))
        .optional()
        .map_err(|e| AppError::internal(e.to_string()))
}

pub fn get_avatar_json(conn: &Connection, id: i64) -> Result<Option<Value>, AppError> {
    let mut stmt = conn
        .prepare("SELECT * FROM avatars WHERE id = ?1")
        .map_err(|e| AppError::internal(e.to_string()))?;
    let cols = col_names_of(&stmt);
    stmt.query_row([id], |r| row_to_json(r, &cols))
        .optional()
        .map_err(|e| AppError::internal(e.to_string()))
}

pub fn find_avatar_by_alias(conn: &Connection, normalized: &str) -> Option<Value> {
    let mut stmt = conn
        .prepare("SELECT a.* FROM avatars a JOIN avatar_aliases al ON al.avatar_id=a.id WHERE al.alias_norm=?1")
        .ok()?;
    let cols = col_names_of(&stmt);
    if let Ok(Some(v)) = stmt.query_row([normalized], |r| row_to_json(r, &cols)).optional() {
        return Some(v);
    }
    let mut stmt2 = conn
        .prepare("SELECT * FROM avatars WHERE name_norm=?1")
        .ok()?;
    let cols2 = col_names_of(&stmt2);
    stmt2.query_row([normalized], |r| row_to_json(r, &cols2))
        .optional()
        .ok()
        .flatten()
}

pub fn search_index_status(conn: &Connection) -> Value {
    let q_one = |sql: &str, p: &[SqlVal]| -> i64 {
        conn.query_row(sql, rusqlite::params_from_iter(p.iter().cloned()), |r| r.get(0))
            .unwrap_or(0)
    };
    let total = q_one("SELECT COUNT(*) FROM items WHERE status<>'trashed'", &[]);
    let indexed = q_one(
        "SELECT COUNT(*) FROM search_documents d JOIN items i ON i.id=d.item_id WHERE d.version=? AND i.status<>'trashed' \
         AND NOT EXISTS (SELECT 1 FROM search_dirty w WHERE w.item_id=d.item_id AND w.refresh_only=0)",
        &[SqlVal::Integer(SEARCH_INDEX_VERSION)],
    );
    let pending = q_one(
        "SELECT COUNT(*) FROM search_dirty d JOIN items i ON i.id=d.item_id WHERE d.failures=0 AND i.status<>'trashed'",
        &[],
    );
    let failed = q_one(
        "SELECT COUNT(*) FROM search_dirty d JOIN items i ON i.id=d.item_id WHERE d.failures>0 AND i.status<>'trashed'",
        &[],
    );
    let mut content_pending = 0i64;
    let mut content_failed = 0i64;
    let mut content_limited = 0i64;
    if let Ok(mut stmt) = conn.prepare(
        "SELECT a.index_state, COUNT(*) FROM assets a JOIN items i ON i.id=a.item_id \
         WHERE a.status<>'trashed' AND i.status<>'trashed' GROUP BY a.index_state",
    ) {
        if let Ok(rows) = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))) {
            for (st, n) in rows.flatten() {
                match st.as_str() {
                    "pending" | "queued" | "running" | "partial" => content_pending += n,
                    "failed" => content_failed = n,
                    "limited" => content_limited = n,
                    _ => {}
                }
            }
        }
    }
    let path_limited = q_one("SELECT COUNT(*) FROM search_documents WHERE path_limited=1", &[]);
    let paused = get_setting(conn, SEARCH_PAUSE_KEY).as_deref() == Some("1");
    json!({
        "version": SEARCH_INDEX_VERSION,
        "lexiconVersion": 1,
        "total": total,
        "indexed": indexed,
        "pending": pending,
        "failed": failed,
        "contentPending": content_pending,
        "contentFailed": content_failed,
        "contentLimited": content_limited,
        "pathLimitedItems": path_limited,
        "paused": paused,
    })
}

/// Rebuild FTS5 (`search_text_fts`, `search_terms_fts`, `search_documents`) for a single item.
pub fn reindex_item_search(conn: &Connection, item_id: i64) -> rusqlite::Result<()> {
    let doc: Option<(String, String, String, String, String, String, String, String)> = conn
        .query_row(
            "SELECT COALESCE(title,''), COALESCE(title_ja,''), COALESCE(title_zh,''), COALESCE(author,''), COALESCE(shop_name,''), COALESCE(description,''), COALESCE(description_zh,''), COALESCE(notes,'') FROM items WHERE id=?1",
            [item_id],
            |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                    r.get(6)?,
                    r.get(7)?,
                ))
            },
        )
        .optional()?;
    let Some((title, title_ja, title_zh, author, shop, desc, desc_zh, notes)) = doc else {
        let _ = conn.execute("DELETE FROM search_dirty WHERE item_id=?1", [item_id]);
        return Ok(());
    };
    let tags: Vec<String> = conn
        .prepare("SELECT t.name FROM item_tags it JOIN tags t ON t.id=it.tag_id WHERE it.item_id=?1 ORDER BY t.id")?
        .query_map([item_id], |r| r.get(0))?
        .filter_map(|r| r.ok())
        .collect();
    let files: Vec<String> = conn
        .prepare("SELECT path FROM assets WHERE item_id=?1 AND status<>'trashed' ORDER BY id LIMIT 2500")?
        .query_map([item_id], |r| r.get(0))?
        .filter_map(|r| r.ok())
        .collect();
    let archives: Vec<String> = conn
        .prepare("SELECT e.entry_path FROM assets a JOIN archive_entries e ON e.asset_id=a.id WHERE a.item_id=?1 AND a.status<>'trashed' AND e.is_dir=0 ORDER BY a.id, e.id LIMIT 2500")?
        .query_map([item_id], |r| r.get(0))?
        .filter_map(|r| r.ok())
        .collect();
    let unity: Vec<String> = conn
        .prepare("SELECT u.asset_path FROM assets a JOIN unitypackage_assets u ON u.asset_id=a.id WHERE a.item_id=?1 AND a.status<>'trashed' ORDER BY a.id, u.id LIMIT 2500")?
        .query_map([item_id], |r| r.get(0))?
        .filter_map(|r| r.ok())
        .collect();
    let units: Vec<String> = conn
        .prepare("SELECT u.rel_path FROM assets a JOIN asset_units u ON u.asset_id=a.id WHERE a.item_id=?1 AND a.status<>'trashed' ORDER BY a.id, u.id LIMIT 2500")?
        .query_map([item_id], |r| r.get(0))?
        .filter_map(|r| r.ok())
        .collect();

    let mut inner_set = HashSet::new();
    let mut inner = Vec::new();
    for s in unity.iter().chain(archives.iter()).chain(units.iter()) {
        if !s.is_empty() && inner_set.insert(s.clone()) {
            inner.push(s.clone());
        }
    }
    let outer_text = files.join("\n");
    let inner_text = inner.join("\n");
    let limited = files.len() >= 2500
        || archives.len() >= 2500
        || unity.len() >= 2500
        || units.len() >= 2500
        || outer_text.len() > 512_000
        || inner_text.len() > 512_000;

    let title_combined = [title.as_str(), title_ja.as_str(), title_zh.as_str()]
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("\n");
    let author_combined = [author.as_str(), shop.as_str()]
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("\n");
    let desc_combined = [desc.as_str(), desc_zh.as_str(), notes.as_str()]
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("\n");

    let t_title = variants(&title_combined);
    let t_tags = variants(&tags.join("\n").chars().take(48_000).collect::<String>());
    let t_author = variants(&author_combined);
    let t_desc = variants(&desc_combined.chars().take(48_000).collect::<String>());
    let t_files = variants(&outer_text.chars().take(512_000).collect::<String>());
    let t_contents = variants(&inner_text.chars().take(512_000).collect::<String>());

    let mut typo_set = HashSet::new();
    for w in t_title.split(|c: char| !c.is_ascii_alphanumeric()) {
        for tk in typo_keys(w) {
            typo_set.insert(tk);
        }
    }
    let typos = typo_set.into_iter().collect::<Vec<_>>().join(" ");

    let mut fmt_set = HashSet::new();
    for p in files.iter().chain(inner.iter()) {
        if let Some((_, ext)) = p.rsplit_once('.') {
            let e = ext.to_ascii_lowercase();
            if !e.is_empty() && e.len() <= 20 && e.chars().all(|c| c.is_ascii_alphanumeric()) {
                fmt_set.insert(search_token(&e));
            }
        }
    }
    let formats = fmt_set.into_iter().collect::<Vec<_>>().join(" ");

    conn.execute("DELETE FROM search_text_fts WHERE rowid=?1", [item_id])?;
    conn.execute("DELETE FROM search_terms_fts WHERE rowid=?1", [item_id])?;
    conn.execute(
        "INSERT INTO search_text_fts(rowid,title,tags,author,description,files,contents) VALUES (?1,?2,?3,?4,?5,?6,?7)",
        params![item_id, t_title, t_tags, t_author, t_desc, t_files, t_contents],
    )?;
    conn.execute(
        "INSERT INTO search_terms_fts(rowid,title,tags,author,description,files,contents,typos,formats) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9)",
        params![
            item_id,
            short_terms(&t_title),
            short_terms(&t_tags),
            short_terms(&t_author),
            short_terms(&t_desc),
            short_terms(&t_files),
            short_terms(&t_contents),
            typos,
            formats
        ],
    )?;
    conn.execute(
        "INSERT INTO search_documents(item_id,title_key,path_limited,version) VALUES (?1,?2,?3,?4) \
         ON CONFLICT(item_id) DO UPDATE SET title_key=excluded.title_key, path_limited=excluded.path_limited, version=excluded.version",
        params![item_id, normalize_search(&title), if limited { 1 } else { 0 }, SEARCH_INDEX_VERSION],
    )?;
    conn.execute("DELETE FROM search_dirty WHERE item_id=?1", [item_id])?;
    Ok(())
}

#[cfg(test)]
mod inbox_auto_promote_tests {
    use super::auto_promote_ready_inbox_items;
    use av_db::pool::DbPool;
    use rusqlite::params;
    use tempfile::TempDir;

    fn status_of(conn: &rusqlite::Connection, id: i64) -> String {
        conn.query_row("SELECT status FROM items WHERE id = ?1", [id], |r| r.get(0))
            .unwrap()
    }

    #[test]
    fn promotes_inbox_item_only_when_all_five_core_fields_are_complete() {
        let dir = TempDir::new().unwrap();
        let pool = DbPool::open(&dir.path().join("vault.db")).unwrap();
        let conn = pool.conn().unwrap();
        let now = "2027-01-01T00:00:00Z";

        conn.execute(
            "INSERT INTO library_roots(path, path_norm, created_at) VALUES (?1, ?2, ?3)",
            params!["D:\\lib", "d:/lib", now],
        )
        .unwrap();
        let root_id = conn.last_insert_rowid();

        conn.execute(
            "INSERT INTO avatars(name, name_norm, kind, owned, created_at, updated_at) VALUES ('Salt', 'salt', 'avatar', 1, ?1, ?1)",
            params![now],
        )
        .unwrap();
        let avatar_id = conn.last_insert_rowid();

        conn.execute(
            "INSERT INTO items(uid, source_site, title, status, created_at, updated_at) VALUES ('u1', 'local', 'Hair', 'inbox', ?1, ?1)",
            params![now],
        )
        .unwrap();
        let item_id = conn.last_insert_rowid();

        // Missing everything -> stays inbox
        assert_eq!(auto_promote_ready_inbox_items(&conn, Some(item_id)), 0);
        assert_eq!(status_of(&conn, item_id), "inbox");

        // Add category, source_url, avatar, image -> still missing local asset
        conn.execute(
            "UPDATE items SET cat_id = 'texture', source_url = 'https://booth.pm/ja/items/1' WHERE id = ?1",
            params![item_id],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO item_avatars(item_id, avatar_id, match, confidence, source) VALUES (?1, ?2, 'any', 1.0, 'manual')",
            params![item_id, avatar_id],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO item_images(item_id, role, origin, position, created_at) VALUES (?1, 'cover', 'booth', 0, ?2)",
            params![item_id, now],
        )
        .unwrap();
        assert_eq!(auto_promote_ready_inbox_items(&conn, Some(item_id)), 0);
        assert_eq!(status_of(&conn, item_id), "inbox");

        // Add a missing asset alongside a present asset -> stays inbox
        conn.execute(
            "INSERT INTO assets(item_id, kind, container, path, path_norm, root_id, status, discovered_by, first_seen) \
             VALUES (?1, 'archive', 'zip', 'D:\\lib\\a.zip', 'd:/lib/a.zip', ?2, 'present', 'scan', ?3)",
            params![item_id, root_id, now],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO assets(item_id, kind, container, path, path_norm, root_id, status, discovered_by, first_seen) \
             VALUES (?1, 'archive', 'zip', 'D:\\lib\\b.zip', 'd:/lib/b.zip', ?2, 'missing', 'scan', ?3)",
            params![item_id, root_id, now],
        )
        .unwrap();
        assert_eq!(auto_promote_ready_inbox_items(&conn, Some(item_id)), 0);
        assert_eq!(status_of(&conn, item_id), "inbox");

        // Resolve missing asset -> all 5 conditions satisfied -> auto-promoted to active!
        conn.execute(
            "UPDATE assets SET status = 'present' WHERE path_norm = 'd:/lib/b.zip'",
            [],
        )
        .unwrap();
        assert_eq!(auto_promote_ready_inbox_items(&conn, Some(item_id)), 1);
        assert_eq!(status_of(&conn, item_id), "active");

        // Batch sweep respects archived/trashed and promotes complete inbox with source_gone=1
        conn.execute(
            "INSERT INTO items(uid, source_site, title, status, cat_id, source_gone, created_at, updated_at) \
             VALUES ('u2', 'local', 'Gone', 'inbox', 'texture', 1, ?1, ?1)",
            params![now],
        )
        .unwrap();
        let item2 = conn.last_insert_rowid();
        conn.execute(
            "INSERT INTO item_avatars(item_id, avatar_id, match, confidence, source) VALUES (?1, ?2, 'any', 1.0, 'manual')",
            params![item2, avatar_id],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO item_images(item_id, role, origin, position, created_at) VALUES (?1, 'cover', 'user', 0, ?2)",
            params![item2, now],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO assets(item_id, kind, container, path, path_norm, root_id, status, discovered_by, first_seen) \
             VALUES (?1, 'archive', 'zip', 'D:\\lib\\c.zip', 'd:/lib/c.zip', ?2, 'present', 'scan', ?3)",
            params![item2, root_id, now],
        )
        .unwrap();

        conn.execute(
            "INSERT INTO items(uid, source_site, title, status, cat_id, source_gone, created_at, updated_at) \
             VALUES ('u3', 'local', 'Archived', 'archived', 'texture', 1, ?1, ?1)",
            params![now],
        )
        .unwrap();
        let item3 = conn.last_insert_rowid();

        assert_eq!(auto_promote_ready_inbox_items(&conn, None), 1);
        assert_eq!(status_of(&conn, item2), "active");
        assert_eq!(status_of(&conn, item3), "archived");

        // Universal item promotes without any item_avatars row
        conn.execute(
            "INSERT INTO items(uid, source_site, title, status, cat_id, source_url, is_universal, created_at, updated_at) \
             VALUES ('u4', 'booth', 'lilToon Shader', 'inbox', 'shaders', 'https://booth.pm/ja/items/2', 1, ?1, ?1)",
            params![now],
        )
        .unwrap();
        let item4 = conn.last_insert_rowid();
        conn.execute(
            "INSERT INTO item_images(item_id, role, origin, position, created_at) VALUES (?1, 'cover', 'booth', 0, ?2)",
            params![item4, now],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO assets(item_id, kind, container, path, path_norm, root_id, status, discovered_by, first_seen) \
             VALUES (?1, 'archive', 'zip', 'D:\\lib\\d.zip', 'd:/lib/d.zip', ?2, 'present', 'scan', ?3)",
            params![item4, root_id, now],
        )
        .unwrap();
        assert_eq!(auto_promote_ready_inbox_items(&conn, Some(item4)), 1);
        assert_eq!(status_of(&conn, item4), "active");
    }
}
