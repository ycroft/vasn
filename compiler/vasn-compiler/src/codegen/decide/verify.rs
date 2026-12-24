//! Mandatory Phase 2 invariant verifier (`verify_decisions`).
//!
//! Runs automatically at the exit of [`crate::codegen::decide::decide_codegen`] to mechanically
//! prove every orthogonality, kind/tier alignment, canonical `SeqRootSegment` coverage, alias
//! mirroring, and `BatchStruct` pairing contract before Phase 3 lowers anything.

use vasn_ir::TypeId;

use crate::codegen::decide::{
    ChoicePlan, CodecDecisions, DecodePrefixItem, DecodePrefixTail, EncodePackItem, ExecTier,
    MAX_REG_WINDOW_ELEM_BITS, RegWindowItem, SeqCodegenOptPlan, SeqOfDecision, SeqRootSegment,
    StructBodyPlan, TypeDecision, TypePlanKind, UnrollReason,
};
use crate::codegen::model::{DataModel, LogicalType, StructModel};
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

        verify_tier_reason_consistency(tid, dec)?;
        verify_type_plan_alignment(tid, ltype, dec)?;
        verify_alias_mirroring(tid, ltype, dec, decisions)?;
    }

    verify_batch_struct_pairing(decisions)
}

fn verify_tier_reason_consistency(tid: TypeId, dec: &TypeDecision) -> Result<(), CodegenError> {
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
    Ok(())
}

fn verify_struct_segments(
    tid: TypeId,
    s: &StructModel,
    segments: &[SeqRootSegment],
) -> Result<(), CodegenError> {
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
    Ok(())
}

