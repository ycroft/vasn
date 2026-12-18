//! Source file, byte-offset, and token-index span primitives for `vasn-peg`.

use core::ops::Range;

/// Opaque identifier for a source file in a multi-module ASN.1 compilation unit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct FileId(pub u32);

/// Half-open byte offset range `[start, end)` within a source buffer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct ByteSpan {
    /// Inclusive start byte offset.
    pub start: u32,
    /// Exclusive end byte offset.
    pub end: u32,
}

impl ByteSpan {
    /// Creates a new half-open byte span `[start, end)`.
    #[inline]
    pub const fn new(start: u32, end: u32) -> Self {
        Self { start, end }
    }

    /// Creates a zero-length byte span anchored at `offset`.
    #[inline]
    pub const fn empty(offset: u32) -> Self {
        Self {
            start: offset,
            end: offset,
        }
    }

    /// Returns the length in bytes (`end - start`, saturating at `0`).
    #[inline]
    pub const fn len(self) -> u32 {
        self.end.saturating_sub(self.start)
    }

    /// Returns `true` if the span covers zero bytes.
    #[inline]
    pub const fn is_empty(self) -> bool {
        self.start >= self.end
    }

    /// Returns the smallest span enclosing both `self` and `other`.
    #[inline]
    pub const fn merge(self, other: Self) -> Self {
        let start = if self.start < other.start {
            self.start
        } else {
            other.start
        };
        let end = if self.end > other.end {
            self.end
        } else {
            other.end
        };
        Self { start, end }
    }

    /// Converts this span into a `usize` range suitable for slicing `&str` / `&[u8]`.
    #[inline]
    pub const fn to_range(self) -> Range<usize> {
        (self.start as usize)..(self.end as usize)
    }
}

/// Half-open token index range `[start, end)` within a token slice.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct TokenSpan {
    /// Inclusive start token index.
    pub start: u32,
    /// Exclusive end token index.
    pub end: u32,
}

impl TokenSpan {
    /// Creates a new half-open token span `[start, end)`.
    #[inline]
    pub const fn new(start: u32, end: u32) -> Self {
        Self { start, end }
    }

    /// Creates a zero-length token span anchored at `index`.
    #[inline]
    pub const fn empty(index: u32) -> Self {
        Self {
            start: index,
            end: index,
        }
    }

    /// Returns the number of tokens covered by this span.
    #[inline]
    pub const fn len(self) -> u32 {
        self.end.saturating_sub(self.start)
    }

    /// Returns `true` if the span covers zero tokens.
    #[inline]
    pub const fn is_empty(self) -> bool {
        self.start >= self.end
    }

    /// Returns the smallest token span enclosing both `self` and `other`.
    #[inline]
    pub const fn merge(self, other: Self) -> Self {
        let start = if self.start < other.start {
            self.start
        } else {
            other.start
        };
        let end = if self.end > other.end {
            self.end
        } else {
            other.end
        };
        Self { start, end }
    }

    /// Converts this span into a `usize` range suitable for slicing `&[T]`.
    #[inline]
    pub const fn to_range(self) -> Range<usize> {
        (self.start as usize)..(self.end as usize)
    }
}

/// Trait implemented by lexer tokens to expose their source [`ByteSpan`] to [`crate::TokenCursor`].
pub trait SpannedToken {
    /// Returns the source byte span of this token.
    fn byte_span(&self) -> ByteSpan;
}

impl<T: SpannedToken + ?Sized> SpannedToken for &T {
    #[inline]
    fn byte_span(&self) -> ByteSpan {
        (**self).byte_span()
    }
}
