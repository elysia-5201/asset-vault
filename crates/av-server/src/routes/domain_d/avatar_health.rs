use crate::error::{ApiError, ApiResult};
use crate::state::AppState;
use av_core::error::AppError;
use av_db::repo::now_iso;
use axum::extract::{Path, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Json, Router};
use regex::Regex;
use rusqlite::{params, OptionalExtension};
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};
use std::sync::atomic::Ordering;
use std::sync::LazyLock;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use uuid::Uuid;

use super::avatar_health_code::{
    avatar_health_csharp, build_poll_csharp, build_start_csharp,
};
use super::common::{
    base64_decode, base64_encode, base_name, norm_key, parse_pos_i64_str, parse_pos_i64_val,
    require_loopback_origin, unity_endpoint_plan, unity_project_guard, UnityMcpClient,
};

const AVATAR_METRICS: &[&str] = &[
    "triangles",
    "materialSlots",
    "materials",
    "textureBytes",
    "textures",
    "physBones",
    "bones",
    "skinnedMeshes",
    "basicMeshes",
    "animators",
    "particles",
    "physBoneColliders",
    "objects",
];

const GRADES: &[&str] = &["excellent", "good", "medium", "poor", "veryPoor"];

static SESSION_HEX_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[0-9a-f]{32}$").unwrap());
static GLOBAL_OBJ_ID_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^GlobalObjectId_V1-2-[0-9a-f]{32}-\d{1,20}-\d{1,20}$").unwrap());
static CRED_URL_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"([a-zA-Z][a-zA-Z0-9+.-]*://)([^/\s@]+)@").unwrap());

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn finding_meta(
    key: &str,
) -> Option<(&'static str, &'static str, Option<&'static str>, &'static str, &'static str)> {
    // (area, severity, sdkLimit, title, advice)
    Some(match key {
        "descriptor_missing" => ("rig", "warning", None, "未找到 Avatar Descriptor", "选择 Avatar 根物体或 Prefab，检查根物体上的 VRC Avatar Descriptor。"),
        "missing_scripts" => ("assets", "error", None, "组件脚本丢失", "定位后检查 Inspector 的 Missing Script，确认应补回的包或组件。"),
        "shader_missing" => ("assets", "error", None, "Shader 丢失", "核对材质使用的 Shader 和对应依赖包。"),
        "shader_unsupported" => ("assets", "warning", None, "Shader 在编辑器当前环境中不可用", "检查 Shader 的编译错误和目标平台支持。"),
        "texture_large" => ("assets", "info", None, "存在 4K 或更大的纹理", "可对照实际显示效果核对 Max Size 和平台压缩设置。"),
        "duplicate_material" => ("assets", "info", None, "发现配置相同的材质组", "核对引用和动画用途后，考虑共用材质。"),
        "empty_material" => ("assets", "warning", None, "渲染器有空材质槽", "检查对应子网格是否缺少材质。"),
        "mesh_missing" => ("assets", "warning", None, "渲染器未引用网格", "核对 Mesh Filter 或 Skinned Mesh Renderer 上的网格引用。"),
        "mesh_unreadable" => ("assets", "warning", None, "网格未启用 Read/Write", "在模型导入设置中核对 Read/Write，并查看 SDK 的上传前检查。"),
        "mesh_upload_read_write" => ("assets", "error", Some("upload"), "导入模型的网格未启用 Read/Write", "在模型导入设置中开启 Read/Write，应用设置后用 SDK Builder 复核。"),
        "bone_empty" => ("rig", "warning", None, "蒙皮骨骼引用为空", "检查换装后是否遗漏了骨骼绑定。"),
        "bone_outside" => ("rig", "warning", None, "蒙皮骨骼引用指向 Avatar 外部", "确认衣物使用自身 Avatar 的骨架，并在动作或试穿中检查变形。"),
        "bindpose_mismatch" => ("rig", "warning", None, "蒙皮骨骼数与绑定姿势数不一致", "复核衣物网格和绑定骨架，尤其是骨架合并后的变形。"),
        "playable_controller_missing" => ("animation", "warning", None, "自定义 Playable Layer 缺少控制器", "在 Avatar Descriptor 的 Playable Layers 栏检查对应层。"),
        "animator_parameter_conflict" => ("animation", "warning", None, "动画控制器中同名参数类型冲突", "核对 Avatar 的 Playable Layers 中同名参数的类型。"),
        "expression_type_conflict" => ("expressions", "warning", None, "表达式与动画参数类型不一致", "核对表达式参数表和相应 Animator Controller 的类型。"),
        "expression_parameter_duplicate" => ("expressions", "warning", None, "表达式参数表有重名", "确认同名条目是否可以合并或改名，并同步更新引用。"),
        "expression_budget" => ("expressions", "error", Some("upload"), "同步表达式参数超出 SDK 预算", "检查同步选项和参数位宽，优先处理无需同步的参数。"),
        "expression_parameter_count" => ("expressions", "error", Some("upload"), "自定义表达式参数总数超出上限", "清理未使用的自定义参数，再用 SDK Builder 核对合并后的参数数量。"),
        "expression_menu_missing" => ("expressions", "warning", None, "已启用自定义表达式，缺少菜单引用", "核对 Descriptor 的 Expressions 菜单设置。"),
        "expression_parameters_missing" => ("expressions", "warning", None, "已启用自定义表达式，缺少参数表", "核对 Descriptor 的 Expression Parameters 设置。"),
        "menu_cycle" => ("expressions", "warning", None, "表达式子菜单循环引用", "检查子菜单链接是否绕回上级。"),
        "menu_capacity" => ("expressions", "warning", Some("menu"), "表达式菜单页超出 SDK 控件上限", "把超出的控件移到另一个子菜单，或在构建后核对分页结果。"),
        "menu_duplicate" => ("expressions", "info", None, "同页菜单控件重名", "检查同名控件会不会让实际使用时难以区分。"),
        "menu_submenu_missing" => ("expressions", "warning", None, "表达式子菜单引用为空", "给对应的 Sub Menu 控件指定菜单资产。"),
        "ma_animator_missing" => ("modular", "warning", None, "MA Merge Animator 缺少控制器", "检查 Animator 字段和对应的安装组件。"),
        "ma_armature_missing" => ("modular", "warning", None, "MA Merge Armature 无法解析目标", "检查 Merge Target 是否指向 Avatar 骨架中的对应骨骼。"),
        "ma_armature_invalid" => ("modular", "warning", None, "MA 骨架合并目标位于不适用的层级", "核对目标是否位于 Avatar 自身的骨架上，再检查衣物变形。"),
        "ma_menu_missing" => ("modular", "info", None, "MA Menu Installer 暂无菜单来源", "检查 Menu to Install，或核对同物体上的 MA Menu Item、MA Menu Group。"),
        _ => return None,
    })
}

