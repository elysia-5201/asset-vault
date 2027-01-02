use crate::error::ApiResult;
use crate::routes::domain_a::common::{
    get_setting, mark_search_dirty, record_undo, sync_items_fts,
};
use crate::state::AppState;
use av_core::avatar_catalog::{classify_alias_ambiguity, lookup_by_name_or_alias, AvatarAmbiguity};
use av_core::error::{AppError, AppResult};
use av_core::translate::{build_openai_endpoint, is_allowed_api_endpoint};
use av_db::repo::now_iso;
use axum::extract::{Path as AxumPath, State};
use axum::Json;
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::time::Duration;

fn db_err(e: rusqlite::Error) -> AppError {
    AppError::internal(format!("数据库错误：{e}"))
}

fn parse_pos_i64(raw: &str, field: &str) -> AppResult<i64> {
    let n: i64 = raw
        .trim()
        .parse()
        .map_err(|_| AppError::invalid(format!("无效的 {field}：{raw}")))?;
    if n <= 0 {
        return Err(AppError::invalid(format!("{field} 必须为正整数")));
    }
    Ok(n)
}

#[derive(Debug, Clone)]
pub struct AiLlmConfig {
    pub api_base: String,
    pub api_key: String,
    pub model: String,
}

impl AiLlmConfig {
    pub fn is_configured(&self) -> bool {
        !self.api_base.trim().is_empty() && !self.model.trim().is_empty()
    }
}

/// Load OpenAI-compatible LLM config reusing existing agent -> ai_providers_json -> translate settings.
pub fn load_ai_enrich_config(conn: &Connection) -> AiLlmConfig {
    let load = |k: &str| get_setting(conn, k).unwrap_or_default().trim().to_string();
    let provider = {
        let p = load("agent_provider");
        if p.is_empty() {
            "deepseek".to_string()
        } else {
            p
        }
    };
    let mut api_base = load("agent_api_base");
    let mut api_key = load("agent_api_key");
    let mut model = load("agent_model");

    if api_base.is_empty() {
        let providers_raw = load("ai_providers_json");
        if let Ok(Value::Object(map)) = serde_json::from_str::<Value>(&providers_raw) {
            if let Some(entry) = map.get(&provider).and_then(|v| v.as_object()) {
                api_base = entry
                    .get("apiBase")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .trim()
                    .to_string();
                if api_key.is_empty() {
                    api_key = entry
                        .get("apiKey")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .trim()
                        .to_string();
                }
                if model.is_empty() {
                    model = entry
                        .get("model")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .trim()
                        .to_string();
                }
            }
        }
    }

    if api_base.is_empty() {
        api_base = load("translate_api_base");
        if api_key.is_empty() {
            api_key = load("translate_api_key");
        }
        if model.is_empty() {
            model = load("translate_model");
        }
    } else if api_key.is_empty() {
        let tr_base = load("translate_api_base");
        if !tr_base.is_empty() && tr_base == api_base {
            api_key = load("translate_api_key");
        }
    }

    if model.is_empty() {
        model = if provider == "deepseek" {
            "deepseek-chat".to_string()
        } else {
            "gpt-4o-mini".to_string()
        };
    }

    AiLlmConfig {
        api_base,
        api_key,
        model,
    }
}

/// Strip `<think>...</think>` blocks and markdown code fences before parsing JSON.
pub fn extract_json_payload(raw: &str) -> &str {
    let mut s = raw.trim();
    if let Some(end_think) = s.rfind("</think>") {
        s = s[end_think + "</think>".len()..].trim();
    }
    if let Some(rest) = s.strip_prefix("```") {
        let rest = rest
            .strip_prefix("json")
            .or_else(|| rest.strip_prefix("JSON"))
            .unwrap_or(rest);
        if let Some(close) = rest.rfind("```") {
            s = rest[..close].trim();
        }
    }
    if let (Some(start), Some(end)) = (s.find('{'), s.rfind('}')) {
        if start <= end {
            return &s[start..=end];
        }
    }
    s
}

/// Call an OpenAI-compatible Chat Completions endpoint expecting a JSON object reply.
pub async fn call_ai_json_completion(
    cfg: &AiLlmConfig,
    system_prompt: &str,
    user_prompt: &str,
    max_tokens: u32,
) -> AppResult<Value> {
    if !cfg.is_configured() {
        return Err(AppError::invalid(
            "尚未配置 AI 模型接口，请先在设置 → AI 中填写 API Base 与模型名称",
        ));
    }
    let endpoint = build_openai_endpoint(&cfg.api_base);
    let parsed_url = url::Url::parse(&endpoint)
        .map_err(|_| AppError::invalid("AI API Base URL 格式无效"))?;
    if !is_allowed_api_endpoint(&parsed_url) {
        return Err(AppError::invalid(
            "AI API Base URL 仅允许 HTTPS 或本机/局域网 HTTP 地址",
        ));
    }

    static AI_HTTP_CLIENT: std::sync::LazyLock<reqwest::Client> =
        std::sync::LazyLock::new(|| {
            reqwest::Client::builder()
                .timeout(Duration::from_secs(60))
                .connect_timeout(Duration::from_secs(12))
                .redirect(reqwest::redirect::Policy::none())
                .build()
                .unwrap_or_else(|_| reqwest::Client::new())
        });
    let client = &*AI_HTTP_CLIENT;

    let body = json!({
        "model": cfg.model,
        "messages": [
            { "role": "system", "content": system_prompt },
            { "role": "user", "content": user_prompt },
        ],
        "temperature": 0.1,
        "max_tokens": max_tokens,
    });

    let mut req = client.post(&endpoint).json(&body);
    if !cfg.api_key.is_empty() {
        req = req.bearer_auth(&cfg.api_key);
    }

    let resp = req
        .send()
        .await
        .map_err(|e| AppError::upstream(format!("调用 AI 接口失败: {e}")))?;
    let status = resp.status();
    if status.as_u16() == 429 {
        return Err(AppError::new(
            "RATE_LIMITED",
            "AI 接口触发限流，请稍后重试",
            429,
        ));
    }
    const MAX_AI_RESPONSE_BYTES: usize = 2 * 1024 * 1024;
    if resp.content_length().unwrap_or(0) > MAX_AI_RESPONSE_BYTES as u64 {
        return Err(AppError::upstream("AI 响应体积超出 2 MiB 安全上限"));
    }
    let mut body_bytes = Vec::new();
    let mut resp = resp;
    while let Some(chunk) = resp
        .chunk()
        .await
        .map_err(|e| AppError::upstream(format!("读取 AI 响应失败: {e}")))?
    {
        if body_bytes.len() + chunk.len() > MAX_AI_RESPONSE_BYTES {
            return Err(AppError::upstream("AI 响应体积超出 2 MiB 安全上限"));
        }
        body_bytes.extend_from_slice(&chunk);
    }
    if !status.is_success() {
        let mut err_text = String::from_utf8_lossy(&body_bytes).to_string();
        if !cfg.api_key.is_empty() {
            err_text = err_text.replace(&cfg.api_key, "[REDACTED]");
        }
        let preview: String = err_text.chars().take(240).collect();
        return Err(AppError::upstream(format!(
            "AI 接口返回错误 HTTP {}: {}",
            status.as_u16(),
            preview
        )));
    }
    let val: Value = serde_json::from_slice(&body_bytes)
        .map_err(|e| AppError::upstream(format!("解析 AI 响应 JSON 失败: {e}")))?;
    let content = val
        .pointer("/choices/0/message/content")
        .and_then(|v| v.as_str())
        .ok_or_else(|| AppError::upstream("AI 响应缺少 choices[0].message.content"))?;

    let json_slice = extract_json_payload(content);
    serde_json::from_str::<Value>(json_slice)
        .map_err(|e| AppError::upstream(format!("AI 返回内容不是有效 JSON: {e}")))
}

