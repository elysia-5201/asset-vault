use crate::error::{ApiError, ApiResult};
use crate::state::AppState;
use av_core::error::AppError;
use av_core::pathnorm;
use av_db::repo::now_iso;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path as FsPath;

use super::base64_decode_utf8;
use super::inventory::{
    check_unity_locations, list_all_inventory_files, locate_unity_guid, require_inventory_path,
};
use super::super::common::{
    as_object, base64_encode, base_name, is_guid32, is_valid_project_asset_path,
    match_avatar_by_text, parse_i64_loose, parse_pos_i64_str, parse_pos_i64_val, safe_json,
    safe_json_opt, unity_endpoint_plan, UnityMcpClient,
};

const ACTIVE_JOB_STATES_SQL: &str =
    "'queued','resolving','fetching','materializing','indexing','matching','releasing','releasing_done','paused'";

pub(super) async fn get_unity_packages(
    State(state): State<AppState>,
    Query(q): Query<HashMap<String, String>>,
) -> ApiResult<Json<Value>> {
    let item_id = parse_i64_loose(q.get("itemId").map(|s| s.as_str()), 0);
    if item_id <= 0 {
        return Err(ApiError(AppError::invalid("itemId 必填")));
    }
    let conn = state.db.conn()?;
    let proj_avatar = q
        .get("project")
        .filter(|s| !s.trim().is_empty())
        .and_then(|p| match_avatar_by_text(&conn, p));
    let proj_avatar_id = proj_avatar
        .as_ref()
        .and_then(|v| v.get("id").and_then(|x| x.as_i64()));

    let mut stmt = conn.prepare(
        "SELECT id, container, path, size FROM assets WHERE item_id = ?1 AND status = 'present' ORDER BY id",
    )?;
    let mut packages = Vec::new();
    for r in stmt
        .query_map([item_id], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, i64>(3)?,
            ))
        })?
        .flatten()
    {
        if r.1 == "unitypackage" {
            let av = match_avatar_by_text(&conn, &r.2);
            let matched = av
                .as_ref()
                .and_then(|v| v.get("id").and_then(|x| x.as_i64()))
                .map(|aid| Some(aid) == proj_avatar_id && proj_avatar_id.is_some())
                .unwrap_or(false);
            packages.push(json!({
                "key": format!("{}:", r.0),
                "label": base_name(&r.2),
                "assetId": r.0,
                "container": r.1,
                "sourcePath": r.2,
                "entryPath": null,
                "innerEntryPath": null,
                "size": r.3,
                "avatar": av,
                "matched": matched,
            }));
        } else if matches!(r.1.as_str(), "zip" | "7z" | "rar") {
            let mut e_stmt = conn.prepare(
                "SELECT entry_path, entry_size FROM archive_entries \
                 WHERE asset_id = ?1 AND is_dir = 0 AND LOWER(entry_path) LIKE '%.unitypackage' \
                 ORDER BY entry_path",
            )?;
            for (ep, esz) in e_stmt
                .query_map([r.0], |er| Ok((er.get::<_, String>(0)?, er.get::<_, i64>(1)?)))?
                .flatten()
            {
                let av = match_avatar_by_text(&conn, &ep);
                let matched = av
                    .as_ref()
                    .and_then(|v| v.get("id").and_then(|x| x.as_i64()))
                    .map(|aid| Some(aid) == proj_avatar_id && proj_avatar_id.is_some())
                    .unwrap_or(false);
                packages.push(json!({
                    "key": format!("{}:{ep}", r.0),
                    "label": format!("{} › {}", base_name(&r.2), base_name(&ep)),
                    "assetId": r.0,
                    "container": r.1,
                    "sourcePath": r.2,
                    "entryPath": ep,
                    "innerEntryPath": null,
                    "size": esz,
                    "avatar": av,
                    "matched": matched,
                }));
            }
        }
    }
    Ok(Json(json!({
        "itemId": item_id,
        "projectAvatar": proj_avatar,
        "scanErrors": 0,
        "packages": packages,
    })))
}

pub(super) async fn post_unity_import_deprecated() -> Response {
    (
        StatusCode::CONFLICT,
        Json(json!({
            "error": {
                "code": "UNITY_IMPORT_REQUIRES_PLAN",
                "message": "直接导入接口已弃用：它跳过计划快照、风险确认与作业验证。请改用 /api/import-plans（建计划 → confirm → execute），或从前端「头像工作台」导入。",
                "migration": {
                    "plan": "POST /api/import-plans {unitIds, projectPath}",
                    "confirm": "POST /api/import-plans/:id/confirm {riskAck:true}",
                    "execute": "POST /api/import-plans/:id/execute → 202 {jobId, planId}",
                    "workbench": "前端「头像工作台」：按单元勾选 → 看风险 → 确认 → 执行",
                }
            }
        })),
    )
        .into_response()
}

// ---------- workbench ----------

pub(super) async fn post_workbench_scan(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> ApiResult<Response> {
    let item_id = parse_i64_loose(None, 0).max(
        body.get("itemId")
            .and_then(|v| v.as_i64())
            .unwrap_or(0),
    );
    let conn = state.db.conn()?;
    if item_id <= 0
        || conn
            .query_row("SELECT 1 FROM items WHERE id = ?1", [item_id], |r| r.get::<_, i64>(0))
            .optional()?
            .is_none()
    {
        return Err(ApiError(AppError::invalid("itemId 无效或条目不存在")));
    }
    if let Some((jid, st)) = conn
        .query_row(
            &format!(
                "SELECT id, state FROM jobs WHERE kind='structure' AND item_id=?1 \
                 AND state IN ({ACTIVE_JOB_STATES_SQL}) ORDER BY id DESC LIMIT 1"
            ),
            [item_id],
            |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)),
        )
        .optional()?
    {
        return Ok((
            StatusCode::ACCEPTED,
            Json(json!({ "jobId": jid, "itemId": item_id, "state": st, "reused": true })),
        )
            .into_response());
    }
    let refresh = body.get("refresh").and_then(|v| v.as_bool()).unwrap_or(false);
    let payload = json!({ "itemId": item_id, "refresh": refresh });
    conn.execute(
        "INSERT INTO jobs(kind, item_id, payload, state, priority, created_at) \
         VALUES ('structure', ?1, ?2, 'queued', 20, ?3)",
        params![item_id, payload.to_string(), now_iso()],
    )?;
    let job_id = conn.last_insert_rowid();
    Ok((
        StatusCode::ACCEPTED,
        Json(json!({ "jobId": job_id, "itemId": item_id, "state": "queued" })),
    )
        .into_response())
}

pub(super) async fn post_workbench_scan_all(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> ApiResult<Response> {
    let only_missing = body
        .get("onlyMissing")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let conn = state.db.conn()?;
    if let Some(jid) = conn
        .query_row(
            &format!(
                "SELECT id FROM jobs WHERE kind='structure' AND item_id IS NULL \
                 AND json_extract(payload,'$.all')=1 AND state IN ({ACTIVE_JOB_STATES_SQL}) \
                 ORDER BY id DESC LIMIT 1"
            ),
            [],
            |r| r.get::<_, i64>(0),
        )
        .optional()?
    {
        return Ok((
            StatusCode::CONFLICT,
            Json(json!({ "error": { "code": "CONFLICT", "message": "已有批量结构分析作业在跑", "jobId": jid } })),
        )
            .into_response());
    }
    let payload = json!({ "all": true, "onlyMissing": only_missing });
    conn.execute(
        "INSERT INTO jobs(kind, item_id, payload, state, priority, created_at) \
         VALUES ('structure', NULL, ?1, 'queued', 15, ?2)",
        params![payload.to_string(), now_iso()],
    )?;
    let job_id = conn.last_insert_rowid();
    Ok((
        StatusCode::ACCEPTED,
        Json(json!({ "jobId": job_id, "onlyMissing": only_missing })),
    )
        .into_response())
}

pub(super) async fn get_workbench_avatars(
    State(state): State<AppState>,
    Query(q): Query<HashMap<String, String>>,
) -> ApiResult<Json<Value>> {
    let item_id = q
        .get("itemId")
        .and_then(|s| s.parse::<i64>().ok())
        .filter(|&n| n > 0);
    let conn = state.db.conn()?;

    let mut map: HashMap<i64, (String, HashSet<i64>, HashSet<i64>, HashSet<i64>, HashSet<i64>)> =
        HashMap::new();
    {
        let mut s = conn.prepare("SELECT id, name FROM avatars ORDER BY sort, id")?;
        for (id, name) in s
            .query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))?
            .flatten()
        {
            map.insert(id, (name, HashSet::new(), HashSet::new(), HashSet::new(), HashSet::new()));
        }
    }

    let sql = if item_id.is_some() {
        "SELECT id, avatar_json, policy FROM asset_units WHERE item_id = ?1 LIMIT 2000"
    } else {
        "SELECT id, avatar_json, policy FROM asset_units LIMIT 2000"
    };
    let mut s = conn.prepare(sql)?;
    let rows: Vec<(i64, Option<String>, String)> = if let Some(iid) = item_id {
        s.query_map([iid], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .filter_map(|x| x.ok())
            .collect()
    } else {
        s.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .filter_map(|x| x.ok())
            .collect()
    };
    for (uid, av_json, policy) in rows {
        let av_val = safe_json(av_json.as_deref());
        if let Some(arr) = av_val.as_array() {
            for a in arr {
                let Some(aid) = a.get("avatarId").and_then(|v| v.as_i64()).filter(|&n| n > 0) else {
                    continue;
                };
                let level = a.get("level").and_then(|v| v.as_str()).unwrap_or("unknown");
                let entry = map.entry(aid).or_insert_with(|| {
                    let name = conn
                        .query_row("SELECT name FROM avatars WHERE id=?1", [aid], |r| r.get::<_, String>(0))
                        .unwrap_or_else(|_| format!("#{aid}"));
                    (name, HashSet::new(), HashSet::new(), HashSet::new(), HashSet::new())
                });
                match level {
                    "confirmed" => {
                        entry.1.insert(uid);
                    }
                    "probable" => {
                        entry.2.insert(uid);
                    }
                    _ => {
                        entry.3.insert(uid);
                    }
                }
                if policy == "mixed_unitypackage" {
                    entry.4.insert(uid);
                }
            }
        }
    }

    let mut out: Vec<(i64, String, usize, usize, usize, usize)> = map
        .into_iter()
        .map(|(id, (name, c, p, u, m))| (id, name, c.len(), p.len(), u.len(), m.len()))
        .collect();
    out.sort_by(|a, b| (b.2 + b.3).cmp(&(a.2 + a.3)).then_with(|| a.1.cmp(&b.1)));
    let json_list: Vec<Value> = out
        .into_iter()
        .map(|(id, name, c, p, u, m)| {
            json!({
                "avatar": { "id": id, "name": name },
                "counts": { "confirmed": c, "probable": p, "unknown": u, "mixed": m }
            })
        })
        .collect();
    Ok(Json(Value::Array(json_list)))
}

