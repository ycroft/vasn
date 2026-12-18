//! Batch $k$-bit (`1..=16` for `u16`, `1..=8` for `u8`) constrained integer array pack/unpack
//! (`AGENTS.md §4.3`).
//!
//! Accelerates homogeneous `SEQUENCE OF` constrained integer arrays (common in 3GPP LTE/NR RRC
//! measurement, cell, and PRB lists) with specialized SIMD kernels for hot widths
//! `k = 4, 8, 10, 12, 16` (`u16`) and `k = 4, 8` (`u8`) across all 6 ISAs
//! (`SVE`, `NEON`, `AVX-512`, `AVX2`, `SSE4.2`, `SWAR`), including SIMD unaligned pre-shift /
//! post-splice at arbitrary `start_bit` offsets (`0..=7`), plus a fast 64-bit sliding-window
//! general path for all other widths.

use core::mem::MaybeUninit;

use crate::rt::CodecError;

/// Portable 64-bit SWAR reference oracle for batch $k$-bit `u16` and `u8` unpack/pack.
pub mod swar {
    use core::mem::MaybeUninit;

    use crate::rt::CodecError;

    /// Unpacks `out.len()` MSB-first `k`-bit (`1..=16`) unsigned integers starting at `start_bit`.
    pub fn unpack_kbit_u16(
        src: &[u8],
        start_bit: usize,
        k: u32,
        out: &mut [u16],
    ) -> Result<(), CodecError> {
        if k == 0 || k > 16 {
            return Err(CodecError::InvalidConstraint);
        }
        let total_bits = out
            .len()
            .checked_mul(k as usize)
            .ok_or(CodecError::UnexpectedEof)?;
        let end_bit = start_bit
            .checked_add(total_bits)
            .ok_or(CodecError::UnexpectedEof)?;
        if end_bit > src.len().saturating_mul(8) {
            return Err(CodecError::UnexpectedEof);
        }
        if out.is_empty() {
            return Ok(());
        }

        // SAFETY: `MaybeUninit<u16>` has identical layout to `u16`, and every helper below only
        // writes initialized `u16` values into `out_u`.
        let out_u: &mut [MaybeUninit<u16>] = unsafe {
            core::slice::from_raw_parts_mut(out.as_mut_ptr().cast::<MaybeUninit<u16>>(), out.len())
        };

        if (start_bit & 7) == 0 {
            let s = &src[start_bit >> 3..];
            match k {
                16 => {
                    unpack_16_swar(s, out_u);
                    return Ok(());
                }
                12 => {
                    unpack_12_swar(s, out_u);
                    return Ok(());
                }
                10 => {
                    unpack_10_swar(s, out_u);
                    return Ok(());
                }
                8 => {
                    unpack_8_swar(s, out_u);
                    return Ok(());
                }
                4 => {
                    unpack_4_swar(s, out_u);
                    return Ok(());
                }
                _ => {}
            }
        }

        unpack_general_swar(src, start_bit, k, out_u);
        Ok(())
    }

    /// Packs `values.len()` MSB-first `k`-bit (`1..=16`) unsigned integers into `dst` at
    /// `start_bit`, preserving surrounding bits in `dst`.
    pub fn pack_kbit_u16(
        values: &[u16],
        k: u32,
        dst: &mut [u8],
        start_bit: usize,
    ) -> Result<(), CodecError> {
        if k == 0 || k > 16 {
            return Err(CodecError::InvalidConstraint);
        }
        let total_bits = values
            .len()
            .checked_mul(k as usize)
            .ok_or(CodecError::BufferTooSmall)?;
        let end_bit = start_bit
            .checked_add(total_bits)
            .ok_or(CodecError::BufferTooSmall)?;
        if end_bit > dst.len().saturating_mul(8) {
            return Err(CodecError::BufferTooSmall);
        }
        if values.is_empty() {
            return Ok(());
        }

        if (start_bit & 7) == 0 {
            let d = &mut dst[start_bit >> 3..];
            match k {
                16 => {
                    pack_16_swar(values, d);
                    return Ok(());
                }
                12 => {
                    pack_12_swar(values, d);
                    return Ok(());
                }
                10 => {
                    pack_10_swar(values, d);
                    return Ok(());
                }
                8 => {
                    pack_8_swar(values, d);
                    return Ok(());
                }
                4 => {
                    pack_4_swar(values, d);
                    return Ok(());
                }
                _ => {}
            }
        }

        pack_general_swar(values, k, dst, start_bit);
        Ok(())
    }

    /// Unpacks `out.len()` MSB-first `k`-bit (`1..=8`) unsigned integers into `out` starting at
    /// `start_bit`.
    pub fn unpack_kbit_u8(
        src: &[u8],
        start_bit: usize,
        k: u32,
        out: &mut [u8],
    ) -> Result<(), CodecError> {
        if k == 0 || k > 8 {
            return Err(CodecError::InvalidConstraint);
        }
        let total_bits = out
            .len()
            .checked_mul(k as usize)
            .ok_or(CodecError::UnexpectedEof)?;
        let end_bit = start_bit
            .checked_add(total_bits)
            .ok_or(CodecError::UnexpectedEof)?;
        if end_bit > src.len().saturating_mul(8) {
            return Err(CodecError::UnexpectedEof);
        }
        if out.is_empty() {
            return Ok(());
        }

        if (start_bit & 7) == 0 {
            let s = &src[start_bit >> 3..];
            match k {
                8 => {
                    out.copy_from_slice(&s[..out.len()]);
                    return Ok(());
                }
                4 => {
                    unpack_4_u8_swar(s, out);
                    return Ok(());
                }
                _ => {}
            }
        }

        unpack_general_u8_swar(src, start_bit, k, out);
        Ok(())
    }

    /// Packs `values.len()` MSB-first `k`-bit (`1..=8`) unsigned integers into `dst` at
    /// `start_bit`, preserving surrounding bits in `dst`.
    pub fn pack_kbit_u8(
        values: &[u8],
        k: u32,
        dst: &mut [u8],
        start_bit: usize,
    ) -> Result<(), CodecError> {
        if k == 0 || k > 8 {
            return Err(CodecError::InvalidConstraint);
        }
        let total_bits = values
            .len()
            .checked_mul(k as usize)
            .ok_or(CodecError::BufferTooSmall)?;
        let end_bit = start_bit
            .checked_add(total_bits)
            .ok_or(CodecError::BufferTooSmall)?;
        if end_bit > dst.len().saturating_mul(8) {
            return Err(CodecError::BufferTooSmall);
        }
        if values.is_empty() {
            return Ok(());
        }

        if (start_bit & 7) == 0 {
            let d = &mut dst[start_bit >> 3..];
            match k {
                8 => {
                    d[..values.len()].copy_from_slice(values);
                    return Ok(());
                }
                4 => {
                    pack_4_u8_swar(values, d);
                    return Ok(());
                }
                _ => {}
            }
        }

        pack_general_u8_swar(values, k, dst, start_bit);
        Ok(())
    }

    /// Shifts `dst.len()` bytes from `src[..dst.len() + 1]` left by `sh` (`1..=7`) bits into `dst`.
    #[allow(dead_code)]
    #[inline]
    pub(super) fn shift_left_bytes_swar(src: &[u8], dst: &mut [u8], sh: u32) {
        debug_assert!((1..=7).contains(&sh));
        let len = dst.len();
        debug_assert!(src.len() > len);
        let rsh = 8 - sh;
        let mut i = 0usize;

        while i + 8 <= len {
            // SAFETY: `i + 8 <= len` and `src.len() >= len + 1`, so `src[i..i + 8]` and
            // `src[i + 8]` are strictly in bounds.
            let word = u64::from_be(unsafe {
                core::ptr::read_unaligned(src.as_ptr().add(i).cast::<u64>())
            });
            let next = src[i + 8] as u64;
            let shifted = (word << sh) | (next >> rsh);
            dst[i..i + 8].copy_from_slice(&shifted.to_be_bytes());
            i += 8;
        }
        if len >= 8 && i < len {
            let off = len - 8;
            // SAFETY: `len >= 8` and `src.len() >= len + 1`, so `src[off..off + 8]` and
            // `src[off + 8]` (`src[len]`) are strictly in bounds, and `dst` is disjoint from `src`.
            let word = u64::from_be(unsafe {
                core::ptr::read_unaligned(src.as_ptr().add(off).cast::<u64>())
            });
            let next = src[off + 8] as u64;
            let shifted = (word << sh) | (next >> rsh);
            dst[off..off + 8].copy_from_slice(&shifted.to_be_bytes());
            return;
        }
        while i < len {
            dst[i] = (src[i] << sh) | (src[i + 1] >> rsh);
            i += 1;
        }
    }

    #[inline]
    pub(super) fn unpack_16_swar(src: &[u8], out: &mut [MaybeUninit<u16>]) {
        for (i, dst_val) in out.iter_mut().enumerate() {
            dst_val.write(u16::from_be_bytes([src[i * 2], src[i * 2 + 1]]));
        }
    }

    #[inline]
    pub(super) fn pack_16_swar(values: &[u16], dst: &mut [u8]) {
        for (i, &val) in values.iter().enumerate() {
            let be = val.to_be_bytes();
            dst[i * 2] = be[0];
            dst[i * 2 + 1] = be[1];
        }
    }

    #[inline]
    pub(super) fn unpack_8_swar(src: &[u8], out: &mut [MaybeUninit<u16>]) {
        for (dst_val, &b) in out.iter_mut().zip(src.iter()) {
            dst_val.write(b as u16);
        }
    }

    #[inline]
    pub(super) fn pack_8_swar(values: &[u16], dst: &mut [u8]) {
        for (dst_b, &val) in dst.iter_mut().zip(values.iter()) {
            *dst_b = (val & 0xFF) as u8;
        }
    }

    #[inline]
    pub(super) fn unpack_4_swar(src: &[u8], out: &mut [MaybeUninit<u16>]) {
        let pairs = out.len() >> 1;
        for i in 0..pairs {
            let b = src[i];
            out[i * 2].write((b >> 4) as u16);
            out[i * 2 + 1].write((b & 0x0F) as u16);
        }
        if (out.len() & 1) != 0 {
            out[pairs * 2].write((src[pairs] >> 4) as u16);
        }
    }

    #[inline]
    pub(super) fn pack_4_swar(values: &[u16], dst: &mut [u8]) {
        let pairs = values.len() >> 1;
        for i in 0..pairs {
            let hi = ((values[i * 2] & 0x0F) as u8) << 4;
            let lo = (values[i * 2 + 1] & 0x0F) as u8;
            dst[i] = hi | lo;
        }
        if (values.len() & 1) != 0 {
            let hi = ((values[pairs * 2] & 0x0F) as u8) << 4;
            dst[pairs] = hi | (dst[pairs] & 0x0F);
        }
    }

    #[inline]
    pub(super) fn unpack_4_u8_swar(src: &[u8], out: &mut [u8]) {
        let pairs = out.len() >> 1;
        for i in 0..pairs {
            let b = src[i];
            out[i * 2] = b >> 4;
            out[i * 2 + 1] = b & 0x0F;
        }
        if (out.len() & 1) != 0 {
            out[pairs * 2] = src[pairs] >> 4;
        }
    }

    #[inline]
    pub(super) fn pack_4_u8_swar(values: &[u8], dst: &mut [u8]) {
        let pairs = values.len() >> 1;
        for i in 0..pairs {
            let hi = (values[i * 2] & 0x0F) << 4;
            let lo = values[i * 2 + 1] & 0x0F;
            dst[i] = hi | lo;
        }
        if (values.len() & 1) != 0 {
            let hi = (values[pairs * 2] & 0x0F) << 4;
            dst[pairs] = hi | (dst[pairs] & 0x0F);
        }
    }

    #[inline]
    pub(super) fn unpack_10_swar(src: &[u8], out: &mut [MaybeUninit<u16>]) {
        let groups = out.len() >> 2;
        for g in 0..groups {
            let off = g * 5;
            let hi4 =
                u32::from_be_bytes([src[off], src[off + 1], src[off + 2], src[off + 3]]) as u64;
            let w = (hi4 << 8) | (src[off + 4] as u64);
            out[g * 4].write(((w >> 30) & 0x03FF) as u16);
            out[g * 4 + 1].write(((w >> 20) & 0x03FF) as u16);
            out[g * 4 + 2].write(((w >> 10) & 0x03FF) as u16);
            out[g * 4 + 3].write((w & 0x03FF) as u16);
        }
        let done = groups * 4;
        if done < out.len() {
            unpack_general_swar(&src[groups * 5..], 0, 10, &mut out[done..]);
        }
    }

    #[inline]
    pub(super) fn pack_10_swar(values: &[u16], dst: &mut [u8]) {
        let groups = values.len() >> 2;
        for g in 0..groups {
            let v0 = (values[g * 4] & 0x03FF) as u64;
            let v1 = (values[g * 4 + 1] & 0x03FF) as u64;
            let v2 = (values[g * 4 + 2] & 0x03FF) as u64;
            let v3 = (values[g * 4 + 3] & 0x03FF) as u64;
            let w = (v0 << 30) | (v1 << 20) | (v2 << 10) | v3;
            let hi4 = ((w >> 8) as u32).to_be_bytes();
            let off = g * 5;
            dst[off..off + 4].copy_from_slice(&hi4);
            dst[off + 4] = w as u8;
        }
        let done = groups * 4;
        if done < values.len() {
            pack_general_swar(&values[done..], 10, &mut dst[groups * 5..], 0);
        }
    }

    #[inline]
    pub(super) fn unpack_12_swar(src: &[u8], out: &mut [MaybeUninit<u16>]) {
        let pairs = out.len() >> 1;
        for i in 0..pairs {
            let b0 = src[i * 3] as u16;
            let b1 = src[i * 3 + 1] as u16;
            let b2 = src[i * 3 + 2] as u16;
            out[i * 2].write((b0 << 4) | (b1 >> 4));
            out[i * 2 + 1].write(((b1 & 0x0F) << 8) | b2);
        }
        if (out.len() & 1) != 0 {
            let b0 = src[pairs * 3] as u16;
            let b1 = src[pairs * 3 + 1] as u16;
            out[pairs * 2].write((b0 << 4) | (b1 >> 4));
        }
    }

    #[inline]
    pub(super) fn pack_12_swar(values: &[u16], dst: &mut [u8]) {
        let quads = values.len() >> 2;
        for q in 0..quads {
            let v0 = (values[q * 4] & 0x0FFF) as u32;
            let v1 = (values[q * 4 + 1] & 0x0FFF) as u32;
            let v2 = values[q * 4 + 2] & 0x0FFF;
            let v3 = values[q * 4 + 3] & 0x0FFF;
            let w0 = (v0 << 20) | (v1 << 8) | ((v2 as u32) >> 4);
            let w1 = ((v2 & 0x000F) << 12) | v3;
            let off = q * 6;
            dst[off..off + 4].copy_from_slice(&w0.to_be_bytes());
            dst[off + 4..off + 6].copy_from_slice(&w1.to_be_bytes());
        }
        let mut i = quads * 4;
        let mut b = quads * 6;
        if i + 2 <= values.len() {
            let v0 = values[i] & 0x0FFF;
            let v1 = values[i + 1] & 0x0FFF;
            dst[b] = (v0 >> 4) as u8;
            dst[b + 1] = (((v0 & 0x0F) << 4) | (v1 >> 8)) as u8;
            dst[b + 2] = (v1 & 0xFF) as u8;
            i += 2;
            b += 3;
        }
        if i < values.len() {
            let v0 = values[i] & 0x0FFF;
            dst[b] = (v0 >> 4) as u8;
            dst[b + 1] = (((v0 & 0x0F) as u8) << 4) | (dst[b + 1] & 0x0F);
        }
    }

    #[inline(never)]
    pub(super) fn unpack_general_swar(
        src: &[u8],
        start_bit: usize,
        k: u32,
        out: &mut [MaybeUninit<u16>],
    ) {
        let mut byte_pos = start_bit >> 3;
        let rem_init = (start_bit & 7) as u32;
        let mut bit_buf: u64 = 0;
        let mut bits_left: u32 = 0;

        if rem_init != 0 {
            bit_buf = (src[byte_pos] as u64) << (56 + rem_init);
            bits_left = 8 - rem_init;
            byte_pos += 1;
        }

        let src_len = src.len();
        for dst_val in out.iter_mut() {
            if bits_left < k {
                while bits_left <= 56 && byte_pos < src_len {
                    bit_buf |= (src[byte_pos] as u64) << (56 - bits_left);
                    byte_pos += 1;
                    bits_left += 8;
                }
            }
            dst_val.write((bit_buf >> (64 - k)) as u16);
            bit_buf <<= k;
            bits_left -= k;
        }
    }

    #[inline(never)]
    pub(super) fn pack_general_swar(values: &[u16], k: u32, dst: &mut [u8], start_bit: usize) {
        let mask = ((1u32 << k) - 1) as u64;
        let mut byte_pos = start_bit >> 3;
        let init_bits = (start_bit & 7) as u32;

        // Seed accumulator with preserved leading bits of `dst[byte_pos]`.
        let mut bit_buf: u64 = if init_bits > 0 {
            let lead_mask = !((1u8 << (8 - init_bits)) - 1);
            ((dst[byte_pos] & lead_mask) as u64) << 56
        } else {
            0
        };
        let mut bits_used: u32 = init_bits;

        for &val in values {
            let v = (val as u64) & mask;
            let space = 64 - bits_used;
            if k < space {
                bit_buf |= v << (space - k);
                bits_used += k;
            } else {
                let overflow = k - space;
                let word = bit_buf | (v >> overflow);
                dst[byte_pos..byte_pos + 8].copy_from_slice(&word.to_be_bytes());
                byte_pos += 8;
                if overflow == 0 {
                    bit_buf = 0;
                    bits_used = 0;
                } else {
                    bit_buf = v << (64 - overflow);
                    bits_used = overflow;
                }
            }
        }

        // Flush complete bytes from `bit_buf`.
        let full_bytes = (bits_used >> 3) as usize;
        if full_bytes > 0 {
            let be = bit_buf.to_be_bytes();
            dst[byte_pos..byte_pos + full_bytes].copy_from_slice(&be[..full_bytes]);
            byte_pos += full_bytes;
            let shift = (full_bytes as u32) * 8;
            bit_buf <<= shift;
            bits_used -= shift;
        }

        // Preserve trailing low bits in the final partial destination byte.
        if bits_used > 0 {
            let keep_mask = (1u8 << (8 - bits_used)) - 1;
            let top_bits = (bit_buf >> 56) as u8;
            dst[byte_pos] = (top_bits & !keep_mask) | (dst[byte_pos] & keep_mask);
        }
    }

    #[inline(never)]
    pub(super) fn unpack_general_u8_swar(src: &[u8], start_bit: usize, k: u32, out: &mut [u8]) {
        let mut byte_pos = start_bit >> 3;
        let rem_init = (start_bit & 7) as u32;
        let mut bit_buf: u64 = 0;
        let mut bits_left: u32 = 0;

        if rem_init != 0 {
            bit_buf = (src[byte_pos] as u64) << (56 + rem_init);
            bits_left = 8 - rem_init;
            byte_pos += 1;
        }

        let src_len = src.len();
        for dst_val in out.iter_mut() {
            if bits_left < k {
                while bits_left <= 56 && byte_pos < src_len {
                    bit_buf |= (src[byte_pos] as u64) << (56 - bits_left);
                    byte_pos += 1;
                    bits_left += 8;
                }
            }
            *dst_val = (bit_buf >> (64 - k)) as u8;
            bit_buf <<= k;
            bits_left -= k;
        }
    }

    #[inline(never)]
    pub(super) fn pack_general_u8_swar(values: &[u8], k: u32, dst: &mut [u8], start_bit: usize) {
        let mask = ((1u32 << k) - 1) as u64;
        let mut byte_pos = start_bit >> 3;
        let init_bits = (start_bit & 7) as u32;

        let mut bit_buf: u64 = if init_bits > 0 {
            let lead_mask = !((1u8 << (8 - init_bits)) - 1);
            ((dst[byte_pos] & lead_mask) as u64) << 56
        } else {
            0
        };
        let mut bits_used: u32 = init_bits;

        for &val in values {
            let v = (val as u64) & mask;
            let space = 64 - bits_used;
            if k < space {
                bit_buf |= v << (space - k);
                bits_used += k;
            } else {
                let overflow = k - space;
                let word = bit_buf | (v >> overflow);
                dst[byte_pos..byte_pos + 8].copy_from_slice(&word.to_be_bytes());
                byte_pos += 8;
                if overflow == 0 {
                    bit_buf = 0;
                    bits_used = 0;
                } else {
                    bit_buf = v << (64 - overflow);
                    bits_used = overflow;
                }
            }
        }

        let full_bytes = (bits_used >> 3) as usize;
        if full_bytes > 0 {
            let be = bit_buf.to_be_bytes();
            dst[byte_pos..byte_pos + full_bytes].copy_from_slice(&be[..full_bytes]);
            byte_pos += full_bytes;
            let shift = (full_bytes as u32) * 8;
            bit_buf <<= shift;
            bits_used -= shift;
        }

        if bits_used > 0 {
            let keep_mask = (1u8 << (8 - bits_used)) - 1;
            let top_bits = (bit_buf >> 56) as u8;
            dst[byte_pos] = (top_bits & !keep_mask) | (dst[byte_pos] & keep_mask);
        }
    }
}

