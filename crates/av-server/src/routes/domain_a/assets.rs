use super::common::*;
use crate::error::{ApiError, ApiResult};
use crate::state::AppState;
use av_core::archive::{
    extract_archive_entry_to_file, extract_archive_to_dir, is_archive_container,
    list_archive_entries, list_unitypackage_assets,
};
use av_core::error::AppError;
use av_db::repo::now_iso;
use axum::extract::{Path, Query, State};
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use flate2::read::GzDecoder;
use rusqlite::{params, Connection};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::fs::File;
use std::io::Read;
use std::path::Path as StdPath;

fn content_type_for(p: &str) -> String {
    let lower = p.to_ascii_lowercase();
    if lower.ends_with(".png") {
        return "image/png".into();
    }
    if lower.ends_with(".webp") {
        return "image/webp".into();
    }
    if lower.ends_with(".jpg") || lower.ends_with(".jpeg") {
        return "image/jpeg".into();
    }
    if lower.ends_with(".gif") {
        return "image/gif".into();
    }
    if lower.ends_with(".bmp") {
        return "image/bmp".into();
    }
    let ext = StdPath::new(p)
        .extension()
        .and_then(|s| s.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    if matches!(
        ext.as_str(),
        "txt"
            | "md"
            | "json"
            | "meta"
            | "yaml"
            | "yml"
            | "xml"
            | "html"
            | "htm"
            | "xhtml"
            | "xht"
            | "svg"
            | "svgz"
            | "mhtml"
            | "js"
            | "mjs"
            | "csv"
            | "log"
            | "cs"
            | "shader"
            | "cginc"
            | "hlib"
            | "hlsl"
            | "compute"
            | "uss"
            | "uxml"
            | "asmdef"
            | "asmref"
            | "inputactions"
            | "asset"
            | "mat"
            | "prefab"
            | "anim"
            | "controller"
            | "unity"
            | "preset"
            | "physicmaterial"
            | "guiskin"
            | "mixer"
            | "playable"
            | "signal"
            | "overridecontroller"
            | "url"
            | "ini"
            | "cfg"
    ) {
        return "text/plain; charset=utf-8".into();
    }
    mime_guess::from_path(p)
        .first_raw()
        .unwrap_or("application/octet-stream")
        .to_string()
}

fn entry_bytes_response(ct: String, buf: Vec<u8>) -> Response {
    let is_safe_raster = matches!(
        ct.as_str(),
        "image/png" | "image/webp" | "image/jpeg" | "image/gif" | "image/bmp"
    );
    if is_safe_raster {
        (
            StatusCode::OK,
            [
                (header::CONTENT_TYPE, ct),
                (header::X_CONTENT_TYPE_OPTIONS, "nosniff".to_string()),
            ],
            buf,
        )
            .into_response()
    } else {
        (
            StatusCode::OK,
            [
                (header::CONTENT_TYPE, ct),
                (header::X_CONTENT_TYPE_OPTIONS, "nosniff".to_string()),
                (header::CONTENT_DISPOSITION, "attachment".to_string()),
            ],
            buf,
        )
            .into_response()
    }
}

fn unity_asset_type(asset_path: &str) -> &'static str {
    let ext = StdPath::new(asset_path)
        .extension()
        .and_then(|s| s.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        "fbx" | "obj" | "blend" | "dae" => "model",
        "prefab" => "prefab",
        "mat" => "material",
        "png" | "jpg" | "jpeg" | "tga" | "psd" | "webp" | "bmp" | "gif" | "exr" | "hdr" => "texture",
        "anim" | "controller" | "overridecontroller" => "animation",
        "shader" | "cginc" | "hlsl" => "shader",
        "unity" => "scene",
        "cs" => "script",
        "asset" => "asset",
        "wav" | "mp3" | "ogg" => "audio",
        _ => "other",
    }
}

fn get_archive_entries_db(conn: &Connection, asset_id: i64) -> Vec<Value> {
    let Ok(mut stmt) = conn.prepare(
        "SELECT entry_path, entry_size, is_dir, ext FROM archive_entries WHERE asset_id = ?1 ORDER BY entry_path",
    ) else {
        return Vec::new();
    };
    stmt.query_map([asset_id], |r| {
        Ok(json!({
            "path": r.get::<_, String>(0)?,
            "size": r.get::<_, i64>(1)?,
            "isDir": r.get::<_, i64>(2)? != 0,
            "ext": r.get::<_, Option<String>>(3)?,
        }))
    })
    .ok()
    .map(|it| it.filter_map(|r| r.ok()).collect())
    .unwrap_or_default()
}

