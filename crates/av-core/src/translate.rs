use crate::error::{AppError, AppResult};
use serde_json::{json, Value};
use std::time::Duration;

const GOOGLE_CLIENTS5_URL: &str = "https://clients5.google.com/translate_a/t";
const GOOGLE_SINGLE_URL: &str = "https://translate.googleapis.com/translate_a/single";
const BROWSER_USER_AGENT: &str =
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";
const GOOGLE_CHUNK_MAX_CHARS: usize = 550;
const OPENAI_CHUNK_MAX_CHARS: usize = 3500;

/// Normalize a user-supplied translation target language code.
/// Supported canonical codes: "zh-CN", "zh-TW", "en", "ja", "ko".
pub fn normalize_target_lang(raw: &str) -> &'static str {
    let lower = raw.trim().to_ascii_lowercase();
    match lower.as_str() {
        "zh-tw" | "zh-hk" | "zh-hant" => "zh-TW",
        "en" | "en-us" | "en-gb" => "en",
        "ja" | "ja-jp" | "jp" => "ja",
        "ko" | "ko-kr" | "kr" => "ko",
        _ => "zh-CN",
    }
}

fn target_lang_prompt_name(lang: &str) -> &'static str {
    match normalize_target_lang(lang) {
        "zh-TW" => "Traditional Chinese (繁體中文)",
        "en" => "English",
        "ja" => "Japanese (日本語)",
        "ko" => "Korean (한국어)",
        _ => "Simplified Chinese (简体中文)",
    }
}

fn build_system_prompt(target_lang: &str, is_description: bool) -> String {
    let lang_name = target_lang_prompt_name(target_lang);
    if is_description {
        format!(
            "You are a VRChat/BOOTH asset library translator. Translate the user's product description into clear, natural {lang_name}. Preserve line breaks, URLs, and Unity/VRChat technical terms (such as BlendShape, PhysBone, lilToon, Modular Avatar, Prefab). Output only the translated text."
        )
    } else {
        format!(
            "You are a VRChat/BOOTH asset library translator. Translate the user's product title into concise, natural {lang_name}. Keep brand names, avatar names, version numbers, and technical terms (lilToon, MA, VRChat). Output only the translated text without quotes or explanations."
        )
    }
}

#[derive(Debug, Clone)]
pub struct TranslateConfig {
    pub provider: String, // "google" | "openai"
    pub api_base: String,
    pub api_key: String,
    pub model: String,
    pub target_lang: String, // "zh-CN" | "zh-TW" | "en" | "ja" | "ko"
}

impl Default for TranslateConfig {
    fn default() -> Self {
        Self {
            provider: "google".to_string(),
            api_base: String::new(),
            api_key: String::new(),
            model: String::new(),
            target_lang: "zh-CN".to_string(),
        }
    }
}

pub fn needs_translation(text: &str, target_lang: &str) -> bool {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return false;
    }

    let mut cjk = 0usize;
    let mut kana = 0usize;
    let mut hangul = 0usize;
    let mut ascii_alpha = 0usize;

    for c in trimmed.chars() {
        if matches!(
            c,
            '\u{3040}'..='\u{309F}' // Hiragana
                | '\u{30A0}'..='\u{30FF}' // Katakana
                | '\u{FF65}'..='\u{FF9F}' // Halfwidth Katakana
        ) {
            kana += 1;
        } else if matches!(c, '\u{AC00}'..='\u{D7AF}' | '\u{1100}'..='\u{11FF}') {
            hangul += 1;
        } else if matches!(c, '\u{4E00}'..='\u{9FFF}') {
            cjk += 1;
        } else if c.is_ascii_alphabetic() {
            ascii_alpha += 1;
        }
    }

    match normalize_target_lang(target_lang) {
        "zh-CN" | "zh-TW" => {
            if kana > 0 || hangul > 0 {
                return true;
            }
            ascii_alpha >= 3 && cjk * 2 < ascii_alpha
        }
        "en" => cjk > 0 || kana > 0 || hangul > 0,
        "ja" => {
            // If it already has Kana, assume Japanese (unless mostly English/Korean)
            if kana > 0 {
                return hangul > 0 || (ascii_alpha >= 12 && ascii_alpha > (kana + cjk) * 3);
            }
            cjk > 0 || hangul > 0 || ascii_alpha >= 3
        }
        "ko" => {
            if hangul > 0 {
                return false;
            }
            cjk > 0 || kana > 0 || ascii_alpha >= 3
        }
        _ => true,
    }
}

