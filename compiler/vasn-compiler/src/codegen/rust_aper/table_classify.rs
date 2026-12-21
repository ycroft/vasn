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
    int_constrained_bounds, int_scalar_for, non_ext_enum_repr_bits, partition_seq_extensions,
    rust_type_expr, should_outline_extensions, size_bounds_of, sparse_preamble_u64_rem_expr,
    to_snake_case,
};


use super::*;
use super::choice::*;
use super::expr::*;
use super::seq::*;
use super::table_builder::*;

/// Descriptor metadata for one mandatory unaligned APER scalar slot inside a `BitWindowRun`.
pub(super) struct AperBitWindowSlotInfo {
    pub(super) lb: i32,
    pub(super) max_raw: u32,
    pub(super) bit_width: u8,
    pub(super) slot_kind: &'static str,
    pub(super) flags: &'static str,
}

/// Checks whether a mandatory, non-boxed root field qualifies for a Table-mode APER `BitWindowRun`
/// (`1..=64`-bit unaligned scalar with zero APER octet-alignment padding).
pub(super) fn classify_aper_bit_window_slot(
    ctx: &AperEmitCtx<'_, '_, '_>,
    field_tid: TypeId,
) -> Option<AperBitWindowSlotInfo> {
    let concrete = resolve_alias(ctx.tables, field_tid);
    let d = ctx.tables.aper_type(concrete)?;
    if d.is_extensible()
        || TypeFlags::has(d.flags, TypeFlags::ALIGN_BEFORE)
        || TypeFlags::has(d.flags, TypeFlags::ALIGN_PAYLOAD)
    {
        return None;
    }
    match d.type_kind()? {
        TypeKind::Boolean => Some(AperBitWindowSlotInfo {
            lb: 0,
            max_raw: 1,
            bit_width: 1,
            slot_kind: "BitWindowSlotKind::Bool",
            flags: "BitWindowSlotFlags::NONE",
        }),
        TypeKind::Integer => {
            if d.regime() != Some(AperRegime::ConstrainedBitField)
                || !(1..=8).contains(&d.bit_width)
                || d.payload_start != NO_PAYLOAD
            {
                return None;
            }
            let (lb128, ub128) = int_constrained_bounds(ctx.tables, concrete)?;
            let lb = i32::try_from(lb128).ok()?;
            let range = ub128.checked_sub(lb128)?.checked_add(1)?;
            if range < 2 {
                return None;
            }
            let w = d.bit_width;
            let domain = 1u128 << w;
            let max_raw = u32::try_from(range - 1).ok()?;
            let flags = if (range as u128) < domain {
                "BitWindowSlotFlags::CHECK_RANGE"
            } else {
                "BitWindowSlotFlags::NONE"
            };
            let slot_kind = match int_scalar_for(ctx.tables, concrete) {
                IntScalar::U8 => "BitWindowSlotKind::U8",
                IntScalar::U16 => "BitWindowSlotKind::U16",
                IntScalar::U32 => "BitWindowSlotKind::U32",
                IntScalar::U64 => "BitWindowSlotKind::U64",
                IntScalar::I8 => "BitWindowSlotKind::I8",
                IntScalar::I16 => "BitWindowSlotKind::I16",
                IntScalar::I32 => "BitWindowSlotKind::I32",
                IntScalar::I64 => "BitWindowSlotKind::I64",
                IntScalar::I128 => return None,
            };
            Some(AperBitWindowSlotInfo {
                lb,
                max_raw,
                bit_width: w,
                slot_kind,
                flags,
            })
        }
        TypeKind::Enumerated => {
            if d.regime() != Some(AperRegime::ConstrainedBitField)
                || !(1..=8).contains(&d.bit_width)
                || d.payload_count < 2
            {
                return None;
            }
            let w = d.bit_width;
            let domain = 1u32 << w;
            let root_cnt = u32::from(d.payload_count);
            let max_raw = root_cnt - 1;
            let flags = if root_cnt < domain {
                "BitWindowSlotFlags::CHECK_RANGE"
            } else {
                "BitWindowSlotFlags::NONE"
            };
            let slot_kind = match non_ext_enum_repr_bits(root_cnt as usize) {
                8 => "BitWindowSlotKind::U8",
                16 => "BitWindowSlotKind::U16",
                _ => "BitWindowSlotKind::U32",
            };
            Some(AperBitWindowSlotInfo {
                lb: 0,
                max_raw,
                bit_width: w,
                slot_kind,
                flags,
            })
        }
        TypeKind::BitString => {
            let bits = is_inline_bit_string(ctx.tables, concrete)?;
            if !(1..=16).contains(&bits) {
                return None;
            }
            let slot_kind = if bits <= 8 {
                "BitWindowSlotKind::U8"
            } else {
                "BitWindowSlotKind::U16"
            };
            Some(AperBitWindowSlotInfo {
                lb: 0,
                max_raw: ((1u64 << bits) - 1) as u32,
                bit_width: bits as u8,
                slot_kind,
                flags: "BitWindowSlotFlags::NONE",
            })
        }
        _ => None,
    }
}

