#![allow(unused_imports)]
use core::fmt;
use core::mem::{self, MaybeUninit};
use core::ptr;
use core::slice;

use vasn_ir::{
    AlphabetId, AperRegime, AperTypeDesc, IrTables, NO_PAYLOAD, PREAMBLE_BITS_OVERFLOW, TypeId,
    TypeKind, WideRangeId,
};
use vasn_simd::ops::ioc_u16::find_u16_sorted;
use vasn_simd::{
    BitReader, BitSlice, BitWriter, BumpArena, CodecError, MAX_NESTING_DEPTH, OpenTypeLenPredictor,
    OptSmallBitString8, OptSmallBitString16, OptSmallBitString32, OptSmallBitString64,
    SmallBitString8, SmallBitString16, SmallBitString32, SmallBitString64,
};

use crate::primitives::{
    EnumIndex, UnconstrainedLen, decode_bit_string_fixed_u64, decode_bit_string_fixed_u128,
    decode_bit_string_slice, decode_bool, decode_constrained_int, decode_enumerated,
    decode_extensible_int, decode_known_multiplier_string, decode_length_constrained,
    decode_length_unconstrained, decode_normally_small_length, decode_normally_small_nonneg_int,
    decode_octet_string_slice, decode_open_type_reader, decode_open_type_slice,
    decode_semi_constrained_int_i128, decode_small_bit_string, decode_unconstrained_int_i128,
    decode_utf8_string, decode_wide_constrained_int, decode_wide_extensible_int,
    encode_bit_string_fixed_u64, encode_bit_string_fixed_u128, encode_bit_string_slice,
    encode_bool, encode_constrained_int, encode_enumerated, encode_extensible_int,
    encode_known_multiplier_string, encode_length_constrained, encode_length_unconstrained,
    encode_normally_small_length, encode_normally_small_nonneg_int, encode_octet_string_slice,
    encode_open_type_empty, encode_open_type_predicted_dyn, encode_open_type_predicted_in_place,
    encode_open_type_raw, encode_semi_constrained_int_i128, encode_small_bit_string,
    encode_unconstrained_int_i128, encode_utf8_string, encode_wide_constrained_int,
    encode_wide_extensible_int, skip_open_type, skip_unknown_extensions,
};
use super::choice::*;
use super::fields_ir::*;
use super::flat_ie::*;
use super::ioc::*;
use super::micro_ops::*;
use super::schema::*;
use super::sequence::*;

