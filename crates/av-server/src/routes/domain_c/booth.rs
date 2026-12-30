use super::common::{
    create_item, get_item_by_source, is_valid_booth_id, load_item_detail_json, log_audit,
    parse_booth_url, parse_positive_id, parse_price_yen, sha256_text,
};
use crate::error::{ApiError, ApiResult};
use crate::middleware::authorize_booth_extension;
use crate::state::AppState;
use av_core::booth::BoothItemMeta;
use av_core::error::AppError;
use av_db::repo::now_iso;
use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use rusqlite::{params, OptionalExtension};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};

const BOOTH_PROTOCOL: &str = "booth-status-v1";

const VALID_SOURCE_SITES: &[&str] = &["booth", "gumroad", "unity_asset_store", "itch", "other", "local"];

const WILL_CHANGE: &[&str] = &[
    "source_site", "source_item_id", "source_url", "canonical_url", "source_gone",
    "last_checked_at", "updated_at", "source_snapshot", "audit",
];

const WILL_PRESERVE: &[&str] = &[
    "title", "title_ja", "shop_name", "shop_subdomain", "author", "price_text", "price_yen",
    "purchased", "purchased_at", "published_at", "category_name", "category_parent", "description",
    "adult", "status", "rating", "favorite", "notes", "cover_image_id", "compat_declared_count",
    "id_confidence", "id_match_method", "cat_id", "cat_sub_id", "cat_source", "cat_confidence",
    "cat_reason", "cat_evidence", "cat_assigned_at", "cat_suggest_id", "cat_suggest_sub_id",
    "cat_suggest_confidence", "cat_suggest_reason", "cat_suggest_evidence", "cat_suggest_at",
    "assets", "tags", "images", "avatars", "collections",
];

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/api/booth-extension/ping", get(ext_ping))
        .route("/api/booth-extension/status", post(ext_status))
        .route("/api/booth-extension/inbox", post(ext_inbox))
        .route("/api/booth-extension/open", post(ext_open))
        .route("/api/booth/peek", get(booth_peek))
        .route("/api/items/{id}/booth-correction/preview", post(correction_preview))
        .route("/api/items/{id}/booth-correction/confirm", post(correction_confirm))
        .route("/api/booth-updates", get(booth_updates))
}

fn no_store_json(status: StatusCode, body: Value) -> Response {
    (
        status,
        [(header::CACHE_CONTROL, "no-store")],
        Json(body),
    )
        .into_response()
}

fn no_store_err(err: ApiError) -> Response {
    let mut resp = err.into_response();
    resp.headers_mut().insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("no-store"),
    );
    resp
}

async fn ext_ping(State(state): State<AppState>, headers: HeaderMap) -> Response {
    if let Err(e) = authorize_booth_extension(&state, &headers, false) {
        return no_store_err(e);
    }
    let res: ApiResult<(i64, i64)> = (|| {
        let conn = state.db.conn()?;
        let row = conn.query_row(
            "SELECT COUNT(*), COALESCE(SUM(CASE WHEN source_site = 'booth' THEN 1 ELSE 0 END), 0) \
             FROM items WHERE status <> 'trashed'",
            [],
            |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)),
        )?;
        Ok(row)
    })();
    match res {
        Ok((total_items, booth_items)) => no_store_json(
            StatusCode::OK,
            json!({
                "protocol": BOOTH_PROTOCOL,
                "ok": true,
                "totalItems": total_items,
                "boothItems": booth_items,
            }),
        ),
        Err(e) => no_store_err(e),
    }
}

