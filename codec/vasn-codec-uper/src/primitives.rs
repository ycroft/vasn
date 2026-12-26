//! Bit-exact ITU-T X.691 UPER (Unaligned Packed Encoding Rules) primitives.
//!
//! Zero octet-alignment branches anywhere — every field is concatenated strictly bit-for-bit
//! per ITU-T X.691 (02/2021) UNALIGNED variant (`§7.7`, `§11.1.3`, `§11.5.6`, `§11.9.4`, `§30.5`).
//!
//! Delegates bulk unaligned copies, batch $k$-bit `SEQUENCE OF` integer pack/unpack, restricted
//! character string validation/packing, and sorted `u16` IOC lookup directly to `vasn-simd`.

use vasn_ir::{
    AlphabetEntry, IocDispatchKind, IocLookupResult, IocSetId, IocTables,
};
use vasn_simd::ops::{batch_int, bit_bool, bit_window, char_str, ioc_u16};
use vasn_simd::{
    BitReader, BitSlice, BitWriter, BumpArena, CodecError, OpenTypeLenPredictor, SmallBitStorage,
    SmallBitString,
};

/// Decoded or encoded unit count from an X.691 §11.9.4.2 unconstrained length determinant.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum LengthDeterminant {
    /// Complete (final) chunk of `0..=16383` units.
    Complete(usize),
    /// Fragment chunk of `m * 16384` units (`m in 1..=4`, i.e., 16K/32K/48K/64K),
    /// followed by additional fragments and a terminating `Complete(0..=16383)` header
    /// (X.691 §11.9.3.8).
    Fragment(usize),
}

/// Canonical wire index for an `ENUMERATED` value (X.691 §14).
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum EnumIndex {
    /// Canonical root index `0..root_count` (sorted by ascending integer value per X.691 §14.1).
    Root(u32),
    /// Extension addition index `0, 1, ...` encoded via X.691 §11.6.
    Extension(u32),
}

/// Built-in X.691 §30.5 known-multiplier restricted character string classes (ASCII/ISO-646).
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum KnownMultiplierKind {
    /// `NumericString`: `b_U = 4`, compacted `' ' -> 0`, `'0'..='9' -> 1..=10` (X.691 §30.5.4).
    Numeric,
    /// `PrintableString`: `b_U = 7`, raw 7-bit ASCII validated against X.680 Table 10.
    Printable,
    /// `VisibleString` / `ISO646String`: `b_U = 7`, raw 7-bit ASCII `0x20..=0x7E`.
    Visible,
    /// `IA5String`: `b_U = 7`, raw 7-bit ASCII `0x00..=0x7F`.
    Ia5,
}

impl KnownMultiplierKind {
    /// Returns the UPER character bit-width `b_U = ceil(log2 |A|)` per X.691 §30.5.2.
    #[inline]
    pub const fn uper_bit_width(self) -> u32 {
        match self {
            Self::Numeric => 4,
            Self::Printable | Self::Visible | Self::Ia5 => 7,
        }
    }

    /// Validates that every byte in `bytes` belongs to this string type's alphabet using `vasn-simd`.
    #[inline]
    pub fn validate(self, bytes: &[u8]) -> bool {
        match self {
            Self::Numeric => char_str::validate_numeric(bytes),
            Self::Printable => char_str::validate_printable(bytes),
            Self::Visible => char_str::validate_visible(bytes),
            Self::Ia5 => char_str::validate_ia5(bytes),
        }
    }
}

/// Computes the exact UPER constrained bit-width `ceil(log2(range))` per X.691 §11.5.6.
///
/// Returns `0` when `range <= 1`, and `1..=64` for `range >= 2`.
#[inline]
pub const fn uper_bit_width(range: u64) -> u32 {
    if range <= 1 {
        0
    } else {
        64 - (range - 1).leading_zeros()
    }
}

/// Computes the exact UPER constrained bit-width for a `u128` span `ub - lb` (`0..=128`).
#[inline]
pub const fn uper_bit_width_span_u128(span: u128) -> u32 {
    if span == 0 {
        0
    } else {
        128 - span.leading_zeros()
    }
}

/// Returns the minimum number of octets required to represent unsigned `v` per X.691 §11.3.6.
#[inline]
const fn min_unsigned_octets_u64(v: u64) -> usize {
    if v == 0 {
        1
    } else {
        ((64 - v.leading_zeros()) as usize).div_ceil(8)
    }
}

/// Returns the minimum number of octets required to represent unsigned `v` per X.691 §11.3.6.
#[inline]
const fn min_unsigned_octets_u128(v: u128) -> usize {
    if v == 0 {
        1
    } else {
        ((128 - v.leading_zeros()) as usize).div_ceil(8)
    }
}

/// Returns the minimum number of octets required to represent signed 2's-complement `v`
/// per X.691 §11.4.6 (leading 9 bits are neither all 0 nor all 1).
#[inline]
const fn min_signed_octets_i64(v: i64) -> usize {
    let norm = if v < 0 { !v } else { v };
    let bits = (64 - norm.leading_zeros()) + 1;
    (bits as usize).div_ceil(8)
}

/// Returns the minimum number of octets required to represent signed 2's-complement `v: i128`
/// per X.691 §11.4.6 (leading 9 bits are neither all 0 nor all 1).
#[inline]
const fn min_signed_octets_i128(v: i128) -> usize {
    let norm = if v < 0 { !v } else { v };
    let bits = (128 - norm.leading_zeros()) + 1;
    (bits as usize).div_ceil(8)
}

// ===========================================================================
// 1. BOOLEAN (X.691 §12)
// ===========================================================================

/// Decodes a `BOOLEAN` value (1 unaligned bit, X.691 §12).
#[inline]
pub fn decode_bool(reader: &mut BitReader<'_>) -> Result<bool, CodecError> {
    reader.read_bit()
}

/// Encodes a `BOOLEAN` value (1 unaligned bit, X.691 §12).
#[inline]
pub fn encode_bool(writer: &mut BitWriter<'_>, val: bool) -> Result<(), CodecError> {
    writer.write_bit(val)
}

// ===========================================================================
// 2. INTEGER Primitives (X.691 §11.5–§11.8, §13)
// ===========================================================================

/// Decodes a UPER constrained whole number with inclusive lower bound `lb` and `range = ub - lb + 1`
/// (X.691 §11.5.4, §11.5.6 — exact `ceil(log2(range))` unaligned bits with NO 64K ceiling).
#[inline]
pub fn decode_constrained_int(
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
    let bits = uper_bit_width(range);
    let offset = reader.read_bits(bits)?;
    if offset >= range {
        return Err(CodecError::InvalidConstraint);
    }
    lb.checked_add_unsigned(offset)
        .ok_or(CodecError::InvalidConstraint)
}

/// Encodes a UPER constrained whole number with inclusive lower bound `lb` and `range = ub - lb + 1`
/// (X.691 §11.5.4, §11.5.6 — exact `ceil(log2(range))` unaligned bits with NO 64K ceiling).
#[inline]
pub fn encode_constrained_int(
    writer: &mut BitWriter<'_>,
    lb: i64,
    range: u64,
    value: i64,
) -> Result<(), CodecError> {
    if range == 0 || value < lb {
        return Err(CodecError::InvalidConstraint);
    }
    let offset = value.abs_diff(lb);
    if offset >= range {
        return Err(CodecError::InvalidConstraint);
    }
    if range == 1 {
        return Ok(());
    }
    let bits = uper_bit_width(range);
    writer.write_bits(offset, bits)
}

/// Decodes a wide UPER constrained whole number over inclusive bounds `[lb, ub]` up to 128 bits
/// (handles full `u64::MAX` ranges and `i128` spans per X.691 §11.5.6).
#[inline]
pub fn decode_wide_constrained_int(
    reader: &mut BitReader<'_>,
    lb: i128,
    ub: i128,
) -> Result<i128, CodecError> {
    if lb > ub {
        return Err(CodecError::InvalidConstraint);
    }
    let span = ub.abs_diff(lb);
    if span == 0 {
        return Ok(lb);
    }
    let bits = uper_bit_width_span_u128(span);
    let offset = reader.read_bits_u128(bits)?;
    if offset > span {
        return Err(CodecError::InvalidConstraint);
    }
    lb.checked_add_unsigned(offset)
        .ok_or(CodecError::InvalidConstraint)
}

/// Encodes a wide UPER constrained whole number over inclusive bounds `[lb, ub]` up to 128 bits
/// (handles full `u64::MAX` ranges and `i128` spans per X.691 §11.5.6).
#[inline]
pub fn encode_wide_constrained_int(
    writer: &mut BitWriter<'_>,
    lb: i128,
    ub: i128,
    value: i128,
) -> Result<(), CodecError> {
    if lb > ub || value < lb || value > ub {
        return Err(CodecError::InvalidConstraint);
    }
    let span = ub.abs_diff(lb);
    if span == 0 {
        return Ok(());
    }
    let bits = uper_bit_width_span_u128(span);
    let offset = value.abs_diff(lb);
    writer.write_bits_u128(offset, bits)
}

/// Decodes a UPER semi-constrained whole number (`INTEGER (lb..MAX)`, X.691 §11.7, unaligned).
#[inline]
pub fn decode_semi_constrained_int(
    reader: &mut BitReader<'_>,
    lb: i64,
) -> Result<i64, CodecError> {
    let LengthDeterminant::Complete(octets) = decode_length_unconstrained(reader)? else {
        return Err(CodecError::InvalidConstraint);
    };
    if octets == 0 || octets > 8 {
        return Err(CodecError::InvalidConstraint);
    }
    let offset = reader.read_bits((octets as u32) * 8)?;
    lb.checked_add_unsigned(offset)
        .ok_or(CodecError::InvalidConstraint)
}

/// Encodes a UPER semi-constrained whole number (`INTEGER (lb..MAX)`, X.691 §11.7, unaligned).
#[inline]
pub fn encode_semi_constrained_int(
    writer: &mut BitWriter<'_>,
    lb: i64,
    value: i64,
) -> Result<(), CodecError> {
    if value < lb {
        return Err(CodecError::InvalidConstraint);
    }
    let offset = value.abs_diff(lb);
    let octets = min_unsigned_octets_u64(offset);
    writer.write_bits(octets as u64, 8)?;
    writer.write_bits(offset, (octets as u32) * 8)
}

/// Decodes a wide (`i128`) UPER semi-constrained whole number (`INTEGER (lb..MAX)`, X.691 §11.7,
/// unaligned, up to 16 octets).
#[inline]
pub fn decode_semi_constrained_int_i128(
    reader: &mut BitReader<'_>,
    lb: i128,
) -> Result<i128, CodecError> {
    let LengthDeterminant::Complete(octets) = decode_length_unconstrained(reader)? else {
        return Err(CodecError::InvalidConstraint);
    };
    if octets == 0 || octets > 16 {
        return Err(CodecError::InvalidConstraint);
    }
    let offset = reader.read_bits_u128((octets as u32) * 8)?;
    lb.checked_add_unsigned(offset)
        .ok_or(CodecError::InvalidConstraint)
}

/// Encodes a wide (`i128`) UPER semi-constrained whole number (`INTEGER (lb..MAX)`, X.691 §11.7,
/// unaligned, up to 16 octets).
#[inline]
pub fn encode_semi_constrained_int_i128(
    writer: &mut BitWriter<'_>,
    lb: i128,
    value: i128,
) -> Result<(), CodecError> {
    if value < lb {
        return Err(CodecError::InvalidConstraint);
    }
    let offset = value.abs_diff(lb);
    let octets = min_unsigned_octets_u128(offset);
    writer.write_bits(octets as u64, 8)?;
    writer.write_bits_u128(offset, (octets as u32) * 8)
}

/// Decodes a UPER unconstrained whole number (`INTEGER`, X.691 §11.8, minimal 2's-complement
/// octets, unaligned).
#[inline]
pub fn decode_unconstrained_int(reader: &mut BitReader<'_>) -> Result<i64, CodecError> {
    let LengthDeterminant::Complete(octets) = decode_length_unconstrained(reader)? else {
        return Err(CodecError::InvalidConstraint);
    };
    if octets == 0 || octets > 8 {
        return Err(CodecError::InvalidConstraint);
    }
    let bit_len = (octets as u32) * 8;
    let raw = reader.read_bits(bit_len)?;
    let shift = 64 - bit_len;
    Ok(((raw << shift) as i64) >> shift)
}

/// Encodes a UPER unconstrained whole number (`INTEGER`, X.691 §11.8, minimal 2's-complement
/// octets, unaligned).
#[inline]
pub fn encode_unconstrained_int(writer: &mut BitWriter<'_>, value: i64) -> Result<(), CodecError> {
    let octets = min_signed_octets_i64(value);
    writer.write_bits(octets as u64, 8)?;
    writer.write_bits(value as u64, (octets as u32) * 8)
}

/// Decodes a wide (`i128`) UPER unconstrained whole number (`INTEGER`, X.691 §11.8, minimal
/// 2's-complement octets, unaligned, up to 16 octets).
#[inline]
pub fn decode_unconstrained_int_i128(reader: &mut BitReader<'_>) -> Result<i128, CodecError> {
    let LengthDeterminant::Complete(octets) = decode_length_unconstrained(reader)? else {
        return Err(CodecError::InvalidConstraint);
    };
    if octets == 0 || octets > 16 {
        return Err(CodecError::InvalidConstraint);
    }
    let bit_len = (octets as u32) * 8;
    let raw = reader.read_bits_u128(bit_len)?;
    let shift = 128 - bit_len;
    Ok(((raw << shift) as i128) >> shift)
}

/// Encodes a wide (`i128`) UPER unconstrained whole number (`INTEGER`, X.691 §11.8, minimal
/// 2's-complement octets, unaligned, up to 16 octets).
#[inline]
pub fn encode_unconstrained_int_i128(
    writer: &mut BitWriter<'_>,
    value: i128,
) -> Result<(), CodecError> {
    let octets = min_signed_octets_i128(value);
    writer.write_bits(octets as u64, 8)?;
    writer.write_bits_u128(value as u128, (octets as u32) * 8)
}

/// Decodes a UPER normally small non-negative whole number (`n >= 0`, X.691 §11.6, unaligned).
#[inline]
pub fn decode_normally_small_nonneg_int(reader: &mut BitReader<'_>) -> Result<u64, CodecError> {
    if !reader.read_bit()? {
        reader.read_bits(6)
    } else {
        // X.691 §11.6.2: semi-constrained whole number with lb = 0, unaligned.
        let LengthDeterminant::Complete(octets) = decode_length_unconstrained(reader)? else {
            return Err(CodecError::InvalidConstraint);
        };
        if octets == 0 || octets > 8 {
            return Err(CodecError::InvalidConstraint);
        }
        reader.read_bits((octets as u32) * 8)
    }
}

/// Encodes a UPER normally small non-negative whole number (`n >= 0`, X.691 §11.6, unaligned).
#[inline]
pub fn encode_normally_small_nonneg_int(
    writer: &mut BitWriter<'_>,
    value: u64,
) -> Result<(), CodecError> {
    if value <= 63 {
        // Leading `0` bit + 6-bit value.
        writer.write_bits(value, 7)
    } else {
        writer.write_bit(true)?;
        let octets = min_unsigned_octets_u64(value);
        writer.write_bits(octets as u64, 8)?;
        writer.write_bits(value, (octets as u32) * 8)
    }
}

/// Decodes a UPER extensible constrained `INTEGER (lb..ub, ...)` (X.691 §13.1).
///
/// Extension values (`ext == 1`) are ALWAYS decoded as unconstrained signed 2's-complement
/// whole numbers (`§11.8`), never semi-constrained.
#[inline]
pub fn decode_extensible_int(
    reader: &mut BitReader<'_>,
    lb: i64,
    range: u64,
) -> Result<i64, CodecError> {
    if range == 0 {
        return Err(CodecError::InvalidConstraint);
    }
    if !reader.read_bit()? {
        decode_constrained_int(reader, lb, range)
    } else {
        decode_unconstrained_int(reader)
    }
}

/// Encodes a UPER extensible constrained `INTEGER (lb..ub, ...)` (X.691 §13.1, §10.4.3).
///
/// Root-takes-precedence: values within `[lb, lb + range - 1]` encode with `ext = 0`;
/// values outside the root encode with `ext = 1` followed by an unconstrained 2's-complement int.
#[inline]
pub fn encode_extensible_int(
    writer: &mut BitWriter<'_>,
    lb: i64,
    range: u64,
    value: i64,
) -> Result<(), CodecError> {
    if range == 0 {
        return Err(CodecError::InvalidConstraint);
    }
    if value >= lb && value.abs_diff(lb) < range {
        writer.write_bit(false)?;
        encode_constrained_int(writer, lb, range, value)
    } else {
        writer.write_bit(true)?;
        encode_unconstrained_int(writer, value)
    }
}

// ===========================================================================
// 3. Length Determinants (X.691 §11.9.4, ALL Unaligned)
// ===========================================================================

/// Decodes a UPER constrained length determinant with `lb <= ub < 65536` (X.691 §11.9.4.1).
#[inline]
pub fn decode_length_constrained(
    reader: &mut BitReader<'_>,
    lb: usize,
    ub: usize,
) -> Result<usize, CodecError> {
    if lb > ub || ub >= 65536 {
        return Err(CodecError::InvalidConstraint);
    }
    if lb == ub {
        return Ok(lb);
    }
    let range = (ub - lb + 1) as u64;
    let bits = uper_bit_width(range);
    let offset = reader.read_bits(bits)? as usize;
    if offset > ub - lb {
        return Err(CodecError::InvalidConstraint);
    }
    Ok(lb + offset)
}

/// Encodes a UPER constrained length determinant with `lb <= ub < 65536` (X.691 §11.9.4.1).
#[inline]
pub fn encode_length_constrained(
    writer: &mut BitWriter<'_>,
    lb: usize,
    ub: usize,
    len: usize,
) -> Result<(), CodecError> {
    if lb > ub || ub >= 65536 || len < lb || len > ub {
        return Err(CodecError::InvalidConstraint);
    }
    if lb == ub {
        return Ok(());
    }
    let range = (ub - lb + 1) as u64;
    let bits = uper_bit_width(range);
    writer.write_bits((len - lb) as u64, bits)
}

/// Decodes a single UPER unconstrained length determinant header (X.691 §11.9.4.2, unaligned):
/// - `0xxxxxxx` -> `Complete(0..=127)`
/// - `10xxxxxx xxxxxxxx` -> `Complete(0..=16383)`
/// - `11mmmmmm` (`m in 1..=4`) -> `Fragment(m * 16384)`
#[inline]
pub fn decode_length_unconstrained(
    reader: &mut BitReader<'_>,
) -> Result<LengthDeterminant, CodecError> {
    let first = reader.read_bits(8)? as u8;
    if (first & 0x80) == 0 {
        Ok(LengthDeterminant::Complete(first as usize))
    } else if (first & 0xC0) == 0x80 {
        let second = reader.read_bits(8)? as usize;
        Ok(LengthDeterminant::Complete(
            (((first & 0x3F) as usize) << 8) | second,
        ))
    } else {
        let m = (first & 0x3F) as usize;
        if (1..=4).contains(&m) {
            Ok(LengthDeterminant::Fragment(m * 16384))
        } else {
            Err(CodecError::InvalidFragmentation)
        }
    }
}

/// Encodes a single UPER unconstrained length determinant header for `remaining` units
/// (X.691 §11.9.4.2, unaligned).
///
/// When `remaining >= 16384`, emits `0xC1..=0xC4` and returns `Fragment(m * 16384)`.
/// Callers MUST loop until `Complete(tail)` is returned — for exact multiples of `16384`,
/// the final call with `remaining == 0` emits the mandatory `0x00` terminator (`§11.9.3.8.3 Note`).
#[inline]
pub fn encode_length_unconstrained(
    writer: &mut BitWriter<'_>,
    remaining: usize,
) -> Result<LengthDeterminant, CodecError> {
    if remaining < 128 {
        writer.write_bits(remaining as u64, 8)?;
        Ok(LengthDeterminant::Complete(remaining))
    } else if remaining <= 16383 {
        writer.write_bits((0x8000 | remaining) as u64, 16)?;
        Ok(LengthDeterminant::Complete(remaining))
    } else {
        let m = (remaining / 16384).min(4);
        writer.write_bits((0xC0 | m) as u64, 8)?;
        Ok(LengthDeterminant::Fragment(m * 16384))
    }
}

/// Decodes a UPER normally small length determinant (`n >= 1`, X.691 §11.9.4.2 / §11.9.3.4).
///
/// Used exclusively for the length of the `SEQUENCE`/`SET` extension additions presence bitmap.
#[inline]
pub fn decode_normally_small_length(
    reader: &mut BitReader<'_>,
) -> Result<LengthDeterminant, CodecError> {
    if !reader.read_bit()? {
        let raw = reader.read_bits(6)? as usize;
        Ok(LengthDeterminant::Complete(raw + 1))
    } else {
        let det = decode_length_unconstrained(reader)?;
        if matches!(det, LengthDeterminant::Complete(0)) {
            return Err(CodecError::InvalidConstraint);
        }
        Ok(det)
    }
}

/// Encodes a UPER normally small length determinant (`len >= 1`, X.691 §11.9.4.2 / §11.9.3.4).
#[inline]
pub fn encode_normally_small_length(
    writer: &mut BitWriter<'_>,
    len: usize,
) -> Result<LengthDeterminant, CodecError> {
    if len == 0 {
        return Err(CodecError::InvalidConstraint);
    }
    if len <= 64 {
        writer.write_bits((len - 1) as u64, 7)?;
        Ok(LengthDeterminant::Complete(len))
    } else {
        writer.write_bit(true)?;
        encode_length_unconstrained(writer, len)
    }
}

// ===========================================================================
// 4. ENUMERATED (X.691 §14)
// ===========================================================================

/// Cold extension-addition decoder for UPER `ENUMERATED` (`ext == 1`, X.691 §14.3).
#[cold]
#[inline(never)]
fn decode_enumerated_ext_cold(reader: &mut BitReader<'_>) -> Result<EnumIndex, CodecError> {
    let ext = decode_normally_small_nonneg_int(reader)?;
    let ext_u32 = u32::try_from(ext).map_err(|_| CodecError::InvalidEnumIndex)?;
    Ok(EnumIndex::Extension(ext_u32))
}

/// Cold extension-addition encoder for UPER `ENUMERATED` (`ext == 1`, X.691 §14.3).
#[cold]
#[inline(never)]
fn encode_enumerated_ext_cold(writer: &mut BitWriter<'_>, idx: u32) -> Result<(), CodecError> {
    writer.write_bit(true)?;
    encode_normally_small_nonneg_int(writer, idx as u64)
}

