use crate::routes::domain_a::common::attach_tags;
use crate::routes::domain_c::common::{
    create_item, ensure_root, ext_lowercase, find_matching_root_id, get_item_by_source,
    iso_from_system_time, parse_price_yen, resolve_root_id, sha256_file_bounded, sha256_text,
    stem_str, upsert_asset,
};
use crate::state::AppState;
use av_core::archive::{is_archive_container, list_archive_entries, list_unitypackage_assets};
use av_core::booth::{extract_booth_id, is_allowed_booth_url, BoothItemMeta};
use av_core::images::{make_thumbnail, probe_image};
use av_core::pathnorm::normalize_path;
use av_db::repo::now_iso;
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::SystemTime;
use tokio::sync::watch;

use crate::worker::lease::ClaimedJob;
use crate::worker::mark_search_dirty;

const MAX_GALLERY_IMAGES: usize = 40;
const MAX_IMAGE_PIXELS: u64 = 64_000_000;
const LARGE_IMAGE_BYTES: usize = 128 * 1024;

// ---------- import_url ----------

pub(in crate::worker) async fn handle_import_url_job(
    state: &AppState,
    job: &ClaimedJob,
    shutdown_rx: &watch::Receiver<bool>,
) -> Result<Value, String> {
    let raw_url = job
        .payload
        .get("url")
        .or_else(|| job.payload.get("sourceUrl"))
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "import_url missing payload.url".to_string())?;

    let booth_id = extract_booth_id(&raw_url)
        .ok_or_else(|| format!("unable to extract BOOTH item id from url: {raw_url}"))?;

    let meta = state
        .booth
        .fetch_item(&booth_id)
        .await
        .map_err(|e| e.to_string())?;

    let db = state.db.clone();
    let meta_for_db = meta.clone();
    let existing_hint = job.item_id;
    let item_id = tokio::task::spawn_blocking(move || -> Result<i64, String> {
        let conn = db.conn().map_err(|e| e.to_string())?;
        let t = now_iso();
        let item_id = if let Some(hint) = existing_hint {
            let exists: bool = conn
                .query_row("SELECT 1 FROM items WHERE id = ?1", [hint], |_| Ok(true))
                .optional()
                .map_err(|e| e.to_string())?
                .unwrap_or(false);
            if exists {
                hint
            } else {
                upsert_booth_item(&conn, &meta_for_db, &raw_url)?
            }
        } else {
            upsert_booth_item(&conn, &meta_for_db, &raw_url)?
        };
        let price_yen = parse_price_yen(meta_for_db.price.as_deref());
        let title_fallback = if meta_for_db.title.trim().is_empty() {
            format!("BOOTH #{booth_id}")
        } else {
            meta_for_db.title.clone()
        };
        conn.execute(
            "UPDATE items SET title = ?1, description = COALESCE(?2, description), \
             shop_name = COALESCE(?3, shop_name), author = COALESCE(?4, author), \
             source_site = 'booth', source_item_id = ?5, source_url = ?6, canonical_url = ?7, \
             category_name = COALESCE(?8, category_name), price_text = COALESCE(?9, price_text), \
             price_yen = COALESCE(?10, price_yen), source_gone = 0, last_checked_at = ?11, updated_at = ?11 \
             WHERE id = ?12",
            params![
                title_fallback,
                meta_for_db.description,
                meta_for_db.shop_name,
                meta_for_db.author,
                meta_for_db.item_id,
                meta_for_db.canonical_url,
                meta_for_db.canonical_url,
                meta_for_db.category_name,
                meta_for_db.price,
                price_yen,
                t,
                item_id,
            ],
        )
        .map_err(|e| e.to_string())?;
        if !meta_for_db.tags.is_empty() {
            let _ = attach_tags(&conn, item_id, &meta_for_db.tags, "auto");
        }
        record_booth_snapshot(&conn, item_id, &meta_for_db, &t);
        let _ = crate::routes::domain_a::classify::match_item_avatars_db(&conn, item_id);
        let _ = crate::routes::domain_a::classify::apply_category_evidence(&conn, item_id, true);
        Ok(item_id)
    })
    .await
    .map_err(|e| e.to_string())??;

    // Download up to 12 gallery images
    let media_dir = state.media_dir();
    let mut images_added = 0usize;
    let mut next_pos: i64 = {
        let conn = state.db.conn().map_err(|e| e.to_string())?;
        conn.query_row(
            "SELECT COALESCE(MAX(position), -1) + 1 FROM item_images WHERE item_id = ?1",
            [item_id],
            |r| r.get(0),
        )
        .unwrap_or(0)
    };

    for (idx, img_url) in meta.images.iter().take(MAX_GALLERY_IMAGES).enumerate() {
        if *shutdown_rx.borrow() {
            break;
        }
        if !is_allowed_booth_url(img_url) {
            continue;
        }
        let resp = match state.booth.http().get(img_url).send().await {
            Ok(r) if r.status().is_success() => r,
            _ => continue,
        };
        let bytes = match resp.bytes().await {
            Ok(b) if !b.is_empty() => b,
            _ => continue,
        };
        let db = state.db.clone();
        let media_dir = media_dir.clone();
        let img_url_owned = img_url.clone();
        let role = if idx == 0 { "cover" } else { "gallery" };
        let inserted = tokio::task::spawn_blocking(move || -> bool {
            let Ok((file_path, thumb_path, width, height, nbytes, sha)) =
                save_worker_image(&media_dir, item_id, &bytes)
            else {
                return false;
            };
            let Ok(conn) = db.conn() else { return false };
            let dup_sha: bool = conn
                .query_row(
                    "SELECT 1 FROM item_images WHERE item_id = ?1 AND sha256 = ?2 LIMIT 1",
                    params![item_id, sha],
                    |_| Ok(true),
                )
                .optional()
                .ok()
                .flatten()
                .unwrap_or(false);
            if dup_sha {
                return false;
            }
            conn.execute(
                "INSERT OR IGNORE INTO item_images(item_id, role, origin, source_url, file_path, thumb_path, width, height, bytes, sha256, position, created_at) \
                 VALUES (?1, ?2, 'booth', ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
                params![
                    item_id,
                    role,
                    img_url_owned,
                    file_path,
                    thumb_path,
                    width.map(|v| v as i64),
                    height.map(|v| v as i64),
                    nbytes as i64,
                    sha,
                    next_pos,
                    now_iso(),
                ],
            )
            .map(|ch| ch > 0)
            .unwrap_or(false)
        })
        .await
        .unwrap_or(false);
        if inserted {
            images_added += 1;
            next_pos += 1;
        }
    }

    // Optional Layer-2 auto-translate title into Chinese on BOOTH import
    let auto_tx = {
        let db_cfg = state.db.clone();
        tokio::task::spawn_blocking(move || {
            let conn = db_cfg.conn().ok()?;
            if !crate::routes::domain_a::common::is_auto_translate_enabled(&conn) {
                return None;
            }
            Some(crate::routes::domain_a::common::load_translate_config(&conn))
        })
        .await
        .ok()
        .flatten()
    };
    let mut translated_title_zh: Option<String> = None;
    if let Some(cfg) = auto_tx {
        if av_core::translate::needs_translation(&meta.title, &cfg.target_lang) {
            let client = state.booth.client();
            if let Ok(zh) = av_core::translate::translate_text(&client, &cfg, &meta.title, false).await {
                if !zh.trim().is_empty() {
                    translated_title_zh = Some(zh);
                }
            }
        }
    }

    let db = state.db.clone();
    tokio::task::spawn_blocking(move || {
        if let Ok(conn) = db.conn() {
            let _ = conn.execute(
                "UPDATE items SET cover_image_id = ( \
                    SELECT id FROM item_images WHERE item_id = ?1 ORDER BY position ASC, id ASC LIMIT 1 \
                 ) WHERE id = ?1 AND cover_image_id IS NULL",
                [item_id],
            );
            if let Some(ref zh) = translated_title_zh {
                let _ = conn.execute(
                    "UPDATE items SET title_zh = ?1 WHERE id = ?2 AND (title_zh IS NULL OR TRIM(title_zh) = '')",
                    params![zh, item_id],
                );
                crate::routes::domain_a::common::sync_items_fts(&conn, item_id);
            }
            crate::routes::domain_a::common::auto_promote_ready_inbox_items(&conn, Some(item_id));
            mark_search_dirty(&conn, item_id);
            crate::routes::domain_a::ai_enrich::maybe_enqueue_auto_ai_jobs(&conn, item_id);
        }
    })
    .await
    .map_err(|e| e.to_string())?;

    Ok(json!({
        "itemId": item_id,
        "boothId": meta.item_id,
        "title": meta.title,
        "imagesAdded": images_added,
    }))
}

