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
use crate::codegen::rust_common::rust_type_expr;
use crate::codegen::rust_common::table_emit::{
    UPER_TABLE_TOKENS, emit_bit_window_runs_table, emit_bit_window_slots_table,
    emit_common_choice_and_ioc_assertions, emit_common_custom_meta_assertions,
    emit_ext_choice_ioc_tables, emit_seq_of_tables_table, emit_table_custom_dispatchers,
    emit_table_outlined_helpers, emit_table_raw_helpers, emit_table_section_banner,
    render_common_custom_decode_arm,
};

use super::UperEmitter;
use super::expr::uper_seq_of_len_decode_expr;

/// Renders the entire UPER Table Engine section (`UPER_TABLE_SCHEMA`, custom dispatchers,
/// helpers, static tables, and compile-time layout assertions).
pub(super) fn emit_uper_table_schema(out: &mut String, ctx: &UperEmitter<'_>) {
    let img = &ctx.lowered.table_image;
    let custom = &ctx.lowered.custom_ops;
    if img.is_empty() {
        return;
    }

    emit_table_section_banner(out, UPER_TABLE_TOKENS);

    // 1. Shared raw slice / boxed decode helpers.
    emit_table_raw_helpers(out, custom, UPER_TABLE_TOKENS);

    // 2. Outlined `FixedVec` / `BatchStruct` decode helpers.
    emit_table_outlined_helpers(out, ctx, UPER_TABLE_TOKENS);

    // 3. Index-dispatched custom codec matchers & `UPER_CUSTOM_META`.
    let (custom_meta_ref, custom_dec_opt, custom_enc_opt) =
        emit_table_custom_dispatchers(out, ctx, UPER_TABLE_TOKENS, |entry| {
            render_uper_custom_decode_arm(ctx, entry)
        });

    // 4. Static `.rodata` descriptor arrays (in exact schema section order).
    let bw_slots_ref = emit_bit_window_slots_table(out, ctx, UPER_TABLE_TOKENS);
    let bw_runs_ref = emit_bit_window_runs_table(out, img, UPER_TABLE_TOKENS);
    let seq_of_ref = emit_seq_of_tables_table(out, img, UPER_TABLE_TOKENS);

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

    let (
        struct_exts_ref,
        ext_items_ref,
        choices_ref,
        ioc_keys_u16_ref,
        ioc_keys_i64_ref,
        ioc_tables_ref,
    ) = emit_ext_choice_ioc_tables(out, ctx, UPER_TABLE_TOKENS);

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
    emit_common_choice_and_ioc_assertions(out, ctx);
    emit_common_custom_meta_assertions(out, ctx);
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
        CustomDecodeOp::SeqOfUnrolledNominalSlice {
            seq_of_tid,
            elem_tid,
            elem_concrete,
        } => {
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
                let len_decode = uper_seq_of_len_decode_expr(ctx, *seq_of_tid, "reader");
                let elem_ty_a =
                    rust_type_expr(ctx.ir, ctx.model, ctx.names, *elem_tid, false, "'a");
                let elem_name = ctx.names.type_name(*elem_concrete);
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
            render_common_custom_decode_arm(ctx, entry, UPER_TABLE_TOKENS, |so_tid| {
                uper_seq_of_len_decode_expr(ctx, so_tid, "reader")
            })
            .expect("SeqOfUnrolledNominalSlice is handled by shared renderer")
        }
        CustomDecodeOp::FlatIeContainer { .. }
        | CustomDecodeOp::FlatChoiceExt { .. }
        | CustomDecodeOp::FlatPduEnvelope { .. } => {
            unreachable!("Flat-IE custom decode ops are APER-only")
        }
        _ => render_common_custom_decode_arm(ctx, entry, UPER_TABLE_TOKENS, |seq_of_tid| {
            uper_seq_of_len_decode_expr(ctx, seq_of_tid, "reader")
        })
        .expect("all non-flat/non-batch CustomDecodeOp variants are handled by shared renderer"),
    }
}
