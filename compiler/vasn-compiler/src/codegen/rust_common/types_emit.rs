//! Zero-`Vec` Rust type representation mapping and `struct` / `enum` / `type` definition emission
//! (`AGENTS.md §4.1`).
//!
//! Consumes strictly [`RuleIrView`], frozen Phase 1 [`DataModel`], and [`NameRegistry`] — proving
//! by construction that Phase 2 decisions and Phase 3 lowering never alter Rust ABI.

use std::fmt::Write as _;

use vasn_ir::{TypeId, TypeKind};

use crate::codegen::ir_view::{RuleIrView, bit_string_scalar};
use crate::codegen::model::{
    ChoiceModel, DataModel, EdgeStorage, EnumModel, FlatChoiceExtPlan, FlatIeContainerPlan,
    FlatPduEnvelopePlan, LogicalType, OpenTypeModel, StructModel,
};
use crate::codegen::rust_common::naming::NameRegistry;

/// Formats the Rust type expression for any `TypeId` (following aliases) with the chosen lifetime
/// (`"'a"` for struct/enum definitions and functions, `"'static"` for `static` layout assertions).
pub fn rust_type_expr(
    ir: &RuleIrView<'_>,
    model: &DataModel,
    names: &NameRegistry,
    raw_tid: TypeId,
    boxed: bool,
    lt: &str,
) -> String {
    let tid = ir.resolve_alias(raw_tid);
    let inner = rust_unboxed_type_expr(ir, model, names, tid, lt);
    if boxed {
        format!("&{lt} {inner}")
    } else {
        inner
    }
}

fn rust_unboxed_type_expr(
    ir: &RuleIrView<'_>,
    model: &DataModel,
    names: &NameRegistry,
    tid: TypeId,
    lt: &str,
) -> String {
    match model.logical_type(tid) {
        Some(
            LogicalType::FlatIeContainer(_)
            | LogicalType::FlatChoiceExt(_)
            | LogicalType::FlatPduEnvelope(_)
            | LogicalType::FlatEmptyExt,
        ) => {
            let name = names.type_name(tid);
            if model.has_lifetime(tid) {
                format!("{name}<{lt}>")
            } else {
                name.to_owned()
            }
        }
        Some(LogicalType::FlatSingleIeList(single)) => {
            let inner_ty = rust_type_expr(ir, model, names, single.inner_tid, false, lt);
            format!("&{lt} [{inner_ty}]")
        }
        Some(LogicalType::Enum(_)) => names.type_name(tid).to_owned(),
        Some(LogicalType::Struct(_) | LogicalType::Choice(_) | LogicalType::KeyedOpenType(_)) => {
            let name = names.type_name(tid);
            if model.has_lifetime(tid) {
                format!("{name}<{lt}>")
            } else {
                name.to_owned()
            }
        }
        Some(LogicalType::SeqOf(so)) => {
            let elem_boxed = so.elem_storage == EdgeStorage::BoxedRef;
            let elem_ty = rust_type_expr(ir, model, names, so.elem_tid, elem_boxed, lt);
            if so.static_cap > 0 {
                format!("FixedVec<{elem_ty}, {}>", so.static_cap)
            } else {
                format!("&{lt} [{elem_ty}]")
            }
        }
        Some(LogicalType::Alias { concrete, .. }) => {
            if *concrete == tid {
                "()".to_owned()
            } else {
                rust_unboxed_type_expr(ir, model, names, *concrete, lt)
            }
        }
        Some(LogicalType::Leaf(kind)) => match kind {
            TypeKind::Boolean => "bool".to_owned(),
            TypeKind::Null => "()".to_owned(),
            TypeKind::Integer => ir.int_scalar_for(tid).as_str().to_owned(),
            TypeKind::BitString => {
                if let Some(bits) = ir.inline_bit_string(tid) {
                    bit_string_scalar(bits).to_owned()
                } else {
                    format!("BitSlice<{lt}>")
                }
            }
            TypeKind::OctetString => {
                if let Some(n) = ir.inline_octet_string(tid) {
                    format!("[u8; {n}]")
                } else {
                    format!("&{lt} [u8]")
                }
            }
            TypeKind::NumericString
            | TypeKind::PrintableString
            | TypeKind::VisibleString
            | TypeKind::IA5String
            | TypeKind::BmpString
            | TypeKind::UniversalString
            | TypeKind::Utf8String
            | TypeKind::OtherString => format!("&{lt} str"),
            TypeKind::ObjectIdentifier
            | TypeKind::RelativeOid
            | TypeKind::Real
            | TypeKind::External
            | TypeKind::OpenType => format!("&{lt} [u8]"),
            _ => "()".to_owned(),
        },
        None => "()".to_owned(),
    }
}

