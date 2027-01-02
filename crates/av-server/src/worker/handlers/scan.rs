use crate::routes::domain_c::common::{
    basename_str, create_item, ext_lowercase, iso_from_system_time, resolve_root_id, sha256_text,
    stem_str, upsert_asset,
};
use crate::state::AppState;
use av_core::archive::{extract_archive_entry_to_file, is_archive_container, list_archive_entries};
use av_core::pathnorm::{is_sub_path, normalize_path};
use av_db::repo::now_iso;
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Value};
use std::collections::HashSet;
use std::path::Path;

use super::import::{classify_file_ext, index_asset_contents};
use crate::worker::lease::ClaimedJob;
use crate::worker::mark_search_dirty;

// ---------- workbench_scan / workbench_scan_all / structure ----------

fn summarize_non_upkg_entries(entries: &[av_core::archive::ArchiveEntryInfo]) -> String {
    let mut file_count = 0usize;
    let mut ext_counts: std::collections::BTreeMap<String, usize> = std::collections::BTreeMap::new();
    for e in entries {
        if e.is_dir {
            continue;
        }
        file_count += 1;
        let ext = ext_lowercase(&e.entry_path);
        let key = if ext.is_empty() {
            "无扩展名".to_string()
        } else {
            format!(".{ext}")
        };
        *ext_counts.entry(key).or_insert(0) += 1;
    }
    if file_count == 0 {
        return "压缩包为空（未找到 .unitypackage 文件）".to_string();
    }
    let mut top: Vec<(String, usize)> = ext_counts.into_iter().collect();
    top.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    let kinds: Vec<String> = top
        .into_iter()
        .take(4)
        .map(|(k, c)| format!("{k}×{c}"))
        .collect();
    format!(
        "压缩包内不含 .unitypackage（共 {file_count} 个文件：{}），无法通过 UnityPackage 直接导入；请到素材详情页解压或直接将包内文件拖入 Unity Project",
        kinds.join("、")
    )
}

fn cleanup_stale_asset_units(conn: &Connection, asset_id: i64, keep_rel_paths: &[String]) {
    if keep_rel_paths.is_empty() {
        let _ = conn.execute("DELETE FROM asset_units WHERE asset_id = ?1", [asset_id]);
        return;
    }
    let ph = std::iter::repeat_n("?", keep_rel_paths.len())
        .collect::<Vec<_>>()
        .join(",");
    let sql = format!("DELETE FROM asset_units WHERE asset_id = ? AND rel_path NOT IN ({ph})");
    let mut params_v: Vec<rusqlite::types::Value> = Vec::with_capacity(keep_rel_paths.len() + 1);
    params_v.push(rusqlite::types::Value::Integer(asset_id));
    for rp in keep_rel_paths {
        params_v.push(rusqlite::types::Value::Text(rp.clone()));
    }
    let _ = conn.execute(&sql, rusqlite::params_from_iter(params_v.iter()));
}

