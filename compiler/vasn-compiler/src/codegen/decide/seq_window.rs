//! Phase 2 UPER register-window decode (**2E**), bounded nested-leaf struct analysis,
//! cold heavy optional outlining (**#2B**), and loop-level `RegWindowStruct` element capability.
//!
//! Pure, IR-driven, target-language-free planning consumed read-only by Phase 4
//! (`rust_common/emit_seq_opt.rs`, `rust_common/emit_seq.rs`, `rust_uper/expr.rs`) and
//! mechanically verified by [`crate::codegen::decide::verify::verify_decisions`].

use std::collections::BTreeMap;

use vasn_ir::{NO_PAYLOAD, TypeId, TypeKind, UperRegime};

use crate::codegen::decide::SeqRootSegment;
use crate::codegen::decide::seq_opt::{
    UperSeqHdrKind, ZeroBitOptKind, ZeroBitOptSet, classify_zero_bit_opt, uper_bit_width,
};
use crate::codegen::ir_view::{IntScalar, RuleIrView};
use crate::codegen::model::{DataModel, EdgeStorage, FieldModel, LogicalType, StructModel};
use crate::codegen::profile::CodegenRule;

/// Maximum nesting depth for inline leaf `SEQUENCE`/`SET` absorption inside **2C** encode packing
/// and **2E** single-refill decode windows (`0 -> 1 -> 2`).
pub const MAX_NESTED_LEAF_DEPTH: usize = 2;

/// Maximum worst-case bit width for a [`NestedLeafPlan`] absorbed inside a parent **2C**/**2E**
/// register window.
pub const MAX_NESTED_LEAF_BITS: u32 = 32;

/// Maximum worst-case fast-path bit width for a `SEQUENCE`/`SET` element eligible for loop-level
/// register-window hoisting (`decode_reg_window_struct_slice` / `encode_reg_window_struct_slice`).
///
/// Capped at `28` bits so that `63 - MAX_BITS >= 35`, allowing any 16-bit constrained `SeqOf`
/// length determinant (`16 + 28 = 44 <= 63`) plus at least two full elements per 64-bit flush.
pub const MAX_REG_WINDOW_ELEM_BITS: u32 = 28;

/// Element register-window capability attached to [`crate::codegen::decide::StructPlan`] when a
/// small UPER `Unrolled` `SEQUENCE`/`SET` exposes `__decode_reg_window` / `__encode_reg_window`
/// for parent `SEQUENCE OF` loop hoisting.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct RegWindowElemInfo {
    /// Worst-case fast-path bit width (`1..=28`).
    pub max_bits: u32,
    /// Guaranteed minimum wire bits per valid element (`1..=max_bits`), used to pre-validate
    /// `count * min_bits <= reader.remaining_bits()` before bumping `BumpArena`.
    pub min_bits: usize,
}

/// Outlined trailing heavy optional root fields for an all-optional non-extensible `SEQUENCE`/`SET`
/// whose leading root fields are compact (`<= 32` fast-path bits).
///
/// Moves rarely-present heavy optional fields (`SEQUENCE OF`, `CHOICE`, `TableVm` / non-leaf
/// `SEQUENCE`) into `#[cold] #[inline(never)]` `__decode_cold_opts` / `__encode_cold_opts`
/// helpers so the common fast path avoids callee-saved spills and stack frames and becomes
/// eligible for inlining and loop-level register-window hoisting.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ColdOptOutlinePlan {
    /// MSB-first `u64` preamble bitmask covering all outlined heavy optional root fields.
    pub cold_opt_mask: u64,
    /// Ordered root `member_offset`s of outlined heavy optional fields (`strictly ascending`).
    pub cold_members: Vec<usize>,
    /// Root `member_offset` of the first outlined heavy member (`>= 1`).
    pub first_cold_member: usize,
}

impl ColdOptOutlinePlan {
    /// Returns `true` if root member `m_idx` is outlined into the cold helper.
    #[inline]
    pub fn is_cold_member(&self, m_idx: usize) -> bool {
        self.cold_members.binary_search(&m_idx).is_ok()
    }
}

