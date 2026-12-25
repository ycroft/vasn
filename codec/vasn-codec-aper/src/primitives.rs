//! Bit-exact ITU-T X.691 Aligned PER (APER) primitive decoders and encoders.
//!
//! Pure APER implementation with zero runtime APER/UPER (`is_aligned`) branching,
//! zero external dependencies, and strict `#![no_std]` zero-heap semantics (`AGENTS.md §1, §4, §7`).

use vasn_ir::{AlphabetEntry, IocDispatchKind, IocLookupResult, IocSetId, IocTables, TypeKind};
use vasn_simd::ops::{char_str, ioc_u16, preamble};
use vasn_simd::{
    BitReader, BitSlice, BitWriter, BumpArena, CodecError, OpenTypeLenPredictor, SmallBitStorage,
    SmallBitString,
};

/// Result of decoding or encoding one ITU-T X.691 §11.9.3.5–§11.9.3.8 unconstrained APER
/// length determinant header.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum UnconstrainedLen {
    /// Complete (or final terminating) chunk of `0..=16383` units.
    Complete(usize),
    /// Intermediate fragment of `m * 16384` units (`m` in `1..=4`, i.e. 16K/32K/48K/64K);
    /// another length determinant follows immediately after these units.
    Fragment(usize),
}

/// Decoded or encoded canonical `ENUMERATED` wire index (`X.691 §14`).
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum EnumIndex {
    /// Root enumeration item index (`0..root_count`).
    Root(u32),
    /// Extension addition enumeration item index (`0..`).
    Extension(u32),
}

// ---------------------------------------------------------------------------
// Internal arithmetic helpers
// ---------------------------------------------------------------------------

/// Minimum unsigned octets required to represent `v` (`X.691 §11.3.6`).
#[inline]
const fn min_unsigned_octets_u64(v: u64) -> u32 {
    if v == 0 {
        1
    } else {
        (64 - v.leading_zeros()).div_ceil(8)
    }
}

/// Minimum unsigned octets required to represent `v` (`X.691 §11.3.6`).
#[inline]
const fn min_unsigned_octets_u128(v: u128) -> u32 {
    if v == 0 {
        1
    } else {
        (128 - v.leading_zeros()).div_ceil(8)
    }
}

/// Minimum 2's-complement octets required to represent `v` (`X.691 §11.4.6`).
#[inline]
const fn min_signed_octets_i64(v: i64) -> u32 {
    let bits = if v >= 0 {
        64 - (v as u64).leading_zeros() + 1
    } else {
        64 - (!(v as u64)).leading_zeros() + 1
    };
    bits.div_ceil(8)
}

/// Minimum 2's-complement octets required to represent `v` (`X.691 §11.4.6`).
#[inline]
const fn min_signed_octets_i128(v: i128) -> u32 {
    let bits = if v >= 0 {
        128 - (v as u128).leading_zeros() + 1
    } else {
        128 - (!(v as u128)).leading_zeros() + 1
    };
    bits.div_ceil(8)
}

/// Bit width `ceil(log2(range))` for `range >= 2`.
#[inline]
const fn bit_width_u64(range: u64) -> u32 {
    debug_assert!(range >= 2);
    64 - (range - 1).leading_zeros()
}

// ---------------------------------------------------------------------------
// BOOLEAN (X.691 §12)
// ---------------------------------------------------------------------------

/// Decodes an APER `BOOLEAN` (`X.691 §12`, 1 unaligned bit).
#[inline]
pub fn decode_bool(reader: &mut BitReader<'_>) -> Result<bool, CodecError> {
    reader.read_bit()
}

/// Encodes an APER `BOOLEAN` (`X.691 §12`, 1 unaligned bit).
#[inline]
pub fn encode_bool(writer: &mut BitWriter<'_>, val: bool) -> Result<(), CodecError> {
    writer.write_bit(val)
}

// ---------------------------------------------------------------------------
// Constrained Whole Number (X.691 §11.5.7, §13.2.6 a))
// ---------------------------------------------------------------------------

/// Decodes an APER constrained whole number (`X.691 §11.5.7`, `§13.2.6 a)`) with inclusive lower
/// bound `lb` and value count `range = ub - lb + 1`.
///
/// Implements all 4 APER regimes:
/// - `range == 1`: 0 bits, no alignment (`§11.5.4`).
/// - `2..=255`: unaligned `ceil(log2(range))` bits (`§11.5.7.1`).
/// - `256`: octet-aligned 1 octet (`§11.5.7.2`).
/// - `257..=65536`: octet-aligned 2 octets (`§11.5.7.3`).
/// - `> 65536`: constrained length `[1..=max_octets]` + octet-aligned big-endian octets (`§11.5.7.4`).
#[inline]
pub fn decode_constrained_int(
    reader: &mut BitReader<'_>,
    lb: i64,
    range: u64,
) -> Result<i64, CodecError> {
    if range == 0 {
        return Err(CodecError::InvalidConstraint);
    }
    let offset = if range == 1 {
        0u64
    } else if range <= 255 {
        let bits = bit_width_u64(range);
        let v = reader.read_bits(bits)?;
        if v >= range {
            return Err(CodecError::InvalidConstraint);
        }
        v
    } else if range == 256 {
        reader.read_aligned_u8()? as u64
    } else if range <= 65536 {
        let v = reader.read_aligned_u16_be()? as u64;
        if range < 65536 && v >= range {
            return Err(CodecError::InvalidConstraint);
        }
        v
    } else {
        // X.691 §11.5.7.4 & §13.2.6 a): constrained length [1..=max_octets] (3..=8 -> 2..=3 unaligned bits)
        // followed by octet-aligned minimal big-endian unsigned octets.
        let span = range - 1;
        let max_octets = (64 - span.leading_zeros()).div_ceil(8);
        let len_bits = 32 - (max_octets - 1).leading_zeros();
        let len_off = reader.read_bits(len_bits)? as u32;
        if len_off >= max_octets {
            return Err(CodecError::InvalidConstraint);
        }
        let len = len_off + 1;
        reader.align_to_octet()?;
        let v = reader.read_bits(len * 8)?;
        if v >= range {
            return Err(CodecError::InvalidConstraint);
        }
        v
    };

    let res = (lb as i128) + (offset as i128);
    i64::try_from(res).map_err(|_| CodecError::InvalidConstraint)
}

/// Encodes an APER constrained whole number (`X.691 §11.5.7`, `§13.2.6 a)`) with inclusive lower
/// bound `lb` and value count `range = ub - lb + 1`.
#[inline]
pub fn encode_constrained_int(
    writer: &mut BitWriter<'_>,
    val: i64,
    lb: i64,
    range: u64,
) -> Result<(), CodecError> {
    if range == 0 || val < lb {
        return Err(CodecError::InvalidConstraint);
    }
    let offset = (val as u64).wrapping_sub(lb as u64);
    if offset >= range {
        return Err(CodecError::InvalidConstraint);
    }

    if range == 1 {
        Ok(())
    } else if range <= 255 {
        writer.write_bits(offset, bit_width_u64(range))
    } else if range == 256 {
        writer.write_aligned_u8(offset as u8)
    } else if range <= 65536 {
        writer.write_aligned_u16_be(offset as u16)
    } else {
        let span = range - 1;
        let max_octets = (64 - span.leading_zeros()).div_ceil(8);
        let len_bits = 32 - (max_octets - 1).leading_zeros();
        let len = min_unsigned_octets_u64(offset);
        writer.write_bits((len - 1) as u64, len_bits)?;
        writer.align_to_octet_zero()?;
        writer.write_bits(offset, len * 8)
    }
}

// ---------------------------------------------------------------------------
// Wide Constrained Whole Number (`i128`, handles `0..=u64::MAX` & `i128`)
// ---------------------------------------------------------------------------

/// Decodes a wide APER constrained whole number (`lb <= val <= ub`, `X.691 §11.5.7`, `§13.2.6 a)`).
///
/// Handles full `0..=u64::MAX` and `i128` ranges (up to 16 octets).
pub fn decode_wide_constrained_int(
    reader: &mut BitReader<'_>,
    lb: i128,
    ub: i128,
) -> Result<i128, CodecError> {
    if lb > ub {
        return Err(CodecError::InvalidConstraint);
    }
    let span = ub.abs_diff(lb);
    let offset: u128 = if span == 0 {
        0
    } else if span < 255 {
        let bits = 128 - span.leading_zeros();
        let v = reader.read_bits(bits)? as u128;
        if v > span {
            return Err(CodecError::InvalidConstraint);
        }
        v
    } else if span == 255 {
        reader.align_to_octet()?;
        reader.read_bits(8)? as u128
    } else if span <= 65535 {
        reader.align_to_octet()?;
        let v = reader.read_bits(16)? as u128;
        if v > span {
            return Err(CodecError::InvalidConstraint);
        }
        v
    } else {
        let max_octets = (128 - span.leading_zeros()).div_ceil(8);
        let len_bits = 32 - (max_octets - 1).leading_zeros();
        let len_off = reader.read_bits(len_bits)? as u32;
        if len_off >= max_octets {
            return Err(CodecError::InvalidConstraint);
        }
        let len = len_off + 1;
        reader.align_to_octet()?;
        let v = reader.read_bits_u128(len * 8)?;
        if v > span {
            return Err(CodecError::InvalidConstraint);
        }
        v
    };

    Ok((lb as u128).wrapping_add(offset) as i128)
}

/// Encodes a wide APER constrained whole number (`lb <= val <= ub`, `X.691 §11.5.7`, `§13.2.6 a)`).
pub fn encode_wide_constrained_int(
    writer: &mut BitWriter<'_>,
    val: i128,
    lb: i128,
    ub: i128,
) -> Result<(), CodecError> {
    if lb > ub || val < lb || val > ub {
        return Err(CodecError::InvalidConstraint);
    }
    let span = ub.abs_diff(lb);
    let offset = val.abs_diff(lb);

    if span == 0 {
        Ok(())
    } else if span < 255 {
        let bits = 128 - span.leading_zeros();
        writer.write_bits(offset as u64, bits)
    } else if span == 255 {
        writer.align_to_octet_zero()?;
        writer.write_bits(offset as u64, 8)
    } else if span <= 65535 {
        writer.align_to_octet_zero()?;
        writer.write_bits(offset as u64, 16)
    } else {
        let max_octets = (128 - span.leading_zeros()).div_ceil(8);
        let len_bits = 32 - (max_octets - 1).leading_zeros();
        let len = min_unsigned_octets_u128(offset);
        writer.write_bits((len - 1) as u64, len_bits)?;
        writer.align_to_octet_zero()?;
        writer.write_bits_u128(offset, len * 8)
    }
}

// ---------------------------------------------------------------------------
// Semi-Constrained & Unconstrained Whole Numbers (X.691 §11.7, §11.8)
// ---------------------------------------------------------------------------

/// Decodes an APER semi-constrained whole number (`X.691 §11.7`, aligned length + unsigned octets).
pub fn decode_semi_constrained_int(reader: &mut BitReader<'_>, lb: i64) -> Result<i64, CodecError> {
    let v = decode_semi_constrained_int_i128(reader, lb as i128)?;
    i64::try_from(v).map_err(|_| CodecError::InvalidConstraint)
}

