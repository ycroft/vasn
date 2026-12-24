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
    EnumIndex, KnownMultiplierKind, LengthDeterminant, decode_batch_bool_bytes,
    decode_batch_constrained_i8, decode_batch_constrained_i16, decode_batch_constrained_u8,
    decode_batch_constrained_u16, decode_bit_string_fixed_u64, decode_bit_string_fixed_u128,
    decode_bit_string_slice, decode_bool, decode_constrained_int, decode_custom_alphabet_string,
    decode_enumerated, decode_known_multiplier_string, decode_length_constrained,
    decode_length_unconstrained, decode_normally_small_length, decode_normally_small_nonneg_int,
    decode_octet_string_slice, decode_open_type_slice, decode_semi_constrained_int_i128,
    decode_unconstrained_int_i128, decode_utf8_string, decode_wide_constrained_int,
    encode_batch_bool_bytes, encode_batch_constrained_i8, encode_batch_constrained_i16,
    encode_batch_constrained_u8, encode_batch_constrained_u16, encode_bit_string_fixed_u64,
    encode_bit_string_fixed_u128, encode_bit_string_slice, encode_bool, encode_constrained_int,
    encode_custom_alphabet_string, encode_enumerated, encode_extensible_int,
    encode_known_multiplier_string, encode_length_constrained, encode_length_unconstrained,
    encode_normally_small_length, encode_normally_small_nonneg_int, encode_octet_string_slice,
    encode_open_type_empty, encode_open_type_predicted_dyn, encode_open_type_raw,
    encode_semi_constrained_int_i128, encode_unconstrained_int_i128, encode_utf8_string,
    encode_wide_constrained_int, skip_open_type, skip_unknown_extensions,
};
use super::choice::*;
use super::schema::*;
use super::sequence::*;

/// Bitmask for a `BitWindowSlot` width (`0..=64`).
#[inline(always)]
pub(super) const fn slot_bit_mask(bit_width: u8) -> u64 {
    if bit_width == 0 {
        0
    } else if bit_width >= 64 {
        u64::MAX
    } else {
        (1u64 << bit_width) - 1
    }
}

/// Decodes one `BitWindowSlot` from `win` into `slot_ptr`.
///
/// # Safety
/// `slot_ptr` must be properly aligned and writable for `kind`.
#[inline(always)]
pub(super) unsafe fn write_bit_window_slot(
    win: u64,
    slot: &BitWindowSlot,
    kind: BitWindowSlotKind,
    slot_ptr: *mut u8,
) -> Result<(), CodecError> {
    let raw = if slot.bit_width == 0 {
        0u64
    } else {
        (win >> slot.bit_shift) & slot_bit_mask(slot.bit_width)
    };
    if (slot.flags & BitWindowSlotFlags::CHECK_RANGE) != 0 && raw > slot.max_raw as u64 {
        return Err(if (slot.flags & BitWindowSlotFlags::IS_ENUM) != 0 {
            CodecError::InvalidEnumIndex
        } else {
            CodecError::InvalidConstraint
        });
    }
    match kind {
        BitWindowSlotKind::Bool => {
            // SAFETY: Caller guarantees `slot_ptr` is aligned and writable for `bool`.
            unsafe { slot_ptr.cast::<bool>().write(raw != 0) };
        }
        BitWindowSlotKind::U8 => {
            let v = (slot.lb as i64 as u64).wrapping_add(raw) as u8;
            // SAFETY: Caller guarantees `slot_ptr` is aligned and writable for `u8`.
            unsafe { slot_ptr.cast::<u8>().write(v) };
        }
        BitWindowSlotKind::U16 => {
            let v = (slot.lb as i64 as u64).wrapping_add(raw) as u16;
            // SAFETY: Caller guarantees `slot_ptr` is aligned and writable for `u16`.
            unsafe { slot_ptr.cast::<u16>().write(v) };
        }
        BitWindowSlotKind::U32 => {
            let v = (slot.lb as i64 as u64).wrapping_add(raw) as u32;
            // SAFETY: Caller guarantees `slot_ptr` is aligned and writable for `u32`.
            unsafe { slot_ptr.cast::<u32>().write(v) };
        }
        BitWindowSlotKind::U64 => {
            let v = (slot.lb as i64 as u64).wrapping_add(raw);
            // SAFETY: Caller guarantees `slot_ptr` is aligned and writable for `u64`.
            unsafe { slot_ptr.cast::<u64>().write(v) };
        }
        BitWindowSlotKind::I8 => {
            let v = (slot.lb as i64).wrapping_add(raw as i64) as i8;
            // SAFETY: Caller guarantees `slot_ptr` is aligned and writable for `i8`.
            unsafe { slot_ptr.cast::<i8>().write(v) };
        }
        BitWindowSlotKind::I16 => {
            let v = (slot.lb as i64).wrapping_add(raw as i64) as i16;
            // SAFETY: Caller guarantees `slot_ptr` is aligned and writable for `i16`.
            unsafe { slot_ptr.cast::<i16>().write(v) };
        }
        BitWindowSlotKind::I32 => {
            let v = (slot.lb as i64).wrapping_add(raw as i64) as i32;
            // SAFETY: Caller guarantees `slot_ptr` is aligned and writable for `i32`.
            unsafe { slot_ptr.cast::<i32>().write(v) };
        }
        BitWindowSlotKind::I64 => {
            let v = (slot.lb as i64).wrapping_add(raw as i64);
            // SAFETY: Caller guarantees `slot_ptr` is aligned and writable for `i64`.
            unsafe { slot_ptr.cast::<i64>().write(v) };
        }
    }
    Ok(())
}

