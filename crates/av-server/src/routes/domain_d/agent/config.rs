use super::tools::truncate_str;
use crate::error::{ApiError, ApiResult};
use crate::state::AppState;
use av_core::error::AppError;
use av_db::repo::now_iso;
use axum::extract::{Query, State};
use axum::Json;
use rusqlite::{params, Connection};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnityWritePolicy {
    ReadOnly,
    Approve,
    Auto,
}

impl UnityWritePolicy {
    pub fn from_db(policy_raw: &str, legacy_allow_write: &str) -> Self {
        match policy_raw.trim().to_ascii_lowercase().as_str() {
            "readonly" => Self::ReadOnly,
            "approve" => Self::Approve,
            "auto" => Self::Auto,
            _ => {
                if legacy_allow_write.trim() == "1" {
                    Self::Approve
                } else {
                    Self::ReadOnly
                }
            }
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::ReadOnly => "readonly",
            Self::Approve => "approve",
            Self::Auto => "auto",
        }
    }

    pub fn allows_write(&self) -> bool {
        !matches!(self, Self::ReadOnly)
    }
}

pub(super) fn infer_model_context_window(provider: &str, model: &str) -> u64 {
    let p = provider.trim().to_ascii_lowercase();
    let m = model.trim().to_ascii_lowercase();
    if m.contains("gemini") || p == "gemini" || m.contains("gpt-4.1") || m.contains("gpt-5") {
        1_000_000
    } else if m.contains("claude") || p == "anthropic" {
        200_000
    } else {
        // Covers deepseek, gpt-4o, qwen, glm, moonshot, kimi, doubao, and default fallback.
        128_000
    }
}

#[derive(Debug, Clone)]
pub(super) struct AgentConfig {
    pub(super) provider: String,
    pub(super) api_base: String,
    pub(super) api_key: String,
    pub(super) model: String,
    pub(super) write_policy: UnityWritePolicy,
    pub(super) allow_unity_write: bool,
    pub(super) auto_snapshot: bool,
    pub(super) custom_instructions: String,
}

impl AgentConfig {
    pub(super) fn is_ready(&self) -> bool {
        !self.api_base.trim().is_empty()
    }
}

pub(super) fn normalize_project_key(raw: Option<&str>) -> String {
    let trimmed = raw.unwrap_or("").trim();
    if trimmed.is_empty() {
        return "__global__".to_string();
    }
    trimmed
        .replace('\\', "/")
        .trim_end_matches('/')
        .to_ascii_lowercase()
}

fn load_setting(conn: &Connection, key: &str) -> String {
    conn.query_row("SELECT value FROM settings WHERE key = ?1", [key], |r| {
        r.get::<_, String>(0)
    })
    .ok()
    .map(|v| av_core::secret::unprotect_setting_value(key, &v))
    .unwrap_or_default()
    .trim()
    .to_string()
}

pub(super) fn normalize_agent_locale(raw: &str) -> &'static str {
    let low = raw.trim().to_ascii_lowercase();
    if low.starts_with("en") {
        "en-US"
    } else if low.starts_with("ja") {
        "ja-JP"
    } else {
        "zh-CN"
    }
}

pub(super) fn resolve_agent_locale(conn: &Connection, req_locale: Option<&str>) -> &'static str {
    if let Some(raw) = req_locale.map(str::trim).filter(|s| !s.is_empty()) {
        return normalize_agent_locale(raw);
    }
    let db_val = load_setting(conn, "ui_locale");
    normalize_agent_locale(&db_val)
}

pub(super) fn locale_prompt_rule(locale: &str) -> Option<&'static str> {
    match locale {
        "en-US" => Some(
            "Language requirement: Respond, reason, and summarize all steps clearly and concisely in English (preserving Unity/VRChat/BOOTH proper names and asset paths verbatim).",
        ),
        "ja-JP" => Some(
            "言語要件：Unity / VRChat / BOOTH の固有名詞やアセットパスはそのまま保持し、自然で簡潔な日本語で回答・説明してください。",
        ),
        _ => None,
    }
}