/// Encodes an APER semi-constrained whole number (`X.691 §11.7`, aligned length + unsigned octets).
pub fn encode_semi_constrained_int(
    writer: &mut BitWriter<'_>,
    val: i64,
    lb: i64,
) -> Result<(), CodecError> {
    if val < lb {
        return Err(CodecError::InvalidConstraint);
    }
    let offset = (val as u64).wrapping_sub(lb as u64);
    let len = min_unsigned_octets_u64(offset);
    writer.align_to_octet_zero()?;
    writer.write_bits(len as u64, 8)?;
    writer.write_bits(offset, len * 8)
}

/// Decodes a wide (`i128`) APER semi-constrained whole number (`X.691 §11.7`).
pub fn decode_semi_constrained_int_i128(
    reader: &mut BitReader<'_>,
    lb: i128,
) -> Result<i128, CodecError> {
    let len = decode_length_unconstrained_single(reader)?;
    if len == 0 || len > 16 {
        return Err(CodecError::InvalidConstraint);
    }
    let offset = reader.read_bits_u128((len as u32) * 8)?;
    let max_offset = i128::MAX.abs_diff(lb);
    if offset > max_offset {
        return Err(CodecError::InvalidConstraint);
    }
    Ok((lb as u128).wrapping_add(offset) as i128)
}

/// Encodes a wide (`i128`) APER semi-constrained whole number (`X.691 §11.7`).
pub fn encode_semi_constrained_int_i128(
    writer: &mut BitWriter<'_>,
    val: i128,
    lb: i128,
) -> Result<(), CodecError> {
    if val < lb {
        return Err(CodecError::InvalidConstraint);
    }
    let offset = val.abs_diff(lb);
    let len = min_unsigned_octets_u128(offset);
    writer.align_to_octet_zero()?;
    writer.write_bits(len as u64, 8)?;
    writer.write_bits_u128(offset, len * 8)
}

/// Decodes an APER unconstrained whole number (`X.691 §11.8`, aligned length + minimal 2's-complement).
pub fn decode_unconstrained_int(reader: &mut BitReader<'_>) -> Result<i64, CodecError> {
    let len = decode_length_unconstrained_single(reader)?;
    if len == 0 || len > 8 {
        return Err(CodecError::InvalidConstraint);
    }
    let bytes = reader.read_aligned_bytes(len)?;
    let mut acc: i64 = if (bytes[0] & 0x80) != 0 { -1 } else { 0 };
    for &b in bytes {
        acc = (acc << 8) | (b as i64);
    }
    Ok(acc)
}

/// Encodes an APER unconstrained whole number (`X.691 §11.8`, aligned length + minimal 2's-complement).
pub fn encode_unconstrained_int(writer: &mut BitWriter<'_>, val: i64) -> Result<(), CodecError> {
    let len = min_signed_octets_i64(val) as usize;
    let be = val.to_be_bytes();
    writer.align_to_octet_zero()?;
    writer.write_bits(len as u64, 8)?;
    writer.write_aligned_bytes(&be[8 - len..])
}

/// Decodes a wide (`i128`) APER unconstrained whole number (`X.691 §11.8`).
pub fn decode_unconstrained_int_i128(reader: &mut BitReader<'_>) -> Result<i128, CodecError> {
    let len = decode_length_unconstrained_single(reader)?;
    if len == 0 || len > 16 {
        return Err(CodecError::InvalidConstraint);
    }
    let bytes = reader.read_aligned_bytes(len)?;
    let mut acc: i128 = if (bytes[0] & 0x80) != 0 { -1 } else { 0 };
    for &b in bytes {
        acc = (acc << 8) | (b as i128);
    }
    Ok(acc)
}

/// Encodes a wide (`i128`) APER unconstrained whole number (`X.691 §11.8`).
pub fn encode_unconstrained_int_i128(
    writer: &mut BitWriter<'_>,
    val: i128,
) -> Result<(), CodecError> {
    let len = min_signed_octets_i128(val) as usize;
    let be = val.to_be_bytes();
    writer.align_to_octet_zero()?;
    writer.write_bits(len as u64, 8)?;
    writer.write_aligned_bytes(&be[16 - len..])
}

// ---------------------------------------------------------------------------
// Normally Small Non-Negative Whole Number (X.691 §11.6)
// ---------------------------------------------------------------------------

/// Decodes an APER normally small non-negative whole number (`X.691 §11.6`).
///
/// - `0..=63`: `0` (1b) || 6-bit value (unaligned, 7 bits total, `§11.6.1`).
/// - `>= 64`: `1` (1b, unaligned) || aligned semi-constrained whole number (`lb = 0`, `§11.6.2`).
#[inline]
pub fn decode_normally_small_nonneg_int(reader: &mut BitReader<'_>) -> Result<u64, CodecError> {
    if !reader.read_bit()? {
        reader.read_bits(6)
    } else {
        let len = decode_length_unconstrained_single(reader)?;
        if len == 0 || len > 8 {
            return Err(CodecError::InvalidConstraint);
        }
        reader.read_bits((len as u32) * 8)
    }
}

/// Encodes an APER normally small non-negative whole number (`X.691 §11.6`).
#[inline]
pub fn encode_normally_small_nonneg_int(
    writer: &mut BitWriter<'_>,
    val: u64,
) -> Result<(), CodecError> {
    if val <= 63 {
        writer.write_bits(val, 7)
    } else {
        writer.write_bit(true)?;
        let len = min_unsigned_octets_u64(val);
        writer.align_to_octet_zero()?;
        writer.write_bits(len as u64, 8)?;
        writer.write_bits(val, len * 8)
    }
}

// ---------------------------------------------------------------------------
// Extensible Integer (X.691 §13.1)
// ---------------------------------------------------------------------------

/// Decodes an extensible APER `INTEGER (lb..ub, ...)` (`X.691 §13.1`).
///
/// Extension values (`ext = 1`) are encoded as unconstrained 2's-complement integers (`§11.8`).
#[inline]
pub fn decode_extensible_int(
    reader: &mut BitReader<'_>,
    lb: i64,
    range: u64,
) -> Result<i64, CodecError> {
    if range == 0 {
        return Err(CodecError::InvalidConstraint);
    }
    if reader.read_bit()? {
        decode_unconstrained_int(reader)
    } else {
        decode_constrained_int(reader, lb, range)
    }
}

/// Encodes an extensible APER `INTEGER (lb..ub, ...)` (`X.691 §13.1`, root-takes-precedence `§10.4.3`).
#[inline]
pub fn encode_extensible_int(
    writer: &mut BitWriter<'_>,
    val: i64,
    lb: i64,
    range: u64,
) -> Result<(), CodecError> {
    if range == 0 {
        return Err(CodecError::InvalidConstraint);
    }
    if val >= lb && (val as u64).wrapping_sub(lb as u64) < range {
        writer.write_bit(false)?;
        encode_constrained_int(writer, val, lb, range)
    } else {
        writer.write_bit(true)?;
        encode_unconstrained_int(writer, val)
    }
}

/// Decodes a wide (`i128`) extensible APER `INTEGER (lb..ub, ...)` (`X.691 §13.1`).
pub fn decode_wide_extensible_int(
    reader: &mut BitReader<'_>,
    lb: i128,
    ub: i128,
) -> Result<i128, CodecError> {
    if lb > ub {
        return Err(CodecError::InvalidConstraint);
    }
    if reader.read_bit()? {
        decode_unconstrained_int_i128(reader)
    } else {
        decode_wide_constrained_int(reader, lb, ub)
    }
}

/// Encodes a wide (`i128`) extensible APER `INTEGER (lb..ub, ...)` (`X.691 §13.1`).
pub fn encode_wide_extensible_int(
    writer: &mut BitWriter<'_>,
    val: i128,
    lb: i128,
    ub: i128,
) -> Result<(), CodecError> {
    if lb > ub {
        return Err(CodecError::InvalidConstraint);
    }
    if val >= lb && val <= ub {
        writer.write_bit(false)?;
        encode_wide_constrained_int(writer, val, lb, ub)
    } else {
        writer.write_bit(true)?;
        encode_unconstrained_int_i128(writer, val)
    }
}

// ---------------------------------------------------------------------------
// Length Determinants (X.691 §11.9.3)
// ---------------------------------------------------------------------------

/// Decodes a constrained APER length determinant (`ub < 65536`, `X.691 §11.9.3.3`).
///
/// Does **not** insert post-length alignment so callers can enforce the `§11.9.3.3 Note 2`
/// zero-length non-alignment rule when the decoded length is `0`.
#[inline]
pub fn decode_length_constrained(
    reader: &mut BitReader<'_>,
    lb: u32,
    ub: u32,
) -> Result<u32, CodecError> {
    if lb > ub || ub >= 65536 {
        return Err(CodecError::InvalidConstraint);
    }
    let range = (ub - lb + 1) as u64;
    let val = decode_constrained_int(reader, lb as i64, range)?;
    Ok(val as u32)
}

/// Encodes a constrained APER length determinant (`ub < 65536`, `X.691 §11.9.3.3`).
///
/// Does **not** insert post-length alignment (callers respect `§11.9.3.3 Note 2` when `len == 0`).
#[inline]
pub fn encode_length_constrained(
    writer: &mut BitWriter<'_>,
    len: u32,
    lb: u32,
    ub: u32,
) -> Result<(), CodecError> {
    if lb > ub || ub >= 65536 || len < lb || len > ub {
        return Err(CodecError::InvalidConstraint);
    }
    let range = (ub - lb + 1) as u64;
    encode_constrained_int(writer, len as i64, lb as i64, range)
}

/// Decodes one octet-aligned unconstrained APER length determinant header
/// (`X.691 §11.9.3.5–§11.9.3.8`: `0..=127`, `128..=16383`, or `0xC1..=0xC4` fragmentation).
#[inline]
pub fn decode_length_unconstrained(
    reader: &mut BitReader<'_>,
) -> Result<UnconstrainedLen, CodecError> {
    let first = reader.read_aligned_u8_no_refill()?;
    if (first & 0x80) == 0 {
        Ok(UnconstrainedLen::Complete(first as usize))
    } else if (first & 0xC0) == 0x80 {
        let second = reader.read_aligned_u8_no_refill()?;
        let len = (((first & 0x3F) as usize) << 8) | (second as usize);
        Ok(UnconstrainedLen::Complete(len))
    } else {
        let m = (first & 0x3F) as usize;
        if (1..=4).contains(&m) {
            Ok(UnconstrainedLen::Fragment(m * 16384))
        } else {
            Err(CodecError::InvalidFragmentation)
        }
    }
}

/// Internal helper for non-fragmented unconstrained length headers (integers, etc.).
#[inline]
fn decode_length_unconstrained_single(reader: &mut BitReader<'_>) -> Result<usize, CodecError> {
    match decode_length_unconstrained(reader)? {
        UnconstrainedLen::Complete(n) => Ok(n),
        UnconstrainedLen::Fragment(_) => Err(CodecError::InvalidFragmentation),
    }
}

/// Encodes one octet-aligned unconstrained APER length determinant header
/// (`X.691 §11.9.3.5–§11.9.3.8`).
///
/// When `remaining >= 16384`, emits `0xC1..=0xC4` and returns [`UnconstrainedLen::Fragment`];
/// callers emit that chunk, subtract it from `remaining`, and loop until [`UnconstrainedLen::Complete`]
/// (naturally emitting the `0x00` terminator for exact multiples of `16384` per `§11.9.3.8.3 Note`).
#[inline]
pub fn encode_length_unconstrained(
    writer: &mut BitWriter<'_>,
    remaining: usize,
) -> Result<UnconstrainedLen, CodecError> {
    writer.align_to_octet_zero()?;
    if remaining < 128 {
        writer.write_bits(remaining as u64, 8)?;
        Ok(UnconstrainedLen::Complete(remaining))
    } else if remaining < 16384 {
        writer.write_bits(0x8000 | (remaining as u64), 16)?;
        Ok(UnconstrainedLen::Complete(remaining))
    } else {
        let m = (remaining / 16384).min(4);
        writer.write_bits((0xC0 | m) as u64, 8)?;
        Ok(UnconstrainedLen::Fragment(m * 16384))
    }
}