fn upsert_booth_item(conn: &Connection, meta: &BoothItemMeta, raw_url: &str) -> Result<i64, String> {
    if let Some(existing) = get_item_by_source(conn, "booth", &meta.item_id).map_err(|e| e.0.to_string())? {
        return Ok(existing.id);
    }
    let title = if meta.title.trim().is_empty() {
        format!("BOOTH #{}", meta.item_id)
    } else {
        meta.title.clone()
    };
    create_item(
        conn,
        None,
        &title,
        "booth",
        Some(&meta.item_id),
        Some(raw_url),
        Some(&meta.canonical_url),
        "inbox",
    )
    .map_err(|e| e.0.to_string())
}

fn save_worker_image(
    media_dir: &Path,
    item_id: i64,
    bytes: &[u8],
) -> Result<(String, Option<String>, Option<u32>, Option<u32>, usize, String), String> {
    let sha = hex::encode(Sha256::digest(bytes));
    let prefix = &sha[..16];
    let item_dir = media_dir.join(item_id.to_string());
    std::fs::create_dir_all(&item_dir).map_err(|e| e.to_string())?;

    let probe = probe_image(bytes, Some(MAX_IMAGE_PIXELS)).ok();
    let orig_ext = match probe.as_ref().map(|p| p.format.as_str()) {
        Some("jpeg") => "jpg",
        Some("png") => "png",
        Some("webp") => "webp",
        Some("gif") => "gif",
        Some("bmp") => "bmp",
        _ => "jpg",
    };
    let is_gif = orig_ext == "gif";
    let (mut width, mut height) = (probe.as_ref().map(|p| p.width), probe.as_ref().map(|p| p.height));

    // Convert large non-GIF images to WebP to save disk space
    let should_convert = !is_gif
        && (bytes.len() > LARGE_IMAGE_BYTES
            || width.unwrap_or(0) > 1920
            || height.unwrap_or(0) > 1920);
    let converted_webp = if should_convert {
        make_thumbnail(bytes, 1920, "webp", Some(85), Some(MAX_IMAGE_PIXELS))
            .ok()
            .filter(|res| orig_ext != "webp" || res.data.len() < bytes.len())
            .filter(|res| res.data.len() < bytes.len())
    } else {
        None
    };

    let (main_rel, main_len) = if let Some(ref webp) = converted_webp {
        let rel = format!("{item_id}/{prefix}.webp");
        let p = media_dir.join(&rel);
        if !p.exists() {
            std::fs::write(&p, &webp.data).map_err(|e| e.to_string())?;
        }
        width = Some(webp.width);
        height = Some(webp.height);
        (rel, webp.data.len())
    } else {
        let rel = format!("{item_id}/{prefix}.{orig_ext}");
        let p = media_dir.join(&rel);
        if !p.exists() {
            std::fs::write(&p, bytes).map_err(|e| e.to_string())?;
        }
        (rel, bytes.len())
    };

    let thumb_path = match make_thumbnail(bytes, 512, "webp", Some(82), Some(MAX_IMAGE_PIXELS)) {
        Ok(th) => {
            let rel_tp = format!("{item_id}/{prefix}.thumb.webp");
            let tp = media_dir.join(&rel_tp);
            if !tp.exists() {
                if std::fs::write(&tp, &th.data).is_ok() {
                    Some(rel_tp)
                } else {
                    None
                }
            } else {
                Some(rel_tp)
            }
        }
        Err(_) => None,
    };

    Ok((main_rel, thumb_path, width, height, main_len, sha))
}