/// Emits all Rust type definitions (`struct`, `enum`, `type` alias) for `model`.
pub fn emit_type_definitions(
    out: &mut String,
    ir: &RuleIrView<'_>,
    model: &DataModel,
    names: &NameRegistry,
) {
    // 1. Named type aliases (e.g. `pub type PlmnIdentity = [u8; 3];`, `pub type GlobalEnbIdExt<'a> = RawExtContainer<'a>;`).
    for &tid in &names.type_aliases {
        let alias_name = names.type_name(tid);
        if matches!(model.logical_type(tid), Some(LogicalType::FlatEmptyExt)) {
            let _ = writeln!(out, "pub type {alias_name}<'a> = RawExtContainer<'a>;");
            continue;
        }
        let rhs = rust_type_expr(ir, model, names, tid, false, "'a");
        if model.has_lifetime(tid) {
            let _ = writeln!(out, "pub type {alias_name}<'a> = {rhs};");
        } else {
            let _ = writeln!(out, "pub type {alias_name} = {rhs};");
        }
    }
    if !names.type_aliases.is_empty() {
        out.push('\n');
    }

    // 2. Nominal structs and enums.
    for (tid, ltype) in model.active_types() {
        match ltype {
            LogicalType::FlatIeContainer(c) => {
                emit_flat_container_struct_def(out, ir, model, names, tid, c);
            }
            LogicalType::FlatChoiceExt(ch) => {
                emit_flat_choice_ext_def(out, ir, model, names, tid, ch);
            }
            LogicalType::FlatPduEnvelope(env) => {
                emit_flat_pdu_envelope_def(out, ir, model, names, tid, env);
            }
            LogicalType::Enum(e) => emit_enum_def(out, ir, names, tid, e),
            LogicalType::Struct(s) => emit_struct_def(out, ir, model, names, tid, s),
            LogicalType::Choice(c) => emit_choice_def(out, ir, model, names, tid, c),
            LogicalType::KeyedOpenType(ot) => {
                emit_open_type_enum_def(out, ir, model, names, tid, ot);
            }
            _ => {}
        }
    }
}

fn emit_flat_container_struct_def(
    out: &mut String,
    ir: &RuleIrView<'_>,
    model: &DataModel,
    names: &NameRegistry,
    tid: TypeId,
    c: &FlatIeContainerPlan,
) {
    let name = names.type_name(tid);
    let lt_decl = if model.has_lifetime(tid) { "<'a>" } else { "" };
    let field_names = &names.flat_container_fields[&tid];

    let _ = writeln!(out, "#[repr(C)]");
    let _ = writeln!(out, "#[derive(Clone, Debug, PartialEq, Eq)]");
    let _ = writeln!(out, "pub struct {name}{lt_decl} {{");
    for (entry, fname) in c.entries.iter().zip(field_names.iter()) {
        let base_ty = rust_type_expr(ir, model, names, entry.target_tid, false, "'a");
        let full_ty = match (entry.is_mandatory, entry.use_arena_ref) {
            (true, false) => base_ty,
            (true, true) => format!("&'a {base_ty}"),
            (false, true) => format!("Option<&'a {base_ty}>"),
            (false, false) => format!("AsnOpt<{base_ty}>"),
        };
        let _ = writeln!(out, "    pub {fname}: {full_ty},");
    }
    if c.extensible {
        let _ = writeln!(out, "    pub unknown_ies: &'a [RawProtocolIe<'a>],");
    }
    let _ = writeln!(out, "}}\n");
}

