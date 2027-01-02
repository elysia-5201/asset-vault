pub mod ai_enrich;
mod assets;
mod avatars;
mod categories;
pub mod classify;
pub mod common;
pub mod items;
mod search;
mod versions;

use crate::state::AppState;
use axum::routing::{delete, get, patch, post, put};
use axum::Router;

/// Domain A: Items, Assets, Categories, Avatars, Search, Collections, Duplicates, Version-Links/Diff/History.
/// NOTE: Static routes are registered BEFORE dynamic `{id}` routes (axum 0.8 `{param}` syntax).
pub fn router() -> Router<AppState> {
    Router::new()
        // ---------- Items (static before dynamic) ----------
        .route("/api/items", get(items::list_items).post(items::create_item))
        .route("/api/items/batch-delete", post(items::batch_delete_items))
        .route("/api/items/batch-restore", post(items::batch_restore_items))
        .route("/api/items/batch-universal", post(items::batch_set_universal))
        .route("/api/items/merge", post(items::merge_items))
        .route("/api/items/translate-library", post(items::start_translate_library))
        .route("/api/translate/text", post(items::translate_text_handler))
        .route("/api/items/ai-classify/batch", post(ai_enrich::post_ai_classify_batch))
        .route("/api/items/category/batch", post(categories::batch_item_category))
        .route("/api/items/tags/batch", post(categories::batch_item_tags))
        .route(
            "/api/items/{id}",
            get(items::get_item)
                .patch(items::patch_item)
                .delete(items::delete_item),
        )
        .route("/api/items/{id}/restore", post(items::restore_item))
        .route("/api/items/{id}/tags", post(items::post_item_tags))
        .route("/api/items/{id}/tags/{tagId}", delete(items::delete_item_tag))
        .route("/api/items/{id}/images", post(items::post_item_images))
        .route("/api/items/{id}/images/reorder", post(items::reorder_item_images))
        .route("/api/items/{id}/images/refresh", post(items::refresh_item_images))
        .route(
            "/api/items/{id}/images/{imageId}",
            delete(items::delete_item_image),
        )
        .route(
            "/api/items/{id}/images/{imageId}/cover",
            post(items::set_item_cover),
        )
        .route("/api/items/{id}/assets", post(items::post_item_assets))
        .route("/api/items/{id}/assets/scan", post(items::scan_item_assets))
        .route("/api/items/{id}/avatars", post(items::post_item_avatars))
        .route("/api/items/{id}/avatars/prune", post(items::prune_item_avatars))
        .route(
            "/api/items/{id}/avatars/{avatarId}",
            delete(items::delete_item_avatar),
        )
        .route(
            "/api/items/{id}/avatar-candidates/{candId}/accept",
            post(items::accept_avatar_candidate),
        )
        .route(
            "/api/items/{id}/avatar-candidates/{candId}/dismiss",
            post(items::dismiss_avatar_candidate),
        )
        .route("/api/items/{id}/match-avatars", post(items::match_item_avatars))
        .route("/api/items/{id}/link-booth", post(items::link_booth))
        .route("/api/items/{id}/check-update", post(items::check_item_update))
        .route("/api/items/{id}/translate", post(items::translate_item_handler))
        .route("/api/items/{id}/ai-classify", post(ai_enrich::post_ai_classify_item))
        .route("/api/items/{id}/ai-find-booth", post(ai_enrich::post_ai_find_booth_item))
        .route("/api/items/{id}/category", post(categories::set_item_category))
        .route(
            "/api/items/{id}/category/accept",
            post(categories::accept_item_category),
        )
        .route(
            "/api/items/{id}/category/dismiss",
            post(categories::dismiss_item_category),
        )
        .route("/api/items/{id}/related", get(items::get_related_items))
        .route("/api/items/{id}/duplicates", get(items::get_item_duplicates))
        // ---------- Version Links / Diff / History ----------
        .route(
            "/api/items/{id}/version-links",
            get(versions::list_version_links).post(versions::create_version_link),
        )
        .route(
            "/api/items/{id}/version-links/{linkId}",
            patch(versions::patch_version_link).delete(versions::delete_version_link),
        )
        .route("/api/items/{id}/version-diff", get(versions::version_diff))
        .route(
            "/api/items/{id}/version-history",
            get(versions::list_version_history),
        )
        .route(
            "/api/items/{id}/version-history/{eventId}/rollback",
            post(versions::rollback_version_history),
        )
        // ---------- Collections ----------
        .route(
            "/api/collections",
            get(items::list_collections).post(items::create_collection),
        )
        .route(
            "/api/collections/{id}",
            get(items::get_collection).delete(items::delete_collection),
        )
        .route(
            "/api/collections/{id}/items",
            post(items::add_collection_items),
        )
        .route(
            "/api/collections/{id}/items/{itemId}",
            delete(items::remove_collection_item),
        )
        // ---------- Duplicates ----------
        .route("/api/duplicates", get(items::get_duplicates))
        .route("/api/duplicates/recompute", post(items::recompute_duplicates))
        // ---------- Assets ----------
        .route("/api/assets/{id}", get(assets::get_asset))
        .route(
            "/api/assets/{id}/tree",
            get(assets::get_asset_tree).post(assets::post_asset_tree),
        )
        .route(
            "/api/assets/{id}/unitypackage",
            get(assets::get_asset_unitypackage),
        )
        .route("/api/assets/{id}/entry", get(assets::get_asset_entry))
        .route("/api/assets/{id}/extract-temp", post(assets::extract_temp))
        .route("/api/assets/{id}/reindex", post(assets::reindex_asset))
        // ---------- Categories (static before dynamic) ----------
        .route(
            "/api/categories",
            get(categories::get_categories).post(categories::create_category),
        )
        .route("/api/categories/counts", get(categories::get_category_counts))
        .route(
            "/api/categories/review",
            get(categories::get_category_review).post(categories::post_category_review),
        )
        .route("/api/categories/config", put(categories::put_category_config))
        .route(
            "/api/categories/reclassify",
            post(categories::reclassify_categories),
        )
        .route(
            "/api/categories/{id}",
            patch(categories::patch_category).delete(categories::delete_category),
        )
        .route(
            "/api/categories/{id}/impact",
            get(categories::get_category_impact),
        )
        .route("/api/categories/{id}/move", post(categories::move_category))
        .route("/api/categories/{id}/merge", post(categories::merge_categories))
        // ---------- Avatars (static before dynamic) ----------
        .route(
            "/api/avatars",
            get(avatars::list_avatars).post(avatars::create_avatar),
        )
        .route("/api/avatars/merge", post(avatars::merge_avatars))
        .route(
            "/api/avatars/{id}",
            get(avatars::get_avatar)
                .patch(avatars::patch_avatar)
                .delete(avatars::delete_avatar),
        )
        .route("/api/avatars/{id}/aliases", post(avatars::add_alias))
        .route(
            "/api/avatars/{id}/aliases/{aliasId}",
            delete(avatars::delete_alias),
        )
        // ---------- Search ----------
        .route("/api/search/suggestions", get(search::suggestions))
        .route("/api/search/facets", get(search::facets))
        .route("/api/search/alternatives", get(search::alternatives))
        .route(
            "/api/search/index",
            get(search::get_index_status).post(search::post_index_action),
        )
        .route("/api/search/lexicon", get(search::list_lexicon))
        .route(
            "/api/search/lexicon/{id}",
            put(search::put_lexicon).delete(search::delete_lexicon),
        )
}
