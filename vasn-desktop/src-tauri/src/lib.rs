//! `vasn-desktop` library root hosting the shared backend core and Tauri v2 application entry.

pub mod commands;
pub mod core;

use tauri::Manager;

use crate::core::AppState;

/// Launches the Tauri v2 desktop application with all VASN Studio IPC commands registered
/// and seeds `~/.vasn/protocols/builtin/` from bundled 3GPP resources on startup.
#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .manage(AppState::new())
        .setup(|app| {
            let resource_dir = app.path().resource_dir().ok();
            let state = app.state::<AppState>();
            if let Err(err) = state.init_user_store(resource_dir) {
                eprintln!("vasn-desktop: warning initializing ~/.vasn user store: {err}");
            }
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::list_protocols,
            commands::load_protocol,
            commands::add_custom_protocol,
            commands::delete_custom_protocol,
            commands::reset_builtin_protocols,
            commands::get_user_config,
            commands::save_user_config,
            commands::list_profiles,
            commands::save_profile,
            commands::delete_profile,
            commands::compile_sources,
            commands::load_local_paths,
            commands::read_hex_file,
            commands::save_hex_file,
            commands::decode_pdu,
            commands::encode_and_trace,
            commands::inspect_ir,
            commands::generate_rust,
            commands::export_rust_file,
            commands::pick_asn_files,
            commands::pick_hex_file,
            commands::pick_save_hex_path,
            commands::pick_directory,
            commands::pick_export_rust_path,
        ])
        .run(tauri::generate_context!())
        .expect("error while running VASN Studio Tauri application");
}