// ---------------------------------------------------------------------------
// SVE (aarch64 + sve) VLA kernels
// ---------------------------------------------------------------------------

#[cfg(all(target_arch = "aarch64", target_feature = "sve"))]
mod sve {
    use core::mem::MaybeUninit;

    use super::swar;

    /// Byte permute tables for SVE `pack_10` (up to 16 groups = 64 elements = 80 output bytes
    /// per iteration, covering full-width SVE up to 1024-bit and cleanly looping on 2048-bit).
    static PACK10_SHUF_A: [u8; 80] = {
        let mut t = [0u8; 80];
        let mut g = 0usize;
        while g < 16 {
            let base = (g * 8) as u8;
            t[g * 5] = base + 1;
            t[g * 5 + 1] = base;
            t[g * 5 + 2] = base + 2;
            t[g * 5 + 3] = base + 4;
            t[g * 5 + 4] = base + 6;
            g += 1;
        }
        t
    };

    static PACK10_SHUF_B: [u8; 80] = {
        let mut t = [255u8; 80];
        let mut g = 0usize;
        while g < 16 {
            let base = (g * 8) as u8;
            t[g * 5] = 255;
            t[g * 5 + 1] = base + 3;
            t[g * 5 + 2] = base + 5;
            t[g * 5 + 3] = base + 7;
            t[g * 5 + 4] = 255;
            g += 1;
        }
        t
    };

    #[inline]
    pub fn shift_left_bytes(src: &[u8], dst: &mut [u8], sh: u32) {
        let len = dst.len();
        debug_assert!(src.len() > len);
        debug_assert!((1..=7).contains(&sh));
        let rsh = 8 - sh;
        let src_ptr = src.as_ptr();
        // SAFETY: `src.len() >= len + 1`, so `src_ptr.add(1)` is within the same allocation.
        let src1_ptr = unsafe { src_ptr.add(1) };
        let dst_ptr = dst.as_mut_ptr();
        let mut idx = 0usize;
        // SAFETY: `target_feature = "sve"` is statically enabled; `whilelt p0.b, idx, len`
        // predicates all loads/stores strictly to `[0..len)`.
        unsafe {
            core::arch::asm!(
                "dup z2.b, {sh:w}",
                "dup z3.b, {rsh:w}",
                "1:",
                "whilelt p0.b, {idx}, {len}",
                "b.none 2f",
                "ld1b z0.b, p0/z, [{src}, {idx}]",
                "ld1b z1.b, p0/z, [{src1}, {idx}]",
                "lsl z0.b, p0/m, z0.b, z2.b",
                "lsr z1.b, p0/m, z1.b, z3.b",
                "orr z0.d, z0.d, z1.d",
                "st1b z0.b, p0, [{dst}, {idx}]",
                "incb {idx}",
                "b 1b",
                "2:",
                idx = inout(reg) idx,
                len = in(reg) len,
                src = in(reg) src_ptr,
                src1 = in(reg) src1_ptr,
                dst = in(reg) dst_ptr,
                sh = in(reg) sh,
                rsh = in(reg) rsh,
                out("z0") _,
                out("z1") _,
                out("z2") _,
                out("z3") _,
                out("p0") _,
                options(nostack),
            );
        }
        let _ = idx;
    }

    #[inline]
    pub fn unpack_16(src: &[u8], out: &mut [MaybeUninit<u16>]) {
        let len = out.len();
        let src_ptr = src.as_ptr();
        let out_ptr = out.as_mut_ptr().cast::<u16>();
        let mut idx = 0usize;
        // SAFETY: `target_feature = "sve"` is statically enabled; `src.len() >= len * 2` and
        // `whilelt p0.h, idx, len` predicates all loads/stores strictly to `[0..len)`.
        unsafe {
            core::arch::asm!(
                "1:",
                "whilelt p0.h, {idx}, {len}",
                "b.none 2f",
                "ld1h z0.h, p0/z, [{src}, {idx}, lsl #1]",
                "revb z0.h, p0/m, z0.h",
                "st1h z0.h, p0, [{out}, {idx}, lsl #1]",
                "inch {idx}",
                "b 1b",
                "2:",
                idx = inout(reg) idx,
                len = in(reg) len,
                src = in(reg) src_ptr,
                out = in(reg) out_ptr,
                out("z0") _,
                out("p0") _,
                options(nostack),
            );
        }
        let _ = idx;
    }

    #[inline]
    pub fn pack_16(values: &[u16], dst: &mut [u8]) {
        let len = values.len();
        let src_ptr = values.as_ptr();
        let dst_ptr = dst.as_mut_ptr();
        let mut idx = 0usize;
        // SAFETY: `target_feature = "sve"` is statically enabled; `dst.len() >= len * 2` and
        // `whilelt p0.h, idx, len` predicates all loads/stores strictly to `[0..len)`.
        unsafe {
            core::arch::asm!(
                "1:",
                "whilelt p0.h, {idx}, {len}",
                "b.none 2f",
                "ld1h z0.h, p0/z, [{src}, {idx}, lsl #1]",
                "revb z0.h, p0/m, z0.h",
                "st1h z0.h, p0, [{dst}, {idx}, lsl #1]",
                "inch {idx}",
                "b 1b",
                "2:",
                idx = inout(reg) idx,
                len = in(reg) len,
                src = in(reg) src_ptr,
                dst = in(reg) dst_ptr,
                out("z0") _,
                out("p0") _,
                options(nostack),
            );
        }
        let _ = idx;
    }

    #[inline]
    pub fn unpack_8(src: &[u8], out: &mut [MaybeUninit<u16>]) {
        let len = out.len();
        let src_ptr = src.as_ptr();
        let out_ptr = out.as_mut_ptr().cast::<u16>();
        let mut idx = 0usize;
        // SAFETY: `target_feature = "sve"` is statically enabled; `src.len() >= len` and
        // `ld1b z0.h` zero-extends active bytes strictly within `[0..len)` into 16-bit lanes.
        unsafe {
            core::arch::asm!(
                "1:",
                "whilelt p0.h, {idx}, {len}",
                "b.none 2f",
                "ld1b z0.h, p0/z, [{src}, {idx}]",
                "st1h z0.h, p0, [{out}, {idx}, lsl #1]",
                "inch {idx}",
                "b 1b",
                "2:",
                idx = inout(reg) idx,
                len = in(reg) len,
                src = in(reg) src_ptr,
                out = in(reg) out_ptr,
                out("z0") _,
                out("p0") _,
                options(nostack),
            );
        }
        let _ = idx;
    }

    #[inline]
    pub fn pack_8(values: &[u16], dst: &mut [u8]) {
        let len = values.len();
        let src_ptr = values.as_ptr();
        let dst_ptr = dst.as_mut_ptr();
        let mut idx = 0usize;
        // SAFETY: `target_feature = "sve"` is statically enabled; `dst.len() >= len` and
        // `st1b z0.h` truncates each active 16-bit lane to its low byte strictly in `[0..len)`.
        unsafe {
            core::arch::asm!(
                "1:",
                "whilelt p0.h, {idx}, {len}",
                "b.none 2f",
                "ld1h z0.h, p0/z, [{src}, {idx}, lsl #1]",
                "st1b z0.h, p0, [{dst}, {idx}]",
                "inch {idx}",
                "b 1b",
                "2:",
                idx = inout(reg) idx,
                len = in(reg) len,
                src = in(reg) src_ptr,
                dst = in(reg) dst_ptr,
                out("z0") _,
                out("p0") _,
                options(nostack),
            );
        }
        let _ = idx;
    }

    #[inline]
    pub fn unpack_4(src: &[u8], out: &mut [MaybeUninit<u16>]) {
        let pairs = out.len() >> 1;
        if pairs > 0 {
            let src_ptr = src.as_ptr();
            let mut out_ptr = out.as_mut_ptr().cast::<u16>();
            let mut idx = 0usize;
            let mut step = 0usize;
            // SAFETY: `target_feature = "sve"` is statically enabled. `pairs = out.len() / 2`, so
            // `src[0..pairs]` is readable and `out[0..pairs*2]` is writable.
            unsafe {
                core::arch::asm!(
                    "1:",
                    "whilelt p0.h, {idx}, {pairs}",
                    "b.none 2f",
                    "ld1b z0.h, p0/z, [{src}, {idx}]",
                    "lsr z1.h, z0.h, #4",
                    "mov z2.d, z0.d",
                    "and z2.h, z2.h, #0xf",
                    "st2h {{z1.h, z2.h}}, p0, [{out_ptr}]",
                    "cntp {step}, p0, p0.h",
                    "add {idx}, {idx}, {step}",
                    "add {out_ptr}, {out_ptr}, {step}, lsl #2",
                    "b 1b",
                    "2:",
                    idx = inout(reg) idx,
                    step = inout(reg) step,
                    pairs = in(reg) pairs,
                    src = in(reg) src_ptr,
                    out_ptr = inout(reg) out_ptr,
                    out("z0") _,
                    out("z1") _,
                    out("z2") _,
                    out("p0") _,
                    options(nostack),
                );
            }
            let _ = (idx, step, out_ptr);
        }
        if (out.len() & 1) != 0 {
            out[pairs * 2].write((src[pairs] >> 4) as u16);
        }
    }

    #[inline]
    pub fn pack_4(values: &[u16], dst: &mut [u8]) {
        let pairs = values.len() >> 1;
        if pairs > 0 {
            let mut src_ptr = values.as_ptr();
            let dst_ptr = dst.as_mut_ptr();
            let mut idx = 0usize;
            let mut step = 0usize;
            // SAFETY: `target_feature = "sve"` is statically enabled. `ld2h` reads `2 * active`
            // `u16` elements from `values[0..pairs*2]` and `st1b` writes `active` bytes to `dst`.
            unsafe {
                core::arch::asm!(
                    "1:",
                    "whilelt p0.h, {idx}, {pairs}",
                    "b.none 2f",
                    "ld2h {{z1.h, z2.h}}, p0/z, [{src_ptr}]",
                    "lsl z1.h, z1.h, #4",
                    "and z2.h, z2.h, #0xf",
                    "orr z0.d, z1.d, z2.d",
                    "st1b z0.h, p0, [{dst}, {idx}]",
                    "cntp {step}, p0, p0.h",
                    "add {idx}, {idx}, {step}",
                    "add {src_ptr}, {src_ptr}, {step}, lsl #2",
                    "b 1b",
                    "2:",
                    idx = inout(reg) idx,
                    step = inout(reg) step,
                    pairs = in(reg) pairs,
                    src_ptr = inout(reg) src_ptr,
                    dst = in(reg) dst_ptr,
                    out("z0") _,
                    out("z1") _,
                    out("z2") _,
                    out("p0") _,
                    options(nostack),
                );
            }
            let _ = (idx, step, src_ptr);
        }
        if (values.len() & 1) != 0 {
            let hi = ((values[pairs * 2] & 0x0F) as u8) << 4;
            dst[pairs] = hi | (dst[pairs] & 0x0F);
        }
    }

    #[inline]
    pub fn unpack_4_u8(src: &[u8], out: &mut [u8]) {
        let pairs = out.len() >> 1;
        if pairs > 0 {
            let src_ptr = src.as_ptr();
            let mut out_ptr = out.as_mut_ptr();
            let mut idx = 0usize;
            let mut step = 0usize;
            // SAFETY: `target_feature = "sve"` is statically enabled. `pairs = out.len() / 2`, so
            // `src[0..pairs]` is readable and `out[0..pairs*2]` is writable.
            unsafe {
                core::arch::asm!(
                    "1:",
                    "whilelt p0.b, {idx}, {pairs}",
                    "b.none 2f",
                    "ld1b z0.b, p0/z, [{src}, {idx}]",
                    "lsr z1.b, z0.b, #4",
                    "mov z2.d, z0.d",
                    "and z2.b, z2.b, #0xf",
                    "st2b {{z1.b, z2.b}}, p0, [{out_ptr}]",
                    "cntp {step}, p0, p0.b",
                    "add {idx}, {idx}, {step}",
                    "add {out_ptr}, {out_ptr}, {step}, lsl #1",
                    "b 1b",
                    "2:",
                    idx = inout(reg) idx,
                    step = inout(reg) step,
                    pairs = in(reg) pairs,
                    src = in(reg) src_ptr,
                    out_ptr = inout(reg) out_ptr,
                    out("z0") _,
                    out("z1") _,
                    out("z2") _,
                    out("p0") _,
                    options(nostack),
                );
            }
            let _ = (idx, step, out_ptr);
        }
        if (out.len() & 1) != 0 {
            out[pairs * 2] = src[pairs] >> 4;
        }
    }

    #[inline]
    pub fn pack_4_u8(values: &[u8], dst: &mut [u8]) {
        let pairs = values.len() >> 1;
        if pairs > 0 {
            let mut src_ptr = values.as_ptr();
            let dst_ptr = dst.as_mut_ptr();
            let mut idx = 0usize;
            let mut step = 0usize;
            // SAFETY: `target_feature = "sve"` is statically enabled. `ld2b` reads `2 * active`
            // bytes from `values[0..pairs*2]` and `st1b` writes `active` bytes to `dst`.
            unsafe {
                core::arch::asm!(
                    "1:",
                    "whilelt p0.b, {idx}, {pairs}",
                    "b.none 2f",
                    "ld2b {{z1.b, z2.b}}, p0/z, [{src_ptr}]",
                    "lsl z1.b, z1.b, #4",
                    "and z2.b, z2.b, #0xf",
                    "orr z0.d, z1.d, z2.d",
                    "st1b z0.b, p0, [{dst}, {idx}]",
                    "cntp {step}, p0, p0.b",
                    "add {idx}, {idx}, {step}",
                    "add {src_ptr}, {src_ptr}, {step}, lsl #1",
                    "b 1b",
                    "2:",
                    idx = inout(reg) idx,
                    step = inout(reg) step,
                    pairs = in(reg) pairs,
                    src_ptr = inout(reg) src_ptr,
                    dst = in(reg) dst_ptr,
                    out("z0") _,
                    out("z1") _,
                    out("z2") _,
                    out("p0") _,
                    options(nostack),
                );
            }
            let _ = (idx, step, src_ptr);
        }
        if (values.len() & 1) != 0 {
            let hi = (values[pairs * 2] & 0x0F) << 4;
            dst[pairs] = hi | (dst[pairs] & 0x0F);
        }
    }

    #[inline]
    pub fn unpack_10(src: &[u8], out: &mut [MaybeUninit<u16>]) {
        let groups = out.len() >> 2;
        if groups > 0 {
            let mut src_ptr = src.as_ptr();
            let mut out_ptr = out.as_mut_ptr().cast::<u16>();
            let mut rem = groups;
            let mut cntd = 0usize;
            let mut cnt = 0usize;
            let mut bytes = 0usize;
            let mut elems = 0usize;
            let rep01: u64 = 0x0101_0101_0101_0101;
            let offs: u64 = 0x0304_0203_0102_0001;
            let rsh: u64 = 0x0000_0002_0004_0006;
            // SAFETY: `target_feature = "sve"` is statically enabled. Each iteration processes
            // `cnt = min(rem, cntd)` groups (`5 * cnt` input bytes <= `5/8 * VL < VL` -> `4 * cnt`
            // `u16` outputs), constructing the VLA `TBL` byte-gather indices purely in registers.
            unsafe {
                core::arch::asm!(
                    "cntd {cntd}",
                    "ptrue p2.d",
                    "index z3.d, #0, #5",
                    "dup z4.d, {rep01}",
                    "mul z3.d, p2/m, z3.d, z4.d",
                    "dup z4.d, {offs}",
                    "add z3.b, z3.b, z4.b",
                    "dup z4.d, {rsh}",
                    "1:",
                    "cbz {rem}, 2f",
                    "cmp {rem}, {cntd}",
                    "csel {cnt}, {rem}, {cntd}, lo",
                    "add {bytes}, {cnt}, {cnt}, lsl #2",
                    "lsl {elems}, {cnt}, #2",
                    "whilelt p0.b, xzr, {bytes}",
                    "whilelt p1.h, xzr, {elems}",
                    "ld1b z0.b, p0/z, [{src_ptr}]",
                    "tbl z0.b, {{z0.b}}, z3.b",
                    "lsr z0.h, p1/m, z0.h, z4.h",
                    "and z0.h, z0.h, #0x3ff",
                    "st1h z0.h, p1, [{out_ptr}]",
                    "add {src_ptr}, {src_ptr}, {bytes}",
                    "add {out_ptr}, {out_ptr}, {elems}, lsl #1",
                    "sub {rem}, {rem}, {cnt}",
                    "b 1b",
                    "2:",
                    rem = inout(reg) rem,
                    cntd = inout(reg) cntd,
                    cnt = inout(reg) cnt,
                    bytes = inout(reg) bytes,
                    elems = inout(reg) elems,
                    src_ptr = inout(reg) src_ptr,
                    out_ptr = inout(reg) out_ptr,
                    rep01 = in(reg) rep01,
                    offs = in(reg) offs,
                    rsh = in(reg) rsh,
                    out("z0") _,
                    out("z3") _,
                    out("z4") _,
                    out("p0") _,
                    out("p1") _,
                    out("p2") _,
                    options(nostack),
                );
            }
            let _ = (rem, cntd, cnt, bytes, elems, src_ptr, out_ptr);
        }
        let done = groups * 4;
        if done < out.len() {
            swar::unpack_10_swar(&src[groups * 5..], &mut out[done..]);
        }
    }

    #[inline]
    pub fn pack_10(values: &[u16], dst: &mut [u8]) {
        let groups = values.len() >> 2;
        if groups > 0 {
            let mut src_ptr = values.as_ptr();
            let mut dst_ptr = dst.as_mut_ptr();
            let mut rem = groups;
            let mut max_g = 0usize;
            let mut cnt = 0usize;
            let mut bytes = 0usize;
            let mut elems = 0usize;
            let lsh: u64 = 0x0000_0002_0004_0006;
            let shuf_a_ptr = PACK10_SHUF_A.as_ptr();
            let shuf_b_ptr = PACK10_SHUF_B.as_ptr();
            // SAFETY: `target_feature = "sve"` is statically enabled. `max_g = min(cntd, 16)`, so
            // `max_bytes = 5 * max_g <= 80` stays strictly within `PACK10_SHUF_A/B` (`[u8; 80]`).
            // Sentinel index `255` reads 0 for every SVE VL (`VL <= 1024b`: `255 >= cntb`;
            // `VL == 2048b`: `ld1h ... p1/z` zeroes bytes `128..256`, so `z0.b[255] == 0`).
            unsafe {
                core::arch::asm!(
                    "cntd {max_g}",
                    "mov {cnt}, #16",
                    "cmp {max_g}, {cnt}",
                    "csel {max_g}, {max_g}, {cnt}, lo",
                    "add {bytes}, {max_g}, {max_g}, lsl #2",
                    "whilelt p0.b, xzr, {bytes}",
                    "ld1b z5.b, p0/z, [{shuf_a}]",
                    "ld1b z6.b, p0/z, [{shuf_b}]",
                    "dup z4.d, {lsh}",
                    "1:",
                    "cbz {rem}, 2f",
                    "cmp {rem}, {max_g}",
                    "csel {cnt}, {rem}, {max_g}, lo",
                    "add {bytes}, {cnt}, {cnt}, lsl #2",
                    "lsl {elems}, {cnt}, #2",
                    "whilelt p0.b, xzr, {bytes}",
                    "whilelt p1.h, xzr, {elems}",
                    "ld1h z0.h, p1/z, [{src_ptr}]",
                    "and z0.h, z0.h, #0x3ff",
                    "lsl z0.h, p1/m, z0.h, z4.h",
                    "tbl z1.b, {{z0.b}}, z5.b",
                    "tbl z2.b, {{z0.b}}, z6.b",
                    "orr z1.d, z1.d, z2.d",
                    "st1b z1.b, p0, [{dst_ptr}]",
                    "add {src_ptr}, {src_ptr}, {elems}, lsl #1",
                    "add {dst_ptr}, {dst_ptr}, {bytes}",
                    "sub {rem}, {rem}, {cnt}",
                    "b 1b",
                    "2:",
                    rem = inout(reg) rem,
                    max_g = inout(reg) max_g,
                    cnt = inout(reg) cnt,
                    bytes = inout(reg) bytes,
                    elems = inout(reg) elems,
                    src_ptr = inout(reg) src_ptr,
                    dst_ptr = inout(reg) dst_ptr,
                    lsh = in(reg) lsh,
                    shuf_a = in(reg) shuf_a_ptr,
                    shuf_b = in(reg) shuf_b_ptr,
                    out("z0") _,
                    out("z1") _,
                    out("z2") _,
                    out("z4") _,
                    out("z5") _,
                    out("z6") _,
                    out("p0") _,
                    out("p1") _,
                    options(nostack),
                );
            }
            let _ = (rem, max_g, cnt, bytes, elems, src_ptr, dst_ptr);
        }
        let done = groups * 4;
        if done < values.len() {
            swar::pack_10_swar(&values[done..], &mut dst[groups * 5..]);
        }
    }

