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

fn zip_entry_name<R: Read>(entry: &zip::read::ZipFile<'_, R>) -> String {
    let raw = entry.name_raw();
    if let Ok(s) = std::str::from_utf8(raw) {
        return s.replace('\\', "/");
    }
    if let Ok(s) = entry.name() {
        // Info-ZIP Unicode Path extra field (0x7075) or valid decoded UTF-8 name.
        if !s.is_empty() {
            return s.replace('\\', "/");
        }
    }
    decode_zip_name_bytes(raw).replace('\\', "/")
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
        if is_zip_symlink(entry.unix_mode()) {
            continue;
        }
        let name = zip_entry_name(&entry);
        out.push(ArchiveEntryInfo {
            is_dir: entry.is_dir() || name.ends_with('/'),
            entry_path: name,
            bytes: entry.size(),
        });
    }
    Ok(out)
}

fn is_zip_symlink(unix_mode: Option<u32>) -> bool {
    unix_mode.is_some_and(|m| (m & 0o170000) == 0o120000)
}

fn is_7z_symlink(has_windows_attributes: bool, windows_attributes: u32) -> bool {
    if !has_windows_attributes {
        return false;
    }
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
    let is_win_reparse = (windows_attributes & FILE_ATTRIBUTE_REPARSE_POINT) != 0;
    let is_unix_symlink = ((windows_attributes >> 16) & 0o170000) == 0o120000;
    is_win_reparse || is_unix_symlink
}

fn ensure_safe_dest_under(dest_dir: &Path, rel_norm: &str) -> AppResult<std::path::PathBuf> {
    if rel_norm.is_empty() || has_path_traversal(rel_norm) {
        return Err(AppError::invalid("压缩包内包含不安全路径，已拒绝解压"));
    }
    let rel_path = Path::new(rel_norm);
    if !rel_path
        .components()
        .all(|c| matches!(c, std::path::Component::Normal(_)))
    {
        return Err(AppError::invalid("压缩包内包含非相对路径条目，已拒绝解压"));
    }
    let root_canon = fs::canonicalize(dest_dir)?;
    let dest = dest_dir.join(rel_path);
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent)?;
        let parent_canon = fs::canonicalize(parent)?;
        if !parent_canon.starts_with(&root_canon) {
            return Err(AppError::invalid("目标解压目录越界或包含外部符号链接，已拒绝"));
        }
    }
    if let Ok(meta) = fs::symlink_metadata(&dest) {
        if meta.file_type().is_symlink() {
            return Err(AppError::invalid("目标路径为符号链接，已拒绝覆盖"));
        }
    }
    Ok(dest)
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
            if zip_entry_name(&e) == target_norm {
                found_idx = Some(i);
                break;
            }
        }
    }
    let idx = found_idx.ok_or_else(|| AppError::not_found(format!("archive entry not found: {entry_path}")))?;
    let mut entry = zip
        .by_index(idx)
        .map_err(|e| AppError::invalid(format!("zip entry: {e}")))?;
    if is_zip_symlink(entry.unix_mode()) {
        return Err(AppError::new("UNSAFE_ENTRY", "压缩包内包含符号链接条目，已拒绝解压", 400));
    }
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

fn is_rar_path(path: &Path) -> bool {
    ext_lower(path).as_deref() == Some("rar")
}

fn is_7z_path(path: &Path) -> bool {
    ext_lower(path).as_deref() == Some("7z")
}

/// List entries in a `.rar` archive using native `unrar` (full Unicode RAR4/RAR5 support).
pub fn list_rar_entries(path: &Path) -> AppResult<Vec<ArchiveEntryInfo>> {
    let archive = unrar::Archive::new(path)
        .open_for_listing()
        .map_err(|e| AppError::invalid(format!("无法打开 RAR 压缩包: {e}")))?;
    let mut out = Vec::new();
    for entry_res in archive {
        let header = entry_res.map_err(|e| AppError::invalid(format!("读取 RAR 目录失败: {e}")))?;
        let norm = header.filename.to_string_lossy().replace('\\', "/");
        if norm.is_empty() {
            continue;
        }
        out.push(ArchiveEntryInfo {
            is_dir: header.is_directory() || norm.ends_with('/'),
            entry_path: norm,
            bytes: header.unpacked_size,
        });
    }
    Ok(out)
}