fn verify_seq_codegen_opts(
    tid: TypeId,
    s: &StructModel,
    segments: &[SeqRootSegment],
    seq_opt: &SeqCodegenOptPlan,
) -> Result<(), CodegenError> {
    let root_cnt = s.root_fields.len();

    // 2A: every zero-bit optional offset must refer to an optional root member.
    for &m_idx in seq_opt.zero_bit_opts.fields.keys() {
        if m_idx >= root_cnt || !s.root_fields[m_idx].has_preamble_bit {
            return Err(CodegenError::InvalidIr(format!(
                "Phase 2 invariant violated: ZeroBitOptSet member {m_idx} invalid on TypeId({})",
                tid.as_u32()
            )));
        }
    }

    // 2B: all-optional fast-skip mask must sit strictly inside `0..opt_root_count` with >= 2 bits.
    if let Some(fast_skip) = seq_opt.all_opt_fast_skip {
        let opt_cnt = s.opt_root_count;
        let out_of_range = opt_cnt < 64 && (fast_skip.payload_mask >> opt_cnt) != 0;
        if opt_cnt != root_cnt
            || !(2..=64).contains(&opt_cnt)
            || fast_skip.payload_mask.count_ones() < 2
            || out_of_range
        {
            return Err(CodegenError::InvalidIr(format!(
                "Phase 2 invariant violated: AllOptFastSkipPlan mask {:#x} invalid for opt_root_count={opt_cnt}/root_cnt={root_cnt} on TypeId({})",
                fast_skip.payload_mask,
                tid.as_u32()
            )));
        }
    }

    // 2C: UPER encode pack bounds (`consumed_segs <= segments.len()`, `1..=63` bits, disjoint masks).
    if let Some(pack) = &seq_opt.uper_encode_pack {
        if pack.consumed_segs > segments.len()
            || pack.max_total_bits == 0
            || pack.max_total_bits > 63
            || (pack.prefix_payload_mask & pack.rest_payload_mask) != 0
        {
            return Err(CodegenError::InvalidIr(format!(
                "Phase 2 invariant violated: UperEncodePackPlan invalid (consumed_segs={}/{}, max_total_bits={}) on TypeId({})",
                pack.consumed_segs,
                segments.len(),
                pack.max_total_bits,
                tid.as_u32()
            )));
        }
        for item in &pack.items {
            match item {
                EncodePackItem::FusedWindow { seg_idx, .. } => {
                    if *seg_idx >= pack.consumed_segs
                        || !matches!(segments[*seg_idx], SeqRootSegment::FusedBitWindow(_))
                    {
                        return Err(CodegenError::InvalidIr(format!(
                            "Phase 2 invariant violated: EncodePackItem::FusedWindow seg_idx={seg_idx} invalid on TypeId({})",
                            tid.as_u32()
                        )));
                    }
                }
                other => {
                    if other.member_offset().is_none_or(|m| m >= root_cnt) {
                        return Err(CodegenError::InvalidIr(format!(
                            "Phase 2 invariant violated: EncodePackItem member offset out of bounds on TypeId({})",
                            tid.as_u32()
                        )));
                    }
                }
            }
        }
        if let Some(tail) = &pack.tail_seq_of
            && tail.m_idx >= root_cnt
        {
            return Err(CodegenError::InvalidIr(format!(
                "Phase 2 invariant violated: EncodePackSeqOfTail m_idx={} >= {root_cnt} on TypeId({})",
                tail.m_idx,
                tid.as_u32()
            )));
        }
    }

    // ColdOptOutline: all-optional non-extensible struct with tail-only heavy optional fields.
    if let Some(cold) = &seq_opt.cold_opt_outline {
        let opt_cnt = s.opt_root_count;
        if s.extensible
            || !s.ext_items.is_empty()
            || opt_cnt != root_cnt
            || !(2..=32).contains(&opt_cnt)
            || cold.cold_members.is_empty()
            || cold.first_cold_member == 0
            || cold.first_cold_member != cold.cold_members[0]
        {
            return Err(CodegenError::InvalidIr(format!(
                "Phase 2 invariant violated: ColdOptOutlinePlan header invalid on TypeId({})",
                tid.as_u32()
            )));
        }
        let mut expected_mask = 0u64;
        for (idx, &m_idx) in cold.cold_members.iter().enumerate() {
            if m_idx >= root_cnt
                || seq_opt.zero_bit_opts.contains(m_idx)
                || (idx > 0 && m_idx <= cold.cold_members[idx - 1])
            {
                return Err(CodegenError::InvalidIr(format!(
                    "Phase 2 invariant violated: ColdOptOutlinePlan member {m_idx} invalid on TypeId({})",
                    tid.as_u32()
                )));
            }
            expected_mask |= 1u64 << (opt_cnt - 1 - m_idx);
        }
        if expected_mask != cold.cold_opt_mask {
            return Err(CodegenError::InvalidIr(format!(
                "Phase 2 invariant violated: ColdOptOutlinePlan mask mismatch on TypeId({})",
                tid.as_u32()
            )));
        }
        for m_idx in cold.first_cold_member..root_cnt {
            if !cold.is_cold_member(m_idx) && !seq_opt.zero_bit_opts.contains(m_idx) {
                return Err(CodegenError::InvalidIr(format!(
                    "Phase 2 invariant violated: non-2A light member {m_idx} follows cold tail on TypeId({})",
                    tid.as_u32()
                )));
            }
        }
    }

    // 2D vs 2E mutual exclusion.
    if seq_opt.uper_decode_prefix.is_some() && seq_opt.uper_decode_window.is_some() {
        return Err(CodegenError::InvalidIr(format!(
            "Phase 2 invariant violated: both 2D uper_decode_prefix and 2E uper_decode_window active on TypeId({})",
            tid.as_u32()
        )));
    }

    // 2D: UPER decode prefix bounds (`consumed_segs <= segments.len()`, `1..=56` bits).
    if let Some(pref) = &seq_opt.uper_decode_prefix {
        if pref.consumed_segs > segments.len() || pref.prefix_bits == 0 || pref.prefix_bits > 56 {
            return Err(CodegenError::InvalidIr(format!(
                "Phase 2 invariant violated: UperDecodePrefixPlan invalid (consumed_segs={}/{}, prefix_bits={}) on TypeId({})",
                pref.consumed_segs,
                segments.len(),
                pref.prefix_bits,
                tid.as_u32()
            )));
        }
        for item in &pref.items {
            match *item {
                DecodePrefixItem::FusedWindow { seg_idx, bit_off } => {
                    if seg_idx >= pref.consumed_segs
                        || !matches!(segments[seg_idx], SeqRootSegment::FusedBitWindow(_))
                        || bit_off >= pref.prefix_bits
                    {
                        return Err(CodegenError::InvalidIr(format!(
                            "Phase 2 invariant violated: DecodePrefixItem::FusedWindow seg_idx={seg_idx} invalid on TypeId({})",
                            tid.as_u32()
                        )));
                    }
                }
                DecodePrefixItem::ZeroBitOpt { m_idx, .. }
                | DecodePrefixItem::UnitVal { m_idx, .. }
                | DecodePrefixItem::Bool { m_idx, .. }
                | DecodePrefixItem::FixedBitString { m_idx, .. }
                | DecodePrefixItem::ConstrainedInt { m_idx, .. }
                | DecodePrefixItem::NonExtEnum { m_idx, .. } => {
                    if m_idx >= root_cnt {
                        return Err(CodegenError::InvalidIr(format!(
                            "Phase 2 invariant violated: DecodePrefixItem m_idx={m_idx} >= {root_cnt} on TypeId({})",
                            tid.as_u32()
                        )));
                    }
                }
            }
        }
        match pref.tail {
            Some(DecodePrefixTail::ExtEnum {
                m_idx, root_bits, ..
            }) if m_idx >= root_cnt || pref.prefix_bits + 1 + root_bits > 56 => {
                return Err(CodegenError::InvalidIr(format!(
                    "Phase 2 invariant violated: DecodePrefixTail::ExtEnum invalid on TypeId({})",
                    tid.as_u32()
                )));
            }
            Some(DecodePrefixTail::SeqOfLen {
                m_idx,
                bit_off,
                len_bits,
                ..
            }) if m_idx >= root_cnt || bit_off + len_bits > pref.prefix_bits => {
                return Err(CodegenError::InvalidIr(format!(
                    "Phase 2 invariant violated: DecodePrefixTail::SeqOfLen invalid on TypeId({})",
                    tid.as_u32()
                )));
            }
            _ => {}
        }
    }

    // 2E: UPER single-refill register-window decode bounds (`1..=56` max_bits).
    if let Some(win) = &seq_opt.uper_decode_window {
        if win.consumed_segs > segments.len()
            || win.max_bits == 0
            || win.max_bits > 56
            || win.min_bits > win.max_bits
        {
            return Err(CodegenError::InvalidIr(format!(
                "Phase 2 invariant violated: UperDecodeWindowPlan invalid (consumed_segs={}/{}, bits={}..={}) on TypeId({})",
                win.consumed_segs,
                segments.len(),
                win.min_bits,
                win.max_bits,
                tid.as_u32()
            )));
        }
        for item in &win.items {
            match item {
                RegWindowItem::FusedWindow { seg_idx, .. } => {
                    if *seg_idx >= win.consumed_segs
                        || !matches!(segments[*seg_idx], SeqRootSegment::FusedBitWindow(_))
                    {
                        return Err(CodegenError::InvalidIr(format!(
                            "Phase 2 invariant violated: RegWindowItem::FusedWindow seg_idx={seg_idx} invalid on TypeId({})",
                            tid.as_u32()
                        )));
                    }
                }
                other => {
                    if other.member_offset().is_none_or(|m| m >= root_cnt) {
                        return Err(CodegenError::InvalidIr(format!(
                            "Phase 2 invariant violated: RegWindowItem member offset out of bounds on TypeId({})",
                            tid.as_u32()
                        )));
                    }
                }
            }
        }
        if let Some(tail) = &win.tail_seq_of
            && (tail.m_idx >= root_cnt || tail.len_bits == 0 || tail.len_bits > win.max_bits)
        {
            return Err(CodegenError::InvalidIr(format!(
                "Phase 2 invariant violated: DecodeWindowSeqOfTail invalid on TypeId({})",
                tid.as_u32()
            )));
        }
    }

    Ok(())
}

