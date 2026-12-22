//! Opt-in 3GPP ProtocolIE structural flattening analysis (`--flatten-protocol-ie`).
//!
//! Structurally detects 3GPP container idioms directly from `vasn-ir` (zero hardcoded protocol names,
//! working uniformly across S1AP, X2AP, NGAP, XnAP, F1AP, E1AP, etc.) and builds a [`FlatIePlan`]
//! attached to [`crate::codegen::model::DataModel`]:
//!
//! - **L1-List**: `SEQUENCE OF ProtocolIE-SingleContainer` unwrapped directly to `&'a [Item<'a>]`;
//! - **L1-ChoiceExt**: `CHOICE` with `choice-Extensions: ProtocolIE-SingleContainer {{ ExtIEs }}`
//!   promoted into sibling enum variants + `UnknownExt(RawProtocolIe<'a>)`;
//! - **L2**: `ProtocolIE-Container` (`SIZE(0..65535)`) and its 1-field outer wrapper `SEQUENCE`
//!   collapsed into 1 flat `#[repr(C)]` struct (mandatory -> `T`, optional `<= 64 B` -> `AsnOpt<T>`,
//!   optional `> 64 B` -> `Option<&'a T>`, extensible -> `unknown_ies: &'a [RawProtocolIe<'a>]`);
//! - **L3**: `ProtocolExtensionContainer` (`SIZE(1..65535)`) unified behind `Option<&'a FooExt<'a>>`
//!   (`type FooExt<'a> = RawExtContainer<'a>` when empty, flat `#[repr(C)]` struct when non-empty);
//! - **Top-Level PDU Envelopes**: 3-field `ProcedureCode (0..255)` + `Criticality` + `OpenType`
//!   (`InitiatingMessage` / `SuccessfulOutcome` / `UnsuccessfulOutcome`) collapsed into 1
//!   `#[repr(C, u16)]` enum with `&'a Msg<'a>` variants + `Unknown(RawProtocolIe<'a>)`.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use vasn_ir::{
    IocSetId, IrTables, NO_DECL_RANK, NO_PRESENCE, PRESENCE_MANDATORY, StorageRepr, TypeId,
    TypeKind,
};

use crate::codegen::ir_view::{IntScalar, RuleIrView};
use crate::codegen::model::{BoxEdge, ChoiceArmModel, EdgeStorage};
use crate::codegen::profile::CodegenRule;

/// Optional IE byte-size threshold above which optional IEs inside a flattened L2/L3 container
/// are automatically boxed behind an 8-byte `Option<&'a T>` (`FieldOptionalKind::OPT_ARENA_REF`).
pub const FLAT_IE_OPT_BOX_THRESHOLD_BYTES: usize = 64;

/// Maximum IE count supported by a single `u64` presence/seen bitmask in `FlatIeContainerLayout`.
pub const FLAT_IE_MAX_ENTRIES: usize = 64;

/// One known IE / procedure entry in a flattened container, choice extension, or PDU envelope.
#[derive(Clone, Debug)]
pub struct FlatIeEntry {
    /// 3GPP `ProtocolIE-ID` / `ProtocolExtensionID` (`0..=65535`) or `ProcedureCode` (`0..=255`).
    pub id: u16,
    /// Canonical 3GPP `Criticality` (`0 = reject`, `1 = ignore`, `2 = notify`).
    pub criticality: u8,
    /// `true` iff `PRESENCE mandatory` (`false` for `optional` / `conditional`).
    pub is_mandatory: bool,
    /// Concrete/alias target value [`TypeId`] carried inside the open type.
    pub target_tid: TypeId,
    /// Optional symbolic key identifier from `DebugMeta::ioc_key_name` (e.g. `"id-NAS-PDU"`).
    pub key_name: Option<String>,
    /// `true` if stored behind an 8-byte arena reference (`Option<&'a T>` or `&'a T`).
    pub use_arena_ref: bool,
}

/// Flattened L2 `ProtocolIE-Container` (collapsed onto outer 1-field wrapper `SEQUENCE` or
/// standalone `SEQUENCE OF`) or L3 non-empty `ProtocolExtensionContainer`.
#[derive(Clone, Debug)]
pub struct FlatIeContainerPlan {
    /// Underlying `SEQUENCE OF` container [`TypeId`].
    pub seq_of_tid: TypeId,
    /// Underlying keyed `OpenType` [`TypeId`].
    pub ot_tid: TypeId,
    /// `true` if outer wrapper `SEQUENCE { protocolIEs ..., ... }` has a 1-bit extension marker.
    pub has_outer_seq_ext: bool,
    /// `true` if the IOC object set has `...` (emits trailing `unknown_ies: &'a [RawProtocolIe<'a>]`).
    pub extensible: bool,
    /// `true` for L3 `ProtocolExtensionContainer` (`SIZE(1..65535)`), `false` for L2 (`SIZE(0..65535)`).
    pub is_ext_container: bool,
    /// Known IEs in **strict ASN.1 object-set declaration order** (3GPP TS 36.413 §9.3.0 / 38.413 §9.4.0).
    pub entries: Vec<FlatIeEntry>,
}

/// Flattened L1 `SEQUENCE OF ProtocolIE-SingleContainer` unwrapped directly to `&'a [Inner<'a>]`.
#[derive(Clone, Debug)]
pub struct FlatSingleIeListPlan {
    /// Expected 3GPP `ProtocolIE-ID` (`0..=65535`).
    pub ie_id: u16,
    /// Canonical 3GPP `Criticality` (`0..=2`).
    pub criticality: u8,
    /// `true` if key is 8-bit `0..=255` instead of 16-bit `0..=65535`.
    pub key_u8: bool,
    /// Unwrapped inner element [`TypeId`].
    pub inner_tid: TypeId,
    /// Lower bound of `SIZE(lb..ub)`.
    pub lb: u32,
    /// Upper bound of `SIZE(lb..ub)` (`u32::MAX` if unbounded).
    pub ub: u32,
    /// `true` if the `SIZE` constraint is extensible.
    pub size_extensible: bool,
}

/// Flattened L1 `CHOICE` with promoted `choice-Extensions: ProtocolIE-SingleContainer {{ ExtIEs }}`.
#[derive(Clone, Debug)]
pub struct FlatChoiceExtPlan {
    /// Total root alternatives on the wire (including the `choice-Extensions` arm).
    pub wire_root_count: u16,
    /// Wire index of the `choice-Extensions` arm (`0..wire_root_count`).
    pub ext_alt_idx: u16,
    /// Underlying keyed `OpenType` [`TypeId`].
    pub ext_ot_tid: TypeId,
    /// Original `members` table start offset (for debug variant name lookup).
    pub members_start: u32,
    /// Member offsets of regular (non-`choice-Extensions`) root alternatives in wire order.
    pub regular_member_offsets: Vec<usize>,
    /// Regular (non-`choice-Extensions`) root alternatives in wire order (self-contained for Phases 2–4).
    pub regular_arms: Vec<ChoiceArmModel>,
    /// Promoted known entries from `ExtIEs` in ASN.1 declaration order.
    pub ext_entries: Vec<FlatIeEntry>,
}

/// Flattened top-level 3GPP PDU envelope (`InitiatingMessage` / `SuccessfulOutcome` / `UnsuccessfulOutcome`).
#[derive(Clone, Debug)]
pub struct FlatPduEnvelopePlan {
    /// Underlying keyed `OpenType` [`TypeId`].
    pub ot_tid: TypeId,
    /// `true` for 16-bit key (`0..=65535`), `false` for 8-bit `ProcedureCode` (`0..=255`).
    pub key_u16: bool,
    /// Known procedures in **sorted key order** (matches `ioc_keys_u16` directly for 6-ISA SIMD lookup).
    pub entries: Vec<FlatIeEntry>,
}

