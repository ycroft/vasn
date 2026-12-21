//! Reachability closure, recursive cycle-breaking, IR compaction, orthogonal `Table` / `Unrolled`
//! planner (`UnrollPolicy` + `--hot` overlay), and lifetime `'a` analysis (`AGENTS.md §3.2, §4.1`).

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use vasn_ir::{
    AlphabetEntry, AperTypeDesc, EmitMode, EnumValueEntry, ExtGroupEntry, IocDispatchKind,
    IocSetEntry, IocSetId, IrTables, MemberEntry, MemberFlags, NO_CRITICALITIES,
    NO_DEFAULT_OR_IOC, NO_EXT_GROUP, NO_PAYLOAD, StorageRepr, TypeFlags, TypeId, TypeKind,
    UperTypeDesc, WideRangeEntry,
};

use crate::codegen::flatten_ie::{FlatIePlan, analyze_flat_ie};
use crate::codegen::profile::{
    ApiExportPolicy, CodegenConfig, CodegenError, CodegenRule, UnrollPolicy,
};
use crate::codegen::rust_common::{
    FusedBitField, IntScalar, SparsePreambleRun, analyze_fixed_width_seq, find_fused_bit_runs,
    find_sparse_preamble_runs, int_scalar_for, size_bounds_of,
};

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

/// Compiler plan for 2-layer `BatchStruct` SIMD specialization of a UPER `SEQUENCE OF`/`SET OF`
/// whose element type is a fixed-width `1..=64`-bit `SEQUENCE`/`SET`.
#[derive(Clone, Debug)]
pub struct BatchStructPlan {
    /// Concrete element `SEQUENCE`/`SET` [`TypeId`].
    pub elem_tid: TypeId,
    /// Exact element bit stride (`1..=64`).
    pub stride_bits: u32,
    /// Recursively flattened fixed-width field tree for `elem_tid` (0-based bit offsets).
    pub fields: Vec<FusedBitField>,
}

/// Extensible classification of compiler-recognized SIMD specialization patterns.
#[derive(Clone, Debug)]
pub enum SimdPatternKind {
    /// Single- or cross-layer `FixedBitWindow` runs (`>= 2` consecutive mandatory fixed-width
    /// fields or nested fixed-width `SEQUENCE`/`SET`s <= 64b).
    FixedBitWindow {
        /// `(start_member_offset, fused_fields, total_bits)` for each fused run in the struct.
        runs: Vec<(usize, Vec<FusedBitField>, u32)>,
        /// Total count of top-level root fields covered across all runs (`<= root_cnt`).
        fused_fields: usize,
        /// Total count of leaf scalar fields covered across all runs (including flattened children).
        fused_leaf_fields: usize,
        /// Number of `BitReader::read_bits` / `BitWriter::write_bits` calls saved (`fused_leaf_fields - runs.len()`).
        saved_reads: usize,
        /// Total root member count (`desc.payload_count`) of the anchor `SEQUENCE`/`SET`.
        root_cnt: usize,
    },
    /// 2-layer UPER `SEQUENCE OF`/`SET OF` bulk fixed-width struct SIMD batching (`1..=64`-bit stride).
    BatchStruct(BatchStructPlan),
    /// 1-layer sparse `PreambleScan` runs (`>= 8` contiguous optional/default root members).
    SparsePreamble {
        /// Contiguous optional/default root member runs (`>= 8` members each).
        runs: Vec<SparsePreambleRun>,
        /// Total root `OPTIONAL`/`DEFAULT` preamble bit count.
        opt_count: usize,
        /// Total root member count (`desc.payload_count`) of the anchor `SEQUENCE`/`SET`.
        root_cnt: usize,
    },
}

/// A single SIMD pattern match discovered during Pass 1 (`analyze_simd_patterns`).
#[derive(Clone, Debug)]
pub struct SimdMatch {
    /// Anchor `SEQUENCE`/`SET` type where the SIMD pattern applies.
    pub anchor: TypeId,
    /// All types that must be unrolled atomically for this pattern to fire cleanly.
    pub required_unroll: Vec<TypeId>,
    /// Whether this match satisfies the Plan 2+ cold gain gate for automatic unrolling.
    pub passes_cold_gain_gate: bool,
    /// Pattern-specific payload and gain metrics.
    pub kind: SimdPatternKind,
}

/// Identifies a specific value-containment edge out of a parent type for cycle breaking.
#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum BoxEdge {
    /// Member or `CHOICE` alternative at `member_offset` (`0..root_count + ext_count`).
    Member(usize),
    /// Concrete target in an `OpenType` enum for IOC key `key`.
    IocKey(i64),
    /// Element of a `StaticCapVec` `SEQUENCE OF`/`SET OF`.
    SeqOfElem,
}

/// Compacted, remapped subset of `IrTables` containing ONLY types and auxiliary tables
/// reachable from the configured roots.
#[derive(Clone, Debug, Default)]
pub struct CompactedIr {
    /// Reachable APER type descriptors (populated only for [`CodegenRule::Aper`]).
    pub aper_types: Vec<AperTypeDesc>,
    /// Reachable UPER type descriptors (populated only for [`CodegenRule::Uper`]).
    pub uper_types: Vec<UperTypeDesc>,
    /// Remapped member/alternative entries for reachable composites.
    pub members: Vec<MemberEntry>,
    /// Remapped `[[ ... ]]` extension addition groups for reachable sequences/sets.
    pub ext_groups: Vec<ExtGroupEntry>,
    /// Enumeration value entries for reachable `ENUMERATED` types.
    pub enum_values: Vec<EnumValueEntry>,
    /// Wide integer bounds referenced by reachable integers.
    pub wide_ranges: Vec<WideRangeEntry>,
    /// Permitted alphabets referenced by reachable known-multiplier strings.
    pub alphabets: Vec<AlphabetEntry>,
    /// Canonical codepoints referenced by [`Self::alphabets`].
    pub alphabet_chars: Vec<u32>,
    /// Remapped IOC set descriptors.
    pub ioc_sets: Vec<IocSetEntry>,
    /// Sorted `u16` keys for `SimdSoaU16` IOC sets.
    pub ioc_keys_u16: Vec<u16>,
    /// Sorted `i64` keys for `SortedI64` IOC sets.
    pub ioc_keys_i64: Vec<i64>,
    /// Remapped IOC target [`TypeId`]s.
    pub ioc_types: Vec<TypeId>,
    /// Optional parallel IOC criticalities.
    pub ioc_criticalities: Vec<u8>,
    /// Remapped root [`TypeId`]s.
    pub root_types: Vec<TypeId>,
    /// Mapping from original `IrTables` [`TypeId`] to compacted [`TypeId`].
    pub old_to_new_tid: BTreeMap<TypeId, TypeId>,
    /// Mapping from original `IrTables` [`IocSetId`] to compacted [`IocSetId`].
    pub old_to_new_ioc: BTreeMap<IocSetId, IocSetId>,
}

