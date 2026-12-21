//! 1-bit bitmap <-> byte (`bool`) / 2-byte (`AsnOpt<UnitEnum>`) 6-ISA SIMD operators.
//!
//! Serves two ubiquitous 3GPP ASN.1 UPER patterns with a single unified kernel family:
//! 1. **Stride 1 B (`unpack_bits_to_u8` / `pack_u8_to_bits`)**: `SEQUENCE OF BOOLEAN` and
//!    single-`bool` wrapper `SEQUENCE`s (e.g., LTE `InterFreqBandInfo` / `InterRatBandInfo`
//!    32x32 gap matrices, X.691 §12 & §20).
//! 2. **Stride 2 B (`unpack_bits_to_opt_u8` / `pack_opt_u8_to_bits`)**: contiguous runs of
//!    `OPTIONAL` 1-variant `ENUMERATED { supported }` fields (`#[repr(u8)]`, 0 payload bits on
//!    wire), where `AsnOpt<UnitEnum>` has exact `#[repr(C)]` layout `[present: 0|1, payload: 0]`
//!    with alignment 1 (e.g., NR `PhyParametersCommon`, `BandNr`, `PhyParametersFrxDiff`,
//!    `MacParametersCommon`, X.691 §13 & §19.2).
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

    /// Unpacks the lowest `count` (`0..=64`) MSB-first bits of `bits` into `count` contiguous
    /// 2-byte `AsnOpt<UnitEnum>` slots at `dst` (`2 * count` bytes, align 1), writing
    /// `[0u8, 0u8]` for bit `0` and `[1u8, 0u8]` for bit `1`.
    ///
    /// # Safety
    /// - `count <= 64`.
    /// - `dst` must be valid for `2 * count` contiguous writable bytes (align 1).
    #[inline]
    pub unsafe fn unpack_bits_to_opt_u8(bits: u64, dst: *mut u8, count: usize) {
        debug_assert!(count <= 64);
        if count == 0 {
            return;
        }
        let mut msb = bits << (64 - count);
        let mut off = 0usize;
        while off + 4 <= count {
            let nib = msb >> 60;
            msb <<= 4;
            let rep = nib.wrapping_mul(0x0001_0001_0001_0001u64);
            let masked = rep & 0x0001_0002_0004_0008u64;
            let ones = (masked.wrapping_add(0x007F_007E_007C_0078u64) & 0x0080_0080_0080_0080u64) >> 7;
            // SAFETY: `off + 4 <= count` -> `2 * off + 8 <= 2 * count`.
            // In little-endian, each `u16` lane `0x0000`/`0x0001` stores `[0|1, 0]`.
            // SAFETY: Caller contract & static target-feature invariants verified at entry.
            unsafe {
                dst.add(off * 2).cast::<u64>().write_unaligned(ones.to_le());
            }
            off += 4;
        }
        while off < count {
            let bit = (msb >> 63) as u8;
            msb <<= 1;
            // SAFETY: `2 * off + 2 <= 2 * count`.
            unsafe {
                dst.add(off * 2).write(bit);
                dst.add(off * 2 + 1).write(0u8);
            }
            off += 1;
        }
    }

    /// Packs `count` (`0..=64`) contiguous 2-byte `AsnOpt<UnitEnum>` slots at `src` (`2 * count`
    /// bytes, align 1) into a right-aligned `count`-bit MSB-first `u64`, inspecting **only** the
    /// even `present` bytes (`src[2 * i] != 0`) and never reading odd `MaybeUninit` payload bytes.
    ///
    /// # Safety
    /// - `count <= 64`.
    /// - For every `i in 0..count`, `src.add(2 * i)` must point to an initialized readable `u8`.
    #[inline]
    pub unsafe fn pack_opt_u8_to_bits(src: *const u8, count: usize) -> u64 {
        debug_assert!(count <= 64);
        if count == 0 {
            return 0;
        }
        let mut acc = 0u64;
        let mut i = 0usize;
        while i + 4 <= count {
            // Read only even `present` bytes individually so uninitialized odd `MaybeUninit`
            // payload bytes in user-constructed `AsnOpt::none()` are never read under MIRI.
            // SAFETY: `i + 4 <= count`, so even offsets `2*i .. 2*i+6` are initialized `present` bytes.
            let (p0, p1, p2, p3) = unsafe {
                (
                    (*src.add(i * 2) != 0) as u64,
                    (*src.add(i * 2 + 2) != 0) as u64,
                    (*src.add(i * 2 + 4) != 0) as u64,
                    (*src.add(i * 2 + 6) != 0) as u64,
                )
            };
            acc = (acc << 4) | (p0 << 3) | (p1 << 2) | (p2 << 1) | p3;
            i += 4;
        }
        while i < count {
            // SAFETY: `i < count`, so `src.add(2 * i)` is an initialized `present` byte.
            let p = unsafe { (*src.add(i * 2) != 0) as u64 };
            acc = (acc << 1) | p;
            i += 1;
        }
        acc
    }

    /// Returns `true` if any of `count` (`0..=64`) contiguous 2-byte `AsnOpt<UnitEnum>` slots at
    /// `src` has a non-zero even `present` byte (reading ONLY even bytes for MIRI safety).
    ///
    /// # Safety
    /// - `count <= 64`.
    /// - `src` must be valid for `2 * count` bytes with every even `present` byte initialized.
    #[inline(always)]
    pub unsafe fn any_opt_u8_present(src: *const u8, count: usize) -> bool {
        debug_assert!(count <= 64);
        let mut i = 0usize;
        while i + 4 <= count {
            // Read only even `present` bytes individually so uninitialized odd `MaybeUninit`
            // payload bytes in user-constructed `AsnOpt::none()` are never read under MIRI.
            // SAFETY: `i + 4 <= count`, so even offsets `2*i .. 2*i+6` are initialized `present` bytes.
            let any4 = unsafe {
                *src.add(i * 2) | *src.add(i * 2 + 2) | *src.add(i * 2 + 4) | *src.add(i * 2 + 6)
            };
            if any4 != 0 {
                return true;
            }
            i += 4;
        }
        while i < count {
            // SAFETY: `i < count`, so `src.add(2 * i)` is an initialized `present` byte.
            if unsafe { *src.add(i * 2) != 0 } {
                return true;
            }
            i += 1;
        }
        false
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
        _mm512_mask_storeu_epi8, _mm512_mask_storeu_epi16, _mm512_maskz_loadu_epi8,
        _mm512_maskz_loadu_epi16, _mm512_maskz_set1_epi8, _mm512_maskz_set1_epi16,
        _mm512_set1_epi16, _mm512_test_epi8_mask, _mm512_test_epi16_mask,
    };

    #[inline(always)]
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

    #[inline(always)]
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

    #[inline(always)]
    pub unsafe fn unpack_bits_to_opt_u8(bits: u64, dst: *mut u8, count: usize) {
        debug_assert!(count <= 64);
        if count == 0 {
            return;
        }
        let msb = bits << (64 - count);
        let lo_cnt = count.min(32);
        let active_lo: u32 = if lo_cnt == 32 { u32::MAX } else { (1u32 << lo_cnt) - 1 };
        let k_lo = ((msb >> 32) as u32).reverse_bits();
        // SAFETY: AVX-512F/BW/VL statically enabled; `active_lo` restricts store to `2 * lo_cnt` bytes.
        unsafe {
            let v_lo = _mm512_maskz_set1_epi16(k_lo, 1);
            _mm512_mask_storeu_epi16(dst.cast(), active_lo, v_lo);
        }
        if count > 32 {
            let hi_cnt = count - 32;
            let active_hi: u32 = if hi_cnt == 32 { u32::MAX } else { (1u32 << hi_cnt) - 1 };
            let k_hi = (msb as u32).reverse_bits();
            // SAFETY: `count > 32`, `active_hi` restricts store to `dst[64..2*count]`.
            unsafe {
                let v_hi = _mm512_maskz_set1_epi16(k_hi, 1);
                _mm512_mask_storeu_epi16(dst.add(64).cast(), active_hi, v_hi);
            }
        }
    }

    #[inline(always)]
    pub unsafe fn pack_opt_u8_to_bits(src: *const u8, count: usize) -> u64 {
        debug_assert!(count <= 64);
        if count == 0 {
            return 0;
        }
        let lo_cnt = count.min(32);
        let active_lo: u32 = if lo_cnt == 32 { u32::MAX } else { (1u32 << lo_cnt) - 1 };
        // SAFETY: AVX-512F/BW/VL statically enabled; `0x00FF` tests only even `present` bytes.
        let lo_bits = unsafe {
            let low_mask = _mm512_set1_epi16(0x00FF);
            let v_lo = _mm512_maskz_loadu_epi16(active_lo, src.cast());
            let m_lo = _mm512_test_epi16_mask(v_lo, low_mask);
            (m_lo.reverse_bits() >> (32 - lo_cnt)) as u64
        };
        if count <= 32 {
            return lo_bits;
        }
        let hi_cnt = count - 32;
        let active_hi: u32 = if hi_cnt == 32 { u32::MAX } else { (1u32 << hi_cnt) - 1 };
        // SAFETY: `count > 32`; `active_hi` restricts load to `src[64..2*count]`.
        let hi_bits = unsafe {
            let low_mask = _mm512_set1_epi16(0x00FF);
            let v_hi = _mm512_maskz_loadu_epi16(active_hi, src.add(64).cast());
            let m_hi = _mm512_test_epi16_mask(v_hi, low_mask);
            (m_hi.reverse_bits() >> (32 - hi_cnt)) as u64
        };
        (lo_bits << hi_cnt) | hi_bits
    }

    #[inline(always)]
    pub unsafe fn any_opt_u8_present(src: *const u8, count: usize) -> bool {
        debug_assert!(count <= 64);
        if count == 0 {
            return false;
        }
        let lo_cnt = count.min(32);
        let active_lo: u32 = if lo_cnt == 32 { u32::MAX } else { (1u32 << lo_cnt) - 1 };
        // SAFETY: AVX-512F/BW/VL statically enabled; `0x00FF` tests only even `present` bytes.
        let lo_any = unsafe {
            let low_mask = _mm512_set1_epi16(0x00FF);
            let v_lo = _mm512_maskz_loadu_epi16(active_lo, src.cast());
            _mm512_test_epi16_mask(v_lo, low_mask) != 0
        };
        if lo_any || count <= 32 {
            return lo_any;
        }
        let hi_cnt = count - 32;
        let active_hi: u32 = if hi_cnt == 32 { u32::MAX } else { (1u32 << hi_cnt) - 1 };
        // SAFETY: `count > 32`; `active_hi` restricts load to `src[64..2*count]`.
        unsafe {
            let low_mask = _mm512_set1_epi16(0x00FF);
            let v_hi = _mm512_maskz_loadu_epi16(active_hi, src.add(64).cast());
            _mm512_test_epi16_mask(v_hi, low_mask) != 0
        }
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
        __m128i, __m256i, _mm_and_si128, _mm_cmpeq_epi8, _mm_cmpeq_epi16, _mm_loadl_epi64,
        _mm_loadu_si128, _mm_movemask_epi8, _mm_set1_epi8, _mm_set1_epi16, _mm_setr_epi8,
        _mm_setzero_si128, _mm_shuffle_epi8, _mm_storel_epi64, _mm_storeu_si128, _mm_testz_si128,
        _mm256_and_si256, _mm256_cmpeq_epi8, _mm256_cmpeq_epi16, _mm256_loadu_si256,
        _mm256_movemask_epi8, _mm256_set1_epi8, _mm256_set1_epi16, _mm256_set1_epi32,
        _mm256_setr_epi8, _mm256_setzero_si256, _mm256_shuffle_epi8, _mm256_storeu_si256,
        _mm256_testz_si256,
    };

    #[inline(always)]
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

    #[inline(always)]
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

    #[inline(always)]
    unsafe fn unpack_16_opt_u8(bits16: u16, dst: *mut u8) {
        // SAFETY: Caller guarantees AVX2 enabled and `dst` valid for 32 writable bytes.
        unsafe {
            let v = _mm256_set1_epi16(bits16.swap_bytes() as i16);
            // Low byte of each u16 selects byte 0 (lane 0) or byte 1 (lane 1); high byte is zeroed (-1).
            let shuf = _mm256_setr_epi8(
                0, -1, 0, -1, 0, -1, 0, -1, 0, -1, 0, -1, 0, -1, 0, -1,
                1, -1, 1, -1, 1, -1, 1, -1, 1, -1, 1, -1, 1, -1, 1, -1,
            );
            let bit_mask = _mm256_setr_epi8(
                -128, 0, 64, 0, 32, 0, 16, 0, 8, 0, 4, 0, 2, 0, 1, 0,
                -128, 0, 64, 0, 32, 0, 16, 0, 8, 0, 4, 0, 2, 0, 1, 0,
            );
            let masked = _mm256_and_si256(_mm256_shuffle_epi8(v, shuf), bit_mask);
            let eq = _mm256_cmpeq_epi16(masked, bit_mask);
            let ones = _mm256_and_si256(eq, _mm256_set1_epi16(1));
            _mm256_storeu_si256(dst.cast::<__m256i>(), ones);
        }
    }

    #[inline(always)]
    unsafe fn unpack_8_opt_u8(bits8: u8, dst: *mut u8) {
        // SAFETY: Caller guarantees AVX2 enabled and `dst` valid for 16 writable bytes.
        unsafe {
            let v = _mm_set1_epi8(bits8 as i8);
            let shuf = _mm_setr_epi8(0, -1, 0, -1, 0, -1, 0, -1, 0, -1, 0, -1, 0, -1, 0, -1);
            let bit_mask = _mm_setr_epi8(-128, 0, 64, 0, 32, 0, 16, 0, 8, 0, 4, 0, 2, 0, 1, 0);
            let masked = _mm_and_si128(_mm_shuffle_epi8(v, shuf), bit_mask);
            let eq = _mm_cmpeq_epi16(masked, bit_mask);
            let ones = _mm_and_si128(eq, _mm_set1_epi16(1));
            _mm_storeu_si128(dst.cast::<__m128i>(), ones);
        }
    }

    #[inline(always)]
    unsafe fn unpack_4_opt_u8(bits4: u8, dst: *mut u8) {
        // SAFETY: Caller guarantees AVX2 enabled and `dst` valid for 8 writable bytes.
        unsafe {
            let v = _mm_set1_epi8(bits4 as i8);
            let shuf = _mm_setr_epi8(0, -1, 0, -1, 0, -1, 0, -1, -1, -1, -1, -1, -1, -1, -1, -1);
            let bit_mask = _mm_setr_epi8(8, 0, 4, 0, 2, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0);
            let masked = _mm_and_si128(_mm_shuffle_epi8(v, shuf), bit_mask);
            let eq = _mm_cmpeq_epi16(masked, bit_mask);
            let ones = _mm_and_si128(eq, _mm_set1_epi16(1));
            _mm_storel_epi64(dst.cast::<__m128i>(), ones);
        }
    }

    #[inline(always)]
    unsafe fn pack_16_opt_u8(src: *const u8) -> u16 {
        // SAFETY: Caller guarantees AVX2 enabled and `src` valid for 32 readable bytes.
        // Shuffle extracts ONLY even `present` bytes in reversed order inside each 128-bit lane,
        // zeroing upper 8 bytes of each lane and completely ignoring odd payload bytes.
        unsafe {
            let v = _mm256_loadu_si256(src.cast::<__m256i>());
            let shuf = _mm256_setr_epi8(
                14, 12, 10, 8, 6, 4, 2, 0, -1, -1, -1, -1, -1, -1, -1, -1,
                14, 12, 10, 8, 6, 4, 2, 0, -1, -1, -1, -1, -1, -1, -1, -1,
            );
            let evens = _mm256_shuffle_epi8(v, shuf);
            let is_zero = _mm256_cmpeq_epi8(evens, _mm256_setzero_si256());
            let raw = !(_mm256_movemask_epi8(is_zero) as u32);
            (((raw & 0xFF) << 8) | ((raw >> 16) & 0xFF)) as u16
        }
    }

    #[inline(always)]
    unsafe fn pack_8_opt_u8(src: *const u8) -> u8 {
        // SAFETY: Caller guarantees AVX2 enabled and `src` valid for 16 readable bytes.
        unsafe {
            let v = _mm_loadu_si128(src.cast::<__m128i>());
            let shuf = _mm_setr_epi8(14, 12, 10, 8, 6, 4, 2, 0, -1, -1, -1, -1, -1, -1, -1, -1);
            let evens = _mm_shuffle_epi8(v, shuf);
            let is_zero = _mm_cmpeq_epi8(evens, _mm_setzero_si128());
            (!(_mm_movemask_epi8(is_zero) as u16) & 0xFF) as u8
        }
    }

    #[inline(always)]
    unsafe fn pack_4_opt_u8(src: *const u8) -> u8 {
        // SAFETY: Caller guarantees AVX2 enabled and `src` valid for 8 readable bytes.
        unsafe {
            let v = _mm_loadl_epi64(src.cast::<__m128i>());
            let shuf = _mm_setr_epi8(6, 4, 2, 0, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1);
            let evens = _mm_shuffle_epi8(v, shuf);
            let is_zero = _mm_cmpeq_epi8(evens, _mm_setzero_si128());
            (!(_mm_movemask_epi8(is_zero) as u16) & 0x0F) as u8
        }
    }

    #[inline(always)]
    pub unsafe fn unpack_bits_to_u8(bits: u64, dst: *mut u8, count: usize) {
        debug_assert!(count <= 64);
        // On x86_64, 64-bit integer SWAR handles 8B/iter with zero GPR<->XMM latency, beating a
        // 16B XMM + 8B SWAR split for 16..31-byte runs (such as LTE's 24-band boolean matrix).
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

    #[inline(always)]
    pub unsafe fn pack_u8_to_bits(src: *const u8, count: usize) -> u64 {
        debug_assert!(count <= 64);
        // Same as `unpack_bits_to_u8`: keep 16..31-byte runs on 64-bit SWAR (3x8B = 12 ALU ops,
        // no `vpmovmskb`/XMM split) and use 256-bit YMM for `count >= 32`.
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

    #[inline(always)]
    pub unsafe fn unpack_bits_to_opt_u8(bits: u64, dst: *mut u8, count: usize) {
        debug_assert!(count <= 64);
        if count < 4 {
            // SAFETY: Caller contract forwarded to SWAR.
            unsafe { swar::unpack_bits_to_opt_u8(bits, dst, count) };
            return;
        }
        let mut msb = bits << (64 - count);
        let mut off = 0usize;
        while off + 16 <= count {
            // SAFETY: `2 * (off + 16) <= 2 * count`.
            unsafe { unpack_16_opt_u8((msb >> 48) as u16, dst.add(off * 2)) };
            msb <<= 16;
            off += 16;
        }
        if off + 8 <= count {
            // SAFETY: `2 * (off + 8) <= 2 * count`.
            unsafe { unpack_8_opt_u8((msb >> 56) as u8, dst.add(off * 2)) };
            msb <<= 8;
            off += 8;
        }
        if off + 4 <= count {
            // SAFETY: `2 * (off + 4) <= 2 * count`.
            unsafe { unpack_4_opt_u8((msb >> 60) as u8, dst.add(off * 2)) };
            msb <<= 4;
            off += 4;
        }
        let rem = count - off;
        if rem > 0 {
            // SAFETY: `off + rem == count`.
            unsafe { swar::unpack_bits_to_opt_u8(msb >> (64 - rem), dst.add(off * 2), rem) };
        }
    }

    #[inline(always)]
    pub unsafe fn pack_opt_u8_to_bits(src: *const u8, count: usize) -> u64 {
        debug_assert!(count <= 64);
        if count < 4 {
            // SAFETY: Caller contract forwarded to SWAR.
            return unsafe { swar::pack_opt_u8_to_bits(src, count) };
        }
        let mut acc = 0u64;
        let mut off = 0usize;
        while off + 16 <= count {
            // SAFETY: `2 * (off + 16) <= 2 * count`.
            let chunk = unsafe { pack_16_opt_u8(src.add(off * 2)) };
            acc = (acc << 16) | (chunk as u64);
            off += 16;
        }
        if off + 8 <= count {
            // SAFETY: `2 * (off + 8) <= 2 * count`.
            let chunk = unsafe { pack_8_opt_u8(src.add(off * 2)) };
            acc = (acc << 8) | (chunk as u64);
            off += 8;
        }
        if off + 4 <= count {
            // SAFETY: `2 * (off + 4) <= 2 * count`.
            let chunk = unsafe { pack_4_opt_u8(src.add(off * 2)) };
            acc = (acc << 4) | (chunk as u64);
            off += 4;
        }
        let rem = count - off;
        if rem > 0 {
            // SAFETY: `off + rem == count`.
            let tail = unsafe { swar::pack_opt_u8_to_bits(src.add(off * 2), rem) };
            acc = (acc << rem) | tail;
        }
        acc
    }

    #[inline(always)]
    pub unsafe fn any_opt_u8_present(src: *const u8, count: usize) -> bool {
        debug_assert!(count <= 64);
        let mut off = 0usize;
        if count >= 16 {
            // SAFETY: AVX2 statically enabled; `0x00FF` masks only even `present` bytes.
            let mask256 = unsafe { _mm256_set1_epi16(0x00FF) };
            while off + 16 <= count {
                // SAFETY: `2 * (off + 16) <= 2 * count`.
                let nz = unsafe {
                    let v = _mm256_loadu_si256(src.add(off * 2).cast::<__m256i>());
                    _mm256_testz_si256(v, mask256) == 0
                };
                if nz {
                    return true;
                }
                off += 16;
            }
        }
        if off + 8 <= count {
            // SAFETY: AVX2 statically enabled; `2 * (off + 8) <= 2 * count`.
            let nz = unsafe {
                let mask128 = _mm_set1_epi16(0x00FF);
                let v = _mm_loadu_si128(src.add(off * 2).cast::<__m128i>());
                _mm_testz_si128(v, mask128) == 0
            };
            if nz {
                return true;
            }
            off += 8;
        }
        if off + 4 <= count {
            // SAFETY: AVX2 statically enabled; `_mm_loadl_epi64` reads 8 bytes and zeroes upper 8.
            let nz = unsafe {
                let mask128 = _mm_set1_epi16(0x00FF);
                let v = _mm_loadl_epi64(src.add(off * 2).cast::<__m128i>());
                _mm_testz_si128(v, mask128) == 0
            };
            if nz {
                return true;
            }
            off += 4;
        }
        while off < count {
            // SAFETY: `off < count`.
            if unsafe { *src.add(off * 2) != 0 } {
                return true;
            }
            off += 1;
        }
        false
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
        __m128i, _mm_and_si128, _mm_cmpeq_epi8, _mm_cmpeq_epi16, _mm_loadl_epi64, _mm_loadu_si128,
        _mm_movemask_epi8, _mm_set1_epi8, _mm_set1_epi16, _mm_setr_epi8, _mm_setzero_si128,
        _mm_shuffle_epi8, _mm_storel_epi64, _mm_storeu_si128, _mm_testz_si128,
    };

    #[inline(always)]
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

    #[inline(always)]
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

    #[inline(always)]
    unsafe fn unpack_8_opt_u8(bits8: u8, dst: *mut u8) {
        // SAFETY: Caller guarantees SSE4.2 enabled and `dst` valid for 16 writable bytes.
        unsafe {
            let v = _mm_set1_epi8(bits8 as i8);
            let shuf = _mm_setr_epi8(0, -1, 0, -1, 0, -1, 0, -1, 0, -1, 0, -1, 0, -1, 0, -1);
            let bit_mask = _mm_setr_epi8(-128, 0, 64, 0, 32, 0, 16, 0, 8, 0, 4, 0, 2, 0, 1, 0);
            let masked = _mm_and_si128(_mm_shuffle_epi8(v, shuf), bit_mask);
            let eq = _mm_cmpeq_epi16(masked, bit_mask);
            let ones = _mm_and_si128(eq, _mm_set1_epi16(1));
            _mm_storeu_si128(dst.cast::<__m128i>(), ones);
        }
    }

    #[inline(always)]
    unsafe fn unpack_4_opt_u8(bits4: u8, dst: *mut u8) {
        // SAFETY: Caller guarantees SSE4.2 enabled and `dst` valid for 8 writable bytes.
        unsafe {
            let v = _mm_set1_epi8(bits4 as i8);
            let shuf = _mm_setr_epi8(0, -1, 0, -1, 0, -1, 0, -1, -1, -1, -1, -1, -1, -1, -1, -1);
            let bit_mask = _mm_setr_epi8(8, 0, 4, 0, 2, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0);
            let masked = _mm_and_si128(_mm_shuffle_epi8(v, shuf), bit_mask);
            let eq = _mm_cmpeq_epi16(masked, bit_mask);
            let ones = _mm_and_si128(eq, _mm_set1_epi16(1));
            _mm_storel_epi64(dst.cast::<__m128i>(), ones);
        }
    }

    #[inline(always)]
    unsafe fn pack_8_opt_u8(src: *const u8) -> u8 {
        // SAFETY: Caller guarantees SSE4.2 enabled and `src` valid for 16 readable bytes.
        unsafe {
            let v = _mm_loadu_si128(src.cast::<__m128i>());
            let shuf = _mm_setr_epi8(14, 12, 10, 8, 6, 4, 2, 0, -1, -1, -1, -1, -1, -1, -1, -1);
            let evens = _mm_shuffle_epi8(v, shuf);
            let is_zero = _mm_cmpeq_epi8(evens, _mm_setzero_si128());
            (!(_mm_movemask_epi8(is_zero) as u16) & 0xFF) as u8
        }
    }

    #[inline(always)]
    unsafe fn pack_4_opt_u8(src: *const u8) -> u8 {
        // SAFETY: Caller guarantees SSE4.2 enabled and `src` valid for 8 readable bytes.
        unsafe {
            let v = _mm_loadl_epi64(src.cast::<__m128i>());
            let shuf = _mm_setr_epi8(6, 4, 2, 0, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1);
            let evens = _mm_shuffle_epi8(v, shuf);
            let is_zero = _mm_cmpeq_epi8(evens, _mm_setzero_si128());
            (!(_mm_movemask_epi8(is_zero) as u16) & 0x0F) as u8
        }
    }

    #[inline(always)]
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

    #[inline(always)]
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

    #[inline(always)]
    pub unsafe fn unpack_bits_to_opt_u8(bits: u64, dst: *mut u8, count: usize) {
        debug_assert!(count <= 64);
        if count < 4 {
            // SAFETY: Caller contract & static target-feature invariants verified at entry.
            unsafe { swar::unpack_bits_to_opt_u8(bits, dst, count) };
            return;
        }
        let mut msb = bits << (64 - count);
        let mut off = 0usize;
        while off + 8 <= count {
            // SAFETY: Caller contract & static target-feature invariants verified at entry.
            unsafe { unpack_8_opt_u8((msb >> 56) as u8, dst.add(off * 2)) };
            msb <<= 8;
            off += 8;
        }
        if off + 4 <= count {
            // SAFETY: `2 * (off + 4) <= 2 * count`.
            unsafe { unpack_4_opt_u8((msb >> 60) as u8, dst.add(off * 2)) };
            msb <<= 4;
            off += 4;
        }
        let rem = count - off;
        if rem > 0 {
            // SAFETY: Caller contract & static target-feature invariants verified at entry.
            unsafe { swar::unpack_bits_to_opt_u8(msb >> (64 - rem), dst.add(off * 2), rem) };
        }
    }

    #[inline(always)]
    pub unsafe fn pack_opt_u8_to_bits(src: *const u8, count: usize) -> u64 {
        debug_assert!(count <= 64);
        if count < 4 {
            // SAFETY: Caller contract & static target-feature invariants verified at entry.
            return unsafe { swar::pack_opt_u8_to_bits(src, count) };
        }
        let mut acc = 0u64;
        let mut off = 0usize;
        while off + 8 <= count {
            // SAFETY: Caller contract & static target-feature invariants verified at entry.
            let chunk = unsafe { pack_8_opt_u8(src.add(off * 2)) };
            acc = (acc << 8) | (chunk as u64);
            off += 8;
        }
        if off + 4 <= count {
            // SAFETY: `2 * (off + 4) <= 2 * count`.
            let chunk = unsafe { pack_4_opt_u8(src.add(off * 2)) };
            acc = (acc << 4) | (chunk as u64);
            off += 4;
        }
        let rem = count - off;
        if rem > 0 {
            // SAFETY: Caller contract & static target-feature invariants verified at entry.
            let tail = unsafe { swar::pack_opt_u8_to_bits(src.add(off * 2), rem) };
            acc = (acc << rem) | tail;
        }
        acc
    }

    #[inline(always)]
    pub unsafe fn any_opt_u8_present(src: *const u8, count: usize) -> bool {
        debug_assert!(count <= 64);
        let mut off = 0usize;
        // SAFETY: SSE4.2 statically enabled; `0x00FF` masks only even `present` bytes.
        let mask128 = unsafe { _mm_set1_epi16(0x00FF) };
        while off + 8 <= count {
            // SAFETY: `2 * (off + 8) <= 2 * count`.
            let nz = unsafe {
                let v = _mm_loadu_si128(src.add(off * 2).cast::<__m128i>());
                _mm_testz_si128(v, mask128) == 0
            };
            if nz {
                return true;
            }
            off += 8;
        }
        if off + 4 <= count {
            // SAFETY: `_mm_loadl_epi64` reads 8 bytes and zeroes upper 8.
            let nz = unsafe {
                let v = _mm_loadl_epi64(src.add(off * 2).cast::<__m128i>());
                _mm_testz_si128(v, mask128) == 0
            };
            if nz {
                return true;
            }
            off += 4;
        }
        while off < count {
            // SAFETY: `off < count`.
            if unsafe { *src.add(off * 2) != 0 } {
                return true;
            }
            off += 1;
        }
        false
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
        vaddv_u8, vaddv_u16, vand_u8, vand_u16, vandq_u8, vandq_u16, vcombine_u8, vdup_n_u8,
        vdup_n_u16, vdupq_n_u8, vdupq_n_u16, vget_high_u8, vget_low_u8, vld1_u8, vld1_u16,
        vld1q_u8, vld1q_u16, vmaxv_u16, vmaxvq_u16, vreinterpret_u8_u16, vreinterpret_u16_u8,
        vreinterpretq_u8_u16, vreinterpretq_u16_u8, vst1_u8, vst1q_u8, vtst_u8, vtst_u16, vtstq_u8,
        vtstq_u16, vuzp1_u8,
    };

    static BIT_MASK_16: [u8; 16] = [
        0x80, 0x40, 0x20, 0x10, 0x08, 0x04, 0x02, 0x01,
        0x80, 0x40, 0x20, 0x10, 0x08, 0x04, 0x02, 0x01,
    ];
    static BIT_MASK_8_U16: [u16; 8] = [0x80, 0x40, 0x20, 0x10, 0x08, 0x04, 0x02, 0x01];
    static BIT_MASK_4_U16: [u16; 4] = [0x08, 0x04, 0x02, 0x01];

    #[inline(always)]
    unsafe fn unpack_16_u8(bits16: u16, dst: *mut u8) {
        // SAFETY: NEON statically enabled; `dst` valid for 16 writable bytes.
        unsafe {
            let v = vcombine_u8(vdup_n_u8((bits16 >> 8) as u8), vdup_n_u8(bits16 as u8));
            let mask = vld1q_u8(BIT_MASK_16.as_ptr());
            let ones = vandq_u8(vtstq_u8(v, mask), vdupq_n_u8(1));
            vst1q_u8(dst, ones);
        }
    }

    #[inline(always)]
    unsafe fn unpack_8_u8(bits8: u8, dst: *mut u8) {
        // SAFETY: NEON statically enabled; `dst` valid for 8 writable bytes (64-bit D-reg).
        unsafe {
            let v = vdup_n_u8(bits8);
            let mask = vld1_u8(BIT_MASK_16.as_ptr());
            let ones = vand_u8(vtst_u8(v, mask), vdup_n_u8(1));
            vst1_u8(dst, ones);
        }
    }

    #[inline(always)]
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

    #[inline(always)]
    unsafe fn pack_8_u8(src: *const u8) -> u8 {
        // SAFETY: NEON statically enabled; `src` valid for 8 readable bytes (64-bit D-reg).
        unsafe {
            let v = vld1_u8(src);
            let nz = vtst_u8(v, v);
            let weighted = vand_u8(nz, vld1_u8(BIT_MASK_16.as_ptr()));
            vaddv_u8(weighted)
        }
    }

    #[inline(always)]
    unsafe fn unpack_8_opt_u8(bits8: u8, dst: *mut u8) {
        // SAFETY: NEON statically enabled; `dst` valid for 16 writable bytes (unaligned-safe via vst1q_u8).
        unsafe {
            let v = vdupq_n_u16(bits8 as u16);
            let mask = vld1q_u16(BIT_MASK_8_U16.as_ptr());
            let ones = vandq_u16(vtstq_u16(v, mask), vdupq_n_u16(1));
            vst1q_u8(dst, vreinterpretq_u8_u16(ones));
        }
    }

    #[inline(always)]
    unsafe fn unpack_4_opt_u8(bits4: u8, dst: *mut u8) {
        // SAFETY: NEON statically enabled; `dst` valid for 8 writable bytes (64-bit D-reg, align-1 safe).
        unsafe {
            let v = vdup_n_u16(bits4 as u16);
            let mask = vld1_u16(BIT_MASK_4_U16.as_ptr());
            let ones = vand_u16(vtst_u16(v, mask), vdup_n_u16(1));
            vst1_u8(dst, vreinterpret_u8_u16(ones));
        }
    }

    #[inline(always)]
    unsafe fn pack_8_opt_u8(src: *const u8) -> u8 {
        // SAFETY: NEON statically enabled; `vuzp1_u8` selects ONLY even `present` bytes.
        unsafe {
            let raw = vld1q_u8(src);
            let evens = vuzp1_u8(vget_low_u8(raw), vget_high_u8(raw));
            let nz = vtst_u8(evens, evens);
            let weighted = vand_u8(nz, vld1_u8(BIT_MASK_16.as_ptr()));
            vaddv_u8(weighted)
        }
    }

    #[inline(always)]
    unsafe fn pack_4_opt_u8(src: *const u8) -> u8 {
        // SAFETY: NEON statically enabled; `vld1_u8` is align-1 safe and `0x00FF` tests ONLY even bytes.
        unsafe {
            let raw = vreinterpret_u16_u8(vld1_u8(src));
            let nz = vtst_u16(raw, vdup_n_u16(0x00FF));
            let weighted = vand_u16(nz, vld1_u16(BIT_MASK_4_U16.as_ptr()));
            vaddv_u16(weighted) as u8
        }
    }

    #[inline(always)]
    pub unsafe fn unpack_bits_to_u8(bits: u64, dst: *mut u8, count: usize) {
        debug_assert!(count <= 64);
        if count < 8 {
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
        if off + 8 <= count {
            // SAFETY: `off + 8 <= count`.
            unsafe { unpack_8_u8((msb >> 56) as u8, dst.add(off)) };
            msb <<= 8;
            off += 8;
        }
        let rem = count - off;
        if rem > 0 {
            // SAFETY: Caller contract & static target-feature invariants verified at entry.
            unsafe { swar::unpack_bits_to_u8(msb >> (64 - rem), dst.add(off), rem) };
        }
    }

    #[inline(always)]
    pub unsafe fn pack_u8_to_bits(src: *const u8, count: usize) -> u64 {
        debug_assert!(count <= 64);
        if count < 8 {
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
        if off + 8 <= count {
            // SAFETY: `off + 8 <= count`.
            let chunk = unsafe { pack_8_u8(src.add(off)) };
            acc = (acc << 8) | (chunk as u64);
            off += 8;
        }
        let rem = count - off;
        if rem > 0 {
            // SAFETY: Caller contract & static target-feature invariants verified at entry.
            let tail = unsafe { swar::pack_u8_to_bits(src.add(off), rem) };
            acc = (acc << rem) | tail;
        }
        acc
    }

    #[inline(always)]
    pub unsafe fn unpack_bits_to_opt_u8(bits: u64, dst: *mut u8, count: usize) {
        debug_assert!(count <= 64);
        if count < 4 {
            // SAFETY: Caller contract & static target-feature invariants verified at entry.
            unsafe { swar::unpack_bits_to_opt_u8(bits, dst, count) };
            return;
        }
        let mut msb = bits << (64 - count);
        let mut off = 0usize;
        while off + 8 <= count {
            // SAFETY: Caller contract & static target-feature invariants verified at entry.
            unsafe { unpack_8_opt_u8((msb >> 56) as u8, dst.add(off * 2)) };
            msb <<= 8;
            off += 8;
        }
        if off + 4 <= count {
            // SAFETY: `2 * (off + 4) <= 2 * count`.
            unsafe { unpack_4_opt_u8((msb >> 60) as u8, dst.add(off * 2)) };
            msb <<= 4;
            off += 4;
        }
        let rem = count - off;
        if rem > 0 {
            // SAFETY: Caller contract & static target-feature invariants verified at entry.
            unsafe { swar::unpack_bits_to_opt_u8(msb >> (64 - rem), dst.add(off * 2), rem) };
        }
    }

    #[inline(always)]
    pub unsafe fn pack_opt_u8_to_bits(src: *const u8, count: usize) -> u64 {
        debug_assert!(count <= 64);
        if count < 4 {
            // SAFETY: Caller contract & static target-feature invariants verified at entry.
            return unsafe { swar::pack_opt_u8_to_bits(src, count) };
        }
        let mut acc = 0u64;
        let mut off = 0usize;
        while off + 8 <= count {
            // SAFETY: Caller contract & static target-feature invariants verified at entry.
            let chunk = unsafe { pack_8_opt_u8(src.add(off * 2)) };
            acc = (acc << 8) | (chunk as u64);
            off += 8;
        }
        if off + 4 <= count {
            // SAFETY: `2 * (off + 4) <= 2 * count`.
            let chunk = unsafe { pack_4_opt_u8(src.add(off * 2)) };
            acc = (acc << 4) | (chunk as u64);
            off += 4;
        }
        let rem = count - off;
        if rem > 0 {
            // SAFETY: Caller contract & static target-feature invariants verified at entry.
            let tail = unsafe { swar::pack_opt_u8_to_bits(src.add(off * 2), rem) };
            acc = (acc << rem) | tail;
        }
        acc
    }

    #[inline(always)]
    pub unsafe fn any_opt_u8_present(src: *const u8, count: usize) -> bool {
        debug_assert!(count <= 64);
        let mut off = 0usize;
        if count >= 8 {
            // SAFETY: NEON statically enabled; `0x00FF` masks only even `present` bytes.
            let mask_q = unsafe { vdupq_n_u16(0x00FF) };
            while off + 8 <= count {
                // SAFETY: `2 * (off + 8) <= 2 * count`; `vld1q_u8` is align-1 safe.
                let nz = unsafe {
                    let v = vreinterpretq_u16_u8(vld1q_u8(src.add(off * 2)));
                    vmaxvq_u16(vandq_u16(v, mask_q)) != 0
                };
                if nz {
                    return true;
                }
                off += 8;
            }
        }
        if off + 4 <= count {
            // SAFETY: `2 * (off + 4) <= 2 * count`; `vld1_u8` is align-1 safe (64-bit D-reg).
            let nz = unsafe {
                let v = vreinterpret_u16_u8(vld1_u8(src.add(off * 2)));
                vmaxv_u16(vand_u16(v, vdup_n_u16(0x00FF))) != 0
            };
            if nz {
                return true;
            }
            off += 4;
        }
        while off < count {
            // SAFETY: `off < count`.
            if unsafe { *src.add(off * 2) != 0 } {
                return true;
            }
            off += 1;
        }
        false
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

    #[inline(always)]
    pub unsafe fn unpack_bits_to_u8(bits: u64, dst: *mut u8, count: usize) {
        debug_assert!(count <= 64);
        if count == 0 {
            return;
        }
        let be = (bits << (64 - count)).to_be_bytes();
        let mut idx = 0usize;
        // SAFETY: `target_feature = "sve"` statically enabled; `whilelt p0.b, idx, count`
        // bounds every load from `BYTE_IDX_64`/`BIT_MASK_64` and every store to `dst[0..count]`.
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

    #[inline(always)]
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

    #[inline(always)]
    pub unsafe fn unpack_bits_to_opt_u8(bits: u64, dst: *mut u8, count: usize) {
        debug_assert!(count <= 64);
        if count == 0 {
            return;
        }
        let be = (bits << (64 - count)).to_be_bytes();
        let mut idx = 0usize;
        // SAFETY: `target_feature = "sve"` statically enabled; `ptrue p2.h, vl8` + `ld1b z2.h`
        // zero-extends the 8 bytes of `be` into the 8 u16 lanes of `z2.h`. `whilelt p0.h, idx, count`
        // bounds loads from `BYTE_IDX_64`/`BIT_MASK_64` to `[0..count)` and `st1h` stores strictly
        // to `dst[0..2*count]` (unaligned-safe).
        unsafe {
            core::arch::asm!(
                "ptrue p2.h, vl8",
                "ld1b z2.h, p2/z, [{be_ptr}]",
                "1:",
                "whilelt p0.h, {idx}, {cnt}",
                "b.none 2f",
                "ld1b z4.h, p0/z, [{bidx}, {idx}]",
                "ld1b z5.h, p0/z, [{bmsk}, {idx}]",
                "tbl z3.h, {{z2.h}}, z4.h",
                "and z3.d, z3.d, z5.d",
                "cmpne p1.h, p0/z, z3.h, #0",
                "mov z3.h, p1/z, #1",
                "st1h z3.h, p0, [{dst}, {idx}, lsl #1]",
                "inch {idx}",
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

    #[inline(always)]
    pub unsafe fn pack_opt_u8_to_bits(src: *const u8, count: usize) -> u64 {
        debug_assert!(count <= 64);
        if count == 0 {
            return 0;
        }
        let mut idx = 0usize;
        let mut acc = 0u64;
        let mut tmp = 0u64;
        // SAFETY: `target_feature = "sve"` statically enabled; `ld1h z0.d` reads `2 * count`
        // bytes and `and z0.d, z0.d, #0xFF` masks out odd payload bytes so only even `present`
        // bytes are tested.
        unsafe {
            core::arch::asm!(
                "1:",
                "whilelt p0.d, {idx}, {cnt}",
                "b.none 2f",
                "ld1h z0.d, p0/z, [{src}, {idx}, lsl #1]",
                "and z0.d, z0.d, #0xff",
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

    #[inline(always)]
    pub unsafe fn any_opt_u8_present(src: *const u8, count: usize) -> bool {
        debug_assert!(count <= 64);
        if count == 0 {
            return false;
        }
        let mut idx = 0usize;
        let mut found = 0usize;
        // SAFETY: `target_feature = "sve"` statically enabled; `whilelt p0.h, idx, cnt` bounds
        // `ld1h z0.h` strictly to `src[0..2*count]` and `z1.h = 0x00FF` masks only even bytes.
        unsafe {
            core::arch::asm!(
                "mov z1.h, #0xff",
                "1:",
                "whilelt p0.h, {idx}, {cnt}",
                "b.none 2f",
                "ld1h z0.h, p0/z, [{src}, {idx}, lsl #1]",
                "and z0.d, z0.d, z1.d",
                "cmpne p1.h, p0/z, z0.h, #0",
                "b.any 3f",
                "inch {idx}",
                "b 1b",
                "3:",
                "mov {found}, #1",
                "2:",
                src = in(reg) src,
                cnt = in(reg) count,
                idx = inout(reg) idx,
                found = inout(reg) found,
                out("z0") _,
                out("z1") _,
                out("p0") _,
                out("p1") _,
                options(nostack, readonly),
            );
        }
        let _ = idx;
        found != 0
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
#[inline(always)]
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
#[inline(always)]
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

/// Unpacks the lowest `count` (`0..=64`) MSB-first bits of `bits` into `count` contiguous 2-byte
/// `AsnOpt<UnitEnum>` slots at `dst` (`[0|1, 0]`, align 1).
///
/// # Safety
/// - `count <= 64`.
/// - `dst` must be valid for `2 * count` contiguous writable bytes (align 1).
#[inline(always)]
pub unsafe fn unpack_bits_to_opt_u8(bits: u64, dst: *mut u8, count: usize) {
    #[cfg(all(target_arch = "aarch64", target_feature = "sve"))]
    {
        // SAFETY: Caller contract & static target-feature invariants verified at entry.
        unsafe { sve::unpack_bits_to_opt_u8(bits, dst, count) }
    }
    #[cfg(all(
        target_arch = "aarch64",
        target_feature = "neon",
        not(target_feature = "sve")
    ))]
    {
        // SAFETY: Caller contract & static target-feature invariants verified at entry.
        unsafe { neon::unpack_bits_to_opt_u8(bits, dst, count) }
    }
    #[cfg(all(
        target_arch = "x86_64",
        target_feature = "avx512f",
        target_feature = "avx512bw",
        target_feature = "avx512vl"
    ))]
    {
        // SAFETY: Caller contract & static target-feature invariants verified at entry.
        unsafe { avx512::unpack_bits_to_opt_u8(bits, dst, count) }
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
        unsafe { avx2::unpack_bits_to_opt_u8(bits, dst, count) }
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
        unsafe { sse42::unpack_bits_to_opt_u8(bits, dst, count) }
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
        unsafe { swar::unpack_bits_to_opt_u8(bits, dst, count) }
    }
}

/// Packs `count` (`0..=64`) contiguous 2-byte `AsnOpt<UnitEnum>` slots at `src` into a
/// right-aligned `count`-bit MSB-first `u64` (inspecting only even `present` bytes).
///
/// # Safety
/// - `count <= 64`.
/// - `src` must be valid for `2 * count` bytes with every even `present` byte initialized.
#[inline(always)]
pub unsafe fn pack_opt_u8_to_bits(src: *const u8, count: usize) -> u64 {
    #[cfg(all(target_arch = "aarch64", target_feature = "sve"))]
    {
        // SAFETY: Caller contract & static target-feature invariants verified at entry.
        unsafe { sve::pack_opt_u8_to_bits(src, count) }
    }
    #[cfg(all(
        target_arch = "aarch64",
        target_feature = "neon",
        not(target_feature = "sve")
    ))]
    {
        // SAFETY: Caller contract & static target-feature invariants verified at entry.
        unsafe { neon::pack_opt_u8_to_bits(src, count) }
    }
    #[cfg(all(
        target_arch = "x86_64",
        target_feature = "avx512f",
        target_feature = "avx512bw",
        target_feature = "avx512vl"
    ))]
    {
        // SAFETY: Caller contract & static target-feature invariants verified at entry.
        unsafe { avx512::pack_opt_u8_to_bits(src, count) }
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
        unsafe { avx2::pack_opt_u8_to_bits(src, count) }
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
        unsafe { sse42::pack_opt_u8_to_bits(src, count) }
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
        unsafe { swar::pack_opt_u8_to_bits(src, count) }
    }
}

/// Returns `true` if any of `count` (`0..=64`) contiguous 2-byte `AsnOpt<UnitEnum>` slots at
/// `src` has a non-zero even `present` byte (ignoring odd payload bytes).
///
/// Faster than [`pack_opt_u8_to_bits`] `!= 0` for extension presence scans (`vptest` / `ptest` /
/// NEON `vmaxvq_u16` / SVE `b.any`).
///
/// # Safety
/// - `count <= 64`.
/// - `src` must be valid for `2 * count` bytes with every even `present` byte initialized.
#[inline(always)]
pub unsafe fn any_opt_u8_present(src: *const u8, count: usize) -> bool {
    #[cfg(all(target_arch = "aarch64", target_feature = "sve"))]
    {
        // SAFETY: Caller contract & static target-feature invariants verified at entry.
        unsafe { sve::any_opt_u8_present(src, count) }
    }
    #[cfg(all(
        target_arch = "aarch64",
        target_feature = "neon",
        not(target_feature = "sve")
    ))]
    {
        // SAFETY: Caller contract & static target-feature invariants verified at entry.
        unsafe { neon::any_opt_u8_present(src, count) }
    }
    #[cfg(all(
        target_arch = "x86_64",
        target_feature = "avx512f",
        target_feature = "avx512bw",
        target_feature = "avx512vl"
    ))]
    {
        // SAFETY: Caller contract & static target-feature invariants verified at entry.
        unsafe { avx512::any_opt_u8_present(src, count) }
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
        unsafe { avx2::any_opt_u8_present(src, count) }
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
        unsafe { sse42::any_opt_u8_present(src, count) }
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
        unsafe { swar::any_opt_u8_present(src, count) }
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

    #[test]
    fn bit_bool_opt_u8_matches_swar_and_ignores_odd_payload_bytes() {
        let patterns = [
            0u64,
            u64::MAX,
            0xAAAA_AAAA_AAAA_AAAA,
            0x5555_5555_5555_5555,
            0xDEAD_BEEF_CAFE_BABE,
            0x8000_0000_0000_0001,
        ];
        for count in 0..=64 {
            for &pat in &patterns {
                let bits = mask_count(pat, count);
                let mut ref_buf = [0xCCu8; 140];
                let mut simd_buf = [0xCCu8; 140];
                // Test both even (0) and odd (1) byte offsets (align-1 safety!).
                for off in [0usize, 1] {
                    ref_buf.fill(0xCC);
                    simd_buf.fill(0xCC);
                    // SAFETY: Caller contract & static target-feature invariants verified at entry.
                    unsafe {
                        swar::unpack_bits_to_opt_u8(bits, ref_buf.as_mut_ptr().add(off), count);
                        unpack_bits_to_opt_u8(bits, simd_buf.as_mut_ptr().add(off), count);
                    }
                    assert_eq!(simd_buf, ref_buf, "unpack_opt_u8 mismatch count={count} off={off}");
                    for i in 0..count {
                        let expected = ((bits >> (count - 1 - i)) & 1) as u8;
                        assert_eq!(simd_buf[off + i * 2], expected);
                        assert_eq!(simd_buf[off + i * 2 + 1], 0);
                    }
                    assert_eq!(simd_buf[off + count * 2], 0xCC);

                    // Poison odd payload bytes to verify `pack_opt_u8_to_bits` & `any_opt_u8_present` ignore them!
                    for i in 0..count {
                        simd_buf[off + i * 2 + 1] = 0xA5;
                    }
                    // SAFETY: Caller contract & static target-feature invariants verified at entry.
                    let packed_ref = unsafe { swar::pack_opt_u8_to_bits(simd_buf.as_ptr().add(off), count) };
                    // SAFETY: Caller contract & static target-feature invariants verified at entry.
                    let packed_simd = unsafe { pack_opt_u8_to_bits(simd_buf.as_ptr().add(off), count) };
                    assert_eq!(packed_ref, bits, "swar pack_opt_u8 failed count={count}");
                    assert_eq!(packed_simd, bits, "simd pack_opt_u8 failed count={count} off={off}");

                    // SAFETY: Caller contract & static target-feature invariants verified at entry.
                    let any_ref = unsafe { swar::any_opt_u8_present(simd_buf.as_ptr().add(off), count) };
                    // SAFETY: Caller contract & static target-feature invariants verified at entry.
                    let any_simd = unsafe { any_opt_u8_present(simd_buf.as_ptr().add(off), count) };
                    assert_eq!(any_ref, bits != 0, "swar any_opt_u8 failed count={count}");
                    assert_eq!(any_simd, bits != 0, "simd any_opt_u8 failed count={count} off={off}");
                }
            }
        }
    }

    #[test]
    fn any_opt_u8_present_single_bit_all_positions() {
        for count in 0..=64 {
            for off in [0usize, 1] {
                let mut buf = [0u8; 140];
                // Fill odd bytes with 0xFF and sentinel beyond range with 0xFF.
                for i in 0..count {
                    buf[off + i * 2] = 0;
                    buf[off + i * 2 + 1] = 0xFF;
                }
                buf[off + count * 2] = 0xFF;
                buf[off + count * 2 + 1] = 0xFF;
                // SAFETY: `buf[off..off + 2*count]` is initialized.
                let empty = unsafe { any_opt_u8_present(buf.as_ptr().add(off), count) };
                assert!(!empty);
                for pos in 0..count {
                    buf[off + pos * 2] = 1;
                    // SAFETY: `buf[off..off + 2*count]` is initialized.
                    let found = unsafe { any_opt_u8_present(buf.as_ptr().add(off), count) };
                    assert!(found, "missed single bit at pos={pos} count={count} off={off}");
                    buf[off + pos * 2] = 0;
                }
            }
        }
    }
}
