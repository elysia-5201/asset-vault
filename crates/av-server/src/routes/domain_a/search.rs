use super::common::*;
use crate::error::{ApiError, ApiResult};
use crate::state::AppState;
use av_core::error::AppError;
use av_core::search_query::{normalize_search, search_token, typo_keys};
use av_db::repo::now_iso;
use axum::extract::{Path, Query, State};
use axum::Json;
use regex::Regex;
use rusqlite::{params, types::Value as SqlVal, Connection};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};

pub async fn suggestions(
    State(state): State<AppState>,
    Query(q): Query<HashMap<String, String>>,
) -> ApiResult<Json<Value>> {
    let input = q.get("q").map(|s| s.as_str()).unwrap_or("");
    let raw = input.trim_start();
    let raw: String = raw.chars().take(512).collect();
    let fragment = raw.rsplit(char::is_whitespace).next().unwrap_or("");
    let prefix = &raw[..raw.len().saturating_sub(fragment.len())];
    let key = normalize_search(fragment);
    if key.is_empty() {
        return Ok(Json(json!({ "suggestions": [] })));
    }
    let conn = state.db.conn()?;
    let mut out: Vec<(String, String)> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let raw_trimmed = raw.trim().to_string();
    let push_unique = |out: &mut Vec<(String, String)>, seen: &mut HashSet<String>, query: String, label: String| {
        if query != raw_trimmed && seen.insert(query.clone()) {
            out.push((query, label));
        }
    };

    // Avatar prefix suggestions
    let avatar_prefix = key
        .strip_prefix("avatar:")
        .or_else(|| key.strip_prefix('@'))
        .unwrap_or(&key);
    if !avatar_prefix.is_empty() {
        if let Ok(mut stmt) = conn.prepare(
            "SELECT name FROM avatars UNION ALL SELECT alias FROM avatar_aliases",
        ) {
            if let Ok(rows) = stmt.query_map([], |r| r.get::<_, String>(0)) {
                let mut av_count = 0usize;
                for name in rows.flatten() {
                    let nk = normalize_search(&name);
                    if nk.starts_with(avatar_prefix) && av_count < 3 {
                        let qv = if nk.contains(' ') {
                            format!("{prefix}avatar:\"{nk}\"")
                        } else {
                            format!("{prefix}avatar:{nk}")
                        };
                        push_unique(&mut out, &mut seen, qv, format!("Avatar · {nk}"));
                        av_count += 1;
                    }
                }
            }
        }
    }

    // Custom lexicon suggestions
    if let Ok(mut stmt) = conn.prepare("SELECT concept_json FROM search_lexicon ORDER BY id") {
        if let Ok(rows) = stmt.query_map([], |r| r.get::<_, String>(0)) {
            for raw_json in rows.flatten() {
                if out.len() >= 6 {
                    break;
                }
                if let Ok(c) = serde_json::from_str::<Value>(&raw_json) {
                    let label = c.get("label").and_then(|v| v.as_str()).unwrap_or("");
                    let ctype = c.get("type").and_then(|v| v.as_str());
                    let matched = c
                        .get("words")
                        .and_then(|v| v.as_array())
                        .map(|arr| {
                            arr.iter().any(|w| {
                                w.as_str()
                                    .map(|s| normalize_search(s).starts_with(&key))
                                    .unwrap_or(false)
                            })
                        })
                        .unwrap_or(false);
                    if matched {
                        let val = match ctype {
                            Some(t) if !t.is_empty() => format!("type:{t}"),
                            _ => label.to_string(),
                        };
                        push_unique(&mut out, &mut seen, format!("{prefix}{val}"), label.to_string());
                    }
                }
            }
        }
    }

    // Title prefix + typo suggestions from FTS5
    if out.len() < 8 && key.chars().count() >= 2 {
        let like = format!("{}%", escape_like(&key));
        if let Ok(mut stmt) = conn.prepare(
            "SELECT title FROM items WHERE title LIKE ?1 ESCAPE '\\' AND status<>'trashed' ORDER BY title COLLATE NOCASE LIMIT 4",
        ) {
            if let Ok(rows) = stmt.query_map([&like], |r| r.get::<_, String>(0)) {
                for title in rows.flatten() {
                    let escaped = title.replace('"', "\\\"");
                    push_unique(&mut out, &mut seen, format!("{prefix}\"{escaped}\""), title);
                }
            }
        }
        let typos = typo_keys(&key);
        if out.len() < 8 && !typos.is_empty() {
            let match_expr = format!("typos : ({})", typos.join(" OR "));
            if let Ok(mut stmt) = conn.prepare(
                "SELECT i.title FROM search_terms_fts JOIN items i ON i.id=search_terms_fts.rowid \
                 WHERE search_terms_fts MATCH ?1 AND i.status<>'trashed' LIMIT 4",
            ) {
                if let Ok(rows) = stmt.query_map([&match_expr], |r| r.get::<_, String>(0)) {
                    for title in rows.flatten() {
                        let escaped = title.replace('"', "\\\"");
                        push_unique(&mut out, &mut seen, format!("{prefix}\"{escaped}\""), format!("可能相关 · {title}"));
                    }
                }
            }
        }
    }

    let suggestions: Vec<Value> = out
        .into_iter()
        .take(8)
        .map(|(query, label)| json!({ "query": query, "label": label }))
        .collect();
    Ok(Json(json!({ "suggestions": suggestions })))
}