pub(super) async fn get_workbench_units(
    State(state): State<AppState>,
    Query(q): Query<HashMap<String, String>>,
) -> ApiResult<Json<Value>> {
    let item_id = q.get("itemId").and_then(|s| s.parse::<i64>().ok()).filter(|&n| n > 0);
    let avatar_id = q.get("avatarId").and_then(|s| s.parse::<i64>().ok()).filter(|&n| n > 0);
    let policy = q.get("policy").map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
    let level = q.get("level").map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
    let item_status = q.get("itemStatus").map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
    let search_q = q.get("q").map(|s| s.trim().to_lowercase()).filter(|s| !s.is_empty());
    let limit = q
        .get("limit")
        .and_then(|s| s.parse::<i64>().ok())
        .unwrap_or(1000)
        .clamp(1, 2000);
    let offset = q
        .get("offset")
        .and_then(|s| s.parse::<i64>().ok())
        .unwrap_or(0)
        .max(0);

    let conn = state.db.conn()?;
    let mut clauses: Vec<String> = Vec::new();
    let mut params_v: Vec<rusqlite::types::Value> = Vec::new();
    if let Some(iid) = item_id {
        clauses.push("u.item_id = ?".to_string());
        params_v.push(rusqlite::types::Value::Integer(iid));
    }
    if let Some(pol) = policy {
        clauses.push("u.policy = ?".to_string());
        params_v.push(rusqlite::types::Value::Text(pol));
    }
    if let Some(ist) = item_status {
        clauses.push("i.status = ?".to_string());
        params_v.push(rusqlite::types::Value::Text(ist));
    }
    let where_sql = if clauses.is_empty() {
        String::new()
    } else {
        format!(" WHERE {}", clauses.join(" AND "))
    };
    params_v.push(rusqlite::types::Value::Integer(limit));
    params_v.push(rusqlite::types::Value::Integer(offset));

    let mut stmt = conn.prepare(&format!(
        "SELECT u.id, u.asset_id, u.item_id, u.rel_path, u.format, u.kind, u.name, u.size, \
                u.fingerprint, u.policy, u.importable, u.parse_state, u.parse_error, \
                u.avatar_json, u.evidence_json, u.updated_at, \
                i.title, i.status, i.cover_image_id, \
                (SELECT id FROM item_images im WHERE im.item_id = i.id ORDER BY im.position, im.id LIMIT 1), \
                a.path, a.kind, a.container, a.size, a.status \
         FROM asset_units u \
         JOIN assets a ON a.id = u.asset_id \
         LEFT JOIN items i ON i.id = u.item_id \
         {where_sql} ORDER BY u.id DESC LIMIT ? OFFSET ?"
    ))?;

    let mut out = Vec::new();
    let rows = stmt.query_map(rusqlite::params_from_iter(params_v.iter()), |r| {
        Ok((
            r.get::<_, i64>(0)?,
            r.get::<_, i64>(1)?,
            r.get::<_, Option<i64>>(2)?,
            r.get::<_, String>(3)?,
            r.get::<_, String>(4)?,
            r.get::<_, String>(5)?,
            r.get::<_, String>(6)?,
            r.get::<_, i64>(7)?,
            r.get::<_, Option<String>>(8)?,
            r.get::<_, String>(9)?,
            r.get::<_, i64>(10)?,
            r.get::<_, String>(11)?,
            r.get::<_, Option<String>>(12)?,
            r.get::<_, Option<String>>(13)?,
            r.get::<_, Option<String>>(14)?,
            r.get::<_, String>(15)?,
            r.get::<_, Option<String>>(16)?,
            r.get::<_, Option<String>>(17)?,
            r.get::<_, Option<i64>>(18)?,
            r.get::<_, Option<i64>>(19)?,
            r.get::<_, String>(20)?,
            r.get::<_, String>(21)?,
            r.get::<_, String>(22)?,
            r.get::<_, i64>(23)?,
            r.get::<_, String>(24)?,
        ))
    })?;
    for r in rows.flatten() {
        let avatars = safe_json_opt(&r.13);
        if let Some(aid) = avatar_id {
            let matched = avatars
                .as_array()
                .map(|arr| {
                    arr.iter().any(|a| {
                        a.get("avatarId").and_then(|v| v.as_i64()) == Some(aid)
                            && level
                                .as_deref()
                                .map(|lv| a.get("level").and_then(|v| v.as_str()) == Some(lv))
                                .unwrap_or(true)
                    })
                })
                .unwrap_or(false);
            if !matched {
                continue;
            }
        }
        if let Some(ref sq) = search_q {
            let hay = format!(
                "{} {} {}",
                r.6,
                r.3,
                r.16.as_deref().unwrap_or("")
            )
            .to_lowercase();
            if !hay.contains(sq.as_str()) {
                continue;
            }
        }
        let available = r.24 == "present";
        out.push(json!({
            "id": r.0,
            "assetId": r.1,
            "itemId": r.2,
            "relPath": r.3,
            "format": r.4,
            "kind": r.5,
            "name": r.6,
            "size": r.7,
            "fingerprint": r.8,
            "policy": r.9,
            "importable": r.10 != 0 && available,
            "mixed": r.9 == "mixed_unitypackage",
            "variantIds": [],
            "parseState": r.11,
            "parseError": r.12,
            "avatars": if avatars.is_array() { avatars } else { json!([]) },
            "evidence": safe_json_opt(&r.14),
            "item": r.2.map(|iid| json!({
                "id": iid,
                "title": r.16.unwrap_or_default(),
                "status": r.17,
            })),
            "coverImageId": r.18.or(r.19),
            "asset": {
                "id": r.1,
                "path": r.20,
                "kind": r.21,
                "container": r.22,
                "size": r.23,
                "status": r.24,
            },
            "available": available,
            "updatedAt": r.15,
        }));
    }
    Ok(Json(Value::Array(out)))
}

// ---------- import plans & runs ----------

fn get_plan_view(conn: &Connection, plan_id: i64) -> Option<Value> {
    let plan = conn
        .query_row(
            "SELECT p.id, p.item_id, p.project_path, p.policy, p.status, p.user_confirmed, \
                    p.precheck_json, p.risk_json, p.risk_state, p.created_at, p.version, i.title \
             FROM import_plans p LEFT JOIN items i ON i.id = p.item_id WHERE p.id = ?1",
            [plan_id],
            |r| {
                Ok((
                    json!({
                        "id": r.get::<_, i64>(0)?,
                        "item_id": r.get::<_, i64>(1)?,
                        "project_path": r.get::<_, String>(2)?,
                        "policy": r.get::<_, Option<String>>(3)?,
                        "status": r.get::<_, String>(4)?,
                        "user_confirmed": r.get::<_, i64>(5)?,
                        "precheck_json": r.get::<_, Option<String>>(6)?,
                        "risk_json": r.get::<_, Option<String>>(7)?,
                        "risk_state": r.get::<_, Option<String>>(8)?,
                        "created_at": r.get::<_, String>(9)?,
                        "version": r.get::<_, i64>(10)?,
                        "item_title": r.get::<_, Option<String>>(11)?,
                    }),
                    r.get::<_, Option<String>>(6)?,
                    r.get::<_, Option<String>>(7)?,
                    r.get::<_, Option<String>>(8)?,
                    r.get::<_, Option<String>>(11)?,
                ))
            },
        )
        .optional()
        .ok()??;

    let items: Vec<Value> = conn
        .prepare(
            "SELECT pi.id, pi.plan_id, pi.unit_id, pi.asset_id, pi.path, pi.policy, pi.fingerprint, \
                    pi.status, pi.error, au.rel_path, au.kind, au.name, au.parse_state, \
                    au.avatar_json, au.evidence_json, a.path, a.kind, a.container \
             FROM import_plan_items pi JOIN asset_units au ON au.id = pi.unit_id \
             JOIN assets a ON a.id = pi.asset_id WHERE pi.plan_id = ?1 ORDER BY pi.id",
        )
        .ok()
        .and_then(|mut s| {
            s.query_map([plan_id], |r| {
                Ok(json!({
                    "id": r.get::<_, i64>(0)?,
                    "plan_id": r.get::<_, i64>(1)?,
                    "unit_id": r.get::<_, i64>(2)?,
                    "asset_id": r.get::<_, i64>(3)?,
                    "path": r.get::<_, String>(4)?,
                    "policy": r.get::<_, Option<String>>(5)?,
                    "fingerprint": r.get::<_, Option<String>>(6)?,
                    "status": r.get::<_, String>(7)?,
                    "error": r.get::<_, Option<String>>(8)?,
                    "rel_path": r.get::<_, String>(9)?,
                    "unit_kind": r.get::<_, String>(10)?,
                    "unit_name": r.get::<_, String>(11)?,
                    "parse_state": r.get::<_, String>(12)?,
                    "avatar_json": r.get::<_, Option<String>>(13)?,
                    "evidence_json": r.get::<_, Option<String>>(14)?,
                    "asset_path": r.get::<_, String>(15)?,
                    "asset_kind": r.get::<_, String>(16)?,
                    "asset_container": r.get::<_, String>(17)?,
                }))
            })
            .ok()
            .map(|it| it.filter_map(|x| x.ok()).collect())
        })
        .unwrap_or_default();

    let latest_run = conn
        .query_row(
            "SELECT id, status, started_at, finished_at, summary_json, console_errors \
             FROM import_runs WHERE plan_id = ?1 ORDER BY id DESC LIMIT 1",
            [plan_id],
            |r| {
                let sum_raw: Option<String> = r.get(4)?;
                let ce_raw: Option<String> = r.get(5)?;
                Ok(json!({
                    "id": r.get::<_, i64>(0)?,
                    "status": r.get::<_, String>(1)?,
                    "started_at": r.get::<_, String>(2)?,
                    "finished_at": r.get::<_, Option<String>>(3)?,
                    "summary": safe_json_opt(&sum_raw),
                    "console_errors": safe_json_opt(&ce_raw),
                }))
            },
        )
        .optional()
        .ok()
        .flatten();

    let job_id: Option<i64> = conn
        .query_row(
            &format!(
                "SELECT id FROM jobs WHERE kind='import' AND json_extract(payload,'$.planId')=?1 \
                 AND state IN ({ACTIVE_JOB_STATES_SQL}) ORDER BY id DESC LIMIT 1"
            ),
            [plan_id],
            |r| r.get(0),
        )
        .optional()
        .ok()
        .flatten();

    let run_id = latest_run
        .as_ref()
        .and_then(|lr| lr.get("id").and_then(|v| v.as_i64()));

    Some(json!({
        "plan": plan.0,
        "items": items,
        "precheck": safe_json_opt(&plan.1),
        "jobId": job_id,
        "itemTitle": plan.4,
        "run_id": run_id,
        "latestRun": latest_run,
        "lastError": null,
        "risks": safe_json_opt(&plan.2),
        "risk_state": plan.3,
    }))
}

