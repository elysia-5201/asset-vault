use crate::error::{AppError, AppResult};
use once_cell::sync::Lazy;
use regex::Regex;
use reqwest::Client;
use serde::{Deserialize, Serialize};
use std::sync::{Arc, RwLock};
use std::time::Duration;

static BOOTH_ID_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"(?i)(?:booth\.pm/(?:[a-z-]+/)?items/|^\s*)([1-9][0-9]{4,11})(?:[/?#\s]|$)").unwrap());

static BOOTH_ABS_URL_ID_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r#"(?i)https?://(?:[a-z0-9-]+\.)?booth\.pm/(?:[a-z]{2}(?:-[a-z]{2})?/)?items/([1-9][0-9]{4,11})(?:[^0-9]|$)"#).unwrap());

static BOOTH_SEARCH_HREF_ID_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r#"(?i)href=["'](?:https?://(?:[a-z0-9-]+\.)?booth\.pm)?/(?:[a-z]{2}(?:-[a-z]{2})?/)?items/([1-9][0-9]{4,11})(?:[^0-9]|$)"#).unwrap());

const MAX_BOOTH_BODY_BYTES: usize = 2 * 1024 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BoothItemMeta {
    pub item_id: String,
    pub canonical_url: String,
    pub title: String,
    pub description: Option<String>,
    pub shop_name: Option<String>,
    pub author: Option<String>,
    pub category_name: Option<String>,
    pub price: Option<String>,
    pub tags: Vec<String>,
    pub images: Vec<String>,
    pub files: Vec<BoothFileMeta>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BoothFileMeta {
    pub name: String,
    pub url: Option<String>,
    pub size_text: Option<String>,
}

pub fn extract_booth_id(input: &str) -> Option<String> {
    BOOTH_ID_RE
        .captures(input.trim())
        .and_then(|c| c.get(1))
        .map(|m| m.as_str().to_string())
}

/// Extract all unique BOOTH item IDs from URLs or text (e.g. README, .url, .webloc).
pub fn extract_all_booth_ids(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for cap in BOOTH_ABS_URL_ID_RE.captures_iter(text) {
        if let Some(m) = cap.get(1) {
            let id = m.as_str().to_string();
            if seen.insert(id.clone()) {
                out.push(id);
            }
        }
    }
    out
}

/// Parse candidate BOOTH item IDs from a BOOTH search HTML page.
pub fn parse_booth_search_item_ids(html: &str, max_results: usize) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for cap in BOOTH_SEARCH_HREF_ID_RE.captures_iter(html) {
        if let Some(m) = cap.get(1) {
            let id = m.as_str().to_string();
            if seen.insert(id.clone()) {
                out.push(id);
                if out.len() >= max_results {
                    break;
                }
            }
        }
    }
    out
}

pub fn is_allowed_booth_url(raw: &str) -> bool {
    let Ok(u) = url::Url::parse(raw) else { return false; };
    if u.scheme() != "https" {
        return false;
    }
    let Some(host) = u.host_str() else { return false; };
    let h = host.to_ascii_lowercase();
    h == "booth.pm" || h.ends_with(".booth.pm") || h == "pximg.net" || h.ends_with(".pximg.net")
}

fn is_supported_proxy_scheme(raw: &str) -> bool {
    let lower = raw.trim().to_ascii_lowercase();
    lower.starts_with("http://")
        || lower.starts_with("https://")
        || lower.starts_with("socks5://")
        || lower.starts_with("socks5h://")
}

#[cfg(target_os = "windows")]
fn parse_windows_proxy_server(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.contains('=') {
        let mut https_val: Option<String> = None;
        let mut http_val: Option<String> = None;
        let mut socks_val: Option<String> = None;
        for part in trimmed.split(';') {
            let part = part.trim();
            if part.is_empty() {
                continue;
            }
            let Some((k, v)) = part.split_once('=') else {
                continue;
            };
            let val = v.trim();
            if val.is_empty() {
                continue;
            }
            match k.trim().to_ascii_lowercase().as_str() {
                "https" => {
                    https_val = Some(if is_supported_proxy_scheme(val) {
                        val.to_string()
                    } else {
                        format!("http://{val}")
                    });
                }
                "http" => {
                    http_val = Some(if is_supported_proxy_scheme(val) {
                        val.to_string()
                    } else {
                        format!("http://{val}")
                    });
                }
                "socks" => {
                    socks_val = Some(if is_supported_proxy_scheme(val) {
                        val.to_string()
                    } else {
                        format!("socks5h://{val}")
                    });
                }
                _ => {}
            }
        }
        https_val.or(http_val).or(socks_val)
    } else if is_supported_proxy_scheme(trimmed) {
        Some(trimmed.to_string())
    } else {
        Some(format!("http://{trimmed}"))
    }
}

