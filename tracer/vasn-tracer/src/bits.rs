//! Shared tracing bit-cursor, bit-writer, BigInt, BER OID/REAL, and hex/binary helpers.

use vasn_value::{BitSpanEntry, NodeId, SpanRole, ValueBuilder};

use crate::diagnostic::{DecodeContext, DecodeErrorKind, DiagnosticSeverity};
use crate::error::TracerError;

/// Ordered tape of atomic bit spans recorded during tracing decode, supporting deferred
/// [`NodeId`] patching for leaf nodes and `CONTAINING` wrappers before replaying into
/// [`ValueBuilder`].
#[derive(Clone, Debug, Default)]
pub struct SpanTape {
    entries: Vec<BitSpanEntry>,
}

impl SpanTape {
    /// Creates an empty [`SpanTape`].
    #[inline]
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns the current entry index (used as a patch mark).
    #[inline]
    pub fn mark(&self) -> usize {
        self.entries.len()
    }

    /// Pushes an atomic span if `bit_len > 0`.
    #[inline]
    pub fn push(&mut self, node_id: NodeId, start_bit: u32, bit_len: u32, role: SpanRole) {
        if bit_len > 0 {
            self.entries
                .push(BitSpanEntry::new(start_bit, bit_len, node_id, role));
        }
    }

    /// Patches all entries in `start..end` whose `node_id` is [`NodeId::INVALID`] to `node_id`.
    #[inline]
    pub fn patch_range(&mut self, start: usize, end: usize, node_id: NodeId) {
        for entry in &mut self.entries[start..end] {
            if !entry.node_id.is_valid() {
                entry.node_id = node_id;
            }
        }
    }

    /// Patches all entries from `mark` to the current end whose `node_id` is [`NodeId::INVALID`].
    #[inline]
    pub fn patch_from(&mut self, mark: usize, node_id: NodeId) {
        let end = self.entries.len();
        self.patch_range(mark, end, node_id);
    }

    /// Replays all recorded spans in order into `builder`.
    pub fn replay_into(self, builder: &mut ValueBuilder) {
        for entry in self.entries {
            builder.record_span_with_flags(
                entry.node_id,
                entry.start_bit,
                entry.bit_len,
                entry.role,
                entry.flags,
            );
        }
    }
}

/// Tracing MSB-first bit-cursor over a PDU byte slice or sub-slice (Open Type / `CONTAINING`).
///
/// Tracks `origin_bit`, `end_bit`, and `pos` in global PDU bit coordinates when `record_spans`
/// is `true`, so inner Open Type and `CONTAINING` decoders record spans directly at their exact
/// global bit positions in the outer [`SpanTape`].
#[derive(Copy, Clone, Debug)]
pub struct TracingBitReader<'a> {
    data: &'a [u8],
    origin_bit: u32,
    end_bit: u32,
    pos: u32,
    record_spans: bool,
}

impl<'a> TracingBitReader<'a> {
    /// Creates a top-level tracing reader spanning `[0, data.len() * 8)`.
    pub fn new(data: &'a [u8]) -> Result<Self, TracerError> {
        let total_bits = u32::try_from(data.len().saturating_mul(8))
            .map_err(|_| TracerError::decode(0, "input PDU exceeds 2^32 bits"))?;
        Ok(Self {
            data,
            origin_bit: 0,
            end_bit: total_bits,
            pos: 0,
            record_spans: true,
        })
    }

    /// Creates a non-recording reader over an owned/reassembled sub-buffer (e.g., fragmented Open Type
    /// or trial `CONTAINING` decode) starting at bit `0` with exact `bit_len`.
    pub fn new_unrecorded(data: &'a [u8], bit_len: u32) -> Self {
        Self {
            data,
            origin_bit: 0,
            end_bit: bit_len,
            pos: 0,
            record_spans: false,
        }
    }

    /// Creates a sub-reader over the contiguous bit range `[start_bit, start_bit + bit_len)`
    /// inside `self.data`, preserving global bit coordinates and `record_spans`.
    pub fn sub_reader(&self, start_bit: u32, bit_len: u32) -> Result<Self, TracerError> {
        let sub_end = start_bit
            .checked_add(bit_len)
            .ok_or_else(|| TracerError::decode(start_bit, "sub-reader bit length overflow"))?;
        if sub_end > self.end_bit {
            return Err(TracerError::decode(
                start_bit,
                format!(
                    "sub-reader range [{start_bit}..{sub_end}) exceeds parent end {}",
                    self.end_bit
                ),
            ));
        }
        Ok(Self {
            data: self.data,
            origin_bit: start_bit,
            end_bit: sub_end,
            pos: start_bit,
            record_spans: self.record_spans,
        })
    }

    /// Returns a clone of this reader with span recording disabled (for trial `CONTAINING` decode).
    #[inline]
    pub const fn without_recording(mut self) -> Self {
        self.record_spans = false;
        self
    }

    /// Returns the current global bit cursor position.
    #[inline]
    pub const fn pos(&self) -> u32 {
        self.pos
    }

    /// Returns the starting bit offset of this reader's slice.
    #[inline]
    pub const fn origin_bit(&self) -> u32 {
        self.origin_bit
    }

    /// Returns the exclusive ending bit offset of this reader's slice.
    #[inline]
    pub const fn end_bit(&self) -> u32 {
        self.end_bit
    }

    /// Returns the number of bits consumed since `origin_bit`.
    #[inline]
    pub const fn consumed_bits(&self) -> u32 {
        self.pos - self.origin_bit
    }

    /// Returns the number of unread bits remaining in this reader's slice.
    #[inline]
    pub const fn remaining_bits(&self) -> u32 {
        self.end_bit - self.pos
    }

    /// Returns `true` if spans should be recorded into the [`SpanTape`].
    #[inline]
    pub const fn is_recording(&self) -> bool {
        self.record_spans
    }

    /// Records a span into `tape` if `self.record_spans` is `true`.
    #[inline]
    pub fn record(&self, tape: &mut SpanTape, node: NodeId, start: u32, len: u32, role: SpanRole) {
        if self.record_spans {
            tape.push(node, start, len, role);
        }
    }

    /// Ensures at least `n` bits remain available in this reader.
    #[inline]
    pub fn ensure(&self, n: u32) -> Result<(), TracerError> {
        if n > self.remaining_bits() {
            return Err(TracerError::decode(
                self.pos,
                format!(
                    "unexpected end of bitstream: need {n} bits, only {} remaining",
                    self.remaining_bits()
                ),
            ));
        }
        Ok(())
    }

    /// Advances the cursor by `n` bits (used after a contiguous sub-reader consumed them).
    #[inline]
    pub fn advance(&mut self, n: u32) -> Result<(), TracerError> {
        self.ensure(n)?;
        self.pos += n;
        Ok(())
    }

    /// Reads 1 bit without recording a span.
    #[inline]
    pub fn read_bit_raw(&mut self) -> Result<bool, TracerError> {
        self.ensure(1)?;
        let byte_idx = (self.pos / 8) as usize;
        let bit_in_byte = 7 - (self.pos % 8);
        let bit = ((self.data[byte_idx] >> bit_in_byte) & 1) != 0;
        self.pos += 1;
        Ok(bit)
    }

