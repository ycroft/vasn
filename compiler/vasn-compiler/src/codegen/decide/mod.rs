//! Phase 2 — Unified Optimization & Policy Decision Engine (`CodecDecisions`).
//!
//! Single authoritative place where ALL optimization pattern recognition, `.vasn-profile`
//! `unroll`/`hot`/`api` policies, centralized [`CostModel`] gates, mutual-exclusion priorities,
//! `ExecTier` assignment, UPER SROA analysis, and function inlining attributes are resolved once
//! and mechanically verified via [`verify_decisions`].
//!
//! Consumes strictly read-only Phase 1 [`DataModel`] + [`RuleIrView`] + [`DecisionConfig`]
//! (never mutates `DataModel`, never accesses raw `IrTables::members`, and never reads
//! `aper_type` under UPER).

pub mod bit_window;
pub mod cost_model;
pub mod preamble;
pub mod seq_of;
pub mod sroa;
pub mod verify;

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use vasn_ir::TypeId;

use crate::codegen::ir_view::RuleIrView;
use crate::codegen::model::{
    DataModel, EdgeStorage, ExtItemModel, FieldModel, LogicalType, StructModel,
};
use crate::codegen::profile::{ApiExportPolicy, CodegenConfig, CodegenError, CodegenRule, UnrollPolicy};

pub use bit_window::{
    FusedBitField, FusedBitKind, FusedBitRun, TableBitWindowRun, TableBitWindowSlotPlan,
};
pub use cost_model::CostModel;
pub use preamble::SparsePreambleRun;
pub use seq_of::{
    BatchBoolPlan, BatchIntPlan, BatchStructPlan, SeqOfDecision, is_batch_bool_elem,
};
pub use verify::verify_decisions;

use seq_of::SeqOfCandidate;

/// Configuration slice strictly visible to Phase 2 (`decide/`).
///
/// Holds all performance/policy knobs (`unroll`, `hot_types`, `hot_depth`, `api_export`, `cost`)
/// while intentionally excluding Phase 1 ABI-shaping flags (`flatten_protocol_ie`, `roots`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DecisionConfig {
    /// Global unrolling policy (`None`, `Auto`, or `All`).
    pub unroll: UnrollPolicy,
    /// Explicitly promoted hot ASN.1 type names.
    pub hot_types: Vec<String>,
    /// Bounded BFS propagation depth from `hot_types`.
    pub hot_depth: u8,
    /// Public API export visibility policy (`Roots` vs `All`).
    pub api_export: ApiExportPolicy,
    /// Centralized optimization & inlining cost thresholds.
    pub cost: CostModel,
}

impl DecisionConfig {
    /// Projects the Phase 2 decision config slice from a full [`CodegenConfig`].
    pub fn from_codegen_config(config: &CodegenConfig) -> Self {
        Self {
            unroll: config.profile.unroll,
            hot_types: config.profile.hot_types.clone(),
            hot_depth: config.profile.hot_depth,
            api_export: config.profile.api_export,
            cost: config.profile.cost,
        }
    }

    /// Returns `true` when operating in Pure Table mode (`unroll = none` with zero `hot_types`).
    #[inline]
    pub fn is_pure_table(&self) -> bool {
        self.unroll == UnrollPolicy::None && self.hot_types.is_empty()
    }
}

/// First-class 4-state execution tier replacing the legacy 2-state `EmitMode` + side-set split.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum ExecTier {
    /// Dispatched via shared `#[repr(C)]` Table VM (`.rodata` descriptors, zero per-type bodies).
    TableVm,
    /// Dispatched via dedicated APER 3GPP flattened IE engine (`table::flat_ie`), pre-constrained
    /// before promotion so `AUTO`/`HOT`/`All` never corrupt it.
    FlatTable,
    /// Naturally non-table type emitted as cold per-type generated code (`#[inline(never)]`).
    ColdGen,
    /// Explicitly promoted to specialized per-type unrolled code (`AUTO`, `HOT`, or `unroll = all`).
    Unrolled,
}

/// Compiler-decided Rust function inlining attribute for Phase 4 emission.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum InlineHint {
    /// `#[inline(always)]`
    Always,
    /// `#[inline]`
    Normal,
    /// `#[inline(never)]`
    Never,
}

impl InlineHint {
    /// Renders the exact Rust attribute string.
    #[inline]
    pub const fn as_rust_attr(self) -> &'static str {
        match self {
            Self::Always => "#[inline(always)]",
            Self::Normal => "#[inline]",
            Self::Never => "#[inline(never)]",
        }
    }
}

/// Zero-dependency bitflags describing why a type was promoted to [`ExecTier::Unrolled`].
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct UnrollReason(u8);

impl UnrollReason {
    /// No unroll reason (`TableVm`, `FlatTable`, or `ColdGen`).
    pub const NONE: Self = Self(0);
    /// Promoted / activated via automatic heuristic gain analysis (`unroll = auto`).
    pub const AUTO: Self = Self(1 << 0);
    /// Promoted via `.vasn-profile` `hot` path propagation or `unroll = all`.
    pub const HOT: Self = Self(1 << 1);

    /// Returns `true` if no reason bits are set.
    #[inline]
    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }

    /// Returns `true` if the `AUTO` bit is set.
    #[inline]
    pub const fn is_auto(self) -> bool {
        (self.0 & Self::AUTO.0) != 0
    }

    /// Returns `true` if the `HOT` bit is set.
    #[inline]
    pub const fn is_hot(self) -> bool {
        (self.0 & Self::HOT.0) != 0
    }

    /// Returns the monotonic bitwise union of `self` and `other`.
    #[inline]
    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }
}

/// First-principle delivery mechanism separating pure `.rodata` Table optimizations from
/// per-type generated code optimizations.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum OptDelivery {
    /// Driven purely by `.rodata` descriptors inside the shared Table VM / 6-ISA SIMD kernels
    /// (zero per-type code generation; never triggers auto-unrolling).
    TableDriven,
    /// Requires per-type generated codec code/callbacks/inlining (evaluated by [`CostModel`]
    /// cold gain gates under `unroll = auto`).
    CodegenOnly,
}

/// Diagnostic classification of every recognized optimization candidate (whether activated or
/// blocked by policy/cost gates), consumed by CLI/Studio/Pareto tooling.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OptDiagnosticKind {
    /// Single- or cross-layer `FixedBitWindow` runs (`CodegenOnly`).
    FixedBitWindow {
        /// Number of fused runs on the struct.
        run_count: usize,
        /// Top-level root fields covered across all runs.
        fused_fields: usize,
        /// Leaf scalar fields covered across all runs (including flattened nested structs).
        fused_leaf_fields: usize,
        /// Number of bit-reads saved (`fused_leaf_fields - run_count`).
        saved_reads: usize,
        /// Total root field count of the anchor struct.
        root_cnt: usize,
        /// `true` if at least one fused run crosses into a nested `SEQUENCE`/`SET`.
        is_cross_layer: bool,
    },
    /// Pure `.rodata` Table VM `BitWindowRun` runs (`TableDriven`).
    TableBitWindow {
        /// Number of Table `BitWindowRun` entries.
        run_count: usize,
        /// Total leaf scalar slots covered.
        slot_count: usize,
    },
    /// 6-ISA `bit_bool` list batching (`TableDriven`).
    BatchBool(BatchBoolPlan),
    /// 6-ISA `batch_int` constrained integer list batching (`TableDriven`).
    BatchConstrainedInt(BatchIntPlan),
    /// 2-layer `BatchStruct` fixed-width struct list SIMD batching (`CodegenOnly`).
    BatchStruct {
        /// Concrete element `SEQUENCE`/`SET` `TypeId`.
        elem_tid: TypeId,
        /// Exact element bit stride (`1..=64`).
        stride_bits: u32,
    },
    /// 1-layer sparse `PreambleScan` runs (`CodegenOnly`).
    SparsePreamble {
        /// Number of contiguous optional/default runs.
        run_count: usize,
        /// Total root fields covered across all sparse preamble runs.
        covered_fields: usize,
        /// Total root `OPTIONAL`/`DEFAULT` preamble bit count.
        opt_count: usize,
        /// Total root member count of the anchor struct.
        root_cnt: usize,
    },
    /// Fused `ext_bit + preamble` (`2..=64` bits) single header read/write.
    SeqHeaderFusion {
        /// Total fused header bit width (`opt_count + 1`).
        total_bits: u32,
    },
    /// Fused `ext_bit(0) + root_idx` single `CHOICE` encode write.
    ChoiceHeaderFusion {
        /// Total fused header bit width (`idx_bits + 1`).
        total_bits: u32,
    },
    /// 3GPP `--flatten-protocol-ie` structural flattening (`TableDriven`).
    FlatProtocolIe,
}

/// Complete diagnostic record for one recognized optimization candidate.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OptDiagnostic {
    /// Anchor [`TypeId`] where the optimization applies.
    pub anchor: TypeId,
    /// First-principle delivery mode (`TableDriven` vs `CodegenOnly`).
    pub delivery: OptDelivery,
    /// Types atomically required when `delivery == CodegenOnly`.
    pub required_unroll: Vec<TypeId>,
    /// Whether this candidate satisfies the [`CostModel`] cold gain gate.
    pub passes_cold_gain_gate: bool,
    /// Whether this candidate was actually activated in final [`CodecDecisions`].
    pub activated: bool,
    /// Pattern-specific payload & metrics.
    pub kind: OptDiagnosticKind,
}