/// Complete Phase 1 flattening analysis lowered into `LogicalType::Flat*` on [`crate::codegen::model::DataModel`]
/// when `--flatten-protocol-ie` is active.
#[derive(Clone, Debug, Default)]
pub(super) struct FlatIePlan {
    /// Flattened L2 containers (wrapper `SEQUENCE` or standalone `SEQUENCE OF`) and L3 non-empty ext containers.
    pub containers: BTreeMap<TypeId, FlatIeContainerPlan>,
    /// Flattened L3 empty `{ ... }` `ProtocolExtensionContainer`s (`pub type FooExt<'a> = RawExtContainer<'a>`).
    pub empty_exts: BTreeSet<TypeId>,
    /// Flattened L1 `SEQUENCE OF ProtocolIE-SingleContainer` lists (`&'a [Item<'a>]`).
    pub single_ie_lists: BTreeMap<TypeId, FlatSingleIeListPlan>,
    /// Flattened L1 `CHOICE`s with promoted `choice-Extensions`.
    pub choice_exts: BTreeMap<TypeId, FlatChoiceExtPlan>,
    /// Flattened top-level PDU envelopes (`InitiatingMessage`, `SuccessfulOutcome`, `UnsuccessfulOutcome`).
    pub pdu_envelopes: BTreeMap<TypeId, FlatPduEnvelopePlan>,
    /// Normal `SEQUENCE`/`SET` `(parent_tid, member_offset)` edges stored as arena references
    /// (`Option<&'a FooExt<'a>>` when optional, `&'a FooExt<'a>` when mandatory) for uniform L3 shape.
    pub arena_ref_members: BTreeSet<(TypeId, usize)>,
    /// Types in `reachable` eliminated by flattening (no longer referenced after unwrapping).
    pub suppressed_types: BTreeSet<TypeId>,
}

impl FlatIePlan {
    /// Returns `true` if `tid` emits a nominal `pub struct` or `pub enum` due to flattening
    /// (including `SEQUENCE OF` types promoted to nominal structs for L3/standalone containers).
    #[inline]
    fn is_flat_nominal(&self, tid: TypeId) -> bool {
        self.containers.contains_key(&tid)
            || self.choice_exts.contains_key(&tid)
            || self.pdu_envelopes.contains_key(&tid)
    }

    /// Returns `true` if `tid` is an L3 empty extension alias (`pub type FooExt<'a> = RawExtContainer<'a>`).
    #[inline]
    fn is_empty_ext(&self, tid: TypeId) -> bool {
        self.empty_exts.contains(&tid)
    }

    /// Returns `true` if `tid` is an L3 extension container (empty or non-empty) whose parent
    /// field should use the uniform release-stable `Option<&'a FooExt<'a>>` representation.
    #[inline]
    fn is_l3_ext_type(&self, tid: TypeId) -> bool {
        self.empty_exts.contains(&tid)
            || self
                .containers
                .get(&tid)
                .is_some_and(|c| c.is_ext_container)
    }
}

/// Structural shape of a 3GPP 3-field IOC carrier `SEQUENCE { key, criticality, value }`.
#[derive(Clone, Debug)]
struct IeFieldShape {
    item_tid: TypeId,
    ot_tid: TypeId,
    sid: IocSetId,
    key_u16: bool,
    extensible: bool,
}

/// Checks whether concrete `item_tid` is a non-extensible 3-field 3GPP IOC carrier:
/// `SEQUENCE { id: INT(0..65535 | 0..255), criticality: ENUM(3), value: OpenType(key=0) }`.
fn match_ie_field_shape(tables: &IrTables<'_>, raw_tid: TypeId) -> Option<IeFieldShape> {
    let ir = RuleIrView::new(tables, CodegenRule::Aper);
    let item_tid = ir.resolve_alias(raw_tid);
    let desc = tables.aper_type(item_tid)?;
    if desc.type_kind() != Some(TypeKind::Sequence)
        || desc.is_extensible()
        || desc.payload_count != 3
        || desc.ext_count != 0
        || desc.preamble_bits != 0
    {
        return None;
    }
    let start = desc.payload_start as usize;
    let m0 = tables.members.get(start)?;
    let m1 = tables.members.get(start + 1)?;
    let m2 = tables.members.get(start + 2)?;
    if m0.has_preamble_bit() || m1.has_preamble_bit() || m2.has_preamble_bit() {
        return None;
    }

    // Member 0: non-extensible INTEGER constrained to (0, 65535) or (0, 255).
    let k_tid = ir.resolve_alias(m0.type_id);
    let k_desc = tables.aper_type(k_tid)?;
    if k_desc.type_kind() != Some(TypeKind::Integer) || k_desc.is_extensible() {
        return None;
    }
    let (klb, kub) = ir.int_constrained_bounds(k_tid)?;
    let key_u16 = match (klb, kub) {
        (0, 65535) => true,
        (0, 255) => false,
        _ => return None,
    };

    // Member 1: non-extensible ENUMERATED with 3 root values (reject=0, ignore=1, notify=2).
    let c_tid = ir.resolve_alias(m1.type_id);
    let c_desc = tables.aper_type(c_tid)?;
    if c_desc.type_kind() != Some(TypeKind::Enumerated)
        || c_desc.is_extensible()
        || c_desc.payload_count != 3
        || c_desc.ext_count != 0
    {
        return None;
    }

    // Member 2: OpenType keyed by member 0 (`key_member_offset == -2`) via an IocSet
    // (including empty `{ ... }` L3 extension sets where `set.count == 0`).
    let ot_tid = ir.resolve_alias(m2.type_id);
    let ot_desc = tables.aper_type(ot_tid)?;
    if ot_desc.type_kind() != Some(TypeKind::OpenType) {
        return None;
    }
    let sid = if vasn_ir::MemberFlags::has(m2.flags, vasn_ir::MemberFlags::OPEN_TYPE)
        && m2.default_or_ioc != vasn_ir::NO_DEFAULT_OR_IOC
    {
        IocSetId::new(m2.default_or_ioc)
    } else if ot_desc.payload_start != vasn_ir::NO_PAYLOAD {
        IocSetId::new(ot_desc.payload_start)
    } else {
        return None;
    };
    let set = tables.ioc.set(sid)?;
    if set.key_member_offset != -2 {
        return None;
    }
    if set.count > 0 && !set.has_criticalities() {
        return None;
    }
    let max_key = if key_u16 { 65535i64 } else { 255i64 };
    for (key, _) in ir.ioc_entries(sid) {
        if !(0..=max_key).contains(&key) {
            return None;
        }
    }

    Some(IeFieldShape {
        item_tid,
        ot_tid,
        sid,
        key_u16,
        extensible: set.is_extensible(),
    })
}

