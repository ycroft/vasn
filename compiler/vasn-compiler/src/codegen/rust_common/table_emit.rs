//! Shared Phase 4 `.rodata` Table VM schema emission templates (`rust_common/table_emit.rs`).
//!
//! Strictly compile-time formatting deduplication reused by both `rust_aper/table_emit.rs` and
//! `rust_uper/table_emit.rs`: generated APER and UPER `.rs` artifacts remain 100% isolated and
//! byte-for-byte identical to rule-specific rendering.

use std::fmt::Write as _;

use vasn_ir::TypeId;

use crate::codegen::lower::{CustomDecodeOp, CustomOpEntry, CustomOpTable, TableImage};
use crate::codegen::rust_common::{SharedEmitHooks, fmt_seq_of_table_flags, rust_type_expr};

/// Rule-specific identifier tokens parameterizing shared Table VM templates.
#[derive(Copy, Clone, Debug)]
pub struct TableRuleTokens {
    /// Lowercase rule stem (`"aper"` or `"uper"`).
    pub lower: &'static str,
    /// Uppercase rule stem (`"APER"` or `"UPER"`).
    pub upper: &'static str,
    /// Runtime schema struct type name (`"AperTableSchema"` or `"UperTableSchema"`).
    pub schema_ty: &'static str,
    /// Index parameter type for struct/choice table lookups (`"u32"` or `"usize"`).
    pub table_idx_ty: &'static str,
    /// Cast suffix inside `.get(idx<cast>)` (`" as usize"` for APER, `""` for UPER).
    pub table_idx_cast: &'static str,
    /// Outlined helper function prefix (`"__aper_tbl_dec_fv_"` or `"__uper_tbl_dec_out_"`).
    pub outlined_prefix: &'static str,
}

/// Canonical Table VM tokens for APER.
pub const APER_TABLE_TOKENS: TableRuleTokens = TableRuleTokens {
    lower: "aper",
    upper: "APER",
    schema_ty: "AperTableSchema",
    table_idx_ty: "u32",
    table_idx_cast: " as usize",
    outlined_prefix: "__aper_tbl_dec_fv_",
};

/// Canonical Table VM tokens for UPER.
pub const UPER_TABLE_TOKENS: TableRuleTokens = TableRuleTokens {
    lower: "uper",
    upper: "UPER",
    schema_ty: "UperTableSchema",
    table_idx_ty: "usize",
    table_idx_cast: "",
    outlined_prefix: "__uper_tbl_dec_out_",
};

/// Emits the section banner comment preceding the Table Engine section.
pub fn emit_table_section_banner(out: &mut String, tokens: TableRuleTokens) {
    let upper = tokens.upper;
    let _ = writeln!(
        out,
        "// ==========================================================================="
    );
    let _ = writeln!(
        out,
        "// {upper} Table Engine Layouts & Index-Dispatched Custom Codecs"
    );
    let _ = writeln!(
        out,
        "// ===========================================================================\n"
    );
}

