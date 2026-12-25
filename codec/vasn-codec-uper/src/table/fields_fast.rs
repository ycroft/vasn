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
    OpenTypeLenPredictor, OptSmallBitString8, OptSmallBitString16, OptSmallBitString32,
    OptSmallBitString64, SmallBitString8, SmallBitString16, SmallBitString32, SmallBitString64,
};

use crate::primitives::{
    EnumIndex, KnownMultiplierKind, decode_batch_constrained_u8, decode_batch_constrained_u16,
    decode_bit_string_fixed_u64, decode_bit_string_fixed_u128, decode_bit_string_slice,
    decode_bool, decode_constrained_int, decode_custom_alphabet_string, decode_enumerated,
    decode_known_multiplier_string, decode_length_constrained, decode_length_unconstrained,
    decode_normally_small_length, decode_normally_small_nonneg_int, decode_octet_string_slice,
    decode_open_type_slice, decode_semi_constrained_int_i128, decode_small_bit_string,
    decode_unconstrained_int_i128, decode_utf8_string, decode_wide_constrained_int,
    encode_batch_constrained_u8, encode_batch_constrained_u16, encode_bit_string_fixed_u64,
    encode_bit_string_fixed_u128, encode_bit_string_slice, encode_bool, encode_constrained_int,
    encode_custom_alphabet_string, encode_enumerated, encode_extensible_int,
    encode_known_multiplier_string, encode_length_constrained, encode_length_unconstrained,
    encode_normally_small_length, encode_normally_small_nonneg_int, encode_octet_string_slice,
    encode_open_type_empty, encode_open_type_predicted_dyn, encode_open_type_raw,
    encode_semi_constrained_int_i128, encode_small_bit_string, encode_unconstrained_int_i128,
    encode_utf8_string, encode_wide_constrained_int, skip_open_type, skip_unknown_extensions,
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
            unsafe { decode_fast_primitive(reader, field, kind, dst) }
        }
        FieldStorageKind::FastSmallBitsU8
        | FieldStorageKind::FastSmallBitsU16
        | FieldStorageKind::FastSmallBitsU32
        | FieldStorageKind::FastSmallBitsU64 => {
            // SAFETY: Caller guarantees `dst` is aligned and writable for `kind`.
            unsafe { decode_fast_small_bits(reader, field, kind, dst) }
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
            // SAFETY: Caller guarantees `dst` matches `schema.structs[field.aux_idx]`.
            unsafe {
                decode_struct_into_trusted(
                    reader,
                    arena,
                    schema,
                    field.aux_idx as usize,
                    dst,
                    depth + 1,
                )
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
            unsafe { encode_fast_primitive(writer, field, kind, src) }
        }
        FieldStorageKind::FastSmallBitsU8
        | FieldStorageKind::FastSmallBitsU16
        | FieldStorageKind::FastSmallBitsU32
        | FieldStorageKind::FastSmallBitsU64 => {
            // SAFETY: Caller guarantees `src` points to an initialized value for `kind`.
            unsafe { encode_fast_small_bits(writer, field, kind, src) }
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
            // SAFETY: Caller guarantees `src` matches `schema.structs[field.aux_idx]`.
            unsafe {
                encode_struct_from_trusted(
                    writer,
                    predictor,
                    schema,
                    field.aux_idx as usize,
                    src,
                    depth + 1,
                )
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

/// Decodes a pre-baked fast primitive (`FastRootEnum*`, `FastFixedBits*`, `FastConstrained*`)
/// with ZERO IR table lookups.
///
/// # Safety
/// `dst` must be aligned and writable for the scalar type corresponding to `kind`.
// Kept out-of-line so `decode_field_trusted` stays small & tail-calls it with full `read_bits` inline budget.
pub(super) unsafe fn decode_fast_primitive(
    reader: &mut BitReader<'_>,
    field: &FieldLayoutEntry,
    kind: FieldStorageKind,
    dst: *mut u8,
) -> Result<(), CodecError> {
    match kind {
        FieldStorageKind::FastRootEnumU8 => {
            let root_count = field.aux_idx as u32;
            if root_count == 1 {
                // X.691 §14.2: Single-variant non-extensible ENUMERATED occupies 0 bits on wire.
                // SAFETY: Caller guarantees `dst` is aligned and writable for `u8`.
                unsafe { dst.cast::<u8>().write(0u8) };
                return Ok(());
            }
            let EnumIndex::Root(v) = decode_enumerated(reader, root_count, false)? else {
                return Err(CodecError::InvalidEnumIndex);
            };
            let v = u8::try_from(v).map_err(|_| CodecError::InvalidEnumIndex)?;
            // SAFETY: Caller guarantees `dst` is aligned and writable for `u8`.
            unsafe { dst.cast::<u8>().write(v) };
            Ok(())
        }
        FieldStorageKind::FastRootEnumU16 => {
            let root_count = field.aux_idx as u32;
            let EnumIndex::Root(v) = decode_enumerated(reader, root_count, false)? else {
                return Err(CodecError::InvalidEnumIndex);
            };
            let v = u16::try_from(v).map_err(|_| CodecError::InvalidEnumIndex)?;
            // SAFETY: Caller guarantees `dst` is aligned and writable for `u16`.
            unsafe { dst.cast::<u16>().write(v) };
            Ok(())
        }
        FieldStorageKind::FastRootEnumU32 => {
            let root_count = if field.aux_idx != 0 {
                field.aux_idx as u32
            } else {
                field.type_id.0
            };
            let EnumIndex::Root(v) = decode_enumerated(reader, root_count, false)? else {
                return Err(CodecError::InvalidEnumIndex);
            };
            // SAFETY: Caller guarantees `dst` is aligned and writable for `u32`.
            unsafe { dst.cast::<u32>().write(v) };
            Ok(())
        }
        FieldStorageKind::FastFixedBitsU8 => {
            let n = field.aux_idx as u32;
            if n > 8 {
                return Err(CodecError::InvalidConstraint);
            }
            let v = decode_bit_string_fixed_u64(reader, n)? as u8;
            // SAFETY: Caller guarantees `dst` is aligned and writable for `u8`.
            unsafe { dst.cast::<u8>().write(v) };
            Ok(())
        }
        FieldStorageKind::FastFixedBitsU16 => {
            let n = field.aux_idx as u32;
            if n > 16 {
                return Err(CodecError::InvalidConstraint);
            }
            let v = decode_bit_string_fixed_u64(reader, n)? as u16;
            // SAFETY: Caller guarantees `dst` is aligned and writable for `u16`.
            unsafe { dst.cast::<u16>().write(v) };
            Ok(())
        }
        FieldStorageKind::FastFixedBitsU32 => {
            let n = field.aux_idx as u32;
            if n > 32 {
                return Err(CodecError::InvalidConstraint);
            }
            let v = decode_bit_string_fixed_u64(reader, n)? as u32;
            // SAFETY: Caller guarantees `dst` is aligned and writable for `u32`.
            unsafe { dst.cast::<u32>().write(v) };
            Ok(())
        }
        FieldStorageKind::FastFixedBitsU64 => {
            let n = field.aux_idx as u32;
            if n > 64 {
                return Err(CodecError::InvalidConstraint);
            }
            let v = decode_bit_string_fixed_u64(reader, n)?;
            // SAFETY: Caller guarantees `dst` is aligned and writable for `u64`.
            unsafe { dst.cast::<u64>().write(v) };
            Ok(())
        }
        FieldStorageKind::FastConstrainedU8 => {
            let v = decode_fast_constrained_i64(
                reader,
                field.aux_idx as i16 as i64,
                field.type_id.0 as u64,
            )?;
            let v = u8::try_from(v).map_err(|_| CodecError::InvalidConstraint)?;
            // SAFETY: Caller guarantees `dst` is aligned and writable for `u8`.
            unsafe { dst.cast::<u8>().write(v) };
            Ok(())
        }
        FieldStorageKind::FastConstrainedU16 => {
            let v = decode_fast_constrained_i64(
                reader,
                field.aux_idx as i16 as i64,
                field.type_id.0 as u64,
            )?;
            let v = u16::try_from(v).map_err(|_| CodecError::InvalidConstraint)?;
            // SAFETY: Caller guarantees `dst` is aligned and writable for `u16`.
            unsafe { dst.cast::<u16>().write(v) };
            Ok(())
        }
        FieldStorageKind::FastConstrainedU32 => {
            let v = decode_fast_constrained_i64(
                reader,
                field.aux_idx as i16 as i64,
                field.type_id.0 as u64,
            )?;
            let v = u32::try_from(v).map_err(|_| CodecError::InvalidConstraint)?;
            // SAFETY: Caller guarantees `dst` is aligned and writable for `u32`.
            unsafe { dst.cast::<u32>().write(v) };
            Ok(())
        }
        FieldStorageKind::FastConstrainedI8 => {
            let v = decode_fast_constrained_i64(
                reader,
                field.aux_idx as i16 as i64,
                field.type_id.0 as u64,
            )?;
            let v = i8::try_from(v).map_err(|_| CodecError::InvalidConstraint)?;
            // SAFETY: Caller guarantees `dst` is aligned and writable for `i8`.
            unsafe { dst.cast::<i8>().write(v) };
            Ok(())
        }
        FieldStorageKind::FastConstrainedI16 => {
            let v = decode_fast_constrained_i64(
                reader,
                field.aux_idx as i16 as i64,
                field.type_id.0 as u64,
            )?;
            let v = i16::try_from(v).map_err(|_| CodecError::InvalidConstraint)?;
            // SAFETY: Caller guarantees `dst` is aligned and writable for `i16`.
            unsafe { dst.cast::<i16>().write(v) };
            Ok(())
        }
        FieldStorageKind::FastConstrainedI32 => {
            let v = decode_fast_constrained_i64(
                reader,
                field.aux_idx as i16 as i64,
                field.type_id.0 as u64,
            )?;
            let v = i32::try_from(v).map_err(|_| CodecError::InvalidConstraint)?;
            // SAFETY: Caller guarantees `dst` is aligned and writable for `i32`.
            unsafe { dst.cast::<i32>().write(v) };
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

/// Out-of-line decoder for inline variable-size `SmallBitString{8,16,32,64}` /
/// `OptSmallBitString{8,16,32,64}` fields.
///
/// Kept out-of-line from [`decode_fast_primitive`] so the main primitive jump table retains its
/// minimal callee-saved register footprint (3 pushes, 16B stack frame).
///
/// # Safety
/// `dst` must be aligned and writable for the `(Opt)SmallBitString` matching `kind` and `field.is_opt_small_bits()`.
#[inline(never)]
pub(super) unsafe fn decode_fast_small_bits(
    reader: &mut BitReader<'_>,
    field: &FieldLayoutEntry,
    kind: FieldStorageKind,
    dst: *mut u8,
) -> Result<(), CodecError> {
    let lb = (field.aux_idx >> 8) as u8;
    let ub = (field.aux_idx & 0xFF) as u8;
    let is_opt = field.is_opt_small_bits();
    match kind {
        FieldStorageKind::FastSmallBitsU8 => {
            let v: SmallBitString8 = decode_small_bit_string(reader, lb, ub)?;
            if is_opt {
                // SAFETY: Caller guarantees `dst` is aligned and writable for `OptSmallBitString8`.
                unsafe { OptSmallBitString8::write_some_at(dst.cast::<OptSmallBitString8>(), v) };
            } else {
                // SAFETY: Caller guarantees `dst` is aligned and writable for `SmallBitString8`.
                unsafe { dst.cast::<SmallBitString8>().write(v) };
            }
            Ok(())
        }
        FieldStorageKind::FastSmallBitsU16 => {
            let v: SmallBitString16 = decode_small_bit_string(reader, lb, ub)?;
            if is_opt {
                // SAFETY: Caller guarantees `dst` is aligned and writable for `OptSmallBitString16`.
                unsafe { OptSmallBitString16::write_some_at(dst.cast::<OptSmallBitString16>(), v) };
            } else {
                // SAFETY: Caller guarantees `dst` is aligned and writable for `SmallBitString16`.
                unsafe { dst.cast::<SmallBitString16>().write(v) };
            }
            Ok(())
        }
        FieldStorageKind::FastSmallBitsU32 => {
            let v: SmallBitString32 = decode_small_bit_string(reader, lb, ub)?;
            if is_opt {
                // SAFETY: Caller guarantees `dst` is aligned and writable for `OptSmallBitString32`.
                unsafe { OptSmallBitString32::write_some_at(dst.cast::<OptSmallBitString32>(), v) };
            } else {
                // SAFETY: Caller guarantees `dst` is aligned and writable for `SmallBitString32`.
                unsafe { dst.cast::<SmallBitString32>().write(v) };
            }
            Ok(())
        }
        FieldStorageKind::FastSmallBitsU64 => {
            let v: SmallBitString64 = decode_small_bit_string(reader, lb, ub)?;
            if is_opt {
                // SAFETY: Caller guarantees `dst` is aligned and writable for `OptSmallBitString64`.
                unsafe { OptSmallBitString64::write_some_at(dst.cast::<OptSmallBitString64>(), v) };
            } else {
                // SAFETY: Caller guarantees `dst` is aligned and writable for `SmallBitString64`.
                unsafe { dst.cast::<SmallBitString64>().write(v) };
            }
            Ok(())
        }
        _ => Err(CodecError::InvalidLayout),
    }
}

/// Encodes a pre-baked fast primitive (`FastRootEnum*`, `FastFixedBits*`, `FastConstrained*`,
/// `FastSmallBits*`) with ZERO IR table lookups.
///
/// # Safety
/// `src` must point to an initialized, aligned scalar corresponding to `kind`.
// Kept out-of-line so `encode_field_trusted` stays small & tail-calls it with full `write_bits` inline budget.
pub(super) unsafe fn encode_fast_primitive(
    writer: &mut BitWriter<'_>,
    field: &FieldLayoutEntry,
    kind: FieldStorageKind,
    src: *const u8,
) -> Result<(), CodecError> {
    match kind {
        FieldStorageKind::FastRootEnumU8 => {
            if field.aux_idx == 1 {
                // X.691 §14.2: Single-variant non-extensible ENUMERATED encodes 0 bits on wire.
                return Ok(());
            }
            // SAFETY: Caller guarantees `src` points to an initialized `u8`.
            let v = unsafe { src.cast::<u8>().read() } as u32;
            encode_enumerated(writer, field.aux_idx as u32, false, EnumIndex::Root(v))
        }
        FieldStorageKind::FastRootEnumU16 => {
            // SAFETY: Caller guarantees `src` points to an initialized `u16`.
            let v = unsafe { src.cast::<u16>().read() } as u32;
            encode_enumerated(writer, field.aux_idx as u32, false, EnumIndex::Root(v))
        }
        FieldStorageKind::FastRootEnumU32 => {
            let root_count = if field.aux_idx != 0 {
                field.aux_idx as u32
            } else {
                field.type_id.0
            };
            // SAFETY: Caller guarantees `src` points to an initialized `u32`.
            let v = unsafe { src.cast::<u32>().read() };
            encode_enumerated(writer, root_count, false, EnumIndex::Root(v))
        }
        FieldStorageKind::FastFixedBitsU8 => {
            let n = field.aux_idx as u32;
            if n > 8 {
                return Err(CodecError::InvalidConstraint);
            }
            // SAFETY: Caller guarantees `src` points to an initialized `u8`.
            let v = unsafe { src.cast::<u8>().read() } as u64;
            encode_bit_string_fixed_u64(writer, n, v)
        }
        FieldStorageKind::FastFixedBitsU16 => {
            let n = field.aux_idx as u32;
            if n > 16 {
                return Err(CodecError::InvalidConstraint);
            }
            // SAFETY: Caller guarantees `src` points to an initialized `u16`.
            let v = unsafe { src.cast::<u16>().read() } as u64;
            encode_bit_string_fixed_u64(writer, n, v)
        }
        FieldStorageKind::FastFixedBitsU32 => {
            let n = field.aux_idx as u32;
            if n > 32 {
                return Err(CodecError::InvalidConstraint);
            }
            // SAFETY: Caller guarantees `src` points to an initialized `u32`.
            let v = unsafe { src.cast::<u32>().read() } as u64;
            encode_bit_string_fixed_u64(writer, n, v)
        }
        FieldStorageKind::FastFixedBitsU64 => {
            let n = field.aux_idx as u32;
            if n > 64 {
                return Err(CodecError::InvalidConstraint);
            }
            // SAFETY: Caller guarantees `src` points to an initialized `u64`.
            let v = unsafe { src.cast::<u64>().read() };
            encode_bit_string_fixed_u64(writer, n, v)
        }
        FieldStorageKind::FastConstrainedU8 => {
            // SAFETY: Caller guarantees `src` points to an initialized `u8`.
            let v = unsafe { src.cast::<u8>().read() } as i64;
            encode_fast_constrained_i64(writer, field.aux_idx as i16 as i64, field.type_id.0 as u64, v)
        }
        FieldStorageKind::FastConstrainedU16 => {
            // SAFETY: Caller guarantees `src` points to an initialized `u16`.
            let v = unsafe { src.cast::<u16>().read() } as i64;
            encode_fast_constrained_i64(writer, field.aux_idx as i16 as i64, field.type_id.0 as u64, v)
        }
        FieldStorageKind::FastConstrainedU32 => {
            // SAFETY: Caller guarantees `src` points to an initialized `u32`.
            let v = unsafe { src.cast::<u32>().read() } as i64;
            encode_fast_constrained_i64(writer, field.aux_idx as i16 as i64, field.type_id.0 as u64, v)
        }
        FieldStorageKind::FastConstrainedI8 => {
            // SAFETY: Caller guarantees `src` points to an initialized `i8`.
            let v = unsafe { src.cast::<i8>().read() } as i64;
            encode_fast_constrained_i64(writer, field.aux_idx as i16 as i64, field.type_id.0 as u64, v)
        }
        FieldStorageKind::FastConstrainedI16 => {
            // SAFETY: Caller guarantees `src` points to an initialized `i16`.
            let v = unsafe { src.cast::<i16>().read() } as i64;
            encode_fast_constrained_i64(writer, field.aux_idx as i16 as i64, field.type_id.0 as u64, v)
        }
        FieldStorageKind::FastConstrainedI32 => {
            // SAFETY: Caller guarantees `src` points to an initialized `i32`.
            let v = unsafe { src.cast::<i32>().read() } as i64;
            encode_fast_constrained_i64(writer, field.aux_idx as i16 as i64, field.type_id.0 as u64, v)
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

/// Out-of-line encoder for inline variable-size `SmallBitString{8,16,32,64}` /
/// `OptSmallBitString{8,16,32,64}` fields.
///
/// Kept out-of-line from [`encode_fast_primitive`] so the main primitive jump table retains its
/// zero-spill register allocation.
///
/// # Safety
/// `src` must point to an initialized, aligned `(Opt)SmallBitString` matching `kind` and
/// `field.is_opt_small_bits()`.
#[inline(never)]
pub(super) unsafe fn encode_fast_small_bits(
    writer: &mut BitWriter<'_>,
    field: &FieldLayoutEntry,
    kind: FieldStorageKind,
    src: *const u8,
) -> Result<(), CodecError> {
    let lb = (field.aux_idx >> 8) as u8;
    let ub = (field.aux_idx & 0xFF) as u8;
    let is_opt = field.is_opt_small_bits();
    match kind {
        FieldStorageKind::FastSmallBitsU8 => {
            let v = if is_opt {
                // SAFETY: Caller guarantees `src` points to a present `OptSmallBitString8`.
                unsafe { src.cast::<OptSmallBitString8>().read() }
                    .get()
                    .ok_or(CodecError::InvalidLayout)?
            } else {
                // SAFETY: Caller guarantees `src` points to an initialized `SmallBitString8`.
                unsafe { src.cast::<SmallBitString8>().read() }
            };
            encode_small_bit_string(writer, v, lb, ub)
        }
        FieldStorageKind::FastSmallBitsU16 => {
            let v = if is_opt {
                // SAFETY: Caller guarantees `src` points to a present `OptSmallBitString16`.
                unsafe { src.cast::<OptSmallBitString16>().read() }
                    .get()
                    .ok_or(CodecError::InvalidLayout)?
            } else {
                // SAFETY: Caller guarantees `src` points to an initialized `SmallBitString16`.
                unsafe { src.cast::<SmallBitString16>().read() }
            };
            encode_small_bit_string(writer, v, lb, ub)
        }
        FieldStorageKind::FastSmallBitsU32 => {
            let v = if is_opt {
                // SAFETY: Caller guarantees `src` points to a present `OptSmallBitString32`.
                unsafe { src.cast::<OptSmallBitString32>().read() }
                    .get()
                    .ok_or(CodecError::InvalidLayout)?
            } else {
                // SAFETY: Caller guarantees `src` points to an initialized `SmallBitString32`.
                unsafe { src.cast::<SmallBitString32>().read() }
            };
            encode_small_bit_string(writer, v, lb, ub)
        }
        FieldStorageKind::FastSmallBitsU64 => {
            let v = if is_opt {
                // SAFETY: Caller guarantees `src` points to a present `OptSmallBitString64`.
                unsafe { src.cast::<OptSmallBitString64>().read() }
                    .get()
                    .ok_or(CodecError::InvalidLayout)?
            } else {
                // SAFETY: Caller guarantees `src` points to an initialized `SmallBitString64`.
                unsafe { src.cast::<SmallBitString64>().read() }
            };
            encode_small_bit_string(writer, v, lb, ub)
        }
        _ => Err(CodecError::InvalidLayout),
    }
}

