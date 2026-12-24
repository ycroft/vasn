//! Mandatory Phase 3 post-lowering invariant validator (`verify_lowered`).
//!
//! Runs automatically at the exit of [`crate::codegen::lower::lower_codec`] to prove that every
//! table index, slice range, runtime IR descriptor reference, and custom callback index in
//! [`LoweredCodec`] is strictly in bounds before Phase 4 renders a single line of target code.

use crate::codegen::decide::{ChoicePlan, CodecDecisions, ExecTier, StructBodyPlan};
use crate::codegen::lower::LoweredCodec;
use crate::codegen::lower::custom_ops::CustomDecodeOp;
use crate::codegen::lower::table_image::FieldStorageOp;
use crate::codegen::lower::unrolled_plan::{EmittedImplKind, FlatTableKind};
use crate::codegen::model::{DataModel, LogicalType};
use crate::codegen::profile::{CodegenError, CodegenRule};

fn check_range(name: &str, start: u32, count: usize, total: usize) -> Result<(), CodegenError> {
    let end = (start as usize).checked_add(count).ok_or_else(|| {
        CodegenError::InvalidIr(format!(
            "Phase 3 invariant violated: `{name}` range overflow ({start} + {count})"
        ))
    })?;
    if end > total {
        return Err(CodegenError::InvalidIr(format!(
            "Phase 3 invariant violated: `{name}` range {start}..{end} exceeds pool len {total}"
        )));
    }
    Ok(())
}

fn check_index(name: &str, idx: usize, total: usize) -> Result<(), CodegenError> {
    if idx >= total {
        return Err(CodegenError::InvalidIr(format!(
            "Phase 3 invariant violated: `{name}` index {idx} out of bounds (len {total})"
        )));
    }
    Ok(())
}

