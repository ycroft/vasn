//! Public Phase 2 decision types (`DecisionConfig`, `ExecTier`, `SeqRootSegment`, `TypePlanKind`,
//! `TypeDecision`, `CodecDecisions`, and `OptDiagnostic`).

use std::collections::{BTreeMap, BTreeSet};

use vasn_ir::TypeId;

use crate::codegen::decide::bit_window::{FusedBitField, FusedBitRun, TableBitWindowRun};
use crate::codegen::decide::cost_model::CostModel;
use crate::codegen::decide::preamble::SparsePreambleRun;
use crate::codegen::decide::seq_of::{BatchBoolPlan, BatchIntPlan, SeqOfDecision};
use crate::codegen::decide::seq_opt::SeqCodegenOptPlan;
use crate::codegen::decide::seq_window::{RegWindowContainerPlan, RegWindowElemInfo};
use crate::codegen::ir_view::RuleIrView;
use crate::codegen::profile::{ApiExportPolicy, CodegenConfig, UnrollPolicy};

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

/// First-class 3-state execution tier, strictly orthogonal to Phase 1
/// [`LogicalType`](crate::codegen::model::LogicalType) shape (including APER flattened ProtocolIE
/// types, which execute in `TableVm` today and can promote to `Unrolled` in future `M9`).
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum ExecTier {
    /// Dispatched via shared `#[repr(C)]` Table VM (standard `table::*` or APER `table::flat_ie`).
    TableVm,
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
    /// No unroll reason (`TableVm` or `ColdGen`).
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
    /// P4 `SEQUENCE OF` / `FlatSingleIeList` small loop-body struct auto-unrolling (`CodegenOnly`).
    SeqOfLoopBody {
        /// Concrete element `SEQUENCE`/`SET` `TypeId`.
        elem_tid: TypeId,
        /// Root member count of the element struct.
        root_fields: usize,
        /// Number of transitive inline child `SEQUENCE`/`SET` structs promoted alongside `elem_tid`.
        promoted_children: usize,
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
    /// P5 automatic small/hot `CHOICE` unrolling (`CodegenOnly`).
    AutoChoice {
        /// Root alternative count of the promoted `CHOICE`.
        root_arms: usize,
    },
    /// P6 bounded PDU root-envelope auto-unrolling (`CodegenOnly`).
    RootEnvelope {
        /// Number of `CHOICE` types promoted along the root envelope.
        choice_count: usize,
        /// Number of `SEQUENCE`/`SET` types promoted along the root envelope.
        struct_count: usize,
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

/// One contiguous segment of a codegen `SEQUENCE`/`SET` root member stream (`0..root_cnt`).
///
/// Starts as `[SingleMember(0), ..., SingleMember(root_cnt - 1)]` and is rewritten in place by
/// Phase 2 segment passes in priority order, making segment overlap structurally impossible.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SeqRootSegment {
    /// Fused mandatory `FixedBitWindow` run (`2..=64` bits, 1..4 layers).
    FusedBitWindow(FusedBitRun),
    /// Contiguous `>= min_run` optional/default root member sparse preamble jump run.
    SparsePreamble(SparsePreambleRun),
    /// Ordinary single root member at `member_offset`.
    SingleMember(usize),
}

impl SeqRootSegment {
    /// Returns the inclusive starting member offset covered by this segment.
    #[inline]
    pub fn member_start(&self) -> usize {
        match self {
            Self::FusedBitWindow(run) => run.member_start,
            Self::SparsePreamble(srun) => srun.member_start,
            Self::SingleMember(off) => *off,
        }
    }

    /// Returns the number of consecutive root members covered by this segment (`>= 1`).
    #[inline]
    pub fn member_count(&self) -> usize {
        match self {
            Self::FusedBitWindow(run) => run.member_count(),
            Self::SparsePreamble(srun) => srun.member_count,
            Self::SingleMember(_) => 1,
        }
    }
}

/// Execution-tier-specific body optimization plan for an ASN.1 `SEQUENCE` / `SET`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StructBodyPlan {
    /// Shared Table VM execution with pure `.rodata` `BitWindowRun`s.
    TableVm {
        /// Activated `.rodata` Table VM `BitWindowRun`s.
        table_bit_windows: Vec<TableBitWindowRun>,
    },
    /// Specialized per-type generated code (`ColdGen` or `Unrolled`).
    Codegen {
        /// Canonical, disjoint, exhaustive root-member execution segments covering `0..root_cnt`.
        segments: Vec<SeqRootSegment>,
        /// `true` if extension decoding/encoding is outlined into `#[cold] #[inline(never)]`.
        outline_extensions: bool,
        /// UPER SROA single-field wrapper `SEQUENCE` delegating `encode_pdu` directly to field `0`.
        sroa_delegate_field: Option<usize>,
        /// Phase 2 `2A / 2B / 2C / 2D` structural optimization plan consumed read-only by Phase 4.
        seq_opt: Box<SeqCodegenOptPlan>,
    },
}

/// Complete Phase 2 optimization plan for a `LogicalType::Struct`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StructPlan {
    /// Fused `ext_bit + preamble` bit width (`2..=64`), if active.
    pub header_fusion_bits: Option<u32>,
    /// Execution-tier-specific body plan (`TableVm` vs `Codegen`).
    pub body: StructBodyPlan,
    /// Orthogonal `BatchStruct` element capability (`(stride_bits, fields)` -> emit
    /// `__from_bit_window` / `__to_bit_window` on this element `SEQUENCE`/`SET`).
    pub emit_bit_window_methods: Option<(u32, Vec<FusedBitField>)>,
    /// Orthogonal UPER loop-level register-window element capability (`__decode_reg_window` /
    /// `__encode_reg_window` for parent `SEQUENCE OF` register hoisting).
    pub emit_reg_window_methods: Option<RegWindowElemInfo>,
    /// Orthogonal UPER two-level register-window container plan (`__decode_in_window` /
    /// `__encode_in_window` + outer `decode_reg_window_container_slice` /
    /// `encode_reg_window_container_slice`).
    pub reg_window_container: Option<Box<RegWindowContainerPlan>>,
}

