//! Shared pure-Rust backend core invoked identically by Tauri v2 commands and `vasn_web_bridge`.

pub mod compiler;
pub mod dto;
pub mod trace;
pub mod user_store;
pub mod workspace;

pub use compiler::{export_rust_file, generate_rust, inspect_ir};
pub use dto::*;
pub use trace::{decode_pdu, encode_and_trace};
pub use user_store::{find_examples_dir, read_hex_file, resolve_user_dir};
pub use workspace::AppState;

#[cfg(test)]
mod tests;
