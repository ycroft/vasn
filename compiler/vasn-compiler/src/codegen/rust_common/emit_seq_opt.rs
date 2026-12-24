//! Structural optimizations for unrolled `SEQUENCE` / `SET` codecs (`emit_seq_opt.rs`).
//!
//! Keeps [`super::emit_seq`] focused on rendering while cleanly separating four orthogonal,
//! spec-exact optimizations:
//! - **2A (APER + UPER)**: Zero-wire-bit optional `NULL` and single-variant `ENUMERATED`
//!   (`{ supported }`) -> branchless [`AsnOpt::write_flag_at`] on decode and 0 code on encode.
//! - **2B (APER + UPER)**: All-optional `SEQUENCE`/`SET` (`2..=64` root fields, non-sparse,
//!   `>= 2` non-2A payload fields) -> single `(preamble & payload_mask) == 0` fast-skip.
//! - **2C (UPER only)**: Local register bit-accumulator `(__w: u64, __n: u32)` fusing the header
//!   and consecutive leading small-bit fields (plus an optional trailing mandatory `SEQUENCE OF`
//!   constrained length determinant) into ONE inline `writer.write_bits(...)` call, cleanly
//!   composable with 2B fast-skip.
//! - **2D (UPER only)**: Header + mandatory fixed-width prefix bit-fusion into ONE
//!   `reader.read_bits(...)` (or `reader.read_prefix_and_ext_zero_bits(...)` when terminated by a
//!   mandatory extensible `ENUMERATED`), skipping interleaved 2A zero-bit optional fields and
//!   optionally absorbing a trailing mandatory `SEQUENCE OF` constrained length determinant.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use vasn_ir::{NO_PAYLOAD, TypeId, TypeKind, UperRegime};

use crate::codegen::decide::SeqRootSegment;
use crate::codegen::ir_view::{IntScalar, bit_string_scalar, non_ext_enum_repr_bits};
use crate::codegen::model::{EdgeStorage, FieldModel, LogicalType, StructModel};
use crate::codegen::profile::CodegenRule;
use crate::codegen::rust_common::emit_shared::non_ext_enum_repr_ty;
use crate::codegen::rust_common::{
    SharedEmitHooks, emit_fused_decode_value, emit_fused_field_encode,
};

/// Exact UPER constrained bit-width `ceil(log2(range))` per ITU-T X.691 §11.5.6.
#[inline]
const fn uper_bit_width(range: u64) -> u32 {
    if range <= 1 {
        0
    } else {
        64 - (range - 1).leading_zeros()
    }
}

/// **2A**: If `f` is an inline root optional/default field with zero wire bits (`NULL` or
/// non-extensible single-variant `ENUMERATED`), returns the Rust constant value expression
/// (`"()"` or `"EnumName::Variant0"`).
pub(super) fn zero_bit_opt_unit_val(ctx: &impl SharedEmitHooks, f: &FieldModel) -> Option<String> {
    if !f.has_preamble_bit || f.storage != EdgeStorage::Inline || f.keyed_open_type.is_some() {
        return None;
    }
    match ctx.model().logical_type(f.concrete_tid)? {
        LogicalType::Leaf(TypeKind::Null) => Some("()".to_owned()),
        LogicalType::Enum(e) if !e.extensible && e.root_count == 1 => {
            let ename = ctx.names().type_name(f.concrete_tid);
            let vname = &ctx.names().enum_variants[&f.concrete_tid][0];
            Some(format!("{ename}::{vname}"))
        }
        _ => None,
    }
}

/// **2B**: Returns the MSB-first `u64` preamble bitmask of non-2A payload optional fields when
/// every root member is optional (`2..=64` members, no `SparsePreamble`/`FusedBitWindow`) and
/// at least 2 payload optional fields remain.
///
/// The mask strictly covers bits `0..opt_count`, automatically masking off any fused
/// `has_extensions` bit at position `opt_count`.
pub(super) fn all_opt_payload_mask(
    ctx: &impl SharedEmitHooks,
    s: &StructModel,
    segments: &[SeqRootSegment],
    opt_pos_map: &BTreeMap<usize, usize>,
) -> Option<u64> {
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
    for (i, f) in s.root_fields.iter().enumerate() {
        if zero_bit_opt_unit_val(ctx, f).is_none() {
            let opt_pos = opt_pos_map[&i];
            let shift = opt_count - 1 - opt_pos;
            mask |= 1u64 << shift;
        }
    }
    if mask.count_ones() >= 2 {
        Some(mask)
    } else {
        None
    }
}

