use crate::routes::domain_c::common::{basename_str, sha256_text};
use crate::routes::domain_d::common::{
    base_name, safe_json_opt, unity_endpoint_plan, unity_project_guard, UnityMcpClient,
};
use crate::state::AppState;
use av_core::archive::{
    extract_archive_entry_to_file, is_archive_container, list_unitypackage_assets,
};
use av_core::pathnorm::{is_sub_path, path_key};
use av_db::repo::now_iso;
use rusqlite::{params, OptionalExtension};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::worker::lease::ClaimedJob;

// ---------- import (Unity import plan execution) ----------

const MAX_PACKAGE_BYTES: u64 = 2 * 1024 * 1024 * 1024;
const VERIFY_SAMPLE_LIMIT: usize = 500;

struct LoadedImportPlan {
    id: i64,
    item_id: i64,
    project_path: String,
    status: String,
    #[allow(dead_code)]
    precheck: Value,
    items: Vec<LoadedPlanItem>,
}

struct LoadedPlanItem {
    plan_item_id: i64,
    unit_id: i64,
    asset_id: i64,
    rel_path: String,
    policy: String,
    #[allow(dead_code)]
    unit_kind: String,
    unit_name: String,
    asset_path: String,
    asset_container: String,
    #[allow(dead_code)]
    asset_status: String,
}

struct CoverageResult {
    scope: &'static str,
    expected: usize,
    checked: usize,
    found: usize,
    missing: usize,
    missing_guids: Vec<String>,
    locations: Vec<Value>,
}

