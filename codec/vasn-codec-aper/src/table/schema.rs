#![allow(unused_imports)]
use core::fmt;
use core::mem::{self, MaybeUninit};
use core::ptr;

use vasn_ir::{
    AlphabetId, AperRegime, AperTypeDesc, IrTables, NO_PAYLOAD, PREAMBLE_BITS_OVERFLOW, TypeFlags, TypeId,
    TypeKind, WideRangeId,
};
use vasn_simd::ops::ioc_u16::find_u16_sorted;
use vasn_simd::{
    BitReader, BitSlice, BitWriter, BumpArena, CodecError, MAX_NESTING_DEPTH, OpenTypeLenPredictor,
};

use crate::primitives::{
    EnumIndex, UnconstrainedLen, decode_bit_string_fixed_u64, decode_bit_string_fixed_u128,
    decode_bit_string_slice, decode_bool, decode_constrained_int, decode_enumerated,
    decode_extensible_int, decode_known_multiplier_string, decode_length_constrained,
    decode_length_unconstrained, decode_normally_small_length, decode_normally_small_nonneg_int,
    decode_octet_string_slice, decode_open_type_reader, decode_open_type_slice,
    decode_semi_constrained_int_i128, decode_unconstrained_int_i128, decode_utf8_string,
    decode_wide_constrained_int, decode_wide_extensible_int, encode_bit_string_fixed_u64,
    encode_bit_string_fixed_u128, encode_bit_string_slice, encode_bool, encode_constrained_int,
    encode_enumerated, encode_extensible_int, encode_known_multiplier_string,
    encode_length_constrained, encode_length_unconstrained, encode_normally_small_length,
    encode_normally_small_nonneg_int, encode_octet_string_slice, encode_open_type_empty,
    encode_open_type_predicted_dyn, encode_open_type_predicted_in_place, encode_open_type_raw,
    encode_semi_constrained_int_i128, encode_unconstrained_int_i128, encode_utf8_string,
    encode_wide_constrained_int, encode_wide_extensible_int, skip_open_type,
    skip_unknown_extensions,
};

/// Maximum `TypeKind::Alias` indirection hops before reporting [`CodecError::DepthExceeded`].
const MAX_ALIAS_HOPS: usize = 16;

