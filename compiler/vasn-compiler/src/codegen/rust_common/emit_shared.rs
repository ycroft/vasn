//! Verbatim-shared compile-time Rust code emitters reused by both `rust_aper` and `rust_uper`.
//!
//! Strictly a compile-time formatting deduplication inside `vasn-compiler`: generated APER and
//! UPER `.rs` artifacts and production runtime crates remain 100% physically isolated with zero
//! cross-rule branches.

use std::fmt::Write as _;

use vasn_ir::{AperTypeDesc, EmitMode, IrTables, MemberEntry, TypeId, TypeKind};

use crate::codegen::CodegenPlan;
use crate::codegen::ir_query::{bit_string_scalar, int_scalar_for, open_type_ioc_set, resolve_alias};
use crate::codegen::model::BoxEdge;
use crate::codegen::opt::{FusedBitField, FusedBitKind, TableBitWindowRun};
use crate::codegen::profile::CodegenRule;
use crate::codegen::rust_common::{NameRegistry, rust_type_expr, to_snake_case};

/// Rule-specific emission hooks supplied by `AperEmitCtx` and `UperEmitCtx` to shared formatting
/// helpers in this module.
pub trait SharedEmitHooks {
    /// Returns the encoding rule (`Aper` or `Uper`) for this backend.
    fn rule(&self) -> CodegenRule;
    /// Returns the source IR tables.
    fn tables(&self) -> &IrTables<'_>;
    /// Returns the unified 4-phase codegen plan.
    fn plan(&self) -> &CodegenPlan;
    /// Returns the deterministic Rust identifier registry.
    fn names(&self) -> &NameRegistry;
    /// Returns the Table-mode `CHOICE` index in `{APER,UPER}_TABLE_SCHEMA`, if table-eligible.
    fn table_choice_index(&self, tid: TypeId) -> Option<u32>;

    /// Emits an in-place decode statement initializing `dst_ptr: *mut TargetTy`.
    fn emit_decode_into_stmt(
        &self,
        tid: TypeId,
        boxed: bool,
        dst_ptr: &str,
        reader_expr: &str,
        arena_expr: &str,
    ) -> String;

    /// Emits a value-returning decode expression for `tid`.
    fn emit_decode_value_expr(
        &self,
        tid: TypeId,
        boxed: bool,
        reader_expr: &str,
        arena_expr: &str,
    ) -> String;

    /// Emits an encode statement for `val_expr` into `writer_expr`.
    fn emit_encode_value_stmt(
        &self,
        tid: TypeId,
        boxed: bool,
        val_expr: &str,
        writer_expr: &str,
        pred_expr: &str,
    ) -> String;

    /// Optional rule-specific `CHOICE` PDU convenience / SROA split tail (`true` if emitted).
    fn emit_choice_pdu_tail(
        &self,
        _out: &mut String,
        _tid: TypeId,
        _export_pub: bool,
        _has_lt: bool,
        _vis: &str,
    ) -> bool {
        false
    }
}

/// Returns `(payload_start, payload_count, ext_count, is_extensible)` for `tid` under `rule`.
#[inline]
fn type_member_header(
    tables: &IrTables<'_>,
    rule: CodegenRule,
    tid: TypeId,
) -> (usize, usize, usize, bool) {
    match rule {
        CodegenRule::Aper => {
            let d = tables.aper_types[tid.index()];
            (
                d.payload_start as usize,
                usize::from(d.payload_count),
                usize::from(d.ext_count),
                d.is_extensible(),
            )
        }
        CodegenRule::Uper => {
            let d = tables.uper_types[tid.index()];
            (
                d.payload_start as usize,
                usize::from(d.payload_count),
                usize::from(d.ext_count),
                d.is_extensible(),
            )
        }
    }
}

/// Returns `(type_kind, lb_or_aux, range_or_ub, payload_count)` for `tid` under `rule`.
#[inline]
fn scalar_type_meta(
    tables: &IrTables<'_>,
    rule: CodegenRule,
    tid: TypeId,
) -> (Option<TypeKind>, i64, u32, u16) {
    match rule {
        CodegenRule::Aper => {
            let d = tables.aper_types[tid.index()];
            (d.type_kind(), d.lb_or_aux, d.range_or_ub, d.payload_count)
        }
        CodegenRule::Uper => {
            let d = tables.uper_types[tid.index()];
            (d.type_kind(), d.lb_or_aux, d.range_or_ub, d.payload_count)
        }
    }
}

/// Formats `SeqOfTableFlags` bitfield literal for generated APER/UPER Table `.rodata` descriptors.
pub fn fmt_seq_of_table_flags(flags: u8) -> String {
    let mut parts: Vec<&'static str> = Vec::new();
    if (flags & (1 << 0)) != 0 {
        parts.push("SeqOfTableFlags::EXTENSIBLE");
    }
    if (flags & (1 << 1)) != 0 {
        parts.push("SeqOfTableFlags::ELEM_RECURSIVE");
    }
    if (flags & (1 << 2)) != 0 {
        parts.push("SeqOfTableFlags::IS_CHOICE");
    }
    if (flags & (1 << 3)) != 0 {
        parts.push("SeqOfTableFlags::SINGLE_IE");
    }
    if parts.is_empty() {
        "SeqOfTableFlags::NONE".to_owned()
    } else {
        parts.join(" | ")
    }
}

/// Appends `.rodata` `BitWindowSlot` and `BitWindowRunDesc` literals for one `TableBitWindowRun`,
/// returning its `u16` run table index (or `None` if `runs_out` reached `u16::MAX`).
pub fn push_bit_window_run_table_entries(
    names: &NameRegistry,
    sname_static: &str,
    run: &TableBitWindowRun,
    slots_out: &mut Vec<String>,
    runs_out: &mut Vec<String>,
) -> Option<u16> {
    if runs_out.len() >= u16::MAX as usize {
        return None;
    }
    let slots_start = slots_out.len() as u32;
    for slot in &run.slots {
        let field_path: String = slot
            .path
            .iter()
            .map(|&(st_tid, m_off)| names.field_names[&st_tid][m_off].as_str())
            .collect::<Vec<_>>()
            .join(".");
        slots_out.push(format!(
            "    BitWindowSlot {{ byte_offset: core::mem::offset_of!({sname_static}, {field_path}) as u32, lb: {}, max_raw: {}, bit_shift: {}, bit_width: {}, storage_kind: {}.as_u8(), flags: {} }},",
            slot.spec.lb,
            slot.spec.max_raw,
            slot.bit_shift,
            slot.spec.bit_width,
            slot.spec.slot_kind.as_rust_expr(),
            slot.spec.flags_rust_expr(),
        ));
    }
    let run_idx = runs_out.len() as u16;
    runs_out.push(format!(
        "    BitWindowRunDesc {{ slots_start: {slots_start}, slot_count: {}, total_bits: {}, _pad: 0 }},",
        run.slots.len(),
        run.total_bits,
    ));
    Some(run_idx)
}

