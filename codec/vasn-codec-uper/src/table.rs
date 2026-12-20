//! Independent UPER Tier 0 `#[repr(C)]` `offset_of!` shared table engine.
//!
//! Executes cold/rare UPER `SEQUENCE` structs directly from compact 16-byte static layout tables
//! ([`StructLayout`] + [`FieldLayoutEntry`]) paired with [`vasn_ir::IrTables`] — eliminating
//! per-type generated codec functions on cold paths while preserving 100% zero-allocation
//! `#![no_std]` execution (`AGENTS.md §3.2`, `§4.1`).
//!
//! Strictly UPER-only: contains ZERO APER octet-alignment branches.

use core::mem::{self, MaybeUninit};
use core::ptr;
use core::slice;

use vasn_ir::{
    AlphabetId, IrTables, NO_PAYLOAD, TypeId, TypeKind, UperRegime, UperTypeDesc, WideRangeId,
};
use vasn_simd::ops::ioc_u16::find_u16_sorted;
use vasn_simd::{
    AsnOpt, BitReader, BitSlice, BitWriter, BumpArena, CodecError, MAX_NESTING_DEPTH,
    OpenTypeLenPredictor,
};

use crate::primitives::{
    EnumIndex, KnownMultiplierKind, LengthDeterminant, decode_batch_constrained_u8,
    decode_batch_constrained_u16, decode_bit_string_fixed_u64, decode_bit_string_fixed_u128,
    decode_bit_string_slice, decode_bool, decode_constrained_int, decode_custom_alphabet_string,
    decode_enumerated, decode_known_multiplier_string, decode_length_constrained,
    decode_length_unconstrained, decode_normally_small_length, decode_normally_small_nonneg_int,
    decode_octet_string_slice, decode_open_type_slice, decode_semi_constrained_int_i128,
    decode_unconstrained_int_i128, decode_utf8_string, decode_wide_constrained_int,
    encode_batch_constrained_u8, encode_batch_constrained_u16, encode_bit_string_fixed_u64,
    encode_bit_string_fixed_u128, encode_bit_string_slice, encode_bool, encode_constrained_int,
    encode_custom_alphabet_string, encode_enumerated, encode_extensible_int,
    encode_known_multiplier_string, encode_length_constrained, encode_length_unconstrained,
    encode_normally_small_length, encode_normally_small_nonneg_int, encode_octet_string_slice,
    encode_open_type_empty, encode_open_type_predicted_dyn, encode_open_type_raw,
    encode_semi_constrained_int_i128, encode_unconstrained_int_i128, encode_utf8_string,
    encode_wide_constrained_int, skip_open_type, skip_unknown_extensions,
};

/// Rust in-memory field storage kind inside a `#[repr(C)]` Tier 0 UPER `SEQUENCE` struct.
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
    /// Nested Tier 0 `#[repr(C)]` `SEQUENCE` struct (index into `schema.structs` in `aux_idx`).
    NestedStruct = 16,
    /// Custom codec callback in `schema.custom_codecs[aux_idx]` (for `CHOICE`, `SEQUENCE OF`,
    /// typed `OpenType`, `FixedVec`, etc.).
    Custom = 17,
    /// Full [`EnumIndex`] (root or extension `ENUMERATED` value).
    EnumIndex = 18,
    /// Open Type (`OPEN TYPE`) raw payload stored as `&'a [u8]`.
    OpenTypeSlice = 19,
    /// Non-extensible `ENUMERATED` stored as `u8` (`root_count = aux_idx`, zero IR lookup).
    FastRootEnumU8 = 20,
    /// Non-extensible `ENUMERATED` stored as `u16` (`root_count = aux_idx`, zero IR lookup).
    FastRootEnumU16 = 21,
    /// Non-extensible `ENUMERATED` stored as `u32` (`root_count = aux_idx` if non-zero else `type_id.0`, zero IR lookup).
    FastRootEnumU32 = 22,
    /// Non-extensible `BIT STRING (SIZE(N))` (`N = aux_idx <= 8`) stored in `u8` (zero IR lookup).
    FastFixedBitsU8 = 23,
    /// Non-extensible `BIT STRING (SIZE(N))` (`N = aux_idx <= 16`) stored in `u16` (zero IR lookup).
    FastFixedBitsU16 = 24,
    /// Non-extensible `BIT STRING (SIZE(N))` (`N = aux_idx <= 32`) stored in `u32` (zero IR lookup).
    FastFixedBitsU32 = 25,
    /// Non-extensible `BIT STRING (SIZE(N))` (`N = aux_idx <= 64`) stored in `u64` (zero IR lookup).
    FastFixedBitsU64 = 26,
    /// Non-extensible constrained `INTEGER` stored as `u8` (`lb = aux_idx as i16`, `range = type_id.0`, zero IR lookup).
    FastConstrainedU8 = 27,
    /// Non-extensible constrained `INTEGER` stored as `u16` (`lb = aux_idx as i16`, `range = type_id.0`, zero IR lookup).
    FastConstrainedU16 = 28,
    /// Non-extensible constrained `INTEGER` stored as `u32` (`lb = aux_idx as i16`, `range = type_id.0`, zero IR lookup).
    FastConstrainedU32 = 29,
    /// Non-extensible constrained `INTEGER` stored as `i8` (`lb = aux_idx as i16`, `range = type_id.0`, zero IR lookup).
    FastConstrainedI8 = 30,
    /// Non-extensible constrained `INTEGER` stored as `i16` (`lb = aux_idx as i16`, `range = type_id.0`, zero IR lookup).
    FastConstrainedI16 = 31,
    /// Non-extensible constrained `INTEGER` stored as `i32` (`lb = aux_idx as i16`, `range = type_id.0`, zero IR lookup).
    FastConstrainedI32 = 32,
    /// Fused mandatory bit-window run (`aux_idx` indexes `schema.bit_window_runs`).
    BitWindowRun = 33,
    /// `SEQUENCE OF <TableStruct>` stored as `&'a [Elem]` (`aux_idx` indexes `schema.seq_of_tables`).
    SeqOfTableStruct = 34,
    /// `SEQUENCE OF INTEGER (lb..ub)` using 6-ISA SIMD batch kernels (`aux_idx` indexes `schema.batch_ints`).
    BatchConstrainedInt = 35,
    /// Tier 0 `#[repr(C, u16)]` `CHOICE` enum (`aux_idx` indexes `schema.choices`).
    Choice = 36,
    /// Tier 0 `#[repr(C, u16)]` keyed `OpenTypeEnum` (`aux_idx` indexes `schema.ioc_tables`).
    KeyedOpenType = 37,
    /// Extensible `#[repr(C, u16)]` `ENUMERATED` with `UnknownExt(u32)` (`aux_idx` = `root_count`, 8B / align 4).
    FastExtEnum = 38,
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
            18 => Some(Self::EnumIndex),
            19 => Some(Self::OpenTypeSlice),
            20 => Some(Self::FastRootEnumU8),
            21 => Some(Self::FastRootEnumU16),
            22 => Some(Self::FastRootEnumU32),
            23 => Some(Self::FastFixedBitsU8),
            24 => Some(Self::FastFixedBitsU16),
            25 => Some(Self::FastFixedBitsU32),
            26 => Some(Self::FastFixedBitsU64),
            27 => Some(Self::FastConstrainedU8),
            28 => Some(Self::FastConstrainedU16),
            29 => Some(Self::FastConstrainedU32),
            30 => Some(Self::FastConstrainedI8),
            31 => Some(Self::FastConstrainedI16),
            32 => Some(Self::FastConstrainedI32),
            33 => Some(Self::BitWindowRun),
            34 => Some(Self::SeqOfTableStruct),
            35 => Some(Self::BatchConstrainedInt),
            36 => Some(Self::Choice),
            37 => Some(Self::KeyedOpenType),
            38 => Some(Self::FastExtEnum),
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
    /// Mandatory root field (no `AsnOpt` wrapper, no preamble bitmap bit).
    pub const NONE: u8 = 0;
    /// Field is `OPTIONAL`, wrapped in [`AsnOpt<F>`], occupying 1 bit in the root or group preamble bitmap.
    pub const OPTIONAL: u8 = 1 << 0;
    /// Field has a `DEFAULT`, wrapped in [`AsnOpt<F>`], occupying 1 bit in the root or group preamble bitmap.
    pub const HAS_DEFAULT: u8 = 1 << 1;
    /// Field is an extension addition after `...`.
    pub const EXT_ADDITION: u8 = 1 << 2;
    /// Mandatory member inside an `[[ ... ]]` extension addition group: occupies NO group preamble
    /// bit, yet is stored inside [`AsnOpt<F>`] in the parent struct (`value_rel_offset` valid).
    pub const EXT_GROUP_MANDATORY: u8 = 1 << 3;
}

/// Compact 16-byte `#[repr(C)]` field layout descriptor baked with `core::mem::offset_of!`.
#[repr(C)]
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct FieldLayoutEntry {
    /// Byte offset of the field (or of the [`AsnOpt<F>`] wrapper if optional/default) within the
    /// enclosing `#[repr(C)]` struct.
    pub byte_offset: u32,
    /// Target UPER type descriptor index in `schema.ir.uper_types`.
    pub type_id: TypeId,
    /// Kind-specific auxiliary index:
    /// - [`FieldStorageKind::NestedStruct`]: index into `schema.structs`
    /// - [`FieldStorageKind::Custom`]: index into `schema.custom_codecs`
    /// - [`FieldStorageKind::InlineBytes`]: exact fixed byte array length `N`
    pub aux_idx: u16,
    /// Relative byte offset of the inner `value` inside [`AsnOpt<F>`] (`AsnOpt::<F>::VALUE_OFFSET`)
    /// when `OPTIONAL`/`HAS_DEFAULT`; `0` for mandatory fields.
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

    /// Returns `true` if this field has a root or group preamble bitmap bit and is stored inside `AsnOpt<F>`.
    #[inline]
    pub const fn has_preamble_bit(&self) -> bool {
        (self.flags & (FieldLayoutFlags::OPTIONAL | FieldLayoutFlags::HAS_DEFAULT)) != 0
    }

    /// Returns `true` if this field is stored inside an [`AsnOpt<F>`] wrapper (optional/default or
    /// mandatory member of an extension addition group).
    #[inline]
    pub const fn is_asn_opt_wrapped(&self) -> bool {
        (self.flags
            & (FieldLayoutFlags::OPTIONAL
                | FieldLayoutFlags::HAS_DEFAULT
                | FieldLayoutFlags::EXT_GROUP_MANDATORY))
            != 0
    }

    /// Decodes [`Self::storage_kind`] into [`FieldStorageKind`].
    #[inline]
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
}

/// Compact 20-byte `#[repr(C)]` struct layout descriptor for a Tier 0 cold UPER `SEQUENCE`.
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
    #[inline]
    pub const fn is_extensible(&self) -> bool {
        (self.flags & StructLayoutFlags::EXTENSIBLE) != 0
    }
}

const _: () = {
    assert!(mem::size_of::<FieldLayoutEntry>() == 16);
    assert!(mem::align_of::<FieldLayoutEntry>() == 4);
    assert!(mem::size_of::<StructLayout>() == 20);
    assert!(mem::align_of::<StructLayout>() == 4);
    assert!(AsnOpt::<u8>::PRESENT_OFFSET == 0);
};

/// Decode callback signature for [`FieldStorageKind::Custom`] fields (`CHOICE`, `SEQUENCE OF`,
/// typed `OpenType`, `FixedVec`, etc.).
///
/// # Safety
/// `dst` must point to uninitialized, properly aligned writable memory of size `field_size` for
/// the exact concrete field type expected by this callback. On `Ok(())`, the callback initializes
/// `*dst`.
pub type CustomDecodeFn = for<'a> unsafe fn(
    reader: &mut BitReader<'a>,
    arena: &mut BumpArena<'a>,
    dst: *mut u8,
) -> Result<(), CodecError>;

/// Encode callback signature for [`FieldStorageKind::Custom`] fields.
///
/// # Safety
/// `src` must point to an initialized, properly aligned value of the exact concrete field type
/// expected by this callback.
pub type CustomEncodeFn = unsafe fn(
    writer: &mut BitWriter<'_>,
    predictor: &mut OpenTypeLenPredictor,
    src: *const u8,
) -> Result<(), CodecError>;

/// Registered custom field codec pair in [`UperTableSchema::custom_codecs`].
#[derive(Copy, Clone)]
pub struct CustomCodecEntry {
    /// Custom field decode callback.
    pub decode: CustomDecodeFn,
    /// Custom field encode callback.
    pub encode: CustomEncodeFn,
    /// Exact `size_of::<Field>()` in bytes (validated before invoking callbacks).
    pub field_size: u16,
    /// Exact `align_of::<Field>()` in bytes (validated before invoking callbacks).
    pub field_align: u16,
}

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
    /// Reject raw offsets `> max_raw` with [`CodecError::InvalidConstraint`].
    pub const CHECK_RANGE: u8 = 1 << 0;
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
    /// Element is a Tier 0 `CHOICE` indexed by `elem_struct_idx` in `schema.choices` (instead of `schema.structs`).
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
    /// Explicit zero padding.
    pub _pad: u16,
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

/// Compact 12-byte `#[repr(C)]` layout descriptor for a Tier 0 `#[repr(C, u16)]` `CHOICE`.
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

/// Compact 16-byte `#[repr(C)]` layout descriptor for a Tier 0 `#[repr(C, u16)]` keyed `OpenTypeEnum`.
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

/// Complete static schema binding [`IrTables`] to Tier 0 `#[repr(C)]` UPER struct/CHOICE/IOC layouts.
#[derive(Copy, Clone)]
pub struct UperTableSchema<'s> {
    /// Compiled `vasn-ir` tables (`uper_types`, `wide_ranges`, `alphabets`, etc.).
    pub ir: IrTables<'s>,
    /// Tier 0 `#[repr(C)]` `SEQUENCE` layout descriptors.
    pub structs: &'s [StructLayout],
    /// Flat field layout descriptors referenced by [`StructLayout::fields_start`], [`ExtItemDesc::fields_start`],
    /// [`ChoiceLayout::variants_start`], and [`IocTableLayout::variants_start`].
    pub fields: &'s [FieldLayoutEntry],
    /// Legacy custom codec callbacks for non-`SEQUENCE` fields (`FixedVec`, etc.).
    pub custom_codecs: &'s [CustomCodecEntry],
    /// Compact 4-byte metadata table indexed by [`FieldLayoutEntry::aux_idx`] when using index dispatch.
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
    /// Tier 0 `#[repr(C, u16)]` `CHOICE` layout descriptors indexed by `FieldStorageKind::Choice`.
    pub choices: &'s [ChoiceLayout],
    /// Tier 0 `#[repr(C, u16)]` keyed `OpenTypeEnum` descriptors indexed by `FieldStorageKind::KeyedOpenType`.
    pub ioc_tables: &'s [IocTableLayout],
    /// Sorted `u16` IOC key slices searched via 6-ISA `vasn_simd::ops::ioc_u16::find_u16_sorted`.
    pub ioc_keys_u16: &'s [u16],
    /// Sorted `i64` IOC key slices searched via binary search when [`IocTableFlags::KEYS_I64`] is set.
    pub ioc_keys_i64: &'s [i64],
}

/// Decodes a Tier 0 `#[repr(C)]` UPER `SEQUENCE` struct `T`.
///
/// Validates `size_of::<T>()` and `align_of::<T>()` against `schema.structs[struct_idx]`,
/// validates every field offset, alignment, and bounds before writing, handles root preamble
/// bitmaps, `AsnOpt<F>` optional fields, nested Tier 0 structs, custom callbacks, and skipping
/// unknown `...` extension additions on decode (X.691 §19.7–§19.9).
///
/// # Safety
/// The caller MUST guarantee that `schema.structs[struct_idx]` and all transitively referenced
/// [`FieldLayoutEntry`] and [`CustomCodecEntry`] descriptors faithfully describe the exact
/// `#[repr(C)]` Rust layout of `T`:
/// 1. `T` is `#[repr(C)]` with `size_of::<T>() == layout.struct_size` and
///    `align_of::<T>() == layout.struct_align`.
/// 2. Every field of `T` is covered by a matching `FieldLayoutEntry` with the exact
///    `core::mem::offset_of!`, storage kind (`FieldStorageKind`), optionality (`AsnOpt<F>` with
///    `AsnOpt::<F>::VALUE_OFFSET`), and custom callback type.
/// 3. Any borrowed slices/references written into `T` (`&'a [u8]`, `&'a str`, `BitSlice<'a>`,
///    or references produced by custom callbacks) have lifetime `'a` matching `T`'s own borrowed
///    lifetime parameter (never smuggling `'a` into a longer lifetime such as `'static`).
/// 4. If `T` contains fields with non-trivial `Drop`, caller ensures partial failure cannot leak
///    unowned resources (generated Tier 0 structs contain only `Copy` / arena-borrowed types).
pub unsafe fn decode_struct<'a, T>(
    reader: &mut BitReader<'a>,
    arena: &mut BumpArena<'a>,
    schema: &UperTableSchema<'_>,
    struct_idx: usize,
) -> Result<T, CodecError> {
    let layout = schema
        .structs
        .get(struct_idx)
        .ok_or(CodecError::InvalidLayout)?;
    if mem::size_of::<T>() != layout.struct_size as usize
        || mem::align_of::<T>() != layout.struct_align as usize
    {
        return Err(CodecError::InvalidLayout);
    }

    let mut out = MaybeUninit::<T>::zeroed();
    let base = out.as_mut_ptr().cast::<u8>();
    // SAFETY: Caller guarantees `schema.structs[struct_idx]` matches `T`'s exact `#[repr(C)]`
    // layout and lifetime `'a`. `out` is a uniquely owned buffer of `size_of::<T>()` bytes
    // (`== layout.struct_size`) aligned to `align_of::<T>()` (`== layout.struct_align`).
    unsafe {
        decode_struct_into(reader, arena, schema, struct_idx, base, 0)?;
        Ok(out.assume_init())
    }
}

/// Encodes a Tier 0 `#[repr(C)]` UPER `SEQUENCE` struct `T`.
///
/// Validates `size_of::<T>()` and `align_of::<T>()` against `schema.structs[struct_idx]`,
/// encodes the optional extension marker (`0` for root-only Tier 0 structs), root preamble
/// bitmap, mandatory and present optional fields, nested Tier 0 structs, and custom callbacks.
///
/// # Safety
/// The caller MUST guarantee that `schema.structs[struct_idx]` and all transitively referenced
/// [`FieldLayoutEntry`] and [`CustomCodecEntry`] descriptors faithfully describe the exact
/// `#[repr(C)]` Rust layout of `T` (every offset, field type, `AsnOpt<F>` optionality, and
/// custom callback type matches `T` exactly, so no typed pointer read can cause type confusion
/// or read uninitialized bytes).
pub unsafe fn encode_struct<T>(
    writer: &mut BitWriter<'_>,
    predictor: &mut OpenTypeLenPredictor,
    schema: &UperTableSchema<'_>,
    struct_idx: usize,
    value: &T,
) -> Result<(), CodecError> {
    let layout = schema
        .structs
        .get(struct_idx)
        .ok_or(CodecError::InvalidLayout)?;
    if mem::size_of::<T>() != layout.struct_size as usize
        || mem::align_of::<T>() != layout.struct_align as usize
    {
        return Err(CodecError::InvalidLayout);
    }

    let base = (value as *const T).cast::<u8>();
    // SAFETY: Caller guarantees `schema.structs[struct_idx]` matches `T`'s exact `#[repr(C)]`
    // layout, and `value` is an initialized, properly aligned `T`.
    unsafe { encode_struct_from(writer, predictor, schema, struct_idx, base, 0) }
}

/// Fast trusted Tier 0 `#[repr(C)]` UPER `SEQUENCE` decoder for compiler-verified schemas.
///
/// Eliminates per-field runtime layout validation and avoids zero-filling `MaybeUninit<T>`
/// (writing only `0u8` discriminant bytes for absent `AsnOpt<F>` fields).
///
/// # Safety
/// The caller MUST guarantee (e.g. via `vasn-compiler`-emitted compile-time `const` assertions)
/// that `schema.structs[struct_idx]` and all transitively referenced descriptors (`fields`,
/// `structs`, `custom_meta`, `bit_window_runs`, `bit_window_slots`, `seq_of_tables`, `batch_ints`)
/// are in bounds and match the exact `#[repr(C)]` layout, alignment, field types, and `'a`
/// borrowed lifetimes of `T`, and that every non-padding field of `T` is initialized on `Ok(())`.
#[inline]
pub unsafe fn decode_struct_trusted<'a, T>(
    reader: &mut BitReader<'a>,
    arena: &mut BumpArena<'a>,
    schema: &UperTableSchema<'_>,
    struct_idx: usize,
) -> Result<T, CodecError> {
    debug_assert!(struct_idx < schema.structs.len());
    // SAFETY: Caller guarantees `struct_idx < schema.structs.len()`.
    let layout = unsafe { schema.structs.get_unchecked(struct_idx) };
    debug_assert_eq!(mem::size_of::<T>(), layout.struct_size as usize);
    debug_assert_eq!(mem::align_of::<T>(), layout.struct_align as usize);

    let mut out = MaybeUninit::<T>::uninit();
    let base = out.as_mut_ptr().cast::<u8>();
    // SAFETY: `out` is a uniquely owned buffer of `size_of::<T>() == layout.struct_size` bytes
    // aligned to `align_of::<T>() == layout.struct_align`. Caller guarantees `schema` covers
    // every field of `T` (initializing mandatory fields, present `AsnOpt` payloads + `1u8` tags,
    // and `0u8` tags for absent `AsnOpt` fields) with valid `'a` lifetimes.
    unsafe {
        decode_struct_into_trusted(reader, arena, schema, struct_idx, base, 0)?;
        Ok(out.assume_init())
    }
}

/// Fast trusted Tier 0 `#[repr(C)]` UPER `SEQUENCE` encoder for compiler-verified schemas.
///
/// Eliminates per-field runtime layout validation and uses bitmap fast paths for sparse/all-mandatory
/// structs.
///
/// # Safety
/// The caller MUST guarantee that `schema.structs[struct_idx]` and all transitively referenced
/// descriptors are in bounds and faithfully describe the exact `#[repr(C)]` layout of `T`.
#[inline]
pub unsafe fn encode_struct_trusted<T>(
    writer: &mut BitWriter<'_>,
    predictor: &mut OpenTypeLenPredictor,
    schema: &UperTableSchema<'_>,
    struct_idx: usize,
    value: &T,
) -> Result<(), CodecError> {
    debug_assert!(struct_idx < schema.structs.len());
    // SAFETY: Caller guarantees `struct_idx < schema.structs.len()`.
    let layout = unsafe { schema.structs.get_unchecked(struct_idx) };
    debug_assert_eq!(mem::size_of::<T>(), layout.struct_size as usize);
    debug_assert_eq!(mem::align_of::<T>(), layout.struct_align as usize);

    let base = (value as *const T).cast::<u8>();
    // SAFETY: `value` is an initialized, properly aligned `T` matching `schema.structs[struct_idx]`.
    unsafe { encode_struct_from_trusted(writer, predictor, schema, struct_idx, base, 0) }
}