pub fn detect_system_proxy() -> Option<String> {
    for var in [
        "HTTPS_PROXY",
        "https_proxy",
        "HTTP_PROXY",
        "http_proxy",
        "ALL_PROXY",
        "all_proxy",
    ] {
        if let Ok(val) = std::env::var(var) {
            let trimmed = val.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_string());
            }
        }
    }
    #[cfg(windows)]
    {
        use winreg::enums::HKEY_CURRENT_USER;
        use winreg::RegKey;
        let hkcu = RegKey::predef(HKEY_CURRENT_USER);
        if let Ok(key) = hkcu.open_subkey(r"Software\Microsoft\Windows\CurrentVersion\Internet Settings") {
            let enabled: u32 = key.get_value("ProxyEnable").unwrap_or(0);
            if enabled == 1 {
                if let Ok(server) = key.get_value::<String, _>("ProxyServer") {
                    return parse_windows_proxy_server(&server);
                }
            }
        }
    }
    None
}

fn build_http_client(proxy: Option<&str>) -> AppResult<Client> {
    let mut b = Client::builder()
        .user_agent("AssetVault/0.8 (Desktop; +https://github.com)")
        .timeout(Duration::from_secs(20))
        .connect_timeout(Duration::from_secs(10))
        .redirect(reqwest::redirect::Policy::none());
    if let Some(p) = proxy.map(str::trim).filter(|s| !s.is_empty()) {
        let parsed = reqwest::Proxy::all(p)
            .map_err(|e| AppError::invalid(format!("代理地址无效: {e}")))?;
        b = b.proxy(parsed);
    } else {
        b = b.no_proxy();
    }
    b.build()
        .map_err(|e| AppError::internal(format!("创建 HTTP 客户端失败: {e}")))
}

#[derive(Clone)]
pub struct BoothClient {
    http: Arc<RwLock<Client>>,
    proxy_mode: Arc<RwLock<String>>,
    proxy_url: Arc<RwLock<Option<String>>>,
    effective_proxy: Arc<RwLock<Option<String>>>,
}

impl BoothClient {
    pub fn new(proxy_url: Option<&str>) -> Self {
        let clean = proxy_url.map(str::trim).filter(|s| !s.is_empty());
        let http = build_http_client(clean).unwrap_or_else(|_| Client::new());
        let (mode, eff) = if let Some(p) = clean {
            ("manual".to_string(), Some(p.to_string()))
        } else {
            ("direct".to_string(), None)
        };
        Self {
            http: Arc::new(RwLock::new(http)),
            proxy_mode: Arc::new(RwLock::new(mode)),
            proxy_url: Arc::new(RwLock::new(eff.clone())),
            effective_proxy: Arc::new(RwLock::new(eff)),
        }
    }

    pub fn from_env() -> Self {
        let detected = detect_system_proxy();
        let http = build_http_client(detected.as_deref()).unwrap_or_else(|_| Client::new());
        Self {
            http: Arc::new(RwLock::new(http)),
            proxy_mode: Arc::new(RwLock::new("system".to_string())),
            proxy_url: Arc::new(RwLock::new(None)),
            effective_proxy: Arc::new(RwLock::new(detected)),
        }
    }

