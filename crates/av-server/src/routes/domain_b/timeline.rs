use super::{assert_same_local_origin, clean_realpath};
use crate::error::{ApiError, ApiResult};
use crate::state::AppState;
use av_core::error::AppError;
use av_core::pathnorm::normalize_path;
use av_db::repo::now_iso;
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::{header, HeaderMap, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use flate2::read::GzDecoder;
use flate2::write::GzEncoder;
use flate2::Compression;
use regex::Regex;
use rusqlite::{params, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use uuid::Uuid;

const PROJECT_ROOTS: &[&str] = &["Assets", "Packages", "ProjectSettings"];
const MAX_ENTRIES: usize = 1_000_000;
const MANIFEST_LIMIT: u64 = 128 * 1024 * 1024;
const HEADER_LIMIT: usize = 16 * 1024;
const DIFF_LIMIT: usize = 5000;
const MAX_TEXT_BYTES: u64 = 32 * 1024 * 1024;
const DIFF_CONTEXT_LINES: usize = 3;
const MAX_MYERS_D: usize = 1500;
const MAX_OUTPUT_HUNKS: usize = 150;
const MAX_OUTPUT_LINES: usize = 1500;
const MIN_COMPRESS_BYTES: u64 = 512;
const COMPRESS_RATIO_THRESHOLD: f64 = 0.95;
const CONFIRM_TTL_SECS: u64 = 15 * 60;
const RESTORE_JOURNAL: &str = ".assetvault-restore-journal.json";
const STAT_CACHE_FILE: &str = "stat-cache.json";
const IN_MEMORY_FILE_LIMIT: u64 = 4 * 1024 * 1024;
const PROGRESS_STEP_BATCH: usize = 128;
const RACY_MTIME_GUARD_SECS: u64 = 2;

const INCOMPRESSIBLE_EXTS: &[&str] = &[
    "png", "jpg", "jpeg", "webp", "gif", "zip", "7z", "rar", "gz", "bz2", "xz",
    "mp3", "ogg", "mp4", "webm", "mkv", "avi", "woff2", "pdf",
];

static UUID_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$").unwrap()
});
static HASH_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[a-f0-9]{64}$").unwrap());
static DIGITS_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\d+$").unwrap());
static PREVIEW_EXT_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\.(?:anim|asmdef|asmref|asset|cginc|compute|controller|cs|hlsl|inputactions|json|mat|md|meta|overridecontroller|playable|prefab|shader|shadergraph|shadersubgraph|txt|unity|uss|uxml|xml|ya?ml)$").unwrap()
});

#[derive(Debug, Clone)]
struct ProjectTarget {
    id: i64,
    path: PathBuf,
}

#[derive(Debug, Clone)]
struct PreviewGrant {
    project: ProjectTarget,
    snapshot_id: String,
    snapshot_fingerprint: String,
    fingerprint: String,
    expires_at: Instant,
}

#[derive(Debug, Clone)]
struct PreviewFilePair {
    before: Option<ProjectFileEntry>,
    after: Option<ProjectFileEntry>,
}

#[derive(Debug, Clone)]
struct PreviewRecord {
    from_live: bool,
    to_live: bool,
    files: HashMap<String, PreviewFilePair>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ProjectFileEntry {
    path: String,
    kind: String, // "file" | "dir"
    #[serde(skip_serializing_if = "Option::is_none")]
    sha256: Option<String>,
    size: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct StatCacheEntry {
    size: u64,
    mtime_secs: i64,
    mtime_nanos: u32,
    sha256: String,
}

#[derive(Debug, Deserialize)]
struct ManifestHashesOnly {
    tree: TreeHashesOnly,
}

#[derive(Debug, Deserialize)]
struct TreeHashesOnly {
    entries: Vec<EntryHashOnly>,
}

#[derive(Debug, Deserialize)]
struct EntryHashOnly {
    sha256: Option<String>,
}

fn snapshot_worker_count(item_count: usize) -> usize {
    let cores = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4)
        .clamp(2, 12);
    cores.min(item_count.max(1))
}

fn metadata_mtime_parts(st: &std::fs::Metadata) -> Option<(i64, u32)> {
    let mt = st.modified().ok()?;
    match mt.duration_since(UNIX_EPOCH) {
        Ok(d) => Some((d.as_secs() as i64, d.subsec_nanos())),
        Err(e) => {
            let d = e.duration();
            Some((-(d.as_secs() as i64), d.subsec_nanos()))
        }
    }
}

fn current_safe_mtime_cutoff() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs().saturating_sub(RACY_MTIME_GUARD_SECS) as i64)
        .unwrap_or(0)
}

