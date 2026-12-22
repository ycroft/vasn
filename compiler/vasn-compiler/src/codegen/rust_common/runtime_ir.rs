//! Runtime-pruned static `.rodata` `vasn-ir` slice serialization (`SCHEMA_IR`).

use std::fmt::Write as _;

use vasn_ir::{
    AlphabetEntry, AperTypeDesc, IR_SCHEMA_VERSION, UperTypeDesc, WideRangeEntry,
};

use crate::codegen::profile::CodegenRule;

/// Minimal runtime-pruned `.rodata` IR slice bundle emitted into generated APER/UPER modules.
///
/// Only tables actually read at runtime by `vasn_codec_{aper,uper}::table` or generated
/// custom-alphabet string codecs are populated:
/// - `aper_types` (APER only, alias-resolved & deduplicated for Table-engine schemas)
/// - `uper_types` (UPER only, alias-resolved & deduplicated for Table-engine leaf fields)
/// - `wide_ranges` (only wide integer bounds referenced by surviving `aper_types` / `uper_types`)
/// - `alphabets` / `alphabet_chars` (custom permitted alphabets referenced at runtime)
///
/// Dead interpreter/metadata tables (`members`, `ext_groups`, `enum_values`, `ioc`, `root_types`)
/// are omitted completely (`&[]` / `IocTables::empty()`).
#[derive(Clone, Debug, Default)]
pub struct RuntimeIrTables {
    /// Surviving APER type descriptors referenced by `APER_TABLE_SCHEMA` at runtime.
    pub aper_types: Vec<AperTypeDesc>,
    /// Surviving UPER type descriptors referenced by `UPER_TABLE_SCHEMA` at runtime.
    pub uper_types: Vec<UperTypeDesc>,
    /// Surviving wide integer range entries referenced by surviving `aper_types`/`uper_types`.
    pub wide_ranges: Vec<WideRangeEntry>,
    /// Custom permitted alphabets referenced at runtime (table engine or unrolled strings).
    pub alphabets: Vec<AlphabetEntry>,
    /// Canonical codepoints referenced by [`Self::alphabets`].
    pub alphabet_chars: Vec<u32>,
}