/// Computes `(size, align)` of the inner Rust field storage for `field`.
fn field_inner_size_align(
    field: &FieldLayoutEntry,
    schema: &UperTableSchema<'_>,
    use_custom_meta: bool,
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
            if use_custom_meta {
                let meta = schema
                    .custom_meta
                    .get(field.aux_idx as usize)
                    .ok_or(CodecError::InvalidLayout)?;
                (meta.field_size as usize, meta.field_align as usize)
            } else {
                let custom = schema
                    .custom_codecs
                    .get(field.aux_idx as usize)
                    .ok_or(CodecError::InvalidLayout)?;
                (custom.field_size as usize, custom.field_align as usize)
            }
        }
        FieldStorageKind::EnumIndex => (mem::size_of::<EnumIndex>(), mem::align_of::<EnumIndex>()),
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
fn validate_field_offsets(
    layout: &StructLayout,
    field: &FieldLayoutEntry,
    schema: &UperTableSchema<'_>,
    use_custom_meta: bool,
) -> Result<(usize, usize), CodecError> {
    let struct_size = layout.struct_size as usize;
    let struct_align = layout.struct_align as usize;
    if !struct_align.is_power_of_two() {
        return Err(CodecError::InvalidLayout);
    }
    let (inner_size, inner_align) = field_inner_size_align(field, schema, use_custom_meta)?;
    if inner_align > struct_align {
        return Err(CodecError::InvalidLayout);
    }

    if field.is_asn_opt_wrapped() && field.kind() == Some(FieldStorageKind::BitWindowRun) {
        return Err(CodecError::InvalidLayout);
    }

    let base_off = field.byte_offset as usize;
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

/// Resolves `TypeKind::Alias` chains up to 16 hops and returns the concrete [`UperTypeDesc`].
#[inline]
fn resolve_uper_desc<'s>(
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

/// Low-level recursive Tier 0 `SEQUENCE` decoder operating on a raw `dst` struct buffer.
///
/// # Safety
/// - `dst` must point to at least `schema.structs[struct_idx].struct_size` uniquely owned,
///   writable bytes aligned to `schema.structs[struct_idx].struct_align`.
/// - `schema.structs[struct_idx]` and all transitively referenced field/custom descriptors must
///   match the exact `#[repr(C)]` layout and `'a` lifetime of the target Rust struct at `dst`.
pub unsafe fn decode_struct_into<'a>(
    reader: &mut BitReader<'a>,
    arena: &mut BumpArena<'a>,
    schema: &UperTableSchema<'_>,
    struct_idx: usize,
    dst: *mut u8,
    depth: usize,
) -> Result<(), CodecError> {
    if depth >= MAX_NESTING_DEPTH as usize {
        return Err(CodecError::DepthExceeded);
    }
    let base = dst;
    let layout = schema
        .structs
        .get(struct_idx)
        .ok_or(CodecError::InvalidLayout)?;
    let start = layout.fields_start as usize;
    let end = start
        .checked_add(layout.root_field_count as usize)
        .ok_or(CodecError::InvalidLayout)?;
    let fields = schema
        .fields
        .get(start..end)
        .ok_or(CodecError::InvalidLayout)?;

    // X.691 §19.1: Extension marker bit ALWAYS precedes the root optional/default preamble bitmap.
    let has_extensions = if layout.is_extensible() {
        reader.read_bit()?
    } else {
        false
    };

    // X.691 §19.2: Read root OPTIONAL/DEFAULT preamble bitmap.
    let preamble_bits = layout.preamble_bits as usize;
    let mut small_bitmap = 0u64;
    let mut large_bitmap: &[u8] = &[];
    if preamble_bits > 0 {
        if preamble_bits <= 64 {
            small_bitmap = reader.read_bits(preamble_bits as u32)?;
        } else {
            let byte_len = preamble_bits.div_ceil(8);
            let buf = arena.alloc_bytes(byte_len, 1)?;
            let full_bytes = preamble_bits >> 3;
            let rem_bits = (preamble_bits & 7) as u32;
            if full_bytes > 0 {
                reader.read_unaligned_bytes(&mut buf[..full_bytes])?;
            }
            if rem_bits > 0 {
                let tail = reader.read_bits(rem_bits)? as u8;
                buf[full_bytes] = tail << (8 - rem_bits);
            }
            large_bitmap = buf;
        }
    }

    let use_custom_meta = schema.custom_decode_dispatch.is_some();
    let mut opt_idx = 0usize;
    for field in fields {
        let (present_off, val_off) =
            validate_field_offsets(layout, field, schema, use_custom_meta)?;
        if field.has_preamble_bit() {
            if opt_idx >= preamble_bits {
                return Err(CodecError::InvalidLayout);
            }
            let is_present = if preamble_bits <= 64 {
                ((small_bitmap >> (preamble_bits - 1 - opt_idx)) & 1) != 0
            } else {
                let b = large_bitmap[opt_idx >> 3];
                ((b >> (7 - (opt_idx & 7))) & 1) != 0
            };
            opt_idx += 1;

            if !is_present {
                // SAFETY: `validate_field_offsets` proved `present_off < struct_size` and
                // `AsnOpt::PRESENT_OFFSET == 0`, so writing discriminant `0u8` (`AsnOpt::None`)
                // is valid.
                unsafe {
                    base.add(present_off).write(0u8);
                }
                continue;
            }
            // SAFETY: `validate_field_offsets` proved `val_off` is aligned to `inner_align`
            // and `[val_off .. val_off + inner_size]` lies strictly within `struct_size`.
            unsafe {
                decode_field_raw(
                    reader,
                    arena,
                    schema,
                    field,
                    base,
                    layout.struct_size as usize,
                    base.add(val_off),
                    (layout.struct_size as usize) - val_off,
                    depth,
                )?;
                base.add(present_off).write(1u8);
            }
        } else {
            // SAFETY: `validate_field_offsets` proved `val_off` is aligned to `inner_align`
            // and `[val_off .. val_off + inner_size]` lies strictly within `struct_size`.
            unsafe {
                decode_field_raw(
                    reader,
                    arena,
                    schema,
                    field,
                    base,
                    layout.struct_size as usize,
                    base.add(val_off),
                    (layout.struct_size as usize) - val_off,
                    depth,
                )?;
            }
        }
    }

    if opt_idx != preamble_bits {
        return Err(CodecError::InvalidLayout);
    }

    // X.691 §19.7–§19.9: Handle known extension additions or skip unknown extensions.
    if layout.ext_desc_idx != NO_EXT_DESC {
        // SAFETY: `base` spans `layout.struct_size` writable bytes; checked mode validates every ext field.
        unsafe {
            decode_struct_extensions_checked(
                reader,
                arena,
                schema,
                layout,
                base,
                has_extensions,
                depth,
            )?;
        }
    } else if has_extensions {
        skip_unknown_extensions(reader)?;
    }

    Ok(())
}

