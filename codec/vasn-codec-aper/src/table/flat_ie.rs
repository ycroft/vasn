//! Runtime engine for opt-in 3GPP ProtocolIE structural flattening (`--flatten-protocol-ie`).
//!
//! Handles:
//! - Arena-reference field slots (`FieldOptionalKind::OPT_ARENA_REF` / `MANDATORY_ARENA_REF`);
//! - L1-List: `SEQUENCE OF ProtocolIE-SingleContainer` unwrapped to `&'a [Item<'a>]`;
//! - L1-ChoiceExt: `CHOICE` with promoted `choice-Extensions` + `UnknownExt(RawProtocolIe<'a>)`;
//! - L2: flattened `ProtocolIE-Container` structs (sequential declaration-order cursor fast path +
//!   linear / 6-ISA `find_u16_sorted` fallback, `seen_mask` mandatory & duplicate checks, canonical
//!   declaration-order 3GPP TS 36.413/38.413 §9.3.0/§9.4.0 encoding);
//! - L3: release-stable `Option<&'a FooExt<'a>>` / `Option<&'a RawExtContainer<'a>>` extensions;
//! - Top-Level PDU Envelopes (`InitiatingMessage` / `SuccessfulOutcome` / `UnsuccessfulOutcome`).

use core::mem::{self, MaybeUninit};
use core::ptr;
use core::slice;

use vasn_simd::ops::ioc_u16::find_u16_sorted;
use vasn_simd::{
    BitReader, BitSlice, BitWriter, BumpArena, CodecError, MAX_NESTING_DEPTH, OpenTypeLenPredictor,
    OptBitSlice, OptSlice, OptSmallBitString8, OptSmallBitString16, OptSmallBitString32,
    OptSmallBitString64, SmallBitString8, SmallBitString16, SmallBitString32, SmallBitString64,
};

use crate::primitives::{
    UnconstrainedLen, decode_bool, decode_constrained_int, decode_length_constrained,
    decode_open_type_reader, decode_open_type_slice, encode_bool, encode_constrained_int,
    encode_length_constrained, encode_length_unconstrained, encode_open_type_empty,
    encode_open_type_predicted_in_place, encode_open_type_raw, skip_unknown_extensions,
};

use super::fields_fast::*;
use super::fields_ir::*;
use super::micro_ops::decode_aper_container_len;
use super::schema::*;

/// Returns `(size, align)` of the concrete inner Rust type described by `field` (excluding any
/// `AsnOpt` or arena-reference wrapper).
#[inline]
pub(super) fn field_target_size_align(
    schema: &AperTableSchema<'_>,
    field: &FieldLayoutEntry,
) -> Result<(usize, usize), CodecError> {
    let skind = FieldStorageKind::try_from_u8(field.storage_kind).ok_or(CodecError::InvalidLayout)?;
    let sa = match skind {
        FieldStorageKind::Null => (0, 1),
        FieldStorageKind::Bool => (mem::size_of::<bool>(), mem::align_of::<bool>()),
        FieldStorageKind::IntU8
        | FieldStorageKind::IntI8
        | FieldStorageKind::FastRootEnumU8
        | FieldStorageKind::FastFixedBitsU8
        | FieldStorageKind::FastConstrainedU8
        | FieldStorageKind::FastConstrainedI8 => (1, 1),
        FieldStorageKind::IntU16
        | FieldStorageKind::IntI16
        | FieldStorageKind::FastRootEnumU16
        | FieldStorageKind::FastFixedBitsU16
        | FieldStorageKind::FastConstrainedU16
        | FieldStorageKind::FastConstrainedI16 => (2, 2),
        FieldStorageKind::IntU32
        | FieldStorageKind::IntI32
        | FieldStorageKind::FastRootEnumU32
        | FieldStorageKind::FastFixedBitsU32
        | FieldStorageKind::FastConstrainedU32
        | FieldStorageKind::FastConstrainedI32 => (4, 4),
        FieldStorageKind::IntU64
        | FieldStorageKind::IntI64
        | FieldStorageKind::FastFixedBitsU64 => (8, 8),
        FieldStorageKind::IntI128 | FieldStorageKind::FixedBitsU128 => (16, 16),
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
        FieldStorageKind::InlineBytes => (field.aux as usize, 1),
        FieldStorageKind::BitSlice => (
            mem::size_of::<BitSlice<'static>>(),
            mem::align_of::<BitSlice<'static>>(),
        ),
        FieldStorageKind::OctetSlice
        | FieldStorageKind::OpenTypeSlice
        | FieldStorageKind::SeqOfTableStruct => (
            mem::size_of::<&'static [u8]>(),
            mem::align_of::<&'static [u8]>(),
        ),
        FieldStorageKind::StrSlice => (
            mem::size_of::<&'static str>(),
            mem::align_of::<&'static str>(),
        ),
        FieldStorageKind::NestedSeq => {
            let sl = schema
                .structs
                .get(field.aux as usize)
                .ok_or(CodecError::InvalidLayout)?;
            (sl.struct_size as usize, sl.struct_align as usize)
        }
        FieldStorageKind::Choice => {
            let cl = schema
                .choices
                .get(field.aux as usize)
                .ok_or(CodecError::InvalidLayout)?;
            (cl.choice_size as usize, cl.choice_align as usize)
        }
        FieldStorageKind::KeyedOpenType => {
            let ioc = schema
                .ioc_tables
                .get(field.aux as usize)
                .ok_or(CodecError::InvalidLayout)?;
            (ioc.enum_size as usize, ioc.enum_align())
        }
        FieldStorageKind::Custom => {
            let meta = schema
                .custom_meta
                .get(field.aux as usize)
                .ok_or(CodecError::InvalidLayout)?;
            (meta.field_size as usize, meta.field_align as usize)
        }
        FieldStorageKind::FlatIeContainer => {
            let c = schema
                .flat_ie
                .containers
                .get(field.aux as usize)
                .ok_or(CodecError::InvalidLayout)?;
            (c.struct_size as usize, c.struct_align as usize)
        }
        FieldStorageKind::OptRawExtContainer => (
            mem::size_of::<RawExtContainer<'static>>(),
            mem::align_of::<RawExtContainer<'static>>(),
        ),
        FieldStorageKind::FlatChoiceWithExt => {
            let c = schema
                .flat_ie
                .choices
                .get(field.aux as usize)
                .ok_or(CodecError::InvalidLayout)?;
            (c.choice_size as usize, c.choice_align as usize)
        }
        FieldStorageKind::FlatPduEnvelope => {
            let p = schema
                .flat_ie
                .pdu_envelopes
                .get(field.aux as usize)
                .ok_or(CodecError::InvalidLayout)?;
            (p.enum_size as usize, p.enum_align as usize)
        }
        FieldStorageKind::BitWindowRun => return Err(CodecError::InvalidLayout),
    };
    if sa.1 == 0 || !sa.1.is_power_of_two() {
        return Err(CodecError::InvalidLayout);
    }
    Ok(sa)
}

/// Allocates the inner value for `field` in `arena`, decodes it, and writes `&'a V` (non-null
/// pointer) into `dst_ptr_slot`.
///
/// # Safety
/// `dst_ptr_slot` must be non-null, aligned to `align_of::<*const u8>()`, and writable for
/// `size_of::<*const u8>()` bytes representing either `&'a V` or `Option<&'a V>`.
#[inline(never)]
pub(super) unsafe fn decode_arena_ref_value<'a, const TRUSTED: bool>(
    reader: &mut BitReader<'a>,
    arena: &mut BumpArena<'a>,
    schema: &AperTableSchema<'_>,
    field: &FieldLayoutEntry,
    dst_ptr_slot: *mut u8,
    depth: usize,
) -> Result<(), CodecError> {
    let (sz, align) = field_target_size_align(schema, field)?;
    let inner_dst = arena.alloc_raw(sz, align)?;
    if TRUSTED {
        // SAFETY: `inner_dst` is aligned to `align` and writable for `sz` bytes valid for `'a`.
        unsafe {
            decode_field_trusted(reader, arena, schema, field, inner_dst, sz, 0, depth)?;
        }
    } else {
        let skind =
            FieldStorageKind::try_from_u8(field.storage_kind).ok_or(CodecError::InvalidLayout)?;
        // SAFETY: `inner_dst` spans `sz` writable bytes valid for `'a`.
        unsafe {
            decode_field_value(reader, arena, schema, field, skind, inner_dst, sz, 0, depth)?;
        }
    }
    // SAFETY: `inner_dst` is non-null (even for ZST via `alloc_raw`) and initialized; caller
    // guarantees `dst_ptr_slot` is aligned and writable for `*const u8`.
    unsafe {
        dst_ptr_slot
            .cast::<*const u8>()
            .write(inner_dst.cast_const());
    }
    Ok(())
}

/// Dereferences the non-null `&'a V` pointer stored at `src_ptr_slot` and encodes the inner value.
///
/// # Safety
/// `src_ptr_slot` must be aligned to `align_of::<*const u8>()` and hold a valid non-null pointer
/// to an initialized value matching `field`.
#[inline(never)]
pub(super) unsafe fn encode_arena_ref_value<const TRUSTED: bool>(
    writer: &mut BitWriter<'_>,
    predictor: &mut OpenTypeLenPredictor,
    schema: &AperTableSchema<'_>,
    field: &FieldLayoutEntry,
    src_ptr_slot: *const u8,
    depth: usize,
) -> Result<(), CodecError> {
    // SAFETY: Caller guarantees `src_ptr_slot` is aligned and holds an initialized pointer.
    let inner_src = unsafe { src_ptr_slot.cast::<*const u8>().read() };
    if inner_src.is_null() {
        return Err(CodecError::InvalidLayout);
    }
    let (sz, _) = field_target_size_align(schema, field)?;
    if TRUSTED {
        // SAFETY: `inner_src` points to an initialized value of size `sz` matching `field`.
        unsafe {
            encode_field_trusted(writer, predictor, schema, field, inner_src, sz, 0, depth)
        }
    } else {
        let skind =
            FieldStorageKind::try_from_u8(field.storage_kind).ok_or(CodecError::InvalidLayout)?;
        // SAFETY: `inner_src` points to an initialized value of size `sz` matching `field`.
        unsafe {
            encode_field_value(
                writer, predictor, schema, field, skind, inner_src, sz, 0, depth,
            )
        }
    }
}

/// Writes `None` into an `OptSmallBitString<T>` slot matching `storage_kind`.
///
/// # Safety
/// `slot` must be aligned and writable for the `OptSmallBitString` matching `storage_kind`.
#[cold]
#[inline(never)]
unsafe fn write_opt_small_bits_none(slot: *mut u8, storage_kind: u8) {
    match FieldStorageKind::try_from_u8(storage_kind) {
        Some(FieldStorageKind::FastSmallBitsU8) => {
            // SAFETY: Caller guarantees `slot` is valid for `OptSmallBitString8`.
            unsafe { OptSmallBitString8::write_none_at(slot.cast::<OptSmallBitString8>()) };
        }
        Some(FieldStorageKind::FastSmallBitsU16) => {
            // SAFETY: Caller guarantees `slot` is valid for `OptSmallBitString16`.
            unsafe { OptSmallBitString16::write_none_at(slot.cast::<OptSmallBitString16>()) };
        }
        Some(FieldStorageKind::FastSmallBitsU32) => {
            // SAFETY: Caller guarantees `slot` is valid for `OptSmallBitString32`.
            unsafe { OptSmallBitString32::write_none_at(slot.cast::<OptSmallBitString32>()) };
        }
        Some(FieldStorageKind::FastSmallBitsU64) => {
            // SAFETY: Caller guarantees `slot` is valid for `OptSmallBitString64`.
            unsafe { OptSmallBitString64::write_none_at(slot.cast::<OptSmallBitString64>()) };
        }
        _ => {}
    }
}