fn metric_thresholds(platform: &str, key: &str) -> Option<[i64; 4]> {
    match (platform, key) {
        ("pc", "triangles") => Some([32000, 70000, 70000, 70000]),
        ("pc", "materialSlots") => Some([4, 8, 16, 32]),
        ("pc", "physBones") => Some([4, 8, 16, 32]),
        ("pc", "bones") => Some([75, 150, 256, 400]),
        ("pc", "skinnedMeshes") => Some([1, 2, 8, 16]),
        ("pc", "basicMeshes") => Some([4, 8, 16, 24]),
        ("pc", "animators") => Some([1, 4, 16, 32]),
        ("pc", "particles") => Some([0, 4, 8, 16]),
        ("pc", "physBoneColliders") => Some([4, 8, 16, 32]),
        ("mobile", "triangles") => Some([7500, 10000, 15000, 20000]),
        ("mobile", "materialSlots") => Some([1, 1, 2, 4]),
        ("mobile", "physBones") => Some([0, 4, 6, 8]),
        ("mobile", "bones") => Some([75, 90, 150, 150]),
        ("mobile", "skinnedMeshes") => Some([1, 1, 2, 2]),
        ("mobile", "basicMeshes") => Some([1, 1, 2, 2]),
        ("mobile", "animators") => Some([1, 1, 1, 2]),
        ("mobile", "particles") => Some([0, 0, 0, 2]),
        ("mobile", "physBoneColliders") => Some([0, 4, 8, 16]),
        _ => None,
    }
}

fn metric_json(key: &str, value: i64, platform: &str) -> Value {
    let Some(thresholds) = metric_thresholds(platform, key) else {
        return json!({ "key": key, "value": value });
    };
    let rank = thresholds
        .iter()
        .position(|&lim| value <= lim)
        .map(|idx| GRADES[idx])
        .unwrap_or("veryPoor");
    let reference_limit = thresholds[3];
    let mobile_component =
        platform == "mobile" && (key == "physBones" || key == "physBoneColliders");
    let mut obj = Map::new();
    obj.insert("key".into(), json!(key));
    obj.insert("value".into(), json!(value));
    obj.insert("rank".into(), json!(rank));
    obj.insert("referenceLimit".into(), json!(reference_limit));
    if mobile_component {
        obj.insert("runtimeLimit".into(), json!(reference_limit));
    }
    Value::Object(obj)
}

fn invalid_report() -> AppError {
    AppError::upstream("Unity 返回了不完整或无法识别的诊断报告，请重新检查。")
}

fn decode_b64_utf8(raw: &str) -> Result<String, AppError> {
    if raw.len() > 6000 {
        return Err(invalid_report());
    }
    let bytes = base64_decode(raw).ok_or_else(invalid_report)?;
    String::from_utf8(bytes).map_err(|_| invalid_report())
}

fn parse_int(raw: &str, signed: bool) -> Result<i64, AppError> {
    let n: i64 = raw.parse().map_err(|_| invalid_report())?;
    if !signed && n < 0 {
        return Err(invalid_report());
    }
    if signed && n.unsigned_abs() > 2_147_483_648 {
        return Err(invalid_report());
    }
    Ok(n)
}

fn valid_asset_path(p: &str) -> bool {
    if !(p.starts_with("Assets/") || p.starts_with("Packages/")) {
        return false;
    }
    if p.bytes().any(|b| b < 0x20 || b == b'\\') {
        return false;
    }
    !p.split('/').any(|part| part.is_empty() || part == "." || part == "..")
}

fn redact_url_credentials(s: &str) -> String {
    CRED_URL_RE.replace_all(s, "$1***@").into_owned()
}