#[derive(Debug, Clone)]
pub struct ItemAiContext {
    pub item_id: i64,
    pub title: String,
    pub title_ja: String,
    pub title_zh: String,
    pub shop_name: String,
    pub author: String,
    pub booth_category: String,
    pub description_excerpt: String,
    pub notes: String,
    pub tags: Vec<String>,
    pub asset_names: Vec<String>,
    pub archive_paths: Vec<String>,
    pub categories_text: String,
    pub registered_avatars_text: String,
}

fn excerpt_description(desc: &str, max_chars: usize) -> String {
    let trimmed = desc.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let mut priority_lines = Vec::new();
    let mut other_lines = Vec::new();
    for line in trimmed.lines() {
        let l = line.trim();
        if l.is_empty() {
            continue;
        }
        let lower = l.to_lowercase();
        let is_priority = lower.contains("対応")
            || lower.contains("アバター")
            || lower.contains("素体")
            || lower.contains("同梱")
            || lower.contains("内容")
            || lower.contains("compatible")
            || lower.contains("avatar")
            || lower.contains("included")
            || lower.contains("shader")
            || lower.contains("modular");
        if is_priority {
            priority_lines.push(l);
        } else {
            other_lines.push(l);
        }
    }
    let mut out = String::new();
    for l in priority_lines.into_iter().chain(other_lines) {
        if !out.is_empty() {
            out.push('\n');
        }
        if out.chars().count() + l.chars().count() > max_chars {
            let rem = max_chars.saturating_sub(out.chars().count());
            out.extend(l.chars().take(rem));
            break;
        }
        out.push_str(l);
    }
    out
}

pub fn build_item_ai_context(conn: &Connection, item_id: i64) -> AppResult<ItemAiContext> {
    let row: Option<(String, String, String, String, String, String, String, String)> = conn
        .query_row(
            "SELECT COALESCE(title,''), COALESCE(title_ja,''), COALESCE(title_zh,''), \
             COALESCE(shop_name,''), COALESCE(author,''), COALESCE(category_name,''), \
             COALESCE(description,''), COALESCE(notes,'') \
             FROM items WHERE id = ?1 AND status <> 'trashed'",
            params![item_id],
            |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                    r.get(6)?,
                    r.get(7)?,
                ))
            },
        )
        .optional().map_err(db_err)?;
    let Some((title, title_ja, title_zh, shop_name, author, booth_category, description, notes)) =
        row
    else {
        return Err(AppError::not_found("素材条目不存在"));
    };

    let mut tags = Vec::new();
    {
        let mut st = conn.prepare(
            "SELECT t.name FROM item_tags it JOIN tags t ON t.id = it.tag_id WHERE it.item_id = ?1 ORDER BY t.name LIMIT 30",
        ).map_err(db_err)?;
        for t in st.query_map(params![item_id], |r| r.get::<_, String>(0)).map_err(db_err)?.flatten() {
            tags.push(t);
        }
    }

    let mut asset_names = Vec::new();
    {
        let mut st = conn.prepare(
            "SELECT path FROM assets WHERE item_id = ?1 AND status <> 'trashed' ORDER BY id LIMIT 20",
        ).map_err(db_err)?;
        for path_str in st.query_map(params![item_id], |r| r.get::<_, String>(0)).map_err(db_err)?.flatten() {
            let fname = std::path::Path::new(&path_str)
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or(&path_str)
                .to_string();
            if !fname.is_empty() {
                asset_names.push(fname);
            }
        }
    }

    let mut archive_paths = Vec::new();
    {
        let mut st = conn.prepare(
            "SELECT e.entry_path FROM archive_entries e \
             JOIN assets a ON a.id = e.asset_id \
             WHERE a.item_id = ?1 AND a.status <> 'trashed' AND e.is_dir = 0 \
             ORDER BY CASE \
               WHEN LOWER(e.entry_path) LIKE '%.unitypackage' THEN 0 \
               WHEN LOWER(e.entry_path) LIKE '%.prefab' THEN 1 \
               WHEN LOWER(e.entry_path) LIKE '%.fbx' THEN 2 \
               WHEN LOWER(e.entry_path) LIKE '%.mat' THEN 3 \
               WHEN LOWER(e.entry_path) LIKE '%.anim' OR LOWER(e.entry_path) LIKE '%.controller' THEN 4 \
               ELSE 5 END, e.id \
             LIMIT 40",
        ).map_err(db_err)?;
        for p in st.query_map(params![item_id], |r| r.get::<_, String>(0)).map_err(db_err)?.flatten() {
            archive_paths.push(p);
        }
    }

    // Controlled vocabulary: enabled categories tree
    let mut parents: Vec<(String, String)> = Vec::new();
    let mut subs_by_parent: HashMap<String, Vec<(String, String)>> = HashMap::new();
    {
        let mut st = conn.prepare(
            "SELECT id, parent_id, name FROM categories WHERE enabled = 1 ORDER BY sort, id",
        ).map_err(db_err)?;
        for (cid, pid, name) in st.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, Option<String>>(1)?,
                r.get::<_, String>(2)?,
            ))
        }).map_err(db_err)?.flatten() {
            if let Some(p) = pid {
                subs_by_parent.entry(p).or_default().push((cid, name));
            } else {
                parents.push((cid, name));
            }
        }
    }
    let mut cat_lines = Vec::new();
    for (pid, pname) in &parents {
        if let Some(subs) = subs_by_parent.get(pid) {
            let sub_s = subs
                .iter()
                .map(|(sid, sname)| format!("{sid}({sname})"))
                .collect::<Vec<_>>()
                .join(", ");
            cat_lines.push(format!("- {pid}({pname}): [{sub_s}]"));
        } else {
            cat_lines.push(format!("- {pid}({pname})"));
        }
    }

    // Registered avatars & aliases (compact list)
    let mut avatar_lines = Vec::new();
    {
        let mut st = conn.prepare("SELECT id, name FROM avatars ORDER BY sort, id LIMIT 120").map_err(db_err)?;
        let mut avs = Vec::new();
        for pair in st.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))).map_err(db_err)?.flatten() {
            avs.push(pair);
        }
        let mut aliases_by_id: HashMap<i64, Vec<String>> = HashMap::new();
        let mut ast = conn.prepare("SELECT avatar_id, alias FROM avatar_aliases LIMIT 400").map_err(db_err)?;
        for (aid, al) in ast.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))).map_err(db_err)?.flatten() {
            aliases_by_id.entry(aid).or_default().push(al);
        }
        for (aid, name) in avs {
            if let Some(als) = aliases_by_id.get(&aid) {
                let sample: Vec<&str> = als.iter().take(4).map(|s| s.as_str()).collect();
                avatar_lines.push(format!("{name} ({})", sample.join("/")));
            } else {
                avatar_lines.push(name);
            }
        }
    }

    Ok(ItemAiContext {
        item_id,
        title,
        title_ja,
        title_zh,
        shop_name,
        author,
        booth_category,
        description_excerpt: excerpt_description(&description, 1200),
        notes: notes.chars().take(300).collect(),
        tags,
        asset_names,
        archive_paths,
        categories_text: cat_lines.join("\n"),
        registered_avatars_text: avatar_lines.join(", "),
    })
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct AiAvatarSuggestion {
    pub name: String,
    #[serde(default = "default_conf")]
    pub confidence: f64,
    #[serde(default)]
    pub evidence: String,
}

