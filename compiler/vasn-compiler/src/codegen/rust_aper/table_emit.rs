//! Pure Phase 4 APER `.rodata` Table VM schema renderer (`rust_aper/table_emit.rs`).
//!
//! Renders Phase 3 [`crate::codegen::lower::TableImage`] and [`crate::codegen::lower::CustomOpTable`]
//! directly into Rust statics, custom dispatchers, and compile-time layout assertions — zero
//! field classification, zero deduplication logic, and zero `IrTables::members` access.

use std::fmt::Write as _;

use crate::codegen::ir_view::IntScalar;
use crate::codegen::lower::{
    CustomDecodeOp, CustomOpEntry, FieldOptionalMode, FieldStorageOp, FieldTarget,
    LoweredFieldEntry,
};
use crate::codegen::rust_common::{fmt_seq_of_table_flags, rust_type_expr};

use super::AperEmitter;
use super::expr::{
    aper_seq_of_len_decode_expr, emit_decode_unboxed_into_stmt, emit_decode_value_expr,
    emit_encode_value_stmt,
};

/// Renders the entire APER Table Engine section (`APER_TABLE_SCHEMA`, custom dispatchers,
/// helpers, static tables, and compile-time layout assertions).
pub(super) fn emit_aper_table_schema(out: &mut String, ctx: &AperEmitter<'_>) {
    let img = &ctx.lowered.table_image;
    let custom = &ctx.lowered.custom_ops;
    if img.is_empty() {
        return;
    }

    let _ = writeln!(
        out,
        "// ==========================================================================="
    );
    let _ = writeln!(
        out,
        "// APER Table Engine Layouts & Index-Dispatched Custom Codecs"
    );
    let _ = writeln!(
        out,
        "// ===========================================================================\n"
    );

    // 1. Shared raw slice / boxed decode helpers.
    if custom.uses_table_slice_helper {
        let _ = writeln!(out, "#[inline(never)]");
        let _ = writeln!(
            out,
            "unsafe fn __aper_tbl_decode_table_slice_raw<'a>(reader: &mut BitReader<'a>, arena: &mut BumpArena<'a>, len: usize, struct_idx: u32, recursive: bool) -> Result<*const u8, CodecError> {{"
        );
        let _ = writeln!(
            out,
            "    let layout = APER_TABLE_SCHEMA.structs.get(struct_idx as usize).ok_or(CodecError::InvalidLayout)?;"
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
            "        // SAFETY: `alloc_raw` reserved `len * elem_size` aligned bytes matching compile-time verified `APER_TABLE_SCHEMA.structs[struct_idx]`."
        );
        let _ = writeln!(
            out,
            "        let res = unsafe {{ decode_struct_into_trusted(reader, arena, &APER_TABLE_SCHEMA, struct_idx, raw.add(i * elem_size), 0) }};"
        );
        let _ = writeln!(out, "        if recursive {{ reader.exit_depth(); }}");
        let _ = writeln!(out, "        res?;");
        let _ = writeln!(out, "    }}");
        let _ = writeln!(out, "    Ok(raw as *const u8)");
        let _ = writeln!(out, "}}\n");
    }

    if custom.uses_choice_slice_helper {
        let _ = writeln!(out, "#[inline(never)]");
        let _ = writeln!(
            out,
            "unsafe fn __aper_tbl_decode_choice_slice_raw<'a>(reader: &mut BitReader<'a>, arena: &mut BumpArena<'a>, len: usize, choice_idx: u32) -> Result<*const u8, CodecError> {{"
        );
        let _ = writeln!(
            out,
            "    let layout = APER_TABLE_SCHEMA.choices.get(choice_idx as usize).ok_or(CodecError::InvalidLayout)?;"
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
            "        // SAFETY: `alloc_raw` reserved `len * elem_size` aligned bytes matching compile-time verified `APER_TABLE_SCHEMA.choices[choice_idx]`."
        );
        let _ = writeln!(
            out,
            "        unsafe {{ decode_choice_into_trusted(reader, arena, &APER_TABLE_SCHEMA, choice_idx, raw.add(i * elem_size), 0)?; }}"
        );
        let _ = writeln!(out, "    }}");
        let _ = writeln!(out, "    Ok(raw as *const u8)");
        let _ = writeln!(out, "}}\n");
    }

    if custom.uses_custom_slice_helper {
        let _ = writeln!(out, "#[inline(never)]");
        let _ = writeln!(
            out,
            "unsafe fn __aper_tbl_decode_custom_slice_raw<'a>(reader: &mut BitReader<'a>, arena: &mut BumpArena<'a>, len: usize, elem_idx: u16) -> Result<*const u8, CodecError> {{"
        );
        let _ = writeln!(
            out,
            "    let meta = APER_CUSTOM_META.get(elem_idx as usize).ok_or(CodecError::InvalidLayout)?;"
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
            "        // SAFETY: `alloc_raw` reserved `len * elem_size` aligned bytes matching `APER_CUSTOM_META[elem_idx]`."
        );
        let _ = writeln!(
            out,
            "        unsafe {{ __aper_tbl_custom_decode(elem_idx, reader, arena, raw.add(i * elem_size))?; }}"
        );
        let _ = writeln!(out, "    }}");
        let _ = writeln!(out, "    Ok(raw as *const u8)");
        let _ = writeln!(out, "}}\n");
    }

    if custom.uses_boxed_table_helper {
        let _ = writeln!(out, "#[inline(never)]");
        let _ = writeln!(
            out,
            "unsafe fn __aper_tbl_decode_boxed_table_raw<'a>(reader: &mut BitReader<'a>, arena: &mut BumpArena<'a>, struct_idx: u32, recursive: bool) -> Result<*const u8, CodecError> {{"
        );
        let _ = writeln!(
            out,
            "    let layout = APER_TABLE_SCHEMA.structs.get(struct_idx as usize).ok_or(CodecError::InvalidLayout)?;"
        );
        let _ = writeln!(
            out,
            "    let raw = arena.alloc_raw(layout.struct_size as usize, layout.struct_align as usize)?;"
        );
        let _ = writeln!(out, "    if recursive {{ reader.enter_depth()?; }}");
        let _ = writeln!(
            out,
            "    // SAFETY: `alloc_raw` reserved aligned storage matching compile-time verified `APER_TABLE_SCHEMA.structs[struct_idx]`."
        );
        let _ = writeln!(
            out,
            "    let res = unsafe {{ decode_struct_into_trusted(reader, arena, &APER_TABLE_SCHEMA, struct_idx, raw, 0) }};"
        );
        let _ = writeln!(out, "    if recursive {{ reader.exit_depth(); }}");
        let _ = writeln!(out, "    res?;");
        let _ = writeln!(out, "    Ok(raw as *const u8)");
        let _ = writeln!(out, "}}\n");
    }

    if custom.uses_boxed_choice_helper {
        let _ = writeln!(out, "#[inline(never)]");
        let _ = writeln!(
            out,
            "unsafe fn __aper_tbl_decode_boxed_choice_raw<'a>(reader: &mut BitReader<'a>, arena: &mut BumpArena<'a>, choice_idx: u32) -> Result<*const u8, CodecError> {{"
        );
        let _ = writeln!(
            out,
            "    let layout = APER_TABLE_SCHEMA.choices.get(choice_idx as usize).ok_or(CodecError::InvalidLayout)?;"
        );
        let _ = writeln!(
            out,
            "    let raw = arena.alloc_raw(layout.choice_size as usize, layout.choice_align as usize)?;"
        );
        let _ = writeln!(
            out,
            "    // SAFETY: `alloc_raw` reserved aligned storage matching compile-time verified `APER_TABLE_SCHEMA.choices[choice_idx]`."
        );
        let _ = writeln!(
            out,
            "    unsafe {{ decode_choice_into_trusted(reader, arena, &APER_TABLE_SCHEMA, choice_idx, raw, 0)?; }}"
        );
        let _ = writeln!(out, "    Ok(raw as *const u8)");
        let _ = writeln!(out, "}}\n");
    }

    if custom.uses_boxed_custom_helper {
        let _ = writeln!(out, "#[inline(never)]");
        let _ = writeln!(
            out,
            "unsafe fn __aper_tbl_decode_boxed_custom_raw<'a>(reader: &mut BitReader<'a>, arena: &mut BumpArena<'a>, inner_idx: u16) -> Result<*const u8, CodecError> {{"
        );
        let _ = writeln!(
            out,
            "    let meta = APER_CUSTOM_META.get(inner_idx as usize).ok_or(CodecError::InvalidLayout)?;"
        );
        let _ = writeln!(
            out,
            "    let raw = arena.alloc_raw(meta.field_size as usize, meta.field_align as usize)?;"
        );
        let _ = writeln!(
            out,
            "    // SAFETY: `alloc_raw` reserved aligned storage matching `APER_CUSTOM_META[inner_idx]`."
        );
        let _ = writeln!(
            out,
            "    unsafe {{ __aper_tbl_custom_decode(inner_idx, reader, arena, raw)?; }}"
        );
        let _ = writeln!(out, "    Ok(raw as *const u8)");
        let _ = writeln!(out, "}}\n");
    }

    // 2. Outlined `FixedVec` decode helpers.
    for h in &custom.outlined_helpers {
        let field_ty_a = rust_type_expr(ctx.ir, ctx.model, ctx.names, h.seq_of_tid, false, "'a");
        let into_stmt = emit_decode_unboxed_into_stmt(
            ctx,
            h.seq_of_tid,
            &format!("dst.cast::<{field_ty_a}>()"),
            "reader",
            "arena",
        );
        let _ = writeln!(out, "#[inline(never)]");
        let _ = writeln!(
            out,
            "unsafe fn __aper_tbl_dec_fv_{}<'a>(reader: &mut BitReader<'a>, arena: &mut BumpArena<'a>, dst: *mut u8) -> Result<(), CodecError> {{",
            h.helper_id
        );
        let _ = writeln!(out, "    {into_stmt}");
        let _ = writeln!(out, "    Ok(())");
        let _ = writeln!(out, "}}\n");
    }

    // 3. Index-dispatched custom codec matchers & `APER_CUSTOM_META`.
    let (custom_meta_ref, custom_dec_opt, custom_enc_opt) = if !custom.entries.is_empty() {
        let _ = writeln!(out, "#[inline(never)]");
        let _ = writeln!(out, "#[allow(unused_variables)]");
        let _ = writeln!(
            out,
            "unsafe fn __aper_tbl_custom_decode<'a>(idx: u16, reader: &mut BitReader<'a>, arena: &mut BumpArena<'a>, dst: *mut u8) -> Result<(), CodecError> {{"
        );
        let _ = writeln!(out, "    match idx {{");
        for (i, entry) in custom.entries.iter().enumerate() {
            let dec_arm = render_aper_custom_decode_arm(ctx, entry);
            let _ = writeln!(out, "        {i} => {{");
            let _ = writeln!(out, "            {dec_arm}");
            let _ = writeln!(out, "        }}");
        }
        let _ = writeln!(out, "        _ => Err(CodecError::InvalidLayout),");
        let _ = writeln!(out, "    }}");
        let _ = writeln!(out, "}}\n");

        let _ = writeln!(out, "#[inline(never)]");
        let _ = writeln!(out, "#[allow(unused_variables)]");
        let _ = writeln!(
            out,
            "unsafe fn __aper_tbl_custom_encode(idx: u16, writer: &mut BitWriter<'_>, predictor: &mut OpenTypeLenPredictor, src: *const u8) -> Result<(), CodecError> {{"
        );
        let _ = writeln!(out, "    match idx {{");
        for (i, entry) in custom.entries.iter().enumerate() {
            let Some((enc_tid, enc_boxed)) = entry.encode_target else {
                continue;
            };
            let field_ty_elided =
                rust_type_expr(ctx.ir, ctx.model, ctx.names, entry.field_tid, entry.boxed, "'_");
            let enc_stmt =
                emit_encode_value_stmt(ctx, enc_tid, enc_boxed, "val", "writer", "predictor");
            let _ = writeln!(out, "        {i} => {{");
            let _ = writeln!(
                out,
                "            // SAFETY: Table-engine `AperTableSchema` validated alignment and initialization of `{field_ty_elided}` at `src`."
            );
            let _ = writeln!(
                out,
                "            let val: &{field_ty_elided} = unsafe {{ &*src.cast::<{field_ty_elided}>() }};"
            );
            let _ = writeln!(out, "            let _ = val;");
            if !enc_stmt.is_empty() {
                let _ = writeln!(out, "            {enc_stmt}");
            }
            let _ = writeln!(out, "            Ok(())");
            let _ = writeln!(out, "        }}");
        }
        let _ = writeln!(out, "        _ => Err(CodecError::InvalidLayout),");
        let _ = writeln!(out, "    }}");
        let _ = writeln!(out, "}}\n");

        let _ = writeln!(
            out,
            "static APER_CUSTOM_META: [CustomCodecMeta; {}] = [",
            custom.entries.len()
        );
        for entry in &custom.entries {
            let field_ty_static = rust_type_expr(
                ctx.ir,
                ctx.model,
                ctx.names,
                entry.field_tid,
                entry.boxed,
                "'static",
            );
            let _ = writeln!(
                out,
                "    CustomCodecMeta {{ field_size: core::mem::size_of::<{field_ty_static}>() as u16, field_align: core::mem::align_of::<{field_ty_static}>() as u16 }},"
            );
        }
        let _ = writeln!(out, "];\n");
        (
            "&APER_CUSTOM_META",
            "Some(__aper_tbl_custom_decode)",
            "Some(__aper_tbl_custom_encode)",
        )
    } else {
        ("&[]", "None", "None")
    };

    // 4. Static `.rodata` descriptor arrays (in exact schema section order).
    let bw_slots_ref = if !img.bit_window_slots.is_empty() {
        let _ = writeln!(
            out,
            "static APER_BIT_WINDOW_SLOTS: [BitWindowSlot; {}] = [",
            img.bit_window_slots.len()
        );
        for slot in &img.bit_window_slots {
            let sname_static =
                rust_type_expr(ctx.ir, ctx.model, ctx.names, slot.outer_tid, false, "'static");
            let field_path: String = slot
                .path
                .iter()
                .map(|&(st_tid, m_off)| ctx.names.field_names[&st_tid][m_off].as_str())
                .collect::<Vec<_>>()
                .join(".");
            let _ = writeln!(
                out,
                "    BitWindowSlot {{ byte_offset: core::mem::offset_of!({sname_static}, {field_path}) as u32, lb: {}, max_raw: {}, bit_shift: {}, bit_width: {}, storage_kind: {}.as_u8(), flags: {} }},",
                slot.spec.lb,
                slot.spec.max_raw,
                slot.bit_shift,
                slot.spec.bit_width,
                slot.spec.slot_kind.as_rust_expr(),
                slot.spec.flags_rust_expr(),
            );
        }
        let _ = writeln!(out, "];\n");
        "&APER_BIT_WINDOW_SLOTS"
    } else {
        "&[]"
    };

    let bw_runs_ref = if !img.bit_window_runs.is_empty() {
        let _ = writeln!(
            out,
            "static APER_BIT_WINDOW_RUNS: [BitWindowRunDesc; {}] = [",
            img.bit_window_runs.len()
        );
        for run in &img.bit_window_runs {
            let _ = writeln!(
                out,
                "    BitWindowRunDesc {{ slots_start: {}, slot_count: {}, total_bits: {}, _pad: 0 }},",
                run.slots_start, run.slot_count, run.total_bits,
            );
        }
        let _ = writeln!(out, "];\n");
        "&APER_BIT_WINDOW_RUNS"
    } else {
        "&[]"
    };

    let seq_of_ref = if !img.seq_of_tables.is_empty() {
        let _ = writeln!(
            out,
            "static APER_SEQ_OF_TABLES: [SeqOfTableDesc; {}] = [",
            img.seq_of_tables.len()
        );
        for so in &img.seq_of_tables {
            let flags_expr = fmt_seq_of_table_flags(so.flags);
            let ub_expr = if so.ub == u32::MAX {
                "u32::MAX".to_owned()
            } else {
                format!("{}", so.ub)
            };
            let _ = writeln!(
                out,
                "    SeqOfTableDesc {{ elem_struct_idx: {}, flags: {flags_expr}, _pad: 0, lb: {}, ub: {ub_expr} }},",
                so.elem_struct_idx, so.lb,
            );
        }
        let _ = writeln!(out, "];\n");
        "&APER_SEQ_OF_TABLES"
    } else {
        "&[]"
    };

    let struct_exts_ref = if !img.struct_exts.is_empty() {
        let _ = writeln!(
            out,
            "static APER_STRUCT_EXTS: [StructExtDesc; {}] = [",
            img.struct_exts.len()
        );
        for se in &img.struct_exts {
            let ext_off_expr = if let Some(first_mo) = se.first_ext_member {
                let sname_static =
                    rust_type_expr(ctx.ir, ctx.model, ctx.names, se.struct_tid, false, "'static");
                let fname = &ctx.names.field_names[&se.struct_tid][first_mo];
                format!(
                    "{{ let __o = core::mem::offset_of!({sname_static}, {fname}); if __o < u16::MAX as usize {{ __o as u16 }} else {{ u16::MAX }} }}"
                )
            } else {
                "u16::MAX".to_owned()
            };
            let _ = writeln!(
                out,
                "    StructExtDesc {{ items_start: {}, item_count: {}, ext_tail_offset: {ext_off_expr} }},",
                se.items_start, se.item_count,
            );
        }
        let _ = writeln!(out, "];\n");
        "&APER_STRUCT_EXTS"
    } else {
        "&[]"
    };

    let ext_items_ref = if !img.ext_items.is_empty() {
        let _ = writeln!(
            out,
            "static APER_EXT_ITEMS: [ExtItemDesc; {}] = [",
            img.ext_items.len()
        );
        for ei in &img.ext_items {
            let flags = if ei.is_group {
                "ExtItemFlags::IS_GROUP"
            } else {
                "ExtItemFlags::NONE"
            };
            let _ = writeln!(
                out,
                "    ExtItemDesc {{ fields_start: {}, field_count: {}, preamble_bits: {}, flags: {flags} }},",
                ei.fields_start, ei.field_count, ei.preamble_bits,
            );
        }
        let _ = writeln!(out, "];\n");
        "&APER_EXT_ITEMS"
    } else {
        "&[]"
    };

    let choices_ref = if !img.choices.is_empty() {
        let _ = writeln!(
            out,
            "static APER_CHOICES: [ChoiceLayout; {}] = [",
            img.choices.len()
        );
        for c in &img.choices {
            let cname_static =
                rust_type_expr(ctx.ir, ctx.model, ctx.names, c.tid, false, "'static");
            let mut cflags: Vec<&'static str> = Vec::new();
            if c.extensible {
                cflags.push("ChoiceLayoutFlags::EXTENSIBLE");
            }
            if c.is_recursive {
                cflags.push("ChoiceLayoutFlags::IS_RECURSIVE");
            }
            let cflags_expr = if cflags.is_empty() {
                "ChoiceLayoutFlags::NONE".to_owned()
            } else {
                cflags.join(" | ")
            };
            let _ = writeln!(
                out,
                "    ChoiceLayout {{ variants_start: {}, root_count: {}, ext_count: {}, choice_size: core::mem::size_of::<{cname_static}>() as u16, choice_align: core::mem::align_of::<{cname_static}>() as u8, flags: {cflags_expr} }},",
                c.variants_start, c.root_count, c.ext_count,
            );
        }
        let _ = writeln!(out, "];\n");
        "&APER_CHOICES"
    } else {
        "&[]"
    };

    let ioc_keys_u16_ref = if !img.ioc_keys_u16.is_empty() {
        let _ = writeln!(
            out,
            "static APER_IOC_KEYS_U16: [u16; {}] = [",
            img.ioc_keys_u16.len()
        );
        for chunk in img.ioc_keys_u16.chunks(16) {
            let _ = write!(out, "    ");
            for &k in chunk {
                let _ = write!(out, "{k}, ");
            }
            out.push('\n');
        }
        let _ = writeln!(out, "];\n");
        "&APER_IOC_KEYS_U16"
    } else {
        "&[]"
    };

    let ioc_keys_i64_ref = if !img.ioc_keys_i64.is_empty() {
        let _ = writeln!(
            out,
            "static APER_IOC_KEYS_I64: [i64; {}] = [",
            img.ioc_keys_i64.len()
        );
        for chunk in img.ioc_keys_i64.chunks(12) {
            let _ = write!(out, "    ");
            for &k in chunk {
                let _ = write!(out, "{k}, ");
            }
            out.push('\n');
        }
        let _ = writeln!(out, "];\n");
        "&APER_IOC_KEYS_I64"
    } else {
        "&[]"
    };

    let ioc_tables_ref = if !img.ioc_tables.is_empty() {
        let _ = writeln!(
            out,
            "static APER_IOC_TABLES: [IocTableLayout; {}] = [",
            img.ioc_tables.len()
        );
        for ioc in &img.ioc_tables {
            let parent_static =
                rust_type_expr(ctx.ir, ctx.model, ctx.names, ioc.parent_tid, false, "'static");
            let key_fname = &ctx.names.field_names[&ioc.parent_tid][ioc.key_member_offset];
            let ot_static =
                rust_type_expr(ctx.ir, ctx.model, ctx.names, ioc.ot_tid, false, "'static");
            let keys_flag = if ioc.keys_i64 {
                "IocTableFlags::KEYS_I64"
            } else {
                "IocTableFlags::NONE"
            };
            let flags_expr = format!(
                "({keys_flag}) | if core::mem::align_of::<{ot_static}>() == 16 {{ IocTableFlags::ALIGN_16 }} else {{ 0 }}"
            );
            let _ = writeln!(
                out,
                "    IocTableLayout {{ keys_start: {}, variants_start: {}, entry_count: {}, key_offset: core::mem::offset_of!({parent_static}, {key_fname}) as u16, enum_size: core::mem::size_of::<{ot_static}>() as u16, key_kind: {}.as_u8(), flags: {flags_expr} }},",
                ioc.keys_start,
                ioc.variants_start,
                ioc.entry_count,
                ioc.key_kind.as_rust_expr(),
            );
        }
        let _ = writeln!(out, "];\n");
        "&APER_IOC_TABLES"
    } else {
        "&[]"
    };

    let fields_ref = if !img.fields.is_empty() {
        let _ = writeln!(
            out,
            "static APER_FIELD_LAYOUTS: [FieldLayoutEntry; {}] = [",
            img.fields.len()
        );
        for f in &img.fields {
            render_aper_field_entry(out, ctx, f);
        }
        let _ = writeln!(out, "];\n");
        "&APER_FIELD_LAYOUTS"
    } else {
        "&[]"
    };

    let structs_ref = if !img.structs.is_empty() {
        let _ = writeln!(
            out,
            "static APER_STRUCT_LAYOUTS: [StructLayout; {}] = [",
            img.structs.len()
        );
        for s in &img.structs {
            let sname_static =
                rust_type_expr(ctx.ir, ctx.model, ctx.names, s.tid, false, "'static");
            let ext_desc_expr = match s.ext_desc_idx {
                Some(idx) => format!("{idx}"),
                None => "NO_EXT_DESC".to_owned(),
            };
            let _ = writeln!(
                out,
                "    StructLayout {{ type_id: TypeId::new({}), fields_start: {}, field_count: {}, struct_align: core::mem::align_of::<{sname_static}>() as u16, struct_size: core::mem::size_of::<{sname_static}>() as u32, ext_desc_idx: {ext_desc_expr}, _pad: 0 }},",
                s.runtime_tid.as_u32(),
                s.fields_start,
                s.field_count,
            );
        }
        let _ = writeln!(out, "];\n");
        "&APER_STRUCT_LAYOUTS"
    } else {
        "&[]"
    };

    let flat_containers_ref = if !img.flat_containers.is_empty() {
        let _ = writeln!(
            out,
            "static APER_FLAT_CONTAINERS: [FlatIeContainerLayout; {}] = [",
            img.flat_containers.len()
        );
        for fc in &img.flat_containers {
            let sname_static =
                rust_type_expr(ctx.ir, ctx.model, ctx.names, fc.tid, false, "'static");
            let mut cflags: Vec<&'static str> = Vec::new();
            if fc.has_outer_seq_ext {
                cflags.push("FlatIeContainerFlags::HAS_OUTER_SEQ_EXT");
            }
            if fc.extensible {
                cflags.push("FlatIeContainerFlags::EXTENSIBLE");
            }
            if fc.is_ext_container {
                cflags.push("FlatIeContainerFlags::IS_EXT_CONTAINER");
            }
            if fc.has_sorted_index {
                cflags.push("FlatIeContainerFlags::HAS_SORTED_INDEX");
            }
            let cflags_expr = if cflags.is_empty() {
                "FlatIeContainerFlags::NONE".to_owned()
            } else {
                cflags.join(" | ")
            };
            let unknown_off_expr = if fc.extensible {
                format!("core::mem::offset_of!({sname_static}, unknown_ies) as u16")
            } else {
                "0".to_owned()
            };
            let _ = writeln!(
                out,
                "    FlatIeContainerLayout {{ mandatory_mask: {:#x}u64, fields_start: {}, items_start: {}, sorted_keys_start: {}, remap_start: {}, struct_size: core::mem::size_of::<{sname_static}>() as u16, unknown_offset: {unknown_off_expr}, struct_align: core::mem::align_of::<{sname_static}>() as u8, entry_count: {}, flags: {cflags_expr}, _pad: 0 }},",
                fc.mandatory_mask,
                fc.fields_start,
                fc.items_start,
                fc.sorted_keys_start,
                fc.remap_start,
                fc.entry_count,
            );
        }
        let _ = writeln!(out, "];\n");
        "&APER_FLAT_CONTAINERS"
    } else {
        "&[]"
    };

    let flat_ie_items_ref = if !img.flat_ie_items.is_empty() {
        let _ = writeln!(
            out,
            "static APER_FLAT_IE_ITEMS: [FlatIeItemMeta; {}] = [",
            img.flat_ie_items.len()
        );
        for item in &img.flat_ie_items {
            let _ = writeln!(
                out,
                "    FlatIeItemMeta {{ id: {}, criticality: {}, is_mandatory: {} }},",
                item.id,
                item.criticality,
                u8::from(item.is_mandatory),
            );
        }
        let _ = writeln!(out, "];\n");
        "&APER_FLAT_IE_ITEMS"
    } else {
        "&[]"
    };

    let flat_sorted_remap_ref = if !img.flat_sorted_remap.is_empty() {
        let _ = writeln!(
            out,
            "static APER_FLAT_SORTED_REMAP: [u8; {}] = [",
            img.flat_sorted_remap.len()
        );
        for chunk in img.flat_sorted_remap.chunks(24) {
            let _ = write!(out, "    ");
            for &idx in chunk {
                let _ = write!(out, "{idx}, ");
            }
            out.push('\n');
        }
        let _ = writeln!(out, "];\n");
        "&APER_FLAT_SORTED_REMAP"
    } else {
        "&[]"
    };

    let flat_single_ies_ref = if !img.flat_single_ies.is_empty() {
        let _ = writeln!(
            out,
            "static APER_FLAT_SINGLE_IES: [FlatSingleIeDesc; {}] = [",
            img.flat_single_ies.len()
        );
        for single in &img.flat_single_ies {
            let inner_static =
                rust_type_expr(ctx.ir, ctx.model, ctx.names, single.inner_tid, false, "'static");
            let sflags = if single.key_u8 {
                "FlatSingleIeFlags::KEY_U8"
            } else {
                "FlatSingleIeFlags::NONE"
            };
            let _ = writeln!(
                out,
                "    FlatSingleIeDesc {{ field_idx: {}, ie_id: {}, elem_size: core::mem::size_of::<{inner_static}>() as u16, criticality: {}, elem_align: core::mem::align_of::<{inner_static}>() as u8, flags: {sflags}, _pad: 0 }},",
                single.field_idx, single.ie_id, single.criticality,
            );
        }
        let _ = writeln!(out, "];\n");
        "&APER_FLAT_SINGLE_IES"
    } else {
        "&[]"
    };

    let flat_choices_ref = if !img.flat_choice_exts.is_empty() {
        let _ = writeln!(
            out,
            "static APER_FLAT_CHOICES: [FlatChoiceExtLayout; {}] = [",
            img.flat_choice_exts.len()
        );
        for ch in &img.flat_choice_exts {
            let cname_static =
                rust_type_expr(ctx.ir, ctx.model, ctx.names, ch.tid, false, "'static");
            let cflags_expr = if ch.is_recursive {
                "ChoiceLayoutFlags::IS_RECURSIVE"
            } else {
                "ChoiceLayoutFlags::NONE"
            };
            let _ = writeln!(
                out,
                "    FlatChoiceExtLayout {{ variants_start: {}, ext_items_start: {}, wire_root_count: {}, ext_alt_idx: {}, ext_ie_count: {}, choice_size: core::mem::size_of::<{cname_static}>() as u16, choice_align: core::mem::align_of::<{cname_static}>() as u8, flags: {cflags_expr}, _pad: 0 }},",
                ch.variants_start,
                ch.ext_items_start,
                ch.wire_root_count,
                ch.ext_alt_idx,
                ch.ext_ie_count,
            );
        }
        let _ = writeln!(out, "];\n");
        "&APER_FLAT_CHOICES"
    } else {
        "&[]"
    };

    let flat_pdu_envs_ref = if !img.flat_pdu_envs.is_empty() {
        let _ = writeln!(
            out,
            "static APER_FLAT_PDU_ENVELOPES: [FlatPduEnvelopeLayout; {}] = [",
            img.flat_pdu_envs.len()
        );
        for env in &img.flat_pdu_envs {
            let ename_static =
                rust_type_expr(ctx.ir, ctx.model, ctx.names, env.tid, false, "'static");
            let mut pflags: Vec<&'static str> = Vec::new();
            if env.key_u16 {
                pflags.push("FlatPduEnvelopeFlags::KEY_U16");
            }
            if env.has_sorted_keys {
                pflags.push("FlatPduEnvelopeFlags::HAS_SORTED_KEYS");
            }
            let pflags_expr = if pflags.is_empty() {
                "FlatPduEnvelopeFlags::NONE".to_owned()
            } else {
                pflags.join(" | ")
            };
            let _ = writeln!(
                out,
                "    FlatPduEnvelopeLayout {{ variants_start: {}, items_start: {}, keys_start: {}, entry_count: {}, enum_size: core::mem::size_of::<{ename_static}>() as u16, enum_align: core::mem::align_of::<{ename_static}>() as u8, flags: {pflags_expr}, _pad: 0 }},",
                env.variants_start, env.items_start, env.keys_start, env.entry_count,
            );
        }
        let _ = writeln!(out, "];\n");
        "&APER_FLAT_PDU_ENVELOPES"
    } else {
        "&[]"
    };

    // 5. Compile-time layout assertions.
    let _ = writeln!(out, "const _: () = {{");
    for s in &img.structs {
        let sname = rust_type_expr(ctx.ir, ctx.model, ctx.names, s.tid, false, "'static");
        let _ = writeln!(
            out,
            "    assert!((core::mem::size_of::<{sname}>() as u64) <= u32::MAX as u64 && core::mem::align_of::<{sname}>().is_power_of_two() && core::mem::align_of::<{sname}>() <= u16::MAX as usize);"
        );
    }
    for c in &img.choices {
        let cname = rust_type_expr(ctx.ir, ctx.model, ctx.names, c.tid, false, "'static");
        let _ = writeln!(
            out,
            "    assert!(core::mem::size_of::<{cname}>() <= u16::MAX as usize && core::mem::align_of::<{cname}>().is_power_of_two() && core::mem::align_of::<{cname}>() <= u8::MAX as usize);"
        );
    }
    for ioc in &img.ioc_tables {
        let ot_ty = rust_type_expr(ctx.ir, ctx.model, ctx.names, ioc.ot_tid, false, "'static");
        let parent_ty =
            rust_type_expr(ctx.ir, ctx.model, ctx.names, ioc.parent_tid, false, "'static");
        let key_fname = &ctx.names.field_names[&ioc.parent_tid][ioc.key_member_offset];
        let _ = writeln!(
            out,
            "    assert!(core::mem::size_of::<{ot_ty}>() <= u16::MAX as usize && core::mem::align_of::<{ot_ty}>().is_power_of_two() && core::mem::align_of::<{ot_ty}>() <= 16 && core::mem::offset_of!({parent_ty}, {key_fname}) <= u16::MAX as usize);"
        );
    }
    for single in &img.flat_single_ies {
        let inner_ty =
            rust_type_expr(ctx.ir, ctx.model, ctx.names, single.inner_tid, false, "'static");
        let _ = writeln!(
            out,
            "    assert!(core::mem::size_of::<{inner_ty}>() <= u16::MAX as usize && core::mem::align_of::<{inner_ty}>().is_power_of_two() && core::mem::align_of::<{inner_ty}>() <= u8::MAX as usize);"
        );
    }
    for fc in &img.flat_containers {
        let sname = rust_type_expr(ctx.ir, ctx.model, ctx.names, fc.tid, false, "'static");
        if fc.extensible {
            let _ = writeln!(
                out,
                "    assert!(core::mem::size_of::<{sname}>() <= u16::MAX as usize && core::mem::align_of::<{sname}>().is_power_of_two() && core::mem::align_of::<{sname}>() <= u8::MAX as usize && core::mem::offset_of!({sname}, unknown_ies) <= u16::MAX as usize);"
            );
        } else {
            let _ = writeln!(
                out,
                "    assert!(core::mem::size_of::<{sname}>() <= u16::MAX as usize && core::mem::align_of::<{sname}>().is_power_of_two() && core::mem::align_of::<{sname}>() <= u8::MAX as usize);"
            );
        }
    }
    for ch in &img.flat_choice_exts {
        let ename = rust_type_expr(ctx.ir, ctx.model, ctx.names, ch.tid, false, "'static");
        let _ = writeln!(
            out,
            "    assert!(core::mem::size_of::<{ename}>() <= u16::MAX as usize && core::mem::align_of::<{ename}>().is_power_of_two() && core::mem::align_of::<{ename}>() >= 8 && core::mem::align_of::<{ename}>() <= u8::MAX as usize);"
        );
    }
    for env in &img.flat_pdu_envs {
        let ename = rust_type_expr(ctx.ir, ctx.model, ctx.names, env.tid, false, "'static");
        let _ = writeln!(
            out,
            "    assert!(core::mem::size_of::<{ename}>() <= u16::MAX as usize && core::mem::align_of::<{ename}>().is_power_of_two() && core::mem::align_of::<{ename}>() >= 8 && core::mem::align_of::<{ename}>() <= u8::MAX as usize);"
        );
    }
    for entry in &custom.entries {
        let field_ty_static = rust_type_expr(
            ctx.ir,
            ctx.model,
            ctx.names,
            entry.field_tid,
            entry.boxed,
            "'static",
        );
        let _ = writeln!(
            out,
            "    assert!(core::mem::size_of::<{field_ty_static}>() <= u16::MAX as usize && core::mem::align_of::<{field_ty_static}>().is_power_of_two() && core::mem::align_of::<{field_ty_static}>() <= u16::MAX as usize);"
        );
    }
    let _ = writeln!(out, "}};\n");

    // 6. Top-level `APER_TABLE_SCHEMA`.
    let _ = writeln!(
        out,
        "pub static APER_TABLE_SCHEMA: AperTableSchema<'static> = AperTableSchema {{"
    );
    let _ = writeln!(out, "    ir: SCHEMA_IR,");
    let _ = writeln!(out, "    structs: {structs_ref},");
    let _ = writeln!(out, "    fields: {fields_ref},");
    let _ = writeln!(out, "    custom_meta: {custom_meta_ref},");
    let _ = writeln!(out, "    custom_decode_dispatch: {custom_dec_opt},");
    let _ = writeln!(out, "    custom_encode_dispatch: {custom_enc_opt},");
    let _ = writeln!(out, "    bit_window_runs: {bw_runs_ref},");
    let _ = writeln!(out, "    bit_window_slots: {bw_slots_ref},");
    let _ = writeln!(out, "    seq_of_tables: {seq_of_ref},");
    let _ = writeln!(out, "    struct_exts: {struct_exts_ref},");
    let _ = writeln!(out, "    ext_items: {ext_items_ref},");
    let _ = writeln!(out, "    choices: {choices_ref},");
    let _ = writeln!(out, "    ioc_tables: {ioc_tables_ref},");
    let _ = writeln!(out, "    ioc_keys_u16: {ioc_keys_u16_ref},");
    let _ = writeln!(out, "    ioc_keys_i64: {ioc_keys_i64_ref},");
    if img.has_flat_tables() {
        let _ = writeln!(out, "    flat_ie: AperFlatIeTables {{");
        let _ = writeln!(out, "        containers: {flat_containers_ref},");
        let _ = writeln!(out, "        ie_items: {flat_ie_items_ref},");
        let _ = writeln!(out, "        sorted_remap: {flat_sorted_remap_ref},");
        let _ = writeln!(out, "        single_ies: {flat_single_ies_ref},");
        let _ = writeln!(out, "        choices: {flat_choices_ref},");
        let _ = writeln!(out, "        pdu_envelopes: {flat_pdu_envs_ref},");
        let _ = writeln!(out, "        ops: Some(&APER_FLAT_IE_OPS),");
        let _ = writeln!(out, "    }},");
    } else {
        let _ = writeln!(out, "    flat_ie: AperFlatIeTables::EMPTY,");
    }
    let _ = writeln!(out, "}};\n");
}