pub(in crate::worker) async fn handle_unity_import_job(state: &AppState, job: &ClaimedJob) -> Result<Value, String> {
    let plan_id = job
        .payload
        .get("planId")
        .and_then(|v| v.as_i64())
        .filter(|&n| n > 0)
        .ok_or_else(|| "import job missing valid payload.planId".to_string())?;

    let db = state.db.clone();
    let plan = tokio::task::spawn_blocking(move || -> Result<LoadedImportPlan, String> {
        let conn = db.conn().map_err(|e| e.to_string())?;
        let row = conn
            .query_row(
                "SELECT id, item_id, project_path, status, precheck_json \
                 FROM import_plans WHERE id = ?1",
                [plan_id],
                |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, i64>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, String>(3)?,
                        r.get::<_, Option<String>>(4)?,
                    ))
                },
            )
            .optional()
            .map_err(|e| e.to_string())?
            .ok_or_else(|| format!("导入计划不存在：#{plan_id}"))?;

        if row.3 == "running" {
            let active_run: Option<i64> = conn
                .query_row(
                    "SELECT id FROM import_runs WHERE plan_id = ?1 AND status = 'running' \
                     ORDER BY id DESC LIMIT 1",
                    [plan_id],
                    |r| r.get(0),
                )
                .optional()
                .map_err(|e| e.to_string())?;
            if let Some(rid) = active_run {
                let t = now_iso();
                let _ = conn.execute(
                    "UPDATE import_runs SET status = 'interrupted', finished_at = ?1, \
                     summary_json = ?2 WHERE id = ?3",
                    params![
                        t,
                        json!({ "reason": "previous import job lost/interrupted" }).to_string(),
                        rid
                    ],
                );
                let _ = conn.execute(
                    "UPDATE import_plans SET status = 'failed' WHERE id = ?1",
                    [plan_id],
                );
                return Err(
                    "该计划已有未完成的执行（已标记 interrupted），不会自动重试外部导入"
                        .to_string(),
                );
            }
        }

        let mut stmt = conn
            .prepare(
                "SELECT pi.id, pi.unit_id, pi.asset_id, u.rel_path, u.policy, u.kind, u.name, \
                        a.path, a.container, a.status \
                 FROM import_plan_items pi \
                 JOIN asset_units u ON u.id = pi.unit_id \
                 JOIN assets a ON a.id = pi.asset_id \
                 WHERE pi.plan_id = ?1 ORDER BY pi.id ASC",
            )
            .map_err(|e| e.to_string())?;
        let items: Vec<LoadedPlanItem> = stmt
            .query_map([plan_id], |r| {
                Ok(LoadedPlanItem {
                    plan_item_id: r.get(0)?,
                    unit_id: r.get(1)?,
                    asset_id: r.get(2)?,
                    rel_path: r.get(3)?,
                    policy: r.get(4)?,
                    unit_kind: r.get(5)?,
                    unit_name: r.get(6)?,
                    asset_path: r.get(7)?,
                    asset_container: r.get(8)?,
                    asset_status: r.get(9)?,
                })
            })
            .map_err(|e| e.to_string())?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string())?;

        Ok(LoadedImportPlan {
            id: row.0,
            item_id: row.1,
            project_path: row.2,
            status: row.3,
            precheck: safe_json_opt(&row.4),
            items,
        })
    })
    .await
    .map_err(|e| e.to_string())??;

    if plan.items.is_empty() {
        set_import_plan_status(&state.db, plan.id, "failed").await;
        return Err("导入计划中没有可执行的单元".to_string());
    }
    let _ = plan.status;

    // Connect to Unity MCP & verify active project path matches the plan.
    let endpoint_plan = unity_endpoint_plan(&state.db);
    let mut unity = UnityMcpClient::new(endpoint_plan.urls, 120_000);
    let editor = match unity.editor_info().await {
        Ok(info) => info,
        Err(e) => {
            set_import_plan_status(&state.db, plan.id, "failed").await;
            return Err(e.to_string());
        }
    };
    if editor.project_path.trim().is_empty() {
        set_import_plan_status(&state.db, plan.id, "failed").await;
        return Err("Unity 编辑器不可用或未返回工程路径".to_string());
    }
    if path_key(&editor.project_path) != path_key(&plan.project_path) {
        set_import_plan_status(&state.db, plan.id, "failed").await;
        return Err(format!(
            "Unity 当前工程与计划不一致：编辑器={}，计划={}",
            editor.project_path, plan.project_path
        ));
    }

    // Create import_runs & import_run_items rows, find/create projects row.
    let db = state.db.clone();
    let project_path = plan.project_path.clone();
    let run_plan_id = plan.id;
    let plan_item_pairs: Vec<(i64, i64)> = plan
        .items
        .iter()
        .map(|it| (it.plan_item_id, it.unit_id))
        .collect();
    let (project_id, run_id, run_item_ids) =
        tokio::task::spawn_blocking(move || -> Result<(i64, i64, Vec<i64>), String> {
            let mut conn = db.conn().map_err(|e| e.to_string())?;
            let tx = conn.transaction().map_err(|e| e.to_string())?;
            let p_norm = path_key(&project_path);
            let t = now_iso();
            let project_id = match tx
                .query_row(
                    "SELECT id FROM projects WHERE path_norm = ?1",
                    [&p_norm],
                    |r| r.get::<_, i64>(0),
                )
                .optional()
                .map_err(|e| e.to_string())?
            {
                Some(id) => id,
                None => {
                    let pname = base_name(&project_path);
                    tx.execute(
                        "INSERT INTO projects(name, path, path_norm, created_at) \
                         VALUES (?1, ?2, ?3, ?4)",
                        params![pname, project_path, p_norm, t],
                    )
                    .map_err(|e| e.to_string())?;
                    tx.last_insert_rowid()
                }
            };
            tx.execute(
                "INSERT INTO import_runs(plan_id, project_id, project_path, status, started_at, checked_count, expected_count) \
                 VALUES (?1, ?2, ?3, 'running', ?4, 0, 0)",
                params![run_plan_id, project_id, project_path, t],
            )
            .map_err(|e| e.to_string())?;
            let run_id = tx.last_insert_rowid();
            let mut run_item_ids = Vec::with_capacity(plan_item_pairs.len());
            for (plan_item_id, unit_id) in plan_item_pairs {
                tx.execute(
                    "INSERT INTO import_run_items(run_id, plan_item_id, unit_id, status) \
                     VALUES (?1, ?2, ?3, 'queued')",
                    params![run_id, plan_item_id, unit_id],
                )
                .map_err(|e| e.to_string())?;
                run_item_ids.push(tx.last_insert_rowid());
            }
            tx.execute(
                "UPDATE import_plans SET status = 'running' WHERE id = ?1",
                [run_plan_id],
            )
            .map_err(|e| e.to_string())?;
            tx.commit().map_err(|e| e.to_string())?;
            Ok((project_id, run_id, run_item_ids))
        })
        .await
        .map_err(|e| e.to_string())??;

    let staging_dir = state.staging_dir();
    let total = plan.items.len();
    let mut console_all: Vec<String> = Vec::new();
    let mut verified = 0usize;
    let mut partial = 0usize;
    let mut failed = 0usize;
    let mut unknown = 0usize;
    let mut cancelled = 0usize;
    let mut checked_total = 0usize;
    let mut expected_total = 0usize;
    let mut scopes: Vec<&'static str> = Vec::new();

    for (it, &run_item_id) in plan.items.iter().zip(run_item_ids.iter()) {
        if is_import_run_cancelled(&state.db, run_id).await {
            cancelled += 1;
            update_run_item(
                &state.db,
                run_item_id,
                "cancelled",
                None,
                Some(now_iso()),
                Some("CANCELLED: user cancelled".to_string()),
                Some(json!({ "phase": "staging", "possible_side_effect": false })),
            )
            .await;
            continue;
        }

        // Stage package file on disk
        let db_stage = state.db.clone();
        let stage_dir_c = staging_dir.clone();
        let asset_id = it.asset_id;
        let asset_path = it.asset_path.clone();
        let asset_container = it.asset_container.clone();
        let rel_path = it.rel_path.clone();
        let unit_name = it.unit_name.clone();
        let job_id = job.id;
        let staged_res = tokio::task::spawn_blocking(move || {
            stage_unit_package_sync(
                &db_stage,
                &stage_dir_c,
                asset_id,
                &asset_path,
                &asset_container,
                &rel_path,
                &unit_name,
                run_plan_id,
                run_id,
                job_id,
            )
        })
        .await
        .map_err(|e| e.to_string())?;

        let staged_path = match staged_res {
            Ok(p) => p,
            Err(err_msg) => {
                failed += 1;
                update_run_item(
                    &state.db,
                    run_item_id,
                    "failed",
                    None,
                    Some(now_iso()),
                    Some(err_msg),
                    Some(json!({
                        "phase": "staging",
                        "possible_side_effect": false,
                        "policy": it.policy,
                        "relPath": it.rel_path,
                    })),
                )
                .await;
                continue;
            }
        };
        let staged_path_str = staged_path.to_string_lossy().to_string();

        if is_import_run_cancelled(&state.db, run_id).await {
            cancelled += 1;
            update_run_item(
                &state.db,
                run_item_id,
                "cancelled",
                None,
                Some(now_iso()),
                Some("CANCELLED: user cancelled".to_string()),
                Some(json!({ "phase": "staging", "possible_side_effect": false })),
            )
            .await;
            continue;
        }

        // Send AssetDatabase.ImportPackage to Unity
        update_run_item(
            &state.db,
            run_item_id,
            "importing",
            Some(now_iso()),
            None,
            None,
            None,
        )
        .await;
        let _ = unity.clear_console().await;

        let escaped = staged_path_str.replace('"', "\"\"");
        let guard = unity_project_guard(&plan.project_path);
        let code = format!(
            "{guard}\
var ps = new string[] {{ @\"{escaped}\" }};\n\
var lines = new System.Collections.Generic.List<string>();\n\
foreach (var p in ps) {{\n\
  if (!System.IO.File.Exists(p)) {{ lines.Add(\"MISSING|\" + p); continue; }}\n\
  try {{ AssetDatabase.ImportPackage(p, false); lines.Add(\"QUEUED|\" + p + \"|\" + new System.IO.FileInfo(p).Length); }}\n\
  catch (System.Exception e) {{ lines.Add(\"ERROR|\" + p + \"|\" + e.Message.Replace(System.Environment.NewLine, \" \")); }}\n\
}}\n\
return string.Join(System.Environment.NewLine, lines.ToArray());"
        );

        let raw = match unity.csharp(&code).await {
            Ok(s) => s,
            Err(e) => {
                let msg = e.to_string();
                let low = msg.to_ascii_lowercase();
                let disconnected = low.contains("upstream")
                    || low.contains("http")
                    || low.contains("session")
                    || low.contains("connect")
                    || low.contains("timeout")
                    || low.contains("abort")
                    || low.contains("disconnect");
                if disconnected {
                    unknown += 1;
                    update_run_item(
                        &state.db,
                        run_item_id,
                        "unknown",
                        None,
                        Some(now_iso()),
                        Some(format!("UNKNOWN: {msg}")),
                        Some(json!({
                            "phase": "importing",
                            "possible_side_effect": true,
                            "stagedPath": staged_path_str,
                            "policy": it.policy,
                            "relPath": it.rel_path,
                        })),
                    )
                    .await;
                } else {
                    failed += 1;
                    update_run_item(
                        &state.db,
                        run_item_id,
                        "failed",
                        None,
                        Some(now_iso()),
                        Some(msg),
                        Some(json!({
                            "phase": "importing",
                            "possible_side_effect": false,
                            "stagedPath": staged_path_str,
                            "policy": it.policy,
                            "relPath": it.rel_path,
                        })),
                    )
                    .await;
                }
                continue;
            }
        };

        let mut queued_lines = Vec::new();
        let mut failed_lines = Vec::new();
        if raw.trim() == "PROJECT_MISMATCH" {
            failed_lines.push("当前打开的 Unity 工程和导入计划不一致".to_string());
        }
        for line in raw.lines() {
            let mut parts = line.splitn(2, '|');
            let tag = parts.next().unwrap_or("");
            let rest = parts.next().unwrap_or("");
            match tag {
                "QUEUED" => queued_lines.push(rest.to_string()),
                "ERROR" | "MISSING" => failed_lines.push(rest.to_string()),
                _ => {}
            }
        }
        if !failed_lines.is_empty() {
            failed += 1;
            update_run_item(
                &state.db,
                run_item_id,
                "failed",
                None,
                Some(now_iso()),
                Some(failed_lines.join("; ")),
                Some(json!({
                    "phase": "importing",
                    "possible_side_effect": false,
                    "stagedPath": staged_path_str,
                    "raw": raw,
                    "policy": it.policy,
                    "relPath": it.rel_path,
                })),
            )
            .await;
            continue;
        }
        if queued_lines.is_empty() {
            unknown += 1;
            update_run_item(
                &state.db,
                run_item_id,
                "unknown",
                None,
                Some(now_iso()),
                Some("UNKNOWN: Unity 没有返回可识别的导入结果".to_string()),
                Some(json!({
                    "phase": "importing",
                    "possible_side_effect": true,
                    "stagedPath": staged_path_str,
                    "raw": raw,
                    "policy": it.policy,
                    "relPath": it.rel_path,
                })),
            )
            .await;
            continue;
        }

        update_run_item(
            &state.db,
            run_item_id,
            "import_command_completed",
            None,
            None,
            None,
            Some(json!({
                "stagedPath": staged_path_str,
                "queued": queued_lines,
                "raw": raw,
            })),
        )
        .await;
        update_run_item(&state.db, run_item_id, "verifying", None, None, None, None).await;

        if is_import_run_cancelled(&state.db, run_id).await {
            cancelled += 1;
            update_run_item(
                &state.db,
                run_item_id,
                "cancelled",
                None,
                Some(now_iso()),
                Some("CANCELLED: user cancelled".to_string()),
                Some(json!({ "phase": "verifying", "possible_side_effect": true })),
            )
            .await;
            continue;
        }

        tokio::time::sleep(Duration::from_millis(1800)).await;
        if !unity.session_healthy().await {
            unknown += 1;
            update_run_item(
                &state.db,
                run_item_id,
                "unknown",
                None,
                Some(now_iso()),
                Some("UNKNOWN: Unity 会话在导入命令发出后断开（可能已产生副作用）".to_string()),
                Some(json!({
                    "phase": "verifying",
                    "possible_side_effect": true,
                    "stagedPath": staged_path_str,
                    "policy": it.policy,
                    "relPath": it.rel_path,
                })),
            )
            .await;
            continue;
        }

        let errs = unity.read_console_errors(20).await;
        console_all.extend(errs.iter().cloned());

        // Verify GUID coverage (retry scan once if Unity is still refreshing)
        let mut cov = verify_guid_coverage(
            state.db.clone(),
            plan.project_path.clone(),
            staged_path.clone(),
            it.asset_id,
        )
        .await;
        if cov.found == 0 && cov.expected > 0 {
            tokio::time::sleep(Duration::from_millis(2000)).await;
            cov = verify_guid_coverage(
                state.db.clone(),
                plan.project_path.clone(),
                staged_path.clone(),
                it.asset_id,
            )
            .await;
        }

        if cov.expected == 0 {
            unknown += 1;
            update_run_item(
                &state.db,
                run_item_id,
                "unknown",
                None,
                Some(now_iso()),
                Some("UNKNOWN: 没有可验证的期望 GUID".to_string()),
                Some(json!({
                    "phase": "verifying",
                    "possible_side_effect": true,
                    "stagedPath": staged_path_str,
                    "consoleErrors": errs,
                    "policy": it.policy,
                    "relPath": it.rel_path,
                })),
            )
            .await;
            continue;
        }

        checked_total += cov.checked;
        expected_total += cov.expected;
        scopes.push(cov.scope);

        let detail = json!({
            "stagedPath": staged_path_str,
            "consoleErrors": errs,
            "verificationScope": cov.scope,
            "checked": cov.checked,
            "expected": cov.expected,
            "found": cov.found,
            "missing": cov.missing,
            "missingGuids": cov.missing_guids,
            "policy": it.policy,
            "relPath": it.rel_path,
            "locations": cov.locations,
        });
        let item_status = if cov.missing == 0 && errs.is_empty() {
            verified += 1;
            "verified"
        } else {
            partial += 1;
            "partial_success"
        };
        update_run_item(
            &state.db,
            run_item_id,
            item_status,
            None,
            Some(now_iso()),
            None,
            Some(detail),
        )
        .await;

        let db_imp = state.db.clone();
        let imp_item_id = plan.item_id;
        let imp_asset_id = it.asset_id;
        let _ = tokio::task::spawn_blocking(move || {
            if let Ok(conn) = db_imp.conn() {
                let _ = conn.execute(
                    "INSERT INTO project_imports(project_id, item_id, asset_id, imported_at, note) \
                     VALUES (?1, ?2, ?3, ?4, ?5) \
                     ON CONFLICT(project_id, item_id, IFNULL(asset_id, 0)) \
                     DO UPDATE SET imported_at = excluded.imported_at",
                    params![
                        project_id,
                        imp_item_id,
                        imp_asset_id,
                        now_iso(),
                        "auto-import"
                    ],
                );
            }
        })
        .await;
    }

    // Finalize run & plan + cleanup staged files
    let was_cancelled = is_import_run_cancelled(&state.db, run_id).await;
    let final_status = if was_cancelled {
        "cancelled"
    } else if unknown > 0 {
        "unknown"
    } else if failed == total {
        "failed"
    } else if verified == total {
        "verified"
    } else {
        "partial_success"
    };
    let verification_scope: Option<&str> = if scopes.is_empty() {
        None
    } else if scopes.contains(&"sampled") {
        Some("sampled")
    } else {
        Some("all")
    };
    let plan_status = if matches!(final_status, "verified" | "partial_success") {
        "executed"
    } else {
        final_status
    };
    let summary = json!({
        "total": total,
        "verified": verified,
        "partial_success": partial,
        "failed": failed,
        "unknown": unknown,
        "cancelled": cancelled,
        "verificationScope": verification_scope,
        "checked": checked_total,
        "expected": expected_total,
        "phase": if was_cancelled { "cancelled" } else { "done" },
    });
    let console_trimmed: Vec<String> = console_all.into_iter().take(100).collect();

    let db_fin = state.db.clone();
    let final_status_s = final_status.to_string();
    let plan_status_s = plan_status.to_string();
    let scope_opt = verification_scope.map(|s| s.to_string());
    let summary_s = summary.to_string();
    let console_s = serde_json::to_string(&console_trimmed).unwrap_or_else(|_| "[]".to_string());
    let staging_dir_s = staging_dir.to_string_lossy().to_string();
    let should_clean = matches!(final_status, "verified" | "partial_success");

    tokio::task::spawn_blocking(move || {
        let Ok(conn) = db_fin.conn() else { return };
        let t = now_iso();
        let _ = conn.execute(
            "UPDATE import_runs SET status = ?1, finished_at = ?2, console_errors = ?3, \
             verification_scope = ?4, checked_count = ?5, expected_count = ?6, summary_json = ?7 \
             WHERE id = ?8",
            params![
                final_status_s,
                t,
                console_s,
                scope_opt,
                checked_total as i64,
                expected_total as i64,
                summary_s,
                run_id,
            ],
        );
        let _ = conn.execute(
            "UPDATE import_plans SET status = ?1 WHERE id = ?2",
            params![plan_status_s, run_plan_id],
        );
        let staged_rows: Vec<(i64, String)> = conn
            .prepare("SELECT id, path FROM staging_files WHERE run_id = ?1 AND state = 'in_use'")
            .ok()
            .and_then(|mut s| {
                s.query_map([run_id], |r| Ok((r.get(0)?, r.get(1)?)))
                    .ok()
                    .map(|it| it.filter_map(|r| r.ok()).collect())
            })
            .unwrap_or_default();
        for (sid, spath) in staged_rows {
            if should_clean {
                if is_sub_path(&staging_dir_s, &spath) {
                    let _ = std::fs::remove_file(&spath);
                }
                let _ = conn.execute(
                    "UPDATE staging_files SET state = 'cleaned', last_used_at = ?1 WHERE id = ?2",
                    params![t, sid],
                );
            } else {
                let _ = conn.execute(
                    "UPDATE staging_files SET state = 'stale', last_used_at = ?1 WHERE id = ?2",
                    params![t, sid],
                );
            }
        }
    })
    .await
    .map_err(|e| e.to_string())?;

    Ok(json!({
        "runId": run_id,
        "planId": run_plan_id,
        "status": final_status,
        "total": total,
        "verified": verified,
        "partial_success": partial,
        "failed": failed,
        "unknown": unknown,
        "cancelled": cancelled,
    }))
}