/// Decodes a single validated field into `dst`.
///
/// # Safety
/// `dst` must point to writable, properly aligned memory of at least `rem_bytes` for
/// `field.storage_kind` within the enclosing struct (`struct_base`, `struct_size`).
#[allow(clippy::too_many_arguments)]
unsafe fn decode_field_raw<'a>(
    reader: &mut BitReader<'a>,
    arena: &mut BumpArena<'a>,
    schema: &UperTableSchema<'_>,
    field: &FieldLayoutEntry,
    struct_base: *const u8,
    struct_size: usize,
    dst: *mut u8,
    rem_bytes: usize,
    depth: usize,
) -> Result<(), CodecError> {
    let kind = field.kind().ok_or(CodecError::InvalidLayout)?;

    // Fast dispatch for structural / open-type / pre-baked fast primitives / micro-ops.
    match kind {
        FieldStorageKind::Null => return Ok(()),
        FieldStorageKind::OpenTypeSlice => {
            let raw = decode_open_type_slice(reader, arena)?;
            // SAFETY: `dst` is validated for `&'a [u8]`.
            unsafe { dst.cast::<&'a [u8]>().write(raw) };
            return Ok(());
        }
        FieldStorageKind::FastRootEnumU8
        | FieldStorageKind::FastRootEnumU16
        | FieldStorageKind::FastRootEnumU32
        | FieldStorageKind::FastFixedBitsU8
        | FieldStorageKind::FastFixedBitsU16
        | FieldStorageKind::FastFixedBitsU32
        | FieldStorageKind::FastFixedBitsU64
        | FieldStorageKind::FastConstrainedU8
        | FieldStorageKind::FastConstrainedU16
        | FieldStorageKind::FastConstrainedU32
        | FieldStorageKind::FastConstrainedI8
        | FieldStorageKind::FastConstrainedI16
        | FieldStorageKind::FastConstrainedI32
        | FieldStorageKind::FastExtEnum => {
            // SAFETY: `dst` is validated for `kind` by `validate_field_offsets`.
            return unsafe { decode_fast_primitive(reader, field, kind, dst) };
        }
        FieldStorageKind::BitWindowRun => {
            // SAFETY: `dst` spans `rem_bytes` writable bytes; every slot offset/align is verified.
            return unsafe { decode_bit_window_run_checked(reader, schema, field.aux_idx, dst, rem_bytes) };
        }
        FieldStorageKind::SeqOfTableStruct => {
            // SAFETY: `dst` is validated for `&'a [Elem]` wide slice pointer.
            return unsafe {
                decode_seq_of_table_struct(reader, arena, schema, field.aux_idx, dst, depth, false)
            };
        }
        FieldStorageKind::BatchConstrainedInt => {
            // SAFETY: `dst` is validated for `&'a [T]` wide slice pointer.
            return unsafe { decode_batch_constrained_int(reader, arena, schema, field.aux_idx, dst) };
        }
        FieldStorageKind::Choice => {
            // SAFETY: `dst` was validated against `schema.choices[field.aux_idx]` size & align.
            return unsafe {
                decode_choice_into(reader, arena, schema, field.aux_idx as usize, dst, depth + 1)
            };
        }
        FieldStorageKind::KeyedOpenType => {
            // SAFETY: `dst` was validated for `schema.ioc_tables[field.aux_idx]`, and `struct_base`
            // spans `struct_size` bytes with already-decoded sibling key.
            return unsafe {
                decode_keyed_open_type(
                    reader,
                    arena,
                    schema,
                    field.aux_idx,
                    struct_base,
                    struct_size,
                    dst,
                    depth,
                    false,
                )
            };
        }
        FieldStorageKind::NestedStruct => {
            // SAFETY: `dst` was validated against `schema.structs[field.aux_idx]` size & align,
            // and the caller of `decode_struct`/`decode_struct_into` guarantees schema agreement.
            return unsafe {
                decode_struct_into(
                    reader,
                    arena,
                    schema,
                    field.aux_idx as usize,
                    dst,
                    depth + 1,
                )
            };
        }
        FieldStorageKind::Custom => {
            if let Some(dispatch_fn) = schema.custom_decode_dispatch {
                // SAFETY: `dst` was validated against `schema.custom_meta[field.aux_idx]`
                // `field_size` and `field_align` by `validate_field_offsets`.
                return unsafe { dispatch_fn(field.aux_idx, reader, arena, dst) };
            }
            let custom = schema
                .custom_codecs
                .get(field.aux_idx as usize)
                .ok_or(CodecError::InvalidLayout)?;
            // SAFETY: `dst` was validated against `custom.field_size` and `custom.field_align`.
            return unsafe { (custom.decode)(reader, arena, dst) };
        }
        _ => {}
    }

    // SAFETY: `dst` is validated for `kind`; delegates to IR-backed decoder.
    unsafe { decode_field_ir(reader, arena, schema, field, kind, dst) }
}

/// Decodes an IR-backed UPER leaf field into `dst`.
///
/// # Safety
/// `dst` must point to writable, properly aligned memory for `kind`.
unsafe fn decode_field_ir<'a>(
    reader: &mut BitReader<'a>,
    arena: &mut BumpArena<'a>,
    schema: &UperTableSchema<'_>,
    field: &FieldLayoutEntry,
    kind: FieldStorageKind,
    dst: *mut u8,
) -> Result<(), CodecError> {

    let desc = resolve_uper_desc(&schema.ir, field.type_id)?;
    let type_kind = desc.type_kind().ok_or(CodecError::InvalidLayout)?;

    match type_kind {
        TypeKind::Boolean => {
            if kind != FieldStorageKind::Bool {
                return Err(CodecError::InvalidLayout);
            }
            let v = decode_bool(reader)?;
            // SAFETY: `dst` is validated for `bool`.
            unsafe { dst.cast::<bool>().write(v) };
            Ok(())
        }
        TypeKind::Null => {
            if kind != FieldStorageKind::Null {
                return Err(CodecError::InvalidLayout);
            }
            Ok(())
        }
        TypeKind::Integer => {
            let val_i128 = decode_ir_integer(reader, &schema.ir, desc)?;
            // SAFETY: `dst` is validated for `kind`.
            unsafe { write_int_to_storage(dst, kind, val_i128) }
        }
        TypeKind::Enumerated => {
            let root_count = desc.payload_count as u32;
            let idx = decode_enumerated(reader, root_count, desc.is_extensible())?;
            match kind {
                FieldStorageKind::EnumIndex => {
                    // SAFETY: `dst` is validated for `EnumIndex`.
                    unsafe { dst.cast::<EnumIndex>().write(idx) };
                    Ok(())
                }
                FieldStorageKind::U8 | FieldStorageKind::U16 | FieldStorageKind::U32 => {
                    let EnumIndex::Root(root) = idx else {
                        return Err(CodecError::InvalidEnumIndex);
                    };
                    // SAFETY: `dst` is validated for `kind`.
                    unsafe { write_int_to_storage(dst, kind, root as i128) }
                }
                _ => Err(CodecError::InvalidLayout),
            }
        }
        TypeKind::BitString => {
            let lb = usize::try_from(desc.lb_or_aux).map_err(|_| CodecError::InvalidConstraint)?;
            let ub = if desc.range_or_ub == u32::MAX {
                None
            } else {
                Some(desc.range_or_ub as usize)
            };
            match kind {
                FieldStorageKind::U8
                | FieldStorageKind::U16
                | FieldStorageKind::U32
                | FieldStorageKind::U64 => {
                    if desc.is_extensible() || ub != Some(lb) || lb > 64 {
                        return Err(CodecError::InvalidLayout);
                    }
                    let bits = decode_bit_string_fixed_u64(reader, lb as u32)?;
                    // SAFETY: `dst` is validated for `kind`.
                    unsafe { write_int_to_storage(dst, kind, bits as i128) }
                }
                FieldStorageKind::U128 => {
                    if desc.is_extensible() || ub != Some(lb) || lb > 128 {
                        return Err(CodecError::InvalidLayout);
                    }
                    let bits = decode_bit_string_fixed_u128(reader, lb as u32)?;
                    // SAFETY: `dst` is validated for `u128`.
                    unsafe { dst.cast::<u128>().write(bits) };
                    Ok(())
                }
                FieldStorageKind::BitSlice => {
                    let bs = decode_bit_string_slice(reader, arena, lb, ub, desc.is_extensible())?;
                    // SAFETY: `dst` is validated for `BitSlice<'a>`.
                    unsafe { dst.cast::<BitSlice<'a>>().write(bs) };
                    Ok(())
                }
                _ => Err(CodecError::InvalidLayout),
            }
        }
        TypeKind::OctetString => {
            let lb = usize::try_from(desc.lb_or_aux).map_err(|_| CodecError::InvalidConstraint)?;
            let ub = if desc.range_or_ub == u32::MAX {
                None
            } else {
                Some(desc.range_or_ub as usize)
            };
            match kind {
                FieldStorageKind::InlineBytes => {
                    let n = field.aux_idx as usize;
                    if desc.is_extensible() || ub != Some(lb) || lb != n {
                        return Err(CodecError::InvalidLayout);
                    }
                    // SAFETY: `validate_field_offsets` proved `dst` has `n` writable bytes.
                    let dst_slice = unsafe { slice::from_raw_parts_mut(dst, n) };
                    reader.read_unaligned_bytes(dst_slice)
                }
                FieldStorageKind::ByteSlice => {
                    let bytes =
                        decode_octet_string_slice(reader, arena, lb, ub, desc.is_extensible())?;
                    // SAFETY: `dst` is validated for `&'a [u8]`.
                    unsafe { dst.cast::<&'a [u8]>().write(bytes) };
                    Ok(())
                }
                _ => Err(CodecError::InvalidLayout),
            }
        }
        TypeKind::OpenType => {
            if kind != FieldStorageKind::ByteSlice {
                return Err(CodecError::InvalidLayout);
            }
            let raw = decode_open_type_slice(reader, arena)?;
            // SAFETY: `dst` is validated for `&'a [u8]`.
            unsafe { dst.cast::<&'a [u8]>().write(raw) };
            Ok(())
        }
        TypeKind::NumericString
        | TypeKind::PrintableString
        | TypeKind::VisibleString
        | TypeKind::IA5String => {
            if kind != FieldStorageKind::StrSlice {
                return Err(CodecError::InvalidLayout);
            }
            let lb = usize::try_from(desc.lb_or_aux).map_err(|_| CodecError::InvalidConstraint)?;
            let ub = if desc.range_or_ub == u32::MAX {
                None
            } else {
                Some(desc.range_or_ub as usize)
            };
            let s = if desc.payload_start != NO_PAYLOAD {
                let aid = AlphabetId::new(desc.payload_start);
                let alpha = schema.ir.alphabet(aid).ok_or(CodecError::InvalidLayout)?;
                let chars = schema
                    .ir
                    .alphabet_chars_slice(aid)
                    .ok_or(CodecError::InvalidLayout)?;
                decode_custom_alphabet_string(
                    reader,
                    arena,
                    alpha,
                    chars,
                    lb,
                    ub,
                    desc.is_extensible(),
                )?
            } else {
                let km = type_kind_to_known_multiplier(type_kind)?;
                decode_known_multiplier_string(reader, arena, km, lb, ub, desc.is_extensible())?
            };
            // SAFETY: `dst` is validated for `&'a str`.
            unsafe { dst.cast::<&'a str>().write(s) };
            Ok(())
        }
        TypeKind::Utf8String => {
            if kind != FieldStorageKind::StrSlice {
                return Err(CodecError::InvalidLayout);
            }
            let s = decode_utf8_string(reader, arena)?;
            // SAFETY: `dst` is validated for `&'a str`.
            unsafe { dst.cast::<&'a str>().write(s) };
            Ok(())
        }
        _ => Err(CodecError::InvalidLayout),
    }
}

/// Low-level recursive Tier 0 `SEQUENCE` encoder operating on a raw `src` struct pointer.
///
/// # Safety
/// - `src` must point to an initialized `#[repr(C)]` struct matching `schema.structs[struct_idx]`
///   (at least `struct_size` readable bytes aligned to `struct_align`).
/// - All transitively referenced field/custom descriptors must match the exact Rust field types,
///   offsets, and `AsnOpt<F>` wrappers of the struct at `src`.
pub unsafe fn encode_struct_from(
    writer: &mut BitWriter<'_>,
    predictor: &mut OpenTypeLenPredictor,
    schema: &UperTableSchema<'_>,
    struct_idx: usize,
    src: *const u8,
    depth: usize,
) -> Result<(), CodecError> {
    if depth >= MAX_NESTING_DEPTH as usize {
        return Err(CodecError::DepthExceeded);
    }
    let base = src;
    let layout = schema
        .structs
        .get(struct_idx)
        .ok_or(CodecError::InvalidLayout)?;
    let start = layout.fields_start as usize;
    let end = start
        .checked_add(layout.root_field_count as usize)
        .ok_or(CodecError::InvalidLayout)?;
    let fields = schema
        .fields
        .get(start..end)
        .ok_or(CodecError::InvalidLayout)?;

    // X.691 §19.1: Check known extension additions (if any) before emitting extension marker.
    let any_ext = if layout.ext_desc_idx != NO_EXT_DESC {
        // SAFETY: Checked extension scanner validates every ext field offset before reading.
        unsafe { scan_struct_extensions_checked(schema, layout, base)? }
    } else {
        false
    };
    if layout.is_extensible() {
        writer.write_bit(any_ext)?;
    }

    let use_custom_meta = schema.custom_encode_dispatch.is_some();

    // Pass 1: Emit root OPTIONAL/DEFAULT preamble bitmap bits in member order (X.691 §19.2).
    let mut opt_count = 0usize;
    for field in fields {
        let (present_off, _) = validate_field_offsets(layout, field, schema, use_custom_meta)?;
        if field.has_preamble_bit() {
            // SAFETY: `validate_field_offsets` proved `present_off < struct_size` and `base`
            // points to an initialized struct where `AsnOpt`'s `#[repr(C, u8)]` tag is `0u8`/`1u8`.
            let present = unsafe { *base.add(present_off) != 0 };
            writer.write_bit(present)?;
            opt_count += 1;
        }
    }
    if opt_count != layout.preamble_bits as usize {
        return Err(CodecError::InvalidLayout);
    }

    // Pass 2: Encode every mandatory root field and every present optional root field.
    for field in fields {
        let (present_off, val_off) =
            validate_field_offsets(layout, field, schema, use_custom_meta)?;
        if field.has_preamble_bit() {
            // SAFETY: `present_off < struct_size` and `base` points to an initialized struct.
            let present = unsafe { *base.add(present_off) != 0 };
            if !present {
                continue;
            }
        }
        // SAFETY: `validate_field_offsets` proved `val_off` is aligned and in bounds, and
        // `present == true` (or field is mandatory) guarantees the inner field is initialized.
        unsafe {
            encode_field_raw(
                writer,
                predictor,
                schema,
                field,
                base.add(val_off),
                (layout.struct_size as usize) - val_off,
                depth,
            )?;
        }
    }

    // X.691 §19.7–§19.9: Encode present known extension additions & groups.
    if any_ext {
        // SAFETY: `base` points to an initialized struct; checked mode validates every ext field.
        unsafe {
            encode_struct_extensions(writer, predictor, schema, struct_idx, layout, base, depth, false)?;
        }
    }

    Ok(())
}

/// Encodes a single validated field from `src`.
///
/// # Safety
/// `src` must point to an initialized, properly aligned value of `field.storage_kind` within a
/// buffer of at least `rem_bytes`.
unsafe fn encode_field_raw(
    writer: &mut BitWriter<'_>,
    predictor: &mut OpenTypeLenPredictor,
    schema: &UperTableSchema<'_>,
    field: &FieldLayoutEntry,
    src: *const u8,
    rem_bytes: usize,
    depth: usize,
) -> Result<(), CodecError> {
    let kind = field.kind().ok_or(CodecError::InvalidLayout)?;

    match kind {
        FieldStorageKind::Null => return Ok(()),
        FieldStorageKind::OpenTypeSlice => {
            // SAFETY: `src` is validated for `&[u8]`.
            let raw = unsafe { src.cast::<&[u8]>().read() };
            return encode_open_type_raw(writer, raw);
        }
        FieldStorageKind::FastRootEnumU8
        | FieldStorageKind::FastRootEnumU16
        | FieldStorageKind::FastRootEnumU32
        | FieldStorageKind::FastFixedBitsU8
        | FieldStorageKind::FastFixedBitsU16
        | FieldStorageKind::FastFixedBitsU32
        | FieldStorageKind::FastFixedBitsU64
        | FieldStorageKind::FastConstrainedU8
        | FieldStorageKind::FastConstrainedU16
        | FieldStorageKind::FastConstrainedU32
        | FieldStorageKind::FastConstrainedI8
        | FieldStorageKind::FastConstrainedI16
        | FieldStorageKind::FastConstrainedI32
        | FieldStorageKind::FastExtEnum => {
            // SAFETY: `src` is validated for `kind` by `validate_field_offsets`.
            return unsafe { encode_fast_primitive(writer, field, kind, src) };
        }
        FieldStorageKind::BitWindowRun => {
            // SAFETY: `src` spans `rem_bytes` readable bytes; every slot offset/align is verified.
            return unsafe { encode_bit_window_run_checked(writer, schema, field.aux_idx, src, rem_bytes) };
        }
        FieldStorageKind::SeqOfTableStruct => {
            // SAFETY: `src` is validated for `&[Elem]` wide slice pointer.
            return unsafe {
                encode_seq_of_table_struct(
                    writer,
                    predictor,
                    schema,
                    field.aux_idx,
                    src,
                    depth,
                    false,
                )
            };
        }
        FieldStorageKind::BatchConstrainedInt => {
            // SAFETY: `src` is validated for `&[T]` wide slice pointer.
            return unsafe { encode_batch_constrained_int(writer, schema, field.aux_idx, src) };
        }
        FieldStorageKind::Choice => {
            // SAFETY: `src` points to an initialized `#[repr(C, u16)]` `CHOICE` matching `schema.choices[aux_idx]`.
            return unsafe {
                encode_choice_from(
                    writer,
                    predictor,
                    schema,
                    field.aux_idx as usize,
                    src,
                    depth + 1,
                )
            };
        }
        FieldStorageKind::KeyedOpenType => {
            // SAFETY: `src` points to an initialized `#[repr(C, u16)]` `OpenTypeEnum`.
            return unsafe {
                encode_keyed_open_type(writer, predictor, schema, field.aux_idx, src, depth, false)
            };
        }
        FieldStorageKind::NestedStruct => {
            // SAFETY: `src` points to an initialized nested `#[repr(C)]` struct matching the schema.
            return unsafe {
                encode_struct_from(
                    writer,
                    predictor,
                    schema,
                    field.aux_idx as usize,
                    src,
                    depth + 1,
                )
            };
        }
        FieldStorageKind::Custom => {
            if let Some(dispatch_fn) = schema.custom_encode_dispatch {
                // SAFETY: `src` was validated against `schema.custom_meta[field.aux_idx]`
                // `field_size` and `field_align` by `validate_field_offsets`.
                return unsafe { dispatch_fn(field.aux_idx, writer, predictor, src) };
            }
            let custom = schema
                .custom_codecs
                .get(field.aux_idx as usize)
                .ok_or(CodecError::InvalidLayout)?;
            // SAFETY: `src` was validated against `custom.field_size` and `custom.field_align`.
            return unsafe { (custom.encode)(writer, predictor, src) };
        }
        _ => {}
    }

    // SAFETY: `src` is validated for `kind`; delegates to IR-backed encoder.
    unsafe { encode_field_ir(writer, schema, field, kind, src) }
}

/// Encodes an IR-backed UPER leaf field from `src`.
///
/// # Safety
/// `src` must point to an initialized, properly aligned value for `kind`.
unsafe fn encode_field_ir(
    writer: &mut BitWriter<'_>,
    schema: &UperTableSchema<'_>,
    field: &FieldLayoutEntry,
    kind: FieldStorageKind,
    src: *const u8,
) -> Result<(), CodecError> {

    let desc = resolve_uper_desc(&schema.ir, field.type_id)?;
    let type_kind = desc.type_kind().ok_or(CodecError::InvalidLayout)?;

    match type_kind {
        TypeKind::Boolean => {
            if kind != FieldStorageKind::Bool {
                return Err(CodecError::InvalidLayout);
            }
            // SAFETY: `src` is validated for an initialized `bool`.
            let v = unsafe { src.cast::<bool>().read() };
            encode_bool(writer, v)
        }
        TypeKind::Null => {
            if kind != FieldStorageKind::Null {
                return Err(CodecError::InvalidLayout);
            }
            Ok(())
        }
        TypeKind::Integer => {
            // SAFETY: `src` is validated for `kind`.
            let val_i128 = unsafe { read_int_from_storage(src, kind)? };
            encode_ir_integer(writer, &schema.ir, desc, val_i128)
        }
        TypeKind::Enumerated => {
            let root_count = desc.payload_count as u32;
            let idx = match kind {
                FieldStorageKind::EnumIndex => {
                    // SAFETY: `src` is validated for `EnumIndex`.
                    unsafe { src.cast::<EnumIndex>().read() }
                }
                FieldStorageKind::U8 | FieldStorageKind::U16 | FieldStorageKind::U32 => {
                    // SAFETY: `src` is validated for `kind`.
                    let raw = unsafe { read_int_from_storage(src, kind)? };
                    let root = u32::try_from(raw).map_err(|_| CodecError::InvalidEnumIndex)?;
                    EnumIndex::Root(root)
                }
                _ => return Err(CodecError::InvalidLayout),
            };
            encode_enumerated(writer, root_count, desc.is_extensible(), idx)
        }
        TypeKind::BitString => {
            let lb = usize::try_from(desc.lb_or_aux).map_err(|_| CodecError::InvalidConstraint)?;
            let ub = if desc.range_or_ub == u32::MAX {
                None
            } else {
                Some(desc.range_or_ub as usize)
            };
            match kind {
                FieldStorageKind::U8
                | FieldStorageKind::U16
                | FieldStorageKind::U32
                | FieldStorageKind::U64 => {
                    if desc.is_extensible() || ub != Some(lb) || lb > 64 {
                        return Err(CodecError::InvalidLayout);
                    }
                    // SAFETY: `src` is validated for `kind`.
                    let v = unsafe { read_int_from_storage(src, kind)? };
                    let bits = u64::try_from(v).map_err(|_| CodecError::InvalidConstraint)?;
                    encode_bit_string_fixed_u64(writer, lb as u32, bits)
                }
                FieldStorageKind::U128 => {
                    if desc.is_extensible() || ub != Some(lb) || lb > 128 {
                        return Err(CodecError::InvalidLayout);
                    }
                    // SAFETY: `src` is validated for `u128`.
                    let bits = unsafe { src.cast::<u128>().read() };
                    encode_bit_string_fixed_u128(writer, lb as u32, bits)
                }
                FieldStorageKind::BitSlice => {
                    // SAFETY: `src` is validated for `BitSlice`.
                    let bs = unsafe { src.cast::<BitSlice<'_>>().read() };
                    encode_bit_string_slice(writer, bs, lb, ub, desc.is_extensible())
                }
                _ => Err(CodecError::InvalidLayout),
            }
        }
        TypeKind::OctetString => {
            let lb = usize::try_from(desc.lb_or_aux).map_err(|_| CodecError::InvalidConstraint)?;
            let ub = if desc.range_or_ub == u32::MAX {
                None
            } else {
                Some(desc.range_or_ub as usize)
            };
            match kind {
                FieldStorageKind::InlineBytes => {
                    let n = field.aux_idx as usize;
                    if desc.is_extensible() || ub != Some(lb) || lb != n {
                        return Err(CodecError::InvalidLayout);
                    }
                    // SAFETY: `validate_field_offsets` proved `src` has `n` initialized bytes.
                    let src_slice = unsafe { slice::from_raw_parts(src, n) };
                    writer.write_unaligned_bytes(src_slice)
                }
                FieldStorageKind::ByteSlice => {
                    // SAFETY: `src` is validated for `&[u8]`.
                    let bytes = unsafe { src.cast::<&[u8]>().read() };
                    encode_octet_string_slice(writer, bytes, lb, ub, desc.is_extensible())
                }
                _ => Err(CodecError::InvalidLayout),
            }
        }
        TypeKind::OpenType => {
            if kind != FieldStorageKind::ByteSlice {
                return Err(CodecError::InvalidLayout);
            }
            // SAFETY: `src` is validated for `&[u8]`.
            let raw = unsafe { src.cast::<&[u8]>().read() };
            encode_open_type_raw(writer, raw)
        }
        TypeKind::NumericString
        | TypeKind::PrintableString
        | TypeKind::VisibleString
        | TypeKind::IA5String => {
            if kind != FieldStorageKind::StrSlice {
                return Err(CodecError::InvalidLayout);
            }
            let lb = usize::try_from(desc.lb_or_aux).map_err(|_| CodecError::InvalidConstraint)?;
            let ub = if desc.range_or_ub == u32::MAX {
                None
            } else {
                Some(desc.range_or_ub as usize)
            };
            // SAFETY: `src` is validated for `&str`.
            let s = unsafe { src.cast::<&str>().read() };
            if desc.payload_start != NO_PAYLOAD {
                let aid = AlphabetId::new(desc.payload_start);
                let alpha = schema.ir.alphabet(aid).ok_or(CodecError::InvalidLayout)?;
                let chars = schema
                    .ir
                    .alphabet_chars_slice(aid)
                    .ok_or(CodecError::InvalidLayout)?;
                encode_custom_alphabet_string(
                    writer,
                    alpha,
                    chars,
                    s,
                    lb,
                    ub,
                    desc.is_extensible(),
                )
            } else {
                let km = type_kind_to_known_multiplier(type_kind)?;
                encode_known_multiplier_string(writer, km, s, lb, ub, desc.is_extensible())
            }
        }
        TypeKind::Utf8String => {
            if kind != FieldStorageKind::StrSlice {
                return Err(CodecError::InvalidLayout);
            }
            // SAFETY: `src` is validated for `&str`.
            let s = unsafe { src.cast::<&str>().read() };
            encode_utf8_string(writer, s)
        }
        _ => Err(CodecError::InvalidLayout),
    }
}

/// Decodes an IR-described `INTEGER` into `i128` using the UPER regime in `desc`.
fn decode_ir_integer(
    reader: &mut BitReader<'_>,
    ir: &IrTables<'_>,
    desc: &UperTypeDesc,
) -> Result<i128, CodecError> {
    let regime = desc.regime().ok_or(CodecError::InvalidLayout)?;
    let extensible = desc.is_extensible();
    match regime {
        UperRegime::ZeroBits => {
            if extensible && reader.read_bit()? {
                return decode_unconstrained_int_i128(reader);
            }
            let lb = if desc.payload_start != NO_PAYLOAD {
                ir.wide_range(WideRangeId::new(desc.payload_start))
                    .ok_or(CodecError::InvalidLayout)?
                    .lb
            } else {
                desc.lb_or_aux as i128
            };
            Ok(lb)
        }
        UperRegime::ConstrainedBitField => {
            if desc.payload_start != NO_PAYLOAD {
                let wide = ir
                    .wide_range(WideRangeId::new(desc.payload_start))
                    .ok_or(CodecError::InvalidLayout)?;
                if extensible && reader.read_bit()? {
                    decode_unconstrained_int_i128(reader)
                } else {
                    decode_wide_constrained_int(reader, wide.lb, wide.ub)
                }
            } else if extensible && reader.read_bit()? {
                decode_unconstrained_int_i128(reader)
            } else {
                Ok(decode_constrained_int(reader, desc.lb_or_aux, desc.range_or_ub as u64)? as i128)
            }
        }
        UperRegime::SemiConstrained => {
            if extensible && reader.read_bit()? {
                return decode_unconstrained_int_i128(reader);
            }
            let lb = if desc.payload_start != NO_PAYLOAD {
                ir.wide_range(WideRangeId::new(desc.payload_start))
                    .ok_or(CodecError::InvalidLayout)?
                    .lb
            } else {
                desc.lb_or_aux as i128
            };
            decode_semi_constrained_int_i128(reader, lb)
        }
        UperRegime::Unconstrained => {
            if extensible {
                let _ = reader.read_bit()?;
            }
            decode_unconstrained_int_i128(reader)
        }
        UperRegime::NormallySmall => Ok(decode_normally_small_nonneg_int(reader)? as i128),
        _ => Err(CodecError::InvalidLayout),
    }
}

/// Encodes `val` as an IR-described `INTEGER` using the UPER regime in `desc`.
fn encode_ir_integer(
    writer: &mut BitWriter<'_>,
    ir: &IrTables<'_>,
    desc: &UperTypeDesc,
    val: i128,
) -> Result<(), CodecError> {
    let regime = desc.regime().ok_or(CodecError::InvalidLayout)?;
    let extensible = desc.is_extensible();
    match regime {
        UperRegime::ZeroBits => {
            let lb = if desc.payload_start != NO_PAYLOAD {
                ir.wide_range(WideRangeId::new(desc.payload_start))
                    .ok_or(CodecError::InvalidLayout)?
                    .lb
            } else {
                desc.lb_or_aux as i128
            };
            if extensible {
                if val == lb {
                    writer.write_bit(false)
                } else {
                    writer.write_bit(true)?;
                    encode_unconstrained_int_i128(writer, val)
                }
            } else if val == lb {
                Ok(())
            } else {
                Err(CodecError::InvalidConstraint)
            }
        }
        UperRegime::ConstrainedBitField => {
            if desc.payload_start != NO_PAYLOAD {
                let wide = ir
                    .wide_range(WideRangeId::new(desc.payload_start))
                    .ok_or(CodecError::InvalidLayout)?;
                if extensible {
                    if val >= wide.lb && val <= wide.ub {
                        writer.write_bit(false)?;
                        encode_wide_constrained_int(writer, wide.lb, wide.ub, val)
                    } else {
                        writer.write_bit(true)?;
                        encode_unconstrained_int_i128(writer, val)
                    }
                } else {
                    encode_wide_constrained_int(writer, wide.lb, wide.ub, val)
                }
            } else if extensible {
                if let Ok(v64) = i64::try_from(val) {
                    encode_extensible_int(writer, desc.lb_or_aux, desc.range_or_ub as u64, v64)
                } else {
                    writer.write_bit(true)?;
                    encode_unconstrained_int_i128(writer, val)
                }
            } else {
                let v = i64::try_from(val).map_err(|_| CodecError::InvalidConstraint)?;
                encode_constrained_int(writer, desc.lb_or_aux, desc.range_or_ub as u64, v)
            }
        }
        UperRegime::SemiConstrained => {
            let lb = if desc.payload_start != NO_PAYLOAD {
                ir.wide_range(WideRangeId::new(desc.payload_start))
                    .ok_or(CodecError::InvalidLayout)?
                    .lb
            } else {
                desc.lb_or_aux as i128
            };
            if extensible {
                if val >= lb {
                    writer.write_bit(false)?;
                    encode_semi_constrained_int_i128(writer, lb, val)
                } else {
                    writer.write_bit(true)?;
                    encode_unconstrained_int_i128(writer, val)
                }
            } else {
                encode_semi_constrained_int_i128(writer, lb, val)
            }
        }
        UperRegime::Unconstrained => {
            if extensible {
                writer.write_bit(false)?;
            }
            encode_unconstrained_int_i128(writer, val)
        }
        UperRegime::NormallySmall => {
            let v = u64::try_from(val).map_err(|_| CodecError::InvalidConstraint)?;
            encode_normally_small_nonneg_int(writer, v)
        }
        _ => Err(CodecError::InvalidLayout),
    }
}

/// Writes an `i128` value into a validated integer storage slot.
///
/// # Safety
/// `dst` must be aligned and writable for the concrete integer type corresponding to `kind`.
unsafe fn write_int_to_storage(
    dst: *mut u8,
    kind: FieldStorageKind,
    val: i128,
) -> Result<(), CodecError> {
    match kind {
        FieldStorageKind::U8 => {
            let v = u8::try_from(val).map_err(|_| CodecError::InvalidConstraint)?;
            // SAFETY: `dst` is validated for `u8`.
            unsafe { dst.cast::<u8>().write(v) };
            Ok(())
        }
        FieldStorageKind::U16 => {
            let v = u16::try_from(val).map_err(|_| CodecError::InvalidConstraint)?;
            // SAFETY: `dst` is validated for `u16`.
            unsafe { dst.cast::<u16>().write(v) };
            Ok(())
        }
        FieldStorageKind::U32 => {
            let v = u32::try_from(val).map_err(|_| CodecError::InvalidConstraint)?;
            // SAFETY: `dst` is validated for `u32`.
            unsafe { dst.cast::<u32>().write(v) };
            Ok(())
        }
        FieldStorageKind::U64 => {
            let v = u64::try_from(val).map_err(|_| CodecError::InvalidConstraint)?;
            // SAFETY: `dst` is validated for `u64`.
            unsafe { dst.cast::<u64>().write(v) };
            Ok(())
        }
        FieldStorageKind::I8 => {
            let v = i8::try_from(val).map_err(|_| CodecError::InvalidConstraint)?;
            // SAFETY: `dst` is validated for `i8`.
            unsafe { dst.cast::<i8>().write(v) };
            Ok(())
        }
        FieldStorageKind::I16 => {
            let v = i16::try_from(val).map_err(|_| CodecError::InvalidConstraint)?;
            // SAFETY: `dst` is validated for `i16`.
            unsafe { dst.cast::<i16>().write(v) };
            Ok(())
        }
        FieldStorageKind::I32 => {
            let v = i32::try_from(val).map_err(|_| CodecError::InvalidConstraint)?;
            // SAFETY: `dst` is validated for `i32`.
            unsafe { dst.cast::<i32>().write(v) };
            Ok(())
        }
        FieldStorageKind::I64 => {
            let v = i64::try_from(val).map_err(|_| CodecError::InvalidConstraint)?;
            // SAFETY: `dst` is validated for `i64`.
            unsafe { dst.cast::<i64>().write(v) };
            Ok(())
        }
        FieldStorageKind::I128 => {
            // SAFETY: `dst` is validated for `i128`.
            unsafe { dst.cast::<i128>().write(val) };
            Ok(())
        }
        _ => Err(CodecError::InvalidLayout),
    }
}

/// Reads an integer from a validated storage slot as `i128`.
///
/// # Safety
/// `src` must point to an initialized, aligned value of the concrete integer type for `kind`.
unsafe fn read_int_from_storage(src: *const u8, kind: FieldStorageKind) -> Result<i128, CodecError> {
    match kind {
        FieldStorageKind::U8 => {
            // SAFETY: Caller guarantees `src` points to an initialized, aligned `u8`.
            Ok(unsafe { src.cast::<u8>().read() } as i128)
        }
        FieldStorageKind::U16 => {
            // SAFETY: Caller guarantees `src` points to an initialized, aligned `u16`.
            Ok(unsafe { src.cast::<u16>().read() } as i128)
        }
        FieldStorageKind::U32 => {
            // SAFETY: Caller guarantees `src` points to an initialized, aligned `u32`.
            Ok(unsafe { src.cast::<u32>().read() } as i128)
        }
        FieldStorageKind::U64 => {
            // SAFETY: Caller guarantees `src` points to an initialized, aligned `u64`.
            Ok(unsafe { src.cast::<u64>().read() } as i128)
        }
        FieldStorageKind::I8 => {
            // SAFETY: Caller guarantees `src` points to an initialized, aligned `i8`.
            Ok(unsafe { src.cast::<i8>().read() } as i128)
        }
        FieldStorageKind::I16 => {
            // SAFETY: Caller guarantees `src` points to an initialized, aligned `i16`.
            Ok(unsafe { src.cast::<i16>().read() } as i128)
        }
        FieldStorageKind::I32 => {
            // SAFETY: Caller guarantees `src` points to an initialized, aligned `i32`.
            Ok(unsafe { src.cast::<i32>().read() } as i128)
        }
        FieldStorageKind::I64 => {
            // SAFETY: Caller guarantees `src` points to an initialized, aligned `i64`.
            Ok(unsafe { src.cast::<i64>().read() } as i128)
        }
        FieldStorageKind::I128 => {
            // SAFETY: Caller guarantees `src` points to an initialized, aligned `i128`.
            Ok(unsafe { src.cast::<i128>().read() })
        }
        _ => Err(CodecError::InvalidLayout),
    }
}

/// Maps a known-multiplier [`TypeKind`] to [`KnownMultiplierKind`].
#[inline]
const fn type_kind_to_known_multiplier(kind: TypeKind) -> Result<KnownMultiplierKind, CodecError> {
    match kind {
        TypeKind::NumericString => Ok(KnownMultiplierKind::Numeric),
        TypeKind::PrintableString => Ok(KnownMultiplierKind::Printable),
        TypeKind::VisibleString => Ok(KnownMultiplierKind::Visible),
        TypeKind::IA5String => Ok(KnownMultiplierKind::Ia5),
        _ => Err(CodecError::InvalidLayout),
    }
}

/// Helper to read a typed value from a raw `*const u8` pointer inside a [`CustomEncodeFn`].
///
/// # Safety
/// `src` must be properly aligned and point to an initialized value of type `T`.
#[inline]
pub unsafe fn custom_read_ref<'a, T>(src: *const u8) -> &'a T {
    // SAFETY: Caller guarantees `src` is properly aligned and points to an initialized `T`.
    unsafe { &*src.cast::<T>() }
}

/// Helper to write a typed value into a raw `*mut u8` pointer inside a [`CustomDecodeFn`].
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

/// Fast trusted recursive Tier 0 `SEQUENCE` decoder operating on a raw `dst` struct buffer.
///
/// Eliminates per-field runtime layout validation (`debug_assert!`-only) and uses specialized
/// loops for `preamble_bits == 0` (all mandatory) and sparse optional bitmaps.
///
/// # Safety
/// - `dst` must point to at least `schema.structs[struct_idx].struct_size` uniquely owned,
///   writable bytes aligned to `schema.structs[struct_idx].struct_align`.
/// - `schema.structs[struct_idx]` and all transitively referenced descriptors must be in bounds
///   and match the exact `#[repr(C)]` layout and `'a` lifetime of the target Rust struct at `dst`.
pub unsafe fn decode_struct_into_trusted<'a>(
    reader: &mut BitReader<'a>,
    arena: &mut BumpArena<'a>,
    schema: &UperTableSchema<'_>,
    struct_idx: usize,
    dst: *mut u8,
    depth: usize,
) -> Result<(), CodecError> {
    if depth >= MAX_NESTING_DEPTH as usize {
        return Err(CodecError::DepthExceeded);
    }
    debug_assert!(struct_idx < schema.structs.len());
    // SAFETY: Caller guarantees `struct_idx < schema.structs.len()`.
    let layout = unsafe { schema.structs.get_unchecked(struct_idx) };
    let start = layout.fields_start as usize;
    let end = start + layout.root_field_count as usize;
    debug_assert!(end <= schema.fields.len());
    // SAFETY: Caller guarantees `fields_start..fields_start + root_field_count` is in bounds.
    let fields = unsafe { schema.fields.get_unchecked(start..end) };

    // X.691 §19.1: Extension marker bit ALWAYS precedes root preamble bitmap.
    let has_extensions = if layout.is_extensible() {
        reader.read_bit()?
    } else {
        false
    };

    let preamble_bits = layout.preamble_bits as usize;
    if preamble_bits == 0 {
        // Fast path 1: All-mandatory struct — zero preamble checks!
        for field in fields {
            // SAFETY: Caller guarantees `field.byte_offset` is aligned and in bounds of `dst`.
            unsafe {
                decode_field_trusted(
                    reader,
                    arena,
                    schema,
                    field,
                    dst,
                    dst.add(field.byte_offset as usize),
                    depth,
                )?;
            }
        }
    } else if preamble_bits <= 64 {
        let bitmap = reader.read_bits(preamble_bits as u32)?;
        if bitmap == 0 {
            if preamble_bits == fields.len() {
                // Fast path 2a: All fields optional & all absent — write `0u8` tags only!
                for field in fields {
                    // SAFETY: Caller guarantees `field.byte_offset` is the `AsnOpt` tag byte.
                    unsafe {
                        dst.add(field.byte_offset as usize).write(0u8);
                    }
                }
            } else {
                // Fast path 2b: Mixed mandatory + optional, all optionals absent.
                for field in fields {
                    let base_off = field.byte_offset as usize;
                    if field.has_preamble_bit() {
                        // SAFETY: `base_off` is the `AsnOpt` discriminant byte.
                        unsafe {
                            dst.add(base_off).write(0u8);
                        }
                    } else {
                        // SAFETY: `base_off` is aligned and in bounds for this mandatory field.
                        unsafe {
                            decode_field_trusted(
                                reader,
                                arena,
                                schema,
                                field,
                                dst,
                                dst.add(base_off),
                                depth,
                            )?;
                        }
                    }
                }
            }
        } else {
            let mut bit_mask = 1u64 << (preamble_bits - 1);
            for field in fields {
                let base_off = field.byte_offset as usize;
                if field.has_preamble_bit() {
                    let is_present = (bitmap & bit_mask) != 0;
                    bit_mask >>= 1;
                    if !is_present {
                        // SAFETY: `base_off` is the `AsnOpt` discriminant byte.
                        unsafe {
                            dst.add(base_off).write(0u8);
                        }
                        continue;
                    }
                    let val_off = base_off + field.value_rel_offset as usize;
                    // SAFETY: `val_off` is aligned and in bounds for the inner payload; writing
                    // `1u8` after payload decode completes `AsnOpt::Some(v)`.
                    unsafe {
                        decode_field_trusted(
                            reader,
                            arena,
                            schema,
                            field,
                            dst,
                            dst.add(val_off),
                            depth,
                        )?;
                        dst.add(base_off).write(1u8);
                    }
                } else {
                    // SAFETY: `base_off` is aligned and in bounds for this mandatory field.
                    unsafe {
                        decode_field_trusted(
                            reader,
                            arena,
                            schema,
                            field,
                            dst,
                            dst.add(base_off),
                            depth,
                        )?;
                    }
                }
            }
        }
    } else {
        // Large preamble (> 64 optional fields): stack buffer up to 512 bits, arena fallback above.
        let byte_len = preamble_bits.div_ceil(8);
        let mut stack_buf = [0u8; 64];
        let buf: &mut [u8] = if byte_len <= stack_buf.len() {
            &mut stack_buf[..byte_len]
        } else {
            arena.alloc_bytes(byte_len, 1)?
        };
        let full_bytes = preamble_bits >> 3;
        let rem_bits = (preamble_bits & 7) as u32;
        if full_bytes > 0 {
            reader.read_unaligned_bytes(&mut buf[..full_bytes])?;
        }
        if rem_bits > 0 {
            let tail = reader.read_bits(rem_bits)? as u8;
            buf[full_bytes] = tail << (8 - rem_bits);
        }
        let mut opt_idx = 0usize;
        for field in fields {
            let base_off = field.byte_offset as usize;
            if field.has_preamble_bit() {
                // SAFETY: `opt_idx < preamble_bits` implies `opt_idx >> 3 < byte_len`.
                let b = unsafe { *buf.get_unchecked(opt_idx >> 3) };
                let is_present = ((b >> (7 - (opt_idx & 7))) & 1) != 0;
                opt_idx += 1;
                if !is_present {
                    // SAFETY: `base_off` is the `AsnOpt` discriminant byte.
                    unsafe {
                        dst.add(base_off).write(0u8);
                    }
                    continue;
                }
                let val_off = base_off + field.value_rel_offset as usize;
                // SAFETY: `val_off` is aligned and in bounds for the inner payload.
                unsafe {
                    decode_field_trusted(
                        reader,
                        arena,
                        schema,
                        field,
                        dst,
                        dst.add(val_off),
                        depth,
                    )?;
                    dst.add(base_off).write(1u8);
                }
            } else {
                // SAFETY: `base_off` is aligned and in bounds for this mandatory field.
                unsafe {
                    decode_field_trusted(
                        reader,
                        arena,
                        schema,
                        field,
                        dst,
                        dst.add(base_off),
                        depth,
                    )?;
                }
            }
        }
    }

    // X.691 §19.7–§19.9: Handle known extension additions or skip unknown extensions.
    if layout.ext_desc_idx != NO_EXT_DESC {
        // SAFETY: Caller guarantees `layout.ext_desc_idx` and all extension field layouts match `dst`.
        unsafe {
            decode_struct_extensions_trusted(
                reader,
                arena,
                schema,
                layout,
                dst,
                has_extensions,
                depth,
            )?;
        }
    } else if has_extensions {
        skip_unknown_extensions(reader)?;
    }
    Ok(())
}

/// Fast trusted recursive Tier 0 `SEQUENCE` encoder operating on a raw `src` struct pointer.
///
/// # Safety
/// - `src` must point to an initialized `#[repr(C)]` struct matching `schema.structs[struct_idx]`.
/// - `schema.structs[struct_idx]` and all transitively referenced descriptors must be in bounds
///   and match the exact `#[repr(C)]` layout of the struct at `src`.
pub unsafe fn encode_struct_from_trusted(
    writer: &mut BitWriter<'_>,
    predictor: &mut OpenTypeLenPredictor,
    schema: &UperTableSchema<'_>,
    struct_idx: usize,
    src: *const u8,
    depth: usize,
) -> Result<(), CodecError> {
    if depth >= MAX_NESTING_DEPTH as usize {
        return Err(CodecError::DepthExceeded);
    }
    debug_assert!(struct_idx < schema.structs.len());
    // SAFETY: Caller guarantees `struct_idx < schema.structs.len()`.
    let layout = unsafe { schema.structs.get_unchecked(struct_idx) };
    let start = layout.fields_start as usize;
    let end = start + layout.root_field_count as usize;
    debug_assert!(end <= schema.fields.len());
    // SAFETY: Caller guarantees `fields_start..fields_start + root_field_count` is in bounds.
    let fields = unsafe { schema.fields.get_unchecked(start..end) };

    // X.691 §19.1: Check known extension additions (if any) before emitting extension marker.
    let any_ext = if layout.ext_desc_idx != NO_EXT_DESC {
        // SAFETY: Caller guarantees `layout.ext_desc_idx` and all extension fields match `src`.
        unsafe { scan_struct_extensions_trusted(schema, layout, src) }
    } else {
        false
    };
    if layout.is_extensible() {
        writer.write_bit(any_ext)?;
    }

    let preamble_bits = layout.preamble_bits as usize;
    if preamble_bits == 0 {
        // Fast path 1: All-mandatory struct — zero preamble pass!
        for field in fields {
            // SAFETY: Caller guarantees `field.byte_offset` is aligned and initialized in `src`.
            unsafe {
                encode_field_trusted(
                    writer,
                    predictor,
                    schema,
                    field,
                    src.add(field.byte_offset as usize),
                    depth,
                )?;
            }
        }
    } else if preamble_bits <= 64 {
        let mut bitmap = 0u64;
        if preamble_bits == fields.len() {
            // Pass 1 (all-optional): build bitmap in tight loop without `has_preamble_bit` check.
            for field in fields {
                // SAFETY: `field.byte_offset` points to `AsnOpt`'s `0u8`/`1u8` discriminant byte.
                let present = unsafe { *src.add(field.byte_offset as usize) != 0 };
                bitmap = (bitmap << 1) | (present as u64);
            }
            writer.write_bits(bitmap, preamble_bits as u32)?;
            if bitmap != 0 {
                // Pass 2 (all-optional sparse jump via `leading_zeros`).
                let mut rem = bitmap << (64 - preamble_bits);
                while rem != 0 {
                    let idx = rem.leading_zeros() as usize;
                    rem &= !(1u64 << (63 - idx));
                    // SAFETY: `idx < preamble_bits == fields.len()`.
                    let field = unsafe { fields.get_unchecked(idx) };
                    let val_off = (field.byte_offset as usize) + (field.value_rel_offset as usize);
                    // SAFETY: Bit was set, so `AsnOpt::Some(v)` payload at `val_off` is initialized.
                    unsafe {
                        encode_field_trusted(
                            writer,
                            predictor,
                            schema,
                            field,
                            src.add(val_off),
                            depth,
                        )?;
                    }
                }
            }
        } else {
            // Pass 1 (mixed mandatory + optional): collect bitmap in one pass.
            for field in fields {
                if field.has_preamble_bit() {
                    // SAFETY: `field.byte_offset` points to `AsnOpt`'s `0u8`/`1u8` discriminant byte.
                    let present = unsafe { *src.add(field.byte_offset as usize) != 0 };
                    bitmap = (bitmap << 1) | (present as u64);
                }
            }
            writer.write_bits(bitmap, preamble_bits as u32)?;
            if bitmap == 0 {
                for field in fields {
                    if !field.has_preamble_bit() {
                        // SAFETY: Mandatory field at `field.byte_offset` is initialized.
                        unsafe {
                            encode_field_trusted(
                                writer,
                                predictor,
                                schema,
                                field,
                                src.add(field.byte_offset as usize),
                                depth,
                            )?;
                        }
                    }
                }
            } else {
                let mut bit_mask = 1u64 << (preamble_bits - 1);
                for field in fields {
                    let base_off = field.byte_offset as usize;
                    if field.has_preamble_bit() {
                        let is_present = (bitmap & bit_mask) != 0;
                        bit_mask >>= 1;
                        if !is_present {
                            continue;
                        }
                        let val_off = base_off + field.value_rel_offset as usize;
                        // SAFETY: `is_present` guarantees payload at `val_off` is initialized.
                        unsafe {
                            encode_field_trusted(
                                writer,
                                predictor,
                                schema,
                                field,
                                src.add(val_off),
                                depth,
                            )?;
                        }
                    } else {
                        // SAFETY: Mandatory field at `base_off` is initialized.
                        unsafe {
                            encode_field_trusted(
                                writer,
                                predictor,
                                schema,
                                field,
                                src.add(base_off),
                                depth,
                            )?;
                        }
                    }
                }
            }
        }
    } else {
        // Large preamble (> 64 optional fields).
        for field in fields {
            if field.has_preamble_bit() {
                // SAFETY: `field.byte_offset` points to `AsnOpt`'s `0u8`/`1u8` discriminant byte.
                let present = unsafe { *src.add(field.byte_offset as usize) != 0 };
                writer.write_bit(present)?;
            }
        }
        for field in fields {
            let base_off = field.byte_offset as usize;
            let val_off = if field.has_preamble_bit() {
                // SAFETY: `base_off` points to `AsnOpt`'s `0u8`/`1u8` discriminant byte.
                let present = unsafe { *src.add(base_off) != 0 };
                if !present {
                    continue;
                }
                base_off + field.value_rel_offset as usize
            } else {
                base_off
            };
            // SAFETY: Field at `val_off` is initialized.
            unsafe {
                encode_field_trusted(writer, predictor, schema, field, src.add(val_off), depth)?;
            }
        }
    }

    // X.691 §19.7–§19.9: Encode present known extension additions & groups.
    if any_ext {
        // SAFETY: Caller guarantees `layout.ext_desc_idx` and all extension fields match `src`.
        unsafe {
            encode_struct_extensions(writer, predictor, schema, struct_idx, layout, src, depth, true)?;
        }
    }

    Ok(())
}

/// Fast trusted field decoder: resolves common primitives & micro-ops inline with ZERO IR lookups.
///
/// # Safety
/// `dst` must point to properly aligned, writable storage matching `field` for lifetime `'a`,
/// and `struct_base` must point to the enclosing struct (for `KeyedOpenType` sibling key reads).
#[inline]
#[allow(clippy::too_many_arguments)]
unsafe fn decode_field_trusted<'a>(
    reader: &mut BitReader<'a>,
    arena: &mut BumpArena<'a>,
    schema: &UperTableSchema<'_>,
    field: &FieldLayoutEntry,
    struct_base: *const u8,
    dst: *mut u8,
    depth: usize,
) -> Result<(), CodecError> {
    let kind = field.kind().ok_or(CodecError::InvalidLayout)?;
    match kind {
        FieldStorageKind::Bool => {
            let v = decode_bool(reader)?;
            // SAFETY: Caller guarantees `dst` is aligned and writable for `bool`.
            unsafe { dst.cast::<bool>().write(v) };
            Ok(())
        }
        FieldStorageKind::InlineBytes => {
            let n = field.aux_idx as usize;
            // SAFETY: Caller guarantees `dst` spans `n` writable bytes.
            let dst_slice = unsafe { slice::from_raw_parts_mut(dst, n) };
            reader.read_unaligned_bytes(dst_slice)
        }
        FieldStorageKind::Null => Ok(()),
        FieldStorageKind::OpenTypeSlice => {
            let raw = decode_open_type_slice(reader, arena)?;
            // SAFETY: Caller guarantees `dst` is aligned and writable for `&'a [u8]`.
            unsafe { dst.cast::<&'a [u8]>().write(raw) };
            Ok(())
        }
        FieldStorageKind::FastRootEnumU8
        | FieldStorageKind::FastRootEnumU16
        | FieldStorageKind::FastRootEnumU32
        | FieldStorageKind::FastFixedBitsU8
        | FieldStorageKind::FastFixedBitsU16
        | FieldStorageKind::FastFixedBitsU32
        | FieldStorageKind::FastFixedBitsU64
        | FieldStorageKind::FastConstrainedU8
        | FieldStorageKind::FastConstrainedU16
        | FieldStorageKind::FastConstrainedU32
        | FieldStorageKind::FastConstrainedI8
        | FieldStorageKind::FastConstrainedI16
        | FieldStorageKind::FastConstrainedI32
        | FieldStorageKind::FastExtEnum => {
            // SAFETY: Caller guarantees `dst` is aligned and writable for `kind`.
            unsafe { decode_fast_primitive(reader, field, kind, dst) }
        }
        FieldStorageKind::BitWindowRun => {
            // SAFETY: Caller guarantees `dst` and all slots in `bit_window_runs[aux_idx]` are valid.
            unsafe { decode_bit_window_run_trusted(reader, schema, field.aux_idx, dst) }
        }
        FieldStorageKind::SeqOfTableStruct => {
            // SAFETY: Caller guarantees `dst` is aligned and writable for `&'a [Elem]`.
            unsafe {
                decode_seq_of_table_struct(reader, arena, schema, field.aux_idx, dst, depth, true)
            }
        }
        FieldStorageKind::BatchConstrainedInt => {
            // SAFETY: Caller guarantees `dst` is aligned and writable for `&'a [T]`.
            unsafe { decode_batch_constrained_int(reader, arena, schema, field.aux_idx, dst) }
        }
        FieldStorageKind::Choice => {
            // SAFETY: Caller guarantees `dst` matches `schema.choices[field.aux_idx]`.
            unsafe {
                decode_choice_into_trusted(
                    reader,
                    arena,
                    schema,
                    field.aux_idx as usize,
                    dst,
                    depth + 1,
                )
            }
        }
        FieldStorageKind::KeyedOpenType => {
            // SAFETY: Caller guarantees `dst` matches `schema.ioc_tables[field.aux_idx]` and
            // `struct_base + key_offset` holds the initialized sibling key.
            unsafe {
                decode_keyed_open_type(
                    reader,
                    arena,
                    schema,
                    field.aux_idx,
                    struct_base,
                    usize::MAX,
                    dst,
                    depth,
                    true,
                )
            }
        }
        FieldStorageKind::NestedStruct => {
            // SAFETY: Caller guarantees `dst` matches `schema.structs[field.aux_idx]`.
            unsafe {
                decode_struct_into_trusted(
                    reader,
                    arena,
                    schema,
                    field.aux_idx as usize,
                    dst,
                    depth + 1,
                )
            }
        }
        FieldStorageKind::Custom => {
            if let Some(dispatch_fn) = schema.custom_decode_dispatch {
                // SAFETY: Caller guarantees `dst` matches `schema.custom_meta[field.aux_idx]`.
                return unsafe { dispatch_fn(field.aux_idx, reader, arena, dst) };
            }
            debug_assert!((field.aux_idx as usize) < schema.custom_codecs.len());
            // SAFETY: Caller guarantees `field.aux_idx` is in bounds of `custom_codecs`.
            let custom = unsafe { schema.custom_codecs.get_unchecked(field.aux_idx as usize) };
            // SAFETY: Caller guarantees `dst` matches `custom`.
            unsafe { (custom.decode)(reader, arena, dst) }
        }
        _ => {
            // SAFETY: Caller guarantees `dst` is aligned and writable for `kind`.
            unsafe { decode_field_ir(reader, arena, schema, field, kind, dst) }
        }
    }
}

/// Fast trusted field encoder: resolves common primitives & micro-ops inline with ZERO IR lookups.
///
/// # Safety
/// `src` must point to an initialized, properly aligned value matching `field`.
#[inline]
unsafe fn encode_field_trusted(
    writer: &mut BitWriter<'_>,
    predictor: &mut OpenTypeLenPredictor,
    schema: &UperTableSchema<'_>,
    field: &FieldLayoutEntry,
    src: *const u8,
    depth: usize,
) -> Result<(), CodecError> {
    let kind = field.kind().ok_or(CodecError::InvalidLayout)?;
    match kind {
        FieldStorageKind::Bool => {
            // SAFETY: Caller guarantees `src` points to an initialized `bool`.
            let v = unsafe { src.cast::<bool>().read() };
            encode_bool(writer, v)
        }
        FieldStorageKind::InlineBytes => {
            let n = field.aux_idx as usize;
            // SAFETY: Caller guarantees `src` spans `n` initialized bytes.
            let src_slice = unsafe { slice::from_raw_parts(src, n) };
            writer.write_unaligned_bytes(src_slice)
        }
        FieldStorageKind::Null => Ok(()),
        FieldStorageKind::OpenTypeSlice => {
            // SAFETY: Caller guarantees `src` points to an initialized `&[u8]`.
            let raw = unsafe { src.cast::<&[u8]>().read() };
            encode_open_type_raw(writer, raw)
        }
        FieldStorageKind::FastRootEnumU8
        | FieldStorageKind::FastRootEnumU16
        | FieldStorageKind::FastRootEnumU32
        | FieldStorageKind::FastFixedBitsU8
        | FieldStorageKind::FastFixedBitsU16
        | FieldStorageKind::FastFixedBitsU32
        | FieldStorageKind::FastFixedBitsU64
        | FieldStorageKind::FastConstrainedU8
        | FieldStorageKind::FastConstrainedU16
        | FieldStorageKind::FastConstrainedU32
        | FieldStorageKind::FastConstrainedI8
        | FieldStorageKind::FastConstrainedI16
        | FieldStorageKind::FastConstrainedI32
        | FieldStorageKind::FastExtEnum => {
            // SAFETY: Caller guarantees `src` points to an initialized value for `kind`.
            unsafe { encode_fast_primitive(writer, field, kind, src) }
        }
        FieldStorageKind::BitWindowRun => {
            // SAFETY: Caller guarantees `src` and all slots in `bit_window_runs[aux_idx]` are valid.
            unsafe { encode_bit_window_run_trusted(writer, schema, field.aux_idx, src) }
        }
        FieldStorageKind::SeqOfTableStruct => {
            // SAFETY: Caller guarantees `src` points to an initialized `&[Elem]`.
            unsafe {
                encode_seq_of_table_struct(
                    writer,
                    predictor,
                    schema,
                    field.aux_idx,
                    src,
                    depth,
                    true,
                )
            }
        }
        FieldStorageKind::BatchConstrainedInt => {
            // SAFETY: Caller guarantees `src` points to an initialized `&[T]`.
            unsafe { encode_batch_constrained_int(writer, schema, field.aux_idx, src) }
        }
        FieldStorageKind::Choice => {
            // SAFETY: Caller guarantees `src` matches `schema.choices[field.aux_idx]`.
            unsafe {
                encode_choice_from_trusted(
                    writer,
                    predictor,
                    schema,
                    field.aux_idx as usize,
                    src,
                    depth + 1,
                )
            }
        }
        FieldStorageKind::KeyedOpenType => {
            // SAFETY: Caller guarantees `src` matches `schema.ioc_tables[field.aux_idx]`.
            unsafe {
                encode_keyed_open_type(writer, predictor, schema, field.aux_idx, src, depth, true)
            }
        }
        FieldStorageKind::NestedStruct => {
            // SAFETY: Caller guarantees `src` matches `schema.structs[field.aux_idx]`.
            unsafe {
                encode_struct_from_trusted(
                    writer,
                    predictor,
                    schema,
                    field.aux_idx as usize,
                    src,
                    depth + 1,
                )
            }
        }
        FieldStorageKind::Custom => {
            if let Some(dispatch_fn) = schema.custom_encode_dispatch {
                // SAFETY: Caller guarantees `src` matches `schema.custom_meta[field.aux_idx]`.
                return unsafe { dispatch_fn(field.aux_idx, writer, predictor, src) };
            }
            debug_assert!((field.aux_idx as usize) < schema.custom_codecs.len());
            // SAFETY: Caller guarantees `field.aux_idx` is in bounds of `custom_codecs`.
            let custom = unsafe { schema.custom_codecs.get_unchecked(field.aux_idx as usize) };
            // SAFETY: Caller guarantees `src` matches `custom`.
            unsafe { (custom.encode)(writer, predictor, src) }
        }
        _ => {
            // SAFETY: Caller guarantees `src` points to an initialized value for `kind`.
            unsafe { encode_field_ir(writer, schema, field, kind, src) }
        }
    }
}

/// Inline UPER constrained integer decoder (`lb: i64`, `range = ub - lb + 1`, `range >= 1`).
#[inline(always)]
fn decode_fast_constrained_i64(
    reader: &mut BitReader<'_>,
    lb: i64,
    range: u64,
) -> Result<i64, CodecError> {
    if range == 0 {
        return Err(CodecError::InvalidConstraint);
    }
    if range == 1 {
        return Ok(lb);
    }
    let bits = 64 - (range - 1).leading_zeros();
    let off = reader.read_bits(bits)?;
    if off >= range {
        return Err(CodecError::InvalidConstraint);
    }
    Ok(lb + off as i64)
}

/// Inline UPER constrained integer encoder (`lb: i64`, `range = ub - lb + 1`, `range >= 1`).
#[inline(always)]
fn encode_fast_constrained_i64(
    writer: &mut BitWriter<'_>,
    lb: i64,
    range: u64,
    val: i64,
) -> Result<(), CodecError> {
    if range == 0 || val < lb {
        return Err(CodecError::InvalidConstraint);
    }
    let off = (val - lb) as u64;
    if off >= range {
        return Err(CodecError::InvalidConstraint);
    }
    if range == 1 {
        return Ok(());
    }
    let bits = 64 - (range - 1).leading_zeros();
    writer.write_bits(off, bits)
}

/// Decodes a pre-baked fast primitive (`FastRootEnum*`, `FastFixedBits*`, `FastConstrained*`)
/// with ZERO IR table lookups.
///
/// # Safety
/// `dst` must be aligned and writable for the scalar type corresponding to `kind`.
#[inline]
unsafe fn decode_fast_primitive(
    reader: &mut BitReader<'_>,
    field: &FieldLayoutEntry,
    kind: FieldStorageKind,
    dst: *mut u8,
) -> Result<(), CodecError> {
    match kind {
        FieldStorageKind::FastRootEnumU8 => {
            let root_count = field.aux_idx as u32;
            let EnumIndex::Root(v) = decode_enumerated(reader, root_count, false)? else {
                return Err(CodecError::InvalidEnumIndex);
            };
            let v = u8::try_from(v).map_err(|_| CodecError::InvalidEnumIndex)?;
            // SAFETY: Caller guarantees `dst` is aligned and writable for `u8`.
            unsafe { dst.cast::<u8>().write(v) };
            Ok(())
        }
        FieldStorageKind::FastRootEnumU16 => {
            let root_count = field.aux_idx as u32;
            let EnumIndex::Root(v) = decode_enumerated(reader, root_count, false)? else {
                return Err(CodecError::InvalidEnumIndex);
            };
            let v = u16::try_from(v).map_err(|_| CodecError::InvalidEnumIndex)?;
            // SAFETY: Caller guarantees `dst` is aligned and writable for `u16`.
            unsafe { dst.cast::<u16>().write(v) };
            Ok(())
        }
        FieldStorageKind::FastRootEnumU32 => {
            let root_count = if field.aux_idx != 0 {
                field.aux_idx as u32
            } else {
                field.type_id.0
            };
            let EnumIndex::Root(v) = decode_enumerated(reader, root_count, false)? else {
                return Err(CodecError::InvalidEnumIndex);
            };
            // SAFETY: Caller guarantees `dst` is aligned and writable for `u32`.
            unsafe { dst.cast::<u32>().write(v) };
            Ok(())
        }
        FieldStorageKind::FastFixedBitsU8 => {
            let n = field.aux_idx as u32;
            if n > 8 {
                return Err(CodecError::InvalidConstraint);
            }
            let v = decode_bit_string_fixed_u64(reader, n)? as u8;
            // SAFETY: Caller guarantees `dst` is aligned and writable for `u8`.
            unsafe { dst.cast::<u8>().write(v) };
            Ok(())
        }
        FieldStorageKind::FastFixedBitsU16 => {
            let n = field.aux_idx as u32;
            if n > 16 {
                return Err(CodecError::InvalidConstraint);
            }
            let v = decode_bit_string_fixed_u64(reader, n)? as u16;
            // SAFETY: Caller guarantees `dst` is aligned and writable for `u16`.
            unsafe { dst.cast::<u16>().write(v) };
            Ok(())
        }
        FieldStorageKind::FastFixedBitsU32 => {
            let n = field.aux_idx as u32;
            if n > 32 {
                return Err(CodecError::InvalidConstraint);
            }
            let v = decode_bit_string_fixed_u64(reader, n)? as u32;
            // SAFETY: Caller guarantees `dst` is aligned and writable for `u32`.
            unsafe { dst.cast::<u32>().write(v) };
            Ok(())
        }
        FieldStorageKind::FastFixedBitsU64 => {
            let n = field.aux_idx as u32;
            if n > 64 {
                return Err(CodecError::InvalidConstraint);
            }
            let v = decode_bit_string_fixed_u64(reader, n)?;
            // SAFETY: Caller guarantees `dst` is aligned and writable for `u64`.
            unsafe { dst.cast::<u64>().write(v) };
            Ok(())
        }
        FieldStorageKind::FastConstrainedU8 => {
            let v = decode_fast_constrained_i64(
                reader,
                field.aux_idx as i16 as i64,
                field.type_id.0 as u64,
            )?;
            let v = u8::try_from(v).map_err(|_| CodecError::InvalidConstraint)?;
            // SAFETY: Caller guarantees `dst` is aligned and writable for `u8`.
            unsafe { dst.cast::<u8>().write(v) };
            Ok(())
        }
        FieldStorageKind::FastConstrainedU16 => {
            let v = decode_fast_constrained_i64(
                reader,
                field.aux_idx as i16 as i64,
                field.type_id.0 as u64,
            )?;
            let v = u16::try_from(v).map_err(|_| CodecError::InvalidConstraint)?;
            // SAFETY: Caller guarantees `dst` is aligned and writable for `u16`.
            unsafe { dst.cast::<u16>().write(v) };
            Ok(())
        }
        FieldStorageKind::FastConstrainedU32 => {
            let v = decode_fast_constrained_i64(
                reader,
                field.aux_idx as i16 as i64,
                field.type_id.0 as u64,
            )?;
            let v = u32::try_from(v).map_err(|_| CodecError::InvalidConstraint)?;
            // SAFETY: Caller guarantees `dst` is aligned and writable for `u32`.
            unsafe { dst.cast::<u32>().write(v) };
            Ok(())
        }
        FieldStorageKind::FastConstrainedI8 => {
            let v = decode_fast_constrained_i64(
                reader,
                field.aux_idx as i16 as i64,
                field.type_id.0 as u64,
            )?;
            let v = i8::try_from(v).map_err(|_| CodecError::InvalidConstraint)?;
            // SAFETY: Caller guarantees `dst` is aligned and writable for `i8`.
            unsafe { dst.cast::<i8>().write(v) };
            Ok(())
        }
        FieldStorageKind::FastConstrainedI16 => {
            let v = decode_fast_constrained_i64(
                reader,
                field.aux_idx as i16 as i64,
                field.type_id.0 as u64,
            )?;
            let v = i16::try_from(v).map_err(|_| CodecError::InvalidConstraint)?;
            // SAFETY: Caller guarantees `dst` is aligned and writable for `i16`.
            unsafe { dst.cast::<i16>().write(v) };
            Ok(())
        }
        FieldStorageKind::FastConstrainedI32 => {
            let v = decode_fast_constrained_i64(
                reader,
                field.aux_idx as i16 as i64,
                field.type_id.0 as u64,
            )?;
            let v = i32::try_from(v).map_err(|_| CodecError::InvalidConstraint)?;
            // SAFETY: Caller guarantees `dst` is aligned and writable for `i32`.
            unsafe { dst.cast::<i32>().write(v) };
            Ok(())
        }
        FieldStorageKind::FastExtEnum => {
            let root_count = field.aux_idx as u32;
            match decode_enumerated(reader, root_count, true)? {
                EnumIndex::Root(r) => {
                    // SAFETY: Caller guarantees `dst` is aligned to 4 and writable for 8B `#[repr(C, u16)]` enum.
                    unsafe { dst.cast::<u16>().write(r as u16) };
                }
                EnumIndex::Extension(e) => {
                    // SAFETY: RFC 2195 `#[repr(C, u16)]` enum with `UnknownExt(u32)` places tag at 0 and `u32` at offset 4.
                    unsafe {
                        dst.add(4).cast::<u32>().write(e);
                        dst.cast::<u16>().write(field.aux_idx);
                    }
                }
            }
            Ok(())
        }
        _ => Err(CodecError::InvalidLayout),
    }
}

/// Encodes a pre-baked fast primitive (`FastRootEnum*`, `FastFixedBits*`, `FastConstrained*`)
/// with ZERO IR table lookups.
///
/// # Safety
/// `src` must point to an initialized, aligned scalar corresponding to `kind`.
#[inline]
unsafe fn encode_fast_primitive(
    writer: &mut BitWriter<'_>,
    field: &FieldLayoutEntry,
    kind: FieldStorageKind,
    src: *const u8,
) -> Result<(), CodecError> {
    match kind {
        FieldStorageKind::FastRootEnumU8 => {
            // SAFETY: Caller guarantees `src` points to an initialized `u8`.
            let v = unsafe { src.cast::<u8>().read() } as u32;
            encode_enumerated(writer, field.aux_idx as u32, false, EnumIndex::Root(v))
        }
        FieldStorageKind::FastRootEnumU16 => {
            // SAFETY: Caller guarantees `src` points to an initialized `u16`.
            let v = unsafe { src.cast::<u16>().read() } as u32;
            encode_enumerated(writer, field.aux_idx as u32, false, EnumIndex::Root(v))
        }
        FieldStorageKind::FastRootEnumU32 => {
            let root_count = if field.aux_idx != 0 {
                field.aux_idx as u32
            } else {
                field.type_id.0
            };
            // SAFETY: Caller guarantees `src` points to an initialized `u32`.
            let v = unsafe { src.cast::<u32>().read() };
            encode_enumerated(writer, root_count, false, EnumIndex::Root(v))
        }
        FieldStorageKind::FastFixedBitsU8 => {
            let n = field.aux_idx as u32;
            if n > 8 {
                return Err(CodecError::InvalidConstraint);
            }
            // SAFETY: Caller guarantees `src` points to an initialized `u8`.
            let v = unsafe { src.cast::<u8>().read() } as u64;
            encode_bit_string_fixed_u64(writer, n, v)
        }
        FieldStorageKind::FastFixedBitsU16 => {
            let n = field.aux_idx as u32;
            if n > 16 {
                return Err(CodecError::InvalidConstraint);
            }
            // SAFETY: Caller guarantees `src` points to an initialized `u16`.
            let v = unsafe { src.cast::<u16>().read() } as u64;
            encode_bit_string_fixed_u64(writer, n, v)
        }
        FieldStorageKind::FastFixedBitsU32 => {
            let n = field.aux_idx as u32;
            if n > 32 {
                return Err(CodecError::InvalidConstraint);
            }
            // SAFETY: Caller guarantees `src` points to an initialized `u32`.
            let v = unsafe { src.cast::<u32>().read() } as u64;
            encode_bit_string_fixed_u64(writer, n, v)
        }
        FieldStorageKind::FastFixedBitsU64 => {
            let n = field.aux_idx as u32;
            if n > 64 {
                return Err(CodecError::InvalidConstraint);
            }
            // SAFETY: Caller guarantees `src` points to an initialized `u64`.
            let v = unsafe { src.cast::<u64>().read() };
            encode_bit_string_fixed_u64(writer, n, v)
        }
        FieldStorageKind::FastConstrainedU8 => {
            // SAFETY: Caller guarantees `src` points to an initialized `u8`.
            let v = unsafe { src.cast::<u8>().read() } as i64;
            encode_fast_constrained_i64(writer, field.aux_idx as i16 as i64, field.type_id.0 as u64, v)
        }
        FieldStorageKind::FastConstrainedU16 => {
            // SAFETY: Caller guarantees `src` points to an initialized `u16`.
            let v = unsafe { src.cast::<u16>().read() } as i64;
            encode_fast_constrained_i64(writer, field.aux_idx as i16 as i64, field.type_id.0 as u64, v)
        }
        FieldStorageKind::FastConstrainedU32 => {
            // SAFETY: Caller guarantees `src` points to an initialized `u32`.
            let v = unsafe { src.cast::<u32>().read() } as i64;
            encode_fast_constrained_i64(writer, field.aux_idx as i16 as i64, field.type_id.0 as u64, v)
        }
        FieldStorageKind::FastConstrainedI8 => {
            // SAFETY: Caller guarantees `src` points to an initialized `i8`.
            let v = unsafe { src.cast::<i8>().read() } as i64;
            encode_fast_constrained_i64(writer, field.aux_idx as i16 as i64, field.type_id.0 as u64, v)
        }
        FieldStorageKind::FastConstrainedI16 => {
            // SAFETY: Caller guarantees `src` points to an initialized `i16`.
            let v = unsafe { src.cast::<i16>().read() } as i64;
            encode_fast_constrained_i64(writer, field.aux_idx as i16 as i64, field.type_id.0 as u64, v)
        }
        FieldStorageKind::FastConstrainedI32 => {
            // SAFETY: Caller guarantees `src` points to an initialized `i32`.
            let v = unsafe { src.cast::<i32>().read() } as i64;
            encode_fast_constrained_i64(writer, field.aux_idx as i16 as i64, field.type_id.0 as u64, v)
        }
        FieldStorageKind::FastExtEnum => {
            let root_count = field.aux_idx;
            // SAFETY: Caller guarantees `src` points to an initialized 8B `#[repr(C, u16)]` enum.
            let tag = unsafe { src.cast::<u16>().read() };
            let idx = if tag < root_count {
                EnumIndex::Root(tag as u32)
            } else if tag == root_count {
                // SAFETY: `tag == root_count` is `UnknownExt(u32)`, whose payload sits at offset 4 (RFC 2195).
                let ext = unsafe { src.add(4).cast::<u32>().read() };
                EnumIndex::Extension(ext)
            } else {
                return Err(CodecError::InvalidEnumIndex);
            };
            encode_enumerated(writer, root_count as u32, true, idx)
        }
        _ => Err(CodecError::InvalidLayout),
    }
}

/// Bitmask for a `BitWindowSlot` width (`0..=64`).
#[inline(always)]
const fn slot_bit_mask(bit_width: u8) -> u64 {
    if bit_width == 0 {
        0
    } else if bit_width >= 64 {
        u64::MAX
    } else {
        (1u64 << bit_width) - 1
    }
}

/// Decodes one `BitWindowSlot` from `win` into `slot_ptr`.
///
/// # Safety
/// `slot_ptr` must be properly aligned and writable for `kind`.
#[inline(always)]
unsafe fn write_bit_window_slot(
    win: u64,
    slot: &BitWindowSlot,
    kind: BitWindowSlotKind,
    slot_ptr: *mut u8,
) -> Result<(), CodecError> {
    let raw = if slot.bit_width == 0 {
        0u64
    } else {
        (win >> slot.bit_shift) & slot_bit_mask(slot.bit_width)
    };
    if (slot.flags & BitWindowSlotFlags::CHECK_RANGE) != 0 && raw > slot.max_raw as u64 {
        return Err(CodecError::InvalidConstraint);
    }
    match kind {
        BitWindowSlotKind::Bool => {
            // SAFETY: Caller guarantees `slot_ptr` is aligned and writable for `bool`.
            unsafe { slot_ptr.cast::<bool>().write(raw != 0) };
        }
        BitWindowSlotKind::U8 => {
            let v = (slot.lb as i64 as u64).wrapping_add(raw) as u8;
            // SAFETY: Caller guarantees `slot_ptr` is aligned and writable for `u8`.
            unsafe { slot_ptr.cast::<u8>().write(v) };
        }
        BitWindowSlotKind::U16 => {
            let v = (slot.lb as i64 as u64).wrapping_add(raw) as u16;
            // SAFETY: Caller guarantees `slot_ptr` is aligned and writable for `u16`.
            unsafe { slot_ptr.cast::<u16>().write(v) };
        }
        BitWindowSlotKind::U32 => {
            let v = (slot.lb as i64 as u64).wrapping_add(raw) as u32;
            // SAFETY: Caller guarantees `slot_ptr` is aligned and writable for `u32`.
            unsafe { slot_ptr.cast::<u32>().write(v) };
        }
        BitWindowSlotKind::U64 => {
            let v = (slot.lb as i64 as u64).wrapping_add(raw);
            // SAFETY: Caller guarantees `slot_ptr` is aligned and writable for `u64`.
            unsafe { slot_ptr.cast::<u64>().write(v) };
        }
        BitWindowSlotKind::I8 => {
            let v = (slot.lb as i64).wrapping_add(raw as i64) as i8;
            // SAFETY: Caller guarantees `slot_ptr` is aligned and writable for `i8`.
            unsafe { slot_ptr.cast::<i8>().write(v) };
        }
        BitWindowSlotKind::I16 => {
            let v = (slot.lb as i64).wrapping_add(raw as i64) as i16;
            // SAFETY: Caller guarantees `slot_ptr` is aligned and writable for `i16`.
            unsafe { slot_ptr.cast::<i16>().write(v) };
        }
        BitWindowSlotKind::I32 => {
            let v = (slot.lb as i64).wrapping_add(raw as i64) as i32;
            // SAFETY: Caller guarantees `slot_ptr` is aligned and writable for `i32`.
            unsafe { slot_ptr.cast::<i32>().write(v) };
        }
        BitWindowSlotKind::I64 => {
            let v = (slot.lb as i64).wrapping_add(raw as i64);
            // SAFETY: Caller guarantees `slot_ptr` is aligned and writable for `i64`.
            unsafe { slot_ptr.cast::<i64>().write(v) };
        }
    }
    Ok(())
}

/// Reads and range-validates one `BitWindowSlot` from `slot_ptr`, returning its shifted bits.
///
/// # Safety
/// `slot_ptr` must point to an initialized, properly aligned scalar for `kind`.
#[inline(always)]
unsafe fn read_bit_window_slot(
    slot: &BitWindowSlot,
    kind: BitWindowSlotKind,
    slot_ptr: *const u8,
) -> Result<u64, CodecError> {
    let raw: u64 = match kind {
        BitWindowSlotKind::Bool => {
            // SAFETY: Caller guarantees `slot_ptr` points to an initialized `bool`.
            u64::from(unsafe { slot_ptr.cast::<bool>().read() })
        }
        BitWindowSlotKind::U8
        | BitWindowSlotKind::U16
        | BitWindowSlotKind::U32
        | BitWindowSlotKind::U64 => {
            let val: u64 = match kind {
                BitWindowSlotKind::U8 => {
                    // SAFETY: Caller guarantees `slot_ptr` points to an initialized `u8`.
                    (unsafe { slot_ptr.cast::<u8>().read() }) as u64
                }
                BitWindowSlotKind::U16 => {
                    // SAFETY: Caller guarantees `slot_ptr` points to an initialized `u16`.
                    (unsafe { slot_ptr.cast::<u16>().read() }) as u64
                }
                BitWindowSlotKind::U32 => {
                    // SAFETY: Caller guarantees `slot_ptr` points to an initialized `u32`.
                    (unsafe { slot_ptr.cast::<u32>().read() }) as u64
                }
                BitWindowSlotKind::U64 => {
                    // SAFETY: Caller guarantees `slot_ptr` points to an initialized `u64`.
                    unsafe { slot_ptr.cast::<u64>().read() }
                }
                _ => unreachable!(),
            };
            if slot.lb >= 0 {
                let lb_u = slot.lb as u64;
                if val < lb_u {
                    return Err(CodecError::InvalidConstraint);
                }
                val - lb_u
            } else {
                val.checked_add(slot.lb.unsigned_abs() as u64)
                    .ok_or(CodecError::InvalidConstraint)?
            }
        }
        BitWindowSlotKind::I8
        | BitWindowSlotKind::I16
        | BitWindowSlotKind::I32
        | BitWindowSlotKind::I64 => {
            let val: i64 = match kind {
                BitWindowSlotKind::I8 => {
                    // SAFETY: Caller guarantees `slot_ptr` points to an initialized `i8`.
                    (unsafe { slot_ptr.cast::<i8>().read() }) as i64
                }
                BitWindowSlotKind::I16 => {
                    // SAFETY: Caller guarantees `slot_ptr` points to an initialized `i16`.
                    (unsafe { slot_ptr.cast::<i16>().read() }) as i64
                }
                BitWindowSlotKind::I32 => {
                    // SAFETY: Caller guarantees `slot_ptr` points to an initialized `i32`.
                    (unsafe { slot_ptr.cast::<i32>().read() }) as i64
                }
                BitWindowSlotKind::I64 => {
                    // SAFETY: Caller guarantees `slot_ptr` points to an initialized `i64`.
                    unsafe { slot_ptr.cast::<i64>().read() }
                }
                _ => unreachable!(),
            };
            let lb_i = slot.lb as i64;
            if val < lb_i {
                return Err(CodecError::InvalidConstraint);
            }
            (val as u64).wrapping_sub(lb_i as u64)
        }
    };
    let mask = slot_bit_mask(slot.bit_width);
    if (slot.flags & BitWindowSlotFlags::CHECK_RANGE) != 0 {
        if raw > slot.max_raw as u64 {
            return Err(CodecError::InvalidConstraint);
        }
    } else if raw > mask {
        return Err(CodecError::InvalidConstraint);
    }
    Ok(if slot.bit_width == 0 {
        0
    } else {
        raw << slot.bit_shift
    })
}

/// Checked `BitWindowRun` decoder (validates every slot offset, alignment, and bit range).
///
/// # Safety
/// `dst` must point to at least `rem_bytes` writable bytes.
unsafe fn decode_bit_window_run_checked(
    reader: &mut BitReader<'_>,
    schema: &UperTableSchema<'_>,
    run_idx: u16,
    dst: *mut u8,
    rem_bytes: usize,
) -> Result<(), CodecError> {
    let run = schema
        .bit_window_runs
        .get(run_idx as usize)
        .ok_or(CodecError::InvalidLayout)?;
    if run.total_bits == 0 || run.total_bits > 64 {
        return Err(CodecError::InvalidLayout);
    }
    let start = run.slots_start as usize;
    let end = start
        .checked_add(run.slot_count as usize)
        .ok_or(CodecError::InvalidLayout)?;
    let slots = schema
        .bit_window_slots
        .get(start..end)
        .ok_or(CodecError::InvalidLayout)?;

    // Validate all slot bounds & alignments upfront before reading/writing.
    for slot in slots {
        let sk = BitWindowSlotKind::try_from_u8(slot.storage_kind).ok_or(CodecError::InvalidLayout)?;
        if (slot.bit_shift as u16) + (slot.bit_width as u16) > run.total_bits as u16 {
            return Err(CodecError::InvalidLayout);
        }
        let (sz, align) = sk.size_align();
        let off = slot.byte_offset as usize;
        let off_end = off.checked_add(sz).ok_or(CodecError::InvalidLayout)?;
        if off_end > rem_bytes {
            return Err(CodecError::InvalidLayout);
        }
        // SAFETY: `off <= rem_bytes` within `dst`.
        let p = unsafe { dst.add(off) };
        if align > 1 && ((p as usize) & (align - 1)) != 0 {
            return Err(CodecError::InvalidLayout);
        }
    }

    let win = reader.read_bits(run.total_bits as u32)?;
    for slot in slots {
        let sk = BitWindowSlotKind::try_from_u8(slot.storage_kind).ok_or(CodecError::InvalidLayout)?;
        // SAFETY: Validated bounds & alignment for every slot above.
        unsafe {
            write_bit_window_slot(win, slot, sk, dst.add(slot.byte_offset as usize))?;
        }
    }
    Ok(())
}

/// Trusted `BitWindowRun` decoder (ONE `read_bits` call, zero per-slot bounds validation).
///
/// # Safety
/// Caller guarantees `run_idx`, its slots slice, and every slot offset/alignment inside `dst` are valid.
#[inline]
unsafe fn decode_bit_window_run_trusted(
    reader: &mut BitReader<'_>,
    schema: &UperTableSchema<'_>,
    run_idx: u16,
    dst: *mut u8,
) -> Result<(), CodecError> {
    debug_assert!((run_idx as usize) < schema.bit_window_runs.len());
    // SAFETY: Caller guarantees `run_idx < schema.bit_window_runs.len()`.
    let run = unsafe { schema.bit_window_runs.get_unchecked(run_idx as usize) };
    debug_assert!(run.total_bits >= 1 && run.total_bits <= 64);
    let start = run.slots_start as usize;
    let end = start + run.slot_count as usize;
    debug_assert!(end <= schema.bit_window_slots.len());
    // SAFETY: Caller guarantees `start..end` is in bounds of `bit_window_slots`.
    let slots = unsafe { schema.bit_window_slots.get_unchecked(start..end) };

    let win = reader.read_bits(run.total_bits as u32)?;
    for slot in slots {
        let sk = BitWindowSlotKind::try_from_u8(slot.storage_kind).ok_or(CodecError::InvalidLayout)?;
        // SAFETY: Caller guarantees `dst.add(slot.byte_offset)` is aligned and writable for `sk`.
        unsafe {
            write_bit_window_slot(win, slot, sk, dst.add(slot.byte_offset as usize))?;
        }
    }
    Ok(())
}

/// Checked `BitWindowRun` encoder (validates every slot offset, alignment, and bit range).
///
/// # Safety
/// `src` must point to at least `rem_bytes` initialized readable bytes.
unsafe fn encode_bit_window_run_checked(
    writer: &mut BitWriter<'_>,
    schema: &UperTableSchema<'_>,
    run_idx: u16,
    src: *const u8,
    rem_bytes: usize,
) -> Result<(), CodecError> {
    let run = schema
        .bit_window_runs
        .get(run_idx as usize)
        .ok_or(CodecError::InvalidLayout)?;
    if run.total_bits == 0 || run.total_bits > 64 {
        return Err(CodecError::InvalidLayout);
    }
    let start = run.slots_start as usize;
    let end = start
        .checked_add(run.slot_count as usize)
        .ok_or(CodecError::InvalidLayout)?;
    let slots = schema
        .bit_window_slots
        .get(start..end)
        .ok_or(CodecError::InvalidLayout)?;

    let mut acc = 0u64;
    for slot in slots {
        let sk = BitWindowSlotKind::try_from_u8(slot.storage_kind).ok_or(CodecError::InvalidLayout)?;
        if (slot.bit_shift as u16) + (slot.bit_width as u16) > run.total_bits as u16 {
            return Err(CodecError::InvalidLayout);
        }
        let (sz, align) = sk.size_align();
        let off = slot.byte_offset as usize;
        let off_end = off.checked_add(sz).ok_or(CodecError::InvalidLayout)?;
        if off_end > rem_bytes {
            return Err(CodecError::InvalidLayout);
        }
        // SAFETY: `off + sz <= rem_bytes` within `src`.
        let p = unsafe { src.add(off) };
        if align > 1 && ((p as usize) & (align - 1)) != 0 {
            return Err(CodecError::InvalidLayout);
        }
        // SAFETY: `p` is validated for alignment and bounds of initialized `sk`.
        acc |= unsafe { read_bit_window_slot(slot, sk, p)? };
    }
    writer.write_bits(acc, run.total_bits as u32)
}

/// Trusted `BitWindowRun` encoder (ONE `write_bits` call, zero per-slot bounds validation).
///
/// # Safety
/// Caller guarantees `run_idx`, its slots slice, and every slot offset/alignment inside `src` are valid.
#[inline]
unsafe fn encode_bit_window_run_trusted(
    writer: &mut BitWriter<'_>,
    schema: &UperTableSchema<'_>,
    run_idx: u16,
    src: *const u8,
) -> Result<(), CodecError> {
    debug_assert!((run_idx as usize) < schema.bit_window_runs.len());
    // SAFETY: Caller guarantees `run_idx < schema.bit_window_runs.len()`.
    let run = unsafe { schema.bit_window_runs.get_unchecked(run_idx as usize) };
    debug_assert!(run.total_bits >= 1 && run.total_bits <= 64);
    let start = run.slots_start as usize;
    let end = start + run.slot_count as usize;
    debug_assert!(end <= schema.bit_window_slots.len());
    // SAFETY: Caller guarantees `start..end` is in bounds of `bit_window_slots`.
    let slots = unsafe { schema.bit_window_slots.get_unchecked(start..end) };

    let mut acc = 0u64;
    for slot in slots {
        let sk = BitWindowSlotKind::try_from_u8(slot.storage_kind).ok_or(CodecError::InvalidLayout)?;
        // SAFETY: Caller guarantees `src.add(slot.byte_offset)` points to an initialized `sk`.
        acc |= unsafe { read_bit_window_slot(slot, sk, src.add(slot.byte_offset as usize))? };
    }
    writer.write_bits(acc, run.total_bits as u32)
}

/// Decodes a UPER `SEQUENCE OF` length determinant (X.691 §20 / §11.9.4).
#[inline]
fn decode_uper_container_len(
    reader: &mut BitReader<'_>,
    lb: u32,
    ub: u32,
    extensible: bool,
) -> Result<usize, CodecError> {
    let in_ext = if extensible { reader.read_bit()? } else { false };
    if !in_ext && ub < 65536 {
        decode_length_constrained(reader, lb as usize, ub as usize)
    } else {
        let n = match decode_length_unconstrained(reader)? {
            LengthDeterminant::Complete(n) => n,
            LengthDeterminant::Fragment(_) => return Err(CodecError::CapacityExceeded),
        };
        if !in_ext && (n < lb as usize || (ub != u32::MAX && n > ub as usize)) {
            return Err(CodecError::InvalidConstraint);
        }
        Ok(n)
    }
}

/// Decodes `SEQUENCE OF <TableStruct | Choice>` directly into `BumpArena` and writes the fat slice pointer to `dst`.
///
/// # Safety
/// `dst` must be aligned and writable for `&'a [Elem]` matching `schema.seq_of_tables[desc_idx]`.
unsafe fn decode_seq_of_table_struct<'a>(
    reader: &mut BitReader<'a>,
    arena: &mut BumpArena<'a>,
    schema: &UperTableSchema<'_>,
    desc_idx: u16,
    dst: *mut u8,
    depth: usize,
    trusted: bool,
) -> Result<(), CodecError> {
    let desc = schema
        .seq_of_tables
        .get(desc_idx as usize)
        .ok_or(CodecError::InvalidLayout)?;
    let is_choice = (desc.flags & SeqOfTableFlags::IS_CHOICE) != 0;
    let elem_idx = desc.elem_struct_idx as usize;
    let (elem_size, elem_align) = if is_choice {
        let cl = schema
            .choices
            .get(elem_idx)
            .ok_or(CodecError::InvalidLayout)?;
        (cl.choice_size as usize, cl.choice_align as usize)
    } else {
        let sl = schema
            .structs
            .get(elem_idx)
            .ok_or(CodecError::InvalidLayout)?;
        (sl.struct_size as usize, sl.struct_align as usize)
    };
    if !elem_align.is_power_of_two() {
        return Err(CodecError::InvalidLayout);
    }

    let extensible = (desc.flags & SeqOfTableFlags::EXTENSIBLE) != 0;
    let count = decode_uper_container_len(reader, desc.lb, desc.ub, extensible)?;

    if count == 0 {
        let empty_ptr: *const [()] =
            ptr::slice_from_raw_parts(ptr::without_provenance::<()>(elem_align), 0);
        // SAFETY: `dst` is aligned and writable for a slice wide pointer `&'a [Elem]`;
        // `empty_ptr` carries a non-null, `elem_align`-aligned dangling pointer and length 0.
        unsafe { dst.cast::<*const [()]>().write(empty_ptr) };
        return Ok(());
    }

    let total_bytes = count.checked_mul(elem_size).ok_or(CodecError::ArenaOom)?;
    let raw_ptr = if total_bytes == 0 {
        ptr::without_provenance_mut(elem_align)
    } else {
        arena.alloc_raw(total_bytes, elem_align)?
    };

    let track_depth = (desc.flags & SeqOfTableFlags::ELEM_RECURSIVE) != 0;
    if track_depth {
        reader.enter_depth()?;
    }

    let mut res = Ok(());
    for i in 0..count {
        // SAFETY: `i * elem_size < total_bytes` (or `elem_size == 0`, so offset is 0);
        // `raw_ptr` is aligned to `elem_align` and valid for `total_bytes` bytes in `'a`.
        let elem_dst = unsafe { raw_ptr.add(i * elem_size) };
        let step = if is_choice {
            if trusted {
                // SAFETY: Caller of `*_trusted` guarantees schema agreement for `elem_idx`.
                unsafe {
                    decode_choice_into_trusted(reader, arena, schema, elem_idx, elem_dst, depth + 1)
                }
            } else {
                // SAFETY: `elem_dst` spans `elem_size` bytes aligned to `elem_align`.
                unsafe { decode_choice_into(reader, arena, schema, elem_idx, elem_dst, depth + 1) }
            }
        } else if trusted {
            // SAFETY: Caller of `*_trusted` guarantees schema agreement for `elem_idx`.
            unsafe {
                decode_struct_into_trusted(reader, arena, schema, elem_idx, elem_dst, depth + 1)
            }
        } else {
            // SAFETY: `elem_dst` spans `elem_size` bytes aligned to `elem_align`.
            unsafe { decode_struct_into(reader, arena, schema, elem_idx, elem_dst, depth + 1) }
        };
        if let Err(e) = step {
            res = Err(e);
            break;
        }
    }

    if track_depth {
        reader.exit_depth();
    }
    res?;

    let fat_slice: *const [()] = ptr::slice_from_raw_parts(raw_ptr.cast::<()>(), count);
    // SAFETY: All `count` elements at `raw_ptr` are initialized with lifetime `'a`, and
    // `*const [()]` uses the exact same wide-pointer representation `(data_ptr, len)` as `&'a [Elem]`.
    unsafe { dst.cast::<*const [()]>().write(fat_slice) };
    Ok(())
}

/// Encodes `SEQUENCE OF <TableStruct | Choice>` read from the fat slice pointer at `src`.
///
/// # Safety
/// `src` must point to an initialized `&[Elem]` matching `schema.seq_of_tables[desc_idx]`.
unsafe fn encode_seq_of_table_struct(
    writer: &mut BitWriter<'_>,
    predictor: &mut OpenTypeLenPredictor,
    schema: &UperTableSchema<'_>,
    desc_idx: u16,
    src: *const u8,
    depth: usize,
    trusted: bool,
) -> Result<(), CodecError> {
    let desc = schema
        .seq_of_tables
        .get(desc_idx as usize)
        .ok_or(CodecError::InvalidLayout)?;
    let is_choice = (desc.flags & SeqOfTableFlags::IS_CHOICE) != 0;
    let elem_idx = desc.elem_struct_idx as usize;
    let elem_size = if is_choice {
        schema
            .choices
            .get(elem_idx)
            .ok_or(CodecError::InvalidLayout)?
            .choice_size as usize
    } else {
        schema
            .structs
            .get(elem_idx)
            .ok_or(CodecError::InvalidLayout)?
            .struct_size as usize
    };

    // SAFETY: `src` holds an initialized `&[Elem]` slice reference, which has the exact same
    // wide-pointer representation `(data_ptr, len)` as `*const [()]`.
    let fat_slice: *const [()] = unsafe { src.cast::<*const [()]>().read() };
    let data_ptr = fat_slice.cast::<u8>();
    let len = fat_slice.len();

    let extensible = (desc.flags & SeqOfTableFlags::EXTENSIBLE) != 0;
    let in_root = (len as u64) >= (desc.lb as u64)
        && (desc.ub == u32::MAX || (len as u64) <= (desc.ub as u64));

    let use_constrained = if extensible {
        writer.write_bit(!in_root)?;
        in_root && desc.ub < 65536
    } else {
        if !in_root {
            return Err(CodecError::InvalidConstraint);
        }
        desc.ub < 65536
    };

    let encode_elem = |w: &mut BitWriter<'_>,
                       p: &mut OpenTypeLenPredictor,
                       elem_src: *const u8|
     -> Result<(), CodecError> {
        if is_choice {
            if trusted {
                // SAFETY: Caller guarantees schema agreement for `elem_idx` (`Choice`).
                unsafe { encode_choice_from_trusted(w, p, schema, elem_idx, elem_src, depth + 1) }
            } else {
                // SAFETY: `elem_src` points to an initialized `Choice` matching `elem_idx`.
                unsafe { encode_choice_from(w, p, schema, elem_idx, elem_src, depth + 1) }
            }
        } else if trusted {
            // SAFETY: Caller guarantees schema agreement for `elem_idx` (`Struct`).
            unsafe { encode_struct_from_trusted(w, p, schema, elem_idx, elem_src, depth + 1) }
        } else {
            // SAFETY: `elem_src` points to an initialized struct matching `elem_idx`.
            unsafe { encode_struct_from(w, p, schema, elem_idx, elem_src, depth + 1) }
        }
    };

    if use_constrained {
        encode_length_constrained(writer, desc.lb as usize, desc.ub as usize, len)?;
        for i in 0..len {
            // SAFETY: `i < len`, so `data_ptr.add(i * elem_size)` points to initialized element `i`.
            let elem_src = unsafe { data_ptr.add(i * elem_size) };
            encode_elem(writer, predictor, elem_src)?;
        }
    } else {
        let mut idx = 0usize;
        loop {
            let remaining = len - idx;
            match encode_length_unconstrained(writer, remaining)? {
                LengthDeterminant::Complete(n) => {
                    for _ in 0..n {
                        // SAFETY: `idx < len`, so element `idx` is initialized.
                        let elem_src = unsafe { data_ptr.add(idx * elem_size) };
                        encode_elem(writer, predictor, elem_src)?;
                        idx += 1;
                    }
                    break;
                }
                LengthDeterminant::Fragment(n) => {
                    for _ in 0..n {
                        // SAFETY: `idx < len`, so element `idx` is initialized.
                        let elem_src = unsafe { data_ptr.add(idx * elem_size) };
                        encode_elem(writer, predictor, elem_src)?;
                        idx += 1;
                    }
                }
            }
        }
    }

    Ok(())
}

/// Decodes UPER `SEQUENCE OF INTEGER (lb..ub)` via 6-ISA `vasn_simd` batch unpack kernels.
///
/// # Safety
/// `dst` must be aligned and writable for `&'a [u8]` / `&'a [u16]` / `&'a [i8]` / `&'a [i16]`
/// matching `schema.batch_ints[desc_idx].elem_kind`.
unsafe fn decode_batch_constrained_int<'a>(
    reader: &mut BitReader<'a>,
    arena: &mut BumpArena<'a>,
    schema: &UperTableSchema<'_>,
    desc_idx: u16,
    dst: *mut u8,
) -> Result<(), CodecError> {
    let desc = schema
        .batch_ints
        .get(desc_idx as usize)
        .ok_or(CodecError::InvalidLayout)?;
    let ek = BatchIntElemKind::try_from_u8(desc.elem_kind).ok_or(CodecError::InvalidLayout)?;
    if desc.lb > desc.ub {
        return Err(CodecError::InvalidConstraint);
    }
    let range_i64 = (desc.ub as i64) - (desc.lb as i64) + 1;
    let extensible = (desc.flags & BatchIntFlags::SIZE_EXTENSIBLE) != 0;
    let count = decode_uper_container_len(reader, desc.size_lb, desc.size_ub, extensible)?;

    match ek {
        BatchIntElemKind::U8 => {
            let lb = u8::try_from(desc.lb).map_err(|_| CodecError::InvalidConstraint)?;
            let range = u16::try_from(range_i64).map_err(|_| CodecError::InvalidConstraint)?;
            let slice = decode_batch_constrained_u8(reader, arena, count, lb, range)?;
            // SAFETY: Caller guarantees `dst` is aligned and writable for `&'a [u8]`.
            unsafe { dst.cast::<&'a [u8]>().write(slice) };
            Ok(())
        }
        BatchIntElemKind::U16 => {
            let lb = u16::try_from(desc.lb).map_err(|_| CodecError::InvalidConstraint)?;
            let range = u32::try_from(range_i64).map_err(|_| CodecError::InvalidConstraint)?;
            let slice = decode_batch_constrained_u16(reader, arena, count, lb, range)?;
            // SAFETY: Caller guarantees `dst` is aligned and writable for `&'a [u16]`.
            unsafe { dst.cast::<&'a [u16]>().write(slice) };
            Ok(())
        }
        BatchIntElemKind::I8 => {
            let lb = i8::try_from(desc.lb).map_err(|_| CodecError::InvalidConstraint)?;
            let _ = i8::try_from(desc.ub).map_err(|_| CodecError::InvalidConstraint)?;
            let range = u16::try_from(range_i64).map_err(|_| CodecError::InvalidConstraint)?;
            let raw = decode_batch_constrained_u8(reader, arena, count, 0, range)?;
            let out: &'a [i8] = if lb == 0 {
                // SAFETY: `u8` and `i8` have identical size/alignment and all bit patterns are valid.
                unsafe { slice::from_raw_parts(raw.as_ptr().cast::<i8>(), count) }
            } else {
                let buf = arena.alloc_bytes(count, 1)?;
                let lb_u8 = lb as u8;
                for (d, &s) in buf.iter_mut().zip(raw.iter()) {
                    *d = s.wrapping_add(lb_u8);
                }
                // SAFETY: `buf` is initialized for `count` bytes in `'a`; `u8` -> `i8` layout matches.
                unsafe { slice::from_raw_parts(buf.as_ptr().cast::<i8>(), count) }
            };
            // SAFETY: Caller guarantees `dst` is aligned and writable for `&'a [i8]`.
            unsafe { dst.cast::<&'a [i8]>().write(out) };
            Ok(())
        }
        BatchIntElemKind::I16 => {
            let lb = i16::try_from(desc.lb).map_err(|_| CodecError::InvalidConstraint)?;
            let _ = i16::try_from(desc.ub).map_err(|_| CodecError::InvalidConstraint)?;
            let range = u32::try_from(range_i64).map_err(|_| CodecError::InvalidConstraint)?;
            let raw = decode_batch_constrained_u16(reader, arena, count, 0, range)?;
            let out: &'a [i16] = if lb == 0 {
                // SAFETY: `u16` and `i16` have identical size/alignment and all bit patterns are valid.
                unsafe { slice::from_raw_parts(raw.as_ptr().cast::<i16>(), count) }
            } else {
                let byte_len = count.checked_mul(2).ok_or(CodecError::ArenaOom)?;
                let ptr = arena.alloc_raw(byte_len, mem::align_of::<i16>())?.cast::<i16>();
                for (i, &s) in raw.iter().enumerate() {
                    // SAFETY: `i < count`, so `ptr.add(i)` is in bounds and 2-byte aligned.
                    unsafe {
                        ptr.add(i).write((s as i16).wrapping_add(lb));
                    }
                }
                // SAFETY: All `count` `i16` elements at `ptr` are initialized for lifetime `'a`.
                unsafe { slice::from_raw_parts(ptr, count) }
            };
            // SAFETY: Caller guarantees `dst` is aligned and writable for `&'a [i16]`.
            unsafe { dst.cast::<&'a [i16]>().write(out) };
            Ok(())
        }
    }
}

/// Encodes a slice of signed `i8` values as packed UPER offsets via `encode_batch_constrained_u8`.
fn encode_batch_i8_chunk(
    writer: &mut BitWriter<'_>,
    values: &[i8],
    lb: i8,
    ub: i8,
    range: u16,
) -> Result<(), CodecError> {
    let mut tile = [0u8; 256];
    let lb_u = lb as u8;
    for chunk in values.chunks(256) {
        for (i, &v) in chunk.iter().enumerate() {
            if v < lb || v > ub {
                return Err(CodecError::InvalidConstraint);
            }
            tile[i] = (v as u8).wrapping_sub(lb_u);
        }
        encode_batch_constrained_u8(writer, &tile[..chunk.len()], 0, range)?;
    }
    Ok(())
}

/// Encodes a slice of signed `i16` values as packed UPER offsets via `encode_batch_constrained_u16`.
fn encode_batch_i16_chunk(
    writer: &mut BitWriter<'_>,
    values: &[i16],
    lb: i16,
    ub: i16,
    range: u32,
) -> Result<(), CodecError> {
    let mut tile = [0u16; 256];
    let lb_u = lb as u16;
    for chunk in values.chunks(256) {
        for (i, &v) in chunk.iter().enumerate() {
            if v < lb || v > ub {
                return Err(CodecError::InvalidConstraint);
            }
            tile[i] = (v as u16).wrapping_sub(lb_u);
        }
        encode_batch_constrained_u16(writer, &tile[..chunk.len()], 0, range)?;
    }
    Ok(())
}

/// Encodes UPER `SEQUENCE OF INTEGER (lb..ub)` via 6-ISA `vasn_simd` batch pack kernels.
///
/// # Safety
/// `src` must point to an initialized `&[u8]` / `&[u16]` / `&[i8]` / `&[i16]` matching
/// `schema.batch_ints[desc_idx].elem_kind`.
unsafe fn encode_batch_constrained_int(
    writer: &mut BitWriter<'_>,
    schema: &UperTableSchema<'_>,
    desc_idx: u16,
    src: *const u8,
) -> Result<(), CodecError> {
    let desc = schema
        .batch_ints
        .get(desc_idx as usize)
        .ok_or(CodecError::InvalidLayout)?;
    let ek = BatchIntElemKind::try_from_u8(desc.elem_kind).ok_or(CodecError::InvalidLayout)?;
    if desc.lb > desc.ub {
        return Err(CodecError::InvalidConstraint);
    }
    let range_i64 = (desc.ub as i64) - (desc.lb as i64) + 1;
    let extensible = (desc.flags & BatchIntFlags::SIZE_EXTENSIBLE) != 0;

    let encode_len_and_body = |writer: &mut BitWriter<'_>,
                               len: usize,
                               emit_range: &mut dyn FnMut(
        &mut BitWriter<'_>,
        usize,
        usize,
    ) -> Result<(), CodecError>|
     -> Result<(), CodecError> {
        let in_root = (len as u64) >= (desc.size_lb as u64)
            && (desc.size_ub == u32::MAX || (len as u64) <= (desc.size_ub as u64));
        let use_constrained = if extensible {
            writer.write_bit(!in_root)?;
            in_root && desc.size_ub < 65536
        } else {
            if !in_root {
                return Err(CodecError::InvalidConstraint);
            }
            desc.size_ub < 65536
        };
        if use_constrained {
            encode_length_constrained(writer, desc.size_lb as usize, desc.size_ub as usize, len)?;
            emit_range(writer, 0, len)
        } else {
            let mut idx = 0usize;
            loop {
                let remaining = len - idx;
                match encode_length_unconstrained(writer, remaining)? {
                    LengthDeterminant::Complete(n) => {
                        emit_range(writer, idx, idx + n)?;
                        break;
                    }
                    LengthDeterminant::Fragment(n) => {
                        emit_range(writer, idx, idx + n)?;
                        idx += n;
                    }
                }
            }
            Ok(())
        }
    };

    match ek {
        BatchIntElemKind::U8 => {
            let lb = u8::try_from(desc.lb).map_err(|_| CodecError::InvalidConstraint)?;
            let range = u16::try_from(range_i64).map_err(|_| CodecError::InvalidConstraint)?;
            // SAFETY: Caller guarantees `src` points to an initialized `&[u8]`.
            let slice = unsafe { src.cast::<&[u8]>().read() };
            let mut emit = |w: &mut BitWriter<'_>, s: usize, e: usize| {
                encode_batch_constrained_u8(w, &slice[s..e], lb, range)
            };
            encode_len_and_body(writer, slice.len(), &mut emit)
        }
        BatchIntElemKind::U16 => {
            let lb = u16::try_from(desc.lb).map_err(|_| CodecError::InvalidConstraint)?;
            let range = u32::try_from(range_i64).map_err(|_| CodecError::InvalidConstraint)?;
            // SAFETY: Caller guarantees `src` points to an initialized `&[u16]`.
            let slice = unsafe { src.cast::<&[u16]>().read() };
            let mut emit = |w: &mut BitWriter<'_>, s: usize, e: usize| {
                encode_batch_constrained_u16(w, &slice[s..e], lb, range)
            };
            encode_len_and_body(writer, slice.len(), &mut emit)
        }
        BatchIntElemKind::I8 => {
            let lb = i8::try_from(desc.lb).map_err(|_| CodecError::InvalidConstraint)?;
            let ub = i8::try_from(desc.ub).map_err(|_| CodecError::InvalidConstraint)?;
            let range = u16::try_from(range_i64).map_err(|_| CodecError::InvalidConstraint)?;
            // SAFETY: Caller guarantees `src` points to an initialized `&[i8]`.
            let slice = unsafe { src.cast::<&[i8]>().read() };
            let mut emit = |w: &mut BitWriter<'_>, s: usize, e: usize| {
                encode_batch_i8_chunk(w, &slice[s..e], lb, ub, range)
            };
            encode_len_and_body(writer, slice.len(), &mut emit)
        }
        BatchIntElemKind::I16 => {
            let lb = i16::try_from(desc.lb).map_err(|_| CodecError::InvalidConstraint)?;
            let ub = i16::try_from(desc.ub).map_err(|_| CodecError::InvalidConstraint)?;
            let range = u32::try_from(range_i64).map_err(|_| CodecError::InvalidConstraint)?;
            // SAFETY: Caller guarantees `src` points to an initialized `&[i16]`.
            let slice = unsafe { src.cast::<&[i16]>().read() };
            let mut emit = |w: &mut BitWriter<'_>, s: usize, e: usize| {
                encode_batch_i16_chunk(w, &slice[s..e], lb, ub, range)
            };
            encode_len_and_body(writer, slice.len(), &mut emit)
        }
    }
}

// ===========================================================================
// Stage 3B-Runtime: SEQUENCE Known Extensions, CHOICE, and Keyed OpenType VM
// ===========================================================================

/// Reads a UPER bitmap of `bit_count` bits into either `small: u64` (`<= 64`) or `large_buf`.
#[inline]
fn read_uper_bitmap<'a>(
    reader: &mut BitReader<'a>,
    arena: &mut BumpArena<'a>,
    bit_count: usize,
    stack_buf: &mut [u8; 64],
) -> Result<(u64, Option<&'a [u8]>, usize), CodecError> {
    if bit_count == 0 {
        return Ok((0, None, 0));
    }
    if bit_count <= 64 {
        return Ok((reader.read_bits(bit_count as u32)?, None, 0));
    }
    let byte_len = bit_count.div_ceil(8);
    let full_bytes = bit_count >> 3;
    let rem_bits = (bit_count & 7) as u32;
    if byte_len <= stack_buf.len() {
        if full_bytes > 0 {
            reader.read_unaligned_bytes(&mut stack_buf[..full_bytes])?;
        }
        if rem_bits > 0 {
            stack_buf[full_bytes] = (reader.read_bits(rem_bits)? as u8) << (8 - rem_bits);
        }
        Ok((0, None, byte_len))
    } else {
        let buf = arena.alloc_bytes(byte_len, 1)?;
        if full_bytes > 0 {
            reader.read_unaligned_bytes(&mut buf[..full_bytes])?;
        }
        if rem_bits > 0 {
            buf[full_bytes] = (reader.read_bits(rem_bits)? as u8) << (8 - rem_bits);
        }
        Ok((0, Some(buf), byte_len))
    }
}

