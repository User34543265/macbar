fn main() {
    // Listing our commands here means the window can call only the ones that
    // capabilities/default.json explicitly allows.
    let manifest = tauri_build::AppManifest::new().commands(&[
        "list_folders",
        "add_folder",
        "remove_folder",
        "search_files",
        "model_status",
        "choose_model",
        "set_up_model",
        "pause_download",
        "read_request",
        "approve_plan",
        "cancel_plan",
        "plan_undo",
        "hotkey_status",
        "set_window_height",
        "hide_window",
        "quit",
    ]);
    tauri_build::try_build(tauri_build::Attributes::new().app_manifest(manifest))
        .expect("failed to run the Tauri build script");
}
