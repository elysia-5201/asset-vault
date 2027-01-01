use crate::error::{ApiError, ApiResult};
use crate::state::AppState;
use av_core::error::AppError;
use av_core::pathnorm;
use av_db::repo::{get_setting, now_iso};
use axum::extract::{Path, Query, State};
use axum::http::HeaderMap;
use axum::routing::{get, post};
use axum::{Json, Router};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::{Path as FsPath, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};
use uuid::Uuid;

use super::common::{
    as_object, base_name, is_loopback_headers, sha256_bytes, unity_endpoint_plan, UnityMcpClient,
};

const UNITY_MCP_PACKAGE_ID: &str = "com.coplaydev.unity-mcp";
const UNITY_MCP_GITHUB_REPO: &str = "CoplayDev/unity-mcp";
const UNITY_MCP_PACKAGE_VERSION: &str = "10.0.0";
const UNITY_INSTALL_TTL_SECS: i64 = 10 * 60;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/api/unity/install/latest", get(get_latest))
        .route("/api/unity/install/preview", post(post_preview))
        .route("/api/unity/install/apply", post(post_apply))
        .route("/api/unity/install/probe", post(post_probe))
        .route("/api/unity/install/operations/{id}", get(get_operation))
        .route(
            "/api/unity/install/operations/{id}/rollback",
            post(post_rollback),
        )
        .route(
            "/api/unity/install/previews/{previewId}/cancel",
            post(post_cancel_preview),
        )
        .route("/api/unity/install/status", get(get_status))
}

fn assert_loopback(headers: &HeaderMap) -> Result<(), AppError> {
    if !is_loopback_headers(headers) {
        return Err(
            AppError::invalid("只允许本机回环访问")
                .with_details(json!({ "code": "UNITY_INSTALL_LOOPBACK_ONLY" })),
        );
    }
    Ok(())
}

fn require_uuid(raw: &str, label: &str) -> Result<String, AppError> {
    if Uuid::parse_str(raw).is_err() {
        return Err(
            AppError::invalid(format!("{label} 必须是 UUID"))
                .with_details(json!({ "code": "UNITY_INSTALL_INVALID_ID" })),
        );
    }
    Ok(raw.to_string())
}

fn normalize_mcp_version(raw: &str) -> Option<String> {
    let s = raw.trim().strip_prefix('v').unwrap_or(raw.trim());
    let parts: Vec<&str> = s.split('+').next()?.split('-').next()?.split('.').collect();
    if parts.len() != 3 || !parts.iter().all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit())) {
        return None;
    }
    Some(s.to_string())
}

fn build_package_url(version: &str) -> Result<String, AppError> {
    let norm = normalize_mcp_version(version).ok_or_else(|| {
        AppError::invalid(format!("无效的 MCP 版本号：{version}"))
            .with_details(json!({ "code": "UNITY_INSTALL_INVALID_VERSION" }))
    })?;
    Ok(format!(
        "https://github.com/{UNITY_MCP_GITHUB_REPO}.git?path=/MCPForUnity#v{norm}"
    ))
}

fn extract_tag_from_url(loc: &str) -> Option<String> {
    let marker = "/releases/tag/";
    let idx = loc.find(marker)?;
    let rest = &loc[idx + marker.len()..];
    let tag = rest.split(['?', '#', '/']).next()?.trim();
    if tag.is_empty() {
        None
    } else {
        Some(tag.to_string())
    }
}

fn latest_cache() -> &'static Mutex<Option<(Instant, Value)>> {
    static CACHE: OnceLock<Mutex<Option<(Instant, Value)>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(None))
}