fn booth_projection(meta: &BoothItemMeta) -> Value {
    json!({
        "itemId": meta.item_id,
        "url": meta.canonical_url,
        "title": meta.title,
        "priceText": meta.price,
        "images": meta.images,
        "files": meta.files.iter().map(|f| &f.name).collect::<Vec<_>>(),
    })
}

fn record_booth_snapshot(conn: &Connection, item_id: i64, meta: &BoothItemMeta, ts: &str) -> (String, String, Option<String>) {
    let proj = booth_projection(meta);
    let json_hash = sha256_text(&proj.to_string());
    let files_json = serde_json::to_string(
        &meta
            .files
            .iter()
            .map(|f| json!({ "name": f.name, "size": f.size_text }))
            .collect::<Vec<_>>(),
    )
    .unwrap_or_else(|_| "[]".to_string());
    let img_json = serde_json::to_string(&meta.images).unwrap_or_else(|_| "[]".to_string());
    let _ = conn.execute(
        "INSERT INTO source_snapshots(item_id, captured_at, provider, json_hash, files_json, price_text, image_urls_json) \
         VALUES (?1, ?2, 'booth', ?3, ?4, ?5, ?6)",
        params![item_id, ts, json_hash, files_json, meta.price, img_json],
    );
    (json_hash, files_json, meta.price.clone())
}

// ---------- import_file ----------

