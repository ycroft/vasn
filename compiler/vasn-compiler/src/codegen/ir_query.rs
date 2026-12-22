//! Target-independent read-only semantic queries over [`vasn_ir::IrTables`].
//!
//! Shared across Phase 1 ([`crate::codegen::model`]), Phase 2 ([`crate::codegen::opt`]),
//! Phase 3 ([`crate::codegen::schedule`]), and all language emitters.

use vasn_ir::{
    AperRegime, ExtGroupFlags, IocDispatchKind, IocSetId, IrTables, MemberFlags,
    NO_DEFAULT_OR_IOC, NO_EXT_GROUP, NO_PAYLOAD, StorageRepr, TypeFlags, TypeId, TypeKind,
    WideRangeId,
};

/// Tightest Rust/C integer scalar selected for an ASN.1 `INTEGER`.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum IntScalar {
    /// Unsigned 8-bit integer (`0..=255`).
    U8,
    /// Unsigned 16-bit integer (`0..=65535`).
    U16,
    /// Unsigned 32-bit integer (`0..=u32::MAX`).
    U32,
    /// Unsigned 64-bit integer (`0..=u64::MAX`).
    U64,
    /// Signed 8-bit integer (`-128..=127`).
    I8,
    /// Signed 16-bit integer (`i16::MIN..=i16::MAX`).
    I16,
    /// Signed 32-bit integer (`i32::MIN..=i32::MAX`).
    I32,
    /// Signed 64-bit integer (`i64::MIN..=i64::MAX`).
    I64,
    /// Signed 128-bit integer (`i128::MIN..=i128::MAX`).
    I128,
}

impl IntScalar {
    /// Returns the Rust primitive type name.
    #[inline]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::U8 => "u8",
            Self::U16 => "u16",
            Self::U32 => "u32",
            Self::U64 => "u64",
            Self::I8 => "i8",
            Self::I16 => "i16",
            Self::I32 => "i32",
            Self::I64 => "i64",
            Self::I128 => "i128",
        }
    }

    /// Returns `true` if this is a signed integer type.
    #[inline]
    pub const fn is_signed(self) -> bool {
        matches!(
            self,
            Self::I8 | Self::I16 | Self::I32 | Self::I64 | Self::I128
        )
    }
}

/// Returns the tightest Rust unsigned scalar for an inline fixed `BIT STRING (SIZE(k))` (`k <= 128`).
#[inline]
pub const fn bit_string_scalar(bit_len: u32) -> &'static str {
    if bit_len <= 8 {
        "u8"
    } else if bit_len <= 16 {
        "u16"
    } else if bit_len <= 32 {
        "u32"
    } else if bit_len <= 64 {
        "u64"
    } else {
        "u128"
    }
}

