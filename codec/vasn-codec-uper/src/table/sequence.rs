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
    OptSmallBitString32, OptSmallBitString64,
};

use crate::primitives::{
    EnumIndex, KnownMultiplierKind, decode_batch_constrained_u8, decode_batch_constrained_u16,
    decode_bit_string_fixed_u64, decode_bit_string_fixed_u128, decode_bit_string_slice,
    decode_bool, decode_constrained_int, decode_custom_alphabet_string, decode_enumerated,
    decode_known_multiplier_string, decode_length_constrained, decode_length_unconstrained,
    decode_normally_small_length, decode_normally_small_nonneg_int, decode_octet_string_slice,
    decode_open_type_slice, decode_semi_constrained_int_i128, decode_unconstrained_int_i128,
    decode_utf8_string, decode_wide_constrained_int, encode_batch_constrained_u8,
    encode_batch_constrained_u16, encode_bit_string_fixed_u64, encode_bit_string_fixed_u128,
    encode_bit_string_slice, encode_bool, encode_constrained_int, encode_custom_alphabet_string,
    encode_enumerated, encode_extensible_int, encode_known_multiplier_string,
    encode_length_constrained, encode_length_unconstrained, encode_normally_small_length,
    encode_normally_small_nonneg_int, encode_octet_string_slice, encode_open_type_empty,
    encode_open_type_predicted_dyn, encode_open_type_raw, encode_semi_constrained_int_i128,
    encode_unconstrained_int_i128, encode_utf8_string, encode_wide_constrained_int,
    skip_open_type, skip_unknown_extensions,
};
use super::extensions::*;
use super::fields_fast::*;
use super::fields_ir::*;
use super::schema::*;

/// Writes `None` into an `OptSmallBitString<T>` slot matching `storage_kind`.
///
/// # Safety
/// `slot` must be properly aligned and writable for the `OptSmallBitString` matching `storage_kind`.
#[cold]
#[inline(never)]
unsafe fn write_opt_small_bits_none(slot: *mut u8, storage_kind: u8) {
    match FieldStorageKind::try_from_u8(storage_kind) {
        Some(FieldStorageKind::FastSmallBitsU8) => {
            // SAFETY: Caller guarantees `slot` is valid for `OptSmallBitString8`.
            unsafe { OptSmallBitString8::write_none_at(slot.cast::<OptSmallBitString8>()) };
        }
        Some(FieldStorageKind::FastSmallBitsU16) => {
            // SAFETY: Caller guarantees `slot` is valid for `OptSmallBitString16`.
            unsafe { OptSmallBitString16::write_none_at(slot.cast::<OptSmallBitString16>()) };
        }
        Some(FieldStorageKind::FastSmallBitsU32) => {
            // SAFETY: Caller guarantees `slot` is valid for `OptSmallBitString32`.
            unsafe { OptSmallBitString32::write_none_at(slot.cast::<OptSmallBitString32>()) };
        }
        Some(FieldStorageKind::FastSmallBitsU64) => {
            // SAFETY: Caller guarantees `slot` is valid for `OptSmallBitString64`.
            unsafe { OptSmallBitString64::write_none_at(slot.cast::<OptSmallBitString64>()) };
        }
        _ => {}
    }
}

