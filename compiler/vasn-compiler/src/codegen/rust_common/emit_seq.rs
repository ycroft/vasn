//! Unified APER & UPER `SEQUENCE` / `SET` codec emitter (`rust_common/emit_seq.rs`).
//!
//! Replaces the previously duplicated `rust_aper/seq.rs` (1,082 LOC) and `rust_uper/seq.rs`
//! (1,030 LOC) with a single pure Phase 4 renderer consuming Phase 3 [`StructCodecPlan`],
//! [`UnrolledSeqPlan`], and [`SeqRootSegment`] while preserving 100% byte-for-byte identical
//! generated APER & UPER Rust source output.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use vasn_ir::TypeId;

use crate::codegen::decide::{
    FusedBitField, RegWindowContainerPlan, RegWindowElemInfo, SeqCodegenOptPlan, SeqRootSegment,
    StructBodyPlan, ZeroBitOptKind, ZeroBitOptSet,
};
use crate::codegen::model::{EdgeStorage, ExtItemModel, FieldModel, LogicalType, StructModel};
use crate::codegen::profile::CodegenRule;
use crate::codegen::rust_common::emit_seq_opt::{
    emit_ext_presence_binding, emit_opt_unwrap_let_stmt, emit_opt_write_none_stmt,
    emit_u64_preamble_binding, emit_uper_decode_fused_prefix, emit_uper_encode_packed_prefix,
    emit_zero_bit_opt_batch_writes, emit_zero_bit_opt_write, format_any_present_expr,
    format_opt_decode_present_block, opt_if_let_some_head, opt_pres_cond, render_zero_bit_val,
};
use crate::codegen::rust_common::emit_seq_window::{
    emit_uper_decode_container_window, emit_uper_decode_window, emit_uper_encode_container_window,
    emit_uper_encode_reg_window_body,
};
use crate::codegen::rust_common::{
    SharedEmitHooks, emit_decode_pdu_methods, emit_fused_decode_value, emit_fused_field_decode,
    emit_fused_field_encode, emit_pdu_convenience_methods, emit_wide_preamble_encode_and_scan,
    open_type_key_expr, rust_type_expr, sparse_preamble_u64_rem_expr,
};

/// Emits a `SEQUENCE` or `SET` `impl` block (either 1-line Table VM wrapper when
/// `table_struct_idx` is `Some`, or specialized unrolled/cold-gen codec directly from Phase 2
/// [`StructPlan`](crate::codegen::decide::StructPlan) and [`SeqRootSegment`]).
pub fn emit_seq_codec(
    out: &mut String,
    ctx: &impl SharedEmitHooks,
    tid: TypeId,
    export_pub: bool,
    table_struct_idx: Option<u32>,
) {
    let model = ctx.model();
    let names = ctx.names();
    let rule = ctx.rule();
    let Some(LogicalType::Struct(s)) = model.logical_type(tid) else {
        return;
    };
    let Some(dec) = ctx.decisions().decision(tid) else {
        return;
    };
    let Some(sp) = dec.struct_plan() else {
        return;
    };

    let name = names.type_name(tid);
    let has_lt = model.has_lifetime(tid);
    let is_recursive = model.is_recursive(tid);
    let vis = if export_pub { "pub " } else { "" };
    let impl_hdr = if has_lt {
        format!("impl<'a> {name}<'a>")
    } else {
        format!("impl {name}")
    };
    let dec_into_sig = if has_lt {
        "unsafe fn __decode_into(reader: &mut BitReader<'a>, arena: &mut BumpArena<'a>, dst: *mut Self) -> Result<(), CodecError>"
    } else {
        "unsafe fn __decode_into<'a>(reader: &mut BitReader<'a>, arena: &mut BumpArena<'a>, dst: *mut Self) -> Result<(), CodecError>"
    };

    if let Some(struct_idx) = table_struct_idx {
        emit_seq_table_delegation(
            out,
            ctx,
            tid,
            sp,
            struct_idx,
            has_lt,
            is_recursive,
            export_pub,
            vis,
            &impl_hdr,
            dec_into_sig,
            dec.decode_inline.as_rust_attr(),
        );
        return;
    }

    let StructBodyPlan::Codegen {
        segments,
        outline_extensions,
        sroa_delegate_field,
        seq_opt,
    } = &sp.body
    else {
        unreachable!("StructCodegen must carry StructBodyPlan::Codegen")
    };
    let field_names = &names.field_names[&tid];
    let opt_root_offsets: Vec<usize> = s
        .root_fields
        .iter()
        .filter(|f| f.has_preamble_bit)
        .map(|f| f.member_offset)
        .collect();
    let mut opt_pos_map = BTreeMap::new();
    for (p, &m_idx) in opt_root_offsets.iter().enumerate() {
        opt_pos_map.insert(m_idx, p);
    }
    let has_sparse = segments
        .iter()
        .any(|seg| matches!(seg, SeqRootSegment::SparsePreamble(_)));

    let meta = SeqEmitMeta {
        tid,
        s,
        segments,
        seq_opt: seq_opt.as_ref(),
        field_names,
        opt_root_offsets,
        opt_pos_map,
        has_lt,
        is_recursive,
        vis,
        dec_into_sig,
        dec_inline_attr: dec.decode_inline.as_rust_attr(),
        enc_inline_attr: dec.encode_inline.as_rust_attr(),
        outline_ext: *outline_extensions,
        has_sparse,
        header_fusion_bits: sp.header_fusion_bits,
        reg_window_elem: sp.emit_reg_window_methods,
        reg_window_container: sp.reg_window_container.as_deref(),
    };

    if !export_pub {
        let _ = writeln!(out, "#[allow(dead_code)]");
    }
    let _ = writeln!(out, "{impl_hdr} {{");
    emit_seq_unrolled_decode(out, ctx, &meta);
    emit_seq_unrolled_encode(out, ctx, &meta);
    emit_seq_pdu_and_window_tail(out, ctx, &meta, sp, export_pub, *sroa_delegate_field, rule);
    let _ = writeln!(out, "}}\n");
}

struct SeqEmitMeta<'a> {
    tid: TypeId,
    s: &'a StructModel,
    segments: &'a [SeqRootSegment],
    seq_opt: &'a SeqCodegenOptPlan,
    field_names: &'a [String],
    opt_root_offsets: Vec<usize>,
    opt_pos_map: BTreeMap<usize, usize>,
    has_lt: bool,
    is_recursive: bool,
    vis: &'static str,
    dec_into_sig: &'static str,
    dec_inline_attr: &'static str,
    enc_inline_attr: &'static str,
    outline_ext: bool,
    has_sparse: bool,
    header_fusion_bits: Option<u32>,
    reg_window_elem: Option<RegWindowElemInfo>,
    reg_window_container: Option<&'a RegWindowContainerPlan>,
}

