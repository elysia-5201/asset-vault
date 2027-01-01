use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use uuid::Uuid;

const CACHE_SCHEMA_VERSION: u32 = 1;
const MAX_CACHE_ENTRIES: usize = 64;
const MAX_CACHE_TOTAL_BYTES: u64 = 128 * 1024 * 1024;
/// Upper bound on any single cached JSON file read into memory (8 MiB raw -> ~11 MiB base64 JSON).
const MAX_CACHE_FILE_BYTES: u64 = 16 * 1024 * 1024;
const STALE_TMP_AGE_SECS: u64 = 60;

static CACHE_WRITE_LOCK: OnceLock<Mutex<()>> = OnceLock::new();

fn write_lock() -> &'static Mutex<()> {
    CACHE_WRITE_LOCK.get_or_init(|| Mutex::new(()))
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub(super) struct CachedVisionImage {
    pub label: String,
    pub data_url: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(super) struct CachedImageManual {
    pub version: u32,
    pub images: Vec<CachedVisionImage>,
    pub skipped: Vec<Value>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(super) struct CachedTextManual {
    pub version: u32,
    pub content: String,
}

fn cache_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("cache").join("readme")
}

fn is_valid_cache_key(key: &str) -> bool {
    key.len() == 64 && key.bytes().all(|b| b.is_ascii_hexdigit())
}

fn mtime_nanos(meta: &std::fs::Metadata) -> Option<u128> {
    meta.modified()
        .ok()?
        .duration_since(UNIX_EPOCH)
        .ok()
        .map(|d| d.as_nanos())
}

fn hash_len_prefixed(hasher: &mut Sha256, bytes: &[u8]) {
    hasher.update((bytes.len() as u64).to_le_bytes());
    hasher.update(bytes);
}

/// Computes a deterministic SHA-256 cache key bound to schema version, mode, extraction limits,
/// and each target archive's path, size, and mtime. Returns `None` if any archive cannot be stat'd
/// or has no reliable mtime, so cache is safely bypassed.
pub(super) fn compute_cache_key(
    mode: &str,
    item_id: i64,
    limits_tag: &str,
    targets: &[(String, String)],
) -> Option<String> {
    if targets.is_empty() {
        return None;
    }
    let mut hasher = Sha256::new();
    hasher.update(CACHE_SCHEMA_VERSION.to_le_bytes());
    hash_len_prefixed(&mut hasher, mode.as_bytes());
    hasher.update(item_id.to_le_bytes());
    hash_len_prefixed(&mut hasher, limits_tag.as_bytes());
    hasher.update((targets.len() as u64).to_le_bytes());
    for (archive_path, entry_path) in targets {
        let meta = std::fs::metadata(archive_path).ok()?;
        let size = meta.len();
        let mtime = mtime_nanos(&meta)?;
        hash_len_prefixed(&mut hasher, archive_path.as_bytes());
        hasher.update(size.to_le_bytes());
        hasher.update(mtime.to_le_bytes());
        hash_len_prefixed(&mut hasher, entry_path.as_bytes());
    }
    Some(hex::encode(hasher.finalize()))
}

fn entry_path(data_dir: &Path, key: &str) -> Option<PathBuf> {
    if !is_valid_cache_key(key) {
        return None;
    }
    Some(cache_dir(data_dir).join(format!("{key}.json")))
}

fn is_same_regular_file(a: &std::fs::Metadata, b: &std::fs::Metadata) -> bool {
    if !a.file_type().is_file() || !b.file_type().is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        a.dev() == b.dev() && a.ino() == b.ino()
    }
    #[cfg(not(unix))]
    {
        a.len() == b.len() && a.modified().ok() == b.modified().ok()
    }
}

fn remove_cache_file_if_same(path: &Path, expected: &std::fs::Metadata) {
    let _guard = write_lock().lock().unwrap_or_else(|e| e.into_inner());
    if let Ok(current) = std::fs::symlink_metadata(path) {
        if is_same_regular_file(&current, expected) {
            let _ = std::fs::remove_file(path);
        }
    }
}

fn read_bounded_cache_file(path: &Path, max_bytes: u64) -> Option<(Vec<u8>, std::fs::Metadata)> {
    let meta = std::fs::symlink_metadata(path).ok()?;
    if !meta.file_type().is_file() {
        return None;
    }
    if meta.len() > max_bytes {
        remove_cache_file_if_same(path, &meta);
        return None;
    }
    let file = std::fs::File::open(path).ok()?;
    let opened_meta = file.metadata().ok()?;
    if !is_same_regular_file(&meta, &opened_meta) {
        return None;
    }
    if opened_meta.len() > max_bytes {
        remove_cache_file_if_same(path, &opened_meta);
        return None;
    }
    let mut buf = Vec::with_capacity(opened_meta.len().min(max_bytes) as usize);
    file.take(max_bytes.saturating_add(1))
        .read_to_end(&mut buf)
        .ok()?;
    if buf.len() as u64 > max_bytes {
        remove_cache_file_if_same(path, &opened_meta);
        return None;
    }
    Some((buf, opened_meta))
}