/// Rust in-memory storage representation for a field inside a `#[repr(C)]` table-mode struct.
#[repr(u8)]
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum FieldStorageKind {
    /// `bool` (1B).
    Bool = 0,
    /// `u8` (1B).
    IntU8 = 1,
    /// `u16` (2B).
    IntU16 = 2,
    /// `u32` (4B).
    IntU32 = 3,
    /// `u64` (8B).
    IntU64 = 4,
    /// `i8` (1B).
    IntI8 = 5,
    /// `i16` (2B).
    IntI16 = 6,
    /// `i32` (4B).
    IntI32 = 7,
    /// `i64` (8B).
    IntI64 = 8,
    /// `i128` (16B).
    IntI128 = 9,
    /// Canonical `ENUMERATED` index stored as `u32` (`0..root_count` for root, `root_count + ext` for ext).
    EnumU32 = 10,
    /// Fixed-size `BIT STRING (SIZE(k))` (`k <= 8`) stored LSB right-aligned in `u8`.
    FixedBitsU8 = 11,
    /// Fixed-size `BIT STRING (SIZE(k))` (`k <= 16`) stored LSB right-aligned in `u16`.
    FixedBitsU16 = 12,
    /// Fixed-size `BIT STRING (SIZE(k))` (`k <= 32`) stored LSB right-aligned in `u32`.
    FixedBitsU32 = 13,
    /// Fixed-size `BIT STRING (SIZE(k))` (`k <= 64`) stored LSB right-aligned in `u64`.
    FixedBitsU64 = 14,
    /// Fixed-size `BIT STRING (SIZE(k))` (`k <= 128`) stored LSB right-aligned in `u128`.
    FixedBitsU128 = 15,
    /// Fixed-size `OCTET STRING (SIZE(N))` stored inline as `[u8; N]` (`N` in [`FieldLayoutEntry::aux`]).
    FixedBytes = 16,
    /// Variable/general `BIT STRING` stored as [`BitSlice<'a>`].
    BitSlice = 17,
    /// Variable/general `OCTET STRING` stored as `&'a [u8]`.
    OctetSlice = 18,
    /// Character string stored as `&'a str`.
    StrSlice = 19,
    /// Nested table-mode `#[repr(C)]` `SEQUENCE`/`SET` struct (index into `AperTableSchema::structs` in `aux`).
    NestedSeq = 20,
    /// Custom callback codec (index into `AperTableSchema::custom_meta` / `custom_codecs` in `aux`)
    /// for safe Rust `CHOICE` enums, `SEQUENCE OF` containers, typed `OPEN TYPE` fields, or unrolled children.
    Custom = 21,
    /// Open Type (`OPEN TYPE`) raw payload stored as `&'a [u8]`.
    OpenTypeSlice = 22,
    /// Non-extensible fixed `OCTET STRING (SIZE(N))` stored inline as `[u8; N]` (`N = aux`, zero IR lookup).
    /// Follows X.691 §17.6 (`N <= 2` unaligned) / §17.7 (`N >= 3` octet-aligned).
    InlineBytes = 23,
    /// Non-extensible `ENUMERATED` stored as `u8` (`root_count = aux`, zero IR lookup).
    FastRootEnumU8 = 24,
    /// Non-extensible `ENUMERATED` stored as `u16` (`root_count = aux`, zero IR lookup).
    FastRootEnumU16 = 25,
    /// Non-extensible `ENUMERATED` stored as `u32` (`root_count = aux`, zero IR lookup).
    FastRootEnumU32 = 26,
    /// Non-extensible `BIT STRING (SIZE(N))` (`N = aux <= 8`) stored in `u8` (zero IR lookup).
    FastFixedBitsU8 = 27,
    /// Non-extensible `BIT STRING (SIZE(N))` (`N = aux <= 16`) stored in `u16` (zero IR lookup).
    FastFixedBitsU16 = 28,
    /// Non-extensible `BIT STRING (SIZE(N))` (`N = aux <= 32`) stored in `u32` (zero IR lookup).
    FastFixedBitsU32 = 29,
    /// Non-extensible `BIT STRING (SIZE(N))` (`N = aux <= 64`) stored in `u64` (zero IR lookup).
    FastFixedBitsU64 = 30,
    /// Non-extensible constrained `INTEGER` stored as `u8` (`lb = aux as i32`, `range = type_id.0`, zero IR lookup).
    FastConstrainedU8 = 31,
    /// Non-extensible constrained `INTEGER` stored as `u16` (`lb = aux as i32`, `range = type_id.0`, zero IR lookup).
    FastConstrainedU16 = 32,
    /// Non-extensible constrained `INTEGER` stored as `u32` (`lb = aux as i32`, `range = type_id.0`, zero IR lookup).
    FastConstrainedU32 = 33,
    /// Non-extensible constrained `INTEGER` stored as `i8` (`lb = aux as i32`, `range = type_id.0`, zero IR lookup).
    FastConstrainedI8 = 34,
    /// Non-extensible constrained `INTEGER` stored as `i16` (`lb = aux as i32`, `range = type_id.0`, zero IR lookup).
    FastConstrainedI16 = 35,
    /// Non-extensible constrained `INTEGER` stored as `i32` (`lb = aux as i32`, `range = type_id.0`, zero IR lookup).
    FastConstrainedI32 = 36,
    /// Fused mandatory unaligned bit-window run (`aux` indexes `schema.bit_window_runs`).
    BitWindowRun = 37,
    /// `SEQUENCE OF <TableStruct | Choice>` stored as `&'a [Elem]` (`aux` indexes `schema.seq_of_tables`).
    SeqOfTableStruct = 38,
    /// `()` unit value (`NULL`, X.691 §18 — 0 bytes, 0 bits on wire).
    Null = 39,
    /// table-mode `#[repr(C, u16)]` `CHOICE` enum (`aux` indexes `schema.choices`).
    Choice = 40,
    /// table-mode `#[repr(C, u16)]` keyed `OpenTypeEnum` (`aux` indexes `schema.ioc_tables`).
    KeyedOpenType = 41,
    /// Extensible `#[repr(C, u16)]` `ENUMERATED` with `UnknownExt(u32)` (`aux` = `root_count`, 8B / align 4).
    FastExtEnum = 42,
}

