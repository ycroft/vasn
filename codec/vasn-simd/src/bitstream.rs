//! 64-bit MSB-first sliding bit-accumulator kernel (`AGENTS.md §4.3`).
//!
//! Provides:
//! - [`PaddedSlice`]: validated slice guaranteeing `>= 8` trailing readable padding bytes so
//!   [`BitReader`] takes its single-instruction big-endian `u64` refill fast path even on the
//!   final bytes of a PDU.
//! - [`BitReader`]: MSB-first sliding 64-bit bit-accumulator reader with zero-copy aligned byte
//!   slicing and SIMD unaligned bulk copy (`ops::bit_copy`).
//! - [`BitWriter`]: MSB-first sliding 64-bit bit-accumulator writer with 8-byte bulk flushing and
//!   zero-`memmove` adaptive Open Type encoding via [`OpenTypeLenPredictor`].

use crate::ops::bit_copy;
use crate::rt::{BitSlice, CodecError, OpenTypeLenPredictor};

/// Validated byte slice guaranteeing at least 8 trailing readable padding bytes beyond `data_len`.
///
/// Allows [`BitReader::from_padded`] to execute unaligned 64-bit big-endian loads unconditionally
/// without per-refill tail bounds branching.
#[derive(Copy, Clone, Debug)]
pub struct PaddedSlice<'a> {
    buf: &'a [u8],
    data_len: usize,
}

impl<'a> PaddedSlice<'a> {
    /// Minimum trailing readable padding bytes required beyond `data_len`.
    pub const PAD_BYTES: usize = 8;

    /// Constructs a `PaddedSlice` if `buf.len() >= data_len + 8`, returning `None` otherwise.
    #[inline]
    pub const fn from_padded(buf: &'a [u8], data_len: usize) -> Option<Self> {
        match data_len.checked_add(Self::PAD_BYTES) {
            Some(min_len) if buf.len() >= min_len => Some(Self { buf, data_len }),
            _ => None,
        }
    }

    /// Returns the logical data slice (`&buf[..data_len]`).
    #[inline]
    pub fn as_bytes(&self) -> &'a [u8] {
        &self.buf[..self.data_len]
    }

    /// Returns the logical byte length excluding trailing padding.
    #[inline]
    pub const fn data_len(&self) -> usize {
        self.data_len
    }

    /// Returns the full backing slice including trailing padding bytes.
    #[inline]
    pub const fn backing_slice(&self) -> &'a [u8] {
        self.buf
    }
}

/// Default maximum ASN.1 container nesting depth enforced by [`BitReader::enter_depth`].
pub const MAX_NESTING_DEPTH: u16 = 64;

/// Private `(u64, u8)` `ScalarPair` status tags for cold extensible-read [`BitReader`] slow paths
/// so `rustc` returns results in registers (`RAX:RDX` on x86_64, `X0:X1` on aarch64) instead of
/// hidden `sret` stack slots.
const READ_STATUS_OK: u8 = 0;
const READ_STATUS_EXT: u8 = 1;
const READ_STATUS_EOF: u8 = 2;
const READ_STATUS_INVALID: u8 = 3;

const _: () = {
    // Guarantees `(u64, Option<CodecError>)` fits in a 2-register `ScalarPair` (`RAX:RDX` / `X0:W1`).
    assert!(core::mem::size_of::<Option<CodecError>>() == 1);
};

#[cold]
#[inline]
const fn unlikely_read_err(e: CodecError) -> Result<u64, CodecError> {
    Err(e)
}

#[cold]
#[inline(never)]
fn decode_read_status_err_cold(status: u8) -> CodecError {
    if status == READ_STATUS_EOF {
        CodecError::UnexpectedEof
    } else {
        CodecError::InvalidConstraint
    }
}

/// 64-bit MSB-first sliding bit-accumulator reader.
///
/// Invariant:
/// - `bit_buf` holds `bits_left` (`0..=64`) valid unread bits MSB-aligned in bits
///   `[64 - bits_left .. 64)`; all lower bits `[0 .. 64 - bits_left)` are strictly zero.
/// - `loaded_bits == (byte_pos * 8).min(total_bits) <= total_bits <= data_len * 8`, and
///   `data_len <= buf.len()`.
/// - `bits_left as usize <= loaded_bits` and `bits_left as usize <= remaining_bits()`, so
///   `bits_left >= n` on the fast path is both necessary and sufficient to guarantee `n` valid
///   unread bits without checking `total_bits` or updating a separate `bits_read` counter.
/// - If `has_tail_pad` is true, `buf.len() >= data_len + 8`.
#[derive(Clone, Debug)]
pub struct BitReader<'a> {
    buf: &'a [u8],
    data_len: usize,
    byte_pos: usize,
    bit_buf: u64,
    bits_left: u32,
    total_bits: usize,
    loaded_bits: usize,
    has_tail_pad: bool,
    depth: u16,
}

impl<'a> BitReader<'a> {
    /// Creates a `BitReader` over the entire byte slice `buf`.
    #[inline]
    pub const fn new(buf: &'a [u8]) -> Self {
        let data_len = buf.len();
        Self {
            buf,
            data_len,
            byte_pos: 0,
            bit_buf: 0,
            bits_left: 0,
            total_bits: data_len.saturating_mul(8),
            loaded_bits: 0,
            has_tail_pad: false,
            depth: 0,
        }
    }

    /// Creates a `BitReader` restricted to the valid bit length of `slice`.
    ///
    /// Unconditionally clamps `slice.bit_len` to `slice.bytes.len() * 8` so that even a manually
    /// constructed [`BitSlice`] with an oversized `bit_len` preserves `data_len <= buf.len()`.
    #[inline]
    pub const fn from_bit_slice(slice: BitSlice<'a>) -> Self {
        let max_bits = slice.bytes.len().saturating_mul(8);
        let raw_bits = slice.bit_len as usize;
        let total_bits = if raw_bits <= max_bits {
            raw_bits
        } else {
            max_bits
        };
        let data_len = total_bits.div_ceil(8);
        let has_tail_pad = match data_len.checked_add(PaddedSlice::PAD_BYTES) {
            Some(min_len) => slice.bytes.len() >= min_len,
            None => false,
        };
        Self {
            buf: slice.bytes,
            data_len,
            byte_pos: 0,
            bit_buf: 0,
            bits_left: 0,
            total_bits,
            loaded_bits: 0,
            has_tail_pad,
            depth: 0,
        }
    }

    /// Creates a `BitReader` over a [`PaddedSlice`], enabling the branchless 64-bit refill fast path.
    #[inline]
    pub const fn from_padded(padded: PaddedSlice<'a>) -> Self {
        Self {
            buf: padded.buf,
            data_len: padded.data_len,
            byte_pos: 0,
            bit_buf: 0,
            bits_left: 0,
            total_bits: padded.data_len.saturating_mul(8),
            loaded_bits: 0,
            has_tail_pad: true,
            depth: 0,
        }
    }

    /// Creates a `BitReader` over `buf` inheriting the parent container's nesting `depth`
    /// so `MAX_NESTING_DEPTH` recursion DoS protection cannot be bypassed across Open Type
    /// or fragmented sub-readers.
    #[inline]
    pub const fn new_with_depth(buf: &'a [u8], depth: u16) -> Self {
        let mut r = Self::new(buf);
        r.depth = depth;
        r
    }

    /// Returns the current bit offset from the start of the stream.
    #[inline]
    pub const fn bit_pos(&self) -> usize {
        self.loaded_bits - (self.bits_left as usize)
    }

    /// Returns the number of unread bits remaining in the stream.
    #[inline]
    pub const fn remaining_bits(&self) -> usize {
        (self.total_bits - self.loaded_bits) + (self.bits_left as usize)
    }

    /// Returns `true` if the reader is currently positioned on an octet boundary.
    #[inline]
    pub const fn is_octet_aligned(&self) -> bool {
        (self.bit_pos() & 7) == 0
    }

    /// Increments the current container nesting depth, returning [`CodecError::DepthExceeded`]
    /// when `self.depth >= MAX_NESTING_DEPTH`.
    #[inline(always)]
    pub fn enter_depth(&mut self) -> Result<(), CodecError> {
        if self.depth >= MAX_NESTING_DEPTH {
            return Err(CodecError::DepthExceeded);
        }
        self.depth += 1;
        Ok(())
    }

    /// Decrements the current container nesting depth (saturating at zero).
    #[inline(always)]
    pub fn exit_depth(&mut self) {
        self.depth = self.depth.saturating_sub(1);
    }

    /// Returns the current container nesting depth.
    #[inline(always)]
    pub const fn depth(&self) -> u16 {
        self.depth
    }

