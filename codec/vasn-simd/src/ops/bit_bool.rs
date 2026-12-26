//! 1-bit bitmap <-> byte (`bool`) 6-ISA SIMD operators.
//!
//! Serves ubiquitous 3GPP ASN.1 UPER `SEQUENCE OF BOOLEAN` and single-`bool` wrapper `SEQUENCE`s
//! (e.g., LTE `InterFreqBandInfo` / `InterRatBandInfo` 32x32 gap matrices, X.691 §12 & §20) via
//! stride-1B [`unpack_bits_to_u8`] / [`pack_u8_to_bits`].
//!
//! All functions use X.691 **MSB-first** bit order on right-aligned `count`-bit `u64` words
//! (`1..=64` bits: element `0` is bit `count - 1`, element `count - 1` is bit `0`), matching
//! [`crate::BitReader::read_bits`] and [`crate::BitWriter::write_bits`] directly with zero
//! intermediate stack buffers or unaligned byte-copy glue.

/// Portable 64-bit SWAR reference oracle (always compiled for fallback, MIRI, and unit tests).
pub mod swar {
    /// Unpacks the lowest `count` (`0..=64`) MSB-first bits of `bits` into `dst[0..count]`,
    /// writing strictly `0u8` or `1u8`.
    ///
    /// # Safety
    /// - `count <= 64`.
    /// - `dst` must be valid for `count` contiguous writable bytes (align 1).
    #[inline]
    pub unsafe fn unpack_bits_to_u8(bits: u64, dst: *mut u8, count: usize) {
        debug_assert!(count <= 64);
        if count == 0 {
            return;
        }
        let mut msb = bits << (64 - count);
        let mut off = 0usize;
        while off + 8 <= count {
            let b = (msb >> 56) as u8;
            msb <<= 8;
            // Broadcast `b` to all 8 lanes (LE lane 0 = bit 7 .. lane 7 = bit 0).
            let rep = (b as u64).wrapping_mul(0x0101_0101_0101_0101u64);
            let masked = rep & 0x0102_0408_1020_4080u64;
            let ones = (masked.wrapping_add(0x7F7E_7C78_7060_4000u64) & 0x8080_8080_8080_8080u64) >> 7;
            // SAFETY: `off + 8 <= count`, so `dst.add(off)` is valid for an unaligned 8-byte write.
            unsafe {
                dst.add(off).cast::<u64>().write_unaligned(ones.to_le());
            }
            off += 8;
        }
        while off < count {
            let bit = (msb >> 63) as u8;
            msb <<= 1;
            // SAFETY: `off < count`.
            unsafe {
                dst.add(off).write(bit);
            }
            off += 1;
        }
    }

    /// Packs `count` (`0..=64`) bytes at `src[0..count]` (`!= 0` -> `1`, `0` -> `0`) into a
    /// right-aligned `count`-bit MSB-first `u64`.
    ///
    /// # Safety
    /// - `count <= 64`.
    /// - `src` must be valid for `count` contiguous initialized readable bytes (align 1).
    #[inline]
    pub unsafe fn pack_u8_to_bits(src: *const u8, count: usize) -> u64 {
        debug_assert!(count <= 64);
        if count == 0 {
            return 0;
        }
        let mut acc = 0u64;
        let mut off = 0usize;
        while off + 8 <= count {
            // SAFETY: `off + 8 <= count`, so an unaligned 8-byte read is strictly in bounds.
            let raw = u64::from_le(unsafe { src.add(off).cast::<u64>().read_unaligned() });
            // Normalize any non-zero byte to 0x01 without per-byte branching.
            let norm = ((raw | raw.wrapping_add(0x7F7F_7F7F_7F7F_7F7Fu64)) & 0x8080_8080_8080_8080u64) >> 7;
            let byte = (norm.wrapping_mul(0x8040_2010_0804_0201u64) >> 56) as u8;
            acc = (acc << 8) | (byte as u64);
            off += 8;
        }
        while off < count {
            // SAFETY: `off < count`.
            let b = unsafe { *src.add(off) != 0 };
            acc = (acc << 1) | (b as u64);
            off += 1;
        }
        acc
    }
}

// ===========================================================================
// AVX-512 (x86_64 + avx512f + avx512bw + avx512vl)
// ===========================================================================

