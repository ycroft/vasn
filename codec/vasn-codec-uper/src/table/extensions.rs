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
    EnumIndex, KnownMultiplierKind, LengthDeterminant, decode_batch_constrained_u8, decode_batch_constrained_u16,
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
use super::sequence::{
    decode_opt_present_slot, encode_opt_present_slot, read_opt_present_unchecked,
    write_opt_none_unchecked,
};

/// Reads a UPER bitmap of `bit_count` bits into either `small: u64` (`<= 64`) or `large_buf`.
#[inline]
pub(super) fn read_uper_bitmap<'a>(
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

/// Checked `SEQUENCE` known extension addition decoder (X.691 §19.6–§19.9).
///
/// # Safety
/// `base` must point to `layout.struct_size` writable bytes valid for `'a`.
pub(super) unsafe fn decode_struct_extensions_checked<'a>(
    reader: &mut BitReader<'a>,
    arena: &mut BumpArena<'a>,
    schema: &UperTableSchema<'_>,
    layout: &StructLayout,
    base: *mut u8,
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
            for field in item_fields {
                let _ = validate_field_offsets(layout, field, schema)?;
                if !field.is_asn_opt_wrapped() {
                    return Err(CodecError::InvalidLayout);
                }
                // SAFETY: `validate_field_offsets` proved the optional slot is valid.
                unsafe { write_opt_none_unchecked(base, field) };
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
                let _ = validate_field_offsets(layout, field, schema)?;
                if !field.is_asn_opt_wrapped() {
                    return Err(CodecError::InvalidLayout);
                }
                // SAFETY: `validate_field_offsets` proved the optional slot is valid.
                unsafe { write_opt_none_unchecked(base, field) };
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
            let _ = validate_field_offsets(layout, field, schema)?;
            // SAFETY: `validate_field_offsets` proved the optional slot is valid.
            unsafe {
                decode_opt_present_slot::<false>(
                    &mut sub,
                    arena,
                    schema,
                    field,
                    base,
                    struct_size,
                    depth,
                )?;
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
                let _ = validate_field_offsets(layout, field, schema)?;
                if field.has_preamble_bit() {
                    if g_opt >= pb {
                        return Err(CodecError::InvalidLayout);
                    }
                    let present = bitmap_bit_is_set(pb, grp_small, &grp_stack, grp_arena, g_opt);
                    g_opt += 1;
                    if !present {
                        // SAFETY: `validate_field_offsets` proved the optional slot is valid.
                        unsafe { write_opt_none_unchecked(base, field) };
                        continue;
                    }
                }
                // SAFETY: `validate_field_offsets` proved the optional slot is valid.
                unsafe {
                    decode_opt_present_slot::<false>(
                        &mut sub,
                        arena,
                        schema,
                        field,
                        base,
                        struct_size,
                        depth,
                    )?;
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
pub(super) unsafe fn decode_struct_extensions_trusted<'a>(
    reader: &mut BitReader<'a>,
    arena: &mut BumpArena<'a>,
    schema: &UperTableSchema<'_>,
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

    let tail_off = ext_desc.ext_tail_offset as usize;
    let zeroed_tail = ext_desc.ext_tail_offset != u16::MAX && tail_off <= struct_size;
    if zeroed_tail {
        // SAFETY: Compiler-generated `#[repr(C)]` structs lay out all extension fields contiguously
        // in `tail_off..struct_size`, and every optional wrapper's `None` is valid all-zero.
        unsafe { ptr::write_bytes(dst.add(tail_off), 0, struct_size - tail_off) };
        if !has_extensions {
            return Ok(());
        }
    } else if !has_extensions {
        // Fallback for non-contiguous hand-crafted layouts: clear each extension slot individually.
        for item in items {
            let fstart = item.fields_start as usize;
            let fend = fstart + item.field_count as usize;
            debug_assert!(fend <= schema.fields.len());
            // SAFETY: Caller guarantees `fstart..fend` is in bounds of `fields`.
            let item_fields = unsafe { schema.fields.get_unchecked(fstart..fend) };
            for field in item_fields {
                // SAFETY: Caller guarantees `field` matches an optional slot in `dst`.
                unsafe { write_opt_none_unchecked(dst, field) };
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
            if !zeroed_tail {
                for field in item_fields {
                    // SAFETY: Caller guarantees `field` matches an optional slot in `dst`.
                    unsafe { write_opt_none_unchecked(dst, field) };
                }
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
            // SAFETY: Caller guarantees `field` matches an optional slot in `dst`.
            unsafe {
                decode_opt_present_slot::<true>(
                    &mut sub,
                    arena,
                    schema,
                    field,
                    dst,
                    struct_size,
                    depth,
                )?;
            }
        } else {
            let pb = item.preamble_bits as usize;
            let mut grp_stack = [0u8; 64];
            let (grp_small, grp_arena, _) = read_uper_bitmap(&mut sub, arena, pb, &mut grp_stack)?;
            let mut g_opt = 0usize;
            for field in item_fields {
                if field.has_preamble_bit() {
                    let present = bitmap_bit_is_set(pb, grp_small, &grp_stack, grp_arena, g_opt);
                    g_opt += 1;
                    if !present {
                        if !zeroed_tail {
                            // SAFETY: Caller guarantees `field` matches an optional slot in `dst`.
                            unsafe { write_opt_none_unchecked(dst, field) };
                        }
                        continue;
                    }
                }
                // SAFETY: Caller guarantees `field` matches an optional slot in `dst`.
                unsafe {
                    decode_opt_present_slot::<true>(
                        &mut sub,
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
pub(super) unsafe fn scan_struct_extensions_checked(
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
            let _ = validate_field_offsets(layout, field, schema)?;
            // SAFETY: `validate_field_offsets` proved the optional slot is aligned and in bounds.
            if unsafe { read_opt_present_unchecked(base, field) } {
                any = true;
            }
        }
    }
    Ok(any)
}

/// Cold fallback for hand-crafted non-contiguous `ext_items` layouts.
///
/// # Safety
/// Caller guarantees `items` and all referenced field layouts match `src`.
#[cold]
#[inline(never)]
unsafe fn scan_struct_extensions_noncontig(
    schema: &UperTableSchema<'_>,
    items: &[ExtItemDesc],
    src: *const u8,
) -> bool {
    for item in items {
        let fstart = item.fields_start as usize;
        let fend = fstart + item.field_count as usize;
        debug_assert!(fend <= schema.fields.len());
        // SAFETY: Caller guarantees `fstart..fend` is in bounds of `fields`.
        let item_fields = unsafe { schema.fields.get_unchecked(fstart..fend) };
        for field in item_fields {
            // SAFETY: Caller guarantees `field` matches an optional slot in `src`.
            if unsafe { read_opt_present_unchecked(src, field) } {
                return true;
            }
        }
    }
    false
}

/// Trusted scan for whether any known extension item of `layout` is present in `src`.
///
/// # Safety
/// Caller guarantees `layout.ext_desc_idx` and all extension field layouts match `src`.
#[inline]
pub(super) unsafe fn scan_struct_extensions_trusted(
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

    if items.is_empty() {
        return false;
    }

    if !layout.has_contiguous_ext_fields() {
        // SAFETY: Caller guarantees `items` and all referenced field layouts match `src`.
        return unsafe { scan_struct_extensions_noncontig(schema, items, src) };
    }

    // SAFETY: `items` is non-empty (`!items.is_empty()` checked above).
    let first = unsafe { items.get_unchecked(0) };
    // SAFETY: `items` is non-empty so `items.len() - 1 < items.len()`.
    let last = unsafe { items.get_unchecked(items.len() - 1) };
    let fstart = first.fields_start as usize;
    let fend = last.fields_start as usize + last.field_count as usize;
    debug_assert!(fend <= schema.fields.len());
    // SAFETY: Caller guarantees `fstart..fend` is in bounds of `schema.fields`.
    let ext_fields = unsafe { schema.fields.get_unchecked(fstart..fend) };
    if layout.all_ext_byte_tag() {
        for field in ext_fields {
            debug_assert!(!field.is_ptr_niche());
            // SAFETY: `ALL_EXT_BYTE_TAG` guarantees a `0u8 = None` tag at `byte_offset`.
            if unsafe { *src.add(field.byte_offset as usize) != 0 } {
                return true;
            }
        }
        return false;
    }
    for field in ext_fields {
        // SAFETY: Caller guarantees `field` matches an optional slot in `src`.
        if unsafe { read_opt_present_unchecked(src, field) } {
            return true;
        }
    }
    false
}

/// Encodes known extension additions & `[[ ... ]]` extension addition groups (X.691 §19.6–§19.9).
///
/// # Safety
/// `src` must point to an initialized struct matching `layout`.
#[allow(clippy::too_many_arguments)]
pub(super) unsafe fn encode_struct_extensions(
    writer: &mut BitWriter<'_>,
    predictor: &mut OpenTypeLenPredictor,
    schema: &UperTableSchema<'_>,
    struct_idx: usize,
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
            // SAFETY: Caller guarantees `field` matches an optional slot in `src`.
            if unsafe { read_opt_present_unchecked(src, field) } {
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
                if trusted {
                    // SAFETY: Item is present and matches `layout`.
                    unsafe {
                        encode_opt_present_slot::<true>(
                            sub,
                            pred,
                            schema,
                            field,
                            src,
                            struct_size,
                            depth,
                        )
                    }
                } else {
                    // SAFETY: Item is present and validated by `scan_struct_extensions_checked`.
                    unsafe {
                        encode_opt_present_slot::<false>(
                            sub,
                            pred,
                            schema,
                            field,
                            src,
                            struct_size,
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
                            // SAFETY: Caller guarantees `field` matches an optional slot in `src`.
                            let p = unsafe { read_opt_present_unchecked(src, field) };
                            gp = (gp << 1) | (p as u64);
                        }
                    }
                    sub.write_bits(gp, pb as u32)?;
                } else if pb > 64 {
                    for field in item_fields {
                        if field.has_preamble_bit() {
                            // SAFETY: Caller guarantees `field` matches an optional slot in `src`.
                            let p = unsafe { read_opt_present_unchecked(src, field) };
                            sub.write_bit(p)?;
                        }
                    }
                }
                for field in item_fields {
                    // SAFETY: Caller guarantees `field` matches an optional slot in `src`.
                    let is_set = unsafe { read_opt_present_unchecked(src, field) };
                    if field.has_preamble_bit() {
                        if !is_set {
                            continue;
                        }
                    } else if !is_set {
                        return Err(CodecError::InvalidConstraint);
                    }
                    if trusted {
                        // SAFETY: `is_set == true` guarantees field is initialized.
                        unsafe {
                            encode_opt_present_slot::<true>(
                                sub,
                                pred,
                                schema,
                                field,
                                src,
                                struct_size,
                                depth,
                            )?;
                        }
                    } else {
                        // SAFETY: `is_set == true` and validated by `scan_struct_extensions_checked`.
                        unsafe {
                            encode_opt_present_slot::<false>(
                                sub,
                                pred,
                                schema,
                                field,
                                src,
                                struct_size,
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