/// Writes `None` into an optional field slot inside `dst` (all compact `FieldOptionalKind` variants).
///
/// # Safety
/// `dst + field.offset` must be in bounds, aligned, and writable for `field`'s optional slot.
#[inline(always)]
pub(super) unsafe fn write_optional_none_unchecked(dst: *mut u8, field: &FieldLayoutEntry) {
    let off = field.offset as usize;
    match FieldOptionalKind::repr(field.is_optional) {
        FieldOptionalKind::REPR_ASN_OPT | FieldOptionalKind::REPR_UNIT_FLAG => {
            // SAFETY: Caller guarantees `dst.add(off)` is writable for 1 byte (`AsnOpt`/`OptUnitFlag`).
            unsafe { dst.add(off).write(0u8) };
        }
        FieldOptionalKind::REPR_ARENA_REF => {
            // SAFETY: Caller guarantees `dst.add(off)` is aligned and writable for `Option<&V>`.
            unsafe { dst.add(off).cast::<*const u8>().write(ptr::null()) };
        }
        FieldOptionalKind::REPR_NICHE_SLICE | FieldOptionalKind::REPR_NICHE_BIT_SLICE => {
            const {
                assert!(mem::size_of::<OptSlice<'static, u8>>() == mem::size_of::<[usize; 2]>());
                assert!(mem::align_of::<OptSlice<'static, u8>>() == mem::align_of::<[usize; 2]>());
                assert!(mem::size_of::<OptBitSlice<'static>>() == mem::size_of::<[usize; 2]>());
                assert!(mem::align_of::<OptBitSlice<'static>>() == mem::align_of::<[usize; 2]>());
            }
            // SAFETY: Caller guarantees `dst.add(off)` is aligned and writable for 2-word
            // `OptSlice`/`OptStr`/`OptBitSlice`, whose `None` representation is all-zero.
            unsafe { dst.add(off).cast::<[usize; 2]>().write([0usize; 2]) };
        }
        FieldOptionalKind::REPR_SMALL_BITS => {
            // SAFETY: Caller guarantees `dst.add(off)` matches `OptSmallBitString<T>`.
            unsafe { write_opt_small_bits_none(dst.add(off), field.storage_kind) };
        }
        _ => {}
    }
}

/// Bounds- and alignment-checked `None` writer for any optional field slot inside `dst`.
///
/// # Safety
/// `dst` must span `struct_size` writable bytes.
#[inline]
pub(super) unsafe fn write_optional_none_checked(
    dst: *mut u8,
    struct_size: usize,
    field: &FieldLayoutEntry,
) -> Result<(), CodecError> {
    let off = field.offset as usize;
    let opt = field.is_optional;
    if FieldOptionalKind::is_opt_arena_ref(opt) {
        // SAFETY: `dst` spans `struct_size` writable bytes.
        let p = unsafe {
            checked_mut_ptr(
                dst,
                struct_size,
                off,
                mem::size_of::<*const u8>(),
                mem::align_of::<*const u8>(),
            )?
        };
        // SAFETY: `p` is aligned and writable for `Option<&V>`.
        unsafe { p.cast::<*const u8>().write(ptr::null()) };
    } else if FieldOptionalKind::is_opt_niche_slice(opt) {
        // SAFETY: `dst` spans `struct_size` writable bytes.
        let p = unsafe {
            checked_mut_ptr(
                dst,
                struct_size,
                off,
                mem::size_of::<OptSlice<'static, u8>>(),
                mem::align_of::<OptSlice<'static, u8>>(),
            )?
        };
        // SAFETY: `p` is aligned and writable for `OptSlice`/`OptStr`.
        unsafe { OptSlice::<u8>::write_none_at(p.cast::<OptSlice<'_, u8>>()) };
    } else if FieldOptionalKind::is_opt_niche_bit_slice(opt) {
        // SAFETY: `dst` spans `struct_size` writable bytes.
        let p = unsafe {
            checked_mut_ptr(
                dst,
                struct_size,
                off,
                mem::size_of::<OptBitSlice<'static>>(),
                mem::align_of::<OptBitSlice<'static>>(),
            )?
        };
        // SAFETY: `p` is aligned and writable for `OptBitSlice`.
        unsafe { OptBitSlice::write_none_at(p.cast::<OptBitSlice<'_>>()) };
    } else if FieldOptionalKind::is_opt_small_bits(opt) {
        let skind =
            FieldStorageKind::try_from_u8(field.storage_kind).ok_or(CodecError::InvalidLayout)?;
        let (sz, align) = fast_prim_size_align(skind);
        if sz == 0 {
            return Err(CodecError::InvalidLayout);
        }
        // SAFETY: `dst` spans `struct_size` writable bytes.
        let p = unsafe { checked_mut_ptr(dst, struct_size, off, sz, align)? };
        // SAFETY: `p` is aligned and writable for `OptSmallBitString<T>`.
        unsafe { write_opt_small_bits_none(p, field.storage_kind) };
    } else {
        // SAFETY: `dst` spans `struct_size` writable bytes.
        let p = unsafe { checked_mut_ptr(dst, struct_size, off, 1, 1)? };
        // SAFETY: `p` is within `dst..dst + struct_size`.
        unsafe { p.write(0u8) };
    }
    Ok(())
}

/// Reads presence of an optional field slot inside `src` (all compact `FieldOptionalKind` variants).
///
/// # Safety
/// `src + field.offset` must be in bounds, aligned, and initialized for `field`'s optional slot.
#[inline(always)]
pub(super) unsafe fn read_optional_present_unchecked(src: *const u8, field: &FieldLayoutEntry) -> bool {
    let off = field.offset as usize;
    if FieldOptionalKind::is_ptr_niche(field.is_optional) {
        // SAFETY: `OptArenaRef`/`OptSlice`/`OptStr`/`OptBitSlice` all store `*const _` at offset 0.
        unsafe { !src.add(off).cast::<*const u8>().read().is_null() }
    } else {
        // SAFETY: `AsnOpt`/`OptUnitFlag`/`OptSmallBitString` all store `0u8 = None` byte at offset 0.
        unsafe { *src.add(off) != 0 }
    }
}

/// Bounds- and alignment-checked presence reader for any optional field slot inside `src`.
///
/// # Safety
/// `src` must span `struct_size` readable initialized bytes.
#[inline]
pub(super) unsafe fn read_optional_present_checked(
    src: *const u8,
    struct_size: usize,
    field: &FieldLayoutEntry,
) -> Result<bool, CodecError> {
    let off = field.offset as usize;
    if FieldOptionalKind::is_ptr_niche(field.is_optional) {
        // SAFETY: `src` spans `struct_size` readable bytes.
        let p = unsafe {
            checked_const_ptr(
                src,
                struct_size,
                off,
                mem::size_of::<*const u8>(),
                mem::align_of::<*const u8>(),
            )?
        };
        // SAFETY: `p` points to an initialized `*const _` niche field.
        Ok(unsafe { !p.cast::<*const u8>().read().is_null() })
    } else {
        // SAFETY: `src` spans `struct_size` readable bytes.
        let p = unsafe { checked_const_ptr(src, struct_size, off, 1, 1)? };
        // SAFETY: `p` points to an initialized `u8` presence/length byte.
        Ok(unsafe { *p != 0 })
    }
}

/// Decodes a present optional (or ext-group) field slot into `dst + field.offset`.
///
/// # Safety
/// `dst` must span `struct_size` writable bytes valid for `'a`.
#[inline(always)]
#[allow(clippy::too_many_arguments)]
pub(super) unsafe fn decode_opt_present_slot<'a, const TRUSTED: bool>(
    reader: &mut BitReader<'a>,
    arena: &mut BumpArena<'a>,
    schema: &AperTableSchema<'_>,
    field: &FieldLayoutEntry,
    dst: *mut u8,
    struct_size: usize,
    depth: usize,
) -> Result<(), CodecError> {
    let field_off = field.offset as usize;
    match FieldOptionalKind::repr(field.is_optional) {
        FieldOptionalKind::REPR_ARENA_REF => {
            let ptr_slot = if TRUSTED {
                // SAFETY: Caller guarantees `dst.add(field_off)` is aligned and writable for `Option<&'a V>`.
                unsafe { dst.add(field_off) }
            } else {
                // SAFETY: `dst` spans `struct_size` writable bytes.
                unsafe {
                    checked_mut_ptr(
                        dst,
                        struct_size,
                        field_off,
                        mem::size_of::<*const u8>(),
                        mem::align_of::<*const u8>(),
                    )?
                }
            };
            // SAFETY: `ptr_slot` is aligned and writable for `Option<&'a V>`.
            unsafe {
                decode_arena_ref_value::<TRUSTED>(reader, arena, schema, field, ptr_slot, depth)
            }
        }
        FieldOptionalKind::REPR_UNIT_FLAG => {
            // X.691 §14.2: Single-variant non-extensible ENUMERATED occupies 0 bits on wire.
            let p = if TRUSTED {
                // SAFETY: Caller guarantees `dst.add(field_off)` is writable for 1-byte `OptUnitFlag<T>`.
                unsafe { dst.add(field_off) }
            } else {
                // SAFETY: `dst` spans `struct_size` writable bytes.
                unsafe { checked_mut_ptr(dst, struct_size, field_off, 1, 1)? }
            };
            // SAFETY: `p` is writable for 1 byte.
            unsafe { p.write(1u8) };
            Ok(())
        }
        FieldOptionalKind::REPR_ASN_OPT => {
            if !TRUSTED && field.opt_value_offset == 0 {
                return Err(CodecError::InvalidLayout);
            }
            let val_off = field_off
                .checked_add(field.opt_value_offset as usize)
                .ok_or(CodecError::InvalidLayout)?;
            if TRUSTED {
                // SAFETY: Caller guarantees `val_off` and `field_off` match `AsnOpt<V>` in `dst`.
                unsafe {
                    decode_field_trusted(
                        reader,
                        arena,
                        schema,
                        field,
                        dst,
                        struct_size,
                        val_off,
                        depth,
                    )?;
                    dst.add(field_off).write(1u8);
                }
            } else {
                let skind = FieldStorageKind::try_from_u8(field.storage_kind)
                    .ok_or(CodecError::InvalidLayout)?;
                // SAFETY: `dst` spans `struct_size` writable bytes valid for `'a`.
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
                    )?;
                    dst.add(field_off).write(1u8);
                }
            }
            Ok(())
        }
        FieldOptionalKind::REPR_NICHE_SLICE
        | FieldOptionalKind::REPR_NICHE_BIT_SLICE
        | FieldOptionalKind::REPR_SMALL_BITS => {
            // `OptSlice<'a, T>`/`OptStr<'a>` (`#[repr(transparent)]` over `*const [T]`/`*const str`)
            // and `OptBitSlice<'a>` (`#[repr(C)]` identical to `BitSlice<'a>`) share exact layout
            // with their inner present values; `FastSmallBits*` checks `is_opt_small_bits()` inside
            // `decode_fast_small_bits`. Decode directly in place with zero stack temporaries.
            if TRUSTED {
                // SAFETY: Caller guarantees `field_off` is aligned and writable inside `dst`.
                unsafe {
                    decode_field_trusted(
                        reader,
                        arena,
                        schema,
                        field,
                        dst,
                        struct_size,
                        field_off,
                        depth,
                    )
                }
            } else {
                let skind = FieldStorageKind::try_from_u8(field.storage_kind)
                    .ok_or(CodecError::InvalidLayout)?;
                // SAFETY: `dst` spans `struct_size` writable bytes valid for `'a`.
                unsafe {
                    decode_field_value(
                        reader,
                        arena,
                        schema,
                        field,
                        skind,
                        dst,
                        struct_size,
                        field_off,
                        depth,
                    )
                }
            }
        }
        _ => Err(CodecError::InvalidLayout),
    }
}

/// Encodes a present optional (or ext-group) field slot from `src + field.offset`.
///
/// # Safety
/// `src` must point to an initialized struct of size `struct_size` where `field` is present.
#[inline(always)]
#[allow(clippy::too_many_arguments)]
pub(super) unsafe fn encode_opt_present_slot<const TRUSTED: bool>(
    writer: &mut BitWriter<'_>,
    predictor: &mut OpenTypeLenPredictor,
    schema: &AperTableSchema<'_>,
    field: &FieldLayoutEntry,
    src: *const u8,
    struct_size: usize,
    depth: usize,
) -> Result<(), CodecError> {
    let field_off = field.offset as usize;
    match FieldOptionalKind::repr(field.is_optional) {
        FieldOptionalKind::REPR_ARENA_REF => {
            let ptr_slot = if TRUSTED {
                // SAFETY: Caller guarantees `src.add(field_off)` holds a non-null `&V`.
                unsafe { src.add(field_off) }
            } else {
                // SAFETY: `src` spans `struct_size` readable bytes.
                unsafe {
                    checked_const_ptr(
                        src,
                        struct_size,
                        field_off,
                        mem::size_of::<*const u8>(),
                        mem::align_of::<*const u8>(),
                    )?
                }
            };
            // SAFETY: `ptr_slot` holds a non-null `&V`.
            unsafe {
                encode_arena_ref_value::<TRUSTED>(writer, predictor, schema, field, ptr_slot, depth)
            }
        }
        FieldOptionalKind::REPR_UNIT_FLAG => Ok(()),
        repr => {
            if !TRUSTED && repr == FieldOptionalKind::REPR_ASN_OPT && field.opt_value_offset == 0 {
                return Err(CodecError::InvalidLayout);
            }
            // `AsnOpt<V>` places payload at `field_off + opt_value_offset`; compact wrappers
            // (`OptSlice`/`OptStr`/`OptBitSlice`/`OptSmallBitString`) have `opt_value_offset == 0`
            // and share exact layout with their inner present values.
            let val_off = field_off
                .checked_add(field.opt_value_offset as usize)
                .ok_or(CodecError::InvalidLayout)?;
            if TRUSTED {
                // SAFETY: Field is present so payload at `val_off` is initialized.
                unsafe {
                    encode_field_trusted(
                        writer,
                        predictor,
                        schema,
                        field,
                        src,
                        struct_size,
                        val_off,
                        depth,
                    )
                }
            } else {
                let skind = FieldStorageKind::try_from_u8(field.storage_kind)
                    .ok_or(CodecError::InvalidLayout)?;
                // SAFETY: `src` spans `struct_size` initialized bytes.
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
}

// ===========================================================================
// L3 Empty Extension Container (`RawExtContainer<'a>`)
// ===========================================================================

/// Decodes a `ProtocolExtensionContainer` (`SIZE(1..65535)`) into `RawExtContainer<'a>` at `dst`.
///
/// # Safety
/// `dst` must be aligned to `align_of::<RawExtContainer>()` and writable for `size_of::<RawExtContainer>()`.
pub(super) unsafe fn decode_raw_ext_container_into<'a>(
    reader: &mut BitReader<'a>,
    arena: &mut BumpArena<'a>,
    dst: *mut u8,
) -> Result<(), CodecError> {
    let count = decode_length_constrained(reader, 1, 65535)? as usize;
    let total_bytes = count
        .checked_mul(mem::size_of::<RawProtocolIe<'a>>())
        .ok_or(CodecError::ArenaOom)?;
    let raw_ptr = arena
        .alloc_raw(total_bytes, mem::align_of::<RawProtocolIe<'a>>())?
        .cast::<RawProtocolIe<'a>>();

    for i in 0..count {
        let id = decode_constrained_int(reader, 0, 65536)? as u16;
        let criticality = decode_constrained_int(reader, 0, 3)? as u8;
        let value = decode_open_type_slice(reader, arena)?;
        // SAFETY: `i < count` and `raw_ptr` spans `count` aligned writable `RawProtocolIe<'a>` slots.
        unsafe {
            raw_ptr.add(i).write(RawProtocolIe {
                id,
                criticality,
                value,
            });
        }
    }

    // SAFETY: All `count` elements in `raw_ptr..raw_ptr.add(count)` are initialized for `'a`.
    let ies = unsafe { slice::from_raw_parts(raw_ptr.cast_const(), count) };
    // SAFETY: Caller guarantees `dst` is aligned and writable for `RawExtContainer<'a>`.
    unsafe {
        dst.cast::<RawExtContainer<'a>>()
            .write(RawExtContainer { unknown_ies: ies });
    }
    Ok(())
}

/// Encodes a `RawExtContainer<'a>` at `src` as a 3GPP `ProtocolExtensionContainer` (`SIZE(1..65535)`).
///
/// # Safety
/// `src` must be aligned to `align_of::<RawExtContainer>()` and point to an initialized `RawExtContainer`.
pub(super) unsafe fn encode_raw_ext_container_from(
    writer: &mut BitWriter<'_>,
    src: *const u8,
) -> Result<(), CodecError> {
    // SAFETY: Caller guarantees `src` points to an initialized `RawExtContainer`.
    let container = unsafe { src.cast::<RawExtContainer<'_>>().read() };
    encode_raw_ext_container(writer, &container)
}

/// Safe entrypoint: decodes an empty-set 3GPP `ProtocolExtensionContainer` (`SIZE(1..65535)`)
/// into [`RawExtContainer<'a>`].
pub fn decode_raw_ext_container<'a>(
    reader: &mut BitReader<'a>,
    arena: &mut BumpArena<'a>,
) -> Result<RawExtContainer<'a>, CodecError> {
    let mut out = MaybeUninit::<RawExtContainer<'a>>::uninit();
    // SAFETY: `out` is aligned and writable for `RawExtContainer<'a>`, and initialized on `Ok(())`.
    unsafe {
        decode_raw_ext_container_into(reader, arena, out.as_mut_ptr().cast::<u8>())?;
        Ok(out.assume_init())
    }
}

/// Safe entrypoint: encodes a [`RawExtContainer<'_>`] as a 3GPP `ProtocolExtensionContainer` (`SIZE(1..65535)`).
pub fn encode_raw_ext_container(
    writer: &mut BitWriter<'_>,
    container: &RawExtContainer<'_>,
) -> Result<(), CodecError> {
    let count =
        u32::try_from(container.unknown_ies.len()).map_err(|_| CodecError::InvalidConstraint)?;
    encode_length_constrained(writer, count, 1, 65535)?;
    for ie in container.unknown_ies {
        encode_constrained_int(writer, ie.id as i64, 0, 65536)?;
        encode_constrained_int(writer, ie.criticality as i64, 0, 3)?;
        encode_open_type_raw(writer, ie.value)?;
    }
    Ok(())
}

// ===========================================================================
// L2 / L3 Flattened ProtocolIE Container (`FlatIeContainerLayout`)
// ===========================================================================

/// Public checked entrypoint: decodes a flattened `#[repr(C)]` `ProtocolIE-Container` struct `T`.
///
/// # Safety
/// `T` must be a `#[repr(C)]` struct matching `schema.flat_ie.containers[container_idx]` and all
/// transitively referenced descriptors with lifetimes bounded by `'a`.
pub unsafe fn decode_flat_ie_container<'a, T>(
    reader: &mut BitReader<'a>,
    arena: &mut BumpArena<'a>,
    schema: &AperTableSchema<'_>,
    container_idx: u32,
) -> Result<T, CodecError> {
    let layout = schema
        .flat_ie
        .containers
        .get(container_idx as usize)
        .ok_or(CodecError::InvalidLayout)?;
    if mem::size_of::<T>() != layout.struct_size as usize
        || mem::align_of::<T>() != layout.struct_align as usize
    {
        return Err(CodecError::InvalidLayout);
    }
    let mut out = MaybeUninit::<T>::uninit();
    let dst = out.as_mut_ptr().cast::<u8>();
    // SAFETY: `out` has exact size and alignment of `T`, and caller guarantees schema matches `T`.
    unsafe {
        decode_flat_ie_container_into(reader, arena, schema, container_idx, dst, 0)?;
        Ok(out.assume_init())
    }
}

/// Public checked entrypoint: encodes a flattened `#[repr(C)]` `ProtocolIE-Container` struct `T`.
///
/// # Safety
/// `T` must be a `#[repr(C)]` struct matching `schema.flat_ie.containers[container_idx]`.
pub unsafe fn encode_flat_ie_container<T>(
    writer: &mut BitWriter<'_>,
    predictor: &mut OpenTypeLenPredictor,
    schema: &AperTableSchema<'_>,
    container_idx: u32,
    value: &T,
) -> Result<(), CodecError> {
    let layout = schema
        .flat_ie
        .containers
        .get(container_idx as usize)
        .ok_or(CodecError::InvalidLayout)?;
    if mem::size_of::<T>() != layout.struct_size as usize
        || mem::align_of::<T>() != layout.struct_align as usize
    {
        return Err(CodecError::InvalidLayout);
    }
    let src = (value as *const T).cast::<u8>();
    // SAFETY: `value` is initialized and matches `schema.flat_ie.containers[container_idx]`.
    unsafe { encode_flat_ie_container_from(writer, predictor, schema, container_idx, src, 0) }
}

/// Fast trusted entrypoint: decodes a compiler-verified flattened `ProtocolIE-Container` struct `T`.
///
/// # Safety
/// Caller guarantees `schema.flat_ie.containers[container_idx]` and all transitively referenced
/// descriptors are in bounds and match `T`'s exact `#[repr(C)]` layout and `'a` lifetimes.
#[inline]
pub unsafe fn decode_flat_ie_container_trusted<'a, T>(
    reader: &mut BitReader<'a>,
    arena: &mut BumpArena<'a>,
    schema: &AperTableSchema<'_>,
    container_idx: u32,
) -> Result<T, CodecError> {
    debug_assert!((container_idx as usize) < schema.flat_ie.containers.len());
    // SAFETY: Caller guarantees `container_idx` is in bounds.
    let layout = unsafe { schema.flat_ie.containers.get_unchecked(container_idx as usize) };
    debug_assert_eq!(mem::size_of::<T>(), layout.struct_size as usize);
    debug_assert_eq!(mem::align_of::<T>(), layout.struct_align as usize);

    let mut out = MaybeUninit::<T>::uninit();
    let dst = out.as_mut_ptr().cast::<u8>();
    // SAFETY: `out` is aligned and sized for `T`; `decode_flat_ie_container_into_trusted` initializes every field.
    unsafe {
        decode_flat_ie_container_into_trusted(reader, arena, schema, container_idx, dst, 0)?;
        Ok(out.assume_init())
    }
}

/// Fast trusted entrypoint: encodes a compiler-verified flattened `ProtocolIE-Container` struct `T`.
///
/// # Safety
/// Caller guarantees `schema.flat_ie.containers[container_idx]` and all transitively referenced
/// descriptors are in bounds and match `T`'s exact `#[repr(C)]` layout.
#[inline]
pub unsafe fn encode_flat_ie_container_trusted<T>(
    writer: &mut BitWriter<'_>,
    predictor: &mut OpenTypeLenPredictor,
    schema: &AperTableSchema<'_>,
    container_idx: u32,
    value: &T,
) -> Result<(), CodecError> {
    debug_assert!((container_idx as usize) < schema.flat_ie.containers.len());
    // SAFETY: Caller guarantees `container_idx` is in bounds.
    let layout = unsafe { schema.flat_ie.containers.get_unchecked(container_idx as usize) };
    debug_assert_eq!(mem::size_of::<T>(), layout.struct_size as usize);
    debug_assert_eq!(mem::align_of::<T>(), layout.struct_align as usize);

    let src = (value as *const T).cast::<u8>();
    // SAFETY: `value` is initialized and matches `schema.flat_ie.containers[container_idx]`.
    unsafe {
        encode_flat_ie_container_from_trusted(writer, predictor, schema, container_idx, src, 0)
    }
}

/// Checked low-level decoder for a flattened `ProtocolIE-Container` into raw `dst`.
///
/// # Safety
/// `dst` must point to `layout.struct_size` writable bytes aligned to `layout.struct_align` for `'a`.
pub unsafe fn decode_flat_ie_container_into<'a>(
    reader: &mut BitReader<'a>,
    arena: &mut BumpArena<'a>,
    schema: &AperTableSchema<'_>,
    container_idx: u32,
    dst: *mut u8,
    depth: usize,
) -> Result<(), CodecError> {
    // SAFETY: Forwarded with `TRUSTED = false` so all layout slices, offsets, and alignments are checked.
    unsafe { decode_flat_ie_container_core::<false>(reader, arena, schema, container_idx, dst, depth) }
}

/// Trusted low-level decoder for a flattened `ProtocolIE-Container` into raw `dst`.
///
/// # Safety
/// Caller guarantees `dst` and all descriptors for `container_idx` match the target struct for `'a`.
pub unsafe fn decode_flat_ie_container_into_trusted<'a>(
    reader: &mut BitReader<'a>,
    arena: &mut BumpArena<'a>,
    schema: &AperTableSchema<'_>,
    container_idx: u32,
    dst: *mut u8,
    depth: usize,
) -> Result<(), CodecError> {
    // SAFETY: Caller upholds trusted schema and `dst` invariants.
    unsafe { decode_flat_ie_container_core::<true>(reader, arena, schema, container_idx, dst, depth) }
}

/// Checked low-level encoder for a flattened `ProtocolIE-Container` from raw `src`.
///
/// # Safety
/// `src` must point to an initialized struct matching `schema.flat_ie.containers[container_idx]`.
pub unsafe fn encode_flat_ie_container_from(
    writer: &mut BitWriter<'_>,
    predictor: &mut OpenTypeLenPredictor,
    schema: &AperTableSchema<'_>,
    container_idx: u32,
    src: *const u8,
    depth: usize,
) -> Result<(), CodecError> {
    // SAFETY: Forwarded with `TRUSTED = false` so all layout slices, offsets, and alignments are checked.
    unsafe {
        encode_flat_ie_container_core::<false>(writer, predictor, schema, container_idx, src, depth)
    }
}

/// Trusted low-level encoder for a flattened `ProtocolIE-Container` from raw `src`.
///
/// # Safety
/// Caller guarantees `src` and all descriptors for `container_idx` match the initialized struct.
pub unsafe fn encode_flat_ie_container_from_trusted(
    writer: &mut BitWriter<'_>,
    predictor: &mut OpenTypeLenPredictor,
    schema: &AperTableSchema<'_>,
    container_idx: u32,
    src: *const u8,
    depth: usize,
) -> Result<(), CodecError> {
    // SAFETY: Caller upholds trusted schema and `src` invariants.
    unsafe {
        encode_flat_ie_container_core::<true>(writer, predictor, schema, container_idx, src, depth)
    }
}

/// Core decode loop for flattened `ProtocolIE-Container` / non-empty `ProtocolExtensionContainer`.
///
/// # Safety
/// `dst` must span `layout.struct_size` writable bytes aligned to `layout.struct_align` for `'a`.
unsafe fn decode_flat_ie_container_core<'a, const TRUSTED: bool>(
    reader: &mut BitReader<'a>,
    arena: &mut BumpArena<'a>,
    schema: &AperTableSchema<'_>,
    container_idx: u32,
    dst: *mut u8,
    depth: usize,
) -> Result<(), CodecError> {
    if depth >= MAX_NESTING_DEPTH as usize {
        return Err(CodecError::DepthExceeded);
    }
    let layout = if TRUSTED {
        debug_assert!((container_idx as usize) < schema.flat_ie.containers.len());
        // SAFETY: Caller guarantees `container_idx` is in bounds.
        unsafe { schema.flat_ie.containers.get_unchecked(container_idx as usize) }
    } else {
        schema
            .flat_ie
            .containers
            .get(container_idx as usize)
            .ok_or(CodecError::InvalidLayout)?
    };

    let struct_size = layout.struct_size as usize;
    let struct_align = layout.struct_align as usize;
    let entry_count = layout.entry_count as usize;
    if !TRUSTED {
        if struct_align == 0
            || !struct_align.is_power_of_two()
            || ((dst as usize) & (struct_align - 1)) != 0
            || entry_count > 64
        {
            return Err(CodecError::InvalidLayout);
        }
    } else {
        debug_assert!(entry_count <= 64);
    }

    let fstart = layout.fields_start as usize;
    let istart = layout.items_start as usize;
    let (fields, items) = if TRUSTED {
        debug_assert!(fstart + entry_count <= schema.fields.len());
        debug_assert!(istart + entry_count <= schema.flat_ie.ie_items.len());
        // SAFETY: Caller guarantees field and item slices are in bounds.
        unsafe {
            (
                schema.fields.get_unchecked(fstart..fstart + entry_count),
                schema
                    .flat_ie
                    .ie_items
                    .get_unchecked(istart..istart + entry_count),
            )
        }
    } else {
        let fend = fstart
            .checked_add(entry_count)
            .ok_or(CodecError::InvalidLayout)?;
        let iend = istart
            .checked_add(entry_count)
            .ok_or(CodecError::InvalidLayout)?;
        let f = schema
            .fields
            .get(fstart..fend)
            .ok_or(CodecError::InvalidLayout)?;
        let it = schema
            .flat_ie
            .ie_items
            .get(istart..iend)
            .ok_or(CodecError::InvalidLayout)?;
        validate_field_offsets(f, struct_size)?;
        (f, it)
    };

    let has_sorted = (layout.flags & FlatIeContainerFlags::HAS_SORTED_INDEX) != 0;
    let (sorted_keys, sorted_remap): (&[u16], &[u8]) = if has_sorted {
        let kstart = layout.sorted_keys_start as usize;
        let rstart = layout.remap_start as usize;
        if TRUSTED {
            debug_assert!(kstart + entry_count <= schema.ioc_keys_u16.len());
            debug_assert!(rstart + entry_count <= schema.flat_ie.sorted_remap.len());
            // SAFETY: Caller guarantees sorted key and remap slices are in bounds.
            unsafe {
                (
                    schema
                        .ioc_keys_u16
                        .get_unchecked(kstart..kstart + entry_count),
                    schema
                        .flat_ie
                        .sorted_remap
                        .get_unchecked(rstart..rstart + entry_count),
                )
            }
        } else {
            let kend = kstart
                .checked_add(entry_count)
                .ok_or(CodecError::InvalidLayout)?;
            let rend = rstart
                .checked_add(entry_count)
                .ok_or(CodecError::InvalidLayout)?;
            (
                schema
                    .ioc_keys_u16
                    .get(kstart..kend)
                    .ok_or(CodecError::InvalidLayout)?,
                schema
                    .flat_ie
                    .sorted_remap
                    .get(rstart..rend)
                    .ok_or(CodecError::InvalidLayout)?,
            )
        }
    } else {
        (&[], &[])
    };

    let extensible = (layout.flags & FlatIeContainerFlags::EXTENSIBLE) != 0;
    let unknown_off = layout.unknown_offset as usize;
    if !TRUSTED && extensible {
        // SAFETY: Validate `unknown_ies: &'a [RawProtocolIe<'a>]` bounds and alignment.
        let _ = unsafe {
            checked_mut_ptr(
                dst,
                struct_size,
                unknown_off,
                mem::size_of::<&[RawProtocolIe<'_>]>(),
                mem::align_of::<&[RawProtocolIe<'_>]>(),
            )?
        };
    }

    // X.691 §19.1: Outer 1-field wrapper `SEQUENCE { protocolIEs ..., ... }` extension marker bit.
    let has_outer_ext = if (layout.flags & FlatIeContainerFlags::HAS_OUTER_SEQ_EXT) != 0 {
        decode_bool(reader)?
    } else {
        false
    };

    // Container length determinant: `SIZE(0..65535)` or `SIZE(1..65535)` for `ProtocolExtensionContainer`.
    let lb = if (layout.flags & FlatIeContainerFlags::IS_EXT_CONTAINER) != 0 {
        1u32
    } else {
        0u32
    };
    let wire_count = decode_length_constrained(reader, lb, 65535)? as usize;

    // Zero-initialize struct so every `AsnOpt<T>` (`0u8` tag) and `Option<&'a T>` (`null` pointer)
    // starts as `None` in one vectorized `memset`. Mandatory fields are verified via `seen_mask`,
    // and `unknown_ies` (when `EXTENSIBLE`) is ALWAYS overwritten with a valid non-null slice below.
    // SAFETY: `dst` spans `struct_size` uniquely owned writable bytes.
    unsafe {
        ptr::write_bytes(dst, 0, struct_size);
    }

    let mut seen_mask = 0u64;
    let mut cursor = 0usize;
    let mut unk_stack = [MaybeUninit::<RawProtocolIe<'a>>::uninit(); 8];
    let mut unk_spill: *mut RawProtocolIe<'a> = ptr::null_mut();
    let mut unk_cap = 0usize;
    let mut unk_len = 0usize;

    for _ in 0..wire_count {
        let wire_id = decode_constrained_int(reader, 0, 65536)? as u16;
        let wire_crit = decode_constrained_int(reader, 0, 3)? as u8;
        let (mut sub, raw) = decode_open_type_reader(reader, arena)?;

        // Fast path 1: sequential 3GPP declaration-order cursor hit (1 cmp for ordered packets).
        let found_idx: Option<usize> = if cursor < entry_count && items[cursor].id == wire_id {
            let idx = cursor;
            cursor = idx + 1;
            Some(idx)
        } else if cursor + 1 < entry_count && items[cursor + 1].id == wire_id {
            // Fast path 2: skipped 1 optional IE.
            let idx = cursor + 1;
            cursor = idx + 1;
            Some(idx)
        } else if has_sorted {
            find_u16_sorted(sorted_keys, wire_id).map(|pos| {
                let idx = sorted_remap[pos] as usize;
                cursor = idx + 1;
                idx
            })
        } else {
            // Small container (`entry_count <= 8`): scan forward from `cursor`, then wrap `0..cursor`.
            let mut hit = None;
            let mut j = cursor;
            while j < entry_count {
                if items[j].id == wire_id {
                    cursor = j + 1;
                    hit = Some(j);
                    break;
                }
                j += 1;
            }
            if hit.is_none() {
                let mut k = 0usize;
                while k < cursor {
                    if items[k].id == wire_id {
                        cursor = k + 1;
                        hit = Some(k);
                        break;
                    }
                    k += 1;
                }
            }
            hit
        };

        if let Some(idx) = found_idx {
            if !TRUSTED && idx >= entry_count {
                return Err(CodecError::InvalidLayout);
            }
            let bit = 1u64 << idx;
            if (seen_mask & bit) != 0 {
                return Err(CodecError::DuplicateIe);
            }
            seen_mask |= bit;

            // SAFETY: `idx < entry_count == fields.len()`.
            let field = unsafe { fields.get_unchecked(idx) };
            let field_off = field.offset as usize;
            match field.is_optional {
                FieldOptionalKind::MANDATORY => {
                    if TRUSTED {
                        // SAFETY: Caller guarantees `field_off` is aligned and writable for `field`.
                        unsafe {
                            decode_field_trusted(
                                &mut sub,
                                arena,
                                schema,
                                field,
                                dst,
                                struct_size,
                                field_off,
                                depth,
                            )?;
                        }
                    } else {
                        let skind = FieldStorageKind::try_from_u8(field.storage_kind)
                            .ok_or(CodecError::InvalidLayout)?;
                        // SAFETY: `dst` spans `struct_size` writable bytes; checked before write.
                        unsafe {
                            decode_field_value(
                                &mut sub,
                                arena,
                                schema,
                                field,
                                skind,
                                dst,
                                struct_size,
                                field_off,
                                depth,
                            )?;
                        }
                    }
                }
                FieldOptionalKind::MANDATORY_ARENA_REF => {
                    let ptr_slot = if TRUSTED {
                        // SAFETY: Caller guarantees `field_off` is aligned and writable for `*const u8`.
                        unsafe { dst.add(field_off) }
                    } else {
                        // SAFETY: `dst` spans `struct_size` writable bytes.
                        unsafe {
                            checked_mut_ptr(
                                dst,
                                struct_size,
                                field_off,
                                mem::size_of::<*const u8>(),
                                mem::align_of::<*const u8>(),
                            )?
                        }
                    };
                    // SAFETY: `ptr_slot` is aligned and writable for `&'a V` valid for `'a`.
                    unsafe {
                        decode_arena_ref_value::<TRUSTED>(
                            &mut sub, arena, schema, field, ptr_slot, depth,
                        )?;
                    }
                }
                opt if FieldOptionalKind::has_preamble_bit(opt) => {
                    // SAFETY: `dst` spans `struct_size` writable bytes valid for `'a`.
                    unsafe {
                        decode_opt_present_slot::<TRUSTED>(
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
                _ => return Err(CodecError::InvalidLayout),
            }
        } else if extensible {
            let raw_ie = RawProtocolIe {
                id: wire_id,
                criticality: wire_crit,
                value: raw,
            };
            if unk_cap == 0 && unk_len < unk_stack.len() {
                unk_stack[unk_len].write(raw_ie);
                unk_len += 1;
            } else {
                if unk_len >= unk_cap {
                    let new_cap = if unk_cap == 0 {
                        16
                    } else {
                        unk_cap.checked_mul(2).ok_or(CodecError::ArenaOom)?
                    };
                    let new_bytes = new_cap
                        .checked_mul(mem::size_of::<RawProtocolIe<'a>>())
                        .ok_or(CodecError::ArenaOom)?;
                    let new_ptr = arena
                        .alloc_raw(new_bytes, mem::align_of::<RawProtocolIe<'a>>())?
                        .cast::<RawProtocolIe<'a>>();
                    if unk_cap == 0 {
                        // SAFETY: `unk_len == 8`, all `unk_stack[0..unk_len]` are initialized,
                        // and `new_ptr` is disjoint with capacity `new_cap >= 16`.
                        unsafe {
                            ptr::copy_nonoverlapping(
                                unk_stack.as_ptr().cast::<RawProtocolIe<'a>>(),
                                new_ptr,
                                unk_len,
                            );
                        }
                    } else {
                        // SAFETY: `unk_spill[0..unk_len]` are initialized and disjoint from `new_ptr`.
                        unsafe {
                            ptr::copy_nonoverlapping(unk_spill, new_ptr, unk_len);
                        }
                    }
                    unk_spill = new_ptr;
                    unk_cap = new_cap;
                }
                // SAFETY: `unk_len < unk_cap` and `unk_spill` spans `unk_cap` aligned slots.
                unsafe {
                    unk_spill.add(unk_len).write(raw_ie);
                }
                unk_len += 1;
            }
        } else {
            return Err(CodecError::UnknownNonExtensibleKey);
        }
    }

    // Verify all `PRESENCE mandatory` IEs were present (also proves every bare `T` field is initialized!).
    if (seen_mask & layout.mandatory_mask) != layout.mandatory_mask {
        return Err(CodecError::MissingMandatoryIe);
    }

    if extensible {
        let unk_slice: &'a [RawProtocolIe<'a>] = if unk_len == 0 {
            &[]
        } else if unk_cap == 0 {
            // SAFETY: `unk_stack[0..unk_len]` were initialized above (`RawProtocolIe: Copy`).
            let src_slice = unsafe {
                slice::from_raw_parts(unk_stack.as_ptr().cast::<RawProtocolIe<'a>>(), unk_len)
            };
            arena.alloc_slice_copy(src_slice)?
        } else {
            // SAFETY: `unk_spill[0..unk_len]` are initialized in `arena` for lifetime `'a`.
            unsafe { slice::from_raw_parts(unk_spill.cast_const(), unk_len) }
        };
        // SAFETY: `unknown_off` is validated (or caller-guaranteed) aligned and writable for `&'a [RawProtocolIe<'a>]`.
        unsafe {
            dst.add(unknown_off)
                .cast::<&'a [RawProtocolIe<'a>]>()
                .write(unk_slice);
        }
    }

    // If outer wrapper `SEQUENCE` had unknown extension additions after `protocolIEs`, skip them.
    if has_outer_ext {
        skip_unknown_extensions(reader)?;
    }
    Ok(())
}

/// Core encode loop for flattened `ProtocolIE-Container` / non-empty `ProtocolExtensionContainer`.
///
/// Always emits IEs in strict **ASN.1 object-set declaration order** (3GPP TS 36.413 §9.3.0 /
/// TS 36.423 §9.3.0 / TS 38.413 §9.4.0 / TS 38.423 §9.4.0), followed by `unknown_ies`.
///
/// # Safety
/// `src` must point to an initialized struct matching `schema.flat_ie.containers[container_idx]`.
unsafe fn encode_flat_ie_container_core<const TRUSTED: bool>(
    writer: &mut BitWriter<'_>,
    predictor: &mut OpenTypeLenPredictor,
    schema: &AperTableSchema<'_>,
    container_idx: u32,
    src: *const u8,
    depth: usize,
) -> Result<(), CodecError> {
    if depth >= MAX_NESTING_DEPTH as usize {
        return Err(CodecError::DepthExceeded);
    }
    let layout = if TRUSTED {
        debug_assert!((container_idx as usize) < schema.flat_ie.containers.len());
        // SAFETY: Caller guarantees `container_idx` is in bounds.
        unsafe { schema.flat_ie.containers.get_unchecked(container_idx as usize) }
    } else {
        schema
            .flat_ie
            .containers
            .get(container_idx as usize)
            .ok_or(CodecError::InvalidLayout)?
    };

    let struct_size = layout.struct_size as usize;
    let struct_align = layout.struct_align as usize;
    let entry_count = layout.entry_count as usize;
    if !TRUSTED {
        if struct_align == 0
            || !struct_align.is_power_of_two()
            || ((src as usize) & (struct_align - 1)) != 0
            || entry_count > 64
        {
            return Err(CodecError::InvalidLayout);
        }
    } else {
        debug_assert!(entry_count <= 64);
    }

    let fstart = layout.fields_start as usize;
    let istart = layout.items_start as usize;
    let (fields, items) = if TRUSTED {
        debug_assert!(fstart + entry_count <= schema.fields.len());
        debug_assert!(istart + entry_count <= schema.flat_ie.ie_items.len());
        // SAFETY: Caller guarantees field and item slices are in bounds.
        unsafe {
            (
                schema.fields.get_unchecked(fstart..fstart + entry_count),
                schema
                    .flat_ie
                    .ie_items
                    .get_unchecked(istart..istart + entry_count),
            )
        }
    } else {
        let fend = fstart
            .checked_add(entry_count)
            .ok_or(CodecError::InvalidLayout)?;
        let iend = istart
            .checked_add(entry_count)
            .ok_or(CodecError::InvalidLayout)?;
        let f = schema
            .fields
            .get(fstart..fend)
            .ok_or(CodecError::InvalidLayout)?;
        let it = schema
            .flat_ie
            .ie_items
            .get(istart..iend)
            .ok_or(CodecError::InvalidLayout)?;
        validate_field_offsets(f, struct_size)?;
        (f, it)
    };

    let extensible = (layout.flags & FlatIeContainerFlags::EXTENSIBLE) != 0;
    let unknown_ies: &[RawProtocolIe<'_>] = if extensible {
        let uoff = layout.unknown_offset as usize;
        if TRUSTED {
            // SAFETY: Caller guarantees `src.add(uoff)` points to an initialized `&[RawProtocolIe]`.
            unsafe { src.add(uoff).cast::<&[RawProtocolIe<'_>]>().read() }
        } else {
            // SAFETY: `src` spans `struct_size` readable bytes.
            let p = unsafe {
                checked_const_ptr(
                    src,
                    struct_size,
                    uoff,
                    mem::size_of::<&[RawProtocolIe<'_>]>(),
                    mem::align_of::<&[RawProtocolIe<'_>]>(),
                )?
            };
            // SAFETY: `p` is validated for alignment and bounds of `&[RawProtocolIe]`.
            unsafe { p.cast::<&[RawProtocolIe<'_>]>().read() }
        }
    } else {
        &[]
    };

    // Pass 1: Build `present_mask` (all mandatory bits set + present optional bits).
    let all_mask = if entry_count == 64 {
        u64::MAX
    } else {
        (1u64 << entry_count) - 1
    };
    let mut present_mask = layout.mandatory_mask & all_mask;
    let mut opt_bits = all_mask & !present_mask;
    while opt_bits != 0 {
        let idx = opt_bits.trailing_zeros() as usize;
        opt_bits &= opt_bits - 1;
        // SAFETY: `idx < entry_count == fields.len()`.
        let field = unsafe { fields.get_unchecked(idx) };
        let present = if TRUSTED {
            // SAFETY: Caller guarantees `src` is an initialized struct matching `fields`.
            unsafe { read_optional_present_unchecked(src, field) }
        } else {
            // SAFETY: `src` spans `struct_size` readable initialized bytes.
            unsafe { read_optional_present_checked(src, struct_size, field)? }
        };
        if present {
            present_mask |= 1u64 << idx;
        }
    }

    let total_count = (present_mask.count_ones() as usize)
        .checked_add(unknown_ies.len())
        .ok_or(CodecError::InvalidConstraint)?;
    let lb = if (layout.flags & FlatIeContainerFlags::IS_EXT_CONTAINER) != 0 {
        1u32
    } else {
        0u32
    };
    let total_u32 = u32::try_from(total_count).map_err(|_| CodecError::InvalidConstraint)?;
    if total_u32 < lb || total_u32 > 65535 {
        return Err(CodecError::InvalidConstraint);
    }

    // X.691 §19.1: Outer 1-field wrapper `SEQUENCE { protocolIEs ..., ... }` extension marker bit.
    if (layout.flags & FlatIeContainerFlags::HAS_OUTER_SEQ_EXT) != 0 {
        encode_bool(writer, false)?;
    }
    encode_length_constrained(writer, total_u32, lb, 65535)?;

    // Pass 2: Emit present known IEs in strict ascending ASN.1 declaration order via `trailing_zeros()`.
    let mut rem = present_mask;
    while rem != 0 {
        let idx = rem.trailing_zeros() as usize;
        rem &= rem - 1;
        // SAFETY: `idx < entry_count == fields.len()`.
        let field = unsafe { fields.get_unchecked(idx) };
        // SAFETY: `idx < entry_count == items.len()`.
        let meta = unsafe { items.get_unchecked(idx) };

        // X.691 §11.5.7.3 + §11.5.7.1: `ProtocolIE-ID` (range 65536 = align + 16b) followed
        // directly by `Criticality` (range 3 = 2 unaligned bits) fuses into align + 18-bit write.
        if meta.criticality >= 3 {
            return Err(CodecError::InvalidConstraint);
        }
        writer.align_to_octet_zero()?;
        writer.write_bits(((meta.id as u64) << 2) | (meta.criticality as u64), 18)?;

        if field.storage_kind == FieldStorageKind::Null.as_u8() {
            encode_open_type_empty(writer)?;
            continue;
        }

        let pred_id = (container_idx.wrapping_mul(43) ^ (idx as u32)) & 1023;
        let field_off = field.offset as usize;
        encode_open_type_predicted_in_place(writer, pred_id, predictor, |sub, pred| {
            let opt = field.is_optional;
            if FieldOptionalKind::is_arena_ref(opt) {
                let ptr_slot = if TRUSTED {
                    // SAFETY: `present_mask` bit is set, so `src.add(field_off)` holds a non-null pointer.
                    unsafe { src.add(field_off) }
                } else {
                    // SAFETY: `src` spans `struct_size` readable bytes.
                    unsafe {
                        checked_const_ptr(
                            src,
                            struct_size,
                            field_off,
                            mem::size_of::<*const u8>(),
                            mem::align_of::<*const u8>(),
                        )?
                    }
                };
                // SAFETY: `ptr_slot` holds a valid non-null pointer to an initialized value matching `field`.
                unsafe {
                    encode_arena_ref_value::<TRUSTED>(sub, pred, schema, field, ptr_slot, depth)
                }
            } else {
                if !TRUSTED && FieldOptionalKind::is_asn_opt(opt) && field.opt_value_offset == 0 {
                    return Err(CodecError::InvalidLayout);
                }
                let val_off = field_off + field.opt_value_offset as usize;
                if TRUSTED {
                    // SAFETY: `present_mask` bit is set; mandatory and compact optional fields
                    // have `opt_value_offset == 0`, while `AsnOpt<V>` stores payload at `opt_value_offset`.
                    unsafe {
                        encode_field_trusted(
                            sub,
                            pred,
                            schema,
                            field,
                            src,
                            struct_size,
                            val_off,
                            depth,
                        )
                    }
                } else {
                    let skind = FieldStorageKind::try_from_u8(field.storage_kind)
                        .ok_or(CodecError::InvalidLayout)?;
                    // SAFETY: `src` spans `struct_size` initialized bytes.
                    unsafe {
                        encode_field_value(
                            sub,
                            pred,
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
        })?;
    }

    for raw_ie in unknown_ies {
        if raw_ie.criticality >= 3 {
            return Err(CodecError::InvalidConstraint);
        }
        writer.align_to_octet_zero()?;
        writer.write_bits(((raw_ie.id as u64) << 2) | (raw_ie.criticality as u64), 18)?;
        encode_open_type_raw(writer, raw_ie.value)?;
    }

    Ok(())
}

// ===========================================================================
// L1-ChoiceExt (`FlatChoiceExtLayout`)
// ===========================================================================

/// Public checked entrypoint: decodes a flattened `#[repr(C, u16)]` `CHOICE` with promoted `choice-Extensions`.
///
/// # Safety
/// `T` must be a `#[repr(C, u16)]` enum matching `schema.flat_ie.choices[choice_idx]`.
pub unsafe fn decode_flat_choice_ext<'a, T>(
    reader: &mut BitReader<'a>,
    arena: &mut BumpArena<'a>,
    schema: &AperTableSchema<'_>,
    choice_idx: u32,
) -> Result<T, CodecError> {
    let layout = schema
        .flat_ie
        .choices
        .get(choice_idx as usize)
        .ok_or(CodecError::InvalidLayout)?;
    if mem::size_of::<T>() != layout.choice_size as usize
        || mem::align_of::<T>() != layout.choice_align as usize
    {
        return Err(CodecError::InvalidLayout);
    }
    let mut out = MaybeUninit::<T>::uninit();
    let dst = out.as_mut_ptr().cast::<u8>();
    // SAFETY: `out` has exact size and alignment of `T`, and caller guarantees schema matches `T`.
    unsafe {
        decode_flat_choice_ext_into(reader, arena, schema, choice_idx, dst, 0)?;
        Ok(out.assume_init())
    }
}

/// Public checked entrypoint: encodes a flattened `#[repr(C, u16)]` `CHOICE` with promoted `choice-Extensions`.
///
/// # Safety
/// `T` must be a `#[repr(C, u16)]` enum matching `schema.flat_ie.choices[choice_idx]`.
pub unsafe fn encode_flat_choice_ext<T>(
    writer: &mut BitWriter<'_>,
    predictor: &mut OpenTypeLenPredictor,
    schema: &AperTableSchema<'_>,
    choice_idx: u32,
    value: &T,
) -> Result<(), CodecError> {
    let layout = schema
        .flat_ie
        .choices
        .get(choice_idx as usize)
        .ok_or(CodecError::InvalidLayout)?;
    if mem::size_of::<T>() != layout.choice_size as usize
        || mem::align_of::<T>() != layout.choice_align as usize
    {
        return Err(CodecError::InvalidLayout);
    }
    let src = (value as *const T).cast::<u8>();
    // SAFETY: `value` is initialized and matches `schema.flat_ie.choices[choice_idx]`.
    unsafe { encode_flat_choice_ext_from(writer, predictor, schema, choice_idx, src, 0) }
}

/// Fast trusted entrypoint: decodes a flattened `CHOICE` with promoted `choice-Extensions`.
///
/// # Safety
/// Caller guarantees `schema.flat_ie.choices[choice_idx]` matches `T`'s RFC 2195 `#[repr(C, u16)]` layout.
#[inline]
pub unsafe fn decode_flat_choice_ext_trusted<'a, T>(
    reader: &mut BitReader<'a>,
    arena: &mut BumpArena<'a>,
    schema: &AperTableSchema<'_>,
    choice_idx: u32,
) -> Result<T, CodecError> {
    debug_assert!((choice_idx as usize) < schema.flat_ie.choices.len());
    // SAFETY: Caller guarantees `choice_idx` is in bounds.
    let layout = unsafe { schema.flat_ie.choices.get_unchecked(choice_idx as usize) };
    debug_assert_eq!(mem::size_of::<T>(), layout.choice_size as usize);
    debug_assert_eq!(mem::align_of::<T>(), layout.choice_align as usize);

    let mut out = MaybeUninit::<T>::uninit();
    let dst = out.as_mut_ptr().cast::<u8>();
    // SAFETY: `out` is aligned and sized for `T`; tag + active variant payload are initialized on `Ok(())`.
    unsafe {
        decode_flat_choice_ext_into_trusted(reader, arena, schema, choice_idx, dst, 0)?;
        Ok(out.assume_init())
    }
}

/// Fast trusted entrypoint: encodes a flattened `CHOICE` with promoted `choice-Extensions`.
///
/// # Safety
/// Caller guarantees `schema.flat_ie.choices[choice_idx]` matches `T`'s RFC 2195 `#[repr(C, u16)]` layout.
#[inline]
pub unsafe fn encode_flat_choice_ext_trusted<T>(
    writer: &mut BitWriter<'_>,
    predictor: &mut OpenTypeLenPredictor,
    schema: &AperTableSchema<'_>,
    choice_idx: u32,
    value: &T,
) -> Result<(), CodecError> {
    debug_assert!((choice_idx as usize) < schema.flat_ie.choices.len());
    // SAFETY: Caller guarantees `choice_idx` is in bounds.
    let layout = unsafe { schema.flat_ie.choices.get_unchecked(choice_idx as usize) };
    debug_assert_eq!(mem::size_of::<T>(), layout.choice_size as usize);
    debug_assert_eq!(mem::align_of::<T>(), layout.choice_align as usize);

    let src = (value as *const T).cast::<u8>();
    // SAFETY: `value` is initialized and matches `schema.flat_ie.choices[choice_idx]`.
    unsafe { encode_flat_choice_ext_from_trusted(writer, predictor, schema, choice_idx, src, 0) }
}

/// Checked low-level decoder for a flattened `CHOICE` with promoted `choice-Extensions`.
///
/// # Safety
/// `dst` must point to `choice_size` writable bytes aligned to `choice_align` valid for `'a`.
pub unsafe fn decode_flat_choice_ext_into<'a>(
    reader: &mut BitReader<'a>,
    arena: &mut BumpArena<'a>,
    schema: &AperTableSchema<'_>,
    choice_idx: u32,
    dst: *mut u8,
    depth: usize,
) -> Result<(), CodecError> {
    // SAFETY: Checked mode validates all layout bounds and alignments.
    unsafe { decode_flat_choice_ext_core::<false>(reader, arena, schema, choice_idx, dst, depth) }
}

/// Trusted low-level decoder for a flattened `CHOICE` with promoted `choice-Extensions`.
///
/// # Safety
/// Caller guarantees `dst` and descriptors match the target `#[repr(C, u16)]` enum for `'a`.
pub unsafe fn decode_flat_choice_ext_into_trusted<'a>(
    reader: &mut BitReader<'a>,
    arena: &mut BumpArena<'a>,
    schema: &AperTableSchema<'_>,
    choice_idx: u32,
    dst: *mut u8,
    depth: usize,
) -> Result<(), CodecError> {
    // SAFETY: Caller upholds trusted schema and `dst` invariants.
    unsafe { decode_flat_choice_ext_core::<true>(reader, arena, schema, choice_idx, dst, depth) }
}

/// Checked low-level encoder for a flattened `CHOICE` with promoted `choice-Extensions`.
///
/// # Safety
/// `src` must point to an initialized `#[repr(C, u16)]` enum matching `choice_idx`.
pub unsafe fn encode_flat_choice_ext_from(
    writer: &mut BitWriter<'_>,
    predictor: &mut OpenTypeLenPredictor,
    schema: &AperTableSchema<'_>,
    choice_idx: u32,
    src: *const u8,
    depth: usize,
) -> Result<(), CodecError> {
    // SAFETY: Checked mode validates all layout bounds and alignments.
    unsafe {
        encode_flat_choice_ext_core::<false>(writer, predictor, schema, choice_idx, src, depth)
    }
}

/// Trusted low-level encoder for a flattened `CHOICE` with promoted `choice-Extensions`.
///
/// # Safety
/// Caller guarantees `src` and descriptors match the initialized `#[repr(C, u16)]` enum.
pub unsafe fn encode_flat_choice_ext_from_trusted(
    writer: &mut BitWriter<'_>,
    predictor: &mut OpenTypeLenPredictor,
    schema: &AperTableSchema<'_>,
    choice_idx: u32,
    src: *const u8,
    depth: usize,
) -> Result<(), CodecError> {
    // SAFETY: Caller upholds trusted schema and `src` invariants.
    unsafe {
        encode_flat_choice_ext_core::<true>(writer, predictor, schema, choice_idx, src, depth)
    }
}

/// Decodes one enum variant payload (`MANDATORY`, `MANDATORY_ARENA_REF`, or `Null`) into `dst`.
///
/// # Safety
/// `dst` must span `enum_size` writable bytes valid for `'a`.
#[inline]
#[allow(clippy::too_many_arguments)]
pub(super) unsafe fn decode_enum_variant_slot<'a, const TRUSTED: bool>(
    reader: &mut BitReader<'a>,
    arena: &mut BumpArena<'a>,
    schema: &AperTableSchema<'_>,
    variant: &FieldLayoutEntry,
    dst: *mut u8,
    enum_size: usize,
    depth: usize,
) -> Result<(), CodecError> {
    if variant.storage_kind == FieldStorageKind::Null.as_u8() {
        return Ok(());
    }
    let off = variant.offset as usize;
    if variant.is_optional == FieldOptionalKind::MANDATORY_ARENA_REF {
        let ptr_slot = if TRUSTED {
            // SAFETY: Caller guarantees `dst.add(off)` is aligned and writable for `*const u8`.
            unsafe { dst.add(off) }
        } else {
            if off < 2 {
                return Err(CodecError::InvalidLayout);
            }
            // SAFETY: `dst` spans `enum_size` writable bytes.
            unsafe {
                checked_mut_ptr(
                    dst,
                    enum_size,
                    off,
                    mem::size_of::<*const u8>(),
                    mem::align_of::<*const u8>(),
                )?
            }
        };
        // SAFETY: `ptr_slot` is aligned and writable for `&'a V`.
        unsafe { decode_arena_ref_value::<TRUSTED>(reader, arena, schema, variant, ptr_slot, depth) }
    } else if TRUSTED {
        // SAFETY: Caller guarantees `off` is aligned and writable for `variant`.
        unsafe { decode_field_trusted(reader, arena, schema, variant, dst, enum_size, off, depth) }
    } else {
        if off < 2 || off > enum_size {
            return Err(CodecError::InvalidLayout);
        }
        let skind =
            FieldStorageKind::try_from_u8(variant.storage_kind).ok_or(CodecError::InvalidLayout)?;
        // SAFETY: `dst` spans `enum_size` writable bytes; checked before write.
        unsafe {
            decode_field_value(
                reader, arena, schema, variant, skind, dst, enum_size, off, depth,
            )
        }
    }
}

/// Encodes one enum variant payload (`MANDATORY`, `MANDATORY_ARENA_REF`, or `Null`) from `src`.
///
/// # Safety
/// `src` must point to an initialized enum of size `enum_size` whose active variant matches `variant`.
#[inline]
#[allow(clippy::too_many_arguments)]
pub(super) unsafe fn encode_enum_variant_slot<const TRUSTED: bool>(
    writer: &mut BitWriter<'_>,
    predictor: &mut OpenTypeLenPredictor,
    schema: &AperTableSchema<'_>,
    variant: &FieldLayoutEntry,
    src: *const u8,
    enum_size: usize,
    depth: usize,
) -> Result<(), CodecError> {
    if variant.storage_kind == FieldStorageKind::Null.as_u8() {
        return Ok(());
    }
    let off = variant.offset as usize;
    if variant.is_optional == FieldOptionalKind::MANDATORY_ARENA_REF {
        let ptr_slot = if TRUSTED {
            // SAFETY: Caller guarantees `src.add(off)` holds an initialized `&V`.
            unsafe { src.add(off) }
        } else {
            if off < 2 {
                return Err(CodecError::InvalidLayout);
            }
            // SAFETY: `src` spans `enum_size` readable bytes.
            unsafe {
                checked_const_ptr(
                    src,
                    enum_size,
                    off,
                    mem::size_of::<*const u8>(),
                    mem::align_of::<*const u8>(),
                )?
            }
        };
        // SAFETY: `ptr_slot` holds a valid non-null pointer to an initialized value matching `variant`.
        unsafe { encode_arena_ref_value::<TRUSTED>(writer, predictor, schema, variant, ptr_slot, depth) }
    } else if TRUSTED {
        // SAFETY: Active variant payload at `src + off` is initialized.
        unsafe { encode_field_trusted(writer, predictor, schema, variant, src, enum_size, off, depth) }
    } else {
        if off < 2 || off > enum_size {
            return Err(CodecError::InvalidLayout);
        }
        let skind =
            FieldStorageKind::try_from_u8(variant.storage_kind).ok_or(CodecError::InvalidLayout)?;
        // SAFETY: `src` spans `enum_size` initialized bytes.
        unsafe {
            encode_field_value(
                writer, predictor, schema, variant, skind, src, enum_size, off, depth,
            )
        }
    }
}

/// Core decoder for `FlatChoiceExtLayout`.
///
/// # Safety
/// `dst` must point to `choice_size` writable bytes aligned to `choice_align` valid for `'a`.
unsafe fn decode_flat_choice_ext_core<'a, const TRUSTED: bool>(
    reader: &mut BitReader<'a>,
    arena: &mut BumpArena<'a>,
    schema: &AperTableSchema<'_>,
    choice_idx: u32,
    dst: *mut u8,
    depth: usize,
) -> Result<(), CodecError> {
    if depth >= MAX_NESTING_DEPTH as usize {
        return Err(CodecError::DepthExceeded);
    }
    let layout = if TRUSTED {
        debug_assert!((choice_idx as usize) < schema.flat_ie.choices.len());
        // SAFETY: Caller guarantees `choice_idx` is in bounds.
        unsafe { schema.flat_ie.choices.get_unchecked(choice_idx as usize) }
    } else {
        schema
            .flat_ie
            .choices
            .get(choice_idx as usize)
            .ok_or(CodecError::InvalidLayout)?
    };
    let choice_size = layout.choice_size as usize;
    let choice_align = layout.choice_align as usize;
    if !TRUSTED
        && (choice_size < 2
            || choice_align < mem::align_of::<RawProtocolIe<'static>>()
            || !choice_align.is_power_of_two()
            || ((dst as usize) & (choice_align - 1)) != 0
            || layout.wire_root_count == 0
            || layout.ext_alt_idx >= layout.wire_root_count)
    {
        return Err(CodecError::InvalidLayout);
    }

    let regular_count = (layout.wire_root_count - 1) as usize;
    let ext_ie_count = layout.ext_ie_count as usize;
    let total_variants = regular_count + ext_ie_count;
    let vstart = layout.variants_start as usize;
    let istart = layout.ext_items_start as usize;

    let (variants, ext_items) = if TRUSTED {
        debug_assert!(vstart + total_variants <= schema.fields.len());
        debug_assert!(istart + ext_ie_count <= schema.flat_ie.ie_items.len());
        // SAFETY: Caller guarantees variant and item slices are in bounds.
        unsafe {
            (
                schema.fields.get_unchecked(vstart..vstart + total_variants),
                schema
                    .flat_ie
                    .ie_items
                    .get_unchecked(istart..istart + ext_ie_count),
            )
        }
    } else {
        let vend = vstart
            .checked_add(total_variants)
            .ok_or(CodecError::InvalidLayout)?;
        let iend = istart
            .checked_add(ext_ie_count)
            .ok_or(CodecError::InvalidLayout)?;
        (
            schema
                .fields
                .get(vstart..vend)
                .ok_or(CodecError::InvalidLayout)?,
            schema
                .flat_ie
                .ie_items
                .get(istart..iend)
                .ok_or(CodecError::InvalidLayout)?,
        )
    };

    let track_depth = (layout.flags & ChoiceLayoutFlags::IS_RECURSIVE) != 0;
    if track_depth {
        reader.enter_depth()?;
    }

    let res = (|| -> Result<(), CodecError> {
        let wire_root = layout.wire_root_count as u64;
        let wire_idx = if wire_root == 1 {
            0usize
        } else {
            decode_constrained_int(reader, 0, wire_root)? as usize
        };

        let ext_alt = layout.ext_alt_idx as usize;
        if wire_idx != ext_alt {
            let tag_idx = if wire_idx < ext_alt {
                wire_idx
            } else {
                wire_idx - 1
            };
            // SAFETY: `tag_idx < regular_count <= variants.len()`.
            let variant = unsafe { variants.get_unchecked(tag_idx) };
            // SAFETY: `dst` spans `choice_size` writable bytes valid for `'a`.
            unsafe {
                decode_enum_variant_slot::<TRUSTED>(
                    reader,
                    arena,
                    schema,
                    variant,
                    dst,
                    choice_size,
                    depth,
                )?;
                dst.cast::<u16>().write(tag_idx as u16);
            }
        } else {
            let wire_id = decode_constrained_int(reader, 0, 65536)? as u16;
            let wire_crit = decode_constrained_int(reader, 0, 3)? as u8;
            let (mut sub, raw) = decode_open_type_reader(reader, arena)?;

            let mut found = None;
            for (k, item) in ext_items.iter().enumerate() {
                if item.id == wire_id {
                    found = Some(k);
                    break;
                }
            }

            if let Some(k) = found {
                let tag_idx = regular_count + k;
                // SAFETY: `tag_idx < total_variants == variants.len()`.
                let variant = unsafe { variants.get_unchecked(tag_idx) };
                // SAFETY: `dst` spans `choice_size` writable bytes valid for `'a`.
                unsafe {
                    decode_enum_variant_slot::<TRUSTED>(
                        &mut sub,
                        arena,
                        schema,
                        variant,
                        dst,
                        choice_size,
                        depth,
                    )?;
                    dst.cast::<u16>().write(tag_idx as u16);
                }
            } else {
                let unk_tag = u16::try_from(total_variants).map_err(|_| CodecError::InvalidLayout)?;
                let raw_ie = RawProtocolIe {
                    id: wire_id,
                    criticality: wire_crit,
                    value: raw,
                };
                let p_raw = if TRUSTED {
                    // SAFETY: RFC 2195 `#[repr(C, u16)]` places variant payload at `choice_align`.
                    unsafe { dst.add(choice_align) }
                } else {
                    // SAFETY: `dst` spans `choice_size` writable bytes.
                    unsafe {
                        checked_mut_ptr(
                            dst,
                            choice_size,
                            choice_align,
                            mem::size_of::<RawProtocolIe<'a>>(),
                            mem::align_of::<RawProtocolIe<'a>>(),
                        )?
                    }
                };
                // SAFETY: `p_raw` is aligned and writable for `RawProtocolIe<'a>`, and `dst` is aligned for `u16`.
                unsafe {
                    p_raw.cast::<RawProtocolIe<'a>>().write(raw_ie);
                    dst.cast::<u16>().write(unk_tag);
                }
            }
        }
        Ok(())
    })();

    if track_depth {
        reader.exit_depth();
    }
    res
}

/// Core encoder for `FlatChoiceExtLayout`.
///
/// # Safety
/// `src` must point to an initialized `#[repr(C, u16)]` enum matching `choice_idx`.
unsafe fn encode_flat_choice_ext_core<const TRUSTED: bool>(
    writer: &mut BitWriter<'_>,
    predictor: &mut OpenTypeLenPredictor,
    schema: &AperTableSchema<'_>,
    choice_idx: u32,
    src: *const u8,
    depth: usize,
) -> Result<(), CodecError> {
    if depth >= MAX_NESTING_DEPTH as usize {
        return Err(CodecError::DepthExceeded);
    }
    let layout = if TRUSTED {
        debug_assert!((choice_idx as usize) < schema.flat_ie.choices.len());
        // SAFETY: Caller guarantees `choice_idx` is in bounds.
        unsafe { schema.flat_ie.choices.get_unchecked(choice_idx as usize) }
    } else {
        schema
            .flat_ie
            .choices
            .get(choice_idx as usize)
            .ok_or(CodecError::InvalidLayout)?
    };
    let choice_size = layout.choice_size as usize;
    let choice_align = layout.choice_align as usize;
    if !TRUSTED
        && (choice_size < 2
            || choice_align < mem::align_of::<RawProtocolIe<'static>>()
            || !choice_align.is_power_of_two()
            || ((src as usize) & (choice_align - 1)) != 0
            || layout.wire_root_count == 0
            || layout.ext_alt_idx >= layout.wire_root_count)
    {
        return Err(CodecError::InvalidLayout);
    }

    let regular_count = (layout.wire_root_count - 1) as usize;
    let ext_ie_count = layout.ext_ie_count as usize;
    let total_variants = regular_count + ext_ie_count;
    let vstart = layout.variants_start as usize;
    let istart = layout.ext_items_start as usize;

    let (variants, ext_items) = if TRUSTED {
        debug_assert!(vstart + total_variants <= schema.fields.len());
        debug_assert!(istart + ext_ie_count <= schema.flat_ie.ie_items.len());
        // SAFETY: Caller guarantees variant and item slices are in bounds.
        unsafe {
            (
                schema.fields.get_unchecked(vstart..vstart + total_variants),
                schema
                    .flat_ie
                    .ie_items
                    .get_unchecked(istart..istart + ext_ie_count),
            )
        }
    } else {
        let vend = vstart
            .checked_add(total_variants)
            .ok_or(CodecError::InvalidLayout)?;
        let iend = istart
            .checked_add(ext_ie_count)
            .ok_or(CodecError::InvalidLayout)?;
        (
            schema
                .fields
                .get(vstart..vend)
                .ok_or(CodecError::InvalidLayout)?,
            schema
                .flat_ie
                .ie_items
                .get(istart..iend)
                .ok_or(CodecError::InvalidLayout)?,
        )
    };

    // SAFETY: `src` points to an initialized `#[repr(C, u16)]` enum with tag at offset 0.
    let tag = unsafe { src.cast::<u16>().read() } as usize;
    let wire_root = layout.wire_root_count as u64;
    let ext_alt = layout.ext_alt_idx as usize;

    if tag < regular_count {
        let wire_idx = if tag < ext_alt { tag } else { tag + 1 };
        if wire_root > 1 {
            encode_constrained_int(writer, wire_idx as i64, 0, wire_root)?;
        }
        // SAFETY: `tag < regular_count <= variants.len()`.
        let variant = unsafe { variants.get_unchecked(tag) };
        // SAFETY: `tag` identifies the active initialized variant inside `src`.
        unsafe {
            encode_enum_variant_slot::<TRUSTED>(
                writer,
                predictor,
                schema,
                variant,
                src,
                choice_size,
                depth,
            )
        }
    } else if tag < total_variants {
        let k = tag - regular_count;
        if wire_root > 1 {
            encode_constrained_int(writer, ext_alt as i64, 0, wire_root)?;
        }
        // SAFETY: `k < ext_ie_count == ext_items.len()`.
        let meta = unsafe { ext_items.get_unchecked(k) };
        // SAFETY: `tag < total_variants == variants.len()`.
        let variant = unsafe { variants.get_unchecked(tag) };
        encode_constrained_int(writer, meta.id as i64, 0, 65536)?;
        encode_constrained_int(writer, meta.criticality as i64, 0, 3)?;
        if variant.storage_kind == FieldStorageKind::Null.as_u8() {
            return encode_open_type_empty(writer);
        }
        let pred_id = (choice_idx.wrapping_mul(47) ^ (k as u32)) & 1023;
        encode_open_type_predicted_in_place(writer, pred_id, predictor, |sub, pred| {
            // SAFETY: `tag` identifies the active initialized promoted extension variant.
            unsafe {
                encode_enum_variant_slot::<TRUSTED>(
                    sub,
                    pred,
                    schema,
                    variant,
                    src,
                    choice_size,
                    depth,
                )
            }
        })
    } else if tag == total_variants {
        if wire_root > 1 {
            encode_constrained_int(writer, ext_alt as i64, 0, wire_root)?;
        }
        let raw_ie = if TRUSTED {
            // SAFETY: `tag == total_variants` is `UnknownExt(RawProtocolIe)` at `choice_align`.
            unsafe { src.add(choice_align).cast::<RawProtocolIe<'_>>().read() }
        } else {
            // SAFETY: `src` spans `choice_size` readable bytes.
            let p = unsafe {
                checked_const_ptr(
                    src,
                    choice_size,
                    choice_align,
                    mem::size_of::<RawProtocolIe<'_>>(),
                    mem::align_of::<RawProtocolIe<'_>>(),
                )?
            };
            // SAFETY: `p` is validated for alignment and bounds of `RawProtocolIe`.
            unsafe { p.cast::<RawProtocolIe<'_>>().read() }
        };
        encode_constrained_int(writer, raw_ie.id as i64, 0, 65536)?;
        encode_constrained_int(writer, raw_ie.criticality as i64, 0, 3)?;
        encode_open_type_raw(writer, raw_ie.value)
    } else {
        Err(CodecError::InvalidEnumIndex)
    }
}

// ===========================================================================
// Top-Level PDU Envelope (`FlatPduEnvelopeLayout`)
// ===========================================================================

/// Public checked entrypoint: decodes a flattened `#[repr(C, u16)]` 3GPP PDU envelope enum `T`.
///
/// # Safety
/// `T` must be a `#[repr(C, u16)]` enum matching `schema.flat_ie.pdu_envelopes[env_idx]`.
pub unsafe fn decode_flat_pdu_envelope<'a, T>(
    reader: &mut BitReader<'a>,
    arena: &mut BumpArena<'a>,
    schema: &AperTableSchema<'_>,
    env_idx: u32,
) -> Result<T, CodecError> {
    let layout = schema
        .flat_ie
        .pdu_envelopes
        .get(env_idx as usize)
        .ok_or(CodecError::InvalidLayout)?;
    if mem::size_of::<T>() != layout.enum_size as usize
        || mem::align_of::<T>() != layout.enum_align as usize
    {
        return Err(CodecError::InvalidLayout);
    }
    let mut out = MaybeUninit::<T>::uninit();
    let dst = out.as_mut_ptr().cast::<u8>();
    // SAFETY: `out` has exact size and alignment of `T`, and caller guarantees schema matches `T`.
    unsafe {
        decode_flat_pdu_envelope_into(reader, arena, schema, env_idx, dst, 0)?;
        Ok(out.assume_init())
    }
}

/// Public checked entrypoint: encodes a flattened `#[repr(C, u16)]` 3GPP PDU envelope enum `T`.
///
/// # Safety
/// `T` must be a `#[repr(C, u16)]` enum matching `schema.flat_ie.pdu_envelopes[env_idx]`.
pub unsafe fn encode_flat_pdu_envelope<T>(
    writer: &mut BitWriter<'_>,
    predictor: &mut OpenTypeLenPredictor,
    schema: &AperTableSchema<'_>,
    env_idx: u32,
    value: &T,
) -> Result<(), CodecError> {
    let layout = schema
        .flat_ie
        .pdu_envelopes
        .get(env_idx as usize)
        .ok_or(CodecError::InvalidLayout)?;
    if mem::size_of::<T>() != layout.enum_size as usize
        || mem::align_of::<T>() != layout.enum_align as usize
    {
        return Err(CodecError::InvalidLayout);
    }
    let src = (value as *const T).cast::<u8>();
    // SAFETY: `value` is initialized and matches `schema.flat_ie.pdu_envelopes[env_idx]`.
    unsafe { encode_flat_pdu_envelope_from(writer, predictor, schema, env_idx, src, 0) }
}

/// Fast trusted entrypoint: decodes a flattened 3GPP PDU envelope enum `T`.
///
/// # Safety
/// Caller guarantees `schema.flat_ie.pdu_envelopes[env_idx]` matches `T`'s layout and `'a` lifetimes.
#[inline]
pub unsafe fn decode_flat_pdu_envelope_trusted<'a, T>(
    reader: &mut BitReader<'a>,
    arena: &mut BumpArena<'a>,
    schema: &AperTableSchema<'_>,
    env_idx: u32,
) -> Result<T, CodecError> {
    debug_assert!((env_idx as usize) < schema.flat_ie.pdu_envelopes.len());
    // SAFETY: Caller guarantees `env_idx` is in bounds.
    let layout = unsafe { schema.flat_ie.pdu_envelopes.get_unchecked(env_idx as usize) };
    debug_assert_eq!(mem::size_of::<T>(), layout.enum_size as usize);
    debug_assert_eq!(mem::align_of::<T>(), layout.enum_align as usize);

    let mut out = MaybeUninit::<T>::uninit();
    let dst = out.as_mut_ptr().cast::<u8>();
    // SAFETY: `out` is aligned and sized for `T`; tag + active variant payload are initialized on `Ok(())`.
    unsafe {
        decode_flat_pdu_envelope_into_trusted(reader, arena, schema, env_idx, dst, 0)?;
        Ok(out.assume_init())
    }
}

/// Fast trusted entrypoint: encodes a flattened 3GPP PDU envelope enum `T`.
///
/// # Safety
/// Caller guarantees `schema.flat_ie.pdu_envelopes[env_idx]` matches `T`'s layout.
#[inline]
pub unsafe fn encode_flat_pdu_envelope_trusted<T>(
    writer: &mut BitWriter<'_>,
    predictor: &mut OpenTypeLenPredictor,
    schema: &AperTableSchema<'_>,
    env_idx: u32,
    value: &T,
) -> Result<(), CodecError> {
    debug_assert!((env_idx as usize) < schema.flat_ie.pdu_envelopes.len());
    // SAFETY: Caller guarantees `env_idx` is in bounds.
    let layout = unsafe { schema.flat_ie.pdu_envelopes.get_unchecked(env_idx as usize) };
    debug_assert_eq!(mem::size_of::<T>(), layout.enum_size as usize);
    debug_assert_eq!(mem::align_of::<T>(), layout.enum_align as usize);

    let src = (value as *const T).cast::<u8>();
    // SAFETY: `value` is initialized and matches `schema.flat_ie.pdu_envelopes[env_idx]`.
    unsafe { encode_flat_pdu_envelope_from_trusted(writer, predictor, schema, env_idx, src, 0) }
}

/// Checked low-level decoder for `FlatPduEnvelopeLayout` into raw `dst`.
///
/// # Safety
/// `dst` must span `enum_size` writable bytes aligned to `enum_align` valid for `'a`.
pub unsafe fn decode_flat_pdu_envelope_into<'a>(
    reader: &mut BitReader<'a>,
    arena: &mut BumpArena<'a>,
    schema: &AperTableSchema<'_>,
    env_idx: u32,
    dst: *mut u8,
    depth: usize,
) -> Result<(), CodecError> {
    // SAFETY: Checked mode validates all layout bounds and alignments.
    unsafe { decode_flat_pdu_envelope_core::<false>(reader, arena, schema, env_idx, dst, depth) }
}

/// Trusted low-level decoder for `FlatPduEnvelopeLayout` into raw `dst`.
///
/// # Safety
/// Caller guarantees `dst` and descriptors match the target `#[repr(C, u16)]` enum for `'a`.
pub unsafe fn decode_flat_pdu_envelope_into_trusted<'a>(
    reader: &mut BitReader<'a>,
    arena: &mut BumpArena<'a>,
    schema: &AperTableSchema<'_>,
    env_idx: u32,
    dst: *mut u8,
    depth: usize,
) -> Result<(), CodecError> {
    // SAFETY: Caller upholds trusted schema and `dst` invariants.
    unsafe { decode_flat_pdu_envelope_core::<true>(reader, arena, schema, env_idx, dst, depth) }
}

/// Checked low-level encoder for `FlatPduEnvelopeLayout` from raw `src`.
///
/// # Safety
/// `src` must point to an initialized `#[repr(C, u16)]` enum matching `env_idx`.
pub unsafe fn encode_flat_pdu_envelope_from(
    writer: &mut BitWriter<'_>,
    predictor: &mut OpenTypeLenPredictor,
    schema: &AperTableSchema<'_>,
    env_idx: u32,
    src: *const u8,
    depth: usize,
) -> Result<(), CodecError> {
    // SAFETY: Checked mode validates all layout bounds and alignments.
    unsafe {
        encode_flat_pdu_envelope_core::<false>(writer, predictor, schema, env_idx, src, depth)
    }
}

/// Trusted low-level encoder for `FlatPduEnvelopeLayout` from raw `src`.
///
/// # Safety
/// Caller guarantees `src` and descriptors match the initialized `#[repr(C, u16)]` enum.
pub unsafe fn encode_flat_pdu_envelope_from_trusted(
    writer: &mut BitWriter<'_>,
    predictor: &mut OpenTypeLenPredictor,
    schema: &AperTableSchema<'_>,
    env_idx: u32,
    src: *const u8,
    depth: usize,
) -> Result<(), CodecError> {
    // SAFETY: Caller upholds trusted schema and `src` invariants.
    unsafe {
        encode_flat_pdu_envelope_core::<true>(writer, predictor, schema, env_idx, src, depth)
    }
}

/// Core decoder for `FlatPduEnvelopeLayout`.
///
/// # Safety
/// `dst` must span `enum_size` writable bytes aligned to `enum_align` valid for `'a`.
unsafe fn decode_flat_pdu_envelope_core<'a, const TRUSTED: bool>(
    reader: &mut BitReader<'a>,
    arena: &mut BumpArena<'a>,
    schema: &AperTableSchema<'_>,
    env_idx: u32,
    dst: *mut u8,
    depth: usize,
) -> Result<(), CodecError> {
    if depth >= MAX_NESTING_DEPTH as usize {
        return Err(CodecError::DepthExceeded);
    }
    let layout = if TRUSTED {
        debug_assert!((env_idx as usize) < schema.flat_ie.pdu_envelopes.len());
        // SAFETY: Caller guarantees `env_idx` is in bounds.
        unsafe { schema.flat_ie.pdu_envelopes.get_unchecked(env_idx as usize) }
    } else {
        schema
            .flat_ie
            .pdu_envelopes
            .get(env_idx as usize)
            .ok_or(CodecError::InvalidLayout)?
    };
    let enum_size = layout.enum_size as usize;
    let enum_align = layout.enum_align as usize;
    if !TRUSTED
        && (enum_size < 2
            || enum_align < mem::align_of::<RawProtocolIe<'static>>()
            || !enum_align.is_power_of_two()
            || ((dst as usize) & (enum_align - 1)) != 0)
    {
        return Err(CodecError::InvalidLayout);
    }

    let entry_count = layout.entry_count as usize;
    let vstart = layout.variants_start as usize;
    let istart = layout.items_start as usize;
    let (variants, items) = if TRUSTED {
        debug_assert!(vstart + entry_count <= schema.fields.len());
        debug_assert!(istart + entry_count <= schema.flat_ie.ie_items.len());
        // SAFETY: Caller guarantees variant and item slices are in bounds.
        unsafe {
            (
                schema.fields.get_unchecked(vstart..vstart + entry_count),
                schema
                    .flat_ie
                    .ie_items
                    .get_unchecked(istart..istart + entry_count),
            )
        }
    } else {
        let vend = vstart
            .checked_add(entry_count)
            .ok_or(CodecError::InvalidLayout)?;
        let iend = istart
            .checked_add(entry_count)
            .ok_or(CodecError::InvalidLayout)?;
        (
            schema
                .fields
                .get(vstart..vend)
                .ok_or(CodecError::InvalidLayout)?,
            schema
                .flat_ie
                .ie_items
                .get(istart..iend)
                .ok_or(CodecError::InvalidLayout)?,
        )
    };

    let key_range = if (layout.flags & FlatPduEnvelopeFlags::KEY_U16) != 0 {
        65536u64
    } else {
        256u64
    };
    let wire_id = decode_constrained_int(reader, 0, key_range)? as u16;
    let wire_crit = decode_constrained_int(reader, 0, 3)? as u8;
    let (mut sub, raw) = decode_open_type_reader(reader, arena)?;

    let found = if (layout.flags & FlatPduEnvelopeFlags::HAS_SORTED_KEYS) != 0 {
        let kstart = layout.keys_start as usize;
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
        find_u16_sorted(keys, wire_id)
    } else {
        items.iter().position(|it| it.id == wire_id)
    };

    if let Some(idx) = found {
        // SAFETY: `idx < entry_count == variants.len()`.
        let variant = unsafe { variants.get_unchecked(idx) };
        // SAFETY: `dst` spans `enum_size` writable bytes valid for `'a`.
        unsafe {
            decode_enum_variant_slot::<TRUSTED>(
                &mut sub, arena, schema, variant, dst, enum_size, depth,
            )?;
            dst.cast::<u16>().write(idx as u16);
        }
    } else {
        let raw_ie = RawProtocolIe {
            id: wire_id,
            criticality: wire_crit,
            value: raw,
        };
        let p_raw = if TRUSTED {
            // SAFETY: RFC 2195 `#[repr(C, u16)]` places variant payload at `enum_align`.
            unsafe { dst.add(enum_align) }
        } else {
            // SAFETY: `dst` spans `enum_size` writable bytes.
            unsafe {
                checked_mut_ptr(
                    dst,
                    enum_size,
                    enum_align,
                    mem::size_of::<RawProtocolIe<'a>>(),
                    mem::align_of::<RawProtocolIe<'a>>(),
                )?
            }
        };
        // SAFETY: `p_raw` is aligned and writable for `RawProtocolIe<'a>`, and `dst` is aligned for `u16`.
        unsafe {
            p_raw.cast::<RawProtocolIe<'a>>().write(raw_ie);
            dst.cast::<u16>().write(layout.entry_count);
        }
    }
    Ok(())
}

/// Core encoder for `FlatPduEnvelopeLayout`.
///
/// # Safety
/// `src` must point to an initialized `#[repr(C, u16)]` enum matching `env_idx`.
unsafe fn encode_flat_pdu_envelope_core<const TRUSTED: bool>(
    writer: &mut BitWriter<'_>,
    predictor: &mut OpenTypeLenPredictor,
    schema: &AperTableSchema<'_>,
    env_idx: u32,
    src: *const u8,
    depth: usize,
) -> Result<(), CodecError> {
    if depth >= MAX_NESTING_DEPTH as usize {
        return Err(CodecError::DepthExceeded);
    }
    let layout = if TRUSTED {
        debug_assert!((env_idx as usize) < schema.flat_ie.pdu_envelopes.len());
        // SAFETY: Caller guarantees `env_idx` is in bounds.
        unsafe { schema.flat_ie.pdu_envelopes.get_unchecked(env_idx as usize) }
    } else {
        schema
            .flat_ie
            .pdu_envelopes
            .get(env_idx as usize)
            .ok_or(CodecError::InvalidLayout)?
    };
    let enum_size = layout.enum_size as usize;
    let enum_align = layout.enum_align as usize;
    if !TRUSTED
        && (enum_size < 2
            || enum_align < mem::align_of::<RawProtocolIe<'static>>()
            || !enum_align.is_power_of_two()
            || ((src as usize) & (enum_align - 1)) != 0)
    {
        return Err(CodecError::InvalidLayout);
    }

    let entry_count = layout.entry_count as usize;
    let vstart = layout.variants_start as usize;
    let istart = layout.items_start as usize;
    let (variants, items) = if TRUSTED {
        debug_assert!(vstart + entry_count <= schema.fields.len());
        debug_assert!(istart + entry_count <= schema.flat_ie.ie_items.len());
        // SAFETY: Caller guarantees variant and item slices are in bounds.
        unsafe {
            (
                schema.fields.get_unchecked(vstart..vstart + entry_count),
                schema
                    .flat_ie
                    .ie_items
                    .get_unchecked(istart..istart + entry_count),
            )
        }
    } else {
        let vend = vstart
            .checked_add(entry_count)
            .ok_or(CodecError::InvalidLayout)?;
        let iend = istart
            .checked_add(entry_count)
            .ok_or(CodecError::InvalidLayout)?;
        (
            schema
                .fields
                .get(vstart..vend)
                .ok_or(CodecError::InvalidLayout)?,
            schema
                .flat_ie
                .ie_items
                .get(istart..iend)
                .ok_or(CodecError::InvalidLayout)?,
        )
    };

    let key_range = if (layout.flags & FlatPduEnvelopeFlags::KEY_U16) != 0 {
        65536u64
    } else {
        256u64
    };
    // SAFETY: `src` points to an initialized `#[repr(C, u16)]` enum with tag at offset 0.
    let tag = unsafe { src.cast::<u16>().read() } as usize;

    if tag < entry_count {
        // SAFETY: `tag < entry_count == items.len()`.
        let meta = unsafe { items.get_unchecked(tag) };
        // SAFETY: `tag < entry_count == variants.len()`.
        let variant = unsafe { variants.get_unchecked(tag) };
        encode_constrained_int(writer, meta.id as i64, 0, key_range)?;
        encode_constrained_int(writer, meta.criticality as i64, 0, 3)?;
        if variant.storage_kind == FieldStorageKind::Null.as_u8() {
            return encode_open_type_empty(writer);
        }
        let pred_id = (env_idx.wrapping_mul(53) ^ (tag as u32)) & 1023;
        encode_open_type_predicted_in_place(writer, pred_id, predictor, |sub, pred| {
            // SAFETY: `tag` identifies the active initialized envelope variant.
            unsafe {
                encode_enum_variant_slot::<TRUSTED>(
                    sub,
                    pred,
                    schema,
                    variant,
                    src,
                    enum_size,
                    depth,
                )
            }
        })
    } else if tag == entry_count {
        let raw_ie = if TRUSTED {
            // SAFETY: `tag == entry_count` is `Unknown(RawProtocolIe)` at `enum_align`.
            unsafe { src.add(enum_align).cast::<RawProtocolIe<'_>>().read() }
        } else {
            // SAFETY: `src` spans `enum_size` readable bytes.
            let p = unsafe {
                checked_const_ptr(
                    src,
                    enum_size,
                    enum_align,
                    mem::size_of::<RawProtocolIe<'_>>(),
                    mem::align_of::<RawProtocolIe<'_>>(),
                )?
            };
            // SAFETY: `p` is validated for alignment and bounds of `RawProtocolIe`.
            unsafe { p.cast::<RawProtocolIe<'_>>().read() }
        };
        encode_constrained_int(writer, raw_ie.id as i64, 0, key_range)?;
        encode_constrained_int(writer, raw_ie.criticality as i64, 0, 3)?;
        encode_open_type_raw(writer, raw_ie.value)
    } else {
        Err(CodecError::InvalidEnumIndex)
    }
}

// ===========================================================================
// L1-List (`SeqOfTableFlags::SINGLE_IE` -> `FlatSingleIeDesc`)
// ===========================================================================

/// Decodes APER `SEQUENCE OF ProtocolIE-SingleContainer` unwrapped directly to `&'a [Item<'a>]`.
///
/// # Safety
/// `dst` must be aligned and writable for `&'a [Item]` matching `schema.flat_ie.single_ies[desc.elem_struct_idx]`.
pub(super) unsafe fn decode_seq_of_single_ie<'a>(
    reader: &mut BitReader<'a>,
    arena: &mut BumpArena<'a>,
    schema: &AperTableSchema<'_>,
    desc: &SeqOfTableDesc,
    dst: *mut u8,
    depth: usize,
    trusted: bool,
) -> Result<(), CodecError> {
    let single = schema
        .flat_ie
        .single_ies
        .get(desc.elem_struct_idx as usize)
        .ok_or(CodecError::InvalidLayout)?;
    let elem_size = single.elem_size as usize;
    let elem_align = single.elem_align as usize;
    if elem_align == 0 || !elem_align.is_power_of_two() {
        return Err(CodecError::InvalidLayout);
    }
    let field = schema
        .fields
        .get(single.field_idx as usize)
        .ok_or(CodecError::InvalidLayout)?;

    let extensible = (desc.flags & SeqOfTableFlags::EXTENSIBLE) != 0;
    let count = decode_aper_container_len(reader, desc.lb, desc.ub, extensible)?;

    if count == 0 {
        let empty_ptr: *const [()] =
            ptr::slice_from_raw_parts(ptr::without_provenance::<()>(elem_align), 0);
        // SAFETY: `dst` is aligned and writable for `&'a [Item]`; `empty_ptr` carries a non-null,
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

    let key_range = if (single.flags & FlatSingleIeFlags::KEY_U8) != 0 {
        256u64
    } else {
        65536u64
    };
    let track_depth = (desc.flags & SeqOfTableFlags::ELEM_RECURSIVE) != 0;
    if track_depth {
        reader.enter_depth()?;
    }

    let mut res = Ok(());
    for i in 0..count {
        let step = (|| -> Result<(), CodecError> {
            let wire_id = decode_constrained_int(reader, 0, key_range)? as u16;
            let _wire_crit = decode_constrained_int(reader, 0, 3)?;
            if wire_id != single.ie_id {
                return Err(CodecError::UnknownNonExtensibleKey);
            }
            let (mut sub, _) = decode_open_type_reader(reader, arena)?;
            // SAFETY: `i * elem_size < total_bytes` (or `elem_size == 0`); `raw_ptr` is aligned.
            let elem_dst = unsafe { raw_ptr.add(i * elem_size) };
            if field.is_optional == FieldOptionalKind::MANDATORY_ARENA_REF {
                if trusted {
                    // SAFETY: `elem_dst` is aligned and writable for `&'a V`.
                    unsafe {
                        decode_arena_ref_value::<true>(&mut sub, arena, schema, field, elem_dst, depth)
                    }
                } else {
                    // SAFETY: `elem_dst` is aligned and writable for `&'a V`.
                    unsafe {
                        decode_arena_ref_value::<false>(
                            &mut sub, arena, schema, field, elem_dst, depth,
                        )
                    }
                }
            } else if trusted {
                // SAFETY: `elem_dst` spans `elem_size` writable bytes aligned to `elem_align`.
                unsafe {
                    decode_field_trusted(
                        &mut sub, arena, schema, field, elem_dst, elem_size, 0, depth,
                    )
                }
            } else {
                let skind = FieldStorageKind::try_from_u8(field.storage_kind)
                    .ok_or(CodecError::InvalidLayout)?;
                // SAFETY: `elem_dst` spans `elem_size` writable bytes aligned to `elem_align`.
                unsafe {
                    decode_field_value(
                        &mut sub, arena, schema, field, skind, elem_dst, elem_size, 0, depth,
                    )
                }
            }
        })();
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
    // `*const [()]` uses the exact same wide-pointer representation `(data_ptr, len)` as `&'a [Item]`.
    unsafe { dst.cast::<*const [()]>().write(fat_slice) };
    Ok(())
}

/// Encodes APER `SEQUENCE OF ProtocolIE-SingleContainer` from `&[Item]` at `src`.
///
/// # Safety
/// `src` must point to an initialized `&[Item]` matching `schema.flat_ie.single_ies[desc.elem_struct_idx]`.
pub(super) unsafe fn encode_seq_of_single_ie(
    writer: &mut BitWriter<'_>,
    predictor: &mut OpenTypeLenPredictor,
    schema: &AperTableSchema<'_>,
    desc: &SeqOfTableDesc,
    src: *const u8,
    depth: usize,
    trusted: bool,
) -> Result<(), CodecError> {
    let single = schema
        .flat_ie
        .single_ies
        .get(desc.elem_struct_idx as usize)
        .ok_or(CodecError::InvalidLayout)?;
    let elem_size = single.elem_size as usize;
    let field = schema
        .fields
        .get(single.field_idx as usize)
        .ok_or(CodecError::InvalidLayout)?;

    // SAFETY: `src` holds an initialized `&[Item]` slice reference with `(data_ptr, len)` layout.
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

    let key_range = if (single.flags & FlatSingleIeFlags::KEY_U8) != 0 {
        256u64
    } else {
        65536u64
    };
    let pred_id = ((desc.elem_struct_idx as u32).wrapping_mul(59)) & 1023;

    let encode_elem = |w: &mut BitWriter<'_>,
                       p: &mut OpenTypeLenPredictor,
                       elem_src: *const u8|
     -> Result<(), CodecError> {
        encode_constrained_int(w, single.ie_id as i64, 0, key_range)?;
        encode_constrained_int(w, single.criticality as i64, 0, 3)?;
        if field.storage_kind == FieldStorageKind::Null.as_u8() {
            return encode_open_type_empty(w);
        }
        encode_open_type_predicted_in_place(w, pred_id, p, |sub, pred| {
            if field.is_optional == FieldOptionalKind::MANDATORY_ARENA_REF {
                if trusted {
                    // SAFETY: `elem_src` holds an initialized `&V`.
                    unsafe { encode_arena_ref_value::<true>(sub, pred, schema, field, elem_src, depth) }
                } else {
                    // SAFETY: `elem_src` holds an initialized `&V`.
                    unsafe {
                        encode_arena_ref_value::<false>(sub, pred, schema, field, elem_src, depth)
                    }
                }
            } else if trusted {
                // SAFETY: `elem_src` points to an initialized element of size `elem_size`.
                unsafe {
                    encode_field_trusted(sub, pred, schema, field, elem_src, elem_size, 0, depth)
                }
            } else {
                let skind = FieldStorageKind::try_from_u8(field.storage_kind)
                    .ok_or(CodecError::InvalidLayout)?;
                // SAFETY: `elem_src` points to an initialized element of size `elem_size`.
                unsafe {
                    encode_field_value(
                        sub, pred, schema, field, skind, elem_src, elem_size, 0, depth,
                    )
                }
            }
        })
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

/// Trusted field dispatch adapter registered in [`APER_FLAT_IE_OPS`].
///
/// # Safety
/// Caller guarantees `p` matches `field` and `skind` for lifetime `'a`.
unsafe fn dispatch_flat_decode_trusted<'a>(
    reader: &mut BitReader<'a>,
    arena: &mut BumpArena<'a>,
    schema: &AperTableSchema<'_>,
    field: &FieldLayoutEntry,
    skind: FieldStorageKind,
    p: *mut u8,
    depth: usize,
) -> Result<(), CodecError> {
    match skind {
        FieldStorageKind::FlatIeContainer => {
            // SAFETY: Caller guarantees `p` matches `schema.flat_ie.containers[field.aux]`.
            unsafe {
                decode_flat_ie_container_into_trusted(reader, arena, schema, field.aux, p, depth + 1)
            }
        }
        FieldStorageKind::OptRawExtContainer => {
            // SAFETY: Caller guarantees `p` is aligned and writable for `RawExtContainer<'a>`.
            unsafe { decode_raw_ext_container_into(reader, arena, p) }
        }
        FieldStorageKind::FlatChoiceWithExt => {
            // SAFETY: Caller guarantees `p` matches `schema.flat_ie.choices[field.aux]`.
            unsafe {
                decode_flat_choice_ext_into_trusted(reader, arena, schema, field.aux, p, depth + 1)
            }
        }
        FieldStorageKind::FlatPduEnvelope => {
            // SAFETY: Caller guarantees `p` matches `schema.flat_ie.pdu_envelopes[field.aux]`.
            unsafe {
                decode_flat_pdu_envelope_into_trusted(reader, arena, schema, field.aux, p, depth + 1)
            }
        }
        _ => Err(CodecError::InvalidLayout),
    }
}

/// Trusted field encode adapter registered in [`APER_FLAT_IE_OPS`].
///
/// # Safety
/// Caller guarantees `p` points to an initialized value matching `field` and `skind`.
unsafe fn dispatch_flat_encode_trusted(
    writer: &mut BitWriter<'_>,
    predictor: &mut OpenTypeLenPredictor,
    schema: &AperTableSchema<'_>,
    field: &FieldLayoutEntry,
    skind: FieldStorageKind,
    p: *const u8,
    depth: usize,
) -> Result<(), CodecError> {
    match skind {
        FieldStorageKind::FlatIeContainer => {
            // SAFETY: Caller guarantees `p` matches `schema.flat_ie.containers[field.aux]`.
            unsafe {
                encode_flat_ie_container_from_trusted(
                    writer,
                    predictor,
                    schema,
                    field.aux,
                    p,
                    depth + 1,
                )
            }
        }
        FieldStorageKind::OptRawExtContainer => {
            // SAFETY: Caller guarantees `p` points to an initialized `RawExtContainer`.
            unsafe { encode_raw_ext_container_from(writer, p) }
        }
        FieldStorageKind::FlatChoiceWithExt => {
            // SAFETY: Caller guarantees `p` matches `schema.flat_ie.choices[field.aux]`.
            unsafe {
                encode_flat_choice_ext_from_trusted(
                    writer,
                    predictor,
                    schema,
                    field.aux,
                    p,
                    depth + 1,
                )
            }
        }
        FieldStorageKind::FlatPduEnvelope => {
            // SAFETY: Caller guarantees `p` matches `schema.flat_ie.pdu_envelopes[field.aux]`.
            unsafe {
                encode_flat_pdu_envelope_from_trusted(
                    writer,
                    predictor,
                    schema,
                    field.aux,
                    p,
                    depth + 1,
                )
            }
        }
        _ => Err(CodecError::InvalidLayout),
    }
}

/// Checked field decode adapter registered in [`APER_FLAT_IE_OPS`].
///
/// # Safety
/// `dst` must point to `struct_size` writable bytes valid for lifetime `'a`.
#[allow(clippy::too_many_arguments)]
unsafe fn dispatch_flat_decode_checked<'a>(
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
    match skind {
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
            unsafe { decode_flat_ie_container_into(reader, arena, schema, field.aux, p, depth + 1) }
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
            unsafe { decode_raw_ext_container_into(reader, arena, p) }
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
            unsafe { decode_flat_choice_ext_into(reader, arena, schema, field.aux, p, depth + 1) }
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
            unsafe { decode_flat_pdu_envelope_into(reader, arena, schema, field.aux, p, depth + 1) }
        }
        _ => Err(CodecError::InvalidLayout),
    }
}

/// Checked field encode adapter registered in [`APER_FLAT_IE_OPS`].
///
/// # Safety
/// `src` must point to `struct_size` initialized bytes matching `schema`.
#[allow(clippy::too_many_arguments)]
unsafe fn dispatch_flat_encode_checked(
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
    match skind {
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
            unsafe {
                encode_flat_ie_container_from(writer, predictor, schema, field.aux, p, depth + 1)
            }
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
            unsafe { encode_raw_ext_container_from(writer, p) }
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
            unsafe {
                encode_flat_choice_ext_from(writer, predictor, schema, field.aux, p, depth + 1)
            }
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
            unsafe {
                encode_flat_pdu_envelope_from(writer, predictor, schema, field.aux, p, depth + 1)
            }
        }
        _ => Err(CodecError::InvalidLayout),
    }
}

/// Static dispatch table wired into [`AperFlatIeTables::ops`] ONLY when `--flatten-protocol-ie` is active.
pub static APER_FLAT_IE_OPS: FlatIeOps = FlatIeOps {
    decode_field_trusted: dispatch_flat_decode_trusted,
    encode_field_trusted: dispatch_flat_encode_trusted,
    decode_field_checked: dispatch_flat_decode_checked,
    encode_field_checked: dispatch_flat_encode_checked,
    decode_seq_of_single_ie,
    encode_seq_of_single_ie,
};
