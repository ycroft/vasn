//! Phase 1 — Target Data Model & ABI Shaping (`DataModel`).
//!
//! Owns every transformation that determines the generated Rust/C type signatures, field storage,
//! indirection, lifetimes, and reachable type closure:
//! - Root resolution & deterministic reachable closure;
//! - Value-containment cycle breaking (`EdgeStorage::BoxedRef`) and runtime recursion detection;
//! - Opt-in 3GPP ProtocolIE structural flattening (`flatten_ie`, `EdgeStorage::ArenaRef`);
//! - Fixed-point lifetime `'a` analysis;
//! - Runtime-pruned [`CompactedIr`] auxiliary table remapping (`wide_ranges`, `alphabets`).
//!
//! Strictly frozen before Phase 2 ([`crate::codegen::opt`]) and Phase 3 ([`crate::codegen::schedule`]);
//! downstream phases are read-only consumers of [`DataModel`].

pub mod flatten_ie;

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use vasn_ir::{
    AlphabetEntry, AperTypeDesc, IocSetId, IrTables, MemberFlags, NO_DEFAULT_OR_IOC, NO_PAYLOAD,
    StorageRepr, TypeId, TypeKind, UperTypeDesc, WideRangeEntry,
};

use crate::codegen::ir_query::{
    ioc_entries, is_inline_bit_string, is_inline_octet_string, open_type_ioc_set, resolve_alias,
};
use crate::codegen::profile::{CodegenConfig, CodegenError, CodegenRule};

pub use flatten_ie::{
    FLAT_IE_MAX_ENTRIES, FLAT_IE_OPT_BOX_THRESHOLD_BYTES, FlatChoiceExtPlan, FlatEmptyExtPlan,
    FlatIeContainerPlan, FlatIeEntry, FlatIePlan, FlatPduEnvelopePlan, FlatSingleIeListPlan,
};

/// Identifies a specific value-containment edge out of a parent type for indirection/storage.
#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum BoxEdge {
    /// Member or `CHOICE` alternative at `member_offset` (`0..root_count + ext_count`).
    Member(usize),
    /// Concrete target in an `OpenType` enum for IOC key `key`.
    IocKey(i64),
    /// Element of a `StaticCapVec` `SEQUENCE OF`/`SET OF`.
    SeqOfElem,
}

/// Unified indirection storage strategy for a parent->child edge in [`DataModel`].
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum EdgeStorage {
    /// Embedded inline by value (optional members use `AsnOpt<T>`).
    Inline,
    /// Cycle-broken arena reference `&'a T` (optional members stay `AsnOpt<&'a T>`).
    BoxedRef,
    /// Niche-optimized 8-byte arena reference (`Option<&'a T>` when optional, `&'a T` when mandatory;
    /// used by Flat-IE L3 and ready for future `M7 / P0-1B` sparse optional/extension externalization).
    ArenaRef,
}

/// Runtime-pruned, remapped subset of `IrTables` containing ONLY reachable type descriptors and
/// auxiliary slices actually referenced by emitters (`wide_ranges`, `alphabets`, `alphabet_chars`).
#[derive(Clone, Debug, Default)]
pub struct CompactedIr {
    /// Reachable APER type descriptors (populated only for [`CodegenRule::Aper`]).
    pub aper_types: Vec<AperTypeDesc>,
    /// Reachable UPER type descriptors (populated only for [`CodegenRule::Uper`]).
    pub uper_types: Vec<UperTypeDesc>,
    /// Wide integer bounds referenced by reachable integers.
    pub wide_ranges: Vec<WideRangeEntry>,
    /// Permitted alphabets referenced by reachable known-multiplier strings.
    pub alphabets: Vec<AlphabetEntry>,
    /// Canonical codepoints referenced by [`Self::alphabets`].
    pub alphabet_chars: Vec<u32>,
    /// Mapping from original `IrTables` [`TypeId`] to compacted [`TypeId`].
    pub old_to_new_tid: BTreeMap<TypeId, TypeId>,
}

