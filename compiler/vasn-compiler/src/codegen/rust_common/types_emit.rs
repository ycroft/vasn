//! Zero-`Vec` Rust type representation mapping and `struct` / `enum` / `type` definition emission
//! (`AGENTS.md §4.1`).
//!
//! Consumes strictly `ir_query`, frozen Phase 1 [`DataModel`], and [`NameRegistry`] — proving by
//! construction that Phase 2 optimizations and Phase 3 emit-mode scheduling never alter Rust ABI.

use std::fmt::Write as _;

use vasn_ir::{IrTables, StorageRepr, TypeId, TypeKind};

use crate::codegen::ir_query::{
    bit_string_scalar, int_scalar_for, is_inline_bit_string, is_inline_octet_string,
    non_ext_enum_repr_bits, open_type_ioc_set, resolve_alias,
};
use crate::codegen::model::{BoxEdge, DataModel, EdgeStorage};
use crate::codegen::rust_common::naming::NameRegistry;

/// Formats the Rust type expression for any `TypeId` (following aliases) with the chosen lifetime
/// (`"'a"` for struct/enum definitions and functions, `"'static"` for `static` layout assertions).
pub fn rust_type_expr(
    tables: &IrTables<'_>,
    model: &DataModel,
    names: &NameRegistry,
    raw_tid: TypeId,
    boxed: bool,
    lt: &str,
) -> String {
    let tid = resolve_alias(tables, raw_tid);
    let inner = rust_unboxed_type_expr(tables, model, names, tid, lt);
    if boxed {
        format!("&{lt} {inner}")
    } else {
        inner
    }
}