async fn get_latest(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> ApiResult<Json<Value>> {
    assert_loopback(&headers)?;
    let refresh = matches!(
        q.get("refresh").map(|s| s.as_str()),
        Some("1") | Some("true")
    );
    if !refresh {
        if let Ok(guard) = latest_cache().lock() {
            if let Some((at, val)) = guard.as_ref() {
                if at.elapsed() < Duration::from_secs(10 * 60) {
                    return Ok(Json(val.clone()));
                }
            }
        }
    }

    let token = get_setting(&state.db, "update_token")?
        .filter(|s| !s.trim().is_empty())
        .or_else(|| get_setting(&state.db, "updateToken").ok().flatten())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    let checked_at = now_iso();
    let api_client = state.booth.client();
    let mut req = api_client
        .get(format!(
            "https://api.github.com/repos/{UNITY_MCP_GITHUB_REPO}/releases/latest"
        ))
        .timeout(Duration::from_secs(8))
        .header("accept", "application/vnd.github+json")
        .header("user-agent", "AssetVault-UnityMCP-Check");
    if let Some(tok) = &token {
        req = req.header("authorization", format!("Bearer {tok}"));
    }

    let mut api_status: u16 = 0;
    if let Ok(resp) = req.send().await {
        api_status = resp.status().as_u16();
        if resp.status().is_success() {
            if let Ok(data) = resp.json::<Value>().await {
                let tag_name = data
                    .get("tag_name")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .trim()
                    .to_string();
                if let Some(ver) = normalize_mcp_version(&tag_name) {
                    let notes = data
                        .get("body")
                        .and_then(|v| v.as_str())
                        .map(|s| s.chars().take(1200).collect::<String>());
                    let out = json!({
                        "repo": UNITY_MCP_GITHUB_REPO,
                        "bundledVersion": UNITY_MCP_PACKAGE_VERSION,
                        "latestVersion": ver,
                        "tagName": tag_name,
                        "publishedAt": data.get("published_at").cloned().unwrap_or(Value::Null),
                        "releaseUrl": data.get("html_url").and_then(|v| v.as_str()).map(|s| s.to_string()).unwrap_or_else(|| format!("https://github.com/{UNITY_MCP_GITHUB_REPO}/releases/tag/{tag_name}")),
                        "notes": notes,
                        "checkedAt": checked_at,
                        "source": "release",
                    });
                    if let Ok(mut guard) = latest_cache().lock() {
                        *guard = Some((Instant::now(), out.clone()));
                    }
                    return Ok(Json(out));
                }
            }
        }
    }

    // Fallback 1: GitHub web redirect (avoids api.github.com 60/hr rate limit)
    let web_client = state.booth.client();
    if let Ok(resp) = web_client
        .head(format!(
            "https://github.com/{UNITY_MCP_GITHUB_REPO}/releases/latest"
        ))
        .timeout(Duration::from_secs(8))
        .header("user-agent", "AssetVault-UnityMCP-Check")
        .send()
        .await
    {
        let loc = resp
            .headers()
            .get("location")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        if let Some(tag_name) = extract_tag_from_url(loc) {
            if let Some(ver) = normalize_mcp_version(&tag_name) {
                let out = json!({
                    "repo": UNITY_MCP_GITHUB_REPO,
                    "bundledVersion": UNITY_MCP_PACKAGE_VERSION,
                    "latestVersion": ver,
                    "tagName": tag_name,
                    "publishedAt": null,
                    "releaseUrl": format!("https://github.com/{UNITY_MCP_GITHUB_REPO}/releases/tag/{tag_name}"),
                    "notes": null,
                    "checkedAt": checked_at,
                    "source": "release",
                });
                if let Ok(mut guard) = latest_cache().lock() {
                    *guard = Some((Instant::now(), out.clone()));
                }
                return Ok(Json(out));
            }
        }
    }

    // Fallback 2: GitHub tags API
    let mut tags_req = api_client
        .get(format!(
            "https://api.github.com/repos/{UNITY_MCP_GITHUB_REPO}/tags?per_page=10"
        ))
        .timeout(Duration::from_secs(8))
        .header("accept", "application/vnd.github+json")
        .header("user-agent", "AssetVault-UnityMCP-Check");
    if let Some(tok) = &token {
        tags_req = tags_req.header("authorization", format!("Bearer {tok}"));
    }
    if let Ok(resp) = tags_req.send().await {
        if resp.status().is_success() {
            if let Ok(Value::Array(arr)) = resp.json::<Value>().await {
                for entry in arr {
                    let tag_name = entry
                        .get("name")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .trim();
                    if let Some(ver) = normalize_mcp_version(tag_name) {
                        let out = json!({
                            "repo": UNITY_MCP_GITHUB_REPO,
                            "bundledVersion": UNITY_MCP_PACKAGE_VERSION,
                            "latestVersion": ver,
                            "tagName": tag_name,
                            "publishedAt": null,
                            "releaseUrl": format!("https://github.com/{UNITY_MCP_GITHUB_REPO}/releases/tag/{tag_name}"),
                            "notes": null,
                            "checkedAt": checked_at,
                            "source": "tags",
                        });
                        if let Ok(mut guard) = latest_cache().lock() {
                            *guard = Some((Instant::now(), out.clone()));
                        }
                        return Ok(Json(out));
                    }
                }
            }
        }
    }

    Ok(Json(json!({
        "repo": UNITY_MCP_GITHUB_REPO,
        "bundledVersion": UNITY_MCP_PACKAGE_VERSION,
        "latestVersion": null,
        "tagName": null,
        "publishedAt": null,
        "releaseUrl": format!("https://github.com/{UNITY_MCP_GITHUB_REPO}/releases"),
        "notes": null,
        "checkedAt": checked_at,
        "source": "bundled",
        "warning": if api_status == 403 || api_status == 429 {
            "GitHub API 限流，已回退内置版本。可在设置中填写 GitHub token。"
        } else {
            "暂时无法获取最新版本，已回退内置版本。"
        }
    })))
}

struct CanonicalProject {
    path: String,
    path_norm: String,
    name: String,
    unity_version: String,
    manifest_path: PathBuf,
    project_version_path: PathBuf,
}

fn canonical_project(raw: &str) -> Result<CanonicalProject, AppError> {
    let p = FsPath::new(raw.trim());
    if raw.trim().is_empty() || !p.is_absolute() {
        return Err(
            AppError::new("INVALID_INPUT", format!("工程路径无效: {raw}"), 422)
                .with_details(json!({ "code": "UNITY_INSTALL_PROJECT_INVALID" })),
        );
    }
    let canon = std::fs::canonicalize(p).map_err(|_| {
        AppError::new("INVALID_INPUT", format!("工程目录不存在: {raw}"), 422)
            .with_details(json!({ "code": "UNITY_INSTALL_PROJECT_INVALID" }))
    })?;
    let manifest_path = canon.join("Packages").join("manifest.json");
    let project_version_path = canon.join("ProjectSettings").join("ProjectVersion.txt");
    if !manifest_path.is_file() {
        return Err(
            AppError::new("INVALID_INPUT", "缺少 Packages/manifest.json", 422)
                .with_details(json!({ "code": "UNITY_INSTALL_PROJECT_INVALID" })),
        );
    }
    let unity_version = std::fs::read_to_string(&project_version_path)
        .ok()
        .and_then(|txt| {
            txt.lines()
                .find_map(|l| l.strip_prefix("m_EditorVersion:").map(|v| v.trim().to_string()))
        })
        .unwrap_or_default();
    let path_str = canon.to_string_lossy().to_string();
    Ok(CanonicalProject {
        name: base_name(&path_str),
        path_norm: pathnorm::path_key(&path_str),
        path: path_str,
        unity_version,
        manifest_path,
        project_version_path,
    })
}

fn detect_package(manifest: &Value, target_url: &str) -> (Option<Value>, &'static str) {
    let val = manifest
        .get("dependencies")
        .and_then(|d| d.get(UNITY_MCP_PACKAGE_ID))
        .and_then(|v| v.as_str());
    let Some(v) = val else {
        return (None, "add");
    };
    let source = if v.contains(".git") || v.starts_with("git+") || v.starts_with("https://") {
        "git"
    } else if v.starts_with("file:") {
        "local"
    } else {
        "registry"
    };
    let ver = v
        .split('#')
        .nth(1)
        .and_then(normalize_mcp_version)
        .or_else(|| normalize_mcp_version(v));
    let current = json!({
        "value": v,
        "version": ver,
        "source": source,
    });
    let change = if v == target_url {
        "none"
    } else if v.contains("CoplayDev/unity-mcp") {
        "replace"
    } else {
        "conflict"
    };
    (Some(current), change)
}

fn preview_file(data_dir: &FsPath, id: &str) -> PathBuf {
    data_dir.join("unity-install").join("previews").join(format!("{id}.json"))
}

fn operation_file(data_dir: &FsPath, id: &str) -> PathBuf {
    data_dir.join("unity-install").join("operations").join(format!("{id}.json"))
}

fn probe_file(data_dir: &FsPath, path_norm: &str) -> PathBuf {
    let hash = sha256_bytes(path_norm.as_bytes());
    data_dir
        .join("unity-install")
        .join("probe")
        .join(format!("{}.json", &hash[..32]))
}

fn read_json_file(path: &FsPath) -> Option<Value> {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
}

fn write_json_atomic(path: &FsPath, val: &Value) -> Result<(), AppError> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension(format!("tmp-{}", Uuid::new_v4().simple()));
    std::fs::write(&tmp, serde_json::to_string_pretty(val).unwrap_or_default())?;
    std::fs::rename(&tmp, path)?;
    Ok(())
}