/// Stream-copy a local file into `dest_dir` safely:
/// - Reuses an already-identical target file (idempotent retry)
/// - Never overwrites a different-content file with the same name
/// - Copies via sibling temp file, verifies byte count & SHA-256, preserves original mtime, then atomically renames.
fn copy_file_to_destination(
    src_path: &Path,
    src_size: u64,
    src_sha256: &str,
    src_mtime: Option<SystemTime>,
    dest_dir: &Path,
    job_id: i64,
) -> Result<(PathBuf, bool), String> {
    if !dest_dir.exists() {
        std::fs::create_dir_all(dest_dir)
            .map_err(|e| format!("无法创建导入目标目录 ({}): {e}", dest_dir.display()))?;
    }
    if !dest_dir.is_dir() {
        return Err(format!("导入目标不是有效目录：{}", dest_dir.display()));
    }
    let file_name = src_path
        .file_name()
        .ok_or_else(|| format!("无法解析源文件名：{}", src_path.display()))?;
    let target_path = dest_dir.join(file_name);

    let src_norm = normalize_path(&src_path.to_string_lossy());
    let target_norm = normalize_path(&target_path.to_string_lossy());
    if src_norm == target_norm {
        return Ok((target_path, false));
    }

    if let Ok(existing_meta) = std::fs::symlink_metadata(&target_path) {
        if !existing_meta.is_file() {
            return Err(format!(
                "导入目录已有同名目录或非普通文件：{}",
                file_name.to_string_lossy()
            ));
        }
        let (existing_sha, existing_size) = sha256_file_bounded(&target_path, None, None)
            .map_err(|code| format!("校验目标目录同名文件失败 ({}): {code}", target_path.display()))?;
        if existing_size == src_size && existing_sha.eq_ignore_ascii_case(src_sha256) {
            return Ok((target_path, false));
        }
        return Err(format!(
            "导入目录已有不同内容的同名文件：{}",
            file_name.to_string_lossy()
        ));
    }

    let tmp_name = format!(".av-import-{}-{}.tmp", std::process::id(), job_id);
    let tmp_path = dest_dir.join(tmp_name);
    let copy_res: Result<(), String> = (|| {
        let mut reader = std::fs::File::open(src_path)
            .map_err(|e| format!("打开源文件失败 ({}): {e}", src_path.display()))?;
        let mut writer = std::fs::File::create(&tmp_path)
            .map_err(|e| format!("创建目标临时文件失败 ({}): {e}", tmp_path.display()))?;
        let mut buf = vec![0u8; 1024 * 1024];
        let mut hasher = Sha256::new();
        let mut copied_bytes: u64 = 0;
        loop {
            let n = reader
                .read(&mut buf)
                .map_err(|e| format!("读取源文件失败 ({}): {e}", src_path.display()))?;
            if n == 0 {
                break;
            }
            writer
                .write_all(&buf[..n])
                .map_err(|e| format!("写入目标目录失败 ({}): {e}", tmp_path.display()))?;
            hasher.update(&buf[..n]);
            copied_bytes += n as u64;
        }
        writer
            .sync_all()
            .map_err(|e| format!("落盘同步失败 ({}): {e}", tmp_path.display()))?;
        if let Some(mt) = src_mtime {
            let _ = writer.set_modified(mt);
        }
        drop(writer);

        let copied_sha = hex::encode(hasher.finalize());
        if copied_bytes != src_size || !copied_sha.eq_ignore_ascii_case(src_sha256) {
            return Err("复制校验失败：源文件在复制过程中发生变化或内容不一致".to_string());
        }
        Ok(())
    })();

    if let Err(err) = copy_res {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(err);
    }

    if let Err(rename_err) = std::fs::rename(&tmp_path, &target_path) {
        let _ = std::fs::remove_file(&tmp_path);
        if target_path.is_file() {
            if let Ok((existing_sha, existing_size)) = sha256_file_bounded(&target_path, None, None) {
                if existing_size == src_size && existing_sha.eq_ignore_ascii_case(src_sha256) {
                    return Ok((target_path, false));
                }
            }
        }
        return Err(format!(
            "将文件落位到目标目录失败 ({}): {rename_err}",
            target_path.display()
        ));
    }

    Ok((target_path, true))
}

