//! Pure Phase 4 renderer for **2E** UPER single-refill register-window decoding, bounded
//! [`NestedLeafPlan`] encode/decode expansion, [`ColdOptOutlinePlan`] cold helper outlining,
//! and loop-level `__decode_reg_window` / `__encode_reg_window` element methods.
//!
//! Contains zero planning heuristics and zero raw IR queries — strictly renders verified Phase 2
//! plans produced by [`crate::codegen::decide::seq_window`] and [`crate::codegen::decide::seq_opt`].

use std::collections::BTreeMap;
use std::fmt::Write as _;

use crate::codegen::decide::{
    ColdOptOutlinePlan, ContainerStep, EncodePackItem, NestedLeafPlan, RegWindowContainerPlan,
    RegWindowItem, SeqOfDecision, SeqRootSegment, UperDecodeWindowPlan, UperEncodePackPlan,
    UperSeqHdrKind,
};
use crate::codegen::ir_view::bit_string_scalar;
use crate::codegen::model::{EdgeStorage, LogicalType, OptionalRepr, StructModel};
use crate::codegen::profile::CodegenRule;
use crate::codegen::rust_common::emit_seq_opt::{
    emit_ext_presence_binding, emit_opt_write_none_stmt, emit_u64_preamble_accumulate,
    emit_u64_preamble_binding, emit_zero_bit_opt_batch_writes, emit_zero_bit_opt_write,
    opt_pres_cond, render_zero_bit_val,
};
use crate::codegen::rust_common::{
    SharedEmitHooks, emit_fused_decode_value, emit_fused_field_encode, rust_type_expr,
};

// ===========================================================================
// 1. Bounded Nested-Leaf Encode Packing (shared by 2C and __encode_reg_window)
// ===========================================================================

/// Recursively packs a verified [`NestedLeafPlan`] at `val_expr` (a reference `&Child`) into
/// caller-owned bit accumulator `(w_var, n_var)`.
#[allow(clippy::too_many_arguments)]
pub(super) fn emit_nested_leaf_encode(
    out: &mut String,
    ctx: &impl SharedEmitHooks,
    val_expr: &str,
    leaf: &NestedLeafPlan,
    w_var: &str,
    n_var: &str,
    dynamic_n: bool,
    flush_fn: &str,
    indent: &str,
    depth: usize,
) {
    let Some(LogicalType::Struct(cs)) = ctx.model().logical_type(leaf.concrete_tid) else {
        unreachable!("NestedLeafPlan concrete_tid must be a LogicalType::Struct");
    };
    let cfields = &ctx.names().field_names[&leaf.concrete_tid];
    let p_var = format!("__lp{depth}");

    if leaf.opt_count > 0 {
        let _ = writeln!(out, "{indent}let mut {p_var}: u64 = 0;");
        let opt_offsets: Vec<usize> = cs
            .root_fields
            .iter()
            .filter(|f| f.has_preamble_bit)
            .map(|f| f.member_offset)
            .collect();
        emit_u64_preamble_accumulate(out, cs, val_expr, cfields, &opt_offsets, &p_var, indent);
        let _ = writeln!(
            out,
            "{indent}{w_var} = ({w_var} << {}) | {p_var};",
            leaf.opt_count
        );
        if dynamic_n {
            let _ = writeln!(out, "{indent}{n_var} += {};", leaf.opt_count);
        }
    }

    let guard_mask = leaf.all_opt_payload_mask;
    let body_indent = if guard_mask != 0 {
        let _ = writeln!(
            out,
            "{indent}if ({p_var} & 0x{guard_mask:x}u64) != 0 {{"
        );
        format!("{indent}    ")
    } else {
        indent.to_owned()
    };

    for item in &leaf.items {
        emit_reg_window_encode_item(
            out,
            ctx,
            val_expr,
            cfields,
            &[],
            w_var,
            n_var,
            dynamic_n,
            flush_fn,
            item,
            &body_indent,
            depth,
        );
    }

    if guard_mask != 0 {
        let _ = writeln!(out, "{indent}}}");
    }
}

/// Packs one [`RegWindowItem`] from `val_expr` into caller-owned bit accumulator `(w_var, n_var)`.
/// Shared by [`emit_nested_leaf_encode`] and [`emit_uper_encode_container_window`].
#[allow(clippy::too_many_arguments)]
fn emit_reg_window_encode_item(
    out: &mut String,
    ctx: &impl SharedEmitHooks,
    val_expr: &str,
    field_names: &[String],
    segments: &[SeqRootSegment],
    w_var: &str,
    n_var: &str,
    dynamic_n: bool,
    flush_fn: &str,
    item: &RegWindowItem,
    indent: &str,
    depth: usize,
) {
    let v_var = format!("__lv{depth}");
    match item {
        RegWindowItem::ZeroBitOpt { .. } | RegWindowItem::UnitVal { .. } => {}
        RegWindowItem::FusedWindow { seg_idx, width } => {
            let SeqRootSegment::FusedBitWindow(run) = &segments[*seg_idx] else {
                unreachable!();
            };
            let shift = 64 - width;
            let _ = writeln!(out, "{indent}{{");
            let _ = writeln!(out, "{indent}    let mut __win: u64 = 0;");
            for f in &run.fields {
                let fname = &field_names[f.member_offset];
                emit_fused_field_encode(out, ctx, &format!("({val_expr}).{fname}"), f, 0);
            }
            let _ = writeln!(
                out,
                "{indent}    {w_var} = ({w_var} << {width}) | (__win >> {shift});"
            );
            if dynamic_n {
                let _ = writeln!(out, "{indent}    {n_var} += {width};");
            }
            let _ = writeln!(out, "{indent}}}");
        }
        RegWindowItem::Bool { m_idx, is_opt } => {
            let fname = &field_names[*m_idx];
            if *is_opt {
                let _ = writeln!(
                    out,
                    "{indent}if let Some({v_var}) = ({val_expr}).{fname}.as_ref() {{ {w_var} = ({w_var} << 1) | (*{v_var} as u64); {n_var} += 1; }}"
                );
            } else {
                let _ = writeln!(
                    out,
                    "{indent}{w_var} = ({w_var} << 1) | (({val_expr}).{fname} as u64);"
                );
                if dynamic_n {
                    let _ = writeln!(out, "{indent}{n_var} += 1;");
                }
            }
        }
        RegWindowItem::FixedBitString {
            m_idx,
            is_opt,
            bits,
        } => {
            let fname = &field_names[*m_idx];
            let mask = (1u64 << bits) - 1;
            if *is_opt {
                let _ = writeln!(
                    out,
                    "{indent}if let Some({v_var}) = ({val_expr}).{fname}.as_ref() {{ {w_var} = ({w_var} << {bits}) | ((*{v_var} as u64) & 0x{mask:x}u64); {n_var} += {bits}; }}"
                );
            } else {
                let _ = writeln!(
                    out,
                    "{indent}{w_var} = ({w_var} << {bits}) | ((({val_expr}).{fname} as u64) & 0x{mask:x}u64);"
                );
                if dynamic_n {
                    let _ = writeln!(out, "{indent}{n_var} += {bits};");
                }
            }
        }
        RegWindowItem::ConstrainedInt {
            m_idx,
            is_opt,
            lb,
            range,
            bits,
            ..
        } => {
            let fname = &field_names[*m_idx];
            let emit_int = |expr: &str, ind: &str, out: &mut String| {
                let _ = writeln!(out, "{ind}let __v = {expr} as i64;");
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
                let _ = writeln!(out, "{ind}{w_var} = ({w_var} << {bits}) | __off;");
                if dynamic_n {
                    let _ = writeln!(out, "{ind}{n_var} += {bits};");
                }
            };
            if *is_opt {
                let _ = writeln!(
                    out,
                    "{indent}if let Some({v_var}) = ({val_expr}).{fname}.as_ref() {{"
                );
                let ind = format!("{indent}    ");
                emit_int(&format!("*{v_var}"), &ind, out);
                let _ = writeln!(out, "{indent}}}");
            } else {
                let _ = writeln!(out, "{indent}{{");
                let ind = format!("{indent}    ");
                emit_int(&format!("({val_expr}).{fname}"), &ind, out);
                let _ = writeln!(out, "{indent}}}");
            }
        }
        RegWindowItem::NonExtEnum {
            m_idx,
            is_opt,
            bits,
            ..
        } => {
            let fname = &field_names[*m_idx];
            if *is_opt {
                let _ = writeln!(
                    out,
                    "{indent}if let Some({v_var}) = ({val_expr}).{fname}.as_ref() {{ {w_var} = ({w_var} << {bits}) | ((*{v_var} as u32) as u64); {n_var} += {bits}; }}"
                );
            } else {
                let _ = writeln!(
                    out,
                    "{indent}{w_var} = ({w_var} << {bits}) | ((({val_expr}).{fname} as u32) as u64);"
                );
                if dynamic_n {
                    let _ = writeln!(out, "{indent}{n_var} += {bits};");
                }
            }
        }
        RegWindowItem::ExtEnum {
            m_idx,
            is_opt,
            root_bits,
            ..
        } => {
            let fname = &field_names[*m_idx];
            let total_bits = 1 + root_bits;
            let emit_ext = |expr: &str, ind: &str, out: &mut String| {
                let _ = writeln!(out, "{ind}if let Some(__ei) = {expr}.__root_index() {{");
                let _ = writeln!(
                    out,
                    "{ind}    {w_var} = ({w_var} << {total_bits}) | (__ei as u64);"
                );
                let _ = writeln!(out, "{ind}    {n_var} += {total_bits};");
                let _ = writeln!(out, "{ind}}} else {{");
                let _ = writeln!(out, "{ind}    if {n_var} != 0 {{");
                let _ = writeln!(out, "{ind}        writer.{flush_fn}({w_var}, {n_var})?;");
                let _ = writeln!(out, "{ind}        {w_var} = 0;");
                let _ = writeln!(out, "{ind}        {n_var} = 0;");
                let _ = writeln!(out, "{ind}    }}");
                let _ = writeln!(out, "{ind}    {expr}.encode(writer, predictor)?;");
                let _ = writeln!(out, "{ind}}}");
            };
            if *is_opt {
                let _ = writeln!(
                    out,
                    "{indent}if let Some({v_var}) = ({val_expr}).{fname}.as_ref() {{"
                );
                let ind = format!("{indent}    ");
                emit_ext(&v_var, &ind, out);
                let _ = writeln!(out, "{indent}}}");
            } else {
                emit_ext(&format!("({val_expr}).{fname}"), indent, out);
            }
        }
        RegWindowItem::NestedLeaf {
            m_idx,
            is_opt,
            leaf: sub,
        } => {
            let fname = &field_names[*m_idx];
            if *is_opt {
                let _ = writeln!(
                    out,
                    "{indent}if let Some({v_var}) = ({val_expr}).{fname}.as_ref() {{"
                );
                let ind = format!("{indent}    ");
                emit_nested_leaf_encode(
                    out,
                    ctx,
                    &v_var,
                    sub,
                    w_var,
                    n_var,
                    dynamic_n,
                    flush_fn,
                    &ind,
                    depth + 1,
                );
                let _ = writeln!(out, "{indent}}}");
            } else {
                let _ = writeln!(out, "{indent}{{");
                let ind = format!("{indent}    ");
                emit_nested_leaf_encode(
                    out,
                    ctx,
                    &format!("&({val_expr}).{fname}"),
                    sub,
                    w_var,
                    n_var,
                    dynamic_n,
                    flush_fn,
                    &ind,
                    depth + 1,
                );
                let _ = writeln!(out, "{indent}}}");
            }
        }
    }
}