/// Phase 1 output: frozen target data model & ABI shape consumed read-only by Phases 2–4.
#[derive(Clone, Debug)]
pub struct DataModel {
    /// Target encoding rule (`Aper` or `Uper`).
    pub rule: CodegenRule,
    /// Ordered root [`TypeId`]s (in original `IrTables` ID space).
    pub roots: Vec<TypeId>,
    /// Deterministic sorted list of all reachable [`TypeId`]s (original `IrTables` ID space).
    pub reachable: Vec<TypeId>,
    /// Unified indirection storage table for non-inline edges (`BoxedRef` and `ArenaRef`).
    pub edge_storages: BTreeMap<(TypeId, BoxEdge), EdgeStorage>,
    /// Reachable composite [`TypeId`]s participating in any runtime recursion cycle (guarded via
    /// `BitReader::enter_depth` / `exit_depth` against stack-overflow DoS inputs).
    pub recursive_types: BTreeSet<TypeId>,
    /// Reachable [`TypeId`]s whose generated Rust type requires a lifetime parameter `<'a>`.
    pub needs_lifetime: BTreeSet<TypeId>,
    /// Opt-in 3GPP ProtocolIE structural flattening plan (`Some` only when `rule == Aper` and
    /// `config.profile.flatten_protocol_ie == true`).
    pub flat_ie: Option<FlatIePlan>,
    /// Compacted `.rodata` IR descriptors and auxiliary tables (`wide_ranges`, `alphabets`).
    pub compact: CompactedIr,
}

impl DataModel {
    /// Returns the unified [`EdgeStorage`] for `(parent, edge)`, defaulting to [`EdgeStorage::Inline`].
    #[inline]
    pub fn edge_storage(&self, parent: TypeId, edge: BoxEdge) -> EdgeStorage {
        self.edge_storages
            .get(&(parent, edge))
            .copied()
            .unwrap_or(EdgeStorage::Inline)
    }

    /// Returns `true` if `(parent, edge)` uses cycle-breaking [`EdgeStorage::BoxedRef`].
    ///
    /// Note: edges upgraded to [`EdgeStorage::ArenaRef`] return `false` here (matching the
    /// `boxed && !arena_ref` precedence invariant).
    #[inline]
    pub fn is_boxed(&self, parent: TypeId, edge: BoxEdge) -> bool {
        self.edge_storage(parent, edge) == EdgeStorage::BoxedRef
    }

    /// Returns `true` if `(parent_tid, member_offset)` uses uniform 8-byte arena-reference storage
    /// (`Option<&'a T>` or `&'a T`, i.e., [`EdgeStorage::ArenaRef`]).
    #[inline]
    pub fn is_arena_ref_member(&self, parent_tid: TypeId, member_offset: usize) -> bool {
        self.edge_storage(parent_tid, BoxEdge::Member(member_offset)) == EdgeStorage::ArenaRef
    }

    /// Returns `true` if `(parent, edge)` is stored behind any indirect arena reference
    /// (`BoxedRef` or `ArenaRef`).
    #[inline]
    pub fn is_indirect(&self, parent: TypeId, edge: BoxEdge) -> bool {
        self.edge_storage(parent, edge) != EdgeStorage::Inline
    }

    /// Returns `true` if `tid` was eliminated by `--flatten-protocol-ie`.
    #[inline]
    pub fn is_flat_suppressed(&self, tid: TypeId) -> bool {
        self.flat_ie.as_ref().is_some_and(|f| f.is_suppressed(tid))
    }

    /// Returns `true` if `tid` emits a flattened nominal struct/enum (`FlatIeContainer`,
    /// `FlatChoiceExt`, or `FlatPduEnvelope`).
    #[inline]
    pub fn is_flat_nominal(&self, tid: TypeId) -> bool {
        self.flat_ie.as_ref().is_some_and(|f| f.is_flat_nominal(tid))
    }

    /// Returns `true` if `tid` participates in any runtime recursion cycle and needs depth guarding.
    #[inline]
    pub fn is_recursive(&self, tid: TypeId) -> bool {
        self.recursive_types.contains(&tid)
    }

