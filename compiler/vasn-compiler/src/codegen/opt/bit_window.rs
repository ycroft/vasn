//! Unified `FixedBitWindow` (1..4 layers) and Table-mode `BitWindowRun` pattern analyzer.

use vasn_ir::{IrTables, TypeFlags, TypeId, TypeKind};

use crate::codegen::ir_query::{resolve_alias, seq_member_open_type_key};
use crate::codegen::model::{BoxEdge, DataModel};
use crate::codegen::opt::rule_spec::{PerRuleSpec, TableBitWindowSlotSpec};
use crate::codegen::profile::CodegenRule;

/// Maximum nesting depth for cross-layer `FixedBitWindow` flattening of nested fixed-width
/// `SEQUENCE`/`SET` components (depth `0..MAX_CROSS_LAYER_FUSE_DEPTH`).
pub const MAX_CROSS_LAYER_FUSE_DEPTH: usize = 4;

/// Kind of fixed-width item packed inside a `FixedBitWindow` run.
#[derive(Clone, Debug)]
pub enum FusedBitKind {
    /// Leaf scalar (`Boolean`, constrained `Integer`, `Enumerated`, inline `BitString`).
    Scalar {
        /// Concrete `TypeId` of the leaf scalar.
        concrete_tid: TypeId,
    },
    /// Recursively flattened mandatory fixed-width `SEQUENCE`/`SET` child.
    NestedSeq {
        /// Concrete `TypeId` of the nested `SEQUENCE`/`SET`.
        seq_tid: TypeId,
        /// Flattened children whose `bit_offset`s are relative to this `NestedSeq`'s start bit.
        children: Vec<FusedBitField>,
    },
}

/// Describes one fixed-width item (leaf scalar or recursively flattened `SEQUENCE`/`SET`)
/// eligible for `FixedBitWindow` fusion.
#[derive(Clone, Debug)]
pub struct FusedBitField {
    /// Member offset inside the immediately enclosing `SEQUENCE`/`SET`.
    pub member_offset: usize,
    /// Bit offset (MSB-first) within the enclosing window or nested `SEQUENCE`/`SET`.
    pub bit_offset: u32,
    /// Exact bit width (`1..=64`).
    pub width: u32,
    /// Leaf scalar or recursively flattened nested `SEQUENCE`/`SET`.
    pub kind: FusedBitKind,
}

impl FusedBitField {
    /// Returns the total number of leaf scalar fields covered by this item (`1` for a scalar,
    /// or the sum of descendant leaf counts for a `NestedSeq`).
    pub fn leaf_count(&self) -> usize {
        match &self.kind {
            FusedBitKind::Scalar { .. } => 1,
            FusedBitKind::NestedSeq { children, .. } => {
                children.iter().map(Self::leaf_count).sum()
            }
        }
    }

    /// Appends every descendant `NestedSeq` `TypeId` (pre-order) to `out` for multi-layer
    /// `required_unroll` tracking.
    pub fn collect_nested_seqs(&self, out: &mut Vec<TypeId>) {
        if let FusedBitKind::NestedSeq { seq_tid, children } = &self.kind {
            out.push(*seq_tid);
            for child in children {
                child.collect_nested_seqs(out);
            }
        }
    }
}

/// One scalar slot in a Table-mode `BitWindowRun`, addressed by a field path `(owner_tid, member_offset)`
/// chain starting from the enclosing Table struct (length 1 for 1-layer runs, length 2..=4 for
/// cross-layer nested `offset_of!(Outer, a.b.leaf)`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TableBitWindowSlotPlan {
    /// Sequence of `(struct_tid, member_offset)` hops from the outer struct to the leaf scalar.
    pub path: Vec<(TypeId, usize)>,
    /// Right-shift from LSB of the `total_bits` big-endian window (`0..64`).
    pub bit_shift: u32,
    /// Encoded `BitWindowSlot` runtime specification.
    pub spec: TableBitWindowSlotSpec,
}

