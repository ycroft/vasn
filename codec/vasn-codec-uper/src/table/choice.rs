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
use super::fields_fast::*;
use super::fields_ir::*;
use super::schema::*;

/// Decodes a table-mode `#[repr(C, u16)]` UPER `CHOICE` enum `T` (checked).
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

/// Encodes a table-mode `#[repr(C, u16)]` UPER `CHOICE` enum `T` (checked).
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

/// Fast trusted table-mode `#[repr(C, u16)]` UPER `CHOICE` decoder (uses `MaybeUninit::uninit()`).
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

/// Fast trusted table-mode `#[repr(C, u16)]` UPER `CHOICE` encoder.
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
pub(super) fn validate_choice_variant(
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

