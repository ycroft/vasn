//! Phase 2 structural optimization planning (`2A / 2B / 2C / 2D`) for codegen `SEQUENCE` / `SET`
//! codecs (`decide/seq_opt.rs`).
//!
//! Computes pure, IR-driven, target-language-free optimization plans attached to
//! [`crate::codegen::decide::StructBodyPlan::Codegen`] and mechanically verified by
//! [`crate::codegen::decide::verify_decisions`]:
//! - **2A (APER + UPER)**: Zero-wire-bit optional `NULL` and single-variant non-extensible
//!   `ENUMERATED` (`{ supported }`) -> [`ZeroBitOptSet`].
//! - **2B (APER + UPER)**: All-optional `SEQUENCE`/`SET` (`2..=64` root fields, non-sparse,
//!   `>= 2` non-2A payload fields) -> [`AllOptFastSkipPlan`] (reserving `outline_nonempty_body`
//!   for future P1-1 cold-body outlining).
//! - **2C (UPER only)**: Local register bit-accumulator (`(__w: u64, __n: u32)`) fusing header +
//!   consecutive leading small-bit fields (plus optional trailing mandatory `SEQUENCE OF` length
//!   determinant) into ONE `BitWriter::write_bits` flush -> [`UperEncodePackPlan`].
//! - **2D (UPER only)**: Header + mandatory fixed-width prefix bit-fusion into ONE
//!   `BitReader::read_bits` (or `read_prefix_and_ext_zero_bits` for extensible `ENUMERATED` tail),
//!   skipping interleaved 2A fields -> [`UperDecodePrefixPlan`].

use std::collections::BTreeMap;

use vasn_ir::{NO_PAYLOAD, TypeId, TypeKind, UperRegime};

use crate::codegen::decide::SeqRootSegment;
use crate::codegen::decide::seq_window::{
    ColdOptOutlinePlan, MAX_REG_WINDOW_ELEM_BITS, NestedLeafPlan, UperDecodeWindowPlan,
    analyze_nested_leaf, plan_cold_opt_outline, plan_uper_decode_window,
};
use crate::codegen::ir_view::{IntScalar, RuleIrView};
use crate::codegen::model::{DataModel, EdgeStorage, FieldModel, LogicalType, StructModel};
use crate::codegen::profile::CodegenRule;

/// Exact UPER constrained bit-width `ceil(log2(range))` per ITU-T X.691 §11.5.6.
#[inline]
pub(super) const fn uper_bit_width(range: u64) -> u32 {
    if range <= 1 {
        0
    } else {
        64 - (range - 1).leading_zeros()
    }
}

/// Zero-wire-bit constant value kind (`NULL` or single-variant non-extensible `ENUMERATED`).
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum ZeroBitOptKind {
    /// ASN.1 `NULL` (renders `()`).
    Null,
    /// Non-extensible single-variant `ENUMERATED` identified by concrete [`TypeId`].
    UnitEnum(TypeId),
}

/// **2A**: Root optional/default fields with zero wire payload bits, keyed by root `member_offset`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ZeroBitOptSet {
    /// Map from root `member_offset` (`0..root_fields.len()`) to its zero-bit constant value kind.
    pub fields: BTreeMap<usize, ZeroBitOptKind>,
}

impl ZeroBitOptSet {
    /// Returns the zero-bit constant value kind if root member `member_offset` is a 2A field.
    #[inline]
    pub fn get(&self, member_offset: usize) -> Option<ZeroBitOptKind> {
        self.fields.get(&member_offset).copied()
    }

    /// Returns `true` if root member `member_offset` is a 2A zero-bit optional field.
    #[inline]
    pub fn contains(&self, member_offset: usize) -> bool {
        self.fields.contains_key(&member_offset)
    }
}

/// **2B**: All-optional `SEQUENCE`/`SET` fast-skip plan guarded by `(preamble & payload_mask) == 0`.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct AllOptFastSkipPlan {
    /// MSB-first `u64` preamble bitmask covering bits `0..opt_root_count` of non-2A payload fields.
    pub payload_mask: u64,
    /// Reserved Phase 2 knob for P1-1: outline non-empty payload handling into `#[inline(never)]`.
    pub outline_nonempty_body: bool,
}

/// Leading header shape eligible for UPER `2C` encode packing / `2D` decode prefix fusion.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum UperSeqHdrKind {
    /// No extension bit and no root optional preamble.
    None,
    /// Single extension bit (`extensible && opt_count == 0`).
    ExtOnly,
    /// Unfused root optional preamble (`!extensible && 1 <= opt_count <= max`).
    PreambleOnly(u32),
    /// Fused `ext_bit (1) + preamble (opt_count)` (`header_fusion_bits == Some(total)`).
    Fused(u32),
}