async fn set_import_plan_status(db: &av_db::pool::DbPool, plan_id: i64, status: &str) {
    let db = db.clone();
    let status = status.to_string();
    let _ = tokio::task::spawn_blocking(move || {
        if let Ok(conn) = db.conn() {
            let _ = conn.execute(
                "UPDATE import_plans SET status = ?1 WHERE id = ?2",
                params![status, plan_id],
            );
        }
    })
    .await;
}

async fn is_import_run_cancelled(db: &av_db::pool::DbPool, run_id: i64) -> bool {
    let db = db.clone();
    tokio::task::spawn_blocking(move || {
        db.conn()
            .ok()
            .and_then(|conn| {
                conn.query_row(
                    "SELECT status FROM import_runs WHERE id = ?1",
                    [run_id],
                    |r| r.get::<_, String>(0),
                )
                .ok()
            })
            .as_deref()
            == Some("cancelled")
    })
    .await
    .unwrap_or(false)
}

async fn update_run_item(
    db: &av_db::pool::DbPool,
    run_item_id: i64,
    status: &str,
    started_at: Option<String>,
    finished_at: Option<String>,
    error: Option<String>,
    detail: Option<Value>,
) {
    let db = db.clone();
    let status = status.to_string();
    let detail_s = detail.map(|v| v.to_string());
    let _ = tokio::task::spawn_blocking(move || {
        let Ok(conn) = db.conn() else { return };
        let _ = conn.execute(
            "UPDATE import_run_items \
             SET status = ?1, \
                 started_at = COALESCE(?2, started_at), \
                 finished_at = COALESCE(?3, finished_at), \
                 error = COALESCE(?4, error), \
                 detail_json = COALESCE(?5, detail_json) \
             WHERE id = ?6",
            params![status, started_at, finished_at, error, detail_s, run_item_id],
        );
    })
    .await;
}