/// Returns the compact discriminant width (`8`, `16`, or `32` bits) for a non-extensible
/// `ENUMERATED` with `root_cnt` variants.
#[inline]
pub const fn non_ext_enum_repr_bits(root_cnt: usize) -> u8 {
    if root_cnt <= 256 {
        8
    } else if root_cnt < 65_536 {
        16
    } else {
        32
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

/// Returns inclusive `(lb, ub)` for a constrained `INTEGER` descriptor, if both bounds are finite.
pub fn int_constrained_bounds(tables: &IrTables<'_>, tid: TypeId) -> Option<(i128, i128)> {
    let concrete = resolve_alias(tables, tid);
    let desc = tables.aper_type(concrete)?;
    if desc.type_kind() != Some(TypeKind::Integer) {
        return None;
    }
    match desc.regime()? {
        AperRegime::ZeroBits => {
            if desc.payload_start != NO_PAYLOAD {
                let wr = tables.wide_range(WideRangeId::new(desc.payload_start))?;
                Some((wr.lb, wr.ub))
            } else {
                let lb = desc.lb_or_aux as i128;
                Some((lb, lb))
            }
        }
        AperRegime::ConstrainedBitField
        | AperRegime::OneOctetAligned
        | AperRegime::TwoOctetAligned
        | AperRegime::IndefiniteAligned => {
            if desc.payload_start != NO_PAYLOAD {
                let wr = tables.wide_range(WideRangeId::new(desc.payload_start))?;
                Some((wr.lb, wr.ub))
            } else if desc.range_or_ub > 0 && desc.range_or_ub != u32::MAX {
                let lb = desc.lb_or_aux as i128;
                let ub = lb + (desc.range_or_ub as i128) - 1;
                Some((lb, ub))
            } else {
                None
            }
        }
        _ => None,
    }
}

/// Selects the tightest Rust/C scalar (`u8`..`u64`, `i8`..`i128`) for an ASN.1 `INTEGER`.
pub fn int_scalar_for(tables: &IrTables<'_>, tid: TypeId) -> IntScalar {
    let concrete = resolve_alias(tables, tid);
    let Some(desc) = tables.aper_type(concrete) else {
        return IntScalar::I64;
    };
    if desc.is_extensible() {
        // Extension values are unconstrained signed 2's-complement (X.691 §13.1).
        if desc.payload_start != NO_PAYLOAD {
            if let Some(wr) = tables.wide_range(WideRangeId::new(desc.payload_start)) {
                if wr.lb < i64::MIN as i128 || wr.ub > i64::MAX as i128 {
                    return IntScalar::I128;
                }
            }
        }
        return IntScalar::I64;
    }

    match desc.regime() {
        Some(
            AperRegime::ZeroBits
            | AperRegime::ConstrainedBitField
            | AperRegime::OneOctetAligned
            | AperRegime::TwoOctetAligned
            | AperRegime::IndefiniteAligned,
        ) => {
            if let Some((lb, ub)) = int_constrained_bounds(tables, concrete) {
                if lb >= 0 {
                    if ub <= u8::MAX as i128 {
                        IntScalar::U8
                    } else if ub <= u16::MAX as i128 {
                        IntScalar::U16
                    } else if ub <= u32::MAX as i128 {
                        IntScalar::U32
                    } else if ub <= u64::MAX as i128 {
                        IntScalar::U64
                    } else {
                        IntScalar::I128
                    }
                } else if lb >= i8::MIN as i128 && ub <= i8::MAX as i128 {
                    IntScalar::I8
                } else if lb >= i16::MIN as i128 && ub <= i16::MAX as i128 {
                    IntScalar::I16
                } else if lb >= i32::MIN as i128 && ub <= i32::MAX as i128 {
                    IntScalar::I32
                } else if lb >= i64::MIN as i128 && ub <= i64::MAX as i128 {
                    IntScalar::I64
                } else {
                    IntScalar::I128
                }
            } else {
                IntScalar::I64
            }
        }
        Some(AperRegime::SemiConstrained) => {
            if desc.payload_start != NO_PAYLOAD {
                IntScalar::I128
            } else {
                IntScalar::I64
            }
        }
        Some(AperRegime::NormallySmall) => IntScalar::U64,
        _ => IntScalar::I64,
    }
}

/// Extracts `(lb, ub, extensible)` size bounds from a descriptor.
pub fn size_bounds_of(tables: &IrTables<'_>, tid: TypeId) -> (u32, Option<u32>, bool) {
    let concrete = resolve_alias(tables, tid);
    let Some(desc) = tables.aper_type(concrete) else {
        return (0, None, false);
    };
    let has_size = TypeFlags::has(desc.flags, TypeFlags::HAS_SIZE_CONSTRAINT);
    let ext = desc.is_extensible();
    if !has_size {
        return (0, None, ext);
    }
    let lb = u32::try_from(desc.lb_or_aux).unwrap_or(0);
    let ub = if desc.range_or_ub == u32::MAX {
        None
    } else {
        Some(desc.range_or_ub)
    };
    (lb, ub, ext)
}

/// Returns `Some(bits)` if `tid` (`BitString`) uses an inline scalar `u8..u128` (`AGENTS.md §4.1`).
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

/// Returns `true` if `tid` emits a nominal `pub struct` or `pub enum` definition.
pub fn is_nominal_type(tables: &IrTables<'_>, tid: TypeId) -> bool {
    let Some(desc) = tables.aper_type(tid) else {
        return false;
    };
    match desc.type_kind() {
        Some(TypeKind::Sequence | TypeKind::Set | TypeKind::Choice | TypeKind::Enumerated) => true,
        Some(TypeKind::OpenType) => open_type_ioc_set(tables, tid).is_some(),
        _ => false,
    }
}

/// Partitioned extension addition item in a `SEQUENCE`/`SET` (`X.691 §19.6–§19.9`).
#[derive(Clone, Debug)]
pub enum SeqExtItem {
    /// Standalone extension addition component (1 bitmap bit, 1 Open Type).
    Standalone {
        /// Member offset inside the enclosing `SEQUENCE`/`SET`.
        member_offset: usize,
    },
    /// `ExtensionAdditionGroup` `[[ ... ]]` (1 bitmap bit, 1 Open Type wrapping an inner SEQUENCE).
    Group {
        /// Member offsets of all components belonging to this group.
        member_offsets: Vec<usize>,
        /// Number of `OPTIONAL`/`DEFAULT` members inside this group (inner preamble bit width).
        preamble_bits: u16,
        /// `true` if every member in this group is `OPTIONAL`/`DEFAULT` (X.691 §19.9 all-absent rule).
        all_optional: bool,
    },
}

/// Partitions `members[root_count .. root_count + ext_count]` of a `SEQUENCE`/`SET` into
/// standalone extension items and `[[ ... ]]` extension addition groups.
pub fn partition_seq_extensions(tables: &IrTables<'_>, seq_tid: TypeId) -> Vec<SeqExtItem> {
    let Some(desc) = tables.aper_type(seq_tid) else {
        return Vec::new();
    };
    let start = desc.payload_start as usize;
    let root_cnt = usize::from(desc.payload_count);
    let ext_cnt = usize::from(desc.ext_count);
    if ext_cnt == 0 {
        return Vec::new();
    }
    let mut items = Vec::new();
    let mut i = 0usize;
    while i < ext_cnt {
        let member_offset = root_cnt + i;
        let m = tables.members[start + member_offset];
        if m.ext_group_idx != NO_EXT_GROUP {
            let g_idx = m.ext_group_idx;
            let mut offsets = vec![member_offset];
            i += 1;
            while i < ext_cnt && tables.members[start + root_cnt + i].ext_group_idx == g_idx {
                offsets.push(root_cnt + i);
                i += 1;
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
            items.push(SeqExtItem::Group {
                member_offsets: offsets,
                preamble_bits,
                all_optional,
            });
        } else {
            items.push(SeqExtItem::Standalone { member_offset });
            i += 1;
        }
    }
    items
}
