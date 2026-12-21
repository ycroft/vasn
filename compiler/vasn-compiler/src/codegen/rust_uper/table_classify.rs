#![allow(unused_imports)]

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

use vasn_ir::{
    AlphabetId, IrTables, MemberEntry, NO_PAYLOAD, SimdOpHint, StorageRepr, TypeFlags, TypeId,
    TypeKind, EmitMode, UperRegime, UperTypeDesc,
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

/// Descriptor metadata for one mandatory UPER scalar slot inside a `BitWindowRun`.
pub(super) struct UperBitWindowSlotInfo {
    pub(super) lb: i32,
    pub(super) max_raw: u32,
    pub(super) bit_width: u8,
    pub(super) slot_kind: &'static str,
    pub(super) flags: &'static str,
}

/// Checks whether a mandatory, non-boxed root field qualifies for a Table-mode UPER `BitWindowRun`
/// (`1..=64`-bit unaligned scalar).
pub(super) fn classify_uper_bit_window_slot(
    ctx: &UperEmitCtx<'_, '_, '_>,
    field_tid: TypeId,
) -> Option<UperBitWindowSlotInfo> {
    let concrete = resolve_alias(ctx.tables, field_tid);
    let d = ctx.tables.uper_type(concrete)?;
    if d.is_extensible() {
        return None;
    }
    match d.type_kind()? {
        TypeKind::Boolean => Some(UperBitWindowSlotInfo {
            lb: 0,
            max_raw: 1,
            bit_width: 1,
            slot_kind: "BitWindowSlotKind::Bool",
            flags: "BitWindowSlotFlags::NONE",
        }),
        TypeKind::Integer => {
            if d.regime() != Some(UperRegime::ConstrainedBitField)
                || !(1..=64).contains(&d.bit_width)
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
            let max_raw_u128 = (range - 1) as u128;
            let (flags, max_raw) = if (range as u128) < domain {
                let mr = u32::try_from(max_raw_u128).ok()?;
                ("BitWindowSlotFlags::CHECK_RANGE", mr)
            } else {
                let mr = if max_raw_u128 > u32::MAX as u128 {
                    u32::MAX
                } else {
                    max_raw_u128 as u32
                };
                ("BitWindowSlotFlags::NONE", mr)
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
            Some(UperBitWindowSlotInfo {
                lb,
                max_raw,
                bit_width: w,
                slot_kind,
                flags,
            })
        }
        TypeKind::Enumerated => {
            if d.regime() != Some(UperRegime::ConstrainedBitField)
                || !(1..=32).contains(&d.bit_width)
                || d.payload_count < 2
            {
                return None;
            }
            let w = d.bit_width;
            let domain = 1u64 << w;
            let root_cnt = u64::from(d.payload_count);
            let max_raw = (root_cnt - 1) as u32;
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
            Some(UperBitWindowSlotInfo {
                lb: 0,
                max_raw,
                bit_width: w,
                slot_kind,
                flags,
            })
        }
        TypeKind::BitString => {
            let bits = is_inline_bit_string(ctx.tables, concrete)?;
            if !(1..=64).contains(&bits) {
                return None;
            }
            let slot_kind = if bits <= 8 {
                "BitWindowSlotKind::U8"
            } else if bits <= 16 {
                "BitWindowSlotKind::U16"
            } else if bits <= 32 {
                "BitWindowSlotKind::U32"
            } else {
                "BitWindowSlotKind::U64"
            };
            let max_raw = if bits >= 32 {
                u32::MAX
            } else {
                ((1u64 << bits) - 1) as u32
            };
            Some(UperBitWindowSlotInfo {
                lb: 0,
                max_raw,
                bit_width: bits as u8,
                slot_kind,
                flags: "BitWindowSlotFlags::NONE",
            })
        }
        _ => None,
    }
}

pub(super) enum UperFieldMapping {
    /// Inline zero-IR primitive (`Bool`, `InlineBytes`, `FastRootEnumU32`, `FastExtEnum`,
    /// `FastFixedBits*`, `FastConstrained*`).
    FastInline {
        storage_kind: &'static str,
        aux: u16,
        type_id_expr: String,
    },
    /// Rare primitive requiring a pruned `IR_UPER_TYPES` descriptor lookup.
    DirectIr { storage_kind: &'static str, aux: u16 },
    Null,
    OpenTypeSlice,
    NestedStruct { struct_idx: u16 },
    Choice { choice_idx: u16 },
    SeqOfTableStruct {
        elem_struct_idx: u16,
        flags: u8,
        lb: u32,
        ub: u32,
    },
    BatchConstrainedInt {
        lb: i32,
        ub: i32,
        size_lb: u32,
        size_ub: u32,
        elem_bits: u8,
        elem_kind: u8,
        flags: u8,
    },
    Custom,
}

pub(super) fn classify_uper_table_field(
    ctx: &UperEmitCtx<'_, '_, '_>,
    field_tid: TypeId,
    boxed: bool,
) -> UperFieldMapping {
    if boxed {
        return UperFieldMapping::Custom;
    }
    let concrete = resolve_alias(ctx.tables, field_tid);
    let Some(desc) = ctx.tables.uper_type(concrete) else {
        return UperFieldMapping::Custom;
    };
    let Some(kind) = desc.type_kind() else {
        return UperFieldMapping::Custom;
    };
    match kind {
        TypeKind::Boolean => UperFieldMapping::FastInline {
            storage_kind: "FieldStorageKind::Bool",
            aux: 0,
            type_id_expr: "TypeId::INVALID".to_owned(),
        },
        TypeKind::Null => UperFieldMapping::Null,
        TypeKind::Integer => {
            let scalar = int_scalar_for(ctx.tables, concrete);
            if !desc.is_extensible() && desc.payload_start == NO_PAYLOAD {
                if let Some((lb128, ub128)) = int_constrained_bounds(ctx.tables, concrete) {
                    if let (Ok(lb16), Some(range128)) = (
                        i16::try_from(lb128),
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
                                return UperFieldMapping::FastInline {
                                    storage_kind: sk,
                                    aux: lb16 as u16,
                                    type_id_expr: format!("TypeId::new({})", range128 as u32),
                                };
                            }
                        }
                    }
                }
            }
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
            UperFieldMapping::DirectIr {
                storage_kind: sk,
                aux: 0,
            }
        }
        TypeKind::Enumerated => {
            // Non-extensible enums use adaptive `#[repr(u8/u16/u32)]`; extensible root-only enums
            // (`ext_count == 0`) are `#[repr(C, u16)]` with `UnknownExt(u32) = root_count`.
            if !desc.is_extensible() {
                let root_cnt = u32::from(desc.payload_count);
                let (storage_kind, aux, type_id_expr) = match non_ext_enum_repr_bits(root_cnt as usize) {
                    8 => (
                        "FieldStorageKind::FastRootEnumU8",
                        root_cnt as u16,
                        "TypeId::INVALID".to_owned(),
                    ),
                    16 => {
                        let aux = if root_cnt <= u16::MAX as u32 { root_cnt as u16 } else { 0 };
                        (
                            "FieldStorageKind::FastRootEnumU16",
                            aux,
                            format!("TypeId::new({root_cnt})"),
                        )
                    }
                    _ => (
                        "FieldStorageKind::FastRootEnumU32",
                        if root_cnt > 0 && root_cnt <= u16::MAX as u32 {
                            root_cnt as u16
                        } else {
                            0
                        },
                        format!("TypeId::new({root_cnt})"),
                    ),
                };
                UperFieldMapping::FastInline {
                    storage_kind,
                    aux,
                    type_id_expr,
                }
            } else if desc.ext_count == 0 && desc.payload_count < u16::MAX {
                UperFieldMapping::FastInline {
                    storage_kind: "FieldStorageKind::FastExtEnum",
                    aux: desc.payload_count,
                    type_id_expr: "TypeId::INVALID".to_owned(),
                }
            } else {
                UperFieldMapping::Custom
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
                    UperFieldMapping::FastInline {
                        storage_kind: sk,
                        aux: bits as u16,
                        type_id_expr: "TypeId::INVALID".to_owned(),
                    }
                } else {
                    UperFieldMapping::DirectIr {
                        storage_kind: "FieldStorageKind::U128",
                        aux: 0,
                    }
                }
            } else {
                UperFieldMapping::DirectIr {
                    storage_kind: "FieldStorageKind::BitSlice",
                    aux: 0,
                }
            }
        }
        TypeKind::OctetString => {
            if let Some(n) = is_inline_octet_string(ctx.tables, concrete) {
                UperFieldMapping::FastInline {
                    storage_kind: "FieldStorageKind::InlineBytes",
                    aux: n as u16,
                    type_id_expr: "TypeId::INVALID".to_owned(),
                }
            } else {
                UperFieldMapping::DirectIr {
                    storage_kind: "FieldStorageKind::ByteSlice",
                    aux: 0,
                }
            }
        }
        TypeKind::NumericString
        | TypeKind::PrintableString
        | TypeKind::VisibleString
        | TypeKind::IA5String
        | TypeKind::Utf8String => UperFieldMapping::DirectIr {
            storage_kind: "FieldStorageKind::StrSlice",
            aux: 0,
        },
        TypeKind::OpenType if open_type_ioc_set(ctx.tables, concrete).is_none() => {
            UperFieldMapping::OpenTypeSlice
        }
        TypeKind::Sequence | TypeKind::Set => {
            if let Some(&child_idx) = ctx.struct_indices.get(&concrete) {
                UperFieldMapping::NestedStruct {
                    struct_idx: child_idx as u16,
                }
            } else {
                UperFieldMapping::Custom
            }
        }
        TypeKind::Choice => {
            if let Some(&choice_idx) = ctx.choice_indices.get(&concrete) {
                if let Ok(cidx_u16) = u16::try_from(choice_idx) {
                    return UperFieldMapping::Choice {
                        choice_idx: cidx_u16,
                    };
                }
            }
            UperFieldMapping::Custom
        }
        TypeKind::SequenceOf | TypeKind::SetOf => {
            let is_static_cap =
                desc.storage() == Some(StorageRepr::StaticCapVec) && desc.static_cap > 0;
            let elem_tid = TypeId::new(desc.payload_start);
            let elem_boxed = ctx.plan.is_boxed(concrete, BoxEdge::SeqOfElem);
            if !is_static_cap && !elem_boxed {
                let elem_concrete = resolve_alias(ctx.tables, elem_tid);
                let (size_lb, size_ub_opt, size_ext) = size_bounds_of(ctx.tables, concrete);
                if size_ub_opt != Some(u32::MAX) {
                    let size_ub = size_ub_opt.unwrap_or(u32::MAX);
                    // 1a. Direct 6-ISA SIMD `BatchBool` (`elem_kind = 4`) for `&'a [bool]` and
                    //     transparent 1-field `#[repr(C)]` `bool` wrapper structs (e.g., LTE
                    //     `InterFreqBandInfo` / `InterRatBandInfo` 32x32 gap matrices)!
                    if crate::codegen::planner::is_batch_bool_elem(ctx.tables, elem_concrete)
                        .is_some()
                    {
                        let flags = if size_ext { 1u8 } else { 0u8 };
                        return UperFieldMapping::BatchConstrainedInt {
                            lb: 0,
                            ub: 1,
                            size_lb,
                            size_ub,
                            elem_bits: 1,
                            elem_kind: 4,
                            flags,
                        };
                    }

                    // 1b. Direct 6-ISA SIMD `BatchConstrainedInt` for `&'a [u8|u16|i8|i16]`!
                    if let Some(edesc) = ctx.tables.uper_type(elem_concrete) {
                        if edesc.type_kind() == Some(TypeKind::Integer)
                            && !edesc.is_extensible()
                            && edesc.payload_start == NO_PAYLOAD
                            && edesc.regime() == Some(UperRegime::ConstrainedBitField)
                            && (1..=16).contains(&edesc.bit_width)
                        {
                            let elem_kind = match int_scalar_for(ctx.tables, elem_concrete) {
                                IntScalar::U8 => Some(0u8),
                                IntScalar::U16 => Some(1u8),
                                IntScalar::I8 => Some(2u8),
                                IntScalar::I16 => Some(3u8),
                                _ => None,
                            };
                            if let (Some(ek), Some((elb128, eub128))) =
                                (elem_kind, int_constrained_bounds(ctx.tables, elem_concrete))
                            {
                                if let (Ok(elb), Ok(eub)) =
                                    (i32::try_from(elb128), i32::try_from(eub128))
                                {
                                    let flags = if size_ext { 1u8 } else { 0u8 };
                                    return UperFieldMapping::BatchConstrainedInt {
                                        lb: elb,
                                        ub: eub,
                                        size_lb,
                                        size_ub,
                                        elem_bits: edesc.bit_width,
                                        elem_kind: ek,
                                        flags,
                                    };
                                }
                            }
                        }
                    }

                    // 2. Direct `SeqOfTableStruct` for `&'a [TableStruct | TableChoice]` (zero custom thunk)!
                    if ctx.plan.batch_struct_of(concrete).is_none() {
                        if let Some(&elem_sidx) = ctx.struct_indices.get(&elem_concrete) {
                            if let Ok(elem_u16) = u16::try_from(elem_sidx) {
                                let mut flags = 0u8;
                                if size_ext {
                                    flags |= 1 << 0;
                                }
                                if ctx.plan.is_recursive(elem_concrete) {
                                    flags |= 1 << 1;
                                }
                                return UperFieldMapping::SeqOfTableStruct {
                                    elem_struct_idx: elem_u16,
                                    flags,
                                    lb: size_lb,
                                    ub: size_ub,
                                };
                            }
                        } else if let Some(&elem_cidx) = ctx.choice_indices.get(&elem_concrete) {
                            if let Ok(elem_u16) = u16::try_from(elem_cidx) {
                                let mut flags = 1 << 2; // SeqOfTableFlags::IS_CHOICE
                                if size_ext {
                                    flags |= 1 << 0;
                                }
                                return UperFieldMapping::SeqOfTableStruct {
                                    elem_struct_idx: elem_u16,
                                    flags,
                                    lb: size_lb,
                                    ub: size_ub,
                                };
                            }
                        }
                    }
                }
            }
            UperFieldMapping::Custom
        }
        _ => UperFieldMapping::Custom,
    }
}