async fn ext_status(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Option<Json<Value>>,
) -> Response {
    if let Err(e) = authorize_booth_extension(&state, &headers, true) {
        return no_store_err(e);
    }
    let raw_ids = body
        .as_ref()
        .and_then(|Json(v)| v.get("itemIds"))
        .and_then(|v| v.as_array());
    let Some(arr) = raw_ids else {
        return no_store_err(ApiError(AppError::invalid("每次查询需提供 1 到 100 个 BOOTH 商品编号")));
    };
    if arr.is_empty() || arr.len() > 100 {
        return no_store_err(ApiError(AppError::invalid("每次查询需提供 1 到 100 个 BOOTH 商品编号")));
    }
    let mut ids = Vec::with_capacity(arr.len());
    let mut seen = HashSet::new();
    for item in arr {
        let Some(s) = item.as_str() else {
            return no_store_err(ApiError(AppError::invalid("每次查询需提供 1 到 100 个 BOOTH 商品编号")));
        };
        if !is_valid_booth_id(s) {
            return no_store_err(ApiError(AppError::invalid("每次查询需提供 1 到 100 个 BOOTH 商品编号")));
        }
        if seen.insert(s.to_string()) {
            ids.push(s.to_string());
        }
    }

    let lookup: ApiResult<HashMap<String, bool>> = (|| {
        let conn = state.db.conn()?;
        let placeholders = std::iter::repeat_n("?", ids.len()).collect::<Vec<_>>().join(",");
        let sql = format!(
            "SELECT i.source_item_id, \
                    MAX(CASE WHEN a.status = 'present' THEN 1 ELSE 0 END) AS has_local \
             FROM items i \
             LEFT JOIN assets a ON a.item_id = i.id AND a.status <> 'trashed' \
             WHERE i.source_site = 'booth' AND i.status <> 'trashed' AND i.source_item_id IN ({placeholders}) \
             GROUP BY i.source_item_id"
        );
        let mut stmt = conn.prepare(&sql)?;
        let params_refs: Vec<&dyn rusqlite::ToSql> =
            ids.iter().map(|s| s as &dyn rusqlite::ToSql).collect();
        let mut map = HashMap::new();
        let mut rows = stmt.query(params_refs.as_slice())?;
        while let Some(r) = rows.next()? {
            let sid: String = r.get(0)?;
            let has_local: i64 = r.get(1)?;
            map.insert(sid, has_local == 1);
        }
        Ok(map)
    })();

    match lookup {
        Ok(found) => {
            let mut items_map = serde_json::Map::new();
            for id in ids {
                let in_lib = found.contains_key(&id);
                let has_local = found.get(&id).copied().unwrap_or(false);
                items_map.insert(id, json!({ "inLibrary": in_lib, "hasLocalFile": has_local }));
            }
            no_store_json(
                StatusCode::OK,
                json!({
                    "protocol": BOOTH_PROTOCOL,
                    "items": items_map,
                }),
            )
        }
        Err(e) => no_store_err(e),
    }
}

async fn ext_inbox(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Option<Json<Value>>,
) -> Response {
    if let Err(e) = authorize_booth_extension(&state, &headers, true) {
        return no_store_err(e);
    }
    let val = body.map(|Json(v)| v).unwrap_or(Value::Null);
    let item_id = val.get("itemId").and_then(|v| v.as_str()).unwrap_or("");
    let title = val.get("title").and_then(|v| v.as_str()).unwrap_or("");
    let trimmed_title = title.trim();
    if !is_valid_booth_id(item_id) || trimmed_title.is_empty() || title.chars().count() > 300 {
        return no_store_err(ApiError(AppError::invalid("需要有效的 BOOTH 商品编号和标题")));
    }

    let source_url = format!("https://booth.pm/items/{item_id}");
    let res: ApiResult<(StatusCode, Value)> = (|| {
        let conn = state.db.conn()?;
        if let Some(existing) = get_item_by_source(&conn, "booth", item_id)? {
            if existing.status == "trashed" {
                return Err(ApiError(AppError::new(
                    "TRASHED",
                    "该商品已在 AssetVault 回收站中，请先从回收站恢复",
                    409,
                )));
            }
            return Ok((
                StatusCode::OK,
                json!({ "created": false, "alreadyInLibrary": true }),
            ));
        }
        match create_item(
            &conn,
            None,
            trimmed_title,
            "booth",
            Some(item_id),
            Some(&source_url),
            Some(&source_url),
            "inbox",
        ) {
            Ok(id) => Ok((StatusCode::CREATED, json!({ "created": true, "itemId": id }))),
            Err(ApiError(app_err)) if app_err.message.contains("UNIQUE constraint") => {
                if let Some(racer) = get_item_by_source(&conn, "booth", item_id)? {
                    if racer.status == "trashed" {
                        return Err(ApiError(AppError::new(
                            "TRASHED",
                            "该商品已在 AssetVault 回收站中，请先从回收站恢复",
                            409,
                        )));
                    }
                    return Ok((
                        StatusCode::OK,
                        json!({ "created": false, "alreadyInLibrary": true }),
                    ));
                }
                Err(ApiError(app_err))
            }
            Err(e) => Err(e),
        }
    })();

    match res {
        Ok((status, payload)) => no_store_json(status, payload),
        Err(e) => no_store_err(e),
    }
}