impl FieldStorageKind {
    /// Converts a raw `u8` discriminant into a [`FieldStorageKind`].
    #[inline]
    pub const fn try_from_u8(raw: u8) -> Option<Self> {
        match raw {
            0 => Some(Self::Bool),
            1 => Some(Self::IntU8),
            2 => Some(Self::IntU16),
            3 => Some(Self::IntU32),
            4 => Some(Self::IntU64),
            5 => Some(Self::IntI8),
            6 => Some(Self::IntI16),
            7 => Some(Self::IntI32),
            8 => Some(Self::IntI64),
            9 => Some(Self::IntI128),
            10 => Some(Self::EnumU32),
            11 => Some(Self::FixedBitsU8),
            12 => Some(Self::FixedBitsU16),
            13 => Some(Self::FixedBitsU32),
            14 => Some(Self::FixedBitsU64),
            15 => Some(Self::FixedBitsU128),
            16 => Some(Self::FixedBytes),
            17 => Some(Self::BitSlice),
            18 => Some(Self::OctetSlice),
            19 => Some(Self::StrSlice),
            20 => Some(Self::NestedSeq),
            21 => Some(Self::Custom),
            22 => Some(Self::OpenTypeSlice),
            23 => Some(Self::InlineBytes),
            24 => Some(Self::FastRootEnumU8),
            25 => Some(Self::FastRootEnumU16),
            26 => Some(Self::FastRootEnumU32),
            27 => Some(Self::FastFixedBitsU8),
            28 => Some(Self::FastFixedBitsU16),
            29 => Some(Self::FastFixedBitsU32),
            30 => Some(Self::FastFixedBitsU64),
            31 => Some(Self::FastConstrainedU8),
            32 => Some(Self::FastConstrainedU16),
            33 => Some(Self::FastConstrainedU32),
            34 => Some(Self::FastConstrainedI8),
            35 => Some(Self::FastConstrainedI16),
            36 => Some(Self::FastConstrainedI32),
            37 => Some(Self::BitWindowRun),
            38 => Some(Self::SeqOfTableStruct),
            39 => Some(Self::Null),
            40 => Some(Self::Choice),
            41 => Some(Self::KeyedOpenType),
            42 => Some(Self::FastExtEnum),
            _ => None,
        }
    }

    /// Returns the raw `u8` discriminant.
    #[inline]
    pub const fn as_u8(self) -> u8 {
        self as u8
    }
}

/// Optionality / `AsnOpt` wrapper tag constants for [`FieldLayoutEntry::is_optional`].
pub struct FieldOptionalKind;

impl FieldOptionalKind {
    /// Mandatory root field stored directly at `offset` (no preamble bit, no `AsnOpt`).
    pub const MANDATORY: u8 = 0;
    /// Optional/default field stored inside `AsnOpt<V>` at `offset` with 1 root or group preamble bit.
    pub const OPTIONAL: u8 = 1;
    /// Mandatory member inside an `[[ ... ]]` extension addition group: occupies NO group preamble
    /// bit, yet is stored inside `AsnOpt<V>` at `offset` (`opt_value_offset` valid).
    pub const EXT_GROUP_MANDATORY: u8 = 2;
}

/// 16-byte `#[repr(C)]` layout descriptor for one field inside a table-mode `SEQUENCE`/`SET` struct.
#[repr(C)]
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct FieldLayoutEntry {
    /// Byte offset of this field inside the enclosing `#[repr(C)]` struct (`core::mem::offset_of!`).
    pub offset: u32,
    /// Target APER type descriptor [`TypeId`] in [`IrTables::aper_types`].
    pub type_id: TypeId,
    /// Discriminant of [`FieldStorageKind`].
    pub storage_kind: u8,
    /// Optionality tag from [`FieldOptionalKind`] (`0` = mandatory, `1` = optional `AsnOpt<V>`,
    /// `2` = mandatory inside extension group `AsnOpt<V>`).
    pub is_optional: u8,
    /// `AsnOpt::<V>::VALUE_OFFSET as u16` when `is_optional != 0` (ensuring exact alignment for any `V`);
    /// `0` when mandatory.
    pub opt_value_offset: u16,
    /// Storage-specific auxiliary value: byte length for `FixedBytes`/`InlineBytes`, bit width
    /// for `FastFixedBits*`, root count for `FastRootEnum*`/`FastExtEnum`, `lb` for `FastConstrained*`,
    /// or index into `structs`/`choices`/`ioc_tables`/`bit_window_runs`/`seq_of_tables`/`custom_meta`.
    pub aux: u32,
}

