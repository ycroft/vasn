//! Orthogonal `Table` / `Unrolled` APER & UPER Rust Code Generation Backend (`AGENTS.md §3.2, §4.1`).
//!
//! Organized as a strictly unidirectional 4-phase pipeline with zero backward dependencies:
//! 1. **Phase 1 — Data Model & ABI Shaping ([`model`])**: root reachability, value-containment
//!    cycle breaking (`EdgeStorage::BoxedRef`), linear-time Tarjan SCC recursion detection, opt-in
//!    3GPP ProtocolIE structural flattening (`flatten_ie`), unified [`LogicalType`] graph,
//!    and lifetime `'a` analysis.
//! 2. **Phase 2 — Unified Optimization & Scheduling ([`decide`])**: single authoritative decision
//!    owner consuming `(&DataModel, &RuleIrView, &DecisionConfig)` and emitting a verified
//!    [`CodecDecisions`] containing per-type [`TypeDecision`] records (3-state [`ExecTier`],
//!    [`InlineHint`], monotonic [`UnrollReason`], canonical [`SeqRootSegment`] streams, all active
//!    SIMD / Table / SROA plans, and complete diagnostic ledger).
//! 3. **Phase 3 — Backend-Independent Lowering ([`lower`])**: lowers verified Phases 1–2 outputs
//!    into concrete target-independent [`LoweredCodec`] data structures (`RuntimeIrTables`,
//!    `TableImage`, `CustomOpTable`, dependency-closed `EmittedImpl` index tags) with mandatory
//!    [`verify_lowered`] checking.
//! 4. **Phase 4 — Pure Code Emission (`rust_common/`, `rust_aper/`, `rust_uper/`)**: strictly
//!    isolated APER (`vasn-codec-aper`) and UPER (`vasn-codec-uper`) renderers translating
//!    `(&DataModel, &RuleIrView, &CodecDecisions, &LoweredCodec, &EmitOptions)` directly into
//!    `#![no_std]` Rust modules with zero optimization heuristics or IR mutation.

pub mod decide;
pub mod ir_view;
pub mod lower;
pub mod model;
pub mod profile;
pub mod rust_aper;
pub mod rust_common;
pub mod rust_uper;

pub use decide::{
    BatchBoolPlan, BatchIntPlan, BatchStructPlan, ChoicePlan, CodecDecisions, CostModel,
    DecisionConfig, EnumPlan, ExecTier, FusedBitField, FusedBitKind, InlineHint, OpenTypeDispatch,
    OpenTypePlan, OptDelivery, OptDiagnostic, OptDiagnosticKind, SeqOfDecision, SeqRootSegment,
    SparsePreambleRun, StructBodyPlan, StructPlan, TableBitWindowRun, TableBitWindowSlotPlan,
    TypeDecision, TypePlanKind, UnrollReason, decide_codegen, verify_decisions,
};
pub use ir_view::{
    IntScalar, RuleIrView, TableBitWindowSlotKind, TableBitWindowSlotSpec, TableIocKeyKind,
};
pub use lower::{LoweredCodec, lower_codec, verify_lowered};
pub use model::{
    ChoiceArmModel, ChoiceModel, DataModel, EdgeStorage, EnumModel, ExtItemModel, FieldModel,
    FlatModelStats, KeyedOpenTypeRef, LogicalType, ModelConfig, OpenTypeEntryModel, OpenTypeModel,
    OptionalRepr, SeqOfModel, StructModel, build_data_model,
};
pub use profile::{
    ApiExportPolicy, CodegenConfig, CodegenError, CodegenProfile, CodegenRule, CodegenStats,
    DEFAULT_ARENA_REF_OPT_BYTES, GeneratedCode, UnrollPolicy,
};

use vasn_ir::IrTables;

/// Configuration slice strictly visible to Phase 4 (`rust_common/` / `rust_aper/` / `rust_uper/`).
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct EmitOptions {
    /// Emit `#![no_std]` and `#![recursion_limit = "256"]` crate-level attributes at file top.
    pub no_std_header: bool,
}

impl EmitOptions {
    /// Projects the Phase 4 emission options from a full [`CodegenConfig`].
    #[inline]
    pub const fn from_codegen_config(config: &CodegenConfig) -> Self {
        Self {
            no_std_header: config.no_std_header,
        }
    }
}

/// Layered codegen plan composing Phase 1 ([`DataModel`]) and Phase 2 ([`CodecDecisions`]).
#[derive(Clone, Debug)]
pub struct CodegenPlan {
    /// Target encoding rule (`Aper` or `Uper`).
    pub rule: CodegenRule,
    /// Phase 1 frozen data model & ABI shape.
    pub model: DataModel,
    /// Phase 2 unified optimization & scheduling decisions.
    pub decisions: CodecDecisions,
}

/// Executes Phases 1–2 (`build_data_model` -> `decide_codegen`) and returns a verified
/// [`CodegenPlan`].
pub fn plan_codegen(
    tables: &IrTables<'_>,
    config: &CodegenConfig,
) -> Result<CodegenPlan, CodegenError> {
    let model_cfg = ModelConfig::from_codegen_config(config);
    let model = build_data_model(tables, &model_cfg)?;
    let ir = RuleIrView::new(tables, config.rule);
    let decision_cfg = DecisionConfig::from_codegen_config(config);
    let decisions = decide_codegen(&model, &ir, &decision_cfg)?;
    Ok(CodegenPlan {
        rule: config.rule,
        model,
        decisions,
    })
}

/// Generates a complete `#![no_std]` Rust APER or UPER codec module from compiled `vasn-ir` tables
/// via the full 4-phase pipeline (`Model` -> `Decide` -> `Lower` -> `Emit`).
pub fn generate_rust(
    tables: &IrTables<'_>,
    config: &CodegenConfig,
) -> Result<GeneratedCode, CodegenError> {
    let plan = plan_codegen(tables, config)?;
    let ir = RuleIrView::new(tables, config.rule);
    let lowered = lower_codec(&plan.model, &ir, &plan.decisions)?;
    let opts = EmitOptions::from_codegen_config(config);
    match config.rule {
        CodegenRule::Aper => {
            rust_aper::emit_aper_rust(&plan.model, &ir, &plan.decisions, &lowered, &opts)
        }
        CodegenRule::Uper => {
            rust_uper::emit_uper_rust(&plan.model, &ir, &plan.decisions, &lowered, &opts)
        }
    }
}
