use super::query_all_json;
use crate::error::{ApiError, ApiResult};
use crate::state::AppState;
use av_core::error::AppError;
use av_db::repo::now_iso;
use axum::body::Body;
use axum::extract::{Query, State};
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::Router;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};

pub fn router() -> Router<AppState> {
    Router::new().route("/api/export/catalog", get(export_catalog))
}

fn quote_csv(val: &str) -> String {
    let mut text = val.to_string();
    if let Some(first) = text.chars().next() {
        if matches!(first, '=' | '+' | '-' | '@' | '\t' | '\r') {
            text.insert(0, '\'');
        }
    }
    format!("\"{}\"", text.replace('"', "\"\""))
}

fn json_val_to_csv_str(v: Option<&Value>) -> String {
    match v {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        Some(Value::Bool(b)) => if *b { "true" } else { "false" }.to_string(),
        Some(other) => other.to_string(),
    }
}

async fn export_catalog(
    State(state): State<AppState>,
    Query(q): Query<HashMap<String, String>>,
) -> ApiResult<Response> {
    let format = q.get("format").map(|s| s.as_str()).unwrap_or("json");
    let include = q.get("includeLocalPaths").map(|s| s.as_str()).unwrap_or("0");
    if format != "json" && format != "csv" {
        return Err(ApiError(AppError::invalid("format must be json or csv")));
    }
    if include != "0" && include != "1" {
        return Err(ApiError(AppError::invalid("includeLocalPaths must be 0 or 1")));
    }
    let include_local_paths = include == "1";
    let date = chrono::Utc::now().format("%Y-%m-%d").to_string();
    let disposition = format!("attachment; filename=\"assetvault-catalog-{date}.{format}\"");
    let conn = state.db.conn()?;

    if format == "csv" {
        let csv = build_csv(&conn, include_local_paths)?;
        return Ok(Response::builder()
            .status(StatusCode::OK)
            .header(header::CACHE_CONTROL, "no-store")
            .header(header::CONTENT_DISPOSITION, disposition)
            .header(header::CONTENT_TYPE, "text/csv; charset=utf-8")
            .body(Body::from(csv))
            .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response()));
    }

    let items = query_all_json(
        &conn,
        "SELECT id, uid, source_site AS sourceSite, source_item_id AS sourceItemId, \
         source_url AS sourceUrl, canonical_url AS canonicalUrl, title, title_ja AS titleJa, \
         shop_name AS shopName, author, price_text AS priceText, price_yen AS priceYen, \
         purchased, purchased_at AS purchasedAt, published_at AS publishedAt, \
         category_parent AS categoryParent, category_name AS categoryName, \
         cat_id AS categoryId, cat_sub_id AS subcategoryId, description, adult, status, \
         rating, favorite, notes, created_at AS createdAt, updated_at AS updatedAt \
         FROM items ORDER BY id",
        &[],
    )?;
    let asset_path_col = if include_local_paths { "path," } else { "" };
    let assets_sql = format!(
        "SELECT id, item_id AS itemId, kind, container, {asset_path_col} \
         size, mtime, sha256, sha256_state AS sha256State, status, discovered_by AS discoveredBy, \
         first_seen AS firstSeen, last_verified_at AS lastVerifiedAt \
         FROM assets ORDER BY item_id, id"
    );
    let assets = query_all_json(&conn, &assets_sql, &[])?;

    let img_path_cols = if include_local_paths {
        "file_path AS filePath, thumb_path AS thumbPath,"
    } else {
        ""
    };
    let images_sql = format!(
        "SELECT id, item_id AS itemId, role, origin, source_url AS sourceUrl, {img_path_cols} \
         width, height, bytes, sha256, position, created_at AS createdAt \
         FROM item_images ORDER BY item_id, position, id"
    );
    let images = query_all_json(&conn, &images_sql, &[])?;

    let root_path_col = if include_local_paths { "path," } else { "" };
    let roots_sql = format!("SELECT id, {root_path_col} mode, enabled, created_at AS createdAt FROM library_roots ORDER BY id");
    let roots = query_all_json(&conn, &roots_sql, &[])?;

    let av_path_col = if include_local_paths { "cover_path AS coverPath," } else { "" };
    let avatars_sql = format!(
        "SELECT id, name, kind, booth_item_id AS boothItemId, {av_path_col} \
         owned, sort, created_at AS createdAt, updated_at AS updatedAt FROM avatars ORDER BY id"
    );
    let avatars = query_all_json(&conn, &avatars_sql, &[])?;

    let avatar_aliases = query_all_json(
        &conn,
        "SELECT id, avatar_id AS avatarId, alias, lang, source FROM avatar_aliases ORDER BY avatar_id, id",
        &[],
    )?;
    let tags = query_all_json(
        &conn,
        "SELECT id, name, namespace, color, sort FROM tags ORDER BY namespace, name",
        &[],
    )?;
    let item_tags = query_all_json(
        &conn,
        "SELECT item_id AS itemId, tag_id AS tagId, source FROM item_tags ORDER BY item_id, tag_id",
        &[],
    )?;
    let item_avatars = query_all_json(
        &conn,
        "SELECT item_id AS itemId, avatar_id AS avatarId, match, confidence, evidence, source \
         FROM item_avatars ORDER BY item_id, avatar_id",
        &[],
    )?;

    let payload = json!({
        "format": "assetvault-catalog",
        "formatVersion": 1,
        "exportedAt": now_iso(),
        "includesLocalPaths": include_local_paths,
        "counts": {
            "items": items.len(),
            "assets": assets.len(),
            "images": images.len(),
            "avatars": avatars.len(),
            "tags": tags.len(),
        },
        "items": items,
        "assets": assets,
        "images": images,
        "roots": roots,
        "avatars": avatars,
        "avatarAliases": avatar_aliases,
        "tags": tags,
        "itemTags": item_tags,
        "itemAvatars": item_avatars,
    });
    let body = serde_json::to_string_pretty(&payload).map_err(|e| AppError::internal(e.to_string()))?;
    Ok(Response::builder()
        .status(StatusCode::OK)
        .header(header::CACHE_CONTROL, "no-store")
        .header(header::CONTENT_DISPOSITION, disposition)
        .header(header::CONTENT_TYPE, "application/json; charset=utf-8")
        .body(Body::from(body))
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response()))
}

