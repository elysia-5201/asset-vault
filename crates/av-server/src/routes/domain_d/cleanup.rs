use crate::error::{ApiError, ApiResult};
use crate::state::AppState;
use av_core::error::AppError;
use av_core::pathnorm;
use av_db::repo::now_iso;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, patch, post};
use axum::{Json, Router};
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};
use uuid::Uuid;

use super::common::{
    as_object, is_hex64, item_card, parse_pos_i64_str, parse_pos_i64_val, sha256_file,
    system_time_iso, write_audit_log,
};

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/api/cleanup/todos", get(get_cleanup_todos))
        .route("/api/cleanup/ignores", get(get_cleanup_ignores))
        .route("/api/cleanup/ignore", post(post_cleanup_ignore))
        .route(
            "/api/cleanup/ignore/{itemId}/{rule}",
            delete(delete_cleanup_ignore),
        )
        .route(
            "/api/cleanup/filters",
            get(get_cleanup_filters).post(post_cleanup_filter),
        )
        .route(
            "/api/cleanup/filters/{id}",
            patch(patch_cleanup_filter).delete(delete_cleanup_filter),
        )
        .route("/api/safe-cleanup/preview", post(post_safe_cleanup_preview))
        .route("/api/safe-cleanup/orphans", post(post_safe_cleanup_orphans))
        .route("/api/safe-cleanup/execute", post(post_safe_cleanup_execute))
}

const BASE_SCOPE: &str = "i.status NOT IN ('archived','trashed')";
const BLANK_SOURCE: &str =
    "(i.source_url IS NULL OR TRIM(i.source_url, ' ' || char(9) || char(10) || char(13)) = '')";
const PRED_MISSING_COVER: &str = "NOT EXISTS (SELECT 1 FROM item_images im WHERE im.id = i.cover_image_id) \
    AND NOT EXISTS (SELECT 1 FROM item_images im2 WHERE im2.item_id = i.id)";
const PRED_UNLINKED_MODEL: &str =
    "i.is_universal = 0 AND NOT EXISTS (SELECT 1 FROM item_avatars ia WHERE ia.item_id = i.id AND ia.match <> 'exclude')";
const PRED_MISSING_FILE: &str =
    "EXISTS (SELECT 1 FROM assets a WHERE a.item_id = i.id AND a.status = 'missing')";

fn parse_policy(raw: Option<&str>) -> Result<&'static str, AppError> {
    match raw {
        Some("exclude_local") => Ok("exclude_local"),
        Some("include_local") => Ok("include_local"),
        _ => Err(
            AppError::invalid("localSourcePolicy 必填：exclude_local | include_local（无服务端默认）")
                .with_details(json!({ "code": "LOCAL_POLICY_REQUIRED" })),
        ),
    }
}

fn validate_rule(raw: &str) -> Result<&'static str, AppError> {
    match raw {
        "missing_cover" => Ok("missing_cover"),
        "missing_source" => Ok("missing_source"),
        "unlinked_model" => Ok("unlinked_model"),
        "missing_file" => Ok("missing_file"),
        _ => Err(AppError::invalid(format!("rule 非法：{raw}"))),
    }
}

fn missing_source_pred(policy: &str) -> String {
    format!("{BLANK_SOURCE} AND i.source_gone = 0 AND ('{policy}' = 'include_local' OR i.source_site <> 'local')")
}

fn rule_union_sql(policy: &str) -> String {
    let ms = missing_source_pred(policy);
    format!(
        "SELECT i.id AS item_id, 'missing_cover' AS rule FROM items i WHERE {BASE_SCOPE} AND {PRED_MISSING_COVER} \
         UNION ALL SELECT i.id, 'missing_source' FROM items i WHERE {BASE_SCOPE} AND {ms} \
         UNION ALL SELECT i.id, 'unlinked_model' FROM items i WHERE {BASE_SCOPE} AND {PRED_UNLINKED_MODEL} \
         UNION ALL SELECT i.id, 'missing_file' FROM items i WHERE {BASE_SCOPE} AND {PRED_MISSING_FILE}"
    )
}

fn all_rules_hit_sql(policy: &str) -> String {
    let ms = missing_source_pred(policy);
    format!(
        "CASE ci.rule \
         WHEN 'missing_cover' THEN ({PRED_MISSING_COVER}) \
         WHEN 'missing_source' THEN ({ms}) \
         WHEN 'unlinked_model' THEN ({PRED_UNLINKED_MODEL}) \
         WHEN 'missing_file' THEN ({PRED_MISSING_FILE}) \
         ELSE 0 END"
    )
}

fn parse_csv_i64(raw: Option<&str>) -> Vec<i64> {
    raw.unwrap_or("")
        .split(',')
        .filter_map(|s| s.trim().parse::<i64>().ok())
        .filter(|&n| n > 0)
        .collect()
}

fn parse_csv_str(raw: Option<&str>) -> Vec<String> {
    raw.unwrap_or("")
        .split(',')
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect()
}