pub(super) fn load_agent_config(conn: &Connection) -> AgentConfig {
    let provider = {
        let p = load_setting(conn, "agent_provider").to_ascii_lowercase();
        if p.is_empty() { "deepseek".to_string() } else { p }
    };
    let mut api_base = load_setting(conn, "agent_api_base");
    let mut api_key = load_setting(conn, "agent_api_key");
    let mut model = load_setting(conn, "agent_model");
    let write_policy_raw = load_setting(conn, "agent_unity_write_policy");
    let legacy_allow_write = load_setting(conn, "agent_allow_unity_write");
    let write_policy = UnityWritePolicy::from_db(&write_policy_raw, &legacy_allow_write);
    let allow_unity_write = write_policy.allows_write();
    let auto_snapshot = load_setting(conn, "agent_auto_snapshot") != "0";
    let custom_instructions = load_setting(conn, "agent_custom_instructions");

    // Also inspect ai_providers_json for active provider if flat keys are empty.
    if api_base.is_empty() {
        let raw_map = load_setting(conn, "ai_providers_json");
        if let Some(obj) = serde_json::from_str::<Value>(&raw_map)
            .ok()
            .and_then(|v| v.get(&provider).and_then(|p| p.as_object().cloned()))
        {
            api_base = obj.get("apiBase").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
            if api_key.is_empty() {
                api_key = obj.get("apiKey").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
            }
            if model.is_empty() {
                model = obj.get("model").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
            }
        }
    }

    // Smart fallback: if agent API isn't separately configured, reuse OpenAI translation settings if present.
    if api_base.is_empty() {
        let tx_base = load_setting(conn, "translate_api_base");
        if !tx_base.is_empty() {
            api_base = tx_base;
            if api_key.is_empty() {
                api_key = load_setting(conn, "translate_api_key");
            }
            if model.is_empty() {
                model = load_setting(conn, "translate_model");
            }
        }
    }

    if model.is_empty() {
        model = if api_base.to_ascii_lowercase().contains("deepseek") || provider == "deepseek" {
            "deepseek-chat".to_string()
        } else {
            "gpt-4o-mini".to_string()
        };
    }

    AgentConfig {
        provider,
        api_base,
        api_key,
        model,
        write_policy,
        allow_unity_write,
        auto_snapshot,
        custom_instructions,
    }
}