/// Extracts IOC entries from `sid`, optionally requiring valid `PRESENCE` metadata and sorting into
/// ASN.1 object-set declaration order (`decl_ranks`).
///
/// Correctly handles both `IocDispatchKind::DenseLut` (where `types`/`criticalities`/`presences`
/// are indexed by dense slot `key - base_key` and may contain `TypeId::INVALID` holes, e.g. S1AP
/// `SuccessfulOutcome`) and packed `SimdSoaU16`/`SortedI64` tables.
fn extract_ioc_flat_entries(
    tables: &IrTables<'_>,
    sid: IocSetId,
    require_presence: bool,
    sort_by_decl_order: bool,
) -> Option<Vec<FlatIeEntry>> {
    let set = tables.ioc.set(sid)?;
    let kind = set.dispatch_kind()?;
    if matches!(kind, vasn_ir::IocDispatchKind::Empty) || set.count == 0 {
        return Some(Vec::new());
    }
    let types = tables.ioc.types_slice(sid)?;
    let crits = tables.ioc.criticalities_slice(sid)?;
    if crits.len() != types.len() {
        return None;
    }
    let presences = tables.ioc.presences_slice(sid);
    let decl_ranks = tables.ioc.decl_ranks_slice(sid);
    let types_start = set.types_start as usize;

    // Build `(slot, key, target_tid)` list using the exact physical slot index into `types`/`crits`.
    let mut slotted: Vec<(usize, i64, TypeId)> = Vec::new();
    match kind {
        vasn_ir::IocDispatchKind::DenseLut => {
            let base = set.base_or_keys_start as i32 as i64;
            for (slot, &tid) in types.iter().enumerate() {
                if tid.is_valid() {
                    slotted.push((slot, base + slot as i64, tid));
                }
            }
        }
        vasn_ir::IocDispatchKind::SimdSoaU16 => {
            let keys = tables.ioc.keys_u16_slice(sid)?;
            for (slot, (&k, &tid)) in keys.iter().zip(types.iter()).enumerate() {
                if tid.is_valid() {
                    slotted.push((slot, i64::from(k), tid));
                }
            }
        }
        vasn_ir::IocDispatchKind::SortedI64 => {
            let keys = tables.ioc.keys_i64_slice(sid)?;
            for (slot, (&k, &tid)) in keys.iter().zip(types.iter()).enumerate() {
                if tid.is_valid() {
                    slotted.push((slot, k, tid));
                }
            }
        }
        vasn_ir::IocDispatchKind::Empty => return Some(Vec::new()),
    }

    let mut rows: Vec<(u16, usize, FlatIeEntry)> = Vec::with_capacity(slotted.len());
    for (slot, key, target_tid) in slotted {
        let id = u16::try_from(key).ok()?;
        let crit = crits[slot];
        if crit > 2 {
            return None;
        }
        let pres = presences
            .and_then(|ps| ps.get(slot).copied())
            .unwrap_or(NO_PRESENCE);
        if require_presence && pres == NO_PRESENCE {
            return None;
        }
        let is_mandatory = if require_presence {
            pres == PRESENCE_MANDATORY
        } else {
            true
        };
        let rank = decl_ranks
            .and_then(|rs| rs.get(slot).copied())
            .filter(|&r| r != NO_DECL_RANK)
            .unwrap_or(slot as u16);
        let key_name = tables
            .debug
            .and_then(|d| d.ioc_key_name(types_start + slot))
            .map(str::to_owned);
        rows.push((
            rank,
            slot,
            FlatIeEntry {
                id,
                criticality: crit,
                is_mandatory,
                target_tid,
                key_name,
                use_arena_ref: false,
            },
        ));
    }

    if sort_by_decl_order {
        rows.sort_by_key(|&(rank, slot, _)| (rank, slot));
    }
    Some(rows.into_iter().map(|(_, _, e)| e).collect())
}

