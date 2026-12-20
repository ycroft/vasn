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
use vasn_simd::{
    AsnOpt, BitReader, BitSlice, BitWriter, BumpArena, CodecError, MAX_NESTING_DEPTH,
    OpenTypeLenPredictor,
};

use crate::primitives::{
    EnumIndex, KnownMultiplierKind, decode_bit_string_fixed_u64, decode_bit_string_fixed_u128,
    decode_bit_string_slice, decode_bool, decode_constrained_int, decode_custom_alphabet_string,
    decode_enumerated, decode_known_multiplier_string, decode_normally_small_nonneg_int,
    decode_octet_string_slice, decode_open_type_slice, decode_semi_constrained_int_i128,
    decode_unconstrained_int_i128, decode_utf8_string, decode_wide_constrained_int,
    encode_bit_string_fixed_u64, encode_bit_string_fixed_u128, encode_bit_string_slice,
    encode_bool, encode_constrained_int, encode_custom_alphabet_string, encode_enumerated,
    encode_extensible_int, encode_known_multiplier_string, encode_normally_small_nonneg_int,
    encode_octet_string_slice, encode_open_type_raw, encode_semi_constrained_int_i128,
    encode_unconstrained_int_i128, encode_utf8_string, encode_wide_constrained_int,
    skip_unknown_extensions,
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
    /// Field is `OPTIONAL`, wrapped in [`AsnOpt<F>`], occupying 1 bit in the root preamble bitmap.
    pub const OPTIONAL: u8 = 1 << 0;
    /// Field has a `DEFAULT`, wrapped in [`AsnOpt<F>`], occupying 1 bit in the root preamble bitmap.
    pub const HAS_DEFAULT: u8 = 1 << 1;
    /// Field is an extension addition after `...`.
    pub const EXT_ADDITION: u8 = 1 << 2;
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

    /// Returns `true` if this field has a root preamble bitmap bit and is stored inside `AsnOpt<F>`.
    #[inline]
    pub const fn has_preamble_bit(&self) -> bool {
        (self.flags & (FieldLayoutFlags::OPTIONAL | FieldLayoutFlags::HAS_DEFAULT)) != 0
    }

    /// Decodes [`Self::storage_kind`] into [`FieldStorageKind`].
    #[inline]
    pub const fn kind(&self) -> Option<FieldStorageKind> {
        FieldStorageKind::try_from_u8(self.storage_kind)
    }
}

/// Bitflag constants for [`StructLayout::flags`].
pub struct StructLayoutFlags;

impl StructLayoutFlags {
    /// Non-extensible `SEQUENCE`.
    pub const NONE: u8 = 0;
    /// Extensible `SEQUENCE` (`...`, X.691 §19.1) — has a leading 1-bit extension marker.
    pub const EXTENSIBLE: u8 = 1 << 0;
}

/// Compact 16-byte `#[repr(C)]` struct layout descriptor for a Tier 0 cold UPER `SEQUENCE`.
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
    assert!(mem::size_of::<StructLayout>() == 16);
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

/// Complete static schema binding [`IrTables`] to Tier 0 `#[repr(C)]` UPER struct layouts.
#[derive(Copy, Clone)]
pub struct UperTableSchema<'s> {
    /// Compiled `vasn-ir` tables (`uper_types`, `wide_ranges`, `alphabets`, etc.).
    pub ir: IrTables<'s>,
    /// Tier 0 `#[repr(C)]` `SEQUENCE` layout descriptors.
    pub structs: &'s [StructLayout],
    /// Flat field layout descriptors referenced by [`StructLayout::fields_start`].
    pub fields: &'s [FieldLayoutEntry],
    /// Legacy custom codec callbacks for non-`SEQUENCE` fields (`CHOICE`, `SEQUENCE OF`, etc.).
    pub custom_codecs: &'s [CustomCodecEntry],
    /// Compact 4-byte metadata table indexed by [`FieldLayoutEntry::aux_idx`] when using index dispatch.
    pub custom_meta: &'s [CustomCodecMeta],
    /// Optional single-entrypoint index-dispatched decode function for `Custom` fields.
    pub custom_decode_dispatch: Option<CustomDecodeDispatchFn>,
    /// Optional single-entrypoint index-dispatched encode function for `Custom` fields.
    pub custom_encode_dispatch: Option<CustomEncodeDispatchFn>,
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