fn hex_shard_index(hash: &str) -> Option<usize> {
    let b = hash.as_bytes();
    if b.len() < 2 {
        return None;
    }
    let hi = (b[0] as char).to_digit(16)?;
    let lo = (b[1] as char).to_digit(16)?;
    Some(((hi << 4) | lo) as usize)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ProjectTree {
    entries: Vec<ProjectFileEntry>,
    fingerprint: String,
    bytes: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ProjectSnapshotSummary {
    id: String,
    name: String,
    note: String,
    created_at: String,
    files: usize,
    bytes: u64,
    stored_bytes: u64,
    kind: String, // "manual" | "before_restore"
}

#[derive(Debug, Clone)]
struct StoredSnapshot {
    summary: ProjectSnapshotSummary,
    tree: ProjectTree,
}

#[derive(Debug, Clone)]
struct JobRecord {
    project_id: i64,
    project_path: PathBuf,
    job: Value,
    preview: Option<PreviewRecord>,
}

#[derive(Default)]
struct TimelineRuntime {
    active_job_id: Option<String>,
    jobs: HashMap<String, JobRecord>,
    job_order: Vec<String>,
    grants: HashMap<String, PreviewGrant>,
    grant_order: Vec<String>,
}

static RUNTIME: LazyLock<Mutex<TimelineRuntime>> = LazyLock::new(|| Mutex::new(TimelineRuntime::default()));

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/api/project-timeline/register", post(register_project))
        .route("/api/projects/{id}/timeline", get(get_timeline))
        .route("/api/projects/{id}/timeline/jobs", post(start_job))
        .route("/api/projects/{id}/timeline/jobs/{jobId}", get(get_job))
        .route("/api/projects/{id}/timeline/jobs/{jobId}/file", get(get_job_file))
}

fn guard_local(headers: &HeaderMap, method: &Method) -> Result<(), ApiError> {
    assert_same_local_origin(headers, method, "请从本机 AssetVault 使用工程时间机器。")
        .map_err(ApiError)
}

fn is_symlink(path: &Path) -> bool {
    std::fs::symlink_metadata(path)
        .map(|m| m.file_type().is_symlink())
        .unwrap_or(false)
}

fn is_inside(child: &Path, parent: &Path) -> bool {
    child == parent || child.starts_with(parent)
}

fn should_compress(rel_path: &str, size: u64) -> bool {
    if size < MIN_COMPRESS_BYTES {
        return false;
    }
    let ext = Path::new(rel_path)
        .extension()
        .and_then(|s| s.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    !INCOMPRESSIBLE_EXTS.contains(&ext.as_str())
}

fn can_preview_file(path: &str) -> bool {
    PREVIEW_EXT_RE.is_match(path)
}

fn validate_entry_path(path: &str) -> Result<(), AppError> {
    if path.len() > 32767 || path.contains('\\') {
        return Err(AppError::invalid("快照的工程相对路径无效。"));
    }
    let parts: Vec<&str> = path.split('/').collect();
    if parts.is_empty() || !PROJECT_ROOTS.contains(&parts[0]) {
        return Err(AppError::invalid(format!("快照包含不安全的工程相对路径。{path}")));
    }
    for part in &parts {
        if part.is_empty() || *part == "." || *part == ".." || part.ends_with('.') || part.ends_with(' ') {
            return Err(AppError::invalid(format!("快照包含不安全的工程相对路径。{path}")));
        }
        if part.chars().any(|c| matches!(c, '<' | '>' | ':' | '"' | '|' | '?' | '*') || (c as u32) < 0x20) {
            return Err(AppError::invalid(format!("快照包含不安全的工程相对路径。{path}")));
        }
    }
    Ok(())
}

fn tree_fingerprint(entries: &[ProjectFileEntry]) -> String {
    let json_bytes = serde_json::to_vec(entries).unwrap_or_default();
    hex::encode(Sha256::digest(&json_bytes))
}

fn need_unity_project(path: &Path) -> Result<(), AppError> {
    let assets_ok = std::fs::symlink_metadata(path.join("Assets"))
        .map(|m| m.is_dir())
        .unwrap_or(false);
    let settings_ok = std::fs::symlink_metadata(path.join("ProjectSettings"))
        .map(|m| m.is_dir())
        .unwrap_or(false);
    let ver_ok = std::fs::symlink_metadata(path.join("ProjectSettings").join("ProjectVersion.txt"))
        .map(|m| m.is_file())
        .unwrap_or(false);
    if !assets_ok || !settings_ok || !ver_ok {
        return Err(AppError::invalid("工程目录须包含 Assets 和 ProjectSettings/ProjectVersion.txt。"));
    }
    Ok(())
}

fn project_location(raw: &str, data_dir: &Path) -> Result<PathBuf, AppError> {
    let p = Path::new(raw);
    if !p.is_absolute() || raw.contains('\0') {
        return Err(AppError::invalid("请输入 Unity 工程文件夹的完整路径。"));
    }
    let real = clean_realpath(p).map_err(|_| AppError::not_found("工程文件夹已移动或无法访问。"))?;
    let data_real = clean_realpath(data_dir).unwrap_or_else(|_| data_dir.to_path_buf());
    if is_inside(&real, &data_real)
        || PROJECT_ROOTS.iter().any(|r| is_inside(&data_real, &real.join(r)))
    {
        return Err(AppError::invalid("请选择与 AssetVault 数据目录分开的工程。"));
    }
    Ok(real)
}

fn registered_project(state: &AppState, raw_id: &str) -> Result<ProjectTarget, AppError> {
    if !DIGITS_RE.is_match(raw_id) {
        return Err(AppError::invalid("请选择已登记的 Unity 工程。"));
    }
    let id = raw_id
        .parse::<i64>()
        .ok()
        .filter(|n| *n > 0)
        .ok_or_else(|| AppError::invalid("请选择已登记的 Unity 工程。"))?;
    let conn = state.db.conn()?;
    let path_str: Option<String> = conn
        .query_row("SELECT path FROM projects WHERE id = ?1", params![id], |r| r.get(0))
        .optional()
        .map_err(|e| AppError::internal(e.to_string()))?;
    let Some(ps) = path_str else {
        return Err(AppError::not_found("未找到已登记的 Unity 工程。"));
    };
    let path = project_location(&ps, &state.data_dir)?;
    Ok(ProjectTarget { id, path })
}

// ---------- CAS Snapshot Store ----------

struct SnapshotStore {
    base: PathBuf,
    objects: PathBuf,
}

impl SnapshotStore {
    fn new(data_dir: &Path) -> Self {
        let base = data_dir.join("project-snapshots");
        let objects = base.join("objects");
        Self { base, objects }
    }

    fn object_path(&self, hash: &str) -> Result<PathBuf, AppError> {
        if !HASH_RE.is_match(hash) {
            return Err(AppError::invalid("快照内容指纹无效。"));
        }
        Ok(self.objects.join(&hash[..2]).join(hash))
    }

    fn object_gz_path(&self, hash: &str) -> Result<PathBuf, AppError> {
        let p = self.object_path(hash)?;
        Ok(PathBuf::from(format!("{}.gz", p.to_string_lossy())))
    }

    fn project_dir(&self, id: i64) -> Result<PathBuf, AppError> {
        if id <= 0 {
            return Err(AppError::invalid("工程编号无效。"));
        }
        Ok(self.base.join(format!("project-{id}")))
    }

    fn resolve_object(&self, hash: &str, expected_size: u64) -> Result<(PathBuf, bool, u64), AppError> {
        let raw_path = self.object_path(hash)?;
        let gz_path = self.object_gz_path(hash)?;
        if let Ok(st) = std::fs::symlink_metadata(&gz_path) {
            if st.is_file() && !st.file_type().is_symlink() {
                return Ok((gz_path, true, st.len()));
            }
            return Err(AppError::invalid("快照文件缺失或大小不符。"));
        }
        if let Ok(st) = std::fs::symlink_metadata(&raw_path) {
            if st.is_file() && !st.file_type().is_symlink() && st.len() == expected_size {
                return Ok((raw_path, false, st.len()));
            }
        }
        Err(AppError::invalid("快照文件缺失或大小不符。"))
    }

    fn read_object_bytes(&self, hash: &str, expected_size: u64, max_bytes: Option<u64>) -> Result<Vec<u8>, AppError> {
        if let Some(limit) = max_bytes {
            if expected_size > limit {
                return Err(AppError::invalid("快照文件超出允许读取的大小。"));
            }
        }
        let (path, compressed, _) = self.resolve_object(hash, expected_size)?;
        let file = File::open(&path)?;
        let mut data = Vec::with_capacity(expected_size.min(1024 * 1024) as usize);
        if compressed {
            let mut dec = GzDecoder::new(file).take(expected_size.saturating_add(1));
            dec.read_to_end(&mut data)?;
        } else {
            file.take(expected_size.saturating_add(1)).read_to_end(&mut data)?;
        }
        if data.len() as u64 != expected_size {
            return Err(AppError::invalid("快照文件校验失败。"));
        }
        let actual_hash = hex::encode(Sha256::digest(&data));
        if actual_hash != hash {
            return Err(AppError::invalid("快照文件校验失败。"));
        }
        Ok(data)
    }

    fn snapshot_dir(&self, project_id: i64, project_path: &Path, create: bool) -> Result<Option<PathBuf>, AppError> {
        let dir = self.project_dir(project_id)?;
        if !create && !self.base.exists() {
            return Ok(None);
        }
        if create {
            std::fs::create_dir_all(&self.base)?;
        }
        if is_symlink(&self.base) || !self.base.is_dir() {
            return Err(AppError::invalid("快照目录无效或为链接。"));
        }
        if !create && !dir.exists() {
            return Ok(None);
        }
        if create {
            std::fs::create_dir_all(&dir)?;
        }
        if is_symlink(&dir) || !dir.is_dir() {
            return Err(AppError::invalid("快照目录无效或为链接。"));
        }
        let identity_path = dir.join("project-path.json");
        let project_path_str = project_path.to_string_lossy().into_owned();
        if identity_path.exists() {
            let st = std::fs::symlink_metadata(&identity_path)?;
            if !st.is_file() || st.len() > 64 * 1024 {
                return Err(AppError::invalid("快照的工程地址记录无效。"));
            }
            let raw = std::fs::read_to_string(&identity_path)?;
            let id_val: Value = serde_json::from_str(&raw)
                .map_err(|_| AppError::invalid("快照的工程地址记录无效。"))?;
            let saved = id_val.get("path").and_then(|v| v.as_str()).unwrap_or("");
            if !normalize_path(saved).eq_ignore_ascii_case(&normalize_path(&project_path_str)) {
                return Err(AppError::invalid("工程登记路径已变化，快照仍属于原工程。"));
            }
        } else if create {
            let tmp = dir.join(format!(".identity-{}", Uuid::new_v4()));
            let body = json!({ "path": project_path_str }).to_string();
            let _ = std::fs::write(&tmp, body);
            std::fs::rename(&tmp, &identity_path)?;
        } else {
            return Ok(None);
        }
        let snapshots = dir.join("snapshots");
        if !create && !snapshots.exists() {
            return Ok(None);
        }
        if create {
            std::fs::create_dir_all(&snapshots)?;
        }
        if is_symlink(&snapshots) || !snapshots.is_dir() {
            return Err(AppError::invalid("快照目录无效或为链接。"));
        }
        Ok(Some(snapshots))
    }

    fn list(&self, project_id: i64, project_path: &Path) -> Result<Vec<ProjectSnapshotSummary>, AppError> {
        let Some(dir) = self.snapshot_dir(project_id, project_path, false)? else {
            return Ok(Vec::new());
        };
        let mut summaries = Vec::new();
        for entry in std::fs::read_dir(&dir)? {
            let entry = entry?;
            let name = entry.file_name().to_string_lossy().into_owned();
            if !name.ends_with(".json") {
                continue;
            }
            let id = &name[..name.len() - 5];
            if !UUID_RE.is_match(id) {
                continue;
            }
            let path = entry.path();
            if is_symlink(&path) || !path.is_file() {
                continue;
            }
            // Read up to 16 KB header matching TS project-snapshot-store.ts
            let mut f = File::open(&path)?;
            let mut buf = vec![0u8; HEADER_LIMIT];
            let n = f.read(&mut buf)?;
            let header_str = String::from_utf8_lossy(&buf[..n]);
            let first = header_str.split('\n').next().unwrap_or("");
            if !first.starts_with("{\"summary\":") || !first.ends_with(',') {
                continue;
            }
            let wrapped = format!("{}}}", &first[..first.len() - 1]);
            let Ok(v) = serde_json::from_str::<Value>(&wrapped) else {
                continue;
            };
            let Some(summary_val) = v.get("summary") else {
                continue;
            };
            if let Ok(summary) = serde_json::from_value::<ProjectSnapshotSummary>(summary_val.clone()) {
                if summary.id == id {
                    summaries.push(summary);
                }
            }
        }
        summaries.sort_by(|a, b| b.created_at.cmp(&a.created_at));
        Ok(summaries)
    }

    fn read_manifest(&self, dir: &Path, id: &str) -> Result<StoredSnapshot, AppError> {
        if !UUID_RE.is_match(id) {
            return Err(AppError::invalid("快照编号无效。"));
        }
        let path = dir.join(format!("{id}.json"));
        let st = std::fs::symlink_metadata(&path)
            .map_err(|_| AppError::invalid("快照清单不存在或无法读取。"))?;
        if !st.is_file() || st.len() > MANIFEST_LIMIT {
            return Err(AppError::invalid("快照清单不存在或无法读取。"));
        }
        let raw = std::fs::read_to_string(&path)?;
        let val: Value = serde_json::from_str(&raw)
            .map_err(|_| AppError::invalid("快照清单解析失败。"))?;
        let summary: ProjectSnapshotSummary = serde_json::from_value(
            val.get("summary").cloned().unwrap_or(Value::Null),
        )
        .map_err(|_| AppError::invalid("快照摘要无效。"))?;
        let tree: ProjectTree = serde_json::from_value(
            val.get("tree").cloned().unwrap_or(Value::Null),
        )
        .map_err(|_| AppError::invalid("快照文件清单无效。"))?;
        if summary.id != id {
            return Err(AppError::invalid("快照摘要无效。"));
        }
        Ok(StoredSnapshot { summary, tree })
    }

    fn read(&self, project_id: i64, project_path: &Path, id: &str) -> Result<StoredSnapshot, AppError> {
        let Some(dir) = self.snapshot_dir(project_id, project_path, false)? else {
            return Err(AppError::not_found("找不到此工程快照。"));
        };
        self.read_manifest(&dir, id)
    }

    fn stat_cache_path(&self, project_id: i64) -> Option<PathBuf> {
        self.project_dir(project_id)
            .ok()
            .map(|d| d.join(STAT_CACHE_FILE))
    }

    fn load_stat_cache(&self, project_id: Option<i64>) -> HashMap<String, StatCacheEntry> {
        let Some(pid) = project_id else {
            return HashMap::new();
        };
        let Some(path) = self.stat_cache_path(pid) else {
            return HashMap::new();
        };
        let Ok(bytes) = std::fs::read(&path) else {
            return HashMap::new();
        };
        serde_json::from_slice(&bytes).unwrap_or_default()
    }

    fn save_stat_cache(&self, project_id: Option<i64>, cache: &HashMap<String, StatCacheEntry>) {
        let Some(pid) = project_id else {
            return;
        };
        let Some(path) = self.stat_cache_path(pid) else {
            return;
        };
        if let Some(parent) = path.parent() {
            if !parent.is_dir() {
                return;
            }
            let tmp = parent.join(format!(".stat-cache-{}.tmp", Uuid::new_v4()));
            if let Ok(bytes) = serde_json::to_vec(cache) {
                if std::fs::write(&tmp, bytes).is_ok() {
                    if std::fs::rename(&tmp, &path).is_err() {
                        let _ = std::fs::remove_file(&tmp);
                    }
                } else {
                    let _ = std::fs::remove_file(&tmp);
                }
            }
        }
    }

    fn index_existing_objects(&self) -> HashSet<String> {
        let mut set = HashSet::new();
        let Ok(shards) = std::fs::read_dir(&self.objects) else {
            return set;
        };
        for shard in shards.flatten() {
            let sname = shard.file_name();
            let sstr = sname.to_string_lossy();
            if sstr.len() != 2 || !sstr.bytes().all(|b| b.is_ascii_hexdigit()) {
                continue;
            }
            let Ok(entries) = std::fs::read_dir(shard.path()) else {
                continue;
            };
            for ent in entries.flatten() {
                let fname = ent.file_name();
                let fstr = fname.to_string_lossy();
                let hash = fstr.strip_suffix(".gz").unwrap_or(&fstr);
                if hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit()) {
                    set.insert(hash.to_string());
                }
            }
        }
        set
    }

    fn ensure_shard_dir(&self, hash: &str, shard_flags: &[AtomicBool; 256]) -> Result<(), AppError> {
        if let Some(idx) = hex_shard_index(hash) {
            if !shard_flags[idx].load(Ordering::Relaxed) {
                std::fs::create_dir_all(self.objects.join(&hash[..2]))?;
                shard_flags[idx].store(true, Ordering::Relaxed);
            }
        } else {
            std::fs::create_dir_all(self.objects.join(&hash[..2]))?;
        }
        Ok(())
    }

    fn publish_cas_temp(
        &self,
        tmp: &Path,
        target: &Path,
        hash: &str,
        orig_size: u64,
        stored_len: u64,
    ) -> Result<u64, AppError> {
        if target.exists() {
            return Ok(0);
        }
        match std::fs::rename(tmp, target) {
            Ok(()) => Ok(stored_len),
            Err(e) => {
                if target.exists() || self.resolve_object(hash, orig_size).is_ok() {
                    Ok(0)
                } else {
                    Err(e.into())
                }
            }
        }
    }

    fn store_object_fast(
        &self,
        src_path: &Path,
        rel_path: &str,
        size: u64,
        existing_objects: &HashSet<String>,
        claimed_hashes: &Mutex<HashSet<String>>,
        shard_flags: &[AtomicBool; 256],
        io_buf: &mut Vec<u8>,
    ) -> Result<(String, bool, u64), AppError> {
        if size <= IN_MEMORY_FILE_LIMIT {
            io_buf.clear();
            let mut f = File::open(src_path)?;
            if size > 0 {
                io_buf.reserve(size as usize);
                f.read_to_end(io_buf)?;
            }
            let hash = hex::encode(Sha256::digest(&*io_buf));
            if existing_objects.contains(&hash) {
                return Ok((hash, false, 0));
            }
            {
                let mut claimed = claimed_hashes.lock().unwrap_or_else(|e| e.into_inner());
                if !claimed.insert(hash.clone()) {
                    return Ok((hash, false, 0));
                }
            }
            if self.resolve_object(&hash, size).is_ok() {
                return Ok((hash, false, 0));
            }
            self.ensure_shard_dir(&hash, shard_flags)?;

            let try_compress = should_compress(rel_path, size);
            let temp_id = Uuid::new_v4();
            if try_compress {
                let mut enc = GzEncoder::new(Vec::with_capacity((size as usize / 2).max(256)), Compression::fast());
                enc.write_all(io_buf)?;
                let compressed = enc.finish()?;
                if (compressed.len() as f64) < (size as f64) * COMPRESS_RATIO_THRESHOLD {
                    let target = self.object_gz_path(&hash)?;
                    let tmp = self.objects.join(format!(".capture-{temp_id}.gz"));
                    let write_res = (|| -> Result<u64, AppError> {
                        std::fs::write(&tmp, &compressed)?;
                        self.publish_cas_temp(&tmp, &target, &hash, size, compressed.len() as u64)
                    })();
                    if tmp.exists() {
                        let _ = std::fs::remove_file(&tmp);
                    }
                    let sb = write_res?;
                    return Ok((hash, sb > 0, sb));
                }
            }

            let target = self.object_path(&hash)?;
            let tmp = self.objects.join(format!(".capture-{temp_id}"));
            let write_res = (|| -> Result<u64, AppError> {
                std::fs::write(&tmp, &*io_buf)?;
                self.publish_cas_temp(&tmp, &target, &hash, size, size)
            })();
            if tmp.exists() {
                let _ = std::fs::remove_file(&tmp);
            }
            let sb = write_res?;
            return Ok((hash, sb > 0, sb));
        }

        // Large file (> 4 MiB): stream-hash first so already-stored blobs do ZERO disk writes or compression.
        let hash = SnapshotStore::hash_file_with_buf(src_path, io_buf)?;
        if existing_objects.contains(&hash) {
            return Ok((hash, false, 0));
        }
        {
            let mut claimed = claimed_hashes.lock().unwrap_or_else(|e| e.into_inner());
            if !claimed.insert(hash.clone()) {
                return Ok((hash, false, 0));
            }
        }
        if self.resolve_object(&hash, size).is_ok() {
            return Ok((hash, false, 0));
        }
        self.ensure_shard_dir(&hash, shard_flags)?;

        let try_compress = should_compress(rel_path, size);
        let temp_id = Uuid::new_v4();
        let temp_path = self
            .objects
            .join(format!(".capture-{temp_id}{}", if try_compress { ".gz" } else { "" }));
        let raw_fallback_temp = self.objects.join(format!(".capture-{temp_id}-raw"));

        if io_buf.len() < 256 * 1024 {
            io_buf.resize(256 * 1024, 0);
        }
        let res = (|| -> Result<(String, bool, u64), AppError> {
            let mut f = File::open(src_path)?;
            if try_compress {
                let out_file = File::create(&temp_path)?;
                let mut enc = GzEncoder::new(out_file, Compression::fast());
                loop {
                    let n = f.read(io_buf)?;
                    if n == 0 {
                        break;
                    }
                    enc.write_all(&io_buf[..n])?;
                }
                let out_file = enc.finish()?;
                drop(out_file);
                let gz_len = std::fs::metadata(&temp_path)?.len();
                if (gz_len as f64) < (size as f64) * COMPRESS_RATIO_THRESHOLD {
                    let target = self.object_gz_path(&hash)?;
                    let sb = self.publish_cas_temp(&temp_path, &target, &hash, size, gz_len)?;
                    return Ok((hash, sb > 0, sb));
                }
                let target = self.object_path(&hash)?;
                if !target.exists() {
                    std::fs::copy(src_path, &raw_fallback_temp)?;
                    let sb = self.publish_cas_temp(&raw_fallback_temp, &target, &hash, size, size)?;
                    return Ok((hash, sb > 0, sb));
                }
                return Ok((hash, false, 0));
            }

            let mut out_file = File::create(&temp_path)?;
            loop {
                let n = f.read(io_buf)?;
                if n == 0 {
                    break;
                }
                out_file.write_all(&io_buf[..n])?;
            }
            drop(out_file);
            let target = self.object_path(&hash)?;
            let sb = self.publish_cas_temp(&temp_path, &target, &hash, size, size)?;
            Ok((hash, sb > 0, sb))
        })();

        if temp_path.exists() {
            let _ = std::fs::remove_file(&temp_path);
        }
        if raw_fallback_temp.exists() {
            let _ = std::fs::remove_file(&raw_fallback_temp);
        }
        res
    }

    fn hash_file_with_buf(src_path: &Path, io_buf: &mut Vec<u8>) -> Result<String, AppError> {
        if io_buf.len() < 256 * 1024 {
            io_buf.resize(256 * 1024, 0);
        }
        let mut f = File::open(src_path)?;
        let mut hasher = Sha256::new();
        loop {
            let n = f.read(io_buf)?;
            if n == 0 {
                break;
            }
            hasher.update(&io_buf[..n]);
        }
        Ok(hex::encode(hasher.finalize()))
    }

    fn scan(
        &self,
        project_id: Option<i64>,
        project_path: &Path,
        store: bool,
        mut progress: impl FnMut(&str, usize) + Send,
    ) -> Result<(ProjectTree, u64), AppError> {
        if store {
            std::fs::create_dir_all(&self.objects)?;
        }

        struct PendingFile {
            abs_path: PathBuf,
            rel_path: String,
            size: u64,
            mtime: Option<(i64, u32)>,
        }

        let mut dir_entries: Vec<ProjectFileEntry> = Vec::new();
        let mut pending_files: Vec<PendingFile> = Vec::new();

        fn walk_meta(
            path: &Path,
            rel: &str,
            dir_entries: &mut Vec<ProjectFileEntry>,
            pending_files: &mut Vec<PendingFile>,
        ) -> Result<(), AppError> {
            validate_entry_path(rel)?;
            if dir_entries.len() + pending_files.len() >= MAX_ENTRIES {
                return Err(AppError::invalid("此工程的快照条目超过 100 万项。"));
            }
            let st = std::fs::symlink_metadata(path)?;
            if st.file_type().is_symlink() {
                return Err(AppError::invalid(format!("快照只支持普通文件与目录。{rel}")));
            }
            if st.is_dir() {
                dir_entries.push(ProjectFileEntry {
                    path: rel.to_string(),
                    kind: "dir".to_string(),
                    sha256: None,
                    size: 0,
                });
                let mut children: Vec<String> = std::fs::read_dir(path)?
                    .filter_map(|e| e.ok().map(|x| x.file_name().to_string_lossy().into_owned()))
                    .collect();
                children.sort();
                for child in children {
                    let cp = path.join(&child);
                    let crel = format!("{rel}/{child}");
                    walk_meta(&cp, &crel, dir_entries, pending_files)?;
                }
                return Ok(());
            }
            if !st.is_file() {
                return Err(AppError::invalid(format!("快照只支持普通文件与目录。{rel}")));
            }
            pending_files.push(PendingFile {
                abs_path: path.to_path_buf(),
                rel_path: rel.to_string(),
                size: st.len(),
                mtime: metadata_mtime_parts(&st),
            });
            Ok(())
        }

        // Capture racy-mtime cutoff BEFORE walking files so entries touched near/during this scan
        // are never persisted into stat-cache.json (prevents classic racy-git same-size edits).
        let safe_cutoff = current_safe_mtime_cutoff();

        for root in PROJECT_ROOTS {
            let rp = project_path.join(root);
            if !rp.exists() {
                if *root == "Packages" {
                    continue;
                }
                return Err(AppError::invalid(format!("Unity 工程目录缺失或无效。{root}")));
            }
            let st = std::fs::symlink_metadata(&rp)?;
            if !st.is_dir() || st.file_type().is_symlink() {
                return Err(AppError::invalid(format!("Unity 工程目录缺失或无效。{root}")));
            }
            walk_meta(&rp, root, &mut dir_entries, &mut pending_files)?;
        }

        let stat_cache = self.load_stat_cache(project_id);
        let existing_objects = if store {
            self.index_existing_objects()
        } else {
            HashSet::new()
        };
        let claimed_hashes: Mutex<HashSet<String>> = Mutex::new(HashSet::new());
        let shard_flags: [AtomicBool; 256] = std::array::from_fn(|_| AtomicBool::new(false));

        let dir_count = dir_entries.len();
        let file_count = pending_files.len();
        let next_idx = AtomicUsize::new(0);
        let completed_files = AtomicUsize::new(0);
        let total_bytes = AtomicU64::new(0);
        let stored_bytes = AtomicU64::new(0);
        let aborted = AtomicBool::new(false);
        let first_err: Mutex<Option<AppError>> = Mutex::new(None);
        let results: Vec<Mutex<Option<(ProjectFileEntry, Option<StatCacheEntry>)>>> =
            (0..file_count).map(|_| Mutex::new(None)).collect();

        let progress_lock = Mutex::new((&mut progress, Instant::now()));
        let workers = snapshot_worker_count(file_count);

        std::thread::scope(|scope| {
            for _ in 0..workers {
                scope.spawn(|| {
                    let mut io_buf: Vec<u8> = Vec::with_capacity(256 * 1024);
                    loop {
                        if aborted.load(Ordering::Relaxed) {
                            break;
                        }
                        let idx = next_idx.fetch_add(1, Ordering::Relaxed);
                        if idx >= file_count {
                            break;
                        }
                        let pf = &pending_files[idx];
                        let mut reused_hash: Option<String> = None;
                        if let Some((ms, mn)) = pf.mtime {
                            if ms <= safe_cutoff {
                                if let Some(cached) = stat_cache.get(&pf.rel_path) {
                                    if cached.size == pf.size
                                        && cached.mtime_secs == ms
                                        && cached.mtime_nanos == mn
                                        && (!store || existing_objects.contains(&cached.sha256))
                                    {
                                        reused_hash = Some(cached.sha256.clone());
                                    }
                                }
                            }
                        }

                        let hash_res = if let Some(h) = reused_hash {
                            Ok(h)
                        } else if store {
                            self.store_object_fast(
                                &pf.abs_path,
                                &pf.rel_path,
                                pf.size,
                                &existing_objects,
                                &claimed_hashes,
                                &shard_flags,
                                &mut io_buf,
                            )
                            .map(|(h, stored, sb)| {
                                if stored {
                                    stored_bytes.fetch_add(sb, Ordering::Relaxed);
                                }
                                h
                            })
                        } else {
                            SnapshotStore::hash_file_with_buf(&pf.abs_path, &mut io_buf)
                        };

                        match hash_res {
                            Ok(hash) => {
                                total_bytes.fetch_add(pf.size, Ordering::Relaxed);
                                let cache_entry = pf.mtime.and_then(|(ms, mn)| {
                                    if ms <= safe_cutoff {
                                        Some(StatCacheEntry {
                                            size: pf.size,
                                            mtime_secs: ms,
                                            mtime_nanos: mn,
                                            sha256: hash.clone(),
                                        })
                                    } else {
                                        None
                                    }
                                });
                                let entry = ProjectFileEntry {
                                    path: pf.rel_path.clone(),
                                    kind: "file".to_string(),
                                    sha256: Some(hash),
                                    size: pf.size,
                                };
                                *results[idx].lock().unwrap_or_else(|e| e.into_inner()) =
                                    Some((entry, cache_entry));

                                let done = completed_files.fetch_add(1, Ordering::Relaxed) + 1;
                                if done.is_multiple_of(PROGRESS_STEP_BATCH) || done == file_count {
                                    if let Ok(mut pg) = progress_lock.try_lock() {
                                        if done == file_count
                                            || pg.1.elapsed() >= Duration::from_millis(80)
                                        {
                                            (pg.0)("scan", dir_count + done);
                                            pg.1 = Instant::now();
                                        }
                                    }
                                }
                            }
                            Err(e) => {
                                aborted.store(true, Ordering::Relaxed);
                                let mut guard = first_err.lock().unwrap_or_else(|x| x.into_inner());
                                if guard.is_none() {
                                    *guard = Some(e);
                                }
                                break;
                            }
                        }
                    }
                });
            }
        });

        if let Some(err) = first_err.into_inner().unwrap_or_else(|e| e.into_inner()) {
            return Err(err);
        }

        let mut entries = Vec::with_capacity(dir_count + file_count);
        entries.extend(dir_entries);
        let mut next_cache: HashMap<String, StatCacheEntry> = HashMap::with_capacity(file_count);
        for slot in results {
            if let Some((entry, cache_opt)) = slot.into_inner().unwrap_or_else(|e| e.into_inner()) {
                if let Some(ce) = cache_opt {
                    next_cache.insert(entry.path.clone(), ce);
                }
                entries.push(entry);
            }
        }
        progress("scan", entries.len());

        if project_id.is_some() {
            self.save_stat_cache(project_id, &next_cache);
        }

        entries.sort_by(|a, b| a.path.cmp(&b.path));
        let fp = tree_fingerprint(&entries);
        Ok((
            ProjectTree {
                entries,
                fingerprint: fp,
                bytes: total_bytes.load(Ordering::Relaxed),
            },
            stored_bytes.load(Ordering::Relaxed),
        ))
    }

    fn read_manifest_hashes(&self, dir: &Path, id: &str) -> Result<Vec<String>, AppError> {
        if !UUID_RE.is_match(id) {
            return Err(AppError::invalid("快照编号无效。"));
        }
        let path = dir.join(format!("{id}.json"));
        let st = std::fs::symlink_metadata(&path)
            .map_err(|_| AppError::invalid("快照清单不存在或无法读取。"))?;
        if !st.is_file() || st.len() > MANIFEST_LIMIT {
            return Err(AppError::invalid("快照清单不存在或无法读取。"));
        }
        let f = File::open(&path)?;
        let parsed: ManifestHashesOnly = serde_json::from_reader(std::io::BufReader::new(f))
            .map_err(|_| AppError::invalid("快照清单解析失败。"))?;
        Ok(parsed
            .tree
            .entries
            .into_iter()
            .filter_map(|e| e.sha256)
            .collect())
    }

    fn save(
        &self,
        project_id: i64,
        project_path: &Path,
        name: &str,
        note: &str,
        kind: &str,
        progress: impl FnMut(&str, usize) + Send,
        expected_fp: Option<&str>,
    ) -> Result<StoredSnapshot, AppError> {
        let snapshots_dir = self
            .snapshot_dir(project_id, project_path, true)?
            .ok_or_else(|| AppError::internal("无法创建快照目录"))?;
        let (tree, stored_bytes) = self.scan(Some(project_id), project_path, true, progress)?;
        if let Some(exp) = expected_fp {
            if tree.fingerprint != exp {
                return Err(AppError::invalid("工程自预览后已变化，请重新比较。"));
            }
        }
        let id = Uuid::new_v4().to_string();
        let file_count = tree.entries.iter().filter(|e| e.kind == "file").count();
        let summary = ProjectSnapshotSummary {
            id: id.clone(),
            name: name.to_string(),
            note: note.to_string(),
            created_at: now_iso(),
            files: file_count,
            bytes: tree.bytes,
            stored_bytes,
            kind: kind.to_string(),
        };
        let summary_json = serde_json::to_string(&summary).map_err(|e| AppError::internal(e.to_string()))?;
        let tree_json = serde_json::to_string(&tree).map_err(|e| AppError::internal(e.to_string()))?;
        let manifest = format!("{{\"summary\":{summary_json},\n\"tree\":{tree_json}}}\n");
        if manifest.len() as u64 > MANIFEST_LIMIT {
            return Err(AppError::invalid("工程快照清单超过 128 MB。"));
        }
        let tmp = snapshots_dir.join(format!(".{id}.tmp"));
        std::fs::write(&tmp, manifest.as_bytes())?;
        std::fs::rename(&tmp, snapshots_dir.join(format!("{id}.json")))?;
        Ok(StoredSnapshot { summary, tree })
    }

    fn delete_snapshot(
        &self,
        project_id: i64,
        project_path: &Path,
        id: &str,
        mut progress: impl FnMut(&str, usize) + Send,
    ) -> Result<Value, AppError> {
        let Some(dir) = self.snapshot_dir(project_id, project_path, false)? else {
            return Err(AppError::not_found("找不到此工程快照。"));
        };
        let snap = self.read_manifest(&dir, id)?;
        let mut unused: HashMap<String, u64> = HashMap::new();
        for entry in &snap.tree.entries {
            if let Some(ref h) = entry.sha256 {
                unused.insert(h.clone(), entry.size);
            }
        }
        let mut checked = 0usize;
        progress("delete_checking", checked);
        let target_manifest_path = dir.join(format!("{id}.json"));
        if let Ok(base_entries) = std::fs::read_dir(&self.base) {
            for ent in base_entries.flatten() {
                if unused.is_empty() {
                    break;
                }
                let name = ent.file_name().to_string_lossy().into_owned();
                if !name.starts_with("project-") || !DIGITS_RE.is_match(&name["project-".len()..]) {
                    continue;
                }
                let other_dir = ent.path().join("snapshots");
                if !other_dir.is_dir() || is_symlink(&other_dir) {
                    continue;
                }
                if let Ok(files) = std::fs::read_dir(&other_dir) {
                    for fent in files.flatten() {
                        if unused.is_empty() {
                            break;
                        }
                        let fname = fent.file_name().to_string_lossy().into_owned();
                        if !fname.ends_with(".json") {
                            continue;
                        }
                        let oid = &fname[..fname.len() - 5];
                        if !UUID_RE.is_match(oid) {
                            continue;
                        }
                        if other_dir == dir && oid == id {
                            continue;
                        }
                        if let Ok(hashes) = self.read_manifest_hashes(&other_dir, oid) {
                            for h in hashes {
                                unused.remove(&h);
                            }
                        }
                        checked += 1;
                        progress("delete_checking", checked);
                    }
                }
            }
        }
        let _ = std::fs::remove_file(&target_manifest_path);

        let mut reclaimed_bytes = 0u64;
        let mut cleanup_failures = 0usize;
        let mut processed = 0usize;
        progress("delete_reclaiming", processed);
        for (hash, expected_size) in unused {
            let mut removed_any = false;
            if let Ok(gz_path) = self.object_gz_path(&hash) {
                if let Ok(st) = std::fs::symlink_metadata(&gz_path) {
                    if st.is_file() && !st.file_type().is_symlink() {
                        if std::fs::remove_file(&gz_path).is_ok() {
                            reclaimed_bytes += st.len();
                            removed_any = true;
                        } else {
                            cleanup_failures += 1;
                        }
                    }
                }
            }
            if let Ok(raw_path) = self.object_path(&hash) {
                if let Ok(st) = std::fs::symlink_metadata(&raw_path) {
                    if st.is_file() && !st.file_type().is_symlink() && st.len() == expected_size {
                        if std::fs::remove_file(&raw_path).is_ok() {
                            reclaimed_bytes += st.len();
                            removed_any = true;
                        } else {
                            cleanup_failures += 1;
                        }
                    }
                }
            }
            let _ = removed_any;
            processed += 1;
            if processed.is_multiple_of(PROGRESS_STEP_BATCH) {
                progress("delete_reclaiming", processed);
            }
        }

        Ok(json!({
            "snapshot": snap.summary,
            "reclaimedBytes": reclaimed_bytes,
            "cleanupFailures": cleanup_failures,
        }))
    }
}

// ---------- Tree diff ----------

fn comparison_entries(tree: &ProjectTree) -> HashMap<String, &ProjectFileEntry> {
    let mut nonempty_dirs: HashSet<String> = HashSet::new();
    for e in &tree.entries {
        if let Some(pos) = e.path.rfind('/') {
            nonempty_dirs.insert(e.path[..pos].to_string());
        }
    }
    let mut out = HashMap::new();
    for e in &tree.entries {
        if e.kind == "file" {
            out.insert(e.path.clone(), e);
        } else if !nonempty_dirs.contains(&e.path) {
            out.insert(format!("{}/", e.path), e);
        }
    }
    out
}

fn diff_project_trees(from: &ProjectTree, to: &ProjectTree) -> Value {
    let prev = comparison_entries(from);
    let curr = comparison_entries(to);
    let mut added = 0usize;
    let mut modified = 0usize;
    let mut removed = 0usize;
    let mut entries: Vec<(String, Value)> = Vec::new();

    for (path, entry) in &curr {
        match prev.get(path) {
            None => {
                added += 1;
                if entries.len() < DIFF_LIMIT {
                    let mut obj = json!({ "path": path, "kind": "added" });
                    if entry.kind == "file" {
                        obj["afterBytes"] = json!(entry.size);
                    }
                    entries.push((path.clone(), obj));
                }
            }
            Some(old) if old.sha256 != entry.sha256 => {
                modified += 1;
                if entries.len() < DIFF_LIMIT {
                    entries.push((
                        path.clone(),
                        json!({
                            "path": path,
                            "kind": "modified",
                            "beforeBytes": old.size,
                            "afterBytes": entry.size,
                        }),
                    ));
                }
            }
            _ => {}
        }
    }
    for (path, entry) in &prev {
        if curr.contains_key(path) {
            continue;
        }
        removed += 1;
        if entries.len() < DIFF_LIMIT {
            let mut obj = json!({ "path": path, "kind": "removed" });
            if entry.kind == "file" {
                obj["beforeBytes"] = json!(entry.size);
            }
            entries.push((path.clone(), obj));
        }
    }
    let total = added + modified + removed;
    entries.sort_by(|a, b| a.0.cmp(&b.0));
    let truncated = total > entries.len();
    let entry_vals: Vec<Value> = entries.into_iter().map(|x| x.1).collect();
    json!({
        "added": added,
        "modified": modified,
        "removed": removed,
        "total": total,
        "entries": entry_vals,
        "truncated": truncated,
    })
}

// ---------- Restore & recovery ----------

fn has_interrupted_restore(project_path: &Path) -> bool {
    project_path.join(RESTORE_JOURNAL).exists()
}

fn assert_unity_closed(project_path: &Path) -> Result<(), AppError> {
    for rel in [&["Temp", "UnityLockfile"][..], &["UnityLockfile"][..]] {
        let mut p = project_path.to_path_buf();
        for seg in rel {
            p.push(seg);
        }
        if p.exists() {
            return Err(AppError::invalid("Unity 仍占用此工程，请关闭该工程后重试。"));
        }
    }
    Ok(())
}

fn recover_interrupted_restore(project_path: &Path, mut progress: impl FnMut(&str, usize)) -> Result<(), AppError> {
    let jpath = project_path.join(RESTORE_JOURNAL);
    if !jpath.exists() {
        return Ok(());
    }
    assert_unity_closed(project_path)?;
    let raw = std::fs::read_to_string(&jpath)?;
    let mut j: Value = serde_json::from_str(&raw)
        .map_err(|_| AppError::invalid("恢复日志无效，需要人工检查。"))?;
    let staging_name = j
        .get("staging")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    if !staging_name.starts_with(".assetvault-restore-") {
        return Err(AppError::invalid("恢复日志路径越界，需要人工检查。"));
    }
    let staging = project_path.join(&staging_name);
    let phase = j.get("phase").and_then(|v| v.as_str()).unwrap_or("");
    if phase == "prepared" {
        let _ = std::fs::remove_file(&jpath);
        let _ = std::fs::remove_dir_all(&staging);
        return Ok(());
    }
    j["phase"] = Value::String("rolling_back".to_string());
    std::fs::write(&jpath, serde_json::to_vec(&j).unwrap_or_default())?;

    let displaced_dir = staging.join("displaced");
    std::fs::create_dir_all(&displaced_dir)?;
    progress("recovery_rollback", 0);
    if let Some(roots) = j.get("roots").and_then(|v| v.as_array()).cloned() {
        for (idx, state) in roots.iter().enumerate().rev() {
            let root = state.get("root").and_then(|v| v.as_str()).unwrap_or("");
            let had_original = state.get("hadOriginal").and_then(|v| v.as_bool()).unwrap_or(true);
            let original_moved = state.get("originalMoved").and_then(|v| v.as_bool()).unwrap_or(false);
            let live = project_path.join(root);
            let backup = staging.join("old").join(root);
            if backup.exists() {
                if live.exists() {
                    std::fs::rename(&live, displaced_dir.join(root))?;
                }
                std::fs::rename(&backup, &live)?;
            } else if had_original && original_moved && !live.exists() {
                return Err(AppError::invalid(format!(
                    "恢复日志中缺失原目录备份 ({root})，为避免数据丢失已中止自动清理，请人工核对 {staging_name}"
                )));
            }
            progress("recovery_rollback", roots.len() - idx);
        }
    }
    let _ = std::fs::remove_file(&jpath);
    let has_displaced = std::fs::read_dir(&displaced_dir)
        .map(|mut rd| rd.next().is_some())
        .unwrap_or(false);
    if !has_displaced {
        let _ = std::fs::remove_dir_all(&staging);
    }
    progress("recovery_complete", PROJECT_ROOTS.len());
    Ok(())
}

fn restore_snapshot(
    store: &SnapshotStore,
    project_id: i64,
    project_path: &Path,
    snap: &StoredSnapshot,
    expected_fp: &str,
    mut progress: impl FnMut(&str, usize) + Send,
) -> Result<StoredSnapshot, AppError> {
    if has_interrupted_restore(project_path) {
        return Err(AppError::invalid("发现中断的恢复，请先撤销这次恢复。"));
    }
    assert_unity_closed(project_path)?;
    let id = Uuid::new_v4().to_string();
    let staging_name = format!(".assetvault-restore-{id}");
    let staging = project_path.join(&staging_name);
    std::fs::create_dir(&staging)?;

    let jpath = project_path.join(RESTORE_JOURNAL);
    let mut journal_written = false;

    let work = (|| -> Result<StoredSnapshot, AppError> {
        progress("capturing_before_restore", 0);
        let backup = store.save(
            project_id,
            project_path,
            &format!("恢复前 · {}", snap.summary.name),
            "自动保留执行恢复前的工程文件。",
            "before_restore",
            |p, n| progress(p, n),
            Some(expected_fp),
        )?;

        progress("staging", 0);
        let new_root = staging.join("new");
        let old_root = staging.join("old");
        std::fs::create_dir_all(&new_root)?;
        std::fs::create_dir_all(&old_root)?;

        let mut staged_dirs = 0usize;
        let mut file_entries: Vec<&ProjectFileEntry> = Vec::new();
        for entry in &snap.tree.entries {
            if entry.kind == "dir" {
                let mut dst = new_root.clone();
                for seg in entry.path.split('/') {
                    dst.push(seg);
                }
                std::fs::create_dir_all(&dst)?;
                staged_dirs += 1;
            } else if entry.kind == "file" {
                file_entries.push(entry);
            }
        }
        progress("staging", staged_dirs);

        let file_total = file_entries.len();
        let next_idx = AtomicUsize::new(0);
        let staged_files = AtomicUsize::new(0);
        let aborted = AtomicBool::new(false);
        let first_err: Mutex<Option<AppError>> = Mutex::new(None);
        let progress_lock = Mutex::new((&mut progress, Instant::now()));
        let workers = snapshot_worker_count(file_total);

        std::thread::scope(|scope| {
            for _ in 0..workers {
                scope.spawn(|| loop {
                    if aborted.load(Ordering::Relaxed) {
                        break;
                    }
                    let idx = next_idx.fetch_add(1, Ordering::Relaxed);
                    if idx >= file_total {
                        break;
                    }
                    let entry = file_entries[idx];
                    let res = (|| -> Result<(), AppError> {
                        let hash = entry
                            .sha256
                            .as_deref()
                            .ok_or_else(|| AppError::invalid("快照文件元数据无效。"))?;
                        let data = store.read_object_bytes(hash, entry.size, None)?;
                        let mut dst = new_root.clone();
                        for seg in entry.path.split('/') {
                            dst.push(seg);
                        }
                        if let Some(parent) = dst.parent() {
                            if !parent.exists() {
                                std::fs::create_dir_all(parent)?;
                            }
                        }
                        std::fs::write(&dst, data)?;
                        Ok(())
                    })();
                    match res {
                        Ok(()) => {
                            let done = staged_files.fetch_add(1, Ordering::Relaxed) + 1;
                            if done.is_multiple_of(PROGRESS_STEP_BATCH) || done == file_total {
                                if let Ok(mut pg) = progress_lock.try_lock() {
                                    if done == file_total
                                        || pg.1.elapsed() >= Duration::from_millis(80)
                                    {
                                        (pg.0)("staging", staged_dirs + done);
                                        pg.1 = Instant::now();
                                    }
                                }
                            }
                        }
                        Err(e) => {
                            aborted.store(true, Ordering::Relaxed);
                            let mut guard = first_err.lock().unwrap_or_else(|x| x.into_inner());
                            if guard.is_none() {
                                *guard = Some(e);
                            }
                            break;
                        }
                    }
                });
            }
        });
        if let Some(err) = first_err.into_inner().unwrap_or_else(|e| e.into_inner()) {
            return Err(err);
        }
        progress("staging", staged_dirs + file_total);

        let roots_state: Vec<Value> = PROJECT_ROOTS
            .iter()
            .map(|r| {
                let had_original = snap.tree.entries.iter().any(|e| e.path == *r) || project_path.join(r).exists();
                json!({
                    "root": r,
                    "hadOriginal": project_path.join(r).exists(),
                    "originalMoved": false,
                    "replacementMoved": false,
                    "rollback": "pending",
                    "_unused": had_original,
                })
            })
            .collect();
        let mut journal = json!({
            "version": 1,
            "id": id,
            "staging": staging_name,
            "phase": "prepared",
            "ownerPid": std::process::id(),
            "roots": roots_state,
        });
        std::fs::write(&jpath, serde_json::to_vec(&journal).unwrap_or_default())?;
        journal_written = true;

        assert_unity_closed(project_path)?;
        let (final_check, _) = store.scan(None, project_path, false, |_, _| {})?;
        if final_check.fingerprint != expected_fp {
            return Err(AppError::invalid("工程自预览后已变化，请重新比较。"));
        }

        journal["phase"] = Value::String("pending".to_string());
        std::fs::write(&jpath, serde_json::to_vec(&journal).unwrap_or_default())?;
        progress("swapping", 0);

        for (i, root) in PROJECT_ROOTS.iter().enumerate() {
            assert_unity_closed(project_path)?;
            let live = project_path.join(root);
            let backup_dir = old_root.join(root);
            let replacement = new_root.join(root);
            if live.exists() {
                std::fs::rename(&live, &backup_dir)?;
                journal["roots"][i]["originalMoved"] = Value::Bool(true);
                std::fs::write(&jpath, serde_json::to_vec(&journal).unwrap_or_default())?;
            }
            if replacement.exists() {
                std::fs::rename(&replacement, &live)?;
                journal["roots"][i]["replacementMoved"] = Value::Bool(true);
                std::fs::write(&jpath, serde_json::to_vec(&journal).unwrap_or_default())?;
            }
            progress("swapping", i + 1);
        }

        progress("verifying", 0);
        let (installed, _) = store.scan(None, project_path, false, |_, _| {})?;
        if installed.fingerprint != snap.tree.fingerprint {
            return Err(AppError::invalid("恢复后的工程校验失败。"));
        }
        let _ = std::fs::remove_file(&jpath);
        let _ = std::fs::remove_dir_all(&staging);
        progress("complete", PROJECT_ROOTS.len());
        Ok(backup)
    })();

    if work.is_err() {
        if journal_written && jpath.exists() {
            let _ = recover_interrupted_restore(project_path, |_, _| {});
        } else {
            let _ = std::fs::remove_dir_all(&staging);
        }
    }
    work
}

// ---------- Compact hunk-only line diff ----------

#[derive(Clone, Copy, PartialEq, Eq)]
enum DiffOp {
    Eq,
    Del,
    Add,
}

#[derive(Clone)]
struct RawDiffLine {
    kind: &'static str, // "ctx" | "add" | "del"
    text: String,
    old_line: Option<usize>,
    new_line: Option<usize>,
}

fn split_diff_lines(text: Option<&str>) -> Vec<&str> {
    let Some(s) = text else { return Vec::new() };
    if s.is_empty() {
        return Vec::new();
    }
    let mut lines: Vec<&str> = s.split('\n').map(|l| l.strip_suffix('\r').unwrap_or(l)).collect();
    if lines.len() > 1 && lines.last() == Some(&"") {
        lines.pop();
    }
    lines
}

fn myers_diff_ops(a: &[&str], b: &[&str]) -> Option<Vec<DiffOp>> {
    let n = a.len();
    let m = b.len();
    if n == 0 {
        return Some(vec![DiffOp::Add; m]);
    }
    if m == 0 {
        return Some(vec![DiffOp::Del; n]);
    }
    let max_d = (n + m).min(MAX_MYERS_D);
    let offset = max_d as isize;
    let mut v = vec![0usize; 2 * max_d + 1];
    // Store only the active slice [-d..=d] per step d so large files with few edits use tiny memory.
    let mut trace: Vec<Vec<usize>> = Vec::new();

    for d in 0..=max_d {
        let di = d as isize;
        trace.push(v[(offset - di) as usize..=(offset + di) as usize].to_vec());
        let mut k = -di;
        while k <= di {
            let ki = (offset + k) as usize;
            let mut x = if k == -di || (k != di && v[ki - 1] < v[ki + 1]) {
                v[ki + 1]
            } else {
                v[ki - 1] + 1
            };
            let mut y = (x as isize - k) as usize;
            while x < n && y < m && a[x] == b[y] {
                x += 1;
                y += 1;
            }
            v[ki] = x;
            if x >= n && y >= m {
                let mut ops = Vec::with_capacity(n + m);
                let mut cx = n;
                let mut cy = m;
                for step in (1..=d).rev() {
                    let prev = &trace[step];
                    let si = step as isize;
                    let ck = cx as isize - cy as isize;
                    let prev_k = if ck == -si
                        || (ck != si
                            && prev[(ck - 1 + si) as usize] < prev[(ck + 1 + si) as usize])
                    {
                        ck + 1
                    } else {
                        ck - 1
                    };
                    let prev_x = prev[(prev_k + si) as usize];
                    let prev_y = (prev_x as isize - prev_k) as usize;
                    while cx > prev_x && cy > prev_y {
                        ops.push(DiffOp::Eq);
                        cx -= 1;
                        cy -= 1;
                    }
                    if cx == prev_x {
                        ops.push(DiffOp::Add);
                        cy -= 1;
                    } else {
                        ops.push(DiffOp::Del);
                        cx -= 1;
                    }
                }
                while cx > 0 && cy > 0 {
                    ops.push(DiffOp::Eq);
                    cx -= 1;
                    cy -= 1;
                }
                ops.reverse();
                return Some(ops);
            }
            k += 2;
        }
    }
    None
}

fn compute_compact_diff_json(before: Option<&str>, after: Option<&str>, context: usize) -> Value {
    let a = split_diff_lines(before);
    let b = split_diff_lines(after);
    let total_old = a.len();
    let total_new = b.len();

    let mut head = 0usize;
    let max_head = total_old.min(total_new);
    while head < max_head && a[head] == b[head] {
        head += 1;
    }

    let mut tail = 0usize;
    let max_tail = (total_old - head).min(total_new - head);
    while tail < max_tail && a[total_old - 1 - tail] == b[total_new - 1 - tail] {
        tail += 1;
    }

    let mid_a = &a[head..total_old - tail];
    let mid_b = &b[head..total_new - tail];

    if mid_a.is_empty() && mid_b.is_empty() {
        return json!({
            "hunks": [],
            "added": 0,
            "removed": 0,
            "unchanged": total_old,
            "totalOldLines": total_old,
            "totalNewLines": total_new,
            "truncatedDiff": false,
            "truncatedHunks": false,
        });
    }

    // Build only the window around the changed middle section: up to `context` lines before head
    // and up to `context` lines after tail, avoiding allocating unchanged head/tail lines.
    let head_keep = head.min(context);
    let tail_keep = tail.min(context);
    let head_start = head - head_keep;

    let mut window: Vec<RawDiffLine> = Vec::with_capacity(head_keep + mid_a.len() + mid_b.len() + tail_keep);
    let mut old_no = head_start + 1;
    let mut new_no = head_start + 1;
    for &line in &a[head_start..head] {
        window.push(RawDiffLine {
            kind: "ctx",
            text: line.to_string(),
            old_line: Some(old_no),
            new_line: Some(new_no),
        });
        old_no += 1;
        new_no += 1;
    }

    let mut added = 0usize;
    let mut removed = 0usize;
    let mut unchanged = head + tail;
    let mut truncated_diff = false;

    if let Some(ops) = myers_diff_ops(mid_a, mid_b) {
        let mut ai = 0usize;
        let mut bi = 0usize;
        for op in ops {
            match op {
                DiffOp::Eq => {
                    window.push(RawDiffLine {
                        kind: "ctx",
                        text: mid_a[ai].to_string(),
                        old_line: Some(old_no),
                        new_line: Some(new_no),
                    });
                    ai += 1;
                    bi += 1;
                    old_no += 1;
                    new_no += 1;
                    unchanged += 1;
                }
                DiffOp::Del => {
                    window.push(RawDiffLine {
                        kind: "del",
                        text: mid_a[ai].to_string(),
                        old_line: Some(old_no),
                        new_line: None,
                    });
                    ai += 1;
                    old_no += 1;
                    removed += 1;
                }
                DiffOp::Add => {
                    window.push(RawDiffLine {
                        kind: "add",
                        text: mid_b[bi].to_string(),
                        old_line: None,
                        new_line: Some(new_no),
                    });
                    bi += 1;
                    new_no += 1;
                    added += 1;
                }
            }
        }
    } else {
        truncated_diff = true;
        for &line in mid_a {
            window.push(RawDiffLine {
                kind: "del",
                text: line.to_string(),
                old_line: Some(old_no),
                new_line: None,
            });
            old_no += 1;
            removed += 1;
        }
        for &line in mid_b {
            window.push(RawDiffLine {
                kind: "add",
                text: line.to_string(),
                old_line: None,
                new_line: Some(new_no),
            });
            new_no += 1;
            added += 1;
        }
    }

    let tail_start = total_old - tail;
    for &line in &a[tail_start..tail_start + tail_keep] {
        window.push(RawDiffLine {
            kind: "ctx",
            text: line.to_string(),
            old_line: Some(old_no),
            new_line: Some(new_no),
        });
        old_no += 1;
        new_no += 1;
    }

    // Group changed indices in `window` into compact context hunks.
    let mut ranges: Vec<(usize, usize)> = Vec::new();
    for (idx, line) in window.iter().enumerate() {
        if line.kind == "ctx" {
            continue;
        }
        let s = idx.saturating_sub(context);
        let e = (idx + context).min(window.len() - 1);
        if let Some(last) = ranges.last_mut() {
            if s <= last.1 + 1 {
                last.1 = last.1.max(e);
                continue;
            }
        }
        ranges.push((s, e));
    }

    let mut hunks_json: Vec<Value> = Vec::new();
    let mut truncated_hunks = false;
    let mut emitted_lines = 0usize;
    let mut prev_end_global: Option<usize> = None;

    for (start, end) in ranges {
        if hunks_json.len() >= MAX_OUTPUT_HUNKS || emitted_lines >= MAX_OUTPUT_LINES {
            truncated_hunks = true;
            break;
        }
        let max_take = MAX_OUTPUT_LINES.saturating_sub(emitted_lines);
        let slice_len = (end - start + 1).min(max_take);
        if slice_len < (end - start + 1) {
            truncated_hunks = true;
        }
        let slice = &window[start..start + slice_len];
        let old_start = slice.iter().find_map(|l| l.old_line).unwrap_or(0);
        let old_count = slice.iter().filter(|l| l.old_line.is_some()).count();
        let new_start = slice.iter().find_map(|l| l.new_line).unwrap_or(0);
        let new_count = slice.iter().filter(|l| l.new_line.is_some()).count();
        let global_start = head_start + start;
        let skipped_before = match prev_end_global {
            Some(pe) => global_start.saturating_sub(pe + 1),
            None => global_start,
        };
        prev_end_global = Some(head_start + start + slice_len - 1);
        emitted_lines += slice_len;

        let lines_val: Vec<Value> = slice
            .iter()
            .map(|l| {
                json!({
                    "kind": l.kind,
                    "text": l.text,
                    "oldLine": l.old_line,
                    "newLine": l.new_line,
                })
            })
            .collect();

        hunks_json.push(json!({
            "header": format!("@@ -{old_start},{old_count} +{new_start},{new_count} @@"),
            "oldStart": old_start,
            "oldCount": old_count,
            "newStart": new_start,
            "newCount": new_count,
            "skippedBefore": skipped_before,
            "lines": lines_val,
        }));
    }

    json!({
        "hunks": hunks_json,
        "added": added,
        "removed": removed,
        "unchanged": unchanged,
        "totalOldLines": total_old,
        "totalNewLines": total_new,
        "truncatedDiff": truncated_diff,
        "truncatedHunks": truncated_hunks,
    })
}

// ---------- File preview ----------

fn read_preview_version(
    store: &SnapshotStore,
    project_path: &Path,
    rel_path: &str,
    entry: Option<&ProjectFileEntry>,
    live: bool,
) -> Result<Option<String>, AppError> {
    let Some(entry) = entry else { return Ok(None) };
    if entry.kind != "file" {
        return Ok(None);
    }
    let hash = entry.sha256.as_deref().ok_or_else(|| AppError::invalid("文件校验信息缺失。"))?;
    let data = if live {
        let mut target = project_path.to_path_buf();
        for seg in rel_path.split('/') {
            target.push(seg);
        }
        let st = std::fs::symlink_metadata(&target)
            .map_err(|_| AppError::invalid("文件已变化或无法读取，请重新比较。"))?;
        if !st.is_file() || st.len() != entry.size {
            return Err(AppError::invalid("文件大小已变化，请重新比较。"));
        }
        let bytes = std::fs::read(&target)?;
        if hex::encode(Sha256::digest(&bytes)) != hash {
            return Err(AppError::invalid("文件内容已变化或校验失败，请重新比较。"));
        }
        bytes
    } else {
        store.read_object_bytes(hash, entry.size, Some(MAX_TEXT_BYTES))?
    };
    let text = String::from_utf8(data)
        .map_err(|_| AppError::invalid("此文件没有可预览的 UTF-8 文本。"))?;
    if text.contains('\0') {
        return Err(AppError::invalid("此文件没有可预览的 UTF-8 文本。"));
    }
    Ok(Some(text))
}

// ---------- Routes ----------

async fn register_project(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    guard_local(&headers, &Method::POST)?;
    let raw = body
        .get("path")
        .and_then(|v| v.as_str())
        .map(|s| s.trim())
        .ok_or_else(|| AppError::invalid("请输入 Unity 工程路径。"))?;
    let real = project_location(raw, &state.data_dir)?;
    need_unity_project(&real)?;
    let path_str = real.to_string_lossy().into_owned();
    let pn = normalize_path(&path_str);
    let name = real
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(&path_str)
        .to_string();
    let conn = state.db.conn()?;
    let existing: Option<i64> = conn
        .query_row("SELECT id FROM projects WHERE path_norm = ?1", params![pn], |r| r.get(0))
        .optional()?;
    let id = match existing {
        Some(eid) => eid,
        None => {
            conn.execute(
                "INSERT INTO projects(name, path, path_norm, created_at) VALUES (?1, ?2, ?3, ?4)",
                params![name, path_str, pn, now_iso()],
            )?;
            conn.last_insert_rowid()
        }
    };
    // Ensure project-path.json is initialized compatibly
    let store = SnapshotStore::new(&state.data_dir);
    let _ = store.snapshot_dir(id, &real, true);
    Ok(Json(json!({ "id": id })))
}

/// Synchronous-awaitable helper invoked by the AI Modding Agent right before its first Unity write
/// in a turn so the user always has a Time Machine restore point.
pub async fn create_ai_prewrite_snapshot(
    state: &AppState,
    raw_project_path: &str,
    name: &str,
    note: &str,
) -> Result<Value, String> {
    let trimmed = raw_project_path.trim();
    if trimmed.is_empty() {
        return Err("未提供 Unity 工程路径".to_string());
    }
    let real = project_location(trimmed, &state.data_dir).map_err(|e| e.message)?;
    need_unity_project(&real).map_err(|e| e.message)?;
    if has_interrupted_restore(&real) {
        return Err("检测到未完成的快照恢复，跳过自动快照".to_string());
    }
    let path_str = real.to_string_lossy().into_owned();
    let pn = normalize_path(&path_str);
    let proj_name = real
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(&path_str)
        .to_string();

    let project_id = {
        let conn = state.db.conn().map_err(|e| e.to_string())?;
        let existing: Option<i64> = conn
            .query_row("SELECT id FROM projects WHERE path_norm = ?1", params![pn], |r| r.get(0))
            .optional()
            .map_err(|e| e.to_string())?;
        match existing {
            Some(eid) => eid,
            None => {
                conn.execute(
                    "INSERT INTO projects(name, path, path_norm, created_at) VALUES (?1, ?2, ?3, ?4)",
                    params![proj_name, path_str, pn, now_iso()],
                )
                .map_err(|e| e.to_string())?;
                conn.last_insert_rowid()
            }
        }
    };

    struct ActiveJobGuard(String);
    impl Drop for ActiveJobGuard {
        fn drop(&mut self) {
            let mut rt = RUNTIME.lock().unwrap_or_else(|e| e.into_inner());
            if rt.active_job_id.as_deref() == Some(self.0.as_str()) {
                rt.active_job_id = None;
            }
        }
    }

    let guard_id = format!("ai-snap-{}", Uuid::new_v4());
    {
        let mut rt = RUNTIME.lock().unwrap_or_else(|e| e.into_inner());
        if rt.active_job_id.is_some() {
            return Err("时间机器已有其他快照任务正在运行，已跳过自动快照".to_string());
        }
        rt.active_job_id = Some(guard_id.clone());
    }
    let _active_guard = ActiveJobGuard(guard_id);

    let data_dir = state.data_dir.clone();
    let snap_name = name.to_string();
    let snap_note = note.to_string();
    let res = tokio::task::spawn_blocking(move || {
        let store = SnapshotStore::new(&data_dir);
        store.save(
            project_id,
            &real,
            &snap_name,
            &snap_note,
            "ai_auto",
            |_, _| {},
            None,
        )
    })
    .await;
    drop(_active_guard);

    match res {
        Ok(Ok(stored)) => Ok(json!({
            "id": stored.summary.id,
            "name": stored.summary.name,
            "projectId": project_id,
            "files": stored.summary.files,
            "storedBytes": stored.summary.stored_bytes,
            "createdAt": stored.summary.created_at,
        })),
        Ok(Err(e)) => Err(e.message),
        Err(e) => Err(format!("快照线程异常：{e}")),
    }
}

async fn get_timeline(
    State(state): State<AppState>,
    headers: HeaderMap,
    AxumPath(id_raw): AxumPath<String>,
) -> ApiResult<Response> {
    guard_local(&headers, &Method::GET)?;
    let project = registered_project(&state, &id_raw)?;
    let active_job = {
        let rt = RUNTIME.lock().unwrap_or_else(|e| e.into_inner());
        rt.active_job_id
            .as_ref()
            .and_then(|jid| rt.jobs.get(jid))
            .filter(|rec| rec.project_id == project.id)
            .map(|rec| rec.job.clone())
    };
    let recovery_required = active_job.is_none() && has_interrupted_restore(&project.path);
    let store = SnapshotStore::new(&state.data_dir);
    let snapshots = store.list(project.id, &project.path)?;
    let mut body = json!({
        "snapshots": snapshots,
        "recoveryRequired": recovery_required,
    });
    if let Some(aj) = active_job {
        body["activeJob"] = aj;
    }
    Ok((
        StatusCode::OK,
        [(header::CACHE_CONTROL, "no-store")],
        Json(body),
    )
        .into_response())
}

async fn get_job(
    headers: HeaderMap,
    AxumPath((id_raw, job_id)): AxumPath<(String, String)>,
) -> ApiResult<Response> {
    guard_local(&headers, &Method::GET)?;
    let job = {
        let rt = RUNTIME.lock().unwrap_or_else(|e| e.into_inner());
        rt.jobs
            .get(&job_id)
            .filter(|rec| rec.project_id.to_string() == id_raw)
            .map(|rec| rec.job.clone())
    }
    .ok_or_else(|| AppError::not_found("这项快照任务已结束或服务已重启，请刷新历史。"))?;
    Ok((
        StatusCode::OK,
        [(header::CACHE_CONTROL, "no-store")],
        Json(job),
    )
        .into_response())
}

async fn get_job_file(
    State(state): State<AppState>,
    headers: HeaderMap,
    AxumPath((id_raw, job_id)): AxumPath<(String, String)>,
    Query(q): Query<HashMap<String, String>>,
) -> ApiResult<Response> {
    guard_local(&headers, &Method::GET)?;
    let path = q
        .get("path")
        .cloned()
        .ok_or_else(|| AppError::not_found("请先比较工程快照。"))?;
    let (project_path, from_live, to_live, pair) = {
        let rt = RUNTIME.lock().unwrap_or_else(|e| e.into_inner());
        let rec = rt
            .jobs
            .get(&job_id)
            .filter(|r| r.project_id.to_string() == id_raw && r.job.get("state").and_then(|v| v.as_str()) == Some("done"))
            .ok_or_else(|| AppError::not_found("请先比较工程快照。"))?;
        let preview = rec
            .preview
            .as_ref()
            .ok_or_else(|| AppError::not_found("请先比较工程快照。"))?;
        let pair = preview
            .files
            .get(&path)
            .cloned()
            .ok_or_else(|| AppError::not_found("这条比较记录没有该文件的文本预览。"))?;
        (rec.project_path.clone(), preview.from_live, preview.to_live, pair)
    };
    validate_entry_path(&path)?;
    let data_dir = state.data_dir.clone();
    let preview_val = tokio::task::spawn_blocking(move || -> Value {
        if pair.before.as_ref().map(|e| e.size > MAX_TEXT_BYTES).unwrap_or(false)
            || pair.after.as_ref().map(|e| e.size > MAX_TEXT_BYTES).unwrap_or(false)
        {
            return json!({
                "path": path,
                "before": null,
                "after": null,
                "unavailable": "单个版本超过 32 MB，仅显示文件变化。",
            });
        }
        let store = SnapshotStore::new(&data_dir);
        let before = read_preview_version(&store, &project_path, &path, pair.before.as_ref(), from_live);
        let after = read_preview_version(&store, &project_path, &path, pair.after.as_ref(), to_live);
        match (before, after) {
            (Ok(b), Ok(a)) => {
                let diff = compute_compact_diff_json(b.as_deref(), a.as_deref(), DIFF_CONTEXT_LINES);
                json!({
                    "path": path,
                    "before": null,
                    "after": null,
                    "hasBefore": b.is_some(),
                    "hasAfter": a.is_some(),
                    "diff": diff,
                })
            }
            (Err(e), _) | (_, Err(e)) => json!({
                "path": path,
                "before": null,
                "after": null,
                "unavailable": e.message,
            }),
        }
    })
    .await
    .map_err(|e| AppError::internal(e.to_string()))?;

    Ok((
        StatusCode::OK,
        [(header::CACHE_CONTROL, "no-store")],
        Json(preview_val),
    )
        .into_response())
}

#[derive(Debug)]
enum Operation {
    Capture { name: String, note: String },
    Compare { from: String, to: String },
    Restore { snapshot_id: String, token: String },
    Delete { snapshot_id: String },
    Recover,
}

impl Operation {
    fn kind(&self) -> &'static str {
        match self {
            Self::Capture { .. } => "capture",
            Self::Compare { .. } => "compare",
            Self::Restore { .. } => "restore",
            Self::Delete { .. } => "delete",
            Self::Recover => "recover",
        }
    }
}