/// Extract a single entry from a `.rar` archive directly to `dest_path` using native `unrar`.
pub fn extract_rar_entry_to_file(
    archive_path: &Path,
    entry_path: &str,
    dest_path: &Path,
    max_bytes: u64,
) -> AppResult<u64> {
    let target_key = norm_entry_key(entry_path);
    let mut cursor = unrar::Archive::new(archive_path)
        .open_for_processing()
        .map_err(|e| AppError::invalid(format!("无法打开 RAR 压缩包: {e}")))?;
    while let Some(header) = cursor
        .read_header()
        .map_err(|e| AppError::invalid(format!("读取 RAR 文件头失败: {e}")))?
    {
        let cur_name = header.entry().filename.to_string_lossy().replace('\\', "/");
        if !header.entry().is_directory() && norm_entry_key(&cur_name) == target_key {
            if header.entry().unpacked_size > max_bytes {
                return Err(AppError::new("TOO_LARGE", "包内文件超过大小限制", 413));
            }
            if let Some(parent) = dest_path.parent() {
                fs::create_dir_all(parent)?;
            }
            let _ = header
                .extract_to(dest_path)
                .map_err(|e| AppError::invalid(format!("解压 RAR 包内文件失败: {e}")))?;
            if let Ok(meta) = fs::symlink_metadata(dest_path) {
                if meta.file_type().is_symlink() {
                    let _ = fs::remove_file(dest_path);
                    return Err(AppError::new("UNSAFE_ENTRY", "RAR 压缩包内包含符号链接条目，已拒绝解压", 400));
                }
            }
            let actual = fs::metadata(dest_path).map(|m| m.len()).unwrap_or(0);
            if actual > max_bytes {
                let _ = fs::remove_file(dest_path);
                return Err(AppError::new("TOO_LARGE", "包内文件超过大小限制", 413));
            }
            return Ok(actual);
        }
        cursor = header
            .skip()
            .map_err(|e| AppError::invalid(format!("跳过 RAR 条目失败: {e}")))?;
    }
    Err(AppError::not_found(format!(
        "archive entry not found: {entry_path}"
    )))
}

fn extract_rar_to_dir(
    archive_path: &Path,
    prefix: &str,
    dest_dir: &Path,
    max_total_bytes: u64,
) -> AppResult<(usize, u64)> {
    let mut cursor = unrar::Archive::new(archive_path)
        .open_for_processing()
        .map_err(|e| AppError::invalid(format!("无法打开 RAR 压缩包: {e}")))?;
    let mut extracted = 0usize;
    let mut total_bytes = 0u64;
    while let Some(header) = cursor
        .read_header()
        .map_err(|e| AppError::invalid(format!("读取 RAR 文件头失败: {e}")))?
    {
        let raw_name = header.entry().filename.to_string_lossy().replace('\\', "/");
        let norm = raw_name.trim_start_matches('/').to_string();
        let is_dir = header.entry().is_directory();
        let declared_size = header.entry().unpacked_size;
        let eligible = !is_dir
            && !norm.is_empty()
            && !has_path_traversal(&norm)
            && (prefix.is_empty() || norm.starts_with(prefix));

        if !eligible {
            cursor = header
                .skip()
                .map_err(|e| AppError::invalid(format!("跳过 RAR 条目失败: {e}")))?;
            continue;
        }
        let remaining = max_total_bytes.saturating_sub(total_bytes);
        if remaining == 0 || declared_size > remaining.min(256 * 1024 * 1024) {
            cursor = header
                .skip()
                .map_err(|e| AppError::invalid(format!("跳过 RAR 条目失败: {e}")))?;
            continue;
        }
        let Ok(dest) = ensure_safe_dest_under(dest_dir, &norm) else {
            cursor = header
                .skip()
                .map_err(|e| AppError::invalid(format!("跳过 RAR 条目失败: {e}")))?;
            continue;
        };
        cursor = header
            .extract_to(&dest)
            .map_err(|e| AppError::invalid(format!("解压 RAR 条目失败: {e}")))?;
        if let Ok(meta) = fs::symlink_metadata(&dest) {
            if meta.file_type().is_symlink() {
                let _ = fs::remove_file(&dest);
                continue;
            }
        }
        let actual = fs::metadata(&dest).map(|m| m.len()).unwrap_or(declared_size);
        if actual > remaining {
            let _ = fs::remove_file(&dest);
            break;
        }
        extracted += 1;
        total_bytes = total_bytes.saturating_add(actual);
    }
    Ok((extracted, total_bytes))
}

