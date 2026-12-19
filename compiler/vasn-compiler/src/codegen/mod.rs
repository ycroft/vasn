//! 2-Tier (`Table` / `Unrolled`) + SIMD-First Hybrid APER & UPER Rust Code Generation Backend
//! (`AGENTS.md §3.2, §4.1`).
//!
//! Strictly separates APER (`vasn-codec-aper`) and UPER (`vasn-codec-uper`) compilation spaces,
//! generates zero-`Vec` `#![no_std]` Rust structs/enums, and combines:
//! - **Table (`UnrollTier::Table`)**: `#[repr(C)]` structs using `AsnOpt<T>` + static `.rodata`
//!   `StructLayout`/`FieldLayoutEntry`/`CustomCodecEntry` tables delegating in 1 line to
//!   `vasn_codec_{aper,uper}::{decode_struct, encode_struct}`;
//! - **Unrolled (`UnrollTier::Unrolled`)**: Specialized Rust codecs driven by orthogonal
//!   `UnrollReason::SIMD` gain analysis (`vasn_simd::ops::bit_window` fixed-field fusion,
//!   `decode_batch_constrained_{u8,u16}` / `encode_batch_constrained_{u8,u16}`) and/or
//!   `UnrollReason::HOT` `.vasn-profile` hot-path specialization (`#[inline(always)]`,
//!   `encode_open_type_predicted_in_place`, UPER SROA split `encode_pdu`, and `#[cold]`
//!   extension outlining).

pub mod planner;
pub mod profile;
pub mod rust_aper;
pub mod rust_common;
pub mod rust_uper;

pub use planner::{
    BatchStructPlan, BoxEdge, CodegenPlan, CompactedIr, SimdMatch, SimdPatternKind, UnrollReason,
    plan_codegen,
};
pub use rust_common::SparsePreambleRun;
pub use profile::{
    CodegenConfig, CodegenError, CodegenRule, CodegenStats, GeneratedCode, HotProfile,
    parse_unroll_tier,
};

use vasn_ir::IrTables;

/// Generates a complete `#![no_std]` Rust APER or UPER codec module from compiled `vasn-ir` tables.
pub fn generate_rust(
    tables: &IrTables<'_>,
    config: &CodegenConfig,
) -> Result<GeneratedCode, CodegenError> {
    let plan = plan_codegen(tables, config)?;
    match config.rule {
        CodegenRule::Aper => rust_aper::generate_aper_rust(tables, &plan, config),
        CodegenRule::Uper => rust_uper::generate_uper_rust(tables, &plan, config),
    }
}