fn build_csv(conn: &rusqlite::Connection, include_local_paths: bool) -> rusqlite::Result<String> {
    let item_rows = query_all_json(
        conn,
        "SELECT id, title, title_ja, source_site, source_item_id, source_url, author, \
         category_parent, category_name, status, favorite FROM items ORDER BY id",
        &[],
    )?;

    let mut asset_map: HashMap<i64, Vec<(i64, String, String)>> = HashMap::new();
    {
        let mut stmt = if include_local_paths {
            conn.prepare("SELECT item_id, size, container, path FROM assets ORDER BY item_id, id")?
        } else {
            conn.prepare("SELECT item_id, size, container, '' FROM assets ORDER BY item_id, id")?
        };
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, Option<i64>>(1)?.unwrap_or(0),
                r.get::<_, Option<String>>(2)?.unwrap_or_default(),
                r.get::<_, Option<String>>(3)?.unwrap_or_default(),
            ))
        })?;
        for r in rows {
            let (item_id, size, container, path) = r?;
            asset_map.entry(item_id).or_default().push((size, container, path));
        }
    }

    let mut tag_map: HashMap<i64, Vec<String>> = HashMap::new();
    {
        let mut stmt = conn.prepare(
            "SELECT it.item_id, t.name FROM item_tags it JOIN tags t ON t.id = it.tag_id ORDER BY it.item_id, t.name",
        )?;
        let rows = stmt.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))?;
        for r in rows {
            let (item_id, name) = r?;
            tag_map.entry(item_id).or_default().push(name);
        }
    }

    let mut avatar_map: HashMap<i64, Vec<String>> = HashMap::new();
    {
        let mut stmt = conn.prepare(
            "SELECT ia.item_id, a.name FROM item_avatars ia JOIN avatars a ON a.id = ia.avatar_id ORDER BY ia.item_id, a.name",
        )?;
        let rows = stmt.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))?;
        for r in rows {
            let (item_id, name) = r?;
            avatar_map.entry(item_id).or_default().push(name);
        }
    }

    let mut columns = vec![
        "item_id", "title", "title_ja", "source_site", "source_item_id", "source_url", "author",
        "category_parent", "category_name", "status", "favorite", "tags", "avatars",
        "asset_count", "asset_bytes", "asset_containers",
    ];
    if include_local_paths {
        columns.push("asset_paths");
    }
    let mut lines = Vec::with_capacity(item_rows.len() + 1);
    lines.push(columns.iter().map(|c| quote_csv(c)).collect::<Vec<_>>().join(","));

    for item in &item_rows {
        let id = item.get("id").and_then(|v| v.as_i64()).unwrap_or(0);
        let assets = asset_map.get(&id);
        let asset_count = assets.map(|v| v.len()).unwrap_or(0);
        let asset_bytes: i64 = assets.map(|v| v.iter().map(|x| x.0).sum()).unwrap_or(0);
        let mut containers_seen = HashSet::new();
        let mut containers = Vec::new();
        if let Some(list) = assets {
            for (_, c, _) in list {
                if containers_seen.insert(c.as_str()) {
                    containers.push(c.as_str());
                }
            }
        }
        let tags_str = tag_map.get(&id).map(|v| v.join("; ")).unwrap_or_default();
        let avatars_str = avatar_map.get(&id).map(|v| v.join("; ")).unwrap_or_default();

        let mut vals = vec![
            json_val_to_csv_str(item.get("id")),
            json_val_to_csv_str(item.get("title")),
            json_val_to_csv_str(item.get("title_ja")),
            json_val_to_csv_str(item.get("source_site")),
            json_val_to_csv_str(item.get("source_item_id")),
            json_val_to_csv_str(item.get("source_url")),
            json_val_to_csv_str(item.get("author")),
            json_val_to_csv_str(item.get("category_parent")),
            json_val_to_csv_str(item.get("category_name")),
            json_val_to_csv_str(item.get("status")),
            json_val_to_csv_str(item.get("favorite")),
            tags_str,
            avatars_str,
            asset_count.to_string(),
            asset_bytes.to_string(),
            containers.join("; "),
        ];
        if include_local_paths {
            let paths = assets
                .map(|v| v.iter().map(|x| x.2.as_str()).collect::<Vec<_>>().join("; "))
                .unwrap_or_default();
            vals.push(paths);
        }
        lines.push(vals.iter().map(|v| quote_csv(v)).collect::<Vec<_>>().join(","));
    }

    Ok(lines.join("\r\n") + "\r\n")
}