/// Reads and range-validates one `BitWindowSlot` from `slot_ptr`, returning its shifted bits.
///
/// # Safety
/// `slot_ptr` must point to an initialized, properly aligned scalar for `kind`.
#[inline(always)]
pub(super) unsafe fn read_bit_window_slot(
    slot: &BitWindowSlot,
    kind: BitWindowSlotKind,
    slot_ptr: *const u8,
) -> Result<u64, CodecError> {
    let raw: u64 = match kind {
        BitWindowSlotKind::Bool => {
            // SAFETY: Caller guarantees `slot_ptr` points to an initialized `bool`.
            u64::from(unsafe { slot_ptr.cast::<bool>().read() })
        }
        BitWindowSlotKind::U8
        | BitWindowSlotKind::U16
        | BitWindowSlotKind::U32
        | BitWindowSlotKind::U64 => {
            let val: u64 = match kind {
                BitWindowSlotKind::U8 => {
                    // SAFETY: Caller guarantees `slot_ptr` points to an initialized `u8`.
                    (unsafe { slot_ptr.cast::<u8>().read() }) as u64
                }
                BitWindowSlotKind::U16 => {
                    // SAFETY: Caller guarantees `slot_ptr` points to an initialized `u16`.
                    (unsafe { slot_ptr.cast::<u16>().read() }) as u64
                }
                BitWindowSlotKind::U32 => {
                    // SAFETY: Caller guarantees `slot_ptr` points to an initialized `u32`.
                    (unsafe { slot_ptr.cast::<u32>().read() }) as u64
                }
                BitWindowSlotKind::U64 => {
                    // SAFETY: Caller guarantees `slot_ptr` points to an initialized `u64`.
                    unsafe { slot_ptr.cast::<u64>().read() }
                }
                _ => unreachable!(),
            };
            if slot.lb >= 0 {
                let lb_u = slot.lb as u64;
                if val < lb_u {
                    return Err(CodecError::InvalidConstraint);
                }
                val - lb_u
            } else {
                val.checked_add(slot.lb.unsigned_abs() as u64)
                    .ok_or(CodecError::InvalidConstraint)?
            }
        }
        BitWindowSlotKind::I8
        | BitWindowSlotKind::I16
        | BitWindowSlotKind::I32
        | BitWindowSlotKind::I64 => {
            let val: i64 = match kind {
                BitWindowSlotKind::I8 => {
                    // SAFETY: Caller guarantees `slot_ptr` points to an initialized `i8`.
                    (unsafe { slot_ptr.cast::<i8>().read() }) as i64
                }
                BitWindowSlotKind::I16 => {
                    // SAFETY: Caller guarantees `slot_ptr` points to an initialized `i16`.
                    (unsafe { slot_ptr.cast::<i16>().read() }) as i64
                }
                BitWindowSlotKind::I32 => {
                    // SAFETY: Caller guarantees `slot_ptr` points to an initialized `i32`.
                    (unsafe { slot_ptr.cast::<i32>().read() }) as i64
                }
                BitWindowSlotKind::I64 => {
                    // SAFETY: Caller guarantees `slot_ptr` points to an initialized `i64`.
                    unsafe { slot_ptr.cast::<i64>().read() }
                }
                _ => unreachable!(),
            };
            let lb_i = slot.lb as i64;
            if val < lb_i {
                return Err(CodecError::InvalidConstraint);
            }
            (val as u64).wrapping_sub(lb_i as u64)
        }
    };
    let mask = slot_bit_mask(slot.bit_width);
    let range_err = || {
        if (slot.flags & BitWindowSlotFlags::IS_ENUM) != 0 {
            CodecError::InvalidEnumIndex
        } else {
            CodecError::InvalidConstraint
        }
    };
    if (slot.flags & BitWindowSlotFlags::CHECK_RANGE) != 0 {
        if raw > slot.max_raw as u64 {
            return Err(range_err());
        }
    } else if raw > mask {
        return Err(range_err());
    }
    Ok(if slot.bit_width == 0 {
        0
    } else {
        raw << slot.bit_shift
    })
}