pub(in crate::worker) async fn handle_workbench_scan_job(state: &AppState, job: &ClaimedJob) -> Result<Value, String> {
    let db = state.db.clone();
    let kind = job.kind.clone();
    let item_id = job.item_id.or_else(|| {
        job.payload
            .get("itemId")
            .and_then(|v| v.as_i64())
            .filter(|&n| n > 0)
    });
    let explicit_all = kind == "workbench_scan_all"
        || job.payload.get("all").and_then(|v| v.as_bool()).unwrap_or(false);
    let scan_all = explicit_all || (kind != "structure" && item_id.is_none());
    if !scan_all && item_id.is_none() {
        return Err("structure job missing itemId".to_string());
    }
    let only_missing = job
        .payload
        .get("onlyMissing")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);

    tokio::task::spawn_blocking(move || -> Result<Value, String> {
        let conn = db.conn().map_err(|e| e.to_string())?;
        let assets: Vec<(i64, i64, String, String, i64)> = if scan_all {
            let sql = if only_missing {
                "SELECT id, item_id, path, container, size FROM assets \
                 WHERE status <> 'trashed' \
                 AND NOT EXISTS (SELECT 1 FROM asset_units u WHERE u.asset_id = assets.id) \
                 ORDER BY id ASC"
            } else {
                "SELECT id, item_id, path, container, size FROM assets \
                 WHERE status <> 'trashed' \
                 ORDER BY id ASC"
            };
            let mut stmt = conn.prepare(sql).map_err(|e| e.to_string())?;
            let rows = stmt
                .query_map([], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
                })
                .map_err(|e| e.to_string())?
                .filter_map(|r| r.ok())
                .collect();
            rows
        } else {
            let Some(iid) = item_id else {
                return Err("Missing itemId for single-item scan".to_string());
            };
            let mut stmt = conn
                .prepare(
                    "SELECT id, item_id, path, container, size FROM assets \
                     WHERE item_id = ?1 AND status <> 'trashed' ORDER BY id ASC",
                )
                .map_err(|e| e.to_string())?;
            let rows = stmt
                .query_map([iid], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
                })
                .map_err(|e| e.to_string())?
                .filter_map(|r| r.ok())
                .collect();
            rows
        };

        let mut assets_scanned = 0usize;
        let mut units_upserted = 0usize;
        let mut dirty_items = std::collections::HashSet::new();

        for (asset_id, iid, asset_path, container, size) in assets {
            let p = Path::new(&asset_path);
            let now = now_iso();
            let name = basename_str(&asset_path);
            let ext = ext_lowercase(&asset_path);
            assets_scanned += 1;

            if !p.exists() {
                let reason = "本地源文件缺失或已被移动，无法分析结构";
                let ev = json!({ "reason": reason, "summary": reason }).to_string();
                let fmt = if container.trim().is_empty() { "unknown" } else { container.as_str() };
                let _ = conn.execute(
                    "INSERT INTO asset_units(asset_id, item_id, rel_path, format, kind, name, size, policy, importable, parse_state, parse_error, evidence_json, created_at, updated_at) \
                     VALUES (?1, ?2, '', ?3, 'container', ?4, ?5, 'unknown_structure', 0, 'failed', ?6, ?7, ?8, ?8) \
                     ON CONFLICT(asset_id, rel_path) DO UPDATE SET item_id = excluded.item_id, format = excluded.format, kind = 'container', name = excluded.name, size = excluded.size, policy = 'unknown_structure', importable = 0, parse_state = 'failed', parse_error = excluded.parse_error, evidence_json = excluded.evidence_json, updated_at = excluded.updated_at",
                    params![asset_id, iid, fmt, name, size, reason, ev, now],
                );
                cleanup_stale_asset_units(&conn, asset_id, &[String::new()]);
                units_upserted += 1;
                dirty_items.insert(iid);
                continue;
            }

            if !p.is_file() {
                let reason = "该资产是本地目录而非单个 .unitypackage，请直接打开目录或在素材详情页定位文件";
                let ev = json!({ "reason": reason, "summary": reason }).to_string();
                let _ = conn.execute(
                    "INSERT INTO asset_units(asset_id, item_id, rel_path, format, kind, name, size, policy, importable, parse_state, parse_error, evidence_json, created_at, updated_at) \
                     VALUES (?1, ?2, '', 'folder', 'container', ?3, ?4, 'unknown_structure', 0, 'ok', NULL, ?5, ?6, ?6) \
                     ON CONFLICT(asset_id, rel_path) DO UPDATE SET item_id = excluded.item_id, format = 'folder', kind = 'container', name = excluded.name, size = excluded.size, policy = 'unknown_structure', importable = 0, parse_state = 'ok', parse_error = NULL, evidence_json = excluded.evidence_json, updated_at = excluded.updated_at",
                    params![asset_id, iid, name, size, ev, now],
                );
                cleanup_stale_asset_units(&conn, asset_id, &[String::new()]);
                units_upserted += 1;
                dirty_items.insert(iid);
                continue;
            }

            if container == "unitypackage" || ext == "unitypackage" {
                let _ = conn.execute(
                    "INSERT INTO asset_units(asset_id, item_id, rel_path, format, kind, name, size, policy, importable, parse_state, parse_error, created_at, updated_at) \
                     VALUES (?1, ?2, '', 'unitypackage', 'unitypackage', ?3, ?4, 'single_unitypackage', 1, 'ok', NULL, ?5, ?5) \
                     ON CONFLICT(asset_id, rel_path) DO UPDATE SET item_id = excluded.item_id, name = excluded.name, size = excluded.size, policy = 'single_unitypackage', importable = 1, parse_state = 'ok', parse_error = NULL, updated_at = excluded.updated_at",
                    params![asset_id, iid, name, size, now],
                );
                cleanup_stale_asset_units(&conn, asset_id, &[String::new()]);
                units_upserted += 1;
                let has_upkg: i64 = conn
                    .query_row(
                        "SELECT COUNT(*) FROM unitypackage_assets WHERE asset_id = ?1",
                        [asset_id],
                        |r| r.get(0),
                    )
                    .unwrap_or(0);
                if has_upkg == 0 {
                    let _ = index_asset_contents(&conn, asset_id, p, "unitypackage");
                }
                dirty_items.insert(iid);
            } else if is_archive_container(&container) || matches!(ext.as_str(), "zip" | "rar" | "7z") {
                let target_container = if is_archive_container(&container) {
                    container.as_str()
                } else {
                    ext.as_str()
                };
                match list_archive_entries(p) {
                    Ok(entries) => {
                        let has_arch: i64 = conn
                            .query_row(
                                "SELECT COUNT(*) FROM archive_entries WHERE asset_id = ?1",
                                [asset_id],
                                |r| r.get(0),
                            )
                            .unwrap_or(0);
                        if has_arch == 0 {
                            let _ = index_asset_contents(&conn, asset_id, p, target_container);
                        }

                        let mut found_pkgs: Vec<(String, String, i64, bool)> = Vec::new();
                        let mut nested_archives: Vec<(String, u64)> = Vec::new();
                        for e in &entries {
                            if e.is_dir {
                                continue;
                            }
                            let low = e.entry_path.to_ascii_lowercase();
                            if low.ends_with(".unitypackage") {
                                found_pkgs.push((
                                    e.entry_path.clone(),
                                    basename_str(&e.entry_path),
                                    e.bytes as i64,
                                    false,
                                ));
                            } else if (low.ends_with(".zip") || low.ends_with(".rar") || low.ends_with(".7z"))
                                && e.bytes <= 512 * 1024 * 1024
                                && nested_archives.len() < 8
                            {
                                nested_archives.push((e.entry_path.clone(), e.bytes));
                            }
                        }

                        if !nested_archives.is_empty() {
                            if let Ok(td) = tempfile::tempdir() {
                                for (idx, (nested_path, _)) in nested_archives.iter().enumerate() {
                                    let nested_ext = ext_lowercase(nested_path);
                                    let tmp_file = td.path().join(format!(
                                        "nested-{idx}.{}",
                                        if nested_ext.is_empty() { "zip" } else { nested_ext.as_str() }
                                    ));
                                    if extract_archive_entry_to_file(p, nested_path, &tmp_file, 512 * 1024 * 1024).is_ok() {
                                        if let Ok(inner_entries) = list_archive_entries(&tmp_file) {
                                            for ie in inner_entries {
                                                if !ie.is_dir && ie.entry_path.to_ascii_lowercase().ends_with(".unitypackage") {
                                                    found_pkgs.push((
                                                        format!("{nested_path}::{}", ie.entry_path),
                                                        basename_str(&ie.entry_path),
                                                        ie.bytes as i64,
                                                        true,
                                                    ));
                                                }
                                            }
                                        }
                                        let _ = std::fs::remove_file(&tmp_file);
                                    }
                                }
                            }
                        }

                        if found_pkgs.is_empty() {
                            let reason = summarize_non_upkg_entries(&entries);
                            let ev = json!({ "reason": reason, "summary": reason }).to_string();
                            let _ = conn.execute(
                                "INSERT INTO asset_units(asset_id, item_id, rel_path, format, kind, name, size, policy, importable, parse_state, parse_error, evidence_json, created_at, updated_at) \
                                 VALUES (?1, ?2, '', ?3, 'container', ?4, ?5, 'unknown_structure', 0, 'ok', NULL, ?6, ?7, ?7) \
                                 ON CONFLICT(asset_id, rel_path) DO UPDATE SET item_id = excluded.item_id, format = excluded.format, kind = 'container', name = excluded.name, size = excluded.size, policy = 'unknown_structure', importable = 0, parse_state = 'ok', parse_error = NULL, evidence_json = excluded.evidence_json, updated_at = excluded.updated_at",
                                params![asset_id, iid, target_container, name, size, ev, now],
                            );
                            cleanup_stale_asset_units(&conn, asset_id, &[String::new()]);
                            units_upserted += 1;
                        } else {
                            let pkg_policy = if found_pkgs.len() == 1 {
                                "single_unitypackage"
                            } else {
                                "nested_unitypackage"
                            };
                            let mut keep_paths: Vec<String> = Vec::with_capacity(found_pkgs.len());
                            for (rel_path, pkg_name, pkg_size, is_nested) in found_pkgs {
                                let ev = json!({
                                    "nested": is_nested,
                                    "reason": if is_nested { "从内层压缩包发现的 .unitypackage" } else { "从压缩包内发现的 .unitypackage" }
                                })
                                .to_string();
                                let _ = conn.execute(
                                    "INSERT INTO asset_units(asset_id, item_id, rel_path, format, kind, name, size, policy, importable, parse_state, parse_error, evidence_json, created_at, updated_at) \
                                     VALUES (?1, ?2, ?3, 'unitypackage', 'unitypackage', ?4, ?5, ?6, 1, 'ok', NULL, ?7, ?8, ?8) \
                                     ON CONFLICT(asset_id, rel_path) DO UPDATE SET item_id = excluded.item_id, format = 'unitypackage', kind = 'unitypackage', name = excluded.name, size = excluded.size, policy = excluded.policy, importable = 1, parse_state = 'ok', parse_error = NULL, evidence_json = excluded.evidence_json, updated_at = excluded.updated_at",
                                    params![asset_id, iid, rel_path, pkg_name, pkg_size, pkg_policy, ev, now],
                                );
                                keep_paths.push(rel_path);
                                units_upserted += 1;
                            }
                            cleanup_stale_asset_units(&conn, asset_id, &keep_paths);
                        }
                        dirty_items.insert(iid);
                    }
                    Err(e) => {
                        let reason = format!("读取压缩包目录失败：{e}");
                        let ev = json!({ "reason": reason, "summary": reason }).to_string();
                        let _ = conn.execute(
                            "INSERT INTO asset_units(asset_id, item_id, rel_path, format, kind, name, size, policy, importable, parse_state, parse_error, evidence_json, created_at, updated_at) \
                             VALUES (?1, ?2, '', ?3, 'container', ?4, ?5, 'unknown_structure', 0, 'failed', ?6, ?7, ?8, ?8) \
                             ON CONFLICT(asset_id, rel_path) DO UPDATE SET item_id = excluded.item_id, format = excluded.format, kind = 'container', name = excluded.name, size = excluded.size, policy = 'unknown_structure', importable = 0, parse_state = 'failed', parse_error = excluded.parse_error, evidence_json = excluded.evidence_json, updated_at = excluded.updated_at",
                            params![asset_id, iid, target_container, name, size, reason, ev, now],
                        );
                        cleanup_stale_asset_units(&conn, asset_id, &[String::new()]);
                        units_upserted += 1;
                        dirty_items.insert(iid);
                    }
                }
            } else {
                let label = if ext.is_empty() {
                    if container.trim().is_empty() { "文件" } else { container.as_str() }
                } else {
                    ext.as_str()
                };
                let reason = format!(
                    "该资产为 {label} 散装文件（非 .unitypackage），无法通过 UnityPackage 直接导入；请前往素材详情页「按住拖到 Unity Project」或定位源文件后手动拖入"
                );
                let ev = json!({ "reason": reason, "summary": reason }).to_string();
                let fmt = if ext.is_empty() { container.as_str() } else { ext.as_str() };
                let _ = conn.execute(
                    "INSERT INTO asset_units(asset_id, item_id, rel_path, format, kind, name, size, policy, importable, parse_state, parse_error, evidence_json, created_at, updated_at) \
                     VALUES (?1, ?2, '', ?3, 'container', ?4, ?5, 'unknown_structure', 0, 'ok', NULL, ?6, ?7, ?7) \
                     ON CONFLICT(asset_id, rel_path) DO UPDATE SET item_id = excluded.item_id, format = excluded.format, kind = 'container', name = excluded.name, size = excluded.size, policy = 'unknown_structure', importable = 0, parse_state = 'ok', parse_error = NULL, evidence_json = excluded.evidence_json, updated_at = excluded.updated_at",
                    params![asset_id, iid, fmt, name, size, ev, now],
                );
                cleanup_stale_asset_units(&conn, asset_id, &[String::new()]);
                units_upserted += 1;
                dirty_items.insert(iid);
            }
        }

        for iid in dirty_items {
            mark_search_dirty(&conn, iid);
        }

        Ok(json!({
            "assetsScanned": assets_scanned,
            "unitsUpserted": units_upserted,
            "all": scan_all,
        }))
    })
    .await
    .map_err(|e| e.to_string())?
}

