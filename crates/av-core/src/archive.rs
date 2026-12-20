use crate::error::{AppError, AppResult};
use flate2::read::GzDecoder;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::Path;
use std::process::{Command, Stdio};

#[cfg(target_os = "windows")]
use std::os::windows::process::CommandExt;

#[cfg(target_os = "windows")]
const CREATE_NO_WINDOW: u32 = 0x08000000;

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

/// Return true if container string is a supported archive container (`zip`, `rar`, `7z`).
pub fn is_archive_container(container: &str) -> bool {
    matches!(container, "zip" | "rar" | "7z")
}

/// Return true if path extension is `.zip`, `.rar`, or `.7z` (case-insensitive).
pub fn is_archive_path(path: &Path) -> bool {
    matches!(ext_lower(path).as_deref(), Some("zip" | "rar" | "7z"))
}

fn ext_lower(path: &Path) -> Option<String> {
    path.extension()
        .and_then(|s| s.to_str())
        .map(|s| s.to_ascii_lowercase())
}

fn is_zip_path(path: &Path) -> bool {
    ext_lower(path).as_deref() == Some("zip")
}

fn tar_cmd() -> Command {
    #[cfg(target_os = "windows")]
    {
        let sys_tar = Path::new(r"C:\Windows\System32\tar.exe");
        let mut cmd = if sys_tar.is_file() {
            Command::new(sys_tar)
        } else {
            Command::new("tar")
        };
        cmd.creation_flags(CREATE_NO_WINDOW);
        cmd
    }
    #[cfg(not(target_os = "windows"))]
    {
        Command::new("tar")
    }
}

fn list_bsdtar_raw_names(path: &Path) -> AppResult<Vec<String>> {
    let out = tar_cmd()
        .arg("-tf")
        .arg(path)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .map_err(|e| AppError::internal(format!("执行 tar 失败: {e}")))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
        let msg = if stderr.is_empty() {
            format!("无法读取归档目录（退出码 {:?}）", out.status.code())
        } else {
            format!("无法读取归档目录: {stderr}")
        };
        return Err(AppError::invalid(msg));
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let names = text
        .lines()
        .filter(|l| !l.is_empty())
        .map(|l| l.to_string())
        .collect();
    Ok(names)
}

fn list_bsdtar_entries(path: &Path) -> AppResult<Vec<ArchiveEntryInfo>> {
    let names = list_bsdtar_raw_names(path)?;
    let verbose_lines: Vec<String> = tar_cmd()
        .arg("-tvf")
        .arg(path)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| {
            String::from_utf8_lossy(&o.stdout)
                .lines()
                .filter(|l| !l.is_empty())
                .map(|l| l.to_string())
                .collect()
        })
        .unwrap_or_default();

    let mut out = Vec::with_capacity(names.len());
    for (idx, raw) in names.into_iter().enumerate() {
        let norm = raw.replace('\\', "/");
        if norm.is_empty() {
            continue;
        }
        let (v_is_dir, bytes) = verbose_lines
            .get(idx)
            .map(|vline| {
                let cols: Vec<&str> = vline.split_whitespace().collect();
                let is_d = cols.first().is_some_and(|c| c.starts_with('d'));
                let sz = cols.get(4).and_then(|c| c.parse::<u64>().ok()).unwrap_or(0);
                (is_d, sz)
            })
            .unwrap_or((false, 0));
        out.push(ArchiveEntryInfo {
            is_dir: norm.ends_with('/') || v_is_dir,
            entry_path: norm,
            bytes,
        });
    }
    Ok(out)
}

/// List entries in a `.zip`, `.rar`, or `.7z` archive.
pub fn list_archive_entries(path: &Path) -> AppResult<Vec<ArchiveEntryInfo>> {
    if is_zip_path(path) {
        if let Ok(entries) = list_zip_entries(path) {
            return Ok(entries);
        }
    }
    list_bsdtar_entries(path)
}

fn norm_entry_key(s: &str) -> String {
    let replaced = s.replace('\\', "/");
    let trimmed = replaced.trim_start_matches("./").trim_start_matches('/');
    trimmed.to_string()
}