/// Checked `BitWindowRun` decoder (validates every slot offset, alignment, and bit range).
///
/// # Safety
/// `dst` must point to at least `rem_bytes` writable bytes.
pub(super) unsafe fn decode_bit_window_run_checked(
    reader: &mut BitReader<'_>,
    schema: &UperTableSchema<'_>,
    run_idx: u16,
    dst: *mut u8,
    rem_bytes: usize,
) -> Result<(), CodecError> {
    let run = schema
        .bit_window_runs
        .get(run_idx as usize)
        .ok_or(CodecError::InvalidLayout)?;
    if run.total_bits == 0 || run.total_bits > 64 {
        return Err(CodecError::InvalidLayout);
    }
    let start = run.slots_start as usize;
    let end = start
        .checked_add(run.slot_count as usize)
        .ok_or(CodecError::InvalidLayout)?;
    let slots = schema
        .bit_window_slots
        .get(start..end)
        .ok_or(CodecError::InvalidLayout)?;

    // Validate all slot bounds & alignments upfront before reading/writing.
    for slot in slots {
        let sk = BitWindowSlotKind::try_from_u8(slot.storage_kind).ok_or(CodecError::InvalidLayout)?;
        if (slot.bit_shift as u16) + (slot.bit_width as u16) > run.total_bits as u16 {
            return Err(CodecError::InvalidLayout);
        }
        let (sz, align) = sk.size_align();
        let off = slot.byte_offset as usize;
        let off_end = off.checked_add(sz).ok_or(CodecError::InvalidLayout)?;
        if off_end > rem_bytes {
            return Err(CodecError::InvalidLayout);
        }
        // SAFETY: `off <= rem_bytes` within `dst`.
        let p = unsafe { dst.add(off) };
        if align > 1 && ((p as usize) & (align - 1)) != 0 {
            return Err(CodecError::InvalidLayout);
        }
    }

    let win = reader.read_bits(run.total_bits as u32)?;
    for slot in slots {
        let sk = BitWindowSlotKind::try_from_u8(slot.storage_kind).ok_or(CodecError::InvalidLayout)?;
        // SAFETY: Validated bounds & alignment for every slot above.
        unsafe {
            write_bit_window_slot(win, slot, sk, dst.add(slot.byte_offset as usize))?;
        }
    }
    Ok(())
}

/// Trusted `BitWindowRun` decoder (ONE `read_bits` call, zero per-slot bounds validation).
///
/// # Safety
/// Caller guarantees `run_idx`, its slots slice, and every slot offset/alignment inside `dst` are valid.
#[inline]
pub(super) unsafe fn decode_bit_window_run_trusted(
    reader: &mut BitReader<'_>,
    schema: &UperTableSchema<'_>,
    run_idx: u16,
    dst: *mut u8,
) -> Result<(), CodecError> {
    debug_assert!((run_idx as usize) < schema.bit_window_runs.len());
    // SAFETY: Caller guarantees `run_idx < schema.bit_window_runs.len()`.
    let run = unsafe { schema.bit_window_runs.get_unchecked(run_idx as usize) };
    debug_assert!(run.total_bits >= 1 && run.total_bits <= 64);
    let start = run.slots_start as usize;
    let end = start + run.slot_count as usize;
    debug_assert!(end <= schema.bit_window_slots.len());
    // SAFETY: Caller guarantees `start..end` is in bounds of `bit_window_slots`.
    let slots = unsafe { schema.bit_window_slots.get_unchecked(start..end) };

    let win = reader.read_bits(run.total_bits as u32)?;
    for slot in slots {
        let sk = BitWindowSlotKind::try_from_u8(slot.storage_kind).ok_or(CodecError::InvalidLayout)?;
        // SAFETY: Caller guarantees `dst.add(slot.byte_offset)` is aligned and writable for `sk`.
        unsafe {
            write_bit_window_slot(win, slot, sk, dst.add(slot.byte_offset as usize))?;
        }
    }
    Ok(())
}

/// Checked `BitWindowRun` encoder (validates every slot offset, alignment, and bit range).
///
/// # Safety
/// `src` must point to at least `rem_bytes` initialized readable bytes.
pub(super) unsafe fn encode_bit_window_run_checked(
    writer: &mut BitWriter<'_>,
    schema: &UperTableSchema<'_>,
    run_idx: u16,
    src: *const u8,
    rem_bytes: usize,
) -> Result<(), CodecError> {
    let run = schema
        .bit_window_runs
        .get(run_idx as usize)
        .ok_or(CodecError::InvalidLayout)?;
    if run.total_bits == 0 || run.total_bits > 64 {
        return Err(CodecError::InvalidLayout);
    }
    let start = run.slots_start as usize;
    let end = start
        .checked_add(run.slot_count as usize)
        .ok_or(CodecError::InvalidLayout)?;
    let slots = schema
        .bit_window_slots
        .get(start..end)
        .ok_or(CodecError::InvalidLayout)?;

    let mut acc = 0u64;
    for slot in slots {
        let sk = BitWindowSlotKind::try_from_u8(slot.storage_kind).ok_or(CodecError::InvalidLayout)?;
        if (slot.bit_shift as u16) + (slot.bit_width as u16) > run.total_bits as u16 {
            return Err(CodecError::InvalidLayout);
        }
        let (sz, align) = sk.size_align();
        let off = slot.byte_offset as usize;
        let off_end = off.checked_add(sz).ok_or(CodecError::InvalidLayout)?;
        if off_end > rem_bytes {
            return Err(CodecError::InvalidLayout);
        }
        // SAFETY: `off + sz <= rem_bytes` within `src`.
        let p = unsafe { src.add(off) };
        if align > 1 && ((p as usize) & (align - 1)) != 0 {
            return Err(CodecError::InvalidLayout);
        }
        // SAFETY: `p` is validated for alignment and bounds of initialized `sk`.
        acc |= unsafe { read_bit_window_slot(slot, sk, p)? };
    }
    writer.write_bits(acc, run.total_bits as u32)
}

