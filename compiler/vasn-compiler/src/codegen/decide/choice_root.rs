//! Phase 2 automatic `CHOICE` (P5) and bounded PDU root-envelope (P6) unrolling analysis.
//!
//! Eliminates high-frequency `TableVm` dispatch bounces across both UPER (e.g. LTE/NR RRC
//! `DL-DCCH-Message` / `UL-DCCH-Message` / `CHOICE { release NULL, setup T }` chains) and APER
//! (e.g. S1AP/X2AP top-level `PDU` & `Cause` `CHOICE`s) using strictly generic ASN.1 structural
//! rules governed by [`CostModel`] thresholds (zero protocol hardcoding).

use std::collections::{BTreeSet, VecDeque};

use vasn_ir::TypeId;

use crate::codegen::decide::cost_model::CostModel;
use crate::codegen::ir_view::RuleIrView;
use crate::codegen::model::{ChoiceModel, DataModel, EdgeStorage, LogicalType, StructModel};

/// Maximum body-struct hop depth once root-envelope BFS leaves the `CHOICE`/wrapper layer.
///
/// Covers `R8-IEs (0) -> RadioResourceConfigDedicated / MobilityControlInfo (1) -> MacMainConfig /
/// SpsConfig (2)` while naturally halting before deep late-release `nonCriticalExtension` tails.
const MAX_ROOT_BODY_HOPS: usize = 2;

/// Maximum total fields (root + outlined `#[cold]` extensions) allowed for a root-envelope body
/// struct (`RadioResourceConfigDedicated` and `MacMainConfig` have 4–7 hot root fields and ~18–21
/// cold Rel-9..17 extensions outlined into `#[cold]`).
const MAX_ROOT_BODY_TOTAL_FIELDS: usize = 32;

/// Maximum root fields for a zero-extension inline `CHOICE` root-arm `SEQUENCE` (e.g. `setup`
/// arm structs like `DrxConfigSetup`, `RlcConfigAm`, `CqiReportPeriodicSetup`) promoted via P5
/// without pulling in large extensible cold arm structs.
const MAX_CHOICE_ARM_ZERO_EXT_FIELDS: usize = 6;

/// Returns `Some(&ChoiceModel)` if `tid` is a non-recursive `CHOICE` eligible for automatic
/// unrolling under `cost.max_auto_choice_arms`.
pub(crate) fn is_auto_unrollable_choice<'m>(
    model: &'m DataModel,
    cost: &CostModel,
    tid: TypeId,
) -> Option<&'m ChoiceModel> {
    let max_arms = cost.max_auto_choice_arms;
    if max_arms == 0 || model.is_recursive(tid) {
        return None;
    }
    let LogicalType::Choice(c) = model.logical_type(tid)? else {
        return None;
    };
    if c.root_arms.is_empty()
        || c.root_arms.len() > max_arms
        || c.ext_arms.len() > max_arms
        || c.root_arms.len() + c.ext_arms.len() >= usize::from(u16::MAX)
    {
        return None;
    }
    Some(c)
}

/// Returns `true` if `s` is a shallow mandatory PDU wrapper `SEQUENCE` (`1..=2` non-extensible
/// mandatory root fields containing at least one inline `CHOICE` field, e.g. `DL-DCCH-Message`,
/// `RRCConnectionReconfiguration`).
fn is_pdu_envelope_wrapper(model: &DataModel, s: &StructModel) -> bool {
    if s.extensible || !s.ext_items.is_empty() || s.root_fields.is_empty() || s.root_fields.len() > 2
    {
        return false;
    }
    let mut has_inline_choice = false;
    for f in &s.root_fields {
        if f.has_preamble_bit || f.storage != EdgeStorage::Inline || f.keyed_open_type.is_some() {
            return false;
        }
        if matches!(model.logical_type(f.concrete_tid), Some(LogicalType::Choice(_))) {
            has_inline_choice = true;
        }
    }
    has_inline_choice
}

