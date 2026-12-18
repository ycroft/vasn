//! Restricted character string validators and 4-bit / 7-bit bulk packers (`AGENTS.md §4.3`).
//!
//! Implements ITU-T X.680 / X.691 §30 character set validation and packing across all 6 ISAs
//! (`SVE`, `NEON`, `AVX-512`, `AVX2`, `SSE4.2`, `SWAR`):
//! - `validate_ia5`: IA5String (`0x00..=0x7F`)
//! - `validate_visible`: VisibleString (`0x20..=0x7E`)
//! - `validate_printable`: PrintableString (X.680 Table 10, 74 characters)
//! - `validate_numeric`: NumericString (`' '` and `'0'..='9'`)
//! - `pack_numeric_4bit` / `unpack_numeric_4bit` (X.691 §30.5.4: `' '=0, '0'=1..'9'=10`)
//! - `pack_7bit` / `unpack_7bit` (UPER 7-bit IA5/Visible/Printable bulk packing)

use crate::rt::CodecError;

/// Computes the 16-byte low-nibble bitmask table for X.680 Table 10 `PrintableString`.
///
/// For any byte `b` (`0..=255`), `b` is valid PrintableString iff
/// `(PRINTABLE_LO_MASK[(b & 0x0F) as usize] & PRINTABLE_HI_BIT[(b >> 4) as usize]) != 0`.
const fn build_printable_lo_mask() -> [u8; 16] {
    let mut lut = [0u8; 16];
    let mut b = 0u16;
    while b < 128 {
        if swar::is_printable_byte(b as u8) {
            let lo = (b & 0x0F) as usize;
            let hi = (b >> 4) as u8;
            lut[lo] |= 1u8 << hi;
        }
        b += 1;
    }
    lut
}

/// Low-nibble bitmask table for vectorized PrintableString validation.
#[allow(dead_code)]
const PRINTABLE_LO_MASK: [u8; 16] = build_printable_lo_mask();

/// High-nibble bit table (`1 << hi` for `hi in 0..=7`, `0` for `hi in 8..=15`).
#[allow(dead_code)]
const PRINTABLE_HI_BIT: [u8; 16] = [
    0x01, 0x02, 0x04, 0x08, 0x10, 0x20, 0x40, 0x80, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
];

/// Portable SWAR reference oracle for character string validation and packing.
pub mod swar {
    use crate::rt::CodecError;

    /// Returns `true` if `b` is a valid X.680 Table 10 `PrintableString` character.
    #[inline]
    pub const fn is_printable_byte(b: u8) -> bool {
        matches!(
            b,
            b'A'..=b'Z'
                | b'a'..=b'z'
                | b'0'..=b'9'
                | b' '
                | b'\''
                | b'('
                | b')'
                | b'+'
                | b','
                | b'-'
                | b'.'
                | b'/'
                | b':'
                | b'='
                | b'?'
        )
    }

    /// Validates that every byte in `bytes` is a valid `IA5String` character (`0x00..=0x7F`).
    pub fn validate_ia5(bytes: &[u8]) -> bool {
        let mut i = 0usize;
        let len = bytes.len();
        let mut acc = 0u64;
        while i + 8 <= len {
            // SAFETY: `i + 8 <= len` guarantees 8 readable bytes in `bytes`.
            let word = unsafe { core::ptr::read_unaligned(bytes.as_ptr().add(i).cast::<u64>()) };
            acc |= word;
            i += 8;
        }
        if (acc & 0x8080_8080_8080_8080) != 0 {
            return false;
        }
        while i < len {
            if bytes[i] >= 0x80 {
                return false;
            }
            i += 1;
        }
        true
    }

    /// Validates that every byte in `bytes` is a valid `VisibleString` character (`0x20..=0x7E`).
    pub fn validate_visible(bytes: &[u8]) -> bool {
        for &b in bytes {
            if b.wrapping_sub(0x20) > 0x5E {
                return false;
            }
        }
        true
    }

    /// Validates that every byte in `bytes` is a valid `PrintableString` character (X.680 Table 10).
    pub fn validate_printable(bytes: &[u8]) -> bool {
        for &b in bytes {
            if !is_printable_byte(b) {
                return false;
            }
        }
        true
    }

    /// Validates that every byte in `bytes` is a valid `NumericString` character (`' '` or `'0'..='9'`).
    pub fn validate_numeric(bytes: &[u8]) -> bool {
        for &b in bytes {
            if b != b' ' && b.wrapping_sub(b'0') > 9 {
                return false;
            }
        }
        true
    }

    /// Packs `NumericString` characters into 4-bit MSB-first nibbles per X.691 §30.5.4
    /// (`' ' -> 0`, `'0'..='9' -> 1..=10`). Returns the number of bytes written to `dst`.
    pub fn pack_numeric_4bit(src: &[u8], dst: &mut [u8]) -> Result<usize, CodecError> {
        let out_bytes = src.len().div_ceil(2);
        if dst.len() < out_bytes {
            return Err(CodecError::BufferTooSmall);
        }
        if !validate_numeric(src) {
            return Err(CodecError::InvalidCharacter);
        }
        pack_numeric_4bit_validated_swar(src, dst);
        Ok(out_bytes)
    }

    #[inline]
    pub(super) fn pack_numeric_4bit_validated_swar(src: &[u8], dst: &mut [u8]) {
        let pairs = src.len() >> 1;
        for i in 0..pairs {
            let hi = src[i * 2].saturating_sub(0x2F);
            let lo = src[i * 2 + 1].saturating_sub(0x2F);
            dst[i] = (hi << 4) | lo;
        }
        if (src.len() & 1) != 0 {
            dst[pairs] = src[pairs * 2].saturating_sub(0x2F) << 4;
        }
    }