/// Trusted `BitWindowRun` encoder (ONE `write_bits` call, zero per-slot bounds validation).
///
/// # Safety
/// Caller guarantees `run_idx`, its slots slice, and every slot offset/alignment inside `src` are valid.
#[inline]
pub(super) unsafe fn encode_bit_window_run_trusted(
    writer: &mut BitWriter<'_>,
    schema: &UperTableSchema<'_>,
    run_idx: u16,
    src: *const u8,
) -> Result<(), CodecError> {
    debug_assert!((run_idx as usize) < schema.bit_window_runs.len());
    // SAFETY: Caller guarantees `run_idx < schema.bit_window_runs.len()`.
    let run = unsafe { schema.bit_window_runs.get_unchecked(run_idx as usize) };
    debug_assert!(run.total_bits >= 1 && run.total_bits <= 64);
    let start = run.slots_start as usize;
    let end = start + run.slot_count as usize;
    debug_assert!(end <= schema.bit_window_slots.len());
    // SAFETY: Caller guarantees `start..end` is in bounds of `bit_window_slots`.
    let slots = unsafe { schema.bit_window_slots.get_unchecked(start..end) };

    let mut acc = 0u64;
    for slot in slots {
        let sk = BitWindowSlotKind::try_from_u8(slot.storage_kind).ok_or(CodecError::InvalidLayout)?;
        // SAFETY: Caller guarantees `src.add(slot.byte_offset)` points to an initialized `sk`.
        acc |= unsafe { read_bit_window_slot(slot, sk, src.add(slot.byte_offset as usize))? };
    }
    writer.write_bits(acc, run.total_bits as u32)
}

/// Decodes a UPER `SEQUENCE OF` length determinant (X.691 §20 / §11.9.4).
#[inline]
pub(super) fn decode_uper_container_len(
    reader: &mut BitReader<'_>,
    lb: u32,
    ub: u32,
    extensible: bool,
) -> Result<usize, CodecError> {
    let in_ext = if extensible { reader.read_bit()? } else { false };
    if !in_ext && ub < 65536 {
        decode_length_constrained(reader, lb as usize, ub as usize)
    } else {
        let n = match decode_length_unconstrained(reader)? {
            LengthDeterminant::Complete(n) => n,
            LengthDeterminant::Fragment(_) => return Err(CodecError::CapacityExceeded),
        };
        if !in_ext && (n < lb as usize || (ub != u32::MAX && n > ub as usize)) {
            return Err(CodecError::InvalidConstraint);
        }
        Ok(n)
    }
}