/// Analyzes all reachable APER types to build a [`FlatIePlan`].
pub(super) fn analyze_flat_ie(
    tables: &IrTables<'_>,
    roots: &[TypeId],
    reachable: &[TypeId],
    boxed_edges: &BTreeSet<(TypeId, BoxEdge)>,
) -> FlatIePlan {
    let ir = RuleIrView::new(tables, CodegenRule::Aper);
    let mut plan = FlatIePlan::default();

    // Candidate L2 `ProtocolIE-Container` (`SIZE(0..65535)`) `SEQUENCE OF` types before
    // checking whether they are collapsed into 1-field outer wrapper `SEQUENCE`s.
    let mut l2_seq_of_candidates: BTreeMap<TypeId, FlatIeContainerPlan> = BTreeMap::new();

    // Pass 1: Scan `SEQUENCE OF` / `SET OF` types for L1-List, L2, and L3 containers.
    for &tid in reachable {
        let Some(desc) = tables.aper_type(tid) else {
            continue;
        };
        if !matches!(desc.type_kind(), Some(TypeKind::SequenceOf | TypeKind::SetOf)) {
            continue;
        }
        let is_static_cap =
            desc.storage() == Some(StorageRepr::StaticCapVec) && desc.static_cap > 0;
        if is_static_cap || boxed_edges.contains(&(tid, BoxEdge::SeqOfElem)) {
            continue;
        }
        let elem_raw = TypeId::new(desc.payload_start);
        let Some(shape) = match_ie_field_shape(tables, elem_raw) else {
            continue;
        };
        let (lb, ub_opt, size_ext) = ir.size_bounds(tid);

        if !size_ext && shape.key_u16 && lb == 0 && ub_opt == Some(65535) {
            // L2: `ProtocolIE-Container` (`SIZE(0..65535)`).
            if let Some(entries) = extract_ioc_flat_entries(tables, shape.sid, true, true) {
                if entries.len() <= FLAT_IE_MAX_ENTRIES && (!entries.is_empty() || shape.extensible)
                {
                    l2_seq_of_candidates.insert(
                        tid,
                        FlatIeContainerPlan {
                            seq_of_tid: tid,
                            ot_tid: shape.ot_tid,
                            has_outer_seq_ext: false,
                            extensible: shape.extensible,
                            is_ext_container: false,
                            entries,
                        },
                    );
                }
            }
        } else if !size_ext && shape.key_u16 && lb == 1 && ub_opt == Some(65535) {
            // L3: `ProtocolExtensionContainer` (`SIZE(1..65535)`).
            if let Some(entries) = extract_ioc_flat_entries(tables, shape.sid, true, true) {
                if entries.is_empty() {
                    plan.empty_exts.insert(tid);
                } else if entries.len() <= FLAT_IE_MAX_ENTRIES {
                    plan.containers.insert(
                        tid,
                        FlatIeContainerPlan {
                            seq_of_tid: tid,
                            ot_tid: shape.ot_tid,
                            has_outer_seq_ext: false,
                            extensible: shape.extensible,
                            is_ext_container: true,
                            entries,
                        },
                    );
                }
            }
        } else if ub_opt != Some(65535) && ub_opt != Some(u32::MAX) {
            // L1-List: `SEQUENCE (SIZE(lb..ub)) OF ProtocolIE-SingleContainer {{ SingleIE }}`.
            if let Some(entries) = extract_ioc_flat_entries(tables, shape.sid, true, true) {
                if entries.len() == 1 && entries[0].is_mandatory {
                    let e = &entries[0];
                    plan.single_ie_lists.insert(
                        tid,
                        FlatSingleIeListPlan {
                            ie_id: e.id,
                            criticality: e.criticality,
                            key_u8: !shape.key_u16,
                            inner_tid: e.target_tid,
                            lb,
                            ub: ub_opt.unwrap_or(u32::MAX),
                            size_extensible: size_ext,
                        },
                    );
                }
            }
        }
    }

    // Pass 2: Collapse 1-field outer wrapper `SEQUENCE { protocolIEs <L2 SeqOf>, ... }` into
    // `plan.containers[wrapper_tid]` (preserving the clean 3GPP message name like `InitialUeMessage`).
    let mut wrapped_l2_seq_ofs: BTreeSet<TypeId> = BTreeSet::new();
    for &tid in reachable {
        let Some(desc) = tables.aper_type(tid) else {
            continue;
        };
        if desc.type_kind() != Some(TypeKind::Sequence)
            || desc.payload_count != 1
            || desc.ext_count != 0
            || desc.preamble_bits != 0
            || boxed_edges.contains(&(tid, BoxEdge::Member(0)))
        {
            continue;
        }
        let start = desc.payload_start as usize;
        let Some(m0) = tables.members.get(start) else {
            continue;
        };
        let target_seq_of = ir.resolve_alias(m0.type_id);
        if let Some(base_plan) = l2_seq_of_candidates.get(&target_seq_of) {
            let mut collapsed = base_plan.clone();
            collapsed.has_outer_seq_ext = desc.is_extensible();
            plan.containers.insert(tid, collapsed);
            wrapped_l2_seq_ofs.insert(target_seq_of);
        }
    }

    // Pre-build O(N + E) reverse-reference map from non-container reachable types to targets so
    // checking whether a wrapped L2 `SEQUENCE OF` is also referenced directly runs in linear time.
    let mut direct_referrers: BTreeMap<TypeId, Vec<TypeId>> = BTreeMap::new();
    if !wrapped_l2_seq_ofs.is_empty() {
        for &other in reachable {
            if plan.containers.contains_key(&other) {
                continue;
            }
            let Some(d) = tables.aper_type(other) else {
                continue;
            };
            match d.type_kind() {
                Some(TypeKind::SequenceOf | TypeKind::SetOf) => {
                    let target = ir.resolve_alias(TypeId::new(d.payload_start));
                    if wrapped_l2_seq_ofs.contains(&target) {
                        direct_referrers.entry(target).or_default().push(other);
                    }
                }
                Some(TypeKind::Sequence | TypeKind::Set | TypeKind::Choice) => {
                    let s = d.payload_start as usize;
                    let n = usize::from(d.payload_count) + usize::from(d.ext_count);
                    if let Some(ms) = tables.members.get(s..s + n) {
                        for m in ms {
                            let target = ir.resolve_alias(m.type_id);
                            if wrapped_l2_seq_ofs.contains(&target) {
                                direct_referrers.entry(target).or_default().push(other);
                            }
                        }
                    }
                }
                Some(TypeKind::OpenType) => {
                    if let Some(sid) = ir.open_type_ioc_set(other) {
                        for (_, t) in ir.ioc_entries(sid) {
                            let target = ir.resolve_alias(t);
                            if wrapped_l2_seq_ofs.contains(&target) {
                                direct_referrers.entry(target).or_default().push(other);
                            }
                        }
                    }
                }
                _ => {}
            }
        }
    }

    // Any L2 `SEQUENCE OF` also referenced directly (e.g. inside `ProtocolIE-ContainerList`) gets
    // its own standalone `FlatIeContainerPlan` (`has_outer_seq_ext = false`).
    for (seq_of_tid, base_plan) in l2_seq_of_candidates {
        if !wrapped_l2_seq_ofs.contains(&seq_of_tid) {
            plan.containers.insert(seq_of_tid, base_plan);
        } else {
            let referenced_elsewhere = direct_referrers
                .get(&seq_of_tid)
                .is_some_and(|refs| refs.iter().any(|r| !plan.containers.contains_key(r)));
            if referenced_elsewhere {
                plan.containers.insert(seq_of_tid, base_plan);
            }
        }
    }

    // Pass 3: Detect L1-ChoiceExt (`CHOICE` with 1 root alternative being a `ProtocolIE-SingleContainer`)
    // and Top-Level PDU Envelopes (`InitiatingMessage` / `SuccessfulOutcome` / `UnsuccessfulOutcome`).
    let mut choice_ext_items: BTreeSet<TypeId> = BTreeSet::new();
    for &tid in reachable {
        let Some(desc) = tables.aper_type(tid) else {
            continue;
        };
        if desc.type_kind() != Some(TypeKind::Choice)
            || desc.is_extensible()
            || desc.ext_count != 0
            || desc.payload_count == 0
        {
            continue;
        }
        let start = desc.payload_start as usize;
        let root_cnt = usize::from(desc.payload_count);
        let Some(members) = tables.members.get(start..start + root_cnt) else {
            continue;
        };
        let mut ext_arm: Option<(usize, IeFieldShape)> = None;
        let mut multi_ext = false;
        for (idx, m) in members.iter().enumerate() {
            if boxed_edges.contains(&(tid, BoxEdge::Member(idx))) {
                continue;
            }
            if let Some(shape) = match_ie_field_shape(tables, m.type_id) {
                if shape.key_u16 {
                    if ext_arm.is_some() {
                        multi_ext = true;
                        break;
                    }
                    ext_arm = Some((idx, shape));
                }
            }
        }
        if multi_ext {
            continue;
        }
        if let Some((ext_alt_idx, shape)) = ext_arm {
            if let Some(ext_entries) = extract_ioc_flat_entries(tables, shape.sid, false, true) {
                let regular_member_offsets: Vec<usize> =
                    (0..root_cnt).filter(|&i| i != ext_alt_idx).collect();
                let regular_arms: Vec<ChoiceArmModel> = regular_member_offsets
                    .iter()
                    .map(|&off| {
                        let m = members[off];
                        ChoiceArmModel {
                            member_offset: off,
                            type_id: m.type_id,
                            concrete_tid: ir.resolve_alias(m.type_id),
                            storage: if boxed_edges.contains(&(tid, BoxEdge::Member(off))) {
                                EdgeStorage::BoxedRef
                            } else {
                                EdgeStorage::Inline
                            },
                        }
                    })
                    .collect();
                choice_ext_items.insert(shape.item_tid);
                plan.choice_exts.insert(
                    tid,
                    FlatChoiceExtPlan {
                        wire_root_count: root_cnt as u16,
                        ext_alt_idx: ext_alt_idx as u16,
                        ext_ot_tid: shape.ot_tid,
                        members_start: desc.payload_start,
                        regular_member_offsets,
                        regular_arms,
                        ext_entries,
                    },
                );
            }
        }
    }

    for &tid in reachable {
        if choice_ext_items.contains(&tid) || plan.containers.contains_key(&tid) {
            continue;
        }
        let Some(shape) = match_ie_field_shape(tables, tid) else {
            continue;
        };
        // Top-level 3GPP PDU envelopes use 8-bit `ProcedureCode (0..255)` (`!key_u16`).
        if !shape.key_u16 {
            if let Some(entries) = extract_ioc_flat_entries(tables, shape.sid, false, false) {
                if !entries.is_empty() {
                    plan.pdu_envelopes.insert(
                        tid,
                        FlatPduEnvelopePlan {
                            ot_tid: shape.ot_tid,
                            key_u16: false,
                            entries,
                        },
                    );
                }
            }
        }
    }

    // Pass 4: Mark all normal `SEQUENCE`/`SET` members pointing to L3 extension containers
    // (`empty_exts` or `is_ext_container` `containers`) as uniform 8-byte arena references
    // (`Option<&'a FooExt<'a>>` / `&'a FooExt<'a>`).
    for &tid in reachable {
        if plan.is_flat_nominal(tid) {
            continue;
        }
        let Some(desc) = tables.aper_type(tid) else {
            continue;
        };
        if !matches!(desc.type_kind(), Some(TypeKind::Sequence | TypeKind::Set)) {
            continue;
        }
        let start = desc.payload_start as usize;
        let total = usize::from(desc.payload_count) + usize::from(desc.ext_count);
        if let Some(members) = tables.members.get(start..start + total) {
            for (offset, m) in members.iter().enumerate() {
                let target = ir.resolve_alias(m.type_id);
                if plan.is_l3_ext_type(target)
                    && !(m.is_extension()
                        && m.ext_group_idx != vasn_ir::NO_EXT_GROUP
                        && !m.has_preamble_bit())
                {
                    plan.arena_ref_members.insert((tid, offset));
                }
            }
        }
    }

    // Pass 5: Compute `use_arena_ref` in strict dependency order:
    // - 5.1: PDU envelopes (`is_composite_or_large`) and choice extensions (`cycle_boxed || is_l3`)
    //        do not invoke `estimate_type_size`, whereas `estimate_type_size` reads
    //        `choice_exts[*].ext_entries[*].use_arena_ref`. Finalize both first so container size
    //        estimation always observes finalized choice-extension boxing.
    // - 5.2: Pre-mark unconditional `cycle_boxed || is_l3_ext_type` entries on all L2/L3 containers
    //        so 8-byte arena-ref edges are already cut before constructing the value-size graph.
    // - 5.3: Build the exact value-size dependency graph mirroring `estimate_type_size` and compute
    //        container SCCs via iterative Tarjan SCC (emitted in reverse topological order: child
    //        SCCs strictly before parent SCCs).
    // - 5.4: Evaluate optional-IE `> 64 B` boxing bottom-up so parent containers always observe
    //        finalized child container `use_arena_ref` flags regardless of `TypeId` order.
    let env_tids: Vec<TypeId> = plan.pdu_envelopes.keys().copied().collect();
    for tid in env_tids {
        let ot_tid = plan.pdu_envelopes[&tid].ot_tid;
        let entry_count = plan.pdu_envelopes[&tid].entries.len();
        let mut flags = Vec::with_capacity(entry_count);
        for idx in 0..entry_count {
            let entry = &plan.pdu_envelopes[&tid].entries[idx];
            let target = ir.resolve_alias(entry.target_tid);
            let is_unit = tables
                .aper_type(target)
                .and_then(|d| d.type_kind())
                == Some(TypeKind::Null);
            let cycle_boxed = boxed_edges.contains(&(ot_tid, BoxEdge::IocKey(entry.id as i64)));
            // Box all non-unit PDU message variants (`&'a Msg<'a>`, 8 B) so the top-level PDU
            // envelope stays `32 B` (`size_of::<S1apPdu>() == 40 B`).
            flags.push(!is_unit && (cycle_boxed || is_composite_or_large(tables, &plan, target)));
        }
        if let Some(env) = plan.pdu_envelopes.get_mut(&tid) {
            for (e, use_ref) in env.entries.iter_mut().zip(flags) {
                e.use_arena_ref = use_ref;
            }
        }
    }

    let choice_tids: Vec<TypeId> = plan.choice_exts.keys().copied().collect();
    for tid in choice_tids {
        let ot_tid = plan.choice_exts[&tid].ext_ot_tid;
        let entry_count = plan.choice_exts[&tid].ext_entries.len();
        let mut flags = Vec::with_capacity(entry_count);
        for idx in 0..entry_count {
            let entry = &plan.choice_exts[&tid].ext_entries[idx];
            let cycle_boxed = boxed_edges.contains(&(ot_tid, BoxEdge::IocKey(entry.id as i64)));
            let target_concrete = ir.resolve_alias(entry.target_tid);
            flags.push(cycle_boxed || plan.is_l3_ext_type(target_concrete));
        }
        if let Some(ch) = plan.choice_exts.get_mut(&tid) {
            for (e, use_ref) in ch.ext_entries.iter_mut().zip(flags) {
                e.use_arena_ref = use_ref;
            }
        }
    }

    let container_tids: Vec<TypeId> = plan.containers.keys().copied().collect();
    for &tid in &container_tids {
        let ot_tid = plan.containers[&tid].ot_tid;
        let flags: Vec<bool> = plan.containers[&tid]
            .entries
            .iter()
            .map(|entry| {
                let cycle_boxed =
                    boxed_edges.contains(&(ot_tid, BoxEdge::IocKey(entry.id as i64)));
                let target_concrete = ir.resolve_alias(entry.target_tid);
                cycle_boxed || plan.is_l3_ext_type(target_concrete)
            })
            .collect();
        if let Some(c) = plan.containers.get_mut(&tid) {
            for (e, use_ref) in c.entries.iter_mut().zip(flags) {
                e.use_arena_ref = use_ref;
            }
        }
    }

    let container_sccs_bottom_up =
        compute_container_sccs_bottom_up(tables, &ir, &plan, boxed_edges, &container_tids);
    for scc in container_sccs_bottom_up {
        for tid in scc {
            let flags: Vec<bool> = plan.containers[&tid]
                .entries
                .iter()
                .map(|entry| {
                    if entry.use_arena_ref {
                        true
                    } else if !entry.is_mandatory {
                        let mut visiting = BTreeSet::new();
                        estimate_type_size(
                            tables,
                            &ir,
                            &plan,
                            boxed_edges,
                            entry.target_tid,
                            &mut visiting,
                        ) > FLAT_IE_OPT_BOX_THRESHOLD_BYTES
                    } else {
                        false
                    }
                })
                .collect();
            if let Some(c) = plan.containers.get_mut(&tid) {
                for (e, use_ref) in c.entries.iter_mut().zip(flags) {
                    e.use_arena_ref = use_ref;
                }
            }
        }
    }

    // Pass 6: Prune eliminated wrapper types via flattened reachability from `roots`.
    let active = collect_flattened_active_types(tables, &ir, roots, &plan);
    for &tid in reachable {
        if !active.contains(&tid) {
            plan.suppressed_types.insert(tid);
        }
    }

    plan
}