pub(super) async fn list_import_plans(
    State(state): State<AppState>,
    Query(q): Query<HashMap<String, String>>,
) -> ApiResult<Json<Value>> {
    let limit = q
        .get("limit")
        .and_then(|s| s.parse::<i64>().ok())
        .unwrap_or(50)
        .clamp(1, 100);
    let item_id = q
        .get("itemId")
        .and_then(|s| s.parse::<i64>().ok())
        .filter(|&n| n > 0);
    let conn = state.db.conn()?;
    let ids: Vec<i64> = if let Some(iid) = item_id {
        let mut s = conn.prepare(
            "SELECT id FROM import_plans WHERE item_id = ?1 \
             AND status IN ('planned','ready','needs_confirmation','executing','executed','failed','blocked') \
             ORDER BY id DESC LIMIT ?2",
        )?;
        let out = s
            .query_map(params![iid, limit], |r| r.get(0))?
            .filter_map(|x| x.ok())
            .collect();
        out
    } else {
        let mut s = conn.prepare(
            "SELECT id FROM import_plans \
             WHERE status IN ('planned','ready','needs_confirmation','executing','executed','failed','blocked') \
             ORDER BY id DESC LIMIT ?1",
        )?;
        let out = s
            .query_map([limit], |r| r.get(0))?
            .filter_map(|x| x.ok())
            .collect();
        out
    };
    let plans: Vec<Value> = ids
        .iter()
        .filter_map(|&id| get_plan_view(&conn, id))
        .collect();
    Ok(Json(json!({ "total": plans.len(), "plans": plans })))
}

pub(super) async fn create_import_plans(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> ApiResult<Response> {
    let obj = as_object(&body, "请求体必须是对象")?;
    let project_path = require_inventory_path(obj.get("projectPath").and_then(|v| v.as_str()))?;
    let raw_units = obj
        .get("unitIds")
        .and_then(|v| v.as_array())
        .ok_or_else(|| AppError::invalid("unitIds 必填"))?;
    let unit_ids: Vec<i64> = raw_units
        .iter()
        .filter_map(|v| v.as_i64())
        .filter(|&n| n > 0)
        .collect();
    if unit_ids.is_empty() {
        return Err(ApiError(AppError::invalid("请至少选择一个单元")));
    }

    let mut conn = state.db.conn()?;
    let tx = conn.transaction()?;
    let ph = unit_ids.iter().map(|_| "?").collect::<Vec<_>>().join(",");
    let pv: Vec<rusqlite::types::Value> = unit_ids
        .iter()
        .map(|&id| rusqlite::types::Value::Integer(id))
        .collect();
    let mut by_item: BTreeMap<i64, Vec<(i64, i64, String, String, Option<String>)>> = BTreeMap::new();
    {
        let mut s = tx.prepare(&format!(
            "SELECT u.id, u.asset_id, u.item_id, a.path, u.policy, u.fingerprint \
             FROM asset_units u JOIN assets a ON a.id = u.asset_id WHERE u.id IN ({ph})"
        ))?;
        for r in s
            .query_map(rusqlite::params_from_iter(pv.iter()), |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, i64>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, String>(4)?,
                    r.get::<_, Option<String>>(5)?,
                ))
            })?
            .flatten()
        {
            by_item.entry(r.2).or_default().push((r.0, r.1, r.3, r.4, r.5));
        }
    }
    if by_item.is_empty() {
        return Err(ApiError(AppError::invalid("所选单元不存在")));
    }
    let root_folder = obj.get("rootFolderName").and_then(|v| v.as_str());
    let mut created_ids = Vec::new();
    for (item_id, units) in by_item {
        let precheck = json!({
            "projectPath": project_path,
            "rootFolderName": root_folder,
            "unitCount": units.len(),
        });
        tx.execute(
            "INSERT INTO import_plans(item_id, project_path, status, user_confirmed, precheck_json, risk_state, created_at, version) \
             VALUES (?1, ?2, 'needs_confirmation', 0, ?3, 'unknown', ?4, 1)",
            params![item_id, project_path, precheck.to_string(), now_iso()],
        )?;
        let plan_id = tx.last_insert_rowid();
        for (uid, aid, path, pol, fp) in units {
            tx.execute(
                "INSERT INTO import_plan_items(plan_id, unit_id, asset_id, path, policy, fingerprint, status) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'pending')",
                params![plan_id, uid, aid, path, pol, fp],
            )?;
        }
        created_ids.push((item_id, plan_id));
    }
    if let Some(loadout_id) = body
        .pointer("/outfit/loadoutId")
        .and_then(|v| v.as_i64())
        .filter(|&n| n > 0)
    {
        let lv: i64 = tx
            .query_row(
                "SELECT version FROM loadouts WHERE id = ?1",
                [loadout_id],
                |r| r.get(0),
            )
            .optional()?
            .unwrap_or(1);
        let av = body
            .pointer("/outfit/avatarVersion")
            .and_then(|v| v.as_str());
        let at = now_iso();
        for (_, plan_id) in &created_ids {
            let _ = tx.execute(
                "INSERT OR IGNORE INTO loadout_import_plans(loadout_id, plan_id, loadout_version, avatar_version, created_at) \
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![loadout_id, plan_id, lv, av, at],
            );
        }
    }
    tx.commit()?;

    if created_ids.len() == 1 {
        let view = get_plan_view(&conn, created_ids[0].1).unwrap_or(Value::Null);
        Ok((StatusCode::CREATED, Json(view)).into_response())
    } else {
        let plans: Vec<Value> = created_ids
            .into_iter()
            .filter_map(|(iid, pid)| {
                let mut v = get_plan_view(&conn, pid)?;
                v["itemId"] = json!(iid);
                Some(v)
            })
            .collect();
        Ok((StatusCode::CREATED, Json(json!({ "plans": plans }))).into_response())
    }
}

pub(super) async fn get_import_plan(
    State(state): State<AppState>,
    Path(id_str): Path<String>,
) -> ApiResult<Json<Value>> {
    let plan_id = parse_pos_i64_str(&id_str, "id")?;
    let conn = state.db.conn()?;
    get_plan_view(&conn, plan_id)
        .map(Json)
        .ok_or_else(|| ApiError(AppError::not_found("计划不存在")))
}

pub(super) async fn confirm_import_plan(
    State(state): State<AppState>,
    Path(id_str): Path<String>,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    let plan_id = parse_pos_i64_str(&id_str, "id")?;
    let risk_ack = body.get("riskAck").and_then(|v| v.as_bool()).unwrap_or(false);
    let conn = state.db.conn()?;
    let row = conn
        .query_row(
            "SELECT status, user_confirmed, risk_state FROM import_plans WHERE id = ?1",
            [plan_id],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, Option<String>>(2)?,
                ))
            },
        )
        .optional()?
        .ok_or_else(|| AppError::not_found("计划不存在"))?;
    if row.0 == "blocked" || row.2.as_deref() == Some("blocked") {
        return Err(ApiError(AppError::new(
            "RISK_BLOCKED",
            "计划被风险规则阻断，不能确认执行",
            409,
        )));
    }
    if row.1 == 1 || !matches!(row.0.as_str(), "ready" | "needs_confirmation") {
        return Err(ApiError(AppError::new(
            "PLAN_NOT_CONFIRMABLE",
            "计划已确认、已开始或已结束，不能再次确认",
            409,
        )));
    }
    if matches!(row.2.as_deref(), Some("warning") | Some("unknown")) && !risk_ack {
        return Err(ApiError(AppError::new(
            "RISK_REQUIRES_ACK",
            "该计划存在待确认风险，需要 riskAck:true",
            409,
        )));
    }
    conn.execute(
        "UPDATE import_plans SET status = 'ready', user_confirmed = 1, version = version + 1 WHERE id = ?1",
        [plan_id],
    )?;
    get_plan_view(&conn, plan_id)
        .map(Json)
        .ok_or_else(|| ApiError(AppError::not_found("计划不存在")))
}

pub(super) async fn execute_import_plan(
    State(state): State<AppState>,
    Path(id_str): Path<String>,
) -> ApiResult<Response> {
    let plan_id = parse_pos_i64_str(&id_str, "id")?;
    let conn = state.db.conn()?;
    let plan = conn
        .query_row(
            "SELECT item_id, status, user_confirmed FROM import_plans WHERE id = ?1",
            [plan_id],
            |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?, r.get::<_, i64>(2)?)),
        )
        .optional()?
        .ok_or_else(|| AppError::not_found("计划不存在"))?;
    if plan.2 != 1 {
        return Err(ApiError(AppError::conflict("请先确认导入计划")));
    }
    if let Some(jid) = conn
        .query_row(
            &format!(
                "SELECT id FROM jobs WHERE kind='import' AND json_extract(payload,'$.planId')=?1 \
                 AND state IN ({ACTIVE_JOB_STATES_SQL}) ORDER BY id DESC LIMIT 1"
            ),
            [plan_id],
            |r| r.get::<_, i64>(0),
        )
        .optional()?
    {
        return Ok((
            StatusCode::CONFLICT,
            Json(json!({ "error": { "code": "CONFLICT", "message": "该计划已有执行作业在跑", "jobId": jid } })),
        )
            .into_response());
    }
    let payload = json!({ "planId": plan_id });
    conn.execute(
        "INSERT INTO jobs(kind, item_id, payload, state, priority, created_at) \
         VALUES ('import', ?1, ?2, 'queued', 40, ?3)",
        params![plan.0, payload.to_string(), now_iso()],
    )?;
    let job_id = conn.last_insert_rowid();
    Ok((
        StatusCode::ACCEPTED,
        Json(json!({ "jobId": job_id, "planId": plan_id })),
    )
        .into_response())
}

fn get_run_view(conn: &Connection, run_id: i64) -> Option<Value> {
    let run = conn
        .query_row(
            "SELECT id, plan_id, project_id, project_path, status, started_at, finished_at, \
                    console_errors, summary_json, verification_scope, checked_count, expected_count \
             FROM import_runs WHERE id = ?1",
            [run_id],
            |r| {
                Ok(json!({
                    "id": r.get::<_, i64>(0)?,
                    "plan_id": r.get::<_, i64>(1)?,
                    "project_id": r.get::<_, Option<i64>>(2)?,
                    "project_path": r.get::<_, Option<String>>(3)?,
                    "status": r.get::<_, String>(4)?,
                    "started_at": r.get::<_, String>(5)?,
                    "finished_at": r.get::<_, Option<String>>(6)?,
                    "console_errors": r.get::<_, Option<String>>(7)?,
                    "summary_json": r.get::<_, Option<String>>(8)?,
                    "verification_scope": r.get::<_, Option<String>>(9)?,
                    "checked_count": r.get::<_, i64>(10)?,
                    "expected_count": r.get::<_, i64>(11)?,
                }))
            },
        )
        .optional()
        .ok()??;
    let items: Vec<Value> = conn
        .prepare(
            "SELECT id, run_id, plan_item_id, unit_id, status, started_at, finished_at, error, detail_json \
             FROM import_run_items WHERE run_id = ?1 ORDER BY id",
        )
        .ok()
        .and_then(|mut s| {
            s.query_map([run_id], |r| {
                Ok(json!({
                    "id": r.get::<_, i64>(0)?,
                    "run_id": r.get::<_, i64>(1)?,
                    "plan_item_id": r.get::<_, i64>(2)?,
                    "unit_id": r.get::<_, i64>(3)?,
                    "status": r.get::<_, String>(4)?,
                    "started_at": r.get::<_, Option<String>>(5)?,
                    "finished_at": r.get::<_, Option<String>>(6)?,
                    "error": r.get::<_, Option<String>>(7)?,
                    "detail_json": r.get::<_, Option<String>>(8)?,
                }))
            })
            .ok()
            .map(|it| it.filter_map(|x| x.ok()).collect())
        })
        .unwrap_or_default();
    Some(json!({ "run": run, "items": items }))
}

