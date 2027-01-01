use super::super::common::*;
use crate::error::{ApiError, ApiResult};
use crate::state::AppState;
use av_core::error::AppError;
use av_db::repo::now_iso;
use axum::extract::{Path, State};
use axum::Json;
use rusqlite::{params, OptionalExtension};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::path::Path as StdPath;

const IMAGE_EXTS: &[&str] = &["png", "jpg", "jpeg", "webp", "gif", "bmp"];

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
    let mut next_pos: i64 = {
        let conn = state.db.conn()?;
        if item_row_json(&conn, item_id)?.is_none() {
            return Err(ApiError(AppError::not_found("条目不存在")));
        }
        conn.query_row(
            "SELECT COALESCE(MAX(position), -1) + 1 FROM item_images WHERE item_id=?1",
            [item_id],
            |r| r.get(0),
        )
        .unwrap_or(0)
    };
    let media_dir = state.media_dir();
    let mut added = Vec::new();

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
            let Ok(bytes) = tokio::fs::read(p).await else { continue; };
            let (fp, tp, w, h, nbytes, sha) = save_media_image(&media_dir, item_id, &bytes, &ext)?;
            let conn = state.db.conn()?;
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
        let conn = state.db.conn()?;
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
            let conn = state.db.conn()?;
            conn.execute(
                "UPDATE items SET cover_image_id=?1, updated_at=?2 WHERE id=?3",
                params![first_id, now_iso(), item_id],
            )?;
        }
    }
    if !added.is_empty() {
        let conn = state.db.conn()?;
        auto_promote_ready_inbox_items(&conn, Some(item_id));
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
        auto_promote_ready_inbox_items(&conn, Some(item_id));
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