pub fn parse_avatar_health(raw: &str, platform: &str) -> Result<Value, AppError> {
    if raw.len() > 512 * 1024 {
        return Err(invalid_report());
    }
    let mut lines = raw.trim().lines();
    if lines.next() != Some("AV_HEALTH_1") {
        return Err(invalid_report());
    }

    let mut measures: HashMap<String, i64> = HashMap::new();
    let mut expression_usage: Map<String, Value> = Map::new();
    let mut counts: HashMap<String, i64> = HashMap::new();
    let mut examples: HashMap<String, Vec<Value>> = HashMap::new();
    let mut locators: Map<String, Value> = Map::new();
    let mut header: Option<Vec<&str>> = None;
    let mut build_target: Option<Value> = None;

    for line in lines {
        let row: Vec<&str> = line.split('|').collect();
        if row.is_empty() {
            continue;
        }
        match row[0] {
            "B" => {
                if build_target.is_some()
                    || row.len() != 3
                    || !SESSION_HEX_RE.is_match(row[1])
                    || !GLOBAL_OBJ_ID_RE.is_match(row[2])
                {
                    return Err(invalid_report());
                }
                build_target = Some(json!({ "session": row[1], "identity": row[2] }));
            }
            "M" => {
                if row.len() != 3 {
                    return Err(invalid_report());
                }
                let key = row[1];
                let val = parse_int(row[2], false)?;
                if key == "syncedExpressionBits" || key == "expressionParameterCount" {
                    if expression_usage.contains_key(key) {
                        return Err(invalid_report());
                    }
                    expression_usage.insert(key.to_string(), json!(val));
                } else {
                    if !AVATAR_METRICS.contains(&key) || measures.contains_key(key) {
                        return Err(invalid_report());
                    }
                    measures.insert(key.to_string(), val);
                }
            }
            "C" => {
                if row.len() != 3 || finding_meta(row[1]).is_none() || counts.contains_key(row[1]) {
                    return Err(invalid_report());
                }
                counts.insert(row[1].to_string(), parse_int(row[2], false)?);
            }
            "I" => {
                if row.len() != 6 || finding_meta(row[1]).is_none() {
                    return Err(invalid_report());
                }
                let list = examples.entry(row[1].to_string()).or_default();
                if list.len() >= 5 {
                    return Err(invalid_report());
                }
                let detail = decode_b64_utf8(row[2])?;
                let path = decode_b64_utf8(row[3])?;
                let asset_path = decode_b64_utf8(row[4])?;
                let instance_id = parse_int(row[5], true)?;
                let mut ex = Map::new();
                ex.insert("detail".into(), json!(detail));
                ex.insert("path".into(), json!(path));
                if instance_id != 0 || valid_asset_path(&asset_path) {
                    let loc_key = locators.len().to_string();
                    locators.insert(
                        loc_key.clone(),
                        json!({
                            "instanceId": instance_id,
                            "assetPath": asset_path,
                            "path": path,
                        }),
                    );
                    ex.insert("locator".into(), json!(loc_key));
                }
                list.push(Value::Object(ex));
            }
            "R" => {
                if header.is_some() || row.len() != 9 {
                    return Err(invalid_report());
                }
                header = Some(row);
            }
            _ => return Err(invalid_report()),
        }
    }

    let Some(h) = header else {
        return Err(invalid_report());
    };
    if measures.len() != AVATAR_METRICS.len()
        || examples.keys().any(|k| !counts.contains_key(k))
    {
        return Err(invalid_report());
    }

    let avatar_name = decode_b64_utf8(h[1])?;
    let project_path = decode_b64_utf8(h[2])?;
    let location = decode_b64_utf8(h[3])?;
    let root_id = parse_int(h[4], true)?;
    let has_descriptor = match h[5] {
        "0" => false,
        "1" => true,
        _ => return Err(invalid_report()),
    };
    let limited = match h[6] {
        "0" => false,
        "1" => true,
        _ => return Err(invalid_report()),
    };
    let editor_platform = h[7];
    if avatar_name.is_empty()
        || root_id == 0
        || project_path.is_empty()
        || project_path.bytes().any(|b| b < 0x20)
        || !matches!(editor_platform, "pc" | "mobile" | "other")
    {
        return Err(invalid_report());
    }

    let sdk_rank = if editor_platform == platform {
        let low = h[8].to_ascii_lowercase();
        GRADES.iter().find(|g| g.to_ascii_lowercase() == low).copied()
    } else {
        None
    };

    let mut ordered_findings: Vec<(usize, Value)> = counts
        .into_iter()
        .filter_map(|(k, count)| {
            let (area, severity, sdk_limit, title, advice) = finding_meta(&k)?;
            let sev_order = match severity {
                "error" => 0,
                "warning" => 1,
                _ => 2,
            };
            let mut f = Map::new();
            f.insert("key".into(), json!(k));
            f.insert("area".into(), json!(area));
            f.insert("severity".into(), json!(severity));
            if let Some(lim) = sdk_limit {
                f.insert("sdkLimit".into(), json!(lim));
            }
            f.insert("title".into(), json!(title));
            f.insert("advice".into(), json!(advice));
            f.insert("count".into(), json!(count));
            f.insert(
                "examples".into(),
                Value::Array(examples.remove(&k).unwrap_or_default()),
            );
            Some((sev_order, Value::Object(f)))
        })
        .collect();
    ordered_findings.sort_by_key(|(o, _)| *o);
    let findings_vec: Vec<Value> = ordered_findings.into_iter().map(|(_, v)| v).collect();

    let metrics_vec: Vec<Value> = AVATAR_METRICS
        .iter()
        .map(|k| metric_json(k, *measures.get(*k).unwrap_or(&0), platform))
        .collect();

    let report_id = Uuid::new_v4().to_string();
    let mut report = Map::new();
    report.insert("id".into(), json!(report_id));
    report.insert("checkedAt".into(), json!(now_iso()));
    report.insert("avatarName".into(), json!(avatar_name));
    report.insert("projectName".into(), json!(base_name(&project_path)));
    report.insert("location".into(), json!(location));
    report.insert("platform".into(), json!(platform));
    report.insert("editorPlatform".into(), json!(editor_platform));
    report.insert("hasDescriptor".into(), json!(has_descriptor));
    report.insert("limited".into(), json!(limited));
    report.insert("canBuildLocally".into(), json!(build_target.is_some()));
    if let Some(rank) = sdk_rank {
        report.insert("sdkRank".into(), json!(rank));
    }
    report.insert("metrics".into(), Value::Array(metrics_vec));
    if !expression_usage.is_empty() {
        report.insert("expressionUsage".into(), Value::Object(expression_usage));
    }
    report.insert("findings".into(), Value::Array(findings_vec));

    Ok(json!({
        "projectPath": project_path,
        "rootId": root_id,
        "locators": Value::Object(locators),
        "buildTarget": build_target,
        "report": Value::Object(report),
        "expiresAtMs": now_ms() + 20 * 60_000,
    }))
}

