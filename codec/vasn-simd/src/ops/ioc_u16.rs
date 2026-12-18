//! Vectorized 16-bit Information Object Class (IOC) key lookup (`AGENTS.md §4.3`).
//!
//! Designed for 3GPP S1AP `ProtocolIE-Container` and `ProtocolExtensionContainer` dispatch over
//! sorted `u16` key tables (`vasn_ir::ioc::SimdSoaU16`).
//!
//! Dispatches statically across all 6 ISAs:
//! `SVE` (VLA `whilelt`/`ld1h`/`cmpeq`/`brkb`/`cntp`) -> `NEON` (8-way) -> `AVX-512` (32-way) ->
//! `AVX2` (16-way) -> `SSE4.2` (8-way) -> `SWAR`.

/// Portable SWAR reference oracle for sorted `u16` IOC key lookup.
pub mod swar {
    /// Finds the index of `needle` in a sorted `u16` slice, returning the first matching index.
    #[inline]
    pub fn find_u16_sorted(keys: &[u16], needle: u16) -> Option<usize> {
        if keys.len() <= 8 {
            for (i, &k) in keys.iter().enumerate() {
                if k == needle {
                    return Some(i);
                }
                if k > needle {
                    return None;
                }
            }
            return None;
        }
        let idx = keys.partition_point(|&k| k < needle);
        if idx < keys.len() && keys[idx] == needle {
            Some(idx)
        } else {
            None
        }
    }
}

#[cfg(all(target_arch = "aarch64", target_feature = "sve"))]
#[inline]
fn find_u16_sorted_sve(keys: &[u16], needle: u16) -> Option<usize> {
    let len = keys.len();
    if len == 0 {
        return None;
    }
    let ptr = keys.as_ptr();
    let needle_u32 = needle as u32;
    let mut idx = 0usize;
    let mut off = 0usize;

    // SAFETY: `target_feature = "sve"` is statically verified. `whilelt p0.h, idx, len` restricts
    // `ld1h` strictly to `[0..len)` within `keys`. When `cmpeq` matches, `brkb` + `cntp` yields
    // the exact offset of the first matching lane inside the current vector chunk.
    unsafe {
        core::arch::asm!(
            "dup z1.h, {needle:w}",
            "1:",
            "whilelt p0.h, {idx}, {len}",
            "b.none 3f",
            "ld1h z0.h, p0/z, [{ptr}, {idx}, lsl #1]",
            "cmpeq p1.h, p0/z, z0.h, z1.h",
            "b.any 2f",
            "inch {idx}",
            "b 1b",
            "2:",
            "brkb p2.b, p0/z, p1.b",
            "cntp {off}, p0, p2.h",
            "add {idx}, {idx}, {off}",
            "b 4f",
            "3:",
            "mov {idx}, {len}",
            "4:",
            idx = inout(reg) idx,
            off = inout(reg) off,
            len = in(reg) len,
            ptr = in(reg) ptr,
            needle = in(reg) needle_u32,
            out("z0") _,
            out("z1") _,
            out("p0") _,
            out("p1") _,
            out("p2") _,
            options(nostack, readonly),
        );
    }
    let _ = off;
    if idx < len { Some(idx) } else { None }
}

#[cfg(all(
    target_arch = "aarch64",
    not(target_feature = "sve"),
    target_feature = "neon"
))]
#[inline]
fn find_u16_sorted_neon(keys: &[u16], needle: u16) -> Option<usize> {
    use core::arch::aarch64::{
        vceqq_u16, vdupq_n_u16, vget_lane_u64, vld1q_u16, vmaxvq_u16, vreinterpret_u64_u8,
        vshrn_n_u16,
    };

    let len = keys.len();
    let mut i = 0usize;

    // SAFETY: `target_feature = "neon"` is statically verified. Each iteration proves `i + 8 <= len`
    // so `vld1q_u16` reads 8 `u16` elements strictly within `keys`.
    unsafe {
        let vneedle = vdupq_n_u16(needle);
        while i + 8 <= len {
            let chunk = vld1q_u16(keys.as_ptr().add(i));
            let eq = vceqq_u16(chunk, vneedle);
            if vmaxvq_u16(eq) != 0 {
                let narrowed = vshrn_n_u16::<4>(eq);
                let mask = vget_lane_u64::<0>(vreinterpret_u64_u8(narrowed));
                return Some(i + (mask.trailing_zeros() as usize >> 3));
            }
            i += 8;
        }
    }

    while i < len {
        if keys[i] == needle {
            return Some(i);
        }
        i += 1;
    }
    None
}