    /// Inline 8-byte fast refill core: loads up to 8 big-endian bytes when `has_tail_pad || avail >= 8`
    /// with zero function calls, outlining only the `< 8`-byte end-of-buffer tail to `load_refill_tail_cold`.
    ///
    /// Maintains the core invariant `bits_left <= remaining_bits()` by clamping the loaded bit count
    /// to `total_bits` on any trailing partial byte from [`Self::from_bit_slice`].
    #[inline(always)]
    fn refill_inline_fast(&mut self) {
        if self.bits_left > 56 || self.byte_pos >= self.data_len {
            return;
        }
        let avail = self.data_len - self.byte_pos;
        let free_bytes = ((64 - self.bits_left) >> 3) as usize;
        // SAFETY: `self.byte_pos < self.data_len <= self.buf.len()`, `avail = data_len - byte_pos >= 1`,
        // `free_bytes = (64 - bits_left) / 8 in 1..=8`.
        let ptr = unsafe { self.buf.as_ptr().add(self.byte_pos) };
        let (raw_word, take_bytes) = if self.has_tail_pad || avail >= 8 {
            let n = free_bytes.min(avail);
            // SAFETY: `has_tail_pad || avail >= 8` guarantees 8 readable bytes at `ptr`.
            let raw = u64::from_be(unsafe { core::ptr::read_unaligned(ptr.cast::<u64>()) });
            (raw, n)
        } else {
            // SAFETY: `1 <= avail < 8`, `free_bytes in 1..=8`, and `ptr` is valid for `avail` bytes.
            unsafe { load_refill_tail_cold(ptr, avail, free_bytes) }
        };
        let new_byte_pos = self.byte_pos + take_bytes;
        let new_loaded = (new_byte_pos * 8).min(self.total_bits);
        let take_bits = (new_loaded - self.loaded_bits) as u32;
        if take_bits > 0 {
            let shift = 64 - take_bits;
            let word = (raw_word >> shift) << shift;
            self.bit_buf |= word >> self.bits_left;
            self.bits_left += take_bits;
        }
        self.byte_pos = new_byte_pos;
        self.loaded_bits = new_loaded;
    }

    /// Refills `bit_buf` so it holds at least 57 bits whenever enough unread bytes remain.
    #[inline]
    pub fn refill(&mut self) {
        self.refill_inline_fast();
    }

    /// Reads a single bit (`true` for `1`, `false` for `0`).
    #[inline(always)]
    pub fn read_bit(&mut self) -> Result<bool, CodecError> {
        // Invariant: `bits_left <= remaining_bits()`, so `bits_left != 0` proves >= 1 valid bit.
        if self.bits_left != 0 {
            let bit = (self.bit_buf >> 63) != 0;
            self.bit_buf <<= 1;
            self.bits_left -= 1;
            return Ok(bit);
        }
        self.read_bit_slow()
    }

    #[cold]
    #[inline(never)]
    fn read_bit_slow(&mut self) -> Result<bool, CodecError> {
        let avail = self.data_len - self.byte_pos;
        if avail < 9 || self.bits_left != 0 {
            return self.read_bit_tail_cold();
        }
        // SAFETY: `avail = data_len - byte_pos >= 9 > 8`, so 8 bytes at `byte_pos` are strictly
        // in bounds of `self.buf`, and `(byte_pos + 8) < data_len` guarantees
        // `(byte_pos + 8) * 8 <= (data_len - 1) * 8 < total_bits`.
        let raw = u64::from_be(unsafe {
            core::ptr::read_unaligned(self.buf.as_ptr().add(self.byte_pos).cast::<u64>())
        });
        let new_byte_pos = self.byte_pos + 8;
        self.byte_pos = new_byte_pos;
        self.loaded_bits = new_byte_pos * 8;
        self.bit_buf = raw << 1;
        self.bits_left = 63;
        Ok((raw >> 63) != 0)
    }

    #[cold]
    #[inline(never)]
    fn read_bit_tail_cold(&mut self) -> Result<bool, CodecError> {
        if self.remaining_bits() == 0 {
            return Err(CodecError::UnexpectedEof);
        }
        if self.bits_left == 0 {
            self.refill_inline_fast();
        }
        let bit = (self.bit_buf >> 63) != 0;
        self.bit_buf <<= 1;
        self.bits_left -= 1;
        Ok(bit)
    }

    /// Reads `n` (`0..=64`) MSB-first unsigned bits into a `u64`.
    #[inline(always)]
    pub fn read_bits(&mut self, n: u32) -> Result<u64, CodecError> {
        // Invariant: `bits_left <= remaining_bits()`, so `n <= bits_left` proves >= n valid bits.
        if n.wrapping_sub(1) < 63 && n <= self.bits_left {
            let val = self.bit_buf >> (64 - n);
            self.bit_buf <<= n;
            self.bits_left -= n;
            return Ok(val);
        }
        let (val, err) = self.read_bits_slow(n);
        if let Some(e) = err {
            unlikely_read_err(e)
        } else {
            Ok(val)
        }
    }

    /// Fast one-shot reader for extensible UPER root fields (`ext_bit (1)` followed by `bits`
    /// (`1..=56`) when `ext == 0`).
    ///
    /// Returns `Ok(Some(val))` when `ext == 0` (consuming `1 + bits` in a single accumulator
    /// shift/advance), or `Ok(None)` when `ext == 1` (consuming only the 1 extension bit).
    #[inline(always)]
    pub fn read_ext_zero_then_bits(&mut self, bits: u32) -> Result<Option<u64>, CodecError> {
        let total = bits + 1;
        if bits.wrapping_sub(1) < 56 && total <= self.bits_left {
            let top = self.bit_buf;
            if (top as i64) >= 0 {
                let val = (top << 1) >> (64 - bits);
                self.bit_buf = top << total;
                self.bits_left -= total;
                return Ok(Some(val));
            }
            self.bit_buf = top << 1;
            self.bits_left -= 1;
            return Ok(None);
        }
        let (val, status) = self.read_ext_zero_then_bits_slow(bits);
        if status == READ_STATUS_OK {
            Ok(Some(val))
        } else if status == READ_STATUS_EXT {
            Ok(None)
        } else {
            Err(decode_read_status_err_cold(status))
        }
    }

    #[cold]
    #[inline(never)]
    fn read_ext_zero_then_bits_slow(&mut self, bits: u32) -> (u64, u8) {
        match self.read_bit() {
            Ok(true) => (0, READ_STATUS_EXT),
            Ok(false) => {
                if bits.wrapping_sub(1) < 63 && bits <= self.bits_left {
                    let val = self.bit_buf >> (64 - bits);
                    self.bit_buf <<= bits;
                    self.bits_left -= bits;
                    (val, READ_STATUS_OK)
                } else {
                    let (val, err) = self.read_bits_slow(bits);
                    match err {
                        None => (val, READ_STATUS_OK),
                        Some(CodecError::UnexpectedEof) => (0, READ_STATUS_EOF),
                        Some(_) => (0, READ_STATUS_INVALID),
                    }
                }
            }
            Err(_) => (0, READ_STATUS_EOF),
        }
    }

    /// Fast one-shot reader fusing a `prefix_bits` (`1..=55`) fixed prefix with an immediately
    /// following extensible UPER root field (`ext_bit (1)` + `root_bits` (`1..=55`) when
    /// `ext == 0`, with `prefix_bits + 1 + root_bits <= 56`).
    ///
    /// Returns `Ok((prefix, Some(root_val)))` when `ext == 0` (consuming `prefix_bits + 1 + root_bits`
    /// in a single accumulator check/shift), or `Ok((prefix, None))` when `ext == 1` (consuming
    /// strictly `prefix_bits + 1` bits so the caller can decode the cold extension value).
    #[inline(always)]
    pub fn read_prefix_and_ext_zero_bits(
        &mut self,
        prefix_bits: u32,
        root_bits: u32,
    ) -> Result<(u64, Option<u64>), CodecError> {
        let total = prefix_bits.saturating_add(1).saturating_add(root_bits);
        if prefix_bits.wrapping_sub(1) < 55
            && root_bits.wrapping_sub(1) < 55
            && total <= 56
            && total <= self.bits_left
        {
            let top = self.bit_buf;
            let prefix = top >> (64 - prefix_bits);
            let after_prefix = top << prefix_bits;
            if (after_prefix as i64) >= 0 {
                let root = (after_prefix << 1) >> (64 - root_bits);
                self.bit_buf = top << total;
                self.bits_left -= total;
                return Ok((prefix, Some(root)));
            }
            self.bit_buf = after_prefix << 1;
            self.bits_left -= prefix_bits + 1;
            return Ok((prefix, None));
        }
        if prefix_bits.saturating_add(root_bits) <= 64 {
            let (packed, status) =
                self.read_prefix_and_ext_zero_bits_slow(prefix_bits, root_bits);
            if status == READ_STATUS_OK {
                let (prefix, root) = if root_bits == 64 {
                    (0, packed)
                } else {
                    (packed >> root_bits, packed & ((1u64 << root_bits) - 1))
                };
                return Ok((prefix, Some(root)));
            }
            if status == READ_STATUS_EXT {
                return Ok((packed, None));
            }
            return Err(decode_read_status_err_cold(status));
        }
        let prefix = self.read_bits(prefix_bits)?;
        let root = self.read_ext_zero_then_bits(root_bits)?;
        Ok((prefix, root))
    }