pub fn needs_zh_translation(text: &str) -> bool {
    needs_translation(text, "zh-CN")
}

fn split_into_chunks(text: &str, max_chars: usize) -> Vec<String> {
    if text.is_empty() {
        return Vec::new();
    }
    let limit = max_chars.max(1);
    let mut chunks = Vec::new();
    let mut current = String::new();
    let mut current_chars = 0usize;

    for line in text.split('\n') {
        let line_chars = line.chars().count();
        if line_chars > limit {
            if !current.is_empty() {
                chunks.push(std::mem::take(&mut current));
                current_chars = 0;
            }
            let mut slice_start = 0usize;
            let mut count = 0usize;
            for (idx, _) in line.char_indices() {
                if count == limit {
                    chunks.push(line[slice_start..idx].to_string());
                    slice_start = idx;
                    count = 0;
                }
                count += 1;
            }
            if slice_start < line.len() {
                chunks.push(line[slice_start..].to_string());
            }
            continue;
        }

        if current.is_empty() {
            current.push_str(line);
            current_chars = line_chars;
        } else if current_chars + 1 + line_chars <= limit {
            current.push('\n');
            current.push_str(line);
            current_chars += 1 + line_chars;
        } else {
            chunks.push(std::mem::take(&mut current));
            current.push_str(line);
            current_chars = line_chars;
        }
    }

    if !current.is_empty() {
        chunks.push(current);
    }
    chunks
}

pub fn build_openai_endpoint(api_base: &str) -> String {
    let base = api_base.trim().trim_end_matches('/');
    if base.ends_with("/chat/completions") {
        return base.to_string();
    }
    if let Ok(parsed) = url::Url::parse(base) {
        let p = parsed.path().trim_matches('/');
        if !p.is_empty() {
            return format!("{base}/chat/completions");
        }
    }
    format!("{base}/v1/chat/completions")
}

async fn translate_clients5_batch(
    client: &reqwest::Client,
    texts: &[&str],
    target_lang: &str,
) -> AppResult<Vec<String>> {
    if texts.is_empty() {
        return Ok(Vec::new());
    }
    let tl = normalize_target_lang(target_lang);
    let mut query_pairs: Vec<(&str, &str)> = Vec::with_capacity(texts.len() + 3);
    query_pairs.push(("client", "dict-chrome-ex"));
    query_pairs.push(("sl", "auto"));
    query_pairs.push(("tl", tl));
    for t in texts {
        query_pairs.push(("q", *t));
    }

    let resp = client
        .get(GOOGLE_CLIENTS5_URL)
        .header(reqwest::header::USER_AGENT, BROWSER_USER_AGENT)
        .query(&query_pairs)
        .timeout(Duration::from_secs(20))
        .send()
        .await
        .map_err(|e| AppError::upstream(format!("翻译请求失败: {e}")))?;

    let status = resp.status();
    if status == reqwest::StatusCode::TOO_MANY_REQUESTS {
        return Err(AppError::new(
            "RATE_LIMITED",
            "翻译接口触发限流，请稍后再试",
            429,
        ));
    }
    if !status.is_success() {
        return Err(AppError::upstream(format!(
            "翻译接口返回异常状态: HTTP {}",
            status.as_u16()
        )));
    }

    let val: Value = resp
        .json()
        .await
        .map_err(|e| AppError::upstream(format!("翻译响应解析失败: {e}")))?;

    let arr = val
        .as_array()
        .ok_or_else(|| AppError::upstream("翻译响应格式异常"))?;
    let mut out = Vec::with_capacity(texts.len());
    for item in arr {
        if let Some(s) = item.as_str() {
            out.push(s.to_string());
        } else if let Some(s) = item.get(0).and_then(|v| v.as_str()) {
            out.push(s.to_string());
        } else {
            return Err(AppError::upstream("翻译响应条目格式异常"));
        }
    }
    if out.len() != texts.len() {
        return Err(AppError::upstream(format!(
            "批量翻译条目数量不匹配（期望 {}，返回 {}）",
            texts.len(),
            out.len()
        )));
    }
    Ok(out)
}