fn sanitize_staged_filename(raw_name: &str, rel_path: &str) -> String {
    let hash8 = &sha256_text(rel_path)[..8];
    let base = basename_str(if raw_name.trim().is_empty() {
        rel_path
    } else {
        raw_name
    });
    let mut safe: String = base
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || matches!(c, '.' | '-' | '_') {
                c
            } else {
                '_'
            }
        })
        .collect();
    if safe.is_empty() {
        safe = "package.unitypackage".to_string();
    }
    if safe.to_ascii_lowercase().ends_with(".unitypackage") {
        let split = safe.len() - ".unitypackage".len();
        format!("{}-{hash8}{}", &safe[..split], &safe[split..])
    } else {
        format!("{safe}-{hash8}.unitypackage")
    }
}

fn register_staging_file(
    db: &av_db::pool::DbPool,
    dest: &Path,
    plan_id: i64,
    run_id: i64,
    job_id: i64,
) {
    let Ok(conn) = db.conn() else { return };
    let path_str = dest.to_string_lossy().to_string();
    let p_norm = path_key(&path_str);
    let size = std::fs::metadata(dest).map(|m| m.len() as i64).unwrap_or(0);
    let t = now_iso();
    let _ = conn.execute(
        "INSERT INTO staging_files(path_norm, path, size, plan_id, run_id, job_id, state, created_at, last_used_at) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'in_use', ?7, ?7) \
         ON CONFLICT(path_norm) DO UPDATE SET \
           size = excluded.size, plan_id = excluded.plan_id, run_id = excluded.run_id, \
           job_id = excluded.job_id, state = 'in_use', last_used_at = excluded.last_used_at, \
           cleanup_error = NULL",
        params![p_norm, path_str, size, plan_id, run_id, job_id, t],
    );
}

