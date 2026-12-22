#![allow(unused_imports)]

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

use vasn_ir::{
    AlphabetId, EmitMode, IrTables, MemberEntry, NO_PAYLOAD, StorageRepr, TypeFlags, TypeId,
    TypeKind, UperRegime, UperTypeDesc,
};

use crate::codegen::CodegenPlan;
use crate::codegen::ir_query::{
    is_inline_bit_string, open_type_ioc_set, resolve_alias, seq_member_open_type_key,
};
use crate::codegen::model::BoxEdge;
use crate::codegen::rust_common::rust_type_expr;


use super::*;
use super::expr::*;
use super::seq::*;
use super::table_builder::*;
use super::table_classify::*;

pub(super) fn emit_choice_codec(
    out: &mut String,
    ctx: &UperEmitCtx<'_, '_, '_>,
    tid: TypeId,
    export_pub: bool,
) {
    let desc = ctx.tables.uper_types[tid.index()];
    let name = ctx.names.type_name(tid);
    let has_lt = ctx.plan.model.has_lifetime(tid);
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

    // Table-eligible CHOICE: 1-line delegation to trusted `decode_choice_into_trusted` / `encode_choice_trusted`!
    if let Some(&choice_idx) = ctx.choice_indices.get(&tid) {
        let is_root = ctx
            .plan
            .model
            .roots
            .iter()
            .any(|&r| r == tid || resolve_alias(ctx.tables, r) == tid);
        let wrapper_inline_attr = if is_root || ctx.plan.model.is_recursive(tid) {
            "#[inline(never)]"
        } else {
            "#[inline]"
        };
        if !export_pub {
            let _ = writeln!(out, "#[allow(dead_code)]");
        }
        let _ = writeln!(out, "{impl_hdr} {{");
        let _ = writeln!(out, "    #[allow(dead_code)]");
        let _ = writeln!(out, "    {wrapper_inline_attr}");
        let _ = writeln!(out, "    {dec_into_sig} {{");
        let _ = writeln!(
            out,
            "        // SAFETY: `Self` is `#[repr(C, u16)]` and `UPER_TABLE_SCHEMA.choices[{choice_idx}]` was"
        );
        let _ = writeln!(
            out,
            "        // generated in lockstep and compile-time asserted by `vasn-compiler`; caller validated `dst`."
        );
        let _ = writeln!(
            out,
            "        unsafe {{ decode_choice_into_trusted(reader, arena, &UPER_TABLE_SCHEMA, {choice_idx}, dst.cast::<u8>(), 0) }}"
        );
        let _ = writeln!(out, "    }}\n");

        let _ = writeln!(out, "    {wrapper_inline_attr}");
        let _ = writeln!(
            out,
            "    {vis}fn encode(&self, writer: &mut BitWriter<'_>, predictor: &mut OpenTypeLenPredictor) -> Result<(), CodecError> {{"
        );
        let _ = writeln!(
            out,
            "        // SAFETY: `Self` is `#[repr(C, u16)]` and `UPER_TABLE_SCHEMA.choices[{choice_idx}]` was"
        );
        let _ = writeln!(
            out,
            "        // generated in lockstep and compile-time asserted by `vasn-compiler`."
        );
        let _ = writeln!(
            out,
            "        unsafe {{ encode_choice_trusted(writer, predictor, &UPER_TABLE_SCHEMA, {choice_idx}, self) }}"
        );
        let _ = writeln!(out, "    }}");
        if export_pub {
            emit_pdu_convenience_methods(out, has_lt, true);
        }
        let _ = writeln!(out, "}}\n");
        return;
    }

    let tier = ctx.plan.schedule.emit_mode_of(tid);
    let is_hot = ctx.plan.schedule.is_hot(tid);
    let outline_ext = ctx.plan.schedule.should_outline_extensions(ctx.tables, tid);
    let choice_hdr_fusion = ctx.plan.opt.choice_header_fusion_of(tid);
    let start = desc.payload_start as usize;
    let root_cnt = usize::from(desc.payload_count);
    let ext_cnt = usize::from(desc.ext_count);
    let repr_c_u16 = (root_cnt + ext_cnt) < usize::from(u16::MAX);
    let is_recursive = ctx.plan.model.is_recursive(tid);
    let dec_inline_attr = match tier {
        EmitMode::Table => "#[inline(never)]",
        EmitMode::Unrolled => {
            if is_hot && !is_recursive && root_cnt <= 4 && ext_cnt == 0 {
                "#[inline(always)]"
            } else {
                "#[inline]"
            }
        }
    };
    let enc_inline_attr = match tier {
        EmitMode::Table => "#[inline(never)]",
        EmitMode::Unrolled => "#[inline]",
    };
    let cold_dec_sig = if has_lt {
        "unsafe fn __decode_ext_cold(reader: &mut BitReader<'a>, arena: &mut BumpArena<'a>, dst: *mut Self) -> Result<(), CodecError>"
    } else {
        "unsafe fn __decode_ext_cold<'a>(reader: &mut BitReader<'a>, arena: &mut BumpArena<'a>, dst: *mut Self) -> Result<(), CodecError>"
    };

    let extensible = desc.is_extensible();
    let variants = &ctx.names.choice_variants[&tid];

    if !export_pub {
        let _ = writeln!(out, "#[allow(dead_code)]");
    }
    let _ = writeln!(out, "{impl_hdr} {{");
    let _ = writeln!(out, "    #[allow(dead_code)]");
    let _ = writeln!(out, "    {dec_inline_attr}");
    let _ = writeln!(out, "    {dec_into_sig} {{");
    if is_recursive {
        let _ = writeln!(out, "        reader.enter_depth()?;");
        let _ = writeln!(out, "        let __res: Result<(), CodecError> = (|| {{");
    }
    let _ = writeln!(out, "        let _ = (&reader, &arena, dst);");

    if extensible {
        if outline_ext {
            let _ = writeln!(out, "        if decode_bool(reader)? {{");
            let _ = writeln!(
                out,
                "            return unsafe {{ Self::__decode_ext_cold(reader, arena, dst) }};"
            );
            let _ = writeln!(out, "        }}");
        } else {
            let _ = writeln!(out, "        if decode_bool(reader)? {{");
            emit_choice_ext_decode_body(out, ctx, tid, repr_c_u16, "            ");
            let _ = writeln!(out, "        }}");
        }
    }

    if root_cnt == 0 {
        let _ = writeln!(out, "        Err(CodecError::InvalidChoiceIndex)");
    } else if root_cnt == 1 {
        let m = ctx.tables.members[start];
        let vname = &variants[0];
        let boxed = ctx.plan.model.is_boxed(tid, BoxEdge::Member(0));
        let payload_ty =
            rust_type_expr(ctx.tables, &ctx.plan.model, ctx.names, m.type_id, boxed, "'a");
        if repr_c_u16 {
            if payload_ty == "()" {
                let _ = writeln!(out, "        unsafe {{ dst.cast::<u16>().write(0u16); }}");
                let _ = writeln!(out, "        Ok(())");
            } else {
                let into_stmt =
                    emit_decode_into_stmt(ctx, m.type_id, boxed, "__p", "reader", "arena");
                let _ = writeln!(
                    out,
                    "        let __p = unsafe {{ dst.cast::<u8>().add(core::mem::align_of::<Self>()).cast::<{payload_ty}>() }};"
                );
                let _ = writeln!(out, "        {into_stmt}");
                let _ = writeln!(out, "        unsafe {{ dst.cast::<u16>().write(0u16); }}");
                let _ = writeln!(out, "        Ok(())");
            }
        } else if payload_ty == "()" {
            let _ = writeln!(out, "        unsafe {{ dst.write(Self::{vname}); }}");
            let _ = writeln!(out, "        Ok(())");
        } else {
            let expr = emit_decode_value_expr(ctx, m.type_id, boxed, "reader", "arena");
            let _ = writeln!(out, "        let __v = Self::{vname}({expr});");
            let _ = writeln!(out, "        unsafe {{ dst.write(__v); }}");
            let _ = writeln!(out, "        Ok(())");
        }
    } else {
        let _ = writeln!(
            out,
            "        match decode_constrained_int(reader, 0, {root_cnt})? {{"
        );
        for offset in 0..root_cnt {
            let m = ctx.tables.members[start + offset];
            let vname = &variants[offset];
            let boxed = ctx.plan.model.is_boxed(tid, BoxEdge::Member(offset));
            let payload_ty =
                rust_type_expr(ctx.tables, &ctx.plan.model, ctx.names, m.type_id, boxed, "'a");
            if repr_c_u16 {
                if payload_ty == "()" {
                    let _ = writeln!(
                        out,
                        "            {offset} => {{ unsafe {{ dst.cast::<u16>().write({offset}u16); }} Ok(()) }}"
                    );
                } else {
                    let into_stmt =
                        emit_decode_into_stmt(ctx, m.type_id, boxed, "__p", "reader", "arena");
                    let _ = writeln!(
                        out,
                        "            {offset} => {{ let __p = unsafe {{ dst.cast::<u8>().add(core::mem::align_of::<Self>()).cast::<{payload_ty}>() }}; {into_stmt} unsafe {{ dst.cast::<u16>().write({offset}u16); }} Ok(()) }}"
                    );
                }
            } else if payload_ty == "()" {
                let _ = writeln!(
                    out,
                    "            {offset} => {{ unsafe {{ dst.write(Self::{vname}); }} Ok(()) }}"
                );
            } else {
                let expr = emit_decode_value_expr(ctx, m.type_id, boxed, "reader", "arena");
                let _ = writeln!(
                    out,
                    "            {offset} => {{ let __v = Self::{vname}({expr}); unsafe {{ dst.write(__v); }} Ok(()) }}"
                );
            }
        }
        let _ = writeln!(out, "            _ => Err(CodecError::InvalidChoiceIndex),");
        let _ = writeln!(out, "        }}");
    }
    if is_recursive {
        let _ = writeln!(out, "        }})();");
        let _ = writeln!(out, "        reader.exit_depth();");
        let _ = writeln!(out, "        __res");
    }
    let _ = writeln!(out, "    }}\n");

    if extensible && outline_ext {
        let _ = writeln!(out, "    #[cold]");
        let _ = writeln!(out, "    #[inline(never)]");
        let _ = writeln!(out, "    {cold_dec_sig} {{");
        let _ = writeln!(out, "        let _ = (&reader, &arena, dst);");
        emit_choice_ext_decode_body(out, ctx, tid, repr_c_u16, "        ");
        let _ = writeln!(out, "    }}\n");
    }

    // --- ENCODE ---
    let _ = writeln!(out, "    {enc_inline_attr}");
    let _ = writeln!(
        out,
        "    {vis}fn encode(&self, writer: &mut BitWriter<'_>, predictor: &mut OpenTypeLenPredictor) -> Result<(), CodecError> {{"
    );
    let _ = writeln!(out, "        let _ = (&writer, &predictor);");
    if extensible && outline_ext && root_cnt == 0 && ext_cnt > 0 {
        let _ = writeln!(out, "        self.__encode_ext_cold(writer, predictor)");
    } else {
        let _ = writeln!(out, "        match self {{");
        for offset in 0..root_cnt {
            let m = ctx.tables.members[start + offset];
            let vname = &variants[offset];
            let boxed = ctx.plan.model.is_boxed(tid, BoxEdge::Member(offset));
            let payload_ty =
                rust_type_expr(ctx.tables, &ctx.plan.model, ctx.names, m.type_id, boxed, "'_");
            let pat = if payload_ty == "()" {
                format!("Self::{vname}")
            } else {
                format!("Self::{vname}(v)")
            };
            let _ = writeln!(out, "            {pat} => {{");
            if let Some(total_hdr_bits) = choice_hdr_fusion {
                let _ = writeln!(
                    out,
                    "                writer.write_bits({offset}, {total_hdr_bits})?;"
                );
            } else {
                if extensible {
                    let _ = writeln!(out, "                encode_bool(writer, false)?;");
                }
                if root_cnt > 1 {
                    let _ = writeln!(
                        out,
                        "                encode_constrained_int(writer, 0, {root_cnt}, {offset})?;"
                    );
                }
            }
            if payload_ty != "()" {
                let stmt =
                    emit_encode_value_stmt(ctx, m.type_id, boxed, "v", "writer", "predictor");
                let _ = writeln!(out, "                {stmt}");
            }
            let _ = writeln!(out, "                Ok(())");
            let _ = writeln!(out, "            }}");
        }
        if extensible {
            if outline_ext {
                if ext_cnt == 0 {
                    let _ = writeln!(
                        out,
                        "            Self::UnknownExt {{ index, raw }} => Self::__encode_unknown_ext_cold(writer, *index, raw),"
                    );
                } else {
                    let _ = writeln!(
                        out,
                        "            _ => self.__encode_ext_cold(writer, predictor),"
                    );
                }
            } else {
                emit_choice_ext_encode_arms(out, ctx, tid, "            ");
            }
        }
        let _ = writeln!(out, "        }}");
    }
    let _ = writeln!(out, "    }}");

    if extensible && outline_ext {
        if ext_cnt == 0 {
            let _ = writeln!(out, "\n    #[cold]");
            let _ = writeln!(out, "    #[inline(never)]");
            let _ = writeln!(
                out,
                "    fn __encode_unknown_ext_cold(writer: &mut BitWriter<'_>, index: u64, raw: &[u8]) -> Result<(), CodecError> {{"
            );
            let _ = writeln!(out, "        encode_bool(writer, true)?;");
            let _ = writeln!(out, "        encode_normally_small_nonneg_int(writer, index)?;");
            let _ = writeln!(out, "        encode_open_type_raw(writer, raw)");
            let _ = writeln!(out, "    }}");
        } else {
            let _ = writeln!(out, "\n    #[cold]");
            let _ = writeln!(out, "    #[inline(never)]");
            let _ = writeln!(
                out,
                "    fn __encode_ext_cold(&self, writer: &mut BitWriter<'_>, predictor: &mut OpenTypeLenPredictor) -> Result<(), CodecError> {{"
            );
            let _ = writeln!(out, "        let _ = (&writer, &predictor);");
            let _ = writeln!(out, "        match self {{");
            emit_choice_ext_encode_arms(out, ctx, tid, "            ");
            if root_cnt > 0 {
                let _ = writeln!(out, "            _ => Err(CodecError::InvalidChoiceIndex),");
            }
            let _ = writeln!(out, "        }}");
            let _ = writeln!(out, "    }}");
        }
    }

    if choice_has_split_encode_pdu(ctx, tid) {
        if export_pub {
            emit_decode_pdu_methods(out, has_lt, true);
        }
        let _ = writeln!(out, "\n    #[inline]");
        let _ = writeln!(
            out,
            "    {vis}fn encode_pdu<'b>(&self, buf: &'b mut [u8], predictor: &mut OpenTypeLenPredictor) -> Result<&'b [u8], CodecError> {{"
        );
        let _ = writeln!(out, "        let _ = predictor;");
        let _ = writeln!(out, "        match self {{");
        for offset in 0..root_cnt {
            let m = ctx.tables.members[start + offset];
            let boxed = ctx.plan.model.is_boxed(tid, BoxEdge::Member(offset));
            if boxed || !is_pure_uper_bitwriter_type(ctx, m.type_id, 0) {
                continue;
            }
            let vname = &variants[offset];
            let payload_ty =
                rust_type_expr(ctx.tables, &ctx.plan.model, ctx.names, m.type_id, false, "'_");
            let pat = if payload_ty == "()" {
                format!("Self::{vname}")
            } else {
                format!("Self::{vname}(v)")
            };
            let _ = writeln!(out, "            {pat} => {{");
            let _ = writeln!(out, "                let mut writer = BitWriter::new(buf);");
            if let Some(total_hdr_bits) = choice_hdr_fusion {
                let _ = writeln!(
                    out,
                    "                writer.write_bits({offset}, {total_hdr_bits})?;"
                );
            } else {
                if extensible {
                    let _ = writeln!(out, "                encode_bool(&mut writer, false)?;");
                }
                if root_cnt > 1 {
                    let _ = writeln!(
                        out,
                        "                encode_constrained_int(&mut writer, 0, {root_cnt}, {offset})?;"
                    );
                }
            }
            if payload_ty != "()" {
                let stmt = emit_encode_value_stmt(
                    ctx,
                    m.type_id,
                    false,
                    "v",
                    "&mut writer",
                    "predictor",
                );
                let _ = writeln!(out, "                {stmt}");
            }
            let _ = writeln!(out, "                finish_uper_pdu(&mut writer)");
            let _ = writeln!(out, "            }}");
        }
        let _ = writeln!(
            out,
            "            _ => self.__encode_pdu_slow(buf, predictor),"
        );
        let _ = writeln!(out, "        }}");
        let _ = writeln!(out, "    }}");
        let _ = writeln!(out, "\n    #[inline(never)]");
        let _ = writeln!(
            out,
            "    fn __encode_pdu_slow<'b>(&self, buf: &'b mut [u8], predictor: &mut OpenTypeLenPredictor) -> Result<&'b [u8], CodecError> {{"
        );
        let _ = writeln!(out, "        let mut writer = BitWriter::new(buf);");
        let _ = writeln!(out, "        self.encode(&mut writer, predictor)?;");
        let _ = writeln!(out, "        finish_uper_pdu(&mut writer)");
        let _ = writeln!(out, "    }}");
    } else if export_pub {
        emit_pdu_convenience_methods(out, has_lt, true);
    }
    let _ = writeln!(out, "}}\n");
}