    /// Reads 1 bit and records a span with `role` on `node`.
    #[inline]
    pub fn read_bit(
        &mut self,
        tape: &mut SpanTape,
        node: NodeId,
        role: SpanRole,
    ) -> Result<bool, TracerError> {
        let start = self.pos;
        let bit = self.read_bit_raw()?;
        self.record(tape, node, start, 1, role);
        Ok(bit)
    }

    /// Reads `n` bits (`0 <= n <= 64`) big-endian into a `u64` without recording a span.
    pub fn read_bits_u64_raw(&mut self, n: u32) -> Result<u64, TracerError> {
        debug_assert!(n <= 64);
        self.ensure(n)?;
        if n == 0 {
            return Ok(0);
        }
        let mut val = 0u64;
        let mut rem = n;
        while rem > 0 {
            let byte_idx = (self.pos / 8) as usize;
            let bit_off = self.pos % 8;
            let avail = 8 - bit_off;
            let take = rem.min(avail);
            let shift = avail - take;
            let mask = ((1u16 << take) - 1) as u8;
            let chunk = (self.data[byte_idx] >> shift) & mask;
            val = (val << take) | u64::from(chunk);
            self.pos += take;
            rem -= take;
        }
        Ok(val)
    }

    /// Reads `n` bits (`0 <= n <= 64`) and records a span with `role` on `node`.
    #[inline]
    pub fn read_bits_u64(
        &mut self,
        n: u32,
        tape: &mut SpanTape,
        node: NodeId,
        role: SpanRole,
    ) -> Result<u64, TracerError> {
        let start = self.pos;
        let v = self.read_bits_u64_raw(n)?;
        self.record(tape, node, start, n, role);
        Ok(v)
    }

    /// Reads `n` bits (`0 <= n <= 128`) big-endian into a `u128` without recording a span.
    pub fn read_bits_u128_raw(&mut self, n: u32) -> Result<u128, TracerError> {
        debug_assert!(n <= 128);
        self.ensure(n)?;
        if n == 0 {
            return Ok(0);
        }
        if n <= 64 {
            return Ok(u128::from(self.read_bits_u64_raw(n)?));
        }
        let hi_bits = n - 64;
        let hi = u128::from(self.read_bits_u64_raw(hi_bits)?);
        let lo = u128::from(self.read_bits_u64_raw(64)?);
        Ok((hi << 64) | lo)
    }

    /// Reads `n` bits (`0 <= n <= 128`) and records a span with `role` on `node`.
    #[inline]
    pub fn read_bits_u128(
        &mut self,
        n: u32,
        tape: &mut SpanTape,
        node: NodeId,
        role: SpanRole,
    ) -> Result<u128, TracerError> {
        let start = self.pos;
        let v = self.read_bits_u128_raw(n)?;
        self.record(tape, node, start, n, role);
        Ok(v)
    }

    /// APER octet alignment (`X.691 §11.1.4`): skips `(8 - (consumed % 8)) % 8` pad bits
    /// and records [`SpanRole::AlignmentPadding`] if non-zero.
    pub fn align_to_byte(
        &mut self,
        tape: &mut SpanTape,
        node: NodeId,
    ) -> Result<u32, TracerError> {
        let rem = self.consumed_bits() % 8;
        if rem == 0 {
            return Ok(0);
        }
        let pad = 8 - rem;
        let start = self.pos;
        let _pad_bits = self.read_bits_u64_raw(pad)?;
        self.record(tape, node, start, pad, SpanRole::AlignmentPadding);
        Ok(pad)
    }

    /// Reads `n_bytes` bytes (starting at an arbitrary bit position) into a `Vec<u8>` without
    /// recording a span.
    pub fn read_bytes_raw(&mut self, n_bytes: usize) -> Result<Vec<u8>, TracerError> {
        let n_bits = u32::try_from(n_bytes.saturating_mul(8))
            .map_err(|_| TracerError::decode(self.pos, "byte count exceeds u32 bits"))?;
        self.ensure(n_bits)?;
        if n_bytes == 0 {
            return Ok(Vec::new());
        }
        if self.pos % 8 == 0 {
            let start_byte = (self.pos / 8) as usize;
            let slice = &self.data[start_byte..start_byte + n_bytes];
            self.pos += n_bits;
            return Ok(slice.to_vec());
        }
        let mut out = Vec::with_capacity(n_bytes);
        for _ in 0..n_bytes {
            out.push(self.read_bits_u64_raw(8)? as u8);
        }
        Ok(out)
    }

    /// Reads `n_bytes` bytes and records a span with `role` on `node`.
    pub fn read_bytes(
        &mut self,
        n_bytes: usize,
        tape: &mut SpanTape,
        node: NodeId,
        role: SpanRole,
    ) -> Result<Vec<u8>, TracerError> {
        let start = self.pos;
        let out = self.read_bytes_raw(n_bytes)?;
        let n_bits = (n_bytes * 8) as u32;
        self.record(tape, node, start, n_bits, role);
        Ok(out)
    }

    /// Reads `n_bits` bits packed MSB-first into `ceil(n_bits / 8)` octets (trailing unused LSBs
    /// zeroed) without recording a span.
    pub fn read_packed_bits_raw(&mut self, n_bits: u32) -> Result<Vec<u8>, TracerError> {
        self.ensure(n_bits)?;
        if n_bits == 0 {
            return Ok(Vec::new());
        }
        let full_bytes = (n_bits / 8) as usize;
        let rem_bits = n_bits % 8;
        let mut out = Vec::with_capacity(full_bytes + usize::from(rem_bits > 0));
        if self.pos % 8 == 0 && full_bytes > 0 {
            let start_byte = (self.pos / 8) as usize;
            out.extend_from_slice(&self.data[start_byte..start_byte + full_bytes]);
            self.pos += (full_bytes * 8) as u32;
        } else {
            for _ in 0..full_bytes {
                out.push(self.read_bits_u64_raw(8)? as u8);
            }
        }
        if rem_bits > 0 {
            let tail = self.read_bits_u64_raw(rem_bits)? as u8;
            out.push(tail << (8 - rem_bits));
        }
        Ok(out)
    }

    /// Reads `n_bits` bits into a `Vec<bool>` without recording a span.
    pub fn read_bitmap_raw(&mut self, n_bits: usize) -> Result<Vec<bool>, TracerError> {
        let n_u32 = u32::try_from(n_bits)
            .map_err(|_| TracerError::decode(self.pos, "bitmap length exceeds u32"))?;
        self.ensure(n_u32)?;
        let mut bits = Vec::with_capacity(n_bits);
        for _ in 0..n_bits {
            bits.push(self.read_bit_raw()?);
        }
        Ok(bits)
    }

    /// Copies `n_bits` from the current position without advancing the cursor, packed MSB-first.
    pub fn peek_packed_bits(&self, start_bit: u32, n_bits: u32) -> Result<Vec<u8>, TracerError> {
        let mut sub = self.sub_reader(start_bit, n_bits)?;
        sub.read_packed_bits_raw(n_bits)
    }