/// Orthogonal Table-IOC vs Unrolled-codec dispatch requirement for a keyed `OpenType` enum.
///
/// A single keyed `OpenType` may be owned by both a `TableVm` parent (requiring `#[repr(C, u16)]`
/// and `IocTableLayout`) and an `Unrolled`/`ColdGen` parent or root (requiring generated
/// `__decode_with_key_into` / `encode_with_key`).
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct OpenTypeDispatch {
    /// `true` if owned by at least one `ExecTier::TableVm` `SEQUENCE`/`SET` (`#[repr(C, u16)]`).
    pub needs_table_ioc: bool,
    /// `true` if referenced by a root or non-`TableVm` parent (or not owned by any `TableVm` parent).
    pub needs_unrolled_codec: bool,
}

/// Unified per-type decision record replacing the legacy ~20 parallel maps/sets.
#[derive(Clone, Debug)]
pub struct TypeDecision {
    /// Final execution tier (`TableVm`, `FlatTable`, `ColdGen`, or `Unrolled`).
    pub tier: ExecTier,
    /// Monotonic bitflags explaining why this type is `Unrolled` (`NONE` otherwise).
    pub reasons: UnrollReason,
    /// Decided Rust inline hint for `__decode_into` / `decode` / `__decode_with_key_into`.
    pub decode_inline: InlineHint,
    /// Decided Rust inline hint for `encode` / `encode_with_key`.
    pub encode_inline: InlineHint,
    /// `true` if extension decoding/encoding is outlined into `#[cold] #[inline(never)]`.
    pub outline_extensions: bool,
    /// Activated unrolled/cold-gen `FixedBitWindow` runs (empty for `TableVm` / `FlatTable`).
    pub fused_bit_windows: Vec<FusedBitRun>,
    /// Activated `.rodata` Table VM `BitWindowRun`s (non-empty only for `TableVm`).
    pub table_bit_windows: Vec<TableBitWindowRun>,
    /// Activated 1-layer sparse `PreambleScan` runs (empty for `TableVm` / `FlatTable`).
    pub sparse_preambles: Vec<SparsePreambleRun>,
    /// Fused header bit width (`ext_bit + preamble` for `Struct`, `ext_bit(0) + root_idx` for `Choice`).
    pub header_fusion_bits: Option<u32>,
    /// `true` if this is a non-extensible 1-variant `ENUMERATED` (0-bit constant shortcut).
    pub is_unit_enum: bool,
    /// Orthogonal `BatchStruct` element capability (`(stride_bits, fields)` -> emit
    /// `__from_bit_window` / `__to_bit_window` on this element `SEQUENCE`/`SET`).
    pub emit_bit_window_methods: Option<(u32, Vec<FusedBitField>)>,
    /// UPER SROA pure-register root arm offsets triggering split `encode_pdu` / `__encode_pdu_slow`.
    pub sroa_split_arms: Option<Vec<usize>>,
    /// UPER SROA single-field wrapper `SEQUENCE` delegating `encode_pdu` directly to field `0`.
    pub sroa_delegate_field: Option<usize>,
    /// Table-IOC vs unrolled-codec dispatch requirement (populated for `KeyedOpenType`).
    pub open_type_dispatch: Option<OpenTypeDispatch>,
    /// IOC keys using `encode_open_type_predicted_in_place` instead of `_dyn` (when both parent
    /// `KeyedOpenType` and arm target are `HOT`).
    pub open_type_in_place_arms: BTreeSet<i64>,
}

impl TypeDecision {
    fn new(tier: ExecTier) -> Self {
        Self {
            tier,
            reasons: UnrollReason::NONE,
            decode_inline: InlineHint::Normal,
            encode_inline: InlineHint::Normal,
            outline_extensions: false,
            fused_bit_windows: Vec::new(),
            table_bit_windows: Vec::new(),
            sparse_preambles: Vec::new(),
            header_fusion_bits: None,
            is_unit_enum: false,
            emit_bit_window_methods: None,
            sroa_split_arms: None,
            sroa_delegate_field: None,
            open_type_dispatch: None,
            open_type_in_place_arms: BTreeSet::new(),
        }
    }
}

/// Phase 2 output: complete, mechanically verified decision table consumed read-only by Phase 3.
#[derive(Clone, Debug)]
pub struct CodecDecisions {
    /// `true` when `config.unroll == UnrollPolicy::All` (Full-Unroll).
    pub forced_unrolled: bool,
    /// Per-active-type unified decision records.
    pub types: BTreeMap<TypeId, TypeDecision>,
    /// Orthogonal `SEQUENCE OF`/`SET OF` optimization decisions keyed by concrete `SeqOf` `TypeId`.
    pub seq_ofs: BTreeMap<TypeId, SeqOfDecision>,
    /// Optional public API export allowlist (`None` exports every nominal type).
    pub api_allowlist: Option<BTreeSet<TypeId>>,
    /// Complete diagnostic catalog of all recognized candidates (activated and gate-blocked).
    pub diagnostics: Vec<OptDiagnostic>,
}

impl CodecDecisions {
    /// Returns the unified [`TypeDecision`] for `tid`, if active.
    #[inline]
    pub fn decision(&self, tid: TypeId) -> Option<&TypeDecision> {
        self.types.get(&tid)
    }

    /// Returns the assigned [`ExecTier`] for `tid` (defaulting to [`ExecTier::TableVm`]).
    #[inline]
    pub fn tier_of(&self, tid: TypeId) -> ExecTier {
        self.types
            .get(&tid)
            .map_or(ExecTier::TableVm, |d| d.tier)
    }

    /// Returns the assigned [`UnrollReason`] bitflags for `tid` (defaulting to `NONE`).
    #[inline]
    pub fn reasons_of(&self, tid: TypeId) -> UnrollReason {
        self.types
            .get(&tid)
            .map_or(UnrollReason::NONE, |d| d.reasons)
    }

    /// Returns `true` if `tid` was promoted along a `HOT` path (or via `unroll = all`).
    #[inline]
    pub fn is_hot(&self, tid: TypeId) -> bool {
        self.reasons_of(tid).is_hot()
    }

    /// Returns `true` if `tid` has `UnrollReason::AUTO` set.
    #[inline]
    pub fn is_auto_unrolled(&self, tid: TypeId) -> bool {
        self.reasons_of(tid).is_auto()
    }

    /// Returns `true` if `tid` is permitted to export public `decode`/`encode`/`*_pdu` APIs.
    #[inline]
    pub fn is_api_exported(&self, tid: TypeId) -> bool {
        match &self.api_allowlist {
            None => true,
            Some(allowed) => allowed.contains(&tid),
        }
    }

    /// Returns the resolved [`SeqOfDecision`] for `tid` (resolving aliases).
    #[inline]
    pub fn seq_of_decision(&self, ir: &RuleIrView<'_>, tid: TypeId) -> &SeqOfDecision {
        let concrete = ir.resolve_alias(tid);
        self.seq_ofs
            .get(&concrete)
            .unwrap_or(&SeqOfDecision::Standard)
    }

    /// Returns `true` if `tid` is a keyed `OpenType` requiring unrolled `decode_with_key`/`encode_with_key`.
    #[inline]
    pub fn needs_unrolled_open_type_codec(&self, tid: TypeId) -> bool {
        self.types
            .get(&tid)
            .and_then(|d| d.open_type_dispatch)
            .is_none_or(|ot| ot.needs_unrolled_codec)
    }

    /// Returns all recognized optimization diagnostics across the compilation unit.
    #[inline]
    pub fn diagnostics(&self) -> &[OptDiagnostic] {
        &self.diagnostics
    }
}

/// Internal candidate storage during Phase 2 before final activation.
struct RawFbwCandidate {
    anchor: TypeId,
    runs: Vec<FusedBitRun>,
    required_unroll: Vec<TypeId>,
    passes_cold_gain_gate: bool,
    diag_idx: usize,
}

struct RawSparseCandidate {
    anchor: TypeId,
    runs: Vec<SparsePreambleRun>,
    passes_cold_gain_gate: bool,
    diag_idx: usize,
}

struct RawBatchStructCandidate {
    anchor: TypeId,
    plan: BatchStructPlan,
    required_unroll: Vec<TypeId>,
    passes_cold_gain_gate: bool,
    diag_idx: usize,
}