impl UperSeqHdrKind {
    pub(super) fn from_struct(
        s: &StructModel,
        header_fusion_bits: Option<u32>,
        max_hdr_bits: u32,
    ) -> Option<Self> {
        let opt_count = s.opt_root_count;
        if let Some(total) = header_fusion_bits {
            if total <= max_hdr_bits {
                Some(Self::Fused(total))
            } else {
                None
            }
        } else if s.extensible {
            if opt_count == 0 && 1 <= max_hdr_bits {
                Some(Self::ExtOnly)
            } else {
                None
            }
        } else if opt_count == 0 {
            Some(Self::None)
        } else if (opt_count as u32) <= max_hdr_bits {
            Some(Self::PreambleOnly(opt_count as u32))
        } else {
            None
        }
    }

    /// Returns the number of header bits contributed by this header kind.
    #[inline]
    pub const fn bits(self) -> u32 {
        match self {
            Self::None => 0,
            Self::ExtOnly => 1,
            Self::PreambleOnly(b) | Self::Fused(b) => b,
        }
    }
}

/// One packed leading field inside a **2C** [`UperEncodePackPlan`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EncodePackItem {
    /// Absorbed `SeqRootSegment::FusedBitWindow` at `seg_idx`.
    FusedWindow {
        /// Index of the absorbed `FusedBitWindow` segment in `segments`.
        seg_idx: usize,
        /// Total bit width of the fused window (`2..=56`).
        width: u32,
    },
    /// Mandatory or optional `BOOLEAN`.
    Bool {
        /// Root member offset inside the enclosing struct.
        m_idx: usize,
        /// `true` if the field is optional/default (contributes bits only when `Some`).
        is_opt: bool,
    },
    /// Mandatory or optional non-extensible `ENUMERATED` (`root_count >= 2`).
    NonExtEnum {
        /// Root member offset inside the enclosing struct.
        m_idx: usize,
        /// `true` if the field is optional/default.
        is_opt: bool,
        /// Exact UPER bit width `ceil(log2(root_count))`.
        bits: u32,
    },
    /// Mandatory or optional extensible `ENUMERATED` (fast root path packs `0 || root_idx`).
    ExtEnum {
        /// Root member offset inside the enclosing struct.
        m_idx: usize,
        /// `true` if the field is optional/default.
        is_opt: bool,
        /// Total root-path bit width (`1 + ceil(log2(root_count))`).
        total_bits: u32,
    },
    /// Mandatory or optional UPER `ConstrainedBitField` integer (`bits <= 56`).
    ConstrainedInt {
        /// Root member offset inside the enclosing struct.
        m_idx: usize,
        /// `true` if the field is optional/default.
        is_opt: bool,
        /// Inclusive lower bound.
        lb: i64,
        /// Value count `ub - lb + 1`.
        range: u64,
        /// Exact UPER bit width `ceil(log2(range))`.
        bits: u32,
    },
    /// Mandatory or optional inline fixed-size `BIT STRING` (`1..=56` bits).
    FixedBitString {
        /// Root member offset inside the enclosing struct.
        m_idx: usize,
        /// `true` if the field is optional/default.
        is_opt: bool,
        /// Fixed bit length (`1..=56`).
        bits: u32,
    },
    /// Mandatory or optional inline non-extensible small leaf `SEQUENCE`/`SET` (`depth <= 2`).
    NestedLeaf {
        /// Root member offset inside the enclosing struct.
        m_idx: usize,
        /// `true` if the field is optional/default.
        is_opt: bool,
        /// Self-contained leaf encode plan (`1..=32` bits).
        leaf: Box<NestedLeafPlan>,
    },
}

impl EncodePackItem {
    /// Returns the root `member_offset` for single-member items (`None` for `FusedWindow`).
    #[inline]
    pub const fn member_offset(&self) -> Option<usize> {
        match self {
            Self::FusedWindow { .. } => None,
            Self::Bool { m_idx, .. }
            | Self::NonExtEnum { m_idx, .. }
            | Self::ExtEnum { m_idx, .. }
            | Self::ConstrainedInt { m_idx, .. }
            | Self::FixedBitString { m_idx, .. }
            | Self::NestedLeaf { m_idx, .. } => Some(*m_idx),
        }
    }
}

/// Trailing mandatory `SEQUENCE OF` constrained length determinant absorbed into **2C**.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct EncodePackSeqOfTail {
    /// Root member offset of the `SEQUENCE OF` field.
    pub m_idx: usize,
    /// Concrete `TypeId` of the `SEQUENCE OF` type.
    pub concrete_tid: TypeId,
    /// Inclusive lower bound (`lb < ub`).
    pub lb: u32,
    /// Inclusive upper bound (`ub < 65536`).
    pub ub: u32,
    /// Bit width of `(ub - lb + 1)`.
    pub len_bits: u32,
    /// `true` if stored inline as `FixedVec<T, CAP>` (`static_cap > 0`).
    pub is_static_cap: bool,
}