/// Resolves `(storage_kind, aux_idx, type_id_expr)` for any Table-mode UPER field/variant.
pub(super) fn resolve_uper_field_tuple(
    ctx: &mut UperEmitCtx<'_, '_, '_>,
    field_tid: TypeId,
    boxed: bool,
) -> (&'static str, u16, String) {
    match classify_uper_table_field(ctx, field_tid, boxed) {
        UperFieldMapping::FastInline {
            storage_kind,
            aux,
            type_id_expr,
        } => (storage_kind, aux, type_id_expr),
        UperFieldMapping::DirectIr { storage_kind, aux } => {
            let rt_tid = ctx.register_runtime_uper_type(field_tid);
            (storage_kind, aux, format!("TypeId::new({})", rt_tid.as_u32()))
        }
        UperFieldMapping::Null => ("FieldStorageKind::Null", 0, "TypeId::INVALID".to_owned()),
        UperFieldMapping::OpenTypeSlice => (
            "FieldStorageKind::OpenTypeSlice",
            0,
            "TypeId::INVALID".to_owned(),
        ),
        UperFieldMapping::NestedStruct { struct_idx } => (
            "FieldStorageKind::NestedStruct",
            struct_idx,
            "TypeId::INVALID".to_owned(),
        ),
        UperFieldMapping::Choice { choice_idx } => (
            "FieldStorageKind::Choice",
            choice_idx,
            "TypeId::INVALID".to_owned(),
        ),
        UperFieldMapping::SeqOfTableStruct {
            elem_struct_idx,
            flags,
            lb,
            ub,
        } => {
            if let Some(desc_idx) = ctx.register_seq_of_table(elem_struct_idx, flags, lb, ub) {
                (
                    "FieldStorageKind::SeqOfTableStruct",
                    desc_idx,
                    "TypeId::INVALID".to_owned(),
                )
            } else {
                let cb_idx = ctx.register_custom_entry(field_tid, boxed);
                (
                    "FieldStorageKind::Custom",
                    cb_idx,
                    "TypeId::INVALID".to_owned(),
                )
            }
        }
        UperFieldMapping::BatchConstrainedInt {
            lb,
            ub,
            size_lb,
            size_ub,
            elem_bits,
            elem_kind,
            flags,
        } => {
            if let Some(desc_idx) =
                ctx.register_batch_int(lb, ub, size_lb, size_ub, elem_bits, elem_kind, flags)
            {
                (
                    "FieldStorageKind::BatchConstrainedInt",
                    desc_idx,
                    "TypeId::INVALID".to_owned(),
                )
            } else {
                let cb_idx = ctx.register_custom_entry(field_tid, boxed);
                (
                    "FieldStorageKind::Custom",
                    cb_idx,
                    "TypeId::INVALID".to_owned(),
                )
            }
        }
        UperFieldMapping::Custom => {
            let cb_idx = ctx.register_custom_entry(field_tid, boxed);
            (
                "FieldStorageKind::Custom",
                cb_idx,
                "TypeId::INVALID".to_owned(),
            )
        }
    }
}

/// Resolves `(storage_kind, aux_idx, type_id_expr)` for a member of a Table-mode UPER `SEQUENCE`/`SET`,
/// routing keyed `OpenType` members to `FieldStorageKind::KeyedOpenType` (`IocTableLayout`).
pub(super) fn resolve_uper_seq_member_tuple(
    ctx: &mut UperEmitCtx<'_, '_, '_>,
    parent_tid: TypeId,
    member_offset: usize,
    field_tid: TypeId,
    boxed: bool,
) -> (&'static str, u16, String) {
    if !boxed {
        if let Some((key_idx, _sid)) = seq_member_open_type_key(ctx.tables, parent_tid, member_offset)
        {
            let ot_tid = resolve_alias(ctx.tables, field_tid);
            if let Some(ioc_idx) = ctx.register_pending_ioc(parent_tid, key_idx, ot_tid) {
                return (
                    "FieldStorageKind::KeyedOpenType",
                    ioc_idx,
                    "TypeId::INVALID".to_owned(),
                );
            }
        }
    }
    resolve_uper_field_tuple(ctx, field_tid, boxed)
}

