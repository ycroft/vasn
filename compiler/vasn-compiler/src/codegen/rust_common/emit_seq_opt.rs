//! Pure Phase 4 renderer for Phase 2 `SEQUENCE` / `SET` structural optimizations
//! (`2A / 2B / 2C / 2D`) planned in [`crate::codegen::decide::seq_opt`].
//!
//! Contains zero planning heuristics and zero raw IR queries — strictly renders verified Phase 2
//! plans ([`ZeroBitOptKind`], [`UperEncodePackPlan`], [`UperDecodePrefixPlan`]) and shared encode
//! header bindings (`has_extensions` / `u64` preamble).

use std::collections::BTreeMap;
use std::fmt::Write as _;

use crate::codegen::decide::{
    DecodePrefixItem, DecodePrefixTail, EncodePackItem, SeqOfDecision, SeqRootSegment,
    UperDecodePrefixPlan, UperEncodePackPlan, UperSeqHdrKind, ZeroBitOptKind,
};
use crate::codegen::ir_view::{bit_string_scalar, small_bit_string_type_name};
use crate::codegen::model::{EdgeStorage, FieldModel, LogicalType, OptionalRepr, StructModel};
use crate::codegen::profile::CodegenRule;
use crate::codegen::rust_common::emit_seq_window::emit_nested_leaf_encode;
use crate::codegen::rust_common::{
    SharedEmitHooks, emit_fused_decode_value, emit_fused_field_encode, rust_type_expr,
};

/// Renders the Rust constant expression (`"()"` or `"EnumName::Variant0"`) for a Phase 2
/// [`ZeroBitOptKind`].
pub(super) fn render_zero_bit_val(ctx: &impl SharedEmitHooks, kind: ZeroBitOptKind) -> String {
    match kind {
        ZeroBitOptKind::Null => "()".to_owned(),
        ZeroBitOptKind::UnitEnum(concrete_tid) => {
            let ename = ctx.names().type_name(concrete_tid);
            let vname = &ctx.names().enum_variants[&concrete_tid][0];
            format!("{ename}::{vname}")
        }
    }
}

/// Emits a branchless zero-wire-bit optional initialization into `(*dst_expr).{fname}`:
/// `OptUnitFlag::write_flag_at` (single 8-bit store) for 1-variant non-extensible enums, or
/// `AsnOpt::write_flag_at(..., ())` (single 8-bit store) for `OPTIONAL NULL`.
pub(super) fn emit_zero_bit_opt_write(
    out: &mut String,
    dst_expr: &str,
    fname: &str,
    pres_cond: &str,
    kind: ZeroBitOptKind,
    indent: &str,
) {
    match kind {
        ZeroBitOptKind::UnitEnum(_) => {
            let _ = writeln!(
                out,
                "{indent}/* SAFETY: `{dst_expr}` is aligned and writable; `OptUnitFlag` stores 0/1 in 1 byte. */ unsafe {{ OptUnitFlag::write_flag_at(core::ptr::addr_of_mut!((*{dst_expr}).{fname}), {pres_cond}); }}"
            );
        }
        ZeroBitOptKind::Null => {
            let _ = writeln!(
                out,
                "{indent}/* SAFETY: `{dst_expr}` is aligned and writable; branchless 0-bit optional init. */ unsafe {{ AsnOpt::write_flag_at(core::ptr::addr_of_mut!((*{dst_expr}).{fname}), {pres_cond}, ()); }}"
            );
        }
    }
}

/// Emits SWAR `unpack_flag_run_{8,6,4}` for contiguous preamble runs of `OptUnitFlag` fields
/// (guaranteed contiguous in alignment-sorted `#[repr(C)]` struct layout) and scalar
/// [`emit_zero_bit_opt_write`] for remaining zero-bit fields (`Null` or runs < 4).
#[allow(clippy::too_many_arguments)]
pub(super) fn emit_zero_bit_opt_batch_writes(
    out: &mut String,
    dst_expr: &str,
    field_names: &[String],
    preamble_var: &str,
    opt_count: usize,
    opt_pos_map: &BTreeMap<usize, usize>,
    items: &[(usize, ZeroBitOptKind)],
    indent: &str,
) {
    let mut idx = 0usize;
    while idx < items.len() {
        if opt_count <= 64 && matches!(items[idx].1, ZeroBitOptKind::UnitEnum(_)) {
            let base_pos = opt_pos_map[&items[idx].0];
            let mut run = 1usize;
            while idx + run < items.len()
                && matches!(items[idx + run].1, ZeroBitOptKind::UnitEnum(_))
                && opt_pos_map[&items[idx + run].0] == base_pos + run
            {
                run += 1;
            }
            if run >= 4 {
                while run >= 4 {
                    let chunk = if run >= 8 {
                        8
                    } else if run >= 6 {
                        6
                    } else {
                        4
                    };
                    let first_fname = &field_names[items[idx].0];
                    let last_fname = &field_names[items[idx + chunk - 1].0];
                    let cur_pos = opt_pos_map[&items[idx].0];
                    let shift = opt_count - cur_pos - chunk;
                    let mask = (1u64 << chunk) - 1;
                    let bits_expr = if shift == 0 {
                        format!("{preamble_var} & 0x{mask:x}u64")
                    } else {
                        format!("({preamble_var} >> {shift}) & 0x{mask:x}u64")
                    };
                    let _ = writeln!(
                        out,
                        "{indent}debug_assert_eq!((unsafe {{ core::ptr::addr_of!((*{dst_expr}).{last_fname}) }} as usize) - (unsafe {{ core::ptr::addr_of!((*{dst_expr}).{first_fname}) }} as usize), {});",
                        chunk - 1
                    );
                    let _ = writeln!(
                        out,
                        "{indent}/* SAFETY: `{dst_expr}` is aligned/writable; alignment-sorted `#[repr(C)]` places consecutive root `OptUnitFlag`s contiguously at 1-byte stride. */ unsafe {{ unpack_flag_run_{chunk}(core::ptr::addr_of_mut!((*{dst_expr}).{first_fname}).cast::<u8>(), {bits_expr}); }}"
                    );
                    idx += chunk;
                    run -= chunk;
                }
                continue;
            }
        }
        let (m_idx, kind) = items[idx];
        let fname = &field_names[m_idx];
        let pres = if opt_count <= 64 {
            let shift = opt_count - 1 - opt_pos_map[&m_idx];
            format!("(({preamble_var} >> {shift}) & 1) != 0")
        } else {
            let p = opt_pos_map[&m_idx];
            format!("(({preamble_var}[{}] >> {}) & 1) != 0", p >> 3, 7 - (p & 7))
        };
        emit_zero_bit_opt_write(out, dst_expr, fname, &pres, kind, indent);
        idx += 1;
    }
}