    /// Returns `true` if `tid`'s generated Rust type requires `<'a>`.
    #[inline]
    pub fn has_lifetime(&self, tid: TypeId) -> bool {
        self.needs_lifetime.contains(&tid)
    }
}

/// Builds the frozen Phase 1 [`DataModel`] from `tables` and `config`.
pub fn build_data_model(
    tables: &IrTables<'_>,
    config: &CodegenConfig,
) -> Result<DataModel, CodegenError> {
    if tables.aper_types.len() != tables.uper_types.len() {
        return Err(CodegenError::InvalidIr(
            "aper_types and uper_types table length mismatch".to_owned(),
        ));
    }

    // 1. Resolve root TypeIds (at least one explicit root is required).
    let roots = resolve_roots(tables, &config.roots, &config.profile.roots)?;

    // 2. Compute deterministic reachable closure.
    let reachable = compute_reachable(tables, &roots);

    // 3. Detect value-containment cycles (layout boxing) and runtime recursion cycles (depth guard).
    let boxed_edges = detect_cycles(tables, &roots, &reachable);
    let recursive_types = detect_recursive_types(tables, &reachable);

    // 4. Opt-in 3GPP ProtocolIE structural flattening (APER-only) — strictly part of DataModel!
    let flat_ie = if config.rule == CodegenRule::Aper && config.profile.flatten_protocol_ie {
        Some(flatten_ie::analyze_flat_ie(
            tables,
            &roots,
            &reachable,
            &boxed_edges,
        ))
    } else {
        None
    };

    // 5. Build unified `EdgeStorage` table (`BoxedRef` first; `ArenaRef` takes precedence).
    let mut edge_storages = BTreeMap::new();
    for &edge in &boxed_edges {
        edge_storages.insert(edge, EdgeStorage::BoxedRef);
    }
    if let Some(ref fp) = flat_ie {
        for &(parent, offset) in &fp.arena_ref_members {
            edge_storages.insert((parent, BoxEdge::Member(offset)), EdgeStorage::ArenaRef);
        }
    }

    // 6. Compute lifetime `'a` fixed-point across reachable types (accounting for flattening).
    let needs_lifetime = compute_lifetimes(tables, &reachable, &boxed_edges, flat_ie.as_ref());

    // 7. Compact reachable descriptors and auxiliary wide-range/alphabet slices.
    let compact = compact_ir(tables, config.rule, &reachable);

    Ok(DataModel {
        rule: config.rule,
        roots,
        reachable,
        edge_storages,
        recursive_types,
        needs_lifetime,
        flat_ie,
        compact,
    })
}

fn resolve_roots(
    tables: &IrTables<'_>,
    requested: &[String],
    profile_roots: &[String],
) -> Result<Vec<TypeId>, CodegenError> {
    let mut names: Vec<&str> = Vec::with_capacity(profile_roots.len() + requested.len());
    for raw in profile_roots.iter().chain(requested.iter()) {
        let trimmed = raw.trim();
        if !trimmed.is_empty() && !names.contains(&trimmed) {
            names.push(trimmed);
        }
    }
    if names.is_empty() {
        return Err(CodegenError::EmptyRoots);
    }

    let Some(debug) = tables.debug else {
        return Err(CodegenError::InvalidConfig(
            "cannot resolve named `--root` types when IrTables has no DebugMeta".to_owned(),
        ));
    };

    let mut roots = Vec::with_capacity(names.len());
    for name in names {
        let mut found = None;
        for idx in 0..tables.aper_types.len() {
            let tid = TypeId::new(idx as u32);
            if debug.type_name(tid) == Some(name) {
                found = Some(tid);
                break;
            }
        }
        let Some(tid) = found else {
            return Err(CodegenError::UnknownRootType(name.to_owned()));
        };
        if !roots.contains(&tid) {
            roots.push(tid);
        }
    }
    Ok(roots)
}