/// Fast trusted APER field decoder: resolves common primitives & micro-ops inline with ZERO IR lookups.
///
/// # Safety
/// `dst` must point to `struct_size` writable bytes valid for `'a`, and `val_off` must be aligned
/// and in bounds for `field`.
// Kept out-of-line in `fields_fast` (no `#[inline]`) to prevent 3x-4x CGU duplication across submodules.
#[allow(clippy::too_many_arguments)]
pub(super) unsafe fn decode_field_trusted<'a>(
    reader: &mut BitReader<'a>,
    arena: &mut BumpArena<'a>,
    schema: &AperTableSchema<'_>,
    field: &FieldLayoutEntry,
    dst: *mut u8,
    struct_size: usize,
    val_off: usize,
    depth: usize,
) -> Result<(), CodecError> {
    let skind = FieldStorageKind::try_from_u8(field.storage_kind).ok_or(CodecError::InvalidLayout)?;
    // SAFETY: Caller guarantees `val_off <= struct_size` within `dst`.
    let p = unsafe { dst.add(val_off) };
    match skind {
        FieldStorageKind::Null => Ok(()),
        FieldStorageKind::Bool => {
            let v = decode_bool(reader)?;
            // SAFETY: Caller guarantees `p` is aligned and writable for `bool`.
            unsafe { p.cast::<bool>().write(v) };
            Ok(())
        }
        FieldStorageKind::InlineBytes => {
            let n = field.aux as usize;
            if n > 0 {
                // SAFETY: Caller guarantees `p` spans `n` writable bytes inside `dst`.
                let out_slice = unsafe { slice::from_raw_parts_mut(p, n) };
                if n <= 2 {
                    reader.read_unaligned_bytes(out_slice)?;
                } else {
                    reader.align_to_octet()?;
                    let s = reader.read_aligned_bytes(n)?;
                    out_slice.copy_from_slice(s);
                }
            }
            Ok(())
        }
        FieldStorageKind::OpenTypeSlice => {
            let s = decode_open_type_slice(reader, arena)?;
            // SAFETY: Caller guarantees `p` is aligned and writable for `&'a [u8]`.
            unsafe { p.cast::<&'a [u8]>().write(s) };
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
            // SAFETY: Caller guarantees `p` is aligned and writable for `skind`.
            unsafe { decode_fast_primitive(reader, field, skind, p) }
        }
        FieldStorageKind::FastSmallBitsU8
        | FieldStorageKind::FastSmallBitsU16
        | FieldStorageKind::FastSmallBitsU32
        | FieldStorageKind::FastSmallBitsU64 => {
            // SAFETY: Caller guarantees `p` is aligned and writable for `skind`.
            unsafe { decode_fast_small_bits(reader, field, skind, p) }
        }
        FieldStorageKind::BitWindowRun => {
            debug_assert!(field.aux <= u16::MAX as u32);
            // SAFETY: Caller guarantees `p` and all slots in `bit_window_runs[aux]` are valid.
            unsafe { decode_bit_window_run_trusted(reader, schema, field.aux as u16, p) }
        }
        FieldStorageKind::SeqOfTableStruct => {
            debug_assert!(field.aux <= u16::MAX as u32);
            // SAFETY: Caller guarantees `p` is aligned and writable for `&'a [Elem]`.
            unsafe {
                decode_seq_of_table_struct(
                    reader,
                    arena,
                    schema,
                    field.aux as u16,
                    p,
                    depth,
                    true,
                )
            }
        }
        FieldStorageKind::Choice => {
            // SAFETY: Caller guarantees `p` matches `schema.choices[field.aux]`.
            unsafe { decode_choice_into_trusted(reader, arena, schema, field.aux, p, depth + 1) }
        }
        FieldStorageKind::KeyedOpenType => {
            debug_assert!(field.aux <= u16::MAX as u32);
            // SAFETY: Caller guarantees `dst` has sibling key at `key_offset` and `p` matches `ioc_tables[aux]`.
            unsafe {
                decode_keyed_open_type::<true>(
                    reader,
                    arena,
                    schema,
                    field.aux as u16,
                    dst,
                    struct_size,
                    p,
                    depth,
                )
            }
        }
        FieldStorageKind::NestedSeq => {
            // SAFETY: Caller guarantees `p` matches `schema.structs[field.aux]`.
            unsafe { decode_struct_into_trusted(reader, arena, schema, field.aux, p, depth + 1) }
        }
        FieldStorageKind::FlatIeContainer
        | FieldStorageKind::OptRawExtContainer
        | FieldStorageKind::FlatChoiceWithExt
        | FieldStorageKind::FlatPduEnvelope => {
            let ops = schema.flat_ie.ops.ok_or(CodecError::InvalidLayout)?;
            // SAFETY: Caller guarantees `p` matches `field` and `skind` for lifetime `'a`.
            unsafe { (ops.decode_field_trusted)(reader, arena, schema, field, skind, p, depth) }
        }
        FieldStorageKind::Custom => {
            let dispatch_fn = schema.custom_decode_dispatch.ok_or(CodecError::InvalidLayout)?;
            debug_assert!(field.aux <= u16::MAX as u32);
            debug_assert!((field.aux as usize) < schema.custom_meta.len());
            // SAFETY: Caller guarantees `p` matches `schema.custom_meta[field.aux]`.
            unsafe { dispatch_fn(field.aux as u16, reader, arena, p) }
        }
        _ => {
            // SAFETY: Caller guarantees `dst` spans `struct_size` writable bytes valid for `'a`.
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
                )
            }
        }
    }
}