/// Emits an absent (`None`) initialization statement for `(*dst_expr).{fname}` inside an existing
/// `unsafe { ... }` block, dispatching on the field's canonical [`OptionalRepr`].
pub(super) fn emit_opt_write_none_stmt(
    out: &mut String,
    opt_repr: OptionalRepr,
    dst_expr: &str,
    fname: &str,
    indent: &str,
) {
    match opt_repr {
        OptionalRepr::ArenaRef => {
            let _ = writeln!(
                out,
                "{indent}core::ptr::addr_of_mut!((*{dst_expr}).{fname}).write(None);"
            );
        }
        OptionalRepr::OptSlice => {
            let _ = writeln!(
                out,
                "{indent}OptSlice::write_none_at(core::ptr::addr_of_mut!((*{dst_expr}).{fname}));"
            );
        }
        OptionalRepr::OptStr => {
            let _ = writeln!(
                out,
                "{indent}OptStr::write_none_at(core::ptr::addr_of_mut!((*{dst_expr}).{fname}));"
            );
        }
        OptionalRepr::OptBitSlice => {
            let _ = writeln!(
                out,
                "{indent}OptBitSlice::write_none_at(core::ptr::addr_of_mut!((*{dst_expr}).{fname}));"
            );
        }
        OptionalRepr::OptSmallBits(_) => {
            let _ = writeln!(
                out,
                "{indent}OptSmallBitString::write_none_at(core::ptr::addr_of_mut!((*{dst_expr}).{fname}));"
            );
        }
        OptionalRepr::OptUnitFlag => {
            let _ = writeln!(
                out,
                "{indent}OptUnitFlag::write_flag_at(core::ptr::addr_of_mut!((*{dst_expr}).{fname}), false);"
            );
        }
        OptionalRepr::AsnOpt | OptionalRepr::Mandatory | OptionalRepr::MandatoryArenaRef => {
            let _ = writeln!(
                out,
                "{indent}AsnOpt::write_none_at(core::ptr::addr_of_mut!((*{dst_expr}).{fname}));"
            );
        }
    }
}

/// Formats a self-contained `{ ... }` block that decodes a **present** optional field into
/// `(*dst_expr).{fname}` using `emit_into(target_ptr, force_unboxed)`.
pub(super) fn format_opt_decode_present_block<F>(
    ctx: &impl SharedEmitHooks,
    f: &FieldModel,
    dst_expr: &str,
    fname: &str,
    emit_into: F,
) -> String
where
    F: FnOnce(&str, bool) -> String,
{
    match f.opt_repr {
        OptionalRepr::ArenaRef => {
            let inner_ty =
                rust_type_expr(ctx.ir(), ctx.model(), ctx.names(), f.type_id, false, "'a");
            let inner_stmt = emit_into("__p", true);
            format!(
                "{{ let __p = arena.alloc_uninit_ptr::<{inner_ty}>()?; {inner_stmt} /* SAFETY: `{dst_expr}` is aligned/writable and `__p` is initialized in `arena` for `'a`. */ unsafe {{ core::ptr::addr_of_mut!((*{dst_expr}).{fname}).write(Some(&*__p)); }} }}"
            )
        }
        OptionalRepr::OptSlice => {
            let inner_ty =
                rust_type_expr(ctx.ir(), ctx.model(), ctx.names(), f.type_id, false, "'a");
            let inner_stmt = emit_into("__val_ptr", false);
            format!(
                "{{ let mut __tmp = core::mem::MaybeUninit::<{inner_ty}>::uninit(); let __val_ptr = __tmp.as_mut_ptr(); {inner_stmt} /* SAFETY: `__tmp` was initialized above and `{dst_expr}` is aligned/writable. */ unsafe {{ OptSlice::write_some_at(core::ptr::addr_of_mut!((*{dst_expr}).{fname}), __tmp.assume_init()); }} }}"
            )
        }
        OptionalRepr::OptStr => {
            let inner_stmt = emit_into("__val_ptr", false);
            format!(
                "{{ let mut __tmp = core::mem::MaybeUninit::<&'a str>::uninit(); let __val_ptr = __tmp.as_mut_ptr(); {inner_stmt} /* SAFETY: `__tmp` was initialized above and `{dst_expr}` is aligned/writable. */ unsafe {{ OptStr::write_some_at(core::ptr::addr_of_mut!((*{dst_expr}).{fname}), __tmp.assume_init()); }} }}"
            )
        }
        OptionalRepr::OptBitSlice => {
            let inner_stmt = emit_into("__val_ptr", false);
            format!(
                "{{ let mut __tmp = core::mem::MaybeUninit::<BitSlice<'a>>::uninit(); let __val_ptr = __tmp.as_mut_ptr(); {inner_stmt} /* SAFETY: `__tmp` was initialized above and `{dst_expr}` is aligned/writable. */ unsafe {{ OptBitSlice::write_some_at(core::ptr::addr_of_mut!((*{dst_expr}).{fname}), __tmp.assume_init()); }} }}"
            )
        }
        OptionalRepr::OptSmallBits(width_bucket) => {
            let inner_ty = small_bit_string_type_name(width_bucket);
            let inner_stmt = emit_into("__val_ptr", false);
            format!(
                "{{ let mut __tmp = core::mem::MaybeUninit::<{inner_ty}>::uninit(); let __val_ptr = __tmp.as_mut_ptr(); {inner_stmt} /* SAFETY: `__tmp` was initialized above and `{dst_expr}` is aligned/writable. */ unsafe {{ OptSmallBitString::write_some_at(core::ptr::addr_of_mut!((*{dst_expr}).{fname}), __tmp.assume_init()); }} }}"
            )
        }
        OptionalRepr::OptUnitFlag => {
            format!(
                "{{ /* SAFETY: `{dst_expr}` is aligned/writable; `OptUnitFlag` stores 1 in 1 byte. */ unsafe {{ OptUnitFlag::write_flag_at(core::ptr::addr_of_mut!((*{dst_expr}).{fname}), true); }} }}"
            )
        }
        OptionalRepr::AsnOpt | OptionalRepr::Mandatory | OptionalRepr::MandatoryArenaRef => {
            let inner_stmt = emit_into("__val_ptr", false);
            format!(
                "{{ let __slot = /* SAFETY: `{dst_expr}` is aligned/writable. */ unsafe {{ core::ptr::addr_of_mut!((*{dst_expr}).{fname}) }}; let __val_ptr = /* SAFETY: `__slot` points to `AsnOpt`. */ unsafe {{ AsnOpt::some_payload_ptr(__slot) }}; {inner_stmt} /* SAFETY: Payload was initialized above. */ unsafe {{ AsnOpt::mark_some_at(__slot); }} }}"
            )
        }
    }
}