pub(super) fn build_openai_endpoint(api_base: &str) -> String {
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

pub(super) fn estimate_tokens(text: &str) -> u64 {
    if text.trim().is_empty() {
        return 0;
    }
    let mut sum = 0.0f64;
    for ch in text.chars() {
        if (ch as u32) >= 0x2E80 {
            sum += 0.72;
        } else {
            sum += 0.28;
        }
    }
    (sum.round() as u64).max(1)
}

pub(super) async fn test_connection(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    let req_provider = body
        .get("provider")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty());
    let req_base = body
        .get("apiBase")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let req_key = body
        .get("apiKey")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let req_model = body
        .get("model")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    let cfg = {
        let conn = state.db.conn()?;
        let saved = load_agent_config(&conn);
        let pid = req_provider.clone().unwrap_or_else(|| saved.provider.clone());
        // Look up saved credentials for the requested vendor if user left apiKey blank in the form.
        let raw_map = load_setting(&conn, "ai_providers_json");
        let saved_vendor = serde_json::from_str::<Value>(&raw_map)
            .ok()
            .and_then(|v| v.get(&pid).and_then(|p| p.as_object().cloned()));
        let saved_vendor_base = saved_vendor
            .as_ref()
            .and_then(|o| o.get("apiBase"))
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        let saved_vendor_key = saved_vendor
            .as_ref()
            .and_then(|o| o.get("apiKey"))
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        let saved_vendor_model = saved_vendor
            .as_ref()
            .and_then(|o| o.get("model"))
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_string();

        let saved_effective_base = if !saved_vendor_base.is_empty() {
            saved_vendor_base.clone()
        } else {
            saved.api_base.clone()
        };
        let caller_overrode_origin = req_base.as_deref().is_some_and(|rb| {
            let r_origin = url::Url::parse(rb.trim())
                .ok()
                .map(|u| u.origin().ascii_serialization());
            let s_origin = url::Url::parse(saved_effective_base.trim())
                .ok()
                .map(|u| u.origin().ascii_serialization());
            r_origin != s_origin
        });
        let api_base = req_base
            .or(if !saved_vendor_base.is_empty() { Some(saved_vendor_base) } else { None })
            .unwrap_or(saved.api_base);
        // Never send a stored API key to a caller-supplied apiBase with a different origin.
        let api_key = if let Some(k) = req_key {
            k
        } else if caller_overrode_origin {
            String::new()
        } else if !saved_vendor_key.is_empty() {
            saved_vendor_key
        } else if pid == saved.provider {
            saved.api_key
        } else {
            String::new()
        };
        let model = req_model
            .or(if !saved_vendor_model.is_empty() { Some(saved_vendor_model) } else { None })
            .unwrap_or(saved.model);

        AgentConfig {
            provider: pid,
            api_base,
            api_key,
            model,
            write_policy: UnityWritePolicy::ReadOnly,
            allow_unity_write: false,
            auto_snapshot: false,
            custom_instructions: String::new(),
        }
    };

    if !cfg.is_ready() {
        return Err(ApiError(AppError::invalid("请先填写 API 地址")));
    }

    let endpoint = build_openai_endpoint(&cfg.api_base);
    let parsed_ep = url::Url::parse(&endpoint)
        .map_err(|_| AppError::invalid("API 地址格式无效"))?;
    if !av_core::translate::is_allowed_api_endpoint(&parsed_ep) {
        return Err(ApiError(AppError::invalid(
            "公网 API 地址必须使用 HTTPS（仅本机与局域网地址允许 HTTP）",
        )));
    }
    let client = state.booth.client();
    let started = std::time::Instant::now();
    let test_body = json!({
        "model": cfg.model,
        "messages": [
            { "role": "user", "content": "请回复 OK" }
        ],
        "max_tokens": 16,
        "temperature": 0.0,
    });
    let mut req = client
        .post(&endpoint)
        .timeout(Duration::from_secs(25))
        .json(&test_body);
    if !cfg.api_key.trim().is_empty() {
        req = req.bearer_auth(cfg.api_key.trim());
    }
    let resp = req
        .send()
        .await
        .map_err(|e| AppError::upstream(format!("连接失败：{e}")))?;
    let latency_ms = started.elapsed().as_millis() as u64;
    let status = resp.status();
    let text = resp.text().await.unwrap_or_default();
    if !status.is_success() {
        return Err(ApiError(AppError::upstream(format!(
            "HTTP {}：{}",
            status.as_u16(),
            truncate_str(text.trim(), 200)
        ))));
    }
    let reply = serde_json::from_str::<Value>(&text)
        .ok()
        .and_then(|v| {
            v.pointer("/choices/0/message/content")
                .or_else(|| v.pointer("/choices/0/message/reasoning_content"))
                .and_then(|s| s.as_str())
                .map(|s| truncate_str(s.trim(), 60))
        })
        .unwrap_or_else(|| "OK".to_string());

    Ok(Json(json!({
        "ok": true,
        "provider": cfg.provider,
        "model": cfg.model,
        "endpoint": endpoint,
        "latencyMs": latency_ms,
        "reply": reply,
    })))
}

pub(super) fn record_usage_log(
    conn: &Connection,
    thread_id: Option<i64>,
    cfg: &AgentConfig,
    prompt_tokens: u64,
    completion_tokens: u64,
    reasoning_tokens: u64,
    cached_tokens: u64,
) {
    if prompt_tokens == 0 && completion_tokens == 0 && reasoning_tokens == 0 {
        return;
    }
    let _ = conn.execute(
        "INSERT INTO agent_usage_logs(thread_id, provider, model, prompt_tokens, completion_tokens, reasoning_tokens, cached_tokens, created_at) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        params![
            thread_id,
            cfg.provider,
            cfg.model,
            prompt_tokens as i64,
            completion_tokens as i64,
            reasoning_tokens as i64,
            cached_tokens as i64,
            now_iso(),
        ],
    );
}

