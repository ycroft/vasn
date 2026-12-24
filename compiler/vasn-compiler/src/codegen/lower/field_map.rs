//! Unified APER & UPER Table VM field/layout lowering (`lower/field_map.rs`).
//!
//! Replaces both `rust_aper/{table_builder,table_classify}.rs` and
//! `rust_uper/{table_builder,table_classify}.rs` with one strongly typed pass over
//! `(&DataModel, &RuleIrView, &CodecDecisions)` that populates [`TableImage`], [`RuntimeIrBuilder`],
//! and [`CustomOpBuilder`] in deterministic pass order (A -> B -> C -> D -> [APER: E -> F -> G -> H]).

use std::collections::BTreeMap;

use vasn_ir::{NO_PAYLOAD, TypeId, TypeKind};

use crate::codegen::decide::{CodecDecisions, ExecTier, SeqOfDecision, TableBitWindowRun};
use crate::codegen::ir_view::{IntScalar, RuleIrView};
use crate::codegen::lower::custom_ops::{CustomOpBuilder, CustomOpCtx};
use crate::codegen::lower::runtime_ir::RuntimeIrBuilder;
use crate::codegen::lower::table_image::{
    FieldOptionalMode, FieldStorageOp, FieldTarget, LoweredBatchInt, LoweredBitWindowRun,
    LoweredBitWindowSlot, LoweredChoiceLayout, LoweredExtItem, LoweredFieldEntry,
    LoweredFlatChoiceExt, LoweredFlatContainer, LoweredFlatIeItem, LoweredFlatPduEnv,
    LoweredFlatSingleIe, LoweredIocTable, LoweredSeqOfTable, LoweredStructExt, LoweredStructLayout,
    TableImage,
};
use crate::codegen::model::{
    DataModel, EdgeStorage, ExtItemModel, FieldModel, LogicalType,
};
use crate::codegen::profile::CodegenRule;

struct PendingIoc {
    parent_tid: TypeId,
    key_member_offset: usize,
    ot_tid: TypeId,
}

type BatchIntDedupKey = (i32, i32, u32, u32, u8, u8, bool);

/// Stateful Phase 3 table image lowerer.
struct TableLowerer<'a> {
    model: &'a DataModel,
    ir: &'a RuleIrView<'a>,
    decisions: &'a CodecDecisions,
    image: TableImage,
    rt_ir: &'a mut RuntimeIrBuilder,
    custom_ops: &'a mut CustomOpBuilder,
    table_structs: Vec<TypeId>,
    table_choices: Vec<TypeId>,
    flat_containers: Vec<TypeId>,
    flat_single_ies: Vec<TypeId>,
    flat_choice_exts: Vec<TypeId>,
    flat_pdu_envs: Vec<TypeId>,
    pending_iocs: Vec<PendingIoc>,
    seq_of_table_dedup: BTreeMap<(u16, u8, u32, u32), u16>,
    batch_int_dedup: BTreeMap<BatchIntDedupKey, u16>,
}

/// Lowers all Table VM and APER Flat-IE descriptors into a strongly typed [`TableImage`].
pub(crate) fn build_table_image(
    model: &DataModel,
    ir: &RuleIrView<'_>,
    decisions: &CodecDecisions,
    rt_ir: &mut RuntimeIrBuilder,
    custom_ops: &mut CustomOpBuilder,
) -> TableImage {
    let mut lowerer = TableLowerer {
        model,
        ir,
        decisions,
        image: TableImage::default(),
        rt_ir,
        custom_ops,
        table_structs: Vec::new(),
        table_choices: Vec::new(),
        flat_containers: Vec::new(),
        flat_single_ies: Vec::new(),
        flat_choice_exts: Vec::new(),
        flat_pdu_envs: Vec::new(),
        pending_iocs: Vec::new(),
        seq_of_table_dedup: BTreeMap::new(),
        batch_int_dedup: BTreeMap::new(),
    };

    // Index registration pass: iterate active types in ascending `model.reachable` order.
    for (tid, ltype) in model.active_types() {
        match ltype {
            LogicalType::FlatIeContainer(_)
                if ir.rule() == CodegenRule::Aper
                    && decisions.tier_of(tid) == ExecTier::TableVm =>
            {
                let idx = lowerer.flat_containers.len() as u32;
                lowerer.image.flat_container_indices.insert(tid, idx);
                lowerer.flat_containers.push(tid);
            }
            LogicalType::FlatSingleIeList(_) if ir.rule() == CodegenRule::Aper => {
                if let Ok(idx) = u16::try_from(lowerer.flat_single_ies.len()) {
                    lowerer.image.flat_single_ie_indices.insert(tid, idx);
                    lowerer.flat_single_ies.push(tid);
                }
            }
            LogicalType::FlatChoiceExt(_) if ir.rule() == CodegenRule::Aper => {
                let idx = lowerer.flat_choice_exts.len() as u32;
                lowerer.image.flat_choice_ext_indices.insert(tid, idx);
                lowerer.flat_choice_exts.push(tid);
            }
            LogicalType::FlatPduEnvelope(_)
                if ir.rule() == CodegenRule::Aper
                    && decisions.tier_of(tid) == ExecTier::TableVm =>
            {
                let idx = lowerer.flat_pdu_envs.len() as u32;
                lowerer.image.flat_pdu_env_indices.insert(tid, idx);
                lowerer.flat_pdu_envs.push(tid);
            }
            LogicalType::Struct(_) if decisions.tier_of(tid) == ExecTier::TableVm => {
                let idx = lowerer.table_structs.len() as u32;
                lowerer.image.struct_indices.insert(tid, idx);
                lowerer.table_structs.push(tid);
            }
            LogicalType::Choice(_) if decisions.tier_of(tid) == ExecTier::TableVm => {
                let idx = lowerer.table_choices.len() as u32;
                lowerer.image.choice_indices.insert(tid, idx);
                lowerer.table_choices.push(tid);
            }
            _ => {}
        }
    }

    let has_any = !lowerer.table_structs.is_empty()
        || !lowerer.table_choices.is_empty()
        || !lowerer.flat_containers.is_empty()
        || !lowerer.flat_single_ies.is_empty()
        || !lowerer.flat_choice_exts.is_empty()
        || !lowerer.flat_pdu_envs.is_empty();
    if !has_any {
        return lowerer.image;
    }

    lowerer.lower_all_passes();
    lowerer.image
}

