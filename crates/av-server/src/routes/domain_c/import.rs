use super::common::{
    attach_booth_meta_best_effort, basename_str, compare_versions, create_item, create_job,
    download_root_of, ext_lowercase, find_matching_root_id, get_item_by_source,
    identify_from_names, is_absolute_path, is_allowed_booth_download_url, iso_from_system_time,
    list_roots_simple, parse_booth_url, parse_positive_id, parse_version_key, resolve_root_id,
    sha256_file_bounded, sha256_text, stem_str, strip_date_tokens, upsert_asset,
};
use crate::error::{ApiError, ApiResult};
use crate::state::{AppState, ConfirmationToken};
use av_core::error::AppError;
use av_core::pathnorm::{is_sub_path, normalize_path, sanitize_file_name};
use av_db::repo::now_iso;
use axum::extract::{Path, State};
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use futures_util::StreamExt;
use regex::Regex;
use rusqlite::{params, OptionalExtension};
use serde_json::{json, Value};
use std::collections::HashSet;
use std::fs;
use std::path::{Path as StdPath, PathBuf};
use std::sync::LazyLock;
use std::time::{Duration, Instant};
use tokio::io::AsyncWriteExt;
use uuid::Uuid;

const DEFAULT_PRECHECK_MAX_BYTES: u64 = 4 * 1024 * 1024 * 1024;
const DEFAULT_PRECHECK_MAX_MS: u64 = 20_000;
const SINGLE_FILE_MAX_BYTES: u64 = 2 * 1024 * 1024 * 1024;
const MAX_PRECHECK_PATHS: usize = 200;
const MAX_EXPANDED_FILES: usize = 500;
const WALK_MAX_DEPTH: usize = 6;
const ANCESTOR_DEPTH: usize = 5;

const DEFAULT_DOWNLOAD_MAX_BYTES: u64 = 8 * 1024 * 1024 * 1024;
const DEFAULT_DOWNLOAD_DEADLINE_MS: u64 = 30 * 60 * 1000;
const HTML_PREFIX_BYTES: usize = 256;
const STAGE_TOKEN_TTL_SECS: u64 = 30 * 60;

const SKIP_DIRS: &[&str] = &[
    "node_modules",
    ".git",
    "$RECYCLE.BIN",
    "System Volume Information",
    ".npm-cache",
    "dist",
];
const ARCHIVE_EXTS: &[&str] = &["zip", "7z", "rar", "unitypackage"];

const COMPANION_MARKERS: &[&str] = &[
    "material", "materials", "materialpack", "マテリアル", "材質", "材质",
    "texture", "textures", "テクスチャ",
    "model", "モデル", "本体", "prefab",
    "readme", "dlc", "set", "セット", "付属", "対応",
];

const GENERIC_SAME_NAMES: &[&str] = &[
    "readme.txt", "readme.md", "license.txt", "license.md", "icon.png", "preview.png", "thumbnail.png",
];

static DOWNLOAD_ITEM_ID_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[0-9]{1,12}$").unwrap());
static STAGE_ITEM_ID_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[0-9]{5,9}$").unwrap());
static PRECHECK_BOOTH_ID_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[1-9][0-9]{0,15}$").unwrap());

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/api/import/precheck", post(import_precheck))
        .route("/api/import/url", post(import_url))
        .route("/api/import/paths", post(import_paths))
        .route("/api/import/download", post(import_download))
        .route("/api/import/download/commit", post(import_download_commit))
        .route("/api/import-runs/{id}/report", get(import_run_report))
}

// =====================================================================
// POST /api/import/precheck
// =====================================================================

struct ExpandedFile {
    path: String,
    root_path: String,
    size: Option<u64>,
    mtime: Option<String>,
    stat_error: Option<&'static str>,
}

struct BudgetState {
    max_bytes: u64,
    max_ms: u64,
    started_at: Instant,
    used_bytes: u64,
    truncated: bool,
}

impl BudgetState {
    fn deadline(&self) -> Instant {
        self.started_at + Duration::from_millis(self.max_ms)
    }

    fn hash_file(&mut self, path: &StdPath, size: u64) -> Value {
        if size > SINGLE_FILE_MAX_BYTES {
            return json!({ "state": "unknown", "reason": "too_large" });
        }
        if self.used_bytes.saturating_add(size) > self.max_bytes {
            self.truncated = true;
            return json!({ "state": "unknown", "reason": "budget_exceeded" });
        }
        if Instant::now() >= self.deadline() {
            self.truncated = true;
            return json!({ "state": "unknown", "reason": "budget_exceeded" });
        }
        match sha256_file_bounded(path, Some(self.max_bytes - self.used_bytes), Some(self.deadline())) {
            Ok((sha, bytes)) => {
                self.used_bytes += bytes;
                json!({ "state": "ok", "sha256": sha })
            }
            Err("budget_exceeded") => {
                self.truncated = true;
                json!({ "state": "unknown", "reason": "budget_exceeded" })
            }
            Err(_) => json!({ "state": "unknown", "reason": "unreadable" }),
        }
    }
}

fn clamp_budget(v: Option<&Value>, fallback: u64, label: &str) -> ApiResult<u64> {
    let Some(val) = v else {
        return Ok(fallback);
    };
    let Some(n) = val.as_f64() else {
        return Err(ApiError(AppError::invalid(format!("budget.{label} 非法"))));
    };
    if !n.is_finite() || n <= 0.0 {
        return Err(ApiError(AppError::invalid(format!("budget.{label} 非法"))));
    }
    Ok((n.floor() as u64).min(fallback))
}

fn expand_inputs(paths: &[String], budget: &mut BudgetState) -> Vec<ExpandedFile> {
    let mut out = Vec::new();
    for p in paths {
        if out.len() >= MAX_EXPANDED_FILES {
            budget.truncated = true;
            break;
        }
        let path_obj = StdPath::new(p);
        let parent = path_obj
            .parent()
            .map(|d| d.to_string_lossy().to_string())
            .unwrap_or_else(|| p.clone());
        let meta = match fs::metadata(path_obj) {
            Ok(m) => m,
            Err(_) => {
                out.push(ExpandedFile {
                    path: p.clone(),
                    root_path: parent,
                    size: None,
                    mtime: None,
                    stat_error: Some("unreadable"),
                });
                continue;
            }
        };
        if !meta.is_dir() {
            if !meta.is_file() {
                out.push(ExpandedFile {
                    path: p.clone(),
                    root_path: parent,
                    size: None,
                    mtime: None,
                    stat_error: Some("unreadable"),
                });
                continue;
            }
            let mtime = meta.modified().ok().map(iso_from_system_time);
            out.push(ExpandedFile {
                path: p.clone(),
                root_path: parent,
                size: Some(meta.len()),
                mtime,
                stat_error: None,
            });
            continue;
        }
        let remaining = MAX_EXPANDED_FILES - out.len();
        let mut stack: Vec<(PathBuf, usize)> = vec![(path_obj.to_path_buf(), 0)];
        let mut added = 0usize;
        while let Some((dir, depth)) = stack.pop() {
            if added >= remaining {
                budget.truncated = true;
                break;
            }
            if depth > WALK_MAX_DEPTH {
                continue;
            }
            let Ok(rd) = fs::read_dir(&dir) else {
                continue;
            };
            let mut entries: Vec<_> = rd.filter_map(|e| e.ok()).collect();
            entries.sort_by_key(|e| e.file_name());
            let mut dirs_to_push = Vec::new();
            for entry in entries {
                if added >= remaining {
                    budget.truncated = true;
                    break;
                }
                let name = entry.file_name().to_string_lossy().to_string();
                let entry_path = entry.path();
                let Ok(m) = fs::metadata(&entry_path) else {
                    continue;
                };
                if m.is_dir() {
                    if !SKIP_DIRS.contains(&name.as_str()) {
                        dirs_to_push.push((entry_path, depth + 1));
                    }
                } else if m.is_file() {
                    let ext = ext_lowercase(&name);
                    if ARCHIVE_EXTS.contains(&ext.as_str()) {
                        let mtime = m.modified().ok().map(iso_from_system_time);
                        out.push(ExpandedFile {
                            path: entry_path.to_string_lossy().to_string(),
                            root_path: p.clone(),
                            size: Some(m.len()),
                            mtime,
                            stat_error: None,
                        });
                        added += 1;
                    }
                }
            }
            for d in dirs_to_push.into_iter().rev() {
                stack.push(d);
            }
        }
    }
    out
}

fn ancestor_names(p: &str) -> Vec<String> {
    let mut names = Vec::new();
    let mut cur = StdPath::new(p).to_path_buf();
    for _ in 0..ANCESTOR_DEPTH {
        let Some(parent) = cur.parent() else {
            break;
        };
        if parent == cur {
            break;
        }
        cur = parent.to_path_buf();
        if let Some(name) = cur.file_name().and_then(|n| n.to_str()) {
            if !name.is_empty() && name != "/" && !name.ends_with(':') {
                names.push(name.to_string());
            }
        }
    }
    names
}

