use super::config::{
    build_openai_endpoint, estimate_tokens, infer_model_context_window, load_agent_config,
    locale_prompt_rule, record_usage_log, resolve_agent_locale, AgentConfig, UnityWritePolicy,
};
use super::runtime::{ActiveAgentRun, ApprovalDecision, BufferedSseEvent, QueuedFollowup};
use super::threads::{
    normalize_goal_value, parse_goal_max_rounds, save_data_url_image, thread_json,
};
use super::tools::{
    agent_tool_definitions, execute_agent_tool, tool_display_label, truncate_str,
};
use super::super::agent_modding_tools::{self, SystemPromptContext};
use super::super::agent_skills;
use super::super::common::{base64_encode, base_name};
use crate::error::{ApiError, ApiResult};
use crate::state::AppState;
use av_core::error::AppError;
use av_db::repo::now_iso;
use axum::extract::{Path, State};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::Json;
use futures_util::StreamExt;
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::convert::Infallible;
use std::sync::Arc;
use std::time::{Duration, Instant};

struct ThinkTagSplitter {
    in_think: bool,
    pending: String,
    trim_next_content_ws: bool,
}

impl ThinkTagSplitter {
    fn new() -> Self {
        Self {
            in_think: false,
            pending: String::new(),
            trim_next_content_ws: false,
        }
    }

    fn longest_tag_prefix_suffix(s: &str, tag: &str) -> usize {
        let max_check = (tag.len() - 1).min(s.len());
        for len in (1..=max_check).rev() {
            if s.is_char_boundary(s.len() - len) && s.ends_with(&tag[..len]) {
                return len;
            }
        }
        0
    }

    fn push<FT, FC>(&mut self, chunk: &str, mut on_think: FT, mut on_content: FC)
    where
        FT: FnMut(&str),
        FC: FnMut(&str),
    {
        self.pending.push_str(chunk);
        loop {
            if !self.in_think {
                if let Some(pos) = self.pending.find("<think>") {
                    let before = self.pending[..pos].to_string();
                    self.pending.drain(..pos + "<think>".len());
                    if !before.is_empty() {
                        let slice = if self.trim_next_content_ws {
                            let t = before.trim_start_matches(['\r', '\n']);
                            if !t.is_empty() {
                                self.trim_next_content_ws = false;
                            }
                            t
                        } else {
                            before.as_str()
                        };
                        if !slice.is_empty() {
                            on_content(slice);
                        }
                    }
                    self.in_think = true;
                    continue;
                }
                let keep = Self::longest_tag_prefix_suffix(&self.pending, "<think>");
                let emit_len = self.pending.len() - keep;
                if emit_len > 0 {
                    let out = self.pending[..emit_len].to_string();
                    self.pending.drain(..emit_len);
                    let slice = if self.trim_next_content_ws {
                        let t = out.trim_start_matches(['\r', '\n']);
                        if !t.is_empty() {
                            self.trim_next_content_ws = false;
                        }
                        t
                    } else {
                        out.as_str()
                    };
                    if !slice.is_empty() {
                        on_content(slice);
                    }
                }
                break;
            } else {
                if let Some(pos) = self.pending.find("</think>") {
                    let inside = self.pending[..pos].to_string();
                    self.pending.drain(..pos + "</think>".len());
                    if !inside.is_empty() {
                        on_think(&inside);
                    }
                    self.in_think = false;
                    self.trim_next_content_ws = true;
                    continue;
                }
                let keep = Self::longest_tag_prefix_suffix(&self.pending, "</think>");
                let emit_len = self.pending.len() - keep;
                if emit_len > 0 {
                    let out = self.pending[..emit_len].to_string();
                    self.pending.drain(..emit_len);
                    if !out.is_empty() {
                        on_think(&out);
                    }
                }
                break;
            }
        }
    }

    fn flush<FT, FC>(&mut self, mut on_think: FT, mut on_content: FC)
    where
        FT: FnMut(&str),
        FC: FnMut(&str),
    {
        if self.pending.is_empty() {
            return;
        }
        let rest = std::mem::take(&mut self.pending);
        if self.in_think {
            on_think(&rest);
        } else {
            let slice = if self.trim_next_content_ws {
                rest.trim_start_matches(['\r', '\n'])
            } else {
                rest.as_str()
            };
            if !slice.is_empty() {
                on_content(slice);
            }
        }
    }
}

#[derive(Debug, Clone, Default)]
struct TurnUsage {
    prompt_tokens: u64,
    completion_tokens: u64,
    reasoning_tokens: u64,
    cached_tokens: u64,
    has_usage: bool,
    has_reasoning_exact: bool,
}

fn extract_usage_from_value(val: &Value) -> TurnUsage {
    let Some(u) = val.get("usage").and_then(|x| x.as_object()) else {
        return TurnUsage::default();
    };
    let prompt_tokens = u.get("prompt_tokens").and_then(|x| x.as_u64()).unwrap_or(0);
    let completion_tokens = u
        .get("completion_tokens")
        .and_then(|x| x.as_u64())
        .unwrap_or(0);
    let reasoning_opt = u
        .get("completion_tokens_details")
        .and_then(|d| d.get("reasoning_tokens"))
        .and_then(|x| x.as_u64())
        .or_else(|| u.get("reasoning_tokens").and_then(|x| x.as_u64()));
    let cached_tokens = u
        .get("prompt_tokens_details")
        .and_then(|d| d.get("cached_tokens"))
        .and_then(|x| x.as_u64())
        .or_else(|| u.get("prompt_cache_hit_tokens").and_then(|x| x.as_u64()))
        .unwrap_or(0);
    TurnUsage {
        prompt_tokens,
        completion_tokens,
        reasoning_tokens: reasoning_opt.unwrap_or(0),
        cached_tokens,
        has_usage: prompt_tokens > 0 || completion_tokens > 0,
        has_reasoning_exact: reasoning_opt.map(|n| n > 0).unwrap_or(false),
    }
}

struct StreamedLlmTurn {
    thinking: String,
    content: String,
    tool_calls: Vec<Value>,
    usage: TurnUsage,
}

async fn call_llm_chat_stream<FT, FC>(
    client: &reqwest::Client,
    cfg: &AgentConfig,
    messages: &[Value],
    tools: Option<&[Value]>,
    has_images: bool,
    mut on_thinking: FT,
    mut on_content: FC,
) -> Result<StreamedLlmTurn, AppError>
where
    FT: FnMut(&str),
    FC: FnMut(&str),
{
    let endpoint = build_openai_endpoint(&cfg.api_base);
    let parsed_ep = url::Url::parse(&endpoint)
        .map_err(|_| AppError::invalid("无效的 AI API Base URL"))?;
    if !av_core::translate::is_allowed_api_endpoint(&parsed_ep) {
        return Err(AppError::invalid(
            "AI API 仅支持 HTTPS 协议（或本机回环地址 http://127.0.0.1 / localhost）",
        ));
    }
    let build_body = |include_stream_options: bool| {
        let mut body = json!({
            "model": cfg.model,
            "messages": messages,
            "temperature": 0.3,
            "stream": true,
        });
        if include_stream_options {
            body["stream_options"] = json!({ "include_usage": true });
        }
        if let Some(t) = tools {
            if !t.is_empty() {
                body["tools"] = Value::Array(t.to_vec());
                body["tool_choice"] = json!("auto");
            }
        }
        body
    };

    let send_once = |include_stream_options: bool| {
        let mut req = client
            .post(&endpoint)
            .timeout(Duration::from_secs(120))
            .json(&build_body(include_stream_options));
        let key = cfg.api_key.trim();
        if !key.is_empty() {
            req = req.bearer_auth(key);
        }
        req.send()
    };

    let mut resp = send_once(true)
        .await
        .map_err(|e| AppError::upstream(format!("AI 接口请求失败：{e}")))?;

    if resp.status() == reqwest::StatusCode::BAD_REQUEST {
        let err_text = resp.text().await.unwrap_or_default();
        let low = err_text.to_ascii_lowercase();
        if low.contains("stream_options") || low.contains("include_usage") {
            resp = send_once(false)
                .await
                .map_err(|e| AppError::upstream(format!("AI 接口请求失败：{e}")))?;
        } else {
            let preview = truncate_str(err_text.trim(), 240);
            if has_images
                && (low.contains("image")
                    || low.contains("vision")
                    || low.contains("multimodal")
                    || low.contains("unknown variant")
                    || low.contains("content")
                    || low.contains("unsupported"))
            {
                return Err(AppError::new(
                    "VISION_UNSUPPORTED",
                    format!(
                        "当前模型（{}）不支持图片输入，请点击右上角「⚙ API 设置」切换到支持视觉的模型（如 Gemini 2.5 / GPT-4o / Claude / Qwen-VL）后重试。原始错误：{}",
                        cfg.model, preview
                    ),
                    400,
                ));
            }
            return Err(AppError::new(
                "UPSTREAM_ERROR",
                format!("AI 接口返回 HTTP 400：{}", preview),
                400,
            ));
        }
    }

    let status = resp.status();
    let content_type = resp
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_ascii_lowercase();

    if !status.is_success() {
        let text = resp.text().await.unwrap_or_default();
        let preview = truncate_str(text.trim(), 240);
        let low = text.to_ascii_lowercase();
        if has_images
            && status == reqwest::StatusCode::BAD_REQUEST
            && (low.contains("image")
                || low.contains("vision")
                || low.contains("multimodal")
                || low.contains("unknown variant")
                || low.contains("unsupported"))
        {
            return Err(AppError::new(
                "VISION_UNSUPPORTED",
                format!(
                    "当前模型（{}）不支持图片输入，请点击右上角「⚙ API 设置」切换到支持视觉的模型（如 Gemini 2.5 / GPT-4o / Claude / Qwen-VL）后重试。原始错误：{}",
                    cfg.model, preview
                ),
                400,
            ));
        }
        return Err(AppError::new(
            if status == reqwest::StatusCode::TOO_MANY_REQUESTS {
                "RATE_LIMITED"
            } else {
                "UPSTREAM_ERROR"
            },
            format!("AI 接口返回 HTTP {}：{}", status.as_u16(), preview),
            status.as_u16(),
        ));
    }

    // Fallback if a provider ignores stream:true and replies with plain application/json.
    if content_type.contains("application/json") {
        let text = resp
            .text()
            .await
            .map_err(|e| AppError::upstream(format!("读取 AI 响应失败：{e}")))?;
        let val = serde_json::from_str::<Value>(&text)
            .map_err(|e| AppError::upstream(format!("解析 AI 响应 JSON 失败：{e}")))?;
        let usage = extract_usage_from_value(&val);
        let msg = val
            .pointer("/choices/0/message")
            .cloned()
            .ok_or_else(|| AppError::upstream("AI 响应缺少 choices[0].message"))?;
        let mut thinking = String::new();
        let mut content = String::new();
        if let Some(rc) = msg.get("reasoning_content").and_then(|v| v.as_str()) {
            if !rc.is_empty() {
                thinking.push_str(rc);
                on_thinking(rc);
            }
        }
        if let Some(c) = msg.get("content").and_then(|v| v.as_str()) {
            let mut splitter = ThinkTagSplitter::new();
            splitter.push(
                c,
                |t| {
                    thinking.push_str(t);
                    on_thinking(t);
                },
                |s| {
                    content.push_str(s);
                    on_content(s);
                },
            );
            splitter.flush(
                |t| {
                    thinking.push_str(t);
                    on_thinking(t);
                },
                |s| {
                    content.push_str(s);
                    on_content(s);
                },
            );
        }
        let tool_calls = msg
            .get("tool_calls")
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default();
        return Ok(StreamedLlmTurn {
            thinking,
            content,
            tool_calls,
            usage,
        });
    }

    let mut thinking = String::new();
    let mut content = String::new();
    let mut splitter = ThinkTagSplitter::new();
    let mut tc_acc: BTreeMap<usize, (String, String, String)> = BTreeMap::new();
    let mut usage = TurnUsage::default();
    let mut buf = String::new();
    let mut byte_stream = resp.bytes_stream();

    while let Some(chunk_res) = byte_stream.next().await {
        let bytes = chunk_res.map_err(|e| AppError::upstream(format!("AI 流读取失败：{e}")))?;
        buf.push_str(&String::from_utf8_lossy(&bytes));
        while let Some(nl) = buf.find('\n') {
            let line = buf[..nl].trim().to_string();
            buf.drain(..=nl);
            if line.is_empty() || line.starts_with(':') {
                continue;
            }
            let Some(data) = line.strip_prefix("data:").map(str::trim) else {
                continue;
            };
            if data == "[DONE]" {
                continue;
            }
            let Ok(v) = serde_json::from_str::<Value>(data) else {
                continue;
            };
            // Parse usage even on final chunk where choices is empty!
            let frame_usage = extract_usage_from_value(&v);
            if frame_usage.has_usage || frame_usage.has_reasoning_exact {
                usage = frame_usage;
            }
            let Some(delta) = v.pointer("/choices/0/delta") else {
                continue;
            };
            if let Some(rc) = delta
                .get("reasoning_content")
                .or_else(|| delta.get("reasoning"))
                .and_then(|x| x.as_str())
            {
                if !rc.is_empty() {
                    thinking.push_str(rc);
                    on_thinking(rc);
                }
            }
            if let Some(c) = delta.get("content").and_then(|x| x.as_str()) {
                if !c.is_empty() {
                    splitter.push(
                        c,
                        |t| {
                            thinking.push_str(t);
                            on_thinking(t);
                        },
                        |s| {
                            content.push_str(s);
                            on_content(s);
                        },
                    );
                }
            }
            if let Some(tcs) = delta.get("tool_calls").and_then(|x| x.as_array()) {
                for tc in tcs {
                    let idx = tc.get("index").and_then(|x| x.as_u64()).unwrap_or(0) as usize;
                    let entry = tc_acc
                        .entry(idx)
                        .or_insert_with(|| (String::new(), String::new(), String::new()));
                    if let Some(id) = tc.get("id").and_then(|x| x.as_str()) {
                        if !id.is_empty() {
                            entry.0 = id.to_string();
                        }
                    }
                    if let Some(name) = tc.pointer("/function/name").and_then(|x| x.as_str()) {
                        entry.1.push_str(name);
                    }
                    if let Some(args) = tc.pointer("/function/arguments").and_then(|x| x.as_str()) {
                        entry.2.push_str(args);
                    }
                }
            }
        }
    }

    splitter.flush(
        |t| {
            thinking.push_str(t);
            on_thinking(t);
        },
        |s| {
            content.push_str(s);
            on_content(s);
        },
    );

    let tool_calls: Vec<Value> = tc_acc
        .into_iter()
        .filter(|(_, (_, name, _))| !name.is_empty())
        .map(|(idx, (id, name, arguments))| {
            let call_id = if id.is_empty() {
                format!("call_{idx}")
            } else {
                id
            };
            json!({
                "id": call_id,
                "type": "function",
                "function": {
                    "name": name,
                    "arguments": if arguments.is_empty() { "{}".to_string() } else { arguments },
                }
            })
        })
        .collect();

    Ok(StreamedLlmTurn {
        thinking,
        content,
        tool_calls,
        usage,
    })
}

