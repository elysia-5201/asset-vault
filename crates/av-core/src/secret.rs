//! Transparent local secret encryption for sensitive settings (`vault.db` `settings` table).
//!
//! Uses Windows DPAPI (`CryptProtectData` / `CryptUnprotectData`, scoped to the current
//! Windows user profile, `CRYPTPROTECT_UI_FORBIDDEN`) with zero external crate dependencies.
//! Legacy plaintext values are read seamlessly without breaking existing libraries.

pub const DPAPI_PREFIX: &str = "dpapi:v1:";

pub fn is_sensitive_setting_key(key: &str) -> bool {
    matches!(
        key,
        "update_token"
            | "translate_api_key"
            | "agent_api_key"
            | "ai_providers_json"
            | "booth_cookie"
    ) || key.ends_with("_api_key")
        || key.ends_with("_token")
        || key.ends_with("_cookie")
        || key.ends_with("_secret")
        || key.ends_with("_password")
        || key.ends_with("_passwd")
}

pub fn is_protected_secret(stored: &str) -> bool {
    stored.starts_with(DPAPI_PREFIX)
}

pub fn dpapi_supported() -> bool {
    cfg!(target_os = "windows")
}

#[cfg(target_os = "windows")]
fn b64_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = if chunk.len() > 1 { chunk[1] as u32 } else { 0 };
        let b2 = if chunk.len() > 2 { chunk[2] as u32 } else { 0 };
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((triple >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((triple >> 12) & 0x3f) as usize] as char);
        out.push(if chunk.len() > 1 {
            TABLE[((triple >> 6) & 0x3f) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[(triple & 0x3f) as usize] as char
        } else {
            '='
        });
    }
    out
}

#[cfg(target_os = "windows")]
fn b64_decode(input: &str) -> Option<Vec<u8>> {
    let bytes = input.as_bytes();
    if !bytes.len().is_multiple_of(4) {
        return None;
    }
    fn val(b: u8) -> Option<u8> {
        match b {
            b'A'..=b'Z' => Some(b - b'A'),
            b'a'..=b'z' => Some(b - b'a' + 26),
            b'0'..=b'9' => Some(b - b'0' + 52),
            b'+' => Some(62),
            b'/' => Some(63),
            _ => None,
        }
    }
    let mut out = Vec::with_capacity(bytes.len() / 4 * 3);
    for chunk in bytes.as_chunks::<4>().0 {
        let c0 = val(chunk[0])?;
        let c1 = val(chunk[1])?;
        out.push((c0 << 2) | (c1 >> 4));
        if chunk[2] == b'=' {
            if chunk[3] != b'=' {
                return None;
            }
            break;
        }
        let c2 = val(chunk[2])?;
        out.push((c1 << 4) | (c2 >> 2));
        if chunk[3] == b'=' {
            break;
        }
        let c3 = val(chunk[3])?;
        out.push((c2 << 6) | c3);
    }
    Some(out)
}

#[cfg(target_os = "windows")]
mod win_dpapi {
    use core::ffi::c_void;

    #[repr(C)]
    struct DataBlob {
        cb_data: u32,
        pb_data: *mut u8,
    }

    const CRYPTPROTECT_UI_FORBIDDEN: u32 = 0x1;

    #[link(name = "crypt32")]
    extern "system" {
        fn CryptProtectData(
            p_data_in: *const DataBlob,
            sz_data_descr: *const u16,
            p_optional_entropy: *const DataBlob,
            pv_reserved: *mut c_void,
            p_prompt_struct: *mut c_void,
            dw_flags: u32,
            p_data_out: *mut DataBlob,
        ) -> i32;

        fn CryptUnprotectData(
            p_data_in: *const DataBlob,
            ppsz_data_descr: *mut *mut u16,
            p_optional_entropy: *const DataBlob,
            pv_reserved: *mut c_void,
            p_prompt_struct: *mut c_void,
            dw_flags: u32,
            p_data_out: *mut DataBlob,
        ) -> i32;
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn LocalFree(h_mem: *mut c_void) -> *mut c_void;
    }

