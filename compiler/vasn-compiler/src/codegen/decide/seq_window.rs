//! Phase 2 UPER register-window decode (**2E**), bounded nested-leaf struct analysis,
//! cold heavy optional outlining (**#2B**), and loop-level `RegWindowStruct` element capability.
//!
//! Pure, IR-driven, target-language-free planning consumed read-only by Phase 4
//! (`rust_common/emit_seq_opt.rs`, `rust_common/emit_seq.rs`, `rust_uper/expr.rs`) and
//! mechanically verified by [`crate::codegen::decide::verify::verify_decisions`].

use std::collections::BTreeMap;

use vasn_ir::{NO_PAYLOAD, TypeId, TypeKind, UperRegime};

use crate::codegen::decide::seq_opt::{
    UperSeqHdrKind, ZeroBitOptKind, ZeroBitOptSet, classify_zero_bit_opt, uper_bit_width,
};
use crate::codegen::decide::{SeqOfDecision, SeqRootSegment};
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
    /// Number of leading `SeqRootSegment`s consumed by this window.
    pub consumed_segs: usize,
    /// When all root fields are optional (`2B + 2E`), bitmask of optional payload fields inside
    /// `items` (`>= 2` bits enables a single `(preamble & mask) == 0` fast-skip guard).
    pub prefix_payload_mask: u64,
}

/// Configuration controlling which field shapes [`classify_reg_window_field`] accepts so **2C**
/// encode packing, **2D** prefix decode, **2E** decode windows, and nested-leaf analysis share
/// one canonical bit-width classifier without altering per-pass eligibility rules.
#[derive(Copy, Clone, Debug)]
pub(super) struct RegWindowFieldCfg {
    /// Reject `IntScalar::U64 | IntScalar::I128` (required for `i64`/`u64` offset encode packing).
    pub reject_wide_int: bool,
    /// Allow optional/default fields (`f.has_preamble_bit == true`).
    pub allow_opt: bool,
    /// Allow `ENUMERATED` with `root_count > 32` (**2C** encode allows any `root_count >= 2`).
    pub allow_wide_enum: bool,
    /// Allow extensible `ENUMERATED` with `root_count == 1` (`total_bits = 1`, **2C** encode).
    pub allow_ext_unit_enum: bool,
    /// Starting nesting depth for `analyze_nested_leaf_inner` when classifying a child
    /// `SEQUENCE`/`SET` (`None` disables nested-leaf absorption).
    pub nested_leaf_start_depth: Option<usize>,
}

impl RegWindowFieldCfg {
    /// **2C** UPER encode bit-packing classifier configuration.
    pub const ENCODE_PACK_2C: Self = Self {
        reject_wide_int: true,
        allow_opt: true,
        allow_wide_enum: true,
        allow_ext_unit_enum: true,
        nested_leaf_start_depth: Some(0),
    };

    /// **2D** UPER mandatory prefix decode classifier configuration.
    pub const DECODE_PREFIX_2D: Self = Self {
        reject_wide_int: false,
        allow_opt: false,
        allow_wide_enum: false,
        allow_ext_unit_enum: false,
        nested_leaf_start_depth: None,
    };

    /// **2E** UPER single-refill decode window classifier configuration.
    pub const DECODE_WINDOW_2E: Self = Self {
        reject_wide_int: false,
        allow_opt: true,
        allow_wide_enum: false,
        allow_ext_unit_enum: false,
        nested_leaf_start_depth: Some(1),
    };

    /// Shared decode+encode-compatible configuration (`ColdOptOutline`, `RegWindowContainer`).
    pub const ENCODE_COMPAT_WINDOW: Self = Self {
        reject_wide_int: true,
        allow_opt: true,
        allow_wide_enum: false,
        allow_ext_unit_enum: false,
        nested_leaf_start_depth: Some(1),
    };

    /// Nested-leaf classifier configuration at `depth`.
    #[inline]
    pub const fn for_nested_leaf(depth: usize) -> Self {
        Self {
            reject_wide_int: true,
            allow_opt: true,
            allow_wide_enum: false,
            allow_ext_unit_enum: false,
            nested_leaf_start_depth: if depth < MAX_NESTED_LEAF_DEPTH {
                Some(depth + 1)
            } else {
                None
            },
        }
    }
}