async fn translate_google_single_get(
    client: &reqwest::Client,
    client_param: &str,
    chunk: &str,
    target_lang: &str,
) -> AppResult<String> {
    let tl = normalize_target_lang(target_lang);
    let resp = client
        .get(GOOGLE_SINGLE_URL)
        .header(reqwest::header::USER_AGENT, BROWSER_USER_AGENT)
        .query(&[
            ("client", client_param),
            ("sl", "auto"),
            ("tl", tl),
            ("dt", "t"),
            ("q", chunk),
        ])
        .timeout(Duration::from_secs(20))
        .send()
        .await
        .map_err(|e| AppError::upstream(format!("翻译请求失败: {e}")))?;

    let status = resp.status();
    if status == reqwest::StatusCode::TOO_MANY_REQUESTS {
        return Err(AppError::new(
            "RATE_LIMITED",
            "翻译接口触发限流，请稍后再试",
            429,
        ));
    }
    if !status.is_success() {
        return Err(AppError::upstream(format!(
            "翻译接口返回异常状态: HTTP {}",
            status.as_u16()
        )));
    }

    let val: Value = resp
        .json()
        .await
        .map_err(|e| AppError::upstream(format!("翻译响应解析失败: {e}")))?;

    let segments = val
        .get(0)
        .and_then(|v| v.as_array())
        .ok_or_else(|| AppError::upstream("翻译响应格式异常"))?;

    let mut out = String::new();
    for seg in segments {
        if let Some(s) = seg.get(0).and_then(|v| v.as_str()) {
            out.push_str(s);
        }
    }
    Ok(out)
}

async fn translate_google_chunk(
    client: &reqwest::Client,
    chunk: &str,
    target_lang: &str,
) -> AppResult<String> {
    // 1) Primary: clients5 dict-chrome-ex (GET, avoids translate.googleapis.com POST anti-bot 429)
    if let Ok(mut list) = translate_clients5_batch(client, &[chunk], target_lang).await {
        if let Some(first) = list.pop() {
            if !first.trim().is_empty() {
                return Ok(first);
            }
        }
    }
    // 2) Fallback 1: translate.googleapis.com with client=dict-chrome-ex (GET)
    if let Ok(res) = translate_google_single_get(client, "dict-chrome-ex", chunk, target_lang).await
    {
        if !res.trim().is_empty() {
            return Ok(res);
        }
    }
    // 3) Fallback 2: translate.googleapis.com with client=gtx (GET)
    translate_google_single_get(client, "gtx", chunk, target_lang).await
}

async fn translate_openai_chunk(
    client: &reqwest::Client,
    cfg: &TranslateConfig,
    chunk: &str,
    is_description: bool,
) -> AppResult<String> {
    let endpoint = build_openai_endpoint(&cfg.api_base);
    let model = if cfg.model.trim().is_empty() {
        "gpt-4o-mini"
    } else {
        cfg.model.trim()
    };
    let system_prompt = build_system_prompt(&cfg.target_lang, is_description);

    let body = json!({
        "model": model,
        "messages": [
            { "role": "system", "content": system_prompt },
            { "role": "user", "content": chunk }
        ],
        "temperature": 0.2
    });

    let mut req = client
        .post(&endpoint)
        .timeout(Duration::from_secs(60))
        .json(&body);

    let key = cfg.api_key.trim();
    if !key.is_empty() {
        req = req.bearer_auth(key);
    }

    let resp = req
        .send()
        .await
        .map_err(|e| AppError::upstream(format!("LLM 翻译请求失败: {e}")))?;

    let status = resp.status();
    if status == reqwest::StatusCode::TOO_MANY_REQUESTS {
        return Err(AppError::new(
            "RATE_LIMITED",
            "翻译接口触发限流，请稍后再试",
            429,
        ));
    }
    if !status.is_success() {
        return Err(AppError::upstream(format!(
            "LLM 翻译接口返回异常状态: HTTP {}",
            status.as_u16()
        )));
    }

    let val: Value = resp
        .json()
        .await
        .map_err(|e| AppError::upstream(format!("LLM 翻译响应解析失败: {e}")))?;

    let content = val
        .get("choices")
        .and_then(|v| v.as_array())
        .and_then(|arr| arr.first())
        .and_then(|c| c.get("message"))
        .and_then(|m| m.get("content"))
        .and_then(|s| s.as_str())
        .ok_or_else(|| AppError::upstream("LLM 翻译响应缺少内容"))?;

    Ok(content.trim().to_string())
}

