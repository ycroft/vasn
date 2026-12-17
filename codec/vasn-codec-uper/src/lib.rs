//! `vasn-codec-uper`: Dedicated `#![no_std]` Unaligned PER (ITU-T X.691 UPER) runtime engine.
//!
//! Strictly isolated from APER (`vasn-codec-aper`) and heap/tracing crates (`vasn-value`,
//! `vasn-tracer`) to keep UPER hot paths branch-free and zero-allocation (see `AGENTS.md §1`, `§4`).

#![no_std]

/// Active compile-time SIMD backend compiled into the UPER codec runtime.
pub const UPER_SIMD_BACKEND: &str = vasn_simd::ACTIVE_BACKEND;

/// `vasn-ir` schema version supported by this UPER runtime.
pub const UPER_IR_SCHEMA_VERSION: u32 = vasn_ir::IR_SCHEMA_VERSION;

#[cfg(test)]
mod tests {
    use super::{UPER_IR_SCHEMA_VERSION, UPER_SIMD_BACKEND};

    #[test]
    fn uper_links_ir_and_simd_in_no_std() {
        assert_eq!(UPER_IR_SCHEMA_VERSION, vasn_ir::IR_SCHEMA_VERSION);
        assert_eq!(UPER_SIMD_BACKEND, vasn_simd::ACTIVE_BACKEND);
    }
}