fn is_composite_or_large(tables: &IrTables<'_>, plan: &FlatIePlan, tid: TypeId) -> bool {
    if plan.is_flat_nominal(tid) || plan.is_empty_ext(tid) {
        return true;
    }
    let Some(desc) = tables.aper_type(tid) else {
        return false;
    };
    matches!(
        desc.type_kind(),
        Some(TypeKind::Sequence | TypeKind::Set | TypeKind::Choice)
    )
}

/// Computes strongly connected components of `plan.containers` over the exact value-size
/// dependency graph mirrored from [`estimate_type_size`], returning container SCCs in Tarjan's
/// natural reverse-topological (bottom-up) order so every child container is evaluated before any
/// parent container that embeds it by value.
fn compute_container_sccs_bottom_up(
    tables: &IrTables<'_>,
    ir: &RuleIrView<'_>,
    plan: &FlatIePlan,
    boxed_edges: &BTreeSet<(TypeId, BoxEdge)>,
    container_tids: &[TypeId],
) -> Vec<Vec<TypeId>> {
    if container_tids.is_empty() {
        return Vec::new();
    }

    // BFS from all containers along exact value-size edges to collect the reachable subgraph.
    let mut adj_map: BTreeMap<TypeId, Vec<TypeId>> = BTreeMap::new();
    let mut queue: VecDeque<TypeId> = VecDeque::new();
    for &tid in container_tids {
        let concrete = ir.resolve_alias(tid);
        if let std::collections::btree_map::Entry::Vacant(e) = adj_map.entry(concrete) {
            e.insert(Vec::new());
            queue.push_back(concrete);
        }
    }

    while let Some(tid) = queue.pop_front() {
        let mut deps = collect_value_size_deps(tables, ir, plan, boxed_edges, tid);
        deps.sort_unstable();
        deps.dedup();
        for &dep in &deps {
            if let std::collections::btree_map::Entry::Vacant(e) = adj_map.entry(dep) {
                e.insert(Vec::new());
                queue.push_back(dep);
            }
        }
        adj_map.insert(tid, deps);
    }

    let nodes: Vec<TypeId> = adj_map.keys().copied().collect();
    let n = nodes.len();
    let node_to_idx: BTreeMap<TypeId, usize> = nodes
        .iter()
        .enumerate()
        .map(|(i, &tid)| (tid, i))
        .collect();
    let mut indexed_adj: Vec<Vec<usize>> = vec![Vec::new(); n];
    for (i, &tid) in nodes.iter().enumerate() {
        if let Some(deps) = adj_map.get(&tid) {
            for &dep in deps {
                if let Some(&j) = node_to_idx.get(&dep) {
                    indexed_adj[i].push(j);
                }
            }
        }
    }

    // Iterative Tarjan SCC: guarantees zero host-stack overflow and emits each SCC strictly after
    // all SCCs reachable from it (reverse topological / bottom-up order).
    let mut next_index = 0u32;
    let mut disc: Vec<u32> = vec![u32::MAX; n];
    let mut low: Vec<u32> = vec![0; n];
    let mut on_stack: Vec<bool> = vec![false; n];
    let mut tarjan_stack: Vec<usize> = Vec::with_capacity(n);
    let mut container_sccs: Vec<Vec<TypeId>> = Vec::new();

    for start in 0..n {
        if disc[start] != u32::MAX {
            continue;
        }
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
                    let mut scc_containers = Vec::new();
                    while let Some(w) = tarjan_stack.pop() {
                        on_stack[w] = false;
                        let w_tid = nodes[w];
                        if plan.containers.contains_key(&w_tid) {
                            scc_containers.push(w_tid);
                        }
                        if w == v {
                            break;
                        }
                    }
                    if !scc_containers.is_empty() {
                        scc_containers.sort_unstable();
                        container_sccs.push(scc_containers);
                    }
                }
            }
        }
    }

    container_sccs
}

