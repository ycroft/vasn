//! Tier 0 `#[repr(C)]` `offset_of!` shared APER table-driven codec engine (`AGENTS.md §3.2, §4.1`).
//!
//! Decodes and encodes cold / rare `#[repr(C)]` ASN.1 `SEQUENCE` and `SET` structs directly from
//! compact static layout descriptors (`StructLayout`, `FieldLayoutEntry`) paired with `vasn-ir`
//! `IrTables`, keeping cold paths out of L1 instruction cache with zero dynamic heap allocation.

use core::fmt;
use core::mem::{self, MaybeUninit};
use core::ptr;
use core::slice;

use vasn_ir::{
    AlphabetId, AperRegime, AperTypeDesc, IrTables, NO_PAYLOAD, PREAMBLE_BITS_OVERFLOW, TypeFlags,
    TypeId, TypeKind, WideRangeId,
};
use vasn_simd::{
    BitReader, BitSlice, BitWriter, BumpArena, CodecError, MAX_NESTING_DEPTH, OpenTypeLenPredictor,
};

use crate::primitives::{
    EnumIndex, decode_bit_string_fixed_u64, decode_bit_string_fixed_u128, decode_bit_string_slice,
    decode_bool, decode_constrained_int, decode_enumerated, decode_extensible_int,
    decode_known_multiplier_string, decode_octet_string_slice, decode_open_type_slice,
    decode_semi_constrained_int_i128, decode_unconstrained_int_i128, decode_utf8_string,
    decode_wide_constrained_int, decode_wide_extensible_int, encode_bit_string_fixed_u64,
    encode_bit_string_fixed_u128, encode_bit_string_slice, encode_bool, encode_constrained_int,
    encode_enumerated, encode_extensible_int, encode_known_multiplier_string,
    encode_octet_string_slice, encode_open_type_raw, encode_semi_constrained_int_i128,
    encode_unconstrained_int_i128, encode_utf8_string, encode_wide_constrained_int,
    encode_wide_extensible_int, skip_unknown_extensions,
};

/// Maximum `TypeKind::Alias` indirection hops before reporting [`CodecError::DepthExceeded`].
const MAX_ALIAS_HOPS: usize = 16;

/// Rust in-memory storage representation for a field inside a `#[repr(C)]` Tier 0 struct.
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
    /// Nested Tier 0 `#[repr(C)]` `SEQUENCE`/`SET` struct (index into `AperTableSchema::structs` in `aux`).
    NestedSeq = 20,
    /// Custom callback codec (index into `AperTableSchema::custom_meta` / `custom_codecs` in `aux`)
    /// for safe Rust `CHOICE` enums, `SEQUENCE OF` containers, typed `OPEN TYPE` fields, or Tier 1/2 children.
    Custom = 21,
    /// Open Type (`OPEN TYPE`) raw payload stored as `&'a [u8]`.
    OpenTypeSlice = 22,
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
            _ => None,
        }
    }

    /// Returns the raw `u8` discriminant.
    #[inline]
    pub const fn as_u8(self) -> u8 {
        self as u8
    }
}

/// 16-byte `#[repr(C)]` layout descriptor for one field inside a Tier 0 `SEQUENCE`/`SET` struct.
#[repr(C)]
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct FieldLayoutEntry {
    /// Byte offset of this field inside the enclosing `#[repr(C)]` struct (`core::mem::offset_of!`).
    pub offset: u32,
    /// Target APER type descriptor [`TypeId`] in [`IrTables::aper_types`].
    pub type_id: TypeId,
    /// Discriminant of [`FieldStorageKind`].
    pub storage_kind: u8,
    /// `0` = mandatory field stored directly at `offset`; `1` = optional `AsnOpt<V>` stored at `offset`.
    pub is_optional: u8,
    /// `AsnOpt::<V>::VALUE_OFFSET as u16` when `is_optional != 0` (ensuring exact alignment for any `V`);
    /// `0` when mandatory.
    pub opt_value_offset: u16,
    /// Storage-specific auxiliary value: byte length for `FixedBytes`, optional explicit bit width
    /// for `FixedBits*`, struct index for `NestedSeq`, or callback index for `Custom`.
    pub aux: u32,
}

const _: () = {
    assert!(mem::size_of::<FieldLayoutEntry>() == 16);
    assert!(mem::align_of::<FieldLayoutEntry>() == 4);
};

/// 16-byte `#[repr(C)]` descriptor for a Tier 0 `#[repr(C)]` `SEQUENCE`/`SET` struct.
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
}

const _: () = {
    assert!(mem::size_of::<StructLayout>() == 16);
    assert!(mem::align_of::<StructLayout>() == 4);
};

/// Callback pair for Tier 0 [`FieldStorageKind::Custom`] fields (e.g., safe Rust `CHOICE` enums,
/// `SEQUENCE OF` containers, `OPEN TYPE` payloads, or Tier 1/2 child codecs).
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

/// Complete borrowed schema bundle consumed by the Tier 0 APER table engine.
#[derive(Copy, Clone)]
pub struct AperTableSchema<'s> {
    /// Compiled `vasn-ir` tables.
    pub ir: IrTables<'s>,
    /// Struct layout table indexed by `struct_idx` / [`FieldLayoutEntry::aux`] for `NestedSeq`.
    pub structs: &'s [StructLayout],
    /// Flat field layout table sliced by [`StructLayout::fields_start`] and `field_count`.
    pub fields: &'s [FieldLayoutEntry],
    /// Legacy custom field callback table indexed by [`FieldLayoutEntry::aux`] for `Custom`.
    pub custom_codecs: &'s [CustomCodecEntry],
    /// Compact 4-byte metadata table indexed by [`FieldLayoutEntry::aux`] when using index dispatch.
    pub custom_meta: &'s [CustomCodecMeta],
    /// Optional single-entrypoint index-dispatched decode function for `Custom` fields.
    pub custom_decode_dispatch: Option<CustomDecodeDispatchFn>,
    /// Optional single-entrypoint index-dispatched encode function for `Custom` fields.
    pub custom_encode_dispatch: Option<CustomEncodeDispatchFn>,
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
// Public generic Tier 0 entrypoints
// ---------------------------------------------------------------------------