    /// Consumes and records any trailing padding at the end of an outermost PDU or Open Type.
    ///
    /// - `bit_string_uper = false`: X.691 §11.1.3.1 / §11.1.4 (empty -> 8 zero bits; non-empty -> 0..7 bits).
    /// - `bit_string_uper = true`: X.691 §11.1.3.2 (empty -> 1 zero bit; non-empty -> 0 bits).
    pub fn consume_outermost_padding(
        &mut self,
        tape: &mut SpanTape,
        owner_node: NodeId,
        bit_string_uper: bool,
    ) -> Result<(), TracerError> {
        let consumed = self.consumed_bits();
        let rem = self.remaining_bits();
        if bit_string_uper {
            if consumed == 0 {
                if rem == 1 {
                    let start = self.pos;
                    let _ = self.read_bit_raw()?;
                    self.record(tape, owner_node, start, 1, SpanRole::TrailingPduPadding);
                    return Ok(());
                }
                if rem == 0 {
                    return Ok(());
                }
                return Err(TracerError::decode(
                    self.pos,
                    format!("UPER BIT STRING (CONTAINING) empty PDU expected 1 pad bit, found {rem}"),
                ));
            }
            if rem != 0 {
                return Err(TracerError::decode(
                    self.pos,
                    format!("UPER BIT STRING (CONTAINING) had {rem} unexpected trailing bits"),
                ));
            }
            return Ok(());
        }

        if consumed == 0 {
            if rem == 8 {
                let start = self.pos;
                let _ = self.read_bits_u64_raw(8)?;
                self.record(tape, owner_node, start, 8, SpanRole::TrailingPduPadding);
                return Ok(());
            }
            if rem == 0 {
                return Ok(());
            }
            return Err(TracerError::decode(
                self.pos,
                format!("empty outermost PDU expected 8 zero pad bits (0x00), found {rem} bits"),
            ));
        }

        let expected_pad = (8 - (consumed % 8)) % 8;
        if rem == expected_pad {
            if rem > 0 {
                let start = self.pos;
                let _ = self.read_bits_u64_raw(rem)?;
                self.record(tape, owner_node, start, rem, SpanRole::TrailingPduPadding);
            }
            Ok(())
        } else {
            Err(TracerError::decode(
                self.pos,
                format!(
                    "trailing unconsumed data: {rem} bits remaining after PDU end (expected {expected_pad} pad bits)"
                ),
            ))
        }
    }

