//! Orthogonal `Table` / `Unrolled` APER & UPER Rust Code Generation Backend (`AGENTS.md §3.2, §4.1`).
//!
//! Strictly separates APER (`vasn-codec-aper`) and UPER (`vasn-codec-uper`) compilation spaces,
//! generates zero-`Vec` `#![no_std]` Rust structs/enums, and combines:
//! - **Table (`EmitMode::Table`)**: `#[repr(C)]` structs using `AsnOpt<T>` + static `.rodata`
//!   `StructLayout`/`FieldLayoutEntry`/`CustomCodecEntry` tables delegating in 1 line to
//!   `vasn_codec_{aper,uper}::{decode_struct_trusted, encode_struct_trusted}` (while still using
//!   runtime SIMD operators such as `BatchConstrainedInt`, `SimdSoaU16`, and `BitWindowRun`);
//! - **Unrolled (`EmitMode::Unrolled`)**: Specialized Rust codecs driven by orthogonal
//!   `UnrollReason::AUTO` heuristic gain analysis (`vasn_simd::ops::bit_window` fixed-field fusion,
//!   `BatchStruct`, `decode_batch_constrained_{u8,u16}`) and/or `UnrollReason::HOT` `.vasn-profile`
//!   Hot-Guided specialization (`#[inline(always)]`, `encode_open_type_predicted_in_place`, UPER
//!   SROA split `encode_pdu`, and `#[cold]` extension outlining).

pub mod flatten_ie;
pub mod planner;
pub mod profile;
pub mod rust_aper;
pub mod rust_common;
pub mod rust_uper;

pub use flatten_ie::FlatIePlan;
pub use planner::{
    BatchStructPlan, BoxEdge, CodegenPlan, CompactedIr, SimdMatch, SimdPatternKind, UnrollReason,
    plan_codegen,
};
pub use profile::{
    ApiExportPolicy, CodegenConfig, CodegenError, CodegenProfile, CodegenRule, CodegenStats,
    GeneratedCode, UnrollPolicy,
};
pub use rust_common::SparsePreambleRun;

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