async fn post_preview(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    assert_loopback(&headers)?;
    let obj = as_object(&body, "projectPath 必填")?;
    let proj_raw = obj
        .get("projectPath")
        .and_then(|v| v.as_str())
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| {
            AppError::invalid("projectPath 必填")
                .with_details(json!({ "code": "UNITY_INSTALL_PROJECT_INVALID" }))
        })?;
    let target_version = obj
        .get("targetVersion")
        .and_then(|v| v.as_str())
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .unwrap_or(UNITY_MCP_PACKAGE_VERSION);
    let norm_ver = normalize_mcp_version(target_version).unwrap_or_else(|| UNITY_MCP_PACKAGE_VERSION.to_string());
    let target_url = build_package_url(&norm_ver)?;

    let project = canonical_project(proj_raw)?;
    let before_bytes = tokio::fs::read(&project.manifest_path).await?;
    let before_hash = sha256_bytes(&before_bytes);
    let before_text = String::from_utf8_lossy(&before_bytes);
    let stripped = before_text.strip_prefix('\u{feff}').unwrap_or(&before_text);
    let manifest: Value = serde_json::from_str(stripped).map_err(|_| {
        AppError::new("INVALID_INPUT", "manifest.json 不是有效 JSON", 422)
            .with_details(json!({ "code": "UNITY_INSTALL_MANIFEST_UNSAFE" }))
    })?;

    let (current, change) = detect_package(&manifest, &target_url);
    let preview_id = Uuid::new_v4().to_string();
    let expires_at = (chrono::Utc::now() + chrono::Duration::seconds(UNITY_INSTALL_TTL_SECS))
        .to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    let backup_dir = state
        .data_dir
        .join("unity-install")
        .join("backups")
        .join(&preview_id);
    let backup_files = vec![json!({
        "path": project.manifest_path.to_string_lossy(),
        "sha256": before_hash,
        "bytes": before_bytes.len(),
    })];
    let diff = if change == "none" {
        String::new()
    } else {
        format!("+ \"{UNITY_MCP_PACKAGE_ID}\": \"{target_url}\"")
    };
    let prereqs = json!([
        {
            "id": "unity_version",
            "status": if project.unity_version.is_empty() { "unknown" } else { "ok" },
            "detail": if project.unity_version.is_empty() { "未检测到 Unity 版本" } else { &project.unity_version }
        },
        { "id": "writable", "status": "ok", "detail": "manifest.json 可读写" }
    ]);
    let warnings: Vec<String> = if change == "conflict" {
        vec!["manifest.json 中已存在不同来源的 com.coplaydev.unity-mcp".to_string()]
    } else {
        Vec::new()
    };
    let mut preview = json!({
        "previewId": preview_id,
        "expiresAt": expires_at,
        "project": {
            "path": project.path,
            "pathNorm": project.path_norm,
            "name": project.name,
            "unityVersion": project.unity_version,
            "manifestPath": project.manifest_path.to_string_lossy(),
            "projectVersionPath": project.project_version_path.to_string_lossy(),
            "manifestHash": before_hash,
        },
        "package": {
            "id": UNITY_MCP_PACKAGE_ID,
            "targetVersion": norm_ver,
            "targetUrl": target_url,
            "current": current,
            "change": change,
        },
        "diff": diff,
        "backup": {
            "dir": backup_dir.to_string_lossy(),
            "files": backup_files,
        },
        "prerequisites": prereqs,
        "dependencyHints": [],
        "warnings": warnings,
    });
    let hash = sha256_bytes(preview.to_string().as_bytes());
    preview["previewHash"] = json!(hash);
    let mut stored = preview.clone();
    stored["used"] = json!(false);
    write_json_atomic(&preview_file(&state.data_dir, &preview_id), &stored)?;
    Ok(Json(preview))
}