/// Complete codegen plan produced by [`plan_codegen`].
#[derive(Clone, Debug)]
pub struct CodegenPlan {
    /// Target encoding rule (`Aper` or `Uper`).
    pub rule: CodegenRule,
    /// Ordered root [`TypeId`]s (in original `IrTables` ID space).
    pub roots: Vec<TypeId>,
    /// Deterministic sorted list of all reachable [`TypeId`]s (original `IrTables` ID space).
    pub reachable: Vec<TypeId>,
    /// Assigned [`EmitMode`] (`Table` vs `Unrolled`) for each reachable [`TypeId`].
    pub emit_modes: BTreeMap<TypeId, EmitMode>,
    /// Monotonic [`UnrollReason`] bitflags explaining why each reachable [`TypeId`] was unrolled.
    pub unroll_reasons: BTreeMap<TypeId, UnrollReason>,
    /// `true` when `config.profile.unroll == UnrollPolicy::All` (Full-Unroll).
    pub forced_unrolled: bool,
    /// All compiler-recognized SIMD pattern matches discovered during Pass 1
    /// (including candidates blocked by the cold gain gate or when `unroll == UnrollPolicy::None`).
    pub simd_matches: Vec<SimdMatch>,
    /// Activated `FixedBitWindow` runs `(start_member_offset, fields, total_bits)` per `SEQUENCE`/`SET`.
    pub fused_runs: BTreeMap<TypeId, Vec<(usize, Vec<FusedBitField>, u32)>>,
    /// Activated UPER 2-layer `BatchStruct` plans keyed by `SEQUENCE OF`/`SET OF` [`TypeId`].
    pub batch_structs: BTreeMap<TypeId, BatchStructPlan>,
    /// Activated `BatchStruct` element `(stride_bits, fields)` keyed by concrete element `SEQUENCE`/`SET` [`TypeId`].
    pub batch_struct_elems: BTreeMap<TypeId, (u32, Vec<FusedBitField>)>,
    /// Activated 1-layer sparse `PreambleScan` runs keyed by `SEQUENCE`/`SET` [`TypeId`].
    pub sparse_preambles: BTreeMap<TypeId, Vec<SparsePreambleRun>>,
    /// Edges broken via arena-allocated `&'a Target<'a>` references to prevent infinite struct sizes.
    pub boxed_edges: BTreeSet<(TypeId, BoxEdge)>,
    /// Reachable composite [`TypeId`]s participating in any runtime recursion cycle (guarded via
    /// `BitReader::enter_depth` / `exit_depth` against stack-overflow DoS inputs).
    pub recursive_types: BTreeSet<TypeId>,
    /// Reachable [`TypeId`]s whose generated Rust type requires a lifetime parameter `<'a>`.
    pub needs_lifetime: BTreeSet<TypeId>,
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
    /// Opt-in 3GPP ProtocolIE structural flattening plan (`Some` only when `rule == Aper` and
    /// `config.profile.flatten_protocol_ie == true`).
    pub flat_ie: Option<FlatIePlan>,
    /// Compacted `.rodata` IR tables covering only reachable types and referenced auxiliary tables.
    pub compact: CompactedIr,
}

impl CodegenPlan {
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

    /// Returns `true` if `(parent_tid, member_offset)` uses uniform 8-byte arena-reference storage
    /// (`Option<&'a FooExt<'a>>` or `&'a FooExt<'a>`) for L3 extension containers.
    #[inline]
    pub fn is_arena_ref_member(&self, parent_tid: TypeId, member_offset: usize) -> bool {
        self.flat_ie
            .as_ref()
            .is_some_and(|f| f.arena_ref_members.contains(&(parent_tid, member_offset)))
    }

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

    /// Returns all compiler-recognized SIMD pattern matches discovered during Pass 1
    /// (including candidates blocked by the cold gain gate or when `unroll == UnrollPolicy::None`).
    #[inline]
    pub fn simd_matches(&self) -> &[SimdMatch] {
        &self.simd_matches
    }

    /// Returns the activated `FixedBitWindow` runs for `tid` (empty slice if none).
    #[inline]
    pub fn fused_runs_of(&self, tid: TypeId) -> &[(usize, Vec<FusedBitField>, u32)] {
        self.fused_runs.get(&tid).map_or(&[], Vec::as_slice)
    }

    /// Returns the activated `BatchStructPlan` for a UPER `SEQUENCE OF`/`SET OF` `tid`, if any.
    #[inline]
    pub fn batch_struct_of(&self, tid: TypeId) -> Option<&BatchStructPlan> {
        self.batch_structs.get(&tid)
    }

    /// Returns `(stride_bits, fields)` if `tid` is the element `SEQUENCE`/`SET` of an activated
    /// UPER `BatchStruct` `SEQUENCE OF`/`SET OF` (so `__from_bit_window` / `__to_bit_window` are emitted).
    #[inline]
    pub fn batch_struct_elem_of(&self, tid: TypeId) -> Option<&(u32, Vec<FusedBitField>)> {
        self.batch_struct_elems.get(&tid)
    }

    /// Returns the activated sparse `PreambleScan` runs for `tid` (empty slice if none).
    #[inline]
    pub fn sparse_preamble_runs_of(&self, tid: TypeId) -> &[SparsePreambleRun] {
        self.sparse_preambles.get(&tid).map_or(&[], Vec::as_slice)
    }

