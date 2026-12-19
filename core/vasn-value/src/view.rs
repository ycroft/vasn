//! Ergonomic read-only [`NodeView`] and iterator types over a [`ValueTree`].
//!
//! Prioritizes clarity and convenience for `vasn-tracer`, `VASN-JSON v1` / XML / ASN.1 Value
//! serializers, tests, and `vasn-desktop` inspection (`AGENTS.md §5`).

use core::fmt;
use core::iter::FusedIterator;

use vasn_ir::{DebugMeta, MemberId, TypeId};

use crate::span::{BitSpan, BitSpanEntry, NodeId};
use crate::tree::{ValueKind, ValueNode, ValueTree};

/// Decoded ASN.1 `ENUMERATED` value returned by [`NodeView::as_enum`].
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub struct EnumValue {
    /// ASN.1 numeric enumeration value.
    pub value: i64,
    /// 0-based PER wire index within the root or extension list.
    pub wire_index: u32,
    /// `true` if encoded/decoded as an extension addition (`ext_bit = 1`).
    pub is_extension: bool,
}

/// Decoded ASN.1 `CHOICE` payload returned by [`NodeView::as_choice`].
#[derive(Copy, Clone, Debug)]
pub struct ChoiceView<'a> {
    /// 0-based selected alternative index (within root or extension alternatives).
    pub alt_index: u32,
    /// `true` if the selected alternative is an extension addition (`ext_bit = 1`).
    pub is_extension: bool,
    /// Child node representing the selected alternative's value.
    pub child: NodeView<'a>,
}

/// Decoded ASN.1 `OPEN TYPE` payload returned by [`NodeView::as_open_type`].
#[derive(Copy, Clone, Debug)]
pub struct OpenTypeView<'a> {
    /// Resolved inner value node when IOC / table constraint dispatch succeeded.
    pub resolved: Option<NodeView<'a>>,
    /// Raw octets carried inside the Open Type wrapper.
    pub raw_bytes: &'a [u8],
    /// Exact bit length of [`Self::raw_bytes`].
    pub bit_len: u32,
}

/// Decoded unknown extension payload returned by [`NodeView::as_unknown_extension`].
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct UnknownExtView<'a> {
    /// 0-based extension index in the extension bitmap or extension alternative list.
    pub ext_index: u32,
    /// Raw octets of the Open Type wrapper payload.
    pub raw_bytes: &'a [u8],
    /// Exact bit length of [`Self::raw_bytes`].
    pub bit_len: u32,
}

/// Diagnostic error placeholder payload returned by [`NodeView::as_decode_error`].
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct DecodeErrorView<'a> {
    /// 0-based index into the associated diagnostic report's `diagnostics` list.
    pub diag_index: u32,
    /// Optional raw octets covering the damaged/skipped region.
    pub raw_bytes: &'a [u8],
    /// Exact bit length associated with this diagnostic placeholder.
    pub bit_len: u32,
}

/// Ergonomic read-only handle pairing a [`ValueNode`] with its owning [`ValueTree`].
#[derive(Copy, Clone)]
pub struct NodeView<'a> {
    tree: &'a ValueTree,
    node: &'a ValueNode,
}

impl<'a> NodeView<'a> {
    /// Creates a [`NodeView`] from its backing tree and node reference.
    #[inline]
    pub(crate) const fn new(tree: &'a ValueTree, node: &'a ValueNode) -> Self {
        Self { tree, node }
    }

