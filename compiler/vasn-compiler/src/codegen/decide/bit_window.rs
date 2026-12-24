//! Unified `FixedBitWindow` (1..4 layers) and Table-mode `BitWindowRun` analyzer over Phase 1
//! [`DataModel`] and [`RuleIrView`] (zero access to raw `IrTables::members`).

use std::collections::BTreeSet;

use vasn_ir::TypeId;

use crate::codegen::decide::cost_model::CostModel;
use crate::codegen::ir_view::{RuleIrView, TableBitWindowSlotSpec};
use crate::codegen::model::{DataModel, EdgeStorage, LogicalType, StructModel};
use crate::codegen::profile::CodegenRule;

/// Kind of fixed-width item packed inside a `FixedBitWindow` run.
#[derive(Clone, Debug, PartialEq, Eq)]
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
#[derive(Clone, Debug, PartialEq, Eq)]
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
    /// Returns the total number of leaf scalar fields covered by this item.
    pub fn leaf_count(&self) -> usize {
        match &self.kind {
            FusedBitKind::Scalar { .. } => 1,
            FusedBitKind::NestedSeq { children, .. } => {
                children.iter().map(Self::leaf_count).sum()
            }
        }
    }

    /// Appends every descendant `NestedSeq` `TypeId` (pre-order) to `out`.
    pub fn collect_nested_seqs(&self, out: &mut Vec<TypeId>) {
        if let FusedBitKind::NestedSeq { seq_tid, children } = &self.kind {
            out.push(*seq_tid);
            for child in children {
                child.collect_nested_seqs(out);
            }
        }
    }
}

/// One fused mandatory `FixedBitWindow` run for Unrolled / ColdGen codegen.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FusedBitRun {
    /// Starting root member offset inside the enclosing `SEQUENCE`/`SET`.
    pub member_start: usize,
    /// Consecutive top-level fused items (`fields.len()` == absorbed root member count).
    pub fields: Vec<FusedBitField>,
    /// Total encoded bit width (`2..=64`).
    pub total_bits: u32,
}

impl FusedBitRun {
    /// Returns the number of top-level root members absorbed by this run.
    #[inline]
    pub fn member_count(&self) -> usize {
        self.fields.len()
    }
}

/// One scalar slot in a Table-mode `BitWindowRun`, addressed by a `(struct_tid, member_offset)`
/// path chain from the enclosing Table struct (length `1..=4`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TableBitWindowSlotPlan {
    /// Sequence of `(struct_tid, member_offset)` hops from the outer struct to the leaf scalar.
    pub path: Vec<(TypeId, usize)>,
    /// Right-shift from LSB of the `total_bits` big-endian window (`0..64`).
    pub bit_shift: u32,
    /// Encoded `BitWindowSlot` runtime specification.
    pub spec: TableBitWindowSlotSpec,
}

/// One fused mandatory `BitWindowRun` ready for Table VM `.rodata` emission.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TableBitWindowRun {
    /// Starting root member offset inside the enclosing `SEQUENCE`/`SET`.
    pub member_start: usize,
    /// Number of consecutive root members absorbed by this run (`>= 1`).
    pub member_count: usize,
    /// Total encoded bit width (`2..=64`).
    pub total_bits: u32,
    /// Flattened leaf slots in MSB-first wire order.
    pub slots: Vec<TableBitWindowSlotPlan>,
}

/// Validates that `raw_seq_tid` is a non-recursive, non-flattened, non-extensible, zero-preamble,
/// non-empty `LogicalType::Struct` without APER alignment flags within `max_depth`.
fn fusable_fixed_struct<'m>(
    model: &'m DataModel,
    ir: &RuleIrView<'_>,
    raw_seq_tid: TypeId,
    depth: usize,
    max_depth: usize,
) -> Option<(TypeId, &'m StructModel)> {
    if depth >= max_depth {
        return None;
    }
    let seq_tid = ir.resolve_alias(raw_seq_tid);
    if model.is_recursive(seq_tid) {
        return None;
    }
    let LogicalType::Struct(s) = model.logical_type(seq_tid)? else {
        return None;
    };
    if s.extensible
        || !s.ext_items.is_empty()
        || s.preamble_bits_hint != 0
        || s.root_fields.is_empty()
    {
        return None;
    }
    if ir.rule() == CodegenRule::Aper && s.has_aper_align_flags {
        return None;
    }
    Some((seq_tid, s))
}