/// Tests bit `idx` (`0`-indexed MSB-first) inside a bitmap read by [`read_uper_bitmap`].
#[inline(always)]
fn bitmap_bit_is_set(
    bit_count: usize,
    small: u64,
    stack_buf: &[u8; 64],
    arena_buf: Option<&[u8]>,
    idx: usize,
) -> bool {
    if bit_count <= 64 {
        ((small >> (bit_count - 1 - idx)) & 1) != 0
    } else if let Some(ab) = arena_buf {
        ((ab[idx >> 3] >> (7 - (idx & 7))) & 1) != 0
    } else {
        ((stack_buf[idx >> 3] >> (7 - (idx & 7))) & 1) != 0
    }
}

/// Checked `SEQUENCE` known extension addition decoder (X.691 §19.6–§19.9).
///
/// # Safety
/// `base` must point to `layout.struct_size` writable bytes valid for `'a`.
unsafe fn decode_struct_extensions_checked<'a>(
    reader: &mut BitReader<'a>,
    arena: &mut BumpArena<'a>,
    schema: &UperTableSchema<'_>,
    layout: &StructLayout,
    base: *mut u8,
    has_extensions: bool,
    depth: usize,
) -> Result<(), CodecError> {
    let ext_desc = schema
        .struct_exts
        .get(layout.ext_desc_idx as usize)
        .ok_or(CodecError::InvalidLayout)?;
    let items_start = ext_desc.items_start as usize;
    let items_end = items_start
        .checked_add(ext_desc.item_count as usize)
        .ok_or(CodecError::InvalidLayout)?;
    let items = schema
        .ext_items
        .get(items_start..items_end)
        .ok_or(CodecError::InvalidLayout)?;
    let use_custom_meta = schema.custom_decode_dispatch.is_some();

    if !has_extensions {
        for item in items {
            let fstart = item.fields_start as usize;
            let fend = fstart
                .checked_add(item.field_count as usize)
                .ok_or(CodecError::InvalidLayout)?;
            let item_fields = schema
                .fields
                .get(fstart..fend)
                .ok_or(CodecError::InvalidLayout)?;
            for field in item_fields {
                let (present_off, _) =
                    validate_field_offsets(layout, field, schema, use_custom_meta)?;
                if !field.is_asn_opt_wrapped() {
                    return Err(CodecError::InvalidLayout);
                }
                // SAFETY: `validate_field_offsets` proved `present_off < struct_size`.
                unsafe { base.add(present_off).write(0u8) };
            }
        }
        return Ok(());
    }

    let ext_n = match decode_normally_small_length(reader)? {
        LengthDeterminant::Complete(n) => n,
        LengthDeterminant::Fragment(_) => return Err(CodecError::InvalidFragmentation),
    };
    let mut ext_stack = [0u8; 64];
    let (ext_small, ext_arena, _) = read_uper_bitmap(reader, arena, ext_n, &mut ext_stack)?;

    let item_count = items.len();
    for (idx, item) in items.iter().enumerate() {
        let fstart = item.fields_start as usize;
        let fend = fstart
            .checked_add(item.field_count as usize)
            .ok_or(CodecError::InvalidLayout)?;
        let item_fields = schema
            .fields
            .get(fstart..fend)
            .ok_or(CodecError::InvalidLayout)?;
        let is_present = idx < ext_n && bitmap_bit_is_set(ext_n, ext_small, &ext_stack, ext_arena, idx);
        if !is_present {
            for field in item_fields {
                let (present_off, _) =
                    validate_field_offsets(layout, field, schema, use_custom_meta)?;
                if !field.is_asn_opt_wrapped() {
                    return Err(CodecError::InvalidLayout);
                }
                // SAFETY: `validate_field_offsets` proved `present_off < struct_size`.
                unsafe { base.add(present_off).write(0u8) };
            }
            continue;
        }

        let raw = decode_open_type_slice(reader, arena)?;
        let mut sub = BitReader::new_with_depth(raw, reader.depth());
        let is_group = (item.flags & ExtItemFlags::IS_GROUP) != 0;
        if !is_group {
            if item_fields.len() != 1 {
                return Err(CodecError::InvalidLayout);
            }
            let field = &item_fields[0];
            if !field.is_asn_opt_wrapped() {
                return Err(CodecError::InvalidLayout);
            }
            let (present_off, val_off) =
                validate_field_offsets(layout, field, schema, use_custom_meta)?;
            // SAFETY: `validate_field_offsets` proved `val_off` and `present_off` are valid.
            unsafe {
                decode_field_raw(
                    &mut sub,
                    arena,
                    schema,
                    field,
                    base,
                    layout.struct_size as usize,
                    base.add(val_off),
                    (layout.struct_size as usize) - val_off,
                    depth,
                )?;
                base.add(present_off).write(1u8);
            }
        } else {
            let pb = item.preamble_bits as usize;
            let mut grp_stack = [0u8; 64];
            let (grp_small, grp_arena, _) = read_uper_bitmap(&mut sub, arena, pb, &mut grp_stack)?;
            let mut g_opt = 0usize;
            for field in item_fields {
                if !field.is_asn_opt_wrapped() {
                    return Err(CodecError::InvalidLayout);
                }
                let (present_off, val_off) =
                    validate_field_offsets(layout, field, schema, use_custom_meta)?;
                if field.has_preamble_bit() {
                    if g_opt >= pb {
                        return Err(CodecError::InvalidLayout);
                    }
                    let present = bitmap_bit_is_set(pb, grp_small, &grp_stack, grp_arena, g_opt);
                    g_opt += 1;
                    if !present {
                        // SAFETY: `present_off < struct_size`.
                        unsafe { base.add(present_off).write(0u8) };
                        continue;
                    }
                }
                // SAFETY: `validate_field_offsets` proved `val_off` and `present_off` are valid.
                unsafe {
                    decode_field_raw(
                        &mut sub,
                        arena,
                        schema,
                        field,
                        base,
                        layout.struct_size as usize,
                        base.add(val_off),
                        (layout.struct_size as usize) - val_off,
                        depth,
                    )?;
                    base.add(present_off).write(1u8);
                }
            }
            if g_opt != pb {
                return Err(CodecError::InvalidLayout);
            }
        }
    }

    // Skip any unknown future extension additions (`item_count..ext_n`) with set bitmap bits.
    for k in item_count..ext_n {
        if bitmap_bit_is_set(ext_n, ext_small, &ext_stack, ext_arena, k) {
            skip_open_type(reader)?;
        }
    }
    Ok(())
}