fn get_upkg_assets_db(conn: &Connection, asset_id: i64) -> Vec<Value> {
    let Ok(mut stmt) = conn.prepare(
        "SELECT guid, asset_path, type, size, has_preview FROM unitypackage_assets WHERE asset_id = ?1 ORDER BY asset_path",
    ) else {
        return Vec::new();
    };
    stmt.query_map([asset_id], |r| {
        Ok(json!({
            "guid": r.get::<_, String>(0)?,
            "assetPath": r.get::<_, String>(1)?,
            "type": r.get::<_, Option<String>>(2)?,
            "size": r.get::<_, Option<i64>>(3)?,
            "hasPreview": r.get::<_, i64>(4)? != 0,
        }))
    })
    .ok()
    .map(|it| it.filter_map(|r| r.ok()).collect())
    .unwrap_or_default()
}

fn read_unitypackage_entry_bytes(path: &StdPath, guid: &str, max_bytes: u64) -> Result<Option<Vec<u8>>, AppError> {
    let file = File::open(path)?;
    let gz = GzDecoder::new(file);
    let mut archive = tar::Archive::new(gz);
    for entry_res in archive
        .entries()
        .map_err(|e| AppError::invalid(format!("unitypackage tar: {e}")))?
    {
        let entry = entry_res.map_err(|e| AppError::invalid(format!("tar entry: {e}")))?;
        let raw_path = entry
            .path()
            .map_err(|e| AppError::invalid(format!("tar path: {e}")))?
            .to_string_lossy()
            .replace('\\', "/");
        let trimmed = raw_path.trim_start_matches("./");
        let mut parts = trimmed.splitn(2, '/');
        let Some(g) = parts.next() else { continue; };
        let Some(leaf) = parts.next() else { continue; };
        if g == guid && leaf == "asset" {
            if entry.size() > max_bytes {
                return Err(AppError::new("TOO_LARGE", "包内文件超过大小限制", 413));
            }
            let mut buf = Vec::new();
            entry.take(max_bytes + 1).read_to_end(&mut buf)?;
            if buf.len() as u64 > max_bytes {
                return Err(AppError::new("TOO_LARGE", "包内文件超过大小限制", 413));
            }
            return Ok(Some(buf));
        }
    }
    Ok(None)
}

