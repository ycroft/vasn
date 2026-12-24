//! Phase 2 structural capability checks, `--hot` seed resolution / bounded BFS propagation,
//! keyed `OpenType` dispatch classification, and `#[cold]` extension outlining policies.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use vasn_ir::TypeId;

use crate::codegen::decide::types::{DecisionConfig, ExecTier, OpenTypeDispatch, UnrollReason};
use crate::codegen::ir_view::RuleIrView;
use crate::codegen::model::{
    ChoiceModel, DataModel, EdgeStorage, ExtItemModel, FieldModel, LogicalType, StructModel,
};
use crate::codegen::profile::CodegenError;

/// Returns `true` if a keyed `OpenType` field `f` in `s` can be lowered directly to Table VM
/// `FieldStorageKind::KeyedOpenType` (`IocTableLayout`).
pub(crate) fn can_table_keyed_open_type_member(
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
pub(crate) fn can_struct_use_table_vm(ir: &RuleIrView<'_>, s: &StructModel) -> bool {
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
/// Enforced unconditionally across all [`UnrollPolicy`](crate::codegen::profile::UnrollPolicy)
/// settings (including `All`):
/// - Empty `hot_types` succeeds immediately (even without `DebugMeta`);
/// - Non-empty `hot_types` without `DebugMeta` returns [`CodegenError::InvalidConfig`];
/// - Names that exist in `model.reachable` and were suppressed by `--flatten-protocol-ie` are
///   gracefully skipped so shared profiles work identically with flattening on or off;
/// - Names absent from the schema or unreachable from the configured roots return
///   [`CodegenError::UnknownHotType`].
pub(crate) fn resolve_hot_seed_types(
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
pub(crate) fn propagate_hot_paths(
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

/// Computes orthogonal Table-IOC vs unrolled-codec dispatch flags for every active `KeyedOpenType`.
pub(crate) fn compute_open_type_dispatches(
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

/// Returns `true` if `Unrolled` `SEQUENCE`/`SET` extensions should be outlined into `#[cold]`.
///
/// Only extensions referencing an explicitly `--hot` (`UnrollReason::HOT`) subtype stay inline;
/// `UnrollReason::AUTO` subtypes keep cold extension outlining so automatic promotions never bloat
/// hot root codecs with cold Rel-9..17 extension blocks.
pub(crate) fn should_outline_struct_extensions(
    s: &StructModel,
    tier: ExecTier,
    is_full_unroll: bool,
    reasons: &BTreeMap<TypeId, UnrollReason>,
) -> bool {
    if tier != ExecTier::Unrolled {
        return false;
    }
    if is_full_unroll {
        return true;
    }
    for item in &s.ext_items {
        let fields: &[FieldModel] = match item {
            ExtItemModel::Standalone(f) => core::slice::from_ref(f),
            ExtItemModel::Group { fields, .. } => fields.as_slice(),
        };
        for f in fields {
            if reasons.get(&f.concrete_tid).is_some_and(|r| r.is_hot()) {
                return false;
            }
        }
    }
    true
}

/// Returns `true` if `Unrolled` `CHOICE` extensions should be outlined into `#[cold]`.
///
/// Only extension arms referencing an explicitly `--hot` (`UnrollReason::HOT`) subtype stay inline.
pub(crate) fn should_outline_choice_extensions(
    c: &ChoiceModel,
    tier: ExecTier,
    is_full_unroll: bool,
    reasons: &BTreeMap<TypeId, UnrollReason>,
) -> bool {
    if tier != ExecTier::Unrolled {
        return false;
    }
    if is_full_unroll {
        return true;
    }
    for arm in &c.ext_arms {
        if reasons.get(&arm.concrete_tid).is_some_and(|r| r.is_hot()) {
            return false;
        }
    }
    true
}
