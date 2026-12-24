//! Specialized APER Phase 4 renderer for M9 unrolled `FlatIeContainer` and `FlatPduEnvelope`
//! codecs (`rust_aper/flat_ie_emit.rs`).
//!
//! Strictly pure Phase 4 rendering: reads frozen Phase 1 [`FlatIeContainerPlan`] /
//! [`FlatPduEnvelopePlan`] and Phase 2 inline hints, emits `#![no_std]` zero-`memset` /
//! zero-hot-stack-spill codecs matching `vasn-codec-aper/src/table/flat_ie.rs` wire semantics
//! bit-for-bit across APER.

use std::fmt::Write as _;

use vasn_ir::{TypeId, TypeKind};

use crate::codegen::model::{FlatIeContainerPlan, FlatPduEnvelopePlan, LogicalType};
use crate::codegen::profile::CodegenRule;
use crate::codegen::rust_common::{emit_pdu_convenience_methods, rust_type_expr};

use super::AperEmitter;
use super::expr::{
    emit_decode_into_stmt, emit_decode_unboxed_into_stmt, emit_decode_value_expr,
    emit_encode_value_stmt,
};

#[inline]
fn is_unit_type(ctx: &AperEmitter<'_>, raw_tid: TypeId) -> bool {
    let concrete = ctx.ir.resolve_alias(raw_tid);
    matches!(
        ctx.model.logical_type(concrete),
        Some(LogicalType::Leaf(TypeKind::Null)) | None
    )
}

/// Emits the single shared `#[cold] #[inline(never)]` unknown-IE collector helper so unrolled
/// extensible `FlatIeContainer::__decode_into` functions keep zero `[MaybeUninit<RawProtocolIe>; 8]`
/// buffer on their hot stack frames.
pub(super) fn emit_push_unknown_ie_helper(out: &mut String) {
    let _ = writeln!(out, "#[cold]");
    let _ = writeln!(out, "#[inline(never)]");
    let _ = writeln!(
        out,
        "fn __vasn_push_unknown_ie<'a>(arena: &mut BumpArena<'a>, ptr: &mut *mut RawProtocolIe<'a>, len: &mut usize, cap: &mut usize, ie: RawProtocolIe<'a>) -> Result<(), CodecError> {{"
    );
    let _ = writeln!(out, "    if *len >= *cap {{");
    let _ = writeln!(
        out,
        "        let new_cap = if *cap == 0 {{ 4 }} else {{ cap.checked_mul(2).ok_or(CodecError::ArenaOom)? }};"
    );
    let _ = writeln!(
        out,
        "        let new_bytes = new_cap.checked_mul(core::mem::size_of::<RawProtocolIe<'a>>()).ok_or(CodecError::ArenaOom)?;"
    );
    let _ = writeln!(
        out,
        "        let new_ptr = arena.alloc_raw(new_bytes, core::mem::align_of::<RawProtocolIe<'a>>())?.cast::<RawProtocolIe<'a>>();"
    );
    let _ = writeln!(out, "        if *len > 0 {{");
    let _ = writeln!(
        out,
        "            // SAFETY: `*ptr` holds `*len` initialized `RawProtocolIe<'a>` elements disjoint from `new_ptr`."
    );
    let _ = writeln!(
        out,
        "            unsafe {{ core::ptr::copy_nonoverlapping(*ptr, new_ptr, *len); }}"
    );
    let _ = writeln!(out, "        }}");
    let _ = writeln!(out, "        *ptr = new_ptr;");
    let _ = writeln!(out, "        *cap = new_cap;");
    let _ = writeln!(out, "    }}");
    let _ = writeln!(
        out,
        "    // SAFETY: `*len < *cap` and `*ptr` spans `*cap` aligned slots in `arena`."
    );
    let _ = writeln!(out, "    unsafe {{ (*ptr).add(*len).write(ie); }}");
    let _ = writeln!(out, "    *len += 1;");
    let _ = writeln!(out, "    Ok(())");
    let _ = writeln!(out, "}}\n");
}