    #[cold]
    #[inline(never)]
    fn read_prefix_and_ext_zero_bits_slow(&mut self, prefix_bits: u32, root_bits: u32) -> (u64, u8) {
        debug_assert!(prefix_bits.saturating_add(root_bits) <= 64);
        let prefix = match self.read_bits(prefix_bits) {
            Ok(v) => v,
            Err(CodecError::UnexpectedEof) => return (0, READ_STATUS_EOF),
            Err(_) => return (0, READ_STATUS_INVALID),
        };
        match self.read_ext_zero_then_bits(root_bits) {
            Ok(Some(root)) => {
                let packed = if root_bits == 64 {
                    root
                } else {
                    (prefix << root_bits) | root
                };
                (packed, READ_STATUS_OK)
            }
            Ok(None) => (prefix, READ_STATUS_EXT),
            Err(CodecError::UnexpectedEof) => (0, READ_STATUS_EOF),
            Err(_) => (0, READ_STATUS_INVALID),
        }
    }

    #[cold]
    #[inline(never)]
    fn read_bits_slow(&mut self, n: u32) -> (u64, Option<CodecError>) {
        if n.wrapping_sub(1) >= 56 {
            return self.read_bits_wide_or_zero_cold(n);
        }
        let avail = self.data_len - self.byte_pos;
        if avail < 9 || self.bits_left >= n {
            return self.read_bits_tail_cold(n);
        }
        let free_bytes = ((64 - self.bits_left) >> 3) as usize;
        // SAFETY: `avail = data_len - byte_pos >= 9 > 8 >= free_bytes >= 1`, so 8 bytes at
        // `byte_pos` are strictly in bounds of `self.buf`, and `new_byte_pos < data_len` guarantees
        // `new_byte_pos * 8 <= (data_len - 1) * 8 < total_bits`.
        let raw = u64::from_be(unsafe {
            core::ptr::read_unaligned(self.buf.as_ptr().add(self.byte_pos).cast::<u64>())
        });
        let take_bits = (free_bytes as u32) * 8;
        let shift = 64 - take_bits;
        let word = (raw >> shift) << shift;
        let new_buf = self.bit_buf | (word >> self.bits_left);
        let new_left = self.bits_left + take_bits;
        let new_byte_pos = self.byte_pos + free_bytes;
        self.byte_pos = new_byte_pos;
        self.loaded_bits = new_byte_pos * 8;
        let val = new_buf >> (64 - n);
        self.bit_buf = new_buf << n;
        self.bits_left = new_left - n;
        (val, None)
    }

    /// Cold sibling tail handler for `read_bits_slow` on final `<= 8`-byte buffer tails or EOF.
    #[cold]
    #[inline(never)]
    fn read_bits_tail_cold(&mut self, n: u32) -> (u64, Option<CodecError>) {
        if (n as usize) > self.remaining_bits() {
            return (0, Some(CodecError::UnexpectedEof));
        }
        if self.bits_left < n {
            self.refill_inline_fast();
        }
        let val = self.bit_buf >> (64 - n);
        self.bit_buf <<= n;
        self.bits_left -= n;
        (val, None)
    }

    /// Cold edge handler for `read_bits` when `n == 0` or `n >= 57` (`57..=64` or invalid `> 64`).
    #[cold]
    #[inline(never)]
    fn read_bits_wide_or_zero_cold(&mut self, n: u32) -> (u64, Option<CodecError>) {
        if n == 0 {
            return (0, None);
        }
        if n > 64 {
            return (0, Some(CodecError::InvalidConstraint));
        }
        if (n as usize) > self.remaining_bits() {
            return (0, Some(CodecError::UnexpectedEof));
        }
        if self.bits_left < 32 {
            self.refill_inline_fast();
        }
        let hi = self.bit_buf >> 32;
        self.bit_buf <<= 32;
        self.bits_left -= 32;
        let lo_bits = n - 32;
        if self.bits_left < lo_bits {
            self.refill_inline_fast();
        }
        let lo = self.bit_buf >> (64 - lo_bits);
        self.bit_buf <<= lo_bits;
        self.bits_left -= lo_bits;
        ((hi << lo_bits) | lo, None)
    }

    /// Reads `n` (`0..=128`) MSB-first unsigned bits into a `u128`.
    #[inline]
    pub fn read_bits_u128(&mut self, n: u32) -> Result<u128, CodecError> {
        if n == 0 {
            return Ok(0);
        }
        if n > 128 {
            return Err(CodecError::InvalidConstraint);
        }
        if (n as usize) > self.remaining_bits() {
            return Err(CodecError::UnexpectedEof);
        }
        if n <= 64 {
            return Ok(self.read_bits(n)? as u128);
        }
        let hi = self.read_bits(64)? as u128;
        let lo_bits = n - 64;
        let lo = self.read_bits(lo_bits)? as u128;
        Ok((hi << lo_bits) | lo)
    }

    /// Peeks at the next `n` (`0..=64`) MSB-first bits without advancing the stream position.
    #[inline]
    pub fn peek_bits(&mut self, n: u32) -> Result<u64, CodecError> {
        if n == 0 {
            return Ok(0);
        }
        if n > 64 {
            return Err(CodecError::InvalidConstraint);
        }
        if (n as usize) > self.remaining_bits() {
            return Err(CodecError::UnexpectedEof);
        }
        if n <= 56 {
            if self.bits_left < n {
                self.refill();
            }
            return Ok(self.bit_buf >> (64 - n));
        }
        let mut copy = self.clone();
        copy.read_bits(n)
    }

    /// Advances to the next octet boundary (no-op if already octet-aligned).
    #[inline]
    pub fn align_to_octet(&mut self) -> Result<(), CodecError> {
        // Since `pos = loaded_bits - bits_left`, the padding to the next octet boundary is
        // `pad = (-pos) & 7 = (bits_left - loaded_bits) & 7`.
        // Proof `pad <= bits_left` <=> `pad <= remaining_bits()`:
        //   - If `byte_pos < data_len`, `loaded_bits = byte_pos * 8` is octet-aligned, so
        //     `pad = bits_left & 7 <= bits_left <= remaining_bits()`.
        //   - If `byte_pos == data_len`, `loaded_bits == total_bits`, so
        //     `remaining_bits() == total_bits - (loaded_bits - bits_left) == bits_left`.
        let pad = self.bits_left.wrapping_sub(self.loaded_bits as u32) & 7;
        if pad == 0 {
            return Ok(());
        }
        if pad > self.bits_left {
            return Err(CodecError::UnexpectedEof);
        }
        self.bit_buf <<= pad;
        self.bits_left -= pad;
        Ok(())
    }

    /// Aligns to the next octet boundary and reads a single octet, refilling `bit_buf` if empty
    /// to prime subsequent bitfield reads (e.g. `ProcedureCode` followed by `Criticality`).
    #[inline]
    pub fn read_aligned_u8(&mut self) -> Result<u8, CodecError> {
        self.align_to_octet()?;
        Ok(self.read_bits(8)? as u8)
    }

    /// Aligns to the next octet boundary and reads a single octet without triggering an 8-byte
    /// refill when `bit_buf` is empty (ideal for APER Open Type length headers immediately
    /// followed by zero-copy payload slicing).
    #[inline]
    pub fn read_aligned_u8_no_refill(&mut self) -> Result<u8, CodecError> {
        self.align_to_octet()?;
        if self.bits_left >= 8 {
            let b = (self.bit_buf >> 56) as u8;
            self.bit_buf <<= 8;
            self.bits_left -= 8;
            return Ok(b);
        }
        if self.remaining_bits() < 8 {
            return Err(CodecError::UnexpectedEof);
        }
        // Because `bit_pos()` is octet-aligned and `remaining_bits() >= 8`, `bits_left < 8`
        // implies `byte_pos < data_len`, `bits_left == 0`, and `byte_pos == bit_pos() >> 3`.
        debug_assert_eq!(self.bits_left, 0);
        let idx = self.byte_pos;
        // SAFETY: `remaining_bits() >= 8` and `bits_left == 0` guarantees
        // `idx = loaded_bits / 8 < total_bits / 8 <= data_len <= buf.len()`.
        let b = unsafe { *self.buf.get_unchecked(idx) };
        self.byte_pos = idx + 1;
        self.loaded_bits += 8;
        Ok(b)
    }