fn decode_hex_token(tok: &str) -> Option<String> {
    let hex_part = tok.strip_prefix('x')?;
    if hex_part.is_empty() || hex_part.len() % 6 != 0 {
        return None;
    }
    let mut out = String::new();
    for i in (0..hex_part.len()).step_by(6) {
        let cp = u32::from_str_radix(&hex_part[i..i + 6], 16).ok()?;
        let ch = char::from_u32(cp)?;
        out.push(ch);
    }
    Some(out)
}

fn compute_facets(conn: &Connection, dimension: &str, q: &ItemQuery) -> Result<Vec<Value>, AppError> {
    let mut scope = q.clone();
    match dimension {
        "avatar" => scope.avatar_ids.clear(),
        "tag" => {
            scope.tag = None;
            scope.tag_names.clear();
        }
        "site" => scope.site = None,
        "status" => {
            scope.status = None;
            scope.include_trashed = true;
        }
        "format" => scope.container = None,
        "imported" => scope.imported = None,
        "favorite" => scope.favorite_only = false,
        _ => {}
    }
    let (where_sql, params) = build_where(conn, &scope, true);
    let (val_expr, from_extra) = match dimension {
        "avatar" => (
            "v.name",
            "JOIN item_avatars a ON a.item_id=i.id AND a.match<>'exclude' JOIN avatars v ON v.id=a.avatar_id",
        ),
        "author" => ("COALESCE(NULLIF(i.author,''),i.shop_name)", ""),
        "tag" | "color" | "style" => (
            "t.name",
            "JOIN item_tags it ON it.item_id=i.id JOIN tags t ON t.id=it.tag_id",
        ),
        "site" => ("i.source_site", ""),
        "status" => ("i.status", ""),
        "format" => (
            "v.value",
            "JOIN search_terms_fts f ON f.rowid=i.id JOIN json_each('[\"'||replace(f.formats,' ','\",\"')||'\"]') v",
        ),
        "available" => (
            "a.status",
            "JOIN assets a ON a.item_id=i.id AND a.status IN ('present','missing')",
        ),
        "size" => (
            "CASE WHEN sizes.bytes>=1000000000 THEN '>=1GB' WHEN sizes.bytes>=100000000 THEN '100MB..1GB' ELSE '<100MB' END",
            "JOIN (SELECT item_id, SUM(size) bytes FROM assets WHERE status<>'trashed' GROUP BY item_id) sizes ON sizes.item_id=i.id",
        ),
        "favorite" => ("CASE WHEN i.favorite=1 THEN 'favorite' ELSE '-favorite' END", ""),
        "imported" => (
            "CASE WHEN EXISTS (SELECT 1 FROM project_imports r WHERE r.item_id=i.id) THEN 'imported' ELSE '-imported' END",
            "",
        ),
        "update" => (
            "CASE WHEN EXISTS (SELECT 1 FROM updates u WHERE u.item_id=i.id AND u.applied=0) THEN 'update' ELSE '-update' END",
            "",
        ),
        "added" => (
            "d.value",
            "JOIN json_each('[\"7d\",\"30d\",\"90d\"]') d ON i.created_at>=strftime('%Y-%m-%dT%H:%M:%fZ','now','-'||rtrim(d.value,'d')||' days')",
        ),
        "updated" => (
            "d.value",
            "JOIN json_each('[\"7d\",\"30d\",\"90d\"]') d ON i.updated_at>=strftime('%Y-%m-%dT%H:%M:%fZ','now','-'||rtrim(d.value,'d')||' days')",
        ),
        _ => return Err(AppError::invalid("请选择有效的筛选维度")),
    };
    let ns_filter = if dimension == "color" {
        " AND t.namespace='color'"
    } else if dimension == "style" {
        " AND t.namespace='style'"
    } else {
        ""
    };
    let sql = format!(
        "WITH search_scope AS MATERIALIZED (SELECT i.id FROM items i{where_sql}) \
         SELECT {val_expr} AS value, COUNT(DISTINCT i.id) AS count \
         FROM search_scope s JOIN items i ON i.id=s.id {from_extra} \
         WHERE 1=1{ns_filter} \
         GROUP BY 1 HAVING value IS NOT NULL AND value<>'' \
         ORDER BY count DESC, value COLLATE NOCASE LIMIT 30"
    );
    let mut stmt = conn
        .prepare(&sql)
        .map_err(|e| AppError::internal(format!("search facets: {e}")))?;
    let rows: Vec<(String, i64)> = stmt
        .query_map(rusqlite::params_from_iter(params), |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))
        })
        .map_err(|e| AppError::internal(e.to_string()))?
        .filter_map(|r| r.ok())
        .collect();
    let mut options = Vec::new();
    for (v, count) in rows {
        if dimension == "format" {
            if let Some(decoded) = decode_hex_token(&v) {
                options.push(json!({ "value": decoded, "count": count }));
            }
        } else {
            options.push(json!({ "value": v, "count": count }));
        }
    }
    // Fallback for format when search_terms_fts is empty
    if dimension == "format" && options.is_empty() {
        let mut stmt2 = conn
            .prepare(
                "SELECT container, COUNT(DISTINCT item_id) AS c FROM assets WHERE status<>'trashed' AND container<>'' GROUP BY container ORDER BY c DESC LIMIT 30",
            )
            .map_err(|e| AppError::internal(e.to_string()))?;
        let rows2 = stmt2
            .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))
            .map_err(|e| AppError::internal(e.to_string()))?;
        for r in rows2.flatten() {
            options.push(json!({ "value": r.0, "count": r.1 }));
        }
    }
    Ok(options)
}

