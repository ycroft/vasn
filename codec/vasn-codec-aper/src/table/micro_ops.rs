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
use super::choice::*;
use super::flat_ie::*;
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

/// Monomorphized `BitWindowRun` decoder (`ONE read_bits` call; validates every slot when `!TRUSTED`).
///
/// # Safety
/// `dst` must point to at least `rem_bytes` writable bytes (`rem_bytes` unused when `TRUSTED`).
/// When `TRUSTED == true`, caller guarantees `run_idx`, its slots slice, and every slot
/// offset/alignment inside `dst` are valid.
#[inline]
pub(super) unsafe fn decode_bit_window_run<const TRUSTED: bool>(
    reader: &mut BitReader<'_>,
    schema: &AperTableSchema<'_>,
    run_idx: u16,
    dst: *mut u8,
    rem_bytes: usize,
) -> Result<(), CodecError> {
    let run = if TRUSTED {
        debug_assert!((run_idx as usize) < schema.bit_window_runs.len());
        // SAFETY: Caller guarantees `run_idx < schema.bit_window_runs.len()`.
        unsafe { schema.bit_window_runs.get_unchecked(run_idx as usize) }
    } else {
        let r = schema
            .bit_window_runs
            .get(run_idx as usize)
            .ok_or(CodecError::InvalidLayout)?;
        if r.total_bits == 0 || r.total_bits > 64 {
            return Err(CodecError::InvalidLayout);
        }
        r
    };
    debug_assert!(run.total_bits >= 1 && run.total_bits <= 64);
    let start = run.slots_start as usize;
    let slots = if TRUSTED {
        let end = start + run.slot_count as usize;
        debug_assert!(end <= schema.bit_window_slots.len());
        // SAFETY: Caller guarantees `start..end` is in bounds of `bit_window_slots`.
        unsafe { schema.bit_window_slots.get_unchecked(start..end) }
    } else {
        let end = start
            .checked_add(run.slot_count as usize)
            .ok_or(CodecError::InvalidLayout)?;
        schema
            .bit_window_slots
            .get(start..end)
            .ok_or(CodecError::InvalidLayout)?
    };

    if !TRUSTED {
        for slot in slots {
            let sk =
                BitWindowSlotKind::try_from_u8(slot.storage_kind).ok_or(CodecError::InvalidLayout)?;
            if (slot.bit_shift as u16) + (slot.bit_width as u16) > run.total_bits as u16 {
                return Err(CodecError::InvalidLayout);
            }
            let (sz, align) = sk.size_align();
            // SAFETY: `dst` spans `rem_bytes` writable bytes.
            let _ = unsafe { checked_mut_ptr(dst, rem_bytes, slot.byte_offset as usize, sz, align)? };
        }
    }

    let win = reader.read_bits(run.total_bits as u32)?;
    for slot in slots {
        let sk = BitWindowSlotKind::try_from_u8(slot.storage_kind).ok_or(CodecError::InvalidLayout)?;
        // SAFETY: Slot bounds & alignment are valid (verified upfront when `!TRUSTED`).
        unsafe {
            write_bit_window_slot(win, slot, sk, dst.add(slot.byte_offset as usize))?;
        }
    }
    Ok(())
}

