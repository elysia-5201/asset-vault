use super::super::agent_modding_tools;
use super::config::{load_agent_config, resolve_agent_locale, UnityWritePolicy};
use super::tools::{agent_tool_definitions, connect_mcp, execute_agent_tool};
use crate::error::ApiResult;
use crate::state::AppState;
use axum::body::Body;
use axum::extract::State;
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::Response;
use axum::Json;
use serde_json::{json, Value};
use std::time::Duration;

const MAX_MCP_BATCH_SIZE: usize = 20;
const MCP_REQUEST_TIMEOUT_SECS: u64 = 120;

fn json_resp(status: StatusCode, body: String) -> Response {
    Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(body))
        .unwrap_or_else(|_| Response::new(Body::empty()))
}

fn empty_resp(status: StatusCode) -> Response {
    Response::builder()
        .status(status)
        .body(Body::empty())
        .unwrap_or_else(|_| Response::new(Body::empty()))
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff: u8 = 0;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

fn load_unprotected_setting(conn: &rusqlite::Connection, key: &str) -> Option<String> {
    conn.query_row("SELECT value FROM settings WHERE key = ?1", [key], |r| {
        r.get::<_, String>(0)
    })
    .ok()
    .map(|v| av_core::secret::unprotect_setting_value(key, &v))
    .map(|s| s.trim().to_string())
    .filter(|s| !s.is_empty())
}

async fn check_mcp_bearer_auth(state: &AppState, headers: &HeaderMap) -> Result<(), Response> {
    let expected = state
        .db_blocking(|conn| Ok(load_unprotected_setting(conn, "mcp_api_token")))
        .await
        .ok()
        .flatten();
    let Some(expected_token) = expected else {
        return Ok(());
    };
    let provided = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.strip_prefix("Bearer ").or_else(|| s.strip_prefix("bearer ")))
        .map(str::trim)
        .unwrap_or("");
    if !constant_time_eq(provided.as_bytes(), expected_token.as_bytes()) {
        let err = json!({
            "jsonrpc": "2.0",
            "id": Value::Null,
            "error": { "code": -32001, "message": "Unauthorized: valid Bearer token required for /api/mcp" }
        });
        return Err(json_resp(StatusCode::UNAUTHORIZED, err.to_string()));
    }
    Ok(())
}

// ---------- Standard MCP Server Endpoint (/api/mcp) ----------

pub(super) async fn mcp_info_handler(State(state): State<AppState>) -> ApiResult<Json<Value>> {
    let (cfg, auth_required) = state
        .db_blocking(|conn| {
            let cfg = load_agent_config(conn);
            let auth_required = load_unprotected_setting(conn, "mcp_api_token").is_some();
            Ok((cfg, auth_required))
        })
        .await?;
    let tools: Vec<Value> = agent_tool_definitions(cfg.allow_unity_write)
        .into_iter()
        .filter(|t| {
            !matches!(
                t.pointer("/function/name").and_then(|v| v.as_str()),
                Some("ask_user" | "update_goal")
            )
        })
        .collect();
    Ok(Json(json!({
        "name": "asset-vault-mcp",
        "version": state.version,
        "protocolVersion": "2024-11-05",
        "endpoint": format!("{}/api/mcp", state.url.trim_end_matches('/')),
        "allowUnityWrite": cfg.allow_unity_write,
        "authRequired": auth_required,
        "toolCount": tools.len(),
    })))
}