async fn call_llm_simple(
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

async fn generate_short_title(
    client: &reqwest::Client,
    cfg: &AgentConfig,
    user_text: &str,
    assistant_reply: &str,
    locale: &str,
) -> Option<String> {
    let (sys_prompt, user_prompt, max_len) = match locale {
        "en-US" => (
            "You generate short conversation titles. Output only the concise English title itself.",
            format!(
                "Based on this Unity/VRChat modding exchange, write a concise English title (3-7 words, no quotes, no trailing punctuation, no numbering, output only the title):\n\nUser: {}\n\nAssistant summary: {}",
                truncate_str(user_text, 240),
                truncate_str(assistant_reply, 360)
            ),
            48,
        ),
        "ja-JP" => (
            "会話タイトル生成アシスタントです。短い日本語タイトルのみを出力してください。",
            format!(
                "以下の Unity/VRChat 改変の会話から、簡潔な日本語タイトル（6〜16文字、引用符・句点・番号なし、タイトル本文のみ）を作成してください：\n\nユーザー：{}\n\nアシスタント要約：{}",
                truncate_str(user_text, 240),
                truncate_str(assistant_reply, 360)
            ),
            24,
        ),
        _ => (
            "你是对话标题生成助手，只输出简短中文标题本身。",
            format!(
                "请根据下面这轮 Unity/VRChat 改模对话，提炼一个简洁的中文主题标题（6~14字，不要引号、不要句号、不要编号、直接输出标题本身）：\n\n用户：{}\n\n助手摘要：{}",
                truncate_str(user_text, 240),
                truncate_str(assistant_reply, 360)
            ),
            24,
        ),
    };
    let msgs = vec![
        json!({ "role": "system", "content": sys_prompt }),
        json!({ "role": "user", "content": user_prompt }),
    ];
    let (raw, _) = call_llm_simple(client, cfg, &msgs, 48, 12).await.ok()?;
    let first_line = raw
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("");
    let cleaned = first_line
        .trim_matches(|c: char| {
            matches!(
                c,
                '"' | '\'' | '“' | '”' | '‘' | '’' | '《' | '》' | '「' | '」' | '。' | '.' | ':' | '：' | '-' | '*' | '#'
            )
        })
        .trim();
    if cleaned.chars().count() < 2 {
        return None;
    }
    Some(truncate_str(cleaned, max_len))
}

const PRUNE_MARKER: &str = "[...已裁剪较早工具输出：";

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct PruneReport {
    pub pruned_count: usize,
    pub tokens_saved: u64,
}

pub(super) fn prune_old_tool_results(
    llm_messages: &mut [Value],
    keep_recent_tool_rounds: usize,
) -> PruneReport {
    let mut tool_groups: Vec<Vec<usize>> = Vec::new();
    let mut in_tool_group = false;
    for (idx, msg) in llm_messages.iter().enumerate() {
        let role = msg.get("role").and_then(|v| v.as_str()).unwrap_or("");
        if role == "tool" {
            if !in_tool_group {
                tool_groups.push(vec![idx]);
                in_tool_group = true;
            } else if let Some(last) = tool_groups.last_mut() {
                last.push(idx);
            }
        } else {
            in_tool_group = false;
        }
    }

    if tool_groups.len() <= keep_recent_tool_rounds {
        return PruneReport::default();
    }

    let cutoff = tool_groups.len() - keep_recent_tool_rounds;
    let mut report = PruneReport::default();
    for group in &tool_groups[..cutoff] {
        for &idx in group {
            let Some(content) = llm_messages[idx].get("content").and_then(|v| v.as_str()) else {
                continue;
            };
            if content.contains(PRUNE_MARKER) {
                continue;
            }
            let char_len = content.chars().count();
            if char_len <= 300 {
                continue;
            }
            let before_tokens = estimate_tokens(content);
            let preview = truncate_str(content, 260);
            let replacement = format!(
                "{preview}\n\n{PRUNE_MARKER}原长 {char_len} 字符 / 约 {before_tokens} tokens，如需完整内容可重新调用对应只读工具]"
            );
            let after_tokens = estimate_tokens(&replacement);
            llm_messages[idx]["content"] = Value::String(replacement);
            report.pruned_count += 1;
            report.tokens_saved += before_tokens.saturating_sub(after_tokens);
        }
    }
    report
}

fn estimate_messages_tokens(llm_messages: &[Value]) -> u64 {
    let mut est = 0u64;
    for m in llm_messages {
        if let Some(s) = m.get("content").and_then(|v| v.as_str()) {
            est += estimate_tokens(s);
        } else if let Some(arr) = m.get("content").and_then(|v| v.as_array()) {
            for part in arr {
                if let Some(t) = part.get("text").and_then(|v| v.as_str()) {
                    est += estimate_tokens(t);
                } else if part.get("type").and_then(|v| v.as_str()) == Some("image_url") {
                    est += 1024;
                }
            }
        }
        if let Some(tcs) = m.get("tool_calls").and_then(|v| v.as_array()) {
            for tc in tcs {
                if let Some(args) = tc.pointer("/function/arguments").and_then(|v| v.as_str()) {
                    est += estimate_tokens(args);
                }
            }
        }
    }
    est
}

fn estimate_message_text_tokens(msg: &Value) -> u64 {
    if let Some(s) = msg.get("content").and_then(|v| v.as_str()) {
        estimate_tokens(s)
    } else if let Some(arr) = msg.get("content").and_then(|v| v.as_array()) {
        let mut sum = 0u64;
        for part in arr {
            if let Some(t) = part.get("text").and_then(|v| v.as_str()) {
                sum += estimate_tokens(t);
            } else if part.get("type").and_then(|v| v.as_str()) == Some("image_url") {
                sum += 1024;
            }
        }
        sum
    } else {
        0
    }
}

fn estimate_goal_section_tokens(goal_json: Option<&str>) -> u64 {
    let Some(raw_goal) = goal_json.map(str::trim).filter(|s| !s.is_empty()) else {
        return 0;
    };
    let Ok(goal) = serde_json::from_str::<Value>(raw_goal) else {
        return 0;
    };
    let phase = goal
        .get("phase")
        .and_then(|v| v.as_str())
        .unwrap_or("active");
    if phase == "complete" {
        return 0;
    }
    let objective = goal
        .get("objective")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim();
    if objective.is_empty() {
        return 0;
    }
    let mut lines = vec![
        "## Active Goal State".to_string(),
        format!("- Objective: {objective}"),
        format!("- Phase: {phase}"),
    ];
    if let Some(steps) = goal.get("steps").and_then(|v| v.as_array()) {
        if !steps.is_empty() {
            lines.push("- Steps:".to_string());
            for (idx, step) in steps.iter().enumerate() {
                let sid = step.get("id").and_then(|v| v.as_str()).unwrap_or("");
                let title = step.get("title").and_then(|v| v.as_str()).unwrap_or("");
                let status = step
                    .get("status")
                    .and_then(|v| v.as_str())
                    .unwrap_or("pending");
                let note = step
                    .get("note")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .trim();
                if note.is_empty() {
                    lines.push(format!("  {}. [{}] {}: {}", idx + 1, status, sid, title));
                } else {
                    lines.push(format!(
                        "  {}. [{}] {}: {} ({})",
                        idx + 1,
                        status,
                        sid,
                        title,
                        note
                    ));
                }
            }
        }
    }
    lines.push(
        "- Call `update_goal` to keep step statuses and phase up to date as you make progress, and set `phase` to `\"complete\"` when finished."
            .to_string(),
    );
    estimate_tokens(&lines.join("\n"))
}

#[cfg_attr(not(test), allow(dead_code))]
pub(super) fn compute_context_breakdown(
    llm_messages: &[Value],
    goal_tokens: u64,
    attachments_tokens: u64,
    pruned_saved: u64,
) -> Value {
    let rest_start = if llm_messages
        .first()
        .is_some_and(|first| first.get("role").and_then(|v| v.as_str()) == Some("system"))
    {
        1
    } else {
        0
    };
    let last_user_idx = llm_messages[rest_start..]
        .iter()
        .rposition(|m| m.get("role").and_then(|v| v.as_str()) == Some("user"))
        .map(|i| rest_start + i);
    compute_context_breakdown_with_user_idx(
        llm_messages,
        goal_tokens,
        attachments_tokens,
        pruned_saved,
        last_user_idx,
    )
}

pub(super) fn compute_context_breakdown_with_user_idx(
    llm_messages: &[Value],
    goal_tokens: u64,
    attachments_tokens: u64,
    pruned_saved: u64,
    enriched_user_idx: Option<usize>,
) -> Value {
    let mut system_and_skills = 0u64;
    let mut tool_outputs = 0u64;
    let mut history = 0u64;

    let rest_start = if let Some(first) = llm_messages.first() {
        if first.get("role").and_then(|v| v.as_str()) == Some("system") {
            system_and_skills = estimate_message_text_tokens(first).saturating_sub(goal_tokens);
            1
        } else {
            0
        }
    } else {
        0
    };

    for (idx, m) in llm_messages.iter().enumerate().skip(rest_start) {
        let role = m.get("role").and_then(|v| v.as_str()).unwrap_or("");
        match role {
            "tool" => {
                tool_outputs += estimate_message_text_tokens(m);
            }
            "assistant" => {
                history += estimate_message_text_tokens(m);
                if let Some(tcs) = m.get("tool_calls").and_then(|v| v.as_array()) {
                    for tc in tcs {
                        if let Some(args) =
                            tc.pointer("/function/arguments").and_then(|v| v.as_str())
                        {
                            tool_outputs += estimate_tokens(args);
                        }
                    }
                }
            }
            "user" => {
                let mut t = estimate_message_text_tokens(m);
                if Some(idx) == enriched_user_idx {
                    t = t.saturating_sub(attachments_tokens);
                }
                history += t;
            }
            _ => {}
        }
    }

    let total_estimated =
        system_and_skills + goal_tokens + attachments_tokens + tool_outputs + history;

    json!({
        "systemAndSkills": system_and_skills,
        "goal": goal_tokens,
        "attachmentsAndReadme": attachments_tokens,
        "toolOutputs": tool_outputs,
        "history": history,
        "prunedSaved": pruned_saved,
        "totalEstimated": total_estimated,
    })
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

pub(super) struct CompactionOutcome {
    pub thread: Value,
    pub compacted_count: usize,
    pub summary: String,
    pub estimated_tokens_after: u64,
}

const MAX_COMPACT_TRANSCRIPT_CHARS: usize = 24_000;

pub(super) async fn perform_thread_compaction(
    state: &AppState,
    thread_id: i64,
    compact_all: bool,
    req_locale: Option<&str>,
    keep_from_id: Option<i64>,
) -> Result<CompactionOutcome, AppError> {
    let _lock = state
        .agent_runtime
        .try_lock_compaction(thread_id)
        .ok_or_else(|| AppError::conflict("该对话正在执行上下文压缩，请稍候"))?;

    let req_locale_owned = req_locale.map(str::to_string);
    let (cfg, locale, prev_summary, prev_compacted_id, uncompacted) = state
        .db_blocking(move |conn| {
            let cfg = load_agent_config(conn);
            let locale = resolve_agent_locale(conn, req_locale_owned.as_deref());
            if !cfg.is_ready() {
                return Err(AppError::invalid("尚未配置 AI 模型 API，无法执行上下文压缩"));
            }
            let row: Option<(Option<String>, i64)> = conn
                .query_row(
                    "SELECT context_summary, COALESCE(compacted_before_id, 0) FROM agent_threads WHERE id = ?1",
                    [thread_id],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()
                .map_err(|e| AppError::internal(e.to_string()))?;
            let Some((prev_sum, prev_cid)) = row else {
                return Err(AppError::not_found("对话不存在"));
            };
            let mut stmt = conn
                .prepare(
                    "SELECT id, role, content FROM agent_messages WHERE thread_id = ?1 AND id > ?2 ORDER BY id ASC",
                )
                .map_err(|e| AppError::internal(e.to_string()))?;
            let rows: Vec<(i64, String, String)> = stmt
                .query_map(params![thread_id, prev_cid], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?))
                })
                .map_err(|e| AppError::internal(e.to_string()))?
                .filter_map(|r| r.ok())
                .collect();
            Ok((cfg, locale, prev_sum.unwrap_or_default(), prev_cid, rows))
        })
        .await?;

    if uncompacted.len() < 2 {
        return Err(AppError::invalid(
            "当前未压缩的消息少于 2 条，暂无需压缩",
        ));
    }

    let mut split_idx = if !compact_all && uncompacted.len() >= 4 {
        uncompacted.len() - 2
    } else {
        uncompacted.len()
    };
    if let Some(kid) = keep_from_id {
        let keep_idx = uncompacted
            .iter()
            .position(|(id, _, _)| *id >= kid)
            .unwrap_or(uncompacted.len());
        split_idx = split_idx.min(keep_idx);
    }
    if split_idx == 0 {
        return Err(AppError::invalid(
            "当前没有可安全压缩的历史消息（已保留本轮活跃消息）",
        ));
    }
    let to_compact = &uncompacted[..split_idx];
    let kept = &uncompacted[split_idx..];
    let new_compacted_before_id = to_compact
        .last()
        .map(|(id, _, _)| *id)
        .unwrap_or(prev_compacted_id);

    let mut transcript = String::new();
    let (prev_hdr, turn_hdr, user_lbl, asst_lbl, compact_sys) = match locale {
        "en-US" => (
            "[Previously compacted context summary]\n",
            "[Conversation turns to merge and compact]\n",
            "User",
            "Assistant",
            "You are the context compaction engine for the VRChat/Unity modding AI assistant. Distill the conversation history into a concise, structured English working-memory summary (under 700 words) preserving:\n1. Current Unity project, scene, Avatar base, and key configuration state\n2. Identified issues (pink materials, PhysBone limits, Missing Script, Shader/MA components, etc.) with exact object/asset paths\n3. Changes already executed and decisions made by the user\n4. Referenced AssetVault item IDs/names and remaining TODOs\nOutput only the summary body with no preamble.",
        ),
        "ja-JP" => (
            "【これまでの圧縮済みコンテキスト要約】\n",
            "【今回統合・圧縮する会話ログ】\n",
            "ユーザー",
            "AIアシスタント",
            "あなたは VRChat/Unity 改変 AI アシスタントのコンテキスト圧縮エンジンです。会話履歴を簡潔で構造化された日本語の作業メモリ要約（900文字以内）に整理し、以下を必ず残してください：\n1. 現在の Unity プロジェクト／シーン／Avatar 素体と主要設定状態\n2. 発見された問題（ピンクマテリアル、PhysBone 超過、Missing Script、Shader/MA コンポーネント等）と具体的なオブジェクト／パス名\n3. 実行済みの変更とユーザーの決定事項\n4. 参照された AssetVault アイテム ID・名称と残りの TODO\n挨拶なしで要約本文のみを出力してください。",
        ),
        _ => (
            "【此前已压缩的上下文摘要】\n",
            "【本次需要合并压缩的对话记录】\n",
            "用户",
            "AI助手",
            "你是 VRChat/Unity 改模 AI 助手的上下文压缩引擎。请将历史对话提炼成精炼、结构化的简体中文工作记忆摘要（不超过 900 字），必须保留：\n1. 当前 Unity 工程/场景/Avatar 素体与核心配置状态\n2. 已发现的问题（如粉红材质、PhysBone 超限、Missing Script、Shader/MA 组件等）及具体物体/路径名\n3. 已经执行过的修改或用户做出的决定\n4. 引用过的 AssetVault 素材 ID/名称与待办事项\n直接输出摘要正文，不要寒暄。",
        ),
    };
    if !prev_summary.trim().is_empty() {
        transcript.push_str(prev_hdr);
        transcript.push_str(prev_summary.trim());
        transcript.push_str("\n\n");
    }
    transcript.push_str(turn_hdr);

    let remaining_budget = MAX_COMPACT_TRANSCRIPT_CHARS
        .saturating_sub(transcript.chars().count())
        .saturating_sub(120);
    let mut selected_entries: Vec<String> = Vec::new();
    let mut used_chars = 0usize;
    let mut omitted_count = 0usize;
    for (_, role, content) in to_compact.iter().rev() {
        let who = if role == "user" { user_lbl } else { asst_lbl };
        let entry = format!("{who}: {}\n\n", truncate_str(content, 1600));
        let entry_chars = entry.chars().count();
        if used_chars + entry_chars > remaining_budget && !selected_entries.is_empty() {
            omitted_count += 1;
            continue;
        }
        used_chars += entry_chars;
        selected_entries.push(entry);
    }
    selected_entries.reverse();
    if omitted_count > 0 {
        transcript.push_str(&match locale {
            "en-US" => format!("[Note: {omitted_count} older message(s) omitted due to compaction budget]\n\n"),
            "ja-JP" => format!("【注：{omitted_count} 件の古いメッセージは予算上限のため省略】\n\n"),
            _ => format!("【注：因压缩长度上限，已省略更早的 {omitted_count} 条消息】\n\n"),
        });
    }
    for entry in selected_entries {
        transcript.push_str(&entry);
    }

    let msgs = vec![
        json!({
            "role": "system",
            "content": compact_sys
        }),
        json!({
            "role": "user",
            "content": transcript,
        }),
    ];

    let client = state.booth.client();
    let (summary, usage) = call_llm_simple(&client, &cfg, &msgs, 1200, 60).await?;
    if summary.trim().is_empty() {
        return Err(AppError::upstream("上下文压缩返回了空摘要"));
    }

    let mut est_after = estimate_tokens(&summary) + 600;
    for (_, _, c) in kept {
        est_after += estimate_tokens(c);
    }

    let summary_for_db = summary.clone();
    let cfg_for_db = cfg.clone();
    let usage_for_db = usage.clone();
    let updated_thread = state
        .db_blocking(move |conn| {
            let now = now_iso();
            conn.execute(
                "UPDATE agent_threads SET context_summary = ?1, compacted_before_id = ?2, \
                 last_prompt_tokens = ?3, total_prompt_tokens = COALESCE(total_prompt_tokens,0) + ?4, \
                 total_completion_tokens = COALESCE(total_completion_tokens,0) + ?5, \
                 updated_at = ?6 WHERE id = ?7",
                params![
                    summary_for_db,
                    new_compacted_before_id,
                    est_after as i64,
                    usage_for_db.prompt_tokens as i64,
                    usage_for_db.completion_tokens as i64,
                    now,
                    thread_id,
                ],
            )
            .map_err(|e| AppError::internal(e.to_string()))?;
            record_usage_log(
                conn,
                Some(thread_id),
                &cfg_for_db,
                usage_for_db.prompt_tokens,
                usage_for_db.completion_tokens,
                usage_for_db.reasoning_tokens,
                usage_for_db.cached_tokens,
            );
            thread_json(conn, thread_id)?.ok_or_else(|| AppError::not_found("对话不存在"))
        })
        .await?;

    Ok(CompactionOutcome {
        thread: updated_thread,
        compacted_count: to_compact.len(),
        summary,
        estimated_tokens_after: est_after,
    })
}