/// Emits specialized unrolled `__decode_into` and `encode` for an APER `FlatIeContainer`.
pub(super) fn emit_flat_ie_container_codegen(
    out: &mut String,
    ctx: &AperEmitter<'_>,
    tid: TypeId,
    export_pub: bool,
) {
    let Some(LogicalType::FlatIeContainer(c)) = ctx.model.logical_type(tid) else {
        return;
    };
    let Some(dec) = ctx.decisions.decision(tid) else {
        return;
    };
    let name = ctx.names.type_name(tid);
    let field_names = &ctx.names.flat_container_fields[&tid];
    let has_lt = ctx.model.has_lifetime(tid);
    let is_recursive = ctx.model.is_recursive(tid);
    let vis = if export_pub { "pub " } else { "" };
    let impl_hdr = if has_lt {
        format!("impl<'a> {name}<'a>")
    } else {
        format!("impl {name}")
    };
    let dec_into_sig = if has_lt {
        "unsafe fn __decode_into(reader: &mut BitReader<'a>, arena: &mut BumpArena<'a>, dst: *mut Self) -> Result<(), CodecError>"
    } else {
        "unsafe fn __decode_into<'a>(reader: &mut BitReader<'a>, arena: &mut BumpArena<'a>, dst: *mut Self) -> Result<(), CodecError>"
    };
    let dec_inline = dec.decode_inline.as_rust_attr();
    let enc_inline = dec.encode_inline.as_rust_attr();

    if !export_pub {
        let _ = writeln!(out, "#[allow(dead_code)]");
    }
    let _ = writeln!(out, "{impl_hdr} {{");
    emit_flat_container_decode(
        out,
        ctx,
        c,
        field_names,
        dec_into_sig,
        dec_inline,
        is_recursive,
    );
    emit_flat_container_encode(out, ctx, tid, c, field_names, vis, enc_inline);
    if export_pub {
        emit_pdu_convenience_methods(out, has_lt, true, CodegenRule::Aper);
    }
    let _ = writeln!(out, "}}\n");
}