async fn mcp_rpc_dispatch(state: &AppState, req: Value) -> Option<Value> {
    let has_id = req.as_object().is_some_and(|o| o.contains_key("id"));
    let id = req.get("id").cloned().unwrap_or(Value::Null);
    let method = req.get("method").and_then(|v| v.as_str()).unwrap_or("");
    let params_val = req.get("params").cloned().unwrap_or_else(|| json!({}));

    // Per JSON-RPC 2.0 & MCP Streamable HTTP spec, notifications (requests without `id`)
    // MUST NOT produce a JSON-RPC response body.
    if !has_id {
        return None;
    }

    let cfg = match state.db_blocking(|conn| Ok(load_agent_config(conn))).await {
        Ok(c) => c,
        Err(e) => {
            return Some(json!({
                "jsonrpc": "2.0",
                "id": id,
                "error": { "code": -32603, "message": format!("DB error: {}", e.message) }
            }));
        }
    };

    let resp = match method {
        "initialize" => json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": {
                "protocolVersion": "2024-11-05",
                "capabilities": {
                    "tools": { "listChanged": false }
                },
                "serverInfo": {
                    "name": "asset-vault-mcp",
                    "version": state.version
                },
                "instructions": "AssetVault VRChat/Unity Modding & BOOTH Asset Library MCP Server. Use read_item_readme, inspect_unity_avatar, audit_avatar_setup, inspect_unity_blendshapes, inspect_unity_materials, inspect_unity_physbones, inspect_unity_hierarchy, and capture_unity_viewport before any Unity write. All Unity write tools require expectedProjectPath (or configured mcp_allowed_project_path)."
            }
        }),
        "notifications/initialized" | "ping" => json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": {}
        }),
        "tools/list" => {
            let defs = agent_tool_definitions(cfg.allow_unity_write);
            let mcp_tools: Vec<Value> = defs
                .into_iter()
                .filter_map(|t| {
                    let f = t.get("function")?;
                    let name = f.get("name")?;
                    if matches!(name.as_str(), Some("ask_user" | "update_goal")) {
                        return None;
                    }
                    Some(json!({
                        "name": name,
                        "description": f.get("description").cloned().unwrap_or_else(|| json!("")),
                        "inputSchema": f.get("parameters").cloned().unwrap_or_else(|| json!({ "type": "object", "properties": {} }))
                    }))
                })
                .collect();
            json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": { "tools": mcp_tools }
            })
        }
        "tools/call" => {
            let name = params_val
                .get("name")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim();
            let args = params_val
                .get("arguments")
                .cloned()
                .unwrap_or_else(|| json!({}));
            if name.is_empty() {
                return Some(json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "error": { "code": -32602, "message": "Missing tool name" }
                }));
            }
            let (locale, allowed_project_setting) = state
                .db_blocking(|c| {
                    Ok((
                        resolve_agent_locale(c, None),
                        load_unprotected_setting(c, "mcp_allowed_project_path"),
                    ))
                })
                .await
                .unwrap_or(("zh-CN", None));

            let is_write = agent_modding_tools::is_unity_write_tool(name);
            let expected_project_path: Option<String> = args
                .get("expectedProjectPath")
                .or_else(|| args.get("projectPath"))
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string)
                .or(allowed_project_setting);

            if is_write && cfg.write_policy != UnityWritePolicy::Auto {
                let message = match cfg.write_policy {
                    UnityWritePolicy::Approve => {
                        "Unity write policy is set to 'approve', which requires the interactive streaming UI for user approval. Use the interactive UI or switch write policy to 'auto' to execute write tools via /api/mcp."
                    }
                    UnityWritePolicy::ReadOnly => {
                        "Unity write tools are disabled in 'readonly' policy mode. Switch write policy to 'auto' to execute write tools via /api/mcp."
                    }
                    UnityWritePolicy::Auto => unreachable!(),
                };
                return Some(json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "error": {
                        "code": -32004,
                        "message": message
                    }
                }));
            }

            if is_write {
                let Some(ref expected_pp) = expected_project_path else {
                    return Some(json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "error": {
                            "code": -32602,
                            "message": "Unity write tools via /api/mcp require expectedProjectPath (or settings.mcp_allowed_project_path)"
                        }
                    }));
                };

                // Apply the Time Machine pre-write auto-snapshot guard (fail-closed when enabled).
                if cfg.auto_snapshot {
                    let mut m = match connect_mcp(state).await {
                        Ok(m) => m,
                        Err(e) => {
                            return Some(json!({
                                "jsonrpc": "2.0",
                                "id": id,
                                "error": {
                                    "code": -32002,
                                    "message": format!("Auto-snapshot failed: cannot connect to Unity MCP ({})", e.message)
                                }
                            }));
                        }
                    };
                    let info = match m.editor_info().await {
                        Ok(i) if !i.project_path.trim().is_empty() => i,
                        Ok(_) => {
                            return Some(json!({
                                "jsonrpc": "2.0",
                                "id": id,
                                "error": {
                                    "code": -32002,
                                    "message": "Auto-snapshot failed: Unity reported an empty project path"
                                }
                            }));
                        }
                        Err(e) => {
                            return Some(json!({
                                "jsonrpc": "2.0",
                                "id": id,
                                "error": {
                                    "code": -32002,
                                    "message": format!("Auto-snapshot failed: could not query Unity editor_info ({})", e.message)
                                }
                            }));
                        }
                    };
                    let norm_actual = info.project_path.trim().replace('\\', "/").trim_end_matches('/').to_ascii_lowercase();
                    let norm_expected = expected_pp.trim().replace('\\', "/").trim_end_matches('/').to_ascii_lowercase();
                    if norm_actual != norm_expected {
                        return Some(json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "error": {
                                "code": -32003,
                                "message": "PROJECT_MISMATCH: active Unity project does not match expectedProjectPath"
                            }
                        }));
                    }
                    let ts_short = chrono::Local::now().format("%m-%d %H:%M").to_string();
                    let snap_name = format!("AI(MCP) 修改前 · {ts_short}");
                    let scene_dirty = super::chat_sync::probe_unity_scene_dirty(state, &info.project_path).await;
                    let snap_note = if scene_dirty {
                        format!("Auto snapshot before external MCP tool `{name}` (active Unity scene had unsaved changes)")
                    } else {
                        format!("Auto snapshot before external MCP tool `{name}`")
                    };
                    if let Err(e) = crate::routes::domain_b::timeline::create_ai_prewrite_snapshot(
                        state,
                        &info.project_path,
                        &snap_name,
                        &snap_note,
                    )
                    .await
                    {
                        return Some(json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "error": {
                                "code": -32002,
                                "message": format!("Auto-snapshot failed before Unity write: {e}")
                            }
                        }));
                    }
                }
            }

            let outcome = execute_agent_tool(
                state,
                &cfg,
                name,
                &args,
                expected_project_path.as_deref(),
                locale,
            )
            .await;
            let text_payload = serde_json::to_string_pretty(&outcome.result_json)
                .unwrap_or_else(|_| outcome.result_json.to_string());
            let mut content = vec![json!({
                "type": "text",
                "text": format!("{}\n\n{}", outcome.summary, text_payload)
            })];
            for vimg in &outcome.vision_images {
                if let Some(rest) = vimg.data_url.strip_prefix("data:") {
                    if let Some((mime, b64)) = rest.split_once(";base64,") {
                        content.push(json!({
                            "type": "image",
                            "data": b64,
                            "mimeType": mime
                        }));
                    }
                }
            }
            json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": {
                    "content": content,
                    "isError": !outcome.ok
                }
            })
        }
        other => json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": { "code": -32601, "message": format!("Method not found: {other}") }
        }),
    };
    Some(resp)
}

