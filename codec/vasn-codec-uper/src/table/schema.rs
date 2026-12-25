#![allow(unused_imports)]
use core::mem::{self, MaybeUninit};
use core::ptr;
use core::slice;

use vasn_ir::{
    AlphabetId, IrTables, NO_PAYLOAD, TypeId, TypeKind, UperRegime, UperTypeDesc, WideRangeId,
};
use vasn_simd::ops::ioc_u16::find_u16_sorted;
use vasn_simd::{
    AsnOpt, BitReader, BitSlice, BitWriter, BumpArena, CodecError, MAX_NESTING_DEPTH,
    OpenTypeLenPredictor, OptBitSlice, OptSlice, OptSmallBitString8, OptSmallBitString16,
    OptSmallBitString32, OptSmallBitString64, SmallBitString8, SmallBitString16, SmallBitString32,
    SmallBitString64,
};

use crate::primitives::{
    EnumIndex, KnownMultiplierKind, decode_batch_constrained_u8, decode_batch_constrained_u16,
    decode_bit_string_fixed_u64, decode_bit_string_fixed_u128, decode_bit_string_slice,
    decode_bool, decode_constrained_int, decode_custom_alphabet_string, decode_enumerated,
    decode_known_multiplier_string, decode_length_constrained, decode_length_unconstrained,
    decode_normally_small_length, decode_normally_small_nonneg_int, decode_octet_string_slice,
    decode_open_type_slice, decode_semi_constrained_int_i128, decode_small_bit_string,
    decode_unconstrained_int_i128, decode_utf8_string, decode_wide_constrained_int,
    encode_batch_constrained_u8, encode_batch_constrained_u16, encode_bit_string_fixed_u64,
    encode_bit_string_fixed_u128, encode_bit_string_slice, encode_bool, encode_constrained_int,
    encode_custom_alphabet_string, encode_enumerated, encode_extensible_int,
    encode_known_multiplier_string, encode_length_constrained, encode_length_unconstrained,
    encode_normally_small_length, encode_normally_small_nonneg_int, encode_octet_string_slice,
    encode_open_type_empty, encode_open_type_predicted_dyn, encode_open_type_raw,
    encode_semi_constrained_int_i128, encode_small_bit_string, encode_unconstrained_int_i128,
    encode_utf8_string, encode_wide_constrained_int, skip_open_type, skip_unknown_extensions,
};

/// Rust in-memory field storage kind inside a `#[repr(C)]` UPER `SEQUENCE` struct.
#[repr(u8)]
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum FieldStorageKind {
    /// `bool` (1 byte, X.691 §12).
    Bool = 0,
    /// `u8` scalar (constrained int, root `ENUMERATED` index, or fixed `BIT STRING <= 8b`).
    U8 = 1,
    /// `u16` scalar (constrained int, root `ENUMERATED` index, or fixed `BIT STRING <= 16b`).
    U16 = 2,
    /// `u32` scalar (constrained int, root `ENUMERATED` index, or fixed `BIT STRING <= 32b`).
    U32 = 3,
    /// `u64` scalar (constrained/unsigned int or fixed `BIT STRING <= 64b`).
    U64 = 4,
    /// `i8` scalar (signed integer).
    I8 = 5,
    /// `i16` scalar (signed integer).
    I16 = 6,
    /// `i32` scalar (signed integer).
    I32 = 7,
    /// `i64` scalar (constrained, semi-constrained, unconstrained, or extensible integer).
    I64 = 8,
    /// `i128` scalar (wide constrained integer via [`vasn_ir::WideRangeEntry`]).
    I128 = 9,
    /// `u128` scalar (fixed `BIT STRING <= 128b`).
    U128 = 10,
    /// Inline fixed byte array `[u8; N]` (`OCTET STRING (SIZE(N))`, `N = aux_idx`).
    InlineBytes = 11,
    /// Borrowed/arena byte slice `&'a [u8]` (`OCTET STRING` or raw `OpenType`).
    ByteSlice = 12,
    /// Borrowed/arena bit slice [`BitSlice<'a>`] (`BIT STRING`).
    BitSlice = 13,
    /// Borrowed/arena UTF-8 string slice `&'a str` (`UTF8String` or known-multiplier ASCII string).
    StrSlice = 14,
    /// `()` unit value (`NULL`, X.691 §18 — 0 bits on wire).
    Null = 15,
    /// Nested table-mode `#[repr(C)]` `SEQUENCE` struct (index into `schema.structs` in `aux_idx`).
    NestedStruct = 16,
    /// Custom codec callback in `schema.custom_meta[aux_idx]` (for `CHOICE`, `SEQUENCE OF`,
    /// typed `OpenType`, `FixedVec`, etc.).
    Custom = 17,
    /// Open Type (`OPEN TYPE`) raw payload stored as `&'a [u8]`.
    OpenTypeSlice = 18,
    /// Non-extensible `ENUMERATED` stored as `u8` (`root_count = aux_idx`, zero IR lookup).
    FastRootEnumU8 = 19,
    /// Non-extensible `ENUMERATED` stored as `u16` (`root_count = aux_idx`, zero IR lookup).
    FastRootEnumU16 = 20,
    /// Non-extensible `ENUMERATED` stored as `u32` (`root_count = aux_idx` if non-zero else `type_id.0`, zero IR lookup).
    FastRootEnumU32 = 21,
    /// Non-extensible `BIT STRING (SIZE(N))` (`N = aux_idx <= 8`) stored in `u8` (zero IR lookup).
    FastFixedBitsU8 = 22,
    /// Non-extensible `BIT STRING (SIZE(N))` (`N = aux_idx <= 16`) stored in `u16` (zero IR lookup).
    FastFixedBitsU16 = 23,
    /// Non-extensible `BIT STRING (SIZE(N))` (`N = aux_idx <= 32`) stored in `u32` (zero IR lookup).
    FastFixedBitsU32 = 24,
    /// Non-extensible `BIT STRING (SIZE(N))` (`N = aux_idx <= 64`) stored in `u64` (zero IR lookup).
    FastFixedBitsU64 = 25,
    /// Non-extensible constrained `INTEGER` stored as `u8` (`lb = aux_idx as i16`, `range = type_id.0`, zero IR lookup).
    FastConstrainedU8 = 26,
    /// Non-extensible constrained `INTEGER` stored as `u16` (`lb = aux_idx as i16`, `range = type_id.0`, zero IR lookup).
    FastConstrainedU16 = 27,
    /// Non-extensible constrained `INTEGER` stored as `u32` (`lb = aux_idx as i16`, `range = type_id.0`, zero IR lookup).
    FastConstrainedU32 = 28,
    /// Non-extensible constrained `INTEGER` stored as `i8` (`lb = aux_idx as i16`, `range = type_id.0`, zero IR lookup).
    FastConstrainedI8 = 29,
    /// Non-extensible constrained `INTEGER` stored as `i16` (`lb = aux_idx as i16`, `range = type_id.0`, zero IR lookup).
    FastConstrainedI16 = 30,
    /// Non-extensible constrained `INTEGER` stored as `i32` (`lb = aux_idx as i16`, `range = type_id.0`, zero IR lookup).
    FastConstrainedI32 = 31,
    /// Fused mandatory bit-window run (`aux_idx` indexes `schema.bit_window_runs`).
    BitWindowRun = 32,
    /// `SEQUENCE OF <TableStruct>` stored as `&'a [Elem]` (`aux_idx` indexes `schema.seq_of_tables`).
    SeqOfTableStruct = 33,
    /// `SEQUENCE OF INTEGER (lb..ub)` using 6-ISA SIMD batch kernels (`aux_idx` indexes `schema.batch_ints`).
    BatchConstrainedInt = 34,
    /// table-mode `#[repr(C, u16)]` `CHOICE` enum (`aux_idx` indexes `schema.choices`).
    Choice = 35,
    /// table-mode `#[repr(C, u16)]` keyed `OpenTypeEnum` (`aux_idx` indexes `schema.ioc_tables`).
    KeyedOpenType = 36,
    /// Extensible `#[repr(C, u16)]` `ENUMERATED` with `UnknownExt(u32)` (`aux_idx` = `root_count`, 8B / align 4).
    FastExtEnum = 37,
    /// Non-extensible variable-length `BIT STRING (SIZE(lb..ub))` (`ub <= 8`) stored inline in `SmallBitString8`/`OptSmallBitString8` (`aux_idx = (lb << 8) | ub`).
    FastSmallBitsU8 = 38,
    /// Non-extensible variable-length `BIT STRING (SIZE(lb..ub))` (`9 <= ub <= 16`) stored inline in `SmallBitString16`/`OptSmallBitString16` (`aux_idx = (lb << 8) | ub`).
    FastSmallBitsU16 = 39,
    /// Non-extensible variable-length `BIT STRING (SIZE(lb..ub))` (`17 <= ub <= 32`) stored inline in `SmallBitString32`/`OptSmallBitString32` (`aux_idx = (lb << 8) | ub`).
    FastSmallBitsU32 = 40,
    /// Non-extensible variable-length `BIT STRING (SIZE(lb..ub))` (`33 <= ub <= 64`) stored inline in `SmallBitString64`/`OptSmallBitString64` (`aux_idx = (lb << 8) | ub`).
    FastSmallBitsU64 = 41,
}