pub(super) fn load_image_manual(data_dir: &Path, key: &str) -> Option<CachedImageManual> {
    let path = entry_path(data_dir, key)?;
    let (raw, meta) = read_bounded_cache_file(&path, MAX_CACHE_FILE_BYTES)?;
    match serde_json::from_slice::<CachedImageManual>(&raw) {
        Ok(parsed) if parsed.version == CACHE_SCHEMA_VERSION && !parsed.images.is_empty() => {
            Some(parsed)
        }
        Ok(_) => None,
        Err(_) => {
            remove_cache_file_if_same(&path, &meta);
            None
        }
    }
}

pub(super) fn load_text_manual(data_dir: &Path, key: &str) -> Option<CachedTextManual> {
    let path = entry_path(data_dir, key)?;
    let (raw, meta) = read_bounded_cache_file(&path, MAX_CACHE_FILE_BYTES)?;
    match serde_json::from_slice::<CachedTextManual>(&raw) {
        Ok(parsed) if parsed.version == CACHE_SCHEMA_VERSION => Some(parsed),
        Ok(_) => None,
        Err(_) => {
            remove_cache_file_if_same(&path, &meta);
            None
        }
    }
}

pub(super) fn store_image_manual(
    data_dir: &Path,
    key: &str,
    images: &[CachedVisionImage],
    skipped: &[Value],
) {
    if images.is_empty() {
        return;
    }
    let payload = CachedImageManual {
        version: CACHE_SCHEMA_VERSION,
        images: images.to_vec(),
        skipped: skipped.to_vec(),
    };
    store_json_atomic(data_dir, key, &payload);
}

pub(super) fn store_text_manual(data_dir: &Path, key: &str, content: &str) {
    let payload = CachedTextManual {
        version: CACHE_SCHEMA_VERSION,
        content: content.to_string(),
    };
    store_json_atomic(data_dir, key, &payload);
}

fn store_json_atomic<T: Serialize>(data_dir: &Path, key: &str, value: &T) {
    if !is_valid_cache_key(key) {
        return;
    }
    let Ok(bytes) = serde_json::to_vec(value) else {
        return;
    };
    if bytes.len() as u64 > MAX_CACHE_FILE_BYTES {
        return;
    }

    let _guard = write_lock().lock().unwrap_or_else(|e| e.into_inner());
    let dir = cache_dir(data_dir);
    if std::fs::create_dir_all(&dir).is_err() {
        return;
    }
    let tmp = dir.join(format!("{key}.{}.tmp", Uuid::new_v4()));
    let dest = dir.join(format!("{key}.json"));
    if std::fs::write(&tmp, &bytes).is_err() {
        let _ = std::fs::remove_file(&tmp);
        return;
    }
    if std::fs::rename(&tmp, &dest).is_err() {
        #[cfg(windows)]
        {
            // On Windows, rename over an existing destination can fail; remove and retry once.
            let _ = std::fs::remove_file(&dest);
            if std::fs::rename(&tmp, &dest).is_err() {
                let _ = std::fs::remove_file(&tmp);
                return;
            }
        }
        #[cfg(not(windows))]
        {
            let _ = std::fs::remove_file(&tmp);
            return;
        }
    }
    evict_if_needed(&dir, MAX_CACHE_ENTRIES, MAX_CACHE_TOTAL_BYTES, Some(&dest));
}