pub(in crate::worker) async fn handle_import_file_job(state: &AppState, job: &ClaimedJob) -> Result<Value, String> {
    let raw_path = job
        .payload
        .get("path")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "import_file missing payload.path".to_string())?;
    let destination = job
        .payload
        .get("destination")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let job_id = job.id;
    let job_item_id = job.item_id;
    let payload = job.payload.clone();
    let db = state.db.clone();

    tokio::task::spawn_blocking(move || -> Result<Value, String> {
        let src_path = Path::new(&raw_path);
        let meta = std::fs::metadata(src_path)
            .map_err(|e| format!("file not accessible ({raw_path}): {e}"))?;
        if !meta.is_file() {
            return Err(format!("path is not a regular file: {raw_path}"));
        }
        let (sha256, size) = sha256_file_bounded(src_path, None, None)
            .map_err(|code| format!("failed to hash file ({raw_path}): {code}"))?;
        if let Some(exp) = payload.get("expected").and_then(|v| v.as_object()) {
            if let Some(exp_size) = exp.get("size").and_then(|v| v.as_u64()) {
                if size != exp_size {
                    return Err(format!(
                        "PRECHECK_STALE: 预检后源文件大小已变化 ({raw_path}: expected {exp_size}, actual {size})"
                    ));
                }
            }
            if let Some(exp_sha) = exp.get("sha256").and_then(|v| v.as_str()).filter(|s| !s.is_empty()) {
                if !sha256.eq_ignore_ascii_case(exp_sha) {
                    return Err(format!(
                        "PRECHECK_STALE: 预检后源文件内容已变化 ({raw_path})"
                    ));
                }
            }
        }
        let src_mtime_sys = meta.modified().ok();

        let (effective_path, copied) = if let Some(ref dest_dir_str) = destination {
            copy_file_to_destination(
                src_path,
                size,
                &sha256,
                src_mtime_sys,
                Path::new(dest_dir_str),
                job_id,
            )?
        } else {
            (PathBuf::from(&raw_path), false)
        };

        let effective_path_str = effective_path.to_string_lossy().into_owned();
        let eff_meta = std::fs::metadata(&effective_path).unwrap_or(meta);
        let mtime = eff_meta.modified().ok().or(src_mtime_sys).map(iso_from_system_time);
        let path_norm = normalize_path(&effective_path_str);
        let ext = ext_lowercase(&effective_path_str);
        let (container, kind) = classify_file_ext(&ext);
        let parent_dir = effective_path
            .parent()
            .map(|d| d.to_string_lossy().into_owned());

        let conn = db.conn().map_err(|e| e.to_string())?;
        let existing_asset: Option<(i64, i64)> = conn
            .query_row(
                "SELECT id, item_id FROM assets WHERE path_norm = ?1",
                [&path_norm],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(|e| e.to_string())?;

        let (item_id, asset_id) = if let Some((aid, iid)) = existing_asset {
            let t = now_iso();
            conn.execute(
                "UPDATE assets SET size = ?1, mtime = ?2, sha256 = ?3, sha256_state = 'done', \
                 status = 'present', last_verified_at = ?4 WHERE id = ?5",
                params![size as i64, mtime, sha256, t, aid],
            )
            .map_err(|e| e.to_string())?;
            (iid, aid)
        } else {
            let root_id = if let Some(ref dest_dir_str) = destination {
                match find_matching_root_id(&conn, &path_norm) {
                    Some(rid) => rid,
                    None => ensure_root(&conn, dest_dir_str, "managed")
                        .map_err(|e| e.0.to_string())?,
                }
            } else if let Some(gid) = payload.pointer("/group/rootId").and_then(|v| v.as_i64()).filter(|&n| n > 0) {
                gid
            } else {
                let fallback_root = payload
                    .pointer("/group/rootPath")
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.trim().is_empty())
                    .or(parent_dir.as_deref());
                resolve_root_id(&conn, &path_norm, fallback_root)
                    .map_err(|e| e.0.to_string())?
            };
            let iid = if let Some(hint) = job_item_id {
                hint
            } else if let Some(bid) = payload
                .pointer("/booth/itemId")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
            {
                if let Some(found) = get_item_by_source(&conn, "booth", bid).map_err(|e| e.0.to_string())? {
                    found.id
                } else {
                    let title = stem_str(&effective_path_str);
                    create_item(
                        &conn,
                        None,
                        &title,
                        "booth",
                        Some(bid),
                        Some(&format!("https://booth.pm/ja/items/{bid}")),
                        Some(&format!("https://booth.pm/ja/items/{bid}")),
                        "inbox",
                    )
                    .map_err(|e| e.0.to_string())?
                }
            } else {
                let title = stem_str(&effective_path_str);
                create_item(&conn, None, &title, "local", None, None, None, "inbox")
                    .map_err(|e| e.0.to_string())?
            };
            let (aid, _) = upsert_asset(
                &conn,
                iid,
                kind,
                container,
                &effective_path_str,
                &path_norm,
                root_id,
                size as i64,
                mtime.as_deref(),
                "import_file",
            )
            .map_err(|e| e.0.to_string())?;
            conn.execute(
                "UPDATE assets SET sha256 = ?1, sha256_state = 'done' WHERE id = ?2",
                params![sha256, aid],
            )
            .map_err(|e| e.to_string())?;
            (iid, aid)
        };

        let indexed_entries = index_asset_contents(&conn, asset_id, &effective_path, container);
        let _ = crate::routes::domain_a::classify::match_item_avatars_db(&conn, item_id);
        let _ = crate::routes::domain_a::classify::apply_category_evidence(&conn, item_id, true);
        crate::routes::domain_a::common::auto_promote_ready_inbox_items(&conn, Some(item_id));
        mark_search_dirty(&conn, item_id);
        crate::routes::domain_a::ai_enrich::maybe_enqueue_auto_ai_jobs(&conn, item_id);

        // If user pasted a BOOTH link during local file import, automatically enqueue
        // an import_url job to fetch full BOOTH metadata, description, tags, and images.
        let mut booth_fetch_job_id: Option<i64> = None;
        if let Some(bid) = payload
            .pointer("/booth/itemId")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
        {
            let img_cnt: i64 = conn
                .query_row(
                    "SELECT COUNT(*) FROM item_images WHERE item_id = ?1",
                    [item_id],
                    |r| r.get(0),
                )
                .unwrap_or(0);
            let has_desc: bool = conn
                .query_row(
                    "SELECT COALESCE(TRIM(description), '') <> '' FROM items WHERE id = ?1",
                    [item_id],
                    |r| r.get::<_, i64>(0),
                )
                .map(|v| v != 0)
                .unwrap_or(false);
            let already_queued: bool = conn
                .query_row(
                    "SELECT 1 FROM jobs WHERE kind = 'import_url' AND item_id = ?1 \
                     AND state IN ('queued', 'running', 'fetching') LIMIT 1",
                    [item_id],
                    |_| Ok(true),
                )
                .optional()
                .unwrap_or(None)
                .unwrap_or(false);
            if (!has_desc || img_cnt == 0) && !already_queued {
                let booth_url = payload
                    .pointer("/booth/canonicalUrl")
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.is_empty())
                    .map(|s| s.to_string())
                    .unwrap_or_else(|| format!("https://booth.pm/ja/items/{bid}"));
                let url_payload = json!({ "url": booth_url }).to_string();
                if conn
                    .execute(
                        "INSERT INTO jobs(kind, item_id, payload, state, attempts, priority, created_at) \
                         VALUES ('import_url', ?1, ?2, 'queued', 0, 10, ?3)",
                        params![item_id, url_payload, now_iso()],
                    )
                    .is_ok()
                {
                    booth_fetch_job_id = Some(conn.last_insert_rowid());
                }
            }
        }

        Ok(json!({
            "itemId": item_id,
            "assetId": asset_id,
            "path": effective_path_str,
            "copied": copied,
            "container": container,
            "sha256": sha256,
            "indexedEntries": indexed_entries,
            "boothFetchJobId": booth_fetch_job_id,
        }))
    })
    .await
    .map_err(|e| e.to_string())?
}