impl FieldStorageKind {
    /// Converts a raw `u8` discriminant into a [`FieldStorageKind`].
    #[inline]
    pub const fn try_from_u8(raw: u8) -> Option<Self> {
        match raw {
            0 => Some(Self::Bool),
            1 => Some(Self::U8),
            2 => Some(Self::U16),
            3 => Some(Self::U32),
            4 => Some(Self::U64),
            5 => Some(Self::I8),
            6 => Some(Self::I16),
            7 => Some(Self::I32),
            8 => Some(Self::I64),
            9 => Some(Self::I128),
            10 => Some(Self::U128),
            11 => Some(Self::InlineBytes),
            12 => Some(Self::ByteSlice),
            13 => Some(Self::BitSlice),
            14 => Some(Self::StrSlice),
            15 => Some(Self::Null),
            16 => Some(Self::NestedStruct),
            17 => Some(Self::Custom),
            18 => Some(Self::OpenTypeSlice),
            19 => Some(Self::FastRootEnumU8),
            20 => Some(Self::FastRootEnumU16),
            21 => Some(Self::FastRootEnumU32),
            22 => Some(Self::FastFixedBitsU8),
            23 => Some(Self::FastFixedBitsU16),
            24 => Some(Self::FastFixedBitsU32),
            25 => Some(Self::FastFixedBitsU64),
            26 => Some(Self::FastConstrainedU8),
            27 => Some(Self::FastConstrainedU16),
            28 => Some(Self::FastConstrainedU32),
            29 => Some(Self::FastConstrainedI8),
            30 => Some(Self::FastConstrainedI16),
            31 => Some(Self::FastConstrainedI32),
            32 => Some(Self::BitWindowRun),
            33 => Some(Self::SeqOfTableStruct),
            34 => Some(Self::BatchConstrainedInt),
            35 => Some(Self::Choice),
            36 => Some(Self::KeyedOpenType),
            37 => Some(Self::FastExtEnum),
            38 => Some(Self::FastSmallBitsU8),
            39 => Some(Self::FastSmallBitsU16),
            40 => Some(Self::FastSmallBitsU32),
            41 => Some(Self::FastSmallBitsU64),
            _ => None,
        }
    }

    /// Returns the raw `u8` discriminant.
    #[inline]
    pub const fn as_u8(self) -> u8 {
        self as u8
    }
}

/// Bitflag constants for [`FieldLayoutEntry::flags`].
pub struct FieldLayoutFlags;

impl FieldLayoutFlags {
    /// Mandatory root field (no optional wrapper, no preamble bitmap bit).
    pub const NONE: u8 = 0;
    /// Field is `OPTIONAL`, occupying 1 bit in the root or group preamble bitmap.
    pub const OPTIONAL: u8 = 1 << 0;
    /// Field has a `DEFAULT`, occupying 1 bit in the root or group preamble bitmap.
    pub const HAS_DEFAULT: u8 = 1 << 1;
    /// Field is an extension addition after `...`.
    pub const EXT_ADDITION: u8 = 1 << 2;
    /// Mandatory member inside an `[[ ... ]]` extension addition group: occupies NO group preamble
    /// bit, yet is stored inside an optional wrapper in the parent struct.
    pub const EXT_GROUP_MANDATORY: u8 = 1 << 3;
    /// Bit shift for the 3-bit compact optional/reference representation in bits `4..=6`.
    pub const OPT_REPR_SHIFT: u8 = 4;
    /// Bit mask for the 3-bit compact optional/reference representation in bits `4..=6`.
    pub const OPT_REPR_MASK: u8 = 0b0111_0000;
    /// Bit 7 (`0x80`): presence is checked via offset-0 pointer non-null (`Option<&'a F>`,
    /// `OptSlice`, `OptStr`, `OptBitSlice`), enabling a single-instruction sign-bit test.
    pub const PTR_NICHE: u8 = 1 << 7;
    /// Default representation: `AsnOpt<F>` (when optional/ext-group) or inline `F` (when mandatory).
    pub const OPT_REPR_ASN_OPT: u8 = 0;
    /// 8-byte arena reference: `Option<&'a F>` (when optional/ext-group) or `&'a F` (when mandatory).
    pub const OPT_REPR_ARENA_REF: u8 = 1;
    /// 16-byte niche optional slice (`OptSlice<'a, T>` or `OptStr<'a>`, `ptr == null` = `None`).
    pub const OPT_REPR_NICHE_SLICE: u8 = 2;
    /// 16-byte niche optional bit slice (`OptBitSlice<'a>`, `ptr == null` = `None`).
    pub const OPT_REPR_NICHE_BIT_SLICE: u8 = 3;
    /// Inline optional variable-length bit string (`OptSmallBitString<T>`, `raw_len == 0` = `None`).
    pub const OPT_REPR_SMALL_BITS: u8 = 4;
    /// 1-byte optional single-variant unit enum flag (`OptUnitFlag<T>`, `0/1`, 0 wire bits).
    pub const OPT_REPR_UNIT_FLAG: u8 = 5;

    #[inline(always)]
    const fn ptr_niche_flag(opt_repr: u8) -> u8 {
        if opt_repr >= Self::OPT_REPR_ARENA_REF && opt_repr <= Self::OPT_REPR_NICHE_BIT_SLICE {
            Self::PTR_NICHE
        } else {
            0
        }
    }
}

/// Compact 16-byte `#[repr(C)]` field layout descriptor baked with `core::mem::offset_of!`.
#[repr(C)]
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct FieldLayoutEntry {
    /// Byte offset of the field (or of the optional wrapper if optional/default) within the
    /// enclosing `#[repr(C)]` struct.
    pub byte_offset: u32,
    /// Target UPER type descriptor index in `schema.ir.uper_types`.
    pub type_id: TypeId,
    /// Kind-specific auxiliary index:
    /// - [`FieldStorageKind::NestedStruct`]: index into `schema.structs`
    /// - [`FieldStorageKind::Custom`]: index into `schema.custom_meta`
    /// - [`FieldStorageKind::InlineBytes`]: exact fixed byte array length `N`
    /// - [`FieldStorageKind::FastSmallBitsU8`]..`U64`: `(lb << 8) | ub`
    pub aux_idx: u16,
    /// Relative byte offset of the inner `value` inside [`AsnOpt<F>`] (`AsnOpt::<F>::VALUE_OFFSET`)
    /// when `OPT_REPR_ASN_OPT` optional/ext-group; `0` for mandatory and compact niche wrappers.
    pub value_rel_offset: u16,
    /// Discriminant of [`FieldStorageKind`].
    pub storage_kind: u8,
    /// Bitflags from [`FieldLayoutFlags`].
    pub flags: u8,
    /// Expected `align_of::<F>()` of the inner Rust field type `F` (power of two).
    pub field_align: u8,
    /// Explicit zero padding for 16-byte size / 4-byte alignment.
    pub _pad: u8,
}