    /// Returns the owning [`ValueTree`].
    #[inline]
    pub const fn tree(&self) -> &'a ValueTree {
        self.tree
    }

    /// Returns the underlying raw [`ValueNode`].
    #[inline]
    pub const fn raw(&self) -> &'a ValueNode {
        self.node
    }

    /// Returns this node's [`NodeId`].
    #[inline]
    pub const fn id(&self) -> NodeId {
        self.node.id
    }

    /// Returns the parent's [`NodeId`], or `None` if this is the root node.
    #[inline]
    pub const fn parent_id(&self) -> Option<NodeId> {
        self.node.parent
    }

    /// Returns a [`NodeView`] of this node's parent container, or `None` if this is the root node.
    #[inline]
    pub fn parent(&self) -> Option<NodeView<'a>> {
        self.node.parent.and_then(|pid| self.tree.node(pid))
    }

    /// Returns the schema [`TypeId`] associated with this node.
    #[inline]
    pub const fn type_id(&self) -> TypeId {
        self.node.type_id
    }

    /// Returns the enclosing `SEQUENCE`/`SET`/`CHOICE` [`MemberId`] (`MemberId::INVALID` if root or `SEQUENCE OF` element).
    #[inline]
    pub const fn member_id(&self) -> MemberId {
        self.node.member_id
    }

    /// Returns the aggregate [`BitSpan`] covering this node and all its descendants.
    #[inline]
    pub const fn total_span(&self) -> BitSpan {
        self.node.total_span
    }

    /// Returns a reference to this node's [`ValueKind`].
    #[inline]
    pub const fn kind(&self) -> &'a ValueKind {
        &self.node.kind
    }

    /// Iterates exclusively over the atomic [`BitSpanEntry`] records directly owned by this node
    /// in wire order.
    #[inline]
    pub fn atomic_spans(&self) -> OwnSpansIter<'a> {
        OwnSpansIter {
            node_id: self.node.id,
            iter: self.tree.span_slice(self.node.own_spans).iter(),
        }
    }

    /// Returns the `BOOLEAN` value if this node is [`ValueKind::Bool`].
    #[inline]
    pub const fn as_bool(&self) -> Option<bool> {
        match self.node.kind {
            ValueKind::Bool(v) => Some(v),
            _ => None,
        }
    }

    /// Returns the `i128` value if this node is [`ValueKind::Int`].
    #[inline]
    pub const fn as_i128(&self) -> Option<i128> {
        match self.node.kind {
            ValueKind::Int(v) => Some(v),
            _ => None,
        }
    }

    /// Returns the big-endian two's-complement bytes if this node is [`ValueKind::BigInt`].
    #[inline]
    pub fn as_big_int_bytes(&self) -> Option<&'a [u8]> {
        match self.node.kind {
            ValueKind::BigInt(range) => Some(self.tree.byte_slice(range)),
            _ => None,
        }
    }

    /// Returns the [`EnumValue`] if this node is [`ValueKind::Enum`].
    #[inline]
    pub const fn as_enum(&self) -> Option<EnumValue> {
        match self.node.kind {
            ValueKind::Enum {
                value,
                wire_index,
                is_extension,
            } => Some(EnumValue {
                value,
                wire_index,
                is_extension,
            }),
            _ => None,
        }
    }

    /// Returns `true` if this node is [`ValueKind::Null`].
    #[inline]
    pub const fn is_null(&self) -> bool {
        matches!(self.node.kind, ValueKind::Null)
    }

    /// Returns the raw octet slice if this node is [`ValueKind::OctetString`].
    #[inline]
    pub fn as_bytes(&self) -> Option<&'a [u8]> {
        match self.node.kind {
            ValueKind::OctetString { bytes, .. } => Some(self.tree.byte_slice(bytes)),
            _ => None,
        }
    }

    /// Returns `(packed_bytes, bit_len)` if this node is [`ValueKind::BitString`].
    #[inline]
    pub fn as_bits(&self) -> Option<(&'a [u8], u32)> {
        match self.node.kind {
            ValueKind::BitString { bytes, bit_len, .. } => {
                Some((self.tree.byte_slice(bytes), bit_len))
            }
            _ => None,
        }
    }

    /// Returns the resolved `CONTAINING T` inner node if this is a [`ValueKind::BitString`] or
    /// [`ValueKind::OctetString`] with a decoded inner payload.
    #[inline]
    pub fn containing(&self) -> Option<NodeView<'a>> {
        match self.node.kind {
            ValueKind::BitString { containing, .. } | ValueKind::OctetString { containing, .. } => {
                containing.and_then(|id| self.tree.node(id))
            }
            _ => None,
        }
    }

    /// Returns the UTF-8 string slice if this node is [`ValueKind::CharString`].
    #[inline]
    pub fn as_str(&self) -> Option<&'a str> {
        match self.node.kind {
            ValueKind::CharString(range) => core::str::from_utf8(self.tree.byte_slice(range)).ok(),
            _ => None,
        }
    }

    /// Returns the canonical dot-separated OID string if this node is [`ValueKind::Oid`].
    #[inline]
    pub fn as_oid(&self) -> Option<&'a str> {
        match self.node.kind {
            ValueKind::Oid(range) => core::str::from_utf8(self.tree.byte_slice(range)).ok(),
            _ => None,
        }
    }

    /// Returns a [`ChoiceView`] if this node is [`ValueKind::Choice`] and its child node exists.
    #[inline]
    pub fn as_choice(&self) -> Option<ChoiceView<'a>> {
        match self.node.kind {
            ValueKind::Choice {
                alt_index,
                is_extension,
                child,
            } => Some(ChoiceView {
                alt_index,
                is_extension,
                child: self.tree.node(child)?,
            }),
            _ => None,
        }
    }

    /// Returns an [`OpenTypeView`] if this node is [`ValueKind::OpenType`].
    #[inline]
    pub fn as_open_type(&self) -> Option<OpenTypeView<'a>> {
        match self.node.kind {
            ValueKind::OpenType {
                resolved,
                raw_bytes,
                bit_len,
            } => Some(OpenTypeView {
                resolved: resolved.and_then(|id| self.tree.node(id)),
                raw_bytes: self.tree.byte_slice(raw_bytes),
                bit_len,
            }),
            _ => None,
        }
    }

    /// Returns an [`UnknownExtView`] if this node is [`ValueKind::UnknownExtension`].
    #[inline]
    pub fn as_unknown_extension(&self) -> Option<UnknownExtView<'a>> {
        match self.node.kind {
            ValueKind::UnknownExtension {
                ext_index,
                raw_bytes,
                bit_len,
            } => Some(UnknownExtView {
                ext_index,
                raw_bytes: self.tree.byte_slice(raw_bytes),
                bit_len,
            }),
            _ => None,
        }
    }

    /// Returns a [`DecodeErrorView`] if this node is [`ValueKind::DecodeError`].
    #[inline]
    pub fn as_decode_error(&self) -> Option<DecodeErrorView<'a>> {
        match self.node.kind {
            ValueKind::DecodeError {
                diag_index,
                raw_bytes,
                bit_len,
            } => Some(DecodeErrorView {
                diag_index,
                raw_bytes: self.tree.byte_slice(raw_bytes),
                bit_len,
            }),
            _ => None,
        }
    }

    /// Returns the decoded extension-addition bitmap length if this node is [`ValueKind::Sequence`].
    #[inline]
    pub const fn unknown_ext_bitmap_len(&self) -> Option<u32> {
        match self.node.kind {
            ValueKind::Sequence {
                unknown_ext_bitmap_len,
                ..
            } => Some(unknown_ext_bitmap_len),
            _ => None,
        }
    }

    /// Iterates over any unknown extension addition nodes attached to a [`ValueKind::Sequence`].
    #[inline]
    pub fn unknown_extensions(&self) -> ChildrenIter<'a> {
        let ids = match self.node.kind {
            ValueKind::Sequence {
                unknown_extensions, ..
            } => self.tree.child_ids(unknown_extensions),
            _ => &[],
        };
        ChildrenIter {
            tree: self.tree,
            ids,
        }
    }

    /// Returns the slice of direct child [`NodeId`]s for this node.
    #[inline]
    fn direct_child_ids(&self) -> &'a [NodeId] {
        match &self.node.kind {
            ValueKind::Sequence { children, .. } | ValueKind::SequenceOf(children) => {
                self.tree.child_ids(*children)
            }
            ValueKind::Choice { child, .. } => core::slice::from_ref(child),
            ValueKind::OpenType {
                resolved: Some(child),
                ..
            }
            | ValueKind::BitString {
                containing: Some(child),
                ..
            }
            | ValueKind::OctetString {
                containing: Some(child),
                ..
            } => core::slice::from_ref(child),
            _ => &[],
        }
    }

    /// Returns an [`ExactSizeIterator`] over direct child nodes.
    ///
    /// - `SEQUENCE` / `SET`: yields known present components in wire/definition order.
    /// - `SEQUENCE OF` / `SET OF`: yields elements in wire order.
    /// - `CHOICE`: yields the single chosen alternative node.
    /// - `OPEN TYPE` / `BIT STRING (CONTAINING)` / `OCTET STRING (CONTAINING)`: yields the
    ///   resolved inner node if present (or empty iterator if unresolved).
    /// - Scalar leaves and `UnknownExtension`: yields an empty iterator.
    #[inline]
    pub fn children(&self) -> ChildrenIter<'a> {
        ChildrenIter {
            tree: self.tree,
            ids: self.direct_child_ids(),
        }
    }

    /// Returns the direct child at 0-based index `idx`, or `None` if out of bounds.
    #[inline]
    pub fn child(&self, idx: usize) -> Option<NodeView<'a>> {
        let id = *self.direct_child_ids().get(idx)?;
        self.tree.node(id)
    }

    /// Returns the number of direct children.
    #[inline]
    pub fn child_count(&self) -> usize {
        self.direct_child_ids().len()
    }

    /// Looks up a direct child (such as a `SEQUENCE` component or `CHOICE` alternative) by its
    /// ASN.1 member name using `meta`.
    pub fn field_by_name<'m>(&self, meta: &'m DebugMeta<'m>, name: &str) -> Option<NodeView<'a>> {
        self.children()
            .find(|child| child.member_name(meta) == Some(name))
    }

    /// Resolves this node's ASN.1 type name from `meta`.
    #[inline]
    pub fn type_name<'m>(&self, meta: &'m DebugMeta<'m>) -> Option<&'m str> {
        meta.type_name(self.node.type_id)
    }

    /// Resolves this node's defining ASN.1 module name from `meta`.
    #[inline]
    pub fn type_module<'m>(&self, meta: &'m DebugMeta<'m>) -> Option<&'m str> {
        meta.type_module(self.node.type_id)
    }

    /// Resolves this node's ASN.1 member or `CHOICE` alternative name from `meta`.
    #[inline]
    pub fn member_name<'m>(&self, meta: &'m DebugMeta<'m>) -> Option<&'m str> {
        meta.member_name(self.node.member_id)
    }

    /// Iterates the ancestor chain starting with `self`, followed by `parent`, grandparent, and so
    /// on up to the root PDU node.
    #[inline]
    pub fn ancestors(&self) -> AncestorsIter<'a> {
        AncestorsIter {
            next: Some(*self),
            remaining: self.tree.node_count(),
        }
    }
}

