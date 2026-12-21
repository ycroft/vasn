#![allow(unused_imports)]

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

use vasn_ir::{
    AlphabetId, IrTables, MemberEntry, NO_PAYLOAD, SimdOpHint, StorageRepr, TypeFlags, TypeId,
    TypeKind, EmitMode, UperRegime, UperTypeDesc,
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
    ctx: &UperEmitCtx<'_, '_, '_>,
    tid: TypeId,
    export_pub: bool,
) {
    let desc = ctx.tables.uper_types[tid.index()];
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
        "        encode_enumerated(writer, {root_cnt}, {extensible}, idx)"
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
    ctx: &UperEmitCtx<'_, '_, '_>,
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
                "        // SAFETY: `Self` is `#[repr(C)]` and `UPER_TABLE_SCHEMA.structs[{struct_idx}]` was"
            );
            let _ = writeln!(
                out,
                "        // generated in lockstep and compile-time asserted by `vasn-compiler`; caller validated `dst`."
            );
            let _ = writeln!(
                out,
                "        let __res = unsafe {{ decode_struct_into_trusted(reader, arena, &UPER_TABLE_SCHEMA, {struct_idx}, dst.cast::<u8>(), 0) }};"
            );
            let _ = writeln!(out, "        reader.exit_depth();");
            let _ = writeln!(out, "        __res");
        } else {
            let _ = writeln!(
                out,
                "        // SAFETY: `Self` is `#[repr(C)]` and `UPER_TABLE_SCHEMA.structs[{struct_idx}]` was"
            );
            let _ = writeln!(
                out,
                "        // generated in lockstep and compile-time asserted by `vasn-compiler`; caller validated `dst`."
            );
            let _ = writeln!(
                out,
                "        unsafe {{ decode_struct_into_trusted(reader, arena, &UPER_TABLE_SCHEMA, {struct_idx}, dst.cast::<u8>(), 0) }}"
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
            "        // SAFETY: `Self` is `#[repr(C)]` and `UPER_TABLE_SCHEMA.structs[{struct_idx}]`, its"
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
            "        unsafe {{ encode_struct_trusted(writer, predictor, &UPER_TABLE_SCHEMA, {struct_idx}, self) }}"
        );
        let _ = writeln!(out, "    }}");
        if export_pub {
            emit_pdu_convenience_methods(out, has_lt, true);
        }
        emit_batch_struct_window_methods(out, ctx, tid);
        let _ = writeln!(out, "}}\n");
        return;
    }

    let desc = ctx.tables.uper_types[tid.index()];
    let tier = ctx.plan.emit_mode_of(tid);
    let is_hot = ctx.plan.is_hot(tid);
    let outline_ext = should_outline_extensions(ctx.tables, ctx.plan, tid);
    let start = desc.payload_start as usize;
    let root_cnt = usize::from(desc.payload_count);
    let ext_cnt = usize::from(desc.ext_count);
    let total = root_cnt + ext_cnt;
    let dec_inline_attr = match tier {
        EmitMode::Table => "#[inline(never)]",
        EmitMode::Unrolled => {
            if is_hot && !is_recursive && root_cnt <= 8 && ext_cnt == 0 {
                "#[inline(always)]"
            } else {
                "#[inline]"
            }
        }
    };
    let enc_inline_attr = match tier {
        EmitMode::Table => "#[inline(never)]",
        EmitMode::Unrolled => {
            if is_hot && is_pure_leaf_uper_seq(ctx, tid) {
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
    let _ = writeln!(out, "    {dec_inline_attr}");
    let _ = writeln!(out, "    {dec_into_sig} {{");
    if is_recursive {
        let _ = writeln!(out, "        reader.enter_depth()?;");
        let _ = writeln!(out, "        let __res: Result<(), CodecError> = (|| {{");
    }
    let _ = writeln!(out, "        let _ = (&reader, &arena, dst);");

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

    let mut opt_pos_map = BTreeMap::new();
    for (p, &m_idx) in opt_root_indices.iter().enumerate() {
        opt_pos_map.insert(m_idx, p);
    }

    let mut i = 0usize;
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
            let all_unit_enum = opt_count <= 64
                && srun.member_count <= 64
                && (0..srun.member_count).all(|k| {
                    let m_idx = srun.member_start + k;
                    let m = ctx.tables.members[start + m_idx];
                    super::table_builder::is_opt_unit_enum_member(ctx, tid, m_idx, &m)
                });
            if all_unit_enum {
                let first_f = &field_names[srun.member_start];
                let shift = opt_count - srun.opt_bit_start - srun.member_count;
                let k = srun.member_count;
                let _ = writeln!(
                    out,
                    "        // SAFETY: `{k}` contiguous 2-byte `AsnOpt<UnitEnum>` slots starting at `{first_f}` (0 wire payload bits)."
                );
                let _ = writeln!(
                    out,
                    "        unsafe {{ vasn_simd::ops::bit_bool::unpack_bits_to_opt_u8(preamble >> {shift}, core::ptr::addr_of_mut!((*dst).{first_f}).cast::<u8>(), {k}); }}"
                );
                i += srun.member_count;
                continue;
            }
            // Initialize all optional slots in the sparse run with 1-byte `AsnOpt::None` writes
            // (never touching absent field payload bytes!).
            let _ = writeln!(
                out,
                "        // SAFETY: `dst` is aligned and writable; `write_none_at` writes only the 1-byte discriminant."
            );
            let _ = writeln!(out, "        unsafe {{");
            for k in 0..srun.member_count {
                let fname = &field_names[srun.member_start + k];
                let _ = writeln!(
                    out,
                    "            AsnOpt::write_none_at(core::ptr::addr_of_mut!((*dst).{fname}));"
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
                    let m = ctx.tables.members[start + m_idx];
                    let fname = &field_names[m_idx];
                    let boxed = ctx.plan.is_boxed(tid, BoxEdge::Member(m_idx));
                    let into_stmt =
                        emit_decode_into_stmt(ctx, m.type_id, boxed, "__val_ptr", "reader", "arena");
                    let _ = writeln!(
                        out,
                        "                {k} => {{ let __slot = unsafe {{ core::ptr::addr_of_mut!((*dst).{fname}) }}; let __val_ptr = unsafe {{ AsnOpt::some_payload_ptr(__slot) }}; {into_stmt} unsafe {{ AsnOpt::mark_some_at(__slot); }} }}"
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
                for k in 0..srun.member_count {
                    let m_idx = srun.member_start + k;
                    let m = ctx.tables.members[start + m_idx];
                    let fname = &field_names[m_idx];
                    let boxed = ctx.plan.is_boxed(tid, BoxEdge::Member(m_idx));
                    let into_stmt =
                        emit_decode_into_stmt(ctx, m.type_id, boxed, "__val_ptr", "reader", "arena");
                    let _ = writeln!(
                        out,
                        "{indent}    {k} => {{ let __slot = unsafe {{ core::ptr::addr_of_mut!((*dst).{fname}) }}; let __val_ptr = unsafe {{ AsnOpt::some_payload_ptr(__slot) }}; {into_stmt} unsafe {{ AsnOpt::mark_some_at(__slot); }} }}"
                    );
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

        // Collapse >= 4 consecutive OPTIONAL 1-variant `ENUMERATED` root fields (up to 64,
        // aligned to 4-lane / 8B min vector width on NEON D-reg / SSE4.2 / AVX2-xmm64)
        // into ONE 6-ISA `bit_bool::unpack_bits_to_opt_u8` call!
        if opt_count <= 64 {
            let mut u_end = i;
            while u_end < root_cnt
                && (u_end - i) < 64
                && !fused_by_start.contains_key(&u_end)
                && !sparse_by_start.contains_key(&u_end)
            {
                let m = ctx.tables.members[start + u_end];
                if !super::table_builder::is_opt_unit_enum_member(ctx, tid, u_end, &m) {
                    break;
                }
                u_end += 1;
            }
            let u_len = u_end - i;
            if u_len >= 4 {
                let first_f = &field_names[i];
                let opt_pos = opt_pos_map[&i];
                let shift = opt_count - opt_pos - u_len;
                let _ = writeln!(
                    out,
                    "        // SAFETY: `{u_len}` contiguous 2-byte `AsnOpt<UnitEnum>` slots starting at `{first_f}` (0 wire payload bits)."
                );
                let _ = writeln!(
                    out,
                    "        unsafe {{ vasn_simd::ops::bit_bool::unpack_bits_to_opt_u8(preamble >> {shift}, core::ptr::addr_of_mut!((*dst).{first_f}).cast::<u8>(), {u_len}); }}"
                );
                i = u_end;
                continue;
            }
        }

        let m = ctx.tables.members[start + i];
        let fname = &field_names[i];
        let boxed = ctx.plan.is_boxed(tid, BoxEdge::Member(i));
        let emit_field_into = |target_ptr: &str| -> String {
            if let Some((key_idx, _sid)) = seq_member_open_type_key(ctx.tables, tid, i) {
                let key_fname = &field_names[key_idx];
                let key_m = ctx.tables.members[start + key_idx];
                let key_expr = open_type_key_expr(ctx.tables, key_fname, &key_m, false);
                let ot_tid = resolve_alias(ctx.tables, m.type_id);
                let ot_name = ctx.names.type_name(ot_tid);
                if boxed {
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
                emit_decode_into_stmt(ctx, m.type_id, boxed, target_ptr, "reader", "arena")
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
            let into_stmt = emit_field_into("__val_ptr");
            let _ = writeln!(
                out,
                "        {{ let __slot = unsafe {{ core::ptr::addr_of_mut!((*dst).{fname}) }}; if {pres_cond} {{ let __val_ptr = unsafe {{ AsnOpt::some_payload_ptr(__slot) }}; {into_stmt} unsafe {{ AsnOpt::mark_some_at(__slot); }} }} else {{ unsafe {{ AsnOpt::write_none_at(__slot); }} }} }}"
            );
        } else {
            let into_stmt = emit_field_into("__slot");
            let _ = writeln!(
                out,
                "        {{ let __slot = unsafe {{ core::ptr::addr_of_mut!((*dst).{fname}) }}; {into_stmt} }}"
            );
        }
        i += 1;
    }

    if root_cnt < total {
        let _ = writeln!(
            out,
            "        // SAFETY: `dst` is aligned and writable; initializes every extension `AsnOpt` slot as `None` (bulk-zeroing contiguous `UnitEnumRun`s)."
        );
        let _ = writeln!(out, "        unsafe {{");
        let mut ei = root_cnt;
        while ei < total {
            let mut ej = ei;
            while ej < total {
                let m = ctx.tables.members[start + ej];
                if !super::table_builder::is_opt_unit_enum_member(ctx, tid, ej, &m) {
                    break;
                }
                ej += 1;
            }
            let u_len = ej - ei;
            if u_len >= 2 {
                let first_f = &field_names[ei];
                let _ = writeln!(
                    out,
                    "            core::ptr::write_bytes(core::ptr::addr_of_mut!((*dst).{first_f}).cast::<u8>(), 0u8, {});",
                    u_len * 2
                );
                ei = ej;
            } else {
                let fname = &field_names[ei];
                let _ = writeln!(
                    out,
                    "            AsnOpt::write_none_at(core::ptr::addr_of_mut!((*dst).{fname}));"
                );
                ei += 1;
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
            let _ = writeln!(out, "        if has_extensions {{");
            let _ = writeln!(
                out,
                "            // SAFETY: `dst` is aligned and writable for `Self` and all extension slots are `AsnOpt::None`."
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
    let _ = writeln!(out, "    {enc_inline_attr}");
    let _ = writeln!(
        out,
        "    {vis}fn encode(&self, writer: &mut BitWriter<'_>, predictor: &mut OpenTypeLenPredictor) -> Result<(), CodecError> {{"
    );
    let _ = writeln!(out, "        let _ = (&writer, &predictor);");

    if extensible {
        if ext_items.is_empty() {
            let _ = writeln!(out, "        encode_bool(writer, false)?;");
        } else {
            let mut any_parts = Vec::new();
            let mut ei = root_cnt;
            while ei < total {
                let mut ej = ei;
                while ej < total && (ej - ei) < 64 {
                    let m = ctx.tables.members[start + ej];
                    if !super::table_builder::is_opt_unit_enum_member(ctx, tid, ej, &m) {
                        break;
                    }
                    ej += 1;
                }
                let u_len = ej - ei;
                if u_len >= 4 {
                    let first_f = &field_names[ei];
                    any_parts.push(format!(
                        "unsafe {{ vasn_simd::ops::bit_bool::any_opt_u8_present(core::ptr::addr_of!(self.{first_f}).cast::<u8>(), {u_len}) }}"
                    ));
                    ei = ej;
                } else {
                    let fname = &field_names[ei];
                    any_parts.push(format!("self.{fname}.is_some()"));
                    ei += 1;
                }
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
        let mut oi = 0usize;
        while oi < opt_root_indices.len() {
            let base_m = opt_root_indices[oi];
            let mut oj = oi;
            while oj < opt_root_indices.len() && (oj - oi) < 64 {
                let mo = opt_root_indices[oj];
                if mo != base_m + (oj - oi) {
                    break;
                }
                let m = ctx.tables.members[start + mo];
                if !super::table_builder::is_opt_unit_enum_member(ctx, tid, mo, &m) {
                    break;
                }
                oj += 1;
            }
            let u_len = oj - oi;
            if u_len >= 4 {
                let first_f = &field_names[base_m];
                if u_len == 64 {
                    let _ = writeln!(
                        out,
                        "        preamble = unsafe {{ vasn_simd::ops::bit_bool::pack_opt_u8_to_bits(core::ptr::addr_of!(self.{first_f}).cast::<u8>(), 64) }};"
                    );
                } else {
                    let _ = writeln!(
                        out,
                        "        preamble = (preamble << {u_len}) | unsafe {{ vasn_simd::ops::bit_bool::pack_opt_u8_to_bits(core::ptr::addr_of!(self.{first_f}).cast::<u8>(), {u_len}) }};"
                    );
                }
                oi = oj;
            } else {
                let fname = &field_names[base_m];
                let _ = writeln!(
                    out,
                    "        preamble = (preamble << 1) | (self.{fname}.is_some() as u64);"
                );
                oi += 1;
            }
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
            let all_unit_enum = (0..srun.member_count).all(|k| {
                let m_idx = srun.member_start + k;
                let m = ctx.tables.members[start + m_idx];
                super::table_builder::is_opt_unit_enum_member(ctx, tid, m_idx, &m)
            });
            if all_unit_enum {
                // X.691 §14.2: All fields in this run are 1-variant ENUMERATED (0 payload bits).
                i += srun.member_count;
                continue;
            }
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
                    let boxed = ctx.plan.is_boxed(tid, BoxEdge::Member(m_idx));
                    if super::table_builder::is_opt_unit_enum_member(ctx, tid, m_idx, &m) {
                        let _ = writeln!(out, "                {k} => {{}}");
                        continue;
                    }
                    let stmt =
                        emit_encode_value_stmt(ctx, m.type_id, boxed, "v", "writer", "predictor");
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
                    let boxed = ctx.plan.is_boxed(tid, BoxEdge::Member(m_idx));
                    if super::table_builder::is_opt_unit_enum_member(ctx, tid, m_idx, &m) {
                        let _ = writeln!(out, "{indent}    {k} => {{}}");
                        continue;
                    }
                    let stmt =
                        emit_encode_value_stmt(ctx, m.type_id, boxed, "v", "writer", "predictor");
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
        let boxed = ctx.plan.is_boxed(tid, BoxEdge::Member(i));

        if super::table_builder::is_opt_unit_enum_member(ctx, tid, i, &m) {
            // X.691 §14.2: 1-variant non-extensible ENUMERATED encodes 0 payload bits.
            i += 1;
            continue;
        }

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
            let stmt = emit_encode_value_stmt(ctx, m.type_id, boxed, "v", "writer", "predictor");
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
            );
            let _ = writeln!(out, "        {stmt}");
        }
        i += 1;
    }

    if extensible && !ext_items.is_empty() {
        if outline_ext {
            let _ = writeln!(out, "        if has_extensions {{");
            let _ = writeln!(
                out,
                "            self.__encode_extensions_cold(writer, predictor)?;"
            );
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
        if let Some(child_fname) = seq_delegates_split_encode_pdu(ctx, tid) {
            emit_decode_pdu_methods(out, has_lt, true);
            let _ = writeln!(out, "\n    #[inline]");
            let _ = writeln!(
                out,
                "    pub fn encode_pdu<'b>(&self, buf: &'b mut [u8], predictor: &mut OpenTypeLenPredictor) -> Result<&'b [u8], CodecError> {{"
            );
            let _ = writeln!(out, "        self.{child_fname}.encode_pdu(buf, predictor)");
            let _ = writeln!(out, "    }}");
        } else {
            emit_pdu_convenience_methods(out, has_lt, true);
        }
    }
    emit_batch_struct_window_methods(out, ctx, tid);
    let _ = writeln!(out, "}}\n");
}

pub(super) fn emit_batch_struct_window_methods(out: &mut String, ctx: &UperEmitCtx<'_, '_, '_>, tid: TypeId) {
    let Some((stride_bits, fields)) = ctx.plan.batch_struct_elem_of(tid) else {
        return;
    };
    let field_names = &ctx.names.field_names[&tid];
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

pub(super) fn emit_seq_extensions_decode_inner(
    out: &mut String,
    ctx: &UperEmitCtx<'_, '_, '_>,
    tid: TypeId,
    ext_items: &[SeqExtItem],
    indent: &str,
) {
    let desc = ctx.tables.uper_types[tid.index()];
    let start = desc.payload_start as usize;
    let field_names = &ctx.names.field_names[&tid];
    let n_known = ext_items.len();

    let _ = writeln!(
        out,
        "{indent}let __ext_n = match decode_normally_small_length(reader)? {{"
    );
    let _ = writeln!(out, "{indent}    LengthDeterminant::Complete(n) => n,");
    let _ = writeln!(
        out,
        "{indent}    LengthDeterminant::Fragment(_) => return Err(CodecError::InvalidFragmentation),"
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

    for (idx, item) in ext_items.iter().enumerate() {
        let _ = writeln!(out, "{indent}if __ext_present[{idx}] {{");
        let _ = writeln!(
            out,
            "{indent}    let __raw = decode_open_type_slice(reader, arena)?;"
        );
        let _ = writeln!(out, "{indent}    let mut __sub = BitReader::new_with_depth(__raw, reader.depth());");
        match item {
            SeqExtItem::Standalone { member_offset } => {
                let m = ctx.tables.members[start + *member_offset];
                let fname = &field_names[*member_offset];
                let boxed = ctx.plan.is_boxed(tid, BoxEdge::Member(*member_offset));
                let into_stmt =
                    emit_decode_into_stmt(ctx, m.type_id, boxed, "__val_ptr", "&mut __sub", "arena");
                let _ = writeln!(
                    out,
                    "{indent}    let __slot = unsafe {{ core::ptr::addr_of_mut!((*dst).{fname}) }};"
                );
                let _ = writeln!(
                    out,
                    "{indent}    let __val_ptr = unsafe {{ AsnOpt::some_payload_ptr(__slot) }};"
                );
                let _ = writeln!(out, "{indent}    {into_stmt}");
                let _ = writeln!(out, "{indent}    unsafe {{ AsnOpt::mark_some_at(__slot); }}");
            }
            SeqExtItem::Group {
                member_offsets,
                preamble_bits,
                ..
            } => {
                let pb = usize::from(*preamble_bits);
                if pb > 0 {
                    let _ = writeln!(out, "{indent}    let __gp: u64 = __sub.read_bits({pb})?;");
                }
                let mut g_opt = 0usize;
                let mut gi = 0usize;
                while gi < member_offsets.len() {
                    if pb > 0 && pb <= 64 {
                        let base_mo = member_offsets[gi];
                        let mut gj = gi;
                        while gj < member_offsets.len() && (gj - gi) < 64 {
                            let mo = member_offsets[gj];
                            if mo != base_mo + (gj - gi) {
                                break;
                            }
                            let m = ctx.tables.members[start + mo];
                            if !super::table_builder::is_opt_unit_enum_member(ctx, tid, mo, &m) {
                                break;
                            }
                            gj += 1;
                        }
                        let u_len = gj - gi;
                        if u_len >= 4 {
                            let first_f = &field_names[base_mo];
                            let shift = pb - g_opt - u_len;
                            g_opt += u_len;
                            let _ = writeln!(
                                out,
                                "{indent}    unsafe {{ vasn_simd::ops::bit_bool::unpack_bits_to_opt_u8(__gp >> {shift}, core::ptr::addr_of_mut!((*dst).{first_f}).cast::<u8>(), {u_len}); }}"
                            );
                            gi = gj;
                            continue;
                        }
                    }

                    let mo = member_offsets[gi];
                    let m = ctx.tables.members[start + mo];
                    let fname = &field_names[mo];
                    let boxed = ctx.plan.is_boxed(tid, BoxEdge::Member(mo));
                    let into_stmt = emit_decode_into_stmt(
                        ctx,
                        m.type_id,
                        boxed,
                        "__val_ptr",
                        "&mut __sub",
                        "arena",
                    );
                    if m.has_preamble_bit() {
                        let shift = pb - 1 - g_opt;
                        g_opt += 1;
                        let _ = writeln!(
                            out,
                            "{indent}    if ((__gp >> {shift}) & 1) != 0 {{ let __slot = unsafe {{ core::ptr::addr_of_mut!((*dst).{fname}) }}; let __val_ptr = unsafe {{ AsnOpt::some_payload_ptr(__slot) }}; {into_stmt} unsafe {{ AsnOpt::mark_some_at(__slot); }} }}"
                        );
                    } else {
                        let _ = writeln!(
                            out,
                            "{indent}    {{ let __slot = unsafe {{ core::ptr::addr_of_mut!((*dst).{fname}) }}; let __val_ptr = unsafe {{ AsnOpt::some_payload_ptr(__slot) }}; {into_stmt} unsafe {{ AsnOpt::mark_some_at(__slot); }} }}"
                        );
                    }
                    gi += 1;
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
    ctx: &UperEmitCtx<'_, '_, '_>,
    tid: TypeId,
    ext_items: &[SeqExtItem],
    indent: &str,
) {
    let desc = ctx.tables.uper_types[tid.index()];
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
                let mut cond = Vec::new();
                let mut gi = 0usize;
                while gi < member_offsets.len() {
                    let base_mo = member_offsets[gi];
                    let mut gj = gi;
                    while gj < member_offsets.len() && (gj - gi) < 64 {
                        let mo = member_offsets[gj];
                        if mo != base_mo + (gj - gi) {
                            break;
                        }
                        let m = ctx.tables.members[start + mo];
                        if !super::table_builder::is_opt_unit_enum_member(ctx, tid, mo, &m) {
                            break;
                        }
                        gj += 1;
                    }
                    let u_len = gj - gi;
                    if u_len >= 4 {
                        let first_f = &field_names[base_mo];
                        cond.push(format!(
                            "unsafe {{ vasn_simd::ops::bit_bool::any_opt_u8_present(core::ptr::addr_of!(self.{first_f}).cast::<u8>(), {u_len}) }}"
                        ));
                        gi = gj;
                    } else {
                        cond.push(format!("self.{}.is_some()", field_names[base_mo]));
                        gi += 1;
                    }
                }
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
                let m = ctx.tables.members[start + *member_offset];
                let fname = &field_names[*member_offset];
                let boxed = ctx.plan.is_boxed(tid, BoxEdge::Member(*member_offset));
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
                    let mut gi = 0usize;
                    while gi < member_offsets.len() {
                        let base_mo = member_offsets[gi];
                        let mut gj = gi;
                        while gj < member_offsets.len() && (gj - gi) < 64 {
                            let mo = member_offsets[gj];
                            if mo != base_mo + (gj - gi) {
                                break;
                            }
                            let m = ctx.tables.members[start + mo];
                            if !super::table_builder::is_opt_unit_enum_member(ctx, tid, mo, &m) {
                                break;
                            }
                            gj += 1;
                        }
                        let u_len = gj - gi;
                        if u_len >= 4 {
                            let first_f = &field_names[base_mo];
                            if u_len == 64 {
                                let _ = writeln!(
                                    out,
                                    "{indent}        __gp = unsafe {{ vasn_simd::ops::bit_bool::pack_opt_u8_to_bits(core::ptr::addr_of!(self.{first_f}).cast::<u8>(), 64) }};"
                                );
                            } else {
                                let _ = writeln!(
                                    out,
                                    "{indent}        __gp = (__gp << {u_len}) | unsafe {{ vasn_simd::ops::bit_bool::pack_opt_u8_to_bits(core::ptr::addr_of!(self.{first_f}).cast::<u8>(), {u_len}) }};"
                                );
                            }
                            gi = gj;
                        } else {
                            let m = ctx.tables.members[start + base_mo];
                            if m.has_preamble_bit() {
                                let fname = &field_names[base_mo];
                                let _ = writeln!(
                                    out,
                                    "{indent}        __gp = (__gp << 1) | (self.{fname}.is_some() as u64);"
                                );
                            }
                            gi += 1;
                        }
                    }
                    let _ = writeln!(out, "{indent}        __sub.write_bits(__gp, {pb})?;");
                }
                for &mo in member_offsets {
                    let m = ctx.tables.members[start + mo];
                    if super::table_builder::is_opt_unit_enum_member(ctx, tid, mo, &m) {
                        continue;
                    }
                    let fname = &field_names[mo];
                    let boxed = ctx.plan.is_boxed(tid, BoxEdge::Member(mo));
                    let stmt = emit_encode_value_stmt(
                        ctx,
                        m.type_id,
                        boxed,
                        "v",
                        "__sub",
                        "__pred",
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