async fn get_cleanup_todos(
    State(state): State<AppState>,
    Query(q): Query<HashMap<String, String>>,
) -> ApiResult<Json<Value>> {
    let policy = parse_policy(q.get("localSourcePolicy").map(|s| s.as_str()))?;
    let rule = match q.get("rule").filter(|s| !s.is_empty()) {
        Some(r) => Some(validate_rule(r)?),
        None => None,
    };
    let ignored = match q.get("ignored").map(|s| s.as_str()) {
        None | Some("") | Some("hide") => "hide",
        Some("show") => "show",
        Some("only") => "only",
        Some(other) => return Err(ApiError(AppError::invalid(format!("ignored 非法：{other}")))),
    };
    let sort = match q.get("sort").map(|s| s.as_str()) {
        None | Some("") | Some("updated") => "updated",
        Some("title") => "title",
        Some(other) => return Err(ApiError(AppError::invalid(format!("sort 非法：{other}")))),
    };
    let limit = q
        .get("limit")
        .and_then(|s| s.parse::<i64>().ok())
        .unwrap_or(50)
        .clamp(1, 200);
    let offset = q
        .get("offset")
        .and_then(|s| s.parse::<i64>().ok())
        .unwrap_or(0)
        .max(0);
    let search_q = q.get("q").map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
    let avatar_ids = parse_csv_i64(q.get("avatar").map(|s| s.as_str()));
    let cat_ids = parse_csv_str(q.get("category").map(|s| s.as_str()));

    let conn = state.db.conn()?;
    let mut filter_clauses: Vec<String> = Vec::new();
    let mut filter_params: Vec<rusqlite::types::Value> = Vec::new();

    if !avatar_ids.is_empty() {
        let ph = avatar_ids.iter().map(|_| "?").collect::<Vec<_>>().join(",");
        filter_clauses.push(format!(
            "EXISTS (SELECT 1 FROM item_avatars ia WHERE ia.item_id = i.id AND ia.match <> 'exclude' AND ia.avatar_id IN ({ph}))"
        ));
        for id in avatar_ids {
            filter_params.push(rusqlite::types::Value::Integer(id));
        }
    }
    if !cat_ids.is_empty() {
        let ph = cat_ids.iter().map(|_| "?").collect::<Vec<_>>().join(",");
        filter_clauses.push(format!("(i.cat_id IN ({ph}) OR i.cat_sub_id IN ({ph}))"));
        for c in &cat_ids {
            filter_params.push(rusqlite::types::Value::Text(c.clone()));
        }
        for c in &cat_ids {
            filter_params.push(rusqlite::types::Value::Text(c.clone()));
        }
    }
    if let Some(txt) = &search_q {
        let like = format!("%{txt}%");
        filter_clauses.push(
            "(i.title LIKE ? OR IFNULL(i.shop_name,'') LIKE ? OR IFNULL(i.author,'') LIKE ? OR IFNULL(i.description,'') LIKE ?)".to_string()
        );
        for _ in 0..4 {
            filter_params.push(rusqlite::types::Value::Text(like.clone()));
        }
    }
    let filter_sql = if filter_clauses.is_empty() {
        String::new()
    } else {
        format!(" AND {}", filter_clauses.join(" AND "))
    };

    let union_sql = rule_union_sql(policy);
    let mut counts_map: HashMap<String, (i64, i64)> = HashMap::new();
    let mut total_all = 0i64;
    {
        let mut stmt = conn.prepare(&format!(
            "SELECT u.rule, COUNT(*), SUM(CASE WHEN ci.item_id IS NULL THEN 0 ELSE 1 END) \
             FROM ({union_sql}) u JOIN items i ON i.id = u.item_id \
             LEFT JOIN cleanup_ignores ci ON ci.item_id = u.item_id AND ci.rule = u.rule \
             WHERE 1=1{filter_sql} GROUP BY u.rule"
        ))?;
        let rows = stmt.query_map(rusqlite::params_from_iter(filter_params.iter()), |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?, r.get::<_, i64>(2)?))
        })?;
        for r in rows.flatten() {
            total_all += r.1;
            counts_map.insert(r.0, (r.1, r.2));
        }
    }
    let local_excluded: i64 = if policy == "exclude_local" {
        conn.query_row(
            &format!(
                "SELECT COUNT(*) FROM items i WHERE {BASE_SCOPE} AND {BLANK_SOURCE} \
                 AND i.source_gone = 0 AND i.source_site = 'local'{filter_sql}"
            ),
            rusqlite::params_from_iter(filter_params.iter()),
            |r| r.get(0),
        )?
    } else {
        0
    };
    let c_of = |k: &str| counts_map.get(k).copied().unwrap_or((0, 0));
    let (mc_t, mc_i) = c_of("missing_cover");
    let (ms_t, ms_i) = c_of("missing_source");
    let (um_t, um_i) = c_of("unlinked_model");
    let (mf_t, mf_i) = c_of("missing_file");
    let counts = json!({
        "total": total_all,
        "missing_cover": { "total": mc_t, "ignored": mc_i },
        "missing_source": { "total": ms_t, "ignored": ms_i, "localExcluded": local_excluded },
        "unlinked_model": { "total": um_t, "ignored": um_i },
        "missing_file": { "total": mf_t, "ignored": mf_i },
    });

    let mut params_list = filter_params.clone();
    let rule_sql = if let Some(r) = rule {
        params_list.push(rusqlite::types::Value::Text(r.to_string()));
        if ignored == "only" {
            " AND ci.rule = ?"
        } else {
            " AND u.rule = ?"
        }
    } else {
        ""
    };

    let (total, rows_data): (i64, Vec<(i64, String, String, i64, i64, i64, i64, i64, bool, Option<bool>)>) =
        if ignored != "only" {
            let ign_filter = if ignored == "hide" {
                " AND NOT EXISTS (SELECT 1 FROM cleanup_ignores ci2 WHERE ci2.item_id = u.item_id AND ci2.rule = u.rule)"
            } else {
                ""
            };
            let order = if sort == "title" {
                "i.title COLLATE NOCASE ASC, i.id ASC, u.rule ASC"
            } else {
                "i.updated_at DESC, i.id DESC, u.rule ASC"
            };
            let total: i64 = conn.query_row(
                &format!(
                    "SELECT COUNT(*) FROM ({union_sql}) u JOIN items i ON i.id = u.item_id \
                     WHERE 1=1{filter_sql}{rule_sql}{ign_filter}"
                ),
                rusqlite::params_from_iter(params_list.iter()),
                |r| r.get(0),
            )?;
            let mut q_params = params_list.clone();
            q_params.push(rusqlite::types::Value::Integer(limit));
            q_params.push(rusqlite::types::Value::Integer(offset));
            let mut stmt = conn.prepare(&format!(
                "SELECT u.item_id, u.rule, i.source_site, i.source_gone, \
                        (SELECT COUNT(*) FROM item_images im WHERE im.item_id = u.item_id), \
                        (SELECT COUNT(*) FROM item_avatars ia WHERE ia.item_id = u.item_id), \
                        (SELECT COUNT(*) FROM asset_avatars aa JOIN assets a ON a.id = aa.asset_id WHERE a.item_id = u.item_id AND a.status <> 'trashed'), \
                        (SELECT COUNT(*) FROM assets a2 WHERE a2.item_id = u.item_id AND a2.status = 'missing'), \
                        EXISTS (SELECT 1 FROM cleanup_ignores ci3 WHERE ci3.item_id = u.item_id AND ci3.rule = u.rule) \
                 FROM ({union_sql}) u JOIN items i ON i.id = u.item_id \
                 WHERE 1=1{filter_sql}{rule_sql}{ign_filter} \
                 ORDER BY {order} LIMIT ? OFFSET ?"
            ))?;
            let data = stmt
                .query_map(rusqlite::params_from_iter(q_params.iter()), |r| {
                    Ok((
                        r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?,
                        r.get(5)?, r.get(6)?, r.get(7)?, r.get::<_, i64>(8)? != 0, None,
                    ))
                })?
                .filter_map(|x| x.ok())
                .collect();
            (total, data)
        } else {
            let hit_sql = all_rules_hit_sql(policy);
            let order = if sort == "title" {
                "i.title COLLATE NOCASE ASC, i.id ASC, ci.rule ASC"
            } else {
                "i.updated_at DESC, i.id DESC, ci.rule ASC"
            };
            let total: i64 = conn.query_row(
                &format!(
                    "SELECT COUNT(*) FROM cleanup_ignores ci JOIN items i ON i.id = ci.item_id \
                     WHERE {BASE_SCOPE}{filter_sql}{rule_sql}"
                ),
                rusqlite::params_from_iter(params_list.iter()),
                |r| r.get(0),
            )?;
            let mut q_params = params_list.clone();
            q_params.push(rusqlite::types::Value::Integer(limit));
            q_params.push(rusqlite::types::Value::Integer(offset));
            let mut stmt = conn.prepare(&format!(
                "SELECT ci.item_id, ci.rule, i.source_site, i.source_gone, \
                        (SELECT COUNT(*) FROM item_images im WHERE im.item_id = ci.item_id), \
                        (SELECT COUNT(*) FROM item_avatars ia WHERE ia.item_id = ci.item_id), \
                        (SELECT COUNT(*) FROM asset_avatars aa JOIN assets a ON a.id = aa.asset_id WHERE a.item_id = ci.item_id AND a.status <> 'trashed'), \
                        (SELECT COUNT(*) FROM assets a2 WHERE a2.item_id = ci.item_id AND a2.status = 'missing'), \
                        ({hit_sql}) \
                 FROM cleanup_ignores ci JOIN items i ON i.id = ci.item_id \
                 WHERE {BASE_SCOPE}{filter_sql}{rule_sql} \
                 ORDER BY {order} LIMIT ? OFFSET ?"
            ))?;
            let data = stmt
                .query_map(rusqlite::params_from_iter(q_params.iter()), |r| {
                    Ok((
                        r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?,
                        r.get(5)?, r.get(6)?, r.get(7)?, true, Some(r.get::<_, i64>(8)? != 1),
                    ))
                })?
                .filter_map(|x| x.ok())
                .collect();
            (total, data)
        };

    let mut card_cache: HashMap<i64, Value> = HashMap::new();
    let mut items = Vec::with_capacity(rows_data.len());
    for (iid, rname, src_site, src_gone, img_c, iav_c, aav_c, miss_c, is_ign, resolved) in rows_data {
        let card = if let Some(c) = card_cache.get(&iid) {
            c.clone()
        } else {
            let c = item_card(&conn, iid)?.unwrap_or(Value::Null);
            card_cache.insert(iid, c.clone());
            c
        };
        let evidence = match rname.as_str() {
            "missing_cover" => json!({ "imageCount": img_c }),
            "missing_source" => json!({ "sourceSite": src_site, "sourceGone": src_gone }),
            "unlinked_model" => json!({ "itemAvatarCount": iav_c, "assetAvatarCount": aav_c }),
            _ => json!({ "missingAssetCount": miss_c }),
        };
        items.push(json!({
            "item": card,
            "rule": rname,
            "ignored": is_ign,
            "resolved": resolved,
            "evidence": evidence,
        }));
    }
    Ok(Json(json!({ "total": total, "counts": counts, "items": items })))
}

