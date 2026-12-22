//! Mandatory Phase 2 invariant verifier (`verify_decisions`).
//!
//! Runs automatically at the exit of [`crate::codegen::decide::decide_codegen`] to mechanically
//! prove every orthogonality, exclusivity, and mirroring contract before Phase 3 lowers anything.

use std::collections::BTreeSet;

use crate::codegen::decide::{CodecDecisions, ExecTier, SeqOfDecision, UnrollReason};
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

        // 1. Execution tier exclusivity checks.
        match dec.tier {
            ExecTier::TableVm => {
                if dec.reasons != UnrollReason::NONE {
                    return Err(CodegenError::InvalidIr(format!(
                        "Phase 2 invariant violated: TableVm TypeId({}) carries non-empty UnrollReason {:?}",
                        tid.as_u32(),
                        dec.reasons
                    )));
                }
                if !dec.fused_bit_windows.is_empty() || !dec.sparse_preambles.is_empty() {
                    return Err(CodegenError::InvalidIr(format!(
                        "Phase 2 invariant violated: TableVm TypeId({}) has unrolled bit_window/sparse_preamble ops",
                        tid.as_u32()
                    )));
                }
                if dec.sroa_split_arms.is_some() || dec.sroa_delegate_field.is_some() {
                    return Err(CodegenError::InvalidIr(format!(
                        "Phase 2 invariant violated: TableVm TypeId({}) has SROA split/delegate ops",
                        tid.as_u32()
                    )));
                }
            }
            ExecTier::FlatTable => {
                if !ltype.is_flat_nominal() && !matches!(ltype, LogicalType::Alias { .. }) {
                    return Err(CodegenError::InvalidIr(format!(
                        "Phase 2 invariant violated: non-flat TypeId({}) assigned ExecTier::FlatTable",
                        tid.as_u32()
                    )));
                }
                if dec.reasons != UnrollReason::NONE
                    || !dec.fused_bit_windows.is_empty()
                    || !dec.sparse_preambles.is_empty()
                    || !dec.table_bit_windows.is_empty()
                {
                    return Err(CodegenError::InvalidIr(format!(
                        "Phase 2 invariant violated: FlatTable TypeId({}) carries stale unroll/window state",
                        tid.as_u32()
                    )));
                }
            }
            ExecTier::ColdGen => {
                if dec.reasons != UnrollReason::NONE {
                    return Err(CodegenError::InvalidIr(format!(
                        "Phase 2 invariant violated: ColdGen TypeId({}) carries non-empty UnrollReason {:?}",
                        tid.as_u32(),
                        dec.reasons
                    )));
                }
                if !dec.table_bit_windows.is_empty() {
                    return Err(CodegenError::InvalidIr(format!(
                        "Phase 2 invariant violated: ColdGen TypeId({}) has table_bit_windows",
                        tid.as_u32()
                    )));
                }
            }
            ExecTier::Unrolled => {
                if !dec.table_bit_windows.is_empty() {
                    return Err(CodegenError::InvalidIr(format!(
                        "Phase 2 invariant violated: Unrolled TypeId({}) has table_bit_windows",
                        tid.as_u32()
                    )));
                }
                if dec.reasons.is_empty() {
                    return Err(CodegenError::InvalidIr(format!(
                        "Phase 2 invariant violated: Unrolled TypeId({}) has empty UnrollReason",
                        tid.as_u32()
                    )));
                }
            }
        }

        // 2. Member-range disjointness between FixedBitWindow and SparsePreamble on the same struct.
        if !dec.fused_bit_windows.is_empty() && !dec.sparse_preambles.is_empty() {
            let mut fused_members = BTreeSet::new();
            for run in &dec.fused_bit_windows {
                for off in run.member_start..run.member_start + run.member_count() {
                    fused_members.insert(off);
                }
            }
            for srun in &dec.sparse_preambles {
                for off in srun.member_start..srun.member_start + srun.member_count {
                    if fused_members.contains(&off) {
                        return Err(CodegenError::InvalidIr(format!(
                            "Phase 2 invariant violated: overlapping FixedBitWindow and SparsePreamble at member {off} of TypeId({})",
                            tid.as_u32()
                        )));
                    }
                }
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
    for (&seq_of_tid, seq_dec) in &decisions.seq_ofs {
        if let SeqOfDecision::BatchStruct(bs) = seq_dec {
            let elem_has_methods = decisions
                .types
                .get(&bs.elem_tid)
                .and_then(|d| d.emit_bit_window_methods.as_ref())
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
