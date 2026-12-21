//! MSB-first 64-bit bit-window field extraction and packing helpers.
//!
//! Used by Auto-Unroll / Hot-Guided fused codecs (`AGENTS.md §3.2`) to collapse consecutive fixed-width fields
//! into a single 64-bit load/store window with zero per-field bounds checks.

/// Portable 64-bit SWAR reference oracle for MSB-first bit-window operations.
pub mod swar {
    /// Extracts a `width`-bit unsigned field starting at MSB-first `bit_offset` inside `window`.
    ///
    /// Bit `0` is the MSB (bit 63) of `window`. Returns `0` if `width == 0` or `bit_offset >= 64`.
    #[inline]
    pub const fn extract_field(window: u64, bit_offset: u32, width: u32) -> u64 {
        if width == 0 || bit_offset >= 64 {
            return 0;
        }
        let avail = 64 - bit_offset;
        let w = if width > avail { avail } else { width };
        (window << bit_offset) >> (64 - w)
    }

    /// Packs the low `width` bits of `val` into `acc` at MSB-first `bit_offset`.
    ///
    /// Preserves all bits outside `[bit_offset .. bit_offset + width)`.
    #[inline]
    pub const fn pack_field(acc: u64, val: u64, bit_offset: u32, width: u32) -> u64 {
        if width == 0 || bit_offset >= 64 {
            return acc;
        }
        let avail = 64 - bit_offset;
        let w = if width > avail { avail } else { width };
        let mask = if w == 64 { u64::MAX } else { (1u64 << w) - 1 };
        let shift = 64 - bit_offset - w;
        (acc & !(mask << shift)) | ((val & mask) << shift)
    }

    /// Extracts `N` fields described by `(bit_offset, width)` tuples from a single 64-bit window.
    #[inline]
    pub fn extract_fields<const N: usize>(window: u64, specs: [(u32, u32); N]) -> [u64; N] {
        let mut out = [0u64; N];
        let mut i = 0;
        while i < N {
            let (off, width) = specs[i];
            out[i] = extract_field(window, off, width);
            i += 1;
        }
        out
    }

    /// Packs `N` fields described by `(val, bit_offset, width)` tuples into a fresh 64-bit window.
    #[inline]
    pub fn pack_fields<const N: usize>(fields: [(u64, u32, u32); N]) -> u64 {
        let mut acc = 0u64;
        let mut i = 0;
        while i < N {
            let (val, off, width) = fields[i];
            acc = pack_field(acc, val, off, width);
            i += 1;
        }
        acc
    }

    /// Extracts bits selected by `mask` from `window` (compacted to the LSBs, `PEXT` semantics).
    #[inline]
    pub const fn extract_mask_u64(window: u64, mut mask: u64) -> u64 {
        let mut res = 0u64;
        let mut out_bit = 0u32;
        while mask != 0 {
            let tz = mask.trailing_zeros();
            if ((window >> tz) & 1) != 0 {
                res |= 1u64 << out_bit;
            }
            out_bit += 1;
            mask &= mask - 1;
        }
        res
    }

    /// Deposits LSB bits of `val` into positions selected by `mask` (`PDEP` semantics).
    #[inline]
    pub const fn deposit_mask_u64(val: u64, mut mask: u64) -> u64 {
        let mut res = 0u64;
        let mut in_bit = 0u32;
        while mask != 0 {
            let tz = mask.trailing_zeros();
            if ((val >> in_bit) & 1) != 0 {
                res |= 1u64 << tz;
            }
            in_bit += 1;
            mask &= mask - 1;
        }
        res
    }

    /// Loads up to 64 MSB-aligned bits from `src` starting at MSB-first `bit_offset`.
    ///
    /// Bits past the end of `src` are zero-filled.
    #[inline]
    pub fn load_window_be(src: &[u8], bit_offset: usize) -> u64 {
        let byte_idx = bit_offset >> 3;
        let rem = (bit_offset & 7) as u32;
        if byte_idx >= src.len() {
            return 0;
        }
        let avail = src.len() - byte_idx;
        if avail >= 9 {
            // SAFETY: `avail >= 9` guarantees `byte_idx + 8 < src.len()`, so both the 8-byte
            // unaligned read and the following 9th byte are strictly in bounds.
            let word = u64::from_be(unsafe {
                core::ptr::read_unaligned(src.as_ptr().add(byte_idx).cast::<u64>())
            });
            if rem == 0 {
                return word;
            }
            let next = src[byte_idx + 8] as u64;
            return (word << rem) | (next >> (8 - rem));
        }
        let mut tmp = [0u8; 9];
        tmp[..avail].copy_from_slice(&src[byte_idx..]);
        let word = u64::from_be_bytes([
            tmp[0], tmp[1], tmp[2], tmp[3], tmp[4], tmp[5], tmp[6], tmp[7],
        ]);
        if rem == 0 {
            word
        } else {
            (word << rem) | ((tmp[8] as u64) >> (8 - rem))
        }
    }

