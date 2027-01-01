use serde::Serialize;
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};
use url::Url;

pub const PREF_AUTO_START_ON_LOAD: &str = "MCPForUnity.AutoStartOnLoad";
pub const PREF_USE_HTTP_TRANSPORT: &str = "MCPForUnity.UseHttpTransport";
pub const PREF_HTTP_SERVER_LAUNCH_CONFIRMED: &str = "MCPForUnity.HttpServerLaunchConfirmed";
pub const PREF_HTTP_URL: &str = "MCPForUnity.HttpUrl";

const ENDPOINT_CACHE_TTL: Duration = Duration::from_secs(15);

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UnityMcpEditorPrefsSnapshot {
    pub detected: bool,
    pub store: &'static str,
    pub auto_start_on_load: Option<bool>,
    pub use_http_transport: Option<bool>,
    pub http_server_launch_confirmed: Option<bool>,
    pub http_url: Option<String>,
    pub mcp_endpoint: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UnityAutoStartStoreOutcome {
    AlreadyEnabled,
    Updated(Vec<&'static str>),
    StoreUnavailable,
    Error(String),
}

struct EndpointCache {
    fetched_at: Option<Instant>,
    endpoint: Option<String>,
}

static ENDPOINT_CACHE: LazyLock<Mutex<EndpointCache>> = LazyLock::new(|| {
    Mutex::new(EndpointCache {
        fetched_at: None,
        endpoint: None,
    })
});

/// Unity EditorPrefs Windows Registry value name hash (`djb2_xor`: `h = h * 33 ^ byte`).
pub fn unity_editor_pref_hash(key: &str) -> u32 {
    let mut h: u32 = 5381;
    for &b in key.as_bytes() {
        h = h.wrapping_mul(33) ^ (b as u32);
    }
    h
}

/// Format the exact Windows Registry value name Unity Editor uses for an `EditorPrefs` key.
pub fn unity_editor_pref_registry_name(key: &str) -> String {
    format!("{key}_h{}", unity_editor_pref_hash(key))
}

/// Decode Unity's `REG_BINARY` null-terminated UTF-8 string value.
pub fn decode_unity_reg_string(raw: &[u8]) -> Option<String> {
    let slice = raw.split(|&b| b == 0).next().unwrap_or(raw);
    let text = std::str::from_utf8(slice).ok()?.trim();
    if text.is_empty() {
        None
    } else {
        Some(text.to_string())
    }
}

/// Normalize Unity's `MCPForUnity.HttpUrl` (e.g. `http://127.0.0.1:8080`) into a Streamable HTTP
/// MCP endpoint (`http://127.0.0.1:8080/mcp`).
pub fn normalize_mcp_endpoint_from_base(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let mut parsed = Url::parse(trimmed).ok()?;
    if parsed.scheme() != "http" && parsed.scheme() != "https" {
        return None;
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return None;
    }
    if parsed.host_str().unwrap_or("").is_empty() {
        return None;
    }
    let path = parsed.path();
    if path.is_empty() || path == "/" {
        parsed.set_path("/mcp");
    }
    parsed.set_query(None);
    parsed.set_fragment(None);
    Some(parsed.to_string())
}

#[cfg(windows)]
mod win_reg {
    use super::*;
    use std::ffi::c_void;

    pub const UNITY_EDITOR_PREFS_SUBKEY: &str = r"Software\Unity Technologies\Unity Editor 5.x";

    // Matches Win32 `((HKEY)(ULONG_PTR)((LONG)0x80000001))` (sign-extended on 64-bit Windows).
    const HKEY_CURRENT_USER: *mut c_void = (0x8000_0001u32 as i32 as isize) as *mut c_void;
    const KEY_QUERY_VALUE: u32 = 0x0001;
    const KEY_SET_VALUE: u32 = 0x0002;
    const REG_SZ: u32 = 1;
    const REG_BINARY: u32 = 3;
    const REG_DWORD: u32 = 4;
    const ERROR_SUCCESS: i32 = 0;

    #[link(name = "advapi32")]
    extern "system" {
        fn RegOpenKeyExW(
            h_key: *mut c_void,
            lp_sub_key: *const u16,
            ul_options: u32,
            sam_desired: u32,
            phk_result: *mut *mut c_void,
        ) -> i32;
        fn RegCreateKeyExW(
            h_key: *mut c_void,
            lp_sub_key: *const u16,
            reserved: u32,
            lp_class: *const u16,
            dw_options: u32,
            sam_desired: u32,
            lp_security_attributes: *const c_void,
            phk_result: *mut *mut c_void,
            lpdw_disposition: *mut u32,
        ) -> i32;
        fn RegQueryValueExW(
            h_key: *mut c_void,
            lp_value_name: *const u16,
            lp_reserved: *const u32,
            lp_type: *mut u32,
            lp_data: *mut u8,
            lpcb_data: *mut u32,
        ) -> i32;
        fn RegSetValueExW(
            h_key: *mut c_void,
            lp_value_name: *const u16,
            reserved: u32,
            dw_type: u32,
            lp_data: *const u8,
            cb_data: u32,
        ) -> i32;
        fn RegCloseKey(h_key: *mut c_void) -> i32;
        #[cfg(test)]
        fn RegDeleteTreeW(h_key: *mut c_void, lp_sub_key: *const u16) -> i32;
    }

    struct RegKeyGuard(*mut c_void);

    impl Drop for RegKeyGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                // SAFETY: `self.0` was returned by `RegOpenKeyExW` or `RegCreateKeyExW` and closed once.
                unsafe {
                    RegCloseKey(self.0);
                }
            }
        }
    }

    fn to_wide_nul(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn open_subkey(subkey: &str, access: u32, create_if_missing: bool) -> Result<Option<RegKeyGuard>, i32> {
        let wide = to_wide_nul(subkey);
        let mut hkey: *mut c_void = std::ptr::null_mut();
        let rc = if create_if_missing {
            let mut disp: u32 = 0;
            // SAFETY: `wide` is NUL-terminated UTF-16, `hkey` and `disp` are valid stack pointers.
            unsafe {
                RegCreateKeyExW(
                    HKEY_CURRENT_USER,
                    wide.as_ptr(),
                    0,
                    std::ptr::null(),
                    0,
                    access,
                    std::ptr::null(),
                    &mut hkey,
                    &mut disp,
                )
            }
        } else {
            // SAFETY: `wide` is NUL-terminated UTF-16, `hkey` is a valid stack pointer.
            unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, wide.as_ptr(), 0, access, &mut hkey) }
        };
        if rc == ERROR_SUCCESS && !hkey.is_null() {
            Ok(Some(RegKeyGuard(hkey)))
        } else if rc == 2 {
            // ERROR_FILE_NOT_FOUND
            Ok(None)
        } else {
            Err(rc)
        }
    }

    fn query_raw_value(key: &RegKeyGuard, value_name: &str) -> Option<(u32, Vec<u8>)> {
        let wide = to_wide_nul(value_name);
        let mut val_type: u32 = 0;
        let mut size: u32 = 0;
        // SAFETY: First call queries required buffer length with null data pointer.
        let rc = unsafe {
            RegQueryValueExW(
                key.0,
                wide.as_ptr(),
                std::ptr::null(),
                &mut val_type,
                std::ptr::null_mut(),
                &mut size,
            )
        };
        if rc != ERROR_SUCCESS || size == 0 || size > 64 * 1024 {
            return None;
        }
        let mut buf = vec![0u8; size as usize];
        // SAFETY: `buf` has length `size` bytes matching the length queried above.
        let rc2 = unsafe {
            RegQueryValueExW(
                key.0,
                wide.as_ptr(),
                std::ptr::null(),
                &mut val_type,
                buf.as_mut_ptr(),
                &mut size,
            )
        };
        if rc2 != ERROR_SUCCESS {
            return None;
        }
        buf.truncate(size as usize);
        Some((val_type, buf))
    }

    fn query_bool_pref(key: &RegKeyGuard, pref_key: &str) -> Option<bool> {
        let name = unity_editor_pref_registry_name(pref_key);
        let (ty, buf) = query_raw_value(key, &name)?;
        if ty == REG_DWORD && buf.len() >= 4 {
            let n = u32::from_le_bytes([buf[0], buf[1], buf[2], buf[3]]);
            Some(n != 0)
        } else {
            None
        }
    }

    fn query_string_pref(key: &RegKeyGuard, pref_key: &str) -> Option<String> {
        let name = unity_editor_pref_registry_name(pref_key);
        let (ty, buf) = query_raw_value(key, &name)?;
        if ty == REG_BINARY {
            decode_unity_reg_string(&buf)
        } else if ty == REG_SZ && buf.len() >= 2 {
            let u16s: Vec<u16> = buf
                .as_chunks::<2>()
                .0
                .iter()
                .map(|&c| u16::from_le_bytes(c))
                .take_while(|&w| w != 0)
                .collect();
            let s = String::from_utf16_lossy(&u16s).trim().to_string();
            if s.is_empty() { None } else { Some(s) }
        } else {
            None
        }
    }

    fn set_bool_pref(key: &RegKeyGuard, pref_key: &str, value: bool) -> Result<(), i32> {
        let name = unity_editor_pref_registry_name(pref_key);
        let wide = to_wide_nul(&name);
        let raw: u32 = if value { 1 } else { 0 };
        let bytes = raw.to_le_bytes();
        // SAFETY: `wide` is NUL-terminated UTF-16 and `bytes` points to 4 valid bytes for `REG_DWORD`.
        let rc = unsafe {
            RegSetValueExW(
                key.0,
                wide.as_ptr(),
                0,
                REG_DWORD,
                bytes.as_ptr(),
                bytes.len() as u32,
            )
        };
        if rc == ERROR_SUCCESS { Ok(()) } else { Err(rc) }
    }

    #[cfg(test)]
    pub fn set_string_pref_for_test(subkey: &str, pref_key: &str, value: &str) -> Result<(), i32> {
        let Some(key) = open_subkey(subkey, KEY_QUERY_VALUE | KEY_SET_VALUE, true)? else {
            return Err(2);
        };
        let name = unity_editor_pref_registry_name(pref_key);
        let wide = to_wide_nul(&name);
        let mut bytes = value.as_bytes().to_vec();
        bytes.push(0);
        // SAFETY: `wide` is NUL-terminated UTF-16 and `bytes` is a valid byte slice.
        let rc = unsafe {
            RegSetValueExW(
                key.0,
                wide.as_ptr(),
                0,
                REG_BINARY,
                bytes.as_ptr(),
                bytes.len() as u32,
            )
        };
        if rc == ERROR_SUCCESS { Ok(()) } else { Err(rc) }
    }

    #[cfg(test)]
    pub fn delete_test_subkey(subkey: &str) {
        let wide = to_wide_nul(subkey);
        // SAFETY: `wide` is NUL-terminated UTF-16 under `HKEY_CURRENT_USER`.
        unsafe {
            let _ = RegDeleteTreeW(HKEY_CURRENT_USER, wide.as_ptr());
        }
    }

    pub fn read_prefs_from_subkey(subkey: &str) -> UnityMcpEditorPrefsSnapshot {
        let Ok(Some(key)) = open_subkey(subkey, KEY_QUERY_VALUE, false) else {
            return UnityMcpEditorPrefsSnapshot {
                detected: false,
                store: "windows_registry",
                ..Default::default()
            };
        };
        let auto_start_on_load = query_bool_pref(&key, PREF_AUTO_START_ON_LOAD);
        let use_http_transport = query_bool_pref(&key, PREF_USE_HTTP_TRANSPORT);
        let http_server_launch_confirmed = query_bool_pref(&key, PREF_HTTP_SERVER_LAUNCH_CONFIRMED);
        let http_url = query_string_pref(&key, PREF_HTTP_URL);
        let mcp_endpoint = http_url.as_deref().and_then(normalize_mcp_endpoint_from_base);
        UnityMcpEditorPrefsSnapshot {
            detected: true,
            store: "windows_registry",
            auto_start_on_load,
            use_http_transport,
            http_server_launch_confirmed,
            http_url,
            mcp_endpoint,
        }
    }

    pub fn ensure_auto_start_in_subkey(subkey: &str, create_if_missing: bool) -> UnityAutoStartStoreOutcome {
        let key = match open_subkey(subkey, KEY_QUERY_VALUE | KEY_SET_VALUE, create_if_missing) {
            Ok(Some(k)) => k,
            Ok(None) => return UnityAutoStartStoreOutcome::StoreUnavailable,
            Err(rc) => {
                return UnityAutoStartStoreOutcome::Error(format!(
                    "打开 Unity EditorPrefs 注册表失败（Win32 error {rc}）"
                ));
            }
        };

        let mut updated = Vec::new();
        for pref_key in [
            PREF_AUTO_START_ON_LOAD,
            PREF_USE_HTTP_TRANSPORT,
            PREF_HTTP_SERVER_LAUNCH_CONFIRMED,
        ] {
            if query_bool_pref(&key, pref_key) != Some(true) {
                if let Err(rc) = set_bool_pref(&key, pref_key, true) {
                    return UnityAutoStartStoreOutcome::Error(format!(
                        "写入 Unity EditorPrefs {pref_key} 失败（Win32 error {rc}）"
                    ));
                }
                updated.push(pref_key);
            }
        }

        if updated.is_empty() {
            UnityAutoStartStoreOutcome::AlreadyEnabled
        } else {
            UnityAutoStartStoreOutcome::Updated(updated)
        }
    }
}