pub(super) async fn list_import_runs(
    State(state): State<AppState>,
    Query(q): Query<HashMap<String, String>>,
) -> ApiResult<Json<Value>> {
    let limit = q
        .get("limit")
        .and_then(|s| s.parse::<i64>().ok())
        .unwrap_or(20)
        .clamp(1, 100);
    let offset = q
        .get("offset")
        .and_then(|s| s.parse::<i64>().ok())
        .unwrap_or(0)
        .max(0);
    let conn = state.db.conn()?;
    let total: i64 = conn.query_row("SELECT COUNT(*) FROM import_runs", [], |r| r.get(0))?;
    let mut stmt = conn.prepare(
        "SELECT id, plan_id, project_id, project_path, status, started_at, finished_at, \
                console_errors, summary_json, verification_scope, checked_count, expected_count \
         FROM import_runs ORDER BY id DESC LIMIT ?1 OFFSET ?2",
    )?;
    let runs: Vec<Value> = stmt
        .query_map(params![limit, offset], |r| {
            Ok(json!({
                "id": r.get::<_, i64>(0)?,
                "plan_id": r.get::<_, i64>(1)?,
                "project_id": r.get::<_, Option<i64>>(2)?,
                "project_path": r.get::<_, Option<String>>(3)?,
                "status": r.get::<_, String>(4)?,
                "started_at": r.get::<_, String>(5)?,
                "finished_at": r.get::<_, Option<String>>(6)?,
                "console_errors": r.get::<_, Option<String>>(7)?,
                "summary_json": r.get::<_, Option<String>>(8)?,
                "verification_scope": r.get::<_, Option<String>>(9)?,
                "checked_count": r.get::<_, i64>(10)?,
                "expected_count": r.get::<_, i64>(11)?,
            }))
        })?
        .filter_map(|x| x.ok())
        .collect();
    Ok(Json(json!({
        "runs": runs,
        "total": total,
        "limit": limit,
        "offset": offset,
    })))
}

pub(super) async fn get_import_run(
    State(state): State<AppState>,
    Path(id_str): Path<String>,
) -> ApiResult<Json<Value>> {
    let run_id = parse_pos_i64_str(&id_str, "id")?;
    let conn = state.db.conn()?;
    get_run_view(&conn, run_id)
        .map(Json)
        .ok_or_else(|| ApiError(AppError::not_found("执行记录不存在")))
}

pub(super) async fn post_retry_folder_rename(
    State(state): State<AppState>,
    Path(id_str): Path<String>,
) -> ApiResult<Json<Value>> {
    let run_id = parse_pos_i64_str(&id_str, "id")?;
    let conn = state.db.conn()?;
    let view = get_run_view(&conn, run_id)
        .ok_or_else(|| AppError::not_found("执行记录不存在"))?;
    let retry_name = view.get("retryFolderName").and_then(|v| v.as_str());
    if retry_name.is_none() {
        return Err(ApiError(AppError::conflict("这次导入没有待补做的目录改名")));
    }
    Ok(Json(view))
}

pub(super) async fn post_import_run_locate(
    State(state): State<AppState>,
    Path(id_str): Path<String>,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    let run_id = parse_pos_i64_str(&id_str, "id")?;
    let guid = body.get("guid").and_then(|v| v.as_str()).unwrap_or("");
    if !is_guid32(guid) {
        return Err(ApiError(AppError::invalid("素材 GUID 无效")));
    }
    let project_path = {
        let conn = state.db.conn()?;
        let view = get_run_view(&conn, run_id)
            .ok_or_else(|| AppError::not_found("这次导入没有记录该素材的位置"))?;
        let recorded = view
            .get("items")
            .and_then(|v| v.as_array())
            .map(|items| {
                items.iter().any(|it| {
                    let dj = safe_json(it.get("detail_json").and_then(|v| v.as_str()));
                    dj.get("locations")
                        .and_then(|l| l.as_array())
                        .map(|locs| {
                            locs.iter().any(|l| {
                                l.get("guid")
                                    .and_then(|g| g.as_str())
                                    .map(|g| g.eq_ignore_ascii_case(guid))
                                    .unwrap_or(false)
                            })
                        })
                        .unwrap_or(false)
                })
            })
            .unwrap_or(false);
        if !recorded {
            return Err(ApiError(AppError::not_found("这次导入没有记录该素材的位置")));
        }
        view.pointer("/run/project_path")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string()
    };
    Ok(Json(locate_unity_guid(&state, &project_path, guid).await?))
}

pub(super) async fn post_import_run_location_status(
    State(state): State<AppState>,
    Path(id_str): Path<String>,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    let run_id = parse_pos_i64_str(&id_str, "id")?;
    let unit_id_str = body
        .get("unitId")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
        .ok_or_else(|| AppError::invalid("导入单元无效"))?;
    let (project_path, locs) = {
        let conn = state.db.conn()?;
        let view = get_run_view(&conn, run_id)
            .ok_or_else(|| AppError::not_found("导入单元不存在"))?;
        let unit = view
            .get("items")
            .and_then(|v| v.as_array())
            .and_then(|arr| {
                arr.iter().find(|it| {
                    it.get("unit_id")
                        .and_then(|u| u.as_i64())
                        .map(|n| n.to_string())
                        .as_deref()
                        == Some(unit_id_str)
                })
            })
            .ok_or_else(|| AppError::not_found("导入单元不存在"))?;
        let dj = safe_json(unit.get("detail_json").and_then(|v| v.as_str()));
        let locations: Vec<Value> = dj
            .get("locations")
            .and_then(|l| l.as_array())
            .map(|arr| {
                arr.iter()
                    .filter(|e| {
                        e.get("path").and_then(|p| p.as_str()).is_some()
                            && e.get("guid")
                                .and_then(|g| g.as_str())
                                .map(is_guid32)
                                .unwrap_or(false)
                    })
                    .take(12)
                    .cloned()
                    .collect()
            })
            .unwrap_or_default();
        let proj = view
            .pointer("/run/project_path")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        (proj, locations)
    };
    let checked = check_unity_locations(&state, &project_path, &locs).await?;
    Ok(Json(json!({ "locations": checked })))
}

pub(super) async fn post_import_run_cancel(
    State(state): State<AppState>,
    Path(id_str): Path<String>,
) -> ApiResult<Json<Value>> {
    let run_id = parse_pos_i64_str(&id_str, "id")?;
    let conn = state.db.conn()?;
    let exists: Option<i64> = conn
        .query_row("SELECT id FROM import_runs WHERE id = ?1", [run_id], |r| r.get(0))
        .optional()?;
    if exists.is_none() {
        return Err(ApiError(AppError::not_found("执行记录不存在")));
    }
    conn.execute(
        "UPDATE import_runs SET status = 'cancelled', finished_at = ?1 WHERE id = ?2 AND status IN ('queued','running')",
        params![now_iso(), run_id],
    )?;
    conn.execute(
        "UPDATE import_run_items SET status = 'cancelled', finished_at = ?1 WHERE run_id = ?2 AND status IN ('pending','running')",
        params![now_iso(), run_id],
    )?;
    Ok(Json(
        get_run_view(&conn, run_id).unwrap_or_else(|| json!({ "cancelled": true })),
    ))
}

// ---------- staging ----------

pub(super) async fn get_staging(
    State(state): State<AppState>,
    Query(q): Query<HashMap<String, String>>,
) -> ApiResult<Json<Value>> {
    let st_filter = q.get("state").map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
    let run_id = q.get("runId").and_then(|s| s.parse::<i64>().ok()).filter(|&n| n > 0);
    let plan_id = q.get("planId").and_then(|s| s.parse::<i64>().ok()).filter(|&n| n > 0);
    let limit = q
        .get("limit")
        .and_then(|s| s.parse::<i64>().ok())
        .unwrap_or(500)
        .clamp(1, 2000);

    let conn = state.db.conn()?;
    let mut clauses = Vec::new();
    let mut pv: Vec<rusqlite::types::Value> = Vec::new();
    if let Some(s) = st_filter {
        clauses.push("state = ?".to_string());
        pv.push(rusqlite::types::Value::Text(s));
    }
    if let Some(r) = run_id {
        clauses.push("run_id = ?".to_string());
        pv.push(rusqlite::types::Value::Integer(r));
    }
    if let Some(p) = plan_id {
        clauses.push("plan_id = ?".to_string());
        pv.push(rusqlite::types::Value::Integer(p));
    }
    let where_sql = if clauses.is_empty() {
        String::new()
    } else {
        format!(" WHERE {}", clauses.join(" AND "))
    };
    pv.push(rusqlite::types::Value::Integer(limit));
    let mut stmt = conn.prepare(&format!(
        "SELECT id, path_norm, path, size, plan_id, run_id, job_id, state, created_at, last_used_at, cleanup_error, cleanup_attempts \
         FROM staging_files{where_sql} ORDER BY id DESC LIMIT ?"
    ))?;
    let files: Vec<Value> = stmt
        .query_map(rusqlite::params_from_iter(pv.iter()), |r| {
            Ok(json!({
                "id": r.get::<_, i64>(0)?,
                "path_norm": r.get::<_, String>(1)?,
                "path": r.get::<_, String>(2)?,
                "size": r.get::<_, i64>(3)?,
                "plan_id": r.get::<_, Option<i64>>(4)?,
                "run_id": r.get::<_, Option<i64>>(5)?,
                "job_id": r.get::<_, Option<i64>>(6)?,
                "state": r.get::<_, String>(7)?,
                "created_at": r.get::<_, String>(8)?,
                "last_used_at": r.get::<_, String>(9)?,
                "cleanup_error": r.get::<_, Option<String>>(10)?,
                "cleanup_attempts": r.get::<_, i64>(11)?,
            }))
        })?
        .filter_map(|x| x.ok())
        .collect();
    Ok(Json(json!({
        "stagingDir": state.staging_dir().to_string_lossy(),
        "files": files,
    })))
}