/// Decodes `SEQUENCE OF <TableStruct | Choice>` directly into `BumpArena` and writes the fat slice pointer to `dst`.
///
/// # Safety
/// `dst` must be aligned and writable for `&'a [Elem]` matching `schema.seq_of_tables[desc_idx]`.
pub(super) unsafe fn decode_seq_of_table_struct<'a>(
    reader: &mut BitReader<'a>,
    arena: &mut BumpArena<'a>,
    schema: &UperTableSchema<'_>,
    desc_idx: u16,
    dst: *mut u8,
    depth: usize,
    trusted: bool,
) -> Result<(), CodecError> {
    let desc = schema
        .seq_of_tables
        .get(desc_idx as usize)
        .ok_or(CodecError::InvalidLayout)?;
    let is_choice = (desc.flags & SeqOfTableFlags::IS_CHOICE) != 0;
    let elem_idx = desc.elem_struct_idx as usize;
    let (elem_size, elem_align) = if is_choice {
        let cl = schema
            .choices
            .get(elem_idx)
            .ok_or(CodecError::InvalidLayout)?;
        (cl.choice_size as usize, cl.choice_align as usize)
    } else {
        let sl = schema
            .structs
            .get(elem_idx)
            .ok_or(CodecError::InvalidLayout)?;
        (sl.struct_size as usize, sl.struct_align as usize)
    };
    if !elem_align.is_power_of_two() {
        return Err(CodecError::InvalidLayout);
    }

    let extensible = (desc.flags & SeqOfTableFlags::EXTENSIBLE) != 0;
    let count = decode_uper_container_len(reader, desc.lb, desc.ub, extensible)?;

    if count == 0 {
        let empty_ptr: *const [()] =
            ptr::slice_from_raw_parts(ptr::without_provenance::<()>(elem_align), 0);
        // SAFETY: `dst` is aligned and writable for a slice wide pointer `&'a [Elem]`;
        // `empty_ptr` carries a non-null, `elem_align`-aligned dangling pointer and length 0.
        unsafe { dst.cast::<*const [()]>().write(empty_ptr) };
        return Ok(());
    }

    let total_bytes = count.checked_mul(elem_size).ok_or(CodecError::ArenaOom)?;
    let raw_ptr = if total_bytes == 0 {
        ptr::without_provenance_mut(elem_align)
    } else {
        arena.alloc_raw(total_bytes, elem_align)?
    };

    let track_depth = (desc.flags & SeqOfTableFlags::ELEM_RECURSIVE) != 0;
    if track_depth {
        reader.enter_depth()?;
    }

    let mut res = Ok(());
    let elem_depth = depth + 1;
    if !is_choice {
        if trusted {
            if elem_depth >= MAX_NESTING_DEPTH as usize {
                res = Err(CodecError::DepthExceeded);
            } else {
                // SAFETY: `elem_idx` was bounds-checked above (`schema.structs.get(elem_idx)`).
                let layout = unsafe { schema.structs.get_unchecked(elem_idx) };
                let mut elem_dst = raw_ptr;
                for _ in 0..count {
                    // SAFETY: Caller of `*_trusted` guarantees schema agreement for `layout`,
                    // `elem_depth < MAX_NESTING_DEPTH`, and `elem_dst` spans `elem_size` bytes.
                    if let Err(e) = unsafe {
                        decode_struct_layout_trusted(reader, arena, schema, layout, elem_dst, elem_depth)
                    } {
                        res = Err(e);
                        break;
                    }
                    // SAFETY: Advancing by `elem_size` stays within the `total_bytes` allocation.
                    elem_dst = unsafe { elem_dst.add(elem_size) };
                }
            }
        } else {
            let mut elem_dst = raw_ptr;
            for _ in 0..count {
                // SAFETY: `elem_dst` spans `elem_size` bytes aligned to `elem_align`.
                let step = unsafe {
                    decode_struct_into(reader, arena, schema, elem_idx, elem_dst, elem_depth)
                };
                if let Err(e) = step {
                    res = Err(e);
                    break;
                }
                // SAFETY: Advancing by `elem_size` stays within the `total_bytes` allocation.
                elem_dst = unsafe { elem_dst.add(elem_size) };
            }
        }
    } else if trusted {
        let mut elem_dst = raw_ptr;
        for _ in 0..count {
            // SAFETY: Caller of `*_trusted` guarantees schema agreement for `elem_idx`.
            let step = unsafe {
                decode_choice_into_trusted(reader, arena, schema, elem_idx, elem_dst, elem_depth)
            };
            if let Err(e) = step {
                res = Err(e);
                break;
            }
            // SAFETY: Advancing by `elem_size` stays within the `total_bytes` allocation.
            elem_dst = unsafe { elem_dst.add(elem_size) };
        }
    } else {
        let mut elem_dst = raw_ptr;
        for _ in 0..count {
            // SAFETY: `elem_dst` spans `elem_size` bytes aligned to `elem_align`.
            let step = unsafe {
                decode_choice_into(reader, arena, schema, elem_idx, elem_dst, elem_depth)
            };
            if let Err(e) = step {
                res = Err(e);
                break;
            }
            // SAFETY: Advancing by `elem_size` stays within the `total_bytes` allocation.
            elem_dst = unsafe { elem_dst.add(elem_size) };
        }
    }

    if track_depth {
        reader.exit_depth();
    }
    res?;

    let fat_slice: *const [()] = ptr::slice_from_raw_parts(raw_ptr.cast::<()>(), count);
    // SAFETY: All `count` elements at `raw_ptr` are initialized with lifetime `'a`, and
    // `*const [()]` uses the exact same wide-pointer representation `(data_ptr, len)` as `&'a [Elem]`.
    unsafe { dst.cast::<*const [()]>().write(fat_slice) };
    Ok(())
}