/// Execution-tier-specific optimization plan for a `LogicalType::Choice`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ChoicePlan {
    /// Shared `#[repr(C, u16)]` Table VM `CHOICE` dispatch.
    TableVm,
    /// Specialized per-type generated `CHOICE` codec (`ColdGen` or `Unrolled`).
    Codegen {
        /// Fused `ext_bit(0) + root_idx` encode bit width, if active.
        header_fusion_bits: Option<u32>,
        /// `true` if extension decoding/encoding is outlined into `#[cold] #[inline(never)]`.
        outline_extensions: bool,
        /// UPER SROA pure-register root arm offsets triggering split `encode_pdu` / `__encode_pdu_slow`.
        sroa_split_arms: Option<Vec<usize>>,
    },
}

/// Phase 2 optimization plan for a `LogicalType::Enum`.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct EnumPlan {
    /// `true` if this is a non-extensible 1-variant `ENUMERATED` (0-bit constant shortcut).
    pub is_unit_enum: bool,
}

/// Phase 2 optimization plan for a `LogicalType::KeyedOpenType`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OpenTypePlan {
    /// Table-IOC vs unrolled-codec dispatch requirement.
    pub dispatch: OpenTypeDispatch,
    /// `true` if APER decode uses inline `decode_open_type_reader` instead of `_outlined` (HOT path).
    pub use_inline_reader: bool,
    /// IOC keys using `encode_open_type_predicted_in_place` instead of `_dyn` (when both parent
    /// `KeyedOpenType` and arm target are `HOT`).
    pub in_place_arms: BTreeSet<i64>,
}

/// Kind-specialized Phase 2 decision payload, making cross-kind and cross-tier illegal states
/// unrepresentable by construction.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TypePlanKind {
    /// `LogicalType::Struct` plan (`TableVm` or `Codegen` body + orthogonal bit-window helpers).
    Struct(StructPlan),
    /// `LogicalType::Choice` plan (`TableVm` or `Codegen` with optional SROA/header fusion).
    Choice(ChoicePlan),
    /// `LogicalType::Enum` plan (unit-enum shortcut).
    Enum(EnumPlan),
    /// `LogicalType::SeqOf` optimization decision (`BatchBool` / `BatchInt` / `BatchStruct` / `Standard`).
    SeqOf(SeqOfDecision),
    /// `LogicalType::KeyedOpenType` dispatch & in-place encoding plan.
    KeyedOpenType(OpenTypePlan),
    /// APER flattened ProtocolIE nominal type executing via `table::flat_ie`.
    FlatTable,
    /// Primitive leaf, transparent alias, `FlatSingleIeList`, or `FlatEmptyExt`.
    Leaf,
}

/// Unified per-type decision record: common execution header + kind-typed [`TypePlanKind`].
#[derive(Clone, Debug)]
pub struct TypeDecision {
    /// Final execution tier (`TableVm`, `ColdGen`, or `Unrolled`).
    pub tier: ExecTier,
    /// Monotonic bitflags explaining why this type is `Unrolled` (`NONE` otherwise).
    pub reasons: UnrollReason,
    /// Decided Rust inline hint for `__decode_into` / `decode` / `__decode_with_key_into`.
    pub decode_inline: InlineHint,
    /// Decided Rust inline hint for `encode` / `encode_with_key`.
    pub encode_inline: InlineHint,
    /// Kind-specific optimization payload.
    pub plan: TypePlanKind,
}

impl TypeDecision {
    /// Returns the [`StructPlan`] if this decision is for a `SEQUENCE`/`SET`.
    #[inline]
    pub fn struct_plan(&self) -> Option<&StructPlan> {
        match &self.plan {
            TypePlanKind::Struct(sp) => Some(sp),
            _ => None,
        }
    }

    /// Returns the [`ChoicePlan`] if this decision is for a `CHOICE`.
    #[inline]
    pub fn choice_plan(&self) -> Option<&ChoicePlan> {
        match &self.plan {
            TypePlanKind::Choice(cp) => Some(cp),
            _ => None,
        }
    }

