//! Pure Phase 4 UPER value decode/encode expression and in-place statement formatters.

use vasn_ir::{NO_PAYLOAD, TypeId, TypeKind, UperRegime, UperTypeDesc, WideRangeId};

use crate::codegen::decide::SeqOfDecision;
use crate::codegen::ir_view::{
    IntScalar, RuleIrView, bit_string_scalar, small_bit_string_storage_scalar,
};
use crate::codegen::model::{EdgeStorage, LogicalType};
use crate::codegen::rust_common::{fmt_opt_u32, rust_type_expr};

use super::UperEmitter;

/// Emits a zero-copy in-place decode statement writing directly into `dst_ptr: *mut TargetTy`.
///
/// Composite types (`SEQUENCE`, `SET`, `CHOICE`) delegate directly to `{Name}::__decode_into`,
/// `boxed` (`&'a T`) fields allocate uninitialized storage in `arena` and decode in place,
/// `SEQUENCE OF` / `SET OF` Pool slices use `__vasn_decode_slice_into`, and `StaticCapVec`
/// (`FixedVec<T, CAP>`) decodes elements directly into inline slots — zero large stack copies.
pub(super) fn emit_decode_into_stmt(
    ctx: &UperEmitter<'_>,
    raw_tid: TypeId,
    boxed: bool,
    dst_ptr: &str,
    reader: &str,
    arena: &str,
) -> String {
    let tid = ctx.ir.resolve_alias(raw_tid);
    if boxed {
        let inner_ty = rust_type_expr(ctx.ir, ctx.model, ctx.names, raw_tid, false, "'a");
        let inner_stmt = emit_decode_unboxed_into_stmt(ctx, tid, "__p", reader, arena);
        return format!(
            "{{ let __p = {arena}.alloc_uninit_ptr::<{inner_ty}>()?; {inner_stmt} /* SAFETY: `__p` was initialized in `arena` for `'a`; `{dst_ptr}` is aligned and writable. */ unsafe {{ ({dst_ptr}).write(&*__p); }} }}"
        );
    }
    emit_decode_unboxed_into_stmt(ctx, tid, dst_ptr, reader, arena)
}