// ===========================================================================
// 2. 2E Register-Window Decode Renderer (inline & __decode_reg_window)
// ===========================================================================

/// Formats an MSB-first bit-presence check against a named `u64` preamble variable.
fn named_opt_pres_cond(
    preamble_var: &str,
    opt_count: usize,
    opt_pos_map: &BTreeMap<usize, usize>,
    m_idx: usize,
) -> String {
    let opt_pos = opt_pos_map[&m_idx];
    let shift = opt_count - 1 - opt_pos;
    format!("(({preamble_var} >> {shift}) & 1) != 0")
}

/// Emits register-window extraction for a single [`RegWindowItem`] writing into `(*dst_expr).{fname}`.
#[allow(clippy::too_many_arguments)]
fn emit_reg_window_decode_item(
    out: &mut String,
    ctx: &impl SharedEmitHooks,
    dst_expr: &str,
    field_names: &[String],
    segments: &[SeqRootSegment],
    preamble_var: &str,
    opt_count: usize,
    opt_pos_map: &BTreeMap<usize, usize>,
    buf_var: &str,
    left_var: &str,
    item: &RegWindowItem,
    indent: &str,
    depth: usize,
) {
    match item {
        RegWindowItem::ZeroBitOpt { m_idx, kind } => {
            let fname = &field_names[*m_idx];
            let pres = named_opt_pres_cond(preamble_var, opt_count, opt_pos_map, *m_idx);
            emit_zero_bit_opt_write(out, dst_expr, fname, &pres, *kind, indent);
        }
        RegWindowItem::UnitVal { m_idx, kind } => {
            let fname = &field_names[*m_idx];
            let expr = render_zero_bit_val(ctx, *kind);
            let _ = writeln!(
                out,
                "{indent}/* SAFETY: `{dst_expr}` is aligned and writable. */ unsafe {{ core::ptr::addr_of_mut!((*{dst_expr}).{fname}).write({expr}); }}"
            );
        }
        RegWindowItem::FusedWindow { seg_idx, width } => {
            let SeqRootSegment::FusedBitWindow(run) = &segments[*seg_idx] else {
                unreachable!();
            };
            let _ = writeln!(out, "{indent}{{");
            let _ = writeln!(out, "{indent}    let __win: u64 = {buf_var};");
            let _ = writeln!(out, "{indent}    {buf_var} <<= {width};");
            let _ = writeln!(out, "{indent}    {left_var} -= {width};");
            let _ = writeln!(
                out,
                "{indent}    if {left_var} < 0 {{ return Err(CodecError::UnexpectedEof); }}"
            );
            let inner_ind = format!("{indent}    ");
            for f in &run.fields {
                let fname = &field_names[f.member_offset];
                let _ = write!(
                    out,
                    "{inner_ind}/* SAFETY: `{dst_expr}` is aligned and writable. */ unsafe {{ core::ptr::addr_of_mut!((*{dst_expr}).{fname}).write("
                );
                emit_fused_decode_value(out, ctx, f, 0, &inner_ind);
                let _ = writeln!(out, "); }}");
            }
            let _ = writeln!(out, "{indent}}}");
        }
        RegWindowItem::Bool { m_idx, is_opt } => {
            let fname = &field_names[*m_idx];
            let emit_body = |target: &str, ind: &str, out: &mut String| {
                let _ = writeln!(out, "{ind}let __v = ({buf_var} as i64) < 0;");
                let _ = writeln!(out, "{ind}{buf_var} <<= 1;");
                let _ = writeln!(out, "{ind}{left_var} -= 1;");
                let _ = writeln!(
                    out,
                    "{ind}/* SAFETY: `{target}` is aligned and writable. */ unsafe {{ ({target}).write(__v); }}"
                );
            };
            emit_opt_or_mand_slot(
                out,
                dst_expr,
                fname,
                *is_opt,
                preamble_var,
                opt_count,
                opt_pos_map,
                *m_idx,
                indent,
                depth,
                emit_body,
            );
        }
        RegWindowItem::FixedBitString {
            m_idx,
            is_opt,
            bits,
        } => {
            let fname = &field_names[*m_idx];
            let scalar = bit_string_scalar(*bits);
            let rshift = 64 - bits;
            let emit_body = |target: &str, ind: &str, out: &mut String| {
                let _ = writeln!(out, "{ind}let __v = ({buf_var} >> {rshift}) as {scalar};");
                let _ = writeln!(out, "{ind}{buf_var} <<= {bits};");
                let _ = writeln!(out, "{ind}{left_var} -= {bits};");
                let _ = writeln!(
                    out,
                    "{ind}/* SAFETY: `{target}` is aligned and writable. */ unsafe {{ ({target}).write(__v); }}"
                );
            };
            emit_opt_or_mand_slot(
                out,
                dst_expr,
                fname,
                *is_opt,
                preamble_var,
                opt_count,
                opt_pos_map,
                *m_idx,
                indent,
                depth,
                emit_body,
            );
        }
        RegWindowItem::ConstrainedInt {
            m_idx,
            is_opt,
            lb,
            range,
            bits,
            scalar,
        } => {
            let fname = &field_names[*m_idx];
            let scalar_str = scalar.as_str();
            let rshift = 64 - bits;
            let non_pow2 = (range & (range - 1)) != 0;
            let emit_body = |target: &str, ind: &str, out: &mut String| {
                let _ = writeln!(out, "{ind}let __raw = {buf_var} >> {rshift};");
                let _ = writeln!(out, "{ind}{buf_var} <<= {bits};");
                let _ = writeln!(out, "{ind}{left_var} -= {bits};");
                if non_pow2 {
                    let _ = writeln!(
                        out,
                        "{ind}if __raw >= {range} {{ return Err(if {left_var} < 0 {{ CodecError::UnexpectedEof }} else {{ CodecError::InvalidConstraint }}); }}"
                    );
                }
                let _ = writeln!(
                    out,
                    "{ind}let __val = (({lb}i64 as i128) + (__raw as i128)) as {scalar_str};"
                );
                let _ = writeln!(
                    out,
                    "{ind}/* SAFETY: `{target}` is aligned and writable. */ unsafe {{ ({target}).write(__val); }}"
                );
            };
            emit_opt_or_mand_slot(
                out,
                dst_expr,
                fname,
                *is_opt,
                preamble_var,
                opt_count,
                opt_pos_map,
                *m_idx,
                indent,
                depth,
                emit_body,
            );
        }
        RegWindowItem::NonExtEnum {
            m_idx,
            concrete_tid,
            is_opt,
            bits,
            root_count,
        } => {
            let fname = &field_names[*m_idx];
            let ename = ctx.names().type_name(*concrete_tid);
            let rshift = 64 - bits;
            let emit_body = |target: &str, ind: &str, out: &mut String| {
                let _ = writeln!(out, "{ind}let __raw = {buf_var} >> {rshift};");
                let _ = writeln!(out, "{ind}{buf_var} <<= {bits};");
                let _ = writeln!(out, "{ind}{left_var} -= {bits};");
                if *root_count < (1usize << bits) {
                    let _ = writeln!(
                        out,
                        "{ind}if __raw >= {root_count} {{ return Err(if {left_var} < 0 {{ CodecError::UnexpectedEof }} else {{ CodecError::InvalidEnumIndex }}); }}"
                    );
                }
                let _ = writeln!(
                    out,
                    "{ind}/* SAFETY: `{ename}` is `#[repr(u8)]` with contiguous unit variants `0..{root_count}` (RFC 2195), and `__raw < {root_count}`. */ unsafe {{ ({target}).cast::<u8>().write(__raw as u8); }}"
                );
            };
            emit_opt_or_mand_slot(
                out,
                dst_expr,
                fname,
                *is_opt,
                preamble_var,
                opt_count,
                opt_pos_map,
                *m_idx,
                indent,
                depth,
                emit_body,
            );
        }
        RegWindowItem::ExtEnum {
            m_idx,
            concrete_tid,
            is_opt,
            root_bits,
            root_count,
            fast_ext_enum,
        } => {
            let fname = &field_names[*m_idx];
            let ename = ctx.names().type_name(*concrete_tid);
            let variants = &ctx.names().enum_variants[concrete_tid];
            let rshift = 64 - root_bits;
            let emit_body = |target: &str, ind: &str, out: &mut String| {
                let _ = writeln!(out, "{ind}let __is_ext = ({buf_var} as i64) < 0;");
                let _ = writeln!(out, "{ind}{buf_var} <<= 1;");
                let _ = writeln!(out, "{ind}{left_var} -= 1;");
                let _ = writeln!(out, "{ind}if !__is_ext {{");
                let _ = writeln!(out, "{ind}    let __r = {buf_var} >> {rshift};");
                let _ = writeln!(out, "{ind}    {buf_var} <<= {root_bits};");
                let _ = writeln!(out, "{ind}    {left_var} -= {root_bits};");
                if *fast_ext_enum {
                    if *root_count < (1usize << root_bits) {
                        let _ = writeln!(
                            out,
                            "{ind}    if __r >= {root_count} {{ return Err(if {left_var} < 0 {{ CodecError::UnexpectedEof }} else {{ CodecError::InvalidEnumIndex }}); }}"
                        );
                    }
                    let _ = writeln!(
                        out,
                        "{ind}    /* SAFETY: `{ename}` is `#[repr(C, u16)]` with unit root variants `0..{root_count}` at byte offset 0 (RFC 2195), and `__r < {root_count}`. */ unsafe {{ ({target}).cast::<u16>().write(__r as u16); }}"
                    );
                } else {
                    let _ = writeln!(out, "{ind}    let __v = match __r {{");
                    for (i, vname) in variants.iter().take(*root_count).enumerate() {
                        let _ = writeln!(out, "{ind}        {i} => {ename}::{vname},");
                    }
                    let _ = writeln!(
                        out,
                        "{ind}        _ => return Err(if {left_var} < 0 {{ CodecError::UnexpectedEof }} else {{ CodecError::InvalidEnumIndex }}),"
                    );
                    let _ = writeln!(out, "{ind}    }};");
                    let _ = writeln!(
                        out,
                        "{ind}    /* SAFETY: `{target}` is aligned and writable. */ unsafe {{ ({target}).write(__v); }}"
                    );
                }
                let _ = writeln!(out, "{ind}}} else {{");
                let _ = writeln!(
                    out,
                    "{ind}    if {left_var} < 0 {{ return Err(CodecError::UnexpectedEof); }}"
                );
                let _ = writeln!(
                    out,
                    "{ind}    reader.commit_window({buf_var}, {left_var} as u32);"
                );
                let _ = writeln!(
                    out,
                    "{ind}    let __v = {ename}::__decode_ext_cold(reader)?;"
                );
                let _ = writeln!(
                    out,
                    "{ind}    /* SAFETY: `{target}` is aligned and writable. */ unsafe {{ ({target}).write(__v); }}"
                );
                let _ = writeln!(out, "{ind}    reader.refill_for_window(56);");
                let _ = writeln!(out, "{ind}    let (__rb, __rl) = reader.snapshot_window();");
                let _ = writeln!(out, "{ind}    {buf_var} = __rb;");
                let _ = writeln!(out, "{ind}    {left_var} = __rl as i32;");
                let _ = writeln!(out, "{ind}}}");
            };
            emit_opt_or_mand_slot(
                out,
                dst_expr,
                fname,
                *is_opt,
                preamble_var,
                opt_count,
                opt_pos_map,
                *m_idx,
                indent,
                depth,
                emit_body,
            );
        }
        RegWindowItem::NestedLeaf {
            m_idx,
            is_opt,
            leaf,
        } => {
            let fname = &field_names[*m_idx];
            let emit_body = |target: &str, ind: &str, out: &mut String| {
                emit_nested_leaf_decode(out, ctx, target, leaf, buf_var, left_var, ind, depth + 1);
            };
            emit_opt_or_mand_slot(
                out,
                dst_expr,
                fname,
                *is_opt,
                preamble_var,
                opt_count,
                opt_pos_map,
                *m_idx,
                indent,
                depth,
                emit_body,
            );
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn emit_opt_or_mand_slot<F>(
    out: &mut String,
    dst_expr: &str,
    fname: &str,
    is_opt: bool,
    preamble_var: &str,
    opt_count: usize,
    opt_pos_map: &BTreeMap<usize, usize>,
    m_idx: usize,
    indent: &str,
    depth: usize,
    emit_body: F,
) where
    F: FnOnce(&str, &str, &mut String),
{
    let slot_var = format!("__slot{depth}");
    let val_var = format!("__vp{depth}");
    let _ = writeln!(out, "{indent}{{");
    let _ = writeln!(
        out,
        "{indent}    let {slot_var} = unsafe {{ core::ptr::addr_of_mut!((*{dst_expr}).{fname}) }};"
    );
    if is_opt {
        let pres = named_opt_pres_cond(preamble_var, opt_count, opt_pos_map, m_idx);
        let _ = writeln!(out, "{indent}    if {pres} {{");
        let _ = writeln!(
            out,
            "{indent}        let {val_var} = unsafe {{ AsnOpt::some_payload_ptr({slot_var}) }};"
        );
        let inner = format!("{indent}        ");
        emit_body(&val_var, &inner, out);
        let _ = writeln!(
            out,
            "{indent}        unsafe {{ AsnOpt::mark_some_at({slot_var}); }}"
        );
        let _ = writeln!(out, "{indent}    }} else {{");
        let _ = writeln!(
            out,
            "{indent}        unsafe {{ AsnOpt::write_none_at({slot_var}); }}"
        );
        let _ = writeln!(out, "{indent}    }}");
    } else {
        let inner = format!("{indent}    ");
        emit_body(&slot_var, &inner, out);
    }
    let _ = writeln!(out, "{indent}}}");
}

#[allow(clippy::too_many_arguments)]
fn emit_nested_leaf_decode(
    out: &mut String,
    ctx: &impl SharedEmitHooks,
    dst_expr: &str,
    leaf: &NestedLeafPlan,
    buf_var: &str,
    left_var: &str,
    indent: &str,
    depth: usize,
) {
    let Some(LogicalType::Struct(cs)) = ctx.model().logical_type(leaf.concrete_tid) else {
        unreachable!("NestedLeafPlan concrete_tid must be a LogicalType::Struct");
    };
    let cfields = &ctx.names().field_names[&leaf.concrete_tid];
    let mut c_opt_map = BTreeMap::new();
    let mut opt_pos = 0usize;
    for f in &cs.root_fields {
        if f.has_preamble_bit {
            c_opt_map.insert(f.member_offset, opt_pos);
            opt_pos += 1;
        }
    }
    let p_var = format!("__lp{depth}");
    if leaf.opt_count > 0 {
        let rshift = 64 - leaf.opt_count;
        let _ = writeln!(out, "{indent}let {p_var}: u64 = {buf_var} >> {rshift};");
        let _ = writeln!(out, "{indent}{buf_var} <<= {};", leaf.opt_count);
        let _ = writeln!(out, "{indent}{left_var} -= {};", leaf.opt_count);
    }

    // Emit 2A zero-bit fields first when all-opt fast-skip is active.
    if leaf.all_opt_payload_mask != 0 {
        let mut zb_items = Vec::new();
        for item in &leaf.items {
            if let RegWindowItem::ZeroBitOpt { m_idx, kind } = *item {
                zb_items.push((m_idx, kind));
            } else if item.is_zero_bit() {
                emit_reg_window_decode_item(
                    out,
                    ctx,
                    dst_expr,
                    cfields,
                    &[],
                    &p_var,
                    leaf.opt_count as usize,
                    &c_opt_map,
                    buf_var,
                    left_var,
                    item,
                    indent,
                    depth,
                );
            }
        }
        emit_zero_bit_opt_batch_writes(
            out,
            dst_expr,
            cfields,
            &p_var,
            leaf.opt_count as usize,
            &c_opt_map,
            &zb_items,
            indent,
        );
        let _ = writeln!(
            out,
            "{indent}if ({p_var} & 0x{:x}u64) == 0 {{",
            leaf.all_opt_payload_mask
        );
        let _ = writeln!(out, "{indent}    unsafe {{");
        let none_ind = format!("{indent}        ");
        for item in &leaf.items {
            if !item.is_zero_bit()
                && let Some(m_idx) = item.member_offset()
            {
                let fname = &cfields[m_idx];
                emit_opt_write_none_stmt(
                    out,
                    cs.root_fields[m_idx].opt_repr,
                    dst_expr,
                    fname,
                    &none_ind,
                );
            }
        }
        let _ = writeln!(out, "{indent}    }}");
        let _ = writeln!(out, "{indent}}} else {{");
        let inner = format!("{indent}    ");
        for item in &leaf.items {
            if !item.is_zero_bit() {
                emit_reg_window_decode_item(
                    out,
                    ctx,
                    dst_expr,
                    cfields,
                    &[],
                    &p_var,
                    leaf.opt_count as usize,
                    &c_opt_map,
                    buf_var,
                    left_var,
                    item,
                    &inner,
                    depth,
                );
            }
        }
        let _ = writeln!(out, "{indent}}}");
    } else {
        emit_reg_window_decode_items(
            out,
            ctx,
            dst_expr,
            cfields,
            &[],
            &p_var,
            leaf.opt_count as usize,
            &c_opt_map,
            buf_var,
            left_var,
            &leaf.items,
            indent,
            depth,
        );
    }
}

/// Emits a sequence of [`RegWindowItem`] decodes, batching any contiguous run of
/// [`RegWindowItem::ZeroBitOpt`] items through [`emit_zero_bit_opt_batch_writes`] so 4/6/8-flag
/// runs lower to single-instruction SWAR `unpack_flag_run_{4,6,8}` writes even when 2B fast-skip
/// is inactive (e.g. `BandParameters-v1530` with 6 flags + 1 cold tail).
#[allow(clippy::too_many_arguments)]
fn emit_reg_window_decode_items(
    out: &mut String,
    ctx: &impl SharedEmitHooks,
    dst_expr: &str,
    field_names: &[String],
    segments: &[SeqRootSegment],
    preamble_var: &str,
    opt_count: usize,
    opt_pos_map: &BTreeMap<usize, usize>,
    buf_var: &str,
    left_var: &str,
    items: &[RegWindowItem],
    indent: &str,
    depth: usize,
) {
    let mut i = 0usize;
    while i < items.len() {
        if matches!(items[i], RegWindowItem::ZeroBitOpt { .. }) {
            let mut zb_run = Vec::new();
            while i < items.len() {
                if let RegWindowItem::ZeroBitOpt { m_idx, kind } = items[i] {
                    zb_run.push((m_idx, kind));
                    i += 1;
                } else {
                    break;
                }
            }
            emit_zero_bit_opt_batch_writes(
                out,
                dst_expr,
                field_names,
                preamble_var,
                opt_count,
                opt_pos_map,
                &zb_run,
                indent,
            );
        } else {
            emit_reg_window_decode_item(
                out,
                ctx,
                dst_expr,
                field_names,
                segments,
                preamble_var,
                opt_count,
                opt_pos_map,
                buf_var,
                left_var,
                &items[i],
                indent,
                depth,
            );
            i += 1;
        }
    }
}

/// Emits the body of a **2E** [`UperDecodeWindowPlan`] given active register variables
/// `(buf_var, left_var)`.
///
/// When `standalone_prefix` is `true`, surrounds the window with `reader.refill_for_window(max)`,
/// `snapshot_window`, EOF check, and `commit_window`, plus any trailing `SeqOfLen` body.
/// When `standalone_prefix` is `false` (inside `__decode_reg_window`), operates directly on the
/// caller's `(*__buf, *__left)` registers and emits the cold-opt tail guard inline.
#[allow(clippy::too_many_arguments)]
pub(super) fn emit_uper_decode_window(
    out: &mut String,
    ctx: &impl SharedEmitHooks,
    s: &StructModel,
    segments: &[SeqRootSegment],
    field_names: &[String],
    opt_pos_map: &BTreeMap<usize, usize>,
    plan: &UperDecodeWindowPlan,
    cold_opt: Option<&ColdOptOutlinePlan>,
    buf_var: &str,
    left_var: &str,
    standalone_prefix: bool,
) {
    let opt_count = s.opt_root_count;

    if standalone_prefix {
        let _ = writeln!(
            out,
            "        reader.refill_for_window({});",
            plan.max_bits
        );
        let _ = writeln!(
            out,
            "        let (mut {buf_var}, __left_u) = reader.snapshot_window();"
        );
        let _ = writeln!(out, "        let mut {left_var}: i32 = __left_u as i32;");
    }

    // 1. Extract header bits (`has_extensions` and/or `preamble`) from top of `buf_var`.
    match plan.hdr {
        UperSeqHdrKind::None => {}
        UperSeqHdrKind::ExtOnly => {
            let _ = writeln!(out, "        let has_extensions = ({buf_var} as i64) < 0;");
            let _ = writeln!(out, "        {buf_var} <<= 1;");
            let _ = writeln!(out, "        {left_var} -= 1;");
        }
        UperSeqHdrKind::PreambleOnly(hb) => {
            let rshift = 64 - hb;
            let _ = writeln!(out, "        let preamble: u64 = {buf_var} >> {rshift};");
            let _ = writeln!(out, "        {buf_var} <<= {hb};");
            let _ = writeln!(out, "        {left_var} -= {hb};");
        }
        UperSeqHdrKind::Fused(hb) => {
            let rshift = 64 - hb;
            let _ = writeln!(out, "        let __hdr: u64 = {buf_var} >> {rshift};");
            let _ = writeln!(out, "        {buf_var} <<= {hb};");
            let _ = writeln!(out, "        {left_var} -= {hb};");
            let _ = writeln!(
                out,
                "        let has_extensions = (__hdr >> {opt_count}) != 0;"
            );
            let _ = writeln!(out, "        let preamble: u64 = __hdr;");
        }
    }

    // 2. Extract window items (with 2B fast-skip guard when >= 2 optional payload items).
    let use_fast_skip = plan.prefix_payload_mask.count_ones() >= 2;
    if use_fast_skip {
        let mut zb_items = Vec::new();
        for item in &plan.items {
            if let RegWindowItem::ZeroBitOpt { m_idx, kind } = *item {
                zb_items.push((m_idx, kind));
            } else if item.is_zero_bit() {
                emit_reg_window_decode_item(
                    out,
                    ctx,
                    "dst",
                    field_names,
                    segments,
                    "preamble",
                    opt_count,
                    opt_pos_map,
                    buf_var,
                    left_var,
                    item,
                    "        ",
                    0,
                );
            }
        }
        emit_zero_bit_opt_batch_writes(
            out,
            "dst",
            field_names,
            "preamble",
            opt_count,
            opt_pos_map,
            &zb_items,
            "        ",
        );
        let _ = writeln!(
            out,
            "        if (preamble & 0x{:x}u64) == 0 {{",
            plan.prefix_payload_mask
        );
        let _ = writeln!(out, "            unsafe {{");
        for item in &plan.items {
            if !item.is_zero_bit()
                && let Some(m_idx) = item.member_offset()
            {
                let fname = &field_names[m_idx];
                emit_opt_write_none_stmt(
                    out,
                    s.root_fields[m_idx].opt_repr,
                    "dst",
                    fname,
                    "                ",
                );
            }
        }
        let _ = writeln!(out, "            }}");
        let _ = writeln!(out, "        }} else {{");
        for item in &plan.items {
            if !item.is_zero_bit() {
                emit_reg_window_decode_item(
                    out,
                    ctx,
                    "dst",
                    field_names,
                    segments,
                    "preamble",
                    opt_count,
                    opt_pos_map,
                    buf_var,
                    left_var,
                    item,
                    "            ",
                    0,
                );
            }
        }
        let _ = writeln!(out, "        }}");
    } else {
        emit_reg_window_decode_items(
            out,
            ctx,
            "dst",
            field_names,
            segments,
            "preamble",
            opt_count,
            opt_pos_map,
            buf_var,
            left_var,
            &plan.items,
            "        ",
            0,
        );
    }

    // 3. Emit trailing SeqOfLen (standalone prefix mode only) or commit window.
    if let Some(tail) = &plan.tail_seq_of {
        debug_assert!(standalone_prefix);
        let fname = &field_names[tail.m_idx];
        let rshift = 64 - tail.len_bits;
        let _ = writeln!(out, "        let __raw_len = {buf_var} >> {rshift};");
        let _ = writeln!(out, "        {buf_var} <<= {};", tail.len_bits);
        let _ = writeln!(out, "        {left_var} -= {};", tail.len_bits);

        let reg_win_tail = if ctx.rule() == CodegenRule::Uper
            && matches!(
                ctx.decisions().seq_of_decision(ctx.ir(), tail.concrete_tid),
                SeqOfDecision::Standard
            )
            && let Some(LogicalType::SeqOf(so)) = ctx.model().logical_type(tail.concrete_tid)
            && so.static_cap == 0
            && so.elem_storage == EdgeStorage::Inline
            && let Some(info) = ctx
                .decisions()
                .decision(so.elem_concrete)
                .and_then(|d| d.struct_plan())
                .and_then(|sp| sp.emit_reg_window_methods)
        {
            Some((so.elem_tid, so.elem_concrete, info))
        } else {
            None
        };

        if let Some((elem_tid, elem_concrete, info)) = reg_win_tail {
            if (tail.len_range & (tail.len_range - 1)) != 0 {
                let _ = writeln!(
                    out,
                    "        if __raw_len >= {} {{ return Err(if {left_var} < 0 {{ CodecError::UnexpectedEof }} else {{ CodecError::InvalidConstraint }}); }}",
                    tail.len_range
                );
            }
            let _ = writeln!(
                out,
                "        let __cnt = {}usize + (__raw_len as usize);",
                tail.lb
            );
            let elem_ty = rust_type_expr(ctx.ir(), ctx.model(), ctx.names(), elem_tid, false, "'a");
            let elem_name = ctx.names().type_name(elem_concrete);
            let _ = writeln!(
                out,
                "        let __v = /* SAFETY: `{elem_name}::__decode_reg_window` initializes every slot on `Ok(())`. */ unsafe {{ decode_reg_window_struct_slice_in_window::<{elem_ty}, {}, {}, _>(reader, arena, __cnt, &mut {buf_var}, &mut {left_var}, |r, a, s, b, l| {elem_name}::__decode_reg_window(r, a, s, b, l))? }};",
                info.max_bits, info.min_bits
            );
            let _ = writeln!(
                out,
                "        /* SAFETY: `dst` is aligned and writable. */ unsafe {{ core::ptr::addr_of_mut!((*dst).{fname}).write(__v); }}"
            );
            let _ = writeln!(
                out,
                "        if {left_var} < 0 {{ return Err(CodecError::UnexpectedEof); }}"
            );
            let _ = writeln!(
                out,
                "        reader.commit_window({buf_var}, {left_var} as u32);"
            );
        } else {
            let _ = writeln!(
                out,
                "        if {left_var} < 0 {{ return Err(CodecError::UnexpectedEof); }}"
            );
            let _ = writeln!(
                out,
                "        reader.commit_window({buf_var}, {left_var} as u32);"
            );
            if (tail.len_range & (tail.len_range - 1)) != 0 {
                let _ = writeln!(
                    out,
                    "        if __raw_len >= {} {{ return Err(CodecError::InvalidConstraint); }}",
                    tail.len_range
                );
            }
            let _ = writeln!(
                out,
                "        let __cnt = {}usize + (__raw_len as usize);",
                tail.lb
            );
            let _ = writeln!(
                out,
                "        let __slot = unsafe {{ core::ptr::addr_of_mut!((*dst).{fname}) }};"
            );
            let body_stmt = ctx.emit_decode_seq_of_body_with_len_into_stmt(
                tail.concrete_tid,
                "__cnt",
                "__slot",
                "reader",
                "arena",
            );
            let _ = writeln!(out, "        {body_stmt}");
        }
    } else if standalone_prefix {
        let _ = writeln!(
            out,
            "        if {left_var} < 0 {{ return Err(CodecError::UnexpectedEof); }}"
        );
        let _ = writeln!(
            out,
            "        reader.commit_window({buf_var}, {left_var} as u32);"
        );
    }

    // 4. Emit cold outlined optional tail guard if active.
    if let Some(cold) = cold_opt {
        emit_cold_opt_decode_guard(
            out,
            s,
            field_names,
            cold,
            if standalone_prefix {
                None
            } else {
                Some((buf_var, left_var))
            },
            "        ",
        );
    }
}

/// Emits the fast-absent / cold-helper guard for outlined heavy optional fields during decode.
pub(super) fn emit_cold_opt_decode_guard(
    out: &mut String,
    s: &StructModel,
    field_names: &[String],
    cold: &ColdOptOutlinePlan,
    reg_window_vars: Option<(&str, &str)>,
    indent: &str,
) {
    let _ = writeln!(
        out,
        "{indent}if (preamble & 0x{:x}u64) == 0 {{",
        cold.cold_opt_mask
    );
    let _ = writeln!(out, "{indent}    unsafe {{");
    let none_ind = format!("{indent}        ");
    for &m_idx in &cold.cold_members {
        let fname = &field_names[m_idx];
        emit_opt_write_none_stmt(
            out,
            s.root_fields[m_idx].opt_repr,
            "dst",
            fname,
            &none_ind,
        );
    }
    let _ = writeln!(out, "{indent}    }}");
    let _ = writeln!(out, "{indent}}} else {{");
    if let Some((buf_var, left_var)) = reg_window_vars {
        let _ = writeln!(
            out,
            "{indent}    if {left_var} < 0 {{ return Err(CodecError::UnexpectedEof); }}"
        );
        let _ = writeln!(
            out,
            "{indent}    reader.commit_window({buf_var}, {left_var} as u32);"
        );
        let _ = writeln!(
            out,
            "{indent}    unsafe {{ Self::__decode_cold_opts(reader, arena, dst, preamble)?; }}"
        );
        let _ = writeln!(out, "{indent}    let (__rb, __rl) = reader.snapshot_window();");
        let _ = writeln!(out, "{indent}    {buf_var} = __rb;");
        let _ = writeln!(out, "{indent}    {left_var} = __rl as i32;");
    } else {
        let _ = writeln!(
            out,
            "{indent}    unsafe {{ Self::__decode_cold_opts(reader, arena, dst, preamble)?; }}"
        );
    }
    let _ = writeln!(out, "{indent}}}");
}

// ===========================================================================
// 3. Loop-Level Register-Window Encode Body (`__encode_reg_window`)
// ===========================================================================

/// Emits the body of `__encode_reg_window` operating on local accumulator `(__w: u64, __n: u32)`.
#[allow(clippy::too_many_arguments)]
pub(super) fn emit_uper_encode_reg_window_body(
    out: &mut String,
    ctx: &impl SharedEmitHooks,
    s: &StructModel,
    segments: &[SeqRootSegment],
    field_names: &[String],
    opt_root_offsets: &[usize],
    plan: &UperEncodePackPlan,
    cold_opt: Option<&ColdOptOutlinePlan>,
) {
    // 1. Pack header bits directly onto `(__w, __n)`.
    let hdr_bits = plan.hdr.bits();
    match plan.hdr {
        UperSeqHdrKind::None => {}
        UperSeqHdrKind::ExtOnly => {
            if s.ext_items.is_empty() {
                let _ = writeln!(out, "        __w <<= 1;");
            } else {
                emit_ext_presence_binding(out, s, field_names);
                let _ = writeln!(out, "        __w = (__w << 1) | (has_extensions as u64);");
            }
            let _ = writeln!(out, "        __n += 1;");
        }
        UperSeqHdrKind::PreambleOnly(_) => {
            emit_u64_preamble_binding(out, s, field_names, opt_root_offsets, false);
            let _ = writeln!(out, "        __w = (__w << {hdr_bits}) | preamble;");
            let _ = writeln!(out, "        __n += {hdr_bits};");
        }
        UperSeqHdrKind::Fused(_) => {
            emit_u64_preamble_binding(out, s, field_names, opt_root_offsets, true);
            let _ = writeln!(out, "        __w = (__w << {hdr_bits}) | preamble;");
            let _ = writeln!(out, "        __n += {hdr_bits};");
        }
    }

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

    // 2. Pack each item into `(__w, __n)`.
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
                let _ = writeln!(out, "{item_indent}    __n += {width};");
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
                    let _ = writeln!(out, "{item_indent}__n += 1;");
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
                    let _ = writeln!(out, "{item_indent}__n += {bits};");
                }
            }
            EncodePackItem::ExtEnum {
                m_idx,
                is_opt,
                total_bits,
            } => {
                let fname = &field_names[*m_idx];
                let emit_ext = |val: &str, ind: &str, out: &mut String| {
                    let _ = writeln!(out, "{ind}if let Some(__ei) = {val}.__root_index() {{");
                    let _ = writeln!(
                        out,
                        "{ind}    __w = (__w << {total_bits}) | (__ei as u64);"
                    );
                    let _ = writeln!(out, "{ind}    __n += {total_bits};");
                    let _ = writeln!(out, "{ind}}} else {{");
                    let _ = writeln!(out, "{ind}    if __n != 0 {{");
                    let _ = writeln!(out, "{ind}        writer.write_bits_flush_cold(__w, __n)?;");
                    let _ = writeln!(out, "{ind}        __w = 0;");
                    let _ = writeln!(out, "{ind}        __n = 0;");
                    let _ = writeln!(out, "{ind}    }}");
                    let _ = writeln!(out, "{ind}    {val}.encode(writer, predictor)?;");
                    let _ = writeln!(out, "{ind}}}");
                };
                if *is_opt {
                    let _ = writeln!(out, "{item_indent}if let Some(v) = self.{fname}.as_ref() {{");
                    let ind = format!("{item_indent}    ");
                    emit_ext("v", &ind, out);
                    let _ = writeln!(out, "{item_indent}}}");
                } else {
                    emit_ext(&format!("self.{fname}"), item_indent, out);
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
                    let _ = writeln!(out, "{ind}__n += {bits};");
                };
                if *is_opt {
                    let _ = writeln!(out, "{item_indent}if let Some(v) = self.{fname}.as_ref() {{");
                    let ind = format!("{item_indent}    ");
                    emit_int("*v", &ind, out);
                    let _ = writeln!(out, "{item_indent}}}");
                } else {
                    let _ = writeln!(out, "{item_indent}{{");
                    let ind = format!("{item_indent}    ");
                    emit_int(&format!("self.{fname}"), &ind, out);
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
                    let _ = writeln!(out, "{item_indent}__n += {bits};");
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
                    let ind = format!("{item_indent}    ");
                    emit_nested_leaf_encode(
                        out,
                        ctx,
                        "v",
                        leaf,
                        "__w",
                        "__n",
                        true,
                        "write_bits_flush_cold",
                        &ind,
                        0,
                    );
                    let _ = writeln!(out, "{item_indent}}}");
                } else {
                    let _ = writeln!(out, "{item_indent}{{");
                    let ind = format!("{item_indent}    ");
                    emit_nested_leaf_encode(
                        out,
                        ctx,
                        &format!("&self.{fname}"),
                        leaf,
                        "__w",
                        "__n",
                        true,
                        "write_bits_flush_cold",
                        &ind,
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

    // 3. Flush and dispatch cold outlined optional fields if any are present.
    if let Some(cold) = cold_opt {
        let _ = writeln!(
            out,
            "        if (preamble & 0x{:x}u64) != 0 {{",
            cold.cold_opt_mask
        );
        let _ = writeln!(
            out,
            "            if __n != 0 {{ writer.write_bits_flush_cold(__w, __n)?; __w = 0; __n = 0; }}"
        );
        let _ = writeln!(
            out,
            "            self.__encode_cold_opts(writer, predictor)?;"
        );
        let _ = writeln!(out, "        }}");
    }
}

// ===========================================================================
// 4. Two-Level Register-Window Container Body (`__decode_in_window` / `__encode_in_window`)
// ===========================================================================

/// Emits an inline register-window refill guard ensuring `{left_var} >= min_bits` (or stream EOF),
/// checking `{left_var} < 0` before committing to `reader`.
fn emit_window_refill_check(
    out: &mut String,
    min_bits: u32,
    buf_var: &str,
    left_var: &str,
    indent: &str,
) {
    let _ = writeln!(out, "{indent}if {left_var} < {min_bits} {{");
    let _ = writeln!(
        out,
        "{indent}    if {left_var} < 0 {{ return Err(CodecError::UnexpectedEof); }}"
    );
    let _ = writeln!(
        out,
        "{indent}    reader.commit_window({buf_var}, {left_var} as u32);"
    );
    let _ = writeln!(out, "{indent}    reader.refill_window_slow();");
    let _ = writeln!(out, "{indent}    let (__rb, __rl) = reader.snapshot_window();");
    let _ = writeln!(out, "{indent}    {buf_var} = __rb;");
    let _ = writeln!(out, "{indent}    {left_var} = __rl as i32;");
    let _ = writeln!(out, "{indent}}}");
}

/// Emits an inline bit-accumulator pre-flush guard ensuring `__n <= 63 - step_max_bits`.
fn emit_encode_pre_flush(out: &mut String, step_max_bits: u32, indent: &str) {
    debug_assert!((1..=63).contains(&step_max_bits));
    let flush_at = 63 - step_max_bits;
    let _ = writeln!(out, "{indent}if __n > {flush_at} {{");
    let _ = writeln!(out, "{indent}    writer.write_bits_flush_cold(__w, __n)?;");
    let _ = writeln!(out, "{indent}    __w = 0;");
    let _ = writeln!(out, "{indent}    __n = 0;");
    let _ = writeln!(out, "{indent}}}");
}

/// Emits the body of `__decode_in_window` for a verified [`RegWindowContainerPlan`], reusing
/// caller's live `(buf_var, left_var)` register window across prefix fields, 1–2 hot
/// `SEQUENCE OF <RegWindowStruct>` lists, light fields, and optional cold outlined tail fields.
#[allow(clippy::too_many_arguments)]
pub(super) fn emit_uper_decode_container_window(
    out: &mut String,
    ctx: &impl SharedEmitHooks,
    s: &StructModel,
    segments: &[SeqRootSegment],
    field_names: &[String],
    opt_pos_map: &BTreeMap<usize, usize>,
    plan: &RegWindowContainerPlan,
    buf_var: &str,
    left_var: &str,
) {
    let opt_count = s.opt_root_count;

    // 1. Single upfront refill covering header + prefix items + first hot list's length determinant.
    emit_window_refill_check(out, plan.initial_refill_bits, buf_var, left_var, "        ");

    if plan.opt_count > 0 {
        let rshift = 64 - plan.opt_count;
        let _ = writeln!(out, "        let preamble: u64 = {buf_var} >> {rshift};");
        let _ = writeln!(out, "        {buf_var} <<= {};", plan.opt_count);
        let _ = writeln!(out, "        {left_var} -= {};", plan.opt_count);
    }

    // 2. Optional 2B all-optional fast-skip guard.
    let use_fast_skip = plan.all_opt_payload_mask.count_ones() >= 2;
    let body_ind = if use_fast_skip {
        let mut all_zb = Vec::new();
        for item in &plan.prefix_items {
            if let RegWindowItem::ZeroBitOpt { m_idx, kind } = *item {
                all_zb.push((m_idx, kind));
            }
        }
        for step in &plan.steps {
            if let ContainerStep::LightGroup { items, .. } = step {
                for item in items {
                    if let RegWindowItem::ZeroBitOpt { m_idx, kind } = *item {
                        all_zb.push((m_idx, kind));
                    }
                }
            }
        }
        all_zb.extend_from_slice(&plan.post_cold_zero_bit_opts);
        emit_zero_bit_opt_batch_writes(
            out,
            "dst",
            field_names,
            "preamble",
            opt_count,
            opt_pos_map,
            &all_zb,
            "        ",
        );
        let _ = writeln!(
            out,
            "        if (preamble & 0x{:x}u64) == 0 {{",
            plan.all_opt_payload_mask
        );
        let _ = writeln!(out, "            unsafe {{");
        for f in &s.root_fields {
            if !all_zb.iter().any(|&(m, _)| m == f.member_offset) {
                let fname = &field_names[f.member_offset];
                emit_opt_write_none_stmt(out, f.opt_repr, "dst", fname, "                ");
            }
        }
        let _ = writeln!(out, "            }}");
        let _ = writeln!(out, "        }} else {{");
        "            "
    } else {
        "        "
    };

    // 3. Prefix items before the first hot list.
    if !plan.prefix_items.is_empty() {
        if use_fast_skip {
            let filtered: Vec<RegWindowItem> = plan
                .prefix_items
                .iter()
                .filter(|it| !matches!(it, RegWindowItem::ZeroBitOpt { .. }))
                .cloned()
                .collect();
            if !filtered.is_empty() {
                emit_reg_window_decode_items(
                    out,
                    ctx,
                    "dst",
                    field_names,
                    segments,
                    "preamble",
                    opt_count,
                    opt_pos_map,
                    buf_var,
                    left_var,
                    &filtered,
                    body_ind,
                    0,
                );
            }
        } else {
            emit_reg_window_decode_items(
                out,
                ctx,
                "dst",
                field_names,
                segments,
                "preamble",
                opt_count,
                opt_pos_map,
                buf_var,
                left_var,
                &plan.prefix_items,
                body_ind,
                0,
            );
        }
    }

    // 4. Ordered hot lists & interleaved/trailing light groups.
    for (step_idx, step) in plan.steps.iter().enumerate() {
        match step {
            ContainerStep::HotList(hl) => {
                let f = &s.root_fields[hl.m_idx];
                let fname = &field_names[hl.m_idx];
                let elem_name = ctx.names().type_name(hl.elem_concrete);
                let Some(LogicalType::SeqOf(so)) = ctx.model().logical_type(hl.seq_of_tid) else {
                    unreachable!("ContainerHotList seq_of_tid must be LogicalType::SeqOf");
                };
                let elem_ty =
                    rust_type_expr(ctx.ir(), ctx.model(), ctx.names(), so.elem_tid, false, "'a");

                let emit_list_decode = |ind: &str, out: &mut String| {
                    if step_idx > 0 {
                        emit_window_refill_check(out, hl.len_bits, buf_var, left_var, ind);
                    }
                    let rshift = 64 - hl.len_bits;
                    let _ = writeln!(out, "{ind}let __raw_len = {buf_var} >> {rshift};");
                    let _ = writeln!(out, "{ind}{buf_var} <<= {};", hl.len_bits);
                    let _ = writeln!(out, "{ind}{left_var} -= {};", hl.len_bits);
                    if (hl.len_range & (hl.len_range - 1)) != 0 {
                        let _ = writeln!(
                            out,
                            "{ind}if __raw_len >= {} {{ return Err(if {left_var} < 0 {{ CodecError::UnexpectedEof }} else {{ CodecError::InvalidConstraint }}); }}",
                            hl.len_range
                        );
                    }
                    let _ = writeln!(
                        out,
                        "{ind}let __cnt = {}usize + (__raw_len as usize);",
                        hl.lb
                    );
                    let _ = writeln!(
                        out,
                        "{ind}let __v = /* SAFETY: `{elem_name}::__decode_reg_window` initializes every slot on `Ok(())`. */ unsafe {{ decode_reg_window_struct_slice_in_window::<{elem_ty}, {}, {}, _>(reader, arena, __cnt, &mut {buf_var}, &mut {left_var}, |r, a, s, b, l| {elem_name}::__decode_reg_window(r, a, s, b, l))? }};",
                        hl.elem_info.max_bits, hl.elem_info.min_bits
                    );
                    if !hl.is_opt {
                        let _ = writeln!(
                            out,
                            "{ind}/* SAFETY: `dst` is aligned and writable. */ unsafe {{ core::ptr::addr_of_mut!((*dst).{fname}).write(__v); }}"
                        );
                    } else if f.opt_repr == OptionalRepr::OptSlice {
                        let _ = writeln!(
                            out,
                            "{ind}/* SAFETY: `dst` is aligned and writable. */ unsafe {{ OptSlice::write_some_at(core::ptr::addr_of_mut!((*dst).{fname}), __v); }}"
                        );
                    } else {
                        let _ = writeln!(
                            out,
                            "{ind}/* SAFETY: `dst` is aligned and writable. */ unsafe {{ let __s = core::ptr::addr_of_mut!((*dst).{fname}); AsnOpt::some_payload_ptr(__s).write(__v); AsnOpt::mark_some_at(__s); }}"
                        );
                    }
                };

                if hl.is_opt {
                    let pres = named_opt_pres_cond("preamble", opt_count, opt_pos_map, hl.m_idx);
                    let _ = writeln!(out, "{body_ind}if {pres} {{");
                    let inner_ind = format!("{body_ind}    ");
                    emit_list_decode(&inner_ind, out);
                    let _ = writeln!(out, "{body_ind}}} else {{");
                    let _ = writeln!(out, "{body_ind}    unsafe {{");
                    let none_ind = format!("{body_ind}        ");
                    emit_opt_write_none_stmt(out, f.opt_repr, "dst", fname, &none_ind);
                    let _ = writeln!(out, "{body_ind}    }}");
                    let _ = writeln!(out, "{body_ind}}}");
                } else {
                    let _ = writeln!(out, "{body_ind}{{");
                    let inner_ind = format!("{body_ind}    ");
                    emit_list_decode(&inner_ind, out);
                    let _ = writeln!(out, "{body_ind}}}");
                }
            }
            ContainerStep::LightGroup {
                items, max_bits, ..
            } => {
                if use_fast_skip {
                    let filtered: Vec<RegWindowItem> = items
                        .iter()
                        .filter(|it| !matches!(it, RegWindowItem::ZeroBitOpt { .. }))
                        .cloned()
                        .collect();
                    if !filtered.is_empty() {
                        if *max_bits > 0 {
                            emit_window_refill_check(out, *max_bits, buf_var, left_var, body_ind);
                        }
                        emit_reg_window_decode_items(
                            out,
                            ctx,
                            "dst",
                            field_names,
                            segments,
                            "preamble",
                            opt_count,
                            opt_pos_map,
                            buf_var,
                            left_var,
                            &filtered,
                            body_ind,
                            0,
                        );
                    }
                } else {
                    if *max_bits > 0 {
                        emit_window_refill_check(out, *max_bits, buf_var, left_var, body_ind);
                    }
                    emit_reg_window_decode_items(
                        out,
                        ctx,
                        "dst",
                        field_names,
                        segments,
                        "preamble",
                        opt_count,
                        opt_pos_map,
                        buf_var,
                        left_var,
                        items,
                        body_ind,
                        0,
                    );
                }
            }
        }
    }

    // 5. Any zero-bit optionals following `first_cold_member` (when not already emitted in 2B skip).
    if !use_fast_skip && !plan.post_cold_zero_bit_opts.is_empty() {
        emit_zero_bit_opt_batch_writes(
            out,
            "dst",
            field_names,
            "preamble",
            opt_count,
            opt_pos_map,
            &plan.post_cold_zero_bit_opts,
            body_ind,
        );
    }

    // 6. Cold outlined optional tail fields.
    if let Some(cold) = &plan.cold_opt {
        emit_cold_opt_decode_guard(
            out,
            s,
            field_names,
            cold,
            Some((buf_var, left_var)),
            body_ind,
        );
    }

    if use_fast_skip {
        let _ = writeln!(out, "        }}");
    }
}

/// Emits the body of `__encode_in_window` for a verified [`RegWindowContainerPlan`], reusing
/// caller's live 64-bit accumulator `(__w, __n)` (`0 <= __n <= 63` on entry and exit).
#[allow(clippy::too_many_arguments)]
pub(super) fn emit_uper_encode_container_window(
    out: &mut String,
    ctx: &impl SharedEmitHooks,
    s: &StructModel,
    segments: &[SeqRootSegment],
    field_names: &[String],
    opt_root_offsets: &[usize],
    plan: &RegWindowContainerPlan,
) {
    // 1. Pre-flush so header + prefix items + first hot list's length determinant fit in `<= 63` bits.
    emit_encode_pre_flush(out, plan.initial_refill_bits, "        ");

    if plan.opt_count > 0 {
        emit_u64_preamble_binding(out, s, field_names, opt_root_offsets, false);
        let _ = writeln!(out, "        __w = (__w << {}) | preamble;", plan.opt_count);
        let _ = writeln!(out, "        __n += {};", plan.opt_count);
    }

    // 2. Optional 2B all-optional fast-skip guard.
    let use_fast_skip = plan.all_opt_payload_mask.count_ones() >= 2;
    let body_ind = if use_fast_skip {
        let _ = writeln!(
            out,
            "        if (preamble & 0x{:x}u64) != 0 {{",
            plan.all_opt_payload_mask
        );
        "            "
    } else {
        "        "
    };

    // 3. Prefix items.
    for item in &plan.prefix_items {
        emit_reg_window_encode_item(
            out,
            ctx,
            "self",
            field_names,
            segments,
            "__w",
            "__n",
            true,
            "write_bits_flush_cold",
            item,
            body_ind,
            0,
        );
    }

    // 4. Ordered hot lists & interleaved/trailing light groups.
    for (step_idx, step) in plan.steps.iter().enumerate() {
        match step {
            ContainerStep::HotList(hl) => {
                let f = &s.root_fields[hl.m_idx];
                let fname = &field_names[hl.m_idx];
                let elem_name = ctx.names().type_name(hl.elem_concrete);

                let emit_list_encode = |ind: &str, out: &mut String| {
                    if hl.lb == 0 {
                        let _ = writeln!(
                            out,
                            "{ind}if __sl.len() > {} {{ return Err(CodecError::InvalidConstraint); }}",
                            hl.ub
                        );
                    } else {
                        let _ = writeln!(
                            out,
                            "{ind}if __sl.len() < {} || __sl.len() > {} {{ return Err(CodecError::InvalidConstraint); }}",
                            hl.lb, hl.ub
                        );
                    }
                    if step_idx > 0 {
                        emit_encode_pre_flush(out, hl.len_bits, ind);
                    }
                    if hl.lb == 0 {
                        let _ = writeln!(
                            out,
                            "{ind}__w = (__w << {}) | (__sl.len() as u64);",
                            hl.len_bits
                        );
                    } else {
                        let _ = writeln!(
                            out,
                            "{ind}__w = (__w << {}) | ((__sl.len() - {}) as u64);",
                            hl.len_bits, hl.lb
                        );
                    }
                    let _ = writeln!(out, "{ind}__n += {};", hl.len_bits);
                    let _ = writeln!(
                        out,
                        "{ind}encode_reg_window_struct_slice_in_window::<_, {}, _>(writer, predictor, __sl, &mut __w, &mut __n, {elem_name}::__encode_reg_window)?;",
                        hl.elem_info.max_bits
                    );
                };

                if hl.is_opt {
                    if f.opt_repr == OptionalRepr::OptSlice {
                        let _ = writeln!(out, "{body_ind}if let Some(ref __v) = self.{fname}.get() {{");
                    } else {
                        let _ = writeln!(out, "{body_ind}if let Some(__v) = self.{fname}.as_ref() {{");
                    }
                    let inner_ind = format!("{body_ind}    ");
                    let _ = writeln!(out, "{inner_ind}let __sl = *__v;");
                    emit_list_encode(&inner_ind, out);
                    let _ = writeln!(out, "{body_ind}}}");
                } else {
                    let _ = writeln!(out, "{body_ind}{{");
                    let inner_ind = format!("{body_ind}    ");
                    let _ = writeln!(out, "{inner_ind}let __sl = self.{fname};");
                    emit_list_encode(&inner_ind, out);
                    let _ = writeln!(out, "{body_ind}}}");
                }
            }
            ContainerStep::LightGroup {
                items, max_bits, ..
            } => {
                if *max_bits > 0 {
                    emit_encode_pre_flush(out, *max_bits, body_ind);
                    for item in items {
                        emit_reg_window_encode_item(
                            out,
                            ctx,
                            "self",
                            field_names,
                            segments,
                            "__w",
                            "__n",
                            true,
                            "write_bits_flush_cold",
                            item,
                            body_ind,
                            0,
                        );
                    }
                }
            }
        }
    }

    // 5. Cold outlined optional tail fields.
    if let Some(cold) = &plan.cold_opt {
        let _ = writeln!(
            out,
            "{body_ind}if (preamble & 0x{:x}u64) != 0 {{",
            cold.cold_opt_mask
        );
        let _ = writeln!(
            out,
            "{body_ind}    if __n != 0 {{ writer.write_bits_flush_cold(__w, __n)?; __w = 0; __n = 0; }}"
        );
        let _ = writeln!(
            out,
            "{body_ind}    self.__encode_cold_opts(writer, predictor)?;"
        );
        let _ = writeln!(out, "{body_ind}}}");
    }

    if use_fast_skip {
        let _ = writeln!(out, "        }}");
    }
}

/// Suppresses dead-code warning when `opt_pres_cond` is unused in this module.
#[allow(dead_code)]
const _: fn(usize, &BTreeMap<usize, usize>, usize) -> String = opt_pres_cond;