/// Formats an optional `u32` constant literal (`Some(x)` / `None`).
pub fn fmt_opt_u32(v: Option<u32>) -> String {
    match v {
        Some(x) => format!("Some({x})"),
        None => "None".to_owned(),
    }
}

/// Emits `ENUMERATED` `decode` / `encode` (and optional `decode_pdu` / `encode_pdu`) methods.
pub fn emit_enum_codec(
    out: &mut String,
    ctx: &impl SharedEmitHooks,
    tid: TypeId,
    export_pub: bool,
) {
    let rule = ctx.rule();
    let (_, root_cnt_usize, ext_cnt_usize, extensible) = type_member_header(ctx.tables(), rule, tid);
    let root_cnt = root_cnt_usize as u32;
    let name = ctx.names().type_name(tid);
    let variants = &ctx.names().enum_variants[&tid];
    let vis = if export_pub { "pub " } else { "" };
    let inline_attr = if ctx.plan().schedule.is_hot(tid) {
        "#[inline(always)]"
    } else {
        "#[inline]"
    };

    if !export_pub {
        let _ = writeln!(out, "#[allow(dead_code)]");
    }
    let _ = writeln!(out, "impl {name} {{");
    if ctx.plan().opt.is_unit_enum(tid) {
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
    for (i, vname) in variants.iter().take(root_cnt_usize).enumerate() {
        let _ = writeln!(out, "            EnumIndex::Root({i}) => Ok(Self::{vname}),");
    }
    if extensible {
        for (e, vname) in variants
            .iter()
            .skip(root_cnt_usize)
            .take(ext_cnt_usize)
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
    for (i, vname) in variants.iter().take(root_cnt_usize).enumerate() {
        let _ = writeln!(out, "            Self::{vname} => EnumIndex::Root({i}),");
    }
    if extensible {
        for (e, vname) in variants
            .iter()
            .skip(root_cnt_usize)
            .take(ext_cnt_usize)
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
    match rule {
        CodegenRule::Aper => {
            let _ = writeln!(
                out,
                "        encode_enumerated(writer, idx, {root_cnt}, {extensible})"
            );
        }
        CodegenRule::Uper => {
            let _ = writeln!(
                out,
                "        encode_enumerated(writer, {root_cnt}, {extensible}, idx)"
            );
        }
    }
    let _ = writeln!(out, "    }}");
    if export_pub {
        emit_pdu_convenience_methods(out, false, false, rule);
    }
    let _ = writeln!(out, "}}\n");
}

/// Emits a fused `FixedBitWindow` field binding (`let <fname> = <extracted>;`).
pub fn emit_fused_field_decode(
    out: &mut String,
    ctx: &impl SharedEmitHooks,
    fname: &str,
    field: &FusedBitField,
    base_offset: u32,
) {
    let _ = write!(out, "        let {fname} = ");
    emit_fused_decode_value(out, ctx, field, base_offset, "        ");
    let _ = writeln!(out, ";");
}

/// Emits an inline expression extracting a scalar or recursively flattened `NestedSeq` from `__win`.
pub fn emit_fused_decode_value(
    out: &mut String,
    ctx: &impl SharedEmitHooks,
    field: &FusedBitField,
    base_offset: u32,
    indent: &str,
) {
    let abs_offset = base_offset + field.bit_offset;
    match &field.kind {
        FusedBitKind::Scalar { concrete_tid } => {
            let (kind, lb, range_raw, payload_count) =
                scalar_type_meta(ctx.tables(), ctx.rule(), *concrete_tid);
            let width = field.width;
            let raw_expr = format!(
                "vasn_simd::ops::bit_window::extract_field(__win, {abs_offset}, {width})"
            );
            match kind {
                Some(TypeKind::Boolean) => {
                    let _ = write!(out, "{raw_expr} != 0");
                }
                Some(TypeKind::BitString) => {
                    let scalar = bit_string_scalar(width);
                    let _ = write!(out, "{raw_expr} as {scalar}");
                }
                Some(TypeKind::Integer) => {
                    let range = range_raw as u64;
                    let scalar = int_scalar_for(ctx.tables(), *concrete_tid).as_str();
                    let _ = writeln!(out, "{{");
                    let _ = writeln!(out, "{indent}    let __v = {raw_expr};");
                    if (range & (range - 1)) != 0 {
                        let _ = writeln!(
                            out,
                            "{indent}    if __v >= {range} {{ return Err(CodecError::InvalidConstraint); }}"
                        );
                    }
                    let _ = writeln!(
                        out,
                        "{indent}    (({lb}i64 as i128) + (__v as i128)) as {scalar}"
                    );
                    let _ = write!(out, "{indent}}}");
                }
                Some(TypeKind::Enumerated) => {
                    let ename = ctx.names().type_name(*concrete_tid);
                    let variants = &ctx.names().enum_variants[concrete_tid];
                    let root_cnt = usize::from(payload_count);
                    let _ = writeln!(out, "match {raw_expr} {{");
                    for (i, vname) in variants.iter().take(root_cnt).enumerate() {
                        let _ = writeln!(out, "{indent}    {i} => {ename}::{vname},");
                    }
                    let _ = writeln!(
                        out,
                        "{indent}    _ => return Err(CodecError::InvalidEnumIndex),"
                    );
                    let _ = write!(out, "{indent}}}");
                }
                _ => {
                    let _ = write!(out, "()");
                }
            }
        }
        FusedBitKind::NestedSeq { seq_tid, children } => {
            let sname = ctx.names().type_name(*seq_tid);
            let child_fields = &ctx.names().field_names[seq_tid];
            let next_indent = format!("{indent}    ");
            let _ = writeln!(out, "{sname} {{");
            for child in children {
                let sub_fname = &child_fields[child.member_offset];
                let _ = write!(out, "{next_indent}{sub_fname}: ");
                emit_fused_decode_value(out, ctx, child, abs_offset, &next_indent);
                let _ = writeln!(out, ",");
            }
            let _ = write!(out, "{indent}}}");
        }
    }
}

/// Emits statements packing a scalar or recursively flattened `NestedSeq` field into `__win`.
pub fn emit_fused_field_encode(
    out: &mut String,
    ctx: &impl SharedEmitHooks,
    val_expr: &str,
    field: &FusedBitField,
    base_offset: u32,
) {
    let abs_offset = base_offset + field.bit_offset;
    match &field.kind {
        FusedBitKind::Scalar { concrete_tid } => {
            let (kind, lb, range_raw, _) = scalar_type_meta(ctx.tables(), ctx.rule(), *concrete_tid);
            let width = field.width;
            match kind {
                Some(TypeKind::Boolean) | Some(TypeKind::BitString) => {
                    let _ = writeln!(
                        out,
                        "        __win = vasn_simd::ops::bit_window::pack_field(__win, {val_expr} as u64, {abs_offset}, {width});"
                    );
                }
                Some(TypeKind::Integer) => {
                    let range = range_raw as u64;
                    let _ = writeln!(out, "        {{");
                    let _ = writeln!(out, "            let __v = {val_expr} as i64;");
                    let _ = writeln!(
                        out,
                        "            if __v < {lb} {{ return Err(CodecError::InvalidConstraint); }}"
                    );
                    let _ = writeln!(
                        out,
                        "            let __off = (__v as u64).wrapping_sub({lb}i64 as u64);"
                    );
                    let _ = writeln!(
                        out,
                        "            if __off >= {range} {{ return Err(CodecError::InvalidConstraint); }}"
                    );
                    let _ = writeln!(
                        out,
                        "            __win = vasn_simd::ops::bit_window::pack_field(__win, __off, {abs_offset}, {width});"
                    );
                    let _ = writeln!(out, "        }}");
                }
                Some(TypeKind::Enumerated) => {
                    let _ = writeln!(
                        out,
                        "        __win = vasn_simd::ops::bit_window::pack_field(__win, ({val_expr} as u32) as u64, {abs_offset}, {width});"
                    );
                }
                _ => {}
            }
        }
        FusedBitKind::NestedSeq { seq_tid, children } => {
            let child_fields = &ctx.names().field_names[seq_tid];
            for child in children {
                let sub_fname = &child_fields[child.member_offset];
                let sub_expr = format!("{val_expr}.{sub_fname}");
                emit_fused_field_encode(out, ctx, &sub_expr, child, abs_offset);
            }
        }
    }
}

/// Emits the Rust expression extracting an `OpenType` dispatch key (`i64`) from a sibling field.
pub fn open_type_key_expr(
    tables: &IrTables<'_>,
    key_fname: &str,
    key_member: &MemberEntry,
    on_self: bool,
) -> String {
    let concrete = resolve_alias(tables, key_member.type_id);
    let kind = tables
        .aper_type(concrete)
        .and_then(AperTypeDesc::type_kind);
    let read_field = if on_self {
        format!("self.{key_fname}")
    } else {
        // SAFETY: `key_fname` precedes the open-type field and has already been initialized at `dst`.
        format!("unsafe {{ core::ptr::addr_of!((*dst).{key_fname}).read() }}")
    };
    if key_member.has_preamble_bit() {
        let extract = format!("({read_field}).get().ok_or(CodecError::InvalidConstraint)?");
        match kind {
            Some(TypeKind::Enumerated) => format!("({extract}).asn_value()"),
            _ => format!("({extract}) as i64"),
        }
    } else {
        match kind {
            Some(TypeKind::Enumerated) => format!("({read_field}).asn_value()"),
            _ => format!("({read_field}) as i64"),
        }
    }
}

/// Emits `pub fn decode_pdu` for an exported top-level PDU type.
pub fn emit_decode_pdu_methods(out: &mut String, has_lt: bool, has_decode_into: bool) {
    let dec_pdu_sig = if has_lt {
        "pub fn decode_pdu(bytes: &'a [u8], arena: &mut BumpArena<'a>) -> Result<&'a mut Self, CodecError>"
    } else {
        "pub fn decode_pdu<'a>(bytes: &'a [u8], arena: &mut BumpArena<'a>) -> Result<&'a mut Self, CodecError>"
    };

    let _ = writeln!(out, "\n    #[inline]");
    let _ = writeln!(out, "    {dec_pdu_sig} {{");
    let _ = writeln!(out, "        let mut reader = BitReader::new(bytes);");
    if has_decode_into {
        let _ = writeln!(out, "        let __ptr = arena.alloc_uninit_ptr::<Self>()?;");
        let _ = writeln!(
            out,
            "        // SAFETY: `__ptr` is aligned and writable for `Self` in `arena` for `'a`; `__decode_into` initializes it on `Ok(())`."
        );
        let _ = writeln!(out, "        unsafe {{");
        let _ = writeln!(
            out,
            "            Self::__decode_into(&mut reader, arena, __ptr)?;"
        );
        let _ = writeln!(out, "            Ok(&mut *__ptr)");
        let _ = writeln!(out, "        }}");
    } else {
        let _ = writeln!(out, "        let __v = Self::decode(&mut reader, arena)?;");
        let _ = writeln!(out, "        arena.alloc_one(__v)");
    }
    let _ = writeln!(out, "    }}");
}

/// Emits `pub fn decode_pdu` + `pub fn encode_pdu` convenience methods for an exported PDU type.
pub fn emit_pdu_convenience_methods(
    out: &mut String,
    has_lt: bool,
    has_decode_into: bool,
    rule: CodegenRule,
) {
    emit_decode_pdu_methods(out, has_lt, has_decode_into);
    let finish_fn = match rule {
        CodegenRule::Aper => "finish_aper_pdu",
        CodegenRule::Uper => "finish_uper_pdu",
    };
    let _ = writeln!(out, "\n    #[inline]");
    let _ = writeln!(
        out,
        "    pub fn encode_pdu<'b>(&self, buf: &'b mut [u8], predictor: &mut OpenTypeLenPredictor) -> Result<&'b [u8], CodecError> {{"
    );
    let _ = writeln!(out, "        let mut writer = BitWriter::new(buf);");
    let _ = writeln!(out, "        self.encode(&mut writer, predictor)?;");
    let _ = writeln!(out, "        {finish_fn}(&mut writer)");
    let _ = writeln!(out, "    }}");
}

/// Emits top-level `decode_<alias>` / `encode_<alias>` helpers for exported `SEQUENCE OF`/`SET OF`
/// type aliases.
pub fn emit_alias_root_helpers(out: &mut String, ctx: &impl SharedEmitHooks) {
    let tables = ctx.tables();
    let plan = ctx.plan();
    let names = ctx.names();
    for &tid in &names.type_aliases {
        if !plan.schedule.is_api_exported(tid) || plan.model.is_flat_suppressed(tid) {
            continue;
        }
        let concrete = resolve_alias(tables, tid);
        if plan.model.is_flat_nominal(concrete)
            || plan
                .model
                .flat_ie
                .as_ref()
                .is_some_and(|fp| fp.is_empty_ext(concrete))
        {
            continue;
        }
        let Some(desc) = tables.aper_type(concrete) else {
            continue;
        };
        if !matches!(desc.type_kind(), Some(TypeKind::SequenceOf | TypeKind::SetOf)) {
            continue;
        }
        let alias_name = names.type_name(tid);
        let fn_stem = to_snake_case(alias_name);
        let ty_a = if plan.model.has_lifetime(tid) {
            format!("{alias_name}<'a>")
        } else {
            alias_name.to_owned()
        };
        let ty_elided = if plan.model.has_lifetime(tid) {
            format!("{alias_name}<'_>")
        } else {
            alias_name.to_owned()
        };
        let dec_expr = ctx.emit_decode_value_expr(concrete, false, "reader", "arena");
        let enc_stmt = ctx.emit_encode_value_stmt(concrete, false, "val", "writer", "predictor");
        let _ = writeln!(
            out,
            "pub fn decode_{fn_stem}<'a>(reader: &mut BitReader<'a>, arena: &mut BumpArena<'a>) -> Result<{ty_a}, CodecError> {{"
        );
        let _ = writeln!(out, "    let _ = (&reader, &arena);");
        let _ = writeln!(out, "    Ok({dec_expr})");
        let _ = writeln!(out, "}}\n");
        let _ = writeln!(
            out,
            "pub fn encode_{fn_stem}(val: &{ty_elided}, writer: &mut BitWriter<'_>, predictor: &mut OpenTypeLenPredictor) -> Result<(), CodecError> {{"
        );
        let _ = writeln!(out, "    let _ = (&writer, &predictor);");
        let _ = writeln!(out, "    {enc_stmt}");
        let _ = writeln!(out, "    Ok(())");
        let _ = writeln!(out, "}}\n");
    }
}

/// Emits the extension-alternative decode body for an unrolled extensible `CHOICE`.
pub fn emit_choice_ext_decode_body(
    out: &mut String,
    ctx: &impl SharedEmitHooks,
    tid: TypeId,
    repr_c_u16: bool,
    indent: &str,
) {
    let tables = ctx.tables();
    let plan = ctx.plan();
    let names = ctx.names();
    let (start, root_cnt, ext_cnt, _) = type_member_header(tables, ctx.rule(), tid);
    let total = root_cnt + ext_cnt;
    let variants = &names.choice_variants[&tid];
    let _ = writeln!(
        out,
        "{indent}let __ext_idx = decode_normally_small_nonneg_int(reader)?;"
    );
    let _ = writeln!(
        out,
        "{indent}let __raw = decode_open_type_slice(reader, arena)?;"
    );
    if ext_cnt > 0 {
        let _ = writeln!(out, "{indent}return match __ext_idx {{");
        for e in 0..ext_cnt {
            let offset = root_cnt + e;
            let m = tables.members[start + offset];
            let vname = &variants[offset];
            let boxed = plan.model.is_boxed(tid, BoxEdge::Member(offset));
            let payload_ty = rust_type_expr(tables, &plan.model, names, m.type_id, boxed, "'a");
            if repr_c_u16 {
                if payload_ty == "()" {
                    let _ = writeln!(
                        out,
                        "{indent}    {e} => {{ unsafe {{ dst.cast::<u16>().write({offset}u16); }} Ok(()) }}"
                    );
                } else {
                    let into_stmt =
                        ctx.emit_decode_into_stmt(m.type_id, boxed, "__p", "&mut __sub", "arena");
                    let _ = writeln!(
                        out,
                        "{indent}    {e} => {{ let mut __sub = BitReader::new_with_depth(__raw, reader.depth()); let __p = unsafe {{ dst.cast::<u8>().add(core::mem::align_of::<Self>()).cast::<{payload_ty}>() }}; {into_stmt} unsafe {{ dst.cast::<u16>().write({offset}u16); }} Ok(()) }}"
                    );
                }
            } else if payload_ty == "()" {
                let _ = writeln!(
                    out,
                    "{indent}    {e} => {{ unsafe {{ dst.write(Self::{vname}); }} Ok(()) }}"
                );
            } else {
                let expr = ctx.emit_decode_value_expr(m.type_id, boxed, "&mut __sub", "arena");
                let _ = writeln!(
                    out,
                    "{indent}    {e} => {{ let mut __sub = BitReader::new_with_depth(__raw, reader.depth()); let __v = Self::{vname}({expr}); unsafe {{ dst.write(__v); }} Ok(()) }}"
                );
            }
        }
        if repr_c_u16 {
            let _ = writeln!(
                out,
                "{indent}    idx => {{ unsafe {{ dst.cast::<u8>().add(core::mem::align_of::<Self>()).cast::<ChoiceUnknownExtPayload<'a>>().write(ChoiceUnknownExtPayload {{ index: idx, raw: __raw }}); dst.cast::<u16>().write({total}u16); }} Ok(()) }}"
            );
        } else {
            let _ = writeln!(
                out,
                "{indent}    idx => {{ unsafe {{ dst.write(Self::UnknownExt {{ index: idx, raw: __raw }}); }} Ok(()) }}"
            );
        }
        let _ = writeln!(out, "{indent}}};");
    } else if repr_c_u16 {
        let _ = writeln!(
            out,
            "{indent}unsafe {{ dst.cast::<u8>().add(core::mem::align_of::<Self>()).cast::<ChoiceUnknownExtPayload<'a>>().write(ChoiceUnknownExtPayload {{ index: __ext_idx, raw: __raw }}); dst.cast::<u16>().write({total}u16); }}"
        );
        let _ = writeln!(out, "{indent}return Ok(());");
    } else {
        let _ = writeln!(
            out,
            "{indent}unsafe {{ dst.write(Self::UnknownExt {{ index: __ext_idx, raw: __raw }}); }}"
        );
        let _ = writeln!(out, "{indent}return Ok(());");
    }
}

/// Emits extension-alternative match arms for encoding an unrolled extensible `CHOICE`.
pub fn emit_choice_ext_encode_arms(
    out: &mut String,
    ctx: &impl SharedEmitHooks,
    tid: TypeId,
    indent: &str,
) {
    let tables = ctx.tables();
    let plan = ctx.plan();
    let names = ctx.names();
    let (start, root_cnt, ext_cnt, _) = type_member_header(tables, ctx.rule(), tid);
    let variants = &names.choice_variants[&tid];
    for e in 0..ext_cnt {
        let offset = root_cnt + e;
        let m = tables.members[start + offset];
        let vname = &variants[offset];
        let boxed = plan.model.is_boxed(tid, BoxEdge::Member(offset));
        let payload_ty = rust_type_expr(tables, &plan.model, names, m.type_id, boxed, "'_");
        let pat = if payload_ty == "()" {
            format!("Self::{vname}")
        } else {
            format!("Self::{vname}(v)")
        };
        let pred_id = (tid.as_u32().wrapping_mul(37) ^ (e as u32)) & 1023;
        let _ = writeln!(out, "{indent}{pat} => {{");
        let _ = writeln!(out, "{indent}    encode_bool(writer, true)?;");
        let _ = writeln!(
            out,
            "{indent}    encode_normally_small_nonneg_int(writer, {e})?;"
        );
        if payload_ty == "()" {
            let _ = writeln!(out, "{indent}    encode_open_type_empty(writer)");
        } else {
            let stmt = ctx.emit_encode_value_stmt(m.type_id, boxed, "v", "__sub", "__pred");
            let _ = writeln!(
                out,
                "{indent}    encode_open_type_predicted_dyn(writer, {pred_id}, predictor, &mut |__sub, __pred| {{ let _ = __pred; {stmt} Ok(()) }})"
            );
        }
        let _ = writeln!(out, "{indent}}}");
    }
    let _ = writeln!(out, "{indent}Self::UnknownExt {{ index, raw }} => {{");
    let _ = writeln!(out, "{indent}    encode_bool(writer, true)?;");
    let _ = writeln!(
        out,
        "{indent}    encode_normally_small_nonneg_int(writer, *index)?;"
    );
    let _ = writeln!(out, "{indent}    encode_open_type_raw(writer, raw)");
    let _ = writeln!(out, "{indent}}}");
}

/// Emits an IOC-dispatched `OpenType` enum codec (`__decode_with_key_into` + `encode_with_key`).
pub fn emit_open_type_codec(out: &mut String, ctx: &impl SharedEmitHooks, tid: TypeId) {
    let tables = ctx.tables();
    let plan = ctx.plan();
    let names = ctx.names();
    let rule = ctx.rule();
    let Some(old_sid) = open_type_ioc_set(tables, tid) else {
        return;
    };
    let name = names.type_name(tid);
    let has_lt = plan.model.has_lifetime(tid);
    let tier = plan.schedule.emit_mode_of(tid);
    let is_hot = plan.schedule.is_hot(tid);
    let variants = &names.open_type_variants[&tid];
    let dec_inline_attr = match tier {
        EmitMode::Table => "#[inline(never)]",
        EmitMode::Unrolled => {
            if is_hot {
                "#[inline(always)]"
            } else {
                "#[inline]"
            }
        }
    };
    let enc_inline_attr = match rule {
        CodegenRule::Aper => dec_inline_attr,
        CodegenRule::Uper => match tier {
            EmitMode::Table => "#[inline(never)]",
            EmitMode::Unrolled => "#[inline]",
        },
    };
    let impl_hdr = if has_lt {
        format!("impl<'a> {name}<'a>")
    } else {
        format!("impl {name}")
    };
    let dec_into_sig = if has_lt {
        "unsafe fn __decode_with_key_into(reader: &mut BitReader<'a>, arena: &mut BumpArena<'a>, key: i64, dst: *mut Self) -> Result<(), CodecError>"
    } else {
        "unsafe fn __decode_with_key_into<'a>(reader: &mut BitReader<'a>, arena: &mut BumpArena<'a>, key: i64, dst: *mut Self) -> Result<(), CodecError>"
    };
    let repr_c_u16 = variants.len() < usize::from(u16::MAX);
    let extensible = tables
        .ioc
        .set(old_sid)
        .is_some_and(vasn_ir::IocSetEntry::is_extensible);

    let _ = writeln!(out, "{impl_hdr} {{");
    let _ = writeln!(out, "    #[allow(dead_code)]");
    let _ = writeln!(out, "    {dec_inline_attr}");
    let _ = writeln!(out, "    {dec_into_sig} {{");
    match rule {
        CodegenRule::Aper => {
            let ot_reader_fn = if is_hot {
                "decode_open_type_reader"
            } else {
                "decode_open_type_reader_outlined"
            };
            let _ = writeln!(
                out,
                "        let (mut __sub, __raw) = {ot_reader_fn}(reader, arena)?;"
            );
        }
        CodegenRule::Uper => {
            let _ = writeln!(
                out,
                "        let __raw = decode_open_type_slice(reader, arena)?;"
            );
            let _ = writeln!(
                out,
                "        let mut __sub = BitReader::new_with_depth(__raw, reader.depth());"
            );
        }
    }
    let _ = writeln!(out, "        let _ = (&mut __sub, __raw, &arena, dst);");
    let _ = writeln!(out, "        match key {{");
    for (idx, &(key, target_tid, ref vname)) in variants.iter().enumerate() {
        let boxed = plan.model.is_boxed(tid, BoxEdge::IocKey(key));
        let payload_ty = rust_type_expr(tables, &plan.model, names, target_tid, boxed, "'a");
        if repr_c_u16 {
            if payload_ty == "()" {
                let _ = writeln!(
                    out,
                    "            {key} => {{ unsafe {{ dst.cast::<u16>().write({idx}u16); }} Ok(()) }}"
                );
            } else {
                let into_stmt =
                    ctx.emit_decode_into_stmt(target_tid, boxed, "__p", "&mut __sub", "arena");
                let _ = writeln!(
                    out,
                    "            {key} => {{ let __p = unsafe {{ dst.cast::<u8>().add(core::mem::align_of::<Self>()).cast::<{payload_ty}>() }}; {into_stmt} unsafe {{ dst.cast::<u16>().write({idx}u16); }} Ok(()) }}"
                );
            }
        } else if payload_ty == "()" {
            let _ = writeln!(
                out,
                "            {key} => {{ unsafe {{ dst.write(Self::{vname}); }} Ok(()) }}"
            );
        } else {
            let expr = ctx.emit_decode_value_expr(target_tid, boxed, "&mut __sub", "arena");
            let _ = writeln!(
                out,
                "            {key} => {{ let __v = Self::{vname}({expr}); unsafe {{ dst.write(__v); }} Ok(()) }}"
            );
        }
    }
    if extensible {
        if repr_c_u16 {
            let unk_tag = variants.len();
            let _ = writeln!(
                out,
                "            _ => {{ unsafe {{ dst.cast::<u8>().add(core::mem::align_of::<Self>()).cast::<OpenTypeUnknownPayload<'a>>().write(OpenTypeUnknownPayload {{ key, raw: __raw }}); dst.cast::<u16>().write({unk_tag}u16); }} Ok(()) }}"
            );
        } else {
            let _ = writeln!(
                out,
                "            _ => {{ unsafe {{ dst.write(Self::Unknown {{ key, raw: __raw }}); }} Ok(()) }}"
            );
        }
    } else {
        let _ = writeln!(
            out,
            "            _ => Err(CodecError::UnknownNonExtensibleKey),"
        );
    }
    let _ = writeln!(out, "        }}");
    let _ = writeln!(out, "    }}\n");

    let _ = writeln!(out, "    {enc_inline_attr}");
    let _ = writeln!(
        out,
        "    pub fn encode_with_key(&self, writer: &mut BitWriter<'_>, predictor: &mut OpenTypeLenPredictor, key: i64) -> Result<(), CodecError> {{"
    );
    let _ = writeln!(out, "        let _ = (&writer, &predictor, key);");
    let _ = writeln!(out, "        let __pred_id = key as u32;");
    let _ = writeln!(out, "        let _ = __pred_id;");
    let _ = writeln!(out, "        match self {{");
    for &(key, target_tid, ref vname) in variants {
        let boxed = plan.model.is_boxed(tid, BoxEdge::IocKey(key));
        let payload_ty = rust_type_expr(tables, &plan.model, names, target_tid, boxed, "'_");
        let pat = if payload_ty == "()" {
            format!("Self::{vname}")
        } else {
            format!("Self::{vname}(v)")
        };
        let _ = writeln!(out, "            {pat} => {{");
        if payload_ty == "()" {
            let _ = writeln!(out, "                encode_open_type_empty(writer)");
        } else {
            let stmt = ctx.emit_encode_value_stmt(target_tid, boxed, "v", "__sub", "__pred");
            let target_concrete = resolve_alias(tables, target_tid);
            let arm_is_hot = is_hot && plan.schedule.is_hot(target_concrete);
            if arm_is_hot {
                let _ = writeln!(
                    out,
                    "                encode_open_type_predicted_in_place(writer, __pred_id, predictor, |__sub, __pred| {{ let _ = __pred; {stmt} Ok(()) }})"
                );
            } else {
                let _ = writeln!(
                    out,
                    "                encode_open_type_predicted_dyn(writer, __pred_id, predictor, &mut |__sub, __pred| {{ let _ = __pred; {stmt} Ok(()) }})"
                );
            }
        }
        let _ = writeln!(out, "            }}");
    }
    if extensible {
        let _ = writeln!(out, "            Self::Unknown {{ raw, .. }} => {{");
        let _ = writeln!(out, "                encode_open_type_raw(writer, raw)");
        let _ = writeln!(out, "            }}");
    }
    let _ = writeln!(out, "        }}");
    let _ = writeln!(out, "    }}");
    let _ = writeln!(out, "}}\n");
}

/// Emits a `CHOICE` codec (either 1-line Table-mode delegation to `{APER,UPER}_TABLE_SCHEMA`
/// or specialized unrolled decode/encode with optional cold extension outlining and rule-specific
/// PDU tail).
pub fn emit_choice_codec(
    out: &mut String,
    ctx: &impl SharedEmitHooks,
    tid: TypeId,
    export_pub: bool,
) {
    let tables = ctx.tables();
    let plan = ctx.plan();
    let names = ctx.names();
    let rule = ctx.rule();
    let name = names.type_name(tid);
    let has_lt = plan.model.has_lifetime(tid);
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

    // Table-eligible CHOICE: 1-line delegation to trusted `decode_choice_into_trusted` / `encode_choice_trusted`!
    if let Some(choice_idx) = ctx.table_choice_index(tid) {
        let schema_name = match rule {
            CodegenRule::Aper => "APER_TABLE_SCHEMA",
            CodegenRule::Uper => "UPER_TABLE_SCHEMA",
        };
        let is_root = plan
            .model
            .roots
            .iter()
            .any(|&r| r == tid || resolve_alias(tables, r) == tid);
        let wrapper_inline_attr = if is_root || plan.model.is_recursive(tid) {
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
        let _ = writeln!(
            out,
            "        // SAFETY: `Self` is `#[repr(C, u16)]` and `{schema_name}.choices[{choice_idx}]` was"
        );
        let _ = writeln!(
            out,
            "        // generated in lockstep and compile-time asserted by `vasn-compiler`; caller validated `dst`."
        );
        let _ = writeln!(
            out,
            "        unsafe {{ decode_choice_into_trusted(reader, arena, &{schema_name}, {choice_idx}, dst.cast::<u8>(), 0) }}"
        );
        let _ = writeln!(out, "    }}\n");

        let _ = writeln!(out, "    {wrapper_inline_attr}");
        let _ = writeln!(
            out,
            "    {vis}fn encode(&self, writer: &mut BitWriter<'_>, predictor: &mut OpenTypeLenPredictor) -> Result<(), CodecError> {{"
        );
        let _ = writeln!(
            out,
            "        // SAFETY: `Self` is `#[repr(C, u16)]` and `{schema_name}.choices[{choice_idx}]` was"
        );
        let _ = writeln!(
            out,
            "        // generated in lockstep and compile-time asserted by `vasn-compiler`."
        );
        let _ = writeln!(
            out,
            "        unsafe {{ encode_choice_trusted(writer, predictor, &{schema_name}, {choice_idx}, self) }}"
        );
        let _ = writeln!(out, "    }}");
        if export_pub {
            emit_pdu_convenience_methods(out, has_lt, true, rule);
        }
        let _ = writeln!(out, "}}\n");
        return;
    }

    let tier = plan.schedule.emit_mode_of(tid);
    let is_hot = plan.schedule.is_hot(tid);
    let outline_ext = plan.schedule.should_outline_extensions(tables, tid);
    let choice_hdr_fusion = plan.opt.choice_header_fusion_of(tid);
    let (start, root_cnt, ext_cnt, extensible) = type_member_header(tables, rule, tid);
    let repr_c_u16 = (root_cnt + ext_cnt) < usize::from(u16::MAX);
    let is_recursive = plan.model.is_recursive(tid);
    let dec_inline_attr = match tier {
        EmitMode::Table => "#[inline(never)]",
        EmitMode::Unrolled => {
            if is_hot && !is_recursive && root_cnt <= 4 && ext_cnt == 0 {
                "#[inline(always)]"
            } else {
                "#[inline]"
            }
        }
    };
    let enc_inline_attr = match rule {
        CodegenRule::Aper => dec_inline_attr,
        CodegenRule::Uper => match tier {
            EmitMode::Table => "#[inline(never)]",
            EmitMode::Unrolled => "#[inline]",
        },
    };
    let cold_dec_sig = if has_lt {
        "unsafe fn __decode_ext_cold(reader: &mut BitReader<'a>, arena: &mut BumpArena<'a>, dst: *mut Self) -> Result<(), CodecError>"
    } else {
        "unsafe fn __decode_ext_cold<'a>(reader: &mut BitReader<'a>, arena: &mut BumpArena<'a>, dst: *mut Self) -> Result<(), CodecError>"
    };
    let variants = &names.choice_variants[&tid];

    if !export_pub {
        let _ = writeln!(out, "#[allow(dead_code)]");
    }
    let _ = writeln!(out, "{impl_hdr} {{");
    let _ = writeln!(out, "    #[allow(dead_code)]");
    let _ = writeln!(out, "    {dec_inline_attr}");
    let _ = writeln!(out, "    {dec_into_sig} {{");
    if is_recursive {
        let _ = writeln!(out, "        reader.enter_depth()?;");
        let _ = writeln!(out, "        let __res: Result<(), CodecError> = (|| {{");
    }
    let _ = writeln!(out, "        let _ = (&reader, &arena, dst);");

    if extensible {
        if outline_ext {
            let _ = writeln!(out, "        if decode_bool(reader)? {{");
            let _ = writeln!(
                out,
                "            return unsafe {{ Self::__decode_ext_cold(reader, arena, dst) }};"
            );
            let _ = writeln!(out, "        }}");
        } else {
            let _ = writeln!(out, "        if decode_bool(reader)? {{");
            emit_choice_ext_decode_body(out, ctx, tid, repr_c_u16, "            ");
            let _ = writeln!(out, "        }}");
        }
    }

    if root_cnt == 0 {
        let _ = writeln!(out, "        Err(CodecError::InvalidChoiceIndex)");
    } else if root_cnt == 1 {
        let m = tables.members[start];
        let vname = &variants[0];
        let boxed = plan.model.is_boxed(tid, BoxEdge::Member(0));
        let payload_ty = rust_type_expr(tables, &plan.model, names, m.type_id, boxed, "'a");
        if repr_c_u16 {
            if payload_ty == "()" {
                let _ = writeln!(out, "        unsafe {{ dst.cast::<u16>().write(0u16); }}");
                let _ = writeln!(out, "        Ok(())");
            } else {
                let into_stmt =
                    ctx.emit_decode_into_stmt(m.type_id, boxed, "__p", "reader", "arena");
                let _ = writeln!(
                    out,
                    "        let __p = unsafe {{ dst.cast::<u8>().add(core::mem::align_of::<Self>()).cast::<{payload_ty}>() }};"
                );
                let _ = writeln!(out, "        {into_stmt}");
                let _ = writeln!(out, "        unsafe {{ dst.cast::<u16>().write(0u16); }}");
                let _ = writeln!(out, "        Ok(())");
            }
        } else if payload_ty == "()" {
            let _ = writeln!(out, "        unsafe {{ dst.write(Self::{vname}); }}");
            let _ = writeln!(out, "        Ok(())");
        } else {
            let expr = ctx.emit_decode_value_expr(m.type_id, boxed, "reader", "arena");
            let _ = writeln!(out, "        let __v = Self::{vname}({expr});");
            let _ = writeln!(out, "        unsafe {{ dst.write(__v); }}");
            let _ = writeln!(out, "        Ok(())");
        }
    } else {
        let _ = writeln!(
            out,
            "        match decode_constrained_int(reader, 0, {root_cnt})? {{"
        );
        for offset in 0..root_cnt {
            let m = tables.members[start + offset];
            let vname = &variants[offset];
            let boxed = plan.model.is_boxed(tid, BoxEdge::Member(offset));
            let payload_ty = rust_type_expr(tables, &plan.model, names, m.type_id, boxed, "'a");
            if repr_c_u16 {
                if payload_ty == "()" {
                    let _ = writeln!(
                        out,
                        "            {offset} => {{ unsafe {{ dst.cast::<u16>().write({offset}u16); }} Ok(()) }}"
                    );
                } else {
                    let into_stmt =
                        ctx.emit_decode_into_stmt(m.type_id, boxed, "__p", "reader", "arena");
                    let _ = writeln!(
                        out,
                        "            {offset} => {{ let __p = unsafe {{ dst.cast::<u8>().add(core::mem::align_of::<Self>()).cast::<{payload_ty}>() }}; {into_stmt} unsafe {{ dst.cast::<u16>().write({offset}u16); }} Ok(()) }}"
                    );
                }
            } else if payload_ty == "()" {
                let _ = writeln!(
                    out,
                    "            {offset} => {{ unsafe {{ dst.write(Self::{vname}); }} Ok(()) }}"
                );
            } else {
                let expr = ctx.emit_decode_value_expr(m.type_id, boxed, "reader", "arena");
                let _ = writeln!(
                    out,
                    "            {offset} => {{ let __v = Self::{vname}({expr}); unsafe {{ dst.write(__v); }} Ok(()) }}"
                );
            }
        }
        let _ = writeln!(out, "            _ => Err(CodecError::InvalidChoiceIndex),");
        let _ = writeln!(out, "        }}");
    }
    if is_recursive {
        let _ = writeln!(out, "        }})();");
        let _ = writeln!(out, "        reader.exit_depth();");
        let _ = writeln!(out, "        __res");
    }
    let _ = writeln!(out, "    }}\n");

    if extensible && outline_ext {
        let _ = writeln!(out, "    #[cold]");
        let _ = writeln!(out, "    #[inline(never)]");
        let _ = writeln!(out, "    {cold_dec_sig} {{");
        let _ = writeln!(out, "        let _ = (&reader, &arena, dst);");
        emit_choice_ext_decode_body(out, ctx, tid, repr_c_u16, "        ");
        let _ = writeln!(out, "    }}\n");
    }

    // --- ENCODE ---
    let _ = writeln!(out, "    {enc_inline_attr}");
    let _ = writeln!(
        out,
        "    {vis}fn encode(&self, writer: &mut BitWriter<'_>, predictor: &mut OpenTypeLenPredictor) -> Result<(), CodecError> {{"
    );
    let _ = writeln!(out, "        let _ = (&writer, &predictor);");
    if extensible && outline_ext && root_cnt == 0 && ext_cnt > 0 {
        let _ = writeln!(out, "        self.__encode_ext_cold(writer, predictor)");
    } else {
        let _ = writeln!(out, "        match self {{");
        for offset in 0..root_cnt {
            let m = tables.members[start + offset];
            let vname = &variants[offset];
            let boxed = plan.model.is_boxed(tid, BoxEdge::Member(offset));
            let payload_ty = rust_type_expr(tables, &plan.model, names, m.type_id, boxed, "'_");
            let pat = if payload_ty == "()" {
                format!("Self::{vname}")
            } else {
                format!("Self::{vname}(v)")
            };
            let _ = writeln!(out, "            {pat} => {{");
            if let Some(total_hdr_bits) = choice_hdr_fusion {
                let _ = writeln!(
                    out,
                    "                writer.write_bits({offset}, {total_hdr_bits})?;"
                );
            } else {
                if extensible {
                    let _ = writeln!(out, "                encode_bool(writer, false)?;");
                }
                if root_cnt > 1 {
                    match rule {
                        CodegenRule::Aper => {
                            let _ = writeln!(
                                out,
                                "                encode_constrained_int(writer, {offset}, 0, {root_cnt})?;"
                            );
                        }
                        CodegenRule::Uper => {
                            let _ = writeln!(
                                out,
                                "                encode_constrained_int(writer, 0, {root_cnt}, {offset})?;"
                            );
                        }
                    }
                }
            }
            if payload_ty != "()" {
                let stmt =
                    ctx.emit_encode_value_stmt(m.type_id, boxed, "v", "writer", "predictor");
                let _ = writeln!(out, "                {stmt}");
            }
            let _ = writeln!(out, "                Ok(())");
            let _ = writeln!(out, "            }}");
        }
        if extensible {
            if outline_ext {
                if ext_cnt == 0 {
                    let _ = writeln!(
                        out,
                        "            Self::UnknownExt {{ index, raw }} => Self::__encode_unknown_ext_cold(writer, *index, raw),"
                    );
                } else {
                    let _ = writeln!(
                        out,
                        "            _ => self.__encode_ext_cold(writer, predictor),"
                    );
                }
            } else {
                emit_choice_ext_encode_arms(out, ctx, tid, "            ");
            }
        }
        let _ = writeln!(out, "        }}");
    }
    let _ = writeln!(out, "    }}");

    if extensible && outline_ext {
        if ext_cnt == 0 {
            let _ = writeln!(out, "\n    #[cold]");
            let _ = writeln!(out, "    #[inline(never)]");
            let _ = writeln!(
                out,
                "    fn __encode_unknown_ext_cold(writer: &mut BitWriter<'_>, index: u64, raw: &[u8]) -> Result<(), CodecError> {{"
            );
            let _ = writeln!(out, "        encode_bool(writer, true)?;");
            let _ = writeln!(out, "        encode_normally_small_nonneg_int(writer, index)?;");
            let _ = writeln!(out, "        encode_open_type_raw(writer, raw)");
            let _ = writeln!(out, "    }}");
        } else {
            let _ = writeln!(out, "\n    #[cold]");
            let _ = writeln!(out, "    #[inline(never)]");
            let _ = writeln!(
                out,
                "    fn __encode_ext_cold(&self, writer: &mut BitWriter<'_>, predictor: &mut OpenTypeLenPredictor) -> Result<(), CodecError> {{"
            );
            let _ = writeln!(out, "        let _ = (&writer, &predictor);");
            let _ = writeln!(out, "        match self {{");
            emit_choice_ext_encode_arms(out, ctx, tid, "            ");
            if root_cnt > 0 {
                let _ = writeln!(out, "            _ => Err(CodecError::InvalidChoiceIndex),");
            }
            let _ = writeln!(out, "        }}");
            let _ = writeln!(out, "    }}");
        }
    }

    if !ctx.emit_choice_pdu_tail(out, tid, export_pub, has_lt, vis) && export_pub {
        emit_pdu_convenience_methods(out, has_lt, true, rule);
    }
    let _ = writeln!(out, "}}\n");
}