/// Returns `Some(&StructModel)` if `tid` is a compact non-recursive root-envelope body `SEQUENCE`
/// whose hot root field count fits within `cost.max_auto_root_struct_fields` (and total fields
/// including cold outlined extensions stay bounded by [`MAX_ROOT_BODY_TOTAL_FIELDS`]).
pub(crate) fn is_root_body_auto_struct<'m>(
    model: &'m DataModel,
    cost: &CostModel,
    tid: TypeId,
) -> Option<&'m StructModel> {
    let max_fields = cost.max_auto_root_struct_fields;
    if max_fields == 0 || model.is_recursive(tid) {
        return None;
    }
    let LogicalType::Struct(s) = model.logical_type(tid)? else {
        return None;
    };
    let total_cap = max_fields.saturating_mul(2).max(MAX_ROOT_BODY_TOTAL_FIELDS);
    if s.root_fields.is_empty()
        || s.root_fields.len() > max_fields
        || s.all_fields().count() > total_cap
    {
        return None;
    }
    Some(s)
}

/// Returns `true` if `tid` is a tiny zero-extension `SEQUENCE` (`1..=6` root fields, zero
/// extension items) suitable for P5 `CHOICE` root-arm promotion without cold BIN bloat.
fn is_tiny_zero_ext_arm_struct(model: &DataModel, cost: &CostModel, tid: TypeId) -> bool {
    let max_fields = cost
        .max_auto_root_struct_fields
        .min(MAX_CHOICE_ARM_ZERO_EXT_FIELDS);
    if max_fields == 0 || model.is_recursive(tid) {
        return false;
    }
    let Some(LogicalType::Struct(s)) = model.logical_type(tid) else {
        return false;
    };
    !s.root_fields.is_empty() && s.root_fields.len() <= max_fields && s.ext_items.is_empty()
}

