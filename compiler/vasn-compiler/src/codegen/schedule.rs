//! Phase 3 — Emit-Mode Scheduling & Codegen Dispatch (`SchedulePlan`).
//!
//! Consumes the frozen Phase 1 [`DataModel`] and Phase 2 [`CodecOptPlan`] together with
//! [`CodegenConfig`] (`.vasn-profile` `unroll` policy, `hot` roots/depth, and `api_export`)
//! to decide:
//! - Per-type [`EmitMode`] (`Table` vs `Unrolled`) and monotonic [`UnrollReason`] (`AUTO | HOT`);
//! - Activation of `CodegenOnly` optimizations (`FixedBitWindow`, `BatchStruct`, `SparsePreamble`);
//! - Table VM eligibility (`table_eligible`, `table_eligible_choices`, `table_eligible_open_types`,
//!   `unrolled_open_types`);
//! - Public API export allowlist (`api_allowlist`) and internal codec dependency closure.
//!
//! Strictly enforces the first principle of `Table` mode: `OptDelivery::TableDriven` candidates
//! are pure `.rodata` descriptors and NEVER trigger automatic unrolling.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use vasn_ir::{EmitMode, IrTables, TypeId, TypeKind};

use crate::codegen::ir_query::{
    ioc_entries, open_type_ioc_set, resolve_alias, seq_member_open_type_key, table_ioc_key_kind,
};
use crate::codegen::model::{BoxEdge, DataModel};
use crate::codegen::opt::{
    BatchStructPlan, CodecOptPlan, FusedBitField, OptDelivery, OptPatternKind, SparsePreambleRun,
};
use crate::codegen::profile::{ApiExportPolicy, CodegenConfig, CodegenError, UnrollPolicy};

/// Zero-dependency bitflags describing why a reachable type was promoted to [`EmitMode::Unrolled`].
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct UnrollReason(u8);

impl UnrollReason {
    /// No unroll reason (remains in [`EmitMode::Table`]).
    pub const NONE: Self = Self(0);
    /// Promoted / activated via compiler automatic heuristic gain analysis (`unroll = auto`).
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

/// Phase 3 output: per-type emit mode schedule, activated `CodegenOnly` optimizations, Table VM
/// eligibility sets, and API export visibility.
#[derive(Clone, Debug)]
pub struct SchedulePlan {
    /// Assigned [`EmitMode`] (`Table` vs `Unrolled`) for each reachable [`TypeId`].
    pub emit_modes: BTreeMap<TypeId, EmitMode>,
    /// Monotonic [`UnrollReason`] bitflags explaining why each reachable [`TypeId`] was unrolled.
    pub unroll_reasons: BTreeMap<TypeId, UnrollReason>,
    /// `true` when `config.profile.unroll == UnrollPolicy::All` (Full-Unroll).
    pub forced_unrolled: bool,
    /// Activated `FixedBitWindow` runs `(start_member_offset, fields, total_bits)` per `SEQUENCE`/`SET`.
    pub fused_runs: BTreeMap<TypeId, Vec<(usize, Vec<FusedBitField>, u32)>>,
    /// Activated 2-layer `BatchStruct` plans keyed by `SEQUENCE OF`/`SET OF` [`TypeId`].
    pub batch_structs: BTreeMap<TypeId, BatchStructPlan>,
    /// Activated `BatchStruct` element `(stride_bits, fields)` keyed by concrete element `SEQUENCE`/`SET` [`TypeId`].
    pub batch_struct_elems: BTreeMap<TypeId, (u32, Vec<FusedBitField>)>,
    /// Activated 1-layer sparse `PreambleScan` runs keyed by `SEQUENCE`/`SET` [`TypeId`].
    pub sparse_preambles: BTreeMap<TypeId, Vec<SparsePreambleRun>>,
    /// `EmitMode::Table` `SEQUENCE`/`SET` types eligible for `table::decode_struct_trusted`.
    pub table_eligible: BTreeSet<TypeId>,
    /// `EmitMode::Table` `CHOICE` types eligible for `table::decode_choice_trusted`.
    pub table_eligible_choices: BTreeSet<TypeId>,
    /// Keyed `OpenType` enum types owned by at least one `table_eligible` `SEQUENCE`/`SET`
    /// (emitted as `#[repr(C, u16)]` with explicit discriminants and `Unknown`).
    pub table_eligible_open_types: BTreeSet<TypeId>,
    /// Keyed `OpenType` enum types referenced by at least one non-table (unrolled) `SEQUENCE`/`SET`
    /// or direct root (requiring unrolled `decode_with_key`/`encode` methods).
    pub unrolled_open_types: BTreeSet<TypeId>,
    /// Optional public `decode` / `encode` / `decode_pdu` / `encode_pdu` API allowlist.
    /// `None` exports public APIs on every reachable nominal type (default).
    pub api_allowlist: Option<BTreeSet<TypeId>>,
}

impl SchedulePlan {
    /// Returns `true` if `tid` is permitted to emit public `decode` / `encode` / `decode_pdu` /
    /// `encode_pdu` APIs under the configured [`ApiExportPolicy`].
    #[inline]
    pub fn is_api_exported(&self, tid: TypeId) -> bool {
        match &self.api_allowlist {
            None => true,
            Some(allowed) => allowed.contains(&tid),
        }
    }