async fn get_cleanup_ignores(
    State(state): State<AppState>,
    Query(q): Query<HashMap<String, String>>,
) -> ApiResult<Json<Value>> {
    let policy = parse_policy(q.get("localSourcePolicy").map(|s| s.as_str()))?;
    let resolved = match q.get("resolved").map(|s| s.as_str()) {
        None | Some("") | Some("any") => "any",
        Some("true") => "true",
        Some("false") => "false",
        Some(other) => return Err(ApiError(AppError::invalid(format!("resolved 非法：{other}")))),
    };
    let limit = q
        .get("limit")
        .and_then(|s| s.parse::<i64>().ok())
        .unwrap_or(50)
        .clamp(1, 200);
    let offset = q
        .get("offset")
        .and_then(|s| s.parse::<i64>().ok())
        .unwrap_or(0)
        .max(0);
    let hit_sql = all_rules_hit_sql(policy);
    let inner = format!(
        "SELECT ci.item_id, ci.rule, ci.note, ci.ignored_at, i.title, i.status, ({hit_sql}) AS hit \
         FROM cleanup_ignores ci JOIN items i ON i.id = ci.item_id"
    );
    let where_sql = match resolved {
        "true" => " WHERE x.hit = 0",
        "false" => " WHERE x.hit = 1",
        _ => "",
    };
    let conn = state.db.conn()?;
    let total: i64 = conn.query_row(
        &format!("SELECT COUNT(*) FROM ({inner}) x{where_sql}"),
        [],
        |r| r.get(0),
    )?;
    let mut stmt = conn.prepare(&format!(
        "SELECT item_id, rule, note, ignored_at, title, status, hit FROM ({inner}) x{where_sql} \
         ORDER BY x.ignored_at DESC, x.item_id ASC, x.rule ASC LIMIT ?1 OFFSET ?2"
    ))?;
    let ignores: Vec<Value> = stmt
        .query_map(params![limit, offset], |r| {
            let iid: i64 = r.get(0)?;
            Ok(json!({
                "itemId": iid,
                "rule": r.get::<_, String>(1)?,
                "note": r.get::<_, Option<String>>(2)?,
                "ignoredAt": r.get::<_, String>(3)?,
                "resolved": r.get::<_, i64>(6)? != 1,
                "item": {
                    "id": iid,
                    "title": r.get::<_, String>(4)?,
                    "status": r.get::<_, String>(5)?,
                }
            }))
        })?
        .filter_map(|x| x.ok())
        .collect();
    Ok(Json(json!({ "total": total, "ignores": ignores })))
}

async fn post_cleanup_ignore(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    let obj = as_object(&body, "请求体必须是对象")?;
    let item_id = parse_pos_i64_val(obj.get("itemId"), "itemId")?;
    let rule = validate_rule(
        obj.get("rule")
            .and_then(|v| v.as_str())
            .ok_or_else(|| AppError::invalid("rule 非法"))?,
    )?;
    let note = match obj.get("note") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) if s.chars().count() <= 500 => Some(s.clone()),
        Some(Value::String(_)) => return Err(ApiError(AppError::invalid("note 最长 500 字符"))),
        _ => return Err(ApiError(AppError::invalid("note 必须是字符串"))),
    };

    let conn = state.db.conn()?;
    let exists: Option<i64> = conn
        .query_row("SELECT id FROM items WHERE id = ?1", [item_id], |r| r.get(0))
        .optional()?;
    if exists.is_none() {
        return Err(ApiError(AppError::not_found(format!("条目不存在：{item_id}"))));
    }
    let at = now_iso();
    conn.execute(
        "INSERT INTO cleanup_ignores(item_id, rule, note, ignored_at) VALUES (?1, ?2, ?3, ?4) \
         ON CONFLICT(item_id, rule) DO UPDATE SET note = excluded.note, ignored_at = excluded.ignored_at",
        params![item_id, rule, note, at],
    )?;
    write_audit_log(
        &conn,
        "user",
        "cleanup.ignore.upsert",
        "item",
        Some(&item_id.to_string()),
        None,
        Some(json!({ "rule": rule, "note": note, "ignoredAt": at })),
    );
    let hit_sql = all_rules_hit_sql("include_local");
    let ignore = conn.query_row(
        &format!(
            "SELECT ci.item_id, ci.rule, ci.note, ci.ignored_at, i.title, i.status, ({hit_sql}) \
             FROM cleanup_ignores ci JOIN items i ON i.id = ci.item_id \
             WHERE ci.item_id = ?1 AND ci.rule = ?2"
        ),
        params![item_id, rule],
        |r| {
            let iid: i64 = r.get(0)?;
            Ok(json!({
                "itemId": iid,
                "rule": r.get::<_, String>(1)?,
                "note": r.get::<_, Option<String>>(2)?,
                "ignoredAt": r.get::<_, String>(3)?,
                "resolved": r.get::<_, i64>(6)? != 1,
                "item": {
                    "id": iid,
                    "title": r.get::<_, String>(4)?,
                    "status": r.get::<_, String>(5)?,
                }
            }))
        },
    )?;
    Ok(Json(json!({ "ignore": ignore })))
}

