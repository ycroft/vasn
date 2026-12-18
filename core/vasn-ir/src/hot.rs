//! Hot-path `#[repr(C)]` POD descriptors for APER and UPER table-driven & hybrid codecs.
//!
//! All hot descriptors are sized to fit cleanly within CPU cache lines (32B type descriptors,
//! 16B member/group/enum/alphabet descriptors) with zero implicit struct padding.
//! Separate [`AperTypeDesc`] and [`UperTypeDesc`] tables enforce the strict APER/UPER separation
//! mandated by `AGENTS.md §1`.

use crate::ids::TypeId;

/// Sentinel value for [`MemberEntry::ext_group_idx`] when a member does not belong to an
/// X.680 `[[ ... ]]` extension addition group.
pub const NO_EXT_GROUP: u16 = u16::MAX;

/// Sentinel value for [`MemberEntry::default_or_ioc`] when a member has neither a default
/// reference, an IOC set reference, nor a `CONTAINING` target type reference.
pub const NO_DEFAULT_OR_IOC: u32 = u32::MAX;

/// Sentinel value for [`AperTypeDesc::payload_start`] / [`UperTypeDesc::payload_start`] when an
/// optional secondary reference (`WideRangeId`, `AlphabetId`, `IocSetId`, or `CONTAINING`
/// `TypeId`) is absent.
pub const NO_PAYLOAD: u32 = u32::MAX;

/// Sentinel value for [`AperTypeDesc::preamble_bits`] / [`UperTypeDesc::preamble_bits`] when a
/// `SEQUENCE`/`SET` has more than 254 root `OPTIONAL`/`DEFAULT` members and the codec must
/// compute the exact bitmap width from `members`.
pub const PREAMBLE_BITS_OVERFLOW: u8 = u8::MAX;

/// Canonical ASN.1 tag class values in X.680 §8.6 / X.691 §10.2 ascending sort order.
pub struct TagClass;

impl TagClass {
    /// `UNIVERSAL` tag class (lowest sort precedence, X.680 §8.6).
    pub const UNIVERSAL: u8 = 0;
    /// `APPLICATION` tag class.
    pub const APPLICATION: u8 = 1;
    /// Context-specific (`[n]`) tag class.
    pub const CONTEXT: u8 = 2;
    /// `PRIVATE` tag class (highest sort precedence, X.680 §8.6).
    pub const PRIVATE: u8 = 3;
}

/// Packs an ASN.1 tag `(class, tag_number)` into a canonically sortable `u32` per X.680 §8.6
/// and X.691 §10.2 (`UNIVERSAL < APPLICATION < CONTEXT < PRIVATE`, then ascending tag number).
#[inline]
pub const fn pack_canonical_tag(class: u8, tag_number: u32) -> u32 {
    (((class & 0b11) as u32) << 30) | (tag_number & 0x3FFF_FFFF)
}

/// ASN.1 type classification shared by APER and UPER descriptors.
#[repr(u8)]
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum TypeKind {
    /// `BOOLEAN` (X.691 §12).
    Boolean = 0,
    /// `INTEGER` (X.691 §13).
    Integer = 1,
    /// `ENUMERATED` (X.691 §14).
    Enumerated = 2,
    /// `BIT STRING` (X.691 §16).
    BitString = 3,
    /// `OCTET STRING` (X.691 §17).
    OctetString = 4,
    /// `NULL` (X.691 §18).
    Null = 5,
    /// `OBJECT IDENTIFIER` (X.691 §24).
    ObjectIdentifier = 6,
    /// `RELATIVE-OID` (X.691 §25).
    RelativeOid = 7,
    /// `SEQUENCE` (X.691 §19).
    Sequence = 8,
    /// `SET` (X.691 §21).
    Set = 9,
    /// `SEQUENCE OF` (X.691 §20).
    SequenceOf = 10,
    /// `SET OF` (X.691 §22).
    SetOf = 11,
    /// `CHOICE` (X.691 §23).
    Choice = 12,
    /// Open Type field (`CLASS.&Type`, X.681 / X.691 §11.2).
    OpenType = 13,
    /// `NumericString` (known-multiplier, X.691 §30.5).
    NumericString = 14,
    /// `PrintableString` (known-multiplier, X.691 §30.5).
    PrintableString = 15,
    /// `VisibleString` / `ISO646String` (known-multiplier, X.691 §30.5).
    VisibleString = 16,
    /// `IA5String` (known-multiplier, X.691 §30.5).
    IA5String = 17,
    /// `BMPString` (known-multiplier, X.691 §30.5).
    BmpString = 18,
    /// `UniversalString` (known-multiplier, X.691 §30.5).
    UniversalString = 19,
    /// `UTF8String` (non-known-multiplier, X.691 §30.6).
    Utf8String = 20,
    /// Other non-known-multiplier restricted strings (`GeneralString`, `TeletexString`, etc., X.691 §30.6).
    OtherString = 21,
    /// `REAL` (X.691 §15).
    Real = 22,
    /// `EXTERNAL` / `EMBEDDED PDV` (X.691 §28–§29).
    External = 23,
    /// Transparent type alias forwarding to target `TypeId` in `payload_start`.
    Alias = 24,
}

