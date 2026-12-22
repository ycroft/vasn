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
    decode_open_type_reader, decode_open_type_slice, decode_semi_constrained_int_i128,
    decode_unconstrained_int_i128, decode_utf8_string, decode_wide_constrained_int,
    encode_batch_constrained_u8, encode_batch_constrained_u16, encode_bit_string_fixed_u64,
    encode_bit_string_fixed_u128, encode_bit_string_slice, encode_bool, encode_constrained_int,
    encode_custom_alphabet_string, encode_enumerated, encode_extensible_int,
    encode_known_multiplier_string, encode_length_constrained, encode_length_unconstrained,
    encode_normally_small_length, encode_normally_small_nonneg_int, encode_octet_string_slice,
    encode_open_type_empty, encode_open_type_predicted_dyn, encode_open_type_predicted_in_place,
    encode_open_type_raw, encode_semi_constrained_int_i128, encode_unconstrained_int_i128,
    encode_utf8_string, encode_wide_constrained_int, skip_open_type, skip_unknown_extensions,
};
use super::fields_fast::*;
use super::fields_ir::*;
use super::schema::*;
use super::sequence::*;

/// Reads a sibling IOC key scalar from `struct_base + key_offset` as `i64`.
///
/// # Safety
/// `struct_base + key_offset` must point to an initialized, properly aligned scalar of `kind`.
#[inline]
pub(super) unsafe fn read_sibling_ioc_key(
    struct_base: *const u8,
    key_offset: usize,
    kind: IocKeyKind,
) -> i64 {
    // SAFETY: Caller guarantees `key_offset` is in bounds and aligned for `kind`.
    let p = unsafe { struct_base.add(key_offset) };
    match kind {
        IocKeyKind::U8 => {
            // SAFETY: `p` points to an initialized `u8`.
            (unsafe { p.cast::<u8>().read() }) as i64
        }
        IocKeyKind::U16 => {
            // SAFETY: `p` points to an initialized `u16`.
            (unsafe { p.cast::<u16>().read() }) as i64
        }
        IocKeyKind::U32 => {
            // SAFETY: `p` points to an initialized `u32`.
            (unsafe { p.cast::<u32>().read() }) as i64
        }
        IocKeyKind::I64 => {
            // SAFETY: `p` points to an initialized `i64`.
            unsafe { p.cast::<i64>().read() }
        }
        IocKeyKind::U64 => {
            // SAFETY: `p` points to an initialized `u64`.
            (unsafe { p.cast::<u64>().read() }) as i64
        }
        IocKeyKind::I8 => {
            // SAFETY: `p` points to an initialized `i8`.
            (unsafe { p.cast::<i8>().read() }) as i64
        }
        IocKeyKind::I16 => {
            // SAFETY: `p` points to an initialized `i16`.
            (unsafe { p.cast::<i16>().read() }) as i64
        }
        IocKeyKind::I32 => {
            // SAFETY: `p` points to an initialized `i32`.
            (unsafe { p.cast::<i32>().read() }) as i64
        }
    }
}

