//! `vasn-codec-aper`: Dedicated `#![no_std]` Aligned PER (ITU-T X.691 APER) runtime engine.
//!
//! Strictly isolated from UPER (`vasn-codec-uper`) and heap/tracing crates (`vasn-value`,
//! `vasn-tracer`) to keep APER hot paths branch-free and zero-allocation (see `AGENTS.md §1`, `§4`).

#![no_std]

/// Active compile-time SIMD backend compiled into the APER codec runtime.
pub const APER_SIMD_BACKEND: &str = vasn_simd::ACTIVE_BACKEND;

/// `vasn-ir` schema version supported by this APER runtime.
pub const APER_IR_SCHEMA_VERSION: u32 = vasn_ir::IR_SCHEMA_VERSION;

#[cfg(test)]
mod tests {
    use super::{APER_IR_SCHEMA_VERSION, APER_SIMD_BACKEND};

    #[test]
    fn aper_links_ir_and_simd_in_no_std() {
        assert_eq!(APER_IR_SCHEMA_VERSION, vasn_ir::IR_SCHEMA_VERSION);
        assert_eq!(APER_SIMD_BACKEND, vasn_simd::ACTIVE_BACKEND);
    }
}
