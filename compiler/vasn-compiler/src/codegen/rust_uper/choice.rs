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

/// Emits the UPER-specific SROA split `encode_pdu` / `__encode_pdu_slow` tail for an unrolled
/// `CHOICE` that mixes pure register-friendly arms with heavy/indirect arms. Returns `true` if
/// emitted (suppressing the default `emit_pdu_convenience_methods`).
pub(super) fn emit_uper_choice_sroa_pdu_tail(
    out: &mut String,
    ctx: &UperEmitCtx<'_, '_, '_>,
    tid: TypeId,
    export_pub: bool,
    has_lt: bool,
    vis: &str,
) -> bool {
    if !choice_has_split_encode_pdu(ctx, tid) {
        return false;
    }
    let desc = ctx.tables.uper_types[tid.index()];
    let start = desc.payload_start as usize;
    let root_cnt = usize::from(desc.payload_count);
    let extensible = desc.is_extensible();
    let choice_hdr_fusion = ctx.plan.opt.choice_header_fusion_of(tid);
    let variants = &ctx.names.choice_variants[&tid];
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
    true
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

/// Returns `true` if an `EmitMode::Unrolled` UPER `CHOICE` mixes at least one pure-register arm
/// with at least one escaping/heavy arm (or extension), so splitting `encode_pdu` isolates pure
/// arms from `&mut BitWriter` stack spills.
pub(super) fn choice_has_split_encode_pdu(ctx: &UperEmitCtx<'_, '_, '_>, tid: TypeId) -> bool {
    if ctx.plan.schedule.emit_mode_of(tid) != EmitMode::Unrolled || ctx.plan.model.is_recursive(tid)
    {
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

/// Returns `Some(field_name)` if `tid` is an `EmitMode::Unrolled` non-extensible single-mandatory-field
/// wrapper `SEQUENCE` whose sole field is a split-`encode_pdu` `CHOICE` (or another such wrapper),
/// so `encode_pdu` can delegate directly with zero added framing bits.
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
        || ctx.plan.schedule.emit_mode_of(tid) != EmitMode::Unrolled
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