/// Executes Phase 2 (`Decide`): unified pattern recognition, policy resolution, monotonic tier
/// promotion, SROA/inline decisions, and mandatory invariant verification (`verify_decisions`).
pub fn decide_codegen(
    model: &DataModel,
    ir: &RuleIrView<'_>,
    config: &DecisionConfig,
) -> Result<CodecDecisions, CodegenError> {
    // ── Step 0: Strict Config & `--hot` Type Validation (Unconditional Across All Policies) ──
    config.cost.validate().map_err(CodegenError::InvalidConfig)?;
    let hot_seeds = resolve_hot_seed_types(model, ir, config)?;

    let mut diagnostics: Vec<OptDiagnostic> = Vec::new();
    let mut flat_table_only: BTreeSet<TypeId> = BTreeSet::new();
    let mut naturally_non_table_seqs: BTreeSet<TypeId> = BTreeSet::new();
    let mut table_eligible_choice_cap: BTreeSet<TypeId> = BTreeSet::new();

    let mut fbw_candidates: Vec<RawFbwCandidate> = Vec::new();
    let mut sparse_candidates: Vec<RawSparseCandidate> = Vec::new();
    let mut batch_struct_candidates: Vec<RawBatchStructCandidate> = Vec::new();
    let mut table_bw_candidates: BTreeMap<TypeId, (Vec<TableBitWindowRun>, usize)> =
        BTreeMap::new();
    let mut seq_header_fusions: BTreeMap<TypeId, u32> = BTreeMap::new();
    let mut choice_header_fusions: BTreeMap<TypeId, (u32, usize)> = BTreeMap::new();
    let mut unit_enums: BTreeSet<TypeId> = BTreeSet::new();
    let mut seq_ofs: BTreeMap<TypeId, SeqOfDecision> = BTreeMap::new();

    // ── Step 1: Capability Classification & Unified Candidate Discovery ──
    for (tid, ltype) in model.active_types() {
        match ltype {
            LogicalType::FlatIeContainer(_)
            | LogicalType::FlatChoiceExt(_)
            | LogicalType::FlatPduEnvelope(_) => {
                flat_table_only.insert(tid);
                diagnostics.push(OptDiagnostic {
                    anchor: tid,
                    delivery: OptDelivery::TableDriven,
                    required_unroll: Vec::new(),
                    passes_cold_gain_gate: false,
                    activated: true,
                    kind: OptDiagnosticKind::FlatProtocolIe,
                });
            }
            LogicalType::Struct(s) => {
                if !can_struct_use_table_vm(ir, s) {
                    naturally_non_table_seqs.insert(tid);
                }

                let root_cnt = s.root_fields.len();
                let fused_runs = bit_window::find_fused_bit_runs(model, ir, &config.cost, s);
                let table_runs =
                    bit_window::find_table_bit_window_runs(model, ir, &config.cost, tid, s);
                let sparse_runs =
                    preamble::find_sparse_preamble_runs(s, config.cost.min_sparse_preamble_run);
                let header_bits = preamble::analyze_seq_header_fusion(ir, s);

                if !fused_runs.is_empty() {
                    let fused_fields: usize = fused_runs.iter().map(|r| r.fields.len()).sum();
                    let fused_leaf_fields: usize = fused_runs
                        .iter()
                        .map(|r| r.fields.iter().map(FusedBitField::leaf_count).sum::<usize>())
                        .sum();
                    let saved_reads = fused_leaf_fields - fused_runs.len();
                    let passes_cold_gain_gate = config.cost.passes_bit_window_cold_gate(
                        saved_reads,
                        fused_fields,
                        root_cnt,
                    );

                    let mut required_unroll = vec![tid];
                    let mut seen = BTreeSet::new();
                    seen.insert(tid);
                    let mut nested = Vec::new();
                    for run in &fused_runs {
                        for f in &run.fields {
                            f.collect_nested_seqs(&mut nested);
                        }
                    }
                    let is_cross_layer = !nested.is_empty();
                    for child_tid in nested {
                        if seen.insert(child_tid) {
                            required_unroll.push(child_tid);
                        }
                    }

                    let diag_idx = diagnostics.len();
                    diagnostics.push(OptDiagnostic {
                        anchor: tid,
                        delivery: OptDelivery::CodegenOnly,
                        required_unroll: required_unroll.clone(),
                        passes_cold_gain_gate,
                        activated: false,
                        kind: OptDiagnosticKind::FixedBitWindow {
                            run_count: fused_runs.len(),
                            fused_fields,
                            fused_leaf_fields,
                            saved_reads,
                            root_cnt,
                            is_cross_layer,
                        },
                    });
                    fbw_candidates.push(RawFbwCandidate {
                        anchor: tid,
                        runs: fused_runs,
                        required_unroll,
                        passes_cold_gain_gate,
                        diag_idx,
                    });
                }

                if !table_runs.is_empty() {
                    let slot_count = table_runs.iter().map(|r| r.slots.len()).sum();
                    let diag_idx = diagnostics.len();
                    diagnostics.push(OptDiagnostic {
                        anchor: tid,
                        delivery: OptDelivery::TableDriven,
                        required_unroll: Vec::new(),
                        passes_cold_gain_gate: false,
                        activated: false,
                        kind: OptDiagnosticKind::TableBitWindow {
                            run_count: table_runs.len(),
                            slot_count,
                        },
                    });
                    table_bw_candidates.insert(tid, (table_runs, diag_idx));
                }

                if !sparse_runs.is_empty() {
                    let passes_cold_gain_gate =
                        config.cost.passes_sparse_preamble_cold_gate(root_cnt);
                    let covered_fields = sparse_runs.iter().map(|r| r.member_count).sum();
                    let diag_idx = diagnostics.len();
                    diagnostics.push(OptDiagnostic {
                        anchor: tid,
                        delivery: OptDelivery::CodegenOnly,
                        required_unroll: vec![tid],
                        passes_cold_gain_gate,
                        activated: false,
                        kind: OptDiagnosticKind::SparsePreamble {
                            run_count: sparse_runs.len(),
                            covered_fields,
                            opt_count: s.opt_root_count,
                            root_cnt,
                        },
                    });
                    sparse_candidates.push(RawSparseCandidate {
                        anchor: tid,
                        runs: sparse_runs,
                        passes_cold_gain_gate,
                        diag_idx,
                    });
                }

                if let Some(total_bits) = header_bits {
                    seq_header_fusions.insert(tid, total_bits);
                    diagnostics.push(OptDiagnostic {
                        anchor: tid,
                        delivery: OptDelivery::TableDriven,
                        required_unroll: Vec::new(),
                        passes_cold_gain_gate: false,
                        activated: true,
                        kind: OptDiagnosticKind::SeqHeaderFusion { total_bits },
                    });
                }
            }
            LogicalType::Choice(c) => {
                if !c.root_arms.is_empty()
                    && c.root_arms.len() + c.ext_arms.len() < usize::from(u16::MAX)
                {
                    table_eligible_choice_cap.insert(tid);
                }
                if let Some(total_bits) = preamble::analyze_choice_header_fusion(ir, c) {
                    let diag_idx = diagnostics.len();
                    diagnostics.push(OptDiagnostic {
                        anchor: tid,
                        delivery: OptDelivery::CodegenOnly,
                        required_unroll: Vec::new(),
                        passes_cold_gain_gate: false,
                        activated: false,
                        kind: OptDiagnosticKind::ChoiceHeaderFusion { total_bits },
                    });
                    choice_header_fusions.insert(tid, (total_bits, diag_idx));
                }
            }
            LogicalType::SeqOf(so) => {
                if let Some(cand) = seq_of::analyze_seq_of_candidate(model, ir, &config.cost, so) {
                    match cand {
                        SeqOfCandidate::Bool(bb) => {
                            seq_ofs.insert(tid, SeqOfDecision::BatchBool(bb));
                            diagnostics.push(OptDiagnostic {
                                anchor: tid,
                                delivery: OptDelivery::TableDriven,
                                required_unroll: Vec::new(),
                                passes_cold_gain_gate: false,
                                activated: true,
                                kind: OptDiagnosticKind::BatchBool(bb),
                            });
                        }
                        SeqOfCandidate::Int(bi) => {
                            seq_ofs.insert(tid, SeqOfDecision::BatchInt(bi));
                            diagnostics.push(OptDiagnostic {
                                anchor: tid,
                                delivery: OptDelivery::TableDriven,
                                required_unroll: Vec::new(),
                                passes_cold_gain_gate: false,
                                activated: true,
                                kind: OptDiagnosticKind::BatchConstrainedInt(bi),
                            });
                        }
                        SeqOfCandidate::Struct(bs) => {
                            let mut required_unroll = vec![tid, bs.elem_tid];
                            let mut seen = BTreeSet::new();
                            seen.insert(tid);
                            seen.insert(bs.elem_tid);
                            let mut nested = Vec::new();
                            for f in &bs.fields {
                                f.collect_nested_seqs(&mut nested);
                            }
                            for child_tid in nested {
                                if seen.insert(child_tid) {
                                    required_unroll.push(child_tid);
                                }
                            }
                            let diag_idx = diagnostics.len();
                            let passes_cold_gain_gate = bs.passes_cold_gain_gate;
                            diagnostics.push(OptDiagnostic {
                                anchor: tid,
                                delivery: OptDelivery::CodegenOnly,
                                required_unroll: required_unroll.clone(),
                                passes_cold_gain_gate,
                                activated: false,
                                kind: OptDiagnosticKind::BatchStruct {
                                    elem_tid: bs.elem_tid,
                                    stride_bits: bs.stride_bits,
                                },
                            });
                            batch_struct_candidates.push(RawBatchStructCandidate {
                                anchor: tid,
                                plan: bs,
                                required_unroll,
                                passes_cold_gain_gate,
                                diag_idx,
                            });
                        }
                    }
                }
            }
            LogicalType::Enum(e) if !e.extensible && e.root_count == 1 => {
                unit_enums.insert(tid);
            }
            _ => {}
        }
    }

    // ── Step 2: Monotonic Tier Promotion (with `FlatTableOnly` Pre-Constrained) ──
    let mut promoted_unrolled: BTreeMap<TypeId, bool> = BTreeMap::new();
    let mut reasons: BTreeMap<TypeId, UnrollReason> = BTreeMap::new();
    for (tid, _) in model.active_types() {
        promoted_unrolled.insert(tid, false);
        reasons.insert(tid, UnrollReason::NONE);
    }

    let promote = |promoted: &mut BTreeMap<TypeId, bool>,
                   reasons: &mut BTreeMap<TypeId, UnrollReason>,
                   tid: TypeId,
                   reason: UnrollReason| {
        // Hard pre-constraint: flattened nominal types NEVER promote out of `FlatTable`.
        if flat_table_only.contains(&tid) || !promoted.contains_key(&tid) {
            return;
        }
        promoted.insert(tid, true);
        let prev = reasons.get(&tid).copied().unwrap_or(UnrollReason::NONE);
        reasons.insert(tid, prev.union(reason));
    };

    let forced_unrolled = config.unroll == UnrollPolicy::All;
    let auto_enabled = config.unroll == UnrollPolicy::Auto;
    let mut hot_set = BTreeSet::new();

    if config.is_pure_table() {
        // Pure Table: zero promotions.
    } else if forced_unrolled {
        for (tid, _) in model.active_types() {
            promote(&mut promoted_unrolled, &mut reasons, tid, UnrollReason::HOT);
        }
        let both = UnrollReason::HOT.union(UnrollReason::AUTO);
        for c in &batch_struct_candidates {
            for &t in &c.required_unroll {
                promote(&mut promoted_unrolled, &mut reasons, t, both);
            }
        }
        for c in &fbw_candidates {
            for &t in &c.required_unroll {
                promote(&mut promoted_unrolled, &mut reasons, t, both);
            }
        }
        for c in &sparse_candidates {
            promote(&mut promoted_unrolled, &mut reasons, c.anchor, both);
        }
    } else {
        hot_set = propagate_hot_paths(model, ir, config, &hot_seeds);
        if auto_enabled {
            for c in &batch_struct_candidates {
                if c.passes_cold_gain_gate {
                    for &t in &c.required_unroll {
                        promote(&mut promoted_unrolled, &mut reasons, t, UnrollReason::AUTO);
                    }
                }
            }
            for c in &fbw_candidates {
                if c.passes_cold_gain_gate {
                    for &t in &c.required_unroll {
                        promote(&mut promoted_unrolled, &mut reasons, t, UnrollReason::AUTO);
                    }
                }
            }
            for c in &sparse_candidates {
                if c.passes_cold_gain_gate {
                    promote(
                        &mut promoted_unrolled,
                        &mut reasons,
                        c.anchor,
                        UnrollReason::AUTO,
                    );
                }
            }
        }
        for &tid in &hot_set {
            promote(&mut promoted_unrolled, &mut reasons, tid, UnrollReason::HOT);
        }
    }

    // ── Step 3: Dependent Cascade Activation (`BatchStruct` -> `FixedBitWindow` -> `SparsePreamble`) ──
    let mut active_fbw: BTreeMap<TypeId, Vec<FusedBitRun>> = BTreeMap::new();
    let mut active_sparse: BTreeMap<TypeId, Vec<SparsePreambleRun>> = BTreeMap::new();
    let mut active_elem_bw_methods: BTreeMap<TypeId, (u32, Vec<FusedBitField>)> = BTreeMap::new();

    if !config.is_pure_table() {
        // 3a. Activate `BatchStruct` first so any HOT-promoted `SeqOf` promotes its `elem_tid`
        // before `FixedBitWindow`/`SparsePreamble` activation runs.
        for c in &batch_struct_candidates {
            if promoted_unrolled.get(&c.anchor).copied().unwrap_or(false) {
                if !forced_unrolled {
                    for &t in &c.required_unroll {
                        promote(&mut promoted_unrolled, &mut reasons, t, UnrollReason::AUTO);
                    }
                }
                active_elem_bw_methods
                    .entry(c.plan.elem_tid)
                    .or_insert_with(|| (c.plan.stride_bits, c.plan.fields.clone()));
                seq_ofs.insert(c.anchor, SeqOfDecision::BatchStruct(c.plan.clone()));
                diagnostics[c.diag_idx].activated = true;
            }
        }

        // 3b. Activate `FixedBitWindow` on promoted `Unrolled` or free-win `ColdGen` structs.
        for c in &fbw_candidates {
            let anchor_unrolled = promoted_unrolled.get(&c.anchor).copied().unwrap_or(false);
            let anchor_free_win = !forced_unrolled
                && naturally_non_table_seqs.contains(&c.anchor)
                && (auto_enabled || hot_set.contains(&c.anchor));
            if anchor_unrolled || anchor_free_win {
                active_fbw.insert(c.anchor, c.runs.clone());
                diagnostics[c.diag_idx].activated = true;
                if anchor_unrolled && !forced_unrolled {
                    for &t in &c.required_unroll {
                        if auto_enabled || promoted_unrolled.get(&t).copied().unwrap_or(false) {
                            promote(&mut promoted_unrolled, &mut reasons, t, UnrollReason::AUTO);
                        }
                    }
                }
            }
        }

        // 3c. Activate `SparsePreamble` on promoted `Unrolled` or free-win `ColdGen` structs.
        for c in &sparse_candidates {
            let anchor_unrolled = promoted_unrolled.get(&c.anchor).copied().unwrap_or(false);
            let anchor_free_win = !forced_unrolled
                && naturally_non_table_seqs.contains(&c.anchor)
                && (auto_enabled || hot_set.contains(&c.anchor));
            if anchor_unrolled || anchor_free_win {
                active_sparse.insert(c.anchor, c.runs.clone());
                diagnostics[c.diag_idx].activated = true;
                if anchor_unrolled && !forced_unrolled {
                    promote(
                        &mut promoted_unrolled,
                        &mut reasons,
                        c.anchor,
                        UnrollReason::AUTO,
                    );
                }
            }
        }
    }

    // 3d. Finalize `ExecTier` for all non-alias active types.
    let mut tiers: BTreeMap<TypeId, ExecTier> = BTreeMap::new();
    for (tid, ltype) in model.active_types() {
        let is_unrolled = promoted_unrolled.get(&tid).copied().unwrap_or(false);
        let tier = match ltype {
            LogicalType::FlatIeContainer(_)
            | LogicalType::FlatChoiceExt(_)
            | LogicalType::FlatPduEnvelope(_) => ExecTier::FlatTable,
            LogicalType::Struct(_) => {
                if is_unrolled {
                    ExecTier::Unrolled
                } else if naturally_non_table_seqs.contains(&tid) {
                    ExecTier::ColdGen
                } else {
                    ExecTier::TableVm
                }
            }
            LogicalType::Choice(_) => {
                if is_unrolled {
                    ExecTier::Unrolled
                } else if table_eligible_choice_cap.contains(&tid) {
                    ExecTier::TableVm
                } else {
                    ExecTier::ColdGen
                }
            }
            LogicalType::Enum(_) => {
                if is_unrolled {
                    ExecTier::Unrolled
                } else {
                    ExecTier::ColdGen
                }
            }
            LogicalType::KeyedOpenType(_) => {
                // Refined immediately below once all `Struct` tiers are known.
                if is_unrolled {
                    ExecTier::Unrolled
                } else {
                    ExecTier::ColdGen
                }
            }
            LogicalType::SeqOf(_)
            | LogicalType::Leaf(_)
            | LogicalType::FlatSingleIeList(_)
            | LogicalType::FlatEmptyExt
            | LogicalType::Alias { .. } => {
                if is_unrolled {
                    ExecTier::Unrolled
                } else {
                    ExecTier::TableVm
                }
            }
        };
        tiers.insert(tid, tier);
    }

    // Resolve `OpenTypeDispatch` from finalized `Struct` `ExecTier::TableVm` membership + roots.
    let open_type_dispatches = compute_open_type_dispatches(model, ir, &tiers);
    for (&ot_tid, &disp) in &open_type_dispatches {
        if !promoted_unrolled.get(&ot_tid).copied().unwrap_or(false) {
            let tier = if disp.needs_table_ioc && !disp.needs_unrolled_codec {
                ExecTier::TableVm
            } else {
                ExecTier::ColdGen
            };
            tiers.insert(ot_tid, tier);
        }
    }

    // 3e. Single post-promotion `mirror_aliases` pass (guarantees Alias == concrete tier & reasons).
    for (tid, ltype) in model.active_types() {
        if let LogicalType::Alias { concrete, .. } = ltype {
            if *concrete != tid {
                if let Some(&t) = tiers.get(concrete) {
                    tiers.insert(tid, t);
                }
                if let Some(&r) = reasons.get(concrete) {
                    reasons.insert(tid, r);
                }
                if let Some(&p) = promoted_unrolled.get(concrete) {
                    promoted_unrolled.insert(tid, p);
                }
            }
        }
    }

    // ── Step 4: Post-Tier Derived Decisions (SROA, Extension Outlining, Inline Hints, OpenType) ──
    let mut sroa_choices: BTreeMap<TypeId, Vec<usize>> = BTreeMap::new();
    for (tid, ltype) in model.active_types() {
        if matches!(ltype, LogicalType::Choice(_)) {
            if let Some(pure_arms) = sroa::choice_sroa_split_arms(
                model,
                ir,
                &tiers,
                &promoted_unrolled,
                &config.cost,
                tid,
            ) {
                sroa_choices.insert(tid, pure_arms);
            }
        }
    }

    let mut root_set: BTreeSet<TypeId> = BTreeSet::new();
    for &r in &model.roots {
        root_set.insert(r);
        root_set.insert(ir.resolve_alias(r));
    }

    let mut types: BTreeMap<TypeId, TypeDecision> = BTreeMap::new();
    for (tid, ltype) in model.active_types() {
        let tier = tiers[&tid];
        let r = reasons[&tid];
        let is_hot = r.is_hot();
        let is_root = root_set.contains(&tid);
        let is_recursive = model.is_recursive(tid);

        let mut dec = TypeDecision::new(tier);
        dec.reasons = r;

        match ltype {
            LogicalType::Struct(s) => {
                dec.header_fusion_bits = seq_header_fusions.get(&tid).copied();
                if tier == ExecTier::TableVm {
                    if let Some((tbw, diag_idx)) = table_bw_candidates.remove(&tid) {
                        dec.table_bit_windows = tbw;
                        diagnostics[diag_idx].activated = true;
                    }
                    let hint = if is_root || is_recursive {
                        InlineHint::Never
                    } else {
                        InlineHint::Normal
                    };
                    dec.decode_inline = hint;
                    dec.encode_inline = hint;
                } else {
                    if let Some(fbw) = active_fbw.remove(&tid) {
                        dec.fused_bit_windows = fbw;
                    }
                    if let Some(sp) = active_sparse.remove(&tid) {
                        dec.sparse_preambles = sp;
                    }
                    dec.outline_extensions = should_outline_struct_extensions(
                        s,
                        tier,
                        forced_unrolled,
                        &reasons,
                    );
                    dec.sroa_delegate_field = sroa::seq_sroa_delegate_field(
                        model,
                        ir,
                        &tiers,
                        &sroa_choices,
                        &config.cost,
                        tid,
                    );
                    match tier {
                        ExecTier::ColdGen => {
                            dec.decode_inline = InlineHint::Never;
                            dec.encode_inline = InlineHint::Never;
                        }
                        ExecTier::Unrolled => {
                            dec.decode_inline = if is_hot
                                && !is_recursive
                                && s.root_fields.len() <= config.cost.max_inline_always_seq_fields
                                && s.ext_items.is_empty()
                            {
                                InlineHint::Always
                            } else {
                                InlineHint::Normal
                            };
                            dec.encode_inline = match ir.rule() {
                                CodegenRule::Aper => dec.decode_inline,
                                CodegenRule::Uper => {
                                    if is_hot
                                        && sroa::is_pure_leaf_uper_seq(
                                            model,
                                            ir,
                                            &tiers,
                                            &config.cost,
                                            tid,
                                        )
                                    {
                                        InlineHint::Always
                                    } else {
                                        InlineHint::Normal
                                    }
                                }
                            };
                        }
                        ExecTier::TableVm | ExecTier::FlatTable => unreachable!(),
                    }
                }
                dec.emit_bit_window_methods = active_elem_bw_methods.remove(&tid);
            }
            LogicalType::Choice(c) => {
                if tier == ExecTier::TableVm {
                    let hint = if is_root || is_recursive {
                        InlineHint::Never
                    } else {
                        InlineHint::Normal
                    };
                    dec.decode_inline = hint;
                    dec.encode_inline = hint;
                } else {
                    if let Some((bits, diag_idx)) = choice_header_fusions.remove(&tid) {
                        dec.header_fusion_bits = Some(bits);
                        diagnostics[diag_idx].activated = true;
                    }
                    dec.outline_extensions = should_outline_choice_extensions(
                        c,
                        tier,
                        forced_unrolled,
                        &reasons,
                    );
                    dec.sroa_split_arms = sroa_choices.get(&tid).cloned();
                    match tier {
                        ExecTier::ColdGen => {
                            dec.decode_inline = InlineHint::Never;
                            dec.encode_inline = InlineHint::Never;
                        }
                        ExecTier::Unrolled => {
                            dec.decode_inline = if is_hot
                                && !is_recursive
                                && c.root_arms.len() <= config.cost.max_inline_always_choice_arms
                                && c.ext_arms.is_empty()
                            {
                                InlineHint::Always
                            } else {
                                InlineHint::Normal
                            };
                            dec.encode_inline = match ir.rule() {
                                CodegenRule::Aper => dec.decode_inline,
                                CodegenRule::Uper => InlineHint::Normal,
                            };
                        }
                        ExecTier::TableVm | ExecTier::FlatTable => unreachable!(),
                    }
                }
            }
            LogicalType::FlatIeContainer(_)
            | LogicalType::FlatChoiceExt(_)
            | LogicalType::FlatPduEnvelope(_) => {
                let hint = if is_root || is_recursive {
                    InlineHint::Never
                } else {
                    InlineHint::Normal
                };
                dec.decode_inline = hint;
                dec.encode_inline = hint;
            }
            LogicalType::Enum(_) => {
                dec.is_unit_enum = unit_enums.contains(&tid);
                let hint = if dec.is_unit_enum || is_hot {
                    InlineHint::Always
                } else {
                    InlineHint::Normal
                };
                dec.decode_inline = hint;
                dec.encode_inline = hint;
            }
            LogicalType::KeyedOpenType(ot) => {
                dec.open_type_dispatch = open_type_dispatches.get(&tid).copied();
                if tier == ExecTier::Unrolled {
                    dec.decode_inline = if is_hot {
                        InlineHint::Always
                    } else {
                        InlineHint::Normal
                    };
                    dec.encode_inline = match ir.rule() {
                        CodegenRule::Aper => dec.decode_inline,
                        CodegenRule::Uper => InlineHint::Normal,
                    };
                } else {
                    dec.decode_inline = InlineHint::Never;
                    dec.encode_inline = InlineHint::Never;
                }
                if is_hot {
                    for entry in &ot.entries {
                        if reasons
                            .get(&entry.concrete_tid)
                            .is_some_and(|er| er.is_hot())
                        {
                            dec.open_type_in_place_arms.insert(entry.key);
                        }
                    }
                }
            }
            LogicalType::SeqOf(_)
            | LogicalType::Leaf(_)
            | LogicalType::FlatSingleIeList(_)
            | LogicalType::FlatEmptyExt
            | LogicalType::Alias { .. } => {}
        }

        types.insert(tid, dec);
    }

    // ── Step 5: Public API Export Allowlist ──
    let api_allowlist = match config.api_export {
        ApiExportPolicy::All => None,
        ApiExportPolicy::Roots => Some(root_set),
    };

    let decisions = CodecDecisions {
        forced_unrolled,
        types,
        seq_ofs,
        api_allowlist,
        diagnostics,
    };

    // ── Step 6: Mandatory Mechanical Invariant Verification ──
    verify_decisions(model, &decisions)?;

    Ok(decisions)
}