pub async fn get_asset(
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> ApiResult<Json<Value>> {
    let conn = state.db.conn()?;
    let asset = get_asset_json(&conn, id, true)?
        .ok_or_else(|| AppError::not_found("资产不存在"))?;
    let mut stmt = conn.prepare(
        "SELECT aa.*, a.name FROM asset_avatars aa JOIN avatars a ON a.id=aa.avatar_id WHERE aa.asset_id=?1 ORDER BY a.name",
    )?;
    let cols = col_names_of(&stmt);
    let avatars: Vec<Value> = stmt
        .query_map([id], |r| row_to_json(r, &cols))?
        .filter_map(|r| r.ok())
        .collect();
    Ok(Json(json!({ "asset": asset, "avatars": avatars })))
}

pub async fn get_asset_tree(
    State(state): State<AppState>,
    Path(id): Path<i64>,
    Query(q): Query<HashMap<String, String>>,
) -> ApiResult<Json<Value>> {
    let conn = state.db.conn()?;
    let a = get_asset_json(&conn, id, true)?
        .ok_or_else(|| AppError::not_found("资产不存在"))?;
    let container = a.get("container").and_then(|v| v.as_str()).unwrap_or("");
    let path = a.get("path").and_then(|v| v.as_str()).unwrap_or("");
    if let Some(nested) = q.get("nested").filter(|s| !s.is_empty()) {
        return Ok(Json(json!({
            "container": "nested",
            "path": nested,
            "entries": [],
            "ready": false,
            "reason": "NESTED_NOT_CACHED",
            "message": "嵌套目录未缓存；请用 POST /api/assets/:id/tree {nested} 显式展开",
            "truncated": false,
            "passwordProtected": false,
            "cached": false,
        })));
    }
    if container == "unitypackage" {
        return Ok(Json(json!({
            "container": container,
            "path": path,
            "entries": [],
            "cached": true,
            "ready": false,
            "reason": "NOT_APPLICABLE",
            "message": "unitypackage 无归档目录；请使用 /api/assets/:id/unitypackage",
            "listing": Value::Null,
            "completeness": "not-applicable",
            "truncated": Value::Null,
            "stoppedReason": Value::Null,
            "flags": [],
            "contentReadLimited": false,
            "mode": Value::Null,
        })));
    }
    let mut entries = get_archive_entries_db(&conn, id);
    let mut listing: Option<Value> = a
        .get("archive_listing")
        .and_then(|v| v.as_str())
        .and_then(|s| serde_json::from_str::<Value>(s).ok())
        .filter(|v| v.is_object() && v.get("complete").and_then(|c| c.as_bool()).is_some());

    // Self-heal legacy garbled archive entry names (e.g. Windows CP936 bsdtar output saved as U+FFFD).
    let has_garbled = entries.iter().any(|e| {
        e.get("path")
            .and_then(|v| v.as_str())
            .is_some_and(|s| s.contains('\u{FFFD}'))
    });
    if has_garbled && is_archive_container(container) && StdPath::new(path).is_file() {
        if let Ok(healed) = list_archive_entries(StdPath::new(path)) {
            if !healed.is_empty() && !healed.iter().any(|e| e.entry_path.contains('\u{FFFD}')) {
                let _ = conn.execute("DELETE FROM archive_entries WHERE asset_id=?1", [id]);
                for e in &healed {
                    let ext = StdPath::new(&e.entry_path)
                        .extension()
                        .and_then(|s| s.to_str())
                        .map(|s| format!(".{}", s.to_ascii_lowercase()));
                    let _ = conn.execute(
                        "INSERT OR IGNORE INTO archive_entries(asset_id, entry_path, entry_size, is_dir, ext) VALUES (?1,?2,?3,?4,?5)",
                        params![id, e.entry_path, e.bytes as i64, if e.is_dir { 1 } else { 0 }, ext],
                    );
                }
                let qlist = json!({
                    "mode": "metadata",
                    "complete": true,
                    "contentReadLimited": false,
                    "stoppedReason": Value::Null,
                    "flags": [],
                    "listedEntries": healed.len(),
                });
                let _ = conn.execute(
                    "UPDATE assets SET archive_listing=?1 WHERE id=?2",
                    params![qlist.to_string(), id],
                );
                entries = get_archive_entries_db(&conn, id);
                listing = Some(qlist);
            }
        }
    }

    if q.get("quick").map(|s| s.as_str()) == Some("1")
        && entries.is_empty()
        && listing.is_none()
        && is_archive_container(container)
    {
        if let Ok(quick_entries) = list_archive_entries(StdPath::new(path)) {
            let formatted: Vec<Value> = quick_entries
                .into_iter()
                .take(10_000)
                .map(|e| {
                    let ext = StdPath::new(&e.entry_path)
                        .extension()
                        .and_then(|s| s.to_str())
                        .map(|s| format!(".{}", s.to_ascii_lowercase()));
                    json!({
                        "path": e.entry_path,
                        "size": e.bytes,
                        "isDir": e.is_dir,
                        "ext": ext,
                    })
                })
                .collect();
            let qlist = json!({
                "mode": "metadata",
                "complete": true,
                "contentReadLimited": false,
                "stoppedReason": Value::Null,
                "flags": [],
            });
            return Ok(Json(json!({
                "container": container,
                "path": path,
                "entries": formatted,
                "cached": false,
                "ready": true,
                "quick": true,
                "listing": qlist,
                "completeness": "complete",
                "truncated": false,
                "stoppedReason": Value::Null,
                "flags": [],
                "contentReadLimited": false,
                "passwordProtected": false,
                "note": "快速元数据预览；完整索引会在后台继续。",
            })));
        }
    }

    let ready = !entries.is_empty() || listing.is_some();
    if !ready {
        return Ok(Json(json!({
            "container": container,
            "path": path,
            "entries": [],
            "cached": false,
            "ready": false,
            "reason": "CACHE_MISSING",
            "message": "目录缓存未就绪；请使用显式重解析（POST /api/assets/:id/reindex）",
            "listing": Value::Null,
            "completeness": "unknown",
            "truncated": Value::Null,
            "stoppedReason": Value::Null,
            "flags": [],
            "contentReadLimited": false,
            "mode": Value::Null,
        })));
    }
    let completeness = match listing.as_ref().and_then(|l| l.get("complete")).and_then(|v| v.as_bool()) {
        Some(true) => "complete",
        Some(false) => "truncated",
        None => "unknown",
    };
    let truncated = listing
        .as_ref()
        .and_then(|l| l.get("complete"))
        .and_then(|v| v.as_bool())
        .map(|c| !c);
    Ok(Json(json!({
        "container": container,
        "path": path,
        "entries": entries,
        "cached": true,
        "ready": true,
        "listing": listing,
        "completeness": completeness,
        "truncated": truncated,
        "stoppedReason": listing.as_ref().and_then(|l| l.get("stoppedReason")).cloned().unwrap_or(Value::Null),
        "flags": listing.as_ref().and_then(|l| l.get("flags")).cloned().unwrap_or(json!([])),
        "contentReadLimited": listing.as_ref().and_then(|l| l.get("contentReadLimited")).and_then(|v| v.as_bool()).unwrap_or(false),
        "mode": listing.as_ref().and_then(|l| l.get("mode")).cloned().unwrap_or(Value::Null),
    })))
}

pub async fn post_asset_tree(
    State(state): State<AppState>,
    Path(id): Path<i64>,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    let conn = state.db.conn()?;
    let a = get_asset_json(&conn, id, true)?
        .ok_or_else(|| AppError::not_found("资产不存在"))?;
    let nested_path = body
        .get("nested")
        .and_then(|v| v.as_str())
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| AppError::invalid("需要 JSON body {nested:string}"))?;
    let archive_path = a.get("path").and_then(|v| v.as_str()).unwrap_or("");
    let tmpdir = tempfile::tempdir()?;
    let safe_name: String = StdPath::new(nested_path)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("nested")
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '.' || c == '_' || c == '-' { c } else { '_' })
        .collect();
    let dest = tmpdir.path().join(if safe_name.is_empty() { "nested" } else { &safe_name });
    extract_archive_entry_to_file(StdPath::new(archive_path), nested_path, &dest, 512 * 1024 * 1024)?;
    let lower = nested_path.to_ascii_lowercase();
    let entries: Vec<Value> = if lower.ends_with(".unitypackage") {
        list_unitypackage_assets(&dest)?
            .into_iter()
            .take(20_000)
            .map(|u| {
                json!({
                    "path": u.asset_path,
                    "size": u.bytes,
                    "isDir": false,
                    "ext": StdPath::new(&u.asset_path).extension().and_then(|s| s.to_str()).map(|s| format!(".{}", s.to_ascii_lowercase())),
                })
            })
            .collect()
    } else {
        list_archive_entries(&dest)?
            .into_iter()
            .take(20_000)
            .map(|e| {
                json!({
                    "path": e.entry_path,
                    "size": e.bytes,
                    "isDir": e.is_dir,
                    "ext": StdPath::new(&e.entry_path).extension().and_then(|s| s.to_str()).map(|s| format!(".{}", s.to_ascii_lowercase())),
                })
            })
            .collect()
    };
    Ok(Json(json!({
        "container": "nested",
        "path": nested_path,
        "entries": entries,
        "truncated": false,
        "passwordProtected": false,
        "cached": false,
    })))
}

