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
use super::choice::*;
use super::fields_ir::*;
use super::ioc::*;
use super::micro_ops::*;
use super::schema::*;
use super::sequence::*;

/// Fast trusted field decoder: resolves common primitives & micro-ops inline with ZERO IR lookups.
///
/// # Safety
/// `dst` must point to properly aligned, writable storage matching `field` for lifetime `'a`,
/// and `struct_base` must point to the enclosing struct (for `KeyedOpenType` sibling key reads).
// Kept out-of-line in `fields_fast` (no `#[inline]`) so `sequence`/`choice`/`extensions`/`micro_ops`
// share one canonical dispatch hub instead of duplicating it across CGUs and overflowing LLVM's inline budget.
#[allow(clippy::too_many_arguments)]
pub(super) unsafe fn decode_field_trusted<'a>(
    reader: &mut BitReader<'a>,
    arena: &mut BumpArena<'a>,
    schema: &UperTableSchema<'_>,
    field: &FieldLayoutEntry,
    struct_base: *const u8,
    dst: *mut u8,
    depth: usize,
) -> Result<(), CodecError> {
    let kind = field.kind().ok_or(CodecError::InvalidLayout)?;
    match kind {
        FieldStorageKind::Bool => {
            let v = decode_bool(reader)?;
            // SAFETY: Caller guarantees `dst` is aligned and writable for `bool`.
            unsafe { dst.cast::<bool>().write(v) };
            Ok(())
        }
        FieldStorageKind::InlineBytes => {
            let n = field.aux_idx as usize;
            // SAFETY: Caller guarantees `dst` spans `n` writable bytes.
            let dst_slice = unsafe { slice::from_raw_parts_mut(dst, n) };
            reader.read_unaligned_bytes(dst_slice)
        }
        FieldStorageKind::Null => Ok(()),
        FieldStorageKind::OpenTypeSlice => {
            let raw = decode_open_type_slice(reader, arena)?;
            // SAFETY: Caller guarantees `dst` is aligned and writable for `&'a [u8]`.
            unsafe { dst.cast::<&'a [u8]>().write(raw) };
            Ok(())
        }
        FieldStorageKind::FastRootEnumU8
        | FieldStorageKind::FastRootEnumU16
        | FieldStorageKind::FastRootEnumU32
        | FieldStorageKind::FastFixedBitsU8
        | FieldStorageKind::FastFixedBitsU16
        | FieldStorageKind::FastFixedBitsU32
        | FieldStorageKind::FastFixedBitsU64
        | FieldStorageKind::FastConstrainedU8
        | FieldStorageKind::FastConstrainedU16
        | FieldStorageKind::FastConstrainedU32
        | FieldStorageKind::FastConstrainedI8
        | FieldStorageKind::FastConstrainedI16
        | FieldStorageKind::FastConstrainedI32
        | FieldStorageKind::FastExtEnum => {
            // SAFETY: Caller guarantees `dst` is aligned and writable for `kind`.
            unsafe { decode_fast_primitive_inline(reader, field, kind, dst) }
        }
        FieldStorageKind::BitWindowRun => {
            // SAFETY: Caller guarantees `dst` and all slots in `bit_window_runs[aux_idx]` are valid.
            unsafe { decode_bit_window_run_trusted(reader, schema, field.aux_idx, dst) }
        }
        FieldStorageKind::SeqOfTableStruct => {
            // SAFETY: Caller guarantees `dst` is aligned and writable for `&'a [Elem]`.
            unsafe {
                decode_seq_of_table_struct(reader, arena, schema, field.aux_idx, dst, depth, true)
            }
        }
        FieldStorageKind::BatchConstrainedInt => {
            // SAFETY: Caller guarantees `dst` is aligned and writable for `&'a [T]`.
            unsafe { decode_batch_constrained_int(reader, arena, schema, field.aux_idx, dst) }
        }
        FieldStorageKind::Choice => {
            // SAFETY: Caller guarantees `dst` matches `schema.choices[field.aux_idx]`.
            unsafe {
                decode_choice_into_trusted(
                    reader,
                    arena,
                    schema,
                    field.aux_idx as usize,
                    dst,
                    depth + 1,
                )
            }
        }
        FieldStorageKind::KeyedOpenType => {
            // SAFETY: Caller guarantees `dst` matches `schema.ioc_tables[field.aux_idx]` and
            // `struct_base + key_offset` holds the initialized sibling key.
            unsafe {
                decode_keyed_open_type::<true>(
                    reader,
                    arena,
                    schema,
                    field.aux_idx,
                    struct_base,
                    usize::MAX,
                    dst,
                    depth,
                )
            }
        }
        FieldStorageKind::NestedStruct => {
            let next_depth = depth + 1;
            if next_depth >= MAX_NESTING_DEPTH as usize {
                return Err(CodecError::DepthExceeded);
            }
            let idx = field.aux_idx as usize;
            debug_assert!(idx < schema.structs.len());
            // SAFETY: Caller guarantees `idx < schema.structs.len()` and `dst` matches `layout`.
            unsafe {
                let layout = schema.structs.get_unchecked(idx);
                decode_struct_layout_trusted(reader, arena, schema, layout, dst, next_depth)
            }
        }
        FieldStorageKind::Custom => {
            let dispatch_fn = schema.custom_decode_dispatch.ok_or(CodecError::InvalidLayout)?;
            debug_assert!((field.aux_idx as usize) < schema.custom_meta.len());
            // SAFETY: Caller guarantees `dst` matches `schema.custom_meta[field.aux_idx]`.
            unsafe { dispatch_fn(field.aux_idx, reader, arena, dst) }
        }
        _ => {
            // SAFETY: Caller guarantees `dst` is aligned and writable for `kind`.
            unsafe { decode_field_ir(reader, arena, schema, field, kind, dst) }
        }
    }
}

/// Fast trusted field encoder: resolves common primitives & micro-ops inline with ZERO IR lookups.
///
/// # Safety
/// `src` must point to an initialized, properly aligned value matching `field`.
// Kept out-of-line in `fields_fast` (no `#[inline]`) to avoid cross-CGU duplication.
pub(super) unsafe fn encode_field_trusted(
    writer: &mut BitWriter<'_>,
    predictor: &mut OpenTypeLenPredictor,
    schema: &UperTableSchema<'_>,
    field: &FieldLayoutEntry,
    src: *const u8,
    depth: usize,
) -> Result<(), CodecError> {
    let kind = field.kind().ok_or(CodecError::InvalidLayout)?;
    match kind {
        FieldStorageKind::Bool => {
            // SAFETY: Caller guarantees `src` points to an initialized `bool`.
            let v = unsafe { src.cast::<bool>().read() };
            encode_bool(writer, v)
        }
        FieldStorageKind::InlineBytes => {
            let n = field.aux_idx as usize;
            // SAFETY: Caller guarantees `src` spans `n` initialized bytes.
            let src_slice = unsafe { slice::from_raw_parts(src, n) };
            writer.write_unaligned_bytes(src_slice)
        }
        FieldStorageKind::Null => Ok(()),
        FieldStorageKind::OpenTypeSlice => {
            // SAFETY: Caller guarantees `src` points to an initialized `&[u8]`.
            let raw = unsafe { src.cast::<&[u8]>().read() };
            encode_open_type_raw(writer, raw)
        }
        FieldStorageKind::FastRootEnumU8
        | FieldStorageKind::FastRootEnumU16
        | FieldStorageKind::FastRootEnumU32
        | FieldStorageKind::FastFixedBitsU8
        | FieldStorageKind::FastFixedBitsU16
        | FieldStorageKind::FastFixedBitsU32
        | FieldStorageKind::FastFixedBitsU64
        | FieldStorageKind::FastConstrainedU8
        | FieldStorageKind::FastConstrainedU16
        | FieldStorageKind::FastConstrainedU32
        | FieldStorageKind::FastConstrainedI8
        | FieldStorageKind::FastConstrainedI16
        | FieldStorageKind::FastConstrainedI32
        | FieldStorageKind::FastExtEnum => {
            // SAFETY: Caller guarantees `src` points to an initialized value for `kind`.
            unsafe { encode_fast_primitive_inline(writer, field, kind, src) }
        }
        FieldStorageKind::BitWindowRun => {
            // SAFETY: Caller guarantees `src` and all slots in `bit_window_runs[aux_idx]` are valid.
            unsafe { encode_bit_window_run_trusted(writer, schema, field.aux_idx, src) }
        }
        FieldStorageKind::SeqOfTableStruct => {
            // SAFETY: Caller guarantees `src` points to an initialized `&[Elem]`.
            unsafe {
                encode_seq_of_table_struct(
                    writer,
                    predictor,
                    schema,
                    field.aux_idx,
                    src,
                    depth,
                    true,
                )
            }
        }
        FieldStorageKind::BatchConstrainedInt => {
            // SAFETY: Caller guarantees `src` points to an initialized `&[T]`.
            unsafe { encode_batch_constrained_int(writer, schema, field.aux_idx, src) }
        }
        FieldStorageKind::Choice => {
            // SAFETY: Caller guarantees `src` matches `schema.choices[field.aux_idx]`.
            unsafe {
                encode_choice_from_trusted(
                    writer,
                    predictor,
                    schema,
                    field.aux_idx as usize,
                    src,
                    depth + 1,
                )
            }
        }
        FieldStorageKind::KeyedOpenType => {
            // SAFETY: Caller guarantees `src` matches `schema.ioc_tables[field.aux_idx]`.
            unsafe {
                encode_keyed_open_type::<true>(writer, predictor, schema, field.aux_idx, src, depth)
            }
        }
        FieldStorageKind::NestedStruct => {
            let next_depth = depth + 1;
            if next_depth >= MAX_NESTING_DEPTH as usize {
                return Err(CodecError::DepthExceeded);
            }
            let idx = field.aux_idx as usize;
            debug_assert!(idx < schema.structs.len());
            // SAFETY: Caller guarantees `idx < schema.structs.len()` and `src` matches `layout`.
            unsafe {
                let layout = schema.structs.get_unchecked(idx);
                encode_struct_layout_trusted(writer, predictor, schema, idx, layout, src, next_depth)
            }
        }
        FieldStorageKind::Custom => {
            let dispatch_fn = schema.custom_encode_dispatch.ok_or(CodecError::InvalidLayout)?;
            debug_assert!((field.aux_idx as usize) < schema.custom_meta.len());
            // SAFETY: Caller guarantees `src` matches `schema.custom_meta[field.aux_idx]`.
            unsafe { dispatch_fn(field.aux_idx, writer, predictor, src) }
        }
        _ => {
            // SAFETY: Caller guarantees `src` points to an initialized value for `kind`.
            unsafe { encode_field_ir(writer, schema, field, kind, src) }
        }
    }
}

/// Inline UPER constrained integer decoder (`lb: i64`, `range = ub - lb + 1`, `range >= 1`).
#[inline(always)]
pub(super) fn decode_fast_constrained_i64(
    reader: &mut BitReader<'_>,
    lb: i64,
    range: u64,
) -> Result<i64, CodecError> {
    if range == 0 {
        return Err(CodecError::InvalidConstraint);
    }
    if range == 1 {
        return Ok(lb);
    }
    let bits = 64 - (range - 1).leading_zeros();
    let off = reader.read_bits(bits)?;
    if off >= range {
        return Err(CodecError::InvalidConstraint);
    }
    Ok(lb + off as i64)
}

/// Inline UPER constrained integer encoder (`lb: i64`, `range = ub - lb + 1`, `range >= 1`).
#[inline(always)]
pub(super) fn encode_fast_constrained_i64(
    writer: &mut BitWriter<'_>,
    lb: i64,
    range: u64,
    val: i64,
) -> Result<(), CodecError> {
    if range == 0 || val < lb {
        return Err(CodecError::InvalidConstraint);
    }
    let off = (val - lb) as u64;
    if off >= range {
        return Err(CodecError::InvalidConstraint);
    }
    if range == 1 {
        return Ok(());
    }
    let bits = 64 - (range - 1).leading_zeros();
    writer.write_bits(off, bits)
}

/// Family-folded fast-primitive decoder (`FastRootEnum*`, `FastFixedBits*`, `FastConstrained*`,
/// `FastExtEnum`) inlined into [`decode_field_trusted`] so all trusted fields dispatch through a
/// single jump table (eliminating secondary call + indirect branch mispredicts).
///
/// # Safety
/// `dst` must be aligned and writable for the scalar type corresponding to `kind`.
#[inline(always)]
unsafe fn decode_fast_primitive_inline(
    reader: &mut BitReader<'_>,
    field: &FieldLayoutEntry,
    kind: FieldStorageKind,
    dst: *mut u8,
) -> Result<(), CodecError> {
    match kind {
        FieldStorageKind::FastRootEnumU8
        | FieldStorageKind::FastRootEnumU16
        | FieldStorageKind::FastRootEnumU32 => {
            let root_count =
                if matches!(kind, FieldStorageKind::FastRootEnumU32) && field.aux_idx == 0 {
                    field.type_id.0
                } else {
                    field.aux_idx as u32
                };
            let v = if root_count == 1 {
                // X.691 §14.2: Single-variant non-extensible ENUMERATED occupies 0 bits on wire.
                0u32
            } else {
                let EnumIndex::Root(r) = decode_enumerated(reader, root_count, false)? else {
                    return Err(CodecError::InvalidEnumIndex);
                };
                r
            };
            match kind {
                FieldStorageKind::FastRootEnumU8 => {
                    let b = u8::try_from(v).map_err(|_| CodecError::InvalidEnumIndex)?;
                    // SAFETY: Caller guarantees `dst` is aligned and writable for `u8`.
                    unsafe { dst.cast::<u8>().write(b) };
                }
                FieldStorageKind::FastRootEnumU16 => {
                    let w = u16::try_from(v).map_err(|_| CodecError::InvalidEnumIndex)?;
                    // SAFETY: Caller guarantees `dst` is aligned and writable for `u16`.
                    unsafe { dst.cast::<u16>().write(w) };
                }
                _ => {
                    // SAFETY: Caller guarantees `dst` is aligned and writable for `u32`.
                    unsafe { dst.cast::<u32>().write(v) };
                }
            }
            Ok(())
        }
        FieldStorageKind::FastFixedBitsU8
        | FieldStorageKind::FastFixedBitsU16
        | FieldStorageKind::FastFixedBitsU32
        | FieldStorageKind::FastFixedBitsU64 => {
            let n = field.aux_idx as u32;
            let max_bits = match kind {
                FieldStorageKind::FastFixedBitsU8 => 8u32,
                FieldStorageKind::FastFixedBitsU16 => 16,
                FieldStorageKind::FastFixedBitsU32 => 32,
                _ => 64,
            };
            if n > max_bits {
                return Err(CodecError::InvalidConstraint);
            }
            let v = decode_bit_string_fixed_u64(reader, n)?;
            match kind {
                FieldStorageKind::FastFixedBitsU8 => {
                    // SAFETY: Caller guarantees `dst` is aligned and writable for `u8`.
                    unsafe { dst.cast::<u8>().write(v as u8) };
                }
                FieldStorageKind::FastFixedBitsU16 => {
                    // SAFETY: Caller guarantees `dst` is aligned and writable for `u16`.
                    unsafe { dst.cast::<u16>().write(v as u16) };
                }
                FieldStorageKind::FastFixedBitsU32 => {
                    // SAFETY: Caller guarantees `dst` is aligned and writable for `u32`.
                    unsafe { dst.cast::<u32>().write(v as u32) };
                }
                _ => {
                    // SAFETY: Caller guarantees `dst` is aligned and writable for `u64`.
                    unsafe { dst.cast::<u64>().write(v) };
                }
            }
            Ok(())
        }
        FieldStorageKind::FastConstrainedU8
        | FieldStorageKind::FastConstrainedU16
        | FieldStorageKind::FastConstrainedU32
        | FieldStorageKind::FastConstrainedI8
        | FieldStorageKind::FastConstrainedI16
        | FieldStorageKind::FastConstrainedI32 => {
            let v = decode_fast_constrained_i64(
                reader,
                field.aux_idx as i16 as i64,
                field.type_id.0 as u64,
            )?;
            match kind {
                FieldStorageKind::FastConstrainedU8 => {
                    let x = u8::try_from(v).map_err(|_| CodecError::InvalidConstraint)?;
                    // SAFETY: Caller guarantees `dst` is aligned and writable for `u8`.
                    unsafe { dst.cast::<u8>().write(x) };
                }
                FieldStorageKind::FastConstrainedU16 => {
                    let x = u16::try_from(v).map_err(|_| CodecError::InvalidConstraint)?;
                    // SAFETY: Caller guarantees `dst` is aligned and writable for `u16`.
                    unsafe { dst.cast::<u16>().write(x) };
                }
                FieldStorageKind::FastConstrainedU32 => {
                    let x = u32::try_from(v).map_err(|_| CodecError::InvalidConstraint)?;
                    // SAFETY: Caller guarantees `dst` is aligned and writable for `u32`.
                    unsafe { dst.cast::<u32>().write(x) };
                }
                FieldStorageKind::FastConstrainedI8 => {
                    let x = i8::try_from(v).map_err(|_| CodecError::InvalidConstraint)?;
                    // SAFETY: Caller guarantees `dst` is aligned and writable for `i8`.
                    unsafe { dst.cast::<i8>().write(x) };
                }
                FieldStorageKind::FastConstrainedI16 => {
                    let x = i16::try_from(v).map_err(|_| CodecError::InvalidConstraint)?;
                    // SAFETY: Caller guarantees `dst` is aligned and writable for `i16`.
                    unsafe { dst.cast::<i16>().write(x) };
                }
                _ => {
                    let x = i32::try_from(v).map_err(|_| CodecError::InvalidConstraint)?;
                    // SAFETY: Caller guarantees `dst` is aligned and writable for `i32`.
                    unsafe { dst.cast::<i32>().write(x) };
                }
            }
            Ok(())
        }
        FieldStorageKind::FastExtEnum => {
            let root_count = field.aux_idx as u32;
            match decode_enumerated(reader, root_count, true)? {
                EnumIndex::Root(r) => {
                    // SAFETY: Caller guarantees `dst` is aligned to 4 and writable for 8B `#[repr(C, u16)]` enum.
                    unsafe { dst.cast::<u16>().write(r as u16) };
                }
                EnumIndex::Extension(e) => {
                    // SAFETY: RFC 2195 `#[repr(C, u16)]` enum with `UnknownExt(u32)` places tag at 0 and `u32` at offset 4.
                    unsafe {
                        dst.add(4).cast::<u32>().write(e);
                        dst.cast::<u16>().write(field.aux_idx);
                    }
                }
            }
            Ok(())
        }
        _ => Err(CodecError::InvalidLayout),
    }
}

/// Outlined fast-primitive decoder entry for checked (`fields_ir`) callers.
///
/// # Safety
/// `dst` must be aligned and writable for the scalar type corresponding to `kind`.
#[inline(never)]
pub(super) unsafe fn decode_fast_primitive(
    reader: &mut BitReader<'_>,
    field: &FieldLayoutEntry,
    kind: FieldStorageKind,
    dst: *mut u8,
) -> Result<(), CodecError> {
    // SAFETY: Caller upholds all alignment and writability preconditions for `kind`.
    unsafe { decode_fast_primitive_inline(reader, field, kind, dst) }
}

/// Family-folded fast-primitive encoder (`FastRootEnum*`, `FastFixedBits*`, `FastConstrained*`,
/// `FastExtEnum`) inlined into [`encode_field_trusted`] for single-level jump-table dispatch.
///
/// # Safety
/// `src` must point to an initialized, aligned scalar corresponding to `kind`.
#[inline(always)]
unsafe fn encode_fast_primitive_inline(
    writer: &mut BitWriter<'_>,
    field: &FieldLayoutEntry,
    kind: FieldStorageKind,
    src: *const u8,
) -> Result<(), CodecError> {
    match kind {
        FieldStorageKind::FastRootEnumU8
        | FieldStorageKind::FastRootEnumU16
        | FieldStorageKind::FastRootEnumU32 => {
            let root_count =
                if matches!(kind, FieldStorageKind::FastRootEnumU32) && field.aux_idx == 0 {
                    field.type_id.0
                } else {
                    field.aux_idx as u32
                };
            if root_count == 1 {
                // X.691 §14.2: Single-variant non-extensible ENUMERATED encodes 0 bits on wire.
                return Ok(());
            }
            let v = match kind {
                FieldStorageKind::FastRootEnumU8 => {
                    // SAFETY: Caller guarantees `src` points to an initialized `u8`.
                    unsafe { src.cast::<u8>().read() as u32 }
                }
                FieldStorageKind::FastRootEnumU16 => {
                    // SAFETY: Caller guarantees `src` points to an initialized `u16`.
                    unsafe { src.cast::<u16>().read() as u32 }
                }
                _ => {
                    // SAFETY: Caller guarantees `src` points to an initialized `u32`.
                    unsafe { src.cast::<u32>().read() }
                }
            };
            encode_enumerated(writer, root_count, false, EnumIndex::Root(v))
        }
        FieldStorageKind::FastFixedBitsU8
        | FieldStorageKind::FastFixedBitsU16
        | FieldStorageKind::FastFixedBitsU32
        | FieldStorageKind::FastFixedBitsU64 => {
            let n = field.aux_idx as u32;
            let (max_bits, v) = match kind {
                FieldStorageKind::FastFixedBitsU8 => {
                    // SAFETY: Caller guarantees `src` points to an initialized `u8`.
                    (8u32, unsafe { src.cast::<u8>().read() as u64 })
                }
                FieldStorageKind::FastFixedBitsU16 => {
                    // SAFETY: Caller guarantees `src` points to an initialized `u16`.
                    (16u32, unsafe { src.cast::<u16>().read() as u64 })
                }
                FieldStorageKind::FastFixedBitsU32 => {
                    // SAFETY: Caller guarantees `src` points to an initialized `u32`.
                    (32u32, unsafe { src.cast::<u32>().read() as u64 })
                }
                _ => {
                    // SAFETY: Caller guarantees `src` points to an initialized `u64`.
                    (64u32, unsafe { src.cast::<u64>().read() })
                }
            };
            if n > max_bits {
                return Err(CodecError::InvalidConstraint);
            }
            encode_bit_string_fixed_u64(writer, n, v)
        }
        FieldStorageKind::FastConstrainedU8
        | FieldStorageKind::FastConstrainedU16
        | FieldStorageKind::FastConstrainedU32
        | FieldStorageKind::FastConstrainedI8
        | FieldStorageKind::FastConstrainedI16
        | FieldStorageKind::FastConstrainedI32 => {
            let v = match kind {
                FieldStorageKind::FastConstrainedU8 => {
                    // SAFETY: Caller guarantees `src` points to an initialized `u8`.
                    unsafe { src.cast::<u8>().read() as i64 }
                }
                FieldStorageKind::FastConstrainedU16 => {
                    // SAFETY: Caller guarantees `src` points to an initialized `u16`.
                    unsafe { src.cast::<u16>().read() as i64 }
                }
                FieldStorageKind::FastConstrainedU32 => {
                    // SAFETY: Caller guarantees `src` points to an initialized `u32`.
                    unsafe { src.cast::<u32>().read() as i64 }
                }
                FieldStorageKind::FastConstrainedI8 => {
                    // SAFETY: Caller guarantees `src` points to an initialized `i8`.
                    unsafe { src.cast::<i8>().read() as i64 }
                }
                FieldStorageKind::FastConstrainedI16 => {
                    // SAFETY: Caller guarantees `src` points to an initialized `i16`.
                    unsafe { src.cast::<i16>().read() as i64 }
                }
                _ => {
                    // SAFETY: Caller guarantees `src` points to an initialized `i32`.
                    unsafe { src.cast::<i32>().read() as i64 }
                }
            };
            encode_fast_constrained_i64(
                writer,
                field.aux_idx as i16 as i64,
                field.type_id.0 as u64,
                v,
            )
        }
        FieldStorageKind::FastExtEnum => {
            let root_count = field.aux_idx;
            // SAFETY: Caller guarantees `src` points to an initialized 8B `#[repr(C, u16)]` enum.
            let tag = unsafe { src.cast::<u16>().read() };
            let idx = if tag < root_count {
                EnumIndex::Root(tag as u32)
            } else if tag == root_count {
                // SAFETY: `tag == root_count` is `UnknownExt(u32)`, whose payload sits at offset 4 (RFC 2195).
                let ext = unsafe { src.add(4).cast::<u32>().read() };
                EnumIndex::Extension(ext)
            } else {
                return Err(CodecError::InvalidEnumIndex);
            };
            encode_enumerated(writer, root_count as u32, true, idx)
        }
        _ => Err(CodecError::InvalidLayout),
    }
}

/// Outlined fast-primitive encoder entry for checked (`fields_ir`) callers.
///
/// # Safety
/// `src` must point to an initialized, aligned scalar corresponding to `kind`.
#[inline(never)]
pub(super) unsafe fn encode_fast_primitive(
    writer: &mut BitWriter<'_>,
    field: &FieldLayoutEntry,
    kind: FieldStorageKind,
    src: *const u8,
) -> Result<(), CodecError> {
    // SAFETY: Caller upholds all alignment and initialization preconditions for `kind`.
    unsafe { encode_fast_primitive_inline(writer, field, kind, src) }
}