    /// Aligns to the next octet boundary and reads a big-endian `u16` (16 bits).
    #[inline]
    pub fn read_aligned_u16_be(&mut self) -> Result<u16, CodecError> {
        self.align_to_octet()?;
        Ok(self.read_bits(16)? as u16)
    }

    /// Zero-copy borrows `len` octet-aligned bytes directly from the input buffer, preserving
    /// any remaining prefetched bits in `bit_buf` when `len * 8 < bits_left`.
    ///
    /// Returns [`CodecError::InvalidLayout`] if the reader is not currently octet-aligned.
    #[inline]
    pub fn read_aligned_bytes(&mut self, len: usize) -> Result<&'a [u8], CodecError> {
        let pos = self.bit_pos();
        if (pos & 7) != 0 {
            return Err(CodecError::InvalidLayout);
        }
        let bit_len = len.checked_mul(8).ok_or(CodecError::UnexpectedEof)?;
        if bit_len > self.remaining_bits() {
            return Err(CodecError::UnexpectedEof);
        }
        let start = pos >> 3;
        let end = start + len;
        let slice = &self.buf[start..end];
        if bit_len < self.bits_left as usize {
            let shift = bit_len as u32;
            self.bit_buf <<= shift;
            self.bits_left -= shift;
        } else {
            self.byte_pos = end;
            self.loaded_bits = end * 8;
            self.bit_buf = 0;
            self.bits_left = 0;
        }
        Ok(slice)
    }

    /// Zero-copy borrows `len` octet-aligned bytes as both a sub-[`BitReader`] (inheriting
    /// tail-padding availability and nesting depth from `self`) and the raw `&'a [u8]` slice.
    ///
    /// Returns [`CodecError::InvalidLayout`] if the reader is not currently octet-aligned.
    #[inline]
    pub fn read_aligned_sub_reader(
        &mut self,
        len: usize,
    ) -> Result<(BitReader<'a>, &'a [u8]), CodecError> {
        let pos = self.bit_pos();
        if (pos & 7) != 0 {
            return Err(CodecError::InvalidLayout);
        }
        let bit_len = len.checked_mul(8).ok_or(CodecError::UnexpectedEof)?;
        if bit_len > self.remaining_bits() {
            return Err(CodecError::UnexpectedEof);
        }
        let start = pos >> 3;
        let end = start + len;
        let raw = &self.buf[start..end];
        let sub_buf = &self.buf[start..];
        let has_tail_pad = match len.checked_add(PaddedSlice::PAD_BYTES) {
            Some(min_len) => sub_buf.len() >= min_len,
            None => false,
        };
        if bit_len < self.bits_left as usize {
            let shift = bit_len as u32;
            self.bit_buf <<= shift;
            self.bits_left -= shift;
        } else {
            self.byte_pos = end;
            self.loaded_bits = end * 8;
            self.bit_buf = 0;
            self.bits_left = 0;
        }
        let sub = BitReader {
            buf: sub_buf,
            data_len: len,
            byte_pos: 0,
            bit_buf: 0,
            bits_left: 0,
            total_bits: bit_len,
            loaded_bits: 0,
            has_tail_pad,
            depth: self.depth,
        };
        Ok((sub, raw))
    }

    /// Resynchronizes the internal accumulator state to an exact bit position `new_pos <= total_bits`.
    #[inline]
    fn seek_bit_pos(&mut self, new_pos: usize) {
        debug_assert!(new_pos <= self.total_bits);
        let byte_idx = new_pos >> 3;
        let rem = (new_pos & 7) as u32;
        if rem == 0 {
            self.byte_pos = byte_idx;
            self.loaded_bits = new_pos;
            self.bit_buf = 0;
            self.bits_left = 0;
        } else {
            let b = self.buf[byte_idx];
            let next_byte = byte_idx + 1;
            let next_loaded = (next_byte * 8).min(self.total_bits);
            let valid_bits = (next_loaded - new_pos) as u32;
            self.byte_pos = next_byte;
            self.loaded_bits = next_loaded;
            if valid_bits > 0 {
                let shifted = (b as u64) << (56 + rem);
                let clear_shift = 64 - valid_bits;
                self.bit_buf = (shifted >> clear_shift) << clear_shift;
                self.bits_left = valid_bits;
            } else {
                self.bit_buf = 0;
                self.bits_left = 0;
            }
        }
    }

    /// Copies `dst.len()` potentially non-octet-aligned bytes into `dst`.
    ///
    /// Uses the 64-bit register accumulator for short (`<= 8 B`) slices (keeping `bit_buf` hot
    /// without invoking `copy_bits_unaligned` or `seek_bit_pos`), and SIMD `ops::bit_copy` for
    /// larger unaligned buffers.
    #[inline]
    pub fn read_unaligned_bytes(&mut self, dst: &mut [u8]) -> Result<(), CodecError> {
        let len = dst.len();
        if len == 0 {
            return Ok(());
        }
        if len <= 7 {
            let val = self.read_bits((len as u32) * 8)?;
            let be = val.to_be_bytes();
            dst.copy_from_slice(&be[8 - len..]);
            return Ok(());
        }
        if self.is_octet_aligned() {
            let slice = self.read_aligned_bytes(len)?;
            dst.copy_from_slice(slice);
            return Ok(());
        }
        if len == 8 {
            let val = self.read_bits(64)?;
            dst.copy_from_slice(&val.to_be_bytes());
            return Ok(());
        }
        let bit_len = len.checked_mul(8).ok_or(CodecError::UnexpectedEof)?;
        if bit_len > self.remaining_bits() {
            return Err(CodecError::UnexpectedEof);
        }
        let pos = self.bit_pos();
        bit_copy::copy_bits_unaligned(&self.buf[..self.data_len], pos, dst, 0, bit_len);
        self.seek_bit_pos(pos + bit_len);
        Ok(())
    }

    /// Reads `dst.len()` potentially non-octet-aligned bytes directly into uninitialized storage,
    /// returning the fully initialized byte slice without prior zero-filling.
    #[inline]
    pub fn read_unaligned_bytes_uninit<'d>(
        &mut self,
        dst: &'d mut [core::mem::MaybeUninit<u8>],
    ) -> Result<&'d mut [u8], CodecError> {
        let len = dst.len();
        if len == 0 {
            return Ok(&mut []);
        }
        if len <= 7 {
            let val = self.read_bits((len as u32) * 8)?;
            let be = val.to_be_bytes();
            // SAFETY: `len <= 7`, `be[8 - len..8]` has `len` initialized bytes, and `dst` has
            // `len` disjoint writable bytes.
            unsafe {
                core::ptr::copy_nonoverlapping(
                    be.as_ptr().add(8 - len),
                    dst.as_mut_ptr().cast::<u8>(),
                    len,
                );
                return Ok(core::slice::from_raw_parts_mut(
                    dst.as_mut_ptr().cast::<u8>(),
                    len,
                ));
            }
        }
        if self.is_octet_aligned() {
            let slice = self.read_aligned_bytes(len)?;
            // SAFETY: `slice.len() == len == dst.len()` and `dst` is disjoint writable storage.
            unsafe {
                core::ptr::copy_nonoverlapping(
                    slice.as_ptr(),
                    dst.as_mut_ptr().cast::<u8>(),
                    len,
                );
                return Ok(core::slice::from_raw_parts_mut(
                    dst.as_mut_ptr().cast::<u8>(),
                    len,
                ));
            }
        }
        if len == 8 {
            let val = self.read_bits(64)?;
            let be = val.to_be_bytes();
            // SAFETY: `dst.len() == 8` and `be` has 8 initialized bytes.
            unsafe {
                core::ptr::copy_nonoverlapping(be.as_ptr(), dst.as_mut_ptr().cast::<u8>(), 8);
                return Ok(core::slice::from_raw_parts_mut(
                    dst.as_mut_ptr().cast::<u8>(),
                    8,
                ));
            }
        }
        let bit_len = len.checked_mul(8).ok_or(CodecError::UnexpectedEof)?;
        if bit_len > self.remaining_bits() {
            return Err(CodecError::UnexpectedEof);
        }
        let pos = self.bit_pos();
        let init = bit_copy::copy_unaligned_bytes_uninit(&self.buf[..self.data_len], pos, dst);
        self.seek_bit_pos(pos + bit_len);
        Ok(init)
    }

    /// Skips `n` bits in O(1) time.
    #[inline]
    pub fn skip_bits(&mut self, n: usize) -> Result<(), CodecError> {
        if n > self.remaining_bits() {
            return Err(CodecError::UnexpectedEof);
        }
        if n == 0 {
            return Ok(());
        }
        if n <= self.bits_left as usize {
            let n32 = n as u32;
            if n32 == 64 {
                self.bit_buf = 0;
                self.bits_left = 0;
            } else {
                self.bit_buf <<= n32;
                self.bits_left -= n32;
            }
        } else {
            self.seek_bit_pos(self.bit_pos() + n);
        }
        Ok(())
    }
}