fn verify_type_plan_alignment(
    tid: TypeId,
    ltype: &LogicalType,
    dec: &TypeDecision,
) -> Result<(), CodegenError> {
    match (ltype, &dec.plan) {
        (LogicalType::Struct(s), TypePlanKind::Struct(sp)) => match (&dec.tier, &sp.body) {
            (ExecTier::TableVm, StructBodyPlan::TableVm { .. }) => {
                if sp.emit_reg_window_methods.is_some() {
                    return Err(CodegenError::InvalidIr(format!(
                        "Phase 2 invariant violated: TableVm Struct TypeId({}) carries emit_reg_window_methods",
                        tid.as_u32()
                    )));
                }
                Ok(())
            }
            (
                ExecTier::ColdGen | ExecTier::Unrolled,
                StructBodyPlan::Codegen {
                    segments, seq_opt, ..
                },
            ) => {
                verify_struct_segments(tid, s, segments)?;
                verify_seq_codegen_opts(tid, s, segments, seq_opt)?;
                if let Some(info) = sp.emit_reg_window_methods {
                    let valid = dec.tier == ExecTier::Unrolled
                        && !s.extensible
                        && s.ext_items.is_empty()
                        && info.min_bits >= 1
                        && info.max_bits <= MAX_REG_WINDOW_ELEM_BITS
                        && (info.min_bits as u32) <= info.max_bits
                        && seq_opt
                            .uper_decode_window
                            .as_ref()
                            .is_some_and(|w| w.consumed_segs == segments.len() && w.tail_seq_of.is_none())
                        && seq_opt
                            .uper_encode_pack
                            .as_ref()
                            .is_some_and(|p| p.consumed_segs == segments.len() && p.tail_seq_of.is_none());
                    if !valid {
                        return Err(CodegenError::InvalidIr(format!(
                            "Phase 2 invariant violated: invalid emit_reg_window_methods on TypeId({})",
                            tid.as_u32()
                        )));
                    }
                }
                Ok(())
            }
            _ => Err(CodegenError::InvalidIr(format!(
                "Phase 2 invariant violated: Struct TypeId({}) tier {:?} mismatches StructBodyPlan",
                tid.as_u32(),
                dec.tier
            ))),
        },
        (LogicalType::Choice(_), TypePlanKind::Choice(cp)) => match (&dec.tier, cp) {
            (ExecTier::TableVm, ChoicePlan::TableVm)
            | (ExecTier::ColdGen | ExecTier::Unrolled, ChoicePlan::Codegen { .. }) => Ok(()),
            _ => Err(CodegenError::InvalidIr(format!(
                "Phase 2 invariant violated: Choice TypeId({}) tier {:?} mismatches ChoicePlan",
                tid.as_u32(),
                dec.tier
            ))),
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
        ) => Ok(()),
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
            Ok(())
        }
        _ => Err(CodegenError::InvalidIr(format!(
            "Phase 2 invariant violated: TypeId({}) TypePlanKind mismatches LogicalType",
            tid.as_u32()
        ))),
    }
}

fn verify_alias_mirroring(
    tid: TypeId,
    ltype: &LogicalType,
    dec: &TypeDecision,
    decisions: &CodecDecisions,
) -> Result<(), CodegenError> {
    if let LogicalType::Alias { concrete, .. } = ltype
        && *concrete != tid
        && let Some(target_dec) = decisions.types.get(concrete)
        && (dec.tier != target_dec.tier || dec.reasons != target_dec.reasons)
    {
        return Err(CodegenError::InvalidIr(format!(
            "Phase 2 invariant violated: Alias TypeId({}) tier/reasons diverge from concrete TypeId({})",
            tid.as_u32(),
            concrete.as_u32()
        )));
    }
    Ok(())
}

fn verify_batch_struct_pairing(decisions: &CodecDecisions) -> Result<(), CodegenError> {
    for (seq_of_tid, seq_dec) in decisions.seq_of_decisions() {
        if let SeqOfDecision::BatchStruct(bs) = seq_dec {
            let elem_has_methods = decisions
                .types
                .get(&bs.elem_tid)
                .and_then(TypeDecision::emit_bit_window_methods)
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