/// Complete register-window plan for a self-contained non-extensible leaf `SEQUENCE`/`SET`
/// (`1..=32` worst-case bits, bounded nesting depth `<= 2`), shared by **2C** encode packing and
/// **2E** single-refill decode windows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NestedLeafPlan {
    /// Concrete `TypeId` of this leaf `SEQUENCE`/`SET`.
    pub concrete_tid: TypeId,
    /// Root optional preamble bit count (`0..=32`).
    pub opt_count: u32,
    /// Ordered leaf items covering every root member (`0..root_fields.len()`).
    pub items: Vec<RegWindowItem>,
    /// Worst-case total wire bits (`1..=32`, including `opt_count` preamble).
    pub max_bits: u32,
    /// Guaranteed minimum wire bits (`0..=max_bits`).
    pub min_bits: u32,
    /// `true` if any item is optional or an `ExtEnum` (variable runtime bit count).
    pub dynamic_bits: bool,
    /// `true` if any item (recursively) is an `ExtEnum` requiring cold extension fallback.
    pub has_ext_enum: bool,
    /// Non-zero bitmask when all root fields are optional with `>= 2` non-2A payload fields.
    pub all_opt_payload_mask: u64,
}

/// One extracted/packed field inside a **2E** [`UperDecodeWindowPlan`] or [`NestedLeafPlan`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RegWindowItem {
    /// Interleaved **2A** zero-wire-bit optional (`NULL` or 1-variant non-extensible `ENUMERATED`).
    ZeroBitOpt {
        /// Root member offset inside the enclosing struct.
        m_idx: usize,
        /// Zero-wire-bit constant value kind (`Null` or `UnitEnum`).
        kind: ZeroBitOptKind,
    },
    /// Mandatory zero-wire-bit constant (`NULL` or 1-variant non-extensible `ENUMERATED`).
    UnitVal {
        /// Root member offset inside the enclosing struct.
        m_idx: usize,
        /// Constant value kind (`Null` or `UnitEnum`).
        kind: ZeroBitOptKind,
    },
    /// Absorbed top-level `SeqRootSegment::FusedBitWindow` at `seg_idx`.
    FusedWindow {
        /// Index of the absorbed `FusedBitWindow` segment in `segments`.
        seg_idx: usize,
        /// Total bit width of the fused window (`2..=56`).
        width: u32,
    },
    /// Mandatory or optional `BOOLEAN` (1 bit).
    Bool {
        /// Root member offset inside the enclosing struct.
        m_idx: usize,
        /// `true` if optional/default.
        is_opt: bool,
    },
    /// Mandatory or optional inline fixed-size `BIT STRING` (`1..=56` bits).
    FixedBitString {
        /// Root member offset inside the enclosing struct.
        m_idx: usize,
        /// `true` if optional/default.
        is_opt: bool,
        /// Fixed bit length (`1..=56`).
        bits: u32,
    },
    /// Mandatory or optional UPER `ConstrainedBitField` integer (`1..=56` bits).
    ConstrainedInt {
        /// Root member offset inside the enclosing struct.
        m_idx: usize,
        /// `true` if optional/default.
        is_opt: bool,
        /// Inclusive lower bound.
        lb: i64,
        /// Value count `ub - lb + 1`.
        range: u64,
        /// Exact UPER bit width `ceil(log2(range))`.
        bits: u32,
        /// Target Rust integer scalar representation.
        scalar: IntScalar,
    },
    /// Mandatory or optional non-extensible `ENUMERATED` (`2..=32` variants).
    NonExtEnum {
        /// Root member offset inside the enclosing struct.
        m_idx: usize,
        /// Concrete `TypeId` of the `ENUMERATED` type.
        concrete_tid: TypeId,
        /// `true` if optional/default.
        is_opt: bool,
        /// Exact UPER bit width `ceil(log2(root_count))`.
        bits: u32,
        /// Number of root enumeration items (`2..=32`).
        root_count: usize,
    },
    /// Mandatory or optional extensible `ENUMERATED` (`2..=32` root variants; fast root path
    /// consumes `1 + root_bits`, rare `ext_bit == 1` falls back to cold extension codec).
    ExtEnum {
        /// Root member offset inside the enclosing struct.
        m_idx: usize,
        /// Concrete `TypeId` of the extensible `ENUMERATED` type.
        concrete_tid: TypeId,
        /// `true` if optional/default.
        is_opt: bool,
        /// Bit width of root enumeration indices (`ceil(log2(root_count))`).
        root_bits: u32,
        /// Number of root enumeration items (`2..=32`).
        root_count: usize,
        /// `true` if represented as `#[repr(C, u16)]` fast extensible enum.
        fast_ext_enum: bool,
    },
    /// Mandatory or optional inline non-extensible small leaf `SEQUENCE`/`SET` (`depth <= 2`).
    NestedLeaf {
        /// Root member offset inside the enclosing struct.
        m_idx: usize,
        /// `true` if optional/default.
        is_opt: bool,
        /// Recursive leaf window plan (`max_bits <= 32`).
        leaf: Box<NestedLeafPlan>,
    },
}