pub async fn facets(
    State(state): State<AppState>,
    Query(q): Query<HashMap<String, String>>,
) -> ApiResult<Json<Value>> {
    let dim = q
        .get("dimension")
        .map(|s| s.as_str())
        .filter(|d| SEARCH_FACETS.contains(d))
        .ok_or_else(|| AppError::invalid("请选择有效的筛选维度"))?;
    let iq = parse_item_query(&q);
    let conn = state.db.conn()?;
    let options = compute_facets(&conn, dim, &iq)?;
    Ok(Json(json!({ "dimension": dim, "options": options })))
}

pub async fn alternatives(
    State(state): State<AppState>,
    Query(q): Query<HashMap<String, String>>,
) -> ApiResult<Json<Value>> {
    let iq = parse_item_query(&q);
    let raw = iq.q.clone().unwrap_or_default();
    let conn = state.db.conn()?;
    let mut relaxations = Vec::new();
    let toks: Vec<&str> = raw.split_whitespace().collect();
    if toks.len() > 1 {
        for (idx, tok) in toks.iter().enumerate() {
            if tok.to_lowercase().starts_with("avatar:") {
                continue;
            }
            if relaxations.len() >= 4 {
                break;
            }
            let next: String = toks
                .iter()
                .enumerate()
                .filter(|(i, _)| *i != idx)
                .map(|(_, s)| *s)
                .collect::<Vec<_>>()
                .join(" ");
            let mut nq = iq.clone();
            nq.q = if next.is_empty() { None } else { Some(next.clone()) };
            nq.limit = 1;
            nq.offset = 0;
            let count = list_items_impl(&conn, &nq)?
                .get("total")
                .and_then(|v| v.as_i64())
                .unwrap_or(0);
            relaxations.push(json!({
                "query": next,
                "removed": tok,
                "count": count,
            }));
        }
    }
    let index = search_index_status(&conn);
    Ok(Json(json!({ "relaxations": relaxations, "index": index })))
}