/// Writes `None` into an optional field slot inside `dst` (all `OPT_REPR_*` representations).
///
/// # Safety
/// `dst + field.byte_offset` must be in bounds, aligned, and writable for `field`'s optional slot.
#[inline(always)]
pub(super) unsafe fn write_opt_none_unchecked(dst: *mut u8, field: &FieldLayoutEntry) {
    let off = field.byte_offset as usize;
    match field.opt_repr() {
        FieldLayoutFlags::OPT_REPR_ASN_OPT | FieldLayoutFlags::OPT_REPR_UNIT_FLAG => {
            // SAFETY: Caller guarantees `dst.add(off)` is writable for 1 byte (`AsnOpt`/`OptUnitFlag`).
            unsafe { dst.add(off).write(0u8) };
        }
        FieldLayoutFlags::OPT_REPR_ARENA_REF => {
            // SAFETY: Caller guarantees `dst.add(off)` is aligned and writable for `Option<&T>`.
            unsafe { dst.add(off).cast::<*const u8>().write(ptr::null()) };
        }
        FieldLayoutFlags::OPT_REPR_NICHE_SLICE | FieldLayoutFlags::OPT_REPR_NICHE_BIT_SLICE => {
            const {
                assert!(mem::size_of::<OptSlice<'static, u8>>() == mem::size_of::<[usize; 2]>());
                assert!(mem::align_of::<OptSlice<'static, u8>>() == mem::align_of::<[usize; 2]>());
                assert!(mem::size_of::<OptBitSlice<'static>>() == mem::size_of::<[usize; 2]>());
                assert!(mem::align_of::<OptBitSlice<'static>>() == mem::align_of::<[usize; 2]>());
            }
            // SAFETY: Caller guarantees `dst.add(off)` is aligned and writable for 2-word
            // `OptSlice`/`OptStr`/`OptBitSlice`, whose `None` representation is all-zero.
            unsafe { dst.add(off).cast::<[usize; 2]>().write([0usize; 2]) };
        }
        FieldLayoutFlags::OPT_REPR_SMALL_BITS => {
            // SAFETY: Caller guarantees `dst.add(off)` matches `OptSmallBitString<T>`.
            unsafe { write_opt_small_bits_none(dst.add(off), field.storage_kind) };
        }
        _ => {}
    }
}

/// Reads presence of an optional field slot inside `src` (all `OPT_REPR_*` representations).
///
/// # Safety
/// `src + field.byte_offset` must be in bounds, aligned, and initialized for `field`'s optional slot.
#[inline(always)]
pub(super) unsafe fn read_opt_present_unchecked(src: *const u8, field: &FieldLayoutEntry) -> bool {
    let off = field.byte_offset as usize;
    if field.is_ptr_niche() {
        // SAFETY: `OptArenaRef`/`OptSlice`/`OptStr`/`OptBitSlice` all store `*const _` at offset 0.
        unsafe { !src.add(off).cast::<*const u8>().read().is_null() }
    } else {
        // SAFETY: `AsnOpt`/`OptUnitFlag`/`OptSmallBitString` all store a `0u8 = None` byte at offset 0.
        unsafe { *src.add(off) != 0 }
    }
}

/// Allocates the inner value for `field` in `arena`, decodes it, and writes `&'a V` into `dst_ptr_slot`.
///
/// # Safety
/// `dst_ptr_slot` must be aligned and writable for `*const u8`, and `struct_base` must point to
/// the enclosing struct (of `struct_size` bytes in checked mode).
#[inline(never)]
#[allow(clippy::too_many_arguments)]
pub(super) unsafe fn decode_arena_ref_value<'a, const TRUSTED: bool>(
    reader: &mut BitReader<'a>,
    arena: &mut BumpArena<'a>,
    schema: &UperTableSchema<'_>,
    field: &FieldLayoutEntry,
    struct_base: *const u8,
    struct_size: usize,
    dst_ptr_slot: *mut u8,
    depth: usize,
) -> Result<(), CodecError> {
    let (sz, align) = field_inner_size_align(field, schema)?;
    let inner_dst = arena.alloc_raw(sz, align)?;
    if TRUSTED {
        // SAFETY: `inner_dst` is aligned to `align` and writable for `sz` bytes valid for `'a`.
        unsafe {
            decode_field_trusted(reader, arena, schema, field, struct_base, inner_dst, depth)?;
        }
    } else {
        // SAFETY: `inner_dst` spans `sz` writable bytes valid for `'a`.
        unsafe {
            decode_field_raw(
                reader,
                arena,
                schema,
                field,
                struct_base,
                struct_size,
                inner_dst,
                sz,
                depth,
            )?;
        }
    }
    // SAFETY: `inner_dst` is non-null (even for ZST via `alloc_raw`) and initialized.
    unsafe {
        dst_ptr_slot
            .cast::<*const u8>()
            .write(inner_dst.cast_const());
    }
    Ok(())
}

/// Dereferences `&'a V` stored at `src_ptr_slot` and encodes the inner value.
///
/// # Safety
/// `src_ptr_slot` must be aligned and hold an initialized non-null pointer to `field`'s inner type.
#[inline(never)]
pub(super) unsafe fn encode_arena_ref_value<const TRUSTED: bool>(
    writer: &mut BitWriter<'_>,
    predictor: &mut OpenTypeLenPredictor,
    schema: &UperTableSchema<'_>,
    field: &FieldLayoutEntry,
    src_ptr_slot: *const u8,
    depth: usize,
) -> Result<(), CodecError> {
    // SAFETY: Caller guarantees `src_ptr_slot` is aligned and holds an initialized pointer.
    let inner_src = unsafe { src_ptr_slot.cast::<*const u8>().read() };
    if inner_src.is_null() {
        return Err(CodecError::InvalidLayout);
    }
    if TRUSTED {
        // SAFETY: `inner_src` points to an initialized value matching `field`.
        unsafe { encode_field_trusted(writer, predictor, schema, field, inner_src, depth) }
    } else {
        let (sz, _) = field_inner_size_align(field, schema)?;
        // SAFETY: `inner_src` points to an initialized value of size `sz` matching `field`.
        unsafe { encode_field_raw(writer, predictor, schema, field, inner_src, sz, depth) }
    }
}

/// Decodes a present optional (or ext-group) field slot into `struct_base + field.byte_offset`.
///
/// # Safety
/// `struct_base` must span `struct_size` writable bytes valid for `'a`, and `field` must be valid
/// within `struct_base` (verified by `validate_field_offsets` when `!TRUSTED`).
#[inline(always)]
#[allow(clippy::too_many_arguments)]
pub(super) unsafe fn decode_opt_present_slot<'a, const TRUSTED: bool>(
    reader: &mut BitReader<'a>,
    arena: &mut BumpArena<'a>,
    schema: &UperTableSchema<'_>,
    field: &FieldLayoutEntry,
    struct_base: *mut u8,
    struct_size: usize,
    depth: usize,
) -> Result<(), CodecError> {
    let base_off = field.byte_offset as usize;
    match field.opt_repr() {
        FieldLayoutFlags::OPT_REPR_ASN_OPT => {
            let val_off = base_off + field.value_rel_offset as usize;
            if TRUSTED {
                // SAFETY: `val_off` is aligned and in bounds for the inner payload; writing `1u8`
                // after decode completes `AsnOpt::Some(v)`.
                unsafe {
                    decode_field_trusted(
                        reader,
                        arena,
                        schema,
                        field,
                        struct_base,
                        struct_base.add(val_off),
                        depth,
                    )?;
                    struct_base.add(base_off).write(1u8);
                }
            } else {
                // SAFETY: `validate_field_offsets` verified `val_off` and `base_off`.
                unsafe {
                    decode_field_raw(
                        reader,
                        arena,
                        schema,
                        field,
                        struct_base,
                        struct_size,
                        struct_base.add(val_off),
                        struct_size - val_off,
                        depth,
                    )?;
                    struct_base.add(base_off).write(1u8);
                }
            }
            Ok(())
        }
        FieldLayoutFlags::OPT_REPR_ARENA_REF => {
            // SAFETY: `struct_base.add(base_off)` is aligned and writable for `Option<&'a V>`.
            unsafe {
                decode_arena_ref_value::<TRUSTED>(
                    reader,
                    arena,
                    schema,
                    field,
                    struct_base,
                    struct_size,
                    struct_base.add(base_off),
                    depth,
                )
            }
        }
        FieldLayoutFlags::OPT_REPR_UNIT_FLAG => {
            // X.691 §14.2: Single-variant non-extensible ENUMERATED occupies 0 bits on wire.
            // SAFETY: `struct_base.add(base_off)` is writable for 1-byte `OptUnitFlag<T>`.
            unsafe { struct_base.add(base_off).write(1u8) };
            Ok(())
        }
        FieldLayoutFlags::OPT_REPR_NICHE_SLICE
        | FieldLayoutFlags::OPT_REPR_NICHE_BIT_SLICE
        | FieldLayoutFlags::OPT_REPR_SMALL_BITS => {
            // `OptSlice<'a, T>`/`OptStr<'a>` (`#[repr(transparent)]` over `*const [T]`/`*const str`)
            // and `OptBitSlice<'a>` (`#[repr(C)]` identical to `BitSlice<'a>`) share exact layout
            // with their inner present values; `FastSmallBits*` checks `field.is_opt_small_bits()`
            // inside `decode_fast_small_bits`. Decode directly in place with zero stack temporaries.
            if TRUSTED {
                // SAFETY: `struct_base.add(base_off)` is aligned and writable for the compact slot.
                unsafe {
                    decode_field_trusted(
                        reader,
                        arena,
                        schema,
                        field,
                        struct_base,
                        struct_base.add(base_off),
                        depth,
                    )
                }
            } else {
                // SAFETY: `validate_field_offsets` verified `base_off` for the compact slot.
                unsafe {
                    decode_field_raw(
                        reader,
                        arena,
                        schema,
                        field,
                        struct_base,
                        struct_size,
                        struct_base.add(base_off),
                        struct_size - base_off,
                        depth,
                    )
                }
            }
        }
        _ => Err(CodecError::InvalidLayout),
    }
}

/// Encodes a present optional (or ext-group) field slot from `struct_base + field.byte_offset`.
///
/// # Safety
/// `struct_base` must point to an initialized struct of `struct_size` bytes where `field` is present.
#[inline(always)]
#[allow(clippy::too_many_arguments)]
pub(super) unsafe fn encode_opt_present_slot<const TRUSTED: bool>(
    writer: &mut BitWriter<'_>,
    predictor: &mut OpenTypeLenPredictor,
    schema: &UperTableSchema<'_>,
    field: &FieldLayoutEntry,
    struct_base: *const u8,
    struct_size: usize,
    depth: usize,
) -> Result<(), CodecError> {
    let base_off = field.byte_offset as usize;
    let repr = field.opt_repr();
    if repr == FieldLayoutFlags::OPT_REPR_UNIT_FLAG {
        return Ok(());
    }
    if TRUSTED {
        // `Option<&'a V>` dereferences the non-null pointer at `base_off`; `AsnOpt<V>` stores
        // payload at `base_off + value_rel_offset`; compact niche wrappers have `value_rel_offset == 0`.
        // Merging into a single `encode_field_trusted` call site prevents prologue register spills in
        // `encode_struct_from_trusted`.
        let field_src = if repr == FieldLayoutFlags::OPT_REPR_ARENA_REF {
            // SAFETY: Caller guarantees `field` is present so `base_off` holds a non-null `&V`.
            unsafe { struct_base.add(base_off).cast::<*const u8>().read() }
        } else {
            // SAFETY: Caller guarantees `base_off + value_rel_offset` is initialized in `struct_base`.
            unsafe { struct_base.add(base_off + field.value_rel_offset as usize) }
        };
        // SAFETY: `field_src` points to an initialized value matching `field`.
        unsafe { encode_field_trusted(writer, predictor, schema, field, field_src, depth) }
    } else if repr == FieldLayoutFlags::OPT_REPR_ARENA_REF {
        // SAFETY: `struct_base.add(base_off)` holds an initialized non-null `&V`.
        unsafe {
            encode_arena_ref_value::<false>(
                writer,
                predictor,
                schema,
                field,
                struct_base.add(base_off),
                depth,
            )
        }
    } else {
        let val_off = base_off + field.value_rel_offset as usize;
        // SAFETY: `validate_field_offsets` verified `val_off` and `field` is present.
        unsafe {
            encode_field_raw(
                writer,
                predictor,
                schema,
                field,
                struct_base.add(val_off),
                struct_size - val_off,
                depth,
            )
        }
    }
}

/// Decodes a mandatory root field (inline or `MANDATORY_ARENA_REF`) into `struct_base + byte_offset`.
///
/// # Safety
/// `struct_base` must span `struct_size` writable bytes valid for `'a`.
#[inline(always)]
#[allow(clippy::too_many_arguments)]
pub(super) unsafe fn decode_mandatory_slot<'a, const TRUSTED: bool>(
    reader: &mut BitReader<'a>,
    arena: &mut BumpArena<'a>,
    schema: &UperTableSchema<'_>,
    field: &FieldLayoutEntry,
    struct_base: *mut u8,
    struct_size: usize,
    depth: usize,
) -> Result<(), CodecError> {
    let base_off = field.byte_offset as usize;
    if field.is_arena_ref() {
        // SAFETY: `struct_base.add(base_off)` is aligned and writable for `&'a V`.
        unsafe {
            decode_arena_ref_value::<TRUSTED>(
                reader,
                arena,
                schema,
                field,
                struct_base,
                struct_size,
                struct_base.add(base_off),
                depth,
            )
        }
    } else if TRUSTED {
        // SAFETY: Caller guarantees `base_off` is aligned and in bounds for this mandatory field.
        unsafe {
            decode_field_trusted(
                reader,
                arena,
                schema,
                field,
                struct_base,
                struct_base.add(base_off),
                depth,
            )
        }
    } else {
        // SAFETY: `validate_field_offsets` proved `base_off` is aligned and in bounds.
        unsafe {
            decode_field_raw(
                reader,
                arena,
                schema,
                field,
                struct_base,
                struct_size,
                struct_base.add(base_off),
                struct_size - base_off,
                depth,
            )
        }
    }
}

/// Encodes a mandatory root field (inline or `MANDATORY_ARENA_REF`) from `struct_base + byte_offset`.
///
/// # Safety
/// `struct_base` must point to an initialized struct of `struct_size` bytes.
#[inline(always)]
#[allow(clippy::too_many_arguments)]
pub(super) unsafe fn encode_mandatory_slot<const TRUSTED: bool>(
    writer: &mut BitWriter<'_>,
    predictor: &mut OpenTypeLenPredictor,
    schema: &UperTableSchema<'_>,
    field: &FieldLayoutEntry,
    struct_base: *const u8,
    struct_size: usize,
    depth: usize,
) -> Result<(), CodecError> {
    let base_off = field.byte_offset as usize;
    if TRUSTED {
        let field_src = if field.is_arena_ref() {
            // SAFETY: Mandatory arena-ref field at `base_off` holds an initialized `&V`.
            unsafe { struct_base.add(base_off).cast::<*const u8>().read() }
        } else {
            // SAFETY: Mandatory field at `base_off` is initialized.
            unsafe { struct_base.add(base_off) }
        };
        // SAFETY: `field_src` points to an initialized value matching `field`.
        unsafe { encode_field_trusted(writer, predictor, schema, field, field_src, depth) }
    } else if field.is_arena_ref() {
        // SAFETY: `struct_base.add(base_off)` holds an initialized `&V`.
        unsafe {
            encode_arena_ref_value::<false>(
                writer,
                predictor,
                schema,
                field,
                struct_base.add(base_off),
                depth,
            )
        }
    } else {
        // SAFETY: `validate_field_offsets` proved `base_off` is aligned and in bounds.
        unsafe {
            encode_field_raw(
                writer,
                predictor,
                schema,
                field,
                struct_base.add(base_off),
                struct_size - base_off,
                depth,
            )
        }
    }
}

/// Decodes a table-mode `#[repr(C)]` UPER `SEQUENCE` struct `T`.
///
/// Validates `size_of::<T>()` and `align_of::<T>()` against `schema.structs[struct_idx]`,
/// validates every field offset, alignment, and bounds before writing, handles root preamble
/// bitmaps, optional fields (`AsnOpt<F>` and compact niche/arena-ref wrappers), nested table-mode
/// structs, custom callbacks, and skipping unknown `...` extension additions on decode (X.691 §19.7–§19.9).
///
/// # Safety
/// The caller MUST guarantee that `schema.structs[struct_idx]` and all transitively referenced
/// [`FieldLayoutEntry`] and [`CustomCodecMeta`] descriptors (plus `custom_decode_dispatch`)
/// faithfully describe the exact `#[repr(C)]` Rust layout of `T`:
/// 1. `T` is `#[repr(C)]` with `size_of::<T>() == layout.struct_size` and
///    `align_of::<T>() == layout.struct_align`.
/// 2. Every field of `T` is covered by a matching `FieldLayoutEntry` with the exact
///    `core::mem::offset_of!`, storage kind (`FieldStorageKind`), optionality wrapper,
///    and custom callback type.
/// 3. Any borrowed slices/references written into `T` (`&'a [u8]`, `&'a str`, `BitSlice<'a>`,
///    or references produced by custom callbacks) have lifetime `'a` matching `T`'s own borrowed
///    lifetime parameter (never smuggling `'a` into a longer lifetime such as `'static`).
/// 4. If `T` contains fields with non-trivial `Drop`, caller ensures partial failure cannot leak
///    unowned resources (generated table-mode structs contain only `Copy` / arena-borrowed types).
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

/// Encodes a table-mode `#[repr(C)]` UPER `SEQUENCE` struct `T`.
///
/// Validates `size_of::<T>()` and `align_of::<T>()` against `schema.structs[struct_idx]`,
/// encodes the optional extension marker, root preamble bitmap, mandatory and present optional
/// fields, nested table-mode structs, and custom callbacks.
///
/// # Safety
/// The caller MUST guarantee that `schema.structs[struct_idx]` and all transitively referenced
/// [`FieldLayoutEntry`] and [`CustomCodecMeta`] descriptors (plus `custom_encode_dispatch`)
/// faithfully describe the exact `#[repr(C)]` Rust layout of `T`.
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

/// Fast trusted table-mode `#[repr(C)]` UPER `SEQUENCE` decoder for compiler-verified schemas.
///
/// Eliminates per-field runtime layout validation and avoids zero-filling `MaybeUninit<T>`.
///
/// # Safety
/// The caller MUST guarantee (e.g. via `vasn-compiler`-emitted compile-time `const` assertions)
/// that `schema.structs[struct_idx]` and all transitively referenced descriptors are in bounds
/// and match the exact `#[repr(C)]` layout, alignment, field types, and `'a` borrowed lifetimes
/// of `T`, and that every non-padding field of `T` is initialized on `Ok(())`.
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
    // aligned to `align_of::<T>() == layout.struct_align`.
    unsafe {
        decode_struct_into_trusted(reader, arena, schema, struct_idx, base, 0)?;
        Ok(out.assume_init())
    }
}

