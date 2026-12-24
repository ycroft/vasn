//! Pure Phase 4 renderer for Phase 2 `SEQUENCE` / `SET` structural optimizations
//! (`2A / 2B / 2C / 2D`) planned in [`crate::codegen::decide::seq_opt`].
//!
//! Contains zero planning heuristics and zero raw IR queries — strictly renders verified Phase 2
//! plans ([`ZeroBitOptKind`], [`UperEncodePackPlan`], [`UperDecodePrefixPlan`]) and shared encode
//! header bindings (`has_extensions` / `u64` preamble).

use std::collections::BTreeMap;
use std::fmt::Write as _;

use crate::codegen::decide::{
    DecodePrefixItem, DecodePrefixTail, EncodePackItem, SeqOfDecision, SeqRootSegment,
    UperDecodePrefixPlan, UperEncodePackPlan, UperSeqHdrKind, ZeroBitOptKind,
};
use crate::codegen::ir_view::bit_string_scalar;
use crate::codegen::model::{EdgeStorage, LogicalType, StructModel};
use crate::codegen::profile::CodegenRule;
use crate::codegen::rust_common::emit_seq_window::emit_nested_leaf_encode;
use crate::codegen::rust_common::{
    SharedEmitHooks, emit_fused_decode_value, emit_fused_field_encode,
};

/// Renders the Rust constant expression (`"()"` or `"EnumName::Variant0"`) for a Phase 2
/// [`ZeroBitOptKind`].
pub(super) fn render_zero_bit_val(ctx: &impl SharedEmitHooks, kind: ZeroBitOptKind) -> String {
    match kind {
        ZeroBitOptKind::Null => "()".to_owned(),
        ZeroBitOptKind::UnitEnum(concrete_tid) => {
            let ename = ctx.names().type_name(concrete_tid);
            let vname = &ctx.names().enum_variants[&concrete_tid][0];
            format!("{ename}::{vname}")
        }
    }
}