impl TypeKind {
    /// Converts a raw `u8` discriminant into a [`TypeKind`].
    #[inline]
    pub const fn try_from_u8(raw: u8) -> Option<Self> {
        match raw {
            0 => Some(Self::Boolean),
            1 => Some(Self::Integer),
            2 => Some(Self::Enumerated),
            3 => Some(Self::BitString),
            4 => Some(Self::OctetString),
            5 => Some(Self::Null),
            6 => Some(Self::ObjectIdentifier),
            7 => Some(Self::RelativeOid),
            8 => Some(Self::Sequence),
            9 => Some(Self::Set),
            10 => Some(Self::SequenceOf),
            11 => Some(Self::SetOf),
            12 => Some(Self::Choice),
            13 => Some(Self::OpenType),
            14 => Some(Self::NumericString),
            15 => Some(Self::PrintableString),
            16 => Some(Self::VisibleString),
            17 => Some(Self::IA5String),
            18 => Some(Self::BmpString),
            19 => Some(Self::UniversalString),
            20 => Some(Self::Utf8String),
            21 => Some(Self::OtherString),
            22 => Some(Self::Real),
            23 => Some(Self::External),
            24 => Some(Self::Alias),
            _ => None,
        }
    }

    /// Returns the raw `u8` discriminant.
    #[inline]
    pub const fn as_u8(self) -> u8 {
        self as u8
    }

    /// Returns `true` if this is one of the 6 X.691 §30.1 known-multiplier character string types.
    #[inline]
    pub const fn is_known_multiplier_string(self) -> bool {
        matches!(
            self,
            Self::NumericString
                | Self::PrintableString
                | Self::VisibleString
                | Self::IA5String
                | Self::BmpString
                | Self::UniversalString
        )
    }

    /// Returns `true` if this is any restricted character string type.
    #[inline]
    pub const fn is_character_string(self) -> bool {
        self.is_known_multiplier_string() || matches!(self, Self::Utf8String | Self::OtherString)
    }

    /// Returns `true` if this type has structural member or element children.
    #[inline]
    pub const fn is_composite(self) -> bool {
        matches!(
            self,
            Self::Sequence | Self::Set | Self::SequenceOf | Self::SetOf | Self::Choice
        )
    }
}

/// Pre-computed APER encoding regime (ITU-T X.691 ALIGNED variant).
#[repr(u8)]
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum AperRegime {
    /// Regime not applicable (e.g., `BOOLEAN`, `NULL`, `SEQUENCE`, `Alias`).
    None = 0,
    /// Single-value constraint (`range == 1`) — 0 bits, no alignment (X.691 §11.5.4).
    ZeroBits = 1,
    /// Constrained whole number with `range` in `2..=255` — 1..8 unaligned bits (X.691 §11.5.7.1).
    ConstrainedBitField = 2,
    /// Constrained whole number with `range == 256` — 1 octet, octet-aligned (X.691 §11.5.7.2).
    OneOctetAligned = 3,
    /// Constrained whole number with `range` in `257..=65536` — 2 octets, octet-aligned (X.691 §11.5.7.3).
    TwoOctetAligned = 4,
    /// Constrained whole number with `range > 65536` — constrained length `[1..max_octets]` + aligned octets (X.691 §11.5.7.4, §13.2.6 a)).
    IndefiniteAligned = 5,
    /// Semi-constrained whole number (`lb` finite, `ub` unset, X.691 §11.7).
    SemiConstrained = 6,
    /// Unconstrained whole number (`lb` unset, 2's-complement, X.691 §11.8).
    Unconstrained = 7,
    /// Normally small non-negative whole number (X.691 §11.6).
    NormallySmall = 8,
    /// Fixed-size unaligned payload: `BIT STRING <= 16b` (§16.9), `OCTET STRING <= 2B` (§17.6), or
    /// known-multiplier character string with `aub * b_A <= 16` (§30.5.6).
    FixedUnaligned = 9,
    /// Fixed-size octet-aligned payload: `BIT STRING 17..=65535b` (§16.10), `OCTET STRING 3..=65535B`
    /// (§17.7), or known-multiplier character string with `aub * b_A > 16` (§30.5.6).
    FixedAligned = 10,
    /// Variable-size with constrained length determinant (`ub < 65536`, X.691 §11.9.3.3).
    VariableConstrained = 11,
    /// Variable-size with unconstrained / fragmented length determinant (`ub >= 65536` or unset, X.691 §11.9.3.5–§11.9.3.8).
    VariableUnconstrained = 12,
}

impl AperRegime {
    /// Converts a raw `u8` discriminant into an [`AperRegime`].
    #[inline]
    pub const fn try_from_u8(raw: u8) -> Option<Self> {
        match raw {
            0 => Some(Self::None),
            1 => Some(Self::ZeroBits),
            2 => Some(Self::ConstrainedBitField),
            3 => Some(Self::OneOctetAligned),
            4 => Some(Self::TwoOctetAligned),
            5 => Some(Self::IndefiniteAligned),
            6 => Some(Self::SemiConstrained),
            7 => Some(Self::Unconstrained),
            8 => Some(Self::NormallySmall),
            9 => Some(Self::FixedUnaligned),
            10 => Some(Self::FixedAligned),
            11 => Some(Self::VariableConstrained),
            12 => Some(Self::VariableUnconstrained),
            _ => None,
        }
    }

