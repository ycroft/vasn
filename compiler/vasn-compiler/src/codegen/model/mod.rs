//! Phase 1 — Target Data Model & ABI Shaping (`DataModel`).
//!
//! Owns every transformation that determines the generated Rust/C type signatures, field storage,
//! indirection, lifetimes, and reachable logical type graph:
//! - Root resolution & deterministic reachable closure;
//! - Value-containment cycle breaking (`EdgeStorage::BoxedRef`) and linear-time Tarjan SCC
//!   runtime recursion detection (`recursive_types`);
//! - Opt-in 3GPP ProtocolIE structural flattening (`flatten_ie`, `EdgeStorage::ArenaRef`);
//! - Unified first-class [`LogicalType`] graph (sealing raw `IrTables::members` away from Phases 2–4);
//! - Fixed-point lifetime `'a` analysis.
//!
//! Strictly frozen before Phase 2 ([`crate::codegen::decide`]), Phase 3 ([`crate::codegen::lower`]),
//! and Phase 4 emission; downstream phases are read-only consumers of [`DataModel`].

pub mod flatten_ie;

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use vasn_ir::{
    ExtGroupFlags, IocSetId, IrTables, MemberFlags, NO_DEFAULT_OR_IOC, NO_EXT_GROUP, NO_PAYLOAD,
    StorageRepr, TypeId, TypeKind,
};

use crate::codegen::ir_view::{RuleIrView, non_ext_enum_repr_bits};
use crate::codegen::profile::{CodegenConfig, CodegenError, CodegenRule};

pub use flatten_ie::{
    FLAT_IE_MAX_ENTRIES, FLAT_IE_OPT_BOX_THRESHOLD_BYTES, FlatChoiceExtPlan, FlatIeContainerPlan,
    FlatIeEntry, FlatPduEnvelopePlan, FlatSingleIeListPlan,
};
use flatten_ie::FlatIePlan;

/// Configuration slice strictly visible to Phase 1 (`model/`).
///
/// Intentionally excludes performance/optimization knobs (`unroll`, `hot`, `api`, `CostModel`) so
/// Phase 1 cannot leak optimization policy into user-facing ABI definitions.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModelConfig {
    /// Target encoding rule (`Aper` or `Uper`).
    pub rule: CodegenRule,
    /// Ordered root ASN.1 type names (`--root` merged with profile `roots`).
    pub roots: Vec<String>,
    /// Opt-in 3GPP ProtocolIE structural flattening (APER-only).
    pub flatten_protocol_ie: bool,
}

impl ModelConfig {
    /// Projects the Phase 1 structural config slice from a full [`CodegenConfig`].
    pub fn from_codegen_config(config: &CodegenConfig) -> Self {
        let mut roots = Vec::with_capacity(config.profile.roots.len() + config.roots.len());
        for raw in config.profile.roots.iter().chain(config.roots.iter()) {
            let trimmed = raw.trim();
            if !trimmed.is_empty() && !roots.iter().any(|s: &String| s == trimmed) {
                roots.push(trimmed.to_owned());
            }
        }
        Self {
            rule: config.rule,
            roots,
            flatten_protocol_ie: config.profile.flatten_protocol_ie,
        }
    }
}

/// Identifies a specific value-containment edge out of a parent type during Phase 1 cycle/storage resolution.
#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(super) enum BoxEdge {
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

/// Keyed `OpenType` binding on a `SEQUENCE`/`SET` member (X.682 component relation constraint).
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub struct KeyedOpenTypeRef {
    /// Absolute root member offset (`0..root_count`) of the `@key` sibling in the same `SEQUENCE`/`SET`.
    pub key_member_offset: usize,
    /// Resolved non-empty [`IocSetId`].
    pub ioc_set_id: IocSetId,
}

/// Self-contained logical field descriptor inside a [`StructModel`].
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct FieldModel {
    /// Member offset inside the enclosing `SEQUENCE`/`SET` (`0..root_count + ext_count`).
    pub member_offset: usize,
    /// Original member `TypeId` (preserving aliases for Rust type expressions).
    pub type_id: TypeId,
    /// Alias-resolved concrete `TypeId`.
    pub concrete_tid: TypeId,
    /// `true` if `OPTIONAL`.
    pub is_optional: bool,
    /// `true` if `DEFAULT`.
    pub has_default: bool,
    /// `true` if the field occupies a preamble presence bit (`is_optional || has_default`).
    pub has_preamble_bit: bool,
    /// `true` if this member is an extension addition after `...`.
    pub is_extension: bool,
    /// Storage indirection strategy (`Inline` / `BoxedRef` / `ArenaRef`).
    pub storage: EdgeStorage,
    /// Keyed `OpenType` sibling binding, if this member is a table-constrained open type.
    pub keyed_open_type: Option<KeyedOpenTypeRef>,
}

/// Partitioned extension addition item inside a [`StructModel`] (`X.691 §19.6–§19.9`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ExtItemModel {
    /// Standalone extension addition component (1 bitmap bit, 1 Open Type).
    Standalone(FieldModel),
    /// `ExtensionAdditionGroup` `[[ ... ]]` (1 bitmap bit, 1 Open Type wrapping an inner SEQUENCE).
    Group {
        /// All member fields belonging to this group.
        fields: Vec<FieldModel>,
        /// Number of `OPTIONAL`/`DEFAULT` members inside this group (inner preamble bit width).
        preamble_bits: u16,
        /// `true` if every member in this group is `OPTIONAL`/`DEFAULT` (X.691 §19.9 all-absent rule).
        all_optional: bool,
    },
}