pub fn parse_build_state(raw: &str) -> Option<Value> {
    let mut parts = raw.trim().split('|');
    let state = parts.next()?;
    match state {
        "RUNNING" => Some(json!({ "status": "running" })),
        "DONE" => {
            let download_s = parts.next()?;
            let uncompressed_s = parts.next()?;
            if parts.next().is_some() {
                return None;
            }
            let download_bytes: i64 = download_s.parse().ok()?;
            let uncompressed_bytes: i64 = uncompressed_s.parse().ok()?;
            if download_bytes <= 0 || uncompressed_bytes < 0 {
                return None;
            }
            let mut obj = Map::new();
            obj.insert("status".into(), json!("succeeded"));
            obj.insert("downloadBytes".into(), json!(download_bytes));
            obj.insert("builtAt".into(), json!(now_iso()));
            if uncompressed_bytes > 0 {
                obj.insert("uncompressedBytes".into(), json!(uncompressed_bytes));
            }
            Some(Value::Object(obj))
        }
        "ERROR" => {
            let b64 = parts.next().unwrap_or("");
            let clipped = &b64[..b64.len().min(6500)];
            let decoded = base64_decode(clipped)
                .and_then(|b| String::from_utf8(b).ok())
                .map(|s| redact_url_credentials(&s).trim().to_string())
                .unwrap_or_default();
            let message = if decoded.is_empty() {
                "SDK 构建失败，请查看 Unity 的 Validations 和 Console。".to_string()
            } else {
                format!("SDK 构建失败：{decoded}")
            };
            Some(json!({ "status": "failed", "message": message }))
        }
        "PROJECT_MISMATCH" | "EDITOR_CHANGED" => Some(json!({
            "status": "failed",
            "message": "Unity 工程已切换或编辑器重新加载，请重新检查 Avatar。"
        })),
        "AVATAR_CHANGED" => Some(json!({
            "status": "failed",
            "message": "场景中的 Avatar 已变更，请重新检查后再构建。"
        })),
        "PLATFORM_CHANGED" => Some(json!({
            "status": "failed",
            "message": "Unity 构建目标已切换，请切回所选平台后重新检查。"
        })),
        "SDK_UNAVAILABLE" => Some(json!({
            "status": "failed",
            "message": "无法连接 VRChat SDK Builder，请在 Unity 打开 VRChat SDK → Show Control Panel。"
        })),
        "BUSY" => Some(json!({
            "status": "failed",
            "message": "Unity 或 SDK 正忙，请等当前操作结束后重试。"
        })),
        "NO_BUNDLE" => Some(json!({
            "status": "failed",
            "message": "SDK 未生成 Avatar 包，请查看 Unity Console。"
        })),
        _ => None,
    }
}

fn build_matches_probe(build_entry: &Value, probe: &Value) -> bool {
    let bt_b = build_entry.get("buildTarget");
    let bt_p = probe.get("buildTarget");
    match (bt_b, bt_p) {
        (Some(b), Some(p)) if !b.is_null() && !p.is_null() => {
            b.get("session") == p.get("session")
                && b.get("identity") == p.get("identity")
                && build_entry.get("platform") == probe.get("report").and_then(|r| r.get("platform"))
        }
        _ => false,
    }
}

fn build_for_probe(state: &AppState, probe: &Value) -> Option<Value> {
    let guard = state.avatar_health_build.lock().ok()?;
    let entry = guard.as_ref()?;
    if build_matches_probe(entry, probe) {
        entry.get("result").cloned()
    } else {
        None
    }
}

fn require_report(state: &AppState, report_id: Option<&str>) -> Result<Value, AppError> {
    let Some(id) = report_id else {
        return Err(AppError::not_found("诊断记录已过期，请重新检查 Avatar。"));
    };
    let map = state
        .avatar_health_reports
        .lock()
        .map_err(|_| AppError::internal("avatar_health_reports lock poisoned"))?;
    let Some(entry) = map.get(id) else {
        return Err(AppError::not_found("诊断记录已过期，请重新检查 Avatar。"));
    };
    let expires = entry
        .get("expiresAtMs")
        .and_then(|v| v.as_i64())
        .unwrap_or(0);
    if expires < now_ms() {
        return Err(AppError::not_found("诊断记录已过期，请重新检查 Avatar。"));
    }
    Ok(entry.clone())
}

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/api/unity/avatar-health", post(post_avatar_health))
        .route("/api/unity/avatar-health/build", post(post_avatar_health_build))
        .route(
            "/api/unity/avatar-health/build-status",
            post(post_avatar_health_build_status),
        )
        .route(
            "/api/unity/avatar-health/locate",
            post(post_avatar_health_locate),
        )
        .route("/api/items/{id}/register-avatar", post(post_register_avatar))
}

