#![allow(unused_imports)]
use core::fmt;
use core::mem::{self, MaybeUninit};
use core::ptr;

use vasn_ir::{
    AlphabetId, AperRegime, AperTypeDesc, IrTables, NO_PAYLOAD, PREAMBLE_BITS_OVERFLOW, TypeId,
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
use super::extensions::*;
use super::fields_fast::*;
use super::fields_ir::*;
use super::flat_ie::*;
use super::schema::*;

/// Decodes a table-mode `#[repr(C)]` `SEQUENCE`/`SET` struct `T` described by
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
/// - These invariants are upheld automatically for `vasn-compiler`-generated table-mode structs and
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

/// Encodes a table-mode `#[repr(C)]` `SEQUENCE`/`SET` struct `T` described by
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
/// - Satisfied automatically for `vasn-compiler`-generated table-mode structs and static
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

/// Fast trusted table-mode `#[repr(C)]` APER `SEQUENCE`/`SET` decoder for compiler-verified schemas.
///
/// Eliminates per-field runtime layout validation and uses `MaybeUninit::<T>::uninit()` (writing
/// only `0u8` discriminant bytes for absent `AsnOpt<V>` fields without zero-filling payloads).
///
/// # Safety
/// The caller MUST guarantee (e.g. via `vasn-compiler`-emitted compile-time `const` assertions)
/// that `schema.structs[struct_idx]` and all transitively referenced descriptors are in bounds and
/// match the exact `#[repr(C)]` layout, alignment, field types, and `'a` borrowed lifetimes of `T`,
/// and that every non-padding field of `T` is initialized on `Ok(())`.
#[inline]
pub unsafe fn decode_struct_trusted<'a, T>(
    reader: &mut BitReader<'a>,
    arena: &mut BumpArena<'a>,
    schema: &AperTableSchema<'_>,
    struct_idx: u32,
) -> Result<T, CodecError> {
    debug_assert!((struct_idx as usize) < schema.structs.len());
    // SAFETY: Caller guarantees `struct_idx < schema.structs.len()`.
    let layout = unsafe { schema.structs.get_unchecked(struct_idx as usize) };
    debug_assert_eq!(mem::size_of::<T>(), layout.struct_size as usize);
    debug_assert_eq!(mem::align_of::<T>(), layout.struct_align as usize);

    let mut out = MaybeUninit::<T>::uninit();
    let dst = out.as_mut_ptr().cast::<u8>();
    // SAFETY: `out` is a stack allocation of `size_of::<T>() == layout.struct_size` bytes aligned
    // to `align_of::<T>() == layout.struct_align`. Caller guarantees `schema` covers every field
    // of `T` with valid `'a` lifetimes so `out` is validly initialized on `Ok(())`.
    unsafe {
        decode_struct_into_trusted(reader, arena, schema, struct_idx, dst, 0)?;
        Ok(out.assume_init())
    }
}

/// Fast trusted table-mode `#[repr(C)]` APER `SEQUENCE`/`SET` encoder for compiler-verified schemas.
///
/// Eliminates per-field runtime layout validation and uses bitmap fast paths for all-mandatory
/// and sparse optional structs.
///
/// # Safety
/// The caller MUST guarantee that `schema.structs[struct_idx]` and all transitively referenced
/// descriptors are in bounds and faithfully describe the exact `#[repr(C)]` layout of `T`.
#[inline]
pub unsafe fn encode_struct_trusted<T>(
    writer: &mut BitWriter<'_>,
    predictor: &mut OpenTypeLenPredictor,
    schema: &AperTableSchema<'_>,
    struct_idx: u32,
    value: &T,
) -> Result<(), CodecError> {
    debug_assert!((struct_idx as usize) < schema.structs.len());
    // SAFETY: Caller guarantees `struct_idx < schema.structs.len()`.
    let layout = unsafe { schema.structs.get_unchecked(struct_idx as usize) };
    debug_assert_eq!(mem::size_of::<T>(), layout.struct_size as usize);
    debug_assert_eq!(mem::align_of::<T>(), layout.struct_align as usize);

    let src = (value as *const T).cast::<u8>();
    // SAFETY: `value` is an initialized, properly aligned `T` matching `schema.structs[struct_idx]`.
    unsafe { encode_struct_from_trusted(writer, predictor, schema, struct_idx, src, 0) }
}