#[allow(clippy::too_many_arguments)]
fn emit_flat_container_decode(
    out: &mut String,
    ctx: &AperEmitter<'_>,
    c: &FlatIeContainerPlan,
    field_names: &[String],
    dec_into_sig: &str,
    dec_inline: &str,
    is_recursive: bool,
) {
    let lb = if c.is_ext_container { 1u32 } else { 0u32 };
    let mut mandatory_mask = 0u64;
    let mut opt_mask = 0u64;
    for (idx, entry) in c.entries.iter().enumerate() {
        if entry.is_mandatory {
            mandatory_mask |= 1u64 << idx;
        } else {
            opt_mask |= 1u64 << idx;
        }
    }

    let _ = writeln!(out, "    #[allow(dead_code)]");
    let _ = writeln!(out, "    {dec_inline}");
    let _ = writeln!(out, "    {dec_into_sig} {{");
    if is_recursive {
        let _ = writeln!(out, "        reader.enter_depth()?;");
        let _ = writeln!(out, "        let __res: Result<(), CodecError> = (|| {{");
    }
    let _ = writeln!(out, "        let _ = (&reader, &arena, dst);");
    if c.has_outer_seq_ext {
        let _ = writeln!(out, "        let __has_outer_ext = decode_bool(reader)?;");
    }
    let _ = writeln!(
        out,
        "        let __wire_count = decode_length_constrained(reader, {lb}, 65535)? as usize;"
    );
    if !c.entries.is_empty() {
        let _ = writeln!(out, "        let mut __seen_mask: u64 = 0;");
    }
    if c.extensible {
        let _ = writeln!(
            out,
            "        let mut __unk_ptr: *mut RawProtocolIe<'a> = core::ptr::null_mut();"
        );
        let _ = writeln!(out, "        let mut __unk_len: usize = 0;");
        let _ = writeln!(out, "        let mut __unk_cap: usize = 0;");
    }

    let _ = writeln!(out, "        for _ in 0..__wire_count {{");
    if c.entries.is_empty() {
        if c.extensible {
            let _ = writeln!(
                out,
                "            let __wire_id = decode_constrained_int(reader, 0, 65536)? as u16;"
            );
            let _ = writeln!(
                out,
                "            let __wire_crit = decode_constrained_int(reader, 0, 3)? as u8;"
            );
            let _ = writeln!(
                out,
                "            let (_, __raw) = decode_open_type_reader(reader, arena)?;"
            );
            let _ = writeln!(
                out,
                "            __vasn_push_unknown_ie(arena, &mut __unk_ptr, &mut __unk_len, &mut __unk_cap, RawProtocolIe {{ id: __wire_id, criticality: __wire_crit, value: __raw }})?;"
            );
        } else {
            let _ = writeln!(
                out,
                "            let _ = decode_constrained_int(reader, 0, 65536)?;"
            );
            let _ = writeln!(
                out,
                "            let _ = decode_constrained_int(reader, 0, 3)?;"
            );
            let _ = writeln!(
                out,
                "            let (_, _) = decode_open_type_reader(reader, arena)?;"
            );
            let _ = writeln!(
                out,
                "            return Err(CodecError::UnknownNonExtensibleKey);"
            );
        }
    } else {
        let _ = writeln!(
            out,
            "            let __wire_id = decode_constrained_int(reader, 0, 65536)? as u16;"
        );
        if c.extensible {
            let _ = writeln!(
                out,
                "            let __wire_crit = decode_constrained_int(reader, 0, 3)? as u8;"
            );
            let _ = writeln!(
                out,
                "            let (mut __ie_sub, __raw) = decode_open_type_reader(reader, arena)?;"
            );
        } else {
            let _ = writeln!(
                out,
                "            let _ = decode_constrained_int(reader, 0, 3)?;"
            );
            let _ = writeln!(
                out,
                "            let (mut __ie_sub, _) = decode_open_type_reader(reader, arena)?;"
            );
        }
        let _ = writeln!(out, "            let __ie_sub_ref = &mut __ie_sub;");
        let _ = writeln!(out, "            let _ = &__ie_sub_ref;");
        let _ = writeln!(out, "            match __wire_id {{");
        for (idx, (entry, fname)) in c.entries.iter().zip(field_names.iter()).enumerate() {
            let bit = 1u64 << idx;
            let _ = writeln!(out, "                {} => {{", entry.id);
            let _ = writeln!(
                out,
                "                    if (__seen_mask & {bit:#x}u64) != 0 {{ return Err(CodecError::DuplicateIe); }}"
            );
            let _ = writeln!(out, "                    __seen_mask |= {bit:#x}u64;");
            match (entry.is_mandatory, entry.use_arena_ref) {
                (true, false) => {
                    let stmt = emit_decode_into_stmt(
                        ctx,
                        entry.target_tid,
                        false,
                        "__slot",
                        "__ie_sub_ref",
                        "arena",
                    );
                    let _ = writeln!(
                        out,
                        "                    // SAFETY: `dst` is aligned and writable for `Self`."
                    );
                    let _ = writeln!(
                        out,
                        "                    let __slot = unsafe {{ core::ptr::addr_of_mut!((*dst).{fname}) }};"
                    );
                    let _ = writeln!(out, "                    {stmt}");
                }
                (true, true) => {
                    let concrete = ctx.ir.resolve_alias(entry.target_tid);
                    let base_ty =
                        rust_type_expr(ctx.ir, ctx.model, ctx.names, entry.target_tid, false, "'a");
                    let stmt = emit_decode_unboxed_into_stmt(
                        ctx,
                        concrete,
                        "__p",
                        "__ie_sub_ref",
                        "arena",
                    );
                    let _ = writeln!(
                        out,
                        "                    let __p = arena.alloc_uninit_ptr::<{base_ty}>()?;"
                    );
                    let _ = writeln!(out, "                    {stmt}");
                    let _ = writeln!(
                        out,
                        "                    /* SAFETY: `__p` is initialized in `arena` for `'a`; `dst` is aligned and writable for `Self`. */ unsafe {{ core::ptr::addr_of_mut!((*dst).{fname}).write(&*__p); }}"
                    );
                }
                (false, true) => {
                    let concrete = ctx.ir.resolve_alias(entry.target_tid);
                    let base_ty =
                        rust_type_expr(ctx.ir, ctx.model, ctx.names, entry.target_tid, false, "'a");
                    let stmt = emit_decode_unboxed_into_stmt(
                        ctx,
                        concrete,
                        "__p",
                        "__ie_sub_ref",
                        "arena",
                    );
                    let _ = writeln!(
                        out,
                        "                    let __p = arena.alloc_uninit_ptr::<{base_ty}>()?;"
                    );
                    let _ = writeln!(out, "                    {stmt}");
                    let _ = writeln!(
                        out,
                        "                    /* SAFETY: `__p` is initialized in `arena` for `'a`; `dst` is aligned and writable for `Self`. */ unsafe {{ core::ptr::addr_of_mut!((*dst).{fname}).write(Some(&*__p)); }}"
                    );
                }
                (false, false) => {
                    let stmt = emit_decode_into_stmt(
                        ctx,
                        entry.target_tid,
                        false,
                        "__val_ptr",
                        "__ie_sub_ref",
                        "arena",
                    );
                    let _ = writeln!(
                        out,
                        "                    // SAFETY: `dst` is aligned and writable for `Self`."
                    );
                    let _ = writeln!(
                        out,
                        "                    let __slot = unsafe {{ core::ptr::addr_of_mut!((*dst).{fname}) }};"
                    );
                    let _ = writeln!(
                        out,
                        "                    // SAFETY: `__slot` points to valid `AsnOpt` storage."
                    );
                    let _ = writeln!(
                        out,
                        "                    let __val_ptr = unsafe {{ AsnOpt::some_payload_ptr(__slot) }};"
                    );
                    let _ = writeln!(out, "                    {stmt}");
                    let _ = writeln!(
                        out,
                        "                    /* SAFETY: Payload at `__val_ptr` was initialized above. */ unsafe {{ AsnOpt::mark_some_at(__slot); }}"
                    );
                }
            }
            let _ = writeln!(out, "                }}");
        }
        if c.extensible {
            let _ = writeln!(out, "                _ => {{");
            let _ = writeln!(
                out,
                "                    __vasn_push_unknown_ie(arena, &mut __unk_ptr, &mut __unk_len, &mut __unk_cap, RawProtocolIe {{ id: __wire_id, criticality: __wire_crit, value: __raw }})?;"
            );
            let _ = writeln!(out, "                }}");
        } else {
            let _ = writeln!(
                out,
                "                _ => return Err(CodecError::UnknownNonExtensibleKey),"
            );
        }
        let _ = writeln!(out, "            }}");
    }
    let _ = writeln!(out, "        }}");

    if mandatory_mask != 0 {
        let _ = writeln!(
            out,
            "        if (__seen_mask & {mandatory_mask:#x}u64) != {mandatory_mask:#x}u64 {{ return Err(CodecError::MissingMandatoryIe); }}"
        );
    }

    if opt_mask != 0 {
        let _ = writeln!(out, "        let __absent = (!__seen_mask) & {opt_mask:#x}u64;");
        let _ = writeln!(out, "        if __absent != 0 {{");
        let _ = writeln!(
            out,
            "            // SAFETY: `dst` is aligned and writable; initialize only absent optional slots as `None`."
        );
        let _ = writeln!(out, "            unsafe {{");
        for (idx, (entry, fname)) in c.entries.iter().zip(field_names.iter()).enumerate() {
            if entry.is_mandatory {
                continue;
            }
            let bit = 1u64 << idx;
            if entry.use_arena_ref {
                let _ = writeln!(
                    out,
                    "                if (__absent & {bit:#x}u64) != 0 {{ core::ptr::addr_of_mut!((*dst).{fname}).write(None); }}"
                );
            } else {
                let _ = writeln!(
                    out,
                    "                if (__absent & {bit:#x}u64) != 0 {{ AsnOpt::write_none_at(core::ptr::addr_of_mut!((*dst).{fname})); }}"
                );
            }
        }
        let _ = writeln!(out, "            }}");
        let _ = writeln!(out, "        }}");
    }

    if c.extensible {
        let _ = writeln!(
            out,
            "        let __unk_slice: &'a [RawProtocolIe<'a>] = if __unk_len == 0 {{ &[] }} else {{ /* SAFETY: `__unk_ptr` holds `__unk_len` initialized `RawProtocolIe<'a>` elements in `arena` for `'a`. */ unsafe {{ core::slice::from_raw_parts(__unk_ptr.cast_const(), __unk_len) }} }};"
        );
        let _ = writeln!(
            out,
            "        /* SAFETY: `dst` is aligned and writable for `Self`. */ unsafe {{ core::ptr::addr_of_mut!((*dst).unknown_ies).write(__unk_slice); }}"
        );
    }

    if c.has_outer_seq_ext {
        let _ = writeln!(
            out,
            "        if __has_outer_ext {{ skip_unknown_extensions(reader)?; }}"
        );
    }

    if is_recursive {
        let _ = writeln!(out, "        Ok(())");
        let _ = writeln!(out, "        }})();");
        let _ = writeln!(out, "        reader.exit_depth();");
        let _ = writeln!(out, "        __res");
    } else {
        let _ = writeln!(out, "        Ok(())");
    }
    let _ = writeln!(out, "    }}\n");
}

