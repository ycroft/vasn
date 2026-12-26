//! Pure Phase 4 UPER `.rodata` Table VM schema renderer (`rust_uper/table_emit.rs`).
//!
//! Renders Phase 3 [`crate::codegen::lower::TableImage`] and [`crate::codegen::lower::CustomOpTable`]
//! directly into Rust statics, custom dispatchers, and compile-time layout assertions — zero
//! field classification, zero deduplication logic, and zero `IrTables::members` access.

use std::fmt::Write as _;

use crate::codegen::decide::SeqOfDecision;
use crate::codegen::ir_view::IntScalar;
use crate::codegen::lower::{
    CustomDecodeOp, CustomOpEntry, FieldOptionalMode, FieldStorageOp, FieldTarget,
    LoweredFieldEntry,
};
use crate::codegen::model::{EdgeStorage, LogicalType};
use crate::codegen::rust_common::{fmt_seq_of_table_flags, rust_type_expr};

use super::UperEmitter;
use super::expr::{
    emit_decode_unboxed_into_stmt, emit_decode_value_expr, emit_encode_value_stmt,
    uper_seq_of_len_decode_expr,
};

/// Renders the entire UPER Table Engine section (`UPER_TABLE_SCHEMA`, custom dispatchers,
/// helpers, static tables, and compile-time layout assertions).
pub(super) fn emit_uper_table_schema(out: &mut String, ctx: &UperEmitter<'_>) {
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
        "// UPER Table Engine Layouts & Index-Dispatched Custom Codecs"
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

    if custom.uses_choice_slice_helper {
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

    if custom.uses_custom_slice_helper {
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

    if custom.uses_boxed_table_helper {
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

    if custom.uses_boxed_choice_helper {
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

    if custom.uses_boxed_custom_helper {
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

    // 2. Outlined `FixedVec` / `BatchStruct` decode helpers.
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
            "unsafe fn __uper_tbl_dec_out_{}<'a>(reader: &mut BitReader<'a>, arena: &mut BumpArena<'a>, dst: *mut u8) -> Result<(), CodecError> {{",
            h.helper_id
        );
        let _ = writeln!(out, "    {into_stmt}");
        let _ = writeln!(out, "    Ok(())");
        let _ = writeln!(out, "}}\n");
    }

    // 3. Index-dispatched custom codec matchers & `UPER_CUSTOM_META`.
    let (custom_meta_ref, custom_dec_opt, custom_enc_opt) = if !custom.entries.is_empty() {
        let _ = writeln!(out, "#[inline(never)]");
        let _ = writeln!(out, "#[allow(unused_variables)]");
        let _ = writeln!(
            out,
            "unsafe fn __uper_tbl_custom_decode<'a>(idx: u16, reader: &mut BitReader<'a>, arena: &mut BumpArena<'a>, dst: *mut u8) -> Result<(), CodecError> {{"
        );
        let _ = writeln!(out, "    match idx {{");
        for (i, entry) in custom.entries.iter().enumerate() {
            let dec_arm = render_uper_custom_decode_arm(ctx, entry);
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
            "unsafe fn __uper_tbl_custom_encode(idx: u16, writer: &mut BitWriter<'_>, predictor: &mut OpenTypeLenPredictor, src: *const u8) -> Result<(), CodecError> {{"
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
                "            // SAFETY: Table-engine `UperTableSchema` validated alignment and initialization of `{field_ty_elided}` at `src`."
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
            "static UPER_CUSTOM_META: [CustomCodecMeta; {}] = [",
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
            "&UPER_CUSTOM_META",
            "Some(__uper_tbl_custom_decode)",
            "Some(__uper_tbl_custom_encode)",
        )
    } else {
        ("&[]", "None", "None")
    };

    // 4. Static `.rodata` descriptor arrays (in exact schema section order).
    let bw_slots_ref = if !img.bit_window_slots.is_empty() {
        let _ = writeln!(
            out,
            "static UPER_BIT_WINDOW_SLOTS: [BitWindowSlot; {}] = [",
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
        "&UPER_BIT_WINDOW_SLOTS"
    } else {
        "&[]"
    };

    let bw_runs_ref = if !img.bit_window_runs.is_empty() {
        let _ = writeln!(
            out,
            "static UPER_BIT_WINDOW_RUNS: [BitWindowRunDesc; {}] = [",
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
        "&UPER_BIT_WINDOW_RUNS"
    } else {
        "&[]"
    };

    let seq_of_ref = if !img.seq_of_tables.is_empty() {
        let _ = writeln!(
            out,
            "static UPER_SEQ_OF_TABLES: [SeqOfTableDesc; {}] = [",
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
        "&UPER_SEQ_OF_TABLES"
    } else {
        "&[]"
    };

    let batch_ints_ref = if !img.batch_ints.is_empty() {
        let _ = writeln!(
            out,
            "static UPER_BATCH_INTS: [BatchIntDesc; {}] = [",
            img.batch_ints.len()
        );
        for bi in &img.batch_ints {
            let ek_expr = match bi.elem_kind {
                0 => "BatchIntElemKind::U8",
                1 => "BatchIntElemKind::U16",
                2 => "BatchIntElemKind::I8",
                3 => "BatchIntElemKind::I16",
                _ => "BatchIntElemKind::Bool",
            };
            let flags_expr = if bi.size_extensible {
                "BatchIntFlags::SIZE_EXTENSIBLE"
            } else {
                "BatchIntFlags::NONE"
            };
            let ub_expr = if bi.size_ub == u32::MAX {
                "u32::MAX".to_owned()
            } else {
                format!("{}", bi.size_ub)
            };
            let _ = writeln!(
                out,
                "    BatchIntDesc {{ lb: {}, ub: {}, size_lb: {}, size_ub: {ub_expr}, elem_bits: {}, elem_kind: {ek_expr}.as_u8(), flags: {flags_expr}, _pad: 0 }},",
                bi.lb, bi.ub, bi.size_lb, bi.elem_bits,
            );
        }
        let _ = writeln!(out, "];\n");
        "&UPER_BATCH_INTS"
    } else {
        "&[]"
    };

    let struct_exts_ref = if !img.struct_exts.is_empty() {
        let _ = writeln!(
            out,
            "static UPER_STRUCT_EXTS: [StructExtDesc; {}] = [",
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
        "&UPER_STRUCT_EXTS"
    } else {
        "&[]"
    };

    let ext_items_ref = if !img.ext_items.is_empty() {
        let _ = writeln!(
            out,
            "static UPER_EXT_ITEMS: [ExtItemDesc; {}] = [",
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
        "&UPER_EXT_ITEMS"
    } else {
        "&[]"
    };

    let choices_ref = if !img.choices.is_empty() {
        let _ = writeln!(
            out,
            "static UPER_CHOICES: [ChoiceLayout; {}] = [",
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
        "&UPER_CHOICES"
    } else {
        "&[]"
    };

    let ioc_keys_u16_ref = if !img.ioc_keys_u16.is_empty() {
        let _ = writeln!(
            out,
            "static UPER_IOC_KEYS_U16: [u16; {}] = [",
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
        "&UPER_IOC_KEYS_U16"
    } else {
        "&[]"
    };

    let ioc_keys_i64_ref = if !img.ioc_keys_i64.is_empty() {
        let _ = writeln!(
            out,
            "static UPER_IOC_KEYS_I64: [i64; {}] = [",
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
        "&UPER_IOC_KEYS_I64"
    } else {
        "&[]"
    };

    let ioc_tables_ref = if !img.ioc_tables.is_empty() {
        let _ = writeln!(
            out,
            "static UPER_IOC_TABLES: [IocTableLayout; {}] = [",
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
        "&UPER_IOC_TABLES"
    } else {
        "&[]"
    };

    let fields_ref = if !img.fields.is_empty() {
        let _ = writeln!(
            out,
            "static UPER_FIELD_LAYOUTS: [FieldLayoutEntry; {}] = [",
            img.fields.len()
        );
        for f in &img.fields {
            render_uper_field_entry(out, ctx, f);
        }
        let _ = writeln!(out, "];\n");
        "&UPER_FIELD_LAYOUTS"
    } else {
        "&[]"
    };

    let structs_ref = if !img.structs.is_empty() {
        let _ = writeln!(
            out,
            "static UPER_STRUCT_LAYOUTS: [StructLayout; {}] = [",
            img.structs.len()
        );
        for s in &img.structs {
            let sname_static =
                rust_type_expr(ctx.ir, ctx.model, ctx.names, s.tid, false, "'static");
            let ext_desc_expr = match s.ext_desc_idx {
                Some(idx) => format!("{idx}"),
                None => "NO_EXT_DESC".to_owned(),
            };
            let is_ptr_niche_mode = |m: FieldOptionalMode| {
                matches!(
                    m,
                    FieldOptionalMode::OptArenaRef
                        | FieldOptionalMode::OptNicheSlice
                        | FieldOptionalMode::OptNicheBitSlice
                        | FieldOptionalMode::ExtGroupArenaRef
                        | FieldOptionalMode::ExtGroupNicheSlice
                        | FieldOptionalMode::ExtGroupNicheBitSlice
                )
            };
            let (all_ext_byte_tag, contiguous_ext_fields) = match s.ext_desc_idx {
                Some(idx) => {
                    let ed = &img.struct_exts[idx as usize];
                    let istart = ed.items_start as usize;
                    let iend = istart + ed.item_count as usize;
                    let ext_slice = &img.ext_items[istart..iend];
                    let all_byte = ext_slice.iter().all(|it| {
                        let fs = it.fields_start as usize;
                        let fe = fs + it.field_count as usize;
                        img.fields[fs..fe]
                            .iter()
                            .all(|f| !is_ptr_niche_mode(f.optional_mode))
                    });
                    let contig = !ext_slice.is_empty()
                        && ext_slice.windows(2).all(|w| {
                            w[0].fields_start + u32::from(w[0].field_count) == w[1].fields_start
                        });
                    (all_byte, contig)
                }
                None => (true, false),
            };
            let mut sflag_parts: Vec<&'static str> = Vec::new();
            if s.extensible {
                sflag_parts.push("StructLayoutFlags::EXTENSIBLE");
            }
            if all_ext_byte_tag {
                sflag_parts.push("StructLayoutFlags::ALL_EXT_BYTE_TAG");
            }
            if contiguous_ext_fields {
                sflag_parts.push("StructLayoutFlags::CONTIGUOUS_EXT_FIELDS");
            }
            let sflags = if sflag_parts.is_empty() {
                "StructLayoutFlags::NONE".to_owned()
            } else {
                sflag_parts.join(" | ")
            };
            let _ = writeln!(
                out,
                "    StructLayout {{ type_id: TypeId::INVALID, fields_start: {}, root_field_count: {}, preamble_bits: {}, struct_size: core::mem::size_of::<{sname_static}>() as u16, struct_align: core::mem::align_of::<{sname_static}>() as u8, flags: {sflags}, ext_desc_idx: {ext_desc_expr}, _pad: 0 }},",
                s.fields_start, s.field_count, s.preamble_bits,
            );
        }
        let _ = writeln!(out, "];\n");
        "&UPER_STRUCT_LAYOUTS"
    } else {
        "&[]"
    };

    // 5. Compile-time layout assertions proving `decode_{struct,choice}_trusted` / `encode_*_trusted`
    //    size, alignment, and key offset preconditions without any runtime checks.
    let _ = writeln!(out, "const _: () = {{");
    for s in &img.structs {
        let sname = rust_type_expr(ctx.ir, ctx.model, ctx.names, s.tid, false, "'static");
        let _ = writeln!(
            out,
            "    assert!(core::mem::size_of::<{sname}>() <= u16::MAX as usize && core::mem::align_of::<{sname}>().is_power_of_two() && core::mem::align_of::<{sname}>() <= u8::MAX as usize);"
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

    // 6. Top-level `UPER_TABLE_SCHEMA`.
    let _ = writeln!(
        out,
        "pub static UPER_TABLE_SCHEMA: UperTableSchema<'static> = UperTableSchema {{"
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
    let _ = writeln!(out, "    batch_ints: {batch_ints_ref},");
    let _ = writeln!(out, "    struct_exts: {struct_exts_ref},");
    let _ = writeln!(out, "    ext_items: {ext_items_ref},");
    let _ = writeln!(out, "    choices: {choices_ref},");
    let _ = writeln!(out, "    ioc_tables: {ioc_tables_ref},");
    let _ = writeln!(out, "    ioc_keys_u16: {ioc_keys_u16_ref},");
    let _ = writeln!(out, "    ioc_keys_i64: {ioc_keys_i64_ref},");
    let _ = writeln!(out, "}};\n");
}

fn uper_op_tuple(op: FieldStorageOp) -> (&'static str, u16, String) {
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
            (sk, (lb as i16) as u16, format!("TypeId::new({range})"))
        }
        FieldStorageOp::FastRootEnum {
            repr_bits,
            root_count,
        } => match repr_bits {
            8 => (
                "FieldStorageKind::FastRootEnumU8",
                root_count as u16,
                "TypeId::INVALID".to_owned(),
            ),
            16 => (
                "FieldStorageKind::FastRootEnumU16",
                if root_count <= u16::MAX as u32 {
                    root_count as u16
                } else {
                    0
                },
                format!("TypeId::new({root_count})"),
            ),
            _ => (
                "FieldStorageKind::FastRootEnumU32",
                if root_count > 0 && root_count <= u16::MAX as u32 {
                    root_count as u16
                } else {
                    0
                },
                format!("TypeId::new({root_count})"),
            ),
        },
        FieldStorageOp::FastExtEnum { root_count } => (
            "FieldStorageKind::FastExtEnum",
            root_count,
            "TypeId::INVALID".to_owned(),
        ),
        FieldStorageOp::FastFixedBits { width_bucket, bits } => {
            let sk = match width_bucket {
                8 => "FieldStorageKind::FastFixedBitsU8",
                16 => "FieldStorageKind::FastFixedBitsU16",
                32 => "FieldStorageKind::FastFixedBitsU32",
                _ => "FieldStorageKind::FastFixedBitsU64",
            };
            (sk, u16::from(bits), "TypeId::INVALID".to_owned())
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
            let aux = (u16::from(lb) << 8) | u16::from(ub);
            (sk, aux, "TypeId::INVALID".to_owned())
        }
        FieldStorageOp::InlineBytes { len } => (
            "FieldStorageKind::InlineBytes",
            u16::from(len),
            "TypeId::INVALID".to_owned(),
        ),
        FieldStorageOp::DirectIrInt { scalar, rt_tid } => {
            let sk = match scalar {
                IntScalar::U8 => "FieldStorageKind::U8",
                IntScalar::U16 => "FieldStorageKind::U16",
                IntScalar::U32 => "FieldStorageKind::U32",
                IntScalar::U64 => "FieldStorageKind::U64",
                IntScalar::I8 => "FieldStorageKind::I8",
                IntScalar::I16 => "FieldStorageKind::I16",
                IntScalar::I32 => "FieldStorageKind::I32",
                IntScalar::I64 => "FieldStorageKind::I64",
                IntScalar::I128 => "FieldStorageKind::I128",
            };
            (sk, 0, format!("TypeId::new({})", rt_tid.as_u32()))
        }
        FieldStorageOp::DirectIrFixedBitsU128 { rt_tid, .. } => (
            "FieldStorageKind::U128",
            0,
            format!("TypeId::new({})", rt_tid.as_u32()),
        ),
        FieldStorageOp::DirectIrBitSlice { rt_tid } => (
            "FieldStorageKind::BitSlice",
            0,
            format!("TypeId::new({})", rt_tid.as_u32()),
        ),
        FieldStorageOp::DirectIrOctetSlice { rt_tid } => (
            "FieldStorageKind::ByteSlice",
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
            "FieldStorageKind::NestedStruct",
            struct_idx as u16,
            "TypeId::INVALID".to_owned(),
        ),
        FieldStorageOp::Choice { choice_idx } => (
            "FieldStorageKind::Choice",
            choice_idx as u16,
            "TypeId::INVALID".to_owned(),
        ),
        FieldStorageOp::SeqOfTableStruct { desc_idx } => (
            "FieldStorageKind::SeqOfTableStruct",
            desc_idx,
            "TypeId::INVALID".to_owned(),
        ),
        FieldStorageOp::BatchConstrainedInt { desc_idx } => (
            "FieldStorageKind::BatchConstrainedInt",
            desc_idx,
            "TypeId::INVALID".to_owned(),
        ),
        FieldStorageOp::BitWindowRun { run_idx } => (
            "FieldStorageKind::BitWindowRun",
            run_idx as u16,
            "TypeId::INVALID".to_owned(),
        ),
        FieldStorageOp::KeyedOpenType { ioc_idx } => (
            "FieldStorageKind::KeyedOpenType",
            ioc_idx,
            "TypeId::INVALID".to_owned(),
        ),
        FieldStorageOp::Custom { cb_idx } => (
            "FieldStorageKind::Custom",
            cb_idx,
            "TypeId::INVALID".to_owned(),
        ),
        FieldStorageOp::FlatIeContainer { .. }
        | FieldStorageOp::OptRawExtContainer
        | FieldStorageOp::FlatChoiceWithExt { .. }
        | FieldStorageOp::FlatPduEnvelope { .. } => {
            unreachable!("Flat-IE storage ops are APER-only")
        }
    }
}

fn render_uper_field_entry(out: &mut String, ctx: &UperEmitter<'_>, f: &LoweredFieldEntry) {
    let (sk_str, aux, type_id_expr) = uper_op_tuple(f.op);
    match f.target {
        FieldTarget::BitWindowRunSentinel => {
            let _ = writeln!(
                out,
                "    FieldLayoutEntry::mandatory(0, TypeId::INVALID, FieldStorageKind::BitWindowRun, 1, {aux}),"
            );
        }
        FieldTarget::NullVariant => {
            let _ = writeln!(
                out,
                "    FieldLayoutEntry::mandatory(0, TypeId::INVALID, FieldStorageKind::Null, 1, 0),"
            );
        }
        FieldTarget::StructMember {
            struct_tid,
            member_offset,
            field_tid,
            boxed,
        } => {
            let sname_static =
                rust_type_expr(ctx.ir, ctx.model, ctx.names, struct_tid, false, "'static");
            let fname = &ctx.names.field_names[&struct_tid][member_offset];
            let field_ty_static =
                rust_type_expr(ctx.ir, ctx.model, ctx.names, field_tid, boxed, "'static");
            match f.optional_mode {
                FieldOptionalMode::Mandatory => {
                    let _ = writeln!(
                        out,
                        "    FieldLayoutEntry::mandatory(core::mem::offset_of!({sname_static}, {fname}), {type_id_expr}, {sk_str}, core::mem::align_of::<{field_ty_static}>(), {aux}),"
                    );
                }
                FieldOptionalMode::MandatoryArenaRef => {
                    let _ = writeln!(
                        out,
                        "    FieldLayoutEntry::mandatory_arena_ref(core::mem::offset_of!({sname_static}, {fname}), {type_id_expr}, {sk_str}, core::mem::align_of::<{field_ty_static}>(), {aux}),"
                    );
                }
                FieldOptionalMode::Optional => {
                    let _ = writeln!(
                        out,
                        "    FieldLayoutEntry::optional(core::mem::offset_of!({sname_static}, {fname}), AsnOpt::<{field_ty_static}>::VALUE_OFFSET, {type_id_expr}, {sk_str}, core::mem::align_of::<{field_ty_static}>(), {aux}),"
                    );
                }
                FieldOptionalMode::OptArenaRef => {
                    let _ = writeln!(
                        out,
                        "    FieldLayoutEntry::optional_compact(core::mem::offset_of!({sname_static}, {fname}), {type_id_expr}, {sk_str}, core::mem::align_of::<{field_ty_static}>(), {aux}, FieldLayoutFlags::OPT_REPR_ARENA_REF),"
                    );
                }
                FieldOptionalMode::OptNicheSlice => {
                    let _ = writeln!(
                        out,
                        "    FieldLayoutEntry::optional_compact(core::mem::offset_of!({sname_static}, {fname}), {type_id_expr}, {sk_str}, core::mem::align_of::<{field_ty_static}>(), {aux}, FieldLayoutFlags::OPT_REPR_NICHE_SLICE),"
                    );
                }
                FieldOptionalMode::OptNicheBitSlice => {
                    let _ = writeln!(
                        out,
                        "    FieldLayoutEntry::optional_compact(core::mem::offset_of!({sname_static}, {fname}), {type_id_expr}, {sk_str}, core::mem::align_of::<{field_ty_static}>(), {aux}, FieldLayoutFlags::OPT_REPR_NICHE_BIT_SLICE),"
                    );
                }
                FieldOptionalMode::OptSmallBits => {
                    let _ = writeln!(
                        out,
                        "    FieldLayoutEntry::optional_compact(core::mem::offset_of!({sname_static}, {fname}), {type_id_expr}, {sk_str}, core::mem::align_of::<{field_ty_static}>(), {aux}, FieldLayoutFlags::OPT_REPR_SMALL_BITS),"
                    );
                }
                FieldOptionalMode::OptUnitFlag => {
                    let _ = writeln!(
                        out,
                        "    FieldLayoutEntry::optional_compact(core::mem::offset_of!({sname_static}, {fname}), {type_id_expr}, {sk_str}, 1, {aux}, FieldLayoutFlags::OPT_REPR_UNIT_FLAG),"
                    );
                }
                FieldOptionalMode::ExtGroupMandatory => {
                    let _ = writeln!(
                        out,
                        "    FieldLayoutEntry::ext_group_mandatory(core::mem::offset_of!({sname_static}, {fname}), AsnOpt::<{field_ty_static}>::VALUE_OFFSET, {type_id_expr}, {sk_str}, core::mem::align_of::<{field_ty_static}>(), {aux}),"
                    );
                }
                FieldOptionalMode::ExtGroupArenaRef => {
                    let _ = writeln!(
                        out,
                        "    FieldLayoutEntry::ext_group_mandatory_compact(core::mem::offset_of!({sname_static}, {fname}), {type_id_expr}, {sk_str}, core::mem::align_of::<{field_ty_static}>(), {aux}, FieldLayoutFlags::OPT_REPR_ARENA_REF),"
                    );
                }
                FieldOptionalMode::ExtGroupNicheSlice => {
                    let _ = writeln!(
                        out,
                        "    FieldLayoutEntry::ext_group_mandatory_compact(core::mem::offset_of!({sname_static}, {fname}), {type_id_expr}, {sk_str}, core::mem::align_of::<{field_ty_static}>(), {aux}, FieldLayoutFlags::OPT_REPR_NICHE_SLICE),"
                    );
                }
                FieldOptionalMode::ExtGroupNicheBitSlice => {
                    let _ = writeln!(
                        out,
                        "    FieldLayoutEntry::ext_group_mandatory_compact(core::mem::offset_of!({sname_static}, {fname}), {type_id_expr}, {sk_str}, core::mem::align_of::<{field_ty_static}>(), {aux}, FieldLayoutFlags::OPT_REPR_NICHE_BIT_SLICE),"
                    );
                }
                FieldOptionalMode::ExtGroupSmallBits => {
                    let _ = writeln!(
                        out,
                        "    FieldLayoutEntry::ext_group_mandatory_compact(core::mem::offset_of!({sname_static}, {fname}), {type_id_expr}, {sk_str}, core::mem::align_of::<{field_ty_static}>(), {aux}, FieldLayoutFlags::OPT_REPR_SMALL_BITS),"
                    );
                }
                FieldOptionalMode::ExtGroupUnitFlag => {
                    let _ = writeln!(
                        out,
                        "    FieldLayoutEntry::ext_group_mandatory_compact(core::mem::offset_of!({sname_static}, {fname}), {type_id_expr}, {sk_str}, 1, {aux}, FieldLayoutFlags::OPT_REPR_UNIT_FLAG),"
                    );
                }
            }
        }
        FieldTarget::ChoiceVariant {
            choice_tid,
            payload_tid,
            boxed,
        } => {
            let cname_static =
                rust_type_expr(ctx.ir, ctx.model, ctx.names, choice_tid, false, "'static");
            let payload_ty =
                rust_type_expr(ctx.ir, ctx.model, ctx.names, payload_tid, boxed, "'static");
            let _ = writeln!(
                out,
                "    FieldLayoutEntry::mandatory(core::mem::align_of::<{cname_static}>(), {type_id_expr}, {sk_str}, core::mem::align_of::<{payload_ty}>(), {aux}),"
            );
        }
        FieldTarget::IocVariant {
            ot_tid,
            target_tid,
            boxed,
        } => {
            let ot_static = rust_type_expr(ctx.ir, ctx.model, ctx.names, ot_tid, false, "'static");
            let payload_ty =
                rust_type_expr(ctx.ir, ctx.model, ctx.names, target_tid, boxed, "'static");
            let _ = writeln!(
                out,
                "    FieldLayoutEntry::mandatory(core::mem::align_of::<{ot_static}>(), {type_id_expr}, {sk_str}, core::mem::align_of::<{payload_ty}>(), {aux}),"
            );
        }
        FieldTarget::FlatSingleIeElem { .. }
        | FieldTarget::FlatContainerField { .. }
        | FieldTarget::FlatChoiceVariant { .. }
        | FieldTarget::FlatPduVariant { .. } => {
            unreachable!("Flat-IE field targets are APER-only")
        }
    }
}

fn render_uper_custom_decode_arm(ctx: &UperEmitter<'_>, entry: &CustomOpEntry) -> String {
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
                "// SAFETY: `{inner_ty_a}` matches `UPER_TABLE_SCHEMA.structs[{struct_idx}]`.\n            let __ptr = unsafe {{ __uper_tbl_decode_boxed_table_raw(reader, arena, {struct_idx}, {recursive})? }};\n            // SAFETY: Helper initialized `{inner_ty_a}` in `arena` for `'a`; `dst` is validated for `{field_ty_a}`.\n            unsafe {{ dst.cast::<{field_ty_a}>().write(&*__ptr.cast::<{inner_ty_a}>()); }}\n            Ok(())"
            )
        }
        CustomDecodeOp::BoxedTableChoice {
            choice_idx,
            inner_tid,
        } => {
            let inner_ty_a =
                rust_type_expr(ctx.ir, ctx.model, ctx.names, *inner_tid, false, "'a");
            format!(
                "// SAFETY: `{inner_ty_a}` matches `UPER_TABLE_SCHEMA.choices[{choice_idx}]`.\n            let __ptr = unsafe {{ __uper_tbl_decode_boxed_choice_raw(reader, arena, {choice_idx})? }};\n            // SAFETY: Helper initialized `{inner_ty_a}` in `arena` for `'a`; `dst` is validated for `{field_ty_a}`.\n            unsafe {{ dst.cast::<{field_ty_a}>().write(&*__ptr.cast::<{inner_ty_a}>()); }}\n            Ok(())"
            )
        }
        CustomDecodeOp::BoxedCustom {
            inner_cb_idx,
            inner_tid,
        } => {
            let inner_ty_a =
                rust_type_expr(ctx.ir, ctx.model, ctx.names, *inner_tid, false, "'a");
            format!(
                "// SAFETY: `{inner_ty_a}` matches `UPER_CUSTOM_META[{inner_cb_idx}]`.\n            let __ptr = unsafe {{ __uper_tbl_decode_boxed_custom_raw(reader, arena, {inner_cb_idx})? }};\n            // SAFETY: Helper initialized `{inner_ty_a}` in `arena` for `'a`; `dst` is validated for `{field_ty_a}`.\n            unsafe {{ dst.cast::<{field_ty_a}>().write(&*__ptr.cast::<{inner_ty_a}>()); }}\n            Ok(())"
            )
        }
        CustomDecodeOp::TableStruct {
            struct_idx,
            recursive,
            ..
        } => {
            if *recursive {
                format!(
                    "reader.enter_depth()?;\n            // SAFETY: Table-engine `UperTableSchema` was verified by compile-time layout assertions for `{field_ty_a}` at `dst`.\n            let __res = unsafe {{ decode_struct_into_trusted(reader, arena, &UPER_TABLE_SCHEMA, {struct_idx}, dst, 0) }};\n            reader.exit_depth();\n            __res"
                )
            } else {
                format!(
                    "// SAFETY: Table-engine `UperTableSchema` was verified by compile-time layout assertions for `{field_ty_a}` at `dst`.\n            unsafe {{ decode_struct_into_trusted(reader, arena, &UPER_TABLE_SCHEMA, {struct_idx}, dst, 0) }}"
                )
            }
        }
        CustomDecodeOp::TableChoice { choice_idx, .. } => {
            format!(
                "// SAFETY: Table-engine `UperTableSchema` was verified by compile-time layout assertions for `{field_ty_a}` at `dst`.\n            unsafe {{ decode_choice_into_trusted(reader, arena, &UPER_TABLE_SCHEMA, {choice_idx}, dst, 0) }}"
            )
        }
        CustomDecodeOp::UnrolledNominal { tid } => {
            let tname = ctx.names.type_name(*tid);
            format!(
                "// SAFETY: Table-engine `UperTableSchema` validated alignment and bounds for `{field_ty_a}` at `dst`.\n            unsafe {{ {tname}::__decode_into(reader, arena, dst.cast::<{field_ty_a}>()) }}"
            )
        }
        CustomDecodeOp::SeqOfBatchBool {
            seq_of_tid,
            elem_tid,
            plan,
        } => {
            let len_decode = uper_seq_of_len_decode_expr(ctx, *seq_of_tid, "reader");
            let elem_ty_a = rust_type_expr(ctx.ir, ctx.model, ctx.names, *elem_tid, false, "'a");
            let batch_call = if plan.direct_bool {
                "decode_batch_bool(reader, arena, __cnt)?".to_owned()
            } else {
                format!(
                    "unsafe {{ decode_batch_bool_transparent::<{elem_ty_a}>(reader, arena, __cnt)? }}"
                )
            };
            format!(
                "let __cnt = {len_decode};\n            let val: {field_ty_a} = {batch_call};\n            // SAFETY: Table-engine `UperTableSchema` validated alignment and bounds for `{field_ty_a}` at `dst`.\n            unsafe {{ dst.cast::<{field_ty_a}>().write(val); }}\n            Ok(())"
            )
        }
        CustomDecodeOp::SeqOfBatchInt { seq_of_tid, plan } => {
            let len_decode = uper_seq_of_len_decode_expr(ctx, *seq_of_tid, "reader");
            let range = plan.range_u32();
            let batch_call = match plan.scalar {
                IntScalar::U8 => format!(
                    "decode_batch_constrained_u8(reader, arena, __cnt, {}u8, {}u16)?",
                    plan.lb as u8, range as u16
                ),
                IntScalar::U16 => format!(
                    "decode_batch_constrained_u16(reader, arena, __cnt, {}u16, {range}u32)?",
                    plan.lb as u16
                ),
                IntScalar::I8 => format!(
                    "decode_batch_constrained_i8(reader, arena, __cnt, {}i8, {}u16)?",
                    plan.lb as i8, range as u16
                ),
                IntScalar::I16 => format!(
                    "decode_batch_constrained_i16(reader, arena, __cnt, {}i16, {range}u32)?",
                    plan.lb as i16
                ),
                _ => unreachable!(),
            };
            format!(
                "let __cnt = {len_decode};\n            let val: {field_ty_a} = {batch_call};\n            // SAFETY: Table-engine `UperTableSchema` validated alignment and bounds for `{field_ty_a}` at `dst`.\n            unsafe {{ dst.cast::<{field_ty_a}>().write(val); }}\n            Ok(())"
            )
        }
        CustomDecodeOp::OutlinedHelper { helper_id, .. } => {
            format!(
                "// SAFETY: Table-engine `UperTableSchema` validated alignment and bounds for `{field_ty_a}` at `dst`.\n            unsafe {{ __uper_tbl_dec_out_{helper_id}(reader, arena, dst) }}"
            )
        }
        CustomDecodeOp::SeqOfTableStructSlice {
            seq_of_tid,
            elem_tid,
            struct_idx,
            recursive,
        } => {
            let len_decode = uper_seq_of_len_decode_expr(ctx, *seq_of_tid, "reader");
            let elem_ty_a = rust_type_expr(ctx.ir, ctx.model, ctx.names, *elem_tid, false, "'a");
            format!(
                "let __cnt = {len_decode};\n            let val: {field_ty_a} = if __cnt == 0 {{ &[] }} else {{\n                // SAFETY: `{elem_ty_a}` matches `UPER_TABLE_SCHEMA.structs[{struct_idx}]`.\n                let __ptr = unsafe {{ __uper_tbl_decode_table_slice_raw(reader, arena, __cnt, {struct_idx}, {recursive})? }};\n                // SAFETY: Helper initialized `__cnt` aligned `{elem_ty_a}` elements in `arena` for `'a`.\n                unsafe {{ core::slice::from_raw_parts(__ptr.cast::<{elem_ty_a}>(), __cnt) }}\n            }};\n            // SAFETY: Table-engine `UperTableSchema` validated alignment and bounds for `{field_ty_a}` at `dst`.\n            unsafe {{ dst.cast::<{field_ty_a}>().write(val); }}\n            Ok(())"
            )
        }
        CustomDecodeOp::SeqOfTableChoiceSlice {
            seq_of_tid,
            elem_tid,
            choice_idx,
        } => {
            let len_decode = uper_seq_of_len_decode_expr(ctx, *seq_of_tid, "reader");
            let elem_ty_a = rust_type_expr(ctx.ir, ctx.model, ctx.names, *elem_tid, false, "'a");
            format!(
                "let __cnt = {len_decode};\n            let val: {field_ty_a} = if __cnt == 0 {{ &[] }} else {{\n                // SAFETY: `{elem_ty_a}` matches `UPER_TABLE_SCHEMA.choices[{choice_idx}]`.\n                let __ptr = unsafe {{ __uper_tbl_decode_choice_slice_raw(reader, arena, __cnt, {choice_idx})? }};\n                // SAFETY: Helper initialized `__cnt` aligned `{elem_ty_a}` elements in `arena` for `'a`.\n                unsafe {{ core::slice::from_raw_parts(__ptr.cast::<{elem_ty_a}>(), __cnt) }}\n            }};\n            // SAFETY: Table-engine `UperTableSchema` validated alignment and bounds for `{field_ty_a}` at `dst`.\n            unsafe {{ dst.cast::<{field_ty_a}>().write(val); }}\n            Ok(())"
            )
        }
        CustomDecodeOp::SeqOfUnrolledNominalSlice {
            seq_of_tid,
            elem_tid,
            elem_concrete,
        } => {
            let len_decode = uper_seq_of_len_decode_expr(ctx, *seq_of_tid, "reader");
            let elem_ty_a = rust_type_expr(ctx.ir, ctx.model, ctx.names, *elem_tid, false, "'a");
            let elem_name = ctx.names.type_name(*elem_concrete);
            let eligible_pool_inline = !ctx.model.is_recursive(*elem_concrete)
                && matches!(
                    ctx.decisions.seq_of_decision(ctx.ir, *seq_of_tid),
                    SeqOfDecision::Standard
                )
                && matches!(
                    ctx.model.logical_type(*seq_of_tid),
                    Some(LogicalType::SeqOf(so))
                        if so.static_cap == 0 && so.elem_storage == EdgeStorage::Inline
                );
            if eligible_pool_inline
                && let Some(sp) = ctx
                    .decisions
                    .decision(*elem_concrete)
                    .and_then(|d| d.struct_plan())
            {
                if let Some(info) = sp.emit_reg_window_methods {
                    let max_b = info.max_bits;
                    let min_b = info.min_bits;
                    return format!(
                        "let __cnt = {len_decode};\n            let val: {field_ty_a} = /* SAFETY: `{elem_name}::__decode_reg_window` initializes every slot on `Ok(())`. */ unsafe {{ decode_reg_window_struct_slice::<{elem_ty_a}, {max_b}, {min_b}, _>(reader, arena, __cnt, |r, a, s, b, l| {elem_name}::__decode_reg_window(r, a, s, b, l))? }};\n            // SAFETY: Table-engine `UperTableSchema` validated alignment and bounds for `{field_ty_a}` at `dst`.\n            unsafe {{ dst.cast::<{field_ty_a}>().write(val); }}\n            Ok(())"
                    );
                }
                if let Some(container) = sp.reg_window_container.as_deref() {
                    let min_b = container.min_bits;
                    return format!(
                        "let __cnt = {len_decode};\n            let val: {field_ty_a} = /* SAFETY: `{elem_name}::__decode_in_window` initializes every slot on `Ok(())`. */ unsafe {{ decode_reg_window_container_slice::<{elem_ty_a}, {min_b}, _>(reader, arena, __cnt, {elem_name}::__decode_in_window)? }};\n            // SAFETY: Table-engine `UperTableSchema` validated alignment and bounds for `{field_ty_a}` at `dst`.\n            unsafe {{ dst.cast::<{field_ty_a}>().write(val); }}\n            Ok(())"
                    );
                }
            }
            format!(
                "let __cnt = {len_decode};\n            let val: {field_ty_a} = __vasn_decode_slice_into(arena, __cnt, |__arena, __slot: *mut {elem_ty_a}| {{\n                // SAFETY: `__slot` is aligned and writable for `{elem_ty_a}` in `arena` for `'a`.\n                unsafe {{ {elem_name}::__decode_into(reader, __arena, __slot)?; }}\n                Ok(())\n            }})?;\n            // SAFETY: Table-engine `UperTableSchema` validated alignment and bounds for `{field_ty_a}` at `dst`.\n            unsafe {{ dst.cast::<{field_ty_a}>().write(val); }}\n            Ok(())"
            )
        }
        CustomDecodeOp::SeqOfCustomSlice {
            seq_of_tid,
            elem_tid,
            elem_boxed,
            elem_cb_idx,
        } => {
            let len_decode = uper_seq_of_len_decode_expr(ctx, *seq_of_tid, "reader");
            let elem_ty_a =
                rust_type_expr(ctx.ir, ctx.model, ctx.names, *elem_tid, *elem_boxed, "'a");
            format!(
                "let __cnt = {len_decode};\n            let val: {field_ty_a} = if __cnt == 0 {{ &[] }} else {{\n                // SAFETY: `{elem_ty_a}` matches `UPER_CUSTOM_META[{elem_cb_idx}]`.\n                let __ptr = unsafe {{ __uper_tbl_decode_custom_slice_raw(reader, arena, __cnt, {elem_cb_idx})? }};\n                // SAFETY: Helper initialized `__cnt` aligned `{elem_ty_a}` elements in `arena` for `'a`.\n                unsafe {{ core::slice::from_raw_parts(__ptr.cast::<{elem_ty_a}>(), __cnt) }}\n            }};\n            // SAFETY: Table-engine `UperTableSchema` validated alignment and bounds for `{field_ty_a}` at `dst`.\n            unsafe {{ dst.cast::<{field_ty_a}>().write(val); }}\n            Ok(())"
            )
        }
        CustomDecodeOp::LeafValue { tid } => {
            let dec_expr = emit_decode_value_expr(ctx, *tid, false, "reader", "arena");
            format!(
                "let val: {field_ty_a} = {dec_expr};\n            // SAFETY: Table-engine `UperTableSchema` validated alignment and bounds for `{field_ty_a}` at `dst`.\n            unsafe {{ dst.cast::<{field_ty_a}>().write(val); }}\n            Ok(())"
            )
        }
        CustomDecodeOp::FlatIeContainer { .. }
        | CustomDecodeOp::FlatChoiceExt { .. }
        | CustomDecodeOp::FlatPduEnvelope { .. } => {
            unreachable!("Flat-IE custom decode ops are APER-only")
        }
    }
}