pub(super) fn emit_choice_ext_decode_body(
    out: &mut String,
    ctx: &UperEmitCtx<'_, '_, '_>,
    tid: TypeId,
    repr_c_u16: bool,
    indent: &str,
) {
    let desc = ctx.tables.uper_types[tid.index()];
    let start = desc.payload_start as usize;
    let root_cnt = usize::from(desc.payload_count);
    let ext_cnt = usize::from(desc.ext_count);
    let total = root_cnt + ext_cnt;
    let variants = &ctx.names.choice_variants[&tid];
    let _ = writeln!(
        out,
        "{indent}let __ext_idx = decode_normally_small_nonneg_int(reader)?;"
    );
    let _ = writeln!(
        out,
        "{indent}let __raw = decode_open_type_slice(reader, arena)?;"
    );
    if ext_cnt > 0 {
        let _ = writeln!(out, "{indent}return match __ext_idx {{");
        for e in 0..ext_cnt {
            let offset = root_cnt + e;
            let m = ctx.tables.members[start + offset];
            let vname = &variants[offset];
            let boxed = ctx.plan.model.is_boxed(tid, BoxEdge::Member(offset));
            let payload_ty =
                rust_type_expr(ctx.tables, &ctx.plan.model, ctx.names, m.type_id, boxed, "'a");
            if repr_c_u16 {
                if payload_ty == "()" {
                    let _ = writeln!(
                        out,
                        "{indent}    {e} => {{ unsafe {{ dst.cast::<u16>().write({offset}u16); }} Ok(()) }}"
                    );
                } else {
                    let into_stmt = emit_decode_into_stmt(
                        ctx,
                        m.type_id,
                        boxed,
                        "__p",
                        "&mut __sub",
                        "arena",
                    );
                    let _ = writeln!(
                        out,
                        "{indent}    {e} => {{ let mut __sub = BitReader::new_with_depth(__raw, reader.depth()); let __p = unsafe {{ dst.cast::<u8>().add(core::mem::align_of::<Self>()).cast::<{payload_ty}>() }}; {into_stmt} unsafe {{ dst.cast::<u16>().write({offset}u16); }} Ok(()) }}"
                    );
                }
            } else if payload_ty == "()" {
                let _ = writeln!(
                    out,
                    "{indent}    {e} => {{ unsafe {{ dst.write(Self::{vname}); }} Ok(()) }}"
                );
            } else {
                let expr = emit_decode_value_expr(ctx, m.type_id, boxed, "&mut __sub", "arena");
                let _ = writeln!(
                    out,
                    "{indent}    {e} => {{ let mut __sub = BitReader::new_with_depth(__raw, reader.depth()); let __v = Self::{vname}({expr}); unsafe {{ dst.write(__v); }} Ok(()) }}"
                );
            }
        }
        if repr_c_u16 {
            let _ = writeln!(
                out,
                "{indent}    idx => {{ unsafe {{ dst.cast::<u8>().add(core::mem::align_of::<Self>()).cast::<ChoiceUnknownExtPayload<'a>>().write(ChoiceUnknownExtPayload {{ index: idx, raw: __raw }}); dst.cast::<u16>().write({total}u16); }} Ok(()) }}"
            );
        } else {
            let _ = writeln!(
                out,
                "{indent}    idx => {{ unsafe {{ dst.write(Self::UnknownExt {{ index: idx, raw: __raw }}); }} Ok(()) }}"
            );
        }
        let _ = writeln!(out, "{indent}}};");
    } else if repr_c_u16 {
        let _ = writeln!(
            out,
            "{indent}unsafe {{ dst.cast::<u8>().add(core::mem::align_of::<Self>()).cast::<ChoiceUnknownExtPayload<'a>>().write(ChoiceUnknownExtPayload {{ index: __ext_idx, raw: __raw }}); dst.cast::<u16>().write({total}u16); }}"
        );
        let _ = writeln!(out, "{indent}return Ok(());");
    } else {
        let _ = writeln!(
            out,
            "{indent}unsafe {{ dst.write(Self::UnknownExt {{ index: __ext_idx, raw: __raw }}); }}"
        );
        let _ = writeln!(out, "{indent}return Ok(());");
    }
}