#[allow(clippy::too_many_arguments)]
fn emit_seq_table_delegation(
    out: &mut String,
    ctx: &impl SharedEmitHooks,
    tid: TypeId,
    sp: &crate::codegen::decide::StructPlan,
    struct_idx: u32,
    has_lt: bool,
    is_recursive: bool,
    export_pub: bool,
    vis: &str,
    impl_hdr: &str,
    dec_into_sig: &str,
    wrapper_inline_attr: &str,
) {
    let rule = ctx.rule();
    let schema_name = match rule {
        CodegenRule::Aper => "APER_TABLE_SCHEMA",
        CodegenRule::Uper => "UPER_TABLE_SCHEMA",
    };
    if !export_pub {
        let _ = writeln!(out, "#[allow(dead_code)]");
    }
    let _ = writeln!(out, "{impl_hdr} {{");
    let _ = writeln!(out, "    #[allow(dead_code)]");
    let _ = writeln!(out, "    {wrapper_inline_attr}");
    let _ = writeln!(out, "    {dec_into_sig} {{");
    if is_recursive {
        let _ = writeln!(out, "        reader.enter_depth()?;");
        let _ = writeln!(
            out,
            "        // SAFETY: `Self` is `#[repr(C)]` and `{schema_name}.structs[{struct_idx}]` was"
        );
        let _ = writeln!(
            out,
            "        // generated in lockstep and compile-time asserted by `vasn-compiler`; caller validated `dst`."
        );
        let _ = writeln!(
            out,
            "        let __res = unsafe {{ decode_struct_into_trusted(reader, arena, &{schema_name}, {struct_idx}, dst.cast::<u8>(), 0) }};"
        );
        let _ = writeln!(out, "        reader.exit_depth();");
        let _ = writeln!(out, "        __res");
    } else {
        let _ = writeln!(
            out,
            "        // SAFETY: `Self` is `#[repr(C)]` and `{schema_name}.structs[{struct_idx}]` was"
        );
        let _ = writeln!(
            out,
            "        // generated in lockstep and compile-time asserted by `vasn-compiler`; caller validated `dst`."
        );
        let _ = writeln!(
            out,
            "        unsafe {{ decode_struct_into_trusted(reader, arena, &{schema_name}, {struct_idx}, dst.cast::<u8>(), 0) }}"
        );
    }
    let _ = writeln!(out, "    }}\n");

    let _ = writeln!(out, "    {wrapper_inline_attr}");
    let _ = writeln!(
        out,
        "    {vis}fn encode(&self, writer: &mut BitWriter<'_>, predictor: &mut OpenTypeLenPredictor) -> Result<(), CodecError> {{"
    );
    let _ = writeln!(
        out,
        "        // SAFETY: `Self` is `#[repr(C)]` and `{schema_name}.structs[{struct_idx}]`, its"
    );
    let _ = writeln!(
        out,
        "        // `FieldLayoutEntry` offsets, `AsnOpt` offsets, and field types were generated in"
    );
    let _ = writeln!(
        out,
        "        // lockstep and compile-time asserted by `vasn-compiler`."
    );
    let _ = writeln!(
        out,
        "        unsafe {{ encode_struct_trusted(writer, predictor, &{schema_name}, {struct_idx}, self) }}"
    );
    let _ = writeln!(out, "    }}");
    if export_pub {
        emit_pdu_convenience_methods(out, has_lt, true, rule);
    }
    if let Some((stride_bits, fields)) = &sp.emit_bit_window_methods {
        emit_batch_struct_window_methods(out, ctx, tid, *stride_bits, fields);
    }
    let _ = writeln!(out, "}}\n");
}

fn emit_seq_unrolled_decode(out: &mut String, ctx: &impl SharedEmitHooks, meta: &SeqEmitMeta<'_>) {
    let s = meta.s;
    let opt_count = meta.opt_root_offsets.len();
    let uper_dec_prefix = meta.seq_opt.uper_decode_prefix.as_ref();
    let uper_dec_window = meta.seq_opt.uper_decode_window.as_ref();
    let cold_opt = meta
        .reg_window_container
        .and_then(|c| c.cold_opt.as_ref())
        .or(meta.seq_opt.cold_opt_outline.as_ref());
    let lt_gen = if meta.has_lt { "" } else { "<'a>" };

    // --- PRIMARY ZERO-COPY IN-PLACE `__decode_into` ---
    let _ = writeln!(out, "    #[allow(dead_code)]");
    let _ = writeln!(out, "    {}", meta.dec_inline_attr);
    let _ = writeln!(out, "    {} {{", meta.dec_into_sig);
    if let Some(info) = meta.reg_window_elem {
        let _ = writeln!(out, "        reader.refill_for_window({});", info.max_bits);
        let _ = writeln!(out, "        let (mut __buf, __left_u) = reader.snapshot_window();");
        let _ = writeln!(out, "        let mut __left: i32 = __left_u as i32;");
        let _ = writeln!(
            out,
            "        unsafe {{ Self::__decode_reg_window(reader, arena, dst, &mut __buf, &mut __left)?; }}"
        );
        let _ = writeln!(
            out,
            "        if __left < 0 {{ return Err(CodecError::UnexpectedEof); }}"
        );
        let _ = writeln!(out, "        reader.commit_window(__buf, __left as u32);");
        let _ = writeln!(out, "        Ok(())");
        let _ = writeln!(out, "    }}\n");

        // Loop-hoisted register-window element decoder (`__decode_reg_window`).
        let win = uper_dec_window.expect("verified reg_window_elem has uper_decode_window");
        let _ = writeln!(out, "    #[allow(dead_code)]");
        let _ = writeln!(out, "    #[inline]");
        let _ = writeln!(
            out,
            "    unsafe fn __decode_reg_window{lt_gen}(reader: &mut BitReader<'a>, arena: &mut BumpArena<'a>, dst: *mut Self, __buf_ref: &mut u64, __left_ref: &mut i32) -> Result<(), CodecError> {{"
        );
        let _ = writeln!(out, "        let _ = (&reader, &arena, dst);");
        let _ = writeln!(out, "        let mut __buf: u64 = *__buf_ref;");
        let _ = writeln!(out, "        let mut __left: i32 = *__left_ref;");
        emit_uper_decode_window(
            out,
            ctx,
            s,
            meta.segments,
            meta.field_names,
            &meta.opt_pos_map,
            win,
            cold_opt,
            "__buf",
            "__left",
            false,
        );
        let _ = writeln!(out, "        *__buf_ref = __buf;");
        let _ = writeln!(out, "        *__left_ref = __left;");
        let _ = writeln!(out, "        Ok(())");
        let _ = writeln!(out, "    }}\n");
    } else if let Some(container) = meta.reg_window_container {
        let _ = writeln!(out, "        let (__buf, __left_u) = reader.snapshot_window();");
        let _ = writeln!(
            out,
            "        // SAFETY: Caller contract guarantees `dst` is aligned, writable, and exclusive for `Self`."
        );
        let _ = writeln!(
            out,
            "        let (__buf, __left) = Self::__decode_in_window(reader, arena, unsafe {{ &mut *dst.cast::<core::mem::MaybeUninit<Self>>() }}, __buf, __left_u as i32).into_result()?;"
        );
        let _ = writeln!(
            out,
            "        if __left < 0 {{ return Err(CodecError::UnexpectedEof); }}"
        );
        let _ = writeln!(out, "        reader.commit_window(__buf, __left as u32);");
        let _ = writeln!(out, "        Ok(())");
        let _ = writeln!(out, "    }}\n");

        // Two-level register-window container decoder (`__decode_in_window`): kept `#[inline(never)]`
        // returning 16-byte `#[repr(C)] RegWinDecodeState` (two-register `ScalarPair`, zero `sret`)
        // so nested `RegWindowStruct` inner loops get the full callee-saved register budget with zero
        // outer-loop register spills and a single `.text` body shared with `__decode_into`.
        let _ = writeln!(out, "    #[allow(dead_code)]");
        let _ = writeln!(out, "    #[inline(never)]");
        let _ = writeln!(
            out,
            "    fn __decode_in_window{lt_gen}(reader: &mut BitReader<'a>, arena: &mut BumpArena<'a>, __dst: &mut core::mem::MaybeUninit<Self>, mut __buf: u64, mut __left: i32) -> RegWinDecodeState {{"
        );
        let _ = writeln!(out, "        let dst: *mut Self = __dst.as_mut_ptr();");
        let _ = writeln!(out, "        let _ = (&reader, &arena, dst);");
        let _ = writeln!(out, "        let __res: Result<(u64, i32), CodecError> = (|| {{");
        emit_uper_decode_container_window(
            out,
            ctx,
            s,
            meta.segments,
            meta.field_names,
            &meta.opt_pos_map,
            container,
            "__buf",
            "__left",
        );
        let _ = writeln!(out, "            Ok((__buf, __left))");
        let _ = writeln!(out, "        }})();");
        let _ = writeln!(out, "        RegWinDecodeState::from_result(__res)");
        let _ = writeln!(out, "    }}\n");
    } else {
        if meta.is_recursive {
            let _ = writeln!(out, "        reader.enter_depth()?;");
            let _ = writeln!(out, "        let __res: Result<(), CodecError> = (|| {{");
        }
        let _ = writeln!(out, "        let _ = (&reader, &arena, dst);");

        let dec_start_seg = if let Some(win) = uper_dec_window {
            emit_uper_decode_window(
                out,
                ctx,
                s,
                meta.segments,
                meta.field_names,
                &meta.opt_pos_map,
                win,
                cold_opt,
                "__buf",
                "__left",
                true,
            );
            win.consumed_segs
        } else if let Some(plan) = uper_dec_prefix {
            emit_uper_decode_fused_prefix(
                out,
                ctx,
                s,
                meta.segments,
                meta.field_names,
                &meta.opt_pos_map,
                plan,
            );
            plan.consumed_segs
        } else {
            emit_seq_decode_header(
                out,
                s.extensible,
                opt_count,
                meta.has_sparse,
                meta.header_fusion_bits,
            );
            0
        };

        if dec_start_seg == 0
            && let Some(fast_skip) = meta.seq_opt.all_opt_fast_skip
        {
            emit_seq_all_opt_fast_skip_decode(out, ctx, meta, opt_count, fast_skip.payload_mask);
        } else {
            for seg in &meta.segments[dec_start_seg..] {
                emit_seq_decode_segment(
                    out,
                    ctx,
                    s,
                    meta.field_names,
                    &meta.opt_pos_map,
                    opt_count,
                    &meta.seq_opt.zero_bit_opts,
                    seg,
                );
            }
        }

        emit_seq_ext_slots_init_and_decode(out, ctx, meta);

        if meta.is_recursive {
            let _ = writeln!(out, "        Ok(())");
            let _ = writeln!(out, "        }})();");
            let _ = writeln!(out, "        reader.exit_depth();");
            let _ = writeln!(out, "        __res");
        } else {
            let _ = writeln!(out, "        Ok(())");
        }
        let _ = writeln!(out, "    }}\n");
    }

    if let Some(cold) = cold_opt {
        let _ = writeln!(out, "    #[cold]");
        let _ = writeln!(out, "    #[inline(never)]");
        let _ = writeln!(
            out,
            "    unsafe fn __decode_cold_opts{lt_gen}(reader: &mut BitReader<'a>, arena: &mut BumpArena<'a>, dst: *mut Self, preamble: u64) -> Result<(), CodecError> {{"
        );
        let _ = writeln!(out, "        let _ = (&reader, &arena, dst, preamble);");
        for &m_idx in &cold.cold_members {
            emit_single_member_decode(
                out,
                ctx,
                s,
                meta.field_names,
                &meta.opt_pos_map,
                opt_count,
                &meta.seq_opt.zero_bit_opts,
                m_idx,
                "        ",
            );
        }
        let _ = writeln!(out, "        Ok(())");
        let _ = writeln!(out, "    }}\n");
    }

    if meta.outline_ext && s.extensible && !s.ext_items.is_empty() {
        let _ = writeln!(out, "    #[cold]");
        let _ = writeln!(out, "    #[inline(never)]");
        let _ = writeln!(
            out,
            "    unsafe fn __decode_extensions_cold{lt_gen}(reader: &mut BitReader<'a>, arena: &mut BumpArena<'a>, dst: *mut Self) -> Result<(), CodecError> {{"
        );
        emit_seq_extensions_decode_inner(out, ctx, meta.tid, s, "        ");
        let _ = writeln!(out, "        Ok(())");
        let _ = writeln!(out, "    }}\n");
    }
}

