//! Unaligned MSB-first bit-shift & splice bulk copy across all 6 ISAs (`AGENTS.md §4.3`).
//!
//! Copies arbitrary bit ranges from `(src, src_bit_offset)` to `(dst, dst_bit_offset)` while
//! preserving all surrounding bits in the first and last destination bytes.

/// Portable 64-bit SWAR reference oracle for unaligned bit-block copy.
pub mod swar {
    /// Reads `n` (`1..=8`) MSB-first bits starting at `bit_off` in `src`.
    #[inline]
    pub(super) fn read_small_bits(src: &[u8], bit_off: usize, n: usize) -> u8 {
        debug_assert!((1..=8).contains(&n));
        let byte_idx = bit_off >> 3;
        let rem = bit_off & 7;
        let hi = (src[byte_idx] as u16) << 8;
        let lo = if byte_idx + 1 < src.len() {
            src[byte_idx + 1] as u16
        } else {
            0
        };
        let combined = (hi | lo) << rem;
        (combined >> (16 - n)) as u8
    }

    /// Writes the low `n` (`1..=8`) bits of `val` into `dst` at MSB-first `bit_off`, preserving
    /// all other bits in the affected byte(s).
    #[inline]
    pub(super) fn write_small_bits(dst: &mut [u8], bit_off: usize, n: usize, val: u8) {
        debug_assert!((1..=8).contains(&n));
        let byte_idx = bit_off >> 3;
        let rem = bit_off & 7;
        debug_assert!(rem + n <= 8);
        let shift = 8 - rem - n;
        let mask = (((1u16 << n) - 1) as u8) << shift;
        dst[byte_idx] = (dst[byte_idx] & !mask) | ((val << shift) & mask);
    }

    /// Shifts `full_bytes` bytes from `src[..full_bytes + 1]` left by `sh` (`1..=7`) bits into
    /// `dst[..full_bytes]` using 64-bit big-endian SWAR words (write-only on `dst`).
    #[inline]
    pub(super) fn shift_copy_bytes_swar(
        src: &[u8],
        dst: &mut [core::mem::MaybeUninit<u8>],
        sh: u32,
    ) {
        debug_assert!((1..=7).contains(&sh));
        let len = dst.len();
        debug_assert!(src.len() > len);
        let rsh = 8 - sh;
        let mut i = 0usize;

        while i + 8 <= len {
            // SAFETY: `i + 8 <= len` and `src.len() >= len + 1`, so `src[i..i + 8]` and
            // `src[i + 8]` are strictly in bounds, and `dst[i..i + 8]` is strictly in bounds.
            let word = u64::from_be(unsafe {
                core::ptr::read_unaligned(src.as_ptr().add(i).cast::<u64>())
            });
            let next = src[i + 8] as u64;
            let shifted = (word << sh) | (next >> rsh);
            let be = shifted.to_be_bytes();
            // SAFETY: `i + 8 <= len` guarantees `dst[i..i + 8]` is in-bounds writable storage.
            unsafe {
                core::ptr::copy_nonoverlapping(be.as_ptr(), dst.as_mut_ptr().add(i).cast::<u8>(), 8);
            }
            i += 8;
        }

        while i < len {
            dst[i].write((src[i] << sh) | (src[i + 1] >> rsh));
            i += 1;
        }
    }