/// Returns true if the URL is safe for an AI / translation API endpoint:
/// HTTPS for any host, or HTTP for loopback and private/local LAN hosts
/// (e.g. local or LAN Ollama / vLLM / LM Studio servers).
pub fn is_allowed_api_endpoint(parsed: &url::Url) -> bool {
    match parsed.scheme() {
        "https" => true,
        "http" => {
            let raw_host = parsed.host_str().unwrap_or("").trim();
            let host = raw_host
                .trim_start_matches('[')
                .trim_end_matches(']')
                .to_ascii_lowercase();
            if host == "localhost"
                || host.ends_with(".local")
                || host.ends_with(".lan")
                || host.ends_with(".internal")
            {
                return true;
            }
            if let Ok(ip) = host.parse::<std::net::IpAddr>() {
                return match ip {
                    std::net::IpAddr::V4(v4) => {
                        let oct = v4.octets();
                        let is_cgnat = oct[0] == 100 && (64..=127).contains(&oct[1]);
                        v4.is_loopback() || v4.is_private() || is_cgnat
                    }
                    std::net::IpAddr::V6(v6) => {
                        let seg0 = v6.segments()[0];
                        let is_ula = (seg0 & 0xfe00) == 0xfc00;
                        let is_link_local = (seg0 & 0xffc0) == 0xfe80;
                        v6.is_loopback() || is_ula || is_link_local
                    }
                };
            }
            false
        }
        _ => false,
    }
}

pub async fn translate_text(
    client: &reqwest::Client,
    cfg: &TranslateConfig,
    text: &str,
    is_description: bool,
) -> AppResult<String> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Ok(String::new());
    }

    if trimmed.chars().count() > 200_000 {
        return Err(AppError::invalid("待翻译文本超过最大长度限制（200,000 字符）"));
    }
    let use_openai =
        cfg.provider.eq_ignore_ascii_case("openai") && !cfg.api_base.trim().is_empty();
    if use_openai {
        let ep = build_openai_endpoint(&cfg.api_base);
        let parsed = url::Url::parse(&ep).map_err(|_| AppError::invalid("翻译 API 地址格式无效"))?;
        if !is_allowed_api_endpoint(&parsed) {
            return Err(AppError::invalid("公网翻译 API 必须使用 HTTPS（仅本机与局域网地址允许 HTTP）"));
        }
    }

    let chunks = if use_openai {
        split_into_chunks(trimmed, OPENAI_CHUNK_MAX_CHARS)
    } else {
        split_into_chunks(trimmed, GOOGLE_CHUNK_MAX_CHARS)
    };

    let mut translated = Vec::with_capacity(chunks.len());
    for chunk in &chunks {
        let part = if use_openai {
            translate_openai_chunk(client, cfg, chunk, is_description).await?
        } else {
            translate_google_chunk(client, chunk, &cfg.target_lang).await?
        };
        translated.push(part);
    }

    Ok(translated.join("\n"))
}

pub async fn translate_to_zh(
    client: &reqwest::Client,
    cfg: &TranslateConfig,
    text: &str,
    is_description: bool,
) -> AppResult<String> {
    translate_text(client, cfg, text, is_description).await
}

/// Batch-translate multiple short strings (e.g. item titles) into `cfg.target_lang`.
/// Uses native multi-`q` batching on Google `clients5` (~10x fewer HTTP requests),
/// falling back cleanly to per-item translation if needed.
pub async fn translate_batch(
    client: &reqwest::Client,
    cfg: &TranslateConfig,
    texts: &[String],
) -> AppResult<Vec<String>> {
    if texts.is_empty() {
        return Ok(Vec::new());
    }
    let use_openai =
        cfg.provider.eq_ignore_ascii_case("openai") && !cfg.api_base.trim().is_empty();
    if !use_openai {
        let refs: Vec<&str> = texts.iter().map(|s| s.trim()).collect();
        if let Ok(batch_out) = translate_clients5_batch(client, &refs, &cfg.target_lang).await {
            return Ok(batch_out);
        }
    }
    let mut out = Vec::with_capacity(texts.len());
    for t in texts {
        let res = translate_text(client, cfg, t, false).await?;
        out.push(res);
    }
    Ok(out)
}