    pub fn reload_proxy(&self, mode: &str, manual_url: Option<&str>) -> AppResult<Option<String>> {
        let mode_norm = match mode.trim().to_ascii_lowercase().as_str() {
            "direct" => "direct",
            "manual" => "manual",
            _ => "system",
        };
        let stored_url = manual_url
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| s.to_string());
        let (new_client, effective) = match mode_norm {
            "direct" => (build_http_client(None)?, None),
            "manual" => {
                let Some(ref raw) = stored_url else {
                    return Err(AppError::invalid("手动代理模式需要填写代理地址"));
                };
                if !is_supported_proxy_scheme(raw) {
                    return Err(AppError::invalid(
                        "代理地址必须以 http://、https://、socks5:// 或 socks5h:// 开头",
                    ));
                }
                let parsed = url::Url::parse(raw)
                    .map_err(|e| AppError::invalid(format!("代理地址格式无效: {e}")))?;
                if parsed.host_str().map(|s| s.is_empty()).unwrap_or(true) {
                    return Err(AppError::invalid("代理地址缺少主机名"));
                }
                (build_http_client(Some(raw))?, Some(raw.clone()))
            }
            _ => {
                let detected = detect_system_proxy();
                let client = build_http_client(detected.as_deref())?;
                (client, detected)
            }
        };
        *self.http.write().unwrap_or_else(|e| e.into_inner()) = new_client;
        *self.proxy_mode.write().unwrap_or_else(|e| e.into_inner()) = mode_norm.to_string();
        *self.proxy_url.write().unwrap_or_else(|e| e.into_inner()) = stored_url;
        *self.effective_proxy.write().unwrap_or_else(|e| e.into_inner()) = effective.clone();
        Ok(effective)
    }

    pub fn client(&self) -> Client {
        self.http.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub fn http(&self) -> Client {
        self.client()
    }

    pub fn effective_proxy(&self) -> Option<String> {
        self.effective_proxy.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub fn proxy_mode(&self) -> String {
        self.proxy_mode.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub fn proxy_url(&self) -> Option<String> {
        self.proxy_url.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub async fn fetch_item(&self, item_id: &str) -> AppResult<BoothItemMeta> {
        self.fetch_item_at("https://booth.pm", item_id).await
    }

    pub async fn fetch_item_at(&self, base_url: &str, item_id: &str) -> AppResult<BoothItemMeta> {
        let item_id = item_id.trim();
        if item_id.is_empty() || item_id.len() > 16 || !item_id.chars().all(|c| c.is_ascii_digit()) {
            return Err(AppError::invalid("无效的 BOOTH 商品编号"));
        }
        let base = base_url.trim_end_matches('/');
        let canonical_url = format!("https://booth.pm/ja/items/{item_id}");
        let json_url = format!("{base}/ja/items/{item_id}.json");
        let resp = self
            .client()
            .get(&json_url)
            .header("Accept", "application/json")
            .send()
            .await
            .map_err(|e| AppError::upstream(format!("BOOTH 请求失败: {e}")))?;
        let status = resp.status().as_u16();
        if status == 404 {
            return Err(AppError::not_found(format!("BOOTH 商品 #{item_id} 不存在或已下架 (HTTP 404)")));
        }
        if status == 429 {
            return Err(AppError::new("RATE_LIMITED", "BOOTH 请求触发限流，请稍后重试", 429));
        }
        if !resp.status().is_success() {
            return Err(AppError::upstream(format!("BOOTH 返回 HTTP {status}")));
        }
        let bytes = read_bounded_body(resp, MAX_BOOTH_BODY_BYTES).await?;
        let v: serde_json::Value = serde_json::from_slice(&bytes)
            .map_err(|e| AppError::upstream(format!("BOOTH JSON 解析失败: {e}")))?;
        let title = v.get("name").and_then(|x| x.as_str()).unwrap_or("").to_string();
        let description = v.get("description").and_then(|x| x.as_str()).map(|s| s.to_string());
        let shop_name = v.pointer("/shop/name").and_then(|x| x.as_str()).map(|s| s.to_string());
        let category_name = v.pointer("/category/name").and_then(|x| x.as_str()).map(|s| s.to_string());
        let price = v.get("price").and_then(|x| x.as_str()).map(|s| s.to_string());
        let tags = v
            .get("tags")
            .and_then(|x| x.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|t| t.get("name").and_then(|n| n.as_str()).map(|s| s.to_string()))
                    .collect()
            })
            .unwrap_or_default();
        let images = v
            .get("images")
            .and_then(|x| x.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|img| {
                        img.get("original")
                            .or_else(|| img.get("resized"))
                            .and_then(|u| u.as_str())
                            .filter(|s| is_allowed_booth_url(s))
                            .map(|s| s.to_string())
                    })
                    .collect()
            })
            .unwrap_or_default();
        let mut files = Vec::new();
        if let Some(vars) = v.get("variations").and_then(|x| x.as_array()) {
            for var in vars {
                if let Some(dls) = var.get("downloadable").and_then(|x| x.get("no_musics")).and_then(|x| x.as_array()) {
                    for dl in dls {
                        if let Some(name) = dl.get("file_name").and_then(|x| x.as_str()) {
                            files.push(BoothFileMeta {
                                name: name.to_string(),
                                url: dl.get("url").and_then(|x| x.as_str()).map(|s| s.to_string()),
                                size_text: None,
                            });
                        }
                    }
                }
            }
        }
        Ok(BoothItemMeta {
            item_id: item_id.to_string(),
            canonical_url,
            title,
            description,
            shop_name: shop_name.clone(),
            author: shop_name,
            category_name,
            price,
            tags,
            images,
            files,
        })
    }

    pub async fn search_item_ids(&self, query: &str, max_results: usize) -> AppResult<Vec<String>> {
        self.search_item_ids_at("https://booth.pm", query, max_results).await
    }

    pub async fn search_item_ids_at(
        &self,
        base_url: &str,
        query: &str,
        max_results: usize,
    ) -> AppResult<Vec<String>> {
        let q = query.trim();
        if q.is_empty() || max_results == 0 {
            return Ok(Vec::new());
        }
        let base = base_url.trim_end_matches('/');
        let mut target = url::Url::parse(&format!("{base}/ja/search/"))
            .map_err(|e| AppError::internal(format!("构造 BOOTH 搜索 URL 失败: {e}")))?;
        target
            .path_segments_mut()
            .map_err(|_| AppError::internal("BOOTH 搜索 URL 不可拼接路径"))?
            .pop_if_empty()
            .push(q);
        target.set_query(Some("sort=new"));
        let resp = self
            .client()
            .get(target)
            .header("Accept", "text/html,application/xhtml+xml")
            .send()
            .await
            .map_err(|e| AppError::upstream(format!("BOOTH 搜索请求失败: {e}")))?;
        let status = resp.status().as_u16();
        if status == 429 {
            return Err(AppError::new("RATE_LIMITED", "BOOTH 搜索触发限流，请稍后重试", 429));
        }
        if !resp.status().is_success() {
            return Err(AppError::upstream(format!("BOOTH 搜索返回 HTTP {status}")));
        }
        let bytes = read_bounded_body(resp, MAX_BOOTH_BODY_BYTES).await?;
        let html = String::from_utf8_lossy(&bytes);
        Ok(parse_booth_search_item_ids(&html, max_results))
    }
}

