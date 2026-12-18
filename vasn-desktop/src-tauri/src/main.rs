//! Native Tauri v2 binary entry point for VASN Studio.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    vasn_desktop_lib::run();
}
