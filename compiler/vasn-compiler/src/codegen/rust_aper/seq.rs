#![allow(unused_imports)]

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

use vasn_ir::{
    AlphabetId, AperRegime, AperTypeDesc, IrTables, MemberEntry, NO_PAYLOAD, StorageRepr,
    TypeFlags, TypeId, TypeKind, EmitMode,
};

use crate::codegen::planner::{
    BoxEdge, CodegenPlan, is_inline_bit_string, is_inline_octet_string, open_type_ioc_set,
    resolve_alias, seq_member_open_type_key, table_ioc_key_kind,
};
use crate::codegen::profile::{CodegenConfig, CodegenError, GeneratedCode};
use crate::codegen::rust_common::{
    FusedBitField, FusedBitKind, IntScalar, NameRegistry, RuntimeIrTables, SeqExtItem,
    SparsePreambleRun, bit_string_scalar, compute_stats, emit_arena_slice_helper,
    emit_runtime_ir_tables, emit_type_definitions, emit_wide_preamble_encode_and_scan,
    int_constrained_bounds, int_scalar_for, partition_seq_extensions, rust_type_expr,
    should_outline_extensions, size_bounds_of, sparse_preamble_u64_rem_expr, to_snake_case,
};


use super::*;
use super::choice::*;
use super::expr::*;
use super::table_builder::*;
use super::table_classify::*;

pub(super) fn emit_enum_codec(
    out: &mut String,
    ctx: &AperEmitCtx<'_, '_, '_>,
    tid: TypeId,
    export_pub: bool,
) {
    let desc = ctx.tables.aper_types[tid.index()];
    let name = ctx.names.type_name(tid);
    let variants = &ctx.names.enum_variants[&tid];
    let root_cnt = desc.payload_count as u32;
    let ext_cnt = desc.ext_count as u32;
    let extensible = desc.is_extensible();
    let vis = if export_pub { "pub " } else { "" };
    let inline_attr = if ctx.plan.is_hot(tid) {
        "#[inline(always)]"
    } else {
        "#[inline]"
    };

    if !export_pub {
        let _ = writeln!(out, "#[allow(dead_code)]");
    }
    let _ = writeln!(out, "impl {name} {{");
    if !extensible && root_cnt == 1 {
        let vname = &variants[0];
        let _ = writeln!(out, "    #[inline(always)]");
        let _ = writeln!(
            out,
            "    {vis}fn decode<'a>(_reader: &mut BitReader<'a>, _arena: &mut BumpArena<'a>) -> Result<Self, CodecError> {{"
        );
        let _ = writeln!(out, "        Ok(Self::{vname})");
        let _ = writeln!(out, "    }}\n");
        let _ = writeln!(out, "    #[inline(always)]");
        let _ = writeln!(
            out,
            "    {vis}fn encode(&self, _writer: &mut BitWriter<'_>, _predictor: &mut OpenTypeLenPredictor) -> Result<(), CodecError> {{"
        );
        let _ = writeln!(out, "        Ok(())");
        let _ = writeln!(out, "    }}");
        let _ = writeln!(out, "}}\n");
        return;
    }
    let _ = writeln!(out, "    {inline_attr}");
    let _ = writeln!(
        out,
        "    {vis}fn decode<'a>(reader: &mut BitReader<'a>, _arena: &mut BumpArena<'a>) -> Result<Self, CodecError> {{"
    );
    let _ = writeln!(
        out,
        "        match decode_enumerated(reader, {root_cnt}, {extensible})? {{"
    );
    for (i, vname) in variants.iter().take(root_cnt as usize).enumerate() {
        let _ = writeln!(out, "            EnumIndex::Root({i}) => Ok(Self::{vname}),");
    }
    if extensible {
        for (e, vname) in variants
            .iter()
            .skip(root_cnt as usize)
            .take(ext_cnt as usize)
            .enumerate()
        {
            let _ = writeln!(
                out,
                "            EnumIndex::Extension({e}) => Ok(Self::{vname}),"
            );
        }
        let _ = writeln!(
            out,
            "            EnumIndex::Extension(idx) => Ok(Self::UnknownExt(idx)),"
        );
    }
    let _ = writeln!(out, "            _ => Err(CodecError::InvalidEnumIndex),");
    let _ = writeln!(out, "        }}");
    let _ = writeln!(out, "    }}\n");

    let _ = writeln!(out, "    {inline_attr}");
    let _ = writeln!(
        out,
        "    {vis}fn encode(&self, writer: &mut BitWriter<'_>, _predictor: &mut OpenTypeLenPredictor) -> Result<(), CodecError> {{"
    );
    let _ = writeln!(out, "        let idx = match *self {{");
    for (i, vname) in variants.iter().take(root_cnt as usize).enumerate() {
        let _ = writeln!(out, "            Self::{vname} => EnumIndex::Root({i}),");
    }
    if extensible {
        for (e, vname) in variants
            .iter()
            .skip(root_cnt as usize)
            .take(ext_cnt as usize)
            .enumerate()
        {
            let _ = writeln!(
                out,
                "            Self::{vname} => EnumIndex::Extension({e}),"
            );
        }
        let _ = writeln!(
            out,
            "            Self::UnknownExt(e) => EnumIndex::Extension(e),"
        );
    }
    let _ = writeln!(out, "        }};");
    let _ = writeln!(
        out,
        "        encode_enumerated(writer, idx, {root_cnt}, {extensible})"
    );
    let _ = writeln!(out, "    }}");
    if export_pub {
        emit_pdu_convenience_methods(out, false, false);
    }
    let _ = writeln!(out, "}}\n");
}