const _: () = {
    assert!(mem::size_of::<FieldLayoutEntry>() == 16);
    assert!(mem::align_of::<FieldLayoutEntry>() == 4);
};

/// Sentinel [`StructLayout::ext_desc_idx`] indicating no known extension additions.
pub const NO_EXT_DESC: u16 = u16::MAX;

/// 20-byte `#[repr(C)]` descriptor for a table-mode `#[repr(C)]` `SEQUENCE`/`SET` struct.
#[repr(C)]
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct StructLayout {
    /// [`TypeId`] of the ASN.1 `SEQUENCE` or `SET` in [`IrTables::aper_types`].
    pub type_id: TypeId,
    /// Start index into [`AperTableSchema::fields`].
    pub fields_start: u32,
    /// Number of root fields described for this struct.
    pub field_count: u16,
    /// Required `core::mem::align_of::<T>() as u16` of the Rust struct `T`.
    pub struct_align: u16,
    /// Required `core::mem::size_of::<T>() as u32` of the Rust struct `T`.
    pub struct_size: u32,
    /// Index into [`AperTableSchema::struct_exts`] for known extension additions, or [`NO_EXT_DESC`].
    pub ext_desc_idx: u16,
    /// Explicit zero padding for 20-byte size / 4-byte alignment.
    pub _pad: u16,
}

const _: () = {
    assert!(mem::size_of::<StructLayout>() == 20);
    assert!(mem::align_of::<StructLayout>() == 4);
};

/// Callback pair for table-mode [`FieldStorageKind::Custom`] fields (e.g., safe Rust `CHOICE` enums,
/// `SEQUENCE OF` containers, `OPEN TYPE` payloads, or unrolled child codecs).
#[derive(Copy, Clone)]
pub struct CustomCodecEntry {
    /// Decodes a field value directly into uninitialized memory at `dst`.
    ///
    /// # Safety
    /// - `dst` must be non-null, aligned to the concrete field type `F`, and valid for
    ///   `size_of::<F>()` writable bytes for lifetime `'a`.
    /// - On `Ok(())`, `dst` holds an initialized value of type `F`.
    /// - On `Err(_)`, `dst` must be left uninitialized with no leaked partial values.
    pub decode: for<'a> unsafe fn(
        &mut BitReader<'a>,
        &mut BumpArena<'a>,
        *mut u8,
    ) -> Result<(), CodecError>,

    /// Encodes an initialized field value located at `src`.
    ///
    /// # Safety
    /// - `src` must be non-null, aligned to the concrete field type `F`, and point to a valid
    ///   initialized value of type `F` for the duration of the call.
    pub encode: unsafe fn(
        &mut BitWriter<'_>,
        &mut OpenTypeLenPredictor,
        *const u8,
    ) -> Result<(), CodecError>,

    /// Exact `core::mem::size_of::<Field>()` in bytes (validated against `struct_size` before
    /// invoking `decode` or `encode`).
    pub field_size: u16,

    /// Exact `core::mem::align_of::<Field>()` in bytes (must be a non-zero power of two; validated
    /// before invoking `decode` or `encode`).
    pub field_align: u16,
}

impl fmt::Debug for CustomCodecEntry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CustomCodecEntry")
            .field("field_size", &self.field_size)
            .field("field_align", &self.field_align)
            .finish_non_exhaustive()
    }
}