pub(super) async fn compact_thread_handler(
    State(state): State<AppState>,
    Path(thread_id): Path<i64>,
    body: Option<Json<Value>>,
) -> ApiResult<Json<Value>> {
    let compact_all = body
        .as_ref()
        .and_then(|b| b.get("compactAll"))
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let req_locale = body
        .as_ref()
        .and_then(|b| b.get("locale"))
        .and_then(|v| v.as_str());

    let outcome =
        perform_thread_compaction(&state, thread_id, compact_all, req_locale, None).await?;

    Ok(Json(json!({
        "ok": true,
        "thread": outcome.thread,
        "compactedCount": outcome.compacted_count,
        "summary": outcome.summary,
        "estimatedTokensAfter": outcome.estimated_tokens_after,
    })))
}

fn build_attached_items_context(conn: &Connection, item_ids: &[i64]) -> String {
    let mut blocks = Vec::new();
    for &iid in item_ids {
        let row: Option<(String, String, String, String, String, String)> = conn
            .query_row(
                "SELECT COALESCE(i.title,''), COALESCE(i.title_zh,''), COALESCE(i.shop_name,''), \
                 COALESCE(i.source_url,''), COALESCE(c.name,''), COALESCE(i.description,'') \
                 FROM items i LEFT JOIN categories c ON c.id = i.cat_id WHERE i.id = ?1",
                [iid],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?)),
            )
            .ok();
        let Some((title, title_zh, shop, url, cat, desc)) = row else {
            continue;
        };
        let mut files = Vec::new();
        if let Ok(mut stmt) = conn.prepare(
            "SELECT path, kind FROM assets WHERE item_id = ?1 ORDER BY id ASC LIMIT 8",
        ) {
            if let Ok(iter) = stmt.query_map([iid], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
            }) {
                for f in iter.flatten() {
                    files.push(format!("{} ({})", base_name(&f.0), f.1));
                }
            }
        }
        let mut b = format!("- 素材 #{iid}：《{title}》");
        if !title_zh.trim().is_empty() && title_zh.trim() != title.trim() {
            b.push_str(&format!("（中文译名：{title_zh}）"));
        }
        if !cat.trim().is_empty() {
            b.push_str(&format!(" | 分类：{cat}"));
        }
        if !shop.trim().is_empty() {
            b.push_str(&format!(" | 店铺：{shop}"));
        }
        if !url.trim().is_empty() {
            b.push_str(&format!(" | 链接：{url}"));
        }
        if !files.is_empty() {
            b.push_str(&format!("\n  本地文件：{}", files.join("、")));
        }
        if !desc.trim().is_empty() {
            b.push_str(&format!("\n  商品说明摘录：{}", truncate_str(desc.trim(), 700)));
        }
        blocks.push(b);
    }
    if blocks.is_empty() {
        String::new()
    } else {
        format!("\n\n【用户本次拖入附带的素材】\n{}", blocks.join("\n"))
    }
}