/// Returns `true` if a keyed `OpenType` field `f` in `s` can be lowered directly to Table VM
/// `FieldStorageKind::KeyedOpenType` (`IocTableLayout`).
fn can_table_keyed_open_type_member(
    ir: &RuleIrView<'_>,
    s: &StructModel,
    f: &FieldModel,
) -> bool {
    let Some(kot) = f.keyed_open_type else {
        return false;
    };
    if kot.key_member_offset >= s.root_fields.len() || f.storage == EdgeStorage::BoxedRef {
        return false;
    }
    let key_f = &s.root_fields[kot.key_member_offset];
    if key_f.storage == EdgeStorage::BoxedRef
        || key_f.has_preamble_bit
        || ir.table_ioc_key_kind(key_f.type_id).is_none()
    {
        return false;
    }
    let Some(set) = ir.ioc_set(kot.ioc_set_id) else {
        return false;
    };
    if !set.is_extensible() {
        return false;
    }
    let entries = ir.ioc_entries(kot.ioc_set_id);
    !entries.is_empty() && entries.len() < usize::from(u16::MAX)
}

/// Returns `true` if `StructModel` `s` can execute via the shared `table::decode_struct_trusted`
/// VM (`ExecTier::TableVm`). Otherwise it falls back to `ExecTier::ColdGen`.
fn can_struct_use_table_vm(ir: &RuleIrView<'_>, s: &StructModel) -> bool {
    for f in s.all_fields() {
        if f.keyed_open_type.is_some() && !can_table_keyed_open_type_member(ir, s, f) {
            return false;
        }
    }
    for item in &s.ext_items {
        if let ExtItemModel::Group { fields, .. } = item {
            let group_opt_cnt = fields.iter().filter(|f| f.has_preamble_bit).count();
            if group_opt_cnt > usize::from(u8::MAX) {
                return false;
            }
        }
    }
    true
}

