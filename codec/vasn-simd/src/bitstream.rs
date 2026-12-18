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

/// 64-bit MSB-first sliding bit-accumulator reader.
///
/// Invariant:
/// - `bit_buf` holds `bits_left` (`0..=64`) valid unread bits MSB-aligned in bits
///   `[64 - bits_left .. 64)`; all lower bits `[0 .. 64 - bits_left)` are strictly zero.
/// - `bits_read <= total_bits <= data_len * 8`, and `data_len <= buf.len()`.
/// - If `has_tail_pad` is true, `buf.len() >= data_len + 8`.
#[derive(Clone, Debug)]
pub struct BitReader<'a> {
    buf: &'a [u8],
    data_len: usize,
    byte_pos: usize,
    bit_buf: u64,
    bits_left: u32,
    total_bits: usize,
    bits_read: usize,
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
            bits_read: 0,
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
            bits_read: 0,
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
            bits_read: 0,
            has_tail_pad: true,
            depth: 0,
        }
    }

    /// Returns the current bit offset from the start of the stream.
    #[inline]
    pub const fn bit_pos(&self) -> usize {
        self.bits_read
    }

    /// Returns the number of unread bits remaining in the stream.
    #[inline]
    pub const fn remaining_bits(&self) -> usize {
        self.total_bits - self.bits_read
    }

    /// Returns `true` if the reader is currently positioned on an octet boundary.
    #[inline]
    pub const fn is_octet_aligned(&self) -> bool {
        (self.bits_read & 7) == 0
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

    /// Refills `bit_buf` so it holds at least 57 bits whenever enough unread bytes remain.
    #[inline]
    pub fn refill(&mut self) {
        if self.bits_left > 56 || self.byte_pos >= self.data_len {
            return;
        }
        let avail = self.data_len - self.byte_pos;
        if self.has_tail_pad || avail >= 8 {
            // SAFETY: Either `has_tail_pad` guarantees `buf.len() >= data_len + 8` and we checked
            // `byte_pos < data_len` (so `byte_pos + 8 < buf.len()`), or `avail = data_len -
            // byte_pos >= 8` (and `data_len <= buf.len()`). Thus reading 8 unaligned bytes is
            // strictly in bounds.
            let word = u64::from_be(unsafe {
                core::ptr::read_unaligned(self.buf.as_ptr().add(self.byte_pos).cast::<u64>())
            });
            let free_bits = 64 - self.bits_left;
            let take_bytes = ((free_bits >> 3) as usize).min(avail);
            let take_bits = (take_bytes as u32) * 8;
            let right_shift = 64 - take_bits;
            let left_shift = free_bits - take_bits;
            self.bit_buf |= (word >> right_shift) << left_shift;
            self.bits_left += take_bits;
            self.byte_pos += take_bytes;
        } else {
            self.refill_tail();
        }
    }

    /// Cold byte-by-byte refill for the final `< 8` bytes of an unpadded buffer.
    #[cold]
    #[inline(never)]
    fn refill_tail(&mut self) {
        while self.bits_left <= 56 && self.byte_pos < self.data_len {
            let b = self.buf[self.byte_pos] as u64;
            self.byte_pos += 1;
            self.bit_buf |= b << (56 - self.bits_left);
            self.bits_left += 8;
        }
    }

    /// Reads a single bit (`true` for `1`, `false` for `0`).
    #[inline]
    pub fn read_bit(&mut self) -> Result<bool, CodecError> {
        if self.remaining_bits() == 0 {
            return Err(CodecError::UnexpectedEof);
        }
        if self.bits_left == 0 {
            self.refill();
        }
        let bit = (self.bit_buf >> 63) != 0;
        self.bit_buf <<= 1;
        self.bits_left -= 1;
        self.bits_read += 1;
        Ok(bit)
    }

    /// Internal helper reading `n` (`1..=56`) bits after `remaining_bits() >= n` has been checked.
    #[inline]
    fn read_bits_le56_checked(&mut self, n: u32) -> u64 {
        debug_assert!((1..=56).contains(&n));
        if self.bits_left < n {
            self.refill();
        }
        let val = self.bit_buf >> (64 - n);
        self.bit_buf <<= n;
        self.bits_left -= n;
        self.bits_read += n as usize;
        val
    }

    /// Reads `n` (`0..=64`) MSB-first unsigned bits into a `u64`.
    #[inline]
    pub fn read_bits(&mut self, n: u32) -> Result<u64, CodecError> {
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
            return Ok(self.read_bits_le56_checked(n));
        }
        let hi = self.read_bits_le56_checked(32);
        let lo_bits = n - 32;
        let lo = self.read_bits_le56_checked(lo_bits);
        Ok((hi << lo_bits) | lo)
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
        let rem = self.bits_read & 7;
        if rem == 0 {
            return Ok(());
        }
        let pad = 8 - rem;
        if pad > self.remaining_bits() {
            return Err(CodecError::UnexpectedEof);
        }
        let _ = self.read_bits_le56_checked(pad as u32);
        Ok(())
    }

    /// Zero-copy borrows `len` octet-aligned bytes directly from the input buffer.
    ///
    /// Returns [`CodecError::InvalidLayout`] if the reader is not currently octet-aligned.
    #[inline]
    pub fn read_aligned_bytes(&mut self, len: usize) -> Result<&'a [u8], CodecError> {
        if !self.is_octet_aligned() {
            return Err(CodecError::InvalidLayout);
        }
        let bit_len = len.checked_mul(8).ok_or(CodecError::UnexpectedEof)?;
        if bit_len > self.remaining_bits() {
            return Err(CodecError::UnexpectedEof);
        }
        let start = self.bits_read >> 3;
        let end = start + len;
        let slice = &self.buf[start..end];
        self.bits_read += bit_len;
        self.byte_pos = end;
        self.bit_buf = 0;
        self.bits_left = 0;
        Ok(slice)
    }

    /// Resynchronizes the internal accumulator state to an exact bit position `new_pos <= total_bits`.
    #[inline]
    fn seek_bit_pos(&mut self, new_pos: usize) {
        debug_assert!(new_pos <= self.total_bits);
        self.bits_read = new_pos;
        let byte_idx = new_pos >> 3;
        let rem = (new_pos & 7) as u32;
        if rem == 0 {
            self.byte_pos = byte_idx;
            self.bit_buf = 0;
            self.bits_left = 0;
        } else {
            let b = self.buf[byte_idx];
            self.byte_pos = byte_idx + 1;
            self.bit_buf = (b as u64) << (56 + rem);
            self.bits_left = 8 - rem;
        }
    }

    /// Copies `dst.len()` potentially non-octet-aligned bytes into `dst` using SIMD `ops::bit_copy`.
    #[inline]
    pub fn read_unaligned_bytes(&mut self, dst: &mut [u8]) -> Result<(), CodecError> {
        let bit_len = dst.len().checked_mul(8).ok_or(CodecError::UnexpectedEof)?;
        if bit_len > self.remaining_bits() {
            return Err(CodecError::UnexpectedEof);
        }
        if dst.is_empty() {
            return Ok(());
        }
        if self.is_octet_aligned() {
            let slice = self.read_aligned_bytes(dst.len())?;
            dst.copy_from_slice(slice);
            return Ok(());
        }
        bit_copy::copy_bits_unaligned(&self.buf[..self.data_len], self.bits_read, dst, 0, bit_len);
        self.seek_bit_pos(self.bits_read + bit_len);
        Ok(())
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
            self.bits_read += n;
        } else {
            self.seek_bit_pos(self.bits_read + n);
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
    bits_used: u32,
}