fn aper_op_tuple(op: FieldStorageOp) -> (&'static str, u32, String) {
    match op {
        FieldStorageOp::Bool => ("FieldStorageKind::Bool", 0, "TypeId::INVALID".to_owned()),
        FieldStorageOp::Null => ("FieldStorageKind::Null", 0, "TypeId::INVALID".to_owned()),
        FieldStorageOp::FastConstrainedInt { scalar, lb, range } => {
            let sk = match scalar {
                IntScalar::U8 => "FieldStorageKind::FastConstrainedU8",
                IntScalar::U16 => "FieldStorageKind::FastConstrainedU16",
                IntScalar::U32 => "FieldStorageKind::FastConstrainedU32",
                IntScalar::I8 => "FieldStorageKind::FastConstrainedI8",
                IntScalar::I16 => "FieldStorageKind::FastConstrainedI16",
                IntScalar::I32 => "FieldStorageKind::FastConstrainedI32",
                _ => unreachable!("FastConstrainedInt only covers 8/16/32-bit scalars"),
            };
            (sk, lb as u32, format!("TypeId::new({range})"))
        }
        FieldStorageOp::FastRootEnum {
            repr_bits,
            root_count,
        } => {
            let sk = match repr_bits {
                8 => "FieldStorageKind::FastRootEnumU8",
                16 => "FieldStorageKind::FastRootEnumU16",
                _ => "FieldStorageKind::FastRootEnumU32",
            };
            (sk, root_count, "TypeId::INVALID".to_owned())
        }
        FieldStorageOp::FastExtEnum { root_count } => (
            "FieldStorageKind::FastExtEnum",
            u32::from(root_count),
            "TypeId::INVALID".to_owned(),
        ),
        FieldStorageOp::FastFixedBits { width_bucket, bits } => {
            let sk = match width_bucket {
                8 => "FieldStorageKind::FastFixedBitsU8",
                16 => "FieldStorageKind::FastFixedBitsU16",
                32 => "FieldStorageKind::FastFixedBitsU32",
                _ => "FieldStorageKind::FastFixedBitsU64",
            };
            (sk, u32::from(bits), "TypeId::INVALID".to_owned())
        }
        FieldStorageOp::FastSmallBits {
            width_bucket,
            lb,
            ub,
        } => {
            let sk = match width_bucket {
                8 => "FieldStorageKind::FastSmallBitsU8",
                16 => "FieldStorageKind::FastSmallBitsU16",
                32 => "FieldStorageKind::FastSmallBitsU32",
                _ => "FieldStorageKind::FastSmallBitsU64",
            };
            let aux = (u32::from(lb) << 8) | u32::from(ub);
            (sk, aux, "TypeId::INVALID".to_owned())
        }
        FieldStorageOp::InlineBytes { len } => (
            "FieldStorageKind::InlineBytes",
            u32::from(len),
            "TypeId::INVALID".to_owned(),
        ),
        FieldStorageOp::DirectIrInt { scalar, rt_tid } => {
            let sk = match scalar {
                IntScalar::U8 => "FieldStorageKind::IntU8",
                IntScalar::U16 => "FieldStorageKind::IntU16",
                IntScalar::U32 => "FieldStorageKind::IntU32",
                IntScalar::U64 => "FieldStorageKind::IntU64",
                IntScalar::I8 => "FieldStorageKind::IntI8",
                IntScalar::I16 => "FieldStorageKind::IntI16",
                IntScalar::I32 => "FieldStorageKind::IntI32",
                IntScalar::I64 => "FieldStorageKind::IntI64",
                IntScalar::I128 => "FieldStorageKind::IntI128",
            };
            (sk, 0, format!("TypeId::new({})", rt_tid.as_u32()))
        }
        FieldStorageOp::DirectIrFixedBitsU128 { bits, rt_tid } => (
            "FieldStorageKind::FixedBitsU128",
            u32::from(bits),
            format!("TypeId::new({})", rt_tid.as_u32()),
        ),
        FieldStorageOp::DirectIrBitSlice { rt_tid } => (
            "FieldStorageKind::BitSlice",
            0,
            format!("TypeId::new({})", rt_tid.as_u32()),
        ),
        FieldStorageOp::DirectIrOctetSlice { rt_tid } => (
            "FieldStorageKind::OctetSlice",
            0,
            format!("TypeId::new({})", rt_tid.as_u32()),
        ),
        FieldStorageOp::DirectIrStrSlice { rt_tid } => (
            "FieldStorageKind::StrSlice",
            0,
            format!("TypeId::new({})", rt_tid.as_u32()),
        ),
        FieldStorageOp::OpenTypeSlice => (
            "FieldStorageKind::OpenTypeSlice",
            0,
            "TypeId::INVALID".to_owned(),
        ),
        FieldStorageOp::NestedSeq { struct_idx } => (
            "FieldStorageKind::NestedSeq",
            struct_idx,
            "TypeId::INVALID".to_owned(),
        ),
        FieldStorageOp::Choice { choice_idx } => (
            "FieldStorageKind::Choice",
            choice_idx,
            "TypeId::INVALID".to_owned(),
        ),
        FieldStorageOp::SeqOfTableStruct { desc_idx } => (
            "FieldStorageKind::SeqOfTableStruct",
            u32::from(desc_idx),
            "TypeId::INVALID".to_owned(),
        ),
        FieldStorageOp::BitWindowRun { run_idx } => (
            "FieldStorageKind::BitWindowRun",
            run_idx,
            "TypeId::INVALID".to_owned(),
        ),
        FieldStorageOp::KeyedOpenType { ioc_idx } => (
            "FieldStorageKind::KeyedOpenType",
            u32::from(ioc_idx),
            "TypeId::INVALID".to_owned(),
        ),
        FieldStorageOp::FlatIeContainer { container_idx } => (
            "FieldStorageKind::FlatIeContainer",
            container_idx,
            "TypeId::INVALID".to_owned(),
        ),
        FieldStorageOp::OptRawExtContainer => (
            "FieldStorageKind::OptRawExtContainer",
            0,
            "TypeId::INVALID".to_owned(),
        ),
        FieldStorageOp::FlatChoiceWithExt { choice_idx } => (
            "FieldStorageKind::FlatChoiceWithExt",
            choice_idx,
            "TypeId::INVALID".to_owned(),
        ),
        FieldStorageOp::FlatPduEnvelope { env_idx } => (
            "FieldStorageKind::FlatPduEnvelope",
            env_idx,
            "TypeId::INVALID".to_owned(),
        ),
        FieldStorageOp::Custom { cb_idx } => (
            "FieldStorageKind::Custom",
            u32::from(cb_idx),
            "TypeId::INVALID".to_owned(),
        ),
        FieldStorageOp::BatchConstrainedInt { .. } => {
            unreachable!("BatchConstrainedInt is UPER-only")
        }
    }
}