impl RegWindowItem {
    /// Returns the root `member_offset` for single-member items (`None` for `FusedWindow`).
    #[inline]
    pub const fn member_offset(&self) -> Option<usize> {
        match self {
            Self::FusedWindow { .. } => None,
            Self::ZeroBitOpt { m_idx, .. }
            | Self::UnitVal { m_idx, .. }
            | Self::Bool { m_idx, .. }
            | Self::FixedBitString { m_idx, .. }
            | Self::ConstrainedInt { m_idx, .. }
            | Self::NonExtEnum { m_idx, .. }
            | Self::ExtEnum { m_idx, .. }
            | Self::NestedLeaf { m_idx, .. } => Some(*m_idx),
        }
    }

    /// Returns `true` if this item consumes zero wire bits (`ZeroBitOpt` or `UnitVal`).
    #[inline]
    pub const fn is_zero_bit(&self) -> bool {
        matches!(self, Self::ZeroBitOpt { .. } | Self::UnitVal { .. })
    }

    /// Returns `true` if this item is optional/default (`is_opt == true`).
    #[inline]
    pub const fn is_optional_payload(&self) -> bool {
        match self {
            Self::Bool { is_opt, .. }
            | Self::FixedBitString { is_opt, .. }
            | Self::ConstrainedInt { is_opt, .. }
            | Self::NonExtEnum { is_opt, .. }
            | Self::ExtEnum { is_opt, .. }
            | Self::NestedLeaf { is_opt, .. } => *is_opt,
            Self::ZeroBitOpt { .. } | Self::UnitVal { .. } | Self::FusedWindow { .. } => false,
        }
    }
}

/// Optional trailing mandatory `SEQUENCE OF` constrained length determinant absorbed into **2E**.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct DecodeWindowSeqOfTail {
    /// Root member offset of the `SEQUENCE OF` field.
    pub m_idx: usize,
    /// Concrete `TypeId` of the `SEQUENCE OF` type.
    pub concrete_tid: TypeId,
    /// Inclusive lower bound (`lb < ub`).
    pub lb: u32,
    /// Length value count `ub - lb + 1`.
    pub len_range: u64,
    /// Exact UPER bit width `ceil(log2(len_range))`.
    pub len_bits: u32,
}

/// Verified Phase 2 plan for **2E** UPER single-refill register-window decoding (`<= 56` max bits).
///
/// Unlike **2D** ([`crate::codegen::decide::UperDecodePrefixPlan`]), which requires strictly
/// mandatory leading fields, **2E** handles optional fields, extensible enumerations, and bounded
/// nested leaf `SEQUENCE`/`SET`s inside a single `BitReader::refill_for_window(max_bits)` +
/// local `(__buf, __left)` shift register with a single EOF check at commit time.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UperDecodeWindowPlan {
    /// Leading header kind extracted from top bits of `__buf`.
    pub hdr: UperSeqHdrKind,
    /// Ordered leading items extracted from `(__buf, __left)`.
    pub items: Vec<RegWindowItem>,
    /// Optional trailing mandatory `SEQUENCE OF` constrained length determinant absorbed into `__buf`.
    pub tail_seq_of: Option<DecodeWindowSeqOfTail>,
    /// Worst-case total bits consumed across the window (`1..=56`).
    pub max_bits: u32,
    /// Guaranteed minimum bits consumed across the window (`0..=max_bits`).
    pub min_bits: u32,
    /// Number of logical `BitReader` reads collapsed by this window.
    pub read_ops: usize,
    /// `true` if at least one item is an optional payload, `ExtEnum`, or `NestedLeaf`.
    pub has_conditional_or_nested: bool,
    /// Number of leading `SeqRootSegment`s consumed by this window.
    pub consumed_segs: usize,
    /// When all root fields are optional (`2B + 2E`), bitmask of optional payload fields inside
    /// `items` (`>= 2` bits enables a single `(preamble & mask) == 0` fast-skip guard).
    pub prefix_payload_mask: u64,
}