/// Decodes an APER normally small length (`X.691 §11.9.3.4`, `1..=64` in 7 unaligned bits,
/// or `>= 65` via `1` + aligned unconstrained length determinant).
#[inline]
pub fn decode_normally_small_length(
    reader: &mut BitReader<'_>,
) -> Result<UnconstrainedLen, CodecError> {
    if !reader.read_bit()? {
        let n = (reader.read_bits(6)? as usize) + 1;
        Ok(UnconstrainedLen::Complete(n))
    } else {
        let len = decode_length_unconstrained(reader)?;
        if matches!(len, UnconstrainedLen::Complete(0)) {
            return Err(CodecError::InvalidConstraint);
        }
        Ok(len)
    }
}

/// Encodes an APER normally small length header (`X.691 §11.9.3.4`, `len >= 1`).
#[inline]
pub fn encode_normally_small_length(
    writer: &mut BitWriter<'_>,
    len: usize,
) -> Result<UnconstrainedLen, CodecError> {
    if len == 0 {
        return Err(CodecError::InvalidConstraint);
    }
    if len <= 64 {
        writer.write_bits((len - 1) as u64, 7)?;
        Ok(UnconstrainedLen::Complete(len))
    } else {
        writer.write_bit(true)?;
        encode_length_unconstrained(writer, len)
    }
}

// ---------------------------------------------------------------------------
// ENUMERATED (X.691 §14)
// ---------------------------------------------------------------------------

/// Cold extension-addition decoder for APER `ENUMERATED` (`ext == 1`, `X.691 §14.3`).
#[cold]
#[inline(never)]
fn decode_enumerated_ext_cold(reader: &mut BitReader<'_>) -> Result<EnumIndex, CodecError> {
    let ext = decode_normally_small_nonneg_int(reader)?;
    let ext_u32 = u32::try_from(ext).map_err(|_| CodecError::InvalidEnumIndex)?;
    Ok(EnumIndex::Extension(ext_u32))
}

/// Cold extension-addition encoder for APER `ENUMERATED` (`ext == 1`, `X.691 §14.3`).
#[cold]
#[inline(never)]
fn encode_enumerated_ext_cold(writer: &mut BitWriter<'_>, ext_idx: u32) -> Result<(), CodecError> {
    writer.write_bit(true)?;
    encode_normally_small_nonneg_int(writer, ext_idx as u64)
}

/// Decodes an APER `ENUMERATED` canonical wire index (`X.691 §14`).
#[inline]
pub fn decode_enumerated(
    reader: &mut BitReader<'_>,
    root_count: u32,
    extensible: bool,
) -> Result<EnumIndex, CodecError> {
    if root_count == 0 {
        return Err(CodecError::InvalidConstraint);
    }
    if extensible && reader.read_bit()? {
        return decode_enumerated_ext_cold(reader);
    }
    let idx = decode_constrained_int(reader, 0, root_count as u64)?;
    Ok(EnumIndex::Root(idx as u32))
}

/// Encodes an APER `ENUMERATED` canonical wire index (`X.691 §14`).
#[inline]
pub fn encode_enumerated(
    writer: &mut BitWriter<'_>,
    index: EnumIndex,
    root_count: u32,
    extensible: bool,
) -> Result<(), CodecError> {
    if root_count == 0 {
        return Err(CodecError::InvalidConstraint);
    }
    match index {
        EnumIndex::Root(idx) => {
            if idx >= root_count {
                return Err(CodecError::InvalidEnumIndex);
            }
            if extensible {
                writer.write_bit(false)?;
            }
            encode_constrained_int(writer, idx as i64, 0, root_count as u64)
        }
        EnumIndex::Extension(ext_idx) => {
            if !extensible {
                return Err(CodecError::InvalidEnumIndex);
            }
            encode_enumerated_ext_cold(writer, ext_idx)
        }
    }
}

// ---------------------------------------------------------------------------
// BIT STRING (X.691 §16)
// ---------------------------------------------------------------------------

/// Decodes a fixed-size APER `BIT STRING (SIZE(bit_len))` (`bit_len <= 64`) into an LSB
/// right-aligned `u64` (`X.691 §16.8–§16.10`: `<= 16` unaligned, `> 16` octet-aligned BEFORE bits,
/// NO trailing padding after bits).
#[inline]
pub fn decode_bit_string_fixed_u64(
    reader: &mut BitReader<'_>,
    bit_len: u32,
) -> Result<u64, CodecError> {
    if bit_len > 64 {
        return Err(CodecError::InvalidConstraint);
    }
    if bit_len == 0 {
        return Ok(0);
    }
    if bit_len > 16 {
        reader.align_to_octet()?;
    }
    reader.read_bits(bit_len)
}

/// Encodes an LSB right-aligned `u64` as a fixed-size APER `BIT STRING (SIZE(bit_len))`
/// (`bit_len <= 64`, `X.691 §16.8–§16.10`).
#[inline]
pub fn encode_bit_string_fixed_u64(
    writer: &mut BitWriter<'_>,
    val: u64,
    bit_len: u32,
) -> Result<(), CodecError> {
    if bit_len > 64 {
        return Err(CodecError::InvalidConstraint);
    }
    if bit_len == 0 {
        return Ok(());
    }
    if bit_len > 16 {
        writer.align_to_octet_zero()?;
    }
    writer.write_bits(val, bit_len)
}

/// Decodes a fixed-size APER `BIT STRING (SIZE(bit_len))` (`bit_len <= 128`) into an LSB
/// right-aligned `u128` (`X.691 §16.8–§16.10`).
#[inline]
pub fn decode_bit_string_fixed_u128(
    reader: &mut BitReader<'_>,
    bit_len: u32,
) -> Result<u128, CodecError> {
    if bit_len > 128 {
        return Err(CodecError::InvalidConstraint);
    }
    if bit_len == 0 {
        return Ok(0);
    }
    if bit_len > 16 {
        reader.align_to_octet()?;
    }
    reader.read_bits_u128(bit_len)
}

/// Encodes an LSB right-aligned `u128` as a fixed-size APER `BIT STRING (SIZE(bit_len))`
/// (`bit_len <= 128`, `X.691 §16.8–§16.10`).
#[inline]
pub fn encode_bit_string_fixed_u128(
    writer: &mut BitWriter<'_>,
    val: u128,
    bit_len: u32,
) -> Result<(), CodecError> {
    if bit_len > 128 {
        return Err(CodecError::InvalidConstraint);
    }
    if bit_len == 0 {
        return Ok(());
    }
    if bit_len > 16 {
        writer.align_to_octet_zero()?;
    }
    writer.write_bits_u128(val, bit_len)
}

/// Helper: reads `bit_len` bits starting on an octet boundary.
/// Zero-copy borrows `&'a [u8]` when `bit_len % 8 == 0`; allocates canonical zero-padded tail in
/// `arena` without prior `memset(0)` when `bit_len % 8 != 0`.
fn read_aligned_bit_payload<'a>(
    reader: &mut BitReader<'a>,
    arena: &mut BumpArena<'a>,
    bit_len: usize,
) -> Result<BitSlice<'a>, CodecError> {
    if bit_len == 0 {
        return Ok(BitSlice::empty());
    }
    let bit_len_u32 = u32::try_from(bit_len).map_err(|_| CodecError::CapacityExceeded)?;
    let full_bytes = bit_len >> 3;
    let rem_bits = (bit_len & 7) as u32;
    if rem_bits == 0 {
        let slice = reader.read_aligned_bytes(full_bytes)?;
        Ok(BitSlice::from_bytes(slice, bit_len_u32))
    } else {
        let head = reader.read_aligned_bytes(full_bytes)?;
        let tail = (reader.read_bits(rem_bits)? as u8) << (8 - rem_bits);
        let total = full_bytes + 1;
        let dst = arena.alloc_uninit_bytes(total, 1)?;
        // SAFETY: `head.len() == full_bytes` and `dst.len() == full_bytes + 1`, so copying `head`
        // into `dst[..full_bytes]` and writing `tail` at `dst[full_bytes]` initializes all bytes.
        let init = unsafe {
            core::ptr::copy_nonoverlapping(head.as_ptr(), dst.as_mut_ptr().cast::<u8>(), full_bytes);
            dst[full_bytes].write(tail);
            core::slice::from_raw_parts(dst.as_ptr().cast::<u8>(), total)
        };
        Ok(BitSlice::from_bytes(init, bit_len_u32))
    }
}

/// Helper: writes `bit_len` MSB-first bits from `bytes` (already aligned if `aligned == true`).
fn write_bit_payload(
    writer: &mut BitWriter<'_>,
    bytes: &[u8],
    bit_len: usize,
    aligned: bool,
) -> Result<(), CodecError> {
    if bit_len == 0 {
        return Ok(());
    }
    if bit_len <= 64 {
        return writer.write_short_bits_be(bytes, bit_len as u32);
    }
    let full_bytes = bit_len >> 3;
    let rem_bits = (bit_len & 7) as u32;
    if aligned {
        writer.write_aligned_bytes(&bytes[..full_bytes])?;
    } else {
        writer.write_unaligned_bytes(&bytes[..full_bytes])?;
    }
    if rem_bits > 0 {
        let tail = (bytes[full_bytes] >> (8 - rem_bits)) as u64;
        writer.write_bits(tail, rem_bits)?;
    }
    Ok(())
}