async fn delete_cleanup_ignore(
    State(state): State<AppState>,
    Path((item_id_str, rule_str)): Path<(String, String)>,
) -> ApiResult<Json<Value>> {
    let item_id = parse_pos_i64_str(&item_id_str, "itemId")?;
    let rule = validate_rule(&rule_str)?;
    let conn = state.db.conn()?;
    let changed = conn.execute(
        "DELETE FROM cleanup_ignores WHERE item_id = ?1 AND rule = ?2",
        params![item_id, rule],
    )?;
    if changed > 0 {
        write_audit_log(
            &conn,
            "user",
            "cleanup.ignore.delete",
            "item",
            Some(&item_id.to_string()),
            Some(json!({ "rule": rule })),
            None,
        );
    }
    Ok(Json(json!({ "removed": if changed > 0 { 1 } else { 0 } })))
}

fn validate_cleanup_filter(raw: &Value) -> Result<Value, AppError> {
    let obj = as_object(raw, "filter 必须是对象")?;
    const ALLOWED: &[&str] = &[
        "rule",
        "q",
        "avatarIds",
        "categoryIds",
        "ignored",
        "localSourcePolicy",
        "sort",
        "limit",
    ];
    for k in obj.keys() {
        if !ALLOWED.contains(&k.as_str()) {
            return Err(AppError::invalid(format!("filter 未知字段：{k}")));
        }
    }
    let policy = parse_policy(obj.get("localSourcePolicy").and_then(|v| v.as_str()))?;
    let mut out = serde_json::Map::new();
    out.insert("localSourcePolicy".to_string(), json!(policy));
    if let Some(v) = obj.get("rule") {
        let r = validate_rule(v.as_str().ok_or_else(|| AppError::invalid("rule 非法"))?)?;
        out.insert("rule".to_string(), json!(r));
    }
    if let Some(v) = obj.get("q") {
        let q = v
            .as_str()
            .ok_or_else(|| AppError::invalid("q 必须是字符串"))?
            .trim();
        if q.chars().count() > 200 {
            return Err(AppError::invalid("q 最长 200 字符"));
        }
        out.insert("q".to_string(), json!(q));
    }
    if let Some(v) = obj.get("avatarIds") {
        let arr = v
            .as_array()
            .ok_or_else(|| AppError::invalid("avatarIds 必须是数组"))?;
        if arr.len() > 50 {
            return Err(AppError::invalid("avatarIds 最多 50 个"));
        }
        let mut ids = Vec::with_capacity(arr.len());
        for x in arr {
            ids.push(parse_pos_i64_val(Some(x), "avatarIds[]")?);
        }
        out.insert("avatarIds".to_string(), json!(ids));
    }
    if let Some(v) = obj.get("categoryIds") {
        let arr = v
            .as_array()
            .ok_or_else(|| AppError::invalid("categoryIds 必须是数组"))?;
        if arr.len() > 50 {
            return Err(AppError::invalid("categoryIds 最多 50 个"));
        }
        let mut cats = Vec::with_capacity(arr.len());
        for x in arr {
            let s = x
                .as_str()
                .ok_or_else(|| AppError::invalid("categoryIds[] 必须是字符串"))?
                .trim();
            if s.is_empty() {
                return Err(AppError::invalid("categoryIds[] 不能为空"));
            }
            cats.push(s.to_string());
        }
        out.insert("categoryIds".to_string(), json!(cats));
    }
    if let Some(v) = obj.get("ignored") {
        let s = v.as_str().ok_or_else(|| AppError::invalid("ignored 非法"))?;
        if !matches!(s, "hide" | "show" | "only") {
            return Err(AppError::invalid(format!("ignored 非法：{s}")));
        }
        out.insert("ignored".to_string(), json!(s));
    }
    if let Some(v) = obj.get("sort") {
        let s = v.as_str().ok_or_else(|| AppError::invalid("sort 非法"))?;
        if !matches!(s, "updated" | "title") {
            return Err(AppError::invalid(format!("sort 非法：{s}")));
        }
        out.insert("sort".to_string(), json!(s));
    }
    if let Some(v) = obj.get("limit") {
        let n = v
            .as_i64()
            .ok_or_else(|| AppError::invalid("limit 必须是 1..200 的整数"))?;
        if !(1..=200).contains(&n) {
            return Err(AppError::invalid("limit 必须是 1..200 的整数"));
        }
        out.insert("limit".to_string(), json!(n));
    }
    Ok(Value::Object(out))
}

fn read_filter_row(conn: &Connection, id: i64) -> Result<Value, AppError> {
    conn.query_row(
        "SELECT id, name, filter_json, version, created_at, updated_at FROM cleanup_saved_filters WHERE id = ?1",
        [id],
        |r| {
            let fjson: String = r.get(2)?;
            Ok(json!({
                "id": r.get::<_, i64>(0)?,
                "name": r.get::<_, String>(1)?,
                "filter": serde_json::from_str::<Value>(&fjson).unwrap_or(Value::Null),
                "version": r.get::<_, i64>(3)?,
                "createdAt": r.get::<_, String>(4)?,
                "updatedAt": r.get::<_, String>(5)?,
            }))
        },
    )
    .optional()
    .map_err(|e| AppError::internal(e.to_string()))?
    .ok_or_else(|| AppError::not_found(format!("筛选不存在：{id}")))
}

async fn get_cleanup_filters(State(state): State<AppState>) -> ApiResult<Json<Value>> {
    let conn = state.db.conn()?;
    let mut stmt = conn.prepare(
        "SELECT id, name, filter_json, version, created_at, updated_at \
         FROM cleanup_saved_filters ORDER BY name COLLATE NOCASE ASC, id ASC",
    )?;
    let filters: Vec<Value> = stmt
        .query_map([], |r| {
            let fjson: String = r.get(2)?;
            Ok(json!({
                "id": r.get::<_, i64>(0)?,
                "name": r.get::<_, String>(1)?,
                "filter": serde_json::from_str::<Value>(&fjson).unwrap_or(Value::Null),
                "version": r.get::<_, i64>(3)?,
                "createdAt": r.get::<_, String>(4)?,
                "updatedAt": r.get::<_, String>(5)?,
            }))
        })?
        .filter_map(|x| x.ok())
        .collect();
    Ok(Json(json!({ "filters": filters })))
}

