//! Zero-copy token cursor with checkpoint/rollback, sub-slicing, and furthest-error tracking.

use core::ops::Range;

use crate::error::{FurthestError, PegError};
use crate::span::{ByteSpan, SpannedToken, TokenSpan};

/// Lightweight snapshot of a [`TokenCursor`]'s position for backtracking.
///
/// Rolling back to a [`Checkpoint`] restores only the token position while intentionally
/// preserving the cursor's [`FurthestError`] diagnostic state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Checkpoint {
    pos: usize,
}

impl Checkpoint {
    /// Returns the saved token index.
    #[inline]
    pub const fn pos(self) -> usize {
        self.pos
    }
}

/// Zero-copy cursor over a borrowed slice of [`SpannedToken`]s.
///
/// Supports O(1) LL(1) peeking, checkpoint/rollback backtracking, sub-slice cursors for
/// Phase 2 `WITH SYNTAX` parsing of Phase 1 balanced token captures, and automatic
/// furthest-error tracking for precise diagnostics.
#[derive(Debug, Clone)]
pub struct TokenCursor<'src, T: SpannedToken> {
    tokens: &'src [T],
    pos: usize,
    eof_span: ByteSpan,
    furthest: Option<FurthestError>,
    suppress_furthest: u32,
}

impl<'src, T: SpannedToken> TokenCursor<'src, T> {
    /// Constructs a new cursor positioned at index `0` over `tokens`.
    ///
    /// `eof_span` is reported as the error span when parsing fails at or past the end of input.
    #[inline]
    pub const fn new(tokens: &'src [T], eof_span: ByteSpan) -> Self {
        Self {
            tokens,
            pos: 0,
            eof_span,
            furthest: None,
            suppress_furthest: 0,
        }
    }

    /// Returns the current zero-based token index.
    #[inline]
    pub const fn pos(&self) -> usize {
        self.pos
    }

    /// Returns the total number of tokens in this cursor's slice.
    #[inline]
    pub const fn len(&self) -> usize {
        self.tokens.len()
    }

    /// Returns `true` if the underlying token slice has zero tokens.
    #[inline]
    pub const fn is_empty(&self) -> bool {
        self.tokens.is_empty()
    }

    /// Returns `true` when all tokens in this cursor have been consumed.
    #[inline]
    pub const fn is_eof(&self) -> bool {
        self.pos >= self.tokens.len()
    }