/// List entries in a `.7z` archive using native `sevenz-rust2` (instant header read, full UTF-16 Unicode).
pub fn list_7z_entries(path: &Path) -> AppResult<Vec<ArchiveEntryInfo>> {
    let archive = sevenz_rust2::Archive::open(path)
        .map_err(|e| AppError::invalid(format!("无法打开 7z 压缩包: {e}")))?;
    let mut out = Vec::with_capacity(archive.files.len());
    for entry in &archive.files {
        if entry.is_anti_item {
            continue;
        }
        let norm = entry.name.replace('\\', "/");
        if norm.is_empty() {
            continue;
        }
        out.push(ArchiveEntryInfo {
            is_dir: entry.is_directory || norm.ends_with('/'),
            entry_path: norm,
            bytes: entry.size,
        });
    }
    Ok(out)
}

/// Extract a single entry from a `.7z` archive directly to `dest_path` using native `sevenz-rust2`.
pub fn extract_7z_entry_to_file(
    archive_path: &Path,
    entry_path: &str,
    dest_path: &Path,
    max_bytes: u64,
) -> AppResult<u64> {
    let target_key = norm_entry_key(entry_path);
    let mut reader = sevenz_rust2::ArchiveReader::open(archive_path, sevenz_rust2::Password::empty())
        .map_err(|e| AppError::invalid(format!("无法打开 7z 压缩包: {e}")))?;
    let mut extracted_size: Option<u64> = None;
    let mut app_err: Option<AppError> = None;

    let iter_res = reader.for_each_entries_with_decision(|entry, stream| {
        if entry.is_directory || entry.is_anti_item {
            return Ok(sevenz_rust2::EntryDecision::Continue);
        }
        if norm_entry_key(&entry.name) == target_key {
            if is_7z_symlink(entry.has_windows_attributes, entry.windows_attributes) {
                app_err = Some(AppError::new("UNSAFE_ENTRY", "7z 压缩包内包含符号链接条目，已拒绝解压", 400));
                return Ok(sevenz_rust2::EntryDecision::Stop);
            }
            if entry.size > max_bytes {
                app_err = Some(AppError::new("TOO_LARGE", "包内文件超过大小限制", 413));
                return Ok(sevenz_rust2::EntryDecision::Stop);
            }
            if let Some(parent) = dest_path.parent() {
                if let Err(e) = fs::create_dir_all(parent) {
                    app_err = Some(AppError::from(e));
                    return Ok(sevenz_rust2::EntryDecision::Stop);
                }
            }
            let mut out = match File::create(dest_path) {
                Ok(f) => f,
                Err(e) => {
                    app_err = Some(AppError::from(e));
                    return Ok(sevenz_rust2::EntryDecision::Stop);
                }
            };
            let mut limited = stream.take(max_bytes.saturating_add(1));
            match io::copy(&mut limited, &mut out) {
                Ok(copied) => {
                    if copied > max_bytes {
                        let _ = fs::remove_file(dest_path);
                        app_err = Some(AppError::new("TOO_LARGE", "包内文件超过大小限制", 413));
                    } else {
                        extracted_size = Some(copied);
                    }
                }
                Err(e) => {
                    let _ = fs::remove_file(dest_path);
                    app_err = Some(AppError::from(e));
                }
            }
            return Ok(sevenz_rust2::EntryDecision::Stop);
        }
        Ok(sevenz_rust2::EntryDecision::Continue)
    });

    if let Some(err) = app_err {
        return Err(err);
    }
    if let Err(e) = iter_res {
        let _ = fs::remove_file(dest_path);
        return Err(AppError::invalid(format!("解压 7z 包内文件失败: {e}")));
    }
    extracted_size.ok_or_else(|| AppError::not_found(format!("archive entry not found: {entry_path}")))
}

