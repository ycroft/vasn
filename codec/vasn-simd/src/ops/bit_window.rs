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

/// Loads up to 64 MSB-aligned bits from `src` starting at MSB-first `bit_offset`.
#[inline]
pub fn load_window_be(src: &[u8], bit_offset: usize) -> u64 {
    swar::load_window_be(src, bit_offset)
}