fn ensure_cached_nested_entry(
    state: &AppState,
    asset_id: i64,
    archive_path: &StdPath,
    nested_entry: &str,
    max_bytes: u64,
) -> Result<std::path::PathBuf, AppError> {
    let meta = std::fs::metadata(archive_path)?;
    let modified = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let mut hasher = Sha256::new();
    hasher.update(asset_id.to_le_bytes());
    hasher.update(meta.len().to_le_bytes());
    hasher.update(modified.to_le_bytes());
    hasher.update(nested_entry.as_bytes());
    let key = hex::encode(hasher.finalize());
    let short_key = &key[..16];
    let ext = StdPath::new(nested_entry)
        .extension()
        .and_then(|s| s.to_str())
        .map(|s| {
            let clean: String = s
                .chars()
                .filter(|c| c.is_ascii_alphanumeric())
                .take(16)
                .collect();
            if clean.is_empty() {
                String::new()
            } else {
                format!(".{}", clean.to_ascii_lowercase())
            }
        })
        .unwrap_or_default();
    let cache_dir = state.staging_dir().join("preview-cache");
    std::fs::create_dir_all(&cache_dir)?;
    let cached = cache_dir.join(format!("a{asset_id}-{short_key}{ext}"));
    if cached.is_file() && std::fs::metadata(&cached).map(|m| m.len() > 0).unwrap_or(false) {
        return Ok(cached);
    }
    let tmp = cache_dir.join(format!("a{asset_id}-{short_key}-{}.tmp", uuid::Uuid::new_v4().simple()));
    if let Err(e) = extract_archive_entry_to_file(archive_path, nested_entry, &tmp, max_bytes) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    if std::fs::rename(&tmp, &cached).is_err() {
        if cached.is_file() {
            let _ = std::fs::remove_file(&tmp);
            return Ok(cached);
        }
        return Ok(tmp);
    }
    Ok(cached)
}