fn emit_flat_choice_ext_def(
    out: &mut String,
    ir: &RuleIrView<'_>,
    model: &DataModel,
    names: &NameRegistry,
    tid: TypeId,
    ch: &FlatChoiceExtPlan,
) {
    let name = names.type_name(tid);
    let variants = &names.flat_choice_variants[&tid];
    let regular_count = ch.regular_arms.len();

    let _ = writeln!(out, "#[repr(C, u16)]");
    let _ = writeln!(out, "#[derive(Clone, Debug, PartialEq, Eq)]");
    let _ = writeln!(out, "pub enum {name}<'a> {{");
    for (pos, arm) in ch.regular_arms.iter().enumerate() {
        let boxed = arm.storage == EdgeStorage::BoxedRef;
        let payload_ty = rust_type_expr(ir, model, names, arm.type_id, boxed, "'a");
        let vname = &variants[pos];
        if payload_ty == "()" {
            let _ = writeln!(out, "    {vname} = {pos},");
        } else {
            let _ = writeln!(out, "    {vname}({payload_ty}) = {pos},");
        }
    }
    for (k, entry) in ch.ext_entries.iter().enumerate() {
        let tag = regular_count + k;
        let payload_ty =
            rust_type_expr(ir, model, names, entry.target_tid, entry.use_arena_ref, "'a");
        let vname = &variants[tag];
        if payload_ty == "()" {
            let _ = writeln!(out, "    {vname} = {tag},");
        } else {
            let _ = writeln!(out, "    {vname}({payload_ty}) = {tag},");
        }
    }
    let total = regular_count + ch.ext_entries.len();
    let _ = writeln!(out, "    UnknownExt(RawProtocolIe<'a>) = {total},");
    let _ = writeln!(out, "}}\n");
}

fn emit_flat_pdu_envelope_def(
    out: &mut String,
    ir: &RuleIrView<'_>,
    model: &DataModel,
    names: &NameRegistry,
    tid: TypeId,
    env: &FlatPduEnvelopePlan,
) {
    let name = names.type_name(tid);
    let variants = &names.flat_pdu_variants[&tid];

    let _ = writeln!(out, "#[repr(C, u16)]");
    let _ = writeln!(out, "#[derive(Clone, Debug, PartialEq, Eq)]");
    let _ = writeln!(out, "pub enum {name}<'a> {{");
    for (idx, (entry, vname)) in env.entries.iter().zip(variants.iter()).enumerate() {
        let payload_ty =
            rust_type_expr(ir, model, names, entry.target_tid, entry.use_arena_ref, "'a");
        if payload_ty == "()" {
            let _ = writeln!(out, "    {vname} = {idx},");
        } else {
            let _ = writeln!(out, "    {vname}({payload_ty}) = {idx},");
        }
    }
    let _ = writeln!(
        out,
        "    Unknown(RawProtocolIe<'a>) = {},",
        env.entries.len()
    );
    let _ = writeln!(out, "}}\n");
}