    /// Returns the [`EnumPlan`] if this decision is for an `ENUMERATED`.
    #[inline]
    pub fn enum_plan(&self) -> Option<EnumPlan> {
        match self.plan {
            TypePlanKind::Enum(ep) => Some(ep),
            _ => None,
        }
    }

    /// Returns the [`SeqOfDecision`] if this decision is for a `SEQUENCE OF`/`SET OF`.
    #[inline]
    pub fn seq_of_decision(&self) -> Option<&SeqOfDecision> {
        match &self.plan {
            TypePlanKind::SeqOf(sd) => Some(sd),
            _ => None,
        }
    }

    /// Returns the [`OpenTypePlan`] if this decision is for a `KeyedOpenType`.
    #[inline]
    pub fn open_type_plan(&self) -> Option<&OpenTypePlan> {
        match &self.plan {
            TypePlanKind::KeyedOpenType(ot) => Some(ot),
            _ => None,
        }
    }

    /// Returns the canonical root-member segment stream (empty unless `StructBodyPlan::Codegen`).
    #[inline]
    pub fn seq_segments(&self) -> &[SeqRootSegment] {
        match &self.plan {
            TypePlanKind::Struct(StructPlan {
                body: StructBodyPlan::Codegen { segments, .. },
                ..
            }) => segments.as_slice(),
            _ => &[],
        }
    }

    /// Iterates over activated unrolled/cold-gen `FixedBitWindow` runs in root member order.
    #[inline]
    pub fn fused_bit_windows(&self) -> impl Iterator<Item = &FusedBitRun> {
        self.seq_segments().iter().filter_map(|seg| match seg {
            SeqRootSegment::FusedBitWindow(run) => Some(run),
            _ => None,
        })
    }

    /// Returns activated `.rodata` Table VM `BitWindowRun`s (empty unless `StructBodyPlan::TableVm`).
    #[inline]
    pub fn table_bit_windows(&self) -> &[TableBitWindowRun] {
        match &self.plan {
            TypePlanKind::Struct(StructPlan {
                body: StructBodyPlan::TableVm { table_bit_windows },
                ..
            }) => table_bit_windows.as_slice(),
            _ => &[],
        }
    }

    /// Iterates over activated 1-layer sparse `PreambleScan` runs in root member order.
    #[inline]
    pub fn sparse_preambles(&self) -> impl Iterator<Item = &SparsePreambleRun> {
        self.seq_segments().iter().filter_map(|seg| match seg {
            SeqRootSegment::SparsePreamble(srun) => Some(srun),
            _ => None,
        })
    }

    /// Returns the orthogonal `BatchStruct` element bit-window helper plan, if attached.
    #[inline]
    pub fn emit_bit_window_methods(&self) -> Option<&(u32, Vec<FusedBitField>)> {
        self.struct_plan()
            .and_then(|sp| sp.emit_bit_window_methods.as_ref())
    }

    /// Returns the fused header bit width (`StructPlan::header_fusion_bits` or
    /// `ChoicePlan::Codegen { header_fusion_bits, .. }`), if active.
    #[inline]
    pub fn header_fusion_bits(&self) -> Option<u32> {
        match &self.plan {
            TypePlanKind::Struct(sp) => sp.header_fusion_bits,
            TypePlanKind::Choice(ChoicePlan::Codegen {
                header_fusion_bits, ..
            }) => *header_fusion_bits,
            _ => None,
        }
    }
}

/// Phase 2 output: complete, mechanically verified decision table consumed read-only by Phases 3–4.
#[derive(Clone, Debug)]
pub struct CodecDecisions {
    /// Per-active-type unified decision records (including `TypePlanKind::SeqOf`).
    pub types: BTreeMap<TypeId, TypeDecision>,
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
        self.types
            .get(&concrete)
            .and_then(TypeDecision::seq_of_decision)
            .unwrap_or(&SeqOfDecision::Standard)
    }

    /// Iterates over all `(TypeId, &SeqOfDecision)` pairs for active `SEQUENCE OF`/`SET OF` types.
    #[inline]
    pub fn seq_of_decisions(&self) -> impl Iterator<Item = (TypeId, &SeqOfDecision)> {
        self.types
            .iter()
            .filter_map(|(&tid, dec)| dec.seq_of_decision().map(|sd| (tid, sd)))
    }

    /// Returns `true` if `tid` is a keyed `OpenType` requiring unrolled `decode_with_key`/`encode_with_key`.
    #[inline]
    pub fn needs_unrolled_open_type_codec(&self, tid: TypeId) -> bool {
        self.types
            .get(&tid)
            .and_then(TypeDecision::open_type_plan)
            .is_none_or(|ot| ot.dispatch.needs_unrolled_codec)
    }

    /// Returns all recognized optimization diagnostics across the compilation unit.
    #[inline]
    pub fn diagnostics(&self) -> &[OptDiagnostic] {
        &self.diagnostics
    }
}