/// Self-contained logical model of an ASN.1 `SEQUENCE` or `SET`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StructModel {
    /// `TypeKind::Sequence` or `TypeKind::Set`.
    pub kind: TypeKind,
    /// `true` if the type has a PER-visible extension marker `...`.
    pub extensible: bool,
    /// `true` if APER alignment flags (`ALIGN_BEFORE | ALIGN_PAYLOAD`) are set on the descriptor.
    pub has_aper_align_flags: bool,
    /// Preamble bit count hint from the IR descriptor (`0..=254`, or `255` overflow).
    pub preamble_bits_hint: u8,
    /// Original `members` table start offset (strictly for debug member name lookup in Phase 4).
    pub members_start: u32,
    /// Root components (`0..root_count`).
    pub root_fields: Vec<FieldModel>,
    /// Partitioned extension additions (`root_count..root_count + ext_count`).
    pub ext_items: Vec<ExtItemModel>,
    /// Total member count (`root_fields.len() + total_ext_fields`).
    pub total_field_count: usize,
    /// Number of root `OPTIONAL`/`DEFAULT` members (`root_fields` with `has_preamble_bit`).
    pub opt_root_count: usize,
}

impl StructModel {
    /// Iterates over all root and extension fields in member offset order.
    pub fn all_fields(&self) -> impl Iterator<Item = &FieldModel> {
        self.root_fields.iter().chain(self.ext_items.iter().flat_map(|item| match item {
            ExtItemModel::Standalone(f) => core::slice::from_ref(f).iter(),
            ExtItemModel::Group { fields, .. } => fields.iter(),
        }))
    }
}

/// Self-contained logical arm of an ASN.1 `CHOICE` (or regular arm of a `FlatChoiceExt`).
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct ChoiceArmModel {
    /// Alternative offset inside the enclosing `CHOICE` (`0..root_count + ext_count`).
    pub member_offset: usize,
    /// Original alternative `TypeId` (preserving aliases for Rust type expressions).
    pub type_id: TypeId,
    /// Alias-resolved concrete `TypeId`.
    pub concrete_tid: TypeId,
    /// Storage indirection strategy (`Inline` / `BoxedRef`).
    pub storage: EdgeStorage,
}

/// Self-contained logical model of an ASN.1 `CHOICE`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChoiceModel {
    /// `true` if the `CHOICE` has a PER-visible extension marker `...`.
    pub extensible: bool,
    /// Original `members` table start offset (strictly for debug variant name lookup in Phase 4).
    pub members_start: u32,
    /// Root alternatives (`0..root_count`).
    pub root_arms: Vec<ChoiceArmModel>,
    /// Extension alternatives (`root_count..root_count + ext_count`).
    pub ext_arms: Vec<ChoiceArmModel>,
}

/// Self-contained logical model of an ASN.1 `ENUMERATED`.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct EnumModel {
    /// `true` if the enumeration has `...`.
    pub extensible: bool,
    /// Number of root enumeration items.
    pub root_count: u16,
    /// Number of known extension enumeration items.
    pub ext_count: u16,
    /// Original `enum_values` table start offset (for debug variant name lookup in Phase 4).
    pub values_start: u32,
    /// Compact Rust `#[repr(u8/u16/u32)]` bit width for non-extensible enums (`8`, `16`, or `32`).
    pub repr_bits: u8,
    /// `true` if extensible with `ext_count == 0 && root_count < u16::MAX` (`#[repr(C, u16)]`).
    pub fast_ext_enum: bool,
}

/// Self-contained logical model of an ASN.1 `SEQUENCE OF` or `SET OF`.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct SeqOfModel {
    /// Original element `TypeId` (preserving aliases for Rust type expressions).
    pub elem_tid: TypeId,
    /// Alias-resolved concrete element `TypeId`.
    pub elem_concrete: TypeId,
    /// Element storage strategy (`Inline` or `BoxedRef` for cyclic `StaticCapVec`).
    pub elem_storage: EdgeStorage,
    /// `SIZE` constraint lower bound.
    pub size_lb: u32,
    /// `SIZE` constraint upper bound (`None` if unbounded).
    pub size_ub: Option<u32>,
    /// `true` if the `SIZE` constraint has an extension marker `...`.
    pub size_extensible: bool,
    /// Inline fixed capacity (`> 0` => `FixedVec<T, CAP>`, `0` => `BumpArena` slice `&'a [T]`).
    pub static_cap: u16,
}

/// One known variant entry inside a [`OpenTypeModel`].
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct OpenTypeEntryModel {
    /// IOC unique key value.
    pub key: i64,
    /// Original target `TypeId` (preserving aliases for Rust type expressions).
    pub target_tid: TypeId,
    /// Alias-resolved concrete target `TypeId`.
    pub concrete_tid: TypeId,
    /// Storage indirection strategy (`Inline` / `BoxedRef`).
    pub storage: EdgeStorage,
}

/// Self-contained logical model of a keyed `OpenType` bound to a non-empty IOC set.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OpenTypeModel {
    /// Bound non-empty [`IocSetId`].
    pub ioc_set_id: IocSetId,
    /// `true` if the IOC set is extensible (adds `Unknown { key: i64, raw: &'a [u8] }`).
    pub extensible: bool,
    /// Known `(key, target_tid)` entries in deterministic sorted key order.
    pub entries: Vec<OpenTypeEntryModel>,
}