    /// Unpacks `char_count` 4-bit `NumericString` characters per X.691 §30.5.4 into `dst`.
    pub fn unpack_numeric_4bit(
        src: &[u8],
        char_count: usize,
        dst: &mut [u8],
    ) -> Result<(), CodecError> {
        let in_bytes = char_count.div_ceil(2);
        if src.len() < in_bytes {
            return Err(CodecError::UnexpectedEof);
        }
        if dst.len() < char_count {
            return Err(CodecError::BufferTooSmall);
        }
        let pairs = char_count >> 1;
        for i in 0..pairs {
            let b = src[i];
            let hi = b >> 4;
            let lo = b & 0x0F;
            if hi > 10 || lo > 10 {
                return Err(CodecError::InvalidCharacter);
            }
            dst[i * 2] = if hi == 0 { b' ' } else { b'0' + (hi - 1) };
            dst[i * 2 + 1] = if lo == 0 { b' ' } else { b'0' + (lo - 1) };
        }
        if (char_count & 1) != 0 {
            let hi = src[pairs] >> 4;
            if hi > 10 {
                return Err(CodecError::InvalidCharacter);
            }
            dst[pairs * 2] = if hi == 0 { b' ' } else { b'0' + (hi - 1) };
        }
        Ok(())
    }

    /// Packs 7-bit ASCII characters (`IA5String`/`VisibleString`/`PrintableString`) MSB-first into
    /// `dst` (zero-padding trailing partial bits). Returns the number of bytes written.
    pub fn pack_7bit(src: &[u8], dst: &mut [u8]) -> Result<usize, CodecError> {
        let total_bits = src
            .len()
            .checked_mul(7)
            .ok_or(CodecError::BufferTooSmall)?;
        let out_bytes = total_bits.div_ceil(8);
        if dst.len() < out_bytes {
            return Err(CodecError::BufferTooSmall);
        }
        if !validate_ia5(src) {
            return Err(CodecError::InvalidCharacter);
        }
        pack_7bit_validated_swar(src, dst);
        Ok(out_bytes)
    }

    #[inline]
    pub(super) fn pack_7bit_validated_swar(src: &[u8], dst: &mut [u8]) {
        let mut s = 0usize;
        let mut d = 0usize;
        while s + 8 <= src.len() {
            let packed: u64 = ((src[s] as u64) << 57)
                | ((src[s + 1] as u64) << 50)
                | ((src[s + 2] as u64) << 43)
                | ((src[s + 3] as u64) << 36)
                | ((src[s + 4] as u64) << 29)
                | ((src[s + 5] as u64) << 22)
                | ((src[s + 6] as u64) << 15)
                | ((src[s + 7] as u64) << 8);
            dst[d..d + 7].copy_from_slice(&packed.to_be_bytes()[..7]);
            s += 8;
            d += 7;
        }
        let rem = src.len() - s;
        if rem > 0 {
            let mut acc = 0u64;
            let mut shift = 57u32;
            for i in 0..rem {
                acc |= (src[s + i] as u64) << shift;
                shift = shift.saturating_sub(7);
            }
            let tail_bytes = (rem * 7).div_ceil(8);
            dst[d..d + tail_bytes].copy_from_slice(&acc.to_be_bytes()[..tail_bytes]);
        }
    }

    /// Unpacks `char_count` MSB-first 7-bit characters from `src` into `dst`.
    pub fn unpack_7bit(src: &[u8], char_count: usize, dst: &mut [u8]) -> Result<(), CodecError> {
        let total_bits = char_count
            .checked_mul(7)
            .ok_or(CodecError::UnexpectedEof)?;
        let in_bytes = total_bits.div_ceil(8);
        if src.len() < in_bytes {
            return Err(CodecError::UnexpectedEof);
        }
        if dst.len() < char_count {
            return Err(CodecError::BufferTooSmall);
        }
        unpack_7bit_unchecked_swar(src, char_count, dst);
        Ok(())
    }

    #[inline]
    pub(super) fn unpack_7bit_unchecked_swar(src: &[u8], char_count: usize, dst: &mut [u8]) {
        let mut s = 0usize;
        let mut d = 0usize;
        while d + 8 <= char_count {
            let mut buf = [0u8; 8];
            buf[..7].copy_from_slice(&src[s..s + 7]);
            let w = u64::from_be_bytes(buf);
            dst[d] = ((w >> 57) & 0x7F) as u8;
            dst[d + 1] = ((w >> 50) & 0x7F) as u8;
            dst[d + 2] = ((w >> 43) & 0x7F) as u8;
            dst[d + 3] = ((w >> 36) & 0x7F) as u8;
            dst[d + 4] = ((w >> 29) & 0x7F) as u8;
            dst[d + 5] = ((w >> 22) & 0x7F) as u8;
            dst[d + 6] = ((w >> 15) & 0x7F) as u8;
            dst[d + 7] = ((w >> 8) & 0x7F) as u8;
            s += 7;
            d += 8;
        }
        let rem = char_count - d;
        if rem > 0 {
            let tail_bytes = (rem * 7).div_ceil(8);
            let mut buf = [0u8; 8];
            buf[..tail_bytes].copy_from_slice(&src[s..s + tail_bytes]);
            let w = u64::from_be_bytes(buf);
            for i in 0..rem {
                dst[d + i] = ((w >> (57 - i * 7)) & 0x7F) as u8;
            }
        }
    }
}

// ---------------------------------------------------------------------------
// SVE (aarch64 + sve) VLA kernels
// ---------------------------------------------------------------------------

#[cfg(all(target_arch = "aarch64", target_feature = "sve"))]
mod sve {
    use super::{PRINTABLE_HI_BIT, PRINTABLE_LO_MASK};

