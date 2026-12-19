//! Flat arena [`ValueTree`], [`ValueNode`], [`ValueKind`], and O(log N) bit-offset lookup.
//!
//! Designed for tracing, `VASN-JSON v1` / XML / ASN.1 Value serialization, and `vasn-desktop`
//! bit-level inspection (`AGENTS.md §5`). All nodes, child link slices, raw payload bytes, and
//! monotonic 16-byte [`BitSpanEntry`] records live in contiguous `Vec` buffers.

use alloc::vec::Vec;
use core::ops::Range;

use vasn_ir::{MemberId, TypeId};

use crate::span::{BitSpan, BitSpanEntry, NodeId, SpanError, SpanRole};
use crate::view::{AncestorsIter, NodeView};

macro_rules! define_arena_range {
    (
        $(#[$meta:meta])*
        $name:ident
    ) => {
        $(#[$meta])*
        #[repr(C)]
        #[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Hash)]
        pub struct $name {
            /// Starting index in the backing flat arena buffer.
            pub start: u32,
            /// Number of elements in the range.
            pub len: u32,
        }

        impl $name {
            /// Empty range starting at `0` with length `0`.
            pub const EMPTY: Self = Self { start: 0, len: 0 };

            /// Creates a new arena range `[start, start + len)`.
            #[inline]
            pub const fn new(start: u32, len: u32) -> Self {
                Self { start, len }
            }

            /// Returns `true` if `len == 0`.
            #[inline]
            pub const fn is_empty(self) -> bool {
                self.len == 0
            }

            /// Returns the element count widened to `usize`.
            #[inline]
            pub const fn len(self) -> usize {
                self.len as usize
            }

            /// Converts this range to a `usize` slice [`Range`], saturating on overflow.
            #[inline]
            pub const fn as_range(self) -> Range<usize> {
                let start = self.start as usize;
                let end = start.saturating_add(self.len as usize);
                start..end
            }
        }
    };
}

define_arena_range!(
    /// Contiguous byte slice `[start, start + len)` within [`ValueTree::bytes`].
    ByteRange
);

define_arena_range!(
    /// Contiguous [`NodeId`] slice `[start, start + len)` within [`ValueTree::children`].
    ChildRange
);

define_arena_range!(
    /// Bounding [`BitSpanEntry`] range `[start, start + len)` within [`ValueTree::spans`].
    SpanRange
);

/// Decoded ASN.1 value payload covering all `VASN-JSON v1` lossless types.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum ValueKind {
    /// ASN.1 `BOOLEAN`.
    Bool(bool),
    /// ASN.1 `INTEGER` representable within signed 128-bit range.
    Int(i128),
    /// Arbitrary-precision ASN.1 `INTEGER` outside `i128`, stored as big-endian two's-complement bytes.
    BigInt(ByteRange),
    /// ASN.1 `ENUMERATED` value (known root/extension identifier or unknown extension index).
    Enum {
        /// Numeric ASN.1 enumeration value (for unknown extensions not in schema, may equal `wire_index as i64`).
        value: i64,
        /// 0-based PER wire index within the root list (`!is_extension`) or extension list (`is_extension`).
        wire_index: u32,
        /// `true` if decoded/encoded via the extension additions branch (`ext_bit = 1`).
        is_extension: bool,
    },
    /// ASN.1 `NULL`.
    Null,
    /// ASN.1 `BIT STRING` (MSB-first packed octets with exact `bit_len` and optional `CONTAINING T` inner node).
    BitString {
        /// Packed payload bytes in [`ValueTree::bytes`] (`ceil(bit_len / 8)` octets; trailing pad bits are `0`).
        bytes: ByteRange,
        /// Exact number of significant bits.
        bit_len: u32,
        /// Optional decoded inner PDU node when constrained by `BIT STRING (CONTAINING T)`.
        containing: Option<NodeId>,
    },
    /// ASN.1 `OCTET STRING` with optional `CONTAINING T` inner node.
    OctetString {
        /// Raw octets in [`ValueTree::bytes`].
        bytes: ByteRange,
        /// Optional decoded inner PDU node when constrained by `OCTET STRING (CONTAINING T)`.
        containing: Option<NodeId>,
    },
    /// ASN.1 character string (`IA5String`, `VisibleString`, `PrintableString`, `NumericString`, `UTF8String`, `BMPString`, etc.) stored as UTF-8 bytes.
    CharString(ByteRange),
    /// ASN.1 `OBJECT IDENTIFIER` or `RELATIVE-OID` stored as canonical dot-separated UTF-8 text (e.g. `"1.2.840.113549.1.1.1"`).
    Oid(ByteRange),
    /// ASN.1 `SEQUENCE` or `SET`, including lossless `$unknownExtensions` preservation.
    Sequence {
        /// Known present components (root + known extension additions) in wire/definition order.
        children: ChildRange,
        /// Exact decoded extension-addition presence bitmap length (`X.691 §19.8`) when unknown extensions exist (`0` otherwise).
        unknown_ext_bitmap_len: u32,
        /// Unknown extension addition nodes (`ValueKind::UnknownExtension`) for lossless `$unknownExtensions` round-tripping.
        unknown_extensions: ChildRange,
    },
    /// ASN.1 `SEQUENCE OF` or `SET OF`.
    SequenceOf(ChildRange),
    /// ASN.1 `CHOICE`.
    Choice {
        /// 0-based selected alternative index (within root alternatives or extension alternatives).
        alt_index: u32,
        /// `true` if the chosen alternative is an extension addition (`ext_bit = 1`).
        is_extension: bool,
        /// Child node holding the selected alternative value (or [`ValueKind::UnknownExtension`] for an unknown extension alternative).
        child: NodeId,
    },
    /// ASN.1 `OPEN TYPE` (e.g., S1AP `ProtocolIE-Field.value`), preserving both resolved tree and raw wrapper octets.
    OpenType {
        /// Decoded inner value node when IOC / component-relation dispatch succeeded.
        resolved: Option<NodeId>,
        /// Raw payload octets carried inside the Open Type wrapper (`X.691 §11.2`).
        raw_bytes: ByteRange,
        /// Exact bit length of `raw_bytes`.
        bit_len: u32,
    },
    /// Unknown extension addition (`SEQUENCE` extension or `CHOICE` extension alternative) preserved verbatim for lossless re-encoding.
    UnknownExtension {
        /// 0-based extension index in the extension bitmap or extension alternative list.
        ext_index: u32,
        /// Raw octets of the Open Type wrapper payload.
        raw_bytes: ByteRange,
        /// Exact bit length of `raw_bytes`.
        bit_len: u32,
    },
    /// Diagnostic placeholder node inserted in-place when decoding fails or a bounded container
    /// (`OpenType`, extension addition, `CONTAINING`) is isolated in tolerant mode.
    DecodeError {
        /// 0-based index into the associated diagnostic report's `diagnostics` list.
        diag_index: u32,
        /// Optional raw octets covering the damaged/skipped region (empty on abrupt EOF).
        raw_bytes: ByteRange,
        /// Exact bit length associated with this diagnostic placeholder (`0` on abrupt EOF).
        bit_len: u32,
    },
}

/// Single node inside a flat arena [`ValueTree`].
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct ValueNode {
    /// Arena identifier of this node.
    pub id: NodeId,
    /// Parent container node, or `None` for the root PDU node.
    pub parent: Option<NodeId>,
    /// Schema type index in `vasn_ir::IrTables`.
    pub type_id: TypeId,
    /// Enclosing `SEQUENCE`/`SET`/`CHOICE` member index (`MemberId::INVALID` for root or `SEQUENCE OF` elements).
    pub member_id: MemberId,
    /// Aggregate bit interval covering this node's own spans and all descendant spans.
    pub total_span: BitSpan,
    /// Minimal bounding range within [`ValueTree::spans`] containing every atomic span owned by this node.
    ///
    /// Use [`NodeView::atomic_spans`] to iterate exclusively this node's own atomic spans (which
    /// filters out interleaved child spans for containers that own both leading and trailing overhead).
    pub own_spans: SpanRange,
    /// Decoded value payload and child references.
    pub kind: ValueKind,
}

/// Result of an $O(\log N)$ bit-offset lookup via [`ValueTree::find_bit`].
#[derive(Copy, Clone, Debug)]
pub struct BitHit<'a> {
    /// Index of [`Self::entry`] within [`ValueTree::spans`].
    pub span_index: usize,
    /// Exact atomic [`BitSpanEntry`] containing the queried bit offset.
    pub entry: &'a BitSpanEntry,
    /// Ergonomic read-only view of the [`ValueNode`] owning this bit span.
    pub node: NodeView<'a>,
}