/// Formats the `if let Some(...) = ...` header binding `v` to a reference (`&T`, or `&&'a T` for
/// `BoxedRef`/`ArenaRef`) matching `emit_encode_value_stmt(..., indirect, "v", ...)`.
pub(super) fn opt_if_let_some_head(opt_repr: OptionalRepr, field_expr: &str) -> String {
    match opt_repr {
        OptionalRepr::OptSlice
        | OptionalRepr::OptStr
        | OptionalRepr::OptBitSlice
        | OptionalRepr::OptSmallBits(_)
        | OptionalRepr::OptUnitFlag => format!("if let Some(ref v) = {field_expr}.get()"),
        OptionalRepr::AsnOpt
        | OptionalRepr::ArenaRef
        | OptionalRepr::Mandatory
        | OptionalRepr::MandatoryArenaRef => format!("if let Some(v) = {field_expr}.as_ref()"),
    }
}

/// Emits a `let v = ...` unwrap for a mandatory member inside an extension addition group.
pub(super) fn emit_opt_unwrap_let_stmt(
    out: &mut String,
    opt_repr: OptionalRepr,
    field_expr: &str,
    indent: &str,
) {
    match opt_repr {
        OptionalRepr::OptSlice
        | OptionalRepr::OptStr
        | OptionalRepr::OptBitSlice
        | OptionalRepr::OptSmallBits(_)
        | OptionalRepr::OptUnitFlag => {
            let _ = writeln!(
                out,
                "{indent}let __opt_v = {field_expr}.get().ok_or(CodecError::InvalidConstraint)?;"
            );
            let _ = writeln!(out, "{indent}let v = &__opt_v;");
        }
        OptionalRepr::AsnOpt
        | OptionalRepr::ArenaRef
        | OptionalRepr::Mandatory
        | OptionalRepr::MandatoryArenaRef => {
            let _ = writeln!(
                out,
                "{indent}let v = {field_expr}.as_ref().ok_or(CodecError::InvalidConstraint)?;"
            );
        }
    }
}

/// Formats the MSB-first bit-presence condition for optional root field `m_idx`.
pub(super) fn opt_pres_cond(
    opt_count: usize,
    opt_pos_map: &BTreeMap<usize, usize>,
    m_idx: usize,
) -> String {
    let opt_pos = opt_pos_map[&m_idx];
    if opt_count <= 64 {
        let shift = opt_count - 1 - opt_pos;
        format!("((preamble >> {shift}) & 1) != 0")
    } else {
        format!(
            "((preamble[{}] >> {}) & 1) != 0",
            opt_pos >> 3,
            7 - (opt_pos & 7)
        )
    }
}

/// Formats a branchless `bool` expression testing whether ANY field in `fields` is present.
///
/// Groups 1-byte discriminant fields (`AsnOpt`/`OptUnitFlag`/`OptSmallBits`) as `u8` bitwise OR
/// (enabling 16/32-byte AVX2/NEON vectorization over contiguous extension tails) and pointer-niche
/// fields (`ArenaRef`/`OptSlice`/`OptStr`/`OptBitSlice`) as `usize` bitwise OR (avoiding
/// per-pointer `cmp + setne` chains).
pub(super) fn format_any_present_expr(fields: &[(OptionalRepr, String)]) -> String {
    if fields.len() == 1 {
        return format!("{}.is_some()", fields[0].1);
    }
    let mut byte_terms: Vec<String> = Vec::new();
    let mut ptr_terms: Vec<String> = Vec::new();
    for (opt_repr, expr) in fields {
        match opt_repr {
            OptionalRepr::ArenaRef => {
                ptr_terms.push(format!("{expr}.map_or(0usize, |p| p as *const _ as usize)"));
            }
            OptionalRepr::OptSlice | OptionalRepr::OptStr | OptionalRepr::OptBitSlice => {
                ptr_terms.push(format!("{expr}.raw_presence_word()"));
            }
            OptionalRepr::AsnOpt
            | OptionalRepr::OptSmallBits(_)
            | OptionalRepr::OptUnitFlag
            | OptionalRepr::Mandatory
            | OptionalRepr::MandatoryArenaRef => {
                byte_terms.push(format!("({expr}.is_some() as u8)"));
            }
        }
    }
    match (byte_terms.is_empty(), ptr_terms.is_empty()) {
        (true, true) => "false".to_owned(),
        (false, true) => format!("({}) != 0u8", byte_terms.join(" | ")),
        (true, false) => format!("({}) != 0usize", ptr_terms.join(" | ")),
        (false, false) => format!(
            "((({}) as usize) | ({})) != 0usize",
            byte_terms.join(" | "),
            ptr_terms.join(" | ")
        ),
    }
}