    #[inline]
    pub fn validate_ia5(bytes: &[u8]) -> bool {
        let len = bytes.len();
        if len == 0 {
            return true;
        }
        let ptr = bytes.as_ptr();
        let mut idx = 0usize;
        let mut acc: u32 = 0;
        // SAFETY: `target_feature = "sve"` is statically enabled; `whilelt p0.b, idx, len` bounds
        // all loads strictly to `[0..len)` inside `bytes`.
        unsafe {
            core::arch::asm!(
                "dup z1.b, #0",
                "1:",
                "whilelt p0.b, {idx}, {len}",
                "b.none 2f",
                "ld1b z0.b, p0/z, [{ptr}, {idx}]",
                "orr z1.d, z1.d, z0.d",
                "incb {idx}",
                "b 1b",
                "2:",
                "ptrue p0.b",
                "orv b0, p0, z1.b",
                "umov {acc:w}, v0.b[0]",
                idx = inout(reg) idx,
                len = in(reg) len,
                ptr = in(reg) ptr,
                acc = inout(reg) acc,
                out("z0") _,
                out("z1") _,
                out("p0") _,
                options(nostack, readonly),
            );
        }
        let _ = idx;
        (acc & 0x80) == 0
    }

    #[inline]
    pub fn validate_visible(bytes: &[u8]) -> bool {
        let len = bytes.len();
        if len == 0 {
            return true;
        }
        let ptr = bytes.as_ptr();
        let mut idx = 0usize;
        let mut ok: u64 = 1;
        // SAFETY: `target_feature = "sve"` is statically enabled; `whilelt p0.b, idx, len` bounds
        // all loads strictly to `[0..len)` inside `bytes`.
        unsafe {
            core::arch::asm!(
                "1:",
                "whilelt p0.b, {idx}, {len}",
                "b.none 3f",
                "ld1b z0.b, p0/z, [{ptr}, {idx}]",
                "sub z0.b, z0.b, #0x20",
                "cmphi p1.b, p0/z, z0.b, #0x5e",
                "b.any 2f",
                "incb {idx}",
                "b 1b",
                "2:",
                "mov {ok}, #0",
                "3:",
                idx = inout(reg) idx,
                len = in(reg) len,
                ptr = in(reg) ptr,
                ok = inout(reg) ok,
                out("z0") _,
                out("p0") _,
                out("p1") _,
                options(nostack, readonly),
            );
        }
        let _ = idx;
        ok != 0
    }

    #[inline]
    pub fn validate_numeric(bytes: &[u8]) -> bool {
        let len = bytes.len();
        if len == 0 {
            return true;
        }
        let ptr = bytes.as_ptr();
        let mut idx = 0usize;
        let mut ok: u64 = 1;
        // SAFETY: `target_feature = "sve"` is statically enabled; `whilelt p0.b, idx, len` bounds
        // all loads strictly to `[0..len)` inside `bytes`.
        unsafe {
            core::arch::asm!(
                "dup z2.b, #0x20",
                "1:",
                "whilelt p0.b, {idx}, {len}",
                "b.none 3f",
                "ld1b z0.b, p0/z, [{ptr}, {idx}]",
                "cmpeq p1.b, p0/z, z0.b, z2.b",
                "sub z0.b, z0.b, #0x30",
                "cmpls p2.b, p0/z, z0.b, #9",
                "orr p1.b, p0/z, p1.b, p2.b",
                "bics p2.b, p0/z, p0.b, p1.b",
                "b.any 2f",
                "incb {idx}",
                "b 1b",
                "2:",
                "mov {ok}, #0",
                "3:",
                idx = inout(reg) idx,
                len = in(reg) len,
                ptr = in(reg) ptr,
                ok = inout(reg) ok,
                out("z0") _,
                out("z2") _,
                out("p0") _,
                out("p1") _,
                out("p2") _,
                options(nostack, readonly),
            );
        }
        let _ = idx;
        ok != 0
    }

    #[inline]
    pub fn validate_printable(bytes: &[u8]) -> bool {
        let len = bytes.len();
        if len == 0 {
            return true;
        }
        let ptr = bytes.as_ptr();
        let lo_ptr = PRINTABLE_LO_MASK.as_ptr();
        let hi_ptr = PRINTABLE_HI_BIT.as_ptr();
        let mut idx = 0usize;
        let mut ok: u64 = 1;
        // SAFETY: `target_feature = "sve"` is statically enabled. `lo_ptr` and `hi_ptr` point to
        // static 16-byte tables loaded into `q2`/`q3` (low 128 bits of `z2`/`z3`), and `tbl`
        // indexes strictly into `0..=15`. `whilelt p0.b` restricts `ld1b` to `[0..len)`.
        unsafe {
            core::arch::asm!(
                "ldr q2, [{lo_ptr}]",
                "ldr q3, [{hi_ptr}]",
                "1:",
                "whilelt p0.b, {idx}, {len}",
                "b.none 3f",
                "ld1b z0.b, p0/z, [{ptr}, {idx}]",
                "mov z4.d, z0.d",
                "and z4.b, z4.b, #0xf",
                "lsr z5.b, z0.b, #4",
                "tbl z4.b, z2.b, z4.b",
                "tbl z5.b, z3.b, z5.b",
                "and z4.d, z4.d, z5.d",
                "cmpeq p1.b, p0/z, z4.b, #0",
                "b.any 2f",
                "incb {idx}",
                "b 1b",
                "2:",
                "mov {ok}, #0",
                "3:",
                idx = inout(reg) idx,
                len = in(reg) len,
                ptr = in(reg) ptr,
                lo_ptr = in(reg) lo_ptr,
                hi_ptr = in(reg) hi_ptr,
                ok = inout(reg) ok,
                out("z0") _,
                out("z2") _,
                out("z3") _,
                out("z4") _,
                out("z5") _,
                out("p0") _,
                out("p1") _,
                options(nostack, readonly),
            );
        }
        let _ = idx;
        ok != 0
    }
}

// ---------------------------------------------------------------------------
// NEON (aarch64 + neon) kernels
// ---------------------------------------------------------------------------

#[cfg(all(
    target_arch = "aarch64",
    not(target_feature = "sve"),
    target_feature = "neon"
))]
mod neon {
    use super::{PRINTABLE_HI_BIT, PRINTABLE_LO_MASK, swar};
    use core::arch::aarch64::{
        vandq_u8, vceqq_u8, vcleq_u8, vdupq_n_u8, vld1q_u8, vmaxvq_u8, vminvq_u8, vorrq_u8,
        vqtbl1q_u8, vshrq_n_u8, vsubq_u8,
    };

