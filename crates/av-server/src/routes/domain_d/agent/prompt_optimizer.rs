use super::config::{
    build_openai_endpoint, load_agent_config, record_usage_log, resolve_agent_locale, AgentConfig,
};
use super::llm_client::{extract_usage_from_value, ThinkTagSplitter, TurnUsage};
use super::tools::truncate_str;
use crate::error::{ApiError, ApiResult};
use crate::state::AppState;
use av_core::error::AppError;
use axum::extract::State;
use axum::Json;
use serde_json::{json, Value};
use std::time::Duration;

pub(super) async fn call_llm_simple(
    client: &reqwest::Client,
    cfg: &AgentConfig,
    messages: &[Value],
    max_tokens: u32,
    timeout_secs: u64,
) -> Result<(String, TurnUsage), AppError> {
    let endpoint = build_openai_endpoint(&cfg.api_base);
    let parsed_ep = url::Url::parse(&endpoint)
        .map_err(|_| AppError::invalid("无效的 AI API Base URL"))?;
    if !av_core::translate::is_allowed_api_endpoint(&parsed_ep) {
        return Err(AppError::invalid(
            "AI API 仅支持 HTTPS 协议（或本机回环地址 http://127.0.0.1 / localhost）",
        ));
    }
    let body = json!({
        "model": cfg.model,
        "messages": messages,
        "temperature": 0.2,
        "max_tokens": max_tokens,
    });
    let mut req = client
        .post(&endpoint)
        .timeout(Duration::from_secs(timeout_secs))
        .json(&body);
    let key = cfg.api_key.trim();
    if !key.is_empty() {
        req = req.bearer_auth(key);
    }
    let resp = req
        .send()
        .await
        .map_err(|e| AppError::upstream(format!("AI 请求失败：{e}")))?;
    let status = resp.status();
    let text = resp
        .text()
        .await
        .map_err(|e| AppError::upstream(format!("读取 AI 响应失败：{e}")))?;
    if !status.is_success() {
        return Err(AppError::upstream(format!(
            "AI 接口返回 HTTP {}：{}",
            status.as_u16(),
            truncate_str(text.trim(), 200)
        )));
    }
    let val = serde_json::from_str::<Value>(&text)
        .map_err(|e| AppError::upstream(format!("解析 AI 响应 JSON 失败：{e}")))?;
    let usage = extract_usage_from_value(&val);
    let raw_content = val
        .pointer("/choices/0/message/content")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    // Strip any <think>...</think> wrapper if a reasoning model emits inline tags
    let mut clean = String::new();
    let mut splitter = ThinkTagSplitter::new();
    splitter.push(&raw_content, |_| {}, |s| clean.push_str(s));
    splitter.flush(|_| {}, |s| clean.push_str(s));
    Ok((clean.trim().to_string(), usage))
}

