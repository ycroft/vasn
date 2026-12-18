//! Bit-level span provenance types and node identifiers for [`crate::ValueTree`].
//!
//! Every decoded bit in a PDU belongs to at most one atomic [`BitSpanEntry`] tagged with its
//! owning [`NodeId`] and [`SpanRole`] (value bits vs structural PER overhead such as preambles,
//! extension markers, CHOICE indices, length determinants, and APER alignment padding).

use core::fmt;

/// Strongly-typed `u32` index into [`crate::ValueTree::nodes`].
///
/// Uses `u32::MAX` ([`Self::INVALID`]) as the sentinel for absent or unresolved node links.
#[repr(transparent)]
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct NodeId(pub u32);

impl NodeId {
    /// Sentinel value representing an absent or uninitialized node identifier.
    pub const INVALID: Self = Self(u32::MAX);

    /// Creates a [`NodeId`] from a raw `u32` arena index.
    #[inline]
    pub const fn new(raw: u32) -> Self {
        Self(raw)
    }

    /// Returns `true` if this identifier is not [`Self::INVALID`].
    #[inline]
    pub const fn is_valid(self) -> bool {
        self.0 != u32::MAX
    }

    /// Returns the raw `u32` index value.
    #[inline]
    pub const fn as_u32(self) -> u32 {
        self.0
    }

    /// Returns the index widened to `usize` for slice indexing.
    #[inline]
    pub const fn index(self) -> usize {
        self.0 as usize
    }
}

impl Default for NodeId {
    #[inline]
    fn default() -> Self {
        Self::INVALID
    }
}

impl From<u32> for NodeId {
    #[inline]
    fn from(raw: u32) -> Self {
        Self(raw)
    }
}

impl fmt::Display for NodeId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.is_valid() {
            write!(f, "NodeId({})", self.0)
        } else {
            f.write_str("NodeId(INVALID)")
        }
    }
}

/// Half-open bit interval `[start_bit, start_bit + bit_len)` within a PDU bitstream.
#[repr(C)]
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct BitSpan {
    /// Zero-based starting bit offset from the start of the PDU.
    pub start_bit: u32,
    /// Number of bits covered by this span.
    pub bit_len: u32,
}

impl BitSpan {
    /// Empty span at bit offset `0` with length `0`.
    pub const EMPTY: Self = Self {
        start_bit: 0,
        bit_len: 0,
    };

    /// Creates a new [`BitSpan`] starting at `start_bit` with length `bit_len`.
    #[inline]
    pub const fn new(start_bit: u32, bit_len: u32) -> Self {
        Self { start_bit, bit_len }
    }

    /// Returns the exclusive end bit offset (`start_bit + bit_len`), saturating on `u32` overflow.
    #[inline]
    pub const fn end_bit(self) -> u32 {
        self.start_bit.saturating_add(self.bit_len)
    }

    /// Returns the exclusive end bit offset, or `None` if `start_bit + bit_len` overflows `u32`.
    #[inline]
    pub const fn checked_end_bit(self) -> Option<u32> {
        self.start_bit.checked_add(self.bit_len)
    }

    /// Returns `true` if `bit_offset` lies inside `[start_bit, start_bit + bit_len)`.
    #[inline]
    pub const fn contains(self, bit_offset: u32) -> bool {
        bit_offset >= self.start_bit && (bit_offset - self.start_bit) < self.bit_len
    }

    /// Returns `true` if this span covers zero bits (`bit_len == 0`).
    #[inline]
    pub const fn is_empty(self) -> bool {
        self.bit_len == 0
    }

    /// Returns the minimal [`BitSpan`] covering both `self` and `other`.
    ///
    /// Empty spans (`bit_len == 0`) act as the identity element for `union`: if one operand is
    /// empty, the other operand is returned unchanged.
    #[inline]
    pub const fn union(self, other: Self) -> Self {
        if self.is_empty() {
            return other;
        }
        if other.is_empty() {
            return self;
        }
        let start = if self.start_bit <= other.start_bit {
            self.start_bit
        } else {
            other.start_bit
        };
        let self_end = self.end_bit();
        let other_end = other.end_bit();
        let end = if self_end >= other_end {
            self_end
        } else {
            other_end
        };
        Self {
            start_bit: start,
            bit_len: end - start,
        }
    }
}

