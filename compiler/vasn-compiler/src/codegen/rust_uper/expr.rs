#![allow(unused_imports)]

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

use vasn_ir::{
    AlphabetId, EmitMode, IrTables, MemberEntry, NO_PAYLOAD, StorageRepr, TypeFlags, TypeId,
    TypeKind, UperRegime, UperTypeDesc,
};

use crate::codegen::ir_query::{
    IntScalar, bit_string_scalar, int_constrained_bounds, int_scalar_for, is_inline_bit_string,
    is_inline_octet_string, resolve_alias, size_bounds_of,
};
use crate::codegen::model::BoxEdge;
use crate::codegen::opt::{FusedBitField, FusedBitKind};
use crate::codegen::rust_common::{rust_type_expr, to_snake_case};


use super::*;
use super::choice::*;
use super::seq::*;
use super::table_builder::*;
use super::table_classify::*;

// ---------------------------------------------------------------------------
// Generic UPER Value Decode / Encode Expression & In-Place Statement Emitters
// ---------------------------------------------------------------------------

/// Emits a zero-copy in-place decode statement writing directly into `dst_ptr: *mut TargetTy`.
///
/// Composite types (`SEQUENCE`, `SET`, `CHOICE`) delegate directly to `{Name}::__decode_into`,
/// `boxed` (`&'a T`) fields allocate uninitialized storage in `arena` and decode in place,
/// `SEQUENCE OF` / `SET OF` Pool slices use `__vasn_decode_slice_into`, and `StaticCapVec`
/// (`FixedVec<T, CAP>`) decodes elements directly into inline slots — zero large stack copies.
pub(super) fn emit_decode_into_stmt(
    ctx: &UperEmitCtx<'_, '_, '_>,
    raw_tid: TypeId,
    boxed: bool,
    dst_ptr: &str,
    reader: &str,
    arena: &str,
) -> String {
    let tid = resolve_alias(ctx.tables, raw_tid);
    if boxed {
        let inner_ty =
            rust_type_expr(ctx.tables, &ctx.plan.model, ctx.names, raw_tid, false, "'a");
        let inner_stmt = emit_decode_unboxed_into_stmt(ctx, tid, "__p", reader, arena);
        return format!(
            "{{ let __p = {arena}.alloc_uninit_ptr::<{inner_ty}>()?; {inner_stmt} /* SAFETY: `__p` was initialized in `arena` for `'a`; `{dst_ptr}` is aligned and writable. */ unsafe {{ ({dst_ptr}).write(&*__p); }} }}"
        );
    }
    emit_decode_unboxed_into_stmt(ctx, tid, dst_ptr, reader, arena)
}

pub(super) fn emit_decode_unboxed_into_stmt(
    ctx: &UperEmitCtx<'_, '_, '_>,
    tid: TypeId,
    dst_ptr: &str,
    reader: &str,
    arena: &str,
) -> String {
    let Some(desc) = ctx.tables.uper_type(tid) else {
        return format!("unsafe {{ ({dst_ptr}).write(()); }}");
    };
    let Some(kind) = desc.type_kind() else {
        return format!("unsafe {{ ({dst_ptr}).write(()); }}");
    };
    match kind {
        TypeKind::Null | TypeKind::Alias => format!("unsafe {{ ({dst_ptr}).write(()); }}"),
        TypeKind::Sequence | TypeKind::Set | TypeKind::Choice => {
            let name = ctx.names.type_name(tid);
            format!(
                "/* SAFETY: `{dst_ptr}` is aligned and writable for `{name}`. */ unsafe {{ {name}::__decode_into({reader}, {arena}, {dst_ptr})?; }}"
            )
        }
        TypeKind::SequenceOf | TypeKind::SetOf => {
            let is_static_cap =
                desc.storage() == Some(StorageRepr::StaticCapVec) && desc.static_cap > 0;
            if is_static_cap
                && ctx
                    .plan
                    .opt
                    .batch_int_of(ctx.tables, tid)
                    .filter(|bi| bi.unrolled_supported)
                    .is_none()
                && ctx.plan.schedule.active_batch_struct_of(tid).is_none()
            {
                let elem_tid = TypeId::new(desc.payload_start);
                let elem_boxed = ctx.plan.model.is_boxed(tid, BoxEdge::SeqOfElem);
                let cap = desc.static_cap;
                let len_decode = uper_seq_of_len_decode_expr(ctx, tid, reader);
                let elem_stmt =
                    emit_decode_into_stmt(ctx, elem_tid, elem_boxed, "__elem_slot", reader, arena);
                format!(
                    "{{ let __cnt = {len_decode}; if __cnt > {cap} {{ return Err(CodecError::CapacityExceeded); }} let __fv_dst = {dst_ptr}; /* SAFETY: `__fv_dst` is aligned and writable for `FixedVec`. */ unsafe {{ FixedVec::write_empty_at(__fv_dst); }} for __i in 0..__cnt {{ /* SAFETY: `__i < __cnt <= {cap}`. */ let __elem_slot = unsafe {{ FixedVec::elem_ptr_at(__fv_dst, __i) }}; {elem_stmt} /* SAFETY: Elements `0..=__i` are initialized. */ unsafe {{ FixedVec::set_len_at(__fv_dst, (__i + 1) as u16); }} }} }}"
                )
            } else {
                let expr = emit_decode_uper_seq_of(ctx, tid, reader, arena);
                format!(
                    "{{ let __v = {expr}; /* SAFETY: `{dst_ptr}` is aligned and writable. */ unsafe {{ ({dst_ptr}).write(__v); }} }}"
                )
            }
        }
        _ => {
            let expr = emit_decode_unboxed_expr(ctx, tid, reader, arena);
            format!(
                "{{ let __v = {expr}; /* SAFETY: `{dst_ptr}` is aligned and writable. */ unsafe {{ ({dst_ptr}).write(__v); }} }}"
            )
        }
    }
}