    #[inline]
    pub fn unpack_12(src: &[u8], out: &mut [MaybeUninit<u16>]) {
        let pairs = out.len() >> 1;
        if pairs > 0 {
            let mut src_ptr = src.as_ptr();
            let mut out_ptr = out.as_mut_ptr().cast::<u16>();
            let mut rem = pairs;
            let mut cnth = 0usize;
            let mut cnt = 0usize;
            // SAFETY: `target_feature = "sve"` is statically enabled. Each iteration processes
            // `cnt = min(rem, cnth)` triples (`3 * cnt` input bytes -> `2 * cnt` `u16` outputs),
            // keeping `p0.b` strictly within the lower half (`<= cnth`) so `uunpklo` expands every
            // active byte into its corresponding `.h` lane.
            unsafe {
                core::arch::asm!(
                    "cnth {cnth}",
                    "1:",
                    "cbz {rem}, 2f",
                    "cmp {rem}, {cnth}",
                    "csel {cnt}, {rem}, {cnth}, lo",
                    "whilelt p0.b, xzr, {cnt}",
                    "whilelt p1.h, xzr, {cnt}",
                    "ld3b {{z0.b, z1.b, z2.b}}, p0/z, [{src_ptr}]",
                    "uunpklo z0.h, z0.b",
                    "uunpklo z1.h, z1.b",
                    "uunpklo z2.h, z2.b",
                    "lsl z3.h, z0.h, #4",
                    "lsr z4.h, z1.h, #4",
                    "orr z3.d, z3.d, z4.d",
                    "mov z4.d, z1.d",
                    "and z4.h, z4.h, #0xf",
                    "lsl z4.h, z4.h, #8",
                    "orr z4.d, z4.d, z2.d",
                    "st2h {{z3.h, z4.h}}, p1, [{out_ptr}]",
                    "add {src_ptr}, {src_ptr}, {cnt}",
                    "add {src_ptr}, {src_ptr}, {cnt}, lsl #1",
                    "add {out_ptr}, {out_ptr}, {cnt}, lsl #2",
                    "sub {rem}, {rem}, {cnt}",
                    "b 1b",
                    "2:",
                    rem = inout(reg) rem,
                    cnth = inout(reg) cnth,
                    cnt = inout(reg) cnt,
                    src_ptr = inout(reg) src_ptr,
                    out_ptr = inout(reg) out_ptr,
                    out("z0") _,
                    out("z1") _,
                    out("z2") _,
                    out("z3") _,
                    out("z4") _,
                    out("p0") _,
                    out("p1") _,
                    options(nostack),
                );
            }
            let _ = (rem, cnth, cnt, src_ptr, out_ptr);
        }
        if (out.len() & 1) != 0 {
            swar::unpack_12_swar(&src[pairs * 3..], &mut out[pairs * 2..]);
        }
    }