impl FieldLayoutEntry {
    /// Constructs a mandatory root field layout entry.
    #[inline]
    pub const fn mandatory(
        byte_offset: usize,
        type_id: TypeId,
        kind: FieldStorageKind,
        field_align: usize,
        aux_idx: u16,
    ) -> Self {
        Self {
            byte_offset: byte_offset as u32,
            type_id,
            aux_idx,
            value_rel_offset: 0,
            storage_kind: kind.as_u8(),
            flags: FieldLayoutFlags::NONE,
            field_align: field_align as u8,
            _pad: 0,
        }
    }

    /// Constructs a mandatory root field stored behind an 8-byte arena reference `&'a F`.
    #[inline]
    pub const fn mandatory_arena_ref(
        byte_offset: usize,
        type_id: TypeId,
        kind: FieldStorageKind,
        field_align: usize,
        aux_idx: u16,
    ) -> Self {
        Self {
            byte_offset: byte_offset as u32,
            type_id,
            aux_idx,
            value_rel_offset: 0,
            storage_kind: kind.as_u8(),
            flags: FieldLayoutFlags::PTR_NICHE
                | (FieldLayoutFlags::OPT_REPR_ARENA_REF << FieldLayoutFlags::OPT_REPR_SHIFT),
            field_align: field_align as u8,
            _pad: 0,
        }
    }

    /// Constructs an `OPTIONAL` root field layout entry wrapped in `AsnOpt<F>`.
    #[inline]
    pub const fn optional(
        byte_offset: usize,
        value_rel_offset: usize,
        type_id: TypeId,
        kind: FieldStorageKind,
        field_align: usize,
        aux_idx: u16,
    ) -> Self {
        Self {
            byte_offset: byte_offset as u32,
            type_id,
            aux_idx,
            value_rel_offset: value_rel_offset as u16,
            storage_kind: kind.as_u8(),
            flags: FieldLayoutFlags::OPTIONAL,
            field_align: field_align as u8,
            _pad: 0,
        }
    }

    /// Constructs an `OPTIONAL` root field layout entry using a compact niche/reference wrapper
    /// (`OPT_REPR_ARENA_REF` / `OPT_REPR_NICHE_SLICE` / `OPT_REPR_NICHE_BIT_SLICE` /
    /// `OPT_REPR_SMALL_BITS` / `OPT_REPR_UNIT_FLAG`).
    #[inline]
    pub const fn optional_compact(
        byte_offset: usize,
        type_id: TypeId,
        kind: FieldStorageKind,
        field_align: usize,
        aux_idx: u16,
        opt_repr: u8,
    ) -> Self {
        Self {
            byte_offset: byte_offset as u32,
            type_id,
            aux_idx,
            value_rel_offset: 0,
            storage_kind: kind.as_u8(),
            flags: FieldLayoutFlags::OPTIONAL
                | FieldLayoutFlags::ptr_niche_flag(opt_repr)
                | (opt_repr << FieldLayoutFlags::OPT_REPR_SHIFT),
            field_align: field_align as u8,
            _pad: 0,
        }
    }

    /// Constructs a mandatory member inside an `[[ ... ]]` extension addition group stored as `AsnOpt<F>`.
    #[inline]
    pub const fn ext_group_mandatory(
        byte_offset: usize,
        value_rel_offset: usize,
        type_id: TypeId,
        kind: FieldStorageKind,
        field_align: usize,
        aux_idx: u16,
    ) -> Self {
        Self {
            byte_offset: byte_offset as u32,
            type_id,
            aux_idx,
            value_rel_offset: value_rel_offset as u16,
            storage_kind: kind.as_u8(),
            flags: FieldLayoutFlags::EXT_ADDITION | FieldLayoutFlags::EXT_GROUP_MANDATORY,
            field_align: field_align as u8,
            _pad: 0,
        }
    }

    /// Constructs a mandatory member inside an `[[ ... ]]` extension addition group stored with a
    /// compact optional wrapper (`OPT_REPR_*`).
    #[inline]
    pub const fn ext_group_mandatory_compact(
        byte_offset: usize,
        type_id: TypeId,
        kind: FieldStorageKind,
        field_align: usize,
        aux_idx: u16,
        opt_repr: u8,
    ) -> Self {
        Self {
            byte_offset: byte_offset as u32,
            type_id,
            aux_idx,
            value_rel_offset: 0,
            storage_kind: kind.as_u8(),
            flags: FieldLayoutFlags::EXT_ADDITION
                | FieldLayoutFlags::EXT_GROUP_MANDATORY
                | FieldLayoutFlags::ptr_niche_flag(opt_repr)
                | (opt_repr << FieldLayoutFlags::OPT_REPR_SHIFT),
            field_align: field_align as u8,
            _pad: 0,
        }
    }

    /// Returns `true` if this field has a root or group preamble bitmap bit.
    #[inline(always)]
    pub const fn has_preamble_bit(&self) -> bool {
        (self.flags & (FieldLayoutFlags::OPTIONAL | FieldLayoutFlags::HAS_DEFAULT)) != 0
    }

    /// Returns `true` if this field is stored inside any optional wrapper (either `AsnOpt<F>` or a
    /// compact niche/reference/flag wrapper: optional/default or mandatory member of an extension
    /// addition group).
    #[inline(always)]
    pub const fn is_asn_opt_wrapped(&self) -> bool {
        (self.flags
            & (FieldLayoutFlags::OPTIONAL
                | FieldLayoutFlags::HAS_DEFAULT
                | FieldLayoutFlags::EXT_GROUP_MANDATORY))
            != 0
    }

    /// Extracts the 3-bit compact representation code (`FieldLayoutFlags::OPT_REPR_*`).
    #[inline(always)]
    pub const fn opt_repr(&self) -> u8 {
        (self.flags & FieldLayoutFlags::OPT_REPR_MASK) >> FieldLayoutFlags::OPT_REPR_SHIFT
    }

    /// Returns `true` if this field is stored behind an 8-byte arena reference (`Option<&'a F>` or `&'a F`).
    #[inline(always)]
    pub const fn is_arena_ref(&self) -> bool {
        self.opt_repr() == FieldLayoutFlags::OPT_REPR_ARENA_REF
    }

    /// Returns `true` if this field is stored in a 16-byte `OptSlice<'a, T>` / `OptStr<'a>`.
    #[inline(always)]
    pub const fn is_opt_niche_slice(&self) -> bool {
        self.opt_repr() == FieldLayoutFlags::OPT_REPR_NICHE_SLICE
    }

    /// Returns `true` if this field is stored in a 16-byte `OptBitSlice<'a>`.
    #[inline(always)]
    pub const fn is_opt_niche_bit_slice(&self) -> bool {
        self.opt_repr() == FieldLayoutFlags::OPT_REPR_NICHE_BIT_SLICE
    }

    /// Returns `true` if this field is stored in an inline `OptSmallBitString<T>`.
    #[inline(always)]
    pub const fn is_opt_small_bits(&self) -> bool {
        self.opt_repr() == FieldLayoutFlags::OPT_REPR_SMALL_BITS
    }

    /// Returns `true` if this field is stored in a 1-byte `OptUnitFlag<T>` (0 wire bits).
    #[inline(always)]
    pub const fn is_opt_unit_flag(&self) -> bool {
        self.opt_repr() == FieldLayoutFlags::OPT_REPR_UNIT_FLAG
    }

    /// Returns `true` if presence is determined by a non-null pointer at byte offset 0
    /// (`Option<&'a F>`, `OptSlice<'a, T>`, `OptStr<'a>`, `OptBitSlice<'a>`).
    #[inline(always)]
    pub const fn is_ptr_niche(&self) -> bool {
        (self.flags & FieldLayoutFlags::PTR_NICHE) != 0
    }

    /// Decodes [`Self::storage_kind`] into [`FieldStorageKind`].
    #[inline(always)]
    pub const fn kind(&self) -> Option<FieldStorageKind> {
        FieldStorageKind::try_from_u8(self.storage_kind)
    }
}

/// Sentinel [`StructLayout::ext_desc_idx`] indicating no known extension additions.
pub const NO_EXT_DESC: u16 = u16::MAX;

/// Bitflag constants for [`StructLayout::flags`].
pub struct StructLayoutFlags;