impl<'a> BitHit<'a> {
    /// Returns the index of this span within [`ValueTree::spans`].
    #[inline]
    pub const fn span_index(&self) -> usize {
        self.span_index
    }

    /// Returns the exact atomic [`BitSpanEntry`] hit by the query.
    #[inline]
    pub const fn entry(&self) -> &'a BitSpanEntry {
        self.entry
    }

    /// Returns the [`SpanRole`] of the hit bit.
    #[inline]
    pub const fn role(&self) -> SpanRole {
        self.entry.role
    }

    /// Returns the [`NodeView`] that directly owns the hit bit span.
    #[inline]
    pub const fn node(&self) -> NodeView<'a> {
        self.node
    }

    /// Iterates the ancestor chain from the owning node up to the root PDU node.
    ///
    /// Yields `self.node` first, then its parent, grandparent, and so on up to the root,
    /// matching `vasn-desktop` hover-highlighting semantics.
    #[inline]
    pub fn ancestors(&self) -> AncestorsIter<'a> {
        self.node.ancestors()
    }
}

/// Flat arena value tree with monotonic, non-overlapping atomic bit-span provenance.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ValueTree {
    root: Option<NodeId>,
    total_bits: u32,
    nodes: Vec<ValueNode>,
    spans: Vec<BitSpanEntry>,
    bytes: Vec<u8>,
    children: Vec<NodeId>,
}