    #[inline]
    pub fn validate_ia5(bytes: &[u8]) -> bool {
        let len = bytes.len();
        let mut i = 0usize;
        // SAFETY: NEON is statically enabled; `i + 16 <= len` proves 16-byte loads are in bounds.
        unsafe {
            let mut acc = vdupq_n_u8(0);
            while i + 16 <= len {
                acc = vorrq_u8(acc, vld1q_u8(bytes.as_ptr().add(i)));
                i += 16;
            }
            if (vmaxvq_u8(acc) & 0x80) != 0 {
                return false;
            }
        }
        swar::validate_ia5(&bytes[i..])
    }

    #[inline]
    pub fn validate_visible(bytes: &[u8]) -> bool {
        let len = bytes.len();
        let mut i = 0usize;
        // SAFETY: NEON is statically enabled; `i + 16 <= len` proves 16-byte loads are in bounds.
        unsafe {
            let v20 = vdupq_n_u8(0x20);
            let v5e = vdupq_n_u8(0x5E);
            while i + 16 <= len {
                let v = vld1q_u8(bytes.as_ptr().add(i));
                let ok = vcleq_u8(vsubq_u8(v, v20), v5e);
                if vminvq_u8(ok) == 0 {
                    return false;
                }
                i += 16;
            }
        }
        swar::validate_visible(&bytes[i..])
    }

    #[inline]
    pub fn validate_numeric(bytes: &[u8]) -> bool {
        let len = bytes.len();
        let mut i = 0usize;
        // SAFETY: NEON is statically enabled; `i + 16 <= len` proves 16-byte loads are in bounds.
        unsafe {
            let vspace = vdupq_n_u8(b' ');
            let vzero = vdupq_n_u8(b'0');
            let vnine = vdupq_n_u8(9);
            while i + 16 <= len {
                let v = vld1q_u8(bytes.as_ptr().add(i));
                let is_sp = vceqq_u8(v, vspace);
                let is_dg = vcleq_u8(vsubq_u8(v, vzero), vnine);
                if vminvq_u8(vorrq_u8(is_sp, is_dg)) == 0 {
                    return false;
                }
                i += 16;
            }
        }
        swar::validate_numeric(&bytes[i..])
    }

    #[inline]
    pub fn validate_printable(bytes: &[u8]) -> bool {
        let len = bytes.len();
        let mut i = 0usize;
        // SAFETY: NEON is statically enabled; static 16-byte LUTs and `i + 16 <= len` loads are
        // strictly in bounds.
        unsafe {
            let lo_lut = vld1q_u8(PRINTABLE_LO_MASK.as_ptr());
            let hi_lut = vld1q_u8(PRINTABLE_HI_BIT.as_ptr());
            let mask0f = vdupq_n_u8(0x0F);
            while i + 16 <= len {
                let v = vld1q_u8(bytes.as_ptr().add(i));
                let lo = vqtbl1q_u8(lo_lut, vandq_u8(v, mask0f));
                let hi = vqtbl1q_u8(hi_lut, vshrq_n_u8::<4>(v));
                if vminvq_u8(vandq_u8(lo, hi)) == 0 {
                    return false;
                }
                i += 16;
            }
        }
        swar::validate_printable(&bytes[i..])
    }
}

// ---------------------------------------------------------------------------
// AVX-512 (x86_64 + avx512f + avx512bw + avx512vl) kernels
// ---------------------------------------------------------------------------

#[cfg(all(
    target_arch = "x86_64",
    target_feature = "avx512f",
    target_feature = "avx512bw",
    target_feature = "avx512vl"
))]
#[allow(clippy::incompatible_msrv)]
mod avx512 {
    use super::{PRINTABLE_HI_BIT, PRINTABLE_LO_MASK, swar};
    use core::arch::x86_64::{
        _mm_loadu_si128, _mm512_and_si512, _mm512_broadcast_i32x4, _mm512_cmpeq_epi8_mask,
        _mm512_cmpgt_epu8_mask, _mm512_cmple_epu8_mask, _mm512_loadu_si512, _mm512_movepi8_mask,
        _mm512_or_si512, _mm512_set1_epi8, _mm512_setzero_si512, _mm512_shuffle_epi8,
        _mm512_srli_epi16, _mm512_sub_epi8,
    };

    #[inline]
    pub fn validate_ia5(bytes: &[u8]) -> bool {
        let len = bytes.len();
        let mut i = 0usize;
        // SAFETY: AVX-512F/BW/VL are statically enabled; `i + 64 <= len` proves 64-byte loads.
        unsafe {
            let mut acc = _mm512_setzero_si512();
            while i + 64 <= len {
                acc = _mm512_or_si512(acc, _mm512_loadu_si512(bytes.as_ptr().add(i).cast()));
                i += 64;
            }
            if _mm512_movepi8_mask(acc) != 0 {
                return false;
            }
        }
        swar::validate_ia5(&bytes[i..])
    }

    #[inline]
    pub fn validate_visible(bytes: &[u8]) -> bool {
        let len = bytes.len();
        let mut i = 0usize;
        // SAFETY: AVX-512F/BW/VL are statically enabled; `i + 64 <= len` proves 64-byte loads.
        unsafe {
            let v20 = _mm512_set1_epi8(0x20);
            let v5e = _mm512_set1_epi8(0x5E);
            while i + 64 <= len {
                let v = _mm512_loadu_si512(bytes.as_ptr().add(i).cast());
                if _mm512_cmpgt_epu8_mask(_mm512_sub_epi8(v, v20), v5e) != 0 {
                    return false;
                }
                i += 64;
            }
        }
        swar::validate_visible(&bytes[i..])
    }