#[cfg(all(
    target_arch = "x86_64",
    target_feature = "avx512f",
    target_feature = "avx512bw",
    target_feature = "avx512vl"
))]
#[allow(clippy::incompatible_msrv)]
mod avx512 {
    use core::arch::x86_64::{
        _mm512_mask_storeu_epi8, _mm512_maskz_loadu_epi8, _mm512_maskz_set1_epi8,
        _mm512_test_epi8_mask,
    };

    #[inline]
    pub unsafe fn unpack_bits_to_u8(bits: u64, dst: *mut u8, count: usize) {
        debug_assert!(count <= 64);
        if count == 0 {
            return;
        }
        let active: u64 = if count == 64 { u64::MAX } else { (1u64 << count) - 1 };
        let msb = bits << (64 - count);
        let k = msb.reverse_bits();
        // SAFETY: AVX-512F/BW/VL statically enabled; `active` restricts store strictly to `dst[0..count]`.
        unsafe {
            let v = _mm512_maskz_set1_epi8(k, 1);
            _mm512_mask_storeu_epi8(dst.cast(), active, v);
        }
    }

    #[inline]
    pub unsafe fn pack_u8_to_bits(src: *const u8, count: usize) -> u64 {
        debug_assert!(count <= 64);
        if count == 0 {
            return 0;
        }
        let active: u64 = if count == 64 { u64::MAX } else { (1u64 << count) - 1 };
        // SAFETY: AVX-512F/BW/VL statically enabled; `active` restricts load strictly to `src[0..count]`.
        let mask = unsafe {
            let v = _mm512_maskz_loadu_epi8(active, src.cast());
            _mm512_test_epi8_mask(v, v)
        };
        mask.reverse_bits() >> (64 - count)
    }
}

// ===========================================================================
// AVX2 (x86_64 + avx2, without AVX-512)
// ===========================================================================

#[cfg(all(
    target_arch = "x86_64",
    target_feature = "avx2",
    not(all(
        target_feature = "avx512f",
        target_feature = "avx512bw",
        target_feature = "avx512vl"
    ))
))]
mod avx2 {
    use super::swar;
    use core::arch::x86_64::{
        __m256i, _mm256_and_si256, _mm256_cmpeq_epi8, _mm256_loadu_si256, _mm256_movemask_epi8,
        _mm256_set1_epi8, _mm256_set1_epi32, _mm256_setr_epi8, _mm256_setzero_si256,
        _mm256_shuffle_epi8, _mm256_storeu_si256,
    };

    #[inline]
    unsafe fn unpack_32_u8(bits32: u32, dst: *mut u8) {
        // SAFETY: Caller guarantees AVX2 enabled and `dst` valid for 32 writable bytes.
        unsafe {
            let v = _mm256_set1_epi32(bits32.swap_bytes() as i32);
            let shuf = _mm256_setr_epi8(
                0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 1, 1, 1, 1,
                2, 2, 2, 2, 2, 2, 2, 2, 3, 3, 3, 3, 3, 3, 3, 3,
            );
            let bit_mask = _mm256_setr_epi8(
                -128, 64, 32, 16, 8, 4, 2, 1, -128, 64, 32, 16, 8, 4, 2, 1,
                -128, 64, 32, 16, 8, 4, 2, 1, -128, 64, 32, 16, 8, 4, 2, 1,
            );
            let masked = _mm256_and_si256(_mm256_shuffle_epi8(v, shuf), bit_mask);
            let eq = _mm256_cmpeq_epi8(masked, bit_mask);
            let ones = _mm256_and_si256(eq, _mm256_set1_epi8(1));
            _mm256_storeu_si256(dst.cast::<__m256i>(), ones);
        }
    }

    #[inline]
    unsafe fn pack_32_u8(src: *const u8) -> u32 {
        // SAFETY: Caller guarantees AVX2 enabled and `src` valid for 32 readable bytes.
        unsafe {
            let v = _mm256_loadu_si256(src.cast::<__m256i>());
            let rev = _mm256_setr_epi8(
                15, 14, 13, 12, 11, 10, 9, 8, 7, 6, 5, 4, 3, 2, 1, 0,
                15, 14, 13, 12, 11, 10, 9, 8, 7, 6, 5, 4, 3, 2, 1, 0,
            );
            let v_rev = _mm256_shuffle_epi8(v, rev);
            let is_zero = _mm256_cmpeq_epi8(v_rev, _mm256_setzero_si256());
            let mask = !(_mm256_movemask_epi8(is_zero) as u32);
            mask.rotate_left(16)
        }
    }