/// Decodes a general APER `BIT STRING` (`X.691 §16.6–§16.11`, constrained, unconstrained,
/// extensible, or fragmented).
///
/// Zero-copy borrows `&'a [u8]` when unfragmented and byte-aligned; reassembles fragmented or
/// partial-octet bit strings into `arena`.
pub fn decode_bit_string_slice<'a>(
    reader: &mut BitReader<'a>,
    arena: &mut BumpArena<'a>,
    lb: u32,
    ub: Option<u32>,
    extensible: bool,
) -> Result<BitSlice<'a>, CodecError> {
    let effective_ub = if extensible && reader.read_bit()? {
        None
    } else {
        ub
    };

    if let Some(u) = effective_ub {
        if lb > u {
            return Err(CodecError::InvalidConstraint);
        }
        if u < 65536 {
            if lb == u {
                // Fixed-size BIT STRING (§16.8–§16.10).
                if u == 0 {
                    return Ok(BitSlice::empty());
                }
                if u <= 16 {
                    // Unaligned (§16.9).
                    if reader.is_octet_aligned() && (u & 7) == 0 {
                        let slice = reader.read_aligned_bytes((u >> 3) as usize)?;
                        return Ok(BitSlice::from_bytes(slice, u));
                    }
                    let val = reader.read_bits(u)?;
                    let byte_len = (u as usize).div_ceil(8);
                    let shifted = (val << (16 - u)) as u16;
                    let be = shifted.to_be_bytes();
                    let dst = arena.alloc_slice_copy(&be[..byte_len])?;
                    return Ok(BitSlice::from_bytes(dst, u));
                }
                // Fixed 17..=65535: octet-aligned before bits (§16.10).
                reader.align_to_octet()?;
                return read_aligned_bit_payload(reader, arena, u as usize);
            }
            // Variable constrained (§16.11, §11.9.3.3 Note 2).
            let len = decode_length_constrained(reader, lb, u)? as usize;
            if len == 0 {
                return Ok(BitSlice::empty());
            }
            reader.align_to_octet()?;
            return read_aligned_bit_payload(reader, arena, len);
        }
    }

    // Unconstrained / ub >= 65536 / extended (§16.6, §16.11, §11.9.3.5–§11.9.3.8).
    match decode_length_unconstrained(reader)? {
        UnconstrainedLen::Complete(n) => read_aligned_bit_payload(reader, arena, n),
        UnconstrainedLen::Fragment(first_bits) => {
            // Pass 1: probe exact total bit length using cheap `BitReader::clone()`.
            let mut probe = reader.clone();
            let mut total_bits = first_bits;
            probe.skip_bits(first_bits)?;
            loop {
                match decode_length_unconstrained(&mut probe)? {
                    UnconstrainedLen::Fragment(chunk_bits) => {
                        total_bits = total_bits
                            .checked_add(chunk_bits)
                            .ok_or(CodecError::CapacityExceeded)?;
                        probe.skip_bits(chunk_bits)?;
                    }
                    UnconstrainedLen::Complete(last_bits) => {
                        total_bits = total_bits
                            .checked_add(last_bits)
                            .ok_or(CodecError::CapacityExceeded)?;
                        probe.skip_bits(last_bits)?;
                        break;
                    }
                }
            }
            let total_bits_u32 =
                u32::try_from(total_bits).map_err(|_| CodecError::CapacityExceeded)?;
            let total_bytes = total_bits.div_ceil(8);
            let dst = arena.alloc_uninit_bytes(total_bytes, 1)?;

            // Pass 2: copy fragments directly into `dst`. Every fragment is an exact multiple of
            // 16384 bits (2048 bytes) and starts octet-aligned.
            let mut byte_off = 0usize;
            let first_bytes = first_bits >> 3;
            let s = reader.read_aligned_bytes(first_bytes)?;
            // SAFETY: `first_bytes <= total_bytes` (validated by pass 1) and `dst` is disjoint.
            unsafe {
                core::ptr::copy_nonoverlapping(s.as_ptr(), dst.as_mut_ptr().cast::<u8>(), first_bytes);
            }
            byte_off += first_bytes;

            loop {
                match decode_length_unconstrained(reader)? {
                    UnconstrainedLen::Fragment(chunk_bits) => {
                        let chunk_bytes = chunk_bits >> 3;
                        let s = reader.read_aligned_bytes(chunk_bytes)?;
                        // SAFETY: `byte_off + chunk_bytes <= total_bytes` (pass 1) and disjoint.
                        unsafe {
                            core::ptr::copy_nonoverlapping(
                                s.as_ptr(),
                                dst.as_mut_ptr().add(byte_off).cast::<u8>(),
                                chunk_bytes,
                            );
                        }
                        byte_off += chunk_bytes;
                    }
                    UnconstrainedLen::Complete(last_bits) => {
                        let full = last_bits >> 3;
                        let rem = (last_bits & 7) as u32;
                        if full > 0 {
                            let s = reader.read_aligned_bytes(full)?;
                            // SAFETY: `byte_off + full <= total_bytes` (pass 1) and disjoint.
                            unsafe {
                                core::ptr::copy_nonoverlapping(
                                    s.as_ptr(),
                                    dst.as_mut_ptr().add(byte_off).cast::<u8>(),
                                    full,
                                );
                            }
                            byte_off += full;
                        }
                        if rem > 0 {
                            let tail = (reader.read_bits(rem)? as u8) << (8 - rem);
                            dst[byte_off].write(tail);
                            byte_off += 1;
                        }
                        break;
                    }
                }
            }
            if byte_off != total_bytes {
                return Err(CodecError::InvalidLayout);
            }
            // SAFETY: `byte_off == total_bytes` proves every byte of `dst` was initialized.
            let init =
                unsafe { core::slice::from_raw_parts(dst.as_ptr().cast::<u8>(), total_bytes) };
            Ok(BitSlice::from_bytes(init, total_bits_u32))
        }
    }
}

/// Encodes a general APER `BIT STRING` (`X.691 §16.6–§16.11`, constrained, unconstrained,
/// extensible, or fragmented).
pub fn encode_bit_string_slice(
    writer: &mut BitWriter<'_>,
    bits: BitSlice<'_>,
    lb: u32,
    ub: Option<u32>,
    extensible: bool,
) -> Result<(), CodecError> {
    let bit_len_u32 = bits.bit_len();
    let bit_len = bit_len_u32 as usize;
    let raw_bytes = bits.as_bytes();
    if bit_len > raw_bytes.len().saturating_mul(8) {
        return Err(CodecError::InvalidConstraint);
    }

    let in_root = match ub {
        Some(u) => {
            if lb > u {
                return Err(CodecError::InvalidConstraint);
            }
            bit_len_u32 >= lb && bit_len_u32 <= u
        }
        None => bit_len_u32 >= lb,
    };

    let effective_ub = if extensible {
        if in_root {
            writer.write_bit(false)?;
            ub
        } else {
            writer.write_bit(true)?;
            None
        }
    } else {
        if !in_root {
            return Err(CodecError::InvalidConstraint);
        }
        ub
    };

    if let Some(u) = effective_ub {
        if u < 65536 {
            if lb == u {
                if u == 0 {
                    return Ok(());
                }
                if u <= 16 {
                    return write_bit_payload(writer, raw_bytes, bit_len, false);
                }
                writer.align_to_octet_zero()?;
                return write_bit_payload(writer, raw_bytes, bit_len, true);
            }
            encode_length_constrained(writer, bit_len_u32, lb, u)?;
            if bit_len == 0 {
                return Ok(());
            }
            writer.align_to_octet_zero()?;
            return write_bit_payload(writer, raw_bytes, bit_len, true);
        }
    }

    // Unconstrained / fragmented encoding (§11.9.3.5–§11.9.3.8).
    let mut rem_bits = bit_len;
    let mut byte_off = 0usize;
    loop {
        match encode_length_unconstrained(writer, rem_bits)? {
            UnconstrainedLen::Fragment(chunk_bits) => {
                let chunk_bytes = chunk_bits >> 3;
                writer.write_aligned_bytes(&raw_bytes[byte_off..byte_off + chunk_bytes])?;
                byte_off += chunk_bytes;
                rem_bits -= chunk_bits;
            }
            UnconstrainedLen::Complete(last_bits) => {
                write_bit_payload(writer, &raw_bytes[byte_off..], last_bits, true)?;
                return Ok(());
            }
        }
    }
}

/// Decodes a non-extensible variable-length APER `BIT STRING (SIZE(lb..ub))` (`lb < ub <= 64`,
/// `X.691 §16.11`) inline into a [`SmallBitString<T>`] with zero `BumpArena` allocation.
#[inline(always)]
pub fn decode_small_bit_string<T: SmallBitStorage>(
    reader: &mut BitReader<'_>,
    lb: u8,
    ub: u8,
) -> Result<SmallBitString<T>, CodecError> {
    if lb >= ub || ub > T::MAX_BITS {
        return Err(CodecError::InvalidConstraint);
    }
    let bit_len = decode_length_constrained(reader, lb as u32, ub as u32)?;
    if bit_len == 0 {
        return Ok(SmallBitString::from_parts_unchecked(T::ZERO, 0));
    }
    // X.691 §16.11: non-empty variable-length constrained BIT STRING aligns to octet boundary.
    reader.align_to_octet()?;
    let bits = reader.read_bits(bit_len)?;
    Ok(SmallBitString::from_parts_unchecked(
        T::from_u64(bits),
        bit_len as u8,
    ))
}

/// Encodes a non-extensible variable-length APER `BIT STRING (SIZE(lb..ub))` (`lb < ub <= 64`,
/// `X.691 §16.11`) directly from an inline [`SmallBitString<T>`].
#[inline(always)]
pub fn encode_small_bit_string<T: SmallBitStorage>(
    writer: &mut BitWriter<'_>,
    val: SmallBitString<T>,
    lb: u8,
    ub: u8,
) -> Result<(), CodecError> {
    if lb >= ub || ub > T::MAX_BITS {
        return Err(CodecError::InvalidConstraint);
    }
    let bit_len = val.bit_len();
    if bit_len < lb || bit_len > ub {
        return Err(CodecError::InvalidConstraint);
    }
    encode_length_constrained(writer, bit_len as u32, lb as u32, ub as u32)?;
    if bit_len == 0 {
        return Ok(());
    }
    // X.691 §16.11: non-empty variable-length constrained BIT STRING aligns to octet boundary.
    writer.align_to_octet_zero()?;
    let bl = bit_len as u32;
    let mask = if bl == 64 {
        u64::MAX
    } else {
        (1u64 << bl) - 1
    };
    writer.write_bits(val.bits_u64() & mask, bl)
}

// ---------------------------------------------------------------------------
// OCTET STRING (X.691 §17)
// ---------------------------------------------------------------------------

/// Decodes a fixed-size APER `OCTET STRING (SIZE(N))` (`X.691 §17.5–§17.7`:
/// `N == 0` 0 bits, `N <= 2` unaligned, `N > 2` octet-aligned).
#[inline]
pub fn decode_octet_string_fixed<const N: usize>(
    reader: &mut BitReader<'_>,
) -> Result<[u8; N], CodecError> {
    let mut out = [0u8; N];
    if N == 0 {
        return Ok(out);
    }
    if N == 1 {
        out[0] = reader.read_bits(8)? as u8;
    } else if N == 2 {
        let v = reader.read_bits(16)? as u16;
        let be = v.to_be_bytes();
        out[0] = be[0];
        out[1] = be[1];
    } else if N <= 8 {
        reader.align_to_octet()?;
        let v = reader.read_bits((N * 8) as u32)?;
        let be = v.to_be_bytes();
        out.copy_from_slice(&be[8 - N..]);
    } else {
        reader.align_to_octet()?;
        let slice = reader.read_aligned_bytes(N)?;
        out.copy_from_slice(slice);
    }
    Ok(out)
}

/// Encodes a fixed-size APER `OCTET STRING (SIZE(N))` (`X.691 §17.5–§17.7`).
#[inline]
pub fn encode_octet_string_fixed<const N: usize>(
    writer: &mut BitWriter<'_>,
    val: &[u8; N],
) -> Result<(), CodecError> {
    if N == 0 {
        return Ok(());
    }
    if N == 1 {
        writer.write_bits(val[0] as u64, 8)
    } else if N == 2 {
        let v = u16::from_be_bytes([val[0], val[1]]) as u64;
        writer.write_bits(v, 16)
    } else if N <= 8 {
        writer.align_to_octet_zero()?;
        let mut be = [0u8; 8];
        be[8 - N..].copy_from_slice(val);
        writer.write_bits(u64::from_be_bytes(be), (N * 8) as u32)
    } else {
        writer.align_to_octet_zero()?;
        writer.write_aligned_bytes(val)
    }
}