fn compute_reachable(tables: &IrTables<'_>, roots: &[TypeId]) -> Vec<TypeId> {
    let mut visited = BTreeSet::new();
    let mut queue = VecDeque::new();

    for &r in roots {
        if r.is_valid() && r.index() < tables.aper_types.len() && visited.insert(r) {
            queue.push_back(r);
        }
    }

    while let Some(tid) = queue.pop_front() {
        let Some(desc) = tables.aper_type(tid) else {
            continue;
        };
        let Some(kind) = desc.type_kind() else {
            continue;
        };

        let mut enqueue = |child: TypeId| {
            if child.is_valid() && child.index() < tables.aper_types.len() && visited.insert(child)
            {
                queue.push_back(child);
            }
        };

        match kind {
            TypeKind::Alias | TypeKind::SequenceOf | TypeKind::SetOf => {
                enqueue(TypeId::new(desc.payload_start));
            }
            TypeKind::Sequence | TypeKind::Set | TypeKind::Choice => {
                let start = desc.payload_start as usize;
                let total = usize::from(desc.payload_count) + usize::from(desc.ext_count);
                if let Some(members) = tables.members.get(start..start + total) {
                    for m in members {
                        enqueue(m.type_id);
                        if m.default_or_ioc != NO_DEFAULT_OR_IOC {
                            if MemberFlags::has(m.flags, MemberFlags::OPEN_TYPE) {
                                let sid = IocSetId::new(m.default_or_ioc);
                                for (_, target) in ioc_entries(tables, sid) {
                                    enqueue(target);
                                }
                            } else if MemberFlags::has(m.flags, MemberFlags::CONTAINING) {
                                enqueue(TypeId::new(m.default_or_ioc));
                            }
                        }
                    }
                }
            }
            TypeKind::OpenType => {
                if desc.payload_start != NO_PAYLOAD {
                    let sid = IocSetId::new(desc.payload_start);
                    for (_, target) in ioc_entries(tables, sid) {
                        enqueue(target);
                    }
                }
            }
            TypeKind::BitString | TypeKind::OctetString if desc.payload_start != NO_PAYLOAD => {
                enqueue(TypeId::new(desc.payload_start));
            }
            _ => {}
        }
    }

    visited.into_iter().collect()
}

/// Detects recursive value-containment cycles and returns the back-edges that must be boxed
/// (`&'a Child<'a>` via `BumpArena::alloc_one`) to guarantee finite Rust struct/enum sizes.
fn detect_cycles(
    tables: &IrTables<'_>,
    roots: &[TypeId],
    reachable: &[TypeId],
) -> BTreeSet<(TypeId, BoxEdge)> {
    let mut boxed = BTreeSet::new();
    let mut visiting = BTreeSet::new();
    let mut visited = BTreeSet::new();

    fn dfs(
        tables: &IrTables<'_>,
        raw_tid: TypeId,
        visiting: &mut BTreeSet<TypeId>,
        visited: &mut BTreeSet<TypeId>,
        boxed: &mut BTreeSet<(TypeId, BoxEdge)>,
    ) {
        let tid = resolve_alias(tables, raw_tid);
        if visited.contains(&tid) || visiting.contains(&tid) {
            return;
        }
        let Some(desc) = tables.aper_type(tid) else {
            return;
        };
        let Some(kind) = desc.type_kind() else {
            return;
        };

        visiting.insert(tid);

        match kind {
            TypeKind::Sequence | TypeKind::Set | TypeKind::Choice => {
                let start = desc.payload_start as usize;
                let total = usize::from(desc.payload_count) + usize::from(desc.ext_count);
                if let Some(members) = tables.members.get(start..start + total) {
                    for (idx, m) in members.iter().enumerate() {
                        let target = resolve_alias(tables, m.type_id);
                        if visiting.contains(&target) {
                            boxed.insert((tid, BoxEdge::Member(idx)));
                        } else if !visited.contains(&target) {
                            dfs(tables, target, visiting, visited, boxed);
                        }
                    }
                }
            }
            TypeKind::SequenceOf | TypeKind::SetOf => {
                // `PooledSlice` (`&'a [Elem]`) ALREADY provides indirection; only `StaticCapVec`
                // (`FixedVec<Elem, CAP>`) embeds `Elem` inline by value!
                if desc.storage() == Some(StorageRepr::StaticCapVec) && desc.static_cap > 0 {
                    let elem = resolve_alias(tables, TypeId::new(desc.payload_start));
                    if visiting.contains(&elem) {
                        boxed.insert((tid, BoxEdge::SeqOfElem));
                    } else if !visited.contains(&elem) {
                        dfs(tables, elem, visiting, visited, boxed);
                    }
                }
            }
            TypeKind::OpenType => {
                if let Some(sid) = open_type_ioc_set(tables, tid) {
                    for (key, target_raw) in ioc_entries(tables, sid) {
                        let target = resolve_alias(tables, target_raw);
                        if visiting.contains(&target) {
                            boxed.insert((tid, BoxEdge::IocKey(key)));
                        } else if !visited.contains(&target) {
                            dfs(tables, target, visiting, visited, boxed);
                        }
                    }
                }
            }
            _ => {}
        }

        visiting.remove(&tid);
        visited.insert(tid);
    }

    for &r in roots {
        dfs(tables, r, &mut visiting, &mut visited, &mut boxed);
    }
    for &t in reachable {
        dfs(tables, t, &mut visiting, &mut visited, &mut boxed);
    }

    boxed
}