/// Shared encode header helper: emits `let has_extensions = ...;` for structs with non-empty
/// `ext_items`.
pub(super) fn emit_ext_presence_binding(
    out: &mut String,
    s: &StructModel,
    field_names: &[String],
) {
    let root_cnt = s.root_fields.len();
    let total = s.total_field_count;
    // Emit fields in struct layout order (matching contiguous memory order) so LLVM merges
    // adjacent loads into wide vector/SWAR loads.
    let ext_fields: Vec<(OptionalRepr, String)> = s
        .layout_order
        .iter()
        .copied()
        .filter(|&mo| mo >= root_cnt && mo < total)
        .map(|mo| {
            let opt_repr = s
                .field_by_offset(mo)
                .map_or(OptionalRepr::AsnOpt, |f| f.opt_repr);
            (opt_repr, format!("self.{}", field_names[mo]))
        })
        .collect();
    let cond = format_any_present_expr(&ext_fields);
    let _ = writeln!(out, "        let has_extensions = {cond};");
}

/// Accumulates `opt_root_offsets` presence bits MSB-first into `var_name`, fusing contiguous runs
/// of `>= 4` root `OptUnitFlag`s via SWAR `pack_flag_run_{8,6,4}`.
#[allow(clippy::too_many_arguments)]
pub(super) fn emit_u64_preamble_accumulate(
    out: &mut String,
    s: &StructModel,
    self_expr: &str,
    field_names: &[String],
    opt_root_offsets: &[usize],
    var_name: &str,
    indent: &str,
) {
    let mut idx = 0usize;
    while idx < opt_root_offsets.len() {
        let mut run = 0usize;
        while idx + run < opt_root_offsets.len()
            && s.root_fields[opt_root_offsets[idx + run]].opt_repr == OptionalRepr::OptUnitFlag
        {
            run += 1;
        }
        if run >= 4 {
            while run >= 4 {
                let chunk = if run >= 8 {
                    8
                } else if run >= 6 {
                    6
                } else {
                    4
                };
                let first_fname = &field_names[opt_root_offsets[idx]];
                let last_fname = &field_names[opt_root_offsets[idx + chunk - 1]];
                let _ = writeln!(
                    out,
                    "{indent}debug_assert_eq!((core::ptr::addr_of!(({self_expr}).{last_fname}) as usize) - (core::ptr::addr_of!(({self_expr}).{first_fname}) as usize), {});",
                    chunk - 1
                );
                let _ = writeln!(
                    out,
                    "{indent}/* SAFETY: alignment-sorted `#[repr(C)]` places consecutive root `OptUnitFlag`s contiguously at 1-byte stride. */ {var_name} = ({var_name} << {chunk}) | unsafe {{ pack_flag_run_{chunk}(core::ptr::addr_of!(({self_expr}).{first_fname}).cast::<u8>()) }};"
                );
                idx += chunk;
                run -= chunk;
            }
            continue;
        }
        let fname = &field_names[opt_root_offsets[idx]];
        let _ = writeln!(
            out,
            "{indent}{var_name} = ({var_name} << 1) | (({self_expr}).{fname}.is_some() as u64);"
        );
        idx += 1;
    }
}

/// Shared encode header helper: emits `let mut preamble: u64 = ...;` (optionally seeded with
/// `has_extensions as u64` when `fused_ext == true`) and accumulates every root optional presence
/// bit into `preamble`.
pub(super) fn emit_u64_preamble_binding(
    out: &mut String,
    s: &StructModel,
    field_names: &[String],
    opt_root_offsets: &[usize],
    fused_ext: bool,
) {
    if fused_ext && !s.ext_items.is_empty() {
        emit_ext_presence_binding(out, s, field_names);
        let _ = writeln!(out, "        let mut preamble: u64 = has_extensions as u64;");
    } else {
        let _ = writeln!(out, "        let mut preamble: u64 = 0;");
    }
    emit_u64_preamble_accumulate(out, s, "self", field_names, opt_root_offsets, "preamble", "        ");
}

// ===========================================================================
// 2C: UPER Unrolled Encode Local Register Bit-Accumulator (`(__w, __n)`)
// ===========================================================================