/// Compact 4-byte `#[repr(C)]` metadata for one index-dispatched [`FieldStorageKind::Custom`]
/// field in pure `.rodata` (zero pointer relocations).
#[repr(C)]
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct CustomCodecMeta {
    /// Exact `core::mem::size_of::<Field>()` in bytes (validated against `struct_size` before
    /// invoking dispatch).
    pub field_size: u16,
    /// Exact `core::mem::align_of::<Field>()` in bytes (must be a non-zero power of two; validated
    /// before invoking dispatch).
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

/// 8-byte `#[repr(C)]` descriptor for a fused mandatory unaligned APER bit-window run (`1..=64` bits).
#[repr(C)]
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct BitWindowRunDesc {
    /// Start index into [`AperTableSchema::bit_window_slots`].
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
    /// Index into [`AperTableSchema::structs`] (or [`AperTableSchema::choices`] when [`SeqOfTableFlags::IS_CHOICE`]).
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
    /// Start index into [`AperTableSchema::fields`].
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
    /// Start index into [`AperTableSchema::ext_items`].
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

/// Compact 12-byte `#[repr(C)]` layout descriptor for a table-mode `#[repr(C, u16)]` `CHOICE`.
#[repr(C)]
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct ChoiceLayout {
    /// Start index into [`AperTableSchema::fields`] (`root_count + ext_count` variant entries).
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

/// Complete borrowed schema bundle consumed by the APER table engine.
#[derive(Copy, Clone)]
pub struct AperTableSchema<'s> {
    /// Compiled `vasn-ir` tables.
    pub ir: IrTables<'s>,
    /// Struct layout table indexed by `struct_idx` / [`FieldLayoutEntry::aux`] for `NestedSeq`.
    pub structs: &'s [StructLayout],
    /// Flat field layout table sliced by [`StructLayout::fields_start`], [`ExtItemDesc::fields_start`],
    /// [`ChoiceLayout::variants_start`], and [`IocTableLayout::variants_start`].
    pub fields: &'s [FieldLayoutEntry],
    /// Legacy custom field callback table indexed by [`FieldLayoutEntry::aux`] for `Custom`.
    pub custom_codecs: &'s [CustomCodecEntry],
    /// Compact 4-byte metadata table indexed by [`FieldLayoutEntry::aux`] when using index dispatch.
    pub custom_meta: &'s [CustomCodecMeta],
    /// Optional single-entrypoint index-dispatched decode function for `Custom` fields.
    pub custom_decode_dispatch: Option<CustomDecodeDispatchFn>,
    /// Optional single-entrypoint index-dispatched encode function for `Custom` fields.
    pub custom_encode_dispatch: Option<CustomEncodeDispatchFn>,
    /// Fused mandatory unaligned bit-window run descriptors indexed by `FieldStorageKind::BitWindowRun`.
    pub bit_window_runs: &'s [BitWindowRunDesc],
    /// Flat scalar slot table sliced by [`BitWindowRunDesc::slots_start`].
    pub bit_window_slots: &'s [BitWindowSlot],
    /// `SEQUENCE OF <TableStruct | Choice>` descriptors indexed by `FieldStorageKind::SeqOfTableStruct`.
    pub seq_of_tables: &'s [SeqOfTableDesc],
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

impl fmt::Debug for AperTableSchema<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AperTableSchema")
            .field("ir", &self.ir)
            .field("structs", &self.structs)
            .field("fields", &self.fields)
            .field("custom_codecs", &self.custom_codecs)
            .field("custom_meta", &self.custom_meta)
            .field("has_decode_dispatch", &self.custom_decode_dispatch.is_some())
            .field("has_encode_dispatch", &self.custom_encode_dispatch.is_some())
            .field("bit_window_runs", &self.bit_window_runs)
            .field("bit_window_slots", &self.bit_window_slots)
            .field("seq_of_tables", &self.seq_of_tables)
            .field("struct_exts", &self.struct_exts)
            .field("ext_items", &self.ext_items)
            .field("choices", &self.choices)
            .field("ioc_tables", &self.ioc_tables)
            .field("ioc_keys_u16", &self.ioc_keys_u16)
            .field("ioc_keys_i64", &self.ioc_keys_i64)
            .finish()
    }
}

impl<'s> AperTableSchema<'s> {
    /// Returns the [`FieldLayoutEntry`] slice for `layout`, if in bounds.
    #[inline]
    pub fn field_slice(&self, layout: &StructLayout) -> Option<&'s [FieldLayoutEntry]> {
        let start = layout.fields_start as usize;
        let end = start.checked_add(layout.field_count as usize)?;
        self.fields.get(start..end)
    }
}

// ---------------------------------------------------------------------------
// Public generic table-engine entrypoints
// ---------------------------------------------------------------------------


/// Resolves `TypeId` through any `TypeKind::Alias` chain (bounded by [`MAX_ALIAS_HOPS`]).
pub(super) fn resolve_aper_type<'s>(
    ir: &IrTables<'s>,
    mut id: TypeId,
) -> Result<&'s AperTypeDesc, CodecError> {
    for _ in 0..MAX_ALIAS_HOPS {
        let desc = ir.aper_type(id).ok_or(CodecError::InvalidLayout)?;
        if desc.type_kind() == Some(TypeKind::Alias) {
            id = TypeId::new(desc.payload_start);
        } else {
            return Ok(desc);
        }
    }
    Err(CodecError::DepthExceeded)
}

