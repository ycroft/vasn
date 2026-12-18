//! Preamble bitmap popcount & MSB-first set-bit index scanner (`AGENTS.md §4.3`).
//!
//! Accelerates ASN.1 `SEQUENCE` `OPTIONAL`/`DEFAULT` presence bitmaps and extension-addition
//! bitmaps across all 6 ISAs (`SVE`, `NEON`, `AVX-512`, `AVX2`, `SSE4.2`, `SWAR`).

/// Portable 64-bit SWAR reference oracle for preamble bitmap operations.
pub mod swar {
    /// Counts the number of set (`1`) bits in the first `bit_len` MSB-first bits of `bytes`.
    pub fn popcount_bitmap(bytes: &[u8], bit_len: usize) -> usize {
        let clamped = bit_len.min(bytes.len().saturating_mul(8));
        if clamped == 0 {
            return 0;
        }
        let full_bytes = clamped >> 3;
        let rem_bits = clamped & 7;
        let mut total = popcount_bytes_swar(&bytes[..full_bytes]);
        if rem_bits > 0 {
            let mask = !((1u8 << (8 - rem_bits)) - 1);
            total += (bytes[full_bytes] & mask).count_ones() as usize;
        }
        total
    }

    /// Counts set bits in a byte slice using 64-bit SWAR `count_ones()`.
    #[inline]
    pub(super) fn popcount_bytes_swar(bytes: &[u8]) -> usize {
        let mut total = 0usize;
        let mut i = 0usize;
        let len = bytes.len();
        while i + 8 <= len {
            // SAFETY: `i + 8 <= len`, so reading 8 unaligned bytes is strictly in bounds.
            let word = unsafe { core::ptr::read_unaligned(bytes.as_ptr().add(i).cast::<u64>()) };
            total += word.count_ones() as usize;
            i += 8;
        }
        while i < len {
            total += bytes[i].count_ones() as usize;
            i += 1;
        }
        total
    }

    /// Extracts MSB-first bit indices (`0..bit_len`) of all set bits into `out`, returning the
    /// number of indices written (capped by `out.len()`).
    pub fn extract_set_indices(bytes: &[u8], bit_len: usize, out: &mut [u16]) -> usize {
        let max_bits = bit_len
            .min(bytes.len().saturating_mul(8))
            .min((u16::MAX as usize) + 1);
        if max_bits == 0 || out.is_empty() {
            return 0;
        }
        let mut written = 0usize;
        let mut bit_base = 0usize;
        let full_bytes = max_bits >> 3;
        let mut byte_idx = 0usize;

        while byte_idx + 8 <= full_bytes {
            // SAFETY: `byte_idx + 8 <= full_bytes <= bytes.len()`.
            let mut word = u64::from_be(unsafe {
                core::ptr::read_unaligned(bytes.as_ptr().add(byte_idx).cast::<u64>())
            });
            while word != 0 {
                if written == out.len() {
                    return written;
                }
                let lz = word.leading_zeros() as usize;
                out[written] = (bit_base + lz) as u16;
                written += 1;
                word ^= 1u64 << (63 - lz);
            }
            byte_idx += 8;
            bit_base += 64;
        }

        while byte_idx < full_bytes {
            let mut b = bytes[byte_idx];
            while b != 0 {
                if written == out.len() {
                    return written;
                }
                let lz = b.leading_zeros() as usize;
                out[written] = (bit_base + lz) as u16;
                written += 1;
                b ^= 1u8 << (7 - lz);
            }
            byte_idx += 1;
            bit_base += 8;
        }

        let rem_bits = max_bits & 7;
        if rem_bits > 0 && written < out.len() {
            let mask = !((1u8 << (8 - rem_bits)) - 1);
            let mut b = bytes[full_bytes] & mask;
            while b != 0 {
                if written == out.len() {
                    return written;
                }
                let lz = b.leading_zeros() as usize;
                out[written] = (bit_base + lz) as u16;
                written += 1;
                b ^= 1u8 << (7 - lz);
            }
        }

        written
    }
}