    #[inline]
    pub unsafe fn unpack_bits_to_u8(bits: u64, dst: *mut u8, count: usize) {
        debug_assert!(count <= 64);
        if count < 32 {
            // SAFETY: Caller contract forwarded to SWAR.
            unsafe { swar::unpack_bits_to_u8(bits, dst, count) };
            return;
        }
        let mut msb = bits << (64 - count);
        let mut off = 0usize;
        while off + 32 <= count {
            // SAFETY: `off + 32 <= count`.
            unsafe { unpack_32_u8((msb >> 32) as u32, dst.add(off)) };
            msb <<= 32;
            off += 32;
        }
        let rem = count - off;
        if rem > 0 {
            // SAFETY: `off + rem == count`.
            unsafe { swar::unpack_bits_to_u8(msb >> (64 - rem), dst.add(off), rem) };
        }
    }

    #[inline]
    pub unsafe fn pack_u8_to_bits(src: *const u8, count: usize) -> u64 {
        debug_assert!(count <= 64);
        if count < 32 {
            // SAFETY: Caller contract forwarded to SWAR.
            return unsafe { swar::pack_u8_to_bits(src, count) };
        }
        let mut acc = 0u64;
        let mut off = 0usize;
        while off + 32 <= count {
            // SAFETY: `off + 32 <= count`.
            let chunk = unsafe { pack_32_u8(src.add(off)) };
            acc = (acc << 32) | (chunk as u64);
            off += 32;
        }
        let rem = count - off;
        if rem > 0 {
            // SAFETY: `off + rem == count`.
            let tail = unsafe { swar::pack_u8_to_bits(src.add(off), rem) };
            acc = (acc << rem) | tail;
        }
        acc
    }
}

// ===========================================================================
// SSE4.2 (x86_64 + sse4.2, without AVX2)
// ===========================================================================

#[cfg(all(
    target_arch = "x86_64",
    target_feature = "sse4.2",
    not(target_feature = "avx2"),
    not(all(
        target_feature = "avx512f",
        target_feature = "avx512bw",
        target_feature = "avx512vl"
    ))
))]
mod sse42 {
    use super::swar;
    use core::arch::x86_64::{
        __m128i, _mm_and_si128, _mm_cmpeq_epi8, _mm_loadu_si128, _mm_movemask_epi8, _mm_set1_epi8,
        _mm_set1_epi16, _mm_setr_epi8, _mm_setzero_si128, _mm_shuffle_epi8, _mm_storeu_si128,
    };

    #[inline]
    unsafe fn unpack_16_u8(bits16: u16, dst: *mut u8) {
        // SAFETY: Caller guarantees SSE4.2 enabled and `dst` valid for 16 writable bytes.
        unsafe {
            let v = _mm_set1_epi16(bits16.swap_bytes() as i16);
            let shuf = _mm_setr_epi8(0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 1, 1, 1, 1);
            let bit_mask = _mm_setr_epi8(-128, 64, 32, 16, 8, 4, 2, 1, -128, 64, 32, 16, 8, 4, 2, 1);
            let masked = _mm_and_si128(_mm_shuffle_epi8(v, shuf), bit_mask);
            let eq = _mm_cmpeq_epi8(masked, bit_mask);
            let ones = _mm_and_si128(eq, _mm_set1_epi8(1));
            _mm_storeu_si128(dst.cast::<__m128i>(), ones);
        }
    }

    #[inline]
    unsafe fn pack_16_u8(src: *const u8) -> u16 {
        // SAFETY: Caller guarantees SSE4.2 enabled and `src` valid for 16 readable bytes.
        unsafe {
            let v = _mm_loadu_si128(src.cast::<__m128i>());
            let rev = _mm_setr_epi8(15, 14, 13, 12, 11, 10, 9, 8, 7, 6, 5, 4, 3, 2, 1, 0);
            let v_rev = _mm_shuffle_epi8(v, rev);
            let is_zero = _mm_cmpeq_epi8(v_rev, _mm_setzero_si128());
            !(_mm_movemask_epi8(is_zero) as u16)
        }
    }