fn emit_seq_all_opt_fast_skip_decode(
    out: &mut String,
    ctx: &impl SharedEmitHooks,
    meta: &SeqEmitMeta<'_>,
    opt_count: usize,
    payload_mask: u64,
) {
    let s = meta.s;
    let zero_bit_opts = &meta.seq_opt.zero_bit_opts;
    // 2B decode fast-skip: emit all 2A branchless 0-bit fields first (SWAR batched where contiguous),
    // then guard all remaining payload optional fields behind a single `(preamble & payload_mask) == 0`.
    let zb_items: Vec<(usize, ZeroBitOptKind)> = (0..s.root_fields.len())
        .filter_map(|i| zero_bit_opts.get(i).map(|k| (i, k)))
        .collect();
    emit_zero_bit_opt_batch_writes(
        out,
        "dst",
        meta.field_names,
        "preamble",
        opt_count,
        &meta.opt_pos_map,
        &zb_items,
        "        ",
    );
    let _ = writeln!(
        out,
        "        if (preamble & 0x{payload_mask:x}u64) == 0 {{"
    );
    let _ = writeln!(
        out,
        "            // SAFETY: `dst` is aligned and writable; mark all payload optional slots absent."
    );
    let _ = writeln!(out, "            unsafe {{");
    for (i, f) in s.root_fields.iter().enumerate() {
        if !zero_bit_opts.contains(i) {
            let fname = &meta.field_names[i];
            emit_opt_write_none_stmt(out, f.opt_repr, "dst", fname, "                ");
        }
    }
    let _ = writeln!(out, "            }}");
    let _ = writeln!(out, "        }} else {{");
    for (i, _f) in s.root_fields.iter().enumerate() {
        if !zero_bit_opts.contains(i) {
            emit_single_member_decode(
                out,
                ctx,
                s,
                meta.field_names,
                &meta.opt_pos_map,
                opt_count,
                zero_bit_opts,
                i,
                "            ",
            );
        }
    }
    let _ = writeln!(out, "        }}");
}

fn emit_seq_ext_slots_init_and_decode(
    out: &mut String,
    ctx: &impl SharedEmitHooks,
    meta: &SeqEmitMeta<'_>,
) {
    let s = meta.s;
    let rule = ctx.rule();
    let root_cnt = s.root_fields.len();

    let ext_field_count = s.total_field_count.saturating_sub(root_cnt);
    if ext_field_count >= 4
        && let Some(&first_mo) = s.layout_order.get(root_cnt)
        && s.all_fields().skip(root_cnt).all(|f| {
            !matches!(
                f.opt_repr,
                crate::codegen::model::OptionalRepr::Mandatory
                    | crate::codegen::model::OptionalRepr::MandatoryArenaRef
            )
        })
    {
        let first_fname = &meta.field_names[first_mo];
        let _ = writeln!(
            out,
            "        // SAFETY: `dst` is aligned and writable; all extension slots occupy the contiguous tail from `{first_fname}` and every optional wrapper's `None` is all-zero."
        );
        let _ = writeln!(
            out,
            "        unsafe {{ core::ptr::write_bytes(core::ptr::addr_of_mut!((*dst).{first_fname}).cast::<u8>(), 0, core::mem::size_of::<Self>() - core::mem::offset_of!(Self, {first_fname})); }}"
        );
    } else if root_cnt < s.total_field_count {
        let _ = writeln!(
            out,
            "        // SAFETY: `dst` is aligned and writable; initialize each extension slot as absent."
        );
        let _ = writeln!(out, "        unsafe {{");
        for ext_f in s.all_fields().skip(root_cnt) {
            let fname = &meta.field_names[ext_f.member_offset];
            emit_opt_write_none_stmt(out, ext_f.opt_repr, "dst", fname, "            ");
        }
        let _ = writeln!(out, "        }}");
    }

    if s.extensible {
        if s.ext_items.is_empty() {
            let _ = writeln!(out, "        if has_extensions {{");
            let _ = writeln!(out, "            skip_unknown_extensions(reader)?;");
            let _ = writeln!(out, "        }}");
        } else if meta.outline_ext {
            let _ = writeln!(out, "        if has_extensions {{");
            let safety_line = match rule {
                CodegenRule::Aper => {
                    "            // SAFETY: `dst` is aligned and writable for `Self` and all extension slots are absent."
                }
                CodegenRule::Uper => {
                    "            // SAFETY: `dst` is aligned and writable for `Self` and all extension slots are `AsnOpt::None`."
                }
            };
            let _ = writeln!(out, "{safety_line}");
            let _ = writeln!(
                out,
                "            unsafe {{ Self::__decode_extensions_cold(reader, arena, dst)?; }}"
            );
            let _ = writeln!(out, "        }}");
        } else {
            let _ = writeln!(out, "        if has_extensions {{");
            emit_seq_extensions_decode_inner(out, ctx, meta.tid, s, "            ");
            let _ = writeln!(out, "        }}");
        }
    }
}