#[cfg(all(target_arch = "aarch64", target_feature = "sve"))]
#[inline]
fn popcount_bytes_sve(bytes: &[u8]) -> usize {
    let len = bytes.len();
    if len == 0 {
        return 0;
    }
    let ptr = bytes.as_ptr();
    let mut idx = 0usize;
    let mut total = 0usize;
    let mut tmp = 0usize;

    // SAFETY: `target_feature = "sve"` is statically enabled. `whilelt p0.b, idx, len` restricts
    // `ld1b` strictly to `[0..len)` inside `bytes`. `cnt z0.b` counts bits per byte and `uaddv`
    // reduces active lanes into `d0` without overflowing.
    unsafe {
        core::arch::asm!(
            "1:",
            "whilelt p0.b, {idx}, {len}",
            "b.none 2f",
            "ld1b z0.b, p0/z, [{ptr}, {idx}]",
            "cnt z0.b, p0/m, z0.b",
            "uaddv d0, p0, z0.b",
            "fmov {tmp}, d0",
            "add {total}, {total}, {tmp}",
            "incb {idx}",
            "b 1b",
            "2:",
            idx = inout(reg) idx,
            len = in(reg) len,
            ptr = in(reg) ptr,
            total = inout(reg) total,
            tmp = inout(reg) tmp,
            out("z0") _,
            out("p0") _,
            options(nostack, readonly),
        );
    }
    let _ = (idx, tmp);
    total
}

#[cfg(all(
    target_arch = "aarch64",
    not(target_feature = "sve"),
    target_feature = "neon"
))]
#[inline]
fn popcount_bytes_neon(bytes: &[u8]) -> usize {
    use core::arch::aarch64::{vaddlvq_u8, vcntq_u8, vld1q_u8};

    let len = bytes.len();
    let mut i = 0usize;
    let mut total = 0usize;

    // SAFETY: `target_feature = "neon"` is statically enabled; `i + 16 <= len` proves every
    // 16-byte load is within `bytes`.
    unsafe {
        while i + 16 <= len {
            let v = vld1q_u8(bytes.as_ptr().add(i));
            total += vaddlvq_u8(vcntq_u8(v)) as usize;
            i += 16;
        }
    }

    if i < len {
        total += swar::popcount_bytes_swar(&bytes[i..]);
    }
    total
}