/// Emits minimal runtime-pruned static `.rodata` slices and
/// `pub static SCHEMA_IR: IrTables<'static>` containing ONLY tables read at runtime.
///
/// Dead tables (`IR_MEMBERS`, `IR_EXT_GROUPS`, `IR_ENUM_VALUES`, `IR_IOC_*`, `IR_ROOT_TYPES`,
/// and any unreferenced `IR_*_TYPES` / `IR_WIDE_RANGES` / `IR_ALPHABETS`) are omitted (`&[]` /
/// `IocTables::empty()`).
pub fn emit_runtime_ir_tables(
    out: &mut String,
    rule: CodegenRule,
    runtime_ir: &RuntimeIrTables,
) {
    let _ = writeln!(
        out,
        "// ==========================================================================="
    );
    let _ = writeln!(
        out,
        "// Runtime-Pruned Static .rodata vasn-ir Tables ({})",
        match rule {
            CodegenRule::Aper => "APER-only",
            CodegenRule::Uper => "UPER-only",
        }
    );
    let _ = writeln!(
        out,
        "// ===========================================================================\n"
    );

    let aper_ref = if !runtime_ir.aper_types.is_empty() {
        let _ = writeln!(
            out,
            "static IR_APER_TYPES: [vasn_ir::AperTypeDesc; {}] = [",
            runtime_ir.aper_types.len()
        );
        for d in &runtime_ir.aper_types {
            let _ = writeln!(
                out,
                "    vasn_ir::AperTypeDesc {{ lb_or_aux: {}, payload_start: {}, range_or_ub: {}, fixed_bit_width: {}, static_cap: {}, payload_count: {}, ext_count: {}, kind: {}, flags: {}, aper_regime: {}, bit_width: {}, emit_mode: {}, simd_op_hint: {}, storage_repr: {}, preamble_bits: {} }},",
                d.lb_or_aux,
                d.payload_start,
                d.range_or_ub,
                d.fixed_bit_width,
                d.static_cap,
                d.payload_count,
                d.ext_count,
                d.kind,
                d.flags,
                d.aper_regime,
                d.bit_width,
                d.emit_mode,
                d.simd_op_hint,
                d.storage_repr,
                d.preamble_bits,
            );
        }
        let _ = writeln!(out, "];\n");
        "&IR_APER_TYPES"
    } else {
        "&[]"
    };

    let uper_ref = if !runtime_ir.uper_types.is_empty() {
        let _ = writeln!(
            out,
            "static IR_UPER_TYPES: [vasn_ir::UperTypeDesc; {}] = [",
            runtime_ir.uper_types.len()
        );
        for d in &runtime_ir.uper_types {
            let _ = writeln!(
                out,
                "    vasn_ir::UperTypeDesc {{ lb_or_aux: {}, payload_start: {}, range_or_ub: {}, fixed_bit_width: {}, static_cap: {}, payload_count: {}, ext_count: {}, kind: {}, flags: {}, uper_regime: {}, bit_width: {}, emit_mode: {}, simd_op_hint: {}, storage_repr: {}, preamble_bits: {} }},",
                d.lb_or_aux,
                d.payload_start,
                d.range_or_ub,
                d.fixed_bit_width,
                d.static_cap,
                d.payload_count,
                d.ext_count,
                d.kind,
                d.flags,
                d.uper_regime,
                d.bit_width,
                d.emit_mode,
                d.simd_op_hint,
                d.storage_repr,
                d.preamble_bits,
            );
        }
        let _ = writeln!(out, "];\n");
        "&IR_UPER_TYPES"
    } else {
        "&[]"
    };

    let wide_ref = if !runtime_ir.wide_ranges.is_empty() {
        let _ = writeln!(
            out,
            "static IR_WIDE_RANGES: [vasn_ir::WideRangeEntry; {}] = [",
            runtime_ir.wide_ranges.len()
        );
        for w in &runtime_ir.wide_ranges {
            let _ = writeln!(
                out,
                "    vasn_ir::WideRangeEntry {{ lb: {}, ub: {} }},",
                w.lb, w.ub,
            );
        }
        let _ = writeln!(out, "];\n");
        "&IR_WIDE_RANGES"
    } else {
        "&[]"
    };

    let alpha_ref = if !runtime_ir.alphabets.is_empty() {
        let _ = writeln!(
            out,
            "static IR_ALPHABETS: [vasn_ir::AlphabetEntry; {}] = [",
            runtime_ir.alphabets.len()
        );
        for a in &runtime_ir.alphabets {
            let _ = writeln!(
                out,
                "    vasn_ir::AlphabetEntry {{ chars_start: {}, char_count: {}, aper_bits: {}, uper_bits: {}, compacted: {}, _pad: 0, max_code: {} }},",
                a.chars_start, a.char_count, a.aper_bits, a.uper_bits, a.compacted, a.max_code,
            );
        }
        let _ = writeln!(out, "];\n");
        "&IR_ALPHABETS"
    } else {
        "&[]"
    };

    let alpha_chars_ref = if !runtime_ir.alphabet_chars.is_empty() {
        let _ = write!(
            out,
            "static IR_ALPHABET_CHARS: [u32; {}] = [",
            runtime_ir.alphabet_chars.len()
        );
        for (i, &c) in runtime_ir.alphabet_chars.iter().enumerate() {
            if i > 0 {
                out.push_str(", ");
            }
            let _ = write!(out, "{c}");
        }
        let _ = writeln!(out, "];\n");
        "&IR_ALPHABET_CHARS"
    } else {
        "&[]"
    };

    let _ = writeln!(
        out,
        "pub static SCHEMA_IR: vasn_ir::IrTables<'static> = vasn_ir::IrTables {{"
    );
    let _ = writeln!(out, "    schema_version: {IR_SCHEMA_VERSION},");
    let _ = writeln!(out, "    aper_types: {aper_ref},");
    let _ = writeln!(out, "    uper_types: {uper_ref},");
    let _ = writeln!(out, "    members: &[],");
    let _ = writeln!(out, "    ext_groups: &[],");
    let _ = writeln!(out, "    enum_values: &[],");
    let _ = writeln!(out, "    wide_ranges: {wide_ref},");
    let _ = writeln!(out, "    alphabets: {alpha_ref},");
    let _ = writeln!(out, "    alphabet_chars: {alpha_chars_ref},");
    let _ = writeln!(out, "    ioc: vasn_ir::IocTables::empty(),");
    let _ = writeln!(out, "    root_types: &[],");
    let _ = writeln!(out, "    debug: None,");
    let _ = writeln!(out, "}};\n");
}