    /// Returns the assigned [`EmitMode`] for `tid` (defaulting to `Table`).
    #[inline]
    pub fn emit_mode_of(&self, tid: TypeId) -> EmitMode {
        self.emit_modes.get(&tid).copied().unwrap_or(EmitMode::Table)
    }

    /// Returns the assigned [`UnrollReason`] bitflags for `tid` (defaulting to `NONE`).
    #[inline]
    pub fn reasons_of(&self, tid: TypeId) -> UnrollReason {
        self.unroll_reasons
            .get(&tid)
            .copied()
            .unwrap_or(UnrollReason::NONE)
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

    /// Returns the activated `FixedBitWindow` runs for `tid` (empty slice if none).
    #[inline]
    pub fn active_fused_runs_of(&self, tid: TypeId) -> &[(usize, Vec<FusedBitField>, u32)] {
        self.fused_runs.get(&tid).map_or(&[], Vec::as_slice)
    }

    /// Returns the activated `BatchStructPlan` for a `SEQUENCE OF`/`SET OF` `tid`, if any.
    #[inline]
    pub fn active_batch_struct_of(&self, tid: TypeId) -> Option<&BatchStructPlan> {
        self.batch_structs.get(&tid)
    }

    /// Returns `(stride_bits, fields)` if `tid` is the element `SEQUENCE`/`SET` of an activated
    /// `BatchStruct` `SEQUENCE OF`/`SET OF` (so `__from_bit_window` / `__to_bit_window` are emitted).
    #[inline]
    pub fn active_batch_struct_elem_of(&self, tid: TypeId) -> Option<&(u32, Vec<FusedBitField>)> {
        self.batch_struct_elems.get(&tid)
    }

    /// Returns the activated sparse `PreambleScan` runs for `tid` (empty slice if none).
    #[inline]
    pub fn active_sparse_preamble_runs_of(&self, tid: TypeId) -> &[SparsePreambleRun] {
        self.sparse_preambles.get(&tid).map_or(&[], Vec::as_slice)
    }

    /// Returns `true` if `tid` uses the shared `#[repr(C)]` `table::decode_struct_trusted` engine.
    #[inline]
    pub fn uses_table_engine(&self, tid: TypeId) -> bool {
        self.table_eligible.contains(&tid)
    }

    /// Returns `true` if `tid` is a Table-mode `CHOICE` executed via `table::decode_choice_trusted`.
    #[inline]
    pub fn uses_table_choice(&self, tid: TypeId) -> bool {
        self.table_eligible_choices.contains(&tid)
    }

    /// Returns `true` if `tid` is a keyed `OpenTypeEnum` emitted as `#[repr(C, u16)]` for Table IOC tables.
    #[inline]
    pub fn uses_table_open_type(&self, tid: TypeId) -> bool {
        self.table_eligible_open_types.contains(&tid)
    }

    /// Returns `true` if `tid` (a keyed `OpenTypeEnum`) still needs unrolled `decode_with_key`/`encode`.
    #[inline]
    pub fn needs_unrolled_open_type_codec(&self, tid: TypeId) -> bool {
        !self.table_eligible_open_types.contains(&tid) || self.unrolled_open_types.contains(&tid)
    }

    /// Returns `true` if `tid` (`SEQUENCE`/`SET`/`CHOICE`) should outline its extension branch into
    /// a `#[cold] #[inline(never)]` helper.
    ///
    /// Enabled when `tid` is `HOT`:
    /// - Under blanket `unroll = all` (`self.forced_unrolled == true`), always returns `true`
    ///   so root-path hot code keeps cold extension branches out-of-line.
    /// - Under normal hybrid planning (`self.forced_unrolled == false`), returns `false` if any
    ///   extension member/alternative itself has `HOT` or `AUTO` unrolling (preserving explicit
    ///   hot/SIMD extension branches from being forced `#[cold]`).
    pub fn should_outline_extensions(&self, tables: &IrTables<'_>, tid: TypeId) -> bool {
        if !self.is_hot(tid) {
            return false;
        }
        if self.forced_unrolled {
            return true;
        }
        let Some(desc) = tables.aper_type(tid) else {
            return false;
        };
        let start = desc.payload_start as usize;
        let root_cnt = usize::from(desc.payload_count);
        let ext_cnt = usize::from(desc.ext_count);
        if let Some(ext_members) =
            tables.members.get(start + root_cnt..start + root_cnt + ext_cnt)
        {
            for m in ext_members {
                let child = resolve_alias(tables, m.type_id);
                if self.is_hot(child) || self.is_auto_unrolled(child) {
                    return false;
                }
            }
        }
        true
    }
}

/// Runs Phase 3 scheduling over `tables`, frozen `model`, `opt`, and `config`.
pub fn schedule_codegen(
    tables: &IrTables<'_>,
    model: &DataModel,
    opt: &CodecOptPlan,
    config: &CodegenConfig,
) -> Result<SchedulePlan, CodegenError> {
    let (
        mut emit_modes,
        mut unroll_reasons,
        mut fused_runs,
        batch_structs,
        batch_struct_elems,
        mut sparse_preambles,
    ) = assign_emit_modes(tables, model, opt, config);

    // Flattened ProtocolIE nominal types always execute via `vasn_codec_aper::table::flat_ie`.
    if let Some(ref fp) = model.flat_ie {
        for &tid in fp
            .containers
            .keys()
            .chain(fp.choice_exts.keys())
            .chain(fp.pdu_envelopes.keys())
        {
            emit_modes.insert(tid, EmitMode::Table);
            unroll_reasons.insert(tid, UnrollReason::NONE);
            fused_runs.remove(&tid);
            sparse_preambles.remove(&tid);
        }
    }

    let mut table_eligible = compute_table_eligible(tables, model, &emit_modes);
    let mut table_eligible_choices = compute_table_eligible_choices(tables, model, &emit_modes);
    if let Some(ref fp) = model.flat_ie {
        table_eligible.retain(|t| !fp.is_suppressed(*t) && !fp.is_flat_nominal(*t));
        table_eligible_choices.retain(|t| !fp.is_suppressed(*t) && !fp.is_flat_nominal(*t));
    }

    let (mut table_eligible_open_types, mut unrolled_open_types) =
        compute_table_open_types(tables, &model.roots, &model.reachable, &table_eligible);
    if let Some(ref fp) = model.flat_ie {
        table_eligible_open_types.retain(|t| !fp.is_suppressed(*t));
        unrolled_open_types.retain(|t| !fp.is_suppressed(*t));
    }

    let api_allowlist = resolve_api_allowlist(tables, &model.roots, &config.profile.api_export)?;

    Ok(SchedulePlan {
        emit_modes,
        unroll_reasons,
        forced_unrolled: config.profile.unroll == UnrollPolicy::All,
        fused_runs,
        batch_structs,
        batch_struct_elems,
        sparse_preambles,
        table_eligible,
        table_eligible_choices,
        table_eligible_open_types,
        unrolled_open_types,
        api_allowlist,
    })
}

/// Returns `true` if a keyed `OpenType` member at `member_offset` in `seq_tid` can be lowered
/// directly to a Table-mode `FieldStorageKind::KeyedOpenType` (`IocTableLayout`).
pub fn can_table_keyed_open_type_member(
    tables: &IrTables<'_>,
    model: &DataModel,
    seq_tid: TypeId,
    member_offset: usize,
) -> bool {
    let Some((key_idx, sid)) = seq_member_open_type_key(tables, seq_tid, member_offset) else {
        return false;
    };
    let Some(desc) = tables.aper_type(seq_tid) else {
        return false;
    };
    let start = desc.payload_start as usize;
    let root_cnt = usize::from(desc.payload_count);
    if key_idx >= root_cnt {
        return false;
    }
    if model.is_boxed(seq_tid, BoxEdge::Member(member_offset))
        || model.is_boxed(seq_tid, BoxEdge::Member(key_idx))
    {
        return false;
    }
    let Some(key_m) = tables.members.get(start + key_idx) else {
        return false;
    };
    if key_m.has_preamble_bit() || table_ioc_key_kind(tables, key_m.type_id).is_none() {
        return false;
    }
    let Some(set) = tables.ioc.set(sid) else {
        return false;
    };
    if !set.is_extensible() {
        return false;
    }
    let entries = ioc_entries(tables, sid);
    !entries.is_empty() && entries.len() < usize::from(u16::MAX)
}

/// Returns `true` if `tid` is a `SEQUENCE`/`SET` that cannot use the shared `table::decode_struct_trusted`
/// engine even when assigned `EmitMode::Table` (narrow fallback: only if a keyed `OpenType`
/// depends on a non-scalar/optional/boxed/non-extensible key, or an extension group exceeds 255
/// optional preamble bits).
pub(crate) fn is_naturally_non_table_seq(
    tables: &IrTables<'_>,
    model: &DataModel,
    tid: TypeId,
) -> bool {
    let Some(desc) = tables.aper_type(tid) else {
        return false;
    };
    if !matches!(desc.type_kind(), Some(TypeKind::Sequence | TypeKind::Set)) {
        return false;
    }
    let start = desc.payload_start as usize;
    let root_count = usize::from(desc.payload_count);
    let total = root_count + usize::from(desc.ext_count);
    for idx in 0..total {
        if seq_member_open_type_key(tables, tid, idx).is_some()
            && !can_table_keyed_open_type_member(tables, model, tid, idx)
        {
            return true;
        }
    }
    if desc.ext_count > 0 {
        let mut group_opt_counts: BTreeMap<u16, usize> = BTreeMap::new();
        for idx in root_count..total {
            if let Some(m) = tables.members.get(start + idx) {
                if m.ext_group_idx != vasn_ir::NO_EXT_GROUP && m.has_preamble_bit() {
                    let cnt = group_opt_counts.entry(m.ext_group_idx).or_insert(0);
                    *cnt += 1;
                    if *cnt > usize::from(u8::MAX) {
                        return true;
                    }
                }
            }
        }
    }
    false
}

/// Propagates `HOT` specialization from `config.profile.hot_types` via BFS up to
/// `config.profile.hot_depth` along mandatory root `SEQUENCE`/`SET` members, `CHOICE` root
/// alternatives, `SEQUENCE OF`/`SET OF` elements, and small `OpenType` IOC sets (`<= 16` entries).
fn propagate_hot_paths(
    tables: &IrTables<'_>,
    config: &CodegenConfig,
    reachable: &[TypeId],
) -> BTreeSet<TypeId> {
    let mut hot_set = BTreeSet::new();
    if config.profile.hot_types.is_empty() {
        return hot_set;
    }

    let mut hot_seeds = Vec::new();
    if let Some(debug) = tables.debug {
        for &tid in reachable {
            if let Some(name) = debug.type_name(tid) {
                if config.profile.hot_types.iter().any(|h| h == name) {
                    hot_seeds.push(resolve_alias(tables, tid));
                }
            }
        }
    }

    let mut queue: VecDeque<(TypeId, u8)> = VecDeque::new();
    for seed in hot_seeds {
        if hot_set.insert(seed) {
            queue.push_back((seed, 0));
        }
    }

    while let Some((tid, depth)) = queue.pop_front() {
        if depth >= config.profile.hot_depth {
            continue;
        }
        let Some(desc) = tables.aper_type(tid) else {
            continue;
        };
        match desc.type_kind() {
            Some(TypeKind::Sequence | TypeKind::Set) => {
                // Propagate HOT ONLY along mandatory root members (keep optional & extension
                // subtrees cold in Table per AGENTS.md §3.2!).
                let start = desc.payload_start as usize;
                let root_cnt = usize::from(desc.payload_count);
                if let Some(members) = tables.members.get(start..start + root_cnt) {
                    for m in members {
                        if !m.has_preamble_bit() && !m.is_extension() {
                            let child = resolve_alias(tables, m.type_id);
                            if hot_set.insert(child) {
                                queue.push_back((child, depth + 1));
                            }
                        }
                    }
                }
            }
            Some(TypeKind::Choice) => {
                let start = desc.payload_start as usize;
                let root_cnt = usize::from(desc.payload_count);
                if let Some(members) = tables.members.get(start..start + root_cnt) {
                    for m in members {
                        let child = resolve_alias(tables, m.type_id);
                        if hot_set.insert(child) {
                            queue.push_back((child, depth + 1));
                        }
                    }
                }
            }
            Some(TypeKind::SequenceOf | TypeKind::SetOf) => {
                let elem = resolve_alias(tables, TypeId::new(desc.payload_start));
                if hot_set.insert(elem) {
                    queue.push_back((elem, depth + 1));
                }
            }
            Some(TypeKind::OpenType) => {
                // Propagate HOT into small IOC sets (e.g. per-message IE sets <= 16 entries);
                // large PDU-level IOC sets only specialize procedures explicitly marked hot!
                if let Some(sid) = open_type_ioc_set(tables, tid) {
                    let entries = ioc_entries(tables, sid);
                    if entries.len() <= 16 {
                        for (_, target) in entries {
                            let c = resolve_alias(tables, target);
                            if hot_set.insert(c) {
                                queue.push_back((c, depth + 1));
                            }
                        }
                    }
                }
            }
            _ => {}
        }
    }

    hot_set
}

type EmitModeAssign = (
    BTreeMap<TypeId, EmitMode>,
    BTreeMap<TypeId, UnrollReason>,
    BTreeMap<TypeId, Vec<(usize, Vec<FusedBitField>, u32)>>,
    BTreeMap<TypeId, BatchStructPlan>,
    BTreeMap<TypeId, (u32, Vec<FusedBitField>)>,
    BTreeMap<TypeId, Vec<SparsePreambleRun>>,
);

/// Monotonically merges `CodegenOnly` candidates (`AUTO`) and `.vasn-profile` `HOT` paths into
/// final `emit_modes`, `unroll_reasons`, and activated unrolled optimizations.
fn assign_emit_modes(
    tables: &IrTables<'_>,
    model: &DataModel,
    opt: &CodecOptPlan,
    config: &CodegenConfig,
) -> EmitModeAssign {
    let mut emit_modes = BTreeMap::new();
    let mut unroll_reasons = BTreeMap::new();
    let mut fused_runs = BTreeMap::new();
    let mut batch_structs = BTreeMap::new();
    let mut batch_struct_elems = BTreeMap::new();
    let mut sparse_preambles = BTreeMap::new();

    // Pure Table configuration (`unroll == UnrollPolicy::None && hot_types.is_empty()`):
    // zero unrolled types, zero `CodegenOnly` activations (all `TableDriven` optimizations still fire!).
    if config.profile.is_pure_table() {
        for &tid in &model.reachable {
            emit_modes.insert(tid, EmitMode::Table);
            unroll_reasons.insert(tid, UnrollReason::NONE);
        }
        return (
            emit_modes,
            unroll_reasons,
            fused_runs,
            batch_structs,
            batch_struct_elems,
            sparse_preambles,
        );
    }

    // Full-Unroll mode (`unroll == UnrollPolicy::All`): every reachable type is HOT, and every
    // recognized `CodegenOnly` optimization activates.
    if config.profile.unroll == UnrollPolicy::All {
        for &tid in &model.reachable {
            emit_modes.insert(tid, EmitMode::Unrolled);
            unroll_reasons.insert(tid, UnrollReason::HOT);
        }
        for c in &opt.candidates {
            if c.delivery != OptDelivery::CodegenOnly {
                continue;
            }
            for &t in &c.required_unroll {
                let prev = unroll_reasons
                    .get(&t)
                    .copied()
                    .unwrap_or(UnrollReason::HOT);
                unroll_reasons.insert(t, prev.union(UnrollReason::AUTO));
            }
            match &c.kind {
                OptPatternKind::FixedBitWindow { runs, .. } => {
                    fused_runs.insert(c.anchor, runs.clone());
                }
                OptPatternKind::BatchStruct(plan) => {
                    batch_struct_elems
                        .entry(plan.elem_tid)
                        .or_insert_with(|| (plan.stride_bits, plan.fields.clone()));
                    batch_structs.insert(c.anchor, plan.clone());
                }
                OptPatternKind::SparsePreamble { runs, .. } => {
                    sparse_preambles.insert(c.anchor, runs.clone());
                }
                _ => {}
            }
        }
        mirror_aliases(tables, &model.reachable, &mut emit_modes, &mut unroll_reasons);
        return (
            emit_modes,
            unroll_reasons,
            fused_runs,
            batch_structs,
            batch_struct_elems,
            sparse_preambles,
        );
    }

    // Auto-Unroll / Hot-Guided mode (`unroll` is `None` or `Auto`, with optional `hot_types`).
    let auto_enabled = config.profile.unroll == UnrollPolicy::Auto;
    for &tid in &model.reachable {
        emit_modes.insert(tid, EmitMode::Table);
        unroll_reasons.insert(tid, UnrollReason::NONE);
    }

    let hot_set = propagate_hot_paths(tables, config, &model.reachable);

    // Apply `AUTO`: atomic multi-layer unroll ONLY for `CodegenOnly` candidates passing the Cold Gain Gate.
    if auto_enabled {
        for c in &opt.candidates {
            if c.delivery == OptDelivery::CodegenOnly && c.passes_cold_gain_gate {
                for &t in &c.required_unroll {
                    emit_modes.insert(t, EmitMode::Unrolled);
                    let prev = unroll_reasons
                        .get(&t)
                        .copied()
                        .unwrap_or(UnrollReason::NONE);
                    unroll_reasons.insert(t, prev.union(UnrollReason::AUTO));
                }
            }
        }
    }

    // Apply `HOT`: monotonic union onto `emit_modes` and `unroll_reasons` (never overwriting AUTO).
    for &tid in &hot_set {
        emit_modes.insert(tid, EmitMode::Unrolled);
        let prev = unroll_reasons
            .get(&tid)
            .copied()
            .unwrap_or(UnrollReason::NONE);
        unroll_reasons.insert(tid, prev.union(UnrollReason::HOT));
    }

    // Activate `BatchStruct` first so any `HOT`-promoted `SEQUENCE OF` promotes its `elem_tid`
    // before `FixedBitWindow` and `SparsePreamble` activation runs (zero TypeId-order dependence!).
    let mut deferred_fbw = Vec::new();
    let mut deferred_sparse = Vec::new();
    for c in &opt.candidates {
        if c.delivery != OptDelivery::CodegenOnly {
            continue;
        }
        match &c.kind {
            OptPatternKind::BatchStruct(plan) => {
                if emit_modes.get(&c.anchor).copied() == Some(EmitMode::Unrolled) {
                    for &t in &c.required_unroll {
                        emit_modes.insert(t, EmitMode::Unrolled);
                        let prev = unroll_reasons
                            .get(&t)
                            .copied()
                            .unwrap_or(UnrollReason::NONE);
                        unroll_reasons.insert(t, prev.union(UnrollReason::AUTO));
                    }
                    batch_struct_elems
                        .entry(plan.elem_tid)
                        .or_insert_with(|| (plan.stride_bits, plan.fields.clone()));
                    batch_structs.insert(c.anchor, plan.clone());
                }
            }
            OptPatternKind::FixedBitWindow { runs, .. } => {
                deferred_fbw.push((c.anchor, c.required_unroll.as_slice(), runs.as_slice()));
            }
            OptPatternKind::SparsePreamble { runs, .. } => {
                deferred_sparse.push((c.anchor, runs.as_slice()));
            }
            _ => {}
        }
    }

    // Unconditional `FixedBitWindow` activation on already-unrolled or naturally non-table anchors.
    for (anchor, required_unroll, runs) in deferred_fbw {
        let anchor_unrolled = emit_modes.get(&anchor).copied() == Some(EmitMode::Unrolled);
        let anchor_free_win =
            is_naturally_non_table_seq(tables, model, anchor) && (auto_enabled || hot_set.contains(&anchor));
        if anchor_unrolled || anchor_free_win {
            fused_runs.insert(anchor, runs.to_vec());
            if anchor_unrolled {
                for &t in required_unroll {
                    if auto_enabled
                        || emit_modes.get(&t).copied() == Some(EmitMode::Unrolled)
                    {
                        emit_modes.insert(t, EmitMode::Unrolled);
                        let prev = unroll_reasons
                            .get(&t)
                            .copied()
                            .unwrap_or(UnrollReason::NONE);
                        unroll_reasons.insert(t, prev.union(UnrollReason::AUTO));
                    }
                }
            }
        }
    }

    // Unconditional `SparsePreamble` activation on already-unrolled or naturally non-table anchors.
    for (anchor, runs) in deferred_sparse {
        let anchor_unrolled = emit_modes.get(&anchor).copied() == Some(EmitMode::Unrolled);
        let anchor_free_win =
            is_naturally_non_table_seq(tables, model, anchor) && (auto_enabled || hot_set.contains(&anchor));
        if anchor_unrolled || anchor_free_win {
            sparse_preambles.insert(anchor, runs.to_vec());
            if anchor_unrolled {
                let prev = unroll_reasons
                    .get(&anchor)
                    .copied()
                    .unwrap_or(UnrollReason::NONE);
                unroll_reasons.insert(anchor, prev.union(UnrollReason::AUTO));
            }
        }
    }

    mirror_aliases(tables, &model.reachable, &mut emit_modes, &mut unroll_reasons);
    (
        emit_modes,
        unroll_reasons,
        fused_runs,
        batch_structs,
        batch_struct_elems,
        sparse_preambles,
    )
}

/// Mirrors resolved `emit_mode` and `unroll_reasons` back onto any `Alias` pointing to a concrete type.
fn mirror_aliases(
    tables: &IrTables<'_>,
    reachable: &[TypeId],
    emit_modes: &mut BTreeMap<TypeId, EmitMode>,
    unroll_reasons: &mut BTreeMap<TypeId, UnrollReason>,
) {
    for &tid in reachable {
        let concrete = resolve_alias(tables, tid);
        if concrete != tid {
            if let Some(&m) = emit_modes.get(&concrete) {
                emit_modes.insert(tid, m);
            }
            if let Some(&r) = unroll_reasons.get(&concrete) {
                unroll_reasons.insert(tid, r);
            }
        }
    }
}

fn compute_table_eligible(
    tables: &IrTables<'_>,
    model: &DataModel,
    emit_modes: &BTreeMap<TypeId, EmitMode>,
) -> BTreeSet<TypeId> {
    let mut eligible = BTreeSet::new();
    for &tid in &model.reachable {
        if emit_modes.get(&tid).copied() != Some(EmitMode::Table) {
            continue;
        }
        let Some(desc) = tables.aper_type(tid) else {
            continue;
        };
        if !matches!(desc.type_kind(), Some(TypeKind::Sequence | TypeKind::Set)) {
            continue;
        }
        if is_naturally_non_table_seq(tables, model, tid) {
            continue;
        }
        eligible.insert(tid);
    }
    eligible
}

fn compute_table_eligible_choices(
    tables: &IrTables<'_>,
    model: &DataModel,
    emit_modes: &BTreeMap<TypeId, EmitMode>,
) -> BTreeSet<TypeId> {
    let mut eligible = BTreeSet::new();
    for &tid in &model.reachable {
        if emit_modes.get(&tid).copied() != Some(EmitMode::Table) {
            continue;
        }
        let Some(desc) = tables.aper_type(tid) else {
            continue;
        };
        if desc.type_kind() != Some(TypeKind::Choice) {
            continue;
        }
        let root_cnt = usize::from(desc.payload_count);
        let total = root_cnt + usize::from(desc.ext_count);
        if root_cnt >= 1 && total < usize::from(u16::MAX) {
            eligible.insert(tid);
        }
    }
    eligible
}

fn compute_table_open_types(
    tables: &IrTables<'_>,
    roots: &[TypeId],
    reachable: &[TypeId],
    table_eligible: &BTreeSet<TypeId>,
) -> (BTreeSet<TypeId>, BTreeSet<TypeId>) {
    let mut table_ots = BTreeSet::new();
    let mut unrolled_ots = BTreeSet::new();

    for &r in roots {
        let c = resolve_alias(tables, r);
        if open_type_ioc_set(tables, c).is_some() {
            unrolled_ots.insert(c);
        }
    }

    for &tid in reachable {
        let Some(desc) = tables.aper_type(tid) else {
            continue;
        };
        if !matches!(desc.type_kind(), Some(TypeKind::Sequence | TypeKind::Set)) {
            continue;
        }
        let start = desc.payload_start as usize;
        let total = usize::from(desc.payload_count) + usize::from(desc.ext_count);
        let parent_is_table = table_eligible.contains(&tid);
        for offset in 0..total {
            if seq_member_open_type_key(tables, tid, offset).is_some() {
                if let Some(m) = tables.members.get(start + offset) {
                    let ot_tid = resolve_alias(tables, m.type_id);
                    if open_type_ioc_set(tables, ot_tid).is_some() {
                        if parent_is_table {
                            table_ots.insert(ot_tid);
                        } else {
                            unrolled_ots.insert(ot_tid);
                        }
                    }
                }
            }
        }
    }

    (table_ots, unrolled_ots)
}

fn resolve_api_allowlist(
    tables: &IrTables<'_>,
    roots: &[TypeId],
    policy: &ApiExportPolicy,
) -> Result<Option<BTreeSet<TypeId>>, CodegenError> {
    let ApiExportPolicy::Allowlist {
        include_roots,
        types,
    } = policy
    else {
        return Ok(None);
    };

    let mut allowed = BTreeSet::new();
    if *include_roots {
        for &r in roots {
            allowed.insert(r);
            allowed.insert(resolve_alias(tables, r));
        }
    }

    if !types.is_empty() {
        let Some(debug) = tables.debug else {
            return Err(CodegenError::InvalidConfig(
                "cannot resolve named `--api` allowlist types when IrTables has no DebugMeta"
                    .to_owned(),
            ));
        };
        for name in types {
            let mut found = None;
            for idx in 0..tables.aper_types.len() {
                let tid = TypeId::new(idx as u32);
                if debug.type_name(tid) == Some(name.as_str()) {
                    found = Some(tid);
                    break;
                }
            }
            let Some(tid) = found else {
                return Err(CodegenError::InvalidConfig(format!(
                    "unknown `--api` allowlist ASN.1 type `{name}`"
                )));
            };
            allowed.insert(tid);
            allowed.insert(resolve_alias(tables, tid));
        }
    }

    Ok(Some(allowed))
}

/// Records any nominal codec [`TypeId`] (`SEQUENCE`/`SET`/`CHOICE`/`ENUMERATED`) that would be
/// directly called via `Type::decode` / `.encode()` when encoding or decoding `field_tid`
/// (recursively unwrapping `Alias` and `SEQUENCE OF`/`SET OF` layers).
pub(crate) fn mark_internal_codec_dep(
    tables: &IrTables<'_>,
    out: &mut BTreeSet<TypeId>,
    mut tid: TypeId,
) {
    let mut hops = 0usize;
    while hops < 64 {
        hops += 1;
        tid = resolve_alias(tables, tid);
        let Some(desc) = tables.aper_type(tid) else {
            break;
        };
        match desc.type_kind() {
            Some(TypeKind::SequenceOf | TypeKind::SetOf) => {
                tid = TypeId::new(desc.payload_start);
            }
            Some(
                TypeKind::Sequence | TypeKind::Set | TypeKind::Choice | TypeKind::Enumerated,
            ) => {
                out.insert(tid);
                break;
            }
            _ => break,
        }
    }
}

/// Flattened-aware variant of [`mark_internal_codec_dep`] for [`collect_internal_codec_deps`].
pub(crate) fn mark_internal_codec_dep_with_model(
    tables: &IrTables<'_>,
    model: &DataModel,
    out: &mut BTreeSet<TypeId>,
    mut tid: TypeId,
) {
    let mut hops = 0usize;
    while hops < 64 {
        hops += 1;
        tid = resolve_alias(tables, tid);
        if let Some(ref fp) = model.flat_ie {
            if fp.is_flat_nominal(tid) {
                out.insert(tid);
                break;
            }
            if fp.is_empty_ext(tid) {
                break;
            }
            if let Some(s) = fp.single_ie_lists.get(&tid) {
                tid = s.inner_tid;
                continue;
            }
        }
        let Some(desc) = tables.aper_type(tid) else {
            break;
        };
        match desc.type_kind() {
            Some(TypeKind::SequenceOf | TypeKind::SetOf) => {
                tid = TypeId::new(desc.payload_start);
            }
            Some(
                TypeKind::Sequence | TypeKind::Set | TypeKind::Choice | TypeKind::Enumerated,
            ) => {
                out.insert(tid);
                break;
            }
            _ => break,
        }
    }
}

/// Collects every nominal [`TypeId`] whose internal `decode`/`encode` codec methods are called by
/// emitted unrolled types, unrolled keyed `OpenType`s, custom table arms, or exported alias roots.
pub(crate) fn collect_internal_codec_deps(
    tables: &IrTables<'_>,
    model: &DataModel,
    schedule: &SchedulePlan,
    custom_deps: &BTreeSet<TypeId>,
) -> BTreeSet<TypeId> {
    let mut needed = custom_deps.clone();

    // 1. Exported alias roots / allowlisted SEQUENCE OF aliases call their target type's decode/encode.
    for &tid in &model.reachable {
        if model.is_flat_suppressed(tid) {
            continue;
        }
        if schedule.is_api_exported(tid)
            && tables.aper_type(tid).and_then(|d| d.type_kind()) == Some(TypeKind::Alias)
        {
            mark_internal_codec_dep_with_model(tables, model, &mut needed, tid);
        }
    }

    // 2. Unrolled SEQUENCE/SET/CHOICE types emit their own decode/encode and call their children.
    for &tid in &model.reachable {
        if model.is_flat_suppressed(tid) || model.is_flat_nominal(tid) {
            continue;
        }
        let Some(desc) = tables.aper_type(tid) else {
            continue;
        };
        match desc.type_kind() {
            Some(TypeKind::Sequence | TypeKind::Set) if !schedule.uses_table_engine(tid) => {
                needed.insert(tid);
                let start = desc.payload_start as usize;
                let total = usize::from(desc.payload_count) + usize::from(desc.ext_count);
                if let Some(members) = tables.members.get(start..start + total) {
                    for m in members {
                        mark_internal_codec_dep_with_model(tables, model, &mut needed, m.type_id);
                    }
                }
            }
            Some(TypeKind::Choice) if !schedule.uses_table_choice(tid) => {
                needed.insert(tid);
                let start = desc.payload_start as usize;
                let total = usize::from(desc.payload_count) + usize::from(desc.ext_count);
                if let Some(alts) = tables.members.get(start..start + total) {
                    for a in alts {
                        mark_internal_codec_dep_with_model(tables, model, &mut needed, a.type_id);
                    }
                }
            }
            Some(TypeKind::OpenType) if schedule.needs_unrolled_open_type_codec(tid) => {
                if let Some(set_id) = open_type_ioc_set(tables, tid) {
                    for (_, target_tid) in ioc_entries(tables, set_id) {
                        mark_internal_codec_dep_with_model(tables, model, &mut needed, target_tid);
                    }
                }
            }
            _ => {}
        }
    }

    needed
}
