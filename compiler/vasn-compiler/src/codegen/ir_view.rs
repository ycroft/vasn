//! Rule-scoped read-only IR query view ([`RuleIrView`]).
//!
//! Wraps `&IrTables` with a fixed [`CodegenRule`] (`Aper` or `Uper`) so Phases 2–4:
//! - Always query the active rule's descriptor table (`aper_types` vs `uper_types`) without ever
//!   reading `aper_type` on UPER paths;
//! - Only access leaf wire-encoding metadata, wide integer bounds, custom alphabets, IOC tables,
//!   and debug reflection names — raw composite `members` / `ext_groups` slices are intentionally
//!   NOT exposed, forcing downstream phases to read structure strictly through Phase 1 [`crate::codegen::model::DataModel`].

use vasn_ir::{
    AlphabetEntry, AlphabetId, AperRegime, AperTypeDesc, EnumValueEntry, IocDispatchKind,
    IocSetEntry, IocSetId, IrTables, MemberId, NO_PAYLOAD, StorageRepr, TypeFlags, TypeId,
    TypeKind, UperRegime, UperTypeDesc, WideRangeEntry, WideRangeId,
};

use crate::codegen::profile::CodegenRule;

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
}

/// Strongly typed IOC key scalar kind supported by runtime `IocTableLayout`.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum TableIocKeyKind {
    /// `u8` key.
    U8,
    /// `u16` key.
    U16,
    /// `u32` key (also used for canonical non-extensible `ENUMERATED`).
    U32,
    /// `u64` key.
    U64,
    /// `i8` key.
    I8,
    /// `i16` key.
    I16,
    /// `i32` key.
    I32,
    /// `i64` key.
    I64,
}

impl TableIocKeyKind {
    /// Returns the Rust runtime enum path (`IocKeyKind::*`).
    #[inline]
    pub const fn as_rust_expr(self) -> &'static str {
        match self {
            Self::U8 => "IocKeyKind::U8",
            Self::U16 => "IocKeyKind::U16",
            Self::U32 => "IocKeyKind::U32",
            Self::U64 => "IocKeyKind::U64",
            Self::I8 => "IocKeyKind::I8",
            Self::I16 => "IocKeyKind::I16",
            Self::I32 => "IocKeyKind::I32",
            Self::I64 => "IocKeyKind::I64",
        }
    }
}

/// Target-independent storage kind for a Table-mode `BitWindowSlot`.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum TableBitWindowSlotKind {
    /// 1-byte Rust `bool` field.
    Bool,
    /// 1-byte Rust `u8` (or `#[repr(u8)]` non-extensible enum) field.
    U8,
    /// 2-byte Rust `u16` (or `#[repr(u16)]` non-extensible enum) field.
    U16,
    /// 4-byte Rust `u32` field.
    U32,
    /// 8-byte Rust `u64` field.
    U64,
    /// 1-byte Rust `i8` field.
    I8,
    /// 2-byte Rust `i16` field.
    I16,
    /// 4-byte Rust `i32` field.
    I32,
    /// 8-byte Rust `i64` field.
    I64,
}

impl TableBitWindowSlotKind {
    /// Returns the Rust runtime enum path (`BitWindowSlotKind::*`).
    #[inline]
    pub const fn as_rust_expr(self) -> &'static str {
        match self {
            Self::Bool => "BitWindowSlotKind::Bool",
            Self::U8 => "BitWindowSlotKind::U8",
            Self::U16 => "BitWindowSlotKind::U16",
            Self::U32 => "BitWindowSlotKind::U32",
            Self::U64 => "BitWindowSlotKind::U64",
            Self::I8 => "BitWindowSlotKind::I8",
            Self::I16 => "BitWindowSlotKind::I16",
            Self::I32 => "BitWindowSlotKind::I32",
            Self::I64 => "BitWindowSlotKind::I64",
        }
    }
}

/// Metadata for one mandatory unaligned scalar slot inside a Table-mode `BitWindowRun`.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub struct TableBitWindowSlotSpec {
    /// Inclusive lower bound added to the extracted unsigned offset (`0` for `BOOLEAN`/`ENUMERATED`/`BIT STRING`).
    pub lb: i32,
    /// Maximum legal raw unsigned offset (`range - 1`, or `0` when unchecked).
    pub max_raw: u32,
    /// Exact wire bit width (`0..=64`).
    pub bit_width: u8,
    /// Target Rust scalar storage kind.
    pub slot_kind: TableBitWindowSlotKind,
    /// `true` when non-power-of-two range validation (`raw <= max_raw`) is required.
    pub check_range: bool,
    /// `true` when the slot represents a non-extensible `ENUMERATED` discriminant (range failure
    /// reports `CodecError::InvalidEnumIndex` instead of `CodecError::InvalidConstraint`).
    pub is_enum: bool,
}