    #[inline]
    pub fn validate_numeric(bytes: &[u8]) -> bool {
        let len = bytes.len();
        let mut i = 0usize;
        // SAFETY: AVX-512F/BW/VL are statically enabled; `i + 64 <= len` proves 64-byte loads.
        unsafe {
            let vspace = _mm512_set1_epi8(b' ' as i8);
            let vzero = _mm512_set1_epi8(b'0' as i8);
            let vnine = _mm512_set1_epi8(9);
            while i + 64 <= len {
                let v = _mm512_loadu_si512(bytes.as_ptr().add(i).cast());
                let is_sp = _mm512_cmpeq_epi8_mask(v, vspace);
                let is_dg = _mm512_cmple_epu8_mask(_mm512_sub_epi8(v, vzero), vnine);
                if (is_sp | is_dg) != u64::MAX {
                    return false;
                }
                i += 64;
            }
        }
        swar::validate_numeric(&bytes[i..])
    }

    #[inline]
    pub fn validate_printable(bytes: &[u8]) -> bool {
        let len = bytes.len();
        let mut i = 0usize;
        // SAFETY: AVX-512F/BW/VL are statically enabled; static 16-byte LUTs and `i + 64 <= len`
        // loads are strictly in bounds.
        unsafe {
            let lo_lut = _mm512_broadcast_i32x4(_mm_loadu_si128(PRINTABLE_LO_MASK.as_ptr().cast()));
            let hi_lut = _mm512_broadcast_i32x4(_mm_loadu_si128(PRINTABLE_HI_BIT.as_ptr().cast()));
            let mask0f = _mm512_set1_epi8(0x0F);
            let zero = _mm512_setzero_si512();
            while i + 64 <= len {
                let v = _mm512_loadu_si512(bytes.as_ptr().add(i).cast());
                let lo = _mm512_shuffle_epi8(lo_lut, _mm512_and_si512(v, mask0f));
                let hi = _mm512_shuffle_epi8(hi_lut, _mm512_and_si512(_mm512_srli_epi16(v, 4), mask0f));
                if _mm512_cmpeq_epi8_mask(_mm512_and_si512(lo, hi), zero) != 0 {
                    return false;
                }
                i += 64;
            }
        }
        swar::validate_printable(&bytes[i..])
    }
}

// ---------------------------------------------------------------------------
// AVX2 (x86_64 + avx2) kernels
// ---------------------------------------------------------------------------

#[cfg(all(
    target_arch = "x86_64",
    not(all(
        target_feature = "avx512f",
        target_feature = "avx512bw",
        target_feature = "avx512vl"
    )),
    target_feature = "avx2"
))]
mod avx2 {
    use super::{PRINTABLE_HI_BIT, PRINTABLE_LO_MASK, swar};
    use core::arch::x86_64::{
        _mm_loadu_si128, _mm256_add_epi8, _mm256_and_si256, _mm256_broadcastsi128_si256,
        _mm256_cmpeq_epi8, _mm256_cmpgt_epi8, _mm256_loadu_si256, _mm256_movemask_epi8,
        _mm256_or_si256, _mm256_set1_epi8, _mm256_setzero_si256, _mm256_shuffle_epi8,
        _mm256_srli_epi16,
    };

    #[inline]
    pub fn validate_ia5(bytes: &[u8]) -> bool {
        let len = bytes.len();
        let mut i = 0usize;
        // SAFETY: AVX2 is statically enabled; `i + 32 <= len` proves 32-byte loads are in bounds.
        unsafe {
            let mut acc = _mm256_setzero_si256();
            while i + 32 <= len {
                acc = _mm256_or_si256(acc, _mm256_loadu_si256(bytes.as_ptr().add(i).cast()));
                i += 32;
            }
            if _mm256_movemask_epi8(acc) != 0 {
                return false;
            }
        }
        swar::validate_ia5(&bytes[i..])
    }

    #[inline]
    pub fn validate_visible(bytes: &[u8]) -> bool {
        let len = bytes.len();
        let mut i = 0usize;
        // SAFETY: AVX2 is statically enabled; `i + 32 <= len` proves 32-byte loads are in bounds.
        // Valid iff `(b + 0x60) as i8 < -33` (`-34 = 0xDE = 0x7E + 0x60`).
        unsafe {
            let add60 = _mm256_set1_epi8(0x60);
            let limit = _mm256_set1_epi8(-33);
            while i + 32 <= len {
                let v = _mm256_loadu_si256(bytes.as_ptr().add(i).cast());
                let shifted = _mm256_add_epi8(v, add60);
                // `limit > shifted` iff `shifted < -33`.
                let ok = _mm256_cmpgt_epi8(limit, shifted);
                if _mm256_movemask_epi8(ok) as u32 != u32::MAX {
                    return false;
                }
                i += 32;
            }
        }
        swar::validate_visible(&bytes[i..])
    }

    #[inline]
    pub fn validate_numeric(bytes: &[u8]) -> bool {
        let len = bytes.len();
        let mut i = 0usize;
        // SAFETY: AVX2 is statically enabled; `i + 32 <= len` proves 32-byte loads are in bounds.
        // Digit iff `(b + 0x50) as i8 < -118` (`0x30+0x50 = -128`, `0x39+0x50 = -119`).
        unsafe {
            let vspace = _mm256_set1_epi8(b' ' as i8);
            let add50 = _mm256_set1_epi8(0x50);
            let limit = _mm256_set1_epi8(-118);
            while i + 32 <= len {
                let v = _mm256_loadu_si256(bytes.as_ptr().add(i).cast());
                let is_sp = _mm256_cmpeq_epi8(v, vspace);
                let is_dg = _mm256_cmpgt_epi8(limit, _mm256_add_epi8(v, add50));
                if _mm256_movemask_epi8(_mm256_or_si256(is_sp, is_dg)) as u32 != u32::MAX {
                    return false;
                }
                i += 32;
            }
        }
        swar::validate_numeric(&bytes[i..])
    }

