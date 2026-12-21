#![allow(unused_imports)]
use core::mem::{self, MaybeUninit};
use core::ptr;
use core::slice;

use vasn_ir::{
    AlphabetId, IrTables, NO_PAYLOAD, TypeId, TypeKind, UperRegime, UperTypeDesc, WideRangeId,
};
use vasn_simd::ops::bit_bool;
use vasn_simd::ops::ioc_u16::find_u16_sorted;
use vasn_simd::{
    AsnOpt, BitReader, BitSlice, BitWriter, BumpArena, CodecError, MAX_NESTING_DEPTH,
    OpenTypeLenPredictor,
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

/// Decodes a table-mode `#[repr(C)]` UPER `SEQUENCE` struct `T`.
///
/// Validates `size_of::<T>()` and `align_of::<T>()` against `schema.structs[struct_idx]`,
/// validates every field offset, alignment, and bounds before writing, handles root preamble
/// bitmaps, `AsnOpt<F>` optional fields, nested table-mode structs, custom callbacks, and skipping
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
/// encodes the optional extension marker (`0` for root-only table-mode structs), root preamble
/// bitmap, mandatory and present optional fields, nested table-mode structs, and custom callbacks.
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

/// Fast trusted table-mode `#[repr(C)]` UPER `SEQUENCE` decoder for compiler-verified schemas.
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

/// Fast trusted table-mode `#[repr(C)]` UPER `SEQUENCE` encoder for compiler-verified schemas.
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
        if field.is_unit_enum_run() {
            let k = field.aux_idx as usize;
            if opt_idx + k > preamble_bits {
                return Err(CodecError::InvalidLayout);
            }
            let run_bits = if preamble_bits <= 64 {
                small_bitmap >> (preamble_bits - opt_idx - k)
            } else {
                let mut acc = 0u64;
                for bi in 0..k {
                    let pos = opt_idx + bi;
                    let b = large_bitmap[pos >> 3];
                    acc = (acc << 1) | (((b >> (7 - (pos & 7))) & 1) as u64);
                }
                acc
            };
            opt_idx += k;
            // SAFETY: `validate_field_offsets` proved `present_off + 2 * k <= struct_size`.
            unsafe {
                bit_bool::unpack_bits_to_opt_u8(run_bits, base.add(present_off), k);
            }
            continue;
        }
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


/// Low-level recursive table-mode `SEQUENCE` encoder operating on a raw `src` struct pointer.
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
        if field.is_unit_enum_run() {
            let k = field.aux_idx as usize;
            // SAFETY: `validate_field_offsets` proved `present_off + 2 * k <= struct_size`.
            let run_bits = unsafe { bit_bool::pack_opt_u8_to_bits(base.add(present_off), k) };
            writer.write_bits(run_bits, k as u32)?;
            opt_count += k;
        } else if field.has_preamble_bit() {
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
        if field.is_unit_enum_run() {
            // X.691 §14.2: 1-variant ENUMERATED encodes 0 payload bits.
            continue;
        }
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
    // Single-check sibling tail-call for structs containing root or extension `UnitEnumRun`
    // entries: keeps the pure-scalar hot path free of AVX2 `ymm` spills and extra calls.
    if (layout.flags
        & (StructLayoutFlags::HAS_UNIT_ENUM_RUN | StructLayoutFlags::HAS_EXT_UNIT_ENUM_RUN))
        != 0
    {
        // SAFETY: Forwarded from caller's invariant.
        return unsafe {
            decode_struct_unit_enum_run_trusted(reader, arena, schema, struct_idx, dst, depth)
        };
    }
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
        // SAFETY: Caller guarantees `fields` and `dst` match `layout`.
        unsafe {
            decode_struct_root_large_preamble_trusted(
                reader,
                arena,
                schema,
                fields,
                preamble_bits,
                dst,
                depth,
            )?;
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

/// Sibling tail-call decoder for structs containing root or extension `UnitEnumRun` entries.
///
/// # Safety
/// Caller guarantees `struct_idx`, `layout`, and `dst` satisfy `decode_struct_into_trusted`'s contract.
#[cold]
#[inline(never)]
unsafe fn decode_struct_unit_enum_run_trusted<'a>(
    reader: &mut BitReader<'a>,
    arena: &mut BumpArena<'a>,
    schema: &UperTableSchema<'_>,
    struct_idx: usize,
    dst: *mut u8,
    depth: usize,
) -> Result<(), CodecError> {
    // SAFETY: Caller guarantees `struct_idx < schema.structs.len()`.
    let layout = unsafe { schema.structs.get_unchecked(struct_idx) };
    let start = layout.fields_start as usize;
    let end = start + layout.root_field_count as usize;
    // SAFETY: Caller guarantees `fields_start..fields_start + root_field_count` is in bounds.
    let fields = unsafe { schema.fields.get_unchecked(start..end) };

    let has_extensions = if layout.is_extensible() {
        reader.read_bit()?
    } else {
        false
    };

    let preamble_bits = layout.preamble_bits as usize;
    if preamble_bits == 0 {
        for field in fields {
            // SAFETY: Mandatory field at `field.byte_offset` is aligned and writable.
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
        if layout.has_unit_enum_run() && fields.len() == 1 {
            // Ultra-fast path: entire root SEQUENCE is a single contiguous UnitEnumRun!
            // SAFETY: `fields.len() == 1` and `fields[0]` is a `UnitEnumRun` covering `preamble_bits` slots.
            unsafe {
                let f0 = fields.get_unchecked(0);
                bit_bool::unpack_bits_to_opt_u8(bitmap, dst.add(f0.byte_offset as usize), preamble_bits);
            }
        } else if bitmap == 0 {
            for field in fields {
                let base_off = field.byte_offset as usize;
                if field.is_unit_enum_run() {
                    // SAFETY: Caller guarantees `base_off` spans `2 * aux_idx` writable bytes.
                    unsafe {
                        ptr::write_bytes(dst.add(base_off), 0u8, (field.aux_idx as usize) * 2);
                    }
                } else if field.has_preamble_bit() {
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
        } else {
            let mut rem_bits = preamble_bits;
            for field in fields {
                let base_off = field.byte_offset as usize;
                if field.is_unit_enum_run() {
                    let k = field.aux_idx as usize;
                    rem_bits -= k;
                    // SAFETY: Caller guarantees `base_off` spans `2 * k` writable bytes (`AsnOpt<UnitEnum>`).
                    unsafe {
                        bit_bool::unpack_bits_to_opt_u8(bitmap >> rem_bits, dst.add(base_off), k);
                    }
                } else if field.has_preamble_bit() {
                    rem_bits -= 1;
                    let is_present = ((bitmap >> rem_bits) & 1) != 0;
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
    } else {
        // SAFETY: Caller guarantees `fields` and `dst` match `layout`.
        unsafe {
            decode_struct_root_large_preamble_trusted(
                reader,
                arena,
                schema,
                fields,
                preamble_bits,
                dst,
                depth,
            )?;
        }
    }

    if layout.ext_desc_idx != NO_EXT_DESC {
        // SAFETY: Caller guarantees `layout.ext_desc_idx` and all extension field layouts match `dst`.
        unsafe {
            decode_struct_extensions_unit_enum_run_trusted(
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

/// Outlined large-preamble (`> 64` bits) root decoder so `[0u8; 64]` stack buffer stays off the hot path.
///
/// # Safety
/// Caller guarantees `fields` and `dst` match the target `StructLayout`.
#[cold]
#[inline(never)]
#[allow(clippy::too_many_arguments)]
unsafe fn decode_struct_root_large_preamble_trusted<'a>(
    reader: &mut BitReader<'a>,
    arena: &mut BumpArena<'a>,
    schema: &UperTableSchema<'_>,
    fields: &[FieldLayoutEntry],
    preamble_bits: usize,
    dst: *mut u8,
    depth: usize,
) -> Result<(), CodecError> {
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
        if field.is_unit_enum_run() {
            let k = field.aux_idx as usize;
            let mut acc = 0u64;
            for bi in 0..k {
                let pos = opt_idx + bi;
                // SAFETY: `pos < preamble_bits` implies `pos >> 3 < byte_len`.
                let b = unsafe { *buf.get_unchecked(pos >> 3) };
                acc = (acc << 1) | (((b >> (7 - (pos & 7))) & 1) as u64);
            }
            opt_idx += k;
            // SAFETY: Caller guarantees `base_off` spans `2 * k` writable bytes.
            unsafe {
                bit_bool::unpack_bits_to_opt_u8(acc, dst.add(base_off), k);
            }
        } else if field.has_preamble_bit() {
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
    // Single-check sibling tail-call for structs containing root or extension `UnitEnumRun`
    // entries: keeps the pure-scalar hot path free of extra calls and prologue stack spills.
    if (layout.flags
        & (StructLayoutFlags::HAS_UNIT_ENUM_RUN | StructLayoutFlags::HAS_EXT_UNIT_ENUM_RUN))
        != 0
    {
        // SAFETY: Forwarded from caller's invariant.
        return unsafe {
            encode_struct_unit_enum_run_trusted(writer, predictor, schema, struct_idx, src, depth)
        };
    }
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
        if preamble_bits == fields.len() {
            // Pass 1 (all-optional): build bitmap in tight loop without `has_preamble_bit` check.
            let mut bitmap = 0u64;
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
            let mut bitmap = 0u64;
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
        // SAFETY: Caller guarantees `fields` and `src` match `layout`.
        unsafe {
            encode_struct_root_large_preamble_trusted(
                writer,
                predictor,
                schema,
                fields,
                src,
                depth,
            )?;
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

/// Sibling tail-call encoder for structs containing root or extension `UnitEnumRun` entries.
///
/// # Safety
/// Caller guarantees `struct_idx`, `layout`, and `src` satisfy `encode_struct_from_trusted`'s contract.
#[cold]
#[inline(never)]
unsafe fn encode_struct_unit_enum_run_trusted(
    writer: &mut BitWriter<'_>,
    predictor: &mut OpenTypeLenPredictor,
    schema: &UperTableSchema<'_>,
    struct_idx: usize,
    src: *const u8,
    depth: usize,
) -> Result<(), CodecError> {
    // SAFETY: Caller guarantees `struct_idx < schema.structs.len()`.
    let layout = unsafe { schema.structs.get_unchecked(struct_idx) };
    let start = layout.fields_start as usize;
    let end = start + layout.root_field_count as usize;
    // SAFETY: Caller guarantees `fields_start..fields_start + root_field_count` is in bounds.
    let fields = unsafe { schema.fields.get_unchecked(start..end) };

    let any_ext = if layout.ext_desc_idx != NO_EXT_DESC {
        // SAFETY: Caller guarantees `layout.ext_desc_idx` and all extension fields match `src`.
        unsafe { scan_struct_extensions_unit_enum_run_trusted(schema, layout, src) }
    } else {
        false
    };
    if layout.is_extensible() {
        writer.write_bit(any_ext)?;
    }

    let preamble_bits = layout.preamble_bits as usize;
    if preamble_bits == 0 {
        for field in fields {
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
    } else if preamble_bits <= 64 {
        if layout.has_unit_enum_run() && fields.len() == 1 {
            // Ultra-fast path: entire root SEQUENCE is a single contiguous UnitEnumRun!
            // SAFETY: `fields.len() == 1` and `fields[0]` is a `UnitEnumRun` covering `preamble_bits` slots.
            let bitmap = unsafe {
                let f0 = fields.get_unchecked(0);
                bit_bool::pack_opt_u8_to_bits(src.add(f0.byte_offset as usize), preamble_bits)
            };
            writer.write_bits(bitmap, preamble_bits as u32)?;
        } else {
            let mut bitmap = 0u64;
            for field in fields {
                if field.is_unit_enum_run() {
                    let k = field.aux_idx as usize;
                    // SAFETY: Caller guarantees `field.byte_offset` spans `2 * k` `AsnOpt<UnitEnum>` slots.
                    let run_bits = unsafe {
                        bit_bool::pack_opt_u8_to_bits(src.add(field.byte_offset as usize), k)
                    };
                    bitmap = if k == 64 {
                        run_bits
                    } else {
                        (bitmap << k) | run_bits
                    };
                } else if field.has_preamble_bit() {
                    // SAFETY: `field.byte_offset` points to `AsnOpt`'s `0u8`/`1u8` discriminant byte.
                    let present = unsafe { *src.add(field.byte_offset as usize) != 0 };
                    bitmap = (bitmap << 1) | (present as u64);
                }
            }
            writer.write_bits(bitmap, preamble_bits as u32)?;
            if bitmap == 0 {
                for field in fields {
                    if !field.is_unit_enum_run() && !field.has_preamble_bit() {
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
                let mut rem_bits = preamble_bits;
                for field in fields {
                    if field.is_unit_enum_run() {
                        rem_bits -= field.aux_idx as usize;
                        continue;
                    }
                    let base_off = field.byte_offset as usize;
                    if field.has_preamble_bit() {
                        rem_bits -= 1;
                        if ((bitmap >> rem_bits) & 1) == 0 {
                            continue;
                        }
                        let val_off = base_off + field.value_rel_offset as usize;
                        // SAFETY: Bit was set, so payload at `val_off` is initialized.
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
        // SAFETY: Caller guarantees `fields` and `src` match `layout`.
        unsafe {
            encode_struct_root_large_preamble_trusted(
                writer,
                predictor,
                schema,
                fields,
                src,
                depth,
            )?;
        }
    }

    if any_ext {
        // SAFETY: Caller guarantees `layout.ext_desc_idx` and all extension fields match `src`.
        unsafe {
            encode_struct_extensions(writer, predictor, schema, struct_idx, layout, src, depth, true)?;
        }
    }
    Ok(())
}

/// Outlined large-preamble (`> 64` bits) root encoder.
///
/// # Safety
/// Caller guarantees `fields` and `src` match the target `StructLayout`.
#[cold]
#[inline(never)]
unsafe fn encode_struct_root_large_preamble_trusted(
    writer: &mut BitWriter<'_>,
    predictor: &mut OpenTypeLenPredictor,
    schema: &UperTableSchema<'_>,
    fields: &[FieldLayoutEntry],
    src: *const u8,
    depth: usize,
) -> Result<(), CodecError> {
    for field in fields {
        if field.is_unit_enum_run() {
            let k = field.aux_idx as usize;
            // SAFETY: Caller guarantees `field.byte_offset` spans `2 * k` `AsnOpt<UnitEnum>` slots.
            let run_bits = unsafe {
                bit_bool::pack_opt_u8_to_bits(src.add(field.byte_offset as usize), k)
            };
            writer.write_bits(run_bits, k as u32)?;
        } else if field.has_preamble_bit() {
            // SAFETY: `field.byte_offset` points to `AsnOpt`'s `0u8`/`1u8` discriminant byte.
            let present = unsafe { *src.add(field.byte_offset as usize) != 0 };
            writer.write_bit(present)?;
        }
    }
    for field in fields {
        if field.is_unit_enum_run() {
            continue;
        }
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
    Ok(())
}