fn render_aper_field_entry(out: &mut String, ctx: &AperEmitter<'_>, f: &LoweredFieldEntry) {
    let (sk_str, aux, type_id_expr) = aper_op_tuple(f.op);
    let opt_flag = match f.optional_mode {
        FieldOptionalMode::Mandatory => "FieldOptionalKind::MANDATORY",
        FieldOptionalMode::MandatoryArenaRef => "FieldOptionalKind::MANDATORY_ARENA_REF",
        FieldOptionalMode::Optional => "FieldOptionalKind::OPTIONAL",
        FieldOptionalMode::OptArenaRef => "FieldOptionalKind::OPT_ARENA_REF",
        FieldOptionalMode::OptNicheSlice => "FieldOptionalKind::OPT_NICHE_SLICE",
        FieldOptionalMode::OptNicheBitSlice => "FieldOptionalKind::OPT_NICHE_BIT_SLICE",
        FieldOptionalMode::OptSmallBits => "FieldOptionalKind::OPT_SMALL_BITS",
        FieldOptionalMode::OptUnitFlag => "FieldOptionalKind::OPT_UNIT_FLAG",
        FieldOptionalMode::ExtGroupMandatory => "FieldOptionalKind::EXT_GROUP_MANDATORY",
        FieldOptionalMode::ExtGroupArenaRef => "FieldOptionalKind::EXT_GROUP_ARENA_REF",
        FieldOptionalMode::ExtGroupNicheSlice => "FieldOptionalKind::EXT_GROUP_NICHE_SLICE",
        FieldOptionalMode::ExtGroupNicheBitSlice => "FieldOptionalKind::EXT_GROUP_NICHE_BIT_SLICE",
        FieldOptionalMode::ExtGroupSmallBits => "FieldOptionalKind::EXT_GROUP_SMALL_BITS",
        FieldOptionalMode::ExtGroupUnitFlag => "FieldOptionalKind::EXT_GROUP_UNIT_FLAG",
    };

    let (offset_expr, opt_val_off) = match f.target {
        FieldTarget::BitWindowRunSentinel | FieldTarget::NullVariant => {
            ("0".to_owned(), "0".to_owned())
        }
        FieldTarget::FlatSingleIeElem { .. } => ("0".to_owned(), "0".to_owned()),
        FieldTarget::StructMember {
            struct_tid,
            member_offset,
            field_tid,
            boxed,
        } => {
            let sname_static =
                rust_type_expr(ctx.ir, ctx.model, ctx.names, struct_tid, false, "'static");
            let fname = &ctx.names.field_names[&struct_tid][member_offset];
            let val_off = match f.optional_mode {
                FieldOptionalMode::Optional | FieldOptionalMode::ExtGroupMandatory => {
                    let fty = rust_type_expr(ctx.ir, ctx.model, ctx.names, field_tid, boxed, "'static");
                    format!("AsnOpt::<{fty}>::VALUE_OFFSET as u16")
                }
                _ => "0".to_owned(),
            };
            (
                format!("core::mem::offset_of!({sname_static}, {fname}) as u32"),
                val_off,
            )
        }
        FieldTarget::ChoiceVariant { choice_tid, .. }
        | FieldTarget::FlatChoiceVariant { choice_tid, .. } => {
            let cname = rust_type_expr(ctx.ir, ctx.model, ctx.names, choice_tid, false, "'static");
            (format!("core::mem::align_of::<{cname}>() as u32"), "0".to_owned())
        }
        FieldTarget::IocVariant { ot_tid, .. } => {
            let oname = rust_type_expr(ctx.ir, ctx.model, ctx.names, ot_tid, false, "'static");
            (format!("core::mem::align_of::<{oname}>() as u32"), "0".to_owned())
        }
        FieldTarget::FlatPduVariant { env_tid, .. } => {
            let ename = rust_type_expr(ctx.ir, ctx.model, ctx.names, env_tid, false, "'static");
            (format!("core::mem::align_of::<{ename}>() as u32"), "0".to_owned())
        }
        FieldTarget::FlatContainerField {
            container_tid,
            entry_idx,
            target_tid,
        } => {
            let sname =
                rust_type_expr(ctx.ir, ctx.model, ctx.names, container_tid, false, "'static");
            let fname = &ctx.names.flat_container_fields[&container_tid][entry_idx];
            let val_off = if f.optional_mode == FieldOptionalMode::Optional {
                let bty =
                    rust_type_expr(ctx.ir, ctx.model, ctx.names, target_tid, false, "'static");
                format!("AsnOpt::<{bty}>::VALUE_OFFSET as u16")
            } else {
                "0".to_owned()
            };
            (
                format!("core::mem::offset_of!({sname}, {fname}) as u32"),
                val_off,
            )
        }
    };

    let _ = writeln!(
        out,
        "    FieldLayoutEntry {{ offset: {offset_expr}, type_id: {type_id_expr}, storage_kind: {sk_str}.as_u8(), is_optional: {opt_flag}, opt_value_offset: {opt_val_off}, aux: {aux} }},"
    );
}