    /// Copies `bit_len` MSB-first bits from `(src, src_bit_offset)` into `(dst, dst_bit_offset)`.
    ///
    /// # Panics
    /// Panics if either source or destination bit range exceeds its slice length.
    pub fn copy_bits_unaligned(
        src: &[u8],
        src_bit_offset: usize,
        dst: &mut [u8],
        dst_bit_offset: usize,
        bit_len: usize,
    ) {
        if bit_len == 0 {
            return;
        }
        assert!(
            src_bit_offset.checked_add(bit_len) <= Some(src.len().saturating_mul(8)),
            "copy_bits_unaligned: source bit range out of bounds"
        );
        assert!(
            dst_bit_offset.checked_add(bit_len) <= Some(dst.len().saturating_mul(8)),
            "copy_bits_unaligned: destination bit range out of bounds"
        );

        let mut s_off = src_bit_offset;
        let mut d_off = dst_bit_offset;
        let mut rem_bits = bit_len;

        // 1. Align destination to an octet boundary.
        let d_rem = d_off & 7;
        if d_rem != 0 {
            let lead = (8 - d_rem).min(rem_bits);
            let bits = read_small_bits(src, s_off, lead);
            write_small_bits(dst, d_off, lead, bits);
            s_off += lead;
            d_off += lead;
            rem_bits -= lead;
            if rem_bits == 0 {
                return;
            }
        }

        // 2. Bulk byte-aligned destination copy.
        let full_bytes = rem_bits >> 3;
        let d_byte = d_off >> 3;
        let s_byte = s_off >> 3;
        let sh = (s_off & 7) as u32;

        if full_bytes > 0 {
            if sh == 0 {
                dst[d_byte..d_byte + full_bytes]
                    .copy_from_slice(&src[s_byte..s_byte + full_bytes]);
            } else {
                // SAFETY: `MaybeUninit<u8>` has identical layout to `u8`, and
                // `shift_copy_bytes_swar` only writes initialized `u8` values into every byte.
                let dst_uninit = unsafe {
                    core::slice::from_raw_parts_mut(
                        dst.as_mut_ptr().add(d_byte).cast::<core::mem::MaybeUninit<u8>>(),
                        full_bytes,
                    )
                };
                shift_copy_bytes_swar(&src[s_byte..s_byte + full_bytes + 1], dst_uninit, sh);
            }
            s_off += full_bytes * 8;
            d_off += full_bytes * 8;
            rem_bits &= 7;
        }

        // 3. Copy trailing partial byte (1..=7 bits), preserving low bits in destination.
        if rem_bits > 0 {
            let bits = read_small_bits(src, s_off, rem_bits);
            write_small_bits(dst, d_off, rem_bits, bits);
        }
    }
}

#[cfg(all(target_arch = "aarch64", target_feature = "sve"))]
#[inline]
fn shift_copy_bytes_sve(src: &[u8], dst: &mut [core::mem::MaybeUninit<u8>], sh: u32) {
    let len = dst.len();
    debug_assert!(src.len() > len);
    debug_assert!((1..=7).contains(&sh));
    let rsh = 8 - sh;
    let src_ptr = src.as_ptr();
    // SAFETY: `src.len() >= len + 1`, so `src_ptr.add(1)` is within the same slice allocation.
    let src1_ptr = unsafe { src_ptr.add(1) };
    let dst_ptr = dst.as_mut_ptr().cast::<u8>();
    let mut idx = 0usize;

    // SAFETY: `target_feature = "sve"` is statically guaranteed. `whilelt p0.b, idx, len`
    // predicates all loads and stores strictly to `[0..len)`, where `src[0..len]` and
    // `src[1..len+1]` are readable and `dst[0..len]` is writable and non-overlapping with `src`.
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
            "orr z0.b, z0.b, z1.b",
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

#[cfg(all(
    target_arch = "aarch64",
    not(target_feature = "sve"),
    target_feature = "neon"
))]
#[inline]
fn shift_copy_bytes_neon(src: &[u8], dst: &mut [core::mem::MaybeUninit<u8>], sh: u32) {
    use core::arch::aarch64::{vdupq_n_s8, vld1q_u8, vorrq_u8, vshlq_u8, vst1q_u8};

    let len = dst.len();
    debug_assert!(src.len() > len);
    debug_assert!((1..=7).contains(&sh));
    let mut i = 0usize;

    // SAFETY: `target_feature = "neon"` is statically guaranteed; each loop iteration proves
    // `i + 16 <= len` and `src.len() >= len + 1`, so `src[i..i+16]`, `src[i+1..i+17]`, and
    // `dst[i..i+16]` are all strictly in bounds.
    unsafe {
        let vsh_l = vdupq_n_s8(sh as i8);
        let vsh_r = vdupq_n_s8(-((8 - sh) as i8));
        let dst_ptr = dst.as_mut_ptr().cast::<u8>();
        while i + 16 <= len {
            let v0 = vld1q_u8(src.as_ptr().add(i));
            let v1 = vld1q_u8(src.as_ptr().add(i + 1));
            let hi = vshlq_u8(v0, vsh_l);
            let lo = vshlq_u8(v1, vsh_r);
            vst1q_u8(dst_ptr.add(i), vorrq_u8(hi, lo));
            i += 16;
        }
    }

    if i < len {
        swar::shift_copy_bytes_swar(&src[i..], &mut dst[i..], sh);
    }
}