#[allow(clippy::too_many_arguments)]
fn emit_flat_container_encode(
    out: &mut String,
    ctx: &AperEmitter<'_>,
    tid: TypeId,
    c: &FlatIeContainerPlan,
    field_names: &[String],
    vis: &str,
    enc_inline: &str,
) {
    let lb = if c.is_ext_container { 1u32 } else { 0u32 };
    let mandatory_cnt = c.entries.iter().filter(|e| e.is_mandatory).count();
    let opt_cnt = c.entries.len() - mandatory_cnt;
    let count_mut = if opt_cnt > 0 || c.extensible {
        "mut "
    } else {
        ""
    };

    let _ = writeln!(out, "    {enc_inline}");
    let _ = writeln!(
        out,
        "    {vis}fn encode(&self, writer: &mut BitWriter<'_>, predictor: &mut OpenTypeLenPredictor) -> Result<(), CodecError> {{"
    );
    let _ = writeln!(out, "        let _ = (&writer, &predictor);");
    let _ = writeln!(
        out,
        "        let {count_mut}__total_count: usize = {mandatory_cnt};"
    );
    for (entry, fname) in c.entries.iter().zip(field_names.iter()) {
        if !entry.is_mandatory {
            let _ = writeln!(
                out,
                "        __total_count += self.{fname}.is_some() as usize;"
            );
        }
    }
    if c.extensible {
        let _ = writeln!(
            out,
            "        __total_count = __total_count.checked_add(self.unknown_ies.len()).ok_or(CodecError::InvalidConstraint)?;"
        );
    }
    let _ = writeln!(
        out,
        "        let __total_u32 = u32::try_from(__total_count).map_err(|_| CodecError::InvalidConstraint)?;"
    );
    if lb > 0 {
        let _ = writeln!(
            out,
            "        if __total_u32 < {lb} || __total_u32 > 65535 {{ return Err(CodecError::InvalidConstraint); }}"
        );
    } else {
        let _ = writeln!(
            out,
            "        if __total_u32 > 65535 {{ return Err(CodecError::InvalidConstraint); }}"
        );
    }
    if c.has_outer_seq_ext {
        let _ = writeln!(out, "        encode_bool(writer, false)?;");
    }
    let _ = writeln!(
        out,
        "        encode_length_constrained(writer, __total_u32, {lb}, 65535)?;"
    );

    // Emit present known IEs in strict ASN.1 declaration order.
    for (idx, (entry, fname)) in c.entries.iter().zip(field_names.iter()).enumerate() {
        let pred_id = (tid.as_u32().wrapping_mul(43) ^ (idx as u32)) & 1023;
        let is_unit = !entry.use_arena_ref && is_unit_type(ctx, entry.target_tid);
        match (entry.is_mandatory, entry.use_arena_ref) {
            (true, false) => {
                let _ = writeln!(
                    out,
                    "        encode_constrained_int(writer, {}i64, 0, 65536)?;",
                    entry.id
                );
                let _ = writeln!(
                    out,
                    "        encode_constrained_int(writer, {}i64, 0, 3)?;",
                    entry.criticality
                );
                if is_unit {
                    let _ = writeln!(out, "        encode_open_type_empty(writer)?;");
                } else {
                    let stmt = emit_encode_value_stmt(
                        ctx,
                        entry.target_tid,
                        false,
                        &format!("&self.{fname}"),
                        "__ie_sub",
                        "__ie_pred",
                    );
                    let _ = writeln!(
                        out,
                        "        encode_open_type_predicted_in_place(writer, {pred_id}, predictor, |__ie_sub, __ie_pred| {{ let _ = __ie_pred; {stmt} Ok(()) }})?;"
                    );
                }
            }
            (true, true) => {
                let _ = writeln!(
                    out,
                    "        encode_constrained_int(writer, {}i64, 0, 65536)?;",
                    entry.id
                );
                let _ = writeln!(
                    out,
                    "        encode_constrained_int(writer, {}i64, 0, 3)?;",
                    entry.criticality
                );
                let stmt = emit_encode_value_stmt(
                    ctx,
                    entry.target_tid,
                    false,
                    &format!("self.{fname}"),
                    "__ie_sub",
                    "__ie_pred",
                );
                let _ = writeln!(
                    out,
                    "        encode_open_type_predicted_in_place(writer, {pred_id}, predictor, |__ie_sub, __ie_pred| {{ let _ = __ie_pred; {stmt} Ok(()) }})?;"
                );
            }
            (false, true) => {
                let stmt = emit_encode_value_stmt(
                    ctx,
                    entry.target_tid,
                    false,
                    "__v",
                    "__ie_sub",
                    "__ie_pred",
                );
                let _ = writeln!(out, "        if let Some(__v) = self.{fname} {{");
                let _ = writeln!(
                    out,
                    "            encode_constrained_int(writer, {}i64, 0, 65536)?;",
                    entry.id
                );
                let _ = writeln!(
                    out,
                    "            encode_constrained_int(writer, {}i64, 0, 3)?;",
                    entry.criticality
                );
                let _ = writeln!(
                    out,
                    "            encode_open_type_predicted_in_place(writer, {pred_id}, predictor, |__ie_sub, __ie_pred| {{ let _ = __ie_pred; {stmt} Ok(()) }})?;"
                );
                let _ = writeln!(out, "        }}");
            }
            (false, false) => {
                if is_unit {
                    let _ = writeln!(out, "        if self.{fname}.is_some() {{");
                    let _ = writeln!(
                        out,
                        "            encode_constrained_int(writer, {}i64, 0, 65536)?;",
                        entry.id
                    );
                    let _ = writeln!(
                        out,
                        "            encode_constrained_int(writer, {}i64, 0, 3)?;",
                        entry.criticality
                    );
                    let _ = writeln!(out, "            encode_open_type_empty(writer)?;");
                    let _ = writeln!(out, "        }}");
                } else {
                    let stmt = emit_encode_value_stmt(
                        ctx,
                        entry.target_tid,
                        false,
                        "__v",
                        "__ie_sub",
                        "__ie_pred",
                    );
                    let _ = writeln!(out, "        if let Some(__v) = self.{fname}.as_ref() {{");
                    let _ = writeln!(
                        out,
                        "            encode_constrained_int(writer, {}i64, 0, 65536)?;",
                        entry.id
                    );
                    let _ = writeln!(
                        out,
                        "            encode_constrained_int(writer, {}i64, 0, 3)?;",
                        entry.criticality
                    );
                    let _ = writeln!(
                        out,
                        "            encode_open_type_predicted_in_place(writer, {pred_id}, predictor, |__ie_sub, __ie_pred| {{ let _ = __ie_pred; {stmt} Ok(()) }})?;"
                    );
                    let _ = writeln!(out, "        }}");
                }
            }
        }
    }

    if c.extensible {
        let _ = writeln!(out, "        for __raw_ie in self.unknown_ies {{");
        let _ = writeln!(
            out,
            "            encode_constrained_int(writer, __raw_ie.id as i64, 0, 65536)?;"
        );
        let _ = writeln!(
            out,
            "            encode_constrained_int(writer, __raw_ie.criticality as i64, 0, 3)?;"
        );
        let _ = writeln!(out, "            encode_open_type_raw(writer, __raw_ie.value)?;");
        let _ = writeln!(out, "        }}");
    }

    let _ = writeln!(out, "        Ok(())");
    let _ = writeln!(out, "    }}");
}