pub(super) fn emit_choice_ext_encode_arms(
    out: &mut String,
    ctx: &UperEmitCtx<'_, '_, '_>,
    tid: TypeId,
    indent: &str,
) {
    let desc = ctx.tables.uper_types[tid.index()];
    let start = desc.payload_start as usize;
    let root_cnt = usize::from(desc.payload_count);
    let ext_cnt = usize::from(desc.ext_count);
    let variants = &ctx.names.choice_variants[&tid];
    for e in 0..ext_cnt {
        let offset = root_cnt + e;
        let m = ctx.tables.members[start + offset];
        let vname = &variants[offset];
        let boxed = ctx.plan.model.is_boxed(tid, BoxEdge::Member(offset));
        let payload_ty =
            rust_type_expr(ctx.tables, &ctx.plan.model, ctx.names, m.type_id, boxed, "'_");
        let pat = if payload_ty == "()" {
            format!("Self::{vname}")
        } else {
            format!("Self::{vname}(v)")
        };
        let pred_id = (tid.as_u32().wrapping_mul(37) ^ (e as u32)) & 1023;
        let _ = writeln!(out, "{indent}{pat} => {{");
        let _ = writeln!(out, "{indent}    encode_bool(writer, true)?;");
        let _ = writeln!(
            out,
            "{indent}    encode_normally_small_nonneg_int(writer, {e})?;"
        );
        if payload_ty == "()" {
            let _ = writeln!(out, "{indent}    encode_open_type_empty(writer)");
        } else {
            let stmt =
                emit_encode_value_stmt(ctx, m.type_id, boxed, "v", "__sub", "__pred");
            let _ = writeln!(
                out,
                "{indent}    encode_open_type_predicted_dyn(writer, {pred_id}, predictor, &mut |__sub, __pred| {{ let _ = __pred; {stmt} Ok(()) }})"
            );
        }
        let _ = writeln!(out, "{indent}}}");
    }
    let _ = writeln!(out, "{indent}Self::UnknownExt {{ index, raw }} => {{");
    let _ = writeln!(out, "{indent}    encode_bool(writer, true)?;");
    let _ = writeln!(
        out,
        "{indent}    encode_normally_small_nonneg_int(writer, *index)?;"
    );
    let _ = writeln!(out, "{indent}    encode_open_type_raw(writer, raw)");
    let _ = writeln!(out, "{indent}}}");
}