/// Fast trusted APER field encoder: resolves common primitives & micro-ops inline with ZERO IR lookups.
///
/// # Safety
/// `src` must point to `struct_size` initialized bytes, and `val_off` must be aligned and in bounds
/// for `field`.
// Kept out-of-line in `fields_fast` (no `#[inline]`) to prevent 3x-4x CGU duplication across submodules.
#[allow(clippy::too_many_arguments)]
pub(super) unsafe fn encode_field_trusted(
    writer: &mut BitWriter<'_>,
    predictor: &mut OpenTypeLenPredictor,
    schema: &AperTableSchema<'_>,
    field: &FieldLayoutEntry,
    src: *const u8,
    struct_size: usize,
    val_off: usize,
    depth: usize,
) -> Result<(), CodecError> {
    let skind = FieldStorageKind::try_from_u8(field.storage_kind).ok_or(CodecError::InvalidLayout)?;
    // SAFETY: Caller guarantees `val_off <= struct_size` within `src`.
    let p = unsafe { src.add(val_off) };
    match skind {
        FieldStorageKind::Null => Ok(()),
        FieldStorageKind::Bool => {
            // SAFETY: Caller guarantees `p` points to an initialized `bool`.
            let v = unsafe { p.cast::<bool>().read() };
            encode_bool(writer, v)
        }
        FieldStorageKind::InlineBytes => {
            let n = field.aux as usize;
            if n > 0 {
                // SAFETY: Caller guarantees `p` spans `n` initialized bytes inside `src`.
                let in_slice = unsafe { slice::from_raw_parts(p, n) };
                if n <= 2 {
                    writer.write_unaligned_bytes(in_slice)?;
                } else {
                    writer.align_to_octet_zero()?;
                    writer.write_aligned_bytes(in_slice)?;
                }
            }
            Ok(())
        }
        FieldStorageKind::OpenTypeSlice => {
            // SAFETY: Caller guarantees `p` points to an initialized `&[u8]`.
            let s = unsafe { p.cast::<&[u8]>().read() };
            encode_open_type_raw(writer, s)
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
            // SAFETY: Caller guarantees `p` points to an initialized value for `skind`.
            unsafe { encode_fast_primitive(writer, field, skind, p) }
        }
        FieldStorageKind::FastSmallBitsU8
        | FieldStorageKind::FastSmallBitsU16
        | FieldStorageKind::FastSmallBitsU32
        | FieldStorageKind::FastSmallBitsU64 => {
            // SAFETY: Caller guarantees `p` points to an initialized value for `skind`.
            unsafe { encode_fast_small_bits(writer, field, skind, p) }
        }
        FieldStorageKind::BitWindowRun => {
            debug_assert!(field.aux <= u16::MAX as u32);
            // SAFETY: Caller guarantees `p` and all slots in `bit_window_runs[aux]` are valid.
            unsafe { encode_bit_window_run_trusted(writer, schema, field.aux as u16, p) }
        }
        FieldStorageKind::SeqOfTableStruct => {
            debug_assert!(field.aux <= u16::MAX as u32);
            // SAFETY: Caller guarantees `p` points to an initialized `&[Elem]`.
            unsafe {
                encode_seq_of_table_struct(
                    writer,
                    predictor,
                    schema,
                    field.aux as u16,
                    p,
                    depth,
                    true,
                )
            }
        }
        FieldStorageKind::Choice => {
            // SAFETY: Caller guarantees `p` matches `schema.choices[field.aux]`.
            unsafe { encode_choice_from_trusted(writer, predictor, schema, field.aux, p, depth + 1) }
        }
        FieldStorageKind::KeyedOpenType => {
            debug_assert!(field.aux <= u16::MAX as u32);
            // SAFETY: Caller guarantees `p` matches `schema.ioc_tables[field.aux]`.
            unsafe {
                encode_keyed_open_type::<true>(
                    writer,
                    predictor,
                    schema,
                    field.aux as u16,
                    p,
                    depth,
                )
            }
        }
        FieldStorageKind::NestedSeq => {
            // SAFETY: Caller guarantees `p` matches `schema.structs[field.aux]`.
            unsafe { encode_struct_from_trusted(writer, predictor, schema, field.aux, p, depth + 1) }
        }
        FieldStorageKind::FlatIeContainer
        | FieldStorageKind::OptRawExtContainer
        | FieldStorageKind::FlatChoiceWithExt
        | FieldStorageKind::FlatPduEnvelope => {
            let ops = schema.flat_ie.ops.ok_or(CodecError::InvalidLayout)?;
            // SAFETY: Caller guarantees `p` points to an initialized value matching `field` and `skind`.
            unsafe { (ops.encode_field_trusted)(writer, predictor, schema, field, skind, p, depth) }
        }
        FieldStorageKind::Custom => {
            let dispatch_fn = schema.custom_encode_dispatch.ok_or(CodecError::InvalidLayout)?;
            debug_assert!(field.aux <= u16::MAX as u32);
            debug_assert!((field.aux as usize) < schema.custom_meta.len());
            // SAFETY: Caller guarantees `p` matches `schema.custom_meta[field.aux]`.
            unsafe { dispatch_fn(field.aux as u16, writer, predictor, p) }
        }
        _ => {
            // SAFETY: Caller guarantees `src` spans `struct_size` initialized bytes.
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
                )
            }
        }
    }
}