/// Formats the MSB-first bit-presence condition for optional root field `m_idx`.
pub(super) fn opt_pres_cond(
    opt_count: usize,
    opt_pos_map: &BTreeMap<usize, usize>,
    m_idx: usize,
) -> String {
    let opt_pos = opt_pos_map[&m_idx];
    if opt_count <= 64 {
        let shift = opt_count - 1 - opt_pos;
        format!("((preamble >> {shift}) & 1) != 0")
    } else {
        format!(
            "((preamble[{}] >> {}) & 1) != 0",
            opt_pos >> 3,
            7 - (opt_pos & 7)
        )
    }
}

/// Leading header shape eligible for UPER `2C` encode packing / `2D` decode prefix fusion.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(super) enum UperSeqHdrKind {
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
    fn from_struct(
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

    #[inline]
    const fn bits(self) -> u32 {
        match self {
            Self::None => 0,
            Self::ExtOnly => 1,
            Self::PreambleOnly(b) | Self::Fused(b) => b,
        }
    }
}

// ===========================================================================
// 2C: UPER Unrolled Encode Local Register Bit-Accumulator (`(__w, __n)`)
// ===========================================================================

enum EncodePackItem {
    FusedWindow {
        seg_idx: usize,
        width: u32,
    },
    Bool {
        m_idx: usize,
        is_opt: bool,
    },
    NonExtEnum {
        m_idx: usize,
        is_opt: bool,
        bits: u32,
    },
    ExtEnum {
        m_idx: usize,
        is_opt: bool,
        total_bits: u32,
    },
    ConstrainedInt {
        m_idx: usize,
        is_opt: bool,
        lb: i64,
        range: u64,
        bits: u32,
    },
    FixedBitString {
        m_idx: usize,
        is_opt: bool,
        bits: u32,
    },
}

impl EncodePackItem {
    fn member_offset(&self) -> Option<usize> {
        match *self {
            Self::FusedWindow { .. } => None,
            Self::Bool { m_idx, .. }
            | Self::NonExtEnum { m_idx, .. }
            | Self::ExtEnum { m_idx, .. }
            | Self::ConstrainedInt { m_idx, .. }
            | Self::FixedBitString { m_idx, .. } => Some(m_idx),
        }
    }
}

struct EncodePackSeqOfTail {
    m_idx: usize,
    concrete_tid: TypeId,
    lb: u32,
    ub: u32,
    len_bits: u32,
    is_static_cap: bool,
}

/// Verified plan for **2C** UPER local-register encode bit packing.
pub(super) struct UperEncodePackPlan {
    hdr: UperSeqHdrKind,
    items: Vec<EncodePackItem>,
    tail_seq_of: Option<EncodePackSeqOfTail>,
    /// Exact bit count when `dynamic_n == false`; upper bound (`<= 63`) when `dynamic_n == true`.
    max_total_bits: u32,
    /// `true` when optional fields or extensible enums make the flushed bit count runtime-variable.
    dynamic_n: bool,
    /// Number of leading `SeqRootSegment`s consumed by this packed prefix.
    pub(super) consumed_segs: usize,
    /// For all-optional structs (`2B + 2C`), bitmask of packed prefix optional payload fields.
    prefix_payload_mask: u64,
    /// For all-optional structs (`2B + 2C`), bitmask of remaining un-packed optional payload fields.
    pub(super) rest_payload_mask: u64,
}