/// Semantic role of an atomic bit span in an APER/UPER bitstream (`AGENTS.md §5`, `vasn-json-spec.md §3.1`).
#[repr(u8)]
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum SpanRole {
    /// Actual value payload bits of a primitive or leaf node.
    Value = 0,
    /// `SEQUENCE`/`SET` root `OPTIONAL`/`DEFAULT` presence bitmap (`X.691 §19.2`) or extension-group bitmap (`§19.9`).
    PreambleBitmap = 1,
    /// 1-bit extension marker (`X.691 §13.1`, `§14.3`, `§19.1`, `§23.5`, etc.).
    ExtensionMarker = 2,
    /// Normally-small length determinant preceding an extension-addition presence bitmap (`X.691 §19.8`).
    ExtBitmapLength = 3,
    /// `SEQUENCE`/`SET` extension-additions presence bitmap (`X.691 §19.7`).
    ExtBitmap = 4,
    /// `CHOICE` root or extension alternative index (`X.691 §23.6–§23.8`).
    ChoiceIndex = 5,
    /// Length determinant bits (constrained, normally small, or unconstrained `X.691 §11.9`).
    LengthDeterminant = 6,
    /// APER internal octet-alignment zero pad bits (`X.691 §11.1.4`).
    AlignmentPadding = 7,
    /// Outer Open Type unconstrained octet length determinant (`X.691 §11.2.2`).
    OpenTypeLength = 8,
    /// Fragmentation length determinant header (`X.691 §11.9.3.8`).
    FragmentLength = 9,
    /// Final outermost PDU or Open Type trailing zero pad bits (`X.691 §11.1.3.1`, `§11.1.4`).
    TrailingPduPadding = 10,
}

impl SpanRole {
    /// Returns the canonical snake_case identifier for this span role.
    ///
    /// Matches the `VASN-JSON v1` provenance `kind` names in `docs/vasn-json-spec.md §3.1`,
    /// preserving distinct identifiers for [`Self::ExtBitmapLength`] and [`Self::FragmentLength`].
    #[inline]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Value => "value",
            Self::PreambleBitmap => "opt_bitmap",
            Self::ExtensionMarker => "ext_marker",
            Self::ExtBitmapLength => "ext_bitmap_length",
            Self::ExtBitmap => "ext_bitmap",
            Self::ChoiceIndex => "choice_index",
            Self::LengthDeterminant => "length",
            Self::AlignmentPadding => "align_pad",
            Self::OpenTypeLength => "open_type_length",
            Self::FragmentLength => "fragment_length",
            Self::TrailingPduPadding => "pdu_pad",
        }
    }

    /// Returns the coarse 9-variant `VASN-JSON v1` provenance `kind` tag from `docs/vasn-json-spec.md §3.1`.
    ///
    /// Maps [`Self::ExtBitmapLength`] and [`Self::FragmentLength`] onto `"length"`.
    #[inline]
    pub const fn vasn_json_kind(self) -> &'static str {
        match self {
            Self::ExtBitmapLength | Self::FragmentLength => "length",
            other => other.as_str(),
        }
    }

    /// Returns `true` if this span represents structural PER overhead rather than value bits.
    #[inline]
    pub const fn is_overhead(self) -> bool {
        !matches!(self, Self::Value)
    }

    /// Returns the raw `u8` discriminant value.
    #[inline]
    pub const fn as_u8(self) -> u8 {
        self as u8
    }

    /// Converts a raw `u8` discriminant back into a [`SpanRole`].
    #[inline]
    pub const fn try_from_u8(raw: u8) -> Option<Self> {
        match raw {
            0 => Some(Self::Value),
            1 => Some(Self::PreambleBitmap),
            2 => Some(Self::ExtensionMarker),
            3 => Some(Self::ExtBitmapLength),
            4 => Some(Self::ExtBitmap),
            5 => Some(Self::ChoiceIndex),
            6 => Some(Self::LengthDeterminant),
            7 => Some(Self::AlignmentPadding),
            8 => Some(Self::OpenTypeLength),
            9 => Some(Self::FragmentLength),
            10 => Some(Self::TrailingPduPadding),
            _ => None,
        }
    }
}

impl fmt::Display for SpanRole {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Compact 16-byte atomic bit-span provenance record stored monotonically in [`crate::ValueTree::spans`].
#[repr(C)]
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub struct BitSpanEntry {
    /// Zero-based starting bit offset from the start of the PDU.
    pub start_bit: u32,
    /// Number of bits covered by this atomic span (must be `> 0` in a validated tree).
    pub bit_len: u32,
    /// Owning node in [`crate::ValueTree::nodes`].
    pub node_id: NodeId,
    /// Semantic role of these bits (value vs structural PER overhead).
    pub role: SpanRole,
    /// Optional role-specific bitflags (e.g., fragmentation continuation or extension marker state).
    pub flags: u8,
    /// Explicit padding preserving the 16-byte `#[repr(C)]` layout.
    pub _pad: u16,
}

impl BitSpanEntry {
    /// Creates a new [`BitSpanEntry`] with `flags = 0`.
    #[inline]
    pub const fn new(start_bit: u32, bit_len: u32, node_id: NodeId, role: SpanRole) -> Self {
        Self {
            start_bit,
            bit_len,
            node_id,
            role,
            flags: 0,
            _pad: 0,
        }
    }