#[cfg(all(
    target_arch = "x86_64",
    target_feature = "avx512f",
    target_feature = "avx512bw",
    target_feature = "avx512vl"
))]
#[allow(clippy::incompatible_msrv)]
#[inline]
fn shift_copy_bytes_avx512(src: &[u8], dst: &mut [core::mem::MaybeUninit<u8>], sh: u32) {
    use core::arch::x86_64::{
        _mm_cvtsi32_si128, _mm512_and_si512, _mm512_loadu_si512, _mm512_or_si512,
        _mm512_set1_epi8, _mm512_sll_epi16, _mm512_srl_epi16, _mm512_storeu_si512,
    };

    let len = dst.len();
    debug_assert!(src.len() > len);
    debug_assert!((1..=7).contains(&sh));
    let mut i = 0usize;

    // SAFETY: AVX-512F/BW/VL are statically enabled. Each loop proves `i + 64 <= len` and
    // `src.len() >= len + 1`, so both 64-byte unaligned loads and the 64-byte store are in bounds.
    unsafe {
        let sh_v = _mm_cvtsi32_si128(sh as i32);
        let rsh_v = _mm_cvtsi32_si128((8 - sh) as i32);
        let hi_mask = _mm512_set1_epi8((0xFFu8 << sh) as i8);
        let lo_mask = _mm512_set1_epi8(((1u8 << sh) - 1) as i8);
        let dst_ptr = dst.as_mut_ptr().cast::<u8>();

        while i + 64 <= len {
            let v0 = _mm512_loadu_si512(src.as_ptr().add(i).cast());
            let v1 = _mm512_loadu_si512(src.as_ptr().add(i + 1).cast());
            let hi = _mm512_and_si512(_mm512_sll_epi16(v0, sh_v), hi_mask);
            let lo = _mm512_and_si512(_mm512_srl_epi16(v1, rsh_v), lo_mask);
            _mm512_storeu_si512(dst_ptr.add(i).cast(), _mm512_or_si512(hi, lo));
            i += 64;
        }
    }

    if i < len {
        swar::shift_copy_bytes_swar(&src[i..], &mut dst[i..], sh);
    }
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
fn shift_copy_bytes_avx2(src: &[u8], dst: &mut [core::mem::MaybeUninit<u8>], sh: u32) {
    use core::arch::x86_64::{
        _mm_cvtsi32_si128, _mm256_and_si256, _mm256_loadu_si256, _mm256_or_si256,
        _mm256_set1_epi8, _mm256_sll_epi16, _mm256_srl_epi16, _mm256_storeu_si256,
    };

    let len = dst.len();
    debug_assert!(src.len() > len);
    debug_assert!((1..=7).contains(&sh));
    let mut i = 0usize;

    // SAFETY: AVX2 is statically enabled. Each loop proves `i + 32 <= len` and
    // `src.len() >= len + 1`, so both 32-byte unaligned loads and the 32-byte store are in bounds.
    unsafe {
        let sh_v = _mm_cvtsi32_si128(sh as i32);
        let rsh_v = _mm_cvtsi32_si128((8 - sh) as i32);
        let hi_mask = _mm256_set1_epi8((0xFFu8 << sh) as i8);
        let lo_mask = _mm256_set1_epi8(((1u8 << sh) - 1) as i8);
        let dst_ptr = dst.as_mut_ptr().cast::<u8>();

        while i + 32 <= len {
            let v0 = _mm256_loadu_si256(src.as_ptr().add(i).cast());
            let v1 = _mm256_loadu_si256(src.as_ptr().add(i + 1).cast());
            let hi = _mm256_and_si256(_mm256_sll_epi16(v0, sh_v), hi_mask);
            let lo = _mm256_and_si256(_mm256_srl_epi16(v1, rsh_v), lo_mask);
            _mm256_storeu_si256(dst_ptr.add(i).cast(), _mm256_or_si256(hi, lo));
            i += 32;
        }
    }

    if i < len {
        swar::shift_copy_bytes_swar(&src[i..], &mut dst[i..], sh);
    }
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
fn shift_copy_bytes_sse42(src: &[u8], dst: &mut [core::mem::MaybeUninit<u8>], sh: u32) {
    use core::arch::x86_64::{
        _mm_and_si128, _mm_cvtsi32_si128, _mm_loadu_si128, _mm_or_si128, _mm_set1_epi8,
        _mm_sll_epi16, _mm_srl_epi16, _mm_storeu_si128,
    };

    let len = dst.len();
    debug_assert!(src.len() > len);
    debug_assert!((1..=7).contains(&sh));
    let mut i = 0usize;

    // SAFETY: SSE4.2 is statically enabled. Each loop proves `i + 16 <= len` and
    // `src.len() >= len + 1`, so both 16-byte unaligned loads and the 16-byte store are in bounds.
    unsafe {
        let sh_v = _mm_cvtsi32_si128(sh as i32);
        let rsh_v = _mm_cvtsi32_si128((8 - sh) as i32);
        let hi_mask = _mm_set1_epi8((0xFFu8 << sh) as i8);
        let lo_mask = _mm_set1_epi8(((1u8 << sh) - 1) as i8);
        let dst_ptr = dst.as_mut_ptr().cast::<u8>();

        while i + 16 <= len {
            let v0 = _mm_loadu_si128(src.as_ptr().add(i).cast());
            let v1 = _mm_loadu_si128(src.as_ptr().add(i + 1).cast());
            let hi = _mm_and_si128(_mm_sll_epi16(v0, sh_v), hi_mask);
            let lo = _mm_and_si128(_mm_srl_epi16(v1, rsh_v), lo_mask);
            _mm_storeu_si128(dst_ptr.add(i).cast(), _mm_or_si128(hi, lo));
            i += 16;
        }
    }

    if i < len {
        swar::shift_copy_bytes_swar(&src[i..], &mut dst[i..], sh);
    }
}

#[inline]
fn shift_copy_bytes(src: &[u8], dst: &mut [core::mem::MaybeUninit<u8>], sh: u32) {
    #[cfg(all(target_arch = "aarch64", target_feature = "sve"))]
    {
        shift_copy_bytes_sve(src, dst, sh);
    }
    #[cfg(all(
        target_arch = "aarch64",
        not(target_feature = "sve"),
        target_feature = "neon"
    ))]
    {
        shift_copy_bytes_neon(src, dst, sh);
    }
    #[cfg(all(
        target_arch = "x86_64",
        target_feature = "avx512f",
        target_feature = "avx512bw",
        target_feature = "avx512vl"
    ))]
    {
        shift_copy_bytes_avx512(src, dst, sh);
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
        shift_copy_bytes_avx2(src, dst, sh);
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
        shift_copy_bytes_sse42(src, dst, sh);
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
        swar::shift_copy_bytes_swar(src, dst, sh);
    }
}