/// Decodes a UPER `ENUMERATED` index (X.691 §14: extensible marker + canonical root index or
/// normally small extension index).
#[inline]
pub fn decode_enumerated(
    reader: &mut BitReader<'_>,
    root_count: u32,
    extensible: bool,
) -> Result<EnumIndex, CodecError> {
    if root_count == 0 {
        return Err(CodecError::InvalidConstraint);
    }
    if root_count == 1 {
        if extensible && reader.read_bit()? {
            return decode_enumerated_ext_cold(reader);
        }
        return Ok(EnumIndex::Root(0));
    }
    let bits = uper_bit_width(root_count as u64);
    let idx = if extensible {
        match reader.read_ext_zero_then_bits(bits)? {
            Some(v) => v as u32,
            None => return decode_enumerated_ext_cold(reader),
        }
    } else {
        reader.read_bits(bits)? as u32
    };
    if idx >= root_count {
        return Err(CodecError::InvalidEnumIndex);
    }
    Ok(EnumIndex::Root(idx))
}

/// Encodes a UPER `ENUMERATED` index (X.691 §14).
#[inline]
pub fn encode_enumerated(
    writer: &mut BitWriter<'_>,
    root_count: u32,
    extensible: bool,
    index: EnumIndex,
) -> Result<(), CodecError> {
    if root_count == 0 {
        return Err(CodecError::InvalidConstraint);
    }
    match index {
        EnumIndex::Root(idx) => {
            if idx >= root_count {
                return Err(CodecError::InvalidEnumIndex);
            }
            if root_count == 1 {
                if extensible {
                    return writer.write_bit(false);
                }
                return Ok(());
            }
            let bits = uper_bit_width(root_count as u64);
            if extensible {
                // `idx < root_count <= (1 << bits)`, so bit `bits` is strictly `0` (`ext = 0`).
                writer.write_bits(idx as u64, bits + 1)
            } else {
                writer.write_bits(idx as u64, bits)
            }
        }
        EnumIndex::Extension(idx) => {
            if !extensible {
                return Err(CodecError::InvalidEnumIndex);
            }
            encode_enumerated_ext_cold(writer, idx)
        }
    }
}

// ===========================================================================
// 5. BIT STRING (X.691 §16) & CONTAINING BIT STRING (X.691 §11.1.3.2)
// ===========================================================================

/// Decodes a fixed-size `BIT STRING (SIZE(bit_len))` (`bit_len <= 64`) into an LSB right-aligned
/// `u64` (unaligned, X.691 §16).
#[inline]
pub fn decode_bit_string_fixed_u64(
    reader: &mut BitReader<'_>,
    bit_len: u32,
) -> Result<u64, CodecError> {
    if bit_len > 64 {
        return Err(CodecError::InvalidConstraint);
    }
    reader.read_bits(bit_len)
}

/// Encodes a fixed-size `BIT STRING (SIZE(bit_len))` (`bit_len <= 64`) from an LSB right-aligned
/// `u64` (unaligned, X.691 §16).
#[inline]
pub fn encode_bit_string_fixed_u64(
    writer: &mut BitWriter<'_>,
    bit_len: u32,
    val: u64,
) -> Result<(), CodecError> {
    if bit_len > 64 {
        return Err(CodecError::InvalidConstraint);
    }
    writer.write_bits(val, bit_len)
}

/// Decodes a fixed-size `BIT STRING (SIZE(bit_len))` (`bit_len <= 128`) into an LSB right-aligned
/// `u128` (unaligned, X.691 §16).
#[inline]
pub fn decode_bit_string_fixed_u128(
    reader: &mut BitReader<'_>,
    bit_len: u32,
) -> Result<u128, CodecError> {
    if bit_len > 128 {
        return Err(CodecError::InvalidConstraint);
    }
    reader.read_bits_u128(bit_len)
}

/// Encodes a fixed-size `BIT STRING (SIZE(bit_len))` (`bit_len <= 128`) from an LSB right-aligned
/// `u128` (unaligned, X.691 §16).
#[inline]
pub fn encode_bit_string_fixed_u128(
    writer: &mut BitWriter<'_>,
    bit_len: u32,
    val: u128,
) -> Result<(), CodecError> {
    if bit_len > 128 {
        return Err(CodecError::InvalidConstraint);
    }
    writer.write_bits_u128(val, bit_len)
}

/// Internal helper: reads `bit_len` unaligned bits into a `BitSlice<'a>` (zero-copy when
/// octet-aligned and `bit_len` is a multiple of 8; register-accumulator fast path for `<= 64`
/// bits; otherwise zero-memset SIMD `bit_copy` into `arena`).
fn read_bit_slice_exact<'a>(
    reader: &mut BitReader<'a>,
    arena: &mut BumpArena<'a>,
    bit_len: usize,
) -> Result<BitSlice<'a>, CodecError> {
    if bit_len == 0 {
        return Ok(BitSlice::empty());
    }
    let bit_len_u32 = u32::try_from(bit_len).map_err(|_| CodecError::CapacityExceeded)?;
    if bit_len > reader.remaining_bits() {
        return Err(CodecError::UnexpectedEof);
    }
    if reader.is_octet_aligned() && (bit_len & 7) == 0 {
        let bytes = reader.read_aligned_bytes(bit_len >> 3)?;
        return Ok(BitSlice::from_bytes(bytes, bit_len_u32));
    }
    if bit_len <= 64 {
        let bits = bit_len as u32;
        let val = reader.read_bits(bits)?;
        let byte_len = bit_len.div_ceil(8);
        let be = (val << (64 - bits)).to_be_bytes();
        let dst = arena.alloc_slice_copy(&be[..byte_len])?;
        return Ok(BitSlice::from_bytes(dst, bit_len_u32));
    }
    let byte_len = bit_len.div_ceil(8);
    let dst = arena.alloc_uninit_bytes(byte_len, 1)?;
    let full_bytes = bit_len >> 3;
    let rem_bits = (bit_len & 7) as u32;
    if full_bytes > 0 {
        reader.read_unaligned_bytes_uninit(&mut dst[..full_bytes])?;
    }
    if rem_bits > 0 {
        let tail = reader.read_bits(rem_bits)? as u8;
        dst[full_bytes].write(tail << (8 - rem_bits));
    }
    // SAFETY: `full_bytes + usize::from(rem_bits > 0) == byte_len`, and both branches above
    // initialized every byte in `dst[..byte_len]`.
    let init = unsafe { core::slice::from_raw_parts(dst.as_ptr().cast::<u8>(), byte_len) };
    Ok(BitSlice::from_bytes(init, bit_len_u32))
}

/// Internal helper: decodes an unconstrained (possibly fragmented) UPER `BIT STRING`.
fn decode_bit_string_unconstrained<'a>(
    reader: &mut BitReader<'a>,
    arena: &mut BumpArena<'a>,
) -> Result<BitSlice<'a>, CodecError> {
    match decode_length_unconstrained(reader)? {
        LengthDeterminant::Complete(bit_len) => read_bit_slice_exact(reader, arena, bit_len),
        LengthDeterminant::Fragment(first_chunk) => {
            decode_bit_string_fragmented_cold(reader, arena, first_chunk)
        }
    }
}

/// Cold path: two-pass zero-heap reassembly of a fragmented UPER `BIT STRING` (X.691 §11.9.3.8).
#[cold]
#[inline(never)]
fn decode_bit_string_fragmented_cold<'a>(
    reader: &mut BitReader<'a>,
    arena: &mut BumpArena<'a>,
    first_chunk: usize,
) -> Result<BitSlice<'a>, CodecError> {
    // Pass 1: clone BitReader (stack-only) and scan fragment headers in O(num_fragments) to
    // compute exact total bit length and verify EOF before allocating from `arena`.
    let mut scan = reader.clone();
    let mut total_bits = first_chunk;
    scan.skip_bits(first_chunk)?;
    loop {
        match decode_length_unconstrained(&mut scan)? {
            LengthDeterminant::Complete(tail) => {
                total_bits = total_bits
                    .checked_add(tail)
                    .ok_or(CodecError::CapacityExceeded)?;
                scan.skip_bits(tail)?;
                break;
            }
            LengthDeterminant::Fragment(chunk) => {
                total_bits = total_bits
                    .checked_add(chunk)
                    .ok_or(CodecError::CapacityExceeded)?;
                scan.skip_bits(chunk)?;
            }
        }
    }
    let total_bits_u32 = u32::try_from(total_bits).map_err(|_| CodecError::CapacityExceeded)?;
    let total_bytes = total_bits.div_ceil(8);
    let dst = arena.alloc_uninit_bytes(total_bytes, 1)?;

    // Pass 2: stream fragments directly into `dst` via zero-memset SIMD `bit_copy`.
    // Every fragment chunk `m * 16384` bits is an exact multiple of 8 bits (`m * 2048` bytes).
    let mut byte_off = first_chunk >> 3;
    reader.read_unaligned_bytes_uninit(&mut dst[..byte_off])?;
    loop {
        match decode_length_unconstrained(reader)? {
            LengthDeterminant::Complete(tail) => {
                let full_bytes = tail >> 3;
                let rem_bits = (tail & 7) as u32;
                if full_bytes > 0 {
                    reader.read_unaligned_bytes_uninit(&mut dst[byte_off..byte_off + full_bytes])?;
                    byte_off += full_bytes;
                }
                if rem_bits > 0 {
                    let rem = reader.read_bits(rem_bits)? as u8;
                    dst[byte_off].write(rem << (8 - rem_bits));
                    byte_off += 1;
                }
                break;
            }
            LengthDeterminant::Fragment(chunk) => {
                let chunk_bytes = chunk >> 3;
                reader.read_unaligned_bytes_uninit(&mut dst[byte_off..byte_off + chunk_bytes])?;
                byte_off += chunk_bytes;
            }
        }
    }
    if byte_off != total_bytes {
        return Err(CodecError::InvalidLayout);
    }
    // SAFETY: `byte_off == total_bytes` proves every byte of `dst[..total_bytes]` was initialized.
    let init = unsafe { core::slice::from_raw_parts(dst.as_ptr().cast::<u8>(), total_bytes) };
    Ok(BitSlice::from_bytes(init, total_bits_u32))
}

/// Decodes a general UPER `BIT STRING` into a [`BitSlice<'a>`] (X.691 §16).
///
/// Zero-copy borrows from the input buffer when octet-aligned, non-fragmented, and `bit_len % 8 == 0`;
/// otherwise copies via `vasn_simd::ops::bit_copy` into `arena`.
pub fn decode_bit_string_slice<'a>(
    reader: &mut BitReader<'a>,
    arena: &mut BumpArena<'a>,
    lb: usize,
    ub: Option<usize>,
    extensible: bool,
) -> Result<BitSlice<'a>, CodecError> {
    if extensible && reader.read_bit()? {
        return decode_bit_string_unconstrained(reader, arena);
    }
    match ub {
        Some(0) => Ok(BitSlice::empty()),
        Some(u) if u < 65536 => {
            if lb > u {
                return Err(CodecError::InvalidConstraint);
            }
            let bit_len = if lb == u {
                u
            } else {
                decode_length_constrained(reader, lb, u)?
            };
            read_bit_slice_exact(reader, arena, bit_len)
        }
        _ => decode_bit_string_unconstrained(reader, arena),
    }
}

/// Internal helper: writes `bit_len` bits from `bytes` (starting at byte 0) into `writer`.
#[inline]
fn write_raw_bits_from_bytes(
    writer: &mut BitWriter<'_>,
    bytes: &[u8],
    bit_len: usize,
) -> Result<(), CodecError> {
    if bit_len == 0 {
        return Ok(());
    }
    if bit_len <= 64 {
        return writer.write_short_bits_be(bytes, bit_len as u32);
    }
    let full_bytes = bit_len >> 3;
    let rem_bits = (bit_len & 7) as u32;
    if full_bytes > 0 {
        writer.write_unaligned_bytes(&bytes[..full_bytes])?;
    }
    if rem_bits > 0 {
        writer.write_bits((bytes[full_bytes] >> (8 - rem_bits)) as u64, rem_bits)?;
    }
    Ok(())
}

/// Internal helper: encodes an unconstrained (possibly fragmented) UPER `BIT STRING`.
fn encode_bit_string_unconstrained(
    writer: &mut BitWriter<'_>,
    bits: BitSlice<'_>,
) -> Result<(), CodecError> {
    let total_bits = bits.bit_len() as usize;
    let raw_bytes = bits.as_bytes();
    let mut bit_off = 0usize;
    loop {
        match encode_length_unconstrained(writer, total_bits - bit_off)? {
            LengthDeterminant::Complete(tail) => {
                write_raw_bits_from_bytes(writer, &raw_bytes[bit_off >> 3..], tail)?;
                return Ok(());
            }
            LengthDeterminant::Fragment(chunk) => {
                let byte_off = bit_off >> 3;
                let chunk_bytes = chunk >> 3;
                writer.write_unaligned_bytes(&raw_bytes[byte_off..byte_off + chunk_bytes])?;
                bit_off += chunk;
            }
        }
    }
}

/// Encodes a general UPER `BIT STRING` from a [`BitSlice`] (X.691 §16).
pub fn encode_bit_string_slice(
    writer: &mut BitWriter<'_>,
    bits: BitSlice<'_>,
    lb: usize,
    ub: Option<usize>,
    extensible: bool,
) -> Result<(), CodecError> {
    let bit_len = bits.bit_len() as usize;
    let raw_bytes = bits.as_bytes();
    if bit_len > raw_bytes.len().saturating_mul(8) {
        return Err(CodecError::InvalidConstraint);
    }
    if let Some(u) = ub {
        if lb > u {
            return Err(CodecError::InvalidConstraint);
        }
    }
    let in_root = match ub {
        Some(u) => bit_len >= lb && bit_len <= u,
        None => bit_len >= lb,
    };
    if extensible {
        if in_root {
            writer.write_bit(false)?;
        } else {
            writer.write_bit(true)?;
            return encode_bit_string_unconstrained(writer, bits);
        }
    } else if !in_root {
        return Err(CodecError::InvalidConstraint);
    }

    match ub {
        Some(0) => Ok(()),
        Some(u) if u < 65536 => {
            if lb < u {
                encode_length_constrained(writer, lb, u, bit_len)?;
            }
            write_raw_bits_from_bytes(writer, raw_bytes, bit_len)
        }
        _ => encode_bit_string_unconstrained(writer, bits),
    }
}

/// Decodes a non-extensible variable-length UPER `BIT STRING (SIZE(lb..ub))` (`lb < ub <= 64`)
/// inline into a [`SmallBitString<T>`] with zero `BumpArena` allocation and zero `memcpy`.
///
/// Uses a single-refill register-window fast path whenever `len_bits + ub <= 56` (covering all
/// 3GPP LTE/NR RRC `SIZE(1..32)` bandwidth combination bitmaps in ~6 instructions).
#[inline(always)]
pub fn decode_small_bit_string<T: SmallBitStorage>(
    reader: &mut BitReader<'_>,
    lb: u8,
    ub: u8,
) -> Result<SmallBitString<T>, CodecError> {
    if lb >= ub || ub > T::MAX_BITS {
        return Err(CodecError::InvalidConstraint);
    }
    let range = (ub - lb) as u32 + 1;
    let len_bits = 32 - (range - 1).leading_zeros();
    let max_total = len_bits + (ub as u32);
    if max_total <= 56 {
        reader.refill_for_window(max_total);
        let (bb, bl) = reader.snapshot_window();
        if bl >= len_bits {
            let off = (bb >> (64 - len_bits)) as u32;
            if off >= range {
                return Err(CodecError::InvalidConstraint);
            }
            let bit_len = (lb as u32) + off;
            let total = len_bits + bit_len;
            if bl >= total {
                let bits = if bit_len == 0 {
                    0u64
                } else {
                    (bb << len_bits) >> (64 - bit_len)
                };
                reader.commit_window(bb << total, bl - total);
                return Ok(SmallBitString::from_parts_unchecked(
                    T::from_u64(bits),
                    bit_len as u8,
                ));
            }
        }
        return Err(CodecError::UnexpectedEof);
    }

    let bit_len = decode_length_constrained(reader, lb as usize, ub as usize)?;
    let bits = if bit_len == 0 {
        0u64
    } else {
        reader.read_bits(bit_len as u32)?
    };
    Ok(SmallBitString::from_parts_unchecked(
        T::from_u64(bits),
        bit_len as u8,
    ))
}

/// Encodes a non-extensible variable-length UPER `BIT STRING (SIZE(lb..ub))` (`lb < ub <= 64`)
/// directly from an inline [`SmallBitString<T>`] (fusing length determinant + bit payload into a
/// single `BitWriter::write_bits` call whenever `len_bits + bit_len <= 64`).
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
    let range = (ub - lb) as u32 + 1;
    let len_bits = 32 - (range - 1).leading_zeros();
    let off = (bit_len - lb) as u64;
    let bits = val.bits_u64();
    let bl = bit_len as u32;
    if bl == 0 {
        return writer.write_bits(off, len_bits);
    }
    let total = len_bits + bl;
    if total <= 64 {
        let mask = if bl == 64 {
            u64::MAX
        } else {
            (1u64 << bl) - 1
        };
        writer.write_bits((off << bl) | (bits & mask), total)
    } else {
        writer.write_bits(off, len_bits)?;
        writer.write_bits(bits, bl)
    }
}

/// Decodes a UPER `BIT STRING (CONTAINING T)` (X.691 §11.1.3.2).
///
/// Unlike `OCTET STRING (CONTAINING T)` (§11.1.3.1), the contained bit string has **NO trailing
/// octet padding** (and an empty inner encoding occupies exactly 1 zero bit).
pub fn decode_containing_bit_string<'a, T, F>(
    reader: &mut BitReader<'a>,
    arena: &mut BumpArena<'a>,
    lb: usize,
    ub: Option<usize>,
    extensible: bool,
    decode_inner: F,
) -> Result<T, CodecError>
where
    F: FnOnce(&mut BitReader<'a>, &mut BumpArena<'a>) -> Result<T, CodecError>,
{
    let bit_slice = decode_bit_string_slice(reader, arena, lb, ub, extensible)?;
    let mut inner_reader = BitReader::from_bit_slice(bit_slice);
    decode_inner(&mut inner_reader, arena)
}

/// Encodes a UPER `BIT STRING (CONTAINING T)` (X.691 §11.1.3.2) using caller-provided `scratch`.
///
/// Enforces X.691 §11.1.3.2 strictly:
/// - If `encode_inner` produces **0 bits**, the inner encoding is replaced by **1 single zero bit `0`**.
/// - If `encode_inner` produces `k > 0` bits, **ZERO trailing octet padding bits** are appended;
///   the outer `BIT STRING` length determinant encodes the exact bit count `k`.
pub fn encode_containing_bit_string<F>(
    writer: &mut BitWriter<'_>,
    scratch: &mut [u8],
    lb: usize,
    ub: Option<usize>,
    extensible: bool,
    encode_inner: F,
) -> Result<(), CodecError>
where
    F: FnOnce(&mut BitWriter<'_>) -> Result<(), CodecError>,
{
    let mut sub = BitWriter::new(scratch);
    encode_inner(&mut sub)?;
    let (raw_bytes, bit_len) = sub.finish_bit_len()?;
    if bit_len == 0 {
        // X.691 §11.1.3.2: empty contained bit-field becomes 1 single zero bit (NOT 1 octet!).
        let single_zero = BitSlice::from_bytes(&[0u8], 1);
        encode_bit_string_slice(writer, single_zero, lb, ub, extensible)
    } else {
        let bit_len_u32 = u32::try_from(bit_len).map_err(|_| CodecError::BufferTooSmall)?;
        let exact_slice = BitSlice::from_bytes(raw_bytes, bit_len_u32);
        encode_bit_string_slice(writer, exact_slice, lb, ub, extensible)
    }
}

/// Decodes a UPER `OCTET STRING (CONTAINING T)` (X.691 §11.1.3.1).
///
/// The inner value was encoded as a complete octet-padded UPER PDU (`>= 1` octet; empty -> `0x00`).
pub fn decode_containing_octet_string<'a, T, F>(
    reader: &mut BitReader<'a>,
    arena: &mut BumpArena<'a>,
    lb: usize,
    ub: Option<usize>,
    extensible: bool,
    decode_inner: F,
) -> Result<T, CodecError>
where
    F: FnOnce(&mut BitReader<'a>, &mut BumpArena<'a>) -> Result<T, CodecError>,
{
    let octets = decode_octet_string_slice(reader, arena, lb, ub, extensible)?;
    let mut inner_reader = BitReader::new(octets);
    decode_inner(&mut inner_reader, arena)
}

/// Encodes a UPER `OCTET STRING (CONTAINING T)` (X.691 §11.1.3.1) using caller-provided `scratch`.
///
/// Enforces X.691 §11.1.3.1: pads the inner encoding to a whole number of octets (`0` bits -> `0x00`),
/// then emits it as an unaligned UPER `OCTET STRING`.
pub fn encode_containing_octet_string<F>(
    writer: &mut BitWriter<'_>,
    scratch: &mut [u8],
    lb: usize,
    ub: Option<usize>,
    extensible: bool,
    encode_inner: F,
) -> Result<(), CodecError>
where
    F: FnOnce(&mut BitWriter<'_>) -> Result<(), CodecError>,
{
    let mut sub = BitWriter::new(scratch);
    encode_inner(&mut sub)?;
    let octets = finish_uper_pdu(&mut sub)?;
    encode_octet_string_slice(writer, octets, lb, ub, extensible)
}

// ===========================================================================
// 6. OCTET STRING (X.691 §17, ALL Unaligned)
// ===========================================================================

/// Decodes a fixed-size `OCTET STRING (SIZE(N))` into an inline `[u8; N]` (unaligned, X.691 §17).
#[inline]
pub fn decode_octet_string_fixed<const N: usize>(
    reader: &mut BitReader<'_>,
) -> Result<[u8; N], CodecError> {
    let mut out = [0u8; N];
    reader.read_unaligned_bytes(&mut out)?;
    Ok(out)
}

/// Encodes a fixed-size `OCTET STRING (SIZE(N))` from an inline `[u8; N]` (unaligned, X.691 §17).
#[inline]
pub fn encode_octet_string_fixed<const N: usize>(
    writer: &mut BitWriter<'_>,
    bytes: &[u8; N],
) -> Result<(), CodecError> {
    writer.write_unaligned_bytes(bytes)
}

/// Internal helper: reads `len` octets (zero-copy if octet-aligned, else zero-memset SIMD
/// `bit_copy` or short register fast path into `arena`).
#[inline]
fn read_octet_slice_exact<'a>(
    reader: &mut BitReader<'a>,
    arena: &mut BumpArena<'a>,
    len: usize,
) -> Result<&'a [u8], CodecError> {
    if len == 0 {
        return Ok(&[]);
    }
    let bit_len = len.checked_mul(8).ok_or(CodecError::UnexpectedEof)?;
    if bit_len > reader.remaining_bits() {
        return Err(CodecError::UnexpectedEof);
    }
    if reader.is_octet_aligned() {
        return reader.read_aligned_bytes(len);
    }
    let dst = arena.alloc_uninit_bytes(len, 1)?;
    let init = reader.read_unaligned_bytes_uninit(dst)?;
    Ok(init)
}