impl StructLayoutFlags {
    /// Non-extensible `SEQUENCE`.
    pub const NONE: u8 = 0;
    /// Extensible `SEQUENCE` (`...`, X.691 §19.1) — has a leading 1-bit extension marker.
    pub const EXTENSIBLE: u8 = 1 << 0;
    /// Every known extension addition/group field uses a 1-byte `0u8 = None` tag at offset 0 (`!is_ptr_niche()`).
    pub const ALL_EXT_BYTE_TAG: u8 = 1 << 1;
    /// All `ext_items` of `ext_desc_idx` occupy one contiguous range in `schema.fields`.
    pub const CONTIGUOUS_EXT_FIELDS: u8 = 1 << 2;
}

/// Compact 20-byte `#[repr(C)]` struct layout descriptor for a table-mode UPER `SEQUENCE`.
#[repr(C)]
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct StructLayout {
    /// Corresponding `UperTypeDesc` [`TypeId`] in `schema.ir.uper_types` (optional metadata).
    pub type_id: TypeId,
    /// Start index into `schema.fields`.
    pub fields_start: u32,
    /// Number of root fields in `schema.fields[fields_start .. fields_start + root_field_count]`.
    pub root_field_count: u16,
    /// Number of root `OPTIONAL`/`DEFAULT` preamble bitmap bits.
    pub preamble_bits: u16,
    /// Expected `core::mem::size_of::<T>()` of the Rust `#[repr(C)]` struct.
    pub struct_size: u16,
    /// Expected `core::mem::align_of::<T>()` of the Rust `#[repr(C)]` struct.
    pub struct_align: u8,
    /// Struct flags from [`StructLayoutFlags`].
    pub flags: u8,
    /// Index into `schema.struct_exts` for known extension additions, or [`NO_EXT_DESC`].
    pub ext_desc_idx: u16,
    /// Explicit zero padding for 20-byte size / 4-byte alignment.
    pub _pad: u16,
}

impl StructLayout {
    /// Returns `true` if this `SEQUENCE` has an extension marker `...` (X.691 §19.1).
    #[inline(always)]
    pub const fn is_extensible(&self) -> bool {
        (self.flags & StructLayoutFlags::EXTENSIBLE) != 0
    }

    /// Returns `true` if all known extension fields use a 1-byte presence tag at offset 0.
    #[inline(always)]
    pub const fn all_ext_byte_tag(&self) -> bool {
        (self.flags & StructLayoutFlags::ALL_EXT_BYTE_TAG) != 0
    }

    /// Returns `true` if all extension items form a single contiguous range in `schema.fields`.
    #[inline(always)]
    pub const fn has_contiguous_ext_fields(&self) -> bool {
        (self.flags & StructLayoutFlags::CONTIGUOUS_EXT_FIELDS) != 0
    }
}

const _: () = {
    assert!(mem::size_of::<FieldLayoutEntry>() == 16);
    assert!(mem::align_of::<FieldLayoutEntry>() == 4);
    assert!(mem::size_of::<StructLayout>() == 20);
    assert!(mem::align_of::<StructLayout>() == 4);
    assert!(AsnOpt::<u8>::PRESENT_OFFSET == 0);
};

/// Compact 4-byte `#[repr(C)]` metadata for one index-dispatched [`FieldStorageKind::Custom`]
/// field in pure `.rodata` (zero pointer relocations).
#[repr(C)]
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct CustomCodecMeta {
    /// Exact `size_of::<Field>()` in bytes (validated before invoking dispatch).
    pub field_size: u16,
    /// Exact `align_of::<Field>()` in bytes (must be a non-zero power of two; validated before
    /// invoking dispatch).
    pub field_align: u16,
}

const _: () = {
    assert!(mem::size_of::<CustomCodecMeta>() == 4);
    assert!(mem::align_of::<CustomCodecMeta>() == 2);
};

/// Single-entrypoint index-dispatched decode function for [`FieldStorageKind::Custom`] fields.
///
/// # Safety
/// - `dst` must be non-null, aligned to `custom_meta[idx].field_align`, and valid for
///   `custom_meta[idx].field_size` writable bytes for lifetime `'a`.
/// - On `Ok(())`, `dst` holds an initialized value of the concrete field type for `idx`.
/// - On `Err(_)`, `dst` must be left uninitialized with no leaked partial values.
pub type CustomDecodeDispatchFn = for<'a> unsafe fn(
    idx: u16,
    reader: &mut BitReader<'a>,
    arena: &mut BumpArena<'a>,
    dst: *mut u8,
) -> Result<(), CodecError>;

/// Single-entrypoint index-dispatched encode function for [`FieldStorageKind::Custom`] fields.
///
/// # Safety
/// - `src` must be non-null, aligned to `custom_meta[idx].field_align`, and point to an
///   initialized value of the concrete field type for `idx`.
pub type CustomEncodeDispatchFn = unsafe fn(
    idx: u16,
    writer: &mut BitWriter<'_>,
    predictor: &mut OpenTypeLenPredictor,
    src: *const u8,
) -> Result<(), CodecError>;

/// Bitflag constants for [`BitWindowSlot::flags`].
pub struct BitWindowSlotFlags;

impl BitWindowSlotFlags {
    /// No range check needed (exact power-of-two domain, `bool`, or fixed `BIT STRING`).
    pub const NONE: u8 = 0;
    /// Reject raw offsets `> max_raw` with [`CodecError::InvalidConstraint`] (or [`CodecError::InvalidEnumIndex`] when [`Self::IS_ENUM`] is also set).
    pub const CHECK_RANGE: u8 = 1 << 0;
    /// Slot encodes a non-extensible `ENUMERATED` discriminant; range failures report [`CodecError::InvalidEnumIndex`].
    pub const IS_ENUM: u8 = 1 << 1;
}

/// Scalar storage tag for [`BitWindowSlot::storage_kind`].
#[repr(u8)]
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum BitWindowSlotKind {
    /// `bool` scalar (1 byte).
    Bool = 0,
    /// `u8` scalar (1 byte).
    U8 = 1,
    /// `u16` scalar (2 bytes).
    U16 = 2,
    /// `u32` scalar (4 bytes).
    U32 = 3,
    /// `u64` scalar (8 bytes).
    U64 = 4,
    /// `i8` scalar (1 byte).
    I8 = 5,
    /// `i16` scalar (2 bytes).
    I16 = 6,
    /// `i32` scalar (4 bytes).
    I32 = 7,
    /// `i64` scalar (8 bytes).
    I64 = 8,
}

impl BitWindowSlotKind {
    /// Converts a raw `u8` discriminant into a [`BitWindowSlotKind`].
    #[inline]
    pub const fn try_from_u8(raw: u8) -> Option<Self> {
        match raw {
            0 => Some(Self::Bool),
            1 => Some(Self::U8),
            2 => Some(Self::U16),
            3 => Some(Self::U32),
            4 => Some(Self::U64),
            5 => Some(Self::I8),
            6 => Some(Self::I16),
            7 => Some(Self::I32),
            8 => Some(Self::I64),
            _ => None,
        }
    }

    /// Returns the raw `u8` discriminant.
    #[inline]
    pub const fn as_u8(self) -> u8 {
        self as u8
    }

    /// Returns `(size, align)` of the scalar slot storage type.
    #[inline]
    pub const fn size_align(self) -> (usize, usize) {
        match self {
            Self::Bool => (mem::size_of::<bool>(), mem::align_of::<bool>()),
            Self::U8 => (mem::size_of::<u8>(), mem::align_of::<u8>()),
            Self::U16 => (mem::size_of::<u16>(), mem::align_of::<u16>()),
            Self::U32 => (mem::size_of::<u32>(), mem::align_of::<u32>()),
            Self::U64 => (mem::size_of::<u64>(), mem::align_of::<u64>()),
            Self::I8 => (mem::size_of::<i8>(), mem::align_of::<i8>()),
            Self::I16 => (mem::size_of::<i16>(), mem::align_of::<i16>()),
            Self::I32 => (mem::size_of::<i32>(), mem::align_of::<i32>()),
            Self::I64 => (mem::size_of::<i64>(), mem::align_of::<i64>()),
        }
    }
}