fn emit_seq_unrolled_encode(out: &mut String, ctx: &impl SharedEmitHooks, meta: &SeqEmitMeta<'_>) {
    let s = meta.s;
    let opt_count = meta.opt_root_offsets.len();
    let uper_enc_pack = meta.seq_opt.uper_encode_pack.as_ref();
    let cold_opt = meta
        .reg_window_container
        .and_then(|c| c.cold_opt.as_ref())
        .or(meta.seq_opt.cold_opt_outline.as_ref());

    // --- ENCODE ---
    let _ = writeln!(out, "    {}", meta.enc_inline_attr);
    let _ = writeln!(
        out,
        "    {}fn encode(&self, writer: &mut BitWriter<'_>, predictor: &mut OpenTypeLenPredictor) -> Result<(), CodecError> {{",
        meta.vis
    );
    if meta.reg_window_elem.is_some() {
        let _ = writeln!(out, "        let mut __w: u64 = 0;");
        let _ = writeln!(out, "        let mut __n: u32 = 0;");
        let _ = writeln!(
            out,
            "        self.__encode_reg_window(writer, predictor, &mut __w, &mut __n)?;"
        );
        let _ = writeln!(out, "        if __n != 0 {{");
        let _ = writeln!(out, "            writer.write_bits(__w, __n)?;");
        let _ = writeln!(out, "        }}");
        let _ = writeln!(out, "        Ok(())");
        let _ = writeln!(out, "    }}\n");

        let pack = uper_enc_pack.expect("verified reg_window_elem has uper_encode_pack");
        let _ = writeln!(out, "    #[allow(dead_code)]");
        let _ = writeln!(out, "    #[inline]");
        let _ = writeln!(
            out,
            "    fn __encode_reg_window(&self, writer: &mut BitWriter<'_>, predictor: &mut OpenTypeLenPredictor, __w_ref: &mut u64, __n_ref: &mut u32) -> Result<(), CodecError> {{"
        );
        let _ = writeln!(out, "        let _ = (&writer, &predictor);");
        let _ = writeln!(out, "        let mut __w: u64 = *__w_ref;");
        let _ = writeln!(out, "        let mut __n: u32 = *__n_ref;");
        emit_uper_encode_reg_window_body(
            out,
            ctx,
            s,
            meta.segments,
            meta.field_names,
            &meta.opt_root_offsets,
            pack,
            cold_opt,
        );
        let _ = writeln!(out, "        *__w_ref = __w;");
        let _ = writeln!(out, "        *__n_ref = __n;");
        let _ = writeln!(out, "        Ok(())");
        let _ = writeln!(out, "    }}");
    } else if let Some(container) = meta.reg_window_container {
        let _ = writeln!(out, "        let mut __w: u64 = 0;");
        let _ = writeln!(out, "        let mut __n: u32 = 0;");
        let _ = writeln!(
            out,
            "        self.__encode_in_window(writer, predictor, &mut __w, &mut __n)?;"
        );
        let _ = writeln!(out, "        if __n != 0 {{");
        let _ = writeln!(out, "            writer.write_bits(__w, __n)?;");
        let _ = writeln!(out, "        }}");
        let _ = writeln!(out, "        Ok(())");
        let _ = writeln!(out, "    }}\n");

        let _ = writeln!(out, "    #[allow(dead_code)]");
        let _ = writeln!(out, "    #[inline]");
        let _ = writeln!(
            out,
            "    fn __encode_in_window(&self, writer: &mut BitWriter<'_>, predictor: &mut OpenTypeLenPredictor, __w_ref: &mut u64, __n_ref: &mut u32) -> Result<(), CodecError> {{"
        );
        let _ = writeln!(out, "        let _ = (&writer, &predictor);");
        let _ = writeln!(out, "        let mut __w: u64 = *__w_ref;");
        let _ = writeln!(out, "        let mut __n: u32 = *__n_ref;");
        emit_uper_encode_container_window(
            out,
            ctx,
            s,
            meta.segments,
            meta.field_names,
            &meta.opt_root_offsets,
            container,
        );
        let _ = writeln!(out, "        *__w_ref = __w;");
        let _ = writeln!(out, "        *__n_ref = __n;");
        let _ = writeln!(out, "        Ok(())");
        let _ = writeln!(out, "    }}");
    } else {
        let _ = writeln!(out, "        let _ = (&writer, &predictor);");

        let (enc_start_seg, enc_rest_guard_mask) = if let Some(plan) = uper_enc_pack {
            emit_uper_encode_packed_prefix(
                out,
                ctx,
                s,
                meta.segments,
                meta.field_names,
                &meta.opt_root_offsets,
                plan,
            );
            let guard = if plan.rest_payload_mask.count_ones() >= 2 {
                Some(plan.rest_payload_mask)
            } else {
                None
            };
            (plan.consumed_segs, guard)
        } else {
            emit_seq_encode_header(
                out,
                s,
                meta.field_names,
                &meta.opt_root_offsets,
                meta.has_sparse,
                meta.header_fusion_bits,
            );
            (0, meta.seq_opt.all_opt_fast_skip.map(|p| p.payload_mask))
        };

        if let Some(cold) = cold_opt {
            let _ = writeln!(
                out,
                "        if (preamble & 0x{:x}u64) != 0 {{",
                cold.cold_opt_mask
            );
            let _ = writeln!(out, "            self.__encode_cold_opts(writer, predictor)?;");
            let _ = writeln!(out, "        }}");
        }

        if enc_start_seg < meta.segments.len() {
            let seg_indent = if let Some(mask) = enc_rest_guard_mask {
                let _ = writeln!(out, "        if (preamble & 0x{mask:x}u64) != 0 {{");
                "            "
            } else {
                "        "
            };
            for seg in &meta.segments[enc_start_seg..] {
                emit_seq_encode_segment(
                    out,
                    ctx,
                    s,
                    meta.field_names,
                    opt_count,
                    &meta.seq_opt.zero_bit_opts,
                    seg,
                    seg_indent,
                );
            }
            if enc_rest_guard_mask.is_some() {
                let _ = writeln!(out, "        }}");
            }
        }

        // Encode present extension additions (X.691 §19.7–§19.9).
        // Always outline large extension tails (`>= 4` items) on encode so LLVM never CSE-hoists
        // dozens of extension presence loads into the root prologue and spills them across root encoding.
        let outline_ext_encode = meta.outline_ext || s.ext_items.len() >= 4;
        if s.extensible && !s.ext_items.is_empty() {
            if outline_ext_encode {
                let _ = writeln!(out, "        if has_extensions {{");
                let _ = writeln!(
                    out,
                    "            self.__encode_extensions_cold(writer, predictor)?;"
                );
                let _ = writeln!(out, "        }}");
            } else {
                let _ = writeln!(out, "        if has_extensions {{");
                emit_seq_extensions_encode_body(out, ctx, meta.tid, s, "            ");
                let _ = writeln!(out, "        }}");
            }
        }

        let _ = writeln!(out, "        Ok(())");
        let _ = writeln!(out, "    }}");
    }

    if let Some(cold) = cold_opt {
        let _ = writeln!(out, "\n    #[cold]");
        let _ = writeln!(out, "    #[inline(never)]");
        let _ = writeln!(
            out,
            "    fn __encode_cold_opts(&self, writer: &mut BitWriter<'_>, predictor: &mut OpenTypeLenPredictor) -> Result<(), CodecError> {{"
        );
        let _ = writeln!(out, "        let _ = (&writer, &predictor);");
        for &m_idx in &cold.cold_members {
            let seg = SeqRootSegment::SingleMember(m_idx);
            emit_seq_encode_segment(
                out,
                ctx,
                s,
                meta.field_names,
                opt_count,
                &meta.seq_opt.zero_bit_opts,
                &seg,
                "        ",
            );
        }
        let _ = writeln!(out, "        Ok(())");
        let _ = writeln!(out, "    }}");
    }

    let outline_ext_encode = meta.outline_ext || s.ext_items.len() >= 4;
    if outline_ext_encode && s.extensible && !s.ext_items.is_empty() {
        let _ = writeln!(out, "\n    #[cold]");
        let _ = writeln!(out, "    #[inline(never)]");
        let _ = writeln!(
            out,
            "    fn __encode_extensions_cold(&self, writer: &mut BitWriter<'_>, predictor: &mut OpenTypeLenPredictor) -> Result<(), CodecError> {{"
        );
        emit_seq_extensions_encode_body(out, ctx, meta.tid, s, "        ");
        let _ = writeln!(out, "        Ok(())");
        let _ = writeln!(out, "    }}");
    }
}

