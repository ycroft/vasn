//! Phase 2 — Unified Optimization & Policy Decision Engine (`CodecDecisions`).
//!
//! Structured as three compact unidirectional stages with zero intermediate backpatching:
//! 1. **Analyze (`analyze_candidates`)**: single scan over `model.active_types()` classifying
//!    Table VM capabilities and collecting rule candidates + [`PromotionEdge`]s;
//! 2. **Promote Fixpoint (`resolve_tier_fixpoint`)**: single generic monotone fixpoint over
//!    [`PromotionEdge`]s that freezes `ExecTier`s and `UnrollReason`s independent of `TypeId` order;
//! 3. **Finalize (`finalize_decisions`)**: single-pass direct construction of kind-typed
//!    [`TypeDecision`]s (with canonical [`SeqRootSegment`] streams) followed by [`verify_decisions`].

pub mod bit_window;
pub mod choice_root;
pub mod cost_model;
pub mod hot_path;
pub mod preamble;
pub mod seq_of;
pub mod seq_opt;
pub mod seq_window;
pub mod sroa;
pub mod types;
pub mod verify;

#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, BTreeSet};

use vasn_ir::TypeId;

use crate::codegen::ir_view::RuleIrView;
use crate::codegen::model::{
    ChoiceModel, DataModel, EdgeStorage, FlatSingleIeListPlan, LogicalType, OpenTypeModel,
    SeqOfModel, StructModel,
};
use crate::codegen::profile::{ApiExportPolicy, CodegenError, CodegenRule, UnrollPolicy};

pub use bit_window::{
    FusedBitField, FusedBitKind, FusedBitRun, TableBitWindowRun, TableBitWindowSlotPlan,
};
pub use cost_model::CostModel;
pub use preamble::SparsePreambleRun;
pub use seq_of::{
    BatchBoolPlan, BatchIntPlan, BatchStructPlan, SeqOfDecision, is_batch_bool_elem,
};
pub use seq_opt::{
    AllOptFastSkipPlan, DecodePrefixItem, DecodePrefixTail, EncodePackItem, EncodePackSeqOfTail,
    SeqCodegenOptPlan, UperDecodePrefixPlan, UperEncodePackPlan, UperSeqHdrKind, ZeroBitOptKind,
    ZeroBitOptSet,
};
pub use seq_window::{
    ColdOptOutlinePlan, ContainerHotList, ContainerStep, DecodeWindowSeqOfTail,
    MAX_REG_WINDOW_CONTAINER_HOT_LISTS, MAX_REG_WINDOW_CONTAINER_LIGHT_BITS,
    MAX_REG_WINDOW_CONTAINER_PREFIX_BITS, MAX_REG_WINDOW_ELEM_BITS, NestedLeafPlan,
    RegWindowContainerPlan, RegWindowElemInfo, RegWindowItem, UperDecodeWindowPlan,
};
pub use types::{
    ChoicePlan, CodecDecisions, DecisionConfig, EnumPlan, ExecTier, InlineHint, OpenTypeDispatch,
    OpenTypePlan, OptDelivery, OptDiagnostic, OptDiagnosticKind, SeqRootSegment, StructBodyPlan,
    StructPlan, TypeDecision, TypePlanKind, UnrollReason,
};
pub use verify::verify_decisions;

use seq_of::{SeqOfCandidate, SeqOfLoopBodyPlan};

/// Minimal monotone tier-promotion edge solved generically by [`resolve_tier_fixpoint`].
struct PromotionEdge {
    anchor: TypeId,
    required: Vec<TypeId>,
    passes_cold_gate: bool,
    /// `true` cascades unconditionally to `required` children (`BatchStruct`); `false` cascades
    /// only when `auto_enabled` or a child is already promoted (`FixedBitWindow`).
    strict_children: bool,
}

#[derive(Default)]
struct Stage1 {
    diagnostics: Vec<OptDiagnostic>,
    edges: Vec<PromotionEdge>,
    flat_table_only: BTreeSet<TypeId>,
    naturally_non_table_seqs: BTreeSet<TypeId>,
    table_eligible_choices: BTreeSet<TypeId>,
    fbw: BTreeMap<TypeId, (Vec<FusedBitRun>, usize)>,
    table_bw: BTreeMap<TypeId, (Vec<TableBitWindowRun>, usize)>,
    sparse: BTreeMap<TypeId, (Vec<SparsePreambleRun>, usize)>,
    seq_headers: BTreeMap<TypeId, u32>,
    choice_headers: BTreeMap<TypeId, (u32, usize)>,
    table_seq_ofs: BTreeMap<TypeId, SeqOfDecision>,
    batch_structs: BTreeMap<TypeId, (BatchStructPlan, usize)>,
    /// Diagnostics whose `activated` flag flips to `true` iff the anchor `TypeId` is promoted.
    promoted_diags: Vec<(TypeId, usize)>,
    loop_body_tids: BTreeSet<TypeId>,
    root_envelope_tids: BTreeSet<TypeId>,
}

struct TierSchedule {
    is_full_unroll: bool,
    auto_enabled: bool,
    hot_set: BTreeSet<TypeId>,
    promoted_unrolled: BTreeMap<TypeId, bool>,
    reasons: BTreeMap<TypeId, UnrollReason>,
    tiers: BTreeMap<TypeId, ExecTier>,
    open_type_dispatches: BTreeMap<TypeId, OpenTypeDispatch>,
}

/// Rewrites the contiguous `SingleMember(start..start + count)` slice inside `segments` with
/// `replacement` in place. Returns `false` if any member in the range was already folded.
pub(crate) fn rewrite_segment_run(
    segments: &mut Vec<SeqRootSegment>,
    start: usize,
    count: usize,
    replacement: SeqRootSegment,
) -> bool {
    if count == 0 {
        return false;
    }
    let Some(pos) = segments
        .iter()
        .position(|seg| matches!(seg, SeqRootSegment::SingleMember(off) if *off == start))
    else {
        return false;
    };
    if pos + count > segments.len() {
        return false;
    }
    for i in 0..count {
        if !matches!(segments[pos + i], SeqRootSegment::SingleMember(off) if off == start + i) {
            return false;
        }
    }
    segments.splice(pos..pos + count, core::iter::once(replacement));
    true
}