/// Collects direct inline non-extension child `CHOICE`s referenced by a `Struct` (for P5
/// parent-cascaded `PromotionEdge`s so `Unrolled` structs never bounce back into `TableVm` on a
/// child `CHOICE`).
pub(crate) fn collect_struct_child_choices(
    model: &DataModel,
    cost: &CostModel,
    s: &StructModel,
) -> Vec<TypeId> {
    if cost.max_auto_choice_arms == 0 {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    for f in &s.root_fields {
        if f.storage != EdgeStorage::Inline || f.is_extension {
            continue;
        }
        let child = f.concrete_tid;
        if is_auto_unrollable_choice(model, cost, child).is_some() && seen.insert(child) {
            out.push(child);
        }
    }
    out
}

/// Collects direct inline root-arm targets of a `CHOICE` (`Choice` or tiny zero-extension `Struct`)
/// to cascade when the `CHOICE` itself is promoted in `Auto`.
///
/// Keeping P5 arm cascades strictly to `Choice` and tiny zero-extension `Struct`s prevents
/// unbounded cascades into large extensible cold arm structs (e.g. Rel-12..17 sidelink/PUR/NTN).
pub(crate) fn collect_choice_cascade_children(
    model: &DataModel,
    cost: &CostModel,
    c: &ChoiceModel,
) -> Vec<TypeId> {
    if cost.max_auto_choice_arms == 0 {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    for arm in &c.root_arms {
        if arm.storage != EdgeStorage::Inline {
            continue;
        }
        let child = arm.concrete_tid;
        let eligible = is_auto_unrollable_choice(model, cost, child).is_some()
            || is_tiny_zero_ext_arm_struct(model, cost, child);
        if eligible && seen.insert(child) {
            out.push(child);
        }
    }
    out
}

/// Collects small `CHOICE`s directly referenced as entries of an APER `FlatIeContainer` so high-
/// frequency flattened control-plane IEs (e.g. S1AP/X2AP `Cause`) avoid `decode_choice_into_trusted`
/// overhead while `FlatIeContainer` remains in `TableVm`.
pub(crate) fn collect_flat_container_small_choices(
    model: &DataModel,
    ir: &RuleIrView<'_>,
    cost: &CostModel,
) -> Vec<TypeId> {
    if cost.max_auto_choice_arms == 0 {
        return Vec::new();
    }
    let max_flat_arms = cost.max_auto_choice_arms.min(8);
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    for (_, ltype) in model.active_types() {
        let LogicalType::FlatIeContainer(fc) = ltype else {
            continue;
        };
        for entry in &fc.entries {
            let child = ir.resolve_alias(entry.target_tid);
            if let Some(c) = is_auto_unrollable_choice(model, cost, child) {
                if c.root_arms.len() <= max_flat_arms && seen.insert(child) {
                    out.push(child);
                }
            }
        }
    }
    out
}

/// Result of P6 bounded PDU root-envelope analysis for one exported root.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RootEnvelopePlan {
    pub root_tid: TypeId,
    pub promoted: Vec<TypeId>,
    pub choice_count: usize,
    pub struct_count: usize,
}

/// Returns `true` if `s` looks structurally like a chained optional-only release extension tail
/// (`opt_root_count == root_fields.len()`, `<= 2` root fields, no mandatory members) that would
/// otherwise pull cold multi-release `v890 -> v920 -> ... -> v1700` chains into `Auto`.
fn is_pure_optional_tail_chain(model: &DataModel, s: &StructModel) -> bool {
    if s.root_fields.is_empty()
        || s.root_fields.len() > 2
        || s.opt_root_count != s.root_fields.len()
    {
        return false;
    }
    // Check whether the last field points to another all-optional `Struct` (release tail pattern).
    let last = &s.root_fields[s.root_fields.len() - 1];
    matches!(
        model.logical_type(last.concrete_tid),
        Some(LogicalType::Struct(next))
            if !next.root_fields.is_empty() && next.opt_root_count == next.root_fields.len()
    )
}

/// Analyzes exported roots in `model.roots` for P6 bounded PDU root-envelope auto-unrolling.
///
/// Triggers strictly on:
/// - Root `CHOICE`s eligible under `cost.max_auto_choice_arms` (e.g. `S1AP-PDU`, `X2AP-PDU`);
/// - Root PDU wrapper `SEQUENCE`s (`1..=2` mandatory non-extensible fields containing an inline
///   `CHOICE`, e.g. `DL-DCCH-Message`, `UL-DCCH-Message`, `DL-CCCH-Message`).
pub(crate) fn analyze_root_envelopes(
    model: &DataModel,
    ir: &RuleIrView<'_>,
    cost: &CostModel,
) -> Vec<RootEnvelopePlan> {
    if cost.max_auto_root_envelope_depth == 0 || cost.max_auto_choice_arms == 0 {
        return Vec::new();
    }
    let mut plans = Vec::new();
    let mut seen_roots = BTreeSet::new();

    for &raw_root in &model.roots {
        let root = ir.resolve_alias(raw_root);
        if !seen_roots.insert(root) {
            continue;
        }
        if let Some(plan) = expand_single_root_envelope(model, cost, root) {
            plans.push(plan);
        }
    }

    plans
}

fn is_root_envelope_trigger(model: &DataModel, cost: &CostModel, root: TypeId) -> bool {
    match model.logical_type(root) {
        Some(LogicalType::Choice(_)) => is_auto_unrollable_choice(model, cost, root).is_some(),
        Some(LogicalType::Struct(s)) => {
            !model.is_recursive(root) && is_pdu_envelope_wrapper(model, s)
        }
        _ => false,
    }
}

fn expand_single_root_envelope(
    model: &DataModel,
    cost: &CostModel,
    root: TypeId,
) -> Option<RootEnvelopePlan> {
    if !is_root_envelope_trigger(model, cost, root) {
        return None;
    }

    let mut promoted = Vec::new();
    let mut seen = BTreeSet::new();
    let mut choice_count = 0usize;
    let mut struct_count = 0usize;
    // Queue entries: `(tid, env_depth, body_hops)`
    let mut queue: VecDeque<(TypeId, usize, usize)> = VecDeque::new();
    seen.insert(root);
    queue.push_back((root, 0, 0));

    while let Some((tid, env_depth, body_hops)) = queue.pop_front() {
        match model.logical_type(tid) {
            Some(LogicalType::Choice(c)) => {
                if is_auto_unrollable_choice(model, cost, tid).is_none() {
                    continue;
                }
                promoted.push(tid);
                choice_count += 1;
                if env_depth < cost.max_auto_root_envelope_depth {
                    enqueue_choice_arms(c, env_depth, body_hops, &mut seen, &mut queue);
                }
            }
            Some(LogicalType::Struct(s)) if !model.is_recursive(tid) => {
                if is_pdu_envelope_wrapper(model, s) {
                    promoted.push(tid);
                    struct_count += 1;
                    if env_depth < cost.max_auto_root_envelope_depth {
                        enqueue_wrapper_choices(model, s, env_depth, body_hops, &mut seen, &mut queue);
                    }
                } else if let Some(st) = is_root_body_auto_struct(model, cost, tid) {
                    if body_hops > 0 && is_pure_optional_tail_chain(model, st) {
                        continue;
                    }
                    promoted.push(tid);
                    struct_count += 1;
                    enqueue_root_body_children(
                        model, cost, st, env_depth, body_hops, &mut seen, &mut queue,
                    );
                }
            }
            _ => {}
        }
    }

    (!promoted.is_empty()).then_some(RootEnvelopePlan {
        root_tid: root,
        promoted,
        choice_count,
        struct_count,
    })
}

fn enqueue_choice_arms(
    c: &ChoiceModel,
    env_depth: usize,
    body_hops: usize,
    seen: &mut BTreeSet<TypeId>,
    queue: &mut VecDeque<(TypeId, usize, usize)>,
) {
    for arm in &c.root_arms {
        if arm.storage == EdgeStorage::Inline && seen.insert(arm.concrete_tid) {
            queue.push_back((arm.concrete_tid, env_depth + 1, body_hops));
        }
    }
}

fn enqueue_wrapper_choices(
    model: &DataModel,
    s: &StructModel,
    env_depth: usize,
    body_hops: usize,
    seen: &mut BTreeSet<TypeId>,
    queue: &mut VecDeque<(TypeId, usize, usize)>,
) {
    for f in &s.root_fields {
        if matches!(model.logical_type(f.concrete_tid), Some(LogicalType::Choice(_)))
            && seen.insert(f.concrete_tid)
        {
            queue.push_back((f.concrete_tid, env_depth + 1, body_hops));
        }
    }
}

fn enqueue_root_body_children(
    model: &DataModel,
    cost: &CostModel,
    st: &StructModel,
    env_depth: usize,
    body_hops: usize,
    seen: &mut BTreeSet<TypeId>,
    queue: &mut VecDeque<(TypeId, usize, usize)>,
) {
    for f in &st.root_fields {
        if f.storage != EdgeStorage::Inline || f.is_extension {
            continue;
        }
        let child = f.concrete_tid;
        match model.logical_type(child) {
            Some(LogicalType::Choice(_)) => {
                if is_auto_unrollable_choice(model, cost, child).is_some() && seen.insert(child) {
                    queue.push_back((child, env_depth + 1, body_hops));
                }
            }
            Some(LogicalType::Struct(cs))
                if body_hops < MAX_ROOT_BODY_HOPS
                    && is_root_body_auto_struct(model, cost, child).is_some()
                    && !is_pure_optional_tail_chain(model, cs)
                    && seen.insert(child) =>
            {
                queue.push_back((child, env_depth, body_hops + 1));
            }
            _ => {}
        }
    }
}