/// Monomorphized `BitWindowRun` encoder (`ONE write_bits` call; validates every slot when `!TRUSTED`).
///
/// # Safety
/// `src` must point to at least `rem_bytes` initialized readable bytes (`rem_bytes` unused when
/// `TRUSTED`). When `TRUSTED == true`, caller guarantees `run_idx`, its slots slice, and every
/// slot offset/alignment inside `src` are valid.
#[inline]
pub(super) unsafe fn encode_bit_window_run<const TRUSTED: bool>(
    writer: &mut BitWriter<'_>,
    schema: &AperTableSchema<'_>,
    run_idx: u16,
    src: *const u8,
    rem_bytes: usize,
) -> Result<(), CodecError> {
    let run = if TRUSTED {
        debug_assert!((run_idx as usize) < schema.bit_window_runs.len());
        // SAFETY: Caller guarantees `run_idx < schema.bit_window_runs.len()`.
        unsafe { schema.bit_window_runs.get_unchecked(run_idx as usize) }
    } else {
        let r = schema
            .bit_window_runs
            .get(run_idx as usize)
            .ok_or(CodecError::InvalidLayout)?;
        if r.total_bits == 0 || r.total_bits > 64 {
            return Err(CodecError::InvalidLayout);
        }
        r
    };
    debug_assert!(run.total_bits >= 1 && run.total_bits <= 64);
    let start = run.slots_start as usize;
    let slots = if TRUSTED {
        let end = start + run.slot_count as usize;
        debug_assert!(end <= schema.bit_window_slots.len());
        // SAFETY: Caller guarantees `start..end` is in bounds of `bit_window_slots`.
        unsafe { schema.bit_window_slots.get_unchecked(start..end) }
    } else {
        let end = start
            .checked_add(run.slot_count as usize)
            .ok_or(CodecError::InvalidLayout)?;
        schema
            .bit_window_slots
            .get(start..end)
            .ok_or(CodecError::InvalidLayout)?
    };

    let mut acc = 0u64;
    for slot in slots {
        let sk = BitWindowSlotKind::try_from_u8(slot.storage_kind).ok_or(CodecError::InvalidLayout)?;
        let p = if TRUSTED {
            // SAFETY: Caller guarantees `src.add(slot.byte_offset)` points to an initialized `sk`.
            unsafe { src.add(slot.byte_offset as usize) }
        } else {
            if (slot.bit_shift as u16) + (slot.bit_width as u16) > run.total_bits as u16 {
                return Err(CodecError::InvalidLayout);
            }
            let (sz, align) = sk.size_align();
            // SAFETY: `src` spans `rem_bytes` initialized readable bytes.
            unsafe { checked_const_ptr(src, rem_bytes, slot.byte_offset as usize, sz, align)? }
        };
        // SAFETY: `p` is aligned and points to an initialized `sk`.
        acc |= unsafe { read_bit_window_slot(slot, sk, p)? };
    }
    writer.write_bits(acc, run.total_bits as u32)
}

/// Decodes an APER `SEQUENCE OF` length determinant (X.691 §20 / §11.9.3).
#[inline]
pub(super) fn decode_aper_container_len(
    reader: &mut BitReader<'_>,
    lb: u32,
    ub: u32,
    extensible: bool,
) -> Result<usize, CodecError> {
    let in_ext = if extensible { reader.read_bit()? } else { false };
    if !in_ext && ub < 65536 {
        Ok(decode_length_constrained(reader, lb, ub)? as usize)
    } else {
        let n = match decode_length_unconstrained(reader)? {
            UnconstrainedLen::Complete(n) => n,
            UnconstrainedLen::Fragment(_) => return Err(CodecError::CapacityExceeded),
        };
        if !in_ext && (n < lb as usize || (ub != u32::MAX && n > ub as usize)) {
            return Err(CodecError::InvalidConstraint);
        }
        Ok(n)
    }
}