fn item_title_by_id(conn: &rusqlite::Connection, item_id: i64) -> Option<String> {
    conn.query_row("SELECT title FROM items WHERE id = ?1 LIMIT 1", [item_id], |r| {
        r.get::<_, String>(0)
    })
    .optional()
    .ok()
    .flatten()
    .filter(|s| !s.is_empty())
}

#[derive(Clone)]
struct AssetRow {
    id: i64,
    item_id: i64,
    path: String,
    path_norm: String,
    size: i64,
    mtime: Option<String>,
    sha256: Option<String>,
    sha256_state: String,
    first_seen: String,
}

fn asset_from_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<AssetRow> {
    Ok(AssetRow {
        id: r.get(0)?,
        item_id: r.get(1)?,
        path: r.get(2)?,
        path_norm: r.get(3)?,
        size: r.get(4)?,
        mtime: r.get(5)?,
        sha256: r.get(6)?,
        sha256_state: r.get(7)?,
        first_seen: r.get(8)?,
    })
}

const ASSET_PRECHECK_COLS: &str =
    "id, item_id, path, path_norm, size, mtime, sha256, sha256_state, first_seen";

fn find_asset_by_path_norm(conn: &rusqlite::Connection, raw_path: &str, path_norm: &str) -> Option<AssetRow> {
    let sql = format!("SELECT {ASSET_PRECHECK_COLS} FROM assets WHERE path_norm = ?1 AND status <> 'trashed' LIMIT 1");
    if let Ok(Some(row)) = conn.query_row(&sql, [path_norm], asset_from_row).optional() {
        return Some(row);
    }
    if path_norm == raw_path {
        return None;
    }
    let sql_ci = format!(
        "SELECT {ASSET_PRECHECK_COLS} FROM assets \
         WHERE status <> 'trashed' AND (path_norm = ?1 COLLATE NOCASE OR path_norm = ?2 COLLATE NOCASE) \
         ORDER BY id LIMIT 1"
    );
    conn.query_row(&sql_ci, params![path_norm, raw_path], asset_from_row)
        .optional()
        .ok()
        .flatten()
}

fn find_same_product(
    conn: &rusqlite::Connection,
    path: &str,
    source_site: Option<&str>,
    source_item_id: Option<&str>,
) -> Option<(i64, String, String, String)> {
    let filename = basename_str(path);
    let named: Vec<_> = identify_from_names(&[filename.clone()])
        .into_iter()
        .filter(|c| c.confidence >= 0.9)
        .collect();
    let best_id = if named.len() == 1 {
        Some(named[0].item_id.clone())
    } else {
        let mut names = vec![filename];
        for anc in ancestor_names(path) {
            names.push(strip_date_tokens(&anc));
        }
        identify_from_names(&names).into_iter().next().map(|c| c.item_id)
    };
    let hint_id = if source_site.map(|s| s == "booth" || s.is_empty()).unwrap_or(true) {
        source_item_id
            .map(|s| s.trim())
            .filter(|s| PRECHECK_BOOTH_ID_RE.is_match(s))
            .map(|s| s.to_string())
    } else {
        None
    };
    let booth_id = best_id.or(hint_id)?;
    let row: Option<(i64, String, String)> = conn
        .query_row(
            "SELECT id, title, status FROM items \
             WHERE source_site = 'booth' AND source_item_id = ?1 \
             ORDER BY CASE WHEN status = 'trashed' THEN 1 ELSE 0 END, id LIMIT 1",
            [&booth_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()
        .ok()
        .flatten();
    row.map(|(id, title, status)| (id, booth_id, title, status))
}

fn companion_markers(path: &str) -> Vec<&'static str> {
    let lower = basename_str(path).to_lowercase();
    let segments: HashSet<String> = lower
        .split(|c: char| !c.is_alphanumeric())
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string())
        .collect();
    COMPANION_MARKERS
        .iter()
        .copied()
        .filter(|m| segments.contains(*m))
        .collect()
}

fn evaluate_version(
    conn: &rusqlite::Connection,
    item_id: i64,
    item_title: &str,
    incoming_path: &str,
    source_title: Option<&str>,
) -> Option<Value> {
    let from_name = parse_version_key(&basename_str(incoming_path));
    let incoming_key = from_name
        .clone()
        .or_else(|| source_title.and_then(parse_version_key));
    let basis = if from_name.is_some() { "filename" } else { "title" };
    let sql = format!("SELECT {ASSET_PRECHECK_COLS} FROM assets WHERE item_id = ?1 AND status <> 'trashed' ORDER BY id");
    let mut stmt = conn.prepare(&sql).ok()?;
    let assets: Vec<AssetRow> = stmt
        .query_map([item_id], asset_from_row)
        .ok()?
        .filter_map(|r| r.ok())
        .collect();
    if assets.is_empty() {
        return None;
    }

    let mut best: Option<(&AssetRow, String)> = None;
    for a in &assets {
        let sig_key: Option<String> = conn
            .query_row(
                "SELECT version_key FROM asset_signatures WHERE asset_id = ?1",
                [a.id],
                |r| r.get(0),
            )
            .optional()
            .ok()
            .flatten()
            .flatten();
        let key = sig_key
            .filter(|k| !k.is_empty())
            .or_else(|| parse_version_key(&basename_str(&a.path)))
            .or_else(|| parse_version_key(item_title));
        if let Some(k) = key {
            let better = match &best {
                None => true,
                Some((_, bk)) => compare_versions(&k, bk) == Some(std::cmp::Ordering::Greater),
            };
            if better {
                best = Some((a, k));
            }
        }
    }

    let Some((best_asset, best_key)) = best else {
        let latest = assets
            .iter()
            .max_by(|x, y| x.first_seen.cmp(&y.first_seen).then(x.id.cmp(&y.id)));
        return Some(json!({
            "relation": "unknown",
            "incomingKey": incoming_key,
            "existingKey": Value::Null,
            "basis": basis,
            "proven": false,
            "existingAssetId": latest.map(|a| a.id),
        }));
    };

    let Some(inc) = incoming_key.as_deref() else {
        return Some(json!({
            "relation": "unknown",
            "incomingKey": Value::Null,
            "existingKey": best_key,
            "basis": basis,
            "proven": false,
            "existingAssetId": best_asset.id,
        }));
    };

    let relation = match compare_versions(inc, &best_key) {
        Some(std::cmp::Ordering::Greater) => "newer",
        Some(std::cmp::Ordering::Less) => "older",
        Some(std::cmp::Ordering::Equal) => "same",
        None => "unknown",
    };

    Some(json!({
        "relation": relation,
        "incomingKey": inc,
        "existingKey": best_key,
        "basis": basis,
        "proven": false,
        "existingAssetId": best_asset.id,
    }))
}

fn name_size_hint(conn: &rusqlite::Connection, path: &str, size: i64) -> Option<Value> {
    let target_name = basename_str(path).to_lowercase();
    let sql = format!("SELECT {ASSET_PRECHECK_COLS} FROM assets WHERE size = ?1 AND status <> 'trashed' ORDER BY id");
    let mut stmt = conn.prepare(&sql).ok()?;
    let rows: Vec<AssetRow> = stmt
        .query_map([size], asset_from_row)
        .ok()?
        .filter_map(|r| r.ok())
        .collect();
    let hit = rows
        .into_iter()
        .find(|a| basename_str(&a.path).to_lowercase() == target_name)?;
    Some(json!({
        "reason": "name_size_hint",
        "assetId": hit.id,
        "itemId": hit.item_id,
        "itemTitle": item_title_by_id(conn, hit.item_id),
        "path": hit.path,
    }))
}

fn find_same_name_asset(
    conn: &rusqlite::Connection,
    path: &str,
    path_norm: &str,
    exclude_asset_id: Option<i64>,
) -> Option<Value> {
    let name = basename_str(path);
    let lower = name.to_lowercase();
    if lower.chars().count() < 4 || GENERIC_SAME_NAMES.contains(&lower.as_str()) {
        return None;
    }
    let escaped = lower
        .replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_");
    let pattern = format!("%/{escaped}");
    let mut stmt = conn
        .prepare(
            "SELECT a.id, a.item_id, a.path, a.path_norm, a.size, i.title \
             FROM assets a JOIN items i ON i.id = a.item_id \
             WHERE a.status <> 'trashed' AND i.status <> 'trashed' AND a.container <> 'dir' \
               AND lower(a.path_norm) LIKE ?1 ESCAPE '\\' \
             ORDER BY a.id LIMIT 12",
        )
        .ok()?;
    let rows: Vec<(i64, i64, String, String, i64, String)> = stmt
        .query_map([pattern], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?))
        })
        .ok()?
        .filter_map(|r| r.ok())
        .collect();
    let hit = rows.into_iter().find(|(id, _, p, pn, _, _)| {
        Some(*id) != exclude_asset_id
            && pn != path_norm
            && basename_str(p).to_lowercase() == lower
    })?;
    Some(json!({
        "itemId": hit.1,
        "itemTitle": hit.5,
        "assetId": hit.0,
        "path": hit.2,
        "size": hit.4,
    }))
}