/// Classifies one inline root field into a [`RegWindowItem`] if it fits within `budget` bits.
///
/// Returns `(item, max_item_bits, min_item_bits, item_read_ops, is_dynamic, has_ext_enum)`.
#[allow(clippy::type_complexity)]
pub(super) fn classify_reg_window_field(
    model: &DataModel,
    ir: &RuleIrView<'_>,
    f: &FieldModel,
    budget: u32,
    cfg: RegWindowFieldCfg,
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
    if (!cfg.allow_opt && f.has_preamble_bit)
        || f.storage != EdgeStorage::Inline
        || f.keyed_open_type.is_some()
    {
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
            if cfg.reject_wide_int && matches!(scalar, IntScalar::U64 | IntScalar::I128) {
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
                if e.root_count <= 1 {
                    if e.root_count == 1 || cfg.allow_wide_enum {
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
                    return None;
                }
                if !cfg.allow_wide_enum && e.root_count > 32 {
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
                let min_rc = if cfg.allow_ext_unit_enum { 1 } else { 2 };
                if e.root_count < min_rc || (!cfg.allow_wide_enum && e.root_count > 32) {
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
        LogicalType::Struct(_) => {
            let start_depth = cfg.nested_leaf_start_depth?;
            let child_budget = budget.min(MAX_NESTED_LEAF_BITS);
            let leaf = analyze_nested_leaf_inner(model, ir, f.concrete_tid, start_depth)?;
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
        let (item, item_max, item_min, _reads, item_dyn, item_ext) = classify_reg_window_field(
            model,
            ir,
            f,
            budget,
            RegWindowFieldCfg::for_nested_leaf(depth),
        )?;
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
        let (_item, item_max, _min, _reads, _dyn, _ext) = classify_reg_window_field(
            model,
            ir,
            f,
            budget,
            RegWindowFieldCfg::ENCODE_COMPAT_WINDOW,
        )?;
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
                let Some((item, item_max, item_min, item_reads, _item_dyn, _item_ext)) =
                    classify_reg_window_field(
                        model,
                        ir,
                        f,
                        budget,
                        RegWindowFieldCfg::DECODE_WINDOW_2E,
                    )
                else {
                    break;
                };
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
        consumed_segs,
        prefix_payload_mask,
    })
}

/// Maximum worst-case bit width for header + leading prefix fields before the first hot list in a
/// [`RegWindowContainerPlan`]. Combined with `first_len_bits <= 16`, this guarantees
/// `initial_refill_bits <= 28 + 16 = 44 <= 56` (decode) and `<= 44 <= 63` (encode).
pub const MAX_REG_WINDOW_CONTAINER_PREFIX_BITS: u32 = MAX_REG_WINDOW_ELEM_BITS;

/// Maximum total worst-case wire bits for light fields between or after hot lists in a
/// [`RegWindowContainerPlan`].
pub const MAX_REG_WINDOW_CONTAINER_LIGHT_BITS: u32 = 16;

/// Maximum number of hot `SEQUENCE OF <RegWindowStruct>` fields inside a [`RegWindowContainerPlan`].
pub const MAX_REG_WINDOW_CONTAINER_HOT_LISTS: usize = 2;

/// One hot inline `Pool` `SEQUENCE OF <RegWindowStruct>` field inside a [`RegWindowContainerPlan`].
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct ContainerHotList {
    /// Root member offset of the `SEQUENCE OF` field.
    pub m_idx: usize,
    /// `true` if optional/default (`OptSlice<'a, Elem>` / `AsnOpt`).
    pub is_opt: bool,
    /// Concrete `TypeId` of the `SEQUENCE OF` type.
    pub seq_of_tid: TypeId,
    /// Concrete `TypeId` of the `RegWindowStruct` element type.
    pub elem_concrete: TypeId,
    /// Inclusive lower bound (`lb < ub`).
    pub lb: u32,
    /// Inclusive upper bound (`ub < 65536`).
    pub ub: u32,
    /// Length value count `ub - lb + 1`.
    pub len_range: u64,
    /// Exact UPER constrained length bit width (`1..=16`).
    pub len_bits: u32,
    /// Element register-window capability (`max_bits <= 28, min_bits >= 1`).
    pub elem_info: RegWindowElemInfo,
}

/// One ordered execution step at or after the first hot list in a [`RegWindowContainerPlan`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ContainerStep {
    /// Hot inline `Pool` `SEQUENCE OF <RegWindowStruct>` executed via `*_in_window`.
    HotList(ContainerHotList),
    /// Contiguous group of light scalar/enum/zero-bit/nested-leaf items between or after hot lists
    /// (`max_bits <= 16`).
    LightGroup {
        /// Ordered light items (reusing [`RegWindowItem`] for both decode and encode).
        items: Vec<RegWindowItem>,
        /// Worst-case wire bits for this light group (`0..=16`).
        max_bits: u32,
        /// Guaranteed minimum wire bits for this light group (`0..=max_bits`).
        min_bits: u32,
    },
}

/// Verified Phase 2 plan for a UPER `RegWindowContainer` `SEQUENCE`/`SET` containing 1–2 inline
/// `Pool` `SEQUENCE OF <RegWindowStruct>` fields (mandatory or optional), optional compact prefix/
/// interleaved/trailing light fields, and optional trailing outlined heavy optional fields.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RegWindowContainerPlan {
    /// Root optional preamble bit count (`0..=8`).
    pub opt_count: u32,
    /// Ordered prefix items before the first [`ContainerStep::HotList`].
    pub prefix_items: Vec<RegWindowItem>,
    /// Worst-case wire bits for `opt_count + prefix_items` (`0..=28`).
    pub prefix_max_bits: u32,
    /// Guaranteed minimum wire bits for `opt_count + prefix_items` (`0..=prefix_max_bits`).
    pub prefix_min_bits: u32,
    /// Initial decode refill / encode pre-flush budget covering `prefix_max_bits + first_len_bits`
    /// (`1..=44 <= 56`).
    pub initial_refill_bits: u32,
    /// Ordered hot-list and light-group steps starting with the first [`ContainerStep::HotList`].
    pub steps: Vec<ContainerStep>,
    /// Zero-bit optional fields appearing after `cold_opt.first_cold_member` (0 wire bits; written
    /// unconditionally from `preamble` before the cold-opt guard).
    pub post_cold_zero_bit_opts: Vec<(usize, ZeroBitOptKind)>,
    /// Optional trailing outlined heavy optional fields strictly after the last hot list and any
    /// non-2A light fields.
    pub cold_opt: Option<ColdOptOutlinePlan>,
    /// Guaranteed minimum wire bits per valid container element (`>= 1`), used by
    /// `decode_reg_window_container_slice` to pre-validate `count * min_bits <= reader.remaining_bits()`.
    pub min_bits: usize,
    /// Non-zero bitmask when every root field is optional (`>= 2` non-2A payload fields) enabling
    /// a single `(preamble & all_opt_payload_mask) == 0` fast-skip path.
    pub all_opt_payload_mask: u64,
}

fn classify_container_hot_list(
    model: &DataModel,
    f: &FieldModel,
    seq_of_decision_fn: impl Fn(TypeId) -> bool,
    reg_window_elems: &BTreeMap<TypeId, RegWindowElemInfo>,
) -> Option<ContainerHotList> {
    if f.storage != EdgeStorage::Inline || f.keyed_open_type.is_some() {
        return None;
    }
    let LogicalType::SeqOf(so) = model.logical_type(f.concrete_tid)? else {
        return None;
    };
    if so.static_cap != 0
        || so.elem_storage != EdgeStorage::Inline
        || so.size_extensible
        || !seq_of_decision_fn(f.concrete_tid)
    {
        return None;
    }
    let ub = so.size_ub?;
    if so.size_lb >= ub || ub >= 65536 {
        return None;
    }
    let elem_info = reg_window_elems.get(&so.elem_concrete).copied()?;
    if elem_info.max_bits == 0
        || elem_info.max_bits > MAX_REG_WINDOW_ELEM_BITS
        || elem_info.min_bits == 0
    {
        return None;
    }
    let len_range = u64::from(ub - so.size_lb) + 1;
    let len_bits = uper_bit_width(len_range);
    if !(1..=16).contains(&len_bits) {
        return None;
    }
    Some(ContainerHotList {
        m_idx: f.member_offset,
        is_opt: f.has_preamble_bit,
        seq_of_tid: f.concrete_tid,
        elem_concrete: so.elem_concrete,
        lb: so.size_lb,
        ub,
        len_range,
        len_bits,
        elem_info,
    })
}

/// Plans [`RegWindowContainerPlan`] for an unrolled non-extensible UPER `SEQUENCE`/`SET`
/// (`1..=8` root fields, non-recursive, no `SparsePreamble`) containing 1–2 inline `Pool`
/// `SEQUENCE OF <RegWindowStruct>` fields plus optional compact prefix/light fields and optional
/// trailing outlined heavy optional fields.
#[allow(clippy::too_many_arguments)]
pub(crate) fn plan_reg_window_container(
    model: &DataModel,
    ir: &RuleIrView<'_>,
    tid: TypeId,
    s: &StructModel,
    segments: &[SeqRootSegment],
    zero_bit_opts: &ZeroBitOptSet,
    seq_of_decisions: &BTreeMap<TypeId, &SeqOfDecision>,
    reg_window_elems: &BTreeMap<TypeId, RegWindowElemInfo>,
) -> Option<RegWindowContainerPlan> {
    if ir.rule() != CodegenRule::Uper
        || model.is_recursive(tid)
        || s.extensible
        || !s.ext_items.is_empty()
        || s.root_fields.is_empty()
        || s.root_fields.len() > 8
    {
        return None;
    }
    if segments
        .iter()
        .any(|seg| matches!(seg, SeqRootSegment::SparsePreamble(_)))
    {
        return None;
    }

    let opt_count = s.opt_root_count as u32;
    let mut opt_pos_map = BTreeMap::new();
    let mut opt_pos = 0usize;
    for f in &s.root_fields {
        if f.has_preamble_bit {
            opt_pos_map.insert(f.member_offset, opt_pos);
            opt_pos += 1;
        }
    }

    let is_standard_seq_of = |so_tid: TypeId| {
        seq_of_decisions
            .get(&so_tid)
            .is_none_or(|d| matches!(d, SeqOfDecision::Standard))
    };

    let mut seen_hot_lists = 0usize;
    let mut in_cold_tail = false;
    let mut prefix_items: Vec<RegWindowItem> = Vec::new();
    let mut prefix_max_bits: u32 = opt_count;
    let mut prefix_min_bits: u32 = opt_count;
    let mut steps: Vec<ContainerStep> = Vec::new();
    let mut cur_light_items: Vec<RegWindowItem> = Vec::new();
    let mut cur_light_max: u32 = 0;
    let mut cur_light_min: u32 = 0;
    let mut total_light_bits: u32 = 0;
    let mut cold_members: Vec<usize> = Vec::new();
    let mut cold_opt_mask: u64 = 0;
    let mut post_cold_zero_bit_opts: Vec<(usize, ZeroBitOptKind)> = Vec::new();
    let mut total_min_bits: usize = opt_count as usize;

    let flush_light_group = |steps: &mut Vec<ContainerStep>,
                             items: &mut Vec<RegWindowItem>,
                             max_b: &mut u32,
                             min_b: &mut u32| {
        if !items.is_empty() {
            steps.push(ContainerStep::LightGroup {
                items: core::mem::take(items),
                max_bits: *max_b,
                min_bits: *min_b,
            });
            *max_b = 0;
            *min_b = 0;
        }
    };

    for (seg_idx, seg) in segments.iter().enumerate() {
        match seg {
            SeqRootSegment::SparsePreamble(_) => return None,
            SeqRootSegment::FusedBitWindow(run) => {
                if in_cold_tail {
                    return None;
                }
                if seen_hot_lists == 0 {
                    if prefix_max_bits + run.total_bits > MAX_REG_WINDOW_CONTAINER_PREFIX_BITS {
                        return None;
                    }
                    prefix_items.push(RegWindowItem::FusedWindow {
                        seg_idx,
                        width: run.total_bits,
                    });
                    prefix_max_bits += run.total_bits;
                    prefix_min_bits += run.total_bits;
                    total_min_bits += run.total_bits as usize;
                } else {
                    if total_light_bits + run.total_bits > MAX_REG_WINDOW_CONTAINER_LIGHT_BITS {
                        return None;
                    }
                    cur_light_items.push(RegWindowItem::FusedWindow {
                        seg_idx,
                        width: run.total_bits,
                    });
                    cur_light_max += run.total_bits;
                    cur_light_min += run.total_bits;
                    total_light_bits += run.total_bits;
                    total_min_bits += run.total_bits as usize;
                }
            }
            SeqRootSegment::SingleMember(m_idx) => {
                let m_idx = *m_idx;
                let f = &s.root_fields[m_idx];
                if let Some(kind) = zero_bit_opts.get(m_idx) {
                    if in_cold_tail {
                        post_cold_zero_bit_opts.push((m_idx, kind));
                    } else if seen_hot_lists == 0 {
                        prefix_items.push(RegWindowItem::ZeroBitOpt { m_idx, kind });
                    } else {
                        cur_light_items.push(RegWindowItem::ZeroBitOpt { m_idx, kind });
                    }
                    continue;
                }

                if !in_cold_tail
                    && seen_hot_lists < MAX_REG_WINDOW_CONTAINER_HOT_LISTS
                    && let Some(hot_list) =
                        classify_container_hot_list(model, f, is_standard_seq_of, reg_window_elems)
                {
                    flush_light_group(
                        &mut steps,
                        &mut cur_light_items,
                        &mut cur_light_max,
                        &mut cur_light_min,
                    );
                    if !hot_list.is_opt {
                        total_min_bits += (hot_list.len_bits as usize)
                            + (hot_list.lb as usize) * hot_list.elem_info.min_bits;
                    }
                    steps.push(ContainerStep::HotList(hot_list));
                    seen_hot_lists += 1;
                    continue;
                }

                if !in_cold_tail {
                    if seen_hot_lists == 0 {
                        let budget =
                            MAX_REG_WINDOW_CONTAINER_PREFIX_BITS.checked_sub(prefix_max_bits)?;
                        let (item, item_max, item_min, _reads, _dyn, _ext) =
                            classify_reg_window_field(
                                model,
                                ir,
                                f,
                                budget,
                                RegWindowFieldCfg::ENCODE_COMPAT_WINDOW,
                            )?;
                        prefix_items.push(item);
                        prefix_max_bits += item_max;
                        prefix_min_bits += item_min;
                        total_min_bits += item_min as usize;
                        continue;
                    }
                    if let Some(budget) =
                        MAX_REG_WINDOW_CONTAINER_LIGHT_BITS.checked_sub(total_light_bits)
                        && let Some((item, item_max, item_min, _reads, _dyn, _ext)) =
                            classify_reg_window_field(
                                model,
                                ir,
                                f,
                                budget,
                                RegWindowFieldCfg::ENCODE_COMPAT_WINDOW,
                            )
                    {
                        cur_light_items.push(item);
                        cur_light_max += item_max;
                        cur_light_min += item_min;
                        total_light_bits += item_max;
                        total_min_bits += item_min as usize;
                        continue;
                    }
                }

                // Trailing optional heavy (or overflow) field strictly after the first hot list.
                if seen_hot_lists >= 1 && f.has_preamble_bit {
                    in_cold_tail = true;
                    cold_members.push(m_idx);
                    let opt_pos = opt_pos_map[&m_idx];
                    cold_opt_mask |= 1u64 << (s.opt_root_count - 1 - opt_pos);
                    continue;
                }
                return None;
            }
        }
    }

    flush_light_group(
        &mut steps,
        &mut cur_light_items,
        &mut cur_light_max,
        &mut cur_light_min,
    );

    if seen_hot_lists == 0 || seen_hot_lists > MAX_REG_WINDOW_CONTAINER_HOT_LISTS {
        return None;
    }
    if total_min_bits == 0 {
        return None;
    }

    let Some(ContainerStep::HotList(first_hl)) = steps.first() else {
        return None;
    };
    let initial_refill_bits = prefix_max_bits + first_hl.len_bits;
    if initial_refill_bits == 0 || initial_refill_bits > 56 {
        return None;
    }

    let cold_opt = if cold_members.is_empty() {
        None
    } else {
        Some(ColdOptOutlinePlan {
            cold_opt_mask,
            first_cold_member: cold_members[0],
            cold_members,
        })
    };

    let all_opt_payload_mask = if s.opt_root_count == s.root_fields.len()
        && (2..=8).contains(&s.opt_root_count)
    {
        let mut mask = 0u64;
        for f in &s.root_fields {
            if !zero_bit_opts.contains(f.member_offset) {
                let opt_pos = opt_pos_map[&f.member_offset];
                mask |= 1u64 << (s.opt_root_count - 1 - opt_pos);
            }
        }
        if mask.count_ones() >= 2 { mask } else { 0 }
    } else {
        0
    };

    Some(RegWindowContainerPlan {
        opt_count,
        prefix_items,
        prefix_max_bits,
        prefix_min_bits,
        initial_refill_bits,
        steps,
        post_cold_zero_bit_opts,
        cold_opt,
        min_bits: total_min_bits,
        all_opt_payload_mask,
    })
}
