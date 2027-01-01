use super::config::{build_openai_endpoint, AgentConfig};
use super::prompt_optimizer::call_llm_simple;
use super::super::common::base_name;
use super::tools::truncate_str;
use av_core::error::AppError;
use futures_util::StreamExt;
use rusqlite::Connection;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::time::Duration;

pub(super) struct ThinkTagSplitter {
    in_think: bool,
    pending: String,
    trim_next_content_ws: bool,
}

impl ThinkTagSplitter {
    pub(super) fn new() -> Self {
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

    pub(super) fn push<FT, FC>(&mut self, chunk: &str, mut on_think: FT, mut on_content: FC)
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

    pub(super) fn flush<FT, FC>(&mut self, mut on_think: FT, mut on_content: FC)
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
pub(super) struct TurnUsage {
    pub(super) prompt_tokens: u64,
    pub(super) completion_tokens: u64,
    pub(super) reasoning_tokens: u64,
    pub(super) cached_tokens: u64,
    pub(super) has_usage: bool,
    pub(super) has_reasoning_exact: bool,
}

pub(super) async fn wait_cancelled(cancel_rx: &mut tokio::sync::watch::Receiver<bool>) {
    if *cancel_rx.borrow() {
        return;
    }
    loop {
        if cancel_rx.changed().await.is_err() {
            std::future::pending::<()>().await;
        }
        if *cancel_rx.borrow() {
            return;
        }
    }
}

pub(super) fn extract_usage_from_value(val: &Value) -> TurnUsage {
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

pub(super) struct StreamedLlmTurn {
    pub(super) thinking: String,
    pub(super) content: String,
    pub(super) tool_calls: Vec<Value>,
    pub(super) usage: TurnUsage,
}

pub(super) async fn call_llm_chat_stream<FT, FC>(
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

pub(super) async fn generate_short_title(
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

pub(super) fn build_attached_items_context(conn: &Connection, item_ids: &[i64]) -> String {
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

