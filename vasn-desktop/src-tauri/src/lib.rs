//! `vasn-desktop` library root hosting the shared backend core and Tauri v2 application entry.

pub mod commands;
pub mod core;

use crate::core::AppState;

/// Launches the Tauri v2 desktop application with all VASN Studio IPC commands registered.
#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .manage(AppState::new())
        .invoke_handler(tauri::generate_handler![
            commands::list_presets,
            commands::get_default_paths,
            commands::load_preset,
            commands::compile_sources,
            commands::load_local_paths,
            commands::decode_pdu,
            commands::encode_and_trace,
            commands::inspect_ir,
            commands::generate_rust,
            commands::export_rust_file,
            commands::pick_asn_files,
            commands::pick_asn_folder,
            commands::pick_export_rust_path,
        ])
        .run(tauri::generate_context!())
        .expect("error while running VASN Studio Tauri application");
}