    #[inline]
    pub fn validate_printable(bytes: &[u8]) -> bool {
        let len = bytes.len();
        let mut i = 0usize;
        // SAFETY: AVX2 is statically enabled; static 16-byte LUTs and `i + 32 <= len` loads are
        // strictly in bounds.
        unsafe {
            let lo_lut = _mm256_broadcastsi128_si256(_mm_loadu_si128(PRINTABLE_LO_MASK.as_ptr().cast()));
            let hi_lut = _mm256_broadcastsi128_si256(_mm_loadu_si128(PRINTABLE_HI_BIT.as_ptr().cast()));
            let mask0f = _mm256_set1_epi8(0x0F);
            let zero = _mm256_setzero_si256();
            while i + 32 <= len {
                let v = _mm256_loadu_si256(bytes.as_ptr().add(i).cast());
                let lo = _mm256_shuffle_epi8(lo_lut, _mm256_and_si256(v, mask0f));
                let hi = _mm256_shuffle_epi8(hi_lut, _mm256_and_si256(_mm256_srli_epi16(v, 4), mask0f));
                let bad = _mm256_cmpeq_epi8(_mm256_and_si256(lo, hi), zero);
                if _mm256_movemask_epi8(bad) != 0 {
                    return false;
                }
                i += 32;
            }
        }
        swar::validate_printable(&bytes[i..])
    }
}

// ---------------------------------------------------------------------------
// SSE4.2 (x86_64 + sse4.2) kernels
// ---------------------------------------------------------------------------

#[cfg(all(
    target_arch = "x86_64",
    not(all(
        target_feature = "avx512f",
        target_feature = "avx512bw",
        target_feature = "avx512vl"
    )),
    not(target_feature = "avx2"),
    target_feature = "sse4.2"
))]
mod sse42 {
    use super::{PRINTABLE_HI_BIT, PRINTABLE_LO_MASK, swar};
    use core::arch::x86_64::{
        _mm_add_epi8, _mm_and_si128, _mm_cmpeq_epi8, _mm_cmpgt_epi8, _mm_loadu_si128,
        _mm_movemask_epi8, _mm_or_si128, _mm_set1_epi8, _mm_setzero_si128, _mm_shuffle_epi8,
        _mm_srli_epi16,
    };

    #[inline]
    pub fn validate_ia5(bytes: &[u8]) -> bool {
        let len = bytes.len();
        let mut i = 0usize;
        // SAFETY: SSE4.2 is statically enabled; `i + 16 <= len` proves 16-byte loads are in bounds.
        unsafe {
            let mut acc = _mm_setzero_si128();
            while i + 16 <= len {
                acc = _mm_or_si128(acc, _mm_loadu_si128(bytes.as_ptr().add(i).cast()));
                i += 16;
            }
            if _mm_movemask_epi8(acc) != 0 {
                return false;
            }
        }
        swar::validate_ia5(&bytes[i..])
    }

    #[inline]
    pub fn validate_visible(bytes: &[u8]) -> bool {
        let len = bytes.len();
        let mut i = 0usize;
        // SAFETY: SSE4.2 is statically enabled; `i + 16 <= len` proves 16-byte loads are in bounds.
        unsafe {
            let add60 = _mm_set1_epi8(0x60);
            let limit = _mm_set1_epi8(-33);
            while i + 16 <= len {
                let v = _mm_loadu_si128(bytes.as_ptr().add(i).cast());
                let ok = _mm_cmpgt_epi8(limit, _mm_add_epi8(v, add60));
                if _mm_movemask_epi8(ok) != 0xFFFF {
                    return false;
                }
                i += 16;
            }
        }
        swar::validate_visible(&bytes[i..])
    }

    #[inline]
    pub fn validate_numeric(bytes: &[u8]) -> bool {
        let len = bytes.len();
        let mut i = 0usize;
        // SAFETY: SSE4.2 is statically enabled; `i + 16 <= len` proves 16-byte loads are in bounds.
        unsafe {
            let vspace = _mm_set1_epi8(b' ' as i8);
            let add50 = _mm_set1_epi8(0x50);
            let limit = _mm_set1_epi8(-118);
            while i + 16 <= len {
                let v = _mm_loadu_si128(bytes.as_ptr().add(i).cast());
                let is_sp = _mm_cmpeq_epi8(v, vspace);
                let is_dg = _mm_cmpgt_epi8(limit, _mm_add_epi8(v, add50));
                if _mm_movemask_epi8(_mm_or_si128(is_sp, is_dg)) != 0xFFFF {
                    return false;
                }
                i += 16;
            }
        }
        swar::validate_numeric(&bytes[i..])
    }

    #[inline]
    pub fn validate_printable(bytes: &[u8]) -> bool {
        let len = bytes.len();
        let mut i = 0usize;
        // SAFETY: SSE4.2 is statically enabled; static 16-byte LUTs and `i + 16 <= len` loads are
        // strictly in bounds.
        unsafe {
            let lo_lut = _mm_loadu_si128(PRINTABLE_LO_MASK.as_ptr().cast());
            let hi_lut = _mm_loadu_si128(PRINTABLE_HI_BIT.as_ptr().cast());
            let mask0f = _mm_set1_epi8(0x0F);
            let zero = _mm_setzero_si128();
            while i + 16 <= len {
                let v = _mm_loadu_si128(bytes.as_ptr().add(i).cast());
                let lo = _mm_shuffle_epi8(lo_lut, _mm_and_si128(v, mask0f));
                let hi = _mm_shuffle_epi8(hi_lut, _mm_and_si128(_mm_srli_epi16(v, 4), mask0f));
                let bad = _mm_cmpeq_epi8(_mm_and_si128(lo, hi), zero);
                if _mm_movemask_epi8(bad) != 0 {
                    return false;
                }
                i += 16;
            }
        }
        swar::validate_printable(&bytes[i..])
    }
}

// ---------------------------------------------------------------------------
// Public statically-dispatched API
// ---------------------------------------------------------------------------

