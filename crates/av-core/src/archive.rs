use crate::error::{AppError, AppResult};
use flate2::read::GzDecoder;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::Path;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArchiveEntryInfo {
    pub entry_path: String,
    pub is_dir: bool,
    pub bytes: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UnityPackageAssetInfo {
    pub guid: String,
    pub asset_path: String,
    pub bytes: u64,
}

/// List entries in a `.zip` archive.
pub fn list_zip_entries(path: &Path) -> AppResult<Vec<ArchiveEntryInfo>> {
    let file = File::open(path).map_err(|e| AppError::internal(format!("open zip: {e}")))?;
    let mut zip = zip::ZipArchive::new(file)
        .map_err(|e| AppError::invalid(format!("invalid zip archive: {e}")))?;
    let mut out = Vec::with_capacity(zip.len());
    for i in 0..zip.len() {
        let entry = zip
            .by_index(i)
            .map_err(|e| AppError::invalid(format!("zip entry {i}: {e}")))?;
        let name = entry.name().replace('\\', "/");
        out.push(ArchiveEntryInfo {
            entry_path: name,
            is_dir: entry.is_dir(),
            bytes: entry.size(),
        });
    }
    Ok(out)
}

/// Stream a single entry out of a `.zip` archive directly to a destination file with a byte cap.
pub fn extract_zip_entry_to_file(
    archive_path: &Path,
    entry_path: &str,
    dest_path: &Path,
    max_bytes: u64,
) -> AppResult<u64> {
    let file = File::open(archive_path)?;
    let mut zip = zip::ZipArchive::new(file)
        .map_err(|e| AppError::invalid(format!("invalid zip: {e}")))?;
    let target_norm = entry_path.replace('\\', "/");
    let mut found_idx = None;
    for i in 0..zip.len() {
        if let Ok(e) = zip.by_index_raw(i) {
            if e.name().replace('\\', "/") == target_norm {
                found_idx = Some(i);
                break;
            }
        }
    }
    let idx = found_idx.ok_or_else(|| AppError::not_found(format!("archive entry not found: {entry_path}")))?;
    let mut entry = zip
        .by_index(idx)
        .map_err(|e| AppError::invalid(format!("zip entry: {e}")))?;
    if entry.size() > max_bytes {
        return Err(AppError::new("TOO_LARGE", "包内文件超过大小限制", 413));
    }
    if let Some(parent) = dest_path.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut out = File::create(dest_path)?;
    let mut limited = (&mut entry).take(max_bytes + 1);
    let copied = io::copy(&mut limited, &mut out)?;
    if copied > max_bytes {
        let _ = fs::remove_file(dest_path);
        return Err(AppError::new("TOO_LARGE", "包内文件超过大小限制", 413));
    }
    Ok(copied)
}

/// Parse `.unitypackage` (gzipped tar) to extract `(guid, asset_path, bytes)` without buffering payloads.
pub fn list_unitypackage_assets(path: &Path) -> AppResult<Vec<UnityPackageAssetInfo>> {
    let file = File::open(path)?;
    let gz = GzDecoder::new(file);
    let mut archive = tar::Archive::new(gz);
    let mut pathnames: HashMap<String, String> = HashMap::new();
    let mut sizes: HashMap<String, u64> = HashMap::new();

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
        let Some(guid) = parts.next() else { continue; };
        let Some(leaf) = parts.next() else { continue; };
        if guid.is_empty() {
            continue;
        }
        if leaf == "pathname" {
            let mut text = String::new();
            let _ = entry.take(4096).read_to_string(&mut text);
            if let Some(first_line) = text.lines().next() {
                let p = first_line.trim().replace('\\', "/");
                if !p.is_empty() {
                    pathnames.insert(guid.to_string(), p);
                }
            }
        } else if leaf == "asset" {
            sizes.insert(guid.to_string(), entry.size());
        }
    }

    let mut out: Vec<UnityPackageAssetInfo> = pathnames
        .into_iter()
        .map(|(guid, asset_path)| {
            let bytes = sizes.get(&guid).copied().unwrap_or(0);
            UnityPackageAssetInfo { guid, asset_path, bytes }
        })
        .collect();
    out.sort_by(|a, b| a.asset_path.cmp(&b.asset_path));
    Ok(out)
}