/// Emits the 6 shared raw slice / boxed decode helpers (`__<rule>_tbl_decode_*_raw`) gated by
/// `CustomOpTable` usage flags.
pub fn emit_table_raw_helpers(out: &mut String, custom: &CustomOpTable, tokens: TableRuleTokens) {
    let lower = tokens.lower;
    let upper = tokens.upper;
    let idx_ty = tokens.table_idx_ty;
    let idx_cast = tokens.table_idx_cast;

    if custom.uses_table_slice_helper {
        let _ = writeln!(out, "#[inline(never)]");
        let _ = writeln!(
            out,
            "unsafe fn __{lower}_tbl_decode_table_slice_raw<'a>(reader: &mut BitReader<'a>, arena: &mut BumpArena<'a>, len: usize, struct_idx: {idx_ty}, recursive: bool) -> Result<*const u8, CodecError> {{"
        );
        let _ = writeln!(
            out,
            "    let layout = {upper}_TABLE_SCHEMA.structs.get(struct_idx{idx_cast}).ok_or(CodecError::InvalidLayout)?;"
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
            "        // SAFETY: `alloc_raw` reserved `len * elem_size` aligned bytes matching compile-time verified `{upper}_TABLE_SCHEMA.structs[struct_idx]`."
        );
        let _ = writeln!(
            out,
            "        let res = unsafe {{ decode_struct_into_trusted(reader, arena, &{upper}_TABLE_SCHEMA, struct_idx, raw.add(i * elem_size), 0) }};"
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
            "unsafe fn __{lower}_tbl_decode_choice_slice_raw<'a>(reader: &mut BitReader<'a>, arena: &mut BumpArena<'a>, len: usize, choice_idx: {idx_ty}) -> Result<*const u8, CodecError> {{"
        );
        let _ = writeln!(
            out,
            "    let layout = {upper}_TABLE_SCHEMA.choices.get(choice_idx{idx_cast}).ok_or(CodecError::InvalidLayout)?;"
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
            "        // SAFETY: `alloc_raw` reserved `len * elem_size` aligned bytes matching compile-time verified `{upper}_TABLE_SCHEMA.choices[choice_idx]`."
        );
        let _ = writeln!(
            out,
            "        unsafe {{ decode_choice_into_trusted(reader, arena, &{upper}_TABLE_SCHEMA, choice_idx, raw.add(i * elem_size), 0)?; }}"
        );
        let _ = writeln!(out, "    }}");
        let _ = writeln!(out, "    Ok(raw as *const u8)");
        let _ = writeln!(out, "}}\n");
    }

    if custom.uses_custom_slice_helper {
        let _ = writeln!(out, "#[inline(never)]");
        let _ = writeln!(
            out,
            "unsafe fn __{lower}_tbl_decode_custom_slice_raw<'a>(reader: &mut BitReader<'a>, arena: &mut BumpArena<'a>, len: usize, elem_idx: u16) -> Result<*const u8, CodecError> {{"
        );
        let _ = writeln!(
            out,
            "    let meta = {upper}_CUSTOM_META.get(elem_idx as usize).ok_or(CodecError::InvalidLayout)?;"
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
            "        // SAFETY: `alloc_raw` reserved `len * elem_size` aligned bytes matching `{upper}_CUSTOM_META[elem_idx]`."
        );
        let _ = writeln!(
            out,
            "        unsafe {{ __{lower}_tbl_custom_decode(elem_idx, reader, arena, raw.add(i * elem_size))?; }}"
        );
        let _ = writeln!(out, "    }}");
        let _ = writeln!(out, "    Ok(raw as *const u8)");
        let _ = writeln!(out, "}}\n");
    }

    if custom.uses_boxed_table_helper {
        let _ = writeln!(out, "#[inline(never)]");
        let _ = writeln!(
            out,
            "unsafe fn __{lower}_tbl_decode_boxed_table_raw<'a>(reader: &mut BitReader<'a>, arena: &mut BumpArena<'a>, struct_idx: {idx_ty}, recursive: bool) -> Result<*const u8, CodecError> {{"
        );
        let _ = writeln!(
            out,
            "    let layout = {upper}_TABLE_SCHEMA.structs.get(struct_idx{idx_cast}).ok_or(CodecError::InvalidLayout)?;"
        );
        let _ = writeln!(
            out,
            "    let raw = arena.alloc_raw(layout.struct_size as usize, layout.struct_align as usize)?;"
        );
        let _ = writeln!(out, "    if recursive {{ reader.enter_depth()?; }}");
        let _ = writeln!(
            out,
            "    // SAFETY: `alloc_raw` reserved aligned storage matching compile-time verified `{upper}_TABLE_SCHEMA.structs[struct_idx]`."
        );
        let _ = writeln!(
            out,
            "    let res = unsafe {{ decode_struct_into_trusted(reader, arena, &{upper}_TABLE_SCHEMA, struct_idx, raw, 0) }};"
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
            "unsafe fn __{lower}_tbl_decode_boxed_choice_raw<'a>(reader: &mut BitReader<'a>, arena: &mut BumpArena<'a>, choice_idx: {idx_ty}) -> Result<*const u8, CodecError> {{"
        );
        let _ = writeln!(
            out,
            "    let layout = {upper}_TABLE_SCHEMA.choices.get(choice_idx{idx_cast}).ok_or(CodecError::InvalidLayout)?;"
        );
        let _ = writeln!(
            out,
            "    let raw = arena.alloc_raw(layout.choice_size as usize, layout.choice_align as usize)?;"
        );
        let _ = writeln!(
            out,
            "    // SAFETY: `alloc_raw` reserved aligned storage matching compile-time verified `{upper}_TABLE_SCHEMA.choices[choice_idx]`."
        );
        let _ = writeln!(
            out,
            "    unsafe {{ decode_choice_into_trusted(reader, arena, &{upper}_TABLE_SCHEMA, choice_idx, raw, 0)?; }}"
        );
        let _ = writeln!(out, "    Ok(raw as *const u8)");
        let _ = writeln!(out, "}}\n");
    }

    if custom.uses_boxed_custom_helper {
        let _ = writeln!(out, "#[inline(never)]");
        let _ = writeln!(
            out,
            "unsafe fn __{lower}_tbl_decode_boxed_custom_raw<'a>(reader: &mut BitReader<'a>, arena: &mut BumpArena<'a>, inner_idx: u16) -> Result<*const u8, CodecError> {{"
        );
        let _ = writeln!(
            out,
            "    let meta = {upper}_CUSTOM_META.get(inner_idx as usize).ok_or(CodecError::InvalidLayout)?;"
        );
        let _ = writeln!(
            out,
            "    let raw = arena.alloc_raw(meta.field_size as usize, meta.field_align as usize)?;"
        );
        let _ = writeln!(
            out,
            "    // SAFETY: `alloc_raw` reserved aligned storage matching `{upper}_CUSTOM_META[inner_idx]`."
        );
        let _ = writeln!(
            out,
            "    unsafe {{ __{lower}_tbl_custom_decode(inner_idx, reader, arena, raw)?; }}"
        );
        let _ = writeln!(out, "    Ok(raw as *const u8)");
        let _ = writeln!(out, "}}\n");
    }
}