fn evaluate_unhashed_candidates(
    conn: &rusqlite::Connection,
    incoming_path: &str,
    incoming_path_norm: &str,
    size: u64,
    incoming_sha256: &str,
    budget: &mut BudgetState,
) -> Option<Value> {
    if size == 0 {
        return None;
    }
    let incoming_name = basename_str(incoming_path).to_lowercase();
    let sql = format!(
        "SELECT {ASSET_PRECHECK_COLS} FROM assets \
         WHERE size = ?1 AND status <> 'trashed' AND container <> 'dir' \
           AND (sha256_state <> 'ok' OR sha256 IS NULL OR sha256 = '') \
         ORDER BY id LIMIT 16"
    );
    let mut stmt = conn.prepare(&sql).ok()?;
    let mut rows: Vec<AssetRow> = stmt
        .query_map([size as i64], asset_from_row)
        .ok()?
        .filter_map(|r| r.ok())
        .filter(|c| c.path_norm != incoming_path_norm)
        .collect();
    if rows.is_empty() {
        return None;
    }
    rows.sort_by(|a, b| {
        let a_same = if basename_str(&a.path).to_lowercase() == incoming_name { 0 } else { 1 };
        let b_same = if basename_str(&b.path).to_lowercase() == incoming_name { 0 } else { 1 };
        a_same.cmp(&b_same).then(a.id.cmp(&b.id))
    });
    rows.truncate(6);

    let mut name_hint_fallback: Option<Value> = None;
    for c in rows {
        if budget.truncated {
            break;
        }
        let same_name = basename_str(&c.path).to_lowercase() == incoming_name;
        let meta = match fs::metadata(&c.path) {
            Ok(m) => m,
            Err(_) => {
                if same_name && name_hint_fallback.is_none() {
                    name_hint_fallback = Some(json!({
                        "reason": "name_size_hint",
                        "assetId": c.id,
                        "itemId": c.item_id,
                        "itemTitle": item_title_by_id(conn, c.item_id),
                        "path": c.path,
                        "contentMatched": false,
                    }));
                }
                continue;
            }
        };
        if !meta.is_file() || meta.len() != size {
            continue;
        }
        let re = budget.hash_file(StdPath::new(&c.path), meta.len());
        if re.get("state").and_then(|v| v.as_str()) == Some("ok") {
            if re.get("sha256").and_then(|v| v.as_str()) == Some(incoming_sha256) {
                return Some(json!({
                    "reason": "existing_hash_unverified",
                    "assetId": c.id,
                    "itemId": c.item_id,
                    "itemTitle": item_title_by_id(conn, c.item_id),
                    "path": c.path,
                    "contentMatched": true,
                }));
            }
            continue;
        }
        if same_name && name_hint_fallback.is_none() {
            name_hint_fallback = Some(json!({
                "reason": "name_size_hint",
                "assetId": c.id,
                "itemId": c.item_id,
                "itemTitle": item_title_by_id(conn, c.item_id),
                "path": c.path,
                "contentMatched": false,
            }));
        }
    }
    name_hint_fallback
}

fn evaluate_exact(
    conn: &rusqlite::Connection,
    hash: &Value,
    collision: Option<&AssetRow>,
    budget: &mut BudgetState,
) -> (Option<Value>, Option<Value>) {
    if hash.get("state").and_then(|v| v.as_str()) != Some("ok") {
        return (None, None);
    }
    let Some(incoming) = hash.get("sha256").and_then(|v| v.as_str()) else {
        return (None, None);
    };
    let mut candidates: Vec<AssetRow> = Vec::new();
    let mut seen = HashSet::new();
    if let Some(col) = collision {
        if seen.insert(col.id) {
            candidates.push(col.clone());
        }
    }
    let sql = format!(
        "SELECT {ASSET_PRECHECK_COLS} FROM assets \
         WHERE sha256 = ?1 AND sha256_state = 'ok' AND status <> 'trashed' ORDER BY id"
    );
    if let Ok(mut stmt) = conn.prepare(&sql) {
        if let Ok(iter) = stmt.query_map([incoming], asset_from_row) {
            for r in iter.flatten() {
                if seen.insert(r.id) {
                    candidates.push(r);
                }
            }
        }
    }

    let mut weak: Option<Value> = None;
    for c in candidates {
        let Some(ref expected_sha) = c.sha256 else {
            continue;
        };
        if c.sha256_state != "ok" || expected_sha.is_empty() {
            continue;
        }
        let meta = match fs::metadata(&c.path) {
            Ok(m) => m,
            Err(_) => {
                if weak.is_none() {
                    weak = Some(json!({
                        "reason": "existing_hash_stale",
                        "assetId": c.id,
                        "itemId": c.item_id,
                        "itemTitle": item_title_by_id(conn, c.item_id),
                        "path": c.path,
                    }));
                }
                continue;
            }
        };
        let disk_mtime = meta.modified().ok().map(iso_from_system_time).unwrap_or_default();
        if !meta.is_file() || meta.len() as i64 != c.size || disk_mtime != c.mtime.as_deref().unwrap_or("") {
            if weak.is_none() {
                weak = Some(json!({
                    "reason": "existing_hash_stale",
                    "assetId": c.id,
                    "itemId": c.item_id,
                    "itemTitle": item_title_by_id(conn, c.item_id),
                    "path": c.path,
                }));
            }
            continue;
        }
        let re = budget.hash_file(StdPath::new(&c.path), meta.len());
        if re.get("state").and_then(|v| v.as_str()) != Some("ok") {
            if weak.is_none() {
                weak = Some(json!({
                    "reason": "existing_hash_unverified",
                    "assetId": c.id,
                    "itemId": c.item_id,
                    "itemTitle": item_title_by_id(conn, c.item_id),
                    "path": c.path,
                }));
            }
            continue;
        }
        let re_sha = re.get("sha256").and_then(|v| v.as_str()).unwrap_or("");
        if re_sha != expected_sha {
            if weak.is_none() {
                weak = Some(json!({
                    "reason": "existing_hash_mismatch",
                    "assetId": c.id,
                    "itemId": c.item_id,
                    "itemTitle": item_title_by_id(conn, c.item_id),
                    "path": c.path,
                }));
            }
            continue;
        }
        if re_sha != incoming {
            continue;
        }
        return (
            Some(json!({
                "itemId": c.item_id,
                "itemTitle": item_title_by_id(conn, c.item_id),
                "assetId": c.id,
                "path": c.path,
                "size": c.size,
                "hashFresh": true,
                "rehashVerified": true,
            })),
            None,
        );
    }
    (None, weak)
}

pub fn run_precheck_sync(
    conn: &rusqlite::Connection,
    paths: &[String],
    source_site: Option<&str>,
    source_item_id: Option<&str>,
    source_title: Option<&str>,
    max_bytes: u64,
    max_ms: u64,
) -> Value {
    let mut budget = BudgetState {
        max_bytes,
        max_ms,
        started_at: Instant::now(),
        used_bytes: 0,
        truncated: false,
    };
    let expanded = expand_inputs(paths, &mut budget);
    let mut results = Vec::with_capacity(expanded.len());

    for f in expanded {
        let path_norm = normalize_path(&f.path);
        let root_id = find_matching_root_id(conn, &path_norm);
        let group = json!({ "rootPath": f.root_path, "rootId": root_id });

        let (size, mtime) = if f.size.is_some() && f.mtime.is_some() {
            (f.size, f.mtime)
        } else {
            match fs::metadata(&f.path) {
                Ok(m) if m.is_file() => (Some(m.len()), m.modified().ok().map(iso_from_system_time)),
                _ => (None, None),
            }
        };

        let hash = match size {
            None => json!({ "state": "unknown", "reason": f.stat_error.unwrap_or("unreadable") }),
            Some(sz) => budget.hash_file(StdPath::new(&f.path), sz),
        };

        let mut same_product_val: Option<Value> = None;
        let mut version_val: Option<Value> = None;
        let mut companion_val: Option<Value> = None;
        let mut path_collision_val: Option<Value> = None;
        let mut same_name_val: Option<Value> = None;

        let same_product = find_same_product(conn, &f.path, source_site, source_item_id);
        if let Some((sp_id, ref sp_sid, ref sp_title, ref sp_status)) = same_product {
            same_product_val = Some(json!({
                "itemId": sp_id,
                "sourceItemId": sp_sid,
                "title": sp_title,
                "status": sp_status,
            }));
        }

        let collision = find_asset_by_path_norm(conn, &f.path, &path_norm);
        if let Some(ref col) = collision {
            path_collision_val = Some(json!({
                "itemId": col.item_id,
                "itemTitle": item_title_by_id(conn, col.item_id),
                "assetId": col.id,
                "path": col.path,
                "pathNorm": col.path_norm,
                "sameItem": same_product.as_ref().map(|(id, _, _, _)| *id == col.item_id).unwrap_or(false),
            }));
        }

        let (exact_val, mut weak_val) = evaluate_exact(conn, &hash, collision.as_ref(), &mut budget);

        if let Some((sp_id, _, ref sp_title, _)) = same_product {
            version_val = evaluate_version(conn, sp_id, sp_title, &f.path, source_title);
            let rel = version_val
                .as_ref()
                .and_then(|v| v.get("relation"))
                .and_then(|v| v.as_str());
            if rel.is_none() || rel == Some("unknown") {
                let markers = companion_markers(&f.path);
                if !markers.is_empty() {
                    companion_val = Some(json!({
                        "markers": markers,
                        "existingAssetId": Value::Null,
                    }));
                }
            }
        }

        if exact_val.is_none() && weak_val.is_none() {
            if let Some(sz) = size {
                if hash.get("state").and_then(|v| v.as_str()) == Some("unknown") {
                    weak_val = name_size_hint(conn, &f.path, sz as i64);
                } else if let Some(sha) = hash.get("sha256").and_then(|v| v.as_str()) {
                    weak_val = evaluate_unhashed_candidates(conn, &f.path, &path_norm, sz, sha, &mut budget);
                }
            }
        }

        if exact_val.is_none() && path_collision_val.is_none() {
            let exclude_id = weak_val
                .as_ref()
                .and_then(|w| w.get("assetId"))
                .and_then(|v| v.as_i64());
            same_name_val = find_same_name_asset(conn, &f.path, &path_norm, exclude_id);
        }

        let summary = if exact_val.is_some() {
            "exact"
        } else if version_val
            .as_ref()
            .and_then(|v| v.get("relation"))
            .and_then(|v| v.as_str())
            .map(|r| r != "unknown")
            .unwrap_or(false)
        {
            "version-candidate"
        } else if companion_val.is_some() {
            "companion-candidate"
        } else if same_product_val.is_some() {
            "same-product"
        } else if path_collision_val.is_some() {
            "pathCollision"
        } else if weak_val.is_some() {
            "weak"
        } else if hash.get("state").and_then(|v| v.as_str()) == Some("unknown") {
            "unknown"
        } else {
            "none"
        };

        let mut warnings = Vec::new();
        if hash.get("state").and_then(|v| v.as_str()) == Some("unknown") {
            let reason = hash.get("reason").and_then(|v| v.as_str()).unwrap_or("unknown");
            warnings.push(format!("hash_unknown:{reason}"));
        }
        if weak_val.as_ref().and_then(|w| w.get("reason")).and_then(|v| v.as_str()) == Some("name_size_hint") {
            warnings.push("name_size_hint: 同名同尺寸，不是精确重复".to_string());
        }

        results.push(json!({
            "path": f.path,
            "pathNorm": path_norm,
            "group": group,
            "size": size,
            "mtime": mtime,
            "hash": hash,
            "match": {
                "exact": exact_val,
                "sameProduct": same_product_val,
                "version": version_val,
                "companion": companion_val,
                "weak": weak_val,
                "pathCollision": path_collision_val,
                "sameName": same_name_val,
            },
            "summary": summary,
            "warnings": warnings,
        }));
    }

    json!({
        "checkedAt": now_iso(),
        "budget": {
            "maxBytes": budget.max_bytes,
            "maxMs": budget.max_ms,
            "usedBytes": budget.used_bytes,
            "usedMs": budget.started_at.elapsed().as_millis() as u64,
            "truncated": budget.truncated,
        },
        "results": results,
    })
}