/// Verified Phase 2 plan for **2C** UPER local-register encode bit packing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UperEncodePackPlan {
    /// Leading header kind encoded into `__w`.
    pub hdr: UperSeqHdrKind,
    /// Ordered prefix items packed into `(__w, __n)`.
    pub items: Vec<EncodePackItem>,
    /// Optional trailing mandatory `SEQUENCE OF` constrained length absorbed before flushing.
    pub tail_seq_of: Option<EncodePackSeqOfTail>,
    /// Exact bit count when `dynamic_n == false`; upper bound (`<= 63`) when `dynamic_n == true`.
    pub max_total_bits: u32,
    /// `true` when optional fields or extensible enums make the flushed bit count runtime-variable.
    pub dynamic_n: bool,
    /// Number of leading `SeqRootSegment`s consumed by this packed prefix.
    pub consumed_segs: usize,
    /// For all-optional structs (`2B + 2C`), bitmask of packed prefix optional payload fields.
    pub prefix_payload_mask: u64,
    /// For all-optional structs (`2B + 2C`), bitmask of remaining un-packed optional payload fields.
    pub rest_payload_mask: u64,
}

/// One extracted leading field inside a **2D** [`UperDecodePrefixPlan`].
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum DecodePrefixItem {
    /// Interleaved 2A zero-bit optional field initialized branchlessly via `AsnOpt::write_flag_at`.
    ZeroBitOpt {
        /// Root member offset inside the enclosing struct.
        m_idx: usize,
        /// Zero-wire-bit constant value kind (`Null` or `UnitEnum`).
        kind: ZeroBitOptKind,
    },
    /// Mandatory zero-bit constant value (`NULL` or 1-variant non-extensible `ENUMERATED`).
    UnitVal {
        /// Root member offset inside the enclosing struct.
        m_idx: usize,
        /// Constant value kind (`Null` or `UnitEnum`).
        kind: ZeroBitOptKind,
    },
    /// Absorbed `SeqRootSegment::FusedBitWindow` at `seg_idx` starting at `bit_off` in `__pf`.
    FusedWindow {
        /// Index of the absorbed `FusedBitWindow` segment in `segments`.
        seg_idx: usize,
        /// MSB-first starting bit offset inside `__pf`.
        bit_off: u32,
    },
    /// Mandatory `BOOLEAN` at `bit_off` in `__pf`.
    Bool {
        /// Root member offset inside the enclosing struct.
        m_idx: usize,
        /// MSB-first bit offset inside `__pf`.
        bit_off: u32,
    },
    /// Mandatory inline fixed-size `BIT STRING` (`1..=56` bits) at `bit_off` in `__pf`.
    FixedBitString {
        /// Root member offset inside the enclosing struct.
        m_idx: usize,
        /// MSB-first starting bit offset inside `__pf`.
        bit_off: u32,
        /// Fixed bit length (`1..=56`).
        bits: u32,
    },
    /// Mandatory UPER `ConstrainedBitField` integer at `bit_off` in `__pf`.
    ConstrainedInt {
        /// Root member offset inside the enclosing struct.
        m_idx: usize,
        /// MSB-first starting bit offset inside `__pf`.
        bit_off: u32,
        /// Inclusive lower bound.
        lb: i64,
        /// Value count `ub - lb + 1`.
        range: u64,
        /// Exact UPER bit width `ceil(log2(range))`.
        bits: u32,
        /// Target Rust integer scalar representation.
        scalar: IntScalar,
    },
    /// Mandatory non-extensible `ENUMERATED` (`2..=32` variants) at `bit_off` in `__pf`.
    NonExtEnum {
        /// Root member offset inside the enclosing struct.
        m_idx: usize,
        /// Concrete `TypeId` of the `ENUMERATED` type.
        concrete_tid: TypeId,
        /// MSB-first starting bit offset inside `__pf`.
        bit_off: u32,
        /// Exact UPER bit width `ceil(log2(root_count))`.
        bits: u32,
        /// Number of root enumeration items (`2..=32`).
        root_count: usize,
    },
}