/// Decodes a general APER `OCTET STRING` (`X.691 §17.3–§17.8`, constrained, unconstrained,
/// extensible, or fragmented).
///
/// Zero-copy borrows `&'a [u8]` when unfragmented and octet-aligned; reassembles fragmented (or
/// unaligned `SIZE(1..=2)`) octet strings into `arena`.
pub fn decode_octet_string_slice<'a>(
    reader: &mut BitReader<'a>,
    arena: &mut BumpArena<'a>,
    lb: u32,
    ub: Option<u32>,
    extensible: bool,
) -> Result<&'a [u8], CodecError> {
    let effective_ub = if extensible && reader.read_bit()? {
        None
    } else {
        ub
    };

    if let Some(u) = effective_ub {
        if lb > u {
            return Err(CodecError::InvalidConstraint);
        }
        if u < 65536 {
            if lb == u {
                if u == 0 {
                    return Ok(&[]);
                }
                if u <= 2 {
                    let n = u as usize;
                    if reader.is_octet_aligned() {
                        return reader.read_aligned_bytes(n);
                    }
                    let dst = arena.alloc_uninit_bytes(n, 1)?;
                    let init = reader.read_unaligned_bytes_uninit(dst)?;
                    return Ok(init);
                }
                reader.align_to_octet()?;
                return reader.read_aligned_bytes(u as usize);
            }
            let len = decode_length_constrained(reader, lb, u)? as usize;
            if len == 0 {
                // X.691 §11.9.3.3 Note 2: zero-length field does NOT trigger alignment.
                return Ok(&[]);
            }
            reader.align_to_octet()?;
            return reader.read_aligned_bytes(len);
        }
    }

    // Unconstrained / ub >= 65536 / extended (§17.3, §17.8, §11.9.3.5–§11.9.3.8).
    match decode_length_unconstrained(reader)? {
        UnconstrainedLen::Complete(0) => Ok(&[]),
        UnconstrainedLen::Complete(n) => reader.read_aligned_bytes(n),
        UnconstrainedLen::Fragment(first_chunk) => {
            decode_fragmented_octets(reader, arena, first_chunk)
        }
    }
}

/// Cold reassembly path for fragmented (`>= 16384B`) APER octet strings and Open Types (`X.691 §11.9.3.8`).
#[cold]
#[inline(never)]
fn decode_fragmented_octets<'a>(
    reader: &mut BitReader<'a>,
    arena: &mut BumpArena<'a>,
    first_chunk: usize,
) -> Result<&'a [u8], CodecError> {
    // Pass 1: compute exact total length with O(1) skips on a cloned reader.
    let mut probe = reader.clone();
    let mut total = first_chunk;
    probe.skip_bits(first_chunk.checked_mul(8).ok_or(CodecError::UnexpectedEof)?)?;
    loop {
        match decode_length_unconstrained(&mut probe)? {
            UnconstrainedLen::Fragment(chunk) => {
                total = total
                    .checked_add(chunk)
                    .ok_or(CodecError::CapacityExceeded)?;
                probe.skip_bits(chunk.checked_mul(8).ok_or(CodecError::UnexpectedEof)?)?;
            }
            UnconstrainedLen::Complete(last) => {
                total = total
                    .checked_add(last)
                    .ok_or(CodecError::CapacityExceeded)?;
                probe.skip_bits(last.checked_mul(8).ok_or(CodecError::UnexpectedEof)?)?;
                break;
            }
        }
    }
    let dst = arena.alloc_uninit_bytes(total, 1)?;

    // Pass 2: assemble all chunks directly into `dst` without prior `memset(0)`.
    let s = reader.read_aligned_bytes(first_chunk)?;
    // SAFETY: `first_chunk <= total` (validated by pass 1) and `dst` is disjoint writable memory.
    unsafe {
        core::ptr::copy_nonoverlapping(s.as_ptr(), dst.as_mut_ptr().cast::<u8>(), first_chunk);
    }
    let mut off = first_chunk;
    loop {
        match decode_length_unconstrained(reader)? {
            UnconstrainedLen::Fragment(chunk) => {
                let s = reader.read_aligned_bytes(chunk)?;
                // SAFETY: `off + chunk <= total` (validated by pass 1) and `dst` is disjoint.
                unsafe {
                    core::ptr::copy_nonoverlapping(
                        s.as_ptr(),
                        dst.as_mut_ptr().add(off).cast::<u8>(),
                        chunk,
                    );
                }
                off += chunk;
            }
            UnconstrainedLen::Complete(last) => {
                if last > 0 {
                    let s = reader.read_aligned_bytes(last)?;
                    // SAFETY: `off + last <= total` (validated by pass 1) and `dst` is disjoint.
                    unsafe {
                        core::ptr::copy_nonoverlapping(
                            s.as_ptr(),
                            dst.as_mut_ptr().add(off).cast::<u8>(),
                            last,
                        );
                    }
                    off += last;
                }
                break;
            }
        }
    }
    if off != total {
        return Err(CodecError::InvalidLayout);
    }
    // SAFETY: `off == total` proves every byte of `dst[..total]` was initialized.
    Ok(unsafe { core::slice::from_raw_parts(dst.as_ptr().cast::<u8>(), total) })
}

