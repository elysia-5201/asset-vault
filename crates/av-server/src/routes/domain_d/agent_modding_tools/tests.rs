use super::read_tools::{score_readme_candidate, score_readme_image_candidate};
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn make_temp_dir(label: &str) -> std::path::PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock")
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("av-modding-tools-{label}-{nanos}"));
        std::fs::create_dir_all(&dir).expect("create temp dir");
        dir
    }

    #[test]
    fn csharp_preflight_catches_common_llm_mistakes() {
        assert!(validate_unity_csharp_preflight("using UnityEngine;\nreturn \"ok\";").is_err());
        assert!(validate_unity_csharp_preflight("public class Helper { }").is_err());
        assert!(validate_unity_csharp_preflight("var out = new System.Text.StringBuilder();").is_err());
        assert!(validate_unity_csharp_preflight("int out = 0;").is_err());
        // Must NOT false-positive on C# 8+ using-var or string literals / comments
        assert!(validate_unity_csharp_preflight(
            "using var stream = new System.IO.MemoryStream();\n// var out = comment\nreturn \"var out = ok\";"
        )
        .is_ok());
        assert!(validate_unity_csharp_preflight(
            "var sb = new System.Text.StringBuilder();\nreturn sb.ToString();"
        )
        .is_ok());
    }

    #[test]
    fn reads_vpm_manifest_highlights() {
        let dir = make_temp_dir("vpm");
        let pkg_dir = dir.join("Packages");
        std::fs::create_dir_all(&pkg_dir).unwrap();
        std::fs::write(
            pkg_dir.join("vpm-manifest.json"),
            r#"{
                "locked": {
                    "com.vrchat.avatars": { "version": "3.7.5" },
                    "nadena.dev.modular-avatar": { "version": "1.11.2" },
                    "jp.lilxyzw.liltoon": { "version": "1.8.4" },
                    "com.anatawa12.avatar-optimizer": { "version": "1.7.9" }
                }
            }"#,
        )
        .unwrap();

        let parsed = read_installed_unity_packages(dir.to_str().unwrap());
        assert_eq!(parsed.pointer("/highlights/VRCSDK-Avatars"), Some(&json!("3.7.5")));
        assert_eq!(parsed.pointer("/highlights/ModularAvatar"), Some(&json!("1.11.2")));
        assert_eq!(parsed.pointer("/highlights/lilToon"), Some(&json!("1.8.4")));
        assert_eq!(parsed.pointer("/highlights/AAO"), Some(&json!("1.7.9")));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn extra_tools_gate_write_tools_and_have_trilingual_labels() {
        let ro = extra_tool_definitions(false);
        let rw = extra_tool_definitions(true);
        assert_eq!(ro.len(), 7);
        assert_eq!(rw.len(), 11);
        assert!(is_unity_write_tool("unity_modify_blendshapes"));
        assert!(is_unity_write_tool("unity_backup_avatar_in_scene"));
        assert!(is_unity_write_tool("execute_unity_csharp"));
        assert!(!is_unity_write_tool("inspect_unity_physbones"));

        for tool in &rw {
            let name = tool.pointer("/function/name").and_then(|v| v.as_str()).unwrap();
            for loc in ["zh-CN", "en-US", "ja-JP"] {
                let lbl = extra_tool_display_label(name, &json!({ "itemId": 7, "angle": "face" }), loc);
                assert!(lbl.is_some(), "missing label for {name} in {loc}");
            }
        }
    }

    #[test]
    fn unity_backup_avatar_in_scene_is_gated_and_labeled() {
        let ro_names: Vec<&str> = extra_tool_definitions(false)
            .into_iter()
            .filter_map(|t| t.pointer("/function/name").and_then(|v| v.as_str()).map(ToString::to_string))
            .collect::<Vec<_>>()
            .leak()
            .iter()
            .map(String::as_str)
            .collect();
        let rw = extra_tool_definitions(true);
        assert!(!ro_names.contains(&"unity_backup_avatar_in_scene"));
        assert!(rw
            .iter()
            .any(|t| t.pointer("/function/name").and_then(|v| v.as_str()) == Some("unity_backup_avatar_in_scene")));
        assert!(is_unity_write_tool("unity_backup_avatar_in_scene"));

        let zh = extra_tool_display_label("unity_backup_avatar_in_scene", &json!({}), "zh-CN").unwrap();
        let en = extra_tool_display_label("unity_backup_avatar_in_scene", &json!({}), "en-US").unwrap();
        let ja = extra_tool_display_label("unity_backup_avatar_in_scene", &json!({}), "ja-JP").unwrap();
        assert!(zh.contains("备份"));
        assert!(en.contains("Back up"));
        assert!(ja.contains("バックアップ"));

        let zh_named = extra_tool_display_label(
            "unity_backup_avatar_in_scene",
            &json!({ "targetAvatarName": "Manuka" }),
            "zh-CN",
        )
        .unwrap();
        assert!(zh_named.contains("Manuka"));
    }

    #[test]
    fn readme_scoring_prefers_chinese_or_readme_over_license() {
        assert!(score_readme_candidate("Readme_ZH.txt") > score_readme_candidate("LICENSE.txt"));
        assert!(score_readme_candidate("説明書.txt") > score_readme_candidate("notes/foo.txt"));
        assert_eq!(score_readme_candidate("model.fbx"), -1);
    }

    #[test]
    fn system_prompt_contains_sop_and_auto_skills() {
        let dir = make_temp_dir("sysprompt");
        let prompt = build_agent_system_prompt(
            &dir,
            &SystemPromptContext {
                allow_unity_write: true,
                require_write_approval: false,
                custom_instructions: "常用素体 Manuka，主 FX 统一 WD OFF",
                thread_proj_name: "ManukaProject",
                project_path: Some("E:/vrc/manuka"),
                avatar_name: Some("Manuka"),
                selected_item_hint: Some("itemId=42「Test Dress」"),
                locale: "zh-CN",
                locale_rule: None,
                pinned_skill_ids: &[],
                auto_skill_ids: &["vrc-outfit-fitting-clipping".to_string()],
                context_summary: "",
                goal_json: None,
            },
        );
        assert!(prompt.contains("先查证、零编造"));
        assert!(prompt.contains("非破坏性优先"));
        assert!(prompt.contains("read_item_readme"));
        assert!(prompt.contains("unity_backup_avatar_in_scene"));
        assert!(prompt.contains("MULTIPLE_ACTIVE_AVATARS"));
        assert!(prompt.contains("写入后强制结构化变更日志"));
        assert!(prompt.contains("vrc-outfit-fitting-clipping"));
        assert!(prompt.contains("常用素体 Manuka"));
        assert!(prompt.contains("ManukaProject"));

        let ro_prompt = build_agent_system_prompt(
            &dir,
            &SystemPromptContext {
                allow_unity_write: false,
                require_write_approval: false,
                custom_instructions: "",
                thread_proj_name: "ManukaProject",
                project_path: Some("E:/vrc/manuka"),
                avatar_name: Some("Manuka"),
                selected_item_hint: None,
                locale: "zh-CN",
                locale_rule: None,
                pinned_skill_ids: &[],
                auto_skill_ids: &[],
                context_summary: "",
                goal_json: None,
            },
        );
        assert!(!ro_prompt.contains("写入后强制结构化变更日志"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn readme_image_scoring_matches_manuals_and_ignores_textures() {
        assert!(score_readme_image_candidate("やさしい説明書/01.png") >= 50);
        assert!(score_readme_image_candidate("Readme_JP.jpg") >= 50);
        assert!(score_readme_image_candidate("使用说明/安装教程.webp") >= 50);
        assert_eq!(score_readme_image_candidate("Textures/body_normal.png"), -1);
        assert_eq!(score_readme_image_candidate("preview/01.png"), -1);
        assert_eq!(score_readme_image_candidate("__MACOSX/説明書/01.png"), -1);
        assert_eq!(score_readme_image_candidate("model.fbx"), -1);
    }

    #[tokio::test]
    async fn read_item_readme_extracts_image_manuals_when_no_text_readme_exists() {
        use av_db::pool::DbPool;
        use std::io::Write;

        let dir = make_temp_dir("img-readme");
        let db_path = dir.join("test.db");
        let db = DbPool::open(&db_path).expect("open db");

        // Create a real ZIP archive containing 2 PNG manual pages and no text Readme
        let zip_path = dir.join("outfit.zip");
        let png_stub: &[u8] = &[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x01];
        {
            let file = std::fs::File::create(&zip_path).expect("create zip");
            let mut zw = zip::ZipWriter::new(file);
            let opts = zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Stored);
            zw.start_file("やさしい説明書/01_setup.png", opts).unwrap();
            zw.write_all(png_stub).unwrap();
            zw.start_file("やさしい説明書/02_blendshape.png", opts).unwrap();
            zw.write_all(png_stub).unwrap();
            zw.start_file("Textures/cloth_normal.png", opts).unwrap();
            zw.write_all(png_stub).unwrap();
            zw.finish().unwrap();
        }

        let item_id: i64 = {
            let conn = db.conn().unwrap();
            conn.execute(
                "INSERT INTO library_roots(path, path_norm, created_at) VALUES (?1, ?2, '2027-01-01T00:00:00Z')",
                rusqlite::params![dir.to_string_lossy().to_string(), dir.to_string_lossy().to_string()],
            )
            .unwrap();
            let root_id = conn.last_insert_rowid();
            conn.execute(
                "INSERT INTO items(uid, source_site, title, status, created_at, updated_at) VALUES ('u-img-readme', 'local', 'Test Outfit', 'active', '2027-01-01T00:00:00Z', '2027-01-01T00:00:00Z')",
                [],
            )
            .unwrap();
            let iid = conn.last_insert_rowid();
            conn.execute(
                "INSERT INTO assets(item_id, kind, container, path, path_norm, root_id, status, discovered_by, first_seen) VALUES (?1, 'archive', 'zip', ?2, ?2, ?3, 'present', 'test', '2027-01-01T00:00:00Z')",
                rusqlite::params![iid, zip_path.to_string_lossy().to_string(), root_id],
            )
            .unwrap();
            let aid = conn.last_insert_rowid();
            for ep in [
                "やさしい説明書/01_setup.png",
                "やさしい説明書/02_blendshape.png",
                "Textures/cloth_normal.png",
            ] {
                conn.execute(
                    "INSERT INTO archive_entries(asset_id, entry_path, is_dir) VALUES (?1, ?2, 0)",
                    rusqlite::params![aid, ep],
                )
                .unwrap();
            }
            iid
        };

        let state = crate::state::AppState::new(db, dir.clone(), dir.join("logs"), dir.join("web"), "test".to_string(), 0);
        let outcome = execute_extra_tool(
            &state,
            false,
            "read_item_readme",
            &json!({ "itemId": item_id }),
            None,
            "zh-CN",
            async { Err(av_core::error::AppError::internal("unused")) },
        )
        .await
        .expect("read_item_readme handled");

        assert!(outcome.ok, "expected ok outcome, got: {}", outcome.result_json);
        assert_eq!(outcome.result_json["mode"], json!("images"));
        assert_eq!(outcome.vision_images.len(), 2);
        assert_eq!(outcome.vision_images[0].label, "やさしい説明書/01_setup.png");
        assert!(outcome.vision_images[0].data_url.starts_with("data:image/png;base64,"));
        assert_eq!(outcome.vision_images[1].label, "やさしい説明書/02_blendshape.png");

        // Explicit entryPath targeting a single image should return just that image
        let single = execute_extra_tool(
            &state,
            false,
            "read_item_readme",
            &json!({ "itemId": item_id, "entryPath": "やさしい説明書/02_blendshape.png" }),
            None,
            "zh-CN",
            async { Err(av_core::error::AppError::internal("unused")) },
        )
        .await
        .expect("single image handled");
        assert!(single.ok);
        assert_eq!(single.vision_images.len(), 1);
        assert_eq!(single.vision_images[0].label, "やさしい説明書/02_blendshape.png");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn image_magic_mime_validates_png_jpeg_webp_and_rejects_corrupt_headers() {
        use super::read_tools::detect_image_magic_mime;
        assert_eq!(
            detect_image_magic_mime(b"\x89PNG\r\n\x1a\n\x00\x01"),
            Some("image/png")
        );
        assert_eq!(detect_image_magic_mime(&[0xFF, 0xD8, 0xFF, 0xE0]), Some("image/jpeg"));
        assert_eq!(
            detect_image_magic_mime(b"RIFF\x24\x00\x00\x00WEBP"),
            Some("image/webp")
        );
        assert_eq!(detect_image_magic_mime(b"<html>not an image</html>"), None);
        assert_eq!(detect_image_magic_mime(b"PNG"), None);
    }
