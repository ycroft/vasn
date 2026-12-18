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
use vasn_simd::ops::{batch_int, char_str, ioc_u16};
use vasn_simd::{
    BitReader, BitSlice, BitWriter, BumpArena, CodecError, OpenTypeLenPredictor,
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
    if extensible && reader.read_bit()? {
        let ext = decode_normally_small_nonneg_int(reader)?;
        let ext_u32 = u32::try_from(ext).map_err(|_| CodecError::InvalidEnumIndex)?;
        return Ok(EnumIndex::Extension(ext_u32));
    }
    if root_count == 1 {
        return Ok(EnumIndex::Root(0));
    }
    let bits = uper_bit_width(root_count as u64);
    let idx = reader.read_bits(bits)? as u32;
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
            if extensible {
                writer.write_bit(false)?;
            }
            if root_count > 1 {
                let bits = uper_bit_width(root_count as u64);
                writer.write_bits(idx as u64, bits)?;
            }
            Ok(())
        }
        EnumIndex::Extension(idx) => {
            if !extensible {
                return Err(CodecError::InvalidEnumIndex);
            }
            writer.write_bit(true)?;
            encode_normally_small_nonneg_int(writer, idx as u64)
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
/// octet-aligned and `bit_len` is a multiple of 8; otherwise uses SIMD `bit_copy` into `arena`).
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
    let byte_len = bit_len.div_ceil(8);
    let dst = arena.alloc_bytes(byte_len, 1)?;
    let full_bytes = bit_len >> 3;
    let rem_bits = (bit_len & 7) as u32;
    if full_bytes > 0 {
        reader.read_unaligned_bytes(&mut dst[..full_bytes])?;
    }
    if rem_bits > 0 {
        let tail = reader.read_bits(rem_bits)? as u8;
        dst[full_bytes] = tail << (8 - rem_bits);
    }
    Ok(BitSlice::from_bytes(dst, bit_len_u32))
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
    let dst = arena.alloc_bytes(total_bytes, 1)?;

    // Pass 2: stream fragments directly into `dst` via SIMD `bit_copy`.
    // Every fragment chunk `m * 16384` bits is an exact multiple of 8 bits (`m * 2048` bytes).
    let mut byte_off = first_chunk >> 3;
    reader.read_unaligned_bytes(&mut dst[..byte_off])?;
    loop {
        match decode_length_unconstrained(reader)? {
            LengthDeterminant::Complete(tail) => {
                let full_bytes = tail >> 3;
                let rem_bits = (tail & 7) as u32;
                if full_bytes > 0 {
                    reader.read_unaligned_bytes(&mut dst[byte_off..byte_off + full_bytes])?;
                    byte_off += full_bytes;
                }
                if rem_bits > 0 {
                    let rem = reader.read_bits(rem_bits)? as u8;
                    dst[byte_off] = rem << (8 - rem_bits);
                }
                break;
            }
            LengthDeterminant::Fragment(chunk) => {
                let chunk_bytes = chunk >> 3;
                reader.read_unaligned_bytes(&mut dst[byte_off..byte_off + chunk_bytes])?;
                byte_off += chunk_bytes;
            }
        }
    }
    Ok(BitSlice::from_bytes(dst, total_bits_u32))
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
    let total_bits = bits.bit_len as usize;
    let mut bit_off = 0usize;
    loop {
        match encode_length_unconstrained(writer, total_bits - bit_off)? {
            LengthDeterminant::Complete(tail) => {
                write_raw_bits_from_bytes(writer, &bits.bytes[bit_off >> 3..], tail)?;
                return Ok(());
            }
            LengthDeterminant::Fragment(chunk) => {
                let byte_off = bit_off >> 3;
                let chunk_bytes = chunk >> 3;
                writer.write_unaligned_bytes(&bits.bytes[byte_off..byte_off + chunk_bytes])?;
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
    let bit_len = bits.bit_len as usize;
    if bit_len > bits.bytes.len().saturating_mul(8) {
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
            write_raw_bits_from_bytes(writer, bits.bytes, bit_len)
        }
        _ => encode_bit_string_unconstrained(writer, bits),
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

/// Internal helper: reads `len` octets (zero-copy if octet-aligned, else SIMD `bit_copy` into `arena`).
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
    let dst = arena.alloc_bytes(len, 1)?;
    reader.read_unaligned_bytes(dst)?;
    Ok(dst)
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
    let dst = arena.alloc_bytes(total_bytes, 1)?;
    let mut off = first_chunk;
    reader.read_unaligned_bytes(&mut dst[..off])?;
    loop {
        match decode_length_unconstrained(reader)? {
            LengthDeterminant::Complete(tail) => {
                if tail > 0 {
                    reader.read_unaligned_bytes(&mut dst[off..off + tail])?;
                }
                break;
            }
            LengthDeterminant::Fragment(chunk) => {
                reader.read_unaligned_bytes(&mut dst[off..off + chunk])?;
                off += chunk;
            }
        }
    }
    Ok(dst)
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
    if count == 0 {
        return Ok(&[]);
    }
    if range == 1 {
        let out = arena.alloc_slice_with(count, |_| Ok(lb))?;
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
    if lb != 0 {
        for v in out.iter_mut() {
            *v = v.wrapping_add(lb);
        }
    }
    Ok(out)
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
    if values.is_empty() {
        return Ok(());
    }

    // Branchless auto-vectorizable range validation (`lb <= v <= lb + range - 1`).
    if lb == 0 && range == 65536 {
        // Full `u16` domain: all values are valid.
    } else if lb == 0 && (range & (range - 1)) == 0 {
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
            max_off = max_off.max(v.wrapping_sub(lb));
        }
        if max_off > limit {
            return Err(CodecError::InvalidConstraint);
        }
    }

    if range == 1 {
        return Ok(());
    }

    let k = uper_bit_width(range as u64);
    if lb != 0 {
        return encode_batch_u16_shifted_lb(writer, values, lb, k);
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
    if count == 0 {
        return Ok(&[]);
    }
    if range == 1 {
        let out = arena.alloc_bytes(count, 1)?;
        out.fill(lb);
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
    if lb == 0 && range == 256 && reader.is_octet_aligned() {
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
    if lb != 0 {
        for v in out.iter_mut() {
            *v = v.wrapping_add(lb);
        }
    }
    Ok(out)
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
    if values.is_empty() {
        return Ok(());
    }

    if lb == 0 && range == 256 {
        return writer.write_unaligned_bytes(values);
    } else if lb == 0 && (range & (range - 1)) == 0 {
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
            max_off = max_off.max(v.wrapping_sub(lb));
        }
        if max_off > limit {
            return Err(CodecError::InvalidConstraint);
        }
    }

    if range == 1 {
        return Ok(());
    }

    let k = uper_bit_width(range as u64);
    if lb != 0 {
        return encode_batch_u8_shifted_lb(writer, values, lb, k);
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

/// Encodes a Tier 2 hot UPER Open Type field (`X.691 §11.2`, `§11.1.3.1`) in-place, passing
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
/// eliminate per-IE monomorphization `.text` bloat on Tier 0/1 & cold paths with a single call hop.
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
}