/// Returns `true` if `tid` is a tiny non-extensible leaf `SEQUENCE`/`SET` whose root members are
/// exclusively scalar bitfield primitives (ideal for `#[inline(always)]` `FixedBitWindow` encode).
pub(super) fn is_pure_leaf_uper_seq(ctx: &UperEmitCtx<'_, '_, '_>, tid: TypeId) -> bool {
    if ctx.plan.model.is_recursive(tid) || ctx.struct_indices.contains_key(&tid) {
        return false;
    }
    let Some(desc) = ctx.tables.uper_type(tid) else {
        return false;
    };
    if !matches!(desc.type_kind(), Some(TypeKind::Sequence | TypeKind::Set))
        || desc.is_extensible()
        || desc.ext_count > 0
    {
        return false;
    }
    let start = desc.payload_start as usize;
    let root_cnt = usize::from(desc.payload_count);
    if root_cnt > 8 {
        return false;
    }
    for i in 0..root_cnt {
        if ctx.plan.model.is_boxed(tid, BoxEdge::Member(i))
            || seq_member_open_type_key(ctx.tables, tid, i).is_some()
        {
            return false;
        }
        let m = ctx.tables.members[start + i];
        let concrete = resolve_alias(ctx.tables, m.type_id);
        let Some(mdesc) = ctx.tables.uper_type(concrete) else {
            return false;
        };
        let is_leaf_prim = match mdesc.type_kind() {
            Some(TypeKind::Boolean | TypeKind::Null) => true,
            Some(TypeKind::Enumerated) => !mdesc.is_extensible(),
            Some(TypeKind::Integer) => {
                !mdesc.is_extensible()
                    && mdesc.payload_start == NO_PAYLOAD
                    && matches!(
                        mdesc.regime(),
                        Some(UperRegime::ZeroBits | UperRegime::ConstrainedBitField)
                    )
            }
            Some(TypeKind::BitString) => {
                is_inline_bit_string(ctx.tables, concrete).is_some_and(|bits| bits <= 64)
            }
            _ => false,
        };
        if !is_leaf_prim {
            return false;
        }
    }
    true
}