    #[inline]
    pub unsafe fn unpack_bits_to_u8(bits: u64, dst: *mut u8, count: usize) {
        debug_assert!(count <= 64);
        if count < 16 {
            // SAFETY: Caller contract & static target-feature invariants verified at entry.
            unsafe { swar::unpack_bits_to_u8(bits, dst, count) };
            return;
        }
        let mut msb = bits << (64 - count);
        let mut off = 0usize;
        while off + 16 <= count {
            // SAFETY: Caller contract & static target-feature invariants verified at entry.
            unsafe { unpack_16_u8((msb >> 48) as u16, dst.add(off)) };
            msb <<= 16;
            off += 16;
        }
        let rem = count - off;
        if rem > 0 {
            // SAFETY: Caller contract & static target-feature invariants verified at entry.
            unsafe { swar::unpack_bits_to_u8(msb >> (64 - rem), dst.add(off), rem) };
        }
    }

    #[inline]
    pub unsafe fn pack_u8_to_bits(src: *const u8, count: usize) -> u64 {
        debug_assert!(count <= 64);
        if count < 16 {
            // SAFETY: Caller contract & static target-feature invariants verified at entry.
            return unsafe { swar::pack_u8_to_bits(src, count) };
        }
        let mut acc = 0u64;
        let mut off = 0usize;
        while off + 16 <= count {
            // SAFETY: Caller contract & static target-feature invariants verified at entry.
            let chunk = unsafe { pack_16_u8(src.add(off)) };
            acc = (acc << 16) | (chunk as u64);
            off += 16;
        }
        let rem = count - off;
        if rem > 0 {
            // SAFETY: Caller contract & static target-feature invariants verified at entry.
            let tail = unsafe { swar::pack_u8_to_bits(src.add(off), rem) };
            acc = (acc << rem) | tail;
        }
        acc
    }
}

// ===========================================================================
// ARM NEON (aarch64 + neon, without SVE)
// ===========================================================================

#[cfg(all(
    target_arch = "aarch64",
    target_feature = "neon",
    not(target_feature = "sve")
))]
mod neon {
    use super::swar;
    use core::arch::aarch64::{
        vaddv_u8, vandq_u8, vcombine_u8, vdup_n_u8, vdupq_n_u8, vget_high_u8, vget_low_u8,
        vld1q_u8, vst1q_u8, vtstq_u8,
    };

    static BIT_MASK_16: [u8; 16] = [
        0x80, 0x40, 0x20, 0x10, 0x08, 0x04, 0x02, 0x01,
        0x80, 0x40, 0x20, 0x10, 0x08, 0x04, 0x02, 0x01,
    ];

    #[inline]
    unsafe fn unpack_16_u8(bits16: u16, dst: *mut u8) {
        // SAFETY: NEON statically enabled; `dst` valid for 16 writable bytes.
        unsafe {
            let v = vcombine_u8(vdup_n_u8((bits16 >> 8) as u8), vdup_n_u8(bits16 as u8));
            let mask = vld1q_u8(BIT_MASK_16.as_ptr());
            let ones = vandq_u8(vtstq_u8(v, mask), vdupq_n_u8(1));
            vst1q_u8(dst, ones);
        }
    }

    #[inline]
    unsafe fn pack_16_u8(src: *const u8) -> u16 {
        // SAFETY: NEON statically enabled; `src` valid for 16 readable bytes.
        unsafe {
            let v = vld1q_u8(src);
            let nz = vtstq_u8(v, v);
            let weighted = vandq_u8(nz, vld1q_u8(BIT_MASK_16.as_ptr()));
            let hi = vaddv_u8(vget_low_u8(weighted)) as u16;
            let lo = vaddv_u8(vget_high_u8(weighted)) as u16;
            (hi << 8) | lo
        }
    }

    #[inline]
    pub unsafe fn unpack_bits_to_u8(bits: u64, dst: *mut u8, count: usize) {
        debug_assert!(count <= 64);
        if count < 16 {
            // SAFETY: Caller contract & static target-feature invariants verified at entry.
            unsafe { swar::unpack_bits_to_u8(bits, dst, count) };
            return;
        }
        let mut msb = bits << (64 - count);
        let mut off = 0usize;
        while off + 16 <= count {
            // SAFETY: Caller contract & static target-feature invariants verified at entry.
            unsafe { unpack_16_u8((msb >> 48) as u16, dst.add(off)) };
            msb <<= 16;
            off += 16;
        }
        let rem = count - off;
        if rem > 0 {
            // SAFETY: Caller contract & static target-feature invariants verified at entry.
            unsafe { swar::unpack_bits_to_u8(msb >> (64 - rem), dst.add(off), rem) };
        }
    }