/// Executes Phase 2 (`Decide`) and verifies all structural invariants via [`verify_decisions`].
pub fn decide_codegen(
    model: &DataModel,
    ir: &RuleIrView<'_>,
    config: &DecisionConfig,
) -> Result<CodecDecisions, CodegenError> {
    config.cost.validate().map_err(CodegenError::InvalidConfig)?;
    let hot_seeds = hot_path::resolve_hot_seed_types(model, ir, config)?;

    let mut stage1 = analyze_candidates(model, ir, config);
    let schedule = resolve_tier_fixpoint(model, ir, config, &hot_seeds, &stage1);
    let decisions = finalize_decisions(model, ir, config, &mut stage1, &schedule);
    verify_decisions(model, &decisions)?;
    Ok(decisions)
}

fn analyze_candidates(
    model: &DataModel,
    ir: &RuleIrView<'_>,
    config: &DecisionConfig,
) -> Stage1 {
    let mut s1 = Stage1::default();

    for (tid, ltype) in model.active_types() {
        match ltype {
            LogicalType::FlatIeContainer(_)
            | LogicalType::FlatChoiceExt(_)
            | LogicalType::FlatPduEnvelope(_) => record_flat_table_only(&mut s1, tid),
            LogicalType::Struct(s) => analyze_struct_candidates(&mut s1, model, ir, config, tid, s),
            LogicalType::Choice(c) => analyze_choice_candidates(&mut s1, model, ir, config, tid, c),
            LogicalType::SeqOf(so) => {
                analyze_seq_of_candidates(&mut s1, model, ir, config, tid, so);
            }
            LogicalType::FlatSingleIeList(single) => {
                analyze_flat_single_ie_list_candidates(&mut s1, model, ir, config, tid, single);
            }
            _ => {}
        }
    }

    analyze_root_envelope_and_flat_choices(&mut s1, model, ir, config);

    s1
}

fn record_flat_table_only(s1: &mut Stage1, tid: TypeId) {
    s1.flat_table_only.insert(tid);
    s1.diagnostics.push(OptDiagnostic {
        anchor: tid,
        delivery: OptDelivery::TableDriven,
        required_unroll: Vec::new(),
        passes_cold_gain_gate: false,
        activated: true,
        kind: OptDiagnosticKind::FlatProtocolIe,
    });
}

fn analyze_struct_candidates(
    s1: &mut Stage1,
    model: &DataModel,
    ir: &RuleIrView<'_>,
    config: &DecisionConfig,
    tid: TypeId,
    s: &StructModel,
) {
    if !hot_path::can_struct_use_table_vm(ir, s) {
        s1.naturally_non_table_seqs.insert(tid);
    }

    let mut claimed = vec![false; s.root_fields.len()];
    analyze_struct_fixed_bit_window(s1, model, ir, &config.cost, tid, s, &mut claimed);
    analyze_struct_table_bit_window(s1, model, ir, &config.cost, tid, s);
    analyze_struct_sparse_preamble(s1, &config.cost, tid, s, &claimed);
    analyze_struct_header_fusion(s1, ir, tid, s);

    // P5: When this struct is promoted to `Unrolled` in `Auto`, cascade to its direct inline
    // non-extension `CHOICE` fields so unrolled code never bounces back into `TableVm`.
    let child_choices = choice_root::collect_struct_child_choices(model, &config.cost, s);
    if !child_choices.is_empty() {
        s1.edges.push(PromotionEdge {
            anchor: tid,
            required: child_choices,
            passes_cold_gate: false,
            strict_children: false,
        });
    }
}