/// Identifies every reachable composite [`TypeId`] that can reach itself in the full runtime
/// decode call graph (including `SEQUENCE`/`SET`, `CHOICE`, `SEQUENCE OF`/`SET OF` regardless of
/// storage representation, and `OpenType` IOC targets).
fn detect_recursive_types(tables: &IrTables<'_>, reachable: &[TypeId]) -> BTreeSet<TypeId> {
    let mut adj: BTreeMap<TypeId, Vec<TypeId>> = BTreeMap::new();
    for &raw_tid in reachable {
        let tid = resolve_alias(tables, raw_tid);
        let Some(desc) = tables.aper_type(tid) else {
            continue;
        };
        let Some(kind) = desc.type_kind() else {
            continue;
        };
        let entry = adj.entry(tid).or_default();
        match kind {
            TypeKind::Sequence | TypeKind::Set | TypeKind::Choice => {
                let start = desc.payload_start as usize;
                let total = usize::from(desc.payload_count) + usize::from(desc.ext_count);
                if let Some(members) = tables.members.get(start..start + total) {
                    for m in members {
                        entry.push(resolve_alias(tables, m.type_id));
                    }
                }
            }
            TypeKind::SequenceOf | TypeKind::SetOf => {
                entry.push(resolve_alias(tables, TypeId::new(desc.payload_start)));
            }
            TypeKind::OpenType => {
                if let Some(sid) = open_type_ioc_set(tables, tid) {
                    for (_, target) in ioc_entries(tables, sid) {
                        entry.push(resolve_alias(tables, target));
                    }
                }
            }
            _ => {}
        }
    }

    let mut recursive = BTreeSet::new();
    for &start_tid in adj.keys() {
        let Some(desc) = tables.aper_type(start_tid) else {
            continue;
        };
        if !matches!(
            desc.type_kind(),
            Some(TypeKind::Sequence | TypeKind::Set | TypeKind::Choice)
        ) {
            continue;
        }
        let mut seen = BTreeSet::new();
        let mut stack: Vec<TypeId> = adj.get(&start_tid).cloned().unwrap_or_default();
        while let Some(cur) = stack.pop() {
            if cur == start_tid {
                recursive.insert(start_tid);
                break;
            }
            if seen.insert(cur) {
                if let Some(nexts) = adj.get(&cur) {
                    stack.extend(nexts.iter().copied());
                }
            }
        }
    }
    recursive
}