/// Decodes APER `SEQUENCE OF <TableStruct | Choice>` directly into `BumpArena` and writes the fat slice pointer to `dst`.
///
/// # Safety
/// `dst` must be aligned and writable for `&'a [Elem]` matching `schema.seq_of_tables[desc_idx]`.
pub(super) unsafe fn decode_seq_of_table_struct<'a, const TRUSTED: bool>(
    reader: &mut BitReader<'a>,
    arena: &mut BumpArena<'a>,
    schema: &AperTableSchema<'_>,
    desc_idx: u16,
    dst: *mut u8,
    depth: usize,
) -> Result<(), CodecError> {
    let desc = if TRUSTED {
        debug_assert!((desc_idx as usize) < schema.seq_of_tables.len());
        // SAFETY: Caller guarantees `desc_idx < schema.seq_of_tables.len()`.
        unsafe { schema.seq_of_tables.get_unchecked(desc_idx as usize) }
    } else {
        schema
            .seq_of_tables
            .get(desc_idx as usize)
            .ok_or(CodecError::InvalidLayout)?
    };
    if (desc.flags & SeqOfTableFlags::SINGLE_IE) != 0 {
        let ops = schema.flat_ie.ops.ok_or(CodecError::InvalidLayout)?;
        // SAFETY: Caller guarantees `dst` is aligned and writable for `&'a [Item]`.
        return unsafe {
            (ops.decode_seq_of_single_ie)(reader, arena, schema, desc, dst, depth, TRUSTED)
        };
    }
    let is_choice = (desc.flags & SeqOfTableFlags::IS_CHOICE) != 0;
    let elem_idx = desc.elem_struct_idx as u32;
    let (elem_size, elem_align) = if is_choice {
        let cl = if TRUSTED {
            debug_assert!((elem_idx as usize) < schema.choices.len());
            // SAFETY: Caller guarantees `elem_idx < schema.choices.len()`.
            unsafe { schema.choices.get_unchecked(elem_idx as usize) }
        } else {
            schema
                .choices
                .get(elem_idx as usize)
                .ok_or(CodecError::InvalidLayout)?
        };
        (cl.choice_size as usize, cl.choice_align as usize)
    } else {
        let sl = if TRUSTED {
            debug_assert!((elem_idx as usize) < schema.structs.len());
            // SAFETY: Caller guarantees `elem_idx < schema.structs.len()`.
            unsafe { schema.structs.get_unchecked(elem_idx as usize) }
        } else {
            schema
                .structs
                .get(elem_idx as usize)
                .ok_or(CodecError::InvalidLayout)?
        };
        (sl.struct_size as usize, sl.struct_align as usize)
    };
    if !TRUSTED && (elem_align == 0 || !elem_align.is_power_of_two()) {
        return Err(CodecError::InvalidLayout);
    }

    let extensible = (desc.flags & SeqOfTableFlags::EXTENSIBLE) != 0;
    let count = decode_aper_container_len(reader, desc.lb, desc.ub, extensible)?;

    if count == 0 {
        let empty_ptr: *const [()] =
            ptr::slice_from_raw_parts(ptr::without_provenance::<()>(elem_align), 0);
        // SAFETY: `dst` is aligned and writable for `&'a [Elem]`; `empty_ptr` carries a non-null,
        // `elem_align`-aligned dangling pointer and length 0.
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
    for i in 0..count {
        // SAFETY: `i * elem_size < total_bytes` (or `elem_size == 0`, so offset is 0);
        // `raw_ptr` is aligned to `elem_align` and valid for `total_bytes` bytes in `'a`.
        let elem_dst = unsafe { raw_ptr.add(i * elem_size) };
        let step = if is_choice {
            if TRUSTED {
                // SAFETY: Caller of `*_trusted` guarantees schema agreement for `elem_idx`.
                unsafe {
                    decode_choice_into_trusted(reader, arena, schema, elem_idx, elem_dst, depth + 1)
                }
            } else {
                // SAFETY: `elem_dst` spans `elem_size` bytes aligned to `elem_align`.
                unsafe { decode_choice_into(reader, arena, schema, elem_idx, elem_dst, depth + 1) }
            }
        } else if TRUSTED {
            // SAFETY: Caller of `*_trusted` guarantees schema agreement for `elem_idx`.
            unsafe {
                decode_struct_into_trusted(reader, arena, schema, elem_idx, elem_dst, depth + 1)
            }
        } else {
            // SAFETY: `elem_dst` spans `elem_size` bytes aligned to `elem_align`.
            unsafe { decode_struct_into(reader, arena, schema, elem_idx, elem_dst, depth + 1) }
        };
        if let Err(e) = step {
            res = Err(e);
            break;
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

/// Encodes APER `SEQUENCE OF <TableStruct | Choice>` read from the fat slice pointer at `src`.
///
/// # Safety
/// `src` must point to an initialized `&[Elem]` matching `schema.seq_of_tables[desc_idx]`.
pub(super) unsafe fn encode_seq_of_table_struct<const TRUSTED: bool>(
    writer: &mut BitWriter<'_>,
    predictor: &mut OpenTypeLenPredictor,
    schema: &AperTableSchema<'_>,
    desc_idx: u16,
    src: *const u8,
    depth: usize,
) -> Result<(), CodecError> {
    let desc = if TRUSTED {
        debug_assert!((desc_idx as usize) < schema.seq_of_tables.len());
        // SAFETY: Caller guarantees `desc_idx < schema.seq_of_tables.len()`.
        unsafe { schema.seq_of_tables.get_unchecked(desc_idx as usize) }
    } else {
        schema
            .seq_of_tables
            .get(desc_idx as usize)
            .ok_or(CodecError::InvalidLayout)?
    };
    if (desc.flags & SeqOfTableFlags::SINGLE_IE) != 0 {
        let ops = schema.flat_ie.ops.ok_or(CodecError::InvalidLayout)?;
        // SAFETY: Caller guarantees `src` holds an initialized `&[Item]`.
        return unsafe {
            (ops.encode_seq_of_single_ie)(writer, predictor, schema, desc, src, depth, TRUSTED)
        };
    }
    let is_choice = (desc.flags & SeqOfTableFlags::IS_CHOICE) != 0;
    let elem_idx = desc.elem_struct_idx as u32;
    let elem_size = if is_choice {
        if TRUSTED {
            debug_assert!((elem_idx as usize) < schema.choices.len());
            // SAFETY: Caller guarantees `elem_idx < schema.choices.len()`.
            unsafe { schema.choices.get_unchecked(elem_idx as usize).choice_size as usize }
        } else {
            schema
                .choices
                .get(elem_idx as usize)
                .ok_or(CodecError::InvalidLayout)?
                .choice_size as usize
        }
    } else if TRUSTED {
        debug_assert!((elem_idx as usize) < schema.structs.len());
        // SAFETY: Caller guarantees `elem_idx < schema.structs.len()`.
        unsafe { schema.structs.get_unchecked(elem_idx as usize).struct_size as usize }
    } else {
        schema
            .structs
            .get(elem_idx as usize)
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

    let encode_elem = |w: &mut BitWriter<'_>,
                       p: &mut OpenTypeLenPredictor,
                       elem_src: *const u8|
     -> Result<(), CodecError> {
        if is_choice {
            if TRUSTED {
                // SAFETY: Caller guarantees schema agreement for `elem_idx` (`Choice`).
                unsafe { encode_choice_from_trusted(w, p, schema, elem_idx, elem_src, depth + 1) }
            } else {
                // SAFETY: `elem_src` points to an initialized `Choice` matching `elem_idx`.
                unsafe { encode_choice_from(w, p, schema, elem_idx, elem_src, depth + 1) }
            }
        } else if TRUSTED {
            // SAFETY: Caller guarantees schema agreement for `elem_idx` (`Struct`).
            unsafe { encode_struct_from_trusted(w, p, schema, elem_idx, elem_src, depth + 1) }
        } else {
            // SAFETY: `elem_src` points to an initialized struct matching `elem_idx`.
            unsafe { encode_struct_from(w, p, schema, elem_idx, elem_src, depth + 1) }
        }
    };

    if use_constrained {
        encode_length_constrained(writer, len as u32, desc.lb, desc.ub)?;
        for i in 0..len {
            // SAFETY: `i < len`, so `data_ptr.add(i * elem_size)` points to initialized element `i`.
            let elem_src = unsafe { data_ptr.add(i * elem_size) };
            encode_elem(writer, predictor, elem_src)?;
        }
    } else {
        let mut idx = 0usize;
        loop {
            let remaining = len - idx;
            match encode_length_unconstrained(writer, remaining)? {
                UnconstrainedLen::Complete(n) => {
                    for _ in 0..n {
                        // SAFETY: `idx < len`, so element `idx` is initialized.
                        let elem_src = unsafe { data_ptr.add(idx * elem_size) };
                        encode_elem(writer, predictor, elem_src)?;
                        idx += 1;
                    }
                    break;
                }
                UnconstrainedLen::Fragment(n) => {
                    for _ in 0..n {
                        // SAFETY: `idx < len`, so element `idx` is initialized.
                        let elem_src = unsafe { data_ptr.add(idx * elem_size) };
                        encode_elem(writer, predictor, elem_src)?;
                        idx += 1;
                    }
                }
            }
        }
    }

    Ok(())
}

// ===========================================================================
// Stage 3B-Runtime: APER SEQUENCE Known Extensions, CHOICE, and Keyed OpenType VM
// ===========================================================================