/// Internal helper: decodes an unconstrained (possibly fragmented) UPER `OCTET STRING`.
fn decode_octet_string_unconstrained<'a>(
    reader: &mut BitReader<'a>,
    arena: &mut BumpArena<'a>,
) -> Result<&'a [u8], CodecError> {
    match decode_length_unconstrained(reader)? {
        LengthDeterminant::Complete(len) => read_octet_slice_exact(reader, arena, len),
        LengthDeterminant::Fragment(first_chunk) => {
            decode_octet_string_fragmented_cold(reader, arena, first_chunk)
        }
    }
}

/// Cold path: two-pass zero-heap reassembly of a fragmented UPER `OCTET STRING` (X.691 §11.9.3.8).
#[cold]
#[inline(never)]
fn decode_octet_string_fragmented_cold<'a>(
    reader: &mut BitReader<'a>,
    arena: &mut BumpArena<'a>,
    first_chunk: usize,
) -> Result<&'a [u8], CodecError> {
    let mut scan = reader.clone();
    let mut total_bytes = first_chunk;
    scan.skip_bits(first_chunk.checked_mul(8).ok_or(CodecError::UnexpectedEof)?)?;
    loop {
        match decode_length_unconstrained(&mut scan)? {
            LengthDeterminant::Complete(tail) => {
                total_bytes = total_bytes
                    .checked_add(tail)
                    .ok_or(CodecError::CapacityExceeded)?;
                scan.skip_bits(tail.checked_mul(8).ok_or(CodecError::UnexpectedEof)?)?;
                break;
            }
            LengthDeterminant::Fragment(chunk) => {
                total_bytes = total_bytes
                    .checked_add(chunk)
                    .ok_or(CodecError::CapacityExceeded)?;
                scan.skip_bits(chunk.checked_mul(8).ok_or(CodecError::UnexpectedEof)?)?;
            }
        }
    }
    let dst = arena.alloc_uninit_bytes(total_bytes, 1)?;
    let mut off = first_chunk;
    reader.read_unaligned_bytes_uninit(&mut dst[..off])?;
    loop {
        match decode_length_unconstrained(reader)? {
            LengthDeterminant::Complete(tail) => {
                if tail > 0 {
                    reader.read_unaligned_bytes_uninit(&mut dst[off..off + tail])?;
                    off += tail;
                }
                break;
            }
            LengthDeterminant::Fragment(chunk) => {
                reader.read_unaligned_bytes_uninit(&mut dst[off..off + chunk])?;
                off += chunk;
            }
        }
    }
    if off != total_bytes {
        return Err(CodecError::InvalidLayout);
    }
    // SAFETY: `off == total_bytes` proves every byte of `dst[..total_bytes]` was initialized.
    Ok(unsafe { core::slice::from_raw_parts(dst.as_ptr().cast::<u8>(), total_bytes) })
}

/// Decodes a general UPER `OCTET STRING` into a borrowed or arena byte slice (X.691 §17).
///
/// Zero-copy borrows when octet-aligned and non-fragmented; otherwise copies via
/// `vasn_simd::ops::bit_copy` into `arena`.
pub fn decode_octet_string_slice<'a>(
    reader: &mut BitReader<'a>,
    arena: &mut BumpArena<'a>,
    lb: usize,
    ub: Option<usize>,
    extensible: bool,
) -> Result<&'a [u8], CodecError> {
    if extensible && reader.read_bit()? {
        return decode_octet_string_unconstrained(reader, arena);
    }
    match ub {
        Some(0) => Ok(&[]),
        Some(u) if u < 65536 => {
            if lb > u {
                return Err(CodecError::InvalidConstraint);
            }
            let len = if lb == u {
                u
            } else {
                decode_length_constrained(reader, lb, u)?
            };
            read_octet_slice_exact(reader, arena, len)
        }
        _ => decode_octet_string_unconstrained(reader, arena),
    }
}

/// Internal helper: encodes an unconstrained (possibly fragmented) UPER `OCTET STRING`.
fn encode_octet_string_unconstrained(
    writer: &mut BitWriter<'_>,
    bytes: &[u8],
) -> Result<(), CodecError> {
    let mut off = 0usize;
    loop {
        match encode_length_unconstrained(writer, bytes.len() - off)? {
            LengthDeterminant::Complete(tail) => {
                if tail > 0 {
                    writer.write_unaligned_bytes(&bytes[off..off + tail])?;
                }
                return Ok(());
            }
            LengthDeterminant::Fragment(chunk) => {
                writer.write_unaligned_bytes(&bytes[off..off + chunk])?;
                off += chunk;
            }
        }
    }
}

/// Encodes a general UPER `OCTET STRING` (X.691 §17, unaligned, with SIMD `bit_copy`).
pub fn encode_octet_string_slice(
    writer: &mut BitWriter<'_>,
    bytes: &[u8],
    lb: usize,
    ub: Option<usize>,
    extensible: bool,
) -> Result<(), CodecError> {
    if let Some(u) = ub {
        if lb > u {
            return Err(CodecError::InvalidConstraint);
        }
    }
    let len = bytes.len();
    let in_root = match ub {
        Some(u) => len >= lb && len <= u,
        None => len >= lb,
    };
    if extensible {
        if in_root {
            writer.write_bit(false)?;
        } else {
            writer.write_bit(true)?;
            return encode_octet_string_unconstrained(writer, bytes);
        }
    } else if !in_root {
        return Err(CodecError::InvalidConstraint);
    }

    match ub {
        Some(0) => Ok(()),
        Some(u) if u < 65536 => {
            if lb < u {
                encode_length_constrained(writer, lb, u, len)?;
            }
            writer.write_unaligned_bytes(bytes)
        }
        _ => encode_octet_string_unconstrained(writer, bytes),
    }
}

// ===========================================================================
// 7. SIMD Batch Constrained `u16` & `u8` (`SEQUENCE OF INTEGER`, RRC Hot Path!)
// ===========================================================================

/// Outlined multi-tile unaligned UPER `u16` batch decoder (`total_bits > 512`).
#[inline(never)]
fn decode_batch_u16_unaligned_large<'a>(
    reader: &mut BitReader<'a>,
    out_uninit: &'a mut [core::mem::MaybeUninit<u16>],
    k: u32,
) -> Result<&'a mut [u16], CodecError> {
    const TILE_ELEMS: usize = 128; // 128 * k bits is ALWAYS a multiple of 8 and <= 256 bytes.
    let mut tile_buf = [0u8; TILE_ELEMS * 2];
    let count = out_uninit.len();
    let mut idx = 0usize;
    while idx < count {
        let take = (count - idx).min(TILE_ELEMS);
        let tile_bits = take * (k as usize);
        let full_bytes = tile_bits >> 3;
        let rem_bits = (tile_bits & 7) as u32;
        let tile_bytes = full_bytes + usize::from(rem_bits != 0);
        if full_bytes > 0 {
            reader.read_unaligned_bytes(&mut tile_buf[..full_bytes])?;
        }
        if rem_bits > 0 {
            let tail = reader.read_bits(rem_bits)? as u8;
            tile_buf[full_bytes] = tail << (8 - rem_bits);
        }
        let _ = batch_int::unpack_kbit_u16_uninit(
            &tile_buf[..tile_bytes],
            0,
            k,
            &mut out_uninit[idx..idx + take],
        )?;
        idx += take;
    }
    // SAFETY: Every element `0..count` of `out_uninit` has been initialized by `unpack_kbit_u16_uninit`.
    Ok(unsafe {
        core::slice::from_raw_parts_mut(out_uninit.as_mut_ptr().cast::<u16>(), count)
    })
}

/// Outlined multi-tile UPER `u16` batch encoder (`lb == 0`, `total_bits > 512`).
#[inline(never)]
fn encode_batch_u16_large_zero_lb(
    writer: &mut BitWriter<'_>,
    values: &[u16],
    k: u32,
) -> Result<(), CodecError> {
    const TILE_ELEMS: usize = 128;
    let mut tile_buf = [0u8; TILE_ELEMS * 2];
    let mut idx = 0usize;
    while idx < values.len() {
        let take = (values.len() - idx).min(TILE_ELEMS);
        let tile_bits = take * (k as usize);
        let tile_bytes = tile_bits.div_ceil(8);
        tile_buf[tile_bytes - 1] = 0;
        batch_int::pack_kbit_u16(&values[idx..idx + take], k, &mut tile_buf[..tile_bytes], 0)?;
        write_raw_bits_from_bytes(writer, &tile_buf[..tile_bytes], tile_bits)?;
        idx += take;
    }
    Ok(())
}

/// Outlined UPER `u16` batch encoder when `lb != 0`.
#[inline(never)]
fn encode_batch_u16_shifted_lb(
    writer: &mut BitWriter<'_>,
    values: &[u16],
    lb: u16,
    k: u32,
) -> Result<(), CodecError> {
    const TILE_ELEMS: usize = 128;
    let mut tile_buf = [0u8; TILE_ELEMS * 2];
    let mut offsets = [0u16; TILE_ELEMS];
    let mut idx = 0usize;
    while idx < values.len() {
        let take = (values.len() - idx).min(TILE_ELEMS);
        let tile_bits = take * (k as usize);
        let tile_bytes = tile_bits.div_ceil(8);
        for i in 0..take {
            offsets[i] = values[idx + i].wrapping_sub(lb);
        }
        tile_buf[tile_bytes - 1] = 0;
        batch_int::pack_kbit_u16(&offsets[..take], k, &mut tile_buf[..tile_bytes], 0)?;
        write_raw_bits_from_bytes(writer, &tile_buf[..tile_bytes], tile_bits)?;
        idx += take;
    }
    Ok(())
}

/// Internal helper: decodes `count` packed UPER constrained `u16` offsets with pre-validated
/// `range in 1..=65536` and adds `lb_bits` (`wrapping_add`) in-place inside `arena`.
fn decode_batch_u16_unchecked<'a>(
    reader: &mut BitReader<'a>,
    arena: &mut BumpArena<'a>,
    count: usize,
    lb_bits: u16,
    range: u32,
) -> Result<&'a [u16], CodecError> {
    if count == 0 {
        return Ok(&[]);
    }
    if range == 1 {
        let out = arena.alloc_slice_with(count, |_| Ok(lb_bits))?;
        return Ok(out);
    }

    let k = uper_bit_width(range as u64);
    let total_bits = count
        .checked_mul(k as usize)
        .ok_or(CodecError::UnexpectedEof)?;
    if total_bits > reader.remaining_bits() {
        return Err(CodecError::UnexpectedEof);
    }

    // Allocate uninitialized `u16` slice once in `arena` (zero `memset`!).
    let byte_len = count.checked_mul(2).ok_or(CodecError::ArenaOom)?;
    let raw_ptr = arena.alloc_raw(byte_len, core::mem::align_of::<u16>())?;
    // SAFETY: `alloc_raw` returned a non-null, 2-byte aligned, disjoint region of `count * 2`
    // writable bytes valid for `'a`. Forming `&'a mut [MaybeUninit<u16>]` requires no pre-zeroing.
    let out_uninit: &'a mut [core::mem::MaybeUninit<u16>] = unsafe {
        core::slice::from_raw_parts_mut(raw_ptr.cast::<core::mem::MaybeUninit<u16>>(), count)
    };

    let out: &'a mut [u16] = if reader.is_octet_aligned() && (total_bits & 7) == 0 {
        // Zero-copy straight from input buffer into SIMD unpack kernel!
        let raw = reader.read_aligned_bytes(total_bits >> 3)?;
        batch_int::unpack_kbit_u16_uninit(raw, 0, k, out_uninit)?
    } else if total_bits <= 64 * 8 {
        // Single-tile fast path (<= 64B, e.g. 32x10b = 40B, 32x12b = 48B, 32x16b = 64B):
        // constant 64-byte stack buffer avoids `memset@PLT` completely!
        let mut small = [0u8; 64];
        let full_bytes = total_bits >> 3;
        let rem_bits = (total_bits & 7) as u32;
        let tile_bytes = full_bytes + usize::from(rem_bits != 0);
        if full_bytes > 0 {
            reader.read_unaligned_bytes(&mut small[..full_bytes])?;
        }
        if rem_bits > 0 {
            let tail = reader.read_bits(rem_bits)? as u8;
            small[full_bytes] = tail << (8 - rem_bits);
        }
        batch_int::unpack_kbit_u16_uninit(&small[..tile_bytes], 0, k, out_uninit)?
    } else {
        decode_batch_u16_unaligned_large(reader, out_uninit, k)?
    };

    // Branchless auto-vectorizable range validation if `range` is not an exact power of 2.
    if (range & (range - 1)) != 0 {
        let max_off = (range - 1) as u16;
        let mut max_seen = 0u16;
        for &v in out.iter() {
            max_seen = max_seen.max(v);
        }
        if max_seen > max_off {
            return Err(CodecError::InvalidConstraint);
        }
    }
    if lb_bits != 0 {
        for v in out.iter_mut() {
            *v = v.wrapping_add(lb_bits);
        }
    }
    Ok(out)
}

/// Internal helper: validates `values` via modular `wrapping_sub(lb_bits) < range` (sound for both
/// pre-validated unsigned `u16` and signed `i16` domains) and packs them via 6-ISA `batch_int`.
fn encode_batch_u16_unchecked(
    writer: &mut BitWriter<'_>,
    values: &[u16],
    lb_bits: u16,
    range: u32,
) -> Result<(), CodecError> {
    if values.is_empty() {
        return Ok(());
    }

    // Branchless auto-vectorizable range validation (`lb <= v <= lb + range - 1`).
    if range == 65536 {
        // Full 16-bit domain (`u16` 0..=65535 or `i16` -32768..=32767): all values are valid.
    } else if lb_bits == 0 && (range & (range - 1)) == 0 {
        let mut acc = 0u16;
        for &v in values {
            acc |= v;
        }
        if (acc as u32) >= range {
            return Err(CodecError::InvalidConstraint);
        }
    } else {
        let limit = (range - 1) as u16;
        let mut max_off = 0u16;
        for &v in values {
            max_off = max_off.max(v.wrapping_sub(lb_bits));
        }
        if max_off > limit {
            return Err(CodecError::InvalidConstraint);
        }
    }

    if range == 1 {
        return Ok(());
    }

    let k = uper_bit_width(range as u64);
    if lb_bits != 0 {
        return encode_batch_u16_shifted_lb(writer, values, lb_bits, k);
    }

    let total_bits = values.len() * (k as usize);
    if total_bits <= 64 * 8 {
        let mut small = [0u8; 64];
        let tile_bytes = total_bits.div_ceil(8);
        batch_int::pack_kbit_u16(values, k, &mut small[..tile_bytes], 0)?;
        write_raw_bits_from_bytes(writer, &small[..tile_bytes], total_bits)
    } else {
        encode_batch_u16_large_zero_lb(writer, values, k)
    }
}

/// Decodes `count` packed UPER constrained integers in `[lb ..= lb + range - 1]` (`range <= 65536`)
/// directly via `vasn_simd::ops::batch_int::unpack_kbit_u16_uninit` into `arena` and adds `lb`.
///
/// Designed for 3GPP LTE/NR RRC `SEQUENCE (SIZE(1..N)) OF INTEGER (lb..ub)` lists (e.g.,
/// `PCI-Range`, `PRB-Id`, `MeasObjectNR` cell lists).
pub fn decode_batch_constrained_u16<'a>(
    reader: &mut BitReader<'a>,
    arena: &mut BumpArena<'a>,
    count: usize,
    lb: u16,
    range: u32,
) -> Result<&'a [u16], CodecError> {
    if range == 0 || range > 65536 {
        return Err(CodecError::InvalidConstraint);
    }
    if (lb as u32) + (range - 1) > u16::MAX as u32 {
        return Err(CodecError::InvalidConstraint);
    }
    decode_batch_u16_unchecked(reader, arena, count, lb, range)
}

/// Encodes `values` as packed UPER constrained integers in `[lb ..= lb + range - 1]`
/// (`range <= 65536`) directly via `vasn_simd::ops::batch_int::pack_kbit_u16` after subtracting `lb`.
pub fn encode_batch_constrained_u16(
    writer: &mut BitWriter<'_>,
    values: &[u16],
    lb: u16,
    range: u32,
) -> Result<(), CodecError> {
    if range == 0 || range > 65536 {
        return Err(CodecError::InvalidConstraint);
    }
    if (lb as u32) + (range - 1) > u16::MAX as u32 {
        return Err(CodecError::InvalidConstraint);
    }
    encode_batch_u16_unchecked(writer, values, lb, range)
}

/// Decodes `count` packed UPER constrained signed `i16` integers in `[lb ..= lb + range - 1]`
/// (`range <= 65536`) directly via `vasn_simd::ops::batch_int::unpack_kbit_u16_uninit` into `arena`.
pub fn decode_batch_constrained_i16<'a>(
    reader: &mut BitReader<'a>,
    arena: &mut BumpArena<'a>,
    count: usize,
    lb: i16,
    range: u32,
) -> Result<&'a [i16], CodecError> {
    if range == 0 || range > 65536 {
        return Err(CodecError::InvalidConstraint);
    }
    if (lb as i32) + ((range - 1) as i32) > i16::MAX as i32 {
        return Err(CodecError::InvalidConstraint);
    }
    let raw = decode_batch_u16_unchecked(reader, arena, count, lb as u16, range)?;
    // SAFETY: `u16` and `i16` have identical size (`2`) and alignment (`2`), and every 16-bit
    // pattern is a valid `i16` (two's-complement `wrapping_add(lb as u16)` yields exact `lb + off`).
    Ok(unsafe { core::slice::from_raw_parts(raw.as_ptr().cast::<i16>(), raw.len()) })
}

/// Encodes `values` as packed UPER constrained signed `i16` integers in `[lb ..= lb + range - 1]`
/// (`range <= 65536`) directly via `vasn_simd::ops::batch_int::pack_kbit_u16`.
pub fn encode_batch_constrained_i16(
    writer: &mut BitWriter<'_>,
    values: &[i16],
    lb: i16,
    range: u32,
) -> Result<(), CodecError> {
    if range == 0 || range > 65536 {
        return Err(CodecError::InvalidConstraint);
    }
    if (lb as i32) + ((range - 1) as i32) > i16::MAX as i32 {
        return Err(CodecError::InvalidConstraint);
    }
    // SAFETY: `i16` and `u16` have identical size (`2`) and alignment (`2`); because
    // `lb + (range - 1) <= i16::MAX`, modular `(v as u16).wrapping_sub(lb as u16) <= range - 1`
    // is equivalent to `lb <= v <= lb + range - 1`.
    let raw = unsafe { core::slice::from_raw_parts(values.as_ptr().cast::<u16>(), values.len()) };
    encode_batch_u16_unchecked(writer, raw, lb as u16, range)
}

/// Outlined multi-tile unaligned UPER `u8` batch decoder (`k <= 7`, `total_bits > 512`).
#[inline(never)]
fn decode_batch_u8_unaligned_large(
    reader: &mut BitReader<'_>,
    out: &mut [u8],
    k: u32,
) -> Result<(), CodecError> {
    const TILE_ELEMS: usize = 256; // 256 * k bits is ALWAYS a multiple of 8 and <= 224 bytes.
    let mut tile_buf = [0u8; TILE_ELEMS];
    let count = out.len();
    let mut idx = 0usize;
    while idx < count {
        let take = (count - idx).min(TILE_ELEMS);
        let tile_bits = take * (k as usize);
        let full_bytes = tile_bits >> 3;
        let rem_bits = (tile_bits & 7) as u32;
        let tile_bytes = full_bytes + usize::from(rem_bits != 0);
        if full_bytes > 0 {
            reader.read_unaligned_bytes(&mut tile_buf[..full_bytes])?;
        }
        if rem_bits > 0 {
            let tail = reader.read_bits(rem_bits)? as u8;
            tile_buf[full_bytes] = tail << (8 - rem_bits);
        }
        batch_int::unpack_kbit_u8(&tile_buf[..tile_bytes], 0, k, &mut out[idx..idx + take])?;
        idx += take;
    }
    Ok(())
}

/// Outlined multi-tile UPER `u8` batch encoder (`lb == 0`, `k <= 7`, `total_bits > 512`).
#[inline(never)]
fn encode_batch_u8_large_zero_lb(
    writer: &mut BitWriter<'_>,
    values: &[u8],
    k: u32,
) -> Result<(), CodecError> {
    const TILE_ELEMS: usize = 256;
    let mut tile_buf = [0u8; TILE_ELEMS];
    let mut idx = 0usize;
    while idx < values.len() {
        let take = (values.len() - idx).min(TILE_ELEMS);
        let tile_bits = take * (k as usize);
        let tile_bytes = tile_bits.div_ceil(8);
        tile_buf[tile_bytes - 1] = 0;
        batch_int::pack_kbit_u8(&values[idx..idx + take], k, &mut tile_buf[..tile_bytes], 0)?;
        write_raw_bits_from_bytes(writer, &tile_buf[..tile_bytes], tile_bits)?;
        idx += take;
    }
    Ok(())
}

/// Outlined UPER `u8` batch encoder when `lb != 0`.
#[inline(never)]
fn encode_batch_u8_shifted_lb(
    writer: &mut BitWriter<'_>,
    values: &[u8],
    lb: u8,
    k: u32,
) -> Result<(), CodecError> {
    const TILE_ELEMS: usize = 256;
    let mut tile_buf = [0u8; TILE_ELEMS];
    let mut offsets = [0u8; TILE_ELEMS];
    let mut idx = 0usize;
    while idx < values.len() {
        let take = (values.len() - idx).min(TILE_ELEMS);
        let tile_bits = take * (k as usize);
        let tile_bytes = tile_bits.div_ceil(8);
        for i in 0..take {
            offsets[i] = values[idx + i].wrapping_sub(lb);
        }
        if k == 8 {
            writer.write_unaligned_bytes(&offsets[..take])?;
        } else {
            tile_buf[tile_bytes - 1] = 0;
            batch_int::pack_kbit_u8(&offsets[..take], k, &mut tile_buf[..tile_bytes], 0)?;
            write_raw_bits_from_bytes(writer, &tile_buf[..tile_bytes], tile_bits)?;
        }
        idx += take;
    }
    Ok(())
}

// ===========================================================================
// 11b. Batch BOOLEAN (`SEQUENCE OF BOOLEAN` & 1-field `bool` wrapper structs)
// ===========================================================================