    /// Returns the underlying raw byte buffer backing this bit reader.
    #[inline]
    pub const fn data(&self) -> &'a [u8] {
        self.data
    }

    /// Diagnostic-aware APER octet alignment (`X.691 §11.1.4`).
    ///
    /// Checks that skipped alignment padding bits are all zero:
    /// - In [`crate::DecodeMode::Strict`]: non-zero alignment padding records a structured `Error`.
    /// - In [`crate::DecodeMode::Tolerant`]: non-zero alignment padding records a `Warning` and continues.
    pub(crate) fn align_to_byte_diag(
        &mut self,
        tape: &mut SpanTape,
        node: NodeId,
        ctx: &mut DecodeContext<'_>,
    ) -> Result<u32, TracerError> {
        let rem = self.consumed_bits() % 8;
        if rem == 0 {
            return Ok(0);
        }
        let pad = 8 - rem;
        let start = self.pos;
        ctx.active_role = SpanRole::AlignmentPadding;
        let pad_bits = self.read_bits_u64_raw(pad)?;
        self.record(tape, node, start, pad, SpanRole::AlignmentPadding);
        ctx.update_consumed(self.pos);
        if pad_bits != 0 {
            let bin = format!("{pad_bits:0width$b}", width = pad as usize);
            let msg = format!(
                "non-zero APER alignment padding: {pad} pad bit(s) = 0b{bin} (expected all zeros)"
            );
            let severity = if ctx.is_tolerant() {
                DiagnosticSeverity::Warning
            } else {
                DiagnosticSeverity::Error
            };
            let idx = ctx.push_diagnostic(
                severity,
                DecodeErrorKind::NonZeroPadding {
                    padding_bits: pad,
                    raw_value: pad_bits,
                    is_alignment: true,
                },
                start,
                pad,
                SpanRole::AlignmentPadding,
                "X.691 §11.1.4",
                msg.clone(),
                format!("{pad} zero pad bit(s) (0b{})", "0".repeat(pad as usize)),
                format!("0b{bin} (0x{pad_bits:X})"),
                Some(
                    "Peer encoder did not zero-fill APER alignment padding bits. Enable Tolerant mode to downgrade non-zero padding to a warning and continue decoding.".to_owned(),
                ),
                Some(node),
                true,
            );
            if !ctx.is_tolerant() {
                ctx.active_unwind_diag = Some(idx);
                return Err(TracerError::decode(start, msg));
            }
        }
        Ok(pad)
    }

    /// Diagnostic-aware outermost PDU / OpenType trailing padding & trailing-bytes check.
    ///
    /// - Non-zero trailing pad bits (`X.691 §11.1.3.1`): `Error` in Strict mode, `Warning` in Tolerant mode.
    /// - Extra trailing bytes beyond the octet boundary: `Error` in Strict mode, `Warning` in Tolerant mode
    ///   (preserving the complete decoded PDU tree in both cases!).
    pub(crate) fn consume_outermost_padding_diag(
        &mut self,
        tape: &mut SpanTape,
        owner_node: NodeId,
        bit_string_uper: bool,
        ctx: &mut DecodeContext<'_>,
    ) -> Result<(), TracerError> {
        let consumed = self.consumed_bits();
        let rem = self.remaining_bits();
        ctx.active_role = SpanRole::TrailingPduPadding;

        if bit_string_uper {
            if consumed == 0 {
                if rem == 1 {
                    let start = self.pos;
                    let b = u64::from(self.read_bit_raw()?);
                    self.record(tape, owner_node, start, 1, SpanRole::TrailingPduPadding);
                    ctx.update_consumed(self.pos);
                    if b != 0 {
                        let msg = "non-zero UPER empty BIT STRING (CONTAINING) pad bit (expected 0b0, got 0b1)".to_owned();
                        let sev = if ctx.is_tolerant() {
                            DiagnosticSeverity::Warning
                        } else {
                            DiagnosticSeverity::Error
                        };
                        let idx = ctx.push_diagnostic(
                            sev,
                            DecodeErrorKind::NonZeroPadding {
                                padding_bits: 1,
                                raw_value: b,
                                is_alignment: false,
                            },
                            start,
                            1,
                            SpanRole::TrailingPduPadding,
                            "X.691 §11.1.3.2",
                            msg.clone(),
                            "1 zero pad bit (0b0)".to_owned(),
                            "0b1".to_owned(),
                            Some("Enable Tolerant mode to accept non-zero padding bits as a warning.".to_owned()),
                            Some(owner_node),
                            true,
                        );
                        if !ctx.is_tolerant() {
                            ctx.active_unwind_diag = Some(idx);
                            return Err(TracerError::decode(start, msg));
                        }
                    }
                    return Ok(());
                }
                if rem == 0 {
                    return Ok(());
                }
                let start = self.pos;
                let msg = format!(
                    "UPER BIT STRING (CONTAINING) empty PDU expected 1 pad bit, found {rem}"
                );
                let sev = if ctx.is_tolerant() {
                    DiagnosticSeverity::Warning
                } else {
                    DiagnosticSeverity::Error
                };
                let idx = ctx.push_diagnostic(
                    sev,
                    DecodeErrorKind::TrailingBytes {
                        extra_bits: rem,
                        expected_pad_bits: 1,
                    },
                    start,
                    rem,
                    SpanRole::TrailingPduPadding,
                    "X.691 §11.1.3.2",
                    msg.clone(),
                    "1 zero pad bit".to_owned(),
                    format!("{rem} remaining bit(s)"),
                    Some("Enable Tolerant mode to accept trailing bits as a warning.".to_owned()),
                    Some(owner_node),
                    true,
                );
                if !ctx.is_tolerant() {
                    ctx.active_unwind_diag = Some(idx);
                    return Err(TracerError::decode(start, msg));
                }
                return Ok(());
            }
            if rem != 0 {
                let start = self.pos;
                let msg = format!(
                    "UPER BIT STRING (CONTAINING) had {rem} unexpected trailing bits"
                );
                let sev = if ctx.is_tolerant() {
                    DiagnosticSeverity::Warning
                } else {
                    DiagnosticSeverity::Error
                };
                let idx = ctx.push_diagnostic(
                    sev,
                    DecodeErrorKind::TrailingBytes {
                        extra_bits: rem,
                        expected_pad_bits: 0,
                    },
                    start,
                    rem,
                    SpanRole::TrailingPduPadding,
                    "X.691 §11.1.3.2",
                    msg.clone(),
                    "0 trailing bits".to_owned(),
                    format!("{rem} unconsumed bit(s)"),
                    Some("Enable Tolerant mode to accept trailing bits as a warning.".to_owned()),
                    Some(owner_node),
                    true,
                );
                if !ctx.is_tolerant() {
                    ctx.active_unwind_diag = Some(idx);
                    return Err(TracerError::decode(start, msg));
                }
            }
            return Ok(());
        }

        let expected_pad = if consumed == 0 {
            if rem == 0 {
                return Ok(());
            }
            8
        } else {
            (8 - (consumed % 8)) % 8
        };

        if rem < expected_pad {
            let start = self.pos;
            let msg = format!(
                "unexpected end of bitstream: need {expected_pad} bits, only {rem} remaining"
            );
            return Err(TracerError::decode(start, msg));
        }

        if expected_pad > 0 {
            let start = self.pos;
            let pad_bits = self.read_bits_u64_raw(expected_pad)?;
            self.record(tape, owner_node, start, expected_pad, SpanRole::TrailingPduPadding);
            ctx.update_consumed(self.pos);
            if pad_bits != 0 {
                let bin = format!("{pad_bits:0width$b}", width = expected_pad as usize);
                let msg = format!(
                    "non-zero trailing PDU padding: {expected_pad} pad bit(s) = 0b{bin} (expected all zeros)"
                );
                let sev = if ctx.is_tolerant() {
                    DiagnosticSeverity::Warning
                } else {
                    DiagnosticSeverity::Error
                };
                let idx = ctx.push_diagnostic(
                    sev,
                    DecodeErrorKind::NonZeroPadding {
                        padding_bits: expected_pad,
                        raw_value: pad_bits,
                        is_alignment: false,
                    },
                    start,
                    expected_pad,
                    SpanRole::TrailingPduPadding,
                    "X.691 §11.1.3.1",
                    msg.clone(),
                    format!(
                        "{expected_pad} zero pad bit(s) (0b{})",
                        "0".repeat(expected_pad as usize)
                    ),
                    format!("0b{bin} (0x{pad_bits:X})"),
                    Some(
                        "Trailing octet padding bits were non-zero. Enable Tolerant mode to downgrade non-zero padding to a warning.".to_owned(),
                    ),
                    Some(owner_node),
                    true,
                );
                if !ctx.is_tolerant() {
                    ctx.active_unwind_diag = Some(idx);
                    return Err(TracerError::decode(start, msg));
                }
            }
        }

        let extra = self.remaining_bits();
        if extra > 0 {
            let start = self.pos;
            let extra_bytes = extra.div_ceil(8);
            let msg = format!(
                "trailing unconsumed data: {extra} bits ({extra_bytes} byte(s)) remaining after PDU end"
            );
            let sev = if ctx.is_tolerant() {
                DiagnosticSeverity::Warning
            } else {
                DiagnosticSeverity::Error
            };
            let idx = ctx.push_diagnostic(
                sev,
                DecodeErrorKind::TrailingBytes {
                    extra_bits: extra,
                    expected_pad_bits: expected_pad,
                },
                start,
                extra,
                SpanRole::TrailingPduPadding,
                "X.691 §11.1.3.1",
                msg.clone(),
                "0 extra bytes after PDU octet boundary".to_owned(),
                format!("{extra_bytes} extra byte(s) ({extra} bits)"),
                Some(
                    "PDU decoded completely, but extra trailing bytes remain (e.g. capture padding or FCS). Enable Tolerant mode to accept trailing bytes as a warning.".to_owned(),
                ),
                Some(owner_node),
                true,
            );
            if !ctx.is_tolerant() {
                ctx.active_unwind_diag = Some(idx);
                return Err(TracerError::decode(start, msg));
            }
        }

        Ok(())
    }
}

/// MSB-first bit-level encoder buffer.
#[derive(Clone, Debug, Default)]
pub struct BitWriter {
    buf: Vec<u8>,
    bit_len: usize,
}

impl BitWriter {
    /// Creates an empty [`BitWriter`].
    #[inline]
    pub fn new() -> Self {
        Self::default()
    }

    /// Creates a [`BitWriter`] with pre-allocated byte capacity.
    #[inline]
    pub fn with_capacity(bytes: usize) -> Self {
        Self {
            buf: Vec::with_capacity(bytes),
            bit_len: 0,
        }
    }

    /// Returns the total number of bits written so far.
    #[inline]
    pub fn bit_len(&self) -> usize {
        self.bit_len
    }

    /// Appends a single bit.
    #[inline]
    pub fn write_bit(&mut self, bit: bool) {
        let bit_in_byte = self.bit_len % 8;
        if bit_in_byte == 0 {
            self.buf.push(0);
        }
        if bit {
            let last = self.buf.last_mut().expect("buffer non-empty");
            *last |= 1u8 << (7 - bit_in_byte);
        }
        self.bit_len += 1;
    }

    /// Appends the lowest `n` bits (`0 <= n <= 64`) of `val`, MSB-first.
    pub fn write_bits_u64(&mut self, val: u64, n: u32) {
        debug_assert!(n <= 64);
        if n == 0 {
            return;
        }
        let mut rem = n;
        while rem > 0 {
            let bit_off = self.bit_len % 8;
            if bit_off == 0 {
                self.buf.push(0);
            }
            let space = (8 - bit_off) as u32;
            let take = rem.min(space);
            let shift_src = rem - take;
            let mask = if take == 64 { u64::MAX } else { (1u64 << take) - 1 };
            let chunk = ((val >> shift_src) & mask) as u8;
            let shift_dst = space - take;
            let last = self.buf.last_mut().expect("buffer non-empty");
            *last |= chunk << shift_dst;
            self.bit_len += take as usize;
            rem -= take;
        }
    }