    /// Returns the entire underlying token slice.
    #[inline]
    pub const fn tokens(&self) -> &'src [T] {
        self.tokens
    }

    /// Returns the remaining unconsumed tokens from `pos()` to `len()`.
    #[inline]
    pub fn remaining(&self) -> &'src [T] {
        &self.tokens[self.pos..]
    }

    /// Peeks at the next token without advancing the cursor.
    #[inline]
    pub fn peek(&self) -> Option<&'src T> {
        self.tokens.get(self.pos)
    }

    /// Peeks at the token `offset` positions ahead of `pos()` (`offset == 0` equals [`Self::peek`]).
    #[inline]
    pub fn peek_n(&self, offset: usize) -> Option<&'src T> {
        self.pos.checked_add(offset).and_then(|i| self.tokens.get(i))
    }

    /// Consumes and returns the next token, advancing `pos()` by 1.
    #[inline]
    pub fn advance(&mut self) -> Option<&'src T> {
        let tok = self.tokens.get(self.pos)?;
        self.pos += 1;
        Some(tok)
    }

    /// Returns the slice of tokens consumed from `start` up to the current position `pos()`.
    ///
    /// # Panics
    ///
    /// Panics if `start > self.pos()`.
    #[inline]
    pub fn slice_from(&self, start: usize) -> &'src [T] {
        &self.tokens[start..self.pos]
    }

    /// Returns the [`ByteSpan`] of the next token, or `eof_span` if at EOF.
    #[inline]
    pub fn current_span(&self) -> ByteSpan {
        self.peek().map_or(self.eof_span, SpannedToken::byte_span)
    }

    /// Returns the merged [`ByteSpan`] spanning tokens in `start..self.pos()`, or `current_span()`
    /// if no tokens were consumed since `start`.
    pub fn span_since(&self, start: usize) -> ByteSpan {
        if start < self.pos && self.pos <= self.tokens.len() {
            let first = self.tokens[start].byte_span();
            let last = self.tokens[self.pos - 1].byte_span();
            first.merge(last)
        } else {
            self.current_span()
        }
    }

    /// Returns the [`TokenSpan`] covering `start..self.pos()`.
    #[inline]
    pub const fn token_span_since(&self, start: usize) -> TokenSpan {
        TokenSpan::new(start as u32, self.pos as u32)
    }

    /// Captures a lightweight [`Checkpoint`] at the current token position.
    #[inline]
    pub const fn checkpoint(&self) -> Checkpoint {
        Checkpoint { pos: self.pos }
    }

    /// Rolls the cursor back to a previously captured [`Checkpoint`].
    ///
    /// Preserves the recorded [`FurthestError`] so soft backtracking never discards deep error
    /// diagnostics.
    #[inline]
    pub fn rollback(&mut self, checkpoint: Checkpoint) {
        self.pos = checkpoint.pos;
    }

    /// Creates a bounded zero-copy sub-cursor over `range` within `self.tokens()`.
    ///
    /// Designed for Phase 2 `WITH SYNTAX` execution directly over balanced token slices captured
    /// in Phase 1 (e.g., via [`crate::recover_balanced`]).
    ///
    /// # Panics
    ///
    /// Panics if `range` is out of bounds of `self.tokens()`.
    pub fn sub_cursor(&self, range: Range<usize>) -> TokenCursor<'src, T> {
        let sub_eof = if let Some(after) = self.tokens.get(range.end) {
            ByteSpan::empty(after.byte_span().start)
        } else if let Some(last_idx) = range.end.checked_sub(1) {
            if last_idx >= range.start {
                self.tokens
                    .get(last_idx)
                    .map_or(self.eof_span, |t| ByteSpan::empty(t.byte_span().end))
            } else {
                self.eof_span
            }
        } else {
            self.eof_span
        };
        TokenCursor::new(&self.tokens[range], sub_eof)
    }

    /// Returns the furthest error tracked by this cursor, if any.
    #[inline]
    pub fn furthest(&self) -> Option<&FurthestError> {
        self.furthest.as_ref()
    }

    /// Records an error into this cursor's [`FurthestError`] tracker (unless suppressed inside
    /// negative lookahead).
    pub fn record_furthest(&mut self, err: &PegError) {
        if self.suppress_furthest > 0 {
            return;
        }
        match &mut self.furthest {
            Some(existing) => existing.record_error(err),
            None => self.furthest = Some(FurthestError::from_error(err)),
        }
    }

    /// Creates a soft error expecting `label` at the current position and records it in
    /// [`Self::furthest`].
    pub fn expect_label(&mut self, label: &'static str) -> PegError {
        let span = self.current_span();
        let pos = self.pos;
        if self.suppress_furthest == 0 {
            match &mut self.furthest {
                Some(existing) => existing.record_label(span, pos, label),
                None => self.furthest = Some(FurthestError::from_label(span, pos, label)),
            }
        }
        PegError::expected(span, pos, label)
    }

    /// Creates a soft error with a custom message at the current position and records it in
    /// [`Self::furthest`].
    pub fn expected_message(&mut self, msg: impl Into<String>) -> PegError {
        let err = PegError::soft_message(self.current_span(), self.pos, msg);
        self.record_furthest(&err);
        err
    }

    /// Creates a committed fatal error (`is_fatal = true`) at the current position and records it
    /// in [`Self::furthest`].
    pub fn fatal(&mut self, msg: impl Into<String>) -> PegError {
        let err = PegError::fatal(self.current_span(), self.pos, msg);
        self.record_furthest(&err);
        err
    }

    /// Combines `err` with this cursor's [`FurthestError`] tracker to produce the most pinpoint
    /// diagnostic available.
    ///
    /// - If `err.is_fatal`, the committed error is preserved (merging any additional expected
    ///   labels recorded at the exact same token position).
    /// - If `!err.is_fatal`, the furthest token position reached across all soft backtracking
    ///   attempts wins, merging all expected labels at that position.
    pub fn into_best_error(&self, mut err: PegError) -> PegError {
        let Some(furthest) = &self.furthest else {
            return err;
        };

        if err.is_fatal {
            if furthest.token_pos == err.token_pos {
                err.merge_expected(&furthest.expected);
            }
            return err;
        }

        if furthest.token_pos > err.token_pos {
            furthest.to_peg_error(false)
        } else if furthest.token_pos == err.token_pos {
            err.merge_expected(&furthest.expected);
            if err.message.is_none() && furthest.message.is_some() {
                err.message.clone_from(&furthest.message);
            }
            err
        } else {
            err
        }
    }

    /// Executes `f` while temporarily suppressing [`FurthestError`] updates (used by
    /// [`crate::not_followed_by`] so negative lookahead probes do not pollute diagnostics).
    #[inline]
    pub(crate) fn with_suppressed_furthest<R>(&mut self, f: impl FnOnce(&mut Self) -> R) -> R {
        self.suppress_furthest += 1;
        let out = f(self);
        self.suppress_furthest -= 1;
        out
    }
}