/// Read Unity MCP EditorPrefs directly from the OS preference store (Windows Registry).
pub fn read_unity_mcp_editor_prefs() -> UnityMcpEditorPrefsSnapshot {
    #[cfg(windows)]
    {
        win_reg::read_prefs_from_subkey(win_reg::UNITY_EDITOR_PREFS_SUBKEY)
    }
    #[cfg(not(windows))]
    {
        UnityMcpEditorPrefsSnapshot {
            detected: false,
            store: "unsupported",
            ..Default::default()
        }
    }
}

/// Return the MCP endpoint configured in Unity EditorPrefs (`MCPForUnity.HttpUrl`), cached briefly
/// to keep frequent endpoint resolution fast.
pub fn cached_detected_mcp_endpoint() -> Option<String> {
    {
        let cache = ENDPOINT_CACHE.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(at) = cache.fetched_at {
            if at.elapsed() < ENDPOINT_CACHE_TTL {
                return cache.endpoint.clone();
            }
        }
    }
    let endpoint = read_unity_mcp_editor_prefs().mcp_endpoint;
    let mut cache = ENDPOINT_CACHE.lock().unwrap_or_else(|e| e.into_inner());
    cache.fetched_at = Some(Instant::now());
    cache.endpoint = endpoint.clone();
    endpoint
}

