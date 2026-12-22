//! Phase 2 — Unified Codec Optimization Pattern Recognition (`CodecOptPlan`).
//!
//! Single authoritative recognizer for all ABI-preserving wire-speed optimizations across APER and
//! UPER. Explicitly classifies every candidate by first-principle delivery mode ([`OptDelivery`]):
//! - [`OptDelivery::TableDriven`]: pure `.rodata` descriptors executed by the shared Table VM /
//!   6-ISA SIMD kernels (zero per-type code generation; never forces auto-unrolling);
//! - [`OptDelivery::CodegenOnly`]: requires per-type generated Rust/C code (Unrolled-only;
//!   evaluated by Phase 3 Cold Gain Gate for `AUTO` unrolling).

pub mod bit_window;
pub mod preamble;
pub mod rule_spec;
pub mod seq_of;

use std::collections::{BTreeMap, BTreeSet};

use vasn_ir::{IrTables, TypeId, TypeKind};

use crate::codegen::ir_query::resolve_alias;
use crate::codegen::model::DataModel;

pub use bit_window::{
    FusedBitField, FusedBitKind, MAX_CROSS_LAYER_FUSE_DEPTH, TableBitWindowRun,
    TableBitWindowSlotPlan,
};
pub use preamble::{MIN_SPARSE_PREAMBLE_RUN, SparsePreambleRun};
pub use rule_spec::{PerRuleSpec, TableBitWindowSlotKind, TableBitWindowSlotSpec};
pub use seq_of::{
    BatchBoolPlan, BatchIntPlan, BatchStructPlan, SeqOfOptPlan, is_batch_bool_elem,
};

/// First-principle delivery mechanism separating pure `.rodata` Table optimizations from
/// per-type generated code optimizations.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum OptDelivery {
    /// Driven purely by `.rodata` descriptors inside the shared Table VM / 6-ISA SIMD kernels
    /// (zero per-type code generation; works in Pure Table and Unrolled; never triggers auto-unroll).
    TableDriven,
    /// Requires per-type generated codec code/callbacks/inlining (only active when `EmitMode::Unrolled`;
    /// participates in Phase 3 Cold Gain Gate evaluation under `unroll = auto`).
    CodegenOnly,
}

/// Extensible classification of compiler-recognized optimization patterns in [`CodecOptPlan`].
#[derive(Clone, Debug)]
pub enum OptPatternKind {
    /// Single- or cross-layer `FixedBitWindow` runs (`>= 2` consecutive mandatory fixed-width
    /// fields or nested fixed-width `SEQUENCE`/`SET`s <= 64b) — `CodegenOnly`.
    FixedBitWindow {
        /// `(start_member_offset, fused_fields, total_bits)` for each fused run in the struct.
        runs: Vec<(usize, Vec<FusedBitField>, u32)>,
        /// Total count of top-level root fields covered across all runs (`<= root_cnt`).
        fused_fields: usize,
        /// Total count of leaf scalar fields covered across all runs (including flattened children).
        fused_leaf_fields: usize,
        /// Number of `BitReader::read_bits` / `BitWriter::write_bits` calls saved (`fused_leaf_fields - runs.len()`).
        saved_reads: usize,
        /// Total root member count (`desc.payload_count`) of the anchor `SEQUENCE`/`SET`.
        root_cnt: usize,
    },
    /// Pure `.rodata` Table VM `BitWindowRun` runs (`>= 2` mandatory scalar slots <= 64b) — `TableDriven`.
    TableBitWindow {
        /// Number of Table `BitWindowRun` entries emitted for this struct.
        run_count: usize,
        /// Total scalar leaf slots covered across all Table `BitWindowRun` entries.
        slot_count: usize,
    },
    /// 6-ISA `bit_bool` batching for `&'a [bool]` & 1-field `bool` wrapper structs — `TableDriven`.
    BatchBool(BatchBoolPlan),
    /// 6-ISA `batch_int` batching for `1..=16`-bit constrained integer lists — `TableDriven`.
    BatchConstrainedInt(BatchIntPlan),
    /// 2-layer `SEQUENCE OF`/`SET OF` bulk fixed-width struct SIMD batching (`1..=64`-bit stride) — `CodegenOnly`.
    BatchStruct(BatchStructPlan),
    /// 1-layer sparse `PreambleScan` runs (`>= 8` contiguous optional/default root members) — `CodegenOnly`.
    SparsePreamble {
        /// Contiguous optional/default root member runs (`>= 8` members each).
        runs: Vec<SparsePreambleRun>,
        /// Total root `OPTIONAL`/`DEFAULT` preamble bit count.
        opt_count: usize,
        /// Total root member count (`desc.payload_count`) of the anchor `SEQUENCE`/`SET`.
        root_cnt: usize,
    },
    /// Fused `ext_bit + preamble` (`2..=64` bits) single header read/write — `TableDriven` / `CodegenOnly`.
    SeqHeaderFusion {
        /// Total fused header bit width (`opt_count + 1`).
        total_bits: u32,
    },
    /// Fused `ext_bit(0) + root_idx` single `CHOICE` encode write — `CodegenOnly`.
    ChoiceHeaderFusion {
        /// Total fused header bit width (`idx_bits + 1`).
        total_bits: u32,
    },
    /// 3GPP `--flatten-protocol-ie` structural flattening active on this container/choice/envelope — `TableDriven`.
    FlatProtocolIe,
}