async fn read_bounded_body(mut resp: reqwest::Response, max_bytes: usize) -> AppResult<Vec<u8>> {
    if resp.content_length().unwrap_or(0) > max_bytes as u64 {
        return Err(AppError::upstream("BOOTH 响应体积超出安全上限"));
    }
    let mut out = Vec::new();
    while let Some(chunk) = resp
        .chunk()
        .await
        .map_err(|e| AppError::upstream(format!("读取 BOOTH 响应失败: {e}")))?
    {
        if out.len() + chunk.len() > max_bytes {
            return Err(AppError::upstream("BOOTH 响应体积超出安全上限"));
        }
        out.extend_from_slice(&chunk);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extract_all_booth_ids_dedups_and_handles_locales() {
        let txt = "See https://booth.pm/ja/items/6747912 and https://booth.pm/en/items/6747912?ref=x plus https://booth.pm/zh-cn/items/1234567! Ignore https://evil.example/items/9999999.";
        assert_eq!(extract_all_booth_ids(txt), vec!["6747912", "1234567"]);
    }

    #[test]
    fn parse_booth_search_item_ids_respects_limit_and_dedups() {
        let html = r#"
            <a href="https://booth.pm/ja/items/5551111">Item A</a>
            <a href="/ja/items/5551111">Item A dup</a>
            <a href="/en/items/6662222">Item B</a>
            <a href="https://shop.booth.pm/items/7773333">Item C</a>
        "#;
        assert_eq!(parse_booth_search_item_ids(html, 2), vec!["5551111", "6662222"]);
    }
}