/// Validates and resolves `config.hot_types` into concrete reachable seed [`TypeId`]s.
///
/// Enforced unconditionally across all [`UnrollPolicy`] settings (including `All`):
/// - Empty `hot_types` succeeds immediately (even without `DebugMeta`);
/// - Non-empty `hot_types` without `DebugMeta` returns [`CodegenError::InvalidConfig`];
/// - Names that exist in `model.reachable` and were suppressed by `--flatten-protocol-ie` are
///   gracefully skipped so shared profiles work identically with flattening on or off;
/// - Names absent from the schema or unreachable from the configured roots return
///   [`CodegenError::UnknownHotType`].
fn resolve_hot_seed_types(
    model: &DataModel,
    ir: &RuleIrView<'_>,
    config: &DecisionConfig,
) -> Result<Vec<TypeId>, CodegenError> {
    if config.hot_types.is_empty() {
        return Ok(Vec::new());
    }
    if !ir.has_debug() {
        return Err(CodegenError::InvalidConfig(
            "cannot resolve named `--hot` types when IrTables has no DebugMeta".to_owned(),
        ));
    }

    let mut active_by_name: BTreeMap<&str, Vec<TypeId>> = BTreeMap::new();
    let mut suppressed_names: BTreeSet<&str> = BTreeSet::new();
    for &tid in &model.reachable {
        let Some(name) = ir.type_name(tid) else {
            continue;
        };
        if model.is_flat_suppressed(tid) {
            suppressed_names.insert(name);
        } else {
            active_by_name.entry(name).or_default().push(tid);
        }
    }

    let mut seeds = Vec::new();
    let mut seen_seeds = BTreeSet::new();
    for hot_name in &config.hot_types {
        if let Some(tids) = active_by_name.get(hot_name.as_str()) {
            for &tid in tids {
                let seed = ir.resolve_alias(tid);
                if seen_seeds.insert(seed) {
                    seeds.push(seed);
                }
            }
        } else if suppressed_names.contains(hot_name.as_str()) {
            // Reachable type eliminated by `--flatten-protocol-ie`: skip smoothly.
            continue;
        } else {
            return Err(CodegenError::UnknownHotType(hot_name.clone()));
        }
    }

    Ok(seeds)
}