    #[inline]
    pub fn pack_12(values: &[u16], dst: &mut [u8]) {
        let pairs = values.len() >> 1;
        if pairs > 0 {
            let mut src_ptr = values.as_ptr();
            let mut dst_ptr = dst.as_mut_ptr();
            let mut rem = pairs;
            let mut cnth = 0usize;
            let mut cnt = 0usize;
            // SAFETY: `target_feature = "sve"` is statically enabled. Each iteration reads
            // `2 * cnt` `u16` values (`cnt <= cnth`), narrows the 3 output bytes via `uzp1` into
            // the lower `cnt` lanes, and stores `3 * cnt` bytes via `st3b`.
            unsafe {
                core::arch::asm!(
                    "cnth {cnth}",
                    "1:",
                    "cbz {rem}, 2f",
                    "cmp {rem}, {cnth}",
                    "csel {cnt}, {rem}, {cnth}, lo",
                    "whilelt p1.h, xzr, {cnt}",
                    "whilelt p0.b, xzr, {cnt}",
                    "ld2h {{z0.h, z1.h}}, p1/z, [{src_ptr}]",
                    "lsl z0.h, z0.h, #4",
                    "lsr z0.h, z0.h, #4",
                    "lsl z1.h, z1.h, #4",
                    "lsr z1.h, z1.h, #4",
                    "lsr z2.h, z0.h, #4",
                    "lsl z3.h, z0.h, #4",
                    "lsr z4.h, z1.h, #8",
                    "orr z3.d, z3.d, z4.d",
                    "uzp1 z2.b, z2.b, z2.b",
                    "uzp1 z3.b, z3.b, z3.b",
                    "uzp1 z4.b, z1.b, z1.b",
                    "st3b {{z2.b, z3.b, z4.b}}, p0, [{dst_ptr}]",
                    "add {src_ptr}, {src_ptr}, {cnt}, lsl #2",
                    "add {dst_ptr}, {dst_ptr}, {cnt}",
                    "add {dst_ptr}, {dst_ptr}, {cnt}, lsl #1",
                    "sub {rem}, {rem}, {cnt}",
                    "b 1b",
                    "2:",
                    rem = inout(reg) rem,
                    cnth = inout(reg) cnth,
                    cnt = inout(reg) cnt,
                    src_ptr = inout(reg) src_ptr,
                    dst_ptr = inout(reg) dst_ptr,
                    out("z0") _,
                    out("z1") _,
                    out("z2") _,
                    out("z3") _,
                    out("z4") _,
                    out("p0") _,
                    out("p1") _,
                    options(nostack),
                );
            }
            let _ = (rem, cnth, cnt, src_ptr, dst_ptr);
        }
        if (values.len() & 1) != 0 {
            swar::pack_12_swar(&values[pairs * 2..], &mut dst[pairs * 3..]);
        }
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
    use core::arch::aarch64::{
        uint8x8x3_t, uint16x8x2_t, vand_u8, vandq_u8, vandq_u16, vcombine_u8, vdup_n_u8,
        vdup_n_u16, vdupq_n_s8, vdupq_n_u8, vdupq_n_u16, vget_low_u8, vgetq_lane_u16, vld1_u8,
        vld1q_s16, vld1q_u8, vld1q_u16, vld2_u8, vld2q_u8, vld2q_u16, vld3_u8, vmovl_u8,
        vmovn_u16, vorr_u8, vorrq_u8, vorrq_u16, vqtbl1q_u8, vreinterpret_u8_u16,
        vreinterpretq_u8_u16, vreinterpretq_u16_u8, vrev16q_u8, vshl_n_u8, vshlq_n_u8,
        vshlq_n_u16, vshlq_u8, vshlq_u16, vshr_n_u8, vshrn_n_u16, vshrq_n_u16, vst1_u8, vst1q_u8,
        vst1q_u16, vst2q_u16, vst3_u8, vzip_u8,
    };
    use core::mem::MaybeUninit;

    use super::swar;

    #[inline]
    pub fn shift_left_bytes(src: &[u8], dst: &mut [u8], sh: u32) {
        let len = dst.len();
        debug_assert!(src.len() > len);
        debug_assert!((1..=7).contains(&sh));
        if len >= 16 {
            let mut i = 0usize;
            // SAFETY: NEON is statically enabled; `i + 16 <= len` and `src.len() >= len + 1` prove
            // `src[i..i+16]`, `src[i+1..i+17]`, and `dst[i..i+16]` are in bounds. The overlapping
            // tail at `off = len - 16` is safe because `src` and `dst` are disjoint.
            unsafe {
                let vsh_l = vdupq_n_s8(sh as i8);
                let vsh_r = vdupq_n_s8(-((8 - sh) as i8));
                while i + 16 <= len {
                    let v0 = vld1q_u8(src.as_ptr().add(i));
                    let v1 = vld1q_u8(src.as_ptr().add(i + 1));
                    vst1q_u8(
                        dst.as_mut_ptr().add(i),
                        vorrq_u8(vshlq_u8(v0, vsh_l), vshlq_u8(v1, vsh_r)),
                    );
                    i += 16;
                }
                if i < len {
                    let off = len - 16;
                    let v0 = vld1q_u8(src.as_ptr().add(off));
                    let v1 = vld1q_u8(src.as_ptr().add(off + 1));
                    vst1q_u8(
                        dst.as_mut_ptr().add(off),
                        vorrq_u8(vshlq_u8(v0, vsh_l), vshlq_u8(v1, vsh_r)),
                    );
                }
            }
        } else {
            swar::shift_left_bytes_swar(src, dst, sh);
        }
    }

    #[inline]
    pub fn unpack_16(src: &[u8], out: &mut [MaybeUninit<u16>]) {
        let len = out.len();
        let out_ptr = out.as_mut_ptr().cast::<u16>();
        let mut i = 0usize;
        // SAFETY: NEON is statically enabled; `i + 8 <= len` proves 16 input bytes and 8 `u16`
        // outputs are strictly in bounds.
        unsafe {
            while i + 8 <= len {
                let v = vld1q_u8(src.as_ptr().add(i * 2));
                let swapped = vreinterpretq_u16_u8(vrev16q_u8(v));
                vst1q_u16(out_ptr.add(i), swapped);
                i += 8;
            }
        }
        if i < len {
            swar::unpack_16_swar(&src[i * 2..], &mut out[i..]);
        }
    }

    #[inline]
    pub fn pack_16(values: &[u16], dst: &mut [u8]) {
        let len = values.len();
        let mut i = 0usize;
        // SAFETY: NEON is statically enabled; `i + 8 <= len` proves 8 `u16` inputs and 16 output
        // bytes are strictly in bounds.
        unsafe {
            while i + 8 <= len {
                let v = vld1q_u16(values.as_ptr().add(i));
                let swapped = vrev16q_u8(vreinterpretq_u8_u16(v));
                vst1q_u8(dst.as_mut_ptr().add(i * 2), swapped);
                i += 8;
            }
        }
        if i < len {
            swar::pack_16_swar(&values[i..], &mut dst[i * 2..]);
        }
    }

    #[inline]
    pub fn unpack_8(src: &[u8], out: &mut [MaybeUninit<u16>]) {
        let len = out.len();
        let out_ptr = out.as_mut_ptr().cast::<u16>();
        let mut i = 0usize;
        // SAFETY: NEON is statically enabled; `i + 8 <= len` proves 8 input bytes and 8 `u16`
        // outputs are strictly in bounds.
        unsafe {
            while i + 8 <= len {
                let v = vld1_u8(src.as_ptr().add(i));
                vst1q_u16(out_ptr.add(i), vmovl_u8(v));
                i += 8;
            }
        }
        if i < len {
            swar::unpack_8_swar(&src[i..], &mut out[i..]);
        }
    }

    #[inline]
    pub fn pack_8(values: &[u16], dst: &mut [u8]) {
        let len = values.len();
        let mut i = 0usize;
        // SAFETY: NEON is statically enabled; `i + 8 <= len` proves 8 `u16` inputs and 8 output
        // bytes are strictly in bounds.
        unsafe {
            while i + 8 <= len {
                let v = vld1q_u16(values.as_ptr().add(i));
                vst1_u8(dst.as_mut_ptr().add(i), vmovn_u16(v));
                i += 8;
            }
        }
        if i < len {
            swar::pack_8_swar(&values[i..], &mut dst[i..]);
        }
    }

    #[inline]
    pub fn unpack_4(src: &[u8], out: &mut [MaybeUninit<u16>]) {
        let len = out.len();
        let out_ptr = out.as_mut_ptr().cast::<u16>();
        let mut i = 0usize;
        let mut b = 0usize;
        // SAFETY: NEON is statically enabled; `i + 16 <= len` proves 8 input bytes and 16 `u16`
        // outputs are strictly in bounds.
        unsafe {
            let mask0f = vdup_n_u8(0x0F);
            while i + 16 <= len {
                let raw = vld1_u8(src.as_ptr().add(b));
                let hi = vshr_n_u8::<4>(raw);
                let lo = vand_u8(raw, mask0f);
                let zipped = vzip_u8(hi, lo);
                vst1q_u16(out_ptr.add(i), vmovl_u8(zipped.0));
                vst1q_u16(out_ptr.add(i + 8), vmovl_u8(zipped.1));
                i += 16;
                b += 8;
            }
        }
        if i < len {
            swar::unpack_4_swar(&src[b..], &mut out[i..]);
        }
    }

    #[inline]
    pub fn pack_4(values: &[u16], dst: &mut [u8]) {
        let len = values.len();
        let mut i = 0usize;
        let mut b = 0usize;
        // SAFETY: NEON is statically enabled; `i + 16 <= len` proves 16 `u16` inputs and 8 output
        // bytes are strictly in bounds.
        unsafe {
            let mask0f = vdup_n_u8(0x0F);
            while i + 16 <= len {
                let pair = vld2q_u16(values.as_ptr().add(i));
                let hi = vshl_n_u8::<4>(vmovn_u16(pair.0));
                let lo = vand_u8(vmovn_u16(pair.1), mask0f);
                vst1_u8(dst.as_mut_ptr().add(b), vorr_u8(hi, lo));
                i += 16;
                b += 8;
            }
        }
        if i < len {
            swar::pack_4_swar(&values[i..], &mut dst[b..]);
        }
    }

    #[inline]
    pub fn unpack_4_u8(src: &[u8], out: &mut [u8]) {
        let len = out.len();
        let mut i = 0usize;
        let mut b = 0usize;
        // SAFETY: NEON is statically enabled; `i + 16 <= len` proves 8 input bytes and 16 `u8`
        // outputs are strictly in bounds.
        unsafe {
            let mask0f = vdup_n_u8(0x0F);
            while i + 16 <= len {
                let raw = vld1_u8(src.as_ptr().add(b));
                let hi = vshr_n_u8::<4>(raw);
                let lo = vand_u8(raw, mask0f);
                let zipped = vzip_u8(hi, lo);
                vst1q_u8(out.as_mut_ptr().add(i), vcombine_u8(zipped.0, zipped.1));
                i += 16;
                b += 8;
            }
        }
        if i < len {
            swar::unpack_4_u8_swar(&src[b..], &mut out[i..]);
        }
    }

    #[inline]
    pub fn pack_4_u8(values: &[u8], dst: &mut [u8]) {
        let len = values.len();
        let mut i = 0usize;
        let mut b = 0usize;
        // SAFETY: NEON is statically enabled; `i + 32 <= len` proves 32 `u8` inputs and 16 output
        // bytes are strictly in bounds (`i + 16 <= len` proves 16 `u8` inputs and 8 output bytes).
        unsafe {
            let mask0fq = vdupq_n_u8(0x0F);
            while i + 32 <= len {
                let pair = vld2q_u8(values.as_ptr().add(i));
                let hi = vshlq_n_u8::<4>(pair.0);
                let lo = vandq_u8(pair.1, mask0fq);
                vst1q_u8(dst.as_mut_ptr().add(b), vorrq_u8(hi, lo));
                i += 32;
                b += 16;
            }
            if i + 16 <= len {
                let mask0f = vdup_n_u8(0x0F);
                let pair = vld2_u8(values.as_ptr().add(i));
                let hi = vshl_n_u8::<4>(pair.0);
                let lo = vand_u8(pair.1, mask0f);
                vst1_u8(dst.as_mut_ptr().add(b), vorr_u8(hi, lo));
                i += 16;
                b += 8;
            }
        }
        if i < len {
            swar::pack_4_u8_swar(&values[i..], &mut dst[b..]);
        }
    }

    #[inline]
    pub fn unpack_10(src: &[u8], out: &mut [MaybeUninit<u16>]) {
        const SHUF0: [u8; 16] = [1, 0, 2, 1, 3, 2, 4, 3, 6, 5, 7, 6, 8, 7, 9, 8];
        const SHUF1: [u8; 16] = [7, 6, 8, 7, 9, 8, 10, 9, 12, 11, 13, 12, 14, 13, 15, 14];
        const RSH: [i16; 8] = [-6, -4, -2, 0, -6, -4, -2, 0];

        let len = out.len();
        let out_ptr = out.as_mut_ptr().cast::<u16>();
        let src_len = src.len();
        let mut i = 0usize;
        let mut b = 0usize;
        // SAFETY: NEON is statically enabled. In the 16-elem loop, `i + 16 <= len` guarantees
        // `b + 20 <= src_len`, so both 16-byte loads at `b` (`b..b+16`) and `b+4` (`b+4..b+20`)
        // are strictly in bounds with zero overhang.
        unsafe {
            let shuf0 = vld1q_u8(SHUF0.as_ptr());
            let shuf1 = vld1q_u8(SHUF1.as_ptr());
            let rsh = vld1q_s16(RSH.as_ptr());
            let mask03ff = vdupq_n_u16(0x03FF);
            while i + 16 <= len {
                let raw0 = vld1q_u8(src.as_ptr().add(b));
                let raw1 = vld1q_u8(src.as_ptr().add(b + 4));
                let s0 = vreinterpretq_u16_u8(vqtbl1q_u8(raw0, shuf0));
                let s1 = vreinterpretq_u16_u8(vqtbl1q_u8(raw1, shuf1));
                let v0 = vandq_u16(vshlq_u16(s0, rsh), mask03ff);
                let v1 = vandq_u16(vshlq_u16(s1, rsh), mask03ff);
                vst1q_u16(out_ptr.add(i), v0);
                vst1q_u16(out_ptr.add(i + 8), v1);
                i += 16;
                b += 20;
            }
            if i + 8 <= len {
                let raw = if b + 16 <= src_len {
                    vld1q_u8(src.as_ptr().add(b))
                } else {
                    let lo = vld1_u8(src.as_ptr().add(b));
                    let tail2 = u16::from_ne_bytes([src[b + 8], src[b + 9]]);
                    let hi = vreinterpret_u8_u16(vdup_n_u16(tail2));
                    vcombine_u8(lo, hi)
                };
                let s = vreinterpretq_u16_u8(vqtbl1q_u8(raw, shuf0));
                let v = vandq_u16(vshlq_u16(s, rsh), mask03ff);
                vst1q_u16(out_ptr.add(i), v);
                i += 8;
                b += 10;
            }
        }
        if i < len {
            swar::unpack_10_swar(&src[b..], &mut out[i..]);
        }
    }

    #[inline]
    pub fn pack_10(values: &[u16], dst: &mut [u8]) {
        const LSH: [i16; 8] = [6, 4, 2, 0, 6, 4, 2, 0];
        const SHUF_A: [u8; 16] = [1, 0, 2, 4, 6, 9, 8, 10, 12, 14, 255, 255, 255, 255, 255, 255];
        const SHUF_B: [u8; 16] = [
            255, 3, 5, 7, 255, 255, 11, 13, 15, 255, 255, 255, 255, 255, 255, 255,
        ];

        let len = values.len();
        let mut i = 0usize;
        let mut b = 0usize;
        // SAFETY: NEON is statically enabled; `i + 8 <= len` proves 8 `u16` inputs and 10 output
        // bytes (`b..b+10`) are strictly in bounds. Writes exact 8B + 2B with zero overhang.
        unsafe {
            let lsh = vld1q_s16(LSH.as_ptr());
            let shuf_a = vld1q_u8(SHUF_A.as_ptr());
            let shuf_b = vld1q_u8(SHUF_B.as_ptr());
            let mask03ff = vdupq_n_u16(0x03FF);
            while i + 8 <= len {
                let v = vandq_u16(vld1q_u16(values.as_ptr().add(i)), mask03ff);
                let u = vreinterpretq_u8_u16(vshlq_u16(v, lsh));
                let packed = vorrq_u8(vqtbl1q_u8(u, shuf_a), vqtbl1q_u8(u, shuf_b));
                vst1_u8(dst.as_mut_ptr().add(b), vget_low_u8(packed));
                let tail2 = vgetq_lane_u16::<4>(vreinterpretq_u16_u8(packed));
                core::ptr::write_unaligned(dst.as_mut_ptr().add(b + 8).cast::<u16>(), tail2);
                i += 8;
                b += 10;
            }
        }
        if i < len {
            swar::pack_10_swar(&values[i..], &mut dst[b..]);
        }
    }

    #[inline]
    pub fn unpack_12(src: &[u8], out: &mut [MaybeUninit<u16>]) {
        let len = out.len();
        let out_ptr = out.as_mut_ptr().cast::<u16>();
        let mut i = 0usize;
        let mut b = 0usize;
        // SAFETY: NEON is statically enabled; `i + 16 <= len` proves 24 input bytes (8 triples)
        // and 16 `u16` outputs are strictly in bounds.
        unsafe {
            let mask0f = vdupq_n_u16(0x0F);
            while i + 16 <= len {
                let triples = vld3_u8(src.as_ptr().add(b));
                let b0 = vmovl_u8(triples.0);
                let b1 = vmovl_u8(triples.1);
                let b2 = vmovl_u8(triples.2);
                let v0 = vorrq_u16(vshlq_n_u16::<4>(b0), vshrq_n_u16::<4>(b1));
                let v1 = vorrq_u16(vshlq_n_u16::<8>(vandq_u16(b1, mask0f)), b2);
                vst2q_u16(out_ptr.add(i), uint16x8x2_t(v0, v1));
                i += 16;
                b += 24;
            }
        }
        if i < len {
            swar::unpack_12_swar(&src[b..], &mut out[i..]);
        }
    }

    #[inline]
    pub fn pack_12(values: &[u16], dst: &mut [u8]) {
        let len = values.len();
        let mut i = 0usize;
        let mut b = 0usize;
        // SAFETY: NEON is statically enabled; `i + 16 <= len` proves 16 `u16` inputs and 24 output
        // bytes are strictly in bounds.
        unsafe {
            let mask0fff = vdupq_n_u16(0x0FFF);
            while i + 16 <= len {
                let pair = vld2q_u16(values.as_ptr().add(i));
                let v0 = vandq_u16(pair.0, mask0fff);
                let v1 = vandq_u16(pair.1, mask0fff);
                let b0 = vshrn_n_u16::<4>(v0);
                let b1 = vorr_u8(vshl_n_u8::<4>(vmovn_u16(v0)), vshrn_n_u16::<8>(v1));
                let b2 = vmovn_u16(v1);
                vst3_u8(dst.as_mut_ptr().add(b), uint8x8x3_t(b0, b1, b2));
                i += 16;
                b += 24;
            }
        }
        if i < len {
            swar::pack_12_swar(&values[i..], &mut dst[b..]);
        }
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
    use core::arch::x86_64::{
        _mm_and_si128, _mm_cvtsi32_si128, _mm_loadu_si128, _mm_or_si128, _mm_set1_epi8,
        _mm_setr_epi8, _mm_setr_epi16, _mm_shuffle_epi8, _mm_sll_epi16, _mm_slli_epi16,
        _mm_slli_si128, _mm_srl_epi16, _mm_srli_epi16, _mm_srli_si128, _mm_storel_epi64,
        _mm_storeu_si128, _mm_unpackhi_epi8, _mm_unpacklo_epi8, _mm_unpacklo_epi64,
        _mm256_and_si256, _mm256_castsi128_si256, _mm256_castsi256_si128,
        _mm256_extracti128_si256, _mm256_inserti128_si256, _mm256_loadu_si256, _mm256_or_si256,
        _mm256_set1_epi8, _mm256_shuffle_epi8, _mm256_sll_epi16, _mm256_slli_epi16,
        _mm256_srl_epi16, _mm256_storeu_si256, _mm512_and_si512, _mm512_broadcast_i32x4,
        _mm512_castsi128_si512, _mm512_castsi512_si128, _mm512_cvtepi16_epi8,
        _mm512_cvtepu8_epi16, _mm512_extracti32x4_epi32, _mm512_inserti32x4, _mm512_loadu_si512,
        _mm512_mask_mov_epi16, _mm512_mulhi_epu16, _mm512_mullo_epi16, _mm512_or_si512,
        _mm512_set1_epi8, _mm512_set1_epi16, _mm512_shuffle_epi8, _mm512_sll_epi16,
        _mm512_slli_epi16, _mm512_srl_epi16, _mm512_srli_epi16, _mm512_storeu_si512,
    };
    use core::mem::MaybeUninit;

    use super::swar;

    #[inline]
    pub fn shift_left_bytes(src: &[u8], dst: &mut [u8], sh: u32) {
        let len = dst.len();
        debug_assert!(src.len() > len);
        debug_assert!((1..=7).contains(&sh));
        // SAFETY: AVX-512F/BW/VL are statically enabled; `src.len() >= len + 1` and `src`/`dst`
        // are disjoint, so every in-bounds full and overlapping-tail load/store is strictly valid.
        unsafe {
            let sh_v = _mm_cvtsi32_si128(sh as i32);
            let rsh_v = _mm_cvtsi32_si128((8 - sh) as i32);
            if len >= 64 {
                let hi_mask = _mm512_set1_epi8((0xFFu8 << sh) as i8);
                let lo_mask = _mm512_set1_epi8(((1u8 << sh) - 1) as i8);
                let mut i = 0usize;
                while i + 64 <= len {
                    let v0 = _mm512_loadu_si512(src.as_ptr().add(i).cast());
                    let v1 = _mm512_loadu_si512(src.as_ptr().add(i + 1).cast());
                    let hi = _mm512_and_si512(_mm512_sll_epi16(v0, sh_v), hi_mask);
                    let lo = _mm512_and_si512(_mm512_srl_epi16(v1, rsh_v), lo_mask);
                    _mm512_storeu_si512(dst.as_mut_ptr().add(i).cast(), _mm512_or_si512(hi, lo));
                    i += 64;
                }
                if i < len {
                    let off = len - 64;
                    let v0 = _mm512_loadu_si512(src.as_ptr().add(off).cast());
                    let v1 = _mm512_loadu_si512(src.as_ptr().add(off + 1).cast());
                    let hi = _mm512_and_si512(_mm512_sll_epi16(v0, sh_v), hi_mask);
                    let lo = _mm512_and_si512(_mm512_srl_epi16(v1, rsh_v), lo_mask);
                    _mm512_storeu_si512(dst.as_mut_ptr().add(off).cast(), _mm512_or_si512(hi, lo));
                }
            } else if len >= 32 {
                let hi_mask = _mm256_set1_epi8((0xFFu8 << sh) as i8);
                let lo_mask = _mm256_set1_epi8(((1u8 << sh) - 1) as i8);
                let v0 = _mm256_loadu_si256(src.as_ptr().cast());
                let v1 = _mm256_loadu_si256(src.as_ptr().add(1).cast());
                let hi = _mm256_and_si256(_mm256_sll_epi16(v0, sh_v), hi_mask);
                let lo = _mm256_and_si256(_mm256_srl_epi16(v1, rsh_v), lo_mask);
                _mm256_storeu_si256(dst.as_mut_ptr().cast(), _mm256_or_si256(hi, lo));
                if len > 32 {
                    let off = len - 32;
                    let v0 = _mm256_loadu_si256(src.as_ptr().add(off).cast());
                    let v1 = _mm256_loadu_si256(src.as_ptr().add(off + 1).cast());
                    let hi = _mm256_and_si256(_mm256_sll_epi16(v0, sh_v), hi_mask);
                    let lo = _mm256_and_si256(_mm256_srl_epi16(v1, rsh_v), lo_mask);
                    _mm256_storeu_si256(dst.as_mut_ptr().add(off).cast(), _mm256_or_si256(hi, lo));
                }
            } else if len >= 16 {
                let hi_mask = _mm_set1_epi8((0xFFu8 << sh) as i8);
                let lo_mask = _mm_set1_epi8(((1u8 << sh) - 1) as i8);
                let v0 = _mm_loadu_si128(src.as_ptr().cast());
                let v1 = _mm_loadu_si128(src.as_ptr().add(1).cast());
                let hi = _mm_and_si128(_mm_sll_epi16(v0, sh_v), hi_mask);
                let lo = _mm_and_si128(_mm_srl_epi16(v1, rsh_v), lo_mask);
                _mm_storeu_si128(dst.as_mut_ptr().cast(), _mm_or_si128(hi, lo));
                if len > 16 {
                    let off = len - 16;
                    let v0 = _mm_loadu_si128(src.as_ptr().add(off).cast());
                    let v1 = _mm_loadu_si128(src.as_ptr().add(off + 1).cast());
                    let hi = _mm_and_si128(_mm_sll_epi16(v0, sh_v), hi_mask);
                    let lo = _mm_and_si128(_mm_srl_epi16(v1, rsh_v), lo_mask);
                    _mm_storeu_si128(dst.as_mut_ptr().add(off).cast(), _mm_or_si128(hi, lo));
                }
            } else {
                swar::shift_left_bytes_swar(src, dst, sh);
            }
        }
    }

    #[inline]
    pub fn unpack_16(src: &[u8], out: &mut [MaybeUninit<u16>]) {
        let len = out.len();
        let out_ptr = out.as_mut_ptr().cast::<u16>();
        let mut i = 0usize;
        // SAFETY: AVX-512F/BW/VL are statically enabled; `i + 32 <= len` proves 64 input bytes
        // and 32 `u16` outputs are in bounds.
        unsafe {
            let swap128 = _mm_setr_epi8(1, 0, 3, 2, 5, 4, 7, 6, 9, 8, 11, 10, 13, 12, 15, 14);
            let swap = _mm512_broadcast_i32x4(swap128);
            while i + 32 <= len {
                let v = _mm512_loadu_si512(src.as_ptr().add(i * 2).cast());
                _mm512_storeu_si512(out_ptr.add(i).cast(), _mm512_shuffle_epi8(v, swap));
                i += 32;
            }
        }
        if i < len {
            swar::unpack_16_swar(&src[i * 2..], &mut out[i..]);
        }
    }

    #[inline]
    pub fn pack_16(values: &[u16], dst: &mut [u8]) {
        let len = values.len();
        let mut i = 0usize;
        // SAFETY: AVX-512F/BW/VL are statically enabled; `i + 32 <= len` proves 32 `u16` inputs
        // and 64 output bytes are in bounds.
        unsafe {
            let swap128 = _mm_setr_epi8(1, 0, 3, 2, 5, 4, 7, 6, 9, 8, 11, 10, 13, 12, 15, 14);
            let swap = _mm512_broadcast_i32x4(swap128);
            while i + 32 <= len {
                let v = _mm512_loadu_si512(values.as_ptr().add(i).cast());
                _mm512_storeu_si512(
                    dst.as_mut_ptr().add(i * 2).cast(),
                    _mm512_shuffle_epi8(v, swap),
                );
                i += 32;
            }
        }
        if i < len {
            swar::pack_16_swar(&values[i..], &mut dst[i * 2..]);
        }
    }

    #[inline]
    pub fn unpack_8(src: &[u8], out: &mut [MaybeUninit<u16>]) {
        let len = out.len();
        let out_ptr = out.as_mut_ptr().cast::<u16>();
        let mut i = 0usize;
        // SAFETY: AVX-512F/BW/VL are statically enabled; `i + 32 <= len` proves 32 input bytes
        // and 32 `u16` outputs are in bounds.
        unsafe {
            while i + 32 <= len {
                let v = _mm256_loadu_si256(src.as_ptr().add(i).cast());
                _mm512_storeu_si512(out_ptr.add(i).cast(), _mm512_cvtepu8_epi16(v));
                i += 32;
            }
        }
        if i < len {
            swar::unpack_8_swar(&src[i..], &mut out[i..]);
        }
    }

    #[inline]
    pub fn pack_8(values: &[u16], dst: &mut [u8]) {
        let len = values.len();
        let mut i = 0usize;
        // SAFETY: AVX-512F/BW/VL are statically enabled; `i + 32 <= len` proves 32 `u16` inputs
        // and 32 output bytes are in bounds.
        unsafe {
            while i + 32 <= len {
                let v = _mm512_loadu_si512(values.as_ptr().add(i).cast());
                _mm256_storeu_si256(dst.as_mut_ptr().add(i).cast(), _mm512_cvtepi16_epi8(v));
                i += 32;
            }
        }
        if i < len {
            swar::pack_8_swar(&values[i..], &mut dst[i..]);
        }
    }

    #[inline]
    pub fn unpack_4(src: &[u8], out: &mut [MaybeUninit<u16>]) {
        let len = out.len();
        let out_ptr = out.as_mut_ptr().cast::<u16>();
        let mut i = 0usize;
        let mut b = 0usize;
        // SAFETY: AVX-512F/BW/VL are statically enabled; `i + 32 <= len` proves 16 input bytes
        // and 32 `u16` outputs are in bounds.
        unsafe {
            let mask0f = _mm_set1_epi8(0x0F);
            while i + 32 <= len {
                let raw = _mm_loadu_si128(src.as_ptr().add(b).cast());
                let hi = _mm_and_si128(_mm_srli_epi16(raw, 4), mask0f);
                let lo = _mm_and_si128(raw, mask0f);
                let lo16 = _mm_unpacklo_epi8(hi, lo);
                let hi16 = _mm_unpackhi_epi8(hi, lo);
                let bytes32 = _mm256_inserti128_si256::<1>(_mm256_castsi128_si256(lo16), hi16);
                _mm512_storeu_si512(out_ptr.add(i).cast(), _mm512_cvtepu8_epi16(bytes32));
                i += 32;
                b += 16;
            }
        }
        if i < len {
            swar::unpack_4_swar(&src[b..], &mut out[i..]);
        }
    }

    #[inline]
    pub fn pack_4(values: &[u16], dst: &mut [u8]) {
        let len = values.len();
        let mut i = 0usize;
        let mut b = 0usize;
        // SAFETY: AVX-512F/BW/VL are statically enabled; `i + 32 <= len` proves 32 `u16` inputs
        // and 16 output bytes are in bounds.
        unsafe {
            let mask0f = _mm512_set1_epi16(0x000F);
            let even_shuf = _mm_setr_epi8(0, 2, 4, 6, 8, 10, 12, 14, -1, -1, -1, -1, -1, -1, -1, -1);
            let odd_shuf = _mm_setr_epi8(1, 3, 5, 7, 9, 11, 13, 15, -1, -1, -1, -1, -1, -1, -1, -1);
            while i + 32 <= len {
                let v = _mm512_and_si512(_mm512_loadu_si512(values.as_ptr().add(i).cast()), mask0f);
                let bytes32 = _mm512_cvtepi16_epi8(v);
                let lo16 = _mm256_castsi256_si128(bytes32);
                let hi16 = _mm256_extracti128_si256::<1>(bytes32);
                let p_lo = _mm_or_si128(
                    _mm_slli_epi16(_mm_shuffle_epi8(lo16, even_shuf), 4),
                    _mm_shuffle_epi8(lo16, odd_shuf),
                );
                let p_hi = _mm_or_si128(
                    _mm_slli_epi16(_mm_shuffle_epi8(hi16, even_shuf), 4),
                    _mm_shuffle_epi8(hi16, odd_shuf),
                );
                let packed = _mm_unpacklo_epi64(p_lo, p_hi);
                _mm_storeu_si128(dst.as_mut_ptr().add(b).cast(), packed);
                i += 32;
                b += 16;
            }
        }
        if i < len {
            swar::pack_4_swar(&values[i..], &mut dst[b..]);
        }
    }

    #[inline]
    pub fn unpack_4_u8(src: &[u8], out: &mut [u8]) {
        let len = out.len();
        let mut i = 0usize;
        let mut b = 0usize;
        // SAFETY: AVX-512F/BW/VL are statically enabled; `i + 32 <= len` proves 16 input bytes
        // and 32 `u8` outputs are in bounds.
        unsafe {
            let mask0f = _mm_set1_epi8(0x0F);
            while i + 32 <= len {
                let raw = _mm_loadu_si128(src.as_ptr().add(b).cast());
                let hi = _mm_and_si128(_mm_srli_epi16(raw, 4), mask0f);
                let lo = _mm_and_si128(raw, mask0f);
                let lo16 = _mm_unpacklo_epi8(hi, lo);
                let hi16 = _mm_unpackhi_epi8(hi, lo);
                let bytes32 = _mm256_inserti128_si256::<1>(_mm256_castsi128_si256(lo16), hi16);
                _mm256_storeu_si256(out.as_mut_ptr().add(i).cast(), bytes32);
                i += 32;
                b += 16;
            }
        }
        if i < len {
            swar::unpack_4_u8_swar(&src[b..], &mut out[i..]);
        }
    }

    #[inline]
    pub fn pack_4_u8(values: &[u8], dst: &mut [u8]) {
        let len = values.len();
        let mut i = 0usize;
        let mut b = 0usize;
        // SAFETY: AVX-512F/BW/VL are statically enabled; `i + 32 <= len` proves 32 `u8` inputs
        // and 16 output bytes are in bounds.
        unsafe {
            let mask0f = _mm256_set1_epi8(0x0F);
            let even128 = _mm_setr_epi8(0, 2, 4, 6, 8, 10, 12, 14, -1, -1, -1, -1, -1, -1, -1, -1);
            let odd128 = _mm_setr_epi8(1, 3, 5, 7, 9, 11, 13, 15, -1, -1, -1, -1, -1, -1, -1, -1);
            let even_shuf = _mm256_inserti128_si256::<1>(_mm256_castsi128_si256(even128), even128);
            let odd_shuf = _mm256_inserti128_si256::<1>(_mm256_castsi128_si256(odd128), odd128);
            while i + 32 <= len {
                let v = _mm256_and_si256(_mm256_loadu_si256(values.as_ptr().add(i).cast()), mask0f);
                let res = _mm256_or_si256(
                    _mm256_slli_epi16(_mm256_shuffle_epi8(v, even_shuf), 4),
                    _mm256_shuffle_epi8(v, odd_shuf),
                );
                let p0 = _mm256_castsi256_si128(res);
                let p1 = _mm256_extracti128_si256::<1>(res);
                _mm_storeu_si128(dst.as_mut_ptr().add(b).cast(), _mm_unpacklo_epi64(p0, p1));
                i += 32;
                b += 16;
            }
        }
        if i < len {
            swar::pack_4_u8_swar(&values[i..], &mut dst[b..]);
        }
    }

    #[inline]
    pub fn unpack_10(src: &[u8], out: &mut [MaybeUninit<u16>]) {
        let len = out.len();
        let out_ptr = out.as_mut_ptr().cast::<u16>();
        let mut i = 0usize;
        let mut b = 0usize;
        // SAFETY: AVX-512F/BW/VL are statically enabled; `i + 32 <= len` guarantees 40 input bytes
        // (`b..b+40`) and 32 `u16` outputs. All four 16-byte loads at `b`, `b+10`, `b+20`, `b+24`
        // stay strictly within `[b..b+40]` with zero overhang.
        unsafe {
            let shuf_lo = _mm_setr_epi8(1, 0, 2, 1, 3, 2, 4, 3, 6, 5, 7, 6, 8, 7, 9, 8);
            let shuf_hi = _mm_setr_epi8(7, 6, 8, 7, 9, 8, 10, 9, 12, 11, 13, 12, 14, 13, 15, 14);
            let shuf = _mm512_inserti32x4::<3>(_mm512_broadcast_i32x4(shuf_lo), shuf_hi);
            let mul_rsh128 = _mm_setr_epi16(1024, 4096, 16384, 0, 1024, 4096, 16384, 0);
            let mul_rsh = _mm512_broadcast_i32x4(mul_rsh128);
            let mask03ff = _mm512_set1_epi16(0x03FF);
            while i + 32 <= len {
                let c0 = _mm_loadu_si128(src.as_ptr().add(b).cast());
                let c1 = _mm_loadu_si128(src.as_ptr().add(b + 10).cast());
                let c2 = _mm_loadu_si128(src.as_ptr().add(b + 20).cast());
                let c3 = _mm_loadu_si128(src.as_ptr().add(b + 24).cast());
                let v = _mm512_inserti32x4::<3>(
                    _mm512_inserti32x4::<2>(
                        _mm512_inserti32x4::<1>(_mm512_castsi128_si512(c0), c1),
                        c2,
                    ),
                    c3,
                );
                let s = _mm512_shuffle_epi8(v, shuf);
                let shifted = _mm512_mulhi_epu16(s, mul_rsh);
                let blended = _mm512_mask_mov_epi16(shifted, 0x8888_8888, s);
                _mm512_storeu_si512(out_ptr.add(i).cast(), _mm512_and_si512(blended, mask03ff));
                i += 32;
                b += 40;
            }
        }
        if i < len {
            swar::unpack_10_swar(&src[b..], &mut out[i..]);
        }
    }

    #[inline]
    pub fn pack_10(values: &[u16], dst: &mut [u8]) {
        let len = values.len();
        let mut i = 0usize;
        let mut b = 0usize;
        // SAFETY: AVX-512F/BW/VL are statically enabled; `i + 32 <= len` proves 32 `u16` inputs
        // and 40 output bytes (`b..b+40`) are in bounds. Writes exact 16B + 16B + 8B = 40B with
        // zero overhang.
        unsafe {
            let mask03ff = _mm512_set1_epi16(0x03FF);
            let mul_lsh128 = _mm_setr_epi16(64, 16, 4, 1, 64, 16, 4, 1);
            let mul_lsh = _mm512_broadcast_i32x4(mul_lsh128);
            let shuf_a128 = _mm_setr_epi8(1, 0, 2, 4, 6, 9, 8, 10, 12, 14, -1, -1, -1, -1, -1, -1);
            let shuf_b128 = _mm_setr_epi8(
                -1, 3, 5, 7, -1, -1, 11, 13, 15, -1, -1, -1, -1, -1, -1, -1,
            );
            let shuf_a = _mm512_broadcast_i32x4(shuf_a128);
            let shuf_b = _mm512_broadcast_i32x4(shuf_b128);
            while i + 32 <= len {
                let v = _mm512_and_si512(
                    _mm512_loadu_si512(values.as_ptr().add(i).cast()),
                    mask03ff,
                );
                let u = _mm512_mullo_epi16(v, mul_lsh);
                let packed = _mm512_or_si512(
                    _mm512_shuffle_epi8(u, shuf_a),
                    _mm512_shuffle_epi8(u, shuf_b),
                );
                let p0 = _mm512_castsi512_si128(packed);
                let p1 = _mm512_extracti32x4_epi32::<1>(packed);
                let p2 = _mm512_extracti32x4_epi32::<2>(packed);
                let p3 = _mm512_extracti32x4_epi32::<3>(packed);
                let out0 = _mm_or_si128(p0, _mm_slli_si128::<10>(p1));
                let out1 = _mm_or_si128(
                    _mm_or_si128(_mm_srli_si128::<6>(p1), _mm_slli_si128::<4>(p2)),
                    _mm_slli_si128::<14>(p3),
                );
                let out2 = _mm_srli_si128::<2>(p3);
                _mm_storeu_si128(dst.as_mut_ptr().add(b).cast(), out0);
                _mm_storeu_si128(dst.as_mut_ptr().add(b + 16).cast(), out1);
                _mm_storel_epi64(dst.as_mut_ptr().add(b + 32).cast(), out2);
                i += 32;
                b += 40;
            }
        }
        if i < len {
            swar::pack_10_swar(&values[i..], &mut dst[b..]);
        }
    }

    #[inline]
    pub fn unpack_12(src: &[u8], out: &mut [MaybeUninit<u16>]) {
        let len = out.len();
        let out_ptr = out.as_mut_ptr().cast::<u16>();
        let mut i = 0usize;
        let mut b = 0usize;
        // SAFETY: AVX-512F/BW/VL are statically enabled; `i + 32 <= len` proves 48 input bytes
        // (`b..b+48`) and 32 `u16` outputs are in bounds. All four 16-byte loads at `b`, `b+12`,
        // `b+24`, and `b+32` stay strictly within `[b..b+48]` with zero overhang.
        unsafe {
            let shuf_lo = _mm_setr_epi8(1, 0, 2, 1, 4, 3, 5, 4, 7, 6, 8, 7, 10, 9, 11, 10);
            let shuf_hi = _mm_setr_epi8(5, 4, 6, 5, 8, 7, 9, 8, 11, 10, 12, 11, 14, 13, 15, 14);
            let shuf = _mm512_inserti32x4::<3>(_mm512_broadcast_i32x4(shuf_lo), shuf_hi);
            let mask0fff = _mm512_set1_epi16(0x0FFF);
            while i + 32 <= len {
                let c0 = _mm_loadu_si128(src.as_ptr().add(b).cast());
                let c1 = _mm_loadu_si128(src.as_ptr().add(b + 12).cast());
                let c2 = _mm_loadu_si128(src.as_ptr().add(b + 24).cast());
                let c3 = _mm_loadu_si128(src.as_ptr().add(b + 32).cast());
                let v = _mm512_inserti32x4::<3>(
                    _mm512_inserti32x4::<2>(
                        _mm512_inserti32x4::<1>(_mm512_castsi128_si512(c0), c1),
                        c2,
                    ),
                    c3,
                );
                let s = _mm512_shuffle_epi8(v, shuf);
                let even = _mm512_srli_epi16(s, 4);
                let odd = _mm512_and_si512(s, mask0fff);
                let res = _mm512_mask_mov_epi16(even, 0xAAAA_AAAA, odd);
                _mm512_storeu_si512(out_ptr.add(i).cast(), res);
                i += 32;
                b += 48;
            }
        }
        if i < len {
            swar::unpack_12_swar(&src[b..], &mut out[i..]);
        }
    }

    #[inline]
    pub fn pack_12(values: &[u16], dst: &mut [u8]) {
        let len = values.len();
        let mut i = 0usize;
        let mut b = 0usize;
        // SAFETY: AVX-512F/BW/VL are statically enabled; `i + 32 <= len` proves 32 `u16` inputs
        // and 48 output bytes (`b..b+48`) are in bounds. Writes exact 3x16B = 48B with zero overhang.
        unsafe {
            let mask0fff = _mm512_set1_epi16(0x0FFF);
            let shuf_a128 = _mm_setr_epi8(1, 0, -1, 5, 4, -1, 9, 8, -1, 13, 12, -1, -1, -1, -1, -1);
            let shuf_b128 = _mm_setr_epi8(-1, 3, 2, -1, 7, 6, -1, 11, 10, -1, 15, 14, -1, -1, -1, -1);
            let shuf_a = _mm512_broadcast_i32x4(shuf_a128);
            let shuf_b = _mm512_broadcast_i32x4(shuf_b128);
            while i + 32 <= len {
                let v = _mm512_and_si512(
                    _mm512_loadu_si512(values.as_ptr().add(i).cast()),
                    mask0fff,
                );
                let v_sh4 = _mm512_slli_epi16(v, 4);
                let packed = _mm512_or_si512(
                    _mm512_shuffle_epi8(v_sh4, shuf_a),
                    _mm512_shuffle_epi8(v, shuf_b),
                );
                let p0 = _mm512_castsi512_si128(packed);
                let p1 = _mm512_extracti32x4_epi32::<1>(packed);
                let p2 = _mm512_extracti32x4_epi32::<2>(packed);
                let p3 = _mm512_extracti32x4_epi32::<3>(packed);
                let out0 = _mm_or_si128(p0, _mm_slli_si128::<12>(p1));
                let out1 = _mm_or_si128(_mm_srli_si128::<4>(p1), _mm_slli_si128::<8>(p2));
                let out2 = _mm_or_si128(_mm_srli_si128::<8>(p2), _mm_slli_si128::<4>(p3));
                _mm_storeu_si128(dst.as_mut_ptr().add(b).cast(), out0);
                _mm_storeu_si128(dst.as_mut_ptr().add(b + 16).cast(), out1);
                _mm_storeu_si128(dst.as_mut_ptr().add(b + 32).cast(), out2);
                i += 32;
                b += 48;
            }
        }
        if i < len {
            swar::pack_12_swar(&values[i..], &mut dst[b..]);
        }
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
    use core::arch::x86_64::{
        _mm_and_si128, _mm_cvtsi32_si128, _mm_cvtsi128_si32, _mm_loadl_epi64, _mm_loadu_si128,
        _mm_or_si128, _mm_set1_epi8, _mm_setr_epi8, _mm_shuffle_epi8, _mm_sll_epi16,
        _mm_slli_epi16, _mm_slli_si128, _mm_srl_epi16, _mm_srli_epi16, _mm_srli_si128,
        _mm_storel_epi64, _mm_storeu_si128, _mm_unpackhi_epi8, _mm_unpacklo_epi8,
        _mm_unpacklo_epi64, _mm256_and_si256, _mm256_blend_epi16, _mm256_castsi128_si256,
        _mm256_castsi256_si128, _mm256_cvtepu8_epi16, _mm256_extracti128_si256,
        _mm256_inserti128_si256, _mm256_loadu_si256, _mm256_mulhi_epu16, _mm256_mullo_epi16,
        _mm256_or_si256, _mm256_packus_epi16, _mm256_permute4x64_epi64, _mm256_set1_epi8,
        _mm256_set1_epi16, _mm256_setr_epi8, _mm256_setr_epi16, _mm256_shuffle_epi8,
        _mm256_sll_epi16, _mm256_slli_epi16, _mm256_srl_epi16, _mm256_srli_epi16,
        _mm256_storeu_si256,
    };
    use core::mem::MaybeUninit;

    use super::swar;

    #[inline]
    pub fn shift_left_bytes(src: &[u8], dst: &mut [u8], sh: u32) {
        let len = dst.len();
        debug_assert!(src.len() > len);
        debug_assert!((1..=7).contains(&sh));
        // SAFETY: AVX2 is statically enabled; `src.len() >= len + 1` and `src`/`dst` are disjoint,
        // so full and overlapping-tail loads/stores stay strictly within bounds.
        unsafe {
            let sh_v = _mm_cvtsi32_si128(sh as i32);
            let rsh_v = _mm_cvtsi32_si128((8 - sh) as i32);
            if len >= 32 {
                let hi_mask = _mm256_set1_epi8((0xFFu8 << sh) as i8);
                let lo_mask = _mm256_set1_epi8(((1u8 << sh) - 1) as i8);
                let mut i = 0usize;
                while i + 32 <= len {
                    let v0 = _mm256_loadu_si256(src.as_ptr().add(i).cast());
                    let v1 = _mm256_loadu_si256(src.as_ptr().add(i + 1).cast());
                    let hi = _mm256_and_si256(_mm256_sll_epi16(v0, sh_v), hi_mask);
                    let lo = _mm256_and_si256(_mm256_srl_epi16(v1, rsh_v), lo_mask);
                    _mm256_storeu_si256(dst.as_mut_ptr().add(i).cast(), _mm256_or_si256(hi, lo));
                    i += 32;
                }
                if i < len {
                    let off = len - 32;
                    let v0 = _mm256_loadu_si256(src.as_ptr().add(off).cast());
                    let v1 = _mm256_loadu_si256(src.as_ptr().add(off + 1).cast());
                    let hi = _mm256_and_si256(_mm256_sll_epi16(v0, sh_v), hi_mask);
                    let lo = _mm256_and_si256(_mm256_srl_epi16(v1, rsh_v), lo_mask);
                    _mm256_storeu_si256(dst.as_mut_ptr().add(off).cast(), _mm256_or_si256(hi, lo));
                }
            } else if len >= 16 {
                let hi_mask = _mm_set1_epi8((0xFFu8 << sh) as i8);
                let lo_mask = _mm_set1_epi8(((1u8 << sh) - 1) as i8);
                let v0 = _mm_loadu_si128(src.as_ptr().cast());
                let v1 = _mm_loadu_si128(src.as_ptr().add(1).cast());
                let hi = _mm_and_si128(_mm_sll_epi16(v0, sh_v), hi_mask);
                let lo = _mm_and_si128(_mm_srl_epi16(v1, rsh_v), lo_mask);
                _mm_storeu_si128(dst.as_mut_ptr().cast(), _mm_or_si128(hi, lo));
                if len > 16 {
                    let off = len - 16;
                    let v0 = _mm_loadu_si128(src.as_ptr().add(off).cast());
                    let v1 = _mm_loadu_si128(src.as_ptr().add(off + 1).cast());
                    let hi = _mm_and_si128(_mm_sll_epi16(v0, sh_v), hi_mask);
                    let lo = _mm_and_si128(_mm_srl_epi16(v1, rsh_v), lo_mask);
                    _mm_storeu_si128(dst.as_mut_ptr().add(off).cast(), _mm_or_si128(hi, lo));
                }
            } else {
                swar::shift_left_bytes_swar(src, dst, sh);
            }
        }
    }

    #[inline]
    pub fn unpack_16(src: &[u8], out: &mut [MaybeUninit<u16>]) {
        let len = out.len();
        let out_ptr = out.as_mut_ptr().cast::<u16>();
        let mut i = 0usize;
        // SAFETY: AVX2 is statically enabled; `i + 16 <= len` proves 32 input bytes and 16 `u16`
        // outputs are strictly in bounds.
        unsafe {
            let swap = _mm256_setr_epi8(
                1, 0, 3, 2, 5, 4, 7, 6, 9, 8, 11, 10, 13, 12, 15, 14, 1, 0, 3, 2, 5, 4, 7, 6, 9,
                8, 11, 10, 13, 12, 15, 14,
            );
            while i + 16 <= len {
                let v = _mm256_loadu_si256(src.as_ptr().add(i * 2).cast());
                _mm256_storeu_si256(out_ptr.add(i).cast(), _mm256_shuffle_epi8(v, swap));
                i += 16;
            }
        }
        if i < len {
            swar::unpack_16_swar(&src[i * 2..], &mut out[i..]);
        }
    }

    #[inline]
    pub fn pack_16(values: &[u16], dst: &mut [u8]) {
        let len = values.len();
        let mut i = 0usize;
        // SAFETY: AVX2 is statically enabled; `i + 16 <= len` proves 16 `u16` inputs and 32 output
        // bytes are strictly in bounds.
        unsafe {
            let swap = _mm256_setr_epi8(
                1, 0, 3, 2, 5, 4, 7, 6, 9, 8, 11, 10, 13, 12, 15, 14, 1, 0, 3, 2, 5, 4, 7, 6, 9,
                8, 11, 10, 13, 12, 15, 14,
            );
            while i + 16 <= len {
                let v = _mm256_loadu_si256(values.as_ptr().add(i).cast());
                _mm256_storeu_si256(
                    dst.as_mut_ptr().add(i * 2).cast(),
                    _mm256_shuffle_epi8(v, swap),
                );
                i += 16;
            }
        }
        if i < len {
            swar::pack_16_swar(&values[i..], &mut dst[i * 2..]);
        }
    }

    #[inline]
    pub fn unpack_8(src: &[u8], out: &mut [MaybeUninit<u16>]) {
        let len = out.len();
        let out_ptr = out.as_mut_ptr().cast::<u16>();
        let mut i = 0usize;
        // SAFETY: AVX2 is statically enabled; `i + 16 <= len` proves 16 input bytes and 16 `u16`
        // outputs are strictly in bounds.
        unsafe {
            while i + 16 <= len {
                let v = _mm_loadu_si128(src.as_ptr().add(i).cast());
                _mm256_storeu_si256(out_ptr.add(i).cast(), _mm256_cvtepu8_epi16(v));
                i += 16;
            }
        }
        if i < len {
            swar::unpack_8_swar(&src[i..], &mut out[i..]);
        }
    }

    #[inline]
    pub fn pack_8(values: &[u16], dst: &mut [u8]) {
        let len = values.len();
        let mut i = 0usize;
        // SAFETY: AVX2 is statically enabled; `i + 16 <= len` proves 16 `u16` inputs and 16 output
        // bytes are strictly in bounds.
        unsafe {
            let mask_ff = _mm256_set1_epi16(0x00FF);
            while i + 16 <= len {
                let v = _mm256_and_si256(
                    _mm256_loadu_si256(values.as_ptr().add(i).cast()),
                    mask_ff,
                );
                let packed = _mm256_packus_epi16(v, v);
                let ordered = _mm256_permute4x64_epi64::<0xD8>(packed);
                _mm_storeu_si128(
                    dst.as_mut_ptr().add(i).cast(),
                    _mm256_castsi256_si128(ordered),
                );
                i += 16;
            }
        }
        if i < len {
            swar::pack_8_swar(&values[i..], &mut dst[i..]);
        }
    }

    #[inline]
    pub fn unpack_4(src: &[u8], out: &mut [MaybeUninit<u16>]) {
        let len = out.len();
        let out_ptr = out.as_mut_ptr().cast::<u16>();
        let mut i = 0usize;
        let mut b = 0usize;
        // SAFETY: AVX2 is statically enabled; `i + 16 <= len` proves 8 input bytes and 16 `u16`
        // outputs are strictly in bounds.
        unsafe {
            let mask0f = _mm_set1_epi8(0x0F);
            while i + 16 <= len {
                let raw = _mm_loadl_epi64(src.as_ptr().add(b).cast());
                let hi = _mm_and_si128(_mm_srli_epi16(raw, 4), mask0f);
                let lo = _mm_and_si128(raw, mask0f);
                let interleaved = _mm_unpacklo_epi8(hi, lo);
                _mm256_storeu_si256(out_ptr.add(i).cast(), _mm256_cvtepu8_epi16(interleaved));
                i += 16;
                b += 8;
            }
        }
        if i < len {
            swar::unpack_4_swar(&src[b..], &mut out[i..]);
        }
    }

    #[inline]
    pub fn pack_4(values: &[u16], dst: &mut [u8]) {
        let len = values.len();
        let mut i = 0usize;
        let mut b = 0usize;
        // SAFETY: AVX2 is statically enabled; `i + 16 <= len` proves 16 `u16` inputs and 8 output
        // bytes are strictly in bounds.
        unsafe {
            let mask0f = _mm256_set1_epi16(0x000F);
            let even_shuf = _mm_setr_epi8(0, 2, 4, 6, 8, 10, 12, 14, -1, -1, -1, -1, -1, -1, -1, -1);
            let odd_shuf = _mm_setr_epi8(1, 3, 5, 7, 9, 11, 13, 15, -1, -1, -1, -1, -1, -1, -1, -1);
            while i + 16 <= len {
                let v = _mm256_and_si256(
                    _mm256_loadu_si256(values.as_ptr().add(i).cast()),
                    mask0f,
                );
                let packed = _mm256_permute4x64_epi64::<0xD8>(_mm256_packus_epi16(v, v));
                let bytes16 = _mm256_castsi256_si128(packed);
                let res = _mm_or_si128(
                    _mm_slli_epi16(_mm_shuffle_epi8(bytes16, even_shuf), 4),
                    _mm_shuffle_epi8(bytes16, odd_shuf),
                );
                _mm_storel_epi64(dst.as_mut_ptr().add(b).cast(), res);
                i += 16;
                b += 8;
            }
        }
        if i < len {
            swar::pack_4_swar(&values[i..], &mut dst[b..]);
        }
    }

    #[inline]
    pub fn unpack_4_u8(src: &[u8], out: &mut [u8]) {
        let len = out.len();
        let mut i = 0usize;
        let mut b = 0usize;
        // SAFETY: AVX2 is statically enabled; `i + 32 <= len` proves 16 input bytes and 32 `u8`
        // outputs are strictly in bounds.
        unsafe {
            let mask0f = _mm_set1_epi8(0x0F);
            while i + 32 <= len {
                let raw = _mm_loadu_si128(src.as_ptr().add(b).cast());
                let hi = _mm_and_si128(_mm_srli_epi16(raw, 4), mask0f);
                let lo = _mm_and_si128(raw, mask0f);
                let lo16 = _mm_unpacklo_epi8(hi, lo);
                let hi16 = _mm_unpackhi_epi8(hi, lo);
                let bytes32 = _mm256_inserti128_si256::<1>(_mm256_castsi128_si256(lo16), hi16);
                _mm256_storeu_si256(out.as_mut_ptr().add(i).cast(), bytes32);
                i += 32;
                b += 16;
            }
        }
        if i < len {
            swar::unpack_4_u8_swar(&src[b..], &mut out[i..]);
        }
    }

    #[inline]
    pub fn pack_4_u8(values: &[u8], dst: &mut [u8]) {
        let len = values.len();
        let mut i = 0usize;
        let mut b = 0usize;
        // SAFETY: AVX2 is statically enabled; `i + 32 <= len` proves 32 `u8` inputs and 16 output
        // bytes are strictly in bounds.
        unsafe {
            let mask0f = _mm256_set1_epi8(0x0F);
            let even_shuf = _mm256_setr_epi8(
                0, 2, 4, 6, 8, 10, 12, 14, -1, -1, -1, -1, -1, -1, -1, -1, 0, 2, 4, 6, 8, 10, 12,
                14, -1, -1, -1, -1, -1, -1, -1, -1,
            );
            let odd_shuf = _mm256_setr_epi8(
                1, 3, 5, 7, 9, 11, 13, 15, -1, -1, -1, -1, -1, -1, -1, -1, 1, 3, 5, 7, 9, 11, 13,
                15, -1, -1, -1, -1, -1, -1, -1, -1,
            );
            while i + 32 <= len {
                let v = _mm256_and_si256(_mm256_loadu_si256(values.as_ptr().add(i).cast()), mask0f);
                let res = _mm256_or_si256(
                    _mm256_slli_epi16(_mm256_shuffle_epi8(v, even_shuf), 4),
                    _mm256_shuffle_epi8(v, odd_shuf),
                );
                let p0 = _mm256_castsi256_si128(res);
                let p1 = _mm256_extracti128_si256::<1>(res);
                _mm_storeu_si128(dst.as_mut_ptr().add(b).cast(), _mm_unpacklo_epi64(p0, p1));
                i += 32;
                b += 16;
            }
        }
        if i < len {
            swar::pack_4_u8_swar(&values[i..], &mut dst[b..]);
        }
    }

    #[inline]
    pub fn unpack_10(src: &[u8], out: &mut [MaybeUninit<u16>]) {
        let len = out.len();
        let out_ptr = out.as_mut_ptr().cast::<u16>();
        let mut i = 0usize;
        let mut b = 0usize;
        // SAFETY: AVX2 is statically enabled; `i + 16 <= len` guarantees 20 input bytes (`b..b+20`)
        // and 16 `u16` outputs. Both 16-byte loads at `b` (`b..b+16`) and `b+4` (`b+4..b+20`) stay
        // strictly within `[b..b+20]` with zero overhang.
        unsafe {
            let shuf = _mm256_setr_epi8(
                1, 0, 2, 1, 3, 2, 4, 3, 6, 5, 7, 6, 8, 7, 9, 8, 7, 6, 8, 7, 9, 8, 10, 9, 12, 11,
                13, 12, 14, 13, 15, 14,
            );
            let mul_rsh = _mm256_setr_epi16(
                1024, 4096, 16384, 0, 1024, 4096, 16384, 0, 1024, 4096, 16384, 0, 1024, 4096,
                16384, 0,
            );
            let mask03ff = _mm256_set1_epi16(0x03FF);
            while i + 16 <= len {
                let c0 = _mm_loadu_si128(src.as_ptr().add(b).cast());
                let c1 = _mm_loadu_si128(src.as_ptr().add(b + 4).cast());
                let v = _mm256_inserti128_si256::<1>(_mm256_castsi128_si256(c0), c1);
                let s = _mm256_shuffle_epi8(v, shuf);
                let shifted = _mm256_mulhi_epu16(s, mul_rsh);
                let blended = _mm256_blend_epi16::<0x88>(shifted, s);
                _mm256_storeu_si256(out_ptr.add(i).cast(), _mm256_and_si256(blended, mask03ff));
                i += 16;
                b += 20;
            }
        }
        if i < len {
            swar::unpack_10_swar(&src[b..], &mut out[i..]);
        }
    }

    #[inline]
    pub fn pack_10(values: &[u16], dst: &mut [u8]) {
        let len = values.len();
        let mut i = 0usize;
        let mut b = 0usize;
        // SAFETY: AVX2 is statically enabled; `i + 16 <= len` proves 16 `u16` inputs and 20 output
        // bytes (`b..b+20`) are strictly in bounds. Writes exact 16B + 4B = 20B with zero overhang.
        unsafe {
            let mask03ff = _mm256_set1_epi16(0x03FF);
            let mul_lsh = _mm256_setr_epi16(
                64, 16, 4, 1, 64, 16, 4, 1, 64, 16, 4, 1, 64, 16, 4, 1,
            );
            let shuf_a = _mm256_setr_epi8(
                1, 0, 2, 4, 6, 9, 8, 10, 12, 14, -1, -1, -1, -1, -1, -1, 1, 0, 2, 4, 6, 9, 8, 10,
                12, 14, -1, -1, -1, -1, -1, -1,
            );
            let shuf_b = _mm256_setr_epi8(
                -1, 3, 5, 7, -1, -1, 11, 13, 15, -1, -1, -1, -1, -1, -1, -1, -1, 3, 5, 7, -1, -1,
                11, 13, 15, -1, -1, -1, -1, -1, -1, -1,
            );
            while i + 16 <= len {
                let v = _mm256_and_si256(
                    _mm256_loadu_si256(values.as_ptr().add(i).cast()),
                    mask03ff,
                );
                let u = _mm256_mullo_epi16(v, mul_lsh);
                let packed = _mm256_or_si256(
                    _mm256_shuffle_epi8(u, shuf_a),
                    _mm256_shuffle_epi8(u, shuf_b),
                );
                let p0 = _mm256_castsi256_si128(packed);
                let p1 = _mm256_extracti128_si256::<1>(packed);
                let lo16 = _mm_or_si128(p0, _mm_slli_si128::<10>(p1));
                let tail4 = _mm_cvtsi128_si32(_mm_srli_si128::<6>(p1)) as u32;
                _mm_storeu_si128(dst.as_mut_ptr().add(b).cast(), lo16);
                core::ptr::write_unaligned(dst.as_mut_ptr().add(b + 16).cast::<u32>(), tail4);
                i += 16;
                b += 20;
            }
        }
        if i < len {
            swar::pack_10_swar(&values[i..], &mut dst[b..]);
        }
    }

    #[inline]
    pub fn unpack_12(src: &[u8], out: &mut [MaybeUninit<u16>]) {
        let len = out.len();
        let out_ptr = out.as_mut_ptr().cast::<u16>();
        let mut i = 0usize;
        let mut b = 0usize;
        // SAFETY: AVX2 is statically enabled; `i + 16 <= len` guarantees 24 input bytes (`b..b+24`)
        // and 16 `u16` outputs. Both 16-byte loads at `b` (`b..b+16`) and `b+8` (`b+8..b+24`) stay
        // strictly within `[b..b+24]` with zero overhang.
        unsafe {
            let shuf = _mm256_setr_epi8(
                1, 0, 2, 1, 4, 3, 5, 4, 7, 6, 8, 7, 10, 9, 11, 10, 5, 4, 6, 5, 8, 7, 9, 8, 11, 10,
                12, 11, 14, 13, 15, 14,
            );
            let mask0fff = _mm256_set1_epi16(0x0FFF);
            while i + 16 <= len {
                let c0 = _mm_loadu_si128(src.as_ptr().add(b).cast());
                let c1 = _mm_loadu_si128(src.as_ptr().add(b + 8).cast());
                let v = _mm256_inserti128_si256::<1>(_mm256_castsi128_si256(c0), c1);
                let s = _mm256_shuffle_epi8(v, shuf);
                let even = _mm256_srli_epi16(s, 4);
                let odd = _mm256_and_si256(s, mask0fff);
                let res = _mm256_blend_epi16::<0xAA>(even, odd);
                _mm256_storeu_si256(out_ptr.add(i).cast(), res);
                i += 16;
                b += 24;
            }
        }
        if i < len {
            swar::unpack_12_swar(&src[b..], &mut out[i..]);
        }
    }

    #[inline]
    pub fn pack_12(values: &[u16], dst: &mut [u8]) {
        let len = values.len();
        let mut i = 0usize;
        let mut b = 0usize;
        // SAFETY: AVX2 is statically enabled; `i + 16 <= len` proves 16 `u16` inputs and 24 output
        // bytes (`b..b+24`) are strictly in bounds. Writes exact 16B + 8B = 24B with zero overhang.
        unsafe {
            let mask0fff = _mm256_set1_epi16(0x0FFF);
            let shuf_a = _mm256_setr_epi8(
                1, 0, -1, 5, 4, -1, 9, 8, -1, 13, 12, -1, -1, -1, -1, -1, 1, 0, -1, 5, 4, -1, 9,
                8, -1, 13, 12, -1, -1, -1, -1, -1,
            );
            let shuf_b = _mm256_setr_epi8(
                -1, 3, 2, -1, 7, 6, -1, 11, 10, -1, 15, 14, -1, -1, -1, -1, -1, 3, 2, -1, 7, 6,
                -1, 11, 10, -1, 15, 14, -1, -1, -1, -1,
            );
            while i + 16 <= len {
                let v = _mm256_and_si256(
                    _mm256_loadu_si256(values.as_ptr().add(i).cast()),
                    mask0fff,
                );
                let v_sh4 = _mm256_slli_epi16(v, 4);
                let packed = _mm256_or_si256(
                    _mm256_shuffle_epi8(v_sh4, shuf_a),
                    _mm256_shuffle_epi8(v, shuf_b),
                );
                let p0 = _mm256_castsi256_si128(packed);
                let p1 = _mm256_extracti128_si256::<1>(packed);
                let lo16 = _mm_or_si128(p0, _mm_slli_si128::<12>(p1));
                let hi8 = _mm_srli_si128::<4>(p1);
                _mm_storeu_si128(dst.as_mut_ptr().add(b).cast(), lo16);
                _mm_storel_epi64(dst.as_mut_ptr().add(b + 16).cast(), hi8);
                i += 16;
                b += 24;
            }
        }
        if i < len {
            swar::pack_12_swar(&values[i..], &mut dst[b..]);
        }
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
    use core::arch::x86_64::{
        _mm_and_si128, _mm_blend_epi16, _mm_cvtepu8_epi16, _mm_cvtsi32_si128, _mm_extract_epi16,
        _mm_extract_epi32, _mm_insert_epi16, _mm_insert_epi32, _mm_loadl_epi64, _mm_loadu_si128,
        _mm_mulhi_epu16, _mm_mullo_epi16, _mm_or_si128, _mm_packus_epi16, _mm_set1_epi8,
        _mm_set1_epi16, _mm_setr_epi8, _mm_setr_epi16, _mm_shuffle_epi8, _mm_sll_epi16,
        _mm_slli_epi16, _mm_srl_epi16, _mm_srli_epi16, _mm_storel_epi64, _mm_storeu_si128,
        _mm_unpackhi_epi8, _mm_unpacklo_epi8,
    };
    use core::mem::MaybeUninit;

    use super::swar;

    #[inline]
    pub fn shift_left_bytes(src: &[u8], dst: &mut [u8], sh: u32) {
        let len = dst.len();
        debug_assert!(src.len() > len);
        debug_assert!((1..=7).contains(&sh));
        if len >= 16 {
            let mut i = 0usize;
            // SAFETY: SSE4.2 is statically enabled; `src.len() >= len + 1` and `src`/`dst` are
            // disjoint, so full and overlapping-tail 16-byte loads/stores are strictly in bounds.
            unsafe {
                let sh_v = _mm_cvtsi32_si128(sh as i32);
                let rsh_v = _mm_cvtsi32_si128((8 - sh) as i32);
                let hi_mask = _mm_set1_epi8((0xFFu8 << sh) as i8);
                let lo_mask = _mm_set1_epi8(((1u8 << sh) - 1) as i8);
                while i + 16 <= len {
                    let v0 = _mm_loadu_si128(src.as_ptr().add(i).cast());
                    let v1 = _mm_loadu_si128(src.as_ptr().add(i + 1).cast());
                    let hi = _mm_and_si128(_mm_sll_epi16(v0, sh_v), hi_mask);
                    let lo = _mm_and_si128(_mm_srl_epi16(v1, rsh_v), lo_mask);
                    _mm_storeu_si128(dst.as_mut_ptr().add(i).cast(), _mm_or_si128(hi, lo));
                    i += 16;
                }
                if i < len {
                    let off = len - 16;
                    let v0 = _mm_loadu_si128(src.as_ptr().add(off).cast());
                    let v1 = _mm_loadu_si128(src.as_ptr().add(off + 1).cast());
                    let hi = _mm_and_si128(_mm_sll_epi16(v0, sh_v), hi_mask);
                    let lo = _mm_and_si128(_mm_srl_epi16(v1, rsh_v), lo_mask);
                    _mm_storeu_si128(dst.as_mut_ptr().add(off).cast(), _mm_or_si128(hi, lo));
                }
            }
        } else {
            swar::shift_left_bytes_swar(src, dst, sh);
        }
    }

    #[inline]
    pub fn unpack_16(src: &[u8], out: &mut [MaybeUninit<u16>]) {
        let len = out.len();
        let out_ptr = out.as_mut_ptr().cast::<u16>();
        let mut i = 0usize;
        // SAFETY: SSE4.2 is statically enabled; `i + 8 <= len` proves 16 input bytes and 8 `u16`s.
        unsafe {
            let swap = _mm_setr_epi8(1, 0, 3, 2, 5, 4, 7, 6, 9, 8, 11, 10, 13, 12, 15, 14);
            while i + 8 <= len {
                let v = _mm_loadu_si128(src.as_ptr().add(i * 2).cast());
                _mm_storeu_si128(out_ptr.add(i).cast(), _mm_shuffle_epi8(v, swap));
                i += 8;
            }
        }
        if i < len {
            swar::unpack_16_swar(&src[i * 2..], &mut out[i..]);
        }
    }

    #[inline]
    pub fn pack_16(values: &[u16], dst: &mut [u8]) {
        let len = values.len();
        let mut i = 0usize;
        // SAFETY: SSE4.2 is statically enabled; `i + 8 <= len` proves 8 `u16`s and 16 output bytes.
        unsafe {
            let swap = _mm_setr_epi8(1, 0, 3, 2, 5, 4, 7, 6, 9, 8, 11, 10, 13, 12, 15, 14);
            while i + 8 <= len {
                let v = _mm_loadu_si128(values.as_ptr().add(i).cast());
                _mm_storeu_si128(dst.as_mut_ptr().add(i * 2).cast(), _mm_shuffle_epi8(v, swap));
                i += 8;
            }
        }
        if i < len {
            swar::pack_16_swar(&values[i..], &mut dst[i * 2..]);
        }
    }

    #[inline]
    pub fn unpack_8(src: &[u8], out: &mut [MaybeUninit<u16>]) {
        let len = out.len();
        let out_ptr = out.as_mut_ptr().cast::<u16>();
        let mut i = 0usize;
        // SAFETY: SSE4.2 is statically enabled; `i + 8 <= len` proves 8 input bytes and 8 `u16`s.
        unsafe {
            while i + 8 <= len {
                let v = _mm_loadl_epi64(src.as_ptr().add(i).cast());
                _mm_storeu_si128(out_ptr.add(i).cast(), _mm_cvtepu8_epi16(v));
                i += 8;
            }
        }
        if i < len {
            swar::unpack_8_swar(&src[i..], &mut out[i..]);
        }
    }

    #[inline]
    pub fn pack_8(values: &[u16], dst: &mut [u8]) {
        let len = values.len();
        let mut i = 0usize;
        // SAFETY: SSE4.2 is statically enabled; `i + 8 <= len` proves 8 `u16`s and 8 output bytes.
        unsafe {
            let mask_ff = _mm_set1_epi16(0x00FF);
            while i + 8 <= len {
                let v = _mm_and_si128(_mm_loadu_si128(values.as_ptr().add(i).cast()), mask_ff);
                _mm_storel_epi64(dst.as_mut_ptr().add(i).cast(), _mm_packus_epi16(v, v));
                i += 8;
            }
        }
        if i < len {
            swar::pack_8_swar(&values[i..], &mut dst[i..]);
        }
    }

    #[inline]
    pub fn unpack_4(src: &[u8], out: &mut [MaybeUninit<u16>]) {
        let len = out.len();
        let out_ptr = out.as_mut_ptr().cast::<u16>();
        let mut i = 0usize;
        let mut b = 0usize;
        // SAFETY: SSE4.2 is statically enabled; `i + 16 <= len` proves 8 input bytes and 16 `u16`s.
        unsafe {
            let mask0f = _mm_set1_epi8(0x0F);
            while i + 16 <= len {
                let raw = _mm_loadl_epi64(src.as_ptr().add(b).cast());
                let hi = _mm_and_si128(_mm_srli_epi16(raw, 4), mask0f);
                let lo = _mm_and_si128(raw, mask0f);
                let interleaved = _mm_unpacklo_epi8(hi, lo);
                let hi_half = _mm_unpackhi_epi8(interleaved, _mm_set1_epi8(0));
                _mm_storeu_si128(out_ptr.add(i).cast(), _mm_cvtepu8_epi16(interleaved));
                _mm_storeu_si128(out_ptr.add(i + 8).cast(), hi_half);
                i += 16;
                b += 8;
            }
        }
        if i < len {
            swar::unpack_4_swar(&src[b..], &mut out[i..]);
        }
    }

    #[inline]
    pub fn pack_4(values: &[u16], dst: &mut [u8]) {
        let len = values.len();
        let mut i = 0usize;
        let mut b = 0usize;
        // SAFETY: SSE4.2 is statically enabled; `i + 16 <= len` proves 16 `u16`s and 8 output bytes.
        unsafe {
            let mask0f = _mm_set1_epi16(0x000F);
            let even_shuf = _mm_setr_epi8(0, 2, 4, 6, 8, 10, 12, 14, -1, -1, -1, -1, -1, -1, -1, -1);
            let odd_shuf = _mm_setr_epi8(1, 3, 5, 7, 9, 11, 13, 15, -1, -1, -1, -1, -1, -1, -1, -1);
            while i + 16 <= len {
                let v0 = _mm_and_si128(_mm_loadu_si128(values.as_ptr().add(i).cast()), mask0f);
                let v1 = _mm_and_si128(_mm_loadu_si128(values.as_ptr().add(i + 8).cast()), mask0f);
                let bytes16 = _mm_packus_epi16(v0, v1);
                let res = _mm_or_si128(
                    _mm_slli_epi16(_mm_shuffle_epi8(bytes16, even_shuf), 4),
                    _mm_shuffle_epi8(bytes16, odd_shuf),
                );
                _mm_storel_epi64(dst.as_mut_ptr().add(b).cast(), res);
                i += 16;
                b += 8;
            }
        }
        if i < len {
            swar::pack_4_swar(&values[i..], &mut dst[b..]);
        }
    }

    #[inline]
    pub fn unpack_4_u8(src: &[u8], out: &mut [u8]) {
        let len = out.len();
        let mut i = 0usize;
        let mut b = 0usize;
        // SAFETY: SSE4.2 is statically enabled; `i + 16 <= len` proves 8 input bytes and 16 `u8`s.
        unsafe {
            let mask0f = _mm_set1_epi8(0x0F);
            while i + 16 <= len {
                let raw = _mm_loadl_epi64(src.as_ptr().add(b).cast());
                let hi = _mm_and_si128(_mm_srli_epi16(raw, 4), mask0f);
                let lo = _mm_and_si128(raw, mask0f);
                _mm_storeu_si128(out.as_mut_ptr().add(i).cast(), _mm_unpacklo_epi8(hi, lo));
                i += 16;
                b += 8;
            }
        }
        if i < len {
            swar::unpack_4_u8_swar(&src[b..], &mut out[i..]);
        }
    }

    #[inline]
    pub fn pack_4_u8(values: &[u8], dst: &mut [u8]) {
        let len = values.len();
        let mut i = 0usize;
        let mut b = 0usize;
        // SAFETY: SSE4.2 is statically enabled; `i + 16 <= len` proves 16 `u8`s and 8 output bytes.
        unsafe {
            let mask0f = _mm_set1_epi8(0x0F);
            let even_shuf = _mm_setr_epi8(0, 2, 4, 6, 8, 10, 12, 14, -1, -1, -1, -1, -1, -1, -1, -1);
            let odd_shuf = _mm_setr_epi8(1, 3, 5, 7, 9, 11, 13, 15, -1, -1, -1, -1, -1, -1, -1, -1);
            while i + 16 <= len {
                let v = _mm_and_si128(_mm_loadu_si128(values.as_ptr().add(i).cast()), mask0f);
                let res = _mm_or_si128(
                    _mm_slli_epi16(_mm_shuffle_epi8(v, even_shuf), 4),
                    _mm_shuffle_epi8(v, odd_shuf),
                );
                _mm_storel_epi64(dst.as_mut_ptr().add(b).cast(), res);
                i += 16;
                b += 8;
            }
        }
        if i < len {
            swar::pack_4_u8_swar(&values[i..], &mut dst[b..]);
        }
    }

    #[inline]
    pub fn unpack_10(src: &[u8], out: &mut [MaybeUninit<u16>]) {
        let len = out.len();
        let out_ptr = out.as_mut_ptr().cast::<u16>();
        let src_len = src.len();
        let mut i = 0usize;
        let mut b = 0usize;
        // SAFETY: SSE4.2 is statically enabled; `i + 8 <= len` proves 10 input bytes (`b..b+10`)
        // and 8 `u16` outputs. Uses 16-byte load when `b + 16 <= src_len`, else exact 8B+2B load.
        unsafe {
            let shuf = _mm_setr_epi8(1, 0, 2, 1, 3, 2, 4, 3, 6, 5, 7, 6, 8, 7, 9, 8);
            let mul_rsh = _mm_setr_epi16(1024, 4096, 16384, 0, 1024, 4096, 16384, 0);
            let mask03ff = _mm_set1_epi16(0x03FF);
            while i + 8 <= len {
                let v = if b + 16 <= src_len {
                    _mm_loadu_si128(src.as_ptr().add(b).cast())
                } else {
                    let lo = _mm_loadl_epi64(src.as_ptr().add(b).cast());
                    let tail2 = u16::from_ne_bytes([src[b + 8], src[b + 9]]) as i32;
                    _mm_insert_epi16::<4>(lo, tail2)
                };
                let s = _mm_shuffle_epi8(v, shuf);
                let shifted = _mm_mulhi_epu16(s, mul_rsh);
                let blended = _mm_blend_epi16::<0x88>(shifted, s);
                _mm_storeu_si128(out_ptr.add(i).cast(), _mm_and_si128(blended, mask03ff));
                i += 8;
                b += 10;
            }
        }
        if i < len {
            swar::unpack_10_swar(&src[b..], &mut out[i..]);
        }
    }

    #[inline]
    pub fn pack_10(values: &[u16], dst: &mut [u8]) {
        let len = values.len();
        let mut i = 0usize;
        let mut b = 0usize;
        // SAFETY: SSE4.2 is statically enabled; `i + 8 <= len` proves 8 `u16`s and 10 output bytes
        // (`b..b+10`) are in bounds. Writes exact 8B + 2B with zero overhang.
        unsafe {
            let mask03ff = _mm_set1_epi16(0x03FF);
            let mul_lsh = _mm_setr_epi16(64, 16, 4, 1, 64, 16, 4, 1);
            let shuf_a = _mm_setr_epi8(1, 0, 2, 4, 6, 9, 8, 10, 12, 14, -1, -1, -1, -1, -1, -1);
            let shuf_b = _mm_setr_epi8(-1, 3, 5, 7, -1, -1, 11, 13, 15, -1, -1, -1, -1, -1, -1, -1);
            while i + 8 <= len {
                let v = _mm_and_si128(_mm_loadu_si128(values.as_ptr().add(i).cast()), mask03ff);
                let u = _mm_mullo_epi16(v, mul_lsh);
                let packed = _mm_or_si128(_mm_shuffle_epi8(u, shuf_a), _mm_shuffle_epi8(u, shuf_b));
                _mm_storel_epi64(dst.as_mut_ptr().add(b).cast(), packed);
                let tail2 = _mm_extract_epi16::<4>(packed) as u16;
                core::ptr::write_unaligned(dst.as_mut_ptr().add(b + 8).cast::<u16>(), tail2);
                i += 8;
                b += 10;
            }
        }
        if i < len {
            swar::pack_10_swar(&values[i..], &mut dst[b..]);
        }
    }

    #[inline]
    pub fn unpack_12(src: &[u8], out: &mut [MaybeUninit<u16>]) {
        let len = out.len();
        let out_ptr = out.as_mut_ptr().cast::<u16>();
        let src_len = src.len();
        let mut i = 0usize;
        let mut b = 0usize;
        // SAFETY: SSE4.2 is statically enabled; `i + 8 <= len` proves 12 input bytes (`b..b+12`)
        // and 8 `u16` outputs. Uses 16-byte load when `b + 16 <= src_len`, else exact 8B+4B load.
        unsafe {
            let shuf = _mm_setr_epi8(1, 0, 2, 1, 4, 3, 5, 4, 7, 6, 8, 7, 10, 9, 11, 10);
            let mask0fff = _mm_set1_epi16(0x0FFF);
            while i + 8 <= len {
                let v = if b + 16 <= src_len {
                    _mm_loadu_si128(src.as_ptr().add(b).cast())
                } else {
                    let lo = _mm_loadl_epi64(src.as_ptr().add(b).cast());
                    let tail4 =
                        u32::from_ne_bytes([src[b + 8], src[b + 9], src[b + 10], src[b + 11]])
                            as i32;
                    _mm_insert_epi32::<2>(lo, tail4)
                };
                let s = _mm_shuffle_epi8(v, shuf);
                let even = _mm_srli_epi16(s, 4);
                let odd = _mm_and_si128(s, mask0fff);
                let res = _mm_blend_epi16::<0xAA>(even, odd);
                _mm_storeu_si128(out_ptr.add(i).cast(), res);
                i += 8;
                b += 12;
            }
        }
        if i < len {
            swar::unpack_12_swar(&src[b..], &mut out[i..]);
        }
    }

    #[inline]
    pub fn pack_12(values: &[u16], dst: &mut [u8]) {
        let len = values.len();
        let mut i = 0usize;
        let mut b = 0usize;
        // SAFETY: SSE4.2 is statically enabled; `i + 8 <= len` proves 8 `u16`s and 12 output bytes
        // (`b..b+12`) are strictly in bounds. Writes exact 8B + 4B with zero overhang.
        unsafe {
            let mask0fff = _mm_set1_epi16(0x0FFF);
            let shuf_a = _mm_setr_epi8(1, 0, -1, 5, 4, -1, 9, 8, -1, 13, 12, -1, -1, -1, -1, -1);
            let shuf_b = _mm_setr_epi8(-1, 3, 2, -1, 7, 6, -1, 11, 10, -1, 15, 14, -1, -1, -1, -1);
            while i + 8 <= len {
                let v = _mm_and_si128(_mm_loadu_si128(values.as_ptr().add(i).cast()), mask0fff);
                let v_sh4 = _mm_slli_epi16(v, 4);
                let packed = _mm_or_si128(
                    _mm_shuffle_epi8(v_sh4, shuf_a),
                    _mm_shuffle_epi8(v, shuf_b),
                );
                _mm_storel_epi64(dst.as_mut_ptr().add(b).cast(), packed);
                let tail4 = _mm_extract_epi32::<2>(packed) as u32;
                core::ptr::write_unaligned(dst.as_mut_ptr().add(b + 8).cast::<u32>(), tail4);
                i += 8;
                b += 12;
            }
        }
        if i < len {
            swar::pack_12_swar(&values[i..], &mut dst[b..]);
        }
    }
}

// ---------------------------------------------------------------------------
// Static ISA Dispatch Helpers
// ---------------------------------------------------------------------------

#[inline]
fn shift_left_bytes(src: &[u8], dst: &mut [u8], sh: u32) {
    #[cfg(all(target_arch = "aarch64", target_feature = "sve"))]
    {
        sve::shift_left_bytes(src, dst, sh);
    }
    #[cfg(all(
        target_arch = "aarch64",
        not(target_feature = "sve"),
        target_feature = "neon"
    ))]
    {
        neon::shift_left_bytes(src, dst, sh);
    }
    #[cfg(all(
        target_arch = "x86_64",
        target_feature = "avx512f",
        target_feature = "avx512bw",
        target_feature = "avx512vl"
    ))]
    {
        avx512::shift_left_bytes(src, dst, sh);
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
        avx2::shift_left_bytes(src, dst, sh);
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
        sse42::shift_left_bytes(src, dst, sh);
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
        swar::shift_left_bytes_swar(src, dst, sh);
    }
}

