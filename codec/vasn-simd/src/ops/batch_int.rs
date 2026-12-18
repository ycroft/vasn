//! Batch $k$-bit (`1..=16`) constrained integer array pack/unpack (`AGENTS.md §4.3`).
//!
//! Accelerates homogeneous `SEQUENCE OF` constrained integer arrays (common in 3GPP LTE/NR RRC
//! measurement, cell, and PRB lists) with specialized SIMD kernels for hot widths
//! `k = 4, 8, 12, 16` across all 6 ISAs (`SVE`, `NEON`, `AVX-512`, `AVX2`, `SSE4.2`, `SWAR`)
//! plus a fast 64-bit sliding-window general path for all `k in 1..=16` at any bit offset.

use crate::rt::CodecError;

/// Portable 64-bit SWAR reference oracle for batch $k$-bit `u16` unpack/pack.
pub mod swar {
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

        if (start_bit & 7) == 0 {
            let s = &src[start_bit >> 3..];
            match k {
                16 => {
                    unpack_16_swar(s, out);
                    return Ok(());
                }
                8 => {
                    unpack_8_swar(s, out);
                    return Ok(());
                }
                4 => {
                    unpack_4_swar(s, out);
                    return Ok(());
                }
                12 => {
                    unpack_12_swar(s, out);
                    return Ok(());
                }
                _ => {}
            }
        }