/// Emits specialized unrolled `__decode_into` and `encode` for an APER `FlatPduEnvelope`.
pub(super) fn emit_flat_pdu_envelope_codegen(
    out: &mut String,
    ctx: &AperEmitter<'_>,
    tid: TypeId,
    export_pub: bool,
) {
    let Some(LogicalType::FlatPduEnvelope(env)) = ctx.model.logical_type(tid) else {
        return;
    };
    let Some(dec) = ctx.decisions.decision(tid) else {
        return;
    };
    let name = ctx.names.type_name(tid);
    let variants = &ctx.names.flat_pdu_variants[&tid];
    let is_recursive = ctx.model.is_recursive(tid);
    let vis = if export_pub { "pub " } else { "" };
    let dec_inline = dec.decode_inline.as_rust_attr();
    let enc_inline = dec.encode_inline.as_rust_attr();

    if !export_pub {
        let _ = writeln!(out, "#[allow(dead_code)]");
    }
    let _ = writeln!(out, "impl<'a> {name}<'a> {{");
    emit_flat_pdu_envelope_decode(out, ctx, env, variants, dec_inline, is_recursive);
    emit_flat_pdu_envelope_encode(out, ctx, tid, env, variants, vis, enc_inline);
    if export_pub {
        emit_pdu_convenience_methods(out, true, true, CodegenRule::Aper);
    }
    let _ = writeln!(out, "}}\n");
}