pub(super) fn emit_decode_value_expr(
    ctx: &UperEmitCtx<'_, '_, '_>,
    raw_tid: TypeId,
    boxed: bool,
    reader: &str,
    arena: &str,
) -> String {
    let tid = resolve_alias(ctx.tables, raw_tid);
    if boxed {
        let inner_ty =
            rust_type_expr(ctx.tables, &ctx.plan.model, ctx.names, raw_tid, false, "'a");
        let inner_stmt = emit_decode_unboxed_into_stmt(ctx, tid, "__p", reader, arena);
        format!(
            "{{ let __p = {arena}.alloc_uninit_ptr::<{inner_ty}>()?; {inner_stmt} /* SAFETY: `__p` was initialized in `arena` for `'a`. */ unsafe {{ &*__p }} }}"
        )
    } else {
        emit_decode_unboxed_expr(ctx, tid, reader, arena)
    }
}

pub(super) fn emit_decode_unboxed_expr(
    ctx: &UperEmitCtx<'_, '_, '_>,
    tid: TypeId,
    reader: &str,
    arena: &str,
) -> String {
    let Some(desc) = ctx.tables.uper_type(tid) else {
        return "()".to_owned();
    };
    let Some(kind) = desc.type_kind() else {
        return "()".to_owned();
    };
    match kind {
        TypeKind::Boolean => format!("decode_bool({reader})?"),
        TypeKind::Null => "()".to_owned(),
        TypeKind::Integer => emit_decode_uper_int(ctx.tables, desc, tid, reader),
        TypeKind::Enumerated => {
            let name = ctx.names.type_name(tid);
            format!("{name}::decode({reader}, {arena})?")
        }
        TypeKind::Sequence | TypeKind::Set | TypeKind::Choice => {
            let name = ctx.names.type_name(tid);
            format!(
                "{{ let mut __tmp = core::mem::MaybeUninit::<{name}>::uninit(); unsafe {{ {name}::__decode_into({reader}, {arena}, __tmp.as_mut_ptr())?; __tmp.assume_init() }} }}"
            )
        }
        TypeKind::BitString => {
            if let Some(bits) = is_inline_bit_string(ctx.tables, tid) {
                let scalar = bit_string_scalar(bits);
                if bits <= 64 {
                    format!("decode_bit_string_fixed_u64({reader}, {bits})? as {scalar}")
                } else {
                    format!("decode_bit_string_fixed_u128({reader}, {bits})?")
                }
            } else {
                let (lb, ub, ext) = size_bounds_of(ctx.tables, tid);
                format!(
                    "decode_bit_string_slice({reader}, {arena}, {lb}, {}, {ext})?",
                    fmt_opt_usize(ub)
                )
            }
        }
        TypeKind::OctetString => {
            if let Some(n) = is_inline_octet_string(ctx.tables, tid) {
                format!("decode_octet_string_fixed::<{n}>({reader})?")
            } else {
                let (lb, ub, ext) = size_bounds_of(ctx.tables, tid);
                format!(
                    "decode_octet_string_slice({reader}, {arena}, {lb}, {}, {ext})?",
                    fmt_opt_usize(ub)
                )
            }
        }
        TypeKind::Utf8String | TypeKind::OtherString => {
            format!("decode_utf8_string({reader}, {arena})?")
        }
        TypeKind::NumericString
        | TypeKind::PrintableString
        | TypeKind::VisibleString
        | TypeKind::IA5String => {
            let (lb, ub, ext) = size_bounds_of(ctx.tables, tid);
            let new_tid = ctx.plan.model.compact.old_to_new_tid[&tid];
            let compact_desc = ctx.plan.model.compact.uper_types[new_tid.index()];
            if compact_desc.payload_start != NO_PAYLOAD {
                let aid = AlphabetId::new(compact_desc.payload_start).as_u32();
                format!(
                    "decode_custom_alphabet_string({reader}, {arena}, SCHEMA_IR.alphabet(AlphabetId::new({aid})).ok_or(CodecError::InvalidLayout)?, SCHEMA_IR.alphabet_chars_slice(AlphabetId::new({aid})).ok_or(CodecError::InvalidLayout)?, {lb}, {}, {ext})?",
                    fmt_opt_usize(ub)
                )
            } else {
                let km = uper_known_multiplier_expr(kind);
                format!(
                    "decode_known_multiplier_string({reader}, {arena}, {km}, {lb}, {}, {ext})?",
                    fmt_opt_usize(ub)
                )
            }
        }
        TypeKind::BmpString | TypeKind::UniversalString => {
            format!("decode_utf8_string({reader}, {arena})?")
        }
        TypeKind::ObjectIdentifier
        | TypeKind::RelativeOid
        | TypeKind::Real
        | TypeKind::External => {
            format!("decode_octet_string_slice({reader}, {arena}, 0, None, false)?")
        }
        TypeKind::OpenType => format!("decode_open_type_slice({reader}, {arena})?"),
        TypeKind::SequenceOf | TypeKind::SetOf => {
            emit_decode_uper_seq_of(ctx, tid, reader, arena)
        }
        TypeKind::Alias => "()".to_owned(),
    }
}