/// Propagates `HOT` specialization from validated `hot_seeds` via bounded BFS over Phase 1
/// [`LogicalType`] edges up to `config.hot_depth`.
fn propagate_hot_paths(
    model: &DataModel,
    ir: &RuleIrView<'_>,
    config: &DecisionConfig,
    hot_seeds: &[TypeId],
) -> BTreeSet<TypeId> {
    let mut hot_set = BTreeSet::new();
    if hot_seeds.is_empty() {
        return hot_set;
    }

    let mut queue: VecDeque<(TypeId, u8)> = VecDeque::new();
    for &seed in hot_seeds {
        if hot_set.insert(seed) {
            queue.push_back((seed, 0));
        }
    }

    let mut enqueue = |queue: &mut VecDeque<(TypeId, u8)>, child_raw: TypeId, next_depth: u8| {
        let child = ir.resolve_alias(child_raw);
        if hot_set.insert(child) {
            queue.push_back((child, next_depth));
        }
    };

    while let Some((tid, depth)) = queue.pop_front() {
        if depth >= config.hot_depth {
            continue;
        }
        let Some(ltype) = model.logical_type(tid) else {
            continue;
        };
        let next = depth + 1;
        match ltype {
            LogicalType::Struct(s) => {
                // Propagate HOT ONLY along mandatory root members (keep optional & extension cold).
                for f in &s.root_fields {
                    if !f.has_preamble_bit && !f.is_extension {
                        enqueue(&mut queue, f.type_id, next);
                    }
                }
            }
            LogicalType::Choice(c) => {
                for arm in &c.root_arms {
                    enqueue(&mut queue, arm.type_id, next);
                }
            }
            LogicalType::SeqOf(so) => {
                enqueue(&mut queue, so.elem_tid, next);
            }
            LogicalType::KeyedOpenType(ot) => {
                if ot.entries.len() <= config.cost.max_hot_ioc_propagation_entries {
                    for entry in &ot.entries {
                        enqueue(&mut queue, entry.target_tid, next);
                    }
                }
            }
            LogicalType::FlatIeContainer(c) => {
                if c.entries.len() <= config.cost.max_hot_ioc_propagation_entries {
                    for entry in &c.entries {
                        if entry.is_mandatory {
                            enqueue(&mut queue, entry.target_tid, next);
                        }
                    }
                }
            }
            LogicalType::FlatChoiceExt(c) => {
                for arm in &c.regular_arms {
                    enqueue(&mut queue, arm.type_id, next);
                }
            }
            LogicalType::FlatPduEnvelope(env) => {
                if env.entries.len() <= config.cost.max_hot_ioc_propagation_entries {
                    for entry in &env.entries {
                        enqueue(&mut queue, entry.target_tid, next);
                    }
                }
            }
            LogicalType::FlatSingleIeList(s) => {
                enqueue(&mut queue, s.inner_tid, next);
            }
            _ => {}
        }
    }

    hot_set
}

fn compute_open_type_dispatches(
    model: &DataModel,
    ir: &RuleIrView<'_>,
    tiers: &BTreeMap<TypeId, ExecTier>,
) -> BTreeMap<TypeId, OpenTypeDispatch> {
    let mut table_ots: BTreeSet<TypeId> = BTreeSet::new();
    let mut unrolled_ots: BTreeSet<TypeId> = BTreeSet::new();

    for &r in &model.roots {
        let c = ir.resolve_alias(r);
        if matches!(model.logical_type(c), Some(LogicalType::KeyedOpenType(_))) {
            unrolled_ots.insert(c);
        }
    }

    for (tid, ltype) in model.active_types() {
        let LogicalType::Struct(s) = ltype else {
            continue;
        };
        let parent_is_table = tiers.get(&tid) == Some(&ExecTier::TableVm);
        for f in s.all_fields() {
            if f.keyed_open_type.is_some()
                && matches!(
                    model.logical_type(f.concrete_tid),
                    Some(LogicalType::KeyedOpenType(_))
                )
            {
                if parent_is_table {
                    table_ots.insert(f.concrete_tid);
                } else {
                    unrolled_ots.insert(f.concrete_tid);
                }
            }
        }
    }

    let mut out = BTreeMap::new();
    for (tid, ltype) in model.active_types() {
        if matches!(ltype, LogicalType::KeyedOpenType(_)) {
            let needs_table_ioc = table_ots.contains(&tid);
            let needs_unrolled_codec = !needs_table_ioc || unrolled_ots.contains(&tid);
            out.insert(
                tid,
                OpenTypeDispatch {
                    needs_table_ioc,
                    needs_unrolled_codec,
                },
            );
        }
    }
    out
}

fn should_outline_struct_extensions(
    s: &StructModel,
    tier: ExecTier,
    forced_unrolled: bool,
    reasons: &BTreeMap<TypeId, UnrollReason>,
) -> bool {
    if tier != ExecTier::Unrolled {
        return false;
    }
    if forced_unrolled {
        return true;
    }
    for item in &s.ext_items {
        let fields: &[FieldModel] = match item {
            ExtItemModel::Standalone(f) => core::slice::from_ref(f),
            ExtItemModel::Group { fields, .. } => fields.as_slice(),
        };
        for f in fields {
            if reasons
                .get(&f.concrete_tid)
                .is_some_and(|r| !r.is_empty())
            {
                return false;
            }
        }
    }
    true
}