pub async fn translate_batch_to_zh(
    client: &reqwest::Client,
    cfg: &TranslateConfig,
    texts: &[String],
) -> AppResult<Vec<String>> {
    translate_batch(client, cfg, texts).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_needs_zh_translation() {
        assert!(!needs_zh_translation(""));
        assert!(!needs_zh_translation("   \n\t  "));
        assert!(!needs_zh_translation("简约日常连衣裙"));
        assert!(!needs_zh_translation("适用于 lilToon 的发色贴图"));
        assert!(!needs_zh_translation("12345 !!!"));

        // Japanese
        assert!(needs_zh_translation("かわいいワンピース"));
        assert!(needs_zh_translation("マヌカ対応衣装"));
        assert!(needs_zh_translation("ｶﾜｲｲ衣装"));

        // Korean
        assert!(needs_zh_translation("귀여운 원피스"));

        // English & mixed
        assert!(needs_zh_translation("Casual Streetwear Outfit for VRChat"));
        assert!(needs_zh_translation("衣装 Modular Avatar Prefab"));
    }

    #[test]
    fn test_normalize_and_needs_translation_multi_lang() {
        assert_eq!(normalize_target_lang("en-US"), "en");
        assert_eq!(normalize_target_lang("ja-JP"), "ja");
        assert_eq!(normalize_target_lang("zh-TW"), "zh-TW");
        assert_eq!(normalize_target_lang("ko-KR"), "ko");
        assert_eq!(normalize_target_lang("unknown"), "zh-CN");

        // Target English
        assert!(needs_translation("マヌカ対応衣装", "en"));
        assert!(needs_translation("简约日常连衣裙", "en"));
        assert!(!needs_translation("Casual Streetwear Outfit for VRChat", "en"));

        // Target Japanese
        assert!(!needs_translation("マヌカ対応衣装", "ja"));
        assert!(needs_translation("Casual Streetwear Outfit", "ja"));
        assert!(needs_translation("简约日常连衣裙", "ja"));

        // Target Korean
        assert!(!needs_translation("귀여운 원피스", "ko"));
        assert!(needs_translation("マヌカ対応衣装", "ko"));
        assert!(needs_translation("Casual Streetwear", "ko"));
    }

    #[test]
    fn test_split_into_chunks_preserves_lines_and_char_boundaries() {
        assert!(split_into_chunks("", 10).is_empty());
        assert_eq!(split_into_chunks("hello\nworld", 20), vec!["hello\nworld"]);
        assert_eq!(
            split_into_chunks("aaaa\nbbbb\ncccc", 9),
            vec!["aaaa\nbbbb", "cccc"]
        );

        let long_jp = "あいうえおかきくけこ";
        let chunks = split_into_chunks(long_jp, 4);
        assert_eq!(chunks, vec!["あいうえ", "おかきく", "けこ"]);
        assert!(chunks.iter().all(|c| c.chars().count() <= 4));
    }

    #[test]
    fn test_build_openai_endpoint() {
        assert_eq!(
            build_openai_endpoint("https://api.openai.com"),
            "https://api.openai.com/v1/chat/completions"
        );
        assert_eq!(
            build_openai_endpoint("http://localhost:11434/v1/"),
            "http://localhost:11434/v1/chat/completions"
        );
        assert_eq!(
            build_openai_endpoint("https://example.com/v1/chat/completions"),
            "https://example.com/v1/chat/completions"
        );
        assert_eq!(
            build_openai_endpoint("https://generativelanguage.googleapis.com/v1beta/openai"),
            "https://generativelanguage.googleapis.com/v1beta/openai/chat/completions"
        );
        assert_eq!(
            build_openai_endpoint("https://ark.cn-beijing.volces.com/api/v3/"),
            "https://ark.cn-beijing.volces.com/api/v3/chat/completions"
        );
        assert_eq!(
            build_openai_endpoint("https://open.bigmodel.cn/api/paas/v4"),
            "https://open.bigmodel.cn/api/paas/v4/chat/completions"
        );
    }

    #[test]
    fn test_is_allowed_api_endpoint() {
        let ok = |s: &str| is_allowed_api_endpoint(&url::Url::parse(s).unwrap());
        assert!(ok("https://api.openai.com/v1/chat/completions"));
        assert!(ok("https://api.deepseek.com/v1/chat/completions"));
        assert!(ok("http://127.0.0.1:11434/v1/chat/completions"));
        assert!(ok("http://localhost:11434/v1/chat/completions"));
        assert!(ok("http://[::1]:11434/v1/chat/completions"));
        assert!(ok("http://192.168.1.50:11434/v1/chat/completions"));
        assert!(ok("http://10.0.0.5:8000/v1/chat/completions"));
        assert!(ok("http://172.16.5.10:8000/v1/chat/completions"));
        assert!(ok("http://100.88.1.2:11434/v1/chat/completions"));
        assert!(ok("http://ollama.local:11434/v1/chat/completions"));
        assert!(!ok("http://api.openai.com/v1/chat/completions"));
        assert!(!ok("http://8.8.8.8:8080/v1/chat/completions"));
        assert!(!ok("http://169.254.169.254/latest/meta-data/"));
        assert!(!ok("file:///C:/Windows/System32/drivers/etc/hosts"));
    }
}