/// Returns the direct unboxed concrete child `TypeId`s traversed by [`estimate_type_size`] from
/// `tid` (already alias-resolved).
fn collect_value_size_deps(
    tables: &IrTables<'_>,
    ir: &RuleIrView<'_>,
    plan: &FlatIePlan,
    boxed_edges: &BTreeSet<(TypeId, BoxEdge)>,
    tid: TypeId,
) -> Vec<TypeId> {
    let mut deps = Vec::new();
    if plan.is_empty_ext(tid)
        || plan.single_ie_lists.contains_key(&tid)
        || plan.pdu_envelopes.contains_key(&tid)
    {
        return deps;
    }

    if let Some(c) = plan.containers.get(&tid) {
        for e in &c.entries {
            if !e.use_arena_ref {
                deps.push(ir.resolve_alias(e.target_tid));
            }
        }
        return deps;
    }

    if let Some(ch) = plan.choice_exts.get(&tid) {
        if let Some(desc) = tables.aper_type(tid) {
            let start = desc.payload_start as usize;
            for &off in &ch.regular_member_offsets {
                if !boxed_edges.contains(&(tid, BoxEdge::Member(off))) {
                    if let Some(m) = tables.members.get(start + off) {
                        deps.push(ir.resolve_alias(m.type_id));
                    }
                }
            }
        }
        for e in &ch.ext_entries {
            if !e.use_arena_ref {
                deps.push(ir.resolve_alias(e.target_tid));
            }
        }
        return deps;
    }

    let Some(desc) = tables.aper_type(tid) else {
        return deps;
    };
    match desc.type_kind() {
        Some(TypeKind::SequenceOf | TypeKind::SetOf) => {
            if desc.storage() == Some(StorageRepr::StaticCapVec)
                && desc.static_cap > 0
                && !boxed_edges.contains(&(tid, BoxEdge::SeqOfElem))
            {
                deps.push(ir.resolve_alias(TypeId::new(desc.payload_start)));
            }
        }
        Some(TypeKind::Sequence | TypeKind::Set) => {
            let start = desc.payload_start as usize;
            let total = usize::from(desc.payload_count) + usize::from(desc.ext_count);
            if let Some(members) = tables.members.get(start..start + total) {
                for (off, m) in members.iter().enumerate() {
                    if !plan.arena_ref_members.contains(&(tid, off))
                        && !boxed_edges.contains(&(tid, BoxEdge::Member(off)))
                    {
                        deps.push(ir.resolve_alias(m.type_id));
                    }
                }
            }
        }
        Some(TypeKind::Choice) => {
            let start = desc.payload_start as usize;
            let total = usize::from(desc.payload_count) + usize::from(desc.ext_count);
            if let Some(members) = tables.members.get(start..start + total) {
                for (off, m) in members.iter().enumerate() {
                    if !boxed_edges.contains(&(tid, BoxEdge::Member(off))) {
                        deps.push(ir.resolve_alias(m.type_id));
                    }
                }
            }
        }
        Some(TypeKind::OpenType) => {
            if let Some(sid) = ir.open_type_ioc_set(tid) {
                for (key, target) in ir.ioc_entries(sid) {
                    if !boxed_edges.contains(&(tid, BoxEdge::IocKey(key))) {
                        deps.push(ir.resolve_alias(target));
                    }
                }
            }
        }
        _ => {}
    }

    deps
}

/// Conservative static byte-size estimator for deciding when an optional IE inside a flattened
/// container should be boxed behind `Option<&'a T>` (`> 64 B`).
fn estimate_type_size(
    tables: &IrTables<'_>,
    ir: &RuleIrView<'_>,
    plan: &FlatIePlan,
    boxed_edges: &BTreeSet<(TypeId, BoxEdge)>,
    raw_tid: TypeId,
    visiting: &mut BTreeSet<TypeId>,
) -> usize {
    let tid = ir.resolve_alias(raw_tid);
    if !visiting.insert(tid) {
        return 8;
    }
    let sz = if plan.is_empty_ext(tid) || plan.single_ie_lists.contains_key(&tid) {
        16
    } else if let Some(c) = plan.containers.get(&tid) {
        let mut sum = if c.extensible { 16usize } else { 0 };
        for e in &c.entries {
            if e.use_arena_ref {
                sum = sum.saturating_add(8);
            } else {
                let inner = estimate_type_size(tables, ir, plan, boxed_edges, e.target_tid, visiting);
                let field_sz = if e.is_mandatory { inner } else { inner.saturating_add(8) };
                sum = sum.saturating_add(field_sz);
            }
        }
        sum
    } else if plan.pdu_envelopes.contains_key(&tid) {
        32
    } else if let Some(ch) = plan.choice_exts.get(&tid) {
        let mut max_v = 24usize; // UnknownExt(RawProtocolIe)
        if let Some(desc) = tables.aper_type(tid) {
            let start = desc.payload_start as usize;
            for &off in &ch.regular_member_offsets {
                let v = if boxed_edges.contains(&(tid, BoxEdge::Member(off))) {
                    8
                } else if let Some(m) = tables.members.get(start + off) {
                    estimate_type_size(tables, ir, plan, boxed_edges, m.type_id, visiting)
                } else {
                    0
                };
                max_v = max_v.max(v);
            }
        }
        for e in &ch.ext_entries {
            let v = if e.use_arena_ref {
                8
            } else {
                estimate_type_size(tables, ir, plan, boxed_edges, e.target_tid, visiting)
            };
            max_v = max_v.max(v);
        }
        max_v.saturating_add(8)
    } else if let Some(desc) = tables.aper_type(tid) {
        match desc.type_kind() {
            Some(TypeKind::Null) => 0,
            Some(TypeKind::Boolean) => 1,
            Some(TypeKind::Integer) => match ir.int_scalar_for(tid) {
                IntScalar::U8 | IntScalar::I8 => 1,
                IntScalar::U16 | IntScalar::I16 => 2,
                IntScalar::U32 | IntScalar::I32 => 4,
                IntScalar::U64 | IntScalar::I64 => 8,
                IntScalar::I128 => 16,
            },
            Some(TypeKind::Enumerated) => {
                if desc.is_extensible() {
                    8
                } else {
                    4
                }
            }
            Some(TypeKind::BitString) => match ir.inline_bit_string(tid) {
                Some(b) if b <= 8 => 1,
                Some(b) if b <= 16 => 2,
                Some(b) if b <= 32 => 4,
                Some(b) if b <= 64 => 8,
                Some(_) => 16,
                None => 24,
            },
            Some(TypeKind::OctetString) => ir.inline_octet_string(tid).unwrap_or(16),
            Some(TypeKind::SequenceOf | TypeKind::SetOf) => {
                if desc.storage() == Some(StorageRepr::StaticCapVec) && desc.static_cap > 0 {
                    let elem = TypeId::new(desc.payload_start);
                    let elem_sz = if boxed_edges.contains(&(tid, BoxEdge::SeqOfElem)) {
                        8
                    } else {
                        estimate_type_size(tables, ir, plan, boxed_edges, elem, visiting)
                    };
                    elem_sz.saturating_mul(usize::from(desc.static_cap)).saturating_add(8)
                } else {
                    16
                }
            }
            Some(TypeKind::Sequence | TypeKind::Set) => {
                let start = desc.payload_start as usize;
                let total = usize::from(desc.payload_count) + usize::from(desc.ext_count);
                let mut sum = 0usize;
                if let Some(members) = tables.members.get(start..start + total) {
                    for (off, m) in members.iter().enumerate() {
                        let fsz = if plan.arena_ref_members.contains(&(tid, off))
                            || boxed_edges.contains(&(tid, BoxEdge::Member(off)))
                        {
                            8
                        } else {
                            let inner =
                                estimate_type_size(tables, ir, plan, boxed_edges, m.type_id, visiting);
                            if m.has_preamble_bit() || m.is_extension() {
                                inner.saturating_add(8)
                            } else {
                                inner
                            }
                        };
                        sum = sum.saturating_add(fsz);
                    }
                }
                sum
            }
            Some(TypeKind::Choice) => {
                let start = desc.payload_start as usize;
                let total = usize::from(desc.payload_count) + usize::from(desc.ext_count);
                let mut max_v = if desc.is_extensible() { 24usize } else { 0 };
                if let Some(members) = tables.members.get(start..start + total) {
                    for (off, m) in members.iter().enumerate() {
                        let v = if boxed_edges.contains(&(tid, BoxEdge::Member(off))) {
                            8
                        } else {
                            estimate_type_size(tables, ir, plan, boxed_edges, m.type_id, visiting)
                        };
                        max_v = max_v.max(v);
                    }
                }
                max_v.saturating_add(8)
            }
            Some(TypeKind::OpenType) => {
                if let Some(sid) = ir.open_type_ioc_set(tid) {
                    let mut max_v = 24usize;
                    for (key, target) in ir.ioc_entries(sid) {
                        let v = if boxed_edges.contains(&(tid, BoxEdge::IocKey(key))) {
                            8
                        } else {
                            estimate_type_size(tables, ir, plan, boxed_edges, target, visiting)
                        };
                        max_v = max_v.max(v);
                    }
                    max_v.saturating_add(8)
                } else {
                    16
                }
            }
            _ => 16,
        }
    } else {
        0
    };
    visiting.remove(&tid);
    sz
}