/// Terminating fused tail inside a **2D** [`UperDecodePrefixPlan`].
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum DecodePrefixTail {
    /// Mandatory extensible `ENUMERATED` fused via `BitReader::read_prefix_and_ext_zero_bits`.
    ExtEnum {
        /// Root member offset inside the enclosing struct.
        m_idx: usize,
        /// Concrete `TypeId` of the extensible `ENUMERATED` type.
        concrete_tid: TypeId,
        /// Bit width of root enumeration indices (`ceil(log2(root_count))`).
        root_bits: u32,
        /// Number of root enumeration items (`2..=32`).
        root_count: usize,
        /// `true` if represented as `#[repr(C, u16)]` fast extensible enum.
        fast_ext_enum: bool,
    },
    /// Mandatory `SEQUENCE OF` constrained length determinant absorbed into `__pf`.
    SeqOfLen {
        /// Root member offset inside the enclosing struct.
        m_idx: usize,
        /// Concrete `TypeId` of the `SEQUENCE OF` type.
        concrete_tid: TypeId,
        /// MSB-first starting bit offset inside `__pf`.
        bit_off: u32,
        /// Inclusive lower bound (`lb < ub`).
        lb: u32,
        /// Length value count `ub - lb + 1`.
        len_range: u64,
        /// Exact UPER bit width `ceil(log2(len_range))`.
        len_bits: u32,
    },
}

/// Verified Phase 2 plan for **2D** UPER header + mandatory fixed-width prefix decode fusion.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UperDecodePrefixPlan {
    /// Leading header kind extracted from top bits of `__pf`.
    pub hdr: UperSeqHdrKind,
    /// Total bit width read into `__pf` (`1..=56`).
    pub prefix_bits: u32,
    /// Ordered prefix items extracted directly from `__pf` (plus interleaved 2A zero-bit fields).
    pub items: Vec<DecodePrefixItem>,
    /// Optional terminating `ExtEnum` or `SeqOfLen` tail fused into the same read.
    pub tail: Option<DecodePrefixTail>,
    /// Number of leading `SeqRootSegment`s consumed by this fused prefix.
    pub consumed_segs: usize,
}

/// Aggregate Phase 2 structural optimization plan (`2A / 2B / 2C / 2D / 2E / ColdOptOutline`)
/// attached to [`crate::codegen::decide::StructBodyPlan::Codegen`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SeqCodegenOptPlan {
    /// **2A**: Root optional/default zero-wire-bit fields (`NULL` / 1-variant `ENUMERATED`).
    pub zero_bit_opts: ZeroBitOptSet,
    /// **2B**: All-optional `(preamble & payload_mask) == 0` fast-skip plan, when eligible.
    pub all_opt_fast_skip: Option<AllOptFastSkipPlan>,
    /// **#2B**: Outlined trailing heavy optional fields on compact all-optional UPER structs.
    pub cold_opt_outline: Option<ColdOptOutlinePlan>,
    /// **2C**: UPER local-register encode bit-packing plan (`<= 63` bits, incl. nested leaf structs).
    pub uper_encode_pack: Option<UperEncodePackPlan>,
    /// **2D**: UPER single-read header + mandatory prefix decode fusion plan (`<= 56` bits).
    pub uper_decode_prefix: Option<UperDecodePrefixPlan>,
    /// **2E**: UPER single-refill register-window decode plan (`<= 56` max bits, supports
    /// optional fields, extensible enums, and nested leaf structs; mutually exclusive with 2D).
    pub uper_decode_window: Option<UperDecodeWindowPlan>,
}

/// Computes the complete Phase 2 `2A / 2B / 2C / 2D / 2E / ColdOptOutline` structural
/// optimization plan for a codegen `SEQUENCE`/`SET` struct.
pub(crate) fn plan_seq_codegen_opts(
    model: &DataModel,
    ir: &RuleIrView<'_>,
    s: &StructModel,
    segments: &[SeqRootSegment],
    header_fusion_bits: Option<u32>,
    prefer_reg_window: bool,
) -> SeqCodegenOptPlan {
    let mut opt_pos_map = BTreeMap::new();
    let mut opt_pos = 0usize;
    for f in &s.root_fields {
        if f.has_preamble_bit {
            opt_pos_map.insert(f.member_offset, opt_pos);
            opt_pos += 1;
        }
    }

    let zero_bit_opts = collect_zero_bit_opts(model, s);
    let all_opt_fast_skip = plan_all_opt_fast_skip(s, segments, &opt_pos_map, &zero_bit_opts);
    let cold_opt_outline =
        plan_cold_opt_outline(model, ir, s, segments, &opt_pos_map, &zero_bit_opts);
    let all_opt_mask = all_opt_fast_skip.map(|p| p.payload_mask);
    let uper_encode_pack = plan_uper_encode_pack(
        model,
        ir,
        s,
        segments,
        header_fusion_bits,
        &opt_pos_map,
        &zero_bit_opts,
        all_opt_mask,
        cold_opt_outline.as_ref(),
    );
    let mut uper_decode_prefix = plan_uper_decode_prefix(
        model,
        ir,
        s,
        segments,
        header_fusion_bits,
        &zero_bit_opts,
    );
    let win_cand = plan_uper_decode_window(
        model,
        ir,
        s,
        segments,
        header_fusion_bits,
        &opt_pos_map,
        &zero_bit_opts,
        all_opt_mask,
        cold_opt_outline.as_ref(),
    );

    let pref_read_ops = uper_decode_prefix.as_ref().map_or(0, |p| {
        usize::from(p.hdr.bits() > 0)
            + p.items
                .iter()
                .filter(|it| {
                    !matches!(
                        it,
                        DecodePrefixItem::ZeroBitOpt { .. } | DecodePrefixItem::UnitVal { .. }
                    )
                })
                .count()
            + usize::from(p.tail.is_some())
    });

    let uper_decode_window = match win_cand {
        Some(win)
            if cold_opt_outline.is_some()
                || uper_decode_prefix.is_none()
                || win.read_ops > pref_read_ops
                || (prefer_reg_window
                    && win.consumed_segs == segments.len()
                    && win.tail_seq_of.is_none()
                    && win.min_bits >= 1
                    && win.max_bits <= MAX_REG_WINDOW_ELEM_BITS) =>
        {
            uper_decode_prefix = None;
            Some(win)
        }
        _ => None,
    };

    SeqCodegenOptPlan {
        zero_bit_opts,
        all_opt_fast_skip,
        cold_opt_outline,
        uper_encode_pack,
        uper_decode_prefix,
        uper_decode_window,
    }
}