    /// Returns the raw `u8` discriminant.
    #[inline]
    pub const fn as_u8(self) -> u8 {
        self as u8
    }
}

/// Pre-computed UPER encoding regime (ITU-T X.691 UNALIGNED variant).
#[repr(u8)]
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum UperRegime {
    /// Regime not applicable (e.g., `BOOLEAN`, `NULL`, `SEQUENCE`, `Alias`).
    None = 0,
    /// Single-value constraint (`range == 1`) — 0 bits (X.691 §11.5.4).
    ZeroBits = 1,
    /// Constrained whole number for any `range >= 2` — exact `ceil(log2(range))` unaligned bits,
    /// with no 64K ceiling (X.691 §11.5.6).
    ConstrainedBitField = 2,
    /// Semi-constrained whole number (`lb` finite, `ub` unset, X.691 §11.7).
    SemiConstrained = 3,
    /// Unconstrained whole number (`lb` unset, 2's-complement, X.691 §11.8).
    Unconstrained = 4,
    /// Normally small non-negative whole number (X.691 §11.6).
    NormallySmall = 5,
    /// Fixed-size (`lb == ub < 65536`) — no length determinant, unaligned payload (X.691 §11.9.1).
    FixedSize = 6,
    /// Variable-size with constrained length determinant (`ub < 65536`, X.691 §11.9.4.1).
    VariableConstrained = 7,
    /// Variable-size with unconstrained / fragmented length determinant (`ub >= 65536` or unset, X.691 §11.9.4.2).
    VariableUnconstrained = 8,
    /// `BIT STRING (CONTAINING T)` — inner value is NOT padded to an octet boundary and an empty
    /// inner value becomes a single `0` bit (X.691 §11.1.3.2).
    ContainingBitString = 9,
}

impl UperRegime {
    /// Converts a raw `u8` discriminant into a [`UperRegime`].
    #[inline]
    pub const fn try_from_u8(raw: u8) -> Option<Self> {
        match raw {
            0 => Some(Self::None),
            1 => Some(Self::ZeroBits),
            2 => Some(Self::ConstrainedBitField),
            3 => Some(Self::SemiConstrained),
            4 => Some(Self::Unconstrained),
            5 => Some(Self::NormallySmall),
            6 => Some(Self::FixedSize),
            7 => Some(Self::VariableConstrained),
            8 => Some(Self::VariableUnconstrained),
            9 => Some(Self::ContainingBitString),
            _ => None,
        }
    }

    /// Returns the raw `u8` discriminant.
    #[inline]
    pub const fn as_u8(self) -> u8 {
        self as u8
    }
}

/// Generated production struct memory representation policy (`AGENTS.md §4.1`).
#[repr(u8)]
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum StorageRepr {
    /// Inline register-friendly scalar (`bool`, `i8..i128`, `u8..u128`, small fixed `BIT STRING <= 128b`).
    InlineScalar = 0,
    /// Inline fixed byte array (`[u8; N]`, e.g., small fixed `OCTET STRING <= 16B` such as `PLMNidentity`/`TAC`).
    InlineBytes = 1,
    /// Zero-copy borrowed input slice (`&'a [u8]` / `&'a str`).
    BorrowedSlice = 2,
    /// Arena/pool-allocated slice (`&'a [T]` from `BumpArena`, default for variable `SEQUENCE OF`).
    PooledSlice = 3,
    /// User-capped inline fixed-capacity vector (`FixedVec<T, CAP>` where `CAP == static_cap`).
    StaticCapVec = 4,
}

impl StorageRepr {
    /// Converts a raw `u8` discriminant into a [`StorageRepr`].
    #[inline]
    pub const fn try_from_u8(raw: u8) -> Option<Self> {
        match raw {
            0 => Some(Self::InlineScalar),
            1 => Some(Self::InlineBytes),
            2 => Some(Self::BorrowedSlice),
            3 => Some(Self::PooledSlice),
            4 => Some(Self::StaticCapVec),
            _ => None,
        }
    }

    /// Returns the raw `u8` discriminant.
    #[inline]
    pub const fn as_u8(self) -> u8 {
        self as u8
    }
}

/// 3-tier hybrid codegen unrolling classification (`AGENTS.md §3.2`).
#[repr(u8)]
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum UnrollTier {
    /// Cold / rare / extension paths — pure `T/M` table-driven interpreter.
    Tier0Table = 0,
    /// Warm structural containers — budget-bounded partial unrolling.
    Tier1Partial = 1,
    /// Hot / profile-marked paths — deep unrolling with operator fusion and cold outlining.
    Tier2HotFused = 2,
}

impl UnrollTier {
    /// Converts a raw `u8` discriminant into an [`UnrollTier`].
    #[inline]
    pub const fn try_from_u8(raw: u8) -> Option<Self> {
        match raw {
            0 => Some(Self::Tier0Table),
            1 => Some(Self::Tier1Partial),
            2 => Some(Self::Tier2HotFused),
            _ => None,
        }
    }