    #[inline]
    pub unsafe fn pack_u8_to_bits(src: *const u8, count: usize) -> u64 {
        debug_assert!(count <= 64);
        if count < 16 {
            // SAFETY: Caller contract & static target-feature invariants verified at entry.
            return unsafe { swar::pack_u8_to_bits(src, count) };
        }
        let mut acc = 0u64;
        let mut off = 0usize;
        while off + 16 <= count {
            // SAFETY: Caller contract & static target-feature invariants verified at entry.
            let chunk = unsafe { pack_16_u8(src.add(off)) };
            acc = (acc << 16) | (chunk as u64);
            off += 16;
        }
        let rem = count - off;
        if rem > 0 {
            // SAFETY: Caller contract & static target-feature invariants verified at entry.
            let tail = unsafe { swar::pack_u8_to_bits(src.add(off), rem) };
            acc = (acc << rem) | tail;
        }
        acc
    }
}

// ===========================================================================
// ARM SVE (aarch64 + sve, VL-agnostic 128b..2048b via inline asm!)
// ===========================================================================

#[cfg(all(target_arch = "aarch64", target_feature = "sve"))]
mod sve {
    static BYTE_IDX_64: [u8; 64] = [
        0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 1, 1, 1, 1,
        2, 2, 2, 2, 2, 2, 2, 2, 3, 3, 3, 3, 3, 3, 3, 3,
        4, 4, 4, 4, 4, 4, 4, 4, 5, 5, 5, 5, 5, 5, 5, 5,
        6, 6, 6, 6, 6, 6, 6, 6, 7, 7, 7, 7, 7, 7, 7, 7,
    ];
    static BIT_MASK_64: [u8; 64] = [
        0x80, 0x40, 0x20, 0x10, 0x08, 0x04, 0x02, 0x01,
        0x80, 0x40, 0x20, 0x10, 0x08, 0x04, 0x02, 0x01,
        0x80, 0x40, 0x20, 0x10, 0x08, 0x04, 0x02, 0x01,
        0x80, 0x40, 0x20, 0x10, 0x08, 0x04, 0x02, 0x01,
        0x80, 0x40, 0x20, 0x10, 0x08, 0x04, 0x02, 0x01,
        0x80, 0x40, 0x20, 0x10, 0x08, 0x04, 0x02, 0x01,
        0x80, 0x40, 0x20, 0x10, 0x08, 0x04, 0x02, 0x01,
        0x80, 0x40, 0x20, 0x10, 0x08, 0x04, 0x02, 0x01,
    ];
    static WEIGHTS_U64: [u64; 64] = {
        let mut t = [0u64; 64];
        let mut i = 0usize;
        while i < 64 {
            t[i] = 1u64 << (63 - i);
            i += 1;
        }
        t
    };

    #[inline]
    pub unsafe fn unpack_bits_to_u8(bits: u64, dst: *mut u8, count: usize) {
        debug_assert!(count <= 64);
        if count == 0 {
            return;
        }
        let be = (bits << (64 - count)).to_be_bytes();
        let mut idx = 0usize;
        // SAFETY: `target_feature = "sve"` statically enabled; `whilelt p0.b, idx, count`
        // bounds every load from `BYTE_IDX_64`/`BIT_MASK_64` and every store to `dst[0..count]`.
        // SAFETY: Caller contract & static target-feature invariants verified at entry.
        unsafe {
            core::arch::asm!(
                "ptrue p2.b, vl8",
                "ld1b z2.b, p2/z, [{be_ptr}]",
                "1:",
                "whilelt p0.b, {idx}, {cnt}",
                "b.none 2f",
                "ld1b z4.b, p0/z, [{bidx}, {idx}]",
                "ld1b z5.b, p0/z, [{bmsk}, {idx}]",
                "tbl z3.b, {{z2.b}}, z4.b",
                "and z3.d, z3.d, z5.d",
                "cmpne p1.b, p0/z, z3.b, #0",
                "mov z3.b, p1/z, #1",
                "st1b z3.b, p0, [{dst}, {idx}]",
                "incb {idx}",
                "b 1b",
                "2:",
                be_ptr = in(reg) be.as_ptr(),
                bidx = in(reg) BYTE_IDX_64.as_ptr(),
                bmsk = in(reg) BIT_MASK_64.as_ptr(),
                dst = in(reg) dst,
                cnt = in(reg) count,
                idx = inout(reg) idx,
                out("z2") _,
                out("z3") _,
                out("z4") _,
                out("z5") _,
                out("p0") _,
                out("p1") _,
                out("p2") _,
                options(nostack),
            );
        }
        let _ = idx;
    }