/// A single recognized optimization opportunity discovered during Phase 2 ([`analyze_codec_opts`]).
#[derive(Clone, Debug)]
pub struct OptCandidate {
    /// Anchor [`TypeId`] where the optimization applies.
    pub anchor: TypeId,
    /// First-principle delivery mode (`TableDriven` vs `CodegenOnly`).
    pub delivery: OptDelivery,
    /// All types that must be unrolled atomically when `delivery == CodegenOnly`.
    pub required_unroll: Vec<TypeId>,
    /// Whether this candidate satisfies the Plan 2+ cold gain gate for `unroll = auto`
    /// (always `false` for `TableDriven` candidates, which never force unrolling).
    pub passes_cold_gain_gate: bool,
    /// Pattern-specific payload and gain metrics.
    pub kind: OptPatternKind,
}

/// Per-`SEQUENCE`/`SET` optimization analysis record produced in Phase 2.
#[derive(Clone, Debug, Default)]
pub struct SeqOptPlan {
    /// Cross-layer (1..4) `FixedBitWindow` runs for Unrolled codegen.
    pub fused_bit_windows: Vec<(usize, Vec<FusedBitField>, u32)>,
    /// Pure `.rodata` `BitWindowRun` runs for Table VM emission.
    pub table_bit_windows: Vec<TableBitWindowRun>,
    /// Contiguous `>= 8` optional/default root member runs for sparse jump codegen.
    pub sparse_preambles: Vec<SparsePreambleRun>,
    /// Total bit width (`opt_count + 1`) when `ext_bit + preamble` fusion applies.
    pub fused_header_bits: Option<u32>,
}

/// Phase 2 output: single authoritative catalog of all recognized ABI-preserving optimizations.
#[derive(Clone, Debug, Default)]
pub struct CodecOptPlan {
    /// Per-`SEQUENCE`/`SET` recognized patterns (keyed by concrete `TypeId`).
    pub seq_opts: BTreeMap<TypeId, SeqOptPlan>,
    /// Mutually exclusive `SEQUENCE OF`/`SET OF` optimization plans (keyed by concrete `TypeId`).
    pub seq_of_opts: BTreeMap<TypeId, SeqOfOptPlan>,
    /// `CHOICE` encode header fusion bit widths (`ext_bit(0) + root_idx`, keyed by concrete `TypeId`).
    pub choice_header_fusion: BTreeMap<TypeId, u32>,
    /// Non-extensible single-variant `ENUMERATED` types eligible for 0-bit constant shortcut.
    pub unit_enums: BTreeSet<TypeId>,
    /// Complete diagnostic catalog across all reachable types (both `TableDriven` and `CodegenOnly`).
    pub candidates: Vec<OptCandidate>,
}

impl CodecOptPlan {
    /// Returns the recognized [`SeqOptPlan`] for `tid` (if any).
    #[inline]
    pub fn seq_opt(&self, tid: TypeId) -> Option<&SeqOptPlan> {
        self.seq_opts.get(&tid)
    }

    /// Returns the recognized [`SeqOfOptPlan`] for `tid` (resolving aliases).
    #[inline]
    pub fn seq_of_opt(&self, tables: &IrTables<'_>, tid: TypeId) -> Option<&SeqOfOptPlan> {
        let concrete = resolve_alias(tables, tid);
        self.seq_of_opts.get(&concrete)
    }

    /// Returns the `BatchBoolPlan` if `tid` is recognized as a 6-ISA `BatchBool` list.
    #[inline]
    pub fn batch_bool_of(&self, tables: &IrTables<'_>, tid: TypeId) -> Option<BatchBoolPlan> {
        match self.seq_of_opt(tables, tid) {
            Some(SeqOfOptPlan::BatchBool(p)) => Some(*p),
            _ => None,
        }
    }