pub(super) fn emit_decode_uper_int(
    tables: &IrTables<'_>,
    desc: &UperTypeDesc,
    tid: TypeId,
    reader: &str,
) -> String {
    let scalar_kind = int_scalar_for(tables, tid);
    let scalar = scalar_kind.as_str();
    let ext = desc.is_extensible();
    match desc.regime() {
        Some(UperRegime::ZeroBits) => {
            let lb =
                int_constrained_bounds(tables, tid).map_or(desc.lb_or_aux as i128, |(l, _)| l);
            if ext {
                format!(
                    "{{ if decode_bool({reader})? {{ decode_unconstrained_int_i128({reader})? as {scalar} }} else {{ {lb}i128 as {scalar} }} }}"
                )
            } else {
                format!("{lb}i128 as {scalar}")
            }
        }
        Some(UperRegime::ConstrainedBitField) => {
            if desc.payload_start != NO_PAYLOAD {
                let wr = tables.wide_ranges[desc.payload_start as usize];
                if ext {
                    format!(
                        "{{ if decode_bool({reader})? {{ decode_unconstrained_int_i128({reader})? as {scalar} }} else {{ decode_wide_constrained_int({reader}, {}i128, {}i128)? as {scalar} }} }}",
                        wr.lb, wr.ub
                    )
                } else {
                    format!(
                        "decode_wide_constrained_int({reader}, {}i128, {}i128)? as {scalar}",
                        wr.lb, wr.ub
                    )
                }
            } else {
                let lb = desc.lb_or_aux;
                let range = desc.range_or_ub as u64;
                if ext {
                    format!("decode_extensible_int({reader}, {lb}, {range})? as {scalar}")
                } else {
                    format!("decode_constrained_int({reader}, {lb}, {range})? as {scalar}")
                }
            }
        }
        Some(UperRegime::SemiConstrained) => {
            if desc.payload_start != NO_PAYLOAD {
                let wr = tables.wide_ranges[desc.payload_start as usize];
                if ext {
                    format!(
                        "{{ if decode_bool({reader})? {{ decode_unconstrained_int_i128({reader})? as {scalar} }} else {{ decode_semi_constrained_int_i128({reader}, {}i128)? as {scalar} }} }}",
                        wr.lb
                    )
                } else {
                    format!(
                        "decode_semi_constrained_int_i128({reader}, {}i128)? as {scalar}",
                        wr.lb
                    )
                }
            } else if scalar_kind == IntScalar::I128 {
                let lb = desc.lb_or_aux as i128;
                if ext {
                    format!(
                        "{{ if decode_bool({reader})? {{ decode_unconstrained_int_i128({reader})? as {scalar} }} else {{ decode_semi_constrained_int_i128({reader}, {lb}i128)? as {scalar} }} }}"
                    )
                } else {
                    format!("decode_semi_constrained_int_i128({reader}, {lb}i128)? as {scalar}")
                }
            } else {
                let lb = desc.lb_or_aux;
                if ext {
                    format!(
                        "{{ if decode_bool({reader})? {{ decode_unconstrained_int({reader})? as {scalar} }} else {{ decode_semi_constrained_int({reader}, {lb})? as {scalar} }} }}"
                    )
                } else {
                    format!("decode_semi_constrained_int({reader}, {lb})? as {scalar}")
                }
            }
        }
        Some(UperRegime::NormallySmall) => {
            format!("decode_normally_small_nonneg_int({reader})? as {scalar}")
        }
        _ => {
            if scalar_kind == IntScalar::I128 {
                if ext {
                    format!(
                        "{{ let _ = decode_bool({reader})?; decode_unconstrained_int_i128({reader})? as {scalar} }}"
                    )
                } else {
                    format!("decode_unconstrained_int_i128({reader})? as {scalar}")
                }
            } else if ext {
                format!(
                    "{{ let _ = decode_bool({reader})?; decode_unconstrained_int({reader})? as {scalar} }}"
                )
            } else {
                format!("decode_unconstrained_int({reader})? as {scalar}")
            }
        }
    }
}