/// Fixed-point lifetime `'a` analysis over all reachable types.
fn compute_lifetimes(
    tables: &IrTables<'_>,
    reachable: &[TypeId],
    boxed_edges: &BTreeSet<(TypeId, BoxEdge)>,
    flat_ie: Option<&FlatIePlan>,
) -> BTreeSet<TypeId> {
    let mut needs = BTreeSet::new();

    for &tid in reachable {
        if let Some(fp) = flat_ie {
            if fp.is_suppressed(tid) {
                continue;
            }
            if fp.empty_exts.contains_key(&tid)
                || fp.single_ie_lists.contains_key(&tid)
                || fp.choice_exts.contains_key(&tid)
                || fp.pdu_envelopes.contains_key(&tid)
            {
                needs.insert(tid);
                continue;
            }
            if let Some(c) = fp.containers.get(&tid) {
                if c.extensible || c.entries.iter().any(|e| e.use_arena_ref) {
                    needs.insert(tid);
                }
                continue;
            }
        }
        let Some(desc) = tables.aper_type(tid) else {
            continue;
        };
        let Some(kind) = desc.type_kind() else {
            continue;
        };
        let base_borrows = match kind {
            TypeKind::BitString => is_inline_bit_string(tables, tid).is_none(),
            TypeKind::OctetString => is_inline_octet_string(tables, tid).is_none(),
            k if k.is_character_string() => true,
            TypeKind::ObjectIdentifier
            | TypeKind::RelativeOid
            | TypeKind::Real
            | TypeKind::External => true,
            TypeKind::SequenceOf | TypeKind::SetOf => {
                if desc.storage() == Some(StorageRepr::StaticCapVec) && desc.static_cap > 0 {
                    boxed_edges.contains(&(tid, BoxEdge::SeqOfElem))
                } else {
                    true
                }
            }
            TypeKind::Choice => desc.is_extensible(),
            TypeKind::OpenType => {
                if let Some(sid) = open_type_ioc_set(tables, tid) {
                    tables
                        .ioc
                        .set(sid)
                        .is_some_and(vasn_ir::IocSetEntry::is_extensible)
                } else {
                    true
                }
            }
            _ => false,
        };
        if base_borrows {
            needs.insert(tid);
        }
    }

    for &(parent, _) in boxed_edges {
        if flat_ie.is_none_or(|fp| !fp.is_suppressed(parent)) {
            needs.insert(parent);
        }
    }
    if let Some(fp) = flat_ie {
        for &(parent, _) in &fp.arena_ref_members {
            needs.insert(parent);
        }
    }

    let mut changed = true;
    while changed {
        changed = false;
        for &tid in reachable {
            if needs.contains(&tid) {
                continue;
            }
            if let Some(fp) = flat_ie {
                if fp.is_suppressed(tid) {
                    continue;
                }
                if let Some(c) = fp.containers.get(&tid) {
                    if c.entries.iter().any(|e| needs.contains(&e.target_tid))
                        && needs.insert(tid)
                    {
                        changed = true;
                    }
                    continue;
                }
            }
            let Some(desc) = tables.aper_type(tid) else {
                continue;
            };
            let Some(kind) = desc.type_kind() else {
                continue;
            };
            let borrows_child = match kind {
                TypeKind::Alias => needs.contains(&TypeId::new(desc.payload_start)),
                TypeKind::SequenceOf | TypeKind::SetOf => {
                    needs.contains(&TypeId::new(desc.payload_start))
                }
                TypeKind::Sequence | TypeKind::Set | TypeKind::Choice => {
                    let start = desc.payload_start as usize;
                    let total = usize::from(desc.payload_count) + usize::from(desc.ext_count);
                    tables
                        .members
                        .get(start..start + total)
                        .is_some_and(|ms| ms.iter().any(|m| needs.contains(&m.type_id)))
                }
                TypeKind::OpenType => {
                    if let Some(sid) = open_type_ioc_set(tables, tid) {
                        ioc_entries(tables, sid)
                            .iter()
                            .any(|&(_, target)| needs.contains(&target))
                    } else {
                        true
                    }
                }
                _ => false,
            };
            if borrows_child && needs.insert(tid) {
                changed = true;
            }
        }
    }

    needs
}