    /// Returns the `BatchIntPlan` if `tid` is recognized as a 6-ISA `BatchConstrainedInt` list.
    #[inline]
    pub fn batch_int_of(&self, tables: &IrTables<'_>, tid: TypeId) -> Option<BatchIntPlan> {
        match self.seq_of_opt(tables, tid) {
            Some(SeqOfOptPlan::BatchConstrainedInt(p)) => Some(*p),
            _ => None,
        }
    }

    /// Returns the Table-mode `BitWindowRun` list for `tid` (empty slice if none).
    #[inline]
    pub fn table_bit_windows_of(&self, tid: TypeId) -> &[TableBitWindowRun] {
        self.seq_opts
            .get(&tid)
            .map_or(&[], |s| s.table_bit_windows.as_slice())
    }

    /// Returns `Some(total_bits)` if `seq_tid` uses fused `ext_bit + preamble` read/write.
    #[inline]
    pub fn seq_header_fusion_of(&self, seq_tid: TypeId) -> Option<u32> {
        self.seq_opts.get(&seq_tid).and_then(|s| s.fused_header_bits)
    }

    /// Returns `Some(total_bits)` if `choice_tid` uses fused `ext_bit(0) + root_idx` encode.
    #[inline]
    pub fn choice_header_fusion_of(&self, choice_tid: TypeId) -> Option<u32> {
        self.choice_header_fusion.get(&choice_tid).copied()
    }

    /// Returns `true` if `tid` is a non-extensible single-variant `ENUMERATED` (0-bit constant).
    #[inline]
    pub fn is_unit_enum(&self, tid: TypeId) -> bool {
        self.unit_enums.contains(&tid)
    }

    /// Returns all recognized optimization candidates (including `TableDriven` and gate-blocked
    /// `CodegenOnly` candidates) for scheduling and diagnostics.
    #[inline]
    pub fn candidates(&self) -> &[OptCandidate] {
        &self.candidates
    }
}