fn rust_unboxed_type_expr(
    tables: &IrTables<'_>,
    model: &DataModel,
    names: &NameRegistry,
    tid: TypeId,
    lt: &str,
) -> String {
    if let Some(ref fp) = model.flat_ie {
        if fp.is_flat_nominal(tid) || fp.is_empty_ext(tid) {
            let name = names.type_name(tid);
            return if model.has_lifetime(tid) {
                format!("{name}<{lt}>")
            } else {
                name.to_owned()
            };
        }
        if let Some(single) = fp.single_ie_lists.get(&tid) {
            let inner_ty = rust_type_expr(tables, model, names, single.inner_tid, false, lt);
            return format!("&{lt} [{inner_ty}]");
        }
    }
    let Some(desc) = tables.aper_type(tid) else {
        return "()".to_owned();
    };
    let Some(kind) = desc.type_kind() else {
        return "()".to_owned();
    };
    match kind {
        TypeKind::Boolean => "bool".to_owned(),
        TypeKind::Null => "()".to_owned(),
        TypeKind::Integer => int_scalar_for(tables, tid).as_str().to_owned(),
        TypeKind::Enumerated => names.type_name(tid).to_owned(),
        TypeKind::BitString => {
            if let Some(bits) = is_inline_bit_string(tables, tid) {
                bit_string_scalar(bits).to_owned()
            } else {
                format!("BitSlice<{lt}>")
            }
        }
        TypeKind::OctetString => {
            if let Some(n) = is_inline_octet_string(tables, tid) {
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
        | TypeKind::External => format!("&{lt} [u8]"),
        TypeKind::Sequence | TypeKind::Set | TypeKind::Choice => {
            let name = names.type_name(tid);
            if model.has_lifetime(tid) {
                format!("{name}<{lt}>")
            } else {
                name.to_owned()
            }
        }
        TypeKind::OpenType => {
            if open_type_ioc_set(tables, tid).is_some() {
                let name = names.type_name(tid);
                if model.has_lifetime(tid) {
                    format!("{name}<{lt}>")
                } else {
                    name.to_owned()
                }
            } else {
                format!("&{lt} [u8]")
            }
        }
        TypeKind::SequenceOf | TypeKind::SetOf => {
            let elem_tid = TypeId::new(desc.payload_start);
            let elem_boxed = model.is_boxed(tid, BoxEdge::SeqOfElem);
            let elem_ty = rust_type_expr(tables, model, names, elem_tid, elem_boxed, lt);
            if desc.storage() == Some(StorageRepr::StaticCapVec) && desc.static_cap > 0 {
                format!("FixedVec<{elem_ty}, {}>", desc.static_cap)
            } else {
                format!("&{lt} [{elem_ty}]")
            }
        }
        TypeKind::Alias => {
            let next = TypeId::new(desc.payload_start);
            if next == tid {
                "()".to_owned()
            } else {
                rust_unboxed_type_expr(tables, model, names, next, lt)
            }
        }
    }
}

/// Emits all Rust type definitions (`struct`, `enum`, `type` alias) for `model`.
pub fn emit_type_definitions(
    out: &mut String,
    tables: &IrTables<'_>,
    model: &DataModel,
    names: &NameRegistry,
) {
    // 1. Named type aliases (e.g. `pub type PlmnIdentity = [u8; 3];`, `pub type GlobalEnbIdExt<'a> = RawExtContainer<'a>;`).
    for &tid in &names.type_aliases {
        let alias_name = names.type_name(tid);
        if model.flat_ie.as_ref().is_some_and(|fp| fp.is_empty_ext(tid)) {
            let _ = writeln!(out, "pub type {alias_name}<'a> = RawExtContainer<'a>;");
            continue;
        }
        let rhs = rust_type_expr(tables, model, names, tid, false, "'a");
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
    for &tid in &model.reachable {
        if model.is_flat_suppressed(tid) {
            continue;
        }
        if let Some(ref fp) = model.flat_ie {
            if fp.containers.contains_key(&tid) {
                emit_flat_container_struct_def(out, tables, model, names, tid);
                continue;
            }
            if fp.choice_exts.contains_key(&tid) {
                emit_flat_choice_ext_def(out, tables, model, names, tid);
                continue;
            }
            if fp.pdu_envelopes.contains_key(&tid) {
                emit_flat_pdu_envelope_def(out, tables, model, names, tid);
                continue;
            }
        }
        let Some(desc) = tables.aper_type(tid) else {
            continue;
        };
        let Some(kind) = desc.type_kind() else {
            continue;
        };
        match kind {
            TypeKind::Enumerated => emit_enum_def(out, tables, names, tid),
            TypeKind::Sequence | TypeKind::Set => emit_struct_def(out, tables, model, names, tid),
            TypeKind::Choice => emit_choice_def(out, tables, model, names, tid),
            TypeKind::OpenType if open_type_ioc_set(tables, tid).is_some() => {
                emit_open_type_enum_def(out, tables, model, names, tid);
            }
            _ => {}
        }
    }
}

fn emit_flat_container_struct_def(
    out: &mut String,
    tables: &IrTables<'_>,
    model: &DataModel,
    names: &NameRegistry,
    tid: TypeId,
) {
    let Some(c) = model.flat_ie.as_ref().and_then(|fp| fp.containers.get(&tid)) else {
        return;
    };
    let name = names.type_name(tid);
    let lt_decl = if model.has_lifetime(tid) { "<'a>" } else { "" };
    let field_names = &names.flat_container_fields[&tid];

    let _ = writeln!(out, "#[repr(C)]");
    let _ = writeln!(out, "#[derive(Clone, Debug, PartialEq, Eq)]");
    let _ = writeln!(out, "pub struct {name}{lt_decl} {{");
    for (entry, fname) in c.entries.iter().zip(field_names.iter()) {
        let base_ty = rust_type_expr(tables, model, names, entry.target_tid, false, "'a");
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
    tables: &IrTables<'_>,
    model: &DataModel,
    names: &NameRegistry,
    tid: TypeId,
) {
    let Some(ch) = model.flat_ie.as_ref().and_then(|fp| fp.choice_exts.get(&tid)) else {
        return;
    };
    let desc = tables.aper_types[tid.index()];
    let start = desc.payload_start as usize;
    let name = names.type_name(tid);
    let variants = &names.flat_choice_variants[&tid];
    let regular_count = ch.regular_member_offsets.len();

    let _ = writeln!(out, "#[repr(C, u16)]");
    let _ = writeln!(out, "#[derive(Clone, Debug, PartialEq, Eq)]");
    let _ = writeln!(out, "pub enum {name}<'a> {{");
    for (pos, &off) in ch.regular_member_offsets.iter().enumerate() {
        let m = tables.members[start + off];
        let boxed = model.is_boxed(tid, BoxEdge::Member(off));
        let payload_ty = rust_type_expr(tables, model, names, m.type_id, boxed, "'a");
        let vname = &variants[pos];
        if payload_ty == "()" {
            let _ = writeln!(out, "    {vname} = {pos},");
        } else {
            let _ = writeln!(out, "    {vname}({payload_ty}) = {pos},");
        }
    }
    for (k, entry) in ch.ext_entries.iter().enumerate() {
        let tag = regular_count + k;
        let payload_ty = rust_type_expr(
            tables,
            model,
            names,
            entry.target_tid,
            entry.use_arena_ref,
            "'a",
        );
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
    tables: &IrTables<'_>,
    model: &DataModel,
    names: &NameRegistry,
    tid: TypeId,
) {
    let Some(env) = model
        .flat_ie
        .as_ref()
        .and_then(|fp| fp.pdu_envelopes.get(&tid))
    else {
        return;
    };
    let name = names.type_name(tid);
    let variants = &names.flat_pdu_variants[&tid];

    let _ = writeln!(out, "#[repr(C, u16)]");
    let _ = writeln!(out, "#[derive(Clone, Debug, PartialEq, Eq)]");
    let _ = writeln!(out, "pub enum {name}<'a> {{");
    for (idx, (entry, vname)) in env.entries.iter().zip(variants.iter()).enumerate() {
        let payload_ty = rust_type_expr(
            tables,
            model,
            names,
            entry.target_tid,
            entry.use_arena_ref,
            "'a",
        );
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

fn emit_enum_def(out: &mut String, tables: &IrTables<'_>, names: &NameRegistry, tid: TypeId) {
    let desc = tables.aper_types[tid.index()];
    let name = names.type_name(tid);
    let variants = &names.enum_variants[&tid];
    let start = desc.payload_start as usize;
    let root_cnt = usize::from(desc.payload_count);
    let ext_cnt = usize::from(desc.ext_count);
    let extensible = desc.is_extensible();

    let fast_ext_enum = extensible && ext_cnt == 0 && root_cnt < usize::from(u16::MAX);
    if !extensible {
        match non_ext_enum_repr_bits(root_cnt) {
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
    for (e, vname) in variants.iter().skip(root_cnt).take(ext_cnt).enumerate() {
        let _ = writeln!(out, "    // extension index {e}");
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
    let _ = writeln!(out, "impl {name} {{");
    let _ = writeln!(out, "    #[inline]");
    let _ = writeln!(out, "    pub const fn asn_value(self) -> i64 {{");
    let _ = writeln!(out, "        match self {{");
    for (i, vname) in variants.iter().take(root_cnt + ext_cnt).enumerate() {
        let val = tables.enum_values[start + i].value;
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
    tables: &IrTables<'_>,
    model: &DataModel,
    names: &NameRegistry,
    tid: TypeId,
) {
    let desc = tables.aper_types[tid.index()];
    let name = names.type_name(tid);
    let lt_decl = if model.has_lifetime(tid) { "<'a>" } else { "" };

    let _ = writeln!(out, "#[repr(C)]");
    let _ = writeln!(out, "#[derive(Clone, Debug, PartialEq, Eq)]");
    let _ = writeln!(out, "pub struct {name}{lt_decl} {{");

    let start = desc.payload_start as usize;
    let total = usize::from(desc.payload_count) + usize::from(desc.ext_count);
    let field_names = &names.field_names[&tid];

    for (offset, fname) in field_names.iter().enumerate().take(total) {
        let m = tables.members[start + offset];
        let storage = model.edge_storage(tid, BoxEdge::Member(offset));
        let is_opt = m.has_preamble_bit() || m.is_extension();
        let full_ty = match storage {
            EdgeStorage::ArenaRef => {
                let base_ty = rust_type_expr(tables, model, names, m.type_id, false, "'a");
                if is_opt {
                    format!("Option<&'a {base_ty}>")
                } else {
                    format!("&'a {base_ty}")
                }
            }
            EdgeStorage::BoxedRef => {
                let base_ty = rust_type_expr(tables, model, names, m.type_id, true, "'a");
                if is_opt {
                    format!("AsnOpt<{base_ty}>")
                } else {
                    base_ty
                }
            }
            EdgeStorage::Inline => {
                let base_ty = rust_type_expr(tables, model, names, m.type_id, false, "'a");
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
    tables: &IrTables<'_>,
    model: &DataModel,
    names: &NameRegistry,
    tid: TypeId,
) {
    let desc = tables.aper_types[tid.index()];
    let name = names.type_name(tid);
    let lt_decl = if model.has_lifetime(tid) { "<'a>" } else { "" };
    let start = desc.payload_start as usize;
    let total = usize::from(desc.payload_count) + usize::from(desc.ext_count);
    let variants = &names.choice_variants[&tid];

    let repr_c_u16 = total < usize::from(u16::MAX);
    if repr_c_u16 {
        let has_payload = desc.is_extensible()
            || (0..total).any(|offset| {
                let m = tables.members[start + offset];
                let boxed = model.is_boxed(tid, BoxEdge::Member(offset));
                rust_type_expr(tables, model, names, m.type_id, boxed, "'a") != "()"
            });
        if has_payload {
            let _ = writeln!(out, "#[repr(C, u16)]");
        } else {
            let _ = writeln!(out, "#[repr(u16)]");
        }
    }
    let _ = writeln!(out, "#[derive(Clone, Debug, PartialEq, Eq)]");
    let _ = writeln!(out, "pub enum {name}{lt_decl} {{");
    for (offset, vname) in variants.iter().enumerate().take(total) {
        let m = tables.members[start + offset];
        let boxed = model.is_boxed(tid, BoxEdge::Member(offset));
        let payload_ty = rust_type_expr(tables, model, names, m.type_id, boxed, "'a");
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
    if desc.is_extensible() {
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
    tables: &IrTables<'_>,
    model: &DataModel,
    names: &NameRegistry,
    tid: TypeId,
) {
    let Some(sid) = open_type_ioc_set(tables, tid) else {
        return;
    };
    let name = names.type_name(tid);
    let lt_decl = if model.has_lifetime(tid) { "<'a>" } else { "" };
    let variants = &names.open_type_variants[&tid];
    let extensible = tables
        .ioc
        .set(sid)
        .is_some_and(vasn_ir::IocSetEntry::is_extensible);
    let repr_c_u16 = variants.len() < usize::from(u16::MAX);

    if repr_c_u16 {
        let has_payload = extensible
            || variants.iter().any(|&(key, target_tid, _)| {
                let boxed = model.is_boxed(tid, BoxEdge::IocKey(key));
                rust_type_expr(tables, model, names, target_tid, boxed, "'a") != "()"
            });
        if has_payload {
            let _ = writeln!(out, "#[repr(C, u16)]");
        } else {
            let _ = writeln!(out, "#[repr(u16)]");
        }
    }
    let _ = writeln!(out, "#[derive(Clone, Debug, PartialEq, Eq)]");
    let _ = writeln!(out, "pub enum {name}{lt_decl} {{");
    for (idx, &(key, target_tid, ref vname)) in variants.iter().enumerate() {
        let boxed = model.is_boxed(tid, BoxEdge::IocKey(key));
        let payload_ty = rust_type_expr(tables, model, names, target_tid, boxed, "'a");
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
    if extensible {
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