/// Validates upfront that every field offset (and `AsnOpt` `opt_value_offset` when optional) is
/// strictly non-overlapping and within `struct_size`.
#[inline]
pub(super) fn validate_field_offsets(
    fields: &[FieldLayoutEntry],
    struct_size: usize,
) -> Result<(), CodecError> {
    for field in fields {
        let field_off = field.offset as usize;
        if field_off > struct_size {
            return Err(CodecError::InvalidLayout);
        }
        if field.is_optional != 0 {
            if FieldStorageKind::try_from_u8(field.storage_kind)
                == Some(FieldStorageKind::BitWindowRun)
            {
                return Err(CodecError::InvalidLayout);
            }
            // Prevent overlap of `AsnOpt`'s `#[repr(C, u8)]` discriminant (offset 0, 1 byte) with payload.
            if field.opt_value_offset == 0 {
                return Err(CodecError::InvalidLayout);
            }
            let pres_end = field_off.checked_add(1).ok_or(CodecError::InvalidLayout)?;
            let val_off = field_off
                .checked_add(field.opt_value_offset as usize)
                .ok_or(CodecError::InvalidLayout)?;
            if pres_end > struct_size || val_off > struct_size {
                return Err(CodecError::InvalidLayout);
            }
        }
    }
    Ok(())
}

/// Validates that `[offset .. offset + size)` is within `struct_size` and aligned to `align`,
/// returning `base.add(offset)`.
///
/// # Safety
/// `base` must point to a valid memory region of at least `struct_size` bytes.
#[inline]
pub(super) unsafe fn checked_mut_ptr(
    base: *mut u8,
    struct_size: usize,
    offset: usize,
    size: usize,
    align: usize,
) -> Result<*mut u8, CodecError> {
    let end = offset.checked_add(size).ok_or(CodecError::InvalidLayout)?;
    if end > struct_size {
        return Err(CodecError::InvalidLayout);
    }
    // SAFETY: Caller guarantees `base` spans `struct_size` bytes and we verified `offset <= end <= struct_size`.
    let ptr = unsafe { base.add(offset) };
    if align > 1 && ((ptr as usize) & (align - 1)) != 0 {
        return Err(CodecError::InvalidLayout);
    }
    Ok(ptr)
}

/// Validates that `[offset .. offset + size)` is within `struct_size` and aligned to `align`,
/// returning `base.add(offset)`.
///
/// # Safety
/// `base` must point to a valid readable memory region of at least `struct_size` bytes.
#[inline]
pub(super) unsafe fn checked_const_ptr(
    base: *const u8,
    struct_size: usize,
    offset: usize,
    size: usize,
    align: usize,
) -> Result<*const u8, CodecError> {
    let end = offset.checked_add(size).ok_or(CodecError::InvalidLayout)?;
    if end > struct_size {
        return Err(CodecError::InvalidLayout);
    }
    // SAFETY: Caller guarantees `base` spans `struct_size` bytes and we verified `offset <= end <= struct_size`.
    let ptr = unsafe { base.add(offset) };
    if align > 1 && ((ptr as usize) & (align - 1)) != 0 {
        return Err(CodecError::InvalidLayout);
    }
    Ok(ptr)
}