    /// Appends the lowest `n` bits (`0 <= n <= 128`) of `val`, MSB-first.
    pub fn write_bits_u128(&mut self, val: u128, n: u32) {
        debug_assert!(n <= 128);
        if n <= 64 {
            self.write_bits_u64(val as u64, n);
        } else {
            let hi_bits = n - 64;
            self.write_bits_u64((val >> 64) as u64, hi_bits);
            self.write_bits_u64(val as u64, 64);
        }
    }

    /// APER octet alignment (`X.691 §11.1.4`): appends `(8 - (bit_len % 8)) % 8` zero bits.
    #[inline]
    pub fn align_to_byte(&mut self) {
        let rem = self.bit_len % 8;
        if rem != 0 {
            self.bit_len += 8 - rem;
        }
    }

    /// Appends raw bytes at any bit alignment (fast-path `extend_from_slice` when byte-aligned).
    pub fn write_bytes(&mut self, bytes: &[u8]) {
        if bytes.is_empty() {
            return;
        }
        if self.bit_len % 8 == 0 {
            self.buf.extend_from_slice(bytes);
            self.bit_len += bytes.len() * 8;
        } else {
            for &b in bytes {
                self.write_bits_u64(u64::from(b), 8);
            }
        }
    }

    /// Appends `bit_len` MSB-first bits from `packed` (`ceil(bit_len / 8)` octets).
    pub fn write_packed_bits(&mut self, packed: &[u8], bit_len: u32) {
        if bit_len == 0 {
            return;
        }
        let full_bytes = (bit_len / 8) as usize;
        let rem_bits = bit_len % 8;
        if full_bytes > 0 {
            self.write_bytes(&packed[..full_bytes]);
        }
        if rem_bits > 0 {
            let last_byte = packed[full_bytes];
            self.write_bits_u64(u64::from(last_byte >> (8 - rem_bits)), rem_bits);
        }
    }

    /// Finalizes an outermost PDU / Open Type / `OCTET STRING (CONTAINING)` per X.691 §11.1.3.1 / §11.1.4:
    /// empty -> `vec![0x00]`, non-empty -> zero-padded to whole octets.
    pub fn finish_outermost_pdu(mut self) -> Vec<u8> {
        if self.bit_len == 0 {
            return vec![0x00];
        }
        self.align_to_byte();
        self.buf
    }

    /// Finalizes a UPER `BIT STRING (CONTAINING T)` inner PDU per X.691 §11.1.3.2:
    /// empty -> 1 zero bit (`([0x00], 1)`), non-empty -> exact unpadded `(bytes, bit_len)`.
    pub fn finish_uper_containing_bitstring(mut self) -> (Vec<u8>, u32) {
        if self.bit_len == 0 {
            self.write_bit(false);
        }
        (self.buf, self.bit_len as u32)
    }

    /// Consumes the writer and returns `(bytes, exact_bit_len)` without extra padding.
    pub fn into_raw(self) -> (Vec<u8>, usize) {
        (self.buf, self.bit_len)
    }
}

/// Computes `ceil(log2(n))` for `n >= 1` (`0` for `n <= 1`).
#[inline]
pub const fn ceil_log2_u128(n: u128) -> u8 {
    if n <= 1 {
        0
    } else {
        (128 - (n - 1).leading_zeros()) as u8
    }
}

/// Encodes a non-negative `u128` into minimum big-endian unsigned octets (`X.691 §11.3.6`).
pub fn encode_min_unsigned_u128(v: u128) -> Vec<u8> {
    if v == 0 {
        return vec![0x00];
    }
    let be = v.to_be_bytes();
    let first_nz = be.iter().position(|&b| b != 0).unwrap_or(15);
    be[first_nz..].to_vec()
}

/// Encodes a signed `i128` into minimum big-endian 2's-complement octets (`X.691 §11.4.6`).
pub fn encode_min_twos_complement_i128(v: i128) -> Vec<u8> {
    let be = v.to_be_bytes();
    let mut start = 0usize;
    while start + 1 < 16 {
        let cur = be[start];
        let next_msb = (be[start + 1] & 0x80) != 0;
        if (cur == 0x00 && !next_msb) || (cur == 0xFF && next_msb) {
            start += 1;
        } else {
            break;
        }
    }
    be[start..].to_vec()
}

/// Strips redundant leading sign-extension octets from a big-endian 2's-complement byte slice (`X.691 §11.4.6`).
pub fn normalize_min_twos_complement(bytes: &[u8]) -> Vec<u8> {
    if bytes.is_empty() {
        return vec![0x00];
    }
    let mut start = 0usize;
    while start + 1 < bytes.len() {
        let cur = bytes[start];
        let next_msb = (bytes[start + 1] & 0x80) != 0;
        if (cur == 0x00 && !next_msb) || (cur == 0xFF && next_msb) {
            start += 1;
        } else {
            break;
        }
    }
    bytes[start..].to_vec()
}

/// Decodes big-endian unsigned octets into `u128` if they fit, returning `None` if `> 128` bits.
pub fn decode_unsigned_be_u128(bytes: &[u8]) -> Option<u128> {
    let first_nz = bytes.iter().position(|&b| b != 0).unwrap_or(bytes.len());
    let sig = &bytes[first_nz..];
    if sig.len() > 16 {
        return None;
    }
    let mut v = 0u128;
    for &b in sig {
        v = (v << 8) | u128::from(b);
    }
    Some(v)
}

/// Decodes big-endian signed 2's-complement octets into `i128` if they fit (`<= 16` significant octets).
pub fn decode_twos_complement_i128(bytes: &[u8]) -> Option<i128> {
    if bytes.is_empty() {
        return Some(0);
    }
    let norm = normalize_min_twos_complement(bytes);
    if norm.len() > 16 {
        return None;
    }
    let negative = (norm[0] & 0x80) != 0;
    let mut buf = if negative { [0xFFu8; 16] } else { [0x00u8; 16] };
    buf[16 - norm.len()..].copy_from_slice(&norm);
    Some(i128::from_be_bytes(buf))
}

/// Adds a signed `i128` lower bound `lb` to an arbitrarily wide big-endian unsigned `offset` byte
/// slice, returning minimal big-endian 2's-complement bytes (for semi-constrained `BigInt`).
pub fn semi_constrained_to_bigint_be(lb: i128, unsigned_offset_be: &[u8]) -> Vec<u8> {
    // Convert unsigned_offset_be into positive 2's-complement bytes (prepend 0x00 if MSB set).
    let mut a = Vec::with_capacity(unsigned_offset_be.len() + 2);
    if unsigned_offset_be.first().is_some_and(|&b| (b & 0x80) != 0) {
        a.push(0x00);
    }
    a.extend_from_slice(unsigned_offset_be);
    let b = lb.to_be_bytes();
    let len = a.len().max(b.len()) + 1;
    let mut pa = vec![0x00u8; len];
    pa[len - a.len()..].copy_from_slice(&a);
    let mut pb = vec![if lb < 0 { 0xFF } else { 0x00 }; len];
    pb[len - b.len()..].copy_from_slice(&b);

    let mut carry = 0u16;
    let mut out = vec![0u8; len];
    for i in (0..len).rev() {
        let sum = u16::from(pa[i]) + u16::from(pb[i]) + carry;
        out[i] = (sum & 0xFF) as u8;
        carry = sum >> 8;
    }
    normalize_min_twos_complement(&out)
}