impl ValueTree {
    /// Creates an empty [`ValueTree`] with no root node and `0` total bits.
    #[inline]
    pub fn empty() -> Self {
        Self::default()
    }

    /// Constructs a [`ValueTree`] directly from its backing flat buffers without validating spans.
    ///
    /// Prefer [`crate::ValueBuilder`] for ergonomic, validated construction; call
    /// [`Self::validate_spans`] after constructing manually if invariants must be checked.
    #[inline]
    pub fn from_parts(
        root: Option<NodeId>,
        total_bits: u32,
        nodes: Vec<ValueNode>,
        spans: Vec<BitSpanEntry>,
        bytes: Vec<u8>,
        children: Vec<NodeId>,
    ) -> Self {
        Self {
            root,
            total_bits,
            nodes,
            spans,
            bytes,
            children,
        }
    }

    /// Returns a read-only [`NodeView`] of the root PDU node, if present.
    #[inline]
    pub fn root(&self) -> Option<NodeView<'_>> {
        self.root.and_then(|id| self.node(id))
    }

    /// Returns the root [`NodeId`], if present.
    #[inline]
    pub const fn root_id(&self) -> Option<NodeId> {
        self.root
    }

    /// Returns the total PDU bit length associated with this value tree.
    #[inline]
    pub const fn total_bits(&self) -> u32 {
        self.total_bits
    }

    /// Returns the total PDU byte length (`ceil(total_bits / 8)`).
    #[inline]
    pub const fn total_bytes(&self) -> u32 {
        self.total_bits.div_ceil(8)
    }

    /// Returns a read-only [`NodeView`] for `id`, or `None` if `id` is invalid or out of bounds.
    #[inline]
    pub fn node(&self, id: NodeId) -> Option<NodeView<'_>> {
        if !id.is_valid() {
            return None;
        }
        let raw = self.nodes.get(id.index())?;
        Some(NodeView::new(self, raw))
    }

    /// Returns a reference to the raw [`ValueNode`] for `id`, or `None` if invalid/out of bounds.
    #[inline]
    pub fn node_raw(&self, id: NodeId) -> Option<&ValueNode> {
        if !id.is_valid() {
            return None;
        }
        self.nodes.get(id.index())
    }

    /// Returns the full slice of nodes in arena order.
    #[inline]
    pub fn nodes(&self) -> &[ValueNode] {
        &self.nodes
    }

    /// Returns the total number of nodes stored in this arena.
    #[inline]
    pub fn node_count(&self) -> usize {
        self.nodes.len()
    }

    /// Returns the monotonic, non-overlapping slice of atomic [`BitSpanEntry`] records.
    #[inline]
    pub fn spans(&self) -> &[BitSpanEntry] {
        &self.spans
    }

    /// Returns the flat byte pool backing `OCTET STRING`, `BIT STRING`, `CharString`, `Oid`, `BigInt`, and raw Open Type payloads.
    #[inline]
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    /// Resolves a [`ByteRange`] against [`Self::bytes`], returning an empty slice if out of bounds.
    #[inline]
    pub fn byte_slice(&self, range: ByteRange) -> &[u8] {
        self.bytes.get(range.as_range()).unwrap_or(&[])
    }

    /// Resolves a [`ChildRange`] against the internal child-index pool, returning an empty slice if out of bounds.
    #[inline]
    pub fn child_ids(&self, range: ChildRange) -> &[NodeId] {
        self.children.get(range.as_range()).unwrap_or(&[])
    }

    /// Resolves a [`SpanRange`] against [`Self::spans`], returning an empty slice if out of bounds.
    #[inline]
    pub fn span_slice(&self, range: SpanRange) -> &[BitSpanEntry] {
        self.spans.get(range.as_range()).unwrap_or(&[])
    }

    /// Finds the exact atomic [`BitSpanEntry`] and owning [`NodeView`] covering `bit_offset` in $O(\log N)$ time.
    ///
    /// Assumes [`Self::spans`] satisfies [`Self::validate_spans`] (strictly monotonic and non-overlapping).
    /// Returns `None` if `bit_offset` falls outside all recorded spans or into a gap.
    pub fn find_bit(&self, bit_offset: u32) -> Option<BitHit<'_>> {
        let idx = self.spans.partition_point(|s| s.start_bit <= bit_offset);
        let span_index = idx.checked_sub(1)?;
        let entry = self.spans.get(span_index)?;
        if !entry.contains(bit_offset) {
            return None;
        }
        let node = self.node(entry.node_id)?;
        Some(BitHit {
            span_index,
            entry,
            node,
        })
    }

    /// Verifies that [`Self::spans`] is strictly monotonic, non-overlapping, non-empty per entry,
    /// within `[0, total_bits]`, and references valid [`NodeId`]s.
    pub fn validate_spans(&self) -> Result<(), SpanError> {
        if let Some(root_id) = self.root {
            if !root_id.is_valid() || root_id.index() >= self.nodes.len() {
                return Err(SpanError::InvalidNodeId {
                    index: usize::MAX,
                    node_id: root_id,
                });
            }
        }

        let mut prev: Option<(u32, u32)> = None;
        for (index, entry) in self.spans.iter().enumerate() {
            if !entry.node_id.is_valid() || entry.node_id.index() >= self.nodes.len() {
                return Err(SpanError::InvalidNodeId {
                    index,
                    node_id: entry.node_id,
                });
            }
            if entry.bit_len == 0 {
                return Err(SpanError::EmptySpan {
                    index,
                    start_bit: entry.start_bit,
                });
            }
            let Some(end_bit) = entry.start_bit.checked_add(entry.bit_len) else {
                return Err(SpanError::Overflow {
                    index,
                    start_bit: entry.start_bit,
                    bit_len: entry.bit_len,
                });
            };
            if end_bit > self.total_bits {
                return Err(SpanError::OutOfBounds {
                    index,
                    end_bit,
                    total_bits: self.total_bits,
                });
            }
            if let Some((prev_start, prev_end)) = prev {
                if entry.start_bit < prev_start {
                    return Err(SpanError::NonMonotonic {
                        index,
                        prev_start,
                        curr_start: entry.start_bit,
                    });
                }
                if entry.start_bit < prev_end {
                    return Err(SpanError::Overlap {
                        index,
                        prev_end,
                        curr_start: entry.start_bit,
                    });
                }
            }
            prev = Some((entry.start_bit, end_bit));
        }

        Ok(())
    }

    /// Returns `true` if [`Self::spans`] forms an exact contiguous partition of `[0, total_bits)` with no gaps.
    pub fn has_complete_coverage(&self) -> bool {
        if self.validate_spans().is_err() {
            return false;
        }
        let mut cursor = 0u32;
        for entry in &self.spans {
            if entry.start_bit != cursor {
                return false;
            }
            cursor = entry.end_bit();
        }
        cursor == self.total_bits
    }

    /// Recomputes each node's bounding `own_spans` range from `self.spans` and propagates every
    /// node's `total_span` bottom-up to its ancestors. Assumes `validate_spans()` has succeeded.
    pub(crate) fn finalize_spans_and_totals(&mut self) {
        for node in &mut self.nodes {
            node.own_spans = SpanRange::EMPTY;
        }

        for (idx, entry) in self.spans.iter().enumerate() {
            let idx_u32 = idx as u32;
            let node = &mut self.nodes[entry.node_id.index()];
            if node.own_spans.is_empty() {
                node.own_spans = SpanRange::new(idx_u32, 1);
            } else {
                node.own_spans.len = idx_u32 - node.own_spans.start + 1;
            }
            node.total_span = node.total_span.union(entry.span());
        }

        let node_count = self.nodes.len();
        for i in 0..node_count {
            let span = self.nodes[i].total_span;
            if span.is_empty() {
                continue;
            }
            let mut cur = self.nodes[i].parent;
            let mut hops = 0;
            while let Some(pid) = cur {
                if !pid.is_valid() || pid.index() >= node_count || hops >= node_count {
                    break;
                }
                let parent = &mut self.nodes[pid.index()];
                parent.total_span = parent.total_span.union(span);
                cur = parent.parent;
                hops += 1;
            }
        }
    }
}

const _: () = {
    assert!(core::mem::size_of::<ByteRange>() == 8);
    assert!(core::mem::size_of::<ChildRange>() == 8);
    assert!(core::mem::size_of::<SpanRange>() == 8);
};