// ---------------------------------------------------------------------------
// SEQUENCE / SET Codec Emission (Table / Unrolled)
// ---------------------------------------------------------------------------

pub(super) fn emit_seq_codec(
    out: &mut String,
    ctx: &AperEmitCtx<'_, '_, '_>,
    tid: TypeId,
    export_pub: bool,
) {
    let name = ctx.names.type_name(tid);
    let has_lt = ctx.plan.has_lifetime(tid);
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

    let is_recursive = ctx.plan.is_recursive(tid);

    // Table-eligible: 1-line delegation to trusted `decode_struct_into_trusted` / `encode_struct_trusted`!
    if let Some(&struct_idx) = ctx.struct_indices.get(&tid) {
        let is_root = ctx
            .plan
            .roots
            .iter()
            .any(|&r| r == tid || resolve_alias(ctx.tables, r) == tid);
        let wrapper_inline_attr = if is_root || is_recursive {
            "#[inline(never)]"
        } else {
            "#[inline]"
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
                "        // SAFETY: `Self` is `#[repr(C)]` and `APER_TABLE_SCHEMA.structs[{struct_idx}]` was"
            );
            let _ = writeln!(
                out,
                "        // generated in lockstep and compile-time asserted by `vasn-compiler`; caller validated `dst`."
            );
            let _ = writeln!(
                out,
                "        let __res = unsafe {{ decode_struct_into_trusted(reader, arena, &APER_TABLE_SCHEMA, {struct_idx}, dst.cast::<u8>(), 0) }};"
            );
            let _ = writeln!(out, "        reader.exit_depth();");
            let _ = writeln!(out, "        __res");
        } else {
            let _ = writeln!(
                out,
                "        // SAFETY: `Self` is `#[repr(C)]` and `APER_TABLE_SCHEMA.structs[{struct_idx}]` was"
            );
            let _ = writeln!(
                out,
                "        // generated in lockstep and compile-time asserted by `vasn-compiler`; caller validated `dst`."
            );
            let _ = writeln!(
                out,
                "        unsafe {{ decode_struct_into_trusted(reader, arena, &APER_TABLE_SCHEMA, {struct_idx}, dst.cast::<u8>(), 0) }}"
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
            "        // SAFETY: `Self` is `#[repr(C)]` and `APER_TABLE_SCHEMA.structs[{struct_idx}]`, its"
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
            "        unsafe {{ encode_struct_trusted(writer, predictor, &APER_TABLE_SCHEMA, {struct_idx}, self) }}"
        );
        let _ = writeln!(out, "    }}");
        if export_pub {
            emit_pdu_convenience_methods(out, has_lt, true);
        }
        let _ = writeln!(out, "}}\n");
        return;
    }

    // Unrolled (SIMD and/or HOT) or Table fallback (known extensions / keyed OpenTypes).
    let desc = ctx.tables.aper_types[tid.index()];
    let tier = ctx.plan.emit_mode_of(tid);
    let is_hot = ctx.plan.is_hot(tid);
    let outline_ext = should_outline_extensions(ctx.tables, ctx.plan, tid);
    let start = desc.payload_start as usize;
    let root_cnt = usize::from(desc.payload_count);
    let ext_cnt = usize::from(desc.ext_count);
    let total = root_cnt + ext_cnt;
    let inline_attr = match tier {
        EmitMode::Table => "#[inline(never)]",
        EmitMode::Unrolled => {
            if is_hot && !is_recursive && root_cnt <= 8 && ext_cnt == 0 {
                "#[inline(always)]"
            } else {
                "#[inline]"
            }
        }
    };

    let extensible = desc.is_extensible();
    let field_names = &ctx.names.field_names[&tid];
    let ext_items = partition_seq_extensions(ctx.tables, tid);
    let opt_root_indices: Vec<usize> = (0..root_cnt)
        .filter(|&i| ctx.tables.members[start + i].has_preamble_bit())
        .collect();
    let opt_count = opt_root_indices.len();

    let fused_runs = ctx.plan.fused_runs_of(tid);
    let fused_by_start: BTreeMap<usize, (&Vec<_>, u32)> = fused_runs
        .iter()
        .map(|(s, run, bits)| (*s, (run, *bits)))
        .collect();
    let sparse_runs = ctx.plan.sparse_preamble_runs_of(tid);
    let sparse_by_start: BTreeMap<usize, &SparsePreambleRun> = sparse_runs
        .iter()
        .map(|r| (r.member_start, r))
        .collect();

    if !export_pub {
        let _ = writeln!(out, "#[allow(dead_code)]");
    }
    let _ = writeln!(out, "{impl_hdr} {{");

    // --- PRIMARY ZERO-COPY IN-PLACE `__decode_into` ---
    let _ = writeln!(out, "    #[allow(dead_code)]");
    let _ = writeln!(out, "    {inline_attr}");
    let _ = writeln!(out, "    {dec_into_sig} {{");
    if is_recursive {
        let _ = writeln!(out, "        reader.enter_depth()?;");
        let _ = writeln!(out, "        let __res: Result<(), CodecError> = (|| {{");
    }
    let _ = writeln!(out, "        let _ = (&reader, &arena, dst);");

    // Root extension bit + OPTIONAL/DEFAULT preamble bitmap (fused when 1..=63 opt fields).
    if extensible && opt_count > 0 && opt_count <= 63 {
        let total_hdr_bits = opt_count + 1;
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
            if !sparse_runs.is_empty() {
                let _ = writeln!(out, "        let mut __present_idx = [0u16; {opt_count}];");
                let _ = writeln!(
                    out,
                    "        let __present_len = vasn_simd::ops::preamble::extract_set_indices(&preamble, {opt_count}, &mut __present_idx);"
                );
            }
        }
    }

    // Decode root fields in-place (with FixedBitWindow and SparsePreamble fusion when available).
    let mut i = 0usize;
    let mut opt_pos_map = BTreeMap::new();
    for (p, &m_idx) in opt_root_indices.iter().enumerate() {
        opt_pos_map.insert(m_idx, p);
    }

    while i < root_cnt {
        if let Some((run, total_bits)) = fused_by_start.get(&i) {
            let shift = 64 - total_bits;
            let _ = writeln!(
                out,
                "        let __win: u64 = reader.read_bits({total_bits})? << {shift};"
            );
            for f in *run {
                let fname = &field_names[f.member_offset];
                let _ = write!(
                    out,
                    "        /* SAFETY: `dst` is aligned and writable for `Self`. */ unsafe {{ core::ptr::addr_of_mut!((*dst).{fname}).write("
                );
                emit_fused_decode_value(out, ctx, f, 0, "        ");
                let _ = writeln!(out, "); }}");
            }
            i += run.len();
            continue;
        }

        if let Some(&srun) = sparse_by_start.get(&i) {
            let _ = writeln!(
                out,
                "        // SAFETY: `dst` is aligned and writable; initialize optional slots as absent."
            );
            let _ = writeln!(out, "        unsafe {{");
            for k in 0..srun.member_count {
                let m_idx = srun.member_start + k;
                let fname = &field_names[m_idx];
                if ctx.plan.is_arena_ref_member(tid, m_idx) {
                    let _ = writeln!(
                        out,
                        "            core::ptr::addr_of_mut!((*dst).{fname}).write(None);"
                    );
                } else {
                    let _ = writeln!(
                        out,
                        "            AsnOpt::write_none_at(core::ptr::addr_of_mut!((*dst).{fname}));"
                    );
                }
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
                    let m = ctx.tables.members[start + m_idx];
                    let fname = &field_names[m_idx];
                    let arena_ref = ctx.plan.is_arena_ref_member(tid, m_idx);
                    if arena_ref {
                        let inner_ty = rust_type_expr(
                            ctx.tables,
                            ctx.plan,
                            ctx.names,
                            m.type_id,
                            false,
                            "'a",
                        );
                        let inner_stmt = emit_decode_unboxed_into_stmt(
                            ctx,
                            resolve_alias(ctx.tables, m.type_id),
                            "__p",
                            "reader",
                            "arena",
                        );
                        let _ = writeln!(
                            out,
                            "                {k} => {{ let __p = arena.alloc_uninit_ptr::<{inner_ty}>()?; {inner_stmt} unsafe {{ core::ptr::addr_of_mut!((*dst).{fname}).write(Some(&*__p)); }} }}"
                        );
                    } else {
                        let boxed = ctx.plan.is_boxed(tid, BoxEdge::Member(m_idx));
                        let into_stmt = emit_decode_into_stmt(
                            ctx,
                            m.type_id,
                            boxed,
                            "__val_ptr",
                            "reader",
                            "arena",
                        );
                        let _ = writeln!(
                            out,
                            "                {k} => {{ let __slot = unsafe {{ core::ptr::addr_of_mut!((*dst).{fname}) }}; let __val_ptr = unsafe {{ AsnOpt::some_payload_ptr(__slot) }}; {into_stmt} unsafe {{ AsnOpt::mark_some_at(__slot); }} }}"
                        );
                    }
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
                for k in 0..srun.member_count {
                    let m_idx = srun.member_start + k;
                    let m = ctx.tables.members[start + m_idx];
                    let fname = &field_names[m_idx];
                    let arena_ref = ctx.plan.is_arena_ref_member(tid, m_idx);
                    if arena_ref {
                        let inner_ty = rust_type_expr(
                            ctx.tables,
                            ctx.plan,
                            ctx.names,
                            m.type_id,
                            false,
                            "'a",
                        );
                        let inner_stmt = emit_decode_unboxed_into_stmt(
                            ctx,
                            resolve_alias(ctx.tables, m.type_id),
                            "__p",
                            "reader",
                            "arena",
                        );
                        let _ = writeln!(
                            out,
                            "{indent}    {k} => {{ let __p = arena.alloc_uninit_ptr::<{inner_ty}>()?; {inner_stmt} unsafe {{ core::ptr::addr_of_mut!((*dst).{fname}).write(Some(&*__p)); }} }}"
                        );
                    } else {
                        let boxed = ctx.plan.is_boxed(tid, BoxEdge::Member(m_idx));
                        let into_stmt = emit_decode_into_stmt(
                            ctx,
                            m.type_id,
                            boxed,
                            "__val_ptr",
                            "reader",
                            "arena",
                        );
                        let _ = writeln!(
                            out,
                            "{indent}    {k} => {{ let __slot = unsafe {{ core::ptr::addr_of_mut!((*dst).{fname}) }}; let __val_ptr = unsafe {{ AsnOpt::some_payload_ptr(__slot) }}; {into_stmt} unsafe {{ AsnOpt::mark_some_at(__slot); }} }}"
                        );
                    }
                }
                let _ = writeln!(out, "{indent}    _ => unreachable!(),");
                let _ = writeln!(out, "{indent}}}");
                if has_guard {
                    let _ = writeln!(out, "            }}");
                }
                let _ = writeln!(out, "        }}");
            }
            i += srun.member_count;
            continue;
        }

        let m = ctx.tables.members[start + i];
        let fname = &field_names[i];
        let arena_ref = ctx.plan.is_arena_ref_member(tid, i);
        let boxed_non_arena = ctx.plan.is_boxed(tid, BoxEdge::Member(i)) && !arena_ref;

        let emit_field_into = |target_ptr: &str, force_unboxed: bool| -> String {
            let eff_boxed = if force_unboxed {
                false
            } else {
                boxed_non_arena || arena_ref
            };
            if let Some((key_idx, _sid)) = seq_member_open_type_key(ctx.tables, tid, i) {
                let key_fname = &field_names[key_idx];
                let key_m = ctx.tables.members[start + key_idx];
                let key_expr = open_type_key_expr(ctx.tables, key_fname, &key_m, false);
                let ot_tid = resolve_alias(ctx.tables, m.type_id);
                let ot_name = ctx.names.type_name(ot_tid);
                if eff_boxed {
                    let ot_ty = rust_type_expr(ctx.tables, ctx.plan, ctx.names, m.type_id, false, "'a");
                    format!(
                        "{{ let __key = {key_expr}; let __p = arena.alloc_uninit_ptr::<{ot_ty}>()?; /* SAFETY: `__p` is aligned in `arena` for `'a`. */ unsafe {{ {ot_name}::__decode_with_key_into(reader, arena, __key, __p)?; ({target_ptr}).write(&*__p); }} }}"
                    )
                } else {
                    format!(
                        "{{ let __key = {key_expr}; /* SAFETY: `{target_ptr}` is aligned and writable for `{ot_name}`. */ unsafe {{ {ot_name}::__decode_with_key_into(reader, arena, __key, {target_ptr})?; }} }}"
                    )
                }
            } else {
                emit_decode_into_stmt(ctx, m.type_id, eff_boxed, target_ptr, "reader", "arena")
            }
        };

        if let Some(&opt_pos) = opt_pos_map.get(&i) {
            let pres_cond = if opt_count <= 64 {
                format!("((preamble >> {}) & 1) != 0", opt_count - 1 - opt_pos)
            } else {
                format!(
                    "((preamble[{}] >> {}) & 1) != 0",
                    opt_pos >> 3,
                    7 - (opt_pos & 7)
                )
            };
            if arena_ref {
                let inner_ty =
                    rust_type_expr(ctx.tables, ctx.plan, ctx.names, m.type_id, false, "'a");
                let inner_stmt = emit_field_into("__p", true);
                let _ = writeln!(
                    out,
                    "        {{ let __slot = unsafe {{ core::ptr::addr_of_mut!((*dst).{fname}) }}; if {pres_cond} {{ let __p = arena.alloc_uninit_ptr::<{inner_ty}>()?; {inner_stmt} unsafe {{ __slot.write(Some(&*__p)); }} }} else {{ unsafe {{ __slot.write(None); }} }} }}"
                );
            } else {
                let into_stmt = emit_field_into("__val_ptr", false);
                let _ = writeln!(
                    out,
                    "        {{ let __slot = unsafe {{ core::ptr::addr_of_mut!((*dst).{fname}) }}; if {pres_cond} {{ let __val_ptr = unsafe {{ AsnOpt::some_payload_ptr(__slot) }}; {into_stmt} unsafe {{ AsnOpt::mark_some_at(__slot); }} }} else {{ unsafe {{ AsnOpt::write_none_at(__slot); }} }} }}"
                );
            }
        } else {
            let into_stmt = emit_field_into("__slot", false);
            let _ = writeln!(
                out,
                "        {{ let __slot = unsafe {{ core::ptr::addr_of_mut!((*dst).{fname}) }}; {into_stmt} }}"
            );
        }
        i += 1;
    }

    // Initialize extension fields as absent (1 byte for AsnOpt, 8 bytes for Option<&'a T>).
    if root_cnt < total {
        let _ = writeln!(
            out,
            "        // SAFETY: `dst` is aligned and writable; initialize each extension slot as absent."
        );
        let _ = writeln!(out, "        unsafe {{");
        for (mo, fname) in field_names.iter().enumerate().take(total).skip(root_cnt) {
            if ctx.plan.is_arena_ref_member(tid, mo) {
                let _ = writeln!(
                    out,
                    "            core::ptr::addr_of_mut!((*dst).{fname}).write(None);"
                );
            } else {
                let _ = writeln!(
                    out,
                    "            AsnOpt::write_none_at(core::ptr::addr_of_mut!((*dst).{fname}));"
                );
            }
        }
        let _ = writeln!(out, "        }}");
    }

    if extensible {
        if ext_items.is_empty() {
            let _ = writeln!(out, "        if has_extensions {{");
            let _ = writeln!(out, "            skip_unknown_extensions(reader)?;");
            let _ = writeln!(out, "        }}");
        } else if outline_ext {
            // Hot-path cold-branch outlining: pass `dst` directly (only 3 pointer registers!).
            let _ = writeln!(out, "        if has_extensions {{");
            let _ = writeln!(
                out,
                "            // SAFETY: `dst` is aligned and writable for `Self` and all extension slots are absent."
            );
            let _ = writeln!(
                out,
                "            unsafe {{ Self::__decode_extensions_cold(reader, arena, dst)?; }}"
            );
            let _ = writeln!(out, "        }}");
        } else {
            let _ = writeln!(out, "        if has_extensions {{");
            emit_seq_extensions_decode_inner(out, ctx, tid, &ext_items, "            ");
            let _ = writeln!(out, "        }}");
        }
    }

    let _ = writeln!(out, "        Ok(())");
    if is_recursive {
        let _ = writeln!(out, "        }})();");
        let _ = writeln!(out, "        reader.exit_depth();");
        let _ = writeln!(out, "        __res");
    }
    let _ = writeln!(out, "    }}\n");

    // Emit #[cold] #[inline(never)] extension decode helper when outlining is active.
    if outline_ext && extensible && !ext_items.is_empty() {
        let _ = writeln!(out, "    #[cold]");
        let _ = writeln!(out, "    #[inline(never)]");
        let lt_gen = if has_lt { "" } else { "<'a>" };
        let _ = writeln!(
            out,
            "    unsafe fn __decode_extensions_cold{lt_gen}(reader: &mut BitReader<'a>, arena: &mut BumpArena<'a>, dst: *mut Self) -> Result<(), CodecError> {{"
        );
        emit_seq_extensions_decode_inner(out, ctx, tid, &ext_items, "        ");
        let _ = writeln!(out, "        Ok(())");
        let _ = writeln!(out, "    }}\n");
    }

    // --- ENCODE ---
    let _ = writeln!(out, "    {inline_attr}");
    let _ = writeln!(
        out,
        "    {vis}fn encode(&self, writer: &mut BitWriter<'_>, predictor: &mut OpenTypeLenPredictor) -> Result<(), CodecError> {{"
    );
    let _ = writeln!(out, "        let _ = (&writer, &predictor);");

    // Root extension bit + OPTIONAL/DEFAULT preamble bitmap (fused when 1..=63 opt fields).
    if extensible && opt_count > 0 && opt_count <= 63 {
        if ext_items.is_empty() {
            let _ = writeln!(out, "        let mut preamble: u64 = 0;");
        } else {
            let mut any_parts = Vec::new();
            for fname in &field_names[root_cnt..total] {
                any_parts.push(format!("self.{fname}.is_some()"));
            }
            let _ = writeln!(
                out,
                "        let has_extensions = {};",
                any_parts.join(" || ")
            );
            let _ = writeln!(out, "        let mut preamble: u64 = has_extensions as u64;");
        }
        for &m_idx in &opt_root_indices {
            let fname = &field_names[m_idx];
            let _ = writeln!(
                out,
                "        preamble = (preamble << 1) | (self.{fname}.is_some() as u64);"
            );
        }
        let _ = writeln!(
            out,
            "        writer.write_bits(preamble, {})?;",
            opt_count + 1
        );
    } else {
        if extensible {
            if ext_items.is_empty() {
                let _ = writeln!(out, "        encode_bool(writer, false)?;");
            } else {
                let mut any_parts = Vec::new();
                for fname in &field_names[root_cnt..total] {
                    any_parts.push(format!("self.{fname}.is_some()"));
                }
                let _ = writeln!(
                    out,
                    "        let has_extensions = {};",
                    any_parts.join(" || ")
                );
                let _ = writeln!(out, "        encode_bool(writer, has_extensions)?;");
            }
        }

        if opt_count > 0 && opt_count <= 64 {
            let _ = writeln!(out, "        let mut preamble: u64 = 0;");
            for &m_idx in &opt_root_indices {
                let fname = &field_names[m_idx];
                let _ = writeln!(
                    out,
                    "        preamble = (preamble << 1) | (self.{fname}.is_some() as u64);"
                );
            }
            let _ = writeln!(out, "        writer.write_bits(preamble, {opt_count})?;");
        } else if opt_count > 64 {
            if !sparse_runs.is_empty() {
                emit_wide_preamble_encode_and_scan(out, &opt_root_indices, field_names);
            } else {
                for &m_idx in &opt_root_indices {
                    let fname = &field_names[m_idx];
                    let _ = writeln!(out, "        writer.write_bit(self.{fname}.is_some())?;");
                }
            }
        }
    }

    // Encode root fields.
    let mut i = 0usize;
    while i < root_cnt {
        if let Some((run, total_bits)) = fused_by_start.get(&i) {
            let shift = 64 - total_bits;
            let _ = writeln!(out, "        let mut __win: u64 = 0;");
            for f in *run {
                let fname = &field_names[f.member_offset];
                emit_fused_field_encode(out, ctx, &format!("self.{fname}"), f, 0);
            }
            let _ = writeln!(
                out,
                "        writer.write_bits(__win >> {shift}, {total_bits})?;"
            );
            i += run.len();
            continue;
        }

        if let Some(&srun) = sparse_by_start.get(&i) {
            if opt_count <= 64 {
                let rem_expr = sparse_preamble_u64_rem_expr(opt_count, srun);
                let _ = writeln!(out, "        let mut __rem: u64 = {rem_expr};");
                let _ = writeln!(out, "        while __rem != 0 {{");
                let _ = writeln!(out, "            let __idx = __rem.leading_zeros();");
                let _ = writeln!(out, "            __rem ^= 1u64 << (63 - __idx);");
                let _ = writeln!(out, "            match __idx {{");
                for k in 0..srun.member_count {
                    let m_idx = srun.member_start + k;
                    let m = ctx.tables.members[start + m_idx];
                    let fname = &field_names[m_idx];
                    let boxed = ctx.plan.is_boxed(tid, BoxEdge::Member(m_idx))
                        || ctx.plan.is_arena_ref_member(tid, m_idx);
                    let stmt = emit_encode_value_stmt(
                        ctx,
                        m.type_id,
                        boxed,
                        "v",
                        "writer",
                        "predictor",
                        false,
                    );
                    if stmt.is_empty() {
                        let _ = writeln!(out, "                {k} => {{}}");
                    } else {
                        let _ = writeln!(
                            out,
                            "                {k} => {{ if let Some(v) = self.{fname}.as_ref() {{ {stmt} }} }}"
                        );
                    }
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
                for k in 0..srun.member_count {
                    let m_idx = srun.member_start + k;
                    let m = ctx.tables.members[start + m_idx];
                    let fname = &field_names[m_idx];
                    let boxed = ctx.plan.is_boxed(tid, BoxEdge::Member(m_idx))
                        || ctx.plan.is_arena_ref_member(tid, m_idx);
                    let stmt = emit_encode_value_stmt(
                        ctx,
                        m.type_id,
                        boxed,
                        "v",
                        "writer",
                        "predictor",
                        false,
                    );
                    if stmt.is_empty() {
                        let _ = writeln!(out, "{indent}    {k} => {{}}");
                    } else {
                        let _ = writeln!(
                            out,
                            "{indent}    {k} => {{ if let Some(v) = self.{fname}.as_ref() {{ {stmt} }} }}"
                        );
                    }
                }
                let _ = writeln!(out, "{indent}    _ => unreachable!(),");
                let _ = writeln!(out, "{indent}}}");
                if has_guard {
                    let _ = writeln!(out, "            }}");
                }
                let _ = writeln!(out, "        }}");
            }
            i += srun.member_count;
            continue;
        }

        let m = ctx.tables.members[start + i];
        let fname = &field_names[i];
        let boxed = ctx.plan.is_boxed(tid, BoxEdge::Member(i))
            || ctx.plan.is_arena_ref_member(tid, i);

        if let Some((key_idx, _sid)) = seq_member_open_type_key(ctx.tables, tid, i) {
            let key_fname = &field_names[key_idx];
            let key_m = ctx.tables.members[start + key_idx];
            let key_expr = open_type_key_expr(ctx.tables, key_fname, &key_m, true);
            if m.has_preamble_bit() {
                let _ = writeln!(out, "        if let Some(v) = self.{fname}.as_ref() {{");
                let _ = writeln!(
                    out,
                    "            v.encode_with_key(writer, predictor, {key_expr})?;"
                );
                let _ = writeln!(out, "        }}");
            } else {
                let _ = writeln!(
                    out,
                    "        self.{fname}.encode_with_key(writer, predictor, {key_expr})?;"
                );
            }
        } else if m.has_preamble_bit() {
            let stmt = emit_encode_value_stmt(
                ctx,
                m.type_id,
                boxed,
                "v",
                "writer",
                "predictor",
                false,
            );
            if !stmt.is_empty() {
                let _ = writeln!(out, "        if let Some(v) = self.{fname}.as_ref() {{");
                let _ = writeln!(out, "            {stmt}");
                let _ = writeln!(out, "        }}");
            }
        } else {
            let stmt = emit_encode_value_stmt(
                ctx,
                m.type_id,
                boxed,
                &format!("&self.{fname}"),
                "writer",
                "predictor",
                false,
            );
            let _ = writeln!(out, "        {stmt}");
        }
        i += 1;
    }

    // Encode present extension additions (`X.691 §19.7–§19.9`).
    if extensible && !ext_items.is_empty() {
        if outline_ext {
            let _ = writeln!(out, "        if has_extensions {{");
            let _ = writeln!(out, "            self.__encode_extensions_cold(writer, predictor)?;");
            let _ = writeln!(out, "        }}");
        } else {
            let _ = writeln!(out, "        if has_extensions {{");
            emit_seq_extensions_encode_body(out, ctx, tid, &ext_items, "            ");
            let _ = writeln!(out, "        }}");
        }
    }

    let _ = writeln!(out, "        Ok(())");
    let _ = writeln!(out, "    }}");

    if outline_ext && extensible && !ext_items.is_empty() {
        let _ = writeln!(out, "\n    #[cold]");
        let _ = writeln!(out, "    #[inline(never)]");
        let _ = writeln!(
            out,
            "    fn __encode_extensions_cold(&self, writer: &mut BitWriter<'_>, predictor: &mut OpenTypeLenPredictor) -> Result<(), CodecError> {{"
        );
        emit_seq_extensions_encode_body(out, ctx, tid, &ext_items, "        ");
        let _ = writeln!(out, "        Ok(())");
        let _ = writeln!(out, "    }}");
    }

    if export_pub {
        emit_pdu_convenience_methods(out, has_lt, true);
    }
    let _ = writeln!(out, "}}\n");
}