async fn import_precheck(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    let obj = body
        .as_object()
        .ok_or_else(|| ApiError(AppError::invalid("请求体必须是对象")))?;
    let paths_arr = obj
        .get("paths")
        .and_then(|v| v.as_array())
        .ok_or_else(|| ApiError(AppError::invalid("paths 必须是数组")))?;
    if paths_arr.is_empty() || paths_arr.len() > MAX_PRECHECK_PATHS {
        return Err(ApiError(AppError::invalid(format!(
            "paths 数量必须在 1..{MAX_PRECHECK_PATHS}"
        ))));
    }
    let mut paths = Vec::with_capacity(paths_arr.len());
    for item in paths_arr {
        let Some(p) = item.as_str() else {
            return Err(ApiError(AppError::invalid("paths 含空路径")));
        };
        if p.trim().is_empty() {
            return Err(ApiError(AppError::invalid("paths 含空路径")));
        }
        if !is_absolute_path(p) {
            return Err(ApiError(AppError::invalid(format!("paths 必须是绝对路径: {p}"))));
        }
        paths.push(p.to_string());
    }
    let budget_obj = obj.get("budget").and_then(|v| v.as_object());
    let max_bytes = clamp_budget(
        budget_obj.and_then(|b| b.get("maxBytes")),
        DEFAULT_PRECHECK_MAX_BYTES,
        "maxBytes",
    )?;
    let max_ms = clamp_budget(
        budget_obj.and_then(|b| b.get("maxMs")),
        DEFAULT_PRECHECK_MAX_MS,
        "maxMs",
    )?;
    let source = obj.get("source").and_then(|v| v.as_object());
    let source_site = source.and_then(|s| s.get("site")).and_then(|v| v.as_str()).map(|s| s.to_string());
    let source_item_id = source.and_then(|s| s.get("itemId")).and_then(|v| v.as_str()).map(|s| s.to_string());
    let source_title = source.and_then(|s| s.get("title")).and_then(|v| v.as_str()).map(|s| s.to_string());

    let db = state.db.clone();
    let result = tokio::task::spawn_blocking(move || -> ApiResult<Value> {
        let conn = db.conn()?;
        Ok(run_precheck_sync(
            &conn,
            &paths,
            source_site.as_deref(),
            source_item_id.as_deref(),
            source_title.as_deref(),
            max_bytes,
            max_ms,
        ))
    })
    .await
    .map_err(|e| ApiError(AppError::internal(e.to_string())))??;

    Ok(Json(result))
}

// =====================================================================
// POST /api/import/url
// =====================================================================

async fn import_url(
    State(state): State<AppState>,
    body: Option<Json<Value>>,
) -> ApiResult<Json<Value>> {
    let url = body
        .as_ref()
        .and_then(|Json(v)| v.get("url"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let conn = state.db.conn()?;
    let payload = json!({ "url": url });
    let j = create_job(&conn, "import_url", None, Some(&payload), 10)?;
    Ok(Json(json!({
        "jobId": j["id"],
        "state": j["state"],
    })))
}

// =====================================================================
// POST /api/import/paths
// =====================================================================

async fn import_paths(
    State(state): State<AppState>,
    body: Option<Json<Value>>,
) -> ApiResult<Json<Value>> {
    let val = body.map(|Json(v)| v).unwrap_or(Value::Null);
    let obj = val.as_object();

    if let Some(files) = obj.and_then(|o| o.get("files")).and_then(|v| v.as_array()) {
        let destination = match obj.and_then(|o| o.get("destination")) {
            None | Some(Value::Null) => None,
            Some(v) => {
                let p = v.as_str().map(|s| s.trim()).unwrap_or("");
                if p.is_empty() {
                    None
                } else if !is_absolute_path(p) {
                    return Err(ApiError(
                        AppError::invalid("请选择绝对路径作为导入目录")
                            .with_details(json!({ "code": "INVALID_DESTINATION" })),
                    ));
                } else {
                    let dp = StdPath::new(p);
                    if dp.is_dir() {
                        Some(p.to_string())
                    } else if !dp.exists()
                        && dp.parent().is_some_and(|parent| parent.is_dir())
                        && std::fs::create_dir_all(dp).is_ok()
                    {
                        Some(p.to_string())
                    } else {
                        return Err(ApiError(
                            AppError::invalid("导入目录不存在或无法访问")
                                .with_details(json!({ "code": "INVALID_DESTINATION" })),
                        ));
                    }
                }
            }
        };
        let booth_parsed = match obj.and_then(|o| o.get("boothUrl")) {
            None | Some(Value::Null) => None,
            Some(Value::String(s)) => {
                let t = s.trim();
                if t.is_empty() {
                    None
                } else {
                    match parse_booth_url(t) {
                        Some(p) => Some(json!({ "itemId": p.item_id, "canonicalUrl": p.canonical_url })),
                        None => {
                            return Err(ApiError(
                                AppError::invalid("请输入有效的 BOOTH 商品链接或商品编号")
                                    .with_details(json!({ "code": "INVALID_BOOTH_LINK" })),
                            ));
                        }
                    }
                }
            }
            Some(_) => {
                return Err(ApiError(
                    AppError::invalid("请输入有效的 BOOTH 商品链接或商品编号")
                        .with_details(json!({ "code": "INVALID_BOOTH_LINK" })),
                ));
            }
        };

        let mut accepted = Vec::new();
        let mut duplicates = Vec::new();
        let mut seen = HashSet::new();

        for f in files {
            let p = f.get("path").and_then(|v| v.as_str()).unwrap_or("");
            if p.is_empty() {
                return Err(ApiError(AppError::invalid("files 每项必须有 path")));
            }
            if StdPath::new(p).is_dir() {
                return Err(ApiError(
                    AppError::invalid(format!("files 形状不接受目录（目录展开只在预检）: {p}"))
                        .with_details(json!({ "code": "DIRECTORY_NOT_ALLOWED_WITH_FILES" })),
                ));
            }
            let exp = f.get("expected").and_then(|v| v.as_object());
            let valid_exp = exp.and_then(|e| {
                let sz = e.get("size")?.as_f64()?;
                let mt = e.get("mtime")?.as_str()?;
                if sz.is_finite() && !mt.is_empty() {
                    Some(e)
                } else {
                    None
                }
            });
            if valid_exp.is_none() {
                return Err(ApiError(
                    AppError::invalid(format!("files 每项必须带 expected.size/expected.mtime: {p}"))
                        .with_details(json!({ "code": "EXPECTED_REQUIRED" })),
                ));
            }
            let norm = normalize_path(p);
            if !seen.insert(norm) {
                duplicates.push(p.to_string());
                continue;
            }
            let mut payload = json!({
                "path": p,
                "expected": f.get("expected").cloned().unwrap_or(Value::Null),
                "group": f.get("group").cloned().unwrap_or(Value::Null),
            });
            if let Some(ref dest) = destination {
                payload["destination"] = json!(dest);
            }
            if let Some(ref b) = booth_parsed {
                payload["booth"] = b.clone();
            }
            accepted.push(payload);
        }

        let conn = state.db.conn()?;
        let tx = conn.unchecked_transaction()?;
        let mut job_ids = Vec::with_capacity(accepted.len());
        for payload in accepted {
            let j = create_job(&tx, "import_file", None, Some(&payload), 5)?;
            job_ids.push(j["id"].as_i64().unwrap_or(0));
        }
        tx.commit()?;
        return Ok(Json(json!({
            "jobIds": job_ids,
            "duplicates": duplicates,
            "legacy": false,
        })));
    }

    let paths: Vec<String> = obj
        .and_then(|o| o.get("paths"))
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().map(|s| s.to_string()))
                .collect()
        })
        .unwrap_or_default();
    let conn = state.db.conn()?;
    let mut job_ids = Vec::with_capacity(paths.len());
    for p in paths {
        let payload = json!({ "path": p, "legacy": true });
        let j = create_job(&conn, "import_file", None, Some(&payload), 5)?;
        job_ids.push(j["id"].as_i64().unwrap_or(0));
    }
    Ok(Json(json!({
        "jobIds": job_ids,
        "duplicates": [],
        "legacy": true,
    })))
}