fn extract_with_bsdtar_once(
    archive_path: &Path,
    entry_arg: &str,
    dest_path: &Path,
    max_bytes: u64,
) -> Result<u64, (AppError, String)> {
    if let Some(parent) = dest_path.parent() {
        fs::create_dir_all(parent).map_err(|e| (AppError::from(e), String::new()))?;
    }
    let mut child = tar_cmd()
        .arg("-xOf")
        .arg(archive_path)
        .arg("--")
        .arg(entry_arg)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| (AppError::internal(format!("执行 tar 失败: {e}")), String::new()))?;

    let stderr_handle = child.stderr.take().map(|mut err| {
        std::thread::spawn(move || {
            let mut s = Vec::new();
            let _ = err.by_ref().take(64 * 1024).read_to_end(&mut s);
            String::from_utf8_lossy(&s).trim().to_string()
        })
    });

    let copy_res: io::Result<u64> = match child.stdout.take() {
        Some(mut stdout) => {
            let mut out = File::create(dest_path)
                .map_err(|e| (AppError::from(e), String::new()))?;
            let mut limited = (&mut stdout).take(max_bytes.saturating_add(1));
            io::copy(&mut limited, &mut out)
        }
        None => Err(io::Error::new(io::ErrorKind::BrokenPipe, "missing tar stdout")),
    };

    let copied = match copy_res {
        Ok(n) => n,
        Err(e) => {
            let _ = child.kill();
            let _ = child.wait();
            if let Some(h) = stderr_handle {
                let _ = h.join();
            }
            let _ = fs::remove_file(dest_path);
            return Err((AppError::from(e), String::new()));
        }
    };

    if copied > max_bytes {
        let _ = child.kill();
        let _ = child.wait();
        if let Some(h) = stderr_handle {
            let _ = h.join();
        }
        let _ = fs::remove_file(dest_path);
        return Err((
            AppError::new("TOO_LARGE", "包内文件超过大小限制", 413),
            String::new(),
        ));
    }

    let status = child
        .wait()
        .map_err(|e| (AppError::internal(format!("等待 tar 失败: {e}")), String::new()))?;
    let stderr = stderr_handle
        .and_then(|h| h.join().ok())
        .unwrap_or_default();

    if !status.success() {
        let _ = fs::remove_file(dest_path);
        let lower = stderr.to_ascii_lowercase();
        let err = if lower.contains("not found") {
            AppError::not_found(format!("archive entry not found: {entry_arg}"))
        } else {
            AppError::invalid(if stderr.is_empty() {
                format!("解压包内文件失败（退出码 {:?}）", status.code())
            } else {
                format!("解压包内文件失败: {stderr}")
            })
        };
        return Err((err, stderr));
    }
    Ok(copied)
}

/// Stream a single entry out of a `.zip`, `.rar`, or `.7z` archive directly to a destination file.
pub fn extract_archive_entry_to_file(
    archive_path: &Path,
    entry_path: &str,
    dest_path: &Path,
    max_bytes: u64,
) -> AppResult<u64> {
    if is_zip_path(archive_path) {
        match extract_zip_entry_to_file(archive_path, entry_path, dest_path, max_bytes) {
            Ok(n) => return Ok(n),
            Err(e) if e.code == "TOO_LARGE" => return Err(e),
            Err(_) => {}
        }
    }

    let first = extract_with_bsdtar_once(archive_path, entry_path, dest_path, max_bytes);
    match first {
        Ok(n) => return Ok(n),
        Err((e, _)) if e.code == "TOO_LARGE" => return Err(e),
        Err((last_err, _)) => {
            let norm_slash = entry_path.replace('\\', "/");
            let mut candidates: Vec<String> = Vec::new();
            if norm_slash != entry_path {
                candidates.push(norm_slash.clone());
            }
            let target_key = norm_entry_key(entry_path);
            if let Ok(raw_names) = list_bsdtar_raw_names(archive_path) {
                for raw in raw_names {
                    if raw != entry_path && raw != norm_slash && norm_entry_key(&raw) == target_key {
                        candidates.push(raw);
                        break;
                    }
                }
            }
            for cand in candidates {
                match extract_with_bsdtar_once(archive_path, &cand, dest_path, max_bytes) {
                    Ok(n) => return Ok(n),
                    Err((e, _)) if e.code == "TOO_LARGE" => return Err(e),
                    Err(_) => {}
                }
            }
            Err(last_err)
        }
    }
}