async fn ext_open(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Option<Json<Value>>,
) -> Response {
    if let Err(e) = authorize_booth_extension(&state, &headers, true) {
        return no_store_err(e);
    }
    let item_id = body
        .as_ref()
        .and_then(|Json(v)| v.get("itemId"))
        .and_then(|v| v.as_str())
        .unwrap_or("");
    if !is_valid_booth_id(item_id) {
        return no_store_err(ApiError(AppError::invalid("需要有效的 BOOTH 商品编号")));
    }
    let res: ApiResult<Value> = (|| {
        let conn = state.db.conn()?;
        let item = get_item_by_source(&conn, "booth", item_id)?;
        let Some(item) = item.filter(|i| i.status != "trashed") else {
            return Err(ApiError(AppError::not_found("AssetVault 中找不到该 BOOTH 商品")));
        };
        Ok(json!({ "itemId": item.id }))
    })();
    match res {
        Ok(payload) => no_store_json(StatusCode::OK, payload),
        Err(e) => no_store_err(e),
    }
}

#[derive(Deserialize)]
struct PeekQuery {
    url: Option<String>,
}

fn meta_files_json(meta: &BoothItemMeta) -> Vec<Value> {
    meta.files
        .iter()
        .map(|f| {
            json!({
                "name": f.name,
                "url": f.url.clone().unwrap_or_default(),
                "file_size": f.size_text,
                "size": f.size_text,
            })
        })
        .collect()
}

async fn booth_peek(
    State(state): State<AppState>,
    Query(q): Query<PeekQuery>,
) -> ApiResult<Json<Value>> {
    let url = q.url.unwrap_or_default();
    let parsed = parse_booth_url(&url)
        .ok_or_else(|| ApiError(AppError::invalid("不是有效的 BOOTH 链接")))?;
    let meta = state.booth.fetch_item(&parsed.item_id).await?;
    let in_library = {
        let conn = state.db.conn()?;
        if let Some(existing) = get_item_by_source(&conn, "booth", &meta.item_id)? {
            if existing.status != "trashed" {
                let asset_count: i64 = conn
                    .query_row(
                        "SELECT COUNT(*) FROM assets WHERE item_id = ?1 AND status <> 'trashed'",
                        [existing.id],
                        |r| r.get(0),
                    )
                    .unwrap_or(0);
                Some(json!({
                    "id": existing.id,
                    "itemId": existing.id,
                    "title": existing.title,
                    "status": existing.status,
                    "assetCount": asset_count,
                }))
            } else {
                None
            }
        } else {
            None
        }
    };

    let price_yen = parse_price_yen(meta.price.as_deref());
    let description: String = meta.description.clone().unwrap_or_default().chars().take(2000).collect();
    let shop = meta.shop_name.as_ref().map(|name| {
        json!({
            "name": name,
            "subdomain": "",
        })
    });
    let category = meta.category_name.as_ref().map(|name| {
        json!({
            "name": name,
            "parent": Value::Null,
        })
    });
    let tags: Vec<Value> = meta.tags.iter().map(|t| json!({ "name": t })).collect();
    let images: Vec<Value> = meta
        .images
        .iter()
        .map(|u| json!({ "original": u, "resized": u }))
        .collect();
    let files = meta_files_json(&meta);
    let variations = if files.is_empty() {
        vec![]
    } else {
        vec![json!({
            "id": 0,
            "price": price_yen.unwrap_or(0),
            "name": Value::Null,
            "files": files,
        })]
    };

    Ok(Json(json!({
        "itemId": meta.item_id,
        "title": meta.title,
        "description": description,
        "priceText": meta.price,
        "priceYen": price_yen,
        "publishedAt": Value::Null,
        "isAdult": false,
        "url": meta.canonical_url,
        "canonicalUrl": parsed.canonical_url,
        "shop": shop,
        "tags": tags,
        "category": category,
        "images": images,
        "variations": variations,
        "files": files,
        "inLibrary": in_library,
    })))
}