// =====================================================================
// POST /api/import/download  &  POST /api/import/download/commit
// =====================================================================

struct ProtocolImport {
    item_id: Option<String>,
    dl_url: String,
    file_name: Option<String>,
}

fn parse_protocol_url(raw: &str) -> Option<ProtocolImport> {
    let u = url::Url::parse(raw.trim()).ok()?;
    if u.scheme() != "booth-library-manager" {
        return None;
    }
    let mut dl_url: Option<String> = None;
    let mut item_id: Option<String> = None;
    let mut file_name: Option<String> = None;
    for (k, v) in u.query_pairs() {
        match k.as_ref() {
            "dlurl" | "download_url" if dl_url.is_none() => dl_url = Some(v.into_owned()),
            "item_id" if item_id.is_none() => {
                if DOWNLOAD_ITEM_ID_RE.is_match(&v) {
                    item_id = Some(v.into_owned());
                }
            }
            "downloadable_filename" | "filename" if file_name.is_none() => {
                file_name = Some(v.into_owned());
            }
            _ => {}
        }
    }
    let dl = dl_url?;
    let parsed_dl = url::Url::parse(&dl).ok()?;
    if parsed_dl.scheme() != "https" {
        return None;
    }
    Some(ProtocolImport {
        item_id,
        dl_url: dl,
        file_name,
    })
}

fn parse_content_disposition_filename(cd: &str) -> Option<String> {
    if cd.is_empty() {
        return None;
    }
    let lower = cd.to_ascii_lowercase();
    if let Some(idx) = lower.find("filename*=") {
        let rest = &cd[idx + 10..];
        let part = rest.split(';').next().unwrap_or("").trim();
        if let Some(pos) = part.find("''") {
            let encoded = part[pos + 2..].trim_matches('"');
            if let Ok(decoded) = url::form_urlencoded::parse(format!("v={encoded}").as_bytes())
                .next()
                .map(|(_, v)| v.into_owned())
                .ok_or(())
            {
                if !decoded.is_empty() {
                    return Some(decoded);
                }
            }
        }
    }
    if let Some(idx) = lower.find("filename=") {
        let rest = &cd[idx + 9..];
        let part = rest.split(';').next().unwrap_or("").trim().trim_matches('"');
        if !part.is_empty() {
            return Some(part.to_string());
        }
    }
    None
}

fn looks_html_prefix(head: &[u8]) -> bool {
    let slice = &head[..head.len().min(HTML_PREFIX_BYTES)];
    let s = String::from_utf8_lossy(slice).to_ascii_lowercase();
    s.contains("<!doctype html") || s.contains("<html") || s.trim_start().starts_with("<?xml")
}

fn publish_exclusive(tmp: &StdPath, dest_dir: &StdPath, file_name: &str) -> ApiResult<PathBuf> {
    let (stem, ext) = match file_name.rfind('.') {
        Some(idx) if idx > 0 => (&file_name[..idx], &file_name[idx..]),
        _ => (file_name, ""),
    };
    for i in 0..1000 {
        let cand_name = if i == 0 {
            file_name.to_string()
        } else {
            format!("{stem} ({i}){ext}")
        };
        let cand = dest_dir.join(cand_name);
        match fs::hard_link(tmp, &cand) {
            Ok(()) => {
                let _ = fs::remove_file(tmp);
                return Ok(cand);
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => {
                let _ = fs::remove_file(tmp);
                return Err(ApiError(AppError::upstream(format!(
                    "发布下载文件失败 ({e})，已放弃且未覆盖任何既有文件"
                ))));
            }
        }
    }
    let _ = fs::remove_file(tmp);
    Err(ApiError(AppError::upstream("同名文件过多，无法安全发布（不覆盖既有文件）")))
}

async fn download_booth_file(
    http: &reqwest::Client,
    dl_url: &str,
    dest_dir: &StdPath,
    file_name_hint: Option<&str>,
) -> ApiResult<(PathBuf, u64, String)> {
    if !is_allowed_booth_download_url(dl_url) {
        return Err(ApiError(AppError::invalid("只允许从 BOOTH 的 https 地址下载")));
    }
    let deadline = Instant::now() + Duration::from_millis(DEFAULT_DOWNLOAD_DEADLINE_MS);
    let mut url = dl_url.to_string();
    let mut resp_opt = None;
    for _ in 0..6 {
        if Instant::now() >= deadline {
            return Err(ApiError(AppError::new("UPSTREAM_TIMEOUT", "下载超时", 504)));
        }
        let resp = http
            .get(&url)
            .header("User-Agent", "AssetVault/0.8 (local)")
            .send()
            .await
            .map_err(|_| ApiError(AppError::upstream("下载请求失败")))?;
        let status = resp.status();
        if status.is_redirection() {
            let loc = resp
                .headers()
                .get(reqwest::header::LOCATION)
                .and_then(|v| v.to_str().ok())
                .ok_or_else(|| ApiError(AppError::upstream(format!("重定向缺少 Location (HTTP {})", status.as_u16()))))?;
            let base = url::Url::parse(&url).map_err(|_| ApiError(AppError::upstream("重定向 URL 无效")))?;
            let next = base.join(loc).map_err(|_| ApiError(AppError::upstream("重定向 URL 无效")))?;
            let next_str = next.to_string();
            if !is_allowed_booth_download_url(&next_str) {
                return Err(ApiError(AppError::invalid(format!(
                    "重定向到非 BOOTH 域名，已拒绝: {}",
                    next.host_str().unwrap_or("")
                ))));
            }
            url = next_str;
            continue;
        }
        resp_opt = Some(resp);
        break;
    }
    let resp = resp_opt.ok_or_else(|| ApiError(AppError::upstream("重定向次数过多")))?;
    let status = resp.status();
    if status.as_u16() == 401 || status.as_u16() == 403 {
        return Err(ApiError(AppError::new(
            "LOGIN_REQUIRED",
            "BOOTH 下载链接已失效或需要登录（请回库存页重新点 DL）",
            401,
        )));
    }
    if !status.is_success() {
        return Err(ApiError(AppError::upstream(format!("下载失败 HTTP {}", status.as_u16()))));
    }
    if let Some(cl) = resp.content_length() {
        if cl > DEFAULT_DOWNLOAD_MAX_BYTES {
            return Err(ApiError(AppError::new(
                "TOO_LARGE",
                format!("下载内容超过上限（{cl} > {DEFAULT_DOWNLOAD_MAX_BYTES} 字节）"),
                413,
            )));
        }
    }
    let cd = resp
        .headers()
        .get(reqwest::header::CONTENT_DISPOSITION)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    let cd_name = parse_content_disposition_filename(cd);
    let url_leaf = url::Url::parse(&url)
        .ok()
        .and_then(|u| u.path_segments().and_then(|s| s.last().map(|x| x.to_string())))
        .filter(|s| !s.is_empty());
    let raw_name = file_name_hint
        .filter(|s| !s.trim().is_empty())
        .map(|s| s.to_string())
        .or(cd_name)
        .or(url_leaf)
        .unwrap_or_else(|| "download.zip".to_string());
    let safe_name = sanitize_file_name(&basename_str(&raw_name));

    fs::create_dir_all(dest_dir)?;
    let tmp = dest_dir.join(format!(".av-dl-{}-{}.tmp", std::process::id(), Uuid::new_v4().simple()));
    let mut file = tokio::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&tmp)
        .await
        .map_err(|e| ApiError(AppError::upstream(format!("创建临时文件失败: {e}"))))?;

    let mut stream = resp.bytes_stream();
    let mut written: u64 = 0;
    let mut prefix: Vec<u8> = Vec::with_capacity(HTML_PREFIX_BYTES);

    while let Some(chunk_res) = stream.next().await {
        if Instant::now() >= deadline {
            drop(file);
            let _ = fs::remove_file(&tmp);
            return Err(ApiError(AppError::new("UPSTREAM_TIMEOUT", "下载超时", 504)));
        }
        let chunk = match chunk_res {
            Ok(c) => c,
            Err(_) => {
                drop(file);
                let _ = fs::remove_file(&tmp);
                return Err(ApiError(AppError::upstream("读取下载流失败")));
            }
        };
        if chunk.is_empty() {
            continue;
        }
        if prefix.len() < HTML_PREFIX_BYTES {
            let take = (HTML_PREFIX_BYTES - prefix.len()).min(chunk.len());
            prefix.extend_from_slice(&chunk[..take]);
            if looks_html_prefix(&prefix) {
                drop(file);
                let _ = fs::remove_file(&tmp);
                return Err(ApiError(AppError::new(
                    "LOGIN_REQUIRED",
                    "下载到的是登录页 HTML（未登录或链接已失效），已丢弃",
                    401,
                )));
            }
        }
        written += chunk.len() as u64;
        if written > DEFAULT_DOWNLOAD_MAX_BYTES {
            drop(file);
            let _ = fs::remove_file(&tmp);
            return Err(ApiError(AppError::new(
                "TOO_LARGE",
                format!("下载内容超过上限（{written} > {DEFAULT_DOWNLOAD_MAX_BYTES} 字节）"),
                413,
            )));
        }
        if let Err(e) = file.write_all(&chunk).await {
            drop(file);
            let _ = fs::remove_file(&tmp);
            return Err(ApiError(AppError::upstream(format!("写入下载文件失败: {e}"))));
        }
    }
    if written == 0 {
        drop(file);
        let _ = fs::remove_file(&tmp);
        return Err(ApiError(AppError::upstream("下载内容为空")));
    }
    let _ = file.flush().await;
    drop(file);

    let target = publish_exclusive(&tmp, dest_dir, &safe_name)?;
    let final_bytes = fs::metadata(&target)?.len();
    let final_name = target
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(&safe_name)
        .to_string();
    Ok((target, final_bytes, final_name))
}