async fn post_avatar_health(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> ApiResult<Response> {
    require_loopback_origin(&headers, "请从本机 AssetVault 打开 Avatar 诊断。")?;
    let platform = body.get("platform").and_then(|v| v.as_str()).unwrap_or("");
    if platform != "pc" && platform != "mobile" {
        return Err(ApiError(AppError::invalid("请选择 PC 或移动端平台。")));
    }

    if let Ok(guard) = state.avatar_health_build.lock() {
        if let Some(b) = guard.as_ref() {
            let status = b
                .get("result")
                .and_then(|r| r.get("status"))
                .and_then(|v| v.as_str());
            if status == Some("running") {
                if b.get("platform").and_then(|v| v.as_str()) != Some(platform) {
                    return Err(ApiError(AppError::conflict(
                        "SDK 正在构建，请等待当前构建完成。",
                    )));
                }
                if let Some(mut report) = b.get("report").cloned() {
                    if let Some(obj) = report.as_object_mut() {
                        obj.insert("localBuild".into(), b.get("result").cloned().unwrap_or(json!({ "status": "running" })));
                    }
                    return Ok((
                        StatusCode::OK,
                        [(header::CACHE_CONTROL, "no-store")],
                        Json(report),
                    )
                        .into_response());
                }
            }
        }
    }

    if state
        .avatar_health_diagnosing
        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        .is_err()
    {
        return Err(ApiError(AppError::conflict(
            "Unity 正在诊断，请等当前检查完成。",
        )));
    }

    let diag_result: Result<Value, AppError> = async {
        let plan = unity_endpoint_plan(&state.db);
        let mut client = UnityMcpClient::new(plan.urls, 20_000);
        client.connect().await.map_err(|_| {
            AppError::upstream("连不上 Unity。请打开编辑器并确认 MCP for Unity 已连接。")
        })?;
        let raw = client
            .csharp(&avatar_health_csharp(platform))
            .await
            .map_err(|_| {
                AppError::upstream(
                    "Unity 无法执行诊断。请确认当前编辑器的 MCP for Unity 支持并启用了 Execute Code。",
                )
            })?;
        let trimmed = raw.trim();
        match trimmed {
            "AV_HEALTH_EMPTY" => {
                return Err(AppError::invalid(
                    "请在 Unity 的 Hierarchy 中选中 Avatar，或在 Project 中选中 Avatar Prefab。",
                ));
            }
            "AV_HEALTH_CHOOSE" => {
                return Err(AppError::invalid(
                    "场景中有多个 Avatar，请在 Unity 中选中要检查的对象。",
                ));
            }
            "AV_HEALTH_BUSY" => {
                return Err(AppError::conflict(
                    "请退出 Play Mode，并等 Unity 编译或导入完成后再诊断。",
                ));
            }
            "AV_HEALTH_TOO_LARGE" => {
                return Err(AppError::invalid(
                    "所选层级太大。请直接选中单个 Avatar 后重试。",
                ));
            }
            _ => {}
        }
        parse_avatar_health(trimmed, platform)
    }
    .await;

    state
        .avatar_health_diagnosing
        .store(false, Ordering::SeqCst);

    let probe = diag_result?;
    let report_id = probe
        .get("report")
        .and_then(|r| r.get("id"))
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_string();

    if let Ok(mut map) = state.avatar_health_reports.lock() {
        let cutoff = now_ms();
        map.retain(|_, v| {
            v.get("expiresAtMs")
                .and_then(|x| x.as_i64())
                .unwrap_or(0)
                >= cutoff
        });
        if map.len() >= 12 {
            if let Some(oldest_key) = map
                .iter()
                .min_by_key(|(_, v)| v.get("expiresAtMs").and_then(|x| x.as_i64()).unwrap_or(0))
                .map(|(k, _)| k.clone())
            {
                map.remove(&oldest_key);
            }
        }
        map.insert(report_id, probe.clone());
    }

    let mut report = probe.get("report").cloned().unwrap_or_else(|| json!({}));
    if let Some(local_build) = build_for_probe(&state, &probe) {
        if let Some(obj) = report.as_object_mut() {
            obj.insert("localBuild".into(), local_build);
        }
    }

    Ok((
        StatusCode::OK,
        [(header::CACHE_CONTROL, "no-store")],
        Json(report),
    )
        .into_response())
}

async fn post_avatar_health_build(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> ApiResult<Response> {
    require_loopback_origin(&headers, "请从本机 AssetVault 打开 Avatar 诊断。")?;
    let report_id = body.get("reportId").and_then(|v| v.as_str());
    let probe = require_report(&state, report_id)?;

    let Some(bt) = probe.get("buildTarget").filter(|v| !v.is_null()) else {
        return Err(ApiError(AppError::invalid(
            "请检查场景中的 Avatar，并将 Unity 构建目标切换到所选平台。",
        )));
    };
    let session = bt
        .get("session")
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_string();
    let identity = bt
        .get("identity")
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_string();
    let project_path = probe
        .get("projectPath")
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_string();
    let root_id = probe.get("rootId").and_then(|v| v.as_i64()).unwrap_or(0);
    let platform = probe
        .get("report")
        .and_then(|r| r.get("platform"))
        .and_then(|v| v.as_str())
        .unwrap_or("pc")
        .to_string();

    if state.avatar_health_diagnosing.load(Ordering::SeqCst) {
        return Err(ApiError(AppError::conflict(
            "Unity 正在诊断，请等当前检查完成。",
        )));
    }

    let build_id = Uuid::new_v4().to_string();
    {
        let mut guard = state
            .avatar_health_build
            .lock()
            .map_err(|_| AppError::internal("avatar_health_build lock poisoned"))?;
        if let Some(existing) = guard.as_ref() {
            let running = existing
                .get("result")
                .and_then(|r| r.get("status"))
                .and_then(|v| v.as_str())
                == Some("running");
            if running {
                if build_matches_probe(existing, &probe) {
                    let res = existing
                        .get("result")
                        .cloned()
                        .unwrap_or_else(|| json!({ "status": "running" }));
                    return Ok((
                        StatusCode::ACCEPTED,
                        [(header::CACHE_CONTROL, "no-store")],
                        Json(res),
                    )
                        .into_response());
                }
                return Err(ApiError(AppError::conflict("SDK 正在构建另一个 Avatar。")));
            }
        }
        *guard = Some(json!({
            "buildId": build_id,
            "platform": platform,
            "buildTarget": bt,
            "report": probe.get("report").cloned().unwrap_or(Value::Null),
            "result": { "status": "running" },
        }));
    }

    // Extend report TTL while build is running (30 min).
    if let Some(rid) = report_id {
        if let Ok(mut map) = state.avatar_health_reports.lock() {
            if let Some(entry) = map.get_mut(rid) {
                if let Some(obj) = entry.as_object_mut() {
                    obj.insert("expiresAtMs".into(), json!(now_ms() + 30 * 60_000));
                }
            }
        }
    }

    let state_bg = state.clone();
    let bid_bg = build_id.clone();
    tokio::spawn(async move {
        let final_result = run_local_avatar_build(
            &state_bg,
            &project_path,
            &session,
            &identity,
            root_id,
            &platform,
            &bid_bg,
        )
        .await;
        if let Ok(mut guard) = state_bg.avatar_health_build.lock() {
            if let Some(entry) = guard.as_mut() {
                if entry.get("buildId").and_then(|v| v.as_str()) == Some(&bid_bg) {
                    if let Some(obj) = entry.as_object_mut() {
                        obj.insert("result".into(), final_result);
                    }
                }
            }
        }
    });

    Ok((
        StatusCode::ACCEPTED,
        [(header::CACHE_CONTROL, "no-store")],
        Json(json!({ "status": "running" })),
    )
        .into_response())
}

async fn run_local_avatar_build(
    state: &AppState,
    project_path: &str,
    session: &str,
    identity: &str,
    root_id: i64,
    platform: &str,
    build_id: &str,
) -> Value {
    let plan = unity_endpoint_plan(&state.db);
    let mut client = UnityMcpClient::new(plan.urls, 20_000);
    let guard_cs = unity_project_guard(project_path);
    let start_cs = build_start_csharp(&guard_cs, session, identity, root_id, platform, build_id);

    if let Ok(raw) = client.csharp(&start_cs).await {
        if let Some(parsed) = parse_build_state(&raw) {
            if parsed.get("status").and_then(|v| v.as_str()) != Some("running") {
                return parsed;
            }
        }
    }

    let poll_cs = build_poll_csharp(&guard_cs, session, build_id);
    let started = Instant::now();
    let max_duration = Duration::from_secs(15 * 60);

    while started.elapsed() < max_duration {
        tokio::time::sleep(Duration::from_millis(1500)).await;
        let raw = client.csharp(&poll_cs).await.unwrap_or_default();
        if raw.trim() == "MISSING" && started.elapsed() > Duration::from_secs(15) {
            return json!({
                "status": "failed",
                "message": "Unity 未能启动 SDK 本地构建，请确认编辑器连接，并检查 Unity Console。"
            });
        }
        if let Some(parsed) = parse_build_state(&raw) {
            if parsed.get("status").and_then(|v| v.as_str()) != Some("running") {
                return parsed;
            }
        }
    }

    json!({
        "status": "failed",
        "message": "等待 SDK 构建结果超时，请在 Unity 确认当前构建是否仍在运行。"
    })
}

async fn post_avatar_health_build_status(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> ApiResult<Response> {
    require_loopback_origin(&headers, "请从本机 AssetVault 打开 Avatar 诊断。")?;
    let probe = require_report(&state, body.get("reportId").and_then(|v| v.as_str()))?;
    let Some(result) = build_for_probe(&state, &probe) else {
        return Err(ApiError(AppError::not_found("此 Avatar 暂无本地构建记录。")));
    };
    Ok((
        StatusCode::OK,
        [(header::CACHE_CONTROL, "no-store")],
        Json(result),
    )
        .into_response())
}

async fn post_avatar_health_locate(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    require_loopback_origin(&headers, "请从本机 AssetVault 打开 Avatar 诊断。")?;
    let report_id = body.get("reportId").and_then(|v| v.as_str());
    let locator_key = body.get("locator").and_then(|v| v.as_str());
    let (Some(report_id), Some(locator_key)) = (report_id, locator_key) else {
        return Err(ApiError(AppError::not_found(
            "诊断定位记录已过期，请重新检查。",
        )));
    };
    let probe = require_report(&state, Some(report_id))
        .map_err(|_| AppError::not_found("诊断定位记录已过期，请重新检查。"))?;
    let Some(target) = probe.get("locators").and_then(|m| m.get(locator_key)) else {
        return Err(ApiError(AppError::not_found(
            "诊断定位记录已过期，请重新检查。",
        )));
    };
    let project_path = probe
        .get("projectPath")
        .and_then(|v| v.as_str())
        .unwrap_or_default();
    let root_id = probe.get("rootId").and_then(|v| v.as_i64()).unwrap_or(0);
    let instance_id = target
        .get("instanceId")
        .and_then(|v| v.as_i64())
        .unwrap_or(0);
    let path_str = target.get("path").and_then(|v| v.as_str()).unwrap_or("");
    let asset_path = target
        .get("assetPath")
        .and_then(|v| v.as_str())
        .unwrap_or("");

    let encoded_path = base64_encode(path_str.as_bytes());
    let encoded_asset = base64_encode(asset_path.as_bytes());
    let guard_cs = unity_project_guard(project_path);
    let body_cs = if instance_id != 0 {
        format!(
            "var root = UnityEditor.EditorUtility.InstanceIDToObject({root_id}) as UnityEngine.GameObject;\n\
             var obj = UnityEditor.EditorUtility.InstanceIDToObject({instance_id}) as UnityEngine.GameObject;\n\
             if (root == null || obj == null || (root != obj && !obj.transform.IsChildOf(root.transform))) return \"NOT_FOUND\";\n\
             var path = root == obj ? root.name : root.name + \"/\" + UnityEditor.AnimationUtility.CalculateTransformPath(obj.transform, root.transform);\n\
             if (path != System.Text.Encoding.UTF8.GetString(System.Convert.FromBase64String(\"{encoded_path}\"))) return \"NOT_FOUND\";"
        )
    } else {
        format!(
            "var path = System.Text.Encoding.UTF8.GetString(System.Convert.FromBase64String(\"{encoded_asset}\"));\n\
             var obj = UnityEditor.AssetDatabase.LoadMainAssetAtPath(path);\n\
             if (obj == null) return \"NOT_FOUND\";"
        )
    };
    let code = format!(
        "{guard_cs}\n{body_cs}\nUnityEditor.Selection.activeObject = obj;\nUnityEditor.EditorGUIUtility.PingObject(obj);\nreturn \"OK\";"
    );

    let plan = unity_endpoint_plan(&state.db);
    let mut client = UnityMcpClient::new(plan.urls, 10_000);
    let res = client
        .csharp(&code)
        .await
        .map_err(|_| AppError::not_found("定位失败。请确认当前 Unity 工程与诊断报告匹配，或重新检查。"))?;
    if res.trim() != "OK" {
        return Err(ApiError(AppError::not_found(
            "定位失败。请确认当前 Unity 工程与诊断报告匹配，或重新检查。",
        )));
    }
    Ok(Json(json!({ "ok": true })))
}

fn find_avatar_by_alias(
    conn: &rusqlite::Connection,
    norm: &str,
) -> Result<Option<(i64, String)>, AppError> {
    if let Some(hit) = conn
        .query_row(
            "SELECT id, name FROM avatars WHERE name_norm = ?1 LIMIT 1",
            [norm],
            |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)),
        )
        .optional()
        .map_err(|e| AppError::internal(e.to_string()))?
    {
        return Ok(Some(hit));
    }
    conn.query_row(
        "SELECT a.id, a.name FROM avatar_aliases aa \
         JOIN avatars a ON a.id = aa.avatar_id WHERE aa.alias_norm = ?1 LIMIT 1",
        [norm],
        |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)),
    )
    .optional()
    .map_err(|e| AppError::internal(e.to_string()))
}