pub(super) async fn post_staging_cleanup(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    let older_than_days = body
        .get("olderThanDays")
        .and_then(|v| v.as_f64())
        .unwrap_or(7.0)
        .max(0.0);
    let dry_run = body
        .get("dryRun")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let cutoff = chrono::Utc::now() - chrono::Duration::seconds((older_than_days * 86400.0) as i64);
    let cutoff_iso = cutoff.to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    let staging_dir = state.staging_dir().to_string_lossy().to_string();

    let candidates: Vec<(i64, String, i64, String)> = {
        let conn = state.db.conn()?;
        let mut stmt = conn.prepare(
            "SELECT id, path, size, last_used_at FROM staging_files \
             WHERE state <> 'in_use' AND last_used_at <= ?1",
        )?;
        let out = stmt.query_map([&cutoff_iso], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
            .filter_map(|x| x.ok())
            .collect();
        out
    };

    let mut removed = 0usize;
    let mut freed_bytes = 0i64;
    let mut errors = Vec::new();
    let mut deleted_ids: Vec<i64> = Vec::new();
    let mut failed_ids: Vec<i64> = Vec::new();
    for (id, path, size, _) in &candidates {
        if !pathnorm::is_sub_path(&staging_dir, path) {
            continue;
        }
        if dry_run {
            removed += 1;
            freed_bytes += *size;
            continue;
        }
        let fs_path = FsPath::new(path);
        let del_ok = if fs_path.exists() {
            tokio::fs::remove_file(fs_path)
                .await
                .map(|_| true)
                .unwrap_or_else(|e| {
                    errors.push(json!({ "id": id, "path": path, "error": e.to_string() }));
                    false
                })
        } else {
            true
        };
        if del_ok {
            deleted_ids.push(*id);
            removed += 1;
            freed_bytes += *size;
        } else {
            failed_ids.push(*id);
        }
    }
    if !deleted_ids.is_empty() || !failed_ids.is_empty() {
        let conn = state.db.conn()?;
        for id in deleted_ids {
            let _ = conn.execute("DELETE FROM staging_files WHERE id = ?1", [id]);
        }
        for id in failed_ids {
            let _ = conn.execute(
                "UPDATE staging_files SET cleanup_attempts = cleanup_attempts + 1 WHERE id = ?1",
                [id],
            );
        }
    }

    Ok(Json(json!({
        "dryRun": dry_run,
        "olderThanDays": older_than_days,
        "candidates": candidates.len(),
        "removed": removed,
        "freedBytes": freed_bytes,
        "errors": errors,
    })))
}

// ---------- Modding Mode Tier-1 Unity MCP Endpoints ----------

async fn query_unity_selected_folder(state: &AppState) -> Result<(String, String, bool), AppError> {
    let plan = unity_endpoint_plan(&state.db);
    let mut client = UnityMcpClient::new(plan.urls, 6000);
    if client.connect().await.is_err() {
        return Err(AppError::new(
            "UPSTREAM_ERROR",
            "连不上 Unity。请打开编辑器并确认 Unity MCP 已连接。",
            503,
        ));
    }
    let code = concat!(
        "var dataPath = UnityEngine.Application.dataPath.Replace((char)92, '/');\n",
        "var root = dataPath.Substring(0, dataPath.LastIndexOf('/'));\n",
        "string folder = \"Assets\";\n",
        "bool hasSel = false;\n",
        "var guids = UnityEditor.Selection.assetGUIDs;\n",
        "if (guids != null && guids.Length > 0) {\n",
        "  foreach (var g in guids) {\n",
        "    var p = UnityEditor.AssetDatabase.GUIDToAssetPath(g);\n",
        "    if (string.IsNullOrEmpty(p)) continue;\n",
        "    p = p.Replace((char)92, '/');\n",
        "    if (!p.StartsWith(\"Assets\", System.StringComparison.Ordinal)) continue;\n",
        "    if (UnityEditor.AssetDatabase.IsValidFolder(p)) { folder = p; hasSel = true; break; }\n",
        "    var idx = p.LastIndexOf('/');\n",
        "    if (idx > 0) { folder = p.Substring(0, idx); hasSel = true; break; }\n",
        "  }\n",
        "}\n",
        "return \"AV_FOLDER|\" + (hasSel ? \"1\" : \"0\") + \"|\" + System.Convert.ToBase64String(System.Text.Encoding.UTF8.GetBytes(root)) + \"|\" + System.Convert.ToBase64String(System.Text.Encoding.UTF8.GetBytes(folder));"
    );
    let raw = client
        .csharp(code)
        .await
        .map_err(|_| AppError::new("UPSTREAM_ERROR", "读取 Unity 选中目录失败。", 502))?;
    let parts: Vec<&str> = raw.trim().splitn(4, '|').collect();
    if parts.len() != 4 || parts[0] != "AV_FOLDER" {
        return Err(AppError::new("UPSTREAM_ERROR", "无法解析 Unity 选中目录响应。", 502));
    }
    let has_sel = parts[1] == "1";
    let root = base64_decode_utf8(parts[2]).ok_or_else(|| AppError::internal("decode project root"))?;
    let folder = base64_decode_utf8(parts[3]).ok_or_else(|| AppError::internal("decode folder"))?;
    Ok((root, folder, has_sel))
}

fn validate_unity_assets_folder(folder: &str) -> Result<String, AppError> {
    let norm = folder.trim().replace('\\', "/");
    let trimmed = norm.trim_end_matches('/');
    if trimmed != "Assets" && !trimmed.starts_with("Assets/") {
        return Err(AppError::invalid("目标目录必须位于 Unity 的 Assets/ 下"));
    }
    if trimmed.split('/').any(|s| s == "." || s == ".." || s.contains('\0')) {
        return Err(AppError::invalid("目标目录路径非法"));
    }
    Ok(trimmed.to_string())
}

fn pick_unique_dest(dir: &FsPath, file_name: &str, overwrite: bool) -> std::path::PathBuf {
    let safe = av_core::pathnorm::sanitize_file_name(file_name);
    let initial = dir.join(&safe);
    if overwrite || !initial.exists() {
        return initial;
    }
    let stem = FsPath::new(&safe)
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| safe.clone());
    let ext = FsPath::new(&safe)
        .extension()
        .map(|s| format!(".{}", s.to_string_lossy()))
        .unwrap_or_default();
    for idx in 1..=99 {
        let cand = dir.join(format!("{stem} ({idx}){ext}"));
        if !cand.exists() {
            return cand;
        }
    }
    dir.join(format!("{stem}_{}{ext}", chrono::Utc::now().timestamp()))
}

pub(super) async fn get_unity_selected_folder(State(state): State<AppState>) -> ApiResult<Json<Value>> {
    let (project_path, folder, has_selection) = query_unity_selected_folder(&state).await?;
    Ok(Json(json!({
        "ok": true,
        "projectPath": project_path,
        "folder": folder,
        "hasSelection": has_selection,
    })))
}