pub(super) fn uper_seq_of_len_decode_expr(
    ctx: &UperEmitCtx<'_, '_, '_>,
    tid: TypeId,
    reader: &str,
) -> String {
    let (lb, ub, ext) = size_bounds_of(ctx.tables, tid);
    match ub {
        Some(u) if u < 65536 => {
            let root_len = if lb == u {
                format!("{u}usize")
            } else {
                format!("decode_length_constrained({reader}, {lb}, {u})?")
            };
            if ext {
                format!(
                    "if decode_bool({reader})? {{ match decode_length_unconstrained({reader})? {{ LengthDeterminant::Complete(n) => n, LengthDeterminant::Fragment(_) => return Err(CodecError::InvalidFragmentation) }} }} else {{ {root_len} }}"
                )
            } else {
                root_len
            }
        }
        _ => {
            let uncons = format!(
                "match decode_length_unconstrained({reader})? {{ LengthDeterminant::Complete(n) => n, LengthDeterminant::Fragment(_) => return Err(CodecError::InvalidFragmentation) }}"
            );
            if ext {
                format!("{{ let _ = decode_bool({reader})?; {uncons} }}")
            } else {
                uncons
            }
        }
    }
}

pub(super) fn emit_decode_uper_seq_of(
    ctx: &UperEmitCtx<'_, '_, '_>,
    tid: TypeId,
    reader: &str,
    arena: &str,
) -> String {
    let desc = ctx.tables.uper_types[tid.index()];
    let elem_tid = TypeId::new(desc.payload_start);
    let elem_boxed = ctx.plan.model.is_boxed(tid, BoxEdge::SeqOfElem);
    let is_static_cap =
        desc.storage() == Some(StorageRepr::StaticCapVec) && desc.static_cap > 0;
    let cap = desc.static_cap;
    let elem_ty =
        rust_type_expr(ctx.tables, &ctx.plan.model, ctx.names, elem_tid, elem_boxed, "'a");
    let len_decode = uper_seq_of_len_decode_expr(ctx, tid, reader);

    // 6-ISA SIMD `BatchBool` specialization for `&'a [bool]` & 1-field `bool` wrapper structs!
    if let Some(bb) = ctx.plan.opt.batch_bool_of(ctx.tables, tid) {
        return if bb.direct_bool {
            format!("{{ let __cnt = {len_decode}; decode_batch_bool({reader}, {arena}, __cnt)? }}")
        } else {
            format!(
                "{{ const _: () = assert!(core::mem::size_of::<{elem_ty}>() == 1 && core::mem::align_of::<{elem_ty}>() == 1); let __cnt = {len_decode}; unsafe {{ decode_batch_bool_transparent::<{elem_ty}>({reader}, {arena}, __cnt)? }} }}"
            )
        };
    }

    // SIMD `batch_int` specialization for homogeneous constrained-{u8,u16,i8,i16} `SEQUENCE OF`!
    if let Some(bi) = ctx
        .plan
        .opt
        .batch_int_of(ctx.tables, tid)
        .filter(|bi| bi.unrolled_supported)
    {
        let e_range = bi.range_u32();
        return match bi.scalar {
            IntScalar::U8 => format!(
                "{{ let __cnt = {len_decode}; decode_batch_constrained_u8({reader}, {arena}, __cnt, {}u8, {}u16)? }}",
                bi.lb as u8, e_range as u16
            ),
            IntScalar::U16 => format!(
                "{{ let __cnt = {len_decode}; decode_batch_constrained_u16({reader}, {arena}, __cnt, {}u16, {e_range}u32)? }}",
                bi.lb as u16
            ),
            IntScalar::I8 => format!(
                "{{ let __cnt = {len_decode}; decode_batch_constrained_i8({reader}, {arena}, __cnt, {}i8, {}u16)? }}",
                bi.lb as i8, e_range as u16
            ),
            IntScalar::I16 => format!(
                "{{ let __cnt = {len_decode}; decode_batch_constrained_i16({reader}, {arena}, __cnt, {}i16, {e_range}u32)? }}",
                bi.lb as i16
            ),
            _ => unreachable!(),
        };
    }

    // 2-layer SIMD `BatchStruct` specialization for fixed-width `1..=64`-bit struct `SEQUENCE OF`!
    if let Some(bs) = ctx.plan.schedule.active_batch_struct_of(tid) {
        let elem_name = ctx.names.type_name(bs.elem_tid);
        let stride = bs.stride_bits;
        return format!(
            "{{ let __cnt = {len_decode}; decode_batch_fixed_struct::<{elem_name}, {stride}, _>({reader}, {arena}, __cnt, {elem_name}::__from_bit_window)? }}"
        );
    }

    if is_static_cap {
        let elem_expr = emit_decode_value_expr(ctx, elem_tid, elem_boxed, reader, arena);
        format!(
            "{{ let __cnt = {len_decode}; let mut __fv: FixedVec<{elem_ty}, {cap}> = FixedVec::new(); for _ in 0..__cnt {{ __fv.push({elem_expr})?; }} __fv }}"
        )
    } else {
        let elem_stmt =
            emit_decode_into_stmt(ctx, elem_tid, elem_boxed, "__slot", reader, "__arena");
        format!(
            "{{ let __cnt = {len_decode}; __vasn_decode_slice_into({arena}, __cnt, |__arena, __slot: *mut {elem_ty}| {{ {elem_stmt} Ok(()) }})? }}"
        )
    }
}