/// Decodes a Tier 0 `#[repr(C)]` `SEQUENCE`/`SET` struct `T` described by
/// `schema.structs[struct_idx]`.
///
/// Validates `size_of::<T>() == layout.struct_size`, `align_of::<T>() == layout.struct_align`,
/// and every field's byte bounds, alignment, and non-overlapping `AsnOpt` offset before writing.
///
/// # Safety
/// - `T` must be a `#[repr(C)]` struct whose exact memory layout (`size_of::<T>()`,
///   `align_of::<T>()`, every field's byte offset, Rust type, optionality `AsnOpt<V>` +
///   `VALUE_OFFSET`, nested struct layouts, and `CustomCodecEntry` target types) matches
///   `schema.structs[struct_idx]` and all transitively referenced entries in `schema`.
/// - Every borrowed reference stored in `T` (`&'a [u8]`, `&'a str`, `BitSlice<'a>`, or any
///   borrowed reference written by a `CustomCodecEntry` / `NestedSeq`) must be covariant with or
///   strictly bounded by lifetime `'a` (never `'static` or any lifetime outliving `'a`).
/// - Every non-padding field of `T` must be covered by `schema.structs[struct_idx]` so `T` is
///   fully initialized on `Ok(_)`, and `T` must not rely on dropping partially initialized fields
///   if decoding returns `Err(_)`.
/// - These invariants are upheld automatically for `vasn-compiler`-generated Tier 0 structs and
///   static `AperTableSchema` tables.
pub unsafe fn decode_struct<'a, T>(
    reader: &mut BitReader<'a>,
    arena: &mut BumpArena<'a>,
    schema: &AperTableSchema<'_>,
    struct_idx: u32,
) -> Result<T, CodecError> {
    let layout = schema
        .structs
        .get(struct_idx as usize)
        .ok_or(CodecError::InvalidLayout)?;
    if mem::size_of::<T>() != layout.struct_size as usize
        || mem::align_of::<T>() != layout.struct_align as usize
    {
        return Err(CodecError::InvalidLayout);
    }

    let mut out = MaybeUninit::<T>::zeroed();
    let dst = out.as_mut_ptr().cast::<u8>();
    // SAFETY: `out` is a stack allocation of `size_of::<T>() == layout.struct_size` bytes aligned
    // to `align_of::<T>() == layout.struct_align`. Caller guarantees `schema.structs[struct_idx]`
    // accurately describes `T`'s layout, field types, and `'a` lifetimes so `out` is validly
    // initialized on `Ok(())`.
    unsafe {
        decode_struct_into(reader, arena, schema, struct_idx, dst, 0)?;
        Ok(out.assume_init())
    }
}

/// Encodes a Tier 0 `#[repr(C)]` `SEQUENCE`/`SET` struct `T` described by
/// `schema.structs[struct_idx]`.
///
/// Validates `size_of::<T>() == layout.struct_size`, `align_of::<T>() == layout.struct_align`,
/// and every field's byte bounds, alignment, and non-overlapping `AsnOpt` offset before reading.
///
/// # Safety
/// - `T` must be a `#[repr(C)]` struct whose exact memory layout (`size_of::<T>()`,
///   `align_of::<T>()`, every field's byte offset, Rust type, optionality `AsnOpt<V>` +
///   `VALUE_OFFSET`, nested struct layouts, and `CustomCodecEntry` target types) matches
///   `schema.structs[struct_idx]` and all transitively referenced entries in `schema`.
/// - Satisfied automatically for `vasn-compiler`-generated Tier 0 structs and static
///   `AperTableSchema` tables.
pub unsafe fn encode_struct<T>(
    writer: &mut BitWriter<'_>,
    predictor: &mut OpenTypeLenPredictor,
    schema: &AperTableSchema<'_>,
    struct_idx: u32,
    value: &T,
) -> Result<(), CodecError> {
    let layout = schema
        .structs
        .get(struct_idx as usize)
        .ok_or(CodecError::InvalidLayout)?;
    if mem::size_of::<T>() != layout.struct_size as usize
        || mem::align_of::<T>() != layout.struct_align as usize
    {
        return Err(CodecError::InvalidLayout);
    }

    let src = (value as *const T).cast::<u8>();
    // SAFETY: `value` is a valid shared reference to an initialized `T` with verified size
    // `layout.struct_size` and alignment `layout.struct_align`, and caller guarantees `schema`
    // matches `T`'s exact `#[repr(C)]` field layout and types.
    unsafe { encode_struct_from(writer, predictor, schema, struct_idx, src, 0) }
}

// ---------------------------------------------------------------------------
// Internal raw pointer engine (strictly bounds- & alignment-checked)
// ---------------------------------------------------------------------------