/// Classifies one inline root field into a [`RegWindowItem`] if it fits within `budget` bits.
///
/// Returns `(item, max_item_bits, min_item_bits, item_read_ops, is_dynamic, has_ext_enum)`.
#[allow(clippy::type_complexity)]
fn classify_reg_window_field(
    model: &DataModel,
    ir: &RuleIrView<'_>,
    f: &FieldModel,
    budget: u32,
    leaf_depth: usize,
    for_encode_compat: bool,
) -> Option<(RegWindowItem, u32, u32, usize, bool, bool)> {
    let m_idx = f.member_offset;
    if let Some(kind) = classify_zero_bit_opt(model, f) {
        return Some((
            RegWindowItem::ZeroBitOpt { m_idx, kind },
            0,
            0,
            0,
            false,
            false,
        ));
    }
    if f.storage != EdgeStorage::Inline || f.keyed_open_type.is_some() {
        return None;
    }
    let is_opt = f.has_preamble_bit;
    match model.logical_type(f.concrete_tid)? {
        LogicalType::Leaf(TypeKind::Null) => Some((
            RegWindowItem::UnitVal {
                m_idx,
                kind: ZeroBitOptKind::Null,
            },
            0,
            0,
            0,
            false,
            false,
        )),
        LogicalType::Leaf(TypeKind::Boolean) => {
            if budget < 1 {
                return None;
            }
            Some((
                RegWindowItem::Bool { m_idx, is_opt },
                1,
                u32::from(!is_opt),
                1,
                is_opt,
                false,
            ))
        }
        LogicalType::Leaf(TypeKind::BitString) => {
            let bits = ir.inline_bit_string(f.concrete_tid)?;
            if !(1..=56).contains(&bits) || bits > budget {
                return None;
            }
            Some((
                RegWindowItem::FixedBitString {
                    m_idx,
                    is_opt,
                    bits,
                },
                bits,
                if is_opt { 0 } else { bits },
                1,
                is_opt,
                false,
            ))
        }
        LogicalType::Leaf(TypeKind::Integer) => {
            let desc = ir.raw_uper_desc(f.concrete_tid)?;
            let scalar = ir.int_scalar_for(f.concrete_tid);
            if desc.is_extensible()
                || desc.regime() != Some(UperRegime::ConstrainedBitField)
                || desc.payload_start != NO_PAYLOAD
            {
                return None;
            }
            if for_encode_compat && matches!(scalar, IntScalar::U64 | IntScalar::I128) {
                return None;
            }
            let range = u64::from(desc.range_or_ub);
            if range < 2 {
                return None;
            }
            let bits = uper_bit_width(range);
            if bits > 56 || bits > budget {
                return None;
            }
            Some((
                RegWindowItem::ConstrainedInt {
                    m_idx,
                    is_opt,
                    lb: desc.lb_or_aux,
                    range,
                    bits,
                    scalar,
                },
                bits,
                if is_opt { 0 } else { bits },
                1,
                is_opt,
                false,
            ))
        }
        LogicalType::Enum(e) => {
            if !e.extensible {
                if e.root_count == 1 {
                    return Some((
                        RegWindowItem::UnitVal {
                            m_idx,
                            kind: ZeroBitOptKind::UnitEnum(f.concrete_tid),
                        },
                        0,
                        0,
                        0,
                        false,
                        false,
                    ));
                }
                if !(2..=32).contains(&e.root_count) {
                    return None;
                }
                let bits = uper_bit_width(u64::from(e.root_count));
                if bits > budget {
                    return None;
                }
                Some((
                    RegWindowItem::NonExtEnum {
                        m_idx,
                        concrete_tid: f.concrete_tid,
                        is_opt,
                        bits,
                        root_count: usize::from(e.root_count),
                    },
                    bits,
                    if is_opt { 0 } else { bits },
                    1,
                    is_opt,
                    false,
                ))
            } else {
                if !(2..=32).contains(&e.root_count) {
                    return None;
                }
                let root_bits = uper_bit_width(u64::from(e.root_count));
                let total_bits = 1 + root_bits;
                if total_bits > 16 || total_bits > budget {
                    return None;
                }
                // Mandatory extensible enum consumes at least 1 bit (`ext_bit`) on wire.
                Some((
                    RegWindowItem::ExtEnum {
                        m_idx,
                        concrete_tid: f.concrete_tid,
                        is_opt,
                        root_bits,
                        root_count: usize::from(e.root_count),
                        fast_ext_enum: e.fast_ext_enum,
                    },
                    total_bits,
                    u32::from(!is_opt),
                    1,
                    true,
                    true,
                ))
            }
        }
        LogicalType::Struct(_) if leaf_depth < MAX_NESTED_LEAF_DEPTH => {
            let child_budget = budget.min(MAX_NESTED_LEAF_BITS);
            let leaf = analyze_nested_leaf_inner(model, ir, f.concrete_tid, leaf_depth + 1)?;
            if leaf.max_bits > child_budget {
                return None;
            }
            let max_b = leaf.max_bits;
            let min_b = if is_opt { 0 } else { leaf.min_bits };
            let dyn_b = is_opt || leaf.dynamic_bits;
            let has_ext = leaf.has_ext_enum;
            let reads = count_leaf_read_ops(&leaf);
            Some((
                RegWindowItem::NestedLeaf {
                    m_idx,
                    is_opt,
                    leaf: Box::new(leaf),
                },
                max_b,
                min_b,
                reads.max(1),
                dyn_b,
                has_ext,
            ))
        }
        _ => None,
    }
}