/// 64-bit MSB-first sliding bit-accumulator writer.
///
/// Accumulates written bits in a 64-bit register and flushes 8 bytes at a time in big-endian order.
/// Supports zero-`memmove` in-place Open Type length encoding via [`OpenTypeLenPredictor`].
#[derive(Debug)]
pub struct BitWriter<'a> {
    buf: &'a mut [u8],
    byte_pos: usize,
    bit_buf: u64,
    /// Number of free (unwritten) low bits in `bit_buf`, strictly maintained in `1..=64`
    /// (`64` means `bit_buf == 0` / empty). Storing `bits_free` lets `write_bits` compute both
    /// the shift amount and updated count in a single `sub` with only 1 live register across the
    /// flush branch, and collapses `align_to_octet_zero` to `bits_free & !7`.
    bits_free: u32,
}

impl<'a> BitWriter<'a> {
    /// Creates a new `BitWriter` writing into `buf`.
    #[inline]
    pub fn new(buf: &'a mut [u8]) -> Self {
        Self {
            buf,
            byte_pos: 0,
            bit_buf: 0,
            bits_free: 64,
        }
    }

    /// Returns the number of valid high bits currently buffered in `bit_buf` (`0..=63`).
    #[inline(always)]
    const fn bits_used(&self) -> u32 {
        64 - self.bits_free
    }

    /// Returns the total number of bits written so far.
    #[inline]
    pub const fn bit_pos(&self) -> usize {
        self.byte_pos * 8 + (self.bits_used() as usize)
    }

    /// Returns `true` if the writer is currently positioned on an octet boundary.
    #[inline]
    pub const fn is_octet_aligned(&self) -> bool {
        (self.bits_free & 7) == 0
    }

    /// Flushes all whole bytes currently buffered in `bit_buf` into `self.buf`, leaving
    /// `0 <= self.bits_used() < 8` (`57 <= self.bits_free <= 64`).
    #[inline]
    fn flush_full_bytes(&mut self) -> Result<(), CodecError> {
        let full_bytes = (self.bits_used() >> 3) as usize;
        if full_bytes > 0 {
            let end = self
                .byte_pos
                .checked_add(full_bytes)
                .ok_or(CodecError::BufferTooSmall)?;
            if end > self.buf.len() {
                return Err(CodecError::BufferTooSmall);
            }
            let be = self.bit_buf.to_be_bytes();
            self.buf[self.byte_pos..end].copy_from_slice(&be[..full_bytes]);
            self.byte_pos = end;
            let shift = (full_bytes as u32) * 8;
            self.bit_buf <<= shift;
            self.bits_free += shift;
        }
        Ok(())
    }

    /// Flushes all 64 bits of `self.bit_buf` to `self.buf` and resets `bit_buf` / `bits_free`.
    #[cold]
    #[inline(never)]
    fn flush_word_64(&mut self) -> Result<(), CodecError> {
        let end = self
            .byte_pos
            .checked_add(8)
            .ok_or(CodecError::BufferTooSmall)?;
        if end > self.buf.len() {
            return Err(CodecError::BufferTooSmall);
        }
        self.buf[self.byte_pos..end].copy_from_slice(&self.bit_buf.to_be_bytes());
        self.byte_pos = end;
        self.bit_buf = 0;
        self.bits_free = 64;
        Ok(())
    }

    /// Cold exact-tail byte flush for the final `< 8` bytes of an output buffer.
    #[cold]
    #[inline(never)]
    fn flush_tail_bytes_cold(&mut self, bytes: usize) -> Result<(), CodecError> {
        let end = self
            .byte_pos
            .checked_add(bytes)
            .ok_or(CodecError::BufferTooSmall)?;
        if end > self.buf.len() {
            return Err(CodecError::BufferTooSmall);
        }
        let be = self.bit_buf.to_be_bytes();
        self.buf[self.byte_pos..end].copy_from_slice(&be[..bytes]);
        self.byte_pos = end;
        Ok(())
    }

    /// Fast APER-oriented flush of all whole bytes in `bit_buf` using a single 64-bit big-endian
    /// unaligned store whenever `>= 8` bytes remain in `self.buf`.
    #[inline]
    fn flush_full_bytes_fast(&mut self) -> Result<(), CodecError> {
        let full_bytes = (self.bits_used() >> 3) as usize;
        if full_bytes > 0 {
            if self.buf.len().saturating_sub(self.byte_pos) >= 8 {
                // SAFETY: `self.buf.len() - self.byte_pos >= 8` guarantees 8 writable bytes
                // within our exclusively owned `&mut [u8]`. Any trailing bytes beyond
                // `byte_pos + full_bytes` are overwritten by subsequent writes or excluded on finish.
                unsafe {
                    core::ptr::write_unaligned(
                        self.buf.as_mut_ptr().add(self.byte_pos).cast::<u64>(),
                        self.bit_buf.to_be(),
                    );
                }
                self.byte_pos += full_bytes;
            } else {
                self.flush_tail_bytes_cold(full_bytes)?;
            }
            let shift = (full_bytes as u32) * 8;
            self.bit_buf <<= shift;
            self.bits_free += shift;
        }
        Ok(())
    }

    /// Writes a single bit (`true` -> `1`, `false` -> `0`).
    #[inline]
    pub fn write_bit(&mut self, bit: bool) -> Result<(), CodecError> {
        self.write_bits(bit as u64, 1)
    }

    /// Writes the low `n` (`0..=64`) bits of `val` in MSB-first order.
    ///
    /// Keeps the 8-byte overflow flush inline (with zero opaque `&mut self` calls) so LLVM
    /// register-promotes `bit_buf` and `bits_free` across consecutive fields in unrolled structs
    /// and preserves zero-push leaf functions.
    #[inline]
    pub fn write_bits(&mut self, val: u64, n: u32) -> Result<(), CodecError> {
        if n == 0 {
            return Ok(());
        }
        if n > 64 {
            return Err(CodecError::InvalidConstraint);
        }
        let masked = if n == 64 { val } else { val & ((1u64 << n) - 1) };
        // Invariant: `1 <= self.bits_free <= 64` and `1 <= n <= 64`, so
        // `rem = (self.bits_free as i32) - (n as i32)` lies in `-63..=63`.
        // When `rem > 0`, `rem` is directly both the shift amount and the updated `bits_free`,
        // consuming `self.bits_free` in one `sub` with only 1 live register across the branch.
        let rem = (self.bits_free as i32) - (n as i32);
        if rem > 0 {
            let rem_u = rem as u32;
            self.bit_buf |= masked << rem_u;
            self.bits_free = rem_u;
            return Ok(());
        }
        let end = self
            .byte_pos
            .checked_add(8)
            .ok_or(CodecError::BufferTooSmall)?;
        if end > self.buf.len() {
            return Err(CodecError::BufferTooSmall);
        }
        let overflow = (-rem) as u32;
        let word = self.bit_buf | (masked >> overflow);
        // SAFETY: `end = self.byte_pos + 8 <= self.buf.len()`, so 8 bytes starting at `byte_pos`
        // lie strictly within our exclusively owned `self.buf`.
        unsafe {
            core::ptr::write_unaligned(
                self.buf.as_mut_ptr().add(self.byte_pos).cast::<u64>(),
                word.to_be(),
            );
        }
        self.byte_pos = end;
        if overflow == 0 {
            self.bit_buf = 0;
            self.bits_free = 64;
        } else {
            let next_free = 64 - overflow;
            self.bit_buf = masked << next_free;
            self.bits_free = next_free;
        }
        Ok(())
    }

    /// Writes the low `n` (`0..=128`) bits of `val` in MSB-first order.
    #[inline]
    pub fn write_bits_u128(&mut self, val: u128, n: u32) -> Result<(), CodecError> {
        if n == 0 {
            return Ok(());
        }
        if n > 128 {
            return Err(CodecError::InvalidConstraint);
        }
        if n <= 64 {
            return self.write_bits(val as u64, n);
        }
        let lo_bits = n - 64;
        self.write_bits((val >> lo_bits) as u64, 64)?;
        self.write_bits(val as u64, lo_bits)
    }

    /// Pads with zero bits to the next octet boundary (no-op if already octet-aligned).
    #[inline]
    pub fn align_to_octet_zero(&mut self) -> Result<(), CodecError> {
        // Rounding `bits_free` down to a multiple of 8 pads `bits_free & 7` zero bits (the lower
        // `bits_free` bits of `bit_buf` are strictly zero). `aligned_free == 0` means the padded
        // word reached 64 bits and must be flushed.
        let aligned_free = self.bits_free & !7;
        if aligned_free > 0 {
            self.bits_free = aligned_free;
            return Ok(());
        }
        self.flush_word_64()
    }