pub(super) fn emit_encode_value_stmt(
    ctx: &UperEmitCtx<'_, '_, '_>,
    raw_tid: TypeId,
    boxed: bool,
    val_ref: &str,
    writer: &str,
    predictor: &str,
) -> String {
    let tid = resolve_alias(ctx.tables, raw_tid);
    let inner_ref = if boxed {
        format!("(*{val_ref})")
    } else {
        val_ref.to_owned()
    };
    let Some(desc) = ctx.tables.uper_type(tid) else {
        return String::new();
    };
    let Some(kind) = desc.type_kind() else {
        return String::new();
    };
    match kind {
        TypeKind::Boolean => format!("encode_bool({writer}, *{inner_ref})?;"),
        TypeKind::Null => String::new(),
        TypeKind::Integer => emit_encode_uper_int(ctx.tables, desc, tid, &inner_ref, writer),
        TypeKind::Enumerated | TypeKind::Sequence | TypeKind::Set | TypeKind::Choice => {
            format!("({inner_ref}).encode({writer}, {predictor})?;")
        }
        TypeKind::BitString => {
            if let Some(bits) = is_inline_bit_string(ctx.tables, tid) {
                if bits <= 64 {
                    format!("encode_bit_string_fixed_u64({writer}, {bits}, (*{inner_ref}) as u64)?;")
                } else {
                    format!("encode_bit_string_fixed_u128({writer}, {bits}, *{inner_ref})?;")
                }
            } else {
                let (lb, ub, ext) = size_bounds_of(ctx.tables, tid);
                format!(
                    "encode_bit_string_slice({writer}, *{inner_ref}, {lb}, {}, {ext})?;",
                    fmt_opt_usize(ub)
                )
            }
        }
        TypeKind::OctetString => {
            if is_inline_octet_string(ctx.tables, tid).is_some() {
                format!("encode_octet_string_fixed({writer}, {inner_ref})?;")
            } else {
                let (lb, ub, ext) = size_bounds_of(ctx.tables, tid);
                format!(
                    "encode_octet_string_slice({writer}, {inner_ref}, {lb}, {}, {ext})?;",
                    fmt_opt_usize(ub)
                )
            }
        }
        TypeKind::Utf8String
        | TypeKind::OtherString
        | TypeKind::BmpString
        | TypeKind::UniversalString => {
            format!("encode_utf8_string({writer}, {inner_ref})?;")
        }
        TypeKind::NumericString
        | TypeKind::PrintableString
        | TypeKind::VisibleString
        | TypeKind::IA5String => {
            let (lb, ub, ext) = size_bounds_of(ctx.tables, tid);
            let new_tid = ctx.plan.model.compact.old_to_new_tid[&tid];
            let compact_desc = ctx.plan.model.compact.uper_types[new_tid.index()];
            if compact_desc.payload_start != NO_PAYLOAD {
                let aid = AlphabetId::new(compact_desc.payload_start).as_u32();
                format!(
                    "encode_custom_alphabet_string({writer}, SCHEMA_IR.alphabet(AlphabetId::new({aid})).ok_or(CodecError::InvalidLayout)?, SCHEMA_IR.alphabet_chars_slice(AlphabetId::new({aid})).ok_or(CodecError::InvalidLayout)?, {inner_ref}, {lb}, {}, {ext})?;",
                    fmt_opt_usize(ub)
                )
            } else {
                let km = uper_known_multiplier_expr(kind);
                format!(
                    "encode_known_multiplier_string({writer}, {km}, {inner_ref}, {lb}, {}, {ext})?;",
                    fmt_opt_usize(ub)
                )
            }
        }
        TypeKind::ObjectIdentifier
        | TypeKind::RelativeOid
        | TypeKind::Real
        | TypeKind::External => {
            format!("encode_octet_string_slice({writer}, {inner_ref}, 0, None, false)?;")
        }
        TypeKind::OpenType => format!("encode_open_type_raw({writer}, {inner_ref})?;"),
        TypeKind::SequenceOf | TypeKind::SetOf => {
            emit_encode_uper_seq_of(ctx, tid, &inner_ref, writer, predictor)
        }
        TypeKind::Alias => String::new(),
    }
}