/// **2A**: Classifies whether `f` is an inline root optional/default field with zero wire bits.
pub(super) fn classify_zero_bit_opt(model: &DataModel, f: &FieldModel) -> Option<ZeroBitOptKind> {
    if !f.has_preamble_bit || f.storage != EdgeStorage::Inline || f.keyed_open_type.is_some() {
        return None;
    }
    match model.logical_type(f.concrete_tid)? {
        LogicalType::Leaf(TypeKind::Null) => Some(ZeroBitOptKind::Null),
        LogicalType::Enum(e) if !e.extensible && e.root_count == 1 => {
            Some(ZeroBitOptKind::UnitEnum(f.concrete_tid))
        }
        _ => None,
    }
}

fn collect_zero_bit_opts(model: &DataModel, s: &StructModel) -> ZeroBitOptSet {
    let mut fields = BTreeMap::new();
    for f in &s.root_fields {
        if let Some(kind) = classify_zero_bit_opt(model, f) {
            fields.insert(f.member_offset, kind);
        }
    }
    ZeroBitOptSet { fields }
}

/// **2B**: Plans all-optional `(preamble & payload_mask) == 0` fast-skip when every root member
/// is optional (`2..=64` members, no `SparsePreamble`/`FusedBitWindow`) and at least 2 non-2A
/// payload fields remain.
fn plan_all_opt_fast_skip(
    s: &StructModel,
    segments: &[SeqRootSegment],
    opt_pos_map: &BTreeMap<usize, usize>,
    zero_bit_opts: &ZeroBitOptSet,
) -> Option<AllOptFastSkipPlan> {
    let opt_count = s.opt_root_count;
    if opt_count != s.root_fields.len() || !(2..=64).contains(&opt_count) {
        return None;
    }
    if !segments
        .iter()
        .all(|seg| matches!(seg, SeqRootSegment::SingleMember(_)))
    {
        return None;
    }
    let mut mask = 0u64;
    for (i, _f) in s.root_fields.iter().enumerate() {
        if !zero_bit_opts.contains(i) {
            let opt_pos = opt_pos_map[&i];
            let shift = opt_count - 1 - opt_pos;
            mask |= 1u64 << shift;
        }
    }
    if mask.count_ones() >= 2 {
        Some(AllOptFastSkipPlan {
            payload_mask: mask,
            outline_nonempty_body: false,
        })
    } else {
        None
    }
}