/// Subtracts `lb` from a big-endian 2's-complement `BigInt`, returning minimum unsigned octets if `>= 0`.
pub fn bigint_sub_lb_unsigned(twos_be: &[u8], lb: i128) -> Result<Vec<u8>, TracerError> {
    if twos_be.is_empty() {
        return Err(TracerError::encode("empty BigInt bytes"));
    }
    let a_neg = (twos_be[0] & 0x80) != 0;
    let neg_lb = lb.wrapping_neg(); // careful if lb == i128::MIN, do explicit subtraction instead
    let b = lb.to_be_bytes();
    let len = twos_be.len().max(16) + 1;
    let mut pa = vec![if a_neg { 0xFF } else { 0x00 }; len];
    pa[len - twos_be.len()..].copy_from_slice(twos_be);
    let mut pb = vec![if lb < 0 { 0xFF } else { 0x00 }; len];
    pb[len - 16..].copy_from_slice(&b);
    let _ = neg_lb;

    let mut borrow = 0i16;
    let mut out = vec![0u8; len];
    for i in (0..len).rev() {
        let diff = i16::from(pa[i]) - i16::from(pb[i]) - borrow;
        if diff < 0 {
            out[i] = (diff + 256) as u8;
            borrow = 1;
        } else {
            out[i] = diff as u8;
            borrow = 0;
        }
    }
    if (out[0] & 0x80) != 0 {
        return Err(TracerError::encode(format!(
            "BigInt value is less than semi-constrained lower bound {lb}"
        )));
    }
    let first_nz = out.iter().position(|&x| x != 0).unwrap_or(out.len() - 1);
    Ok(out[first_nz..].to_vec())
}

/// Converts arbitrary-precision big-endian 2's-complement bytes to canonical base-10 decimal string.
pub fn bigint_be_to_decimal(bytes: &[u8]) -> String {
    if bytes.is_empty() {
        return "0".to_owned();
    }
    let negative = (bytes[0] & 0x80) != 0;
    let mut mag = bytes.to_vec();
    if negative {
        // Two's complement negate: invert bits and add 1.
        let mut carry = 1u16;
        for b in mag.iter_mut().rev() {
            let v = u16::from(!*b) + carry;
            *b = (v & 0xFF) as u8;
            carry = v >> 8;
        }
        if carry != 0 {
            mag.insert(0, carry as u8);
        }
    }
    // Strip leading zero bytes.
    let first_nz = mag.iter().position(|&b| b != 0);
    let Some(start) = first_nz else {
        return "0".to_owned();
    };
    let mut limbs = mag[start..].to_vec();
    let mut digits = Vec::new();
    while !limbs.is_empty() {
        let mut rem = 0u32;
        let mut next = Vec::with_capacity(limbs.len());
        for &b in &limbs {
            let cur = (rem << 8) | u32::from(b);
            let q = (cur / 10) as u8;
            rem = cur % 10;
            if !next.is_empty() || q != 0 {
                next.push(q);
            }
        }
        digits.push((b'0' + rem as u8) as char);
        limbs = next;
    }
    if negative {
        digits.push('-');
    }
    digits.reverse();
    digits.into_iter().collect()
}

/// Parses a canonical signed base-10 decimal string into either `Ok(i128)` or big-endian
/// 2's-complement bytes (if outside `i128` range).
pub enum ParsedInt {
    /// Fits within signed `i128`.
    I128(i128),
    /// Exceeds `i128`; stored as minimal big-endian 2's-complement bytes.
    Big(Vec<u8>),
}

/// Parses an exact base-10 integer string (optional leading `-`, digits only).
pub fn parse_decimal_int(s: &str) -> Result<ParsedInt, TracerError> {
    let trimmed = s.trim();
    if trimmed.is_empty() {
        return Err(TracerError::format("integer", "empty integer string"));
    }
    if let Ok(v) = trimmed.parse::<i128>() {
        return Ok(ParsedInt::I128(v));
    }
    let (negative, digits) = if let Some(rest) = trimmed.strip_prefix('-') {
        (true, rest)
    } else if let Some(rest) = trimmed.strip_prefix('+') {
        (false, rest)
    } else {
        (false, trimmed)
    };
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return Err(TracerError::format(
            "integer",
            format!("invalid integer literal '{s}'"),
        ));
    }
    // Accumulate big-endian unsigned magnitude: mag = mag * 10 + d.
    let mut mag: Vec<u8> = vec![0];
    for b in digits.bytes() {
        let d = u16::from(b - b'0');
        let mut carry = d;
        for byte in mag.iter_mut().rev() {
            let cur = u16::from(*byte) * 10 + carry;
            *byte = (cur & 0xFF) as u8;
            carry = cur >> 8;
        }
        while carry > 0 {
            mag.insert(0, (carry & 0xFF) as u8);
            carry >>= 8;
        }
    }
    // Ensure sign bit is 0 before optional negation.
    if (mag[0] & 0x80) != 0 {
        mag.insert(0, 0x00);
    }
    if negative {
        let mut carry = 1u16;
        for byte in mag.iter_mut().rev() {
            let cur = u16::from(!*byte) + carry;
            *byte = (cur & 0xFF) as u8;
            carry = cur >> 8;
        }
    }
    let norm = normalize_min_twos_complement(&mag);
    if let Some(v) = decode_twos_complement_i128(&norm) {
        Ok(ParsedInt::I128(v))
    } else {
        Ok(ParsedInt::Big(norm))
    }
}

/// Decodes BER/DER `OBJECT IDENTIFIER` (`relative == false`) or `RELATIVE-OID` (`relative == true`)
/// contents octets (`X.690 §8.19–§8.20`) into a canonical dot-separated string.
pub fn decode_ber_oid(bytes: &[u8], relative: bool, bit_offset: u32) -> Result<String, TracerError> {
    if bytes.is_empty() {
        if relative {
            return Ok(String::new());
        }
        return Err(TracerError::decode(
            bit_offset,
            "OBJECT IDENTIFIER contents must not be empty",
        ));
    }
    let mut arcs: Vec<u128> = Vec::new();
    let mut idx = 0usize;
    while idx < bytes.len() {
        let mut subid = 0u128;
        let first_byte = bytes[idx];
        if first_byte == 0x80 {
            return Err(TracerError::decode(
                bit_offset,
                "OID subidentifier has non-minimal leading 0x80 octet",
            ));
        }
        loop {
            if idx >= bytes.len() {
                return Err(TracerError::decode(
                    bit_offset,
                    "truncated VLQ subidentifier in OID",
                ));
            }
            let b = bytes[idx];
            idx += 1;
            subid = subid
                .checked_shl(7)
                .ok_or_else(|| TracerError::decode(bit_offset, "OID subidentifier overflow"))?
                | u128::from(b & 0x7F);
            if (b & 0x80) == 0 {
                break;
            }
        }
        if !relative && arcs.is_empty() {
            if subid < 40 {
                arcs.push(0);
                arcs.push(subid);
            } else if subid < 80 {
                arcs.push(1);
                arcs.push(subid - 40);
            } else {
                arcs.push(2);
                arcs.push(subid - 80);
            }
        } else {
            arcs.push(subid);
        }
    }
    Ok(arcs
        .iter()
        .map(u128::to_string)
        .collect::<Vec<_>>()
        .join("."))
}