fn extract_7z_to_dir(
    archive_path: &Path,
    prefix: &str,
    dest_dir: &Path,
    max_total_bytes: u64,
) -> AppResult<(usize, u64)> {
    let mut reader = sevenz_rust2::ArchiveReader::open(archive_path, sevenz_rust2::Password::empty())
        .map_err(|e| AppError::invalid(format!("无法打开 7z 压缩包: {e}")))?;
    let mut extracted = 0usize;
    let mut total_bytes = 0u64;

    reader
        .for_each_entries_with_decision(|entry, stream| {
            if entry.is_directory
                || entry.is_anti_item
                || is_7z_symlink(entry.has_windows_attributes, entry.windows_attributes)
            {
                return Ok(sevenz_rust2::EntryDecision::Continue);
            }
            let norm = entry
                .name
                .replace('\\', "/")
                .trim_start_matches('/')
                .to_string();
            let Ok(dest) = ensure_safe_dest_under(dest_dir, &norm) else {
                return Ok(sevenz_rust2::EntryDecision::Continue);
            };
            if !prefix.is_empty() && !norm.starts_with(prefix) {
                return Ok(sevenz_rust2::EntryDecision::Continue);
            }
            let remaining = max_total_bytes.saturating_sub(total_bytes);
            if remaining == 0 {
                return Ok(sevenz_rust2::EntryDecision::Stop);
            }
            let cap = remaining.min(256 * 1024 * 1024);
            if entry.size > cap {
                return Ok(sevenz_rust2::EntryDecision::Continue);
            }
            let mut out = File::create(&dest)?;
            let mut limited = stream.take(cap.saturating_add(1));
            let copied = io::copy(&mut limited, &mut out)?;
            if copied > cap {
                let _ = fs::remove_file(&dest);
                return Ok(sevenz_rust2::EntryDecision::Stop);
            }
            extracted += 1;
            total_bytes = total_bytes.saturating_add(copied);
            Ok(sevenz_rust2::EntryDecision::Continue)
        })
        .map_err(|e| AppError::invalid(format!("解压 7z 压缩包失败: {e}")))?;

    Ok((extracted, total_bytes))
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

#[cfg(target_os = "windows")]
fn decode_windows_codepage(bytes: &[u8], code_page: u32, flags: u32) -> Option<String> {
    if bytes.is_empty() {
        return Some(String::new());
    }
    if bytes.len() > i32::MAX as usize {
        return None;
    }
    extern "system" {
        fn MultiByteToWideChar(
            code_page: u32,
            dw_flags: u32,
            lp_multi_byte_str: *const u8,
            cb_multi_byte: i32,
            lp_wide_char_str: *mut u16,
            cch_wide_char: i32,
        ) -> i32;
    }
    // SAFETY: `bytes.as_ptr()` is valid for `bytes.len()` bytes (checked <= i32::MAX),
    // and `wide` is allocated with the exact `needed` length returned by the first call.
    unsafe {
        let needed = MultiByteToWideChar(
            code_page,
            flags,
            bytes.as_ptr(),
            bytes.len() as i32,
            std::ptr::null_mut(),
            0,
        );
        if needed <= 0 {
            return None;
        }
        let mut wide = vec![0u16; needed as usize];
        let written = MultiByteToWideChar(
            code_page,
            flags,
            bytes.as_ptr(),
            bytes.len() as i32,
            wide.as_mut_ptr(),
            needed,
        );
        if written <= 0 {
            return None;
        }
        wide.truncate(written as usize);
        Some(String::from_utf16_lossy(&wide))
    }
}

#[cfg(target_os = "windows")]
fn decode_bsdtar_bytes(bytes: &[u8]) -> String {
    if let Ok(s) = std::str::from_utf8(bytes) {
        return s.to_string();
    }
    const CP_ACP: u32 = 0;
    decode_windows_codepage(bytes, CP_ACP, 0)
        .unwrap_or_else(|| String::from_utf8_lossy(bytes).into_owned())
}

#[cfg(not(target_os = "windows"))]
fn decode_bsdtar_bytes(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// Decode raw non-UTF-8 ZIP entry filename bytes.
/// On Windows, prefers Shift-JIS (CP932, common in BOOTH Japanese archives) with strict validation
/// before falling back to system ANSI (`CP_ACP`) and finally lossy UTF-8.
fn decode_zip_name_bytes(bytes: &[u8]) -> String {
    if let Ok(s) = std::str::from_utf8(bytes) {
        return s.to_string();
    }
    #[cfg(target_os = "windows")]
    {
        const CP_SHIFT_JIS: u32 = 932;
        const CP_ACP: u32 = 0;
        const MB_ERR_INVALID_CHARS: u32 = 0x0000_0008;
        if let Some(s) = decode_windows_codepage(bytes, CP_SHIFT_JIS, MB_ERR_INVALID_CHARS) {
            return s;
        }
        if let Some(s) = decode_windows_codepage(bytes, CP_ACP, MB_ERR_INVALID_CHARS) {
            return s;
        }
        if let Some(s) = decode_windows_codepage(bytes, CP_ACP, 0) {
            return s;
        }
    }
    String::from_utf8_lossy(bytes).into_owned()
}

fn decode_bsdtar_lines(bytes: &[u8]) -> Vec<String> {
    bytes
        .split(|&b| b == b'\n')
        .map(|line| line.strip_suffix(b"\r").unwrap_or(line))
        .filter(|line| !line.is_empty())
        .map(decode_bsdtar_bytes)
        .collect()
}

fn list_bsdtar_raw_names(path: &Path) -> AppResult<Vec<String>> {
    let out = tar_cmd()
        .arg("-tf")
        .arg(path)
        .arg("--")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .map_err(|e| AppError::internal(format!("执行 tar 失败: {e}")))?;
    if !out.status.success() {
        let stderr = decode_bsdtar_bytes(&out.stderr).trim().to_string();
        let msg = if stderr.is_empty() {
            format!("无法读取归档目录（退出码 {:?}）", out.status.code())
        } else {
            format!("无法读取归档目录: {stderr}")
        };
        return Err(AppError::invalid(msg));
    }
    Ok(decode_bsdtar_lines(&out.stdout))
}

fn list_bsdtar_entries(path: &Path) -> AppResult<Vec<ArchiveEntryInfo>> {
    let names = list_bsdtar_raw_names(path)?;
    let verbose_out = tar_cmd()
        .arg("-tvf")
        .arg(path)
        .arg("--")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .map_err(|e| AppError::internal(format!("执行 tar -tvf 失败: {e}")))?;
    if !verbose_out.status.success() {
        let stderr = decode_bsdtar_bytes(&verbose_out.stderr).trim().to_string();
        return Err(AppError::invalid(if stderr.is_empty() {
            format!("无法读取归档元数据（退出码 {:?}）", verbose_out.status.code())
        } else {
            format!("无法读取归档元数据: {stderr}")
        }));
    }
    let verbose_lines = decode_bsdtar_lines(&verbose_out.stdout);

    let mut out = Vec::with_capacity(names.len());
    for (idx, raw) in names.into_iter().enumerate() {
        let norm = raw.replace('\\', "/");
        if norm.is_empty() {
            continue;
        }
        let (v_is_dir, is_link, bytes) = verbose_lines
            .get(idx)
            .map(|vline| {
                let cols: Vec<&str> = vline.split_whitespace().collect();
                let first = cols.first().copied().unwrap_or("");
                let is_d = first.starts_with('d');
                let is_l = first.starts_with('l') || first.starts_with('h');
                let sz = cols.get(4).and_then(|c| c.parse::<u64>().ok()).unwrap_or(0);
                (is_d, is_l, sz)
            })
            .unwrap_or((false, false, 0));
        if is_link {
            continue;
        }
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
    } else if is_rar_path(path) {
        if let Ok(entries) = list_rar_entries(path) {
            return Ok(entries);
        }
    } else if is_7z_path(path) {
        if let Ok(entries) = list_7z_entries(path) {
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
    let norm_check = entry_arg.replace('\\', "/");
    if entry_arg.is_empty() || has_path_traversal(&norm_check) {
        return Err((
            AppError::invalid("压缩包内包含不安全路径，已拒绝解压"),
            String::new(),
        ));
    }
    if let Some(parent) = dest_path.parent() {
        fs::create_dir_all(parent).map_err(|e| (AppError::from(e), String::new()))?;
    }
    // Use `-q` (--fast-read) so bsdtar stops after the first matching entry and never concatenates
    // multiple files onto stdout even if a filename contains glob characters like `[` or `*`.
    let mut child = tar_cmd()
        .arg("-xqOf")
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
            decode_bsdtar_bytes(&s).trim().to_string()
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
        let lower = stderr.to_ascii_lowercase();
        let only_skipped_unreadable = copied > 0
            && lower.contains("empty or unreadable filename")
            && !lower.contains("not found")
            && !lower.contains("error opening")
            && !lower.contains("damaged")
            && !lower.contains("truncated");
        if only_skipped_unreadable {
            return Ok(copied);
        }
        let _ = fs::remove_file(dest_path);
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
            Err(e) if e.code == "TOO_LARGE" || e.code == "UNSAFE_ENTRY" => return Err(e),
            Err(_) => {}
        }
    } else if is_rar_path(archive_path) {
        match extract_rar_entry_to_file(archive_path, entry_path, dest_path, max_bytes) {
            Ok(n) => return Ok(n),
            Err(e) if e.code == "TOO_LARGE" || e.code == "NOT_FOUND" || e.code == "UNSAFE_ENTRY" => {
                return Err(e);
            }
            Err(_) => {}
        }
    } else if is_7z_path(archive_path) {
        match extract_7z_entry_to_file(archive_path, entry_path, dest_path, max_bytes) {
            Ok(n) => return Ok(n),
            Err(e) if e.code == "TOO_LARGE" || e.code == "NOT_FOUND" || e.code == "UNSAFE_ENTRY" => {
                return Err(e);
            }
            Err(_) => {}
        }
    }

    let first = extract_with_bsdtar_once(archive_path, entry_path, dest_path, max_bytes);
    match first {
        Ok(n) => Ok(n),
        Err((e, _)) if e.code == "TOO_LARGE" => Err(e),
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

    // Native single-pass extraction for .rar and .7z (fast on solid archives, full Unicode support).
    if is_rar_path(archive_path) {
        if let Ok(stats) = extract_rar_to_dir(archive_path, &prefix, dest_dir, max_total_bytes) {
            return Ok(stats);
        }
    } else if is_7z_path(archive_path) {
        if let Ok(stats) = extract_7z_to_dir(archive_path, &prefix, dest_dir, max_total_bytes) {
            return Ok(stats);
        }
    }

    let entries = list_archive_entries(archive_path)?;
    let mut eligible: Vec<(String, String, u64)> = Vec::new();
    for e in entries {
        let norm = e
            .entry_path
            .replace('\\', "/")
            .trim_start_matches('/')
            .to_string();
        if has_path_traversal(&norm) || e.is_dir || norm.is_empty() {
            continue;
        }
        if !prefix.is_empty() && !norm.starts_with(&prefix) {
            continue;
        }
        eligible.push((e.entry_path, norm, e.bytes));
    }

    let mut extracted = 0usize;
    let mut total_bytes = 0u64;
    for (raw_path, norm, _) in eligible {
        let remaining = max_total_bytes.saturating_sub(total_bytes);
        if remaining == 0 {
            break;
        }
        let Ok(dest) = ensure_safe_dest_under(dest_dir, &norm) else {
            continue;
        };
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

/// Parse a `.unitypackage` (gzipped tar) stream from any `Read` source without buffering payloads.
pub fn list_unitypackage_assets_from_reader<R: Read>(reader: R) -> AppResult<Vec<UnityPackageAssetInfo>> {
    let gz = GzDecoder::new(reader);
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

/// Parse `.unitypackage` (gzipped tar) to extract `(guid, asset_path, bytes)` without buffering payloads.
pub fn list_unitypackage_assets(path: &Path) -> AppResult<Vec<UnityPackageAssetInfo>> {
    let file = File::open(path)?;
    list_unitypackage_assets_from_reader(file)
}

/// Stream and list `.unitypackage` entries nested inside a `.zip`, `.rar`, or `.7z` archive.
/// For `.zip`, each nested `.unitypackage` is streamed directly in memory without temp files.
/// Returns `(nested_entry_path, assets)` pairs capped by `max_packages` and `max_pkg_bytes`.
pub fn list_nested_unitypackage_assets(
    archive_path: &Path,
    max_packages: usize,
    max_pkg_bytes: u64,
) -> Vec<(String, Vec<UnityPackageAssetInfo>)> {
    let mut results = Vec::new();
    if max_packages == 0 {
        return results;
    }

    if is_zip_path(archive_path) {
        let Ok(file) = File::open(archive_path) else {
            return results;
        };
        let Ok(mut zip) = zip::ZipArchive::new(file) else {
            return results;
        };
        let mut target_indices: Vec<(usize, String, u64)> = Vec::new();
        for i in 0..zip.len() {
            let Ok(e) = zip.by_index_raw(i) else { continue };
            if is_zip_symlink(e.unix_mode()) {
                continue;
            }
            let name = zip_entry_name(&e);
            if !e.is_dir()
                && !name.ends_with('/')
                && name.to_ascii_lowercase().ends_with(".unitypackage")
                && e.size() <= max_pkg_bytes
            {
                target_indices.push((i, name, e.size()));
                if target_indices.len() >= max_packages {
                    break;
                }
            }
        }
        for (idx, entry_name, _) in target_indices {
            let Ok(entry) = zip.by_index(idx) else { continue };
            let limited = entry.take(max_pkg_bytes);
            if let Ok(assets) = list_unitypackage_assets_from_reader(limited) {
                if !assets.is_empty() {
                    results.push((entry_name, assets));
                }
            }
        }
        return results;
    }

    let Ok(entries) = list_archive_entries(archive_path) else {
        return results;
    };
    let nested: Vec<ArchiveEntryInfo> = entries
        .into_iter()
        .filter(|e| {
            !e.is_dir
                && e.entry_path.to_ascii_lowercase().ends_with(".unitypackage")
                && e.bytes <= max_pkg_bytes
        })
        .take(max_packages)
        .collect();
    if nested.is_empty() {
        return results;
    }

    let tmp_dir = std::env::temp_dir().join(format!(
        "av_nested_upkg_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    if fs::create_dir_all(&tmp_dir).is_err() {
        return results;
    }
    for (idx, e) in nested.into_iter().enumerate() {
        let tmp_file = tmp_dir.join(format!("pkg_{idx}.unitypackage"));
        if extract_archive_entry_to_file(archive_path, &e.entry_path, &tmp_file, max_pkg_bytes)
            .is_ok()
        {
            if let Ok(assets) = list_unitypackage_assets(&tmp_file) {
                if !assets.is_empty() {
                    results.push((e.entry_path, assets));
                }
            }
        }
        let _ = fs::remove_file(&tmp_file);
    }
    let _ = fs::remove_dir_all(&tmp_dir);
    results
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decode_zip_name_bytes_handles_utf8_and_shift_jis() {
        assert_eq!(decode_zip_name_bytes("説明書1.png".as_bytes()), "説明書1.png");
        // Shift-JIS (CP932) bytes for "説明書1.png"
        let sjis = [0x90u8, 0xE0, 0x96, 0xBE, 0x8F, 0x91, b'1', b'.', b'p', b'n', b'g'];
        let decoded = decode_zip_name_bytes(&sjis);
        #[cfg(target_os = "windows")]
        assert_eq!(decoded, "説明書1.png");
        #[cfg(not(target_os = "windows"))]
        assert!(decoded.ends_with("1.png"));
    }

    #[test]
    fn list_nested_unitypackage_assets_extracts_sister_body_prefabs_from_zip() {
        use flate2::write::GzEncoder;
        use flate2::Compression;
        use std::io::Write;

        let mut tar_buf = Vec::new();
        {
            let gz = GzEncoder::new(&mut tar_buf, Compression::fast());
            let mut tb = tar::Builder::new(gz);
            for (guid, path) in [
                ("11111111111111111111111111111111", "Assets/Cherry Rush/Cherry Rush - Chiffon.prefab"),
                ("22222222222222222222222222222222", "Assets/Cherry Rush/Cherry Rush - Chocolat.prefab"),
                ("33333333333333333333333333333333", "Assets/Cherry Rush/Cherry Rush - Plum.prefab"),
                ("44444444444444444444444444444444", "Assets/Cherry Rush/Cherry Rush - Salt.prefab"),
            ] {
                let mut hdr = tar::Header::new_gnu();
                hdr.set_size(path.len() as u64);
                hdr.set_cksum();
                tb.append_data(&mut hdr, format!("{guid}/pathname"), path.as_bytes()).unwrap();
            }
            tb.into_inner().unwrap().finish().unwrap();
        }

        let tmp = std::env::temp_dir().join(format!("av_nested_upkg_ut_{}.zip", std::process::id()));
        {
            let f = File::create(&tmp).unwrap();
            let mut zw = zip::ZipWriter::new(f);
            let opts = zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Stored);
            zw.start_file("CherryRush_Chiffon.unitypackage", opts).unwrap();
            zw.write_all(&tar_buf).unwrap();
            zw.finish().unwrap();
        }

        let nested = list_nested_unitypackage_assets(&tmp, 10, 16 * 1024 * 1024);
        let _ = fs::remove_file(&tmp);
        assert_eq!(nested.len(), 1);
        assert_eq!(nested[0].0, "CherryRush_Chiffon.unitypackage");
        let paths: Vec<&str> = nested[0].1.iter().map(|a| a.asset_path.as_str()).collect();
        assert!(paths.contains(&"Assets/Cherry Rush/Cherry Rush - Chocolat.prefab"));
        assert!(paths.contains(&"Assets/Cherry Rush/Cherry Rush - Salt.prefab"));
        assert!(paths.contains(&"Assets/Cherry Rush/Cherry Rush - Plum.prefab"));
    }

    #[test]
    #[ignore]
    fn verify_external_archive_read_only() {
        let Ok(raw_path) = std::env::var("AV_TEST_ARCHIVE") else {
            return;
        };
        let archive_path = Path::new(&raw_path);
        let entries = list_archive_entries(archive_path).expect("list_archive_entries");
        assert!(!entries.is_empty());
        let tmp = std::env::temp_dir().join(format!("av_archive_test_{}", std::process::id()));
        let _ = fs::create_dir_all(&tmp);
        for (i, e) in entries.iter().enumerate() {
            println!("ENTRY dir={} bytes={} path={}", e.is_dir, e.bytes, e.entry_path);
            if !e.is_dir && e.bytes <= 2 * 1024 * 1024 {
                let dest = tmp.join(format!("out_{i}.bin"));
                let n = extract_archive_entry_to_file(archive_path, &e.entry_path, &dest, 4 * 1024 * 1024)
                    .unwrap_or_else(|err| panic!("extract {} failed: {err}", e.entry_path));
                assert_eq!(n, e.bytes, "size mismatch for {}", e.entry_path);
            }
        }
        let _ = fs::remove_dir_all(&tmp);
    }
}