/// One fused mandatory `BitWindowRun` ready for Table VM `.rodata` emission (zero generated code).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TableBitWindowRun {
    /// Starting root member offset inside the enclosing `SEQUENCE`/`SET`.
    pub member_start: usize,
    /// Number of consecutive root members absorbed by this run (`>= 2`).
    pub member_count: usize,
    /// Total encoded bit width (`2..=64`).
    pub total_bits: u32,
    /// Flattened leaf slots in MSB-first wire order.
    pub slots: Vec<TableBitWindowSlotPlan>,
}

/// Recursively analyzes whether `raw_seq_tid` is a pure fixed-width non-extensible
/// `SEQUENCE`/`SET` (`preamble_bits == 0`, `ext_count == 0`, `payload_count >= 1`, no indirect or
/// keyed `OpenType` members, no 0-bit/`NULL` members, total width in `1..=64` bits) within
/// `depth < MAX_CROSS_LAYER_FUSE_DEPTH`.
///
/// Returned child `bit_offset`s are 0-based relative to the start of `raw_seq_tid`.
pub(crate) fn analyze_fixed_width_seq(
    tables: &IrTables<'_>,
    model: &DataModel,
    spec: PerRuleSpec,
    raw_seq_tid: TypeId,
    depth: usize,
) -> Option<(Vec<FusedBitField>, u32)> {
    if depth >= MAX_CROSS_LAYER_FUSE_DEPTH {
        return None;
    }
    let seq_tid = resolve_alias(tables, raw_seq_tid);
    if model.is_recursive(seq_tid) {
        return None;
    }
    let desc = tables.aper_type(seq_tid)?;
    if !matches!(desc.type_kind(), Some(TypeKind::Sequence | TypeKind::Set)) {
        return None;
    }
    if desc.is_extensible()
        || desc.ext_count != 0
        || desc.preamble_bits != 0
        || desc.payload_count == 0
    {
        return None;
    }
    if spec.rule == CodegenRule::Aper
        && (TypeFlags::has(desc.flags, TypeFlags::ALIGN_BEFORE)
            || TypeFlags::has(desc.flags, TypeFlags::ALIGN_PAYLOAD))
    {
        return None;
    }

    let start = desc.payload_start as usize;
    let root_cnt = usize::from(desc.payload_count);
    let members = tables.members.get(start..start + root_cnt)?;
    let mut children = Vec::with_capacity(root_cnt);
    let mut total_bits = 0u32;

    for (offset, m) in members.iter().enumerate() {
        if m.has_preamble_bit()
            || m.is_extension()
            || model.is_indirect(seq_tid, BoxEdge::Member(offset))
            || seq_member_open_type_key(tables, seq_tid, offset).is_some()
        {
            return None;
        }
        let field = if let Some((concrete_tid, w)) = spec.fixed_scalar_bit_width(tables, m) {
            if w == 0 || total_bits + w > 64 {
                return None;
            }
            FusedBitField {
                member_offset: offset,
                bit_offset: total_bits,
                width: w,
                kind: FusedBitKind::Scalar { concrete_tid },
            }
        } else {
            let child_concrete = resolve_alias(tables, m.type_id);
            let (grand_children, w) =
                analyze_fixed_width_seq(tables, model, spec, child_concrete, depth + 1)?;
            if w == 0 || total_bits + w > 64 {
                return None;
            }
            FusedBitField {
                member_offset: offset,
                bit_offset: total_bits,
                width: w,
                kind: FusedBitKind::NestedSeq {
                    seq_tid: child_concrete,
                    children: grand_children,
                },
            }
        };
        total_bits += field.width;
        children.push(field);
    }

    if total_bits == 0 || total_bits > 64 {
        return None;
    }
    Some((children, total_bits))
}