async fn import_download(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    let protocol = body
        .get("protocolUrl")
        .and_then(|v| v.as_str())
        .and_then(parse_protocol_url);
    let dl_url = protocol
        .as_ref()
        .map(|p| p.dl_url.clone())
        .or_else(|| body.get("url").and_then(|v| v.as_str()).map(|s| s.to_string()))
        .unwrap_or_default();
    let file_name = body
        .get("fileName")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
        .or_else(|| protocol.as_ref().and_then(|p| p.file_name.clone()));

    if dl_url.is_empty() {
        return Err(ApiError(AppError::invalid(
            "缺少 url/protocolUrl，或其 dlurl 不是合法的 https 下载地址",
        )));
    }
    if !is_allowed_booth_download_url(&dl_url) {
        return Err(ApiError(AppError::invalid("只接受 BOOTH 的 https 下载地址")));
    }

    let is_stage = body.get("stage").and_then(|v| v.as_bool()) == Some(true);
    let configured_root = download_root_of(&state.db, &state.data_dir);

    if is_stage {
        let parsed_url_item = parse_booth_url(&dl_url);
        let raw_item_id = protocol
            .as_ref()
            .and_then(|p| p.item_id.clone())
            .or_else(|| match body.get("itemId") {
                Some(Value::String(s)) if !s.trim().is_empty() => Some(s.trim().to_string()),
                Some(Value::Number(n)) => n.as_u64().map(|x| x.to_string()),
                _ => None,
            });
        if let Some(ref sid) = raw_item_id {
            if !STAGE_ITEM_ID_RE.is_match(sid) {
                return Err(ApiError(AppError::invalid("itemId 必须是 5-9 位数字")));
            }
            if let Some(ref p) = parsed_url_item {
                if &p.item_id != sid {
                    return Err(ApiError(AppError::invalid("itemId 与 URL 中的 BOOTH 商品号不一致")));
                }
            }
        }
        let item_id = raw_item_id.or_else(|| parsed_url_item.map(|p| p.item_id));
        if let Some(v) = body.get("downloadRoot").filter(|v| !v.is_null()) {
            let Some(dr) = v.as_str() else {
                return Err(ApiError(AppError::invalid("downloadRoot 与服务端配置的下载根不一致")));
            };
            if normalize_path(dr) != normalize_path(&configured_root) {
                return Err(ApiError(AppError::invalid("downloadRoot 与服务端配置的下载根不一致")));
            }
        }

        let dest_dir = PathBuf::from(&configured_root).join(
            item_id
                .as_ref()
                .map(|id| format!("b{id}"))
                .unwrap_or_else(|| "b-unknown".to_string()),
        );
        let (dl_path, bytes, final_name) =
            download_booth_file(&state.booth.client(), &dl_url, &dest_dir, file_name.as_deref()).await?;
        let dl_meta = fs::metadata(&dl_path)?;
        let mtime = dl_meta.modified().ok().map(iso_from_system_time).unwrap_or_else(now_iso);
        let (sha, _) = sha256_file_bounded(&dl_path, None, None)
            .map_err(|e| ApiError(AppError::internal(format!("hash failed: {e}"))))?;

        let dl_path_str = dl_path.to_string_lossy().to_string();
        let precheck = {
            let conn = state.db.conn()?;
            run_precheck_sync(
                &conn,
                &[dl_path_str.clone()],
                item_id.as_ref().map(|_| "booth"),
                item_id.as_deref(),
                None,
                DEFAULT_PRECHECK_MAX_BYTES,
                DEFAULT_PRECHECK_MAX_MS,
            )
        };

        let meta = if let Some(ref iid) = item_id {
            state.booth.fetch_item(iid).await.ok().map(|m| json!(m))
        } else {
            None
        };

        let nonce = Uuid::new_v4().to_string();
        let rand_part = Uuid::new_v4().simple().to_string();
        let stage_token = format!("avst_{nonce}_{rand_part}");
        let payload = json!({
            "p": dl_path_str,
            "r": configured_root,
            "i": item_id,
            "s": dl_meta.len(),
            "m": mtime,
            "h": sha,
            "n": nonce,
            "tokenHash": sha256_text(&stage_token),
        });
        {
            let mut tokens = state
                .confirm_tokens
                .lock()
                .map_err(|_| ApiError(AppError::internal("token lock poisoned")))?;
            tokens.insert(
                format!("stage:{nonce}"),
                ConfirmationToken {
                    payload,
                    expires_at: Instant::now() + Duration::from_secs(STAGE_TOKEN_TTL_SECS),
                },
            );
        }

        let mut resp = json!({
            "staged": true,
            "stageToken": stage_token,
            "bytes": bytes,
            "fileName": final_name,
            "precheck": precheck,
        });
        if let Some(m) = meta {
            resp["meta"] = m;
        }
        return Ok(Json(resp));
    }

    // Non-stage direct download
    let mut validated_item_id = protocol.as_ref().and_then(|p| p.item_id.clone());
    if protocol.is_none() {
        if let Some(v) = body.get("itemId").filter(|v| !v.is_null()) {
            let s = match v {
                Value::String(st) => st.clone(),
                Value::Number(n) => n.to_string(),
                _ => String::new(),
            };
            if !s.is_empty() {
                if !DOWNLOAD_ITEM_ID_RE.is_match(&s) {
                    return Err(ApiError(AppError::invalid("itemId 必须是 1-12 位数字")));
                }
                validated_item_id = Some(s);
            }
        }
    }

    let mut root = configured_root.clone();
    if let Some(v) = body.get("downloadRoot").filter(|v| !v.is_null()) {
        let Some(raw_root) = v.as_str() else {
            return Err(ApiError(AppError::invalid("downloadRoot 必须是字符串路径")));
        };
        let trimmed = raw_root.trim();
        if !trimmed.is_empty() {
            let cand_norm = normalize_path(trimmed);
            let conn = state.db.conn()?;
            let mut allowed = vec![configured_root.clone()];
            for (_, p, _, _) in list_roots_simple(&conn)? {
                allowed.push(p);
            }
            if let Some(matched) = allowed.into_iter().find(|p| normalize_path(p) == cand_norm) {
                root = matched;
            } else {
                return Err(ApiError(AppError::invalid(
                    "downloadRoot 只能是服务端配置的下载根或已启用的素材库根目录",
                )));
            }
        }
    }

    let dest_dir = PathBuf::from(&root).join(
        validated_item_id
            .as_ref()
            .map(|id| format!("b{id}"))
            .unwrap_or_else(|| "b-unknown".to_string()),
    );
    let (dl_path, bytes, final_name) =
        download_booth_file(&state.booth.client(), &dl_url, &dest_dir, file_name.as_deref()).await?;
    let dl_path_str = dl_path.to_string_lossy().to_string();
    let dl_meta = fs::metadata(&dl_path)?;
    let mtime = dl_meta.modified().ok().map(iso_from_system_time).unwrap_or_else(now_iso);

    let fetched_meta = if let Some(ref iid) = validated_item_id {
        state.booth.fetch_item(iid).await.ok()
    } else {
        None
    };

    let (target_item_id, asset_id, job_id) = {
        let conn = state.db.conn()?;
        let target_item_id = if let Some(ref iid) = validated_item_id {
            if let Some(existing) = get_item_by_source(&conn, "booth", iid)? {
                if let Some(ref m) = fetched_meta {
                    attach_booth_meta_best_effort(&conn, existing.id, m);
                }
                existing.id
            } else {
                let url_str = format!("https://booth.pm/ja/items/{iid}");
                let title = fetched_meta
                    .as_ref()
                    .map(|m| m.title.clone())
                    .filter(|t| !t.is_empty())
                    .unwrap_or_else(|| stem_str(&final_name));
                let id = create_item(&conn, None, &title, "booth", Some(iid), Some(&url_str), Some(&url_str), "active")?;
                if let Some(ref m) = fetched_meta {
                    attach_booth_meta_best_effort(&conn, id, m);
                }
                id
            }
        } else {
            create_item(&conn, None, &stem_str(&final_name), "local", None, None, None, "inbox")?
        };

        let ext = ext_lowercase(&final_name);
        let container = if ext.is_empty() { "file" } else { ext.as_str() };
        let kind = if container == "unitypackage" { "unitypackage" } else { "archive" };
        let path_norm = normalize_path(&dl_path_str);
        let root_id = resolve_root_id(&conn, &path_norm, Some(&dest_dir.to_string_lossy()))?;
        let (asset_id, _) = upsert_asset(
            &conn,
            target_item_id,
            kind,
            container,
            &dl_path_str,
            &path_norm,
            root_id,
            dl_meta.len() as i64,
            Some(&mtime),
            "download",
        )?;
        let _ = crate::routes::domain_a::classify::match_item_avatars_db(&conn, target_item_id);
        let _ = crate::routes::domain_a::classify::apply_category_evidence(&conn, target_item_id, true);
        crate::routes::domain_a::common::mark_search_dirty(&conn, target_item_id);
        let job_payload = json!({ "assetId": asset_id });
        let job = create_job(&conn, "reindex", Some(target_item_id), Some(&job_payload), 5)?;
        (target_item_id, asset_id, job["id"].clone())
    };

    let images_count: usize = if let Some(ref m) = fetched_meta {
        if !m.images.is_empty() {
            let stats = crate::routes::domain_a::items::download_booth_images_for_item(
                &state,
                target_item_id,
                &m.images,
            )
            .await;
            stats.added
        } else {
            0
        }
    } else {
        0
    };

    Ok(Json(json!({
        "itemId": target_item_id,
        "path": dl_path_str,
        "bytes": bytes,
        "fileName": final_name,
        "images": images_count,
        "assetId": asset_id,
        "jobId": job_id,
    })))
}