/// Compacts `tables` down to ONLY reachable type descriptors and their referenced `wide_ranges`
/// and `alphabets` slices.
fn compact_ir(tables: &IrTables<'_>, rule: CodegenRule, reachable: &[TypeId]) -> CompactedIr {
    let mut out = CompactedIr::default();

    for (new_idx, &old_tid) in reachable.iter().enumerate() {
        out.old_to_new_tid
            .insert(old_tid, TypeId::new(new_idx as u32));
    }

    let remap_tid = |old: TypeId, map: &BTreeMap<TypeId, TypeId>| -> TypeId {
        if !old.is_valid() {
            return TypeId::INVALID;
        }
        map.get(&old).copied().unwrap_or(TypeId::INVALID)
    };

    let mut wide_map: BTreeMap<u32, u32> = BTreeMap::new();
    let mut alpha_map: BTreeMap<u32, u32> = BTreeMap::new();

    let alloc_wide = |old_idx: u32,
                      wide_map: &mut BTreeMap<u32, u32>,
                      out_wide: &mut Vec<WideRangeEntry>|
     -> u32 {
        if old_idx == NO_PAYLOAD {
            return NO_PAYLOAD;
        }
        if let Some(&mapped) = wide_map.get(&old_idx) {
            return mapped;
        }
        if let Some(&entry) = tables.wide_ranges.get(old_idx as usize) {
            let new_idx = out_wide.len() as u32;
            out_wide.push(entry);
            wide_map.insert(old_idx, new_idx);
            new_idx
        } else {
            NO_PAYLOAD
        }
    };

    let alloc_alpha = |old_idx: u32,
                       alpha_map: &mut BTreeMap<u32, u32>,
                       out_alphas: &mut Vec<AlphabetEntry>,
                       out_chars: &mut Vec<u32>|
     -> u32 {
        if old_idx == NO_PAYLOAD {
            return NO_PAYLOAD;
        }
        if let Some(&mapped) = alpha_map.get(&old_idx) {
            return mapped;
        }
        if let Some(&entry) = tables.alphabets.get(old_idx as usize) {
            let new_chars_start = out_chars.len() as u32;
            let s = entry.chars_start as usize;
            let e = s + entry.char_count as usize;
            if let Some(slice) = tables.alphabet_chars.get(s..e) {
                out_chars.extend_from_slice(slice);
            }
            let new_idx = out_alphas.len() as u32;
            out_alphas.push(AlphabetEntry {
                chars_start: new_chars_start,
                ..entry
            });
            alpha_map.insert(old_idx, new_idx);
            new_idx
        } else {
            NO_PAYLOAD
        }
    };

    for &old_tid in reachable {
        let mut aper = tables.aper_types[old_tid.index()];
        let mut uper = tables.uper_types[old_tid.index()];
        let kind = aper.type_kind().unwrap_or(TypeKind::Null);
        let new_payload_start = match kind {
            TypeKind::Alias | TypeKind::SequenceOf | TypeKind::SetOf => {
                remap_tid(TypeId::new(aper.payload_start), &out.old_to_new_tid).as_u32()
            }
            TypeKind::Integer => alloc_wide(aper.payload_start, &mut wide_map, &mut out.wide_ranges),
            TypeKind::BitString | TypeKind::OctetString => {
                if aper.payload_start == NO_PAYLOAD {
                    NO_PAYLOAD
                } else {
                    remap_tid(TypeId::new(aper.payload_start), &out.old_to_new_tid).as_u32()
                }
            }
            k if k.is_known_multiplier_string() => alloc_alpha(
                aper.payload_start,
                &mut alpha_map,
                &mut out.alphabets,
                &mut out.alphabet_chars,
            ),
            _ => aper.payload_start,
        };

        aper.payload_start = new_payload_start;
        uper.payload_start = new_payload_start;

        match rule {
            CodegenRule::Aper => out.aper_types.push(aper),
            CodegenRule::Uper => out.uper_types.push(uper),
        }
    }

    out
}
