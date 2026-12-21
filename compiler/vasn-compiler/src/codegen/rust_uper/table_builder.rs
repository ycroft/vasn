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
use super::seq::*;
use super::table_classify::*;

/// Returns `true` if `SEQUENCE`/`SET` member `m` at `member_offset` is an unboxed `OPTIONAL`
/// (or `DEFAULT` preamble-bearing) non-extensible 1-variant `#[repr(u8)]` `ENUMERATED`
/// (`AsnOpt<UnitEnum>` = 2 B `[present: 0|1, payload: 0]`, align 1, 0 wire payload bits).
pub(super) fn is_opt_unit_enum_member(
    ctx: &UperEmitCtx<'_, '_, '_>,
    tid: TypeId,
    member_offset: usize,
    m: &MemberEntry,
) -> bool {
    if !m.has_preamble_bit() || ctx.plan.is_boxed(tid, BoxEdge::Member(member_offset)) {
        return false;
    }
    let concrete = resolve_alias(ctx.tables, m.type_id);
    let Some(d) = ctx.tables.uper_type(concrete) else {
        return false;
    };
    d.type_kind() == Some(TypeKind::Enumerated)
        && !d.is_extensible()
        && d.payload_count == 1
        && d.ext_count == 0
}

pub(super) fn build_uper_table_schema(ctx: &mut UperEmitCtx<'_, '_, '_>) -> String {
    let mut out = String::new();
    let mut field_entries: Vec<String> = Vec::new();
    let mut struct_entries: Vec<String> = Vec::new();
    let mut struct_ext_entries: Vec<String> = Vec::new();
    let mut ext_item_entries: Vec<String> = Vec::new();
    let mut choice_entries: Vec<String> = Vec::new();
    let mut ioc_table_entries: Vec<String> = Vec::new();
    let mut ioc_keys_u16: Vec<u16> = Vec::new();
    let mut ioc_keys_i64: Vec<i64> = Vec::new();
    let mut struct_static_types: Vec<String> = Vec::new();
    let mut choice_static_types: Vec<String> = Vec::new();
    let mut ioc_assert_items: Vec<(String, String, String)> = Vec::new();
    // `(struct_ty, first_fname, last_fname, first_field_ty, run_len)` for compile-time contiguity proof.
    let mut unit_enum_run_asserts: Vec<(String, String, String, String, usize)> = Vec::new();

    // Pass A: Emit root fields for all Table-mode structs (contiguous slice per struct).
    let mut struct_meta: Vec<(TypeId, String, u32, u32, u16, bool)> = Vec::new();
    let table_structs = ctx.table_structs.clone();
    for tid in table_structs {
        let desc = ctx.tables.uper_types[tid.index()];
        let sname_static = rust_type_expr(ctx.tables, ctx.plan, ctx.names, tid, false, "'static");
        struct_static_types.push(sname_static.clone());
        let fields_start = field_entries.len() as u32;
        let root_cnt = usize::from(desc.payload_count);
        let orig_member_start = desc.payload_start as usize;
        let field_names = ctx.names.field_names[&tid].clone();
        let mut preamble_bits = 0u16;
        let mut has_unit_enum_run = false;

        let mut offset = 0usize;
        while offset < root_cnt {
            // Try fusing >= 2 consecutive mandatory scalars (<= 64b) into ONE BitWindowRun!
            let mut run_slots = Vec::new();
            let mut total_bits = 0u32;
            let mut j = offset;
            while j < root_cnt {
                let m = ctx.tables.members[orig_member_start + j];
                if m.has_preamble_bit() || ctx.plan.is_boxed(tid, BoxEdge::Member(j)) {
                    break;
                }
                let Some(slot_info) = classify_uper_bit_window_slot(ctx, m.type_id) else {
                    break;
                };
                if total_bits + u32::from(slot_info.bit_width) > 64 {
                    break;
                }
                total_bits += u32::from(slot_info.bit_width);
                run_slots.push((j, slot_info));
                j += 1;
            }
            if run_slots.len() >= 2
                && total_bits >= 2
                && ctx.bit_window_runs.len() < u16::MAX as usize
            {
                let slots_start = ctx.bit_window_slots.len() as u32;
                let mut bit_cursor = total_bits;
                for (m_off, info) in &run_slots {
                    bit_cursor -= u32::from(info.bit_width);
                    let fname = &field_names[*m_off];
                    ctx.bit_window_slots.push(format!(
                        "    BitWindowSlot {{ byte_offset: core::mem::offset_of!({sname_static}, {fname}) as u32, lb: {}, max_raw: {}, bit_shift: {bit_cursor}, bit_width: {}, storage_kind: {}.as_u8(), flags: {} }},",
                        info.lb, info.max_raw, info.bit_width, info.slot_kind, info.flags
                    ));
                }
                let run_idx = ctx.bit_window_runs.len() as u16;
                ctx.bit_window_runs.push(format!(
                    "    BitWindowRunDesc {{ slots_start: {slots_start}, slot_count: {}, total_bits: {total_bits}, _pad: 0 }},",
                    run_slots.len()
                ));
                field_entries.push(format!(
                    "    FieldLayoutEntry::mandatory(0, TypeId::INVALID, FieldStorageKind::BitWindowRun, 1, {run_idx}),",
                ));
                offset = j;
                continue;
            }

            // Try collapsing >= 4 consecutive OPTIONAL 1-variant `ENUMERATED` fields (up to 64,
            // aligned to the 4-lane / 8B minimum vector width on NEON D-reg / SSE4.2 / AVX2-xmm64)
            // into ONE 6-ISA `UnitEnumRun` entry (shrinks `.rodata` and unpacks/packs 4-32 fields/vec)!
            let mut u_end = offset;
            while u_end < root_cnt && (u_end - offset) < 64 {
                let m = ctx.tables.members[orig_member_start + u_end];
                if !is_opt_unit_enum_member(ctx, tid, u_end, &m) {
                    break;
                }
                u_end += 1;
            }
            let u_len = u_end - offset;
            if u_len >= 4 {
                let first_fname = field_names[offset].clone();
                let last_fname = field_names[u_end - 1].clone();
                let first_m = ctx.tables.members[orig_member_start + offset];
                let first_ty = rust_type_expr(
                    ctx.tables,
                    ctx.plan,
                    ctx.names,
                    first_m.type_id,
                    false,
                    "'static",
                );
                field_entries.push(format!(
                    "    FieldLayoutEntry::unit_enum_run(core::mem::offset_of!({sname_static}, {first_fname}), {u_len}),",
                ));
                unit_enum_run_asserts.push((
                    sname_static.clone(),
                    first_fname,
                    last_fname,
                    first_ty,
                    u_len,
                ));
                preamble_bits += u_len as u16;
                has_unit_enum_run = true;
                offset = u_end;
                continue;
            }

            let fname = &field_names[offset];
            let m = ctx.tables.members[orig_member_start + offset];
            let boxed = ctx.plan.is_boxed(tid, BoxEdge::Member(offset));
            let is_opt = m.has_preamble_bit();
            if is_opt {
                preamble_bits += 1;
            }
            let field_ty_static =
                rust_type_expr(ctx.tables, ctx.plan, ctx.names, m.type_id, boxed, "'static");

            let (sk_str, aux, type_id_expr) =
                resolve_uper_seq_member_tuple(ctx, tid, offset, m.type_id, boxed);

            if is_opt {
                field_entries.push(format!(
                    "    FieldLayoutEntry::optional(core::mem::offset_of!({sname_static}, {fname}), AsnOpt::<{field_ty_static}>::VALUE_OFFSET, {type_id_expr}, {sk_str}, core::mem::align_of::<{field_ty_static}>(), {aux}),",
                ));
            } else {
                field_entries.push(format!(
                    "    FieldLayoutEntry::mandatory(core::mem::offset_of!({sname_static}, {fname}), {type_id_expr}, {sk_str}, core::mem::align_of::<{field_ty_static}>(), {aux}),",
                ));
            }
            offset += 1;
        }

        let emitted_field_count = (field_entries.len() as u32) - fields_start;
        struct_meta.push((
            tid,
            sname_static,
            fields_start,
            emitted_field_count,
            preamble_bits,
            has_unit_enum_run,
        ));
    }

    // Pass B: Emit known extensions (`StructExtDesc` + `ExtItemDesc` + extension `FieldLayoutEntry`s)
    // and finalize `UPER_STRUCT_LAYOUTS`.
    for (tid, sname_static, fields_start, emitted_field_count, preamble_bits, has_unit_enum_run) in
        struct_meta
    {
        let desc = ctx.tables.uper_types[tid.index()];
        let mut has_ext_unit_enum_run = false;
        let ext_desc_expr = if desc.ext_count > 0 {
            let ext_items = partition_seq_extensions(ctx.tables, tid);
            let orig_member_start = desc.payload_start as usize;
            let field_names = ctx.names.field_names[&tid].clone();
            let items_start = ext_item_entries.len() as u32;
            for item in &ext_items {
                let item_fields_start = field_entries.len() as u32;
                match item {
                    SeqExtItem::Standalone { member_offset } => {
                        let mo = *member_offset;
                        let m = ctx.tables.members[orig_member_start + mo];
                        let fname = &field_names[mo];
                        let boxed = ctx.plan.is_boxed(tid, BoxEdge::Member(mo));
                        let field_ty_static = rust_type_expr(
                            ctx.tables,
                            ctx.plan,
                            ctx.names,
                            m.type_id,
                            boxed,
                            "'static",
                        );
                        let (sk_str, aux, type_id_expr) =
                            resolve_uper_seq_member_tuple(ctx, tid, mo, m.type_id, boxed);
                        field_entries.push(format!(
                            "    FieldLayoutEntry::optional(core::mem::offset_of!({sname_static}, {fname}), AsnOpt::<{field_ty_static}>::VALUE_OFFSET, {type_id_expr}, {sk_str}, core::mem::align_of::<{field_ty_static}>(), {aux}),",
                        ));
                        ext_item_entries.push(format!(
                            "    ExtItemDesc {{ fields_start: {item_fields_start}, field_count: 1, preamble_bits: 0, flags: ExtItemFlags::NONE }},",
                        ));
                    }
                    SeqExtItem::Group {
                        member_offsets,
                        preamble_bits: grp_pb,
                        ..
                    } => {
                        let mut gi = 0usize;
                        while gi < member_offsets.len() {
                            // Collapse >= 4 consecutive OPTIONAL 1-variant `ENUMERATED` fields (up to 64)
                            // inside `[[ ... ]]` extension addition groups into ONE `UnitEnumRun`!
                            let mut gj = gi;
                            let base_mo = member_offsets[gi];
                            while gj < member_offsets.len() && (gj - gi) < 64 {
                                let mo = member_offsets[gj];
                                if mo != base_mo + (gj - gi) {
                                    break;
                                }
                                let m = ctx.tables.members[orig_member_start + mo];
                                if !is_opt_unit_enum_member(ctx, tid, mo, &m) {
                                    break;
                                }
                                gj += 1;
                            }
                            let u_len = gj - gi;
                            if u_len >= 4 {
                                let first_mo = member_offsets[gi];
                                let last_mo = member_offsets[gj - 1];
                                let first_fname = field_names[first_mo].clone();
                                let last_fname = field_names[last_mo].clone();
                                let first_m = ctx.tables.members[orig_member_start + first_mo];
                                let first_ty = rust_type_expr(
                                    ctx.tables,
                                    ctx.plan,
                                    ctx.names,
                                    first_m.type_id,
                                    false,
                                    "'static",
                                );
                                field_entries.push(format!(
                                    "    FieldLayoutEntry::unit_enum_run(core::mem::offset_of!({sname_static}, {first_fname}), {u_len}),",
                                ));
                                unit_enum_run_asserts.push((
                                    sname_static.clone(),
                                    first_fname,
                                    last_fname,
                                    first_ty,
                                    u_len,
                                ));
                                has_ext_unit_enum_run = true;
                                gi = gj;
                                continue;
                            }

                            let mo = member_offsets[gi];
                            let m = ctx.tables.members[orig_member_start + mo];
                            let fname = &field_names[mo];
                            let boxed = ctx.plan.is_boxed(tid, BoxEdge::Member(mo));
                            let field_ty_static = rust_type_expr(
                                ctx.tables,
                                ctx.plan,
                                ctx.names,
                                m.type_id,
                                boxed,
                                "'static",
                            );
                            let (sk_str, aux, type_id_expr) =
                                resolve_uper_seq_member_tuple(ctx, tid, mo, m.type_id, boxed);
                            let ctor = if m.has_preamble_bit() {
                                "FieldLayoutEntry::optional"
                            } else {
                                "FieldLayoutEntry::ext_group_mandatory"
                            };
                            field_entries.push(format!(
                                "    {ctor}(core::mem::offset_of!({sname_static}, {fname}), AsnOpt::<{field_ty_static}>::VALUE_OFFSET, {type_id_expr}, {sk_str}, core::mem::align_of::<{field_ty_static}>(), {aux}),",
                            ));
                            gi += 1;
                        }
                        let grp_emitted = (field_entries.len() as u32) - item_fields_start;
                        ext_item_entries.push(format!(
                            "    ExtItemDesc {{ fields_start: {item_fields_start}, field_count: {grp_emitted}, preamble_bits: {grp_pb}, flags: ExtItemFlags::IS_GROUP }},",
                        ));
                    }
                }
            }
            let ext_idx = struct_ext_entries.len();
            struct_ext_entries.push(format!(
                "    StructExtDesc {{ items_start: {items_start}, item_count: {}, _pad: 0 }},",
                ext_items.len()
            ));
            format!("{ext_idx}")
        } else {
            "NO_EXT_DESC".to_owned()
        };

        let mut sflag_parts: Vec<&'static str> = Vec::new();
        if desc.is_extensible() {
            sflag_parts.push("StructLayoutFlags::EXTENSIBLE");
        }
        if has_unit_enum_run {
            sflag_parts.push("StructLayoutFlags::HAS_UNIT_ENUM_RUN");
        }
        if has_ext_unit_enum_run {
            sflag_parts.push("StructLayoutFlags::HAS_EXT_UNIT_ENUM_RUN");
        }
        let sflags = if sflag_parts.is_empty() {
            "StructLayoutFlags::NONE".to_owned()
        } else {
            sflag_parts.join(" | ")
        };
        // `vasn_codec_uper::table` reads extensibility and `preamble_bits` directly from
        // `StructLayout`, so `type_id` is `TypeId::INVALID` (avoiding dead struct IR entries).
        struct_entries.push(format!(
            "    StructLayout {{ type_id: TypeId::INVALID, fields_start: {fields_start}, root_field_count: {emitted_field_count}, preamble_bits: {preamble_bits}, struct_size: core::mem::size_of::<{sname_static}>() as u16, struct_align: core::mem::align_of::<{sname_static}>() as u8, flags: {sflags}, ext_desc_idx: {ext_desc_expr}, _pad: 0 }},",
        ));
    }

    // Pass C: Emit Table-mode `CHOICE` (`#[repr(C, u16)]`) descriptors & variant `FieldLayoutEntry`s.
    let table_choices = ctx.table_choices.clone();
    for tid in table_choices {
        let desc = ctx.tables.uper_types[tid.index()];
        let cname_static = rust_type_expr(ctx.tables, ctx.plan, ctx.names, tid, false, "'static");
        choice_static_types.push(cname_static.clone());
        let variants_start = field_entries.len() as u32;
        let root_cnt = usize::from(desc.payload_count);
        let ext_cnt = usize::from(desc.ext_count);
        let total = root_cnt + ext_cnt;
        let start = desc.payload_start as usize;

        for offset in 0..total {
            let m = ctx.tables.members[start + offset];
            let boxed = ctx.plan.is_boxed(tid, BoxEdge::Member(offset));
            let payload_ty =
                rust_type_expr(ctx.tables, ctx.plan, ctx.names, m.type_id, boxed, "'static");
            if payload_ty == "()" {
                field_entries.push(
                    "    FieldLayoutEntry::mandatory(0, TypeId::INVALID, FieldStorageKind::Null, 1, 0),".to_owned(),
                );
            } else {
                let (sk_str, aux, type_id_expr) = resolve_uper_field_tuple(ctx, m.type_id, boxed);
                // RFC 2195: every payload of `#[repr(C, u16)]` sits at `align_of::<Choice>()`.
                field_entries.push(format!(
                    "    FieldLayoutEntry::mandatory(core::mem::align_of::<{cname_static}>(), {type_id_expr}, {sk_str}, core::mem::align_of::<{payload_ty}>(), {aux}),",
                ));
            }
        }

        let mut cflags: Vec<&'static str> = Vec::new();
        if desc.is_extensible() {
            cflags.push("ChoiceLayoutFlags::EXTENSIBLE");
        }
        if ctx.plan.is_recursive(tid) {
            cflags.push("ChoiceLayoutFlags::IS_RECURSIVE");
        }
        let cflags_expr = if cflags.is_empty() {
            "ChoiceLayoutFlags::NONE".to_owned()
        } else {
            cflags.join(" | ")
        };
        choice_entries.push(format!(
            "    ChoiceLayout {{ variants_start: {variants_start}, root_count: {root_cnt}, ext_count: {ext_cnt}, choice_size: core::mem::size_of::<{cname_static}>() as u16, choice_align: core::mem::align_of::<{cname_static}>() as u8, flags: {cflags_expr} }},",
        ));
    }

    // Pass D: Emit Table-mode `KeyedOpenType` (`IocTableLayout` + sorted key slices + variant entries).
    let pending_iocs = core::mem::take(&mut ctx.pending_iocs);
    for pending in pending_iocs {
        let parent_desc = ctx.tables.uper_types[pending.parent_tid.index()];
        let parent_start = parent_desc.payload_start as usize;
        let parent_static = rust_type_expr(
            ctx.tables,
            ctx.plan,
            ctx.names,
            pending.parent_tid,
            false,
            "'static",
        );
        let key_fname = ctx.names.field_names[&pending.parent_tid][pending.key_member_offset].clone();
        let key_m = ctx.tables.members[parent_start + pending.key_member_offset];
        let key_kind_str = table_ioc_key_kind(ctx.tables, key_m.type_id)
            .expect("Table-mode KeyedOpenType sibling key must be scalar IocKeyKind");
        let ot_static = rust_type_expr(
            ctx.tables,
            ctx.plan,
            ctx.names,
            pending.ot_tid,
            false,
            "'static",
        );
        ioc_assert_items.push((ot_static.clone(), parent_static.clone(), key_fname.clone()));

        let variants = ctx.names.open_type_variants[&pending.ot_tid].clone();
        let all_u16 = variants.iter().all(|&(k, _, _)| u16::try_from(k).is_ok());
        let (keys_start, keys_flag) = if all_u16 {
            let start = ioc_keys_u16.len() as u32;
            for &(k, _, _) in &variants {
                ioc_keys_u16.push(k as u16);
            }
            (start, "IocTableFlags::NONE")
        } else {
            let start = ioc_keys_i64.len() as u32;
            for &(k, _, _) in &variants {
                ioc_keys_i64.push(k);
            }
            (start, "IocTableFlags::KEYS_I64")
        };

        let variants_start = field_entries.len() as u32;
        for &(key, target_tid, _) in &variants {
            let boxed = ctx.plan.is_boxed(pending.ot_tid, BoxEdge::IocKey(key));
            let payload_ty =
                rust_type_expr(ctx.tables, ctx.plan, ctx.names, target_tid, boxed, "'static");
            if payload_ty == "()" {
                field_entries.push(
                    "    FieldLayoutEntry::mandatory(0, TypeId::INVALID, FieldStorageKind::Null, 1, 0),".to_owned(),
                );
            } else {
                let (sk_str, aux, type_id_expr) =
                    resolve_uper_field_tuple(ctx, target_tid, boxed);
                // RFC 2195: every payload of `#[repr(C, u16)]` sits at `align_of::<OpenTypeEnum>()`.
                field_entries.push(format!(
                    "    FieldLayoutEntry::mandatory(core::mem::align_of::<{ot_static}>(), {type_id_expr}, {sk_str}, core::mem::align_of::<{payload_ty}>(), {aux}),",
                ));
            }
        }

        let flags_expr = format!(
            "({keys_flag}) | if core::mem::align_of::<{ot_static}>() == 16 {{ IocTableFlags::ALIGN_16 }} else {{ 0 }}"
        );
        ioc_table_entries.push(format!(
            "    IocTableLayout {{ keys_start: {keys_start}, variants_start: {variants_start}, entry_count: {}, key_offset: core::mem::offset_of!({parent_static}, {key_fname}) as u16, enum_size: core::mem::size_of::<{ot_static}>() as u16, key_kind: {key_kind_str}.as_u8(), flags: {flags_expr} }},",
            variants.len()
        ));
    }

    let _ = writeln!(
        out,
        "// ==========================================================================="
    );
    let _ = writeln!(
        out,
        "// UPER Table Engine Layouts & Index-Dispatched Custom Codecs"
    );
    let _ = writeln!(
        out,
        "// ===========================================================================\n"
    );

    if ctx.uses_table_slice_helper {
        let _ = writeln!(out, "#[inline(never)]");
        let _ = writeln!(
            out,
            "unsafe fn __uper_tbl_decode_table_slice_raw<'a>(reader: &mut BitReader<'a>, arena: &mut BumpArena<'a>, len: usize, struct_idx: usize, recursive: bool) -> Result<*const u8, CodecError> {{"
        );
        let _ = writeln!(
            out,
            "    let layout = UPER_TABLE_SCHEMA.structs.get(struct_idx).ok_or(CodecError::InvalidLayout)?;"
        );
        let _ = writeln!(out, "    let elem_size = layout.struct_size as usize;");
        let _ = writeln!(out, "    let elem_align = layout.struct_align as usize;");
        let _ = writeln!(
            out,
            "    let total_size = len.checked_mul(elem_size).ok_or(CodecError::ArenaOom)?;"
        );
        let _ = writeln!(out, "    let raw = arena.alloc_raw(total_size, elem_align)?;");
        let _ = writeln!(out, "    for i in 0..len {{");
        let _ = writeln!(out, "        if recursive {{ reader.enter_depth()?; }}");
        let _ = writeln!(
            out,
            "        // SAFETY: `alloc_raw` reserved `len * elem_size` aligned bytes matching compile-time verified `UPER_TABLE_SCHEMA.structs[struct_idx]`."
        );
        let _ = writeln!(
            out,
            "        let res = unsafe {{ decode_struct_into_trusted(reader, arena, &UPER_TABLE_SCHEMA, struct_idx, raw.add(i * elem_size), 0) }};"
        );
        let _ = writeln!(out, "        if recursive {{ reader.exit_depth(); }}");
        let _ = writeln!(out, "        res?;");
        let _ = writeln!(out, "    }}");
        let _ = writeln!(out, "    Ok(raw as *const u8)");
        let _ = writeln!(out, "}}\n");
    }

    if ctx.uses_choice_slice_helper {
        let _ = writeln!(out, "#[inline(never)]");
        let _ = writeln!(
            out,
            "unsafe fn __uper_tbl_decode_choice_slice_raw<'a>(reader: &mut BitReader<'a>, arena: &mut BumpArena<'a>, len: usize, choice_idx: usize) -> Result<*const u8, CodecError> {{"
        );
        let _ = writeln!(
            out,
            "    let layout = UPER_TABLE_SCHEMA.choices.get(choice_idx).ok_or(CodecError::InvalidLayout)?;"
        );
        let _ = writeln!(out, "    let elem_size = layout.choice_size as usize;");
        let _ = writeln!(out, "    let elem_align = layout.choice_align as usize;");
        let _ = writeln!(
            out,
            "    let total_size = len.checked_mul(elem_size).ok_or(CodecError::ArenaOom)?;"
        );
        let _ = writeln!(out, "    let raw = arena.alloc_raw(total_size, elem_align)?;");
        let _ = writeln!(out, "    for i in 0..len {{");
        let _ = writeln!(
            out,
            "        // SAFETY: `alloc_raw` reserved `len * elem_size` aligned bytes matching compile-time verified `UPER_TABLE_SCHEMA.choices[choice_idx]`."
        );
        let _ = writeln!(
            out,
            "        unsafe {{ decode_choice_into_trusted(reader, arena, &UPER_TABLE_SCHEMA, choice_idx, raw.add(i * elem_size), 0)?; }}"
        );
        let _ = writeln!(out, "    }}");
        let _ = writeln!(out, "    Ok(raw as *const u8)");
        let _ = writeln!(out, "}}\n");
    }

    if ctx.uses_custom_slice_helper {
        let _ = writeln!(out, "#[inline(never)]");
        let _ = writeln!(
            out,
            "unsafe fn __uper_tbl_decode_custom_slice_raw<'a>(reader: &mut BitReader<'a>, arena: &mut BumpArena<'a>, len: usize, elem_idx: u16) -> Result<*const u8, CodecError> {{"
        );
        let _ = writeln!(
            out,
            "    let meta = UPER_CUSTOM_META.get(elem_idx as usize).ok_or(CodecError::InvalidLayout)?;"
        );
        let _ = writeln!(out, "    let elem_size = meta.field_size as usize;");
        let _ = writeln!(out, "    let elem_align = meta.field_align as usize;");
        let _ = writeln!(
            out,
            "    let total_size = len.checked_mul(elem_size).ok_or(CodecError::ArenaOom)?;"
        );
        let _ = writeln!(out, "    let raw = arena.alloc_raw(total_size, elem_align)?;");
        let _ = writeln!(out, "    for i in 0..len {{");
        let _ = writeln!(
            out,
            "        // SAFETY: `alloc_raw` reserved `len * elem_size` aligned bytes matching `UPER_CUSTOM_META[elem_idx]`."
        );
        let _ = writeln!(
            out,
            "        unsafe {{ __uper_tbl_custom_decode(elem_idx, reader, arena, raw.add(i * elem_size))?; }}"
        );
        let _ = writeln!(out, "    }}");
        let _ = writeln!(out, "    Ok(raw as *const u8)");
        let _ = writeln!(out, "}}\n");
    }

    if ctx.uses_boxed_table_helper {
        let _ = writeln!(out, "#[inline(never)]");
        let _ = writeln!(
            out,
            "unsafe fn __uper_tbl_decode_boxed_table_raw<'a>(reader: &mut BitReader<'a>, arena: &mut BumpArena<'a>, struct_idx: usize, recursive: bool) -> Result<*const u8, CodecError> {{"
        );
        let _ = writeln!(
            out,
            "    let layout = UPER_TABLE_SCHEMA.structs.get(struct_idx).ok_or(CodecError::InvalidLayout)?;"
        );
        let _ = writeln!(
            out,
            "    let raw = arena.alloc_raw(layout.struct_size as usize, layout.struct_align as usize)?;"
        );
        let _ = writeln!(out, "    if recursive {{ reader.enter_depth()?; }}");
        let _ = writeln!(
            out,
            "    // SAFETY: `alloc_raw` reserved aligned storage matching compile-time verified `UPER_TABLE_SCHEMA.structs[struct_idx]`."
        );
        let _ = writeln!(
            out,
            "    let res = unsafe {{ decode_struct_into_trusted(reader, arena, &UPER_TABLE_SCHEMA, struct_idx, raw, 0) }};"
        );
        let _ = writeln!(out, "    if recursive {{ reader.exit_depth(); }}");
        let _ = writeln!(out, "    res?;");
        let _ = writeln!(out, "    Ok(raw as *const u8)");
        let _ = writeln!(out, "}}\n");
    }

    if ctx.uses_boxed_choice_helper {
        let _ = writeln!(out, "#[inline(never)]");
        let _ = writeln!(
            out,
            "unsafe fn __uper_tbl_decode_boxed_choice_raw<'a>(reader: &mut BitReader<'a>, arena: &mut BumpArena<'a>, choice_idx: usize) -> Result<*const u8, CodecError> {{"
        );
        let _ = writeln!(
            out,
            "    let layout = UPER_TABLE_SCHEMA.choices.get(choice_idx).ok_or(CodecError::InvalidLayout)?;"
        );
        let _ = writeln!(
            out,
            "    let raw = arena.alloc_raw(layout.choice_size as usize, layout.choice_align as usize)?;"
        );
        let _ = writeln!(
            out,
            "    // SAFETY: `alloc_raw` reserved aligned storage matching compile-time verified `UPER_TABLE_SCHEMA.choices[choice_idx]`."
        );
        let _ = writeln!(
            out,
            "    unsafe {{ decode_choice_into_trusted(reader, arena, &UPER_TABLE_SCHEMA, choice_idx, raw, 0)?; }}"
        );
        let _ = writeln!(out, "    Ok(raw as *const u8)");
        let _ = writeln!(out, "}}\n");
    }

    if ctx.uses_boxed_custom_helper {
        let _ = writeln!(out, "#[inline(never)]");
        let _ = writeln!(
            out,
            "unsafe fn __uper_tbl_decode_boxed_custom_raw<'a>(reader: &mut BitReader<'a>, arena: &mut BumpArena<'a>, inner_idx: u16) -> Result<*const u8, CodecError> {{"
        );
        let _ = writeln!(
            out,
            "    let meta = UPER_CUSTOM_META.get(inner_idx as usize).ok_or(CodecError::InvalidLayout)?;"
        );
        let _ = writeln!(
            out,
            "    let raw = arena.alloc_raw(meta.field_size as usize, meta.field_align as usize)?;"
        );
        let _ = writeln!(
            out,
            "    // SAFETY: `alloc_raw` reserved aligned storage matching `UPER_CUSTOM_META[inner_idx]`."
        );
        let _ = writeln!(
            out,
            "    unsafe {{ __uper_tbl_custom_decode(inner_idx, reader, arena, raw)?; }}"
        );
        let _ = writeln!(out, "    Ok(raw as *const u8)");
        let _ = writeln!(out, "}}\n");
    }

    for helper in &ctx.outlined_decode_helpers {
        out.push_str(helper);
    }

    let (custom_meta_ref, custom_dec_opt, custom_enc_opt) = if !ctx.custom_entries.is_empty() {
        let _ = writeln!(out, "#[inline(never)]");
        let _ = writeln!(out, "#[allow(unused_variables)]");
        let _ = writeln!(
            out,
            "unsafe fn __uper_tbl_custom_decode<'a>(idx: u16, reader: &mut BitReader<'a>, arena: &mut BumpArena<'a>, dst: *mut u8) -> Result<(), CodecError> {{"
        );
        let _ = writeln!(out, "    match idx {{");
        for (i, entry) in ctx.custom_entries.iter().enumerate() {
            let _ = writeln!(out, "        {i} => {{");
            let _ = writeln!(out, "            {}", entry.dec_arm);
            let _ = writeln!(out, "        }}");
        }
        let _ = writeln!(out, "        _ => Err(CodecError::InvalidLayout),");
        let _ = writeln!(out, "    }}");
        let _ = writeln!(out, "}}\n");

        let _ = writeln!(out, "#[inline(never)]");
        let _ = writeln!(out, "#[allow(unused_variables)]");
        let _ = writeln!(
            out,
            "unsafe fn __uper_tbl_custom_encode(idx: u16, writer: &mut BitWriter<'_>, predictor: &mut OpenTypeLenPredictor, src: *const u8) -> Result<(), CodecError> {{"
        );
        let _ = writeln!(out, "    match idx {{");
        for (i, entry) in ctx.custom_entries.iter().enumerate() {
            if !entry.has_encode {
                continue;
            }
            let _ = writeln!(out, "        {i} => {{");
            let _ = writeln!(
                out,
                "            // SAFETY: Table-engine `UperTableSchema` validated alignment and initialization of `{}` at `src`.",
                entry.field_ty_elided
            );
            let _ = writeln!(
                out,
                "            let val: &{} = unsafe {{ &*src.cast::<{}>() }};",
                entry.field_ty_elided, entry.field_ty_elided
            );
            let _ = writeln!(out, "            let _ = val;");
            if !entry.enc_stmt.is_empty() {
                let _ = writeln!(out, "            {}", entry.enc_stmt);
            }
            let _ = writeln!(out, "            Ok(())");
            let _ = writeln!(out, "        }}");
        }
        let _ = writeln!(out, "        _ => Err(CodecError::InvalidLayout),");
        let _ = writeln!(out, "    }}");
        let _ = writeln!(out, "}}\n");

        let _ = writeln!(
            out,
            "static UPER_CUSTOM_META: [CustomCodecMeta; {}] = [",
            ctx.custom_entries.len()
        );
        for entry in &ctx.custom_entries {
            let _ = writeln!(
                out,
                "    CustomCodecMeta {{ field_size: core::mem::size_of::<{}>() as u16, field_align: core::mem::align_of::<{}>() as u16 }},",
                entry.field_ty_static, entry.field_ty_static
            );
        }
        let _ = writeln!(out, "];\n");
        (
            "&UPER_CUSTOM_META",
            "Some(__uper_tbl_custom_decode)",
            "Some(__uper_tbl_custom_encode)",
        )
    } else {
        ("&[]", "None", "None")
    };

    let bw_slots_ref = if !ctx.bit_window_slots.is_empty() {
        let _ = writeln!(
            out,
            "static UPER_BIT_WINDOW_SLOTS: [BitWindowSlot; {}] = [",
            ctx.bit_window_slots.len()
        );
        for line in &ctx.bit_window_slots {
            let _ = writeln!(out, "{line}");
        }
        let _ = writeln!(out, "];\n");
        "&UPER_BIT_WINDOW_SLOTS"
    } else {
        "&[]"
    };

    let bw_runs_ref = if !ctx.bit_window_runs.is_empty() {
        let _ = writeln!(
            out,
            "static UPER_BIT_WINDOW_RUNS: [BitWindowRunDesc; {}] = [",
            ctx.bit_window_runs.len()
        );
        for line in &ctx.bit_window_runs {
            let _ = writeln!(out, "{line}");
        }
        let _ = writeln!(out, "];\n");
        "&UPER_BIT_WINDOW_RUNS"
    } else {
        "&[]"
    };

    let seq_of_ref = if !ctx.seq_of_tables.is_empty() {
        let _ = writeln!(
            out,
            "static UPER_SEQ_OF_TABLES: [SeqOfTableDesc; {}] = [",
            ctx.seq_of_tables.len()
        );
        for line in &ctx.seq_of_tables {
            let _ = writeln!(out, "{line}");
        }
        let _ = writeln!(out, "];\n");
        "&UPER_SEQ_OF_TABLES"
    } else {
        "&[]"
    };

    let batch_ints_ref = if !ctx.batch_ints.is_empty() {
        let _ = writeln!(
            out,
            "static UPER_BATCH_INTS: [BatchIntDesc; {}] = [",
            ctx.batch_ints.len()
        );
        for line in &ctx.batch_ints {
            let _ = writeln!(out, "{line}");
        }
        let _ = writeln!(out, "];\n");
        "&UPER_BATCH_INTS"
    } else {
        "&[]"
    };

    let struct_exts_ref = if !struct_ext_entries.is_empty() {
        let _ = writeln!(
            out,
            "static UPER_STRUCT_EXTS: [StructExtDesc; {}] = [",
            struct_ext_entries.len()
        );
        for line in &struct_ext_entries {
            let _ = writeln!(out, "{line}");
        }
        let _ = writeln!(out, "];\n");
        "&UPER_STRUCT_EXTS"
    } else {
        "&[]"
    };

    let ext_items_ref = if !ext_item_entries.is_empty() {
        let _ = writeln!(
            out,
            "static UPER_EXT_ITEMS: [ExtItemDesc; {}] = [",
            ext_item_entries.len()
        );
        for line in &ext_item_entries {
            let _ = writeln!(out, "{line}");
        }
        let _ = writeln!(out, "];\n");
        "&UPER_EXT_ITEMS"
    } else {
        "&[]"
    };

    let choices_ref = if !choice_entries.is_empty() {
        let _ = writeln!(
            out,
            "static UPER_CHOICES: [ChoiceLayout; {}] = [",
            choice_entries.len()
        );
        for line in &choice_entries {
            let _ = writeln!(out, "{line}");
        }
        let _ = writeln!(out, "];\n");
        "&UPER_CHOICES"
    } else {
        "&[]"
    };

    let ioc_keys_u16_ref = if !ioc_keys_u16.is_empty() {
        let _ = writeln!(
            out,
            "static UPER_IOC_KEYS_U16: [u16; {}] = [",
            ioc_keys_u16.len()
        );
        for chunk in ioc_keys_u16.chunks(16) {
            let _ = write!(out, "    ");
            for &k in chunk {
                let _ = write!(out, "{k}, ");
            }
            out.push('\n');
        }
        let _ = writeln!(out, "];\n");
        "&UPER_IOC_KEYS_U16"
    } else {
        "&[]"
    };

    let ioc_keys_i64_ref = if !ioc_keys_i64.is_empty() {
        let _ = writeln!(
            out,
            "static UPER_IOC_KEYS_I64: [i64; {}] = [",
            ioc_keys_i64.len()
        );
        for chunk in ioc_keys_i64.chunks(12) {
            let _ = write!(out, "    ");
            for &k in chunk {
                let _ = write!(out, "{k}, ");
            }
            out.push('\n');
        }
        let _ = writeln!(out, "];\n");
        "&UPER_IOC_KEYS_I64"
    } else {
        "&[]"
    };

    let ioc_tables_ref = if !ioc_table_entries.is_empty() {
        let _ = writeln!(
            out,
            "static UPER_IOC_TABLES: [IocTableLayout; {}] = [",
            ioc_table_entries.len()
        );
        for line in &ioc_table_entries {
            let _ = writeln!(out, "{line}");
        }
        let _ = writeln!(out, "];\n");
        "&UPER_IOC_TABLES"
    } else {
        "&[]"
    };

    let fields_ref = if !field_entries.is_empty() {
        let _ = writeln!(
            out,
            "static UPER_FIELD_LAYOUTS: [FieldLayoutEntry; {}] = [",
            field_entries.len()
        );
        for line in &field_entries {
            let _ = writeln!(out, "{line}");
        }
        let _ = writeln!(out, "];\n");
        "&UPER_FIELD_LAYOUTS"
    } else {
        "&[]"
    };

    let structs_ref = if !struct_entries.is_empty() {
        let _ = writeln!(
            out,
            "static UPER_STRUCT_LAYOUTS: [StructLayout; {}] = [",
            struct_entries.len()
        );
        for line in &struct_entries {
            let _ = writeln!(out, "{line}");
        }
        let _ = writeln!(out, "];\n");
        "&UPER_STRUCT_LAYOUTS"
    } else {
        "&[]"
    };

    // Compile-time layout assertions proving `decode_{struct,choice}_trusted` / `encode_*_trusted`
    // size, alignment, and key offset preconditions without any runtime checks.
    let _ = writeln!(out, "const _: () = {{");
    for sname in &struct_static_types {
        let _ = writeln!(
            out,
            "    assert!(core::mem::size_of::<{sname}>() <= u16::MAX as usize && core::mem::align_of::<{sname}>().is_power_of_two() && core::mem::align_of::<{sname}>() <= u8::MAX as usize);"
        );
    }
    for cname in &choice_static_types {
        let _ = writeln!(
            out,
            "    assert!(core::mem::size_of::<{cname}>() <= u16::MAX as usize && core::mem::align_of::<{cname}>().is_power_of_two() && core::mem::align_of::<{cname}>() <= u8::MAX as usize);"
        );
    }
    for (ot_ty, parent_ty, key_fname) in &ioc_assert_items {
        let _ = writeln!(
            out,
            "    assert!(core::mem::size_of::<{ot_ty}>() <= u16::MAX as usize && core::mem::align_of::<{ot_ty}>().is_power_of_two() && core::mem::align_of::<{ot_ty}>() <= 16 && core::mem::offset_of!({parent_ty}, {key_fname}) <= u16::MAX as usize);"
        );
    }
    for entry in &ctx.custom_entries {
        let _ = writeln!(
            out,
            "    assert!(core::mem::size_of::<{}>() <= u16::MAX as usize && core::mem::align_of::<{}>().is_power_of_two() && core::mem::align_of::<{}>() <= u16::MAX as usize);",
            entry.field_ty_static, entry.field_ty_static, entry.field_ty_static
        );
    }
    for (sname, first_f, last_f, first_ty, run_len) in &unit_enum_run_asserts {
        let span = 2 * (*run_len - 1);
        let _ = writeln!(
            out,
            "    assert!(core::mem::size_of::<AsnOpt<{first_ty}>>() == 2 && core::mem::align_of::<AsnOpt<{first_ty}>>() == 1 && core::mem::offset_of!({sname}, {last_f}) - core::mem::offset_of!({sname}, {first_f}) == {span});"
        );
    }
    let _ = writeln!(out, "}};\n");

    let _ = writeln!(
        out,
        "pub static UPER_TABLE_SCHEMA: UperTableSchema<'static> = UperTableSchema {{"
    );
    let _ = writeln!(out, "    ir: SCHEMA_IR,");
    let _ = writeln!(out, "    structs: {structs_ref},");
    let _ = writeln!(out, "    fields: {fields_ref},");
    let _ = writeln!(out, "    custom_codecs: &[],");
    let _ = writeln!(out, "    custom_meta: {custom_meta_ref},");
    let _ = writeln!(out, "    custom_decode_dispatch: {custom_dec_opt},");
    let _ = writeln!(out, "    custom_encode_dispatch: {custom_enc_opt},");
    let _ = writeln!(out, "    bit_window_runs: {bw_runs_ref},");
    let _ = writeln!(out, "    bit_window_slots: {bw_slots_ref},");
    let _ = writeln!(out, "    seq_of_tables: {seq_of_ref},");
    let _ = writeln!(out, "    batch_ints: {batch_ints_ref},");
    let _ = writeln!(out, "    struct_exts: {struct_exts_ref},");
    let _ = writeln!(out, "    ext_items: {ext_items_ref},");
    let _ = writeln!(out, "    choices: {choices_ref},");
    let _ = writeln!(out, "    ioc_tables: {ioc_tables_ref},");
    let _ = writeln!(out, "    ioc_keys_u16: {ioc_keys_u16_ref},");
    let _ = writeln!(out, "    ioc_keys_i64: {ioc_keys_i64_ref},");
    let _ = writeln!(out, "}};\n");
    out
}

// ---------------------------------------------------------------------------
// ENUMERATED Codec Emission
// ---------------------------------------------------------------------------