fn extract_nonce_from_stage_token(token: &str) -> Option<&str> {
    let rest = token.strip_prefix("avst_")?;
    let (nonce, _) = rest.split_once('_')?;
    if nonce.is_empty() {
        None
    } else {
        Some(nonce)
    }
}

fn lookup_stage_receipt(
    conn: &rusqlite::Connection,
    nonce: &str,
    token_hash: &str,
) -> ApiResult<Option<(bool, String, Option<i64>, Option<i64>)>> {
    let row: Option<(String, String, Option<i64>, Option<i64>)> = conn
        .query_row(
            "SELECT token_hash, decision, item_id, asset_id FROM import_stage_commits WHERE nonce = ?1",
            [nonce],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .optional()?;
    let Some((saved_hash, decision, item_id, asset_id)) = row else {
        return Ok(None);
    };
    if saved_hash != token_hash {
        return Err(ApiError(
            AppError::conflict("stage token 的 nonce 已被其他 token 消费")
                .with_details(json!({ "code": "STAGE_TOKEN_CONSUMED" })),
        ));
    }
    if decision == "import" && (item_id.is_none() || asset_id.is_none()) {
        return Err(ApiError(
            AppError::new("CONFLICT", "已提交对象已删除", 410)
                .with_details(json!({ "code": "STAGE_COMMITTED_OBJECT_DELETED" })),
        ));
    }
    Ok(Some((true, decision, item_id, asset_id)))
}

async fn import_download_commit(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    let obj = body
        .as_object()
        .ok_or_else(|| ApiError(AppError::invalid("请求体必须是对象")))?;
    let token = obj
        .get("stageToken")
        .and_then(|v| v.as_str())
        .map(|s| s.trim())
        .unwrap_or("");
    if token.is_empty() {
        return Err(ApiError(AppError::invalid("stageToken 必填")));
    }
    let decision = obj
        .get("decision")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    if decision != "import" && decision != "skip" {
        return Err(ApiError(AppError::invalid("decision 必须是 import|skip")));
    }

    let nonce = extract_nonce_from_stage_token(token).ok_or_else(|| {
        ApiError(
            AppError::new("CONFLICT", "stage token 格式非法", 410)
                .with_details(json!({ "code": "STAGE_TOKEN_INVALID" })),
        )
    })?;
    let token_hash = sha256_text(token);

    // Fast path: receipt replay before token/file checks
    {
        let conn = state.db.conn()?;
        if let Some((replayed, dec, iid, aid)) = lookup_stage_receipt(&conn, nonce, &token_hash)? {
            return Ok(Json(json!({
                "replayed": replayed,
                "decision": dec,
                "itemId": iid,
                "assetId": aid,
            })));
        }
    }

    let payload = {
        let tokens = state
            .confirm_tokens
            .lock()
            .map_err(|_| ApiError(AppError::internal("token lock poisoned")))?;
        let tok = tokens.get(&format!("stage:{nonce}")).ok_or_else(|| {
            ApiError(
                AppError::new("CONFLICT", "stage token 无效或已随进程重启失效", 410)
                    .with_details(json!({ "code": "STAGE_TOKEN_INVALID" })),
            )
        })?;
        if tok.payload.get("tokenHash").and_then(|v| v.as_str()) != Some(token_hash.as_str()) {
            return Err(ApiError(
                AppError::new("CONFLICT", "stage token 签名无效", 410)
                    .with_details(json!({ "code": "STAGE_TOKEN_INVALID" })),
            ));
        }
        if Instant::now() >= tok.expires_at {
            return Err(ApiError(
                AppError::new("CONFLICT", "stage token 已过期", 410)
                    .with_details(json!({ "code": "STAGE_TOKEN_EXPIRED" })),
            ));
        }
        tok.payload.clone()
    };

    let file_path = payload.get("p").and_then(|v| v.as_str()).unwrap_or("");
    let root_path = payload.get("r").and_then(|v| v.as_str()).unwrap_or("");
    let expected_size = payload.get("s").and_then(|v| v.as_u64()).unwrap_or(0);
    let expected_mtime = payload.get("m").and_then(|v| v.as_str()).unwrap_or("");
    let expected_sha = payload.get("h").and_then(|v| v.as_str()).unwrap_or("");
    let booth_item_id = payload.get("i").and_then(|v| v.as_str()).map(|s| s.to_string());

    // Verify staged file exists within download root and matches size/mtime/sha256
    let real_file = fs::canonicalize(file_path).map_err(|_| {
        ApiError(
            AppError::conflict("stage 文件或下载根不存在")
                .with_details(json!({ "code": "STAGE_FILE_CHANGED" })),
        )
    })?;
    let real_root = fs::canonicalize(root_path).map_err(|_| {
        ApiError(
            AppError::conflict("stage 文件或下载根不存在")
                .with_details(json!({ "code": "STAGE_FILE_CHANGED" })),
        )
    })?;
    if !is_sub_path(&real_root.to_string_lossy(), &real_file.to_string_lossy()) {
        return Err(ApiError(
            AppError::conflict("stage 文件不在下载根内")
                .with_details(json!({ "code": "STAGE_FILE_CHANGED" })),
        ));
    }
    let meta = fs::metadata(&real_file).map_err(|_| {
        ApiError(
            AppError::conflict("stage 文件不可读")
                .with_details(json!({ "code": "STAGE_FILE_CHANGED" })),
        )
    })?;
    if !meta.is_file() || meta.len() != expected_size {
        return Err(ApiError(
            AppError::conflict("stage 文件大小已变化")
                .with_details(json!({ "code": "STAGE_FILE_CHANGED" })),
        ));
    }
    let disk_mtime = meta.modified().ok().map(iso_from_system_time).unwrap_or_default();
    if disk_mtime != expected_mtime {
        return Err(ApiError(
            AppError::conflict("stage 文件 mtime 已变化")
                .with_details(json!({ "code": "STAGE_FILE_CHANGED" })),
        ));
    }
    let (actual_sha, _) = sha256_file_bounded(&real_file, None, None).map_err(|_| {
        ApiError(
            AppError::conflict("stage 文件不可读")
                .with_details(json!({ "code": "STAGE_FILE_CHANGED" })),
        )
    })?;
    if !actual_sha.eq_ignore_ascii_case(expected_sha) {
        return Err(ApiError(
            AppError::conflict("stage 文件内容已变化")
                .with_details(json!({ "code": "STAGE_FILE_CHANGED" })),
        ));
    }

    let (result_json, created_item_id) = {
        let conn = state.db.conn()?;
        let tx = conn.unchecked_transaction()?;
        if let Some((replayed, dec, iid, aid)) = lookup_stage_receipt(&tx, nonce, &token_hash)? {
            tx.commit()?;
            return Ok(Json(json!({
                "replayed": replayed,
                "decision": dec,
                "itemId": iid,
                "assetId": aid,
            })));
        }

        let t = now_iso();
        if decision == "skip" {
            tx.execute(
                "INSERT INTO import_stage_commits(nonce, token_hash, decision, item_id, asset_id, created_at) \
                 VALUES (?1, ?2, 'skip', NULL, NULL, ?3)",
                params![nonce, token_hash, t],
            )?;
            tx.commit()?;
            return Ok(Json(json!({
                "replayed": false,
                "decision": "skip",
                "skipped": true,
            })));
        }

        let path_norm = normalize_path(file_path);
        let existing_item = match booth_item_id.as_deref() {
            Some(bid) => get_item_by_source(&tx, "booth", bid)?,
            None => None,
        };
        let target_id_opt = existing_item.as_ref().map(|i| i.id);
        // Foreign owner check
        if let Some((owner_item_id, owner_asset_id)) = tx
            .query_row(
                "SELECT item_id, id FROM assets WHERE path_norm = ?1",
                [&path_norm],
                |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)),
            )
            .optional()?
        {
            if target_id_opt != Some(owner_item_id) {
                return Err(ApiError(
                    AppError::conflict(format!("path owned by item {owner_item_id}: {path_norm}"))
                        .with_details(json!({
                            "code": "PATH_OWNED_BY_OTHER_ITEM",
                            "itemId": owner_item_id,
                            "assetId": owner_asset_id,
                        })),
                ));
            }
        }

        tx.execute(
            "INSERT INTO import_stage_commits(nonce, token_hash, decision, item_id, asset_id, created_at) \
             VALUES (?1, ?2, 'import', NULL, NULL, ?3)",
            params![nonce, token_hash, t],
        )?;

        let item_id = if let Some(ex) = existing_item {
            ex.id
        } else {
            let site = if booth_item_id.is_some() { "booth" } else { "local" };
            create_item(
                &tx,
                None,
                &stem_str(file_path),
                site,
                booth_item_id.as_deref(),
                None,
                None,
                "inbox",
            )?
        };
        let ext = ext_lowercase(file_path);
        let container = if ARCHIVE_EXTS.contains(&ext.as_str()) {
            ext.as_str()
        } else {
            "file"
        };
        let kind = if container == "unitypackage" { "unitypackage" } else { "archive" };
        let root_id = resolve_root_id(&tx, &path_norm, Some(root_path))?;
        let (asset_id, _) = upsert_asset(
            &tx,
            item_id,
            kind,
            container,
            file_path,
            &path_norm,
            root_id,
            expected_size as i64,
            Some(expected_mtime),
            "download",
        )?;
        tx.execute(
            "UPDATE import_stage_commits SET item_id = ?1, asset_id = ?2 WHERE nonce = ?3",
            params![item_id, asset_id, nonce],
        )?;
        let _ = crate::routes::domain_a::classify::match_item_avatars_db(&tx, item_id);
        let _ = crate::routes::domain_a::classify::apply_category_evidence(&tx, item_id, true);
        crate::routes::domain_a::common::mark_search_dirty(&tx, item_id);
        let reindex_payload = json!({ "assetId": asset_id });
        let _ = create_job(&tx, "reindex", Some(item_id), Some(&reindex_payload), 5);
        tx.commit()?;
        (
            json!({
                "replayed": false,
                "decision": "import",
                "itemId": item_id,
                "assetId": asset_id,
            }),
            Some(item_id),
        )
    };

    // Best-effort BOOTH metadata + images attach outside transaction
    if let (Some(iid), Some(bid)) = (created_item_id, booth_item_id.as_deref()) {
        if let Ok(meta) = state.booth.fetch_item(bid).await {
            {
                if let Ok(conn) = state.db.conn() {
                    attach_booth_meta_best_effort(&conn, iid, &meta);
                }
            }
            if !meta.images.is_empty() {
                let _ = crate::routes::domain_a::items::download_booth_images_for_item(
                    &state,
                    iid,
                    &meta.images,
                )
                .await;
            }
        }
    }

    Ok(Json(result_json))
}