fn parse_operation(body: &Value) -> Result<Operation, AppError> {
    let op_type = body.get("type").and_then(|v| v.as_str()).unwrap_or("");
    match op_type {
        "capture" => {
            let name = body
                .get("name")
                .and_then(|v| v.as_str())
                .map(|s| s.trim())
                .unwrap_or("");
            if name.is_empty() || name.chars().count() > 80 {
                return Err(AppError::invalid("请检查快照名称、备注或对比目标。"));
            }
            let note = match body.get("note") {
                None | Some(Value::Null) => String::new(),
                Some(Value::String(s)) if s.chars().count() <= 1000 => s.trim().to_string(),
                _ => return Err(AppError::invalid("请检查快照名称、备注或对比目标。")),
            };
            Ok(Operation::Capture {
                name: name.to_string(),
                note,
            })
        }
        "compare" => {
            let from = body.get("from").and_then(|v| v.as_str()).unwrap_or("");
            let to = body.get("to").and_then(|v| v.as_str()).unwrap_or("");
            let ok_from = from == "current" || UUID_RE.is_match(from);
            let ok_to = to == "current" || UUID_RE.is_match(to);
            if !ok_from || !ok_to || from == to {
                return Err(AppError::invalid("请检查快照名称、备注或对比目标。"));
            }
            Ok(Operation::Compare {
                from: from.to_string(),
                to: to.to_string(),
            })
        }
        "restore" => {
            let sid = body.get("snapshotId").and_then(|v| v.as_str()).unwrap_or("");
            let tok = body.get("token").and_then(|v| v.as_str()).unwrap_or("");
            if !UUID_RE.is_match(sid) || !UUID_RE.is_match(tok) {
                return Err(AppError::invalid("请检查快照名称、备注或对比目标。"));
            }
            Ok(Operation::Restore {
                snapshot_id: sid.to_string(),
                token: tok.to_string(),
            })
        }
        "delete" => {
            let sid = body.get("snapshotId").and_then(|v| v.as_str()).unwrap_or("");
            let confirmed = body.get("confirmed").and_then(|v| v.as_bool()) == Some(true);
            if !UUID_RE.is_match(sid) || !confirmed {
                return Err(AppError::invalid("请检查快照名称、备注或对比目标。"));
            }
            Ok(Operation::Delete {
                snapshot_id: sid.to_string(),
            })
        }
        "recover" => Ok(Operation::Recover),
        _ => Err(AppError::invalid("请检查快照名称、备注或对比目标。")),
    }
}