impl<'a> BitWriter<'a> {
    /// Creates a new `BitWriter` writing into `buf`.
    #[inline]
    pub fn new(buf: &'a mut [u8]) -> Self {
        Self {
            buf,
            byte_pos: 0,
            bit_buf: 0,
            bits_used: 0,
        }
    }

    /// Returns the total number of bits written so far.
    #[inline]
    pub const fn bit_pos(&self) -> usize {
        self.byte_pos * 8 + (self.bits_used as usize)
    }

    /// Returns `true` if the writer is currently positioned on an octet boundary.
    #[inline]
    pub const fn is_octet_aligned(&self) -> bool {
        (self.bits_used & 7) == 0
    }

    /// Flushes all whole bytes currently buffered in `bit_buf` into `self.buf`, leaving
    /// `0 <= self.bits_used < 8`.
    #[inline]
    fn flush_full_bytes(&mut self) -> Result<(), CodecError> {
        let full_bytes = (self.bits_used >> 3) as usize;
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
            self.bits_used -= shift;
        }
        Ok(())
    }

    /// Writes a single bit (`true` -> `1`, `false` -> `0`).
    #[inline]
    pub fn write_bit(&mut self, bit: bool) -> Result<(), CodecError> {
        self.write_bits(bit as u64, 1)
    }

    /// Writes the low `n` (`0..=64`) bits of `val` in MSB-first order.
    #[inline]
    pub fn write_bits(&mut self, val: u64, n: u32) -> Result<(), CodecError> {
        if n == 0 {
            return Ok(());
        }
        if n > 64 {
            return Err(CodecError::InvalidConstraint);
        }
        let masked = if n == 64 { val } else { val & ((1u64 << n) - 1) };
        let space = 64 - self.bits_used;
        if n < space {
            self.bit_buf |= masked << (space - n);
            self.bits_used += n;
            return Ok(());
        }
        let end = self
            .byte_pos
            .checked_add(8)
            .ok_or(CodecError::BufferTooSmall)?;
        if end > self.buf.len() {
            return Err(CodecError::BufferTooSmall);
        }
        let overflow = n - space;
        let word = self.bit_buf | (masked >> overflow);
        self.buf[self.byte_pos..end].copy_from_slice(&word.to_be_bytes());
        self.byte_pos = end;
        if overflow == 0 {
            self.bit_buf = 0;
            self.bits_used = 0;
        } else {
            self.bit_buf = masked << (64 - overflow);
            self.bits_used = overflow;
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
        let rem = self.bits_used & 7;
        if rem != 0 {
            self.write_bits(0, 8 - rem)?;
        }
        Ok(())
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

    /// Writes `src` at the current (possibly non-octet-aligned) bit offset using SIMD `ops::bit_copy`.
    #[inline]
    pub fn write_unaligned_bytes(&mut self, src: &[u8]) -> Result<(), CodecError> {
        if src.is_empty() {
            return Ok(());
        }
        if self.is_octet_aligned() {
            return self.write_aligned_bytes(src);
        }
        self.flush_full_bytes()?;
        debug_assert!((1..8).contains(&self.bits_used));
        let cur_bit = self.byte_pos * 8 + (self.bits_used as usize);
        let bit_len = src.len().checked_mul(8).ok_or(CodecError::BufferTooSmall)?;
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
        if self.bits_used > 0 {
            if self.byte_pos >= self.buf.len() {
                return Err(CodecError::BufferTooSmall);
            }
            self.buf[self.byte_pos] = (self.bit_buf >> 56) as u8;
            self.byte_pos += 1;
            self.bit_buf = 0;
            self.bits_used = 0;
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
    /// without cloning. Intended for Tier 2 hot Open Types.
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
        self.flush_full_bytes()?;
        self.encode_open_type_aligned_in_place(id, predictor, body_fn)
    }

    /// Non-monomorphized APER Open Type encoder (`#[inline(never)]`) passing `predictor` straight
    /// through to `body_fn` without cloning. Eliminates per-IE code duplication on Tier 0/1 & cold paths.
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
    /// without cloning. Intended for Tier 2 hot Open Types.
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
        if self.bits_used == 0 {
            self.encode_open_type_aligned_in_place(id, predictor, body_fn)
        } else {
            self.encode_open_type_unaligned_in_place(id, predictor, body_fn)
        }
    }

    /// Non-monomorphized UPER Open Type encoder (`#[inline(never)]`) passing `predictor` straight
    /// through to `body_fn` without cloning. Eliminates per-IE code duplication on Tier 0/1 & cold paths.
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
        debug_assert_eq!(self.bits_used, 0);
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

        if payload_len < 128 && !pred_two {
            // Fast path: 1B prediction hit, zero memmove!
            self.buf[start] = payload_len as u8;
            self.byte_pos = body_start + payload_len;
            Ok(())
        } else {
            self.finish_open_type_aligned_slow(pred_two, start, body_start, payload_len)
        }
    }

    /// Outlined slow path for aligned Open Type header patching (`>= 128B`, misprediction shifts,
    /// and `>= 16384B` fragmentation) to keep Tier 2 hot call sites compact in L1i.
    #[cold]
    #[inline(never)]
    fn finish_open_type_aligned_slow(
        &mut self,
        pred_two: bool,
        start: usize,
        body_start: usize,
        payload_len: usize,
    ) -> Result<(), CodecError> {
        if payload_len < 128 {
            // Predicted 2B, actual 1B: shift payload left by 1 byte.
            self.buf
                .copy_within(body_start..body_start + payload_len, start + 1);
            self.buf[start] = payload_len as u8;
            self.byte_pos = start + 1 + payload_len;
            Ok(())
        } else if payload_len <= 16383 {
            let hdr = (0x8000u16 | (payload_len as u16)).to_be_bytes();
            if pred_two {
                // Prediction hit (2B): zero memmove!
                self.buf[start] = hdr[0];
                self.buf[start + 1] = hdr[1];
                self.byte_pos = body_start + payload_len;
            } else {
                // Predicted 1B, actual 2B: shift payload right by 1 byte.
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

    /// Unaligned in-place UPER Open Type encoder when `1 <= self.bits_used <= 7`.
    fn encode_open_type_unaligned_in_place<F>(
        &mut self,
        id: u32,
        predictor: &mut OpenTypeLenPredictor,
        body_fn: F,
    ) -> Result<(), CodecError>
    where
        F: FnOnce(&mut BitWriter<'_>, &mut OpenTypeLenPredictor) -> Result<(), CodecError>,
    {
        let b = self.bits_used;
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