impl TableBitWindowSlotSpec {
    /// Returns the Rust runtime flags expression (`BitWindowSlotFlags::*`).
    #[inline]
    pub const fn flags_rust_expr(self) -> &'static str {
        match (self.check_range, self.is_enum) {
            (true, true) => "BitWindowSlotFlags::CHECK_RANGE | BitWindowSlotFlags::IS_ENUM",
            (true, false) => "BitWindowSlotFlags::CHECK_RANGE",
            (false, true) => "BitWindowSlotFlags::IS_ENUM",
            (false, false) => "BitWindowSlotFlags::NONE",
        }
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

/// Returns the Rust type alias (`SmallBitString8/16/32/64`) for a width bucket (`8 | 16 | 32 | 64`).
#[inline]
pub const fn small_bit_string_type_name(width_bucket: u8) -> &'static str {
    match width_bucket {
        8 => "SmallBitString8",
        16 => "SmallBitString16",
        32 => "SmallBitString32",
        _ => "SmallBitString64",
    }
}

/// Returns the Rust optional type alias (`OptSmallBitString8/16/32/64`) for a width bucket.
#[inline]
pub const fn opt_small_bit_string_type_name(width_bucket: u8) -> &'static str {
    match width_bucket {
        8 => "OptSmallBitString8",
        16 => "OptSmallBitString16",
        32 => "OptSmallBitString32",
        _ => "OptSmallBitString64",
    }
}

/// Returns the underlying unsigned storage scalar (`"u8"`..`"u64"`) for a width bucket.
#[inline]
pub const fn small_bit_string_storage_scalar(width_bucket: u8) -> &'static str {
    match width_bucket {
        8 => "u8",
        16 => "u16",
        32 => "u32",
        _ => "u64",
    }
}