fn should_outline_choice_extensions(
    c: &crate::codegen::model::ChoiceModel,
    tier: ExecTier,
    forced_unrolled: bool,
    reasons: &BTreeMap<TypeId, UnrollReason>,
) -> bool {
    if tier != ExecTier::Unrolled {
        return false;
    }
    if forced_unrolled {
        return true;
    }
    for arm in &c.ext_arms {
        if reasons
            .get(&arm.concrete_tid)
            .is_some_and(|r| !r.is_empty())
        {
            return false;
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::codegen::model::{ModelConfig, build_data_model};
    use crate::codegen::profile::{ApiExportPolicy, CodegenProfile};
    use crate::{CompiledSchema, CompilerConfig, compile_sources};

    fn compile_and_decide(
        asn: &str,
        rule: CodegenRule,
        roots: &[&str],
        flatten: bool,
        unroll: UnrollPolicy,
        hot: &[&str],
    ) -> (CompiledSchema, DataModel, CodecDecisions) {
        let compiled =
            compile_sources(&[("test.asn", asn)], &CompilerConfig::default()).expect("compile ASN.1");
        let tables = compiled.tables.as_view();
        let mcfg = ModelConfig {
            rule,
            roots: roots.iter().map(|s| (*s).to_owned()).collect(),
            flatten_protocol_ie: flatten,
        };
        let model = build_data_model(&tables, &mcfg).expect("build model");
        let ir = RuleIrView::new(&tables, rule);
        let dcfg = DecisionConfig {
            unroll,
            hot_types: hot.iter().map(|s| (*s).to_owned()).collect(),
            hot_depth: 4,
            api_export: ApiExportPolicy::Roots,
            cost: CostModel::default(),
        };
        let decisions = decide_codegen(&model, &ir, &dcfg).expect("decide codegen");
        (compiled, model, decisions)
    }

    fn find_tid(ir: &RuleIrView<'_>, model: &DataModel, name: &str) -> TypeId {
        model
            .active_types()
            .find_map(|(tid, _)| (ir.type_name(tid) == Some(name)).then_some(tid))
            .unwrap_or_else(|| panic!("type `{name}` not found in active model"))
    }

    #[test]
    fn pure_table_keeps_table_driven_opts_without_promoting_unrolled() {
        let asn = r#"
            TestMod DEFINITIONS AUTOMATIC TAGS ::= BEGIN
                BoolList ::= SEQUENCE (SIZE(1..16)) OF BOOLEAN
                IntList  ::= SEQUENCE (SIZE(1..16)) OF INTEGER (0..15)
                Pair     ::= SEQUENCE { a INTEGER (0..7), b INTEGER (0..7) }
                PairList ::= SEQUENCE (SIZE(1..16)) OF Pair
                Root     ::= SEQUENCE {
                    flags BoolList,
                    ints  IntList,
                    pairs PairList,
                    x     INTEGER (0..7),
                    y     INTEGER (0..7),
                    z     BOOLEAN
                }
            END
        "#;
        let (compiled, model, decs) = compile_and_decide(
            asn,
            CodegenRule::Uper,
            &["Root"],
            false,
            UnrollPolicy::None,
            &[],
        );
        let tables = compiled.tables.as_view();
        let ir = RuleIrView::new(&tables, CodegenRule::Uper);

        let root_tid = find_tid(&ir, &model, "Root");
        let root_dec = decs.decision(root_tid).unwrap();
        assert_eq!(root_dec.tier, ExecTier::TableVm);
        assert_eq!(root_dec.reasons, UnrollReason::NONE);
        assert!(root_dec.fused_bit_windows.is_empty());
        assert!(!root_dec.table_bit_windows.is_empty());

        let bl_tid = find_tid(&ir, &model, "BoolList");
        assert!(matches!(
            decs.seq_of_decision(&ir, bl_tid),
            SeqOfDecision::BatchBool(_)
        ));
        let il_tid = find_tid(&ir, &model, "IntList");
        assert!(matches!(
            decs.seq_of_decision(&ir, il_tid),
            SeqOfDecision::BatchInt(_)
        ));
        // BatchStruct is CodegenOnly and must stay Standard in Pure Table.
        let pl_tid = find_tid(&ir, &model, "PairList");
        assert_eq!(*decs.seq_of_decision(&ir, pl_tid), SeqOfDecision::Standard);
    }

    #[test]
    fn seq_of_priority_batch_bool_beats_batch_struct_for_bool_wrapper() {
        let asn = r#"
            TestMod DEFINITIONS AUTOMATIC TAGS ::= BEGIN
                BoolWrap ::= SEQUENCE { flag BOOLEAN }
                WrapList ::= SEQUENCE (SIZE(1..16)) OF BoolWrap
                Root     ::= SEQUENCE { list WrapList }
            END
        "#;
        let (compiled, model, decs) = compile_and_decide(
            asn,
            CodegenRule::Uper,
            &["Root"],
            false,
            UnrollPolicy::Auto,
            &[],
        );
        let tables = compiled.tables.as_view();
        let ir = RuleIrView::new(&tables, CodegenRule::Uper);
        let wl_tid = find_tid(&ir, &model, "WrapList");
        assert!(matches!(
            decs.seq_of_decision(&ir, wl_tid),
            SeqOfDecision::BatchBool(bb) if !bb.direct_bool
        ));
        // Must NOT promote WrapList or BoolWrap to Unrolled!
        assert_eq!(decs.tier_of(wl_tid), ExecTier::TableVm);
        let bw_tid = find_tid(&ir, &model, "BoolWrap");
        assert!(decs.decision(bw_tid).unwrap().emit_bit_window_methods.is_none());
    }

    #[test]
    fn fixed_bit_window_and_sparse_preamble_compose_disjointly_in_auto() {
        let asn = r#"
            TestMod DEFINITIONS AUTOMATIC TAGS ::= BEGIN
                Root ::= SEQUENCE {
                    a INTEGER (0..7),
                    b INTEGER (0..7),
                    c BOOLEAN,
                    o1 INTEGER (0..255) OPTIONAL,
                    o2 INTEGER (0..255) OPTIONAL,
                    o3 INTEGER (0..255) OPTIONAL,
                    o4 INTEGER (0..255) OPTIONAL,
                    o5 INTEGER (0..255) OPTIONAL,
                    o6 INTEGER (0..255) OPTIONAL,
                    o7 INTEGER (0..255) OPTIONAL,
                    o8 INTEGER (0..255) OPTIONAL
                }
            END
        "#;
        let (compiled, model, decs) = compile_and_decide(
            asn,
            CodegenRule::Uper,
            &["Root"],
            false,
            UnrollPolicy::Auto,
            &[],
        );
        let tables = compiled.tables.as_view();
        let ir = RuleIrView::new(&tables, CodegenRule::Uper);
        let root_tid = find_tid(&ir, &model, "Root");
        let root_dec = decs.decision(root_tid).unwrap();
        assert_eq!(root_dec.tier, ExecTier::Unrolled);
        assert!(root_dec.reasons.is_auto());
        assert_eq!(root_dec.fused_bit_windows.len(), 1);
        assert_eq!(root_dec.sparse_preambles.len(), 1);
        assert!(root_dec.table_bit_windows.is_empty());
        assert_eq!(root_dec.decode_inline, InlineHint::Normal);
    }

    #[test]
    fn hot_promotion_enables_sroa_and_inline_always() {
        let asn = r#"
            TestMod DEFINITIONS AUTOMATIC TAGS ::= BEGIN
                FastMsg ::= SEQUENCE { a INTEGER (0..15), b BOOLEAN }
                HeavyMsg ::= SEQUENCE { payload OCTET STRING }
                MsgChoice ::= CHOICE { fast FastMsg, heavy HeavyMsg }
                Wrapper ::= SEQUENCE { msg MsgChoice }
            END
        "#;
        let (compiled, model, decs) = compile_and_decide(
            asn,
            CodegenRule::Uper,
            &["Wrapper"],
            false,
            UnrollPolicy::None,
            &["Wrapper"],
        );
        let tables = compiled.tables.as_view();
        let ir = RuleIrView::new(&tables, CodegenRule::Uper);

        let wrap_tid = find_tid(&ir, &model, "Wrapper");
        let ch_tid = find_tid(&ir, &model, "MsgChoice");
        let fast_tid = find_tid(&ir, &model, "FastMsg");

        let ch_dec = decs.decision(ch_tid).unwrap();
        assert_eq!(ch_dec.tier, ExecTier::Unrolled);
        assert_eq!(ch_dec.sroa_split_arms, Some(vec![0]));
        assert_eq!(ch_dec.decode_inline, InlineHint::Always);
        assert_eq!(ch_dec.encode_inline, InlineHint::Normal);

        let wrap_dec = decs.decision(wrap_tid).unwrap();
        assert_eq!(wrap_dec.sroa_delegate_field, Some(0));

        let fast_dec = decs.decision(fast_tid).unwrap();
        assert_eq!(fast_dec.decode_inline, InlineHint::Always);
        assert_eq!(fast_dec.encode_inline, InlineHint::Always);
    }

    #[test]
    fn verify_decisions_catches_inconsistent_state() {
        let asn = r#"
            TestMod DEFINITIONS AUTOMATIC TAGS ::= BEGIN
                Root ::= SEQUENCE { a INTEGER (0..7), b INTEGER (0..7) }
            END
        "#;
        let (compiled, model, mut decs) = compile_and_decide(
            asn,
            CodegenRule::Uper,
            &["Root"],
            false,
            UnrollPolicy::Auto,
            &[],
        );
        let tables = compiled.tables.as_view();
        let ir = RuleIrView::new(&tables, CodegenRule::Uper);
        let root_tid = find_tid(&ir, &model, "Root");

        // Break invariant: Unrolled type with empty reasons.
        decs.types.get_mut(&root_tid).unwrap().reasons = UnrollReason::NONE;
        assert!(verify_decisions(&model, &decs).is_err());

        // Break invariant: TableVm with fused_bit_windows still attached.
        decs.types.get_mut(&root_tid).unwrap().tier = ExecTier::TableVm;
        assert!(verify_decisions(&model, &decs).is_err());
    }

    #[test]
    fn batch_struct_activates_element_window_methods_in_auto() {
        let asn = r#"
            TestMod DEFINITIONS AUTOMATIC TAGS ::= BEGIN
                CellEntry ::= SEQUENCE {
                    pci   INTEGER (0..503),
                    rsrp  INTEGER (0..97),
                    valid BOOLEAN
                }
                CellList ::= SEQUENCE (SIZE(1..16)) OF CellEntry
                Root     ::= SEQUENCE { cells CellList }
            END
        "#;
        let (compiled, model, decs) = compile_and_decide(
            asn,
            CodegenRule::Uper,
            &["Root"],
            false,
            UnrollPolicy::Auto,
            &[],
        );
        let tables = compiled.tables.as_view();
        let ir = RuleIrView::new(&tables, CodegenRule::Uper);
        let list_tid = find_tid(&ir, &model, "CellList");
        let elem_tid = find_tid(&ir, &model, "CellEntry");

        assert!(matches!(
            decs.seq_of_decision(&ir, list_tid),
            SeqOfDecision::BatchStruct(bs) if bs.elem_tid == elem_tid && bs.stride_bits == 17
        ));
        let elem_dec = decs.decision(elem_tid).unwrap();
        assert!(elem_dec.emit_bit_window_methods.is_some());
        assert_eq!(elem_dec.tier, ExecTier::Unrolled);
    }

    #[test]
    fn decision_config_projects_from_codegen_config() {
        let cfg = CodegenConfig {
            rule: CodegenRule::Uper,
            roots: vec!["Root".into()],
            profile: CodegenProfile {
                unroll: UnrollPolicy::Auto,
                hot_types: vec!["HotType".into()],
                hot_depth: 3,
                api_export: ApiExportPolicy::All,
                ..CodegenProfile::default()
            },
            ..CodegenConfig::default()
        };
        let dcfg = DecisionConfig::from_codegen_config(&cfg);
        assert_eq!(dcfg.unroll, UnrollPolicy::Auto);
        assert_eq!(dcfg.hot_types, vec!["HotType".to_owned()]);
        assert_eq!(dcfg.hot_depth, 3);
        assert_eq!(dcfg.api_export, ApiExportPolicy::All);
        assert_eq!(dcfg.cost, CostModel::default());
    }

    #[test]
    fn unknown_and_unreachable_hot_types_error_across_all_policies() {
        let asn = r#"
            TestMod DEFINITIONS AUTOMATIC TAGS ::= BEGIN
                UsedLeaf ::= SEQUENCE { a INTEGER (0..15), b BOOLEAN }
                UnusedPdu ::= SEQUENCE { x INTEGER (0..255) }
                Root ::= SEQUENCE { leaf UsedLeaf }
            END
        "#;
        let compiled = compile_sources(&[("hot_err.asn", asn)], &CompilerConfig::default())
            .expect("compile TestMod");
        let tables = compiled.tables.as_view();
        let model = build_data_model(
            &tables,
            &ModelConfig {
                rule: CodegenRule::Uper,
                roots: vec!["Root".to_owned()],
                flatten_protocol_ie: false,
            },
        )
        .expect("build model");
        let ir = RuleIrView::new(&tables, CodegenRule::Uper);

        // Nonexistent typo must fail under Auto, None, and All!
        for policy in [UnrollPolicy::Auto, UnrollPolicy::None, UnrollPolicy::All] {
            let dcfg = DecisionConfig {
                unroll: policy,
                hot_types: vec!["NonExistentTypo".to_owned()],
                hot_depth: 4,
                api_export: ApiExportPolicy::Roots,
                cost: CostModel::default(),
            };
            let err = decide_codegen(&model, &ir, &dcfg)
                .expect_err("nonexistent hot type must fail");
            assert_eq!(
                err,
                CodegenError::UnknownHotType("NonExistentTypo".to_owned()),
                "policy={policy:?}"
            );
        }

        // Exists in schema (`UnusedPdu`) but unreachable from `Root` must fail too!
        let unreachable_cfg = DecisionConfig {
            unroll: UnrollPolicy::Auto,
            hot_types: vec!["UnusedPdu".to_owned()],
            hot_depth: 4,
            api_export: ApiExportPolicy::Roots,
            cost: CostModel::default(),
        };
        assert_eq!(
            decide_codegen(&model, &ir, &unreachable_cfg).unwrap_err(),
            CodegenError::UnknownHotType("UnusedPdu".to_owned())
        );

        // Missing DebugMeta with non-empty hot_types must return InvalidConfig!
        let mut stripped_tables = tables;
        stripped_tables.debug = None;
        let stripped_ir = RuleIrView::new(&stripped_tables, CodegenRule::Uper);
        let err = decide_codegen(
            &model,
            &stripped_ir,
            &DecisionConfig {
                unroll: UnrollPolicy::Auto,
                hot_types: vec!["Root".to_owned()],
                hot_depth: 4,
                api_export: ApiExportPolicy::Roots,
                cost: CostModel::default(),
            },
        )
        .expect_err("hot_types without DebugMeta must fail");
        assert!(
            matches!(err, CodegenError::InvalidConfig(ref m) if m.contains("DebugMeta")),
            "unexpected error: {err:?}"
        );
    }

    #[test]
    fn flat_suppressed_hot_type_is_gracefully_skipped() {
        let asn = r#"
            FlatHotMod DEFINITIONS AUTOMATIC TAGS ::= BEGIN
                ProtocolIE-ID ::= INTEGER (0..65535)
                Criticality ::= ENUMERATED { reject, ignore, notify }
                Presence ::= ENUMERATED { optional, conditional, mandatory }

                MINI-IES ::= CLASS {
                    &id             ProtocolIE-ID UNIQUE,
                    &criticality    Criticality,
                    &Value,
                    &presence       Presence
                } WITH SYNTAX {
                    ID              &id
                    CRITICALITY     &criticality
                    TYPE            &Value
                    PRESENCE        &presence
                }

                ProtocolIE-Container { MINI-IES : SetParam } ::=
                    SEQUENCE (SIZE (0..65535)) OF ProtocolIE-Field {{ SetParam }}

                ProtocolIE-Field { MINI-IES : SetParam } ::= SEQUENCE {
                    id          MINI-IES.&id           ({SetParam}),
                    criticality MINI-IES.&criticality  ({SetParam}{@id}),
                    value       MINI-IES.&Value        ({SetParam}{@id})
                }

                ItemVal ::= SEQUENCE { a INTEGER (0..15), b BOOLEAN }
                MyMsg ::= SEQUENCE {
                    protocolIEs ProtocolIE-Container {{ MyMsgIEs }},
                    ...
                }
                MyMsgIEs MINI-IES ::= {
                    { ID 1 CRITICALITY reject TYPE ItemVal PRESENCE mandatory },
                    ...
                }
            END
        "#;
        let compiled = compile_sources(&[("flat_hot.asn", asn)], &CompilerConfig::default())
            .expect("compile FlatHotMod");
        let tables = compiled.tables.as_view();
        let model = build_data_model(
            &tables,
            &ModelConfig {
                rule: CodegenRule::Aper,
                roots: vec!["MyMsg".to_owned()],
                flatten_protocol_ie: true,
            },
        )
        .expect("build flat model");
        let ir = RuleIrView::new(&tables, CodegenRule::Aper);

        // Find a flat-suppressed reachable type name (e.g. the inner ProtocolIE-Container/Field).
        let suppressed_name = model
            .reachable
            .iter()
            .copied()
            .filter(|&tid| model.is_flat_suppressed(tid))
            .find_map(|tid| ir.type_name(tid).map(str::to_owned))
            .expect("expected at least one flat-suppressed reachable type");

        let dcfg = DecisionConfig {
            unroll: UnrollPolicy::Auto,
            hot_types: vec![suppressed_name, "ItemVal".to_owned()],
            hot_depth: 4,
            api_export: ApiExportPolicy::Roots,
            cost: CostModel::default(),
        };
        let decs = decide_codegen(&model, &ir, &dcfg)
            .expect("flat-suppressed hot type must be skipped without error");
        let item_tid = find_tid(&ir, &model, "ItemVal");
        assert!(decs.decision(item_tid).unwrap().reasons.is_hot());
    }

    #[test]
    fn cost_profile_overrides_drive_decide_codegen_gates() {
        let asn = r#"
            CostGateMod DEFINITIONS AUTOMATIC TAGS ::= BEGIN
                -- 2 fused fields (saved_reads = 1) + 5 variable fields => root_cnt = 7.
                -- Default gate requires saved_reads >= 2 OR coverage >= 1/3 (2*3 < 7*1 => blocked).
                MostlyVar ::= SEQUENCE {
                    f0 INTEGER (0..7),
                    f1 BOOLEAN,
                    v0 OCTET STRING,
                    v1 OCTET STRING,
                    v2 OCTET STRING,
                    v3 OCTET STRING,
                    v4 OCTET STRING
                }
            END
        "#;
        let compiled = compile_sources(&[("cost_gate.asn", asn)], &CompilerConfig::default())
            .expect("compile CostGateMod");
        let tables = compiled.tables.as_view();

        let default_prof = CodegenProfile::parse("unroll = auto").expect("default profile");
        let default_cfg = CodegenConfig {
            rule: CodegenRule::Uper,
            roots: vec!["MostlyVar".to_owned()],
            profile: default_prof,
            ..CodegenConfig::default()
        };
        let plan_default =
            crate::codegen::plan_codegen(&tables, &default_cfg).expect("plan default");
        let ir = RuleIrView::new(&tables, CodegenRule::Uper);
        let mv_tid = find_tid(&ir, &plan_default.model, "MostlyVar");
        assert_eq!(
            plan_default.decisions.decision(mv_tid).unwrap().tier,
            ExecTier::TableVm,
            "default CostModel must block MostlyVar at cold gain gate"
        );

        let tuned_prof = CodegenProfile::parse(
            "unroll = auto\ncost.min_bit_window_saved_reads = 1\ncost.min_bit_window_coverage_ratio = 1/4",
        )
        .expect("tuned profile");
        assert_eq!(tuned_prof.cost.min_bit_window_saved_reads, 1);
        assert_eq!(tuned_prof.cost.min_bit_window_coverage_ratio, (1, 4));
        let tuned_cfg = CodegenConfig {
            rule: CodegenRule::Uper,
            roots: vec!["MostlyVar".to_owned()],
            profile: tuned_prof,
            ..CodegenConfig::default()
        };
        let plan_tuned = crate::codegen::plan_codegen(&tables, &tuned_cfg).expect("plan tuned");
        let dec = plan_tuned.decisions.decision(mv_tid).unwrap();
        assert_eq!(
            dec.tier,
            ExecTier::Unrolled,
            "tuned CostModel must unlock MostlyVar into Unrolled"
        );
        assert!(!dec.fused_bit_windows.is_empty());
    }
}