/// Fast trusted table-mode `#[repr(C)]` UPER `SEQUENCE` encoder for compiler-verified schemas.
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


/// Low-level recursive table-mode `SEQUENCE` decoder operating on a raw `dst` struct buffer.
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
    let struct_size = layout.struct_size as usize;
    let start = layout.fields_start as usize;
    let end = start
        .checked_add(layout.root_field_count as usize)
        .ok_or(CodecError::InvalidLayout)?;
    let fields = schema
        .fields
        .get(start..end)
        .ok_or(CodecError::InvalidLayout)?;

    // X.691 §19.1 + §19.2: Fuse extension marker bit + root preamble bitmap (`1..=63` bits)
    // into a single `read_bits(preamble_bits + 1)` call when extensible.
    let is_ext = layout.is_extensible();
    let preamble_bits = layout.preamble_bits as usize;
    let mut small_bitmap = 0u64;
    let mut large_bitmap: &[u8] = &[];
    let has_extensions = if is_ext && (1..=63).contains(&preamble_bits) {
        let hdr = reader.read_bits((preamble_bits + 1) as u32)?;
        small_bitmap = hdr & ((1u64 << preamble_bits) - 1);
        (hdr >> preamble_bits) != 0
    } else {
        let has_ext = if is_ext { reader.read_bit()? } else { false };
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
        has_ext
    };

    let mut opt_idx = 0usize;
    for field in fields {
        let _ = validate_field_offsets(layout, field, schema)?;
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
                // SAFETY: `validate_field_offsets` proved the optional slot is aligned and in bounds.
                unsafe { write_opt_none_unchecked(base, field) };
                continue;
            }
            // SAFETY: `validate_field_offsets` proved the slot and inner value layout are valid.
            unsafe {
                decode_opt_present_slot::<false>(
                    reader,
                    arena,
                    schema,
                    field,
                    base,
                    struct_size,
                    depth,
                )?;
            }
        } else {
            // SAFETY: `validate_field_offsets` proved the mandatory slot is aligned and in bounds.
            unsafe {
                decode_mandatory_slot::<false>(
                    reader,
                    arena,
                    schema,
                    field,
                    base,
                    struct_size,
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


/// Low-level recursive table-mode `SEQUENCE` encoder operating on a raw `src` struct pointer.
///
/// # Safety
/// - `src` must point to an initialized `#[repr(C)]` struct matching `schema.structs[struct_idx]`
///   (at least `struct_size` readable bytes aligned to `struct_align`).
/// - All transitively referenced field/custom descriptors must match the exact Rust field types,
///   offsets, and optional wrappers of the struct at `src`.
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
    let struct_size = layout.struct_size as usize;
    let start = layout.fields_start as usize;
    let end = start
        .checked_add(layout.root_field_count as usize)
        .ok_or(CodecError::InvalidLayout)?;
    let fields = schema
        .fields
        .get(start..end)
        .ok_or(CodecError::InvalidLayout)?;

    // X.691 §19.1: Check known extension additions (if any) before emitting extension marker.
    let is_ext = layout.is_extensible();
    let any_ext = if is_ext && layout.ext_desc_idx != NO_EXT_DESC {
        // SAFETY: Checked extension scanner validates every ext field offset before reading.
        unsafe { scan_struct_extensions_checked(schema, layout, base)? }
    } else {
        false
    };
    let preamble_bits = layout.preamble_bits as usize;

    // Pass 1: Validate root fields and emit extension marker + OPTIONAL/DEFAULT preamble bitmap
    // (branchless single `write_bits` for `1..=63` optionals).
    if preamble_bits > 0 && preamble_bits <= 63 {
        let mut hdr = u64::from(any_ext);
        let mut opt_count = 0usize;
        for field in fields {
            let _ = validate_field_offsets(layout, field, schema)?;
            if field.has_preamble_bit() {
                // SAFETY: `validate_field_offsets` proved the optional slot is aligned and in bounds.
                let present = unsafe { read_opt_present_unchecked(base, field) };
                hdr = (hdr << 1) | (present as u64);
                opt_count += 1;
            }
        }
        if opt_count != preamble_bits {
            return Err(CodecError::InvalidLayout);
        }
        writer.write_bits(hdr, (preamble_bits + usize::from(is_ext)) as u32)?;
    } else {
        if is_ext {
            writer.write_bit(any_ext)?;
        }
        let mut opt_count = 0usize;
        for field in fields {
            let _ = validate_field_offsets(layout, field, schema)?;
            if field.has_preamble_bit() {
                // SAFETY: `validate_field_offsets` proved the optional slot is aligned and in bounds.
                let present = unsafe { read_opt_present_unchecked(base, field) };
                writer.write_bit(present)?;
                opt_count += 1;
            }
        }
        if opt_count != preamble_bits {
            return Err(CodecError::InvalidLayout);
        }
    }

    // Pass 2: Encode every mandatory root field and every present optional root field.
    for field in fields {
        let _ = validate_field_offsets(layout, field, schema)?;
        if field.has_preamble_bit() {
            // SAFETY: `validate_field_offsets` proved the optional slot is valid.
            if !unsafe { read_opt_present_unchecked(base, field) } {
                continue;
            }
            // SAFETY: Field is present and validated.
            unsafe {
                encode_opt_present_slot::<false>(
                    writer,
                    predictor,
                    schema,
                    field,
                    base,
                    struct_size,
                    depth,
                )?;
            }
        } else {
            // SAFETY: Mandatory field is validated and initialized.
            unsafe {
                encode_mandatory_slot::<false>(
                    writer,
                    predictor,
                    schema,
                    field,
                    base,
                    struct_size,
                    depth,
                )?;
            }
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


/// Fast trusted recursive table-mode `SEQUENCE` decoder operating on a raw `dst` struct buffer.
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
    let struct_size = layout.struct_size as usize;
    let start = layout.fields_start as usize;
    let end = start + layout.root_field_count as usize;
    debug_assert!(end <= schema.fields.len());
    // SAFETY: Caller guarantees `fields_start..fields_start + root_field_count` is in bounds.
    let fields = unsafe { schema.fields.get_unchecked(start..end) };

    // X.691 §19.1 + §19.2: Fuse extension marker bit + root preamble (`1..=63` bits) branchlessly.
    let is_ext = layout.is_extensible();
    let preamble_bits = layout.preamble_bits as usize;
    let has_extensions = if preamble_bits == 0 {
        let has_ext = if is_ext { reader.read_bit()? } else { false };
        // Fast path 1: All-mandatory struct — zero preamble checks!
        for field in fields {
            // SAFETY: Caller guarantees `field` is valid and in bounds of `dst`.
            unsafe {
                decode_mandatory_slot::<true>(
                    reader,
                    arena,
                    schema,
                    field,
                    dst,
                    struct_size,
                    depth,
                )?;
            }
        }
        has_ext
    } else if preamble_bits <= 63 {
        // Fast path 2 (1..=63 optionals): single branchless `read_bits(preamble_bits + is_ext)`.
        // `read_bits(n)` zeroes all bits `>= n`, so `(hdr >> preamble_bits) != 0` is `false` when
        // `!is_ext` and exact `ext_bit` when `is_ext`.
        let hdr_bits = (preamble_bits + usize::from(is_ext)) as u32;
        let hdr = reader.read_bits(hdr_bits)?;
        let has_ext = (hdr >> preamble_bits) != 0;
        let bitmap = hdr & ((1u64 << preamble_bits) - 1);
        if bitmap == 0 {
            if preamble_bits == fields.len() {
                // Fast path 2a: All root fields (and any extensions) are optional wrappers whose
                // `None` bit pattern is all-zero. Zero the entire struct in one vectorized write!
                // SAFETY: `dst` spans `struct_size` uniquely owned writable bytes.
                unsafe { ptr::write_bytes(dst, 0, struct_size) };
                if !has_ext {
                    return Ok(());
                }
            } else {
                // Fast path 2b: Mixed mandatory + optional, all optionals absent.
                for field in fields {
                    if field.has_preamble_bit() {
                        // SAFETY: Caller guarantees `field` matches an optional slot in `dst`.
                        unsafe { write_opt_none_unchecked(dst, field) };
                    } else {
                        // SAFETY: Caller guarantees `field` matches a mandatory slot in `dst`.
                        unsafe {
                            decode_mandatory_slot::<true>(
                                reader,
                                arena,
                                schema,
                                field,
                                dst,
                                struct_size,
                                depth,
                            )?;
                        }
                    }
                }
            }
        } else {
            let mut bit_mask = 1u64 << (preamble_bits - 1);
            for field in fields {
                if field.has_preamble_bit() {
                    let is_present = (bitmap & bit_mask) != 0;
                    bit_mask >>= 1;
                    if !is_present {
                        // SAFETY: Caller guarantees `field` matches an optional slot in `dst`.
                        unsafe { write_opt_none_unchecked(dst, field) };
                        continue;
                    }
                    // SAFETY: Caller guarantees `field` matches an optional slot in `dst`.
                    unsafe {
                        decode_opt_present_slot::<true>(
                            reader,
                            arena,
                            schema,
                            field,
                            dst,
                            struct_size,
                            depth,
                        )?;
                    }
                } else {
                    // SAFETY: Caller guarantees `field` matches a mandatory slot in `dst`.
                    unsafe {
                        decode_mandatory_slot::<true>(
                            reader,
                            arena,
                            schema,
                            field,
                            dst,
                            struct_size,
                            depth,
                        )?;
                    }
                }
            }
        }
        has_ext
    } else {
        // Large preamble (>= 64 optional fields): ext_bit separate; stack buffer up to 512 bits, arena fallback above.
        let has_ext = if is_ext { reader.read_bit()? } else { false };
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
            if field.has_preamble_bit() {
                // SAFETY: `opt_idx < preamble_bits` implies `opt_idx >> 3 < byte_len`.
                let b = unsafe { *buf.get_unchecked(opt_idx >> 3) };
                let is_present = ((b >> (7 - (opt_idx & 7))) & 1) != 0;
                opt_idx += 1;
                if !is_present {
                    // SAFETY: Caller guarantees `field` matches an optional slot in `dst`.
                    unsafe { write_opt_none_unchecked(dst, field) };
                    continue;
                }
                // SAFETY: Caller guarantees `field` matches an optional slot in `dst`.
                unsafe {
                    decode_opt_present_slot::<true>(
                        reader,
                        arena,
                        schema,
                        field,
                        dst,
                        struct_size,
                        depth,
                    )?;
                }
            } else {
                // SAFETY: Caller guarantees `field` matches a mandatory slot in `dst`.
                unsafe {
                    decode_mandatory_slot::<true>(
                        reader,
                        arena,
                        schema,
                        field,
                        dst,
                        struct_size,
                        depth,
                    )?;
                }
            }
        }
        has_ext
    };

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

/// Fast trusted recursive table-mode `SEQUENCE` encoder operating on a raw `src` struct pointer.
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
    let struct_size = layout.struct_size as usize;
    let start = layout.fields_start as usize;
    let end = start + layout.root_field_count as usize;
    debug_assert!(end <= schema.fields.len());
    // SAFETY: Caller guarantees `fields_start..fields_start + root_field_count` is in bounds.
    let fields = unsafe { schema.fields.get_unchecked(start..end) };

    // X.691 §19.1: Check known extension additions (if any) before emitting extension marker.
    let is_ext = layout.is_extensible();
    let any_ext = if is_ext && layout.ext_desc_idx != NO_EXT_DESC {
        // SAFETY: Caller guarantees `layout.ext_desc_idx` and all extension fields match `src`.
        unsafe { scan_struct_extensions_trusted(schema, layout, src) }
    } else {
        false
    };

    let preamble_bits = layout.preamble_bits as usize;
    if preamble_bits == 0 {
        if is_ext {
            writer.write_bit(any_ext)?;
        }
        // Fast path 1: All-mandatory struct — zero preamble pass!
        for field in fields {
            // SAFETY: Caller guarantees `field` is aligned and initialized in `src`.
            unsafe {
                encode_mandatory_slot::<true>(
                    writer,
                    predictor,
                    schema,
                    field,
                    src,
                    struct_size,
                    depth,
                )?;
            }
        }
    } else if preamble_bits <= 63 {
        // Fast path 2 (1..=63 optionals): seed `hdr = any_ext` so `preamble_bits` left shifts place
        // `ext_bit` at bit `preamble_bits` and preamble in `0..preamble_bits` — single branchless
        // `write_bits(hdr, preamble_bits + is_ext)` (`!is_ext` guarantees `any_ext == false`).
        let hdr_bits = (preamble_bits + usize::from(is_ext)) as u32;
        let mut hdr = u64::from(any_ext);
        if preamble_bits == fields.len() {
            // Pass 1 (all-optional): build fused header+bitmap in tight loop without `has_preamble_bit` check.
            for field in fields {
                // SAFETY: Caller guarantees `field` matches an optional slot in `src`.
                let present = unsafe { read_opt_present_unchecked(src, field) };
                hdr = (hdr << 1) | (present as u64);
            }
            writer.write_bits(hdr, hdr_bits)?;
            let bitmap = hdr & ((1u64 << preamble_bits) - 1);
            if bitmap != 0 {
                // Pass 2 (all-optional sparse jump via `leading_zeros`).
                let mut rem = bitmap << (64 - preamble_bits);
                while rem != 0 {
                    let idx = rem.leading_zeros() as usize;
                    rem &= !(1u64 << (63 - idx));
                    // SAFETY: `idx < preamble_bits == fields.len()`.
                    let field = unsafe { fields.get_unchecked(idx) };
                    // SAFETY: Bit was set, so `field` in `src` is present and initialized.
                    unsafe {
                        encode_opt_present_slot::<true>(
                            writer,
                            predictor,
                            schema,
                            field,
                            src,
                            struct_size,
                            depth,
                        )?;
                    }
                }
            }
        } else {
            // Pass 1 (mixed mandatory + optional): collect fused header+bitmap in one pass.
            for field in fields {
                if field.has_preamble_bit() {
                    // SAFETY: Caller guarantees `field` matches an optional slot in `src`.
                    let present = unsafe { read_opt_present_unchecked(src, field) };
                    hdr = (hdr << 1) | (present as u64);
                }
            }
            writer.write_bits(hdr, hdr_bits)?;
            let bitmap = hdr & ((1u64 << preamble_bits) - 1);
            if bitmap == 0 {
                for field in fields {
                    if !field.has_preamble_bit() {
                        // SAFETY: Mandatory field is initialized in `src`.
                        unsafe {
                            encode_mandatory_slot::<true>(
                                writer,
                                predictor,
                                schema,
                                field,
                                src,
                                struct_size,
                                depth,
                            )?;
                        }
                    }
                }
            } else {
                let mut bit_mask = 1u64 << (preamble_bits - 1);
                for field in fields {
                    if field.has_preamble_bit() {
                        let is_present = (bitmap & bit_mask) != 0;
                        bit_mask >>= 1;
                        if !is_present {
                            continue;
                        }
                        // SAFETY: `is_present` guarantees `field` in `src` is initialized.
                        unsafe {
                            encode_opt_present_slot::<true>(
                                writer,
                                predictor,
                                schema,
                                field,
                                src,
                                struct_size,
                                depth,
                            )?;
                        }
                    } else {
                        // SAFETY: Mandatory field is initialized in `src`.
                        unsafe {
                            encode_mandatory_slot::<true>(
                                writer,
                                predictor,
                                schema,
                                field,
                                src,
                                struct_size,
                                depth,
                            )?;
                        }
                    }
                }
            }
        }
    } else {
        // Large preamble (>= 64 optional fields): ext_bit separate.
        if is_ext {
            writer.write_bit(any_ext)?;
        }
        for field in fields {
            if field.has_preamble_bit() {
                // SAFETY: Caller guarantees `field` matches an optional slot in `src`.
                let present = unsafe { read_opt_present_unchecked(src, field) };
                writer.write_bit(present)?;
            }
        }
        for field in fields {
            if field.has_preamble_bit() {
                // SAFETY: Caller guarantees `field` matches an optional slot in `src`.
                if !unsafe { read_opt_present_unchecked(src, field) } {
                    continue;
                }
                // SAFETY: Field is present and initialized in `src`.
                unsafe {
                    encode_opt_present_slot::<true>(
                        writer,
                        predictor,
                        schema,
                        field,
                        src,
                        struct_size,
                        depth,
                    )?;
                }
            } else {
                // SAFETY: Mandatory field is initialized in `src`.
                unsafe {
                    encode_mandatory_slot::<true>(
                        writer,
                        predictor,
                        schema,
                        field,
                        src,
                        struct_size,
                        depth,
                    )?;
                }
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

