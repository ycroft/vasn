//! Orthogonal `Table` / `Unrolled` APER & UPER Rust Code Generation Backend (`AGENTS.md §3.2, §4.1`).
//!
//! Organized as a strictly unidirectional 4-phase pipeline:
//! 1. **Phase 1 — Data Model & ABI Shaping (`model/`)**: root reachability, cycle breaking,
//!    unified `EdgeStorage`, opt-in 3GPP ProtocolIE structural flattening (`flatten_ie`), lifetime
//!    `'a` analysis, and compacted auxiliary IR (`DataModel`).
//! 2. **Phase 2 — Unified Optimization Recognition (`opt/`)**: single authoritative recognizer for
//!    all ABI-preserving wire-speed patterns parameterized by compile-time `PerRuleSpec`, split by
//!    first-principle delivery (`OptDelivery::TableDriven` vs `OptDelivery::CodegenOnly`) into
//!    `CodecOptPlan`.
//! 3. **Phase 3 — Scheduling & Dispatch (`schedule.rs`)**: `.vasn-profile` `unroll`/`hot`/`api`
//!    policy resolution, Cold Gain Gate evaluation (on `CodegenOnly` candidates only), monotonic
//!    `UnrollReason` (`AUTO | HOT`), and Table VM eligibility (`SchedulePlan`).
//! 4. **Phase 4 — Code Emission (`rust_common/`, `rust_aper/`, `rust_uper/`)**: strictly isolated
//!    APER (`vasn-codec-aper`) and UPER (`vasn-codec-uper`) emitters generating zero-`Vec`
//!    `#![no_std]` Rust modules.

pub mod ir_query;
pub mod model;
pub mod opt;
pub mod profile;
pub mod rust_aper;
pub mod rust_common;
pub mod rust_uper;
pub mod schedule;

pub use model::{
    BoxEdge, CompactedIr, DataModel, EdgeStorage, FlatIePlan, build_data_model,
};
pub use opt::{
    BatchBoolPlan, BatchIntPlan, BatchStructPlan, CodecOptPlan, FusedBitField, FusedBitKind,
    OptCandidate, OptDelivery, OptPatternKind, PerRuleSpec, SeqOfOptPlan, SeqOptPlan,
    SparsePreambleRun, TableBitWindowRun, TableBitWindowSlotKind, TableBitWindowSlotPlan,
    TableBitWindowSlotSpec, analyze_codec_opts,
};
pub use profile::{
    ApiExportPolicy, CodegenConfig, CodegenError, CodegenProfile, CodegenRule, CodegenStats,
    GeneratedCode, UnrollPolicy,
};
pub use schedule::{SchedulePlan, UnrollReason, schedule_codegen};

use vasn_ir::IrTables;

/// Layered codegen plan composing the three independent compilation phases:
/// - `model`: frozen Phase 1 [`DataModel`] (ABI, reachability, indirection, flattening, lifetimes)
/// - `opt`: Phase 2 [`CodecOptPlan`] (unified ABI-preserving optimization catalog)
/// - `schedule`: Phase 3 [`SchedulePlan`] (per-type `EmitMode`, `UnrollReason`, Table VM & API sets)
#[derive(Clone, Debug)]
pub struct CodegenPlan {
    /// Target encoding rule (`Aper` or `Uper`).
    pub rule: CodegenRule,
    /// Phase 1 frozen data model & ABI shape.
    pub model: DataModel,
    /// Phase 2 unified codec optimization recognition catalog.
    pub opt: CodecOptPlan,
    /// Phase 3 emit-mode schedule & Table VM / API dispatch plan.
    pub schedule: SchedulePlan,
}

/// Executes the 3-phase codegen planner (`build_data_model` -> `analyze_codec_opts` ->
/// `schedule_codegen`) and returns a layered [`CodegenPlan`].
pub fn plan_codegen(
    tables: &IrTables<'_>,
    config: &CodegenConfig,
) -> Result<CodegenPlan, CodegenError> {
    let model = build_data_model(tables, config)?;
    let opt = analyze_codec_opts(tables, &model);
    let schedule = schedule_codegen(tables, &model, &opt, config)?;
    Ok(CodegenPlan {
        rule: config.rule,
        model,
        opt,
        schedule,
    })
}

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