/// Decodes `count` packed UPER 1-bit `BOOLEAN` values directly into a `BumpArena` byte slice
/// where every byte is strictly `0u8` or `1u8` using 6-ISA `vasn_simd::ops::bit_bool`
/// (zero stack staging buffers, zero unaligned byte-copy glue).
#[inline]
pub fn decode_batch_bool_bytes<'a>(
    reader: &mut BitReader<'a>,
    arena: &mut BumpArena<'a>,
    count: usize,
) -> Result<&'a [u8], CodecError> {
    if count == 0 {
        return Ok(&[]);
    }
    if count > reader.remaining_bits() {
        return Err(CodecError::UnexpectedEof);
    }
    let ptr = arena.alloc_raw(count, 1)?;
    let mut off = 0usize;
    while off + 64 <= count {
        let bits = reader.read_bits(64)?;
        // SAFETY: `off + 64 <= count`, so `ptr.add(off)` is valid for 64 writable bytes.
        unsafe {
            bit_bool::unpack_bits_to_u8(bits, ptr.add(off), 64);
        }
        off += 64;
    }
    let rem = count - off;
    if rem > 0 {
        let bits = reader.read_bits(rem as u32)?;
        // SAFETY: `off + rem == count`, so `ptr.add(off)` is valid for `rem` writable bytes.
        unsafe {
            bit_bool::unpack_bits_to_u8(bits, ptr.add(off), rem);
        }
    }
    // SAFETY: All `count` bytes at `ptr` were initialized to `0u8` or `1u8` in `arena` (`'a`).
    Ok(unsafe { core::slice::from_raw_parts(ptr, count) })
}

/// Encodes `values` (`0u8` -> bit 0, non-zero -> bit 1) as packed UPER 1-bit `BOOLEAN` values
/// using 6-ISA `vasn_simd::ops::bit_bool`.
#[inline]
pub fn encode_batch_bool_bytes(
    writer: &mut BitWriter<'_>,
    values: &[u8],
) -> Result<(), CodecError> {
    let count = values.len();
    if count == 0 {
        return Ok(());
    }
    let ptr = values.as_ptr();
    let mut off = 0usize;
    while off + 64 <= count {
        // SAFETY: `off + 64 <= count`, so `ptr.add(off)` is valid for 64 readable bytes.
        let bits = unsafe { bit_bool::pack_u8_to_bits(ptr.add(off), 64) };
        writer.write_bits(bits, 64)?;
        off += 64;
    }
    let rem = count - off;
    if rem > 0 {
        // SAFETY: `off + rem == count`, so `ptr.add(off)` is valid for `rem` readable bytes.
        let bits = unsafe { bit_bool::pack_u8_to_bits(ptr.add(off), rem) };
        writer.write_bits(bits, rem as u32)?;
    }
    Ok(())
}

/// Decodes `count` packed UPER `BOOLEAN` values into `&'a [bool]` via 6-ISA `bit_bool`.
#[inline]
pub fn decode_batch_bool<'a>(
    reader: &mut BitReader<'a>,
    arena: &mut BumpArena<'a>,
    count: usize,
) -> Result<&'a [bool], CodecError> {
    let raw = decode_batch_bool_bytes(reader, arena, count)?;
    // SAFETY: `bool` has `size_of == 1`, `align_of == 1`, and `decode_batch_bool_bytes` strictly
    // initializes every byte to `0u8` (`false`) or `1u8` (`true`).
    Ok(unsafe { core::slice::from_raw_parts(raw.as_ptr().cast::<bool>(), raw.len()) })
}

/// Encodes a slice of `bool` values as packed UPER 1-bit `BOOLEAN`s via 6-ISA `bit_bool`.
#[inline]
pub fn encode_batch_bool(writer: &mut BitWriter<'_>, values: &[bool]) -> Result<(), CodecError> {
    // SAFETY: `bool` has identical size (`1`) and alignment (`1`) to `u8`, initialized to `0`/`1`.
    let raw = unsafe { core::slice::from_raw_parts(values.as_ptr().cast::<u8>(), values.len()) };
    encode_batch_bool_bytes(writer, raw)
}

/// Decodes `count` packed UPER `BOOLEAN` values directly into a slice of transparent 1-field
/// `#[repr(C)]` `bool` wrapper structs `T` (e.g., LTE `InterFreqBandInfo`).
///
/// # Safety
/// `T` MUST be a `#[repr(C)]` struct of `size_of::<T>() == 1` and `align_of::<T>() == 1` whose
/// sole field is `bool` (so every byte `0u8` or `1u8` is a valid initialized `T`).
#[inline]
pub unsafe fn decode_batch_bool_transparent<'a, T>(
    reader: &mut BitReader<'a>,
    arena: &mut BumpArena<'a>,
    count: usize,
) -> Result<&'a [T], CodecError> {
    debug_assert_eq!(core::mem::size_of::<T>(), 1);
    debug_assert_eq!(core::mem::align_of::<T>(), 1);
    let raw = decode_batch_bool_bytes(reader, arena, count)?;
    // SAFETY: Caller guarantees `T` is layout-identical to `bool` (`size=1, align=1`, valid for `0|1`).
    Ok(unsafe { core::slice::from_raw_parts(raw.as_ptr().cast::<T>(), raw.len()) })
}

/// Encodes a slice of transparent 1-field `#[repr(C)]` `bool` wrapper structs `T` as packed UPER
/// 1-bit `BOOLEAN`s via 6-ISA `bit_bool`.
///
/// # Safety
/// `T` MUST be a `#[repr(C)]` struct of `size_of::<T>() == 1` and `align_of::<T>() == 1` whose
/// sole field is `bool` (initialized to `0u8` or `1u8`).
#[inline]
pub unsafe fn encode_batch_bool_transparent<T>(
    writer: &mut BitWriter<'_>,
    values: &[T],
) -> Result<(), CodecError> {
    debug_assert_eq!(core::mem::size_of::<T>(), 1);
    debug_assert_eq!(core::mem::align_of::<T>(), 1);
    // SAFETY: Caller guarantees `T` is layout-identical to `bool` (`size=1, align=1`).
    let raw = unsafe { core::slice::from_raw_parts(values.as_ptr().cast::<u8>(), values.len()) };
    encode_batch_bool_bytes(writer, raw)
}

/// Internal helper: decodes `count` packed UPER constrained `u8` offsets with pre-validated
/// `range in 1..=256` and adds `lb_bits` (`wrapping_add`) in-place inside `arena`.
fn decode_batch_u8_unchecked<'a>(
    reader: &mut BitReader<'a>,
    arena: &mut BumpArena<'a>,
    count: usize,
    lb_bits: u8,
    range: u16,
) -> Result<&'a [u8], CodecError> {
    if count == 0 {
        return Ok(&[]);
    }
    if range == 1 {
        let out = arena.alloc_bytes(count, 1)?;
        out.fill(lb_bits);
        return Ok(out);
    }

    let k = uper_bit_width(range as u64);
    let total_bits = count
        .checked_mul(k as usize)
        .ok_or(CodecError::UnexpectedEof)?;
    if total_bits > reader.remaining_bits() {
        return Err(CodecError::UnexpectedEof);
    }

    // Zero-copy fast path for full-byte `INTEGER (0..255)` when octet-aligned!
    if lb_bits == 0 && range == 256 && reader.is_octet_aligned() {
        return reader.read_aligned_bytes(count);
    }

    let out = arena.alloc_bytes(count, 1)?;

    if k == 8 {
        reader.read_unaligned_bytes(out)?;
    } else if reader.is_octet_aligned() && (total_bits & 7) == 0 {
        let raw = reader.read_aligned_bytes(total_bits >> 3)?;
        batch_int::unpack_kbit_u8(raw, 0, k, out)?;
    } else if total_bits <= 64 * 8 {
        let mut small = [0u8; 64];
        let full_bytes = total_bits >> 3;
        let rem_bits = (total_bits & 7) as u32;
        let tile_bytes = full_bytes + usize::from(rem_bits != 0);
        if full_bytes > 0 {
            reader.read_unaligned_bytes(&mut small[..full_bytes])?;
        }
        if rem_bits > 0 {
            let tail = reader.read_bits(rem_bits)? as u8;
            small[full_bytes] = tail << (8 - rem_bits);
        }
        batch_int::unpack_kbit_u8(&small[..tile_bytes], 0, k, out)?;
    } else {
        decode_batch_u8_unaligned_large(reader, out, k)?;
    }

    if (range & (range - 1)) != 0 {
        let max_off = (range - 1) as u8;
        let mut max_seen = 0u8;
        for &v in out.iter() {
            max_seen = max_seen.max(v);
        }
        if max_seen > max_off {
            return Err(CodecError::InvalidConstraint);
        }
    }
    if lb_bits != 0 {
        for v in out.iter_mut() {
            *v = v.wrapping_add(lb_bits);
        }
    }
    Ok(out)
}

/// Internal helper: validates `values` via modular `wrapping_sub(lb_bits) < range` (sound for both
/// pre-validated unsigned `u8` and signed `i8` domains) and packs them via 6-ISA `batch_int`.
fn encode_batch_u8_unchecked(
    writer: &mut BitWriter<'_>,
    values: &[u8],
    lb_bits: u8,
    range: u16,
) -> Result<(), CodecError> {
    if values.is_empty() {
        return Ok(());
    }

    if lb_bits == 0 && range == 256 {
        return writer.write_unaligned_bytes(values);
    } else if range == 256 {
        // Full 8-bit domain (`i8` -128..=127): all values are valid; shifted encoding follows.
    } else if lb_bits == 0 && (range & (range - 1)) == 0 {
        let mut acc = 0u8;
        for &v in values {
            acc |= v;
        }
        if (acc as u16) >= range {
            return Err(CodecError::InvalidConstraint);
        }
    } else {
        let limit = (range - 1) as u8;
        let mut max_off = 0u8;
        for &v in values {
            max_off = max_off.max(v.wrapping_sub(lb_bits));
        }
        if max_off > limit {
            return Err(CodecError::InvalidConstraint);
        }
    }

    if range == 1 {
        return Ok(());
    }

    let k = uper_bit_width(range as u64);
    if lb_bits != 0 {
        return encode_batch_u8_shifted_lb(writer, values, lb_bits, k);
    }
    if k == 8 {
        return writer.write_unaligned_bytes(values);
    }

    let total_bits = values.len() * (k as usize);
    if total_bits <= 64 * 8 {
        let mut small = [0u8; 64];
        let tile_bytes = total_bits.div_ceil(8);
        batch_int::pack_kbit_u8(values, k, &mut small[..tile_bytes], 0)?;
        write_raw_bits_from_bytes(writer, &small[..tile_bytes], total_bits)
    } else {
        encode_batch_u8_large_zero_lb(writer, values, k)
    }
}

/// Decodes `count` packed UPER constrained `u8` integers in `[lb ..= lb + range - 1]`
/// (`range <= 256`, `k in 1..=8`) directly via `vasn_simd::ops::batch_int::unpack_kbit_u8` into
/// `arena` and adds `lb`.
///
/// Zero-copy borrows from the input buffer when `lb == 0 && range == 256` and `reader` is
/// octet-aligned.
pub fn decode_batch_constrained_u8<'a>(
    reader: &mut BitReader<'a>,
    arena: &mut BumpArena<'a>,
    count: usize,
    lb: u8,
    range: u16,
) -> Result<&'a [u8], CodecError> {
    if range == 0 || range > 256 {
        return Err(CodecError::InvalidConstraint);
    }
    if (lb as u16) + (range - 1) > u8::MAX as u16 {
        return Err(CodecError::InvalidConstraint);
    }
    decode_batch_u8_unchecked(reader, arena, count, lb, range)
}

/// Encodes `values` as packed UPER constrained `u8` integers in `[lb ..= lb + range - 1]`
/// (`range <= 256`, `k in 1..=8`) directly via `vasn_simd::ops::batch_int::pack_kbit_u8` after
/// subtracting `lb`.
pub fn encode_batch_constrained_u8(
    writer: &mut BitWriter<'_>,
    values: &[u8],
    lb: u8,
    range: u16,
) -> Result<(), CodecError> {
    if range == 0 || range > 256 {
        return Err(CodecError::InvalidConstraint);
    }
    if (lb as u16) + (range - 1) > u8::MAX as u16 {
        return Err(CodecError::InvalidConstraint);
    }
    encode_batch_u8_unchecked(writer, values, lb, range)
}

/// Decodes `count` packed UPER constrained signed `i8` integers in `[lb ..= lb + range - 1]`
/// (`range <= 256`, `k in 1..=8`) directly via `vasn_simd::ops::batch_int::unpack_kbit_u8` into `arena`.
pub fn decode_batch_constrained_i8<'a>(
    reader: &mut BitReader<'a>,
    arena: &mut BumpArena<'a>,
    count: usize,
    lb: i8,
    range: u16,
) -> Result<&'a [i8], CodecError> {
    if range == 0 || range > 256 {
        return Err(CodecError::InvalidConstraint);
    }
    if (lb as i32) + ((range - 1) as i32) > i8::MAX as i32 {
        return Err(CodecError::InvalidConstraint);
    }
    let raw = decode_batch_u8_unchecked(reader, arena, count, lb as u8, range)?;
    // SAFETY: `u8` and `i8` have identical size (`1`) and alignment (`1`), and every byte pattern
    // is a valid `i8` (two's-complement `wrapping_add(lb as u8)` yields exact `lb + off`).
    Ok(unsafe { core::slice::from_raw_parts(raw.as_ptr().cast::<i8>(), raw.len()) })
}

/// Encodes `values` as packed UPER constrained signed `i8` integers in `[lb ..= lb + range - 1]`
/// (`range <= 256`, `k in 1..=8`) directly via `vasn_simd::ops::batch_int::pack_kbit_u8`.
pub fn encode_batch_constrained_i8(
    writer: &mut BitWriter<'_>,
    values: &[i8],
    lb: i8,
    range: u16,
) -> Result<(), CodecError> {
    if range == 0 || range > 256 {
        return Err(CodecError::InvalidConstraint);
    }
    if (lb as i32) + ((range - 1) as i32) > i8::MAX as i32 {
        return Err(CodecError::InvalidConstraint);
    }
    // SAFETY: `i8` and `u8` have identical size (`1`) and alignment (`1`); because
    // `lb + (range - 1) <= i8::MAX`, modular `(v as u8).wrapping_sub(lb as u8) <= range - 1`
    // is equivalent to `lb <= v <= lb + range - 1`.
    let raw = unsafe { core::slice::from_raw_parts(values.as_ptr().cast::<u8>(), values.len()) };
    encode_batch_u8_unchecked(writer, raw, lb as u8, range)
}

/// Drop guard ensuring any elements `0..initialized` written into an arena-allocated raw buffer
/// are dropped cleanly if `decode_elem` returns `Err` or unwinds mid-batch.
///
/// Compiles to a zero-cost no-op whenever `!core::mem::needs_drop::<T>()`.
struct SliceInitGuard<T> {
    ptr: *mut T,
    initialized: usize,
}

impl<T> Drop for SliceInitGuard<T> {
    #[inline]
    fn drop(&mut self) {
        if core::mem::needs_drop::<T>() && self.initialized > 0 {
            // SAFETY: Elements `0..self.initialized` were initialized via `ptr::write`
            // and have not yet been handed out to the caller.
            unsafe {
                let slice = core::ptr::slice_from_raw_parts_mut(self.ptr, self.initialized);
                core::ptr::drop_in_place(slice);
            }
        }
    }
}

/// Decodes `count` fixed-width `STRIDE_BITS`-bit (`1..=64`) elements from `reader` directly
/// into `arena` as `&'a [T]`, invoking `decode_elem(window_u64)` where `window_u64` holds
/// the element's `STRIDE_BITS` MSB-first bits right-aligned in the lowest `STRIDE_BITS` bits
/// (identical to `reader.read_bits(STRIDE_BITS as u32)`).
///
/// Performs ONE upfront bounds check (`count * STRIDE_BITS`), ONE upfront arena allocation,
/// and SIMD-accelerated bulk unaligned bit-shifting / `batch_int` k-bit unpacking:
/// - When `STRIDE_BITS` is 4, 8, 10, 12, or 16: leverages 6-ISA `vasn_simd::ops::batch_int::unpack_kbit_u16_uninit`
///   (tiles of 64 elements into `[MaybeUninit<u16>; 64]`), zero per-element `BitReader` refills.
/// - For general `1 <= STRIDE_BITS <= 64`: tiles through `BitReader::read_unaligned_bytes`
///   (6-ISA `vasn_simd::ops::bit_copy::copy_bits_unaligned`) when unaligned or direct zero-copy
///   slice when byte-aligned, extracting each `u64` window via unaligned big-endian loads and
///   `vasn_simd::ops::bit_window::load_window_be` with zero per-element bounds checks.
#[inline]
pub fn decode_batch_fixed_struct<'a, T, const STRIDE_BITS: usize, F>(
    reader: &mut BitReader<'a>,
    arena: &mut BumpArena<'a>,
    count: usize,
    mut decode_elem: F,
) -> Result<&'a [T], CodecError>
where
    F: FnMut(u64) -> Result<T, CodecError>,
{
    if STRIDE_BITS == 0 || STRIDE_BITS > 64 {
        return Err(CodecError::InvalidConstraint);
    }
    if count == 0 {
        return Ok(&[]);
    }

    let total_bits = count
        .checked_mul(STRIDE_BITS)
        .ok_or(CodecError::UnexpectedEof)?;
    if total_bits > reader.remaining_bits() {
        return Err(CodecError::UnexpectedEof);
    }

    if count == 1 {
        let win = reader.read_bits(STRIDE_BITS as u32)?;
        let elem = decode_elem(win)?;
        return arena.alloc_one(elem).map(|slot| core::slice::from_ref(&*slot));
    }

    let elem_size = core::mem::size_of::<T>();
    let byte_len = count.checked_mul(elem_size).ok_or(CodecError::ArenaOom)?;
    let raw_ptr: *mut T = if byte_len == 0 {
        core::ptr::NonNull::<T>::dangling().as_ptr()
    } else {
        arena
            .alloc_raw(byte_len, core::mem::align_of::<T>())?
            .cast::<T>()
    };

    let mut guard = SliceInitGuard {
        ptr: raw_ptr,
        initialized: 0,
    };

    if matches!(STRIDE_BITS, 4 | 8 | 10 | 12 | 16) {
        const TILE_ELEMS: usize = 64; // 64 * k bits is ALWAYS a multiple of 8 and <= 128 bytes.
        let mut unpacked = [const { core::mem::MaybeUninit::<u16>::uninit() }; TILE_ELEMS];

        if reader.is_octet_aligned() && (total_bits & 7) == 0 {
            let raw = reader.read_aligned_bytes(total_bits >> 3)?;
            let mut idx = 0usize;
            while idx < count {
                let take = (count - idx).min(TILE_ELEMS);
                let byte_off = (idx * STRIDE_BITS) >> 3;
                let vals = batch_int::unpack_kbit_u16_uninit(
                    &raw[byte_off..],
                    0,
                    STRIDE_BITS as u32,
                    &mut unpacked[..take],
                )?;
                for &v in vals.iter() {
                    let elem = decode_elem(v as u64)?;
                    // SAFETY: `guard.initialized < count` and `guard.ptr` points to `count`
                    // properly aligned writable slots (or a dangling aligned ZST pointer).
                    unsafe {
                        guard.ptr.add(guard.initialized).write(elem);
                    }
                    guard.initialized += 1;
                }
                idx += take;
            }
        } else {
            let mut tile_buf = [0u8; 128];
            let mut idx = 0usize;
            while idx < count {
                let take = (count - idx).min(TILE_ELEMS);
                let tile_bits = take * STRIDE_BITS;
                let full_bytes = tile_bits >> 3;
                let rem_bits = (tile_bits & 7) as u32;
                let tile_bytes = full_bytes + usize::from(rem_bits != 0);
                if full_bytes > 0 {
                    reader.read_unaligned_bytes(&mut tile_buf[..full_bytes])?;
                }
                if rem_bits > 0 {
                    let tail = reader.read_bits(rem_bits)? as u8;
                    tile_buf[full_bytes] = tail << (8 - rem_bits);
                }
                let vals = batch_int::unpack_kbit_u16_uninit(
                    &tile_buf[..tile_bytes],
                    0,
                    STRIDE_BITS as u32,
                    &mut unpacked[..take],
                )?;
                for &v in vals.iter() {
                    let elem = decode_elem(v as u64)?;
                    // SAFETY: `guard.initialized < count` and `guard.ptr` points to `count`
                    // properly aligned writable slots (or a dangling aligned ZST pointer).
                    unsafe {
                        guard.ptr.add(guard.initialized).write(elem);
                    }
                    guard.initialized += 1;
                }
                idx += take;
            }
        }
    } else {
        let rshift = 64usize.saturating_sub(STRIDE_BITS) as u32;

        if reader.is_octet_aligned() && (total_bits & 7) == 0 {
            let raw = reader.read_aligned_bytes(total_bits >> 3)?;
            if STRIDE_BITS == 64 {
                for i in 0..count {
                    // SAFETY: `raw.len() == count * 8`, so `i * 8 + 8 <= raw.len()`.
                    let win = u64::from_be(unsafe {
                        core::ptr::read_unaligned(raw.as_ptr().add(i * 8).cast::<u64>())
                    });
                    let elem = decode_elem(win)?;
                    // SAFETY: `guard.initialized < count`.
                    unsafe {
                        guard.ptr.add(guard.initialized).write(elem);
                    }
                    guard.initialized += 1;
                }
            } else if (STRIDE_BITS & 7) == 0 {
                let stride_bytes = STRIDE_BITS >> 3;
                let mut byte_idx = 0usize;
                while guard.initialized < count && byte_idx + 8 <= raw.len() {
                    // SAFETY: `byte_idx + 8 <= raw.len()`.
                    let word = u64::from_be(unsafe {
                        core::ptr::read_unaligned(raw.as_ptr().add(byte_idx).cast::<u64>())
                    });
                    let elem = decode_elem(word >> rshift)?;
                    // SAFETY: `guard.initialized < count`.
                    unsafe {
                        guard.ptr.add(guard.initialized).write(elem);
                    }
                    guard.initialized += 1;
                    byte_idx += stride_bytes;
                }
                while guard.initialized < count {
                    let win = bit_window::load_window_be(raw, byte_idx << 3) >> rshift;
                    let elem = decode_elem(win)?;
                    // SAFETY: `guard.initialized < count`.
                    unsafe {
                        guard.ptr.add(guard.initialized).write(elem);
                    }
                    guard.initialized += 1;
                    byte_idx += stride_bytes;
                }
            } else if STRIDE_BITS <= 57 {
                let mut bit_off = 0usize;
                while guard.initialized < count && (bit_off >> 3) + 8 <= raw.len() {
                    let byte_idx = bit_off >> 3;
                    let rem = (bit_off & 7) as u32;
                    // SAFETY: `byte_idx + 8 <= raw.len()`, and `rem + STRIDE_BITS <= 7 + 57 = 64`.
                    let word = u64::from_be(unsafe {
                        core::ptr::read_unaligned(raw.as_ptr().add(byte_idx).cast::<u64>())
                    });
                    let elem = decode_elem((word << rem) >> rshift)?;
                    // SAFETY: `guard.initialized < count`.
                    unsafe {
                        guard.ptr.add(guard.initialized).write(elem);
                    }
                    guard.initialized += 1;
                    bit_off += STRIDE_BITS;
                }
                while guard.initialized < count {
                    let win = bit_window::load_window_be(raw, bit_off) >> rshift;
                    let elem = decode_elem(win)?;
                    // SAFETY: `guard.initialized < count`.
                    unsafe {
                        guard.ptr.add(guard.initialized).write(elem);
                    }
                    guard.initialized += 1;
                    bit_off += STRIDE_BITS;
                }
            } else {
                let mut bit_off = 0usize;
                while guard.initialized < count && (bit_off >> 3) + 9 <= raw.len() {
                    let byte_idx = bit_off >> 3;
                    let rem = (bit_off & 7) as u32;
                    // SAFETY: `byte_idx + 9 <= raw.len()`, so both the 8-byte read and byte `+ 8`
                    // are strictly in bounds.
                    let (word, next) = unsafe {
                        let w = u64::from_be(core::ptr::read_unaligned(
                            raw.as_ptr().add(byte_idx).cast::<u64>(),
                        ));
                        let n = *raw.get_unchecked(byte_idx + 8) as u64;
                        (w, n)
                    };
                    let win = ((word << rem) | (next >> (8 - rem))) >> rshift;
                    let elem = decode_elem(win)?;
                    // SAFETY: `guard.initialized < count`.
                    unsafe {
                        guard.ptr.add(guard.initialized).write(elem);
                    }
                    guard.initialized += 1;
                    bit_off += STRIDE_BITS;
                }
                while guard.initialized < count {
                    let win = bit_window::load_window_be(raw, bit_off) >> rshift;
                    let elem = decode_elem(win)?;
                    // SAFETY: `guard.initialized < count`.
                    unsafe {
                        guard.ptr.add(guard.initialized).write(elem);
                    }
                    guard.initialized += 1;
                    bit_off += STRIDE_BITS;
                }
            }
        } else {
            // Multiple of 8 elements per tile so non-final tiles are always exact whole bytes
            // and never exceed 128 data bytes (+ 8 trailing slack bytes = 136 bytes total).
            let tile_elems: usize = if STRIDE_BITS <= 16 {
                64
            } else if STRIDE_BITS <= 32 {
                32
            } else {
                16
            };
            let mut tile_buf = [0u8; 136];

            while guard.initialized < count {
                let take = (count - guard.initialized).min(tile_elems);
                let tile_bits = take * STRIDE_BITS;
                let full_bytes = tile_bits >> 3;
                let rem_bits = (tile_bits & 7) as u32;
                if full_bytes > 0 {
                    reader.read_unaligned_bytes(&mut tile_buf[..full_bytes])?;
                }
                if rem_bits > 0 {
                    let tail = reader.read_bits(rem_bits)? as u8;
                    tile_buf[full_bytes] = tail << (8 - rem_bits);
                }

                if STRIDE_BITS == 64 {
                    for i in 0..take {
                        // SAFETY: `take <= 16`, so `i * 8 + 8 <= 128 < tile_buf.len()`.
                        let win = u64::from_be(unsafe {
                            core::ptr::read_unaligned(tile_buf.as_ptr().add(i * 8).cast::<u64>())
                        });
                        let elem = decode_elem(win)?;
                        // SAFETY: `guard.initialized < count`.
                        unsafe {
                            guard.ptr.add(guard.initialized).write(elem);
                        }
                        guard.initialized += 1;
                    }
                } else if (STRIDE_BITS & 7) == 0 {
                    let stride_bytes = STRIDE_BITS >> 3;
                    let mut byte_idx = 0usize;
                    for _ in 0..take {
                        // SAFETY: `byte_idx <= tile_bytes - 1 <= 127`, so `byte_idx + 8 <= 135 < 136`.
                        let word = u64::from_be(unsafe {
                            core::ptr::read_unaligned(
                                tile_buf.as_ptr().add(byte_idx).cast::<u64>(),
                            )
                        });
                        let elem = decode_elem(word >> rshift)?;
                        // SAFETY: `guard.initialized < count`.
                        unsafe {
                            guard.ptr.add(guard.initialized).write(elem);
                        }
                        guard.initialized += 1;
                        byte_idx += stride_bytes;
                    }
                } else if STRIDE_BITS <= 57 {
                    let mut bit_off = 0usize;
                    for _ in 0..take {
                        let byte_idx = bit_off >> 3;
                        let rem = (bit_off & 7) as u32;
                        // SAFETY: `bit_off < tile_bits <= 1024`, so `byte_idx <= 127` and
                        // `byte_idx + 8 <= 135 < 136`; `rem + STRIDE_BITS <= 7 + 57 = 64`.
                        let word = u64::from_be(unsafe {
                            core::ptr::read_unaligned(
                                tile_buf.as_ptr().add(byte_idx).cast::<u64>(),
                            )
                        });
                        let elem = decode_elem((word << rem) >> rshift)?;
                        // SAFETY: `guard.initialized < count`.
                        unsafe {
                            guard.ptr.add(guard.initialized).write(elem);
                        }
                        guard.initialized += 1;
                        bit_off += STRIDE_BITS;
                    }
                } else {
                    let mut bit_off = 0usize;
                    for _ in 0..take {
                        let byte_idx = bit_off >> 3;
                        let rem = (bit_off & 7) as u32;
                        // SAFETY: `bit_off < tile_bits <= 1024`, so `byte_idx <= 127` and
                        // `byte_idx + 8 <= 135 < 136 == tile_buf.len()`.
                        let (word, next) = unsafe {
                            let w = u64::from_be(core::ptr::read_unaligned(
                                tile_buf.as_ptr().add(byte_idx).cast::<u64>(),
                            ));
                            let n = *tile_buf.get_unchecked(byte_idx + 8) as u64;
                            (w, n)
                        };
                        let win = ((word << rem) | (next >> (8 - rem))) >> rshift;
                        let elem = decode_elem(win)?;
                        // SAFETY: `guard.initialized < count`.
                        unsafe {
                            guard.ptr.add(guard.initialized).write(elem);
                        }
                        guard.initialized += 1;
                        bit_off += STRIDE_BITS;
                    }
                }
            }
        }
    }

    debug_assert_eq!(guard.initialized, count);
    core::mem::forget(guard);
    // SAFETY: All `count` elements at `raw_ptr` have been initialized and belong exclusively to `'a`.
    Ok(unsafe { core::slice::from_raw_parts(raw_ptr, count) })
}