fn binding_json(row: &super::common::ItemBrief) -> Value {
    json!({
        "sourceSite": row.source_site,
        "sourceItemId": row.source_item_id,
        "sourceUrl": row.source_url,
        "canonicalUrl": row.canonical_url,
        "sourceGone": row.source_gone,
    })
}

fn get_item_brief_by_id(conn: &rusqlite::Connection, item_id: i64) -> ApiResult<Option<super::common::ItemBrief>> {
    let row = conn
        .query_row(
            "SELECT id, title, status, source_site, source_item_id, source_url, canonical_url, source_gone \
             FROM items WHERE id = ?1",
            [item_id],
            |r| {
                Ok(super::common::ItemBrief {
                    id: r.get(0)?,
                    title: r.get(1)?,
                    status: r.get(2)?,
                    source_site: r.get(3)?,
                    source_item_id: r.get(4)?,
                    source_url: r.get(5)?,
                    canonical_url: r.get(6)?,
                    source_gone: r.get::<_, i64>(7)? != 0,
                })
            },
        )
        .optional()?;
    Ok(row)
}

fn require_only_keys(obj: &serde_json::Map<String, Value>, allowed: &[&str]) -> ApiResult<()> {
    for k in obj.keys() {
        if !allowed.contains(&k.as_str()) {
            return Err(ApiError(AppError::invalid(format!("未知字段: {k}"))));
        }
    }
    Ok(())
}

async fn correction_preview(
    State(state): State<AppState>,
    Path(id_raw): Path<String>,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    let item_id = parse_positive_id(&id_raw, "item id")?;
    let obj = body
        .as_object()
        .ok_or_else(|| ApiError(AppError::invalid("请求体必须是对象")))?;
    require_only_keys(obj, &["url"])?;
    let url = obj
        .get("url")
        .and_then(|v| v.as_str())
        .ok_or_else(|| ApiError(AppError::invalid("url 必须是字符串")))?;
    let parsed = parse_booth_url(url).ok_or_else(|| {
        ApiError(
            AppError::invalid("不是有效的 BOOTH 链接")
                .with_details(json!({ "code": "BOOTH_CORRECTION_INVALID_URL" })),
        )
    })?;
    let current = {
        let conn = state.db.conn()?;
        get_item_brief_by_id(&conn, item_id)?.ok_or_else(|| {
            ApiError(
                AppError::not_found(format!("条目不存在: {item_id}"))
                    .with_details(json!({ "code": "BOOTH_CORRECTION_ITEM_NOT_FOUND" })),
            )
        })?
    };
    let meta = state.booth.fetch_item(&parsed.item_id).await?;
    let conflict = {
        let conn = state.db.conn()?;
        get_item_by_source(&conn, "booth", &parsed.item_id)?
            .filter(|o| o.id != item_id)
            .map(|o| json!({ "itemId": o.id, "title": o.title }))
    };
    let price_yen = parse_price_yen(meta.price.as_deref());
    let target = json!({
        "itemId": meta.item_id,
        "url": meta.canonical_url,
        "canonicalUrl": parsed.canonical_url,
        "title": meta.title,
        "shop": meta.shop_name.as_ref().map(|n| json!({ "name": n, "subdomain": "" })),
        "priceText": meta.price,
        "priceYen": price_yen,
        "publishedAt": Value::Null,
        "isAdult": false,
        "category": meta.category_name.as_ref().map(|n| json!({ "name": n, "parent": Value::Null })),
        "tags": meta.tags,
        "imageCount": meta.images.len(),
        "fileCount": meta.files.len(),
    });
    Ok(Json(json!({
        "itemId": item_id,
        "current": binding_json(&current),
        "target": target,
        "willChange": WILL_CHANGE,
        "willPreserve": WILL_PRESERVE,
        "conflict": conflict,
    })))
}