/// Emits a branchless zero-wire-bit optional initialization into `(*dst_expr).{fname}`:
/// `AsnOpt::write_zero_enum_flag_at` (single 16-bit store) for 1-variant `#[repr(u8)]` enums, or
/// `AsnOpt::write_flag_at(..., ())` (single 8-bit store) for `OPTIONAL NULL`.
pub(super) fn emit_zero_bit_opt_write(
    out: &mut String,
    dst_expr: &str,
    fname: &str,
    pres_cond: &str,
    kind: ZeroBitOptKind,
    indent: &str,
) {
    match kind {
        ZeroBitOptKind::UnitEnum(_) => {
            let _ = writeln!(
                out,
                "{indent}/* SAFETY: `{dst_expr}` is aligned and writable; single-variant `#[repr(u8)]` enum has discriminant `0`. */ unsafe {{ AsnOpt::write_zero_enum_flag_at(core::ptr::addr_of_mut!((*{dst_expr}).{fname}), {pres_cond}); }}"
            );
        }
        ZeroBitOptKind::Null => {
            let _ = writeln!(
                out,
                "{indent}/* SAFETY: `{dst_expr}` is aligned and writable; branchless 0-bit optional init. */ unsafe {{ AsnOpt::write_flag_at(core::ptr::addr_of_mut!((*{dst_expr}).{fname}), {pres_cond}, ()); }}"
            );
        }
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

/// Shared encode header helper: emits `let has_extensions = self.<ext0>.is_some() || ...;` for
/// structs with non-empty `ext_items`.
pub(super) fn emit_ext_presence_binding(
    out: &mut String,
    s: &StructModel,
    field_names: &[String],
) {
    let root_cnt = s.root_fields.len();
    let total = s.total_field_count;
    let any_parts: Vec<String> = field_names[root_cnt..total]
        .iter()
        .map(|fname| format!("self.{fname}.is_some()"))
        .collect();
    let _ = writeln!(
        out,
        "        let has_extensions = {};",
        any_parts.join(" || ")
    );
}

/// Shared encode header helper: emits `let mut preamble: u64 = ...;` (optionally seeded with
/// `has_extensions as u64` when `fused_ext == true`) and accumulates every root optional presence
/// bit into `preamble`.
pub(super) fn emit_u64_preamble_binding(
    out: &mut String,
    s: &StructModel,
    field_names: &[String],
    opt_root_offsets: &[usize],
    fused_ext: bool,
) {
    if fused_ext && !s.ext_items.is_empty() {
        emit_ext_presence_binding(out, s, field_names);
        let _ = writeln!(out, "        let mut preamble: u64 = has_extensions as u64;");
    } else {
        let _ = writeln!(out, "        let mut preamble: u64 = 0;");
    }
    for &m_idx in opt_root_offsets {
        let fname = &field_names[m_idx];
        let _ = writeln!(
            out,
            "        preamble = (preamble << 1) | (self.{fname}.is_some() as u64);"
        );
    }
}

// ===========================================================================
// 2C: UPER Unrolled Encode Local Register Bit-Accumulator (`(__w, __n)`)
// ===========================================================================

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
    // 1. Initialize header bits into `__w` (and `__n` when runtime-variable).
    let init_w = match plan.hdr {
        UperSeqHdrKind::None => "0".to_owned(),
        UperSeqHdrKind::ExtOnly => {
            if s.ext_items.is_empty() {
                "0".to_owned()
            } else {
                emit_ext_presence_binding(out, s, field_names);
                "has_extensions as u64".to_owned()
            }
        }
        UperSeqHdrKind::PreambleOnly(_) => {
            emit_u64_preamble_binding(out, s, field_names, opt_root_offsets, false);
            "preamble".to_owned()
        }
        UperSeqHdrKind::Fused(_) => {
            emit_u64_preamble_binding(out, s, field_names, opt_root_offsets, true);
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
        match item {
            EncodePackItem::FusedWindow { seg_idx, width } => {
                let SeqRootSegment::FusedBitWindow(run) = &segments[*seg_idx] else {
                    unreachable!();
                };
                let shift = 64 - width;
                let _ = writeln!(out, "{item_indent}{{");
                let _ = writeln!(out, "{item_indent}    let mut __win: u64 = 0;");
                for f in &run.fields {
                    let fname = &field_names[f.member_offset];
                    emit_fused_field_encode(out, ctx, &format!("self.{fname}"), f, 0);
                }
                let _ = writeln!(
                    out,
                    "{item_indent}    __w = (__w << {width}) | (__win >> {shift});"
                );
                if plan.dynamic_n {
                    let _ = writeln!(out, "{item_indent}    __n += {width};");
                }
                let _ = writeln!(out, "{item_indent}}}");
            }
            EncodePackItem::Bool { m_idx, is_opt } => {
                let fname = &field_names[*m_idx];
                if *is_opt {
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
                let fname = &field_names[*m_idx];
                if *is_opt {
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
                let fname = &field_names[*m_idx];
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
                if *is_opt {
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
                let fname = &field_names[*m_idx];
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
                if *is_opt {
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
                let fname = &field_names[*m_idx];
                let mask = (1u64 << bits) - 1;
                if *is_opt {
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
            EncodePackItem::NestedLeaf {
                m_idx,
                is_opt,
                leaf,
            } => {
                let fname = &field_names[*m_idx];
                if *is_opt {
                    let _ = writeln!(out, "{item_indent}if let Some(v) = self.{fname}.as_ref() {{");
                    let inner_ind = format!("{item_indent}    ");
                    emit_nested_leaf_encode(
                        out,
                        ctx,
                        "v",
                        leaf,
                        "__w",
                        "__n",
                        plan.dynamic_n,
                        "write_bits",
                        &inner_ind,
                        0,
                    );
                    let _ = writeln!(out, "{item_indent}}}");
                } else {
                    let _ = writeln!(out, "{item_indent}{{");
                    let inner_ind = format!("{item_indent}    ");
                    emit_nested_leaf_encode(
                        out,
                        ctx,
                        &format!("&self.{fname}"),
                        leaf,
                        "__w",
                        "__n",
                        plan.dynamic_n,
                        "write_bits",
                        &inner_ind,
                        0,
                    );
                    let _ = writeln!(out, "{item_indent}}}");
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
        let reg_win_seed = if !tail.is_static_cap
            && ctx.rule() == CodegenRule::Uper
            && matches!(
                ctx.decisions().seq_of_decision(ctx.ir(), tail.concrete_tid),
                SeqOfDecision::Standard
            )
            && let Some(LogicalType::SeqOf(so)) = ctx.model().logical_type(tail.concrete_tid)
            && so.elem_storage == EdgeStorage::Inline
            && let Some(info) = ctx
                .decisions()
                .decision(so.elem_concrete)
                .and_then(|d| d.struct_plan())
                .and_then(|sp| sp.emit_reg_window_methods)
            && plan.max_total_bits <= 63 - info.max_bits
        {
            Some((so.elem_concrete, info.max_bits))
        } else {
            None
        };
        if let Some((elem_concrete, max_b)) = reg_win_seed {
            let elem_name = ctx.names().type_name(elem_concrete);
            let n_expr = if plan.dynamic_n {
                let _ = writeln!(out, "            __n += {};", tail.len_bits);
                "__n".to_owned()
            } else {
                format!("{}", plan.max_total_bits)
            };
            let _ = writeln!(
                out,
                "            encode_reg_window_struct_slice::<_, {max_b}, _>(writer, predictor, __sl, __w, {n_expr}, {elem_name}::__encode_reg_window)?;"
            );
        } else {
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
        }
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
        match *item {
            DecodePrefixItem::ZeroBitOpt { m_idx, kind } => {
                let fname = &field_names[m_idx];
                let pres = opt_pres_cond(opt_count, opt_pos_map, m_idx);
                emit_zero_bit_opt_write(out, "dst", fname, &pres, kind, "        ");
            }
            DecodePrefixItem::UnitVal { m_idx, kind } => {
                let fname = &field_names[m_idx];
                let expr = render_zero_bit_val(ctx, kind);
                let _ = writeln!(
                    out,
                    "        /* SAFETY: `dst` is aligned and writable for `Self`. */ unsafe {{ core::ptr::addr_of_mut!((*dst).{fname}).write({expr}); }}"
                );
            }
            DecodePrefixItem::FusedWindow { seg_idx, bit_off } => {
                let SeqRootSegment::FusedBitWindow(run) = &segments[seg_idx] else {
                    unreachable!();
                };
                let lshift = 64 - pb + bit_off;
                let _ = writeln!(out, "        let __win: u64 = __pf << {lshift};");
                for f in &run.fields {
                    let fname = &field_names[f.member_offset];
                    let _ = write!(
                        out,
                        "        /* SAFETY: `dst` is aligned and writable for `Self`. */ unsafe {{ core::ptr::addr_of_mut!((*dst).{fname}).write("
                    );
                    emit_fused_decode_value(out, ctx, f, 0, "        ");
                    let _ = writeln!(out, "); }}");
                }
            }
            DecodePrefixItem::Bool { m_idx, bit_off } => {
                let fname = &field_names[m_idx];
                let raw = extract_pf_expr(pb, bit_off, 1);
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
                let fname = &field_names[m_idx];
                let raw = extract_pf_expr(pb, bit_off, bits);
                let scalar = bit_string_scalar(bits);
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
                let fname = &field_names[m_idx];
                let raw = extract_pf_expr(pb, bit_off, bits);
                let scalar_str = scalar.as_str();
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
                    "            let __val = (({lb}i64 as i128) + (__v as i128)) as {scalar_str};"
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
                let fname = &field_names[m_idx];
                let raw = extract_pf_expr(pb, bit_off, bits);
                let ename = ctx.names().type_name(concrete_tid);
                let _ = writeln!(out, "        {{");
                let _ = writeln!(out, "            let __raw = {raw};");
                if root_count < (1usize << bits) {
                    let _ = writeln!(
                        out,
                        "            if __raw >= {root_count} {{ return Err(CodecError::InvalidEnumIndex); }}"
                    );
                }
                let _ = writeln!(
                    out,
                    "            /* SAFETY: `{ename}` is `#[repr(u8)]` with contiguous unit variants `0..{root_count}` (RFC 2195), and `__raw < {root_count}`. */ unsafe {{ core::ptr::addr_of_mut!((*dst).{fname}).cast::<u8>().write(__raw as u8); }}"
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