#[inline(always)]
fn unpack_aligned_u16_hot(src: &[u8], k: u32, out: &mut [MaybeUninit<u16>]) {
    #[cfg(all(target_arch = "aarch64", target_feature = "sve"))]
    match k {
        4 => sve::unpack_4(src, out),
        8 => sve::unpack_8(src, out),
        10 => sve::unpack_10(src, out),
        12 => sve::unpack_12(src, out),
        16 => sve::unpack_16(src, out),
        _ => unreachable!(),
    }
    #[cfg(all(
        target_arch = "aarch64",
        not(target_feature = "sve"),
        target_feature = "neon"
    ))]
    match k {
        4 => neon::unpack_4(src, out),
        8 => neon::unpack_8(src, out),
        10 => neon::unpack_10(src, out),
        12 => neon::unpack_12(src, out),
        16 => neon::unpack_16(src, out),
        _ => unreachable!(),
    }
    #[cfg(all(
        target_arch = "x86_64",
        target_feature = "avx512f",
        target_feature = "avx512bw",
        target_feature = "avx512vl"
    ))]
    match k {
        4 => avx512::unpack_4(src, out),
        8 => avx512::unpack_8(src, out),
        10 => avx512::unpack_10(src, out),
        12 => avx512::unpack_12(src, out),
        16 => avx512::unpack_16(src, out),
        _ => unreachable!(),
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
    match k {
        4 => avx2::unpack_4(src, out),
        8 => avx2::unpack_8(src, out),
        10 => avx2::unpack_10(src, out),
        12 => avx2::unpack_12(src, out),
        16 => avx2::unpack_16(src, out),
        _ => unreachable!(),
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
    match k {
        4 => sse42::unpack_4(src, out),
        8 => sse42::unpack_8(src, out),
        10 => sse42::unpack_10(src, out),
        12 => sse42::unpack_12(src, out),
        16 => sse42::unpack_16(src, out),
        _ => unreachable!(),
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
    match k {
        4 => swar::unpack_4_swar(src, out),
        8 => swar::unpack_8_swar(src, out),
        10 => swar::unpack_10_swar(src, out),
        12 => swar::unpack_12_swar(src, out),
        16 => swar::unpack_16_swar(src, out),
        _ => unreachable!(),
    }
}

#[inline(always)]
fn pack_aligned_u16_hot(values: &[u16], k: u32, dst: &mut [u8]) {
    #[cfg(all(target_arch = "aarch64", target_feature = "sve"))]
    match k {
        4 => sve::pack_4(values, dst),
        8 => sve::pack_8(values, dst),
        10 => sve::pack_10(values, dst),
        12 => sve::pack_12(values, dst),
        16 => sve::pack_16(values, dst),
        _ => unreachable!(),
    }
    #[cfg(all(
        target_arch = "aarch64",
        not(target_feature = "sve"),
        target_feature = "neon"
    ))]
    match k {
        4 => neon::pack_4(values, dst),
        8 => neon::pack_8(values, dst),
        10 => neon::pack_10(values, dst),
        12 => neon::pack_12(values, dst),
        16 => neon::pack_16(values, dst),
        _ => unreachable!(),
    }
    #[cfg(all(
        target_arch = "x86_64",
        target_feature = "avx512f",
        target_feature = "avx512bw",
        target_feature = "avx512vl"
    ))]
    match k {
        4 => avx512::pack_4(values, dst),
        8 => avx512::pack_8(values, dst),
        10 => avx512::pack_10(values, dst),
        12 => avx512::pack_12(values, dst),
        16 => avx512::pack_16(values, dst),
        _ => unreachable!(),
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
    match k {
        4 => avx2::pack_4(values, dst),
        8 => avx2::pack_8(values, dst),
        10 => avx2::pack_10(values, dst),
        12 => avx2::pack_12(values, dst),
        16 => avx2::pack_16(values, dst),
        _ => unreachable!(),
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
    match k {
        4 => sse42::pack_4(values, dst),
        8 => sse42::pack_8(values, dst),
        10 => sse42::pack_10(values, dst),
        12 => sse42::pack_12(values, dst),
        16 => sse42::pack_16(values, dst),
        _ => unreachable!(),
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
    match k {
        4 => swar::pack_4_swar(values, dst),
        8 => swar::pack_8_swar(values, dst),
        10 => swar::pack_10_swar(values, dst),
        12 => swar::pack_12_swar(values, dst),
        16 => swar::pack_16_swar(values, dst),
        _ => unreachable!(),
    }
}

#[inline(always)]
fn unpack_4_u8_aligned(src: &[u8], out: &mut [u8]) {
    #[cfg(all(target_arch = "aarch64", target_feature = "sve"))]
    sve::unpack_4_u8(src, out);
    #[cfg(all(
        target_arch = "aarch64",
        not(target_feature = "sve"),
        target_feature = "neon"
    ))]
    neon::unpack_4_u8(src, out);
    #[cfg(all(
        target_arch = "x86_64",
        target_feature = "avx512f",
        target_feature = "avx512bw",
        target_feature = "avx512vl"
    ))]
    avx512::unpack_4_u8(src, out);
    #[cfg(all(
        target_arch = "x86_64",
        not(all(
            target_feature = "avx512f",
            target_feature = "avx512bw",
            target_feature = "avx512vl"
        )),
        target_feature = "avx2"
    ))]
    avx2::unpack_4_u8(src, out);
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
    sse42::unpack_4_u8(src, out);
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
    swar::unpack_4_u8_swar(src, out);
}