/// Trusted `SEQUENCE` known extension addition decoder (X.691 §19.6–§19.9).
///
/// # Safety
/// Caller guarantees `layout.ext_desc_idx` and all extension field layouts match `dst`.
unsafe fn decode_struct_extensions_trusted<'a>(
    reader: &mut BitReader<'a>,
    arena: &mut BumpArena<'a>,
    schema: &UperTableSchema<'_>,
    layout: &StructLayout,
    dst: *mut u8,
    has_extensions: bool,
    depth: usize,
) -> Result<(), CodecError> {
    debug_assert!((layout.ext_desc_idx as usize) < schema.struct_exts.len());
    // SAFETY: Caller guarantees `layout.ext_desc_idx < schema.struct_exts.len()`.
    let ext_desc = unsafe { schema.struct_exts.get_unchecked(layout.ext_desc_idx as usize) };
    let items_start = ext_desc.items_start as usize;
    let items_end = items_start + ext_desc.item_count as usize;
    debug_assert!(items_end <= schema.ext_items.len());
    // SAFETY: Caller guarantees `items_start..items_end` is in bounds of `ext_items`.
    let items = unsafe { schema.ext_items.get_unchecked(items_start..items_end) };

    if !has_extensions {
        // 95% hot path (`ext_bit == 0`): zero-tag every extension `AsnOpt` discriminant only!
        for item in items {
            let fstart = item.fields_start as usize;
            let fend = fstart + item.field_count as usize;
            debug_assert!(fend <= schema.fields.len());
            // SAFETY: Caller guarantees `fstart..fend` is in bounds of `fields`.
            let item_fields = unsafe { schema.fields.get_unchecked(fstart..fend) };
            for field in item_fields {
                // SAFETY: Caller guarantees `field.byte_offset` is the `AsnOpt` discriminant byte.
                unsafe { dst.add(field.byte_offset as usize).write(0u8) };
            }
        }
        return Ok(());
    }

    let ext_n = match decode_normally_small_length(reader)? {
        LengthDeterminant::Complete(n) => n,
        LengthDeterminant::Fragment(_) => return Err(CodecError::InvalidFragmentation),
    };
    let mut ext_stack = [0u8; 64];
    let (ext_small, ext_arena, _) = read_uper_bitmap(reader, arena, ext_n, &mut ext_stack)?;

    let item_count = items.len();
    for (idx, item) in items.iter().enumerate() {
        let fstart = item.fields_start as usize;
        let fend = fstart + item.field_count as usize;
        debug_assert!(fend <= schema.fields.len());
        // SAFETY: Caller guarantees `fstart..fend` is in bounds of `fields`.
        let item_fields = unsafe { schema.fields.get_unchecked(fstart..fend) };
        let is_present = idx < ext_n && bitmap_bit_is_set(ext_n, ext_small, &ext_stack, ext_arena, idx);
        if !is_present {
            for field in item_fields {
                // SAFETY: Caller guarantees `field.byte_offset` is the `AsnOpt` discriminant byte.
                unsafe { dst.add(field.byte_offset as usize).write(0u8) };
            }
            continue;
        }

        let raw = decode_open_type_slice(reader, arena)?;
        let mut sub = BitReader::new_with_depth(raw, reader.depth());
        let is_group = (item.flags & ExtItemFlags::IS_GROUP) != 0;
        if !is_group {
            debug_assert_eq!(item_fields.len(), 1);
            // SAFETY: Standalone item has `field_count == 1`.
            let field = unsafe { item_fields.get_unchecked(0) };
            let present_off = field.byte_offset as usize;
            let val_off = present_off + field.value_rel_offset as usize;
            // SAFETY: Caller guarantees `val_off` and `present_off` match `AsnOpt<F>` in `dst`.
            unsafe {
                decode_field_trusted(&mut sub, arena, schema, field, dst, dst.add(val_off), depth)?;
                dst.add(present_off).write(1u8);
            }
        } else {
            let pb = item.preamble_bits as usize;
            let mut grp_stack = [0u8; 64];
            let (grp_small, grp_arena, _) = read_uper_bitmap(&mut sub, arena, pb, &mut grp_stack)?;
            let mut g_opt = 0usize;
            for field in item_fields {
                let present_off = field.byte_offset as usize;
                if field.has_preamble_bit() {
                    let present = bitmap_bit_is_set(pb, grp_small, &grp_stack, grp_arena, g_opt);
                    g_opt += 1;
                    if !present {
                        // SAFETY: `present_off` is the `AsnOpt` discriminant byte.
                        unsafe { dst.add(present_off).write(0u8) };
                        continue;
                    }
                }
                let val_off = present_off + field.value_rel_offset as usize;
                // SAFETY: Caller guarantees `val_off` and `present_off` match `AsnOpt<F>` in `dst`.
                unsafe {
                    decode_field_trusted(
                        &mut sub,
                        arena,
                        schema,
                        field,
                        dst,
                        dst.add(val_off),
                        depth,
                    )?;
                    dst.add(present_off).write(1u8);
                }
            }
        }
    }

    if ext_n > item_count {
        if ext_n <= 64 {
            let rem_bits = ext_n - item_count;
            let mask = if rem_bits >= 64 {
                u64::MAX
            } else {
                (1u64 << rem_bits) - 1
            };
            let unknown_set = (ext_small & mask).count_ones();
            for _ in 0..unknown_set {
                skip_open_type(reader)?;
            }
        } else {
            for k in item_count..ext_n {
                if bitmap_bit_is_set(ext_n, ext_small, &ext_stack, ext_arena, k) {
                    skip_open_type(reader)?;
                }
            }
        }
    }
    Ok(())
}