    /// Returns the raw `u8` discriminant.
    #[inline]
    pub const fn as_u8(self) -> u8 {
        self as u8
    }
}

/// Pre-baked SIMD operator eligibility hint for `vasn-simd` (`AGENTS.md §4.3`).
#[repr(u8)]
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum SimdOpHint {
    /// No specialized SIMD operator applies.
    None = 0,
    /// Consecutive fixed-width fields eligible for fused 64-bit/128-bit bit-window load/extract.
    FixedBitWindow = 1,
    /// Homogeneous fixed-width `SEQUENCE OF` constrained integers eligible for batch `k`-bit pack/unpack.
    BatchConstrainedInt = 2,
    /// Unaligned bulk bit-shift & splice copy for UPER `OCTET STRING` / `BIT STRING`.
    UnalignedBitCopy = 3,
    /// Single-word `OPTIONAL`/`DEFAULT` or extension preamble bitmap scan (`ctz`/`popcnt`).
    PreambleScan = 4,
    /// Vectorized 16-bit IE-ID matching against [`crate::IocDispatchKind::SimdSoaU16`].
    SimdIocU16 = 5,
    /// Vectorized nibble-LUT restricted character string validation & 4-bit/7-bit packing.
    RestrictedStringPack = 6,
}

impl SimdOpHint {
    /// Converts a raw `u8` discriminant into a [`SimdOpHint`].
    #[inline]
    pub const fn try_from_u8(raw: u8) -> Option<Self> {
        match raw {
            0 => Some(Self::None),
            1 => Some(Self::FixedBitWindow),
            2 => Some(Self::BatchConstrainedInt),
            3 => Some(Self::UnalignedBitCopy),
            4 => Some(Self::PreambleScan),
            5 => Some(Self::SimdIocU16),
            6 => Some(Self::RestrictedStringPack),
            _ => None,
        }
    }

    /// Returns the raw `u8` discriminant.
    #[inline]
    pub const fn as_u8(self) -> u8 {
        self as u8
    }
}

/// Bitflag constants for [`MemberEntry::flags`] (`u16`).
pub struct MemberFlags;

impl MemberFlags {
    /// No flags set.
    pub const NONE: u16 = 0;
    /// Component is `OPTIONAL` (X.680 §25, X.691 §19.2).
    pub const OPTIONAL: u16 = 1 << 0;
    /// Component has a `DEFAULT` value (X.680 §25, X.691 §19.5).
    pub const DEFAULT: u16 = 1 << 1;
    /// Component is an extension addition after `...` (X.691 §19.6–§19.9).
    pub const EXT_ADDITION: u16 = 1 << 2;
    /// Component is the first member of an `ExtensionAdditionGroup` `[[ ... ]]` (X.691 §19.9).
    pub const EXT_GROUP_START: u16 = 1 << 3;
    /// Component is an Open Type field (X.681, X.691 §11.2); `default_or_ioc` holds `IocSetId` if constrained.
    pub const OPEN_TYPE: u16 = 1 << 4;
    /// Component is the `UNIQUE` key field of an IOC table constraint (X.681, X.682).
    pub const UNIQUE: u16 = 1 << 5;
    /// Component carries a `CONTAINING T` contents constraint (X.682 §11); `default_or_ioc` holds target `TypeId`.
    pub const CONTAINING: u16 = 1 << 6;
    /// Component uses `IMPLICIT` tagging (X.680 §31).
    pub const IMPLICIT_TAG: u16 = 1 << 7;

    /// Returns `true` if all bits in `mask` are set in `flags`.
    #[inline]
    pub const fn has(flags: u16, mask: u16) -> bool {
        (flags & mask) == mask
    }
}

/// Bitflag constants for [`AperTypeDesc::flags`] and [`UperTypeDesc::flags`] (`u8`).
pub struct TypeFlags;

impl TypeFlags {
    /// No flags set.
    pub const NONE: u8 = 0;
    /// Type has a PER-visible extension marker `...` (X.691 §10.3.22).
    pub const EXTENSIBLE: u8 = 1 << 0;
    /// APER: align to octet boundary before encoding this type or its length determinant.
    pub const ALIGN_BEFORE: u8 = 1 << 1;
    /// APER: align to octet boundary before encoding the payload when non-empty (X.691 §11.9.3.3 Note 2).
    pub const ALIGN_PAYLOAD: u8 = 1 << 2;
    /// Type has a PER-visible `SIZE(...)` constraint (X.691 §10.3.9–§10.3.10).
    pub const HAS_SIZE_CONSTRAINT: u8 = 1 << 3;
    /// Restricted character string alphabet is compacted to `0..N-1` (X.691 §30.5.4).
    pub const COMPACT_ALPHA: u8 = 1 << 4;
    /// `BIT STRING` has a `NamedBitList` requiring trailing-zero normalization (X.691 §16.2–§16.3).
    pub const HAS_NAMED_BITS: u8 = 1 << 5;
    /// `BIT STRING (CONTAINING T)` carrier rule (X.691 §11.1.3.2).
    pub const CONTAINING_BITSTR: u8 = 1 << 6;
    /// Complete encoding produces 0 bits (e.g. `NULL`, empty `SEQUENCE {}`, `range == 1`),
    /// requiring outermost padding per X.691 §11.1.3–§11.1.4.
    pub const IS_EMPTY_PDU: u8 = 1 << 7;