/// Groups consecutive fixed-width mandatory root members (scalars or recursively flattened
/// fixed-width `SEQUENCE`/`SET`s) of a `SEQUENCE`/`SET` into `FixedBitWindow` runs (`>= 2`
/// consecutive parent items summing to `2..=64` bits).
pub fn find_fused_bit_runs(
    tables: &IrTables<'_>,
    model: &DataModel,
    spec: PerRuleSpec,
    seq_tid: TypeId,
) -> Vec<(usize, Vec<FusedBitField>, u32)> {
    let Some(desc) = tables.aper_type(seq_tid) else {
        return Vec::new();
    };
    let start = desc.payload_start as usize;
    let root_cnt = usize::from(desc.payload_count);
    let mut runs = Vec::new();
    let mut i = 0usize;

    while i < root_cnt {
        let mut run = Vec::new();
        let mut total_bits = 0u32;
        let run_start = i;
        while i < root_cnt {
            let m = &tables.members[start + i];
            if m.has_preamble_bit()
                || m.is_extension()
                || model.is_indirect(seq_tid, BoxEdge::Member(i))
                || seq_member_open_type_key(tables, seq_tid, i).is_some()
            {
                break;
            }
            let item = if let Some((concrete_tid, w)) = spec.fixed_scalar_bit_width(tables, m) {
                if total_bits + w > 64 {
                    break;
                }
                FusedBitField {
                    member_offset: i,
                    bit_offset: total_bits,
                    width: w,
                    kind: FusedBitKind::Scalar { concrete_tid },
                }
            } else {
                let child_concrete = resolve_alias(tables, m.type_id);
                let Some((children, w)) =
                    analyze_fixed_width_seq(tables, model, spec, child_concrete, 0)
                else {
                    break;
                };
                if total_bits + w > 64 {
                    break;
                }
                FusedBitField {
                    member_offset: i,
                    bit_offset: total_bits,
                    width: w,
                    kind: FusedBitKind::NestedSeq {
                        seq_tid: child_concrete,
                        children,
                    },
                }
            };
            total_bits += item.width;
            run.push(item);
            i += 1;
        }
        if run.len() >= 2 && total_bits >= 2 {
            runs.push((run_start, run, total_bits));
        } else if run.is_empty() {
            i += 1;
        }
    }

    runs
}

/// Finds consecutive mandatory scalar runs (`>= 2` root members, `2..=64` total bits) eligible
/// for pure `.rodata` Table VM `FieldStorageKind::BitWindowRun` (zero generated code).
///
/// Stage A emits 1-layer scalar runs (strict byte-identical refactor parity); Stage B expands
/// this single function to include cross-layer nested `offset_of!` runs.
pub fn find_table_bit_window_runs(
    tables: &IrTables<'_>,
    model: &DataModel,
    spec: PerRuleSpec,
    seq_tid: TypeId,
) -> Vec<TableBitWindowRun> {
    let Some(desc) = tables.aper_type(seq_tid) else {
        return Vec::new();
    };
    let start = desc.payload_start as usize;
    let root_cnt = usize::from(desc.payload_count);
    let mut runs = Vec::new();
    let mut offset = 0usize;

    while offset < root_cnt {
        let mut raw_slots = Vec::new();
        let mut total_bits = 0u32;
        let mut j = offset;
        while j < root_cnt {
            let m = tables.members[start + j];
            if m.has_preamble_bit() || model.is_indirect(seq_tid, BoxEdge::Member(j)) {
                break;
            }
            let Some(slot_spec) = spec.table_bit_window_slot(tables, m.type_id) else {
                break;
            };
            if total_bits + u32::from(slot_spec.bit_width) > 64 {
                break;
            }
            total_bits += u32::from(slot_spec.bit_width);
            raw_slots.push((j, slot_spec));
            j += 1;
        }
        if raw_slots.len() >= 2 && total_bits >= 2 {
            let mut bit_cursor = total_bits;
            let mut slots = Vec::with_capacity(raw_slots.len());
            for (m_off, slot_spec) in raw_slots {
                bit_cursor -= u32::from(slot_spec.bit_width);
                slots.push(TableBitWindowSlotPlan {
                    path: vec![(seq_tid, m_off)],
                    bit_shift: bit_cursor,
                    spec: slot_spec,
                });
            }
            runs.push(TableBitWindowRun {
                member_start: offset,
                member_count: j - offset,
                total_bits,
                slots,
            });
            offset = j;
        } else {
            offset += 1;
        }
    }

    runs
}
