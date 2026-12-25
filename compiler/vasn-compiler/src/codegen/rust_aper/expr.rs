//! Pure Phase 4 APER value decode/encode expression and in-place statement formatters.

use vasn_ir::{AperRegime, AperTypeDesc, NO_PAYLOAD, TypeId, TypeKind, WideRangeId};

use crate::codegen::ir_view::{
    RuleIrView, bit_string_scalar, small_bit_string_storage_scalar,
};
use crate::codegen::model::{EdgeStorage, LogicalType};
use crate::codegen::rust_common::{fmt_opt_u32, rust_type_expr};

use super::AperEmitter;

/// Emits a zero-copy in-place decode statement writing directly into `dst_ptr: *mut TargetTy`.
pub(super) fn emit_decode_into_stmt(
    ctx: &AperEmitter<'_>,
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
    ctx: &AperEmitter<'_>,
    tid: TypeId,
    dst_ptr: &str,
    reader: &str,
    arena: &str,
) -> String {
    match ctx.model.logical_type(tid) {
        Some(
            LogicalType::FlatIeContainer(_)
            | LogicalType::FlatChoiceExt(_)
            | LogicalType::FlatPduEnvelope(_)
            | LogicalType::Struct(_)
            | LogicalType::Choice(_),
        ) => {
            let name = ctx.names.type_name(tid);
            format!(
                "/* SAFETY: `{dst_ptr}` is aligned and writable for `{name}`. */ unsafe {{ {name}::__decode_into({reader}, {arena}, {dst_ptr})?; }}"
            )
        }
        Some(LogicalType::FlatEmptyExt) => {
            format!(
                "{{ let __v = decode_raw_ext_container({reader}, {arena})?; /* SAFETY: `{dst_ptr}` is aligned and writable. */ unsafe {{ ({dst_ptr}).write(__v); }} }}"
            )
        }
        Some(LogicalType::FlatSingleIeList(single)) => {
            let key_range = if single.key_u8 { 256u64 } else { 65536u64 };
            let len_decode = aper_seq_of_len_decode_expr(ctx, tid, reader);
            let inner_ty =
                rust_type_expr(ctx.ir, ctx.model, ctx.names, single.inner_tid, false, "'a");
            let inner_stmt = emit_decode_into_stmt(
                ctx,
                single.inner_tid,
                false,
                "__slot",
                "&mut __sub",
                "__arena",
            );
            format!(
                "{{ let __cnt = {len_decode}; let __sl = __vasn_decode_slice_into({arena}, __cnt, |__arena, __slot: *mut {inner_ty}| {{ let __id = decode_constrained_int({reader}, 0, {key_range})?; if __id != {}i64 {{ return Err(CodecError::InvalidConstraint); }} let _ = decode_constrained_int({reader}, 0, 3)?; let __raw = decode_open_type_slice({reader}, __arena)?; let mut __sub = BitReader::new_with_depth(__raw, {reader}.depth()); {inner_stmt} Ok(()) }})?; /* SAFETY: `{dst_ptr}` is aligned and writable. */ unsafe {{ ({dst_ptr}).write(__sl); }} }}",
                single.ie_id
            )
        }
        Some(LogicalType::SeqOf(so)) => {
            if so.static_cap > 0 {
                let elem_boxed = so.elem_storage == EdgeStorage::BoxedRef;
                let cap = so.static_cap;
                let len_decode = aper_seq_of_len_decode_expr(ctx, tid, reader);
                let elem_stmt =
                    emit_decode_into_stmt(ctx, so.elem_tid, elem_boxed, "__elem_slot", reader, arena);
                format!(
                    "{{ let __cnt = {len_decode}; if __cnt > {cap} {{ return Err(CodecError::CapacityExceeded); }} let __fv_dst = {dst_ptr}; /* SAFETY: `__fv_dst` is aligned and writable for `FixedVec`. */ unsafe {{ FixedVec::write_empty_at(__fv_dst); }} for __i in 0..__cnt {{ /* SAFETY: `__i < __cnt <= {cap}`. */ let __elem_slot = unsafe {{ FixedVec::elem_ptr_at(__fv_dst, __i) }}; {elem_stmt} /* SAFETY: Elements `0..=__i` are initialized. */ unsafe {{ FixedVec::set_len_at(__fv_dst, (__i + 1) as u16); }} }} }}"
                )
            } else {
                let expr = emit_decode_aper_seq_of(ctx, tid, reader, arena);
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
    ctx: &AperEmitter<'_>,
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
    ctx: &AperEmitter<'_>,
    tid: TypeId,
    reader: &str,
    arena: &str,
) -> String {
    match ctx.model.logical_type(tid) {
        Some(
            LogicalType::FlatIeContainer(_)
            | LogicalType::FlatChoiceExt(_)
            | LogicalType::FlatPduEnvelope(_)
            | LogicalType::Struct(_)
            | LogicalType::Choice(_),
        ) => {
            let name = ctx.names.type_name(tid);
            format!(
                "{{ let mut __tmp = core::mem::MaybeUninit::<{name}>::uninit(); unsafe {{ {name}::__decode_into({reader}, {arena}, __tmp.as_mut_ptr())?; __tmp.assume_init() }} }}"
            )
        }
        Some(LogicalType::FlatEmptyExt) => {
            format!("decode_raw_ext_container({reader}, {arena})?")
        }
        Some(LogicalType::FlatSingleIeList(single)) => {
            let key_range = if single.key_u8 { 256u64 } else { 65536u64 };
            let len_decode = aper_seq_of_len_decode_expr(ctx, tid, reader);
            let inner_ty =
                rust_type_expr(ctx.ir, ctx.model, ctx.names, single.inner_tid, false, "'a");
            let inner_stmt = emit_decode_into_stmt(
                ctx,
                single.inner_tid,
                false,
                "__slot",
                "&mut __sub",
                "__arena",
            );
            format!(
                "{{ let __cnt = {len_decode}; __vasn_decode_slice_into({arena}, __cnt, |__arena, __slot: *mut {inner_ty}| {{ let __id = decode_constrained_int({reader}, 0, {key_range})?; if __id != {}i64 {{ return Err(CodecError::InvalidConstraint); }} let _ = decode_constrained_int({reader}, 0, 3)?; let __raw = decode_open_type_slice({reader}, __arena)?; let mut __sub = BitReader::new_with_depth(__raw, {reader}.depth()); {inner_stmt} Ok(()) }})? }}",
                single.ie_id
            )
        }
        Some(LogicalType::Enum(_)) => {
            let name = ctx.names.type_name(tid);
            format!("{name}::decode({reader}, {arena})?")
        }
        Some(LogicalType::SeqOf(_)) => emit_decode_aper_seq_of(ctx, tid, reader, arena),
        Some(LogicalType::Leaf(kind)) => match kind {
            TypeKind::Boolean => format!("decode_bool({reader})?"),
            TypeKind::Null => "()".to_owned(),
            TypeKind::Integer => {
                let desc = ctx
                    .ir
                    .raw_aper_desc(tid)
                    .expect("APER Integer descriptor must exist");
                emit_decode_aper_int(ctx.ir, desc, tid, reader)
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
            | TypeKind::IA5String
            | TypeKind::BmpString
            | TypeKind::UniversalString => {
                let (lb, ub, ext) = ctx.ir.size_bounds(tid);
                let alpha_expr = aper_alphabet_expr(ctx, tid);
                format!(
                    "decode_known_multiplier_string({reader}, {arena}, TypeKind::{kind:?}, {lb}, {}, {ext}, {alpha_expr})?",
                    fmt_opt_u32(ub)
                )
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

fn emit_decode_aper_int(
    ir: &RuleIrView<'_>,
    desc: &AperTypeDesc,
    tid: TypeId,
    reader: &str,
) -> String {
    let scalar = ir.int_scalar_for(tid).as_str();
    let ext = desc.is_extensible();
    match desc.regime() {
        Some(AperRegime::ZeroBits) => {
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
        Some(
            AperRegime::ConstrainedBitField
            | AperRegime::OneOctetAligned
            | AperRegime::TwoOctetAligned
            | AperRegime::IndefiniteAligned,
        ) => {
            if desc.payload_start != NO_PAYLOAD {
                let wr = ir
                    .wide_range(WideRangeId::new(desc.payload_start))
                    .expect("wide_range entry must exist");
                if ext {
                    format!(
                        "decode_wide_extensible_int({reader}, {}i128, {}i128)? as {scalar}",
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
        Some(AperRegime::SemiConstrained) => {
            if desc.payload_start != NO_PAYLOAD {
                let wr = ir
                    .wide_range(WideRangeId::new(desc.payload_start))
                    .expect("wide_range entry must exist");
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
        Some(AperRegime::NormallySmall) => {
            format!("decode_normally_small_nonneg_int({reader})? as {scalar}")
        }
        _ => {
            if ext {
                format!(
                    "{{ let _ = decode_bool({reader})?; decode_unconstrained_int({reader})? as {scalar} }}"
                )
            } else {
                format!("decode_unconstrained_int({reader})? as {scalar}")
            }
        }
    }
}

pub(super) fn aper_seq_of_len_decode_expr(
    ctx: &AperEmitter<'_>,
    tid: TypeId,
    reader: &str,
) -> String {
    let (lb, ub, ext) = ctx.ir.size_bounds(tid);
    match ub {
        Some(u) if u < 65536 => {
            let root_len = if lb == u {
                format!("{u}usize")
            } else {
                format!("decode_length_constrained({reader}, {lb}, {u})? as usize")
            };
            if ext {
                format!(
                    "if decode_bool({reader})? {{ match decode_length_unconstrained({reader})? {{ UnconstrainedLen::Complete(n) => n, UnconstrainedLen::Fragment(_) => return Err(CodecError::InvalidFragmentation) }} }} else {{ {root_len} }}"
                )
            } else {
                root_len
            }
        }
        _ => {
            let uncons = format!(
                "match decode_length_unconstrained({reader})? {{ UnconstrainedLen::Complete(n) => n, UnconstrainedLen::Fragment(_) => return Err(CodecError::InvalidFragmentation) }}"
            );
            if ext {
                format!("{{ let _ = decode_bool({reader})?; {uncons} }}")
            } else {
                uncons
            }
        }
    }
}

fn emit_decode_aper_seq_of(
    ctx: &AperEmitter<'_>,
    tid: TypeId,
    reader: &str,
    arena: &str,
) -> String {
    let Some(LogicalType::SeqOf(so)) = ctx.model.logical_type(tid) else {
        return "&[]".to_owned();
    };
    let elem_boxed = so.elem_storage == EdgeStorage::BoxedRef;
    let elem_ty = rust_type_expr(ctx.ir, ctx.model, ctx.names, so.elem_tid, elem_boxed, "'a");
    let len_decode = aper_seq_of_len_decode_expr(ctx, tid, reader);

    if so.static_cap > 0 {
        let cap = so.static_cap;
        let elem_expr = emit_decode_value_expr(ctx, so.elem_tid, elem_boxed, reader, arena);
        format!(
            "{{ let __cnt = {len_decode}; let mut __fv: FixedVec<{elem_ty}, {cap}> = FixedVec::new(); for _ in 0..__cnt {{ __fv.push({elem_expr})?; }} __fv }}"
        )
    } else {
        let elem_stmt =
            emit_decode_into_stmt(ctx, so.elem_tid, elem_boxed, "__slot", reader, "__arena");
        format!(
            "{{ let __cnt = {len_decode}; __vasn_decode_slice_into({arena}, __cnt, |__arena, __slot: *mut {elem_ty}| {{ {elem_stmt} Ok(()) }})? }}"
        )
    }
}

pub(super) fn emit_encode_value_stmt(
    ctx: &AperEmitter<'_>,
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
        Some(
            LogicalType::FlatIeContainer(_)
            | LogicalType::FlatChoiceExt(_)
            | LogicalType::FlatPduEnvelope(_)
            | LogicalType::Enum(_)
            | LogicalType::Struct(_)
            | LogicalType::Choice(_),
        ) => format!("({inner_ref}).encode({writer}, {predictor})?;"),
        Some(LogicalType::FlatEmptyExt) => {
            let arg = if boxed {
                format!("*{val_ref}")
            } else {
                val_ref.to_owned()
            };
            format!("encode_raw_ext_container({writer}, {arg})?;")
        }
        Some(LogicalType::FlatSingleIeList(single)) => {
            let key_range = if single.key_u8 { 256u64 } else { 65536u64 };
            let pred_id = (tid.as_u32().wrapping_mul(37)) & 1023;
            let inner_stmt =
                emit_encode_value_stmt(ctx, single.inner_tid, false, "__item", "__sub", "__pred");
            let elem_stmt = format!(
                "encode_constrained_int({writer}, {}i64, 0, {key_range})?; encode_constrained_int({writer}, {}i64, 0, 3)?; encode_open_type_predicted_dyn({writer}, {pred_id}, {predictor}, &mut |__sub, __pred| {{ let _ = __pred; {inner_stmt} Ok(()) }})?;",
                single.ie_id, single.criticality
            );
            let (lb, ub, ext) = ctx.ir.size_bounds(tid);
            let slice_expr = format!("*{inner_ref}");
            format_aper_seq_of_encode_loop(writer, &slice_expr, &elem_stmt, lb, ub, ext)
        }
        Some(LogicalType::SeqOf(_)) => {
            emit_encode_aper_seq_of(ctx, tid, &inner_ref, writer, predictor)
        }
        Some(LogicalType::Leaf(kind)) => match kind {
            TypeKind::Boolean => format!("encode_bool({writer}, *{inner_ref})?;"),
            TypeKind::Null => String::new(),
            TypeKind::Integer => {
                let desc = ctx
                    .ir
                    .raw_aper_desc(tid)
                    .expect("APER Integer descriptor must exist");
                emit_encode_aper_int(ctx.ir, desc, tid, &inner_ref, writer)
            }
            TypeKind::BitString => {
                if let Some(bits) = ctx.ir.inline_bit_string(tid) {
                    if bits <= 64 {
                        format!(
                            "encode_bit_string_fixed_u64({writer}, (*{inner_ref}) as u64, {bits})?;"
                        )
                    } else {
                        format!("encode_bit_string_fixed_u128({writer}, *{inner_ref}, {bits})?;")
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
            TypeKind::Utf8String | TypeKind::OtherString => {
                format!("encode_utf8_string({writer}, {inner_ref})?;")
            }
            TypeKind::NumericString
            | TypeKind::PrintableString
            | TypeKind::VisibleString
            | TypeKind::IA5String
            | TypeKind::BmpString
            | TypeKind::UniversalString => {
                let (lb, ub, ext) = ctx.ir.size_bounds(tid);
                let alpha_expr = aper_alphabet_expr(ctx, tid);
                format!(
                    "encode_known_multiplier_string({writer}, {inner_ref}, TypeKind::{kind:?}, {lb}, {}, {ext}, {alpha_expr})?;",
                    fmt_opt_u32(ub)
                )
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

fn emit_encode_aper_int(
    ir: &RuleIrView<'_>,
    desc: &AperTypeDesc,
    tid: TypeId,
    val_ref: &str,
    writer: &str,
) -> String {
    let ext = desc.is_extensible();
    match desc.regime() {
        Some(AperRegime::ZeroBits) => {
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
        Some(
            AperRegime::ConstrainedBitField
            | AperRegime::OneOctetAligned
            | AperRegime::TwoOctetAligned
            | AperRegime::IndefiniteAligned,
        ) => {
            if desc.payload_start != NO_PAYLOAD {
                let wr = ir
                    .wide_range(WideRangeId::new(desc.payload_start))
                    .expect("wide_range entry must exist");
                if ext {
                    format!(
                        "encode_wide_extensible_int({writer}, (*{val_ref}) as i128, {}i128, {}i128)?;",
                        wr.lb, wr.ub
                    )
                } else {
                    format!(
                        "encode_wide_constrained_int({writer}, (*{val_ref}) as i128, {}i128, {}i128)?;",
                        wr.lb, wr.ub
                    )
                }
            } else {
                let lb = desc.lb_or_aux;
                let range = desc.range_or_ub as u64;
                if ext {
                    format!("encode_extensible_int({writer}, (*{val_ref}) as i64, {lb}, {range})?;")
                } else {
                    format!(
                        "encode_constrained_int({writer}, (*{val_ref}) as i64, {lb}, {range})?;"
                    )
                }
            }
        }
        Some(AperRegime::SemiConstrained) => {
            if desc.payload_start != NO_PAYLOAD {
                let wr = ir
                    .wide_range(WideRangeId::new(desc.payload_start))
                    .expect("wide_range entry must exist");
                if ext {
                    format!(
                        "{{ let __v = (*{val_ref}) as i128; if __v >= {}i128 {{ encode_bool({writer}, false)?; encode_semi_constrained_int_i128({writer}, __v, {}i128)?; }} else {{ encode_bool({writer}, true)?; encode_unconstrained_int_i128({writer}, __v)?; }} }}",
                        wr.lb, wr.lb
                    )
                } else {
                    format!(
                        "encode_semi_constrained_int_i128({writer}, (*{val_ref}) as i128, {}i128)?;",
                        wr.lb
                    )
                }
            } else {
                let lb = desc.lb_or_aux;
                if ext {
                    format!(
                        "{{ let __v = (*{val_ref}) as i64; if __v >= {lb} {{ encode_bool({writer}, false)?; encode_semi_constrained_int({writer}, __v, {lb})?; }} else {{ encode_bool({writer}, true)?; encode_unconstrained_int({writer}, __v)?; }} }}"
                    )
                } else {
                    format!("encode_semi_constrained_int({writer}, (*{val_ref}) as i64, {lb})?;")
                }
            }
        }
        Some(AperRegime::NormallySmall) => {
            format!("encode_normally_small_nonneg_int({writer}, (*{val_ref}) as u64)?;")
        }
        _ => {
            if ext {
                format!(
                    "{{ encode_bool({writer}, false)?; encode_unconstrained_int({writer}, (*{val_ref}) as i64)?; }}"
                )
            } else {
                format!("encode_unconstrained_int({writer}, (*{val_ref}) as i64)?;")
            }
        }
    }
}

fn format_aper_seq_of_encode_loop(
    writer: &str,
    slice_expr: &str,
    elem_stmt: &str,
    lb: u32,
    ub: Option<u32>,
    ext: bool,
) -> String {
    let unconstrained_loop = format!(
        "{{ let mut __off = 0usize; loop {{ match encode_length_unconstrained({writer}, __sl.len() - __off)? {{ UnconstrainedLen::Fragment(__chunk) => {{ for __item in &__sl[__off..__off + __chunk] {{ {elem_stmt} }} __off += __chunk; }} UnconstrainedLen::Complete(__last) => {{ for __item in &__sl[__off..__off + __last] {{ {elem_stmt} }} break; }} }} }} }}"
    );
    match ub {
        Some(u) if u < 65536 => {
            let root_encode = if lb == u {
                format!("for __item in __sl {{ {elem_stmt} }}")
            } else {
                format!(
                    "encode_length_constrained({writer}, __sl.len() as u32, {lb}, {u})?; for __item in __sl {{ {elem_stmt} }}"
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

fn emit_encode_aper_seq_of(
    ctx: &AperEmitter<'_>,
    tid: TypeId,
    val_ref: &str,
    writer: &str,
    predictor: &str,
) -> String {
    let Some(LogicalType::SeqOf(so)) = ctx.model.logical_type(tid) else {
        return String::new();
    };
    let elem_boxed = so.elem_storage == EdgeStorage::BoxedRef;
    let elem_stmt =
        emit_encode_value_stmt(ctx, so.elem_tid, elem_boxed, "__item", writer, predictor);
    let slice_expr = if so.static_cap > 0 {
        format!("({val_ref}).as_slice()")
    } else {
        format!("*{val_ref}")
    };
    format_aper_seq_of_encode_loop(
        writer,
        &slice_expr,
        &elem_stmt,
        so.size_lb,
        so.size_ub,
        so.size_extensible,
    )
}

fn aper_alphabet_expr(ctx: &AperEmitter<'_>, tid: TypeId) -> String {
    match ctx.lowered.remapped_alphabet(ctx.ir, tid) {
        None => "None".to_owned(),
        Some(aid) => {
            let id = aid.as_u32();
            format!(
                "Some((SCHEMA_IR.alphabet(AlphabetId::new({id})).ok_or(CodecError::InvalidLayout)?, SCHEMA_IR.alphabet_chars_slice(AlphabetId::new({id})).ok_or(CodecError::InvalidLayout)?))"
            )
        }
    }
}