fn evict_if_needed(
    dir: &Path,
    max_entries: usize,
    max_total_bytes: u64,
    protected: Option<&Path>,
) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    let now = SystemTime::now();
    let stale_cutoff = Duration::from_secs(STALE_TMP_AGE_SECS);
    let mut entries: Vec<(PathBuf, u64, u128)> = Vec::new();
    let mut total_bytes: u64 = 0;

    for item in rd.flatten() {
        let path = item.path();
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        let Ok(meta) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        if !meta.file_type().is_file() {
            continue;
        }
        if name.ends_with(".tmp") {
            let is_stale = meta
                .modified()
                .ok()
                .and_then(|t| now.duration_since(t).ok())
                .map(|age| age >= stale_cutoff)
                .unwrap_or(false);
            if is_stale {
                let _ = std::fs::remove_file(&path);
            }
            continue;
        }
        if !name.ends_with(".json") {
            continue;
        }
        let len = meta.len();
        total_bytes = total_bytes.saturating_add(len);
        entries.push((path, len, mtime_nanos(&meta).unwrap_or(0)));
    }

    if entries.len() <= max_entries && total_bytes <= max_total_bytes {
        return;
    }

    // Oldest first; deterministic tie-break by filename.
    entries.sort_by(|a, b| a.2.cmp(&b.2).then_with(|| a.0.cmp(&b.0)));

    let mut remaining = entries.len();
    for (path, len, _) in entries {
        if remaining <= max_entries && total_bytes <= max_total_bytes {
            break;
        }
        if protected.is_some_and(|p| p == path.as_path()) {
            continue;
        }
        if std::fs::remove_file(&path).is_ok() {
            remaining = remaining.saturating_sub(1);
            total_bytes = total_bytes.saturating_sub(len);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::thread;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("av-readme-cache-test-{tag}-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn image_manual_cache_roundtrip_and_invalidation() {
        let root = temp_dir("img");
        let data_dir = root.join("data");
        let archive = root.join("outfit.zip");
        std::fs::write(&archive, b"fake-archive-v1").unwrap();

        let targets = vec![(
            archive.to_string_lossy().into_owned(),
            "manual/page1.png".to_string(),
        )];
        let key1 = compute_cache_key("images", 42, "img-4-8m", &targets).expect("key1");
        assert!(load_image_manual(&data_dir, &key1).is_none());

        let imgs = vec![CachedVisionImage {
            label: "manual/page1.png".to_string(),
            data_url: "data:image/png;base64,AAAA".to_string(),
        }];
        let skipped = vec![json!({ "entryPath": "manual/bad.png", "reason": "empty file" })];
        store_image_manual(&data_dir, &key1, &imgs, &skipped);

        let loaded = load_image_manual(&data_dir, &key1).expect("cache hit");
        assert_eq!(loaded.images, imgs);
        assert_eq!(loaded.skipped.len(), 1);

        // Changing extraction limits tag must yield a different cache key.
        let key_limits = compute_cache_key("images", 42, "img-6-12m", &targets).expect("limits");
        assert_ne!(key1, key_limits);

        // Mutating archive size/content must yield a different cache key (automatic invalidation).
        std::fs::write(&archive, b"fake-archive-v2-longer").unwrap();
        let key2 = compute_cache_key("images", 42, "img-4-8m", &targets).expect("key2");
        assert_ne!(key1, key2);
        assert!(load_image_manual(&data_dir, &key2).is_none());

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn text_manual_cache_roundtrip_corrupt_and_key_validation() {
        let root = temp_dir("txt");
        let data_dir = root.join("data");
        let archive = root.join("item.zip");
        std::fs::write(&archive, b"zip-bytes").unwrap();

        let targets = vec![(
            archive.to_string_lossy().into_owned(),
            "README.txt".to_string(),
        )];
        let key = compute_cache_key("text", 9, "text-4800", &targets).expect("key");
        store_text_manual(&data_dir, &key, "Hello VRChat");

        let loaded = load_text_manual(&data_dir, &key).expect("text hit");
        assert_eq!(loaded.content, "Hello VRChat");

        // Invalid / traversal keys are rejected cleanly.
        assert!(load_text_manual(&data_dir, "../escape").is_none());
        assert!(entry_path(&data_dir, "not-a-sha256").is_none());

        // Corrupt the cached JSON file and verify graceful miss + cleanup.
        let p = entry_path(&data_dir, &key).unwrap();
        std::fs::write(&p, b"{corrupt").unwrap();
        assert!(load_text_manual(&data_dir, &key).is_none());
        assert!(!p.exists());

        // Oversized cache file is rejected without full OOM read and cleaned up.
        std::fs::write(&p, vec![b'a'; 200]).unwrap();
        assert!(read_bounded_cache_file(&p, 100).is_none());
        assert!(!p.exists());

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn evict_if_needed_enforces_limits_and_protects_just_written_file() {
        let root = temp_dir("evict");
        let dir = cache_dir(&root);
        std::fs::create_dir_all(&dir).unwrap();

        for i in 0..5 {
            let p = dir.join(format!("entry-{i}.json"));
            std::fs::write(&p, vec![b'x'; 100]).unwrap();
            thread::sleep(Duration::from_millis(15));
        }

        // Protect the oldest file (entry-0.json) as if system clock stepped backwards.
        let protected = dir.join("entry-0.json");
        evict_if_needed(&dir, 3, 10_000, Some(&protected));
        let remaining: Vec<String> = std::fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .filter_map(|e| e.file_name().into_string().ok())
            .collect();
        assert_eq!(remaining.len(), 3);
        assert!(remaining.contains(&"entry-0.json".to_string()));
        assert!(remaining.contains(&"entry-4.json".to_string()));
        assert!(remaining.contains(&"entry-3.json".to_string()));

        // Enforce byte budget tighter than entry count (without protected override).
        evict_if_needed(&dir, 10, 150, None);
        let remaining2: Vec<String> = std::fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .filter_map(|e| e.file_name().into_string().ok())
            .collect();
        assert_eq!(remaining2.len(), 1);
        assert_eq!(remaining2[0], "entry-4.json");

        let _ = std::fs::remove_dir_all(&root);
    }
}