/// Recursively analyzes whether `raw_seq_tid` is a pure fixed-width non-extensible `SEQUENCE`/`SET`
/// (`total_bits in 1..=64`) within `depth < cost.max_cross_layer_fuse_depth`.
pub(crate) fn analyze_fixed_width_seq(
    model: &DataModel,
    ir: &RuleIrView<'_>,
    cost: &CostModel,
    raw_seq_tid: TypeId,
    depth: usize,
) -> Option<(Vec<FusedBitField>, u32)> {
    let (_seq_tid, s) = fusable_fixed_struct(
        model,
        ir,
        raw_seq_tid,
        depth,
        cost.max_cross_layer_fuse_depth,
    )?;
    let mut children = Vec::with_capacity(s.root_fields.len());
    let mut total_bits = 0u32;

    for f in &s.root_fields {
        if f.has_preamble_bit
            || f.is_extension
            || f.storage != EdgeStorage::Inline
            || f.keyed_open_type.is_some()
        {
            return None;
        }
        let field = if let Some((concrete_tid, w)) = ir.fixed_scalar_bit_width(f.type_id) {
            if w == 0 || total_bits + w > 64 {
                return None;
            }
            FusedBitField {
                member_offset: f.member_offset,
                bit_offset: total_bits,
                width: w,
                kind: FusedBitKind::Scalar { concrete_tid },
            }
        } else {
            let (grand_children, w) =
                analyze_fixed_width_seq(model, ir, cost, f.concrete_tid, depth + 1)?;
            if w == 0 || total_bits + w > 64 {
                return None;
            }
            FusedBitField {
                member_offset: f.member_offset,
                bit_offset: total_bits,
                width: w,
                kind: FusedBitKind::NestedSeq {
                    seq_tid: f.concrete_tid,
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

/// Groups consecutive fixed-width mandatory root members of `s` into `FixedBitWindow` runs.
pub(crate) fn find_fused_bit_runs(
    model: &DataModel,
    ir: &RuleIrView<'_>,
    cost: &CostModel,
    s: &StructModel,
) -> Vec<FusedBitRun> {
    let root_cnt = s.root_fields.len();
    let mut runs = Vec::new();
    let mut i = 0usize;

    while i < root_cnt {
        let mut run = Vec::new();
        let mut total_bits = 0u32;
        let run_start = i;
        while i < root_cnt {
            let f = &s.root_fields[i];
            if f.has_preamble_bit
                || f.is_extension
                || f.storage != EdgeStorage::Inline
                || f.keyed_open_type.is_some()
            {
                break;
            }
            let item = if let Some((concrete_tid, w)) = ir.fixed_scalar_bit_width(f.type_id) {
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
                let Some((children, w)) =
                    analyze_fixed_width_seq(model, ir, cost, f.concrete_tid, 0)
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
                        seq_tid: f.concrete_tid,
                        children,
                    },
                }
            };
            total_bits += item.width;
            run.push(item);
            i += 1;
        }
        // Unrolled `FixedBitWindow` requires at least 2 flattened leaf scalar fields
        // (`total_bits >= 2`), matching `find_table_bit_window_runs` so a single mandatory
        // nested fixed-width struct fuses cleanly across layers.
        let leaf_count: usize = run.iter().map(FusedBitField::leaf_count).sum();
        if leaf_count >= 2 && total_bits >= 2 {
            runs.push(FusedBitRun {
                member_start: run_start,
                fields: run,
                total_bits,
            });
        } else if run.is_empty() {
            i += 1;
        }
    }

    runs
}

#[derive(Copy, Clone)]
struct TableBwCtx<'a> {
    model: &'a DataModel,
    ir: &'a RuleIrView<'a>,
    max_depth: usize,
}

impl TableBwCtx<'_> {
    fn collect_fixed_seq_slots(
        self,
        raw_seq_tid: TypeId,
        path_prefix: &mut Vec<(TypeId, usize)>,
        out_slots: &mut Vec<(Vec<(TypeId, usize)>, TableBitWindowSlotSpec)>,
        max_remaining_bits: u32,
        depth: usize,
    ) -> Option<u32> {
        let (seq_tid, s) =
            fusable_fixed_struct(self.model, self.ir, raw_seq_tid, depth, self.max_depth)?;
        let mut added_bits = 0u32;

        for f in &s.root_fields {
            if f.has_preamble_bit || f.is_extension || f.storage != EdgeStorage::Inline {
                return None;
            }
            path_prefix.push((seq_tid, f.member_offset));
            if let Some(slot_spec) = self.ir.table_bit_window_slot(f.type_id) {
                let w = u32::from(slot_spec.bit_width);
                if w == 0 || added_bits + w > max_remaining_bits {
                    path_prefix.pop();
                    return None;
                }
                added_bits += w;
                out_slots.push((path_prefix.clone(), slot_spec));
            } else {
                let rem = max_remaining_bits.saturating_sub(added_bits);
                let Some(cb) = self.collect_fixed_seq_slots(
                    f.type_id,
                    path_prefix,
                    out_slots,
                    rem,
                    depth + 1,
                ) else {
                    path_prefix.pop();
                    return None;
                };
                if cb == 0 || added_bits + cb > max_remaining_bits {
                    path_prefix.pop();
                    return None;
                }
                added_bits += cb;
            }
            path_prefix.pop();
        }

        if added_bits == 0 || added_bits > max_remaining_bits {
            return None;
        }
        Some(added_bits)
    }
}

/// Finds consecutive mandatory runs (`>= 2` leaf scalar slots, `2..=64` total bits, up to 4 layers)
/// eligible for pure `.rodata` Table VM `FieldStorageKind::BitWindowRun`.
pub(crate) fn find_table_bit_window_runs(
    model: &DataModel,
    ir: &RuleIrView<'_>,
    cost: &CostModel,
    seq_tid: TypeId,
    s: &StructModel,
) -> Vec<TableBitWindowRun> {
    let ctx = TableBwCtx {
        model,
        ir,
        max_depth: cost.max_cross_layer_fuse_depth,
    };
    let root_cnt = s.root_fields.len();
    let mut runs = Vec::new();
    let mut offset = 0usize;

    while offset < root_cnt {
        let mut raw_slots: Vec<(Vec<(TypeId, usize)>, TableBitWindowSlotSpec)> = Vec::new();
        let mut total_bits = 0u32;
        let mut j = offset;
        while j < root_cnt {
            let f = &s.root_fields[j];
            if f.has_preamble_bit || f.is_extension || f.storage != EdgeStorage::Inline {
                break;
            }
            if let Some(slot_spec) = ir.table_bit_window_slot(f.type_id) {
                let w = u32::from(slot_spec.bit_width);
                if w == 0 || total_bits + w > 64 {
                    break;
                }
                total_bits += w;
                raw_slots.push((vec![(seq_tid, j)], slot_spec));
                j += 1;
            } else {
                let rem = 64 - total_bits;
                if rem == 0 {
                    break;
                }
                let saved_len = raw_slots.len();
                let mut prefix = vec![(seq_tid, j)];
                if let Some(cb) =
                    ctx.collect_fixed_seq_slots(f.type_id, &mut prefix, &mut raw_slots, rem, 0)
                {
                    total_bits += cb;
                    j += 1;
                } else {
                    raw_slots.truncate(saved_len);
                    break;
                }
            }
        }
        if raw_slots.len() >= 2 && total_bits >= 2 {
            let mut bit_cursor = total_bits;
            let mut slots = Vec::with_capacity(raw_slots.len());
            for (path, slot_spec) in raw_slots {
                bit_cursor -= u32::from(slot_spec.bit_width);
                slots.push(TableBitWindowSlotPlan {
                    path,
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

/// Collects all types required to promote alongside `anchor` for `runs`, returning
/// `(required_unroll, is_cross_layer)`.
pub(crate) fn fbw_required_unroll(anchor: TypeId, runs: &[FusedBitRun]) -> (Vec<TypeId>, bool) {
    let mut required = vec![anchor];
    let mut seen = BTreeSet::from([anchor]);
    let mut nested = Vec::new();
    for run in runs {
        for f in &run.fields {
            f.collect_nested_seqs(&mut nested);
        }
    }
    let is_cross_layer = !nested.is_empty();
    for child_tid in nested {
        if seen.insert(child_tid) {
            required.push(child_tid);
        }
    }
    (required, is_cross_layer)
}