fn default_conf() -> f64 {
    0.75
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct AiClassifyOutput {
    #[serde(default)]
    pub cat_id: Option<String>,
    #[serde(default)]
    pub cat_sub_id: Option<String>,
    #[serde(default = "default_conf")]
    pub cat_confidence: f64,
    #[serde(default)]
    pub is_universal: Option<bool>,
    #[serde(default)]
    pub avatars: Vec<AiAvatarSuggestion>,
    #[serde(default)]
    pub reason: String,
}

pub fn parse_ai_classify_value(val: &Value) -> AppResult<AiClassifyOutput> {
    let mut parsed: AiClassifyOutput = serde_json::from_value(val.clone())
        .map_err(|e| AppError::upstream(format!("AI 分类结果字段格式不符: {e}")))?;
    parsed.cat_confidence = if parsed.cat_confidence.is_finite() { parsed.cat_confidence.clamp(0.0, 1.0) } else { 0.0 };
    parsed.cat_id = parsed
        .cat_id
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    parsed.cat_sub_id = parsed
        .cat_sub_id
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    parsed.reason = parsed.reason.trim().chars().take(240).collect();
    for av in &mut parsed.avatars {
        av.name = av.name.trim().to_string();
        av.confidence = if av.confidence.is_finite() { av.confidence.clamp(0.0, 1.0) } else { 0.0 };
        av.evidence = av.evidence.trim().chars().take(160).collect();
    }
    parsed.avatars.retain(|a| !a.name.is_empty());
    parsed.avatars.truncate(16);
    Ok(parsed)
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AiClassifyApplySummary {
    pub item_id: i64,
    pub category_id: Option<String>,
    pub sub_category_id: Option<String>,
    pub confidence: f64,
    pub reason: String,
    pub applied: bool,
    pub suggested: bool,
    pub protected: bool,
    pub is_universal: Option<bool>,
    pub avatars_linked: usize,
    pub candidates_added: usize,
    pub undo_id: Option<i64>,
}

const AI_CLASSIFY_UNDO_COLS: [&str; 15] = [
    "cat_id",
    "cat_sub_id",
    "cat_source",
    "cat_confidence",
    "cat_reason",
    "cat_evidence",
    "cat_assigned_at",
    "cat_suggest_id",
    "cat_suggest_sub_id",
    "cat_suggest_confidence",
    "cat_suggest_reason",
    "cat_suggest_evidence",
    "cat_suggest_at",
    "is_universal",
    "universal_source",
];

fn snapshot_item_ai_cols(conn: &Connection, item_id: i64) -> Option<Value> {
    conn.query_row(
        "SELECT cat_id, cat_sub_id, cat_source, cat_confidence, cat_reason, cat_evidence, cat_assigned_at, \
         cat_suggest_id, cat_suggest_sub_id, cat_suggest_confidence, cat_suggest_reason, cat_suggest_evidence, cat_suggest_at, \
         is_universal, universal_source FROM items WHERE id = ?1",
        params![item_id],
        |r| {
            Ok(json!({
                "cat_id": r.get::<_, Option<String>>(0)?,
                "cat_sub_id": r.get::<_, Option<String>>(1)?,
                "cat_source": r.get::<_, Option<String>>(2)?,
                "cat_confidence": r.get::<_, Option<f64>>(3)?,
                "cat_reason": r.get::<_, Option<String>>(4)?,
                "cat_evidence": r.get::<_, Option<String>>(5)?,
                "cat_assigned_at": r.get::<_, Option<String>>(6)?,
                "cat_suggest_id": r.get::<_, Option<String>>(7)?,
                "cat_suggest_sub_id": r.get::<_, Option<String>>(8)?,
                "cat_suggest_confidence": r.get::<_, Option<f64>>(9)?,
                "cat_suggest_reason": r.get::<_, Option<String>>(10)?,
                "cat_suggest_evidence": r.get::<_, Option<String>>(11)?,
                "cat_suggest_at": r.get::<_, Option<String>>(12)?,
                "is_universal": r.get::<_, i64>(13)?,
                "universal_source": r.get::<_, Option<String>>(14)?,
            }))
        },
    )
    .optional()
    .ok()
    .flatten()
}

/// Apply validated AI classification & avatar suggestions inside a single immediate transaction.
pub fn apply_ai_classify_result(
    conn: &mut Connection,
    item_id: i64,
    parsed: &AiClassifyOutput,
    allow_auto_apply: bool,
) -> AppResult<AiClassifyApplySummary> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate).map_err(db_err)?;
    let cur: Option<(Option<String>, Option<String>, Option<String>, Option<String>)> = tx
        .query_row(
            "SELECT cat_id, cat_sub_id, cat_source, universal_source FROM items WHERE id = ?1 AND status <> 'trashed'",
            params![item_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .optional().map_err(db_err)?;
    let Some((cur_cat, cur_sub, cur_cat_source, cur_univ_source)) = cur else {
        return Err(AppError::not_found("素材条目不存在"));
    };

    // 1. Validate category against enabled DB whitelist (never hallucinate invalid IDs)
    let mut valid_cat: Option<String> = None;
    let mut valid_sub: Option<String> = None;
    if let Some(ref cid) = parsed.cat_id {
        let ok_parent: bool = tx
            .query_row(
                "SELECT 1 FROM categories WHERE id = ?1 AND parent_id IS NULL AND enabled = 1",
                params![cid],
                |_| Ok(true),
            )
            .optional().map_err(db_err)?
            .unwrap_or(false);
        if ok_parent {
            valid_cat = Some(cid.clone());
            if let Some(ref sid) = parsed.cat_sub_id {
                let ok_sub: bool = tx
                    .query_row(
                        "SELECT 1 FROM categories WHERE id = ?1 AND parent_id = ?2 AND enabled = 1",
                        params![sid, cid],
                        |_| Ok(true),
                    )
                    .optional().map_err(db_err)?
                    .unwrap_or(false);
                if ok_sub {
                    valid_sub = Some(sid.clone());
                }
            }
        }
    }

    let before_snap = snapshot_item_ai_cols(&tx, item_id);
    let now = now_iso();
    let user_decided = matches!(cur_cat_source.as_deref(), Some("manual") | Some("confirmed"));
    let auto_threshold: f64 = get_setting(&tx, "category_auto_threshold")
        .and_then(|s| s.parse::<f64>().ok())
        .filter(|v| v.is_finite() && *v > 0.0 && *v <= 1.0)
        .unwrap_or(0.6);

    let reason_str = if parsed.reason.is_empty() {
        "AI 分类建议".to_string()
    } else {
        format!("AI: {}", parsed.reason)
    };
    let evidence_json = json!([{
        "field": "ai",
        "rule": "ai_classify",
        "matched": parsed.reason,
        "gain": (parsed.cat_confidence * 100.0).round() / 100.0,
        "cat": valid_cat,
        "sub": valid_sub,
    }])
    .to_string();

    let mut applied = false;
    let mut suggested = false;
    let mut protected = false;

    if let Some(ref cid) = valid_cat {
        let same_as_current = cur_cat.as_deref() == Some(cid.as_str())
            && cur_sub.as_deref() == valid_sub.as_deref();
        if user_decided {
            protected = true;
            if !same_as_current {
                tx.execute(
                    "UPDATE items SET cat_suggest_id=?1, cat_suggest_sub_id=?2, cat_suggest_confidence=?3, \
                     cat_suggest_reason=?4, cat_suggest_evidence=?5, cat_suggest_at=?6 WHERE id=?7",
                    params![cid, valid_sub, parsed.cat_confidence, reason_str, evidence_json, now, item_id],
                ).map_err(db_err)?;
                suggested = true;
            }
        } else if allow_auto_apply && parsed.cat_confidence >= auto_threshold {
            tx.execute(
                "UPDATE items SET cat_id=?1, cat_sub_id=?2, cat_source='auto', cat_confidence=?3, \
                 cat_reason=?4, cat_evidence=?5, cat_assigned_at=?6, \
                 cat_suggest_id=NULL, cat_suggest_sub_id=NULL, cat_suggest_confidence=NULL, \
                 cat_suggest_reason=NULL, cat_suggest_evidence=NULL, cat_suggest_at=NULL \
                 WHERE id=?7",
                params![cid, valid_sub, parsed.cat_confidence, reason_str, evidence_json, now, item_id],
            ).map_err(db_err)?;
            applied = true;
        } else if !same_as_current {
            tx.execute(
                "UPDATE items SET cat_suggest_id=?1, cat_suggest_sub_id=?2, cat_suggest_confidence=?3, \
                 cat_suggest_reason=?4, cat_suggest_evidence=?5, cat_suggest_at=?6 WHERE id=?7",
                params![cid, valid_sub, parsed.cat_confidence, reason_str, evidence_json, now, item_id],
            ).map_err(db_err)?;
            suggested = true;
        }
    }

    if let Some(univ) = parsed.is_universal {
        if allow_auto_apply && parsed.cat_confidence >= auto_threshold && cur_univ_source.as_deref() != Some("manual") {
            let flag = if univ { 1 } else { 0 };
            let src: Option<&str> = if univ { Some("auto") } else { None };
            tx.execute(
                "UPDATE items SET is_universal=?1, universal_source=?2 WHERE id=?3",
                params![flag, src, item_id],
            ).map_err(db_err)?;
        }
    }

    // 2. Process AI avatar suggestions with ambiguity gate & manual/exclude protection
    let mut reg_map: HashMap<String, i64> = HashMap::new();
    {
        let mut st = tx.prepare("SELECT id, name, name_norm FROM avatars").map_err(db_err)?;
        for (aid, name, norm) in st.query_map([], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        }).map_err(db_err)?.flatten() {
            reg_map.insert(norm.to_lowercase(), aid);
            reg_map.insert(name.trim().to_lowercase(), aid);
        }
        let mut ast = tx.prepare("SELECT avatar_id, alias, alias_norm FROM avatar_aliases").map_err(db_err)?;
        for (aid, al, norm) in ast.query_map([], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        }).map_err(db_err)?.flatten() {
            reg_map.insert(norm.to_lowercase(), aid);
            reg_map.insert(al.trim().to_lowercase(), aid);
        }
    }

    let mut existing_avatar_ids: HashSet<i64> = HashSet::new();
    {
        let mut st = tx.prepare("SELECT avatar_id FROM item_avatars WHERE item_id = ?1").map_err(db_err)?;
        for aid in st.query_map(params![item_id], |r| r.get::<_, i64>(0)).map_err(db_err)?.flatten() {
            existing_avatar_ids.insert(aid);
        }
    }

    let mut avatars_linked = 0usize;
    let mut candidates_added = 0usize;
    let mut undo_changes: Vec<Value> = Vec::new();
    let mut seen_keys: HashSet<String> = HashSet::new();

    for av in &parsed.avatars {
        if av.confidence < 0.55 {
            continue;
        }
        let norm_key = av.name.trim().to_lowercase();
        if norm_key.is_empty() || !seen_keys.insert(norm_key.clone()) {
            continue;
        }
        let catalog_hit = lookup_by_name_or_alias(&av.name);
        let is_latin = norm_key.is_ascii();
        let amb = classify_alias_ambiguity(&norm_key, is_latin, catalog_hit.map(|c| c.ambiguity));
        if matches!(amb, AvatarAmbiguity::Short) && catalog_hit.is_none() && !reg_map.contains_key(&norm_key) {
            continue;
        }

        // Try matching a registered avatar directly or via canonical catalog name/aliases
        let mut matched_aid = reg_map.get(&norm_key).copied();
        if matched_aid.is_none() {
            if let Some(canon) = catalog_hit {
                matched_aid = reg_map
                    .get(&canon.key.to_lowercase())
                    .or_else(|| reg_map.get(&canon.canonical_name.to_lowercase()))
                    .or_else(|| reg_map.get(&canon.jp_name.to_lowercase()))
                    .copied();
                if matched_aid.is_none() {
                    for &(al, _) in canon.aliases {
                        if let Some(aid) = reg_map.get(&al.to_lowercase()).copied() {
                            matched_aid = Some(aid);
                            break;
                        }
                    }
                }
            }
        }

        if let Some(aid) = matched_aid {
            if !existing_avatar_ids.contains(&aid) {
                let ev = json!({
                    "sources": ["ai_classify"],
                    "evidence": [if av.evidence.is_empty() { format!("AI: {}", av.name) } else { av.evidence.clone() }],
                })
                .to_string();
                let conf = (av.confidence * 1000.0).round() / 1000.0;
                tx.execute(
                    "INSERT INTO item_avatars(item_id, avatar_id, match, confidence, evidence, source) \
                     VALUES (?1, ?2, 'any', ?3, ?4, 'auto')",
                    params![item_id, aid, conf, ev],
                ).map_err(db_err)?;
                existing_avatar_ids.insert(aid);
                avatars_linked += 1;
                undo_changes.push(json!({
                    "table": "item_avatars",
                    "key": { "item_id": item_id, "avatar_id": aid },
                    "columns": ["match", "confidence", "evidence", "source"],
                    "before": Value::Null,
                    "after": { "match": "any", "confidence": conf, "evidence": ev, "source": "auto" },
                }));
            }
        } else {
            // Unregistered avatar -> insert into item_avatar_candidates as pending (never overwrite accepted/dismissed)
            let canonical_key = catalog_hit.map(|c| c.key.to_string());
            let display_name = catalog_hit
                .map(|c| c.canonical_name.to_string())
                .unwrap_or_else(|| av.name.clone());
            let booth_id = catalog_hit.and_then(|c| c.booth_item_ids.first().map(|s| s.to_string()));
            let ev_json = json!([if av.evidence.is_empty() {
                format!("ai_classify: {}", av.name)
            } else {
                format!("ai_classify: {}", av.evidence)
            }])
            .to_string();
            let conf = (av.confidence * 1000.0).round() / 1000.0;
            let before_cand: Option<(i64, Option<String>, f64, String, String, String)> = tx
                .query_row(
                    "SELECT id, booth_item_id, confidence, evidence_json, state, updated_at                      FROM item_avatar_candidates                      WHERE item_id = ?1 AND IFNULL(canonical_key, LOWER(display_name)) = IFNULL(?2, LOWER(?3))",
                    params![item_id, canonical_key, display_name],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?)),
                )
                .optional()
                .map_err(db_err)?;
            if let Some((cid, old_bid, old_conf, old_ev, old_state, old_upd)) = before_cand {
                if old_state == "pending" {
                    let new_conf = old_conf.max(conf);
                    let new_bid = old_bid.clone().or_else(|| booth_id.clone());
                    tx.execute(
                        "UPDATE item_avatar_candidates SET confidence=?1, booth_item_id=?2, evidence_json=?3, updated_at=?4 WHERE id=?5",
                        params![new_conf, new_bid, ev_json, now, cid],
                    ).map_err(db_err)?;
                    candidates_added += 1;
                    undo_changes.push(json!({
                        "table": "item_avatar_candidates",
                        "key": { "id": cid },
                        "columns": ["booth_item_id", "confidence", "evidence_json", "updated_at"],
                        "before": { "booth_item_id": old_bid, "confidence": old_conf, "evidence_json": old_ev, "updated_at": old_upd },
                        "after": { "booth_item_id": new_bid, "confidence": new_conf, "evidence_json": ev_json, "updated_at": now },
                    }));
                }
            } else {
                tx.execute(
                    "INSERT INTO item_avatar_candidates(item_id, avatar_id, canonical_key, display_name, booth_item_id, confidence, source, evidence_json, state, created_at, updated_at)                      VALUES (?1, NULL, ?2, ?3, ?4, ?5, 'ai_classify', ?6, 'pending', ?7, ?7)",
                    params![item_id, canonical_key, display_name, booth_id, conf, ev_json, now],
                ).map_err(db_err)?;
                let cid = tx.last_insert_rowid();
                candidates_added += 1;
                undo_changes.push(json!({
                    "table": "item_avatar_candidates",
                    "key": { "id": cid },
                    "columns": [
                        "item_id", "avatar_id", "canonical_key", "display_name",
                        "booth_item_id", "confidence", "source", "evidence_json",
                        "state", "created_at", "updated_at"
                    ],
                    "before": Value::Null,
                    "after": {
                        "item_id": item_id,
                        "avatar_id": Value::Null,
                        "canonical_key": canonical_key,
                        "display_name": display_name,
                        "booth_item_id": booth_id,
                        "confidence": conf,
                        "source": "ai_classify",
                        "evidence_json": ev_json,
                        "state": "pending",
                        "created_at": now,
                        "updated_at": now,
                    },
                }));
            }
        }
    }

    let after_snap = snapshot_item_ai_cols(&tx, item_id);
    if let (Some(b), Some(a)) = (before_snap, after_snap) {
        if b != a {
            undo_changes.insert(
                0,
                json!({
                    "table": "items",
                    "key": { "id": item_id },
                    "columns": AI_CLASSIFY_UNDO_COLS,
                    "before": b,
                    "after": a,
                }),
            );
        }
    }

    let undo_id = if !undo_changes.is_empty() {
        let _ = tx.execute("UPDATE items SET updated_at = ?1 WHERE id = ?2", params![now, item_id]);
        sync_items_fts(&tx, item_id);
        mark_search_dirty(&tx, item_id);
        record_undo(&tx, "ai_classify", "AI 分类与适用模型建议", &undo_changes)
    } else {
        None
    };

    tx.commit().map_err(db_err)?;
    Ok(AiClassifyApplySummary {
        item_id,
        category_id: valid_cat,
        sub_category_id: valid_sub,
        confidence: parsed.cat_confidence,
        reason: parsed.reason.clone(),
        applied,
        suggested,
        protected,
        is_universal: parsed.is_universal,
        avatars_linked,
        candidates_added,
        undo_id,
    })
}