// ---------- match_avatars ----------

pub(in crate::worker) async fn handle_match_avatars_job(state: &AppState, job: &ClaimedJob) -> Result<Value, String> {
    let db = state.db.clone();
    let target_item_id = job
        .item_id
        .or_else(|| job.payload.get("itemId").and_then(|v| v.as_i64()));
    tokio::task::spawn_blocking(move || -> Result<Value, String> {
        let conn = db.conn().map_err(|e| e.to_string())?;
        let items: Vec<(i64, String)> = if let Some(iid) = target_item_id {
            let row: Option<(i64, String)> = conn
                .query_row(
                    "SELECT id, title FROM items WHERE id = ?1 AND status <> 'trashed'",
                    [iid],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()
                .map_err(|e| e.to_string())?;
            row.into_iter().collect()
        } else {
            let mut stmt = conn
                .prepare("SELECT id, title FROM items WHERE status <> 'trashed' ORDER BY id ASC")
                .map_err(|e| e.to_string())?;
            let rows = stmt
                .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
                .map_err(|e| e.to_string())?
                .filter_map(|r| r.ok())
                .collect();
            rows
        };

        let mut processed = 0usize;
        let mut matched = 0usize;
        for (iid, _title) in items {
            processed += 1;
            if let Ok(res) = crate::routes::domain_a::classify::match_item_avatars_db(&conn, iid) {
                let added = res.get("addedItem").and_then(|v| v.as_u64()).unwrap_or(0);
                let removed = res.get("removedItem").and_then(|v| v.as_u64()).unwrap_or(0);
                if added > 0 || removed > 0 {
                    mark_search_dirty(&conn, iid);
                }
                if added > 0 {
                    matched += 1;
                }
            }
        }
        Ok(json!({ "processed": processed, "matched": matched }))
    })
    .await
    .map_err(|e| e.to_string())?
}

// ---------- scan ----------

const SCAN_ARCHIVE_EXTS: &[&str] = &["zip", "7z", "rar", "unitypackage"];
const SCAN_SKIP_DIRS: &[&str] = &[
    "node_modules",
    ".git",
    "$RECYCLE.BIN",
    "System Volume Information",
    ".npm-cache",
    "dist",
];

fn walk_scan_archives(root_path: &str, max_depth: usize) -> (Vec<(String, u64, String, String, String)>, usize, u64) {
    let root = Path::new(root_path);
    let mut files = Vec::new();
    let mut dirs = 0usize;
    let mut total_bytes = 0u64;
    if !root.is_dir() {
        return (files, dirs, total_bytes);
    }
    for entry in walkdir::WalkDir::new(root)
        .max_depth(max_depth)
        .follow_links(false)
        .into_iter()
        .filter_entry(|e| {
            if e.file_type().is_dir() {
                let name = e.file_name().to_string_lossy();
                return !SCAN_SKIP_DIRS.iter().any(|s| name.eq_ignore_ascii_case(s));
            }
            true
        })
        .flatten()
    {
        if entry.file_type().is_dir() {
            dirs += 1;
            continue;
        }
        if !entry.file_type().is_file() {
            continue;
        }
        let path_str = entry.path().to_string_lossy().to_string();
        let ext = ext_lowercase(&path_str);
        if !SCAN_ARCHIVE_EXTS.contains(&ext.as_str()) {
            continue;
        }
        let Ok(meta) = entry.metadata() else { continue };
        let size = meta.len();
        let mtime = meta.modified().ok().map(iso_from_system_time).unwrap_or_else(now_iso);
        let (container, kind) = classify_file_ext(&ext);
        total_bytes += size;
        files.push((path_str, size, mtime, container.to_string(), kind.to_string()));
        if files.len() >= 20_000 {
            break;
        }
    }
    (files, dirs, total_bytes)
}

pub(in crate::worker) async fn handle_scan_job(state: &AppState, job: &ClaimedJob) -> Result<Value, String> {
    let db = state.db.clone();
    let payload = job.payload.clone();
    tokio::task::spawn_blocking(move || -> Result<Value, String> {
        let conn = db.conn().map_err(|e| e.to_string())?;
        let mode = payload.get("mode").and_then(|v| v.as_str()).unwrap_or("");
        let preview_id = payload.get("previewId").and_then(|v| v.as_i64()).filter(|&n| n > 0);
        let deep = payload.get("deep").and_then(|v| v.as_bool()).unwrap_or(false);
        let part_root_only = payload
            .pointer("/partition/rootFilesOnly")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let part_max_depth = payload
            .pointer("/partition/maxDepth")
            .and_then(|v| v.as_u64())
            .map(|d| d.clamp(1, 32) as usize);
        let max_depth = if part_root_only {
            1
        } else if let Some(d) = part_max_depth {
            d
        } else if deep {
            16
        } else {
            6
        };

        if let Some(pid) = preview_id {
            if mode == "apply" {
                let apply_run_id = payload.get("applyRunId").and_then(|v| v.as_i64());
                let root_id_hint = payload.get("rootId").and_then(|v| v.as_i64());
                let mut applied = 0usize;
                let mut missing = 0usize;
                let mut stale = 0usize;
                let mut failed = 0usize;
                if let Some(files) = payload.get("files").and_then(|v| v.as_array()) {
                    for f in files {
                        let Some(fpath) = f
                            .as_str()
                            .or_else(|| f.get("path").and_then(|v| v.as_str()))
                        else {
                            continue;
                        };
                        let p = Path::new(fpath);
                        let p_norm = normalize_path(fpath);
                        if !p.is_file() {
                            stale += 1;
                            let _ = conn.execute(
                                "UPDATE scan_preview_items SET error = '文件在应用前已不存在' \
                                 WHERE preview_id = ?1 AND path_norm = ?2",
                                params![pid, p_norm],
                            );
                            continue;
                        }
                        let ext = ext_lowercase(fpath);
                        let (container, kind) = classify_file_ext(&ext);
                        let meta = std::fs::metadata(p).ok();
                        let size = meta.as_ref().map(|m| m.len() as i64).unwrap_or(0);
                        let mtime = meta.and_then(|m| m.modified().ok()).map(iso_from_system_time);
                        let existing: Option<(i64, i64)> = conn
                            .query_row(
                                "SELECT id, item_id FROM assets WHERE path_norm = ?1",
                                [&p_norm],
                                |r| Ok((r.get(0)?, r.get(1)?)),
                            )
                            .optional()
                            .map_err(|e| e.to_string())?;
                        let res: Result<(i64, i64), String> = if let Some((aid, iid)) = existing {
                            let _ = conn.execute(
                                "UPDATE assets SET size = ?1, mtime = ?2, status = 'present', last_verified_at = ?3 WHERE id = ?4",
                                params![size, mtime, now_iso(), aid],
                            );
                            crate::routes::domain_a::common::auto_promote_ready_inbox_items(&conn, Some(iid));
                            Ok((aid, iid))
                        } else {
                            let root_id = root_id_hint.or_else(|| {
                                let parent = p.parent().map(|d| d.to_string_lossy().into_owned());
                                resolve_root_id(&conn, &p_norm, parent.as_deref()).ok()
                            });
                            match root_id {
                                None => Err("无法解析资产所属库目录".to_string()),
                                Some(root_id) => {
                                    let title = stem_str(fpath);
                                    create_item(&conn, None, &title, "local", None, None, None, "inbox")
                                        .map_err(|e| e.0.to_string())
                                        .and_then(|iid| {
                                            upsert_asset(
                                                &conn,
                                                iid,
                                                kind,
                                                container,
                                                fpath,
                                                &p_norm,
                                                root_id,
                                                size,
                                                mtime.as_deref(),
                                                "scan",
                                            )
                                            .map_err(|e| e.0.to_string())
                                            .map(|(aid, _)| (aid, iid))
                                        })
                                }
                            }
                        };
                        match res {
                            Ok((aid, iid)) => {
                                let _ = index_asset_contents(&conn, aid, p, container);
                                let _ = crate::routes::domain_a::classify::match_item_avatars_db(&conn, iid);
                                let _ = crate::routes::domain_a::classify::apply_category_evidence(&conn, iid, true);
                                mark_search_dirty(&conn, iid);
                                crate::routes::domain_a::ai_enrich::maybe_enqueue_auto_ai_jobs(&conn, iid);
                                let _ = conn.execute(
                                    "UPDATE scan_preview_items SET applied = 1, error = NULL, asset_id = ?1, item_id = ?2 \
                                     WHERE preview_id = ?3 AND path_norm = ?4",
                                    params![aid, iid, pid, p_norm],
                                );
                                applied += 1;
                            }
                            Err(err_msg) => {
                                failed += 1;
                                let _ = conn.execute(
                                    "UPDATE scan_preview_items SET error = ?1 \
                                     WHERE preview_id = ?2 AND path_norm = ?3",
                                    params![err_msg, pid, p_norm],
                                );
                            }
                        }
                    }
                }
                if let Some(miss_arr) = payload.get("markMissing").and_then(|v| v.as_array()) {
                    for mv in miss_arr {
                        let aid_opt = mv
                            .as_i64()
                            .or_else(|| mv.get("id").and_then(|v| v.as_i64()));
                        if let Some(aid) = aid_opt {
                            let ch = conn
                                .execute(
                                    "UPDATE assets SET status = 'missing' WHERE id = ?1 AND status <> 'trashed'",
                                    [aid],
                                )
                                .unwrap_or(0);
                            let _ = conn.execute(
                                "UPDATE scan_preview_items SET applied = 1, error = NULL \
                                 WHERE preview_id = ?1 AND asset_id = ?2 AND change = 'missing'",
                                params![pid, aid],
                            );
                            if ch > 0 {
                                missing += 1;
                            }
                        }
                    }
                }
                let t = now_iso();
                let preview_state = if failed > 0 || stale > 0 {
                    "partially_applied"
                } else {
                    "applied"
                };
                let _ = conn.execute(
                    "UPDATE scan_previews SET state = ?1, finished_at = ?2 WHERE id = ?3",
                    params![preview_state, t, pid],
                );
                if let Some(arid) = apply_run_id {
                    let run_state = if failed > 0 && applied == 0 && missing == 0 {
                        "failed"
                    } else {
                        "done"
                    };
                    let _ = conn.execute(
                        "UPDATE scan_apply_runs SET state = ?1, applied = ?2, failed = ?3, stale = ?4, finished_at = ?5 WHERE id = ?6",
                        params![run_state, (applied + missing) as i64, failed as i64, stale as i64, t, arid],
                    );
                }
                return Ok(json!({
                    "previewId": pid,
                    "mode": "apply",
                    "applied": applied,
                    "missing": missing,
                    "stale": stale,
                    "failed": failed,
                }));
            }

            // Preview mode: walk target path and populate scan_preview_items
            let preview_path: String = conn
                .query_row(
                    "SELECT path FROM scan_previews WHERE id = ?1",
                    [pid],
                    |r| r.get(0),
                )
                .map_err(|e| format!("scan_preview #{pid} not found: {e}"))?;
            let (files, dirs, total_bytes) = walk_scan_archives(&preview_path, max_depth);
            let t = now_iso();
            let mut new_cnt = 0usize;
            let mut changed_cnt = 0usize;
            let mut unchanged_cnt = 0usize;
            let mut missing_cnt = 0usize;
            let mut seen_norms: HashSet<String> = HashSet::with_capacity(files.len());
            let mut hash_entries: Vec<String> = Vec::with_capacity(files.len());
            for (fpath, size, mtime, container, kind) in &files {
                let p_norm = normalize_path(fpath);
                seen_norms.insert(p_norm.clone());
                let item_key = sha256_text(&p_norm)[..16].to_string();
                let existing: Option<(i64, i64, Option<i64>, Option<String>)> = conn
                    .query_row(
                        "SELECT id, item_id, size, mtime FROM assets WHERE path_norm = ?1 AND status <> 'trashed'",
                        [&p_norm],
                        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
                    )
                    .optional()
                    .map_err(|e| e.to_string())?;
                let (change, prev_size, prev_mtime, aid, iid) = match existing {
                    None => {
                        new_cnt += 1;
                        ("new", None, None, None, None)
                    }
                    Some((aid, iid, ps, pm)) => {
                        if ps != Some(*size as i64) || pm.as_deref() != Some(mtime.as_str()) {
                            changed_cnt += 1;
                            ("changed", ps, pm, Some(aid), Some(iid))
                        } else {
                            unchanged_cnt += 1;
                            ("unchanged", ps, pm, Some(aid), Some(iid))
                        }
                    }
                };
                hash_entries.push(format!("{change}:{p_norm}:{size}:{mtime}"));
                let decision = if change == "unchanged" { "skip" } else { "pending" };
                let _ = conn.execute(
                    "INSERT INTO scan_preview_items(preview_id, item_key, path, path_norm, change, size, mtime, prev_size, prev_mtime, asset_id, item_id, container, kind, decision, applied, created_at) \
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, 0, ?15) \
                     ON CONFLICT(preview_id, item_key) DO UPDATE SET \
                       size = excluded.size, mtime = excluded.mtime, change = excluded.change, \
                       prev_size = excluded.prev_size, prev_mtime = excluded.prev_mtime, \
                       asset_id = excluded.asset_id, item_id = excluded.item_id",
                    params![
                        pid,
                        item_key,
                        fpath,
                        p_norm,
                        change,
                        *size as i64,
                        mtime,
                        prev_size,
                        prev_mtime,
                        aid,
                        iid,
                        container,
                        kind,
                        decision,
                        t,
                    ],
                );
            }
            // Detect existing DB assets under preview_path that are missing on disk
            let preview_norm = normalize_path(&preview_path);
            let db_assets: Vec<(i64, i64, String, String, Option<i64>, Option<String>, String, String)> = conn
                .prepare(
                    "SELECT id, item_id, path, path_norm, size, mtime, container, kind \
                     FROM assets WHERE status = 'present'",
                )
                .ok()
                .and_then(|mut s| {
                    s.query_map([], |r| {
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
                    })
                    .ok()
                    .map(|it| it.filter_map(|r| r.ok()).collect())
                })
                .unwrap_or_default();
            for (aid, iid, apath, apnorm, asize, amtime, acontainer, akind) in db_assets {
                if !is_sub_path(&preview_norm, &apnorm) || seen_norms.contains(&apnorm) {
                    continue;
                }
                if Path::new(&apath).exists() {
                    continue;
                }
                missing_cnt += 1;
                let item_key = sha256_text(&format!("missing:{apnorm}"))[..16].to_string();
                hash_entries.push(format!("missing:{apnorm}:{aid}"));
                let _ = conn.execute(
                    "INSERT INTO scan_preview_items(preview_id, item_key, path, path_norm, change, size, mtime, prev_size, prev_mtime, asset_id, item_id, container, kind, decision, applied, created_at) \
                     VALUES (?1, ?2, ?3, ?4, 'missing', ?5, ?6, ?5, ?6, ?7, ?8, ?9, ?10, 'pending', 0, ?11) \
                     ON CONFLICT(preview_id, item_key) DO UPDATE SET asset_id = excluded.asset_id, item_id = excluded.item_id",
                    params![pid, item_key, apath, apnorm, asize, amtime, aid, iid, acontainer, akind, t],
                );
            }
            hash_entries.sort();
            let plan_hash = sha256_text(&hash_entries.join("\n"));
            let truncated = files.len() >= 20_000;
            let counts = json!({
                "new": new_cnt,
                "changed": changed_cnt,
                "unchanged": unchanged_cnt,
                "missing": missing_cnt,
                "total": files.len() + missing_cnt,
            });
            let _ = conn.execute(
                "UPDATE scan_previews SET state = 'ready', complete = ?1, truncated = ?2, files = ?3, dirs = ?4, \
                 bytes = ?5, counts_json = ?6, plan_hash = ?7, finished_at = ?8 WHERE id = ?9",
                params![
                    if truncated { 0i64 } else { 1i64 },
                    if truncated { 1i64 } else { 0i64 },
                    files.len() as i64,
                    dirs as i64,
                    total_bytes as i64,
                    counts.to_string(),
                    plan_hash,
                    t,
                    pid,
                ],
            );
            return Ok(json!({
                "previewId": pid,
                "mode": "preview",
                "files": files.len(),
                "dirs": dirs,
                "bytes": total_bytes,
                "counts": counts,
                "planHash": plan_hash,
            }));
        }

        // Direct scan by rootId or path
        let target_path = if let Some(p) = payload
            .get("path")
            .and_then(|v| v.as_str())
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
        {
            p.to_string()
        } else if let Some(rid) = payload.get("rootId").and_then(|v| v.as_i64()) {
            conn.query_row(
                "SELECT path FROM library_roots WHERE id = ?1",
                [rid],
                |r| r.get::<_, String>(0),
            )
            .map_err(|e| format!("library_root #{rid} not found: {e}"))?
        } else {
            return Err("scan job missing payload.previewId, payload.rootId, or payload.path".to_string());
        };
        let root_id_opt = payload.get("rootId").and_then(|v| v.as_i64());
        let (files, dirs, total_bytes) = walk_scan_archives(&target_path, max_depth);
        let mut added = 0usize;
        let mut updated = 0usize;
        for (fpath, size, mtime, container, kind) in &files {
            let p_norm = normalize_path(fpath);
            let existing: Option<(i64, i64)> = conn
                .query_row(
                    "SELECT id, item_id FROM assets WHERE path_norm = ?1",
                    [&p_norm],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()
                .map_err(|e| e.to_string())?;
            if let Some((aid, iid)) = existing {
                let _ = conn.execute(
                    "UPDATE assets SET size = ?1, mtime = ?2, status = 'present', last_verified_at = ?3 WHERE id = ?4",
                    params![*size as i64, mtime, now_iso(), aid],
                );
                crate::routes::domain_a::common::auto_promote_ready_inbox_items(&conn, Some(iid));
                mark_search_dirty(&conn, iid);
                crate::routes::domain_a::ai_enrich::maybe_enqueue_auto_ai_jobs(&conn, iid);
                updated += 1;
            } else {
                let rid = match root_id_opt {
                    Some(r) => r,
                    None => resolve_root_id(&conn, &p_norm, Some(&target_path))
                        .map_err(|e| e.0.to_string())?,
                };
                let title = stem_str(fpath);
                let iid = create_item(&conn, None, &title, "local", None, None, None, "inbox")
                    .map_err(|e| e.0.to_string())?;
                let (aid, _) = upsert_asset(
                    &conn,
                    iid,
                    kind,
                    container,
                    fpath,
                    &p_norm,
                    rid,
                    *size as i64,
                    Some(mtime.as_str()),
                    "scan",
                )
                .map_err(|e| e.0.to_string())?;
                let _ = index_asset_contents(&conn, aid, Path::new(fpath), container);
                let _ = crate::routes::domain_a::classify::match_item_avatars_db(&conn, iid);
                let _ = crate::routes::domain_a::classify::apply_category_evidence(&conn, iid, true);
                mark_search_dirty(&conn, iid);
                added += 1;
            }
        }
        Ok(json!({
            "path": target_path,
            "files": files.len(),
            "dirs": dirs,
            "bytes": total_bytes,
            "added": added,
            "updated": updated,
        }))
    })
    .await
    .map_err(|e| e.to_string())?
}