/// Returns `(size, align)` for a pre-baked fast primitive `FieldStorageKind`.
#[inline]
pub(super) const fn fast_prim_size_align(skind: FieldStorageKind) -> (usize, usize) {
    match skind {
        FieldStorageKind::FastRootEnumU8
        | FieldStorageKind::FastFixedBitsU8
        | FieldStorageKind::FastConstrainedU8 => (mem::size_of::<u8>(), mem::align_of::<u8>()),
        FieldStorageKind::FastRootEnumU16
        | FieldStorageKind::FastFixedBitsU16
        | FieldStorageKind::FastConstrainedU16 => (mem::size_of::<u16>(), mem::align_of::<u16>()),
        FieldStorageKind::FastRootEnumU32
        | FieldStorageKind::FastFixedBitsU32
        | FieldStorageKind::FastConstrainedU32 => (mem::size_of::<u32>(), mem::align_of::<u32>()),
        FieldStorageKind::FastFixedBitsU64 => (mem::size_of::<u64>(), mem::align_of::<u64>()),
        FieldStorageKind::FastConstrainedI8 => (mem::size_of::<i8>(), mem::align_of::<i8>()),
        FieldStorageKind::FastConstrainedI16 => (mem::size_of::<i16>(), mem::align_of::<i16>()),
        FieldStorageKind::FastConstrainedI32 => (mem::size_of::<i32>(), mem::align_of::<i32>()),
        FieldStorageKind::FastExtEnum => (8, 4),
        FieldStorageKind::FastSmallBitsU8 => (
            mem::size_of::<SmallBitString8>(),
            mem::align_of::<SmallBitString8>(),
        ),
        FieldStorageKind::FastSmallBitsU16 => (
            mem::size_of::<SmallBitString16>(),
            mem::align_of::<SmallBitString16>(),
        ),
        FieldStorageKind::FastSmallBitsU32 => (
            mem::size_of::<SmallBitString32>(),
            mem::align_of::<SmallBitString32>(),
        ),
        FieldStorageKind::FastSmallBitsU64 => (
            mem::size_of::<SmallBitString64>(),
            mem::align_of::<SmallBitString64>(),
        ),
        _ => (0, 1),
    }
}