impl PartialEq for NodeView<'_> {
    #[inline]
    fn eq(&self, other: &Self) -> bool {
        core::ptr::eq(self.tree, other.tree) && self.node.id == other.node.id
    }
}

impl Eq for NodeView<'_> {}

impl fmt::Debug for NodeView<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NodeView")
            .field("id", &self.node.id)
            .field("parent", &self.node.parent)
            .field("type_id", &self.node.type_id)
            .field("member_id", &self.node.member_id)
            .field("total_span", &self.node.total_span)
            .field("kind", &self.node.kind)
            .finish()
    }
}

/// Iterator over the atomic [`BitSpanEntry`] records directly owned by a single [`NodeView`].
#[derive(Clone, Debug)]
pub struct OwnSpansIter<'a> {
    node_id: NodeId,
    iter: core::slice::Iter<'a, BitSpanEntry>,
}

impl<'a> Iterator for OwnSpansIter<'a> {
    type Item = &'a BitSpanEntry;

    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        self.iter.find(|entry| entry.node_id == self.node_id)
    }

    #[inline]
    fn size_hint(&self) -> (usize, Option<usize>) {
        (0, Some(self.iter.len()))
    }
}

impl DoubleEndedIterator for OwnSpansIter<'_> {
    #[inline]
    fn next_back(&mut self) -> Option<Self::Item> {
        self.iter.rfind(|entry| entry.node_id == self.node_id)
    }
}