/// Encodes a general APER `OCTET STRING` (`X.691 §17.3–§17.8`, constrained, unconstrained,
/// extensible, or fragmented).
pub fn encode_octet_string_slice(
    writer: &mut BitWriter<'_>,
    val: &[u8],
    lb: u32,
    ub: Option<u32>,
    extensible: bool,
) -> Result<(), CodecError> {
    let len = val.len();
    let in_root = match ub {
        Some(u) => {
            if lb > u {
                return Err(CodecError::InvalidConstraint);
            }
            len >= (lb as usize) && len <= (u as usize)
        }
        None => len >= (lb as usize),
    };

    let effective_ub = if extensible {
        if in_root {
            writer.write_bit(false)?;
            ub
        } else {
            writer.write_bit(true)?;
            None
        }
    } else {
        if !in_root {
            return Err(CodecError::InvalidConstraint);
        }
        ub
    };

    if let Some(u) = effective_ub {
        if u < 65536 {
            if lb == u {
                if u == 0 {
                    return Ok(());
                }
                if u <= 2 {
                    return writer.write_unaligned_bytes(val);
                }
                writer.align_to_octet_zero()?;
                return writer.write_aligned_bytes(val);
            }
            encode_length_constrained(writer, len as u32, lb, u)?;
            if len == 0 {
                // X.691 §11.9.3.3 Note 2: zero-length field does NOT trigger alignment.
                return Ok(());
            }
            writer.align_to_octet_zero()?;
            return writer.write_aligned_bytes(val);
        }
    }

    // Unconstrained / fragmented encoding (§11.9.3.5–§11.9.3.8).
    let mut off = 0usize;
    loop {
        let rem = len - off;
        match encode_length_unconstrained(writer, rem)? {
            UnconstrainedLen::Fragment(chunk) => {
                writer.write_aligned_bytes(&val[off..off + chunk])?;
                off += chunk;
            }
            UnconstrainedLen::Complete(last) => {
                if last > 0 {
                    writer.write_aligned_bytes(&val[off..off + last])?;
                }
                return Ok(());
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Restricted Character Strings (X.691 §30)
// ---------------------------------------------------------------------------

/// Default APER character bit-width `b_A` for a built-in known-multiplier string (`X.691 §30.5.2`).
#[inline]
const fn default_aper_char_bits(kind: TypeKind) -> Option<u8> {
    match kind {
        TypeKind::NumericString => Some(4),
        TypeKind::PrintableString | TypeKind::VisibleString | TypeKind::IA5String => Some(8),
        TypeKind::BmpString => Some(16),
        TypeKind::UniversalString => Some(32),
        _ => None,
    }
}

/// Validates a byte slice against a built-in 8-bit ASCII known-multiplier character set using
/// `vasn_simd::ops::char_str`.
#[inline]
fn validate_builtin_ascii(kind: TypeKind, bytes: &[u8]) -> bool {
    match kind {
        TypeKind::IA5String => char_str::validate_ia5(bytes),
        TypeKind::VisibleString => char_str::validate_visible(bytes),
        TypeKind::PrintableString => char_str::validate_printable(bytes),
        TypeKind::NumericString => char_str::validate_numeric(bytes),
        _ => false,
    }
}

/// Helper: decodes `char_count` built-in `NumericString` characters (4-bit compacted) into `dst`.
fn decode_numeric_chars_into(
    reader: &mut BitReader<'_>,
    char_count: usize,
    aligned: bool,
    dst: &mut [u8],
) -> Result<(), CodecError> {
    if char_count == 0 {
        return Ok(());
    }
    if aligned {
        let full_bytes = char_count >> 1;
        let has_odd = (char_count & 1) != 0;
        if full_bytes > 0 {
            let packed = reader.read_aligned_bytes(full_bytes)?;
            char_str::unpack_numeric_4bit(packed, full_bytes * 2, &mut dst[..full_bytes * 2])?;
        }
        if has_odd {
            let nib = reader.read_bits(4)? as u8;
            if nib > 10 {
                return Err(CodecError::InvalidCharacter);
            }
            dst[char_count - 1] = if nib == 0 { b' ' } else { b'0' + (nib - 1) };
        }
    } else {
        for slot in dst.iter_mut().take(char_count) {
            let nib = reader.read_bits(4)? as u8;
            if nib > 10 {
                return Err(CodecError::InvalidCharacter);
            }
            *slot = if nib == 0 { b' ' } else { b'0' + (nib - 1) };
        }
    }
    Ok(())
}

/// Helper: encodes built-in `NumericString` characters (4-bit compacted) using SIMD validation &
/// `vasn_simd::ops::char_str::pack_numeric_4bit` in fixed stack chunks.
fn encode_numeric_chars(
    writer: &mut BitWriter<'_>,
    src: &[u8],
    aligned: bool,
) -> Result<(), CodecError> {
    if src.is_empty() {
        return Ok(());
    }
    if !char_str::validate_numeric(src) {
        return Err(CodecError::InvalidCharacter);
    }
    // Pack in stack-buffered 128-char (64-byte) blocks to stay `#![no_std]` zero-alloc.
    const CHUNK_CHARS: usize = 128;
    let mut packed = [0u8; CHUNK_CHARS / 2];
    let mut off = 0usize;
    while off + 2 <= src.len() {
        let take = ((src.len() - off) & !1).min(CHUNK_CHARS);
        let out_bytes = char_str::pack_numeric_4bit(&src[off..off + take], &mut packed)?;
        if aligned {
            writer.write_aligned_bytes(&packed[..out_bytes])?;
        } else {
            writer.write_unaligned_bytes(&packed[..out_bytes])?;
        }
        off += take;
    }
    if off < src.len() {
        let nib = src[off].saturating_sub(0x2F);
        writer.write_bits(nib as u64, 4)?;
    }
    Ok(())
}

/// Helper: decodes `char_count` characters for custom alphabets or `BMPString`/`UniversalString`
/// into UTF-8 bytes in `arena`.
fn decode_general_chars<'a>(
    reader: &mut BitReader<'a>,
    arena: &mut BumpArena<'a>,
    char_count: usize,
    b_a: u8,
    alphabet: Option<(&AlphabetEntry, &[u32])>,
) -> Result<&'a str, CodecError> {
    if char_count == 0 {
        return Ok("");
    }
    let bits = b_a as u32;
    if bits == 0 || bits > 32 {
        return Err(CodecError::InvalidConstraint);
    }

    // Two-pass UTF-8 length measurement using cloned reader so we allocate exact UTF-8 byte count.
    let mut probe = reader.clone();
    let mut utf8_len = 0usize;
    for _ in 0..char_count {
        let raw = probe.read_bits(bits)? as u32;
        let cp = resolve_decoded_codepoint(raw, alphabet)?;
        let ch = char::from_u32(cp).ok_or(CodecError::InvalidCharacter)?;
        utf8_len = utf8_len
            .checked_add(ch.len_utf8())
            .ok_or(CodecError::CapacityExceeded)?;
    }

    let dst = arena.alloc_bytes(utf8_len, 1)?;
    let mut off = 0usize;
    for _ in 0..char_count {
        let raw = reader.read_bits(bits)? as u32;
        let cp = resolve_decoded_codepoint(raw, alphabet)?;
        let ch = char::from_u32(cp).ok_or(CodecError::InvalidCharacter)?;
        let written = ch.encode_utf8(&mut dst[off..]).len();
        off += written;
    }
    core::str::from_utf8(dst).map_err(|_| CodecError::InvalidCharacter)
}

#[inline]
fn resolve_decoded_codepoint(
    raw: u32,
    alphabet: Option<(&AlphabetEntry, &[u32])>,
) -> Result<u32, CodecError> {
    match alphabet {
        Some((entry, chars)) => {
            if entry.is_aper_compacted() {
                chars
                    .get(raw as usize)
                    .copied()
                    .ok_or(CodecError::InvalidCharacter)
            } else {
                if chars.binary_search(&raw).is_err() {
                    return Err(CodecError::InvalidCharacter);
                }
                Ok(raw)
            }
        }
        None => Ok(raw),
    }
}

#[inline]
fn map_encoded_codepoint(
    cp: u32,
    kind: TypeKind,
    b_a: u8,
    alphabet: Option<(&AlphabetEntry, &[u32])>,
) -> Result<u32, CodecError> {
    match alphabet {
        Some((entry, chars)) => {
            let idx = chars
                .binary_search(&cp)
                .map_err(|_| CodecError::InvalidCharacter)?;
            if entry.is_aper_compacted() {
                Ok(idx as u32)
            } else {
                Ok(cp)
            }
        }
        None => {
            match kind {
                TypeKind::BmpString if cp > 0xFFFF => return Err(CodecError::InvalidCharacter),
                TypeKind::IA5String if cp > 0x7F => return Err(CodecError::InvalidCharacter),
                TypeKind::VisibleString if !(0x20..=0x7E).contains(&cp) => {
                    return Err(CodecError::InvalidCharacter);
                }
                TypeKind::PrintableString
                    if cp > 0x7F || !char_str::swar::is_printable_byte(cp as u8) =>
                {
                    return Err(CodecError::InvalidCharacter);
                }
                TypeKind::NumericString => {
                    if cp == b' ' as u32 {
                        return Ok(0);
                    } else if (b'0' as u32..=b'9' as u32).contains(&cp) {
                        return Ok(cp - (b'0' as u32) + 1);
                    } else {
                        return Err(CodecError::InvalidCharacter);
                    }
                }
                _ => {}
            }
            if b_a < 32 && cp >= (1u32 << b_a) {
                return Err(CodecError::InvalidCharacter);
            }
            Ok(cp)
        }
    }
}

/// Decodes an APER known-multiplier restricted character string (`X.691 §30.5`: `NumericString`,
/// `PrintableString`, `VisibleString`, `IA5String`, `BMPString`, `UniversalString`).
///
/// Enforces:
/// - Power-of-2 APER character width `b_A` (`§30.5.2`) and `NumericString` 4-bit compaction via
///   `vasn_simd::ops::char_str`.
/// - Exact `aub * b_A == 16` fixed vs variable alignment asymmetry (`§30.5.6` vs `§30.5.7`):
///   - Fixed (`lb == ub < 65536`): align iff `aub * b_A > 16` (`== 16` is UNALIGNED!).
///   - Variable (`lb != ub`, `ub < 65536`): align (when `n > 0`) iff `aub * b_A >= 16` (`== 16` IS ALIGNED!).
/// - Unconstrained / fragmented strings (`>= 16K` characters).
pub fn decode_known_multiplier_string<'a>(
    reader: &mut BitReader<'a>,
    arena: &mut BumpArena<'a>,
    kind: TypeKind,
    lb: u32,
    ub: Option<u32>,
    extensible: bool,
    alphabet: Option<(&AlphabetEntry, &[u32])>,
) -> Result<&'a str, CodecError> {
    let b_a = match alphabet {
        Some((entry, _)) => entry.aper_bits,
        None => default_aper_char_bits(kind).ok_or(CodecError::InvalidConstraint)?,
    };
    if b_a == 0 || b_a > 32 || !b_a.is_power_of_two() {
        return Err(CodecError::InvalidConstraint);
    }

    let effective_ub = if extensible && reader.read_bit()? {
        None
    } else {
        ub
    };

    let is_builtin_ascii8 = alphabet.is_none()
        && matches!(
            kind,
            TypeKind::IA5String | TypeKind::VisibleString | TypeKind::PrintableString
        );
    let is_builtin_numeric = alphabet.is_none() && kind == TypeKind::NumericString;

    // Determine fixed/variable constrained vs unconstrained/fragmented.
    if let Some(u) = effective_ub {
        if lb > u {
            return Err(CodecError::InvalidConstraint);
        }
        if u < 65536 {
            let (char_count, must_align) = if lb == u {
                // X.691 §30.5.6: fixed length aligns iff aub * b_A > 16.
                if u == 0 {
                    return Ok("");
                }
                (u as usize, (u as u64) * (b_a as u64) > 16)
            } else {
                // X.691 §30.5.7: variable length aligns (when n > 0) iff aub * b_A >= 16.
                let n = decode_length_constrained(reader, lb, u)? as usize;
                if n == 0 {
                    // X.691 §11.9.3.3 Note 2: zero-length does NOT align.
                    return Ok("");
                }
                (n, (u as u64) * (b_a as u64) >= 16)
            };

            if must_align {
                reader.align_to_octet()?;
            }

            if is_builtin_ascii8 {
                let bytes = if must_align || reader.is_octet_aligned() {
                    reader.read_aligned_bytes(char_count)?
                } else {
                    let dst = arena.alloc_bytes(char_count, 1)?;
                    reader.read_unaligned_bytes(dst)?;
                    dst
                };
                if !validate_builtin_ascii(kind, bytes) {
                    return Err(CodecError::InvalidCharacter);
                }
                // SAFETY: `validate_builtin_ascii` verified every byte is 7-bit ASCII (`<= 0x7F`),
                // which is always valid UTF-8.
                return Ok(unsafe { core::str::from_utf8_unchecked(bytes) });
            }

            if is_builtin_numeric {
                let dst = arena.alloc_bytes(char_count, 1)?;
                decode_numeric_chars_into(reader, char_count, must_align, dst)?;
                // SAFETY: `decode_numeric_chars_into` writes only ASCII `' '` and `'0'..='9'`.
                return Ok(unsafe { core::str::from_utf8_unchecked(dst) });
            }

            return decode_general_chars(reader, arena, char_count, b_a, alphabet);
        }
    }

    // Unconstrained / ub >= 65536 / extended (§30.5.7, §11.9.3.5–§11.9.3.8; always octet-aligned).
    match decode_length_unconstrained(reader)? {
        UnconstrainedLen::Complete(0) => Ok(""),
        UnconstrainedLen::Complete(n) => {
            if is_builtin_ascii8 {
                let bytes = reader.read_aligned_bytes(n)?;
                if !validate_builtin_ascii(kind, bytes) {
                    return Err(CodecError::InvalidCharacter);
                }
                // SAFETY: `validate_builtin_ascii` verified every byte is 7-bit ASCII (`<= 0x7F`),
                // which is always valid UTF-8.
                Ok(unsafe { core::str::from_utf8_unchecked(bytes) })
            } else if is_builtin_numeric {
                let dst = arena.alloc_bytes(n, 1)?;
                decode_numeric_chars_into(reader, n, true, dst)?;
                // SAFETY: `decode_numeric_chars_into` writes only ASCII `' '` and `'0'..='9'`.
                Ok(unsafe { core::str::from_utf8_unchecked(dst) })
            } else {
                decode_general_chars(reader, arena, n, b_a, alphabet)
            }
        }
        UnconstrainedLen::Fragment(first_chars) => {
            // Pass 1: count total characters (and UTF-8 bytes for general strings) via cloned reader.
            let mut probe = reader.clone();
            let mut total_chars = first_chars;
            let first_bits = first_chars
                .checked_mul(b_a as usize)
                .ok_or(CodecError::CapacityExceeded)?;
            probe.skip_bits(first_bits)?;
            loop {
                match decode_length_unconstrained(&mut probe)? {
                    UnconstrainedLen::Fragment(chunk_chars) => {
                        total_chars = total_chars
                            .checked_add(chunk_chars)
                            .ok_or(CodecError::CapacityExceeded)?;
                        let chunk_bits = chunk_chars
                            .checked_mul(b_a as usize)
                            .ok_or(CodecError::CapacityExceeded)?;
                        probe.skip_bits(chunk_bits)?;
                    }
                    UnconstrainedLen::Complete(last_chars) => {
                        total_chars = total_chars
                            .checked_add(last_chars)
                            .ok_or(CodecError::CapacityExceeded)?;
                        let last_bits = last_chars
                            .checked_mul(b_a as usize)
                            .ok_or(CodecError::CapacityExceeded)?;
                        probe.skip_bits(last_bits)?;
                        break;
                    }
                }
            }

            if is_builtin_ascii8 || is_builtin_numeric {
                let dst = arena.alloc_bytes(total_chars, 1)?;
                let mut off = 0usize;
                if is_builtin_ascii8 {
                    let s = reader.read_aligned_bytes(first_chars)?;
                    if !validate_builtin_ascii(kind, s) {
                        return Err(CodecError::InvalidCharacter);
                    }
                    dst[..first_chars].copy_from_slice(s);
                } else {
                    decode_numeric_chars_into(reader, first_chars, true, &mut dst[..first_chars])?;
                }
                off += first_chars;

                loop {
                    match decode_length_unconstrained(reader)? {
                        UnconstrainedLen::Fragment(chunk_chars) => {
                            if is_builtin_ascii8 {
                                let s = reader.read_aligned_bytes(chunk_chars)?;
                                if !validate_builtin_ascii(kind, s) {
                                    return Err(CodecError::InvalidCharacter);
                                }
                                dst[off..off + chunk_chars].copy_from_slice(s);
                            } else {
                                decode_numeric_chars_into(
                                    reader,
                                    chunk_chars,
                                    true,
                                    &mut dst[off..off + chunk_chars],
                                )?;
                            }
                            off += chunk_chars;
                        }
                        UnconstrainedLen::Complete(last_chars) => {
                            if last_chars > 0 {
                                if is_builtin_ascii8 {
                                    let s = reader.read_aligned_bytes(last_chars)?;
                                    if !validate_builtin_ascii(kind, s) {
                                        return Err(CodecError::InvalidCharacter);
                                    }
                                    dst[off..off + last_chars].copy_from_slice(s);
                                } else {
                                    decode_numeric_chars_into(
                                        reader,
                                        last_chars,
                                        true,
                                        &mut dst[off..off + last_chars],
                                    )?;
                                }
                            }
                            break;
                        }
                    }
                }
                return core::str::from_utf8(dst).map_err(|_| CodecError::InvalidCharacter);
            }

            // General fragmented alphabet / BMP / Universal: compute exact UTF-8 byte length first.
            let mut probe2 = reader.clone();
            let mut utf8_len = 0usize;
            for _ in 0..first_chars {
                let raw = probe2.read_bits(b_a as u32)? as u32;
                let cp = resolve_decoded_codepoint(raw, alphabet)?;
                let ch = char::from_u32(cp).ok_or(CodecError::InvalidCharacter)?;
                utf8_len = utf8_len
                    .checked_add(ch.len_utf8())
                    .ok_or(CodecError::CapacityExceeded)?;
            }
            loop {
                match decode_length_unconstrained(&mut probe2)? {
                    UnconstrainedLen::Fragment(chunk_chars) => {
                        for _ in 0..chunk_chars {
                            let raw = probe2.read_bits(b_a as u32)? as u32;
                            let cp = resolve_decoded_codepoint(raw, alphabet)?;
                            let ch = char::from_u32(cp).ok_or(CodecError::InvalidCharacter)?;
                            utf8_len = utf8_len
                                .checked_add(ch.len_utf8())
                                .ok_or(CodecError::CapacityExceeded)?;
                        }
                    }
                    UnconstrainedLen::Complete(last_chars) => {
                        for _ in 0..last_chars {
                            let raw = probe2.read_bits(b_a as u32)? as u32;
                            let cp = resolve_decoded_codepoint(raw, alphabet)?;
                            let ch = char::from_u32(cp).ok_or(CodecError::InvalidCharacter)?;
                            utf8_len = utf8_len
                                .checked_add(ch.len_utf8())
                                .ok_or(CodecError::CapacityExceeded)?;
                        }
                        break;
                    }
                }
            }

            let dst = arena.alloc_bytes(utf8_len, 1)?;
            let mut off = 0usize;
            for _ in 0..first_chars {
                let raw = reader.read_bits(b_a as u32)? as u32;
                let cp = resolve_decoded_codepoint(raw, alphabet)?;
                let ch = char::from_u32(cp).ok_or(CodecError::InvalidCharacter)?;
                off += ch.encode_utf8(&mut dst[off..]).len();
            }
            loop {
                match decode_length_unconstrained(reader)? {
                    UnconstrainedLen::Fragment(chunk_chars) => {
                        for _ in 0..chunk_chars {
                            let raw = reader.read_bits(b_a as u32)? as u32;
                            let cp = resolve_decoded_codepoint(raw, alphabet)?;
                            let ch = char::from_u32(cp).ok_or(CodecError::InvalidCharacter)?;
                            off += ch.encode_utf8(&mut dst[off..]).len();
                        }
                    }
                    UnconstrainedLen::Complete(last_chars) => {
                        for _ in 0..last_chars {
                            let raw = reader.read_bits(b_a as u32)? as u32;
                            let cp = resolve_decoded_codepoint(raw, alphabet)?;
                            let ch = char::from_u32(cp).ok_or(CodecError::InvalidCharacter)?;
                            off += ch.encode_utf8(&mut dst[off..]).len();
                        }
                        break;
                    }
                }
            }
            core::str::from_utf8(dst).map_err(|_| CodecError::InvalidCharacter)
        }
    }
}