/// Checked scan for whether any known extension item of `layout` is present in `base`.
///
/// # Safety
/// `base` must point to an initialized struct matching `layout`.
unsafe fn scan_struct_extensions_checked(
    schema: &UperTableSchema<'_>,
    layout: &StructLayout,
    base: *const u8,
) -> Result<bool, CodecError> {
    let ext_desc = schema
        .struct_exts
        .get(layout.ext_desc_idx as usize)
        .ok_or(CodecError::InvalidLayout)?;
    let items_start = ext_desc.items_start as usize;
    let items_end = items_start
        .checked_add(ext_desc.item_count as usize)
        .ok_or(CodecError::InvalidLayout)?;
    let items = schema
        .ext_items
        .get(items_start..items_end)
        .ok_or(CodecError::InvalidLayout)?;
    let use_custom_meta = schema.custom_encode_dispatch.is_some();

    let mut any = false;
    for item in items {
        let fstart = item.fields_start as usize;
        let fend = fstart
            .checked_add(item.field_count as usize)
            .ok_or(CodecError::InvalidLayout)?;
        let item_fields = schema
            .fields
            .get(fstart..fend)
            .ok_or(CodecError::InvalidLayout)?;
        for field in item_fields {
            if !field.is_asn_opt_wrapped() {
                return Err(CodecError::InvalidLayout);
            }
            let (present_off, _) = validate_field_offsets(layout, field, schema, use_custom_meta)?;
            // SAFETY: `present_off < struct_size` and `base` points to an initialized struct.
            if unsafe { *base.add(present_off) != 0 } {
                any = true;
            }
        }
    }
    Ok(any)
}