    /// Aligns to the next octet boundary with zero padding and writes a single octet.
    #[inline]
    pub fn write_aligned_u8(&mut self, val: u8) -> Result<(), CodecError> {
        self.align_to_octet_zero()?;
        self.write_bits(val as u64, 8)
    }

    /// Aligns to the next octet boundary with zero padding and writes a big-endian `u16`.
    #[inline]
    pub fn write_aligned_u16_be(&mut self, val: u16) -> Result<(), CodecError> {
        self.align_to_octet_zero()?;
        self.write_bits(val as u64, 16)
    }

    /// Copies `src` directly into the output buffer when octet-aligned.
    ///
    /// Returns [`CodecError::InvalidLayout`] if the writer is not currently octet-aligned.
    #[inline]
    pub fn write_aligned_bytes(&mut self, src: &[u8]) -> Result<(), CodecError> {
        if !self.is_octet_aligned() {
            return Err(CodecError::InvalidLayout);
        }
        if src.is_empty() {
            return Ok(());
        }
        self.flush_full_bytes()?;
        let end = self
            .byte_pos
            .checked_add(src.len())
            .ok_or(CodecError::BufferTooSmall)?;
        if end > self.buf.len() {
            return Err(CodecError::BufferTooSmall);
        }
        self.buf[self.byte_pos..end].copy_from_slice(src);
        self.byte_pos = end;
        Ok(())
    }

    /// Writes `bit_len` (`0..=64`) MSB-first bits packed in big-endian order from `bytes` directly
    /// into the 64-bit bit accumulator without flushing or calling `ops::bit_copy`.
    ///
    /// Callers must ensure `bytes.len() >= bit_len.div_ceil(8)`.
    #[inline]
    pub fn write_short_bits_be(&mut self, bytes: &[u8], bit_len: u32) -> Result<(), CodecError> {
        debug_assert!(bit_len <= 64);
        if bit_len == 0 {
            return Ok(());
        }
        let byte_len = (bit_len as usize).div_ceil(8);
        let word = pack_short_be_u64(&bytes[..byte_len]);
        let pad = ((byte_len as u32) * 8) - bit_len;
        self.write_bits(word >> pad, bit_len)
    }

    /// Writes `src` at the current (possibly non-octet-aligned) bit offset.
    ///
    /// Uses the 64-bit register accumulator for short (`<= 8 B`) slices (avoiding flushes and
    /// `copy_bits_unaligned`), and SIMD `ops::bit_copy` for larger unaligned buffers.
    #[inline]
    pub fn write_unaligned_bytes(&mut self, src: &[u8]) -> Result<(), CodecError> {
        let len = src.len();
        if len == 0 {
            return Ok(());
        }
        if len <= 8 {
            let word = pack_short_be_u64(src);
            return self.write_bits(word, (len as u32) * 8);
        }
        if self.is_octet_aligned() {
            return self.write_aligned_bytes(src);
        }
        self.flush_full_bytes()?;
        let used = self.bits_used();
        debug_assert!((1..8).contains(&used));
        let cur_bit = self.byte_pos * 8 + (used as usize);
        let bit_len = len.checked_mul(8).ok_or(CodecError::BufferTooSmall)?;
        let end_bit = cur_bit.checked_add(bit_len).ok_or(CodecError::BufferTooSmall)?;
        let end_bytes = end_bit.div_ceil(8);
        if end_bytes > self.buf.len() {
            return Err(CodecError::BufferTooSmall);
        }
        self.buf[self.byte_pos] = (self.bit_buf >> 56) as u8;
        self.buf[end_bytes - 1] = 0;
        bit_copy::copy_bits_unaligned(src, 0, self.buf, cur_bit, bit_len);
        self.byte_pos = end_bytes - 1;
        self.bit_buf = (self.buf[self.byte_pos] as u64) << 56;
        Ok(())
    }

    /// Flushes all pending bits (zero-padding any trailing partial octet) and returns the written
    /// byte slice along with the exact unpadded bit length.
    #[inline]
    pub fn finish_bit_len(&mut self) -> Result<(&'a [u8], usize), CodecError> {
        let total_bits = self.bit_pos();
        self.flush_full_bytes()?;
        if self.bits_free < 64 {
            if self.byte_pos >= self.buf.len() {
                return Err(CodecError::BufferTooSmall);
            }
            self.buf[self.byte_pos] = (self.bit_buf >> 56) as u8;
            self.byte_pos += 1;
            self.bit_buf = 0;
            self.bits_free = 64;
        }
        let written = self.byte_pos;
        let full = core::mem::take(&mut self.buf);
        self.byte_pos = 0;
        Ok((&full[..written], total_bits))
    }