    #[inline]
    pub unsafe fn pack_u8_to_bits(src: *const u8, count: usize) -> u64 {
        debug_assert!(count <= 64);
        if count == 0 {
            return 0;
        }
        let mut idx = 0usize;
        let mut acc = 0u64;
        let mut tmp = 0u64;
        // SAFETY: `target_feature = "sve"` statically enabled; `whilelt p0.d, idx, count`
        // restricts `ld1b z0.d` strictly to `src[0..count]` and `ld1d` to `WEIGHTS_U64[0..count]`.
        // SAFETY: Caller contract & static target-feature invariants verified at entry.
        unsafe {
            core::arch::asm!(
                "1:",
                "whilelt p0.d, {idx}, {cnt}",
                "b.none 2f",
                "ld1b z0.d, p0/z, [{src}, {idx}]",
                "cmpne p1.d, p0/z, z0.d, #0",
                "ld1d z1.d, p1/z, [{wptr}, {idx}, lsl #3]",
                "orv d0, p1, z1.d",
                "fmov {tmp}, d0",
                "orr {acc}, {acc}, {tmp}",
                "incd {idx}",
                "b 1b",
                "2:",
                src = in(reg) src,
                wptr = in(reg) WEIGHTS_U64.as_ptr(),
                cnt = in(reg) count,
                idx = inout(reg) idx,
                acc = inout(reg) acc,
                tmp = inout(reg) tmp,
                out("z0") _,
                out("z1") _,
                out("p0") _,
                out("p1") _,
                options(nostack, readonly),
            );
        }
        let _ = (idx, tmp);
        acc >> (64 - count)
    }
}

// ===========================================================================
// Public Compile-Time Statically Dispatched Entrypoints (6-ISA)
// ===========================================================================

/// Unpacks the lowest `count` (`0..=64`) MSB-first bits of `bits` into `dst[0..count]` as
/// `0u8`/`1u8` (`bool` / 1-byte `bool` wrapper).
///
/// # Safety
/// - `count <= 64`.
/// - `dst` must be valid for `count` contiguous writable bytes (align 1).
#[inline]
pub unsafe fn unpack_bits_to_u8(bits: u64, dst: *mut u8, count: usize) {
    #[cfg(all(target_arch = "aarch64", target_feature = "sve"))]
    {
        // SAFETY: Caller contract & static target-feature invariants verified at entry.
        unsafe { sve::unpack_bits_to_u8(bits, dst, count) }
    }
    #[cfg(all(
        target_arch = "aarch64",
        target_feature = "neon",
        not(target_feature = "sve")
    ))]
    {
        // SAFETY: Caller contract & static target-feature invariants verified at entry.
        unsafe { neon::unpack_bits_to_u8(bits, dst, count) }
    }
    #[cfg(all(
        target_arch = "x86_64",
        target_feature = "avx512f",
        target_feature = "avx512bw",
        target_feature = "avx512vl"
    ))]
    {
        // SAFETY: Caller contract & static target-feature invariants verified at entry.
        unsafe { avx512::unpack_bits_to_u8(bits, dst, count) }
    }
    #[cfg(all(
        target_arch = "x86_64",
        target_feature = "avx2",
        not(all(
            target_feature = "avx512f",
            target_feature = "avx512bw",
            target_feature = "avx512vl"
        ))
    ))]
    {
        // SAFETY: Caller contract & static target-feature invariants verified at entry.
        unsafe { avx2::unpack_bits_to_u8(bits, dst, count) }
    }
    #[cfg(all(
        target_arch = "x86_64",
        target_feature = "sse4.2",
        not(target_feature = "avx2"),
        not(all(
            target_feature = "avx512f",
            target_feature = "avx512bw",
            target_feature = "avx512vl"
        ))
    ))]
    {
        // SAFETY: Caller contract & static target-feature invariants verified at entry.
        unsafe { sse42::unpack_bits_to_u8(bits, dst, count) }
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
        // SAFETY: Caller contract & static target-feature invariants verified at entry.
        unsafe { swar::unpack_bits_to_u8(bits, dst, count) }
    }
}