/// Trusted scan for whether any known extension item of `layout` is present in `src`.
///
/// # Safety
/// Caller guarantees `layout.ext_desc_idx` and all extension field layouts match `src`.
#[inline]
unsafe fn scan_struct_extensions_trusted(
    schema: &UperTableSchema<'_>,
    layout: &StructLayout,
    src: *const u8,
) -> bool {
    debug_assert!((layout.ext_desc_idx as usize) < schema.struct_exts.len());
    // SAFETY: Caller guarantees `layout.ext_desc_idx < schema.struct_exts.len()`.
    let ext_desc = unsafe { schema.struct_exts.get_unchecked(layout.ext_desc_idx as usize) };
    let items_start = ext_desc.items_start as usize;
    let items_end = items_start + ext_desc.item_count as usize;
    debug_assert!(items_end <= schema.ext_items.len());
    // SAFETY: Caller guarantees `items_start..items_end` is in bounds of `ext_items`.
    let items = unsafe { schema.ext_items.get_unchecked(items_start..items_end) };

    for item in items {
        let fstart = item.fields_start as usize;
        let fend = fstart + item.field_count as usize;
        debug_assert!(fend <= schema.fields.len());
        // SAFETY: Caller guarantees `fstart..fend` is in bounds of `fields`.
        let item_fields = unsafe { schema.fields.get_unchecked(fstart..fend) };
        for field in item_fields {
            // SAFETY: `field.byte_offset` points to `AsnOpt`'s `0u8`/`1u8` discriminant byte.
            if unsafe { *src.add(field.byte_offset as usize) != 0 } {
                return true;
            }
        }
    }
    false
}

/// Encodes known extension additions & `[[ ... ]]` extension addition groups (X.691 §19.6–§19.9).
///
/// # Safety
/// `src` must point to an initialized struct matching `layout`.
#[allow(clippy::too_many_arguments)]
unsafe fn encode_struct_extensions(
    writer: &mut BitWriter<'_>,
    predictor: &mut OpenTypeLenPredictor,
    schema: &UperTableSchema<'_>,
    struct_idx: usize,
    layout: &StructLayout,
    src: *const u8,
    depth: usize,
    trusted: bool,
) -> Result<(), CodecError> {
    let ext_desc = schema
        .struct_exts
        .get(layout.ext_desc_idx as usize)
        .ok_or(CodecError::InvalidLayout)?;
    let items_start = ext_desc.items_start as usize;
    let items_end = items_start
        .checked_add(ext_desc.item_count as usize)
        .ok_or(CodecError::InvalidLayout)?;
    let items = schema
        .ext_items
        .get(items_start..items_end)
        .ok_or(CodecError::InvalidLayout)?;
    let item_count = items.len();
    if item_count == 0 {
        return Ok(());
    }

    // X.691 §19.7: Encode normally-small length `item_count` (exact match with unrolled codegen).
    let _ = encode_normally_small_length(writer, item_count)?;

    let item_is_present = |item: &ExtItemDesc| -> Result<bool, CodecError> {
        let fstart = item.fields_start as usize;
        let fend = fstart
            .checked_add(item.field_count as usize)
            .ok_or(CodecError::InvalidLayout)?;
        let item_fields = schema
            .fields
            .get(fstart..fend)
            .ok_or(CodecError::InvalidLayout)?;
        for field in item_fields {
            // SAFETY: Caller guarantees `field.byte_offset` points to `AsnOpt`'s discriminant byte.
            if unsafe { *src.add(field.byte_offset as usize) != 0 } {
                return Ok(true);
            }
        }
        Ok(false)
    };

    // Emit extension bitmap bits in order `0..item_count`.
    let mut small_bitmap = 0u64;
    if item_count <= 64 {
        for item in items {
            let p = item_is_present(item)?;
            small_bitmap = (small_bitmap << 1) | (p as u64);
        }
        writer.write_bits(small_bitmap, item_count as u32)?;
    } else {
        for item in items {
            writer.write_bit(item_is_present(item)?)?;
        }
    }

    // Encode each present extension item wrapped in an open type (X.691 §19.9).
    for (idx, item) in items.iter().enumerate() {
        let present = if item_count <= 64 {
            ((small_bitmap >> (item_count - 1 - idx)) & 1) != 0
        } else {
            item_is_present(item)?
        };
        if !present {
            continue;
        }
        let fstart = item.fields_start as usize;
        let fend = fstart
            .checked_add(item.field_count as usize)
            .ok_or(CodecError::InvalidLayout)?;
        let item_fields = schema
            .fields
            .get(fstart..fend)
            .ok_or(CodecError::InvalidLayout)?;
        let is_group = (item.flags & ExtItemFlags::IS_GROUP) != 0;
        let pred_id = ((struct_idx as u32).wrapping_mul(31) ^ (idx as u32)) & 1023;

        encode_open_type_predicted_dyn(writer, pred_id, predictor, &mut |sub, pred| {
            if !is_group {
                if item_fields.len() != 1 {
                    return Err(CodecError::InvalidLayout);
                }
                let field = &item_fields[0];
                let val_off = (field.byte_offset as usize) + (field.value_rel_offset as usize);
                if trusted {
                    // SAFETY: Item is present so payload at `val_off` is initialized.
                    unsafe { encode_field_trusted(sub, pred, schema, field, src.add(val_off), depth) }
                } else {
                    // SAFETY: Item is present and `val_off` was validated by `scan_struct_extensions_checked`.
                    unsafe {
                        encode_field_raw(
                            sub,
                            pred,
                            schema,
                            field,
                            src.add(val_off),
                            (layout.struct_size as usize) - val_off,
                            depth,
                        )
                    }
                }
            } else {
                let pb = item.preamble_bits as usize;
                if pb > 0 && pb <= 64 {
                    let mut gp = 0u64;
                    for field in item_fields {
                        if field.has_preamble_bit() {
                            // SAFETY: `field.byte_offset` points to `AsnOpt`'s discriminant byte.
                            let p = unsafe { *src.add(field.byte_offset as usize) != 0 };
                            gp = (gp << 1) | (p as u64);
                        }
                    }
                    sub.write_bits(gp, pb as u32)?;
                } else if pb > 64 {
                    for field in item_fields {
                        if field.has_preamble_bit() {
                            // SAFETY: `field.byte_offset` points to `AsnOpt`'s discriminant byte.
                            let p = unsafe { *src.add(field.byte_offset as usize) != 0 };
                            sub.write_bit(p)?;
                        }
                    }
                }
                for field in item_fields {
                    let present_off = field.byte_offset as usize;
                    // SAFETY: `present_off` points to `AsnOpt`'s discriminant byte.
                    let is_set = unsafe { *src.add(present_off) != 0 };
                    if field.has_preamble_bit() {
                        if !is_set {
                            continue;
                        }
                    } else if !is_set {
                        return Err(CodecError::InvalidConstraint);
                    }
                    let val_off = present_off + (field.value_rel_offset as usize);
                    if trusted {
                        // SAFETY: `is_set == true` guarantees payload at `val_off` is initialized.
                        unsafe {
                            encode_field_trusted(sub, pred, schema, field, src.add(val_off), depth)?;
                        }
                    } else {
                        // SAFETY: `is_set == true` and `val_off` was validated.
                        unsafe {
                            encode_field_raw(
                                sub,
                                pred,
                                schema,
                                field,
                                src.add(val_off),
                                (layout.struct_size as usize) - val_off,
                                depth,
                            )?;
                        }
                    }
                }
                Ok(())
            }
        })?;
    }

    Ok(())
}

/// Decodes a Tier 0 `#[repr(C, u16)]` UPER `CHOICE` enum `T` (checked).
///
/// # Safety
/// `T` must be a `#[repr(C, u16)]` enum matching `schema.choices[choice_idx]` (exact size, align,
/// variant tags, payload offsets, `'a` lifetimes, and `UnknownExt { index: u64, raw: &'a [u8] }`
/// when extensible).
pub unsafe fn decode_choice<'a, T>(
    reader: &mut BitReader<'a>,
    arena: &mut BumpArena<'a>,
    schema: &UperTableSchema<'_>,
    choice_idx: usize,
) -> Result<T, CodecError> {
    let layout = schema
        .choices
        .get(choice_idx)
        .ok_or(CodecError::InvalidLayout)?;
    if mem::size_of::<T>() != layout.choice_size as usize
        || mem::align_of::<T>() != layout.choice_align as usize
    {
        return Err(CodecError::InvalidLayout);
    }
    let mut out = MaybeUninit::<T>::zeroed();
    let dst = out.as_mut_ptr().cast::<u8>();
    // SAFETY: `out` has exact verified size and alignment of `T`, and caller guarantees schema matches `T`.
    unsafe {
        decode_choice_into(reader, arena, schema, choice_idx, dst, 0)?;
        Ok(out.assume_init())
    }
}

/// Encodes a Tier 0 `#[repr(C, u16)]` UPER `CHOICE` enum `T` (checked).
///
/// # Safety
/// `T` must be a `#[repr(C, u16)]` enum matching `schema.choices[choice_idx]`.
pub unsafe fn encode_choice<T>(
    writer: &mut BitWriter<'_>,
    predictor: &mut OpenTypeLenPredictor,
    schema: &UperTableSchema<'_>,
    choice_idx: usize,
    value: &T,
) -> Result<(), CodecError> {
    let layout = schema
        .choices
        .get(choice_idx)
        .ok_or(CodecError::InvalidLayout)?;
    if mem::size_of::<T>() != layout.choice_size as usize
        || mem::align_of::<T>() != layout.choice_align as usize
    {
        return Err(CodecError::InvalidLayout);
    }
    let src = (value as *const T).cast::<u8>();
    // SAFETY: `value` is an initialized `T` matching `schema.choices[choice_idx]`.
    unsafe { encode_choice_from(writer, predictor, schema, choice_idx, src, 0) }
}

/// Fast trusted Tier 0 `#[repr(C, u16)]` UPER `CHOICE` decoder (uses `MaybeUninit::uninit()`).
///
/// # Safety
/// Caller guarantees `schema.choices[choice_idx]` and all referenced variant descriptors are in
/// bounds and match `T`'s exact RFC 2195 `#[repr(C, u16)]` layout and `'a` lifetimes.
#[inline]
pub unsafe fn decode_choice_trusted<'a, T>(
    reader: &mut BitReader<'a>,
    arena: &mut BumpArena<'a>,
    schema: &UperTableSchema<'_>,
    choice_idx: usize,
) -> Result<T, CodecError> {
    debug_assert!(choice_idx < schema.choices.len());
    // SAFETY: Caller guarantees `choice_idx < schema.choices.len()`.
    let layout = unsafe { schema.choices.get_unchecked(choice_idx) };
    debug_assert_eq!(mem::size_of::<T>(), layout.choice_size as usize);
    debug_assert_eq!(mem::align_of::<T>(), layout.choice_align as usize);

    let mut out = MaybeUninit::<T>::uninit();
    let dst = out.as_mut_ptr().cast::<u8>();
    // SAFETY: `out` is aligned and sized for `T`; `decode_choice_into_trusted` initializes the
    // `u16` tag and active variant payload on `Ok(())`.
    unsafe {
        decode_choice_into_trusted(reader, arena, schema, choice_idx, dst, 0)?;
        Ok(out.assume_init())
    }
}

/// Fast trusted Tier 0 `#[repr(C, u16)]` UPER `CHOICE` encoder.
///
/// # Safety
/// Caller guarantees `schema.choices[choice_idx]` and all referenced variant descriptors are in
/// bounds and match `T`'s exact RFC 2195 `#[repr(C, u16)]` layout.
#[inline]
pub unsafe fn encode_choice_trusted<T>(
    writer: &mut BitWriter<'_>,
    predictor: &mut OpenTypeLenPredictor,
    schema: &UperTableSchema<'_>,
    choice_idx: usize,
    value: &T,
) -> Result<(), CodecError> {
    debug_assert!(choice_idx < schema.choices.len());
    // SAFETY: Caller guarantees `choice_idx < schema.choices.len()`.
    let layout = unsafe { schema.choices.get_unchecked(choice_idx) };
    debug_assert_eq!(mem::size_of::<T>(), layout.choice_size as usize);
    debug_assert_eq!(mem::align_of::<T>(), layout.choice_align as usize);

    let src = (value as *const T).cast::<u8>();
    // SAFETY: `value` is an initialized `T` matching `schema.choices[choice_idx]`.
    unsafe { encode_choice_from_trusted(writer, predictor, schema, choice_idx, src, 0) }
}

/// Validates a `CHOICE` variant `FieldLayoutEntry` offset/alignment inside `layout`.
fn validate_choice_variant(
    layout: &ChoiceLayout,
    variant: &FieldLayoutEntry,
    schema: &UperTableSchema<'_>,
    use_custom_meta: bool,
) -> Result<usize, CodecError> {
    let choice_size = layout.choice_size as usize;
    let choice_align = layout.choice_align as usize;
    if !choice_align.is_power_of_two() || choice_size < 2 {
        return Err(CodecError::InvalidLayout);
    }
    let (inner_size, inner_align) = field_inner_size_align(variant, schema, use_custom_meta)?;
    if inner_align > choice_align {
        return Err(CodecError::InvalidLayout);
    }
    let off = variant.byte_offset as usize;
    if inner_size > 0 {
        if off < 2 || (off & (inner_align - 1)) != 0 {
            return Err(CodecError::InvalidLayout);
        }
        let end = off.checked_add(inner_size).ok_or(CodecError::InvalidLayout)?;
        if end > choice_size {
            return Err(CodecError::InvalidLayout);
        }
    }
    Ok(off)
}