    /// Flushes all pending bits (zero-padding any trailing partial octet) and returns the written
    /// byte slice.
    #[inline]
    pub fn finish_bytes(&mut self) -> Result<&'a [u8], CodecError> {
        self.finish_bit_len().map(|(slice, _)| slice)
    }

    /// Fast APER-oriented finish flushing all pending bits in a single 64-bit big-endian store
    /// whenever `>= 8` bytes remain in `self.buf`, with an outlined cold fallback for tight tails.
    #[inline]
    pub fn finish_bit_len_fast(&mut self) -> Result<(&'a [u8], usize), CodecError> {
        let total_bits = self.bit_pos();
        let used = self.bits_used();
        if used > 0 {
            let bytes = (used as usize).div_ceil(8);
            if self.buf.len().saturating_sub(self.byte_pos) >= 8 {
                // SAFETY: `self.buf.len() - self.byte_pos >= 8` guarantees 8 writable bytes
                // within our exclusively owned `&mut [u8]`. Lower bits of `self.bit_buf` are
                // already zero-padded, and bytes beyond `byte_pos + bytes` are excluded from the
                // returned slice.
                unsafe {
                    core::ptr::write_unaligned(
                        self.buf.as_mut_ptr().add(self.byte_pos).cast::<u64>(),
                        self.bit_buf.to_be(),
                    );
                }
                self.byte_pos += bytes;
            } else {
                self.flush_tail_bytes_cold(bytes)?;
            }
            self.bit_buf = 0;
            self.bits_free = 64;
        }
        let written = self.byte_pos;
        let full = core::mem::take(&mut self.buf);
        self.byte_pos = 0;
        Ok((&full[..written], total_bits))
    }

    /// Fast APER-oriented finish returning only the written byte slice.
    #[inline]
    pub fn finish_bytes_fast(&mut self) -> Result<&'a [u8], CodecError> {
        self.finish_bit_len_fast().map(|(slice, _)| slice)
    }

    /// Encodes an ITU-T X.691 Open Type field in-place using [`OpenTypeLenPredictor`] to achieve
    /// zero-`memmove` steady-state encoding for both `< 128` byte and `128..=16383` byte payloads.
    ///
    /// - Enforces X.691 §11.1.4 (0-bit contained value becomes 1 zero octet `0x00`).
    /// - Handles X.691 §11.9.3.8 fragmentation (`16K`/`32K`/`48K`/`64K` `0xC1..=0xC4` chunks +
    ///   final `< 16K` / `0x00` terminator) in-place with zero heap allocation.
    /// - Supports both APER (`is_aligned_per = true`, octet-aligned header & payload) and UPER
    ///   (`is_aligned_per = false`, unaligned bit-packed header & payload).
    #[inline]
    pub fn encode_open_type_predicted<F>(
        &mut self,
        id: u32,
        predictor: &mut OpenTypeLenPredictor,
        is_aligned_per: bool,
        body_fn: F,
    ) -> Result<(), CodecError>
    where
        F: FnOnce(&mut BitWriter<'_>) -> Result<(), CodecError>,
    {
        if is_aligned_per {
            self.encode_open_type_aper_with_pred(id, predictor, |sub, _| body_fn(sub))
        } else {
            self.encode_open_type_uper_with_pred(id, predictor, |sub, _| body_fn(sub))
        }
    }

    /// Encodes an APER Open Type field in-place, passing `predictor` straight through to `body_fn`
    /// without cloning. Intended for Hot-Guided Open Types.
    #[inline]
    pub fn encode_open_type_aper_with_pred<F>(
        &mut self,
        id: u32,
        predictor: &mut OpenTypeLenPredictor,
        body_fn: F,
    ) -> Result<(), CodecError>
    where
        F: FnOnce(&mut BitWriter<'_>, &mut OpenTypeLenPredictor) -> Result<(), CodecError>,
    {
        self.align_to_octet_zero()?;
        self.flush_full_bytes_fast()?;
        self.encode_open_type_aligned_in_place(id, predictor, body_fn)
    }

    /// Non-monomorphized APER Open Type encoder (`#[inline(never)]`) passing `predictor` straight
    /// through to `body_fn` without cloning. Eliminates per-IE code duplication on Table-mode & cold paths.
    #[inline(never)]
    pub fn encode_open_type_aper_dyn(
        &mut self,
        id: u32,
        predictor: &mut OpenTypeLenPredictor,
        body_fn: &mut dyn FnMut(&mut BitWriter<'_>, &mut OpenTypeLenPredictor) -> Result<(), CodecError>,
    ) -> Result<(), CodecError> {
        self.encode_open_type_aper_with_pred(id, predictor, |sub, pred| body_fn(sub, pred))
    }

    /// Encodes a UPER Open Type field in-place, passing `predictor` straight through to `body_fn`
    /// without cloning. Intended for Hot-Guided Open Types.
    #[inline]
    pub fn encode_open_type_uper_with_pred<F>(
        &mut self,
        id: u32,
        predictor: &mut OpenTypeLenPredictor,
        body_fn: F,
    ) -> Result<(), CodecError>
    where
        F: FnOnce(&mut BitWriter<'_>, &mut OpenTypeLenPredictor) -> Result<(), CodecError>,
    {
        self.flush_full_bytes()?;
        if self.bits_free == 64 {
            self.encode_open_type_aligned_in_place(id, predictor, body_fn)
        } else {
            self.encode_open_type_unaligned_in_place(id, predictor, body_fn)
        }
    }

    /// Non-monomorphized UPER Open Type encoder (`#[inline(never)]`) passing `predictor` straight
    /// through to `body_fn` without cloning. Eliminates per-IE code duplication on Table-mode & cold paths.
    #[inline(never)]
    pub fn encode_open_type_uper_dyn(
        &mut self,
        id: u32,
        predictor: &mut OpenTypeLenPredictor,
        body_fn: &mut dyn FnMut(&mut BitWriter<'_>, &mut OpenTypeLenPredictor) -> Result<(), CodecError>,
    ) -> Result<(), CodecError> {
        self.encode_open_type_uper_with_pred(id, predictor, |sub, pred| body_fn(sub, pred))
    }

    /// Octet-aligned in-place Open Type encoder (used for all APER and octet-aligned UPER calls).
    #[inline]
    fn encode_open_type_aligned_in_place<F>(
        &mut self,
        id: u32,
        predictor: &mut OpenTypeLenPredictor,
        body_fn: F,
    ) -> Result<(), CodecError>
    where
        F: FnOnce(&mut BitWriter<'_>, &mut OpenTypeLenPredictor) -> Result<(), CodecError>,
    {
        debug_assert_eq!(self.bits_free, 64);
        let pred_two = predictor.predict_two_byte(id);
        let hdr_len: usize = if pred_two { 2 } else { 1 };
        let start = self.byte_pos;
        let body_start = start
            .checked_add(hdr_len)
            .ok_or(CodecError::BufferTooSmall)?;
        if body_start > self.buf.len() {
            return Err(CodecError::BufferTooSmall);
        }

        let (mut payload_len, bit_len) = {
            let mut sub = BitWriter::new(&mut self.buf[body_start..]);
            body_fn(&mut sub, predictor)?;
            let (slice, bits) = sub.finish_bit_len_fast()?;
            (slice.len(), bits)
        };

        // X.691 §11.1.4: empty Open Type value encodes as a single zero octet.
        if bit_len == 0 {
            if body_start >= self.buf.len() {
                return Err(CodecError::BufferTooSmall);
            }
            self.buf[body_start] = 0x00;
            payload_len = 1;
        }

        if payload_len < 128 && !pred_two {
            // Fast path: 1B prediction hit — zero memmove, zero predictor cache-line write!
            self.buf[start] = payload_len as u8;
            self.byte_pos = body_start + payload_len;
            Ok(())
        } else {
            self.finish_open_type_aligned_slow(id, predictor, pred_two, start, body_start, payload_len)
        }
    }

    /// Outlined slow path for aligned Open Type header patching (`>= 128B`, misprediction shifts,
    /// and `>= 16384B` fragmentation) to keep Hot-Guided call sites compact in L1i.
    #[cold]
    #[inline(never)]
    fn finish_open_type_aligned_slow(
        &mut self,
        id: u32,
        predictor: &mut OpenTypeLenPredictor,
        pred_two: bool,
        start: usize,
        body_start: usize,
        payload_len: usize,
    ) -> Result<(), CodecError> {
        if payload_len < 128 {
            // Predicted 2B, actual 1B: record misprediction and shift payload left by 1 byte.
            predictor.record(id, payload_len);
            self.buf
                .copy_within(body_start..body_start + payload_len, start + 1);
            self.buf[start] = payload_len as u8;
            self.byte_pos = start + 1 + payload_len;
            Ok(())
        } else if payload_len <= 16383 {
            let hdr = (0x8000u16 | (payload_len as u16)).to_be_bytes();
            if pred_two {
                // Prediction hit (2B): zero memmove, zero predictor write!
                self.buf[start] = hdr[0];
                self.buf[start + 1] = hdr[1];
                self.byte_pos = body_start + payload_len;
            } else {
                // Predicted 1B, actual 2B: record misprediction and shift payload right by 1 byte.
                predictor.record(id, payload_len);
                let end = start
                    .checked_add(2)
                    .and_then(|v| v.checked_add(payload_len))
                    .ok_or(CodecError::BufferTooSmall)?;
                if end > self.buf.len() {
                    return Err(CodecError::BufferTooSmall);
                }
                self.buf
                    .copy_within(body_start..body_start + payload_len, start + 2);
                self.buf[start] = hdr[0];
                self.buf[start + 1] = hdr[1];
                self.byte_pos = end;
            }
            Ok(())
        } else {
            predictor.record(id, payload_len);
            self.fragment_open_type_aligned_cold(start, body_start, payload_len)
        }
    }

    /// Cold X.691 §11.9.3.8 in-place fragmentation for aligned Open Types `>= 16384` octets.
    #[cold]
    #[inline(never)]
    fn fragment_open_type_aligned_cold(
        &mut self,
        start: usize,
        body_start: usize,
        payload_len: usize,
    ) -> Result<(), CodecError> {
        let (c64, m_rem, tail, total_hdr_bytes) = calc_fragment_layout(payload_len);
        let total_len = payload_len
            .checked_add(total_hdr_bytes)
            .ok_or(CodecError::BufferTooSmall)?;
        let end = start
            .checked_add(total_len)
            .ok_or(CodecError::BufferTooSmall)?;
        if end > self.buf.len() {
            return Err(CodecError::BufferTooSmall);
        }

        let mut src = start + total_hdr_bytes;
        self.buf
            .copy_within(body_start..body_start + payload_len, src);
        let mut dst = start;

        for _ in 0..c64 {
            self.buf[dst] = 0xC4;
            dst += 1;
            self.buf.copy_within(src..src + 65536, dst);
            dst += 65536;
            src += 65536;
        }
        if m_rem > 0 {
            self.buf[dst] = 0xC0 | (m_rem as u8);
            dst += 1;
            let sz = m_rem * 16384;
            self.buf.copy_within(src..src + sz, dst);
            dst += sz;
            src += sz;
        }
        if tail < 128 {
            self.buf[dst] = tail as u8;
            dst += 1;
        } else {
            let hdr = (0x8000u16 | (tail as u16)).to_be_bytes();
            self.buf[dst] = hdr[0];
            self.buf[dst + 1] = hdr[1];
            dst += 2;
        }
        if tail > 0 {
            if dst != src {
                self.buf.copy_within(src..src + tail, dst);
            }
            dst += tail;
        }
        debug_assert_eq!(dst, end);
        self.byte_pos = dst;
        Ok(())
    }

    /// Unaligned in-place UPER Open Type encoder when `1 <= self.bits_used() <= 7`.
    fn encode_open_type_unaligned_in_place<F>(
        &mut self,
        id: u32,
        predictor: &mut OpenTypeLenPredictor,
        body_fn: F,
    ) -> Result<(), CodecError>
    where
        F: FnOnce(&mut BitWriter<'_>, &mut OpenTypeLenPredictor) -> Result<(), CodecError>,
    {
        let b = self.bits_used();
        debug_assert!((1..8).contains(&b));
        let p = self.byte_pos;
        let partial = (self.bit_buf >> 56) as u8;
        let pred_two = predictor.predict_two_byte(id);
        let hdr_len: usize = if pred_two { 2 } else { 1 };
        let mut body_start = p
            .checked_add(1 + hdr_len)
            .ok_or(CodecError::BufferTooSmall)?;
        if body_start > self.buf.len() {
            return Err(CodecError::BufferTooSmall);
        }

        let (mut payload_len, bit_len) = {
            let mut sub = BitWriter::new(&mut self.buf[body_start..]);
            body_fn(&mut sub, predictor)?;
            let (slice, bits) = sub.finish_bit_len()?;
            (slice.len(), bits)
        };

        // X.691 §11.1.4: empty Open Type value encodes as a single zero octet.
        if bit_len == 0 {
            if body_start >= self.buf.len() {
                return Err(CodecError::BufferTooSmall);
            }
            self.buf[body_start] = 0x00;
            payload_len = 1;
        }

        predictor.record(id, payload_len);

        if payload_len < 128 {
            let h = payload_len as u8;
            self.buf[p] = partial | (h >> b);
            self.buf[p + 1] = h << (8 - b);
            shift_left_copy_in_place(self.buf, body_start, p + 1, payload_len, b);
            self.byte_pos = p + 1 + payload_len;
            self.bit_buf = (self.buf[self.byte_pos] as u64) << 56;
            Ok(())
        } else if payload_len <= 16383 {
            if body_start < p + 3 {
                let end = p
                    .checked_add(3)
                    .and_then(|v| v.checked_add(payload_len))
                    .ok_or(CodecError::BufferTooSmall)?;
                if end > self.buf.len() {
                    return Err(CodecError::BufferTooSmall);
                }
                self.buf
                    .copy_within(body_start..body_start + payload_len, p + 3);
                body_start = p + 3;
            }
            let [h0, h1] = (0x8000u16 | (payload_len as u16)).to_be_bytes();
            self.buf[p] = partial | (h0 >> b);
            self.buf[p + 1] = (h0 << (8 - b)) | (h1 >> b);
            self.buf[p + 2] = h1 << (8 - b);
            shift_left_copy_in_place(self.buf, body_start, p + 2, payload_len, b);
            self.byte_pos = p + 2 + payload_len;
            self.bit_buf = (self.buf[self.byte_pos] as u64) << 56;
            Ok(())
        } else {
            self.fragment_open_type_unaligned_cold(p, partial, b, body_start, payload_len)
        }
    }

    /// Cold X.691 §11.9.3.8 in-place fragmentation for unaligned UPER Open Types `>= 16384` octets.
    #[cold]
    #[inline(never)]
    fn fragment_open_type_unaligned_cold(
        &mut self,
        p: usize,
        partial: u8,
        b: u32,
        body_start: usize,
        payload_len: usize,
    ) -> Result<(), CodecError> {
        let (c64, m_rem, tail, total_hdr_bytes) = calc_fragment_layout(payload_len);
        let needed = 1usize
            .checked_add(total_hdr_bytes)
            .and_then(|v| v.checked_add(payload_len))
            .ok_or(CodecError::BufferTooSmall)?;
        let end = p.checked_add(needed).ok_or(CodecError::BufferTooSmall)?;
        if end > self.buf.len() {
            return Err(CodecError::BufferTooSmall);
        }

        let mut src = p + 1 + total_hdr_bytes;
        self.buf
            .copy_within(body_start..body_start + payload_len, src);
        let mut dst = p;
        self.buf[dst] = partial;

        for _ in 0..c64 {
            let h = 0xC4u8;
            self.buf[dst] |= h >> b;
            self.buf[dst + 1] = h << (8 - b);
            dst += 1;
            shift_left_copy_in_place(self.buf, src, dst, 65536, b);
            dst += 65536;
            src += 65536;
        }
        if m_rem > 0 {
            let h = 0xC0 | (m_rem as u8);
            self.buf[dst] |= h >> b;
            self.buf[dst + 1] = h << (8 - b);
            dst += 1;
            let sz = m_rem * 16384;
            shift_left_copy_in_place(self.buf, src, dst, sz, b);
            dst += sz;
            src += sz;
        }
        if tail < 128 {
            let h = tail as u8;
            self.buf[dst] |= h >> b;
            self.buf[dst + 1] = h << (8 - b);
            dst += 1;
        } else {
            let [h0, h1] = (0x8000u16 | (tail as u16)).to_be_bytes();
            self.buf[dst] |= h0 >> b;
            self.buf[dst + 1] = (h0 << (8 - b)) | (h1 >> b);
            self.buf[dst + 2] = h1 << (8 - b);
            dst += 2;
        }
        if tail > 0 {
            shift_left_copy_in_place(self.buf, src, dst, tail, b);
            dst += tail;
        }

        self.byte_pos = dst;
        self.bit_buf = (self.buf[dst] as u64) << 56;
        Ok(())
    }
}

/// Computes `(c64_chunks, rem_16k_multiplier, tail_bytes, total_header_bytes)` for X.691 §11.9.3.8.
#[inline]
const fn calc_fragment_layout(payload_len: usize) -> (usize, usize, usize, usize) {
    let c64 = payload_len / 65536;
    let rem = payload_len % 65536;
    let m_rem = rem / 16384;
    let tail = rem % 16384;
    let tail_hdr = if tail < 128 { 1 } else { 2 };
    let total_hdr = c64 + (if m_rem > 0 { 1 } else { 0 }) + tail_hdr;
    (c64, m_rem, tail, total_hdr)
}

/// Forward in-place bit-shifted copy from `buf[src_byte..src_byte + len]` into `(dst_byte, bit b)`.
///
/// Requires `dst_byte < src_byte` and `1 <= b <= 7`, and that `buf[dst_byte]` already contains the
/// valid top `b` bits (with low `8 - b` bits zeroed).
#[inline]
fn shift_left_copy_in_place(
    buf: &mut [u8],
    src_byte: usize,
    dst_byte: usize,
    len: usize,
    b: u32,
) {
    debug_assert!(dst_byte < src_byte);
    debug_assert!((1..8).contains(&b));
    let inv = 8 - b;
    for i in 0..len {
        let x = buf[src_byte + i];
        buf[dst_byte + i] |= x >> b;
        buf[dst_byte + i + 1] = x << inv;
    }
}

/// Packs `1..=8` big-endian bytes from `src` into the low `src.len() * 8` bits of a `u64`
/// without calling `memcpy` or using `unsafe`.
#[inline]
fn pack_short_be_u64(src: &[u8]) -> u64 {
    let n = src.len();
    debug_assert!((1..=8).contains(&n));
    match n {
        1 => src[0] as u64,
        2 => u16::from_be_bytes([src[0], src[1]]) as u64,
        3 => ((src[0] as u64) << 16) | ((src[1] as u64) << 8) | (src[2] as u64),
        4 => u32::from_be_bytes([src[0], src[1], src[2], src[3]]) as u64,
        5..=7 => {
            let hi = u32::from_be_bytes([src[0], src[1], src[2], src[3]]) as u64;
            let lo = u32::from_be_bytes([src[n - 4], src[n - 3], src[n - 2], src[n - 1]]) as u64;
            let rem_bits = ((n - 4) as u32) * 8;
            (hi << rem_bits) | (lo & ((1u64 << rem_bits) - 1))
        }
        8 => u64::from_be_bytes([
            src[0], src[1], src[2], src[3], src[4], src[5], src[6], src[7],
        ]),
        _ => unreachable!(),
    }
}

/// Cold tail loader for unpadded buffers with fewer than 8 unread bytes (`1 <= avail < 8`).
///
/// Loads `n = free_bytes.min(avail)` (`1..=7`) big-endian bytes from `ptr` into an MSB-aligned
/// `u64` (with lower `64 - n * 8` bits strictly zero) and returns `(word, n)` in registers.
///
/// # Safety
/// - `1 <= avail < 8` and `free_bytes` in `1..=8`.
/// - `ptr` must be valid for reads of `avail` bytes.
#[cold]
#[inline(never)]
unsafe fn load_refill_tail_cold(ptr: *const u8, avail: usize, free_bytes: usize) -> (u64, usize) {
    let n = free_bytes.min(avail);
    debug_assert!((1..=7).contains(&n));
    // SAFETY: `1 <= n < 8` and `n <= avail`, so all overlapping loads stay within `[0..n)`.
    let word: u64 = unsafe {
        if n >= 4 {
            let hi = u32::from_be(core::ptr::read_unaligned(ptr.cast::<u32>())) as u64;
            let lo = u32::from_be(core::ptr::read_unaligned(ptr.add(n - 4).cast::<u32>())) as u64;
            (hi << 32) | (lo << (64 - (n as u32) * 8))
        } else if n >= 2 {
            let hi = u16::from_be(core::ptr::read_unaligned(ptr.cast::<u16>())) as u64;
            let lo = (*ptr.add(n - 1)) as u64;
            (hi << 48) | (lo << (64 - (n as u32) * 8))
        } else {
            (*ptr as u64) << 56
        }
    };
    (word, n)
}