async fn post_apply(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    assert_loopback(&headers)?;
    let obj = as_object(&body, "请求体必须是对象")?;
    if obj.contains_key("projectPath") || obj.contains_key("package") {
        return Err(ApiError(
            AppError::invalid("apply 不接受客户端 projectPath/package")
                .with_details(json!({ "code": "UNITY_INSTALL_CLIENT_PATH_FORBIDDEN" })),
        ));
    }
    if obj.get("confirm").and_then(|v| v.as_bool()) != Some(true) {
        return Err(ApiError(
            AppError::invalid("confirm 必须为 true")
                .with_details(json!({ "code": "UNITY_INSTALL_CONFIRM_REQUIRED" })),
        ));
    }
    let preview_id = require_uuid(
        obj.get("previewId")
            .and_then(|v| v.as_str())
            .unwrap_or(""),
        "previewId",
    )?;
    let confirm_replace = obj
        .get("confirmReplace")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);

    let p_path = preview_file(&state.data_dir, &preview_id);
    let mut preview = read_json_file(&p_path).ok_or_else(|| {
        AppError::not_found(format!("预览不存在: {preview_id}"))
            .with_details(json!({ "code": "UNITY_INSTALL_NOT_FOUND" }))
    })?;
    if preview.get("used").and_then(|v| v.as_bool()) == Some(true) {
        return Err(ApiError(
            AppError::conflict("该预览已被使用或已取消")
                .with_details(json!({ "code": "UNITY_INSTALL_PREVIEW_USED" })),
        ));
    }
    if let Some(exp_str) = preview.get("expiresAt").and_then(|v| v.as_str()) {
        if let Ok(exp_dt) = chrono::DateTime::parse_from_rfc3339(exp_str) {
            if chrono::Utc::now() > exp_dt.with_timezone(&chrono::Utc) {
                return Err(ApiError(
                    AppError::conflict("该预览已过期，请重新预览后再安装")
                        .with_details(json!({ "code": "UNITY_INSTALL_PREVIEW_EXPIRED" })),
                ));
            }
        }
    }
    let manifest_path_str = preview
        .pointer("/project/manifestPath")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let expected_hash = preview
        .pointer("/project/manifestHash")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let change = preview
        .pointer("/package/change")
        .and_then(|v| v.as_str())
        .unwrap_or("none")
        .to_string();
    let target_ver = preview
        .pointer("/package/targetVersion")
        .and_then(|v| v.as_str())
        .unwrap_or(UNITY_MCP_PACKAGE_VERSION)
        .to_string();
    let target_url = preview
        .pointer("/package/targetUrl")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let backup_dir_str = preview
        .pointer("/backup/dir")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let project_path = preview
        .pointer("/project/path")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let project_norm = preview
        .pointer("/project/pathNorm")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();

    if change == "none" {
        preview["used"] = json!(true);
        write_json_atomic(&p_path, &preview)?;
        let _ = super::unity_mcp_launcher::ensure_unity_editor_auto_start_offline(true).await;
        return Ok(Json(json!({
            "operationId": null,
            "status": "already_installed",
            "manifestHash": expected_hash,
            "backupDir": null,
            "warnings": [],
        })));
    }
    if (change == "replace" || change == "conflict") && !confirm_replace {
        return Err(ApiError(
            AppError::conflict("manifest.json 中已有旧版本或冲突项，需要 confirmReplace:true")
                .with_details(json!({ "code": "UNITY_INSTALL_REPLACE_CONFIRM_REQUIRED" })),
        ));
    }

    let manifest_path = FsPath::new(&manifest_path_str);
    let current_bytes = tokio::fs::read(manifest_path).await?;
    let current_hash = sha256_bytes(&current_bytes);
    if current_hash != expected_hash {
        return Err(ApiError(
            AppError::conflict("manifest.json 已发生变化，请重新预览")
                .with_details(json!({ "code": "UNITY_INSTALL_MANIFEST_CHANGED" })),
        ));
    }

    let backup_dir = FsPath::new(&backup_dir_str);
    tokio::fs::create_dir_all(backup_dir).await?;
    tokio::fs::write(backup_dir.join("manifest.json"), &current_bytes).await?;

    let text = String::from_utf8_lossy(&current_bytes);
    let stripped = text.strip_prefix('\u{feff}').unwrap_or(&text);
    let mut manifest: Value = serde_json::from_str(stripped)
        .map_err(|_| AppError::internal("manifest.json 解析失败"))?;
    if !manifest.get("dependencies").map(|d| d.is_object()).unwrap_or(false) {
        manifest["dependencies"] = json!({});
    }
    manifest["dependencies"][UNITY_MCP_PACKAGE_ID] = json!(target_url);
    let new_bytes = serde_json::to_vec_pretty(&manifest)
        .map_err(|e| AppError::internal(e.to_string()))?;
    let after_hash = sha256_bytes(&new_bytes);
    let tmp = manifest_path.with_extension("json.av-tmp");
    tokio::fs::write(&tmp, &new_bytes).await?;
    tokio::fs::rename(&tmp, manifest_path).await?;

    let op_id = Uuid::new_v4().to_string();
    let at = now_iso();
    let op = json!({
        "operationId": op_id,
        "projectPath": project_path,
        "projectPathNorm": project_norm,
        "packageId": UNITY_MCP_PACKAGE_ID,
        "targetVersion": target_ver,
        "targetUrl": target_url,
        "status": "config_applied",
        "createdAt": at,
        "updatedAt": at,
        "beforeHash": expected_hash,
        "afterHash": after_hash,
        "plannedAfterHash": after_hash,
        "backupDir": backup_dir_str,
        "steps": {
            "config": "applied",
            "upm": "pending",
            "compile": "unknown",
            "bridge": "unknown",
            "tool": "unknown",
            "server": "unknown",
        }
    });
    write_json_atomic(&operation_file(&state.data_dir, &op_id), &op)?;
    preview["used"] = json!(true);
    write_json_atomic(&p_path, &preview)?;
    let _ = super::unity_mcp_launcher::ensure_unity_editor_auto_start_offline(true).await;

    Ok(Json(json!({
        "operationId": op_id,
        "status": "config_applied",
        "manifestHash": after_hash,
        "backupDir": backup_dir_str,
        "warnings": [],
    })))
}