pub(super) fn emit_encode_uper_int(
    tables: &IrTables<'_>,
    desc: &UperTypeDesc,
    tid: TypeId,
    val_ref: &str,
    writer: &str,
) -> String {
    let scalar_kind = int_scalar_for(tables, tid);
    let ext = desc.is_extensible();
    match desc.regime() {
        Some(UperRegime::ZeroBits) => {
            let lb =
                int_constrained_bounds(tables, tid).map_or(desc.lb_or_aux as i128, |(l, _)| l);
            if ext {
                format!(
                    "{{ let __v = (*{val_ref}) as i128; if __v == {lb}i128 {{ encode_bool({writer}, false)?; }} else {{ encode_bool({writer}, true)?; encode_unconstrained_int_i128({writer}, __v)?; }} }}"
                )
            } else {
                format!(
                    "if ((*{val_ref}) as i128) != {lb}i128 {{ return Err(CodecError::InvalidConstraint); }}"
                )
            }
        }
        Some(UperRegime::ConstrainedBitField) => {
            if desc.payload_start != NO_PAYLOAD {
                let wr = tables.wide_ranges[desc.payload_start as usize];
                if ext {
                    format!(
                        "{{ let __v = (*{val_ref}) as i128; if __v >= {}i128 && __v <= {}i128 {{ encode_bool({writer}, false)?; encode_wide_constrained_int({writer}, {}i128, {}i128, __v)?; }} else {{ encode_bool({writer}, true)?; encode_unconstrained_int_i128({writer}, __v)?; }} }}",
                        wr.lb, wr.ub, wr.lb, wr.ub
                    )
                } else {
                    format!(
                        "encode_wide_constrained_int({writer}, {}i128, {}i128, (*{val_ref}) as i128)?;",
                        wr.lb, wr.ub
                    )
                }
            } else {
                let lb = desc.lb_or_aux;
                let range = desc.range_or_ub as u64;
                if ext {
                    format!(
                        "encode_extensible_int({writer}, {lb}, {range}, (*{val_ref}) as i64)?;"
                    )
                } else {
                    format!(
                        "encode_constrained_int({writer}, {lb}, {range}, (*{val_ref}) as i64)?;"
                    )
                }
            }
        }
        Some(UperRegime::SemiConstrained) => {
            if desc.payload_start != NO_PAYLOAD {
                let wr = tables.wide_ranges[desc.payload_start as usize];
                if ext {
                    format!(
                        "{{ let __v = (*{val_ref}) as i128; if __v >= {}i128 {{ encode_bool({writer}, false)?; encode_semi_constrained_int_i128({writer}, {}i128, __v)?; }} else {{ encode_bool({writer}, true)?; encode_unconstrained_int_i128({writer}, __v)?; }} }}",
                        wr.lb, wr.lb
                    )
                } else {
                    format!(
                        "encode_semi_constrained_int_i128({writer}, {}i128, (*{val_ref}) as i128)?;",
                        wr.lb
                    )
                }
            } else if scalar_kind == IntScalar::I128 {
                let lb = desc.lb_or_aux as i128;
                if ext {
                    format!(
                        "{{ let __v = (*{val_ref}) as i128; if __v >= {lb}i128 {{ encode_bool({writer}, false)?; encode_semi_constrained_int_i128({writer}, {lb}i128, __v)?; }} else {{ encode_bool({writer}, true)?; encode_unconstrained_int_i128({writer}, __v)?; }} }}"
                    )
                } else {
                    format!(
                        "encode_semi_constrained_int_i128({writer}, {lb}i128, (*{val_ref}) as i128)?;"
                    )
                }
            } else {
                let lb = desc.lb_or_aux;
                if ext {
                    format!(
                        "{{ let __v = (*{val_ref}) as i64; if __v >= {lb} {{ encode_bool({writer}, false)?; encode_semi_constrained_int({writer}, {lb}, __v)?; }} else {{ encode_bool({writer}, true)?; encode_unconstrained_int({writer}, __v)?; }} }}"
                    )
                } else {
                    format!("encode_semi_constrained_int({writer}, {lb}, (*{val_ref}) as i64)?;")
                }
            }
        }
        Some(UperRegime::NormallySmall) => {
            format!("encode_normally_small_nonneg_int({writer}, (*{val_ref}) as u64)?;")
        }
        _ => {
            if scalar_kind == IntScalar::I128 {
                if ext {
                    format!(
                        "{{ encode_bool({writer}, false)?; encode_unconstrained_int_i128({writer}, (*{val_ref}) as i128)?; }}"
                    )
                } else {
                    format!("encode_unconstrained_int_i128({writer}, (*{val_ref}) as i128)?;")
                }
            } else if ext {
                format!(
                    "{{ encode_bool({writer}, false)?; encode_unconstrained_int({writer}, (*{val_ref}) as i64)?; }}"
                )
            } else {
                format!("encode_unconstrained_int({writer}, (*{val_ref}) as i64)?;")
            }
        }
    }
}