pub(in crate::worker) fn classify_file_ext(ext: &str) -> (&'static str, &'static str) {
    match ext {
        "unitypackage" => ("unitypackage", "package"),
        "zip" => ("zip", "archive"),
        "rar" => ("rar", "archive"),
        "7z" => ("7z", "archive"),
        "tar" | "gz" | "tgz" => ("tar", "archive"),
        "png" | "jpg" | "jpeg" | "webp" | "gif" | "psd" | "tif" | "tiff" => ("file", "image"),
        "fbx" | "blend" | "obj" | "glb" | "gltf" => ("file", "model"),
        _ => ("file", "other"),
    }
}

/// Stream and persist `.unitypackage` assets nested inside an archive asset (`.zip`/`.rar`/`.7z`).
/// Safe against duplicate GUIDs via `INSERT OR IGNORE`; caps at 40 nested packages (256 MiB each).
pub(crate) fn index_nested_unitypackages_for_asset(
    conn: &Connection,
    asset_id: i64,
    archive_path: &Path,
) -> usize {
    const MAX_NESTED_UPKG: usize = 40;
    const MAX_NESTED_UPKG_BYTES: u64 = 256 * 1024 * 1024;
    let nested = av_core::archive::list_nested_unitypackage_assets(
        archive_path,
        MAX_NESTED_UPKG,
        MAX_NESTED_UPKG_BYTES,
    );
    if nested.is_empty() {
        return 0;
    }
    let mut inserted = 0usize;
    for (_pkg_entry, upkg_assets) in nested {
        for a in upkg_assets {
            let e_ext = {
                let ex = ext_lowercase(&a.asset_path);
                if ex.is_empty() { None } else { Some(ex) }
            };
            if let Ok(ch) = conn.execute(
                "INSERT OR IGNORE INTO unitypackage_assets(asset_id, guid, asset_path, type, size, has_preview) \
                 VALUES (?1, ?2, ?3, ?4, ?5, 0)",
                params![asset_id, a.guid, a.asset_path, e_ext, a.bytes as i64],
            ) {
                if ch > 0 {
                    inserted += 1;
                }
            }
        }
    }
    inserted
}

/// Backfill `unitypackage_assets` for any present archive asset of `item_id` that lists nested
/// `.unitypackage` files in `archive_entries` but has zero rows in `unitypackage_assets`.
pub(crate) fn ensure_nested_unitypackages_indexed_for_item(conn: &Connection, item_id: i64) -> usize {
    let candidates: Vec<(i64, String)> = conn
        .prepare(
            "SELECT a.id, a.path FROM assets a \
             WHERE a.item_id = ?1 \
               AND a.status = 'present' \
               AND a.container IN ('zip', 'rar', '7z') \
               AND EXISTS ( \
                 SELECT 1 FROM archive_entries ae \
                 WHERE ae.asset_id = a.id AND LOWER(ae.entry_path) LIKE '%.unitypackage' \
               ) \
               AND NOT EXISTS ( \
                 SELECT 1 FROM unitypackage_assets ua WHERE ua.asset_id = a.id \
               )",
        )
        .ok()
        .and_then(|mut s| {
            s.query_map([item_id], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))
                .ok()
                .map(|it| it.flatten().collect())
        })
        .unwrap_or_default();

    let mut total = 0usize;
    for (aid, path_str) in candidates {
        let p = Path::new(&path_str);
        if p.is_file() {
            total += index_nested_unitypackages_for_asset(conn, aid, p);
        }
    }
    total
}