// ---------------------------------------------------------------------------
// Internal raw pointer engine (strictly bounds- & alignment-checked)
// ---------------------------------------------------------------------------


/// Decodes a table-mode `#[repr(C)]` `SEQUENCE`/`SET` struct directly into `dst`.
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

    let opt_count = fields
        .iter()
        .filter(|f| FieldOptionalKind::has_preamble_bit(f.is_optional))
        .count();
    if type_desc.preamble_bits != PREAMBLE_BITS_OVERFLOW
        && opt_count != type_desc.preamble_bits as usize
    {
        return Err(CodecError::InvalidLayout);
    }

    // X.691 §19.1 + §19.2: Fuse extension marker bit + root preamble bitmap (`1..=63` bits)
    // into a single `read_bits(opt_count + 1)` call when extensible.
    let is_ext = type_desc.is_extensible();
    let mut preamble_u64 = 0u64;
    let mut preamble_bytes: &[u8] = &[];
    let mut preamble_stack = [0u8; 64];
    let has_extensions = if is_ext && (1..=63).contains(&opt_count) {
        let hdr = reader.read_bits((opt_count + 1) as u32)?;
        preamble_u64 = hdr & ((1u64 << opt_count) - 1);
        (hdr >> opt_count) != 0
    } else {
        let has_ext = if is_ext { decode_bool(reader)? } else { false };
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
        has_ext
    };

    let mut opt_idx = 0usize;
    for field in fields {
        let field_off = field.offset as usize;
        let has_bit = FieldOptionalKind::has_preamble_bit(field.is_optional);
        if has_bit {
            let present = if opt_count <= 64 {
                ((preamble_u64 >> (opt_count - 1 - opt_idx)) & 1) != 0
            } else {
                let b = preamble_bytes[opt_idx >> 3];
                ((b >> (7 - (opt_idx & 7))) & 1) != 0
            };
            opt_idx += 1;

            if field.is_optional == FieldOptionalKind::OPT_ARENA_REF {
                // SAFETY: `dst` spans `struct_size` writable bytes.
                let ptr_slot = unsafe {
                    checked_mut_ptr(
                        dst,
                        struct_size,
                        field_off,
                        mem::size_of::<*const u8>(),
                        mem::align_of::<*const u8>(),
                    )?
                };
                if !present {
                    // SAFETY: `ptr_slot` is aligned and writable for `Option<&V>`.
                    unsafe { ptr_slot.cast::<*const u8>().write(ptr::null()) };
                } else {
                    // SAFETY: `ptr_slot` is aligned and writable for `Option<&'a V>`.
                    unsafe {
                        decode_arena_ref_value::<false>(
                            reader, arena, schema, field, ptr_slot, depth,
                        )?;
                    }
                }
                continue;
            }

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
            let val_off = field_off
                .checked_add(field.opt_value_offset as usize)
                .ok_or(CodecError::InvalidLayout)?;
            let skind = FieldStorageKind::try_from_u8(field.storage_kind)
                .ok_or(CodecError::InvalidLayout)?;
            // SAFETY: `dst` spans `struct_size` writable bytes valid for `'a`.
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
                dst.add(field_off).write(1u8);
            }
            continue;
        }

        if field.is_optional == FieldOptionalKind::MANDATORY_ARENA_REF {
            // SAFETY: `dst` spans `struct_size` writable bytes.
            let ptr_slot = unsafe {
                checked_mut_ptr(
                    dst,
                    struct_size,
                    field_off,
                    mem::size_of::<*const u8>(),
                    mem::align_of::<*const u8>(),
                )?
            };
            // SAFETY: `ptr_slot` is aligned and writable for `&'a V`.
            unsafe {
                decode_arena_ref_value::<false>(reader, arena, schema, field, ptr_slot, depth)?;
            }
            continue;
        }

        let skind = FieldStorageKind::try_from_u8(field.storage_kind)
            .ok_or(CodecError::InvalidLayout)?;
        // SAFETY: `dst` spans `struct_size` writable bytes valid for `'a`; `decode_field_value`
        // validates `[field_off .. field_off + size]` and pointer alignment before every write.
        unsafe {
            decode_field_value(
                reader,
                arena,
                schema,
                field,
                skind,
                dst,
                struct_size,
                field_off,
                depth,
            )?;
        }
    }

    // X.691 §19.7–§19.9: Handle known extension additions or skip unknown extensions.
    if layout.ext_desc_idx != NO_EXT_DESC {
        // SAFETY: `dst` spans `struct_size` writable bytes; checked mode validates every ext field.
        unsafe {
            decode_struct_extensions_checked(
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


/// Encodes a table-mode `#[repr(C)]` `SEQUENCE`/`SET` struct located at `src`.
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

    let opt_count = fields
        .iter()
        .filter(|f| FieldOptionalKind::has_preamble_bit(f.is_optional))
        .count();
    if type_desc.preamble_bits != PREAMBLE_BITS_OVERFLOW
        && opt_count != type_desc.preamble_bits as usize
    {
        return Err(CodecError::InvalidLayout);
    }

    // X.691 §19.1: Check known extension additions (if any) before emitting extension marker.
    let any_ext = if layout.ext_desc_idx != NO_EXT_DESC {
        // SAFETY: Checked extension scanner validates every ext field offset before reading.
        unsafe { scan_struct_extensions_checked(schema, layout, src)? }
    } else {
        false
    };
    let is_ext = type_desc.is_extensible();

    let read_opt_checked = |field: &FieldLayoutEntry| -> Result<bool, CodecError> {
        let off = field.offset as usize;
        if field.is_optional == FieldOptionalKind::OPT_ARENA_REF {
            // SAFETY: `src` spans `struct_size` readable bytes.
            let p = unsafe {
                checked_const_ptr(
                    src,
                    struct_size,
                    off,
                    mem::size_of::<*const u8>(),
                    mem::align_of::<*const u8>(),
                )?
            };
            // SAFETY: `p` points to an initialized `Option<&V>`.
            Ok(unsafe { !p.cast::<*const u8>().read().is_null() })
        } else {
            // SAFETY: `src` spans `struct_size` readable bytes.
            let p = unsafe { checked_const_ptr(src, struct_size, off, 1, 1)? };
            // SAFETY: `p` points to `AsnOpt`'s discriminant byte.
            Ok(unsafe { *p != 0 })
        }
    };

    // X.691 §19.1 + §19.2: Fuse extension marker bit + root preamble (`1..=63` bits) into one write.
    if opt_count > 0 && opt_count <= 64 {
        let mut bitmap = 0u64;
        for field in fields {
            if FieldOptionalKind::has_preamble_bit(field.is_optional) {
                let present = read_opt_checked(field)?;
                bitmap = (bitmap << 1) | (present as u64);
            }
        }
        if is_ext && opt_count <= 63 {
            let hdr = (u64::from(any_ext) << opt_count) | bitmap;
            writer.write_bits(hdr, (opt_count + 1) as u32)?;
        } else {
            if is_ext {
                encode_bool(writer, any_ext)?;
            }
            writer.write_bits(bitmap, opt_count as u32)?;
        }
    } else {
        if is_ext {
            encode_bool(writer, any_ext)?;
        }
        if opt_count > 64 {
            for field in fields {
                if FieldOptionalKind::has_preamble_bit(field.is_optional) {
                    let present = read_opt_checked(field)?;
                    writer.write_bit(present)?;
                }
            }
        }
    }

    // Encode each present root field in canonical wire order.
    for field in fields {
        let field_off = field.offset as usize;
        if field.is_optional == FieldOptionalKind::OPT_ARENA_REF {
            // SAFETY: `src` spans `struct_size` readable bytes.
            let ptr_slot = unsafe {
                checked_const_ptr(
                    src,
                    struct_size,
                    field_off,
                    mem::size_of::<*const u8>(),
                    mem::align_of::<*const u8>(),
                )?
            };
            // SAFETY: `ptr_slot` holds an initialized `Option<&V>`.
            if unsafe { ptr_slot.cast::<*const u8>().read().is_null() } {
                continue;
            }
            // SAFETY: `ptr_slot` holds a non-null pointer to an initialized value matching `field`.
            unsafe {
                encode_arena_ref_value::<false>(
                    writer, predictor, schema, field, ptr_slot, depth,
                )?;
            }
            continue;
        }
        if field.is_optional == FieldOptionalKind::MANDATORY_ARENA_REF {
            // SAFETY: `src` spans `struct_size` readable bytes.
            let ptr_slot = unsafe {
                checked_const_ptr(
                    src,
                    struct_size,
                    field_off,
                    mem::size_of::<*const u8>(),
                    mem::align_of::<*const u8>(),
                )?
            };
            // SAFETY: `ptr_slot` holds a non-null pointer to an initialized value matching `field`.
            unsafe {
                encode_arena_ref_value::<false>(
                    writer, predictor, schema, field, ptr_slot, depth,
                )?;
            }
            continue;
        }

        let val_off = if field.is_optional != FieldOptionalKind::MANDATORY {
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

    // X.691 §19.7–§19.9: Encode present known extension additions & groups.
    if any_ext {
        // SAFETY: `src` points to an initialized struct; checked mode validates every ext field.
        unsafe {
            encode_struct_extensions(writer, predictor, schema, struct_idx, layout, src, depth, false)?;
        }
    }

    Ok(())
}


/// Fast trusted recursive APER `SEQUENCE`/`SET` decoder operating on a raw `dst` buffer.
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
    schema: &AperTableSchema<'_>,
    struct_idx: u32,
    dst: *mut u8,
    depth: usize,
) -> Result<(), CodecError> {
    if depth >= MAX_NESTING_DEPTH as usize {
        return Err(CodecError::DepthExceeded);
    }
    debug_assert!((struct_idx as usize) < schema.structs.len());
    // SAFETY: Caller guarantees `struct_idx < schema.structs.len()`.
    let layout = unsafe { schema.structs.get_unchecked(struct_idx as usize) };
    let struct_size = layout.struct_size as usize;
    let start = layout.fields_start as usize;
    let end = start + layout.field_count as usize;
    debug_assert!(end <= schema.fields.len());
    // SAFETY: Caller guarantees `fields_start..fields_start + field_count` is in bounds.
    let fields = unsafe { schema.fields.get_unchecked(start..end) };

    debug_assert!(layout.type_id.index() < schema.ir.aper_types.len());
    // SAFETY: Caller guarantees `layout.type_id` is a valid non-alias `AperTypeDesc` index.
    let type_desc = unsafe { schema.ir.aper_types.get_unchecked(layout.type_id.index()) };
    debug_assert!(type_desc.type_kind() != Some(TypeKind::Alias));
    let opt_count = if type_desc.preamble_bits != PREAMBLE_BITS_OVERFLOW {
        type_desc.preamble_bits as usize
    } else {
        fields
            .iter()
            .filter(|f| FieldOptionalKind::has_preamble_bit(f.is_optional))
            .count()
    };

    // X.691 §19.1 + §19.2: Fuse extension marker bit + root preamble (`1..=63` bits) into one read.
    let is_ext = type_desc.is_extensible();
    let (has_extensions, fused_bitmap) = if is_ext && (1..=63).contains(&opt_count) {
        let hdr = reader.read_bits((opt_count + 1) as u32)?;
        ((hdr >> opt_count) != 0, hdr & ((1u64 << opt_count) - 1))
    } else {
        let has_ext = if is_ext { decode_bool(reader)? } else { false };
        let bm = if opt_count > 0 && opt_count <= 64 {
            reader.read_bits(opt_count as u32)?
        } else {
            0
        };
        (has_ext, bm)
    };

    if opt_count == 0 {
        // Fast path 1: All-mandatory struct — zero preamble checks!
        for field in fields {
            let field_off = field.offset as usize;
            if field.is_optional == FieldOptionalKind::MANDATORY_ARENA_REF {
                // SAFETY: Caller guarantees `dst.add(field_off)` is aligned and writable for `&'a V`.
                unsafe {
                    decode_arena_ref_value::<true>(
                        reader,
                        arena,
                        schema,
                        field,
                        dst.add(field_off),
                        depth,
                    )?;
                }
            } else {
                // SAFETY: Caller guarantees `field_off` is aligned and in bounds of `dst`.
                unsafe {
                    decode_field_trusted(
                        reader,
                        arena,
                        schema,
                        field,
                        dst,
                        struct_size,
                        field_off,
                        depth,
                    )?;
                }
            }
        }
    } else if opt_count <= 64 {
        let bitmap = fused_bitmap;
        if bitmap == 0 {
            if opt_count == fields.len() {
                // Fast path 2a: All fields optional & all absent — write `None` tags/null pointers only!
                for field in fields {
                    // SAFETY: Caller guarantees `field.offset` is valid for `AsnOpt` or `Option<&V>`.
                    unsafe {
                        write_optional_none_unchecked(dst, field);
                    }
                }
            } else {
                // Fast path 2b: Mixed mandatory + optional, all optionals absent.
                for field in fields {
                    let field_off = field.offset as usize;
                    if FieldOptionalKind::has_preamble_bit(field.is_optional) {
                        // SAFETY: Caller guarantees `field_off` is valid for `AsnOpt` or `Option<&V>`.
                        unsafe {
                            write_optional_none_unchecked(dst, field);
                        }
                    } else if field.is_optional == FieldOptionalKind::MANDATORY_ARENA_REF {
                        // SAFETY: Caller guarantees `dst.add(field_off)` is aligned and writable for `&'a V`.
                        unsafe {
                            decode_arena_ref_value::<true>(
                                reader,
                                arena,
                                schema,
                                field,
                                dst.add(field_off),
                                depth,
                            )?;
                        }
                    } else {
                        // SAFETY: `field_off` is aligned and in bounds for this mandatory field.
                        unsafe {
                            decode_field_trusted(
                                reader,
                                arena,
                                schema,
                                field,
                                dst,
                                struct_size,
                                field_off,
                                depth,
                            )?;
                        }
                    }
                }
            }
        } else {
            let mut bit_mask = 1u64 << (opt_count - 1);
            for field in fields {
                let field_off = field.offset as usize;
                if FieldOptionalKind::has_preamble_bit(field.is_optional) {
                    let present = (bitmap & bit_mask) != 0;
                    bit_mask >>= 1;
                    if !present {
                        // SAFETY: Caller guarantees `field_off` is valid for `AsnOpt` or `Option<&V>`.
                        unsafe {
                            write_optional_none_unchecked(dst, field);
                        }
                        continue;
                    }
                    if field.is_optional == FieldOptionalKind::OPT_ARENA_REF {
                        // SAFETY: Caller guarantees `dst.add(field_off)` is aligned and writable for `Option<&'a V>`.
                        unsafe {
                            decode_arena_ref_value::<true>(
                                reader,
                                arena,
                                schema,
                                field,
                                dst.add(field_off),
                                depth,
                            )?;
                        }
                        continue;
                    }
                    let val_off = field_off + field.opt_value_offset as usize;
                    // SAFETY: `val_off` is aligned and in bounds for the inner payload; writing
                    // `1u8` after decode completes `AsnOpt::Some(v)`.
                    unsafe {
                        decode_field_trusted(
                            reader,
                            arena,
                            schema,
                            field,
                            dst,
                            struct_size,
                            val_off,
                            depth,
                        )?;
                        dst.add(field_off).write(1u8);
                    }
                } else if field.is_optional == FieldOptionalKind::MANDATORY_ARENA_REF {
                    // SAFETY: Caller guarantees `dst.add(field_off)` is aligned and writable for `&'a V`.
                    unsafe {
                        decode_arena_ref_value::<true>(
                            reader,
                            arena,
                            schema,
                            field,
                            dst.add(field_off),
                            depth,
                        )?;
                    }
                } else {
                    // SAFETY: `field_off` is aligned and in bounds for this mandatory field.
                    unsafe {
                        decode_field_trusted(
                            reader,
                            arena,
                            schema,
                            field,
                            dst,
                            struct_size,
                            field_off,
                            depth,
                        )?;
                    }
                }
            }
        }
    } else {
        // Large preamble (> 64 optional fields): stack buffer up to 512 bits, arena fallback above.
        let byte_len = opt_count.div_ceil(8);
        let mut stack_buf = [0u8; 64];
        let target: &mut [u8] = if byte_len <= stack_buf.len() {
            &mut stack_buf[..byte_len]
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
        let mut opt_idx = 0usize;
        for field in fields {
            let field_off = field.offset as usize;
            if FieldOptionalKind::has_preamble_bit(field.is_optional) {
                // SAFETY: `opt_idx < opt_count` implies `opt_idx >> 3 < byte_len`.
                let b = unsafe { *target.get_unchecked(opt_idx >> 3) };
                let present = ((b >> (7 - (opt_idx & 7))) & 1) != 0;
                opt_idx += 1;
                if !present {
                    // SAFETY: Caller guarantees `field_off` is valid for `AsnOpt` or `Option<&V>`.
                    unsafe {
                        write_optional_none_unchecked(dst, field);
                    }
                    continue;
                }
                if field.is_optional == FieldOptionalKind::OPT_ARENA_REF {
                    // SAFETY: Caller guarantees `dst.add(field_off)` is aligned and writable for `Option<&'a V>`.
                    unsafe {
                        decode_arena_ref_value::<true>(
                            reader,
                            arena,
                            schema,
                            field,
                            dst.add(field_off),
                            depth,
                        )?;
                    }
                    continue;
                }
                let val_off = field_off + field.opt_value_offset as usize;
                // SAFETY: `val_off` is aligned and in bounds for the inner payload.
                unsafe {
                    decode_field_trusted(
                        reader,
                        arena,
                        schema,
                        field,
                        dst,
                        struct_size,
                        val_off,
                        depth,
                    )?;
                    dst.add(field_off).write(1u8);
                }
            } else if field.is_optional == FieldOptionalKind::MANDATORY_ARENA_REF {
                // SAFETY: Caller guarantees `dst.add(field_off)` is aligned and writable for `&'a V`.
                unsafe {
                    decode_arena_ref_value::<true>(
                        reader,
                        arena,
                        schema,
                        field,
                        dst.add(field_off),
                        depth,
                    )?;
                }
            } else {
                // SAFETY: `field_off` is aligned and in bounds for this mandatory field.
                unsafe {
                    decode_field_trusted(
                        reader,
                        arena,
                        schema,
                        field,
                        dst,
                        struct_size,
                        field_off,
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

/// Fast trusted recursive APER `SEQUENCE`/`SET` encoder operating on a raw `src` pointer.
///
/// # Safety
/// - `src` must point to an initialized `#[repr(C)]` struct matching `schema.structs[struct_idx]`.
/// - `schema.structs[struct_idx]` and all transitively referenced descriptors must be in bounds
///   and match the exact `#[repr(C)]` layout of the struct at `src`.
pub unsafe fn encode_struct_from_trusted(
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
    debug_assert!((struct_idx as usize) < schema.structs.len());
    // SAFETY: Caller guarantees `struct_idx < schema.structs.len()`.
    let layout = unsafe { schema.structs.get_unchecked(struct_idx as usize) };
    let struct_size = layout.struct_size as usize;
    let start = layout.fields_start as usize;
    let end = start + layout.field_count as usize;
    debug_assert!(end <= schema.fields.len());
    // SAFETY: Caller guarantees `fields_start..fields_start + field_count` is in bounds.
    let fields = unsafe { schema.fields.get_unchecked(start..end) };

    debug_assert!(layout.type_id.index() < schema.ir.aper_types.len());
    // SAFETY: Caller guarantees `layout.type_id` is a valid non-alias `AperTypeDesc` index.
    let type_desc = unsafe { schema.ir.aper_types.get_unchecked(layout.type_id.index()) };
    debug_assert!(type_desc.type_kind() != Some(TypeKind::Alias));
    let opt_count = if type_desc.preamble_bits != PREAMBLE_BITS_OVERFLOW {
        type_desc.preamble_bits as usize
    } else {
        fields
            .iter()
            .filter(|f| FieldOptionalKind::has_preamble_bit(f.is_optional))
            .count()
    };

    // X.691 §19.1: Check known extension additions (if any) before emitting extension marker.
    let any_ext = if layout.ext_desc_idx != NO_EXT_DESC {
        // SAFETY: Caller guarantees `layout.ext_desc_idx` and all extension fields match `src`.
        unsafe { scan_struct_extensions_trusted(schema, layout, src) }
    } else {
        false
    };
    let is_ext = type_desc.is_extensible();

    if opt_count == 0 {
        if is_ext {
            encode_bool(writer, any_ext)?;
        }
        // Fast path 1: All-mandatory struct — zero preamble pass!
        for field in fields {
            let field_off = field.offset as usize;
            if field.is_optional == FieldOptionalKind::MANDATORY_ARENA_REF {
                // SAFETY: Caller guarantees `src.add(field_off)` holds an initialized `&V`.
                unsafe {
                    encode_arena_ref_value::<true>(
                        writer,
                        predictor,
                        schema,
                        field,
                        src.add(field_off),
                        depth,
                    )?;
                }
            } else {
                // SAFETY: Caller guarantees `field_off` points to an initialized field in `src`.
                unsafe {
                    encode_field_trusted(
                        writer,
                        predictor,
                        schema,
                        field,
                        src,
                        struct_size,
                        field_off,
                        depth,
                    )?;
                }
            }
        }
    } else if opt_count <= 64 {
        let mut bitmap = 0u64;
        if opt_count == fields.len() {
            for field in fields {
                // SAFETY: Caller guarantees `field` matches `AsnOpt` or `Option<&V>` in `src`.
                let present = unsafe { read_optional_present_unchecked(src, field) };
                bitmap = (bitmap << 1) | (present as u64);
            }
            if is_ext && opt_count <= 63 {
                let hdr = (u64::from(any_ext) << opt_count) | bitmap;
                writer.write_bits(hdr, (opt_count + 1) as u32)?;
            } else {
                if is_ext {
                    encode_bool(writer, any_ext)?;
                }
                writer.write_bits(bitmap, opt_count as u32)?;
            }
            if bitmap != 0 {
                // Sparse jump via `leading_zeros` for all-optional structs.
                let mut rem = bitmap << (64 - opt_count);
                while rem != 0 {
                    let idx = rem.leading_zeros() as usize;
                    rem &= !(1u64 << (63 - idx));
                    // SAFETY: `idx < opt_count == fields.len()`.
                    let field = unsafe { fields.get_unchecked(idx) };
                    let field_off = field.offset as usize;
                    if field.is_optional == FieldOptionalKind::OPT_ARENA_REF {
                        // SAFETY: Bit was set, so `src.add(field_off)` holds a non-null `&V`.
                        unsafe {
                            encode_arena_ref_value::<true>(
                                writer,
                                predictor,
                                schema,
                                field,
                                src.add(field_off),
                                depth,
                            )?;
                        }
                    } else {
                        let val_off = field_off + (field.opt_value_offset as usize);
                        // SAFETY: Bit was set, so `AsnOpt::Some(v)` payload at `val_off` is initialized.
                        unsafe {
                            encode_field_trusted(
                                writer,
                                predictor,
                                schema,
                                field,
                                src,
                                struct_size,
                                val_off,
                                depth,
                            )?;
                        }
                    }
                }
            }
        } else {
            for field in fields {
                if FieldOptionalKind::has_preamble_bit(field.is_optional) {
                    // SAFETY: Caller guarantees `field` matches `AsnOpt` or `Option<&V>` in `src`.
                    let present = unsafe { read_optional_present_unchecked(src, field) };
                    bitmap = (bitmap << 1) | (present as u64);
                }
            }
            if is_ext && opt_count <= 63 {
                let hdr = (u64::from(any_ext) << opt_count) | bitmap;
                writer.write_bits(hdr, (opt_count + 1) as u32)?;
            } else {
                if is_ext {
                    encode_bool(writer, any_ext)?;
                }
                writer.write_bits(bitmap, opt_count as u32)?;
            }
            if bitmap == 0 {
                for field in fields {
                    if !FieldOptionalKind::has_preamble_bit(field.is_optional) {
                        let field_off = field.offset as usize;
                        if field.is_optional == FieldOptionalKind::MANDATORY_ARENA_REF {
                            // SAFETY: Mandatory arena-ref field at `field_off` is initialized.
                            unsafe {
                                encode_arena_ref_value::<true>(
                                    writer,
                                    predictor,
                                    schema,
                                    field,
                                    src.add(field_off),
                                    depth,
                                )?;
                            }
                        } else {
                            // SAFETY: Mandatory field at `field_off` is initialized.
                            unsafe {
                                encode_field_trusted(
                                    writer,
                                    predictor,
                                    schema,
                                    field,
                                    src,
                                    struct_size,
                                    field_off,
                                    depth,
                                )?;
                            }
                        }
                    }
                }
            } else {
                let mut bit_mask = 1u64 << (opt_count - 1);
                for field in fields {
                    let field_off = field.offset as usize;
                    if FieldOptionalKind::has_preamble_bit(field.is_optional) {
                        let present = (bitmap & bit_mask) != 0;
                        bit_mask >>= 1;
                        if !present {
                            continue;
                        }
                        if field.is_optional == FieldOptionalKind::OPT_ARENA_REF {
                            // SAFETY: `present` guarantees `src.add(field_off)` holds a non-null `&V`.
                            unsafe {
                                encode_arena_ref_value::<true>(
                                    writer,
                                    predictor,
                                    schema,
                                    field,
                                    src.add(field_off),
                                    depth,
                                )?;
                            }
                            continue;
                        }
                        let val_off = field_off + field.opt_value_offset as usize;
                        // SAFETY: `present` guarantees payload at `val_off` is initialized.
                        unsafe {
                            encode_field_trusted(
                                writer,
                                predictor,
                                schema,
                                field,
                                src,
                                struct_size,
                                val_off,
                                depth,
                            )?;
                        }
                    } else if field.is_optional == FieldOptionalKind::MANDATORY_ARENA_REF {
                        // SAFETY: Mandatory arena-ref field at `field_off` is initialized.
                        unsafe {
                            encode_arena_ref_value::<true>(
                                writer,
                                predictor,
                                schema,
                                field,
                                src.add(field_off),
                                depth,
                            )?;
                        }
                    } else {
                        // SAFETY: Mandatory field at `field_off` is initialized.
                        unsafe {
                            encode_field_trusted(
                                writer,
                                predictor,
                                schema,
                                field,
                                src,
                                struct_size,
                                field_off,
                                depth,
                            )?;
                        }
                    }
                }
            }
        }
    } else {
        if is_ext {
            encode_bool(writer, any_ext)?;
        }
        for field in fields {
            if FieldOptionalKind::has_preamble_bit(field.is_optional) {
                // SAFETY: Caller guarantees `field` matches `AsnOpt` or `Option<&V>` in `src`.
                let present = unsafe { read_optional_present_unchecked(src, field) };
                writer.write_bit(present)?;
            }
        }
        for field in fields {
            let field_off = field.offset as usize;
            if FieldOptionalKind::has_preamble_bit(field.is_optional) {
                // SAFETY: Caller guarantees `field` matches `AsnOpt` or `Option<&V>` in `src`.
                let present = unsafe { read_optional_present_unchecked(src, field) };
                if !present {
                    continue;
                }
                if field.is_optional == FieldOptionalKind::OPT_ARENA_REF {
                    // SAFETY: `present` guarantees `src.add(field_off)` holds a non-null `&V`.
                    unsafe {
                        encode_arena_ref_value::<true>(
                            writer,
                            predictor,
                            schema,
                            field,
                            src.add(field_off),
                            depth,
                        )?;
                    }
                    continue;
                }
                let val_off = field_off + field.opt_value_offset as usize;
                // SAFETY: Field at `val_off` is initialized.
                unsafe {
                    encode_field_trusted(
                        writer,
                        predictor,
                        schema,
                        field,
                        src,
                        struct_size,
                        val_off,
                        depth,
                    )?;
                }
            } else if field.is_optional == FieldOptionalKind::MANDATORY_ARENA_REF {
                // SAFETY: Mandatory arena-ref field at `field_off` is initialized.
                unsafe {
                    encode_arena_ref_value::<true>(
                        writer,
                        predictor,
                        schema,
                        field,
                        src.add(field_off),
                        depth,
                    )?;
                }
            } else {
                // SAFETY: Field at `field_off` is initialized.
                unsafe {
                    encode_field_trusted(
                        writer,
                        predictor,
                        schema,
                        field,
                        src,
                        struct_size,
                        field_off,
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