pub(super) fn emit_seq_extensions_decode_inner(
    out: &mut String,
    ctx: &AperEmitCtx<'_, '_, '_>,
    tid: TypeId,
    ext_items: &[SeqExtItem],
    indent: &str,
) {
    let desc = ctx.tables.aper_types[tid.index()];
    let start = desc.payload_start as usize;
    let field_names = &ctx.names.field_names[&tid];
    let n_known = ext_items.len();

    let _ = writeln!(
        out,
        "{indent}let __ext_n = match decode_normally_small_length(reader)? {{"
    );
    let _ = writeln!(out, "{indent}    UnconstrainedLen::Complete(n) => n,");
    let _ = writeln!(
        out,
        "{indent}    UnconstrainedLen::Fragment(_) => return Err(CodecError::InvalidFragmentation),"
    );
    let _ = writeln!(out, "{indent}}};");
    let _ = writeln!(out, "{indent}let mut __ext_present = [false; {n_known}];");
    let _ = writeln!(out, "{indent}let mut __ext_unknown_count = 0usize;");
    let _ = writeln!(out, "{indent}for __k in 0..__ext_n {{");
    let _ = writeln!(out, "{indent}    let __b = decode_bool(reader)?;");
    let _ = writeln!(out, "{indent}    if __k < {n_known} {{");
    let _ = writeln!(out, "{indent}        __ext_present[__k] = __b;");
    let _ = writeln!(out, "{indent}    }} else if __b {{");
    let _ = writeln!(out, "{indent}        __ext_unknown_count += 1;");
    let _ = writeln!(out, "{indent}    }}");
    let _ = writeln!(out, "{indent}}}");

    let emit_ext_member_decode = |mo: usize| -> String {
        let m = ctx.tables.members[start + mo];
        let fname = &field_names[mo];
        let arena_ref = ctx.plan.is_arena_ref_member(tid, mo);
        if arena_ref {
            let inner_ty = rust_type_expr(ctx.tables, ctx.plan, ctx.names, m.type_id, false, "'a");
            let inner_stmt = emit_decode_unboxed_into_stmt(
                ctx,
                resolve_alias(ctx.tables, m.type_id),
                "__p",
                "&mut __sub",
                "arena",
            );
            format!(
                "{{ let __p = arena.alloc_uninit_ptr::<{inner_ty}>()?; {inner_stmt} unsafe {{ core::ptr::addr_of_mut!((*dst).{fname}).write(Some(&*__p)); }} }}"
            )
        } else {
            let boxed = ctx.plan.is_boxed(tid, BoxEdge::Member(mo));
            let into_stmt =
                emit_decode_into_stmt(ctx, m.type_id, boxed, "__val_ptr", "&mut __sub", "arena");
            format!(
                "{{ let __slot = unsafe {{ core::ptr::addr_of_mut!((*dst).{fname}) }}; let __val_ptr = unsafe {{ AsnOpt::some_payload_ptr(__slot) }}; {into_stmt} unsafe {{ AsnOpt::mark_some_at(__slot); }} }}"
            )
        }
    };

    for (idx, item) in ext_items.iter().enumerate() {
        let _ = writeln!(out, "{indent}if __ext_present[{idx}] {{");
        let _ = writeln!(
            out,
            "{indent}    let __raw = decode_open_type_slice(reader, arena)?;"
        );
        let _ = writeln!(out, "{indent}    let mut __sub = BitReader::new_with_depth(__raw, reader.depth());");
        match item {
            SeqExtItem::Standalone { member_offset } => {
                let stmt = emit_ext_member_decode(*member_offset);
                let _ = writeln!(out, "{indent}    {stmt}");
            }
            SeqExtItem::Group {
                member_offsets,
                preamble_bits,
                ..
            } => {
                let pb = usize::from(*preamble_bits);
                if pb > 0 {
                    let _ = writeln!(
                        out,
                        "{indent}    let __gp: u64 = __sub.read_bits({pb})?;"
                    );
                }
                let mut g_opt = 0usize;
                for &mo in member_offsets {
                    let m = ctx.tables.members[start + mo];
                    let stmt = emit_ext_member_decode(mo);
                    if m.has_preamble_bit() {
                        let shift = pb - 1 - g_opt;
                        g_opt += 1;
                        let _ = writeln!(
                            out,
                            "{indent}    if ((__gp >> {shift}) & 1) != 0 {stmt}"
                        );
                    } else {
                        let _ = writeln!(out, "{indent}    {stmt}");
                    }
                }
            }
        }
        let _ = writeln!(out, "{indent}}}");
    }

    let _ = writeln!(out, "{indent}for _ in 0..__ext_unknown_count {{");
    let _ = writeln!(out, "{indent}    skip_open_type(reader)?;");
    let _ = writeln!(out, "{indent}}}");
}