    /// Returns `true` if all bits in `mask` are set in `flags`.
    #[inline]
    pub const fn has(flags: u8, mask: u8) -> bool {
        (flags & mask) == mask
    }
}

/// Bitflag constants for [`ExtGroupEntry::flags`] (`u16`).
pub struct ExtGroupFlags;

impl ExtGroupFlags {
    /// No flags set.
    pub const NONE: u16 = 0;
    /// Extension addition group specifies an explicit X.680 version number `[[ v: ... ]]`.
    pub const HAS_VERSION: u16 = 1 << 0;
    /// Every member in the group is `OPTIONAL` or `DEFAULT`, so the X.691 §19.9 all-absent rule applies.
    pub const ALL_OPTIONAL: u16 = 1 << 1;

    /// Returns `true` if all bits in `mask` are set in `flags`.
    #[inline]
    pub const fn has(flags: u16, mask: u16) -> bool {
        (flags & mask) == mask
    }
}

/// Bitflag constants for [`AlphabetEntry::compacted`] (`u8`).
pub struct AlphabetCompactFlags;

impl AlphabetCompactFlags {
    /// Neither APER nor UPER compacts the character codepoints.
    pub const NONE: u8 = 0;
    /// APER compacts codepoints to `0..N-1` because `2^b_A - 1 < max_code` (X.691 §30.5.4).
    pub const APER: u8 = 1 << 0;
    /// UPER compacts codepoints to `0..N-1` because `2^b_U - 1 < max_code` (X.691 §30.5.4).
    pub const UPER: u8 = 1 << 1;
}

/// Flat 16-byte member / alternative descriptor in the `M` table (`#[repr(C)]`, zero padding).
#[repr(C)]
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct MemberEntry {
    /// Target [`TypeId`] of this member or `CHOICE` alternative.
    pub type_id: TypeId,
    /// Auxiliary reference: [`crate::IocSetId`] if [`MemberFlags::OPEN_TYPE`], target [`TypeId`]
    /// if [`MemberFlags::CONTAINING`], default value index if [`MemberFlags::DEFAULT`], or
    /// [`NO_DEFAULT_OR_IOC`] (`u32::MAX`) if unused.
    pub default_or_ioc: u32,
    /// Packed canonical tag (`(class << 30) | tag_number`) per X.680 §8.6 / X.691 §10.2.
    pub tag_canonical: u32,
    /// Member attribute bitmask (see [`MemberFlags`]).
    pub flags: u16,
    /// Index into `ext_groups` for members belonging to an X.680 `[[ ... ]]` group, or
    /// [`NO_EXT_GROUP`] (`u16::MAX`) for root or standalone extension members.
    pub ext_group_idx: u16,
}

impl MemberEntry {
    /// Returns `true` if this member is `OPTIONAL`.
    #[inline]
    pub const fn is_optional(&self) -> bool {
        MemberFlags::has(self.flags, MemberFlags::OPTIONAL)
    }

    /// Returns `true` if this member has a `DEFAULT` value.
    #[inline]
    pub const fn has_default(&self) -> bool {
        MemberFlags::has(self.flags, MemberFlags::DEFAULT)
    }

    /// Returns `true` if this member occupies a bit in the `SEQUENCE`/`SET` optional/default preamble bitmap.
    #[inline]
    pub const fn has_preamble_bit(&self) -> bool {
        (self.flags & (MemberFlags::OPTIONAL | MemberFlags::DEFAULT)) != 0
    }

    /// Returns `true` if this member is an extension addition after `...`.
    #[inline]
    pub const fn is_extension(&self) -> bool {
        MemberFlags::has(self.flags, MemberFlags::EXT_ADDITION)
    }

    /// Returns `true` if this member belongs to an `ExtensionAdditionGroup` `[[ ... ]]`.
    #[inline]
    pub const fn in_ext_group(&self) -> bool {
        self.ext_group_idx != NO_EXT_GROUP
    }
}