/// Encodes an APER known-multiplier restricted character string (`X.691 §30.5`).
#[allow(clippy::too_many_arguments)]
pub fn encode_known_multiplier_string(
    writer: &mut BitWriter<'_>,
    s: &str,
    kind: TypeKind,
    lb: u32,
    ub: Option<u32>,
    extensible: bool,
    alphabet: Option<(&AlphabetEntry, &[u32])>,
) -> Result<(), CodecError> {
    let b_a = match alphabet {
        Some((entry, _)) => entry.aper_bits,
        None => default_aper_char_bits(kind).ok_or(CodecError::InvalidConstraint)?,
    };
    if b_a == 0 || b_a > 32 || !b_a.is_power_of_two() {
        return Err(CodecError::InvalidConstraint);
    }

    let is_builtin_ascii8 = alphabet.is_none()
        && matches!(
            kind,
            TypeKind::IA5String | TypeKind::VisibleString | TypeKind::PrintableString
        );
    let is_builtin_numeric = alphabet.is_none() && kind == TypeKind::NumericString;

    let char_count = if is_builtin_ascii8 || is_builtin_numeric {
        // Validate ASCII upfront so byte length == char count.
        if !validate_builtin_ascii(kind, s.as_bytes()) {
            return Err(CodecError::InvalidCharacter);
        }
        s.len()
    } else {
        s.chars().count()
    };

    let in_root = match ub {
        Some(u) => {
            if lb > u {
                return Err(CodecError::InvalidConstraint);
            }
            char_count >= (lb as usize) && char_count <= (u as usize)
        }
        None => char_count >= (lb as usize),
    };

    let effective_ub = if extensible {
        if in_root {
            writer.write_bit(false)?;
            ub
        } else {
            writer.write_bit(true)?;
            None
        }
    } else {
        if !in_root {
            return Err(CodecError::InvalidConstraint);
        }
        ub
    };

    if let Some(u) = effective_ub {
        if u < 65536 {
            let must_align = if lb == u {
                // X.691 §30.5.6: fixed length aligns iff aub * b_A > 16.
                if u == 0 {
                    return Ok(());
                }
                (u as u64) * (b_a as u64) > 16
            } else {
                // X.691 §30.5.7: variable length aligns (when n > 0) iff aub * b_A >= 16.
                encode_length_constrained(writer, char_count as u32, lb, u)?;
                if char_count == 0 {
                    return Ok(());
                }
                (u as u64) * (b_a as u64) >= 16
            };

            if must_align {
                writer.align_to_octet_zero()?;
            }

            if is_builtin_ascii8 {
                return if must_align {
                    writer.write_aligned_bytes(s.as_bytes())
                } else {
                    writer.write_unaligned_bytes(s.as_bytes())
                };
            }
            if is_builtin_numeric {
                return encode_numeric_chars(writer, s.as_bytes(), must_align);
            }
            for ch in s.chars() {
                let code = map_encoded_codepoint(ch as u32, kind, b_a, alphabet)?;
                writer.write_bits(code as u64, b_a as u32)?;
            }
            return Ok(());
        }
    }

    // Unconstrained / fragmented encoding (§30.5.7, §11.9.3.5–§11.9.3.8).
    if is_builtin_ascii8 || is_builtin_numeric {
        let bytes = s.as_bytes();
        let mut off = 0usize;
        loop {
            let rem = char_count - off;
            match encode_length_unconstrained(writer, rem)? {
                UnconstrainedLen::Fragment(chunk) => {
                    if is_builtin_ascii8 {
                        writer.write_aligned_bytes(&bytes[off..off + chunk])?;
                    } else {
                        encode_numeric_chars(writer, &bytes[off..off + chunk], true)?;
                    }
                    off += chunk;
                }
                UnconstrainedLen::Complete(last) => {
                    if last > 0 {
                        if is_builtin_ascii8 {
                            writer.write_aligned_bytes(&bytes[off..off + last])?;
                        } else {
                            encode_numeric_chars(writer, &bytes[off..off + last], true)?;
                        }
                    }
                    return Ok(());
                }
            }
        }
    }

    let mut iter = s.chars();
    let mut rem = char_count;
    loop {
        match encode_length_unconstrained(writer, rem)? {
            UnconstrainedLen::Fragment(chunk) => {
                for _ in 0..chunk {
                    let ch = iter.next().ok_or(CodecError::InvalidConstraint)?;
                    let code = map_encoded_codepoint(ch as u32, kind, b_a, alphabet)?;
                    writer.write_bits(code as u64, b_a as u32)?;
                }
                rem -= chunk;
            }
            UnconstrainedLen::Complete(last) => {
                for _ in 0..last {
                    let ch = iter.next().ok_or(CodecError::InvalidConstraint)?;
                    let code = map_encoded_codepoint(ch as u32, kind, b_a, alphabet)?;
                    writer.write_bits(code as u64, b_a as u32)?;
                }
                return Ok(());
            }
        }
    }
}

/// Decodes an APER `UTF8String` (`X.691 §30.6`: constraints are NOT PER-visible; encoded as
/// aligned unconstrained octet-length determinant + UTF-8 bytes).
#[inline]
pub fn decode_utf8_string<'a>(
    reader: &mut BitReader<'a>,
    arena: &mut BumpArena<'a>,
) -> Result<&'a str, CodecError> {
    let bytes = decode_octet_string_slice(reader, arena, 0, None, false)?;
    core::str::from_utf8(bytes).map_err(|_| CodecError::InvalidCharacter)
}

/// Encodes an APER `UTF8String` (`X.691 §30.6`).
#[inline]
pub fn encode_utf8_string(writer: &mut BitWriter<'_>, s: &str) -> Result<(), CodecError> {
    encode_octet_string_slice(writer, s.as_bytes(), 0, None, false)
}

// ---------------------------------------------------------------------------
// Open Types (X.691 §11.2)
// ---------------------------------------------------------------------------

/// Decodes an APER Open Type field (`X.691 §11.2`) into a byte slice (zero-copy `&'a [u8]` when
/// unfragmented, or reassembled in `arena` when fragmented).
///
/// Enforces `X.691 §11.2.1` (`n >= 1` octets). On the common `< 128`-byte unfragmented fast path,
/// aligns, reads the 1-byte length header without refilling `bit_buf`, and slices directly with
/// zero `arena` allocation.
#[inline(never)]
pub fn decode_open_type_slice<'a>(
    reader: &mut BitReader<'a>,
    arena: &mut BumpArena<'a>,
) -> Result<&'a [u8], CodecError> {
    let first = reader.read_aligned_u8_no_refill()?;
    if first < 128 {
        if first == 0 {
            return Err(CodecError::InvalidConstraint);
        }
        return reader.read_aligned_bytes(first as usize);
    }
    decode_open_type_slice_slow(reader, arena, first)
}

#[inline(never)]
fn decode_open_type_slice_slow<'a>(
    reader: &mut BitReader<'a>,
    arena: &mut BumpArena<'a>,
    first: u8,
) -> Result<&'a [u8], CodecError> {
    if (first & 0xC0) == 0x80 {
        let second = reader.read_aligned_u8_no_refill()?;
        let len = (((first & 0x3F) as usize) << 8) | (second as usize);
        if len == 0 {
            return Err(CodecError::InvalidConstraint);
        }
        return reader.read_aligned_bytes(len);
    }
    let m = (first & 0x3F) as usize;
    if !(1..=4).contains(&m) {
        return Err(CodecError::InvalidFragmentation);
    }
    let bytes = decode_fragmented_octets(reader, arena, m * 16384)?;
    if bytes.is_empty() {
        return Err(CodecError::InvalidConstraint);
    }
    Ok(bytes)
}

/// Decodes an APER Open Type field (`X.691 §11.2`) into `(sub_reader, raw_slice)`.
///
/// On the `< 128`-byte fast path, slices zero-copy and constructs `sub_reader` inheriting outer
/// tail-padding availability and recursion depth from `reader`. Intended for Hot-Guided Open Types.
#[inline]
pub fn decode_open_type_reader<'a>(
    reader: &mut BitReader<'a>,
    arena: &mut BumpArena<'a>,
) -> Result<(BitReader<'a>, &'a [u8]), CodecError> {
    let first = reader.read_aligned_u8_no_refill()?;
    if first < 128 {
        if first == 0 {
            return Err(CodecError::InvalidConstraint);
        }
        return reader.read_aligned_sub_reader(first as usize);
    }
    decode_open_type_reader_slow(reader, arena, first)
}