pub(super) async fn post_unity_send_files(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    let asset_id = parse_pos_i64_val(body.get("assetId"), "资产编号")?;
    let overwrite = body.get("overwrite").and_then(|v| v.as_bool()).unwrap_or(false);
    let nested_opt = body
        .get("nested")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let requested_entries: Vec<String> = body
        .get("entries")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().map(|s| s.trim().to_string()))
                .filter(|s| !s.is_empty())
                .collect()
        })
        .unwrap_or_default();
    let explicit_folder = body
        .get("targetFolder")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    let (project_root, sel_folder, _has_sel) = query_unity_selected_folder(&state).await?;
    let target_folder = match explicit_folder {
        Some(f) => validate_unity_assets_folder(&f)?,
        None => validate_unity_assets_folder(&sel_folder)?,
    };

    let (asset_path, container) = {
        let conn = state.db.conn()?;
        let row: Option<(String, String, String)> = conn
            .query_row(
                "SELECT path, container, status FROM assets WHERE id = ?1",
                [asset_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?;
        let Some((p, c, st)) = row else {
            return Err(ApiError(AppError::not_found("本地资产不存在")));
        };
        if st != "present" || !FsPath::new(&p).is_file() {
            return Err(ApiError(AppError::not_found("本地源文件不存在或已缺失")));
        }
        (p, c)
    };

    let target_dir_fs = {
        let mut p = std::path::PathBuf::from(&project_root);
        for seg in target_folder.split('/') {
            p.push(seg);
        }
        p
    };
    let target_folder_clone = target_folder.clone();
    let project_assets_root = std::path::PathBuf::from(&project_root).join("Assets");
    let written_paths: Vec<String> = tokio::task::spawn_blocking(move || -> Result<Vec<String>, AppError> {
        let assets_canon = std::fs::canonicalize(&project_assets_root)
            .map_err(|e| AppError::invalid(format!("Unity 工程 Assets 目录不可用：{e}")))?;
        std::fs::create_dir_all(&target_dir_fs)?;
        let target_canon = std::fs::canonicalize(&target_dir_fs)
            .map_err(|e| AppError::invalid(format!("目标目录不可访问：{e}")))?;
        if !target_canon.starts_with(&assets_canon) {
            return Err(AppError::invalid("目标目录解析后超出 Unity 工程 Assets 目录范围，已拦截"));
        }
        let mut out_asset_paths: Vec<String> = Vec::new();
        let src_path = FsPath::new(&asset_path);

        if av_core::archive::is_archive_container(&container) {
            if requested_entries.is_empty() {
                return Err(AppError::invalid("请先勾选要发送到 Unity 的包内文件"));
            }
            if let Some(nested) = nested_opt {
                let td = tempfile::tempdir().map_err(|e| AppError::internal(e.to_string()))?;
                let nested_ext = FsPath::new(&nested)
                    .extension()
                    .and_then(|s| s.to_str())
                    .map(|s| s.to_ascii_lowercase())
                    .filter(|e| matches!(e.as_str(), "zip" | "rar" | "7z"))
                    .unwrap_or_else(|| "zip".to_string());
                let nested_tmp = td.path().join(format!("nested.{nested_ext}"));
                av_core::archive::extract_archive_entry_to_file(
                    src_path,
                    &nested,
                    &nested_tmp,
                    512 * 1024 * 1024,
                )?;
                for entry in requested_entries.iter().take(100) {
                    let leaf = FsPath::new(entry)
                        .file_name()
                        .map(|s| s.to_string_lossy().to_string())
                        .unwrap_or_else(|| "file.bin".to_string());
                    let dest = pick_unique_dest(&target_dir_fs, &leaf, overwrite);
                    av_core::archive::extract_archive_entry_to_file(
                        &nested_tmp,
                        entry,
                        &dest,
                        256 * 1024 * 1024,
                    )?;
                    let final_name = dest.file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or(leaf);
                    out_asset_paths.push(format!("{target_folder_clone}/{final_name}"));
                }
            } else {
                for entry in requested_entries.iter().take(100) {
                    let leaf = FsPath::new(entry)
                        .file_name()
                        .map(|s| s.to_string_lossy().to_string())
                        .unwrap_or_else(|| "file.bin".to_string());
                    let dest = pick_unique_dest(&target_dir_fs, &leaf, overwrite);
                    av_core::archive::extract_archive_entry_to_file(
                        src_path,
                        entry,
                        &dest,
                        256 * 1024 * 1024,
                    )?;
                    let final_name = dest.file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or(leaf);
                    out_asset_paths.push(format!("{target_folder_clone}/{final_name}"));
                }
            }
        } else {
            let leaf = src_path
                .file_name()
                .map(|s| s.to_string_lossy().to_string())
                .unwrap_or_else(|| "file.bin".to_string());
            let dest = pick_unique_dest(&target_dir_fs, &leaf, overwrite);
            std::fs::copy(src_path, &dest)?;
            let final_name = dest.file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or(leaf);
            out_asset_paths.push(format!("{target_folder_clone}/{final_name}"));
        }
        Ok(out_asset_paths)
    })
    .await
    .map_err(|e| AppError::internal(e.to_string()))??;

    // Refresh Unity AssetDatabase and ping the first dropped file!
    if let Some(first_path) = written_paths.first() {
        let plan = unity_endpoint_plan(&state.db);
        let mut client = UnityMcpClient::new(plan.urls, 15_000);
        if client.connect().await.is_ok() {
            let b64 = base64_encode(first_path.as_bytes());
            let code = format!(
                concat!(
                    "UnityEditor.AssetDatabase.Refresh(UnityEditor.ImportAssetOptions.ForceSynchronousImport);\n",
                    "var targetPath = System.Text.Encoding.UTF8.GetString(System.Convert.FromBase64String(\"{}\"));\n",
                    "var loaded = UnityEditor.AssetDatabase.LoadMainAssetAtPath(targetPath);\n",
                    "if (loaded != null) {{\n",
                    "  UnityEditor.EditorUtility.FocusProjectWindow();\n",
                    "  UnityEditor.Selection.activeObject = loaded;\n",
                    "  UnityEditor.EditorGUIUtility.PingObject(loaded);\n",
                    "}}\n",
                    "return loaded != null ? \"OK\" : \"REFRESHED\";"
                ),
                b64
            );
            let _ = client.csharp(&code).await;
        }
    }

    Ok(Json(json!({
        "ok": true,
        "targetFolder": target_folder,
        "count": written_paths.len(),
        "assetPaths": written_paths,
    })))
}

async fn ping_unity_asset_path(state: &AppState, asset_path: &str) -> Result<String, AppError> {
    if !is_valid_project_asset_path(asset_path) {
        return Err(AppError::invalid("无效的 Unity 资产路径"));
    }
    let plan = unity_endpoint_plan(&state.db);
    let mut client = UnityMcpClient::new(plan.urls, 6000);
    if client.connect().await.is_err() {
        return Err(AppError::new(
            "UPSTREAM_ERROR",
            "连不上 Unity。请打开编辑器并确认 Unity MCP 已连接。",
            503,
        ));
    }
    let b64 = base64_encode(asset_path.as_bytes());
    let code = format!(
        concat!(
            "var targetPath = System.Text.Encoding.UTF8.GetString(System.Convert.FromBase64String(\"{}\"));\n",
            "var loaded = UnityEditor.AssetDatabase.LoadMainAssetAtPath(targetPath);\n",
            "if (loaded == null) return \"NOT_FOUND\";\n",
            "UnityEditor.EditorUtility.FocusProjectWindow();\n",
            "UnityEditor.Selection.activeObject = loaded;\n",
            "UnityEditor.EditorGUIUtility.PingObject(loaded);\n",
            "return \"OK\";"
        ),
        b64
    );
    let res = client
        .csharp(&code)
        .await
        .map_err(|_| AppError::new("UPSTREAM_ERROR", "在 Unity 中定位资产失败。", 502))?;
    if res.trim() != "OK" {
        return Err(AppError::not_found(format!("当前 Unity 工程中未找到：{asset_path}")));
    }
    Ok(asset_path.to_string())
}

async fn ping_unity_scene_object(state: &AppState, object_path: &str) -> Result<String, AppError> {
    let trimmed = object_path.trim().trim_matches('/');
    if trimmed.is_empty() || trimmed.len() > 260 || trimmed.contains('\0') {
        return Err(AppError::invalid("无效的场景对象路径"));
    }
    let plan = unity_endpoint_plan(&state.db);
    let mut client = UnityMcpClient::new(plan.urls, 6000);
    if client.connect().await.is_err() {
        return Err(AppError::new(
            "UPSTREAM_ERROR",
            "连不上 Unity。请打开编辑器并确认 Unity MCP 已连接。",
            503,
        ));
    }
    let b64 = base64_encode(trimmed.as_bytes());
    let code = format!(
        r#"
var targetPath = System.Text.Encoding.UTF8.GetString(System.Convert.FromBase64String("{b64}"));
var scene = UnityEngine.SceneManagement.SceneManager.GetActiveScene();
var segs = targetPath.Split('/');
UnityEngine.GameObject found = null;
foreach (var root in scene.GetRootGameObjects()) {{
  if (string.Equals(root.name, segs[0], System.StringComparison.Ordinal)) {{
    if (segs.Length == 1) {{ found = root; break; }}
    var rel = string.Join("/", segs, 1, segs.Length - 1);
    var tr = root.transform.Find(rel);
    if (tr != null) {{ found = tr.gameObject; break; }}
  }}
}}
if (found == null) return "NOT_FOUND";
UnityEditor.Selection.activeGameObject = found;
UnityEditor.EditorGUIUtility.PingObject(found);
return "OK";
"#
    );
    let res = client
        .csharp(&code)
        .await
        .map_err(|_| AppError::new("UPSTREAM_ERROR", "在 Unity 场景中定位对象失败。", 502))?;
    if res.trim() != "OK" {
        return Err(AppError::not_found(format!(
            "当前打开场景中未找到对象：{trimmed}"
        )));
    }
    Ok(trimmed.to_string())
}

pub(super) async fn post_unity_ping(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    if let Some(ap) = body
        .get("assetPath")
        .and_then(|v| v.as_str())
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
    {
        let pinged = ping_unity_asset_path(&state, ap).await?;
        return Ok(Json(json!({ "ok": true, "pingedPath": pinged })));
    }
    if let Some(sp) = body
        .get("sceneObjectPath")
        .and_then(|v| v.as_str())
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
    {
        let pinged = ping_unity_scene_object(&state, sp).await?;
        return Ok(Json(json!({ "ok": true, "pingedPath": pinged })));
    }

    let item_id = parse_pos_i64_val(body.get("itemId"), "素材编号")?;
    let (project_root, _folder, _has_sel) = query_unity_selected_folder(&state).await?;

    // Collect candidate GUIDs (preferring .prefab first) & archive basenames from DB
    let (candidate_guids, candidate_stems) = {
        let conn = state.db.conn()?;
        let mut guids: Vec<String> = Vec::new();
        let mut seen = HashSet::new();
        for f in list_all_inventory_files(&conn, &project_root, item_id) {
            if let Some(g) = f.get("guid").and_then(|v| v.as_str()) {
                let gl = g.to_ascii_lowercase();
                if is_guid32(&gl) && seen.insert(gl.clone()) {
                    guids.push(gl);
                }
            }
        }
        if let Ok(mut stmt) = conn.prepare(
            "SELECT u.guid, u.asset_path FROM unitypackage_assets u \
             JOIN assets a ON a.id = u.asset_id \
             WHERE a.item_id = ?1 AND a.status <> 'trashed' \
             ORDER BY (LOWER(u.asset_path) LIKE '%.prefab') DESC, (LOWER(u.asset_path) LIKE '%.mat') DESC, u.id ASC LIMIT 120",
        ) {
            let rows = stmt.query_map([item_id], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)));
            if let Ok(iter) = rows {
                for (g, _) in iter.flatten() {
                    let gl = g.to_ascii_lowercase();
                    if is_guid32(&gl) && seen.insert(gl.clone()) {
                        guids.push(gl);
                    }
                }
            }
        }
        let mut stems: Vec<String> = Vec::new();
        let mut stem_seen = HashSet::new();
        if let Ok(mut stmt) = conn.prepare(
            "SELECT e.entry_path FROM archive_entries e \
             JOIN assets a ON a.id = e.asset_id \
             WHERE a.item_id = ?1 AND a.status <> 'trashed' AND e.is_dir = 0 LIMIT 40",
        ) {
            if let Ok(iter) = stmt.query_map([item_id], |r| r.get::<_, String>(0)) {
                for ep in iter.flatten() {
                    let leaf = ep.replace('\\', "/");
                    let name = leaf.rsplit('/').next().unwrap_or("").trim();
                    if !name.is_empty() && stem_seen.insert(name.to_lowercase()) {
                        stems.push(name.to_string());
                    }
                }
            }
        }
        (guids, stems)
    };

    let plan = unity_endpoint_plan(&state.db);
    let mut client = UnityMcpClient::new(plan.urls, 8000);
    if client.connect().await.is_err() {
        return Err(ApiError(AppError::new(
            "UPSTREAM_ERROR",
            "连不上 Unity。请打开编辑器并确认 Unity MCP 已连接。",
            503,
        )));
    }

    let guids_csv = candidate_guids.iter().take(120).cloned().collect::<Vec<_>>().join(",");
    let stems_b64 = candidate_stems
        .iter()
        .take(20)
        .map(|s| base64_encode(s.as_bytes()))
        .collect::<Vec<_>>()
        .join(",");

    let code = format!(
        concat!(
            "string foundPath = null;\n",
            "var guidCsv = \"{}\";\n",
            "if (!string.IsNullOrEmpty(guidCsv)) {{\n",
            "  foreach (var g in guidCsv.Split(',')) {{\n",
            "    if (string.IsNullOrEmpty(g)) continue;\n",
            "    var p = UnityEditor.AssetDatabase.GUIDToAssetPath(g);\n",
            "    if (!string.IsNullOrEmpty(p) && p.StartsWith(\"Assets/\", System.StringComparison.Ordinal)) {{\n",
            "      var obj = UnityEditor.AssetDatabase.LoadMainAssetAtPath(p);\n",
            "      if (obj != null) {{ foundPath = p; break; }}\n",
            "    }}\n",
            "  }}\n",
            "}}\n",
            "if (foundPath == null) {{\n",
            "  var namesCsv = \"{}\";\n",
            "  if (!string.IsNullOrEmpty(namesCsv)) {{\n",
            "    foreach (var b64 in namesCsv.Split(',')) {{\n",
            "      if (string.IsNullOrEmpty(b64)) continue;\n",
            "      var fileName = System.Text.Encoding.UTF8.GetString(System.Convert.FromBase64String(b64));\n",
            "      var stem = System.IO.Path.GetFileNameWithoutExtension(fileName);\n",
            "      if (string.IsNullOrEmpty(stem)) continue;\n",
            "      var hits = UnityEditor.AssetDatabase.FindAssets(stem, new string[] {{ \"Assets\" }});\n",
            "      foreach (var hg in hits) {{\n",
            "        var hp = UnityEditor.AssetDatabase.GUIDToAssetPath(hg);\n",
            "        if (string.IsNullOrEmpty(hp)) continue;\n",
            "        var leaf = System.IO.Path.GetFileName(hp);\n",
            "        if (string.Equals(leaf, fileName, System.StringComparison.OrdinalIgnoreCase)) {{\n",
            "          foundPath = hp;\n",
            "          break;\n",
            "        }}\n",
            "      }}\n",
            "      if (foundPath != null) break;\n",
            "    }}\n",
            "  }}\n",
            "}}\n",
            "if (foundPath == null) return \"NOT_FOUND\";\n",
            "var target = UnityEditor.AssetDatabase.LoadMainAssetAtPath(foundPath);\n",
            "if (target != null) {{\n",
            "  UnityEditor.EditorUtility.FocusProjectWindow();\n",
            "  UnityEditor.Selection.activeObject = target;\n",
            "  UnityEditor.EditorGUIUtility.PingObject(target);\n",
            "}}\n",
            "return \"OK|\" + System.Convert.ToBase64String(System.Text.Encoding.UTF8.GetBytes(foundPath));"
        ),
        guids_csv, stems_b64
    );

    let raw = client
        .csharp(&code)
        .await
        .map_err(|_| AppError::new("UPSTREAM_ERROR", "在 Unity 中定位素材失败。", 502))?;
    let trimmed = raw.trim();
    if let Some(b64) = trimmed.strip_prefix("OK|") {
        let pinged = base64_decode_utf8(b64).unwrap_or_default();
        return Ok(Json(json!({ "ok": true, "pingedPath": pinged })));
    }
    Err(ApiError(AppError::not_found(
        "当前 Unity 工程中未找到该素材的文件（可能尚未导入当前工程）",
    )))
}