fn query_usage_totals(conn: &Connection, since_prefix: Option<&str>) -> Value {
    let row: (i64, i64, i64, i64, i64) = if let Some(prefix) = since_prefix {
        conn.query_row(
            "SELECT COALESCE(SUM(prompt_tokens),0), COALESCE(SUM(completion_tokens),0), \
             COALESCE(SUM(reasoning_tokens),0), COALESCE(SUM(cached_tokens),0), COUNT(*) \
             FROM agent_usage_logs WHERE created_at >= ?1",
            [prefix],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
        )
        .unwrap_or((0, 0, 0, 0, 0))
    } else {
        conn.query_row(
            "SELECT COALESCE(SUM(prompt_tokens),0), COALESCE(SUM(completion_tokens),0), \
             COALESCE(SUM(reasoning_tokens),0), COALESCE(SUM(cached_tokens),0), COUNT(*) \
             FROM agent_usage_logs",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
        )
        .unwrap_or((0, 0, 0, 0, 0))
    };
    json!({
        "promptTokens": row.0,
        "completionTokens": row.1,
        "reasoningTokens": row.2,
        "cachedTokens": row.3,
        "requests": row.4,
    })
}

fn origin_of(api_base: &str) -> Option<String> {
    let parsed = url::Url::parse(api_base.trim()).ok()?;
    let host = parsed.host_str()?;
    let mut origin = format!("{}://{host}", parsed.scheme());
    if let Some(port) = parsed.port() {
        origin.push_str(&format!(":{port}"));
    }
    Some(origin)
}