#[allow(clippy::too_many_arguments)]
fn stage_unit_package_sync(
    db: &av_db::pool::DbPool,
    staging_dir: &Path,
    asset_id: i64,
    asset_path: &str,
    asset_container: &str,
    rel_path: &str,
    unit_name: &str,
    plan_id: i64,
    run_id: i64,
    job_id: i64,
) -> Result<PathBuf, String> {
    if asset_container == "unitypackage" || rel_path.trim().is_empty() {
        let p = PathBuf::from(asset_path);
        if !p.is_file() {
            return Err(format!("文件不存在：{asset_path}"));
        }
        return Ok(p);
    }

    let parts: Vec<&str> = rel_path
        .split("::")
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .collect();
    if parts.is_empty() {
        return Err("缺少包内素材路径".to_string());
    }

    let dest_dir = staging_dir.join(asset_id.to_string());
    std::fs::create_dir_all(&dest_dir).map_err(|e| format!("创建 staging 目录失败：{e}"))?;
    let dest = dest_dir.join(sanitize_staged_filename(unit_name, rel_path));

    if is_archive_container(asset_container) {
        if parts.len() == 1 {
            extract_archive_entry_to_file(Path::new(asset_path), parts[0], &dest, MAX_PACKAGE_BYTES)
                .map_err(|e| e.to_string())?;
        } else {
            let tmp = tempfile::tempdir().map_err(|e| format!("创建临时目录失败：{e}"))?;
            let mut cur_archive = PathBuf::from(asset_path);
            for (idx, part) in parts.iter().enumerate() {
                if idx + 1 == parts.len() {
                    extract_archive_entry_to_file(&cur_archive, part, &dest, MAX_PACKAGE_BYTES)
                        .map_err(|e| e.to_string())?;
                } else {
                    let layer_ext = Path::new(part)
                        .extension()
                        .and_then(|s| s.to_str())
                        .map(|s| s.to_ascii_lowercase())
                        .filter(|e| matches!(e.as_str(), "zip" | "rar" | "7z"))
                        .unwrap_or_else(|| "zip".to_string());
                    let next_path = tmp.path().join(format!("layer-{idx}.{layer_ext}"));
                    extract_archive_entry_to_file(&cur_archive, part, &next_path, MAX_PACKAGE_BYTES)
                        .map_err(|e| e.to_string())?;
                    cur_archive = next_path;
                }
            }
        }
        register_staging_file(db, &dest, plan_id, run_id, job_id);
        return Ok(dest);
    }

    Err(format!("不支持的容器类型：{asset_container}"))
}