/// Validates that every byte in `bytes` belongs to `IA5String` (`0x00..=0x7F`).
#[inline]
pub fn validate_ia5(bytes: &[u8]) -> bool {
    #[cfg(all(target_arch = "aarch64", target_feature = "sve"))]
    {
        sve::validate_ia5(bytes)
    }
    #[cfg(all(
        target_arch = "aarch64",
        not(target_feature = "sve"),
        target_feature = "neon"
    ))]
    {
        neon::validate_ia5(bytes)
    }
    #[cfg(all(
        target_arch = "x86_64",
        target_feature = "avx512f",
        target_feature = "avx512bw",
        target_feature = "avx512vl"
    ))]
    {
        avx512::validate_ia5(bytes)
    }
    #[cfg(all(
        target_arch = "x86_64",
        not(all(
            target_feature = "avx512f",
            target_feature = "avx512bw",
            target_feature = "avx512vl"
        )),
        target_feature = "avx2"
    ))]
    {
        avx2::validate_ia5(bytes)
    }
    #[cfg(all(
        target_arch = "x86_64",
        not(all(
            target_feature = "avx512f",
            target_feature = "avx512bw",
            target_feature = "avx512vl"
        )),
        not(target_feature = "avx2"),
        target_feature = "sse4.2"
    ))]
    {
        sse42::validate_ia5(bytes)
    }
    #[cfg(not(any(
        all(target_arch = "aarch64", target_feature = "sve"),
        all(target_arch = "aarch64", target_feature = "neon"),
        all(
            target_arch = "x86_64",
            target_feature = "avx512f",
            target_feature = "avx512bw",
            target_feature = "avx512vl"
        ),
        all(target_arch = "x86_64", target_feature = "avx2"),
        all(target_arch = "x86_64", target_feature = "sse4.2"),
    )))]
    {
        swar::validate_ia5(bytes)
    }
}

/// Validates that every byte in `bytes` belongs to `VisibleString` (`0x20..=0x7E`).
#[inline]
pub fn validate_visible(bytes: &[u8]) -> bool {
    #[cfg(all(target_arch = "aarch64", target_feature = "sve"))]
    {
        sve::validate_visible(bytes)
    }
    #[cfg(all(
        target_arch = "aarch64",
        not(target_feature = "sve"),
        target_feature = "neon"
    ))]
    {
        neon::validate_visible(bytes)
    }
    #[cfg(all(
        target_arch = "x86_64",
        target_feature = "avx512f",
        target_feature = "avx512bw",
        target_feature = "avx512vl"
    ))]
    {
        avx512::validate_visible(bytes)
    }
    #[cfg(all(
        target_arch = "x86_64",
        not(all(
            target_feature = "avx512f",
            target_feature = "avx512bw",
            target_feature = "avx512vl"
        )),
        target_feature = "avx2"
    ))]
    {
        avx2::validate_visible(bytes)
    }
    #[cfg(all(
        target_arch = "x86_64",
        not(all(
            target_feature = "avx512f",
            target_feature = "avx512bw",
            target_feature = "avx512vl"
        )),
        not(target_feature = "avx2"),
        target_feature = "sse4.2"
    ))]
    {
        sse42::validate_visible(bytes)
    }
    #[cfg(not(any(
        all(target_arch = "aarch64", target_feature = "sve"),
        all(target_arch = "aarch64", target_feature = "neon"),
        all(
            target_arch = "x86_64",
            target_feature = "avx512f",
            target_feature = "avx512bw",
            target_feature = "avx512vl"
        ),
        all(target_arch = "x86_64", target_feature = "avx2"),
        all(target_arch = "x86_64", target_feature = "sse4.2"),
    )))]
    {
        swar::validate_visible(bytes)
    }
}

/// Validates that every byte in `bytes` belongs to `PrintableString` (X.680 Table 10).
#[inline]
pub fn validate_printable(bytes: &[u8]) -> bool {
    #[cfg(all(target_arch = "aarch64", target_feature = "sve"))]
    {
        sve::validate_printable(bytes)
    }
    #[cfg(all(
        target_arch = "aarch64",
        not(target_feature = "sve"),
        target_feature = "neon"
    ))]
    {
        neon::validate_printable(bytes)
    }
    #[cfg(all(
        target_arch = "x86_64",
        target_feature = "avx512f",
        target_feature = "avx512bw",
        target_feature = "avx512vl"
    ))]
    {
        avx512::validate_printable(bytes)
    }
    #[cfg(all(
        target_arch = "x86_64",
        not(all(
            target_feature = "avx512f",
            target_feature = "avx512bw",
            target_feature = "avx512vl"
        )),
        target_feature = "avx2"
    ))]
    {
        avx2::validate_printable(bytes)
    }
    #[cfg(all(
        target_arch = "x86_64",
        not(all(
            target_feature = "avx512f",
            target_feature = "avx512bw",
            target_feature = "avx512vl"
        )),
        not(target_feature = "avx2"),
        target_feature = "sse4.2"
    ))]
    {
        sse42::validate_printable(bytes)
    }
    #[cfg(not(any(
        all(target_arch = "aarch64", target_feature = "sve"),
        all(target_arch = "aarch64", target_feature = "neon"),
        all(
            target_arch = "x86_64",
            target_feature = "avx512f",
            target_feature = "avx512bw",
            target_feature = "avx512vl"
        ),
        all(target_arch = "x86_64", target_feature = "avx2"),
        all(target_arch = "x86_64", target_feature = "sse4.2"),
    )))]
    {
        swar::validate_printable(bytes)
    }
}