impl FusedIterator for OwnSpansIter<'_> {}

/// Exact-size iterator over direct children of a [`NodeView`].
#[derive(Clone, Debug)]
pub struct ChildrenIter<'a> {
    tree: &'a ValueTree,
    ids: &'a [NodeId],
}

impl<'a> Iterator for ChildrenIter<'a> {
    type Item = NodeView<'a>;

    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        while let Some((&id, rest)) = self.ids.split_first() {
            self.ids = rest;
            if let Some(view) = self.tree.node(id) {
                return Some(view);
            }
        }
        None
    }

    #[inline]
    fn size_hint(&self) -> (usize, Option<usize>) {
        let len = self.ids.len();
        (len, Some(len))
    }
}

impl DoubleEndedIterator for ChildrenIter<'_> {
    #[inline]
    fn next_back(&mut self) -> Option<Self::Item> {
        while let Some((&id, rest)) = self.ids.split_last() {
            self.ids = rest;
            if let Some(view) = self.tree.node(id) {
                return Some(view);
            }
        }
        None
    }
}

impl ExactSizeIterator for ChildrenIter<'_> {
    #[inline]
    fn len(&self) -> usize {
        self.ids.len()
    }
}

impl FusedIterator for ChildrenIter<'_> {}

/// Iterator walking upward from a [`NodeView`] through its parent chain to the root PDU node.
#[derive(Clone, Debug)]
pub struct AncestorsIter<'a> {
    next: Option<NodeView<'a>>,
    remaining: usize,
}

impl<'a> Iterator for AncestorsIter<'a> {
    type Item = NodeView<'a>;

    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        if self.remaining == 0 {
            self.next = None;
            return None;
        }
        let current = self.next?;
        self.remaining -= 1;
        self.next = current.parent();
        Some(current)
    }
}

impl FusedIterator for AncestorsIter<'_> {}