fn analyze_struct_fixed_bit_window(
    s1: &mut Stage1,
    model: &DataModel,
    ir: &RuleIrView<'_>,
    cost: &CostModel,
    tid: TypeId,
    s: &StructModel,
    claimed: &mut [bool],
) {
    let fused_runs = bit_window::find_fused_bit_runs(model, ir, cost, s);
    if fused_runs.is_empty() {
        return;
    }

    let root_cnt = s.root_fields.len();
    for r in &fused_runs {
        claimed[r.member_start..r.member_start + r.member_count()].fill(true);
    }
    let fused_fields: usize = fused_runs.iter().map(|r| r.fields.len()).sum();
    let fused_leaf_fields: usize = fused_runs
        .iter()
        .map(|r| r.fields.iter().map(FusedBitField::leaf_count).sum::<usize>())
        .sum();
    let saved_reads = fused_leaf_fields - fused_runs.len();
    let passes_cold_gain_gate =
        cost.passes_bit_window_cold_gate(saved_reads, fused_fields, root_cnt);
    let (required, is_cross_layer) = bit_window::fbw_required_unroll(tid, &fused_runs);
    let diag_idx = s1.diagnostics.len();
    s1.diagnostics.push(OptDiagnostic {
        anchor: tid,
        delivery: OptDelivery::CodegenOnly,
        required_unroll: required.clone(),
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
    s1.edges.push(PromotionEdge {
        anchor: tid,
        required,
        passes_cold_gate: passes_cold_gain_gate,
        strict_children: false,
    });
    s1.fbw.insert(tid, (fused_runs, diag_idx));
}

fn analyze_struct_table_bit_window(
    s1: &mut Stage1,
    model: &DataModel,
    ir: &RuleIrView<'_>,
    cost: &CostModel,
    tid: TypeId,
    s: &StructModel,
) {
    let table_runs = bit_window::find_table_bit_window_runs(model, ir, cost, tid, s);
    if table_runs.is_empty() {
        return;
    }

    let slot_count = table_runs.iter().map(|r| r.slots.len()).sum();
    let diag_idx = s1.diagnostics.len();
    s1.diagnostics.push(OptDiagnostic {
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
    s1.table_bw.insert(tid, (table_runs, diag_idx));
}

fn analyze_struct_sparse_preamble(
    s1: &mut Stage1,
    cost: &CostModel,
    tid: TypeId,
    s: &StructModel,
    claimed: &[bool],
) {
    let sparse_runs = preamble::find_sparse_preamble_runs(s, cost.min_sparse_preamble_run, claimed);
    if sparse_runs.is_empty() {
        return;
    }

    let root_cnt = s.root_fields.len();
    let passes_cold_gain_gate = cost.passes_sparse_preamble_cold_gate(root_cnt);
    let covered_fields = sparse_runs.iter().map(|r| r.member_count).sum();
    let diag_idx = s1.diagnostics.len();
    s1.diagnostics.push(OptDiagnostic {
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
    s1.edges.push(PromotionEdge {
        anchor: tid,
        required: vec![tid],
        passes_cold_gate: passes_cold_gain_gate,
        strict_children: true,
    });
    s1.sparse.insert(tid, (sparse_runs, diag_idx));
}

fn analyze_struct_header_fusion(
    s1: &mut Stage1,
    ir: &RuleIrView<'_>,
    tid: TypeId,
    s: &StructModel,
) {
    if let Some(total_bits) = preamble::analyze_seq_header_fusion(ir, s) {
        s1.seq_headers.insert(tid, total_bits);
        s1.diagnostics.push(OptDiagnostic {
            anchor: tid,
            delivery: OptDelivery::TableDriven,
            required_unroll: Vec::new(),
            passes_cold_gain_gate: false,
            activated: true,
            kind: OptDiagnosticKind::SeqHeaderFusion { total_bits },
        });
    }
}

fn analyze_choice_candidates(
    s1: &mut Stage1,
    model: &DataModel,
    ir: &RuleIrView<'_>,
    config: &DecisionConfig,
    tid: TypeId,
    c: &ChoiceModel,
) {
    if !c.root_arms.is_empty() && c.root_arms.len() + c.ext_arms.len() < usize::from(u16::MAX) {
        s1.table_eligible_choices.insert(tid);
    }
    if let Some(total_bits) = preamble::analyze_choice_header_fusion(ir, c) {
        let diag_idx = s1.diagnostics.len();
        s1.diagnostics.push(OptDiagnostic {
            anchor: tid,
            delivery: OptDelivery::CodegenOnly,
            required_unroll: Vec::new(),
            passes_cold_gain_gate: false,
            activated: false,
            kind: OptDiagnosticKind::ChoiceHeaderFusion { total_bits },
        });
        s1.choice_headers.insert(tid, (total_bits, diag_idx));
    }

    // P5: When this `CHOICE` is promoted in `Auto`, cascade to its direct inline root-arm
    // `CHOICE`s and compact `SEQUENCE`/`SET`s so arms don't immediately bounce back to `TableVm`.
    let cascade_children = choice_root::collect_choice_cascade_children(model, &config.cost, c);
    if !cascade_children.is_empty() {
        s1.edges.push(PromotionEdge {
            anchor: tid,
            required: cascade_children,
            passes_cold_gate: false,
            strict_children: false,
        });
    }
}

fn analyze_seq_of_candidates(
    s1: &mut Stage1,
    model: &DataModel,
    ir: &RuleIrView<'_>,
    config: &DecisionConfig,
    tid: TypeId,
    so: &SeqOfModel,
) {
    if let Some(cand) = seq_of::analyze_seq_of_candidate(model, ir, &config.cost, so) {
        match cand {
            SeqOfCandidate::Bool(bb) => {
                s1.table_seq_ofs.insert(tid, SeqOfDecision::BatchBool(bb));
                s1.diagnostics.push(OptDiagnostic {
                    anchor: tid,
                    delivery: OptDelivery::TableDriven,
                    required_unroll: Vec::new(),
                    passes_cold_gain_gate: false,
                    activated: true,
                    kind: OptDiagnosticKind::BatchBool(bb),
                });
            }
            SeqOfCandidate::Int(bi) => {
                s1.table_seq_ofs.insert(tid, SeqOfDecision::BatchInt(bi));
                s1.diagnostics.push(OptDiagnostic {
                    anchor: tid,
                    delivery: OptDelivery::TableDriven,
                    required_unroll: Vec::new(),
                    passes_cold_gain_gate: false,
                    activated: true,
                    kind: OptDiagnosticKind::BatchConstrainedInt(bi),
                });
            }
            SeqOfCandidate::Struct(bs) => {
                let required = bs.required_unroll(tid);
                let diag_idx = s1.diagnostics.len();
                let passes_cold_gain_gate = bs.passes_cold_gain_gate;
                s1.diagnostics.push(OptDiagnostic {
                    anchor: tid,
                    delivery: OptDelivery::CodegenOnly,
                    required_unroll: required.clone(),
                    passes_cold_gain_gate,
                    activated: false,
                    kind: OptDiagnosticKind::BatchStruct {
                        elem_tid: bs.elem_tid,
                        stride_bits: bs.stride_bits,
                    },
                });
                s1.edges.push(PromotionEdge {
                    anchor: tid,
                    required,
                    passes_cold_gate: passes_cold_gain_gate,
                    strict_children: true,
                });
                s1.batch_structs.insert(tid, (bs, diag_idx));
            }
        }
    } else if let Some(lb) = seq_of::analyze_seq_of_loop_body(
        model,
        &config.cost,
        so.elem_concrete,
        so.size_ub,
        so.elem_storage,
    ) {
        record_seq_of_loop_body(s1, tid, lb);
    }
}

fn analyze_flat_single_ie_list_candidates(
    s1: &mut Stage1,
    model: &DataModel,
    ir: &RuleIrView<'_>,
    config: &DecisionConfig,
    tid: TypeId,
    single: &FlatSingleIeListPlan,
) {
    let elem_concrete = ir.resolve_alias(single.inner_tid);
    let size_ub = (single.ub != u32::MAX).then_some(single.ub);
    if let Some(lb) = seq_of::analyze_seq_of_loop_body(
        model,
        &config.cost,
        elem_concrete,
        size_ub,
        EdgeStorage::Inline,
    ) {
        record_seq_of_loop_body(s1, tid, lb);
    }
}

fn record_seq_of_loop_body(s1: &mut Stage1, anchor: TypeId, lb: SeqOfLoopBodyPlan) {
    let diag_idx = s1.diagnostics.len();
    s1.diagnostics.push(OptDiagnostic {
        anchor,
        delivery: OptDelivery::CodegenOnly,
        required_unroll: lb.required_unroll.clone(),
        passes_cold_gain_gate: lb.passes_cold_gain_gate,
        activated: false,
        kind: OptDiagnosticKind::SeqOfLoopBody {
            elem_tid: lb.elem_tid,
            root_fields: lb.root_fields,
            promoted_children: lb.required_unroll.len().saturating_sub(1),
        },
    });
    s1.loop_body_tids.extend(lb.required_unroll.iter().copied());
    s1.edges.push(PromotionEdge {
        anchor: lb.elem_tid,
        required: lb.required_unroll,
        passes_cold_gate: lb.passes_cold_gain_gate,
        strict_children: false,
    });
    s1.promoted_diags.push((lb.elem_tid, diag_idx));
}

fn analyze_root_envelope_and_flat_choices(
    s1: &mut Stage1,
    model: &DataModel,
    ir: &RuleIrView<'_>,
    config: &DecisionConfig,
) {
    // P6: Bounded PDU root-envelope auto-unrolling (UPER & APER).
    for plan in choice_root::analyze_root_envelopes(model, ir, &config.cost) {
        let diag_idx = s1.diagnostics.len();
        s1.diagnostics.push(OptDiagnostic {
            anchor: plan.root_tid,
            delivery: OptDelivery::CodegenOnly,
            required_unroll: plan.promoted.clone(),
            passes_cold_gain_gate: true,
            activated: false,
            kind: OptDiagnosticKind::RootEnvelope {
                choice_count: plan.choice_count,
                struct_count: plan.struct_count,
            },
        });
        s1.root_envelope_tids.extend(plan.promoted.iter().copied());
        s1.edges.push(PromotionEdge {
            anchor: plan.root_tid,
            required: plan.promoted,
            passes_cold_gate: true,
            strict_children: false,
        });
        s1.promoted_diags.push((plan.root_tid, diag_idx));
    }

    // P5 (APER FlatIeContainer): Promote small non-recursive `CHOICE`s directly referenced by
    // flattened ProtocolIE containers (e.g. `Cause`) so they avoid `decode_choice_into_trusted`.
    for choice_tid in choice_root::collect_flat_container_small_choices(model, ir, &config.cost) {
        let root_arms = match model.logical_type(choice_tid) {
            Some(LogicalType::Choice(c)) => c.root_arms.len(),
            _ => continue,
        };
        let diag_idx = s1.diagnostics.len();
        s1.diagnostics.push(OptDiagnostic {
            anchor: choice_tid,
            delivery: OptDelivery::CodegenOnly,
            required_unroll: vec![choice_tid],
            passes_cold_gain_gate: true,
            activated: false,
            kind: OptDiagnosticKind::AutoChoice { root_arms },
        });
        s1.edges.push(PromotionEdge {
            anchor: choice_tid,
            required: vec![choice_tid],
            passes_cold_gate: true,
            strict_children: false,
        });
        s1.promoted_diags.push((choice_tid, diag_idx));
    }
}

fn resolve_tier_fixpoint(
    model: &DataModel,
    ir: &RuleIrView<'_>,
    config: &DecisionConfig,
    hot_seeds: &[TypeId],
    s1: &Stage1,
) -> TierSchedule {
    let is_full_unroll = config.unroll == UnrollPolicy::All;
    let auto_enabled = config.unroll == UnrollPolicy::Auto;
    let (hot_set, promoted_unrolled, mut reasons) =
        propagate_promotion_fixpoint(model, ir, config, hot_seeds, s1);
    let (tiers, open_type_dispatches) =
        assign_tiers_and_mirror_aliases(model, ir, s1, &promoted_unrolled, &mut reasons);

    TierSchedule {
        is_full_unroll,
        auto_enabled,
        hot_set,
        promoted_unrolled,
        reasons,
        tiers,
        open_type_dispatches,
    }
}

fn propagate_promotion_fixpoint(
    model: &DataModel,
    ir: &RuleIrView<'_>,
    config: &DecisionConfig,
    hot_seeds: &[TypeId],
    s1: &Stage1,
) -> (
    BTreeSet<TypeId>,
    BTreeMap<TypeId, bool>,
    BTreeMap<TypeId, UnrollReason>,
) {
    let mut promoted_unrolled: BTreeMap<TypeId, bool> = BTreeMap::new();
    let mut reasons: BTreeMap<TypeId, UnrollReason> = BTreeMap::new();
    for (tid, _) in model.active_types() {
        promoted_unrolled.insert(tid, false);
        reasons.insert(tid, UnrollReason::NONE);
    }

    let promote = |promoted: &mut BTreeMap<TypeId, bool>,
                   reasons: &mut BTreeMap<TypeId, UnrollReason>,
                   tid: TypeId,
                   reason: UnrollReason|
     -> bool {
        if s1.flat_table_only.contains(&tid) || !promoted.contains_key(&tid) {
            return false;
        }
        let was_promoted = promoted.insert(tid, true).unwrap_or(false);
        let prev = reasons.get(&tid).copied().unwrap_or(UnrollReason::NONE);
        let next = prev.union(reason);
        reasons.insert(tid, next);
        !was_promoted || next != prev
    };

    let is_full_unroll = config.unroll == UnrollPolicy::All;
    let auto_enabled = config.unroll == UnrollPolicy::Auto;
    let mut hot_set = BTreeSet::new();

    if config.is_pure_table() {
        // Pure Table: zero promotions.
    } else if is_full_unroll {
        for (tid, _) in model.active_types() {
            promote(&mut promoted_unrolled, &mut reasons, tid, UnrollReason::HOT);
        }
        let both = UnrollReason::HOT.union(UnrollReason::AUTO);
        for edge in &s1.edges {
            for &t in &edge.required {
                promote(&mut promoted_unrolled, &mut reasons, t, both);
            }
        }
    } else {
        hot_set = hot_path::propagate_hot_paths(model, ir, config, hot_seeds);
        if auto_enabled {
            for edge in &s1.edges {
                if edge.passes_cold_gate {
                    for &t in &edge.required {
                        promote(&mut promoted_unrolled, &mut reasons, t, UnrollReason::AUTO);
                    }
                }
            }
        }
        for &tid in &hot_set {
            promote(&mut promoted_unrolled, &mut reasons, tid, UnrollReason::HOT);
        }

        let mut changed = true;
        while changed {
            changed = false;
            for edge in &s1.edges {
                if !promoted_unrolled.get(&edge.anchor).copied().unwrap_or(false) {
                    continue;
                }
                for &t in &edge.required {
                    if (edge.strict_children
                        || auto_enabled
                        || promoted_unrolled.get(&t).copied().unwrap_or(false))
                        && promote(&mut promoted_unrolled, &mut reasons, t, UnrollReason::AUTO)
                    {
                        changed = true;
                    }
                }
            }
        }
    }

    (hot_set, promoted_unrolled, reasons)
}

fn assign_tiers_and_mirror_aliases(
    model: &DataModel,
    ir: &RuleIrView<'_>,
    s1: &Stage1,
    promoted_unrolled: &BTreeMap<TypeId, bool>,
    reasons: &mut BTreeMap<TypeId, UnrollReason>,
) -> (BTreeMap<TypeId, ExecTier>, BTreeMap<TypeId, OpenTypeDispatch>) {
    let mut tiers: BTreeMap<TypeId, ExecTier> = BTreeMap::new();
    for (tid, ltype) in model.active_types() {
        let is_unrolled = promoted_unrolled.get(&tid).copied().unwrap_or(false);
        let tier = match ltype {
            LogicalType::FlatIeContainer(_)
            | LogicalType::FlatChoiceExt(_)
            | LogicalType::FlatPduEnvelope(_) => ExecTier::TableVm,
            LogicalType::Struct(_) if is_unrolled => ExecTier::Unrolled,
            LogicalType::Struct(_) if s1.naturally_non_table_seqs.contains(&tid) => {
                ExecTier::ColdGen
            }
            LogicalType::Choice(_) if is_unrolled => ExecTier::Unrolled,
            LogicalType::Choice(_) if !s1.table_eligible_choices.contains(&tid) => {
                ExecTier::ColdGen
            }
            _ if is_unrolled => ExecTier::Unrolled,
            _ => ExecTier::TableVm,
        };
        tiers.insert(tid, tier);
    }

    let open_type_dispatches = hot_path::compute_open_type_dispatches(model, ir, &tiers);
    for (&ot_tid, dispatch) in &open_type_dispatches {
        if !dispatch.needs_table_ioc && tiers.get(&ot_tid) == Some(&ExecTier::TableVm) {
            tiers.insert(ot_tid, ExecTier::ColdGen);
        }
    }

    for (tid, ltype) in model.active_types() {
        if let LogicalType::Alias { concrete, .. } = ltype
            && *concrete != tid
        {
            if let Some(&t) = tiers.get(concrete) {
                tiers.insert(tid, t);
            }
            if let Some(&r) = reasons.get(concrete) {
                reasons.insert(tid, r);
            }
        }
    }
    for (&tid, &tier) in &tiers {
        if tier != ExecTier::Unrolled {
            reasons.insert(tid, UnrollReason::NONE);
        }
    }

    (tiers, open_type_dispatches)
}

/// Shared read-only context passed to per-kind decision builders during `finalize_decisions`.
struct FinalizeCtx<'a> {
    model: &'a DataModel,
    ir: &'a RuleIrView<'a>,
    config: &'a DecisionConfig,
    schedule: &'a TierSchedule,
    sroa_choices: BTreeMap<TypeId, Vec<usize>>,
    root_set: BTreeSet<TypeId>,
    reg_window_seq_of_elems: BTreeSet<TypeId>,
}

impl FinalizeCtx<'_> {
    fn codegen_opt_active(&self, s1: &Stage1, tid: TypeId) -> bool {
        !self.config.is_pure_table()
            && (self.schedule.promoted_unrolled.get(&tid).copied().unwrap_or(false)
                || (!self.schedule.is_full_unroll
                    && s1.naturally_non_table_seqs.contains(&tid)
                    && (self.schedule.auto_enabled || self.schedule.hot_set.contains(&tid))))
    }

    fn table_inline_hint(&self, tid: TypeId) -> InlineHint {
        if self.root_set.contains(&tid) || self.model.is_recursive(tid) {
            InlineHint::Never
        } else {
            InlineHint::Normal
        }
    }
}

type ElemBitWindowMap = BTreeMap<TypeId, (u32, Vec<FusedBitField>)>;

fn activate_promoted_diagnostics(
    config: &DecisionConfig,
    s1: &mut Stage1,
    schedule: &TierSchedule,
) -> (ElemBitWindowMap, BTreeMap<TypeId, SeqOfDecision>) {
    let mut active_elem_bw: ElemBitWindowMap = BTreeMap::new();
    let mut active_seq_ofs = core::mem::take(&mut s1.table_seq_ofs);
    if config.is_pure_table() {
        return (active_elem_bw, active_seq_ofs);
    }

    for (tid, (bs, diag_idx)) in core::mem::take(&mut s1.batch_structs) {
        if schedule.promoted_unrolled.get(&tid).copied().unwrap_or(false) {
            active_elem_bw
                .entry(bs.elem_tid)
                .or_insert_with(|| (bs.stride_bits, bs.fields.clone()));
            active_seq_ofs.insert(tid, SeqOfDecision::BatchStruct(bs));
            s1.diagnostics[diag_idx].activated = true;
        }
    }
    for (anchor_tid, diag_idx) in core::mem::take(&mut s1.promoted_diags) {
        if schedule
            .promoted_unrolled
            .get(&anchor_tid)
            .copied()
            .unwrap_or(false)
        {
            s1.diagnostics[diag_idx].activated = true;
        }
    }
    (active_elem_bw, active_seq_ofs)
}

fn collect_uper_sroa_choices(
    model: &DataModel,
    ir: &RuleIrView<'_>,
    config: &DecisionConfig,
    schedule: &TierSchedule,
) -> BTreeMap<TypeId, Vec<usize>> {
    let mut sroa_choices = BTreeMap::new();
    if ir.rule() != CodegenRule::Uper {
        return sroa_choices;
    }
    for (tid, ltype) in model.active_types() {
        if matches!(ltype, LogicalType::Choice(_))
            && let Some(arms) = sroa::choice_sroa_split_arms(
                model,
                ir,
                &schedule.tiers,
                &schedule.promoted_unrolled,
                &config.cost,
                tid,
            )
        {
            sroa_choices.insert(tid, arms);
        }
    }
    sroa_choices
}

fn build_struct_codegen_segments(
    s: &StructModel,
    tid: TypeId,
    opt_active: bool,
    s1: &mut Stage1,
) -> Vec<SeqRootSegment> {
    let mut segments: Vec<SeqRootSegment> = (0..s.root_fields.len())
        .map(SeqRootSegment::SingleMember)
        .collect();
    if !opt_active {
        return segments;
    }

    if let Some((runs, diag_idx)) = s1.fbw.remove(&tid) {
        let mut any = false;
        for run in runs {
            let (st, cnt) = (run.member_start, run.member_count());
            any |= rewrite_segment_run(&mut segments, st, cnt, SeqRootSegment::FusedBitWindow(run));
        }
        if any {
            s1.diagnostics[diag_idx].activated = true;
        }
    }
    if let Some((runs, diag_idx)) = s1.sparse.remove(&tid) {
        let mut any = false;
        for srun in runs {
            let (st, cnt) = (srun.member_start, srun.member_count);
            any |= rewrite_segment_run(
                &mut segments,
                st,
                cnt,
                SeqRootSegment::SparsePreamble(srun),
            );
        }
        if any {
            s1.diagnostics[diag_idx].activated = true;
        }
    }
    segments
}

#[allow(clippy::too_many_arguments)]
fn compute_struct_inline_hints(
    ctx: &FinalizeCtx<'_>,
    s1: &Stage1,
    tid: TypeId,
    s: &StructModel,
    tier: ExecTier,
    r: UnrollReason,
    segments: &[SeqRootSegment],
    seq_opt: &SeqCodegenOptPlan,
) -> (InlineHint, InlineHint) {
    let is_hot = r.is_hot();
    let is_root = ctx.root_set.contains(&tid);
    let is_recursive = ctx.model.is_recursive(tid);
    let has_fbw_or_sparse = segments.iter().any(|seg| {
        matches!(
            seg,
            SeqRootSegment::FusedBitWindow(_) | SeqRootSegment::SparsePreamble(_)
        )
    });
    let is_auto_non_simd = !is_hot
        && !has_fbw_or_sparse
        && (s1.loop_body_tids.contains(&tid)
            || s1.root_envelope_tids.contains(&tid)
            || r.is_auto());
    let is_outlined_cold = |m_idx: usize| {
        seq_opt
            .cold_opt_outline
            .as_ref()
            .is_some_and(|c| c.is_cold_member(m_idx))
    };
    let non_unit_enum_fields = s
        .root_fields
        .iter()
        .filter(|f| {
            !is_outlined_cold(f.member_offset)
                && !matches!(
                    ctx.model.logical_type(f.concrete_tid),
                    Some(LogicalType::Enum(e)) if !e.extensible && e.root_count == 1
                )
        })
        .count();
    let has_nested_container = s.root_fields.iter().any(|f| {
        !is_outlined_cold(f.member_offset)
            && matches!(
                ctx.model.logical_type(f.concrete_tid),
                Some(
                    LogicalType::SeqOf(_)
                        | LogicalType::FlatSingleIeList(_)
                        | LogicalType::Choice(_)
                        | LogicalType::FlatIeContainer(_)
                )
            )
    });
    let cost = &ctx.config.cost;
    let is_heavy_auto_struct = !is_hot
        && (s.root_fields.len() > cost.max_auto_inline_seq_fields
            || !s.ext_items.is_empty()
            || (is_auto_non_simd
                && (is_root
                    || non_unit_enum_fields > cost.max_auto_inline_non_unit_fields
                    || has_nested_container)));

    if tier == ExecTier::ColdGen || is_heavy_auto_struct {
        return (InlineHint::Never, InlineHint::Never);
    }

    let dec_h = if is_hot
        && !is_recursive
        && s.root_fields.len() <= ctx.config.cost.max_inline_always_seq_fields
        && s.ext_items.is_empty()
    {
        InlineHint::Always
    } else {
        InlineHint::Normal
    };
    let enc_h = match ctx.ir.rule() {
        CodegenRule::Aper => dec_h,
        CodegenRule::Uper
            if is_hot
                && sroa::is_pure_leaf_uper_seq(
                    ctx.model,
                    ctx.ir,
                    &ctx.schedule.tiers,
                    &ctx.config.cost,
                    tid,
                ) =>
        {
            InlineHint::Always
        }
        CodegenRule::Uper => InlineHint::Normal,
    };
    (dec_h, enc_h)
}

fn compute_reg_window_elem_info(
    ctx: &FinalizeCtx<'_>,
    tid: TypeId,
    s: &StructModel,
    tier: ExecTier,
    segments: &[SeqRootSegment],
    seq_opt: &SeqCodegenOptPlan,
) -> Option<RegWindowElemInfo> {
    if ctx.ir.rule() != CodegenRule::Uper
        || tier != ExecTier::Unrolled
        || ctx.model.is_recursive(tid)
        || s.extensible
        || !s.ext_items.is_empty()
        || !ctx.reg_window_seq_of_elems.contains(&tid)
    {
        return None;
    }
    let win = seq_opt.uper_decode_window.as_ref()?;
    let pack = seq_opt.uper_encode_pack.as_ref()?;
    if win.consumed_segs != segments.len()
        || win.tail_seq_of.is_some()
        || pack.consumed_segs != segments.len()
        || pack.tail_seq_of.is_some()
        || win.min_bits == 0
    {
        return None;
    }
    let max_bits = win.max_bits.max(pack.max_total_bits);
    if max_bits == 0 || max_bits > MAX_REG_WINDOW_ELEM_BITS {
        return None;
    }
    Some(RegWindowElemInfo {
        max_bits,
        min_bits: win.min_bits as usize,
    })
}

fn build_struct_decision(
    ctx: &FinalizeCtx<'_>,
    s1: &mut Stage1,
    tid: TypeId,
    s: &StructModel,
    tier: ExecTier,
    r: UnrollReason,
    emit_bit_window_methods: Option<(u32, Vec<FusedBitField>)>,
) -> (InlineHint, InlineHint, TypePlanKind) {
    let header_fusion_bits = s1.seq_headers.get(&tid).copied();
    if tier == ExecTier::TableVm {
        let table_bit_windows = if let Some((tbw, diag_idx)) = s1.table_bw.remove(&tid) {
            s1.diagnostics[diag_idx].activated = true;
            tbw
        } else {
            Vec::new()
        };
        let hint = ctx.table_inline_hint(tid);
        return (
            hint,
            hint,
            TypePlanKind::Struct(StructPlan {
                header_fusion_bits,
                body: StructBodyPlan::TableVm { table_bit_windows },
                emit_bit_window_methods,
                emit_reg_window_methods: None,
                reg_window_container: None,
            }),
        );
    }

    let opt_active = ctx.codegen_opt_active(s1, tid);
    let segments = build_struct_codegen_segments(s, tid, opt_active, s1);
    let prefer_reg_window = ctx.ir.rule() == CodegenRule::Uper
        && tier == ExecTier::Unrolled
        && ctx.reg_window_seq_of_elems.contains(&tid);
    let seq_opt = seq_opt::plan_seq_codegen_opts(
        ctx.model,
        ctx.ir,
        s,
        &segments,
        header_fusion_bits,
        prefer_reg_window,
    );
    let emit_reg_window_methods =
        compute_reg_window_elem_info(ctx, tid, s, tier, &segments, &seq_opt);
    let outline_extensions = hot_path::should_outline_struct_extensions(
        s,
        tier,
        ctx.schedule.is_full_unroll,
        &ctx.schedule.reasons,
    );
    let sroa_delegate_field = sroa::seq_sroa_delegate_field(
        ctx.model,
        ctx.ir,
        &ctx.schedule.tiers,
        &ctx.sroa_choices,
        &ctx.config.cost,
        tid,
    );
    let (dec_hint, enc_hint) =
        compute_struct_inline_hints(ctx, s1, tid, s, tier, r, &segments, &seq_opt);
    (
        dec_hint,
        enc_hint,
        TypePlanKind::Struct(StructPlan {
            header_fusion_bits,
            body: StructBodyPlan::Codegen {
                segments,
                outline_extensions,
                sroa_delegate_field,
                seq_opt: Box::new(seq_opt),
            },
            emit_bit_window_methods,
            emit_reg_window_methods,
            reg_window_container: None,
        }),
    )
}

fn compute_choice_inline_hints(
    ctx: &FinalizeCtx<'_>,
    tid: TypeId,
    c: &ChoiceModel,
    tier: ExecTier,
    is_hot: bool,
) -> (InlineHint, InlineHint) {
    let is_root = ctx.root_set.contains(&tid);
    let is_recursive = ctx.model.is_recursive(tid);
    let is_heavy_auto_choice = !is_hot
        && (is_root
            || is_recursive
            || c.root_arms.len() > ctx.config.cost.max_auto_inline_choice_arms
            || !c.ext_arms.is_empty());
    if tier == ExecTier::ColdGen || is_heavy_auto_choice {
        return (InlineHint::Never, InlineHint::Never);
    }

    let dec_h = if is_hot
        && !is_recursive
        && c.root_arms.len() <= ctx.config.cost.max_inline_always_choice_arms
        && c.ext_arms.is_empty()
    {
        InlineHint::Always
    } else {
        InlineHint::Normal
    };
    let enc_h = if ctx.ir.rule() == CodegenRule::Aper {
        dec_h
    } else {
        InlineHint::Normal
    };
    (dec_h, enc_h)
}

fn build_choice_decision(
    ctx: &FinalizeCtx<'_>,
    s1: &mut Stage1,
    tid: TypeId,
    c: &ChoiceModel,
    tier: ExecTier,
    is_hot: bool,
) -> (InlineHint, InlineHint, TypePlanKind) {
    if tier == ExecTier::TableVm {
        let hint = ctx.table_inline_hint(tid);
        return (hint, hint, TypePlanKind::Choice(ChoicePlan::TableVm));
    }

    let header_fusion_bits = s1.choice_headers.remove(&tid).map(|(bits, idx)| {
        s1.diagnostics[idx].activated = true;
        bits
    });
    let outline_extensions = hot_path::should_outline_choice_extensions(
        c,
        tier,
        ctx.schedule.is_full_unroll,
        &ctx.schedule.reasons,
    );
    let sroa_split_arms = ctx.sroa_choices.get(&tid).cloned();
    let (dec_hint, enc_hint) = compute_choice_inline_hints(ctx, tid, c, tier, is_hot);
    (
        dec_hint,
        enc_hint,
        TypePlanKind::Choice(ChoicePlan::Codegen {
            header_fusion_bits,
            outline_extensions,
            sroa_split_arms,
        }),
    )
}

fn build_open_type_decision(
    ctx: &FinalizeCtx<'_>,
    tid: TypeId,
    ot: &OpenTypeModel,
    tier: ExecTier,
    is_hot: bool,
) -> (InlineHint, InlineHint, TypePlanKind) {
    let dispatch = ctx
        .schedule
        .open_type_dispatches
        .get(&tid)
        .copied()
        .unwrap_or_default();
    let (dec_hint, enc_hint) = if tier == ExecTier::Unrolled {
        let dec_h = if is_hot {
            InlineHint::Always
        } else {
            InlineHint::Normal
        };
        let enc_h = if ctx.ir.rule() == CodegenRule::Aper {
            dec_h
        } else {
            InlineHint::Normal
        };
        (dec_h, enc_h)
    } else {
        (InlineHint::Never, InlineHint::Never)
    };
    let mut in_place_arms = BTreeSet::new();
    if is_hot {
        for entry in &ot.entries {
            if ctx
                .schedule
                .reasons
                .get(&entry.concrete_tid)
                .is_some_and(|er| er.is_hot())
            {
                in_place_arms.insert(entry.key);
            }
        }
    }
    (
        dec_hint,
        enc_hint,
        TypePlanKind::KeyedOpenType(OpenTypePlan {
            dispatch,
            use_inline_reader: is_hot,
            in_place_arms,
        }),
    )
}

fn finalize_decisions(
    model: &DataModel,
    ir: &RuleIrView<'_>,
    config: &DecisionConfig,
    s1: &mut Stage1,
    schedule: &TierSchedule,
) -> CodecDecisions {
    let (mut active_elem_bw, mut active_seq_ofs) =
        activate_promoted_diagnostics(config, s1, schedule);
    let sroa_choices = collect_uper_sroa_choices(model, ir, config, schedule);

    let mut root_set: BTreeSet<TypeId> = BTreeSet::new();
    for &r in &model.roots {
        root_set.insert(r);
        root_set.insert(ir.resolve_alias(r));
    }
    let mut reg_window_seq_of_elems: BTreeSet<TypeId> = BTreeSet::new();
    if ir.rule() == CodegenRule::Uper && !config.is_pure_table() {
        for (tid, ltype) in model.active_types() {
            if let LogicalType::SeqOf(so) = ltype
                && !active_seq_ofs.contains_key(&tid)
                && so.static_cap == 0
                && so.elem_storage == EdgeStorage::Inline
                && schedule.tiers.get(&so.elem_concrete) == Some(&ExecTier::Unrolled)
            {
                reg_window_seq_of_elems.insert(so.elem_concrete);
            }
        }
    }
    let ctx = FinalizeCtx {
        model,
        ir,
        config,
        schedule,
        sroa_choices,
        root_set,
        reg_window_seq_of_elems,
    };

    let mut types: BTreeMap<TypeId, TypeDecision> = BTreeMap::new();
    for (tid, ltype) in model.active_types() {
        let tier = schedule.tiers[&tid];
        let r = schedule.reasons[&tid];
        let is_hot = r.is_hot();

        let (decode_inline, encode_inline, plan) = match ltype {
            LogicalType::Struct(s) => {
                let bw_methods = active_elem_bw.remove(&tid);
                build_struct_decision(&ctx, s1, tid, s, tier, r, bw_methods)
            }
            LogicalType::Choice(c) => build_choice_decision(&ctx, s1, tid, c, tier, is_hot),
            LogicalType::FlatIeContainer(_)
            | LogicalType::FlatChoiceExt(_)
            | LogicalType::FlatPduEnvelope(_) => {
                let hint = ctx.table_inline_hint(tid);
                (hint, hint, TypePlanKind::FlatTable)
            }
            LogicalType::Enum(e) => {
                let is_unit_enum = !e.extensible && e.root_count == 1;
                let hint = if is_unit_enum || is_hot {
                    InlineHint::Always
                } else {
                    InlineHint::Normal
                };
                (hint, hint, TypePlanKind::Enum(EnumPlan { is_unit_enum }))
            }
            LogicalType::SeqOf(_) => {
                let sd = active_seq_ofs.remove(&tid).unwrap_or(SeqOfDecision::Standard);
                (InlineHint::Normal, InlineHint::Normal, TypePlanKind::SeqOf(sd))
            }
            LogicalType::KeyedOpenType(ot) => {
                build_open_type_decision(&ctx, tid, ot, tier, is_hot)
            }
            LogicalType::Leaf(_)
            | LogicalType::FlatSingleIeList(_)
            | LogicalType::FlatEmptyExt
            | LogicalType::Alias { .. } => {
                (InlineHint::Normal, InlineHint::Normal, TypePlanKind::Leaf)
            }
        };

        types.insert(
            tid,
            TypeDecision {
                tier,
                reasons: r,
                decode_inline,
                encode_inline,
                plan,
            },
        );
    }

    // Pass 2 (UPER): plan two-level `RegWindowContainer` structs once every leaf
    // `RegWindowStruct`'s `emit_reg_window_methods` is finalized (independent of `TypeId` order).
    if ir.rule() == CodegenRule::Uper && !config.is_pure_table() {
        let reg_window_elems: BTreeMap<TypeId, RegWindowElemInfo> = types
            .iter()
            .filter_map(|(&tid, dec)| {
                dec.struct_plan()
                    .and_then(|sp| sp.emit_reg_window_methods)
                    .map(|info| (tid, info))
            })
            .collect();
        if !reg_window_elems.is_empty() {
            let seq_of_decs: BTreeMap<TypeId, SeqOfDecision> = types
                .iter()
                .filter_map(|(&tid, dec)| dec.seq_of_decision().cloned().map(|sd| (tid, sd)))
                .collect();
            let seq_of_refs: BTreeMap<TypeId, &SeqOfDecision> =
                seq_of_decs.iter().map(|(&k, v)| (k, v)).collect();
            let mut planned_containers: Vec<(TypeId, RegWindowContainerPlan)> = Vec::new();
            for (tid, ltype) in model.active_types() {
                let LogicalType::Struct(s) = ltype else {
                    continue;
                };
                let Some(dec) = types.get(&tid) else {
                    continue;
                };
                if dec.tier != ExecTier::Unrolled || !ctx.reg_window_seq_of_elems.contains(&tid) {
                    continue;
                }
                let Some(sp) = dec.struct_plan() else {
                    continue;
                };
                if sp.emit_reg_window_methods.is_some() {
                    continue;
                }
                let StructBodyPlan::Codegen {
                    segments, seq_opt, ..
                } = &sp.body
                else {
                    continue;
                };
                if let Some(plan) = seq_window::plan_reg_window_container(
                    model,
                    ir,
                    tid,
                    s,
                    segments,
                    &seq_opt.zero_bit_opts,
                    &seq_of_refs,
                    &reg_window_elems,
                ) {
                    planned_containers.push((tid, plan));
                }
            }
            for (tid, plan) in planned_containers {
                if let Some(dec) = types.get_mut(&tid) {
                    dec.decode_inline = InlineHint::Never;
                    dec.encode_inline = InlineHint::Never;
                    if let TypePlanKind::Struct(sp) = &mut dec.plan {
                        sp.reg_window_container = Some(Box::new(plan));
                    }
                }
            }
        }
    }

    CodecDecisions {
        types,
        api_allowlist: match config.api_export {
            ApiExportPolicy::All => None,
            ApiExportPolicy::Roots => Some(ctx.root_set),
        },
        diagnostics: core::mem::take(&mut s1.diagnostics),
    }
}