async fn correction_confirm(
    State(state): State<AppState>,
    Path(id_raw): Path<String>,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    let item_id = parse_positive_id(&id_raw, "item id")?;
    let obj = body
        .as_object()
        .ok_or_else(|| ApiError(AppError::invalid("请求体必须是对象")))?;
    require_only_keys(
        obj,
        &[
            "url",
            "expectedSourceSite",
            "expectedSourceItemId",
            "expectedSourceUrl",
            "expectedTargetItemId",
            "confirm",
        ],
    )?;
    let url = obj
        .get("url")
        .and_then(|v| v.as_str())
        .ok_or_else(|| ApiError(AppError::invalid("url 必须是字符串")))?;
    let expected_site = match obj.get("expectedSourceSite") {
        Some(Value::Null) => None,
        Some(Value::String(s)) if VALID_SOURCE_SITES.contains(&s.as_str()) => Some(s.as_str()),
        _ => return Err(ApiError(AppError::invalid("expectedSourceSite 非法"))),
    };
    let expected_source_item_id = match obj.get("expectedSourceItemId") {
        Some(Value::Null) => None,
        Some(Value::String(s)) => Some(s.as_str()),
        _ => return Err(ApiError(AppError::invalid("expectedSourceItemId 必须是字符串或 null"))),
    };
    let expected_source_url = match obj.get("expectedSourceUrl") {
        Some(Value::Null) => None,
        Some(Value::String(s)) => Some(s.as_str()),
        _ => return Err(ApiError(AppError::invalid("expectedSourceUrl 必须是字符串或 null"))),
    };
    let expected_target_item_id = obj
        .get("expectedTargetItemId")
        .and_then(|v| v.as_str())
        .ok_or_else(|| ApiError(AppError::invalid("expectedTargetItemId 必须是字符串")))?;
    if obj.get("confirm").and_then(|v| v.as_bool()) != Some(true) {
        return Err(ApiError(AppError::invalid("confirm 必须为 true")));
    }

    let parsed = parse_booth_url(url).ok_or_else(|| {
        ApiError(
            AppError::invalid("不是有效的 BOOTH 链接")
                .with_details(json!({ "code": "BOOTH_CORRECTION_INVALID_URL" })),
        )
    })?;
    if expected_target_item_id != parsed.item_id {
        return Err(ApiError(
            AppError::conflict("目标商品号不一致").with_details(json!({
                "code": "BOOTH_CORRECTION_TARGET_MISMATCH",
                "expectedTargetItemId": expected_target_item_id,
                "actualTargetItemId": parsed.item_id,
            })),
        ));
    }

    let meta = state.booth.fetch_item(&parsed.item_id).await?;
    if meta.item_id != parsed.item_id {
        return Err(ApiError(
            AppError::conflict("目标商品号不一致").with_details(json!({
                "code": "BOOTH_CORRECTION_TARGET_MISMATCH",
                "expectedTargetItemId": expected_target_item_id,
                "actualTargetItemId": meta.item_id,
            })),
        ));
    }

    let tx_outcome: Result<(Value, Value), Json<Value>> = {
        let conn = state.db.conn()?;
        let tx = conn.unchecked_transaction()?;
        let current = get_item_brief_by_id(&tx, item_id)?.ok_or_else(|| {
            ApiError(
                AppError::not_found(format!("条目不存在: {item_id}"))
                    .with_details(json!({ "code": "BOOTH_CORRECTION_ITEM_NOT_FOUND" })),
            )
        })?;
        let actual_site = Some(current.source_site.as_str());
        let actual_sid = current.source_item_id.as_deref();
        let actual_url = current.source_url.as_deref();
        if actual_site != expected_site || actual_sid != expected_source_item_id || actual_url != expected_source_url {
            return Err(ApiError(
                AppError::conflict("来源绑定已变化，请重新预览").with_details(json!({
                    "code": "BOOTH_CORRECTION_STALE",
                    "expected": {
                        "sourceSite": expected_site,
                        "sourceItemId": expected_source_item_id,
                        "sourceUrl": expected_source_url,
                    },
                    "actual": {
                        "sourceSite": actual_site,
                        "sourceItemId": actual_sid,
                        "sourceUrl": actual_url,
                    },
                })),
            ));
        }

        if let Some(owner) = get_item_by_source(&tx, "booth", &parsed.item_id)? {
            if owner.id != item_id {
                return Err(ApiError(
                    AppError::conflict("目标 BOOTH 商品已被其他条目占用").with_details(json!({
                        "code": "BOOTH_CORRECTION_OCCUPIED",
                        "conflictItemId": owner.id,
                        "title": owner.title,
                    })),
                ));
            }
        }

        let prev_binding = binding_json(&current);
        let unchanged = current.source_site == "booth"
            && current.source_item_id.as_deref() == Some(parsed.item_id.as_str())
            && current.source_url.as_deref() == Some(parsed.canonical_url.as_str())
            && current.canonical_url.as_deref() == Some(parsed.canonical_url.as_str())
            && !current.source_gone;

        if unchanged {
            let item_detail = load_item_detail_json(&tx, item_id)?
                .ok_or_else(|| ApiError(AppError::not_found(format!("条目不存在: {item_id}"))))?;
            tx.commit()?;
            Err(Json(json!({
                "changed": false,
                "itemId": item_id,
                "previousBinding": prev_binding,
                "currentBinding": prev_binding,
                "item": item_detail,
            })))
        } else {
            let t = now_iso();
            tx.execute(
                "UPDATE items SET source_site='booth', source_item_id=?1, source_url=?2, canonical_url=?2, \
                 shop_name=COALESCE(shop_name, ?3), author=COALESCE(author, ?4), \
                 category_name=COALESCE(category_name, ?5), price_text=COALESCE(price_text, ?6), \
                 description=COALESCE(description, ?7), source_gone=0, last_checked_at=?8, updated_at=?8 WHERE id=?9",
                params![
                    parsed.item_id,
                    parsed.canonical_url,
                    meta.shop_name,
                    meta.author,
                    meta.category_name,
                    meta.price,
                    meta.description,
                    t,
                    item_id
                ],
            )
            .map_err(|e| {
                let msg = e.to_string();
                if msg.contains("UNIQUE") {
                    ApiError(AppError::conflict("目标 BOOTH 商品已被其他条目占用").with_details(json!({
                        "code": "BOOTH_CORRECTION_OCCUPIED"
                    })))
                } else {
                    ApiError::from(e)
                }
            })?;
            let after = get_item_brief_by_id(&tx, item_id)?
                .ok_or_else(|| ApiError(AppError::not_found(format!("条目不存在: {item_id}"))))?;
            let after_binding = binding_json(&after);
            log_audit(
                &tx,
                "item.booth_correction",
                "item",
                Some(&item_id.to_string()),
                Some(&prev_binding),
                Some(&after_binding),
            );
            let proj = json!({
                "itemId": meta.item_id,
                "url": meta.canonical_url,
                "title": meta.title,
                "priceText": meta.price,
                "images": meta.images,
                "files": meta.files.iter().map(|f| &f.name).collect::<Vec<_>>(),
            });
            let files_json = serde_json::to_string(
                &meta
                    .files
                    .iter()
                    .map(|f| json!({ "name": f.name, "size": f.size_text }))
                    .collect::<Vec<_>>(),
            )
            .unwrap_or_else(|_| "[]".to_string());
            let img_json = serde_json::to_string(&meta.images).unwrap_or_else(|_| "[]".to_string());
            tx.execute(
                "INSERT INTO source_snapshots(item_id, captured_at, provider, json_hash, files_json, price_text, image_urls_json) \
                 VALUES (?1, ?2, 'booth', ?3, ?4, ?5, ?6)",
                params![
                    item_id,
                    t,
                    sha256_text(&proj.to_string()),
                    files_json,
                    meta.price,
                    img_json,
                ],
            )?;
            tx.commit()?;
            Ok((prev_binding, after_binding))
        }
    };

    let (prev_binding, after_binding) = match tx_outcome {
        Ok(pair) => pair,
        Err(early_json) => return Ok(early_json),
    };

    // Automatically download BOOTH cover & gallery images for the newly linked BOOTH product.
    let img_stats =
        crate::routes::domain_a::items::download_booth_images_for_item(&state, item_id, &meta.images)
            .await;

    let item_detail = {
        let conn2 = state.db.conn()?;
        if !meta.tags.is_empty() {
            let _ = crate::routes::domain_a::common::attach_tags(&conn2, item_id, &meta.tags, "auto");
        }
        let _ = crate::routes::domain_a::classify::match_item_avatars_db(&conn2, item_id);
        let _ = crate::routes::domain_a::classify::apply_category_evidence(&conn2, item_id, true);
        let _ = crate::routes::domain_a::common::reindex_item_search(&conn2, item_id);
        load_item_detail_json(&conn2, item_id)?
            .ok_or_else(|| ApiError(AppError::not_found(format!("条目不存在: {item_id}"))))?
    };

    Ok(Json(json!({
        "changed": true,
        "itemId": item_id,
        "previousBinding": prev_binding,
        "currentBinding": after_binding,
        "imageStats": {
            "downloaded": img_stats.downloaded,
            "added": img_stats.added,
            "reused": img_stats.reused,
            "duplicates": img_stats.duplicates,
            "failed": img_stats.failed,
        },
        "item": item_detail,
    })))
}