/// Encodes `values` where each element produces a `STRIDE_BITS`-bit (`1..=64`) right-aligned
/// `u64` bit-window via `encode_elem(&T) -> Result<u64, CodecError>`.
///
/// Performs upfront overflow validation, packs in fixed stack tiles via:
/// - 6-ISA `vasn_simd::ops::batch_int::pack_kbit_u16` when `STRIDE_BITS` is 4, 8, 10, 12, or 16,
/// - branchless big-endian unaligned word stores when `STRIDE_BITS` is a multiple of 8 (`24..=64`), or
/// - a fast 64-bit MSB-first bit-accumulator into a stack byte tile for general `1 <= STRIDE_BITS <= 64`.
///
/// Flushes each tile via `BitWriter::write_unaligned_bytes` (6-ISA `bit_copy` SIMD) plus
/// `BitWriter::write_bits` for any final `< 8` tail bits.
#[inline]
pub fn encode_batch_fixed_struct<T, const STRIDE_BITS: usize, F>(
    writer: &mut BitWriter<'_>,
    values: &[T],
    mut encode_elem: F,
) -> Result<(), CodecError>
where
    F: FnMut(&T) -> Result<u64, CodecError>,
{
    if STRIDE_BITS == 0 || STRIDE_BITS > 64 {
        return Err(CodecError::InvalidConstraint);
    }
    if values.is_empty() {
        return Ok(());
    }
    let _total_bits = values
        .len()
        .checked_mul(STRIDE_BITS)
        .ok_or(CodecError::BufferTooSmall)?;

    if values.len() == 1 {
        let win = encode_elem(&values[0])?;
        return writer.write_bits(win, STRIDE_BITS as u32);
    }

    if matches!(STRIDE_BITS, 4 | 8 | 10 | 12 | 16) {
        const TILE_ELEMS: usize = 64; // 64 * k bits is ALWAYS a multiple of 8 and <= 128 bytes.
        let mut vals = [const { core::mem::MaybeUninit::<u16>::uninit() }; TILE_ELEMS];
        let mut tile_buf = [0u8; 128];
        let mut idx = 0usize;

        while idx < values.len() {
            let take = (values.len() - idx).min(TILE_ELEMS);
            for (slot, v) in vals[..take].iter_mut().zip(&values[idx..idx + take]) {
                slot.write(encode_elem(v)? as u16);
            }
            // SAFETY: `vals[0..take]` were all initialized in the loop above.
            let vals_init =
                unsafe { core::slice::from_raw_parts(vals.as_ptr().cast::<u16>(), take) };
            let tile_bits = take * STRIDE_BITS;
            let tile_bytes = tile_bits.div_ceil(8);
            tile_buf[tile_bytes - 1] = 0;
            batch_int::pack_kbit_u16(
                vals_init,
                STRIDE_BITS as u32,
                &mut tile_buf[..tile_bytes],
                0,
            )?;
            write_raw_bits_from_bytes(writer, &tile_buf[..tile_bytes], tile_bits)?;
            idx += take;
        }
        return Ok(());
    }

    if (STRIDE_BITS & 7) == 0 {
        let tile_elems: usize = if STRIDE_BITS <= 32 { 32 } else { 16 };
        let stride_bytes = STRIDE_BITS >> 3;
        let lshift = 64usize.saturating_sub(STRIDE_BITS) as u32;
        // 128 max data bytes + 8 slack bytes so overlapping 8-byte BE stores stay in bounds.
        let mut tile_buf = [0u8; 136];
        let mut idx = 0usize;

        while idx < values.len() {
            let take = (values.len() - idx).min(tile_elems);
            let mut byte_pos = 0usize;
            for v in &values[idx..idx + take] {
                let word = (encode_elem(v)? << lshift).to_be();
                // SAFETY: `byte_pos <= (tile_elems - 1) * stride_bytes <= 128 - stride_bytes`,
                // so `byte_pos + 8 <= 133 <= 136 == tile_buf.len()`.
                unsafe {
                    core::ptr::write_unaligned(
                        tile_buf.as_mut_ptr().add(byte_pos).cast::<u64>(),
                        word,
                    );
                }
                byte_pos += stride_bytes;
            }
            writer.write_unaligned_bytes(&tile_buf[..byte_pos])?;
            idx += take;
        }
        return Ok(());
    }

    let tile_elems: usize = if STRIDE_BITS <= 16 {
        64
    } else if STRIDE_BITS <= 32 {
        32
    } else {
        16
    };
    let mask: u64 = if STRIDE_BITS >= 64 {
        u64::MAX
    } else {
        (1u64 << (STRIDE_BITS & 63)) - 1
    };
    let n = STRIDE_BITS as u32;
    let mut tile_buf = [0u8; 128];
    let mut idx = 0usize;

    while idx < values.len() {
        let take = (values.len() - idx).min(tile_elems);
        let mut acc: u64 = 0;
        let mut bits_used: u32 = 0;
        let mut byte_pos: usize = 0;

        for v in &values[idx..idx + take] {
            let masked = encode_elem(v)? & mask;
            let space = 64 - bits_used;
            if n < space {
                acc |= masked << (space - n);
                bits_used += n;
            } else {
                let overflow = n - space;
                let word = acc | (masked >> overflow);
                // SAFETY: Every full 64-bit flush satisfies `(byte_pos + 8) * 8 <= tile_bits <= 1024`,
                // so `byte_pos + 8 <= 128 == tile_buf.len()`.
                unsafe {
                    core::ptr::write_unaligned(
                        tile_buf.as_mut_ptr().add(byte_pos).cast::<u64>(),
                        word.to_be(),
                    );
                }
                byte_pos += 8;
                if overflow == 0 {
                    acc = 0;
                    bits_used = 0;
                } else {
                    acc = masked << (64 - overflow);
                    bits_used = overflow;
                }
            }
        }
        if bits_used > 0 {
            // SAFETY: `byte_pos` is a multiple of 8 with `byte_pos * 8 + bits_used <= 1024`
            // and `bits_used >= 1`, so `byte_pos <= 120` and `byte_pos + 8 <= 128 == tile_buf.len()`.
            unsafe {
                core::ptr::write_unaligned(
                    tile_buf.as_mut_ptr().add(byte_pos).cast::<u64>(),
                    acc.to_be(),
                );
            }
        }
        let tile_bits = take * STRIDE_BITS;
        let tile_bytes = tile_bits.div_ceil(8);
        write_raw_bits_from_bytes(writer, &tile_buf[..tile_bytes], tile_bits)?;
        idx += take;
    }
    Ok(())
}

/// Decodes `count` variable-width small `SEQUENCE`/`SET` elements (`MIN_BITS..=MAX_BITS` fast-path
/// wire bits per element, `1 <= MIN_BITS <= MAX_BITS <= 56`) directly into `arena`, reusing the
/// caller's live register window `(buf, left)` without an upfront `snapshot_window()` or trailing
/// `commit_window()`.
///
/// Pre-validates `count * MIN_BITS` using a register-only fast path (`min_total_bits <= left`)
/// before consulting `reader.remaining_bits_in_window(*left)` and bumping `arena`.
///
/// # Safety
/// `decode_elem` must fully initialize the `*mut T` slot it receives whenever it returns `Ok(())`.
#[inline(always)]
pub unsafe fn decode_reg_window_struct_slice_in_window<
    'a,
    T,
    const MAX_BITS: i32,
    const MIN_BITS: usize,
    F,
>(
    reader: &mut BitReader<'a>,
    arena: &mut BumpArena<'a>,
    count: usize,
    buf: &mut u64,
    left: &mut i32,
    mut decode_elem: F,
) -> Result<&'a [T], CodecError>
where
    F: FnMut(
        &mut BitReader<'a>,
        &mut BumpArena<'a>,
        *mut T,
        &mut u64,
        &mut i32,
    ) -> Result<(), CodecError>,
{
    debug_assert!((1..=56).contains(&MAX_BITS) && MIN_BITS >= 1 && MIN_BITS <= MAX_BITS as usize);
    if count == 0 {
        return Ok(&[]);
    }
    let min_total_bits = count
        .checked_mul(MIN_BITS)
        .ok_or(CodecError::UnexpectedEof)?;
    let mut b = *buf;
    let mut l = *left;
    if (min_total_bits > (isize::MAX as usize) || (min_total_bits as i64) > (l as i64))
        && (l < 0 || min_total_bits > reader.remaining_bits_in_window(l))
    {
        return Err(CodecError::UnexpectedEof);
    }
    let elem_size = core::mem::size_of::<T>();
    let total_size = count.checked_mul(elem_size).ok_or(CodecError::ArenaOom)?;
    let align = core::mem::align_of::<T>();
    let raw = if total_size == 0 {
        core::ptr::NonNull::<T>::dangling().as_ptr()
    } else {
        arena.alloc_raw(total_size, align)?.cast::<T>()
    };
    let mut guard = SliceInitGuard {
        ptr: raw,
        initialized: 0,
    };

    for i in 0..count {
        if l < MAX_BITS {
            if l < 0 {
                return Err(CodecError::UnexpectedEof);
            }
            reader.commit_window(b, l as u32);
            reader.refill_window_slow();
            let (nb, nl) = reader.snapshot_window();
            b = nb;
            l = nl as i32;
        }
        // SAFETY: `alloc_raw` reserved `count` aligned slots for `T` strictly before subsequent
        // `decode_elem` bumps, and `i < count`.
        let slot = unsafe { raw.add(i) };
        decode_elem(reader, arena, slot, &mut b, &mut l)?;
        guard.initialized = i + 1;
    }
    if l < 0 {
        return Err(CodecError::UnexpectedEof);
    }
    *buf = b;
    *left = l;
    core::mem::forget(guard);
    // SAFETY: Caller contract guarantees every slot `0..count` was initialized by `decode_elem`.
    Ok(unsafe { core::slice::from_raw_parts(raw, count) })
}

/// Decodes `count` variable-width small `SEQUENCE`/`SET` elements (`MIN_BITS..=MAX_BITS` fast-path
/// wire bits per element, `1 <= MIN_BITS <= MAX_BITS <= 56`) directly into `arena` while hoisting
/// `reader`'s `(bit_buf, bits_left)` accumulator into local registers across the loop.
///
/// Pre-validates `count * MIN_BITS <= reader.remaining_bits()` before bumping `arena` so truncated
/// inputs with large length determinants fail immediately without over-allocating.
///
/// # Safety
/// `decode_elem` must fully initialize the `*mut T` slot it receives whenever it returns `Ok(())`.
#[inline]
pub unsafe fn decode_reg_window_struct_slice<'a, T, const MAX_BITS: i32, const MIN_BITS: usize, F>(
    reader: &mut BitReader<'a>,
    arena: &mut BumpArena<'a>,
    count: usize,
    decode_elem: F,
) -> Result<&'a [T], CodecError>
where
    F: FnMut(
        &mut BitReader<'a>,
        &mut BumpArena<'a>,
        *mut T,
        &mut u64,
        &mut i32,
    ) -> Result<(), CodecError>,
{
    debug_assert!((1..=56).contains(&MAX_BITS) && MIN_BITS >= 1 && MIN_BITS <= MAX_BITS as usize);
    if count == 0 {
        return Ok(&[]);
    }
    let (mut buf, left_u) = reader.snapshot_window();
    let mut left = left_u as i32;
    // SAFETY: Caller contract guarantees `decode_elem` initializes every slot on `Ok(())`.
    let slice = unsafe {
        decode_reg_window_struct_slice_in_window::<T, MAX_BITS, MIN_BITS, F>(
            reader,
            arena,
            count,
            &mut buf,
            &mut left,
            decode_elem,
        )?
    };
    reader.commit_window(buf, left as u32);
    Ok(slice)
}

/// Encodes `values` (small variable-width `SEQUENCE`/`SET` elements, `<= MAX_BITS <= 32` fast-path
/// wire bits per element) reusing caller's live 64-bit bit accumulator `(acc_w, acc_n)` without a
/// forced trailing flush.
///
/// Caller invariant: `*acc_n <= 63`. When `!values.is_empty() && *acc_n > 63 - MAX_BITS`, flushes
/// upfront so every element starts with `*acc_n <= 63 - MAX_BITS`.
#[inline(always)]
pub fn encode_reg_window_struct_slice_in_window<T, const MAX_BITS: u32, F>(
    writer: &mut BitWriter<'_>,
    predictor: &mut OpenTypeLenPredictor,
    values: &[T],
    acc_w: &mut u64,
    acc_n: &mut u32,
    mut encode_elem: F,
) -> Result<(), CodecError>
where
    F: FnMut(
        &T,
        &mut BitWriter<'_>,
        &mut OpenTypeLenPredictor,
        &mut u64,
        &mut u32,
    ) -> Result<(), CodecError>,
{
    debug_assert!((1..=32).contains(&MAX_BITS) && *acc_n <= 63);
    let flush_at = 63 - MAX_BITS;
    let mut w = *acc_w;
    let mut n = *acc_n;
    if !values.is_empty() && n > flush_at {
        writer.write_bits_flush_cold(w, n)?;
        w = 0;
        n = 0;
    }
    for item in values {
        encode_elem(item, writer, predictor, &mut w, &mut n)?;
        if n > flush_at {
            writer.write_bits_flush_cold(w, n)?;
            w = 0;
            n = 0;
        }
    }
    *acc_w = w;
    *acc_n = n;
    Ok(())
}

/// Encodes `values` (small variable-width `SEQUENCE`/`SET` elements, `<= MAX_BITS <= 32` fast-path
/// wire bits per element) using a loop-local 64-bit bit accumulator `(acc_w, acc_n)` seeded with
/// any caller-provided leading bits (e.g., struct header + list length determinant, satisfying
/// `acc_n <= 63 - MAX_BITS`).
#[inline]
pub fn encode_reg_window_struct_slice<T, const MAX_BITS: u32, F>(
    writer: &mut BitWriter<'_>,
    predictor: &mut OpenTypeLenPredictor,
    values: &[T],
    mut acc_w: u64,
    mut acc_n: u32,
    encode_elem: F,
) -> Result<(), CodecError>
where
    F: FnMut(
        &T,
        &mut BitWriter<'_>,
        &mut OpenTypeLenPredictor,
        &mut u64,
        &mut u32,
    ) -> Result<(), CodecError>,
{
    debug_assert!((1..=32).contains(&MAX_BITS) && acc_n <= 63 - MAX_BITS);
    encode_reg_window_struct_slice_in_window::<T, MAX_BITS, F>(
        writer,
        predictor,
        values,
        &mut acc_w,
        &mut acc_n,
        encode_elem,
    )?;
    if acc_n != 0 {
        writer.write_bits(acc_w, acc_n)?;
    }
    Ok(())
}

/// Two-scalar (16-byte `ScalarPair`) return value for out-of-line register-window container
/// decoders (`T::__decode_in_window`).
///
/// Guarantees a 2-register return (`rax:rdx` on x86-64, `x0:x1` on aarch64) with zero `sret`
/// stack traffic across the outer container loop boundary:
/// - `Ok(buf, left)`: `tag_left = (left as u32) as i64` (sign bit 0, `>= 0`; preserves negative
///   `left` bits in the low 32 bits).
/// - `Err(err)`: `tag_left = i64::MIN | (err.into_u8() as i64)` (sign bit 1, `< 0`).
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
#[repr(C)]
pub struct RegWinDecodeState {
    /// Active MSB-aligned 64-bit register window (`0` on error).
    pub buf: u64,
    /// Non-negative low-32-bit `left: i32` on success, or `i64::MIN | err_code` on error.
    pub tag_left: i64,
}

const _: () = assert!(core::mem::size_of::<RegWinDecodeState>() == 16);

impl RegWinDecodeState {
    /// Constructs a successful register-window return carrying `(buf, left)`.
    #[inline(always)]
    pub const fn ok(buf: u64, left: i32) -> Self {
        Self {
            buf,
            tag_left: (left as u32) as i64,
        }
    }

    /// Constructs an error return carrying `err` in the sign-bit-tagged `tag_left` lane.
    #[inline(always)]
    pub const fn err(err: CodecError) -> Self {
        Self {
            buf: 0,
            tag_left: i64::MIN | (err.into_u8() as i64),
        }
    }

    /// Converts a `Result<(u64, i32), CodecError>` into [`RegWinDecodeState`].
    #[inline(always)]
    pub const fn from_result(res: Result<(u64, i32), CodecError>) -> Self {
        match res {
            Ok((buf, left)) => Self::ok(buf, left),
            Err(e) => Self::err(e),
        }
    }

