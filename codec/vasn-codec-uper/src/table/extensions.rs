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

/// Extracts `count` (`1..=64`) contiguous MSB-first bits starting at `start` from a bitmap read
/// by [`read_uper_bitmap`], returned right-aligned in `u64`.
#[inline]
pub(super) fn read_bitmap_bits(
    bit_count: usize,
    small: u64,
    stack_buf: &[u8; 64],
    arena_buf: Option<&[u8]>,
    start: usize,
    count: usize,
) -> u64 {
    debug_assert!((1..=64).contains(&count));
    debug_assert!(start + count <= bit_count);
    if bit_count <= 64 {
        let shift = bit_count - start - count;
        let shifted = small >> shift;
        if count == 64 {
            shifted
        } else {
            shifted & ((1u64 << count) - 1)
        }
    } else {
        let buf: &[u8] = arena_buf.unwrap_or(stack_buf);
        let mut acc = 0u64;
        for i in 0..count {
            let pos = start + i;
            let bit = ((buf[pos >> 3] >> (7 - (pos & 7))) & 1) as u64;
            acc = (acc << 1) | bit;
        }
        acc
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
                if field.is_unit_enum_run() {
                    // SAFETY: `validate_field_offsets` proved `present_off + 2 * aux_idx <= struct_size`.
                    unsafe { ptr::write_bytes(base.add(present_off), 0u8, (field.aux_idx as usize) * 2) };
                } else {
                    // SAFETY: `validate_field_offsets` proved `present_off < struct_size`.
                    unsafe { base.add(present_off).write(0u8) };
                }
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
                if field.is_unit_enum_run() {
                    // SAFETY: `validate_field_offsets` proved `present_off + 2 * aux_idx <= struct_size`.
                    unsafe { ptr::write_bytes(base.add(present_off), 0u8, (field.aux_idx as usize) * 2) };
                } else {
                    // SAFETY: `validate_field_offsets` proved `present_off < struct_size`.
                    unsafe { base.add(present_off).write(0u8) };
                }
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
                if field.is_unit_enum_run() {
                    let k = field.aux_idx as usize;
                    if g_opt + k > pb {
                        return Err(CodecError::InvalidLayout);
                    }
                    let run_bits = read_bitmap_bits(pb, grp_small, &grp_stack, grp_arena, g_opt, k);
                    g_opt += k;
                    // SAFETY: `validate_field_offsets` proved `present_off + 2 * k <= struct_size`.
                    unsafe {
                        bit_bool::unpack_bits_to_opt_u8(run_bits, base.add(present_off), k);
                    }
                    continue;
                }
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

/// Trusted `SEQUENCE` known extension addition decoder (X.691 §19.6–§19.9) for pure-scalar structs
/// (structs with `HAS_EXT_UNIT_ENUM_RUN` tail-call into `decode_struct_unit_enum_run_trusted`).
///
/// # Safety
/// Caller guarantees `layout.ext_desc_idx` and all extension field layouts match `dst` and contain
/// no `UnitEnumRun` entries.
pub(super) unsafe fn decode_struct_extensions_trusted<'a>(
    reader: &mut BitReader<'a>,
    arena: &mut BumpArena<'a>,
    schema: &UperTableSchema<'_>,
    layout: &StructLayout,
    dst: *mut u8,
    has_extensions: bool,
    depth: usize,
) -> Result<(), CodecError> {
    debug_assert!(!layout.has_ext_unit_enum_run());
    debug_assert!((layout.ext_desc_idx as usize) < schema.struct_exts.len());
    // SAFETY: Caller guarantees `layout.ext_desc_idx < schema.struct_exts.len()`.
    let ext_desc = unsafe { schema.struct_exts.get_unchecked(layout.ext_desc_idx as usize) };
    let items_start = ext_desc.items_start as usize;
    let items_end = items_start + ext_desc.item_count as usize;
    debug_assert!(items_end <= schema.ext_items.len());
    // SAFETY: Caller guarantees `items_start..items_end` is in bounds of `ext_items`.
    let items = unsafe { schema.ext_items.get_unchecked(items_start..items_end) };

    if !has_extensions {
        // 95% hot path (`ext_bit == 0`): zero-tag every extension `AsnOpt` discriminant!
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

/// Outlined trusted extension decoder for structs whose extension groups contain `UnitEnumRun`.
///
/// # Safety
/// Caller guarantees `layout.ext_desc_idx` and all extension field layouts match `dst`.
#[inline]
pub(super) unsafe fn decode_struct_extensions_unit_enum_run_trusted<'a>(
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
        for item in items {
            let fstart = item.fields_start as usize;
            let fend = fstart + item.field_count as usize;
            debug_assert!(fend <= schema.fields.len());
            // SAFETY: Caller guarantees `fstart..fend` is in bounds of `fields`.
            let item_fields = unsafe { schema.fields.get_unchecked(fstart..fend) };
            for field in item_fields {
                if field.is_unit_enum_run() {
                    // SAFETY: Caller guarantees `field.byte_offset` spans `2 * aux_idx` writable bytes.
                    unsafe {
                        ptr::write_bytes(dst.add(field.byte_offset as usize), 0u8, (field.aux_idx as usize) * 2);
                    }
                } else {
                    // SAFETY: Caller guarantees `field.byte_offset` is the `AsnOpt` discriminant byte.
                    unsafe { dst.add(field.byte_offset as usize).write(0u8) };
                }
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
                if field.is_unit_enum_run() {
                    // SAFETY: Caller guarantees `field.byte_offset` spans `2 * aux_idx` writable bytes.
                    unsafe {
                        ptr::write_bytes(dst.add(field.byte_offset as usize), 0u8, (field.aux_idx as usize) * 2);
                    }
                } else {
                    // SAFETY: Caller guarantees `field.byte_offset` is the `AsnOpt` discriminant byte.
                    unsafe { dst.add(field.byte_offset as usize).write(0u8) };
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
                if field.is_unit_enum_run() {
                    let k = field.aux_idx as usize;
                    let run_bits = read_bitmap_bits(pb, grp_small, &grp_stack, grp_arena, g_opt, k);
                    g_opt += k;
                    // SAFETY: Caller guarantees `present_off` spans `2 * k` writable bytes (`AsnOpt<UnitEnum>`).
                    unsafe {
                        bit_bool::unpack_bits_to_opt_u8(run_bits, dst.add(present_off), k);
                    }
                    continue;
                }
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
            if field.is_unit_enum_run() {
                // SAFETY: `validate_field_offsets` proved `present_off + 2 * aux_idx <= struct_size`.
                if unsafe { bit_bool::any_opt_u8_present(base.add(present_off), field.aux_idx as usize) } {
                    any = true;
                }
            } else {
                // SAFETY: `present_off < struct_size` and `base` points to an initialized struct.
                if unsafe { *base.add(present_off) != 0 } {
                    any = true;
                }
            }
        }
    }
    Ok(any)
}

/// Trusted pure-scalar scan for whether any known extension item of `layout` is present in `src`.
///
/// # Safety
/// Caller guarantees `layout.ext_desc_idx` and all extension field layouts match `src` and contain
/// no `UnitEnumRun` entries.
#[inline]
pub(super) unsafe fn scan_struct_extensions_trusted(
    schema: &UperTableSchema<'_>,
    layout: &StructLayout,
    src: *const u8,
) -> bool {
    debug_assert!(!layout.has_ext_unit_enum_run());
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

/// Extension presence scan for structs whose extensions contain `UnitEnumRun` (inlined into the
/// sibling `encode_struct_unit_enum_run_trusted` path).
///
/// # Safety
/// Caller guarantees `layout.ext_desc_idx` and all extension field layouts match `src`.
#[inline]
pub(super) unsafe fn scan_struct_extensions_unit_enum_run_trusted(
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
            if field.is_unit_enum_run() {
                // SAFETY: Caller guarantees `field.byte_offset` spans `2 * aux_idx` initialized `AsnOpt<UnitEnum>` slots.
                if unsafe { bit_bool::any_opt_u8_present(src.add(field.byte_offset as usize), field.aux_idx as usize) } {
                    return true;
                }
            } else {
                // SAFETY: `field.byte_offset` points to `AsnOpt`'s `0u8`/`1u8` discriminant byte.
                if unsafe { *src.add(field.byte_offset as usize) != 0 } {
                    return true;
                }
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

    let has_ext_uer = layout.has_ext_unit_enum_run();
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
            if has_ext_uer && field.is_unit_enum_run() {
                // SAFETY: Caller guarantees `field.byte_offset` spans `2 * aux_idx` `AsnOpt<UnitEnum>` slots.
                if unsafe { any_opt_u8_present_cold(src.add(field.byte_offset as usize), field.aux_idx as usize) } {
                    return Ok(true);
                }
            } else {
                // SAFETY: Caller guarantees `field.byte_offset` points to `AsnOpt`'s discriminant byte.
                if unsafe { *src.add(field.byte_offset as usize) != 0 } {
                    return Ok(true);
                }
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
                        if has_ext_uer && field.is_unit_enum_run() {
                            let k = field.aux_idx as usize;
                            // SAFETY: Caller guarantees `field.byte_offset` spans `2 * k` `AsnOpt<UnitEnum>` slots.
                            let run_bits = unsafe { pack_opt_u8_to_bits_cold(src.add(field.byte_offset as usize), k) };
                            gp = if k == 64 { run_bits } else { (gp << k) | run_bits };
                        } else if field.has_preamble_bit() {
                            // SAFETY: `field.byte_offset` points to `AsnOpt`'s discriminant byte.
                            let p = unsafe { *src.add(field.byte_offset as usize) != 0 };
                            gp = (gp << 1) | (p as u64);
                        }
                    }
                    sub.write_bits(gp, pb as u32)?;
                } else if pb > 64 {
                    for field in item_fields {
                        if has_ext_uer && field.is_unit_enum_run() {
                            let k = field.aux_idx as usize;
                            // SAFETY: Caller guarantees `field.byte_offset` spans `2 * k` `AsnOpt<UnitEnum>` slots.
                            let run_bits = unsafe { pack_opt_u8_to_bits_cold(src.add(field.byte_offset as usize), k) };
                            sub.write_bits(run_bits, k as u32)?;
                        } else if field.has_preamble_bit() {
                            // SAFETY: `field.byte_offset` points to `AsnOpt`'s discriminant byte.
                            let p = unsafe { *src.add(field.byte_offset as usize) != 0 };
                            sub.write_bit(p)?;
                        }
                    }
                }
                for field in item_fields {
                    if has_ext_uer && field.is_unit_enum_run() {
                        // X.691 §14.2: 1-variant ENUMERATED encodes 0 payload bits.
                        continue;
                    }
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

/// Outlined `pack_opt_u8_to_bits` wrapper so AVX2 `ymm` state stays out of `encode_struct_extensions`'s frame.
///
/// # Safety
/// Caller guarantees `ptr` points to `2 * k` readable bytes (`1 <= k <= 64`).
#[cold]
#[inline(never)]
unsafe fn pack_opt_u8_to_bits_cold(ptr: *const u8, k: usize) -> u64 {
    // SAFETY: Forwarded from caller's invariant.
    unsafe { bit_bool::pack_opt_u8_to_bits(ptr, k) }
}

/// Outlined `any_opt_u8_present` wrapper so AVX2 `ymm` state stays out of `encode_struct_extensions`'s frame.
///
/// # Safety
/// Caller guarantees `ptr` points to `2 * k` readable bytes (`1 <= k <= 64`).
#[cold]
#[inline(never)]
unsafe fn any_opt_u8_present_cold(ptr: *const u8, k: usize) -> bool {
    // SAFETY: Forwarded from caller's invariant.
    unsafe { bit_bool::any_opt_u8_present(ptr, k) }
}