/// Computes the exact set of types still referenced after ProtocolIE flattening (BFS from `roots`).
fn collect_flattened_active_types(
    tables: &IrTables<'_>,
    ir: &RuleIrView<'_>,
    roots: &[TypeId],
    plan: &FlatIePlan,
) -> BTreeSet<TypeId> {
    let mut active = BTreeSet::new();
    let mut queue = VecDeque::new();
    for &r in roots {
        if active.insert(r) {
            queue.push_back(r);
        }
    }

    let enqueue = |tid: TypeId, active: &mut BTreeSet<TypeId>, queue: &mut VecDeque<TypeId>| {
        if tid.is_valid() && active.insert(tid) {
            queue.push_back(tid);
        }
    };

    while let Some(tid) = queue.pop_front() {
        let Some(desc) = tables.aper_type(tid) else {
            continue;
        };
        // Follow alias chain cleanly (keeping alias `tid` itself active so `pub type` aliases remain valid).
        if desc.type_kind() == Some(TypeKind::Alias) {
            let next = TypeId::new(desc.payload_start);
            enqueue(next, &mut active, &mut queue);
            continue;
        }

        if let Some(c) = plan.containers.get(&tid) {
            for e in &c.entries {
                enqueue(e.target_tid, &mut active, &mut queue);
            }
            continue;
        }
        if plan.empty_exts.contains(&tid) {
            continue;
        }
        if let Some(s) = plan.single_ie_lists.get(&tid) {
            enqueue(s.inner_tid, &mut active, &mut queue);
            continue;
        }
        if let Some(ch) = plan.choice_exts.get(&tid) {
            let start = desc.payload_start as usize;
            for &off in &ch.regular_member_offsets {
                if let Some(m) = tables.members.get(start + off) {
                    enqueue(m.type_id, &mut active, &mut queue);
                }
            }
            for e in &ch.ext_entries {
                enqueue(e.target_tid, &mut active, &mut queue);
            }
            continue;
        }
        if let Some(env) = plan.pdu_envelopes.get(&tid) {
            for e in &env.entries {
                enqueue(e.target_tid, &mut active, &mut queue);
            }
            continue;
        }

        match desc.type_kind() {
            Some(TypeKind::Sequence | TypeKind::Set | TypeKind::Choice) => {
                let start = desc.payload_start as usize;
                let total = usize::from(desc.payload_count) + usize::from(desc.ext_count);
                if let Some(members) = tables.members.get(start..start + total) {
                    for m in members {
                        enqueue(m.type_id, &mut active, &mut queue);
                    }
                }
            }
            Some(TypeKind::SequenceOf | TypeKind::SetOf) => {
                enqueue(TypeId::new(desc.payload_start), &mut active, &mut queue);
            }
            Some(TypeKind::OpenType) => {
                if let Some(sid) = ir.open_type_ioc_set(tid) {
                    for (_, target) in ir.ioc_entries(sid) {
                        enqueue(target, &mut active, &mut queue);
                    }
                }
            }
            _ => {}
        }
    }

    active
}

#[cfg(test)]
mod tests {
    use crate::codegen::model::{LogicalType, ModelConfig, build_data_model};
    use crate::codegen::profile::CodegenRule;
    use crate::{CompilerConfig, compile_sources};
    use vasn_ir::TypeId;

    const COMMON_DEFS: &str = r#"
    ProtocolIE-ID ::= INTEGER (0..65535)
    Criticality ::= ENUMERATED { reject, ignore, notify }
    Presence ::= ENUMERATED { optional, conditional, mandatory }

    TEST-PROTOCOL-IES ::= CLASS {
        &id             ProtocolIE-ID UNIQUE,
        &criticality    Criticality,
        &Value,
        &presence       Presence
    } WITH SYNTAX {
        ID              &id
        CRITICALITY     &criticality
        TYPE            &Value
        PRESENCE        &presence
    }

    TEST-PROTOCOL-EXTENSION ::= CLASS {
        &id             ProtocolIE-ID UNIQUE,
        &criticality    Criticality,
        &Extension,
        &presence       Presence
    } WITH SYNTAX {
        ID              &id
        CRITICALITY     &criticality
        EXTENSION       &Extension
        PRESENCE        &presence
    }

    ProtocolIE-Container { TEST-PROTOCOL-IES : IEsSetParam } ::=
        SEQUENCE (SIZE (0..65535)) OF ProtocolIE-Field {{ IEsSetParam }}

    ProtocolIE-SingleContainer { TEST-PROTOCOL-IES : IEsSetParam } ::=
        ProtocolIE-Field {{ IEsSetParam }}

    ProtocolIE-Field { TEST-PROTOCOL-IES : IEsSetParam } ::= SEQUENCE {
        id          TEST-PROTOCOL-IES.&id           ({IEsSetParam}),
        criticality TEST-PROTOCOL-IES.&criticality  ({IEsSetParam}{@id}),
        value       TEST-PROTOCOL-IES.&Value        ({IEsSetParam}{@id})
    }

    ProtocolExtensionContainer { TEST-PROTOCOL-EXTENSION : ExtSetParam } ::=
        SEQUENCE (SIZE (1..65535)) OF ProtocolExtensionField {{ ExtSetParam }}

    ProtocolExtensionField { TEST-PROTOCOL-EXTENSION : ExtSetParam } ::= SEQUENCE {
        id              TEST-PROTOCOL-EXTENSION.&id             ({ExtSetParam}),
        criticality     TEST-PROTOCOL-EXTENSION.&criticality    ({ExtSetParam}{@id}),
        extensionValue  TEST-PROTOCOL-EXTENSION.&Extension      ({ExtSetParam}{@id})
    }

    -- 80 B inline struct (> FLAT_IE_OPT_BOX_THRESHOLD_BYTES = 64 B)
    BigBlob ::= SEQUENCE {
        a0 OCTET STRING (SIZE(16)),
        a1 OCTET STRING (SIZE(16)),
        a2 OCTET STRING (SIZE(16)),
        a3 OCTET STRING (SIZE(16)),
        a4 OCTET STRING (SIZE(16))
    }
"#;

    fn build_flat_model(src: &str, root: &str) -> (crate::CompiledSchema, crate::codegen::model::DataModel) {
        let compiled = compile_sources(&[("flat_test.asn", src)], &CompilerConfig::default())
            .expect("compile ASN.1");
        let tables = compiled.tables.as_view();
        let cfg = ModelConfig {
            rule: CodegenRule::Aper,
            roots: vec![root.to_owned()],
            flatten_protocol_ie: true,
        };
        let model = build_data_model(&tables, &cfg).expect("build flat model");
        (compiled, model)
    }

    fn find_tid(compiled: &crate::CompiledSchema, name: &str) -> TypeId {
        let tables = compiled.tables.as_view();
        let debug = tables.debug.expect("debug meta");
        (0..tables.aper_types.len())
            .map(|i| TypeId::new(i as u32))
            .find(|&tid| debug.type_name(tid) == Some(name))
            .unwrap_or_else(|| panic!("type `{name}` not found"))
    }

