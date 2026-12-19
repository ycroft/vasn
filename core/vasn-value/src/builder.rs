//! Ergonomic arena builder for constructing validated [`ValueTree`] instances.
//!
//! Automatically wires parent links, computes minimal bounding `own_spans`, propagates
//! `total_span` bottom-up across nested containers, and validates strict monotonicity and
//! non-overlap of atomic [`BitSpanEntry`] records on [`ValueBuilder::build`].

use alloc::vec::Vec;

use vasn_ir::{MemberId, TypeId};

use crate::span::{BitSpan, BitSpanEntry, NodeId, SpanError, SpanRole};
use crate::tree::{ByteRange, ChildRange, SpanRange, ValueKind, ValueNode, ValueTree};

/// Arena builder for constructing a [`ValueTree`] during tracing decode or tests.
#[derive(Clone, Debug, Default)]
pub struct ValueBuilder {
    nodes: Vec<ValueNode>,
    spans: Vec<BitSpanEntry>,
    bytes: Vec<u8>,
    children: Vec<NodeId>,
}

impl ValueBuilder {
    /// Creates a new empty [`ValueBuilder`].
    #[inline]
    pub fn new() -> Self {
        Self::default()
    }

    /// Creates a new [`ValueBuilder`] with pre-allocated arena capacities.
    #[inline]
    pub fn with_capacity(
        nodes: usize,
        spans: usize,
        bytes: usize,
        children: usize,
    ) -> Self {
        Self {
            nodes: Vec::with_capacity(nodes),
            spans: Vec::with_capacity(spans),
            bytes: Vec::with_capacity(bytes),
            children: Vec::with_capacity(children),
        }
    }

    /// Appends a raw byte slice into the builder's byte pool and returns its [`ByteRange`].
    fn alloc_bytes(&mut self, data: &[u8]) -> ByteRange {
        if data.is_empty() {
            return ByteRange::EMPTY;
        }
        let start = u32::try_from(self.bytes.len()).expect("vasn-value byte pool overflowed u32");
        let len = u32::try_from(data.len()).expect("vasn-value byte slice length overflowed u32");
        assert!(
            start.checked_add(len).is_some(),
            "vasn-value byte pool range overflowed u32"
        );
        self.bytes.extend_from_slice(data);
        ByteRange::new(start, len)
    }

    /// Appends a child [`NodeId`] slice into the builder's child pool and returns its [`ChildRange`].
    fn alloc_children(&mut self, child_ids: &[NodeId]) -> ChildRange {
        if child_ids.is_empty() {
            return ChildRange::EMPTY;
        }
        let start =
            u32::try_from(self.children.len()).expect("vasn-value child pool overflowed u32");
        let len =
            u32::try_from(child_ids.len()).expect("vasn-value child slice length overflowed u32");
        assert!(
            start.checked_add(len).is_some(),
            "vasn-value child pool range overflowed u32"
        );
        self.children.extend_from_slice(child_ids);
        ChildRange::new(start, len)
    }

    /// Allocates a new [`ValueNode`] in the arena and returns its [`NodeId`].
    fn alloc_node(&mut self, type_id: TypeId, member_id: MemberId, kind: ValueKind) -> NodeId {
        let raw = u32::try_from(self.nodes.len()).expect("vasn-value node arena overflowed u32");
        assert!(
            raw != u32::MAX,
            "vasn-value node arena reached NodeId::INVALID sentinel"
        );
        let id = NodeId::new(raw);
        self.nodes.push(ValueNode {
            id,
            parent: None,
            type_id,
            member_id,
            total_span: BitSpan::EMPTY,
            own_spans: SpanRange::EMPTY,
            kind,
        });
        id
    }

    /// Sets `child`'s parent link to `parent_id` and merges its `total_span` into `parent_id`.
    fn attach_child(&mut self, parent_id: NodeId, child_id: NodeId) {
        if !child_id.is_valid() {
            return;
        }
        let child_span = if let Some(child) = self.nodes.get_mut(child_id.index()) {
            child.parent = Some(parent_id);
            child.total_span
        } else {
            return;
        };
        if let Some(parent) = self.nodes.get_mut(parent_id.index()) {
            parent.total_span = parent.total_span.union(child_span);
        }
    }