fn has_path_traversal(norm_path: &str) -> bool {
    if norm_path.contains('\0') {
        return true;
    }
    for seg in norm_path.split('/') {
        if seg == ".." {
            return true;
        }
        // Reject Windows drive prefixes like "C:"
        if seg.len() == 2 && seg.as_bytes()[1] == b':' && seg.as_bytes()[0].is_ascii_alphabetic() {
            return true;
        }
    }
    false
}

fn dir_file_stats(dir: &Path) -> (usize, u64) {
    let mut files = 0usize;
    let mut bytes = 0u64;
    let Ok(rd) = fs::read_dir(dir) else {
        return (0, 0);
    };
    for ent in rd.flatten() {
        let p = ent.path();
        if let Ok(ft) = ent.file_type() {
            if ft.is_dir() {
                let (cf, cb) = dir_file_stats(&p);
                files += cf;
                bytes = bytes.saturating_add(cb);
            } else if ft.is_file() {
                files += 1;
                if let Ok(m) = ent.metadata() {
                    bytes = bytes.saturating_add(m.len());
                }
            }
        }
    }
    (files, bytes)
}

/// Extract archive entries (optionally filtered by `entry_prefix`) into `dest_dir` with a total byte cap.
pub fn extract_archive_to_dir(
    archive_path: &Path,
    entry_prefix: Option<&str>,
    dest_dir: &Path,
    max_total_bytes: u64,
) -> AppResult<(usize, u64)> {
    fs::create_dir_all(dest_dir)?;
    let prefix = entry_prefix
        .map(|s| s.replace('\\', "/").trim_start_matches('/').to_string())
        .unwrap_or_default();

    let entries = list_archive_entries(archive_path)?;
    let mut all_safe = true;
    let mut total_declared: u64 = 0;
    let mut eligible: Vec<(String, String, u64)> = Vec::new();
    for e in entries {
        let norm = e
            .entry_path
            .replace('\\', "/")
            .trim_start_matches('/')
            .to_string();
        if has_path_traversal(&norm) {
            all_safe = false;
            continue;
        }
        if e.is_dir || norm.is_empty() {
            continue;
        }
        total_declared = total_declared.saturating_add(e.bytes);
        if !prefix.is_empty() && !norm.starts_with(&prefix) {
            continue;
        }
        eligible.push((e.entry_path, norm, e.bytes));
    }

    // Fast path for full .rar/.7z extraction when entry count is large and all paths are safe.
    if prefix.is_empty()
        && !is_zip_path(archive_path)
        && all_safe
        && eligible.len() > 20
        && total_declared <= max_total_bytes
    {
        if let Ok(status) = tar_cmd()
            .arg("-xf")
            .arg(archive_path)
            .arg("-C")
            .arg(dest_dir)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
        {
            if status.success() {
                let (files, bytes) = dir_file_stats(dest_dir);
                if bytes > max_total_bytes {
                    let _ = fs::remove_dir_all(dest_dir);
                    let _ = fs::create_dir_all(dest_dir);
                    return Err(AppError::new("TOO_LARGE", "解压总大小超过限制", 413));
                }
                return Ok((files, bytes));
            }
        }
    }

    let mut extracted = 0usize;
    let mut total_bytes = 0u64;
    for (raw_path, norm, _) in eligible {
        let remaining = max_total_bytes.saturating_sub(total_bytes);
        if remaining == 0 {
            break;
        }
        let dest = dest_dir.join(&norm);
        let per_file_cap = remaining.min(256 * 1024 * 1024);
        match extract_archive_entry_to_file(archive_path, &raw_path, &dest, per_file_cap) {
            Ok(n) => {
                extracted += 1;
                total_bytes = total_bytes.saturating_add(n);
            }
            Err(e) if e.code == "TOO_LARGE" => {
                break;
            }
            Err(_) => {}
        }
    }
    Ok((extracted, total_bytes))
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