    /// Returns `true` when this state carries a [`CodecError`].
    #[inline(always)]
    pub const fn is_err(self) -> bool {
        self.tag_left < 0
    }

    /// Extracts the `left: i32` window counter (valid when `!self.is_err()`).
    #[inline(always)]
    pub const fn left(self) -> i32 {
        self.tag_left as i32
    }

    /// Extracts the [`CodecError`] (valid when `self.is_err()`).
    #[inline(always)]
    pub const fn unwrap_err(self) -> CodecError {
        CodecError::from_u8(self.tag_left as u8)
    }

    /// Converts back into `Result<(u64, i32), CodecError>`.
    #[inline(always)]
    pub const fn into_result(self) -> Result<(u64, i32), CodecError> {
        if self.is_err() {
            Err(self.unwrap_err())
        } else {
            Ok((self.buf, self.left()))
        }
    }
}

/// Decodes `count` register-window container `SEQUENCE`/`SET` elements (`>= MIN_BITS` guaranteed
/// wire bits per element) directly into `arena`, hoisting `reader.snapshot_window()` /
/// `commit_window()` outside the outer loop so consecutive container elements and their nested
/// `RegWindowStruct` lists share one continuous `(buf, left)` register window passed in registers.
///
/// Kept `#[inline]` because `T::__decode_in_window` itself is `#[inline(never)]`: each container
/// body exists once in `.text` while avoiding double-frame overhead on short outer lists.
///
/// # Safety
/// `decode_elem` must fully initialize the `&mut MaybeUninit<T>` slot whenever it returns a
/// non-error [`RegWinDecodeState`].
#[inline]
pub unsafe fn decode_reg_window_container_slice<'a, T, const MIN_BITS: usize, F>(
    reader: &mut BitReader<'a>,
    arena: &mut BumpArena<'a>,
    count: usize,
    mut decode_elem: F,
) -> Result<&'a [T], CodecError>
where
    F: FnMut(
        &mut BitReader<'a>,
        &mut BumpArena<'a>,
        &mut core::mem::MaybeUninit<T>,
        u64,
        i32,
    ) -> RegWinDecodeState,
{
    debug_assert!(MIN_BITS >= 1);
    if count == 0 {
        return Ok(&[]);
    }
    let min_total_bits = count
        .checked_mul(MIN_BITS)
        .ok_or(CodecError::UnexpectedEof)?;
    if min_total_bits > reader.remaining_bits() {
        return Err(CodecError::UnexpectedEof);
    }
    let elem_size = core::mem::size_of::<T>();
    let total_size = count.checked_mul(elem_size).ok_or(CodecError::ArenaOom)?;
    let align = core::mem::align_of::<T>();
    let raw = if total_size == 0 {
        core::ptr::NonNull::<T>::dangling().as_ptr()
    } else {
        arena.alloc_raw(total_size, align)?.cast::<T>()
    };
    let mut guard = SliceInitGuard {
        ptr: raw,
        initialized: 0,
    };

    let (mut buf, left_u) = reader.snapshot_window();
    let mut left = left_u as i32;
    let mut cur = raw;
    // SAFETY: `alloc_raw` reserved `count` contiguous elements starting at `raw`.
    let end = unsafe { raw.add(count) };
    while cur < end {
        // SAFETY: `cur < end` points to an aligned, exclusive, uninitialized `T` slot.
        let slot = unsafe { &mut *cur.cast::<core::mem::MaybeUninit<T>>() };
        let st = decode_elem(reader, arena, slot, buf, left);
        if st.is_err() {
            return Err(st.unwrap_err());
        }
        buf = st.buf;
        left = st.left();
        guard.initialized += 1;
        // SAFETY: `cur < end`, so `cur.add(1) <= end` stays within the allocated slice.
        cur = unsafe { cur.add(1) };
    }
    if left < 0 {
        return Err(CodecError::UnexpectedEof);
    }
    reader.commit_window(buf, left as u32);
    core::mem::forget(guard);
    // SAFETY: Caller contract guarantees every slot `0..count` was initialized by `decode_elem`.
    Ok(unsafe { core::slice::from_raw_parts(raw, count) })
}

/// Encodes `values` (register-window container `SEQUENCE`/`SET` elements) using a hoisted
/// loop-local 64-bit bit accumulator `(acc_w, acc_n)` seeded with any caller-provided leading bits
/// (`acc_n <= 63`, e.g., list length determinant), performing one final `writer.write_bits` flush.
///
/// Marked `#[inline(never)]` so each container type `T` monomorphizes at most one outer slice loop
/// in `.text` when callers pass the container's `fn` item `T::__encode_in_window`.
#[inline(never)]
pub fn encode_reg_window_container_slice<T, F>(
    writer: &mut BitWriter<'_>,
    predictor: &mut OpenTypeLenPredictor,
    values: &[T],
    mut acc_w: u64,
    mut acc_n: u32,
    mut encode_elem: F,
) -> Result<(), CodecError>
where
    F: FnMut(
        &T,
        &mut BitWriter<'_>,
        &mut OpenTypeLenPredictor,
        &mut u64,
        &mut u32,
    ) -> Result<(), CodecError>,
{
    debug_assert!(acc_n <= 63);
    for item in values {
        encode_elem(item, writer, predictor, &mut acc_w, &mut acc_n)?;
    }
    if acc_n != 0 {
        writer.write_bits(acc_w, acc_n)?;
    }
    Ok(())
}

// ===========================================================================
// 8. Restricted Character Strings (X.691 §30.5 & §30.6)
// ===========================================================================

/// Internal helper: reads `char_count` packed characters of `kind` into `dst[..char_count]`
/// using `vasn_simd::ops::char_str`.
fn decode_known_multiplier_chars(
    reader: &mut BitReader<'_>,
    kind: KnownMultiplierKind,
    dst: &mut [u8],
) -> Result<(), CodecError> {
    let n = dst.len();
    if n == 0 {
        return Ok(());
    }
    match kind {
        KnownMultiplierKind::Numeric => {
            const TILE_CHARS: usize = 256; // 256 * 4 bits = 128 exact bytes
            let mut packed = [0u8; TILE_CHARS / 2];
            let mut off = 0usize;
            while off < n {
                let take = (n - off).min(TILE_CHARS);
                let bits = take * 4;
                let full_bytes = bits >> 3;
                let rem_bits = (bits & 7) as u32;
                if full_bytes > 0 {
                    reader.read_unaligned_bytes(&mut packed[..full_bytes])?;
                }
                if rem_bits > 0 {
                    let rem = reader.read_bits(rem_bits)? as u8;
                    packed[full_bytes] = rem << (8 - rem_bits);
                }
                let in_bytes = take.div_ceil(2);
                char_str::unpack_numeric_4bit(&packed[..in_bytes], take, &mut dst[off..off + take])?;
                off += take;
            }
            Ok(())
        }
        KnownMultiplierKind::Printable
        | KnownMultiplierKind::Visible
        | KnownMultiplierKind::Ia5 => {
            const TILE_CHARS: usize = 256; // 256 * 7 bits = 224 exact bytes
            let mut packed = [0u8; (TILE_CHARS * 7) / 8];
            let mut off = 0usize;
            while off < n {
                let take = (n - off).min(TILE_CHARS);
                let bits = take * 7;
                let full_bytes = bits >> 3;
                let rem_bits = (bits & 7) as u32;
                if full_bytes > 0 {
                    reader.read_unaligned_bytes(&mut packed[..full_bytes])?;
                }
                if rem_bits > 0 {
                    let rem = reader.read_bits(rem_bits)? as u8;
                    packed[full_bytes] = rem << (8 - rem_bits);
                }
                let in_bytes = bits.div_ceil(8);
                char_str::unpack_7bit(&packed[..in_bytes], take, &mut dst[off..off + take])?;
                off += take;
            }
            if !kind.validate(dst) {
                return Err(CodecError::InvalidCharacter);
            }
            Ok(())
        }
    }
}

/// Internal helper: encodes `chars` of `kind` into `writer` using `vasn_simd::ops::char_str`.
fn encode_known_multiplier_chars(
    writer: &mut BitWriter<'_>,
    kind: KnownMultiplierKind,
    chars: &[u8],
) -> Result<(), CodecError> {
    let n = chars.len();
    if n == 0 {
        return Ok(());
    }
    if !kind.validate(chars) {
        return Err(CodecError::InvalidCharacter);
    }
    match kind {
        KnownMultiplierKind::Numeric => {
            const TILE_CHARS: usize = 256;
            let mut packed = [0u8; TILE_CHARS / 2];
            let mut off = 0usize;
            while off < n {
                let take = (n - off).min(TILE_CHARS);
                let out_bytes =
                    char_str::pack_numeric_4bit(&chars[off..off + take], &mut packed)?;
                write_raw_bits_from_bytes(writer, &packed[..out_bytes], take * 4)?;
                off += take;
            }
            Ok(())
        }
        KnownMultiplierKind::Printable
        | KnownMultiplierKind::Visible
        | KnownMultiplierKind::Ia5 => {
            const TILE_CHARS: usize = 256;
            let mut packed = [0u8; (TILE_CHARS * 7) / 8];
            let mut off = 0usize;
            while off < n {
                let take = (n - off).min(TILE_CHARS);
                let out_bytes = char_str::pack_7bit(&chars[off..off + take], &mut packed)?;
                write_raw_bits_from_bytes(writer, &packed[..out_bytes], take * 7)?;
                off += take;
            }
            Ok(())
        }
    }
}

/// Internal helper: decodes an unconstrained (possibly fragmented) known-multiplier character string.
fn decode_known_multiplier_unconstrained<'a>(
    reader: &mut BitReader<'a>,
    arena: &mut BumpArena<'a>,
    kind: KnownMultiplierKind,
) -> Result<&'a str, CodecError> {
    let b_u = kind.uper_bit_width() as usize;
    match decode_length_unconstrained(reader)? {
        LengthDeterminant::Complete(n) => {
            if n == 0 {
                return Ok("");
            }
            let total_bits = n.checked_mul(b_u).ok_or(CodecError::UnexpectedEof)?;
            if total_bits > reader.remaining_bits() {
                return Err(CodecError::UnexpectedEof);
            }
            let dst = arena.alloc_bytes(n, 1)?;
            decode_known_multiplier_chars(reader, kind, dst)?;
            core::str::from_utf8(dst).map_err(|_| CodecError::InvalidCharacter)
        }
        LengthDeterminant::Fragment(first_chunk) => {
            decode_known_multiplier_fragmented_cold(reader, arena, kind, first_chunk)
        }
    }
}

/// Cold path: two-pass zero-heap reassembly of a fragmented known-multiplier character string.
#[cold]
#[inline(never)]
fn decode_known_multiplier_fragmented_cold<'a>(
    reader: &mut BitReader<'a>,
    arena: &mut BumpArena<'a>,
    kind: KnownMultiplierKind,
    first_chunk: usize,
) -> Result<&'a str, CodecError> {
    let b_u = kind.uper_bit_width() as usize;
    let mut scan = reader.clone();
    let mut total_chars = first_chunk;
    scan.skip_bits(first_chunk.checked_mul(b_u).ok_or(CodecError::UnexpectedEof)?)?;
    loop {
        match decode_length_unconstrained(&mut scan)? {
            LengthDeterminant::Complete(tail) => {
                total_chars = total_chars
                    .checked_add(tail)
                    .ok_or(CodecError::CapacityExceeded)?;
                scan.skip_bits(tail.checked_mul(b_u).ok_or(CodecError::UnexpectedEof)?)?;
                break;
            }
            LengthDeterminant::Fragment(chunk) => {
                total_chars = total_chars
                    .checked_add(chunk)
                    .ok_or(CodecError::CapacityExceeded)?;
                scan.skip_bits(chunk.checked_mul(b_u).ok_or(CodecError::UnexpectedEof)?)?;
            }
        }
    }

    let dst = arena.alloc_bytes(total_chars, 1)?;
    let mut off = first_chunk;
    decode_known_multiplier_chars(reader, kind, &mut dst[..off])?;
    loop {
        match decode_length_unconstrained(reader)? {
            LengthDeterminant::Complete(tail) => {
                if tail > 0 {
                    decode_known_multiplier_chars(reader, kind, &mut dst[off..off + tail])?;
                }
                break;
            }
            LengthDeterminant::Fragment(chunk) => {
                decode_known_multiplier_chars(reader, kind, &mut dst[off..off + chunk])?;
                off += chunk;
            }
        }
    }
    core::str::from_utf8(dst).map_err(|_| CodecError::InvalidCharacter)
}

/// Decodes a UPER known-multiplier restricted character string (`NumericString`,
/// `PrintableString`, `VisibleString`, `IA5String`) using minimal `b_U = ceil(log2 |A|)`
/// per X.691 §30.5.2 and `vasn_simd::ops::char_str`.
pub fn decode_known_multiplier_string<'a>(
    reader: &mut BitReader<'a>,
    arena: &mut BumpArena<'a>,
    kind: KnownMultiplierKind,
    lb: usize,
    ub: Option<usize>,
    extensible: bool,
) -> Result<&'a str, CodecError> {
    if extensible && reader.read_bit()? {
        return decode_known_multiplier_unconstrained(reader, arena, kind);
    }
    match ub {
        Some(0) => Ok(""),
        Some(u) if u < 65536 => {
            if lb > u {
                return Err(CodecError::InvalidConstraint);
            }
            let char_count = if lb == u {
                u
            } else {
                decode_length_constrained(reader, lb, u)?
            };
            if char_count == 0 {
                return Ok("");
            }
            let total_bits = char_count
                .checked_mul(kind.uper_bit_width() as usize)
                .ok_or(CodecError::UnexpectedEof)?;
            if total_bits > reader.remaining_bits() {
                return Err(CodecError::UnexpectedEof);
            }
            let dst = arena.alloc_bytes(char_count, 1)?;
            decode_known_multiplier_chars(reader, kind, dst)?;
            core::str::from_utf8(dst).map_err(|_| CodecError::InvalidCharacter)
        }
        _ => decode_known_multiplier_unconstrained(reader, arena, kind),
    }
}

/// Encodes a UPER known-multiplier restricted character string (`NumericString`,
/// `PrintableString`, `VisibleString`, `IA5String`) using minimal `b_U = ceil(log2 |A|)`
/// per X.691 §30.5.2 and `vasn_simd::ops::char_str`.
pub fn encode_known_multiplier_string(
    writer: &mut BitWriter<'_>,
    kind: KnownMultiplierKind,
    s: &str,
    lb: usize,
    ub: Option<usize>,
    extensible: bool,
) -> Result<(), CodecError> {
    if let Some(u) = ub {
        if lb > u {
            return Err(CodecError::InvalidConstraint);
        }
    }
    let bytes = s.as_bytes();
    if !kind.validate(bytes) {
        return Err(CodecError::InvalidCharacter);
    }
    let len = bytes.len();
    let in_root = match ub {
        Some(u) => len >= lb && len <= u,
        None => len >= lb,
    };
    if extensible {
        if in_root {
            writer.write_bit(false)?;
        } else {
            writer.write_bit(true)?;
            return encode_known_multiplier_unconstrained(writer, kind, bytes);
        }
    } else if !in_root {
        return Err(CodecError::InvalidConstraint);
    }

    match ub {
        Some(0) => Ok(()),
        Some(u) if u < 65536 => {
            if lb < u {
                encode_length_constrained(writer, lb, u, len)?;
            }
            encode_known_multiplier_chars(writer, kind, bytes)
        }
        _ => encode_known_multiplier_unconstrained(writer, kind, bytes),
    }
}

/// Internal helper: encodes an unconstrained (possibly fragmented) known-multiplier character string.
fn encode_known_multiplier_unconstrained(
    writer: &mut BitWriter<'_>,
    kind: KnownMultiplierKind,
    bytes: &[u8],
) -> Result<(), CodecError> {
    let mut off = 0usize;
    loop {
        match encode_length_unconstrained(writer, bytes.len() - off)? {
            LengthDeterminant::Complete(tail) => {
                if tail > 0 {
                    encode_known_multiplier_chars(writer, kind, &bytes[off..off + tail])?;
                }
                return Ok(());
            }
            LengthDeterminant::Fragment(chunk) => {
                encode_known_multiplier_chars(writer, kind, &bytes[off..off + chunk])?;
                off += chunk;
            }
        }
    }
}

/// Decodes a UPER known-multiplier ASCII string constrained by a custom `FROM(...)`
/// [`AlphabetEntry`] (X.691 §30.5.2–§30.5.4).
pub fn decode_custom_alphabet_string<'a>(
    reader: &mut BitReader<'a>,
    arena: &mut BumpArena<'a>,
    alphabet: &AlphabetEntry,
    chars: &[u32],
    lb: usize,
    ub: Option<usize>,
    extensible: bool,
) -> Result<&'a str, CodecError> {
    if chars.len() != alphabet.char_count as usize || alphabet.char_count == 0 {
        return Err(CodecError::InvalidConstraint);
    }
    let b_u = alphabet.uper_bits as u32;
    if b_u > 32 {
        return Err(CodecError::InvalidConstraint);
    }
    let compacted = alphabet.is_uper_compacted();

    let is_ext = extensible && reader.read_bit()?;
    let char_count = if is_ext {
        match decode_length_unconstrained(reader)? {
            LengthDeterminant::Complete(n) => n,
            LengthDeterminant::Fragment(_) => return Err(CodecError::InvalidFragmentation),
        }
    } else {
        match ub {
            Some(0) => return Ok(""),
            Some(u) if u < 65536 => {
                if lb > u {
                    return Err(CodecError::InvalidConstraint);
                }
                if lb == u {
                    u
                } else {
                    decode_length_constrained(reader, lb, u)?
                }
            }
            _ => match decode_length_unconstrained(reader)? {
                LengthDeterminant::Complete(n) => n,
                LengthDeterminant::Fragment(_) => return Err(CodecError::InvalidFragmentation),
            },
        }
    };

    if char_count == 0 {
        return Ok("");
    }
    let dst = arena.alloc_bytes(char_count, 1)?;
    for slot in dst.iter_mut() {
        let code = if b_u == 0 {
            0u32
        } else {
            reader.read_bits(b_u)? as u32
        };
        let cp = if compacted {
            *chars.get(code as usize).ok_or(CodecError::InvalidCharacter)?
        } else {
            chars
                .binary_search(&code)
                .map_err(|_| CodecError::InvalidCharacter)?;
            code
        };
        if cp > 0x7F {
            return Err(CodecError::InvalidCharacter);
        }
        *slot = cp as u8;
    }
    core::str::from_utf8(dst).map_err(|_| CodecError::InvalidCharacter)
}

/// Encodes a UPER known-multiplier ASCII string constrained by a custom `FROM(...)`
/// [`AlphabetEntry`] (X.691 §30.5.2–§30.5.4).
pub fn encode_custom_alphabet_string(
    writer: &mut BitWriter<'_>,
    alphabet: &AlphabetEntry,
    chars: &[u32],
    s: &str,
    lb: usize,
    ub: Option<usize>,
    extensible: bool,
) -> Result<(), CodecError> {
    if chars.len() != alphabet.char_count as usize || alphabet.char_count == 0 {
        return Err(CodecError::InvalidConstraint);
    }
    let b_u = alphabet.uper_bits as u32;
    if b_u > 32 {
        return Err(CodecError::InvalidConstraint);
    }
    let compacted = alphabet.is_uper_compacted();
    let bytes = s.as_bytes();
    let len = bytes.len();

    if let Some(u) = ub {
        if lb > u {
            return Err(CodecError::InvalidConstraint);
        }
    }
    let in_root = match ub {
        Some(u) => len >= lb && len <= u,
        None => len >= lb,
    };
    let is_ext = if extensible {
        if in_root {
            writer.write_bit(false)?;
            false
        } else {
            writer.write_bit(true)?;
            true
        }
    } else if !in_root {
        return Err(CodecError::InvalidConstraint);
    } else {
        false
    };

    if is_ext {
        if len >= 16384 {
            return Err(CodecError::InvalidFragmentation);
        }
        let _ = encode_length_unconstrained(writer, len)?;
    } else {
        match ub {
            Some(0) => return Ok(()),
            Some(u) if u < 65536 => {
                if lb < u {
                    encode_length_constrained(writer, lb, u, len)?;
                }
            }
            _ => {
                if len >= 16384 {
                    return Err(CodecError::InvalidFragmentation);
                }
                let _ = encode_length_unconstrained(writer, len)?;
            }
        }
    }

    for &b in bytes {
        let cp = b as u32;
        let idx = chars
            .binary_search(&cp)
            .map_err(|_| CodecError::InvalidCharacter)?;
        if b_u > 0 {
            let wire_val = if compacted { idx as u64 } else { cp as u64 };
            writer.write_bits(wire_val, b_u)?;
        }
    }
    Ok(())
}

/// Decodes a UPER `UTF8String` (X.691 §10.3.7, §30.6: unconstrained unaligned octet length +
/// UTF-8 octets; NO `SIZE`/`FROM` constraints are PER-visible).
#[inline]
pub fn decode_utf8_string<'a>(
    reader: &mut BitReader<'a>,
    arena: &mut BumpArena<'a>,
) -> Result<&'a str, CodecError> {
    let bytes = decode_octet_string_unconstrained(reader, arena)?;
    core::str::from_utf8(bytes).map_err(|_| CodecError::InvalidCharacter)
}

/// Encodes a UPER `UTF8String` (X.691 §10.3.7, §30.6: unconstrained unaligned octet length +
/// UTF-8 octets).
#[inline]
pub fn encode_utf8_string(writer: &mut BitWriter<'_>, s: &str) -> Result<(), CodecError> {
    encode_octet_string_unconstrained(writer, s.as_bytes())
}

// ===========================================================================
// 9. Open Type (X.691 §11.2, Unaligned)
// ===========================================================================

/// Decodes a UPER Open Type wrapper into its raw complete octet payload (X.691 §11.2, unaligned,
/// with full `>= 16384` fragmentation reassembly into `arena` and zero-copy when aligned).
///
/// Rejects illegal 0-byte Open Types (`0x00`) with [`CodecError::InvalidConstraint`] per
/// ITU-T X.691 §11.2.1 (even an empty inner type encodes to `>= 1` octet `0x00`).
#[inline]
pub fn decode_open_type_slice<'a>(
    reader: &mut BitReader<'a>,
    arena: &mut BumpArena<'a>,
) -> Result<&'a [u8], CodecError> {
    let bytes = decode_octet_string_unconstrained(reader, arena)?;
    if bytes.is_empty() {
        return Err(CodecError::InvalidConstraint);
    }
    Ok(bytes)
}