/// Directly ensure `MCPForUnity.AutoStartOnLoad`, `MCPForUnity.UseHttpTransport`, and
/// `MCPForUnity.HttpServerLaunchConfirmed` are enabled in the local Unity EditorPrefs store.
/// Idempotent: performs zero writes if already enabled.
pub fn ensure_unity_mcp_auto_start_in_store(create_if_missing: bool) -> UnityAutoStartStoreOutcome {
    #[cfg(windows)]
    {
        win_reg::ensure_auto_start_in_subkey(win_reg::UNITY_EDITOR_PREFS_SUBKEY, create_if_missing)
    }
    #[cfg(not(windows))]
    {
        let _ = create_if_missing;
        UnityAutoStartStoreOutcome::StoreUnavailable
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unity_editor_pref_registry_names_match_real_unity_djb2_xor_hashes() {
        assert_eq!(
            unity_editor_pref_registry_name(PREF_AUTO_START_ON_LOAD),
            "MCPForUnity.AutoStartOnLoad_h2539145689"
        );
        assert_eq!(
            unity_editor_pref_registry_name(PREF_USE_HTTP_TRANSPORT),
            "MCPForUnity.UseHttpTransport_h3850471145"
        );
        assert_eq!(
            unity_editor_pref_registry_name(PREF_HTTP_SERVER_LAUNCH_CONFIRMED),
            "MCPForUnity.HttpServerLaunchConfirmed_h3386201794"
        );
        assert_eq!(
            unity_editor_pref_registry_name(PREF_HTTP_URL),
            "MCPForUnity.HttpUrl_h1802602754"
        );
    }

    #[test]
    fn normalize_mcp_endpoint_from_base_appends_mcp_and_rejects_bad_urls() {
        assert_eq!(
            normalize_mcp_endpoint_from_base("http://127.0.0.1:8080"),
            Some("http://127.0.0.1:8080/mcp".to_string())
        );
        assert_eq!(
            normalize_mcp_endpoint_from_base("http://127.0.0.1:8090/"),
            Some("http://127.0.0.1:8090/mcp".to_string())
        );
        assert_eq!(
            normalize_mcp_endpoint_from_base("http://127.0.0.1:8090/mcp"),
            Some("http://127.0.0.1:8090/mcp".to_string())
        );
        assert_eq!(
            normalize_mcp_endpoint_from_base("http://[::1]:8080"),
            Some("http://[::1]:8080/mcp".to_string())
        );
        assert_eq!(normalize_mcp_endpoint_from_base("http://user:pass@127.0.0.1:8080"), None);
        assert_eq!(normalize_mcp_endpoint_from_base("ftp://127.0.0.1:8080"), None);
        assert_eq!(normalize_mcp_endpoint_from_base("   "), None);
    }

    #[test]
    fn decode_unity_reg_string_trims_nul_terminator() {
        let raw = b"http://127.0.0.1:8080\0";
        assert_eq!(
            decode_unity_reg_string(raw),
            Some("http://127.0.0.1:8080".to_string())
        );
        assert_eq!(decode_unity_reg_string(b"\0"), None);
    }

    #[cfg(windows)]
    #[test]
    fn windows_registry_round_trip_uses_isolated_test_subkey() {
        let subkey = format!(
            r"Software\AssetVaultTest\UnityEditorPrefs_{}",
            std::process::id()
        );
        win_reg::delete_test_subkey(&subkey);

        // Missing key without create_if_missing returns StoreUnavailable.
        assert_eq!(
            win_reg::ensure_auto_start_in_subkey(&subkey, false),
            UnityAutoStartStoreOutcome::StoreUnavailable
        );
        let missing = win_reg::read_prefs_from_subkey(&subkey);
        assert!(!missing.detected);

        // Creating + writing enables all 3 keys, then second call is idempotent (AlreadyEnabled).
        let first = win_reg::ensure_auto_start_in_subkey(&subkey, true);
        assert_eq!(
            first,
            UnityAutoStartStoreOutcome::Updated(vec![
                PREF_AUTO_START_ON_LOAD,
                PREF_USE_HTTP_TRANSPORT,
                PREF_HTTP_SERVER_LAUNCH_CONFIRMED,
            ])
        );
        assert_eq!(
            win_reg::ensure_auto_start_in_subkey(&subkey, false),
            UnityAutoStartStoreOutcome::AlreadyEnabled
        );

        // Binary UTF-8 URL value round-trip matches Unity's exact format.
        win_reg::set_string_pref_for_test(&subkey, PREF_HTTP_URL, "http://127.0.0.1:8095")
            .expect("write test http url");
        let snap = win_reg::read_prefs_from_subkey(&subkey);
        assert!(snap.detected);
        assert_eq!(snap.auto_start_on_load, Some(true));
        assert_eq!(snap.use_http_transport, Some(true));
        assert_eq!(snap.http_server_launch_confirmed, Some(true));
        assert_eq!(snap.http_url.as_deref(), Some("http://127.0.0.1:8095"));
        assert_eq!(
            snap.mcp_endpoint.as_deref(),
            Some("http://127.0.0.1:8095/mcp")
        );

        win_reg::delete_test_subkey(&subkey);
        win_reg::delete_test_subkey(r"Software\AssetVaultTest");
    }
}
