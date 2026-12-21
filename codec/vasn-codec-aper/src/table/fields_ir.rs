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
use super::fields_fast::*;
use super::flat_ie::*;
use super::ioc::*;
use super::micro_ops::*;
use super::schema::*;
use super::sequence::*;

/// Decodes a single field value into `dst + val_off`.
///
/// # Safety
/// `dst` must point to `struct_size` writable bytes valid for lifetime `'a`.
#[allow(clippy::too_many_arguments)]
pub(super) unsafe fn decode_field_value<'a>(
    reader: &mut BitReader<'a>,
    arena: &mut BumpArena<'a>,
    schema: &AperTableSchema<'_>,
    field: &FieldLayoutEntry,
    skind: FieldStorageKind,
    dst: *mut u8,
    struct_size: usize,
    val_off: usize,
    depth: usize,
) -> Result<(), CodecError> {
    macro_rules! write_val {
        ($ty:ty, $val:expr) => {{
            let val: $ty = $val;
            // SAFETY: Caller guarantees `dst` spans `struct_size` bytes; `checked_mut_ptr` proves
            // bounds and alignment for `$ty`.
            let p = unsafe {
                checked_mut_ptr(dst, struct_size, val_off, mem::size_of::<$ty>(), mem::align_of::<$ty>())?
            };
            // SAFETY: `p` is non-null, aligned to `align_of::<$ty>()`, and valid for `size_of::<$ty>()` writable bytes.
            unsafe {
                p.cast::<$ty>().write(val);
            }
        }};
    }

    // Fast dispatch for structural / open-type / pre-baked fast primitives / micro-ops (zero IR lookup).
    match skind {
        FieldStorageKind::Null => return Ok(()),
        FieldStorageKind::Bool => {
            let v = decode_bool(reader)?;
            write_val!(bool, v);
            return Ok(());
        }
        FieldStorageKind::InlineBytes => {
            let n = field.aux as usize;
            // SAFETY: Caller guarantees `dst` spans `struct_size` bytes; `checked_mut_ptr` proves
            // `[val_off .. val_off + n]` is strictly in bounds.
            let p = unsafe { checked_mut_ptr(dst, struct_size, val_off, n, 1)? };
            if n > 0 {
                // SAFETY: `p` points to `n` disjoint writable bytes inside `dst`.
                let out_slice = unsafe { slice::from_raw_parts_mut(p, n) };
                if n <= 2 {
                    reader.read_unaligned_bytes(out_slice)?;
                } else {
                    reader.align_to_octet()?;
                    let s = reader.read_aligned_bytes(n)?;
                    out_slice.copy_from_slice(s);
                }
            }
            return Ok(());
        }
        FieldStorageKind::OpenTypeSlice => {
            let s = decode_open_type_slice(reader, arena)?;
            write_val!(&'a [u8], s);
            return Ok(());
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
            let (sz, align) = fast_prim_size_align(skind);
            // SAFETY: Caller guarantees `dst` spans `struct_size` bytes; `checked_mut_ptr` proves
            // bounds and alignment for `skind`.
            let p = unsafe { checked_mut_ptr(dst, struct_size, val_off, sz, align)? };
            // SAFETY: `p` is validated for bounds and alignment of `skind`.
            return unsafe { decode_fast_primitive(reader, field, skind, p) };
        }
        FieldStorageKind::BitWindowRun => {
            let run_idx = u16::try_from(field.aux).map_err(|_| CodecError::InvalidLayout)?;
            // SAFETY: `dst` spans `struct_size` bytes and `val_off <= struct_size`.
            let p = unsafe { checked_mut_ptr(dst, struct_size, val_off, 0, 1)? };
            // SAFETY: `p` spans `struct_size - val_off` writable bytes; every slot is validated.
            return unsafe {
                decode_bit_window_run_checked(reader, schema, run_idx, p, struct_size - val_off)
            };
        }
        FieldStorageKind::SeqOfTableStruct => {
            let desc_idx = u16::try_from(field.aux).map_err(|_| CodecError::InvalidLayout)?;
            // SAFETY: `checked_mut_ptr` validates bounds & alignment for a slice wide pointer.
            let p = unsafe {
                checked_mut_ptr(
                    dst,
                    struct_size,
                    val_off,
                    mem::size_of::<&[u8]>(),
                    mem::align_of::<&[u8]>(),
                )?
            };
            // SAFETY: `p` is aligned and writable for `&'a [Elem]` wide slice pointer.
            return unsafe {
                decode_seq_of_table_struct(reader, arena, schema, desc_idx, p, depth, false)
            };
        }
        FieldStorageKind::Choice => {
            let choice = schema
                .choices
                .get(field.aux as usize)
                .ok_or(CodecError::InvalidLayout)?;
            let csize = choice.choice_size as usize;
            let calign = choice.choice_align as usize;
            if calign == 0 || !calign.is_power_of_two() {
                return Err(CodecError::InvalidLayout);
            }
            // SAFETY: `checked_mut_ptr` proves `[val_off .. val_off + csize]` is in bounds and aligned.
            let p = unsafe { checked_mut_ptr(dst, struct_size, val_off, csize, calign)? };
            // SAFETY: `p` satisfies all alignment & bounds preconditions for `decode_choice_into`.
            return unsafe { decode_choice_into(reader, arena, schema, field.aux, p, depth + 1) };
        }
        FieldStorageKind::KeyedOpenType => {
            let ioc_idx = u16::try_from(field.aux).map_err(|_| CodecError::InvalidLayout)?;
            let ioc = schema
                .ioc_tables
                .get(ioc_idx as usize)
                .ok_or(CodecError::InvalidLayout)?;
            let esize = ioc.enum_size as usize;
            let ealign = ioc.enum_align();
            // SAFETY: `checked_mut_ptr` proves `[val_off .. val_off + esize]` is in bounds and aligned.
            let p = unsafe { checked_mut_ptr(dst, struct_size, val_off, esize, ealign)? };
            // SAFETY: `dst` spans `struct_size` bytes with sibling key already decoded; `p` is validated.
            return unsafe {
                decode_keyed_open_type::<false>(
                    reader,
                    arena,
                    schema,
                    ioc_idx,
                    dst,
                    struct_size,
                    p,
                    depth,
                )
            };
        }
        FieldStorageKind::NestedSeq => {
            let nested = schema
                .structs
                .get(field.aux as usize)
                .ok_or(CodecError::InvalidLayout)?;
            let nested_size = nested.struct_size as usize;
            let nested_align = nested.struct_align as usize;
            if nested_align == 0 || !nested_align.is_power_of_two() {
                return Err(CodecError::InvalidLayout);
            }
            // SAFETY: Caller guarantees `dst` spans `struct_size` bytes; `checked_mut_ptr` proves
            // `p` is aligned to `nested_align` and has `nested_size` writable bytes.
            let p = unsafe {
                checked_mut_ptr(dst, struct_size, val_off, nested_size, nested_align)?
            };
            // SAFETY: `p` satisfies all alignment and bounds preconditions for `decode_struct_into`.
            unsafe {
                decode_struct_into(reader, arena, schema, field.aux, p, depth + 1)?;
            }
            return Ok(());
        }
        FieldStorageKind::FlatIeContainer => {
            let c = schema
                .flat_ie
                .containers
                .get(field.aux as usize)
                .ok_or(CodecError::InvalidLayout)?;
            let csize = c.struct_size as usize;
            let calign = c.struct_align as usize;
            if calign == 0 || !calign.is_power_of_two() {
                return Err(CodecError::InvalidLayout);
            }
            // SAFETY: `checked_mut_ptr` proves `[val_off .. val_off + csize]` is in bounds and aligned.
            let p = unsafe { checked_mut_ptr(dst, struct_size, val_off, csize, calign)? };
            // SAFETY: `p` satisfies bounds & alignment preconditions for `decode_flat_ie_container_into`.
            return unsafe {
                decode_flat_ie_container_into(reader, arena, schema, field.aux, p, depth + 1)
            };
        }
        FieldStorageKind::OptRawExtContainer => {
            // SAFETY: `checked_mut_ptr` validates bounds & alignment for `RawExtContainer<'a>`.
            let p = unsafe {
                checked_mut_ptr(
                    dst,
                    struct_size,
                    val_off,
                    mem::size_of::<RawExtContainer<'a>>(),
                    mem::align_of::<RawExtContainer<'a>>(),
                )?
            };
            // SAFETY: `p` is aligned and writable for `RawExtContainer<'a>`.
            return unsafe { decode_raw_ext_container_into(reader, arena, p) };
        }
        FieldStorageKind::FlatChoiceWithExt => {
            let c = schema
                .flat_ie
                .choices
                .get(field.aux as usize)
                .ok_or(CodecError::InvalidLayout)?;
            let csize = c.choice_size as usize;
            let calign = c.choice_align as usize;
            if calign == 0 || !calign.is_power_of_two() {
                return Err(CodecError::InvalidLayout);
            }
            // SAFETY: `checked_mut_ptr` proves `[val_off .. val_off + csize]` is in bounds and aligned.
            let p = unsafe { checked_mut_ptr(dst, struct_size, val_off, csize, calign)? };
            // SAFETY: `p` satisfies bounds & alignment preconditions for `decode_flat_choice_ext_into`.
            return unsafe {
                decode_flat_choice_ext_into(reader, arena, schema, field.aux, p, depth + 1)
            };
        }
        FieldStorageKind::FlatPduEnvelope => {
            let e = schema
                .flat_ie
                .pdu_envelopes
                .get(field.aux as usize)
                .ok_or(CodecError::InvalidLayout)?;
            let esize = e.enum_size as usize;
            let ealign = e.enum_align as usize;
            if ealign == 0 || !ealign.is_power_of_two() {
                return Err(CodecError::InvalidLayout);
            }
            // SAFETY: `checked_mut_ptr` proves `[val_off .. val_off + esize]` is in bounds and aligned.
            let p = unsafe { checked_mut_ptr(dst, struct_size, val_off, esize, ealign)? };
            // SAFETY: `p` satisfies bounds & alignment preconditions for `decode_flat_pdu_envelope_into`.
            return unsafe {
                decode_flat_pdu_envelope_into(reader, arena, schema, field.aux, p, depth + 1)
            };
        }
        FieldStorageKind::Custom => {
            if let Some(dispatch_fn) = schema.custom_decode_dispatch {
                let idx = u16::try_from(field.aux).map_err(|_| CodecError::InvalidLayout)?;
                let meta = schema
                    .custom_meta
                    .get(idx as usize)
                    .ok_or(CodecError::InvalidLayout)?;
                let field_size = meta.field_size as usize;
                let field_align = meta.field_align as usize;
                if field_align == 0 || !field_align.is_power_of_two() {
                    return Err(CodecError::InvalidLayout);
                }
                // SAFETY: Caller guarantees `dst` spans `struct_size` bytes; `checked_mut_ptr`
                // proves `[val_off .. val_off + field_size]` is in bounds and aligned to `field_align`.
                let p =
                    unsafe { checked_mut_ptr(dst, struct_size, val_off, field_size, field_align)? };
                // SAFETY: Caller of `decode_struct` / `decode_struct_into` guarantees
                // `dispatch_fn(idx, ...)` and `(meta.field_size, meta.field_align)` match the
                // concrete field type at `val_off` inside the target struct.
                unsafe {
                    dispatch_fn(idx, reader, arena, p)?;
                }
                return Ok(());
            }
            let entry = schema
                .custom_codecs
                .get(field.aux as usize)
                .ok_or(CodecError::InvalidLayout)?;
            let field_size = entry.field_size as usize;
            let field_align = entry.field_align as usize;
            if field_align == 0 || !field_align.is_power_of_two() {
                return Err(CodecError::InvalidLayout);
            }
            // SAFETY: Caller guarantees `dst` spans `struct_size` bytes; `checked_mut_ptr` proves
            // `[val_off .. val_off + field_size]` is in bounds and aligned to `field_align`.
            let p = unsafe { checked_mut_ptr(dst, struct_size, val_off, field_size, field_align)? };
            // SAFETY: Caller of `decode_struct` / `decode_struct_into` guarantees `entry.decode`
            // and `(entry.field_size, entry.field_align)` match the concrete field type at
            // `val_off` inside the target struct.
            unsafe {
                (entry.decode)(reader, arena, p)?;
            }
            return Ok(());
        }
        _ => {}
    }

    let desc = resolve_aper_type(&schema.ir, field.type_id)?;

    match skind {
        FieldStorageKind::IntU8 => {
            let v = u8::try_from(decode_ir_int(reader, &schema.ir, desc)?)
                .map_err(|_| CodecError::InvalidConstraint)?;
            write_val!(u8, v);
        }
        FieldStorageKind::IntU16 => {
            let v = u16::try_from(decode_ir_int(reader, &schema.ir, desc)?)
                .map_err(|_| CodecError::InvalidConstraint)?;
            write_val!(u16, v);
        }
        FieldStorageKind::IntU32 => {
            let v = u32::try_from(decode_ir_int(reader, &schema.ir, desc)?)
                .map_err(|_| CodecError::InvalidConstraint)?;
            write_val!(u32, v);
        }
        FieldStorageKind::IntU64 => {
            let v = u64::try_from(decode_ir_int(reader, &schema.ir, desc)?)
                .map_err(|_| CodecError::InvalidConstraint)?;
            write_val!(u64, v);
        }
        FieldStorageKind::IntI8 => {
            let v = i8::try_from(decode_ir_int(reader, &schema.ir, desc)?)
                .map_err(|_| CodecError::InvalidConstraint)?;
            write_val!(i8, v);
        }
        FieldStorageKind::IntI16 => {
            let v = i16::try_from(decode_ir_int(reader, &schema.ir, desc)?)
                .map_err(|_| CodecError::InvalidConstraint)?;
            write_val!(i16, v);
        }
        FieldStorageKind::IntI32 => {
            let v = i32::try_from(decode_ir_int(reader, &schema.ir, desc)?)
                .map_err(|_| CodecError::InvalidConstraint)?;
            write_val!(i32, v);
        }
        FieldStorageKind::IntI64 => {
            let v = i64::try_from(decode_ir_int(reader, &schema.ir, desc)?)
                .map_err(|_| CodecError::InvalidConstraint)?;
            write_val!(i64, v);
        }
        FieldStorageKind::IntI128 => {
            let v = decode_ir_int(reader, &schema.ir, desc)?;
            write_val!(i128, v);
        }
        FieldStorageKind::EnumU32 => {
            let root_count = desc.payload_count as u32;
            let idx = match decode_enumerated(reader, root_count, desc.is_extensible())? {
                EnumIndex::Root(i) => i,
                EnumIndex::Extension(e) => root_count
                    .checked_add(e)
                    .ok_or(CodecError::InvalidEnumIndex)?,
            };
            write_val!(u32, idx);
        }
        FieldStorageKind::FixedBitsU8
        | FieldStorageKind::FixedBitsU16
        | FieldStorageKind::FixedBitsU32
        | FieldStorageKind::FixedBitsU64
        | FieldStorageKind::FixedBitsU128 => {
            if desc.is_extensible() && reader.read_bit()? {
                return Err(CodecError::CapacityExceeded);
            }
            let bit_len = if field.aux != 0 {
                field.aux
            } else {
                u32::try_from(desc.lb_or_aux).map_err(|_| CodecError::InvalidConstraint)?
            };
            match skind {
                FieldStorageKind::FixedBitsU8 => {
                    if bit_len > 8 {
                        return Err(CodecError::InvalidConstraint);
                    }
                    let v = decode_bit_string_fixed_u64(reader, bit_len)? as u8;
                    write_val!(u8, v);
                }
                FieldStorageKind::FixedBitsU16 => {
                    if bit_len > 16 {
                        return Err(CodecError::InvalidConstraint);
                    }
                    let v = decode_bit_string_fixed_u64(reader, bit_len)? as u16;
                    write_val!(u16, v);
                }
                FieldStorageKind::FixedBitsU32 => {
                    if bit_len > 32 {
                        return Err(CodecError::InvalidConstraint);
                    }
                    let v = decode_bit_string_fixed_u64(reader, bit_len)? as u32;
                    write_val!(u32, v);
                }
                FieldStorageKind::FixedBitsU64 => {
                    if bit_len > 64 {
                        return Err(CodecError::InvalidConstraint);
                    }
                    let v = decode_bit_string_fixed_u64(reader, bit_len)?;
                    write_val!(u64, v);
                }
                FieldStorageKind::FixedBitsU128 => {
                    if bit_len > 128 {
                        return Err(CodecError::InvalidConstraint);
                    }
                    let v = decode_bit_string_fixed_u128(reader, bit_len)?;
                    write_val!(u128, v);
                }
                _ => unreachable!(),
            }
        }
        FieldStorageKind::FixedBytes => {
            if desc.is_extensible() && reader.read_bit()? {
                return Err(CodecError::CapacityExceeded);
            }
            let n = field.aux as usize;
            // SAFETY: Caller guarantees `dst` spans `struct_size` bytes; `checked_mut_ptr` proves
            // `[val_off .. val_off + n]` is strictly in bounds.
            let p = unsafe { checked_mut_ptr(dst, struct_size, val_off, n, 1)? };
            if n > 0 {
                // SAFETY: `p` points to `n` disjoint writable bytes inside `dst`.
                let out_slice = unsafe { slice::from_raw_parts_mut(p, n) };
                if n <= 2 {
                    reader.read_unaligned_bytes(out_slice)?;
                } else {
                    reader.align_to_octet()?;
                    let s = reader.read_aligned_bytes(n)?;
                    out_slice.copy_from_slice(s);
                }
            }
        }
        FieldStorageKind::BitSlice => {
            let (lb, ub, ext) = size_bounds(desc)?;
            let bs = decode_bit_string_slice(reader, arena, lb, ub, ext)?;
            write_val!(BitSlice<'a>, bs);
        }
        FieldStorageKind::OctetSlice => {
            let (lb, ub, ext) = size_bounds(desc)?;
            let s = decode_octet_string_slice(reader, arena, lb, ub, ext)?;
            write_val!(&'a [u8], s);
        }
        FieldStorageKind::StrSlice => {
            let kind = desc.type_kind().ok_or(CodecError::InvalidConstraint)?;
            let s = if matches!(kind, TypeKind::Utf8String | TypeKind::OtherString) {
                decode_utf8_string(reader, arena)?
            } else if kind.is_known_multiplier_string() {
                let (lb, ub, ext) = size_bounds(desc)?;
                let alpha = if desc.payload_start != NO_PAYLOAD {
                    let aid = AlphabetId::new(desc.payload_start);
                    let entry = schema
                        .ir
                        .alphabet(aid)
                        .ok_or(CodecError::InvalidLayout)?;
                    let chars = schema
                        .ir
                        .alphabet_chars_slice(aid)
                        .ok_or(CodecError::InvalidLayout)?;
                    Some((entry, chars))
                } else {
                    None
                };
                decode_known_multiplier_string(reader, arena, kind, lb, ub, ext, alpha)?
            } else {
                return Err(CodecError::InvalidConstraint);
            };
            write_val!(&'a str, s);
        }
        FieldStorageKind::Bool
        | FieldStorageKind::InlineBytes
        | FieldStorageKind::OpenTypeSlice
        | FieldStorageKind::FastRootEnumU8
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
        | FieldStorageKind::BitWindowRun
        | FieldStorageKind::SeqOfTableStruct
        | FieldStorageKind::Null
        | FieldStorageKind::Choice
        | FieldStorageKind::KeyedOpenType
        | FieldStorageKind::FastExtEnum
        | FieldStorageKind::NestedSeq
        | FieldStorageKind::FlatIeContainer
        | FieldStorageKind::OptRawExtContainer
        | FieldStorageKind::FlatChoiceWithExt
        | FieldStorageKind::FlatPduEnvelope
        | FieldStorageKind::Custom => unreachable!(),
    }

    Ok(())
}


/// Encodes a single field value located at `src + val_off`.
///
/// # Safety
/// `src` must point to `struct_size` initialized readable bytes.
#[allow(clippy::too_many_arguments)]
pub(super) unsafe fn encode_field_value(
    writer: &mut BitWriter<'_>,
    predictor: &mut OpenTypeLenPredictor,
    schema: &AperTableSchema<'_>,
    field: &FieldLayoutEntry,
    skind: FieldStorageKind,
    src: *const u8,
    struct_size: usize,
    val_off: usize,
    depth: usize,
) -> Result<(), CodecError> {
    macro_rules! read_val {
        ($ty:ty) => {{
            // SAFETY: Caller guarantees `src` spans `struct_size` bytes; `checked_const_ptr`
            // verifies bounds and alignment for `$ty`.
            let p = unsafe {
                checked_const_ptr(src, struct_size, val_off, mem::size_of::<$ty>(), mem::align_of::<$ty>())?
            };
            // SAFETY: `p` is aligned and points to an initialized `$ty` inside `src`.
            unsafe { ptr::read(p.cast::<$ty>()) }
        }};
    }

    // Fast dispatch for structural / open-type / pre-baked fast primitives / micro-ops (zero IR lookup).
    match skind {
        FieldStorageKind::Null => return Ok(()),
        FieldStorageKind::Bool => {
            let v = read_val!(bool);
            encode_bool(writer, v)?;
            return Ok(());
        }
        FieldStorageKind::InlineBytes => {
            let n = field.aux as usize;
            // SAFETY: Caller guarantees `src` spans `struct_size` bytes; `checked_const_ptr`
            // verifies `[val_off .. val_off + n]` is strictly in bounds.
            let p = unsafe { checked_const_ptr(src, struct_size, val_off, n, 1)? };
            if n > 0 {
                // SAFETY: `p` points to `n` initialized readable bytes inside `src`.
                let in_slice = unsafe { slice::from_raw_parts(p, n) };
                if n <= 2 {
                    writer.write_unaligned_bytes(in_slice)?;
                } else {
                    writer.align_to_octet_zero()?;
                    writer.write_aligned_bytes(in_slice)?;
                }
            }
            return Ok(());
        }
        FieldStorageKind::OpenTypeSlice => {
            let s = read_val!(&[u8]);
            encode_open_type_raw(writer, s)?;
            return Ok(());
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
            let (sz, align) = fast_prim_size_align(skind);
            // SAFETY: Caller guarantees `src` spans `struct_size` bytes; `checked_const_ptr`
            // verifies bounds and alignment for `skind`.
            let p = unsafe { checked_const_ptr(src, struct_size, val_off, sz, align)? };
            // SAFETY: `p` is validated for bounds and alignment of initialized `skind`.
            return unsafe { encode_fast_primitive(writer, field, skind, p) };
        }
        FieldStorageKind::BitWindowRun => {
            let run_idx = u16::try_from(field.aux).map_err(|_| CodecError::InvalidLayout)?;
            // SAFETY: `src` spans `struct_size` bytes and `val_off <= struct_size`.
            let p = unsafe { checked_const_ptr(src, struct_size, val_off, 0, 1)? };
            // SAFETY: `p` spans `struct_size - val_off` readable bytes; every slot is validated.
            return unsafe {
                encode_bit_window_run_checked(writer, schema, run_idx, p, struct_size - val_off)
            };
        }
        FieldStorageKind::SeqOfTableStruct => {
            let desc_idx = u16::try_from(field.aux).map_err(|_| CodecError::InvalidLayout)?;
            // SAFETY: `checked_const_ptr` validates bounds & alignment for a slice wide pointer.
            let p = unsafe {
                checked_const_ptr(
                    src,
                    struct_size,
                    val_off,
                    mem::size_of::<&[u8]>(),
                    mem::align_of::<&[u8]>(),
                )?
            };
            // SAFETY: `p` points to an initialized `&[Elem]` wide slice pointer.
            return unsafe {
                encode_seq_of_table_struct(writer, predictor, schema, desc_idx, p, depth, false)
            };
        }
        FieldStorageKind::Choice => {
            let choice = schema
                .choices
                .get(field.aux as usize)
                .ok_or(CodecError::InvalidLayout)?;
            let csize = choice.choice_size as usize;
            let calign = choice.choice_align as usize;
            if calign == 0 || !calign.is_power_of_two() {
                return Err(CodecError::InvalidLayout);
            }
            // SAFETY: `checked_const_ptr` verifies alignment and bounds for the nested CHOICE.
            let p = unsafe { checked_const_ptr(src, struct_size, val_off, csize, calign)? };
            // SAFETY: `p` points to an initialized `#[repr(C, u16)]` CHOICE matching `field.aux`.
            return unsafe {
                encode_choice_from(writer, predictor, schema, field.aux, p, depth + 1)
            };
        }
        FieldStorageKind::KeyedOpenType => {
            let ioc_idx = u16::try_from(field.aux).map_err(|_| CodecError::InvalidLayout)?;
            let ioc = schema
                .ioc_tables
                .get(ioc_idx as usize)
                .ok_or(CodecError::InvalidLayout)?;
            let esize = ioc.enum_size as usize;
            let ealign = ioc.enum_align();
            // SAFETY: `checked_const_ptr` verifies alignment and bounds for the `OpenTypeEnum`.
            let p = unsafe { checked_const_ptr(src, struct_size, val_off, esize, ealign)? };
            // SAFETY: `p` points to an initialized `#[repr(C, u16)]` `OpenTypeEnum`.
            return unsafe {
                encode_keyed_open_type::<false>(writer, predictor, schema, ioc_idx, p, depth)
            };
        }
        FieldStorageKind::NestedSeq => {
            let nested = schema
                .structs
                .get(field.aux as usize)
                .ok_or(CodecError::InvalidLayout)?;
            let nested_size = nested.struct_size as usize;
            let nested_align = nested.struct_align as usize;
            if nested_align == 0 || !nested_align.is_power_of_two() {
                return Err(CodecError::InvalidLayout);
            }
            // SAFETY: Caller guarantees `src` spans `struct_size` bytes; `checked_const_ptr`
            // verifies alignment and bounds for the nested struct.
            let p = unsafe {
                checked_const_ptr(src, struct_size, val_off, nested_size, nested_align)?
            };
            // SAFETY: `p` satisfies all alignment and bounds preconditions for `encode_struct_from`.
            unsafe {
                encode_struct_from(writer, predictor, schema, field.aux, p, depth + 1)?;
            }
            return Ok(());
        }
        FieldStorageKind::FlatIeContainer => {
            let c = schema
                .flat_ie
                .containers
                .get(field.aux as usize)
                .ok_or(CodecError::InvalidLayout)?;
            let csize = c.struct_size as usize;
            let calign = c.struct_align as usize;
            if calign == 0 || !calign.is_power_of_two() {
                return Err(CodecError::InvalidLayout);
            }
            // SAFETY: `checked_const_ptr` verifies alignment and bounds for the flat container.
            let p = unsafe { checked_const_ptr(src, struct_size, val_off, csize, calign)? };
            // SAFETY: `p` points to an initialized flat container matching `field.aux`.
            return unsafe {
                encode_flat_ie_container_from(writer, predictor, schema, field.aux, p, depth + 1)
            };
        }
        FieldStorageKind::OptRawExtContainer => {
            // SAFETY: `checked_const_ptr` verifies alignment and bounds for `RawExtContainer`.
            let p = unsafe {
                checked_const_ptr(
                    src,
                    struct_size,
                    val_off,
                    mem::size_of::<RawExtContainer<'_>>(),
                    mem::align_of::<RawExtContainer<'_>>(),
                )?
            };
            // SAFETY: `p` points to an initialized `RawExtContainer`.
            return unsafe { encode_raw_ext_container_from(writer, p) };
        }
        FieldStorageKind::FlatChoiceWithExt => {
            let c = schema
                .flat_ie
                .choices
                .get(field.aux as usize)
                .ok_or(CodecError::InvalidLayout)?;
            let csize = c.choice_size as usize;
            let calign = c.choice_align as usize;
            if calign == 0 || !calign.is_power_of_two() {
                return Err(CodecError::InvalidLayout);
            }
            // SAFETY: `checked_const_ptr` verifies alignment and bounds for the flat CHOICE.
            let p = unsafe { checked_const_ptr(src, struct_size, val_off, csize, calign)? };
            // SAFETY: `p` points to an initialized `#[repr(C, u16)]` flat CHOICE.
            return unsafe {
                encode_flat_choice_ext_from(writer, predictor, schema, field.aux, p, depth + 1)
            };
        }
        FieldStorageKind::FlatPduEnvelope => {
            let e = schema
                .flat_ie
                .pdu_envelopes
                .get(field.aux as usize)
                .ok_or(CodecError::InvalidLayout)?;
            let esize = e.enum_size as usize;
            let ealign = e.enum_align as usize;
            if ealign == 0 || !ealign.is_power_of_two() {
                return Err(CodecError::InvalidLayout);
            }
            // SAFETY: `checked_const_ptr` verifies alignment and bounds for the flat PDU envelope.
            let p = unsafe { checked_const_ptr(src, struct_size, val_off, esize, ealign)? };
            // SAFETY: `p` points to an initialized `#[repr(C, u16)]` flat PDU envelope.
            return unsafe {
                encode_flat_pdu_envelope_from(writer, predictor, schema, field.aux, p, depth + 1)
            };
        }
        FieldStorageKind::Custom => {
            if let Some(dispatch_fn) = schema.custom_encode_dispatch {
                let idx = u16::try_from(field.aux).map_err(|_| CodecError::InvalidLayout)?;
                let meta = schema
                    .custom_meta
                    .get(idx as usize)
                    .ok_or(CodecError::InvalidLayout)?;
                let field_size = meta.field_size as usize;
                let field_align = meta.field_align as usize;
                if field_align == 0 || !field_align.is_power_of_two() {
                    return Err(CodecError::InvalidLayout);
                }
                // SAFETY: Caller guarantees `src` spans `struct_size` bytes; `checked_const_ptr`
                // verifies `[val_off .. val_off + field_size]` is in bounds and aligned to `field_align`.
                let p = unsafe {
                    checked_const_ptr(src, struct_size, val_off, field_size, field_align)?
                };
                // SAFETY: Caller of `encode_struct` / `encode_struct_from` guarantees
                // `dispatch_fn(idx, ...)` and `(meta.field_size, meta.field_align)` match the
                // concrete initialized field type at `val_off` inside `src`.
                unsafe {
                    dispatch_fn(idx, writer, predictor, p)?;
                }
                return Ok(());
            }
            let entry = schema
                .custom_codecs
                .get(field.aux as usize)
                .ok_or(CodecError::InvalidLayout)?;
            let field_size = entry.field_size as usize;
            let field_align = entry.field_align as usize;
            if field_align == 0 || !field_align.is_power_of_two() {
                return Err(CodecError::InvalidLayout);
            }
            // SAFETY: Caller guarantees `src` spans `struct_size` bytes; `checked_const_ptr`
            // verifies `[val_off .. val_off + field_size]` is in bounds and aligned to `field_align`.
            let p =
                unsafe { checked_const_ptr(src, struct_size, val_off, field_size, field_align)? };
            // SAFETY: Caller of `encode_struct` / `encode_struct_from` guarantees `entry.encode`
            // and `(entry.field_size, entry.field_align)` match the concrete initialized field
            // type at `val_off` inside `src`.
            unsafe {
                (entry.encode)(writer, predictor, p)?;
            }
            return Ok(());
        }
        _ => {}
    }

    let desc = resolve_aper_type(&schema.ir, field.type_id)?;

    match skind {
        FieldStorageKind::IntU8 => {
            encode_ir_int(writer, &schema.ir, desc, read_val!(u8) as i128)?;
        }
        FieldStorageKind::IntU16 => {
            encode_ir_int(writer, &schema.ir, desc, read_val!(u16) as i128)?;
        }
        FieldStorageKind::IntU32 => {
            encode_ir_int(writer, &schema.ir, desc, read_val!(u32) as i128)?;
        }
        FieldStorageKind::IntU64 => {
            encode_ir_int(writer, &schema.ir, desc, read_val!(u64) as i128)?;
        }
        FieldStorageKind::IntI8 => {
            encode_ir_int(writer, &schema.ir, desc, read_val!(i8) as i128)?;
        }
        FieldStorageKind::IntI16 => {
            encode_ir_int(writer, &schema.ir, desc, read_val!(i16) as i128)?;
        }
        FieldStorageKind::IntI32 => {
            encode_ir_int(writer, &schema.ir, desc, read_val!(i32) as i128)?;
        }
        FieldStorageKind::IntI64 => {
            encode_ir_int(writer, &schema.ir, desc, read_val!(i64) as i128)?;
        }
        FieldStorageKind::IntI128 => {
            encode_ir_int(writer, &schema.ir, desc, read_val!(i128))?;
        }
        FieldStorageKind::EnumU32 => {
            let root_count = desc.payload_count as u32;
            let raw = read_val!(u32);
            let idx = if raw < root_count {
                EnumIndex::Root(raw)
            } else {
                EnumIndex::Extension(raw - root_count)
            };
            encode_enumerated(writer, idx, root_count, desc.is_extensible())?;
        }
        FieldStorageKind::FixedBitsU8
        | FieldStorageKind::FixedBitsU16
        | FieldStorageKind::FixedBitsU32
        | FieldStorageKind::FixedBitsU64
        | FieldStorageKind::FixedBitsU128 => {
            if desc.is_extensible() {
                writer.write_bit(false)?;
            }
            let bit_len = if field.aux != 0 {
                field.aux
            } else {
                u32::try_from(desc.lb_or_aux).map_err(|_| CodecError::InvalidConstraint)?
            };
            match skind {
                FieldStorageKind::FixedBitsU8 => {
                    if bit_len > 8 {
                        return Err(CodecError::InvalidConstraint);
                    }
                    encode_bit_string_fixed_u64(writer, read_val!(u8) as u64, bit_len)?;
                }
                FieldStorageKind::FixedBitsU16 => {
                    if bit_len > 16 {
                        return Err(CodecError::InvalidConstraint);
                    }
                    encode_bit_string_fixed_u64(writer, read_val!(u16) as u64, bit_len)?;
                }
                FieldStorageKind::FixedBitsU32 => {
                    if bit_len > 32 {
                        return Err(CodecError::InvalidConstraint);
                    }
                    encode_bit_string_fixed_u64(writer, read_val!(u32) as u64, bit_len)?;
                }
                FieldStorageKind::FixedBitsU64 => {
                    if bit_len > 64 {
                        return Err(CodecError::InvalidConstraint);
                    }
                    encode_bit_string_fixed_u64(writer, read_val!(u64), bit_len)?;
                }
                FieldStorageKind::FixedBitsU128 => {
                    if bit_len > 128 {
                        return Err(CodecError::InvalidConstraint);
                    }
                    encode_bit_string_fixed_u128(writer, read_val!(u128), bit_len)?;
                }
                _ => unreachable!(),
            }
        }
        FieldStorageKind::FixedBytes => {
            if desc.is_extensible() {
                writer.write_bit(false)?;
            }
            let n = field.aux as usize;
            // SAFETY: Caller guarantees `src` spans `struct_size` bytes; `checked_const_ptr`
            // verifies `[val_off .. val_off + n]` is strictly in bounds.
            let p = unsafe { checked_const_ptr(src, struct_size, val_off, n, 1)? };
            if n > 0 {
                // SAFETY: `p` points to `n` initialized readable bytes inside `src`.
                let in_slice = unsafe { slice::from_raw_parts(p, n) };
                if n <= 2 {
                    writer.write_unaligned_bytes(in_slice)?;
                } else {
                    writer.align_to_octet_zero()?;
                    writer.write_aligned_bytes(in_slice)?;
                }
            }
        }
        FieldStorageKind::BitSlice => {
            let (lb, ub, ext) = size_bounds(desc)?;
            let bs = read_val!(BitSlice<'_>);
            encode_bit_string_slice(writer, bs, lb, ub, ext)?;
        }
        FieldStorageKind::OctetSlice => {
            let (lb, ub, ext) = size_bounds(desc)?;
            let s = read_val!(&[u8]);
            encode_octet_string_slice(writer, s, lb, ub, ext)?;
        }
        FieldStorageKind::StrSlice => {
            let kind = desc.type_kind().ok_or(CodecError::InvalidConstraint)?;
            let s = read_val!(&str);
            if matches!(kind, TypeKind::Utf8String | TypeKind::OtherString) {
                encode_utf8_string(writer, s)?;
            } else if kind.is_known_multiplier_string() {
                let (lb, ub, ext) = size_bounds(desc)?;
                let alpha = if desc.payload_start != NO_PAYLOAD {
                    let aid = AlphabetId::new(desc.payload_start);
                    let entry = schema
                        .ir
                        .alphabet(aid)
                        .ok_or(CodecError::InvalidLayout)?;
                    let chars = schema
                        .ir
                        .alphabet_chars_slice(aid)
                        .ok_or(CodecError::InvalidLayout)?;
                    Some((entry, chars))
                } else {
                    None
                };
                encode_known_multiplier_string(writer, s, kind, lb, ub, ext, alpha)?;
            } else {
                return Err(CodecError::InvalidConstraint);
            }
        }
        FieldStorageKind::Bool
        | FieldStorageKind::InlineBytes
        | FieldStorageKind::OpenTypeSlice
        | FieldStorageKind::FastRootEnumU8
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
        | FieldStorageKind::BitWindowRun
        | FieldStorageKind::SeqOfTableStruct
        | FieldStorageKind::Null
        | FieldStorageKind::Choice
        | FieldStorageKind::KeyedOpenType
        | FieldStorageKind::FastExtEnum
        | FieldStorageKind::NestedSeq
        | FieldStorageKind::FlatIeContainer
        | FieldStorageKind::OptRawExtContainer
        | FieldStorageKind::FlatChoiceWithExt
        | FieldStorageKind::FlatPduEnvelope
        | FieldStorageKind::Custom => unreachable!(),
    }

    Ok(())
}

// ===========================================================================
// Stage 3A: Trusted Zero-Validation Fast APER Table VM & Micro-Op Kernels
// ===========================================================================

