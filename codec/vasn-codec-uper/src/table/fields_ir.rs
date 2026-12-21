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
use super::fields_fast::*;
use super::ioc::*;
use super::micro_ops::*;
use super::schema::*;
use super::sequence::*;

/// Decodes a single validated field into `dst`.
///
/// # Safety
/// `dst` must point to writable, properly aligned memory of at least `rem_bytes` for
/// `field.storage_kind` within the enclosing struct (`struct_base`, `struct_size`).
#[allow(clippy::too_many_arguments)]
pub(super) unsafe fn decode_field_raw<'a>(
    reader: &mut BitReader<'a>,
    arena: &mut BumpArena<'a>,
    schema: &UperTableSchema<'_>,
    field: &FieldLayoutEntry,
    struct_base: *const u8,
    struct_size: usize,
    dst: *mut u8,
    rem_bytes: usize,
    depth: usize,
) -> Result<(), CodecError> {
    let kind = field.kind().ok_or(CodecError::InvalidLayout)?;

    // Fast dispatch for structural / open-type / pre-baked fast primitives / micro-ops.
    match kind {
        FieldStorageKind::Null => return Ok(()),
        FieldStorageKind::OpenTypeSlice => {
            let raw = decode_open_type_slice(reader, arena)?;
            // SAFETY: `dst` is validated for `&'a [u8]`.
            unsafe { dst.cast::<&'a [u8]>().write(raw) };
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
            // SAFETY: `dst` is validated for `kind` by `validate_field_offsets`.
            return unsafe { decode_fast_primitive(reader, field, kind, dst) };
        }
        FieldStorageKind::UnitEnumRun => return Err(CodecError::InvalidLayout),
        FieldStorageKind::BitWindowRun => {
            // SAFETY: `dst` spans `rem_bytes` writable bytes; every slot offset/align is verified.
            return unsafe { decode_bit_window_run_checked(reader, schema, field.aux_idx, dst, rem_bytes) };
        }
        FieldStorageKind::SeqOfTableStruct => {
            // SAFETY: `dst` is validated for `&'a [Elem]` wide slice pointer.
            return unsafe {
                decode_seq_of_table_struct(reader, arena, schema, field.aux_idx, dst, depth, false)
            };
        }
        FieldStorageKind::BatchConstrainedInt => {
            // SAFETY: `dst` is validated for `&'a [T]` wide slice pointer.
            return unsafe { decode_batch_constrained_int(reader, arena, schema, field.aux_idx, dst) };
        }
        FieldStorageKind::Choice => {
            // SAFETY: `dst` was validated against `schema.choices[field.aux_idx]` size & align.
            return unsafe {
                decode_choice_into(reader, arena, schema, field.aux_idx as usize, dst, depth + 1)
            };
        }
        FieldStorageKind::KeyedOpenType => {
            // SAFETY: `dst` was validated for `schema.ioc_tables[field.aux_idx]`, and `struct_base`
            // spans `struct_size` bytes with already-decoded sibling key.
            return unsafe {
                decode_keyed_open_type(
                    reader,
                    arena,
                    schema,
                    field.aux_idx,
                    struct_base,
                    struct_size,
                    dst,
                    depth,
                    false,
                )
            };
        }
        FieldStorageKind::NestedStruct => {
            // SAFETY: `dst` was validated against `schema.structs[field.aux_idx]` size & align,
            // and the caller of `decode_struct`/`decode_struct_into` guarantees schema agreement.
            return unsafe {
                decode_struct_into(
                    reader,
                    arena,
                    schema,
                    field.aux_idx as usize,
                    dst,
                    depth + 1,
                )
            };
        }
        FieldStorageKind::Custom => {
            if let Some(dispatch_fn) = schema.custom_decode_dispatch {
                // SAFETY: `dst` was validated against `schema.custom_meta[field.aux_idx]`
                // `field_size` and `field_align` by `validate_field_offsets`.
                return unsafe { dispatch_fn(field.aux_idx, reader, arena, dst) };
            }
            let custom = schema
                .custom_codecs
                .get(field.aux_idx as usize)
                .ok_or(CodecError::InvalidLayout)?;
            // SAFETY: `dst` was validated against `custom.field_size` and `custom.field_align`.
            return unsafe { (custom.decode)(reader, arena, dst) };
        }
        _ => {}
    }

    // SAFETY: `dst` is validated for `kind`; delegates to IR-backed decoder.
    unsafe { decode_field_ir(reader, arena, schema, field, kind, dst) }
}

/// Decodes an IR-backed UPER leaf field into `dst`.
///
/// # Safety
/// `dst` must point to writable, properly aligned memory for `kind`.
#[inline(never)]
pub(super) unsafe fn decode_field_ir<'a>(
    reader: &mut BitReader<'a>,
    arena: &mut BumpArena<'a>,
    schema: &UperTableSchema<'_>,
    field: &FieldLayoutEntry,
    kind: FieldStorageKind,
    dst: *mut u8,
) -> Result<(), CodecError> {

    let desc = resolve_uper_desc(&schema.ir, field.type_id)?;
    let type_kind = desc.type_kind().ok_or(CodecError::InvalidLayout)?;

    match type_kind {
        TypeKind::Boolean => {
            if kind != FieldStorageKind::Bool {
                return Err(CodecError::InvalidLayout);
            }
            let v = decode_bool(reader)?;
            // SAFETY: `dst` is validated for `bool`.
            unsafe { dst.cast::<bool>().write(v) };
            Ok(())
        }
        TypeKind::Null => {
            if kind != FieldStorageKind::Null {
                return Err(CodecError::InvalidLayout);
            }
            Ok(())
        }
        TypeKind::Integer => {
            let val_i128 = decode_ir_integer(reader, &schema.ir, desc)?;
            // SAFETY: `dst` is validated for `kind`.
            unsafe { write_int_to_storage(dst, kind, val_i128) }
        }
        TypeKind::Enumerated => {
            let root_count = desc.payload_count as u32;
            let idx = decode_enumerated(reader, root_count, desc.is_extensible())?;
            match kind {
                FieldStorageKind::EnumIndex => {
                    // SAFETY: `dst` is validated for `EnumIndex`.
                    unsafe { dst.cast::<EnumIndex>().write(idx) };
                    Ok(())
                }
                FieldStorageKind::U8 | FieldStorageKind::U16 | FieldStorageKind::U32 => {
                    let EnumIndex::Root(root) = idx else {
                        return Err(CodecError::InvalidEnumIndex);
                    };
                    // SAFETY: `dst` is validated for `kind`.
                    unsafe { write_int_to_storage(dst, kind, root as i128) }
                }
                _ => Err(CodecError::InvalidLayout),
            }
        }
        TypeKind::BitString => {
            let lb = usize::try_from(desc.lb_or_aux).map_err(|_| CodecError::InvalidConstraint)?;
            let ub = if desc.range_or_ub == u32::MAX {
                None
            } else {
                Some(desc.range_or_ub as usize)
            };
            match kind {
                FieldStorageKind::U8
                | FieldStorageKind::U16
                | FieldStorageKind::U32
                | FieldStorageKind::U64 => {
                    if desc.is_extensible() || ub != Some(lb) || lb > 64 {
                        return Err(CodecError::InvalidLayout);
                    }
                    let bits = decode_bit_string_fixed_u64(reader, lb as u32)?;
                    // SAFETY: `dst` is validated for `kind`.
                    unsafe { write_int_to_storage(dst, kind, bits as i128) }
                }
                FieldStorageKind::U128 => {
                    if desc.is_extensible() || ub != Some(lb) || lb > 128 {
                        return Err(CodecError::InvalidLayout);
                    }
                    let bits = decode_bit_string_fixed_u128(reader, lb as u32)?;
                    // SAFETY: `dst` is validated for `u128`.
                    unsafe { dst.cast::<u128>().write(bits) };
                    Ok(())
                }
                FieldStorageKind::BitSlice => {
                    let bs = decode_bit_string_slice(reader, arena, lb, ub, desc.is_extensible())?;
                    // SAFETY: `dst` is validated for `BitSlice<'a>`.
                    unsafe { dst.cast::<BitSlice<'a>>().write(bs) };
                    Ok(())
                }
                _ => Err(CodecError::InvalidLayout),
            }
        }
        TypeKind::OctetString => {
            let lb = usize::try_from(desc.lb_or_aux).map_err(|_| CodecError::InvalidConstraint)?;
            let ub = if desc.range_or_ub == u32::MAX {
                None
            } else {
                Some(desc.range_or_ub as usize)
            };
            match kind {
                FieldStorageKind::InlineBytes => {
                    let n = field.aux_idx as usize;
                    if desc.is_extensible() || ub != Some(lb) || lb != n {
                        return Err(CodecError::InvalidLayout);
                    }
                    // SAFETY: `validate_field_offsets` proved `dst` has `n` writable bytes.
                    let dst_slice = unsafe { slice::from_raw_parts_mut(dst, n) };
                    reader.read_unaligned_bytes(dst_slice)
                }
                FieldStorageKind::ByteSlice => {
                    let bytes =
                        decode_octet_string_slice(reader, arena, lb, ub, desc.is_extensible())?;
                    // SAFETY: `dst` is validated for `&'a [u8]`.
                    unsafe { dst.cast::<&'a [u8]>().write(bytes) };
                    Ok(())
                }
                _ => Err(CodecError::InvalidLayout),
            }
        }
        TypeKind::OpenType => {
            if kind != FieldStorageKind::ByteSlice {
                return Err(CodecError::InvalidLayout);
            }
            let raw = decode_open_type_slice(reader, arena)?;
            // SAFETY: `dst` is validated for `&'a [u8]`.
            unsafe { dst.cast::<&'a [u8]>().write(raw) };
            Ok(())
        }
        TypeKind::NumericString
        | TypeKind::PrintableString
        | TypeKind::VisibleString
        | TypeKind::IA5String => {
            if kind != FieldStorageKind::StrSlice {
                return Err(CodecError::InvalidLayout);
            }
            let lb = usize::try_from(desc.lb_or_aux).map_err(|_| CodecError::InvalidConstraint)?;
            let ub = if desc.range_or_ub == u32::MAX {
                None
            } else {
                Some(desc.range_or_ub as usize)
            };
            let s = if desc.payload_start != NO_PAYLOAD {
                let aid = AlphabetId::new(desc.payload_start);
                let alpha = schema.ir.alphabet(aid).ok_or(CodecError::InvalidLayout)?;
                let chars = schema
                    .ir
                    .alphabet_chars_slice(aid)
                    .ok_or(CodecError::InvalidLayout)?;
                decode_custom_alphabet_string(
                    reader,
                    arena,
                    alpha,
                    chars,
                    lb,
                    ub,
                    desc.is_extensible(),
                )?
            } else {
                let km = type_kind_to_known_multiplier(type_kind)?;
                decode_known_multiplier_string(reader, arena, km, lb, ub, desc.is_extensible())?
            };
            // SAFETY: `dst` is validated for `&'a str`.
            unsafe { dst.cast::<&'a str>().write(s) };
            Ok(())
        }
        TypeKind::Utf8String => {
            if kind != FieldStorageKind::StrSlice {
                return Err(CodecError::InvalidLayout);
            }
            let s = decode_utf8_string(reader, arena)?;
            // SAFETY: `dst` is validated for `&'a str`.
            unsafe { dst.cast::<&'a str>().write(s) };
            Ok(())
        }
        _ => Err(CodecError::InvalidLayout),
    }
}


/// Encodes a single validated field from `src`.
///
/// # Safety
/// `src` must point to an initialized, properly aligned value of `field.storage_kind` within a
/// buffer of at least `rem_bytes`.
pub(super) unsafe fn encode_field_raw(
    writer: &mut BitWriter<'_>,
    predictor: &mut OpenTypeLenPredictor,
    schema: &UperTableSchema<'_>,
    field: &FieldLayoutEntry,
    src: *const u8,
    rem_bytes: usize,
    depth: usize,
) -> Result<(), CodecError> {
    let kind = field.kind().ok_or(CodecError::InvalidLayout)?;

    match kind {
        FieldStorageKind::Null => return Ok(()),
        FieldStorageKind::OpenTypeSlice => {
            // SAFETY: `src` is validated for `&[u8]`.
            let raw = unsafe { src.cast::<&[u8]>().read() };
            return encode_open_type_raw(writer, raw);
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
            // SAFETY: `src` is validated for `kind` by `validate_field_offsets`.
            return unsafe { encode_fast_primitive(writer, field, kind, src) };
        }
        FieldStorageKind::UnitEnumRun => return Err(CodecError::InvalidLayout),
        FieldStorageKind::BitWindowRun => {
            // SAFETY: `src` spans `rem_bytes` readable bytes; every slot offset/align is verified.
            return unsafe { encode_bit_window_run_checked(writer, schema, field.aux_idx, src, rem_bytes) };
        }
        FieldStorageKind::SeqOfTableStruct => {
            // SAFETY: `src` is validated for `&[Elem]` wide slice pointer.
            return unsafe {
                encode_seq_of_table_struct(
                    writer,
                    predictor,
                    schema,
                    field.aux_idx,
                    src,
                    depth,
                    false,
                )
            };
        }
        FieldStorageKind::BatchConstrainedInt => {
            // SAFETY: `src` is validated for `&[T]` wide slice pointer.
            return unsafe { encode_batch_constrained_int(writer, schema, field.aux_idx, src) };
        }
        FieldStorageKind::Choice => {
            // SAFETY: `src` points to an initialized `#[repr(C, u16)]` `CHOICE` matching `schema.choices[aux_idx]`.
            return unsafe {
                encode_choice_from(
                    writer,
                    predictor,
                    schema,
                    field.aux_idx as usize,
                    src,
                    depth + 1,
                )
            };
        }
        FieldStorageKind::KeyedOpenType => {
            // SAFETY: `src` points to an initialized `#[repr(C, u16)]` `OpenTypeEnum`.
            return unsafe {
                encode_keyed_open_type(writer, predictor, schema, field.aux_idx, src, depth, false)
            };
        }
        FieldStorageKind::NestedStruct => {
            // SAFETY: `src` points to an initialized nested `#[repr(C)]` struct matching the schema.
            return unsafe {
                encode_struct_from(
                    writer,
                    predictor,
                    schema,
                    field.aux_idx as usize,
                    src,
                    depth + 1,
                )
            };
        }
        FieldStorageKind::Custom => {
            if let Some(dispatch_fn) = schema.custom_encode_dispatch {
                // SAFETY: `src` was validated against `schema.custom_meta[field.aux_idx]`
                // `field_size` and `field_align` by `validate_field_offsets`.
                return unsafe { dispatch_fn(field.aux_idx, writer, predictor, src) };
            }
            let custom = schema
                .custom_codecs
                .get(field.aux_idx as usize)
                .ok_or(CodecError::InvalidLayout)?;
            // SAFETY: `src` was validated against `custom.field_size` and `custom.field_align`.
            return unsafe { (custom.encode)(writer, predictor, src) };
        }
        _ => {}
    }

    // SAFETY: `src` is validated for `kind`; delegates to IR-backed encoder.
    unsafe { encode_field_ir(writer, schema, field, kind, src) }
}

/// Encodes an IR-backed UPER leaf field from `src`.
///
/// # Safety
/// `src` must point to an initialized, properly aligned value for `kind`.
#[inline(never)]
pub(super) unsafe fn encode_field_ir(
    writer: &mut BitWriter<'_>,
    schema: &UperTableSchema<'_>,
    field: &FieldLayoutEntry,
    kind: FieldStorageKind,
    src: *const u8,
) -> Result<(), CodecError> {

    let desc = resolve_uper_desc(&schema.ir, field.type_id)?;
    let type_kind = desc.type_kind().ok_or(CodecError::InvalidLayout)?;

    match type_kind {
        TypeKind::Boolean => {
            if kind != FieldStorageKind::Bool {
                return Err(CodecError::InvalidLayout);
            }
            // SAFETY: `src` is validated for an initialized `bool`.
            let v = unsafe { src.cast::<bool>().read() };
            encode_bool(writer, v)
        }
        TypeKind::Null => {
            if kind != FieldStorageKind::Null {
                return Err(CodecError::InvalidLayout);
            }
            Ok(())
        }
        TypeKind::Integer => {
            // SAFETY: `src` is validated for `kind`.
            let val_i128 = unsafe { read_int_from_storage(src, kind)? };
            encode_ir_integer(writer, &schema.ir, desc, val_i128)
        }
        TypeKind::Enumerated => {
            let root_count = desc.payload_count as u32;
            let idx = match kind {
                FieldStorageKind::EnumIndex => {
                    // SAFETY: `src` is validated for `EnumIndex`.
                    unsafe { src.cast::<EnumIndex>().read() }
                }
                FieldStorageKind::U8 | FieldStorageKind::U16 | FieldStorageKind::U32 => {
                    // SAFETY: `src` is validated for `kind`.
                    let raw = unsafe { read_int_from_storage(src, kind)? };
                    let root = u32::try_from(raw).map_err(|_| CodecError::InvalidEnumIndex)?;
                    EnumIndex::Root(root)
                }
                _ => return Err(CodecError::InvalidLayout),
            };
            encode_enumerated(writer, root_count, desc.is_extensible(), idx)
        }
        TypeKind::BitString => {
            let lb = usize::try_from(desc.lb_or_aux).map_err(|_| CodecError::InvalidConstraint)?;
            let ub = if desc.range_or_ub == u32::MAX {
                None
            } else {
                Some(desc.range_or_ub as usize)
            };
            match kind {
                FieldStorageKind::U8
                | FieldStorageKind::U16
                | FieldStorageKind::U32
                | FieldStorageKind::U64 => {
                    if desc.is_extensible() || ub != Some(lb) || lb > 64 {
                        return Err(CodecError::InvalidLayout);
                    }
                    // SAFETY: `src` is validated for `kind`.
                    let v = unsafe { read_int_from_storage(src, kind)? };
                    let bits = u64::try_from(v).map_err(|_| CodecError::InvalidConstraint)?;
                    encode_bit_string_fixed_u64(writer, lb as u32, bits)
                }
                FieldStorageKind::U128 => {
                    if desc.is_extensible() || ub != Some(lb) || lb > 128 {
                        return Err(CodecError::InvalidLayout);
                    }
                    // SAFETY: `src` is validated for `u128`.
                    let bits = unsafe { src.cast::<u128>().read() };
                    encode_bit_string_fixed_u128(writer, lb as u32, bits)
                }
                FieldStorageKind::BitSlice => {
                    // SAFETY: `src` is validated for `BitSlice`.
                    let bs = unsafe { src.cast::<BitSlice<'_>>().read() };
                    encode_bit_string_slice(writer, bs, lb, ub, desc.is_extensible())
                }
                _ => Err(CodecError::InvalidLayout),
            }
        }
        TypeKind::OctetString => {
            let lb = usize::try_from(desc.lb_or_aux).map_err(|_| CodecError::InvalidConstraint)?;
            let ub = if desc.range_or_ub == u32::MAX {
                None
            } else {
                Some(desc.range_or_ub as usize)
            };
            match kind {
                FieldStorageKind::InlineBytes => {
                    let n = field.aux_idx as usize;
                    if desc.is_extensible() || ub != Some(lb) || lb != n {
                        return Err(CodecError::InvalidLayout);
                    }
                    // SAFETY: `validate_field_offsets` proved `src` has `n` initialized bytes.
                    let src_slice = unsafe { slice::from_raw_parts(src, n) };
                    writer.write_unaligned_bytes(src_slice)
                }
                FieldStorageKind::ByteSlice => {
                    // SAFETY: `src` is validated for `&[u8]`.
                    let bytes = unsafe { src.cast::<&[u8]>().read() };
                    encode_octet_string_slice(writer, bytes, lb, ub, desc.is_extensible())
                }
                _ => Err(CodecError::InvalidLayout),
            }
        }
        TypeKind::OpenType => {
            if kind != FieldStorageKind::ByteSlice {
                return Err(CodecError::InvalidLayout);
            }
            // SAFETY: `src` is validated for `&[u8]`.
            let raw = unsafe { src.cast::<&[u8]>().read() };
            encode_open_type_raw(writer, raw)
        }
        TypeKind::NumericString
        | TypeKind::PrintableString
        | TypeKind::VisibleString
        | TypeKind::IA5String => {
            if kind != FieldStorageKind::StrSlice {
                return Err(CodecError::InvalidLayout);
            }
            let lb = usize::try_from(desc.lb_or_aux).map_err(|_| CodecError::InvalidConstraint)?;
            let ub = if desc.range_or_ub == u32::MAX {
                None
            } else {
                Some(desc.range_or_ub as usize)
            };
            // SAFETY: `src` is validated for `&str`.
            let s = unsafe { src.cast::<&str>().read() };
            if desc.payload_start != NO_PAYLOAD {
                let aid = AlphabetId::new(desc.payload_start);
                let alpha = schema.ir.alphabet(aid).ok_or(CodecError::InvalidLayout)?;
                let chars = schema
                    .ir
                    .alphabet_chars_slice(aid)
                    .ok_or(CodecError::InvalidLayout)?;
                encode_custom_alphabet_string(
                    writer,
                    alpha,
                    chars,
                    s,
                    lb,
                    ub,
                    desc.is_extensible(),
                )
            } else {
                let km = type_kind_to_known_multiplier(type_kind)?;
                encode_known_multiplier_string(writer, km, s, lb, ub, desc.is_extensible())
            }
        }
        TypeKind::Utf8String => {
            if kind != FieldStorageKind::StrSlice {
                return Err(CodecError::InvalidLayout);
            }
            // SAFETY: `src` is validated for `&str`.
            let s = unsafe { src.cast::<&str>().read() };
            encode_utf8_string(writer, s)
        }
        _ => Err(CodecError::InvalidLayout),
    }
}

/// Decodes an IR-described `INTEGER` into `i128` using the UPER regime in `desc`.
pub(super) fn decode_ir_integer(
    reader: &mut BitReader<'_>,
    ir: &IrTables<'_>,
    desc: &UperTypeDesc,
) -> Result<i128, CodecError> {
    let regime = desc.regime().ok_or(CodecError::InvalidLayout)?;
    let extensible = desc.is_extensible();
    match regime {
        UperRegime::ZeroBits => {
            if extensible && reader.read_bit()? {
                return decode_unconstrained_int_i128(reader);
            }
            let lb = if desc.payload_start != NO_PAYLOAD {
                ir.wide_range(WideRangeId::new(desc.payload_start))
                    .ok_or(CodecError::InvalidLayout)?
                    .lb
            } else {
                desc.lb_or_aux as i128
            };
            Ok(lb)
        }
        UperRegime::ConstrainedBitField => {
            if desc.payload_start != NO_PAYLOAD {
                let wide = ir
                    .wide_range(WideRangeId::new(desc.payload_start))
                    .ok_or(CodecError::InvalidLayout)?;
                if extensible && reader.read_bit()? {
                    decode_unconstrained_int_i128(reader)
                } else {
                    decode_wide_constrained_int(reader, wide.lb, wide.ub)
                }
            } else if extensible && reader.read_bit()? {
                decode_unconstrained_int_i128(reader)
            } else {
                Ok(decode_constrained_int(reader, desc.lb_or_aux, desc.range_or_ub as u64)? as i128)
            }
        }
        UperRegime::SemiConstrained => {
            if extensible && reader.read_bit()? {
                return decode_unconstrained_int_i128(reader);
            }
            let lb = if desc.payload_start != NO_PAYLOAD {
                ir.wide_range(WideRangeId::new(desc.payload_start))
                    .ok_or(CodecError::InvalidLayout)?
                    .lb
            } else {
                desc.lb_or_aux as i128
            };
            decode_semi_constrained_int_i128(reader, lb)
        }
        UperRegime::Unconstrained => {
            if extensible {
                let _ = reader.read_bit()?;
            }
            decode_unconstrained_int_i128(reader)
        }
        UperRegime::NormallySmall => Ok(decode_normally_small_nonneg_int(reader)? as i128),
        _ => Err(CodecError::InvalidLayout),
    }
}

/// Encodes `val` as an IR-described `INTEGER` using the UPER regime in `desc`.
pub(super) fn encode_ir_integer(
    writer: &mut BitWriter<'_>,
    ir: &IrTables<'_>,
    desc: &UperTypeDesc,
    val: i128,
) -> Result<(), CodecError> {
    let regime = desc.regime().ok_or(CodecError::InvalidLayout)?;
    let extensible = desc.is_extensible();
    match regime {
        UperRegime::ZeroBits => {
            let lb = if desc.payload_start != NO_PAYLOAD {
                ir.wide_range(WideRangeId::new(desc.payload_start))
                    .ok_or(CodecError::InvalidLayout)?
                    .lb
            } else {
                desc.lb_or_aux as i128
            };
            if extensible {
                if val == lb {
                    writer.write_bit(false)
                } else {
                    writer.write_bit(true)?;
                    encode_unconstrained_int_i128(writer, val)
                }
            } else if val == lb {
                Ok(())
            } else {
                Err(CodecError::InvalidConstraint)
            }
        }
        UperRegime::ConstrainedBitField => {
            if desc.payload_start != NO_PAYLOAD {
                let wide = ir
                    .wide_range(WideRangeId::new(desc.payload_start))
                    .ok_or(CodecError::InvalidLayout)?;
                if extensible {
                    if val >= wide.lb && val <= wide.ub {
                        writer.write_bit(false)?;
                        encode_wide_constrained_int(writer, wide.lb, wide.ub, val)
                    } else {
                        writer.write_bit(true)?;
                        encode_unconstrained_int_i128(writer, val)
                    }
                } else {
                    encode_wide_constrained_int(writer, wide.lb, wide.ub, val)
                }
            } else if extensible {
                if let Ok(v64) = i64::try_from(val) {
                    encode_extensible_int(writer, desc.lb_or_aux, desc.range_or_ub as u64, v64)
                } else {
                    writer.write_bit(true)?;
                    encode_unconstrained_int_i128(writer, val)
                }
            } else {
                let v = i64::try_from(val).map_err(|_| CodecError::InvalidConstraint)?;
                encode_constrained_int(writer, desc.lb_or_aux, desc.range_or_ub as u64, v)
            }
        }
        UperRegime::SemiConstrained => {
            let lb = if desc.payload_start != NO_PAYLOAD {
                ir.wide_range(WideRangeId::new(desc.payload_start))
                    .ok_or(CodecError::InvalidLayout)?
                    .lb
            } else {
                desc.lb_or_aux as i128
            };
            if extensible {
                if val >= lb {
                    writer.write_bit(false)?;
                    encode_semi_constrained_int_i128(writer, lb, val)
                } else {
                    writer.write_bit(true)?;
                    encode_unconstrained_int_i128(writer, val)
                }
            } else {
                encode_semi_constrained_int_i128(writer, lb, val)
            }
        }
        UperRegime::Unconstrained => {
            if extensible {
                writer.write_bit(false)?;
            }
            encode_unconstrained_int_i128(writer, val)
        }
        UperRegime::NormallySmall => {
            let v = u64::try_from(val).map_err(|_| CodecError::InvalidConstraint)?;
            encode_normally_small_nonneg_int(writer, v)
        }
        _ => Err(CodecError::InvalidLayout),
    }
}

/// Writes an `i128` value into a validated integer storage slot.
///
/// # Safety
/// `dst` must be aligned and writable for the concrete integer type corresponding to `kind`.
pub(super) unsafe fn write_int_to_storage(
    dst: *mut u8,
    kind: FieldStorageKind,
    val: i128,
) -> Result<(), CodecError> {
    match kind {
        FieldStorageKind::U8 => {
            let v = u8::try_from(val).map_err(|_| CodecError::InvalidConstraint)?;
            // SAFETY: `dst` is validated for `u8`.
            unsafe { dst.cast::<u8>().write(v) };
            Ok(())
        }
        FieldStorageKind::U16 => {
            let v = u16::try_from(val).map_err(|_| CodecError::InvalidConstraint)?;
            // SAFETY: `dst` is validated for `u16`.
            unsafe { dst.cast::<u16>().write(v) };
            Ok(())
        }
        FieldStorageKind::U32 => {
            let v = u32::try_from(val).map_err(|_| CodecError::InvalidConstraint)?;
            // SAFETY: `dst` is validated for `u32`.
            unsafe { dst.cast::<u32>().write(v) };
            Ok(())
        }
        FieldStorageKind::U64 => {
            let v = u64::try_from(val).map_err(|_| CodecError::InvalidConstraint)?;
            // SAFETY: `dst` is validated for `u64`.
            unsafe { dst.cast::<u64>().write(v) };
            Ok(())
        }
        FieldStorageKind::I8 => {
            let v = i8::try_from(val).map_err(|_| CodecError::InvalidConstraint)?;
            // SAFETY: `dst` is validated for `i8`.
            unsafe { dst.cast::<i8>().write(v) };
            Ok(())
        }
        FieldStorageKind::I16 => {
            let v = i16::try_from(val).map_err(|_| CodecError::InvalidConstraint)?;
            // SAFETY: `dst` is validated for `i16`.
            unsafe { dst.cast::<i16>().write(v) };
            Ok(())
        }
        FieldStorageKind::I32 => {
            let v = i32::try_from(val).map_err(|_| CodecError::InvalidConstraint)?;
            // SAFETY: `dst` is validated for `i32`.
            unsafe { dst.cast::<i32>().write(v) };
            Ok(())
        }
        FieldStorageKind::I64 => {
            let v = i64::try_from(val).map_err(|_| CodecError::InvalidConstraint)?;
            // SAFETY: `dst` is validated for `i64`.
            unsafe { dst.cast::<i64>().write(v) };
            Ok(())
        }
        FieldStorageKind::I128 => {
            // SAFETY: `dst` is validated for `i128`.
            unsafe { dst.cast::<i128>().write(val) };
            Ok(())
        }
        _ => Err(CodecError::InvalidLayout),
    }
}

/// Reads an integer from a validated storage slot as `i128`.
///
/// # Safety
/// `src` must point to an initialized, aligned value of the concrete integer type for `kind`.
pub(super) unsafe fn read_int_from_storage(src: *const u8, kind: FieldStorageKind) -> Result<i128, CodecError> {
    match kind {
        FieldStorageKind::U8 => {
            // SAFETY: Caller guarantees `src` points to an initialized, aligned `u8`.
            Ok(unsafe { src.cast::<u8>().read() } as i128)
        }
        FieldStorageKind::U16 => {
            // SAFETY: Caller guarantees `src` points to an initialized, aligned `u16`.
            Ok(unsafe { src.cast::<u16>().read() } as i128)
        }
        FieldStorageKind::U32 => {
            // SAFETY: Caller guarantees `src` points to an initialized, aligned `u32`.
            Ok(unsafe { src.cast::<u32>().read() } as i128)
        }
        FieldStorageKind::U64 => {
            // SAFETY: Caller guarantees `src` points to an initialized, aligned `u64`.
            Ok(unsafe { src.cast::<u64>().read() } as i128)
        }
        FieldStorageKind::I8 => {
            // SAFETY: Caller guarantees `src` points to an initialized, aligned `i8`.
            Ok(unsafe { src.cast::<i8>().read() } as i128)
        }
        FieldStorageKind::I16 => {
            // SAFETY: Caller guarantees `src` points to an initialized, aligned `i16`.
            Ok(unsafe { src.cast::<i16>().read() } as i128)
        }
        FieldStorageKind::I32 => {
            // SAFETY: Caller guarantees `src` points to an initialized, aligned `i32`.
            Ok(unsafe { src.cast::<i32>().read() } as i128)
        }
        FieldStorageKind::I64 => {
            // SAFETY: Caller guarantees `src` points to an initialized, aligned `i64`.
            Ok(unsafe { src.cast::<i64>().read() } as i128)
        }
        FieldStorageKind::I128 => {
            // SAFETY: Caller guarantees `src` points to an initialized, aligned `i128`.
            Ok(unsafe { src.cast::<i128>().read() })
        }
        _ => Err(CodecError::InvalidLayout),
    }
}

/// Maps a known-multiplier [`TypeKind`] to [`KnownMultiplierKind`].
#[inline]
pub(super) const fn type_kind_to_known_multiplier(kind: TypeKind) -> Result<KnownMultiplierKind, CodecError> {
    match kind {
        TypeKind::NumericString => Ok(KnownMultiplierKind::Numeric),
        TypeKind::PrintableString => Ok(KnownMultiplierKind::Printable),
        TypeKind::VisibleString => Ok(KnownMultiplierKind::Visible),
        TypeKind::IA5String => Ok(KnownMultiplierKind::Ia5),
        _ => Err(CodecError::InvalidLayout),
    }
}