/// Returns `(size, align)` of `SmallBitString<T>` / `OptSmallBitString<T>` for a width bucket.
#[inline]
pub const fn small_bit_string_size_align(width_bucket: u8) -> (usize, usize) {
    match width_bucket {
        8 => (2, 1),
        16 => (4, 2),
        32 => (8, 4),
        _ => (16, 8),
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

/// Rule-agnostic common descriptor header projected from either `AperTypeDesc` or `UperTypeDesc`.
#[derive(Copy, Clone, Debug)]
struct CommonDesc {
    lb_or_aux: i64,
    payload_start: u32,
    range_or_ub: u32,
    static_cap: u16,
    payload_count: u16,
    ext_count: u16,
    kind: Option<TypeKind>,
    flags: u8,
    storage: Option<StorageRepr>,
    preamble_bits: u8,
}

impl CommonDesc {
    #[inline]
    const fn from_aper(d: &AperTypeDesc) -> Self {
        Self {
            lb_or_aux: d.lb_or_aux,
            payload_start: d.payload_start,
            range_or_ub: d.range_or_ub,
            static_cap: d.static_cap,
            payload_count: d.payload_count,
            ext_count: d.ext_count,
            kind: d.type_kind(),
            flags: d.flags,
            storage: d.storage(),
            preamble_bits: d.preamble_bits,
        }
    }

    #[inline]
    const fn from_uper(d: &UperTypeDesc) -> Self {
        Self {
            lb_or_aux: d.lb_or_aux,
            payload_start: d.payload_start,
            range_or_ub: d.range_or_ub,
            static_cap: d.static_cap,
            payload_count: d.payload_count,
            ext_count: d.ext_count,
            kind: d.type_kind(),
            flags: d.flags,
            storage: d.storage(),
            preamble_bits: d.preamble_bits,
        }
    }

    #[inline]
    const fn is_extensible(self) -> bool {
        TypeFlags::has(self.flags, TypeFlags::EXTENSIBLE)
    }
}

/// Rule-scoped read-only IR view over [`vasn_ir::IrTables`].
///
/// Guarantees that UPER compilation reads strictly `uper_types` / `UperRegime` and APER reads
/// strictly `aper_types` / `AperRegime`, while sealing away raw composite `members` slices from
/// Phases 2–4.
#[derive(Copy, Clone, Debug)]
pub struct RuleIrView<'a> {
    tables: &'a IrTables<'a>,
    rule: CodegenRule,
}

impl<'a> RuleIrView<'a> {
    /// Creates a read-only [`RuleIrView`] bound to `rule`.
    #[inline]
    pub const fn new(tables: &'a IrTables<'a>, rule: CodegenRule) -> Self {
        Self { tables, rule }
    }

    /// Returns the bound encoding rule (`Aper` or `Uper`).
    #[inline]
    pub const fn rule(&self) -> CodegenRule {
        self.rule
    }

    /// Returns the total number of type descriptors in the active rule's table.
    #[inline]
    pub fn type_count(&self) -> usize {
        match self.rule {
            CodegenRule::Aper => self.tables.aper_types.len(),
            CodegenRule::Uper => self.tables.uper_types.len(),
        }
    }

    #[inline]
    fn common_desc(&self, tid: TypeId) -> Option<CommonDesc> {
        match self.rule {
            CodegenRule::Aper => self.tables.aper_type(tid).map(CommonDesc::from_aper),
            CodegenRule::Uper => self.tables.uper_type(tid).map(CommonDesc::from_uper),
        }
    }

    /// Resolves any `TypeKind::Alias` chain (bounded to 16 hops) to the concrete target [`TypeId`].
    pub fn resolve_alias(&self, mut tid: TypeId) -> TypeId {
        for _ in 0..16 {
            let Some(desc) = self.common_desc(tid) else {
                break;
            };
            if desc.kind == Some(TypeKind::Alias) {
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

    /// Returns the [`TypeKind`] for `tid` (without following aliases).
    #[inline]
    pub fn type_kind(&self, tid: TypeId) -> Option<TypeKind> {
        self.common_desc(tid)?.kind
    }

    /// Returns `true` if `tid` has `TypeFlags::EXTENSIBLE`.
    #[inline]
    pub fn is_extensible(&self, tid: TypeId) -> bool {
        self.common_desc(tid).is_some_and(CommonDesc::is_extensible)
    }

    /// Returns `true` if APER alignment flags (`ALIGN_BEFORE | ALIGN_PAYLOAD`) are set on `tid`.
    #[inline]
    pub fn has_aper_align_flags(&self, tid: TypeId) -> bool {
        match self.rule {
            CodegenRule::Aper => self.tables.aper_type(tid).is_some_and(|d| {
                TypeFlags::has(d.flags, TypeFlags::ALIGN_BEFORE)
                    || TypeFlags::has(d.flags, TypeFlags::ALIGN_PAYLOAD)
            }),
            CodegenRule::Uper => false,
        }
    }

    /// Returns `(lb_or_aux, range_or_ub, payload_count)` for `tid` (for scalar/enum bit-window emission).
    #[inline]
    pub fn scalar_meta(&self, tid: TypeId) -> Option<(TypeKind, i64, u32, u16)> {
        let d = self.common_desc(tid)?;
        Some((d.kind?, d.lb_or_aux, d.range_or_ub, d.payload_count))
    }

    /// Returns the `StorageRepr` and `static_cap` for `tid`.
    #[inline]
    pub fn storage_info(&self, tid: TypeId) -> Option<(StorageRepr, u16)> {
        let d = self.common_desc(tid)?;
        Some((d.storage?, d.static_cap))
    }

    /// Returns `preamble_bits` hint stored on `tid`.
    #[inline]
    pub fn preamble_bits_hint(&self, tid: TypeId) -> u8 {
        self.common_desc(tid).map_or(0, |d| d.preamble_bits)
    }

    /// Returns `(payload_start, payload_count, ext_count)` for `tid`.
    #[inline]
    pub(crate) fn payload_header(&self, tid: TypeId) -> Option<(u32, u16, u16)> {
        let d = self.common_desc(tid)?;
        Some((d.payload_start, d.payload_count, d.ext_count))
    }

    /// Returns inclusive `(lb, ub)` for a constrained `INTEGER` descriptor, if both bounds are finite.
    pub fn int_constrained_bounds(&self, tid: TypeId) -> Option<(i128, i128)> {
        let concrete = self.resolve_alias(tid);
        match self.rule {
            CodegenRule::Aper => {
                let desc = self.tables.aper_type(concrete)?;
                if desc.type_kind() != Some(TypeKind::Integer) {
                    return None;
                }
                match desc.regime()? {
                    AperRegime::ZeroBits => {
                        if desc.payload_start != NO_PAYLOAD {
                            let wr = self.tables.wide_range(WideRangeId::new(desc.payload_start))?;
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
                            let wr = self.tables.wide_range(WideRangeId::new(desc.payload_start))?;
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
            CodegenRule::Uper => {
                let desc = self.tables.uper_type(concrete)?;
                if desc.type_kind() != Some(TypeKind::Integer) {
                    return None;
                }
                match desc.regime()? {
                    UperRegime::ZeroBits => {
                        if desc.payload_start != NO_PAYLOAD {
                            let wr = self.tables.wide_range(WideRangeId::new(desc.payload_start))?;
                            Some((wr.lb, wr.ub))
                        } else {
                            let lb = desc.lb_or_aux as i128;
                            Some((lb, lb))
                        }
                    }
                    UperRegime::ConstrainedBitField => {
                        if desc.payload_start != NO_PAYLOAD {
                            let wr = self.tables.wide_range(WideRangeId::new(desc.payload_start))?;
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
        }
    }

    /// Selects the tightest Rust/C scalar (`u8`..`u64`, `i8`..`i128`) for an ASN.1 `INTEGER`.
    pub fn int_scalar_for(&self, tid: TypeId) -> IntScalar {
        let concrete = self.resolve_alias(tid);
        let Some(desc) = self.common_desc(concrete) else {
            return IntScalar::I64;
        };
        // Extension values are unconstrained signed 2's-complement (X.691 §13.1).
        if desc.is_extensible() {
            if desc.payload_start != NO_PAYLOAD {
                if let Some(wr) = self.tables.wide_range(WideRangeId::new(desc.payload_start)) {
                    if wr.lb < i64::MIN as i128 || wr.ub > i64::MAX as i128 {
                        return IntScalar::I128;
                    }
                }
            }
            return IntScalar::I64;
        }

        let is_constrained = match self.rule {
            CodegenRule::Aper => matches!(
                self.tables.aper_type(concrete).and_then(|d| d.regime()),
                Some(
                    AperRegime::ZeroBits
                        | AperRegime::ConstrainedBitField
                        | AperRegime::OneOctetAligned
                        | AperRegime::TwoOctetAligned
                        | AperRegime::IndefiniteAligned
                )
            ),
            CodegenRule::Uper => matches!(
                self.tables.uper_type(concrete).and_then(|d| d.regime()),
                Some(UperRegime::ZeroBits | UperRegime::ConstrainedBitField)
            ),
        };
        if is_constrained {
            if let Some((lb, ub)) = self.int_constrained_bounds(concrete) {
                return if lb >= 0 {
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
                };
            }
            return IntScalar::I64;
        }

        let is_semi = match self.rule {
            CodegenRule::Aper => {
                self.tables.aper_type(concrete).and_then(|d| d.regime())
                    == Some(AperRegime::SemiConstrained)
            }
            CodegenRule::Uper => {
                self.tables.uper_type(concrete).and_then(|d| d.regime())
                    == Some(UperRegime::SemiConstrained)
            }
        };
        if is_semi {
            return if desc.payload_start != NO_PAYLOAD {
                IntScalar::I128
            } else {
                IntScalar::I64
            };
        }

        let is_nsnnwn = match self.rule {
            CodegenRule::Aper => {
                self.tables.aper_type(concrete).and_then(|d| d.regime())
                    == Some(AperRegime::NormallySmall)
            }
            CodegenRule::Uper => {
                self.tables.uper_type(concrete).and_then(|d| d.regime())
                    == Some(UperRegime::NormallySmall)
            }
        };
        if is_nsnnwn {
            return IntScalar::U64;
        }
        IntScalar::I64
    }

    /// Extracts `(lb, ub, extensible)` size bounds from a descriptor.
    pub fn size_bounds(&self, tid: TypeId) -> (u32, Option<u32>, bool) {
        let concrete = self.resolve_alias(tid);
        let Some(desc) = self.common_desc(concrete) else {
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
    pub fn inline_bit_string(&self, tid: TypeId) -> Option<u32> {
        let concrete = self.resolve_alias(tid);
        let desc = self.common_desc(concrete)?;
        if desc.kind != Some(TypeKind::BitString) {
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
        if lb == ub && lb <= 128 && desc.storage == Some(StorageRepr::InlineScalar) {
            Some(lb)
        } else {
            None
        }
    }

    /// Returns `Some((lb, ub, width_bucket))` (`width_bucket` in `{8, 16, 32, 64}`) if `tid` is a
    /// non-extensible variable-length `BIT STRING (SIZE(lb..ub))` with `lb < ub && ub <= 64`,
    /// stored inline in `SmallBitString{8,16,32,64}` / `OptSmallBitString{8,16,32,64}`.
    pub fn inline_small_bit_string(&self, tid: TypeId) -> Option<(u8, u8, u8)> {
        let concrete = self.resolve_alias(tid);
        let desc = self.common_desc(concrete)?;
        if desc.kind != Some(TypeKind::BitString) {
            return None;
        }
        if desc.is_extensible()
            || desc.payload_start != NO_PAYLOAD
            || !TypeFlags::has(desc.flags, TypeFlags::HAS_SIZE_CONSTRAINT)
        {
            return None;
        }
        let lb = u8::try_from(desc.lb_or_aux).ok()?;
        let ub = u8::try_from(desc.range_or_ub).ok()?;
        if lb < ub && ub <= 64 {
            let bucket = if ub <= 8 {
                8
            } else if ub <= 16 {
                16
            } else if ub <= 32 {
                32
            } else {
                64
            };
            Some((lb, ub, bucket))
        } else {
            None
        }
    }

    /// Returns `Some(n)` if `tid` (`OctetString`) uses an inline byte array `[u8; n]` (`AGENTS.md §4.1`).
    pub fn inline_octet_string(&self, tid: TypeId) -> Option<usize> {
        let concrete = self.resolve_alias(tid);
        let desc = self.common_desc(concrete)?;
        if desc.kind != Some(TypeKind::OctetString) {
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
        if lb == ub && lb <= 16 && desc.storage == Some(StorageRepr::InlineBytes) {
            Some(lb as usize)
        } else {
            None
        }
    }

    /// Returns the custom `AlphabetId` for a known-multiplier character string (resolving aliases).
    #[inline]
    pub fn custom_alphabet_id(&self, tid: TypeId) -> Option<AlphabetId> {
        let concrete = self.resolve_alias(tid);
        self.direct_custom_alphabet_id(concrete)
    }

    /// Returns the custom `AlphabetId` directly stored on `tid` without following aliases.
    #[inline]
    pub fn direct_custom_alphabet_id(&self, tid: TypeId) -> Option<AlphabetId> {
        let desc = self.common_desc(tid)?;
        if desc.kind.is_some_and(TypeKind::is_known_multiplier_string)
            && desc.payload_start != NO_PAYLOAD
        {
            Some(AlphabetId::new(desc.payload_start))
        } else {
            None
        }
    }

    /// Returns the [`WideRangeEntry`] for `id`.
    #[inline]
    pub fn wide_range(&self, id: WideRangeId) -> Option<&'a WideRangeEntry> {
        self.tables.wide_range(id)
    }

    /// Returns the [`AlphabetEntry`] for `id`.
    #[inline]
    pub fn alphabet(&self, id: AlphabetId) -> Option<&'a AlphabetEntry> {
        self.tables.alphabet(id)
    }

    /// Returns the sorted canonical codepoint slice for `id`.
    #[inline]
    pub fn alphabet_chars(&self, id: AlphabetId) -> Option<&'a [u32]> {
        self.tables.alphabet_chars_slice(id)
    }

    /// Returns the root `EnumValueEntry` slice for an `ENUMERATED` type.
    #[inline]
    fn enum_root_values(&self, tid: TypeId) -> Option<&'a [EnumValueEntry]> {
        let d = self.common_desc(tid)?;
        if d.kind != Some(TypeKind::Enumerated) {
            return None;
        }
        self.tables.enum_slice(d.payload_start, d.payload_count)
    }

    /// Returns all `EnumValueEntry` values (root + known extensions) for an `ENUMERATED` type.
    #[inline]
    pub fn enum_all_values(&self, tid: TypeId) -> Option<&'a [EnumValueEntry]> {
        let d = self.common_desc(tid)?;
        if d.kind != Some(TypeKind::Enumerated) {
            return None;
        }
        self.tables
            .enum_slice(d.payload_start, d.payload_count.saturating_add(d.ext_count))
    }

    /// Returns all `(key, target_tid)` entries in an [`IocSetId`], sorted deterministically by key.
    pub fn ioc_entries(&self, sid: IocSetId) -> Vec<(i64, TypeId)> {
        let Some(set) = self.tables.ioc.set(sid) else {
            return Vec::new();
        };
        let Some(kind) = set.dispatch_kind() else {
            return Vec::new();
        };
        let types = self.tables.ioc.types_slice(sid).unwrap_or(&[]);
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
                let keys = self.tables.ioc.keys_u16_slice(sid).unwrap_or(&[]);
                for (&k, &tid) in keys.iter().zip(types.iter()) {
                    if tid.is_valid() {
                        out.push((k as i64, tid));
                    }
                }
            }
            IocDispatchKind::SortedI64 => {
                let keys = self.tables.ioc.keys_i64_slice(sid).unwrap_or(&[]);
                for (&k, &tid) in keys.iter().zip(types.iter()) {
                    if tid.is_valid() {
                        out.push((k, tid));
                    }
                }
            }
        }
        out
    }

    /// Returns the [`IocSetEntry`] for `sid`.
    #[inline]
    pub fn ioc_set(&self, sid: IocSetId) -> Option<&'a IocSetEntry> {
        self.tables.ioc.set(sid)
    }

    /// Returns `Some(IocSetId)` if `tid` is an `OpenType` bound to a non-empty IOC set.
    pub fn open_type_ioc_set(&self, tid: TypeId) -> Option<IocSetId> {
        let concrete = self.resolve_alias(tid);
        let desc = self.common_desc(concrete)?;
        if desc.kind != Some(TypeKind::OpenType) || desc.payload_start == NO_PAYLOAD {
            return None;
        }
        let sid = IocSetId::new(desc.payload_start);
        if self.ioc_entries(sid).is_empty() {
            None
        } else {
            Some(sid)
        }
    }

    /// Returns the [`TableIocKeyKind`] if `key_tid` is a mandatory scalar key supported by
    /// `table::IocTableLayout`.
    pub fn table_ioc_key_kind(&self, key_tid: TypeId) -> Option<TableIocKeyKind> {
        let concrete = self.resolve_alias(key_tid);
        let desc = self.common_desc(concrete)?;
        match desc.kind? {
            TypeKind::Integer => match self.int_scalar_for(concrete) {
                IntScalar::U8 => Some(TableIocKeyKind::U8),
                IntScalar::U16 => Some(TableIocKeyKind::U16),
                IntScalar::U32 => Some(TableIocKeyKind::U32),
                IntScalar::U64 => Some(TableIocKeyKind::U64),
                IntScalar::I8 => Some(TableIocKeyKind::I8),
                IntScalar::I16 => Some(TableIocKeyKind::I16),
                IntScalar::I32 => Some(TableIocKeyKind::I32),
                IntScalar::I64 => Some(TableIocKeyKind::I64),
                IntScalar::I128 => None,
            },
            TypeKind::Enumerated => {
                if desc.is_extensible() {
                    return None;
                }
                let vals = self.enum_root_values(concrete)?;
                if vals.iter().enumerate().all(|(i, ev)| ev.value == i as i64) {
                    Some(TableIocKeyKind::U32)
                } else {
                    None
                }
            }
            _ => None,
        }
    }

    /// Returns `Some(opt_count + 1)` if `SEQUENCE` `ext_bit + preamble` (`1..=63` optional bits)
    /// can be fused into a single `read_bits`/`write_bits` call (symmetric across APER and UPER).
    #[inline]
    pub const fn seq_header_fusion_bits(&self, extensible: bool, opt_count: usize) -> Option<u32> {
        if !extensible || opt_count == 0 || opt_count > 63 {
            return None;
        }
        Some((opt_count + 1) as u32)
    }

    /// Returns `Some(idx_bits + 1)` if an extensible `CHOICE` root encode can fuse
    /// `ext_bit(0) + root_idx` into a single `writer.write_bits(offset, total_bits)`.
    #[inline]
    pub const fn choice_header_fusion_bits(
        &self,
        extensible: bool,
        root_cnt: usize,
    ) -> Option<u32> {
        if !extensible || root_cnt < 2 {
            return None;
        }
        let idx_bits = 64 - ((root_cnt as u64) - 1).leading_zeros();
        match self.rule {
            CodegenRule::Aper => {
                // APER constrained whole number in `0..root_cnt` is an unaligned bit-field
                // iff `root_cnt <= 255` (X.691 §11.5.7.1); `root_cnt == 256` triggers octet
                // alignment before the index byte and cannot fuse with the extension bit.
                if root_cnt <= 255 {
                    Some(idx_bits + 1)
                } else {
                    None
                }
            }
            CodegenRule::Uper => {
                // UPER constrained whole number is always an unaligned `idx_bits` bit-field
                // (X.691 §11.5.6); fuses whenever `ext_bit + idx_bits <= 64`.
                if idx_bits < 64 {
                    Some(idx_bits + 1)
                } else {
                    None
                }
            }
        }
    }

    /// Returns `true` if `self.rule` supports `BatchBool`, `BatchConstrainedInt`, and `BatchStruct`
    /// SIMD list optimizations.
    #[inline]
    pub const fn supports_simd_seq_of(&self) -> bool {
        matches!(self.rule, CodegenRule::Uper)
    }

    /// Maximum unaligned bit-field widths `(int_bits, enum_bits, bit_string_bits)` for this rule.
    #[inline]
    const fn max_unaligned_widths(&self) -> (u8, u8, u32) {
        match self.rule {
            CodegenRule::Aper => (8, 8, 16),
            CodegenRule::Uper => (64, 32, 64),
        }
    }

    fn unaligned_fixed_meta(&self, concrete: TypeId) -> Option<(TypeKind, bool, u8, u32, u16)> {
        match self.rule {
            CodegenRule::Aper => {
                let d = self.tables.aper_type(concrete)?;
                if d.is_extensible()
                    || TypeFlags::has(d.flags, TypeFlags::ALIGN_BEFORE)
                    || TypeFlags::has(d.flags, TypeFlags::ALIGN_PAYLOAD)
                {
                    return None;
                }
                Some((
                    d.type_kind()?,
                    d.regime() == Some(AperRegime::ConstrainedBitField),
                    d.bit_width,
                    d.payload_start,
                    d.payload_count,
                ))
            }
            CodegenRule::Uper => {
                let d = self.tables.uper_type(concrete)?;
                if d.is_extensible() {
                    return None;
                }
                Some((
                    d.type_kind()?,
                    d.regime() == Some(UperRegime::ConstrainedBitField),
                    d.bit_width,
                    d.payload_start,
                    d.payload_count,
                ))
            }
        }
    }

    /// Checks whether a mandatory root field type is an unaligned fixed-width scalar (`1..=64` bits)
    /// eligible for `FixedBitWindow` fusion.
    pub fn fixed_scalar_bit_width(&self, field_tid: TypeId) -> Option<(TypeId, u32)> {
        let concrete = self.resolve_alias(field_tid);
        let (kind, is_cbf, bw, payload_start, payload_count) =
            self.unaligned_fixed_meta(concrete)?;
        let (max_int, max_enum, max_bs) = self.max_unaligned_widths();
        let w = match kind {
            TypeKind::Boolean => 1,
            TypeKind::Integer
                if is_cbf && (1..=max_int).contains(&bw) && payload_start == NO_PAYLOAD =>
            {
                u32::from(bw)
            }
            TypeKind::Enumerated
                if is_cbf && (1..=max_enum).contains(&bw) && payload_count >= 2 =>
            {
                u32::from(bw)
            }
            TypeKind::BitString => {
                let bits = self.inline_bit_string(concrete)?;
                if (1..=max_bs).contains(&bits) {
                    bits
                } else {
                    return None;
                }
            }
            _ => return None,
        };
        Some((concrete, w))
    }

    /// Checks whether a mandatory, non-indirect field qualifies as a Table-mode `BitWindowSlot`.
    pub fn table_bit_window_slot(&self, field_tid: TypeId) -> Option<TableBitWindowSlotSpec> {
        let concrete = self.resolve_alias(field_tid);
        let (kind, is_cbf, bw, payload_start, payload_count) =
            self.unaligned_fixed_meta(concrete)?;
        let (max_int, max_enum, max_bs) = self.max_unaligned_widths();

        match kind {
            TypeKind::Boolean => Some(TableBitWindowSlotSpec {
                lb: 0,
                max_raw: 1,
                bit_width: 1,
                slot_kind: TableBitWindowSlotKind::Bool,
                check_range: false,
                is_enum: false,
            }),
            TypeKind::Integer
                if is_cbf && (1..=max_int).contains(&bw) && payload_start == NO_PAYLOAD =>
            {
                let (lb128, ub128) = self.int_constrained_bounds(concrete)?;
                let lb = i32::try_from(lb128).ok()?;
                let range = ub128.checked_sub(lb128)?.checked_add(1)?;
                if range < 2 {
                    return None;
                }
                let domain = 1u128 << bw;
                let max_raw_u128 = (range - 1) as u128;
                let (check_range, max_raw) = if (range as u128) < domain {
                    (true, u32::try_from(max_raw_u128).ok()?)
                } else {
                    (false, max_raw_u128.min(u32::MAX as u128) as u32)
                };
                let slot_kind = int_scalar_to_slot_kind(self.int_scalar_for(concrete))?;
                Some(TableBitWindowSlotSpec {
                    lb,
                    max_raw,
                    bit_width: bw,
                    slot_kind,
                    check_range,
                    is_enum: false,
                })
            }
            TypeKind::Enumerated
                if is_cbf && (1..=max_enum).contains(&bw) && payload_count >= 2 =>
            {
                let domain = 1u64 << bw;
                let root_cnt = u64::from(payload_count);
                Some(TableBitWindowSlotSpec {
                    lb: 0,
                    max_raw: (root_cnt - 1) as u32,
                    bit_width: bw,
                    slot_kind: enum_bits_to_slot_kind(non_ext_enum_repr_bits(root_cnt as usize)),
                    check_range: root_cnt < domain,
                    is_enum: true,
                })
            }
            TypeKind::BitString => {
                let bits = self.inline_bit_string(concrete)?;
                if !(1..=max_bs).contains(&bits) {
                    return None;
                }
                let slot_kind = match bits {
                    1..=8 => TableBitWindowSlotKind::U8,
                    9..=16 => TableBitWindowSlotKind::U16,
                    17..=32 => TableBitWindowSlotKind::U32,
                    _ => TableBitWindowSlotKind::U64,
                };
                let max_raw = if bits >= 32 {
                    u32::MAX
                } else {
                    ((1u64 << bits) - 1) as u32
                };
                Some(TableBitWindowSlotSpec {
                    lb: 0,
                    max_raw,
                    bit_width: bits as u8,
                    slot_kind,
                    check_range: false,
                    is_enum: false,
                })
            }
            _ => None,
        }
    }

    /// Checks whether `elem_tid` is a UPER `1..=16`-bit constrained integer eligible for
    /// 6-ISA `BatchConstrainedInt`, returning `(scalar, lb, ub, elem_bits)`.
    pub fn uper_batch_int_elem(&self, elem_tid: TypeId) -> Option<(IntScalar, i32, i32, u8)> {
        if self.rule != CodegenRule::Uper {
            return None;
        }
        let concrete = self.resolve_alias(elem_tid);
        let edesc = self.tables.uper_type(concrete)?;
        if edesc.type_kind() != Some(TypeKind::Integer)
            || edesc.is_extensible()
            || edesc.payload_start != NO_PAYLOAD
            || edesc.regime() != Some(UperRegime::ConstrainedBitField)
            || !(1..=16).contains(&edesc.bit_width)
        {
            return None;
        }
        let scalar = self.int_scalar_for(concrete);
        if !matches!(
            scalar,
            IntScalar::U8 | IntScalar::U16 | IntScalar::I8 | IntScalar::I16
        ) {
            return None;
        }
        let (elb128, eub128) = self.int_constrained_bounds(concrete)?;
        let (lb, ub) = (i32::try_from(elb128).ok()?, i32::try_from(eub128).ok()?);
        let range = (ub as i64) - (lb as i64) + 1;
        let range_ok = match scalar {
            IntScalar::U8 | IntScalar::I8 => (1..=256).contains(&range),
            IntScalar::U16 | IntScalar::I16 => (1..=65536).contains(&range),
            _ => false,
        };
        if range_ok {
            Some((scalar, lb, ub, edesc.bit_width))
        } else {
            None
        }
    }

    /// Returns `true` if `concrete` is a UPER pure inline scalar primitive (zero `&mut BitWriter`
    /// escapes; used by `decide/sroa.rs`).
    pub fn is_uper_pure_leaf_prim(&self, concrete: TypeId) -> bool {
        if self.rule != CodegenRule::Uper {
            return false;
        }
        let Some(desc) = self.tables.uper_type(concrete) else {
            return false;
        };
        match desc.type_kind() {
            Some(TypeKind::Boolean | TypeKind::Null) => true,
            Some(TypeKind::Enumerated) => !desc.is_extensible(),
            Some(TypeKind::Integer) => {
                !desc.is_extensible()
                    && desc.payload_start == NO_PAYLOAD
                    && matches!(
                        desc.regime(),
                        Some(UperRegime::ZeroBits | UperRegime::ConstrainedBitField)
                    )
            }
            Some(TypeKind::BitString) => self
                .inline_bit_string(concrete)
                .is_some_and(|bits| bits <= 64),
            _ => false,
        }
    }

    /// Returns `true` if `DebugMeta` is present on the underlying `IrTables`.
    #[inline]
    pub fn has_debug(&self) -> bool {
        self.tables.debug.is_some()
    }

    /// Returns the ASN.1 debug type name for `tid`, if available.
    #[inline]
    pub fn type_name(&self, tid: TypeId) -> Option<&'a str> {
        self.tables.debug?.type_name(tid)
    }

    /// Returns the ASN.1 module name for `tid`, if available.
    #[inline]
    pub fn type_module(&self, tid: TypeId) -> Option<&'a str> {
        self.tables.debug?.type_module(tid)
    }

    /// Returns the ASN.1 member name for global member index `member_idx`, if available.
    #[inline]
    pub fn member_name(&self, member_idx: usize) -> Option<&'a str> {
        self.tables
            .debug?
            .member_name(MemberId::new(member_idx as u32))
    }

    /// Returns the ASN.1 enumeration item name for global `enum_values` index `idx`, if available.
    #[inline]
    pub fn enum_item_name(&self, idx: usize) -> Option<&'a str> {
        self.tables.debug?.enum_name(idx)
    }

    /// Returns the ASN.1 symbolic IOC key name for global `ioc.types` slot `slot`, if available.
    #[inline]
    pub fn ioc_key_name(&self, slot: usize) -> Option<&'a str> {
        self.tables.debug?.ioc_key_name(slot)
    }

    /// Returns the raw [`AperTypeDesc`] for `tid` (crate-internal; strictly for Phase 3/4 APER
    /// leaf descriptor lowering & scalar expression emission).
    #[inline]
    pub(crate) fn raw_aper_desc(&self, tid: TypeId) -> Option<&'a AperTypeDesc> {
        debug_assert_eq!(self.rule, CodegenRule::Aper);
        self.tables.aper_type(tid)
    }

    /// Returns the raw [`UperTypeDesc`] for `tid` (crate-internal; strictly for Phase 3/4 UPER
    /// leaf descriptor lowering & scalar expression emission).
    #[inline]
    pub(crate) fn raw_uper_desc(&self, tid: TypeId) -> Option<&'a UperTypeDesc> {
        debug_assert_eq!(self.rule, CodegenRule::Uper);
        self.tables.uper_type(tid)
    }
}

#[inline]
const fn int_scalar_to_slot_kind(scalar: IntScalar) -> Option<TableBitWindowSlotKind> {
    match scalar {
        IntScalar::U8 => Some(TableBitWindowSlotKind::U8),
        IntScalar::U16 => Some(TableBitWindowSlotKind::U16),
        IntScalar::U32 => Some(TableBitWindowSlotKind::U32),
        IntScalar::U64 => Some(TableBitWindowSlotKind::U64),
        IntScalar::I8 => Some(TableBitWindowSlotKind::I8),
        IntScalar::I16 => Some(TableBitWindowSlotKind::I16),
        IntScalar::I32 => Some(TableBitWindowSlotKind::I32),
        IntScalar::I64 => Some(TableBitWindowSlotKind::I64),
        IntScalar::I128 => None,
    }
}

#[inline]
const fn enum_bits_to_slot_kind(bits: u8) -> TableBitWindowSlotKind {
    match bits {
        8 => TableBitWindowSlotKind::U8,
        16 => TableBitWindowSlotKind::U16,
        _ => TableBitWindowSlotKind::U32,
    }
}