async fn post_cleanup_filter(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> ApiResult<Response> {
    let obj = as_object(&body, "请求体必须是对象")?;
    let name = obj
        .get("name")
        .and_then(|v| v.as_str())
        .ok_or_else(|| AppError::invalid("name 必须是字符串"))?
        .trim()
        .to_string();
    let nlen = name.chars().count();
    if !(1..=80).contains(&nlen) {
        return Err(ApiError(AppError::invalid("name 长度必须 1..80")));
    }
    let filter_val = obj
        .get("filter")
        .ok_or_else(|| AppError::invalid("filter 必须是对象"))?;
    let validated = validate_cleanup_filter(filter_val)?;
    let conn = state.db.conn()?;
    let at = now_iso();
    let res = conn.execute(
        "INSERT INTO cleanup_saved_filters(name, filter_json, version, created_at, updated_at) \
         VALUES (?1, ?2, 1, ?3, ?3)",
        params![name, validated.to_string(), at],
    );
    if let Err(e) = res {
        if e.to_string().contains("UNIQUE") {
            return Err(ApiError(AppError::conflict(format!("筛选名称已存在：{name}"))));
        }
        return Err(ApiError(AppError::internal(e.to_string())));
    }
    let id = conn.last_insert_rowid();
    write_audit_log(
        &conn,
        "user",
        "cleanup.filter.create",
        "cleanup_saved_filter",
        Some(&id.to_string()),
        None,
        Some(json!({ "name": name, "filter": validated })),
    );
    let row = read_filter_row(&conn, id)?;
    Ok((StatusCode::CREATED, Json(json!({ "filter": row }))).into_response())
}

async fn patch_cleanup_filter(
    State(state): State<AppState>,
    Path(id_str): Path<String>,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    let fid = parse_pos_i64_str(&id_str, "id")?;
    let obj = as_object(&body, "请求体必须是对象")?;
    let expected = parse_pos_i64_val(obj.get("expectedVersion"), "expectedVersion")?;
    let conn = state.db.conn()?;
    let existing: Option<(String, String, i64)> = conn
        .query_row(
            "SELECT name, filter_json, version FROM cleanup_saved_filters WHERE id = ?1",
            [fid],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;
    let Some((cur_name, cur_filter, cur_ver)) = existing else {
        return Err(ApiError(AppError::not_found(format!("筛选不存在：{fid}"))));
    };
    if cur_ver != expected {
        return Err(ApiError(AppError::conflict(format!(
            "筛选版本冲突：期望 {expected}，实际 {cur_ver}"
        ))));
    }
    let next_name = if let Some(v) = obj.get("name") {
        let s = v
            .as_str()
            .ok_or_else(|| AppError::invalid("name 必须是字符串"))?
            .trim()
            .to_string();
        if !(1..=80).contains(&s.chars().count()) {
            return Err(ApiError(AppError::invalid("name 长度必须 1..80")));
        }
        s
    } else {
        cur_name
    };
    let next_filter = if let Some(v) = obj.get("filter") {
        validate_cleanup_filter(v)?.to_string()
    } else {
        cur_filter
    };
    let res = conn.execute(
        "UPDATE cleanup_saved_filters SET name = ?1, filter_json = ?2, version = version + 1, updated_at = ?3 \
         WHERE id = ?4 AND version = ?5",
        params![next_name, next_filter, now_iso(), fid, expected],
    );
    match res {
        Ok(0) => return Err(ApiError(AppError::conflict("筛选版本冲突"))),
        Err(e) if e.to_string().contains("UNIQUE") => {
            return Err(ApiError(AppError::conflict("筛选名称已存在")));
        }
        Err(e) => return Err(ApiError(AppError::internal(e.to_string()))),
        Ok(_) => {}
    }
    let after = read_filter_row(&conn, fid)?;
    Ok(Json(json!({ "filter": after })))
}

async fn delete_cleanup_filter(
    State(state): State<AppState>,
    Path(id_str): Path<String>,
) -> ApiResult<Json<Value>> {
    let fid = parse_pos_i64_str(&id_str, "id")?;
    let conn = state.db.conn()?;
    let changed = conn.execute("DELETE FROM cleanup_saved_filters WHERE id = ?1", [fid])?;
    Ok(Json(json!({ "deleted": if changed > 0 { 1 } else { 0 } })))
}

// ---------- safe-cleanup ----------

#[derive(Clone)]
struct CleanupSnap {
    asset_id: i64,
    item_id: i64,
    path: String,
    size: i64,
    mtime: Option<String>,
    sha256: String,
    keeper_id: i64,
}

struct CleanupPreviewEntry {
    created_at: Instant,
    candidates: HashMap<i64, CleanupSnap>,
}

fn safe_cleanup_store() -> &'static Mutex<HashMap<String, CleanupPreviewEntry>> {
    static STORE: OnceLock<Mutex<HashMap<String, CleanupPreviewEntry>>> = OnceLock::new();
    STORE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn asset_dependencies(conn: &Connection, asset_id: i64, item_id: i64) -> (Value, Vec<&'static str>) {
    let mut blockers = Vec::new();
    let project_refs: Vec<Value> = conn
        .prepare(
            "SELECT p.id, p.name, p.path, r.file_path, r.guid, r.scanned_at \
             FROM project_refs r JOIN projects p ON p.id = r.project_id \
             WHERE r.asset_id = ?1 OR (r.item_id = ?2 AND r.asset_id IS NULL) \
             ORDER BY r.scanned_at DESC LIMIT 20",
        )
        .ok()
        .and_then(|mut s| {
            s.query_map(params![asset_id, item_id], |r| {
                Ok(json!({
                    "projectId": r.get::<_, i64>(0)?,
                    "projectName": r.get::<_, String>(1)?,
                    "projectPath": r.get::<_, String>(2)?,
                    "filePath": r.get::<_, Option<String>>(3)?,
                    "guid": r.get::<_, String>(4)?,
                    "scannedAt": r.get::<_, String>(5)?,
                }))
            })
            .ok()
            .map(|it| it.filter_map(|x| x.ok()).collect())
        })
        .unwrap_or_default();
    let imports: Vec<Value> = conn
        .prepare(
            "SELECT p.id, p.name, p.path, pi.imported_at \
             FROM project_imports pi JOIN projects p ON p.id = pi.project_id \
             WHERE pi.asset_id = ?1 OR (pi.item_id = ?2 AND pi.asset_id IS NULL) \
             ORDER BY pi.imported_at DESC LIMIT 20",
        )
        .ok()
        .and_then(|mut s| {
            s.query_map(params![asset_id, item_id], |r| {
                Ok(json!({
                    "projectId": r.get::<_, i64>(0)?,
                    "projectName": r.get::<_, String>(1)?,
                    "projectPath": r.get::<_, String>(2)?,
                    "importedAt": r.get::<_, String>(3)?,
                }))
            })
            .ok()
            .map(|it| it.filter_map(|x| x.ok()).collect())
        })
        .unwrap_or_default();
    let active_tasks: Vec<Value> = conn
        .prepare(
            "SELECT id, state, stage FROM index_tasks \
             WHERE asset_id = ?1 AND state IN ('queued','running','waiting_retry') LIMIT 10",
        )
        .ok()
        .and_then(|mut s| {
            s.query_map([asset_id], |r| {
                Ok(json!({
                    "id": r.get::<_, i64>(0)?,
                    "state": r.get::<_, String>(1)?,
                    "stage": r.get::<_, String>(2)?,
                }))
            })
            .ok()
            .map(|it| it.filter_map(|x| x.ok()).collect())
        })
        .unwrap_or_default();
    let saved_loadouts: Vec<Value> = conn
        .prepare(
            "SELECT l.id, l.name, li.state FROM loadout_items li \
             JOIN loadouts l ON l.id = li.loadout_id JOIN assets a ON a.item_id = li.item_id \
             WHERE a.id = ?1 AND li.deleted_at IS NULL ORDER BY l.id LIMIT 20",
        )
        .ok()
        .and_then(|mut s| {
            s.query_map([asset_id], |r| {
                Ok(json!({
                    "loadoutId": r.get::<_, i64>(0)?,
                    "loadoutName": r.get::<_, String>(1)?,
                    "state": r.get::<_, String>(2)?,
                }))
            })
            .ok()
            .map(|it| it.filter_map(|x| x.ok()).collect())
        })
        .unwrap_or_default();
    let has_units = conn
        .query_row("SELECT 1 FROM asset_units WHERE asset_id = ?1 LIMIT 1", [asset_id], |r| {
            r.get::<_, i64>(0)
        })
        .optional()
        .ok()
        .flatten()
        .is_some();
    let has_rel = conn
        .query_row(
            "SELECT 1 FROM unit_relations r JOIN asset_units u ON u.id IN (r.from_unit_id, r.to_unit_id) \
             WHERE u.asset_id = ?1 LIMIT 1",
            [asset_id],
            |r| r.get::<_, i64>(0),
        )
        .optional()
        .ok()
        .flatten()
        .is_some();
    let has_ver = conn
        .query_row(
            "SELECT 1 FROM asset_version_links WHERE state = 'confirmed' AND (asset_a_id = ?1 OR asset_b_id = ?1) LIMIT 1",
            [asset_id],
            |r| r.get::<_, i64>(0),
        )
        .optional()
        .ok()
        .flatten()
        .is_some();
    let has_plan = conn
        .query_row(
            "SELECT 1 FROM import_plan_items i JOIN import_plans p ON p.id = i.plan_id \
             WHERE i.asset_id = ?1 AND p.status IN ('queued','running') LIMIT 1",
            [asset_id],
            |r| r.get::<_, i64>(0),
        )
        .optional()
        .ok()
        .flatten()
        .is_some();

    if !project_refs.is_empty() {
        blockers.push("project_guid_reference");
    }
    if !imports.is_empty() {
        blockers.push("project_import_record");
    }
    if !active_tasks.is_empty() {
        blockers.push("active_index_task");
    }
    if !saved_loadouts.is_empty() {
        blockers.push("saved_loadout_reference");
    }
    if has_rel {
        blockers.push("indexed_structure_dependency");
    }
    if has_ver {
        blockers.push("confirmed_version_link");
    }
    if has_plan {
        blockers.push("active_import_plan");
    }
    let deps = json!({
        "projectRefs": project_refs,
        "imports": imports,
        "activeTasks": active_tasks,
        "savedLoadouts": saved_loadouts,
        "hasIndexedUnits": has_units,
        "hasUnitRelations": has_rel,
        "blockers": blockers,
    });
    (deps, blockers)
}

fn stat_matches(path: &str, size: i64, mtime: Option<&str>, container: &str) -> bool {
    if container == "dir" {
        return false;
    }
    let Some(expected_mtime) = mtime else {
        return false;
    };
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return false;
    };
    meta.is_file()
        && !meta.file_type().is_symlink()
        && meta.len() as i64 == size
        && meta.modified().ok().map(system_time_iso).as_deref() == Some(expected_mtime)
}

async fn post_safe_cleanup_preview(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    let view = body
        .get("view")
        .and_then(|v| v.as_str())
        .unwrap_or("duplicates");
    if view != "duplicates" && view != "unused" {
        return Err(ApiError(AppError::invalid(
            "view must be duplicates or unused.",
        )));
    }
    const MAX_ASSETS: i64 = 5000;
    const MAX_CANDIDATES: usize = 1000;

    let conn = state.db.conn()?;
    let total: i64 = conn.query_row(
        "SELECT COUNT(*) FROM assets a JOIN items i ON i.id = a.item_id WHERE a.status = 'present' AND i.status <> 'trashed'",
        [],
        |r| r.get(0),
    )?;
    let mut stmt = conn.prepare(
        "SELECT a.id, a.item_id, a.path, a.size, a.mtime, a.container, a.sha256, a.sha256_state, i.title \
         FROM assets a JOIN items i ON i.id = a.item_id \
         WHERE a.status = 'present' AND i.status <> 'trashed' ORDER BY a.id LIMIT ?1",
    )?;
    let rows: Vec<(i64, i64, String, i64, Option<String>, String, Option<String>, String, String)> =
        stmt.query_map([MAX_ASSETS], |r| {
            Ok((
                r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?,
                r.get(5)?, r.get(6)?, r.get(7)?, r.get(8)?,
            ))
        })?
        .filter_map(|x| x.ok())
        .collect();
    let examined = rows.len();
    let hash_eligible = rows
        .iter()
        .filter(|r| r.5 != "dir" && r.7 == "ok" && r.6.as_deref().map(is_hex64).unwrap_or(false))
        .count();

    let mut candidates = Vec::new();
    let mut selected: HashMap<i64, CleanupSnap> = HashMap::new();
    let mut stat_matched = 0usize;
    let mut truncated = false;

    if view == "duplicates" {
        let mut buckets: HashMap<String, Vec<usize>> = HashMap::new();
        for (idx, r) in rows.iter().enumerate() {
            if r.5 != "dir" && r.7 == "ok" {
                if let Some(sha) = r.6.as_deref() {
                    if is_hex64(sha) {
                        buckets
                            .entry(format!("{}:{}", r.3, sha.to_ascii_lowercase()))
                            .or_default()
                            .push(idx);
                    }
                }
            }
        }
        for group in buckets.values() {
            if group.len() < 2 {
                continue;
            }
            let mut valid = Vec::new();
            for &idx in group {
                let r = &rows[idx];
                if stat_matches(&r.2, r.3, r.4.as_deref(), &r.5) {
                    valid.push(idx);
                    stat_matched += 1;
                }
            }
            if valid.len() < 2 {
                continue;
            }
            let members: Vec<_> = valid
                .iter()
                .map(|&idx| {
                    let r = &rows[idx];
                    let (deps, blockers) = asset_dependencies(&conn, r.0, r.1);
                    (idx, deps, blockers)
                })
                .collect();
            let keeper_idx = members
                .iter()
                .find(|(_, _, b)| !b.is_empty())
                .map(|(i, _, _)| *i)
                .unwrap_or(members[0].0);
            let keeper = &rows[keeper_idx];
            for (idx, deps, blockers) in members {
                if idx == keeper_idx {
                    continue;
                }
                let r = &rows[idx];
                let eligible = blockers.is_empty();
                let sha_low = r.6.as_deref().unwrap_or("").to_ascii_lowercase();
                candidates.push(json!({
                    "assetId": r.0,
                    "itemId": r.1,
                    "title": r.8,
                    "path": r.2,
                    "size": r.3,
                    "mtime": r.4,
                    "sha256": sha_low,
                    "keeperAssetId": keeper.0,
                    "keeperPath": keeper.2,
                    "evidenceLevel": "filesystem_stat_and_catalog_digest",
                    "reasons": ["possible_duplicate_cached_digest"],
                    "blockers": blockers,
                    "dependencies": deps,
                    "executable": eligible,
                    "canTrash": eligible,
                }));
                if eligible {
                    selected.insert(
                        r.0,
                        CleanupSnap {
                            asset_id: r.0,
                            item_id: r.1,
                            path: r.2.clone(),
                            size: r.3,
                            mtime: r.4.clone(),
                            sha256: sha_low,
                            keeper_id: keeper.0,
                        },
                    );
                }
            }
        }
    } else {
        for r in &rows {
            if candidates.len() >= MAX_CANDIDATES {
                truncated = true;
                break;
            }
            if !stat_matches(&r.2, r.3, r.4.as_deref(), &r.5) {
                continue;
            }
            let (deps, blockers) = asset_dependencies(&conn, r.0, r.1);
            if !blockers.is_empty() {
                continue;
            }
            candidates.push(json!({
                "assetId": r.0,
                "itemId": r.1,
                "title": r.8,
                "path": r.2,
                "size": r.3,
                "mtime": r.4,
                "evidenceLevel": "catalog_only_no_known_refs",
                "reasons": ["no_known_usage_reference"],
                "blockers": ["usage_coverage_unknown"],
                "dependencies": deps,
                "executable": false,
                "canTrash": false,
            }));
        }
    }

    let candidate_total = candidates.len();
    if candidates.len() > MAX_CANDIDATES {
        truncated = true;
        candidates.truncate(MAX_CANDIDATES);
        let shown: HashSet<i64> = candidates
            .iter()
            .filter_map(|c| c.get("assetId").and_then(|v| v.as_i64()))
            .collect();
        selected.retain(|k, _| shown.contains(k));
    }

    let token = Uuid::new_v4().simple().to_string();
    if let Ok(mut store) = safe_cleanup_store().lock() {
        store.retain(|_, v| v.created_at.elapsed() < Duration::from_secs(15 * 60));
        if store.len() >= 32 {
            if let Some(k) = store.keys().next().cloned() {
                store.remove(&k);
            }
        }
        store.insert(
            token.clone(),
            CleanupPreviewEntry {
                created_at: Instant::now(),
                candidates: selected,
            },
        );
    }

    let mut out = json!({
        "token": token,
        "view": view,
        "generatedAt": now_iso(),
        "coverage": {
            "totalAssets": total,
            "examined": examined,
            "hashEligible": hash_eligible,
            "statMatched": stat_matched,
            "skipped": (total as usize).saturating_sub(examined),
            "candidatesReturned": candidates.len(),
            "candidateTotal": candidate_total,
            "candidatesTruncated": truncated,
            "complete": total <= MAX_ASSETS,
            "evidenceScope": "catalogued_assets_only",
        },
        "candidates": candidates,
        "notes": {
            "unused": "在已登记的范围内暂无使用证据，工程扫描可能不完整或已过时。",
            "orphanFiles": "未登记文件请通过库目录单独检查。",
            "deletion": "清理会将文件记录移入回收站，原文件保留在原路径。",
        }
    });
    if view == "unused" {
        out["conclusion"] = json!("unknown");
    }
    Ok(Json(out))
}

async fn post_safe_cleanup_orphans(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    let root_id = parse_pos_i64_val(body.get("rootId"), "rootId")?;
    let (root_path, known_norms) = {
        let conn = state.db.conn()?;
        let root_path: Option<(String, i64)> = conn
            .query_row(
                "SELECT path, enabled FROM library_roots WHERE id = ?1",
                [root_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        let Some((root_path, enabled)) = root_path else {
            return Err(ApiError(AppError::invalid("请选择已启用的素材库目录")));
        };
        if enabled == 0 {
            return Err(ApiError(AppError::invalid("请选择已启用的素材库目录")));
        }
        let mut known_norms: HashSet<String> = HashSet::new();
        {
            let mut stmt = conn.prepare("SELECT path_norm FROM assets WHERE status <> 'trashed'")?;
            for n in stmt.query_map([], |r| r.get::<_, String>(0))?.flatten() {
                known_norms.insert(n);
            }
        }
        (root_path, known_norms)
    };
    let canonical = tokio::fs::canonicalize(&root_path)
        .await
        .map_err(|_| AppError::conflict("素材库目录已变动或暂时无法访问"))?;

    let mut files = Vec::new();
    let mut scanned = 0usize;
    let mut complete = true;
    let deadline = Instant::now() + Duration::from_secs(15);
    for entry in walkdir::WalkDir::new(&canonical).follow_links(false) {
        if scanned >= 50_000 || files.len() >= 1000 || Instant::now() >= deadline {
            complete = false;
            break;
        }
        let Ok(e) = entry else {
            complete = false;
            continue;
        };
        if !e.file_type().is_file() {
            continue;
        }
        scanned += 1;
        let path_str = e.path().to_string_lossy().to_string();
        let norm = pathnorm::path_key(&path_str);
        if known_norms.contains(&norm) {
            continue;
        }
        let size = e.metadata().map(|m| m.len() as i64).unwrap_or(0);
        files.push(json!({ "path": path_str, "size": size }));
    }

    Ok(Json(json!({
        "files": files,
        "scanned": scanned,
        "complete": complete,
        "rootId": root_id,
        "evidenceLevel": "unregistered_regular_file_candidate",
        "note": "仅列出未登记文件供核对。",
    })))
}

async fn post_safe_cleanup_execute(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    let obj = as_object(&body, "Provide a preview token and assetIds.")?;
    let token = obj
        .get("token")
        .and_then(|v| v.as_str())
        .ok_or_else(|| AppError::invalid("Provide a preview token and assetIds."))?;
    let raw_ids = obj
        .get("assetIds")
        .and_then(|v| v.as_array())
        .ok_or_else(|| AppError::invalid("Provide a preview token and assetIds."))?;
    let mut ids = Vec::with_capacity(raw_ids.len());
    let mut seen = HashSet::new();
    for v in raw_ids {
        let id = parse_pos_i64_val(Some(v), "assetIds[]")?;
        if !seen.insert(id) {
            return Err(ApiError(AppError::invalid(
                "请选择 1 到 100 条不同的文件记录",
            )));
        }
        ids.push(id);
    }
    if ids.is_empty() || ids.len() > 100 {
        return Err(ApiError(AppError::invalid(
            "请选择 1 到 100 条不同的文件记录",
        )));
    }

    let snaps: Vec<(i64, Option<CleanupSnap>)> = {
        let mut store = safe_cleanup_store()
            .lock()
            .map_err(|_| AppError::internal("cleanup lock failed"))?;
        let Some(entry) = store.get_mut(token) else {
            return Err(ApiError(
                AppError::conflict("清理预览已过期，请重新检查")
                    .with_details(json!({ "code": "CLEANUP_STALE" })),
            ));
        };
        if entry.created_at.elapsed() > Duration::from_secs(15 * 60) {
            store.remove(token);
            return Err(ApiError(
                AppError::conflict("清理预览已过期，请重新检查")
                    .with_details(json!({ "code": "CLEANUP_STALE" })),
            ));
        }
        ids.iter()
            .map(|&id| (id, entry.candidates.remove(&id)))
            .collect()
    };

    let mut results = Vec::new();
    let mut undo_ids = Vec::new();
    for (id, snap_opt) in snaps {
        let Some(snap) = snap_opt else {
            results.push(json!({ "assetId": id, "ok": false, "reasonCode": "not_executable_in_preview" }));
            continue;
        };
        let verify = sha256_file(std::path::Path::new(&snap.path));
        match verify {
            Ok((actual_sha, actual_bytes))
                if actual_bytes as i64 == snap.size && actual_sha == snap.sha256 => {}
            _ => {
                results.push(json!({
                    "assetId": id, "ok": false, "reasonCode": "file_changed",
                    "reason": "文件已变化或内容指纹不符，请重新检查"
                }));
                continue;
            }
        }
        if let Some(ref exp_mtime) = snap.mtime {
            let cur_mtime = tokio::fs::symlink_metadata(&snap.path)
                .await
                .ok()
                .and_then(|m| m.modified().ok())
                .map(system_time_iso);
            if cur_mtime.as_deref() != Some(exp_mtime.as_str()) {
                results.push(json!({
                    "assetId": id, "ok": false, "reasonCode": "file_changed",
                    "reason": "文件已变化或内容指纹不符，请重新检查"
                }));
                continue;
            }
        }
        let keeper_path: Option<String> = {
            let conn = state.db.conn()?;
            conn.query_row(
                "SELECT a.path FROM assets a JOIN items i ON i.id = a.item_id \
                 WHERE a.id = ?1 AND a.status = 'present' AND i.status <> 'trashed' \
                   AND a.size = ?2 AND LOWER(a.sha256) = ?3",
                params![snap.keeper_id, snap.size, snap.sha256],
                |r| r.get(0),
            )
            .optional()?
        };
        let keeper_verified = match keeper_path.clone() {
            Some(kp) => {
                let exp_size = snap.size;
                let exp_sha = snap.sha256.clone();
                tokio::task::spawn_blocking(move || {
                    matches!(
                        sha256_file(std::path::Path::new(&kp)),
                        Ok((k_sha, k_bytes)) if k_bytes as i64 == exp_size && k_sha == exp_sha
                    )
                })
                .await
                .unwrap_or(false)
            }
            None => false,
        };
        if !keeper_verified {
            results.push(json!({
                "assetId": id, "ok": false, "reasonCode": "duplicate_evidence_changed",
                "reason": "要保留的副本在磁盘上不存在、已变更或内容不符，已中止清理以防丢失唯一副本"
            }));
            continue;
        }
        let mut conn = state.db.conn()?;
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let keeper_still_valid: bool = tx
            .query_row(
                "SELECT 1 FROM assets a JOIN items i ON i.id = a.item_id \
                 WHERE a.id = ?1 AND a.status = 'present' AND i.status <> 'trashed' \
                   AND a.size = ?2 AND LOWER(a.sha256) = ?3 AND a.path = ?4",
                params![snap.keeper_id, snap.size, snap.sha256, keeper_path.as_deref().unwrap_or("")],
                |_| Ok(true),
            )
            .optional()?
            .unwrap_or(false);
        if !keeper_still_valid {
            results.push(json!({
                "assetId": id, "ok": false, "reasonCode": "duplicate_evidence_changed",
                "reason": "要保留的副本在磁盘上不存在、已变更或内容不符，已中止清理以防丢失唯一副本"
            }));
            continue;
        }
        let (_, blockers) = asset_dependencies(&tx, snap.asset_id, snap.item_id);
        if !blockers.is_empty() {
            results.push(json!({
                "assetId": id, "ok": false, "reasonCode": "dependency_appeared",
                "reason": "该文件已有依赖或导入记录"
            }));
            continue;
        }
        let changed = tx.execute(
            "UPDATE assets SET status = 'trashed' WHERE id = ?1 AND status = 'present' AND item_id = ?2 AND size = ?3",
            params![id, snap.item_id, snap.size],
        )?;
        if changed == 0 {
            results.push(json!({
                "assetId": id, "ok": false, "reasonCode": "safety_recheck_failed",
                "reason": "文件登记已被其他操作更新"
            }));
            continue;
        }
        let payload = json!({
            "version": 1,
            "kind": "safe_cleanup",
            "label": "移入回收站：重复文件记录",
            "changes": [{
                "table": "assets",
                "key": { "id": id },
                "before": { "status": "present" },
                "after": { "status": "trashed" },
                "columns": ["status"],
            }]
        });
        tx.execute(
            "INSERT INTO undo_operations(kind, label, created_at, status, payload_json) VALUES ('safe_cleanup', '移入回收站：重复文件记录', ?1, 'available', ?2)",
            params![now_iso(), payload.to_string()],
        )?;
        let undo_id = tx.last_insert_rowid();
        crate::routes::domain_a::common::prune_undo_operations(&tx);
        write_audit_log(
            &tx,
            "user",
            "asset.safe_cleanup",
            "asset",
            Some(&id.to_string()),
            Some(json!({ "status": "present", "path": snap.path })),
            Some(json!({ "status": "trashed", "undoId": undo_id })),
        );
        tx.commit()?;
        undo_ids.push(undo_id);
        results.push(json!({ "assetId": id, "ok": true, "undoId": undo_id }));
    }

    Ok(Json(json!({
        "results": results,
        "undoIds": undo_ids,
        "undoRoute": "/api/undo",
    })))
}