#[derive(Deserialize)]
struct UpdatesQuery {
    limit: Option<i64>,
}

async fn booth_updates(
    State(state): State<AppState>,
    Query(q): Query<UpdatesQuery>,
) -> ApiResult<Json<Value>> {
    let limit = q.limit.unwrap_or(100).clamp(1, 250);
    let conn = state.db.conn()?;
    let mut stmt = conn.prepare(
        "SELECT u.id, u.item_id, i.title, i.source_item_id, u.detected_at, u.kind, u.detail_json, u.applied \
         FROM updates u JOIN items i ON i.id = u.item_id \
         WHERE i.source_site = 'booth' AND i.status <> 'trashed' \
         ORDER BY u.id DESC LIMIT ?1",
    )?;
    let updates: Vec<Value> = stmt
        .query_map([limit], |r| {
            Ok(json!({
                "id": r.get::<_, i64>(0)?,
                "itemId": r.get::<_, i64>(1)?,
                "title": r.get::<_, String>(2)?,
                "sourceItemId": r.get::<_, Option<String>>(3)?,
                "detectedAt": r.get::<_, String>(4)?,
                "kind": r.get::<_, String>(5)?,
                "detailJson": r.get::<_, Option<String>>(6)?,
                "applied": r.get::<_, i64>(7)?,
            }))
        })?
        .filter_map(|r| r.ok())
        .collect();
    Ok(Json(json!({ "updates": updates })))
}