pub(super) fn emit_encode_uper_seq_of(
    ctx: &UperEmitCtx<'_, '_, '_>,
    tid: TypeId,
    val_ref: &str,
    writer: &str,
    predictor: &str,
) -> String {
    let desc = ctx.tables.uper_types[tid.index()];
    let elem_tid = TypeId::new(desc.payload_start);
    let elem_boxed = ctx.plan.model.is_boxed(tid, BoxEdge::SeqOfElem);
    let (lb, ub, ext) = size_bounds_of(ctx.tables, tid);
    let is_static_cap =
        desc.storage() == Some(StorageRepr::StaticCapVec) && desc.static_cap > 0;
    let slice_expr = if is_static_cap {
        format!("({val_ref}).as_slice()")
    } else {
        format!("*{val_ref}")
    };

    let encode_chunk = |sub_slice: &str| -> String {
        if let Some(bb) = ctx.plan.opt.batch_bool_of(ctx.tables, tid) {
            if bb.direct_bool {
                format!("encode_batch_bool({writer}, {sub_slice})?;")
            } else {
                let elem_ty = rust_type_expr(
                    ctx.tables,
                    &ctx.plan.model,
                    ctx.names,
                    elem_tid,
                    elem_boxed,
                    "'_",
                );
                format!(
                    "{{ const _: () = assert!(core::mem::size_of::<{elem_ty}>() == 1 && core::mem::align_of::<{elem_ty}>() == 1); unsafe {{ encode_batch_bool_transparent({writer}, {sub_slice})?; }} }}"
                )
            }
        } else if let Some(bi) = ctx
            .plan
            .opt
            .batch_int_of(ctx.tables, tid)
            .filter(|bi| bi.unrolled_supported)
        {
            let e_range = bi.range_u32();
            match bi.scalar {
                IntScalar::U8 => format!(
                    "encode_batch_constrained_u8({writer}, {sub_slice}, {}u8, {}u16)?;",
                    bi.lb as u8, e_range as u16
                ),
                IntScalar::U16 => format!(
                    "encode_batch_constrained_u16({writer}, {sub_slice}, {}u16, {e_range}u32)?;",
                    bi.lb as u16
                ),
                IntScalar::I8 => format!(
                    "encode_batch_constrained_i8({writer}, {sub_slice}, {}i8, {}u16)?;",
                    bi.lb as i8, e_range as u16
                ),
                IntScalar::I16 => format!(
                    "encode_batch_constrained_i16({writer}, {sub_slice}, {}i16, {e_range}u32)?;",
                    bi.lb as i16
                ),
                _ => unreachable!(),
            }
        } else if let Some(bs) = ctx.plan.schedule.active_batch_struct_of(tid) {
            let elem_name = ctx.names.type_name(bs.elem_tid);
            let stride = bs.stride_bits;
            format!(
                "encode_batch_fixed_struct::<{elem_name}, {stride}, _>({writer}, {sub_slice}, {elem_name}::__to_bit_window)?;"
            )
        } else {
            let elem_stmt =
                emit_encode_value_stmt(ctx, elem_tid, elem_boxed, "__item", writer, predictor);
            format!("for __item in {sub_slice} {{ {elem_stmt} }}")
        }
    };

    let frag_body = encode_chunk("&__sl[__off..__off + __chunk]");
    let last_body = encode_chunk("&__sl[__off..__off + __last]");
    let full_body = encode_chunk("__sl");

    let unconstrained_loop = format!(
        "{{ let mut __off = 0usize; loop {{ match encode_length_unconstrained({writer}, __sl.len() - __off)? {{ LengthDeterminant::Fragment(__chunk) => {{ {frag_body} __off += __chunk; }} LengthDeterminant::Complete(__last) => {{ {last_body} break; }} }} }} }}"
    );

    match ub {
        Some(u) if u < 65536 => {
            let root_encode = if lb == u {
                full_body
            } else {
                format!(
                    "encode_length_constrained({writer}, {lb}, {u}, __sl.len())?; {full_body}"
                )
            };
            let in_root_cond = if lb == 0 {
                format!("__sl.len() <= {u}")
            } else {
                format!("__sl.len() >= {lb} && __sl.len() <= {u}")
            };
            let out_of_root_cond = if lb == 0 {
                format!("__sl.len() > {u}")
            } else {
                format!("__sl.len() < {lb} || __sl.len() > {u}")
            };
            if ext {
                format!(
                    "{{ let __sl = {slice_expr}; if {in_root_cond} {{ encode_bool({writer}, false)?; {root_encode} }} else {{ encode_bool({writer}, true)?; {unconstrained_loop} }} }}"
                )
            } else {
                format!(
                    "{{ let __sl = {slice_expr}; if {out_of_root_cond} {{ return Err(CodecError::InvalidConstraint); }} {root_encode} }}"
                )
            }
        }
        _ => {
            if ext {
                format!(
                    "{{ let __sl = {slice_expr}; encode_bool({writer}, false)?; {unconstrained_loop} }}"
                )
            } else if lb == 0 {
                format!("{{ let __sl = {slice_expr}; {unconstrained_loop} }}")
            } else {
                format!(
                    "{{ let __sl = {slice_expr}; if __sl.len() < {lb} {{ return Err(CodecError::InvalidConstraint); }} {unconstrained_loop} }}"
                )
            }
        }
    }
}

pub(super) fn uper_known_multiplier_expr(kind: TypeKind) -> &'static str {
    match kind {
        TypeKind::NumericString => "KnownMultiplierKind::Numeric",
        TypeKind::PrintableString => "KnownMultiplierKind::Printable",
        TypeKind::VisibleString => "KnownMultiplierKind::Visible",
        _ => "KnownMultiplierKind::Ia5",
    }
}