// =====================================================================
// GET /api/import-runs/{id}/report
// =====================================================================

fn parse_json_obj_opt(raw: Option<&str>) -> Value {
    raw.and_then(|s| serde_json::from_str::<Value>(s).ok())
        .filter(|v| v.is_object())
        .unwrap_or(Value::Null)
}

fn parse_json_any_opt(raw: Option<&str>) -> Value {
    match raw {
        Some(s) => serde_json::from_str::<Value>(s).unwrap_or_else(|_| Value::String(s.to_string())),
        None => Value::Null,
    }
}

async fn import_run_report(
    State(state): State<AppState>,
    Path(id_raw): Path<String>,
) -> Response {
    let id = match parse_positive_id(&id_raw, "Invalid import run id") {
        Ok(n) => n,
        Err(e) => return e.into_response(),
    };
    let res: ApiResult<Value> = (|| {
        let conn = state.db.conn()?;
        let run: Option<(i64, i64, Option<i64>, Option<String>, String, String, Option<String>, Option<String>, Option<String>, Option<String>, i64, i64)> = conn
            .query_row(
                "SELECT id, plan_id, project_id, project_path, status, started_at, finished_at, \
                 console_errors, summary_json, verification_scope, checked_count, expected_count \
                 FROM import_runs WHERE id = ?1",
                [id],
                |r| {
                    Ok((
                        r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?,
                        r.get(6)?, r.get(7)?, r.get(8)?, r.get(9)?, r.get(10)?, r.get(11)?,
                    ))
                },
            )
            .optional()?;
        let Some(run) = run else {
            return Err(ApiError(AppError::not_found("Import run not found")));
        };
        let mut stmt = conn.prepare(
            "SELECT ri.unit_id, COALESCE(u.name, ''), COALESCE(pi.path, ''), COALESCE(u.rel_path, ''), \
             ri.status, ri.started_at, ri.finished_at, ri.error, ri.detail_json \
             FROM import_run_items ri \
             LEFT JOIN asset_units u ON u.id = ri.unit_id \
             LEFT JOIN import_plan_items pi ON pi.id = ri.plan_item_id \
             WHERE ri.run_id = ?1 ORDER BY ri.id",
        )?;
        let mut counts = serde_json::Map::new();
        let mut units = Vec::new();
        let mut rows = stmt.query([id])?;
        while let Some(r) = rows.next()? {
            let status: String = r.get(4)?;
            let prev = counts.get(&status).and_then(|v| v.as_i64()).unwrap_or(0);
            counts.insert(status.clone(), json!(prev + 1));
            let detail_raw: Option<String> = r.get(8)?;
            let detail = parse_json_obj_opt(detail_raw.as_deref());
            let locations = detail
                .get("locations")
                .filter(|v| v.is_array())
                .cloned()
                .unwrap_or_else(|| json!([]));
            let folder_rename = detail.get("folderRename").cloned().unwrap_or(Value::Null);
            units.push(json!({
                "unitId": r.get::<_, i64>(0)?,
                "name": r.get::<_, String>(1)?,
                "sourcePath": r.get::<_, String>(2)?,
                "destination": r.get::<_, String>(3)?,
                "status": status,
                "startedAt": r.get::<_, Option<String>>(5)?,
                "finishedAt": r.get::<_, Option<String>>(6)?,
                "error": r.get::<_, Option<String>>(7)?,
                "locations": locations,
                "folderRename": folder_rename,
            }));
        }
        Ok(json!({
            "reportVersion": 1,
            "generatedAt": now_iso(),
            "run": {
                "id": run.0,
                "planId": run.1,
                "projectId": run.2,
                "projectPath": run.3,
                "status": run.4,
                "startedAt": run.5,
                "finishedAt": run.6,
                "verificationScope": run.9,
                "checkedCount": run.10,
                "expectedCount": run.11,
                "resultSummary": parse_json_obj_opt(run.8.as_deref()),
                "consoleErrors": parse_json_any_opt(run.7.as_deref()),
            },
            "summary": {
                "units": units.len(),
                "byStatus": counts,
            },
            "units": units,
        }))
    })();

    match res {
        Ok(report) => {
            let body = serde_json::to_string(&report).unwrap_or_else(|_| "{}".to_string());
            let disp = format!("attachment; filename=\"assetvault-import-run-{id}.json\"");
            (
                StatusCode::OK,
                [
                    (header::CONTENT_TYPE, "application/json; charset=utf-8".to_string()),
                    (header::CONTENT_DISPOSITION, disp),
                ],
                body,
            )
                .into_response()
        }
        Err(e) => e.into_response(),
    }
}