/// Returns `true` if encoding `raw_tid` in UPER uses only inline fixed-bitfield writes
/// (no variable slices, no `SEQUENCE OF`, no `OpenType`, no Table-engine calls, no extensions),
/// guaranteeing zero `&mut BitWriter` escapes and full register SROA.
pub(super) fn is_pure_uper_bitwriter_type(ctx: &UperEmitCtx<'_, '_, '_>, raw_tid: TypeId, depth: usize) -> bool {
    if depth > 8 {
        return false;
    }
    let tid = resolve_alias(ctx.tables, raw_tid);
    if ctx.struct_indices.contains_key(&tid)
        || ctx.plan.schedule.emit_mode_of(tid) == EmitMode::Table
        || ctx.plan.model.is_recursive(tid)
    {
        return false;
    }
    let Some(desc) = ctx.tables.uper_type(tid) else {
        return false;
    };
    let Some(kind) = desc.type_kind() else {
        return false;
    };
    match kind {
        TypeKind::Boolean | TypeKind::Null => true,
        TypeKind::Enumerated => !desc.is_extensible(),
        TypeKind::Integer => {
            !desc.is_extensible()
                && desc.payload_start == NO_PAYLOAD
                && matches!(
                    desc.regime(),
                    Some(UperRegime::ZeroBits | UperRegime::ConstrainedBitField)
                )
        }
        TypeKind::BitString => {
            is_inline_bit_string(ctx.tables, tid).is_some_and(|bits| bits <= 64)
        }
        TypeKind::Sequence | TypeKind::Set => {
            if desc.is_extensible() || desc.ext_count > 0 {
                return false;
            }
            let start = desc.payload_start as usize;
            let root_cnt = usize::from(desc.payload_count);
            if root_cnt > 8 {
                return false;
            }
            for i in 0..root_cnt {
                if ctx.plan.model.is_boxed(tid, BoxEdge::Member(i))
                    || seq_member_open_type_key(ctx.tables, tid, i).is_some()
                {
                    return false;
                }
                let m = ctx.tables.members[start + i];
                if !is_pure_uper_bitwriter_type(ctx, m.type_id, depth + 1) {
                    return false;
                }
            }
            true
        }
        TypeKind::Choice => {
            if desc.is_extensible() || desc.ext_count > 0 {
                return false;
            }
            let start = desc.payload_start as usize;
            let root_cnt = usize::from(desc.payload_count);
            if root_cnt == 0 || root_cnt > 8 {
                return false;
            }
            for i in 0..root_cnt {
                if ctx.plan.model.is_boxed(tid, BoxEdge::Member(i)) {
                    return false;
                }
                let m = ctx.tables.members[start + i];
                if !is_pure_uper_bitwriter_type(ctx, m.type_id, depth + 1) {
                    return false;
                }
            }
            true
        }
        _ => false,
    }
}