#[inline(always)]
fn pack_4_u8_aligned(values: &[u8], dst: &mut [u8]) {
    #[cfg(all(target_arch = "aarch64", target_feature = "sve"))]
    sve::pack_4_u8(values, dst);
    #[cfg(all(
        target_arch = "aarch64",
        not(target_feature = "sve"),
        target_feature = "neon"
    ))]
    neon::pack_4_u8(values, dst);
    #[cfg(all(
        target_arch = "x86_64",
        target_feature = "avx512f",
        target_feature = "avx512bw",
        target_feature = "avx512vl"
    ))]
    avx512::pack_4_u8(values, dst);
    #[cfg(all(
        target_arch = "x86_64",
        not(all(
            target_feature = "avx512f",
            target_feature = "avx512bw",
            target_feature = "avx512vl"
        )),
        target_feature = "avx2"
    ))]
    avx2::pack_4_u8(values, dst);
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
    sse42::pack_4_u8(values, dst);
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
    swar::pack_4_u8_swar(values, dst);
}

/// Splices `tile_bits` MSB-first bits from byte-aligned `aligned_src` (`[0..tile_bits.div_ceil(8)]`)
/// into `dst` starting at unaligned `cur_bit` (`rem = cur_bit & 7 in 1..=7`), preserving leading
/// bits before `cur_bit` and trailing bits after `cur_bit + tile_bits`.
///
/// Precondition: if `(tile_bits & 7) != 0`, the low `8 - (tile_bits & 7)` bits of
/// `aligned_src[tile_bits >> 3]` MUST be zero.
#[inline]
fn splice_right_shifted(aligned_src: &[u8], tile_bits: usize, dst: &mut [u8], cur_bit: usize) {
    let d_byte = cur_bit >> 3;
    let rem = (cur_bit & 7) as u32;
    debug_assert!((1..=7).contains(&rem));
    let inv = 8 - rem;
    let lead_mask = !((1u8 << inv) - 1);
    let full_src_bytes = tile_bits >> 3;
    let rem_src_bits = (tile_bits & 7) as u32;

    if full_src_bytes > 0 {
        dst[d_byte] = (dst[d_byte] & lead_mask) | (aligned_src[0] >> rem);
        if full_src_bytes > 1 {
            shift_left_bytes(
                &aligned_src[..full_src_bytes],
                &mut dst[d_byte + 1..d_byte + full_src_bytes],
                inv,
            );
        }
        let carry = aligned_src[full_src_bytes - 1] << inv;
        let pos = d_byte + full_src_bytes;
        if rem_src_bits == 0 {
            let keep = (1u8 << inv) - 1;
            dst[pos] = carry | (dst[pos] & keep);
        } else {
            let last_src = aligned_src[full_src_bytes];
            let total_rem = rem + rem_src_bits;
            if total_rem < 8 {
                let keep = (1u8 << (8 - total_rem)) - 1;
                dst[pos] = (carry | (last_src >> rem)) | (dst[pos] & keep);
            } else if total_rem == 8 {
                dst[pos] = carry | (last_src >> rem);
            } else {
                dst[pos] = carry | (last_src >> rem);
                let spill = total_rem - 8;
                let keep = (1u8 << (8 - spill)) - 1;
                dst[pos + 1] = (last_src << inv) | (dst[pos + 1] & keep);
            }
        }
    } else if rem_src_bits > 0 {
        let carry = dst[d_byte] & lead_mask;
        let last_src = aligned_src[0];
        let total_rem = rem + rem_src_bits;
        if total_rem < 8 {
            let keep = (1u8 << (8 - total_rem)) - 1;
            dst[d_byte] = (carry | (last_src >> rem)) | (dst[d_byte] & keep);
        } else if total_rem == 8 {
            dst[d_byte] = carry | (last_src >> rem);
        } else {
            dst[d_byte] = carry | (last_src >> rem);
            let spill = total_rem - 8;
            let keep = (1u8 << (8 - spill)) - 1;
            dst[d_byte + 1] = (last_src << inv) | (dst[d_byte + 1] & keep);
        }
    }
}