    /// Pushes a `BOOLEAN` leaf node.
    pub fn push_bool(&mut self, type_id: TypeId, member_id: MemberId, value: bool) -> NodeId {
        self.alloc_node(type_id, member_id, ValueKind::Bool(value))
    }

    /// Pushes an `INTEGER` leaf node fitting within `i128`.
    pub fn push_int(&mut self, type_id: TypeId, member_id: MemberId, value: i128) -> NodeId {
        self.alloc_node(type_id, member_id, ValueKind::Int(value))
    }

    /// Pushes an arbitrary-precision `INTEGER` leaf node stored as big-endian two's-complement bytes.
    pub fn push_big_int(
        &mut self,
        type_id: TypeId,
        member_id: MemberId,
        twos_complement_be: &[u8],
    ) -> NodeId {
        let range = self.alloc_bytes(twos_complement_be);
        self.alloc_node(type_id, member_id, ValueKind::BigInt(range))
    }

    /// Pushes an `ENUMERATED` leaf node.
    pub fn push_enum(
        &mut self,
        type_id: TypeId,
        member_id: MemberId,
        value: i64,
        wire_index: u32,
        is_extension: bool,
    ) -> NodeId {
        self.alloc_node(
            type_id,
            member_id,
            ValueKind::Enum {
                value,
                wire_index,
                is_extension,
            },
        )
    }

    /// Pushes a `NULL` leaf node.
    pub fn push_null(&mut self, type_id: TypeId, member_id: MemberId) -> NodeId {
        self.alloc_node(type_id, member_id, ValueKind::Null)
    }

    /// Pushes a `BIT STRING` node (with optional `CONTAINING T` inner child node).
    pub fn push_bit_string(
        &mut self,
        type_id: TypeId,
        member_id: MemberId,
        bytes: &[u8],
        bit_len: u32,
        containing: Option<NodeId>,
    ) -> NodeId {
        let range = self.alloc_bytes(bytes);
        let id = self.alloc_node(
            type_id,
            member_id,
            ValueKind::BitString {
                bytes: range,
                bit_len,
                containing,
            },
        );
        if let Some(inner) = containing {
            self.attach_child(id, inner);
        }
        id
    }

    /// Pushes an `OCTET STRING` node (with optional `CONTAINING T` inner child node).
    pub fn push_octet_string(
        &mut self,
        type_id: TypeId,
        member_id: MemberId,
        bytes: &[u8],
        containing: Option<NodeId>,
    ) -> NodeId {
        let range = self.alloc_bytes(bytes);
        let id = self.alloc_node(
            type_id,
            member_id,
            ValueKind::OctetString {
                bytes: range,
                containing,
            },
        );
        if let Some(inner) = containing {
            self.attach_child(id, inner);
        }
        id
    }

    /// Pushes a UTF-8 character string node (`IA5String`, `UTF8String`, `VisibleString`, etc.).
    pub fn push_str(&mut self, type_id: TypeId, member_id: MemberId, value: &str) -> NodeId {
        let range = self.alloc_bytes(value.as_bytes());
        self.alloc_node(type_id, member_id, ValueKind::CharString(range))
    }

    /// Pushes an `OBJECT IDENTIFIER` / `RELATIVE-OID` node using canonical dot-separated notation.
    pub fn push_oid(&mut self, type_id: TypeId, member_id: MemberId, dotted: &str) -> NodeId {
        let range = self.alloc_bytes(dotted.as_bytes());
        self.alloc_node(type_id, member_id, ValueKind::Oid(range))
    }