async fn query_provider_balance(client: &reqwest::Client, cfg: &AgentConfig) -> Value {
    let now = now_iso();
    let provider = cfg.provider.to_ascii_lowercase();
    let key = cfg.api_key.trim();
    if !cfg.is_ready() {
        return json!({
            "supported": false,
            "note": "尚未配置 AI API",
            "checkedAt": now,
        });
    }
    let origin = origin_of(&cfg.api_base).unwrap_or_default();
    let is_safe_probe_url = |raw_url: &str| -> bool {
        url::Url::parse(raw_url)
            .ok()
            .is_some_and(|u| av_core::translate::is_allowed_api_endpoint(&u))
    };
    let is_private_or_loopback_origin = |raw_origin: &str| -> bool {
        let Ok(u) = url::Url::parse(raw_origin) else {
            return true;
        };
        let Some(host) = u.host() else {
            return true;
        };
        match host {
            url::Host::Domain(d) => {
                let low = d.to_ascii_lowercase();
                low == "localhost" || low.ends_with(".localhost") || low.ends_with(".local")
            }
            url::Host::Ipv4(ip) => {
                ip.is_loopback()
                    || ip.is_private()
                    || ip.is_link_local()
                    || ip.is_unspecified()
                    || ip.is_broadcast()
            }
            url::Host::Ipv6(ip) => {
                ip.is_loopback()
                    || ip.is_unspecified()
                    || ip.is_unique_local()
                    || ip.is_unicast_link_local()
            }
        }
    };

    match provider.as_str() {
        "deepseek" => {
            if key.is_empty() {
                return json!({ "supported": true, "available": false, "error": "未填写 DeepSeek API Key", "checkedAt": now });
            }
            let url = if origin.is_empty() {
                "https://api.deepseek.com/user/balance".to_string()
            } else {
                format!("{origin}/user/balance")
            };
            if !is_safe_probe_url(&url) {
                return json!({ "supported": true, "available": false, "error": "仅允许 HTTPS 余额查询地址", "checkedAt": now });
            }
            match client
                .get(&url)
                .bearer_auth(key)
                .timeout(Duration::from_secs(10))
                .send()
                .await
            {
                Ok(resp) if resp.status().is_success() => {
                    let v: Value = resp.json().await.unwrap_or(Value::Null);
                    let avail = v.get("is_available").and_then(|x| x.as_bool()).unwrap_or(true);
                    let info = v
                        .get("balance_infos")
                        .and_then(|x| x.as_array())
                        .and_then(|arr| {
                            arr.iter()
                                .find(|i| i.get("currency").and_then(|c| c.as_str()) == Some("CNY"))
                                .or_else(|| arr.first())
                        });
                    if let Some(b) = info {
                        json!({
                            "supported": true,
                            "available": avail,
                            "currency": b.get("currency").and_then(|x| x.as_str()).unwrap_or("CNY"),
                            "totalBalance": b.get("total_balance").and_then(|x| x.as_str()).unwrap_or("0"),
                            "grantedBalance": b.get("granted_balance").and_then(|x| x.as_str()),
                            "toppedUpBalance": b.get("topped_up_balance").and_then(|x| x.as_str()),
                            "checkedAt": now,
                        })
                    } else {
                        json!({ "supported": true, "available": avail, "note": "余额信息为空", "checkedAt": now })
                    }
                }
                Ok(resp) => json!({
                    "supported": true,
                    "available": false,
                    "error": format!("余额接口返回 HTTP {}", resp.status().as_u16()),
                    "checkedAt": now,
                }),
                Err(e) => json!({
                    "supported": true,
                    "available": false,
                    "error": format!("查询余额失败：{e}"),
                    "checkedAt": now,
                }),
            }
        }
        "siliconflow" => {
            if key.is_empty() {
                return json!({ "supported": true, "available": false, "error": "未填写硅基流动 API Key", "checkedAt": now });
            }
            let url = if origin.is_empty() {
                "https://api.siliconflow.cn/v1/user/info".to_string()
            } else {
                format!("{origin}/v1/user/info")
            };
            if !is_safe_probe_url(&url) {
                return json!({ "supported": true, "available": false, "error": "仅允许 HTTPS 余额查询地址", "checkedAt": now });
            }
            match client
                .get(&url)
                .bearer_auth(key)
                .timeout(Duration::from_secs(10))
                .send()
                .await
            {
                Ok(resp) if resp.status().is_success() => {
                    let v: Value = resp.json().await.unwrap_or(Value::Null);
                    let total = v
                        .pointer("/data/totalBalance")
                        .or_else(|| v.pointer("/data/balance"))
                        .and_then(|x| x.as_str().map(|s| s.to_string()).or_else(|| x.as_f64().map(|n| format!("{n:.2}"))))
                        .unwrap_or_else(|| "0".to_string());
                    let granted = v
                        .pointer("/data/balance")
                        .and_then(|x| x.as_str().map(|s| s.to_string()).or_else(|| x.as_f64().map(|n| format!("{n:.2}"))));
                    let topped = v
                        .pointer("/data/chargeBalance")
                        .and_then(|x| x.as_str().map(|s| s.to_string()).or_else(|| x.as_f64().map(|n| format!("{n:.2}"))));
                    json!({
                        "supported": true,
                        "available": true,
                        "currency": "CNY",
                        "totalBalance": total,
                        "grantedBalance": granted,
                        "toppedUpBalance": topped,
                        "checkedAt": now,
                    })
                }
                Ok(resp) => json!({
                    "supported": true,
                    "available": false,
                    "error": format!("余额接口返回 HTTP {}", resp.status().as_u16()),
                    "checkedAt": now,
                }),
                Err(e) => json!({
                    "supported": true,
                    "available": false,
                    "error": format!("查询余额失败：{e}"),
                    "checkedAt": now,
                }),
            }
        }
        "openrouter" => {
            if key.is_empty() {
                return json!({ "supported": true, "available": false, "error": "未填写 OpenRouter API Key", "checkedAt": now });
            }
            match client
                .get("https://openrouter.ai/api/v1/credits")
                .bearer_auth(key)
                .timeout(Duration::from_secs(10))
                .send()
                .await
            {
                Ok(resp) if resp.status().is_success() => {
                    let v: Value = resp.json().await.unwrap_or(Value::Null);
                    let total = v.pointer("/data/total_credits").and_then(|x| x.as_f64()).unwrap_or(0.0);
                    let used = v.pointer("/data/total_usage").and_then(|x| x.as_f64()).unwrap_or(0.0);
                    let remain = (total - used).max(0.0);
                    json!({
                        "supported": true,
                        "available": remain > 0.0,
                        "currency": "USD",
                        "totalBalance": format!("{remain:.4}"),
                        "note": format!("已用 ${used:.4} / 总额 ${total:.4}"),
                        "checkedAt": now,
                    })
                }
                Ok(resp) => json!({
                    "supported": true,
                    "available": false,
                    "error": format!("余额接口返回 HTTP {}", resp.status().as_u16()),
                    "checkedAt": now,
                }),
                Err(e) => json!({
                    "supported": true,
                    "available": false,
                    "error": format!("查询余额失败：{e}"),
                    "checkedAt": now,
                }),
            }
        }
        "moonshot" => {
            if key.is_empty() {
                return json!({ "supported": true, "available": false, "error": "未填写 Moonshot API Key", "checkedAt": now });
            }
            let url = if origin.is_empty() {
                "https://api.moonshot.cn/v1/users/me/balance".to_string()
            } else {
                format!("{origin}/v1/users/me/balance")
            };
            if !is_safe_probe_url(&url) {
                return json!({ "supported": true, "available": false, "error": "仅允许 HTTPS 余额查询地址", "checkedAt": now });
            }
            match client
                .get(&url)
                .bearer_auth(key)
                .timeout(Duration::from_secs(10))
                .send()
                .await
            {
                Ok(resp) if resp.status().is_success() => {
                    let v: Value = resp.json().await.unwrap_or(Value::Null);
                    let avail_bal = v
                        .pointer("/data/available_balance")
                        .and_then(|x| x.as_f64().map(|n| format!("{n:.2}")).or_else(|| x.as_str().map(|s| s.to_string())))
                        .unwrap_or_else(|| "0".to_string());
                    let cash = v
                        .pointer("/data/cash_balance")
                        .and_then(|x| x.as_f64().map(|n| format!("{n:.2}")));
                    let voucher = v
                        .pointer("/data/voucher_balance")
                        .and_then(|x| x.as_f64().map(|n| format!("{n:.2}")));
                    json!({
                        "supported": true,
                        "available": true,
                        "currency": "CNY",
                        "totalBalance": avail_bal,
                        "toppedUpBalance": cash,
                        "grantedBalance": voucher,
                        "checkedAt": now,
                    })
                }
                Ok(resp) => json!({
                    "supported": true,
                    "available": false,
                    "error": format!("余额接口返回 HTTP {}", resp.status().as_u16()),
                    "checkedAt": now,
                }),
                Err(e) => json!({
                    "supported": true,
                    "available": false,
                    "error": format!("查询余额失败：{e}"),
                    "checkedAt": now,
                }),
            }
        }
        "custom" => {
            if key.is_empty()
                || origin.is_empty()
                || is_private_or_loopback_origin(&origin)
                || !is_safe_probe_url(&origin)
            {
                return json!({
                    "supported": false,
                    "note": "当前自定义接口未提供标准余额查询，已显示本地 Token 统计",
                    "checkedAt": now,
                });
            }
            // Best-effort OneAPI / NewAPI compatible billing probe
            let sub_url = format!("{origin}/v1/dashboard/billing/subscription");
            let sub_res = client
                .get(&sub_url)
                .bearer_auth(key)
                .timeout(Duration::from_secs(6))
                .send()
                .await;
            if let Ok(resp) = sub_res {
                if resp.status().is_success() {
                    if let Ok(sub_val) = resp.json::<Value>().await {
                        if let Some(limit) = sub_val.get("hard_limit_usd").and_then(|x| x.as_f64()) {
                            let usage_url = format!("{origin}/v1/dashboard/billing/usage");
                            let used_usd = match client
                                .get(&usage_url)
                                .bearer_auth(key)
                                .timeout(Duration::from_secs(6))
                                .send()
                                .await
                            {
                                Ok(ur) if ur.status().is_success() => ur
                                    .json::<Value>()
                                    .await
                                    .ok()
                                    .and_then(|uv| uv.get("total_usage").and_then(|x| x.as_f64()))
                                    .map(|cents| cents / 100.0)
                                    .unwrap_or(0.0),
                                _ => 0.0,
                            };
                            let remain = (limit - used_usd).max(0.0);
                            return json!({
                                "supported": true,
                                "available": remain > 0.0,
                                "currency": "USD",
                                "totalBalance": format!("{remain:.2}"),
                                "note": format!("已用 ${used_usd:.2} / 总额 ${limit:.2}"),
                                "checkedAt": now,
                            });
                        }
                    }
                }
            }
            json!({
                "supported": false,
                "note": "当前自定义接口未开放余额接口，已显示本地 Token 统计",
                "checkedAt": now,
            })
        }
        "ollama" => json!({
            "supported": false,
            "note": "本地 Ollama 免费运行，无云端额度消耗",
            "checkedAt": now,
        }),
        _ => json!({
            "supported": false,
            "note": "该厂商不提供 API Key 余额查询，已显示本地 Token 统计",
            "checkedAt": now,
        }),
    }
}

