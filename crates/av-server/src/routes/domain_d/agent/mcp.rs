use super::config::{load_agent_config, resolve_agent_locale};
use super::tools::{agent_tool_definitions, connect_mcp, execute_agent_tool};
use super::super::agent_modding_tools;
use crate::error::ApiResult;
use crate::state::AppState;
use axum::body::Body;
use axum::extract::State;
use axum::http::{header, StatusCode};
use axum::response::Response;
use axum::Json;
use serde_json::{json, Value};

// ---------- Standard MCP Server Endpoint (/api/mcp) ----------

pub(super) async fn mcp_info_handler(State(state): State<AppState>) -> ApiResult<Json<Value>> {
    let cfg = {
        let conn = state.db.conn()?;
        load_agent_config(&conn)
    };
    let tools = agent_tool_definitions(cfg.allow_unity_write);
    Ok(Json(json!({
        "name": "asset-vault-mcp",
        "version": state.version,
        "protocolVersion": "2024-11-05",
        "endpoint": format!("{}/api/mcp", state.url.trim_end_matches('/')),
        "allowUnityWrite": cfg.allow_unity_write,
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

    let cfg = match state.db.conn() {
        Ok(conn) => load_agent_config(&conn),
        Err(e) => {
            return Some(json!({
                "jsonrpc": "2.0",
                "id": id,
                "error": { "code": -32603, "message": format!("DB error: {e}") }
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
                "instructions": "AssetVault VRChat/Unity Modding & BOOTH Asset Library MCP Server. Use read_item_readme, inspect_unity_avatar, audit_avatar_setup, inspect_unity_blendshapes, inspect_unity_materials, inspect_unity_physbones, inspect_unity_hierarchy, and capture_unity_viewport before any Unity write."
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
                    Some(json!({
                        "name": f.get("name")?,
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
            let locale = state
                .db
                .conn()
                .ok()
                .map(|c| resolve_agent_locale(&c, None))
                .unwrap_or("zh-CN");
            // Apply the same Time Machine pre-write auto-snapshot guard for external MCP write calls.
            if cfg.allow_unity_write
                && cfg.auto_snapshot
                && agent_modding_tools::is_unity_write_tool(name)
            {
                if let Ok(mut m) = connect_mcp(state).await {
                    if let Ok(info) = m.editor_info().await {
                        if !info.project_path.trim().is_empty() {
                            let ts_short = chrono::Local::now().format("%m-%d %H:%M").to_string();
                            let snap_name = format!("AI(MCP) 修改前 · {ts_short}");
                            let snap_note = format!("Auto snapshot before external MCP tool `{name}`");
                            let _ = crate::routes::domain_b::timeline::create_ai_prewrite_snapshot(
                                state,
                                &info.project_path,
                                &snap_name,
                                &snap_note,
                            )
                            .await;
                        }
                    }
                }
            }
            let outcome = execute_agent_tool(state, &cfg, name, &args, None, locale).await;
            let text_payload = serde_json::to_string_pretty(&outcome.result_json)
                .unwrap_or_else(|_| outcome.result_json.to_string());
            let mut content = vec![json!({
                "type": "text",
                "text": format!("{}\n\n{}", outcome.summary, text_payload)
            })];
            if let Some(ref vurl) = outcome.vision_data_url {
                if let Some(b64) = vurl.strip_prefix("data:image/png;base64,") {
                    content.push(json!({
                        "type": "image",
                        "data": b64,
                        "mimeType": "image/png"
                    }));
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

pub(super) async fn mcp_rpc_handler(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> Response {
    if let Some(arr) = body.as_array() {
        let mut out = Vec::new();
        for item in arr {
            if let Some(resp) = mcp_rpc_dispatch(&state, item.clone()).await {
                out.push(resp);
            }
        }
        if out.is_empty() {
            return Response::builder()
                .status(StatusCode::ACCEPTED)
                .body(Body::empty())
                .unwrap();
        }
        return Response::builder()
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(Value::Array(out).to_string()))
            .unwrap();
    }
    match mcp_rpc_dispatch(&state, body).await {
        Some(resp) => Response::builder()
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(resp.to_string()))
            .unwrap(),
        None => Response::builder()
            .status(StatusCode::ACCEPTED)
            .body(Body::empty())
            .unwrap(),
    }
}
