//! Shared pure-Rust backend core invoked identically by Tauri v2 commands and `vasn_web_bridge`.

pub mod compiler;
pub mod dto;
pub mod presets;
pub mod trace;
pub mod workspace;

pub use compiler::{export_rust_file, generate_rust, inspect_ir};
pub use dto::*;
pub use presets::{get_default_paths, list_presets};
pub use trace::{decode_pdu, encode_and_trace};
pub use workspace::AppState;

#[cfg(test)]
mod tests;