/// **2C**: Plans UPER local-register bit packing when at least 2 `BitWriter::write_bits` calls
/// can be collapsed into 1 inline flush (`<= 63` bits total), or when a compact all-optional
/// struct with [`ColdOptOutlinePlan`] fits in `<= 28` bits for loop-level register hoisting.
#[allow(clippy::too_many_arguments)]
fn plan_uper_encode_pack(
    model: &DataModel,
    ir: &RuleIrView<'_>,
    s: &StructModel,
    segments: &[SeqRootSegment],
    header_fusion_bits: Option<u32>,
    opt_pos_map: &BTreeMap<usize, usize>,
    zero_bit_opts: &ZeroBitOptSet,
    all_opt_mask: Option<u64>,
    cold_opt_outline: Option<&ColdOptOutlinePlan>,
) -> Option<UperEncodePackPlan> {
    if ir.rule() != CodegenRule::Uper {
        return None;
    }
    let hdr = UperSeqHdrKind::from_struct(s, header_fusion_bits, 62)?;
    let mut acc_max_bits = hdr.bits();
    let mut merged_writes = usize::from(acc_max_bits > 0);
    let mut dynamic_n = false;
    let mut items = Vec::new();
    let mut tail_seq_of = None;
    let mut consumed_segs = 0usize;

    for (seg_idx, seg) in segments.iter().enumerate() {
        match seg {
            SeqRootSegment::FusedBitWindow(run) => {
                if run.total_bits <= 56 && acc_max_bits + run.total_bits <= 63 {
                    items.push(EncodePackItem::FusedWindow {
                        seg_idx,
                        width: run.total_bits,
                    });
                    acc_max_bits += run.total_bits;
                    merged_writes += 1;
                    consumed_segs += 1;
                } else {
                    break;
                }
            }
            SeqRootSegment::SparsePreamble(_) => break,
            SeqRootSegment::SingleMember(m_idx) => {
                let m_idx = *m_idx;
                let f = &s.root_fields[m_idx];
                if zero_bit_opts.contains(m_idx) {
                    consumed_segs += 1;
                    continue;
                }
                if let Some(cold) = cold_opt_outline
                    && cold.is_cold_member(m_idx)
                {
                    consumed_segs += 1;
                    continue;
                }
                if f.storage != EdgeStorage::Inline || f.keyed_open_type.is_some() {
                    break;
                }
                match model.logical_type(f.concrete_tid) {
                    Some(LogicalType::Leaf(TypeKind::Null)) => {
                        consumed_segs += 1;
                    }
                    Some(LogicalType::Leaf(TypeKind::Boolean)) => {
                        if acc_max_bits < 63 {
                            items.push(EncodePackItem::Bool {
                                m_idx,
                                is_opt: f.has_preamble_bit,
                            });
                            acc_max_bits += 1;
                            merged_writes += 1;
                            dynamic_n |= f.has_preamble_bit;
                            consumed_segs += 1;
                        } else {
                            break;
                        }
                    }
                    Some(LogicalType::Enum(e)) => {
                        if !e.extensible {
                            if e.root_count <= 1 {
                                consumed_segs += 1;
                                continue;
                            }
                            let bits = uper_bit_width(u64::from(e.root_count));
                            if acc_max_bits + bits <= 63 {
                                items.push(EncodePackItem::NonExtEnum {
                                    m_idx,
                                    is_opt: f.has_preamble_bit,
                                    bits,
                                });
                                acc_max_bits += bits;
                                merged_writes += 1;
                                dynamic_n |= f.has_preamble_bit;
                                consumed_segs += 1;
                            } else {
                                break;
                            }
                        } else {
                            let total_bits = if e.root_count <= 1 {
                                1
                            } else {
                                1 + uper_bit_width(u64::from(e.root_count))
                            };
                            if e.root_count >= 1
                                && total_bits <= 16
                                && acc_max_bits + total_bits <= 63
                            {
                                items.push(EncodePackItem::ExtEnum {
                                    m_idx,
                                    is_opt: f.has_preamble_bit,
                                    total_bits,
                                });
                                acc_max_bits += total_bits;
                                merged_writes += 1;
                                dynamic_n = true;
                                consumed_segs += 1;
                            } else {
                                break;
                            }
                        }
                    }
                    Some(LogicalType::Leaf(TypeKind::Integer)) => {
                        let Some(desc) = ir.raw_uper_desc(f.concrete_tid) else {
                            break;
                        };
                        let scalar = ir.int_scalar_for(f.concrete_tid);
                        if desc.is_extensible()
                            || desc.regime() != Some(UperRegime::ConstrainedBitField)
                            || desc.payload_start != NO_PAYLOAD
                            || matches!(scalar, IntScalar::U64 | IntScalar::I128)
                        {
                            break;
                        }
                        let range = u64::from(desc.range_or_ub);
                        if range < 2 {
                            break;
                        }
                        let bits = uper_bit_width(range);
                        if bits <= 56 && acc_max_bits + bits <= 63 {
                            items.push(EncodePackItem::ConstrainedInt {
                                m_idx,
                                is_opt: f.has_preamble_bit,
                                lb: desc.lb_or_aux,
                                range,
                                bits,
                            });
                            acc_max_bits += bits;
                            merged_writes += 1;
                            dynamic_n |= f.has_preamble_bit;
                            consumed_segs += 1;
                        } else {
                            break;
                        }
                    }
                    Some(LogicalType::Leaf(TypeKind::BitString)) => {
                        let Some(bits) = ir.inline_bit_string(f.concrete_tid) else {
                            break;
                        };
                        if (1..=56).contains(&bits) && acc_max_bits + bits <= 63 {
                            items.push(EncodePackItem::FixedBitString {
                                m_idx,
                                is_opt: f.has_preamble_bit,
                                bits,
                            });
                            acc_max_bits += bits;
                            merged_writes += 1;
                            dynamic_n |= f.has_preamble_bit;
                            consumed_segs += 1;
                        } else {
                            break;
                        }
                    }
                    Some(LogicalType::Struct(_)) => {
                        let Some(leaf) = analyze_nested_leaf(model, ir, f.concrete_tid) else {
                            break;
                        };
                        if acc_max_bits + leaf.max_bits <= 63 {
                            acc_max_bits += leaf.max_bits;
                            merged_writes += 1;
                            dynamic_n |= f.has_preamble_bit || leaf.dynamic_bits;
                            items.push(EncodePackItem::NestedLeaf {
                                m_idx,
                                is_opt: f.has_preamble_bit,
                                leaf: Box::new(leaf),
                            });
                            consumed_segs += 1;
                        } else {
                            break;
                        }
                    }
                    Some(LogicalType::SeqOf(so)) if !f.has_preamble_bit => {
                        if !so.size_extensible
                            && let Some(ub) = so.size_ub
                            && so.size_lb < ub
                            && ub < 65536
                        {
                            let len_range = u64::from(ub - so.size_lb) + 1;
                            let len_bits = uper_bit_width(len_range);
                            if acc_max_bits + len_bits <= 63 {
                                tail_seq_of = Some(EncodePackSeqOfTail {
                                    m_idx,
                                    concrete_tid: f.concrete_tid,
                                    lb: so.size_lb,
                                    ub,
                                    len_bits,
                                    is_static_cap: so.static_cap > 0,
                                });
                                acc_max_bits += len_bits;
                                merged_writes += 1;
                                consumed_segs += 1;
                            }
                        }
                        break;
                    }
                    _ => break,
                }
            }
        }
    }

    let allow_single_write = cold_opt_outline.is_some()
        && consumed_segs == segments.len()
        && acc_max_bits > 0
        && acc_max_bits <= MAX_REG_WINDOW_ELEM_BITS;
    if merged_writes < 2 && !allow_single_write {
        return None;
    }

    let cold_mask = cold_opt_outline.map_or(0, |c| c.cold_opt_mask);
    let (prefix_payload_mask, rest_payload_mask) = if let Some(full_mask) = all_opt_mask {
        let mut pmask = 0u64;
        for item in &items {
            if let Some(m_idx) = item.member_offset() {
                let opt_pos = opt_pos_map[&m_idx];
                pmask |= 1u64 << (s.opt_root_count - 1 - opt_pos);
            }
        }
        (pmask, full_mask & !pmask & !cold_mask)
    } else {
        (0, 0)
    };

    Some(UperEncodePackPlan {
        hdr,
        items,
        tail_seq_of,
        max_total_bits: acc_max_bits,
        dynamic_n,
        consumed_segs,
        prefix_payload_mask,
        rest_payload_mask,
    })
}