pub(in crate::worker) fn index_asset_contents(conn: &Connection, asset_id: i64, path: &Path, container: &str) -> usize {
    let ext = ext_lowercase(&path.to_string_lossy());
    let now = now_iso();
    if is_archive_container(container) || matches!(ext.as_str(), "zip" | "rar" | "7z") {
        match list_archive_entries(path) {
            Ok(entries) => {
                let count = entries.len();
                let has_nested_upkg = entries
                    .iter()
                    .any(|e| !e.is_dir && e.entry_path.to_ascii_lowercase().ends_with(".unitypackage"));
                let _ = conn.execute("DELETE FROM archive_entries WHERE asset_id = ?1", [asset_id]);
                for e in &entries {
                    let e_ext = if e.is_dir {
                        None
                    } else {
                        let ex = ext_lowercase(&e.entry_path);
                        if ex.is_empty() { None } else { Some(ex) }
                    };
                    let _ = conn.execute(
                        "INSERT OR IGNORE INTO archive_entries(asset_id, entry_path, entry_size, is_dir, ext) \
                         VALUES (?1, ?2, ?3, ?4, ?5)",
                        params![asset_id, e.entry_path, e.bytes as i64, if e.is_dir { 1 } else { 0 }, e_ext],
                    );
                }
                if has_nested_upkg {
                    let _ = conn.execute("DELETE FROM unitypackage_assets WHERE asset_id = ?1", [asset_id]);
                    let _ = index_nested_unitypackages_for_asset(conn, asset_id, path);
                }
                let listing_json = serde_json::json!({
                    "mode": "metadata",
                    "complete": true,
                    "contentReadLimited": false,
                    "stoppedReason": serde_json::Value::Null,
                    "flags": [],
                    "listedEntries": count,
                })
                .to_string();
                let _ = conn.execute(
                    "UPDATE assets SET index_state = 'done', index_error = NULL, indexed_at = ?1, archive_listing = ?2 WHERE id = ?3",
                    params![now, listing_json, asset_id],
                );
                count
            }
            Err(e) => {
                let _ = conn.execute(
                    "UPDATE assets SET index_state = 'failed', index_error = ?1 WHERE id = ?2",
                    params![e.to_string(), asset_id],
                );
                0
            }
        }
    } else if container == "unitypackage" || ext == "unitypackage" {
        match list_unitypackage_assets(path) {
            Ok(assets) => {
                let count = assets.len();
                let _ = conn.execute("DELETE FROM unitypackage_assets WHERE asset_id = ?1", [asset_id]);
                for a in &assets {
                    let e_ext = {
                        let ex = ext_lowercase(&a.asset_path);
                        if ex.is_empty() { None } else { Some(ex) }
                    };
                    let _ = conn.execute(
                        "INSERT OR IGNORE INTO unitypackage_assets(asset_id, guid, asset_path, type, size, has_preview) \
                         VALUES (?1, ?2, ?3, ?4, ?5, 0)",
                        params![asset_id, a.guid, a.asset_path, e_ext, a.bytes as i64],
                    );
                }
                let _ = conn.execute(
                    "UPDATE assets SET index_state = 'done', index_error = NULL, indexed_at = ?1 WHERE id = ?2",
                    params![now, asset_id],
                );
                count
            }
            Err(e) => {
                let _ = conn.execute(
                    "UPDATE assets SET index_state = 'failed', index_error = ?1 WHERE id = ?2",
                    params![e.to_string(), asset_id],
                );
                0
            }
        }
    } else {
        0
    }
}

// ---------- check_update ----------