pub(super) async fn get_quota_handler(
    State(state): State<AppState>,
    Query(q): Query<HashMap<String, String>>,
) -> ApiResult<Json<Value>> {
    let thread_id = q.get("threadId").and_then(|s| s.parse::<i64>().ok());
    let refresh_balance = q
        .get("refreshBalance")
        .map(|s| s == "1" || s.eq_ignore_ascii_case("true"))
        .unwrap_or(true);

    let (cfg, today, all_time, thread_stats) = {
        let conn = state.db.conn()?;
        let cfg = load_agent_config(&conn);
        let today_prefix = format!("{}T00:00:00", chrono::Local::now().format("%Y-%m-%d"));
        let today = query_usage_totals(&conn, Some(&today_prefix));
        let all_time = query_usage_totals(&conn, None);
        let t_stats = thread_id.and_then(|tid| {
            conn.query_row(
                "SELECT id, COALESCE(last_prompt_tokens,0), COALESCE(total_prompt_tokens,0), \
                 COALESCE(total_completion_tokens,0), COALESCE(total_reasoning_tokens,0), \
                 COALESCE(compacted_before_id,0), context_summary \
                 FROM agent_threads WHERE id = ?1",
                [tid],
                |r| {
                    let summary: Option<String> = r.get(6)?;
                    let has_summary = summary.as_deref().map(|s| !s.trim().is_empty()).unwrap_or(false);
                    Ok(json!({
                        "id": r.get::<_, i64>(0)?,
                        "lastPromptTokens": r.get::<_, i64>(1)?,
                        "totalPromptTokens": r.get::<_, i64>(2)?,
                        "totalCompletionTokens": r.get::<_, i64>(3)?,
                        "totalReasoningTokens": r.get::<_, i64>(4)?,
                        "compactedBeforeId": r.get::<_, i64>(5)?,
                        "hasSummary": has_summary,
                        "contextSummary": summary,
                    }))
                },
            )
            .ok()
        });
        (cfg, today, all_time, t_stats)
    };

    let balance = if refresh_balance {
        let client = state.booth.client();
        query_provider_balance(&client, &cfg).await
    } else {
        json!({ "supported": false, "note": "点击刷新可查询实时余额" })
    };

    Ok(Json(json!({
        "provider": cfg.provider,
        "model": cfg.model,
        "balance": balance,
        "today": today,
        "allTime": all_time,
        "thread": thread_stats,
    })))
}