/// Low-level checked `#[repr(C, u16)]` UPER `CHOICE` decoder into raw `dst` (X.691 §23).
///
/// # Safety
/// `dst` must point to `schema.choices[choice_idx].choice_size` writable bytes aligned to
/// `choice_align` valid for lifetime `'a`.
pub unsafe fn decode_choice_into<'a>(
    reader: &mut BitReader<'a>,
    arena: &mut BumpArena<'a>,
    schema: &UperTableSchema<'_>,
    choice_idx: usize,
    dst: *mut u8,
    depth: usize,
) -> Result<(), CodecError> {
    if depth >= MAX_NESTING_DEPTH as usize {
        return Err(CodecError::DepthExceeded);
    }
    let layout = schema
        .choices
        .get(choice_idx)
        .ok_or(CodecError::InvalidLayout)?;
    let choice_size = layout.choice_size as usize;
    let choice_align = layout.choice_align as usize;
    if choice_size < 2 || !choice_align.is_power_of_two() {
        return Err(CodecError::InvalidLayout);
    }
    let total_variants = (layout.root_count as usize) + (layout.ext_count as usize);
    let vstart = layout.variants_start as usize;
    let vend = vstart
        .checked_add(total_variants)
        .ok_or(CodecError::InvalidLayout)?;
    let variants = schema
        .fields
        .get(vstart..vend)
        .ok_or(CodecError::InvalidLayout)?;

    let track_depth = (layout.flags & ChoiceLayoutFlags::IS_RECURSIVE) != 0;
    if track_depth {
        reader.enter_depth()?;
    }

    let res = (|| -> Result<(), CodecError> {
        let is_ext = if layout.is_extensible() {
            decode_bool(reader)?
        } else {
            false
        };
        let use_custom_meta = schema.custom_decode_dispatch.is_some();

        if !is_ext {
            let root_count = layout.root_count as u64;
            if root_count == 0 {
                return Err(CodecError::InvalidConstraint);
            }
            let idx = if root_count == 1 {
                0usize
            } else {
                decode_constrained_int(reader, 0, root_count)? as usize
            };
            let variant = &variants[idx];
            let off = validate_choice_variant(layout, variant, schema, use_custom_meta)?;
            // SAFETY: `validate_choice_variant` proved `off` is aligned and in bounds of `dst`.
            unsafe {
                decode_field_raw(
                    reader,
                    arena,
                    schema,
                    variant,
                    dst,
                    choice_size,
                    dst.add(off),
                    choice_size - off,
                    depth,
                )?;
                dst.cast::<u16>().write(idx as u16);
            }
        } else {
            let ext_idx = decode_normally_small_nonneg_int(reader)?;
            let raw = decode_open_type_slice(reader, arena)?;
            if ext_idx < layout.ext_count as u64 {
                let var_idx = (layout.root_count as usize) + (ext_idx as usize);
                let variant = &variants[var_idx];
                let off = validate_choice_variant(layout, variant, schema, use_custom_meta)?;
                if variant.kind() != Some(FieldStorageKind::Null) {
                    let mut sub = BitReader::new_with_depth(raw, reader.depth());
                    // SAFETY: `validate_choice_variant` proved `off` is aligned and in bounds.
                    unsafe {
                        decode_field_raw(
                            &mut sub,
                            arena,
                            schema,
                            variant,
                            dst,
                            choice_size,
                            dst.add(off),
                            choice_size - off,
                            depth,
                        )?;
                    }
                }
                // SAFETY: `choice_size >= 2` and `dst` is aligned to `choice_align >= 2`.
                unsafe { dst.cast::<u16>().write(var_idx as u16) };
            } else {
                let payload_base = choice_align;
                let index_off = payload_base + mem::offset_of!(ChoiceUnknownExtPayload<'static>, index);
                let raw_off = payload_base + mem::offset_of!(ChoiceUnknownExtPayload<'static>, raw);
                let end = raw_off
                    .checked_add(mem::size_of::<&[u8]>())
                    .ok_or(CodecError::InvalidLayout)?;
                if end > choice_size {
                    return Err(CodecError::InvalidLayout);
                }
                let unknown_tag = layout
                    .root_count
                    .checked_add(layout.ext_count)
                    .ok_or(CodecError::InvalidLayout)?;
                // SAFETY: Verified `index_off` and `raw_off + size_of::<&[u8]>()` within `choice_size`.
                unsafe {
                    dst.add(index_off).cast::<u64>().write(ext_idx);
                    dst.add(raw_off).cast::<&'a [u8]>().write(raw);
                    dst.cast::<u16>().write(unknown_tag);
                }
            }
        }
        Ok(())
    })();

    if track_depth {
        reader.exit_depth();
    }
    res
}

/// Fast trusted low-level `#[repr(C, u16)]` UPER `CHOICE` decoder into raw `dst` (X.691 §23).
///
/// # Safety
/// Caller guarantees `dst` matches `schema.choices[choice_idx]` (size, align, variant layouts,
/// and `'a` lifetimes).
pub unsafe fn decode_choice_into_trusted<'a>(
    reader: &mut BitReader<'a>,
    arena: &mut BumpArena<'a>,
    schema: &UperTableSchema<'_>,
    choice_idx: usize,
    dst: *mut u8,
    depth: usize,
) -> Result<(), CodecError> {
    if depth >= MAX_NESTING_DEPTH as usize {
        return Err(CodecError::DepthExceeded);
    }
    debug_assert!(choice_idx < schema.choices.len());
    // SAFETY: Caller guarantees `choice_idx < schema.choices.len()`.
    let layout = unsafe { schema.choices.get_unchecked(choice_idx) };
    let vstart = layout.variants_start as usize;
    let total_variants = (layout.root_count as usize) + (layout.ext_count as usize);
    debug_assert!(vstart + total_variants <= schema.fields.len());
    // SAFETY: Caller guarantees `vstart..vstart + total_variants` is in bounds of `fields`.
    let variants = unsafe { schema.fields.get_unchecked(vstart..vstart + total_variants) };

    let track_depth = (layout.flags & ChoiceLayoutFlags::IS_RECURSIVE) != 0;
    if track_depth {
        reader.enter_depth()?;
    }

    let res = (|| -> Result<(), CodecError> {
        let is_ext = if layout.is_extensible() {
            decode_bool(reader)?
        } else {
            false
        };

        if !is_ext {
            let root_count = layout.root_count as u64;
            let idx = if root_count == 1 {
                0usize
            } else {
                decode_constrained_int(reader, 0, root_count)? as usize
            };
            // SAFETY: `idx < root_count <= variants.len()`.
            let variant = unsafe { variants.get_unchecked(idx) };
            // SAFETY: Caller guarantees `variant.byte_offset` is aligned and writable inside `dst`.
            unsafe {
                decode_field_trusted(
                    reader,
                    arena,
                    schema,
                    variant,
                    dst,
                    dst.add(variant.byte_offset as usize),
                    depth,
                )?;
                dst.cast::<u16>().write(idx as u16);
            }
        } else {
            let ext_idx = decode_normally_small_nonneg_int(reader)?;
            let raw = decode_open_type_slice(reader, arena)?;
            if ext_idx < layout.ext_count as u64 {
                let var_idx = (layout.root_count as usize) + (ext_idx as usize);
                // SAFETY: `var_idx < root_count + ext_count == variants.len()`.
                let variant = unsafe { variants.get_unchecked(var_idx) };
                if variant.kind() != Some(FieldStorageKind::Null) {
                    let mut sub = BitReader::new_with_depth(raw, reader.depth());
                    // SAFETY: Caller guarantees `variant.byte_offset` is aligned and writable.
                    unsafe {
                        decode_field_trusted(
                            &mut sub,
                            arena,
                            schema,
                            variant,
                            dst,
                            dst.add(variant.byte_offset as usize),
                            depth,
                        )?;
                    }
                }
                // SAFETY: `dst` is aligned to `choice_align >= 2`.
                unsafe { dst.cast::<u16>().write(var_idx as u16) };
            } else {
                let payload_base = layout.choice_align as usize;
                let index_off = payload_base + mem::offset_of!(ChoiceUnknownExtPayload<'static>, index);
                let raw_off = payload_base + mem::offset_of!(ChoiceUnknownExtPayload<'static>, raw);
                let unknown_tag = layout.root_count + layout.ext_count;
                // SAFETY: RFC 2195 `#[repr(C, u16)]` places `UnknownExt` payload at `choice_align`.
                unsafe {
                    dst.add(index_off).cast::<u64>().write(ext_idx);
                    dst.add(raw_off).cast::<&'a [u8]>().write(raw);
                    dst.cast::<u16>().write(unknown_tag);
                }
            }
        }
        Ok(())
    })();

    if track_depth {
        reader.exit_depth();
    }
    res
}

/// Low-level checked `#[repr(C, u16)]` UPER `CHOICE` encoder from raw `src` (X.691 §23).
///
/// # Safety
/// `src` must point to an initialized `#[repr(C, u16)]` `CHOICE` matching `schema.choices[choice_idx]`.
pub unsafe fn encode_choice_from(
    writer: &mut BitWriter<'_>,
    predictor: &mut OpenTypeLenPredictor,
    schema: &UperTableSchema<'_>,
    choice_idx: usize,
    src: *const u8,
    depth: usize,
) -> Result<(), CodecError> {
    if depth >= MAX_NESTING_DEPTH as usize {
        return Err(CodecError::DepthExceeded);
    }
    let layout = schema
        .choices
        .get(choice_idx)
        .ok_or(CodecError::InvalidLayout)?;
    let choice_size = layout.choice_size as usize;
    let choice_align = layout.choice_align as usize;
    if choice_size < 2 || !choice_align.is_power_of_two() {
        return Err(CodecError::InvalidLayout);
    }
    let total_variants = (layout.root_count as usize) + (layout.ext_count as usize);
    let vstart = layout.variants_start as usize;
    let vend = vstart
        .checked_add(total_variants)
        .ok_or(CodecError::InvalidLayout)?;
    let variants = schema
        .fields
        .get(vstart..vend)
        .ok_or(CodecError::InvalidLayout)?;

    // SAFETY: `src` points to an initialized `#[repr(C, u16)]` enum with tag at offset 0.
    let tag = unsafe { src.cast::<u16>().read() };
    let root_count = layout.root_count;
    let use_custom_meta = schema.custom_encode_dispatch.is_some();

    if tag < root_count {
        if layout.is_extensible() {
            encode_bool(writer, false)?;
        }
        if root_count > 1 {
            encode_constrained_int(writer, 0, root_count as u64, tag as i64)?;
        }
        let variant = &variants[tag as usize];
        let off = validate_choice_variant(layout, variant, schema, use_custom_meta)?;
        // SAFETY: `tag` identifies the active initialized variant at `src.add(off)`.
        unsafe {
            encode_field_raw(
                writer,
                predictor,
                schema,
                variant,
                src.add(off),
                choice_size - off,
                depth,
            )
        }
    } else if layout.is_extensible() {
        let ext_rel = tag - root_count;
        if ext_rel < layout.ext_count {
            encode_bool(writer, true)?;
            encode_normally_small_nonneg_int(writer, ext_rel as u64)?;
            let variant = &variants[tag as usize];
            let off = validate_choice_variant(layout, variant, schema, use_custom_meta)?;
            if variant.kind() == Some(FieldStorageKind::Null) {
                encode_open_type_empty(writer)
            } else {
                let pred_id = ((choice_idx as u32).wrapping_mul(37) ^ (ext_rel as u32)) & 1023;
                encode_open_type_predicted_dyn(writer, pred_id, predictor, &mut |sub, pred| {
                    // SAFETY: `tag` identifies the active initialized extension variant.
                    unsafe {
                        encode_field_raw(
                            sub,
                            pred,
                            schema,
                            variant,
                            src.add(off),
                            choice_size - off,
                            depth,
                        )
                    }
                })
            }
        } else if ext_rel == layout.ext_count {
            let payload_base = choice_align;
            let index_off = payload_base + mem::offset_of!(ChoiceUnknownExtPayload<'static>, index);
            let raw_off = payload_base + mem::offset_of!(ChoiceUnknownExtPayload<'static>, raw);
            let end = raw_off
                .checked_add(mem::size_of::<&[u8]>())
                .ok_or(CodecError::InvalidLayout)?;
            if end > choice_size {
                return Err(CodecError::InvalidLayout);
            }
            // SAFETY: `tag == root_count + ext_count` is `UnknownExt { index, raw }`.
            let (index, raw) = unsafe {
                (
                    src.add(index_off).cast::<u64>().read(),
                    src.add(raw_off).cast::<&[u8]>().read(),
                )
            };
            encode_bool(writer, true)?;
            encode_normally_small_nonneg_int(writer, index)?;
            encode_open_type_raw(writer, raw)
        } else {
            Err(CodecError::InvalidEnumIndex)
        }
    } else {
        Err(CodecError::InvalidEnumIndex)
    }
}

/// Fast trusted low-level `#[repr(C, u16)]` UPER `CHOICE` encoder from raw `src` (X.691 §23).
///
/// # Safety
/// Caller guarantees `src` points to an initialized `#[repr(C, u16)]` `CHOICE` matching
/// `schema.choices[choice_idx]`.
pub unsafe fn encode_choice_from_trusted(
    writer: &mut BitWriter<'_>,
    predictor: &mut OpenTypeLenPredictor,
    schema: &UperTableSchema<'_>,
    choice_idx: usize,
    src: *const u8,
    depth: usize,
) -> Result<(), CodecError> {
    if depth >= MAX_NESTING_DEPTH as usize {
        return Err(CodecError::DepthExceeded);
    }
    debug_assert!(choice_idx < schema.choices.len());
    // SAFETY: Caller guarantees `choice_idx < schema.choices.len()`.
    let layout = unsafe { schema.choices.get_unchecked(choice_idx) };
    let vstart = layout.variants_start as usize;
    let total_variants = (layout.root_count as usize) + (layout.ext_count as usize);
    debug_assert!(vstart + total_variants <= schema.fields.len());
    // SAFETY: Caller guarantees `vstart..vstart + total_variants` is in bounds of `fields`.
    let variants = unsafe { schema.fields.get_unchecked(vstart..vstart + total_variants) };

    // SAFETY: `src` points to an initialized `#[repr(C, u16)]` enum with tag at offset 0.
    let tag = unsafe { src.cast::<u16>().read() };
    let root_count = layout.root_count;

    if tag < root_count {
        if layout.is_extensible() {
            encode_bool(writer, false)?;
        }
        if root_count > 1 {
            encode_constrained_int(writer, 0, root_count as u64, tag as i64)?;
        }
        // SAFETY: `tag < root_count <= variants.len()`.
        let variant = unsafe { variants.get_unchecked(tag as usize) };
        // SAFETY: `tag` identifies the active initialized variant at `variant.byte_offset`.
        unsafe {
            encode_field_trusted(
                writer,
                predictor,
                schema,
                variant,
                src.add(variant.byte_offset as usize),
                depth,
            )
        }
    } else if layout.is_extensible() {
        let ext_rel = tag - root_count;
        if ext_rel < layout.ext_count {
            encode_bool(writer, true)?;
            encode_normally_small_nonneg_int(writer, ext_rel as u64)?;
            // SAFETY: `tag < root_count + ext_count == variants.len()`.
            let variant = unsafe { variants.get_unchecked(tag as usize) };
            if variant.kind() == Some(FieldStorageKind::Null) {
                encode_open_type_empty(writer)
            } else {
                let pred_id = ((choice_idx as u32).wrapping_mul(37) ^ (ext_rel as u32)) & 1023;
                encode_open_type_predicted_dyn(writer, pred_id, predictor, &mut |sub, pred| {
                    // SAFETY: `tag` identifies the active initialized extension variant.
                    unsafe {
                        encode_field_trusted(
                            sub,
                            pred,
                            schema,
                            variant,
                            src.add(variant.byte_offset as usize),
                            depth,
                        )
                    }
                })
            }
        } else if ext_rel == layout.ext_count {
            let payload_base = layout.choice_align as usize;
            let index_off = payload_base + mem::offset_of!(ChoiceUnknownExtPayload<'static>, index);
            let raw_off = payload_base + mem::offset_of!(ChoiceUnknownExtPayload<'static>, raw);
            // SAFETY: `tag == root_count + ext_count` is `UnknownExt { index, raw }`.
            let (index, raw) = unsafe {
                (
                    src.add(index_off).cast::<u64>().read(),
                    src.add(raw_off).cast::<&[u8]>().read(),
                )
            };
            encode_bool(writer, true)?;
            encode_normally_small_nonneg_int(writer, index)?;
            encode_open_type_raw(writer, raw)
        } else {
            Err(CodecError::InvalidEnumIndex)
        }
    } else {
        Err(CodecError::InvalidEnumIndex)
    }
}

/// Reads a sibling IOC key scalar from `struct_base + key_offset` as `i64`.
///
/// # Safety
/// `struct_base + key_offset` must point to an initialized, properly aligned scalar of `kind`.
#[inline]
unsafe fn read_sibling_ioc_key(
    struct_base: *const u8,
    key_offset: usize,
    kind: IocKeyKind,
) -> i64 {
    // SAFETY: Caller guarantees `key_offset` is in bounds and aligned for `kind`.
    let p = unsafe { struct_base.add(key_offset) };
    match kind {
        IocKeyKind::U8 => {
            // SAFETY: `p` points to an initialized `u8`.
            (unsafe { p.cast::<u8>().read() }) as i64
        }
        IocKeyKind::U16 => {
            // SAFETY: `p` points to an initialized `u16`.
            (unsafe { p.cast::<u16>().read() }) as i64
        }
        IocKeyKind::U32 => {
            // SAFETY: `p` points to an initialized `u32`.
            (unsafe { p.cast::<u32>().read() }) as i64
        }
        IocKeyKind::I64 => {
            // SAFETY: `p` points to an initialized `i64`.
            unsafe { p.cast::<i64>().read() }
        }
        IocKeyKind::U64 => {
            // SAFETY: `p` points to an initialized `u64`.
            (unsafe { p.cast::<u64>().read() }) as i64
        }
        IocKeyKind::I8 => {
            // SAFETY: `p` points to an initialized `i8`.
            (unsafe { p.cast::<i8>().read() }) as i64
        }
        IocKeyKind::I16 => {
            // SAFETY: `p` points to an initialized `i16`.
            (unsafe { p.cast::<i16>().read() }) as i64
        }
        IocKeyKind::I32 => {
            // SAFETY: `p` points to an initialized `i32`.
            (unsafe { p.cast::<i32>().read() }) as i64
        }
    }
}

/// Decodes a Tier 0 `#[repr(C, u16)]` keyed `OpenTypeEnum` using 6-ISA `find_u16_sorted` (default)
/// or sorted `i64` binary search (`IocTableFlags::KEYS_I64`).
///
/// # Safety
/// - `struct_base` must point to the enclosing struct containing the already-decoded sibling key
///   at `ioc.key_offset`.
/// - `dst` must point to writable, properly aligned storage for the `#[repr(C, u16)]` `OpenTypeEnum`.
#[allow(clippy::too_many_arguments)]
unsafe fn decode_keyed_open_type<'a>(
    reader: &mut BitReader<'a>,
    arena: &mut BumpArena<'a>,
    schema: &UperTableSchema<'_>,
    ioc_idx: u16,
    struct_base: *const u8,
    struct_size: usize,
    dst: *mut u8,
    depth: usize,
    trusted: bool,
) -> Result<(), CodecError> {
    let ioc = schema
        .ioc_tables
        .get(ioc_idx as usize)
        .ok_or(CodecError::InvalidLayout)?;
    let key_kind = IocKeyKind::try_from_u8(ioc.key_kind).ok_or(CodecError::InvalidLayout)?;
    let key_off = ioc.key_offset as usize;
    if !trusted {
        let (ksz, kalign) = key_kind.size_align();
        let kend = key_off.checked_add(ksz).ok_or(CodecError::InvalidLayout)?;
        if kend > struct_size || (key_off & (kalign - 1)) != 0 {
            return Err(CodecError::InvalidLayout);
        }
    }
    // SAFETY: Sibling key at `struct_base + key_off` was decoded earlier in this struct.
    let key = unsafe { read_sibling_ioc_key(struct_base, key_off, key_kind) };

    let raw = decode_open_type_slice(reader, arena)?;
    let entry_count = ioc.entry_count as usize;
    let kstart = ioc.keys_start as usize;
    let kend = kstart
        .checked_add(entry_count)
        .ok_or(CodecError::InvalidLayout)?;
    let found = if (ioc.flags & IocTableFlags::KEYS_I64) == 0 {
        let keys = schema
            .ioc_keys_u16
            .get(kstart..kend)
            .ok_or(CodecError::InvalidLayout)?;
        u16::try_from(key)
            .ok()
            .and_then(|k16| find_u16_sorted(keys, k16))
    } else {
        let keys = schema
            .ioc_keys_i64
            .get(kstart..kend)
            .ok_or(CodecError::InvalidLayout)?;
        keys.binary_search(&key).ok()
    };

    if let Some(idx) = found {
        let vstart = ioc.variants_start as usize;
        let variant = schema
            .fields
            .get(vstart.checked_add(idx).ok_or(CodecError::InvalidLayout)?)
            .ok_or(CodecError::InvalidLayout)?;
        if variant.kind() != Some(FieldStorageKind::Null) {
            let mut sub = BitReader::new_with_depth(raw, reader.depth());
            let off = variant.byte_offset as usize;
            if trusted {
                // SAFETY: Caller guarantees `dst.add(off)` is aligned and writable for `variant`.
                unsafe {
                    decode_field_trusted(&mut sub, arena, schema, variant, dst, dst.add(off), depth)?;
                }
            } else {
                let enum_size = ioc.enum_size as usize;
                let (vsz, valign) =
                    field_inner_size_align(variant, schema, schema.custom_decode_dispatch.is_some())?;
                if off < 2
                    || (off & (valign - 1)) != 0
                    || off.checked_add(vsz).is_none_or(|e| e > enum_size)
                {
                    return Err(CodecError::InvalidLayout);
                }
                // SAFETY: Validated `off` bounds & alignment within `enum_size`.
                unsafe {
                    decode_field_raw(
                        &mut sub,
                        arena,
                        schema,
                        variant,
                        dst,
                        enum_size,
                        dst.add(off),
                        enum_size - off,
                        depth,
                    )?;
                }
            }
        }
        // SAFETY: `dst` is aligned to `ioc.enum_align() >= 2` with tag at offset 0.
        unsafe { dst.cast::<u16>().write(idx as u16) };
    } else {
        let payload_base = ioc.enum_align();
        let key_field_off = payload_base + mem::offset_of!(OpenTypeUnknownPayload<'static>, key);
        let raw_field_off = payload_base + mem::offset_of!(OpenTypeUnknownPayload<'static>, raw);
        if !trusted {
            let end = raw_field_off
                .checked_add(mem::size_of::<&[u8]>())
                .ok_or(CodecError::InvalidLayout)?;
            if end > ioc.enum_size as usize {
                return Err(CodecError::InvalidLayout);
            }
        }
        // SAFETY: RFC 2195 `#[repr(C, u16)]` places `Unknown { key, raw }` payload at `enum_align`.
        unsafe {
            dst.add(key_field_off).cast::<i64>().write(key);
            dst.add(raw_field_off).cast::<&'a [u8]>().write(raw);
            dst.cast::<u16>().write(ioc.entry_count);
        }
    }

    Ok(())
}

/// Encodes a Tier 0 `#[repr(C, u16)]` keyed `OpenTypeEnum` from `src`.
///
/// # Safety
/// `src` must point to an initialized `#[repr(C, u16)]` `OpenTypeEnum` matching `schema.ioc_tables[ioc_idx]`.
unsafe fn encode_keyed_open_type(
    writer: &mut BitWriter<'_>,
    predictor: &mut OpenTypeLenPredictor,
    schema: &UperTableSchema<'_>,
    ioc_idx: u16,
    src: *const u8,
    depth: usize,
    trusted: bool,
) -> Result<(), CodecError> {
    let ioc = schema
        .ioc_tables
        .get(ioc_idx as usize)
        .ok_or(CodecError::InvalidLayout)?;
    // SAFETY: `src` points to an initialized `#[repr(C, u16)]` enum with tag at offset 0.
    let tag = unsafe { src.cast::<u16>().read() };

    if tag < ioc.entry_count {
        let vstart = ioc.variants_start as usize;
        let variant = schema
            .fields
            .get(vstart.checked_add(tag as usize).ok_or(CodecError::InvalidLayout)?)
            .ok_or(CodecError::InvalidLayout)?;
        if variant.kind() == Some(FieldStorageKind::Null) {
            return encode_open_type_empty(writer);
        }
        let off = variant.byte_offset as usize;
        let enum_size = ioc.enum_size as usize;
        if !trusted {
            let (vsz, valign) =
                field_inner_size_align(variant, schema, schema.custom_encode_dispatch.is_some())?;
            if off < 2
                || (off & (valign - 1)) != 0
                || off.checked_add(vsz).is_none_or(|e| e > enum_size)
            {
                return Err(CodecError::InvalidLayout);
            }
        }
        let pred_id = ((ioc_idx as u32).wrapping_mul(41) ^ (tag as u32)) & 1023;
        encode_open_type_predicted_dyn(writer, pred_id, predictor, &mut |sub, pred| {
            if trusted {
                // SAFETY: `tag` identifies the active initialized variant at `src.add(off)`.
                unsafe { encode_field_trusted(sub, pred, schema, variant, src.add(off), depth) }
            } else {
                // SAFETY: `tag` identifies the active initialized variant with validated bounds.
                unsafe {
                    encode_field_raw(
                        sub,
                        pred,
                        schema,
                        variant,
                        src.add(off),
                        enum_size - off,
                        depth,
                    )
                }
            }
        })
    } else if tag == ioc.entry_count {
        let payload_base = ioc.enum_align();
        let raw_field_off = payload_base + mem::offset_of!(OpenTypeUnknownPayload<'static>, raw);
        if !trusted {
            let end = raw_field_off
                .checked_add(mem::size_of::<&[u8]>())
                .ok_or(CodecError::InvalidLayout)?;
            if end > ioc.enum_size as usize {
                return Err(CodecError::InvalidLayout);
            }
        }
        // SAFETY: `tag == entry_count` is `Unknown { key, raw }`, with `raw` at `raw_field_off`.
        let raw = unsafe { src.add(raw_field_off).cast::<&[u8]>().read() };
        encode_open_type_raw(writer, raw)
    } else {
        Err(CodecError::InvalidEnumIndex)
    }
}