fn read_nested_unitypackage_entry(
    upkg_path: &StdPath,
    entry_path: &str,
    guid_hint: Option<&str>,
) -> Result<Option<Vec<u8>>, AppError> {
    if let Some(g) = guid_hint.filter(|s| !s.is_empty()) {
        if let Some(buf) = read_unitypackage_entry_bytes(upkg_path, g, 64 * 1024 * 1024)? {
            return Ok(Some(buf));
        }
    }
    let target_guid = list_unitypackage_assets(upkg_path)
        .ok()
        .and_then(|list| {
            list.into_iter()
                .find(|u| u.asset_path == entry_path)
                .map(|u| u.guid)
        });
    let Some(g) = target_guid else {
        return Ok(None);
    };
    read_unitypackage_entry_bytes(upkg_path, &g, 64 * 1024 * 1024)
}

pub async fn get_asset_unitypackage(
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> ApiResult<Json<Value>> {
    let conn = state.db.conn()?;
    let a = get_asset_json(&conn, id, true)?
        .ok_or_else(|| AppError::not_found("资产不存在"))?;
    let container = a.get("container").and_then(|v| v.as_str()).unwrap_or("");
    let path = a.get("path").and_then(|v| v.as_str()).unwrap_or("");
    let size = a.get("size").and_then(|v| v.as_i64()).unwrap_or(0);
    let mut assets = Vec::new();
    let mut packages = Vec::new();

    if container == "unitypackage" {
        assets = get_upkg_assets_db(&conn, id);
        if assets.is_empty() && StdPath::new(path).exists() {
            let listing = list_unitypackage_assets(StdPath::new(path))?;
            conn.execute("DELETE FROM unitypackage_assets WHERE asset_id=?1", [id])?;
            for u in &listing {
                let t = unity_asset_type(&u.asset_path);
                let _ = conn.execute(
                    "INSERT OR IGNORE INTO unitypackage_assets(asset_id, guid, asset_path, type, size, has_preview) VALUES (?1,?2,?3,?4,?5,0)",
                    params![id, u.guid, u.asset_path, t, u.bytes as i64],
                );
            }
            assets = get_upkg_assets_db(&conn, id);
        }
        let label = StdPath::new(path)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or(path);
        packages.push(json!({
            "label": label,
            "source": path,
            "size": size,
            "assets": assets.len(),
        }));
    } else if is_archive_container(container) && StdPath::new(path).exists() {
        if let Ok(entries) = list_archive_entries(StdPath::new(path)) {
            let upkgs: Vec<_> = entries
                .into_iter()
                .filter(|e| !e.is_dir && e.entry_path.to_ascii_lowercase().ends_with(".unitypackage"))
                .take(40)
                .collect();
            let mut db_had_rows: bool = conn
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM unitypackage_assets WHERE asset_id = ?1)",
                    [id],
                    |r| r.get::<_, i64>(0),
                )
                .map(|v| v != 0)
                .unwrap_or(false);
            for e in upkgs {
                let label = StdPath::new(&e.entry_path)
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or(&e.entry_path)
                    .to_string();
                let mut count = 0usize;
                if let Ok(dest) = ensure_cached_nested_entry(&state, id, StdPath::new(path), &e.entry_path, 256 * 1024 * 1024) {
                    if let Ok(listing) = list_unitypackage_assets(&dest) {
                        count = listing.len();
                        for u in listing {
                            if !db_had_rows {
                                let t = unity_asset_type(&u.asset_path);
                                let _ = conn.execute(
                                    "INSERT OR IGNORE INTO unitypackage_assets(asset_id, guid, asset_path, type, size, has_preview) VALUES (?1,?2,?3,?4,?5,0)",
                                    params![id, u.guid, u.asset_path, t, u.bytes as i64],
                                );
                            }
                            if assets.len() >= 20_000 {
                                continue;
                            }
                            assets.push(json!({
                                "guid": u.guid,
                                "assetPath": u.asset_path,
                                "type": unity_asset_type(&u.asset_path),
                                "size": u.bytes,
                                "hasPreview": false,
                                "package": label,
                                "packageSource": e.entry_path,
                            }));
                        }
                    }
                }
                packages.push(json!({
                    "label": label,
                    "source": e.entry_path,
                    "size": e.bytes,
                    "assets": count,
                }));
            }
            if !db_had_rows && !assets.is_empty() {
                db_had_rows = true;
                let _ = db_had_rows;
            }
        }
    }

    let mut by_type: HashMap<String, i64> = HashMap::new();
    for x in &assets {
        let t = x
            .get("type")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .unwrap_or("other");
        *by_type.entry(t.to_string()).or_insert(0) += 1;
    }
    let total = assets.len();
    Ok(Json(json!({
        "assets": assets,
        "total": total,
        "byType": by_type,
        "packages": packages,
        "container": container,
    })))
}