fn emit_enum_def(
    out: &mut String,
    ir: &RuleIrView<'_>,
    names: &NameRegistry,
    tid: TypeId,
    e: &EnumModel,
) {
    let name = names.type_name(tid);
    let variants = &names.enum_variants[&tid];
    let root_cnt = usize::from(e.root_count);
    let ext_cnt = usize::from(e.ext_count);
    let extensible = e.extensible;
    let fast_ext_enum = e.fast_ext_enum;

    if !extensible {
        match e.repr_bits {
            8 => {
                let _ = writeln!(out, "#[repr(u8)]");
            }
            16 => {
                let _ = writeln!(out, "#[repr(u16)]");
            }
            _ => {
                let _ = writeln!(out, "#[repr(u32)]");
            }
        }
    } else if fast_ext_enum {
        let _ = writeln!(out, "#[repr(C, u16)]");
    }
    let _ = writeln!(out, "#[derive(Copy, Clone, Debug, PartialEq, Eq)]");
    let _ = writeln!(out, "pub enum {name} {{");
    for (i, vname) in variants.iter().take(root_cnt).enumerate() {
        if !extensible || fast_ext_enum {
            let _ = writeln!(out, "    {vname} = {i},");
        } else {
            let _ = writeln!(out, "    {vname},");
        }
    }
    for (idx, vname) in variants.iter().skip(root_cnt).take(ext_cnt).enumerate() {
        let _ = writeln!(out, "    // extension index {idx}");
        let _ = writeln!(out, "    {vname},");
    }
    if extensible {
        if fast_ext_enum {
            let _ = writeln!(out, "    UnknownExt(u32) = {root_cnt},");
        } else {
            let _ = writeln!(out, "    UnknownExt(u32),");
        }
    }
    let _ = writeln!(out, "}}");

    // Emit `asn_value` helper (useful when an ENUMERATED acts as an IOC key or for inspection).
    let enum_vals = ir.enum_all_values(tid).unwrap_or(&[]);
    let _ = writeln!(out, "impl {name} {{");
    let _ = writeln!(out, "    #[inline]");
    let _ = writeln!(out, "    pub const fn asn_value(self) -> i64 {{");
    let _ = writeln!(out, "        match self {{");
    for (i, vname) in variants.iter().take(root_cnt + ext_cnt).enumerate() {
        let val = enum_vals.get(i).map_or(i as i64, |ev| ev.value);
        let _ = writeln!(out, "            Self::{vname} => {val},");
    }
    if extensible {
        let _ = writeln!(out, "            Self::UnknownExt(idx) => idx as i64,");
    }
    let _ = writeln!(out, "        }}");
    let _ = writeln!(out, "    }}");
    let _ = writeln!(out, "}}\n");
}

fn emit_struct_def(
    out: &mut String,
    ir: &RuleIrView<'_>,
    model: &DataModel,
    names: &NameRegistry,
    tid: TypeId,
    s: &StructModel,
) {
    let name = names.type_name(tid);
    let lt_decl = if model.has_lifetime(tid) { "<'a>" } else { "" };

    let _ = writeln!(out, "#[repr(C)]");
    let _ = writeln!(out, "#[derive(Clone, Debug, PartialEq, Eq)]");
    let _ = writeln!(out, "pub struct {name}{lt_decl} {{");

    let field_names = &names.field_names[&tid];
    for f in s.all_fields() {
        let fname = &field_names[f.member_offset];
        let is_opt = f.has_preamble_bit || f.is_extension;
        let full_ty = match f.storage {
            EdgeStorage::ArenaRef => {
                let base_ty = rust_type_expr(ir, model, names, f.type_id, false, "'a");
                if is_opt {
                    format!("Option<&'a {base_ty}>")
                } else {
                    format!("&'a {base_ty}")
                }
            }
            EdgeStorage::BoxedRef => {
                let base_ty = rust_type_expr(ir, model, names, f.type_id, true, "'a");
                if is_opt {
                    format!("AsnOpt<{base_ty}>")
                } else {
                    base_ty
                }
            }
            EdgeStorage::Inline => {
                let base_ty = rust_type_expr(ir, model, names, f.type_id, false, "'a");
                if is_opt {
                    format!("AsnOpt<{base_ty}>")
                } else {
                    base_ty
                }
            }
        };
        let _ = writeln!(out, "    pub {fname}: {full_ty},");
    }
    let _ = writeln!(out, "}}\n");
}