    pub fn encrypt(plain: &[u8]) -> Option<Vec<u8>> {
        let mut input = plain.to_vec();
        let in_blob = DataBlob {
            cb_data: u32::try_from(input.len()).ok()?,
            pb_data: input.as_mut_ptr(),
        };
        let mut out_blob = DataBlob {
            cb_data: 0,
            pb_data: std::ptr::null_mut(),
        };
        // SAFETY: `in_blob` points to `input` for its exact byte length and remains alive across the call.
        let ok = unsafe {
            CryptProtectData(
                &in_blob,
                std::ptr::null(),
                std::ptr::null(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out_blob,
            )
        };
        if ok == 0 || out_blob.pb_data.is_null() {
            return None;
        }
        // SAFETY: `CryptProtectData` succeeded and returned a non-null buffer of `cb_data` bytes.
        let slice = unsafe { std::slice::from_raw_parts(out_blob.pb_data, out_blob.cb_data as usize) };
        let res = slice.to_vec();
        // SAFETY: `out_blob.pb_data` was allocated by `CryptProtectData` and must be freed via `LocalFree` once.
        unsafe {
            LocalFree(out_blob.pb_data as *mut c_void);
        }
        Some(res)
    }

    pub fn decrypt(cipher: &[u8]) -> Option<Vec<u8>> {
        let mut input = cipher.to_vec();
        let in_blob = DataBlob {
            cb_data: u32::try_from(input.len()).ok()?,
            pb_data: input.as_mut_ptr(),
        };
        let mut out_blob = DataBlob {
            cb_data: 0,
            pb_data: std::ptr::null_mut(),
        };
        // SAFETY: `in_blob` points to `input` for its exact byte length and remains alive across the call.
        let ok = unsafe {
            CryptUnprotectData(
                &in_blob,
                std::ptr::null_mut(),
                std::ptr::null(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out_blob,
            )
        };
        if ok == 0 || out_blob.pb_data.is_null() {
            return None;
        }
        // SAFETY: `CryptUnprotectData` succeeded and returned a non-null buffer of `cb_data` bytes.
        let slice = unsafe { std::slice::from_raw_parts(out_blob.pb_data, out_blob.cb_data as usize) };
        let res = slice.to_vec();
        // SAFETY: `out_blob.pb_data` was allocated by `CryptUnprotectData` and must be freed via `LocalFree` once.
        unsafe {
            LocalFree(out_blob.pb_data as *mut c_void);
        }
        Some(res)
    }
}

/// Encrypt a secret value using Windows DPAPI when available.
/// Empty strings and already-encrypted strings are returned as-is.
pub fn protect_secret(plain: &str) -> String {
    if plain.is_empty() || is_protected_secret(plain) {
        return plain.to_string();
    }
    #[cfg(target_os = "windows")]
    {
        if let Some(cipher) = win_dpapi::encrypt(plain.as_bytes()) {
            return format!("{DPAPI_PREFIX}{}", b64_encode(&cipher));
        }
        tracing::warn!("DPAPI CryptProtectData failed; storing setting value without DPAPI wrapper");
    }
    plain.to_string()
}

/// Decrypt a DPAPI-protected secret value. Legacy plaintext values pass through unchanged.
pub fn unprotect_secret(stored: &str) -> String {
    let Some(rest) = stored.strip_prefix(DPAPI_PREFIX) else {
        return stored.to_string();
    };
    #[cfg(target_os = "windows")]
    {
        if let Some(cipher) = b64_decode(rest) {
            if let Some(plain) = win_dpapi::decrypt(&cipher) {
                if let Ok(s) = String::from_utf8(plain) {
                    return s;
                }
            }
        }
        tracing::warn!("DPAPI CryptUnprotectData failed for stored secret");
        String::new()
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = rest;
        String::new()
    }
}

pub fn protect_setting_value(key: &str, value: &str) -> String {
    if is_sensitive_setting_key(key) {
        protect_secret(value)
    } else {
        value.to_string()
    }
}

pub fn unprotect_setting_value(key: &str, stored: &str) -> String {
    if is_sensitive_setting_key(key) {
        unprotect_secret(stored)
    } else {
        stored.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sensitive_key_detection() {
        assert!(is_sensitive_setting_key("update_token"));
        assert!(is_sensitive_setting_key("translate_api_key"));
        assert!(is_sensitive_setting_key("agent_api_key"));
        assert!(is_sensitive_setting_key("ai_providers_json"));
        assert!(is_sensitive_setting_key("booth_cookie"));
        assert!(!is_sensitive_setting_key("ui_locale"));
        assert!(!is_sensitive_setting_key("watch_paths"));
    }

    #[test]
    fn dpapi_round_trip_and_plaintext_compat() {
        assert_eq!(protect_secret(""), "");
        assert_eq!(unprotect_secret("legacy-plain-key"), "legacy-plain-key");
        let secret = "sk-test-secret-12345-中文";
        let enc = protect_secret(secret);
        #[cfg(target_os = "windows")]
        {
            assert!(enc.starts_with(DPAPI_PREFIX));
            assert_ne!(enc, secret);
            // Idempotent if called twice
            assert_eq!(protect_secret(&enc), enc);
        }
        assert_eq!(unprotect_secret(&enc), secret);
    }
}
