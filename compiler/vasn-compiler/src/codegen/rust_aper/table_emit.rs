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
use crate::codegen::rust_common::rust_type_expr;
use crate::codegen::rust_common::table_emit::{
    APER_TABLE_TOKENS, emit_bit_window_runs_table, emit_bit_window_slots_table,
    emit_common_choice_and_ioc_assertions, emit_common_custom_meta_assertions,
    emit_ext_choice_ioc_tables, emit_seq_of_tables_table, emit_table_custom_dispatchers,
    emit_table_outlined_helpers, emit_table_raw_helpers, emit_table_section_banner,
    render_common_custom_decode_arm,
};

use super::AperEmitter;
use super::expr::aper_seq_of_len_decode_expr;

/// Renders the entire APER Table Engine section (`APER_TABLE_SCHEMA`, custom dispatchers,
/// helpers, static tables, and compile-time layout assertions).
pub(super) fn emit_aper_table_schema(out: &mut String, ctx: &AperEmitter<'_>) {
    let img = &ctx.lowered.table_image;
    let custom = &ctx.lowered.custom_ops;
    if img.is_empty() {
        return;
    }

    emit_table_section_banner(out, APER_TABLE_TOKENS);

    // 1. Shared raw slice / boxed decode helpers.
    emit_table_raw_helpers(out, custom, APER_TABLE_TOKENS);

    // 2. Outlined `FixedVec` decode helpers.
    emit_table_outlined_helpers(out, ctx, APER_TABLE_TOKENS);

    // 3. Index-dispatched custom codec matchers & `APER_CUSTOM_META`.
    let (custom_meta_ref, custom_dec_opt, custom_enc_opt) =
        emit_table_custom_dispatchers(out, ctx, APER_TABLE_TOKENS, |entry| {
            render_aper_custom_decode_arm(ctx, entry)
        });

    // 4. Static `.rodata` descriptor arrays (in exact schema section order).
    let bw_slots_ref = emit_bit_window_slots_table(out, ctx, APER_TABLE_TOKENS);
    let bw_runs_ref = emit_bit_window_runs_table(out, img, APER_TABLE_TOKENS);
    let seq_of_ref = emit_seq_of_tables_table(out, img, APER_TABLE_TOKENS);
    let (
        struct_exts_ref,
        ext_items_ref,
        choices_ref,
        ioc_keys_u16_ref,
        ioc_keys_i64_ref,
        ioc_tables_ref,
    ) = emit_ext_choice_ioc_tables(out, ctx, APER_TABLE_TOKENS);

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
    emit_common_choice_and_ioc_assertions(out, ctx);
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
    emit_common_custom_meta_assertions(out, ctx);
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
        CustomDecodeOp::SeqOfBatchBool { .. } | CustomDecodeOp::SeqOfBatchInt { .. } => {
            unreachable!("BatchBool / BatchInt custom arms are UPER-only")
        }
        _ => render_common_custom_decode_arm(ctx, entry, APER_TABLE_TOKENS, |seq_of_tid| {
            aper_seq_of_len_decode_expr(ctx, seq_of_tid, "reader")
        })
        .expect("all non-flat/non-batch CustomDecodeOp variants are handled by shared renderer"),
    }
}