/// Decodes a UPER Open Type field (`X.691 §11.2.1`) into `(sub_reader, raw_slice)`.
///
/// Unlike APER, UPER does NOT align before an Open Type length determinant; when `reader` already
/// happens to be octet-aligned on entry, this takes a zero-copy fast path via
/// `read_aligned_sub_reader` that inherits outer `PaddedSlice` tail-padding availability and
/// recursion depth. When unaligned (or fragmented `>= 16384B`), falls back seamlessly to
/// `decode_open_type_slice` + `BitReader::new_with_depth`.
#[inline]
pub fn decode_open_type_reader<'a>(
    reader: &mut BitReader<'a>,
    arena: &mut BumpArena<'a>,
) -> Result<(BitReader<'a>, &'a [u8]), CodecError> {
    if reader.is_octet_aligned() {
        let first = reader.read_aligned_u8_no_refill()?;
        if first < 128 {
            if first == 0 {
                return Err(CodecError::InvalidConstraint);
            }
            return reader.read_aligned_sub_reader(first as usize);
        }
        return decode_open_type_reader_aligned_slow(reader, arena, first);
    }
    let raw = decode_open_type_slice(reader, arena)?;
    Ok((BitReader::new_with_depth(raw, reader.depth()), raw))
}

#[inline(never)]
fn decode_open_type_reader_aligned_slow<'a>(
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
    let raw = decode_octet_string_fragmented_cold(reader, arena, m * 16384)?;
    if raw.is_empty() {
        return Err(CodecError::InvalidConstraint);
    }
    Ok((BitReader::new_with_depth(raw, reader.depth()), raw))
}

/// Skips a UPER Open Type wrapper (including fragmented `>= 16384` payloads) in O(fragments) time
/// with zero memory allocation (X.691 §11.2, §11.9.4.2).
#[inline]
pub fn skip_open_type(reader: &mut BitReader<'_>) -> Result<(), CodecError> {
    loop {
        match decode_length_unconstrained(reader)? {
            LengthDeterminant::Complete(n) => {
                let bits = n.checked_mul(8).ok_or(CodecError::UnexpectedEof)?;
                return reader.skip_bits(bits);
            }
            LengthDeterminant::Fragment(chunk) => {
                let bits = chunk.checked_mul(8).ok_or(CodecError::UnexpectedEof)?;
                reader.skip_bits(bits)?;
            }
        }
    }
}

/// Encodes a UPER Open Type field in-place using [`OpenTypeLenPredictor`] (X.691 §11.2, §11.1.3.1),
/// delegating directly to `BitWriter::encode_open_type_uper_with_pred`.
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
    writer.encode_open_type_uper_with_pred(id, predictor, |sub, _| body_fn(sub))
}

/// Encodes a Unrolled hot UPER Open Type field (`X.691 §11.2`, `§11.1.3.1`) in-place, passing
/// `predictor` directly to `body_fn` without cloning.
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
    writer.encode_open_type_uper_with_pred(id, predictor, body_fn)
}

/// Non-monomorphized UPER Open Type encoder passing `predictor` directly to `body_fn` without
/// cloning. Delegates directly to `#[inline(never)] BitWriter::encode_open_type_uper_dyn` to
/// eliminate per-IE monomorphization `.text` bloat on Table-mode & cold paths with a single call hop.
#[inline]
pub fn encode_open_type_predicted_dyn(
    writer: &mut BitWriter<'_>,
    id: u32,
    predictor: &mut OpenTypeLenPredictor,
    body_fn: &mut dyn FnMut(&mut BitWriter<'_>, &mut OpenTypeLenPredictor) -> Result<(), CodecError>,
) -> Result<(), CodecError> {
    writer.encode_open_type_uper_dyn(id, predictor, body_fn)
}

/// Encodes an empty UPER Open Type value (`0` inner bits -> unaligned `[0x01, 0x00]`, `X.691 §11.1.3.1`).
#[inline(never)]
pub fn encode_open_type_empty(writer: &mut BitWriter<'_>) -> Result<(), CodecError> {
    writer.write_bits(0x0100, 16)
}

/// Encodes a pre-encoded raw byte slice as a UPER Open Type (`X.691 §11.2`, `§11.1.3.1`).
#[inline(never)]
pub fn encode_open_type_raw(writer: &mut BitWriter<'_>, raw: &[u8]) -> Result<(), CodecError> {
    if raw.is_empty() {
        return encode_open_type_empty(writer);
    }
    encode_octet_string_slice(writer, raw, 0, None, false)
}

// ===========================================================================
// 10. Information Object Class (IOC) Lookup (SIMD-Accelerated)
// ===========================================================================

/// Looks up `key` in `tables` for `set_id`, using `vasn_simd::ops::ioc_u16::find_u16_sorted`
/// for [`IocDispatchKind::SimdSoaU16`] sets, O(1) direct indexing for [`IocDispatchKind::DenseLut`],
/// and binary search for [`IocDispatchKind::SortedI64`].
#[inline]
pub fn lookup_ioc_uper(tables: &IocTables<'_>, set_id: IocSetId, key: i64) -> IocLookupResult {
    let Some(set) = tables.set(set_id) else {
        return IocLookupResult::UnknownReject;
    };
    let unknown = if set.is_extensible() {
        IocLookupResult::UnknownExtensible
    } else {
        IocLookupResult::UnknownReject
    };
    let Some(kind) = set.dispatch_kind() else {
        return IocLookupResult::UnknownReject;
    };

    match kind {
        IocDispatchKind::Empty => unknown,
        IocDispatchKind::DenseLut => {
            if key < 0 {
                return unknown;
            }
            let k = key as u64;
            let base = set.base_or_keys_start as u64;
            if k < base {
                return unknown;
            }
            let offset = k - base;
            if offset >= set.count as u64 {
                return unknown;
            }
            let Some(types) = tables.types_slice(set_id) else {
                return IocLookupResult::UnknownReject;
            };
            match types.get(offset as usize).copied() {
                Some(tid) if tid.is_valid() => IocLookupResult::Matched(tid),
                _ => unknown,
            }
        }
        IocDispatchKind::SimdSoaU16 => {
            if key < 0 || key > u16::MAX as i64 {
                return unknown;
            }
            let Some(keys) = tables.keys_u16_slice(set_id) else {
                return IocLookupResult::UnknownReject;
            };
            let Some(types) = tables.types_slice(set_id) else {
                return IocLookupResult::UnknownReject;
            };
            match ioc_u16::find_u16_sorted(keys, key as u16) {
                Some(pos) => match types.get(pos).copied() {
                    Some(tid) if tid.is_valid() => IocLookupResult::Matched(tid),
                    _ => unknown,
                },
                None => unknown,
            }
        }
        IocDispatchKind::SortedI64 => {
            let Some(keys) = tables.keys_i64_slice(set_id) else {
                return IocLookupResult::UnknownReject;
            };
            let Some(types) = tables.types_slice(set_id) else {
                return IocLookupResult::UnknownReject;
            };
            match keys.binary_search(&key) {
                Ok(pos) => match types.get(pos).copied() {
                    Some(tid) if tid.is_valid() => IocLookupResult::Matched(tid),
                    _ => unknown,
                },
                Err(_) => unknown,
            }
        }
    }
}

// ===========================================================================
// 11. Extension Additions Skipping & Outermost PDU Finalization
// ===========================================================================

/// Counts set (`1`) bits across `bit_len` unread bits from `reader`, advancing `reader` by `bit_len`.
#[inline]
fn count_set_bits_in_stream(
    reader: &mut BitReader<'_>,
    mut bit_len: usize,
) -> Result<usize, CodecError> {
    if bit_len > reader.remaining_bits() {
        return Err(CodecError::UnexpectedEof);
    }
    let mut ones = 0usize;
    while bit_len >= 64 {
        ones += reader.read_bits(64)?.count_ones() as usize;
        bit_len -= 64;
    }
    if bit_len > 0 {
        ones += reader.read_bits(bit_len as u32)?.count_ones() as usize;
    }
    Ok(ones)
}

/// Skips all extension additions (`[[ ... ]]` groups and standalone extension components)
/// of a `SEQUENCE`/`SET` after its extension marker bit read `1` (X.691 §19.7–§19.9).
///
/// Handles normally small bitmap lengths (`1..=64`, `65..=16383`) as well as fragmented bitmaps
/// (`>= 16384`) with zero memory allocation.
pub fn skip_unknown_extensions(reader: &mut BitReader<'_>) -> Result<(), CodecError> {
    let mut present_count = 0usize;
    match decode_normally_small_length(reader)? {
        LengthDeterminant::Complete(n) => {
            present_count += count_set_bits_in_stream(reader, n)?;
        }
        LengthDeterminant::Fragment(first_chunk) => {
            present_count += count_set_bits_in_stream(reader, first_chunk)?;
            loop {
                match decode_length_unconstrained(reader)? {
                    LengthDeterminant::Complete(tail) => {
                        present_count += count_set_bits_in_stream(reader, tail)?;
                        break;
                    }
                    LengthDeterminant::Fragment(chunk) => {
                        present_count += count_set_bits_in_stream(reader, chunk)?;
                    }
                }
            }
        }
    }
    for _ in 0..present_count {
        skip_open_type(reader)?;
    }
    Ok(())
}

/// Finalizes an outermost UPER PDU per X.691 §11.1.3.1:
/// - If `0` bits were written (e.g., `NULL`, empty `SEQUENCE {}`, `INTEGER (5..5)`), emits
///   **1 zero octet `0x00`**.
/// - Otherwise appends `0..=7` trailing zero bits to reach an octet boundary and returns
///   the encoded byte slice.
#[inline]
pub fn finish_uper_pdu<'a>(writer: &mut BitWriter<'a>) -> Result<&'a [u8], CodecError> {
    if writer.bit_pos() == 0 {
        writer.write_bits(0, 8)?;
    }
    writer.finish_bytes()
}

#[cfg(test)]
mod batch_int_tests {
    use alloc::vec;
    use alloc::vec::Vec;

    use super::*;

    #[test]
    fn batch_constrained_u8_all_widths_offsets_and_zero_copy() {
        // Zero-copy fast path when aligned + lb=0 + range=256.
        let raw_bytes: Vec<u8> = (0..64).map(|i| (i * 19 + 5) as u8).collect();
        let mut wire = [0u8; 128];
        let mut w = BitWriter::new(&mut wire);
        encode_batch_constrained_u8(&mut w, &raw_bytes, 0, 256).unwrap();
        let enc = finish_uper_pdu(&mut w).unwrap();
        assert_eq!(enc, raw_bytes.as_slice());

        let mut arena_buf = [0u8; 128];
        let mut arena = BumpArena::new(&mut arena_buf);
        let mut r = BitReader::new(enc);
        let dec = decode_batch_constrained_u8(&mut r, &mut arena, 64, 0, 256).unwrap();
        assert_eq!(dec, raw_bytes.as_slice());
        assert_eq!(arena.used(), 0, "aligned u8 (0..255) must zero-copy borrow");

        // Sweep k = 1..=8 (pow2 & non-pow2, lb=0 & lb>0) across all 8 bit offsets + cross-tile (>256).
        let cases: &[(u8, u16, usize)] = &[
            (5, 1, 17),     // k=0 (single value)
            (0, 2, 33),     // k=1
            (3, 13, 35),    // k=4, non-pow2, lb>0
            (0, 16, 64),    // k=4, pow2, lb=0
            (10, 100, 41),  // k=7, non-pow2, lb>0
            (0, 128, 32),   // k=7, pow2, lb=0
            (20, 200, 300), // k=8, non-pow2, cross-tile (>256)
            (0, 256, 260),  // k=8, full u8, cross-tile
        ];
        for &(lb, range, count) in cases {
            let vals: Vec<u8> = (0..count)
                .map(|i| lb + ((i as u16 * 29 + 3) % range) as u8)
                .collect();
            for lead_bits in 0..8u32 {
                let lead_val = if lead_bits == 0 {
                    0
                } else {
                    (1u64 << lead_bits) - 1
                };
                let mut buf = vec![0u8; count + 32];
                let mut wb = BitWriter::new(&mut buf);
                wb.write_bits(lead_val, lead_bits).unwrap();
                encode_batch_constrained_u8(&mut wb, &vals, lb, range).unwrap();
                wb.write_bits(0b101, 3).unwrap();
                let (encoded, _) = wb.finish_bit_len().unwrap();

                // Verify bit-for-bit equality against scalar `encode_constrained_int`.
                let mut sbuf = vec![0u8; count + 32];
                let mut ws = BitWriter::new(&mut sbuf);
                ws.write_bits(lead_val, lead_bits).unwrap();
                for &v in &vals {
                    encode_constrained_int(&mut ws, lb as i64, range as u64, v as i64).unwrap();
                }
                ws.write_bits(0b101, 3).unwrap();
                let (senc, _) = ws.finish_bit_len().unwrap();
                assert_eq!(
                    encoded, senc,
                    "u8 batch encode mismatch: lb={lb}, range={range}, count={count}, lead={lead_bits}"
                );

                // Decode back and verify trailing sentinel bits.
                let mut abuf = vec![0u8; count + 64];
                let mut a = BumpArena::new(&mut abuf);
                let mut rd = BitReader::new(encoded);
                assert_eq!(rd.read_bits(lead_bits).unwrap(), lead_val);
                let decoded = decode_batch_constrained_u8(&mut rd, &mut a, count, lb, range)
                    .unwrap();
                assert_eq!(decoded, vals.as_slice());
                assert_eq!(rd.read_bits(3).unwrap(), 0b101);
            }
        }

        // Out-of-range value rejection on encode (below lb and above lb + range - 1).
        let mut ebuf = [0u8; 32];
        let mut we = BitWriter::new(&mut ebuf);
        assert_eq!(
            encode_batch_constrained_u8(&mut we, &[10, 9, 12], 10, 20),
            Err(CodecError::InvalidConstraint)
        );
        assert_eq!(
            encode_batch_constrained_u8(&mut we, &[10, 30, 12], 10, 20),
            Err(CodecError::InvalidConstraint)
        );
        assert_eq!(
            encode_batch_constrained_u8(&mut we, &[0, 128], 0, 128),
            Err(CodecError::InvalidConstraint)
        );
    }

    fn verify_fixed_struct_stride<const S: usize>() {
        const COUNTS: &[usize] = &[0, 1, 2, 7, 8, 15, 16, 31, 32, 33, 64, 65, 130];
        let mask: u64 = if S == 64 { u64::MAX } else { (1u64 << S) - 1 };

        #[derive(Copy, Clone, Debug, PartialEq, Eq)]
        struct Elem(u64);

        for &count in COUNTS {
            // Deterministic pseudo-random `S`-bit values covering MSB/LSB boundaries.
            let mut state = 0x9E37_79B9_7F4A_7C15u64 ^ ((S as u64) << 32) ^ (count as u64);
            let elems: Vec<Elem> = (0..count)
                .map(|i| {
                    state ^= state >> 12;
                    state ^= state << 25;
                    state ^= state >> 27;
                    let raw = state.wrapping_mul(0x2545_F491_4F6C_DD1D);
                    let val = match i {
                        0 => 0,
                        1 => mask,
                        _ => raw & mask,
                    };
                    Elem(val)
                })
                .collect();

            for lead_bits in 0..8u32 {
                let lead_val = if lead_bits == 0 {
                    0
                } else {
                    ((0xA5u64) & ((1u64 << lead_bits) - 1)) | 1
                };
                let max_bytes = ((lead_bits as usize) + count * S + 3).div_ceil(8) + 16;

                // Batch encode (deliberately inject dirty upper bits when S < 64 to verify masking!).
                let mut batch_buf = vec![0x5Au8; max_bytes];
                let mut wb = BitWriter::new(&mut batch_buf);
                wb.write_bits(lead_val, lead_bits).unwrap();
                let mut idx_enc = 0u64;
                encode_batch_fixed_struct::<Elem, S, _>(&mut wb, &elems, |e| {
                    idx_enc += 1;
                    let dirty = if S == 64 {
                        e.0
                    } else {
                        e.0 | (idx_enc.wrapping_mul(0xDEAD_BEEF_CAFE_BABEu64) & !mask)
                    };
                    Ok(dirty)
                })
                .unwrap();
                wb.write_bits(0b101, 3).unwrap();
                let (batch_enc, batch_bits) = wb.finish_bit_len().unwrap();

                // Scalar reference encode via `writer.write_bits(v, S)`.
                let mut scalar_buf = vec![0xA5u8; max_bytes];
                let mut ws = BitWriter::new(&mut scalar_buf);
                ws.write_bits(lead_val, lead_bits).unwrap();
                for e in &elems {
                    ws.write_bits(e.0, S as u32).unwrap();
                }
                ws.write_bits(0b101, 3).unwrap();
                let (scalar_enc, scalar_bits) = ws.finish_bit_len().unwrap();

                assert_eq!(
                    batch_bits, scalar_bits,
                    "bit length mismatch: S={S}, count={count}, lead={lead_bits}"
                );
                assert_eq!(
                    batch_enc, scalar_enc,
                    "wire bytes mismatch: S={S}, count={count}, lead={lead_bits}"
                );

                // Batch decode and verify exact bit-cursor + trailing sentinel bits.
                let mut arena_buf = vec![0u8; count * core::mem::size_of::<Elem>() + 64];
                let mut arena = BumpArena::new(&mut arena_buf);
                let mut rb = BitReader::new(batch_enc);
                assert_eq!(rb.read_bits(lead_bits).unwrap(), lead_val);
                let decoded = decode_batch_fixed_struct::<Elem, S, _>(&mut rb, &mut arena, count, |w| {
                    assert_eq!(
                        w & !mask,
                        0,
                        "upper bits not zeroed: S={S}, count={count}, lead={lead_bits}, w={w:#x}"
                    );
                    Ok(Elem(w))
                })
                .unwrap();
                assert_eq!(
                    decoded,
                    elems.as_slice(),
                    "decoded mismatch: S={S}, count={count}, lead={lead_bits}"
                );
                assert_eq!(
                    rb.read_bits(3).unwrap(),
                    0b101,
                    "trailing sentinel mismatch: S={S}, count={count}, lead={lead_bits}"
                );
                if count == 0 {
                    assert_eq!(arena.used(), 0, "count=0 must not allocate from arena");
                }

                // Also verify against scalar `reader.read_bits(S)` directly.
                let mut rs = BitReader::new(batch_enc);
                assert_eq!(rs.read_bits(lead_bits).unwrap(), lead_val);
                for (i, expected) in decoded.iter().enumerate() {
                    let scalar_val = rs.read_bits(S as u32).unwrap();
                    assert_eq!(
                        expected.0, scalar_val,
                        "scalar read_bits mismatch at i={i}: S={S}, count={count}, lead={lead_bits}"
                    );
                }
                assert_eq!(rs.read_bits(3).unwrap(), 0b101);
            }
        }
    }

    #[test]
    fn batch_fixed_struct_all_strides_offsets_and_counts() {
        verify_fixed_struct_stride::<1>();
        verify_fixed_struct_stride::<2>();
        verify_fixed_struct_stride::<3>();
        verify_fixed_struct_stride::<4>();
        verify_fixed_struct_stride::<5>();
        verify_fixed_struct_stride::<7>();
        verify_fixed_struct_stride::<8>();
        verify_fixed_struct_stride::<9>();
        verify_fixed_struct_stride::<10>();
        verify_fixed_struct_stride::<11>();
        verify_fixed_struct_stride::<12>();
        verify_fixed_struct_stride::<13>();
        verify_fixed_struct_stride::<15>();
        verify_fixed_struct_stride::<16>();
        verify_fixed_struct_stride::<17>();
        verify_fixed_struct_stride::<20>();
        verify_fixed_struct_stride::<24>();
        verify_fixed_struct_stride::<31>();
        verify_fixed_struct_stride::<32>();
        verify_fixed_struct_stride::<33>();
        verify_fixed_struct_stride::<40>();
        verify_fixed_struct_stride::<48>();
        verify_fixed_struct_stride::<57>();
        verify_fixed_struct_stride::<63>();
        verify_fixed_struct_stride::<64>();
    }

