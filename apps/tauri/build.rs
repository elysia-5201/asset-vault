fn main() {
    tauri_build::try_build(
        tauri_build::Attributes::new().app_manifest(
            tauri_build::AppManifest::new().commands(&[
                "choose_import_folder",
                "choose_missing_asset_file",
                "choose_local_files",
                "reveal_library_file",
                "export_catalog",
                "extract_archive_and_open",
                "prepare_archive_drag",
                "start_archive_drag",
                "get_desktop_prefs",
                "set_autostart",
                "register_protocol",
                "open_directory",
                "open_external_url",
                "set_always_on_top",
                "install_app_update",
                "set_tray_locale",
            ]),
        ),
    )
    .expect("failed to run tauri-build");
}