    /// Begins a `SEQUENCE` / `SET` container node so leading structural spans (`ExtensionMarker`,
    /// `PreambleBitmap`) can be recorded against it before decoding children.
    ///
    /// Complete the node by calling [`Self::finish_sequence`].
    pub fn begin_sequence(&mut self, type_id: TypeId, member_id: MemberId) -> NodeId {
        self.alloc_node(
            type_id,
            member_id,
            ValueKind::Sequence {
                children: ChildRange::EMPTY,
                unknown_ext_bitmap_len: 0,
                unknown_extensions: ChildRange::EMPTY,
            },
        )
    }

    /// Finalizes a `SEQUENCE` / `SET` node started with [`Self::begin_sequence`], wiring all child
    /// and unknown-extension parent links and updating `total_span`.
    ///
    /// # Panics
    ///
    /// Panics if `node_id` does not refer to an existing `ValueKind::Sequence` node.
    pub fn finish_sequence(
        &mut self,
        node_id: NodeId,
        children: &[NodeId],
        unknown_ext_bitmap_len: u32,
        unknown_extensions: &[NodeId],
    ) {
        let child_range = self.alloc_children(children);
        let unk_range = self.alloc_children(unknown_extensions);
        {
            let node = self
                .nodes
                .get_mut(node_id.index())
                .expect("finish_sequence called with out-of-bounds NodeId");
            assert!(
                matches!(node.kind, ValueKind::Sequence { .. }),
                "finish_sequence called on non-Sequence node"
            );
            node.kind = ValueKind::Sequence {
                children: child_range,
                unknown_ext_bitmap_len,
                unknown_extensions: unk_range,
            };
        }
        for &cid in children {
            self.attach_child(node_id, cid);
        }
        for &uid in unknown_extensions {
            self.attach_child(node_id, uid);
        }
    }

    /// Begins a `SEQUENCE OF` / `SET OF` container node so length/fragment spans can be recorded
    /// before decoding elements.
    ///
    /// Complete the node by calling [`Self::finish_sequence_of`].
    pub fn begin_sequence_of(&mut self, type_id: TypeId, member_id: MemberId) -> NodeId {
        self.alloc_node(type_id, member_id, ValueKind::SequenceOf(ChildRange::EMPTY))
    }

    /// Finalizes a `SEQUENCE OF` / `SET OF` node started with [`Self::begin_sequence_of`].
    ///
    /// # Panics
    ///
    /// Panics if `node_id` does not refer to an existing `ValueKind::SequenceOf` node.
    pub fn finish_sequence_of(&mut self, node_id: NodeId, elements: &[NodeId]) {
        let elem_range = self.alloc_children(elements);
        {
            let node = self
                .nodes
                .get_mut(node_id.index())
                .expect("finish_sequence_of called with out-of-bounds NodeId");
            assert!(
                matches!(node.kind, ValueKind::SequenceOf(_)),
                "finish_sequence_of called on non-SequenceOf node"
            );
            node.kind = ValueKind::SequenceOf(elem_range);
        }
        for &eid in elements {
            self.attach_child(node_id, eid);
        }
    }

    /// Begins a `CHOICE` container node so leading `ExtensionMarker` and `ChoiceIndex` spans can
    /// be recorded before decoding the chosen alternative.
    ///
    /// Complete the node by calling [`Self::finish_choice`].
    pub fn begin_choice(&mut self, type_id: TypeId, member_id: MemberId) -> NodeId {
        self.alloc_node(
            type_id,
            member_id,
            ValueKind::Choice {
                alt_index: 0,
                is_extension: false,
                child: NodeId::INVALID,
            },
        )
    }

    /// Finalizes a `CHOICE` node started with [`Self::begin_choice`].
    ///
    /// # Panics
    ///
    /// Panics if `node_id` does not refer to an existing `ValueKind::Choice` node.
    pub fn finish_choice(
        &mut self,
        node_id: NodeId,
        alt_index: u32,
        is_extension: bool,
        child: NodeId,
    ) {
        {
            let node = self
                .nodes
                .get_mut(node_id.index())
                .expect("finish_choice called with out-of-bounds NodeId");
            assert!(
                matches!(node.kind, ValueKind::Choice { .. }),
                "finish_choice called on non-Choice node"
            );
            node.kind = ValueKind::Choice {
                alt_index,
                is_extension,
                child,
            };
        }
        self.attach_child(node_id, child);
    }

