use std::path::{Component, Path, PathBuf};

/// Normalize a path string into forward-slash canonical form matching `packages/core/src/pathnorm.ts`.
pub fn normalize_path(raw: &str) -> String {
    let mut s = raw.trim().replace('\\', "/");
    if let Some(rest) = s.strip_prefix("//?/unc/").or_else(|| s.strip_prefix("//?/UNC/")) {
        s = format!("//{rest}");
    } else if let Some(rest) = s.strip_prefix("//?/") {
        s = rest.to_string();
    }
    let is_unc = s.starts_with("//");
    let parts: Vec<&str> = s.split('/').collect();
    let mut stack: Vec<&str> = Vec::with_capacity(parts.len());
    for (idx, part) in parts.iter().enumerate() {
        if part.is_empty() {
            if idx == 0 && !is_unc {
                stack.push("");
            }
            continue;
        }
        if *part == "." {
            continue;
        }
        if *part == ".." {
            if let Some(last) = stack.last() {
                if !last.is_empty() && *last != ".." && !last.ends_with(':') {
                    stack.pop();
                    continue;
                }
            }
            if !is_unc && stack.first().map(|s| s.is_empty()).unwrap_or(false) {
                continue;
            }
            stack.push("..");
            continue;
        }
        stack.push(part);
    }
    let mut out = if is_unc {
        format!("//{}", stack.join("/"))
    } else {
        stack.join("/")
    };
    while out.len() > 1 && out.ends_with('/') && !(out.len() == 3 && out.as_bytes()[1] == b':') {
        out.pop();
    }
    if out.len() >= 2 && out.as_bytes()[1] == b':' && out.as_bytes()[0].is_ascii_alphabetic() {
        let mut chars: Vec<char> = out.chars().collect();
        chars[0] = chars[0].to_ascii_lowercase();
        out = chars.into_iter().collect();
    }
    out
}

/// Platform-aware path key for equality/deduplication (case-insensitive on Windows).
pub fn path_key(raw: &str) -> String {
    let norm = normalize_path(raw);
    if cfg!(windows) || is_windows_style(&norm) {
        norm.to_lowercase()
    } else {
        norm
    }
}

pub fn is_windows_style(p: &str) -> bool {
    (p.len() >= 2 && p.as_bytes()[1] == b':' && p.as_bytes()[0].is_ascii_alphabetic())
        || p.starts_with("//")
        || p.starts_with("\\\\")
}

/// Returns true if `child` is equal to or strictly inside `parent`.
pub fn is_sub_path(parent: &str, child: &str) -> bool {
    let p = path_key(parent);
    let c = path_key(child);
    if p.is_empty() || c.is_empty() {
        return false;
    }
    if p == c {
        return true;
    }
    let prefix = if p.ends_with('/') { p } else { format!("{p}/") };
    c.starts_with(&prefix)
}

/// Sanitize a file name against Windows reserved names and invalid characters.
pub fn sanitize_file_name(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .map(|c| match c {
            '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*' => '_',
            c if (c as u32) < 0x20 => '_',
            _ => c,
        })
        .collect();
    let trimmed = cleaned.trim().trim_end_matches(['.', ' ']);
    if trimmed.is_empty() {
        return "file".to_string();
    }
    let stem = trimmed.split('.').next().unwrap_or(trimmed).to_ascii_uppercase();
    let reserved = matches!(
        stem.as_str(),
        "CON" | "PRN" | "AUX" | "NUL"
            | "COM1" | "COM2" | "COM3" | "COM4" | "COM5" | "COM6" | "COM7" | "COM8" | "COM9"
            | "LPT1" | "LPT2" | "LPT3" | "LPT4" | "LPT5" | "LPT6" | "LPT7" | "LPT8" | "LPT9"
    );
    if reserved {
        format!("_{trimmed}")
    } else {
        trimmed.to_string()
    }
}

/// Resolve clean lexical path without requiring filesystem existence.
pub fn clean_path_buf(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            c => out.push(c.as_os_str()),
        }
    }
    out
}