/// Computes `(size, align)` of the inner Rust field storage for `field`.
fn field_inner_size_align(
    field: &FieldLayoutEntry,
    schema: &UperTableSchema<'_>,
    use_custom_meta: bool,
) -> Result<(usize, usize), CodecError> {
    let kind = field.kind().ok_or(CodecError::InvalidLayout)?;
    let (size, align) = match kind {
        FieldStorageKind::Bool => (mem::size_of::<bool>(), mem::align_of::<bool>()),
        FieldStorageKind::U8 => (mem::size_of::<u8>(), mem::align_of::<u8>()),
        FieldStorageKind::U16 => (mem::size_of::<u16>(), mem::align_of::<u16>()),
        FieldStorageKind::U32 => (mem::size_of::<u32>(), mem::align_of::<u32>()),
        FieldStorageKind::U64 => (mem::size_of::<u64>(), mem::align_of::<u64>()),
        FieldStorageKind::I8 => (mem::size_of::<i8>(), mem::align_of::<i8>()),
        FieldStorageKind::I16 => (mem::size_of::<i16>(), mem::align_of::<i16>()),
        FieldStorageKind::I32 => (mem::size_of::<i32>(), mem::align_of::<i32>()),
        FieldStorageKind::I64 => (mem::size_of::<i64>(), mem::align_of::<i64>()),
        FieldStorageKind::I128 => (mem::size_of::<i128>(), mem::align_of::<i128>()),
        FieldStorageKind::U128 => (mem::size_of::<u128>(), mem::align_of::<u128>()),
        FieldStorageKind::InlineBytes => (field.aux_idx as usize, 1),
        FieldStorageKind::ByteSlice | FieldStorageKind::OpenTypeSlice => {
            (mem::size_of::<&[u8]>(), mem::align_of::<&[u8]>())
        }
        FieldStorageKind::BitSlice => (
            mem::size_of::<BitSlice<'_>>(),
            mem::align_of::<BitSlice<'_>>(),
        ),
        FieldStorageKind::StrSlice => (mem::size_of::<&str>(), mem::align_of::<&str>()),
        FieldStorageKind::Null => (0, 1),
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

    let base_off = field.byte_offset as usize;
    let val_off = if field.has_preamble_bit() {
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
                decode_field_raw(reader, arena, schema, field, base.add(val_off), depth)?;
                base.add(present_off).write(1u8);
            }
        } else {
            // SAFETY: `validate_field_offsets` proved `val_off` is aligned to `inner_align`
            // and `[val_off .. val_off + inner_size]` lies strictly within `struct_size`.
            unsafe {
                decode_field_raw(reader, arena, schema, field, base.add(val_off), depth)?;
            }
        }
    }

    if opt_idx != preamble_bits {
        return Err(CodecError::InvalidLayout);
    }

    // X.691 §19.7–§19.9: Skip any unknown extension additions when ext_bit == 1.
    if has_extensions {
        skip_unknown_extensions(reader)?;
    }

    Ok(())
}

/// Decodes a single validated field into `dst`.
///
/// # Safety
/// `dst` must point to writable, properly aligned memory for `field.storage_kind` within the
/// enclosing struct.
unsafe fn decode_field_raw<'a>(
    reader: &mut BitReader<'a>,
    arena: &mut BumpArena<'a>,
    schema: &UperTableSchema<'_>,
    field: &FieldLayoutEntry,
    dst: *mut u8,
    depth: usize,
) -> Result<(), CodecError> {
    let kind = field.kind().ok_or(CodecError::InvalidLayout)?;

    // Fast dispatch for structural / open-type / custom field kinds that do not require an IR leaf desc.
    match kind {
        FieldStorageKind::Null => return Ok(()),
        FieldStorageKind::OpenTypeSlice => {
            let raw = decode_open_type_slice(reader, arena)?;
            // SAFETY: `dst` is validated for `&'a [u8]`.
            unsafe { dst.cast::<&'a [u8]>().write(raw) };
            return Ok(());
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

    // X.691 §19.1: Root-only Tier 0 struct writes `ext_bit = 0` when extensible.
    if layout.is_extensible() {
        writer.write_bit(false)?;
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
            encode_field_raw(writer, predictor, schema, field, base.add(val_off), depth)?;
        }
    }

    Ok(())
}

/// Encodes a single validated field from `src`.
///
/// # Safety
/// `src` must point to an initialized, properly aligned value of `field.storage_kind`.
unsafe fn encode_field_raw(
    writer: &mut BitWriter<'_>,
    predictor: &mut OpenTypeLenPredictor,
    schema: &UperTableSchema<'_>,
    field: &FieldLayoutEntry,
    src: *const u8,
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