    /// Returns `true` if the value edge `(parent, edge)` must be arena-indirected as `&'a Child`.
    #[inline]
    pub fn is_boxed(&self, parent: TypeId, edge: BoxEdge) -> bool {
        self.boxed_edges.contains(&(parent, edge))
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

    /// Returns `true` if `tid` uses the Tier 0 `#[repr(C)]` `table::decode_struct_trusted` engine.
    #[inline]
    pub fn uses_table_engine(&self, tid: TypeId) -> bool {
        self.table_eligible.contains(&tid)
    }

    /// Returns `true` if `tid` is a Tier 0 `CHOICE` executed via `table::decode_choice_trusted`.
    #[inline]
    pub fn uses_table_choice(&self, tid: TypeId) -> bool {
        self.table_eligible_choices.contains(&tid)
    }

    /// Returns `true` if `tid` is a keyed `OpenTypeEnum` emitted as `#[repr(C, u16)]` for Tier 0 IOC tables.
    #[inline]
    pub fn uses_table_open_type(&self, tid: TypeId) -> bool {
        self.table_eligible_open_types.contains(&tid)
    }

    /// Returns `true` if `tid` (a keyed `OpenTypeEnum`) still needs unrolled `decode_with_key`/`encode`.
    #[inline]
    pub fn needs_unrolled_open_type_codec(&self, tid: TypeId) -> bool {
        !self.table_eligible_open_types.contains(&tid) || self.unrolled_open_types.contains(&tid)
    }
}

/// Resolves any `TypeKind::Alias` chain (bounded to 16 hops) to the concrete target [`TypeId`].
pub fn resolve_alias(tables: &IrTables<'_>, mut tid: TypeId) -> TypeId {
    for _ in 0..16 {
        let Some(desc) = tables.aper_type(tid) else {
            break;
        };
        if desc.type_kind() == Some(TypeKind::Alias) {
            let next = TypeId::new(desc.payload_start);
            if !next.is_valid() || next == tid {
                break;
            }
            tid = next;
        } else {
            break;
        }
    }
    tid
}

/// Returns all `(key, target_tid)` entries in an [`IocSetId`], sorted deterministically by key.
pub fn ioc_entries(tables: &IrTables<'_>, sid: IocSetId) -> Vec<(i64, TypeId)> {
    let Some(set) = tables.ioc.set(sid) else {
        return Vec::new();
    };
    let Some(kind) = set.dispatch_kind() else {
        return Vec::new();
    };
    let types = tables.ioc.types_slice(sid).unwrap_or(&[]);
    let mut out = Vec::new();
    match kind {
        IocDispatchKind::Empty => {}
        IocDispatchKind::DenseLut => {
            let base = set.base_or_keys_start as i64;
            for (i, &tid) in types.iter().enumerate() {
                if tid.is_valid() {
                    out.push((base + i as i64, tid));
                }
            }
        }
        IocDispatchKind::SimdSoaU16 => {
            let keys = tables.ioc.keys_u16_slice(sid).unwrap_or(&[]);
            for (&k, &tid) in keys.iter().zip(types.iter()) {
                if tid.is_valid() {
                    out.push((k as i64, tid));
                }
            }
        }
        IocDispatchKind::SortedI64 => {
            let keys = tables.ioc.keys_i64_slice(sid).unwrap_or(&[]);
            for (&k, &tid) in keys.iter().zip(types.iter()) {
                if tid.is_valid() {
                    out.push((k, tid));
                }
            }
        }
    }
    out
}

/// Returns `Some(IocSetId)` if `tid` is an `OpenType` bound to a non-empty IOC set.
pub fn open_type_ioc_set(tables: &IrTables<'_>, tid: TypeId) -> Option<IocSetId> {
    let concrete = resolve_alias(tables, tid);
    let desc = tables.aper_type(concrete)?;
    if desc.type_kind() != Some(TypeKind::OpenType) || desc.payload_start == NO_PAYLOAD {
        return None;
    }
    let sid = IocSetId::new(desc.payload_start);
    if ioc_entries(tables, sid).is_empty() {
        None
    } else {
        Some(sid)
    }
}

/// Returns `Some((key_member_offset_abs, IocSetId))` if member `member_offset` of `seq_tid` is a
/// keyed `OpenType` bound to a non-empty IOC set whose `@key` sibling precedes it in the same
/// `SEQUENCE`/`SET` root list.
pub fn seq_member_open_type_key(
    tables: &IrTables<'_>,
    seq_tid: TypeId,
    member_offset: usize,
) -> Option<(usize, IocSetId)> {
    let desc = tables.aper_type(seq_tid)?;
    let start = desc.payload_start as usize;
    let total = usize::from(desc.payload_count) + usize::from(desc.ext_count);
    if member_offset >= total {
        return None;
    }
    let m = tables.members.get(start + member_offset)?;
    let sid = if MemberFlags::has(m.flags, MemberFlags::OPEN_TYPE)
        && m.default_or_ioc != NO_DEFAULT_OR_IOC
    {
        let s = IocSetId::new(m.default_or_ioc);
        if ioc_entries(tables, s).is_empty() {
            return None;
        }
        s
    } else {
        open_type_ioc_set(tables, m.type_id)?
    };

    let set = tables.ioc.set(sid)?;
    if set.key_member_offset >= 0 {
        return None;
    }
    let key_idx = (member_offset as isize) + (set.key_member_offset as isize);
    if key_idx < 0 || (key_idx as usize) >= usize::from(desc.payload_count) {
        return None;
    }
    Some((key_idx as usize, sid))
}

/// Returns the `IocKeyKind` variant name if `key_tid` is a mandatory scalar key supported by
/// `table::IocTableLayout` (`u8/u16/u32/u64/i8/i16/i32/i64` integer, or non-extensible
/// `ENUMERATED` whose ASN.1 values equal canonical discriminants `0..root_count`).
pub fn table_ioc_key_kind(tables: &IrTables<'_>, key_tid: TypeId) -> Option<&'static str> {
    let concrete = resolve_alias(tables, key_tid);
    let desc = tables.aper_type(concrete)?;
    match desc.type_kind()? {
        TypeKind::Integer => match int_scalar_for(tables, concrete) {
            IntScalar::U8 => Some("IocKeyKind::U8"),
            IntScalar::U16 => Some("IocKeyKind::U16"),
            IntScalar::U32 => Some("IocKeyKind::U32"),
            IntScalar::U64 => Some("IocKeyKind::U64"),
            IntScalar::I8 => Some("IocKeyKind::I8"),
            IntScalar::I16 => Some("IocKeyKind::I16"),
            IntScalar::I32 => Some("IocKeyKind::I32"),
            IntScalar::I64 => Some("IocKeyKind::I64"),
            IntScalar::I128 => None,
        },
        TypeKind::Enumerated => {
            if desc.is_extensible() {
                return None;
            }
            let start = desc.payload_start as usize;
            let root_cnt = usize::from(desc.payload_count);
            let vals = tables.enum_values.get(start..start + root_cnt)?;
            if vals.iter().enumerate().all(|(i, ev)| ev.value == i as i64) {
                Some("IocKeyKind::U32")
            } else {
                None
            }
        }
        _ => None,
    }
}

/// Returns `true` if a keyed `OpenType` member at `member_offset` in `seq_tid` can be lowered
/// directly to a Tier 0 `FieldStorageKind::KeyedOpenType` (`IocTableLayout`).
pub fn can_table_keyed_open_type_member(
    tables: &IrTables<'_>,
    boxed_edges: &BTreeSet<(TypeId, BoxEdge)>,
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
    if boxed_edges.contains(&(seq_tid, BoxEdge::Member(member_offset)))
        || boxed_edges.contains(&(seq_tid, BoxEdge::Member(key_idx)))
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

/// Returns `true` if `tid` (`BitString`) uses an inline scalar `u8..u128` (`AGENTS.md §4.1`).
pub fn is_inline_bit_string(tables: &IrTables<'_>, tid: TypeId) -> Option<u32> {
    let concrete = resolve_alias(tables, tid);
    let desc = tables.aper_type(concrete)?;
    if desc.type_kind() != Some(TypeKind::BitString) {
        return None;
    }
    if desc.is_extensible()
        || desc.payload_start != NO_PAYLOAD
        || !TypeFlags::has(desc.flags, TypeFlags::HAS_SIZE_CONSTRAINT)
    {
        return None;
    }
    let lb = u32::try_from(desc.lb_or_aux).ok()?;
    let ub = desc.range_or_ub;
    if lb == ub && lb <= 128 && desc.storage() == Some(StorageRepr::InlineScalar) {
        Some(lb)
    } else {
        None
    }
}

/// Returns `Some(n)` if `tid` (`OctetString`) uses an inline byte array `[u8; n]` (`AGENTS.md §4.1`).
pub fn is_inline_octet_string(tables: &IrTables<'_>, tid: TypeId) -> Option<usize> {
    let concrete = resolve_alias(tables, tid);
    let desc = tables.aper_type(concrete)?;
    if desc.type_kind() != Some(TypeKind::OctetString) {
        return None;
    }
    if desc.is_extensible()
        || desc.payload_start != NO_PAYLOAD
        || !TypeFlags::has(desc.flags, TypeFlags::HAS_SIZE_CONSTRAINT)
    {
        return None;
    }
    let lb = u32::try_from(desc.lb_or_aux).ok()?;
    let ub = desc.range_or_ub;
    if lb == ub && lb <= 16 && desc.storage() == Some(StorageRepr::InlineBytes) {
        Some(lb as usize)
    } else {
        None
    }
}

/// Builds the complete [`CodegenPlan`] from `tables` and `config`.
pub fn plan_codegen(
    tables: &IrTables<'_>,
    config: &CodegenConfig,
) -> Result<CodegenPlan, CodegenError> {
    if tables.aper_types.len() != tables.uper_types.len() {
        return Err(CodegenError::InvalidIr(
            "aper_types and uper_types table length mismatch".to_owned(),
        ));
    }

    // 1. Resolve root TypeIds.
    let roots = resolve_roots(tables, &config.roots)?;

    // 2. Compute deterministic reachable closure.
    let reachable = compute_reachable(tables, &roots);

    // 3. Detect value-containment cycles (layout boxing) and all runtime recursion cycles (depth guard).
    let boxed_edges = detect_cycles(tables, &roots, &reachable);
    let recursive_types = detect_recursive_types(tables, &reachable);

    // 4. 3-Pass Auto-Unroll + Hot-Guided monotonic merge planning into emit_modes, unroll_reasons,
    //    simd_matches, fused_runs, batch_structs, and sparse_preambles.
    let (
        mut emit_modes,
        unroll_reasons,
        simd_matches,
        mut fused_runs,
        batch_structs,
        batch_struct_elems,
        mut sparse_preambles,
    ) = assign_emit_modes(tables, config, &reachable, &boxed_edges, &recursive_types);

    // 4b. Opt-in 3GPP ProtocolIE structural flattening (APER-only).
    let flat_ie = if config.rule == CodegenRule::Aper && config.profile.flatten_protocol_ie {
        let fp = analyze_flat_ie(tables, &roots, &reachable, &boxed_edges);
        for &tid in fp
            .containers
            .keys()
            .chain(fp.choice_exts.keys())
            .chain(fp.pdu_envelopes.keys())
        {
            emit_modes.insert(tid, EmitMode::Table);
            fused_runs.remove(&tid);
            sparse_preambles.remove(&tid);
        }
        Some(fp)
    } else {
        None
    };

    // 5. Compute lifetime `'a` fixed-point across reachable types (accounting for flattening).
    let needs_lifetime = compute_lifetimes(tables, &reachable, &boxed_edges, flat_ie.as_ref());

    // 6. Identify Table-engine eligible SEQUENCE/SET structs, CHOICEs, and keyed OpenTypes.
    let mut table_eligible = compute_table_eligible(tables, &reachable, &emit_modes, &boxed_edges);
    let mut table_eligible_choices = compute_table_eligible_choices(tables, &reachable, &emit_modes);
    if let Some(ref fp) = flat_ie {
        table_eligible.retain(|t| !fp.is_suppressed(*t) && !fp.is_flat_nominal(*t));
        table_eligible_choices.retain(|t| !fp.is_suppressed(*t) && !fp.is_flat_nominal(*t));
    }
    let (mut table_eligible_open_types, mut unrolled_open_types) =
        compute_table_open_types(tables, &roots, &reachable, &table_eligible);
    if let Some(ref fp) = flat_ie {
        table_eligible_open_types.retain(|t| !fp.is_suppressed(*t));
        unrolled_open_types.retain(|t| !fp.is_suppressed(*t));
    }

    // 7. Resolve optional public encode/decode API allowlist.
    let api_allowlist = resolve_api_allowlist(tables, &roots, &config.profile.api_export)?;

    // 8. Compact and remap IR tables for `.rodata` emission.
    let compact = compact_ir(tables, config.rule, &roots, &reachable, &emit_modes);

    Ok(CodegenPlan {
        rule: config.rule,
        roots,
        reachable,
        emit_modes,
        unroll_reasons,
        forced_unrolled: config.profile.unroll == UnrollPolicy::All,
        simd_matches,
        fused_runs,
        batch_structs,
        batch_struct_elems,
        sparse_preambles,
        boxed_edges,
        recursive_types,
        needs_lifetime,
        table_eligible,
        table_eligible_choices,
        table_eligible_open_types,
        unrolled_open_types,
        api_allowlist,
        flat_ie,
        compact,
    })
}

/// Resolves [`ApiExportPolicy`] into an optional set of concrete/alias [`TypeId`]s allowed to emit
/// public `decode` / `encode` / `decode_pdu` / `encode_pdu` APIs.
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

/// Flattened-aware variant of [`mark_internal_codec_dep`] for `collect_internal_codec_deps`.
pub(crate) fn mark_internal_codec_dep_with_plan(
    tables: &IrTables<'_>,
    plan: &CodegenPlan,
    out: &mut BTreeSet<TypeId>,
    mut tid: TypeId,
) {
    let mut hops = 0usize;
    while hops < 64 {
        hops += 1;
        tid = resolve_alias(tables, tid);
        if let Some(ref fp) = plan.flat_ie {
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
    plan: &CodegenPlan,
    custom_deps: &BTreeSet<TypeId>,
) -> BTreeSet<TypeId> {
    let mut needed = custom_deps.clone();

    // 1. Exported alias roots / allowlisted SEQUENCE OF aliases call their target type's decode/encode.
    for &tid in &plan.reachable {
        if plan.is_flat_suppressed(tid) {
            continue;
        }
        if plan.is_api_exported(tid)
            && tables.aper_type(tid).and_then(|d| d.type_kind()) == Some(TypeKind::Alias)
        {
            mark_internal_codec_dep_with_plan(tables, plan, &mut needed, tid);
        }
    }

    // 2. Unrolled SEQUENCE/SET/CHOICE types emit their own decode/encode and call their children.
    for &tid in &plan.reachable {
        if plan.is_flat_suppressed(tid) || plan.is_flat_nominal(tid) {
            continue;
        }
        let Some(desc) = tables.aper_type(tid) else {
            continue;
        };
        match desc.type_kind() {
            Some(TypeKind::Sequence | TypeKind::Set) if !plan.uses_table_engine(tid) => {
                needed.insert(tid);
                let start = desc.payload_start as usize;
                let total = usize::from(desc.payload_count) + usize::from(desc.ext_count);
                if let Some(members) = tables.members.get(start..start + total) {
                    for m in members {
                        mark_internal_codec_dep_with_plan(tables, plan, &mut needed, m.type_id);
                    }
                }
            }
            Some(TypeKind::Choice) if !plan.uses_table_choice(tid) => {
                needed.insert(tid);
                let start = desc.payload_start as usize;
                let total = usize::from(desc.payload_count) + usize::from(desc.ext_count);
                if let Some(alts) = tables.members.get(start..start + total) {
                    for a in alts {
                        mark_internal_codec_dep_with_plan(tables, plan, &mut needed, a.type_id);
                    }
                }
            }
            Some(TypeKind::OpenType) if plan.needs_unrolled_open_type_codec(tid) => {
                if let Some(set_id) = open_type_ioc_set(tables, tid) {
                    for (_, target_tid) in ioc_entries(tables, set_id) {
                        mark_internal_codec_dep_with_plan(tables, plan, &mut needed, target_tid);
                    }
                }
            }
            _ => {}
        }
    }

    needed
}

fn resolve_roots(
    tables: &IrTables<'_>,
    requested: &[String],
) -> Result<Vec<TypeId>, CodegenError> {
    if requested.is_empty() {
        if !tables.root_types.is_empty() {
            return Ok(tables.root_types.to_vec());
        }
        // Fallback: all valid types if root_types is empty.
        return Ok((0..tables.aper_types.len())
            .map(|i| TypeId::new(i as u32))
            .collect());
    }

    let Some(debug) = tables.debug else {
        return Err(CodegenError::InvalidConfig(
            "cannot resolve named `--root` types when IrTables has no DebugMeta".to_owned(),
        ));
    };

    let mut roots = Vec::with_capacity(requested.len());
    for name in requested {
        let mut found = None;
        for idx in 0..tables.aper_types.len() {
            let tid = TypeId::new(idx as u32);
            if debug.type_name(tid) == Some(name.as_str()) {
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

/// Returns `true` if `tid` is a `SEQUENCE`/`SET` that cannot use the shared `table::decode_struct_trusted`
/// engine even when assigned `EmitMode::Table` (narrow fallback: only if a keyed `OpenType`
/// depends on a non-scalar/optional/boxed/non-extensible key, or an extension group exceeds 255
/// optional preamble bits).
fn is_naturally_non_table_seq(
    tables: &IrTables<'_>,
    boxed_edges: &BTreeSet<(TypeId, BoxEdge)>,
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
            && !can_table_keyed_open_type_member(tables, boxed_edges, tid, idx)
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

/// Pass 1: Scans all reachable `SEQUENCE`/`SET` and UPER `SEQUENCE OF`/`SET OF` types for
/// compiler-recognized SIMD patterns (`FixedBitWindow` and `BatchStruct`) and evaluates the
/// Plan 2+ cold gain gate.
fn analyze_simd_patterns(
    tables: &IrTables<'_>,
    rule: CodegenRule,
    reachable: &[TypeId],
    boxed_edges: &BTreeSet<(TypeId, BoxEdge)>,
    recursive_types: &BTreeSet<TypeId>,
) -> Vec<SimdMatch> {
    let mut matches = Vec::new();
    for &tid in reachable {
        let Some(desc) = tables.aper_type(tid) else {
            continue;
        };
        match desc.type_kind() {
            Some(TypeKind::Sequence | TypeKind::Set) => {
                let root_cnt = usize::from(desc.payload_count);
                let runs = find_fused_bit_runs(tables, rule, tid, boxed_edges, recursive_types);
                if !runs.is_empty() {
                    let fused_top_fields: usize = runs.iter().map(|(_, r, _)| r.len()).sum();
                    let fused_leaf_fields: usize = runs
                        .iter()
                        .map(|(_, r, _)| r.iter().map(FusedBitField::leaf_count).sum::<usize>())
                        .sum();
                    let saved_reads = fused_leaf_fields - runs.len();
                    // Plan 2+ Cold Gain Gate:
                    // Require meaningful read reduction (`saved_reads >= 2` or `>= 1/3` root fields fused)
                    // AND cap cold bloat on large structs (`root_cnt <= 24` or `>= 1/3` fused).
                    let passes_cold_gain_gate = (saved_reads >= 2 || fused_top_fields * 3 >= root_cnt)
                        && (root_cnt <= 24 || fused_top_fields * 3 >= root_cnt);

                    let mut required_unroll = vec![tid];
                    let mut seen = BTreeSet::new();
                    seen.insert(tid);
                    let mut nested = Vec::new();
                    for (_, run, _) in &runs {
                        for f in run {
                            f.collect_nested_seqs(&mut nested);
                        }
                    }
                    for child_tid in nested {
                        if seen.insert(child_tid) {
                            required_unroll.push(child_tid);
                        }
                    }

                    matches.push(SimdMatch {
                        anchor: tid,
                        required_unroll,
                        passes_cold_gain_gate,
                        kind: SimdPatternKind::FixedBitWindow {
                            runs,
                            fused_fields: fused_top_fields,
                            fused_leaf_fields,
                            saved_reads,
                            root_cnt,
                        },
                    });
                }

                let sparse_runs = find_sparse_preamble_runs(tables, tid);
                if !sparse_runs.is_empty() {
                    let start = desc.payload_start as usize;
                    let opt_count = (0..root_cnt)
                        .filter(|&idx| tables.members[start + idx].has_preamble_bit())
                        .count();
                    // Auto-unroll compact RRC structs (<= 24 root fields); prevent cold `.text`
                    // bloat on huge structs (e.g. 160-field `BandNR`) unless HOT or already unrolled.
                    let passes_cold_gain_gate = root_cnt <= 24;
                    matches.push(SimdMatch {
                        anchor: tid,
                        required_unroll: vec![tid],
                        passes_cold_gain_gate,
                        kind: SimdPatternKind::SparsePreamble {
                            runs: sparse_runs,
                            opt_count,
                            root_cnt,
                        },
                    });
                }
            }
            Some(TypeKind::SequenceOf | TypeKind::SetOf) if rule == CodegenRule::Uper => {
                let Some(uper_desc) = tables.uper_type(tid) else {
                    continue;
                };
                if (uper_desc.storage() == Some(StorageRepr::StaticCapVec)
                    && uper_desc.static_cap > 0)
                    || boxed_edges.contains(&(tid, BoxEdge::SeqOfElem))
                {
                    continue;
                }
                let (_, ub, _) = size_bounds_of(tables, tid);
                if ub == Some(0) {
                    continue;
                }
                let elem_tid = resolve_alias(tables, TypeId::new(uper_desc.payload_start));
                // Yield 1-field `BOOLEAN` wrapper structs (e.g., LTE `InterFreqBandInfo`) to
                // 6-ISA `BatchBool` (`bit_bool::unpack_bits_to_u8` / `pack_u8_to_bits`), which
                // runs in both Table and Unrolled modes at 32/64 bools per vector without unrolling.
                if is_batch_bool_elem(tables, elem_tid).is_some() {
                    continue;
                }
                let Some((fields, stride_bits)) = analyze_fixed_width_seq(
                    tables,
                    CodegenRule::Uper,
                    elem_tid,
                    boxed_edges,
                    recursive_types,
                    0,
                ) else {
                    continue;
                };
                if !(1..=64).contains(&stride_bits) {
                    continue;
                }
                let mut required_unroll = vec![tid, elem_tid];
                let mut seen = BTreeSet::new();
                seen.insert(tid);
                seen.insert(elem_tid);
                let mut nested = Vec::new();
                for f in &fields {
                    f.collect_nested_seqs(&mut nested);
                }
                for child_tid in nested {
                    if seen.insert(child_tid) {
                        required_unroll.push(child_tid);
                    }
                }
                matches.push(SimdMatch {
                    anchor: tid,
                    required_unroll,
                    passes_cold_gain_gate: ub.is_none_or(|u| u >= 2),
                    kind: SimdPatternKind::BatchStruct(BatchStructPlan {
                        elem_tid,
                        stride_bits,
                        fields,
                    }),
                });
            }
            _ => {}
        }
    }
    matches
}

/// Returns `Some(true)` if `elem_concrete` is a direct `BOOLEAN`, `Some(false)` if it is a
/// non-extensible single-mandatory-`BOOLEAN` `SEQUENCE`/`SET` wrapper struct (guaranteed
/// `#[repr(C)]`, `size_of == 1`, `align_of == 1`, e.g., LTE `InterFreqBandInfo`), or `None`.
pub(crate) fn is_batch_bool_elem(tables: &IrTables<'_>, elem_concrete: TypeId) -> Option<bool> {
    let edesc = tables.uper_type(elem_concrete)?;
    match edesc.type_kind()? {
        TypeKind::Boolean => Some(true),
        TypeKind::Sequence | TypeKind::Set => {
            if edesc.is_extensible() || edesc.ext_count != 0 || edesc.payload_count != 1 {
                return None;
            }
            let m = tables.members.get(edesc.payload_start as usize)?;
            if m.is_optional() || m.has_default() {
                return None;
            }
            let inner = resolve_alias(tables, m.type_id);
            let inner_desc = tables.uper_type(inner)?;
            if inner_desc.type_kind() == Some(TypeKind::Boolean) {
                Some(false)
            } else {
                None
            }
        }
        _ => None,
    }
}

/// Pass 2: Propagates `HOT` specialization from `config.profile.hot_types` via BFS up to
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

type EmitModePlan = (
    BTreeMap<TypeId, EmitMode>,
    BTreeMap<TypeId, UnrollReason>,
    Vec<SimdMatch>,
    BTreeMap<TypeId, Vec<(usize, Vec<FusedBitField>, u32)>>,
    BTreeMap<TypeId, BatchStructPlan>,
    BTreeMap<TypeId, (u32, Vec<FusedBitField>)>,
    BTreeMap<TypeId, Vec<SparsePreambleRun>>,
);

/// Pass 3: Monotonically merges Pass 1 (AUTO heuristic SIMD analysis) and Pass 2 (HOT) results
/// into final `emit_modes`, `unroll_reasons`, discovered `simd_matches`, and activated
/// `fused_runs`, `batch_structs`, and `sparse_preambles`.
fn assign_emit_modes(
    tables: &IrTables<'_>,
    config: &CodegenConfig,
    reachable: &[TypeId],
    boxed_edges: &BTreeSet<(TypeId, BoxEdge)>,
    recursive_types: &BTreeSet<TypeId>,
) -> EmitModePlan {
    let mut emit_modes = BTreeMap::new();
    let mut unroll_reasons = BTreeMap::new();
    let mut fused_runs = BTreeMap::new();
    let mut batch_structs = BTreeMap::new();
    let mut batch_struct_elems = BTreeMap::new();
    let mut sparse_preambles = BTreeMap::new();

    // Pass 1: Always analyze SIMD patterns across all reachable SEQUENCE/SET & UPER SEQUENCE OF
    // types so `CodegenPlan::simd_matches` exposes all recognized opportunities (even when
    // `unroll == UnrollPolicy::None` / Pure Table mode).
    let simd_matches =
        analyze_simd_patterns(tables, config.rule, reachable, boxed_edges, recursive_types);

    // Pure Table configuration (`unroll == UnrollPolicy::None && hot_types.is_empty()`):
    // zero unrolled types, zero unrolled SIMD activations, while still returning `simd_matches`.
    if config.profile.is_pure_table() {
        for &tid in reachable {
            emit_modes.insert(tid, EmitMode::Table);
            unroll_reasons.insert(tid, UnrollReason::NONE);
        }
        return (
            emit_modes,
            unroll_reasons,
            simd_matches,
            fused_runs,
            batch_structs,
            batch_struct_elems,
            sparse_preambles,
        );
    }

    // Full-Unroll mode (`unroll == UnrollPolicy::All`): every reachable type is HOT, and every
    // recognized SIMD match activates.
    if config.profile.unroll == UnrollPolicy::All {
        for &tid in reachable {
            emit_modes.insert(tid, EmitMode::Unrolled);
            unroll_reasons.insert(tid, UnrollReason::HOT);
        }
        for m in &simd_matches {
            for &t in &m.required_unroll {
                let prev = unroll_reasons
                    .get(&t)
                    .copied()
                    .unwrap_or(UnrollReason::HOT);
                unroll_reasons.insert(t, prev.union(UnrollReason::AUTO));
            }
            match &m.kind {
                SimdPatternKind::FixedBitWindow { runs, .. } => {
                    fused_runs.insert(m.anchor, runs.clone());
                }
                SimdPatternKind::BatchStruct(plan) => {
                    batch_struct_elems
                        .entry(plan.elem_tid)
                        .or_insert_with(|| (plan.stride_bits, plan.fields.clone()));
                    batch_structs.insert(m.anchor, plan.clone());
                }
                SimdPatternKind::SparsePreamble { runs, .. } => {
                    sparse_preambles.insert(m.anchor, runs.clone());
                }
            }
        }
        mirror_aliases(tables, reachable, &mut emit_modes, &mut unroll_reasons);
        return (
            emit_modes,
            unroll_reasons,
            simd_matches,
            fused_runs,
            batch_structs,
            batch_struct_elems,
            sparse_preambles,
        );
    }

    // Auto-Unroll / Hot-Guided mode (`unroll` is `None` or `Auto`, with optional `hot_types`).
    let auto_enabled = config.profile.unroll == UnrollPolicy::Auto;
    for &tid in reachable {
        emit_modes.insert(tid, EmitMode::Table);
        unroll_reasons.insert(tid, UnrollReason::NONE);
    }

    // Pass 2: Propagate HOT paths from `.vasn-profile`.
    let hot_set = propagate_hot_paths(tables, config, reachable);

    // Apply Pass 1 (AUTO): atomic multi-layer unroll for matches passing the cold gain gate.
    if auto_enabled {
        for m in &simd_matches {
            if m.passes_cold_gain_gate {
                for &t in &m.required_unroll {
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

    // Apply Pass 2 (HOT): monotonic union onto `emit_modes` and `unroll_reasons` (never overwriting AUTO).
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
    for m in &simd_matches {
        match &m.kind {
            SimdPatternKind::BatchStruct(plan) => {
                if emit_modes.get(&m.anchor).copied() == Some(EmitMode::Unrolled) {
                    for &t in &m.required_unroll {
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
                    batch_structs.insert(m.anchor, plan.clone());
                }
            }
            SimdPatternKind::FixedBitWindow { runs, .. } => {
                deferred_fbw.push((m.anchor, m.required_unroll.as_slice(), runs.as_slice()));
            }
            SimdPatternKind::SparsePreamble { runs, .. } => {
                deferred_sparse.push((m.anchor, runs.as_slice()));
            }
        }
    }

    // Unconditional `FixedBitWindow` activation on already-unrolled or naturally non-table anchors.
    // Note: flattened `NestedSeq` children have `preamble_bits == 0 && ext_count == 0` (no `AsnOpt`
    // and no lifetime), so inline struct construction inside `anchor` is valid regardless of the
    // child's emit mode; when `anchor` is `Unrolled` and `auto_enabled` is true, we also
    // promote flattened children to `Unrolled | AUTO`.
    for (anchor, required_unroll, runs) in deferred_fbw {
        let anchor_unrolled = emit_modes.get(&anchor).copied() == Some(EmitMode::Unrolled);
        let anchor_free_win = is_naturally_non_table_seq(tables, boxed_edges, anchor)
            && (auto_enabled || hot_set.contains(&anchor));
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
        let anchor_free_win = is_naturally_non_table_seq(tables, boxed_edges, anchor)
            && (auto_enabled || hot_set.contains(&anchor));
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

    mirror_aliases(tables, reachable, &mut emit_modes, &mut unroll_reasons);
    (
        emit_modes,
        unroll_reasons,
        simd_matches,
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

/// Fixed-point lifetime `'a` analysis over all reachable types.
fn compute_lifetimes(
    tables: &IrTables<'_>,
    reachable: &[TypeId],
    boxed_edges: &BTreeSet<(TypeId, BoxEdge)>,
    flat_ie: Option<&FlatIePlan>,
) -> BTreeSet<TypeId> {
    let mut needs = BTreeSet::new();

    // Base cases.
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
                    tables.ioc.set(sid).is_some_and(IocSetEntry::is_extensible)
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

    // Any parent with a boxed edge or L3 arena-ref member directly borrows `'a`.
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

    // Fixed-point propagation.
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

/// Identifies `Table`-mode `SEQUENCE`/`SET` types eligible for the shared `table::decode_struct_trusted`
/// engine (including structs with `ext_count > 0`, `[[ ... ]]` extension groups, and keyed `OpenType`s).
fn compute_table_eligible(
    tables: &IrTables<'_>,
    reachable: &[TypeId],
    emit_modes: &BTreeMap<TypeId, EmitMode>,
    boxed_edges: &BTreeSet<(TypeId, BoxEdge)>,
) -> BTreeSet<TypeId> {
    let mut eligible = BTreeSet::new();
    for &tid in reachable {
        if emit_modes.get(&tid).copied() != Some(EmitMode::Table) {
            continue;
        }
        let Some(desc) = tables.aper_type(tid) else {
            continue;
        };
        if !matches!(desc.type_kind(), Some(TypeKind::Sequence | TypeKind::Set)) {
            continue;
        }
        if is_naturally_non_table_seq(tables, boxed_edges, tid) {
            continue;
        }
        eligible.insert(tid);
    }
    eligible
}

/// Identifies `Table`-mode `CHOICE` types eligible for `table::decode_choice_trusted`.
fn compute_table_eligible_choices(
    tables: &IrTables<'_>,
    reachable: &[TypeId],
    emit_modes: &BTreeMap<TypeId, EmitMode>,
) -> BTreeSet<TypeId> {
    let mut eligible = BTreeSet::new();
    for &tid in reachable {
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

/// Classifies keyed `OpenTypeEnum` types into those referenced by Tier 0 `table_eligible` parents
/// (`#[repr(C, u16)]` + `IocTableLayout`) and those referenced by non-table/unrolled parents or
/// direct roots (requiring unrolled `decode_with_key`/`encode` methods).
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

/// Compacts `tables` down to ONLY reachable types and their referenced auxiliary slices.
fn compact_ir(
    tables: &IrTables<'_>,
    rule: CodegenRule,
    roots: &[TypeId],
    reachable: &[TypeId],
    emit_modes: &BTreeMap<TypeId, EmitMode>,
) -> CompactedIr {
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

    // Collect referenced auxiliary IDs in deterministic order.
    let mut wide_map: BTreeMap<u32, u32> = BTreeMap::new();
    let mut alpha_map: BTreeMap<u32, u32> = BTreeMap::new();
    let mut ioc_map: BTreeMap<IocSetId, IocSetId> = BTreeMap::new();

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

    let alloc_ioc = |old_sid: IocSetId,
                     ioc_map: &mut BTreeMap<IocSetId, IocSetId>,
                     out: &mut CompactedIr|
     -> IocSetId {
        if !old_sid.is_valid() {
            return IocSetId::INVALID;
        }
        if let Some(&mapped) = ioc_map.get(&old_sid) {
            return mapped;
        }
        let Some(&set) = tables.ioc.set(old_sid) else {
            return IocSetId::INVALID;
        };
        let kind = set.dispatch_kind().unwrap_or(IocDispatchKind::Empty);
        let new_base_or_keys = match kind {
            IocDispatchKind::Empty | IocDispatchKind::DenseLut => set.base_or_keys_start,
            IocDispatchKind::SimdSoaU16 => {
                let start = out.ioc_keys_u16.len() as u32;
                if let Some(ks) = tables.ioc.keys_u16_slice(old_sid) {
                    out.ioc_keys_u16.extend_from_slice(ks);
                }
                start
            }
            IocDispatchKind::SortedI64 => {
                let start = out.ioc_keys_i64.len() as u32;
                if let Some(ks) = tables.ioc.keys_i64_slice(old_sid) {
                    out.ioc_keys_i64.extend_from_slice(ks);
                }
                start
            }
        };
        let new_types_start = out.ioc_types.len() as u32;
        if let Some(ts) = tables.ioc.types_slice(old_sid) {
            for &t in ts {
                out.ioc_types.push(remap_tid(t, &out.old_to_new_tid));
            }
        }
        let new_crits_start = if set.has_criticalities() {
            let start = out.ioc_criticalities.len() as u32;
            if let Some(cs) = tables.ioc.criticalities_slice(old_sid) {
                out.ioc_criticalities.extend_from_slice(cs);
            }
            start
        } else {
            NO_CRITICALITIES
        };
        let new_sid = IocSetId::new(out.ioc_sets.len() as u32);
        out.ioc_sets.push(IocSetEntry {
            kind: set.kind,
            extensible: set.extensible,
            key_member_offset: set.key_member_offset,
            _pad: 0,
            base_or_keys_start: new_base_or_keys,
            types_start: new_types_start,
            count: set.count,
            criticalities_start: new_crits_start,
        });
        ioc_map.insert(old_sid, new_sid);
        new_sid
    };

    for &old_tid in reachable {
        let mut aper = tables.aper_types[old_tid.index()];
        let mut uper = tables.uper_types[old_tid.index()];
        let mode = emit_modes.get(&old_tid).copied().unwrap_or(EmitMode::Table);
        aper.emit_mode = mode.as_u8();
        uper.emit_mode = mode.as_u8();

        let kind = aper.type_kind().unwrap_or(TypeKind::Null);
        let new_payload_start = match kind {
            TypeKind::Alias | TypeKind::SequenceOf | TypeKind::SetOf => {
                remap_tid(TypeId::new(aper.payload_start), &out.old_to_new_tid).as_u32()
            }
            TypeKind::Sequence | TypeKind::Set | TypeKind::Choice => {
                let start = aper.payload_start as usize;
                let total = usize::from(aper.payload_count) + usize::from(aper.ext_count);
                let new_start = out.members.len() as u32;
                let mut local_group_map: BTreeMap<u16, u16> = BTreeMap::new();
                if let Some(ms) = tables.members.get(start..start + total) {
                    for (offset, &m) in ms.iter().enumerate() {
                        let new_ext_group = if m.ext_group_idx != NO_EXT_GROUP {
                            if let Some(&mapped_g) = local_group_map.get(&m.ext_group_idx) {
                                mapped_g
                            } else if let Some(&g) =
                                tables.ext_groups.get(usize::from(m.ext_group_idx))
                            {
                                let new_g_idx = out.ext_groups.len() as u16;
                                out.ext_groups.push(ExtGroupEntry {
                                    member_start: new_start + offset as u32,
                                    ..g
                                });
                                local_group_map.insert(m.ext_group_idx, new_g_idx);
                                new_g_idx
                            } else {
                                NO_EXT_GROUP
                            }
                        } else {
                            NO_EXT_GROUP
                        };

                        let new_aux = if m.default_or_ioc == NO_DEFAULT_OR_IOC {
                            NO_DEFAULT_OR_IOC
                        } else if MemberFlags::has(m.flags, MemberFlags::OPEN_TYPE) {
                            let new_sid =
                                alloc_ioc(IocSetId::new(m.default_or_ioc), &mut ioc_map, &mut out);
                            if new_sid.is_valid() {
                                new_sid.as_u32()
                            } else {
                                NO_DEFAULT_OR_IOC
                            }
                        } else if MemberFlags::has(m.flags, MemberFlags::CONTAINING) {
                            let new_t =
                                remap_tid(TypeId::new(m.default_or_ioc), &out.old_to_new_tid);
                            if new_t.is_valid() {
                                new_t.as_u32()
                            } else {
                                NO_DEFAULT_OR_IOC
                            }
                        } else {
                            m.default_or_ioc
                        };

                        out.members.push(MemberEntry {
                            type_id: remap_tid(m.type_id, &out.old_to_new_tid),
                            default_or_ioc: new_aux,
                            tag_canonical: m.tag_canonical,
                            flags: m.flags,
                            ext_group_idx: new_ext_group,
                        });
                    }
                }
                new_start
            }
            TypeKind::Enumerated => {
                let start = aper.payload_start as usize;
                let total = usize::from(aper.payload_count) + usize::from(aper.ext_count);
                let new_start = out.enum_values.len() as u32;
                if let Some(evs) = tables.enum_values.get(start..start + total) {
                    out.enum_values.extend_from_slice(evs);
                }
                new_start
            }
            TypeKind::Integer => alloc_wide(aper.payload_start, &mut wide_map, &mut out.wide_ranges),
            TypeKind::OpenType => {
                if aper.payload_start == NO_PAYLOAD {
                    NO_PAYLOAD
                } else {
                    let new_sid =
                        alloc_ioc(IocSetId::new(aper.payload_start), &mut ioc_map, &mut out);
                    if new_sid.is_valid() {
                        new_sid.as_u32()
                    } else {
                        NO_PAYLOAD
                    }
                }
            }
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

        // Emit ONLY the active encoding rule's type descriptor table for strict APER/UPER isolation!
        match rule {
            CodegenRule::Aper => out.aper_types.push(aper),
            CodegenRule::Uper => out.uper_types.push(uper),
        }
    }

    for &r in roots {
        let mapped = remap_tid(r, &out.old_to_new_tid);
        if mapped.is_valid() {
            out.root_types.push(mapped);
        }
    }
    out.old_to_new_ioc = ioc_map;
    out
}
