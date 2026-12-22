//! UPER pure-register SROA analysis (`choice_sroa_split_arms`, `seq_sroa_delegate_field`,
//! `is_pure_leaf_uper_seq`) — moved cleanly out of Phase 4 (`rust_uper/choice.rs`) into Phase 2
//! where final `ExecTier`s are already resolved.

use std::collections::BTreeMap;

use vasn_ir::TypeId;

use crate::codegen::decide::ExecTier;
use crate::codegen::decide::cost_model::CostModel;
use crate::codegen::ir_view::RuleIrView;
use crate::codegen::model::{DataModel, EdgeStorage, LogicalType};
use crate::codegen::profile::CodegenRule;

/// Returns `true` if `tid` is a tiny non-extensible leaf `SEQUENCE`/`SET` whose root members are
/// exclusively UPER inline scalar bitfield primitives (eligible for `#[inline(always)]` encode).
pub(crate) fn is_pure_leaf_uper_seq(
    model: &DataModel,
    ir: &RuleIrView<'_>,
    tiers: &BTreeMap<TypeId, ExecTier>,
    cost: &CostModel,
    tid: TypeId,
) -> bool {
    if ir.rule() != CodegenRule::Uper
        || model.is_recursive(tid)
        || tiers.get(&tid) == Some(&ExecTier::TableVm)
    {
        return false;
    }
    let Some(LogicalType::Struct(s)) = model.logical_type(tid) else {
        return false;
    };
    if s.extensible
        || !s.ext_items.is_empty()
        || s.root_fields.len() > cost.max_inline_always_seq_fields
    {
        return false;
    }
    for f in &s.root_fields {
        if f.storage == EdgeStorage::BoxedRef
            || f.keyed_open_type.is_some()
            || !ir.is_uper_pure_leaf_prim(f.concrete_tid)
        {
            return false;
        }
    }
    true
}

/// Returns `true` if encoding `raw_tid` in UPER uses only inline fixed-bitfield writes with zero
/// `&mut BitWriter` escapes (enabling full LLVM register SROA).
fn is_pure_uper_bitwriter_type(
    model: &DataModel,
    ir: &RuleIrView<'_>,
    tiers: &BTreeMap<TypeId, ExecTier>,
    promoted_unrolled: &BTreeMap<TypeId, bool>,
    cost: &CostModel,
    raw_tid: TypeId,
    depth: usize,
) -> bool {
    if depth > cost.max_sroa_analysis_depth {
        return false;
    }
    let tid = ir.resolve_alias(raw_tid);
    if tiers.get(&tid) == Some(&ExecTier::TableVm)
        || !promoted_unrolled.get(&tid).copied().unwrap_or(false)
        || model.is_recursive(tid)
    {
        return false;
    }
    match model.logical_type(tid) {
        Some(LogicalType::Leaf(_) | LogicalType::Enum(_)) => ir.is_uper_pure_leaf_prim(tid),
        Some(LogicalType::Struct(s)) => {
            if s.extensible
                || !s.ext_items.is_empty()
                || s.root_fields.len() > cost.max_inline_always_seq_fields
            {
                return false;
            }
            for f in &s.root_fields {
                if f.storage == EdgeStorage::BoxedRef || f.keyed_open_type.is_some() {
                    return false;
                }
                if !is_pure_uper_bitwriter_type(
                    model,
                    ir,
                    tiers,
                    promoted_unrolled,
                    cost,
                    f.type_id,
                    depth + 1,
                ) {
                    return false;
                }
            }
            true
        }
        Some(LogicalType::Choice(c)) => {
            if c.extensible
                || !c.ext_arms.is_empty()
                || c.root_arms.is_empty()
                || c.root_arms.len() > cost.max_inline_always_seq_fields
            {
                return false;
            }
            for arm in &c.root_arms {
                if arm.storage == EdgeStorage::BoxedRef {
                    return false;
                }
                if !is_pure_uper_bitwriter_type(
                    model,
                    ir,
                    tiers,
                    promoted_unrolled,
                    cost,
                    arm.type_id,
                    depth + 1,
                ) {
                    return false;
                }
            }
            true
        }
        _ => false,
    }
}

/// Returns `Some(pure_arm_offsets)` if an `Unrolled` UPER `CHOICE` mixes at least one pure-register
/// arm with at least one heavy/escaping arm (or extension), triggering split `encode_pdu` /
/// `__encode_pdu_slow` emission.
pub(crate) fn choice_sroa_split_arms(
    model: &DataModel,
    ir: &RuleIrView<'_>,
    tiers: &BTreeMap<TypeId, ExecTier>,
    promoted_unrolled: &BTreeMap<TypeId, bool>,
    cost: &CostModel,
    tid: TypeId,
) -> Option<Vec<usize>> {
    if ir.rule() != CodegenRule::Uper
        || tiers.get(&tid) != Some(&ExecTier::Unrolled)
        || model.is_recursive(tid)
    {
        return None;
    }
    let LogicalType::Choice(c) = model.logical_type(tid)? else {
        return None;
    };
    if c.root_arms.is_empty() {
        return None;
    }
    let mut pure_arms = Vec::new();
    let mut non_pure_cnt = usize::from(c.extensible);
    for arm in &c.root_arms {
        if arm.storage != EdgeStorage::BoxedRef
            && is_pure_uper_bitwriter_type(
                model,
                ir,
                tiers,
                promoted_unrolled,
                cost,
                arm.type_id,
                0,
            )
        {
            pure_arms.push(arm.member_offset);
        } else {
            non_pure_cnt += 1;
        }
    }
    if !pure_arms.is_empty() && non_pure_cnt > 0 {
        Some(pure_arms)
    } else {
        None
    }
}

/// Returns `Some(0)` if `tid` is an `Unrolled` non-extensible single-mandatory-field wrapper
/// `SEQUENCE`/`SET` whose sole field is a split-`encode_pdu` `CHOICE` (or another such wrapper).
pub(crate) fn seq_sroa_delegate_field(
    model: &DataModel,
    ir: &RuleIrView<'_>,
    tiers: &BTreeMap<TypeId, ExecTier>,
    sroa_choices: &BTreeMap<TypeId, Vec<usize>>,
    cost: &CostModel,
    tid: TypeId,
) -> Option<usize> {
    if ir.rule() != CodegenRule::Uper {
        return None;
    }
    seq_sroa_delegate_inner(model, tiers, sroa_choices, cost, tid, 0)
}

fn seq_sroa_delegate_inner(
    model: &DataModel,
    tiers: &BTreeMap<TypeId, ExecTier>,
    sroa_choices: &BTreeMap<TypeId, Vec<usize>>,
    cost: &CostModel,
    tid: TypeId,
    depth: usize,
) -> Option<usize> {
    if depth > cost.max_sroa_wrapper_depth
        || tiers.get(&tid) != Some(&ExecTier::Unrolled)
        || model.is_recursive(tid)
    {
        return None;
    }
    let LogicalType::Struct(s) = model.logical_type(tid)? else {
        return None;
    };
    if s.extensible || !s.ext_items.is_empty() || s.root_fields.len() != 1 {
        return None;
    }
    let f0 = &s.root_fields[0];
    if f0.has_preamble_bit || f0.storage == EdgeStorage::BoxedRef || f0.keyed_open_type.is_some() {
        return None;
    }
    if sroa_choices.contains_key(&f0.concrete_tid)
        || seq_sroa_delegate_inner(
            model,
            tiers,
            sroa_choices,
            cost,
            f0.concrete_tid,
            depth + 1,
        )
        .is_some()
    {
        Some(0)
    } else {
        None
    }
}