/// Outlined unaligned SIMD pre-shift + aligned hot kernel for `u16` (`k in {4, 8, 10, 12, 16}`,
/// `rem != 0`). Outlined (`#[inline(never)]`) so the aligned `start_bit & 7 == 0` fast path in
/// `unpack_kbit_u16` has zero stack-frame overhead.
#[inline(never)]
fn unpack_unaligned_u16_hot(
    src: &[u8],
    start_bit: usize,
    k: u32,
    out: &mut [MaybeUninit<u16>],
) {
    let rem = (start_bit & 7) as u32;
    let inv = 8 - rem;
    let total_bits = out.len() * (k as usize);

    // Fast single-tile path for `<= 64` bytes (covers all `<= 32` element arrays with zero `memset`!).
    if total_bits <= 64 * 8 {
        let mut small = [0u8; 64];
        let full_bytes = total_bits >> 3;
        let rem_bits = (total_bits & 7) as u32;
        let tile_bytes = full_bytes + usize::from(rem_bits != 0);
        let s_byte = start_bit >> 3;
        if full_bytes > 0 {
            shift_left_bytes(
                &src[s_byte..s_byte + full_bytes + 1],
                &mut small[..full_bytes],
                rem,
            );
        }
        if rem_bits > 0 {
            let hi = src[s_byte + full_bytes] << rem;
            let lo = if rem + rem_bits > 8 {
                src[s_byte + full_bytes + 1] >> inv
            } else {
                0
            };
            small[full_bytes] = hi | lo;
        }
        unpack_aligned_u16_hot(&small[..tile_bytes], k, out);
        return;
    }

    const TILE_ELEMS: usize = 128; // 128 * k bits is ALWAYS a multiple of 8 and <= 256 bytes.
    let mut scratch = [0u8; TILE_ELEMS * 2];
    let mut idx = 0usize;
    let mut cur_bit = start_bit;

    while idx < out.len() {
        let take = (out.len() - idx).min(TILE_ELEMS);
        let tile_bits = take * (k as usize);
        let full_bytes = tile_bits >> 3;
        let rem_bits = (tile_bits & 7) as u32;
        let tile_bytes = full_bytes + usize::from(rem_bits != 0);
        let s_byte = cur_bit >> 3;

        if full_bytes > 0 {
            shift_left_bytes(
                &src[s_byte..s_byte + full_bytes + 1],
                &mut scratch[..full_bytes],
                rem,
            );
        }
        if rem_bits > 0 {
            let hi = src[s_byte + full_bytes] << rem;
            let lo = if rem + rem_bits > 8 {
                src[s_byte + full_bytes + 1] >> inv
            } else {
                0
            };
            scratch[full_bytes] = hi | lo;
        }

        unpack_aligned_u16_hot(&scratch[..tile_bytes], k, &mut out[idx..idx + take]);
        idx += take;
        cur_bit += tile_bits;
    }
}

/// Outlined unaligned aligned-pack + SIMD post-splice for `u16` (`k in {4, 8, 10, 12, 16}`,
/// `rem != 0`). Outlined (`#[inline(never)]`) so the aligned `start_bit & 7 == 0` fast path in
/// `pack_kbit_u16` has zero stack-frame overhead.
#[inline(never)]
fn pack_unaligned_u16_hot(values: &[u16], k: u32, dst: &mut [u8], start_bit: usize) {
    let total_bits = values.len() * (k as usize);

    // Fast single-tile path for `<= 64` bytes (covers all `<= 32` element arrays with zero `memset`!).
    if total_bits <= 64 * 8 {
        let mut small = [0u8; 64];
        let tile_bytes = total_bits.div_ceil(8);
        pack_aligned_u16_hot(values, k, &mut small[..tile_bytes]);
        splice_right_shifted(&small[..tile_bytes], total_bits, dst, start_bit);
        return;
    }

    const TILE_ELEMS: usize = 128; // 128 * k bits is ALWAYS a multiple of 8 and <= 256 bytes.
    let mut scratch = [0u8; TILE_ELEMS * 2];
    let mut idx = 0usize;
    let mut cur_bit = start_bit;

    while idx < values.len() {
        let take = (values.len() - idx).min(TILE_ELEMS);
        let tile_bits = take * (k as usize);
        let tile_bytes = tile_bits.div_ceil(8);
        scratch[tile_bytes - 1] = 0;
        pack_aligned_u16_hot(&values[idx..idx + take], k, &mut scratch[..tile_bytes]);
        splice_right_shifted(&scratch[..tile_bytes], tile_bits, dst, cur_bit);
        idx += take;
        cur_bit += tile_bits;
    }
}