/// Copies `dst.len() * 8` MSB-first bits from `(src, src_bit_offset)` into uninitialized `dst`
/// (starting at bit 0 of `dst`) and returns the fully initialized byte slice.
///
/// # Panics
/// Panics if the source bit range exceeds `src.len() * 8`.
pub fn copy_unaligned_bytes_uninit<'d>(
    src: &[u8],
    src_bit_offset: usize,
    dst: &'d mut [core::mem::MaybeUninit<u8>],
) -> &'d mut [u8] {
    let full_bytes = dst.len();
    if full_bytes == 0 {
        return &mut [];
    }
    let bit_len = full_bytes
        .checked_mul(8)
        .expect("copy_unaligned_bytes_uninit: bit length overflow");
    assert!(
        src_bit_offset.checked_add(bit_len) <= Some(src.len().saturating_mul(8)),
        "copy_unaligned_bytes_uninit: source bit range out of bounds"
    );
    let s_byte = src_bit_offset >> 3;
    let sh = (src_bit_offset & 7) as u32;
    if sh == 0 {
        // SAFETY: `s_byte + full_bytes <= src.len()` and `dst` is `full_bytes` disjoint writable
        // bytes; copying initializes every byte of `dst`.
        unsafe {
            core::ptr::copy_nonoverlapping(
                src.as_ptr().add(s_byte),
                dst.as_mut_ptr().cast::<u8>(),
                full_bytes,
            );
        }
    } else {
        shift_copy_bytes(&src[s_byte..s_byte + full_bytes + 1], dst, sh);
    }
    // SAFETY: Both branches above unconditionally initialized all `full_bytes` elements of `dst`.
    unsafe { core::slice::from_raw_parts_mut(dst.as_mut_ptr().cast::<u8>(), full_bytes) }
}