fn parse_scene_backup_meta(backup_name: &str) -> Option<(String, String)> {
    let trimmed = backup_name.trim();
    if trimmed.is_empty()
        || trimmed.len() > 200
        || trimmed.contains('/')
        || trimmed.contains('\\')
        || trimmed.chars().any(|c| c.is_control())
    {
        return None;
    }
    // Strip optional duplicate counter suffix `_<digits>`
    let without_dup = match trimmed.rsplit_once('_') {
        Some((head, tail)) if !tail.is_empty() && tail.bytes().all(|b| b.is_ascii_digit()) => head,
        _ => trimmed,
    };
    // Must end with `(yyyyMMddHHmmss)` (14 ASCII digits)
    let without_close = without_dup.strip_suffix(')')?;
    let (orig, ts) = without_close.rsplit_once('(')?;
    if ts.len() != 14 || !ts.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let orig_trimmed = orig.trim();
    if orig_trimmed.is_empty() {
        return None;
    }
    Some((orig_trimmed.to_string(), ts.to_string()))
}

fn parse_scene_backup_original_name(backup_name: &str) -> Option<String> {
    parse_scene_backup_meta(backup_name).map(|(orig, _)| orig)
}

fn build_project_path_guard_csharp(proj_b64: &str) -> String {
    format!(
        r#"
var expectedProj = System.Text.Encoding.UTF8.GetString(System.Convert.FromBase64String("{proj_b64}")).Trim();
if (string.IsNullOrEmpty(expectedProj)) return "INVALID_PROJECT_PATH";
try {{
  var actualProj = System.IO.Path.GetFullPath(System.IO.Path.Combine(UnityEngine.Application.dataPath, "..")).TrimEnd('/', '\\');
  var normExpected = System.IO.Path.GetFullPath(expectedProj).TrimEnd('/', '\\');
  if (!string.Equals(actualProj, normExpected, System.StringComparison.OrdinalIgnoreCase)) return "PROJECT_MISMATCH";
}} catch {{
  return "INVALID_PROJECT_PATH";
}}
"#
    )
}

pub(super) async fn get_unity_scene_backups(
    State(state): State<AppState>,
    Query(params): Query<HashMap<String, String>>,
) -> ApiResult<Json<Value>> {
    let project_path = params
        .get("projectPath")
        .map(|s| s.trim())
        .filter(|s| !s.is_empty() && !s.chars().any(|c| c.is_control()))
        .ok_or_else(|| {
            AppError::invalid("缺少目标 Unity 工程路径，请先连接对应的 Unity 工程后再查看场景备份。")
        })?;

    let plan = unity_endpoint_plan(&state.db);
    let mut client = UnityMcpClient::new(plan.urls, 20_000);
    if client.connect().await.is_err() {
        return Err(ApiError(AppError::new(
            "UPSTREAM_ERROR",
            "连不上 Unity。请打开编辑器并确认 Unity MCP 已连接。",
            503,
        )));
    }

    let proj_b64 = base64_encode(project_path.as_bytes());
    let proj_guard = build_project_path_guard_csharp(&proj_b64);
    let code = format!(
        r#"{proj_guard}
var scene = UnityEngine.SceneManagement.SceneManager.GetActiveScene();
var entries = new System.Collections.Generic.List<string>();
foreach (var root in scene.GetRootGameObjects()) {{
  if (root.activeSelf) continue;
  var childCount = root.GetComponentsInChildren<UnityEngine.Transform>(true).Length;
  var nb = System.Convert.ToBase64String(System.Text.Encoding.UTF8.GetBytes(root.name ?? ""));
  entries.Add(nb + ":" + childCount);
}}
var sn = System.Convert.ToBase64String(System.Text.Encoding.UTF8.GetBytes(scene.name ?? ""));
var sp = System.Convert.ToBase64String(System.Text.Encoding.UTF8.GetBytes(scene.path ?? ""));
return "OK|" + sn + "|" + sp + "|" + string.Join(",", entries);
"#
    );

    let raw = client
        .csharp(&code)
        .await
        .map_err(|_| AppError::new("UPSTREAM_ERROR", "读取 Unity 场景备份列表失败。", 502))?;
    let trimmed = raw.trim();
    if trimmed == "INVALID_PROJECT_PATH" {
        return Err(ApiError(AppError::invalid("目标 Unity 工程路径格式无效。")));
    }
    if trimmed == "PROJECT_MISMATCH" {
        return Err(ApiError(AppError::new(
            "PROJECT_MISMATCH",
            "当前打开的 Unity 工程与目标工程不一致。",
            409,
        )));
    }
    if let Some(rest) = trimmed.strip_prefix("OK|") {
        let mut parts = rest.splitn(3, '|');
        let scene_name = parts.next().and_then(base64_decode_utf8).unwrap_or_default();
        let scene_path = parts.next().and_then(base64_decode_utf8).unwrap_or_default();
        let entries_raw = parts.next().unwrap_or("");
        let mut backups: Vec<(String, Value)> = Vec::new();
        for item in entries_raw.split(',') {
            if item.is_empty() {
                continue;
            }
            let Some((nb64, cnt_str)) = item.split_once(':') else {
                continue;
            };
            let Some(name) = base64_decode_utf8(nb64) else {
                continue;
            };
            let Some((original_name, timestamp)) = parse_scene_backup_meta(&name) else {
                continue;
            };
            let child_count = cnt_str.parse::<u64>().unwrap_or(0);
            backups.push((
                timestamp.clone(),
                json!({
                    "backupName": name,
                    "originalName": original_name,
                    "timestamp": timestamp,
                    "childCount": child_count,
                }),
            ));
        }
        backups.sort_by(|a, b| b.0.cmp(&a.0));
        let list: Vec<Value> = backups.into_iter().map(|(_, v)| v).collect();
        return Ok(Json(json!({
            "ok": true,
            "sceneName": scene_name,
            "scenePath": scene_path,
            "backups": list,
        })));
    }
    Err(ApiError(AppError::new(
        "UPSTREAM_ERROR",
        format!("读取场景备份返回异常结果：{trimmed}"),
        502,
    )))
}

pub(super) async fn post_unity_delete_scene_backups(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    let project_path = body
        .get("projectPath")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.chars().any(|c| c.is_control()))
        .ok_or_else(|| {
            AppError::invalid("缺少目标 Unity 工程路径，请先连接对应的 Unity 工程后再清理场景备份。")
        })?;
    let raw_names = body
        .get("backupNames")
        .and_then(|v| v.as_array())
        .ok_or_else(|| AppError::invalid("缺少要清理的场景备份列表 backupNames"))?;
    if raw_names.is_empty() || raw_names.len() > 50 {
        return Err(ApiError(AppError::invalid("一次最多清理 1 到 50 个场景备份。")));
    }
    let mut validated: Vec<String> = Vec::with_capacity(raw_names.len());
    for v in raw_names {
        let name = v.as_str().map(str::trim).unwrap_or("");
        if parse_scene_backup_original_name(name).is_none() {
            return Err(ApiError(AppError::invalid(format!(
                "包含无效的场景备份名称：{name}"
            ))));
        }
        if !validated.iter().any(|existing| existing == name) {
            validated.push(name.to_string());
        }
    }

    let plan = unity_endpoint_plan(&state.db);
    let mut client = UnityMcpClient::new(plan.urls, 30_000);
    if client.connect().await.is_err() {
        return Err(ApiError(AppError::new(
            "UPSTREAM_ERROR",
            "连不上 Unity。请打开编辑器并确认 Unity MCP 已连接。",
            503,
        )));
    }

    let proj_b64 = base64_encode(project_path.as_bytes());
    let proj_guard = build_project_path_guard_csharp(&proj_b64);
    let names_b64_csv = validated
        .iter()
        .map(|n| base64_encode(n.as_bytes()))
        .collect::<Vec<_>>()
        .join(",");

    let code = format!(
        r#"{proj_guard}
var targets = new System.Collections.Generic.HashSet<string>(System.StringComparer.Ordinal);
foreach (var b64 in "{names_b64_csv}".Split(',')) {{
  if (!string.IsNullOrEmpty(b64)) targets.Add(System.Text.Encoding.UTF8.GetString(System.Convert.FromBase64String(b64)));
}}
var scene = UnityEngine.SceneManagement.SceneManager.GetActiveScene();
var toDelete = new System.Collections.Generic.List<UnityEngine.GameObject>();
foreach (var root in scene.GetRootGameObjects()) {{
  if (!root.activeSelf && targets.Contains(root.name)) toDelete.Add(root);
}}
var deleted = new System.Collections.Generic.List<string>();
if (toDelete.Count > 0) {{
  var undoGroup = UnityEditor.Undo.GetCurrentGroup();
  UnityEditor.Undo.SetCurrentGroupName("AssetVault Clean Scene Backups");
  foreach (var go in toDelete) {{
    deleted.Add(System.Convert.ToBase64String(System.Text.Encoding.UTF8.GetBytes(go.name)));
    UnityEditor.Undo.DestroyObjectImmediate(go);
  }}
  UnityEditor.Undo.CollapseUndoOperations(undoGroup);
  UnityEditor.SceneManagement.EditorSceneManager.MarkSceneDirty(scene);
}}
return "OK|" + string.Join(",", deleted);
"#
    );

    let raw = client
        .csharp(&code)
        .await
        .map_err(|_| AppError::new("UPSTREAM_ERROR", "清理 Unity 场景备份失败。", 502))?;
    let trimmed = raw.trim();
    if trimmed == "INVALID_PROJECT_PATH" {
        return Err(ApiError(AppError::invalid("目标 Unity 工程路径格式无效。")));
    }
    if trimmed == "PROJECT_MISMATCH" {
        return Err(ApiError(AppError::new(
            "PROJECT_MISMATCH",
            "当前打开的 Unity 工程与目标工程不一致，已拦截清理操作。",
            409,
        )));
    }
    if let Some(rest) = trimmed.strip_prefix("OK|") {
        let deleted: Vec<String> = rest
            .split(',')
            .filter(|s| !s.is_empty())
            .filter_map(base64_decode_utf8)
            .collect();
        let not_found: Vec<String> = validated
            .into_iter()
            .filter(|n| !deleted.contains(n))
            .collect();
        return Ok(Json(json!({
            "ok": true,
            "deleted": deleted,
            "notFound": not_found,
        })));
    }
    Err(ApiError(AppError::new(
        "UPSTREAM_ERROR",
        format!("清理场景备份返回异常结果：{trimmed}"),
        502,
    )))
}

