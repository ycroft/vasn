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
use super::fields_fast::*;
use super::fields_ir::*;
use super::schema::*;

/// Reads an unaligned APER bitmap of `bit_count` bits into `small: u64` (`<= 64`) or `stack_buf`/arena.
#[inline]
pub(super) fn read_aper_bitmap<'a>(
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

/// Tests bit `idx` (`0`-indexed MSB-first) inside a bitmap read by [`read_aper_bitmap`].
#[inline(always)]
pub(super) fn bitmap_bit_is_set(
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

/// Checked APER `SEQUENCE` known extension addition decoder (X.691 §19.6–§19.9).
///
/// # Safety
/// `dst` must point to `layout.struct_size` writable bytes valid for `'a`.
pub(super) unsafe fn decode_struct_extensions_checked<'a>(
    reader: &mut BitReader<'a>,
    arena: &mut BumpArena<'a>,
    schema: &AperTableSchema<'_>,
    layout: &StructLayout,
    dst: *mut u8,
    has_extensions: bool,
    depth: usize,
) -> Result<(), CodecError> {
    let struct_size = layout.struct_size as usize;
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
            validate_field_offsets(item_fields, struct_size)?;
            for field in item_fields {
                if field.is_optional == FieldOptionalKind::MANDATORY {
                    return Err(CodecError::InvalidLayout);
                }
                // SAFETY: `validate_field_offsets` proved `field.offset < struct_size`.
                let p = unsafe { checked_mut_ptr(dst, struct_size, field.offset as usize, 1, 1)? };
                // SAFETY: `p` is within `dst..dst + struct_size`.
                unsafe { p.write(0u8) };
            }
        }
        return Ok(());
    }

    let ext_n = match decode_normally_small_length(reader)? {
        UnconstrainedLen::Complete(n) => n,
        UnconstrainedLen::Fragment(_) => return Err(CodecError::InvalidFragmentation),
    };
    let mut ext_stack = [0u8; 64];
    let (ext_small, ext_arena, _) = read_aper_bitmap(reader, arena, ext_n, &mut ext_stack)?;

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
        validate_field_offsets(item_fields, struct_size)?;

        let is_present = idx < ext_n && bitmap_bit_is_set(ext_n, ext_small, &ext_stack, ext_arena, idx);
        if !is_present {
            for field in item_fields {
                if field.is_optional == FieldOptionalKind::MANDATORY {
                    return Err(CodecError::InvalidLayout);
                }
                // SAFETY: `validate_field_offsets` proved `field.offset < struct_size`.
                let p = unsafe { checked_mut_ptr(dst, struct_size, field.offset as usize, 1, 1)? };
                // SAFETY: `p` is within `dst..dst + struct_size`.
                unsafe { p.write(0u8) };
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
            if field.is_optional == FieldOptionalKind::MANDATORY {
                return Err(CodecError::InvalidLayout);
            }
            let present_off = field.offset as usize;
            let val_off = present_off + field.opt_value_offset as usize;
            let skind = FieldStorageKind::try_from_u8(field.storage_kind)
                .ok_or(CodecError::InvalidLayout)?;
            // SAFETY: `dst` spans `struct_size` writable bytes; `decode_field_value` checks bounds/align.
            unsafe {
                decode_field_value(
                    &mut sub,
                    arena,
                    schema,
                    field,
                    skind,
                    dst,
                    struct_size,
                    val_off,
                    depth,
                )?;
                dst.add(present_off).write(1u8);
            }
        } else {
            let pb = item.preamble_bits as usize;
            let mut grp_stack = [0u8; 64];
            let (grp_small, grp_arena, _) = read_aper_bitmap(&mut sub, arena, pb, &mut grp_stack)?;
            let mut g_opt = 0usize;
            for field in item_fields {
                if field.is_optional == FieldOptionalKind::MANDATORY {
                    return Err(CodecError::InvalidLayout);
                }
                let present_off = field.offset as usize;
                if field.is_optional == FieldOptionalKind::OPTIONAL {
                    if g_opt >= pb {
                        return Err(CodecError::InvalidLayout);
                    }
                    let present = bitmap_bit_is_set(pb, grp_small, &grp_stack, grp_arena, g_opt);
                    g_opt += 1;
                    if !present {
                        // SAFETY: `present_off < struct_size` verified by `validate_field_offsets`.
                        unsafe { dst.add(present_off).write(0u8) };
                        continue;
                    }
                }
                let val_off = present_off + field.opt_value_offset as usize;
                let skind = FieldStorageKind::try_from_u8(field.storage_kind)
                    .ok_or(CodecError::InvalidLayout)?;
                // SAFETY: `dst` spans `struct_size` writable bytes; `decode_field_value` checks bounds/align.
                unsafe {
                    decode_field_value(
                        &mut sub,
                        arena,
                        schema,
                        field,
                        skind,
                        dst,
                        struct_size,
                        val_off,
                        depth,
                    )?;
                    dst.add(present_off).write(1u8);
                }
            }
            if g_opt != pb {
                return Err(CodecError::InvalidLayout);
            }
        }
    }

    for k in item_count..ext_n {
        if bitmap_bit_is_set(ext_n, ext_small, &ext_stack, ext_arena, k) {
            skip_open_type(reader)?;
        }
    }
    Ok(())
}