pub async fn ai_classify_single_item(
    state: &AppState,
    item_id: i64,
    allow_auto_apply: bool,
) -> AppResult<AiClassifyApplySummary> {
    let (cfg, ctx) = {
        let conn = state.db.conn()?;
        (
            load_ai_enrich_config(&conn),
            build_item_ai_context(&conn, item_id)?,
        )
    };

    let system_prompt = "\
You are a VRChat / BOOTH 3D asset classification expert.
Given a local asset's metadata, archive file paths, and the user's category tree + registered avatar list, return ONLY a single valid JSON object (no prose, no markdown):
{
  \"cat_id\": \"<one top-level category id from the provided tree, or null>\",
  \"cat_sub_id\": \"<matching sub-category id under cat_id, or null>\",
  \"cat_confidence\": 0.0_to_1.0,
  \"is_universal\": true_or_false,
  \"avatars\": [
    { \"name\": \"<avatar name>\", \"confidence\": 0.0_to_1.0, \"evidence\": \"<short reason>\" }
  ],
  \"reason\": \"<concise 1-sentence reason in Chinese>\"
}
Rules:
1. cat_id and cat_sub_id MUST come strictly from the provided category tree.
2. Only list avatars that are positively compatible/supported (ignore negated disclaimers like 'not for X'). Prefer exact names from the registered avatars list when matching.
3. Set is_universal=true only for avatar-agnostic assets (shaders, tools, audio, particles, general props/accessories).";

    let user_prompt = format!(
        "Title: {}\nTitle (JA): {}\nTitle (ZH): {}\nShop: {} | Author: {}\nBOOTH Category: {}\nTags: {}\nAsset Files: {}\nArchive Paths:\n{}\nDescription:\n{}\nNotes: {}\n\nAllowed Categories:\n{}\n\nRegistered Avatars:\n{}",
        ctx.title,
        ctx.title_ja,
        ctx.title_zh,
        ctx.shop_name,
        ctx.author,
        ctx.booth_category,
        ctx.tags.join(", "),
        ctx.asset_names.join(", "),
        ctx.archive_paths.join("\n"),
        ctx.description_excerpt,
        ctx.notes,
        ctx.categories_text,
        ctx.registered_avatars_text,
    );

    let raw_val = call_ai_json_completion(&cfg, system_prompt, &user_prompt, 800).await?;
    let parsed = parse_ai_classify_value(&raw_val)?;

    let mut conn = state.db.conn()?;
    apply_ai_classify_result(&mut conn, item_id, &parsed, allow_auto_apply)
}