fn count_leaf_read_ops(leaf: &NestedLeafPlan) -> usize {
    let mut ops = usize::from(leaf.opt_count > 0);
    for item in &leaf.items {
        match item {
            RegWindowItem::ZeroBitOpt { .. } | RegWindowItem::UnitVal { .. } => {}
            RegWindowItem::NestedLeaf { leaf: sub, .. } => ops += count_leaf_read_ops(sub),
            _ => ops += 1,
        }
    }
    ops
}

/// Analyzes whether `tid` is a self-contained non-extensible UPER leaf `SEQUENCE`/`SET`
/// (`1..=32` worst-case bits, `<= 8` root fields, nesting depth `<= 2`) safe to absorb into both
/// **2C** encode packing and **2E** decode register windows.
pub(crate) fn analyze_nested_leaf(
    model: &DataModel,
    ir: &RuleIrView<'_>,
    tid: TypeId,
) -> Option<NestedLeafPlan> {
    if ir.rule() != CodegenRule::Uper {
        return None;
    }
    analyze_nested_leaf_inner(model, ir, tid, 0)
}

fn analyze_nested_leaf_inner(
    model: &DataModel,
    ir: &RuleIrView<'_>,
    tid: TypeId,
    depth: usize,
) -> Option<NestedLeafPlan> {
    if depth > MAX_NESTED_LEAF_DEPTH || model.is_recursive(tid) {
        return None;
    }
    let concrete_tid = ir.resolve_alias(tid);
    let LogicalType::Struct(s) = model.logical_type(concrete_tid)? else {
        return None;
    };
    if s.extensible
        || !s.ext_items.is_empty()
        || s.root_fields.is_empty()
        || s.root_fields.len() > 8
        || s.opt_root_count > MAX_NESTED_LEAF_BITS as usize
    {
        return None;
    }
    let opt_count = s.opt_root_count as u32;
    let mut max_bits = opt_count;
    let mut min_bits = opt_count;
    let mut dynamic_bits = false;
    let mut has_ext_enum = false;
    let mut items = Vec::with_capacity(s.root_fields.len());

    for f in &s.root_fields {
        let budget = MAX_NESTED_LEAF_BITS.checked_sub(max_bits)?;
        let (item, item_max, item_min, _reads, item_dyn, item_ext) =
            classify_reg_window_field(model, ir, f, budget, depth, true)?;
        max_bits += item_max;
        min_bits += item_min;
        dynamic_bits |= item_dyn;
        has_ext_enum |= item_ext;
        items.push(item);
    }
    if max_bits == 0 || max_bits > MAX_NESTED_LEAF_BITS {
        return None;
    }

    let all_opt_payload_mask = if s.opt_root_count == s.root_fields.len()
        && (2..=64).contains(&s.opt_root_count)
    {
        let mut mask = 0u64;
        for item in &items {
            if !item.is_zero_bit()
                && let Some(m_idx) = item.member_offset()
            {
                let shift = s.opt_root_count - 1 - m_idx;
                mask |= 1u64 << shift;
            }
        }
        if mask.count_ones() >= 2 { mask } else { 0 }
    } else {
        0
    };

    Some(NestedLeafPlan {
        concrete_tid,
        opt_count,
        items,
        max_bits,
        min_bits,
        dynamic_bits,
        has_ext_enum,
        all_opt_payload_mask,
    })
}