/// Decodes an APER integer described by `desc` into an `i128`.
pub(super) fn decode_ir_int(
    reader: &mut BitReader<'_>,
    ir: &IrTables<'_>,
    desc: &AperTypeDesc,
) -> Result<i128, CodecError> {
    let regime = desc.regime().ok_or(CodecError::InvalidConstraint)?;
    let extensible = desc.is_extensible();

    match regime {
        AperRegime::ZeroBits => {
            if extensible && reader.read_bit()? {
                decode_unconstrained_int_i128(reader)
            } else if desc.payload_start != NO_PAYLOAD {
                let wr = ir
                    .wide_range(WideRangeId::new(desc.payload_start))
                    .ok_or(CodecError::InvalidLayout)?;
                Ok(wr.lb)
            } else {
                Ok(desc.lb_or_aux as i128)
            }
        }
        AperRegime::ConstrainedBitField
        | AperRegime::OneOctetAligned
        | AperRegime::TwoOctetAligned
        | AperRegime::IndefiniteAligned => {
            if desc.payload_start != NO_PAYLOAD {
                let wr = ir
                    .wide_range(WideRangeId::new(desc.payload_start))
                    .ok_or(CodecError::InvalidLayout)?;
                if extensible {
                    decode_wide_extensible_int(reader, wr.lb, wr.ub)
                } else {
                    decode_wide_constrained_int(reader, wr.lb, wr.ub)
                }
            } else {
                let lb = desc.lb_or_aux;
                let range = desc.range_or_ub as u64;
                let val = if extensible {
                    decode_extensible_int(reader, lb, range)?
                } else {
                    decode_constrained_int(reader, lb, range)?
                };
                Ok(val as i128)
            }
        }
        AperRegime::SemiConstrained => {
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
        AperRegime::Unconstrained => {
            if extensible {
                let _ = reader.read_bit()?;
            }
            decode_unconstrained_int_i128(reader)
        }
        AperRegime::NormallySmall => {
            Ok(crate::primitives::decode_normally_small_nonneg_int(reader)? as i128)
        }
        _ => Err(CodecError::InvalidConstraint),
    }
}

/// Encodes an `i128` as an APER integer described by `desc`.
pub(super) fn encode_ir_int(
    writer: &mut BitWriter<'_>,
    ir: &IrTables<'_>,
    desc: &AperTypeDesc,
    val: i128,
) -> Result<(), CodecError> {
    let regime = desc.regime().ok_or(CodecError::InvalidConstraint)?;
    let extensible = desc.is_extensible();

    match regime {
        AperRegime::ZeroBits => {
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
        AperRegime::ConstrainedBitField
        | AperRegime::OneOctetAligned
        | AperRegime::TwoOctetAligned
        | AperRegime::IndefiniteAligned => {
            if desc.payload_start != NO_PAYLOAD {
                let wr = ir
                    .wide_range(WideRangeId::new(desc.payload_start))
                    .ok_or(CodecError::InvalidLayout)?;
                if extensible {
                    encode_wide_extensible_int(writer, val, wr.lb, wr.ub)
                } else {
                    encode_wide_constrained_int(writer, val, wr.lb, wr.ub)
                }
            } else {
                let lb = desc.lb_or_aux;
                let range = desc.range_or_ub as u64;
                if extensible {
                    if let Ok(v64) = i64::try_from(val) {
                        encode_extensible_int(writer, v64, lb, range)
                    } else {
                        writer.write_bit(true)?;
                        encode_unconstrained_int_i128(writer, val)
                    }
                } else {
                    let v64 = i64::try_from(val).map_err(|_| CodecError::InvalidConstraint)?;
                    encode_constrained_int(writer, v64, lb, range)
                }
            }
        }
        AperRegime::SemiConstrained => {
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
                    encode_semi_constrained_int_i128(writer, val, lb)
                } else {
                    writer.write_bit(true)?;
                    encode_unconstrained_int_i128(writer, val)
                }
            } else {
                encode_semi_constrained_int_i128(writer, val, lb)
            }
        }
        AperRegime::Unconstrained => {
            if extensible {
                writer.write_bit(false)?;
            }
            encode_unconstrained_int_i128(writer, val)
        }
        AperRegime::NormallySmall => {
            let v64 = u64::try_from(val).map_err(|_| CodecError::InvalidConstraint)?;
            crate::primitives::encode_normally_small_nonneg_int(writer, v64)
        }
        _ => Err(CodecError::InvalidConstraint),
    }
}

/// Extracts `(lb, ub, extensible)` size bounds from an `AperTypeDesc`.
#[inline]
pub(super) fn size_bounds(desc: &AperTypeDesc) -> Result<(u32, Option<u32>, bool), CodecError> {
    let has_size = TypeFlags::has(desc.flags, TypeFlags::HAS_SIZE_CONSTRAINT);
    let extensible = desc.is_extensible();
    if !has_size {
        return Ok((0, None, extensible));
    }
    let lb = u32::try_from(desc.lb_or_aux).map_err(|_| CodecError::InvalidConstraint)?;
    let ub = if desc.range_or_ub == u32::MAX {
        None
    } else {
        Some(desc.range_or_ub)
    };
    Ok((lb, ub, extensible))
}