async fn mcp_rpc_dispatch_with_timeout(state: &AppState, req: Value) -> Option<Value> {
    let has_id = req.as_object().is_some_and(|o| o.contains_key("id"));
    let id = req.get("id").cloned().unwrap_or(Value::Null);
    match tokio::time::timeout(
        Duration::from_secs(MCP_REQUEST_TIMEOUT_SECS),
        mcp_rpc_dispatch(state, req),
    )
    .await
    {
        Ok(res) => res,
        Err(_) if has_id => Some(json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": { "code": -32000, "message": "MCP tool call timed out" }
        })),
        Err(_) => None,
    }
}

pub(super) async fn mcp_rpc_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    if let Err(unauth) = check_mcp_bearer_auth(&state, &headers).await {
        return unauth;
    }
    if let Some(arr) = body.as_array() {
        if arr.len() > MAX_MCP_BATCH_SIZE {
            let err = json!({
                "jsonrpc": "2.0",
                "id": Value::Null,
                "error": {
                    "code": -32600,
                    "message": format!("Batch size exceeds limit of {MAX_MCP_BATCH_SIZE}")
                }
            });
            return json_resp(StatusCode::BAD_REQUEST, err.to_string());
        }
        let mut out = Vec::new();
        for item in arr {
            if let Some(resp) = mcp_rpc_dispatch_with_timeout(&state, item.clone()).await {
                out.push(resp);
            }
        }
        if out.is_empty() {
            return empty_resp(StatusCode::ACCEPTED);
        }
        return json_resp(StatusCode::OK, Value::Array(out).to_string());
    }
    match mcp_rpc_dispatch_with_timeout(&state, body).await {
        Some(resp) => json_resp(StatusCode::OK, resp.to_string()),
        None => empty_resp(StatusCode::ACCEPTED),
    }
}