/// Runs Phase 2 unified optimization pattern recognition over `tables` and frozen `model`.
pub fn analyze_codec_opts(tables: &IrTables<'_>, model: &DataModel) -> CodecOptPlan {
    let spec = PerRuleSpec::new(model.rule);
    let mut plan = CodecOptPlan::default();

    for &tid in &model.reachable {
        if model.is_flat_suppressed(tid) {
            continue;
        }
        if model.is_flat_nominal(tid) {
            plan.candidates.push(OptCandidate {
                anchor: tid,
                delivery: OptDelivery::TableDriven,
                required_unroll: Vec::new(),
                passes_cold_gain_gate: false,
                kind: OptPatternKind::FlatProtocolIe,
            });
            continue;
        }

        let Some(desc) = tables.aper_type(tid) else {
            continue;
        };
        match desc.type_kind() {
            Some(TypeKind::Sequence | TypeKind::Set) => {
                let root_cnt = usize::from(desc.payload_count);
                let fused_runs = bit_window::find_fused_bit_runs(tables, model, spec, tid);
                let table_runs = bit_window::find_table_bit_window_runs(tables, model, spec, tid);
                let sparse_runs = preamble::find_sparse_preamble_runs(tables, tid);
                let fused_header_bits = preamble::analyze_seq_header_fusion(tables, spec, tid);

                if !fused_runs.is_empty() {
                    let fused_top_fields: usize = fused_runs.iter().map(|(_, r, _)| r.len()).sum();
                    let fused_leaf_fields: usize = fused_runs
                        .iter()
                        .map(|(_, r, _)| r.iter().map(FusedBitField::leaf_count).sum::<usize>())
                        .sum();
                    let saved_reads = fused_leaf_fields - fused_runs.len();
                    // Plan 2+ Cold Gain Gate:
                    // Require meaningful read reduction (`saved_reads >= 2` or `>= 1/3` root fields fused)
                    // AND cap cold bloat on large structs (`root_cnt <= 24` or `>= 1/3` fused).
                    let passes_cold_gain_gate = (saved_reads >= 2 || fused_top_fields * 3 >= root_cnt)
                        && (root_cnt <= 24 || fused_top_fields * 3 >= root_cnt);

                    let mut required_unroll = vec![tid];
                    let mut seen = BTreeSet::new();
                    seen.insert(tid);
                    let mut nested = Vec::new();
                    for (_, run, _) in &fused_runs {
                        for f in run {
                            f.collect_nested_seqs(&mut nested);
                        }
                    }
                    for child_tid in nested {
                        if seen.insert(child_tid) {
                            required_unroll.push(child_tid);
                        }
                    }

                    plan.candidates.push(OptCandidate {
                        anchor: tid,
                        delivery: OptDelivery::CodegenOnly,
                        required_unroll,
                        passes_cold_gain_gate,
                        kind: OptPatternKind::FixedBitWindow {
                            runs: fused_runs.clone(),
                            fused_fields: fused_top_fields,
                            fused_leaf_fields,
                            saved_reads,
                            root_cnt,
                        },
                    });
                }

                if !table_runs.is_empty() {
                    let slot_count = table_runs.iter().map(|r| r.slots.len()).sum();
                    plan.candidates.push(OptCandidate {
                        anchor: tid,
                        delivery: OptDelivery::TableDriven,
                        required_unroll: Vec::new(),
                        passes_cold_gain_gate: false,
                        kind: OptPatternKind::TableBitWindow {
                            run_count: table_runs.len(),
                            slot_count,
                        },
                    });
                }

                if !sparse_runs.is_empty() {
                    let start = desc.payload_start as usize;
                    let opt_count = (0..root_cnt)
                        .filter(|&idx| tables.members[start + idx].has_preamble_bit())
                        .count();
                    let passes_cold_gain_gate = root_cnt <= 24;
                    plan.candidates.push(OptCandidate {
                        anchor: tid,
                        delivery: OptDelivery::CodegenOnly,
                        required_unroll: vec![tid],
                        passes_cold_gain_gate,
                        kind: OptPatternKind::SparsePreamble {
                            runs: sparse_runs.clone(),
                            opt_count,
                            root_cnt,
                        },
                    });
                }

                if let Some(total_bits) = fused_header_bits {
                    plan.candidates.push(OptCandidate {
                        anchor: tid,
                        delivery: OptDelivery::TableDriven,
                        required_unroll: Vec::new(),
                        passes_cold_gain_gate: false,
                        kind: OptPatternKind::SeqHeaderFusion { total_bits },
                    });
                }

                if !fused_runs.is_empty()
                    || !table_runs.is_empty()
                    || !sparse_runs.is_empty()
                    || fused_header_bits.is_some()
                {
                    plan.seq_opts.insert(
                        tid,
                        SeqOptPlan {
                            fused_bit_windows: fused_runs,
                            table_bit_windows: table_runs,
                            sparse_preambles: sparse_runs,
                            fused_header_bits,
                        },
                    );
                }
            }
            Some(TypeKind::SequenceOf | TypeKind::SetOf) => {
                if let Some(seq_of_opt) = seq_of::analyze_seq_of_opt(tables, model, spec, tid) {
                    match &seq_of_opt {
                        SeqOfOptPlan::BatchBool(bb) => {
                            plan.candidates.push(OptCandidate {
                                anchor: tid,
                                delivery: OptDelivery::TableDriven,
                                required_unroll: Vec::new(),
                                passes_cold_gain_gate: false,
                                kind: OptPatternKind::BatchBool(*bb),
                            });
                        }
                        SeqOfOptPlan::BatchConstrainedInt(bi) => {
                            plan.candidates.push(OptCandidate {
                                anchor: tid,
                                delivery: OptDelivery::TableDriven,
                                required_unroll: Vec::new(),
                                passes_cold_gain_gate: false,
                                kind: OptPatternKind::BatchConstrainedInt(*bi),
                            });
                        }
                        SeqOfOptPlan::BatchStruct(bs) => {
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
                            plan.candidates.push(OptCandidate {
                                anchor: tid,
                                delivery: OptDelivery::CodegenOnly,
                                required_unroll,
                                passes_cold_gain_gate: bs.passes_cold_gain_gate,
                                kind: OptPatternKind::BatchStruct(bs.clone()),
                            });
                        }
                    }
                    plan.seq_of_opts.insert(tid, seq_of_opt);
                }
            }
            Some(TypeKind::Choice) => {
                if let Some(total_bits) = preamble::analyze_choice_header_fusion(tables, spec, tid) {
                    plan.choice_header_fusion.insert(tid, total_bits);
                    plan.candidates.push(OptCandidate {
                        anchor: tid,
                        delivery: OptDelivery::CodegenOnly,
                        required_unroll: Vec::new(),
                        passes_cold_gain_gate: false,
                        kind: OptPatternKind::ChoiceHeaderFusion { total_bits },
                    });
                }
            }
            Some(TypeKind::Enumerated) if !desc.is_extensible() && desc.payload_count == 1 => {
                plan.unit_enums.insert(tid);
            }
            _ => {}
        }
    }

    plan
}