/// Encodes `SEQUENCE OF <TableStruct | Choice>` read from the fat slice pointer at `src`.
///
/// # Safety
/// `src` must point to an initialized `&[Elem]` matching `schema.seq_of_tables[desc_idx]`.
pub(super) unsafe fn encode_seq_of_table_struct(
    writer: &mut BitWriter<'_>,
    predictor: &mut OpenTypeLenPredictor,
    schema: &UperTableSchema<'_>,
    desc_idx: u16,
    src: *const u8,
    depth: usize,
    trusted: bool,
) -> Result<(), CodecError> {
    let desc = schema
        .seq_of_tables
        .get(desc_idx as usize)
        .ok_or(CodecError::InvalidLayout)?;
    let is_choice = (desc.flags & SeqOfTableFlags::IS_CHOICE) != 0;
    let elem_idx = desc.elem_struct_idx as usize;
    let elem_size = if is_choice {
        schema
            .choices
            .get(elem_idx)
            .ok_or(CodecError::InvalidLayout)?
            .choice_size as usize
    } else {
        schema
            .structs
            .get(elem_idx)
            .ok_or(CodecError::InvalidLayout)?
            .struct_size as usize
    };

    // SAFETY: `src` holds an initialized `&[Elem]` slice reference, which has the exact same
    // wide-pointer representation `(data_ptr, len)` as `*const [()]`.
    let fat_slice: *const [()] = unsafe { src.cast::<*const [()]>().read() };
    let data_ptr = fat_slice.cast::<u8>();
    let len = fat_slice.len();

    let extensible = (desc.flags & SeqOfTableFlags::EXTENSIBLE) != 0;
    let in_root = (len as u64) >= (desc.lb as u64)
        && (desc.ub == u32::MAX || (len as u64) <= (desc.ub as u64));

    let use_constrained = if extensible {
        writer.write_bit(!in_root)?;
        in_root && desc.ub < 65536
    } else {
        if !in_root {
            return Err(CodecError::InvalidConstraint);
        }
        desc.ub < 65536
    };

    let elem_depth = depth + 1;
    if use_constrained {
        encode_length_constrained(writer, desc.lb as usize, desc.ub as usize, len)?;
        if len == 0 {
            return Ok(());
        }
        if !is_choice {
            if trusted {
                if elem_depth >= MAX_NESTING_DEPTH as usize {
                    return Err(CodecError::DepthExceeded);
                }
                // SAFETY: `elem_idx` was bounds-checked above (`schema.structs.get(elem_idx)`).
                let layout = unsafe { schema.structs.get_unchecked(elem_idx) };
                let mut elem_src = data_ptr;
                for _ in 0..len {
                    // SAFETY: Caller guarantees `elem_src` points to an initialized struct matching `layout`.
                    unsafe {
                        encode_struct_layout_trusted(
                            writer, predictor, schema, elem_idx, layout, elem_src, elem_depth,
                        )?;
                        elem_src = elem_src.add(elem_size);
                    }
                }
            } else {
                let mut elem_src = data_ptr;
                for _ in 0..len {
                    // SAFETY: `elem_src` points to an initialized struct matching `elem_idx`.
                    unsafe {
                        encode_struct_from(writer, predictor, schema, elem_idx, elem_src, elem_depth)?;
                        elem_src = elem_src.add(elem_size);
                    }
                }
            }
        } else if trusted {
            let mut elem_src = data_ptr;
            for _ in 0..len {
                // SAFETY: Caller guarantees schema agreement for `elem_idx` (`Choice`).
                unsafe {
                    encode_choice_from_trusted(
                        writer, predictor, schema, elem_idx, elem_src, elem_depth,
                    )?;
                    elem_src = elem_src.add(elem_size);
                }
            }
        } else {
            let mut elem_src = data_ptr;
            for _ in 0..len {
                // SAFETY: `elem_src` points to an initialized `Choice` matching `elem_idx`.
                unsafe {
                    encode_choice_from(writer, predictor, schema, elem_idx, elem_src, elem_depth)?;
                    elem_src = elem_src.add(elem_size);
                }
            }
        }
    } else {
        // SAFETY: `data_ptr` points to `len` initialized elements matching `elem_idx` / `is_choice`.
        unsafe {
            encode_seq_of_table_struct_unconstrained_cold(
                writer, predictor, schema, elem_idx, elem_size, data_ptr, len, is_choice, trusted,
                elem_depth,
            )?;
        }
    }

    Ok(())
}

/// Cold unconstrained / fragmented encoder for `SEQUENCE OF <TableStruct | Choice>`.
///
/// # Safety
/// `data_ptr` must point to `len` initialized contiguous elements of size `elem_size` matching
/// `elem_idx` (`Choice` if `is_choice`, `Struct` otherwise).
#[cold]
#[inline(never)]
#[allow(clippy::too_many_arguments)]
unsafe fn encode_seq_of_table_struct_unconstrained_cold(
    writer: &mut BitWriter<'_>,
    predictor: &mut OpenTypeLenPredictor,
    schema: &UperTableSchema<'_>,
    elem_idx: usize,
    elem_size: usize,
    data_ptr: *const u8,
    len: usize,
    is_choice: bool,
    trusted: bool,
    elem_depth: usize,
) -> Result<(), CodecError> {
    let encode_elem = |w: &mut BitWriter<'_>,
                       p: &mut OpenTypeLenPredictor,
                       elem_src: *const u8|
     -> Result<(), CodecError> {
        if is_choice {
            if trusted {
                // SAFETY: Caller guarantees schema agreement for `elem_idx` (`Choice`).
                unsafe { encode_choice_from_trusted(w, p, schema, elem_idx, elem_src, elem_depth) }
            } else {
                // SAFETY: `elem_src` points to an initialized `Choice` matching `elem_idx`.
                unsafe { encode_choice_from(w, p, schema, elem_idx, elem_src, elem_depth) }
            }
        } else if trusted {
            // SAFETY: Caller guarantees schema agreement for `elem_idx` (`Struct`).
            unsafe { encode_struct_from_trusted(w, p, schema, elem_idx, elem_src, elem_depth) }
        } else {
            // SAFETY: `elem_src` points to an initialized struct matching `elem_idx`.
            unsafe { encode_struct_from(w, p, schema, elem_idx, elem_src, elem_depth) }
        }
    };

    let mut idx = 0usize;
    loop {
        let remaining = len - idx;
        match encode_length_unconstrained(writer, remaining)? {
            LengthDeterminant::Complete(n) => {
                for _ in 0..n {
                    // SAFETY: `idx < len`, so element `idx` is initialized.
                    let elem_src = unsafe { data_ptr.add(idx * elem_size) };
                    encode_elem(writer, predictor, elem_src)?;
                    idx += 1;
                }
                break;
            }
            LengthDeterminant::Fragment(n) => {
                for _ in 0..n {
                    // SAFETY: `idx < len`, so element `idx` is initialized.
                    let elem_src = unsafe { data_ptr.add(idx * elem_size) };
                    encode_elem(writer, predictor, elem_src)?;
                    idx += 1;
                }
            }
        }
    }
    Ok(())
}