/// Hot 32-byte APER type descriptor in the APER `T` table (`#[repr(C)]`, 8-byte aligned, zero padding).
///
/// Field semantics by [`TypeKind`]:
/// - `Sequence` / `Set` / `Choice`: `payload_start` = start in `members`, `payload_count` = root count, `ext_count` = extension count.
/// - `SequenceOf` / `SetOf` / `Alias`: `payload_start` = element/target `TypeId`; `lb_or_aux` = size `lb`, `range_or_ub` = size `ub` (`u32::MAX` if unbounded).
/// - `Enumerated`: `payload_start` = start in `enum_values`, `payload_count` = root enum count, `ext_count` = extension enum count.
/// - `Integer`: `lb_or_aux` = `lb`, `range_or_ub` = `range` (or `u32::MAX` if wide/unbounded), `payload_start` = `WideRangeId` or [`NO_PAYLOAD`].
/// - `OpenType`: `payload_start` = `IocSetId` or [`NO_PAYLOAD`].
/// - `BitString` / `OctetString`: `lb_or_aux` = size `lb`, `range_or_ub` = size `ub` (`u32::MAX` if unbounded), `payload_start` = contained `TypeId` or [`NO_PAYLOAD`].
/// - Known-multiplier strings: `lb_or_aux` = size `lb`, `range_or_ub` = size `ub`, `payload_start` = `AlphabetId` or [`NO_PAYLOAD`] (default built-in alphabet).
#[repr(C)]
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct AperTypeDesc {
    /// Lower bound `lb` (for integers / `SIZE`) or type-specific 64-bit auxiliary metadata.
    pub lb_or_aux: i64,
    /// Secondary table start index or target ID (see struct docs; [`NO_PAYLOAD`] when optional and absent).
    pub payload_start: u32,
    /// Integer `range` (`ub - lb + 1`) or `SIZE` upper bound `ub` (`u32::MAX` if unbounded or wide).
    pub range_or_ub: u32,
    /// Exact constant encoded bit width if statically fixed (for Tier 2 bit-window fusion); `0` if variable.
    pub fixed_bit_width: u16,
    /// Explicit user-configured capacity bound for [`StorageRepr::StaticCapVec`]; `0` for `Pool` / other reprs.
    pub static_cap: u16,
    /// Root member / alternative / enumeration item count.
    pub payload_count: u16,
    /// Extension addition / alternative / enumeration item count.
    pub ext_count: u16,
    /// Discriminant of [`TypeKind`].
    pub kind: u8,
    /// Type attribute bitmask (see [`TypeFlags`]).
    pub flags: u8,
    /// Discriminant of [`AperRegime`].
    pub aper_regime: u8,
    /// Bit width (`1..=8` for `ConstrainedBitField`, `b_A` for char strings, `max_octets` for `IndefiniteAligned`).
    pub bit_width: u8,
    /// Discriminant of [`UnrollTier`].
    pub unroll_tier: u8,
    /// Discriminant of [`SimdOpHint`].
    pub simd_op_hint: u8,
    /// Discriminant of [`StorageRepr`].
    pub storage_repr: u8,
    /// Number of root `OPTIONAL`/`DEFAULT` preamble bits (`0..=254`; [`PREAMBLE_BITS_OVERFLOW`] if `>= 255`).
    pub preamble_bits: u8,
}

impl AperTypeDesc {
    /// Constructs a minimal descriptor with `payload_start = NO_PAYLOAD` and `range_or_ub = u32::MAX`.
    #[inline]
    pub const fn new_primitive(kind: TypeKind, aper_regime: AperRegime) -> Self {
        Self {
            lb_or_aux: 0,
            payload_start: NO_PAYLOAD,
            range_or_ub: u32::MAX,
            fixed_bit_width: 0,
            static_cap: 0,
            payload_count: 0,
            ext_count: 0,
            kind: kind.as_u8(),
            flags: TypeFlags::NONE,
            aper_regime: aper_regime.as_u8(),
            bit_width: 0,
            unroll_tier: UnrollTier::Tier0Table.as_u8(),
            simd_op_hint: SimdOpHint::None.as_u8(),
            storage_repr: StorageRepr::InlineScalar.as_u8(),
            preamble_bits: 0,
        }
    }

    /// Decodes [`Self::kind`] into [`TypeKind`].
    #[inline]
    pub const fn type_kind(&self) -> Option<TypeKind> {
        TypeKind::try_from_u8(self.kind)
    }

    /// Decodes [`Self::aper_regime`] into [`AperRegime`].
    #[inline]
    pub const fn regime(&self) -> Option<AperRegime> {
        AperRegime::try_from_u8(self.aper_regime)
    }

    /// Decodes [`Self::unroll_tier`] into [`UnrollTier`].
    #[inline]
    pub const fn tier(&self) -> Option<UnrollTier> {
        UnrollTier::try_from_u8(self.unroll_tier)
    }

    /// Decodes [`Self::simd_op_hint`] into [`SimdOpHint`].
    #[inline]
    pub const fn simd_hint(&self) -> Option<SimdOpHint> {
        SimdOpHint::try_from_u8(self.simd_op_hint)
    }

    /// Decodes [`Self::storage_repr`] into [`StorageRepr`].
    #[inline]
    pub const fn storage(&self) -> Option<StorageRepr> {
        StorageRepr::try_from_u8(self.storage_repr)
    }

    /// Returns `true` if [`TypeFlags::EXTENSIBLE`] is set.
    #[inline]
    pub const fn is_extensible(&self) -> bool {
        TypeFlags::has(self.flags, TypeFlags::EXTENSIBLE)
    }
}