/// Encodes a dot-separated `OBJECT IDENTIFIER` or `RELATIVE-OID` string into BER contents octets.
pub fn encode_ber_oid(dotted: &str, relative: bool) -> Result<Vec<u8>, TracerError> {
    let trimmed = dotted.trim();
    if trimmed.is_empty() {
        if relative {
            return Ok(Vec::new());
        }
        return Err(TracerError::encode("OBJECT IDENTIFIER cannot be empty"));
    }
    let mut arcs = Vec::new();
    for part in trimmed.split('.') {
        let arc = part.trim().parse::<u128>().map_err(|_| {
            TracerError::encode(format!("invalid OID arc '{part}' in '{dotted}'"))
        })?;
        arcs.push(arc);
    }

    let mut out = Vec::new();
    let start_idx = if !relative {
        if arcs.len() < 2 {
            return Err(TracerError::encode(format!(
                "OBJECT IDENTIFIER '{dotted}' must have at least 2 arcs"
            )));
        }
        let a0 = arcs[0];
        let a1 = arcs[1];
        if a0 > 2 || (a0 < 2 && a1 >= 40) {
            return Err(TracerError::encode(format!(
                "invalid initial OBJECT IDENTIFIER arcs {a0}.{a1}"
            )));
        }
        push_vlq_u128(&mut out, a0 * 40 + a1);
        2
    } else {
        0
    };

    for &arc in &arcs[start_idx..] {
        push_vlq_u128(&mut out, arc);
    }
    Ok(out)
}

fn push_vlq_u128(out: &mut Vec<u8>, mut v: u128) {
    let mut tmp = [0u8; 20];
    let mut len = 0usize;
    tmp[0] = (v & 0x7F) as u8;
    len += 1;
    v >>= 7;
    while v > 0 {
        tmp[len] = ((v & 0x7F) as u8) | 0x80;
        len += 1;
        v >>= 7;
    }
    for i in (0..len).rev() {
        out.push(tmp[i]);
    }
}

/// Decoded ASN.1 `REAL` value (`X.690 §8.5` / `§11.3`).
#[derive(Copy, Clone, Debug, PartialEq)]
pub enum DecodedReal {
    /// Positive zero `+0.0`.
    PlusZero,
    /// Negative zero `-0.0`.
    MinusZero,
    /// Positive infinity `+INF`.
    PlusInfinity,
    /// Negative infinity `-INF`.
    MinusInfinity,
    /// `NaN`.
    NotANumber,
    /// Finite base-2 real value.
    Base2(f64),
    /// Finite base-10 real value.
    Base10(f64),
}

/// Decodes X.690 BER/CER/DER `REAL` contents octets.
pub fn decode_ber_real(bytes: &[u8]) -> Result<DecodedReal, TracerError> {
    if bytes.is_empty() {
        return Ok(DecodedReal::PlusZero);
    }
    let first = bytes[0];
    if (first & 0x80) != 0 {
        // Binary encoding (X.690 §8.5.7)
        let negative = (first & 0x40) != 0;
        let base_log2: i32 = match (first >> 4) & 0x03 {
            0 => 1, // base 2
            1 => 3, // base 8
            2 => 4, // base 16
            _ => return Err(TracerError::format("REAL", "reserved REAL binary base")),
        };
        let scale = i32::from((first >> 2) & 0x03);
        let (exp_len, exp_start) = match first & 0x03 {
            0 => (1usize, 1usize),
            1 => (2usize, 1usize),
            2 => (3usize, 1usize),
            3 => {
                if bytes.len() < 2 {
                    return Err(TracerError::format("REAL", "truncated REAL exponent length"));
                }
                (usize::from(bytes[1]), 2usize)
            }
            _ => unreachable!(),
        };
        if exp_len == 0 || exp_start + exp_len > bytes.len() {
            return Err(TracerError::format("REAL", "truncated REAL exponent"));
        }
        let exp_bytes = &bytes[exp_start..exp_start + exp_len];
        let exp_i128 = decode_twos_complement_i128(exp_bytes)
            .ok_or_else(|| TracerError::format("REAL", "REAL exponent exceeds i128"))?;
        let mant_bytes = &bytes[exp_start + exp_len..];
        let mut mant = 0.0f64;
        for &b in mant_bytes {
            mant = mant * 256.0 + f64::from(b);
        }
        let total_exp = (exp_i128 as i32)
            .saturating_mul(base_log2)
            .saturating_add(scale);
        let mut val = mant * (2.0f64).powi(total_exp);
        if negative {
            val = -val;
        }
        Ok(DecodedReal::Base2(val))
    } else if (first & 0x40) != 0 {
        // Special real value (X.690 §8.5.9)
        match first {
            0x40 => Ok(DecodedReal::PlusInfinity),
            0x41 => Ok(DecodedReal::MinusInfinity),
            0x42 => Ok(DecodedReal::NotANumber),
            0x43 => Ok(DecodedReal::MinusZero),
            other => Err(TracerError::format(
                "REAL",
                format!("unknown special REAL octet 0x{other:02X}"),
            )),
        }
    } else {
        // Decimal encoding NR1/NR2/NR3 (X.690 §8.5.8)
        let text = core::str::from_utf8(&bytes[1..])
            .map_err(|_| TracerError::format("REAL", "invalid UTF-8 in decimal REAL"))?
            .trim()
            .replace(',', ".");
        let val = text
            .parse::<f64>()
            .map_err(|_| TracerError::format("REAL", format!("invalid decimal REAL '{text}'")))?;
        Ok(DecodedReal::Base10(val))
    }
}