/// Returns `true` if a Tier 2 UPER `CHOICE` mixes at least one pure-register arm with at least
/// one escaping/heavy arm (or extension), so splitting `encode_pdu` isolates pure arms from
/// `&mut BitWriter` stack spills.
pub(super) fn choice_has_split_encode_pdu(ctx: &UperEmitCtx<'_, '_, '_>, tid: TypeId) -> bool {
    if !ctx.plan.schedule.is_hot(tid) || ctx.plan.model.is_recursive(tid) {
        return false;
    }
    let Some(desc) = ctx.tables.uper_type(tid) else {
        return false;
    };
    if desc.type_kind() != Some(TypeKind::Choice) {
        return false;
    }
    let start = desc.payload_start as usize;
    let root_cnt = usize::from(desc.payload_count);
    if root_cnt == 0 {
        return false;
    }
    let mut pure_cnt = 0usize;
    let mut non_pure_cnt = usize::from(desc.is_extensible());
    for offset in 0..root_cnt {
        let m = ctx.tables.members[start + offset];
        let boxed = ctx.plan.model.is_boxed(tid, BoxEdge::Member(offset));
        if !boxed && is_pure_uper_bitwriter_type(ctx, m.type_id, 0) {
            pure_cnt += 1;
        } else {
            non_pure_cnt += 1;
        }
    }
    pure_cnt > 0 && non_pure_cnt > 0
}