/// Hot 32-byte UPER type descriptor in the UPER `T` table (`#[repr(C)]`, 8-byte aligned, zero padding).
///
/// Shares the exact physical layout and secondary table conventions of [`AperTypeDesc`], replacing
/// `aper_regime` with [`Self::uper_regime`] and `bit_width` with unaligned exact bit widths.
#[repr(C)]
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct UperTypeDesc {
    /// Lower bound `lb` (for integers / `SIZE`) or type-specific 64-bit auxiliary metadata.
    pub lb_or_aux: i64,
    /// Secondary table start index or target ID ([`NO_PAYLOAD`] when optional and absent).
    pub payload_start: u32,
    /// Integer `range` (`ub - lb + 1`) or `SIZE` upper bound `ub` (`u32::MAX` if unbounded or wide).
    pub range_or_ub: u32,
    /// Exact constant encoded bit width if statically fixed (for Tier 2 bit-window fusion); `0` if variable.
    pub fixed_bit_width: u16,
    /// Explicit user-configured capacity bound for [`StorageRepr::StaticCapVec`]; `0` for `Pool` / other reprs.
    pub static_cap: u16,
    /// Root member / alternative / enumeration item count.
    pub payload_count: u16,
    /// Extension addition / alternative / enumeration item count.
    pub ext_count: u16,
    /// Discriminant of [`TypeKind`].
    pub kind: u8,
    /// Type attribute bitmask (see [`TypeFlags`]).
    pub flags: u8,
    /// Discriminant of [`UperRegime`].
    pub uper_regime: u8,
    /// Exact bit width (`ceil(log2(range))` for `ConstrainedBitField`, or `b_U` for known-multiplier char strings).
    pub bit_width: u8,
    /// Discriminant of [`UnrollTier`].
    pub unroll_tier: u8,
    /// Discriminant of [`SimdOpHint`].
    pub simd_op_hint: u8,
    /// Discriminant of [`StorageRepr`].
    pub storage_repr: u8,
    /// Number of root `OPTIONAL`/`DEFAULT` preamble bits (`0..=254`; [`PREAMBLE_BITS_OVERFLOW`] if `>= 255`).
    pub preamble_bits: u8,
}

impl UperTypeDesc {
    /// Constructs a minimal descriptor with `payload_start = NO_PAYLOAD` and `range_or_ub = u32::MAX`.
    #[inline]
    pub const fn new_primitive(kind: TypeKind, uper_regime: UperRegime) -> Self {
        Self {
            lb_or_aux: 0,
            payload_start: NO_PAYLOAD,
            range_or_ub: u32::MAX,
            fixed_bit_width: 0,
            static_cap: 0,
            payload_count: 0,
            ext_count: 0,
            kind: kind.as_u8(),
            flags: TypeFlags::NONE,
            uper_regime: uper_regime.as_u8(),
            bit_width: 0,
            unroll_tier: UnrollTier::Tier0Table.as_u8(),
            simd_op_hint: SimdOpHint::None.as_u8(),
            storage_repr: StorageRepr::InlineScalar.as_u8(),
            preamble_bits: 0,
        }
    }

    /// Decodes [`Self::kind`] into [`TypeKind`].
    #[inline]
    pub const fn type_kind(&self) -> Option<TypeKind> {
        TypeKind::try_from_u8(self.kind)
    }

    /// Decodes [`Self::uper_regime`] into [`UperRegime`].
    #[inline]
    pub const fn regime(&self) -> Option<UperRegime> {
        UperRegime::try_from_u8(self.uper_regime)
    }

    /// Decodes [`Self::unroll_tier`] into [`UnrollTier`].
    #[inline]
    pub const fn tier(&self) -> Option<UnrollTier> {
        UnrollTier::try_from_u8(self.unroll_tier)
    }

    /// Decodes [`Self::simd_op_hint`] into [`SimdOpHint`].
    #[inline]
    pub const fn simd_hint(&self) -> Option<SimdOpHint> {
        SimdOpHint::try_from_u8(self.simd_op_hint)
    }

    /// Decodes [`Self::storage_repr`] into [`StorageRepr`].
    #[inline]
    pub const fn storage(&self) -> Option<StorageRepr> {
        StorageRepr::try_from_u8(self.storage_repr)
    }

    /// Returns `true` if [`TypeFlags::EXTENSIBLE`] is set.
    #[inline]
    pub const fn is_extensible(&self) -> bool {
        TypeFlags::has(self.flags, TypeFlags::EXTENSIBLE)
    }
}

/// 32-byte wide integer constraint bounds for ranges exceeding 32-bit `range_or_ub`
/// (e.g., 3GPP S1AP `BitRate ::= INTEGER (0..10000000000)` or 64-bit/128-bit counters).
#[repr(C)]
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct WideRangeEntry {
    /// Inclusive lower bound `lb`.
    pub lb: i128,
    /// Inclusive upper bound `ub` (must satisfy `lb <= ub`).
    pub ub: i128,
}

impl WideRangeEntry {
    /// Returns `ub - lb` as an unsigned `u128` span (saturating to `0` if `ub < lb`).
    #[inline]
    pub const fn span(&self) -> u128 {
        if self.ub >= self.lb {
            self.ub.abs_diff(self.lb)
        } else {
            0
        }
    }

    /// Returns `range = ub - lb + 1`, or `None` if `ub < lb` or `range` overflows `u128`.
    #[inline]
    pub const fn range(&self) -> Option<u128> {
        if self.ub < self.lb {
            None
        } else {
            self.ub.abs_diff(self.lb).checked_add(1)
        }
    }