async fn post_probe(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    assert_loopback(&headers)?;
    let obj = as_object(&body, "需要 previewId 或 operationId")?;
    let preview_id = match obj.get("previewId").and_then(|v| v.as_str()) {
        Some(s) => Some(require_uuid(s, "previewId")?),
        None => None,
    };
    let op_id = match obj.get("operationId").and_then(|v| v.as_str()) {
        Some(s) => Some(require_uuid(s, "operationId")?),
        None => None,
    };
    if preview_id.is_none() && op_id.is_none() {
        return Err(ApiError(
            AppError::invalid("需要 previewId 或 operationId")
                .with_details(json!({ "code": "UNITY_INSTALL_INVALID_ID" })),
        ));
    }

    let project_path = if let Some(oid) = op_id {
        let op = read_json_file(&operation_file(&state.data_dir, &oid)).ok_or_else(|| {
            AppError::not_found(format!("操作不存在: {oid}"))
                .with_details(json!({ "code": "UNITY_INSTALL_NOT_FOUND" }))
        })?;
        op.get("projectPath")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string()
    } else if let Some(pid) = preview_id {
        let pv = read_json_file(&preview_file(&state.data_dir, &pid)).ok_or_else(|| {
            AppError::not_found(format!("预览不存在: {pid}"))
                .with_details(json!({ "code": "UNITY_INSTALL_PREVIEW_NOT_FOUND" }))
        })?;
        pv.pointer("/project/path")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string()
    } else {
        return Err(ApiError(
            AppError::invalid("需要 previewId 或 operationId")
                .with_details(json!({ "code": "UNITY_INSTALL_INVALID_ID" })),
        ));
    };

    let plan = unity_endpoint_plan(&state.db);
    let mut client = UnityMcpClient::new(plan.urls, 8000);
    let probe = if client.connect().await.is_err() {
        json!({
            "projectPath": project_path,
            "editor": null,
            "projectMatch": false,
            "compile": "unknown",
            "bridge": "unknown",
            "tool": "unknown",
            "server": "unreachable",
            "warnings": ["Unity MCP 不可达"],
        })
    } else {
        let tool = match client.list_tools().await {
            Ok(tools) => {
                let exec = tools.iter().find(|t| t.get("name").and_then(|v| v.as_str()) == Some("execute_code"));
                match exec.and_then(|t| t.pointer("/inputSchema/properties").and_then(|v| v.as_object())) {
                    Some(props) if props.contains_key("action") && props.contains_key("code") && props.contains_key("safety_checks") => "compatible",
                    _ => "incompatible",
                }
            }
            Err(_) => "unknown",
        };
        match client.editor_info().await {
            Err(_) => json!({
                "projectPath": project_path,
                "editor": null,
                "projectMatch": false,
                "compile": "unknown",
                "bridge": "editor_not_open",
                "tool": tool,
                "server": "connected",
                "warnings": ["Editor 未打开或不可达"],
            }),
            Ok(editor) => {
                let matched = pathnorm::path_key(&editor.project_path) == pathnorm::path_key(&project_path);
                if !matched {
                    json!({
                        "projectPath": project_path,
                        "editor": editor.to_json(),
                        "projectMatch": false,
                        "compile": "unknown",
                        "bridge": "project_mismatch",
                        "tool": tool,
                        "server": "connected",
                        "warnings": [format!("已打开 Editor 是另一个工程: {}", editor.project_path)],
                    })
                } else {
                    let compile = if editor.is_compiling {
                        "unknown"
                    } else {
                        match client.csharp("return EditorUtility.scriptCompilationFailed ? \"1\" : \"0\";").await {
                            Ok(v) if v.trim() == "1" => "errors",
                            Ok(v) if v.trim() == "0" => "ok",
                            _ => "unknown",
                        }
                    };
                    json!({
                        "projectPath": project_path,
                        "editor": editor.to_json(),
                        "projectMatch": true,
                        "compile": compile,
                        "bridge": "connected",
                        "tool": tool,
                        "server": "connected",
                        "warnings": if compile == "unknown" { vec!["未能取得编译状态"] } else { vec![] },
                    })
                }
            }
        }
    };

    let norm = pathnorm::path_key(&project_path);
    let _ = write_json_atomic(&probe_file(&state.data_dir, &norm), &probe);
    Ok(Json(probe))
}

