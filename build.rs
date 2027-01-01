fn main() {
    // a command listed here only works in the windows whose file in capabilities/ allows it
    let commands = &[
        "search", "act", "page", "ask", "uninstall_name", "drag", "dropped", "resize", "hide", "info", "settings_get", "settings_save", "pick_folder", "hotkey_pause", "set_autostart",
        "maintenance", "frame_style", "look_get", "lang_get", "update_check", "update_install",
    ];
    let app = tauri_build::AppManifest::new().commands(commands);
    tauri_build::try_build(tauri_build::Attributes::new().app_manifest(app)).expect("tauri-build failed");
}