    /// Returns the exact UPER bit width `ceil(log2(range))` per X.691 §11.5.6 (`0` when `lb == ub`).
    #[inline]
    pub const fn uper_bit_width(&self) -> u8 {
        let span = self.span();
        if span == 0 {
            0
        } else {
            (128 - span.leading_zeros()) as u8
        }
    }

    /// Returns `max_octets = ceil(bit_length(ub - lb) / 8)` for APER indefinite-length constrained
    /// integers per X.691 §13.2.6 a).
    #[inline]
    pub const fn aper_max_octets(&self) -> u8 {
        let bits = self.uper_bit_width();
        if bits == 0 { 1 } else { bits.div_ceil(8) }
    }
}

/// 16-byte descriptor for an X.680 `[[ VersionNumber ... ]]` `ExtensionAdditionGroup` (X.691 §19.9).
#[repr(C)]
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct ExtGroupEntry {
    /// Start index in `members` of this group's inner components.
    pub member_start: u32,
    /// Number of inner components inside this group.
    pub member_count: u16,
    /// X.680 version number (`0` when omitted).
    pub version: u16,
    /// Number of `OPTIONAL`/`DEFAULT` components inside this group (inner preamble bitmap width).
    pub preamble_bits: u16,
    /// Group attribute flags (see [`ExtGroupFlags`]).
    pub flags: u16,
    /// Explicit zero padding for 16-byte alignment.
    pub _pad: u32,
}

/// 16-byte descriptor for a single `ENUMERATED` item (X.691 §14.1).
///
/// Root items are ordered by ascending [`Self::value`] and assigned canonical `wire_index`
/// `0..N_root - 1`. Extension items follow with `is_extension = 1` and `wire_index = 0..N_ext - 1`.
#[repr(C)]
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct EnumValueEntry {
    /// ASN.1 integer enumeration value.
    pub value: i64,
    /// Canonical PER wire index (`0..N_root - 1` for root, `0..N_ext - 1` for extensions).
    pub wire_index: u32,
    /// `0` = root enumeration item; `1` = additional (extension) enumeration item.
    pub is_extension: u8,
    /// Explicit zero padding for 16-byte size / 8-byte alignment.
    pub _pad: [u8; 3],
}

impl EnumValueEntry {
    /// Returns `true` if this enumeration item is in the extension additions list.
    #[inline]
    pub const fn is_ext(&self) -> bool {
        self.is_extension != 0
    }
}

/// 16-byte descriptor for a PER-visible known-multiplier character string permitted alphabet
/// (X.691 §30.5), paired with a sorted canonical slice in `alphabet_chars: &[u32]`.
#[repr(C)]
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct AlphabetEntry {
    /// Start index into `alphabet_chars: &[u32]`.
    pub chars_start: u32,
    /// Number of distinct codepoints `N` in the effective permitted alphabet.
    pub char_count: u32,
    /// APER character width `b_A` (smallest power of 2 `>= ceil(log2(N))`, X.691 §30.5.2).
    pub aper_bits: u8,
    /// UPER character width `b_U = ceil(log2(N))` (X.691 §30.5.2).
    pub uper_bits: u8,
    /// Compaction flags (see [`AlphabetCompactFlags`]: bit 0 = APER, bit 1 = UPER).
    pub compacted: u8,
    /// Explicit zero padding.
    pub _pad: u8,
    /// Maximum Unicode/ISO-646 codepoint in the alphabet (used for `2^b - 1 < max_code` check).
    pub max_code: u32,
}

impl AlphabetEntry {
    /// Returns `true` if APER compacts characters to `0..N-1` (X.691 §30.5.4).
    #[inline]
    pub const fn is_aper_compacted(&self) -> bool {
        (self.compacted & AlphabetCompactFlags::APER) != 0
    }

    /// Returns `true` if UPER compacts characters to `0..N-1` (X.691 §30.5.4).
    #[inline]
    pub const fn is_uper_compacted(&self) -> bool {
        (self.compacted & AlphabetCompactFlags::UPER) != 0
    }
}

// Compile-time layout assertions enforcing frozen cache-line contracts.
const _: () = {
    assert!(core::mem::size_of::<MemberEntry>() == 16);
    assert!(core::mem::align_of::<MemberEntry>() == 4);

    assert!(core::mem::size_of::<AperTypeDesc>() == 32);
    assert!(core::mem::align_of::<AperTypeDesc>() == 8);

    assert!(core::mem::size_of::<UperTypeDesc>() == 32);
    assert!(core::mem::align_of::<UperTypeDesc>() == 8);

    assert!(core::mem::size_of::<WideRangeEntry>() == 32);

    assert!(core::mem::size_of::<ExtGroupEntry>() == 16);
    assert!(core::mem::align_of::<ExtGroupEntry>() == 4);

    assert!(core::mem::size_of::<EnumValueEntry>() == 16);
    assert!(core::mem::align_of::<EnumValueEntry>() == 8);

    assert!(core::mem::size_of::<AlphabetEntry>() == 16);
    assert!(core::mem::align_of::<AlphabetEntry>() == 4);
};