impl TableLowerer<'_> {
    fn lower_all_passes(&mut self) {
        let is_aper = self.ir.rule() == CodegenRule::Aper;

        // ── Pass A: Root fields for all Table-mode structs ──
        let mut struct_meta: Vec<(TypeId, TypeId, u32, u32, u16)> =
            Vec::with_capacity(self.table_structs.len());
        let table_structs = self.table_structs.clone();
        for tid in table_structs {
            let Some(LogicalType::Struct(s)) = self.model.logical_type(tid) else {
                continue;
            };
            let runtime_tid = if is_aper {
                self.rt_ir.register_aper_type(self.ir, tid)
            } else {
                TypeId::INVALID
            };
            let fields_start = self.image.fields.len() as u32;
            let root_cnt = s.root_fields.len();
            let mut preamble_bits = 0u16;

            let bw_runs = self
                .decisions
                .decision(tid)
                .map_or(&[][..], crate::codegen::decide::TypeDecision::table_bit_windows);
            let bw_by_start: BTreeMap<usize, &TableBitWindowRun> =
                bw_runs.iter().map(|r| (r.member_start, r)).collect();

            let mut offset = 0usize;
            while offset < root_cnt {
                if let Some(&run) = bw_by_start.get(&offset) {
                    if let Some(run_idx) = self.push_bit_window_run(tid, run) {
                        self.image.fields.push(LoweredFieldEntry {
                            target: FieldTarget::BitWindowRunSentinel,
                            op: FieldStorageOp::BitWindowRun {
                                run_idx: u32::from(run_idx),
                            },
                            optional_mode: FieldOptionalMode::Mandatory,
                        });
                        offset += run.member_count;
                        continue;
                    }
                }

                let f = &s.root_fields[offset];
                if f.has_preamble_bit {
                    preamble_bits += 1;
                }
                let boxed = f.storage == EdgeStorage::BoxedRef;
                let arena_ref = f.storage == EdgeStorage::ArenaRef;
                let op = self.resolve_seq_member_op(tid, f);
                let optional_mode = if arena_ref {
                    if f.has_preamble_bit {
                        FieldOptionalMode::OptArenaRef
                    } else {
                        FieldOptionalMode::MandatoryArenaRef
                    }
                } else if f.has_preamble_bit {
                    FieldOptionalMode::Optional
                } else {
                    FieldOptionalMode::Mandatory
                };

                self.image.fields.push(LoweredFieldEntry {
                    target: FieldTarget::StructMember {
                        struct_tid: tid,
                        member_offset: offset,
                        field_tid: f.type_id,
                        boxed,
                    },
                    op,
                    optional_mode,
                });
                offset += 1;
            }

            let emitted_field_count = (self.image.fields.len() as u32) - fields_start;
            struct_meta.push((
                tid,
                runtime_tid,
                fields_start,
                emitted_field_count,
                preamble_bits,
            ));
        }

        // ── Pass B: Known extensions for Table-mode structs & finalize `structs` ──
        for (tid, runtime_tid, fields_start, emitted_field_count, preamble_bits) in struct_meta {
            let Some(LogicalType::Struct(s)) = self.model.logical_type(tid) else {
                continue;
            };
            let ext_desc_idx = if !s.ext_items.is_empty() {
                let items_start = self.image.ext_items.len() as u32;
                for item in &s.ext_items {
                    let item_fields_start = self.image.fields.len() as u32;
                    match item {
                        ExtItemModel::Standalone(f) => {
                            let boxed = f.storage == EdgeStorage::BoxedRef;
                            let arena_ref = f.storage == EdgeStorage::ArenaRef;
                            let op = self.resolve_seq_member_op(tid, f);
                            let optional_mode = if arena_ref {
                                FieldOptionalMode::OptArenaRef
                            } else {
                                FieldOptionalMode::Optional
                            };
                            self.image.fields.push(LoweredFieldEntry {
                                target: FieldTarget::StructMember {
                                    struct_tid: tid,
                                    member_offset: f.member_offset,
                                    field_tid: f.type_id,
                                    boxed,
                                },
                                op,
                                optional_mode,
                            });
                            self.image.ext_items.push(LoweredExtItem {
                                fields_start: item_fields_start,
                                field_count: 1,
                                preamble_bits: 0,
                                is_group: false,
                            });
                        }
                        ExtItemModel::Group {
                            fields,
                            preamble_bits: grp_pb,
                            ..
                        } => {
                            for f in fields {
                                let boxed = f.storage == EdgeStorage::BoxedRef;
                                let arena_ref = f.storage == EdgeStorage::ArenaRef;
                                let op = self.resolve_seq_member_op(tid, f);
                                let optional_mode = if arena_ref {
                                    FieldOptionalMode::OptArenaRef
                                } else if f.has_preamble_bit {
                                    FieldOptionalMode::Optional
                                } else {
                                    FieldOptionalMode::ExtGroupMandatory
                                };
                                self.image.fields.push(LoweredFieldEntry {
                                    target: FieldTarget::StructMember {
                                        struct_tid: tid,
                                        member_offset: f.member_offset,
                                        field_tid: f.type_id,
                                        boxed,
                                    },
                                    op,
                                    optional_mode,
                                });
                            }
                            self.image.ext_items.push(LoweredExtItem {
                                fields_start: item_fields_start,
                                field_count: fields.len() as u16,
                                preamble_bits: *grp_pb as u8,
                                is_group: true,
                            });
                        }
                    }
                }
                let ext_idx = self.image.struct_exts.len() as u32;
                self.image.struct_exts.push(LoweredStructExt {
                    items_start,
                    item_count: s.ext_items.len() as u16,
                });
                Some(ext_idx)
            } else {
                None
            };

            self.image.structs.push(LoweredStructLayout {
                tid,
                runtime_tid,
                fields_start,
                field_count: emitted_field_count,
                preamble_bits,
                extensible: s.extensible,
                ext_desc_idx,
            });
        }

        // ── Pass C: Table-mode `CHOICE` layouts & variants ──
        let table_choices = self.table_choices.clone();
        for tid in table_choices {
            let Some(LogicalType::Choice(c)) = self.model.logical_type(tid) else {
                continue;
            };
            let variants_start = self.image.fields.len() as u32;
            for arm in c.root_arms.iter().chain(c.ext_arms.iter()) {
                let boxed = arm.storage == EdgeStorage::BoxedRef;
                if !boxed && self.is_unit_type(arm.type_id) {
                    self.image.fields.push(LoweredFieldEntry {
                        target: FieldTarget::NullVariant,
                        op: FieldStorageOp::Null,
                        optional_mode: FieldOptionalMode::Mandatory,
                    });
                } else {
                    let op = self.resolve_field_op(arm.type_id, boxed);
                    self.image.fields.push(LoweredFieldEntry {
                        target: FieldTarget::ChoiceVariant {
                            choice_tid: tid,
                            payload_tid: arm.type_id,
                            boxed,
                        },
                        op,
                        optional_mode: FieldOptionalMode::Mandatory,
                    });
                }
            }
            self.image.choices.push(LoweredChoiceLayout {
                tid,
                variants_start,
                root_count: c.root_arms.len() as u16,
                ext_count: c.ext_arms.len() as u16,
                extensible: c.extensible,
                is_recursive: self.model.is_recursive(tid),
            });
        }

        // ── Pass D: Table-mode `KeyedOpenType` (`IocTableLayout` + keys + variants) ──
        let pending_iocs = core::mem::take(&mut self.pending_iocs);
        for pending in pending_iocs {
            let Some(LogicalType::Struct(parent_s)) = self.model.logical_type(pending.parent_tid)
            else {
                continue;
            };
            let key_f = &parent_s.root_fields[pending.key_member_offset];
            let key_kind = self
                .ir
                .table_ioc_key_kind(key_f.type_id)
                .expect("Table-mode KeyedOpenType sibling key must be scalar TableIocKeyKind");
            let Some(LogicalType::KeyedOpenType(ot)) = self.model.logical_type(pending.ot_tid)
            else {
                continue;
            };

            let all_u16 = ot.entries.iter().all(|e| u16::try_from(e.key).is_ok());
            let (keys_start, keys_i64) = if all_u16 {
                let start = self.image.ioc_keys_u16.len() as u32;
                for e in &ot.entries {
                    self.image.ioc_keys_u16.push(e.key as u16);
                }
                (start, false)
            } else {
                let start = self.image.ioc_keys_i64.len() as u32;
                for e in &ot.entries {
                    self.image.ioc_keys_i64.push(e.key);
                }
                (start, true)
            };

            let variants_start = self.image.fields.len() as u32;
            for entry in &ot.entries {
                let boxed = entry.storage == EdgeStorage::BoxedRef;
                if !boxed && self.is_unit_type(entry.target_tid) {
                    self.image.fields.push(LoweredFieldEntry {
                        target: FieldTarget::NullVariant,
                        op: FieldStorageOp::Null,
                        optional_mode: FieldOptionalMode::Mandatory,
                    });
                } else {
                    let op = self.resolve_field_op(entry.target_tid, boxed);
                    self.image.fields.push(LoweredFieldEntry {
                        target: FieldTarget::IocVariant {
                            ot_tid: pending.ot_tid,
                            target_tid: entry.target_tid,
                            boxed,
                        },
                        op,
                        optional_mode: FieldOptionalMode::Mandatory,
                    });
                }
            }

            self.image.ioc_tables.push(LoweredIocTable {
                parent_tid: pending.parent_tid,
                key_member_offset: pending.key_member_offset,
                ot_tid: pending.ot_tid,
                key_kind,
                keys_start,
                keys_i64,
                variants_start,
                entry_count: ot.entries.len() as u16,
            });
        }

        if !is_aper {
            return;
        }

        // ── Pass E (APER): L1 flattened `SEQUENCE OF ProtocolIE-SingleContainer` ──
        let flat_single_ies = self.flat_single_ies.clone();
        for tid in flat_single_ies {
            let Some(LogicalType::FlatSingleIeList(single)) = self.model.logical_type(tid) else {
                continue;
            };
            let field_idx = self.image.fields.len() as u32;
            let op = self.resolve_field_op(single.inner_tid, false);
            self.image.fields.push(LoweredFieldEntry {
                target: FieldTarget::FlatSingleIeElem {
                    inner_tid: single.inner_tid,
                },
                op,
                optional_mode: FieldOptionalMode::Mandatory,
            });
            self.image.flat_single_ies.push(LoweredFlatSingleIe {
                tid,
                inner_tid: single.inner_tid,
                field_idx,
                ie_id: single.ie_id,
                criticality: single.criticality,
                key_u8: single.key_u8,
            });
        }

        // ── Pass F (APER): L2 `ProtocolIE-Container` & L3 non-empty `ProtocolExtensionContainer` ──
        let flat_containers = self.flat_containers.clone();
        for tid in flat_containers {
            let Some(LogicalType::FlatIeContainer(c)) = self.model.logical_type(tid) else {
                continue;
            };
            let fields_start = self.image.fields.len() as u32;
            let items_start = self.image.flat_ie_items.len() as u32;
            let mut mandatory_mask: u64 = 0;

            for (idx, entry) in c.entries.iter().enumerate() {
                if entry.is_mandatory {
                    mandatory_mask |= 1u64 << idx;
                }
                let op = self.resolve_field_op(entry.target_tid, false);
                let optional_mode = match (entry.is_mandatory, entry.use_arena_ref) {
                    (true, false) => FieldOptionalMode::Mandatory,
                    (true, true) => FieldOptionalMode::MandatoryArenaRef,
                    (false, true) => FieldOptionalMode::OptArenaRef,
                    (false, false) => FieldOptionalMode::Optional,
                };
                self.image.fields.push(LoweredFieldEntry {
                    target: FieldTarget::FlatContainerField {
                        container_tid: tid,
                        entry_idx: idx,
                        target_tid: entry.target_tid,
                    },
                    op,
                    optional_mode,
                });
                self.image.flat_ie_items.push(LoweredFlatIeItem {
                    id: entry.id,
                    criticality: entry.criticality,
                    is_mandatory: entry.is_mandatory,
                });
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
                let ks = self.image.ioc_keys_u16.len() as u32;
                let rs = self.image.flat_sorted_remap.len() as u32;
                for (id, decl_idx) in pairs {
                    self.image.ioc_keys_u16.push(id);
                    self.image.flat_sorted_remap.push(decl_idx);
                }
                (ks, rs)
            } else {
                (0, 0)
            };

            self.image.flat_containers.push(LoweredFlatContainer {
                tid,
                mandatory_mask,
                fields_start,
                items_start,
                sorted_keys_start,
                remap_start,
                entry_count: c.entries.len() as u8,
                has_outer_seq_ext: c.has_outer_seq_ext,
                extensible: c.extensible,
                is_ext_container: c.is_ext_container,
                has_sorted_index,
            });
        }

        // ── Pass G (APER): L1 `CHOICE` with promoted `choice-Extensions` ──
        let flat_choice_exts = self.flat_choice_exts.clone();
        for tid in flat_choice_exts {
            let Some(LogicalType::FlatChoiceExt(ch)) = self.model.logical_type(tid) else {
                continue;
            };
            let variants_start = self.image.fields.len() as u32;
            let ext_items_start = self.image.flat_ie_items.len() as u32;

            for arm in &ch.regular_arms {
                let boxed = arm.storage == EdgeStorage::BoxedRef;
                if !boxed && self.is_unit_type(arm.type_id) {
                    self.image.fields.push(LoweredFieldEntry {
                        target: FieldTarget::NullVariant,
                        op: FieldStorageOp::Null,
                        optional_mode: FieldOptionalMode::Mandatory,
                    });
                } else {
                    let op = self.resolve_field_op(arm.type_id, false);
                    let optional_mode = if boxed {
                        FieldOptionalMode::MandatoryArenaRef
                    } else {
                        FieldOptionalMode::Mandatory
                    };
                    self.image.fields.push(LoweredFieldEntry {
                        target: FieldTarget::FlatChoiceVariant {
                            choice_tid: tid,
                            target_tid: arm.type_id,
                        },
                        op,
                        optional_mode,
                    });
                }
            }

            for entry in &ch.ext_entries {
                if !entry.use_arena_ref && self.is_unit_type(entry.target_tid) {
                    self.image.fields.push(LoweredFieldEntry {
                        target: FieldTarget::NullVariant,
                        op: FieldStorageOp::Null,
                        optional_mode: FieldOptionalMode::Mandatory,
                    });
                } else {
                    let op = self.resolve_field_op(entry.target_tid, false);
                    let optional_mode = if entry.use_arena_ref {
                        FieldOptionalMode::MandatoryArenaRef
                    } else {
                        FieldOptionalMode::Mandatory
                    };
                    self.image.fields.push(LoweredFieldEntry {
                        target: FieldTarget::FlatChoiceVariant {
                            choice_tid: tid,
                            target_tid: entry.target_tid,
                        },
                        op,
                        optional_mode,
                    });
                }
                self.image.flat_ie_items.push(LoweredFlatIeItem {
                    id: entry.id,
                    criticality: entry.criticality,
                    is_mandatory: false,
                });
            }

            self.image.flat_choice_exts.push(LoweredFlatChoiceExt {
                tid,
                variants_start,
                ext_items_start,
                wire_root_count: ch.wire_root_count,
                ext_alt_idx: ch.ext_alt_idx,
                ext_ie_count: ch.ext_entries.len() as u16,
                is_recursive: self.model.is_recursive(tid),
            });
        }

        // ── Pass H (APER): Top-level PDU envelopes (`FlatPduEnvelopeLayout`) ──
        let flat_pdu_envs = self.flat_pdu_envs.clone();
        for tid in flat_pdu_envs {
            let Some(LogicalType::FlatPduEnvelope(env)) = self.model.logical_type(tid) else {
                continue;
            };
            let variants_start = self.image.fields.len() as u32;
            let items_start = self.image.flat_ie_items.len() as u32;
            let has_sorted_keys = env.entries.len() > 8;
            let keys_start = if has_sorted_keys {
                self.image.ioc_keys_u16.len() as u32
            } else {
                0
            };

            for entry in &env.entries {
                if has_sorted_keys {
                    self.image.ioc_keys_u16.push(entry.id);
                }
                if !entry.use_arena_ref && self.is_unit_type(entry.target_tid) {
                    self.image.fields.push(LoweredFieldEntry {
                        target: FieldTarget::NullVariant,
                        op: FieldStorageOp::Null,
                        optional_mode: FieldOptionalMode::Mandatory,
                    });
                } else {
                    let op = self.resolve_field_op(entry.target_tid, false);
                    let optional_mode = if entry.use_arena_ref {
                        FieldOptionalMode::MandatoryArenaRef
                    } else {
                        FieldOptionalMode::Mandatory
                    };
                    self.image.fields.push(LoweredFieldEntry {
                        target: FieldTarget::FlatPduVariant {
                            env_tid: tid,
                            target_tid: entry.target_tid,
                        },
                        op,
                        optional_mode,
                    });
                }
                self.image.flat_ie_items.push(LoweredFlatIeItem {
                    id: entry.id,
                    criticality: entry.criticality,
                    is_mandatory: false,
                });
            }

            self.image.flat_pdu_envs.push(LoweredFlatPduEnv {
                tid,
                variants_start,
                items_start,
                keys_start,
                entry_count: env.entries.len() as u16,
                key_u16: env.key_u16,
                has_sorted_keys,
            });
        }
    }

    #[inline]
    fn is_unit_type(&self, raw_tid: TypeId) -> bool {
        let concrete = self.ir.resolve_alias(raw_tid);
        matches!(
            self.model.logical_type(concrete),
            Some(LogicalType::Leaf(TypeKind::Null)) | None
        )
    }

    fn push_bit_window_run(&mut self, outer_tid: TypeId, run: &TableBitWindowRun) -> Option<u16> {
        if self.image.bit_window_runs.len() >= u16::MAX as usize {
            return None;
        }
        let slots_start = self.image.bit_window_slots.len() as u32;
        for slot in &run.slots {
            self.image.bit_window_slots.push(LoweredBitWindowSlot {
                outer_tid,
                path: slot.path.clone(),
                bit_shift: slot.bit_shift,
                spec: slot.spec,
            });
        }
        let run_idx = self.image.bit_window_runs.len() as u16;
        self.image.bit_window_runs.push(LoweredBitWindowRun {
            slots_start,
            slot_count: run.slots.len() as u16,
            total_bits: run.total_bits as u8,
        });
        Some(run_idx)
    }

    fn register_seq_of_table(
        &mut self,
        elem_struct_idx: u16,
        flags: u8,
        lb: u32,
        ub: u32,
    ) -> Option<u16> {
        let key = (elem_struct_idx, flags, lb, ub);
        if let Some(&existing) = self.seq_of_table_dedup.get(&key) {
            return Some(existing);
        }
        let idx = u16::try_from(self.image.seq_of_tables.len()).ok()?;
        self.image.seq_of_tables.push(LoweredSeqOfTable {
            elem_struct_idx,
            flags,
            lb,
            ub,
        });
        self.seq_of_table_dedup.insert(key, idx);
        Some(idx)
    }

    #[allow(clippy::too_many_arguments)]
    fn register_batch_int(
        &mut self,
        lb: i32,
        ub: i32,
        size_lb: u32,
        size_ub: u32,
        elem_bits: u8,
        elem_kind: u8,
        size_extensible: bool,
    ) -> Option<u16> {
        let key = (lb, ub, size_lb, size_ub, elem_bits, elem_kind, size_extensible);
        if let Some(&existing) = self.batch_int_dedup.get(&key) {
            return Some(existing);
        }
        let idx = u16::try_from(self.image.batch_ints.len()).ok()?;
        self.image.batch_ints.push(LoweredBatchInt {
            lb,
            ub,
            size_lb,
            size_ub,
            elem_bits,
            elem_kind,
            size_extensible,
        });
        self.batch_int_dedup.insert(key, idx);
        Some(idx)
    }

    fn register_pending_ioc(
        &mut self,
        parent_tid: TypeId,
        key_member_offset: usize,
        ot_tid: TypeId,
    ) -> Option<u16> {
        let idx = u16::try_from(self.pending_iocs.len()).ok()?;
        self.pending_iocs.push(PendingIoc {
            parent_tid,
            key_member_offset,
            ot_tid,
        });
        Some(idx)
    }

    fn register_rt_type(&mut self, field_tid: TypeId) -> TypeId {
        match self.ir.rule() {
            CodegenRule::Aper => self.rt_ir.register_aper_type(self.ir, field_tid),
            CodegenRule::Uper => self.rt_ir.register_uper_type(self.ir, field_tid),
        }
    }

    fn register_custom(&mut self, field_tid: TypeId, boxed: bool) -> FieldStorageOp {
        let ctx = CustomOpCtx {
            model: self.model,
            ir: self.ir,
            decisions: self.decisions,
            image: &self.image,
            rt_ir: self.rt_ir,
        };
        let cb_idx = self.custom_ops.register_full(&ctx, field_tid, boxed);
        FieldStorageOp::Custom { cb_idx }
    }

    /// Resolves the [`FieldStorageOp`] for a `SEQUENCE`/`SET` member (routing keyed `OpenType`s
    /// directly to `FieldStorageOp::KeyedOpenType`).
    fn resolve_seq_member_op(&mut self, parent_tid: TypeId, f: &FieldModel) -> FieldStorageOp {
        let boxed = f.storage == EdgeStorage::BoxedRef;
        if !boxed {
            if let Some(kot) = f.keyed_open_type {
                if let Some(ioc_idx) =
                    self.register_pending_ioc(parent_tid, kot.key_member_offset, f.concrete_tid)
                {
                    return FieldStorageOp::KeyedOpenType { ioc_idx };
                }
            }
        }
        self.resolve_field_op(f.type_id, boxed)
    }

    /// Unified APER/UPER Table field/variant classifier & op lowerer.
    fn resolve_field_op(&mut self, field_tid: TypeId, boxed: bool) -> FieldStorageOp {
        if boxed {
            return self.register_custom(field_tid, true);
        }
        let concrete = self.ir.resolve_alias(field_tid);
        let is_aper = self.ir.rule() == CodegenRule::Aper;

        match self.model.logical_type(concrete) {
            Some(LogicalType::FlatIeContainer(_)) if is_aper => {
                if let Some(&container_idx) = self.image.flat_container_indices.get(&concrete) {
                    return FieldStorageOp::FlatIeContainer { container_idx };
                }
                self.register_custom(field_tid, false)
            }
            Some(LogicalType::FlatEmptyExt) if is_aper => FieldStorageOp::OptRawExtContainer,
            Some(LogicalType::FlatChoiceExt(_)) if is_aper => {
                if let Some(&choice_idx) = self.image.flat_choice_ext_indices.get(&concrete) {
                    return FieldStorageOp::FlatChoiceWithExt { choice_idx };
                }
                self.register_custom(field_tid, false)
            }
            Some(LogicalType::FlatPduEnvelope(_)) if is_aper => {
                if let Some(&env_idx) = self.image.flat_pdu_env_indices.get(&concrete) {
                    return FieldStorageOp::FlatPduEnvelope { env_idx };
                }
                self.register_custom(field_tid, false)
            }
            Some(LogicalType::FlatSingleIeList(single)) if is_aper => {
                if let Some(&single_idx) = self.image.flat_single_ie_indices.get(&concrete) {
                    let mut flags = 1u8 << 3; // SeqOfTableFlags::SINGLE_IE
                    if single.size_extensible {
                        flags |= 1 << 0;
                    }
                    let inner_concrete = self.ir.resolve_alias(single.inner_tid);
                    if self.model.is_recursive(inner_concrete) {
                        flags |= 1 << 1;
                    }
                    if let Some(desc_idx) =
                        self.register_seq_of_table(single_idx, flags, single.lb, single.ub)
                    {
                        return FieldStorageOp::SeqOfTableStruct { desc_idx };
                    }
                }
                self.register_custom(field_tid, false)
            }
            Some(LogicalType::Enum(e)) => {
                if !e.extensible {
                    FieldStorageOp::FastRootEnum {
                        repr_bits: e.repr_bits,
                        root_count: u32::from(e.root_count),
                    }
                } else if e.fast_ext_enum {
                    FieldStorageOp::FastExtEnum {
                        root_count: e.root_count,
                    }
                } else {
                    self.register_custom(field_tid, false)
                }
            }
            Some(LogicalType::Struct(_)) => {
                if let Some(&struct_idx) = self.image.struct_indices.get(&concrete) {
                    FieldStorageOp::NestedSeq { struct_idx }
                } else {
                    self.register_custom(field_tid, false)
                }
            }
            Some(LogicalType::Choice(_)) => {
                if let Some(&choice_idx) = self.image.choice_indices.get(&concrete) {
                    if is_aper || u16::try_from(choice_idx).is_ok() {
                        return FieldStorageOp::Choice { choice_idx };
                    }
                }
                self.register_custom(field_tid, false)
            }
            Some(LogicalType::SeqOf(so)) => {
                // 1. UPER 6-ISA `BatchBool` & `BatchConstrainedInt` (from Phase 2 decisions!).
                if !is_aper {
                    match self.decisions.seq_of_decision(self.ir, concrete) {
                        SeqOfDecision::BatchBool(bb) => {
                            if let Some(desc_idx) = self.register_batch_int(
                                0,
                                1,
                                bb.size_lb,
                                bb.size_ub,
                                1,
                                4,
                                bb.size_extensible,
                            ) {
                                return FieldStorageOp::BatchConstrainedInt { desc_idx };
                            }
                            return self.register_custom(field_tid, false);
                        }
                        SeqOfDecision::BatchInt(bi) => {
                            if let Some(desc_idx) = self.register_batch_int(
                                bi.lb,
                                bi.ub,
                                bi.size_lb,
                                bi.size_ub,
                                bi.elem_bits,
                                bi.table_elem_kind(),
                                bi.size_extensible,
                            ) {
                                return FieldStorageOp::BatchConstrainedInt { desc_idx };
                            }
                            return self.register_custom(field_tid, false);
                        }
                        SeqOfDecision::BatchStruct(_) => {
                            return self.register_custom(field_tid, false);
                        }
                        SeqOfDecision::Standard => {}
                    }
                }

                // 2. Direct `SeqOfTableStruct` for `&'a [TableStruct | TableChoice]`.
                if so.static_cap == 0
                    && so.elem_storage == EdgeStorage::Inline
                    && so.size_ub != Some(u32::MAX)
                {
                    let ub = so.size_ub.unwrap_or(u32::MAX);
                    if let Some(&elem_sidx) = self.image.struct_indices.get(&so.elem_concrete) {
                        if let Ok(elem_u16) = u16::try_from(elem_sidx) {
                            let mut flags = 0u8;
                            if so.size_extensible {
                                flags |= 1 << 0;
                            }
                            if self.model.is_recursive(so.elem_concrete) {
                                flags |= 1 << 1;
                            }
                            if let Some(desc_idx) =
                                self.register_seq_of_table(elem_u16, flags, so.size_lb, ub)
                            {
                                return FieldStorageOp::SeqOfTableStruct { desc_idx };
                            }
                        }
                    } else if let Some(&elem_cidx) =
                        self.image.choice_indices.get(&so.elem_concrete)
                    {
                        if let Ok(elem_u16) = u16::try_from(elem_cidx) {
                            let mut flags = 1 << 2; // SeqOfTableFlags::IS_CHOICE
                            if so.size_extensible {
                                flags |= 1 << 0;
                            }
                            if let Some(desc_idx) =
                                self.register_seq_of_table(elem_u16, flags, so.size_lb, ub)
                            {
                                return FieldStorageOp::SeqOfTableStruct { desc_idx };
                            }
                        }
                    }
                }

                self.register_custom(field_tid, false)
            }
            Some(LogicalType::Leaf(kind)) => match kind {
                TypeKind::Boolean => FieldStorageOp::Bool,
                TypeKind::Null => FieldStorageOp::Null,
                TypeKind::Integer => {
                    let scalar = self.ir.int_scalar_for(concrete);
                    let payload_start = self
                        .ir
                        .payload_header(concrete)
                        .map_or(NO_PAYLOAD, |(ps, _, _)| ps);
                    if !self.ir.is_extensible(concrete) && payload_start == NO_PAYLOAD {
                        if let Some((lb128, ub128)) = self.ir.int_constrained_bounds(concrete) {
                            let lb_fits = if is_aper {
                                i32::try_from(lb128).ok()
                            } else {
                                i16::try_from(lb128).ok().map(i32::from)
                            };
                            if let (Some(lb32), Some(range128)) = (
                                lb_fits,
                                ub128.checked_sub(lb128).and_then(|d| d.checked_add(1)),
                            ) {
                                if (1..=u32::MAX as i128).contains(&range128)
                                    && matches!(
                                        scalar,
                                        IntScalar::U8
                                            | IntScalar::U16
                                            | IntScalar::U32
                                            | IntScalar::I8
                                            | IntScalar::I16
                                            | IntScalar::I32
                                    )
                                {
                                    return FieldStorageOp::FastConstrainedInt {
                                        scalar,
                                        lb: lb32,
                                        range: range128 as u32,
                                    };
                                }
                            }
                        }
                    }
                    let rt_tid = self.register_rt_type(field_tid);
                    FieldStorageOp::DirectIrInt { scalar, rt_tid }
                }
                TypeKind::BitString => {
                    if let Some(bits) = self.ir.inline_bit_string(concrete) {
                        if bits <= 64 {
                            let width_bucket = if bits <= 8 {
                                8
                            } else if bits <= 16 {
                                16
                            } else if bits <= 32 {
                                32
                            } else {
                                64
                            };
                            FieldStorageOp::FastFixedBits {
                                width_bucket,
                                bits: bits as u8,
                            }
                        } else {
                            let rt_tid = self.register_rt_type(field_tid);
                            FieldStorageOp::DirectIrFixedBitsU128 {
                                bits: bits as u8,
                                rt_tid,
                            }
                        }
                    } else {
                        let rt_tid = self.register_rt_type(field_tid);
                        FieldStorageOp::DirectIrBitSlice { rt_tid }
                    }
                }
                TypeKind::OctetString => {
                    if let Some(n) = self.ir.inline_octet_string(concrete) {
                        FieldStorageOp::InlineBytes { len: n as u8 }
                    } else {
                        let rt_tid = self.register_rt_type(field_tid);
                        FieldStorageOp::DirectIrOctetSlice { rt_tid }
                    }
                }
                k if (is_aper && k.is_character_string())
                    || (!is_aper
                        && matches!(
                            k,
                            TypeKind::NumericString
                                | TypeKind::PrintableString
                                | TypeKind::VisibleString
                                | TypeKind::IA5String
                                | TypeKind::Utf8String
                        )) =>
                {
                    let rt_tid = self.register_rt_type(field_tid);
                    FieldStorageOp::DirectIrStrSlice { rt_tid }
                }
                TypeKind::OpenType => FieldStorageOp::OpenTypeSlice,
                _ => self.register_custom(field_tid, false),
            },
            _ => self.register_custom(field_tid, false),
        }
    }
}