/// Emits the **2C** packed header + leading fields + single `writer.write_bits(...)` flush
/// (plus trailing mandatory `SeqOf` element loop if absorbed).
#[allow(clippy::too_many_arguments)]
pub(super) fn emit_uper_encode_packed_prefix(
    out: &mut String,
    ctx: &impl SharedEmitHooks,
    s: &StructModel,
    segments: &[SeqRootSegment],
    field_names: &[String],
    opt_root_offsets: &[usize],
    plan: &UperEncodePackPlan,
) {
    // 1. Initialize header bits into `__w` (and `__n` when runtime-variable).
    let init_w = match plan.hdr {
        UperSeqHdrKind::None => "0".to_owned(),
        UperSeqHdrKind::ExtOnly => {
            if s.ext_items.is_empty() {
                "0".to_owned()
            } else {
                emit_ext_presence_binding(out, s, field_names);
                "has_extensions as u64".to_owned()
            }
        }
        UperSeqHdrKind::PreambleOnly(_) => {
            emit_u64_preamble_binding(out, s, field_names, opt_root_offsets, false);
            "preamble".to_owned()
        }
        UperSeqHdrKind::Fused(_) => {
            emit_u64_preamble_binding(out, s, field_names, opt_root_offsets, true);
            "preamble".to_owned()
        }
    };

    let _ = writeln!(out, "        let mut __w: u64 = {init_w};");
    if plan.dynamic_n {
        let _ = writeln!(out, "        let mut __n: u32 = {};", plan.hdr.bits());
    }

    // Optional 2B fast-skip guard around all-optional packed items.
    let guard_prefix = plan.prefix_payload_mask.count_ones() >= 2;
    let item_indent = if guard_prefix {
        let _ = writeln!(
            out,
            "        if (preamble & 0x{:x}u64) != 0 {{",
            plan.prefix_payload_mask
        );
        "            "
    } else {
        "        "
    };

    // 2. Pack each leading item into `(__w, __n)`.
    for item in &plan.items {
        match item {
            EncodePackItem::FusedWindow { seg_idx, width } => {
                let SeqRootSegment::FusedBitWindow(run) = &segments[*seg_idx] else {
                    unreachable!();
                };
                let shift = 64 - width;
                let _ = writeln!(out, "{item_indent}{{");
                let _ = writeln!(out, "{item_indent}    let mut __win: u64 = 0;");
                for f in &run.fields {
                    let fname = &field_names[f.member_offset];
                    emit_fused_field_encode(out, ctx, &format!("self.{fname}"), f, 0);
                }
                let _ = writeln!(
                    out,
                    "{item_indent}    __w = (__w << {width}) | (__win >> {shift});"
                );
                if plan.dynamic_n {
                    let _ = writeln!(out, "{item_indent}    __n += {width};");
                }
                let _ = writeln!(out, "{item_indent}}}");
            }
            EncodePackItem::Bool { m_idx, is_opt } => {
                let fname = &field_names[*m_idx];
                if *is_opt {
                    let _ = writeln!(
                        out,
                        "{item_indent}if let Some(v) = self.{fname}.as_ref() {{ __w = (__w << 1) | (*v as u64); __n += 1; }}"
                    );
                } else {
                    let _ = writeln!(
                        out,
                        "{item_indent}__w = (__w << 1) | (self.{fname} as u64);"
                    );
                    if plan.dynamic_n {
                        let _ = writeln!(out, "{item_indent}__n += 1;");
                    }
                }
            }
            EncodePackItem::NonExtEnum {
                m_idx,
                is_opt,
                bits,
            } => {
                let fname = &field_names[*m_idx];
                if *is_opt {
                    let _ = writeln!(
                        out,
                        "{item_indent}if let Some(v) = self.{fname}.as_ref() {{ __w = (__w << {bits}) | ((*v as u32) as u64); __n += {bits}; }}"
                    );
                } else {
                    let _ = writeln!(
                        out,
                        "{item_indent}__w = (__w << {bits}) | ((self.{fname} as u32) as u64);"
                    );
                    if plan.dynamic_n {
                        let _ = writeln!(out, "{item_indent}__n += {bits};");
                    }
                }
            }
            EncodePackItem::ExtEnum {
                m_idx,
                is_opt,
                total_bits,
            } => {
                let fname = &field_names[*m_idx];
                let pack_expr = |val: &str, ind: &str, out: &mut String| {
                    let _ = writeln!(out, "{ind}if let Some(__ei) = {val}.__root_index() {{");
                    let _ = writeln!(
                        out,
                        "{ind}    __w = (__w << {total_bits}) | (__ei as u64);"
                    );
                    let _ = writeln!(out, "{ind}    __n += {total_bits};");
                    let _ = writeln!(out, "{ind}}} else {{");
                    let _ = writeln!(out, "{ind}    if __n != 0 {{");
                    let _ = writeln!(out, "{ind}        writer.write_bits(__w, __n)?;");
                    let _ = writeln!(out, "{ind}        __w = 0;");
                    let _ = writeln!(out, "{ind}        __n = 0;");
                    let _ = writeln!(out, "{ind}    }}");
                    let _ = writeln!(out, "{ind}    {val}.encode(writer, predictor)?;");
                    let _ = writeln!(out, "{ind}}}");
                };
                if *is_opt {
                    let _ = writeln!(out, "{item_indent}if let Some(v) = self.{fname}.as_ref() {{");
                    let inner_ind = format!("{item_indent}    ");
                    pack_expr("v", &inner_ind, out);
                    let _ = writeln!(out, "{item_indent}}}");
                } else {
                    pack_expr(&format!("self.{fname}"), item_indent, out);
                }
            }
            EncodePackItem::ConstrainedInt {
                m_idx,
                is_opt,
                lb,
                range,
                bits,
            } => {
                let fname = &field_names[*m_idx];
                let emit_int = |val_expr: &str, ind: &str, out: &mut String| {
                    let _ = writeln!(out, "{ind}let __v = {val_expr} as i64;");
                    let _ = writeln!(
                        out,
                        "{ind}if __v < {lb} {{ return Err(CodecError::InvalidConstraint); }}"
                    );
                    let _ = writeln!(
                        out,
                        "{ind}let __off = (__v as u64).wrapping_sub({lb}i64 as u64);"
                    );
                    let _ = writeln!(
                        out,
                        "{ind}if __off >= {range} {{ return Err(CodecError::InvalidConstraint); }}"
                    );
                    let _ = writeln!(out, "{ind}__w = (__w << {bits}) | __off;");
                    if plan.dynamic_n {
                        let _ = writeln!(out, "{ind}__n += {bits};");
                    }
                };
                if *is_opt {
                    let _ = writeln!(out, "{item_indent}if let Some(v) = self.{fname}.as_ref() {{");
                    let inner_ind = format!("{item_indent}    ");
                    emit_int("*v", &inner_ind, out);
                    let _ = writeln!(out, "{item_indent}}}");
                } else {
                    let _ = writeln!(out, "{item_indent}{{");
                    let inner_ind = format!("{item_indent}    ");
                    emit_int(&format!("self.{fname}"), &inner_ind, out);
                    let _ = writeln!(out, "{item_indent}}}");
                }
            }
            EncodePackItem::FixedBitString {
                m_idx,
                is_opt,
                bits,
            } => {
                let fname = &field_names[*m_idx];
                let mask = (1u64 << bits) - 1;
                if *is_opt {
                    let _ = writeln!(
                        out,
                        "{item_indent}if let Some(v) = self.{fname}.as_ref() {{ __w = (__w << {bits}) | ((*v as u64) & 0x{mask:x}u64); __n += {bits}; }}"
                    );
                } else {
                    let _ = writeln!(
                        out,
                        "{item_indent}__w = (__w << {bits}) | ((self.{fname} as u64) & 0x{mask:x}u64);"
                    );
                    if plan.dynamic_n {
                        let _ = writeln!(out, "{item_indent}__n += {bits};");
                    }
                }
            }
            EncodePackItem::NestedLeaf {
                m_idx,
                is_opt,
                leaf,
            } => {
                let fname = &field_names[*m_idx];
                if *is_opt {
                    let _ = writeln!(out, "{item_indent}if let Some(v) = self.{fname}.as_ref() {{");
                    let inner_ind = format!("{item_indent}    ");
                    emit_nested_leaf_encode(
                        out,
                        ctx,
                        "v",
                        leaf,
                        "__w",
                        "__n",
                        plan.dynamic_n,
                        "write_bits",
                        &inner_ind,
                        0,
                    );
                    let _ = writeln!(out, "{item_indent}}}");
                } else {
                    let _ = writeln!(out, "{item_indent}{{");
                    let inner_ind = format!("{item_indent}    ");
                    emit_nested_leaf_encode(
                        out,
                        ctx,
                        &format!("&self.{fname}"),
                        leaf,
                        "__w",
                        "__n",
                        plan.dynamic_n,
                        "write_bits",
                        &inner_ind,
                        0,
                    );
                    let _ = writeln!(out, "{item_indent}}}");
                }
            }
        }
    }

    if guard_prefix {
        let _ = writeln!(out, "        }}");
    }

    // 3. Flush accumulated bits (incorporating trailing mandatory SeqOf length determinant if present).
    if let Some(tail) = &plan.tail_seq_of {
        let fname = &field_names[tail.m_idx];
        let slice_expr = if tail.is_static_cap {
            format!("self.{fname}.as_slice()")
        } else {
            format!("self.{fname}")
        };
        let _ = writeln!(out, "        {{");
        let _ = writeln!(out, "            let __sl = {slice_expr};");
        if tail.lb == 0 {
            let _ = writeln!(
                out,
                "            if __sl.len() > {} {{ return Err(CodecError::InvalidConstraint); }}",
                tail.ub
            );
            let _ = writeln!(
                out,
                "            __w = (__w << {}) | (__sl.len() as u64);",
                tail.len_bits
            );
        } else {
            let _ = writeln!(
                out,
                "            if __sl.len() < {} || __sl.len() > {} {{ return Err(CodecError::InvalidConstraint); }}",
                tail.lb, tail.ub
            );
            let _ = writeln!(
                out,
                "            __w = (__w << {}) | ((__sl.len() - {}) as u64);",
                tail.len_bits, tail.lb
            );
        }
        let reg_win_tail = if !tail.is_static_cap
            && ctx.rule() == CodegenRule::Uper
            && matches!(
                ctx.decisions().seq_of_decision(ctx.ir(), tail.concrete_tid),
                SeqOfDecision::Standard
            )
            && let Some(LogicalType::SeqOf(so)) = ctx.model().logical_type(tail.concrete_tid)
            && so.elem_storage == EdgeStorage::Inline
            && let Some(sp) = ctx
                .decisions()
                .decision(so.elem_concrete)
                .and_then(|d| d.struct_plan())
        {
            if let Some(info) = sp.emit_reg_window_methods
                && plan.max_total_bits <= 63 - info.max_bits
            {
                Some((so.elem_concrete, Some(info.max_bits)))
            } else if sp.reg_window_container.is_some() {
                Some((so.elem_concrete, None))
            } else {
                None
            }
        } else {
            None
        };
        if let Some((elem_concrete, elem_max_opt)) = reg_win_tail {
            let elem_name = ctx.names().type_name(elem_concrete);
            if let Some(max_b) = elem_max_opt {
                if plan.dynamic_n {
                    let _ = writeln!(out, "            __n += {};", tail.len_bits);
                } else {
                    let _ = writeln!(
                        out,
                        "            let mut __n: u32 = {};",
                        plan.max_total_bits
                    );
                }
                let _ = writeln!(
                    out,
                    "            encode_reg_window_struct_slice_in_window::<_, {max_b}, _>(writer, predictor, __sl, &mut __w, &mut __n, {elem_name}::__encode_reg_window)?;"
                );
                let _ = writeln!(
                    out,
                    "            if __n != 0 {{ writer.write_bits(__w, __n)?; }}"
                );
            } else {
                let n_expr = if plan.dynamic_n {
                    let _ = writeln!(out, "            __n += {};", tail.len_bits);
                    "__n".to_owned()
                } else {
                    format!("{}", plan.max_total_bits)
                };
                let _ = writeln!(
                    out,
                    "            encode_reg_window_container_slice(writer, predictor, __sl, __w, {n_expr}, {elem_name}::__encode_in_window)?;"
                );
            }
        } else {
            if plan.dynamic_n {
                let _ = writeln!(out, "            __n += {};", tail.len_bits);
                let _ = writeln!(out, "            writer.write_bits(__w, __n)?;");
            } else {
                let _ = writeln!(
                    out,
                    "            writer.write_bits(__w, {})?;",
                    plan.max_total_bits
                );
            }
            let body_stmt = ctx.emit_encode_seq_of_body_slice_stmt(
                tail.concrete_tid,
                "__sl",
                "writer",
                "predictor",
            );
            let _ = writeln!(out, "            {body_stmt}");
        }
        let _ = writeln!(out, "        }}");
    } else if plan.dynamic_n {
        let _ = writeln!(out, "        writer.write_bits(__w, __n)?;");
    } else {
        let _ = writeln!(
            out,
            "        writer.write_bits(__w, {})?;",
            plan.max_total_bits
        );
    }
}