fn emit_flat_pdu_envelope_decode(
    out: &mut String,
    ctx: &AperEmitter<'_>,
    env: &FlatPduEnvelopePlan,
    variants: &[String],
    dec_inline: &str,
    is_recursive: bool,
) {
    let key_range = if env.key_u16 { 65536u64 } else { 256u64 };

    let _ = writeln!(out, "    #[allow(dead_code)]");
    let _ = writeln!(out, "    {dec_inline}");
    let _ = writeln!(
        out,
        "    unsafe fn __decode_into(reader: &mut BitReader<'a>, arena: &mut BumpArena<'a>, dst: *mut Self) -> Result<(), CodecError> {{"
    );
    if is_recursive {
        let _ = writeln!(out, "        reader.enter_depth()?;");
        let _ = writeln!(out, "        let __res: Result<(), CodecError> = (|| {{");
    }
    let _ = writeln!(
        out,
        "        let __wire_id = decode_constrained_int(reader, 0, {key_range})? as u16;"
    );
    let _ = writeln!(
        out,
        "        let __wire_crit = decode_constrained_int(reader, 0, 3)? as u8;"
    );
    let _ = writeln!(
        out,
        "        let (mut __ie_sub, __raw) = decode_open_type_reader(reader, arena)?;"
    );
    let _ = writeln!(out, "        let __ie_sub_ref = &mut __ie_sub;");
    let _ = writeln!(out, "        let _ = &__ie_sub_ref;");
    let _ = writeln!(out, "        match __wire_id {{");
    for (entry, vname) in env.entries.iter().zip(variants.iter()) {
        let payload_ty =
            rust_type_expr(ctx.ir, ctx.model, ctx.names, entry.target_tid, entry.use_arena_ref, "'a");
        if payload_ty == "()" {
            let _ = writeln!(
                out,
                "            {} => {{ /* SAFETY: `dst` is aligned and writable for `Self`. */ unsafe {{ dst.write(Self::{vname}); }} }}",
                entry.id
            );
        } else if entry.use_arena_ref {
            let concrete = ctx.ir.resolve_alias(entry.target_tid);
            let base_ty =
                rust_type_expr(ctx.ir, ctx.model, ctx.names, entry.target_tid, false, "'a");
            let stmt =
                emit_decode_unboxed_into_stmt(ctx, concrete, "__p", "__ie_sub_ref", "arena");
            let _ = writeln!(out, "            {} => {{", entry.id);
            let _ = writeln!(
                out,
                "                let __p = arena.alloc_uninit_ptr::<{base_ty}>()?;"
            );
            let _ = writeln!(out, "                {stmt}");
            let _ = writeln!(
                out,
                "                /* SAFETY: `__p` is initialized in `arena` for `'a`; `dst` is aligned and writable for `Self`. */ unsafe {{ dst.write(Self::{vname}(&*__p)); }}"
            );
            let _ = writeln!(out, "            }}");
        } else {
            let expr =
                emit_decode_value_expr(ctx, entry.target_tid, false, "__ie_sub_ref", "arena");
            let _ = writeln!(out, "            {} => {{", entry.id);
            let _ = writeln!(out, "                let __v = {expr};");
            let _ = writeln!(
                out,
                "                /* SAFETY: `dst` is aligned and writable for `Self`. */ unsafe {{ dst.write(Self::{vname}(__v)); }}"
            );
            let _ = writeln!(out, "            }}");
        }
    }
    let _ = writeln!(
        out,
        "            _ => {{ /* SAFETY: `dst` is aligned and writable for `Self`. */ unsafe {{ dst.write(Self::Unknown(RawProtocolIe {{ id: __wire_id, criticality: __wire_crit, value: __raw }})); }} }}"
    );
    let _ = writeln!(out, "        }}");

    if is_recursive {
        let _ = writeln!(out, "        Ok(())");
        let _ = writeln!(out, "        }})();");
        let _ = writeln!(out, "        reader.exit_depth();");
        let _ = writeln!(out, "        __res");
    } else {
        let _ = writeln!(out, "        Ok(())");
    }
    let _ = writeln!(out, "    }}\n");
}