pub async fn get_asset_entry(
    State(state): State<AppState>,
    Path(id): Path<i64>,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Response, ApiError> {
    let entry_path = q
        .get("path")
        .map(|s| s.as_str())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| AppError::invalid("path 必填"))?;
    let conn = state.db.conn()?;
    let a = get_asset_json(&conn, id, true)?
        .ok_or_else(|| AppError::not_found("资产不存在"))?;
    let container = a.get("container").and_then(|v| v.as_str()).unwrap_or("");
    let file_path = a.get("path").and_then(|v| v.as_str()).unwrap_or("");
    let ct = content_type_for(entry_path);

    if container == "unitypackage" {
        let guid: Option<String> = conn
            .query_row(
                "SELECT guid FROM unitypackage_assets WHERE asset_id=?1 AND asset_path=?2 LIMIT 1",
                params![id, entry_path],
                |r| r.get(0),
            )
            .ok();
        let target_guid = if let Some(g) = guid {
            Some(g)
        } else {
            list_unitypackage_assets(StdPath::new(file_path))
                .ok()
                .and_then(|list| {
                    list.into_iter()
                        .find(|u| u.asset_path == entry_path)
                        .map(|u| u.guid)
                })
        };
        let Some(g) = target_guid else {
            return Err(ApiError(AppError::not_found("包里没有这个文件")));
        };
        let buf = read_unitypackage_entry_bytes(StdPath::new(file_path), &g, 64 * 1024 * 1024)?
            .ok_or_else(|| {
                AppError::not_found(format!(
                    "包里没有这个文件（guid {} 缺少 asset 条目）",
                    g.chars().take(8).collect::<String>()
                ))
            })?;
        return Ok(entry_bytes_response(ct, buf));
    }

    if is_archive_container(container) {
        let nested_param = q.get("nested").map(|s| s.as_str()).filter(|s| !s.is_empty());
        let package_param = q.get("package").map(|s| s.as_str()).filter(|s| !s.is_empty());
        let guid_param = q.get("guid").map(|s| s.as_str()).filter(|s| !s.is_empty());

        if let Some(nested) = nested_param {
            let nested_file = ensure_cached_nested_entry(&state, id, StdPath::new(file_path), nested, 512 * 1024 * 1024)?;
            if nested.to_ascii_lowercase().ends_with(".unitypackage") {
                let buf = read_nested_unitypackage_entry(&nested_file, entry_path, guid_param)?
                    .ok_or_else(|| AppError::not_found(format!("内层 unitypackage 未找到文件：{entry_path}")))?;
                return Ok(entry_bytes_response(ct, buf));
            }
            let td = tempfile::tempdir()?;
            let dest = td.path().join("entry.bin");
            extract_archive_entry_to_file(&nested_file, entry_path, &dest, 16 * 1024 * 1024)?;
            let buf = tokio::fs::read(&dest).await?;
            return Ok(entry_bytes_response(ct, buf));
        }

        if let Some(pkg_entry) = package_param {
            let upkg_file = ensure_cached_nested_entry(&state, id, StdPath::new(file_path), pkg_entry, 512 * 1024 * 1024)?;
            let buf = read_nested_unitypackage_entry(&upkg_file, entry_path, guid_param)?
                .ok_or_else(|| AppError::not_found(format!("包里没有这个文件：{entry_path}")))?;
            return Ok(entry_bytes_response(ct, buf));
        }

        let td = tempfile::tempdir()?;
        let dest = td.path().join("entry.bin");
        match extract_archive_entry_to_file(StdPath::new(file_path), entry_path, &dest, 16 * 1024 * 1024) {
            Ok(_) => {
                let buf = tokio::fs::read(&dest).await?;
                return Ok(entry_bytes_response(ct, buf));
            }
            Err(first_err) if first_err.code == "NOT_FOUND" => {
                // Fallback: entry may belong to a .unitypackage embedded inside this archive.
                if let Ok(entries) = list_archive_entries(StdPath::new(file_path)) {
                    for e in entries
                        .into_iter()
                        .filter(|e| !e.is_dir && e.entry_path.to_ascii_lowercase().ends_with(".unitypackage"))
                        .take(6)
                    {
                        if let Ok(upkg_file) = ensure_cached_nested_entry(&state, id, StdPath::new(file_path), &e.entry_path, 512 * 1024 * 1024) {
                            if let Ok(Some(buf)) = read_nested_unitypackage_entry(&upkg_file, entry_path, guid_param) {
                                return Ok(entry_bytes_response(ct, buf));
                            }
                        }
                    }
                }
                return Err(ApiError(first_err));
            }
            Err(e) => return Err(ApiError(e)),
        }
    }

    Err(ApiError(AppError::invalid(format!(
        "容器类型 {container} 暂不支持直接读取包内条目"
    ))))
}