/// POST /api/items/{id}/ai-classify
pub async fn post_ai_classify_item(
    State(state): State<AppState>,
    AxumPath(id_raw): AxumPath<String>,
    body: Option<Json<Value>>,
) -> ApiResult<Json<Value>> {
    let item_id = parse_pos_i64(&id_raw, "itemId")?;
    let allow_auto_apply = body
        .as_ref()
        .and_then(|Json(v)| v.get("apply"))
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let summary = ai_classify_single_item(&state, item_id, allow_auto_apply).await?;
    Ok(Json(serde_json::to_value(summary).unwrap_or_else(|_| json!({}))))
}

/// POST /api/items/ai-classify/batch
pub async fn post_ai_classify_batch(
    State(state): State<AppState>,
    body: Option<Json<Value>>,
) -> ApiResult<Json<Value>> {
    let obj = body.as_ref().and_then(|Json(v)| v.as_object());
    let only_uncat = obj
        .and_then(|m| m.get("onlyUncategorized"))
        .and_then(|v| v.as_bool())
        .unwrap_or(true);
    let apply = obj
        .and_then(|m| m.get("apply"))
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let limit = obj
        .and_then(|m| m.get("limit"))
        .and_then(|v| v.as_i64())
        .unwrap_or(100)
        .clamp(1, 500);
    let mut seen_req = HashSet::new();
    let raw_explicit_ids: Vec<i64> = obj
        .and_then(|m| m.get("itemIds"))
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|x| x.as_i64().filter(|n| *n > 0))
                .filter(|n| seen_req.insert(*n))
                .take(500)
                .collect()
        })
        .unwrap_or_default();

    let conn = state.db.conn()?;
    let cfg = load_ai_enrich_config(&conn);
    if !cfg.is_configured() {
        return Err(AppError::invalid(
            "尚未配置 AI 模型接口，请先在设置 → AI 中填写 API Base 与模型名称",
        )
        .into());
    }

    let explicit_ids: Vec<i64> = if raw_explicit_ids.is_empty() {
        Vec::new()
    } else {
        let mut valid = Vec::with_capacity(raw_explicit_ids.len());
        for iid in raw_explicit_ids {
            let exists: bool = conn
                .query_row(
                    "SELECT 1 FROM items WHERE id = ?1 AND status <> 'trashed'",
                    params![iid],
                    |_| Ok(true),
                )
                .optional()?
                .unwrap_or(false);
            if exists {
                valid.push(iid);
            }
        }
        valid
    };

    // Deduplicate active ai_classify job unless explicit itemIds are provided
    if explicit_ids.is_empty() {
        let existing: Option<i64> = conn
            .query_row(
                "SELECT id FROM jobs WHERE kind = 'ai_classify' AND state IN ('queued','resolving','fetching','indexing') ORDER BY id DESC LIMIT 1",
                [],
                |r| r.get(0),
            )
            .optional()?;
        if let Some(job_id) = existing {
            return Ok(Json(json!({ "ok": true, "jobId": job_id, "reused": true })));
        }
    }

    let pending_count: i64 = if !explicit_ids.is_empty() {
        explicit_ids.len() as i64
    } else if only_uncat {
        let c: i64 = conn.query_row(
            "SELECT COUNT(*) FROM items WHERE status <> 'trashed' AND (cat_id IS NULL OR cat_id = '') AND (cat_source IS NULL OR cat_source NOT IN ('manual','confirmed'))",
            [],
            |r| r.get(0),
        )?;
        c.min(limit)
    } else {
        let c: i64 = conn.query_row(
            "SELECT COUNT(*) FROM items WHERE status <> 'trashed' AND (cat_source IS NULL OR cat_source NOT IN ('manual','confirmed'))",
            [],
            |r| r.get(0),
        )?;
        c.min(limit)
    };

    if pending_count == 0 {
        return Ok(Json(json!({ "ok": true, "jobId": Value::Null, "pendingCount": 0, "reused": false })));
    }

    let payload = json!({
        "itemIds": explicit_ids,
        "onlyUncategorized": only_uncat,
        "apply": apply,
        "limit": limit,
        "total": pending_count,
        "done": 0,
    });
    conn.execute(
        "INSERT INTO jobs(kind, item_id, payload, state, attempts, priority, created_at) \
         VALUES ('ai_classify', NULL, ?1, 'queued', 0, 3, ?2)",
        params![payload.to_string(), now_iso()],
    )?;
    let job_id = conn.last_insert_rowid();
    Ok(Json(json!({
        "ok": true,
        "jobId": job_id,
        "pendingCount": pending_count,
        "reused": false,
    })))
}