pub async fn get_index_status(State(state): State<AppState>) -> ApiResult<Json<Value>> {
    let conn = state.db.conn()?;
    Ok(Json(search_index_status(&conn)))
}

pub async fn post_index_action(
    State(state): State<AppState>,
    body: Option<Json<Value>>,
) -> ApiResult<Json<Value>> {
    let action = body
        .as_ref()
        .and_then(|b| b.get("action"))
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let conn = state.db.conn()?;
    match action {
        "pause" | "resume" => {
            set_setting(&conn, SEARCH_PAUSE_KEY, if action == "pause" { "1" } else { "0" })?;
            state
                .search_paused
                .store(action == "pause", std::sync::atomic::Ordering::Relaxed);
            Ok(Json(search_index_status(&conn)))
        }
        "cancel-rebuild" => {
            conn.execute(
                "UPDATE jobs SET state='cancelled', finished_at=?1 WHERE kind='reindex' AND state IN ('queued','resolving','paused') AND json_extract(payload,'$.searchMaintenance')='rebuild'",
                [now_iso()],
            )?;
            conn.execute("DELETE FROM search_dirty WHERE refresh_only=1", [])?;
            Ok(Json(search_index_status(&conn)))
        }
        "rebuild" | "repair" => {
            let queued: Option<i64> = conn
                .query_row(
                    "SELECT id FROM jobs WHERE kind='reindex' AND state IN ('queued','resolving','paused') AND json_extract(payload,'$.searchMaintenance')=?1 ORDER BY id DESC LIMIT 1",
                    [action],
                    |r| r.get(0),
                )
                .ok();
            let job_id = if let Some(id) = queued {
                id
            } else {
                let payload = json!({ "searchMaintenance": action }).to_string();
                conn.execute(
                    "INSERT INTO jobs(kind, item_id, payload, state, attempts, priority, created_at) VALUES ('reindex', NULL, ?1, 'queued', 0, 0, ?2)",
                    params![payload, now_iso()],
                )?;
                conn.last_insert_rowid()
            };
            // Enqueue backfill for all items and reset prior failures; let the background worker
            // drain large libraries without truncating at 500, while still indexing small batches quickly.
            let sql_mode = if action == "rebuild" { 1 } else { 0 };
            let _ = conn.execute(
                "INSERT INTO search_dirty(item_id, refresh_only, failures, error) SELECT i.id, ?1, 0, NULL FROM items i \
                 WHERE ?1=1 OR NOT EXISTS (SELECT 1 FROM search_documents d WHERE d.item_id=i.id AND d.version=?2) \
                 ON CONFLICT(item_id) DO UPDATE SET failures=0, error=NULL",
                params![sql_mode, SEARCH_INDEX_VERSION],
            );
            let _ = conn.execute("UPDATE search_dirty SET failures=0, error=NULL WHERE failures>0", []);
            let total_dirty: i64 = conn
                .query_row("SELECT COUNT(*) FROM search_dirty WHERE failures=0", [], |r| r.get(0))
                .unwrap_or(0);
            if total_dirty <= 200 {
                let dirty_ids: Vec<i64> = conn
                    .prepare("SELECT item_id FROM search_dirty WHERE failures=0 ORDER BY item_id")?
                    .query_map([], |r| r.get(0))?
                    .filter_map(|r| r.ok())
                    .collect();
                for iid in dirty_ids {
                    let _ = reindex_item_search(&conn, iid);
                }
                let _ = conn.execute(
                    "UPDATE jobs SET state='done', finished_at=?1 WHERE id=?2",
                    params![now_iso(), job_id],
                );
            }
            Ok(Json(json!({ "jobId": job_id })))
        }
        _ => Err(ApiError(AppError::invalid("未知搜索维护操作"))),
    }
}