/// Plans **2C** UPER local-register bit packing when at least 2 `BitWriter::write_bits` calls
/// can be collapsed into 1 inline flush (`<= 63` bits total).
pub(super) fn plan_uper_encode_pack(
    ctx: &impl SharedEmitHooks,
    s: &StructModel,
    segments: &[SeqRootSegment],
    header_fusion_bits: Option<u32>,
    opt_pos_map: &BTreeMap<usize, usize>,
    all_opt_mask: Option<u64>,
) -> Option<UperEncodePackPlan> {
    if ctx.rule() != CodegenRule::Uper {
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
                if zero_bit_opt_unit_val(ctx, f).is_some() {
                    consumed_segs += 1;
                    continue;
                }
                if f.storage != EdgeStorage::Inline || f.keyed_open_type.is_some() {
                    break;
                }
                match ctx.model().logical_type(f.concrete_tid) {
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
                        let Some(desc) = ctx.ir().raw_uper_desc(f.concrete_tid) else {
                            break;
                        };
                        let scalar = ctx.ir().int_scalar_for(f.concrete_tid);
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
                        let Some(bits) = ctx.ir().inline_bit_string(f.concrete_tid) else {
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

    if merged_writes < 2 {
        return None;
    }

    let (prefix_payload_mask, rest_payload_mask) = if let Some(full_mask) = all_opt_mask {
        let mut pmask = 0u64;
        for item in &items {
            if let Some(m_idx) = item.member_offset() {
                let opt_pos = opt_pos_map[&m_idx];
                pmask |= 1u64 << (s.opt_root_count - 1 - opt_pos);
            }
        }
        (pmask, full_mask & !pmask)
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

/// Emits the **2C** packed header + leading fields + single `writer.write_bits(...)` flush
/// (plus trailing mandatory `SeqOf` element loop if absorbed).
#[allow(clippy::too_many_arguments)]
pub(super) fn emit_uper_encode_packed_prefix(
    out: &mut String,
    ctx: &impl SharedEmitHooks,
    s: &StructModel,
    segments: &[SeqRootSegment],
    field_names: &[String],
    opt_root_offsets: &[usize],
    plan: &UperEncodePackPlan,
) {
    let root_cnt = s.root_fields.len();
    let total = s.total_field_count;

    // 1. Initialize header bits into `__w` (and `__n` when runtime-variable).
    let init_w = match plan.hdr {
        UperSeqHdrKind::None => "0".to_owned(),
        UperSeqHdrKind::ExtOnly => {
            if s.ext_items.is_empty() {
                "0".to_owned()
            } else {
                let any_parts: Vec<String> = field_names[root_cnt..total]
                    .iter()
                    .map(|fname| format!("self.{fname}.is_some()"))
                    .collect();
                let _ = writeln!(
                    out,
                    "        let has_extensions = {};",
                    any_parts.join(" || ")
                );
                "has_extensions as u64".to_owned()
            }
        }
        UperSeqHdrKind::PreambleOnly(_) => {
            let _ = writeln!(out, "        let mut preamble: u64 = 0;");
            for &m_idx in opt_root_offsets {
                let fname = &field_names[m_idx];
                let _ = writeln!(
                    out,
                    "        preamble = (preamble << 1) | (self.{fname}.is_some() as u64);"
                );
            }
            "preamble".to_owned()
        }
        UperSeqHdrKind::Fused(_) => {
            if s.ext_items.is_empty() {
                let _ = writeln!(out, "        let mut preamble: u64 = 0;");
            } else {
                let any_parts: Vec<String> = field_names[root_cnt..total]
                    .iter()
                    .map(|fname| format!("self.{fname}.is_some()"))
                    .collect();
                let _ = writeln!(
                    out,
                    "        let has_extensions = {};",
                    any_parts.join(" || ")
                );
                let _ = writeln!(out, "        let mut preamble: u64 = has_extensions as u64;");
            }
            for &m_idx in opt_root_offsets {
                let fname = &field_names[m_idx];
                let _ = writeln!(
                    out,
                    "        preamble = (preamble << 1) | (self.{fname}.is_some() as u64);"
                );
            }
            "preamble".to_owned()
        }
    };

    let _ = writeln!(out, "        let mut __w: u64 = {init_w};");
    if plan.dynamic_n {
        let _ = writeln!(out, "        let mut __n: u32 = {};", plan.hdr.bits());
    }

    // Optional 2B fast-skip guard around all-optional packed items.
    let guard_prefix = plan.prefix_payload_mask.count_ones() >= 2;
    let item_indent = if guard_prefix {
        let _ = writeln!(
            out,
            "        if (preamble & 0x{:x}u64) != 0 {{",
            plan.prefix_payload_mask
        );
        "            "
    } else {
        "        "
    };

    // 2. Pack each leading item into `(__w, __n)`.
    for item in &plan.items {
        match *item {
            EncodePackItem::FusedWindow { seg_idx, width } => {
                let SeqRootSegment::FusedBitWindow(run) = &segments[seg_idx] else {
                    unreachable!();
                };
                let shift = 64 - width;
                let _ = writeln!(out, "{item_indent}{{");
                let _ = writeln!(out, "{item_indent}    let mut __win: u64 = 0;");
                for f in &run.fields {
                    let fname = &field_names[f.member_offset];
                    emit_fused_field_encode(out, ctx, &format!("self.{fname}"), f, 0);
                }
                let _ = writeln!(out, "{item_indent}    __w = (__w << {width}) | (__win >> {shift});");
                if plan.dynamic_n {
                    let _ = writeln!(out, "{item_indent}    __n += {width};");
                }
                let _ = writeln!(out, "{item_indent}}}");
            }
            EncodePackItem::Bool { m_idx, is_opt } => {
                let fname = &field_names[m_idx];
                if is_opt {
                    let _ = writeln!(
                        out,
                        "{item_indent}if let Some(v) = self.{fname}.as_ref() {{ __w = (__w << 1) | (*v as u64); __n += 1; }}"
                    );
                } else {
                    let _ = writeln!(
                        out,
                        "{item_indent}__w = (__w << 1) | (self.{fname} as u64);"
                    );
                    if plan.dynamic_n {
                        let _ = writeln!(out, "{item_indent}__n += 1;");
                    }
                }
            }
            EncodePackItem::NonExtEnum {
                m_idx,
                is_opt,
                bits,
            } => {
                let fname = &field_names[m_idx];
                if is_opt {
                    let _ = writeln!(
                        out,
                        "{item_indent}if let Some(v) = self.{fname}.as_ref() {{ __w = (__w << {bits}) | ((*v as u32) as u64); __n += {bits}; }}"
                    );
                } else {
                    let _ = writeln!(
                        out,
                        "{item_indent}__w = (__w << {bits}) | ((self.{fname} as u32) as u64);"
                    );
                    if plan.dynamic_n {
                        let _ = writeln!(out, "{item_indent}__n += {bits};");
                    }
                }
            }
            EncodePackItem::ExtEnum {
                m_idx,
                is_opt,
                total_bits,
            } => {
                let fname = &field_names[m_idx];
                let pack_expr = |val: &str, ind: &str, out: &mut String| {
                    let _ = writeln!(out, "{ind}if let Some(__ei) = {val}.__root_index() {{");
                    let _ = writeln!(
                        out,
                        "{ind}    __w = (__w << {total_bits}) | (__ei as u64);"
                    );
                    let _ = writeln!(out, "{ind}    __n += {total_bits};");
                    let _ = writeln!(out, "{ind}}} else {{");
                    let _ = writeln!(out, "{ind}    if __n != 0 {{");
                    let _ = writeln!(out, "{ind}        writer.write_bits(__w, __n)?;");
                    let _ = writeln!(out, "{ind}        __w = 0;");
                    let _ = writeln!(out, "{ind}        __n = 0;");
                    let _ = writeln!(out, "{ind}    }}");
                    let _ = writeln!(out, "{ind}    {val}.encode(writer, predictor)?;");
                    let _ = writeln!(out, "{ind}}}");
                };
                if is_opt {
                    let _ = writeln!(out, "{item_indent}if let Some(v) = self.{fname}.as_ref() {{");
                    let inner_ind = format!("{item_indent}    ");
                    pack_expr("v", &inner_ind, out);
                    let _ = writeln!(out, "{item_indent}}}");
                } else {
                    pack_expr(&format!("self.{fname}"), item_indent, out);
                }
            }
            EncodePackItem::ConstrainedInt {
                m_idx,
                is_opt,
                lb,
                range,
                bits,
            } => {
                let fname = &field_names[m_idx];
                let emit_int = |val_expr: &str, ind: &str, out: &mut String| {
                    let _ = writeln!(out, "{ind}let __v = {val_expr} as i64;");
                    let _ = writeln!(
                        out,
                        "{ind}if __v < {lb} {{ return Err(CodecError::InvalidConstraint); }}"
                    );
                    let _ = writeln!(
                        out,
                        "{ind}let __off = (__v as u64).wrapping_sub({lb}i64 as u64);"
                    );
                    let _ = writeln!(
                        out,
                        "{ind}if __off >= {range} {{ return Err(CodecError::InvalidConstraint); }}"
                    );
                    let _ = writeln!(out, "{ind}__w = (__w << {bits}) | __off;");
                    if plan.dynamic_n {
                        let _ = writeln!(out, "{ind}__n += {bits};");
                    }
                };
                if is_opt {
                    let _ = writeln!(out, "{item_indent}if let Some(v) = self.{fname}.as_ref() {{");
                    let inner_ind = format!("{item_indent}    ");
                    emit_int("*v", &inner_ind, out);
                    let _ = writeln!(out, "{item_indent}}}");
                } else {
                    let _ = writeln!(out, "{item_indent}{{");
                    let inner_ind = format!("{item_indent}    ");
                    emit_int(&format!("self.{fname}"), &inner_ind, out);
                    let _ = writeln!(out, "{item_indent}}}");
                }
            }
            EncodePackItem::FixedBitString {
                m_idx,
                is_opt,
                bits,
            } => {
                let fname = &field_names[m_idx];
                let mask = (1u64 << bits) - 1;
                if is_opt {
                    let _ = writeln!(
                        out,
                        "{item_indent}if let Some(v) = self.{fname}.as_ref() {{ __w = (__w << {bits}) | ((*v as u64) & 0x{mask:x}u64); __n += {bits}; }}"
                    );
                } else {
                    let _ = writeln!(
                        out,
                        "{item_indent}__w = (__w << {bits}) | ((self.{fname} as u64) & 0x{mask:x}u64);"
                    );
                    if plan.dynamic_n {
                        let _ = writeln!(out, "{item_indent}__n += {bits};");
                    }
                }
            }
        }
    }

    if guard_prefix {
        let _ = writeln!(out, "        }}");
    }

    // 3. Flush accumulated bits (incorporating trailing mandatory SeqOf length determinant if present).
    if let Some(tail) = &plan.tail_seq_of {
        let fname = &field_names[tail.m_idx];
        let slice_expr = if tail.is_static_cap {
            format!("self.{fname}.as_slice()")
        } else {
            format!("self.{fname}")
        };
        let _ = writeln!(out, "        {{");
        let _ = writeln!(out, "            let __sl = {slice_expr};");
        if tail.lb == 0 {
            let _ = writeln!(
                out,
                "            if __sl.len() > {} {{ return Err(CodecError::InvalidConstraint); }}",
                tail.ub
            );
            let _ = writeln!(
                out,
                "            __w = (__w << {}) | (__sl.len() as u64);",
                tail.len_bits
            );
        } else {
            let _ = writeln!(
                out,
                "            if __sl.len() < {} || __sl.len() > {} {{ return Err(CodecError::InvalidConstraint); }}",
                tail.lb, tail.ub
            );
            let _ = writeln!(
                out,
                "            __w = (__w << {}) | ((__sl.len() - {}) as u64);",
                tail.len_bits, tail.lb
            );
        }
        if plan.dynamic_n {
            let _ = writeln!(out, "            __n += {};", tail.len_bits);
            let _ = writeln!(out, "            writer.write_bits(__w, __n)?;");
        } else {
            let _ = writeln!(
                out,
                "            writer.write_bits(__w, {})?;",
                plan.max_total_bits
            );
        }
        let body_stmt = ctx.emit_encode_seq_of_body_slice_stmt(
            tail.concrete_tid,
            "__sl",
            "writer",
            "predictor",
        );
        let _ = writeln!(out, "            {body_stmt}");
        let _ = writeln!(out, "        }}");
    } else if plan.dynamic_n {
        let _ = writeln!(out, "        writer.write_bits(__w, __n)?;");
    } else {
        let _ = writeln!(
            out,
            "        writer.write_bits(__w, {})?;",
            plan.max_total_bits
        );
    }
}

// ===========================================================================
// 2D: UPER Unrolled Decode Header + Mandatory Fixed-Width Prefix Bit-Fusion
// ===========================================================================

enum DecodePrefixItem {
    ZeroBitOpt {
        m_idx: usize,
        unit_val: String,
    },
    UnitVal {
        m_idx: usize,
        expr: String,
    },
    FusedWindow {
        seg_idx: usize,
        bit_off: u32,
    },
    Bool {
        m_idx: usize,
        bit_off: u32,
    },
    FixedBitString {
        m_idx: usize,
        bit_off: u32,
        bits: u32,
    },
    ConstrainedInt {
        m_idx: usize,
        bit_off: u32,
        lb: i64,
        range: u64,
        bits: u32,
        scalar: &'static str,
    },
    NonExtEnum {
        m_idx: usize,
        concrete_tid: TypeId,
        bit_off: u32,
        bits: u32,
        root_count: usize,
    },
}

enum DecodePrefixTail {
    ExtEnum {
        m_idx: usize,
        concrete_tid: TypeId,
        root_bits: u32,
        root_count: usize,
        fast_ext_enum: bool,
    },
    SeqOfLen {
        m_idx: usize,
        concrete_tid: TypeId,
        bit_off: u32,
        lb: u32,
        len_range: u64,
        len_bits: u32,
    },
}

/// Verified plan for **2D** UPER header + mandatory fixed-width prefix decode fusion.
pub(super) struct UperDecodePrefixPlan {
    hdr: UperSeqHdrKind,
    /// Total bit width read into `__pf` (`1..=56`).
    prefix_bits: u32,
    items: Vec<DecodePrefixItem>,
    tail: Option<DecodePrefixTail>,
    /// Number of leading `SeqRootSegment`s consumed by this fused prefix.
    pub(super) consumed_segs: usize,
}

/// Plans **2D** UPER header + mandatory prefix decode fusion when at least 2 `BitReader` reads
/// can be collapsed into 1 (`<= 56` bits total).
pub(super) fn plan_uper_decode_prefix(
    ctx: &impl SharedEmitHooks,
    s: &StructModel,
    segments: &[SeqRootSegment],
    header_fusion_bits: Option<u32>,
) -> Option<UperDecodePrefixPlan> {
    if ctx.rule() != CodegenRule::Uper {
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
                if let Some(unit_val) = zero_bit_opt_unit_val(ctx, f) {
                    items.push(DecodePrefixItem::ZeroBitOpt { m_idx, unit_val });
                    consumed_segs += 1;
                    continue;
                }
                if f.has_preamble_bit
                    || f.storage != EdgeStorage::Inline
                    || f.keyed_open_type.is_some()
                {
                    break;
                }
                match ctx.model().logical_type(f.concrete_tid) {
                    Some(LogicalType::Leaf(TypeKind::Null)) => {
                        items.push(DecodePrefixItem::UnitVal {
                            m_idx,
                            expr: "()".to_owned(),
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
                        let Some(bits) = ctx.ir().inline_bit_string(f.concrete_tid) else {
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
                        let Some(desc) = ctx.ir().raw_uper_desc(f.concrete_tid) else {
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
                                scalar: ctx.ir().int_scalar_for(f.concrete_tid).as_str(),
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
                                let ename = ctx.names().type_name(f.concrete_tid);
                                let vname = &ctx.names().enum_variants[&f.concrete_tid][0];
                                items.push(DecodePrefixItem::UnitVal {
                                    m_idx,
                                    expr: format!("{ename}::{vname}"),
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

/// Formats an MSB-first bit-slice extraction from right-aligned `__pf` (`prefix_bits` wide)
/// without unnecessary outer parentheses.
fn extract_pf_expr(prefix_bits: u32, bit_off: u32, width: u32) -> String {
    let rshift = prefix_bits - bit_off - width;
    if bit_off == 0 {
        if rshift == 0 {
            "__pf".to_owned()
        } else {
            format!("__pf >> {rshift}")
        }
    } else {
        let mask = (1u64 << width) - 1;
        if rshift == 0 {
            format!("__pf & 0x{mask:x}u64")
        } else {
            format!("(__pf >> {rshift}) & 0x{mask:x}u64")
        }
    }
}

/// Emits the **2D** single-read fused decode header + mandatory prefix fields (plus optional
/// `ExtEnum` or `SeqOfLen` tail).
pub(super) fn emit_uper_decode_fused_prefix(
    out: &mut String,
    ctx: &impl SharedEmitHooks,
    s: &StructModel,
    segments: &[SeqRootSegment],
    field_names: &[String],
    opt_pos_map: &BTreeMap<usize, usize>,
    plan: &UperDecodePrefixPlan,
) {
    let pb = plan.prefix_bits;
    let opt_count = s.opt_root_count;

    // 1. Perform the single fused BitReader read.
    if let Some(DecodePrefixTail::ExtEnum { root_bits, .. }) = &plan.tail {
        let _ = writeln!(
            out,
            "        let (__pf, __ext_root) = reader.read_prefix_and_ext_zero_bits({pb}, {root_bits})?;"
        );
    } else {
        let _ = writeln!(out, "        let __pf: u64 = reader.read_bits({pb})?;");
    }

    // 2. Bind `has_extensions` and/or `preamble` from the top `hdr.bits()` of `__pf`.
    match plan.hdr {
        UperSeqHdrKind::None => {}
        UperSeqHdrKind::ExtOnly => {
            let expr = extract_pf_expr(pb, 0, 1);
            let _ = writeln!(out, "        let has_extensions = ({expr}) != 0;");
        }
        UperSeqHdrKind::PreambleOnly(hb) => {
            let expr = extract_pf_expr(pb, 0, hb);
            let _ = writeln!(out, "        let preamble: u64 = {expr};");
        }
        UperSeqHdrKind::Fused(hb) => {
            let expr = extract_pf_expr(pb, 0, hb);
            let _ = writeln!(out, "        let __hdr: u64 = {expr};");
            let _ = writeln!(
                out,
                "        let has_extensions = (__hdr >> {opt_count}) != 0;"
            );
            let _ = writeln!(out, "        let preamble: u64 = __hdr;");
        }
    }

    // 3. Extract and write every fixed-prefix item directly into `(*dst).{fname}`.
    for item in &plan.items {
        match item {
            DecodePrefixItem::ZeroBitOpt { m_idx, unit_val } => {
                let fname = &field_names[*m_idx];
                let pres = opt_pres_cond(opt_count, opt_pos_map, *m_idx);
                let _ = writeln!(
                    out,
                    "        /* SAFETY: `dst` is aligned and writable; branchless 0-bit optional init. */ unsafe {{ AsnOpt::write_flag_at(core::ptr::addr_of_mut!((*dst).{fname}), {pres}, {unit_val}); }}"
                );
            }
            DecodePrefixItem::UnitVal { m_idx, expr } => {
                let fname = &field_names[*m_idx];
                let _ = writeln!(
                    out,
                    "        /* SAFETY: `dst` is aligned and writable for `Self`. */ unsafe {{ core::ptr::addr_of_mut!((*dst).{fname}).write({expr}); }}"
                );
            }
            DecodePrefixItem::FusedWindow { seg_idx, bit_off } => {
                let SeqRootSegment::FusedBitWindow(run) = &segments[*seg_idx] else {
                    unreachable!();
                };
                let lshift = 64 - pb + *bit_off;
                let _ = writeln!(out, "        let __win: u64 = __pf << {lshift};");
                for f in &run.fields {
                    let fname = &field_names[f.member_offset];
                    let _ = write!(out, "        let __fw_v = ");
                    emit_fused_decode_value(out, ctx, f, 0, "        ");
                    let _ = writeln!(out, ";");
                    let _ = writeln!(
                        out,
                        "        /* SAFETY: `dst` is aligned and writable for `Self`. */ unsafe {{ core::ptr::addr_of_mut!((*dst).{fname}).write(__fw_v); }}"
                    );
                }
            }
            DecodePrefixItem::Bool { m_idx, bit_off } => {
                let fname = &field_names[*m_idx];
                let raw = extract_pf_expr(pb, *bit_off, 1);
                let cond = if raw == "__pf" {
                    "__pf != 0".to_owned()
                } else {
                    format!("({raw}) != 0")
                };
                let _ = writeln!(
                    out,
                    "        /* SAFETY: `dst` is aligned and writable for `Self`. */ unsafe {{ core::ptr::addr_of_mut!((*dst).{fname}).write({cond}); }}"
                );
            }
            DecodePrefixItem::FixedBitString {
                m_idx,
                bit_off,
                bits,
            } => {
                let fname = &field_names[*m_idx];
                let raw = extract_pf_expr(pb, *bit_off, *bits);
                let scalar = bit_string_scalar(*bits);
                let cast = if raw == "__pf" {
                    format!("__pf as {scalar}")
                } else {
                    format!("({raw}) as {scalar}")
                };
                let _ = writeln!(
                    out,
                    "        /* SAFETY: `dst` is aligned and writable for `Self`. */ unsafe {{ core::ptr::addr_of_mut!((*dst).{fname}).write({cast}); }}"
                );
            }
            DecodePrefixItem::ConstrainedInt {
                m_idx,
                bit_off,
                lb,
                range,
                bits,
                scalar,
            } => {
                let fname = &field_names[*m_idx];
                let raw = extract_pf_expr(pb, *bit_off, *bits);
                let _ = writeln!(out, "        {{");
                let _ = writeln!(out, "            let __v = {raw};");
                if (range & (range - 1)) != 0 {
                    let _ = writeln!(
                        out,
                        "            if __v >= {range} {{ return Err(CodecError::InvalidConstraint); }}"
                    );
                }
                let _ = writeln!(
                    out,
                    "            let __val = (({lb}i64 as i128) + (__v as i128)) as {scalar};"
                );
                let _ = writeln!(
                    out,
                    "            /* SAFETY: `dst` is aligned and writable for `Self`. */ unsafe {{ core::ptr::addr_of_mut!((*dst).{fname}).write(__val); }}"
                );
                let _ = writeln!(out, "        }}");
            }
            DecodePrefixItem::NonExtEnum {
                m_idx,
                concrete_tid,
                bit_off,
                bits,
                root_count,
            } => {
                let fname = &field_names[*m_idx];
                let raw = extract_pf_expr(pb, *bit_off, *bits);
                let ename = ctx.names().type_name(*concrete_tid);
                let repr_ty = non_ext_enum_repr_ty(non_ext_enum_repr_bits(*root_count));
                let _ = writeln!(out, "        {{");
                let _ = writeln!(
                    out,
                    "            const _: () = assert!(core::mem::size_of::<{ename}>() == core::mem::size_of::<{repr_ty}>() && core::mem::align_of::<{ename}>() == core::mem::align_of::<{repr_ty}>());"
                );
                let _ = writeln!(out, "            let __r = {raw};");
                let _ = writeln!(
                    out,
                    "            if __r >= {root_count} {{ return Err(CodecError::InvalidEnumIndex); }}"
                );
                let _ = writeln!(
                    out,
                    "            /* SAFETY: `{ename}` is `#[repr({repr_ty})]` with contiguous unit variants `0..{root_count}` and `__r < {root_count}`; `dst` is aligned and writable for `Self`. */ unsafe {{ core::ptr::addr_of_mut!((*dst).{fname}).cast::<{repr_ty}>().write(__r as {repr_ty}); }}"
                );
                let _ = writeln!(out, "        }}");
            }
        }
    }

    // 4. Emit fused tail (ExtEnum or SeqOfLen) if present.
    match &plan.tail {
        Some(DecodePrefixTail::ExtEnum {
            m_idx,
            concrete_tid,
            root_count,
            fast_ext_enum,
            ..
        }) => {
            let fname = &field_names[*m_idx];
            let ename = ctx.names().type_name(*concrete_tid);
            if *fast_ext_enum {
                let _ = writeln!(out, "        match __ext_root {{");
                let _ = writeln!(out, "            Some(__r) if __r < {root_count} => {{");
                let _ = writeln!(
                    out,
                    "                /* SAFETY: `{ename}` is `#[repr(C, u16)]` with unit root variants `0..{root_count}` at byte offset 0 (RFC 2195). */ unsafe {{ core::ptr::addr_of_mut!((*dst).{fname}).cast::<u16>().write(__r as u16); }}"
                );
                let _ = writeln!(out, "            }}");
                let _ = writeln!(
                    out,
                    "            Some(_) => return Err(CodecError::InvalidEnumIndex),"
                );
                let _ = writeln!(out, "            None => {{");
                let _ = writeln!(
                    out,
                    "                let __v = {ename}::__decode_ext_cold(reader)?;"
                );
                let _ = writeln!(
                    out,
                    "                /* SAFETY: `dst` is aligned and writable for `Self`. */ unsafe {{ core::ptr::addr_of_mut!((*dst).{fname}).write(__v); }}"
                );
                let _ = writeln!(out, "            }}");
                let _ = writeln!(out, "        }}");
            } else {
                let variants = &ctx.names().enum_variants[concrete_tid];
                let _ = writeln!(out, "        {{");
                let _ = writeln!(out, "            let __v = match __ext_root {{");
                for (i, vname) in variants.iter().take(*root_count).enumerate() {
                    let _ = writeln!(out, "                Some({i}) => {ename}::{vname},");
                }
                let _ = writeln!(
                    out,
                    "                Some(_) => return Err(CodecError::InvalidEnumIndex),"
                );
                let _ = writeln!(
                    out,
                    "                None => {ename}::__decode_ext_cold(reader)?,"
                );
                let _ = writeln!(out, "            }};");
                let _ = writeln!(
                    out,
                    "            /* SAFETY: `dst` is aligned and writable for `Self`. */ unsafe {{ core::ptr::addr_of_mut!((*dst).{fname}).write(__v); }}"
                );
                let _ = writeln!(out, "        }}");
            }
        }
        Some(DecodePrefixTail::SeqOfLen {
            m_idx,
            concrete_tid,
            bit_off,
            lb,
            len_range,
            len_bits,
        }) => {
            let fname = &field_names[*m_idx];
            let raw = extract_pf_expr(pb, *bit_off, *len_bits);
            let _ = writeln!(out, "        {{");
            let _ = writeln!(out, "            let __raw_len = {raw};");
            if (len_range & (len_range - 1)) != 0 {
                let _ = writeln!(
                    out,
                    "            if __raw_len >= {len_range} {{ return Err(CodecError::InvalidConstraint); }}"
                );
            }
            let _ = writeln!(
                out,
                "            let __cnt = {lb}usize + (__raw_len as usize);"
            );
            let _ = writeln!(
                out,
                "            let __slot = unsafe {{ core::ptr::addr_of_mut!((*dst).{fname}) }};"
            );
            let body_stmt = ctx.emit_decode_seq_of_body_with_len_into_stmt(
                *concrete_tid,
                "__cnt",
                "__slot",
                "reader",
                "arena",
            );
            let _ = writeln!(out, "            {body_stmt}");
            let _ = writeln!(out, "        }}");
        }
        None => {}
    }
}