/// First-class unified logical type node produced by Phase 1 ([`DataModel`]).
///
/// Unifies standard ASN.1 composites and opt-in APER 3GPP ProtocolIE flattened shapes under one
/// exhaustive enum so Phases 2–4 traverse a single self-contained graph without touching raw
/// `IrTables::members` or side-table patches.
#[derive(Clone, Debug)]
pub enum LogicalType {
    /// Standard ASN.1 `SEQUENCE` or `SET`.
    Struct(StructModel),
    /// Standard ASN.1 `CHOICE`.
    Choice(ChoiceModel),
    /// Standard ASN.1 `ENUMERATED`.
    Enum(EnumModel),
    /// Standard ASN.1 `SEQUENCE OF` or `SET OF`.
    SeqOf(SeqOfModel),
    /// Keyed `OpenType` enum bound to a non-empty IOC set.
    KeyedOpenType(OpenTypeModel),
    /// APER 3GPP flattened L2 `ProtocolIE-Container` or L3 non-empty `ProtocolExtensionContainer`.
    FlatIeContainer(FlatIeContainerPlan),
    /// APER 3GPP flattened L1 `CHOICE` with promoted `choice-Extensions`.
    FlatChoiceExt(FlatChoiceExtPlan),
    /// APER 3GPP flattened top-level PDU envelope (`InitiatingMessage` / `SuccessfulOutcome` / ...).
    FlatPduEnvelope(FlatPduEnvelopePlan),
    /// APER 3GPP flattened L1 `SEQUENCE OF ProtocolIE-SingleContainer`.
    FlatSingleIeList(FlatSingleIeListPlan),
    /// APER 3GPP flattened L3 empty `{ ... }` `ProtocolExtensionContainer` alias (`RawExtContainer`).
    FlatEmptyExt,
    /// Transparent ASN.1 type alias forwarding to `target` (ultimate concrete type `concrete`).
    Alias {
        /// Immediate target [`TypeId`] of the alias.
        target: TypeId,
        /// Fully resolved concrete target [`TypeId`].
        concrete: TypeId,
    },
    /// Primitive / unkeyed leaf type (`Boolean`, `Integer`, `Null`, `BitString`, `OctetString`,
    /// character strings, `OID`, `Real`, `External`, unkeyed `OpenType`).
    Leaf(TypeKind),
}

impl LogicalType {
    /// Returns `true` if this logical type emits a nominal `pub struct` or `pub enum` definition.
    #[inline]
    pub const fn is_nominal(&self) -> bool {
        matches!(
            self,
            Self::Struct(_)
                | Self::Choice(_)
                | Self::Enum(_)
                | Self::KeyedOpenType(_)
                | Self::FlatIeContainer(_)
                | Self::FlatChoiceExt(_)
                | Self::FlatPduEnvelope(_)
        )
    }

    /// Returns `true` if this logical type is a flattened nominal APER ProtocolIE struct/enum.
    #[inline]
    pub const fn is_flat_nominal(&self) -> bool {
        matches!(
            self,
            Self::FlatIeContainer(_) | Self::FlatChoiceExt(_) | Self::FlatPduEnvelope(_)
        )
    }
}

/// Summary counts of 3GPP ProtocolIE flattened shapes in [`DataModel`] (for Studio / CLI stats).
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct FlatModelStats {
    /// Flattened L2 `ProtocolIE-Container` structs.
    pub container_count: usize,
    /// Flattened L3 non-empty `ProtocolExtensionContainer` structs.
    pub ext_container_count: usize,
    /// Flattened L3 empty `{ ... }` extension aliases.
    pub empty_ext_count: usize,
    /// Flattened L1 `CHOICE`s with promoted `choice-Extensions`.
    pub choice_ext_count: usize,
    /// Flattened top-level PDU envelopes.
    pub pdu_envelope_count: usize,
    /// Flattened L1 `SEQUENCE OF ProtocolIE-SingleContainer` lists.
    pub single_ie_list_count: usize,
    /// Wrapper types eliminated by flattening.
    pub suppressed_count: usize,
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
    /// Unified first-class logical type graph keyed by active (non-suppressed) [`TypeId`].
    pub types: BTreeMap<TypeId, LogicalType>,
    /// Reachable [`TypeId`]s eliminated by `--flatten-protocol-ie` (not present in `types`).
    pub suppressed_types: BTreeSet<TypeId>,
    /// Reachable composite [`TypeId`]s participating in any runtime recursion cycle (computed via
    /// linear-time Tarjan SCC; guarded via `BitReader::enter_depth` / `exit_depth`).
    pub recursive_types: BTreeSet<TypeId>,
    /// Reachable [`TypeId`]s whose generated Rust type requires a lifetime parameter `<'a>`.
    pub needs_lifetime: BTreeSet<TypeId>,
}

impl DataModel {
    /// Returns the unified [`LogicalType`] for an active `tid`, or `None` if suppressed/unreachable.
    #[inline]
    pub fn logical_type(&self, tid: TypeId) -> Option<&LogicalType> {
        self.types.get(&tid)
    }

    /// Iterates over all active (non-suppressed) `(TypeId, &LogicalType)` pairs in deterministic order.
    #[inline]
    pub fn active_types(&self) -> impl Iterator<Item = (TypeId, &LogicalType)> {
        self.types.iter().map(|(&tid, lt)| (tid, lt))
    }

    /// Returns `true` if `tid` is an active nominal `pub struct` / `pub enum` type.
    #[inline]
    pub fn is_nominal(&self, tid: TypeId) -> bool {
        self.types.get(&tid).is_some_and(LogicalType::is_nominal)
    }