async fn post_register_avatar(
    State(state): State<AppState>,
    Path(id_str): Path<String>,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    let item_id = parse_pos_i64_str(&id_str, "item id")?;
    let obj = body
        .as_object()
        .ok_or_else(|| AppError::invalid("请求体必须是对象"))?;

    let has_name = obj.contains_key("name");
    let has_aliases = obj.contains_key("aliases");
    let has_existing = obj.contains_key("existingAvatarId");
    if has_existing && (has_name || has_aliases) {
        return Err(ApiError(AppError::invalid(
            "existingAvatarId 不得与 name/aliases 混传",
        )));
    }
    let allowed: &[&str] = if has_existing {
        &["existingAvatarId", "owned"]
    } else {
        &["name", "aliases", "owned"]
    };
    for key in obj.keys() {
        if !allowed.contains(&key.as_str()) {
            return Err(ApiError(AppError::invalid(format!("未知字段: {key}"))));
        }
    }
    let owned = obj
        .get("owned")
        .and_then(|v| v.as_bool())
        .ok_or_else(|| AppError::invalid("owned 必须是 boolean"))?;

    let mut conn = state.db.conn()?;
    let tx = conn
        .transaction()
        .map_err(|e| AppError::internal(e.to_string()))?;

    let item_source: Option<(String, Option<String>)> = tx
        .query_row(
            "SELECT source_site, source_item_id FROM items WHERE id = ?1",
            [item_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
        .map_err(|e| AppError::internal(e.to_string()))?;
    let Some((source_site, source_item_id)) = item_source else {
        return Err(ApiError(AppError::not_found(format!(
            "条目不存在: {item_id}"
        ))));
    };

    if has_existing {
        let existing_id = parse_pos_i64_val(obj.get("existingAvatarId"), "existingAvatarId")?;
        let exists: Option<i64> = tx
            .query_row(
                "SELECT id FROM avatars WHERE id = ?1",
                [existing_id],
                |r| r.get(0),
            )
            .optional()
            .map_err(|e| AppError::internal(e.to_string()))?;
        if exists.is_none() {
            return Err(ApiError(AppError::not_found(format!(
                "avatar 不存在: {existing_id}"
            ))));
        }
        if owned {
            tx.execute(
                "UPDATE avatars SET owned = 1, updated_at = ?1 WHERE id = ?2",
                params![now_iso(), existing_id],
            )
            .map_err(|e| AppError::internal(e.to_string()))?;
        }
        tx.execute(
            "INSERT INTO item_avatars(item_id, avatar_id, match, confidence, source) \
             VALUES (?1, ?2, 'manual', 1.0, 'manual') \
             ON CONFLICT(item_id, avatar_id) DO UPDATE SET match='manual', confidence=1.0, source='manual'",
            params![item_id, existing_id],
        )
        .map_err(|e| AppError::internal(e.to_string()))?;
        tx.commit().map_err(|e| AppError::internal(e.to_string()))?;
        return Ok(Json(json!({ "avatarId": existing_id, "created": false })));
    }

    let raw_name = obj
        .get("name")
        .and_then(|v| v.as_str())
        .ok_or_else(|| AppError::invalid("name 必填（或提供 existingAvatarId）"))?;
    let name = raw_name.trim().to_string();
    let name_norm = norm_key(&name);
    if name_norm.is_empty() {
        return Err(ApiError(AppError::invalid("name 归一化后为空")));
    }

    let mut aliases: Vec<(String, String)> = Vec::new();
    let mut seen_alias: HashSet<String> = HashSet::new();
    if let Some(arr) = obj.get("aliases") {
        let list = arr
            .as_array()
            .ok_or_else(|| AppError::invalid("aliases 必须是字符串数组"))?;
        for raw in list {
            let s = raw
                .as_str()
                .ok_or_else(|| AppError::invalid("aliases 必须是字符串数组"))?
                .trim();
            let norm = norm_key(s);
            if norm.is_empty() {
                return Err(ApiError(AppError::invalid("alias 归一化后为空")));
            }
            if seen_alias.insert(norm.clone()) {
                aliases.push((s.to_string(), norm));
            }
        }
    }

    if let Some((aid, aname)) = find_avatar_by_alias(&tx, &name_norm)? {
        return Err(ApiError(
            AppError::conflict(format!("已存在同名/同别名 avatar: {aname}")).with_details(json!({
                "code": "AVATAR_NAME_CONFLICT",
                "avatarId": aid,
                "avatarName": aname
            })),
        ));
    }
    for (_, anorm) in &aliases {
        if anorm == &name_norm {
            continue;
        }
        if let Some((aid, aname)) = find_avatar_by_alias(&tx, anorm)? {
            return Err(ApiError(
                AppError::conflict(format!("别名已被 {aname} 占用（待确认，不静默合并）"))
                    .with_details(json!({
                        "code": "AVATAR_ALIAS_CONFLICT",
                        "avatarId": aid,
                        "avatarName": aname
                    })),
            ));
        }
    }

    let booth_item_id = if source_site == "booth" {
        source_item_id.filter(|s| {
            (5..=9).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_digit())
        })
    } else {
        None
    };
    let at = now_iso();
    tx.execute(
        "INSERT INTO avatars(name, name_norm, kind, booth_item_id, owned, sort, created_at, updated_at) \
         VALUES (?1, ?2, 'avatar', ?3, ?4, 0, ?5, ?5)",
        params![name, name_norm, booth_item_id, if owned { 1 } else { 0 }, at],
    )
    .map_err(|e| AppError::internal(e.to_string()))?;
    let avatar_id = tx.last_insert_rowid();

    for (alias, anorm) in aliases {
        if anorm == name_norm {
            continue;
        }
        tx.execute(
            "INSERT OR IGNORE INTO avatar_aliases(avatar_id, alias, alias_norm, lang, source) VALUES (?1, ?2, ?3, NULL, 'user')",
            params![avatar_id, alias, anorm],
        )
        .map_err(|e| AppError::internal(e.to_string()))?;
    }
    crate::routes::domain_a::common::seed_catalog_aliases_for_avatar(
        &tx,
        avatar_id,
        &name,
        booth_item_id.as_deref(),
    );

    tx.execute(
        "INSERT INTO item_avatars(item_id, avatar_id, match, confidence, source) \
         VALUES (?1, ?2, 'manual', 1.0, 'manual') \
         ON CONFLICT(item_id, avatar_id) DO UPDATE SET match='manual', confidence=1.0, source='manual'",
        params![item_id, avatar_id],
    )
    .map_err(|e| AppError::internal(e.to_string()))?;

    tx.commit().map_err(|e| AppError::internal(e.to_string()))?;
    Ok(Json(json!({ "avatarId": avatar_id, "created": true })))
}