/// Encodes a [`DecodedReal`] into CER/DER X.690 §11.3 contents octets.
pub fn encode_ber_real(val: DecodedReal) -> Vec<u8> {
    match val {
        DecodedReal::PlusZero => Vec::new(),
        DecodedReal::MinusZero => vec![0x43],
        DecodedReal::PlusInfinity => vec![0x40],
        DecodedReal::MinusInfinity => vec![0x41],
        DecodedReal::NotANumber => vec![0x42],
        DecodedReal::Base10(v) => {
            if v == 0.0 {
                return if v.is_sign_negative() {
                    vec![0x43]
                } else {
                    Vec::new()
                };
            }
            let mut out = vec![0x03]; // ISO 6093 NR3
            out.extend_from_slice(format!("{v:E}").as_bytes());
            out
        }
        DecodedReal::Base2(v) => {
            if v.is_nan() {
                return vec![0x42];
            }
            if v.is_infinite() {
                return if v.is_sign_negative() {
                    vec![0x41]
                } else {
                    vec![0x40]
                };
            }
            if v == 0.0 {
                return if v.is_sign_negative() {
                    vec![0x43]
                } else {
                    Vec::new()
                };
            }
            let bits = v.to_bits();
            let negative = (bits >> 63) != 0;
            let biased_exp = ((bits >> 52) & 0x7FF) as i32;
            let frac = bits & ((1u64 << 52) - 1);
            let (mut mant, mut exp) = if biased_exp == 0 {
                (frac, -1022 - 52)
            } else {
                (frac | (1u64 << 52), biased_exp - 1023 - 52)
            };
            // Normalize: make mantissa odd (CER/DER §11.3.1).
            let tz = mant.trailing_zeros();
            mant >>= tz;
            exp += tz as i32;

            let exp_bytes = encode_min_twos_complement_i128(i128::from(exp));
            let mant_bytes = encode_min_unsigned_u128(u128::from(mant));
            let mut header = 0x80u8; // binary, base 2, scale 0
            if negative {
                header |= 0x40;
            }
            let mut out = Vec::new();
            match exp_bytes.len() {
                1 => {
                    out.push(header);
                    out.extend_from_slice(&exp_bytes);
                }
                2 => {
                    out.push(header | 0x01);
                    out.extend_from_slice(&exp_bytes);
                }
                3 => {
                    out.push(header | 0x02);
                    out.extend_from_slice(&exp_bytes);
                }
                n => {
                    out.push(header | 0x03);
                    out.push(n as u8);
                    out.extend_from_slice(&exp_bytes);
                }
            }
            out.extend_from_slice(&mant_bytes);
            out
        }
    }
}

/// Formats bytes as uppercase hexadecimal (no separators).
pub fn bytes_to_upper_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0F) as usize] as char);
    }
    out
}

/// Parses a hexadecimal string (accepting whitespace, colons, optional `0x`, upper/lower case).
pub fn parse_hex_string(s: &str) -> Result<Vec<u8>, TracerError> {
    let cleaned: String = s
        .chars()
        .filter(|c| !c.is_ascii_whitespace() && *c != ':' && *c != '_')
        .collect();
    let hex = cleaned
        .strip_prefix("0x")
        .or_else(|| cleaned.strip_prefix("0X"))
        .unwrap_or(&cleaned);
    if hex.len() % 2 != 0 {
        return Err(TracerError::InvalidHex(format!(
            "hex string must have even length, got {} digits",
            hex.len()
        )));
    }
    let mut out = Vec::with_capacity(hex.len() / 2);
    let bytes = hex.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let hi = hex_nibble(bytes[i])?;
        let lo = hex_nibble(bytes[i + 1])?;
        out.push((hi << 4) | lo);
        i += 2;
    }
    Ok(out)
}

/// Parses a strict hex string (no `0x` or colons; optional whitespace if `allow_ws` is true).
pub fn parse_strict_hex(s: &str, allow_ws: bool) -> Result<Vec<u8>, TracerError> {
    let mut digits = Vec::with_capacity(s.len());
    for b in s.bytes() {
        if allow_ws && b.is_ascii_whitespace() {
            continue;
        }
        digits.push(hex_nibble(b)?);
    }
    if digits.len() % 2 != 0 {
        return Err(TracerError::InvalidHex(format!(
            "hex string must have even number of digits, got {}",
            digits.len()
        )));
    }
    let mut out = Vec::with_capacity(digits.len() / 2);
    for chunk in digits.chunks_exact(2) {
        out.push((chunk[0] << 4) | chunk[1]);
    }
    Ok(out)
}

#[inline]
fn hex_nibble(b: u8) -> Result<u8, TracerError> {
    match b {
        b'0'..=b'9' => Ok(b - b'0'),
        b'a'..=b'f' => Ok(b - b'a' + 10),
        b'A'..=b'F' => Ok(b - b'A' + 10),
        _ => Err(TracerError::InvalidHex(format!(
            "invalid hex character '{}'",
            b as char
        ))),
    }
}

/// Formats MSB-first packed bytes with exact `bit_len` as a `'0'`/`'1'` string.
pub fn bits_to_bin_string(packed: &[u8], bit_len: u32) -> String {
    let mut out = String::with_capacity(bit_len as usize);
    for i in 0..bit_len {
        let byte = packed.get((i / 8) as usize).copied().unwrap_or(0);
        let bit = (byte >> (7 - (i % 8))) & 1;
        out.push(if bit != 0 { '1' } else { '0' });
    }
    out
}

/// Extracts `[start_bit, start_bit + bit_len)` from a raw PDU byte slice as a `'0'`/`'1'` string.
pub fn extract_pdu_bits_string(raw_pdu: &[u8], start_bit: u32, bit_len: u32) -> String {
    let mut out = String::with_capacity(bit_len as usize);
    for offset in 0..bit_len {
        let pos = start_bit + offset;
        let byte = raw_pdu.get((pos / 8) as usize).copied().unwrap_or(0);
        let bit = (byte >> (7 - (pos % 8))) & 1;
        out.push(if bit != 0 { '1' } else { '0' });
    }
    out
}

/// Parses a `'0'`/`'1'` string (ignoring ASCII whitespace if `allow_ws`) into MSB-first packed bytes + `bit_len`.
pub fn parse_bin_string(s: &str, allow_ws: bool) -> Result<(Vec<u8>, u32), TracerError> {
    let mut writer = BitWriter::new();
    for ch in s.chars() {
        match ch {
            '0' => writer.write_bit(false),
            '1' => writer.write_bit(true),
            c if allow_ws && c.is_ascii_whitespace() => {}
            other => {
                return Err(TracerError::format(
                    "BIT STRING",
                    format!("invalid binary character '{other}'"),
                ));
            }
        }
    }
    let (bytes, bit_len) = writer.into_raw();
    Ok((bytes, bit_len as u32))
}

/// Validates that packed bit-string bytes have exact length `ceil(bit_len / 8)` and zero trailing pad bits.
pub fn validate_packed_bit_string(bytes: &[u8], bit_len: u32) -> Result<(), TracerError> {
    let expected_bytes = (bit_len as usize).div_ceil(8);
    if bytes.len() != expected_bytes {
        return Err(TracerError::format(
            "BIT STRING",
            format!(
                "hex byte length {} does not match bitLen {} (expected {} bytes)",
                bytes.len(),
                bit_len,
                expected_bytes
            ),
        ));
    }
    let rem = bit_len % 8;
    if rem != 0 {
        let pad_mask = (1u8 << (8 - rem)) - 1;
        if let Some(&last) = bytes.last() {
            if (last & pad_mask) != 0 {
                return Err(TracerError::format(
                    "BIT STRING",
                    format!(
                        "non-zero trailing pad bits in last octet 0x{last:02X} for bitLen={bit_len}"
                    ),
                ));
            }
        }
    }
    Ok(())
}