/// Outlined unaligned SIMD pre-shift + aligned `k=4` kernel for `u8` (`rem != 0`).
#[inline(never)]
fn unpack_4_u8_unaligned(src: &[u8], start_bit: usize, out: &mut [u8]) {
    let rem = (start_bit & 7) as u32;
    let inv = 8 - rem;
    let total_bits = out.len() * 4;

    if total_bits <= 64 * 8 {
        let mut small = [0u8; 64];
        let full_bytes = total_bits >> 3;
        let rem_bits = (total_bits & 7) as u32;
        let tile_bytes = full_bytes + usize::from(rem_bits != 0);
        let s_byte = start_bit >> 3;
        if full_bytes > 0 {
            shift_left_bytes(
                &src[s_byte..s_byte + full_bytes + 1],
                &mut small[..full_bytes],
                rem,
            );
        }
        if rem_bits > 0 {
            let hi = src[s_byte + full_bytes] << rem;
            let lo = if rem + rem_bits > 8 {
                src[s_byte + full_bytes + 1] >> inv
            } else {
                0
            };
            small[full_bytes] = hi | lo;
        }
        unpack_4_u8_aligned(&small[..tile_bytes], out);
        return;
    }

    const TILE_ELEMS: usize = 256; // 256 * 4 bits = 128 exact bytes.
    let mut scratch = [0u8; TILE_ELEMS / 2];
    let mut idx = 0usize;
    let mut cur_bit = start_bit;

    while idx < out.len() {
        let take = (out.len() - idx).min(TILE_ELEMS);
        let tile_bits = take * 4;
        let full_bytes = tile_bits >> 3;
        let rem_bits = (tile_bits & 7) as u32;
        let tile_bytes = full_bytes + usize::from(rem_bits != 0);
        let s_byte = cur_bit >> 3;

        if full_bytes > 0 {
            shift_left_bytes(
                &src[s_byte..s_byte + full_bytes + 1],
                &mut scratch[..full_bytes],
                rem,
            );
        }
        if rem_bits > 0 {
            let hi = src[s_byte + full_bytes] << rem;
            let lo = if rem + rem_bits > 8 {
                src[s_byte + full_bytes + 1] >> inv
            } else {
                0
            };
            scratch[full_bytes] = hi | lo;
        }

        unpack_4_u8_aligned(&scratch[..tile_bytes], &mut out[idx..idx + take]);
        idx += take;
        cur_bit += tile_bits;
    }
}

/// Outlined unaligned aligned-pack + SIMD post-splice for `k=4` `u8` (`rem != 0`).
#[inline(never)]
fn pack_4_u8_unaligned(values: &[u8], dst: &mut [u8], start_bit: usize) {
    let total_bits = values.len() * 4;
    if total_bits <= 64 * 8 {
        let mut small = [0u8; 64];
        let tile_bytes = total_bits.div_ceil(8);
        pack_4_u8_aligned(values, &mut small[..tile_bytes]);
        splice_right_shifted(&small[..tile_bytes], total_bits, dst, start_bit);
        return;
    }

    const TILE_ELEMS: usize = 256; // 256 * 4 bits = 128 exact bytes.
    let mut scratch = [0u8; TILE_ELEMS / 2];
    let mut idx = 0usize;
    let mut cur_bit = start_bit;

    while idx < values.len() {
        let take = (values.len() - idx).min(TILE_ELEMS);
        let tile_bits = take * 4;
        let tile_bytes = tile_bits.div_ceil(8);
        scratch[tile_bytes - 1] = 0;
        pack_4_u8_aligned(&values[idx..idx + take], &mut scratch[..tile_bytes]);
        splice_right_shifted(&scratch[..tile_bytes], tile_bits, dst, cur_bit);
        idx += take;
        cur_bit += tile_bits;
    }
}

// ---------------------------------------------------------------------------
// Public API (`u16` & `u8`)
// ---------------------------------------------------------------------------

#[inline(always)]
fn unpack_kbit_u16_impl(
    src: &[u8],
    start_bit: usize,
    k: u32,
    out: &mut [MaybeUninit<u16>],
) -> Result<(), CodecError> {
    if k == 0 || k > 16 {
        return Err(CodecError::InvalidConstraint);
    }
    let total_bits = out
        .len()
        .checked_mul(k as usize)
        .ok_or(CodecError::UnexpectedEof)?;
    let end_bit = start_bit
        .checked_add(total_bits)
        .ok_or(CodecError::UnexpectedEof)?;
    if end_bit > src.len().saturating_mul(8) {
        return Err(CodecError::UnexpectedEof);
    }
    if out.is_empty() {
        return Ok(());
    }

    if matches!(k, 4 | 8 | 10 | 12 | 16) {
        if (start_bit & 7) == 0 {
            unpack_aligned_u16_hot(&src[start_bit >> 3..], k, out);
        } else {
            unpack_unaligned_u16_hot(src, start_bit, k, out);
        }
    } else {
        swar::unpack_general_swar(src, start_bit, k, out);
    }
    Ok(())
}

/// Unpacks `out.len()` MSB-first `k`-bit (`1..=16`) unsigned integers starting at `start_bit`.
///
/// Uses specialized vectorized fast paths for `k = 4, 8, 10, 12, 16` across `SVE`, `NEON`,
/// `AVX-512`, `AVX2`, `SSE4.2`, and `SWAR` (at BOTH byte-aligned and arbitrary unaligned
/// `start_bit` offsets), and a 64-bit sliding accumulator for all other widths.
pub fn unpack_kbit_u16(
    src: &[u8],
    start_bit: usize,
    k: u32,
    out: &mut [u16],
) -> Result<(), CodecError> {
    // SAFETY: `MaybeUninit<u16>` has identical layout to `u16`, and `unpack_kbit_u16_impl` only
    // writes initialized `u16` values into every slot of `out_u`.
    let out_u: &mut [MaybeUninit<u16>] = unsafe {
        core::slice::from_raw_parts_mut(out.as_mut_ptr().cast::<MaybeUninit<u16>>(), out.len())
    };
    unpack_kbit_u16_impl(src, start_bit, k, out_u)
}

/// Unpacks `out.len()` MSB-first `k`-bit (`1..=16`) unsigned integers directly into uninitialized
/// storage `out`, returning the initialized `&'a mut [u16]` slice without pre-zeroing `out`.
pub fn unpack_kbit_u16_uninit<'a>(
    src: &[u8],
    start_bit: usize,
    k: u32,
    out: &'a mut [MaybeUninit<u16>],
) -> Result<&'a mut [u16], CodecError> {
    unpack_kbit_u16_impl(src, start_bit, k, out)?;
    let len = out.len();
    // SAFETY: `unpack_kbit_u16_impl` returned `Ok(())`, initializing every element `0..len`.
    Ok(unsafe { core::slice::from_raw_parts_mut(out.as_mut_ptr().cast::<u16>(), len) })
}

/// Packs `values.len()` MSB-first `k`-bit (`1..=16`) unsigned integers into `dst` at `start_bit`.
///
/// Uses specialized vectorized fast paths for `k = 4, 8, 10, 12, 16` across `SVE`, `NEON`,
/// `AVX-512`, `AVX2`, `SSE4.2`, and `SWAR` (at BOTH byte-aligned and arbitrary unaligned
/// `start_bit` offsets), and a 64-bit sliding accumulator for all other widths.
/// Preserves bits before `start_bit` and after `start_bit + values.len() * k`.
pub fn pack_kbit_u16(
    values: &[u16],
    k: u32,
    dst: &mut [u8],
    start_bit: usize,
) -> Result<(), CodecError> {
    if k == 0 || k > 16 {
        return Err(CodecError::InvalidConstraint);
    }
    let total_bits = values
        .len()
        .checked_mul(k as usize)
        .ok_or(CodecError::BufferTooSmall)?;
    let end_bit = start_bit
        .checked_add(total_bits)
        .ok_or(CodecError::BufferTooSmall)?;
    if end_bit > dst.len().saturating_mul(8) {
        return Err(CodecError::BufferTooSmall);
    }
    if values.is_empty() {
        return Ok(());
    }

    if matches!(k, 4 | 8 | 10 | 12 | 16) {
        if (start_bit & 7) == 0 {
            pack_aligned_u16_hot(values, k, &mut dst[start_bit >> 3..]);
        } else {
            pack_unaligned_u16_hot(values, k, dst, start_bit);
        }
        return Ok(());
    }

    swar::pack_general_swar(values, k, dst, start_bit);
    Ok(())
}

/// Unpacks `out.len()` MSB-first `k`-bit (`1..=8`) unsigned integers into `out` starting at
/// `start_bit`.
///
/// Uses direct SIMD shift/copy for `k = 8`, dedicated 6-ISA nibble unpack for `k = 4` (at both
/// aligned and unaligned bit offsets), and a 64-bit sliding accumulator for all other widths.
pub fn unpack_kbit_u8(
    src: &[u8],
    start_bit: usize,
    k: u32,
    out: &mut [u8],
) -> Result<(), CodecError> {
    if k == 0 || k > 8 {
        return Err(CodecError::InvalidConstraint);
    }
    let total_bits = out
        .len()
        .checked_mul(k as usize)
        .ok_or(CodecError::UnexpectedEof)?;
    let end_bit = start_bit
        .checked_add(total_bits)
        .ok_or(CodecError::UnexpectedEof)?;
    if end_bit > src.len().saturating_mul(8) {
        return Err(CodecError::UnexpectedEof);
    }
    if out.is_empty() {
        return Ok(());
    }

    let rem = (start_bit & 7) as u32;
    let byte_off = start_bit >> 3;
    match k {
        8 => {
            if rem == 0 {
                out.copy_from_slice(&src[byte_off..byte_off + out.len()]);
            } else {
                shift_left_bytes(&src[byte_off..byte_off + out.len() + 1], out, rem);
            }
            return Ok(());
        }
        4 => {
            if rem == 0 {
                unpack_4_u8_aligned(&src[byte_off..], out);
            } else {
                unpack_4_u8_unaligned(src, start_bit, out);
            }
            return Ok(());
        }
        _ => {}
    }

    swar::unpack_general_u8_swar(src, start_bit, k, out);
    Ok(())
}

/// Packs `values.len()` MSB-first `k`-bit (`1..=8`) unsigned integers into `dst` at `start_bit`.
///
/// Uses direct SIMD splice/copy for `k = 8`, dedicated 6-ISA nibble pack for `k = 4` (at both
/// aligned and unaligned bit offsets), and a 64-bit sliding accumulator for all other widths.
/// Preserves bits before `start_bit` and after `start_bit + values.len() * k`.
pub fn pack_kbit_u8(
    values: &[u8],
    k: u32,
    dst: &mut [u8],
    start_bit: usize,
) -> Result<(), CodecError> {
    if k == 0 || k > 8 {
        return Err(CodecError::InvalidConstraint);
    }
    let total_bits = values
        .len()
        .checked_mul(k as usize)
        .ok_or(CodecError::BufferTooSmall)?;
    let end_bit = start_bit
        .checked_add(total_bits)
        .ok_or(CodecError::BufferTooSmall)?;
    if end_bit > dst.len().saturating_mul(8) {
        return Err(CodecError::BufferTooSmall);
    }
    if values.is_empty() {
        return Ok(());
    }

    let rem = (start_bit & 7) as u32;
    let byte_off = start_bit >> 3;
    match k {
        8 => {
            if rem == 0 {
                dst[byte_off..byte_off + values.len()].copy_from_slice(values);
            } else {
                splice_right_shifted(values, total_bits, dst, start_bit);
            }
            return Ok(());
        }
        4 => {
            if rem == 0 {
                pack_4_u8_aligned(values, &mut dst[byte_off..]);
            } else {
                pack_4_u8_unaligned(values, dst, start_bit);
            }
            return Ok(());
        }
        _ => {}
    }

    swar::pack_general_u8_swar(values, k, dst, start_bit);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;
    use alloc::vec::Vec;

    fn deterministic_bytes(len: usize, seed: u64) -> Vec<u8> {
        let mut s = seed | 1;
        let mut out = Vec::with_capacity(len);
        for _ in 0..len {
            s ^= s >> 12;
            s ^= s << 25;
            s ^= s >> 27;
            let x = s.wrapping_mul(0x2545_F491_4F6C_DD1D);
            out.push((x >> 56) as u8);
        }
        out
    }

    #[test]
    fn u16_all_widths_all_offsets_exact_swar_parity_and_sentinel_preservation() {
        let src = deterministic_bytes(600, 0xA1B2_C3D4_E5F6_0718);
        let lengths = [0usize, 1, 2, 3, 4, 7, 8, 15, 16, 17, 31, 32, 33, 64, 128, 129];

        for k in 1..=16u32 {
            let mask = ((1u32 << k) - 1) as u16;
            for start_bit in 0..8usize {
                for &len in &lengths {
                    // Tight source slice (exact minimum byte length) catches ANY load overhang!
                    let total_bits = len * (k as usize);
                    let min_bytes = (start_bit + total_bits).div_ceil(8);
                    let tight_src = &src[..min_bytes];

                    let mut out_simd = vec![0xBEEFu16; len];
                    let mut out_swar = vec![0xBEEFu16; len];
                    unpack_kbit_u16(tight_src, start_bit, k, &mut out_simd).unwrap();
                    swar::unpack_kbit_u16(tight_src, start_bit, k, &mut out_swar).unwrap();
                    assert_eq!(
                        out_simd, out_swar,
                        "u16 unpack mismatch: k={k}, start_bit={start_bit}, len={len}"
                    );

                    // Verify `unpack_kbit_u16_uninit` parity as well.
                    let mut out_uninit = vec![MaybeUninit::<u16>::uninit(); len];
                    let init_slice =
                        unpack_kbit_u16_uninit(tight_src, start_bit, k, &mut out_uninit).unwrap();
                    assert_eq!(init_slice, out_swar.as_slice());

                    // Also verify against general bit-by-bit SWAR oracle.
                    if len > 0 {
                        let mut out_gen = vec![MaybeUninit::<u16>::uninit(); len];
                        swar::unpack_general_swar(tight_src, start_bit, k, &mut out_gen);
                        // SAFETY: `unpack_general_swar` initialized all `len` elements.
                        let gen_slice = unsafe {
                            core::slice::from_raw_parts(out_gen.as_ptr().cast::<u16>(), len)
                        };
                        assert_eq!(
                            out_simd.as_slice(),
                            gen_slice,
                            "u16 unpack vs general mismatch: k={k}, start_bit={start_bit}, len={len}"
                        );
                    }

                    // Test packing with dirty high bits in `values` and non-zero sentinels in `dst`
                    // (both tight buffer and padded buffer to verify surrounding bits untouched).
                    let dirty_vals: Vec<u16> = out_simd
                        .iter()
                        .enumerate()
                        .map(|(idx, &v)| v | (((idx as u16).wrapping_mul(0x5A5A)) & !mask))
                        .collect();

                    let dst_len = min_bytes + 8;
                    let mut dst_simd = vec![0xA5u8; dst_len];
                    let mut dst_swar = vec![0xA5u8; dst_len];
                    pack_kbit_u16(&dirty_vals, k, &mut dst_simd[..min_bytes], start_bit).unwrap();
                    swar::pack_kbit_u16(&dirty_vals, k, &mut dst_swar[..min_bytes], start_bit)
                        .unwrap();
                    assert_eq!(
                        dst_simd, dst_swar,
                        "u16 pack tight mismatch: k={k}, start_bit={start_bit}, len={len}"
                    );
                    // Trailing sentinel bytes beyond `min_bytes` must remain untouched.
                    assert!(dst_simd[min_bytes..].iter().all(|&b| b == 0xA5));

                    // Non-zero byte offset (`start_bit + 24`) to test leading sentinel bytes too!
                    let off_bit = 24 + start_bit;
                    let off_min = (off_bit + total_bits).div_ceil(8);
                    let mut dst_off_simd = vec![0x5Au8; off_min + 4];
                    let mut dst_off_swar = vec![0x5Au8; off_min + 4];
                    pack_kbit_u16(&dirty_vals, k, &mut dst_off_simd, off_bit).unwrap();
                    swar::pack_kbit_u16(&dirty_vals, k, &mut dst_off_swar, off_bit).unwrap();
                    assert_eq!(
                        dst_off_simd, dst_off_swar,
                        "u16 pack offset mismatch: k={k}, off_bit={off_bit}, len={len}"
                    );
                    assert_eq!(&dst_off_simd[..3], &[0x5A, 0x5A, 0x5A]);

                    // Round-trip unpack from offset buffer.
                    let mut rt = vec![0u16; len];
                    unpack_kbit_u16(&dst_off_simd, off_bit, k, &mut rt).unwrap();
                    assert_eq!(
                        rt, out_simd,
                        "u16 round-trip mismatch: k={k}, off_bit={off_bit}, len={len}"
                    );
                }
            }
        }
    }

    #[test]
    fn u8_all_widths_all_offsets_exact_swar_parity_and_sentinel_preservation() {
        let src = deterministic_bytes(400, 0x9E37_79B9_7F4A_7C15);
        let lengths = [0usize, 1, 2, 3, 4, 7, 8, 15, 16, 17, 31, 32, 33, 64, 129, 257];

        for k in 1..=8u32 {
            let mask = ((1u32 << k) - 1) as u8;
            for start_bit in 0..8usize {
                for &len in &lengths {
                    let total_bits = len * (k as usize);
                    let min_bytes = (start_bit + total_bits).div_ceil(8);
                    let tight_src = &src[..min_bytes];

                    let mut out_simd = vec![0xEEu8; len];
                    let mut out_swar = vec![0xEEu8; len];
                    unpack_kbit_u8(tight_src, start_bit, k, &mut out_simd).unwrap();
                    swar::unpack_kbit_u8(tight_src, start_bit, k, &mut out_swar).unwrap();
                    assert_eq!(
                        out_simd, out_swar,
                        "u8 unpack mismatch: k={k}, start_bit={start_bit}, len={len}"
                    );

                    if len > 0 {
                        let mut out_gen = vec![0u8; len];
                        swar::unpack_general_u8_swar(tight_src, start_bit, k, &mut out_gen);
                        assert_eq!(
                            out_simd, out_gen,
                            "u8 unpack vs general mismatch: k={k}, start_bit={start_bit}, len={len}"
                        );
                    }

                    let dirty_vals: Vec<u8> = out_simd
                        .iter()
                        .enumerate()
                        .map(|(idx, &v)| v | (((idx as u8).wrapping_mul(0x55)) & !mask))
                        .collect();

                    let off_bit = 16 + start_bit;
                    let off_min = (off_bit + total_bits).div_ceil(8);
                    let mut dst_simd = vec![0xC3u8; off_min + 4];
                    let mut dst_swar = vec![0xC3u8; off_min + 4];
                    pack_kbit_u8(&dirty_vals, k, &mut dst_simd, off_bit).unwrap();
                    swar::pack_kbit_u8(&dirty_vals, k, &mut dst_swar, off_bit).unwrap();
                    assert_eq!(
                        dst_simd, dst_swar,
                        "u8 pack mismatch: k={k}, off_bit={off_bit}, len={len}"
                    );
                    assert_eq!(&dst_simd[..2], &[0xC3, 0xC3]);

                    let mut rt = vec![0u8; len];
                    unpack_kbit_u8(&dst_simd, off_bit, k, &mut rt).unwrap();
                    assert_eq!(
                        rt, out_simd,
                        "u8 round-trip mismatch: k={k}, off_bit={off_bit}, len={len}"
                    );
                }
            }
        }
    }

    #[test]
    fn batch_int_error_bounds_checking() {
        let buf = [0u8; 4];
        let mut out16 = [0u16; 4];
        let mut out8 = [0u8; 4];
        assert_eq!(
            unpack_kbit_u16(&buf, 0, 0, &mut out16),
            Err(CodecError::InvalidConstraint)
        );
        assert_eq!(
            unpack_kbit_u16(&buf, 0, 17, &mut out16),
            Err(CodecError::InvalidConstraint)
        );
        assert_eq!(
            unpack_kbit_u16(&buf, 1, 10, &mut out16),
            Err(CodecError::UnexpectedEof)
        );
        assert_eq!(
            unpack_kbit_u8(&buf, 0, 0, &mut out8),
            Err(CodecError::InvalidConstraint)
        );
        assert_eq!(
            unpack_kbit_u8(&buf, 0, 9, &mut out8),
            Err(CodecError::InvalidConstraint)
        );
        assert_eq!(
            unpack_kbit_u8(&buf, 1, 8, &mut out8),
            Err(CodecError::UnexpectedEof)
        );
        let mut dst = [0u8; 4];
        assert_eq!(
            pack_kbit_u16(&out16, 10, &mut dst, 0),
            Err(CodecError::BufferTooSmall)
        );
        assert_eq!(
            pack_kbit_u8(&out8, 8, &mut dst, 1),
            Err(CodecError::BufferTooSmall)
        );
    }
}