/// Classifies a field/variant of a Table-mode APER struct, `CHOICE`, or `OpenTypeEnum`.
pub(super) enum AperFieldMapping {
    /// Inline zero-IR primitive (`Bool`, `InlineBytes`, `FastRootEnumU32`, `FastExtEnum`,
    /// `FastFixedBits*`, `FastConstrained*`).
    FastInline {
        storage_kind: &'static str,
        aux: u32,
        type_id_expr: String,
    },
    /// Zero-bit `NULL` (`()`).
    Null,
    /// Rare primitive requiring a pruned `IR_APER_TYPES` descriptor lookup.
    DirectIr { storage_kind: &'static str, aux: u32 },
    OpenTypeSlice,
    NestedSeq { struct_idx: u32 },
    Choice { choice_idx: u32 },
    SeqOfTableStruct {
        elem_struct_idx: u16,
        flags: u8,
        lb: u32,
        ub: u32,
    },
    FlatIeContainer { container_idx: u32 },
    OptRawExtContainer,
    FlatChoiceWithExt { choice_idx: u32 },
    FlatPduEnvelope { env_idx: u32 },
    Custom,
}

pub(super) fn classify_aper_table_field(
    ctx: &AperEmitCtx<'_, '_, '_>,
    field_tid: TypeId,
    boxed: bool,
) -> AperFieldMapping {
    if boxed {
        return AperFieldMapping::Custom;
    }
    let concrete = resolve_alias(ctx.tables, field_tid);
    if let Some(&container_idx) = ctx.flat_container_indices.get(&concrete) {
        return AperFieldMapping::FlatIeContainer { container_idx };
    }
    if ctx
        .plan
        .flat_ie
        .as_ref()
        .is_some_and(|fp| fp.is_empty_ext(concrete))
    {
        return AperFieldMapping::OptRawExtContainer;
    }
    if let Some(&choice_idx) = ctx.flat_choice_ext_indices.get(&concrete) {
        return AperFieldMapping::FlatChoiceWithExt { choice_idx };
    }
    if let Some(&env_idx) = ctx.flat_pdu_env_indices.get(&concrete) {
        return AperFieldMapping::FlatPduEnvelope { env_idx };
    }
    if let Some(&single_idx) = ctx.flat_single_ie_indices.get(&concrete) {
        if let Some(single) = ctx
            .plan
            .flat_ie
            .as_ref()
            .and_then(|fp| fp.single_ie_lists.get(&concrete))
        {
            let mut flags = 1u8 << 3; // SeqOfTableFlags::SINGLE_IE
            if single.size_extensible {
                flags |= 1 << 0; // SeqOfTableFlags::EXTENSIBLE
            }
            let inner_concrete = resolve_alias(ctx.tables, single.inner_tid);
            if ctx.plan.is_recursive(inner_concrete) {
                flags |= 1 << 1; // SeqOfTableFlags::ELEM_RECURSIVE
            }
            return AperFieldMapping::SeqOfTableStruct {
                elem_struct_idx: single_idx,
                flags,
                lb: single.lb,
                ub: single.ub,
            };
        }
    }
    let Some(desc) = ctx.tables.aper_type(concrete) else {
        return AperFieldMapping::Custom;
    };
    let Some(kind) = desc.type_kind() else {
        return AperFieldMapping::Custom;
    };
    match kind {
        TypeKind::Boolean => AperFieldMapping::FastInline {
            storage_kind: "FieldStorageKind::Bool",
            aux: 0,
            type_id_expr: "TypeId::INVALID".to_owned(),
        },
        TypeKind::Null => AperFieldMapping::Null,
        TypeKind::Integer => {
            let scalar = int_scalar_for(ctx.tables, concrete);
            if !desc.is_extensible() && desc.payload_start == NO_PAYLOAD {
                if let Some((lb128, ub128)) = int_constrained_bounds(ctx.tables, concrete) {
                    if let (Ok(lb32), Some(range128)) = (
                        i32::try_from(lb128),
                        ub128.checked_sub(lb128).and_then(|d| d.checked_add(1)),
                    ) {
                        if (1..=u32::MAX as i128).contains(&range128) {
                            let fast_sk = match scalar {
                                IntScalar::U8 => Some("FieldStorageKind::FastConstrainedU8"),
                                IntScalar::U16 => Some("FieldStorageKind::FastConstrainedU16"),
                                IntScalar::U32 => Some("FieldStorageKind::FastConstrainedU32"),
                                IntScalar::I8 => Some("FieldStorageKind::FastConstrainedI8"),
                                IntScalar::I16 => Some("FieldStorageKind::FastConstrainedI16"),
                                IntScalar::I32 => Some("FieldStorageKind::FastConstrainedI32"),
                                IntScalar::U64 | IntScalar::I64 | IntScalar::I128 => None,
                            };
                            if let Some(sk) = fast_sk {
                                return AperFieldMapping::FastInline {
                                    storage_kind: sk,
                                    aux: lb32 as u32,
                                    type_id_expr: format!("TypeId::new({})", range128 as u32),
                                };
                            }
                        }
                    }
                }
            }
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
            AperFieldMapping::DirectIr {
                storage_kind: sk,
                aux: 0,
            }
        }
        TypeKind::Enumerated => {
            // Non-extensible enums use adaptive `#[repr(u8/u16/u32)]`; extensible root-only enums
            // (`ext_count == 0`) are `#[repr(C, u16)]` with `UnknownExt(u32) = root_count`.
            if !desc.is_extensible() {
                let root_cnt = u32::from(desc.payload_count);
                let storage_kind = match non_ext_enum_repr_bits(root_cnt as usize) {
                    8 => "FieldStorageKind::FastRootEnumU8",
                    16 => "FieldStorageKind::FastRootEnumU16",
                    _ => "FieldStorageKind::FastRootEnumU32",
                };
                AperFieldMapping::FastInline {
                    storage_kind,
                    aux: root_cnt,
                    type_id_expr: "TypeId::INVALID".to_owned(),
                }
            } else if desc.ext_count == 0 && desc.payload_count < u16::MAX {
                AperFieldMapping::FastInline {
                    storage_kind: "FieldStorageKind::FastExtEnum",
                    aux: u32::from(desc.payload_count),
                    type_id_expr: "TypeId::INVALID".to_owned(),
                }
            } else {
                AperFieldMapping::Custom
            }
        }
        TypeKind::BitString => {
            if let Some(bits) = is_inline_bit_string(ctx.tables, concrete) {
                if bits <= 64 {
                    let sk = if bits <= 8 {
                        "FieldStorageKind::FastFixedBitsU8"
                    } else if bits <= 16 {
                        "FieldStorageKind::FastFixedBitsU16"
                    } else if bits <= 32 {
                        "FieldStorageKind::FastFixedBitsU32"
                    } else {
                        "FieldStorageKind::FastFixedBitsU64"
                    };
                    AperFieldMapping::FastInline {
                        storage_kind: sk,
                        aux: bits,
                        type_id_expr: "TypeId::INVALID".to_owned(),
                    }
                } else {
                    AperFieldMapping::DirectIr {
                        storage_kind: "FieldStorageKind::FixedBitsU128",
                        aux: bits,
                    }
                }
            } else {
                AperFieldMapping::DirectIr {
                    storage_kind: "FieldStorageKind::BitSlice",
                    aux: 0,
                }
            }
        }
        TypeKind::OctetString => {
            if let Some(n) = is_inline_octet_string(ctx.tables, concrete) {
                AperFieldMapping::FastInline {
                    storage_kind: "FieldStorageKind::InlineBytes",
                    aux: n as u32,
                    type_id_expr: "TypeId::INVALID".to_owned(),
                }
            } else {
                AperFieldMapping::DirectIr {
                    storage_kind: "FieldStorageKind::OctetSlice",
                    aux: 0,
                }
            }
        }
        k if k.is_character_string() => AperFieldMapping::DirectIr {
            storage_kind: "FieldStorageKind::StrSlice",
            aux: 0,
        },
        TypeKind::OpenType if open_type_ioc_set(ctx.tables, concrete).is_none() => {
            AperFieldMapping::OpenTypeSlice
        }
        TypeKind::Sequence | TypeKind::Set => {
            if let Some(&child_idx) = ctx.struct_indices.get(&concrete) {
                AperFieldMapping::NestedSeq {
                    struct_idx: child_idx,
                }
            } else {
                AperFieldMapping::Custom
            }
        }
        TypeKind::Choice => {
            if let Some(&choice_idx) = ctx.choice_indices.get(&concrete) {
                AperFieldMapping::Choice { choice_idx }
            } else {
                AperFieldMapping::Custom
            }
        }
        TypeKind::SequenceOf | TypeKind::SetOf => {
            let is_static_cap =
                desc.storage() == Some(StorageRepr::StaticCapVec) && desc.static_cap > 0;
            let elem_tid = TypeId::new(desc.payload_start);
            let elem_boxed = ctx.plan.is_boxed(concrete, BoxEdge::SeqOfElem);
            if !is_static_cap && !elem_boxed {
                let elem_concrete = resolve_alias(ctx.tables, elem_tid);
                let (lb, ub_opt, ext) = size_bounds_of(ctx.tables, concrete);
                if ub_opt != Some(u32::MAX) {
                    let ub = ub_opt.unwrap_or(u32::MAX);
                    if let Some(&elem_sidx) = ctx.struct_indices.get(&elem_concrete) {
                        if let Ok(elem_u16) = u16::try_from(elem_sidx) {
                            let mut flags = 0u8;
                            if ext {
                                flags |= 1 << 0;
                            }
                            if ctx.plan.is_recursive(elem_concrete) {
                                flags |= 1 << 1;
                            }
                            return AperFieldMapping::SeqOfTableStruct {
                                elem_struct_idx: elem_u16,
                                flags,
                                lb,
                                ub,
                            };
                        }
                    } else if let Some(&elem_cidx) = ctx.choice_indices.get(&elem_concrete) {
                        if let Ok(elem_u16) = u16::try_from(elem_cidx) {
                            let mut flags = 1 << 2; // SeqOfTableFlags::IS_CHOICE
                            if ext {
                                flags |= 1 << 0;
                            }
                            // ChoiceLayoutFlags::IS_RECURSIVE already tracks depth inside decode_choice_into_trusted.
                            return AperFieldMapping::SeqOfTableStruct {
                                elem_struct_idx: elem_u16,
                                flags,
                                lb,
                                ub,
                            };
                        }
                    }
                }
            }
            AperFieldMapping::Custom
        }
        _ => AperFieldMapping::Custom,
    }
}

/// Resolves `(storage_kind, aux, type_id_expr)` for any Table-mode APER field/variant (shared by
/// root struct fields, extension fields, `CHOICE` variants, and `IOC` variants).
pub(super) fn resolve_aper_field_tuple(
    ctx: &mut AperEmitCtx<'_, '_, '_>,
    field_tid: TypeId,
    boxed: bool,
) -> (&'static str, u32, String) {
    match classify_aper_table_field(ctx, field_tid, boxed) {
        AperFieldMapping::FastInline {
            storage_kind,
            aux,
            type_id_expr,
        } => (storage_kind, aux, type_id_expr),
        AperFieldMapping::Null => ("FieldStorageKind::Null", 0, "TypeId::INVALID".to_owned()),
        AperFieldMapping::DirectIr { storage_kind, aux } => {
            let rt_tid = ctx.register_runtime_aper_type(field_tid);
            (storage_kind, aux, format!("TypeId::new({})", rt_tid.as_u32()))
        }
        AperFieldMapping::OpenTypeSlice => (
            "FieldStorageKind::OpenTypeSlice",
            0,
            "TypeId::INVALID".to_owned(),
        ),
        AperFieldMapping::NestedSeq { struct_idx } => (
            "FieldStorageKind::NestedSeq",
            struct_idx,
            "TypeId::INVALID".to_owned(),
        ),
        AperFieldMapping::Choice { choice_idx } => (
            "FieldStorageKind::Choice",
            choice_idx,
            "TypeId::INVALID".to_owned(),
        ),
        AperFieldMapping::SeqOfTableStruct {
            elem_struct_idx,
            flags,
            lb,
            ub,
        } => {
            if let Some(desc_idx) = ctx.register_seq_of_table(elem_struct_idx, flags, lb, ub) {
                (
                    "FieldStorageKind::SeqOfTableStruct",
                    u32::from(desc_idx),
                    "TypeId::INVALID".to_owned(),
                )
            } else {
                let cb_idx = ctx.register_custom_entry(field_tid, boxed);
                (
                    "FieldStorageKind::Custom",
                    u32::from(cb_idx),
                    "TypeId::INVALID".to_owned(),
                )
            }
        }
        AperFieldMapping::FlatIeContainer { container_idx } => (
            "FieldStorageKind::FlatIeContainer",
            container_idx,
            "TypeId::INVALID".to_owned(),
        ),
        AperFieldMapping::OptRawExtContainer => (
            "FieldStorageKind::OptRawExtContainer",
            0,
            "TypeId::INVALID".to_owned(),
        ),
        AperFieldMapping::FlatChoiceWithExt { choice_idx } => (
            "FieldStorageKind::FlatChoiceWithExt",
            choice_idx,
            "TypeId::INVALID".to_owned(),
        ),
        AperFieldMapping::FlatPduEnvelope { env_idx } => (
            "FieldStorageKind::FlatPduEnvelope",
            env_idx,
            "TypeId::INVALID".to_owned(),
        ),
        AperFieldMapping::Custom => {
            let cb_idx = ctx.register_custom_entry(field_tid, boxed);
            (
                "FieldStorageKind::Custom",
                u32::from(cb_idx),
                "TypeId::INVALID".to_owned(),
            )
        }
    }
}

/// Resolves `(storage_kind, aux, type_id_expr)` for a member of a Table-mode APER `SEQUENCE`/`SET`,
/// routing keyed `OpenType` members to `FieldStorageKind::KeyedOpenType` (`IocTableLayout`).
pub(super) fn resolve_aper_seq_member_tuple(
    ctx: &mut AperEmitCtx<'_, '_, '_>,
    parent_tid: TypeId,
    member_offset: usize,
    field_tid: TypeId,
    boxed: bool,
) -> (&'static str, u32, String) {
    if !boxed {
        if let Some((key_idx, _sid)) = seq_member_open_type_key(ctx.tables, parent_tid, member_offset)
        {
            let ot_tid = resolve_alias(ctx.tables, field_tid);
            if let Some(ioc_idx) = ctx.register_pending_ioc(parent_tid, key_idx, ot_tid) {
                return (
                    "FieldStorageKind::KeyedOpenType",
                    u32::from(ioc_idx),
                    "TypeId::INVALID".to_owned(),
                );
            }
        }
    }
    resolve_aper_field_tuple(ctx, field_tid, boxed)
}

