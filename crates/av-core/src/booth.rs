use crate::error::{AppError, AppResult};
use once_cell::sync::Lazy;
use regex::Regex;
use reqwest::Client;
use serde::{Deserialize, Serialize};
use std::time::Duration;

static BOOTH_ID_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"(?i)(?:booth\.pm/(?:[a-z-]+/)?items/|^\s*)([1-9][0-9]{4,11})(?:[/?#\s]|$)").unwrap());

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

pub fn is_allowed_booth_url(raw: &str) -> bool {
    let Ok(u) = url::Url::parse(raw) else { return false; };
    if u.scheme() != "https" {
        return false;
    }
    let Some(host) = u.host_str() else { return false; };
    let h = host.to_ascii_lowercase();
    h == "booth.pm" || h.ends_with(".booth.pm") || h == "pximg.net" || h.ends_with(".pximg.net")
}

#[derive(Clone)]
pub struct BoothClient {
    http: Client,
}

impl BoothClient {
    pub fn new(proxy_url: Option<&str>) -> Self {
        let mut b = Client::builder()
            .user_agent("AssetVault/0.8 (Desktop; +https://github.com)")
            .timeout(Duration::from_secs(20))
            .connect_timeout(Duration::from_secs(10))
            .redirect(reqwest::redirect::Policy::none());
        if let Some(p) = proxy_url.filter(|s| !s.trim().is_empty()) {
            if let Ok(proxy) = reqwest::Proxy::all(p) {
                b = b.proxy(proxy);
            }
        }
        let http = b.build().unwrap_or_else(|_| Client::new());
        Self { http }
    }

    pub fn from_env() -> Self {
        let proxy = std::env::var("HTTPS_PROXY")
            .or_else(|_| std::env::var("https_proxy"))
            .or_else(|_| std::env::var("HTTP_PROXY"))
            .or_else(|_| std::env::var("http_proxy"))
            .or_else(|_| std::env::var("ALL_PROXY"))
            .or_else(|_| std::env::var("all_proxy"))
            .ok();
        Self::new(proxy.as_deref())
    }

    pub fn http(&self) -> &Client {
        &self.http
    }

    pub async fn fetch_item(&self, item_id: &str) -> AppResult<BoothItemMeta> {
        let canonical_url = format!("https://booth.pm/ja/items/{item_id}");
        let json_url = format!("https://booth.pm/ja/items/{item_id}.json");
        let resp = self
            .http
            .get(&json_url)
            .header("Accept", "application/json")
            .send()
            .await
            .map_err(|e| AppError::upstream(format!("BOOTH 请求失败: {e}")))?;
        let status = resp.status().as_u16();
        if status == 404 {
            return Err(AppError::not_found(format!("BOOTH 商品 #{item_id} 不存在或已下架 (HTTP 404)")));
        }
        if !resp.status().is_success() {
            return Err(AppError::upstream(format!("BOOTH 返回 HTTP {status}")));
        }
        let v: serde_json::Value = resp
            .json()
            .await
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
}