/// **2D**: Plans UPER header + mandatory prefix decode fusion when at least 2 `BitReader` reads
/// can be collapsed into 1 (`<= 56` bits total).
fn plan_uper_decode_prefix(
    model: &DataModel,
    ir: &RuleIrView<'_>,
    s: &StructModel,
    segments: &[SeqRootSegment],
    header_fusion_bits: Option<u32>,
    zero_bit_opts: &ZeroBitOptSet,
) -> Option<UperDecodePrefixPlan> {
    if ir.rule() != CodegenRule::Uper {
        return None;
    }
    let hdr = UperSeqHdrKind::from_struct(s, header_fusion_bits, 55)?;
    let mut prefix_bits = hdr.bits();
    let mut read_ops = usize::from(prefix_bits > 0);
    let mut items = Vec::new();
    let mut tail = None;
    let mut consumed_segs = 0usize;

    for (seg_idx, seg) in segments.iter().enumerate() {
        match seg {
            SeqRootSegment::FusedBitWindow(run) => {
                if prefix_bits + run.total_bits <= 56 {
                    items.push(DecodePrefixItem::FusedWindow {
                        seg_idx,
                        bit_off: prefix_bits,
                    });
                    prefix_bits += run.total_bits;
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
                    items.push(DecodePrefixItem::ZeroBitOpt { m_idx, kind });
                    consumed_segs += 1;
                    continue;
                }
                if f.has_preamble_bit
                    || f.storage != EdgeStorage::Inline
                    || f.keyed_open_type.is_some()
                {
                    break;
                }
                match model.logical_type(f.concrete_tid) {
                    Some(LogicalType::Leaf(TypeKind::Null)) => {
                        items.push(DecodePrefixItem::UnitVal {
                            m_idx,
                            kind: ZeroBitOptKind::Null,
                        });
                        consumed_segs += 1;
                    }
                    Some(LogicalType::Leaf(TypeKind::Boolean)) => {
                        if prefix_bits < 56 {
                            items.push(DecodePrefixItem::Bool {
                                m_idx,
                                bit_off: prefix_bits,
                            });
                            prefix_bits += 1;
                            read_ops += 1;
                            consumed_segs += 1;
                        } else {
                            break;
                        }
                    }
                    Some(LogicalType::Leaf(TypeKind::BitString)) => {
                        let Some(bits) = ir.inline_bit_string(f.concrete_tid) else {
                            break;
                        };
                        if (1..=56).contains(&bits) && prefix_bits + bits <= 56 {
                            items.push(DecodePrefixItem::FixedBitString {
                                m_idx,
                                bit_off: prefix_bits,
                                bits,
                            });
                            prefix_bits += bits;
                            read_ops += 1;
                            consumed_segs += 1;
                        } else {
                            break;
                        }
                    }
                    Some(LogicalType::Leaf(TypeKind::Integer)) => {
                        let Some(desc) = ir.raw_uper_desc(f.concrete_tid) else {
                            break;
                        };
                        if desc.is_extensible()
                            || desc.regime() != Some(UperRegime::ConstrainedBitField)
                            || desc.payload_start != NO_PAYLOAD
                        {
                            break;
                        }
                        let range = u64::from(desc.range_or_ub);
                        if range < 2 {
                            break;
                        }
                        let bits = uper_bit_width(range);
                        if bits <= 56 && prefix_bits + bits <= 56 {
                            items.push(DecodePrefixItem::ConstrainedInt {
                                m_idx,
                                bit_off: prefix_bits,
                                lb: desc.lb_or_aux,
                                range,
                                bits,
                                scalar: ir.int_scalar_for(f.concrete_tid),
                            });
                            prefix_bits += bits;
                            read_ops += 1;
                            consumed_segs += 1;
                        } else {
                            break;
                        }
                    }
                    Some(LogicalType::Enum(e)) => {
                        if !e.extensible {
                            if e.root_count == 1 {
                                items.push(DecodePrefixItem::UnitVal {
                                    m_idx,
                                    kind: ZeroBitOptKind::UnitEnum(f.concrete_tid),
                                });
                                consumed_segs += 1;
                                continue;
                            }
                            if (2..=32).contains(&e.root_count) {
                                let bits = uper_bit_width(u64::from(e.root_count));
                                if prefix_bits + bits <= 56 {
                                    items.push(DecodePrefixItem::NonExtEnum {
                                        m_idx,
                                        concrete_tid: f.concrete_tid,
                                        bit_off: prefix_bits,
                                        bits,
                                        root_count: usize::from(e.root_count),
                                    });
                                    prefix_bits += bits;
                                    read_ops += 1;
                                    consumed_segs += 1;
                                    continue;
                                }
                            }
                            break;
                        } else {
                            if (2..=32).contains(&e.root_count) && prefix_bits >= 1 {
                                let root_bits = uper_bit_width(u64::from(e.root_count));
                                if prefix_bits + 1 + root_bits <= 56 {
                                    tail = Some(DecodePrefixTail::ExtEnum {
                                        m_idx,
                                        concrete_tid: f.concrete_tid,
                                        root_bits,
                                        root_count: usize::from(e.root_count),
                                        fast_ext_enum: e.fast_ext_enum,
                                    });
                                    read_ops += 1;
                                    consumed_segs += 1;
                                }
                            }
                            break;
                        }
                    }
                    Some(LogicalType::SeqOf(so)) => {
                        if !so.size_extensible
                            && let Some(ub) = so.size_ub
                            && so.size_lb < ub
                            && ub < 65536
                        {
                            let len_range = u64::from(ub - so.size_lb) + 1;
                            let len_bits = uper_bit_width(len_range);
                            if prefix_bits + len_bits <= 56 {
                                tail = Some(DecodePrefixTail::SeqOfLen {
                                    m_idx,
                                    concrete_tid: f.concrete_tid,
                                    bit_off: prefix_bits,
                                    lb: so.size_lb,
                                    len_range,
                                    len_bits,
                                });
                                prefix_bits += len_bits;
                                read_ops += 1;
                                consumed_segs += 1;
                            }
                        }
                        break;
                    }
                    _ => break,
                }
            }
        }
    }

    if read_ops < 2 || prefix_bits == 0 {
        return None;
    }

    Some(UperDecodePrefixPlan {
        hdr,
        prefix_bits,
        items,
        tail,
        consumed_segs,
    })
}