// ============================================================================
// Phase 2: AI BOOTH Link Search & Verification (L1 Local -> L2 Recall -> L3 Verify)
// ============================================================================

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AiBoothCandidate {
    pub booth_item_id: String,
    pub url: String,
    pub title: String,
    pub shop_name: Option<String>,
    pub price: Option<String>,
    pub thumbnail_url: Option<String>,
    pub score: f64,
    pub source: String,
    pub reason: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AiFindBoothResult {
    pub item_id: i64,
    pub queries: Vec<String>,
    pub local_signal_ids: Vec<String>,
    pub candidates: Vec<AiBoothCandidate>,
}

/// L1: extract BOOTH IDs and short README snippets from DB metadata & bounded archive entries.
pub fn extract_local_booth_signals(conn: &Connection, item_id: i64) -> (Vec<String>, Vec<String>) {
    let mut ids: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut push_ids = |text: &str| {
        for id in av_core::booth::extract_all_booth_ids(text) {
            if seen.insert(id.clone()) && ids.len() < 8 {
                ids.push(id);
            }
        }
    };

    if let Ok((title, title_ja, desc, notes)) = conn.query_row(
        "SELECT COALESCE(title,''), COALESCE(title_ja,''), COALESCE(description,''), COALESCE(notes,'') \
         FROM items WHERE id = ?1",
        params![item_id],
        |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
            ))
        },
    ) {
        push_ids(&title);
        push_ids(&title_ja);
        push_ids(&desc);
        push_ids(&notes);
    }

    if let Ok(mut st) = conn.prepare(
        "SELECT path FROM assets WHERE item_id = ?1 AND status <> 'trashed' ORDER BY id LIMIT 20",
    ) {
        if let Ok(rows) = st.query_map(params![item_id], |r| r.get::<_, String>(0)) {
            for p in rows.flatten() {
                push_ids(&p);
            }
        }
    }

    let mut archive_candidates: Vec<(String, String)> = Vec::new();
    if let Ok(mut st) = conn.prepare(
        "SELECT a.path, e.entry_path FROM archive_entries e \
         JOIN assets a ON a.id = e.asset_id \
         WHERE a.item_id = ?1 AND a.status = 'present' AND e.is_dir = 0 \
         ORDER BY CASE \
           WHEN LOWER(e.entry_path) LIKE '%.url' OR LOWER(e.entry_path) LIKE '%.webloc' THEN 0 \
           WHEN LOWER(e.entry_path) LIKE '%readme%' THEN 1 \
           WHEN LOWER(e.entry_path) LIKE '%manual%' OR LOWER(e.entry_path) LIKE '%info%' THEN 2 \
           ELSE 9 END, LENGTH(e.entry_path) ASC \
         LIMIT 40",
    ) {
        if let Ok(rows) = st.query_map(params![item_id], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        }) {
            for (ap, ep) in rows.flatten() {
                push_ids(&ep);
                let low = ep.to_ascii_lowercase();
                let is_signal_file = low.ends_with(".url")
                    || low.ends_with(".webloc")
                    || ((low.ends_with(".txt") || low.ends_with(".md"))
                        && (low.contains("readme") || low.contains("manual") || low.contains("info")));
                if is_signal_file && archive_candidates.len() < 3 {
                    archive_candidates.push((ap, ep));
                }
            }
        }
    }

    let mut excerpts: Vec<String> = Vec::new();
    if !archive_candidates.is_empty() {
        if let Ok(tmp) = tempfile::tempdir() {
            for (idx, (archive_path, entry_path)) in archive_candidates.into_iter().enumerate() {
                let ap = std::path::Path::new(&archive_path);
                if !ap.is_file() {
                    continue;
                }
                let dest = tmp.path().join(format!("sig_{idx}.txt"));
                if av_core::archive::extract_archive_entry_to_file(ap, &entry_path, &dest, 64 * 1024)
                    .is_ok()
                {
                    if let Ok(bytes) = std::fs::read(&dest) {
                        let txt = String::from_utf8_lossy(&bytes);
                        push_ids(&txt);
                        let snippet: String = txt
                            .lines()
                            .map(str::trim)
                            .filter(|l| !l.is_empty())
                            .take(12)
                            .collect::<Vec<_>>()
                            .join("\n")
                            .chars()
                            .take(600)
                            .collect();
                        if !snippet.is_empty() {
                            excerpts.push(format!("[{entry_path}]\n{snippet}"));
                        }
                    }
                }
            }
        }
    }

    (ids, excerpts)
}

pub fn parse_ai_search_queries(val: &Value) -> Vec<String> {
    val.get("queries")
        .and_then(|v| v.as_array())
        .map(|arr| {
            let mut out = Vec::new();
            let mut seen = HashSet::new();
            for item in arr {
                if let Some(q) = item.as_str() {
                    let trimmed: String = q.trim().chars().take(80).collect();
                    let k = trimmed.to_lowercase();
                    if trimmed.chars().count() >= 2 && seen.insert(k) {
                        out.push(trimmed);
                        if out.len() >= 3 {
                            break;
                        }
                    }
                }
            }
            out
        })
        .unwrap_or_default()
}