    /// Pushes a complete `CHOICE` node in one step and links `child`'s parent to the new node.
    pub fn push_choice(
        &mut self,
        type_id: TypeId,
        member_id: MemberId,
        alt_index: u32,
        is_extension: bool,
        child: NodeId,
    ) -> NodeId {
        let id = self.begin_choice(type_id, member_id);
        self.finish_choice(id, alt_index, is_extension, child);
        id
    }

    /// Begins an `OPEN TYPE` container node so leading `OpenTypeLength` / `AlignmentPadding` spans
    /// can be recorded before decoding the resolved inner value.
    ///
    /// Complete the node by calling [`Self::finish_open_type`].
    pub fn begin_open_type(&mut self, type_id: TypeId, member_id: MemberId) -> NodeId {
        self.alloc_node(
            type_id,
            member_id,
            ValueKind::OpenType {
                resolved: None,
                raw_bytes: ByteRange::EMPTY,
                bit_len: 0,
            },
        )
    }

    /// Finalizes an `OPEN TYPE` node started with [`Self::begin_open_type`].
    ///
    /// # Panics
    ///
    /// Panics if `node_id` does not refer to an existing `ValueKind::OpenType` node.
    pub fn finish_open_type(
        &mut self,
        node_id: NodeId,
        resolved: Option<NodeId>,
        raw_bytes: &[u8],
        bit_len: u32,
    ) {
        let range = self.alloc_bytes(raw_bytes);
        {
            let node = self
                .nodes
                .get_mut(node_id.index())
                .expect("finish_open_type called with out-of-bounds NodeId");
            assert!(
                matches!(node.kind, ValueKind::OpenType { .. }),
                "finish_open_type called on non-OpenType node"
            );
            node.kind = ValueKind::OpenType {
                resolved,
                raw_bytes: range,
                bit_len,
            };
        }
        if let Some(inner) = resolved {
            self.attach_child(node_id, inner);
        }
    }

    /// Pushes a complete `OPEN TYPE` node in one step and links `resolved`'s parent if `Some`.
    pub fn push_open_type(
        &mut self,
        type_id: TypeId,
        member_id: MemberId,
        resolved: Option<NodeId>,
        raw_bytes: &[u8],
        bit_len: u32,
    ) -> NodeId {
        let id = self.begin_open_type(type_id, member_id);
        self.finish_open_type(id, resolved, raw_bytes, bit_len);
        id
    }

    /// Pushes an [`ValueKind::UnknownExtension`] node preserving raw Open Type wrapper octets.
    pub fn push_unknown_extension(
        &mut self,
        type_id: TypeId,
        member_id: MemberId,
        ext_index: u32,
        raw_bytes: &[u8],
        bit_len: u32,
    ) -> NodeId {
        let range = self.alloc_bytes(raw_bytes);
        self.alloc_node(
            type_id,
            member_id,
            ValueKind::UnknownExtension {
                ext_index,
                raw_bytes: range,
                bit_len,
            },
        )
    }

    /// Pushes a [`ValueKind::DecodeError`] diagnostic placeholder node.
    pub fn push_decode_error(
        &mut self,
        type_id: TypeId,
        member_id: MemberId,
        diag_index: u32,
        raw_bytes: &[u8],
        bit_len: u32,
    ) -> NodeId {
        let range = self.alloc_bytes(raw_bytes);
        self.alloc_node(
            type_id,
            member_id,
            ValueKind::DecodeError {
                diag_index,
                raw_bytes: range,
                bit_len,
            },
        )
    }