/// 16-byte `#[repr(C)]` descriptor for one scalar field packed inside a [`BitWindowRunDesc`].
#[repr(C)]
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct BitWindowSlot {
    /// Byte offset relative to the `BitWindowRun` base pointer (`core::mem::offset_of!`).
    pub byte_offset: u32,
    /// Signed lower bound added on decode / subtracted on encode (`0` for `bool`, fixed bits, enums).
    pub lb: i32,
    /// Maximum valid raw unsigned offset (`range - 1`) when [`BitWindowSlotFlags::CHECK_RANGE`] is set.
    pub max_raw: u32,
    /// Right-shift from LSB of the `total_bits` big-endian window (`0..64`).
    pub bit_shift: u8,
    /// Field bit width (`0..=64`; `bit_shift + bit_width <= total_bits <= 64`).
    pub bit_width: u8,
    /// Discriminant of [`BitWindowSlotKind`].
    pub storage_kind: u8,
    /// Bitflags from [`BitWindowSlotFlags`].
    pub flags: u8,
}

/// 8-byte `#[repr(C)]` descriptor for a fused mandatory bit-window run (`1..=64` bits total).
#[repr(C)]
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct BitWindowRunDesc {
    /// Start index into [`UperTableSchema::bit_window_slots`].
    pub slots_start: u32,
    /// Number of scalar slots in this fused window.
    pub slot_count: u16,
    /// Total bit width read/written in a single `read_bits`/`write_bits` call (`1..=64`).
    pub total_bits: u8,
    /// Explicit zero padding.
    pub _pad: u8,
}

/// Bitflag constants for [`SeqOfTableDesc::flags`].
pub struct SeqOfTableFlags;

impl SeqOfTableFlags {
    /// Non-extensible, non-recursive `SEQUENCE OF <TableStruct>`.
    pub const NONE: u8 = 0;
    /// Extensible `SIZE(lb..ub, ...)` constraint (X.691 §20.4 / §11.9).
    pub const EXTENSIBLE: u8 = 1 << 0;
    /// Element is recursive — track nesting depth via `reader.enter_depth()`/`exit_depth()`.
    pub const ELEM_RECURSIVE: u8 = 1 << 1;
    /// Element is a table-mode `CHOICE` indexed by `elem_struct_idx` in `schema.choices` (instead of `schema.structs`).
    pub const IS_CHOICE: u8 = 1 << 2;
}

/// 12-byte `#[repr(C)]` descriptor for a `SEQUENCE OF <TableStruct | Choice>` stored as `&'a [Elem]`.
#[repr(C)]
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct SeqOfTableDesc {
    /// Index into [`UperTableSchema::structs`] (or [`UperTableSchema::choices`] when [`SeqOfTableFlags::IS_CHOICE`]).
    pub elem_struct_idx: u16,
    /// Bitflags from [`SeqOfTableFlags`].
    pub flags: u8,
    /// Explicit zero padding.
    pub _pad: u8,
    /// Lower bound of `SIZE(lb..ub)` (`0` if unconstrained).
    pub lb: u32,
    /// Upper bound of `SIZE(lb..ub)` (`u32::MAX` if unconstrained or `MAX`).
    pub ub: u32,
}

/// Element scalar kind for [`BatchIntDesc::elem_kind`].
#[repr(u8)]
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum BatchIntElemKind {
    /// `&'a [u8]` via `decode_batch_constrained_u8` / `encode_batch_constrained_u8`.
    U8 = 0,
    /// `&'a [u16]` via `decode_batch_constrained_u16` / `encode_batch_constrained_u16`.
    U16 = 1,
    /// `&'a [i8]` via `u8` batch kernel with signed offset shift.
    I8 = 2,
    /// `&'a [i16]` via `u16` batch kernel with signed offset shift.
    I16 = 3,
    /// `&'a [bool]` or transparent 1-byte `#[repr(C)]` single-`bool` wrapper struct slice
    /// via 6-ISA `decode_batch_bool_bytes` / `encode_batch_bool_bytes`.
    Bool = 4,
}

impl BatchIntElemKind {
    /// Converts a raw `u8` discriminant into a [`BatchIntElemKind`].
    #[inline]
    pub const fn try_from_u8(raw: u8) -> Option<Self> {
        match raw {
            0 => Some(Self::U8),
            1 => Some(Self::U16),
            2 => Some(Self::I8),
            3 => Some(Self::I16),
            4 => Some(Self::Bool),
            _ => None,
        }
    }

    /// Returns the raw `u8` discriminant.
    #[inline]
    pub const fn as_u8(self) -> u8 {
        self as u8
    }
}

/// Bitflag constants for [`BatchIntDesc::flags`].
pub struct BatchIntFlags;

impl BatchIntFlags {
    /// Non-extensible `SIZE(size_lb..size_ub)` constraint.
    pub const NONE: u8 = 0;
    /// Extensible `SIZE(size_lb..size_ub, ...)` constraint.
    pub const SIZE_EXTENSIBLE: u8 = 1 << 0;
}

/// 20-byte `#[repr(C)]` descriptor for UPER `SEQUENCE OF INTEGER (lb..ub)` accelerated by
/// 6-ISA `vasn_simd` batch unpack/pack kernels.
#[repr(C)]
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct BatchIntDesc {
    /// Element integer lower bound `lb`.
    pub lb: i32,
    /// Element integer upper bound `ub` (`lb <= ub`, `range = ub - lb + 1`).
    pub ub: i32,
    /// Container `SIZE` lower bound (`0` if unconstrained).
    pub size_lb: u32,
    /// Container `SIZE` upper bound (`u32::MAX` if unconstrained or `MAX`).
    pub size_ub: u32,
    /// Element bit width (`0..=16`).
    pub elem_bits: u8,
    /// Discriminant of [`BatchIntElemKind`] (`0=u8, 1=u16, 2=i8, 3=i16`).
    pub elem_kind: u8,
    /// Bitflags from [`BatchIntFlags`].
    pub flags: u8,
    /// Explicit zero padding.
    pub _pad: u8,
}

/// Bitflag constants for [`ExtItemDesc::flags`].
pub struct ExtItemFlags;

impl ExtItemFlags {
    /// Standalone extension addition (`field_count == 1`, `preamble_bits == 0`).
    pub const NONE: u8 = 0;
    /// X.680 `[[ ... ]]` extension addition group (`field_count >= 1`, internal `preamble_bits`).
    pub const IS_GROUP: u8 = 1 << 0;
}

/// 8-byte `#[repr(C)]` descriptor for one known extension addition (standalone or `[[ ... ]]` group).
#[repr(C)]
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct ExtItemDesc {
    /// Start index into [`UperTableSchema::fields`].
    pub fields_start: u32,
    /// Number of fields in this item (`1` for standalone, `>= 1` for `IS_GROUP`).
    pub field_count: u16,
    /// Number of `OPTIONAL`/`DEFAULT` members inside an `IS_GROUP` (`0` for standalone).
    pub preamble_bits: u8,
    /// Bitflags from [`ExtItemFlags`].
    pub flags: u8,
}

/// 8-byte `#[repr(C)]` descriptor listing all known extension items of an extensible `SEQUENCE`.
#[repr(C)]
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct StructExtDesc {
    /// Start index into [`UperTableSchema::ext_items`].
    pub items_start: u32,
    /// Number of known extension items in canonical X.691 §19.7 order.
    pub item_count: u16,
    /// Byte offset of the first extension field inside the `#[repr(C)]` struct when all extension
    /// fields occupy a contiguous tail `ext_tail_offset..struct_size` whose `None` representation
    /// is all-zero; `u16::MAX` falls back to per-field `write_opt_none_unchecked`.
    pub ext_tail_offset: u16,
}

/// `#[repr(C)]` payload layout of a `CHOICE`'s `UnknownExt { index: u64, raw: &'a [u8] }` variant.
#[repr(C)]
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct ChoiceUnknownExtPayload<'a> {
    /// Extension addition index decoded via normally-small non-negative integer (X.691 §23.8).
    pub index: u64,
    /// Raw open-type payload bytes for lossless round-trip re-encoding.
    pub raw: &'a [u8],
}