/// Outlined (`#[inline(never)]`) APER Open Type reader decoder for Table-mode / cold Open Types,
/// preventing per-IE `.text` duplication across large 3GPP schemas while keeping the same fast path.
#[inline(never)]
pub fn decode_open_type_reader_outlined<'a>(
    reader: &mut BitReader<'a>,
    arena: &mut BumpArena<'a>,
) -> Result<(BitReader<'a>, &'a [u8]), CodecError> {
    decode_open_type_reader(reader, arena)
}

#[inline(never)]
fn decode_open_type_reader_slow<'a>(
    reader: &mut BitReader<'a>,
    arena: &mut BumpArena<'a>,
    first: u8,
) -> Result<(BitReader<'a>, &'a [u8]), CodecError> {
    if (first & 0xC0) == 0x80 {
        let second = reader.read_aligned_u8_no_refill()?;
        let len = (((first & 0x3F) as usize) << 8) | (second as usize);
        if len == 0 {
            return Err(CodecError::InvalidConstraint);
        }
        return reader.read_aligned_sub_reader(len);
    }
    let m = (first & 0x3F) as usize;
    if !(1..=4).contains(&m) {
        return Err(CodecError::InvalidFragmentation);
    }
    let raw = decode_fragmented_octets(reader, arena, m * 16384)?;
    if raw.is_empty() {
        return Err(CodecError::InvalidConstraint);
    }
    Ok((BitReader::new_with_depth(raw, reader.depth()), raw))
}

/// Skips an APER Open Type field (`X.691 §11.2`) in O(1) time per fragment with zero allocation.
#[inline]
pub fn skip_open_type(reader: &mut BitReader<'_>) -> Result<(), CodecError> {
    loop {
        match decode_length_unconstrained(reader)? {
            UnconstrainedLen::Fragment(chunk) => {
                reader.skip_bits(chunk.checked_mul(8).ok_or(CodecError::UnexpectedEof)?)?;
            }
            UnconstrainedLen::Complete(last) => {
                reader.skip_bits(last.checked_mul(8).ok_or(CodecError::UnexpectedEof)?)?;
                return Ok(());
            }
        }
    }
}

/// Encodes an APER Open Type field (`X.691 §11.2`) in-place using [`OpenTypeLenPredictor`] for
/// zero-`memmove` steady-state encoding on both `< 128B` and `128..=16383B` payloads.
#[inline]
pub fn encode_open_type_predicted<F>(
    writer: &mut BitWriter<'_>,
    id: u32,
    predictor: &mut OpenTypeLenPredictor,
    body_fn: F,
) -> Result<(), CodecError>
where
    F: FnOnce(&mut BitWriter<'_>) -> Result<(), CodecError>,
{
    writer.encode_open_type_aper_with_pred(id, predictor, |sub, _| body_fn(sub))
}

/// Encodes a Unrolled hot APER Open Type field (`X.691 §11.2`) in-place, passing `predictor`
/// directly to `body_fn` without cloning.
#[inline]
pub fn encode_open_type_predicted_in_place<F>(
    writer: &mut BitWriter<'_>,
    id: u32,
    predictor: &mut OpenTypeLenPredictor,
    body_fn: F,
) -> Result<(), CodecError>
where
    F: FnOnce(&mut BitWriter<'_>, &mut OpenTypeLenPredictor) -> Result<(), CodecError>,
{
    writer.encode_open_type_aper_with_pred(id, predictor, body_fn)
}

/// Non-monomorphized APER Open Type encoder passing `predictor` directly to `body_fn` without
/// cloning. Delegates directly to `#[inline(never)] BitWriter::encode_open_type_aper_dyn` to
/// eliminate per-IE monomorphization `.text` bloat on Table-mode & cold paths with a single call hop.
#[inline]
pub fn encode_open_type_predicted_dyn(
    writer: &mut BitWriter<'_>,
    id: u32,
    predictor: &mut OpenTypeLenPredictor,
    body_fn: &mut dyn FnMut(&mut BitWriter<'_>, &mut OpenTypeLenPredictor) -> Result<(), CodecError>,
) -> Result<(), CodecError> {
    writer.encode_open_type_aper_dyn(id, predictor, body_fn)
}

/// Encodes an empty APER Open Type value (`0` inner bits -> aligned `[0x01, 0x00]`, `X.691 §11.1.4`).
#[inline(never)]
pub fn encode_open_type_empty(writer: &mut BitWriter<'_>) -> Result<(), CodecError> {
    writer.align_to_octet_zero()?;
    writer.write_aligned_bytes(&[0x01, 0x00])
}

/// Encodes a pre-encoded raw byte slice as an APER Open Type (`X.691 §11.2`, `§11.1.4`).
#[inline(never)]
pub fn encode_open_type_raw(writer: &mut BitWriter<'_>, raw: &[u8]) -> Result<(), CodecError> {
    if raw.is_empty() {
        return encode_open_type_empty(writer);
    }
    encode_octet_string_slice(writer, raw, 0, None, false)
}

// ---------------------------------------------------------------------------
// SIMD-Accelerated Information Object Class Dispatch (X.681 / X.682)
// ---------------------------------------------------------------------------

/// Dispatches an IOC key against `tables` for APER open-type resolution, accelerating
/// [`IocDispatchKind::SimdSoaU16`] with [`vasn_simd::ops::ioc_u16::find_u16_sorted`].
#[inline]
pub fn lookup_ioc_aper(tables: &IocTables<'_>, set_id: IocSetId, key: i64) -> IocLookupResult {
    lookup_ioc_aper_with_index(tables, set_id, key).0
}

/// Dispatches an IOC key against `tables` for APER open-type resolution, returning both the
/// [`IocLookupResult`] and optional parallel criticality byte (e.g. S1AP `reject`/`ignore`/`notify`).
#[inline]
pub fn lookup_ioc_aper_with_criticality(
    tables: &IocTables<'_>,
    set_id: IocSetId,
    key: i64,
) -> (IocLookupResult, Option<u8>) {
    let (res, pos) = lookup_ioc_aper_with_index(tables, set_id, key);
    let crit = pos.and_then(|idx| tables.criticalities_slice(set_id)?.get(idx).copied());
    (res, crit)
}

#[inline]
fn lookup_ioc_aper_with_index(
    tables: &IocTables<'_>,
    set_id: IocSetId,
    key: i64,
) -> (IocLookupResult, Option<usize>) {
    let Some(set) = tables.set(set_id) else {
        return (IocLookupResult::UnknownReject, None);
    };
    let unknown = if set.is_extensible() {
        IocLookupResult::UnknownExtensible
    } else {
        IocLookupResult::UnknownReject
    };
    let Some(kind) = set.dispatch_kind() else {
        return (IocLookupResult::UnknownReject, None);
    };

    match kind {
        IocDispatchKind::Empty => (unknown, None),
        IocDispatchKind::DenseLut => {
            if key < 0 {
                return (unknown, None);
            }
            let k = key as u64;
            let base = set.base_or_keys_start as u64;
            if k < base {
                return (unknown, None);
            }
            let offset = k - base;
            if offset >= set.count as u64 {
                return (unknown, None);
            }
            let pos = offset as usize;
            let Some(types) = tables.types_slice(set_id) else {
                return (IocLookupResult::UnknownReject, None);
            };
            match types.get(pos).copied() {
                Some(tid) if tid.is_valid() => (IocLookupResult::Matched(tid), Some(pos)),
                _ => (unknown, None),
            }
        }
        IocDispatchKind::SimdSoaU16 => {
            if key < 0 || key > u16::MAX as i64 {
                return (unknown, None);
            }
            let Some(keys) = tables.keys_u16_slice(set_id) else {
                return (IocLookupResult::UnknownReject, None);
            };
            let Some(types) = tables.types_slice(set_id) else {
                return (IocLookupResult::UnknownReject, None);
            };
            match ioc_u16::find_u16_sorted(keys, key as u16) {
                Some(pos) => match types.get(pos).copied() {
                    Some(tid) if tid.is_valid() => (IocLookupResult::Matched(tid), Some(pos)),
                    _ => (unknown, None),
                },
                None => (unknown, None),
            }
        }
        IocDispatchKind::SortedI64 => {
            let Some(keys) = tables.keys_i64_slice(set_id) else {
                return (IocLookupResult::UnknownReject, None);
            };
            let Some(types) = tables.types_slice(set_id) else {
                return (IocLookupResult::UnknownReject, None);
            };
            match keys.binary_search(&key) {
                Ok(pos) => match types.get(pos).copied() {
                    Some(tid) if tid.is_valid() => (IocLookupResult::Matched(tid), Some(pos)),
                    _ => (unknown, None),
                },
                Err(_) => (unknown, None),
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Extension Additions Skipping (X.691 §19.7–§19.9) & Outermost PDU Finish (§11.1.4)
// ---------------------------------------------------------------------------

/// Counts set bits in `bit_count` bits starting at the current (octet-aligned) reader position.
fn count_aligned_bitmap_bits(
    reader: &mut BitReader<'_>,
    bit_count: usize,
) -> Result<usize, CodecError> {
    let full_bytes = bit_count >> 3;
    let rem_bits = (bit_count & 7) as u32;
    let mut ones = 0usize;
    if full_bytes > 0 {
        let bytes = reader.read_aligned_bytes(full_bytes)?;
        ones += preamble::popcount_bitmap(bytes, full_bytes * 8);
    }
    if rem_bits > 0 {
        ones += reader.read_bits(rem_bits)?.count_ones() as usize;
    }
    Ok(ones)
}

/// Skips all `SEQUENCE`/`SET` extension additions (`X.691 §19.7–§19.9`: normally small length
/// determinant + extension presence bitmap + one Open Type skip per set bit).
pub fn skip_unknown_extensions(reader: &mut BitReader<'_>) -> Result<(), CodecError> {
    let present_count = if !reader.read_bit()? {
        // X.691 §11.9.3.4: 1..=64 unaligned bitmap bits.
        let n = (reader.read_bits(6)? as u32) + 1;
        reader.read_bits(n)?.count_ones() as usize
    } else {
        // X.691 §11.9.3.4: >= 65 bits with aligned unconstrained length (possibly fragmented).
        let mut total_ones = 0usize;
        let first = decode_length_unconstrained(reader)?;
        match first {
            UnconstrainedLen::Complete(0) => return Err(CodecError::InvalidConstraint),
            UnconstrainedLen::Complete(n) => {
                total_ones += count_aligned_bitmap_bits(reader, n)?;
            }
            UnconstrainedLen::Fragment(chunk_bits) => {
                total_ones += count_aligned_bitmap_bits(reader, chunk_bits)?;
                loop {
                    match decode_length_unconstrained(reader)? {
                        UnconstrainedLen::Fragment(next_chunk) => {
                            total_ones += count_aligned_bitmap_bits(reader, next_chunk)?;
                        }
                        UnconstrainedLen::Complete(last_bits) => {
                            total_ones += count_aligned_bitmap_bits(reader, last_bits)?;
                            break;
                        }
                    }
                }
            }
        }
        total_ones
    };

    for _ in 0..present_count {
        skip_open_type(reader)?;
    }
    Ok(())
}

/// Finalizes an outermost APER PDU (`X.691 §11.1.4`).
///
/// - Empty PDU (0 bits written): emits a single zero octet `0x00`.
/// - Non-empty PDU: pads `0..=7` trailing zero bits to reach an octet boundary.
#[inline]
pub fn finish_aper_pdu<'a>(writer: &mut BitWriter<'a>) -> Result<&'a [u8], CodecError> {
    if writer.bit_pos() == 0 {
        writer.write_bits(0, 8)?;
    }
    writer.finish_bytes_fast()
}