#[cfg(all(
    target_arch = "x86_64",
    target_feature = "avx512f",
    target_feature = "avx512bw",
    target_feature = "avx512vl"
))]
#[allow(clippy::incompatible_msrv)]
#[inline]
fn find_u16_sorted_avx512(keys: &[u16], needle: u16) -> Option<usize> {
    use core::arch::x86_64::{
        _mm512_cmpeq_epi16_mask, _mm512_loadu_si512, _mm512_mask_cmpeq_epi16_mask,
        _mm512_maskz_loadu_epi16, _mm512_set1_epi16,
    };

    let len = keys.len();
    let mut i = 0usize;

    // SAFETY: AVX-512F/BW/VL are statically enabled. Full-vector iterations prove `i + 32 <= len`,
    // and the masked tail restricts reads strictly to `rem = len - i` active 16-bit elements.
    unsafe {
        let vneedle = _mm512_set1_epi16(needle as i16);
        while i + 32 <= len {
            let chunk = _mm512_loadu_si512(keys.as_ptr().add(i).cast());
            let mask = _mm512_cmpeq_epi16_mask(chunk, vneedle);
            if mask != 0 {
                return Some(i + mask.trailing_zeros() as usize);
            }
            i += 32;
        }
        let rem = len - i;
        if rem > 0 {
            let active_mask = (1u32 << rem) - 1;
            let chunk = _mm512_maskz_loadu_epi16(active_mask, keys.as_ptr().add(i).cast());
            let mask = _mm512_mask_cmpeq_epi16_mask(active_mask, chunk, vneedle);
            if mask != 0 {
                return Some(i + mask.trailing_zeros() as usize);
            }
        }
    }
    None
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
fn find_u16_sorted_avx2(keys: &[u16], needle: u16) -> Option<usize> {
    use core::arch::x86_64::{
        _mm256_cmpeq_epi16, _mm256_loadu_si256, _mm256_movemask_epi8, _mm256_set1_epi16,
    };

    let len = keys.len();
    let mut i = 0usize;

    // SAFETY: AVX2 is statically enabled; `i + 16 <= len` proves each 32-byte load is in bounds.
    unsafe {
        let vneedle = _mm256_set1_epi16(needle as i16);
        while i + 16 <= len {
            let chunk = _mm256_loadu_si256(keys.as_ptr().add(i).cast());
            let eq = _mm256_cmpeq_epi16(chunk, vneedle);
            let mask = _mm256_movemask_epi8(eq) as u32;
            if mask != 0 {
                return Some(i + (mask.trailing_zeros() as usize >> 1));
            }
            i += 16;
        }
    }

    while i < len {
        if keys[i] == needle {
            return Some(i);
        }
        i += 1;
    }
    None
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
fn find_u16_sorted_sse42(keys: &[u16], needle: u16) -> Option<usize> {
    use core::arch::x86_64::{
        _mm_cmpeq_epi16, _mm_loadu_si128, _mm_movemask_epi8, _mm_set1_epi16,
    };

    let len = keys.len();
    let mut i = 0usize;

    // SAFETY: SSE4.2 is statically enabled; `i + 8 <= len` proves each 16-byte load is in bounds.
    unsafe {
        let vneedle = _mm_set1_epi16(needle as i16);
        while i + 8 <= len {
            let chunk = _mm_loadu_si128(keys.as_ptr().add(i).cast());
            let eq = _mm_cmpeq_epi16(chunk, vneedle);
            let mask = _mm_movemask_epi8(eq) as u32;
            if mask != 0 {
                return Some(i + (mask.trailing_zeros() as usize >> 1));
            }
            i += 8;
        }
    }

    while i < len {
        if keys[i] == needle {
            return Some(i);
        }
        i += 1;
    }
    None
}

/// Finds the first index of `needle` in a sorted `u16` key slice.
///
/// Statically dispatches to `SVE` / `NEON` / `AVX-512` / `AVX2` / `SSE4.2` / `SWAR`.
#[inline]
pub fn find_u16_sorted(keys: &[u16], needle: u16) -> Option<usize> {
    #[cfg(all(target_arch = "aarch64", target_feature = "sve"))]
    {
        find_u16_sorted_sve(keys, needle)
    }
    #[cfg(all(
        target_arch = "aarch64",
        not(target_feature = "sve"),
        target_feature = "neon"
    ))]
    {
        find_u16_sorted_neon(keys, needle)
    }
    #[cfg(all(
        target_arch = "x86_64",
        target_feature = "avx512f",
        target_feature = "avx512bw",
        target_feature = "avx512vl"
    ))]
    {
        find_u16_sorted_avx512(keys, needle)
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
        find_u16_sorted_avx2(keys, needle)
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
        find_u16_sorted_sse42(keys, needle)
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
        swar::find_u16_sorted(keys, needle)
    }
}