/// Decodes a pre-baked APER fast primitive (`FastRootEnum*`, `FastFixedBits*`, `FastConstrained*`,
/// `FastSmallBits*`) with ZERO IR table lookups.
///
/// # Safety
/// `dst` must be aligned and writable for the scalar type corresponding to `skind`.
// Kept out-of-line so `decode_field_trusted` stays small & tail-calls it cleanly.
pub(super) unsafe fn decode_fast_primitive(
    reader: &mut BitReader<'_>,
    field: &FieldLayoutEntry,
    skind: FieldStorageKind,
    dst: *mut u8,
) -> Result<(), CodecError> {
    match skind {
        FieldStorageKind::FastRootEnumU8 => {
            if field.aux == 1 {
                // X.691 §14.2: Single-variant non-extensible ENUMERATED occupies 0 bits on wire.
                // SAFETY: Caller guarantees `dst` is aligned and writable for `u8`.
                unsafe { dst.cast::<u8>().write(0u8) };
                return Ok(());
            }
            let EnumIndex::Root(v) = decode_enumerated(reader, field.aux, false)? else {
                return Err(CodecError::InvalidEnumIndex);
            };
            let v = u8::try_from(v).map_err(|_| CodecError::InvalidEnumIndex)?;
            // SAFETY: Caller guarantees `dst` is aligned and writable for `u8`.
            unsafe { dst.cast::<u8>().write(v) };
            Ok(())
        }
        FieldStorageKind::FastRootEnumU16 => {
            let EnumIndex::Root(v) = decode_enumerated(reader, field.aux, false)? else {
                return Err(CodecError::InvalidEnumIndex);
            };
            let v = u16::try_from(v).map_err(|_| CodecError::InvalidEnumIndex)?;
            // SAFETY: Caller guarantees `dst` is aligned and writable for `u16`.
            unsafe { dst.cast::<u16>().write(v) };
            Ok(())
        }
        FieldStorageKind::FastRootEnumU32 => {
            let EnumIndex::Root(v) = decode_enumerated(reader, field.aux, false)? else {
                return Err(CodecError::InvalidEnumIndex);
            };
            // SAFETY: Caller guarantees `dst` is aligned and writable for `u32`.
            unsafe { dst.cast::<u32>().write(v) };
            Ok(())
        }
        FieldStorageKind::FastFixedBitsU8 => {
            if field.aux > 8 {
                return Err(CodecError::InvalidConstraint);
            }
            let v = decode_bit_string_fixed_u64(reader, field.aux)? as u8;
            // SAFETY: Caller guarantees `dst` is aligned and writable for `u8`.
            unsafe { dst.cast::<u8>().write(v) };
            Ok(())
        }
        FieldStorageKind::FastFixedBitsU16 => {
            if field.aux > 16 {
                return Err(CodecError::InvalidConstraint);
            }
            let v = decode_bit_string_fixed_u64(reader, field.aux)? as u16;
            // SAFETY: Caller guarantees `dst` is aligned and writable for `u16`.
            unsafe { dst.cast::<u16>().write(v) };
            Ok(())
        }
        FieldStorageKind::FastFixedBitsU32 => {
            if field.aux > 32 {
                return Err(CodecError::InvalidConstraint);
            }
            let v = decode_bit_string_fixed_u64(reader, field.aux)? as u32;
            // SAFETY: Caller guarantees `dst` is aligned and writable for `u32`.
            unsafe { dst.cast::<u32>().write(v) };
            Ok(())
        }
        FieldStorageKind::FastFixedBitsU64 => {
            if field.aux > 64 {
                return Err(CodecError::InvalidConstraint);
            }
            let v = decode_bit_string_fixed_u64(reader, field.aux)?;
            // SAFETY: Caller guarantees `dst` is aligned and writable for `u64`.
            unsafe { dst.cast::<u64>().write(v) };
            Ok(())
        }
        FieldStorageKind::FastConstrainedU8 => {
            let v = decode_constrained_int(reader, field.aux as i32 as i64, field.type_id.0 as u64)?;
            let v = u8::try_from(v).map_err(|_| CodecError::InvalidConstraint)?;
            // SAFETY: Caller guarantees `dst` is aligned and writable for `u8`.
            unsafe { dst.cast::<u8>().write(v) };
            Ok(())
        }
        FieldStorageKind::FastConstrainedU16 => {
            let v = decode_constrained_int(reader, field.aux as i32 as i64, field.type_id.0 as u64)?;
            let v = u16::try_from(v).map_err(|_| CodecError::InvalidConstraint)?;
            // SAFETY: Caller guarantees `dst` is aligned and writable for `u16`.
            unsafe { dst.cast::<u16>().write(v) };
            Ok(())
        }
        FieldStorageKind::FastConstrainedU32 => {
            let v = decode_constrained_int(reader, field.aux as i32 as i64, field.type_id.0 as u64)?;
            let v = u32::try_from(v).map_err(|_| CodecError::InvalidConstraint)?;
            // SAFETY: Caller guarantees `dst` is aligned and writable for `u32`.
            unsafe { dst.cast::<u32>().write(v) };
            Ok(())
        }
        FieldStorageKind::FastConstrainedI8 => {
            let v = decode_constrained_int(reader, field.aux as i32 as i64, field.type_id.0 as u64)?;
            let v = i8::try_from(v).map_err(|_| CodecError::InvalidConstraint)?;
            // SAFETY: Caller guarantees `dst` is aligned and writable for `i8`.
            unsafe { dst.cast::<i8>().write(v) };
            Ok(())
        }
        FieldStorageKind::FastConstrainedI16 => {
            let v = decode_constrained_int(reader, field.aux as i32 as i64, field.type_id.0 as u64)?;
            let v = i16::try_from(v).map_err(|_| CodecError::InvalidConstraint)?;
            // SAFETY: Caller guarantees `dst` is aligned and writable for `i16`.
            unsafe { dst.cast::<i16>().write(v) };
            Ok(())
        }
        FieldStorageKind::FastConstrainedI32 => {
            let v = decode_constrained_int(reader, field.aux as i32 as i64, field.type_id.0 as u64)?;
            let v = i32::try_from(v).map_err(|_| CodecError::InvalidConstraint)?;
            // SAFETY: Caller guarantees `dst` is aligned and writable for `i32`.
            unsafe { dst.cast::<i32>().write(v) };
            Ok(())
        }
        FieldStorageKind::FastExtEnum => {
            let root_count = u16::try_from(field.aux).map_err(|_| CodecError::InvalidLayout)?;
            match decode_enumerated(reader, root_count as u32, true)? {
                EnumIndex::Root(r) => {
                    // SAFETY: Caller guarantees `dst` is aligned to 4 and writable for 8B `#[repr(C, u16)]` enum.
                    unsafe { dst.cast::<u16>().write(r as u16) };
                }
                EnumIndex::Extension(e) => {
                    // SAFETY: RFC 2195 `#[repr(C, u16)]` enum with `UnknownExt(u32)` places tag at 0 and `u32` at offset 4.
                    unsafe {
                        dst.add(4).cast::<u32>().write(e);
                        dst.cast::<u16>().write(root_count);
                    }
                }
            }
            Ok(())
        }
        _ => Err(CodecError::InvalidLayout),
    }
}