fn render_aper_custom_decode_arm(ctx: &AperEmitter<'_>, entry: &CustomOpEntry) -> String {
    let field_ty_a =
        rust_type_expr(ctx.ir, ctx.model, ctx.names, entry.field_tid, entry.boxed, "'a");

    match &entry.decode_op {
        CustomDecodeOp::BoxedTableStruct {
            struct_idx,
            recursive,
            inner_tid,
        } => {
            let inner_ty_a =
                rust_type_expr(ctx.ir, ctx.model, ctx.names, *inner_tid, false, "'a");
            format!(
                "// SAFETY: `{inner_ty_a}` matches `APER_TABLE_SCHEMA.structs[{struct_idx}]`.\n            let __ptr = unsafe {{ __aper_tbl_decode_boxed_table_raw(reader, arena, {struct_idx}, {recursive})? }};\n            // SAFETY: Helper initialized `{inner_ty_a}` in `arena` for `'a`; `dst` is validated for `{field_ty_a}`.\n            unsafe {{ dst.cast::<{field_ty_a}>().write(&*__ptr.cast::<{inner_ty_a}>()); }}\n            Ok(())"
            )
        }
        CustomDecodeOp::BoxedTableChoice {
            choice_idx,
            inner_tid,
        } => {
            let inner_ty_a =
                rust_type_expr(ctx.ir, ctx.model, ctx.names, *inner_tid, false, "'a");
            format!(
                "// SAFETY: `{inner_ty_a}` matches `APER_TABLE_SCHEMA.choices[{choice_idx}]`.\n            let __ptr = unsafe {{ __aper_tbl_decode_boxed_choice_raw(reader, arena, {choice_idx})? }};\n            // SAFETY: Helper initialized `{inner_ty_a}` in `arena` for `'a`; `dst` is validated for `{field_ty_a}`.\n            unsafe {{ dst.cast::<{field_ty_a}>().write(&*__ptr.cast::<{inner_ty_a}>()); }}\n            Ok(())"
            )
        }
        CustomDecodeOp::BoxedCustom {
            inner_cb_idx,
            inner_tid,
        } => {
            let inner_ty_a =
                rust_type_expr(ctx.ir, ctx.model, ctx.names, *inner_tid, false, "'a");
            format!(
                "// SAFETY: `{inner_ty_a}` matches `APER_CUSTOM_META[{inner_cb_idx}]`.\n            let __ptr = unsafe {{ __aper_tbl_decode_boxed_custom_raw(reader, arena, {inner_cb_idx})? }};\n            // SAFETY: Helper initialized `{inner_ty_a}` in `arena` for `'a`; `dst` is validated for `{field_ty_a}`.\n            unsafe {{ dst.cast::<{field_ty_a}>().write(&*__ptr.cast::<{inner_ty_a}>()); }}\n            Ok(())"
            )
        }
        CustomDecodeOp::FlatIeContainer { container_idx, .. } => {
            format!(
                "// SAFETY: `APER_TABLE_SCHEMA.flat_ie.containers[{container_idx}]` was compile-time layout-asserted for `{field_ty_a}` at `dst`.\n            unsafe {{ decode_flat_ie_container_into_trusted(reader, arena, &APER_TABLE_SCHEMA, {container_idx}, dst, 0) }}"
            )
        }
        CustomDecodeOp::FlatChoiceExt { choice_idx, .. } => {
            format!(
                "// SAFETY: `APER_TABLE_SCHEMA.flat_ie.choices[{choice_idx}]` was compile-time layout-asserted for `{field_ty_a}` at `dst`.\n            unsafe {{ decode_flat_choice_ext_into_trusted(reader, arena, &APER_TABLE_SCHEMA, {choice_idx}, dst, 0) }}"
            )
        }
        CustomDecodeOp::FlatPduEnvelope { env_idx, .. } => {
            format!(
                "// SAFETY: `APER_TABLE_SCHEMA.flat_ie.pdu_envelopes[{env_idx}]` was compile-time layout-asserted for `{field_ty_a}` at `dst`.\n            unsafe {{ decode_flat_pdu_envelope_into_trusted(reader, arena, &APER_TABLE_SCHEMA, {env_idx}, dst, 0) }}"
            )
        }
        CustomDecodeOp::TableStruct {
            struct_idx,
            recursive,
            ..
        } => {
            if *recursive {
                format!(
                    "reader.enter_depth()?;\n            // SAFETY: Table-engine `AperTableSchema` was verified by compile-time layout assertions for `{field_ty_a}` at `dst`.\n            let __res = unsafe {{ decode_struct_into_trusted(reader, arena, &APER_TABLE_SCHEMA, {struct_idx}, dst, 0) }};\n            reader.exit_depth();\n            __res"
                )
            } else {
                format!(
                    "// SAFETY: Table-engine `AperTableSchema` was verified by compile-time layout assertions for `{field_ty_a}` at `dst`.\n            unsafe {{ decode_struct_into_trusted(reader, arena, &APER_TABLE_SCHEMA, {struct_idx}, dst, 0) }}"
                )
            }
        }
        CustomDecodeOp::TableChoice { choice_idx, .. } => {
            format!(
                "// SAFETY: Table-engine `AperTableSchema` was verified by compile-time layout assertions for `{field_ty_a}` at `dst`.\n            unsafe {{ decode_choice_into_trusted(reader, arena, &APER_TABLE_SCHEMA, {choice_idx}, dst, 0) }}"
            )
        }
        CustomDecodeOp::UnrolledNominal { tid } => {
            let tname = ctx.names.type_name(*tid);
            format!(
                "// SAFETY: Table-engine `AperTableSchema` validated alignment and bounds for `{field_ty_a}` at `dst`.\n            unsafe {{ {tname}::__decode_into(reader, arena, dst.cast::<{field_ty_a}>()) }}"
            )
        }
        CustomDecodeOp::OutlinedHelper { helper_id, .. } => {
            format!(
                "// SAFETY: Table-engine `AperTableSchema` validated alignment and bounds for `{field_ty_a}` at `dst`.\n            unsafe {{ __aper_tbl_dec_fv_{helper_id}(reader, arena, dst) }}"
            )
        }
        CustomDecodeOp::SeqOfTableStructSlice {
            seq_of_tid,
            elem_tid,
            struct_idx,
            recursive,
        } => {
            let len_decode = aper_seq_of_len_decode_expr(ctx, *seq_of_tid, "reader");
            let elem_ty_a =
                rust_type_expr(ctx.ir, ctx.model, ctx.names, *elem_tid, false, "'a");
            format!(
                "let __cnt = {len_decode};\n            let val: {field_ty_a} = if __cnt == 0 {{ &[] }} else {{\n                // SAFETY: `{elem_ty_a}` matches `APER_TABLE_SCHEMA.structs[{struct_idx}]`.\n                let __ptr = unsafe {{ __aper_tbl_decode_table_slice_raw(reader, arena, __cnt, {struct_idx}, {recursive})? }};\n                // SAFETY: Helper initialized `__cnt` aligned `{elem_ty_a}` elements in `arena` for `'a`.\n                unsafe {{ core::slice::from_raw_parts(__ptr.cast::<{elem_ty_a}>(), __cnt) }}\n            }};\n            // SAFETY: Table-engine `AperTableSchema` validated alignment and bounds for `{field_ty_a}` at `dst`.\n            unsafe {{ dst.cast::<{field_ty_a}>().write(val); }}\n            Ok(())"
            )
        }
        CustomDecodeOp::SeqOfTableChoiceSlice {
            seq_of_tid,
            elem_tid,
            choice_idx,
        } => {
            let len_decode = aper_seq_of_len_decode_expr(ctx, *seq_of_tid, "reader");
            let elem_ty_a =
                rust_type_expr(ctx.ir, ctx.model, ctx.names, *elem_tid, false, "'a");
            format!(
                "let __cnt = {len_decode};\n            let val: {field_ty_a} = if __cnt == 0 {{ &[] }} else {{\n                // SAFETY: `{elem_ty_a}` matches `APER_TABLE_SCHEMA.choices[{choice_idx}]`.\n                let __ptr = unsafe {{ __aper_tbl_decode_choice_slice_raw(reader, arena, __cnt, {choice_idx})? }};\n                // SAFETY: Helper initialized `__cnt` aligned `{elem_ty_a}` elements in `arena` for `'a`.\n                unsafe {{ core::slice::from_raw_parts(__ptr.cast::<{elem_ty_a}>(), __cnt) }}\n            }};\n            // SAFETY: Table-engine `AperTableSchema` validated alignment and bounds for `{field_ty_a}` at `dst`.\n            unsafe {{ dst.cast::<{field_ty_a}>().write(val); }}\n            Ok(())"
            )
        }
        CustomDecodeOp::SeqOfUnrolledNominalSlice {
            seq_of_tid,
            elem_tid,
            elem_concrete,
        } => {
            let len_decode = aper_seq_of_len_decode_expr(ctx, *seq_of_tid, "reader");
            let elem_ty_a = rust_type_expr(ctx.ir, ctx.model, ctx.names, *elem_tid, false, "'a");
            let elem_name = ctx.names.type_name(*elem_concrete);
            format!(
                "let __cnt = {len_decode};\n            let val: {field_ty_a} = __vasn_decode_slice_into(arena, __cnt, |__arena, __slot: *mut {elem_ty_a}| {{\n                // SAFETY: `__slot` is aligned and writable for `{elem_ty_a}` in `arena` for `'a`.\n                unsafe {{ {elem_name}::__decode_into(reader, __arena, __slot)?; }}\n                Ok(())\n            }})?;\n            // SAFETY: Table-engine `AperTableSchema` validated alignment and bounds for `{field_ty_a}` at `dst`.\n            unsafe {{ dst.cast::<{field_ty_a}>().write(val); }}\n            Ok(())"
            )
        }
        CustomDecodeOp::SeqOfCustomSlice {
            seq_of_tid,
            elem_tid,
            elem_boxed,
            elem_cb_idx,
        } => {
            let len_decode = aper_seq_of_len_decode_expr(ctx, *seq_of_tid, "reader");
            let elem_ty_a =
                rust_type_expr(ctx.ir, ctx.model, ctx.names, *elem_tid, *elem_boxed, "'a");
            format!(
                "let __cnt = {len_decode};\n            let val: {field_ty_a} = if __cnt == 0 {{ &[] }} else {{\n                // SAFETY: `{elem_ty_a}` matches `APER_CUSTOM_META[{elem_cb_idx}]`.\n                let __ptr = unsafe {{ __aper_tbl_decode_custom_slice_raw(reader, arena, __cnt, {elem_cb_idx})? }};\n                // SAFETY: Helper initialized `__cnt` aligned `{elem_ty_a}` elements in `arena` for `'a`.\n                unsafe {{ core::slice::from_raw_parts(__ptr.cast::<{elem_ty_a}>(), __cnt) }}\n            }};\n            // SAFETY: Table-engine `AperTableSchema` validated alignment and bounds for `{field_ty_a}` at `dst`.\n            unsafe {{ dst.cast::<{field_ty_a}>().write(val); }}\n            Ok(())"
            )
        }
        CustomDecodeOp::LeafValue { tid } => {
            let dec_expr = emit_decode_value_expr(ctx, *tid, false, "reader", "arena");
            format!(
                "let val: {field_ty_a} = {dec_expr};\n            // SAFETY: Table-engine `AperTableSchema` validated alignment and bounds for `{field_ty_a}` at `dst`.\n            unsafe {{ dst.cast::<{field_ty_a}>().write(val); }}\n            Ok(())"
            )
        }
        CustomDecodeOp::SeqOfBatchBool { .. } | CustomDecodeOp::SeqOfBatchInt { .. } => {
            unreachable!("BatchBool / BatchInt custom arms are UPER-only")
        }
    }
}