    /// Regression test for Pass 5 Bug #2:
    /// Parent container `TypeId <` child container `TypeId` MUST yield the exact same optional-IE
    /// `use_arena_ref` decisions as child `TypeId <` parent `TypeId`.
    #[test]
    fn pass5_parent_child_container_boxing_is_independent_of_type_id_order() {
        // ChildMsg has mandatory u8 (1 B) + optional BigBlob (80 B -> boxed to 8 B) + ext (16 B)
        // => finalized ChildMsg estimated size = 1 + 8 + 16 = 25 B (<= 64 B).
        // Under the legacy ascending-TypeId bug, when ParentMsg was declared before ChildMsg,
        // ParentMsg saw unboxed ChildMsg size = 1 + (80 + 8) + 16 = 105 B (> 64 B) and wrongly
        // boxed `optChild`!
        let parent_first = format!(
            r#"
FlatOrderParentFirst DEFINITIONS AUTOMATIC TAGS ::= BEGIN
    {COMMON_DEFS}

    ParentMsg ::= SEQUENCE {{
        protocolIEs ProtocolIE-Container {{ {{ ParentIEs }} }},
        ...
    }}

    ParentIEs TEST-PROTOCOL-IES ::= {{
        {{ ID 1 CRITICALITY reject TYPE ChildMsg PRESENCE optional }},
        ...
    }}

    ChildMsg ::= SEQUENCE {{
        protocolIEs ProtocolIE-Container {{ {{ ChildIEs }} }},
        ...
    }}

    ChildIEs TEST-PROTOCOL-IES ::= {{
        {{ ID 10 CRITICALITY reject TYPE INTEGER (0..255) PRESENCE mandatory }} |
        {{ ID 11 CRITICALITY ignore TYPE BigBlob PRESENCE optional }},
        ...
    }}
END
"#
        );

        let child_first = format!(
            r#"
FlatOrderChildFirst DEFINITIONS AUTOMATIC TAGS ::= BEGIN
    {COMMON_DEFS}

    ChildMsg ::= SEQUENCE {{
        protocolIEs ProtocolIE-Container {{ {{ ChildIEs }} }},
        ...
    }}

    ChildIEs TEST-PROTOCOL-IES ::= {{
        {{ ID 10 CRITICALITY reject TYPE INTEGER (0..255) PRESENCE mandatory }} |
        {{ ID 11 CRITICALITY ignore TYPE BigBlob PRESENCE optional }},
        ...
    }}

    ParentMsg ::= SEQUENCE {{
        protocolIEs ProtocolIE-Container {{ {{ ParentIEs }} }},
        ...
    }}

    ParentIEs TEST-PROTOCOL-IES ::= {{
        {{ ID 1 CRITICALITY reject TYPE ChildMsg PRESENCE optional }},
        ...
    }}
END
"#
        );

        let (c_pf, m_pf) = build_flat_model(&parent_first, "ParentMsg");
        let (c_cf, m_cf) = build_flat_model(&child_first, "ParentMsg");

        let pf_parent = find_tid(&c_pf, "ParentMsg");
        let pf_child = find_tid(&c_pf, "ChildMsg");
        assert!(
            pf_parent < pf_child,
            "parent-first fixture must assign ParentMsg TypeId < ChildMsg TypeId ({pf_parent:?} vs {pf_child:?})"
        );

        let cf_parent = find_tid(&c_cf, "ParentMsg");
        let cf_child = find_tid(&c_cf, "ChildMsg");
        assert!(
            cf_child < cf_parent,
            "child-first fixture must assign ChildMsg TypeId < ParentMsg TypeId ({cf_child:?} vs {cf_parent:?})"
        );

        for (label, model, parent_tid, child_tid) in [
            ("parent_first", &m_pf, pf_parent, pf_child),
            ("child_first", &m_cf, cf_parent, cf_child),
        ] {
            let LogicalType::FlatIeContainer(child_c) = model
                .logical_type(child_tid)
                .unwrap_or_else(|| panic!("{label}: missing ChildMsg"))
            else {
                panic!("{label}: ChildMsg must be FlatIeContainer");
            };
            let big_entry = child_c
                .entries
                .iter()
                .find(|e| e.id == 11)
                .expect("BigBlob entry");
            assert!(
                big_entry.use_arena_ref,
                "{label}: ChildMsg optional BigBlob (>64B) must be arena-boxed"
            );

            let LogicalType::FlatIeContainer(parent_c) = model
                .logical_type(parent_tid)
                .unwrap_or_else(|| panic!("{label}: missing ParentMsg"))
            else {
                panic!("{label}: ParentMsg must be FlatIeContainer");
            };
            let child_entry = parent_c
                .entries
                .iter()
                .find(|e| e.id == 1)
                .expect("ChildMsg entry");
            assert!(
                !child_entry.use_arena_ref,
                "{label}: ParentMsg optional ChildMsg (25 B after child boxing <= 64 B) must stay inline"
            );
        }
    }

    /// Regression test for Pass 5 Bug #1:
    /// `plan.choice_exts` MUST finalize its `use_arena_ref` flags BEFORE `plan.containers` calls
    /// `estimate_type_size`, so an L3 extension target inside a `choice-Extensions` arm contributes
    /// `8 B` instead of recursing into its unboxed payload.
    #[test]
    fn pass5_choice_ext_boxing_finalizes_before_container_size_estimation() {
        let src = format!(
            r#"
FlatChoiceExtOrder DEFINITIONS AUTOMATIC TAGS ::= BEGIN
    {COMMON_DEFS}

    OuterMsg ::= SEQUENCE {{
        protocolIEs ProtocolIE-Container {{ {{ OuterIEs }} }},
        ...
    }}

    OuterIEs TEST-PROTOCOL-IES ::= {{
        {{ ID 1 CRITICALITY ignore TYPE MyChoice PRESENCE optional }},
        ...
    }}

    MyChoice ::= CHOICE {{
        small INTEGER (0..255),
        choice-Extensions ProtocolIE-SingleContainer {{ {{ MyChoice-ExtIEs }} }}
    }}

    MyChoice-ExtIEs TEST-PROTOCOL-IES ::= {{
        {{ ID 20 CRITICALITY reject TYPE BigL3Ext PRESENCE mandatory }}
    }}

    BigL3Ext ::= ProtocolExtensionContainer {{ {{ BigL3Ext-ExtIEs }} }}

    BigL3Ext-ExtIEs TEST-PROTOCOL-EXTENSION ::= {{
        {{ ID 30 CRITICALITY reject EXTENSION BigBlob PRESENCE mandatory }}
    }}
END
"#
        );

        let (compiled, model) = build_flat_model(&src, "OuterMsg");
        let outer_tid = find_tid(&compiled, "OuterMsg");
        let choice_tid = find_tid(&compiled, "MyChoice");

        let LogicalType::FlatChoiceExt(ch) = model
            .logical_type(choice_tid)
            .expect("MyChoice must be FlatChoiceExt")
        else {
            panic!("MyChoice must be FlatChoiceExt");
        };
        assert_eq!(ch.ext_entries.len(), 1);
        assert!(
            ch.ext_entries[0].use_arena_ref,
            "MyChoice ext arm pointing to L3 BigL3Ext must be arena-boxed (8 B)"
        );

        // With MyChoice.ext_entries[0].use_arena_ref finalized first,
        // estimate_type_size(MyChoice) == max(24, 1, 8) + 8 == 32 B <= 64 B => OuterMsg keeps MyChoice inline!
        // (Under the legacy bug where choice_exts ran after containers, OuterMsg saw 80 + 8 = 88 B > 64 B.)
        let LogicalType::FlatIeContainer(outer_c) = model
            .logical_type(outer_tid)
            .expect("OuterMsg must be FlatIeContainer")
        else {
            panic!("OuterMsg must be FlatIeContainer");
        };
        let choice_entry = outer_c
            .entries
            .iter()
            .find(|e| e.id == 1)
            .expect("MyChoice entry");
        assert!(
            !choice_entry.use_arena_ref,
            "OuterMsg optional MyChoice (32 B after choice_ext boxing <= 64 B) must stay inline"
        );
    }
}