    /// Creates a new [`BitSpanEntry`] with explicit role-specific `flags`.
    #[inline]
    pub const fn with_flags(
        start_bit: u32,
        bit_len: u32,
        node_id: NodeId,
        role: SpanRole,
        flags: u8,
    ) -> Self {
        Self {
            start_bit,
            bit_len,
            node_id,
            role,
            flags,
            _pad: 0,
        }
    }

    /// Returns this entry's bit interval as a [`BitSpan`].
    #[inline]
    pub const fn span(self) -> BitSpan {
        BitSpan {
            start_bit: self.start_bit,
            bit_len: self.bit_len,
        }
    }

    /// Returns the exclusive end bit offset (`start_bit + bit_len`), saturating on `u32` overflow.
    #[inline]
    pub const fn end_bit(self) -> u32 {
        self.span().end_bit()
    }

    /// Returns `true` if `bit_offset` lies inside `[start_bit, start_bit + bit_len)`.
    #[inline]
    pub const fn contains(self, bit_offset: u32) -> bool {
        self.span().contains(bit_offset)
    }

    /// Returns `true` if `bit_len == 0`.
    #[inline]
    pub const fn is_empty(self) -> bool {
        self.bit_len == 0
    }
}

/// Validation failure returned by [`crate::ValueTree::validate_spans`] and [`crate::ValueBuilder::build`].
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum SpanError {
    /// An atomic span entry has `bit_len == 0`.
    EmptySpan {
        /// Index of the offending span in `ValueTree::spans`.
        index: usize,
        /// Starting bit offset of the empty span.
        start_bit: u32,
    },
    /// A span's `start_bit + bit_len` overflows `u32`.
    Overflow {
        /// Index of the offending span in `ValueTree::spans`.
        index: usize,
        /// Starting bit offset.
        start_bit: u32,
        /// Bit length.
        bit_len: u32,
    },
    /// A span's exclusive end bit exceeds `ValueTree::total_bits`.
    OutOfBounds {
        /// Index of the offending span in `ValueTree::spans`.
        index: usize,
        /// Exclusive end bit of the span.
        end_bit: u32,
        /// Total bit length of the PDU.
        total_bits: u32,
    },
    /// A span (or root pointer) references a missing or [`NodeId::INVALID`] node.
    InvalidNodeId {
        /// Index of the offending span (`usize::MAX` if referencing an invalid tree root).
        index: usize,
        /// Invalid node identifier.
        node_id: NodeId,
    },
    /// Consecutive spans are not ordered in ascending `start_bit` order (`curr_start < prev_start`).
    NonMonotonic {
        /// Index of the out-of-order span.
        index: usize,
        /// Previous span's starting bit offset.
        prev_start: u32,
        /// Current span's starting bit offset.
        curr_start: u32,
    },
    /// Consecutive spans overlap (`prev_start <= curr_start < prev_end`).
    Overlap {
        /// Index of the overlapping span.
        index: usize,
        /// Exclusive end bit of the previous span.
        prev_end: u32,
        /// Starting bit of the current span.
        curr_start: u32,
    },
}

impl fmt::Display for SpanError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            Self::EmptySpan { index, start_bit } => {
                write!(f, "span[{index}] at bit {start_bit} has zero length")
            }
            Self::Overflow {
                index,
                start_bit,
                bit_len,
            } => write!(
                f,
                "span[{index}] overflows u32 ({start_bit} + {bit_len})"
            ),
            Self::OutOfBounds {
                index,
                end_bit,
                total_bits,
            } => write!(
                f,
                "span[{index}] ends at bit {end_bit}, exceeding total_bits ({total_bits})"
            ),
            Self::InvalidNodeId { index, node_id } => {
                write!(f, "span[{index}] references invalid node {node_id}")
            }
            Self::NonMonotonic {
                index,
                prev_start,
                curr_start,
            } => write!(
                f,
                "span[{index}] starts at bit {curr_start} before previous span start {prev_start}"
            ),
            Self::Overlap {
                index,
                prev_end,
                curr_start,
            } => write!(
                f,
                "span[{index}] starts at bit {curr_start}, overlapping previous span ending at {prev_end}"
            ),
        }
    }
}

impl core::error::Error for SpanError {}

const _: () = {
    assert!(core::mem::size_of::<NodeId>() == 4);
    assert!(core::mem::size_of::<BitSpan>() == 8);
    assert!(core::mem::size_of::<BitSpanEntry>() == 16);
    assert!(core::mem::align_of::<BitSpanEntry>() == 4);
};