pub(super) async fn optimize_prompt_handler(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    let draft = body
        .get("draft")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .unwrap_or("")
        .to_string();
    if draft.is_empty() {
        return Err(ApiError(AppError::invalid("请输入需要优化的提示词草稿")));
    }
    if draft.chars().count() > 4_000 {
        return Err(ApiError(AppError::invalid("草稿长度不能超过 4000 字符")));
    }

    let req_locale = body
        .get("locale")
        .and_then(|v| v.as_str())
        .map(str::to_string);
    let ctx = body.get("context");
    let selected_item_id = ctx
        .and_then(|c| c.get("selectedItemId"))
        .and_then(|v| v.as_i64())
        .filter(|&id| id > 0);
    let avatar_name = ctx
        .and_then(|c| c.get("avatarName"))
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| truncate_str(s, 256));
    let project_path = ctx
        .and_then(|c| c.get("projectPath"))
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| truncate_str(s, 512));
    let project_name = ctx
        .and_then(|c| c.get("projectName"))
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| truncate_str(s, 256));

    let mut attached_ids: Vec<i64> = Vec::new();
    if let Some(arr) = ctx
        .and_then(|c| c.get("attachedItemIds"))
        .and_then(|v| v.as_array())
    {
        for v in arr {
            if attached_ids.len() >= 4 {
                break;
            }
            if let Some(id) = v.as_i64().filter(|&id| id > 0) {
                if !attached_ids.contains(&id) {
                    attached_ids.push(id);
                }
            }
        }
    }

    let (cfg, locale, selected_title, attached_titles) = state
        .db_blocking(move |conn| {
            let cfg = load_agent_config(conn);
            let locale = resolve_agent_locale(conn, req_locale.as_deref());
            if !cfg.is_ready() {
                return Err(AppError::invalid(
                    "尚未配置 AI 模型 API：请前往「设置 → AI 模型与多厂商 API」选择厂商并填写 API Key。",
                ));
            }
            let lookup_title = |id: i64| -> Option<(i64, String)> {
                conn.query_row(
                    "SELECT COALESCE(NULLIF(title_zh,''), title) FROM items WHERE id = ?1",
                    [id],
                    |r| r.get::<_, String>(0),
                )
                .ok()
                .map(|t| t.trim().to_string())
                .filter(|t| !t.is_empty())
                .map(|t| (id, t))
            };
            let sel = selected_item_id.and_then(lookup_title);
            let mut att = Vec::new();
            for id in attached_ids {
                if let Some(pair) = lookup_title(id) {
                    att.push(pair);
                }
            }
            Ok((cfg, locale, sel, att))
        })
        .await?;

    let sys_prompt = match locale {
        "en-US" => "You are a VRChat / Unity Avatar modding prompt engineer. Rewrite the user's rough modding draft into a clear, actionable prompt for an AI modding agent. Include: (1) a clear objective, (2) a recommended read-first inspection order (e.g., inspect hierarchy, BlendShapes, materials, or Modular Avatar components before modifying), (3) key constraints (prefer non-destructive / Modular Avatar workflows and preserve existing toggles/expressions where relevant), and (4) explicit ambiguity items to confirm if any details are missing. Output ONLY the optimized prompt text with no preamble, explanation, or markdown code fences.",
        "ja-JP" => "あなたは VRChat / Unity アバター改変のプロンプト最適化アシスタントです。ユーザーのラフな改変メモを、AI 改変エージェント向けの明確で実行しやすいプロンプトに書き換えてください。次の要素を含めてください：(1) 明確な目的、(2) 変更前の推奨調査手順（例：Hierarchy・BlendShape・マテリアル・Modular Avatar コンポーネントの確認）、(3) 制約条件（非破壊／Modular Avatar を優先し、既存のトグルや表情を維持する等）、(4) 不明点がある場合は確認すべき事項。前置きや解説、Markdown のコードフェンスは一切付けず、最適化後のプロンプト本文のみを出力してください。",
        _ => "你是 VRChat / Unity 模型改模提示词优化助手。请把用户简短模糊的改模草稿改写为清晰、可执行、面向 AI 改模助手的完整提示词，包含：(1) 明确目标；(2) 推荐的先读后改排查顺序（例如修改前先检查层级结构、BlendShape、材质或 Modular Avatar 组件）；(3) 关键约束（优先非破坏性 / Modular Avatar 方案、保留现有服装开关与表情等）；(4) 若存在信息缺失，列出需要提前确认的歧义项。只输出优化后的提示词正文，不要任何开场白、解释或 Markdown 代码块围栏。",
    };

    let mut ctx_lines: Vec<String> = Vec::new();
    if let Some(av) = avatar_name {
        ctx_lines.push(format!("- Avatar: {av}"));
    }
    if let Some(pn) = project_name {
        if let Some(pp) = project_path {
            ctx_lines.push(format!("- Unity Project: {pn} ({pp})"));
        } else {
            ctx_lines.push(format!("- Unity Project: {pn}"));
        }
    } else if let Some(pp) = project_path {
        ctx_lines.push(format!("- Unity Project: {pp}"));
    }
    if let Some((id, title)) = selected_title {
        ctx_lines.push(format!("- Selected Item: #{id} {title}"));
    }
    if !attached_titles.is_empty() {
        let joined = attached_titles
            .iter()
            .map(|(id, t)| format!("#{id} {t}"))
            .collect::<Vec<_>>()
            .join(", ");
        ctx_lines.push(format!("- Attached Items: {joined}"));
    }

    let user_prompt = if ctx_lines.is_empty() {
        format!("Draft:\n{draft}")
    } else {
        format!("Context:\n{}\n\nDraft:\n{draft}", ctx_lines.join("\n"))
    };

    let msgs = vec![
        json!({ "role": "system", "content": sys_prompt }),
        json!({ "role": "user", "content": user_prompt }),
    ];

    let client = state.booth.client();
    let (raw_optimized, usage) = call_llm_simple(&client, &cfg, &msgs, 1200, 45).await?;
    let optimized = raw_optimized
        .trim()
        .strip_prefix("```")
        .and_then(|s| s.split_once('\n').map(|(_, rest)| rest))
        .and_then(|s| s.trim_end().strip_suffix("```"))
        .map(str::trim)
        .unwrap_or_else(|| raw_optimized.trim())
        .to_string();

    let usage_for_log = usage.clone();
    state
        .db_blocking(move |conn| {
            record_usage_log(
                conn,
                None,
                &cfg,
                usage_for_log.prompt_tokens,
                usage_for_log.completion_tokens,
                usage_for_log.reasoning_tokens,
                usage_for_log.cached_tokens,
            );
            Ok(())
        })
        .await?;

    Ok(Json(json!({
        "ok": true,
        "optimizedPrompt": optimized,
        "usage": {
            "promptTokens": usage.prompt_tokens,
            "completionTokens": usage.completion_tokens,
            "reasoningTokens": usage.reasoning_tokens,
            "cachedTokens": usage.cached_tokens,
        }
    })))
}