pub(super) async fn chat_in_thread(
    State(state): State<AppState>,
    Path(thread_id): Path<i64>,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    let user_text = body
        .get("message")
        .and_then(|v| v.as_str())
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| AppError::invalid("message 必填"))?;

    let ctx = body.get("context");
    let req_locale = body.get("locale").and_then(|v| v.as_str());
    let ctx_item_id = ctx.and_then(|c| c.get("selectedItemId")).and_then(|v| v.as_i64());
    let ctx_avatar = ctx.and_then(|c| c.get("avatarName")).and_then(|v| v.as_str()).map(|s| s.to_string());
    let ctx_project_path = ctx
        .and_then(|c| c.get("projectPath"))
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    let (cfg, locale, thread_proj_name, history_msgs, user_msg_id, user_msg_at, selected_item_hint) = {
        let conn = state.db.conn()?;
        let cfg = load_agent_config(&conn);
        let locale = resolve_agent_locale(&conn, req_locale);
        if !cfg.is_ready() {
            return Err(ApiError(AppError::invalid(
                "尚未配置 AI 模型接口：请点击右上角「⚙ 配置模型」填写 OpenAI 兼容 API 地址（如 DeepSeek / 硅基流动 / 本地 Ollama）与模型名称。",
            )));
        }
        let thread_row: Option<(String, String)> = conn
            .query_row(
                "SELECT project_name, title FROM agent_threads WHERE id = ?1",
                [thread_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        let Some((proj_name, cur_title)) = thread_row else {
            return Err(ApiError(AppError::not_found("对话不存在")));
        };

        let mut stmt = conn.prepare(
            "SELECT role, content FROM agent_messages WHERE thread_id = ?1 ORDER BY id DESC LIMIT 20",
        )?;
        let mut hist: Vec<(String, String)> = stmt
            .query_map([thread_id], |r| Ok((r.get(0)?, r.get(1)?)))?
            .filter_map(|r| r.ok())
            .collect();
        hist.reverse();

        let now = now_iso();
        conn.execute(
            "INSERT INTO agent_messages(thread_id, role, content, tool_calls_json, created_at) VALUES (?1, 'user', ?2, NULL, ?3)",
            params![thread_id, user_text, now],
        )?;
        let uid = conn.last_insert_rowid();

        if cur_title == "新对话" || cur_title.trim().is_empty() {
            let auto_title = truncate_str(user_text.lines().next().unwrap_or(user_text).trim(), 26);
            let _ = conn.execute(
                "UPDATE agent_threads SET title = ?1, updated_at = ?2 WHERE id = ?3",
                params![auto_title, now, thread_id],
            );
        } else {
            let _ = conn.execute(
                "UPDATE agent_threads SET updated_at = ?1 WHERE id = ?2",
                params![now, thread_id],
            );
        }

        let item_hint: Option<String> = ctx_item_id.and_then(|iid| {
            conn.query_row(
                "SELECT COALESCE(title,''), COALESCE(title_zh,'') FROM items WHERE id=?1",
                [iid],
                |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
            )
            .ok()
            .map(|(t, tz)| {
                if tz.trim().is_empty() || tz.trim() == t.trim() {
                    format!("itemId={iid}「{t}」")
                } else {
                    format!("itemId={iid}「{t} / {tz}」")
                }
            })
        });

        (cfg, locale, proj_name, hist, uid, now, item_hint)
    };

    let auto_skill_ids = agent_skills::match_triggered_skills(
        &state.data_dir,
        user_text,
        &[],
        cfg.allow_unity_write,
        2,
    );
    let system_prompt = agent_modding_tools::build_agent_system_prompt(
        &state.data_dir,
        &SystemPromptContext {
            allow_unity_write: cfg.allow_unity_write,
            require_write_approval: cfg.write_policy == UnityWritePolicy::Approve,
            custom_instructions: &cfg.custom_instructions,
            thread_proj_name: &thread_proj_name,
            project_path: ctx_project_path.as_deref(),
            avatar_name: ctx_avatar.as_deref(),
            selected_item_hint: selected_item_hint.as_deref(),
            locale,
            locale_rule: locale_prompt_rule(locale),
            pinned_skill_ids: &[],
            auto_skill_ids: &auto_skill_ids,
            context_summary: "",
            goal_json: None,
        },
    );

    let mut llm_messages: Vec<Value> = Vec::with_capacity(history_msgs.len() + 2);
    llm_messages.push(json!({ "role": "system", "content": system_prompt }));
    for (r, c) in history_msgs {
        if r == "user" || r == "assistant" {
            llm_messages.push(json!({ "role": r, "content": truncate_str(&c, 2500) }));
        }
    }
    llm_messages.push(json!({ "role": "user", "content": user_text }));

    let client = state.booth.client();
    let tools = agent_tool_definitions(cfg.allow_unity_write);
    let mut tool_log: Vec<Value> = Vec::new();
    let mut thinking_all = String::new();
    let mut final_reply = String::new();
    let mut use_tools = true;
    let mut snapshot_taken_this_turn = false;

    for _round in 0..10 {
        let mut round_thinking = String::new();
        let mut round_content = String::new();
        let turn = match call_llm_chat_stream(
            &client,
            &cfg,
            &llm_messages,
            if use_tools { Some(&tools) } else { None },
            false,
            |t| round_thinking.push_str(t),
            |c| round_content.push_str(c),
        )
        .await
        {
            Ok(v) => v,
            Err(e)
                if use_tools
                    && e.status == 400
                    && (e.message.to_ascii_lowercase().contains("tool")
                        || e.message.to_ascii_lowercase().contains("function")) =>
            {
                use_tools = false;
                round_thinking.clear();
                round_content.clear();
                call_llm_chat_stream(
                    &client,
                    &cfg,
                    &llm_messages,
                    None,
                    false,
                    |t| round_thinking.push_str(t),
                    |c| round_content.push_str(c),
                )
                .await?
            }
            Err(e) => return Err(ApiError(e)),
        };

        if !turn.thinking.trim().is_empty() {
            if !thinking_all.is_empty() {
                thinking_all.push_str("\n\n");
            }
            thinking_all.push_str(turn.thinking.trim());
        }

        if !turn.tool_calls.is_empty() {
            let mut assistant_msg = json!({
                "role": "assistant",
                "content": if turn.content.is_empty() { Value::Null } else { json!(turn.content) },
                "tool_calls": turn.tool_calls,
            });
            if !turn.thinking.trim().is_empty() {
                assistant_msg["reasoning_content"] = json!(turn.thinking.trim());
            }
            llm_messages.push(assistant_msg);
            for tc in turn.tool_calls {
                let tc_id = tc
                    .get("id")
                    .and_then(|v| v.as_str())
                    .unwrap_or("call_0")
                    .to_string();
                let fn_name = tc
                    .pointer("/function/name")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let raw_args = tc
                    .pointer("/function/arguments")
                    .and_then(|v| v.as_str())
                    .unwrap_or("{}");
                let parsed_args =
                    serde_json::from_str::<Value>(raw_args).unwrap_or_else(|_| json!({}));
                let label = tool_display_label(&fn_name, &parsed_args, locale);
                let t0 = Instant::now();
                let is_write = agent_modding_tools::is_unity_write_tool(&fn_name);
                if is_write && cfg.write_policy != UnityWritePolicy::Auto {
                    let msg = match cfg.write_policy {
                        UnityWritePolicy::Approve => {
                            "Unity write policy is set to 'approve', which requires the interactive streaming UI for user approval. Use the interactive streaming UI or switch write policy to 'auto'."
                        }
                        UnityWritePolicy::ReadOnly => {
                            "Unity write tools are disabled in 'readonly' policy mode. Switch write policy to 'auto' to execute write tools."
                        }
                        UnityWritePolicy::Auto => unreachable!(),
                    };
                    let err_json = json!({
                        "error": "WRITE_POLICY_DENIED",
                        "policy": cfg.write_policy.as_str(),
                        "message": msg,
                    });
                    let preview = truncate_str(&err_json.to_string(), 600);
                    tool_log.push(json!({
                        "name": fn_name,
                        "label": label,
                        "args": parsed_args,
                        "ok": false,
                        "status": "error",
                        "summary": msg,
                        "durationMs": t0.elapsed().as_millis() as u64,
                        "preview": preview,
                    }));
                    llm_messages.push(json!({
                        "role": "tool",
                        "tool_call_id": tc_id,
                        "content": truncate_str(&err_json.to_string(), 6000),
                    }));
                    continue;
                }

                if is_write && cfg.auto_snapshot && !snapshot_taken_this_turn {
                    let Some(spp) = ctx_project_path
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    else {
                        let msg = "Auto-snapshot failed: Unity projectPath is required before writing in auto-snapshot mode";
                        let err_json = json!({
                            "error": "AUTO_SNAPSHOT_FAILED",
                            "message": msg,
                        });
                        tool_log.push(json!({
                            "name": fn_name,
                            "label": label,
                            "args": parsed_args,
                            "ok": false,
                            "status": "error",
                            "summary": msg,
                            "durationMs": t0.elapsed().as_millis() as u64,
                            "preview": truncate_str(&err_json.to_string(), 600),
                        }));
                        llm_messages.push(json!({
                            "role": "tool",
                            "tool_call_id": tc_id,
                            "content": truncate_str(&err_json.to_string(), 6000),
                        }));
                        continue;
                    };
                    let ts_short = chrono::Local::now().format("%m-%d %H:%M").to_string();
                    let snap_name = format!("AI 修改前 · {ts_short}");
                    let snap_note = format!("Auto snapshot before AI tool `{fn_name}`");
                    match crate::routes::domain_b::timeline::create_ai_prewrite_snapshot(
                        &state,
                        spp,
                        &snap_name,
                        &snap_note,
                    )
                    .await
                    {
                        Ok(_) => {
                            snapshot_taken_this_turn = true;
                        }
                        Err(err_msg) => {
                            let msg = format!("Auto-snapshot failed; blocked Unity write: {err_msg}");
                            let err_json = json!({
                                "error": "AUTO_SNAPSHOT_FAILED",
                                "message": msg,
                            });
                            tool_log.push(json!({
                                "name": fn_name,
                                "label": label,
                                "args": parsed_args,
                                "ok": false,
                                "status": "error",
                                "summary": msg,
                                "durationMs": t0.elapsed().as_millis() as u64,
                                "preview": truncate_str(&err_json.to_string(), 600),
                            }));
                            llm_messages.push(json!({
                                "role": "tool",
                                "tool_call_id": tc_id,
                                "content": truncate_str(&err_json.to_string(), 6000),
                            }));
                            continue;
                        }
                    }
                }

                let outcome = execute_agent_tool(
                    &state,
                    &cfg,
                    &fn_name,
                    &parsed_args,
                    ctx_project_path.as_deref(),
                    locale,
                )
                .await;
                let duration_ms = t0.elapsed().as_millis() as u64;
                let preview = truncate_str(&outcome.result_json.to_string(), 600);

                let mut step_entry = json!({
                    "name": fn_name,
                    "label": label,
                    "args": parsed_args,
                    "ok": outcome.ok,
                    "status": if outcome.ok { "done" } else { "error" },
                    "summary": outcome.summary,
                    "durationMs": duration_ms,
                    "preview": preview,
                });
                if let Some(ref surl) = outcome.screenshot_url {
                    step_entry["screenshotUrl"] = json!(surl);
                }
                tool_log.push(step_entry);

                let tool_content = truncate_str(&outcome.result_json.to_string(), 6000);
                llm_messages.push(json!({
                    "role": "tool",
                    "tool_call_id": tc_id,
                    "content": tool_content,
                }));
            }
            continue;
        }

        final_reply = if turn.content.trim().is_empty() {
            "（AI 返回了空内容）".to_string()
        } else {
            turn.content.trim().to_string()
        };
        break;
    }

    if final_reply.is_empty() {
        llm_messages.push(json!({
            "role": "user",
            "content": "工具调用轮次已达上限。请不要再调用工具，直接基于上面已获得的诊断结果，给出清晰的简体中文总结与排查建议。"
        }));
        if let Ok(summary_turn) = call_llm_chat_stream(
            &client,
            &cfg,
            &llm_messages,
            None,
            false,
            |_| {},
            |_| {},
        )
        .await
        {
            if !summary_turn.thinking.trim().is_empty() {
                if !thinking_all.is_empty() {
                    thinking_all.push_str("\n\n");
                }
                thinking_all.push_str(summary_turn.thinking.trim());
            }
            if !summary_turn.content.trim().is_empty() {
                final_reply = summary_turn.content.trim().to_string();
            }
        }
    }
    if final_reply.is_empty() {
        final_reply = "已执行完多轮工具诊断，但模型未生成最终总结，请再追问一句以继续。".to_string();
    }

    let thinking_opt = if thinking_all.trim().is_empty() {
        None
    } else {
        Some(thinking_all.trim().to_string())
    };

    let (assistant_id, assistant_at, updated_thread) = {
        let conn = state.db.conn()?;
        let now = now_iso();
        let tc_json = if tool_log.is_empty() {
            None
        } else {
            Some(Value::Array(tool_log.clone()).to_string())
        };
        conn.execute(
            "INSERT INTO agent_messages(thread_id, role, content, thinking, tool_calls_json, created_at) VALUES (?1, 'assistant', ?2, ?3, ?4, ?5)",
            params![thread_id, final_reply, thinking_opt, tc_json, now],
        )?;
        let aid = conn.last_insert_rowid();
        let _ = conn.execute(
            "UPDATE agent_threads SET updated_at = ?1 WHERE id = ?2",
            params![now, thread_id],
        );
        let th = thread_json(&conn, thread_id)?
            .ok_or_else(|| AppError::internal("读取对话失败"))?;
        (aid, now, th)
    };

    Ok(Json(json!({
        "ok": true,
        "thread": updated_thread,
        "userMessage": {
            "id": user_msg_id,
            "threadId": thread_id,
            "role": "user",
            "content": user_text,
            "thinking": Value::Null,
            "toolCalls": [],
            "createdAt": user_msg_at,
        },
        "assistantMessage": {
            "id": assistant_id,
            "threadId": thread_id,
            "role": "assistant",
            "content": final_reply,
            "thinking": thinking_opt,
            "toolCalls": tool_log,
            "createdAt": assistant_at,
        },
    })))
}

fn process_raw_attachments(
    data_dir: &std::path::Path,
    raw_attachments: Vec<Value>,
) -> Result<(Vec<Value>, Vec<String>, Vec<i64>), AppError> {
    let mut stored_attachments: Vec<Value> = Vec::new();
    let mut turn_image_data_urls: Vec<String> = Vec::new();
    let mut attached_item_ids: Vec<i64> = Vec::new();
    for att in raw_attachments.into_iter().take(8) {
        let kind = att.get("kind").and_then(|v| v.as_str()).unwrap_or("");
        if kind == "image" {
            let data_url = att
                .get("dataUrl")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim();
            if data_url.is_empty() {
                continue;
            }
            let name = att
                .get("name")
                .and_then(|v| v.as_str())
                .unwrap_or("image.png")
                .trim()
                .to_string();
            let (filename, mime) = save_data_url_image(data_dir, data_url)?;
            stored_attachments.push(json!({
                "kind": "image",
                "name": name,
                "mime": mime,
                "filename": filename,
                "url": format!("/api/agent/attachments/{filename}"),
            }));
            turn_image_data_urls.push(data_url.to_string());
        } else if kind == "item" {
            if let Some(iid) = att.get("itemId").and_then(|v| v.as_i64()) {
                if iid > 0 && !attached_item_ids.contains(&iid) {
                    attached_item_ids.push(iid);
                    stored_attachments.push(json!({
                        "kind": "item",
                        "itemId": iid,
                        "title": att.get("title").and_then(|v| v.as_str()).unwrap_or(""),
                        "titleZh": att.get("titleZh").and_then(|v| v.as_str()),
                        "coverUrl": att.get("coverUrl").and_then(|v| v.as_str()),
                    }));
                }
            }
        }
    }
    Ok((stored_attachments, turn_image_data_urls, attached_item_ids))
}

pub(super) fn stream_from_run(
    run: Arc<ActiveAgentRun>,
    after_seq: u64,
) -> Sse<impl futures_util::Stream<Item = Result<Event, Infallible>>> {
    let (replayed, rx, already_finished) = run.subscribe_from(after_seq);
    let pending_replay = if !already_finished && after_seq > 0 {
        run.pending_interaction_for_replay_with_seq(after_seq)
            .filter(|(seq, _, _)| !replayed.iter().any(|ev| ev.seq == *seq))
    } else {
        None
    };

    struct StreamState {
        run: Arc<ActiveAgentRun>,
        replayed: std::collections::VecDeque<BufferedSseEvent>,
        pending_replay: Option<(u64, &'static str, Value)>,
        rx: tokio::sync::broadcast::Receiver<BufferedSseEvent>,
        last_sent_seq: u64,
        done: bool,
        already_finished: bool,
    }

    let init = StreamState {
        run,
        replayed: replayed.into_iter().collect(),
        pending_replay,
        rx,
        last_sent_seq: after_seq,
        done: false,
        already_finished,
    };

    let stream = futures_util::stream::unfold(init, |mut st| async move {
        if let Some(ev) = st.replayed.pop_front() {
            if ev.seq > st.last_sent_seq {
                st.last_sent_seq = ev.seq;
            }
            if ev.event == "run_end" {
                st.done = true;
            }
            let sse_ev = Event::default()
                .id(ev.seq.to_string())
                .event(ev.event)
                .data(ev.data);
            return Some((Ok(sse_ev), st));
        }

        if let Some((seq, ev_name, payload)) = st.pending_replay.take() {
            if !st.done {
                if seq > st.last_sent_seq {
                    st.last_sent_seq = seq;
                }
                // Omit `id` when replaying an interaction evicted before `last_sent_seq` so client seq-dedup keeps it.
                let sse_ev = if seq >= st.last_sent_seq {
                    Event::default()
                        .id(seq.to_string())
                        .event(ev_name)
                        .data(payload.to_string())
                } else {
                    Event::default()
                        .event(ev_name)
                        .data(payload.to_string())
                };
                return Some((Ok(sse_ev), st));
            }
        }

        if st.done || st.already_finished {
            return None;
        }

        loop {
            match st.rx.recv().await {
                Ok(ev) => {
                    if ev.seq <= st.last_sent_seq {
                        continue;
                    }
                    st.last_sent_seq = ev.seq;
                    if ev.event == "run_end" {
                        st.done = true;
                    }
                    let sse_ev = Event::default()
                        .id(ev.seq.to_string())
                        .event(ev.event)
                        .data(ev.data);
                    return Some((Ok(sse_ev), st));
                }
                Err(tokio::sync::broadcast::error::RecvError::Lagged(skipped)) => {
                    let (replayed, new_rx, finished) = st.run.subscribe_from(st.last_sent_seq);
                    st.rx = new_rx;
                    st.replayed.extend(replayed);
                    if finished {
                        st.already_finished = true;
                    } else if st.pending_replay.is_none() {
                        st.pending_replay = st
                            .run
                            .pending_interaction_for_replay_with_seq(st.last_sent_seq)
                            .filter(|(seq, _, _)| !st.replayed.iter().any(|ev| ev.seq == *seq));
                    }
                    let sse_ev = Event::default()
                        .event("resync")
                        .data(json!({ "skipped": skipped }).to_string());
                    return Some((Ok(sse_ev), st));
                }
                Err(tokio::sync::broadcast::error::RecvError::Closed) => return None,
            }
        }
    });

    Sse::new(stream).keep_alive(KeepAlive::default())
}

pub(super) async fn chat_in_thread_stream(
    State(state): State<AppState>,
    Path(thread_id): Path<i64>,
    Json(body): Json<Value>,
) -> Result<Sse<impl futures_util::Stream<Item = Result<Event, Infallible>>>, ApiError> {
    let mut regenerate = body
        .get("regenerate")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);

    let raw_message = body
        .get("message")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .unwrap_or_default();

    let raw_attachments: Vec<Value> = body
        .get("attachments")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();

    let skill_ids: Vec<String> = body
        .get("skillIds")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|x| x.as_str().map(|s| s.trim().to_string()))
                .filter(|s| !s.is_empty())
                .collect()
        })
        .unwrap_or_default();

    if !regenerate && raw_message.is_empty() && raw_attachments.is_empty() {
        return Err(ApiError(AppError::invalid("请输入问题或附带素材/图片")));
    }
    let mut user_text = if raw_message.is_empty() {
        "请帮我查看并分析我附带的素材或图片。".to_string()
    } else {
        raw_message
    };

    let (mut stored_attachments, mut turn_image_data_urls, mut attached_item_ids) = if !regenerate {
        process_raw_attachments(&state.data_dir, raw_attachments)?
    } else {
        (Vec::new(), Vec::new(), Vec::new())
    };

    let ctx = body.get("context");
    let req_locale = body.get("locale").and_then(|v| v.as_str());
    let req_context_window = body
        .get("contextWindow")
        .and_then(|v| v.as_u64())
        .map(|w| w.clamp(8_192, 2_000_000));
    let ctx_item_id = ctx.and_then(|c| c.get("selectedItemId")).and_then(|v| v.as_i64());
    let ctx_avatar = ctx
        .and_then(|c| c.get("avatarName"))
        .and_then(|v| v.as_str())
        .map(|s| s.to_string());
    let ctx_project_path = ctx
        .and_then(|c| c.get("projectPath"))
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    let (
        cfg,
        locale,
        thread_proj_name,
        mut title_locked,
        mut prior_assistant_count,
        mut context_summary,
        mut active_goal_json,
        mut history_msgs,
        mut user_msg_id,
        mut user_msg_at,
        mut initial_thread,
        selected_item_hint,
        mut attached_items_context,
    ) = {
        let conn = state.db.conn()?;
        let cfg = load_agent_config(&conn);
        let locale = resolve_agent_locale(&conn, req_locale);
        if !cfg.is_ready() {
            return Err(ApiError(AppError::invalid(
                "尚未配置 AI 模型 API：请前往「设置 → AI 模型与多厂商 API」选择厂商并填写 API Key。",
            )));
        }
        let thread_row: Option<(String, String, i64, Option<String>, i64, Option<String>)> = conn
            .query_row(
                "SELECT project_name, title, COALESCE(title_locked, 0), context_summary, \
                 COALESCE(compacted_before_id, 0), goal_json \
                 FROM agent_threads WHERE id = ?1",
                [thread_id],
                |r| {
                    Ok((
                        r.get(0)?,
                        r.get(1)?,
                        r.get(2)?,
                        r.get(3)?,
                        r.get(4)?,
                        r.get(5)?,
                    ))
                },
            )
            .optional()?;
        let Some((proj_name, cur_title, t_locked, ctx_summary, compacted_before_id, goal_json)) =
            thread_row
        else {
            return Err(ApiError(AppError::not_found("对话不存在")));
        };

        let (uid, u_created, hist) = if regenerate {
            let last_user: Option<(i64, String, Option<String>, String)> = conn
                .query_row(
                    "SELECT id, content, attachments_json, created_at FROM agent_messages \
                     WHERE thread_id = ?1 AND role = 'user' ORDER BY id DESC LIMIT 1",
                    [thread_id],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
                )
                .optional()?;
            let Some((last_uid, last_content, last_att_raw, last_at)) = last_user else {
                return Err(ApiError(AppError::invalid("当前对话暂无可重新生成的提问")));
            };
            if compacted_before_id > 0 && last_uid <= compacted_before_id {
                return Err(ApiError(AppError::invalid(
                    "上一条提问已被压缩归档，请发送新消息继续对话",
                )));
            }
            user_text = last_content;
            if let Some(ar) = last_att_raw.as_deref() {
                if let Ok(Value::Array(arr)) = serde_json::from_str::<Value>(ar) {
                    for a in arr {
                        let k = a.get("kind").and_then(|v| v.as_str()).unwrap_or("");
                        if k == "item" {
                            if let Some(iid) = a.get("itemId").and_then(|v| v.as_i64()) {
                                if iid > 0 && !attached_item_ids.contains(&iid) {
                                    attached_item_ids.push(iid);
                                }
                            }
                        } else if k == "image" {
                            if let Some(fname) = a.get("filename").and_then(|v| v.as_str()) {
                                let mime = a
                                    .get("mime")
                                    .and_then(|v| v.as_str())
                                    .unwrap_or("image/png");
                                let fpath = state.data_dir.join("agent-attachments").join(fname);
                                if let Ok(bytes) = std::fs::read(&fpath) {
                                    turn_image_data_urls.push(format!(
                                        "data:{mime};base64,{}",
                                        base64_encode(&bytes)
                                    ));
                                }
                            }
                        }
                        stored_attachments.push(a);
                    }
                }
            }
            let mut stmt = conn.prepare(
                "SELECT role, content, attachments_json FROM agent_messages \
                 WHERE thread_id = ?1 AND id > ?2 AND id < ?3 ORDER BY id DESC LIMIT 30",
            )?;
            let mut h: Vec<(String, String, Option<String>)> = stmt
                .query_map(params![thread_id, compacted_before_id, last_uid], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?))
                })?
                .filter_map(|r| r.ok())
                .collect();
            h.reverse();
            (last_uid, last_at, h)
        } else {
            let mut stmt = conn.prepare(
                "SELECT role, content, attachments_json FROM agent_messages \
                 WHERE thread_id = ?1 AND id > ?2 ORDER BY id DESC LIMIT 30",
            )?;
            let mut h: Vec<(String, String, Option<String>)> = stmt
                .query_map(params![thread_id, compacted_before_id], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?))
                })?
                .filter_map(|r| r.ok())
                .collect();
            h.reverse();

            let att_json = if stored_attachments.is_empty() {
                None
            } else {
                Some(Value::Array(stored_attachments.clone()).to_string())
            };
            let now = now_iso();
            conn.execute(
                "INSERT INTO agent_messages(thread_id, role, content, thinking, tool_calls_json, attachments_json, created_at) \
                 VALUES (?1, 'user', ?2, NULL, NULL, ?3, ?4)",
                params![thread_id, user_text, att_json, now],
            )?;
            let new_uid = conn.last_insert_rowid();
            if t_locked == 0 && (cur_title == "新对话" || cur_title.trim().is_empty()) {
                let auto_title =
                    truncate_str(user_text.lines().next().unwrap_or(&user_text).trim(), 24);
                let _ = conn.execute(
                    "UPDATE agent_threads SET title = ?1, updated_at = ?2 WHERE id = ?3",
                    params![auto_title, now, thread_id],
                );
            } else {
                let _ = conn.execute(
                    "UPDATE agent_threads SET updated_at = ?1 WHERE id = ?2",
                    params![now, thread_id],
                );
            }
            (new_uid, now, h)
        };

        let prior_asst_cnt: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM agent_messages WHERE thread_id = ?1 AND role = 'assistant'",
                [thread_id],
                |r| r.get(0),
            )
            .unwrap_or(0);

        let th = thread_json(&conn, thread_id)?
            .ok_or_else(|| AppError::not_found("对话不存在"))?;

        let item_hint: Option<String> = ctx_item_id.and_then(|iid| {
            conn.query_row(
                "SELECT COALESCE(title,''), COALESCE(title_zh,'') FROM items WHERE id=?1",
                [iid],
                |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
            )
            .ok()
            .map(|(t, tz)| {
                if tz.trim().is_empty() || tz.trim() == t.trim() {
                    format!("itemId={iid}「{t}」")
                } else {
                    format!("itemId={iid}「{t} / {tz}」")
                }
            })
        });

        let attached_ctx = build_attached_items_context(&conn, &attached_item_ids);

        (
            cfg,
            locale,
            proj_name,
            t_locked != 0,
            prior_asst_cnt,
            ctx_summary.unwrap_or_default(),
            goal_json,
            hist,
            uid,
            u_created,
            th,
            item_hint,
            attached_ctx,
        )
    };

    let context_window = req_context_window
        .unwrap_or_else(|| infer_model_context_window(&cfg.provider, &cfg.model));

    let Some(run) = state.agent_runtime.try_start_run(thread_id) else {
        return Err(ApiError(AppError::conflict(
            "该对话当前已有正在运行的任务，请等待完成或先取消后再试",
        )));
    };
    let run_bg = Arc::clone(&run);

    tokio::spawn(async move {
        struct RunFinishGuard {
            run: Arc<ActiveAgentRun>,
            reason: &'static str,
        }
        impl Drop for RunFinishGuard {
            fn drop(&mut self) {
                self.run.emit(
                    "run_end",
                    &json!({
                        "runId": self.run.run_id,
                        "reason": self.reason,
                    }),
                );
                self.run.mark_finished();
            }
        }

        let mut run_guard = RunFinishGuard {
            run: Arc::clone(&run_bg),
            reason: "error",
        };
        let mut cancel_rx = run_bg.subscribe_cancel();
        let client = state.booth.client();
        let tools = agent_tool_definitions(cfg.allow_unity_write);

        loop {
            let has_images = !turn_image_data_urls.is_empty();
            let user_msg_json = json!({
                "id": user_msg_id,
                "threadId": thread_id,
                "role": "user",
                "content": user_text,
                "thinking": Value::Null,
                "toolCalls": [],
                "attachments": stored_attachments,
                "createdAt": user_msg_at,
            });
            let start_payload = json!({
                "runId": run_bg.run_id,
                "thread": initial_thread,
                "userMessage": user_msg_json,
            });
            run_bg.emit("start", &start_payload);

            let trigger_probe = format!(
                "{}\n{}\n{}",
                user_text,
                selected_item_hint.as_deref().unwrap_or(""),
                attached_items_context
            );
            let auto_skill_ids = agent_skills::match_triggered_skills(
                &state.data_dir,
                &trigger_probe,
                &skill_ids,
                cfg.allow_unity_write,
                2,
            );
            let build_sys_prompt = |summary: &str, goal: Option<&str>| {
                agent_modding_tools::build_agent_system_prompt(
                    &state.data_dir,
                    &SystemPromptContext {
                        allow_unity_write: cfg.allow_unity_write,
                        require_write_approval: cfg.write_policy == UnityWritePolicy::Approve,
                        custom_instructions: &cfg.custom_instructions,
                        thread_proj_name: &thread_proj_name,
                        project_path: ctx_project_path.as_deref(),
                        avatar_name: ctx_avatar.as_deref(),
                        selected_item_hint: selected_item_hint.as_deref(),
                        locale,
                        locale_rule: locale_prompt_rule(locale),
                        pinned_skill_ids: &skill_ids,
                        auto_skill_ids: &auto_skill_ids,
                        context_summary: summary,
                        goal_json: goal,
                    },
                )
            };

            let system_prompt = build_sys_prompt(&context_summary, active_goal_json.as_deref());

            let mut llm_messages: Vec<Value> = Vec::with_capacity(history_msgs.len() + 2);
            llm_messages.push(json!({ "role": "system", "content": system_prompt }));
            for (r, c, att_raw) in &history_msgs {
                if r == "user" || r == "assistant" {
                    let mut msg_txt = truncate_str(c, 2500);
                    if r == "user" {
                        if let Some(ar) = att_raw.as_deref() {
                            if let Ok(Value::Array(arr)) = serde_json::from_str::<Value>(ar) {
                                let notes: Vec<String> = arr
                                    .iter()
                                    .filter_map(|a| match a.get("kind").and_then(|k| k.as_str()) {
                                        Some("item") => Some(format!(
                                            "[附带素材 #{} 《{}》]",
                                            a.get("itemId").and_then(|v| v.as_i64()).unwrap_or(0),
                                            a.get("title").and_then(|v| v.as_str()).unwrap_or("")
                                        )),
                                        Some("image") => Some(format!(
                                            "[附带历史图片：{}]",
                                            a.get("name").and_then(|v| v.as_str()).unwrap_or("image")
                                        )),
                                        _ => None,
                                    })
                                    .collect();
                                if !notes.is_empty() {
                                    msg_txt.push_str(&format!("\n{}", notes.join(" ")));
                                }
                            }
                        }
                    }
                    llm_messages.push(json!({ "role": r, "content": msg_txt }));
                }
            }

            let enriched_user_text = format!("{user_text}{attached_items_context}");
            let mut current_turn_start_idx = llm_messages.len();
            let mut enriched_user_msg_idx: Option<usize> = Some(current_turn_start_idx);
            if has_images {
                let mut parts = vec![json!({ "type": "text", "text": enriched_user_text })];
                for data_url in &turn_image_data_urls {
                    parts.push(json!({
                        "type": "image_url",
                        "image_url": { "url": data_url }
                    }));
                }
                llm_messages.push(json!({ "role": "user", "content": parts }));
            } else {
                llm_messages.push(json!({ "role": "user", "content": enriched_user_text }));
            }

            let mut tool_log: Vec<Value> = Vec::new();
            let mut thinking_all = String::new();
            let mut final_reply = String::new();
            let mut use_tools = true;
            let mut step_seq = 0usize;
            let mut total_pruned_saved: u64 = 0;
            let mut auto_compacted_this_turn = false;

            let mut last_prompt_tokens: u64 = 0;
            let mut sum_prompt_tokens: u64 = 0;
            let mut sum_completion_tokens: u64 = 0;
            let mut sum_reasoning_tokens: u64 = 0;
            let mut sum_cached_tokens: u64 = 0;
            let mut any_reasoning_exact = false;

            let accumulate_usage = |u: &TurnUsage,
                                    last_p: &mut u64,
                                    sum_p: &mut u64,
                                    sum_c: &mut u64,
                                    sum_r: &mut u64,
                                    sum_ca: &mut u64,
                                    any_rx: &mut bool| {
                if u.prompt_tokens > 0 {
                    *last_p = u.prompt_tokens;
                    *sum_p += u.prompt_tokens;
                }
                *sum_c += u.completion_tokens;
                *sum_r += u.reasoning_tokens;
                *sum_ca += u.cached_tokens;
                if u.has_reasoning_exact {
                    *any_rx = true;
                }
            };

            let mut round_has_tool_images = false;
            let mut snapshot_taken_this_turn = false;
            let mut attachments_tokens = estimate_tokens(&attached_items_context)
                + selected_item_hint
                    .as_deref()
                    .map(estimate_tokens)
                    .unwrap_or(0)
                + (turn_image_data_urls.len() as u64) * 1024;
            let mut max_rounds = parse_goal_max_rounds(active_goal_json.as_deref())
                .unwrap_or(10)
                .clamp(6, 16);
            let mut round = 0usize;

            while round < max_rounds {
                if run_bg.is_cancelled() {
                    break;
                }

                // Reload goal_json each round so mid-run user edits/deletes aren't overwritten by stale cache.
                if let Ok(latest_goal_json) = state
                    .db_blocking(move |conn| {
                        conn.query_row(
                            "SELECT goal_json FROM agent_threads WHERE id = ?1",
                            [thread_id],
                            |r| r.get::<_, Option<String>>(0),
                        )
                        .optional()
                        .map(|opt| opt.flatten())
                        .map_err(|e| AppError::internal(e.to_string()))
                    })
                    .await
                {
                    if latest_goal_json != active_goal_json {
                        active_goal_json = latest_goal_json;
                        max_rounds = parse_goal_max_rounds(active_goal_json.as_deref())
                            .unwrap_or(10)
                            .clamp(6, 16);
                        let new_sys =
                            build_sys_prompt(&context_summary, active_goal_json.as_deref());
                        if let Some(sys_msg) = llm_messages.first_mut() {
                            sys_msg["content"] = json!(new_sys);
                        }
                    }
                }

                // Drain mid-run user steer corrections before each LLM round.
                let steers = run_bg.drain_steers();
                for steer in steers {
                    let (steer_stored, steer_images, _steer_item_ids) =
                        match process_raw_attachments(&state.data_dir, steer.attachments) {
                            Ok(v) => v,
                            Err(e) => {
                                tracing::warn!("Ignoring malformed steer attachments: {}", e.message);
                                (Vec::new(), Vec::new(), Vec::new())
                            }
                        };
                    let steer_att_json = if steer_stored.is_empty() {
                        None
                    } else {
                        Some(Value::Array(steer_stored.clone()).to_string())
                    };
                    let steer_now = now_iso();
                    let steer_msg_id = state
                        .db
                        .conn()
                        .ok()
                        .and_then(|conn| {
                            conn.execute(
                                "INSERT INTO agent_messages(thread_id, role, content, thinking, tool_calls_json, attachments_json, created_at) \
                                 VALUES (?1, 'user', ?2, NULL, NULL, ?3, ?4)",
                                params![thread_id, steer.message, steer_att_json, steer_now],
                            )
                            .ok()?;
                            let sid = conn.last_insert_rowid();
                            let _ = conn.execute(
                                "UPDATE agent_threads SET updated_at = ?1 WHERE id = ?2",
                                params![steer_now, thread_id],
                            );
                            Some(sid)
                        })
                        .unwrap_or(0);
                    let steer_user_msg = json!({
                        "id": steer_msg_id,
                        "threadId": thread_id,
                        "role": "user",
                        "content": steer.message,
                        "thinking": Value::Null,
                        "toolCalls": [],
                        "attachments": steer_stored,
                        "createdAt": steer_now,
                    });
                    run_bg.emit(
                        "steer_applied",
                        &json!({
                            "id": steer.id,
                            "message": steer.message,
                            "userMessage": steer_user_msg,
                        }),
                    );
                    if steer_images.is_empty() {
                        llm_messages.push(json!({
                            "role": "user",
                            "content": format!("[用户中途纠偏] {}", steer.message),
                        }));
                    } else {
                        round_has_tool_images = true;
                        attachments_tokens += (steer_images.len() as u64) * 1024;
                        let mut parts = vec![json!({
                            "type": "text",
                            "text": format!("[用户中途纠偏] {}", steer.message)
                        })];
                        for data_url in steer_images {
                            parts.push(json!({
                                "type": "image_url",
                                "image_url": { "url": data_url }
                            }));
                        }
                        llm_messages.push(json!({ "role": "user", "content": parts }));
                    }
                }

                // Stage 1: prune older tool results (>2 rounds ago, >300 chars) in-place.
                let prune_report = prune_old_tool_results(&mut llm_messages, 2);
                if prune_report.pruned_count > 0 {
                    total_pruned_saved += prune_report.tokens_saved;
                    let prune_payload = json!({
                        "prunedCount": prune_report.pruned_count,
                        "tokensSaved": prune_report.tokens_saved,
                        "totalPrunedSaved": total_pruned_saved,
                    });
                    run_bg.emit("context_pruned", &prune_payload);
                }

                // Stage 2: automatic compaction when estimated context >= 75% of model window.
                let est_tokens = estimate_messages_tokens(&llm_messages);
                if !auto_compacted_this_turn
                    && est_tokens.saturating_mul(100) >= context_window.saturating_mul(75)
                {
                    let uncompacted_count: i64 = state
                        .db
                        .conn()
                        .ok()
                        .and_then(|c| {
                            let cid: i64 = c
                                .query_row(
                                    "SELECT COALESCE(compacted_before_id, 0) FROM agent_threads WHERE id = ?1",
                                    [thread_id],
                                    |r| r.get(0),
                                )
                                .unwrap_or(0);
                            c.query_row(
                                "SELECT COUNT(*) FROM agent_messages WHERE thread_id = ?1 AND id > ?2",
                                params![thread_id, cid],
                                |r| r.get(0),
                            )
                            .ok()
                        })
                        .unwrap_or(0);
                    if uncompacted_count >= 4 {
                        match perform_thread_compaction(
                            &state,
                            thread_id,
                            false,
                            Some(locale),
                            Some(user_msg_id),
                        )
                        .await
                        {
                            Ok(outcome) => {
                                auto_compacted_this_turn = true;
                                context_summary = outcome.summary.clone();
                                let new_sys =
                                    build_sys_prompt(&context_summary, active_goal_json.as_deref());
                                if let Some(sys_msg) = llm_messages.first_mut() {
                                    sys_msg["content"] = json!(new_sys);
                                }
                                if current_turn_start_idx > 1
                                    && current_turn_start_idx < llm_messages.len()
                                {
                                    let drained = current_turn_start_idx - 1;
                                    llm_messages.drain(1..current_turn_start_idx);
                                    current_turn_start_idx = 1;
                                    if let Some(ref mut e_idx) = enriched_user_msg_idx {
                                        *e_idx = e_idx.saturating_sub(drained);
                                    }
                                }
                                let compact_payload = json!({
                                    "thread": outcome.thread,
                                    "compactedCount": outcome.compacted_count,
                                    "summary": outcome.summary,
                                    "estimatedTokensAfter": outcome.estimated_tokens_after,
                                    "prunedTokensSaved": total_pruned_saved,
                                    "automatic": true,
                                });
                                run_bg.emit("compacted", &compact_payload);
                            }
                            Err(e) => {
                                auto_compacted_this_turn = true;
                                step_seq += 1;
                                let warn_label = match locale {
                                    "en-US" => "Auto context compaction skipped (failed)",
                                    "ja-JP" => "自動コンテキスト圧縮をスキップ（失敗）",
                                    _ => "自动上下文压缩失败，本轮跳过重试",
                                };
                                run_bg.emit(
                                    "step",
                                    &json!({
                                        "id": format!("tool-compact-{step_seq}"),
                                        "kind": "status",
                                        "name": "auto_compaction",
                                        "label": warn_label,
                                        "ok": false,
                                        "status": "error",
                                        "summary": truncate_str(&e.message, 200),
                                    }),
                                );
                            }
                        }
                    }
                }

                step_seq += 1;
                let llm_step_id = format!("llm-{step_seq}");
                let llm_label = if round == 0 {
                    format!("第 {} 步 · 分析问题与规划思路", round + 1)
                } else {
                    format!("第 {} 步 · 汇总工具结果并推理", round + 1)
                };
                run_bg.emit(
                    "step",
                    &json!({
                        "id": llm_step_id,
                        "kind": "llm",
                        "label": llm_label,
                        "status": "running",
                    }),
                );

                let round_start = Instant::now();
                let run_think = Arc::clone(&run_bg);
                let run_content = Arc::clone(&run_bg);
                let mut need_think_sep = !thinking_all.is_empty();
                let call_fut = call_llm_chat_stream(
                    &client,
                    &cfg,
                    &llm_messages,
                    if use_tools { Some(&tools) } else { None },
                    has_images || round_has_tool_images,
                    |t| {
                        if need_think_sep && !t.trim().is_empty() {
                            need_think_sep = false;
                            run_think.emit("thinking", &json!({ "delta": "\n\n" }));
                        }
                        run_think.emit("thinking", &json!({ "delta": t }));
                    },
                    |c| {
                        run_content.emit("content", &json!({ "delta": c }));
                    },
                );
                let call_res = tokio::select! {
                    res = call_fut => Some(res),
                    _ = async {
                        while !*cancel_rx.borrow() {
                            if cancel_rx.changed().await.is_err() {
                                break;
                            }
                        }
                    } => None,
                };
                let Some(call_res) = call_res else {
                    break;
                };

                let turn = match call_res {
                    Ok(v) => v,
                    Err(e)
                        if round_has_tool_images
                            && !has_images
                            && e.code == "VISION_UNSUPPORTED" =>
                    {
                        round_has_tool_images = false;
                        for msg in &mut llm_messages {
                            if let Some(arr) = msg.get("content").and_then(|v| v.as_array()) {
                                let text_only: Vec<String> = arr
                                    .iter()
                                    .filter_map(|p| {
                                        p.get("text").and_then(|t| t.as_str()).map(String::from)
                                    })
                                    .collect();
                                if !text_only.is_empty() {
                                    msg["content"] = json!(format!(
                                        "{} (注：当前模型不支持视觉输入，截图已展示给用户查看)",
                                        text_only.join("\n")
                                    ));
                                }
                            }
                        }
                        let rt2 = Arc::clone(&run_bg);
                        let rc2 = Arc::clone(&run_bg);
                        match call_llm_chat_stream(
                            &client,
                            &cfg,
                            &llm_messages,
                            if use_tools { Some(&tools) } else { None },
                            false,
                            |t| {
                                rt2.emit("thinking", &json!({ "delta": t }));
                            },
                            |c| {
                                rc2.emit("content", &json!({ "delta": c }));
                            },
                        )
                        .await
                        {
                            Ok(v) => v,
                            Err(err2) => {
                                run_bg.emit(
                                    "step",
                                    &json!({
                                        "id": llm_step_id,
                                        "kind": "llm",
                                        "label": llm_label,
                                        "status": "error",
                                        "summary": err2.message,
                                        "durationMs": round_start.elapsed().as_millis() as u64,
                                    }),
                                );
                                run_bg.emit("error", &json!({ "message": err2.message }));
                                run_guard.reason = "error";
                                return;
                            }
                        }
                    }
                    Err(e)
                        if use_tools
                            && e.status == 400
                            && e.code != "VISION_UNSUPPORTED"
                            && (e.message.to_ascii_lowercase().contains("tool")
                                || e.message.to_ascii_lowercase().contains("function")) =>
                    {
                        use_tools = false;
                        let rt2 = Arc::clone(&run_bg);
                        let rc2 = Arc::clone(&run_bg);
                        match call_llm_chat_stream(
                            &client,
                            &cfg,
                            &llm_messages,
                            None,
                            has_images || round_has_tool_images,
                            |t| {
                                rt2.emit("thinking", &json!({ "delta": t }));
                            },
                            |c| {
                                rc2.emit("content", &json!({ "delta": c }));
                            },
                        )
                        .await
                        {
                            Ok(v) => v,
                            Err(err2) => {
                                run_bg.emit(
                                    "step",
                                    &json!({
                                        "id": llm_step_id,
                                        "kind": "llm",
                                        "label": llm_label,
                                        "status": "error",
                                        "summary": err2.message,
                                        "durationMs": round_start.elapsed().as_millis() as u64,
                                    }),
                                );
                                run_bg.emit("error", &json!({ "message": err2.message }));
                                run_guard.reason = "error";
                                return;
                            }
                        }
                    }
                    Err(e) => {
                        run_bg.emit(
                            "step",
                            &json!({
                                "id": llm_step_id,
                                "kind": "llm",
                                "label": llm_label,
                                "status": "error",
                                "summary": e.message,
                                "durationMs": round_start.elapsed().as_millis() as u64,
                            }),
                        );
                        run_bg.emit("error", &json!({ "message": e.message }));
                        run_guard.reason = "error";
                        return;
                    }
                };

                accumulate_usage(
                    &turn.usage,
                    &mut last_prompt_tokens,
                    &mut sum_prompt_tokens,
                    &mut sum_completion_tokens,
                    &mut sum_reasoning_tokens,
                    &mut sum_cached_tokens,
                    &mut any_reasoning_exact,
                );

                let round_ms = round_start.elapsed().as_millis() as u64;
                if !turn.thinking.trim().is_empty() {
                    if !thinking_all.is_empty() {
                        thinking_all.push_str("\n\n");
                    }
                    thinking_all.push_str(turn.thinking.trim());
                }

                let round_summary = if !turn.tool_calls.is_empty() {
                    format!("决定调用 {} 个工具继续排查", turn.tool_calls.len())
                } else {
                    "已生成回答".to_string()
                };
                run_bg.emit(
                    "step",
                    &json!({
                        "id": llm_step_id,
                        "kind": "llm",
                        "label": llm_label,
                        "status": "done",
                        "summary": round_summary,
                        "durationMs": round_ms,
                    }),
                );

                if !turn.tool_calls.is_empty() {
                    let mut assistant_msg = json!({
                        "role": "assistant",
                        "content": if turn.content.is_empty() { Value::Null } else { json!(turn.content) },
                        "tool_calls": turn.tool_calls,
                    });
                    if !turn.thinking.trim().is_empty() {
                        assistant_msg["reasoning_content"] = json!(turn.thinking.trim());
                    }
                    llm_messages.push(assistant_msg);
                    let mut pending_vision_shots: Vec<(String, String)> = Vec::new();
                    for tc in turn.tool_calls {
                        if run_bg.is_cancelled() {
                            break;
                        }
                        step_seq += 1;
                        let tool_step_id = format!("tool-{step_seq}");
                        let tc_id = tc
                            .get("id")
                            .and_then(|v| v.as_str())
                            .unwrap_or("call_0")
                            .to_string();
                        let fn_name = tc
                            .pointer("/function/name")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string();
                        let raw_args = tc
                            .pointer("/function/arguments")
                            .and_then(|v| v.as_str())
                            .unwrap_or("{}");
                        let parsed_args =
                            serde_json::from_str::<Value>(raw_args).unwrap_or_else(|_| json!({}));
                        let label = tool_display_label(&fn_name, &parsed_args, locale);

                        run_bg.emit(
                            "step",
                            &json!({
                                "id": tool_step_id,
                                "kind": "tool",
                                "name": fn_name,
                                "label": label,
                                "args": parsed_args,
                                "status": "running",
                            }),
                        );

                        // Inline persistent Goal state update
                        if fn_name == "update_goal" {
                            let t0 = Instant::now();
                            let (ok, summary, result_json) = match normalize_goal_value(&parsed_args)
                            {
                                Ok(normalized_goal) => {
                                    let goal_str = normalized_goal.to_string();
                                    let db_res = state.db.conn().and_then(|conn| {
                                        conn.execute(
                                            "UPDATE agent_threads SET goal_json = ?1, goal_revision = COALESCE(goal_revision, 0) + 1, updated_at = ?2 WHERE id = ?3",
                                            params![goal_str, now_iso(), thread_id],
                                        )
                                        .map_err(|e| AppError::internal(e.to_string()))?;
                                        thread_json(&conn, thread_id)?
                                            .ok_or_else(|| AppError::not_found("对话不存在"))
                                    });
                                    match db_res {
                                        Ok(updated_th) => {
                                            active_goal_json = Some(goal_str);
                                            max_rounds = parse_goal_max_rounds(
                                                active_goal_json.as_deref(),
                                            )
                                            .unwrap_or(10)
                                            .clamp(6, 16);
                                            let new_sys = build_sys_prompt(
                                                &context_summary,
                                                active_goal_json.as_deref(),
                                            );
                                            if let Some(sys_msg) = llm_messages.first_mut() {
                                                sys_msg["content"] = json!(new_sys);
                                            }
                                            run_bg.emit(
                                                "goal_updated",
                                                &json!({
                                                    "thread": updated_th,
                                                    "goal": normalized_goal,
                                                }),
                                            );
                                            let phase = normalized_goal
                                                .get("phase")
                                                .and_then(|v| v.as_str())
                                                .unwrap_or("active");
                                            let sum = match locale {
                                                "en-US" => {
                                                    format!("Updated task goal (phase: {phase})")
                                                }
                                                "ja-JP" => {
                                                    format!("タスク目標を更新（phase: {phase}）")
                                                }
                                                _ => format!("已更新任务目标与进度（状态：{phase}）"),
                                            };
                                            (
                                                true,
                                                sum,
                                                json!({ "ok": true, "goal": normalized_goal }),
                                            )
                                        }
                                        Err(e) => (
                                            false,
                                            format!("保存任务目标失败：{}", e.message),
                                            json!({ "ok": false, "error": e.message }),
                                        ),
                                    }
                                }
                                Err(e) => (
                                    false,
                                    format!("任务目标格式无效：{}", e.message),
                                    json!({ "ok": false, "error": e.message }),
                                ),
                            };
                            let duration_ms = t0.elapsed().as_millis() as u64;
                            let preview = truncate_str(&result_json.to_string(), 600);
                            let step_record = json!({
                                "id": tool_step_id,
                                "kind": "tool",
                                "name": fn_name,
                                "label": label,
                                "args": parsed_args,
                                "ok": ok,
                                "status": if ok { "done" } else { "error" },
                                "summary": summary,
                                "durationMs": duration_ms,
                                "preview": preview,
                            });
                            run_bg.emit("step", &step_record);
                            tool_log.push(step_record);
                            llm_messages.push(json!({
                                "role": "tool",
                                "tool_call_id": tc_id,
                                "content": truncate_str(&result_json.to_string(), 6000),
                            }));
                            continue;
                        }

                        // Interactive ask_user suspend-resume
                        if fn_name == "ask_user" {
                            let t0 = Instant::now();
                            let question = parsed_args
                                .get("question")
                                .and_then(|v| v.as_str())
                                .unwrap_or("")
                                .trim()
                                .to_string();
                            let options = parsed_args
                                .get("options")
                                .cloned()
                                .unwrap_or_else(|| json!([]));
                            let allow_custom = parsed_args
                                .get("allowCustom")
                                .and_then(|v| v.as_bool())
                                .unwrap_or(true);
                            let multi_select = parsed_args
                                .get("multiSelect")
                                .and_then(|v| v.as_bool())
                                .unwrap_or(false);
                            let mut ask_payload = json!({
                                "question": question,
                                "options": options,
                                "allowCustom": allow_custom,
                                "multiSelect": multi_select,
                            });
                            let interaction_id = uuid::Uuid::new_v4().to_string();
                            ask_payload["interactionId"] = json!(interaction_id);
                            let (_req_seq, answer_rx) = run_bg.emit_ask_user_request(
                                interaction_id.clone(),
                                ask_payload,
                            );

                            enum AskWaitResult {
                                Answered(super::runtime::AskUserAnswer),
                                Cancelled,
                                Timeout,
                            }
                            let wait_res = tokio::select! {
                                res = answer_rx => match res {
                                    Ok(ans) => AskWaitResult::Answered(ans),
                                    Err(_) => {
                                        if run_bg.is_cancelled() {
                                            AskWaitResult::Cancelled
                                        } else {
                                            AskWaitResult::Timeout
                                        }
                                    }
                                },
                                _ = async {
                                    while !*cancel_rx.borrow() {
                                        if cancel_rx.changed().await.is_err() {
                                            break;
                                        }
                                    }
                                } => AskWaitResult::Cancelled,
                                _ = tokio::time::sleep(Duration::from_secs(600)) => AskWaitResult::Timeout,
                            };
                            run_bg.clear_interaction(&interaction_id);
                            let duration_ms = t0.elapsed().as_millis() as u64;

                            let (outcome_ok, outcome_summary, outcome_result_json, status_str) =
                                match wait_res {
                                    AskWaitResult::Answered(ans) => {
                                        let chosen = if !ans.selected_ids.is_empty() {
                                            ans.selected_ids.join(", ")
                                        } else {
                                            ans.custom_text.clone().unwrap_or_default()
                                        };
                                        let sum = match locale {
                                            "en-US" => {
                                                format!("User selected: {}", truncate_str(&chosen, 60))
                                            }
                                            "ja-JP" => format!(
                                                "ユーザーの選択: {}",
                                                truncate_str(&chosen, 60)
                                            ),
                                            _ => format!("用户已选择：{}", truncate_str(&chosen, 60)),
                                        };
                                        (
                                            true,
                                            sum,
                                            json!({
                                                "ok": true,
                                                "selectedIds": ans.selected_ids,
                                                "customText": ans.custom_text,
                                            }),
                                            "answered",
                                        )
                                    }
                                    AskWaitResult::Cancelled => {
                                        let sum = match locale {
                                            "en-US" => "User cancelled the prompt".to_string(),
                                            "ja-JP" => "ユーザーが確認をキャンセルしました".to_string(),
                                            _ => "用户已取消本次交互确认".to_string(),
                                        };
                                        (
                                            false,
                                            sum,
                                            json!({ "error": "USER_CANCELLED" }),
                                            "cancelled",
                                        )
                                    }
                                    AskWaitResult::Timeout => {
                                        let sum = match locale {
                                            "en-US" => {
                                                "Timed out waiting for user selection".to_string()
                                            }
                                            "ja-JP" => {
                                                "ユーザー選択の待機がタイムアウトしました".to_string()
                                            }
                                            _ => "等待用户选择超时（10 分钟）".to_string(),
                                        };
                                        (
                                            false,
                                            sum,
                                            json!({ "error": "INTERACTION_TIMEOUT" }),
                                            "timeout",
                                        )
                                    }
                                };

                            let resolved_payload = json!({
                                "interactionId": interaction_id,
                                "kind": "ask_user",
                                "status": status_str,
                            });
                            run_bg.emit("interaction_resolved", &resolved_payload);

                            let preview = truncate_str(&outcome_result_json.to_string(), 600);
                            let step_record = json!({
                                "id": tool_step_id,
                                "kind": "tool",
                                "name": fn_name,
                                "label": label,
                                "args": parsed_args,
                                "ok": outcome_ok,
                                "status": if outcome_ok { "done" } else { "error" },
                                "summary": outcome_summary,
                                "durationMs": duration_ms,
                                "preview": preview,
                            });
                            run_bg.emit("step", &step_record);
                            tool_log.push(step_record);

                            let tool_content = truncate_str(&outcome_result_json.to_string(), 6000);
                            llm_messages.push(json!({
                                "role": "tool",
                                "tool_call_id": tc_id,
                                "content": tool_content,
                            }));
                            if run_bg.is_cancelled() {
                                break;
                            }
                            continue;
                        }

                        // Write approval suspend-resume when policy == Approve
                        let mut approval_reject_err: Option<(String, Option<String>)> = None;
                        if cfg.write_policy == UnityWritePolicy::Approve
                            && agent_modding_tools::is_unity_write_tool(&fn_name)
                            && !run_bg.is_tool_approved(&fn_name)
                        {
                            if let Some(bound_pp) = ctx_project_path
                                .as_deref()
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                            {
                                let reason = parsed_args
                                    .get("reason")
                                    .and_then(|v| v.as_str())
                                    .unwrap_or("")
                                    .trim()
                                    .to_string();
                                let code_preview = if fn_name == "execute_unity_csharp" {
                                    parsed_args
                                        .get("code")
                                        .and_then(|v| v.as_str())
                                        .map(|s| truncate_str(s, 1500))
                                } else {
                                    None
                                };
                                let args_summary = truncate_str(&parsed_args.to_string(), 600);
                                let mut approval_payload = json!({
                                    "toolName": fn_name,
                                    "label": label,
                                    "targetProject": bound_pp,
                                    "reason": reason,
                                    "codePreview": code_preview,
                                    "argsSummary": args_summary,
                                    "autoSnapshotEnabled": cfg.auto_snapshot,
                                });
                                let interaction_id = uuid::Uuid::new_v4().to_string();
                                approval_payload["interactionId"] = json!(interaction_id);
                                let (_req_seq, decision_rx) = run_bg.emit_approval_request(
                                    interaction_id.clone(),
                                    approval_payload,
                                );

                                enum ApprovalWaitResult {
                                    Decided(ApprovalDecision),
                                    Cancelled,
                                    Timeout,
                                }
                                let wait_res = tokio::select! {
                                    res = decision_rx => match res {
                                        Ok(dec) => ApprovalWaitResult::Decided(dec),
                                        Err(_) => {
                                            if run_bg.is_cancelled() {
                                                ApprovalWaitResult::Cancelled
                                            } else {
                                                ApprovalWaitResult::Timeout
                                            }
                                        }
                                    },
                                    _ = async {
                                        while !*cancel_rx.borrow() {
                                            if cancel_rx.changed().await.is_err() {
                                                break;
                                            }
                                        }
                                    } => ApprovalWaitResult::Cancelled,
                                    _ = tokio::time::sleep(Duration::from_secs(600)) => ApprovalWaitResult::Timeout,
                                };
                                run_bg.clear_interaction(&interaction_id);

                                let resolved_status = match wait_res {
                                    ApprovalWaitResult::Decided(ApprovalDecision::ApproveOnce) => {
                                        "approved_once"
                                    }
                                    ApprovalWaitResult::Decided(
                                        ApprovalDecision::ApproveSession,
                                    ) => {
                                        run_bg.approve_tool(&fn_name);
                                        "approved_session"
                                    }
                                    ApprovalWaitResult::Decided(ApprovalDecision::Reject {
                                        reason,
                                    }) => {
                                        let sum = match (locale, reason.as_deref()) {
                                            ("en-US", Some(r)) => {
                                                format!("User rejected write: {r}")
                                            }
                                            ("en-US", None) => {
                                                "User rejected this Unity write".to_string()
                                            }
                                            ("ja-JP", Some(r)) => {
                                                format!("ユーザーが書き込みを拒否しました: {r}")
                                            }
                                            ("ja-JP", None) => {
                                                "ユーザーがこの Unity 書き込みを拒否しました"
                                                    .to_string()
                                            }
                                            (_, Some(r)) => format!("用户拒绝了此次写入：{r}"),
                                            (_, None) => "用户拒绝了此次 Unity 写入".to_string(),
                                        };
                                        approval_reject_err = Some((sum, reason));
                                        "rejected"
                                    }
                                    ApprovalWaitResult::Cancelled => {
                                        let sum = match locale {
                                            "en-US" => "Cancelled before Unity write".to_string(),
                                            "ja-JP" => {
                                                "Unity 書き込み前にキャンセルされました".to_string()
                                            }
                                            _ => "已取消本次 Unity 写入".to_string(),
                                        };
                                        approval_reject_err =
                                            Some((sum, Some("cancelled".to_string())));
                                        "cancelled"
                                    }
                                    ApprovalWaitResult::Timeout => {
                                        let sum = match locale {
                                            "en-US" => "Approval timed out (10 min)".to_string(),
                                            "ja-JP" => {
                                                "承認待機がタイムアウトしました（10分）".to_string()
                                            }
                                            _ => "等待写入审批超时（10 分钟）".to_string(),
                                        };
                                        approval_reject_err =
                                            Some((sum, Some("timeout".to_string())));
                                        "timeout"
                                    }
                                };

                                let resolved_payload = json!({
                                    "interactionId": interaction_id,
                                    "kind": "approval",
                                    "status": resolved_status,
                                });
                                run_bg.emit("interaction_resolved", &resolved_payload);
                            }
                        }

                        if let Some((reject_summary, reject_reason)) = approval_reject_err {
                            let reject_json = json!({
                                "error": "USER_REJECTED",
                                "reason": reject_reason,
                                "message": reject_summary,
                            });
                            let preview = truncate_str(&reject_json.to_string(), 600);
                            let step_record = json!({
                                "id": tool_step_id,
                                "kind": "tool",
                                "name": fn_name,
                                "label": label,
                                "args": parsed_args,
                                "ok": false,
                                "status": "error",
                                "summary": reject_summary,
                                "durationMs": 0u64,
                                "preview": preview,
                            });
                            run_bg.emit("step", &step_record);
                            tool_log.push(step_record);

                            llm_messages.push(json!({
                                "role": "tool",
                                "tool_call_id": tc_id,
                                "content": truncate_str(&reject_json.to_string(), 6000),
                            }));
                            if run_bg.is_cancelled() {
                                break;
                            }
                            continue;
                        }

                        // Auto-snapshot with Time Machine before the first Unity write tool in this turn
                        let mut snapshot_block_err: Option<String> = None;
                        if cfg.allow_unity_write
                            && cfg.auto_snapshot
                            && !snapshot_taken_this_turn
                            && agent_modding_tools::is_unity_write_tool(&fn_name)
                        {
                            if let Some(spp) = ctx_project_path
                                .as_deref()
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                            {
                                step_seq += 1;
                                let snap_step_id = format!("tool-snap-{step_seq}");
                                let snap_label = match locale {
                                    "en-US" => "Auto-create Time Machine safety snapshot",
                                    "ja-JP" => "タイムマシン安全スナップショットを自動作成",
                                    _ => "自动创建时间机器安全快照（防改炸）",
                                };
                                run_bg.emit(
                                    "step",
                                    &json!({
                                        "id": snap_step_id,
                                        "kind": "tool",
                                        "name": "auto_time_machine_snapshot",
                                        "label": snap_label,
                                        "status": "running",
                                    }),
                                );
                                let ts_short =
                                    chrono::Local::now().format("%m-%d %H:%M").to_string();
                                let snap_name = format!("AI 修改前 · {ts_short}");
                                let snap_note = format!("Auto snapshot before AI tool `{fn_name}`");
                                let t_snap = Instant::now();
                                let snap_res =
                                    crate::routes::domain_b::timeline::create_ai_prewrite_snapshot(
                                        &state,
                                        spp,
                                        &snap_name,
                                        &snap_note,
                                    )
                                    .await;
                                let snap_ms = t_snap.elapsed().as_millis() as u64;
                                let (snap_ok, snap_summary, snap_preview) = match snap_res {
                                    Ok(val) => {
                                        snapshot_taken_this_turn = true;
                                        let files =
                                            val.get("files").and_then(|v| v.as_u64()).unwrap_or(0);
                                        let sum = match locale {
                                            "en-US" => format!(
                                                "Saved snapshot \"{snap_name}\" ({files} files)"
                                            ),
                                            "ja-JP" => format!(
                                                "スナップショット「{snap_name}」を保存（{files} ファイル）"
                                            ),
                                            _ => format!(
                                                "已拍时间机器快照「{snap_name}」（{files} 个文件）"
                                            ),
                                        };
                                        (true, sum, val.to_string())
                                    }
                                    Err(err_msg) => {
                                        let sum = match locale {
                                            "en-US" => format!(
                                                "Auto-snapshot failed; blocked Unity write: {err_msg}"
                                            ),
                                            "ja-JP" => format!(
                                                "自動スナップショットに失敗したため書き込みをブロック: {err_msg}"
                                            ),
                                            _ => format!("自动快照失败，已拦截 Unity 写入：{err_msg}"),
                                        };
                                        snapshot_block_err = Some(err_msg.clone());
                                        (false, sum, err_msg)
                                    }
                                };
                                let snap_rec = json!({
                                    "id": snap_step_id,
                                    "kind": "tool",
                                    "name": "auto_time_machine_snapshot",
                                    "label": snap_label,
                                    "ok": snap_ok,
                                    "status": if snap_ok { "done" } else { "error" },
                                    "summary": snap_summary,
                                    "durationMs": snap_ms,
                                    "preview": truncate_str(&snap_preview, 400),
                                });
                                run_bg.emit("step", &snap_rec);
                                tool_log.push(snap_rec);
                            }
                        }

                        let (
                            outcome_ok,
                            outcome_summary,
                            outcome_result_json,
                            outcome_screenshot_url,
                            outcome_vision_data_url,
                            duration_ms,
                        ) = if let Some(err_msg) = snapshot_block_err {
                            let blocked_summary = match locale {
                                "en-US" => format!(
                                    "Blocked Unity write because pre-write auto-snapshot failed: {err_msg}"
                                ),
                                "ja-JP" => format!(
                                    "書き込み前の自動スナップショットに失敗したため Unity 書き込みをブロックしました: {err_msg}"
                                ),
                                _ => format!("已拦截 Unity 写入：写前自动快照失败（{err_msg}）"),
                            };
                            (
                                false,
                                blocked_summary,
                                json!({
                                    "error": "AUTO_SNAPSHOT_FAILED",
                                    "message": format!("Auto-snapshot failed before Unity write: {err_msg}"),
                                }),
                                None,
                                None,
                                0u64,
                            )
                        } else {
                            let t0 = Instant::now();
                            let outcome = execute_agent_tool(
                                &state,
                                &cfg,
                                &fn_name,
                                &parsed_args,
                                ctx_project_path.as_deref(),
                                locale,
                            )
                            .await;
                            let duration_ms = t0.elapsed().as_millis() as u64;
                            (
                                outcome.ok,
                                outcome.summary,
                                outcome.result_json,
                                outcome.screenshot_url,
                                outcome.vision_data_url,
                                duration_ms,
                            )
                        };
                        let preview = truncate_str(&outcome_result_json.to_string(), 600);

                        let mut step_record = json!({
                            "id": tool_step_id,
                            "kind": "tool",
                            "name": fn_name,
                            "label": label,
                            "args": parsed_args,
                            "ok": outcome_ok,
                            "status": if outcome_ok { "done" } else { "error" },
                            "summary": outcome_summary,
                            "durationMs": duration_ms,
                            "preview": preview,
                        });
                        if let Some(ref surl) = outcome_screenshot_url {
                            step_record["screenshotUrl"] = json!(surl);
                        }
                        if let Some(vdata) = outcome_vision_data_url {
                            pending_vision_shots.push((outcome_summary.clone(), vdata));
                        }
                        run_bg.emit("step", &step_record);
                        tool_log.push(step_record);

                        let tool_content = truncate_str(&outcome_result_json.to_string(), 6000);
                        llm_messages.push(json!({
                            "role": "tool",
                            "tool_call_id": tc_id,
                            "content": tool_content,
                        }));
                    }
                    if !pending_vision_shots.is_empty() {
                        round_has_tool_images = true;
                        let mut parts = vec![json!({
                            "type": "text",
                            "text": "以下是刚才从 Unity 编辑器实时拍摄的 Avatar 视口图，请结合画面检查穿模、粉红材质、明暗色差或穿戴效果："
                        })];
                        let shots: Vec<_> = pending_vision_shots.into_iter().take(2).collect();
                        attachments_tokens += (shots.len() as u64) * 1024;
                        for (_desc, data_url) in shots {
                            parts.push(json!({
                                "type": "image_url",
                                "image_url": { "url": data_url }
                            }));
                        }
                        llm_messages.push(json!({ "role": "user", "content": parts }));
                    }
                    let round_goal_tokens =
                        estimate_goal_section_tokens(active_goal_json.as_deref());
                    let round_breakdown = compute_context_breakdown_with_user_idx(
                        &llm_messages,
                        round_goal_tokens,
                        attachments_tokens,
                        total_pruned_saved,
                        enriched_user_msg_idx,
                    );
                    run_bg.emit(
                        "usage",
                        &json!({
                            "promptTokens": sum_prompt_tokens,
                            "completionTokens": sum_completion_tokens,
                            "reasoningTokens": sum_reasoning_tokens,
                            "reasoningExact": any_reasoning_exact,
                            "cachedTokens": sum_cached_tokens,
                            "totalTokens": sum_prompt_tokens + sum_completion_tokens,
                            "breakdown": round_breakdown,
                        }),
                    );
                    round += 1;
                    continue;
                }

                final_reply = if turn.content.trim().is_empty() {
                    "（AI 返回了空内容）".to_string()
                } else {
                    turn.content.trim().to_string()
                };
                break;
            }

            if run_bg.is_cancelled() {
                let cancel_payload = json!({
                    "threadId": thread_id,
                    "runId": run_bg.run_id,
                });
                run_bg.emit("cancelled", &cancel_payload);
                run_guard.reason = "cancelled";
                return;
            }

            if final_reply.is_empty() {
                step_seq += 1;
                let sum_step_id = format!("llm-summary-{step_seq}");
                let sum_label = "汇总已获取结果并生成最终结论";
                run_bg.emit(
                    "step",
                    &json!({
                        "id": sum_step_id,
                        "kind": "llm",
                        "label": sum_label,
                        "status": "running",
                    }),
                );
                llm_messages.push(json!({
                    "role": "user",
                    "content": "工具调用轮次已达上限。请不要再调用工具，直接基于上面已获得的诊断结果，给出清晰的简体中文总结与排查建议。"
                }));
                let t_sum = Instant::now();
                let rt = Arc::clone(&run_bg);
                let rc = Arc::clone(&run_bg);
                let mut need_sep = !thinking_all.is_empty();
                match call_llm_chat_stream(
                    &client,
                    &cfg,
                    &llm_messages,
                    None,
                    has_images || round_has_tool_images,
                    |t| {
                        if need_sep && !t.trim().is_empty() {
                            need_sep = false;
                            rt.emit("thinking", &json!({ "delta": "\n\n" }));
                        }
                        rt.emit("thinking", &json!({ "delta": t }));
                    },
                    |c| {
                        rc.emit("content", &json!({ "delta": c }));
                    },
                )
                .await
                {
                    Ok(sum_turn) => {
                        accumulate_usage(
                            &sum_turn.usage,
                            &mut last_prompt_tokens,
                            &mut sum_prompt_tokens,
                            &mut sum_completion_tokens,
                            &mut sum_reasoning_tokens,
                            &mut sum_cached_tokens,
                            &mut any_reasoning_exact,
                        );
                        if !sum_turn.thinking.trim().is_empty() {
                            if !thinking_all.is_empty() {
                                thinking_all.push_str("\n\n");
                            }
                            thinking_all.push_str(sum_turn.thinking.trim());
                        }
                        if !sum_turn.content.trim().is_empty() {
                            final_reply = sum_turn.content.trim().to_string();
                        }
                        run_bg.emit(
                            "step",
                            &json!({
                                "id": sum_step_id,
                                "kind": "llm",
                                "label": sum_label,
                                "status": "done",
                                "summary": "已输出最终总结",
                                "durationMs": t_sum.elapsed().as_millis() as u64,
                            }),
                        );
                    }
                    Err(e) => {
                        run_bg.emit(
                            "step",
                            &json!({
                                "id": sum_step_id,
                                "kind": "llm",
                                "label": sum_label,
                                "status": "error",
                                "summary": e.message,
                                "durationMs": t_sum.elapsed().as_millis() as u64,
                            }),
                        );
                    }
                }
            }

            if final_reply.is_empty() {
                final_reply =
                    "已执行完多轮工具诊断，但模型未生成最终总结，请再追问一句以继续。".to_string();
            }
            let thinking_opt = if thinking_all.trim().is_empty() {
                None
            } else {
                Some(thinking_all.trim().to_string())
            };

            if last_prompt_tokens == 0 {
                let est = estimate_messages_tokens(&llm_messages);
                last_prompt_tokens = est;
                if sum_prompt_tokens == 0 {
                    sum_prompt_tokens = est;
                }
            }
            if sum_reasoning_tokens == 0 && thinking_opt.is_some() {
                sum_reasoning_tokens = estimate_tokens(thinking_opt.as_deref().unwrap_or(""));
            }
            if sum_completion_tokens == 0 {
                sum_completion_tokens = estimate_tokens(&final_reply) + sum_reasoning_tokens;
            }
            let next_context_tokens = last_prompt_tokens + estimate_tokens(&final_reply);
            let final_goal_tokens = estimate_goal_section_tokens(active_goal_json.as_deref());
            let breakdown = compute_context_breakdown_with_user_idx(
                &llm_messages,
                final_goal_tokens,
                attachments_tokens,
                total_pruned_saved,
                enriched_user_msg_idx,
            );

            let usage_json = json!({
                "promptTokens": sum_prompt_tokens,
                "completionTokens": sum_completion_tokens,
                "reasoningTokens": sum_reasoning_tokens,
                "reasoningExact": any_reasoning_exact,
                "cachedTokens": sum_cached_tokens,
                "totalTokens": sum_prompt_tokens + sum_completion_tokens,
                "breakdown": breakdown,
            });
            run_bg.emit("usage", &usage_json);

            let breakdown_str = breakdown.to_string();
            let saved = state.db.conn().and_then(|conn| {
                let now = now_iso();
                let tc_json = if tool_log.is_empty() {
                    None
                } else {
                    Some(Value::Array(tool_log.clone()).to_string())
                };
                if regenerate {
                    let _ = conn.execute(
                        "DELETE FROM agent_messages WHERE thread_id = ?1 AND id > ?2",
                        params![thread_id, user_msg_id],
                    );
                }
                conn.execute(
                    "INSERT INTO agent_messages(thread_id, role, content, thinking, tool_calls_json, prompt_tokens, completion_tokens, reasoning_tokens, created_at) \
                     VALUES (?1, 'assistant', ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                    params![
                        thread_id,
                        final_reply,
                        thinking_opt,
                        tc_json,
                        sum_prompt_tokens as i64,
                        sum_completion_tokens as i64,
                        sum_reasoning_tokens as i64,
                        now
                    ],
                )
                .map_err(|e| AppError::internal(e.to_string()))?;
                let aid = conn.last_insert_rowid();
                let _ = conn.execute(
                    "UPDATE agent_threads SET updated_at = ?1, last_prompt_tokens = ?2, \
                     total_prompt_tokens = COALESCE(total_prompt_tokens, 0) + ?3, \
                     total_completion_tokens = COALESCE(total_completion_tokens, 0) + ?4, \
                     total_reasoning_tokens = COALESCE(total_reasoning_tokens, 0) + ?5, \
                     last_context_breakdown_json = ?6 \
                     WHERE id = ?7",
                    params![
                        now,
                        next_context_tokens as i64,
                        sum_prompt_tokens as i64,
                        sum_completion_tokens as i64,
                        sum_reasoning_tokens as i64,
                        breakdown_str,
                        thread_id
                    ],
                );
                record_usage_log(
                    &conn,
                    Some(thread_id),
                    &cfg,
                    sum_prompt_tokens,
                    sum_completion_tokens,
                    sum_reasoning_tokens,
                    sum_cached_tokens,
                );
                let th = thread_json(&conn, thread_id)?
                    .ok_or_else(|| AppError::internal("读取对话失败"))?;
                Ok((aid, now, th))
            });

            match saved {
                Ok((assistant_id, assistant_at, updated_thread)) => {
                    run_bg.emit(
                        "done",
                        &json!({
                            "thread": updated_thread,
                            "usage": usage_json,
                            "assistantMessage": {
                                "id": assistant_id,
                                "threadId": thread_id,
                                "role": "assistant",
                                "content": final_reply,
                                "thinking": thinking_opt,
                                "toolCalls": tool_log,
                                "promptTokens": sum_prompt_tokens,
                                "completionTokens": sum_completion_tokens,
                                "reasoningTokens": sum_reasoning_tokens,
                                "createdAt": assistant_at,
                            },
                        }),
                    );

                    // Auto-name the thread after the first assistant reply if user hasn't manually renamed it.
                    if !title_locked && prior_assistant_count == 0 && !run_bg.is_cancelled() {
                        if let Some(auto_title) =
                            generate_short_title(&client, &cfg, &user_text, &final_reply, locale)
                                .await
                        {
                            if let Ok(conn) = state.db.conn() {
                                let still_unlocked: bool = conn
                                    .query_row(
                                        "SELECT COALESCE(title_locked, 0) FROM agent_threads WHERE id = ?1",
                                        [thread_id],
                                        |r| r.get::<_, i64>(0),
                                    )
                                    .map(|v| v == 0)
                                    .unwrap_or(false);
                                if still_unlocked {
                                    let _ = conn.execute(
                                        "UPDATE agent_threads SET title = ?1 WHERE id = ?2",
                                        params![auto_title, thread_id],
                                    );
                                    if let Ok(Some(titled_thread)) = thread_json(&conn, thread_id) {
                                        run_bg.emit("title", &json!({ "thread": titled_thread }));
                                    }
                                }
                            }
                        }
                    }
                    prior_assistant_count += 1;
                }
                Err(e) => {
                    run_bg.emit("error", &json!({ "message": e.message }));
                    run_guard.reason = "error";
                    return;
                }
            }

            if run_bg.is_cancelled() {
                run_guard.reason = "cancelled";
                return;
            }

            // Seamlessly dequeue and run any queued follow-up message (or late steer arriving at shutdown)!
            let (followup, remaining_followup, synthetic_steers) = {
                let mut found = None;
                let mut finished = false;
                for _ in 0..8 {
                    if let Some((f, remaining)) = run_bg.pop_followup() {
                        found = Some((f, Some(remaining), Vec::new()));
                        break;
                    }
                    if run_bg.try_finish_if_idle() {
                        finished = true;
                        break;
                    }
                    // A follow-up may have arrived between pop_followup and try_finish_if_idle.
                    if let Some((f, remaining)) = run_bg.pop_followup() {
                        found = Some((f, Some(remaining), Vec::new()));
                        break;
                    }
                    // Drain any late steer items into a synthetic follow-up turn so we never replay the prior turn.
                    let late_steers = run_bg.drain_steers();
                    if !late_steers.is_empty() {
                        let combined_message = late_steers
                            .iter()
                            .map(|s| s.message.trim())
                            .filter(|m| !m.is_empty())
                            .collect::<Vec<_>>()
                            .join("\n\n");
                        let combined_attachments: Vec<Value> = late_steers
                            .iter()
                            .flat_map(|s| s.attachments.iter().cloned())
                            .collect();
                        let first = &late_steers[0];
                        let synthetic = QueuedFollowup {
                            id: first.id.clone(),
                            message: combined_message,
                            attachments: combined_attachments,
                            created_at: first.created_at.clone(),
                        };
                        found = Some((synthetic, None, late_steers));
                        break;
                    }
                }
                if finished {
                    run_guard.reason = "completed";
                    break;
                }
                let Some(next) = found else {
                    // Spurious race persisted across bounded retries; finish safely without replaying prior turn.
                    run_bg.mark_finished();
                    run_guard.reason = "completed";
                    break;
                };
                next
            };
            if let Some(remaining) = remaining_followup {
                run_bg.emit(
                    "queue_dequeued",
                    &json!({
                        "id": followup.id,
                        "message": followup.message,
                        "remaining": remaining,
                    }),
                );
                run_bg.emit(
                    "queue_updated",
                    &json!({ "queuedFollowups": run_bg.list_followups() }),
                );
            }

            let (next_stored, next_images, next_item_ids) =
                match process_raw_attachments(&state.data_dir, followup.attachments) {
                    Ok(v) => v,
                    Err(e) => {
                        run_bg.emit("error", &json!({ "message": e.message }));
                        run_guard.reason = "error";
                        return;
                    }
                };
            let next_text = if followup.message.trim().is_empty() {
                "请帮我查看并分析我附带的素材或图片。".to_string()
            } else {
                followup.message
            };

            let reload_res = state.db.conn().and_then(|conn| {
                let (t_locked, ctx_sum, comp_id, goal_j): (i64, Option<String>, i64, Option<String>) =
                    conn.query_row(
                        "SELECT COALESCE(title_locked, 0), context_summary, \
                         COALESCE(compacted_before_id, 0), goal_json \
                         FROM agent_threads WHERE id = ?1",
                        [thread_id],
                        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
                    )
                    .map_err(|e| AppError::internal(e.to_string()))?;

                let mut stmt = conn
                    .prepare(
                        "SELECT role, content, attachments_json FROM agent_messages \
                         WHERE thread_id = ?1 AND id > ?2 ORDER BY id DESC LIMIT 30",
                    )
                    .map_err(|e| AppError::internal(e.to_string()))?;
                let mut h: Vec<(String, String, Option<String>)> = stmt
                    .query_map(params![thread_id, comp_id], |r| {
                        Ok((r.get(0)?, r.get(1)?, r.get(2)?))
                    })
                    .map_err(|e| AppError::internal(e.to_string()))?
                    .filter_map(|r| r.ok())
                    .collect();
                h.reverse();

                let att_json = if next_stored.is_empty() {
                    None
                } else {
                    Some(Value::Array(next_stored.clone()).to_string())
                };
                let now = now_iso();
                conn.execute(
                    "INSERT INTO agent_messages(thread_id, role, content, thinking, tool_calls_json, attachments_json, created_at) \
                     VALUES (?1, 'user', ?2, NULL, NULL, ?3, ?4)",
                    params![thread_id, next_text, att_json, now],
                )
                .map_err(|e| AppError::internal(e.to_string()))?;
                let new_uid = conn.last_insert_rowid();
                let _ = conn.execute(
                    "UPDATE agent_threads SET updated_at = ?1 WHERE id = ?2",
                    params![now, thread_id],
                );
                let th = thread_json(&conn, thread_id)?
                    .ok_or_else(|| AppError::not_found("对话不存在"))?;
                let att_ctx = build_attached_items_context(&conn, &next_item_ids);
                Ok((t_locked != 0, ctx_sum.unwrap_or_default(), goal_j, h, new_uid, now, th, att_ctx))
            });

            match reload_res {
                Ok((tl, cs, gj, h, uid, uat, th, actx)) => {
                    regenerate = false;
                    title_locked = tl;
                    context_summary = cs;
                    active_goal_json = gj;
                    history_msgs = h;
                    user_msg_id = uid;
                    user_msg_at = uat;
                    initial_thread = th;
                    attached_items_context = actx;
                    user_text = next_text;
                    stored_attachments = next_stored;
                    turn_image_data_urls = next_images;
                    if !synthetic_steers.is_empty() {
                        let steer_user_msg = json!({
                            "id": user_msg_id,
                            "threadId": thread_id,
                            "role": "user",
                            "content": user_text,
                            "thinking": Value::Null,
                            "toolCalls": [],
                            "attachments": stored_attachments,
                            "createdAt": user_msg_at,
                        });
                        for steer in &synthetic_steers {
                            run_bg.emit(
                                "steer_applied",
                                &json!({
                                    "id": steer.id,
                                    "message": steer.message,
                                    "userMessage": steer_user_msg,
                                }),
                            );
                        }
                    }
                }
                Err(e) => {
                    run_bg.emit("error", &json!({ "message": e.message }));
                    run_guard.reason = "error";
                    return;
                }
            }
        }
    });

    Ok(stream_from_run(run, 0))
}