#[allow(clippy::too_many_arguments)]
fn emit_flat_pdu_envelope_encode(
    out: &mut String,
    ctx: &AperEmitter<'_>,
    tid: TypeId,
    env: &FlatPduEnvelopePlan,
    variants: &[String],
    vis: &str,
    enc_inline: &str,
) {
    let key_range = if env.key_u16 { 65536u64 } else { 256u64 };

    let _ = writeln!(out, "    {enc_inline}");
    let _ = writeln!(
        out,
        "    {vis}fn encode(&self, writer: &mut BitWriter<'_>, predictor: &mut OpenTypeLenPredictor) -> Result<(), CodecError> {{"
    );
    let _ = writeln!(out, "        let _ = (&writer, &predictor);");
    let _ = writeln!(out, "        match self {{");
    for (idx, (entry, vname)) in env.entries.iter().zip(variants.iter()).enumerate() {
        let payload_ty =
            rust_type_expr(ctx.ir, ctx.model, ctx.names, entry.target_tid, entry.use_arena_ref, "'a");
        let pred_id = (tid.as_u32().wrapping_mul(53) ^ (idx as u32)) & 1023;
        if payload_ty == "()" {
            let _ = writeln!(out, "            Self::{vname} => {{");
            let _ = writeln!(
                out,
                "                encode_constrained_int(writer, {}i64, 0, {key_range})?;",
                entry.id
            );
            let _ = writeln!(
                out,
                "                encode_constrained_int(writer, {}i64, 0, 3)?;",
                entry.criticality
            );
            let _ = writeln!(out, "                encode_open_type_empty(writer)");
            let _ = writeln!(out, "            }}");
        } else {
            let stmt = emit_encode_value_stmt(
                ctx,
                entry.target_tid,
                entry.use_arena_ref,
                "__v",
                "__ie_sub",
                "__ie_pred",
            );
            let _ = writeln!(out, "            Self::{vname}(__v) => {{");
            let _ = writeln!(
                out,
                "                encode_constrained_int(writer, {}i64, 0, {key_range})?;",
                entry.id
            );
            let _ = writeln!(
                out,
                "                encode_constrained_int(writer, {}i64, 0, 3)?;",
                entry.criticality
            );
            let _ = writeln!(
                out,
                "                encode_open_type_predicted_in_place(writer, {pred_id}, predictor, |__ie_sub, __ie_pred| {{ let _ = __ie_pred; {stmt} Ok(()) }})"
            );
            let _ = writeln!(out, "            }}");
        }
    }
    let _ = writeln!(out, "            Self::Unknown(__raw_ie) => {{");
    let _ = writeln!(
        out,
        "                encode_constrained_int(writer, __raw_ie.id as i64, 0, {key_range})?;"
    );
    let _ = writeln!(
        out,
        "                encode_constrained_int(writer, __raw_ie.criticality as i64, 0, 3)?;"
    );
    let _ = writeln!(
        out,
        "                encode_open_type_raw(writer, __raw_ie.value)"
    );
    let _ = writeln!(out, "            }}");
    let _ = writeln!(out, "        }}");
    let _ = writeln!(out, "    }}");
}