/// Mechanically verifies every index, slice range, and tier mapping in `lowered`.
pub fn verify_lowered(
    model: &DataModel,
    decisions: &CodecDecisions,
    lowered: &LoweredCodec,
) -> Result<(), CodegenError> {
    let img = &lowered.table_image;

    // 0. Strict APER / UPER runtime IR rule exclusivity.
    let rt_type_len = match lowered.rule {
        CodegenRule::Aper => {
            if !lowered.runtime_ir.uper_types.is_empty() {
                return Err(CodegenError::InvalidIr(
                    "Phase 3 invariant violated: APER RuntimeIrTables contains UPER type entries"
                        .into(),
                ));
            }
            lowered.runtime_ir.aper_types.len()
        }
        CodegenRule::Uper => {
            if !lowered.runtime_ir.aper_types.is_empty() {
                return Err(CodegenError::InvalidIr(
                    "Phase 3 invariant violated: UPER RuntimeIrTables contains APER type entries"
                        .into(),
                ));
            }
            lowered.runtime_ir.uper_types.len()
        }
    };

    // 1. Every TableVm Struct / Choice and APER Flat* nominal must appear in its index map.
    for (tid, ltype) in model.active_types() {
        match decisions.tier_of(tid) {
            ExecTier::TableVm => match ltype {
                LogicalType::Struct(_) if !img.struct_indices.contains_key(&tid) => {
                    return Err(CodegenError::InvalidIr(format!(
                        "Phase 3 invariant violated: TableVm Struct TypeId({}) missing from struct_indices",
                        tid.as_u32()
                    )));
                }
                LogicalType::Choice(_) if !img.choice_indices.contains_key(&tid) => {
                    return Err(CodegenError::InvalidIr(format!(
                        "Phase 3 invariant violated: TableVm Choice TypeId({}) missing from choice_indices",
                        tid.as_u32()
                    )));
                }
                LogicalType::FlatIeContainer(_)
                    if !img.flat_container_indices.contains_key(&tid) =>
                {
                    return Err(CodegenError::InvalidIr(format!(
                        "Phase 3 invariant violated: TableVm FlatContainer TypeId({}) missing from flat_container_indices",
                        tid.as_u32()
                    )));
                }
                LogicalType::FlatChoiceExt(_)
                    if !img.flat_choice_ext_indices.contains_key(&tid) =>
                {
                    return Err(CodegenError::InvalidIr(format!(
                        "Phase 3 invariant violated: TableVm FlatChoiceExt TypeId({}) missing from flat_choice_ext_indices",
                        tid.as_u32()
                    )));
                }
                LogicalType::FlatPduEnvelope(_)
                    if !img.flat_pdu_env_indices.contains_key(&tid) =>
                {
                    return Err(CodegenError::InvalidIr(format!(
                        "Phase 3 invariant violated: TableVm FlatPduEnvelope TypeId({}) missing from flat_pdu_env_indices",
                        tid.as_u32()
                    )));
                }
                _ => {}
            },
            ExecTier::ColdGen | ExecTier::Unrolled => {}
        }
    }

    // 2. Verify all FieldStorageOp indices in `TableImage::fields`.
    for (i, field) in img.fields.iter().enumerate() {
        match field.op {
            FieldStorageOp::DirectIrInt { rt_tid, .. }
            | FieldStorageOp::DirectIrFixedBitsU128 { rt_tid, .. }
            | FieldStorageOp::DirectIrBitSlice { rt_tid }
            | FieldStorageOp::DirectIrOctetSlice { rt_tid }
            | FieldStorageOp::DirectIrStrSlice { rt_tid } => {
                check_index(&format!("fields[{i}].rt_tid"), rt_tid.index(), rt_type_len)?;
            }
            FieldStorageOp::NestedSeq { struct_idx } => {
                check_index(
                    &format!("fields[{i}].struct_idx"),
                    struct_idx as usize,
                    img.structs.len(),
                )?;
            }
            FieldStorageOp::Choice { choice_idx } => {
                check_index(
                    &format!("fields[{i}].choice_idx"),
                    choice_idx as usize,
                    img.choices.len(),
                )?;
            }
            FieldStorageOp::SeqOfTableStruct { desc_idx } => {
                check_index(
                    &format!("fields[{i}].seq_of_desc"),
                    usize::from(desc_idx),
                    img.seq_of_tables.len(),
                )?;
            }
            FieldStorageOp::BatchConstrainedInt { desc_idx } => {
                check_index(
                    &format!("fields[{i}].batch_int_desc"),
                    usize::from(desc_idx),
                    img.batch_ints.len(),
                )?;
            }
            FieldStorageOp::BitWindowRun { run_idx } => {
                check_index(
                    &format!("fields[{i}].bit_window_run"),
                    run_idx as usize,
                    img.bit_window_runs.len(),
                )?;
            }
            FieldStorageOp::KeyedOpenType { ioc_idx } => {
                check_index(
                    &format!("fields[{i}].ioc_idx"),
                    usize::from(ioc_idx),
                    img.ioc_tables.len(),
                )?;
            }
            FieldStorageOp::FlatIeContainer { container_idx } => {
                check_index(
                    &format!("fields[{i}].flat_container"),
                    container_idx as usize,
                    img.flat_containers.len(),
                )?;
            }
            FieldStorageOp::FlatChoiceWithExt { choice_idx } => {
                check_index(
                    &format!("fields[{i}].flat_choice_ext"),
                    choice_idx as usize,
                    img.flat_choice_exts.len(),
                )?;
            }
            FieldStorageOp::FlatPduEnvelope { env_idx } => {
                check_index(
                    &format!("fields[{i}].flat_pdu_env"),
                    env_idx as usize,
                    img.flat_pdu_envs.len(),
                )?;
            }
            FieldStorageOp::Custom { cb_idx } => {
                check_index(
                    &format!("fields[{i}].custom_cb"),
                    usize::from(cb_idx),
                    lowered.custom_ops.entries.len(),
                )?;
            }
            _ => {}
        }
    }

    // 3. Verify all slice ranges across structs, extensions, choices, IOCs, bit windows, and flat tables.
    for (i, s) in img.structs.iter().enumerate() {
        check_range(
            &format!("structs[{i}].fields"),
            s.fields_start,
            s.field_count as usize,
            img.fields.len(),
        )?;
        if lowered.rule == CodegenRule::Aper {
            check_index(
                &format!("structs[{i}].runtime_tid"),
                s.runtime_tid.index(),
                rt_type_len,
            )?;
        }
        if let Some(ext_idx) = s.ext_desc_idx {
            check_index(
                &format!("structs[{i}].ext_desc_idx"),
                ext_idx as usize,
                img.struct_exts.len(),
            )?;
        }
    }
    for (i, se) in img.struct_exts.iter().enumerate() {
        check_range(
            &format!("struct_exts[{i}].items"),
            se.items_start,
            usize::from(se.item_count),
            img.ext_items.len(),
        )?;
    }
    for (i, ei) in img.ext_items.iter().enumerate() {
        check_range(
            &format!("ext_items[{i}].fields"),
            ei.fields_start,
            usize::from(ei.field_count),
            img.fields.len(),
        )?;
    }
    for (i, c) in img.choices.iter().enumerate() {
        let total = usize::from(c.root_count) + usize::from(c.ext_count);
        check_range(
            &format!("choices[{i}].variants"),
            c.variants_start,
            total,
            img.fields.len(),
        )?;
    }
    for (i, ioc) in img.ioc_tables.iter().enumerate() {
        check_range(
            &format!("ioc_tables[{i}].variants"),
            ioc.variants_start,
            usize::from(ioc.entry_count),
            img.fields.len(),
        )?;
        if ioc.keys_i64 {
            check_range(
                &format!("ioc_tables[{i}].keys_i64"),
                ioc.keys_start,
                usize::from(ioc.entry_count),
                img.ioc_keys_i64.len(),
            )?;
        } else {
            check_range(
                &format!("ioc_tables[{i}].keys_u16"),
                ioc.keys_start,
                usize::from(ioc.entry_count),
                img.ioc_keys_u16.len(),
            )?;
        }
    }
    for (i, run) in img.bit_window_runs.iter().enumerate() {
        check_range(
            &format!("bit_window_runs[{i}].slots"),
            run.slots_start,
            usize::from(run.slot_count),
            img.bit_window_slots.len(),
        )?;
    }
    for (i, so) in img.seq_of_tables.iter().enumerate() {
        let target_len = if (so.flags & (1 << 3)) != 0 {
            img.flat_single_ies.len()
        } else if (so.flags & (1 << 2)) != 0 {
            img.choices.len()
        } else {
            img.structs.len()
        };
        check_index(
            &format!("seq_of_tables[{i}].elem_struct_idx"),
            usize::from(so.elem_struct_idx),
            target_len,
        )?;
    }
    for (i, single) in img.flat_single_ies.iter().enumerate() {
        check_index(
            &format!("flat_single_ies[{i}].field_idx"),
            single.field_idx as usize,
            img.fields.len(),
        )?;
    }
    for (i, fc) in img.flat_containers.iter().enumerate() {
        let n = usize::from(fc.entry_count);
        check_range(
            &format!("flat_containers[{i}].fields"),
            fc.fields_start,
            n,
            img.fields.len(),
        )?;
        check_range(
            &format!("flat_containers[{i}].items"),
            fc.items_start,
            n,
            img.flat_ie_items.len(),
        )?;
        if fc.has_sorted_index {
            check_range(
                &format!("flat_containers[{i}].sorted_keys"),
                fc.sorted_keys_start,
                n,
                img.ioc_keys_u16.len(),
            )?;
            check_range(
                &format!("flat_containers[{i}].sorted_remap"),
                fc.remap_start,
                n,
                img.flat_sorted_remap.len(),
            )?;
        }
    }
    for (i, fch) in img.flat_choice_exts.iter().enumerate() {
        let regular_cnt = usize::from(fch.wire_root_count).saturating_sub(1);
        let total = regular_cnt + usize::from(fch.ext_ie_count);
        check_range(
            &format!("flat_choice_exts[{i}].variants"),
            fch.variants_start,
            total,
            img.fields.len(),
        )?;
        check_range(
            &format!("flat_choice_exts[{i}].ext_items"),
            fch.ext_items_start,
            usize::from(fch.ext_ie_count),
            img.flat_ie_items.len(),
        )?;
    }
    for (i, fpe) in img.flat_pdu_envs.iter().enumerate() {
        let n = usize::from(fpe.entry_count);
        check_range(
            &format!("flat_pdu_envs[{i}].variants"),
            fpe.variants_start,
            n,
            img.fields.len(),
        )?;
        check_range(
            &format!("flat_pdu_envs[{i}].items"),
            fpe.items_start,
            n,
            img.flat_ie_items.len(),
        )?;
        if fpe.has_sorted_keys {
            check_range(
                &format!("flat_pdu_envs[{i}].keys"),
                fpe.keys_start,
                n,
                img.ioc_keys_u16.len(),
            )?;
        }
    }

    // 4. Verify all recursive indices in `CustomOpTable`.
    let custom_len = lowered.custom_ops.entries.len();
    for (i, entry) in lowered.custom_ops.entries.iter().enumerate() {
        match entry.decode_op {
            CustomDecodeOp::BoxedTableStruct { struct_idx, .. }
            | CustomDecodeOp::TableStruct { struct_idx, .. }
            | CustomDecodeOp::SeqOfTableStructSlice { struct_idx, .. } => {
                check_index(
                    &format!("custom_ops[{i}].struct_idx"),
                    struct_idx as usize,
                    img.structs.len(),
                )?;
            }
            CustomDecodeOp::BoxedTableChoice { choice_idx, .. }
            | CustomDecodeOp::TableChoice { choice_idx, .. }
            | CustomDecodeOp::SeqOfTableChoiceSlice { choice_idx, .. } => {
                check_index(
                    &format!("custom_ops[{i}].choice_idx"),
                    choice_idx as usize,
                    img.choices.len(),
                )?;
            }
            CustomDecodeOp::BoxedCustom { inner_cb_idx, .. } => {
                check_index(
                    &format!("custom_ops[{i}].inner_cb_idx"),
                    usize::from(inner_cb_idx),
                    custom_len,
                )?;
            }
            CustomDecodeOp::SeqOfCustomSlice { elem_cb_idx, .. } => {
                check_index(
                    &format!("custom_ops[{i}].elem_cb_idx"),
                    usize::from(elem_cb_idx),
                    custom_len,
                )?;
            }
            CustomDecodeOp::SeqOfUnrolledNominalSlice { elem_concrete, .. } => {
                if img.struct_indices.contains_key(&elem_concrete)
                    || img.choice_indices.contains_key(&elem_concrete)
                    || img.flat_container_indices.contains_key(&elem_concrete)
                    || img.flat_pdu_env_indices.contains_key(&elem_concrete)
                {
                    return Err(CodegenError::InvalidIr(format!(
                        "Phase 3 invariant violated: custom_ops[{i}] SeqOfUnrolledNominalSlice targets TableVm TypeId({})",
                        elem_concrete.as_u32()
                    )));
                }
            }
            CustomDecodeOp::FlatIeContainer { container_idx, .. } => {
                check_index(
                    &format!("custom_ops[{i}].flat_container"),
                    container_idx as usize,
                    img.flat_containers.len(),
                )?;
            }
            CustomDecodeOp::FlatChoiceExt { choice_idx, .. } => {
                check_index(
                    &format!("custom_ops[{i}].flat_choice_ext"),
                    choice_idx as usize,
                    img.flat_choice_exts.len(),
                )?;
            }
            CustomDecodeOp::FlatPduEnvelope { env_idx, .. } => {
                check_index(
                    &format!("custom_ops[{i}].flat_pdu_env"),
                    env_idx as usize,
                    img.flat_pdu_envs.len(),
                )?;
            }
            CustomDecodeOp::OutlinedHelper { helper_id, .. } => {
                check_index(
                    &format!("custom_ops[{i}].helper_id"),
                    helper_id,
                    lowered.custom_ops.outlined_helpers.len(),
                )?;
            }
            _ => {}
        }
    }

    // 9. Verify table indices and Phase 2 alignment referenced by `emitted_impls`.
    for (i, imp) in lowered.emitted_impls.iter().enumerate() {
        match imp.kind {
            EmittedImplKind::StructTableVm { struct_idx } => {
                check_index(
                    &format!("emitted_impls[{i}].struct_idx"),
                    struct_idx as usize,
                    img.structs.len(),
                )?;
            }
            EmittedImplKind::StructCodegen => {
                let is_codegen = decisions
                    .decision(imp.tid)
                    .and_then(|d| d.struct_plan())
                    .is_some_and(|sp| matches!(sp.body, StructBodyPlan::Codegen { .. }));
                if !is_codegen {
                    return Err(CodegenError::InvalidIr(format!(
                        "Phase 3 invariant violated: emitted_impls[{i}] StructCodegen TypeId({}) lacks StructBodyPlan::Codegen",
                        imp.tid.as_u32()
                    )));
                }
            }
            EmittedImplKind::ChoiceTableVm { choice_idx } => {
                check_index(
                    &format!("emitted_impls[{i}].choice_idx"),
                    choice_idx as usize,
                    img.choices.len(),
                )?;
            }
            EmittedImplKind::ChoiceCodegen => {
                let is_codegen = decisions
                    .decision(imp.tid)
                    .and_then(|d| d.choice_plan())
                    .is_some_and(|cp| matches!(cp, ChoicePlan::Codegen { .. }));
                if !is_codegen {
                    return Err(CodegenError::InvalidIr(format!(
                        "Phase 3 invariant violated: emitted_impls[{i}] ChoiceCodegen TypeId({}) lacks ChoicePlan::Codegen",
                        imp.tid.as_u32()
                    )));
                }
            }
            EmittedImplKind::FlatTable(kind) => match kind {
                FlatTableKind::Container(idx) => {
                    check_index(
                        &format!("emitted_impls[{i}].flat_container"),
                        idx as usize,
                        img.flat_containers.len(),
                    )?;
                }
                FlatTableKind::ChoiceExt(idx) => {
                    check_index(
                        &format!("emitted_impls[{i}].flat_choice_ext"),
                        idx as usize,
                        img.flat_choice_exts.len(),
                    )?;
                }
                FlatTableKind::PduEnvelope(idx) => {
                    check_index(
                        &format!("emitted_impls[{i}].flat_pdu_env"),
                        idx as usize,
                        img.flat_pdu_envs.len(),
                    )?;
                }
            },
            EmittedImplKind::FlatIeContainerCodegen => {
                if decisions.tier_of(imp.tid) != ExecTier::Unrolled
                    || img.flat_container_indices.contains_key(&imp.tid)
                {
                    return Err(CodegenError::InvalidIr(format!(
                        "Phase 3 invariant violated: emitted_impls[{i}] FlatIeContainerCodegen TypeId({}) must be Unrolled and absent from TableImage",
                        imp.tid.as_u32()
                    )));
                }
            }
            EmittedImplKind::FlatPduEnvelopeCodegen => {
                if decisions.tier_of(imp.tid) != ExecTier::Unrolled
                    || img.flat_pdu_env_indices.contains_key(&imp.tid)
                {
                    return Err(CodegenError::InvalidIr(format!(
                        "Phase 3 invariant violated: emitted_impls[{i}] FlatPduEnvelopeCodegen TypeId({}) must be Unrolled and absent from TableImage",
                        imp.tid.as_u32()
                    )));
                }
            }
            EmittedImplKind::Enum | EmittedImplKind::KeyedOpenType => {}
        }
    }

    Ok(())
}