async fn start_job(
    State(state): State<AppState>,
    headers: HeaderMap,
    AxumPath(id_raw): AxumPath<String>,
    Json(body): Json<Value>,
) -> ApiResult<Response> {
    guard_local(&headers, &Method::POST)?;
    let op = parse_operation(&body)?;
    let project = registered_project(&state, &id_raw)?;
    let recovering = has_interrupted_restore(&project.path);

    match op {
        Operation::Recover => {
            if !recovering {
                return Err(ApiError(AppError::conflict("当前没有中断的恢复。")));
            }
        }
        Operation::Delete { .. } => {
            if recovering {
                return Err(ApiError(AppError::conflict("发现中断的恢复，请先撤销这次恢复。")));
            }
        }
        _ => {
            if recovering {
                return Err(ApiError(AppError::conflict("发现中断的恢复，请先撤销这次恢复。")));
            }
            need_unity_project(&project.path)?;
        }
    }

    let job_id = Uuid::new_v4().to_string();
    let job_val = json!({
        "id": job_id,
        "operation": op.kind(),
        "state": "queued",
    });

    let grant = {
        let mut rt = RUNTIME.lock().unwrap_or_else(|e| e.into_inner());
        if rt.active_job_id.is_some() {
            return Err(ApiError(
                AppError::conflict("已有工程快照任务在运行，请等它完成。")
                    .with_details(json!({ "code": "DATA_DIR_BUSY" })),
            ));
        }
        let g = if let Operation::Restore { ref snapshot_id, ref token } = op {
            let now = Instant::now();
            rt.grants.retain(|_, v| v.expires_at > now);
            let found = rt.grants.remove(token);
            let Some(grant) = found else {
                return Err(ApiError(
                    AppError::conflict("请重新预览恢复差异后再确认。")
                        .with_details(json!({ "code": "CONFIRMATION_REQUIRED" })),
                ));
            };
            if grant.snapshot_id != *snapshot_id
                || grant.project.id != project.id
                || grant.project.path != project.path
                || grant.expires_at <= now
            {
                return Err(ApiError(
                    AppError::conflict("请重新预览恢复差异后再确认。")
                        .with_details(json!({ "code": "CONFIRMATION_REQUIRED" })),
                ));
            }
            Some(grant)
        } else {
            None
        };

        rt.active_job_id = Some(job_id.clone());
        rt.jobs.insert(
            job_id.clone(),
            JobRecord {
                project_id: project.id,
                project_path: project.path.clone(),
                job: job_val.clone(),
                preview: None,
            },
        );
        rt.job_order.push(job_id.clone());
        while rt.job_order.len() > 60 {
            let old_id = rt.job_order.remove(0);
            rt.jobs.remove(&old_id);
        }
        g
    };

    {
        let mut tj = state.timeline_jobs.lock().unwrap_or_else(|e| e.into_inner());
        tj.insert(job_id.clone(), job_val.clone());
    }

    let state_bg = state.clone();
    let job_id_bg = job_id.clone();
    tokio::task::spawn_blocking(move || {
        let update_state = |state_str: &str, phase: Option<&str>, processed: Option<usize>| {
            let mut rt = RUNTIME.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(rec) = rt.jobs.get_mut(&job_id_bg) {
                rec.job["state"] = Value::String(state_str.to_string());
                if let Some(p) = phase {
                    rec.job["phase"] = Value::String(p.to_string());
                }
                if let Some(n) = processed {
                    rec.job["processed"] = Value::from(n as u64);
                }
                let snap = rec.job.clone();
                if let Ok(mut tj) = state_bg.timeline_jobs.lock() {
                    tj.insert(job_id_bg.clone(), snap);
                }
            }
        };

        update_state("running", None, None);
        let store = SnapshotStore::new(&state_bg.data_dir);
        let progress = |phase: &str, processed: usize| {
            update_state("running", Some(phase), Some(processed));
        };

        let outcome: Result<(Value, Option<PreviewRecord>), AppError> = match op {
            Operation::Capture { name, note } => store
                .save(project.id, &project.path, &name, &note, "manual", progress, None)
                .map(|snap| (json!({ "snapshot": snap.summary }), None)),
            Operation::Compare { from, to } => (|| {
                let load_tree = |id: &str| -> Result<ProjectTree, AppError> {
                    if id == "current" {
                        store.scan(Some(project.id), &project.path, false, progress).map(|(t, _)| t)
                    } else {
                        store.read(project.id, &project.path, id).map(|s| s.tree)
                    }
                };
                let from_tree = load_tree(&from)?;
                let to_tree = load_tree(&to)?;
                let mut diff = diff_project_trees(&from_tree, &to_tree);
                let paths: HashSet<String> = diff
                    .get("entries")
                    .and_then(|v| v.as_array())
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|e| e.get("path").and_then(|v| v.as_str()))
                            .filter(|p| can_preview_file(p))
                            .map(|s| s.to_string())
                            .collect()
                    })
                    .unwrap_or_default();
                let mut files: HashMap<String, PreviewFilePair> = HashMap::new();
                for e in &from_tree.entries {
                    if e.kind == "file" && paths.contains(&e.path) {
                        files.insert(
                            e.path.clone(),
                            PreviewFilePair {
                                before: Some(e.clone()),
                                after: None,
                            },
                        );
                    }
                }
                for e in &to_tree.entries {
                    if e.kind == "file" && paths.contains(&e.path) {
                        let entry = files.entry(e.path.clone()).or_insert(PreviewFilePair {
                            before: None,
                            after: None,
                        });
                        entry.after = Some(e.clone());
                    }
                }
                let preview = PreviewRecord {
                    from_live: from == "current",
                    to_live: to == "current",
                    files,
                };
                if to == "current" && from_tree.fingerprint != to_tree.fingerprint {
                    let token = Uuid::new_v4().to_string();
                    let mut rt = RUNTIME.lock().unwrap_or_else(|e| e.into_inner());
                    let now = Instant::now();
                    rt.grants.retain(|_, v| v.expires_at > now);
                    rt.grants.insert(
                        token.clone(),
                        PreviewGrant {
                            project: project.clone(),
                            snapshot_id: from.clone(),
                            snapshot_fingerprint: from_tree.fingerprint.clone(),
                            fingerprint: to_tree.fingerprint.clone(),
                            expires_at: now + Duration::from_secs(CONFIRM_TTL_SECS),
                        },
                    );
                    rt.grant_order.push(token.clone());
                    while rt.grant_order.len() > 50 {
                        let old = rt.grant_order.remove(0);
                        rt.grants.remove(&old);
                    }
                    diff["token"] = Value::String(token);
                }
                Ok((json!({ "diff": diff }), Some(preview)))
            })(),
            Operation::Restore { snapshot_id, .. } => (|| {
                let g = grant.ok_or_else(|| AppError::conflict("请重新预览恢复差异后再确认。"))?;
                let snap = store.read(project.id, &project.path, &snapshot_id)?;
                if snap.tree.fingerprint != g.snapshot_fingerprint {
                    return Err(AppError::conflict("快照已变化，请重新预览。"));
                }
                let backup = restore_snapshot(&store, project.id, &project.path, &snap, &g.fingerprint, progress)?;
                Ok((json!({ "snapshot": snap.summary, "backup": backup.summary }), None))
            })(),
            Operation::Delete { snapshot_id } => store
                .delete_snapshot(project.id, &project.path, &snapshot_id, progress)
                .map(|deletion| {
                    let mut rt = RUNTIME.lock().unwrap_or_else(|e| e.into_inner());
                    rt.grants
                        .retain(|_, g| !(g.project.id == project.id && g.snapshot_id == snapshot_id));
                    (json!({ "deletion": deletion }), None)
                }),
            Operation::Recover => recover_interrupted_restore(&project.path, progress)
                .map(|()| (json!({}), None)),
        };

        let mut rt = RUNTIME.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(rec) = rt.jobs.get_mut(&job_id_bg) {
            match outcome {
                Ok((result, preview)) => {
                    rec.job["state"] = Value::String("done".to_string());
                    rec.job["result"] = result;
                    rec.preview = preview;
                }
                Err(err) => {
                    rec.job["state"] = Value::String("failed".to_string());
                    rec.job["error"] = Value::String(err.message);
                }
            }
            let snap = rec.job.clone();
            if let Ok(mut tj) = state_bg.timeline_jobs.lock() {
                tj.insert(job_id_bg.clone(), snap);
            }
        }
        rt.active_job_id = None;
    });

    Ok((StatusCode::ACCEPTED, Json(job_val)).into_response())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn make_temp_project(label: &str) -> (PathBuf, PathBuf, PathBuf) {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock")
            .as_nanos();
        let root = std::env::temp_dir().join(format!("av-timeline-{label}-{nanos}"));
        let data_dir = root.join("data");
        let proj = root.join("project");
        std::fs::create_dir_all(proj.join("Assets")).unwrap();
        std::fs::create_dir_all(proj.join("Packages")).unwrap();
        std::fs::create_dir_all(proj.join("ProjectSettings")).unwrap();
        std::fs::write(
            proj.join("ProjectSettings").join("ProjectVersion.txt"),
            "m_EditorVersion: 2022.3.22f1\n",
        )
        .unwrap();
        (root, data_dir, proj)
    }

    #[test]
    fn parallel_snapshot_capture_incremental_cache_dedup_and_restore() {
        let (root, data_dir, proj) = make_temp_project("parallel");
        // Create 600 files including duplicate contents (simulating Unity .meta / prefabs)
        for i in 0..600usize {
            let sub = proj.join("Assets").join(format!("Group_{:02}", i % 12));
            std::fs::create_dir_all(&sub).unwrap();
            let body = if i % 5 == 0 {
                "duplicate-content-payload-for-dedup-verification-0123456789".repeat(20)
            } else {
                format!("asset-content-{i}-{}", "x".repeat(600))
            };
            std::fs::write(sub.join(format!("item_{i:04}.mat")), body).unwrap();
        }

        let store = SnapshotStore::new(&data_dir);
        let snap1 = store
            .save(1, &proj, "Initial", "cold capture", "manual", |_, _| {}, None)
            .expect("snap1");
        assert_eq!(snap1.summary.files, 601); // 600 + ProjectVersion.txt
        assert!(snap1.summary.stored_bytes > 0);
        assert!(store.stat_cache_path(1).unwrap().exists());
        // Files created moments ago are inside the racy-mtime window and must NOT be persisted in stat-cache yet.
        let cached_after_snap1 = store.load_stat_cache(Some(1));
        assert!(
            cached_after_snap1.is_empty(),
            "fresh files inside the racy-mtime window must not be cached"
        );

        // Second capture with no edits: zero newly stored bytes, identical fingerprint
        let snap2 = store
            .save(1, &proj, "Second", "unchanged", "manual", |_, _| {}, None)
            .expect("snap2");
        assert_eq!(snap2.tree.fingerprint, snap1.tree.fingerprint);
        assert_eq!(snap2.summary.stored_bytes, 0);

        // Modify 1 file immediately (inside the 2s racy-mtime window) — must be detected!
        let edited_file = proj.join("Assets").join("Group_00").join("item_0000.mat");
        std::fs::write(&edited_file, "modified-within-racy-window").unwrap();
        let (live_after_edit, _) = store.scan(Some(1), &proj, false, |_, _| {}).unwrap();
        assert_ne!(live_after_edit.fingerprint, snap1.tree.fingerprint);

        // Parallel restore back to snap1 must restore exact content and pass full verification
        let _backup = restore_snapshot(
            &store,
            1,
            &proj,
            &snap1,
            &live_after_edit.fingerprint,
            |_, _| {},
        )
        .expect("restore");
        let restored_body = std::fs::read_to_string(&edited_file).unwrap();
        assert!(restored_body.starts_with("duplicate-content-payload"));

        // Self-healing check: if a CAS object is deleted externally, next save re-stores it
        let target_entry = snap1
            .tree
            .entries
            .iter()
            .find(|e| e.path == "ProjectSettings/ProjectVersion.txt")
            .unwrap();
        let h = target_entry.sha256.as_ref().unwrap();
        let _ = std::fs::remove_file(store.object_path(h).unwrap());
        let _ = std::fs::remove_file(store.object_gz_path(h).unwrap());
        let snap3 = store
            .save(1, &proj, "SelfHeal", "", "manual", |_, _| {}, None)
            .expect("snap3");
        assert!(snap3.summary.stored_bytes > 0);
        assert!(store.resolve_object(h, target_entry.size).is_ok());

        let _ = std::fs::remove_dir_all(&root);
    }
}