fn parse_meta_guid(meta_path: &Path) -> Option<String> {
    let mut file = std::fs::File::open(meta_path).ok()?;
    let mut buf = [0u8; 512];
    let n = file.read(&mut buf).ok()?;
    let text = String::from_utf8_lossy(&buf[..n]);
    for line in text.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("guid:") {
            let g = rest.trim();
            if g.len() == 32 && g.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Some(g.to_ascii_lowercase());
            }
        }
    }
    None
}

fn scan_project_meta_guids(project_path: &str) -> HashMap<String, String> {
    let assets_dir = Path::new(project_path).join("Assets");
    let mut map = HashMap::new();
    if !assets_dir.is_dir() {
        return map;
    }
    let root = Path::new(project_path);
    for entry in walkdir::WalkDir::new(&assets_dir)
        .max_depth(12)
        .follow_links(false)
        .into_iter()
        .filter_entry(|e| {
            if e.file_type().is_dir() {
                let name = e.file_name().to_string_lossy().to_ascii_lowercase();
                return !matches!(
                    name.as_str(),
                    "library" | "temp" | "obj" | "logs" | ".git" | ".svn" | "node_modules"
                );
            }
            true
        })
        .flatten()
    {
        if !entry.file_type().is_file() {
            continue;
        }
        let name = entry.file_name().to_string_lossy();
        if !name.to_ascii_lowercase().ends_with(".meta") {
            continue;
        }
        let Ok(rel) = entry.path().strip_prefix(root) else {
            continue;
        };
        let rel_str = rel.to_string_lossy().replace('\\', "/");
        if rel_str.len() <= 5 {
            continue;
        }
        let asset_rel = &rel_str[..rel_str.len() - 5];
        if let Some(guid) = parse_meta_guid(entry.path()) {
            map.insert(guid, asset_rel.to_string());
        }
    }
    map
}