pub(super) fn emit_seq_extensions_encode_body(
    out: &mut String,
    ctx: &AperEmitCtx<'_, '_, '_>,
    tid: TypeId,
    ext_items: &[SeqExtItem],
    indent: &str,
) {
    let desc = ctx.tables.aper_types[tid.index()];
    let start = desc.payload_start as usize;
    let field_names = &ctx.names.field_names[&tid];
    let n_known = ext_items.len();

    let _ = writeln!(out, "{indent}let mut __ext_present = [false; {n_known}];");
    for (idx, item) in ext_items.iter().enumerate() {
        match item {
            SeqExtItem::Standalone { member_offset } => {
                let fname = &field_names[*member_offset];
                let _ = writeln!(out, "{indent}__ext_present[{idx}] = self.{fname}.is_some();");
            }
            SeqExtItem::Group { member_offsets, .. } => {
                let cond: Vec<String> = member_offsets
                    .iter()
                    .map(|&mo| format!("self.{}.is_some()", field_names[mo]))
                    .collect();
                let _ = writeln!(
                    out,
                    "{indent}__ext_present[{idx}] = {};",
                    cond.join(" || ")
                );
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

    for (idx, item) in ext_items.iter().enumerate() {
        let pred_id = (tid.as_u32().wrapping_mul(31) ^ (idx as u32)) & 1023;
        let _ = writeln!(out, "{indent}if __ext_present[{idx}] {{");
        let _ = writeln!(
            out,
            "{indent}    encode_open_type_predicted_dyn(writer, {pred_id}, predictor, &mut |__sub, __pred| {{"
        );
        let _ = writeln!(out, "{indent}        let _ = __pred;");
        match item {
            SeqExtItem::Standalone { member_offset } => {
                let mo = *member_offset;
                let m = ctx.tables.members[start + mo];
                let fname = &field_names[mo];
                let boxed = ctx.plan.is_boxed(tid, BoxEdge::Member(mo))
                    || ctx.plan.is_arena_ref_member(tid, mo);
                let _ = writeln!(
                    out,
                    "{indent}        if let Some(v) = self.{fname}.as_ref() {{"
                );
                let stmt = emit_encode_value_stmt(
                    ctx,
                    m.type_id,
                    boxed,
                    "v",
                    "__sub",
                    "__pred",
                    false,
                );
                let _ = writeln!(out, "{indent}            {stmt}");
                let _ = writeln!(out, "{indent}        }}");
            }
            SeqExtItem::Group {
                member_offsets,
                preamble_bits,
                ..
            } => {
                let pb = usize::from(*preamble_bits);
                if pb > 0 {
                    let _ = writeln!(out, "{indent}        let mut __gp: u64 = 0;");
                    for &mo in member_offsets {
                        let m = ctx.tables.members[start + mo];
                        if m.has_preamble_bit() {
                            let fname = &field_names[mo];
                            let _ = writeln!(
                                out,
                                "{indent}        __gp = (__gp << 1) | (self.{fname}.is_some() as u64);"
                            );
                        }
                    }
                    let _ = writeln!(out, "{indent}        __sub.write_bits(__gp, {pb})?;");
                }
                for &mo in member_offsets {
                    let m = ctx.tables.members[start + mo];
                    let fname = &field_names[mo];
                    let boxed = ctx.plan.is_boxed(tid, BoxEdge::Member(mo))
                        || ctx.plan.is_arena_ref_member(tid, mo);
                    let stmt = emit_encode_value_stmt(
                        ctx,
                        m.type_id,
                        boxed,
                        "v",
                        "__sub",
                        "__pred",
                        false,
                    );
                    if m.has_preamble_bit() {
                        let _ = writeln!(
                            out,
                            "{indent}        if let Some(v) = self.{fname}.as_ref() {{ {stmt} }}"
                        );
                    } else {
                        let _ = writeln!(
                            out,
                            "{indent}        let v = self.{fname}.as_ref().ok_or(CodecError::InvalidConstraint)?;"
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

// ---------------------------------------------------------------------------
// CHOICE Codec Emission
// ---------------------------------------------------------------------------