/// `#[repr(C)]` layout matching a `#[repr(C, u16)]` `CHOICE`'s `UnknownExt` variant when
/// `align_of::<Choice>() == align_of::<ChoiceUnknownExtPayload>()`.
#[repr(C)]
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct ChoiceUnknownExtRepr<'a> {
    /// `u16` enum discriminant (`root_count + ext_count`).
    pub _tag: u16,
    /// Extension addition index.
    pub index: u64,
    /// Raw open-type payload bytes.
    pub raw: &'a [u8],
}

/// Bitflag constants for [`ChoiceLayout::flags`].
pub struct ChoiceLayoutFlags;

impl ChoiceLayoutFlags {
    /// Non-extensible, non-recursive `CHOICE`.
    pub const NONE: u8 = 0;
    /// Extensible `CHOICE` (`...`, X.691 §23.5) with `UnknownExt { index: u64, raw: &'a [u8] }` at `root_count + ext_count`.
    pub const EXTENSIBLE: u8 = 1 << 0;
    /// Recursive `CHOICE` — track nesting depth via `reader.enter_depth()`/`exit_depth()`.
    pub const IS_RECURSIVE: u8 = 1 << 1;
}

/// Compact 12-byte `#[repr(C)]` layout descriptor for a table-mode `#[repr(C, u16)]` `CHOICE`.
#[repr(C)]
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct ChoiceLayout {
    /// Start index into [`UperTableSchema::fields`] (`root_count + ext_count` variant entries).
    pub variants_start: u32,
    /// Number of root alternatives (`0..root_count`).
    pub root_count: u16,
    /// Number of known extension alternatives (`root_count..root_count + ext_count`).
    pub ext_count: u16,
    /// Exact `core::mem::size_of::<Choice>()` in bytes.
    pub choice_size: u16,
    /// Exact `core::mem::align_of::<Choice>()` in bytes (also the RFC 2195 payload base offset).
    pub choice_align: u8,
    /// Bitflags from [`ChoiceLayoutFlags`].
    pub flags: u8,
}

impl ChoiceLayout {
    /// Returns `true` if this `CHOICE` has an extension marker `...` (X.691 §23.5).
    #[inline]
    pub const fn is_extensible(&self) -> bool {
        (self.flags & ChoiceLayoutFlags::EXTENSIBLE) != 0
    }
}

/// `#[repr(C)]` payload layout of a keyed `OpenTypeEnum`'s `Unknown { key: i64, raw: &'a [u8] }` variant.
#[repr(C)]
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct OpenTypeUnknownPayload<'a> {
    /// Sibling IOC key value (converted to `i64`).
    pub key: i64,
    /// Raw open-type payload bytes for lossless round-trip re-encoding.
    pub raw: &'a [u8],
}

/// `#[repr(C)]` layout matching a `#[repr(C, u16)]` `OpenTypeEnum`'s `Unknown` variant when
/// `align_of::<OpenTypeEnum>() == align_of::<OpenTypeUnknownPayload>()`.
#[repr(C)]
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct OpenTypeUnknownRepr<'a> {
    /// `u16` enum discriminant (`entry_count`).
    pub _tag: u16,
    /// Sibling IOC key value.
    pub key: i64,
    /// Raw open-type payload bytes.
    pub raw: &'a [u8],
}

/// Sibling IOC key scalar kind for [`IocTableLayout::key_kind`].
#[repr(u8)]
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum IocKeyKind {
    /// Sibling key stored as `u8`.
    U8 = 0,
    /// Sibling key stored as `u16`.
    U16 = 1,
    /// Sibling key stored as `u32`.
    U32 = 2,
    /// Sibling key stored as `i64`.
    I64 = 3,
    /// Sibling key stored as `u64`.
    U64 = 4,
    /// Sibling key stored as `i8`.
    I8 = 5,
    /// Sibling key stored as `i16`.
    I16 = 6,
    /// Sibling key stored as `i32`.
    I32 = 7,
}

impl IocKeyKind {
    /// Converts a raw `u8` discriminant into an [`IocKeyKind`].
    #[inline]
    pub const fn try_from_u8(raw: u8) -> Option<Self> {
        match raw {
            0 => Some(Self::U8),
            1 => Some(Self::U16),
            2 => Some(Self::U32),
            3 => Some(Self::I64),
            4 => Some(Self::U64),
            5 => Some(Self::I8),
            6 => Some(Self::I16),
            7 => Some(Self::I32),
            _ => None,
        }
    }

    /// Returns the raw `u8` discriminant.
    #[inline]
    pub const fn as_u8(self) -> u8 {
        self as u8
    }

    /// Returns `(size, align)` of the sibling key scalar type.
    #[inline]
    pub const fn size_align(self) -> (usize, usize) {
        match self {
            Self::U8 => (mem::size_of::<u8>(), mem::align_of::<u8>()),
            Self::U16 => (mem::size_of::<u16>(), mem::align_of::<u16>()),
            Self::U32 => (mem::size_of::<u32>(), mem::align_of::<u32>()),
            Self::I64 => (mem::size_of::<i64>(), mem::align_of::<i64>()),
            Self::U64 => (mem::size_of::<u64>(), mem::align_of::<u64>()),
            Self::I8 => (mem::size_of::<i8>(), mem::align_of::<i8>()),
            Self::I16 => (mem::size_of::<i16>(), mem::align_of::<i16>()),
            Self::I32 => (mem::size_of::<i32>(), mem::align_of::<i32>()),
        }
    }
}

/// Bitflag constants for [`IocTableLayout::flags`].
pub struct IocTableFlags;

impl IocTableFlags {
    /// Default: sorted `u16` keys in `schema.ioc_keys_u16` searched via 6-ISA `find_u16_sorted`;
    /// enum alignment equals `align_of::<OpenTypeUnknownPayload>()`.
    pub const NONE: u8 = 0;
    /// Sorted `i64` keys in `schema.ioc_keys_i64` searched via binary search.
    pub const KEYS_I64: u8 = 1 << 0;
    /// Set when the target `#[repr(C, u16)]` `OpenTypeEnum` has `align_of == 16` (e.g. contains `i128`/`u128`).
    pub const ALIGN_16: u8 = 1 << 1;
}

/// Compact 16-byte `#[repr(C)]` layout descriptor for a table-mode `#[repr(C, u16)]` keyed `OpenTypeEnum`.
#[repr(C)]
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct IocTableLayout {
    /// Start index into `schema.ioc_keys_u16` (default) or `schema.ioc_keys_i64` (`KEYS_I64`).
    pub keys_start: u32,
    /// Start index into `schema.fields` (`entry_count` variant entries in sorted key order).
    pub variants_start: u32,
    /// Number of known IOC entries (`0..entry_count`; `Unknown` sits at tag `entry_count`).
    pub entry_count: u16,
    /// Byte offset of the sibling key field within the enclosing `SEQUENCE` struct.
    pub key_offset: u16,
    /// Exact `core::mem::size_of::<OpenTypeEnum>()` in bytes.
    pub enum_size: u16,
    /// Discriminant of [`IocKeyKind`].
    pub key_kind: u8,
    /// Bitflags from [`IocTableFlags`].
    pub flags: u8,
}

impl IocTableLayout {
    /// Returns the RFC 2195 payload base alignment/offset for this `#[repr(C, u16)]` `OpenTypeEnum`.
    #[inline]
    pub const fn enum_align(&self) -> usize {
        if (self.flags & IocTableFlags::ALIGN_16) != 0 {
            16
        } else {
            mem::align_of::<OpenTypeUnknownPayload<'static>>()
        }
    }
}