/// Validates that every byte in `bytes` belongs to `NumericString` (`' '` or `'0'..='9'`).
#[inline]
pub fn validate_numeric(bytes: &[u8]) -> bool {
    #[cfg(all(target_arch = "aarch64", target_feature = "sve"))]
    {
        sve::validate_numeric(bytes)
    }
    #[cfg(all(
        target_arch = "aarch64",
        not(target_feature = "sve"),
        target_feature = "neon"
    ))]
    {
        neon::validate_numeric(bytes)
    }
    #[cfg(all(
        target_arch = "x86_64",
        target_feature = "avx512f",
        target_feature = "avx512bw",
        target_feature = "avx512vl"
    ))]
    {
        avx512::validate_numeric(bytes)
    }
    #[cfg(all(
        target_arch = "x86_64",
        not(all(
            target_feature = "avx512f",
            target_feature = "avx512bw",
            target_feature = "avx512vl"
        )),
        target_feature = "avx2"
    ))]
    {
        avx2::validate_numeric(bytes)
    }
    #[cfg(all(
        target_arch = "x86_64",
        not(all(
            target_feature = "avx512f",
            target_feature = "avx512bw",
            target_feature = "avx512vl"
        )),
        not(target_feature = "avx2"),
        target_feature = "sse4.2"
    ))]
    {
        sse42::validate_numeric(bytes)
    }
    #[cfg(not(any(
        all(target_arch = "aarch64", target_feature = "sve"),
        all(target_arch = "aarch64", target_feature = "neon"),
        all(
            target_arch = "x86_64",
            target_feature = "avx512f",
            target_feature = "avx512bw",
            target_feature = "avx512vl"
        ),
        all(target_arch = "x86_64", target_feature = "avx2"),
        all(target_arch = "x86_64", target_feature = "sse4.2"),
    )))]
    {
        swar::validate_numeric(bytes)
    }
}

/// Packs `NumericString` characters into 4-bit MSB-first nibbles per X.691 §30.5.4
/// (`' '=0, '0'=1..'9'=10`). Returns the number of output bytes written.
pub fn pack_numeric_4bit(src: &[u8], dst: &mut [u8]) -> Result<usize, CodecError> {
    let out_bytes = src.len().div_ceil(2);
    if dst.len() < out_bytes {
        return Err(CodecError::BufferTooSmall);
    }
    if !validate_numeric(src) {
        return Err(CodecError::InvalidCharacter);
    }
    swar::pack_numeric_4bit_validated_swar(src, dst);
    Ok(out_bytes)
}

/// Unpacks `char_count` 4-bit `NumericString` characters per X.691 §30.5.4 into `dst`.
#[inline]
pub fn unpack_numeric_4bit(
    src: &[u8],
    char_count: usize,
    dst: &mut [u8],
) -> Result<(), CodecError> {
    swar::unpack_numeric_4bit(src, char_count, dst)
}

/// Packs 7-bit ASCII characters (`IA5String`/`VisibleString`/`PrintableString`) MSB-first into
/// `dst`. Returns the number of output bytes written.
pub fn pack_7bit(src: &[u8], dst: &mut [u8]) -> Result<usize, CodecError> {
    let total_bits = src
        .len()
        .checked_mul(7)
        .ok_or(CodecError::BufferTooSmall)?;
    let out_bytes = total_bits.div_ceil(8);
    if dst.len() < out_bytes {
        return Err(CodecError::BufferTooSmall);
    }
    if !validate_ia5(src) {
        return Err(CodecError::InvalidCharacter);
    }

    #[cfg(all(target_arch = "x86_64", target_feature = "bmi2"))]
    {
        let mut s = 0usize;
        let mut d = 0usize;
        while s + 8 <= src.len() {
            // SAFETY: `target_feature = "bmi2"` is statically verified and `s + 8 <= src.len()`.
            let word = u64::from_be(unsafe {
                core::ptr::read_unaligned(src.as_ptr().add(s).cast::<u64>())
            });
            // SAFETY: `target_feature = "bmi2"` is statically verified.
            let packed = unsafe { core::arch::x86_64::_pext_u64(word, 0x7F7F_7F7F_7F7F_7F7F) } << 8;
            dst[d..d + 7].copy_from_slice(&packed.to_be_bytes()[..7]);
            s += 8;
            d += 7;
        }
        if s < src.len() {
            swar::pack_7bit_validated_swar(&src[s..], &mut dst[d..]);
        }
        Ok(out_bytes)
    }

    #[cfg(not(all(target_arch = "x86_64", target_feature = "bmi2")))]
    {
        swar::pack_7bit_validated_swar(src, dst);
        Ok(out_bytes)
    }
}

/// Unpacks `char_count` MSB-first 7-bit characters from `src` into `dst`.
pub fn unpack_7bit(src: &[u8], char_count: usize, dst: &mut [u8]) -> Result<(), CodecError> {
    let total_bits = char_count
        .checked_mul(7)
        .ok_or(CodecError::UnexpectedEof)?;
    let in_bytes = total_bits.div_ceil(8);
    if src.len() < in_bytes {
        return Err(CodecError::UnexpectedEof);
    }
    if dst.len() < char_count {
        return Err(CodecError::BufferTooSmall);
    }

    #[cfg(all(target_arch = "x86_64", target_feature = "bmi2"))]
    {
        let mut s = 0usize;
        let mut d = 0usize;
        while d + 8 <= char_count {
            let mut buf = [0u8; 8];
            buf[..7].copy_from_slice(&src[s..s + 7]);
            let packed56 = u64::from_be_bytes(buf) >> 8;
            // SAFETY: `target_feature = "bmi2"` is statically verified.
            let unpacked =
                unsafe { core::arch::x86_64::_pdep_u64(packed56, 0x7F7F_7F7F_7F7F_7F7F) };
            dst[d..d + 8].copy_from_slice(&unpacked.to_be_bytes());
            s += 7;
            d += 8;
        }
        if d < char_count {
            swar::unpack_7bit_unchecked_swar(&src[s..], char_count - d, &mut dst[d..]);
        }
        Ok(())
    }

    #[cfg(not(all(target_arch = "x86_64", target_feature = "bmi2")))]
    {
        swar::unpack_7bit_unchecked_swar(src, char_count, dst);
        Ok(())
    }
}