/// Returns `Some(field_name)` if `tid` is a Tier 2 non-extensible single-mandatory-field wrapper
/// `SEQUENCE` whose sole field is a split-`encode_pdu` `CHOICE` (or another such wrapper), so
/// `encode_pdu` can delegate directly with zero added framing bits.
pub(super) fn seq_delegates_split_encode_pdu<'n>(
    ctx: &UperEmitCtx<'_, '_, 'n>,
    tid: TypeId,
) -> Option<&'n str> {
    seq_delegates_split_encode_pdu_inner(ctx, tid, 0)
}

pub(super) fn seq_delegates_split_encode_pdu_inner<'n>(
    ctx: &UperEmitCtx<'_, '_, 'n>,
    tid: TypeId,
    depth: usize,
) -> Option<&'n str> {
    if depth > 4
        || !ctx.plan.schedule.is_hot(tid)
        || ctx.struct_indices.contains_key(&tid)
        || ctx.plan.model.is_recursive(tid)
    {
        return None;
    }
    let desc = ctx.tables.uper_type(tid)?;
    if !matches!(desc.type_kind(), Some(TypeKind::Sequence | TypeKind::Set))
        || desc.is_extensible()
        || desc.payload_count != 1
        || desc.ext_count != 0
    {
        return None;
    }
    let m = ctx.tables.members[desc.payload_start as usize];
    if m.has_preamble_bit()
        || ctx.plan.model.is_boxed(tid, BoxEdge::Member(0))
        || seq_member_open_type_key(ctx.tables, tid, 0).is_some()
    {
        return None;
    }
    let child = resolve_alias(ctx.tables, m.type_id);
    if choice_has_split_encode_pdu(ctx, child)
        || seq_delegates_split_encode_pdu_inner(ctx, child, depth + 1).is_some()
    {
        Some(ctx.names.field_names[&tid][0].as_str())
    } else {
        None
    }
}

// ---------------------------------------------------------------------------
// OpenType IOC Enum Codec Emission
// ---------------------------------------------------------------------------