    /// Sets a node's anchor bit offset when its `total_span` is still empty.
    #[inline]
    pub fn set_node_anchor(&mut self, node_id: NodeId, start_bit: u32) {
        if node_id.is_valid() {
            if let Some(node) = self.nodes.get_mut(node_id.index()) {
                if node.total_span == BitSpan::EMPTY {
                    node.total_span = BitSpan::new(start_bit, 0);
                }
            }
        }
    }

    /// Records an atomic bit span owned by `node_id` with `flags = 0`.
    ///
    /// If `bit_len == 0` (for example, a zero-bit `NULL` or already-aligned padding check), no
    /// degenerate [`BitSpanEntry`] is pushed into `spans`; if `node_id`'s `total_span` is still
    /// unset (`BitSpan::EMPTY`), its anchor offset is recorded as `BitSpan::new(start_bit, 0)`.
    #[inline]
    pub fn record_span(
        &mut self,
        node_id: NodeId,
        start_bit: u32,
        bit_len: u32,
        role: SpanRole,
    ) {
        self.record_span_with_flags(node_id, start_bit, bit_len, role, 0);
    }

    /// Records an atomic bit span owned by `node_id` with explicit role-specific `flags`.
    ///
    /// See [`Self::record_span`] for `bit_len == 0` handling.
    pub fn record_span_with_flags(
        &mut self,
        node_id: NodeId,
        start_bit: u32,
        bit_len: u32,
        role: SpanRole,
        flags: u8,
    ) {
        if bit_len == 0 {
            if node_id.is_valid() {
                if let Some(node) = self.nodes.get_mut(node_id.index()) {
                    if node.total_span == BitSpan::EMPTY {
                        node.total_span = BitSpan::new(start_bit, 0);
                    }
                }
            }
            return;
        }
        self.spans
            .push(BitSpanEntry::with_flags(start_bit, bit_len, node_id, role, flags));
        if node_id.is_valid() {
            if let Some(node) = self.nodes.get_mut(node_id.index()) {
                node.total_span = node.total_span.union(BitSpan::new(start_bit, bit_len));
            }
        }
    }

    /// Finalizes the arena, validates all span invariants, computes `own_spans` and ancestor
    /// `total_span` unions in-place, and returns the completed [`ValueTree`].
    pub fn build(self, root: Option<NodeId>, total_bits: u32) -> Result<ValueTree, SpanError> {
        let mut tree = ValueTree::from_parts(
            root,
            total_bits,
            self.nodes,
            self.spans,
            self.bytes,
            self.children,
        );
        tree.validate_spans()?;
        tree.finalize_spans_and_totals();
        Ok(tree)
    }

    /// Finalizes a diagnostic/partial [`ValueTree`] without failing on incomplete coverage or
    /// minor unwind edge cases. Sanitizes spans to keep strict monotonicity and non-overlap.
    pub fn build_partial(mut self, root: Option<NodeId>, total_bits: u32) -> ValueTree {
        let node_count = self.nodes.len();
        self.spans.retain(|s| {
            s.bit_len > 0
                && s.node_id.is_valid()
                && s.node_id.index() < node_count
                && s.start_bit
                    .checked_add(s.bit_len)
                    .is_some_and(|end| end <= total_bits)
        });
        self.spans
            .sort_by_key(|s| (s.start_bit, core::cmp::Reverse(s.bit_len)));
        let mut clean_spans = Vec::with_capacity(self.spans.len());
        let mut cursor = 0u32;
        for mut entry in self.spans {
            if entry.start_bit < cursor {
                let end = entry.start_bit.saturating_add(entry.bit_len);
                if end <= cursor {
                    continue;
                }
                entry.bit_len = end - cursor;
                entry.start_bit = cursor;
            }
            cursor = entry.start_bit.saturating_add(entry.bit_len);
            clean_spans.push(entry);
        }

        let valid_root = root.filter(|r| r.is_valid() && r.index() < node_count);
        let mut tree = ValueTree::from_parts(
            valid_root,
            total_bits,
            self.nodes,
            clean_spans,
            self.bytes,
            self.children,
        );
        tree.finalize_spans_and_totals();
        tree
    }
}