/// Trusted APER `SEQUENCE` known extension addition decoder (X.691 §19.6–§19.9).
///
/// # Safety
/// Caller guarantees `layout.ext_desc_idx` and all extension field layouts match `dst`.
pub(super) unsafe fn decode_struct_extensions_trusted<'a>(
    reader: &mut BitReader<'a>,
    arena: &mut BumpArena<'a>,
    schema: &AperTableSchema<'_>,
    layout: &StructLayout,
    dst: *mut u8,
    has_extensions: bool,
    depth: usize,
) -> Result<(), CodecError> {
    let struct_size = layout.struct_size as usize;
    debug_assert!((layout.ext_desc_idx as usize) < schema.struct_exts.len());
    // SAFETY: Caller guarantees `layout.ext_desc_idx < schema.struct_exts.len()`.
    let ext_desc = unsafe { schema.struct_exts.get_unchecked(layout.ext_desc_idx as usize) };
    let items_start = ext_desc.items_start as usize;
    let items_end = items_start + ext_desc.item_count as usize;
    debug_assert!(items_end <= schema.ext_items.len());
    // SAFETY: Caller guarantees `items_start..items_end` is in bounds of `ext_items`.
    let items = unsafe { schema.ext_items.get_unchecked(items_start..items_end) };

    if !has_extensions {
        for item in items {
            let fstart = item.fields_start as usize;
            let fend = fstart + item.field_count as usize;
            debug_assert!(fend <= schema.fields.len());
            // SAFETY: Caller guarantees `fstart..fend` is in bounds of `fields`.
            let item_fields = unsafe { schema.fields.get_unchecked(fstart..fend) };
            for field in item_fields {
                // SAFETY: Caller guarantees `field.offset` is the `AsnOpt` discriminant byte.
                unsafe { dst.add(field.offset as usize).write(0u8) };
            }
        }
        return Ok(());
    }

    let ext_n = match decode_normally_small_length(reader)? {
        UnconstrainedLen::Complete(n) => n,
        UnconstrainedLen::Fragment(_) => return Err(CodecError::InvalidFragmentation),
    };
    let mut ext_stack = [0u8; 64];
    let (ext_small, ext_arena, _) = read_aper_bitmap(reader, arena, ext_n, &mut ext_stack)?;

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
                // SAFETY: Caller guarantees `field.offset` is the `AsnOpt` discriminant byte.
                unsafe { dst.add(field.offset as usize).write(0u8) };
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
            let present_off = field.offset as usize;
            let val_off = present_off + field.opt_value_offset as usize;
            // SAFETY: Caller guarantees `val_off` and `present_off` match `AsnOpt<V>` in `dst`.
            unsafe {
                decode_field_trusted(
                    &mut sub,
                    arena,
                    schema,
                    field,
                    dst,
                    struct_size,
                    val_off,
                    depth,
                )?;
                dst.add(present_off).write(1u8);
            }
        } else {
            let pb = item.preamble_bits as usize;
            let mut grp_stack = [0u8; 64];
            let (grp_small, grp_arena, _) = read_aper_bitmap(&mut sub, arena, pb, &mut grp_stack)?;
            let mut g_opt = 0usize;
            for field in item_fields {
                let present_off = field.offset as usize;
                if field.is_optional == FieldOptionalKind::OPTIONAL {
                    let present = bitmap_bit_is_set(pb, grp_small, &grp_stack, grp_arena, g_opt);
                    g_opt += 1;
                    if !present {
                        // SAFETY: `present_off` is the `AsnOpt` discriminant byte.
                        unsafe { dst.add(present_off).write(0u8) };
                        continue;
                    }
                }
                let val_off = present_off + field.opt_value_offset as usize;
                // SAFETY: Caller guarantees `val_off` and `present_off` match `AsnOpt<V>` in `dst`.
                unsafe {
                    decode_field_trusted(
                        &mut sub,
                        arena,
                        schema,
                        field,
                        dst,
                        struct_size,
                        val_off,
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

/// Checked scan for whether any known extension item of `layout` is present in `src`.
///
/// # Safety
/// `src` must point to an initialized struct matching `layout`.
pub(super) unsafe fn scan_struct_extensions_checked(
    schema: &AperTableSchema<'_>,
    layout: &StructLayout,
    src: *const u8,
) -> Result<bool, CodecError> {
    let struct_size = layout.struct_size as usize;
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
        validate_field_offsets(item_fields, struct_size)?;
        for field in item_fields {
            if field.is_optional == FieldOptionalKind::MANDATORY {
                return Err(CodecError::InvalidLayout);
            }
            // SAFETY: `src` spans `struct_size` readable bytes.
            let p = unsafe { checked_const_ptr(src, struct_size, field.offset as usize, 1, 1)? };
            // SAFETY: `p` points to `AsnOpt`'s discriminant byte.
            if unsafe { *p != 0 } {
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
pub(super) unsafe fn scan_struct_extensions_trusted(
    schema: &AperTableSchema<'_>,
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
            // SAFETY: `field.offset` points to `AsnOpt`'s discriminant byte.
            if unsafe { *src.add(field.offset as usize) != 0 } {
                return true;
            }
        }
    }
    false
}

/// Encodes APER known extension additions & `[[ ... ]]` extension addition groups (X.691 §19.6–§19.9).
///
/// # Safety
/// `src` must point to an initialized struct matching `layout`.
#[allow(clippy::too_many_arguments)]
pub(super) unsafe fn encode_struct_extensions(
    writer: &mut BitWriter<'_>,
    predictor: &mut OpenTypeLenPredictor,
    schema: &AperTableSchema<'_>,
    struct_idx: u32,
    layout: &StructLayout,
    src: *const u8,
    depth: usize,
    trusted: bool,
) -> Result<(), CodecError> {
    let struct_size = layout.struct_size as usize;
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
            // SAFETY: Caller guarantees `field.offset` points to `AsnOpt`'s discriminant byte.
            if unsafe { *src.add(field.offset as usize) != 0 } {
                return Ok(true);
            }
        }
        Ok(false)
    };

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
        let pred_id = (struct_idx.wrapping_mul(31) ^ (idx as u32)) & 1023;

        encode_open_type_predicted_dyn(writer, pred_id, predictor, &mut |sub, pred| {
            if !is_group {
                if item_fields.len() != 1 {
                    return Err(CodecError::InvalidLayout);
                }
                let field = &item_fields[0];
                let val_off = (field.offset as usize) + (field.opt_value_offset as usize);
                if trusted {
                    // SAFETY: Item is present so payload at `val_off` is initialized.
                    unsafe {
                        encode_field_trusted(
                            sub,
                            pred,
                            schema,
                            field,
                            src,
                            struct_size,
                            val_off,
                            depth,
                        )
                    }
                } else {
                    let skind = FieldStorageKind::try_from_u8(field.storage_kind)
                        .ok_or(CodecError::InvalidLayout)?;
                    // SAFETY: `src` spans `struct_size` initialized bytes; `encode_field_value` checks bounds/align.
                    unsafe {
                        encode_field_value(
                            sub,
                            pred,
                            schema,
                            field,
                            skind,
                            src,
                            struct_size,
                            val_off,
                            depth,
                        )
                    }
                }
            } else {
                let pb = item.preamble_bits as usize;
                if pb > 0 && pb <= 64 {
                    let mut gp = 0u64;
                    for field in item_fields {
                        if field.is_optional == FieldOptionalKind::OPTIONAL {
                            // SAFETY: `field.offset` points to `AsnOpt`'s discriminant byte.
                            let p = unsafe { *src.add(field.offset as usize) != 0 };
                            gp = (gp << 1) | (p as u64);
                        }
                    }
                    sub.write_bits(gp, pb as u32)?;
                } else if pb > 64 {
                    for field in item_fields {
                        if field.is_optional == FieldOptionalKind::OPTIONAL {
                            // SAFETY: `field.offset` points to `AsnOpt`'s discriminant byte.
                            let p = unsafe { *src.add(field.offset as usize) != 0 };
                            sub.write_bit(p)?;
                        }
                    }
                }
                for field in item_fields {
                    let present_off = field.offset as usize;
                    // SAFETY: `present_off` points to `AsnOpt`'s discriminant byte.
                    let is_set = unsafe { *src.add(present_off) != 0 };
                    if field.is_optional == FieldOptionalKind::OPTIONAL {
                        if !is_set {
                            continue;
                        }
                    } else if !is_set {
                        return Err(CodecError::InvalidConstraint);
                    }
                    let val_off = present_off + (field.opt_value_offset as usize);
                    if trusted {
                        // SAFETY: `is_set == true` guarantees payload at `val_off` is initialized.
                        unsafe {
                            encode_field_trusted(
                                sub,
                                pred,
                                schema,
                                field,
                                src,
                                struct_size,
                                val_off,
                                depth,
                            )?;
                        }
                    } else {
                        let skind = FieldStorageKind::try_from_u8(field.storage_kind)
                            .ok_or(CodecError::InvalidLayout)?;
                        // SAFETY: `is_set == true` and `encode_field_value` checks bounds/align.
                        unsafe {
                            encode_field_value(
                                sub,
                                pred,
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
                }
                Ok(())
            }
        })?;
    }

    Ok(())
}