/// Returns `true` if optional root field `f` is a heavy container/non-leaf struct that warrants
/// outlining when it appears at the tail of an all-optional compact UPER `SEQUENCE`/`SET`.
fn is_heavy_opt_field(model: &DataModel, ir: &RuleIrView<'_>, f: &FieldModel) -> bool {
    if !f.has_preamble_bit {
        return false;
    }
    if f.keyed_open_type.is_some() {
        return true;
    }
    match model.logical_type(f.concrete_tid) {
        Some(LogicalType::SeqOf(_) | LogicalType::Choice(_) | LogicalType::KeyedOpenType(_)) => {
            true
        }
        Some(LogicalType::Struct(_)) => {
            f.storage != EdgeStorage::Inline || analyze_nested_leaf(model, ir, f.concrete_tid).is_none()
        }
        _ => false,
    }
}

/// Plans [`ColdOptOutlinePlan`] for a non-extensible all-optional UPER `SEQUENCE`/`SET` whose
/// leading fields are compact (`<= 32` fast-path bits) and whose trailing fields are heavy
/// optional fields (e.g., `BandParametersV1530`, `BandParametersV1430`).
pub(crate) fn plan_cold_opt_outline(
    model: &DataModel,
    ir: &RuleIrView<'_>,
    s: &StructModel,
    segments: &[SeqRootSegment],
    opt_pos_map: &BTreeMap<usize, usize>,
    zero_bit_opts: &ZeroBitOptSet,
) -> Option<ColdOptOutlinePlan> {
    if ir.rule() != CodegenRule::Uper {
        return None;
    }
    let opt_count = s.opt_root_count;
    if s.extensible
        || !s.ext_items.is_empty()
        || opt_count != s.root_fields.len()
        || !(2..=MAX_REG_WINDOW_ELEM_BITS as usize).contains(&opt_count)
    {
        return None;
    }
    if !segments
        .iter()
        .all(|seg| matches!(seg, SeqRootSegment::SingleMember(_)))
    {
        return None;
    }

    let mut cold_members = Vec::new();
    let mut cold_opt_mask = 0u64;
    let mut first_cold_member: Option<usize> = None;
    let mut fast_bits = opt_count as u32;

    for (m_idx, f) in s.root_fields.iter().enumerate() {
        if zero_bit_opts.contains(m_idx) {
            continue;
        }
        if is_heavy_opt_field(model, ir, f) {
            if m_idx == 0 {
                // Never outline field 0 of an all-optional wrapper (e.g. primary list field).
                return None;
            }
            if first_cold_member.is_none() {
                first_cold_member = Some(m_idx);
            }
            cold_members.push(m_idx);
            let opt_pos = opt_pos_map[&m_idx];
            cold_opt_mask |= 1u64 << (opt_count - 1 - opt_pos);
            continue;
        }
        // Any non-2A light field appearing AFTER a heavy field breaks tail wire ordering.
        if first_cold_member.is_some() {
            return None;
        }
        let budget = MAX_REG_WINDOW_ELEM_BITS.checked_sub(fast_bits)?;
        let (_item, item_max, _min, _reads, _dyn, _ext) =
            classify_reg_window_field(model, ir, f, budget, 0, true)?;
        fast_bits += item_max;
    }

    let first_cold_member = first_cold_member?;
    if cold_members.is_empty() || fast_bits > MAX_REG_WINDOW_ELEM_BITS {
        return None;
    }
    Some(ColdOptOutlinePlan {
        cold_opt_mask,
        cold_members,
        first_cold_member,
    })
}