const _: () = {
    assert!(mem::size_of::<BitWindowSlot>() == 16);
    assert!(mem::align_of::<BitWindowSlot>() == 4);
    assert!(mem::size_of::<BitWindowRunDesc>() == 8);
    assert!(mem::align_of::<BitWindowRunDesc>() == 4);
    assert!(mem::size_of::<SeqOfTableDesc>() == 12);
    assert!(mem::align_of::<SeqOfTableDesc>() == 4);
    assert!(mem::size_of::<BatchIntDesc>() == 20);
    assert!(mem::align_of::<BatchIntDesc>() == 4);
    assert!(mem::size_of::<ExtItemDesc>() == 8);
    assert!(mem::align_of::<ExtItemDesc>() == 4);
    assert!(mem::size_of::<StructExtDesc>() == 8);
    assert!(mem::align_of::<StructExtDesc>() == 4);
    assert!(mem::size_of::<ChoiceLayout>() == 12);
    assert!(mem::align_of::<ChoiceLayout>() == 4);
    assert!(mem::size_of::<IocTableLayout>() == 16);
    assert!(mem::align_of::<IocTableLayout>() == 4);
    assert!(
        mem::offset_of!(ChoiceUnknownExtRepr<'static>, index)
            == mem::align_of::<ChoiceUnknownExtPayload<'static>>()
    );
    assert!(
        mem::offset_of!(ChoiceUnknownExtRepr<'static>, raw)
            == mem::align_of::<ChoiceUnknownExtPayload<'static>>()
                + mem::offset_of!(ChoiceUnknownExtPayload<'static>, raw)
    );
    assert!(
        mem::offset_of!(OpenTypeUnknownRepr<'static>, key)
            == mem::align_of::<OpenTypeUnknownPayload<'static>>()
    );
    assert!(
        mem::offset_of!(OpenTypeUnknownRepr<'static>, raw)
            == mem::align_of::<OpenTypeUnknownPayload<'static>>()
                + mem::offset_of!(OpenTypeUnknownPayload<'static>, raw)
    );
};

/// Complete static schema binding [`IrTables`] to table-mode `#[repr(C)]` UPER struct/CHOICE/IOC layouts.
#[derive(Copy, Clone)]
pub struct UperTableSchema<'s> {
    /// Compiled `vasn-ir` tables (`uper_types`, `wide_ranges`, `alphabets`, etc.).
    pub ir: IrTables<'s>,
    /// table-mode `#[repr(C)]` `SEQUENCE` layout descriptors.
    pub structs: &'s [StructLayout],
    /// Flat field layout descriptors referenced by [`StructLayout::fields_start`], [`ExtItemDesc::fields_start`],
    /// [`ChoiceLayout::variants_start`], and [`IocTableLayout::variants_start`].
    pub fields: &'s [FieldLayoutEntry],
    /// Compact 4-byte metadata table indexed by [`FieldLayoutEntry::aux_idx`] for `Custom` fields.
    pub custom_meta: &'s [CustomCodecMeta],
    /// Optional single-entrypoint index-dispatched decode function for `Custom` fields.
    pub custom_decode_dispatch: Option<CustomDecodeDispatchFn>,
    /// Optional single-entrypoint index-dispatched encode function for `Custom` fields.
    pub custom_encode_dispatch: Option<CustomEncodeDispatchFn>,
    /// Fused mandatory bit-window run descriptors indexed by `FieldStorageKind::BitWindowRun`.
    pub bit_window_runs: &'s [BitWindowRunDesc],
    /// Flat scalar slot table sliced by [`BitWindowRunDesc::slots_start`].
    pub bit_window_slots: &'s [BitWindowSlot],
    /// `SEQUENCE OF <TableStruct | Choice>` descriptors indexed by `FieldStorageKind::SeqOfTableStruct`.
    pub seq_of_tables: &'s [SeqOfTableDesc],
    /// SIMD batch constrained integer descriptors indexed by `FieldStorageKind::BatchConstrainedInt`.
    pub batch_ints: &'s [BatchIntDesc],
    /// Known extension descriptor table indexed by [`StructLayout::ext_desc_idx`].
    pub struct_exts: &'s [StructExtDesc],
    /// Known extension item descriptors sliced by [`StructExtDesc::items_start`].
    pub ext_items: &'s [ExtItemDesc],
    /// table-mode `#[repr(C, u16)]` `CHOICE` layout descriptors indexed by `FieldStorageKind::Choice`.
    pub choices: &'s [ChoiceLayout],
    /// table-mode `#[repr(C, u16)]` keyed `OpenTypeEnum` descriptors indexed by `FieldStorageKind::KeyedOpenType`.
    pub ioc_tables: &'s [IocTableLayout],
    /// Sorted `u16` IOC key slices searched via 6-ISA `vasn_simd::ops::ioc_u16::find_u16_sorted`.
    pub ioc_keys_u16: &'s [u16],
    /// Sorted `i64` IOC key slices searched via binary search when [`IocTableFlags::KEYS_I64`] is set.
    pub ioc_keys_i64: &'s [i64],
}


/// Computes `(size, align)` of the inner Rust field storage for `field`.
pub(super) fn field_inner_size_align(
    field: &FieldLayoutEntry,
    schema: &UperTableSchema<'_>,
) -> Result<(usize, usize), CodecError> {
    let kind = field.kind().ok_or(CodecError::InvalidLayout)?;
    let (size, align) = match kind {
        FieldStorageKind::Bool => (mem::size_of::<bool>(), mem::align_of::<bool>()),
        FieldStorageKind::U8
        | FieldStorageKind::FastRootEnumU8
        | FieldStorageKind::FastFixedBitsU8
        | FieldStorageKind::FastConstrainedU8 => (mem::size_of::<u8>(), mem::align_of::<u8>()),
        FieldStorageKind::U16
        | FieldStorageKind::FastRootEnumU16
        | FieldStorageKind::FastFixedBitsU16
        | FieldStorageKind::FastConstrainedU16 => (mem::size_of::<u16>(), mem::align_of::<u16>()),
        FieldStorageKind::U32
        | FieldStorageKind::FastRootEnumU32
        | FieldStorageKind::FastFixedBitsU32
        | FieldStorageKind::FastConstrainedU32 => (mem::size_of::<u32>(), mem::align_of::<u32>()),
        FieldStorageKind::U64 | FieldStorageKind::FastFixedBitsU64 => {
            (mem::size_of::<u64>(), mem::align_of::<u64>())
        }
        FieldStorageKind::I8 | FieldStorageKind::FastConstrainedI8 => {
            (mem::size_of::<i8>(), mem::align_of::<i8>())
        }
        FieldStorageKind::I16 | FieldStorageKind::FastConstrainedI16 => {
            (mem::size_of::<i16>(), mem::align_of::<i16>())
        }
        FieldStorageKind::I32 | FieldStorageKind::FastConstrainedI32 => {
            (mem::size_of::<i32>(), mem::align_of::<i32>())
        }
        FieldStorageKind::I64 => (mem::size_of::<i64>(), mem::align_of::<i64>()),
        FieldStorageKind::I128 => (mem::size_of::<i128>(), mem::align_of::<i128>()),
        FieldStorageKind::U128 => (mem::size_of::<u128>(), mem::align_of::<u128>()),
        FieldStorageKind::InlineBytes => (field.aux_idx as usize, 1),
        FieldStorageKind::ByteSlice
        | FieldStorageKind::OpenTypeSlice
        | FieldStorageKind::SeqOfTableStruct
        | FieldStorageKind::BatchConstrainedInt => {
            (mem::size_of::<&[u8]>(), mem::align_of::<&[u8]>())
        }
        FieldStorageKind::BitSlice => (
            mem::size_of::<BitSlice<'_>>(),
            mem::align_of::<BitSlice<'_>>(),
        ),
        FieldStorageKind::StrSlice => (mem::size_of::<&str>(), mem::align_of::<&str>()),
        FieldStorageKind::Null | FieldStorageKind::BitWindowRun => (0, 1),
        FieldStorageKind::NestedStruct => {
            let nested = schema
                .structs
                .get(field.aux_idx as usize)
                .ok_or(CodecError::InvalidLayout)?;
            (nested.struct_size as usize, nested.struct_align as usize)
        }
        FieldStorageKind::Custom => {
            let meta = schema
                .custom_meta
                .get(field.aux_idx as usize)
                .ok_or(CodecError::InvalidLayout)?;
            (meta.field_size as usize, meta.field_align as usize)
        }
        FieldStorageKind::Choice => {
            let choice = schema
                .choices
                .get(field.aux_idx as usize)
                .ok_or(CodecError::InvalidLayout)?;
            (choice.choice_size as usize, choice.choice_align as usize)
        }
        FieldStorageKind::KeyedOpenType => {
            let ioc = schema
                .ioc_tables
                .get(field.aux_idx as usize)
                .ok_or(CodecError::InvalidLayout)?;
            (ioc.enum_size as usize, ioc.enum_align())
        }
        FieldStorageKind::FastExtEnum => (8, 4),
        FieldStorageKind::FastSmallBitsU8 => (
            mem::size_of::<SmallBitString8>(),
            mem::align_of::<SmallBitString8>(),
        ),
        FieldStorageKind::FastSmallBitsU16 => (
            mem::size_of::<SmallBitString16>(),
            mem::align_of::<SmallBitString16>(),
        ),
        FieldStorageKind::FastSmallBitsU32 => (
            mem::size_of::<SmallBitString32>(),
            mem::align_of::<SmallBitString32>(),
        ),
        FieldStorageKind::FastSmallBitsU64 => (
            mem::size_of::<SmallBitString64>(),
            mem::align_of::<SmallBitString64>(),
        ),
    };
    if !align.is_power_of_two() {
        return Err(CodecError::InvalidLayout);
    }
    if field.field_align != 0 && (field.field_align as usize) != align {
        return Err(CodecError::InvalidLayout);
    }
    Ok((size, align))
}

/// Validates and computes `(present_offset, value_offset)` for `field` within `layout`.
pub(super) fn validate_field_offsets(
    layout: &StructLayout,
    field: &FieldLayoutEntry,
    schema: &UperTableSchema<'_>,
) -> Result<(usize, usize), CodecError> {
    let struct_size = layout.struct_size as usize;
    let struct_align = layout.struct_align as usize;
    if !struct_align.is_power_of_two() {
        return Err(CodecError::InvalidLayout);
    }
    let (inner_size, inner_align) = field_inner_size_align(field, schema)?;
    let base_off = field.byte_offset as usize;
    let opt_repr = field.opt_repr();

    if (field.is_asn_opt_wrapped() || opt_repr != FieldLayoutFlags::OPT_REPR_ASN_OPT)
        && field.kind() == Some(FieldStorageKind::BitWindowRun)
    {
        return Err(CodecError::InvalidLayout);
    }

    match opt_repr {
        FieldLayoutFlags::OPT_REPR_ARENA_REF => {
            let slot_size = mem::size_of::<*const u8>();
            let slot_align = mem::align_of::<*const u8>();
            if slot_align > struct_align || (base_off & (slot_align - 1)) != 0 {
                return Err(CodecError::InvalidLayout);
            }
            let end = base_off.checked_add(slot_size).ok_or(CodecError::InvalidLayout)?;
            if end > struct_size {
                return Err(CodecError::InvalidLayout);
            }
            Ok((base_off, base_off))
        }
        FieldLayoutFlags::OPT_REPR_NICHE_SLICE => {
            if !field.is_asn_opt_wrapped() {
                return Err(CodecError::InvalidLayout);
            }
            let slot_size = mem::size_of::<OptSlice<'static, u8>>();
            let slot_align = mem::align_of::<OptSlice<'static, u8>>();
            if slot_align > struct_align || (base_off & (slot_align - 1)) != 0 {
                return Err(CodecError::InvalidLayout);
            }
            let end = base_off.checked_add(slot_size).ok_or(CodecError::InvalidLayout)?;
            if end > struct_size {
                return Err(CodecError::InvalidLayout);
            }
            Ok((base_off, base_off))
        }
        FieldLayoutFlags::OPT_REPR_NICHE_BIT_SLICE => {
            if !field.is_asn_opt_wrapped() {
                return Err(CodecError::InvalidLayout);
            }
            let slot_size = mem::size_of::<OptBitSlice<'static>>();
            let slot_align = mem::align_of::<OptBitSlice<'static>>();
            if slot_align > struct_align || (base_off & (slot_align - 1)) != 0 {
                return Err(CodecError::InvalidLayout);
            }
            let end = base_off.checked_add(slot_size).ok_or(CodecError::InvalidLayout)?;
            if end > struct_size {
                return Err(CodecError::InvalidLayout);
            }
            Ok((base_off, base_off))
        }
        FieldLayoutFlags::OPT_REPR_SMALL_BITS => {
            if !field.is_asn_opt_wrapped()
                || !matches!(
                    field.kind(),
                    Some(
                        FieldStorageKind::FastSmallBitsU8
                            | FieldStorageKind::FastSmallBitsU16
                            | FieldStorageKind::FastSmallBitsU32
                            | FieldStorageKind::FastSmallBitsU64
                    )
                )
            {
                return Err(CodecError::InvalidLayout);
            }
            if inner_align > struct_align || (base_off & (inner_align - 1)) != 0 {
                return Err(CodecError::InvalidLayout);
            }
            let end = base_off.checked_add(inner_size).ok_or(CodecError::InvalidLayout)?;
            if end > struct_size {
                return Err(CodecError::InvalidLayout);
            }
            Ok((base_off, base_off))
        }
        FieldLayoutFlags::OPT_REPR_UNIT_FLAG => {
            if !field.is_asn_opt_wrapped() {
                return Err(CodecError::InvalidLayout);
            }
            if base_off >= struct_size {
                return Err(CodecError::InvalidLayout);
            }
            Ok((base_off, base_off))
        }
        FieldLayoutFlags::OPT_REPR_ASN_OPT => {
            if inner_align > struct_align {
                return Err(CodecError::InvalidLayout);
            }
            let val_off = if field.is_asn_opt_wrapped() {
                // `AsnOpt<F>` (`#[repr(C, u8)]`) stores its `0u8`/`1u8` discriminant at relative offset 0
                // (size 1), so `value` MUST reside at a strictly non-zero relative offset (`>= 1`).
                if base_off >= struct_size || field.value_rel_offset == 0 {
                    return Err(CodecError::InvalidLayout);
                }
                base_off
                    .checked_add(field.value_rel_offset as usize)
                    .ok_or(CodecError::InvalidLayout)?
            } else {
                base_off
            };

            if (val_off & (inner_align - 1)) != 0 {
                return Err(CodecError::InvalidLayout);
            }
            let val_end = val_off
                .checked_add(inner_size)
                .ok_or(CodecError::InvalidLayout)?;
            if val_end > struct_size {
                return Err(CodecError::InvalidLayout);
            }
            Ok((base_off, val_off))
        }
        _ => Err(CodecError::InvalidLayout),
    }
}

/// Resolves `TypeKind::Alias` chains up to 16 hops and returns the concrete [`UperTypeDesc`].
#[inline]
pub(super) fn resolve_uper_desc<'s>(
    ir: &IrTables<'s>,
    mut type_id: TypeId,
) -> Result<&'s UperTypeDesc, CodecError> {
    for _ in 0..16 {
        let desc = ir.uper_type(type_id).ok_or(CodecError::InvalidLayout)?;
        if desc.type_kind() == Some(TypeKind::Alias) {
            type_id = TypeId::new(desc.payload_start);
        } else {
            return Ok(desc);
        }
    }
    Err(CodecError::DepthExceeded)
}


/// Helper to read a typed value from a raw `*const u8` pointer inside a [`CustomEncodeDispatchFn`].
///
/// # Safety
/// `src` must be properly aligned and point to an initialized value of type `T`.
#[inline]
pub unsafe fn custom_read_ref<'a, T>(src: *const u8) -> &'a T {
    // SAFETY: Caller guarantees `src` is properly aligned and points to an initialized `T`.
    unsafe { &*src.cast::<T>() }
}

/// Helper to write a typed value into a raw `*mut u8` pointer inside a [`CustomDecodeDispatchFn`].
///
/// # Safety
/// `dst` must be properly aligned and point to writable storage for type `T`.
#[inline]
pub unsafe fn custom_write<T>(dst: *mut u8, val: T) {
    // SAFETY: Caller guarantees `dst` is properly aligned and writable for `T`.
    unsafe { ptr::write(dst.cast::<T>(), val) };
}

// ===========================================================================
// Stage 3A: Trusted Zero-Validation Fast Table VM & Micro-Op Kernels
// ===========================================================================