        unpack_general_swar(src, start_bit, k, out);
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
                8 => {
                    pack_8_swar(values, d);
                    return Ok(());
                }
                4 => {
                    pack_4_swar(values, d);
                    return Ok(());
                }
                12 => {
                    pack_12_swar(values, d);
                    return Ok(());
                }
                _ => {}
            }
        }

        pack_general_swar(values, k, dst, start_bit);
        Ok(())
    }

    #[inline]
    pub(super) fn unpack_16_swar(src: &[u8], out: &mut [u16]) {
        for (i, dst_val) in out.iter_mut().enumerate() {
            *dst_val = u16::from_be_bytes([src[i * 2], src[i * 2 + 1]]);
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
    pub(super) fn unpack_8_swar(src: &[u8], out: &mut [u16]) {
        for (dst_val, &b) in out.iter_mut().zip(src.iter()) {
            *dst_val = b as u16;
        }
    }

    #[inline]
    pub(super) fn pack_8_swar(values: &[u16], dst: &mut [u8]) {
        for (dst_b, &val) in dst.iter_mut().zip(values.iter()) {
            *dst_b = (val & 0xFF) as u8;
        }
    }

    #[inline]
    pub(super) fn unpack_4_swar(src: &[u8], out: &mut [u16]) {
        let pairs = out.len() >> 1;
        for i in 0..pairs {
            let b = src[i];
            out[i * 2] = (b >> 4) as u16;
            out[i * 2 + 1] = (b & 0x0F) as u16;
        }
        if (out.len() & 1) != 0 {
            out[pairs * 2] = (src[pairs] >> 4) as u16;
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
    pub(super) fn unpack_12_swar(src: &[u8], out: &mut [u16]) {
        let pairs = out.len() >> 1;
        for i in 0..pairs {
            let b0 = src[i * 3] as u16;
            let b1 = src[i * 3 + 1] as u16;
            let b2 = src[i * 3 + 2] as u16;
            out[i * 2] = (b0 << 4) | (b1 >> 4);
            out[i * 2 + 1] = ((b1 & 0x0F) << 8) | b2;
        }
        if (out.len() & 1) != 0 {
            let b0 = src[pairs * 3] as u16;
            let b1 = src[pairs * 3 + 1] as u16;
            out[pairs * 2] = (b0 << 4) | (b1 >> 4);
        }
    }

    #[inline]
    pub(super) fn pack_12_swar(values: &[u16], dst: &mut [u8]) {
        let pairs = values.len() >> 1;
        for i in 0..pairs {
            let v0 = values[i * 2] & 0x0FFF;
            let v1 = values[i * 2 + 1] & 0x0FFF;
            dst[i * 3] = (v0 >> 4) as u8;
            dst[i * 3 + 1] = (((v0 & 0x0F) << 4) | (v1 >> 8)) as u8;
            dst[i * 3 + 2] = (v1 & 0xFF) as u8;
        }
        if (values.len() & 1) != 0 {
            let v0 = values[pairs * 2] & 0x0FFF;
            dst[pairs * 3] = (v0 >> 4) as u8;
            dst[pairs * 3 + 1] = (((v0 & 0x0F) as u8) << 4) | (dst[pairs * 3 + 1] & 0x0F);
        }
    }

    #[inline]
    pub(super) fn unpack_general_swar(src: &[u8], start_bit: usize, k: u32, out: &mut [u16]) {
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
            *dst_val = (bit_buf >> (64 - k)) as u16;
            bit_buf <<= k;
            bits_left -= k;
        }
    }

    #[inline]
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
}

// ---------------------------------------------------------------------------
// SVE (aarch64 + sve) VLA kernels
// ---------------------------------------------------------------------------

#[cfg(all(target_arch = "aarch64", target_feature = "sve"))]
mod sve {
    use super::swar;

    #[inline]
    pub fn unpack_16(src: &[u8], out: &mut [u16]) {
        let len = out.len();
        let src_ptr = src.as_ptr();
        let out_ptr = out.as_mut_ptr();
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
    pub fn unpack_8(src: &[u8], out: &mut [u16]) {
        let len = out.len();
        let src_ptr = src.as_ptr();
        let out_ptr = out.as_mut_ptr();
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
    pub fn unpack_4(src: &[u8], out: &mut [u16]) {
        let pairs = out.len() >> 1;
        if pairs > 0 {
            let src_ptr = src.as_ptr();
            let mut out_ptr = out.as_mut_ptr();
            let mut idx = 0usize;
            let mut step = 0usize;
            // SAFETY: `target_feature = "sve"` is statically enabled. `pairs = out.len() / 2`, so
            // `src[0..pairs]` is readable and `out[0..pairs*2]` is writable. `st2h` writes
            // `2 * active_lanes` `u16` values (`4 * active_lanes` bytes) per iteration.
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
            out[pairs * 2] = (src[pairs] >> 4) as u16;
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
    pub fn unpack_12(src: &[u8], out: &mut [u16]) {
        let pairs = out.len() >> 1;
        if pairs > 0 {
            let mut src_ptr = src.as_ptr();
            let mut out_ptr = out.as_mut_ptr();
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
    use super::swar;
    use core::arch::aarch64::{
        uint8x8x3_t, uint16x8x2_t, vand_u8, vandq_u16, vdup_n_u8, vdupq_n_u16, vld1_u8, vld1q_u8,
        vld1q_u16, vld2q_u16, vld3_u8, vmovl_u8, vmovn_u16, vorr_u8, vorrq_u16,
        vreinterpretq_u8_u16, vreinterpretq_u16_u8, vrev16q_u8, vshl_n_u8, vshlq_n_u16, vshr_n_u8,
        vshrn_n_u16, vshrq_n_u16, vst1_u8, vst1q_u8, vst1q_u16, vst2q_u16, vst3_u8, vzip_u8,
    };

    #[inline]
    pub fn unpack_16(src: &[u8], out: &mut [u16]) {
        let len = out.len();
        let mut i = 0usize;
        // SAFETY: NEON is statically enabled; `i + 8 <= len` proves 16 input bytes and 8 `u16`
        // outputs are strictly in bounds.
        unsafe {
            while i + 8 <= len {
                let v = vld1q_u8(src.as_ptr().add(i * 2));
                let swapped = vreinterpretq_u16_u8(vrev16q_u8(v));
                vst1q_u16(out.as_mut_ptr().add(i), swapped);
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
    pub fn unpack_8(src: &[u8], out: &mut [u16]) {
        let len = out.len();
        let mut i = 0usize;
        // SAFETY: NEON is statically enabled; `i + 8 <= len` proves 8 input bytes and 8 `u16`
        // outputs are strictly in bounds.
        unsafe {
            while i + 8 <= len {
                let v = vld1_u8(src.as_ptr().add(i));
                vst1q_u16(out.as_mut_ptr().add(i), vmovl_u8(v));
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
    pub fn unpack_4(src: &[u8], out: &mut [u16]) {
        let len = out.len();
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
                vst1q_u16(out.as_mut_ptr().add(i), vmovl_u8(zipped.0));
                vst1q_u16(out.as_mut_ptr().add(i + 8), vmovl_u8(zipped.1));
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
    pub fn unpack_12(src: &[u8], out: &mut [u16]) {
        let len = out.len();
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
                vst2q_u16(out.as_mut_ptr().add(i), uint16x8x2_t(v0, v1));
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
    use super::swar;
    use core::arch::x86_64::{
        _mm_and_si128, _mm_loadu_si128, _mm_or_si128, _mm_set1_epi8, _mm_setr_epi8,
        _mm_shuffle_epi8, _mm_srli_epi16, _mm_storeu_si128, _mm_unpackhi_epi8, _mm_unpacklo_epi8,
        _mm256_castsi128_si256, _mm256_inserti128_si256, _mm256_loadu_si256, _mm256_storeu_si256,
        _mm512_and_si512, _mm512_broadcast_i32x4, _mm512_castsi128_si512, _mm512_cvtepi16_epi8,
        _mm512_cvtepu8_epi16, _mm512_inserti32x4, _mm512_loadu_si512, _mm512_mask_mov_epi16,
        _mm512_or_si512, _mm512_set1_epi16, _mm512_shuffle_epi8, _mm512_slli_epi16,
        _mm512_srli_epi16, _mm512_storeu_si512,
    };

    #[inline]
    pub fn unpack_16(src: &[u8], out: &mut [u16]) {
        let len = out.len();
        let mut i = 0usize;
        // SAFETY: AVX-512F/BW/VL are statically enabled; `i + 32 <= len` proves 64 input bytes
        // and 32 `u16` outputs are in bounds.
        unsafe {
            let swap128 = _mm_setr_epi8(1, 0, 3, 2, 5, 4, 7, 6, 9, 8, 11, 10, 13, 12, 15, 14);
            let swap = _mm512_broadcast_i32x4(swap128);
            while i + 32 <= len {
                let v = _mm512_loadu_si512(src.as_ptr().add(i * 2).cast());
                _mm512_storeu_si512(out.as_mut_ptr().add(i).cast(), _mm512_shuffle_epi8(v, swap));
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
    pub fn unpack_8(src: &[u8], out: &mut [u16]) {
        let len = out.len();
        let mut i = 0usize;
        // SAFETY: AVX-512F/BW/VL are statically enabled; `i + 32 <= len` proves 32 input bytes
        // and 32 `u16` outputs are in bounds.
        unsafe {
            while i + 32 <= len {
                let v = _mm256_loadu_si256(src.as_ptr().add(i).cast());
                _mm512_storeu_si512(out.as_mut_ptr().add(i).cast(), _mm512_cvtepu8_epi16(v));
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
    pub fn unpack_4(src: &[u8], out: &mut [u16]) {
        let len = out.len();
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
                _mm512_storeu_si512(
                    out.as_mut_ptr().add(i).cast(),
                    _mm512_cvtepu8_epi16(bytes32),
                );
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
                let lo16 = core::arch::x86_64::_mm256_castsi256_si128(bytes32);
                let hi16 = core::arch::x86_64::_mm256_extracti128_si256::<1>(bytes32);
                let p_lo = _mm_or_si128(
                    core::arch::x86_64::_mm_slli_epi16(_mm_shuffle_epi8(lo16, even_shuf), 4),
                    _mm_shuffle_epi8(lo16, odd_shuf),
                );
                let p_hi = _mm_or_si128(
                    core::arch::x86_64::_mm_slli_epi16(_mm_shuffle_epi8(hi16, even_shuf), 4),
                    _mm_shuffle_epi8(hi16, odd_shuf),
                );
                let packed = core::arch::x86_64::_mm_unpacklo_epi64(p_lo, p_hi);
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
    pub fn unpack_12(src: &[u8], out: &mut [u16]) {
        let len = out.len();
        let src_len = src.len();
        let mut i = 0usize;
        let mut b = 0usize;
        // SAFETY: AVX-512F/BW/VL are statically enabled; `b + 52 <= src_len` proves all four
        // 16-byte loads at offsets `b`, `b+12`, `b+24`, `b+36` are strictly within `src`, and
        // `i + 32 <= len` proves 32 `u16` outputs are in bounds.
        unsafe {
            let shuf128 = _mm_setr_epi8(1, 0, 2, 1, 4, 3, 5, 4, 7, 6, 8, 7, 10, 9, 11, 10);
            let shuf = _mm512_broadcast_i32x4(shuf128);
            let mask0fff = _mm512_set1_epi16(0x0FFF);
            while i + 32 <= len && b + 52 <= src_len {
                let c0 = _mm_loadu_si128(src.as_ptr().add(b).cast());
                let c1 = _mm_loadu_si128(src.as_ptr().add(b + 12).cast());
                let c2 = _mm_loadu_si128(src.as_ptr().add(b + 24).cast());
                let c3 = _mm_loadu_si128(src.as_ptr().add(b + 36).cast());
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
                _mm512_storeu_si512(out.as_mut_ptr().add(i).cast(), res);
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
        // SAFETY: AVX-512F/BW/VL are statically enabled; `i + 36 <= len` proves at least 4 more
        // values (6 bytes) follow this 32-value (48-byte) block, so the 4-byte store overhang of
        // the last 16-byte store stays strictly within the payload region of `dst` and will be
        // overwritten by subsequent iterations or the tail without clobbering preserved bits.
        unsafe {
            let mask0fff = _mm512_set1_epi16(0x0FFF);
            let shuf_a128 = _mm_setr_epi8(1, 0, -1, 5, 4, -1, 9, 8, -1, 13, 12, -1, -1, -1, -1, -1);
            let shuf_b128 = _mm_setr_epi8(-1, 3, 2, -1, 7, 6, -1, 11, 10, -1, 15, 14, -1, -1, -1, -1);
            let shuf_a = _mm512_broadcast_i32x4(shuf_a128);
            let shuf_b = _mm512_broadcast_i32x4(shuf_b128);
            while i + 36 <= len {
                let v = _mm512_and_si512(_mm512_loadu_si512(values.as_ptr().add(i).cast()), mask0fff);
                let v_sh4 = _mm512_slli_epi16(v, 4);
                let packed = _mm512_or_si512(
                    _mm512_shuffle_epi8(v_sh4, shuf_a),
                    _mm512_shuffle_epi8(v, shuf_b),
                );
                let p0 = core::arch::x86_64::_mm512_castsi512_si128(packed);
                let p1 = core::arch::x86_64::_mm512_extracti32x4_epi32::<1>(packed);
                let p2 = core::arch::x86_64::_mm512_extracti32x4_epi32::<2>(packed);
                let p3 = core::arch::x86_64::_mm512_extracti32x4_epi32::<3>(packed);
                _mm_storeu_si128(dst.as_mut_ptr().add(b).cast(), p0);
                _mm_storeu_si128(dst.as_mut_ptr().add(b + 12).cast(), p1);
                _mm_storeu_si128(dst.as_mut_ptr().add(b + 24).cast(), p2);
                _mm_storeu_si128(dst.as_mut_ptr().add(b + 36).cast(), p3);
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
    use super::swar;
    use core::arch::x86_64::{
        _mm_and_si128, _mm_loadl_epi64, _mm_loadu_si128, _mm_or_si128, _mm_set1_epi8,
        _mm_setr_epi8, _mm_shuffle_epi8, _mm_slli_epi16, _mm_srli_epi16, _mm_storel_epi64,
        _mm_storeu_si128, _mm_unpacklo_epi8, _mm256_and_si256, _mm256_blend_epi16,
        _mm256_castsi128_si256, _mm256_castsi256_si128, _mm256_cvtepu8_epi16,
        _mm256_extracti128_si256, _mm256_inserti128_si256, _mm256_loadu_si256, _mm256_or_si256,
        _mm256_packus_epi16, _mm256_permute4x64_epi64, _mm256_set1_epi16, _mm256_setr_epi8,
        _mm256_shuffle_epi8, _mm256_slli_epi16, _mm256_srli_epi16, _mm256_storeu_si256,
    };

    #[inline]
    pub fn unpack_16(src: &[u8], out: &mut [u16]) {
        let len = out.len();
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
                _mm256_storeu_si256(out.as_mut_ptr().add(i).cast(), _mm256_shuffle_epi8(v, swap));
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
    pub fn unpack_8(src: &[u8], out: &mut [u16]) {
        let len = out.len();
        let mut i = 0usize;
        // SAFETY: AVX2 is statically enabled; `i + 16 <= len` proves 16 input bytes and 16 `u16`
        // outputs are strictly in bounds.
        unsafe {
            while i + 16 <= len {
                let v = _mm_loadu_si128(src.as_ptr().add(i).cast());
                _mm256_storeu_si256(out.as_mut_ptr().add(i).cast(), _mm256_cvtepu8_epi16(v));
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
                let v = _mm256_and_si256(_mm256_loadu_si256(values.as_ptr().add(i).cast()), mask_ff);
                let packed = _mm256_packus_epi16(v, v);
                let ordered = _mm256_permute4x64_epi64::<0xD8>(packed);
                _mm_storeu_si128(dst.as_mut_ptr().add(i).cast(), _mm256_castsi256_si128(ordered));
                i += 16;
            }
        }
        if i < len {
            swar::pack_8_swar(&values[i..], &mut dst[i..]);
        }
    }

    #[inline]
    pub fn unpack_4(src: &[u8], out: &mut [u16]) {
        let len = out.len();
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
                _mm256_storeu_si256(
                    out.as_mut_ptr().add(i).cast(),
                    _mm256_cvtepu8_epi16(interleaved),
                );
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
                let v = _mm256_and_si256(_mm256_loadu_si256(values.as_ptr().add(i).cast()), mask0f);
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
    pub fn unpack_12(src: &[u8], out: &mut [u16]) {
        let len = out.len();
        let src_len = src.len();
        let mut i = 0usize;
        let mut b = 0usize;
        // SAFETY: AVX2 is statically enabled; `b + 28 <= src_len` proves both 16-byte loads at
        // `b` and `b + 12` are strictly within `src`, and `i + 16 <= len` proves 16 `u16` outputs.
        unsafe {
            let shuf = _mm256_setr_epi8(
                1, 0, 2, 1, 4, 3, 5, 4, 7, 6, 8, 7, 10, 9, 11, 10, 1, 0, 2, 1, 4, 3, 5, 4, 7, 6,
                8, 7, 10, 9, 11, 10,
            );
            let mask0fff = _mm256_set1_epi16(0x0FFF);
            while i + 16 <= len && b + 28 <= src_len {
                let c0 = _mm_loadu_si128(src.as_ptr().add(b).cast());
                let c1 = _mm_loadu_si128(src.as_ptr().add(b + 12).cast());
                let v = _mm256_inserti128_si256::<1>(_mm256_castsi128_si256(c0), c1);
                let s = _mm256_shuffle_epi8(v, shuf);
                let even = _mm256_srli_epi16(s, 4);
                let odd = _mm256_and_si256(s, mask0fff);
                let res = _mm256_blend_epi16::<0xAA>(even, odd);
                _mm256_storeu_si256(out.as_mut_ptr().add(i).cast(), res);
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
        // SAFETY: AVX2 is statically enabled; `i + 20 <= len` proves at least 4 more values
        // (6 bytes) follow this 16-value (24-byte) block, so the 4-byte store overhang stays
        // strictly within the payload region of `dst` and will be overwritten without clobbering.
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
            while i + 20 <= len {
                let v = _mm256_and_si256(_mm256_loadu_si256(values.as_ptr().add(i).cast()), mask0fff);
                let v_sh4 = _mm256_slli_epi16(v, 4);
                let packed = _mm256_or_si256(
                    _mm256_shuffle_epi8(v_sh4, shuf_a),
                    _mm256_shuffle_epi8(v, shuf_b),
                );
                let p0 = _mm256_castsi256_si128(packed);
                let p1 = _mm256_extracti128_si256::<1>(packed);
                _mm_storeu_si128(dst.as_mut_ptr().add(b).cast(), p0);
                _mm_storeu_si128(dst.as_mut_ptr().add(b + 12).cast(), p1);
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
    use super::swar;
    use core::arch::x86_64::{
        _mm_and_si128, _mm_blend_epi16, _mm_cvtepu8_epi16, _mm_loadl_epi64, _mm_loadu_si128,
        _mm_or_si128, _mm_packus_epi16, _mm_set1_epi8, _mm_set1_epi16, _mm_setr_epi8,
        _mm_shuffle_epi8, _mm_slli_epi16, _mm_srli_epi16, _mm_storel_epi64, _mm_storeu_si128,
        _mm_unpackhi_epi8, _mm_unpacklo_epi8,
    };

    #[inline]
    pub fn unpack_16(src: &[u8], out: &mut [u16]) {
        let len = out.len();
        let mut i = 0usize;
        // SAFETY: SSE4.2 is statically enabled; `i + 8 <= len` proves 16 input bytes and 8 `u16`s.
        unsafe {
            let swap = _mm_setr_epi8(1, 0, 3, 2, 5, 4, 7, 6, 9, 8, 11, 10, 13, 12, 15, 14);
            while i + 8 <= len {
                let v = _mm_loadu_si128(src.as_ptr().add(i * 2).cast());
                _mm_storeu_si128(out.as_mut_ptr().add(i).cast(), _mm_shuffle_epi8(v, swap));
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
    pub fn unpack_8(src: &[u8], out: &mut [u16]) {
        let len = out.len();
        let mut i = 0usize;
        // SAFETY: SSE4.2 is statically enabled; `i + 8 <= len` proves 8 input bytes and 8 `u16`s.
        unsafe {
            while i + 8 <= len {
                let v = _mm_loadl_epi64(src.as_ptr().add(i).cast());
                _mm_storeu_si128(out.as_mut_ptr().add(i).cast(), _mm_cvtepu8_epi16(v));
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
    pub fn unpack_4(src: &[u8], out: &mut [u16]) {
        let len = out.len();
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
                _mm_storeu_si128(out.as_mut_ptr().add(i).cast(), _mm_cvtepu8_epi16(interleaved));
                _mm_storeu_si128(out.as_mut_ptr().add(i + 8).cast(), hi_half);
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
    pub fn unpack_12(src: &[u8], out: &mut [u16]) {
        let len = out.len();
        let src_len = src.len();
        let mut i = 0usize;
        let mut b = 0usize;
        // SAFETY: SSE4.2 is statically enabled; `b + 16 <= src_len` proves the 16-byte load is
        // strictly in bounds, and `i + 8 <= len` proves 8 `u16` outputs are in bounds.
        unsafe {
            let shuf = _mm_setr_epi8(1, 0, 2, 1, 4, 3, 5, 4, 7, 6, 8, 7, 10, 9, 11, 10);
            let mask0fff = _mm_set1_epi16(0x0FFF);
            while i + 8 <= len && b + 16 <= src_len {
                let v = _mm_loadu_si128(src.as_ptr().add(b).cast());
                let s = _mm_shuffle_epi8(v, shuf);
                let even = _mm_srli_epi16(s, 4);
                let odd = _mm_and_si128(s, mask0fff);
                let res = _mm_blend_epi16::<0xAA>(even, odd);
                _mm_storeu_si128(out.as_mut_ptr().add(i).cast(), res);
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
        // SAFETY: SSE4.2 is statically enabled; `i + 12 <= len` proves at least 4 more values
        // (6 bytes) follow this 8-value (12-byte) block, so the 4-byte store overhang stays
        // strictly within the payload region of `dst` and will be overwritten without clobbering.
        unsafe {
            let mask0fff = _mm_set1_epi16(0x0FFF);
            let shuf_a = _mm_setr_epi8(1, 0, -1, 5, 4, -1, 9, 8, -1, 13, 12, -1, -1, -1, -1, -1);
            let shuf_b = _mm_setr_epi8(-1, 3, 2, -1, 7, 6, -1, 11, 10, -1, 15, 14, -1, -1, -1, -1);
            while i + 12 <= len {
                let v = _mm_and_si128(_mm_loadu_si128(values.as_ptr().add(i).cast()), mask0fff);
                let v_sh4 = _mm_slli_epi16(v, 4);
                let packed = _mm_or_si128(
                    _mm_shuffle_epi8(v_sh4, shuf_a),
                    _mm_shuffle_epi8(v, shuf_b),
                );
                _mm_storeu_si128(dst.as_mut_ptr().add(b).cast(), packed);
                i += 8;
                b += 12;
            }
        }
        if i < len {
            swar::pack_12_swar(&values[i..], &mut dst[b..]);
        }
    }
}

/// Unpacks `out.len()` MSB-first `k`-bit (`1..=16`) unsigned integers starting at `start_bit`.
///
/// Uses specialized vectorized fast paths for `k = 4, 8, 12, 16` across `SVE`, `NEON`, `AVX-512`,
/// `AVX2`, `SSE4.2`, and `SWAR`, and a 64-bit sliding accumulator for all other widths/offsets.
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

    if (start_bit & 7) == 0 && matches!(k, 4 | 8 | 12 | 16) {
        let s = &src[start_bit >> 3..];
        #[cfg(all(target_arch = "aarch64", target_feature = "sve"))]
        {
            match k {
                4 => sve::unpack_4(s, out),
                8 => sve::unpack_8(s, out),
                12 => sve::unpack_12(s, out),
                16 => sve::unpack_16(s, out),
                _ => unreachable!(),
            }
            return Ok(());
        }
        #[cfg(all(
            target_arch = "aarch64",
            not(target_feature = "sve"),
            target_feature = "neon"
        ))]
        {
            match k {
                4 => neon::unpack_4(s, out),
                8 => neon::unpack_8(s, out),
                12 => neon::unpack_12(s, out),
                16 => neon::unpack_16(s, out),
                _ => unreachable!(),
            }
            return Ok(());
        }
        #[cfg(all(
            target_arch = "x86_64",
            target_feature = "avx512f",
            target_feature = "avx512bw",
            target_feature = "avx512vl"
        ))]
        {
            match k {
                4 => avx512::unpack_4(s, out),
                8 => avx512::unpack_8(s, out),
                12 => avx512::unpack_12(s, out),
                16 => avx512::unpack_16(s, out),
                _ => unreachable!(),
            }
            return Ok(());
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
            match k {
                4 => avx2::unpack_4(s, out),
                8 => avx2::unpack_8(s, out),
                12 => avx2::unpack_12(s, out),
                16 => avx2::unpack_16(s, out),
                _ => unreachable!(),
            }
            return Ok(());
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
            match k {
                4 => sse42::unpack_4(s, out),
                8 => sse42::unpack_8(s, out),
                12 => sse42::unpack_12(s, out),
                16 => sse42::unpack_16(s, out),
                _ => unreachable!(),
            }
            return Ok(());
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
            match k {
                4 => swar::unpack_4_swar(s, out),
                8 => swar::unpack_8_swar(s, out),
                12 => swar::unpack_12_swar(s, out),
                16 => swar::unpack_16_swar(s, out),
                _ => unreachable!(),
            }
            return Ok(());
        }
    }

    swar::unpack_general_swar(src, start_bit, k, out);
    Ok(())
}

/// Packs `values.len()` MSB-first `k`-bit (`1..=16`) unsigned integers into `dst` at `start_bit`.
///
/// Uses specialized vectorized fast paths for `k = 4, 8, 12, 16` across `SVE`, `NEON`, `AVX-512`,
/// `AVX2`, `SSE4.2`, and `SWAR`, and a 64-bit sliding accumulator for all other widths/offsets.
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

    if (start_bit & 7) == 0 && matches!(k, 4 | 8 | 12 | 16) {
        let d = &mut dst[start_bit >> 3..];
        #[cfg(all(target_arch = "aarch64", target_feature = "sve"))]
        {
            match k {
                4 => sve::pack_4(values, d),
                8 => sve::pack_8(values, d),
                12 => sve::pack_12(values, d),
                16 => sve::pack_16(values, d),
                _ => unreachable!(),
            }
            return Ok(());
        }
        #[cfg(all(
            target_arch = "aarch64",
            not(target_feature = "sve"),
            target_feature = "neon"
        ))]
        {
            match k {
                4 => neon::pack_4(values, d),
                8 => neon::pack_8(values, d),
                12 => neon::pack_12(values, d),
                16 => neon::pack_16(values, d),
                _ => unreachable!(),
            }
            return Ok(());
        }
        #[cfg(all(
            target_arch = "x86_64",
            target_feature = "avx512f",
            target_feature = "avx512bw",
            target_feature = "avx512vl"
        ))]
        {
            match k {
                4 => avx512::pack_4(values, d),
                8 => avx512::pack_8(values, d),
                12 => avx512::pack_12(values, d),
                16 => avx512::pack_16(values, d),
                _ => unreachable!(),
            }
            return Ok(());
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
            match k {
                4 => avx2::pack_4(values, d),
                8 => avx2::pack_8(values, d),
                12 => avx2::pack_12(values, d),
                16 => avx2::pack_16(values, d),
                _ => unreachable!(),
            }
            return Ok(());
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
            match k {
                4 => sse42::pack_4(values, d),
                8 => sse42::pack_8(values, d),
                12 => sse42::pack_12(values, d),
                16 => sse42::pack_16(values, d),
                _ => unreachable!(),
            }
            return Ok(());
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
            match k {
                4 => swar::pack_4_swar(values, d),
                8 => swar::pack_8_swar(values, d),
                12 => swar::pack_12_swar(values, d),
                16 => swar::pack_16_swar(values, d),
                _ => unreachable!(),
            }
            return Ok(());
        }
    }

    swar::pack_general_swar(values, k, dst, start_bit);
    Ok(())
}