fn emit_seq_pdu_and_window_tail(
    out: &mut String,
    ctx: &impl SharedEmitHooks,
    meta: &SeqEmitMeta<'_>,
    sp: &crate::codegen::decide::StructPlan,
    export_pub: bool,
    sroa_delegate_field: Option<usize>,
    rule: CodegenRule,
) {
    if export_pub {
        if let Some(child_offset) = sroa_delegate_field {
            let child_fname = &meta.field_names[child_offset];
            emit_decode_pdu_methods(out, meta.has_lt, true);
            let _ = writeln!(out, "\n    #[inline]");
            let _ = writeln!(
                out,
                "    pub fn encode_pdu<'b>(&self, buf: &'b mut [u8], predictor: &mut OpenTypeLenPredictor) -> Result<&'b [u8], CodecError> {{"
            );
            let _ = writeln!(out, "        self.{child_fname}.encode_pdu(buf, predictor)");
            let _ = writeln!(out, "    }}");
        } else {
            emit_pdu_convenience_methods(out, meta.has_lt, true, rule);
        }
    }
    if let Some((stride_bits, fields)) = &sp.emit_bit_window_methods {
        emit_batch_struct_window_methods(out, ctx, meta.tid, *stride_bits, fields);
    }
}

fn emit_seq_decode_header(
    out: &mut String,
    extensible: bool,
    opt_count: usize,
    has_sparse: bool,
    header_fusion_bits: Option<u32>,
) {
    if let Some(total_hdr_bits) = header_fusion_bits {
        let _ = writeln!(
            out,
            "        let __hdr: u64 = reader.read_bits({total_hdr_bits})?;"
        );
        let _ = writeln!(
            out,
            "        let has_extensions = (__hdr >> {opt_count}) != 0;"
        );
        let _ = writeln!(out, "        let preamble: u64 = __hdr;");
    } else {
        if extensible {
            let _ = writeln!(out, "        let has_extensions = decode_bool(reader)?;");
        }
        if opt_count > 0 && opt_count <= 64 {
            let _ = writeln!(
                out,
                "        let preamble: u64 = reader.read_bits({opt_count})?;"
            );
        } else if opt_count > 64 {
            let byte_len = opt_count.div_ceil(8);
            let full = opt_count >> 3;
            let rem = opt_count & 7;
            let _ = writeln!(out, "        let mut preamble = [0u8; {byte_len}];");
            if full > 0 {
                let _ = writeln!(
                    out,
                    "        reader.read_unaligned_bytes(&mut preamble[..{full}])?;"
                );
            }
            if rem > 0 {
                let _ = writeln!(
                    out,
                    "        preamble[{full}] = (reader.read_bits({rem})? as u8) << {};",
                    8 - rem
                );
            }
            if has_sparse {
                let _ = writeln!(out, "        let mut __present_idx = [0u16; {opt_count}];");
                let _ = writeln!(
                    out,
                    "        let __present_len = vasn_simd::ops::preamble::extract_set_indices(&preamble, {opt_count}, &mut __present_idx);"
                );
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn emit_seq_decode_segment(
    out: &mut String,
    ctx: &impl SharedEmitHooks,
    s: &StructModel,
    field_names: &[String],
    opt_pos_map: &BTreeMap<usize, usize>,
    opt_count: usize,
    zero_bit_opts: &ZeroBitOptSet,
    seg: &SeqRootSegment,
) {
    match seg {
        SeqRootSegment::FusedBitWindow(run) => {
            let shift = 64 - run.total_bits;
            let _ = writeln!(
                out,
                "        let __win: u64 = reader.read_bits({})? << {shift};",
                run.total_bits
            );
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
        SeqRootSegment::SparsePreamble(srun) => {
            let _ = writeln!(
                out,
                "        // SAFETY: `dst` is aligned and writable; initialize optional slots as absent."
            );
            let _ = writeln!(out, "        unsafe {{");
            for k in 0..srun.member_count {
                let m_idx = srun.member_start + k;
                let fname = &field_names[m_idx];
                emit_opt_write_none_stmt(
                    out,
                    s.root_fields[m_idx].opt_repr,
                    "dst",
                    fname,
                    "            ",
                );
            }
            let _ = writeln!(out, "        }}");

            if opt_count <= 64 {
                let rem_expr = sparse_preamble_u64_rem_expr(opt_count, srun);
                let _ = writeln!(out, "        let mut __rem: u64 = {rem_expr};");
                let _ = writeln!(out, "        while __rem != 0 {{");
                let _ = writeln!(out, "            let __idx = __rem.leading_zeros();");
                let _ = writeln!(out, "            __rem ^= 1u64 << (63 - __idx);");
                let _ = writeln!(out, "            match __idx {{");
                for k in 0..srun.member_count {
                    let m_idx = srun.member_start + k;
                    let f = &s.root_fields[m_idx];
                    let fname = &field_names[m_idx];
                    emit_sparse_decode_arm(
                        out,
                        ctx,
                        f,
                        fname,
                        k,
                        zero_bit_opts.get(m_idx),
                        "                ",
                    );
                }
                let _ = writeln!(out, "                _ => unreachable!(),");
                let _ = writeln!(out, "            }}");
                let _ = writeln!(out, "        }}");
            } else {
                let opt_end = srun.opt_bit_start + srun.member_count;
                let _ = writeln!(out, "        for &__bit in &__present_idx[..__present_len] {{");
                let (indent, idx_expr, has_guard) =
                    if srun.opt_bit_start == 0 && opt_end == opt_count {
                        ("            ", "__bit as usize".to_owned(), false)
                    } else if srun.opt_bit_start == 0 {
                        let _ = writeln!(out, "            if (__bit as usize) < {opt_end} {{");
                        ("                ", "__bit as usize".to_owned(), true)
                    } else if opt_end == opt_count {
                        let _ = writeln!(
                            out,
                            "            if (__bit as usize) >= {} {{",
                            srun.opt_bit_start
                        );
                        (
                            "                ",
                            format!("(__bit as usize) - {}", srun.opt_bit_start),
                            true,
                        )
                    } else {
                        let _ = writeln!(
                            out,
                            "            if (__bit as usize) >= {} && (__bit as usize) < {opt_end} {{",
                            srun.opt_bit_start
                        );
                        (
                            "                ",
                            format!("(__bit as usize) - {}", srun.opt_bit_start),
                            true,
                        )
                    };
                let _ = writeln!(out, "{indent}match {idx_expr} {{");
                let arm_indent = format!("{indent}    ");
                for k in 0..srun.member_count {
                    let m_idx = srun.member_start + k;
                    let f = &s.root_fields[m_idx];
                    let fname = &field_names[m_idx];
                    emit_sparse_decode_arm(
                        out,
                        ctx,
                        f,
                        fname,
                        k,
                        zero_bit_opts.get(m_idx),
                        &arm_indent,
                    );
                }
                let _ = writeln!(out, "{indent}    _ => unreachable!(),");
                let _ = writeln!(out, "{indent}}}");
                if has_guard {
                    let _ = writeln!(out, "            }}");
                }
                let _ = writeln!(out, "        }}");
            }
        }
        SeqRootSegment::SingleMember(i) => {
            emit_single_member_decode(
                out,
                ctx,
                s,
                field_names,
                opt_pos_map,
                opt_count,
                zero_bit_opts,
                *i,
                "        ",
            );
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn emit_single_member_decode(
    out: &mut String,
    ctx: &impl SharedEmitHooks,
    s: &StructModel,
    field_names: &[String],
    opt_pos_map: &BTreeMap<usize, usize>,
    opt_count: usize,
    zero_bit_opts: &ZeroBitOptSet,
    i: usize,
    indent: &str,
) {
    let ir = ctx.ir();
    let model = ctx.model();
    let names = ctx.names();
    let f = &s.root_fields[i];
    let fname = &field_names[i];

    // 2A: zero-wire-bit optional unit-enum / NULL -> branchless `OptUnitFlag::write_flag_at` / `AsnOpt::write_flag_at`.
    if let Some(kind) = zero_bit_opts.get(i) {
        let pres_cond = opt_pres_cond(opt_count, opt_pos_map, i);
        emit_zero_bit_opt_write(out, "dst", fname, &pres_cond, kind, indent);
        return;
    }

    let arena_ref = f.storage == EdgeStorage::ArenaRef;
    let boxed_non_arena = f.storage == EdgeStorage::BoxedRef;

    let emit_field_into = |target_ptr: &str, force_unboxed: bool| -> String {
        let eff_boxed = if force_unboxed {
            false
        } else {
            boxed_non_arena || arena_ref
        };
        if let Some(kot) = f.keyed_open_type {
            let key_fname = &field_names[kot.key_member_offset];
            let key_f = &s.root_fields[kot.key_member_offset];
            let key_expr = open_type_key_expr(ir, key_fname, key_f, false);
            let ot_name = names.type_name(f.concrete_tid);
            if eff_boxed {
                let ot_ty = rust_type_expr(ir, model, names, f.type_id, false, "'a");
                format!(
                    "{{ let __key = {key_expr}; let __p = arena.alloc_uninit_ptr::<{ot_ty}>()?; /* SAFETY: `__p` is aligned in `arena` for `'a`. */ unsafe {{ {ot_name}::__decode_with_key_into(reader, arena, __key, __p)?; ({target_ptr}).write(&*__p); }} }}"
                )
            } else {
                format!(
                    "{{ let __key = {key_expr}; /* SAFETY: `{target_ptr}` is aligned and writable for `{ot_name}`. */ unsafe {{ {ot_name}::__decode_with_key_into(reader, arena, __key, {target_ptr})?; }} }}"
                )
            }
        } else {
            ctx.emit_decode_into_stmt(f.type_id, eff_boxed, target_ptr, "reader", "arena")
        }
    };

    if f.has_preamble_bit {
        let pres_cond = opt_pres_cond(opt_count, opt_pos_map, i);
        let present_blk = format_opt_decode_present_block(ctx, f, "dst", fname, emit_field_into);
        let _ = writeln!(out, "{indent}if {pres_cond} {present_blk} else {{");
        let _ = writeln!(
            out,
            "{indent}    /* SAFETY: `dst` is aligned and writable. */ unsafe {{"
        );
        let none_ind = format!("{indent}        ");
        emit_opt_write_none_stmt(out, f.opt_repr, "dst", fname, &none_ind);
        let _ = writeln!(out, "{indent}    }}");
        let _ = writeln!(out, "{indent}}}");
    } else {
        let into_stmt = emit_field_into("__slot", false);
        let _ = writeln!(
            out,
            "{indent}{{ let __slot = unsafe {{ core::ptr::addr_of_mut!((*dst).{fname}) }}; {into_stmt} }}"
        );
    }
}

fn emit_seq_encode_header(
    out: &mut String,
    s: &StructModel,
    field_names: &[String],
    opt_root_offsets: &[usize],
    has_sparse: bool,
    header_fusion_bits: Option<u32>,
) {
    let opt_count = opt_root_offsets.len();

    if let Some(total_hdr_bits) = header_fusion_bits {
        emit_u64_preamble_binding(out, s, field_names, opt_root_offsets, true);
        let _ = writeln!(
            out,
            "        writer.write_bits(preamble, {total_hdr_bits})?;"
        );
    } else {
        if s.extensible {
            if s.ext_items.is_empty() {
                let _ = writeln!(out, "        encode_bool(writer, false)?;");
            } else {
                emit_ext_presence_binding(out, s, field_names);
                let _ = writeln!(out, "        encode_bool(writer, has_extensions)?;");
            }
        }
        if opt_count > 0 && opt_count <= 64 {
            emit_u64_preamble_binding(out, s, field_names, opt_root_offsets, false);
            let _ = writeln!(out, "        writer.write_bits(preamble, {opt_count})?;");
        } else if opt_count > 64 {
            if has_sparse {
                emit_wide_preamble_encode_and_scan(out, opt_root_offsets, field_names);
            } else {
                for &m_idx in opt_root_offsets {
                    let fname = &field_names[m_idx];
                    let _ = writeln!(out, "        writer.write_bit(self.{fname}.is_some())?;");
                }
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn emit_seq_encode_segment(
    out: &mut String,
    ctx: &impl SharedEmitHooks,
    s: &StructModel,
    field_names: &[String],
    opt_count: usize,
    zero_bit_opts: &ZeroBitOptSet,
    seg: &SeqRootSegment,
    indent: &str,
) {
    let ir = ctx.ir();
    match seg {
        SeqRootSegment::FusedBitWindow(run) => {
            let shift = 64 - run.total_bits;
            let _ = writeln!(out, "{indent}let mut __win: u64 = 0;");
            for f in &run.fields {
                let fname = &field_names[f.member_offset];
                emit_fused_field_encode(out, ctx, &format!("self.{fname}"), f, 0);
            }
            let _ = writeln!(
                out,
                "{indent}writer.write_bits(__win >> {shift}, {})?;",
                run.total_bits
            );
        }
        SeqRootSegment::SparsePreamble(srun) => {
            if opt_count <= 64 {
                let rem_expr = sparse_preamble_u64_rem_expr(opt_count, srun);
                let _ = writeln!(out, "{indent}let mut __rem: u64 = {rem_expr};");
                let _ = writeln!(out, "{indent}while __rem != 0 {{");
                let _ = writeln!(out, "{indent}    let __idx = __rem.leading_zeros();");
                let _ = writeln!(out, "{indent}    __rem ^= 1u64 << (63 - __idx);");
                let _ = writeln!(out, "{indent}    match __idx {{");
                for k in 0..srun.member_count {
                    let m_idx = srun.member_start + k;
                    let f = &s.root_fields[m_idx];
                    let fname = &field_names[m_idx];
                    if zero_bit_opts.contains(m_idx) {
                        let _ = writeln!(out, "{indent}        {k} => {{}}");
                        continue;
                    }
                    let indirect = f.storage != EdgeStorage::Inline;
                    let stmt = ctx.emit_encode_value_stmt(
                        f.type_id,
                        indirect,
                        "v",
                        "writer",
                        "predictor",
                    );
                    if stmt.is_empty() {
                        let _ = writeln!(out, "{indent}        {k} => {{}}");
                    } else {
                        let if_head = opt_if_let_some_head(f.opt_repr, &format!("self.{fname}"));
                        let _ = writeln!(
                            out,
                            "{indent}        {k} => {{ {if_head} {{ {stmt} }} }}"
                        );
                    }
                }
                let _ = writeln!(out, "{indent}        _ => unreachable!(),");
                let _ = writeln!(out, "{indent}    }}");
                let _ = writeln!(out, "{indent}}}");
            } else {
                let opt_end = srun.opt_bit_start + srun.member_count;
                let _ = writeln!(out, "{indent}for &__bit in &__present_idx[..__present_len] {{");
                let (arm_base, idx_expr, has_guard) =
                    if srun.opt_bit_start == 0 && opt_end == opt_count {
                        (format!("{indent}    "), "__bit as usize".to_owned(), false)
                    } else if srun.opt_bit_start == 0 {
                        let _ = writeln!(out, "{indent}    if (__bit as usize) < {opt_end} {{");
                        (
                            format!("{indent}        "),
                            "__bit as usize".to_owned(),
                            true,
                        )
                    } else if opt_end == opt_count {
                        let _ = writeln!(
                            out,
                            "{indent}    if (__bit as usize) >= {} {{",
                            srun.opt_bit_start
                        );
                        (
                            format!("{indent}        "),
                            format!("(__bit as usize) - {}", srun.opt_bit_start),
                            true,
                        )
                    } else {
                        let _ = writeln!(
                            out,
                            "{indent}    if (__bit as usize) >= {} && (__bit as usize) < {opt_end} {{",
                            srun.opt_bit_start
                        );
                        (
                            format!("{indent}        "),
                            format!("(__bit as usize) - {}", srun.opt_bit_start),
                            true,
                        )
                    };
                let _ = writeln!(out, "{arm_base}match {idx_expr} {{");
                for k in 0..srun.member_count {
                    let m_idx = srun.member_start + k;
                    let f = &s.root_fields[m_idx];
                    let fname = &field_names[m_idx];
                    if zero_bit_opts.contains(m_idx) {
                        let _ = writeln!(out, "{arm_base}    {k} => {{}}");
                        continue;
                    }
                    let indirect = f.storage != EdgeStorage::Inline;
                    let stmt = ctx.emit_encode_value_stmt(
                        f.type_id,
                        indirect,
                        "v",
                        "writer",
                        "predictor",
                    );
                    if stmt.is_empty() {
                        let _ = writeln!(out, "{arm_base}    {k} => {{}}");
                    } else {
                        let if_head = opt_if_let_some_head(f.opt_repr, &format!("self.{fname}"));
                        let _ = writeln!(
                            out,
                            "{arm_base}    {k} => {{ {if_head} {{ {stmt} }} }}"
                        );
                    }
                }
                let _ = writeln!(out, "{arm_base}    _ => unreachable!(),");
                let _ = writeln!(out, "{arm_base}}}");
                if has_guard {
                    let _ = writeln!(out, "{indent}    }}");
                }
                let _ = writeln!(out, "{indent}}}");
            }
        }
        SeqRootSegment::SingleMember(i) => {
            let i = *i;
            let f = &s.root_fields[i];
            let fname = &field_names[i];
            // 2A: zero-wire-bit optional unit-enum / NULL -> zero encode code (bit already in preamble).
            if zero_bit_opts.contains(i) {
                return;
            }
            let indirect = f.storage != EdgeStorage::Inline;

            if let Some(kot) = f.keyed_open_type {
                let key_fname = &field_names[kot.key_member_offset];
                let key_f = &s.root_fields[kot.key_member_offset];
                let key_expr = open_type_key_expr(ir, key_fname, key_f, true);
                if f.has_preamble_bit {
                    let if_head = opt_if_let_some_head(f.opt_repr, &format!("self.{fname}"));
                    let _ = writeln!(out, "{indent}{if_head} {{");
                    let _ = writeln!(
                        out,
                        "{indent}    v.encode_with_key(writer, predictor, {key_expr})?;"
                    );
                    let _ = writeln!(out, "{indent}}}");
                } else {
                    let _ = writeln!(
                        out,
                        "{indent}self.{fname}.encode_with_key(writer, predictor, {key_expr})?;"
                    );
                }
            } else if f.has_preamble_bit {
                let stmt = ctx.emit_encode_value_stmt(
                    f.type_id,
                    indirect,
                    "v",
                    "writer",
                    "predictor",
                );
                if !stmt.is_empty() {
                    let if_head = opt_if_let_some_head(f.opt_repr, &format!("self.{fname}"));
                    let _ = writeln!(out, "{indent}{if_head} {{");
                    let _ = writeln!(out, "{indent}    {stmt}");
                    let _ = writeln!(out, "{indent}}}");
                }
            } else {
                let stmt = ctx.emit_encode_value_stmt(
                    f.type_id,
                    indirect,
                    &format!("&self.{fname}"),
                    "writer",
                    "predictor",
                );
                let _ = writeln!(out, "{indent}{stmt}");
            }
        }
    }
}

fn emit_sparse_decode_arm(
    out: &mut String,
    ctx: &impl SharedEmitHooks,
    f: &FieldModel,
    fname: &str,
    k: usize,
    zero_bit_kind: Option<ZeroBitOptKind>,
    indent: &str,
) {
    if let Some(kind) = zero_bit_kind {
        match kind {
            ZeroBitOptKind::UnitEnum(_) => {
                let _ = writeln!(
                    out,
                    "{indent}{k} => {{ /* SAFETY: `dst` is aligned/writable; `OptUnitFlag` stores 1 in 1 byte. */ unsafe {{ OptUnitFlag::write_flag_at(core::ptr::addr_of_mut!((*dst).{fname}), true); }} }}"
                );
            }
            ZeroBitOptKind::Null => {
                let unit_val = render_zero_bit_val(ctx, kind);
                let _ = writeln!(
                    out,
                    "{indent}{k} => {{ unsafe {{ AsnOpt::write_some_at(core::ptr::addr_of_mut!((*dst).{fname}), {unit_val}); }} }}"
                );
            }
        }
        return;
    }
    let boxed = f.storage == EdgeStorage::BoxedRef;
    let blk = format_opt_decode_present_block(ctx, f, "dst", fname, |target_ptr, force_unboxed| {
        if force_unboxed {
            ctx.emit_decode_unboxed_into_stmt(f.concrete_tid, target_ptr, "reader", "arena")
        } else {
            ctx.emit_decode_into_stmt(f.type_id, boxed, target_ptr, "reader", "arena")
        }
    });
    let _ = writeln!(out, "{indent}{k} => {blk}");
}

fn emit_batch_struct_window_methods(
    out: &mut String,
    ctx: &impl SharedEmitHooks,
    tid: TypeId,
    stride_bits: u32,
    fields: &[FusedBitField],
) {
    let field_names = &ctx.names().field_names[&tid];
    let shift = 64 - stride_bits;

    let _ = writeln!(out, "\n    #[allow(dead_code)]");
    let _ = writeln!(out, "    #[inline(always)]");
    let _ = writeln!(
        out,
        "    fn __from_bit_window(__raw: u64) -> Result<Self, CodecError> {{"
    );
    if shift == 0 {
        let _ = writeln!(out, "        let __win: u64 = __raw;");
    } else {
        let _ = writeln!(out, "        let __win: u64 = __raw << {shift};");
    }
    for f in fields {
        let fname = &field_names[f.member_offset];
        emit_fused_field_decode(out, ctx, fname, f, 0);
    }
    let _ = writeln!(out, "        Ok(Self {{");
    for f in fields {
        let fname = &field_names[f.member_offset];
        let _ = writeln!(out, "            {fname},");
    }
    let _ = writeln!(out, "        }})");
    let _ = writeln!(out, "    }}");

    let _ = writeln!(out, "\n    #[allow(dead_code)]");
    let _ = writeln!(out, "    #[inline(always)]");
    let _ = writeln!(
        out,
        "    fn __to_bit_window(&self) -> Result<u64, CodecError> {{"
    );
    let _ = writeln!(out, "        let mut __win: u64 = 0;");
    for f in fields {
        let fname = &field_names[f.member_offset];
        emit_fused_field_encode(out, ctx, &format!("self.{fname}"), f, 0);
    }
    if shift == 0 {
        let _ = writeln!(out, "        Ok(__win)");
    } else {
        let _ = writeln!(out, "        Ok(__win >> {shift})");
    }
    let _ = writeln!(out, "    }}");
}

fn emit_seq_extensions_decode_inner(
    out: &mut String,
    ctx: &impl SharedEmitHooks,
    tid: TypeId,
    s: &StructModel,
    indent: &str,
) {
    let rule = ctx.rule();
    let field_names = &ctx.names().field_names[&tid];
    let n_known = s.ext_items.len();
    let len_enum = match rule {
        CodegenRule::Aper => "UnconstrainedLen",
        CodegenRule::Uper => "LengthDeterminant",
    };

    let _ = writeln!(
        out,
        "{indent}let __ext_n = match decode_normally_small_length(reader)? {{"
    );
    let _ = writeln!(out, "{indent}    {len_enum}::Complete(n) => n,");
    let _ = writeln!(
        out,
        "{indent}    {len_enum}::Fragment(_) => return Err(CodecError::InvalidFragmentation),"
    );
    let _ = writeln!(out, "{indent}}};");
    let _ = writeln!(out, "{indent}let mut __ext_present = [false; {n_known}];");
    match rule {
        CodegenRule::Aper => {
            let _ = writeln!(out, "{indent}let mut __ext_unknown_present = 0usize;");
            let _ = writeln!(out, "{indent}for __i in 0..__ext_n {{");
            let _ = writeln!(out, "{indent}    if decode_bool(reader)? {{");
            let _ = writeln!(out, "{indent}        if __i < {n_known} {{");
            let _ = writeln!(out, "{indent}            __ext_present[__i] = true;");
            let _ = writeln!(out, "{indent}        }} else {{");
            let _ = writeln!(out, "{indent}            __ext_unknown_present += 1;");
            let _ = writeln!(out, "{indent}        }}");
            let _ = writeln!(out, "{indent}    }}");
            let _ = writeln!(out, "{indent}}}");
        }
        CodegenRule::Uper => {
            let _ = writeln!(out, "{indent}let mut __ext_unknown_count = 0usize;");
            let _ = writeln!(out, "{indent}for __k in 0..__ext_n {{");
            let _ = writeln!(out, "{indent}    let __b = decode_bool(reader)?;");
            let _ = writeln!(out, "{indent}    if __k < {n_known} {{");
            let _ = writeln!(out, "{indent}        __ext_present[__k] = __b;");
            let _ = writeln!(out, "{indent}    }} else if __b {{");
            let _ = writeln!(out, "{indent}        __ext_unknown_count += 1;");
            let _ = writeln!(out, "{indent}    }}");
            let _ = writeln!(out, "{indent}}}");
        }
    }

    let emit_ext_member_decode = |f: &FieldModel| -> String {
        let fname = &field_names[f.member_offset];
        let boxed = f.storage == EdgeStorage::BoxedRef;
        format_opt_decode_present_block(ctx, f, "dst", fname, |target_ptr, force_unboxed| {
            if force_unboxed {
                ctx.emit_decode_unboxed_into_stmt(
                    f.concrete_tid,
                    target_ptr,
                    "&mut __sub",
                    "arena",
                )
            } else {
                ctx.emit_decode_into_stmt(f.type_id, boxed, target_ptr, "&mut __sub", "arena")
            }
        })
    };

    for (idx, item) in s.ext_items.iter().enumerate() {
        let _ = writeln!(out, "{indent}if __ext_present[{idx}] {{");
        let _ = writeln!(
            out,
            "{indent}    let __raw = decode_open_type_slice(reader, arena)?;"
        );
        let _ = writeln!(
            out,
            "{indent}    let mut __sub = BitReader::new_with_depth(__raw, reader.depth());"
        );
        match item {
            ExtItemModel::Standalone(f) => {
                let stmt = emit_ext_member_decode(f);
                let _ = writeln!(out, "{indent}    {stmt}");
            }
            ExtItemModel::Group {
                fields,
                preamble_bits,
                ..
            } => {
                let pb = usize::from(*preamble_bits);
                if pb > 0 {
                    let _ = writeln!(out, "{indent}    let __gp: u64 = __sub.read_bits({pb})?;");
                }
                let mut g_opt = 0usize;
                for f in fields {
                    let stmt = emit_ext_member_decode(f);
                    if f.has_preamble_bit {
                        let shift = pb - 1 - g_opt;
                        g_opt += 1;
                        let _ = writeln!(out, "{indent}    if ((__gp >> {shift}) & 1) != 0 {stmt}");
                    } else {
                        let _ = writeln!(out, "{indent}    {stmt}");
                    }
                }
            }
        }
        let _ = writeln!(out, "{indent}}}");
    }

    let unk_var = match rule {
        CodegenRule::Aper => "__ext_unknown_present",
        CodegenRule::Uper => "__ext_unknown_count",
    };
    let _ = writeln!(out, "{indent}for _ in 0..{unk_var} {{");
    let _ = writeln!(out, "{indent}    skip_open_type(reader)?;");
    let _ = writeln!(out, "{indent}}}");
}

fn emit_seq_extensions_encode_body(
    out: &mut String,
    ctx: &impl SharedEmitHooks,
    tid: TypeId,
    s: &StructModel,
    indent: &str,
) {
    let field_names = &ctx.names().field_names[&tid];
    let n_known = s.ext_items.len();

    let _ = writeln!(out, "{indent}let mut __ext_present = [false; {n_known}];");
    for (idx, item) in s.ext_items.iter().enumerate() {
        match item {
            ExtItemModel::Standalone(f) => {
                let fname = &field_names[f.member_offset];
                let _ = writeln!(out, "{indent}__ext_present[{idx}] = self.{fname}.is_some();");
            }
            ExtItemModel::Group { fields, .. } => {
                let grp_fields: Vec<(crate::codegen::model::OptionalRepr, String)> = fields
                    .iter()
                    .map(|f| (f.opt_repr, format!("self.{}", field_names[f.member_offset])))
                    .collect();
                let cond = format_any_present_expr(&grp_fields);
                let _ = writeln!(out, "{indent}__ext_present[{idx}] = {cond};");
            }
        }
    }
    let _ = writeln!(
        out,
        "{indent}let _ = encode_normally_small_length(writer, {n_known})?;"
    );
    let _ = writeln!(out, "{indent}for &__b in &__ext_present {{");
    let _ = writeln!(out, "{indent}    encode_bool(writer, __b)?;");
    let _ = writeln!(out, "{indent}}}");

    for (idx, item) in s.ext_items.iter().enumerate() {
        let pred_id = (tid.as_u32().wrapping_mul(31) ^ (idx as u32)) & 1023;
        let _ = writeln!(out, "{indent}if __ext_present[{idx}] {{");
        let _ = writeln!(
            out,
            "{indent}    encode_open_type_predicted_dyn(writer, {pred_id}, predictor, &mut |__sub, __pred| {{"
        );
        let _ = writeln!(out, "{indent}        let _ = __pred;");
        match item {
            ExtItemModel::Standalone(f) => {
                let fname = &field_names[f.member_offset];
                let indirect = f.storage != EdgeStorage::Inline;
                let if_head = opt_if_let_some_head(f.opt_repr, &format!("self.{fname}"));
                let _ = writeln!(out, "{indent}        {if_head} {{");
                let stmt =
                    ctx.emit_encode_value_stmt(f.type_id, indirect, "v", "__sub", "__pred");
                let _ = writeln!(out, "{indent}            {stmt}");
                let _ = writeln!(out, "{indent}        }}");
            }
            ExtItemModel::Group {
                fields,
                preamble_bits,
                ..
            } => {
                let pb = usize::from(*preamble_bits);
                if pb > 0 {
                    let _ = writeln!(out, "{indent}        let mut __gp: u64 = 0;");
                    for f in fields {
                        if f.has_preamble_bit {
                            let fname = &field_names[f.member_offset];
                            let _ = writeln!(
                                out,
                                "{indent}        __gp = (__gp << 1) | (self.{fname}.is_some() as u64);"
                            );
                        }
                    }
                    let _ = writeln!(out, "{indent}        __sub.write_bits(__gp, {pb})?;");
                }
                for f in fields {
                    let fname = &field_names[f.member_offset];
                    let indirect = f.storage != EdgeStorage::Inline;
                    let stmt =
                        ctx.emit_encode_value_stmt(f.type_id, indirect, "v", "__sub", "__pred");
                    if f.has_preamble_bit {
                        let if_head = opt_if_let_some_head(f.opt_repr, &format!("self.{fname}"));
                        let _ = writeln!(out, "{indent}        {if_head} {{ {stmt} }}");
                    } else {
                        let unwrap_ind = format!("{indent}        ");
                        emit_opt_unwrap_let_stmt(
                            out,
                            f.opt_repr,
                            &format!("self.{fname}"),
                            &unwrap_ind,
                        );
                        let _ = writeln!(out, "{indent}        {stmt}");
                    }
                }
            }
        }
        let _ = writeln!(out, "{indent}        Ok(())");
        let _ = writeln!(out, "{indent}    }})?;");
        let _ = writeln!(out, "{indent}}}");
    }
}