pub async fn extract_temp(
    State(state): State<AppState>,
    Path(id): Path<i64>,
    body: Option<Json<Value>>,
) -> ApiResult<Json<Value>> {
    let conn = state.db.conn()?;
    let a = get_asset_json(&conn, id, true)?
        .ok_or_else(|| AppError::not_found("资产不存在"))?;
    let file_path = a.get("path").and_then(|v| v.as_str()).unwrap_or("").to_string();
    let container = a.get("container").and_then(|v| v.as_str()).unwrap_or("").to_string();
    drop(conn);
    if !is_archive_container(&container) {
        return Err(ApiError(AppError::invalid(
            "临时解压目前仅支持 zip / rar / 7z 归档",
        )));
    }
    let entry_prefix = body
        .as_ref()
        .and_then(|b| b.get("entryPrefix"))
        .and_then(|v| v.as_str())
        .map(|s| s.replace('\\', "/").trim_start_matches('/').to_string())
        .unwrap_or_default();

    let staging = state.staging_dir();
    tokio::fs::create_dir_all(&staging).await?;
    let out_dir = staging.join(format!("temp-{id}-{}", uuid::Uuid::new_v4().simple()));
    tokio::fs::create_dir_all(&out_dir).await?;

    let prefix_opt = if entry_prefix.is_empty() {
        None
    } else {
        Some(entry_prefix.as_str())
    };
    let (extracted, total_bytes) =
        extract_archive_to_dir(StdPath::new(&file_path), prefix_opt, &out_dir, 512 * 1024 * 1024)?;
    Ok(Json(json!({
        "ok": true,
        "assetId": id,
        "dir": out_dir.to_string_lossy(),
        "files": extracted,
        "extracted": extracted,
        "bytes": total_bytes,
        "reused": false,
    })))
}

