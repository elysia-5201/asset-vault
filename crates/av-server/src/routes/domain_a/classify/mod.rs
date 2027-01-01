//! Rule-based **Category Classifier** and **6-Source Alias-Aware Avatar Matcher**
//! ported from TypeScript:
//! - `packages/core/src/categories/classify.ts`
//! - `packages/core/src/avatars/detect.ts`
//! - `packages/core/src/avatars/normalize.ts`
//! - `apps/server/src/services/match.ts`

mod avatars;
mod engine;
mod rules;

pub use avatars::match_item_avatars_db;
pub use engine::{apply_category_evidence, CategoryApplyOutcome};

// ============================================================================
// Unit Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::{params, Connection};
    use std::collections::HashSet;

    fn setup_db() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            r#"
            CREATE TABLE settings (key TEXT PRIMARY KEY, value TEXT NOT NULL);
            CREATE TABLE categories (
              id TEXT PRIMARY KEY,
              name TEXT NOT NULL,
              parent_id TEXT,
              sort INTEGER NOT NULL DEFAULT 0,
              enabled INTEGER NOT NULL DEFAULT 1,
              builtin INTEGER NOT NULL DEFAULT 0
            );
            CREATE TABLE items (
              id INTEGER PRIMARY KEY AUTOINCREMENT,
              title TEXT NOT NULL,
              title_ja TEXT,
              shop_name TEXT,
              category_name TEXT,
              category_parent TEXT,
              description TEXT,
              notes TEXT,
              compat_declared_count INTEGER,
              cat_id TEXT, cat_sub_id TEXT, cat_source TEXT, cat_confidence REAL,
              cat_reason TEXT, cat_evidence TEXT, cat_assigned_at TEXT,
              cat_suggest_id TEXT, cat_suggest_sub_id TEXT, cat_suggest_confidence REAL,
              cat_suggest_reason TEXT, cat_suggest_evidence TEXT, cat_suggest_at TEXT,
              is_universal INTEGER NOT NULL DEFAULT 0, universal_source TEXT
            );
            CREATE TABLE assets (
              id INTEGER PRIMARY KEY AUTOINCREMENT,
              item_id INTEGER NOT NULL,
              path TEXT NOT NULL
            );
            CREATE TABLE archive_entries (
              id INTEGER PRIMARY KEY AUTOINCREMENT,
              asset_id INTEGER NOT NULL,
              entry_path TEXT NOT NULL
            );
            CREATE TABLE unitypackage_assets (
              id INTEGER PRIMARY KEY AUTOINCREMENT,
              asset_id INTEGER NOT NULL,
              asset_path TEXT NOT NULL
            );
            CREATE TABLE tags (
              id INTEGER PRIMARY KEY AUTOINCREMENT,
              name TEXT NOT NULL,
              namespace TEXT
            );
            CREATE TABLE item_tags (
              item_id INTEGER NOT NULL,
              tag_id INTEGER NOT NULL,
              source TEXT NOT NULL DEFAULT 'manual',
              PRIMARY KEY (item_id, tag_id)
            );
            CREATE TABLE avatars (
              id INTEGER PRIMARY KEY AUTOINCREMENT,
              name TEXT NOT NULL,
              name_norm TEXT NOT NULL UNIQUE
            );
            CREATE TABLE avatar_aliases (
              id INTEGER PRIMARY KEY AUTOINCREMENT,
              avatar_id INTEGER NOT NULL,
              alias TEXT NOT NULL,
              alias_norm TEXT NOT NULL UNIQUE
            );
            CREATE TABLE item_avatars (
              item_id INTEGER NOT NULL,
              avatar_id INTEGER NOT NULL,
              match TEXT NOT NULL DEFAULT 'any',
              confidence REAL NOT NULL DEFAULT 0,
              evidence TEXT,
              source TEXT NOT NULL DEFAULT 'auto',
              PRIMARY KEY (item_id, avatar_id)
            );

            INSERT INTO categories(id, name, parent_id, sort, enabled, builtin) VALUES
              ('models', '模型', NULL, 1, 1, 1),
              ('models.avatar_extension', '部件扩展', 'models', 2, 1, 1),
              ('animation', '动画与动作', NULL, 3, 1, 1),
              ('animation.expression', '表情', 'animation', 4, 1, 1),
              ('clothing', '服饰', NULL, 5, 1, 1),
              ('textures', '材质与纹理', NULL, 6, 1, 1);

            INSERT INTO avatars(id, name, name_norm) VALUES
              (1, 'salt', 'salt'),
              (2, 'Lime', 'lime'),
              (3, 'Chiffon', 'chiffon'),
              (4, 'Chocolat', 'chocolat'),
              (5, 'Milfy', 'milfy'),
              (6, 'Sio', 'sio');

            INSERT INTO avatar_aliases(avatar_id, alias, alias_norm) VALUES
              (1, 'ソルト', 'そると'),
              (2, 'ライム', 'らいむ'),
              (3, 'シフォン', 'しふぉん'),
              (4, 'ショコラ', 'しょこら'),
              (5, 'ミルフィ', 'みるふぃ'),
              (6, 'しお', 'しお');
            "#,
        )
        .unwrap();
        conn
    }

    fn insert_tags(conn: &Connection, item_id: i64, tags: &[&str]) {
        for t in tags {
            conn.execute("INSERT INTO tags(name) VALUES (?1)", [t])
                .unwrap();
            let tid = conn.last_insert_rowid();
            conn.execute(
                "INSERT INTO item_tags(item_id, tag_id) VALUES (?1, ?2)",
                params![item_id, tid],
            )
            .unwrap();
        }
    }

    #[test]
    fn r18part_matches_avatars_and_classifies_extension() {
        let conn = setup_db();
        conn.execute(
            "INSERT INTO items(title) VALUES (?1)",
            ["R18Part For Plum/Chocolate/Chiffon/Lime/Salt"],
        )
        .unwrap();
        let item_id = conn.last_insert_rowid();
        insert_tags(
            &conn,
            item_id,
            &["ショコラ", "ソルト対応", "Salt対応", "シフォン", "SPS"],
        );

        let av_res = match_item_avatars_db(&conn, item_id).unwrap();
        let hit_names: HashSet<&str> = av_res["hits"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|v| v["name"].as_str())
            .collect();
        assert!(hit_names.contains("salt"), "expected salt in {hit_names:?}");
        assert!(hit_names.contains("Lime"), "expected Lime in {hit_names:?}");
        assert!(
            hit_names.contains("Chiffon"),
            "expected Chiffon in {hit_names:?}"
        );
        assert!(
            hit_names.contains("Chocolat"),
            "expected Chocolat in {hit_names:?}"
        );

        let cat = apply_category_evidence(&conn, item_id, true).unwrap();
        assert_eq!(cat.category_id.as_deref(), Some("models"));
        assert_eq!(cat.sub_category_id.as_deref(), Some("models.avatar_extension"));
        assert!(cat.applied);
    }

    #[test]
    fn facial_tracking_matches_salt_and_classifies_expression() {
        let conn = setup_db();
        conn.execute(
            "INSERT INTO items(title, category_name) VALUES (?1, ?2)",
            ["FacialTracking for Salt「ソルト」", "3Dモーション・アニメーション"],
        )
        .unwrap();
        let item_id = conn.last_insert_rowid();

        let av_res = match_item_avatars_db(&conn, item_id).unwrap();
        let hit_names: HashSet<&str> = av_res["hits"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|v| v["name"].as_str())
            .collect();
        assert_eq!(hit_names.len(), 1);
        assert!(hit_names.contains("salt"));

        let cat = apply_category_evidence(&conn, item_id, true).unwrap();
        assert_eq!(cat.category_id.as_deref(), Some("animation"));
        assert_eq!(cat.sub_category_id.as_deref(), Some("animation.expression"));
        assert!(cat.applied);
    }

    #[test]
    fn latin_word_boundaries_prevent_false_matches() {
        let conn = setup_db();
        conn.execute(
            "INSERT INTO items(title) VALUES (?1)",
            ["passion galaxy pack"],
        )
        .unwrap();
        let item_id = conn.last_insert_rowid();
        conn.execute(
            "INSERT INTO assets(item_id, path) VALUES (?1, ?2)",
            params![item_id, "D:/Assets/Milky-Way.zip"],
        )
        .unwrap();

        let av_res = match_item_avatars_db(&conn, item_id).unwrap();
        let hits = av_res["hits"].as_array().unwrap();
        assert!(hits.is_empty(), "expected no false matches, got {hits:?}");
    }

    #[test]
    fn universal_inference_respects_category_text_and_manual_lock() {
        assert!(engine::infer_universal(Some("shaders"), "lilToon Preset", None, None, &[], true));
        assert!(engine::infer_universal(Some("tools"), "Modular Avatar Helper", None, None, &[], true));
        assert!(engine::infer_universal(
            Some("accessories"),
            "Cute Ribbon [全アバター対応]",
            None,
            Some("Demo model: Manuka"),
            &[],
            true
        ));
        assert!(engine::infer_universal(Some("animation"), "AFK Pose", None, None, &[], false));
        assert!(!engine::infer_universal(Some("animation"), "Manuka Face Gesture", None, None, &[], true));
        assert!(!engine::infer_universal(Some("clothing"), "Casual Dress", None, None, &[], false));

        let conn = setup_db();
        conn.execute(
            "INSERT INTO items(title, cat_id, cat_source, is_universal, universal_source) VALUES ('lilToon Shader', 'shaders', 'manual', 0, 'manual')",
            [],
        )
        .unwrap();
        let id = conn.last_insert_rowid();
        engine::apply_category_evidence(&conn, id, true).unwrap();
        let (is_u, src): (i64, Option<String>) = conn
            .query_row("SELECT is_universal, universal_source FROM items WHERE id=?1", [id], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .unwrap();
        assert_eq!(is_u, 0, "manual universal=0 must not be overwritten by auto classify");
        assert_eq!(src.as_deref(), Some("manual"));
    }

    #[test]
    fn manual_category_is_protected() {
        let conn = setup_db();
        conn.execute(
            "INSERT INTO items(title, cat_id, cat_source) VALUES (?1, 'clothing', 'manual')",
            ["FacialTracking for Salt"],
        )
        .unwrap();
        let item_id = conn.last_insert_rowid();

        let cat = apply_category_evidence(&conn, item_id, true).unwrap();
        assert!(cat.protected);
        assert!(!cat.applied);
        assert!(cat.suggested);

        let cur_cat: String = conn
            .query_row("SELECT cat_id FROM items WHERE id=?1", [item_id], |r| r.get(0))
            .unwrap();
        assert_eq!(cur_cat, "clothing");
    }

    #[test]
    fn infer_universal_ignores_negated_disclaimers_and_matches_positive_signals() {
        assert!(!super::engine::infer_universal(
            Some("clothing"),
            "Cute Dress",
            None,
            Some("※全アバター対応ではありません。Manuka専用です。"),
            &[],
            true,
        ));
        assert!(!super::engine::infer_universal(
            Some("clothing"),
            "Cute Dress",
            None,
            Some("List of all avatars supported: Manuka, Shinano"),
            &[],
            true,
        ));
        assert!(super::engine::infer_universal(
            Some("clothing"),
            "Cute Prop",
            None,
            Some("全アバター対応の汎用ギミックです"),
            &[],
            false,
        ));
    }
}