#[cfg(all(
    target_arch = "x86_64",
    target_feature = "avx512f",
    target_feature = "avx512bw",
    target_feature = "avx512vl"
))]
#[allow(clippy::incompatible_msrv)]
#[inline]
fn popcount_bytes_avx512(bytes: &[u8]) -> usize {
    use core::arch::x86_64::{
        _mm_setr_epi8, _mm512_add_epi8, _mm512_add_epi64, _mm512_and_si512,
        _mm512_broadcast_i32x4, _mm512_loadu_si512, _mm512_reduce_add_epi64, _mm512_sad_epu8,
        _mm512_set1_epi8, _mm512_setzero_si512, _mm512_shuffle_epi8, _mm512_srli_epi16,
    };

    let len = bytes.len();
    let mut i = 0usize;
    let mut total = 0usize;

    // SAFETY: AVX-512F/BW/VL are statically enabled; `i + 64 <= len` proves every 64-byte load is
    // strictly within `bytes`.
    unsafe {
        let lut_128 = _mm_setr_epi8(0, 1, 1, 2, 1, 2, 2, 3, 1, 2, 2, 3, 2, 3, 3, 4);
        let lut = _mm512_broadcast_i32x4(lut_128);
        let lo_mask = _mm512_set1_epi8(0x0F);
        let zero = _mm512_setzero_si512();
        let mut acc = zero;

        while i + 64 <= len {
            let v = _mm512_loadu_si512(bytes.as_ptr().add(i).cast());
            let lo = _mm512_and_si512(v, lo_mask);
            let hi = _mm512_and_si512(_mm512_srli_epi16(v, 4), lo_mask);
            let pop = _mm512_add_epi8(_mm512_shuffle_epi8(lut, lo), _mm512_shuffle_epi8(lut, hi));
            acc = _mm512_add_epi64(acc, _mm512_sad_epu8(pop, zero));
            i += 64;
        }
        total += _mm512_reduce_add_epi64(acc) as usize;
    }

    if i < len {
        total += swar::popcount_bytes_swar(&bytes[i..]);
    }
    total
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
#[inline]
fn popcount_bytes_avx2(bytes: &[u8]) -> usize {
    use core::arch::x86_64::{
        _mm256_add_epi8, _mm256_add_epi64, _mm256_and_si256, _mm256_loadu_si256, _mm256_sad_epu8,
        _mm256_set1_epi8, _mm256_setr_epi8, _mm256_setzero_si256, _mm256_shuffle_epi8,
        _mm256_srli_epi16, _mm256_storeu_si256,
    };

    let len = bytes.len();
    let mut i = 0usize;
    let mut total = 0usize;

    // SAFETY: AVX2 is statically enabled; `i + 32 <= len` proves every 32-byte load is in bounds.
    unsafe {
        let lut = _mm256_setr_epi8(
            0, 1, 1, 2, 1, 2, 2, 3, 1, 2, 2, 3, 2, 3, 3, 4, 0, 1, 1, 2, 1, 2, 2, 3, 1, 2, 2, 3, 2,
            3, 3, 4,
        );
        let lo_mask = _mm256_set1_epi8(0x0F);
        let zero = _mm256_setzero_si256();
        let mut acc = zero;

        while i + 32 <= len {
            let v = _mm256_loadu_si256(bytes.as_ptr().add(i).cast());
            let lo = _mm256_and_si256(v, lo_mask);
            let hi = _mm256_and_si256(_mm256_srli_epi16(v, 4), lo_mask);
            let pop = _mm256_add_epi8(_mm256_shuffle_epi8(lut, lo), _mm256_shuffle_epi8(lut, hi));
            acc = _mm256_add_epi64(acc, _mm256_sad_epu8(pop, zero));
            i += 32;
        }
        let mut lanes = [0u64; 4];
        _mm256_storeu_si256(lanes.as_mut_ptr().cast(), acc);
        total += (lanes[0] + lanes[1] + lanes[2] + lanes[3]) as usize;
    }

    if i < len {
        total += swar::popcount_bytes_swar(&bytes[i..]);
    }
    total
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
#[inline]
fn popcount_bytes_sse42(bytes: &[u8]) -> usize {
    use core::arch::x86_64::{
        _mm_add_epi8, _mm_add_epi64, _mm_and_si128, _mm_loadu_si128, _mm_sad_epu8, _mm_set1_epi8,
        _mm_setr_epi8, _mm_setzero_si128, _mm_shuffle_epi8, _mm_srli_epi16, _mm_storeu_si128,
    };

    let len = bytes.len();
    let mut i = 0usize;
    let mut total = 0usize;

    // SAFETY: SSE4.2 is statically enabled; `i + 16 <= len` proves every 16-byte load is in bounds.
    unsafe {
        let lut = _mm_setr_epi8(0, 1, 1, 2, 1, 2, 2, 3, 1, 2, 2, 3, 2, 3, 3, 4);
        let lo_mask = _mm_set1_epi8(0x0F);
        let zero = _mm_setzero_si128();
        let mut acc = zero;

        while i + 16 <= len {
            let v = _mm_loadu_si128(bytes.as_ptr().add(i).cast());
            let lo = _mm_and_si128(v, lo_mask);
            let hi = _mm_and_si128(_mm_srli_epi16(v, 4), lo_mask);
            let pop = _mm_add_epi8(_mm_shuffle_epi8(lut, lo), _mm_shuffle_epi8(lut, hi));
            acc = _mm_add_epi64(acc, _mm_sad_epu8(pop, zero));
            i += 16;
        }
        let mut lanes = [0u64; 2];
        _mm_storeu_si128(lanes.as_mut_ptr().cast(), acc);
        total += (lanes[0] + lanes[1]) as usize;
    }

    if i < len {
        total += swar::popcount_bytes_swar(&bytes[i..]);
    }
    total
}

/// Counts set (`1`) bits in the first `bit_len` MSB-first bits of `bytes`.
///
/// Statically dispatches to `SVE` / `NEON` / `AVX-512` / `AVX2` / `SSE4.2` / `SWAR`.
pub fn popcount_bitmap(bytes: &[u8], bit_len: usize) -> usize {
    let clamped = bit_len.min(bytes.len().saturating_mul(8));
    if clamped == 0 {
        return 0;
    }
    let full_bytes = clamped >> 3;
    let rem_bits = clamped & 7;
    let slice = &bytes[..full_bytes];

    let mut total = {
        #[cfg(all(target_arch = "aarch64", target_feature = "sve"))]
        {
            popcount_bytes_sve(slice)
        }
        #[cfg(all(
            target_arch = "aarch64",
            not(target_feature = "sve"),
            target_feature = "neon"
        ))]
        {
            popcount_bytes_neon(slice)
        }
        #[cfg(all(
            target_arch = "x86_64",
            target_feature = "avx512f",
            target_feature = "avx512bw",
            target_feature = "avx512vl"
        ))]
        {
            popcount_bytes_avx512(slice)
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
            popcount_bytes_avx2(slice)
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
            popcount_bytes_sse42(slice)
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
            swar::popcount_bytes_swar(slice)
        }
    };

    if rem_bits > 0 {
        let mask = !((1u8 << (8 - rem_bits)) - 1);
        total += (bytes[full_bytes] & mask).count_ones() as usize;
    }
    total
}

/// Extracts MSB-first bit indices (`0..bit_len`) of every set bit into `out`.
///
/// Returns the number of indices written (up to `out.len()`).
#[inline]
pub fn extract_set_indices(bytes: &[u8], bit_len: usize, out: &mut [u16]) -> usize {
    swar::extract_set_indices(bytes, bit_len, out)
}