async fn get_operation(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id_str): Path<String>,
) -> ApiResult<Json<Value>> {
    assert_loopback(&headers)?;
    let id = require_uuid(&id_str, "operationId")?;
    let op = read_json_file(&operation_file(&state.data_dir, &id)).ok_or_else(|| {
        AppError::not_found(format!("操作不存在: {id}"))
            .with_details(json!({ "code": "UNITY_INSTALL_NOT_FOUND" }))
    })?;
    Ok(Json(op))
}

async fn post_rollback(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id_str): Path<String>,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    assert_loopback(&headers)?;
    let id = require_uuid(&id_str, "operationId")?;
    if body.get("confirm").and_then(|v| v.as_bool()) != Some(true) {
        return Err(ApiError(
            AppError::invalid("rollback 需要 confirm:true")
                .with_details(json!({ "code": "UNITY_INSTALL_CONFIRM_REQUIRED" })),
        ));
    }
    let op_path = operation_file(&state.data_dir, &id);
    let mut op = read_json_file(&op_path).ok_or_else(|| {
        AppError::not_found(format!("操作不存在: {id}"))
            .with_details(json!({ "code": "UNITY_INSTALL_NOT_FOUND" }))
    })?;
    let project_path = op.get("projectPath").and_then(|v| v.as_str()).unwrap_or("");
    let backup_dir = op.get("backupDir").and_then(|v| v.as_str()).unwrap_or("");
    let backup_manifest = FsPath::new(backup_dir).join("manifest.json");
    if !backup_manifest.is_file() {
        return Err(ApiError(
            AppError::conflict("备份文件不存在，无法回滚")
                .with_details(json!({ "code": "UNITY_INSTALL_BACKUP_MISSING" })),
        ));
    }
    let bytes = tokio::fs::read(&backup_manifest).await?;
    let backup_sha = sha256_bytes(&bytes);
    if let Some(before_hash) = op.get("beforeHash").and_then(|v| v.as_str()).filter(|s| !s.is_empty()) {
        if !backup_sha.eq_ignore_ascii_case(before_hash) {
            return Err(ApiError(
                AppError::conflict("备份 manifest.json 校验失败，内容与记录的 beforeHash 不一致")
                    .with_details(json!({ "code": "UNITY_INSTALL_BACKUP_CORRUPT" })),
            ));
        }
    }
    let target = FsPath::new(project_path).join("Packages").join("manifest.json");
    if target.is_file() {
        let live_bytes = tokio::fs::read(&target).await?;
        let live_sha = sha256_bytes(&live_bytes);
        let allowed_hashes: Vec<&str> = [
            op.get("afterHash").and_then(|v| v.as_str()),
            op.get("plannedAfterHash").and_then(|v| v.as_str()),
            op.get("beforeHash").and_then(|v| v.as_str()),
        ]
        .into_iter()
        .flatten()
        .filter(|s| !s.is_empty())
        .collect();
        if !allowed_hashes.is_empty()
            && !allowed_hashes.iter().any(|h| h.eq_ignore_ascii_case(&live_sha))
        {
            return Err(ApiError(
                AppError::conflict("当前工程的 Packages/manifest.json 在安装后被其他操作修改过，已中止回滚以防覆盖你的改动")
                    .with_details(json!({ "code": "UNITY_INSTALL_MANIFEST_MODIFIED" })),
            ));
        }
    }
    let tmp = target.with_extension("json.av-rollback");
    tokio::fs::write(&tmp, &bytes).await?;
    tokio::fs::rename(&tmp, &target).await?;
    op["status"] = json!("rolled_back");
    op["updatedAt"] = json!(now_iso());
    write_json_atomic(&op_path, &op)?;
    Ok(Json(op))
}