    #[test]
    fn batch_fixed_struct_errors_drop_safety_and_zst() {
        use core::cell::Cell;

        // 1. Invalid STRIDE_BITS (0 and > 64).
        let mut arena_buf = [0u8; 256];
        let mut arena = BumpArena::new(&mut arena_buf);
        let mut r = BitReader::new(&[0u8; 16]);
        assert_eq!(
            decode_batch_fixed_struct::<u64, 0, _>(&mut r, &mut arena, 4, Ok),
            Err(CodecError::InvalidConstraint)
        );
        assert_eq!(
            decode_batch_fixed_struct::<u64, 65, _>(&mut r, &mut arena, 4, Ok),
            Err(CodecError::InvalidConstraint)
        );
        let mut out = [0u8; 16];
        let mut w = BitWriter::new(&mut out);
        assert_eq!(
            encode_batch_fixed_struct::<u64, 0, _>(&mut w, &[1, 2], |&v| Ok(v)),
            Err(CodecError::InvalidConstraint)
        );
        assert_eq!(
            encode_batch_fixed_struct::<u64, 65, _>(&mut w, &[1, 2], |&v| Ok(v)),
            Err(CodecError::InvalidConstraint)
        );

        // 2. Truncated input -> UnexpectedEof (both aligned and unaligned, SIMD & general strides).
        let mut r_short = BitReader::new(&[0xFFu8; 3]); // 24 bits available
        assert_eq!(
            decode_batch_fixed_struct::<u64, 10, _>(&mut r_short, &mut arena, 3, Ok),
            Err(CodecError::UnexpectedEof)
        );
        assert_eq!(
            decode_batch_fixed_struct::<u64, 24, _>(&mut r_short, &mut arena, 2, Ok),
            Err(CodecError::UnexpectedEof)
        );
        assert_eq!(
            decode_batch_fixed_struct::<u64, 64, _>(&mut r_short, &mut arena, 1, Ok),
            Err(CodecError::UnexpectedEof)
        );
        // Overflowing count * STRIDE_BITS -> UnexpectedEof.
        assert_eq!(
            decode_batch_fixed_struct::<u64, 10, _>(&mut r_short, &mut arena, usize::MAX, Ok),
            Err(CodecError::UnexpectedEof)
        );

        // 3. Output buffer overflow -> BufferTooSmall across SIMD (10b), byte-multiple (24b), and general (17b).
        let vals = [0x123u64; 10];
        let mut tiny = [0u8; 4];
        let mut wt1 = BitWriter::new(&mut tiny);
        assert_eq!(
            encode_batch_fixed_struct::<u64, 10, _>(&mut wt1, &vals, |&v| Ok(v)),
            Err(CodecError::BufferTooSmall)
        );
        let mut wt2 = BitWriter::new(&mut tiny);
        assert_eq!(
            encode_batch_fixed_struct::<u64, 24, _>(&mut wt2, &vals, |&v| Ok(v)),
            Err(CodecError::BufferTooSmall)
        );
        let mut wt3 = BitWriter::new(&mut tiny);
        assert_eq!(
            encode_batch_fixed_struct::<u64, 17, _>(&mut wt3, &vals, |&v| Ok(v)),
            Err(CodecError::BufferTooSmall)
        );

        // 4. Mid-batch callback error drops ALL already-initialized `Drop` elements cleanly!
        struct DropTracker<'c>(&'c Cell<usize>);
        impl Drop for DropTracker<'_> {
            fn drop(&mut self) {
                self.0.set(self.0.get() + 1);
            }
        }

        for &(stride_kind, fail_at) in &[(0u8, 5usize), (1, 5), (2, 5), (3, 5)] {
            let drops = Cell::new(0usize);
            let wire = [0xAAu8; 256];
            let mut abuf = [0u8; 1024];
            let mut a = BumpArena::new(&mut abuf);
            let mut rd = BitReader::new(&wire);
            let mut seen = 0usize;
            let res: Result<&[DropTracker<'_>], CodecError> = match stride_kind {
                0 => decode_batch_fixed_struct::<DropTracker<'_>, 10, _>(&mut rd, &mut a, 12, |_| {
                    if seen == fail_at {
                        return Err(CodecError::InvalidConstraint);
                    }
                    seen += 1;
                    Ok(DropTracker(&drops))
                }),
                1 => {
                    rd.read_bits(3).unwrap();
                    decode_batch_fixed_struct::<DropTracker<'_>, 10, _>(&mut rd, &mut a, 12, |_| {
                        if seen == fail_at {
                            return Err(CodecError::InvalidConstraint);
                        }
                        seen += 1;
                        Ok(DropTracker(&drops))
                    })
                }
                2 => decode_batch_fixed_struct::<DropTracker<'_>, 24, _>(&mut rd, &mut a, 12, |_| {
                    if seen == fail_at {
                        return Err(CodecError::InvalidConstraint);
                    }
                    seen += 1;
                    Ok(DropTracker(&drops))
                }),
                _ => {
                    rd.read_bits(5).unwrap();
                    decode_batch_fixed_struct::<DropTracker<'_>, 59, _>(&mut rd, &mut a, 12, |_| {
                        if seen == fail_at {
                            return Err(CodecError::InvalidConstraint);
                        }
                        seen += 1;
                        Ok(DropTracker(&drops))
                    })
                }
            };
            assert_eq!(res.err(), Some(CodecError::InvalidConstraint));
            assert_eq!(
                drops.get(),
                fail_at,
                "expected exactly {fail_at} drops on mid-batch error (kind={stride_kind})"
            );
        }

        // 5. Encoder mid-batch callback error propagation.
        let mut ebuf = [0u8; 64];
        let mut we = BitWriter::new(&mut ebuf);
        let mut enc_calls = 0usize;
        assert_eq!(
            encode_batch_fixed_struct::<u64, 24, _>(&mut we, &[1, 2, 3, 4], |&v| {
                enc_calls += 1;
                if v == 3 {
                    Err(CodecError::InvalidEnumIndex)
                } else {
                    Ok(v)
                }
            }),
            Err(CodecError::InvalidEnumIndex)
        );
        assert_eq!(enc_calls, 3);

        // 6. Zero-sized type (`T = ()`) decode & encode.
        let mut zbuf = [0u8; 32];
        let mut wz = BitWriter::new(&mut zbuf);
        let mut seq = 0u64;
        encode_batch_fixed_struct::<(), 12, _>(&mut wz, &[(); 10], |_| {
            seq += 1;
            Ok(seq)
        })
        .unwrap();
        let zenc = finish_uper_pdu(&mut wz).unwrap();
        let mut z_arena_buf = [0u8; 16];
        let mut z_arena = BumpArena::new(&mut z_arena_buf);
        let mut rz = BitReader::new(zenc);
        let mut dec_vals = Vec::new();
        let zdec = decode_batch_fixed_struct::<(), 12, _>(&mut rz, &mut z_arena, 10, |w| {
            dec_vals.push(w);
            Ok(())
        })
        .unwrap();
        assert_eq!(zdec.len(), 10);
        assert_eq!(z_arena.used(), 0);
        assert_eq!(dec_vals, (1..=10).collect::<Vec<u64>>());
    }

    #[test]
    fn reg_window_struct_slice_roundtrip_cold_resync_eof_and_drop_safety() {
        use core::cell::Cell;

        #[derive(Copy, Clone, Debug, PartialEq, Eq)]
        struct VarElem {
            flag: bool,
            opt_a: Option<u8>,   // 3 bits if present
            cold_b: Option<u16>, // 12 bits decoded/encoded via cold re-sync
        }

        // Fast path consumes 3 (preamble) + 3 (opt_a) = 6 bits max, 3 bits min (`flag + has_a + has_b`).
        let encode_elem = |e: &VarElem,
                           writer: &mut BitWriter<'_>,
                           _pred: &mut OpenTypeLenPredictor,
                           w_ref: &mut u64,
                           n_ref: &mut u32|
         -> Result<(), CodecError> {
            let mut w = *w_ref;
            let mut n = *n_ref;
            let hdr = ((e.flag as u64) << 2)
                | ((e.opt_a.is_some() as u64) << 1)
                | (e.cold_b.is_some() as u64);
            w = (w << 3) | hdr;
            n += 3;
            if let Some(a) = e.opt_a {
                w = (w << 3) | ((a as u64) & 7);
                n += 3;
            }
            if let Some(b) = e.cold_b {
                if n != 0 {
                    writer.write_bits_flush_cold(w, n)?;
                    w = 0;
                    n = 0;
                }
                writer.write_bits(b as u64, 12)?;
            }
            *w_ref = w;
            *n_ref = n;
            Ok(())
        };

        let decode_elem = |reader: &mut BitReader<'_>,
                           _arena: &mut BumpArena<'_>,
                           slot: *mut VarElem,
                           buf_ref: &mut u64,
                           left_ref: &mut i32|
         -> Result<(), CodecError> {
            let mut buf = *buf_ref;
            let mut left = *left_ref;
            let hdr = buf >> 61;
            buf <<= 3;
            left -= 3;
            let flag = ((hdr >> 2) & 1) != 0;
            let opt_a = if ((hdr >> 1) & 1) != 0 {
                let v = (buf >> 61) as u8;
                buf <<= 3;
                left -= 3;
                Some(v)
            } else {
                None
            };
            let cold_b = if (hdr & 1) != 0 {
                if left < 0 {
                    return Err(CodecError::UnexpectedEof);
                }
                reader.commit_window(buf, left as u32);
                let v = reader.read_bits(12)? as u16;
                let (nb, nl) = reader.snapshot_window();
                buf = nb;
                left = nl as i32;
                Some(v)
            } else {
                None
            };
            // SAFETY: `slot` is aligned and writable for `VarElem`.
            unsafe {
                slot.write(VarElem {
                    flag,
                    opt_a,
                    cold_b,
                });
            }
            *buf_ref = buf;
            *left_ref = left;
            Ok(())
        };

        // 1. Round-trip across counts 0, 1, 2, 7, 16, 64, seeded leading bits, and mid-loop cold resyncs.
        let mut pred = OpenTypeLenPredictor::new();
        for &(count, seed_bits) in &[
            (0usize, 0u32),
            (0, 11),
            (1, 0),
            (1, 6),
            (2, 13),
            (7, 5),
            (16, 20),
            (64, 6),
        ] {
            let items: Vec<VarElem> = (0..count)
                .map(|i| VarElem {
                    flag: (i & 1) != 0,
                    opt_a: if i % 3 == 0 { Some((i % 8) as u8) } else { None },
                    cold_b: if i % 11 == 5 {
                        Some(((i * 137) & 0xFFF) as u16)
                    } else {
                        None
                    },
                })
                .collect();
            let seed_val = if seed_bits == 0 {
                0
            } else {
                0xA5A5_A5A5u64 & ((1u64 << seed_bits) - 1)
            };

            let mut enc_buf = [0u8; 512];
            let mut w = BitWriter::new(&mut enc_buf);
            encode_reg_window_struct_slice::<VarElem, 6, _>(
                &mut w,
                &mut pred,
                &items,
                seed_val,
                seed_bits,
                encode_elem,
            )
            .unwrap();
            let (wire, total_bits) = w.finish_bit_len().unwrap();

            // Reference bit-by-bit encoding must match byte-for-byte & bit-length.
            let mut ref_buf = [0u8; 512];
            let mut wr = BitWriter::new(&mut ref_buf);
            if seed_bits > 0 {
                wr.write_bits(seed_val, seed_bits).unwrap();
            }
            for e in &items {
                wr.write_bit(e.flag).unwrap();
                wr.write_bit(e.opt_a.is_some()).unwrap();
                wr.write_bit(e.cold_b.is_some()).unwrap();
                if let Some(a) = e.opt_a {
                    wr.write_bits(a as u64, 3).unwrap();
                }
                if let Some(b) = e.cold_b {
                    wr.write_bits(b as u64, 12).unwrap();
                }
            }
            let (ref_wire, ref_bits) = wr.finish_bit_len().unwrap();
            assert_eq!((wire, total_bits), (ref_wire, ref_bits));

            // Decode via `decode_reg_window_struct_slice` from exact bit-slice (no trailing padding).
            let mut abuf = [0u8; 4096];
            let mut arena = BumpArena::new(&mut abuf);
            let mut r = BitReader::from_bit_slice(BitSlice::from_bytes(wire, total_bits as u32));
            if seed_bits > 0 {
                assert_eq!(r.read_bits(seed_bits).unwrap(), seed_val);
            }
            // SAFETY: `decode_elem` initializes `slot` on `Ok(())`.
            let got = unsafe {
                decode_reg_window_struct_slice::<VarElem, 6, 3, _>(
                    &mut r,
                    &mut arena,
                    count,
                    decode_elem,
                )
            }
            .unwrap();
            assert_eq!(got, items.as_slice());
            assert_eq!(r.remaining_bits(), 0);
        }

        // 2. DoS precheck rejects `count * MIN_BITS > remaining_bits()` before bumping `BumpArena`.
        let mut abuf = [0u8; 256];
        let mut arena = BumpArena::new(&mut abuf);
        let mut r_short = BitReader::from_bit_slice(BitSlice::from_bytes(&[0xFFu8], 5));
        // SAFETY: closure initializes slot on `Ok(())`.
        let res = unsafe {
            decode_reg_window_struct_slice::<VarElem, 6, 3, _>(&mut r_short, &mut arena, 2, decode_elem)
        };
        assert_eq!(res, Err(CodecError::UnexpectedEof));
        assert_eq!(arena.used(), 0);
        // Overflowing `count * MIN_BITS` must also fail before bumping.
        // SAFETY: closure initializes slot on `Ok(())`.
        let res_ovf = unsafe {
            decode_reg_window_struct_slice::<VarElem, 6, 3, _>(
                &mut r_short,
                &mut arena,
                usize::MAX,
                decode_elem,
            )
        };
        assert_eq!(res_ovf, Err(CodecError::UnexpectedEof));
        assert_eq!(arena.used(), 0);

        // 3. Mid-loop & end-of-loop truncation (`count * MIN_BITS <= remaining_bits` passes, but
        // optional payload pushes `left < 0` on the last element).
        // 2 elements: elem 0 = `010_111` (6 bits), elem 1 = `010_...` (needs 6 bits, only 5 left = 11 total >= 2*3=6).
        let trunc_bytes = [0b0101_1101_u8, 0b0000_0000_u8];
        let mut r_tr = BitReader::from_bit_slice(BitSlice::from_bytes(&trunc_bytes, 11));
        let mut arena2 = BumpArena::new(&mut abuf);
        // SAFETY: closure initializes slot on `Ok(())`.
        let res_tr = unsafe {
            decode_reg_window_struct_slice::<VarElem, 6, 3, _>(&mut r_tr, &mut arena2, 2, decode_elem)
        };
        assert_eq!(res_tr, Err(CodecError::UnexpectedEof));

        // 4. Mid-loop error drops all already-initialized `Drop` elements cleanly.
        struct DropTracker<'c>(&'c Cell<usize>);
        impl Drop for DropTracker<'_> {
            fn drop(&mut self) {
                self.0.set(self.0.get() + 1);
            }
        }
        let drops = Cell::new(0usize);
        let wire = [0u8; 32];
        let mut rd = BitReader::new(&wire);
        let mut a_drop_buf = [0u8; 512];
        let mut a_drop = BumpArena::new(&mut a_drop_buf);
        let mut seen = 0usize;
        // SAFETY: initializes `slot` whenever returning `Ok(())`.
        let drop_res: Result<&[DropTracker<'_>], CodecError> = unsafe {
            decode_reg_window_struct_slice::<DropTracker<'_>, 4, 4, _>(
                &mut rd,
                &mut a_drop,
                10,
                |_r, _a, slot, buf, left| {
                    *buf <<= 4;
                    *left -= 4;
                    if seen == 4 {
                        return Err(CodecError::InvalidConstraint);
                    }
                    seen += 1;
                    slot.write(DropTracker(&drops));
                    Ok(())
                },
            )
        };
        assert_eq!(drop_res.err(), Some(CodecError::InvalidConstraint));
        assert_eq!(drops.get(), 4);

        // 5. ZST (`T = ()`) decode allocates zero bytes from `BumpArena`.
        let mut z_abuf = [0u8; 16];
        let mut z_arena = BumpArena::new(&mut z_abuf);
        let mut rz = BitReader::new(&[0xAAu8; 8]);
        // SAFETY: `()` is zero-sized.
        let zdec = unsafe {
            decode_reg_window_struct_slice::<(), 4, 4, _>(
                &mut rz,
                &mut z_arena,
                8,
                |_r, _a, slot, buf, left| {
                    *buf <<= 4;
                    *left -= 4;
                    slot.write(());
                    Ok(())
                },
            )
        }
        .unwrap();
        assert_eq!(zdec.len(), 8);
        assert_eq!(z_arena.used(), 0);
    }

    #[test]
    fn reg_window_in_window_and_container_slice_roundtrip_eof_and_drop_safety() {
        use core::cell::Cell;
        use core::mem::MaybeUninit;

        #[derive(Copy, Clone, Debug, PartialEq, Eq)]
        struct LeafItem {
            flag: bool,
            val: u8, // 3-bit value when present
        }

        #[derive(Copy, Clone, Debug, PartialEq, Eq)]
        struct ContainerItem<'a> {
            tag: u8, // 2-bit mandatory tag
            list: Option<&'a [LeafItem]>,
        }

        fn enc_leaf(
            item: &LeafItem,
            _w: &mut BitWriter<'_>,
            _p: &mut OpenTypeLenPredictor,
            acc_w: &mut u64,
            acc_n: &mut u32,
        ) -> Result<(), CodecError> {
            *acc_w = (*acc_w << 1) | u64::from(item.flag);
            *acc_n += 1;
            if item.flag {
                *acc_w = (*acc_w << 3) | u64::from(item.val & 0x7);
                *acc_n += 3;
            }
            Ok(())
        }

        fn dec_leaf<'a>(
            _r: &mut BitReader<'a>,
            _a: &mut BumpArena<'a>,
            slot: *mut LeafItem,
            buf: &mut u64,
            left: &mut i32,
        ) -> Result<(), CodecError> {
            let flag = (*buf as i64) < 0;
            *buf <<= 1;
            *left -= 1;
            let val = if flag {
                let v = (*buf >> 61) as u8;
                *buf <<= 3;
                *left -= 3;
                v
            } else {
                0
            };
            // SAFETY: `slot` is aligned and writable for `LeafItem`.
            unsafe { slot.write(LeafItem { flag, val }) };
            Ok(())
        }

        fn enc_container(
            item: &ContainerItem<'_>,
            w: &mut BitWriter<'_>,
            p: &mut OpenTypeLenPredictor,
            acc_w: &mut u64,
            acc_n: &mut u32,
        ) -> Result<(), CodecError> {
            // Pre-flush for 1-bit opt + 2-bit tag + 3-bit len = 6 bits.
            if *acc_n > 63 - 6 {
                w.write_bits_flush_cold(*acc_w, *acc_n)?;
                *acc_w = 0;
                *acc_n = 0;
            }
            let has_list = item.list.is_some();
            *acc_w = (*acc_w << 3) | (u64::from(has_list) << 2) | u64::from(item.tag & 0x3);
            *acc_n += 3;
            if let Some(sl) = item.list {
                *acc_w = (*acc_w << 3) | (sl.len() as u64);
                *acc_n += 3;
                encode_reg_window_struct_slice_in_window::<LeafItem, 4, _>(
                    w, p, sl, acc_w, acc_n, enc_leaf,
                )?;
            }
            Ok(())
        }

        fn dec_container<'a>(
            r: &mut BitReader<'a>,
            a: &mut BumpArena<'a>,
            slot: &mut MaybeUninit<ContainerItem<'a>>,
            mut buf: u64,
            mut left: i32,
        ) -> RegWinDecodeState {
            let res: Result<(u64, i32), CodecError> = (|| {
                if left < 6 {
                    if left < 0 {
                        return Err(CodecError::UnexpectedEof);
                    }
                    r.commit_window(buf, left as u32);
                    r.refill_window_slow();
                    let (nb, nl) = r.snapshot_window();
                    buf = nb;
                    left = nl as i32;
                }
                let has_list = (buf as i64) < 0;
                buf <<= 1;
                left -= 1;
                let tag = (buf >> 62) as u8;
                buf <<= 2;
                left -= 2;
                let list = if has_list {
                    let len = (buf >> 61) as usize;
                    buf <<= 3;
                    left -= 3;
                    // SAFETY: `dec_leaf` initializes every `LeafItem` slot on `Ok(())`.
                    Some(unsafe {
                        decode_reg_window_struct_slice_in_window::<LeafItem, 4, 1, _>(
                            r, a, len, &mut buf, &mut left, dec_leaf,
                        )?
                    })
                } else {
                    None
                };
                slot.write(ContainerItem { tag, list });
                Ok((buf, left))
            })();
            RegWinDecodeState::from_result(res)
        }

        // 1. Two-level roundtrip across empty and multi-element container slices with leading seed bits.
        let leaves_a = [
            LeafItem { flag: true, val: 5 },
            LeafItem { flag: false, val: 0 },
            LeafItem { flag: true, val: 7 },
        ];
        let leaves_b: [LeafItem; 0] = [];
        let leaves_c = [
            LeafItem { flag: false, val: 0 },
            LeafItem { flag: true, val: 2 },
            LeafItem { flag: true, val: 6 },
            LeafItem { flag: false, val: 0 },
            LeafItem { flag: true, val: 1 },
        ];
        let mut containers: alloc::vec::Vec<ContainerItem<'_>> = alloc::vec::Vec::new();
        for i in 0..25usize {
            let list = match i % 4 {
                0 => Some(&leaves_a[..]),
                1 => None,
                2 => Some(&leaves_b[..]),
                _ => Some(&leaves_c[..]),
            };
            containers.push(ContainerItem {
                tag: (i & 3) as u8,
                list,
            });
        }
        for count in [0usize, 1, 2, 7, 16, 25] {
            let mut wire = [0u8; 256];
            let mut w = BitWriter::new(&mut wire);
            let mut pred = OpenTypeLenPredictor::new();
            encode_reg_window_container_slice(
                &mut w,
                &mut pred,
                &containers[..count],
                count as u64,
                5,
                enc_container,
            )
            .unwrap();
            let (enc_bytes, bit_len) = w.finish_bit_len().unwrap();

            let mut abuf = [0u8; 4096];
            let mut arena = BumpArena::new(&mut abuf);
            let mut r = BitReader::from_bit_slice(BitSlice::from_bytes(enc_bytes, bit_len as u32));
            let dec_cnt = r.read_bits(5).unwrap() as usize;
            assert_eq!(dec_cnt, count);
            // SAFETY: `dec_container` initializes every `ContainerItem` slot on `Ok(())`.
            let got = unsafe {
                decode_reg_window_container_slice::<ContainerItem<'_>, 3, _>(
                    &mut r,
                    &mut arena,
                    dec_cnt,
                    dec_container,
                )
            }
            .unwrap();
            assert_eq!(got, &containers[..count]);
            assert_eq!(r.remaining_bits(), 0);

            // Every truncated prefix `5..bit_len` must return `UnexpectedEof`.
            for trunc_bits in 5..bit_len {
                let tb = trunc_bits.div_ceil(8);
                let mut r_tr = BitReader::from_bit_slice(BitSlice::from_bytes(
                    &enc_bytes[..tb],
                    trunc_bits as u32,
                ));
                let _ = r_tr.read_bits(5).unwrap();
                let mut tbuf = [0u8; 4096];
                let mut ta = BumpArena::new(&mut tbuf);
                // SAFETY: `dec_container` initializes every slot on `Ok(())`.
                let res = unsafe {
                    decode_reg_window_container_slice::<ContainerItem<'_>, 3, _>(
                        &mut r_tr,
                        &mut ta,
                        count,
                        dec_container,
                    )
                };
                assert_eq!(
                    res,
                    Err(CodecError::UnexpectedEof),
                    "count={count} trunc_bits={trunc_bits}/{bit_len}"
                );
            }
        }

        // 2. Register-only EOF precheck rejects negative `left` before bumping `BumpArena`.
        let mut r_neg = BitReader::from_bit_slice(BitSlice::from_bytes(&[0xFF], 2));
        let mut abuf = [0u8; 128];
        let mut arena = BumpArena::new(&mut abuf);
        let mut b = 0u64;
        let mut l = -1i32;
        // SAFETY: closure initializes slot on `Ok(())`.
        let err_neg = unsafe {
            decode_reg_window_struct_slice_in_window::<LeafItem, 4, 1, _>(
                &mut r_neg, &mut arena, 1, &mut b, &mut l, dec_leaf,
            )
        };
        assert_eq!(err_neg, Err(CodecError::UnexpectedEof));
        assert_eq!(arena.used(), 0);

        // 3. Container slice drops already-initialized `Drop` elements cleanly on mid-loop error.
        struct DropC<'c>(&'c Cell<usize>);
        impl Drop for DropC<'_> {
            fn drop(&mut self) {
                self.0.set(self.0.get() + 1);
            }
        }
        let drops = Cell::new(0usize);
        let wire = [0u8; 16];
        let mut rd = BitReader::new(&wire);
        let mut dbuf = [0u8; 512];
        let mut darena = BumpArena::new(&mut dbuf);
        let mut idx = 0usize;
        // SAFETY: writes `DropC` whenever returning `Ok(())`.
        let err_drop: Result<&[DropC<'_>], CodecError> = unsafe {
            decode_reg_window_container_slice::<DropC<'_>, 2, _>(
                &mut rd,
                &mut darena,
                8,
                |_r, _a, slot, mut buf, mut left| {
                    buf <<= 2;
                    left -= 2;
                    if idx == 3 {
                        return RegWinDecodeState::err(CodecError::InvalidConstraint);
                    }
                    idx += 1;
                    slot.write(DropC(&drops));
                    RegWinDecodeState::ok(buf, left)
                },
            )
        };
        assert_eq!(err_drop.err(), Some(CodecError::InvalidConstraint));
        assert_eq!(drops.get(), 3);
    }
}