fn emit_choice_def(
    out: &mut String,
    ir: &RuleIrView<'_>,
    model: &DataModel,
    names: &NameRegistry,
    tid: TypeId,
    c: &ChoiceModel,
) {
    let name = names.type_name(tid);
    let lt_decl = if model.has_lifetime(tid) { "<'a>" } else { "" };
    let total = c.root_arms.len() + c.ext_arms.len();
    let variants = &names.choice_variants[&tid];

    let repr_c_u16 = total < usize::from(u16::MAX);
    if repr_c_u16 {
        let has_payload = c.extensible
            || c.root_arms.iter().chain(c.ext_arms.iter()).any(|arm| {
                let boxed = arm.storage == EdgeStorage::BoxedRef;
                rust_type_expr(ir, model, names, arm.type_id, boxed, "'a") != "()"
            });
        if has_payload {
            let _ = writeln!(out, "#[repr(C, u16)]");
        } else {
            let _ = writeln!(out, "#[repr(u16)]");
        }
    }
    let _ = writeln!(out, "#[derive(Clone, Debug, PartialEq, Eq)]");
    let _ = writeln!(out, "pub enum {name}{lt_decl} {{");
    for arm in c.root_arms.iter().chain(c.ext_arms.iter()) {
        let offset = arm.member_offset;
        let vname = &variants[offset];
        let boxed = arm.storage == EdgeStorage::BoxedRef;
        let payload_ty = rust_type_expr(ir, model, names, arm.type_id, boxed, "'a");
        if repr_c_u16 {
            if payload_ty == "()" {
                let _ = writeln!(out, "    {vname} = {offset},");
            } else {
                let _ = writeln!(out, "    {vname}({payload_ty}) = {offset},");
            }
        } else if payload_ty == "()" {
            let _ = writeln!(out, "    {vname},");
        } else {
            let _ = writeln!(out, "    {vname}({payload_ty}),");
        }
    }
    if c.extensible {
        if repr_c_u16 {
            let _ = writeln!(
                out,
                "    UnknownExt {{ index: u64, raw: &'a [u8] }} = {total},"
            );
        } else {
            let _ = writeln!(out, "    UnknownExt {{ index: u64, raw: &'a [u8] }},");
        }
    }
    let _ = writeln!(out, "}}\n");
}

fn emit_open_type_enum_def(
    out: &mut String,
    ir: &RuleIrView<'_>,
    model: &DataModel,
    names: &NameRegistry,
    tid: TypeId,
    ot: &OpenTypeModel,
) {
    let name = names.type_name(tid);
    let lt_decl = if model.has_lifetime(tid) { "<'a>" } else { "" };
    let variants = &names.open_type_variants[&tid];
    let repr_c_u16 = variants.len() < usize::from(u16::MAX);

    if repr_c_u16 {
        let has_payload = ot.extensible
            || ot.entries.iter().any(|entry| {
                let boxed = entry.storage == EdgeStorage::BoxedRef;
                rust_type_expr(ir, model, names, entry.target_tid, boxed, "'a") != "()"
            });
        if has_payload {
            let _ = writeln!(out, "#[repr(C, u16)]");
        } else {
            let _ = writeln!(out, "#[repr(u16)]");
        }
    }
    let _ = writeln!(out, "#[derive(Clone, Debug, PartialEq, Eq)]");
    let _ = writeln!(out, "pub enum {name}{lt_decl} {{");
    for (idx, (entry, (_, _, vname))) in ot.entries.iter().zip(variants.iter()).enumerate() {
        let boxed = entry.storage == EdgeStorage::BoxedRef;
        let payload_ty = rust_type_expr(ir, model, names, entry.target_tid, boxed, "'a");
        if repr_c_u16 {
            if payload_ty == "()" {
                let _ = writeln!(out, "    {vname} = {idx},");
            } else {
                let _ = writeln!(out, "    {vname}({payload_ty}) = {idx},");
            }
        } else if payload_ty == "()" {
            let _ = writeln!(out, "    {vname},");
        } else {
            let _ = writeln!(out, "    {vname}({payload_ty}),");
        }
    }
    if ot.extensible {
        if repr_c_u16 {
            let _ = writeln!(
                out,
                "    Unknown {{ key: i64, raw: &'a [u8] }} = {},",
                variants.len()
            );
        } else {
            let _ = writeln!(out, "    Unknown {{ key: i64, raw: &'a [u8] }},");
        }
    }
    let _ = writeln!(out, "}}\n");
}