async fn post_cancel_preview(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(preview_id_str): Path<String>,
) -> ApiResult<Json<Value>> {
    assert_loopback(&headers)?;
    let id = require_uuid(&preview_id_str, "previewId")?;
    let p_path = preview_file(&state.data_dir, &id);
    let mut pv = read_json_file(&p_path).ok_or_else(|| {
        AppError::not_found(format!("预览不存在: {id}"))
            .with_details(json!({ "code": "UNITY_INSTALL_NOT_FOUND" }))
    })?;
    pv["used"] = json!(true);
    pv["cancelled"] = json!(true);
    write_json_atomic(&p_path, &pv)?;
    Ok(Json(json!({ "cancelled": true, "previewId": id })))
}

async fn get_status(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> ApiResult<Json<Value>> {
    assert_loopback(&headers)?;
    let proj_raw = q
        .get("projectPath")
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            AppError::invalid("projectPath 必填")
                .with_details(json!({ "code": "UNITY_INSTALL_PROJECT_INVALID" }))
        })?;
    let target_ver = q
        .get("targetVersion")
        .and_then(|s| normalize_mcp_version(s))
        .unwrap_or_else(|| UNITY_MCP_PACKAGE_VERSION.to_string());
    let target_url = build_package_url(&target_ver)?;
    let project = canonical_project(proj_raw)?;
    let raw_bytes = tokio::fs::read(&project.manifest_path).await?;
    let text = String::from_utf8_lossy(&raw_bytes);
    let manifest: Value = serde_json::from_str(text.strip_prefix('\u{feff}').unwrap_or(&text))
        .unwrap_or(json!({}));
    let (current, change) = detect_package(&manifest, &target_url);
    let config = match change {
        "none" => "applied",
        "conflict" => "conflict",
        _ => "not_applied",
    };
    let lock_path = FsPath::new(&project.path).join("Packages").join("packages-lock.json");
    let upm = match read_json_file(&lock_path) {
        None => "unknown",
        Some(v) => {
            if v.pointer(&format!("/dependencies/{UNITY_MCP_PACKAGE_ID}")).is_some() {
                "resolved"
            } else {
                "pending"
            }
        }
    };
    let last_probe = read_json_file(&probe_file(&state.data_dir, &project.path_norm));
    let get_s = |k: &str| {
        last_probe
            .as_ref()
            .and_then(|p| p.get(k))
            .and_then(|v| v.as_str())
            .unwrap_or("unknown")
            .to_string()
    };
    Ok(Json(json!({
        "projectPath": project.path,
        "projectName": project.name,
        "unityVersion": project.unity_version,
        "packageId": UNITY_MCP_PACKAGE_ID,
        "targetVersion": target_ver,
        "currentVersion": current.as_ref().and_then(|c| c.get("version")).cloned().unwrap_or(Value::Null),
        "currentSource": current.as_ref().and_then(|c| c.get("source")).cloned().unwrap_or(Value::Null),
        "currentUrl": current.as_ref().and_then(|c| c.get("value")).cloned().unwrap_or(Value::Null),
        "config": config,
        "upm": upm,
        "compile": get_s("compile"),
        "bridge": get_s("bridge"),
        "tool": get_s("tool"),
        "server": get_s("server"),
        "warnings": last_probe.as_ref().and_then(|p| p.get("warnings")).cloned().unwrap_or(json!([])),
    })))
}