pub(in crate::worker) async fn handle_check_update_job(state: &AppState, job: &ClaimedJob) -> Result<Value, String> {
    let item_id = job
        .item_id
        .or_else(|| job.payload.get("itemId").and_then(|v| v.as_i64()))
        .ok_or_else(|| "check_update missing item_id".to_string())?;

    let (source_site, source_item_id) = {
        let db = state.db.clone();
        tokio::task::spawn_blocking(move || -> Result<(String, Option<String>), String> {
            let conn = db.conn().map_err(|e| e.to_string())?;
            let row = conn
                .query_row(
                    "SELECT source_site, source_item_id FROM items WHERE id = ?1",
                    [item_id],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()
                .map_err(|e| e.to_string())?;
            row.ok_or_else(|| format!("item not found: {item_id}"))
        })
        .await
        .map_err(|e| e.to_string())??
    };

    if source_site != "booth" {
        return Ok(json!({ "itemId": item_id, "skipped": true, "reason": "not a booth item" }));
    }
    let Some(booth_id) = source_item_id.filter(|s| !s.trim().is_empty()) else {
        return Ok(json!({ "itemId": item_id, "skipped": true, "reason": "missing source_item_id" }));
    };

    match state.booth.fetch_item(&booth_id).await {
        Ok(meta) => {
            let db = state.db.clone();
            tokio::task::spawn_blocking(move || -> Result<Value, String> {
                let conn = db.conn().map_err(|e| e.to_string())?;
                let t = now_iso();
                let prev: Option<(Option<String>, Option<String>, Option<String>)> = conn
                    .query_row(
                        "SELECT json_hash, files_json, price_text FROM source_snapshots \
                         WHERE item_id = ?1 ORDER BY id DESC LIMIT 1",
                        [item_id],
                        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                    )
                    .optional()
                    .map_err(|e| e.to_string())?;
                let (new_hash, new_files_json, new_price) =
                    record_booth_snapshot(&conn, item_id, &meta, &t);
                let new_price_yen = parse_price_yen(new_price.as_deref());
                let _ = conn.execute(
                    "UPDATE items SET source_gone = 0, last_checked_at = ?1, \
                     price_text = COALESCE(?2, price_text), price_yen = COALESCE(?3, price_yen) WHERE id = ?4",
                    params![t, new_price, new_price_yen, item_id],
                );
                let mut changed = false;
                if let Some((prev_hash, prev_files, prev_price)) = prev {
                    if prev_hash.as_deref() != Some(new_hash.as_str()) {
                        changed = true;
                        let update_kind = if prev_files.as_deref() != Some(new_files_json.as_str()) {
                            let prev_len = prev_files
                                .as_deref()
                                .and_then(|s| serde_json::from_str::<Vec<Value>>(s).ok())
                                .map(|v| v.len())
                                .unwrap_or(0);
                            if meta.files.len() > prev_len {
                                "new_file"
                            } else {
                                "file_changed"
                            }
                        } else if prev_price.as_deref() != new_price.as_deref() {
                            "price_changed"
                        } else {
                            "file_changed"
                        };
                        let detail = json!({
                            "boothId": booth_id,
                            "title": meta.title,
                            "prevPrice": prev_price,
                            "price": new_price,
                            "filesCount": meta.files.len(),
                        });
                        let _ = conn.execute(
                            "INSERT INTO updates(item_id, detected_at, kind, detail_json, applied) \
                             VALUES (?1, ?2, ?3, ?4, 0)",
                            params![item_id, t, update_kind, detail.to_string()],
                        );
                    }
                }
                Ok(json!({
                    "itemId": item_id,
                    "boothId": booth_id,
                    "changed": changed,
                }))
            })
            .await
            .map_err(|e| e.to_string())?
        }
        Err(e) if e.status == 404 => {
            let db = state.db.clone();
            tokio::task::spawn_blocking(move || -> Result<Value, String> {
                let conn = db.conn().map_err(|e| e.to_string())?;
                let t = now_iso();
                let _ = conn.execute(
                    "UPDATE items SET source_gone = 1, last_checked_at = ?1 WHERE id = ?2",
                    params![t, item_id],
                );
                crate::routes::domain_a::common::auto_promote_ready_inbox_items(&conn, Some(item_id));
                let detail = json!({ "boothId": booth_id, "status": 404 });
                let _ = conn.execute(
                    "INSERT INTO updates(item_id, detected_at, kind, detail_json, applied) \
                     VALUES (?1, ?2, 'source_gone', ?3, 0)",
                    params![item_id, t, detail.to_string()],
                );
                Ok(json!({ "itemId": item_id, "boothId": booth_id, "sourceGone": true }))
            })
            .await
            .map_err(|e| e.to_string())?
        }
        Err(e) => Err(e.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copy_file_to_destination_copies_reuses_and_blocks_conflicts() {
        let base = std::env::temp_dir().join(format!("av-copy-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let src_dir = base.join("src");
        let dst_dir = base.join("dst");
        std::fs::create_dir_all(&src_dir).unwrap();
        std::fs::create_dir_all(&dst_dir).unwrap();

        let src_file = src_dir.join("sample.zip");
        std::fs::write(&src_file, b"hello-assetvault-copy").unwrap();
        let (sha, size) = sha256_file_bounded(&src_file, None, None).unwrap();
        let mt = std::fs::metadata(&src_file).unwrap().modified().ok();

        // 1. First copy succeeds and creates file in dst_dir
        let (target, copied) =
            copy_file_to_destination(&src_file, size, &sha, mt, &dst_dir, 1).unwrap();
        assert!(copied);
        assert_eq!(target, dst_dir.join("sample.zip"));
        assert_eq!(std::fs::read(&target).unwrap(), b"hello-assetvault-copy");

        // 2. Identical retry reuses existing target without failing
        let (target2, copied2) =
            copy_file_to_destination(&src_file, size, &sha, mt, &dst_dir, 2).unwrap();
        assert!(!copied2);
        assert_eq!(target2, target);

        // 3. Different-content collision is rejected without overwriting
        std::fs::write(&target, b"different-existing-file").unwrap();
        let err = copy_file_to_destination(&src_file, size, &sha, mt, &dst_dir, 3)
            .expect_err("must reject colliding different file");
        assert!(err.contains("不同内容的同名文件"));
        assert_eq!(std::fs::read(&target).unwrap(), b"different-existing-file");

        let _ = std::fs::remove_dir_all(&base);
    }
}