/// Out-of-line decoder for inline variable-size APER `SmallBitString{8,16,32,64}` /
/// `OptSmallBitString{8,16,32,64}` fields.
///
/// # Safety
/// `dst` must be aligned and writable for the `(Opt)SmallBitString` matching `skind`.
#[inline(never)]
pub(super) unsafe fn decode_fast_small_bits(
    reader: &mut BitReader<'_>,
    field: &FieldLayoutEntry,
    skind: FieldStorageKind,
    dst: *mut u8,
) -> Result<(), CodecError> {
    let lb = ((field.aux >> 8) & 0xFF) as u8;
    let ub = (field.aux & 0xFF) as u8;
    let is_opt = FieldOptionalKind::is_opt_small_bits(field.is_optional);
    match skind {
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

/// Encodes a pre-baked APER fast primitive (`FastRootEnum*`, `FastFixedBits*`, `FastConstrained*`,
/// `FastSmallBits*`) with ZERO IR table lookups.
///
/// # Safety
/// `src` must point to an initialized, aligned scalar corresponding to `skind`.
// Kept out-of-line so `encode_field_trusted` stays small & tail-calls it cleanly.
pub(super) unsafe fn encode_fast_primitive(
    writer: &mut BitWriter<'_>,
    field: &FieldLayoutEntry,
    skind: FieldStorageKind,
    src: *const u8,
) -> Result<(), CodecError> {
    match skind {
        FieldStorageKind::FastRootEnumU8 => {
            if field.aux == 1 {
                // X.691 §14.2: Single-variant non-extensible ENUMERATED encodes 0 bits on wire.
                return Ok(());
            }
            // SAFETY: Caller guarantees `src` points to an initialized `u8`.
            let v = unsafe { src.cast::<u8>().read() } as u32;
            encode_enumerated(writer, EnumIndex::Root(v), field.aux, false)
        }
        FieldStorageKind::FastRootEnumU16 => {
            // SAFETY: Caller guarantees `src` points to an initialized `u16`.
            let v = unsafe { src.cast::<u16>().read() } as u32;
            encode_enumerated(writer, EnumIndex::Root(v), field.aux, false)
        }
        FieldStorageKind::FastRootEnumU32 => {
            // SAFETY: Caller guarantees `src` points to an initialized `u32`.
            let v = unsafe { src.cast::<u32>().read() };
            encode_enumerated(writer, EnumIndex::Root(v), field.aux, false)
        }
        FieldStorageKind::FastFixedBitsU8 => {
            if field.aux > 8 {
                return Err(CodecError::InvalidConstraint);
            }
            // SAFETY: Caller guarantees `src` points to an initialized `u8`.
            let v = unsafe { src.cast::<u8>().read() } as u64;
            encode_bit_string_fixed_u64(writer, v, field.aux)
        }
        FieldStorageKind::FastFixedBitsU16 => {
            if field.aux > 16 {
                return Err(CodecError::InvalidConstraint);
            }
            // SAFETY: Caller guarantees `src` points to an initialized `u16`.
            let v = unsafe { src.cast::<u16>().read() } as u64;
            encode_bit_string_fixed_u64(writer, v, field.aux)
        }
        FieldStorageKind::FastFixedBitsU32 => {
            if field.aux > 32 {
                return Err(CodecError::InvalidConstraint);
            }
            // SAFETY: Caller guarantees `src` points to an initialized `u32`.
            let v = unsafe { src.cast::<u32>().read() } as u64;
            encode_bit_string_fixed_u64(writer, v, field.aux)
        }
        FieldStorageKind::FastFixedBitsU64 => {
            if field.aux > 64 {
                return Err(CodecError::InvalidConstraint);
            }
            // SAFETY: Caller guarantees `src` points to an initialized `u64`.
            let v = unsafe { src.cast::<u64>().read() };
            encode_bit_string_fixed_u64(writer, v, field.aux)
        }
        FieldStorageKind::FastConstrainedU8 => {
            // SAFETY: Caller guarantees `src` points to an initialized `u8`.
            let v = unsafe { src.cast::<u8>().read() } as i64;
            encode_constrained_int(writer, v, field.aux as i32 as i64, field.type_id.0 as u64)
        }
        FieldStorageKind::FastConstrainedU16 => {
            // SAFETY: Caller guarantees `src` points to an initialized `u16`.
            let v = unsafe { src.cast::<u16>().read() } as i64;
            encode_constrained_int(writer, v, field.aux as i32 as i64, field.type_id.0 as u64)
        }
        FieldStorageKind::FastConstrainedU32 => {
            // SAFETY: Caller guarantees `src` points to an initialized `u32`.
            let v = unsafe { src.cast::<u32>().read() } as i64;
            encode_constrained_int(writer, v, field.aux as i32 as i64, field.type_id.0 as u64)
        }
        FieldStorageKind::FastConstrainedI8 => {
            // SAFETY: Caller guarantees `src` points to an initialized `i8`.
            let v = unsafe { src.cast::<i8>().read() } as i64;
            encode_constrained_int(writer, v, field.aux as i32 as i64, field.type_id.0 as u64)
        }
        FieldStorageKind::FastConstrainedI16 => {
            // SAFETY: Caller guarantees `src` points to an initialized `i16`.
            let v = unsafe { src.cast::<i16>().read() } as i64;
            encode_constrained_int(writer, v, field.aux as i32 as i64, field.type_id.0 as u64)
        }
        FieldStorageKind::FastConstrainedI32 => {
            // SAFETY: Caller guarantees `src` points to an initialized `i32`.
            let v = unsafe { src.cast::<i32>().read() } as i64;
            encode_constrained_int(writer, v, field.aux as i32 as i64, field.type_id.0 as u64)
        }
        FieldStorageKind::FastExtEnum => {
            let root_count = u16::try_from(field.aux).map_err(|_| CodecError::InvalidLayout)?;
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
            encode_enumerated(writer, idx, root_count as u32, true)
        }
        _ => Err(CodecError::InvalidLayout),
    }
}

/// Out-of-line encoder for inline variable-size APER `SmallBitString{8,16,32,64}` /
/// `OptSmallBitString{8,16,32,64}` fields.
///
/// Kept out-of-line from [`encode_fast_primitive`] so the main primitive jump table retains its
/// zero-spill register allocation.
///
/// # Safety
/// `src` must point to an initialized, aligned `(Opt)SmallBitString` matching `skind`.
#[inline(never)]
pub(super) unsafe fn encode_fast_small_bits(
    writer: &mut BitWriter<'_>,
    field: &FieldLayoutEntry,
    skind: FieldStorageKind,
    src: *const u8,
) -> Result<(), CodecError> {
    let lb = ((field.aux >> 8) & 0xFF) as u8;
    let ub = (field.aux & 0xFF) as u8;
    let is_opt = FieldOptionalKind::is_opt_small_bits(field.is_optional);
    match skind {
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