pub async fn reindex_asset(
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> ApiResult<Json<Value>> {
    let (item_id, container, file_path) = {
        let conn = state.db.conn()?;
        let a = get_asset_json(&conn, id, true)?
            .ok_or_else(|| AppError::not_found("资产不存在"))?;
        let item_id = a.get("item_id").and_then(|v| v.as_i64()).unwrap_or(0);
        let container = a.get("container").and_then(|v| v.as_str()).unwrap_or("").to_string();
        let file_path = a.get("path").and_then(|v| v.as_str()).unwrap_or("").to_string();
        if !StdPath::new(&file_path).exists() {
            conn.execute(
                "UPDATE assets SET status='missing', index_state='failed', index_error='文件不存在' WHERE id=?1",
                [id],
            )?;
            return Ok(Json(json!({ "ok": false, "assetId": id, "status": "missing" })));
        }
        (item_id, container, file_path)
    };
    let p = StdPath::new(&file_path);

    let meta = tokio::fs::metadata(p).await?;
    let size = meta.len() as i64;
    let mtime = meta
        .modified()
        .ok()
        .map(|t| chrono::DateTime::<chrono::Utc>::from(t).to_rfc3339_opts(chrono::SecondsFormat::Millis, true));

    // Compute sha256 if <= 256 MiB synchronously
    let mut sha_hex: Option<String> = None;
    if meta.len() <= 256 * 1024 * 1024 {
        if let Ok(mut f) = File::open(p) {
            let mut hasher = Sha256::new();
            let mut buf = [0u8; 65536];
            loop {
                match f.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => hasher.update(&buf[..n]),
                    Err(_) => break,
                }
            }
            sha_hex = Some(hex::encode(hasher.finalize()));
        }
    }

    let conn = state.db.conn()?;
    let mut entry_count = 0usize;
    let mut index_state = "done";
    let mut listing_json: Option<String> = None;
    if is_archive_container(&container) {
        match list_archive_entries(p) {
            Ok(entries) => {
                entry_count = entries.len();
                conn.execute("DELETE FROM archive_entries WHERE asset_id=?1", [id])?;
                for e in &entries {
                    let ext = StdPath::new(&e.entry_path)
                        .extension()
                        .and_then(|s| s.to_str())
                        .map(|s| format!(".{}", s.to_ascii_lowercase()));
                    let _ = conn.execute(
                        "INSERT OR IGNORE INTO archive_entries(asset_id, entry_path, entry_size, is_dir, ext) VALUES (?1,?2,?3,?4,?5)",
                        params![id, e.entry_path, e.bytes as i64, if e.is_dir { 1 } else { 0 }, ext],
                    );
                }
                let upkgs: Vec<_> = entries
                    .iter()
                    .filter(|e| !e.is_dir && e.entry_path.to_ascii_lowercase().ends_with(".unitypackage"))
                    .take(6)
                    .collect();
                if !upkgs.is_empty() {
                    let _ = conn.execute("DELETE FROM unitypackage_assets WHERE asset_id=?1", [id]);
                    if let Ok(td) = tempfile::tempdir() {
                        let dest = td.path().join("pkg.unitypackage");
                        for u_ent in upkgs {
                            if extract_archive_entry_to_file(p, &u_ent.entry_path, &dest, 256 * 1024 * 1024).is_ok() {
                                if let Ok(upkg_assets) = list_unitypackage_assets(&dest) {
                                    for u in &upkg_assets {
                                        let t = unity_asset_type(&u.asset_path);
                                        let _ = conn.execute(
                                            "INSERT OR IGNORE INTO unitypackage_assets(asset_id, guid, asset_path, type, size, has_preview) VALUES (?1,?2,?3,?4,?5,0)",
                                            params![id, u.guid, u.asset_path, t, u.bytes as i64],
                                        );
                                    }
                                }
                                let _ = std::fs::remove_file(&dest);
                            }
                        }
                    }
                }
                listing_json = Some(
                    json!({
                        "mode": "metadata",
                        "complete": true,
                        "contentReadLimited": false,
                        "stoppedReason": Value::Null,
                        "flags": [],
                        "listedEntries": entries.len(),
                    })
                    .to_string(),
                );
            }
            Err(_) => {
                index_state = "failed";
            }
        }
    } else if container == "unitypackage" {
        match list_unitypackage_assets(p) {
            Ok(assets) => {
                entry_count = assets.len();
                conn.execute("DELETE FROM unitypackage_assets WHERE asset_id=?1", [id])?;
                for u in &assets {
                    let t = unity_asset_type(&u.asset_path);
                    let _ = conn.execute(
                        "INSERT OR IGNORE INTO unitypackage_assets(asset_id, guid, asset_path, type, size, has_preview) VALUES (?1,?2,?3,?4,?5,0)",
                        params![id, u.guid, u.asset_path, t, u.bytes as i64],
                    );
                }
            }
            Err(_) => {
                index_state = "failed";
            }
        }
    }

    let now = now_iso();
    conn.execute(
        "UPDATE assets SET status='present', size=?1, mtime=?2, sha256=COALESCE(?3, sha256), \
         sha256_state=CASE WHEN ?3 IS NOT NULL THEN 'ok' ELSE sha256_state END, \
         index_state=?4, index_error=CASE WHEN ?4='done' THEN NULL ELSE index_error END, \
         indexed_at=?5, last_verified_at=?5, archive_listing=COALESCE(?6, archive_listing) WHERE id=?7",
        params![size, mtime, sha_hex, index_state, now, listing_json, id],
    )?;
    if item_id > 0 {
        let _ = super::classify::match_item_avatars_db(&conn, item_id);
        let _ = super::classify::apply_category_evidence(&conn, item_id, true);
        let _ = reindex_item_search(&conn, item_id);
    }
    Ok(Json(json!({
        "ok": index_state == "done",
        "assetId": id,
        "itemId": item_id,
        "entries": entry_count,
        "sha256": sha_hex,
        "indexState": index_state,
    })))
}