async fn verify_guid_coverage(
    db: av_db::pool::DbPool,
    project_path: String,
    staged_path: PathBuf,
    asset_id: i64,
) -> CoverageResult {
    tokio::task::spawn_blocking(move || {
        let mut expected_set: Vec<String> = Vec::new();
        let mut seen: HashSet<String> = HashSet::new();

        if let Ok(assets) = list_unitypackage_assets(&staged_path) {
            for a in assets {
                let g = a.guid.trim().to_ascii_lowercase();
                if g.len() == 32 && g.bytes().all(|b| b.is_ascii_hexdigit()) && seen.insert(g.clone()) {
                    expected_set.push(g);
                }
            }
        }
        if expected_set.is_empty() {
            if let Ok(conn) = db.conn() {
                if let Ok(mut stmt) = conn.prepare(
                    "SELECT LOWER(guid) FROM unitypackage_assets WHERE asset_id = ?1",
                ) {
                    if let Ok(rows) = stmt.query_map([asset_id], |r| r.get::<_, String>(0)) {
                        for g in rows.flatten() {
                            let g = g.trim().to_ascii_lowercase();
                            if g.len() == 32
                                && g.bytes().all(|b| b.is_ascii_hexdigit())
                                && seen.insert(g.clone())
                            {
                                expected_set.push(g);
                            }
                        }
                    }
                }
            }
        }

        let expected = expected_set.len();
        if expected == 0 {
            return CoverageResult {
                scope: "all",
                expected: 0,
                checked: 0,
                found: 0,
                missing: 0,
                missing_guids: Vec::new(),
                locations: Vec::new(),
            };
        }

        let scope = if expected <= VERIFY_SAMPLE_LIMIT {
            "all"
        } else {
            "sampled"
        };
        let list = &expected_set[..expected.min(VERIFY_SAMPLE_LIMIT)];
        let guid_map = scan_project_meta_guids(&project_path);

        let mut missing_guids = Vec::new();
        let mut loc_pairs: Vec<(String, String)> = Vec::new();
        for g in list {
            match guid_map.get(g) {
                Some(p) => loc_pairs.push((g.clone(), p.clone())),
                None => missing_guids.push(g.clone()),
            }
        }
        let rank = |p: &str| {
            let low = p.to_ascii_lowercase();
            if low.ends_with(".prefab") {
                0
            } else if p.rsplit('/').next().unwrap_or(p).contains('.') {
                1
            } else {
                2
            }
        };
        loc_pairs.sort_by(|a, b| rank(&a.1).cmp(&rank(&b.1)).then_with(|| a.1.cmp(&b.1)));
        let locations: Vec<Value> = loc_pairs
            .into_iter()
            .take(50)
            .map(|(g, p)| json!({ "guid": g, "path": p }))
            .collect();

        let checked = list.len();
        let missing = missing_guids.len();
        let found = checked.saturating_sub(missing);
        missing_guids.truncate(50);

        CoverageResult {
            scope,
            expected,
            checked,
            found,
            missing,
            missing_guids,
            locations,
        }
    })
    .await
    .unwrap_or(CoverageResult {
        scope: "all",
        expected: 0,
        checked: 0,
        found: 0,
        missing: 0,
        missing_guids: Vec::new(),
        locations: Vec::new(),
    })
}