/// Packs `count` (`0..=64`) bytes at `src[0..count]` (`!= 0` -> `1`) into a right-aligned
/// `count`-bit MSB-first `u64`.
///
/// # Safety
/// - `count <= 64`.
/// - `src` must be valid for `count` contiguous initialized readable bytes (align 1).
#[inline]
pub unsafe fn pack_u8_to_bits(src: *const u8, count: usize) -> u64 {
    #[cfg(all(target_arch = "aarch64", target_feature = "sve"))]
    {
        // SAFETY: Caller contract & static target-feature invariants verified at entry.
        unsafe { sve::pack_u8_to_bits(src, count) }
    }
    #[cfg(all(
        target_arch = "aarch64",
        target_feature = "neon",
        not(target_feature = "sve")
    ))]
    {
        // SAFETY: Caller contract & static target-feature invariants verified at entry.
        unsafe { neon::pack_u8_to_bits(src, count) }
    }
    #[cfg(all(
        target_arch = "x86_64",
        target_feature = "avx512f",
        target_feature = "avx512bw",
        target_feature = "avx512vl"
    ))]
    {
        // SAFETY: Caller contract & static target-feature invariants verified at entry.
        unsafe { avx512::pack_u8_to_bits(src, count) }
    }
    #[cfg(all(
        target_arch = "x86_64",
        target_feature = "avx2",
        not(all(
            target_feature = "avx512f",
            target_feature = "avx512bw",
            target_feature = "avx512vl"
        ))
    ))]
    {
        // SAFETY: Caller contract & static target-feature invariants verified at entry.
        unsafe { avx2::pack_u8_to_bits(src, count) }
    }
    #[cfg(all(
        target_arch = "x86_64",
        target_feature = "sse4.2",
        not(target_feature = "avx2"),
        not(all(
            target_feature = "avx512f",
            target_feature = "avx512bw",
            target_feature = "avx512vl"
        ))
    ))]
    {
        // SAFETY: Caller contract & static target-feature invariants verified at entry.
        unsafe { sse42::pack_u8_to_bits(src, count) }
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
        // SAFETY: Caller contract & static target-feature invariants verified at entry.
        unsafe { swar::pack_u8_to_bits(src, count) }
    }
}


#[cfg(test)]
mod tests {
    use super::*;

    fn mask_count(bits: u64, count: usize) -> u64 {
        if count == 0 {
            0
        } else if count == 64 {
            bits
        } else {
            bits & ((1u64 << count) - 1)
        }
    }

    #[test]
    fn bit_bool_u8_matches_swar_all_counts() {
        let patterns = [
            0u64,
            u64::MAX,
            0xAAAA_AAAA_AAAA_AAAA,
            0x5555_5555_5555_5555,
            0xF00F_1234_5678_9ABC,
            0x8000_0000_0000_0001,
        ];
        for count in 0..=64 {
            for &pat in &patterns {
                let bits = mask_count(pat, count);
                let mut ref_buf = [0xCCu8; 72];
                let mut simd_buf = [0xCCu8; 72];
                // Test both aligned (offset 0) and unaligned (offset 3) destinations.
                for off in [0usize, 3] {
                    ref_buf.fill(0xCC);
                    simd_buf.fill(0xCC);
                    // SAFETY: Caller contract & static target-feature invariants verified at entry.
                    unsafe {
                        swar::unpack_bits_to_u8(bits, ref_buf.as_mut_ptr().add(off), count);
                        unpack_bits_to_u8(bits, simd_buf.as_mut_ptr().add(off), count);
                    }
                    assert_eq!(simd_buf, ref_buf, "unpack_u8 mismatch count={count} off={off}");
                    // Verify strictly 0 or 1 and sentinel untouched.
                    for i in 0..count {
                        let expected = ((bits >> (count - 1 - i)) & 1) as u8;
                        assert_eq!(simd_buf[off + i], expected);
                    }
                    assert_eq!(simd_buf[off + count], 0xCC);

                    // SAFETY: Caller contract & static target-feature invariants verified at entry.
                    let packed_ref = unsafe { swar::pack_u8_to_bits(ref_buf.as_ptr().add(off), count) };
                    // SAFETY: Caller contract & static target-feature invariants verified at entry.
                    let packed_simd = unsafe { pack_u8_to_bits(simd_buf.as_ptr().add(off), count) };
                    assert_eq!(packed_ref, bits, "swar pack_u8 roundtrip failed count={count}");
                    assert_eq!(packed_simd, bits, "simd pack_u8 mismatch count={count} off={off}");
                }
            }
        }
    }
}