    /// Returns `true` if `tid` was eliminated by `--flatten-protocol-ie`.
    #[inline]
    pub fn is_flat_suppressed(&self, tid: TypeId) -> bool {
        self.suppressed_types.contains(&tid)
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

    /// Summarizes 3GPP ProtocolIE flattening statistics directly from `self.types` and `suppressed_types`.
    pub fn flat_stats(&self) -> FlatModelStats {
        let mut s = FlatModelStats {
            suppressed_count: self.suppressed_types.len(),
            ..FlatModelStats::default()
        };
        for lt in self.types.values() {
            match lt {
                LogicalType::FlatIeContainer(c) if c.is_ext_container => {
                    s.ext_container_count += 1;
                }
                LogicalType::FlatIeContainer(_) => s.container_count += 1,
                LogicalType::FlatEmptyExt => s.empty_ext_count += 1,
                LogicalType::FlatChoiceExt(_) => s.choice_ext_count += 1,
                LogicalType::FlatPduEnvelope(_) => s.pdu_envelope_count += 1,
                LogicalType::FlatSingleIeList(_) => s.single_ie_list_count += 1,
                _ => {}
            }
        }
        s
    }
}

/// Builds the frozen Phase 1 [`DataModel`] from `tables` and the strictly-sliced [`ModelConfig`].
pub fn build_data_model(
    tables: &IrTables<'_>,
    config: &ModelConfig,
) -> Result<DataModel, CodegenError> {
    if tables.aper_types.len() != tables.uper_types.len() {
        return Err(CodegenError::InvalidIr(
            "aper_types and uper_types table length mismatch".to_owned(),
        ));
    }

    let ir = RuleIrView::new(tables, config.rule);

    // 1. Resolve root TypeIds (at least one explicit root is required).
    let roots = resolve_roots(&ir, &config.roots)?;

    // 2. Compute deterministic reachable closure.
    let reachable = compute_reachable(tables, &ir, &roots);

    // 3. Detect value-containment cycles (layout boxing) and Tarjan SCC runtime recursion cycles.
    let boxed_edges = detect_cycles(tables, &ir, &roots, &reachable);
    let recursive_types = detect_recursive_types(tables, &ir, &reachable);

    // 4. Opt-in 3GPP ProtocolIE structural flattening (APER-only) — strictly part of DataModel.
    let flat_ie = if config.rule == CodegenRule::Aper && config.flatten_protocol_ie {
        Some(flatten_ie::analyze_flat_ie(
            tables,
            &roots,
            &reachable,
            &boxed_edges,
        ))
    } else {
        None
    };

    // 5. Resolve per-edge `EdgeStorage` (`BoxedRef` first; `ArenaRef` takes precedence) and embed
    //    it directly inside the materialized `LogicalType` graph.
    let mut edge_storages = BTreeMap::new();
    for &edge in &boxed_edges {
        edge_storages.insert(edge, EdgeStorage::BoxedRef);
    }
    if let Some(ref fp) = flat_ie {
        for &(parent, offset) in &fp.arena_ref_members {
            edge_storages.insert((parent, BoxEdge::Member(offset)), EdgeStorage::ArenaRef);
        }
    }

    let suppressed_types = flat_ie
        .as_ref()
        .map_or_else(BTreeSet::new, |fp| fp.suppressed_types.clone());

    // 6. Materialize unified self-contained `LogicalType` graph for all active types.
    let types = build_logical_types(
        tables,
        &ir,
        &reachable,
        &edge_storages,
        &suppressed_types,
        flat_ie.as_ref(),
    );

    // 7. Compute lifetime `'a` fixed-point directly over the unified `LogicalType` graph.
    let needs_lifetime = compute_lifetimes(&ir, &types);

    Ok(DataModel {
        rule: config.rule,
        roots,
        reachable,
        types,
        suppressed_types,
        recursive_types,
        needs_lifetime,
    })
}

fn resolve_roots(ir: &RuleIrView<'_>, names: &[String]) -> Result<Vec<TypeId>, CodegenError> {
    if names.is_empty() {
        return Err(CodegenError::EmptyRoots);
    }
    if !ir.has_debug() {
        return Err(CodegenError::InvalidConfig(
            "cannot resolve named `--root` types when IrTables has no DebugMeta".to_owned(),
        ));
    }

    let type_count = ir.type_count();
    let mut roots = Vec::with_capacity(names.len());
    for name in names {
        let mut found = None;
        for idx in 0..type_count {
            let tid = TypeId::new(idx as u32);
            if ir.type_name(tid) == Some(name.as_str()) {
                found = Some(tid);
                break;
            }
        }
        let Some(tid) = found else {
            return Err(CodegenError::UnknownRootType(name.clone()));
        };
        if !roots.contains(&tid) {
            roots.push(tid);
        }
    }
    Ok(roots)
}

fn compute_reachable(tables: &IrTables<'_>, ir: &RuleIrView<'_>, roots: &[TypeId]) -> Vec<TypeId> {
    let type_count = ir.type_count();
    let mut visited = BTreeSet::new();
    let mut queue = VecDeque::new();

    for &r in roots {
        if r.is_valid() && r.index() < type_count && visited.insert(r) {
            queue.push_back(r);
        }
    }

    while let Some(tid) = queue.pop_front() {
        let Some(kind) = ir.type_kind(tid) else {
            continue;
        };
        let Some((payload_start, payload_count, ext_count)) = ir.payload_header(tid) else {
            continue;
        };

        let mut enqueue = |child: TypeId| {
            if child.is_valid() && child.index() < type_count && visited.insert(child) {
                queue.push_back(child);
            }
        };

        match kind {
            TypeKind::Alias | TypeKind::SequenceOf | TypeKind::SetOf => {
                enqueue(TypeId::new(payload_start));
            }
            TypeKind::Sequence | TypeKind::Set | TypeKind::Choice => {
                let start = payload_start as usize;
                let total = usize::from(payload_count) + usize::from(ext_count);
                if let Some(members) = tables.members.get(start..start + total) {
                    for m in members {
                        enqueue(m.type_id);
                        if m.default_or_ioc != NO_DEFAULT_OR_IOC {
                            if MemberFlags::has(m.flags, MemberFlags::OPEN_TYPE) {
                                let sid = IocSetId::new(m.default_or_ioc);
                                for (_, target) in ir.ioc_entries(sid) {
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
                if payload_start != NO_PAYLOAD {
                    let sid = IocSetId::new(payload_start);
                    for (_, target) in ir.ioc_entries(sid) {
                        enqueue(target);
                    }
                }
            }
            TypeKind::BitString | TypeKind::OctetString if payload_start != NO_PAYLOAD => {
                enqueue(TypeId::new(payload_start));
            }
            _ => {}
        }
    }

    visited.into_iter().collect()
}

/// Detects recursive value-containment cycles and returns back-edges that must be boxed
/// (`&'a Child<'a>` via `BumpArena::alloc_one`) to guarantee finite Rust struct/enum sizes.
fn detect_cycles(
    tables: &IrTables<'_>,
    ir: &RuleIrView<'_>,
    roots: &[TypeId],
    reachable: &[TypeId],
) -> BTreeSet<(TypeId, BoxEdge)> {
    let mut boxed = BTreeSet::new();
    let mut visiting = BTreeSet::new();
    let mut visited = BTreeSet::new();

    fn dfs(
        tables: &IrTables<'_>,
        ir: &RuleIrView<'_>,
        raw_tid: TypeId,
        visiting: &mut BTreeSet<TypeId>,
        visited: &mut BTreeSet<TypeId>,
        boxed: &mut BTreeSet<(TypeId, BoxEdge)>,
    ) {
        let tid = ir.resolve_alias(raw_tid);
        if visited.contains(&tid) || visiting.contains(&tid) {
            return;
        }
        let Some(kind) = ir.type_kind(tid) else {
            return;
        };
        let Some((payload_start, payload_count, ext_count)) = ir.payload_header(tid) else {
            return;
        };

        visiting.insert(tid);

        match kind {
            TypeKind::Sequence | TypeKind::Set | TypeKind::Choice => {
                let start = payload_start as usize;
                let total = usize::from(payload_count) + usize::from(ext_count);
                if let Some(members) = tables.members.get(start..start + total) {
                    for (idx, m) in members.iter().enumerate() {
                        let target = ir.resolve_alias(m.type_id);
                        if visiting.contains(&target) {
                            boxed.insert((tid, BoxEdge::Member(idx)));
                        } else if !visited.contains(&target) {
                            dfs(tables, ir, target, visiting, visited, boxed);
                        }
                    }
                }
            }
            TypeKind::SequenceOf | TypeKind::SetOf => {
                if let Some((StorageRepr::StaticCapVec, cap)) = ir.storage_info(tid) {
                    if cap > 0 {
                        let elem = ir.resolve_alias(TypeId::new(payload_start));
                        if visiting.contains(&elem) {
                            boxed.insert((tid, BoxEdge::SeqOfElem));
                        } else if !visited.contains(&elem) {
                            dfs(tables, ir, elem, visiting, visited, boxed);
                        }
                    }
                }
            }
            TypeKind::OpenType => {
                if let Some(sid) = ir.open_type_ioc_set(tid) {
                    for (key, target_raw) in ir.ioc_entries(sid) {
                        let target = ir.resolve_alias(target_raw);
                        if visiting.contains(&target) {
                            boxed.insert((tid, BoxEdge::IocKey(key)));
                        } else if !visited.contains(&target) {
                            dfs(tables, ir, target, visiting, visited, boxed);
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
        dfs(tables, ir, r, &mut visiting, &mut visited, &mut boxed);
    }
    for &t in reachable {
        dfs(tables, ir, t, &mut visiting, &mut visited, &mut boxed);
    }

    boxed
}

/// Identifies every reachable composite [`TypeId`] (`SEQUENCE`/`SET`/`CHOICE`) that can reach itself
/// in the full runtime decode call graph, using linear-time Tarjan SCC (`O(V + E)`).
fn detect_recursive_types(
    tables: &IrTables<'_>,
    ir: &RuleIrView<'_>,
    reachable: &[TypeId],
) -> BTreeSet<TypeId> {
    let mut adj: BTreeMap<TypeId, Vec<TypeId>> = BTreeMap::new();
    for &raw_tid in reachable {
        let tid = ir.resolve_alias(raw_tid);
        let Some(kind) = ir.type_kind(tid) else {
            continue;
        };
        let Some((payload_start, payload_count, ext_count)) = ir.payload_header(tid) else {
            continue;
        };
        let entry = adj.entry(tid).or_default();
        match kind {
            TypeKind::Sequence | TypeKind::Set | TypeKind::Choice => {
                let start = payload_start as usize;
                let total = usize::from(payload_count) + usize::from(ext_count);
                if let Some(members) = tables.members.get(start..start + total) {
                    for m in members {
                        entry.push(ir.resolve_alias(m.type_id));
                    }
                }
            }
            TypeKind::SequenceOf | TypeKind::SetOf => {
                entry.push(ir.resolve_alias(TypeId::new(payload_start)));
            }
            TypeKind::OpenType => {
                if let Some(sid) = ir.open_type_ioc_set(tid) {
                    for (_, target) in ir.ioc_entries(sid) {
                        entry.push(ir.resolve_alias(target));
                    }
                }
            }
            _ => {}
        }
    }

    let nodes: Vec<TypeId> = adj.keys().copied().collect();
    let node_to_idx: BTreeMap<TypeId, usize> =
        nodes.iter().enumerate().map(|(i, &t)| (t, i)).collect();
    let n = nodes.len();
    let mut indexed_adj: Vec<Vec<usize>> = vec![Vec::new(); n];
    for (i, &tid) in nodes.iter().enumerate() {
        if let Some(nexts) = adj.get(&tid) {
            for &nxt in nexts {
                if let Some(&j) = node_to_idx.get(&nxt) {
                    indexed_adj[i].push(j);
                }
            }
        }
    }

    // Iterative Tarjan SCC to guarantee zero host-stack overflow on deep 3GPP type graphs.
    let mut next_index = 0u32;
    let mut disc: Vec<u32> = vec![u32::MAX; n];
    let mut low: Vec<u32> = vec![0; n];
    let mut on_stack: Vec<bool> = vec![false; n];
    let mut tarjan_stack: Vec<usize> = Vec::with_capacity(n);
    let mut recursive = BTreeSet::new();

    for start in 0..n {
        if disc[start] != u32::MAX {
            continue;
        }
        // Frame: (node_idx, next_edge_cursor)
        let mut call_stack: Vec<(usize, usize)> = vec![(start, 0)];
        disc[start] = next_index;
        low[start] = next_index;
        next_index += 1;
        tarjan_stack.push(start);
        on_stack[start] = true;

        while let Some((v, edge_pos)) = call_stack.last_mut() {
            let v = *v;
            if *edge_pos < indexed_adj[v].len() {
                let w = indexed_adj[v][*edge_pos];
                *edge_pos += 1;
                if disc[w] == u32::MAX {
                    disc[w] = next_index;
                    low[w] = next_index;
                    next_index += 1;
                    tarjan_stack.push(w);
                    on_stack[w] = true;
                    call_stack.push((w, 0));
                } else if on_stack[w] {
                    low[v] = low[v].min(disc[w]);
                }
            } else {
                call_stack.pop();
                if let Some(&(parent, _)) = call_stack.last() {
                    low[parent] = low[parent].min(low[v]);
                }
                if low[v] == disc[v] {
                    let mut scc = Vec::new();
                    while let Some(w) = tarjan_stack.pop() {
                        on_stack[w] = false;
                        scc.push(w);
                        if w == v {
                            break;
                        }
                    }
                    let is_cycle = scc.len() > 1 || indexed_adj[v].contains(&v);
                    if is_cycle {
                        for idx in scc {
                            let tid = nodes[idx];
                            if matches!(
                                ir.type_kind(tid),
                                Some(TypeKind::Sequence | TypeKind::Set | TypeKind::Choice)
                            ) {
                                recursive.insert(tid);
                            }
                        }
                    }
                }
            }
        }
    }

    recursive
}

/// Materializes the unified first-class [`LogicalType`] map for every active reachable type.
fn build_logical_types(
    tables: &IrTables<'_>,
    ir: &RuleIrView<'_>,
    reachable: &[TypeId],
    edge_storages: &BTreeMap<(TypeId, BoxEdge), EdgeStorage>,
    suppressed: &BTreeSet<TypeId>,
    flat_ie: Option<&FlatIePlan>,
) -> BTreeMap<TypeId, LogicalType> {
    let mut out = BTreeMap::new();

    for &tid in reachable {
        if suppressed.contains(&tid) {
            continue;
        }
        if let Some(fp) = flat_ie {
            if let Some(c) = fp.containers.get(&tid) {
                out.insert(tid, LogicalType::FlatIeContainer(c.clone()));
                continue;
            }
            if fp.empty_exts.contains(&tid) {
                out.insert(tid, LogicalType::FlatEmptyExt);
                continue;
            }
            if let Some(s) = fp.single_ie_lists.get(&tid) {
                out.insert(tid, LogicalType::FlatSingleIeList(s.clone()));
                continue;
            }
            if let Some(ch) = fp.choice_exts.get(&tid) {
                out.insert(tid, LogicalType::FlatChoiceExt(ch.clone()));
                continue;
            }
            if let Some(env) = fp.pdu_envelopes.get(&tid) {
                out.insert(tid, LogicalType::FlatPduEnvelope(env.clone()));
                continue;
            }
        }

        let Some(kind) = ir.type_kind(tid) else {
            continue;
        };
        let Some((payload_start, payload_count, ext_count)) = ir.payload_header(tid) else {
            continue;
        };

        let logical = match kind {
            TypeKind::Sequence | TypeKind::Set => {
                let start = payload_start as usize;
                let root_cnt = usize::from(payload_count);
                let ext_cnt = usize::from(ext_count);
                let total = root_cnt + ext_cnt;
                let make_field = |offset: usize| -> FieldModel {
                    let m = tables.members[start + offset];
                    let storage = edge_storages
                        .get(&(tid, BoxEdge::Member(offset)))
                        .copied()
                        .unwrap_or(EdgeStorage::Inline);
                    let keyed_open_type =
                        resolve_seq_member_open_type_key(tables, ir, start, root_cnt, total, offset);
                    FieldModel {
                        member_offset: offset,
                        type_id: m.type_id,
                        concrete_tid: ir.resolve_alias(m.type_id),
                        is_optional: m.is_optional(),
                        has_default: m.has_default(),
                        has_preamble_bit: m.has_preamble_bit(),
                        is_extension: m.is_extension(),
                        storage,
                        keyed_open_type,
                    }
                };

                let mut root_fields = Vec::with_capacity(root_cnt);
                let mut opt_root_count = 0usize;
                for offset in 0..root_cnt {
                    let f = make_field(offset);
                    if f.has_preamble_bit {
                        opt_root_count += 1;
                    }
                    root_fields.push(f);
                }

                let mut ext_items = Vec::new();
                let mut ei = 0usize;
                while ei < ext_cnt {
                    let mo = root_cnt + ei;
                    let m = tables.members[start + mo];
                    if m.ext_group_idx != NO_EXT_GROUP {
                        let g_idx = m.ext_group_idx;
                        let mut fields = vec![make_field(mo)];
                        ei += 1;
                        while ei < ext_cnt
                            && tables.members[start + root_cnt + ei].ext_group_idx == g_idx
                        {
                            fields.push(make_field(root_cnt + ei));
                            ei += 1;
                        }
                        let (preamble_bits, all_optional) = tables
                            .ext_groups
                            .get(usize::from(g_idx))
                            .map_or((0, false), |g| {
                                (
                                    g.preamble_bits,
                                    ExtGroupFlags::has(g.flags, ExtGroupFlags::ALL_OPTIONAL),
                                )
                            });
                        ext_items.push(ExtItemModel::Group {
                            fields,
                            preamble_bits,
                            all_optional,
                        });
                    } else {
                        ext_items.push(ExtItemModel::Standalone(make_field(mo)));
                        ei += 1;
                    }
                }

                LogicalType::Struct(StructModel {
                    kind,
                    extensible: ir.is_extensible(tid),
                    has_aper_align_flags: ir.has_aper_align_flags(tid),
                    preamble_bits_hint: ir.preamble_bits_hint(tid),
                    members_start: payload_start,
                    root_fields,
                    ext_items,
                    total_field_count: total,
                    opt_root_count,
                })
            }
            TypeKind::Choice => {
                let start = payload_start as usize;
                let root_cnt = usize::from(payload_count);
                let ext_cnt = usize::from(ext_count);
                let make_arm = |offset: usize| -> ChoiceArmModel {
                    let m = tables.members[start + offset];
                    let storage = edge_storages
                        .get(&(tid, BoxEdge::Member(offset)))
                        .copied()
                        .unwrap_or(EdgeStorage::Inline);
                    ChoiceArmModel {
                        member_offset: offset,
                        type_id: m.type_id,
                        concrete_tid: ir.resolve_alias(m.type_id),
                        storage,
                    }
                };
                let root_arms = (0..root_cnt).map(make_arm).collect();
                let ext_arms = (root_cnt..root_cnt + ext_cnt).map(make_arm).collect();
                LogicalType::Choice(ChoiceModel {
                    extensible: ir.is_extensible(tid),
                    members_start: payload_start,
                    root_arms,
                    ext_arms,
                })
            }
            TypeKind::Enumerated => {
                let extensible = ir.is_extensible(tid);
                let repr_bits = non_ext_enum_repr_bits(usize::from(payload_count));
                let fast_ext_enum =
                    extensible && ext_count == 0 && payload_count < u16::MAX;
                LogicalType::Enum(EnumModel {
                    extensible,
                    root_count: payload_count,
                    ext_count,
                    values_start: payload_start,
                    repr_bits,
                    fast_ext_enum,
                })
            }
            TypeKind::SequenceOf | TypeKind::SetOf => {
                let elem_tid = TypeId::new(payload_start);
                let (size_lb, size_ub, size_extensible) = ir.size_bounds(tid);
                let static_cap = match ir.storage_info(tid) {
                    Some((StorageRepr::StaticCapVec, cap)) if cap > 0 => cap,
                    _ => 0,
                };
                let elem_storage = edge_storages
                    .get(&(tid, BoxEdge::SeqOfElem))
                    .copied()
                    .unwrap_or(EdgeStorage::Inline);
                LogicalType::SeqOf(SeqOfModel {
                    elem_tid,
                    elem_concrete: ir.resolve_alias(elem_tid),
                    elem_storage,
                    size_lb,
                    size_ub,
                    size_extensible,
                    static_cap,
                })
            }
            TypeKind::OpenType => {
                if let Some(sid) = ir.open_type_ioc_set(tid) {
                    let extensible = ir
                        .ioc_set(sid)
                        .is_some_and(vasn_ir::IocSetEntry::is_extensible);
                    let entries = ir
                        .ioc_entries(sid)
                        .into_iter()
                        .map(|(key, target_tid)| {
                            let storage = edge_storages
                                .get(&(tid, BoxEdge::IocKey(key)))
                                .copied()
                                .unwrap_or(EdgeStorage::Inline);
                            OpenTypeEntryModel {
                                key,
                                target_tid,
                                concrete_tid: ir.resolve_alias(target_tid),
                                storage,
                            }
                        })
                        .collect();
                    LogicalType::KeyedOpenType(OpenTypeModel {
                        ioc_set_id: sid,
                        extensible,
                        entries,
                    })
                } else {
                    LogicalType::Leaf(TypeKind::OpenType)
                }
            }
            TypeKind::Alias => {
                let target = TypeId::new(payload_start);
                LogicalType::Alias {
                    target,
                    concrete: ir.resolve_alias(tid),
                }
            }
            other => LogicalType::Leaf(other),
        };

        out.insert(tid, logical);
    }

    out
}

fn resolve_seq_member_open_type_key(
    tables: &IrTables<'_>,
    ir: &RuleIrView<'_>,
    start: usize,
    root_cnt: usize,
    total: usize,
    member_offset: usize,
) -> Option<KeyedOpenTypeRef> {
    if member_offset >= total {
        return None;
    }
    let m = tables.members.get(start + member_offset)?;
    let sid = if MemberFlags::has(m.flags, MemberFlags::OPEN_TYPE)
        && m.default_or_ioc != NO_DEFAULT_OR_IOC
    {
        let s = IocSetId::new(m.default_or_ioc);
        if ir.ioc_entries(s).is_empty() {
            return None;
        }
        s
    } else {
        ir.open_type_ioc_set(m.type_id)?
    };
    let set = ir.ioc_set(sid)?;
    if set.key_member_offset >= 0 {
        return None;
    }
    let key_idx = (member_offset as isize) + (set.key_member_offset as isize);
    if key_idx < 0 || (key_idx as usize) >= root_cnt {
        return None;
    }
    Some(KeyedOpenTypeRef {
        key_member_offset: key_idx as usize,
        ioc_set_id: sid,
    })
}

/// Fixed-point lifetime `'a` analysis computed directly over the unified [`LogicalType`] graph.
fn compute_lifetimes(
    ir: &RuleIrView<'_>,
    types: &BTreeMap<TypeId, LogicalType>,
) -> BTreeSet<TypeId> {
    let mut needs = BTreeSet::new();

    for (&tid, ltype) in types {
        let base_borrows = match ltype {
            LogicalType::FlatEmptyExt
            | LogicalType::FlatSingleIeList(_)
            | LogicalType::FlatChoiceExt(_)
            | LogicalType::FlatPduEnvelope(_) => true,
            LogicalType::FlatIeContainer(c) => {
                c.extensible || c.entries.iter().any(|e| e.use_arena_ref)
            }
            LogicalType::Struct(s) => s.all_fields().any(|f| f.storage != EdgeStorage::Inline),
            LogicalType::Choice(c) => {
                c.extensible
                    || c.root_arms
                        .iter()
                        .chain(c.ext_arms.iter())
                        .any(|a| a.storage != EdgeStorage::Inline)
            }
            LogicalType::KeyedOpenType(ot) => {
                ot.extensible || ot.entries.iter().any(|e| e.storage != EdgeStorage::Inline)
            }
            LogicalType::SeqOf(so) => {
                if so.static_cap > 0 {
                    so.elem_storage != EdgeStorage::Inline
                } else {
                    true
                }
            }
            LogicalType::Leaf(kind) => match *kind {
                TypeKind::BitString => ir.inline_bit_string(tid).is_none(),
                TypeKind::OctetString => ir.inline_octet_string(tid).is_none(),
                k if k.is_character_string() => true,
                TypeKind::ObjectIdentifier
                | TypeKind::RelativeOid
                | TypeKind::Real
                | TypeKind::External
                | TypeKind::OpenType => true,
                _ => false,
            },
            LogicalType::Enum(_) | LogicalType::Alias { .. } => false,
        };
        if base_borrows {
            needs.insert(tid);
        }
    }

    let mut changed = true;
    while changed {
        changed = false;
        for (&tid, ltype) in types {
            if needs.contains(&tid) {
                continue;
            }
            let borrows_child = match ltype {
                LogicalType::Alias { target, .. } => needs.contains(target),
                LogicalType::SeqOf(so) => needs.contains(&so.elem_tid),
                LogicalType::Struct(s) => s.all_fields().any(|f| needs.contains(&f.type_id)),
                LogicalType::Choice(c) => c
                    .root_arms
                    .iter()
                    .chain(c.ext_arms.iter())
                    .any(|a| needs.contains(&a.type_id)),
                LogicalType::KeyedOpenType(ot) => {
                    ot.entries.iter().any(|e| needs.contains(&e.target_tid))
                }
                LogicalType::FlatIeContainer(c) => {
                    c.entries.iter().any(|e| needs.contains(&e.target_tid))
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{CompilerConfig, compile_sources};

    #[test]
    fn tarjan_scc_detects_direct_mutual_and_seq_of_cycles_without_false_positives() {
        let src = r#"
TestCycles DEFINITIONS AUTOMATIC TAGS ::= BEGIN
    Leaf ::= SEQUENCE { a INTEGER (0..15), b BOOLEAN }
    Diamond ::= SEQUENCE { left Leaf, right Leaf }
    SelfLoop ::= SEQUENCE { x INTEGER (0..7), next SelfLoop OPTIONAL }
    MutualA ::= SEQUENCE { b MutualB OPTIONAL }
    MutualB ::= SEQUENCE { a MutualA OPTIONAL }
    ViaList ::= SEQUENCE { items SEQUENCE (SIZE(0..4)) OF ViaList }
    Root ::= SEQUENCE {
        d Diamond,
        s SelfLoop,
        m MutualA,
        l ViaList
    }
END
"#;
        let compiled = compile_sources(&[("cycles.asn", src)], &CompilerConfig::default())
            .expect("compile TestCycles");
        let tables = compiled.tables.as_view();
        let cfg = ModelConfig {
            rule: CodegenRule::Uper,
            roots: vec!["Root".to_owned()],
            flatten_protocol_ie: false,
        };
        let model = build_data_model(&tables, &cfg).expect("build model");
        let ir = RuleIrView::new(&tables, CodegenRule::Uper);
        let find = |name: &str| {
            model
                .reachable
                .iter()
                .copied()
                .find(|&t| ir.type_name(t) == Some(name))
                .expect(name)
        };

        assert!(!model.is_recursive(find("Leaf")));
        assert!(!model.is_recursive(find("Diamond")));
        assert!(!model.is_recursive(find("Root")));
        assert!(model.is_recursive(find("SelfLoop")));
        assert!(model.is_recursive(find("MutualA")));
        assert!(model.is_recursive(find("MutualB")));
        assert!(model.is_recursive(find("ViaList")));

        // Diamond and Leaf are pure value types (no lifetime), while SelfLoop/MutualA/ViaList need `'a`.
        assert!(!model.has_lifetime(find("Leaf")));
        assert!(!model.has_lifetime(find("Diamond")));
        assert!(model.has_lifetime(find("SelfLoop")));
        assert!(model.has_lifetime(find("MutualA")));
        assert!(model.has_lifetime(find("ViaList")));
        assert!(model.has_lifetime(find("Root")));

        // Verify LogicalType populated for every active type.
        let leaf_tid = find("Leaf");
        assert!(matches!(
            model.logical_type(leaf_tid),
            Some(LogicalType::Struct(s)) if s.root_fields.len() == 2
        ));
    }
}