pub(super) fn emit_decode_unboxed_into_stmt(
    ctx: &UperEmitter<'_>,
    tid: TypeId,
    dst_ptr: &str,
    reader: &str,
    arena: &str,
) -> String {
    match ctx.model.logical_type(tid) {
        Some(LogicalType::Struct(_) | LogicalType::Choice(_)) => {
            let name = ctx.names.type_name(tid);
            format!(
                "/* SAFETY: `{dst_ptr}` is aligned and writable for `{name}`. */ unsafe {{ {name}::__decode_into({reader}, {arena}, {dst_ptr})?; }}"
            )
        }
        Some(LogicalType::SeqOf(so)) => {
            let uses_unrolled_batch = matches!(
                ctx.decisions.seq_of_decision(ctx.ir, tid),
                SeqOfDecision::BatchInt(_) | SeqOfDecision::BatchStruct(_)
            );
            if so.static_cap > 0 && !uses_unrolled_batch {
                let elem_boxed = so.elem_storage == EdgeStorage::BoxedRef;
                let cap = so.static_cap;
                let len_decode = uper_seq_of_len_decode_expr(ctx, tid, reader);
                let elem_stmt = emit_decode_into_stmt(
                    ctx,
                    so.elem_tid,
                    elem_boxed,
                    "__elem_slot",
                    reader,
                    arena,
                );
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
        Some(LogicalType::Leaf(TypeKind::Null) | LogicalType::Alias { .. }) | None => {
            format!("unsafe {{ ({dst_ptr}).write(()); }}")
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
    ctx: &UperEmitter<'_>,
    raw_tid: TypeId,
    boxed: bool,
    reader: &str,
    arena: &str,
) -> String {
    let tid = ctx.ir.resolve_alias(raw_tid);
    if boxed {
        let inner_ty = rust_type_expr(ctx.ir, ctx.model, ctx.names, raw_tid, false, "'a");
        let inner_stmt = emit_decode_unboxed_into_stmt(ctx, tid, "__p", reader, arena);
        format!(
            "{{ let __p = {arena}.alloc_uninit_ptr::<{inner_ty}>()?; {inner_stmt} /* SAFETY: `__p` was initialized in `arena` for `'a`. */ unsafe {{ &*__p }} }}"
        )
    } else {
        emit_decode_unboxed_expr(ctx, tid, reader, arena)
    }
}

pub(super) fn emit_decode_unboxed_expr(
    ctx: &UperEmitter<'_>,
    tid: TypeId,
    reader: &str,
    arena: &str,
) -> String {
    match ctx.model.logical_type(tid) {
        Some(LogicalType::Enum(_)) => {
            let name = ctx.names.type_name(tid);
            format!("{name}::decode({reader}, {arena})?")
        }
        Some(LogicalType::Struct(_) | LogicalType::Choice(_)) => {
            let name = ctx.names.type_name(tid);
            format!(
                "{{ let mut __tmp = core::mem::MaybeUninit::<{name}>::uninit(); unsafe {{ {name}::__decode_into({reader}, {arena}, __tmp.as_mut_ptr())?; __tmp.assume_init() }} }}"
            )
        }
        Some(LogicalType::SeqOf(_)) => emit_decode_uper_seq_of(ctx, tid, reader, arena),
        Some(LogicalType::Leaf(kind)) => match kind {
            TypeKind::Boolean => format!("decode_bool({reader})?"),
            TypeKind::Null => "()".to_owned(),
            TypeKind::Integer => {
                let Some(desc) = ctx.ir.raw_uper_desc(tid) else {
                    return "()".to_owned();
                };
                emit_decode_uper_int(ctx.ir, desc, tid, reader)
            }
            TypeKind::BitString => {
                if let Some(bits) = ctx.ir.inline_bit_string(tid) {
                    let scalar = bit_string_scalar(bits);
                    if bits <= 64 {
                        format!("decode_bit_string_fixed_u64({reader}, {bits})? as {scalar}")
                    } else {
                        format!("decode_bit_string_fixed_u128({reader}, {bits})?")
                    }
                } else if let Some((lb, ub, width_bucket)) = ctx.ir.inline_small_bit_string(tid) {
                    let scalar = small_bit_string_storage_scalar(width_bucket);
                    format!("decode_small_bit_string::<{scalar}>({reader}, {lb}, {ub})?")
                } else {
                    let (lb, ub, ext) = ctx.ir.size_bounds(tid);
                    format!(
                        "decode_bit_string_slice({reader}, {arena}, {lb}, {}, {ext})?",
                        fmt_opt_u32(ub)
                    )
                }
            }
            TypeKind::OctetString => {
                if let Some(n) = ctx.ir.inline_octet_string(tid) {
                    format!("decode_octet_string_fixed::<{n}>({reader})?")
                } else {
                    let (lb, ub, ext) = ctx.ir.size_bounds(tid);
                    format!(
                        "decode_octet_string_slice({reader}, {arena}, {lb}, {}, {ext})?",
                        fmt_opt_u32(ub)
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
                let (lb, ub, ext) = ctx.ir.size_bounds(tid);
                if let Some(aid) = ctx.lowered.remapped_alphabet(ctx.ir, tid) {
                    let aid_u32 = aid.as_u32();
                    format!(
                        "decode_custom_alphabet_string({reader}, {arena}, SCHEMA_IR.alphabet(AlphabetId::new({aid_u32})).ok_or(CodecError::InvalidLayout)?, SCHEMA_IR.alphabet_chars_slice(AlphabetId::new({aid_u32})).ok_or(CodecError::InvalidLayout)?, {lb}, {}, {ext})?",
                        fmt_opt_u32(ub)
                    )
                } else {
                    let km = uper_known_multiplier_expr(*kind);
                    format!(
                        "decode_known_multiplier_string({reader}, {arena}, {km}, {lb}, {}, {ext})?",
                        fmt_opt_u32(ub)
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
            _ => "()".to_owned(),
        },
        _ => "()".to_owned(),
    }
}

pub(super) fn emit_decode_uper_int(
    ir: &RuleIrView<'_>,
    desc: &UperTypeDesc,
    tid: TypeId,
    reader: &str,
) -> String {
    let scalar_kind = ir.int_scalar_for(tid);
    let scalar = scalar_kind.as_str();
    let ext = desc.is_extensible();
    match desc.regime() {
        Some(UperRegime::ZeroBits) => {
            let lb = ir
                .int_constrained_bounds(tid)
                .map_or(desc.lb_or_aux as i128, |(l, _)| l);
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
                let wr = ir
                    .wide_range(WideRangeId::new(desc.payload_start))
                    .expect("valid WideRangeId");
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
                let wr = ir
                    .wide_range(WideRangeId::new(desc.payload_start))
                    .expect("valid WideRangeId");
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
    ctx: &UperEmitter<'_>,
    tid: TypeId,
    reader: &str,
) -> String {
    let (lb, ub, ext) = ctx.ir.size_bounds(tid);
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

fn reg_window_elem_info(
    ctx: &UperEmitter<'_>,
    so: &crate::codegen::model::SeqOfModel,
    seq_dec: &SeqOfDecision,
) -> Option<(TypeId, crate::codegen::decide::RegWindowElemInfo)> {
    if !matches!(seq_dec, SeqOfDecision::Standard)
        || so.static_cap > 0
        || so.elem_storage != EdgeStorage::Inline
    {
        return None;
    }
    let info = ctx
        .decisions
        .decision(so.elem_concrete)?
        .struct_plan()?
        .emit_reg_window_methods?;
    Some((so.elem_concrete, info))
}

fn reg_window_container_info(
    ctx: &UperEmitter<'_>,
    so: &crate::codegen::model::SeqOfModel,
    seq_dec: &SeqOfDecision,
) -> Option<(TypeId, usize)> {
    if !matches!(seq_dec, SeqOfDecision::Standard)
        || so.static_cap > 0
        || so.elem_storage != EdgeStorage::Inline
    {
        return None;
    }
    let min_bits = ctx
        .decisions
        .decision(so.elem_concrete)?
        .struct_plan()?
        .reg_window_container
        .as_deref()?
        .min_bits;
    Some((so.elem_concrete, min_bits))
}

const fn uper_len_bit_width(lb: u32, ub: u32) -> u32 {
    let range = (ub as u64) - (lb as u64) + 1;
    if range <= 1 {
        0
    } else {
        64 - (range - 1).leading_zeros()
    }
}

pub(super) fn emit_decode_uper_seq_of_body_with_len_into(
    ctx: &UperEmitter<'_>,
    tid: TypeId,
    len_expr: &str,
    dst_ptr: &str,
    reader: &str,
    arena: &str,
) -> String {
    let Some(LogicalType::SeqOf(so)) = ctx.model.logical_type(tid) else {
        return format!("unsafe {{ ({dst_ptr}).write(&[]); }}");
    };
    let elem_tid = so.elem_tid;
    let elem_boxed = so.elem_storage == EdgeStorage::BoxedRef;
    let is_static_cap = so.static_cap > 0;
    let cap = so.static_cap;
    let elem_ty = rust_type_expr(ctx.ir, ctx.model, ctx.names, elem_tid, elem_boxed, "'a");
    let seq_dec = ctx.decisions.seq_of_decision(ctx.ir, tid);

    let batch_expr = match seq_dec {
        SeqOfDecision::BatchBool(bb) => Some(if bb.direct_bool {
            format!("decode_batch_bool({reader}, {arena}, {len_expr})?")
        } else {
            format!(
                "{{ const _: () = assert!(core::mem::size_of::<{elem_ty}>() == 1 && core::mem::align_of::<{elem_ty}>() == 1); unsafe {{ decode_batch_bool_transparent::<{elem_ty}>({reader}, {arena}, {len_expr})? }} }}"
            )
        }),
        SeqOfDecision::BatchInt(bi) => {
            let e_range = bi.range_u32();
            Some(match bi.scalar {
                IntScalar::U8 => format!(
                    "decode_batch_constrained_u8({reader}, {arena}, {len_expr}, {}u8, {}u16)?",
                    bi.lb as u8, e_range as u16
                ),
                IntScalar::U16 => format!(
                    "decode_batch_constrained_u16({reader}, {arena}, {len_expr}, {}u16, {e_range}u32)?",
                    bi.lb as u16
                ),
                IntScalar::I8 => format!(
                    "decode_batch_constrained_i8({reader}, {arena}, {len_expr}, {}i8, {}u16)?",
                    bi.lb as i8, e_range as u16
                ),
                IntScalar::I16 => format!(
                    "decode_batch_constrained_i16({reader}, {arena}, {len_expr}, {}i16, {e_range}u32)?",
                    bi.lb as i16
                ),
                _ => unreachable!(),
            })
        }
        SeqOfDecision::BatchStruct(bs) => {
            let elem_name = ctx.names.type_name(bs.elem_tid);
            let stride = bs.stride_bits;
            Some(format!(
                "decode_batch_fixed_struct::<{elem_name}, {stride}, _>({reader}, {arena}, {len_expr}, {elem_name}::__from_bit_window)?"
            ))
        }
        _ => None,
    };
    if let Some(expr) = batch_expr {
        return format!(
            "{{ let __v = {expr}; /* SAFETY: `{dst_ptr}` is aligned and writable. */ unsafe {{ ({dst_ptr}).write(__v); }} }}"
        );
    }

    if let Some((elem_concrete, info)) = reg_window_elem_info(ctx, so, seq_dec) {
        let elem_name = ctx.names.type_name(elem_concrete);
        let max_b = info.max_bits;
        let min_b = info.min_bits;
        return format!(
            "{{ let __v = /* SAFETY: `{elem_name}::__decode_reg_window` initializes every slot on `Ok(())`. */ unsafe {{ decode_reg_window_struct_slice::<{elem_ty}, {max_b}, {min_b}, _>({reader}, {arena}, {len_expr}, |r, a, s, b, l| {elem_name}::__decode_reg_window(r, a, s, b, l))? }}; /* SAFETY: `{dst_ptr}` is aligned and writable. */ unsafe {{ ({dst_ptr}).write(__v); }} }}"
        );
    }

    if let Some((elem_concrete, min_b)) = reg_window_container_info(ctx, so, seq_dec) {
        let elem_name = ctx.names.type_name(elem_concrete);
        return format!(
            "{{ let __v = /* SAFETY: `{elem_name}::__decode_in_window` initializes every slot on `Ok(())`. */ unsafe {{ decode_reg_window_container_slice::<{elem_ty}, {min_b}, _>({reader}, {arena}, {len_expr}, {elem_name}::__decode_in_window)? }}; /* SAFETY: `{dst_ptr}` is aligned and writable. */ unsafe {{ ({dst_ptr}).write(__v); }} }}"
        );
    }

    if is_static_cap {
        let elem_stmt =
            emit_decode_into_stmt(ctx, elem_tid, elem_boxed, "__elem_slot", reader, arena);
        format!(
            "{{ let __cnt_in = {len_expr}; if __cnt_in > {cap} {{ return Err(CodecError::CapacityExceeded); }} let __fv_dst = {dst_ptr}; /* SAFETY: `__fv_dst` is aligned and writable for `FixedVec`. */ unsafe {{ FixedVec::write_empty_at(__fv_dst); }} for __i in 0..__cnt_in {{ /* SAFETY: `__i < __cnt_in <= {cap}`. */ let __elem_slot = unsafe {{ FixedVec::elem_ptr_at(__fv_dst, __i) }}; {elem_stmt} /* SAFETY: Elements `0..=__i` are initialized. */ unsafe {{ FixedVec::set_len_at(__fv_dst, (__i + 1) as u16); }} }} }}"
        )
    } else {
        let elem_stmt =
            emit_decode_into_stmt(ctx, elem_tid, elem_boxed, "__slot", reader, "__arena");
        format!(
            "{{ let __v = __vasn_decode_slice_into({arena}, {len_expr}, |__arena, __slot: *mut {elem_ty}| {{ {elem_stmt} Ok(()) }})?; /* SAFETY: `{dst_ptr}` is aligned and writable. */ unsafe {{ ({dst_ptr}).write(__v); }} }}"
        )
    }
}

pub(super) fn emit_decode_uper_seq_of(
    ctx: &UperEmitter<'_>,
    tid: TypeId,
    reader: &str,
    arena: &str,
) -> String {
    let Some(LogicalType::SeqOf(so)) = ctx.model.logical_type(tid) else {
        return "&[]".to_owned();
    };
    let elem_tid = so.elem_tid;
    let elem_boxed = so.elem_storage == EdgeStorage::BoxedRef;
    let is_static_cap = so.static_cap > 0;
    let cap = so.static_cap;
    let elem_ty = rust_type_expr(ctx.ir, ctx.model, ctx.names, elem_tid, elem_boxed, "'a");
    let len_decode = uper_seq_of_len_decode_expr(ctx, tid, reader);
    let seq_dec = ctx.decisions.seq_of_decision(ctx.ir, tid);

    match seq_dec {
        SeqOfDecision::BatchBool(bb) => {
            return if bb.direct_bool {
                format!(
                    "{{ let __cnt = {len_decode}; decode_batch_bool({reader}, {arena}, __cnt)? }}"
                )
            } else {
                format!(
                    "{{ const _: () = assert!(core::mem::size_of::<{elem_ty}>() == 1 && core::mem::align_of::<{elem_ty}>() == 1); let __cnt = {len_decode}; unsafe {{ decode_batch_bool_transparent::<{elem_ty}>({reader}, {arena}, __cnt)? }} }}"
                )
            };
        }
        SeqOfDecision::BatchInt(bi) => {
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
        SeqOfDecision::BatchStruct(bs) => {
            let elem_name = ctx.names.type_name(bs.elem_tid);
            let stride = bs.stride_bits;
            return format!(
                "{{ let __cnt = {len_decode}; decode_batch_fixed_struct::<{elem_name}, {stride}, _>({reader}, {arena}, __cnt, {elem_name}::__from_bit_window)? }}"
            );
        }
        _ => {}
    }

    if let Some((elem_concrete, info)) = reg_window_elem_info(ctx, so, seq_dec) {
        let elem_name = ctx.names.type_name(elem_concrete);
        let max_b = info.max_bits;
        let min_b = info.min_bits;
        return format!(
            "{{ let __cnt = {len_decode}; /* SAFETY: `{elem_name}::__decode_reg_window` initializes every slot on `Ok(())`. */ unsafe {{ decode_reg_window_struct_slice::<{elem_ty}, {max_b}, {min_b}, _>({reader}, {arena}, __cnt, |r, a, s, b, l| {elem_name}::__decode_reg_window(r, a, s, b, l))? }} }}"
        );
    }

    if let Some((elem_concrete, min_b)) = reg_window_container_info(ctx, so, seq_dec) {
        let elem_name = ctx.names.type_name(elem_concrete);
        return format!(
            "{{ let __cnt = {len_decode}; /* SAFETY: `{elem_name}::__decode_in_window` initializes every slot on `Ok(())`. */ unsafe {{ decode_reg_window_container_slice::<{elem_ty}, {min_b}, _>({reader}, {arena}, __cnt, {elem_name}::__decode_in_window)? }} }}"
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
    ctx: &UperEmitter<'_>,
    raw_tid: TypeId,
    boxed: bool,
    val_ref: &str,
    writer: &str,
    predictor: &str,
) -> String {
    let tid = ctx.ir.resolve_alias(raw_tid);
    let inner_ref = if boxed {
        format!("(*{val_ref})")
    } else {
        val_ref.to_owned()
    };
    match ctx.model.logical_type(tid) {
        Some(LogicalType::Enum(_) | LogicalType::Struct(_) | LogicalType::Choice(_)) => {
            format!("({inner_ref}).encode({writer}, {predictor})?;")
        }
        Some(LogicalType::SeqOf(_)) => {
            emit_encode_uper_seq_of(ctx, tid, &inner_ref, writer, predictor)
        }
        Some(LogicalType::Leaf(kind)) => match kind {
            TypeKind::Boolean => format!("encode_bool({writer}, *{inner_ref})?;"),
            TypeKind::Null => String::new(),
            TypeKind::Integer => {
                let Some(desc) = ctx.ir.raw_uper_desc(tid) else {
                    return String::new();
                };
                emit_encode_uper_int(ctx.ir, desc, tid, &inner_ref, writer)
            }
            TypeKind::BitString => {
                if let Some(bits) = ctx.ir.inline_bit_string(tid) {
                    if bits <= 64 {
                        format!(
                            "encode_bit_string_fixed_u64({writer}, {bits}, (*{inner_ref}) as u64)?;"
                        )
                    } else {
                        format!("encode_bit_string_fixed_u128({writer}, {bits}, *{inner_ref})?;")
                    }
                } else if let Some((lb, ub, _)) = ctx.ir.inline_small_bit_string(tid) {
                    format!("encode_small_bit_string({writer}, *{inner_ref}, {lb}, {ub})?;")
                } else {
                    let (lb, ub, ext) = ctx.ir.size_bounds(tid);
                    format!(
                        "encode_bit_string_slice({writer}, *{inner_ref}, {lb}, {}, {ext})?;",
                        fmt_opt_u32(ub)
                    )
                }
            }
            TypeKind::OctetString => {
                if ctx.ir.inline_octet_string(tid).is_some() {
                    format!("encode_octet_string_fixed({writer}, {inner_ref})?;")
                } else {
                    let (lb, ub, ext) = ctx.ir.size_bounds(tid);
                    format!(
                        "encode_octet_string_slice({writer}, {inner_ref}, {lb}, {}, {ext})?;",
                        fmt_opt_u32(ub)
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
                let (lb, ub, ext) = ctx.ir.size_bounds(tid);
                if let Some(aid) = ctx.lowered.remapped_alphabet(ctx.ir, tid) {
                    let aid_u32 = aid.as_u32();
                    format!(
                        "encode_custom_alphabet_string({writer}, SCHEMA_IR.alphabet(AlphabetId::new({aid_u32})).ok_or(CodecError::InvalidLayout)?, SCHEMA_IR.alphabet_chars_slice(AlphabetId::new({aid_u32})).ok_or(CodecError::InvalidLayout)?, {inner_ref}, {lb}, {}, {ext})?;",
                        fmt_opt_u32(ub)
                    )
                } else {
                    let km = uper_known_multiplier_expr(*kind);
                    format!(
                        "encode_known_multiplier_string({writer}, {km}, {inner_ref}, {lb}, {}, {ext})?;",
                        fmt_opt_u32(ub)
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
            _ => String::new(),
        },
        _ => String::new(),
    }
}

pub(super) fn emit_encode_uper_int(
    ir: &RuleIrView<'_>,
    desc: &UperTypeDesc,
    tid: TypeId,
    val_ref: &str,
    writer: &str,
) -> String {
    let scalar_kind = ir.int_scalar_for(tid);
    let ext = desc.is_extensible();
    match desc.regime() {
        Some(UperRegime::ZeroBits) => {
            let lb = ir
                .int_constrained_bounds(tid)
                .map_or(desc.lb_or_aux as i128, |(l, _)| l);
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
                let wr = ir
                    .wide_range(WideRangeId::new(desc.payload_start))
                    .expect("valid WideRangeId");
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
                    format!("encode_extensible_int({writer}, {lb}, {range}, (*{val_ref}) as i64)?;")
                } else {
                    format!(
                        "encode_constrained_int({writer}, {lb}, {range}, (*{val_ref}) as i64)?;"
                    )
                }
            }
        }
        Some(UperRegime::SemiConstrained) => {
            if desc.payload_start != NO_PAYLOAD {
                let wr = ir
                    .wide_range(WideRangeId::new(desc.payload_start))
                    .expect("valid WideRangeId");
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

pub(super) fn emit_encode_uper_seq_of_body_slice(
    ctx: &UperEmitter<'_>,
    tid: TypeId,
    sub_slice: &str,
    writer: &str,
    predictor: &str,
) -> String {
    let Some(LogicalType::SeqOf(so)) = ctx.model.logical_type(tid) else {
        return String::new();
    };
    let elem_tid = so.elem_tid;
    let elem_boxed = so.elem_storage == EdgeStorage::BoxedRef;
    match ctx.decisions.seq_of_decision(ctx.ir, tid) {
        SeqOfDecision::BatchBool(bb) => {
            if bb.direct_bool {
                format!("encode_batch_bool({writer}, {sub_slice})?;")
            } else {
                let elem_ty =
                    rust_type_expr(ctx.ir, ctx.model, ctx.names, elem_tid, elem_boxed, "'_");
                format!(
                    "{{ const _: () = assert!(core::mem::size_of::<{elem_ty}>() == 1 && core::mem::align_of::<{elem_ty}>() == 1); unsafe {{ encode_batch_bool_transparent({writer}, {sub_slice})?; }} }}"
                )
            }
        }
        SeqOfDecision::BatchInt(bi) => {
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
        }
        SeqOfDecision::BatchStruct(bs) => {
            let elem_name = ctx.names.type_name(bs.elem_tid);
            let stride = bs.stride_bits;
            format!(
                "encode_batch_fixed_struct::<{elem_name}, {stride}, _>({writer}, {sub_slice}, {elem_name}::__to_bit_window)?;"
            )
        }
        seq_dec => {
            if let Some((elem_concrete, info)) = reg_window_elem_info(ctx, so, seq_dec) {
                let elem_name = ctx.names.type_name(elem_concrete);
                format!(
                    "encode_reg_window_struct_slice::<_, {}, _>({writer}, {predictor}, {sub_slice}, 0, 0, {elem_name}::__encode_reg_window)?;",
                    info.max_bits
                )
            } else if let Some((elem_concrete, _)) = reg_window_container_info(ctx, so, seq_dec) {
                let elem_name = ctx.names.type_name(elem_concrete);
                format!(
                    "encode_reg_window_container_slice({writer}, {predictor}, {sub_slice}, 0, 0, {elem_name}::__encode_in_window)?;"
                )
            } else {
                let elem_stmt =
                    emit_encode_value_stmt(ctx, elem_tid, elem_boxed, "__item", writer, predictor);
                format!("for __item in {sub_slice} {{ {elem_stmt} }}")
            }
        }
    }
}

pub(super) fn emit_encode_uper_seq_of(
    ctx: &UperEmitter<'_>,
    tid: TypeId,
    val_ref: &str,
    writer: &str,
    predictor: &str,
) -> String {
    let Some(LogicalType::SeqOf(so)) = ctx.model.logical_type(tid) else {
        return String::new();
    };
    let (lb, ub, ext) = (so.size_lb, so.size_ub, so.size_extensible);
    let is_static_cap = so.static_cap > 0;
    let slice_expr = if is_static_cap {
        format!("({val_ref}).as_slice()")
    } else {
        format!("*{val_ref}")
    };
    let seq_dec = ctx.decisions.seq_of_decision(ctx.ir, tid);
    let reg_win_elem = reg_window_elem_info(ctx, so, seq_dec);
    let reg_win_container = reg_window_container_info(ctx, so, seq_dec);

    let frag_body = emit_encode_uper_seq_of_body_slice(
        ctx,
        tid,
        "&__sl[__off..__off + __chunk]",
        writer,
        predictor,
    );
    let last_body = emit_encode_uper_seq_of_body_slice(
        ctx,
        tid,
        "&__sl[__off..__off + __last]",
        writer,
        predictor,
    );
    let full_body = emit_encode_uper_seq_of_body_slice(ctx, tid, "__sl", writer, predictor);

    let unconstrained_loop = format!(
        "{{ let mut __off = 0usize; loop {{ match encode_length_unconstrained({writer}, __sl.len() - __off)? {{ LengthDeterminant::Fragment(__chunk) => {{ {frag_body} __off += __chunk; }} LengthDeterminant::Complete(__last) => {{ {last_body} break; }} }} }} }}"
    );

    match ub {
        Some(u) if u < 65536 => {
            let root_encode = if lb == u {
                full_body
            } else if let Some((elem_concrete, info)) = reg_win_elem {
                let len_bits = uper_len_bit_width(lb, u);
                let elem_name = ctx.names.type_name(elem_concrete);
                let len_seed = if lb == 0 {
                    "__sl.len() as u64".to_owned()
                } else {
                    format!("(__sl.len() - {lb}) as u64")
                };
                format!(
                    "encode_reg_window_struct_slice::<_, {}, _>({writer}, {predictor}, __sl, {len_seed}, {len_bits}, {elem_name}::__encode_reg_window)?;",
                    info.max_bits
                )
            } else if let Some((elem_concrete, _)) = reg_win_container {
                let len_bits = uper_len_bit_width(lb, u);
                let elem_name = ctx.names.type_name(elem_concrete);
                let len_seed = if lb == 0 {
                    "__sl.len() as u64".to_owned()
                } else {
                    format!("(__sl.len() - {lb}) as u64")
                };
                format!(
                    "encode_reg_window_container_slice({writer}, {predictor}, __sl, {len_seed}, {len_bits}, {elem_name}::__encode_in_window)?;"
                )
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