    /// Stores the top `bit_len` (`0..=64`) MSB bits of `window` into `dst` at `bit_offset`,
    /// preserving all surrounding bits in `dst`.
    ///
    /// # Panics
    /// Panics if `bit_len > 64` or `bit_offset + bit_len > dst.len() * 8`.
    #[inline]
    pub fn store_window_be(dst: &mut [u8], bit_offset: usize, window: u64, bit_len: u32) {
        assert!(bit_len <= 64, "bit_len must be <= 64");
        if bit_len == 0 {
            return;
        }
        assert!(
            bit_offset + (bit_len as usize) <= dst.len().saturating_mul(8),
            "store_window_be out of bounds"
        );
        let bytes = window.to_be_bytes();
        crate::ops::bit_copy::swar::copy_bits_unaligned(
            &bytes,
            0,
            dst,
            bit_offset,
            bit_len as usize,
        );
    }
}

/// Extracts a `width`-bit unsigned field starting at MSB-first `bit_offset` inside `window`.
#[inline]
pub const fn extract_field(window: u64, bit_offset: u32, width: u32) -> u64 {
    swar::extract_field(window, bit_offset, width)
}

/// Packs the low `width` bits of `val` into `acc` at MSB-first `bit_offset`.
#[inline]
pub const fn pack_field(acc: u64, val: u64, bit_offset: u32, width: u32) -> u64 {
    swar::pack_field(acc, val, bit_offset, width)
}

/// Extracts `N` fields described by `(bit_offset, width)` tuples from a single 64-bit window.
#[inline]
pub fn extract_fields<const N: usize>(window: u64, specs: [(u32, u32); N]) -> [u64; N] {
    swar::extract_fields(window, specs)
}

/// Packs `N` fields described by `(val, bit_offset, width)` tuples into a fresh 64-bit window.
#[inline]
pub fn pack_fields<const N: usize>(fields: [(u64, u32, u32); N]) -> u64 {
    swar::pack_fields(fields)
}

/// Loads up to 64 MSB-aligned bits from `src` starting at MSB-first `bit_offset`.
#[inline]
pub fn load_window_be(src: &[u8], bit_offset: usize) -> u64 {
    swar::load_window_be(src, bit_offset)
}

/// Stores the top `bit_len` (`0..=64`) MSB bits of `window` into `dst` at `bit_offset`.
#[inline]
pub fn store_window_be(dst: &mut [u8], bit_offset: usize, window: u64, bit_len: u32) {
    swar::store_window_be(dst, bit_offset, window, bit_len);
}

/// Extracts bits selected by `mask` from `window` (uses hardware BMI2 `PEXT` when available).
#[inline]
pub fn extract_mask_u64(window: u64, mask: u64) -> u64 {
    #[cfg(all(target_arch = "x86_64", target_feature = "bmi2"))]
    {
        // SAFETY: `target_feature = "bmi2"` is statically verified at compile time.
        unsafe { core::arch::x86_64::_pext_u64(window, mask) }
    }
    #[cfg(not(all(target_arch = "x86_64", target_feature = "bmi2")))]
    {
        swar::extract_mask_u64(window, mask)
    }
}

/// Deposits LSB bits of `val` into positions selected by `mask` (uses BMI2 `PDEP` when available).
#[inline]
pub fn deposit_mask_u64(val: u64, mask: u64) -> u64 {
    #[cfg(all(target_arch = "x86_64", target_feature = "bmi2"))]
    {
        // SAFETY: `target_feature = "bmi2"` is statically verified at compile time.
        unsafe { core::arch::x86_64::_pdep_u64(val, mask) }
    }
    #[cfg(not(all(target_arch = "x86_64", target_feature = "bmi2")))]
    {
        swar::deposit_mask_u64(val, mask)
    }
}
