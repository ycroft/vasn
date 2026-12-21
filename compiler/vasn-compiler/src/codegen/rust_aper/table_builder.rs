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
use super::seq::*;
use super::table_classify::*;

pub(super) fn build_aper_table_schema(ctx: &mut AperEmitCtx<'_, '_, '_>) -> String {
    let mut out = String::new();
    let mut field_entries: Vec<String> = Vec::new();
    let mut struct_entries: Vec<String> = Vec::new();
    let mut struct_ext_entries: Vec<String> = Vec::new();
    let mut ext_item_entries: Vec<String> = Vec::new();
    let mut choice_entries: Vec<String> = Vec::new();
    let mut ioc_table_entries: Vec<String> = Vec::new();
    let mut ioc_keys_u16: Vec<u16> = Vec::new();
    let mut ioc_keys_i64: Vec<i64> = Vec::new();
    let mut flat_container_entries: Vec<String> = Vec::new();
    let mut flat_ie_items: Vec<String> = Vec::new();
    let mut flat_sorted_remap: Vec<u8> = Vec::new();
    let mut flat_single_ie_entries: Vec<String> = Vec::new();
    let mut flat_choice_ext_entries: Vec<String> = Vec::new();
    let mut flat_pdu_env_entries: Vec<String> = Vec::new();
    let mut struct_static_types: Vec<String> = Vec::new();
    let mut choice_static_types: Vec<String> = Vec::new();
    let mut ioc_assert_items: Vec<(String, String, String)> = Vec::new();
    let mut flat_single_assert_types: Vec<String> = Vec::new();
    let mut flat_container_asserts: Vec<(String, bool)> = Vec::new();
    let mut flat_enum_assert_types: Vec<String> = Vec::new();

    // Pass A: Emit root fields for all Table-mode structs (contiguous slice per struct).
    let mut struct_meta: Vec<(TypeId, TypeId, String, u32, u32)> = Vec::new();
    let table_structs = ctx.table_structs.clone();
    for tid in table_structs {
        let desc = ctx.tables.aper_types[tid.index()];
        let runtime_struct_tid = ctx.register_runtime_aper_type(tid);
        let sname_static = rust_type_expr(ctx.tables, ctx.plan, ctx.names, tid, false, "'static");
        struct_static_types.push(sname_static.clone());
        let fields_start = field_entries.len() as u32;
        let root_cnt = usize::from(desc.payload_count);
        let orig_member_start = desc.payload_start as usize;
        let field_names = ctx.names.field_names[&tid].clone();

        let mut offset = 0usize;
        while offset < root_cnt {
            // Try fusing >= 2 consecutive mandatory unaligned scalars (<= 64b) into ONE BitWindowRun!
            let mut run_slots = Vec::new();
            let mut total_bits = 0u32;
            let mut j = offset;
            while j < root_cnt {
                let m = ctx.tables.members[orig_member_start + j];
                if m.has_preamble_bit()
                    || ctx.plan.is_boxed(tid, BoxEdge::Member(j))
                    || ctx.plan.is_arena_ref_member(tid, j)
                {
                    break;
                }
                let Some(slot_info) = classify_aper_bit_window_slot(ctx, m.type_id) else {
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
                let run_idx = ctx.bit_window_runs.len() as u32;
                ctx.bit_window_runs.push(format!(
                    "    BitWindowRunDesc {{ slots_start: {slots_start}, slot_count: {}, total_bits: {total_bits}, _pad: 0 }},",
                    run_slots.len()
                ));
                field_entries.push(format!(
                    "    FieldLayoutEntry {{ offset: 0, type_id: TypeId::INVALID, storage_kind: FieldStorageKind::BitWindowRun.as_u8(), is_optional: FieldOptionalKind::MANDATORY, opt_value_offset: 0, aux: {run_idx} }},",
                ));
                offset = j;
                continue;
            }

            let fname = &field_names[offset];
            let m = ctx.tables.members[orig_member_start + offset];
            let arena_ref = ctx.plan.is_arena_ref_member(tid, offset);
            let boxed = !arena_ref && ctx.plan.is_boxed(tid, BoxEdge::Member(offset));
            let is_opt = m.has_preamble_bit();

            let (sk_str, aux, type_id_expr) =
                resolve_aper_seq_member_tuple(ctx, tid, offset, m.type_id, boxed);

            let (opt_flag, opt_val_off) = if arena_ref {
                if is_opt {
                    ("FieldOptionalKind::OPT_ARENA_REF", "0".to_owned())
                } else {
                    ("FieldOptionalKind::MANDATORY_ARENA_REF", "0".to_owned())
                }
            } else if is_opt {
                let field_ty_static =
                    rust_type_expr(ctx.tables, ctx.plan, ctx.names, m.type_id, boxed, "'static");
                (
                    "FieldOptionalKind::OPTIONAL",
                    format!("AsnOpt::<{field_ty_static}>::VALUE_OFFSET as u16"),
                )
            } else {
                ("FieldOptionalKind::MANDATORY", "0".to_owned())
            };

            field_entries.push(format!(
                "    FieldLayoutEntry {{ offset: core::mem::offset_of!({sname_static}, {fname}) as u32, type_id: {type_id_expr}, storage_kind: {sk_str}.as_u8(), is_optional: {opt_flag}, opt_value_offset: {opt_val_off}, aux: {aux} }},",
            ));
            offset += 1;
        }

        let emitted_field_count = (field_entries.len() as u32) - fields_start;
        struct_meta.push((
            tid,
            runtime_struct_tid,
            sname_static,
            fields_start,
            emitted_field_count,
        ));
    }

    // Pass B: Emit known extensions (`StructExtDesc` + `ExtItemDesc` + extension `FieldLayoutEntry`s)
    // and finalize `APER_STRUCT_LAYOUTS`.
    for (tid, runtime_struct_tid, sname_static, fields_start, emitted_field_count) in struct_meta {
        let desc = ctx.tables.aper_types[tid.index()];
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
                        let arena_ref = ctx.plan.is_arena_ref_member(tid, mo);
                        let boxed = !arena_ref && ctx.plan.is_boxed(tid, BoxEdge::Member(mo));
                        let (sk_str, aux, type_id_expr) =
                            resolve_aper_seq_member_tuple(ctx, tid, mo, m.type_id, boxed);
                        let (opt_flag, opt_val_off) = if arena_ref {
                            ("FieldOptionalKind::OPT_ARENA_REF", "0".to_owned())
                        } else {
                            let field_ty_static = rust_type_expr(
                                ctx.tables,
                                ctx.plan,
                                ctx.names,
                                m.type_id,
                                boxed,
                                "'static",
                            );
                            (
                                "FieldOptionalKind::OPTIONAL",
                                format!("AsnOpt::<{field_ty_static}>::VALUE_OFFSET as u16"),
                            )
                        };
                        field_entries.push(format!(
                            "    FieldLayoutEntry {{ offset: core::mem::offset_of!({sname_static}, {fname}) as u32, type_id: {type_id_expr}, storage_kind: {sk_str}.as_u8(), is_optional: {opt_flag}, opt_value_offset: {opt_val_off}, aux: {aux} }},",
                        ));
                        ext_item_entries.push(format!(
                            "    ExtItemDesc {{ fields_start: {item_fields_start}, field_count: 1, preamble_bits: 0, flags: ExtItemFlags::NONE }},",
                        ));
                    }
                    SeqExtItem::Group {
                        member_offsets,
                        preamble_bits,
                        ..
                    } => {
                        for &mo in member_offsets {
                            let m = ctx.tables.members[orig_member_start + mo];
                            let fname = &field_names[mo];
                            let arena_ref = ctx.plan.is_arena_ref_member(tid, mo);
                            let boxed = !arena_ref && ctx.plan.is_boxed(tid, BoxEdge::Member(mo));
                            let (sk_str, aux, type_id_expr) =
                                resolve_aper_seq_member_tuple(ctx, tid, mo, m.type_id, boxed);
                            let (opt_kind, opt_val_off) = if arena_ref {
                                ("FieldOptionalKind::OPT_ARENA_REF", "0".to_owned())
                            } else {
                                let field_ty_static = rust_type_expr(
                                    ctx.tables,
                                    ctx.plan,
                                    ctx.names,
                                    m.type_id,
                                    boxed,
                                    "'static",
                                );
                                let kind = if m.has_preamble_bit() {
                                    "FieldOptionalKind::OPTIONAL"
                                } else {
                                    "FieldOptionalKind::EXT_GROUP_MANDATORY"
                                };
                                (
                                    kind,
                                    format!("AsnOpt::<{field_ty_static}>::VALUE_OFFSET as u16"),
                                )
                            };
                            field_entries.push(format!(
                                "    FieldLayoutEntry {{ offset: core::mem::offset_of!({sname_static}, {fname}) as u32, type_id: {type_id_expr}, storage_kind: {sk_str}.as_u8(), is_optional: {opt_kind}, opt_value_offset: {opt_val_off}, aux: {aux} }},",
                            ));
                        }
                        ext_item_entries.push(format!(
                            "    ExtItemDesc {{ fields_start: {item_fields_start}, field_count: {}, preamble_bits: {}, flags: ExtItemFlags::IS_GROUP }},",
                            member_offsets.len(),
                            preamble_bits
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

        struct_entries.push(format!(
            "    StructLayout {{ type_id: TypeId::new({}), fields_start: {fields_start}, field_count: {emitted_field_count}, struct_align: core::mem::align_of::<{sname_static}>() as u16, struct_size: core::mem::size_of::<{sname_static}>() as u32, ext_desc_idx: {ext_desc_expr}, _pad: 0 }},",
            runtime_struct_tid.as_u32()
        ));
    }

    // Pass C: Emit Table-mode `CHOICE` (`#[repr(C, u16)]`) descriptors & variant `FieldLayoutEntry`s.
    let table_choices = ctx.table_choices.clone();
    for tid in table_choices {
        let desc = ctx.tables.aper_types[tid.index()];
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
                    "    FieldLayoutEntry { offset: 0, type_id: TypeId::INVALID, storage_kind: FieldStorageKind::Null.as_u8(), is_optional: FieldOptionalKind::MANDATORY, opt_value_offset: 0, aux: 0 },".to_owned(),
                );
            } else {
                let (sk_str, aux, type_id_expr) = resolve_aper_field_tuple(ctx, m.type_id, boxed);
                // RFC 2195: every payload of `#[repr(C, u16)]` sits at `align_of::<Choice>()`.
                field_entries.push(format!(
                    "    FieldLayoutEntry {{ offset: core::mem::align_of::<{cname_static}>() as u32, type_id: {type_id_expr}, storage_kind: {sk_str}.as_u8(), is_optional: FieldOptionalKind::MANDATORY, opt_value_offset: 0, aux: {aux} }},",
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
        let parent_desc = ctx.tables.aper_types[pending.parent_tid.index()];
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
                    "    FieldLayoutEntry { offset: 0, type_id: TypeId::INVALID, storage_kind: FieldStorageKind::Null.as_u8(), is_optional: FieldOptionalKind::MANDATORY, opt_value_offset: 0, aux: 0 },".to_owned(),
                );
            } else {
                let (sk_str, aux, type_id_expr) =
                    resolve_aper_field_tuple(ctx, target_tid, boxed);
                // RFC 2195: every payload of `#[repr(C, u16)]` sits at `align_of::<OpenTypeEnum>()`.
                field_entries.push(format!(
                    "    FieldLayoutEntry {{ offset: core::mem::align_of::<{ot_static}>() as u32, type_id: {type_id_expr}, storage_kind: {sk_str}.as_u8(), is_optional: FieldOptionalKind::MANDATORY, opt_value_offset: 0, aux: {aux} }},",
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

    // Pass E: Emit L1 flattened `SEQUENCE OF ProtocolIE-SingleContainer` (`FlatSingleIeDesc`).
    let flat_single_ies = ctx.flat_single_ies.clone();
    for tid in flat_single_ies {
        let Some(single) = ctx
            .plan
            .flat_ie
            .as_ref()
            .and_then(|fp| fp.single_ie_lists.get(&tid))
            .cloned()
        else {
            continue;
        };
        let inner_static =
            rust_type_expr(ctx.tables, ctx.plan, ctx.names, single.inner_tid, false, "'static");
        flat_single_assert_types.push(inner_static.clone());
        let field_idx = field_entries.len() as u32;
        let (sk_str, aux, type_id_expr) = resolve_aper_field_tuple(ctx, single.inner_tid, false);
        field_entries.push(format!(
            "    FieldLayoutEntry {{ offset: 0, type_id: {type_id_expr}, storage_kind: {sk_str}.as_u8(), is_optional: FieldOptionalKind::MANDATORY, opt_value_offset: 0, aux: {aux} }},",
        ));
        let sflags = if single.key_u8 {
            "FlatSingleIeFlags::KEY_U8"
        } else {
            "FlatSingleIeFlags::NONE"
        };
        flat_single_ie_entries.push(format!(
            "    FlatSingleIeDesc {{ field_idx: {field_idx}, ie_id: {}, elem_size: core::mem::size_of::<{inner_static}>() as u16, criticality: {}, elem_align: core::mem::align_of::<{inner_static}>() as u8, flags: {sflags}, _pad: 0 }},",
            single.ie_id, single.criticality
        ));
    }

    // Pass F: Emit L2 `ProtocolIE-Container` and L3 non-empty `ProtocolExtensionContainer`
    // (`FlatIeContainerLayout` + `FlatIeItemMeta` + optional sorted remap for `entry_count > 8`).
    let flat_containers = ctx.flat_containers.clone();
    for tid in flat_containers {
        let Some(c) = ctx
            .plan
            .flat_ie
            .as_ref()
            .and_then(|fp| fp.containers.get(&tid))
            .cloned()
        else {
            continue;
        };
        let sname_static = rust_type_expr(ctx.tables, ctx.plan, ctx.names, tid, false, "'static");
        flat_container_asserts.push((sname_static.clone(), c.extensible));
        let field_names = ctx.names.flat_container_fields[&tid].clone();
        let fields_start = field_entries.len() as u32;
        let items_start = flat_ie_items.len() as u32;
        let mut mandatory_mask: u64 = 0;

        for (idx, (entry, fname)) in c.entries.iter().zip(field_names.iter()).enumerate() {
            if entry.is_mandatory {
                mandatory_mask |= 1u64 << idx;
            }
            let (sk_str, aux, type_id_expr) =
                resolve_aper_field_tuple(ctx, entry.target_tid, false);
            let (opt_flag, opt_val_off) = match (entry.is_mandatory, entry.use_arena_ref) {
                (true, false) => ("FieldOptionalKind::MANDATORY", "0".to_owned()),
                (true, true) => ("FieldOptionalKind::MANDATORY_ARENA_REF", "0".to_owned()),
                (false, true) => ("FieldOptionalKind::OPT_ARENA_REF", "0".to_owned()),
                (false, false) => {
                    let base_ty_static = rust_type_expr(
                        ctx.tables,
                        ctx.plan,
                        ctx.names,
                        entry.target_tid,
                        false,
                        "'static",
                    );
                    (
                        "FieldOptionalKind::OPTIONAL",
                        format!("AsnOpt::<{base_ty_static}>::VALUE_OFFSET as u16"),
                    )
                }
            };
            field_entries.push(format!(
                "    FieldLayoutEntry {{ offset: core::mem::offset_of!({sname_static}, {fname}) as u32, type_id: {type_id_expr}, storage_kind: {sk_str}.as_u8(), is_optional: {opt_flag}, opt_value_offset: {opt_val_off}, aux: {aux} }},",
            ));
            flat_ie_items.push(format!(
                "    FlatIeItemMeta {{ id: {}, criticality: {}, is_mandatory: {} }},",
                entry.id,
                entry.criticality,
                u8::from(entry.is_mandatory)
            ));
        }

        let has_sorted_index = c.entries.len() > 8;
        let (sorted_keys_start, remap_start) = if has_sorted_index {
            let mut pairs: Vec<(u16, u8)> = c
                .entries
                .iter()
                .enumerate()
                .map(|(i, e)| (e.id, i as u8))
                .collect();
            pairs.sort_unstable_by_key(|&(id, _)| id);
            let ks = ioc_keys_u16.len() as u32;
            let rs = flat_sorted_remap.len() as u32;
            for (id, decl_idx) in pairs {
                ioc_keys_u16.push(id);
                flat_sorted_remap.push(decl_idx);
            }
            (ks, rs)
        } else {
            (0, 0)
        };

        let mut cflags: Vec<&'static str> = Vec::new();
        if c.has_outer_seq_ext {
            cflags.push("FlatIeContainerFlags::HAS_OUTER_SEQ_EXT");
        }
        if c.extensible {
            cflags.push("FlatIeContainerFlags::EXTENSIBLE");
        }
        if c.is_ext_container {
            cflags.push("FlatIeContainerFlags::IS_EXT_CONTAINER");
        }
        if has_sorted_index {
            cflags.push("FlatIeContainerFlags::HAS_SORTED_INDEX");
        }
        let cflags_expr = if cflags.is_empty() {
            "FlatIeContainerFlags::NONE".to_owned()
        } else {
            cflags.join(" | ")
        };
        let unknown_off_expr = if c.extensible {
            format!("core::mem::offset_of!({sname_static}, unknown_ies) as u16")
        } else {
            "0".to_owned()
        };
        flat_container_entries.push(format!(
            "    FlatIeContainerLayout {{ mandatory_mask: {mandatory_mask:#x}u64, fields_start: {fields_start}, items_start: {items_start}, sorted_keys_start: {sorted_keys_start}, remap_start: {remap_start}, struct_size: core::mem::size_of::<{sname_static}>() as u16, unknown_offset: {unknown_off_expr}, struct_align: core::mem::align_of::<{sname_static}>() as u8, entry_count: {}, flags: {cflags_expr}, _pad: 0 }},",
            c.entries.len()
        ));
    }

    // Pass G: Emit L1 `CHOICE` with promoted `choice-Extensions` (`FlatChoiceExtLayout`).
    let flat_choice_exts = ctx.flat_choice_exts.clone();
    for tid in flat_choice_exts {
        let Some(ch) = ctx
            .plan
            .flat_ie
            .as_ref()
            .and_then(|fp| fp.choice_exts.get(&tid))
            .cloned()
        else {
            continue;
        };
        let desc = ctx.tables.aper_types[tid.index()];
        let start = desc.payload_start as usize;
        let cname_static = rust_type_expr(ctx.tables, ctx.plan, ctx.names, tid, false, "'static");
        flat_enum_assert_types.push(cname_static.clone());
        let variants_start = field_entries.len() as u32;
        let ext_items_start = flat_ie_items.len() as u32;

        for &off in &ch.regular_member_offsets {
            let m = ctx.tables.members[start + off];
            let boxed = ctx.plan.is_boxed(tid, BoxEdge::Member(off));
            let base_ty =
                rust_type_expr(ctx.tables, ctx.plan, ctx.names, m.type_id, false, "'static");
            if base_ty == "()" && !boxed {
                field_entries.push(
                    "    FieldLayoutEntry { offset: 0, type_id: TypeId::INVALID, storage_kind: FieldStorageKind::Null.as_u8(), is_optional: FieldOptionalKind::MANDATORY, opt_value_offset: 0, aux: 0 },".to_owned(),
                );
            } else {
                let (sk_str, aux, type_id_expr) = resolve_aper_field_tuple(ctx, m.type_id, false);
                let opt_flag = if boxed {
                    "FieldOptionalKind::MANDATORY_ARENA_REF"
                } else {
                    "FieldOptionalKind::MANDATORY"
                };
                field_entries.push(format!(
                    "    FieldLayoutEntry {{ offset: core::mem::align_of::<{cname_static}>() as u32, type_id: {type_id_expr}, storage_kind: {sk_str}.as_u8(), is_optional: {opt_flag}, opt_value_offset: 0, aux: {aux} }},",
                ));
            }
        }

        for entry in &ch.ext_entries {
            let base_ty = rust_type_expr(
                ctx.tables,
                ctx.plan,
                ctx.names,
                entry.target_tid,
                false,
                "'static",
            );
            if base_ty == "()" && !entry.use_arena_ref {
                field_entries.push(
                    "    FieldLayoutEntry { offset: 0, type_id: TypeId::INVALID, storage_kind: FieldStorageKind::Null.as_u8(), is_optional: FieldOptionalKind::MANDATORY, opt_value_offset: 0, aux: 0 },".to_owned(),
                );
            } else {
                let (sk_str, aux, type_id_expr) =
                    resolve_aper_field_tuple(ctx, entry.target_tid, false);
                let opt_flag = if entry.use_arena_ref {
                    "FieldOptionalKind::MANDATORY_ARENA_REF"
                } else {
                    "FieldOptionalKind::MANDATORY"
                };
                field_entries.push(format!(
                    "    FieldLayoutEntry {{ offset: core::mem::align_of::<{cname_static}>() as u32, type_id: {type_id_expr}, storage_kind: {sk_str}.as_u8(), is_optional: {opt_flag}, opt_value_offset: 0, aux: {aux} }},",
                ));
            }
            flat_ie_items.push(format!(
                "    FlatIeItemMeta {{ id: {}, criticality: {}, is_mandatory: 0 }},",
                entry.id, entry.criticality
            ));
        }

        let cflags_expr = if ctx.plan.is_recursive(tid) {
            "ChoiceLayoutFlags::IS_RECURSIVE"
        } else {
            "ChoiceLayoutFlags::NONE"
        };
        flat_choice_ext_entries.push(format!(
            "    FlatChoiceExtLayout {{ variants_start: {variants_start}, ext_items_start: {ext_items_start}, wire_root_count: {}, ext_alt_idx: {}, ext_ie_count: {}, choice_size: core::mem::size_of::<{cname_static}>() as u16, choice_align: core::mem::align_of::<{cname_static}>() as u8, flags: {cflags_expr}, _pad: 0 }},",
            ch.wire_root_count,
            ch.ext_alt_idx,
            ch.ext_entries.len()
        ));
    }

    // Pass H: Emit top-level PDU envelopes (`FlatPduEnvelopeLayout`).
    let flat_pdu_envs = ctx.flat_pdu_envs.clone();
    for tid in flat_pdu_envs {
        let Some(env) = ctx
            .plan
            .flat_ie
            .as_ref()
            .and_then(|fp| fp.pdu_envelopes.get(&tid))
            .cloned()
        else {
            continue;
        };
        let ename_static = rust_type_expr(ctx.tables, ctx.plan, ctx.names, tid, false, "'static");
        flat_enum_assert_types.push(ename_static.clone());
        let variants_start = field_entries.len() as u32;
        let items_start = flat_ie_items.len() as u32;
        let has_sorted_keys = env.entries.len() > 8;
        let keys_start = if has_sorted_keys {
            ioc_keys_u16.len() as u32
        } else {
            0
        };

        for entry in &env.entries {
            if has_sorted_keys {
                ioc_keys_u16.push(entry.id);
            }
            let base_ty = rust_type_expr(
                ctx.tables,
                ctx.plan,
                ctx.names,
                entry.target_tid,
                false,
                "'static",
            );
            if base_ty == "()" && !entry.use_arena_ref {
                field_entries.push(
                    "    FieldLayoutEntry { offset: 0, type_id: TypeId::INVALID, storage_kind: FieldStorageKind::Null.as_u8(), is_optional: FieldOptionalKind::MANDATORY, opt_value_offset: 0, aux: 0 },".to_owned(),
                );
            } else {
                let (sk_str, aux, type_id_expr) =
                    resolve_aper_field_tuple(ctx, entry.target_tid, false);
                let opt_flag = if entry.use_arena_ref {
                    "FieldOptionalKind::MANDATORY_ARENA_REF"
                } else {
                    "FieldOptionalKind::MANDATORY"
                };
                field_entries.push(format!(
                    "    FieldLayoutEntry {{ offset: core::mem::align_of::<{ename_static}>() as u32, type_id: {type_id_expr}, storage_kind: {sk_str}.as_u8(), is_optional: {opt_flag}, opt_value_offset: 0, aux: {aux} }},",
                ));
            }
            flat_ie_items.push(format!(
                "    FlatIeItemMeta {{ id: {}, criticality: {}, is_mandatory: 0 }},",
                entry.id, entry.criticality
            ));
        }

        let mut pflags: Vec<&'static str> = Vec::new();
        if env.key_u16 {
            pflags.push("FlatPduEnvelopeFlags::KEY_U16");
        }
        if has_sorted_keys {
            pflags.push("FlatPduEnvelopeFlags::HAS_SORTED_KEYS");
        }
        let pflags_expr = if pflags.is_empty() {
            "FlatPduEnvelopeFlags::NONE".to_owned()
        } else {
            pflags.join(" | ")
        };
        flat_pdu_env_entries.push(format!(
            "    FlatPduEnvelopeLayout {{ variants_start: {variants_start}, items_start: {items_start}, keys_start: {keys_start}, entry_count: {}, enum_size: core::mem::size_of::<{ename_static}>() as u16, enum_align: core::mem::align_of::<{ename_static}>() as u8, flags: {pflags_expr}, _pad: 0 }},",
            env.entries.len()
        ));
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

    if ctx.uses_table_slice_helper {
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

    if ctx.uses_choice_slice_helper {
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

    if ctx.uses_custom_slice_helper {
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

    if ctx.uses_boxed_table_helper {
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

    if ctx.uses_boxed_choice_helper {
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

    if ctx.uses_boxed_custom_helper {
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

    for helper in &ctx.outlined_decode_helpers {
        out.push_str(helper);
    }

    let (custom_meta_ref, custom_dec_opt, custom_enc_opt) = if !ctx.custom_entries.is_empty() {
        let _ = writeln!(out, "#[inline(never)]");
        let _ = writeln!(out, "#[allow(unused_variables)]");
        let _ = writeln!(
            out,
            "unsafe fn __aper_tbl_custom_decode<'a>(idx: u16, reader: &mut BitReader<'a>, arena: &mut BumpArena<'a>, dst: *mut u8) -> Result<(), CodecError> {{"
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
            "unsafe fn __aper_tbl_custom_encode(idx: u16, writer: &mut BitWriter<'_>, predictor: &mut OpenTypeLenPredictor, src: *const u8) -> Result<(), CodecError> {{"
        );
        let _ = writeln!(out, "    match idx {{");
        for (i, entry) in ctx.custom_entries.iter().enumerate() {
            if !entry.has_encode {
                continue;
            }
            let _ = writeln!(out, "        {i} => {{");
            let _ = writeln!(
                out,
                "            // SAFETY: Table-engine `AperTableSchema` validated alignment and initialization of `{}` at `src`.",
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
            "static APER_CUSTOM_META: [CustomCodecMeta; {}] = [",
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
            "&APER_CUSTOM_META",
            "Some(__aper_tbl_custom_decode)",
            "Some(__aper_tbl_custom_encode)",
        )
    } else {
        ("&[]", "None", "None")
    };

    let bw_slots_ref = if !ctx.bit_window_slots.is_empty() {
        let _ = writeln!(
            out,
            "static APER_BIT_WINDOW_SLOTS: [BitWindowSlot; {}] = [",
            ctx.bit_window_slots.len()
        );
        for line in &ctx.bit_window_slots {
            let _ = writeln!(out, "{line}");
        }
        let _ = writeln!(out, "];\n");
        "&APER_BIT_WINDOW_SLOTS"
    } else {
        "&[]"
    };

    let bw_runs_ref = if !ctx.bit_window_runs.is_empty() {
        let _ = writeln!(
            out,
            "static APER_BIT_WINDOW_RUNS: [BitWindowRunDesc; {}] = [",
            ctx.bit_window_runs.len()
        );
        for line in &ctx.bit_window_runs {
            let _ = writeln!(out, "{line}");
        }
        let _ = writeln!(out, "];\n");
        "&APER_BIT_WINDOW_RUNS"
    } else {
        "&[]"
    };

    let seq_of_ref = if !ctx.seq_of_tables.is_empty() {
        let _ = writeln!(
            out,
            "static APER_SEQ_OF_TABLES: [SeqOfTableDesc; {}] = [",
            ctx.seq_of_tables.len()
        );
        for line in &ctx.seq_of_tables {
            let _ = writeln!(out, "{line}");
        }
        let _ = writeln!(out, "];\n");
        "&APER_SEQ_OF_TABLES"
    } else {
        "&[]"
    };

    let struct_exts_ref = if !struct_ext_entries.is_empty() {
        let _ = writeln!(
            out,
            "static APER_STRUCT_EXTS: [StructExtDesc; {}] = [",
            struct_ext_entries.len()
        );
        for line in &struct_ext_entries {
            let _ = writeln!(out, "{line}");
        }
        let _ = writeln!(out, "];\n");
        "&APER_STRUCT_EXTS"
    } else {
        "&[]"
    };

    let ext_items_ref = if !ext_item_entries.is_empty() {
        let _ = writeln!(
            out,
            "static APER_EXT_ITEMS: [ExtItemDesc; {}] = [",
            ext_item_entries.len()
        );
        for line in &ext_item_entries {
            let _ = writeln!(out, "{line}");
        }
        let _ = writeln!(out, "];\n");
        "&APER_EXT_ITEMS"
    } else {
        "&[]"
    };

    let choices_ref = if !choice_entries.is_empty() {
        let _ = writeln!(
            out,
            "static APER_CHOICES: [ChoiceLayout; {}] = [",
            choice_entries.len()
        );
        for line in &choice_entries {
            let _ = writeln!(out, "{line}");
        }
        let _ = writeln!(out, "];\n");
        "&APER_CHOICES"
    } else {
        "&[]"
    };

    let ioc_keys_u16_ref = if !ioc_keys_u16.is_empty() {
        let _ = writeln!(
            out,
            "static APER_IOC_KEYS_U16: [u16; {}] = [",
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
        "&APER_IOC_KEYS_U16"
    } else {
        "&[]"
    };

    let ioc_keys_i64_ref = if !ioc_keys_i64.is_empty() {
        let _ = writeln!(
            out,
            "static APER_IOC_KEYS_I64: [i64; {}] = [",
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
        "&APER_IOC_KEYS_I64"
    } else {
        "&[]"
    };

    let ioc_tables_ref = if !ioc_table_entries.is_empty() {
        let _ = writeln!(
            out,
            "static APER_IOC_TABLES: [IocTableLayout; {}] = [",
            ioc_table_entries.len()
        );
        for line in &ioc_table_entries {
            let _ = writeln!(out, "{line}");
        }
        let _ = writeln!(out, "];\n");
        "&APER_IOC_TABLES"
    } else {
        "&[]"
    };

    let fields_ref = if !field_entries.is_empty() {
        let _ = writeln!(
            out,
            "static APER_FIELD_LAYOUTS: [FieldLayoutEntry; {}] = [",
            field_entries.len()
        );
        for line in &field_entries {
            let _ = writeln!(out, "{line}");
        }
        let _ = writeln!(out, "];\n");
        "&APER_FIELD_LAYOUTS"
    } else {
        "&[]"
    };

    let structs_ref = if !struct_entries.is_empty() {
        let _ = writeln!(
            out,
            "static APER_STRUCT_LAYOUTS: [StructLayout; {}] = [",
            struct_entries.len()
        );
        for line in &struct_entries {
            let _ = writeln!(out, "{line}");
        }
        let _ = writeln!(out, "];\n");
        "&APER_STRUCT_LAYOUTS"
    } else {
        "&[]"
    };

    let flat_containers_ref = if !flat_container_entries.is_empty() {
        let _ = writeln!(
            out,
            "static APER_FLAT_CONTAINERS: [FlatIeContainerLayout; {}] = [",
            flat_container_entries.len()
        );
        for line in &flat_container_entries {
            let _ = writeln!(out, "{line}");
        }
        let _ = writeln!(out, "];\n");
        "&APER_FLAT_CONTAINERS"
    } else {
        "&[]"
    };

    let flat_ie_items_ref = if !flat_ie_items.is_empty() {
        let _ = writeln!(
            out,
            "static APER_FLAT_IE_ITEMS: [FlatIeItemMeta; {}] = [",
            flat_ie_items.len()
        );
        for line in &flat_ie_items {
            let _ = writeln!(out, "{line}");
        }
        let _ = writeln!(out, "];\n");
        "&APER_FLAT_IE_ITEMS"
    } else {
        "&[]"
    };

    let flat_sorted_remap_ref = if !flat_sorted_remap.is_empty() {
        let _ = writeln!(
            out,
            "static APER_FLAT_SORTED_REMAP: [u8; {}] = [",
            flat_sorted_remap.len()
        );
        for chunk in flat_sorted_remap.chunks(24) {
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

    let flat_single_ies_ref = if !flat_single_ie_entries.is_empty() {
        let _ = writeln!(
            out,
            "static APER_FLAT_SINGLE_IES: [FlatSingleIeDesc; {}] = [",
            flat_single_ie_entries.len()
        );
        for line in &flat_single_ie_entries {
            let _ = writeln!(out, "{line}");
        }
        let _ = writeln!(out, "];\n");
        "&APER_FLAT_SINGLE_IES"
    } else {
        "&[]"
    };

    let flat_choices_ref = if !flat_choice_ext_entries.is_empty() {
        let _ = writeln!(
            out,
            "static APER_FLAT_CHOICES: [FlatChoiceExtLayout; {}] = [",
            flat_choice_ext_entries.len()
        );
        for line in &flat_choice_ext_entries {
            let _ = writeln!(out, "{line}");
        }
        let _ = writeln!(out, "];\n");
        "&APER_FLAT_CHOICES"
    } else {
        "&[]"
    };

    let flat_pdu_envs_ref = if !flat_pdu_env_entries.is_empty() {
        let _ = writeln!(
            out,
            "static APER_FLAT_PDU_ENVELOPES: [FlatPduEnvelopeLayout; {}] = [",
            flat_pdu_env_entries.len()
        );
        for line in &flat_pdu_env_entries {
            let _ = writeln!(out, "{line}");
        }
        let _ = writeln!(out, "];\n");
        "&APER_FLAT_PDU_ENVELOPES"
    } else {
        "&[]"
    };

    // Compile-time layout assertions proving `decode_{struct,choice,flat_*}_trusted` /
    // `encode_*_trusted` size, alignment, and key offset preconditions without any runtime checks.
    let _ = writeln!(out, "const _: () = {{");
    for sname in &struct_static_types {
        let _ = writeln!(
            out,
            "    assert!((core::mem::size_of::<{sname}>() as u64) <= u32::MAX as u64 && core::mem::align_of::<{sname}>().is_power_of_two() && core::mem::align_of::<{sname}>() <= u16::MAX as usize);"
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
    for inner_ty in &flat_single_assert_types {
        let _ = writeln!(
            out,
            "    assert!(core::mem::size_of::<{inner_ty}>() <= u16::MAX as usize && core::mem::align_of::<{inner_ty}>().is_power_of_two() && core::mem::align_of::<{inner_ty}>() <= u8::MAX as usize);"
        );
    }
    for (sname, extensible) in &flat_container_asserts {
        if *extensible {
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
    for ename in &flat_enum_assert_types {
        let _ = writeln!(
            out,
            "    assert!(core::mem::size_of::<{ename}>() <= u16::MAX as usize && core::mem::align_of::<{ename}>().is_power_of_two() && core::mem::align_of::<{ename}>() >= 8 && core::mem::align_of::<{ename}>() <= u8::MAX as usize);"
        );
    }
    for entry in &ctx.custom_entries {
        let _ = writeln!(
            out,
            "    assert!(core::mem::size_of::<{}>() <= u16::MAX as usize && core::mem::align_of::<{}>().is_power_of_two() && core::mem::align_of::<{}>() <= u16::MAX as usize);",
            entry.field_ty_static, entry.field_ty_static, entry.field_ty_static
        );
    }
    let _ = writeln!(out, "}};\n");

    let has_flat_tables = !flat_container_entries.is_empty()
        || !flat_ie_items.is_empty()
        || !flat_sorted_remap.is_empty()
        || !flat_single_ie_entries.is_empty()
        || !flat_choice_ext_entries.is_empty()
        || !flat_pdu_env_entries.is_empty();

    let _ = writeln!(
        out,
        "pub static APER_TABLE_SCHEMA: AperTableSchema<'static> = AperTableSchema {{"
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
    let _ = writeln!(out, "    struct_exts: {struct_exts_ref},");
    let _ = writeln!(out, "    ext_items: {ext_items_ref},");
    let _ = writeln!(out, "    choices: {choices_ref},");
    let _ = writeln!(out, "    ioc_tables: {ioc_tables_ref},");
    let _ = writeln!(out, "    ioc_keys_u16: {ioc_keys_u16_ref},");
    let _ = writeln!(out, "    ioc_keys_i64: {ioc_keys_i64_ref},");
    if has_flat_tables {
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
    out
}

// ---------------------------------------------------------------------------
// ENUMERATED Codec Emission
// ---------------------------------------------------------------------------

