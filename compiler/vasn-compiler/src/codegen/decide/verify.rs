//! Mandatory Phase 2 invariant verifier (`verify_decisions`).
//!
//! Runs automatically at the exit of [`crate::codegen::decide::decide_codegen`] to mechanically
//! prove every orthogonality, kind/tier alignment, canonical `SeqRootSegment` coverage, alias
//! mirroring, and `BatchStruct` pairing contract before Phase 3 lowers anything.

use crate::codegen::decide::{
    ChoicePlan, CodecDecisions, ExecTier, SeqOfDecision, StructBodyPlan, TypePlanKind, UnrollReason,
};
use crate::codegen::model::{DataModel, LogicalType};
use crate::codegen::profile::CodegenError;

/// Verifies all Phase 2 structural & orthogonality invariants over `model` and `decisions`.
pub fn verify_decisions(
    model: &DataModel,
    decisions: &CodecDecisions,
) -> Result<(), CodegenError> {
    for (tid, ltype) in model.active_types() {
        let Some(dec) = decisions.types.get(&tid) else {
            return Err(CodegenError::InvalidIr(format!(
                "Phase 2 invariant violated: missing TypeDecision for active TypeId({})",
                tid.as_u32()
            )));
        };

        // 1. Execution tier vs `UnrollReason` consistency.
        match dec.tier {
            ExecTier::TableVm | ExecTier::ColdGen => {
                if dec.reasons != UnrollReason::NONE {
                    return Err(CodegenError::InvalidIr(format!(
                        "Phase 2 invariant violated: {:?} TypeId({}) carries non-empty UnrollReason {:?}",
                        dec.tier,
                        tid.as_u32(),
                        dec.reasons
                    )));
                }
            }
            ExecTier::Unrolled => {
                if dec.reasons.is_empty() {
                    return Err(CodegenError::InvalidIr(format!(
                        "Phase 2 invariant violated: Unrolled TypeId({}) has empty UnrollReason",
                        tid.as_u32()
                    )));
                }
            }
        }

        // 2. Structural alignment between `LogicalType`, `ExecTier`, and `TypePlanKind`.
        match (ltype, &dec.plan) {
            (LogicalType::Struct(s), TypePlanKind::Struct(sp)) => match (&dec.tier, &sp.body) {
                (ExecTier::TableVm, StructBodyPlan::TableVm { .. }) => {}
                (
                    ExecTier::ColdGen | ExecTier::Unrolled,
                    StructBodyPlan::Codegen { segments, .. },
                ) => {
                    // Canonical segment stream must partition `0..s.root_fields.len()` with zero
                    // gaps and zero overlaps.
                    let mut cursor = 0usize;
                    for seg in segments {
                        let start = seg.member_start();
                        let count = seg.member_count();
                        if count == 0 || start != cursor {
                            return Err(CodegenError::InvalidIr(format!(
                                "Phase 2 invariant violated: non-contiguous SeqRootSegment (start={start}, count={count}, expected={cursor}) on TypeId({})",
                                tid.as_u32()
                            )));
                        }
                        cursor += count;
                    }
                    if cursor != s.root_fields.len() {
                        return Err(CodegenError::InvalidIr(format!(
                            "Phase 2 invariant violated: SeqRootSegment coverage {cursor} != root_fields.len() {} on TypeId({})",
                            s.root_fields.len(),
                            tid.as_u32()
                        )));
                    }
                }
                _ => {
                    return Err(CodegenError::InvalidIr(format!(
                        "Phase 2 invariant violated: Struct TypeId({}) tier {:?} mismatches StructBodyPlan",
                        tid.as_u32(),
                        dec.tier
                    )));
                }
            },
            (LogicalType::Choice(_), TypePlanKind::Choice(cp)) => match (&dec.tier, cp) {
                (ExecTier::TableVm, ChoicePlan::TableVm)
                | (ExecTier::ColdGen | ExecTier::Unrolled, ChoicePlan::Codegen { .. }) => {}
                _ => {
                    return Err(CodegenError::InvalidIr(format!(
                        "Phase 2 invariant violated: Choice TypeId({}) tier {:?} mismatches ChoicePlan",
                        tid.as_u32(),
                        dec.tier
                    )));
                }
            },
            (LogicalType::Enum(_), TypePlanKind::Enum(_))
            | (LogicalType::SeqOf(_), TypePlanKind::SeqOf(_))
            | (LogicalType::KeyedOpenType(_), TypePlanKind::KeyedOpenType(_))
            | (
                LogicalType::Leaf(_)
                | LogicalType::FlatSingleIeList(_)
                | LogicalType::FlatEmptyExt
                | LogicalType::Alias { .. },
                TypePlanKind::Leaf,
            ) => {}
            (
                LogicalType::FlatIeContainer(_)
                | LogicalType::FlatChoiceExt(_)
                | LogicalType::FlatPduEnvelope(_),
                TypePlanKind::FlatTable,
            ) => {
                if dec.tier != ExecTier::TableVm {
                    return Err(CodegenError::InvalidIr(format!(
                        "Phase 2 invariant violated: FlatTable TypeId({}) assigned non-TableVm tier {:?}",
                        tid.as_u32(),
                        dec.tier
                    )));
                }
            }
            _ => {
                return Err(CodegenError::InvalidIr(format!(
                    "Phase 2 invariant violated: TypeId({}) TypePlanKind mismatches LogicalType",
                    tid.as_u32()
                )));
            }
        }

        // 3. Alias mirroring consistency (runs strictly after all promotions/constraints).
        if let LogicalType::Alias { concrete, .. } = ltype {
            if *concrete != tid {
                if let Some(target_dec) = decisions.types.get(concrete) {
                    if dec.tier != target_dec.tier || dec.reasons != target_dec.reasons {
                        return Err(CodegenError::InvalidIr(format!(
                            "Phase 2 invariant violated: Alias TypeId({}) tier/reasons diverge from concrete TypeId({})",
                            tid.as_u32(),
                            concrete.as_u32()
                        )));
                    }
                }
            }
        }
    }

    // 4. Every activated BatchStruct must have paired `emit_bit_window_methods` on its element type.
    for (seq_of_tid, seq_dec) in decisions.seq_of_decisions() {
        if let SeqOfDecision::BatchStruct(bs) = seq_dec {
            let elem_has_methods = decisions
                .types
                .get(&bs.elem_tid)
                .and_then(crate::codegen::decide::TypeDecision::emit_bit_window_methods)
                .is_some();
            if !elem_has_methods {
                return Err(CodegenError::InvalidIr(format!(
                    "Phase 2 invariant violated: BatchStruct on TypeId({}) missing emit_bit_window_methods on elem TypeId({})",
                    seq_of_tid.as_u32(),
                    bs.elem_tid.as_u32()
                )));
            }
        }
    }

    Ok(())
}