pub async fn list_lexicon(State(state): State<AppState>) -> ApiResult<Json<Value>> {
    let conn = state.db.conn()?;
    let mut stmt = conn.prepare("SELECT concept_json FROM search_lexicon ORDER BY id")?;
    let concepts: Vec<Value> = stmt
        .query_map([], |r| r.get::<_, String>(0))?
        .filter_map(|r| r.ok())
        .filter_map(|s| serde_json::from_str::<Value>(&s).ok())
        .collect();
    Ok(Json(json!({ "concepts": concepts })))
}

pub async fn put_lexicon(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    static ID_RE: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    let id_re = ID_RE.get_or_init(|| Regex::new(r"^[a-z0-9-]{1,64}$").unwrap());
    if !id_re.is_match(&id) {
        return Err(ApiError(AppError::invalid("词库条目需要简短 ID、显示名称和 2–24 个词")));
    }
    let label = body
        .get("label")
        .and_then(|v| v.as_str())
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| AppError::invalid("词库条目需要简短 ID、显示名称和 2–24 个词"))?;
    let words = body
        .get("words")
        .and_then(|v| v.as_array())
        .filter(|a| a.len() >= 2 && a.len() <= 24)
        .ok_or_else(|| AppError::invalid("词库条目需要简短 ID、显示名称和 2–24 个词"))?;
    let mut word_strs = Vec::new();
    for w in words {
        let s = w
            .as_str()
            .filter(|x| !x.trim().is_empty() && x.chars().count() <= 64)
            .ok_or_else(|| AppError::invalid("词库条目需要简短 ID、显示名称和 2–24 个词"))?;
        word_strs.push(s.to_string());
    }
    let related = body.get("related").and_then(|v| v.as_array()).map(|arr| {
        arr.iter()
            .filter_map(|x| x.as_str().map(|s| s.to_string()))
            .collect::<Vec<_>>()
    });
    let concept = json!({
        "id": id,
        "label": label,
        "words": word_strs,
        "related": related,
        "type": body.get("type").and_then(|v| v.as_str()),
        "field": body.get("field").cloned(),
        "generic": is_true_val(body.get("generic")),
    });
    let conn = state.db.conn()?;
    conn.execute(
        "INSERT INTO search_lexicon(id, concept_json) VALUES (?1, ?2) ON CONFLICT(id) DO UPDATE SET concept_json = excluded.concept_json",
        params![id, concept.to_string()],
    )?;
    // Touch search_token to silence unused import if needed
    let _ = search_token("");
    Ok(Json(json!({ "id": id })))
}

pub async fn delete_lexicon(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> ApiResult<Json<Value>> {
    let conn = state.db.conn()?;
    let changes = conn.execute("DELETE FROM search_lexicon WHERE id = ?1", [id])?;
    Ok(Json(json!({ "removed": changes > 0 })))
}

// Re-export helper for unused check
#[allow(dead_code)]
fn _keep(_: SqlVal) {}