pub fn parse_ai_booth_scores(val: &Value) -> HashMap<String, (f64, String)> {
    let mut map = HashMap::new();
    if let Some(arr) = val.get("rankings").and_then(|v| v.as_array()) {
        for row in arr {
            let Some(id) = row
                .get("booth_item_id")
                .or_else(|| row.get("id"))
                .and_then(|v| v.as_str().map(str::to_string).or_else(|| v.as_i64().map(|n| n.to_string())))
            else {
                continue;
            };
            let raw_score = row.get("score").and_then(|v| v.as_f64()).unwrap_or(0.0);
            let score = if raw_score.is_finite() {
                raw_score.clamp(0.0, 1.0)
            } else {
                0.0
            };
            let reason: String = row
                .get("reason")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .chars()
                .take(180)
                .collect();
            map.insert(id.trim().to_string(), (score, reason));
        }
    }
    map
}

static BOOTH_SEARCH_CACHE: std::sync::LazyLock<
    std::sync::Mutex<HashMap<String, (std::time::Instant, Vec<String>)>>,
> = std::sync::LazyLock::new(|| std::sync::Mutex::new(HashMap::new()));

fn normalize_booth_cache_key(query: &str) -> String {
    query.trim().to_lowercase()
}

fn booth_search_cache_get(query: &str) -> Option<Vec<String>> {
    let key = normalize_booth_cache_key(query);
    if key.is_empty() {
        return None;
    }
    let guard = BOOTH_SEARCH_CACHE.lock().ok()?;
    let (ts, ids) = guard.get(&key)?;
    if ts.elapsed() < Duration::from_secs(300) {
        Some(ids.clone())
    } else {
        None
    }
}

fn booth_search_cache_set(query: &str, ids: &[String]) {
    let key = normalize_booth_cache_key(query);
    if key.is_empty() {
        return;
    }
    if let Ok(mut guard) = BOOTH_SEARCH_CACHE.lock() {
        if guard.len() >= 64 {
            guard.retain(|_, (ts, _)| ts.elapsed() < Duration::from_secs(300));
            if guard.len() >= 64 {
                if let Some(oldest_key) = guard
                    .iter()
                    .min_by_key(|(_, (ts, _))| *ts)
                    .map(|(k, _)| k.clone())
                {
                    guard.remove(&oldest_key);
                }
            }
        }
        guard.insert(key, (std::time::Instant::now(), ids.to_vec()));
    }
}