/// Plans **2E** [`UperDecodeWindowPlan`] for a UPER codegen `SEQUENCE`/`SET` struct.
#[allow(clippy::too_many_arguments)]
pub(crate) fn plan_uper_decode_window(
    model: &DataModel,
    ir: &RuleIrView<'_>,
    s: &StructModel,
    segments: &[SeqRootSegment],
    header_fusion_bits: Option<u32>,
    opt_pos_map: &BTreeMap<usize, usize>,
    zero_bit_opts: &ZeroBitOptSet,
    all_opt_mask: Option<u64>,
    cold_opt_outline: Option<&ColdOptOutlinePlan>,
) -> Option<UperDecodeWindowPlan> {
    if ir.rule() != CodegenRule::Uper {
        return None;
    }
    let hdr = UperSeqHdrKind::from_struct(s, header_fusion_bits, 55)?;
    let mut max_bits = hdr.bits();
    let mut min_bits = hdr.bits();
    let mut read_ops = usize::from(max_bits > 0);
    let mut has_conditional_or_nested = false;
    let mut items = Vec::new();
    let mut tail_seq_of = None;
    let mut consumed_segs = 0usize;

    for (seg_idx, seg) in segments.iter().enumerate() {
        match seg {
            SeqRootSegment::FusedBitWindow(run) => {
                if run.total_bits <= 56 && max_bits + run.total_bits <= 56 {
                    items.push(RegWindowItem::FusedWindow {
                        seg_idx,
                        width: run.total_bits,
                    });
                    max_bits += run.total_bits;
                    min_bits += run.total_bits;
                    read_ops += 1;
                    consumed_segs += 1;
                } else {
                    break;
                }
            }
            SeqRootSegment::SparsePreamble(_) => break,
            SeqRootSegment::SingleMember(m_idx) => {
                let m_idx = *m_idx;
                let f = &s.root_fields[m_idx];
                if let Some(kind) = zero_bit_opts.get(m_idx) {
                    items.push(RegWindowItem::ZeroBitOpt { m_idx, kind });
                    consumed_segs += 1;
                    continue;
                }
                if let Some(cold) = cold_opt_outline
                    && cold.is_cold_member(m_idx)
                {
                    // Cold outlined tail members are handled after the register window; skip over
                    // them only if trailing members are also cold/2A (guaranteed by ColdOptOutlinePlan).
                    consumed_segs += 1;
                    continue;
                }
                // Trailing mandatory SeqOf length determinant (same contract as 2D).
                if !f.has_preamble_bit
                    && f.storage == EdgeStorage::Inline
                    && f.keyed_open_type.is_none()
                    && let Some(LogicalType::SeqOf(so)) = model.logical_type(f.concrete_tid)
                {
                    if !so.size_extensible
                        && let Some(ub) = so.size_ub
                        && so.size_lb < ub
                        && ub < 65536
                    {
                        let len_range = u64::from(ub - so.size_lb) + 1;
                        let len_bits = uper_bit_width(len_range);
                        if max_bits + len_bits <= 56 {
                            tail_seq_of = Some(DecodeWindowSeqOfTail {
                                m_idx,
                                concrete_tid: f.concrete_tid,
                                lb: so.size_lb,
                                len_range,
                                len_bits,
                            });
                            max_bits += len_bits;
                            min_bits += len_bits;
                            read_ops += 1;
                            consumed_segs += 1;
                        }
                    }
                    break;
                }
                let budget = 56u32.saturating_sub(max_bits);
                let Some((item, item_max, item_min, item_reads, item_dyn, item_ext)) =
                    classify_reg_window_field(model, ir, f, budget, 0, false)
                else {
                    break;
                };
                if item_dyn || item_ext || matches!(item, RegWindowItem::NestedLeaf { .. }) {
                    has_conditional_or_nested = true;
                }
                items.push(item);
                max_bits += item_max;
                min_bits += item_min;
                read_ops += item_reads;
                consumed_segs += 1;
            }
        }
    }

    if max_bits == 0 || max_bits > 56 {
        return None;
    }
    let allow_single_read = cold_opt_outline.is_some()
        && consumed_segs == segments.len()
        && max_bits <= MAX_REG_WINDOW_ELEM_BITS;
    if read_ops < 2 && !allow_single_read {
        return None;
    }

    let prefix_payload_mask = if all_opt_mask.is_some() {
        let mut pmask = 0u64;
        for item in &items {
            if item.is_optional_payload()
                && let Some(m_idx) = item.member_offset()
            {
                let opt_pos = opt_pos_map[&m_idx];
                pmask |= 1u64 << (s.opt_root_count - 1 - opt_pos);
            }
        }
        pmask
    } else {
        0
    };

    Some(UperDecodeWindowPlan {
        hdr,
        items,
        tail_seq_of,
        max_bits,
        min_bits,
        read_ops,
        has_conditional_or_nested,
        consumed_segs,
        prefix_payload_mask,
    })
}