/// Resolves `TypeId` through any `TypeKind::Alias` chain (bounded by [`MAX_ALIAS_HOPS`]).
fn resolve_aper_type<'s>(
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
fn validate_field_offsets(
    fields: &[FieldLayoutEntry],
    struct_size: usize,
) -> Result<(), CodecError> {
    for field in fields {
        let field_off = field.offset as usize;
        if field_off > struct_size {
            return Err(CodecError::InvalidLayout);
        }
        if field.is_optional != 0 {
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
unsafe fn checked_mut_ptr(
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
unsafe fn checked_const_ptr(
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
fn decode_ir_int(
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
fn encode_ir_int(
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
fn size_bounds(desc: &AperTypeDesc) -> Result<(u32, Option<u32>, bool), CodecError> {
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

/// Decodes a Tier 0 `#[repr(C)]` `SEQUENCE`/`SET` struct directly into `dst`.
///
/// # Safety
/// - `dst` must be non-null, aligned to `schema.structs[struct_idx].struct_align`, and point to
///   `schema.structs[struct_idx].struct_size` writable bytes valid for lifetime `'a`.
/// - `schema.structs[struct_idx]` and all transitively referenced entries must accurately match
///   the target `#[repr(C)]` struct's field offsets, types, optionality (`AsnOpt`), and `'a`
///   borrowed lifetimes.
pub unsafe fn decode_struct_into<'a>(
    reader: &mut BitReader<'a>,
    arena: &mut BumpArena<'a>,
    schema: &AperTableSchema<'_>,
    struct_idx: u32,
    dst: *mut u8,
    depth: usize,
) -> Result<(), CodecError> {
    if depth >= MAX_NESTING_DEPTH as usize {
        return Err(CodecError::DepthExceeded);
    }
    let layout = schema
        .structs
        .get(struct_idx as usize)
        .ok_or(CodecError::InvalidLayout)?;
    let struct_size = layout.struct_size as usize;
    let struct_align = layout.struct_align as usize;
    if struct_align == 0
        || !struct_align.is_power_of_two()
        || ((dst as usize) & (struct_align - 1)) != 0
    {
        return Err(CodecError::InvalidLayout);
    }

    let type_desc = resolve_aper_type(&schema.ir, layout.type_id)?;
    let kind = type_desc.type_kind().ok_or(CodecError::InvalidLayout)?;
    if !matches!(kind, TypeKind::Sequence | TypeKind::Set) {
        return Err(CodecError::InvalidLayout);
    }
    let fields = schema.field_slice(layout).ok_or(CodecError::InvalidLayout)?;
    validate_field_offsets(fields, struct_size)?;

    let opt_count = fields.iter().filter(|f| f.is_optional != 0).count();
    if type_desc.preamble_bits != PREAMBLE_BITS_OVERFLOW
        && opt_count != type_desc.preamble_bits as usize
    {
        return Err(CodecError::InvalidLayout);
    }

    // X.691 §19.1: Extension marker bit (1 unaligned bit).
    let has_extensions = if type_desc.is_extensible() {
        decode_bool(reader)?
    } else {
        false
    };

    // X.691 §19.2: Root OPTIONAL / DEFAULT presence bitmap (unaligned).
    let mut preamble_u64 = 0u64;
    let mut preamble_bytes: &[u8] = &[];
    let mut preamble_stack = [0u8; 64];
    if opt_count > 0 && opt_count <= 64 {
        preamble_u64 = reader.read_bits(opt_count as u32)?;
    } else if opt_count > 64 {
        let byte_len = opt_count.div_ceil(8);
        let target: &mut [u8] = if byte_len <= preamble_stack.len() {
            &mut preamble_stack[..byte_len]
        } else {
            arena.alloc_bytes(byte_len, 1)?
        };
        let full = opt_count >> 3;
        let rem = (opt_count & 7) as u32;
        if full > 0 {
            reader.read_unaligned_bytes(&mut target[..full])?;
        }
        if rem > 0 {
            target[full] = (reader.read_bits(rem)? as u8) << (8 - rem);
        }
        preamble_bytes = &target[..byte_len];
    }

    let mut opt_idx = 0usize;
    for field in fields {
        let field_off = field.offset as usize;
        let is_opt = field.is_optional != 0;
        let val_off = if is_opt {
            let present = if opt_count <= 64 {
                ((preamble_u64 >> (opt_count - 1 - opt_idx)) & 1) != 0
            } else {
                let b = preamble_bytes[opt_idx >> 3];
                ((b >> (7 - (opt_idx & 7))) & 1) != 0
            };
            opt_idx += 1;

            // Validate `AsnOpt`'s `#[repr(C, u8)]` discriminant byte at `field_off` (PRESENT_OFFSET == 0).
            // SAFETY: `dst` spans `struct_size` bytes as required by our function contract.
            let pres_ptr = unsafe { checked_mut_ptr(dst, struct_size, field_off, 1, 1)? };
            if !present {
                // SAFETY: `pres_ptr` is within `dst..dst + struct_size`; writing discriminant `0u8`
                // initializes `AsnOpt::None`.
                unsafe {
                    pres_ptr.write(0u8);
                }
                continue;
            }
            if field.opt_value_offset == 0 {
                return Err(CodecError::InvalidLayout);
            }
            field_off
                .checked_add(field.opt_value_offset as usize)
                .ok_or(CodecError::InvalidLayout)?
        } else {
            field_off
        };

        let skind = FieldStorageKind::try_from_u8(field.storage_kind)
            .ok_or(CodecError::InvalidLayout)?;

        // SAFETY: `dst` spans `struct_size` writable bytes valid for `'a`; `decode_field_value`
        // validates `[val_off .. val_off + size]` and pointer alignment before every write.
        unsafe {
            decode_field_value(
                reader,
                arena,
                schema,
                field,
                skind,
                dst,
                struct_size,
                val_off,
                depth,
            )?;
        }

        if is_opt {
            // SAFETY: `field_off < struct_size` was verified above; value payload is now initialized,
            // so setting discriminant `1u8` completes `AsnOpt::Some(v)`.
            unsafe {
                dst.add(field_off).write(1u8);
            }
        }
    }

    // X.691 §19.7–§19.9: Skip unknown trailing extension additions if extension bit == 1.
    if has_extensions {
        skip_unknown_extensions(reader)?;
    }
    Ok(())
}

/// Decodes a single field value into `dst + val_off`.
///
/// # Safety
/// `dst` must point to `struct_size` writable bytes valid for lifetime `'a`.
#[allow(clippy::too_many_arguments)]
unsafe fn decode_field_value<'a>(
    reader: &mut BitReader<'a>,
    arena: &mut BumpArena<'a>,
    schema: &AperTableSchema<'_>,
    field: &FieldLayoutEntry,
    skind: FieldStorageKind,
    dst: *mut u8,
    struct_size: usize,
    val_off: usize,
    depth: usize,
) -> Result<(), CodecError> {
    macro_rules! write_val {
        ($ty:ty, $val:expr) => {{
            let val: $ty = $val;
            // SAFETY: Caller guarantees `dst` spans `struct_size` bytes; `checked_mut_ptr` proves
            // bounds and alignment for `$ty`.
            let p = unsafe {
                checked_mut_ptr(dst, struct_size, val_off, mem::size_of::<$ty>(), mem::align_of::<$ty>())?
            };
            // SAFETY: `p` is non-null, aligned to `align_of::<$ty>()`, and valid for `size_of::<$ty>()` writable bytes.
            unsafe {
                p.cast::<$ty>().write(val);
            }
        }};
    }

    // Fast dispatch for structural / open-type / custom kinds that do not require an IR leaf desc.
    match skind {
        FieldStorageKind::OpenTypeSlice => {
            let s = decode_open_type_slice(reader, arena)?;
            write_val!(&'a [u8], s);
            return Ok(());
        }
        FieldStorageKind::NestedSeq => {
            let nested = schema
                .structs
                .get(field.aux as usize)
                .ok_or(CodecError::InvalidLayout)?;
            let nested_size = nested.struct_size as usize;
            let nested_align = nested.struct_align as usize;
            if nested_align == 0 || !nested_align.is_power_of_two() {
                return Err(CodecError::InvalidLayout);
            }
            // SAFETY: Caller guarantees `dst` spans `struct_size` bytes; `checked_mut_ptr` proves
            // `p` is aligned to `nested_align` and has `nested_size` writable bytes.
            let p = unsafe {
                checked_mut_ptr(dst, struct_size, val_off, nested_size, nested_align)?
            };
            // SAFETY: `p` satisfies all alignment and bounds preconditions for `decode_struct_into`.
            unsafe {
                decode_struct_into(reader, arena, schema, field.aux, p, depth + 1)?;
            }
            return Ok(());
        }
        FieldStorageKind::Custom => {
            if let Some(dispatch_fn) = schema.custom_decode_dispatch {
                let idx = u16::try_from(field.aux).map_err(|_| CodecError::InvalidLayout)?;
                let meta = schema
                    .custom_meta
                    .get(idx as usize)
                    .ok_or(CodecError::InvalidLayout)?;
                let field_size = meta.field_size as usize;
                let field_align = meta.field_align as usize;
                if field_align == 0 || !field_align.is_power_of_two() {
                    return Err(CodecError::InvalidLayout);
                }
                // SAFETY: Caller guarantees `dst` spans `struct_size` bytes; `checked_mut_ptr`
                // proves `[val_off .. val_off + field_size]` is in bounds and aligned to `field_align`.
                let p =
                    unsafe { checked_mut_ptr(dst, struct_size, val_off, field_size, field_align)? };
                // SAFETY: Caller of `decode_struct` / `decode_struct_into` guarantees
                // `dispatch_fn(idx, ...)` and `(meta.field_size, meta.field_align)` match the
                // concrete field type at `val_off` inside the target struct.
                unsafe {
                    dispatch_fn(idx, reader, arena, p)?;
                }
                return Ok(());
            }
            let entry = schema
                .custom_codecs
                .get(field.aux as usize)
                .ok_or(CodecError::InvalidLayout)?;
            let field_size = entry.field_size as usize;
            let field_align = entry.field_align as usize;
            if field_align == 0 || !field_align.is_power_of_two() {
                return Err(CodecError::InvalidLayout);
            }
            // SAFETY: Caller guarantees `dst` spans `struct_size` bytes; `checked_mut_ptr` proves
            // `[val_off .. val_off + field_size]` is in bounds and aligned to `field_align`.
            let p = unsafe { checked_mut_ptr(dst, struct_size, val_off, field_size, field_align)? };
            // SAFETY: Caller of `decode_struct` / `decode_struct_into` guarantees `entry.decode`
            // and `(entry.field_size, entry.field_align)` match the concrete field type at
            // `val_off` inside the target struct.
            unsafe {
                (entry.decode)(reader, arena, p)?;
            }
            return Ok(());
        }
        _ => {}
    }

    let desc = resolve_aper_type(&schema.ir, field.type_id)?;

    match skind {
        FieldStorageKind::Bool => {
            let v = decode_bool(reader)?;
            write_val!(bool, v);
        }
        FieldStorageKind::IntU8 => {
            let v = u8::try_from(decode_ir_int(reader, &schema.ir, desc)?)
                .map_err(|_| CodecError::InvalidConstraint)?;
            write_val!(u8, v);
        }
        FieldStorageKind::IntU16 => {
            let v = u16::try_from(decode_ir_int(reader, &schema.ir, desc)?)
                .map_err(|_| CodecError::InvalidConstraint)?;
            write_val!(u16, v);
        }
        FieldStorageKind::IntU32 => {
            let v = u32::try_from(decode_ir_int(reader, &schema.ir, desc)?)
                .map_err(|_| CodecError::InvalidConstraint)?;
            write_val!(u32, v);
        }
        FieldStorageKind::IntU64 => {
            let v = u64::try_from(decode_ir_int(reader, &schema.ir, desc)?)
                .map_err(|_| CodecError::InvalidConstraint)?;
            write_val!(u64, v);
        }
        FieldStorageKind::IntI8 => {
            let v = i8::try_from(decode_ir_int(reader, &schema.ir, desc)?)
                .map_err(|_| CodecError::InvalidConstraint)?;
            write_val!(i8, v);
        }
        FieldStorageKind::IntI16 => {
            let v = i16::try_from(decode_ir_int(reader, &schema.ir, desc)?)
                .map_err(|_| CodecError::InvalidConstraint)?;
            write_val!(i16, v);
        }
        FieldStorageKind::IntI32 => {
            let v = i32::try_from(decode_ir_int(reader, &schema.ir, desc)?)
                .map_err(|_| CodecError::InvalidConstraint)?;
            write_val!(i32, v);
        }
        FieldStorageKind::IntI64 => {
            let v = i64::try_from(decode_ir_int(reader, &schema.ir, desc)?)
                .map_err(|_| CodecError::InvalidConstraint)?;
            write_val!(i64, v);
        }
        FieldStorageKind::IntI128 => {
            let v = decode_ir_int(reader, &schema.ir, desc)?;
            write_val!(i128, v);
        }
        FieldStorageKind::EnumU32 => {
            let root_count = desc.payload_count as u32;
            let idx = match decode_enumerated(reader, root_count, desc.is_extensible())? {
                EnumIndex::Root(i) => i,
                EnumIndex::Extension(e) => root_count
                    .checked_add(e)
                    .ok_or(CodecError::InvalidEnumIndex)?,
            };
            write_val!(u32, idx);
        }
        FieldStorageKind::FixedBitsU8
        | FieldStorageKind::FixedBitsU16
        | FieldStorageKind::FixedBitsU32
        | FieldStorageKind::FixedBitsU64
        | FieldStorageKind::FixedBitsU128 => {
            if desc.is_extensible() && reader.read_bit()? {
                return Err(CodecError::CapacityExceeded);
            }
            let bit_len = if field.aux != 0 {
                field.aux
            } else {
                u32::try_from(desc.lb_or_aux).map_err(|_| CodecError::InvalidConstraint)?
            };
            match skind {
                FieldStorageKind::FixedBitsU8 => {
                    if bit_len > 8 {
                        return Err(CodecError::InvalidConstraint);
                    }
                    let v = decode_bit_string_fixed_u64(reader, bit_len)? as u8;
                    write_val!(u8, v);
                }
                FieldStorageKind::FixedBitsU16 => {
                    if bit_len > 16 {
                        return Err(CodecError::InvalidConstraint);
                    }
                    let v = decode_bit_string_fixed_u64(reader, bit_len)? as u16;
                    write_val!(u16, v);
                }
                FieldStorageKind::FixedBitsU32 => {
                    if bit_len > 32 {
                        return Err(CodecError::InvalidConstraint);
                    }
                    let v = decode_bit_string_fixed_u64(reader, bit_len)? as u32;
                    write_val!(u32, v);
                }
                FieldStorageKind::FixedBitsU64 => {
                    if bit_len > 64 {
                        return Err(CodecError::InvalidConstraint);
                    }
                    let v = decode_bit_string_fixed_u64(reader, bit_len)?;
                    write_val!(u64, v);
                }
                FieldStorageKind::FixedBitsU128 => {
                    if bit_len > 128 {
                        return Err(CodecError::InvalidConstraint);
                    }
                    let v = decode_bit_string_fixed_u128(reader, bit_len)?;
                    write_val!(u128, v);
                }
                _ => unreachable!(),
            }
        }
        FieldStorageKind::FixedBytes => {
            if desc.is_extensible() && reader.read_bit()? {
                return Err(CodecError::CapacityExceeded);
            }
            let n = field.aux as usize;
            // SAFETY: Caller guarantees `dst` spans `struct_size` bytes; `checked_mut_ptr` proves
            // `[val_off .. val_off + n]` is strictly in bounds.
            let p = unsafe { checked_mut_ptr(dst, struct_size, val_off, n, 1)? };
            if n > 0 {
                // SAFETY: `p` points to `n` disjoint writable bytes inside `dst`.
                let out_slice = unsafe { slice::from_raw_parts_mut(p, n) };
                if n <= 2 {
                    reader.read_unaligned_bytes(out_slice)?;
                } else {
                    reader.align_to_octet()?;
                    let s = reader.read_aligned_bytes(n)?;
                    out_slice.copy_from_slice(s);
                }
            }
        }
        FieldStorageKind::BitSlice => {
            let (lb, ub, ext) = size_bounds(desc)?;
            let bs = decode_bit_string_slice(reader, arena, lb, ub, ext)?;
            write_val!(BitSlice<'a>, bs);
        }
        FieldStorageKind::OctetSlice => {
            let (lb, ub, ext) = size_bounds(desc)?;
            let s = decode_octet_string_slice(reader, arena, lb, ub, ext)?;
            write_val!(&'a [u8], s);
        }
        FieldStorageKind::StrSlice => {
            let kind = desc.type_kind().ok_or(CodecError::InvalidConstraint)?;
            let s = if matches!(kind, TypeKind::Utf8String | TypeKind::OtherString) {
                decode_utf8_string(reader, arena)?
            } else if kind.is_known_multiplier_string() {
                let (lb, ub, ext) = size_bounds(desc)?;
                let alpha = if desc.payload_start != NO_PAYLOAD {
                    let aid = AlphabetId::new(desc.payload_start);
                    let entry = schema
                        .ir
                        .alphabet(aid)
                        .ok_or(CodecError::InvalidLayout)?;
                    let chars = schema
                        .ir
                        .alphabet_chars_slice(aid)
                        .ok_or(CodecError::InvalidLayout)?;
                    Some((entry, chars))
                } else {
                    None
                };
                decode_known_multiplier_string(reader, arena, kind, lb, ub, ext, alpha)?
            } else {
                return Err(CodecError::InvalidConstraint);
            };
            write_val!(&'a str, s);
        }
        FieldStorageKind::OpenTypeSlice
        | FieldStorageKind::NestedSeq
        | FieldStorageKind::Custom => unreachable!(),
    }

    Ok(())
}

/// Encodes a Tier 0 `#[repr(C)]` `SEQUENCE`/`SET` struct located at `src`.
///
/// # Safety
/// - `src` must be non-null, aligned to `schema.structs[struct_idx].struct_align`, and point to
///   an initialized value of size `schema.structs[struct_idx].struct_size`.
/// - `schema.structs[struct_idx]` and all transitively referenced entries must accurately match
///   the source `#[repr(C)]` struct's field offsets, types, and optionality (`AsnOpt`).
pub unsafe fn encode_struct_from(
    writer: &mut BitWriter<'_>,
    predictor: &mut OpenTypeLenPredictor,
    schema: &AperTableSchema<'_>,
    struct_idx: u32,
    src: *const u8,
    depth: usize,
) -> Result<(), CodecError> {
    if depth >= MAX_NESTING_DEPTH as usize {
        return Err(CodecError::DepthExceeded);
    }
    let layout = schema
        .structs
        .get(struct_idx as usize)
        .ok_or(CodecError::InvalidLayout)?;
    let struct_size = layout.struct_size as usize;
    let struct_align = layout.struct_align as usize;
    if struct_align == 0
        || !struct_align.is_power_of_two()
        || ((src as usize) & (struct_align - 1)) != 0
    {
        return Err(CodecError::InvalidLayout);
    }

    let type_desc = resolve_aper_type(&schema.ir, layout.type_id)?;
    let kind = type_desc.type_kind().ok_or(CodecError::InvalidLayout)?;
    if !matches!(kind, TypeKind::Sequence | TypeKind::Set) {
        return Err(CodecError::InvalidLayout);
    }
    let fields = schema.field_slice(layout).ok_or(CodecError::InvalidLayout)?;
    validate_field_offsets(fields, struct_size)?;

    let opt_count = fields.iter().filter(|f| f.is_optional != 0).count();
    if type_desc.preamble_bits != PREAMBLE_BITS_OVERFLOW
        && opt_count != type_desc.preamble_bits as usize
    {
        return Err(CodecError::InvalidLayout);
    }

    // X.691 §19.1: Extension marker bit (0 for root-only Tier 0 structs).
    if type_desc.is_extensible() {
        encode_bool(writer, false)?;
    }

    // X.691 §19.2: Root OPTIONAL / DEFAULT presence bitmap (unaligned).
    if opt_count > 0 && opt_count <= 64 {
        let mut bitmap = 0u64;
        for field in fields {
            if field.is_optional != 0 {
                // SAFETY: `src` spans `struct_size` readable bytes.
                let pres_ptr =
                    unsafe { checked_const_ptr(src, struct_size, field.offset as usize, 1, 1)? };
                // SAFETY: `pres_ptr` points to the `#[repr(C, u8)]` discriminant (`0u8`/`1u8`) of `AsnOpt<V>`.
                let present = unsafe { *pres_ptr != 0 };
                bitmap = (bitmap << 1) | (present as u64);
            }
        }
        writer.write_bits(bitmap, opt_count as u32)?;
    } else if opt_count > 64 {
        for field in fields {
            if field.is_optional != 0 {
                // SAFETY: `src` spans `struct_size` readable bytes.
                let pres_ptr =
                    unsafe { checked_const_ptr(src, struct_size, field.offset as usize, 1, 1)? };
                // SAFETY: `pres_ptr` points to the `#[repr(C, u8)]` discriminant (`0u8`/`1u8`) of `AsnOpt<V>`.
                let present = unsafe { *pres_ptr != 0 };
                writer.write_bit(present)?;
            }
        }
    }

    // Encode each present root field in canonical wire order.
    for field in fields {
        let field_off = field.offset as usize;
        let val_off = if field.is_optional != 0 {
            // SAFETY: `src` spans `struct_size` readable bytes.
            let pres_ptr = unsafe { checked_const_ptr(src, struct_size, field_off, 1, 1)? };
            // SAFETY: `pres_ptr` points to the `#[repr(C, u8)]` discriminant (`0u8`/`1u8`) of `AsnOpt<V>`.
            let present = unsafe { *pres_ptr != 0 };
            if !present {
                continue;
            }
            if field.opt_value_offset == 0 {
                return Err(CodecError::InvalidLayout);
            }
            field_off
                .checked_add(field.opt_value_offset as usize)
                .ok_or(CodecError::InvalidLayout)?
        } else {
            field_off
        };

        let skind = FieldStorageKind::try_from_u8(field.storage_kind)
            .ok_or(CodecError::InvalidLayout)?;

        // SAFETY: `src` spans `struct_size` initialized bytes; `encode_field_value` checks bounds
        // and alignment before every read.
        unsafe {
            encode_field_value(
                writer,
                predictor,
                schema,
                field,
                skind,
                src,
                struct_size,
                val_off,
                depth,
            )?;
        }
    }

    Ok(())
}

/// Encodes a single field value located at `src + val_off`.
///
/// # Safety
/// `src` must point to `struct_size` initialized readable bytes.
#[allow(clippy::too_many_arguments)]
unsafe fn encode_field_value(
    writer: &mut BitWriter<'_>,
    predictor: &mut OpenTypeLenPredictor,
    schema: &AperTableSchema<'_>,
    field: &FieldLayoutEntry,
    skind: FieldStorageKind,
    src: *const u8,
    struct_size: usize,
    val_off: usize,
    depth: usize,
) -> Result<(), CodecError> {
    macro_rules! read_val {
        ($ty:ty) => {{
            // SAFETY: Caller guarantees `src` spans `struct_size` bytes; `checked_const_ptr`
            // verifies bounds and alignment for `$ty`.
            let p = unsafe {
                checked_const_ptr(src, struct_size, val_off, mem::size_of::<$ty>(), mem::align_of::<$ty>())?
            };
            // SAFETY: `p` is aligned and points to an initialized `$ty` inside `src`.
            unsafe { ptr::read(p.cast::<$ty>()) }
        }};
    }

    // Fast dispatch for structural / open-type / custom kinds that do not require an IR leaf desc.
    match skind {
        FieldStorageKind::OpenTypeSlice => {
            let s = read_val!(&[u8]);
            encode_open_type_raw(writer, s)?;
            return Ok(());
        }
        FieldStorageKind::NestedSeq => {
            let nested = schema
                .structs
                .get(field.aux as usize)
                .ok_or(CodecError::InvalidLayout)?;
            let nested_size = nested.struct_size as usize;
            let nested_align = nested.struct_align as usize;
            if nested_align == 0 || !nested_align.is_power_of_two() {
                return Err(CodecError::InvalidLayout);
            }
            // SAFETY: Caller guarantees `src` spans `struct_size` bytes; `checked_const_ptr`
            // verifies alignment and bounds for the nested struct.
            let p = unsafe {
                checked_const_ptr(src, struct_size, val_off, nested_size, nested_align)?
            };
            // SAFETY: `p` satisfies all alignment and bounds preconditions for `encode_struct_from`.
            unsafe {
                encode_struct_from(writer, predictor, schema, field.aux, p, depth + 1)?;
            }
            return Ok(());
        }
        FieldStorageKind::Custom => {
            if let Some(dispatch_fn) = schema.custom_encode_dispatch {
                let idx = u16::try_from(field.aux).map_err(|_| CodecError::InvalidLayout)?;
                let meta = schema
                    .custom_meta
                    .get(idx as usize)
                    .ok_or(CodecError::InvalidLayout)?;
                let field_size = meta.field_size as usize;
                let field_align = meta.field_align as usize;
                if field_align == 0 || !field_align.is_power_of_two() {
                    return Err(CodecError::InvalidLayout);
                }
                // SAFETY: Caller guarantees `src` spans `struct_size` bytes; `checked_const_ptr`
                // verifies `[val_off .. val_off + field_size]` is in bounds and aligned to `field_align`.
                let p = unsafe {
                    checked_const_ptr(src, struct_size, val_off, field_size, field_align)?
                };
                // SAFETY: Caller of `encode_struct` / `encode_struct_from` guarantees
                // `dispatch_fn(idx, ...)` and `(meta.field_size, meta.field_align)` match the
                // concrete initialized field type at `val_off` inside `src`.
                unsafe {
                    dispatch_fn(idx, writer, predictor, p)?;
                }
                return Ok(());
            }
            let entry = schema
                .custom_codecs
                .get(field.aux as usize)
                .ok_or(CodecError::InvalidLayout)?;
            let field_size = entry.field_size as usize;
            let field_align = entry.field_align as usize;
            if field_align == 0 || !field_align.is_power_of_two() {
                return Err(CodecError::InvalidLayout);
            }
            // SAFETY: Caller guarantees `src` spans `struct_size` bytes; `checked_const_ptr`
            // verifies `[val_off .. val_off + field_size]` is in bounds and aligned to `field_align`.
            let p =
                unsafe { checked_const_ptr(src, struct_size, val_off, field_size, field_align)? };
            // SAFETY: Caller of `encode_struct` / `encode_struct_from` guarantees `entry.encode`
            // and `(entry.field_size, entry.field_align)` match the concrete initialized field
            // type at `val_off` inside `src`.
            unsafe {
                (entry.encode)(writer, predictor, p)?;
            }
            return Ok(());
        }
        _ => {}
    }

    let desc = resolve_aper_type(&schema.ir, field.type_id)?;

    match skind {
        FieldStorageKind::Bool => {
            let v = read_val!(bool);
            encode_bool(writer, v)?;
        }
        FieldStorageKind::IntU8 => {
            encode_ir_int(writer, &schema.ir, desc, read_val!(u8) as i128)?;
        }
        FieldStorageKind::IntU16 => {
            encode_ir_int(writer, &schema.ir, desc, read_val!(u16) as i128)?;
        }
        FieldStorageKind::IntU32 => {
            encode_ir_int(writer, &schema.ir, desc, read_val!(u32) as i128)?;
        }
        FieldStorageKind::IntU64 => {
            encode_ir_int(writer, &schema.ir, desc, read_val!(u64) as i128)?;
        }
        FieldStorageKind::IntI8 => {
            encode_ir_int(writer, &schema.ir, desc, read_val!(i8) as i128)?;
        }
        FieldStorageKind::IntI16 => {
            encode_ir_int(writer, &schema.ir, desc, read_val!(i16) as i128)?;
        }
        FieldStorageKind::IntI32 => {
            encode_ir_int(writer, &schema.ir, desc, read_val!(i32) as i128)?;
        }
        FieldStorageKind::IntI64 => {
            encode_ir_int(writer, &schema.ir, desc, read_val!(i64) as i128)?;
        }
        FieldStorageKind::IntI128 => {
            encode_ir_int(writer, &schema.ir, desc, read_val!(i128))?;
        }
        FieldStorageKind::EnumU32 => {
            let root_count = desc.payload_count as u32;
            let raw = read_val!(u32);
            let idx = if raw < root_count {
                EnumIndex::Root(raw)
            } else {
                EnumIndex::Extension(raw - root_count)
            };
            encode_enumerated(writer, idx, root_count, desc.is_extensible())?;
        }
        FieldStorageKind::FixedBitsU8
        | FieldStorageKind::FixedBitsU16
        | FieldStorageKind::FixedBitsU32
        | FieldStorageKind::FixedBitsU64
        | FieldStorageKind::FixedBitsU128 => {
            if desc.is_extensible() {
                writer.write_bit(false)?;
            }
            let bit_len = if field.aux != 0 {
                field.aux
            } else {
                u32::try_from(desc.lb_or_aux).map_err(|_| CodecError::InvalidConstraint)?
            };
            match skind {
                FieldStorageKind::FixedBitsU8 => {
                    if bit_len > 8 {
                        return Err(CodecError::InvalidConstraint);
                    }
                    encode_bit_string_fixed_u64(writer, read_val!(u8) as u64, bit_len)?;
                }
                FieldStorageKind::FixedBitsU16 => {
                    if bit_len > 16 {
                        return Err(CodecError::InvalidConstraint);
                    }
                    encode_bit_string_fixed_u64(writer, read_val!(u16) as u64, bit_len)?;
                }
                FieldStorageKind::FixedBitsU32 => {
                    if bit_len > 32 {
                        return Err(CodecError::InvalidConstraint);
                    }
                    encode_bit_string_fixed_u64(writer, read_val!(u32) as u64, bit_len)?;
                }
                FieldStorageKind::FixedBitsU64 => {
                    if bit_len > 64 {
                        return Err(CodecError::InvalidConstraint);
                    }
                    encode_bit_string_fixed_u64(writer, read_val!(u64), bit_len)?;
                }
                FieldStorageKind::FixedBitsU128 => {
                    if bit_len > 128 {
                        return Err(CodecError::InvalidConstraint);
                    }
                    encode_bit_string_fixed_u128(writer, read_val!(u128), bit_len)?;
                }
                _ => unreachable!(),
            }
        }
        FieldStorageKind::FixedBytes => {
            if desc.is_extensible() {
                writer.write_bit(false)?;
            }
            let n = field.aux as usize;
            // SAFETY: Caller guarantees `src` spans `struct_size` bytes; `checked_const_ptr`
            // verifies `[val_off .. val_off + n]` is strictly in bounds.
            let p = unsafe { checked_const_ptr(src, struct_size, val_off, n, 1)? };
            if n > 0 {
                // SAFETY: `p` points to `n` initialized readable bytes inside `src`.
                let in_slice = unsafe { slice::from_raw_parts(p, n) };
                if n <= 2 {
                    writer.write_unaligned_bytes(in_slice)?;
                } else {
                    writer.align_to_octet_zero()?;
                    writer.write_aligned_bytes(in_slice)?;
                }
            }
        }
        FieldStorageKind::BitSlice => {
            let (lb, ub, ext) = size_bounds(desc)?;
            let bs = read_val!(BitSlice<'_>);
            encode_bit_string_slice(writer, bs, lb, ub, ext)?;
        }
        FieldStorageKind::OctetSlice => {
            let (lb, ub, ext) = size_bounds(desc)?;
            let s = read_val!(&[u8]);
            encode_octet_string_slice(writer, s, lb, ub, ext)?;
        }
        FieldStorageKind::StrSlice => {
            let kind = desc.type_kind().ok_or(CodecError::InvalidConstraint)?;
            let s = read_val!(&str);
            if matches!(kind, TypeKind::Utf8String | TypeKind::OtherString) {
                encode_utf8_string(writer, s)?;
            } else if kind.is_known_multiplier_string() {
                let (lb, ub, ext) = size_bounds(desc)?;
                let alpha = if desc.payload_start != NO_PAYLOAD {
                    let aid = AlphabetId::new(desc.payload_start);
                    let entry = schema
                        .ir
                        .alphabet(aid)
                        .ok_or(CodecError::InvalidLayout)?;
                    let chars = schema
                        .ir
                        .alphabet_chars_slice(aid)
                        .ok_or(CodecError::InvalidLayout)?;
                    Some((entry, chars))
                } else {
                    None
                };
                encode_known_multiplier_string(writer, s, kind, lb, ub, ext, alpha)?;
            } else {
                return Err(CodecError::InvalidConstraint);
            }
        }
        FieldStorageKind::OpenTypeSlice
        | FieldStorageKind::NestedSeq
        | FieldStorageKind::Custom => unreachable!(),
    }

    Ok(())
}