pub async fn ai_find_booth_for_item_at(
    state: &AppState,
    item_id: i64,
    booth_base_url: &str,
) -> AppResult<AiFindBoothResult> {
    let (cfg, ctx, local_ids, readme_excerpts) = {
        let conn = state.db.conn()?;
        let cfg = load_ai_enrich_config(&conn);
        let ctx = build_item_ai_context(&conn, item_id)?;
        let (local_ids, excerpts) = extract_local_booth_signals(&conn, item_id);
        (cfg, ctx, local_ids, excerpts)
    };

    if !cfg.is_configured() && local_ids.is_empty() {
        return Err(AppError::invalid(
            "尚未配置 AI 模型接口，且本地未检测到 BOOTH 链接线索",
        ));
    }

    static BOOTH_SEARCH_SEM: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);
    let is_live_booth = url::Url::parse(booth_base_url)
        .ok()
        .and_then(|u| {
            u.host_str()
                .map(|h| u.scheme() == "https" && (h == "booth.pm" || h.ends_with(".booth.pm")))
        })
        .unwrap_or(false);

    let mut queries: Vec<String> = Vec::new();
    let mut candidate_ids: Vec<(String, &'static str)> = Vec::new();
    let mut seen_ids: HashSet<String> = HashSet::new();

    for lid in &local_ids {
        if seen_ids.insert(lid.clone()) && candidate_ids.len() < 5 {
            candidate_ids.push((lid.clone(), "local_signal"));
        }
    }

    // L2: AI query distillation + BOOTH public search recall when local signals are absent or sparse
    if candidate_ids.len() < 3 && cfg.is_configured() {
        let q_sys = "\
You generate concise BOOTH.pm search queries for a local VRChat 3D asset.
Return ONLY valid JSON (no markdown): {\"queries\": [\"q1\", \"q2\"]}
Rules:
1. Return 1 to 3 short search keywords (usually the core product name and/or shop name, stripping version numbers, file extensions, and generic words like zip/unitypackage/v1.0).
2. Preserve Japanese or English names exactly when present.";
        let q_user = format!(
            "Title: {}\nTitle (JA): {}\nShop: {}\nAsset Files: {}\nArchive Paths:\n{}\nREADME Excerpts:\n{}",
            ctx.title,
            ctx.title_ja,
            ctx.shop_name,
            ctx.asset_names.join(", "),
            ctx.archive_paths.iter().take(15).cloned().collect::<Vec<_>>().join("\n"),
            readme_excerpts.join("\n---\n"),
        );
        if let Ok(q_val) = call_ai_json_completion(&cfg, q_sys, &q_user, 200).await {
            queries = parse_ai_search_queries(&q_val);
        }
        if queries.is_empty() && !ctx.title.trim().is_empty() {
            queries.push(ctx.title.trim().chars().take(60).collect());
        }

        for q in &queries {
            if candidate_ids.len() >= 5 {
                break;
            }
            let found_ids = if is_live_booth {
                if let Some(cached) = booth_search_cache_get(q) {
                    cached
                } else {
                    tokio::time::sleep(Duration::from_millis(350)).await;
                    let _permit = BOOTH_SEARCH_SEM.acquire().await.ok();
                    match state.booth.search_item_ids_at(booth_base_url, q, 5).await {
                        Ok(ids) => {
                            booth_search_cache_set(q, &ids);
                            ids
                        }
                        Err(e) if e.code == "RATE_LIMITED" => return Err(e),
                        Err(_) => Vec::new(),
                    }
                }
            } else {
                match state.booth.search_item_ids_at(booth_base_url, q, 5).await {
                    Ok(ids) => ids,
                    Err(e) if e.code == "RATE_LIMITED" => return Err(e),
                    Err(_) => Vec::new(),
                }
            };
            for fid in found_ids {
                if seen_ids.insert(fid.clone()) && candidate_ids.len() < 5 {
                    candidate_ids.push((fid, "booth_search"));
                }
            }
        }
    }

    // Fetch metadata for up to 5 candidate IDs
    let mut fetched: Vec<(av_core::booth::BoothItemMeta, &'static str)> = Vec::new();
    for (idx, (cid, src)) in candidate_ids.into_iter().enumerate() {
        if is_live_booth && idx > 0 {
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
        let _permit = if is_live_booth {
            BOOTH_SEARCH_SEM.acquire().await.ok()
        } else {
            None
        };
        match state.booth.fetch_item_at(booth_base_url, &cid).await {
            Ok(meta) => fetched.push((meta, src)),
            Err(e) if e.code == "RATE_LIMITED" => return Err(e),
            Err(_) => {}
        }
    }

    if fetched.is_empty() {
        return Ok(AiFindBoothResult {
            item_id,
            queries,
            local_signal_ids: local_ids,
            candidates: Vec::new(),
        });
    }

    // L3: AI cross-verification & scoring
    let mut ai_scores: HashMap<String, (f64, String)> = HashMap::new();
    if cfg.is_configured() {
        let cand_text = fetched
            .iter()
            .map(|(m, src)| {
                let files = m
                    .files
                    .iter()
                    .take(8)
                    .map(|f| f.name.as_str())
                    .collect::<Vec<_>>()
                    .join(", ");
                let tags = m.tags.iter().take(12).cloned().collect::<Vec<_>>().join(", ");
                format!(
                    "- ID: {} | Source: {} | Title: {} | Shop: {} | Price: {} | Tags: {} | Files: {}",
                    m.item_id,
                    src,
                    m.title,
                    m.shop_name.as_deref().unwrap_or(""),
                    m.price.as_deref().unwrap_or(""),
                    tags,
                    files
                )
            })
            .collect::<Vec<_>>()
            .join("\n");

        let v_sys = "\
You match a local VRChat 3D asset against candidate BOOTH.pm listings.
Return ONLY valid JSON (no markdown):
{\"rankings\": [{\"booth_item_id\": \"<id>\", \"score\": 0.0_to_1.0, \"reason\": \"<concise 1-sentence reason in Chinese>\"}]}
Rules:
1. Score based on title similarity, shop/author match, downloadable file names, and README signals.
2. Strong local_signal ID matches should only score low if the listing is clearly unrelated (e.g. a dependency or base avatar link).";
        let v_user = format!(
            "Local Asset:\nTitle: {}\nShop: {}\nAsset Files: {}\nArchive Paths:\n{}\nREADME Excerpts:\n{}\n\nCandidates:\n{}",
            ctx.title,
            ctx.shop_name,
            ctx.asset_names.join(", "),
            ctx.archive_paths.iter().take(20).cloned().collect::<Vec<_>>().join("\n"),
            readme_excerpts.join("\n---\n"),
            cand_text,
        );
        if let Ok(v_val) = call_ai_json_completion(&cfg, v_sys, &v_user, 600).await {
            ai_scores = parse_ai_booth_scores(&v_val);
        }
    }

    let mut candidates: Vec<AiBoothCandidate> = fetched
        .into_iter()
        .map(|(m, src)| {
            let (score, reason) = ai_scores
                .remove(&m.item_id)
                .unwrap_or_else(|| {
                    if src == "local_signal" {
                        (0.85, "来自本地压缩包/元数据中的直接 BOOTH 链接线索".to_string())
                    } else {
                        (0.5, "来自 BOOTH 关键词搜索召回".to_string())
                    }
                });
            AiBoothCandidate {
                url: m.canonical_url,
                booth_item_id: m.item_id,
                title: m.title,
                shop_name: m.shop_name,
                price: m.price,
                thumbnail_url: m.images.into_iter().next(),
                score: (score * 100.0).round() / 100.0,
                source: src.to_string(),
                reason,
            }
        })
        .collect();

    candidates.sort_by(|a, b| {
        b.score
            .partial_cmp(&a.score)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    candidates.truncate(3);

    Ok(AiFindBoothResult {
        item_id,
        queries,
        local_signal_ids: local_ids,
        candidates,
    })
}

/// POST /api/items/{id}/ai-find-booth
pub async fn post_ai_find_booth_item(
    State(state): State<AppState>,
    AxumPath(id_raw): AxumPath<String>,
) -> ApiResult<Json<Value>> {
    let item_id = parse_pos_i64(&id_raw, "itemId")?;
    let result = ai_find_booth_for_item_at(&state, item_id, "https://booth.pm").await?;
    Ok(Json(serde_json::to_value(result).unwrap_or_else(|_| json!({}))))
}


/// Phase 3: Opt-in, deduplicated, non-blocking enqueue of AI classify / BOOTH search jobs
/// after import or scan. Never runs network/LLM I/O inline; strictly suggest-only.
pub fn maybe_enqueue_auto_ai_jobs(conn: &Connection, item_id: i64) {
    if item_id <= 0 {
        return;
    }
    let cfg = load_ai_enrich_config(conn);
    if !cfg.is_configured() {
        return;
    }
    let auto_classify = get_setting(conn, "ai_auto_classify_on_import").as_deref() == Some("1");
    let auto_find_booth = get_setting(conn, "ai_auto_find_booth_on_import").as_deref() == Some("1");
    if !auto_classify && !auto_find_booth {
        return;
    }

    let row: Option<(String, Option<String>, Option<String>, Option<String>)> = conn
        .query_row(
            "SELECT status, cat_id, cat_source, source_url FROM items WHERE id = ?1",
            params![item_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .optional()
        .ok()
        .flatten();
    let Some((status, cat_id, cat_source, source_url)) = row else {
        return;
    };
    if status == "trashed" {
        return;
    }

    let now = now_iso();
    if auto_classify {
        let missing_cat = cat_id.as_deref().map(str::trim).unwrap_or("").is_empty();
        let user_locked = matches!(cat_source.as_deref(), Some("manual") | Some("confirmed"));
        if missing_cat && !user_locked {
            let needle = format!("%[{item_id}]%");
            let dup: bool = conn
                .query_row(
                    "SELECT 1 FROM jobs WHERE kind = 'ai_classify'                      AND state IN ('queued','resolving','fetching','indexing')                      AND payload LIKE ?1 LIMIT 1",
                    params![needle],
                    |_| Ok(true),
                )
                .optional()
                .ok()
                .flatten()
                .unwrap_or(false);
            if !dup {
                let payload = json!({
                    "itemIds": [item_id],
                    "onlyUncategorized": true,
                    "apply": false,
                    "limit": 1,
                    "autoEnqueued": true,
                })
                .to_string();
                if let Err(err) = conn.execute(
                    "INSERT INTO jobs(kind, item_id, payload, state, attempts, priority, created_at) VALUES ('ai_classify', ?1, ?2, 'queued', 0, 8, ?3)",
                    params![item_id, payload, now],
                ) {
                    tracing::warn!(item_id, error = %err, "failed to auto-enqueue ai_classify job");
                }
            }
        }
    }

    if auto_find_booth {
        let missing_booth = source_url.as_deref().map(str::trim).unwrap_or("").is_empty();
        if missing_booth {
            let needle = format!("%\"itemId\":{item_id}%");
            let dup: bool = conn
                .query_row(
                    "SELECT 1 FROM jobs WHERE kind = 'ai_find_booth'                      AND state IN ('queued','resolving','fetching','indexing')                      AND payload LIKE ?1 LIMIT 1",
                    params![needle],
                    |_| Ok(true),
                )
                .optional()
                .ok()
                .flatten()
                .unwrap_or(false);
            if !dup {
                let payload = json!({
                    "itemId": item_id,
                    "autoEnqueued": true,
                })
                .to_string();
                if let Err(err) = conn.execute(
                    "INSERT INTO jobs(kind, item_id, payload, state, attempts, priority, created_at) VALUES ('ai_find_booth', ?1, ?2, 'queued', 0, 8, ?3)",
                    params![item_id, payload, now],
                ) {
                    tracing::warn!(item_id, error = %err, "failed to auto-enqueue ai_find_booth job");
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extract_json_payload_strips_think_and_fences() {
        let raw = "<think>reasoning here</think>\n```json\n{\"cat_id\":\"clothing\",\"cat_confidence\":0.9}\n```";
        let extracted = extract_json_payload(raw);
        let v: Value = serde_json::from_str(extracted).expect("valid json");
        assert_eq!(v["cat_id"].as_str(), Some("clothing"));
    }

    #[test]
    fn parse_ai_classify_clamps_confidence_and_trims() {
        let v = json!({
            "cat_id": "  clothing ",
            "cat_sub_id": " ",
            "cat_confidence": 1.8,
            "is_universal": false,
            "avatars": [
                { "name": " Manuka ", "confidence": 1.4, "evidence": "prefab" },
                { "name": "   ", "confidence": 0.9 }
            ],
            "reason": "  dress for Manuka  "
        });
        let parsed = parse_ai_classify_value(&v).unwrap();
        assert_eq!(parsed.cat_id.as_deref(), Some("clothing"));
        assert_eq!(parsed.cat_sub_id, None);
        assert_eq!(parsed.cat_confidence, 1.0);
        assert_eq!(parsed.avatars.len(), 1);
        assert_eq!(parsed.avatars[0].name, "Manuka");
        assert_eq!(parsed.avatars[0].confidence, 1.0);
        assert_eq!(parsed.reason, "dress for Manuka");
    }
}