// ===========================================================================
// 2D: UPER Unrolled Decode Header + Mandatory Fixed-Width Prefix Bit-Fusion
// ===========================================================================

/// Formats an MSB-first bit-slice extraction from right-aligned `__pf` (`prefix_bits` wide)
/// without unnecessary outer parentheses.
fn extract_pf_expr(prefix_bits: u32, bit_off: u32, width: u32) -> String {
    let rshift = prefix_bits - bit_off - width;
    if bit_off == 0 {
        if rshift == 0 {
            "__pf".to_owned()
        } else {
            format!("__pf >> {rshift}")
        }
    } else {
        let mask = (1u64 << width) - 1;
        if rshift == 0 {
            format!("__pf & 0x{mask:x}u64")
        } else {
            format!("(__pf >> {rshift}) & 0x{mask:x}u64")
        }
    }
}

/// Emits the **2D** single-read fused decode header + mandatory prefix fields (plus optional
/// `ExtEnum` or `SeqOfLen` tail).
pub(super) fn emit_uper_decode_fused_prefix(
    out: &mut String,
    ctx: &impl SharedEmitHooks,
    s: &StructModel,
    segments: &[SeqRootSegment],
    field_names: &[String],
    opt_pos_map: &BTreeMap<usize, usize>,
    plan: &UperDecodePrefixPlan,
) {
    let pb = plan.prefix_bits;
    let opt_count = s.opt_root_count;

    // 1. Perform the single fused BitReader read.
    if let Some(DecodePrefixTail::ExtEnum { root_bits, .. }) = &plan.tail {
        let _ = writeln!(
            out,
            "        let (__pf, __ext_root) = reader.read_prefix_and_ext_zero_bits({pb}, {root_bits})?;"
        );
    } else {
        let _ = writeln!(out, "        let __pf: u64 = reader.read_bits({pb})?;");
    }

    // 2. Bind `has_extensions` and/or `preamble` from the top `hdr.bits()` of `__pf`.
    match plan.hdr {
        UperSeqHdrKind::None => {}
        UperSeqHdrKind::ExtOnly => {
            let expr = extract_pf_expr(pb, 0, 1);
            let _ = writeln!(out, "        let has_extensions = ({expr}) != 0;");
        }
        UperSeqHdrKind::PreambleOnly(hb) => {
            let expr = extract_pf_expr(pb, 0, hb);
            let _ = writeln!(out, "        let preamble: u64 = {expr};");
        }
        UperSeqHdrKind::Fused(hb) => {
            let expr = extract_pf_expr(pb, 0, hb);
            let _ = writeln!(out, "        let __hdr: u64 = {expr};");
            let _ = writeln!(
                out,
                "        let has_extensions = (__hdr >> {opt_count}) != 0;"
            );
            let _ = writeln!(out, "        let preamble: u64 = __hdr;");
        }
    }

    // 3. Extract and write every fixed-prefix item directly into `(*dst).{fname}`.
    for item in &plan.items {
        match *item {
            DecodePrefixItem::ZeroBitOpt { m_idx, kind } => {
                let fname = &field_names[m_idx];
                let pres = opt_pres_cond(opt_count, opt_pos_map, m_idx);
                emit_zero_bit_opt_write(out, "dst", fname, &pres, kind, "        ");
            }
            DecodePrefixItem::UnitVal { m_idx, kind } => {
                let fname = &field_names[m_idx];
                let expr = render_zero_bit_val(ctx, kind);
                let _ = writeln!(
                    out,
                    "        /* SAFETY: `dst` is aligned and writable for `Self`. */ unsafe {{ core::ptr::addr_of_mut!((*dst).{fname}).write({expr}); }}"
                );
            }
            DecodePrefixItem::FusedWindow { seg_idx, bit_off } => {
                let SeqRootSegment::FusedBitWindow(run) = &segments[seg_idx] else {
                    unreachable!();
                };
                let lshift = 64 - pb + bit_off;
                let _ = writeln!(out, "        let __win: u64 = __pf << {lshift};");
                for f in &run.fields {
                    let fname = &field_names[f.member_offset];
                    let _ = write!(
                        out,
                        "        /* SAFETY: `dst` is aligned and writable for `Self`. */ unsafe {{ core::ptr::addr_of_mut!((*dst).{fname}).write("
                    );
                    emit_fused_decode_value(out, ctx, f, 0, "        ");
                    let _ = writeln!(out, "); }}");
                }
            }
            DecodePrefixItem::Bool { m_idx, bit_off } => {
                let fname = &field_names[m_idx];
                let raw = extract_pf_expr(pb, bit_off, 1);
                let cond = if raw == "__pf" {
                    "__pf != 0".to_owned()
                } else {
                    format!("({raw}) != 0")
                };
                let _ = writeln!(
                    out,
                    "        /* SAFETY: `dst` is aligned and writable for `Self`. */ unsafe {{ core::ptr::addr_of_mut!((*dst).{fname}).write({cond}); }}"
                );
            }
            DecodePrefixItem::FixedBitString {
                m_idx,
                bit_off,
                bits,
            } => {
                let fname = &field_names[m_idx];
                let raw = extract_pf_expr(pb, bit_off, bits);
                let scalar = bit_string_scalar(bits);
                let cast = if raw == "__pf" {
                    format!("__pf as {scalar}")
                } else {
                    format!("({raw}) as {scalar}")
                };
                let _ = writeln!(
                    out,
                    "        /* SAFETY: `dst` is aligned and writable for `Self`. */ unsafe {{ core::ptr::addr_of_mut!((*dst).{fname}).write({cast}); }}"
                );
            }
            DecodePrefixItem::ConstrainedInt {
                m_idx,
                bit_off,
                lb,
                range,
                bits,
                scalar,
            } => {
                let fname = &field_names[m_idx];
                let raw = extract_pf_expr(pb, bit_off, bits);
                let scalar_str = scalar.as_str();
                let _ = writeln!(out, "        {{");
                let _ = writeln!(out, "            let __v = {raw};");
                if (range & (range - 1)) != 0 {
                    let _ = writeln!(
                        out,
                        "            if __v >= {range} {{ return Err(CodecError::InvalidConstraint); }}"
                    );
                }
                let _ = writeln!(
                    out,
                    "            let __val = (({lb}i64 as i128) + (__v as i128)) as {scalar_str};"
                );
                let _ = writeln!(
                    out,
                    "            /* SAFETY: `dst` is aligned and writable for `Self`. */ unsafe {{ core::ptr::addr_of_mut!((*dst).{fname}).write(__val); }}"
                );
                let _ = writeln!(out, "        }}");
            }
            DecodePrefixItem::NonExtEnum {
                m_idx,
                concrete_tid,
                bit_off,
                bits,
                root_count,
            } => {
                let fname = &field_names[m_idx];
                let raw = extract_pf_expr(pb, bit_off, bits);
                let ename = ctx.names().type_name(concrete_tid);
                let _ = writeln!(out, "        {{");
                let _ = writeln!(out, "            let __raw = {raw};");
                if root_count < (1usize << bits) {
                    let _ = writeln!(
                        out,
                        "            if __raw >= {root_count} {{ return Err(CodecError::InvalidEnumIndex); }}"
                    );
                }
                let _ = writeln!(
                    out,
                    "            /* SAFETY: `{ename}` is `#[repr(u8)]` with contiguous unit variants `0..{root_count}` (RFC 2195), and `__raw < {root_count}`. */ unsafe {{ core::ptr::addr_of_mut!((*dst).{fname}).cast::<u8>().write(__raw as u8); }}"
                );
                let _ = writeln!(out, "        }}");
            }
        }
    }

    // 4. Emit fused tail (ExtEnum or SeqOfLen) if present.
    match &plan.tail {
        Some(DecodePrefixTail::ExtEnum {
            m_idx,
            concrete_tid,
            root_count,
            fast_ext_enum,
            ..
        }) => {
            let fname = &field_names[*m_idx];
            let ename = ctx.names().type_name(*concrete_tid);
            if *fast_ext_enum {
                let _ = writeln!(out, "        match __ext_root {{");
                let _ = writeln!(out, "            Some(__r) if __r < {root_count} => {{");
                let _ = writeln!(
                    out,
                    "                /* SAFETY: `{ename}` is `#[repr(C, u16)]` with unit root variants `0..{root_count}` at byte offset 0 (RFC 2195). */ unsafe {{ core::ptr::addr_of_mut!((*dst).{fname}).cast::<u16>().write(__r as u16); }}"
                );
                let _ = writeln!(out, "            }}");
                let _ = writeln!(
                    out,
                    "            Some(_) => return Err(CodecError::InvalidEnumIndex),"
                );
                let _ = writeln!(out, "            None => {{");
                let _ = writeln!(
                    out,
                    "                let __v = {ename}::__decode_ext_cold(reader)?;"
                );
                let _ = writeln!(
                    out,
                    "                /* SAFETY: `dst` is aligned and writable for `Self`. */ unsafe {{ core::ptr::addr_of_mut!((*dst).{fname}).write(__v); }}"
                );
                let _ = writeln!(out, "            }}");
                let _ = writeln!(out, "        }}");
            } else {
                let variants = &ctx.names().enum_variants[concrete_tid];
                let _ = writeln!(out, "        {{");
                let _ = writeln!(out, "            let __v = match __ext_root {{");
                for (i, vname) in variants.iter().take(*root_count).enumerate() {
                    let _ = writeln!(out, "                Some({i}) => {ename}::{vname},");
                }
                let _ = writeln!(
                    out,
                    "                Some(_) => return Err(CodecError::InvalidEnumIndex),"
                );
                let _ = writeln!(
                    out,
                    "                None => {ename}::__decode_ext_cold(reader)?,"
                );
                let _ = writeln!(out, "            }};");
                let _ = writeln!(
                    out,
                    "            /* SAFETY: `dst` is aligned and writable for `Self`. */ unsafe {{ core::ptr::addr_of_mut!((*dst).{fname}).write(__v); }}"
                );
                let _ = writeln!(out, "        }}");
            }
        }
        Some(DecodePrefixTail::SeqOfLen {
            m_idx,
            concrete_tid,
            bit_off,
            lb,
            len_range,
            len_bits,
        }) => {
            let fname = &field_names[*m_idx];
            let raw = extract_pf_expr(pb, *bit_off, *len_bits);
            let _ = writeln!(out, "        {{");
            let _ = writeln!(out, "            let __raw_len = {raw};");
            if (len_range & (len_range - 1)) != 0 {
                let _ = writeln!(
                    out,
                    "            if __raw_len >= {len_range} {{ return Err(CodecError::InvalidConstraint); }}"
                );
            }
            let _ = writeln!(
                out,
                "            let __cnt = {lb}usize + (__raw_len as usize);"
            );
            let _ = writeln!(
                out,
                "            let __slot = unsafe {{ core::ptr::addr_of_mut!((*dst).{fname}) }};"
            );
            let body_stmt = ctx.emit_decode_seq_of_body_with_len_into_stmt(
                *concrete_tid,
                "__cnt",
                "__slot",
                "reader",
                "arena",
            );
            let _ = writeln!(out, "            {body_stmt}");
            let _ = writeln!(out, "        }}");
        }
        None => {}
    }
}