pub(super) async fn post_unity_restore_scene_backup(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    let backup_name = body
        .get("backupName")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .unwrap_or("");
    let original_name = parse_scene_backup_original_name(backup_name).ok_or_else(|| {
        AppError::invalid("无效的场景备份名称（必须为带 14 位时间戳的隐藏备份对象名）")
    })?;
    let project_path = body
        .get("projectPath")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.chars().any(|c| c.is_control()))
        .ok_or_else(|| {
            AppError::invalid("缺少目标 Unity 工程路径，请先连接对应的 Unity 工程后再恢复场景备份。")
        })?;

    let plan = unity_endpoint_plan(&state.db);
    let mut client = UnityMcpClient::new(plan.urls, 30_000);
    if client.connect().await.is_err() {
        return Err(ApiError(AppError::new(
            "UPSTREAM_ERROR",
            "连不上 Unity。请打开编辑器并确认 Unity MCP 已连接。",
            503,
        )));
    }

    let backup_b64 = base64_encode(backup_name.as_bytes());
    let orig_b64 = base64_encode(original_name.as_bytes());
    let proj_b64 = base64_encode(project_path.as_bytes());
    let proj_guard = build_project_path_guard_csharp(&proj_b64);

    let code = format!(
        r#"{proj_guard}
var backupName = System.Text.Encoding.UTF8.GetString(System.Convert.FromBase64String("{backup_b64}"));
var origName = System.Text.Encoding.UTF8.GetString(System.Convert.FromBase64String("{orig_b64}"));
var scene = UnityEngine.SceneManagement.SceneManager.GetActiveScene();
UnityEngine.GameObject backupGo = null;
UnityEngine.GameObject prevActive = null;
foreach (var root in scene.GetRootGameObjects()) {{
  if (backupGo == null && !root.activeSelf && string.Equals(root.name, backupName, System.StringComparison.Ordinal)) backupGo = root;
  if (prevActive == null && root.activeSelf && string.Equals(root.name, origName, System.StringComparison.Ordinal)) prevActive = root;
}}
if (backupGo == null) return "BACKUP_NOT_FOUND";
UnityEditor.Undo.IncrementCurrentGroup();
var undoGroup = UnityEditor.Undo.GetCurrentGroup();
UnityEditor.Undo.SetCurrentGroupName("AssetVault Restore Scene Backup");
var deactivated = false;
if (prevActive != null && prevActive != backupGo) {{
  UnityEditor.Undo.RecordObject(prevActive, "Deactivate Modified Avatar");
  prevActive.SetActive(false);
  deactivated = true;
}}
var restored = UnityEngine.Object.Instantiate(backupGo);
restored.name = origName;
if (restored.CompareTag("EditorOnly")) restored.tag = "Untagged";
restored.SetActive(true);
UnityEditor.Undo.RegisterCreatedObjectUndo(restored, "AssetVault Restore Scene Backup");
UnityEditor.Undo.CollapseUndoOperations(undoGroup);
UnityEditor.Selection.activeGameObject = restored;
UnityEditor.EditorGUIUtility.PingObject(restored);
UnityEditor.SceneManagement.EditorSceneManager.MarkSceneDirty(scene);
var sp = scene.path ?? "";
return "OK|" + (deactivated ? "1" : "0") + "|" + System.Convert.ToBase64String(System.Text.Encoding.UTF8.GetBytes(sp));
"#
    );

    let raw = client
        .csharp(&code)
        .await
        .map_err(|_| AppError::new("UPSTREAM_ERROR", "恢复 Unity 场景备份失败。", 502))?;
    let trimmed = raw.trim();
    if trimmed == "INVALID_PROJECT_PATH" {
        return Err(ApiError(AppError::invalid("目标 Unity 工程路径格式无效。")));
    }
    if trimmed == "PROJECT_MISMATCH" {
        return Err(ApiError(AppError::new(
            "PROJECT_MISMATCH",
            "当前打开的 Unity 工程与对话绑定的工程不一致，已拦截恢复操作。",
            409,
        )));
    }
    if trimmed == "BACKUP_NOT_FOUND" {
        return Err(ApiError(AppError::not_found(format!(
            "当前打开的场景中未找到隐藏备份：{backup_name}"
        ))));
    }
    if let Some(rest) = trimmed.strip_prefix("OK|") {
        let mut parts = rest.splitn(2, '|');
        let deactivated_previous = parts.next() == Some("1");
        let scene_path = parts
            .next()
            .and_then(base64_decode_utf8)
            .unwrap_or_default();
        return Ok(Json(json!({
            "ok": true,
            "restoredName": original_name,
            "backupName": backup_name,
            "deactivatedPrevious": deactivated_previous,
            "scenePath": scene_path,
        })));
    }
    Err(ApiError(AppError::new(
        "UPSTREAM_ERROR",
        format!("恢复场景备份返回异常结果：{trimmed}"),
        502,
    )))
}

pub async fn post_unity_undo_group(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    let target_group = body
        .get("group")
        .and_then(|v| v.as_i64())
        .filter(|g| *g >= 0)
        .ok_or_else(|| AppError::invalid("缺少有效的撤销组编号（group >= 0）"))?;
    let project_path = body
        .get("projectPath")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.chars().any(|c| c.is_control()))
        .ok_or_else(|| AppError::invalid("缺少有效的目标 Unity 工程路径（projectPath）"))?;

    let plan = unity_endpoint_plan(&state.db);
    let mut client = UnityMcpClient::new(plan.urls, 30_000);
    if client.connect().await.is_err() {
        return Err(ApiError(AppError::new(
            "UPSTREAM_ERROR",
            "连不上 Unity。请打开编辑器并确认 Unity MCP 已连接。",
            503,
        )));
    }

    let proj_b64 = base64_encode(project_path.as_bytes());
    let proj_guard = build_project_path_guard_csharp(&proj_b64);
    let code = format!(
        r#"{proj_guard}
if (UnityEditor.EditorApplication.isCompiling || UnityEditor.EditorApplication.isUpdating || UnityEditor.EditorApplication.isPlayingOrWillChangePlaymode) return "UNITY_BUSY";
var prevGroup = UnityEditor.Undo.GetCurrentGroup();
var targetGroup = {target_group};
if (prevGroup <= targetGroup) return "UNDO_GROUP_STALE|" + prevGroup;
UnityEditor.Undo.RevertAllDownToGroup(targetGroup);
var scene = UnityEngine.SceneManagement.SceneManager.GetActiveScene();
if (scene.IsValid()) UnityEditor.SceneManagement.EditorSceneManager.MarkSceneDirty(scene);
return "OK|" + prevGroup + "|" + UnityEditor.Undo.GetCurrentGroup();
"#
    );

    let raw = client
        .csharp(&code)
        .await
        .map_err(|_| AppError::new("UPSTREAM_ERROR", "执行 Unity 撤销组回退失败。", 502))?;
    let trimmed = raw.trim();
    if trimmed == "INVALID_PROJECT_PATH" {
        return Err(ApiError(AppError::invalid("目标 Unity 工程路径格式无效。")));
    }
    if trimmed == "PROJECT_MISMATCH" {
        return Err(ApiError(AppError::new(
            "PROJECT_MISMATCH",
            "当前打开的 Unity 工程与对话绑定的工程不一致，已拦截撤销操作。",
            409,
        )));
    }
    if trimmed == "UNITY_BUSY" {
        return Err(ApiError(AppError::new(
            "UNITY_BUSY",
            "Unity 正在编译、刷新或处于 Play Mode，请等待完成后再撤销。",
            409,
        )));
    }
    if trimmed.starts_with("UNDO_GROUP_STALE|") {
        return Err(ApiError(AppError::conflict(
            "Unity 当前撤销栈已回退或重建，该撤销组已失效（可改用场景备份或时间机器恢复）。",
        )));
    }
    if let Some(rest) = trimmed.strip_prefix("OK|") {
        let mut parts = rest.splitn(2, '|');
        let previous_group = parts.next().and_then(|s| s.parse::<i64>().ok()).unwrap_or(target_group);
        let current_group = parts.next().and_then(|s| s.parse::<i64>().ok()).unwrap_or(target_group);
        return Ok(Json(json!({
            "ok": true,
            "revertedToGroup": current_group,
            "targetGroup": target_group,
            "previousGroup": previous_group,
        })));
    }
    Err(ApiError(AppError::new(
        "UPSTREAM_ERROR",
        format!("Unity 撤销组回退返回异常结果：{trimmed}"),
        502,
    )))
}

#[cfg(test)]
mod scene_backup_restore_tests {
    use super::{
        build_project_path_guard_csharp, parse_scene_backup_meta, parse_scene_backup_original_name,
    };

    #[test]
    fn project_path_guard_csharp_escapes_backslash_char_literal() {
        let code = build_project_path_guard_csharp("QzpcUHJvamVjdA==");
        assert!(code.contains("TrimEnd('/', '\\\\')"));
        assert!(!code.contains("TrimEnd('/', '\\')"));
    }

    #[test]
    fn parses_valid_timestamped_backup_names_and_rejects_arbitrary_objects() {
        assert_eq!(
            parse_scene_backup_original_name("Manuka(20261231012045)").as_deref(),
            Some("Manuka")
        );
        assert_eq!(
            parse_scene_backup_original_name("Manuka Outfit(20261231012045)_2").as_deref(),
            Some("Manuka Outfit")
        );
        assert_eq!(parse_scene_backup_original_name("Manuka"), None);
        assert_eq!(parse_scene_backup_original_name("Manuka(2026)"), None);
        assert_eq!(parse_scene_backup_original_name("(20261231012045)"), None);
        assert_eq!(
            parse_scene_backup_original_name("Root/Manuka(20261231012045)"),
            None
        );
        assert_eq!(
            parse_scene_backup_original_name("Root\\Manuka(20261231012045)"),
            None
        );
        assert_eq!(
            parse_scene_backup_original_name("Manuka\n(20261231012045)"),
            None
        );
        assert_eq!(
            parse_scene_backup_meta("Kikyo(20261231012045)_3"),
            Some(("Kikyo".to_string(), "20261231012045".to_string()))
        );
    }
}