/// Emits outlined `FixedVec` / `BatchStruct` decode helpers referenced by `CustomOpTable`.
pub fn emit_table_outlined_helpers(
    out: &mut String,
    ctx: &impl SharedEmitHooks,
    tokens: TableRuleTokens,
) {
    let prefix = tokens.outlined_prefix;
    for h in &ctx.lowered().custom_ops.outlined_helpers {
        let field_ty_a =
            rust_type_expr(ctx.ir(), ctx.model(), ctx.names(), h.seq_of_tid, false, "'a");
        let into_stmt = ctx.emit_decode_unboxed_into_stmt(
            h.seq_of_tid,
            &format!("dst.cast::<{field_ty_a}>()"),
            "reader",
            "arena",
        );
        let _ = writeln!(out, "#[inline(never)]");
        let _ = writeln!(
            out,
            "unsafe fn {prefix}{}<'a>(reader: &mut BitReader<'a>, arena: &mut BumpArena<'a>, dst: *mut u8) -> Result<(), CodecError> {{",
            h.helper_id
        );
        let _ = writeln!(out, "    {into_stmt}");
        let _ = writeln!(out, "    Ok(())");
        let _ = writeln!(out, "}}\n");
    }
}

/// Emits index-dispatched custom codec matchers (`__<rule>_tbl_custom_{decode,encode}`) and
/// `<RULE>_CUSTOM_META`, returning `(custom_meta_ref, custom_dec_opt, custom_enc_opt)`.
pub fn emit_table_custom_dispatchers<F>(
    out: &mut String,
    ctx: &impl SharedEmitHooks,
    tokens: TableRuleTokens,
    mut render_decode_arm: F,
) -> (String, String, String)
where
    F: FnMut(&CustomOpEntry) -> String,
{
    let custom = &ctx.lowered().custom_ops;
    if custom.entries.is_empty() {
        return ("&[]".to_owned(), "None".to_owned(), "None".to_owned());
    }

    let lower = tokens.lower;
    let upper = tokens.upper;
    let schema_ty = tokens.schema_ty;

    let _ = writeln!(out, "#[inline(never)]");
    let _ = writeln!(out, "#[allow(unused_variables)]");
    let _ = writeln!(
        out,
        "unsafe fn __{lower}_tbl_custom_decode<'a>(idx: u16, reader: &mut BitReader<'a>, arena: &mut BumpArena<'a>, dst: *mut u8) -> Result<(), CodecError> {{"
    );
    let _ = writeln!(out, "    match idx {{");
    for (i, entry) in custom.entries.iter().enumerate() {
        let dec_arm = render_decode_arm(entry);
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
        "unsafe fn __{lower}_tbl_custom_encode(idx: u16, writer: &mut BitWriter<'_>, predictor: &mut OpenTypeLenPredictor, src: *const u8) -> Result<(), CodecError> {{"
    );
    let _ = writeln!(out, "    match idx {{");
    for (i, entry) in custom.entries.iter().enumerate() {
        let Some((enc_tid, enc_boxed)) = entry.encode_target else {
            continue;
        };
        let field_ty_elided = rust_type_expr(
            ctx.ir(),
            ctx.model(),
            ctx.names(),
            entry.field_tid,
            entry.boxed,
            "'_",
        );
        let enc_stmt =
            ctx.emit_encode_value_stmt(enc_tid, enc_boxed, "val", "writer", "predictor");
        let _ = writeln!(out, "        {i} => {{");
        let _ = writeln!(
            out,
            "            // SAFETY: Table-engine `{schema_ty}` validated alignment and initialization of `{field_ty_elided}` at `src`."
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
        "static {upper}_CUSTOM_META: [CustomCodecMeta; {}] = [",
        custom.entries.len()
    );
    for entry in &custom.entries {
        let field_ty_static = rust_type_expr(
            ctx.ir(),
            ctx.model(),
            ctx.names(),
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
        format!("&{upper}_CUSTOM_META"),
        format!("Some(__{lower}_tbl_custom_decode)"),
        format!("Some(__{lower}_tbl_custom_encode)"),
    )
}

/// Emits `<RULE>_BIT_WINDOW_SLOTS`, returning its static slice reference (`"&..."` or `"&[]"`).
pub fn emit_bit_window_slots_table(
    out: &mut String,
    ctx: &impl SharedEmitHooks,
    tokens: TableRuleTokens,
) -> String {
    let img = &ctx.lowered().table_image;
    if img.bit_window_slots.is_empty() {
        return "&[]".to_owned();
    }
    let upper = tokens.upper;
    let _ = writeln!(
        out,
        "static {upper}_BIT_WINDOW_SLOTS: [BitWindowSlot; {}] = [",
        img.bit_window_slots.len()
    );
    for slot in &img.bit_window_slots {
        let sname_static =
            rust_type_expr(ctx.ir(), ctx.model(), ctx.names(), slot.outer_tid, false, "'static");
        let field_path: String = slot
            .path
            .iter()
            .map(|&(st_tid, m_off)| ctx.names().field_names[&st_tid][m_off].as_str())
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
    format!("&{upper}_BIT_WINDOW_SLOTS")
}

/// Emits `<RULE>_BIT_WINDOW_RUNS`, returning its static slice reference (`"&..."` or `"&[]"`).
pub fn emit_bit_window_runs_table(
    out: &mut String,
    img: &TableImage,
    tokens: TableRuleTokens,
) -> String {
    if img.bit_window_runs.is_empty() {
        return "&[]".to_owned();
    }
    let upper = tokens.upper;
    let _ = writeln!(
        out,
        "static {upper}_BIT_WINDOW_RUNS: [BitWindowRunDesc; {}] = [",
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
    format!("&{upper}_BIT_WINDOW_RUNS")
}

/// Emits `<RULE>_SEQ_OF_TABLES`, returning its static slice reference (`"&..."` or `"&[]"`).
pub fn emit_seq_of_tables_table(
    out: &mut String,
    img: &TableImage,
    tokens: TableRuleTokens,
) -> String {
    if img.seq_of_tables.is_empty() {
        return "&[]".to_owned();
    }
    let upper = tokens.upper;
    let _ = writeln!(
        out,
        "static {upper}_SEQ_OF_TABLES: [SeqOfTableDesc; {}] = [",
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
    format!("&{upper}_SEQ_OF_TABLES")
}

/// Emits `<RULE>_STRUCT_EXTS`, `<RULE>_EXT_ITEMS`, `<RULE>_CHOICES`, `<RULE>_IOC_KEYS_U16`,
/// `<RULE>_IOC_KEYS_I64`, and `<RULE>_IOC_TABLES`, returning their static slice references.
pub fn emit_ext_choice_ioc_tables(
    out: &mut String,
    ctx: &impl SharedEmitHooks,
    tokens: TableRuleTokens,
) -> (String, String, String, String, String, String) {
    let img = &ctx.lowered().table_image;
    let upper = tokens.upper;

    let struct_exts_ref = if !img.struct_exts.is_empty() {
        let _ = writeln!(
            out,
            "static {upper}_STRUCT_EXTS: [StructExtDesc; {}] = [",
            img.struct_exts.len()
        );
        for se in &img.struct_exts {
            let ext_off_expr = if let Some(first_mo) = se.first_ext_member {
                let sname_static = rust_type_expr(
                    ctx.ir(),
                    ctx.model(),
                    ctx.names(),
                    se.struct_tid,
                    false,
                    "'static",
                );
                let fname = &ctx.names().field_names[&se.struct_tid][first_mo];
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
        format!("&{upper}_STRUCT_EXTS")
    } else {
        "&[]".to_owned()
    };

    let ext_items_ref = if !img.ext_items.is_empty() {
        let _ = writeln!(
            out,
            "static {upper}_EXT_ITEMS: [ExtItemDesc; {}] = [",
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
        format!("&{upper}_EXT_ITEMS")
    } else {
        "&[]".to_owned()
    };

    let choices_ref = if !img.choices.is_empty() {
        let _ = writeln!(
            out,
            "static {upper}_CHOICES: [ChoiceLayout; {}] = [",
            img.choices.len()
        );
        for c in &img.choices {
            let cname_static =
                rust_type_expr(ctx.ir(), ctx.model(), ctx.names(), c.tid, false, "'static");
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
        format!("&{upper}_CHOICES")
    } else {
        "&[]".to_owned()
    };

    let ioc_keys_u16_ref = if !img.ioc_keys_u16.is_empty() {
        let _ = writeln!(
            out,
            "static {upper}_IOC_KEYS_U16: [u16; {}] = [",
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
        format!("&{upper}_IOC_KEYS_U16")
    } else {
        "&[]".to_owned()
    };

    let ioc_keys_i64_ref = if !img.ioc_keys_i64.is_empty() {
        let _ = writeln!(
            out,
            "static {upper}_IOC_KEYS_I64: [i64; {}] = [",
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
        format!("&{upper}_IOC_KEYS_I64")
    } else {
        "&[]".to_owned()
    };

    let ioc_tables_ref = if !img.ioc_tables.is_empty() {
        let _ = writeln!(
            out,
            "static {upper}_IOC_TABLES: [IocTableLayout; {}] = [",
            img.ioc_tables.len()
        );
        for ioc in &img.ioc_tables {
            let parent_static = rust_type_expr(
                ctx.ir(),
                ctx.model(),
                ctx.names(),
                ioc.parent_tid,
                false,
                "'static",
            );
            let key_fname = &ctx.names().field_names[&ioc.parent_tid][ioc.key_member_offset];
            let ot_static =
                rust_type_expr(ctx.ir(), ctx.model(), ctx.names(), ioc.ot_tid, false, "'static");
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
        format!("&{upper}_IOC_TABLES")
    } else {
        "&[]".to_owned()
    };

    (
        struct_exts_ref,
        ext_items_ref,
        choices_ref,
        ioc_keys_u16_ref,
        ioc_keys_i64_ref,
        ioc_tables_ref,
    )
}

/// Emits compile-time `assert!` statements for `choices` and `ioc_tables` inside `const _: ()`.
pub fn emit_common_choice_and_ioc_assertions(out: &mut String, ctx: &impl SharedEmitHooks) {
    let img = &ctx.lowered().table_image;
    for c in &img.choices {
        let cname = rust_type_expr(ctx.ir(), ctx.model(), ctx.names(), c.tid, false, "'static");
        let _ = writeln!(
            out,
            "    assert!(core::mem::size_of::<{cname}>() <= u16::MAX as usize && core::mem::align_of::<{cname}>().is_power_of_two() && core::mem::align_of::<{cname}>() <= u8::MAX as usize);"
        );
    }
    for ioc in &img.ioc_tables {
        let ot_ty = rust_type_expr(ctx.ir(), ctx.model(), ctx.names(), ioc.ot_tid, false, "'static");
        let parent_ty = rust_type_expr(
            ctx.ir(),
            ctx.model(),
            ctx.names(),
            ioc.parent_tid,
            false,
            "'static",
        );
        let key_fname = &ctx.names().field_names[&ioc.parent_tid][ioc.key_member_offset];
        let _ = writeln!(
            out,
            "    assert!(core::mem::size_of::<{ot_ty}>() <= u16::MAX as usize && core::mem::align_of::<{ot_ty}>().is_power_of_two() && core::mem::align_of::<{ot_ty}>() <= 16 && core::mem::offset_of!({parent_ty}, {key_fname}) <= u16::MAX as usize);"
        );
    }
}

/// Emits compile-time `assert!` statements for `custom_ops.entries` inside `const _: ()`.
pub fn emit_common_custom_meta_assertions(out: &mut String, ctx: &impl SharedEmitHooks) {
    for entry in &ctx.lowered().custom_ops.entries {
        let field_ty_static = rust_type_expr(
            ctx.ir(),
            ctx.model(),
            ctx.names(),
            entry.field_tid,
            entry.boxed,
            "'static",
        );
        let _ = writeln!(
            out,
            "    assert!(core::mem::size_of::<{field_ty_static}>() <= u16::MAX as usize && core::mem::align_of::<{field_ty_static}>().is_power_of_two() && core::mem::align_of::<{field_ty_static}>() <= u16::MAX as usize);"
        );
    }
}

/// Renders rule-shared [`CustomDecodeOp`] arms for `__<rule>_tbl_custom_decode`.
///
/// Returns `None` for rule-only arms (`FlatIeContainer` / `FlatChoiceExt` / `FlatPduEnvelope` on
/// APER; `SeqOfBatchBool` / `SeqOfBatchInt` on UPER).
pub fn render_common_custom_decode_arm<F>(
    ctx: &impl SharedEmitHooks,
    entry: &CustomOpEntry,
    tokens: TableRuleTokens,
    seq_of_len_decode: F,
) -> Option<String>
where
    F: FnOnce(TypeId) -> String,
{
    let lower = tokens.lower;
    let upper = tokens.upper;
    let schema_ty = tokens.schema_ty;
    let outlined_prefix = tokens.outlined_prefix;
    let field_ty_a = rust_type_expr(
        ctx.ir(),
        ctx.model(),
        ctx.names(),
        entry.field_tid,
        entry.boxed,
        "'a",
    );

    let rendered = match &entry.decode_op {
        CustomDecodeOp::BoxedTableStruct {
            struct_idx,
            recursive,
            inner_tid,
        } => {
            let inner_ty_a =
                rust_type_expr(ctx.ir(), ctx.model(), ctx.names(), *inner_tid, false, "'a");
            format!(
                "// SAFETY: `{inner_ty_a}` matches `{upper}_TABLE_SCHEMA.structs[{struct_idx}]`.\n            let __ptr = unsafe {{ __{lower}_tbl_decode_boxed_table_raw(reader, arena, {struct_idx}, {recursive})? }};\n            // SAFETY: Helper initialized `{inner_ty_a}` in `arena` for `'a`; `dst` is validated for `{field_ty_a}`.\n            unsafe {{ dst.cast::<{field_ty_a}>().write(&*__ptr.cast::<{inner_ty_a}>()); }}\n            Ok(())"
            )
        }
        CustomDecodeOp::BoxedTableChoice {
            choice_idx,
            inner_tid,
        } => {
            let inner_ty_a =
                rust_type_expr(ctx.ir(), ctx.model(), ctx.names(), *inner_tid, false, "'a");
            format!(
                "// SAFETY: `{inner_ty_a}` matches `{upper}_TABLE_SCHEMA.choices[{choice_idx}]`.\n            let __ptr = unsafe {{ __{lower}_tbl_decode_boxed_choice_raw(reader, arena, {choice_idx})? }};\n            // SAFETY: Helper initialized `{inner_ty_a}` in `arena` for `'a`; `dst` is validated for `{field_ty_a}`.\n            unsafe {{ dst.cast::<{field_ty_a}>().write(&*__ptr.cast::<{inner_ty_a}>()); }}\n            Ok(())"
            )
        }
        CustomDecodeOp::BoxedCustom {
            inner_cb_idx,
            inner_tid,
        } => {
            let inner_ty_a =
                rust_type_expr(ctx.ir(), ctx.model(), ctx.names(), *inner_tid, false, "'a");
            format!(
                "// SAFETY: `{inner_ty_a}` matches `{upper}_CUSTOM_META[{inner_cb_idx}]`.\n            let __ptr = unsafe {{ __{lower}_tbl_decode_boxed_custom_raw(reader, arena, {inner_cb_idx})? }};\n            // SAFETY: Helper initialized `{inner_ty_a}` in `arena` for `'a`; `dst` is validated for `{field_ty_a}`.\n            unsafe {{ dst.cast::<{field_ty_a}>().write(&*__ptr.cast::<{inner_ty_a}>()); }}\n            Ok(())"
            )
        }
        CustomDecodeOp::TableStruct {
            struct_idx,
            recursive,
            ..
        } => {
            if *recursive {
                format!(
                    "reader.enter_depth()?;\n            // SAFETY: Table-engine `{schema_ty}` was verified by compile-time layout assertions for `{field_ty_a}` at `dst`.\n            let __res = unsafe {{ decode_struct_into_trusted(reader, arena, &{upper}_TABLE_SCHEMA, {struct_idx}, dst, 0) }};\n            reader.exit_depth();\n            __res"
                )
            } else {
                format!(
                    "// SAFETY: Table-engine `{schema_ty}` was verified by compile-time layout assertions for `{field_ty_a}` at `dst`.\n            unsafe {{ decode_struct_into_trusted(reader, arena, &{upper}_TABLE_SCHEMA, {struct_idx}, dst, 0) }}"
                )
            }
        }
        CustomDecodeOp::TableChoice { choice_idx, .. } => {
            format!(
                "// SAFETY: Table-engine `{schema_ty}` was verified by compile-time layout assertions for `{field_ty_a}` at `dst`.\n            unsafe {{ decode_choice_into_trusted(reader, arena, &{upper}_TABLE_SCHEMA, {choice_idx}, dst, 0) }}"
            )
        }
        CustomDecodeOp::UnrolledNominal { tid } => {
            let tname = ctx.names().type_name(*tid);
            format!(
                "// SAFETY: Table-engine `{schema_ty}` validated alignment and bounds for `{field_ty_a}` at `dst`.\n            unsafe {{ {tname}::__decode_into(reader, arena, dst.cast::<{field_ty_a}>()) }}"
            )
        }
        CustomDecodeOp::OutlinedHelper { helper_id, .. } => {
            format!(
                "// SAFETY: Table-engine `{schema_ty}` validated alignment and bounds for `{field_ty_a}` at `dst`.\n            unsafe {{ {outlined_prefix}{helper_id}(reader, arena, dst) }}"
            )
        }
        CustomDecodeOp::SeqOfTableStructSlice {
            seq_of_tid,
            elem_tid,
            struct_idx,
            recursive,
        } => {
            let len_decode = seq_of_len_decode(*seq_of_tid);
            let elem_ty_a =
                rust_type_expr(ctx.ir(), ctx.model(), ctx.names(), *elem_tid, false, "'a");
            format!(
                "let __cnt = {len_decode};\n            let val: {field_ty_a} = if __cnt == 0 {{ &[] }} else {{\n                // SAFETY: `{elem_ty_a}` matches `{upper}_TABLE_SCHEMA.structs[{struct_idx}]`.\n                let __ptr = unsafe {{ __{lower}_tbl_decode_table_slice_raw(reader, arena, __cnt, {struct_idx}, {recursive})? }};\n                // SAFETY: Helper initialized `__cnt` aligned `{elem_ty_a}` elements in `arena` for `'a`.\n                unsafe {{ core::slice::from_raw_parts(__ptr.cast::<{elem_ty_a}>(), __cnt) }}\n            }};\n            // SAFETY: Table-engine `{schema_ty}` validated alignment and bounds for `{field_ty_a}` at `dst`.\n            unsafe {{ dst.cast::<{field_ty_a}>().write(val); }}\n            Ok(())"
            )
        }
        CustomDecodeOp::SeqOfTableChoiceSlice {
            seq_of_tid,
            elem_tid,
            choice_idx,
        } => {
            let len_decode = seq_of_len_decode(*seq_of_tid);
            let elem_ty_a =
                rust_type_expr(ctx.ir(), ctx.model(), ctx.names(), *elem_tid, false, "'a");
            format!(
                "let __cnt = {len_decode};\n            let val: {field_ty_a} = if __cnt == 0 {{ &[] }} else {{\n                // SAFETY: `{elem_ty_a}` matches `{upper}_TABLE_SCHEMA.choices[{choice_idx}]`.\n                let __ptr = unsafe {{ __{lower}_tbl_decode_choice_slice_raw(reader, arena, __cnt, {choice_idx})? }};\n                // SAFETY: Helper initialized `__cnt` aligned `{elem_ty_a}` elements in `arena` for `'a`.\n                unsafe {{ core::slice::from_raw_parts(__ptr.cast::<{elem_ty_a}>(), __cnt) }}\n            }};\n            // SAFETY: Table-engine `{schema_ty}` validated alignment and bounds for `{field_ty_a}` at `dst`.\n            unsafe {{ dst.cast::<{field_ty_a}>().write(val); }}\n            Ok(())"
            )
        }
        CustomDecodeOp::SeqOfUnrolledNominalSlice {
            seq_of_tid,
            elem_tid,
            elem_concrete,
        } => {
            let len_decode = seq_of_len_decode(*seq_of_tid);
            let elem_ty_a =
                rust_type_expr(ctx.ir(), ctx.model(), ctx.names(), *elem_tid, false, "'a");
            let elem_name = ctx.names().type_name(*elem_concrete);
            format!(
                "let __cnt = {len_decode};\n            let val: {field_ty_a} = __vasn_decode_slice_into(arena, __cnt, |__arena, __slot: *mut {elem_ty_a}| {{\n                // SAFETY: `__slot` is aligned and writable for `{elem_ty_a}` in `arena` for `'a`.\n                unsafe {{ {elem_name}::__decode_into(reader, __arena, __slot)?; }}\n                Ok(())\n            }})?;\n            // SAFETY: Table-engine `{schema_ty}` validated alignment and bounds for `{field_ty_a}` at `dst`.\n            unsafe {{ dst.cast::<{field_ty_a}>().write(val); }}\n            Ok(())"
            )
        }
        CustomDecodeOp::SeqOfCustomSlice {
            seq_of_tid,
            elem_tid,
            elem_boxed,
            elem_cb_idx,
        } => {
            let len_decode = seq_of_len_decode(*seq_of_tid);
            let elem_ty_a = rust_type_expr(
                ctx.ir(),
                ctx.model(),
                ctx.names(),
                *elem_tid,
                *elem_boxed,
                "'a",
            );
            format!(
                "let __cnt = {len_decode};\n            let val: {field_ty_a} = if __cnt == 0 {{ &[] }} else {{\n                // SAFETY: `{elem_ty_a}` matches `{upper}_CUSTOM_META[{elem_cb_idx}]`.\n                let __ptr = unsafe {{ __{lower}_tbl_decode_custom_slice_raw(reader, arena, __cnt, {elem_cb_idx})? }};\n                // SAFETY: Helper initialized `__cnt` aligned `{elem_ty_a}` elements in `arena` for `'a`.\n                unsafe {{ core::slice::from_raw_parts(__ptr.cast::<{elem_ty_a}>(), __cnt) }}\n            }};\n            // SAFETY: Table-engine `{schema_ty}` validated alignment and bounds for `{field_ty_a}` at `dst`.\n            unsafe {{ dst.cast::<{field_ty_a}>().write(val); }}\n            Ok(())"
            )
        }
        CustomDecodeOp::LeafValue { tid } => {
            let dec_expr = ctx.emit_decode_value_expr(*tid, false, "reader", "arena");
            format!(
                "let val: {field_ty_a} = {dec_expr};\n            // SAFETY: Table-engine `{schema_ty}` validated alignment and bounds for `{field_ty_a}` at `dst`.\n            unsafe {{ dst.cast::<{field_ty_a}>().write(val); }}\n            Ok(())"
            )
        }
        CustomDecodeOp::FlatIeContainer { .. }
        | CustomDecodeOp::FlatChoiceExt { .. }
        | CustomDecodeOp::FlatPduEnvelope { .. }
        | CustomDecodeOp::SeqOfBatchBool { .. }
        | CustomDecodeOp::SeqOfBatchInt { .. } => return None,
    };

    Some(rendered)
}
