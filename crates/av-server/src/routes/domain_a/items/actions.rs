use super::media::download_booth_images_for_item;
use super::super::common::*;
use crate::error::{ApiError, ApiResult};
use crate::state::AppState;
use av_core::booth::extract_booth_id;
use av_core::error::AppError;
use av_core::pathnorm::normalize_path;
use av_db::repo::now_iso;
use axum::extract::{Path, State};
use axum::Json;
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::Path as StdPath;
use walkdir::WalkDir;

const ARCHIVE_EXTS: &[&str] = &["zip", "7z", "rar", "unitypackage", "tar", "gz"];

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
        let meta = tokio::fs::metadata(p).await.map_err(|_| {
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
    if !added.is_empty() {
        auto_promote_ready_inbox_items(&conn, Some(item_id));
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
    let (roots, assets) = {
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
        let assets = list_assets(&conn, item_id);
        (roots, assets)
    };

    let mut dir_cache: HashMap<std::path::PathBuf, bool> = HashMap::new();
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
            match tokio::fs::metadata(p).await {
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
                    let drive_ok = match drive.as_deref() {
                        Some(d) => {
                            if let Some(&cached) = dir_cache.get(d) {
                                cached
                            } else {
                                let ok = tokio::fs::metadata(d).await.map(|m| m.is_dir()).unwrap_or(false);
                                dir_cache.insert(d.to_path_buf(), ok);
                                ok
                            }
                        }
                        None => false,
                    };
                    let parent_ok = match parent_root {
                        Some(pr) => {
                            if let Some(&cached) = dir_cache.get(pr) {
                                cached
                            } else {
                                let ok = tokio::fs::metadata(pr).await.map(|m| m.is_dir()).unwrap_or(false);
                                dir_cache.insert(pr.to_path_buf(), ok);
                                ok
                            }
                        }
                        None => false,
                    };
                    if !drive_ok || !parent_ok {
                        ("unavailable", Some("库根或磁盘不可访问".to_string()))
                    } else {
                        let absent = matches!(
                            tokio::fs::symlink_metadata(p).await,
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
            match state.db.conn().and_then(|conn| {
                conn.execute(
                    "UPDATE assets SET status=?1, last_verified_at=?2 WHERE id=?3 AND status=?4",
                    params![state_str, now, aid, old_status],
                )
                .map_err(|e| AppError::internal(e.to_string()))
            }) {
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

    if let Ok(conn) = state.db.conn() {
        auto_promote_ready_inbox_items(&conn, Some(item_id));
    }
    Ok(Json(json!({ "files": files })))
}

// ---------- Item avatars ----------

fn snap_item_avatar(conn: &Connection, item_id: i64, avatar_id: i64) -> Option<Value> {
    conn.query_row(
        "SELECT \"match\", confidence, evidence, source FROM item_avatars WHERE item_id=?1 AND avatar_id=?2",
        params![item_id, avatar_id],
        |r| {
            Ok(json!({
                "match": r.get::<_, String>(0)?,
                "confidence": r.get::<_, f64>(1)?,
                "evidence": r.get::<_, Option<String>>(2)?,
                "source": r.get::<_, String>(3)?,
            }))
        },
    )
    .optional()
    .ok()
    .flatten()
}

pub async fn post_item_avatars(
    State(state): State<AppState>,
    Path(item_id): Path<i64>,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    let mut conn = state.db.conn()?;
    let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let before_item: Option<(String, Option<String>)> = tx
        .query_row(
            "SELECT status, updated_at FROM items WHERE id=?1",
            [item_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    let Some((before_status, before_updated)) = before_item else {
        return Err(ApiError(AppError::not_found("条目不存在")));
    };
    let m = body
        .get("match")
        .and_then(|v| v.as_str())
        .unwrap_or("any");
    let mut undo_changes = Vec::new();
    let av_cols = ["match", "confidence", "evidence", "source"];
    if let Some(arr) = body.get("avatarIds").and_then(|v| v.as_array()) {
        let mut seen = std::collections::HashSet::new();
        for v in arr {
            if let Some(aid) = to_pos_i64_val(Some(v)) {
                if !seen.insert(aid) {
                    continue;
                }
                let before_av = snap_item_avatar(&tx, item_id, aid);
                tx.execute(
                    "INSERT INTO item_avatars(item_id, avatar_id, \"match\", confidence, evidence, source) VALUES (?1, ?2, ?3, 1, NULL, 'manual') \
                     ON CONFLICT(item_id, avatar_id) DO UPDATE SET \"match\"=excluded.\"match\", confidence=excluded.confidence, source=excluded.source",
                    params![item_id, aid, m],
                )?;
                let after_av = snap_item_avatar(&tx, item_id, aid);
                if before_av != after_av {
                    undo_changes.push(json!({
                        "table": "item_avatars",
                        "key": { "item_id": item_id, "avatar_id": aid },
                        "columns": av_cols,
                        "before": before_av.unwrap_or(Value::Null),
                        "after": after_av.unwrap_or(Value::Null),
                    }));
                }
            }
        }
    }
    mark_search_dirty(&tx, item_id);
    auto_promote_ready_inbox_items(&tx, Some(item_id));
    let after_item: Option<(String, Option<String>)> = tx
        .query_row(
            "SELECT status, updated_at FROM items WHERE id=?1",
            [item_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    if let Some((after_status, after_updated)) = after_item {
        if before_status != after_status {
            undo_changes.push(json!({
                "table": "items",
                "key": { "id": item_id },
                "columns": ["status", "updated_at"],
                "before": { "status": before_status, "updated_at": before_updated },
                "after": { "status": after_status, "updated_at": after_updated },
            }));
        }
    }
    if !undo_changes.is_empty() {
        let _ = record_undo(&tx, "item_avatars", "添加适配模型", &undo_changes);
    }
    tx.commit()?;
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
    let mut conn = state.db.conn()?;
    let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let before_av = snap_item_avatar(&tx, item_id, avatar_id);
    let deleted = tx.execute(
        "DELETE FROM item_avatars WHERE item_id=?1 AND avatar_id=?2",
        params![item_id, avatar_id],
    )?;
    if deleted > 0 {
        mark_search_dirty(&tx, item_id);
        if let Some(b) = before_av {
            let _ = record_undo(
                &tx,
                "item_avatars",
                "移除适配模型",
                &[json!({
                    "table": "item_avatars",
                    "key": { "item_id": item_id, "avatar_id": avatar_id },
                    "columns": ["match", "confidence", "evidence", "source"],
                    "before": b,
                    "after": Value::Null,
                })],
            );
        }
    }
    tx.commit()?;
    Ok(Json(json!({ "ok": true })))
}

fn run_match_item(conn: &Connection, item_id: i64) -> Result<Value, AppError> {
    super::super::classify::match_item_avatars_db(conn, item_id)
}

pub async fn match_item_avatars(
    State(state): State<AppState>,
    Path(item_id): Path<i64>,
) -> ApiResult<Json<Value>> {
    let res = state
        .db_blocking(move |conn| run_match_item(conn, item_id))
        .await?;
    Ok(Json(res))
}

pub async fn accept_avatar_candidate(
    State(state): State<AppState>,
    Path((item_id, cand_id)): Path<(i64, i64)>,
) -> ApiResult<Json<Value>> {
    let res = state
        .db_blocking(move |conn| {
            let row: Option<(Option<i64>, Option<String>, String, Option<String>)> = conn
                .query_row(
                    "SELECT avatar_id, canonical_key, display_name, booth_item_id \
                     FROM item_avatar_candidates WHERE id = ?1 AND item_id = ?2",
                    params![cand_id, item_id],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
                )
                .optional()
                .map_err(|e| AppError::internal(e.to_string()))?;
            let Some((existing_avatar_id, canonical_key, display_name, booth_item_id)) = row else {
                return Err(AppError::not_found("候选适配模型不存在"));
            };

            let ts = now_iso();
            let mut created = false;
            let avatar_id = if let Some(aid) = existing_avatar_id {
                aid
            } else {
                let nn = norm_key(&display_name);
                if let Some(found) = find_avatar_by_alias(conn, &nn) {
                    found.get("id").and_then(|v| v.as_i64()).unwrap_or(0)
                } else {
                    conn.execute(
                        "INSERT INTO avatars(name, name_norm, kind, booth_item_id, owned, sort, created_at, updated_at) \
                         VALUES (?1, ?2, 'avatar', ?3, 0, 0, ?4, ?4)",
                        params![display_name, nn, booth_item_id, ts],
                    )
                    .map_err(|e| AppError::internal(e.to_string()))?;
                    let aid = conn.last_insert_rowid();
                    seed_catalog_aliases_for_avatar(
                        conn,
                        aid,
                        &display_name,
                        booth_item_id.as_deref(),
                    );
                    created = true;
                    aid
                }
            };
            if avatar_id <= 0 {
                return Err(AppError::internal("无法解析或创建适配模型"));
            }

            conn.execute(
                "INSERT INTO item_avatars(item_id, avatar_id, match, confidence, evidence, source) \
                 VALUES (?1, ?2, 'any', 1.0, NULL, 'manual') \
                 ON CONFLICT(item_id, avatar_id) DO UPDATE SET match='any', confidence=1.0, source='manual'",
                params![item_id, avatar_id],
            )
            .map_err(|e| AppError::internal(e.to_string()))?;
            conn.execute(
                "UPDATE item_avatar_candidates SET state = 'accepted', avatar_id = ?1, updated_at = ?2 WHERE id = ?3",
                params![avatar_id, ts, cand_id],
            )
            .map_err(|e| AppError::internal(e.to_string()))?;

            // If we just registered a new avatar, automatically promote matching pending candidates
            // on other items in the library too.
            if created {
                let match_key = canonical_key
                    .clone()
                    .unwrap_or_else(|| display_name.to_ascii_lowercase());
                let other_items: Vec<i64> = conn
                    .prepare(
                        "SELECT DISTINCT item_id FROM item_avatar_candidates \
                         WHERE item_id <> ?1 AND state = 'pending' \
                           AND IFNULL(canonical_key, LOWER(display_name)) = ?2",
                    )
                    .ok()
                    .and_then(|mut s| {
                        s.query_map(params![item_id, match_key], |r| r.get::<_, i64>(0))
                            .ok()
                            .map(|it| it.flatten().collect())
                    })
                    .unwrap_or_default();
                for other_id in other_items {
                    let _ = super::super::classify::match_item_avatars_db(conn, other_id);
                }
            }

            mark_search_dirty(conn, item_id);
            auto_promote_ready_inbox_items(conn, Some(item_id));
            Ok(json!({
                "ok": true,
                "avatarId": avatar_id,
                "created": created,
                "avatars": list_item_avatars(conn, item_id),
                "avatarCandidates": list_item_avatar_candidates(conn, item_id),
            }))
        })
        .await?;
    Ok(Json(res))
}

pub async fn dismiss_avatar_candidate(
    State(state): State<AppState>,
    Path((item_id, cand_id)): Path<(i64, i64)>,
) -> ApiResult<Json<Value>> {
    let res = state
        .db_blocking(move |conn| {
            let changed = conn
                .execute(
                    "UPDATE item_avatar_candidates SET state = 'dismissed', updated_at = ?1 WHERE id = ?2 AND item_id = ?3",
                    params![now_iso(), cand_id, item_id],
                )
                .map_err(|e| AppError::internal(e.to_string()))?;
            if changed == 0 {
                return Err(AppError::not_found("候选适配模型不存在"));
            }
            Ok(json!({
                "ok": true,
                "avatarCandidates": list_item_avatar_candidates(conn, item_id),
            }))
        })
        .await?;
    Ok(Json(res))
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
        let _ = super::super::classify::apply_category_evidence(&conn, id, true);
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

    if let Ok(conn) = state.db.conn() {
        auto_promote_ready_inbox_items(&conn, Some(id));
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