/// Decodes a table-mode `#[repr(C, u16)]` keyed `OpenTypeEnum` using 6-ISA `find_u16_sorted` (default)
/// or sorted `i64` binary search (`IocTableFlags::KEYS_I64`).
///
/// # Safety
/// - `struct_base` must point to the enclosing struct containing the already-decoded sibling key
///   at `ioc.key_offset`.
/// - `dst` must point to writable, properly aligned storage for the `#[repr(C, u16)]` `OpenTypeEnum`.
#[allow(clippy::too_many_arguments)]
pub(super) unsafe fn decode_keyed_open_type<'a, const TRUSTED: bool>(
    reader: &mut BitReader<'a>,
    arena: &mut BumpArena<'a>,
    schema: &UperTableSchema<'_>,
    ioc_idx: u16,
    struct_base: *const u8,
    struct_size: usize,
    dst: *mut u8,
    depth: usize,
) -> Result<(), CodecError> {
    let ioc = if TRUSTED {
        debug_assert!((ioc_idx as usize) < schema.ioc_tables.len());
        // SAFETY: Caller guarantees `ioc_idx < schema.ioc_tables.len()`.
        unsafe { schema.ioc_tables.get_unchecked(ioc_idx as usize) }
    } else {
        schema
            .ioc_tables
            .get(ioc_idx as usize)
            .ok_or(CodecError::InvalidLayout)?
    };
    let key_kind = IocKeyKind::try_from_u8(ioc.key_kind).ok_or(CodecError::InvalidLayout)?;
    let key_off = ioc.key_offset as usize;
    if !TRUSTED {
        let (ksz, kalign) = key_kind.size_align();
        let kend = key_off.checked_add(ksz).ok_or(CodecError::InvalidLayout)?;
        if kend > struct_size || (key_off & (kalign - 1)) != 0 {
            return Err(CodecError::InvalidLayout);
        }
    }
    // SAFETY: Sibling key at `struct_base + key_off` was decoded earlier in this struct.
    let key = unsafe { read_sibling_ioc_key(struct_base, key_off, key_kind) };

    // Inherit outer tail-padding availability and recursion depth when octet-aligned, falling back
    // seamlessly to unaligned SIMD `bit_copy` when unaligned.
    let (mut sub, raw) = decode_open_type_reader(reader, arena)?;
    let entry_count = ioc.entry_count as usize;
    let kstart = ioc.keys_start as usize;
    let found = if (ioc.flags & IocTableFlags::KEYS_I64) == 0 {
        let keys = if TRUSTED {
            debug_assert!(kstart + entry_count <= schema.ioc_keys_u16.len());
            // SAFETY: Caller guarantees `kstart..kstart + entry_count` is in bounds.
            unsafe { schema.ioc_keys_u16.get_unchecked(kstart..kstart + entry_count) }
        } else {
            let kend = kstart
                .checked_add(entry_count)
                .ok_or(CodecError::InvalidLayout)?;
            schema
                .ioc_keys_u16
                .get(kstart..kend)
                .ok_or(CodecError::InvalidLayout)?
        };
        u16::try_from(key)
            .ok()
            .and_then(|k16| find_u16_sorted(keys, k16))
    } else {
        let keys = if TRUSTED {
            debug_assert!(kstart + entry_count <= schema.ioc_keys_i64.len());
            // SAFETY: Caller guarantees `kstart..kstart + entry_count` is in bounds.
            unsafe { schema.ioc_keys_i64.get_unchecked(kstart..kstart + entry_count) }
        } else {
            let kend = kstart
                .checked_add(entry_count)
                .ok_or(CodecError::InvalidLayout)?;
            schema
                .ioc_keys_i64
                .get(kstart..kend)
                .ok_or(CodecError::InvalidLayout)?
        };
        keys.binary_search(&key).ok()
    };

    if let Some(idx) = found {
        let vstart = ioc.variants_start as usize;
        let variant = if TRUSTED {
            debug_assert!(vstart + idx < schema.fields.len());
            // SAFETY: Caller guarantees `vstart + idx < schema.fields.len()`.
            unsafe { schema.fields.get_unchecked(vstart + idx) }
        } else {
            schema
                .fields
                .get(vstart.checked_add(idx).ok_or(CodecError::InvalidLayout)?)
                .ok_or(CodecError::InvalidLayout)?
        };
        if TRUSTED {
            let off = variant.byte_offset as usize;
            if variant.storage_kind == FieldStorageKind::NestedStruct.as_u8() {
                // Fast path: bypass the multi-arm `decode_field_trusted` switch directly into
                // `decode_struct_into_trusted` for nested `SEQUENCE` IOC payloads.
                // SAFETY: Caller guarantees `dst.add(off)` matches `schema.structs[variant.aux_idx]`.
                unsafe {
                    decode_struct_into_trusted(
                        &mut sub,
                        arena,
                        schema,
                        variant.aux_idx as usize,
                        dst.add(off),
                        depth + 1,
                    )?;
                }
            } else if variant.storage_kind != FieldStorageKind::Null.as_u8() {
                // SAFETY: Caller guarantees `dst.add(off)` is aligned and writable for `variant`.
                unsafe {
                    decode_field_trusted(&mut sub, arena, schema, variant, dst, dst.add(off), depth)?;
                }
            }
        } else if variant.kind() != Some(FieldStorageKind::Null) {
            let off = variant.byte_offset as usize;
            let enum_size = ioc.enum_size as usize;
            let (vsz, valign) =
                field_inner_size_align(variant, schema, schema.custom_decode_dispatch.is_some())?;
            if off < 2
                || (off & (valign - 1)) != 0
                || off.checked_add(vsz).is_none_or(|e| e > enum_size)
            {
                return Err(CodecError::InvalidLayout);
            }
            // SAFETY: Validated `off` bounds & alignment within `enum_size`.
            unsafe {
                decode_field_raw(
                    &mut sub,
                    arena,
                    schema,
                    variant,
                    dst,
                    enum_size,
                    dst.add(off),
                    enum_size - off,
                    depth,
                )?;
            }
        }
        // SAFETY: `dst` is aligned to `ioc.enum_align() >= 2` with tag at offset 0.
        unsafe { dst.cast::<u16>().write(idx as u16) };
    } else {
        let payload_base = ioc.enum_align();
        let key_field_off = payload_base + mem::offset_of!(OpenTypeUnknownPayload<'static>, key);
        let raw_field_off = payload_base + mem::offset_of!(OpenTypeUnknownPayload<'static>, raw);
        if !TRUSTED {
            let end = raw_field_off
                .checked_add(mem::size_of::<&[u8]>())
                .ok_or(CodecError::InvalidLayout)?;
            if end > ioc.enum_size as usize {
                return Err(CodecError::InvalidLayout);
            }
        }
        // SAFETY: RFC 2195 `#[repr(C, u16)]` places `Unknown { key, raw }` payload at `enum_align`.
        unsafe {
            dst.add(key_field_off).cast::<i64>().write(key);
            dst.add(raw_field_off).cast::<&'a [u8]>().write(raw);
            dst.cast::<u16>().write(ioc.entry_count);
        }
    }

    Ok(())
}

/// Encodes a table-mode `#[repr(C, u16)]` keyed `OpenTypeEnum` from `src`.
///
/// # Safety
/// `src` must point to an initialized `#[repr(C, u16)]` `OpenTypeEnum` matching `schema.ioc_tables[ioc_idx]`.
pub(super) unsafe fn encode_keyed_open_type<const TRUSTED: bool>(
    writer: &mut BitWriter<'_>,
    predictor: &mut OpenTypeLenPredictor,
    schema: &UperTableSchema<'_>,
    ioc_idx: u16,
    src: *const u8,
    depth: usize,
) -> Result<(), CodecError> {
    let ioc = if TRUSTED {
        debug_assert!((ioc_idx as usize) < schema.ioc_tables.len());
        // SAFETY: Caller guarantees `ioc_idx < schema.ioc_tables.len()`.
        unsafe { schema.ioc_tables.get_unchecked(ioc_idx as usize) }
    } else {
        schema
            .ioc_tables
            .get(ioc_idx as usize)
            .ok_or(CodecError::InvalidLayout)?
    };
    // SAFETY: `src` points to an initialized `#[repr(C, u16)]` enum with tag at offset 0.
    let tag = unsafe { src.cast::<u16>().read() };

    if tag < ioc.entry_count {
        let vstart = ioc.variants_start as usize;
        let variant = if TRUSTED {
            debug_assert!(vstart + (tag as usize) < schema.fields.len());
            // SAFETY: Caller guarantees `vstart + tag < schema.fields.len()`.
            unsafe { schema.fields.get_unchecked(vstart + (tag as usize)) }
        } else {
            schema
                .fields
                .get(
                    vstart
                        .checked_add(tag as usize)
                        .ok_or(CodecError::InvalidLayout)?,
                )
                .ok_or(CodecError::InvalidLayout)?
        };
        let off = variant.byte_offset as usize;
        let pred_id = ((ioc_idx as u32).wrapping_mul(41) ^ (tag as u32)) & 1023;
        if TRUSTED {
            if variant.storage_kind == FieldStorageKind::NestedStruct.as_u8() {
                // Fast path: monomorphized in-place OpenType + direct `encode_struct_from_trusted`
                // (zero `dyn FnMut` vtable overhead, bypassing the field switch).
                encode_open_type_predicted_in_place(writer, pred_id, predictor, |sub, pred| {
                    // SAFETY: `tag` identifies the active initialized `NestedStruct` variant at `src + off`.
                    unsafe {
                        encode_struct_from_trusted(
                            sub,
                            pred,
                            schema,
                            variant.aux_idx as usize,
                            src.add(off),
                            depth + 1,
                        )
                    }
                })
            } else if variant.storage_kind == FieldStorageKind::Null.as_u8() {
                encode_open_type_empty(writer)
            } else {
                encode_open_type_predicted_in_place(writer, pred_id, predictor, |sub, pred| {
                    // SAFETY: `tag` identifies the active initialized variant at `src + off`.
                    unsafe { encode_field_trusted(sub, pred, schema, variant, src.add(off), depth) }
                })
            }
        } else {
            if variant.kind() == Some(FieldStorageKind::Null) {
                return encode_open_type_empty(writer);
            }
            let enum_size = ioc.enum_size as usize;
            let (vsz, valign) =
                field_inner_size_align(variant, schema, schema.custom_encode_dispatch.is_some())?;
            if off < 2
                || (off & (valign - 1)) != 0
                || off.checked_add(vsz).is_none_or(|e| e > enum_size)
            {
                return Err(CodecError::InvalidLayout);
            }
            encode_open_type_predicted_dyn(writer, pred_id, predictor, &mut |sub, pred| {
                // SAFETY: `tag` identifies the active initialized variant with validated bounds.
                unsafe {
                    encode_field_raw(
                        sub,
                        pred,
                        schema,
                        variant,
                        src.add(off),
                        enum_size - off,
                        depth,
                    )
                }
            })
        }
    } else if tag == ioc.entry_count {
        let payload_base = ioc.enum_align();
        let raw_field_off = payload_base + mem::offset_of!(OpenTypeUnknownPayload<'static>, raw);
        if !TRUSTED {
            let end = raw_field_off
                .checked_add(mem::size_of::<&[u8]>())
                .ok_or(CodecError::InvalidLayout)?;
            if end > ioc.enum_size as usize {
                return Err(CodecError::InvalidLayout);
            }
        }
        // SAFETY: `tag == entry_count` is `Unknown { key, raw }`, with `raw` at `raw_field_off`.
        let raw = unsafe { src.add(raw_field_off).cast::<&[u8]>().read() };
        encode_open_type_raw(writer, raw)
    } else {
        Err(CodecError::InvalidEnumIndex)
    }
}