/// Decodes UPER `SEQUENCE OF INTEGER (lb..ub)` via 6-ISA `vasn_simd` batch unpack kernels.
///
/// # Safety
/// `dst` must be aligned and writable for `&'a [u8]` / `&'a [u16]` / `&'a [i8]` / `&'a [i16]`
/// matching `schema.batch_ints[desc_idx].elem_kind`.
pub(super) unsafe fn decode_batch_constrained_int<'a>(
    reader: &mut BitReader<'a>,
    arena: &mut BumpArena<'a>,
    schema: &UperTableSchema<'_>,
    desc_idx: u16,
    dst: *mut u8,
) -> Result<(), CodecError> {
    let desc = schema
        .batch_ints
        .get(desc_idx as usize)
        .ok_or(CodecError::InvalidLayout)?;
    let ek = BatchIntElemKind::try_from_u8(desc.elem_kind).ok_or(CodecError::InvalidLayout)?;
    if desc.lb > desc.ub {
        return Err(CodecError::InvalidConstraint);
    }
    let range_i64 = (desc.ub as i64) - (desc.lb as i64) + 1;
    let extensible = (desc.flags & BatchIntFlags::SIZE_EXTENSIBLE) != 0;
    let count = decode_uper_container_len(reader, desc.size_lb, desc.size_ub, extensible)?;

    match ek {
        BatchIntElemKind::U8 => {
            let lb = u8::try_from(desc.lb).map_err(|_| CodecError::InvalidConstraint)?;
            let range = u16::try_from(range_i64).map_err(|_| CodecError::InvalidConstraint)?;
            let slice = decode_batch_constrained_u8(reader, arena, count, lb, range)?;
            // SAFETY: Caller guarantees `dst` is aligned and writable for `&'a [u8]`.
            unsafe { dst.cast::<&'a [u8]>().write(slice) };
            Ok(())
        }
        BatchIntElemKind::U16 => {
            let lb = u16::try_from(desc.lb).map_err(|_| CodecError::InvalidConstraint)?;
            let range = u32::try_from(range_i64).map_err(|_| CodecError::InvalidConstraint)?;
            let slice = decode_batch_constrained_u16(reader, arena, count, lb, range)?;
            // SAFETY: Caller guarantees `dst` is aligned and writable for `&'a [u16]`.
            unsafe { dst.cast::<&'a [u16]>().write(slice) };
            Ok(())
        }
        BatchIntElemKind::I8 => {
            let lb = i8::try_from(desc.lb).map_err(|_| CodecError::InvalidConstraint)?;
            let range = u16::try_from(range_i64).map_err(|_| CodecError::InvalidConstraint)?;
            let slice = decode_batch_constrained_i8(reader, arena, count, lb, range)?;
            // SAFETY: Caller guarantees `dst` is aligned and writable for `&'a [i8]`.
            unsafe { dst.cast::<&'a [i8]>().write(slice) };
            Ok(())
        }
        BatchIntElemKind::I16 => {
            let lb = i16::try_from(desc.lb).map_err(|_| CodecError::InvalidConstraint)?;
            let range = u32::try_from(range_i64).map_err(|_| CodecError::InvalidConstraint)?;
            let slice = decode_batch_constrained_i16(reader, arena, count, lb, range)?;
            // SAFETY: Caller guarantees `dst` is aligned and writable for `&'a [i16]`.
            unsafe { dst.cast::<&'a [i16]>().write(slice) };
            Ok(())
        }
        BatchIntElemKind::Bool => {
            let slice = decode_batch_bool_bytes(reader, arena, count)?;
            // SAFETY: Caller guarantees `dst` is aligned and writable for `&'a [bool]` or a
            // transparent 1-byte `#[repr(C)]` single-`bool` wrapper struct slice (identical
            // fat-pointer layout to `&'a [u8]`, with every byte strictly `0u8` or `1u8`).
            unsafe { dst.cast::<&'a [u8]>().write(slice) };
            Ok(())
        }
    }
}

/// Encodes UPER `SEQUENCE OF INTEGER (lb..ub)` via 6-ISA `vasn_simd` batch pack kernels.
///
/// # Safety
/// `src` must point to an initialized `&[u8]` / `&[u16]` / `&[i8]` / `&[i16]` matching
/// `schema.batch_ints[desc_idx].elem_kind`.
pub(super) unsafe fn encode_batch_constrained_int(
    writer: &mut BitWriter<'_>,
    schema: &UperTableSchema<'_>,
    desc_idx: u16,
    src: *const u8,
) -> Result<(), CodecError> {
    let desc = schema
        .batch_ints
        .get(desc_idx as usize)
        .ok_or(CodecError::InvalidLayout)?;
    let ek = BatchIntElemKind::try_from_u8(desc.elem_kind).ok_or(CodecError::InvalidLayout)?;
    if desc.lb > desc.ub {
        return Err(CodecError::InvalidConstraint);
    }
    let range_i64 = (desc.ub as i64) - (desc.lb as i64) + 1;
    let extensible = (desc.flags & BatchIntFlags::SIZE_EXTENSIBLE) != 0;

    let encode_len_and_body = |writer: &mut BitWriter<'_>,
                               len: usize,
                               emit_range: &mut dyn FnMut(
        &mut BitWriter<'_>,
        usize,
        usize,
    ) -> Result<(), CodecError>|
     -> Result<(), CodecError> {
        let in_root = (len as u64) >= (desc.size_lb as u64)
            && (desc.size_ub == u32::MAX || (len as u64) <= (desc.size_ub as u64));
        let use_constrained = if extensible {
            writer.write_bit(!in_root)?;
            in_root && desc.size_ub < 65536
        } else {
            if !in_root {
                return Err(CodecError::InvalidConstraint);
            }
            desc.size_ub < 65536
        };
        if use_constrained {
            encode_length_constrained(writer, desc.size_lb as usize, desc.size_ub as usize, len)?;
            emit_range(writer, 0, len)
        } else {
            let mut idx = 0usize;
            loop {
                let remaining = len - idx;
                match encode_length_unconstrained(writer, remaining)? {
                    LengthDeterminant::Complete(n) => {
                        emit_range(writer, idx, idx + n)?;
                        break;
                    }
                    LengthDeterminant::Fragment(n) => {
                        emit_range(writer, idx, idx + n)?;
                        idx += n;
                    }
                }
            }
            Ok(())
        }
    };

    match ek {
        BatchIntElemKind::U8 => {
            let lb = u8::try_from(desc.lb).map_err(|_| CodecError::InvalidConstraint)?;
            let range = u16::try_from(range_i64).map_err(|_| CodecError::InvalidConstraint)?;
            // SAFETY: Caller guarantees `src` points to an initialized `&[u8]`.
            let slice = unsafe { src.cast::<&[u8]>().read() };
            let mut emit = |w: &mut BitWriter<'_>, s: usize, e: usize| {
                encode_batch_constrained_u8(w, &slice[s..e], lb, range)
            };
            encode_len_and_body(writer, slice.len(), &mut emit)
        }
        BatchIntElemKind::U16 => {
            let lb = u16::try_from(desc.lb).map_err(|_| CodecError::InvalidConstraint)?;
            let range = u32::try_from(range_i64).map_err(|_| CodecError::InvalidConstraint)?;
            // SAFETY: Caller guarantees `src` points to an initialized `&[u16]`.
            let slice = unsafe { src.cast::<&[u16]>().read() };
            let mut emit = |w: &mut BitWriter<'_>, s: usize, e: usize| {
                encode_batch_constrained_u16(w, &slice[s..e], lb, range)
            };
            encode_len_and_body(writer, slice.len(), &mut emit)
        }
        BatchIntElemKind::I8 => {
            let lb = i8::try_from(desc.lb).map_err(|_| CodecError::InvalidConstraint)?;
            let range = u16::try_from(range_i64).map_err(|_| CodecError::InvalidConstraint)?;
            // SAFETY: Caller guarantees `src` points to an initialized `&[i8]`.
            let slice = unsafe { src.cast::<&[i8]>().read() };
            let mut emit = |w: &mut BitWriter<'_>, s: usize, e: usize| {
                encode_batch_constrained_i8(w, &slice[s..e], lb, range)
            };
            encode_len_and_body(writer, slice.len(), &mut emit)
        }
        BatchIntElemKind::I16 => {
            let lb = i16::try_from(desc.lb).map_err(|_| CodecError::InvalidConstraint)?;
            let range = u32::try_from(range_i64).map_err(|_| CodecError::InvalidConstraint)?;
            // SAFETY: Caller guarantees `src` points to an initialized `&[i16]`.
            let slice = unsafe { src.cast::<&[i16]>().read() };
            let mut emit = |w: &mut BitWriter<'_>, s: usize, e: usize| {
                encode_batch_constrained_i16(w, &slice[s..e], lb, range)
            };
            encode_len_and_body(writer, slice.len(), &mut emit)
        }
        BatchIntElemKind::Bool => {
            // SAFETY: Caller guarantees `src` points to an initialized `&[bool]` or transparent
            // 1-byte `#[repr(C)]` single-`bool` wrapper struct slice (same fat pointer as `&[u8]`).
            let slice = unsafe { src.cast::<&[u8]>().read() };
            let mut emit = |w: &mut BitWriter<'_>, s: usize, e: usize| {
                encode_batch_bool_bytes(w, &slice[s..e])
            };
            encode_len_and_body(writer, slice.len(), &mut emit)
        }
    }
}

// ===========================================================================
// Stage 3B-Runtime: SEQUENCE Known Extensions, CHOICE, and Keyed OpenType VM
// ===========================================================================