/// Copies `bit_len` MSB-first bits from `(src, src_bit_offset)` into `(dst, dst_bit_offset)`.
///
/// Dispatches statically to the widest compile-time SIMD backend (`SVE` / `NEON` / `AVX-512` /
/// `AVX2` / `SSE4.2` / `SWAR`). Preserves all untouched bits in `dst`.
///
/// # Panics
/// Panics if either source or destination bit range exceeds its slice length.
pub fn copy_bits_unaligned(
    src: &[u8],
    src_bit_offset: usize,
    dst: &mut [u8],
    dst_bit_offset: usize,
    bit_len: usize,
) {
    if bit_len == 0 {
        return;
    }
    assert!(
        src_bit_offset.checked_add(bit_len) <= Some(src.len().saturating_mul(8)),
        "copy_bits_unaligned: source bit range out of bounds"
    );
    assert!(
        dst_bit_offset.checked_add(bit_len) <= Some(dst.len().saturating_mul(8)),
        "copy_bits_unaligned: destination bit range out of bounds"
    );

    let mut s_off = src_bit_offset;
    let mut d_off = dst_bit_offset;
    let mut rem_bits = bit_len;

    let d_rem = d_off & 7;
    if d_rem != 0 {
        let lead = (8 - d_rem).min(rem_bits);
        let bits = swar::read_small_bits(src, s_off, lead);
        swar::write_small_bits(dst, d_off, lead, bits);
        s_off += lead;
        d_off += lead;
        rem_bits -= lead;
        if rem_bits == 0 {
            return;
        }
    }

    let full_bytes = rem_bits >> 3;
    let d_byte = d_off >> 3;
    let s_byte = s_off >> 3;
    let sh = (s_off & 7) as u32;

    if full_bytes > 0 {
        if sh == 0 {
            dst[d_byte..d_byte + full_bytes].copy_from_slice(&src[s_byte..s_byte + full_bytes]);
        } else {
            // SAFETY: `MaybeUninit<u8>` has identical layout to `u8`, and `shift_copy_bytes`
            // writes initialized `u8` values to every element of the slice.
            let dst_uninit = unsafe {
                core::slice::from_raw_parts_mut(
                    dst.as_mut_ptr().add(d_byte).cast::<core::mem::MaybeUninit<u8>>(),
                    full_bytes,
                )
            };
            shift_copy_bytes(&src[s_byte..s_byte + full_bytes + 1], dst_uninit, sh);
        }
        s_off += full_bytes * 8;
        d_off += full_bytes * 8;
        rem_bits &= 7;
    }

    if rem_bits > 0 {
        let bits = swar::read_small_bits(src, s_off, rem_bits);
        swar::write_small_bits(dst, d_off, rem_bits, bits);
    }
}