pub(super) fn emit_open_type_codec(out: &mut String, ctx: &UperEmitCtx<'_, '_, '_>, tid: TypeId) {
    let Some(old_sid) = open_type_ioc_set(ctx.tables, tid) else {
        return;
    };
    let name = ctx.names.type_name(tid);
    let has_lt = ctx.plan.model.has_lifetime(tid);
    let tier = ctx.plan.schedule.emit_mode_of(tid);
    let is_hot = ctx.plan.schedule.is_hot(tid);
    let dec_inline_attr = match tier {
        EmitMode::Table => "#[inline(never)]",
        EmitMode::Unrolled => {
            if is_hot {
                "#[inline(always)]"
            } else {
                "#[inline]"
            }
        }
    };
    let enc_inline_attr = match tier {
        EmitMode::Table => "#[inline(never)]",
        EmitMode::Unrolled => "#[inline]",
    };
    let impl_hdr = if has_lt {
        format!("impl<'a> {name}<'a>")
    } else {
        format!("impl {name}")
    };
    let dec_into_sig = if has_lt {
        "unsafe fn __decode_with_key_into(reader: &mut BitReader<'a>, arena: &mut BumpArena<'a>, key: i64, dst: *mut Self) -> Result<(), CodecError>"
    } else {
        "unsafe fn __decode_with_key_into<'a>(reader: &mut BitReader<'a>, arena: &mut BumpArena<'a>, key: i64, dst: *mut Self) -> Result<(), CodecError>"
    };
    let variants = &ctx.names.open_type_variants[&tid];
    let repr_c_u16 = variants.len() < usize::from(u16::MAX);
    let extensible = ctx
        .tables
        .ioc
        .set(old_sid)
        .is_some_and(vasn_ir::IocSetEntry::is_extensible);

    let _ = writeln!(out, "{impl_hdr} {{");
    let _ = writeln!(out, "    #[allow(dead_code)]");
    let _ = writeln!(out, "    {dec_inline_attr}");
    let _ = writeln!(out, "    {dec_into_sig} {{");
    let _ = writeln!(
        out,
        "        let __raw = decode_open_type_slice(reader, arena)?;"
    );
    let _ = writeln!(out, "        let mut __sub = BitReader::new_with_depth(__raw, reader.depth());");
    let _ = writeln!(out, "        let _ = (&mut __sub, __raw, &arena, dst);");
    let _ = writeln!(out, "        match key {{");
    for (idx, &(key, target_tid, ref vname)) in variants.iter().enumerate() {
        let boxed = ctx.plan.model.is_boxed(tid, BoxEdge::IocKey(key));
        let payload_ty =
            rust_type_expr(ctx.tables, &ctx.plan.model, ctx.names, target_tid, boxed, "'a");
        if repr_c_u16 {
            if payload_ty == "()" {
                let _ = writeln!(
                    out,
                    "            {key} => {{ unsafe {{ dst.cast::<u16>().write({idx}u16); }} Ok(()) }}"
                );
            } else {
                let into_stmt =
                    emit_decode_into_stmt(ctx, target_tid, boxed, "__p", "&mut __sub", "arena");
                let _ = writeln!(
                    out,
                    "            {key} => {{ let __p = unsafe {{ dst.cast::<u8>().add(core::mem::align_of::<Self>()).cast::<{payload_ty}>() }}; {into_stmt} unsafe {{ dst.cast::<u16>().write({idx}u16); }} Ok(()) }}"
                );
            }
        } else if payload_ty == "()" {
            let _ = writeln!(
                out,
                "            {key} => {{ unsafe {{ dst.write(Self::{vname}); }} Ok(()) }}"
            );
        } else {
            let expr = emit_decode_value_expr(ctx, target_tid, boxed, "&mut __sub", "arena");
            let _ = writeln!(
                out,
                "            {key} => {{ let __v = Self::{vname}({expr}); unsafe {{ dst.write(__v); }} Ok(()) }}"
            );
        }
    }
    if extensible {
        if repr_c_u16 {
            let unk_tag = variants.len();
            let _ = writeln!(
                out,
                "            _ => {{ unsafe {{ dst.cast::<u8>().add(core::mem::align_of::<Self>()).cast::<OpenTypeUnknownPayload<'a>>().write(OpenTypeUnknownPayload {{ key, raw: __raw }}); dst.cast::<u16>().write({unk_tag}u16); }} Ok(()) }}"
            );
        } else {
            let _ = writeln!(
                out,
                "            _ => {{ unsafe {{ dst.write(Self::Unknown {{ key, raw: __raw }}); }} Ok(()) }}"
            );
        }
    } else {
        let _ = writeln!(
            out,
            "            _ => Err(CodecError::UnknownNonExtensibleKey),"
        );
    }
    let _ = writeln!(out, "        }}");
    let _ = writeln!(out, "    }}\n");

    let _ = writeln!(out, "    {enc_inline_attr}");
    let _ = writeln!(
        out,
        "    pub fn encode_with_key(&self, writer: &mut BitWriter<'_>, predictor: &mut OpenTypeLenPredictor, key: i64) -> Result<(), CodecError> {{"
    );
    let _ = writeln!(out, "        let _ = (&writer, &predictor, key);");
    let _ = writeln!(out, "        let __pred_id = key as u32;");
    let _ = writeln!(out, "        let _ = __pred_id;");
    let _ = writeln!(out, "        match self {{");
    for &(key, target_tid, ref vname) in variants {
        let boxed = ctx.plan.model.is_boxed(tid, BoxEdge::IocKey(key));
        let payload_ty =
            rust_type_expr(ctx.tables, &ctx.plan.model, ctx.names, target_tid, boxed, "'_");
        let pat = if payload_ty == "()" {
            format!("Self::{vname}")
        } else {
            format!("Self::{vname}(v)")
        };
        let _ = writeln!(out, "            {pat} => {{");
        if payload_ty == "()" {
            let _ = writeln!(out, "                encode_open_type_empty(writer)");
        } else {
            let stmt = emit_encode_value_stmt(
                ctx,
                target_tid,
                boxed,
                "v",
                "__sub",
                "__pred",
            );
            let target_concrete = resolve_alias(ctx.tables, target_tid);
            let arm_is_hot = is_hot && ctx.plan.schedule.is_hot(target_concrete);
            if arm_is_hot {
                let _ = writeln!(
                    out,
                    "                encode_open_type_predicted_in_place(writer, __pred_id, predictor, |__sub, __pred| {{ let _ = __pred; {stmt} Ok(()) }})"
                );
            } else {
                let _ = writeln!(
                    out,
                    "                encode_open_type_predicted_dyn(writer, __pred_id, predictor, &mut |__sub, __pred| {{ let _ = __pred; {stmt} Ok(()) }})"
                );
            }
        }
        let _ = writeln!(out, "            }}");
    }
    if extensible {
        let _ = writeln!(out, "            Self::Unknown {{ raw, .. }} => {{");
        let _ = writeln!(out, "                encode_open_type_raw(writer, raw)");
        let _ = writeln!(out, "            }}");
    }
    let _ = writeln!(out, "        }}");
    let _ = writeln!(out, "    }}");
    let _ = writeln!(out, "}}\n");
}

// ---------------------------------------------------------------------------
// Tier 2 FixedBitWindow Fused Field Decode/Encode Helpers
// ---------------------------------------------------------------------------

