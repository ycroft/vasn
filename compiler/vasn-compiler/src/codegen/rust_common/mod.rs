//! Shared Rust code generation helpers (identifier mangling, struct/enum definition emission,
//! runtime-pruned `.rodata` IR serialization, unified `SEQUENCE`/`CHOICE`/`ENUM`/`OpenType`
//! renderers, arena slice helpers, and sparse preamble helpers).

pub mod emit_seq;
pub mod emit_shared;
pub mod naming;
pub mod runtime_ir;
pub mod types_emit;

use std::fmt::Write as _;

use crate::codegen::decide::{CodecDecisions, ExecTier, SparsePreambleRun};
use crate::codegen::model::{DataModel, LogicalType};
use crate::codegen::profile::CodegenStats;

pub use emit_seq::emit_seq_codec;
pub use emit_shared::{
    SharedEmitHooks, emit_alias_root_helpers, emit_choice_codec, emit_decode_pdu_methods,
    emit_enum_codec, emit_fused_decode_value, emit_fused_field_decode, emit_fused_field_encode,
    emit_open_type_codec, emit_pdu_convenience_methods, fmt_opt_u32, fmt_seq_of_table_flags,
    open_type_key_expr,
};
pub use naming::{NameRegistry, to_pascal_case, to_snake_case};
pub use runtime_ir::{RuntimeIrTables, emit_runtime_ir_tables};
pub use types_emit::{emit_type_definitions, rust_type_expr};

/// Computes [`CodegenStats`] from Phase 1 [`DataModel`], Phase 2 [`CodecDecisions`], and
/// [`NameRegistry`].
pub fn compute_stats(
    model: &DataModel,
    decisions: &CodecDecisions,
    names: &NameRegistry,
) -> CodegenStats {
    let mut stats = CodegenStats::default();
    for (tid, ltype) in model.active_types() {
        if !ltype.is_nominal() {
            continue;
        }
        stats.emitted_types += 1;
        match decisions.tier_of(tid) {
            ExecTier::TableVm | ExecTier::FlatTable | ExecTier::ColdGen => {
                stats.table_count += 1;
            }
            ExecTier::Unrolled => {
                stats.unrolled_count += 1;
                if decisions.is_auto_unrolled(tid) {
                    stats.auto_unrolled_count += 1;
                }
                if decisions.is_hot(tid) {
                    stats.hot_unrolled_count += 1;
                }
            }
        }
        match ltype {
            LogicalType::Struct(_) | LogicalType::FlatIeContainer(_) => {
                stats.emitted_structs += 1;
            }
            LogicalType::Choice(_)
            | LogicalType::FlatChoiceExt(_)
            | LogicalType::FlatPduEnvelope(_) => {
                stats.emitted_choices += 1;
            }
            _ => {}
        }
    }
    stats.emitted_types += names.type_aliases.len();
    stats
}

/// Emits the zero-`Vec` arena slice decoding helper `__vasn_decode_slice` (allows nested
/// element decoders to allocate from the same `BumpArena` without double-borrowing `arena`).
pub fn emit_arena_slice_helper(out: &mut String) {
    let _ = writeln!(out, "#[allow(dead_code)]");
    let _ = writeln!(out, "#[inline]");
    let _ = writeln!(
        out,
        "fn __vasn_decode_slice<'a, T, F>(arena: &mut BumpArena<'a>, len: usize, mut decode_item: F) -> Result<&'a [T], CodecError>"
    );
    let _ = writeln!(out, "where");
    let _ = writeln!(
        out,
        "    F: FnMut(&mut BumpArena<'a>) -> Result<T, CodecError>,"
    );
    let _ = writeln!(out, "{{");
    let _ = writeln!(out, "    if len == 0 {{");
    let _ = writeln!(out, "        return Ok(&[]);");
    let _ = writeln!(out, "    }}");
    let _ = writeln!(out, "    let elem_size = core::mem::size_of::<T>();");
    let _ = writeln!(
        out,
        "    let total_size = len.checked_mul(elem_size).ok_or(CodecError::ArenaOom)?;"
    );
    let _ = writeln!(out, "    let align = core::mem::align_of::<T>();");
    let _ = writeln!(out, "    let raw = arena.alloc_raw(total_size, align)?.cast::<T>();");
    let _ = writeln!(out, "    for i in 0..len {{");
    let _ = writeln!(out, "        match decode_item(arena) {{");
    let _ = writeln!(out, "            Ok(v) => {{");
    let _ = writeln!(
        out,
        "                // SAFETY: `alloc_raw` reserved `len` aligned slots for `T` strictly before subsequent `decode_item` bumps."
    );
    let _ = writeln!(out, "                unsafe {{ raw.add(i).write(v); }}");
    let _ = writeln!(out, "            }}");
    let _ = writeln!(out, "            Err(e) => {{");
    let _ = writeln!(
        out,
        "                // SAFETY: Elements `0..i` were initialized above; drop them before returning `Err`."
    );
    let _ = writeln!(
        out,
        "                unsafe {{ for j in 0..i {{ core::ptr::drop_in_place(raw.add(j)); }} }}"
    );
    let _ = writeln!(out, "                return Err(e);");
    let _ = writeln!(out, "            }}");
    let _ = writeln!(out, "        }}");
    let _ = writeln!(out, "    }}");
    let _ = writeln!(
        out,
        "    // SAFETY: All `len` elements at `raw` are initialized and valid for lifetime `'a`."
    );
    let _ = writeln!(out, "    Ok(unsafe {{ core::slice::from_raw_parts(raw, len) }})");
    let _ = writeln!(out, "}}\n");

    let _ = writeln!(out, "#[allow(dead_code)]");
    let _ = writeln!(out, "#[inline]");
    let _ = writeln!(
        out,
        "fn __vasn_decode_slice_into<'a, T, F>(arena: &mut BumpArena<'a>, len: usize, mut decode_slot: F) -> Result<&'a [T], CodecError>"
    );
    let _ = writeln!(out, "where");
    let _ = writeln!(
        out,
        "    F: FnMut(&mut BumpArena<'a>, *mut T) -> Result<(), CodecError>,"
    );
    let _ = writeln!(out, "{{");
    let _ = writeln!(out, "    if len == 0 {{");
    let _ = writeln!(out, "        return Ok(&[]);");
    let _ = writeln!(out, "    }}");
    let _ = writeln!(out, "    let elem_size = core::mem::size_of::<T>();");
    let _ = writeln!(
        out,
        "    let total_size = len.checked_mul(elem_size).ok_or(CodecError::ArenaOom)?;"
    );
    let _ = writeln!(out, "    let align = core::mem::align_of::<T>();");
    let _ = writeln!(
        out,
        "    let raw = if total_size == 0 {{ core::ptr::NonNull::<T>::dangling().as_ptr() }} else {{ arena.alloc_raw(total_size, align)?.cast::<T>() }};"
    );
    let _ = writeln!(out, "    for i in 0..len {{");
    let _ = writeln!(
        out,
        "        // SAFETY: `alloc_raw` reserved `len` aligned slots for `T` strictly before subsequent `decode_slot` bumps."
    );
    let _ = writeln!(out, "        let slot = unsafe {{ raw.add(i) }};");
    let _ = writeln!(out, "        if let Err(e) = decode_slot(arena, slot) {{");
    let _ = writeln!(
        out,
        "            // SAFETY: Elements `0..i` were initialized above; drop them before returning `Err`."
    );
    let _ = writeln!(
        out,
        "            unsafe {{ for j in 0..i {{ core::ptr::drop_in_place(raw.add(j)); }} }}"
    );
    let _ = writeln!(out, "            return Err(e);");
    let _ = writeln!(out, "        }}");
    let _ = writeln!(out, "    }}");
    let _ = writeln!(
        out,
        "    // SAFETY: All `len` elements at `raw` were initialized in-place and are valid for lifetime `'a`."
    );
    let _ = writeln!(out, "    Ok(unsafe {{ core::slice::from_raw_parts(raw, len) }})");
    let _ = writeln!(out, "}}\n");
}

/// Computes the MSB-aligned `u64` bitmask expression for a [`SparsePreambleRun`] when
/// `opt_count <= 64`, masking off any fused extension bit when `member_count < 64`.
pub fn sparse_preamble_u64_rem_expr(opt_count: usize, srun: &SparsePreambleRun) -> String {
    let shift = opt_count - (srun.opt_bit_start + srun.member_count);
    let shifted = if shift == 0 {
        "preamble".to_owned()
    } else {
        format!("(preamble >> {shift})")
    };
    let masked = if srun.member_count == 64 {
        shifted
    } else {
        let mask = (1u64 << srun.member_count) - 1;
        format!("({shifted} & 0x{mask:x}u64)")
    };
    let align_shift = 64 - srun.member_count;
    if align_shift == 0 {
        masked
    } else {
        format!("{masked} << {align_shift}")
    }
}

/// Emits packed byte-array preamble construction, bulk `BitWriter::write_unaligned_bytes`, and
/// `vasn_simd::ops::preamble::extract_set_indices` for `opt_count > 64` when sparse runs exist.
pub fn emit_wide_preamble_encode_and_scan(
    out: &mut String,
    opt_root_indices: &[usize],
    field_names: &[String],
) {
    let opt_count = opt_root_indices.len();
    let byte_len = opt_count.div_ceil(8);
    let full = opt_count >> 3;
    let rem = opt_count & 7;
    let _ = writeln!(out, "        let mut preamble = [0u8; {byte_len}];");
    for byte_idx in 0..byte_len {
        let bit_start = byte_idx * 8;
        let bit_end = (bit_start + 8).min(opt_count);
        let mut terms = Vec::with_capacity(bit_end - bit_start);
        for (k, &m_idx) in opt_root_indices[bit_start..bit_end].iter().enumerate() {
            let fname = &field_names[m_idx];
            let sh = 7 - k;
            if sh == 0 {
                terms.push(format!("(self.{fname}.is_some() as u8)"));
            } else {
                terms.push(format!("((self.{fname}.is_some() as u8) << {sh})"));
            }
        }
        let _ = writeln!(out, "        preamble[{byte_idx}] = {};", terms.join(" | "));
    }
    if full > 0 {
        let _ = writeln!(
            out,
            "        writer.write_unaligned_bytes(&preamble[..{full}])?;"
        );
    }
    if rem > 0 {
        let _ = writeln!(
            out,
            "        writer.write_bits((preamble[{full}] >> {}) as u64, {rem})?;",
            8 - rem
        );
    }
    let _ = writeln!(out, "        let mut __present_idx = [0u16; {opt_count}];");
    let _ = writeln!(
        out,
        "        let __present_len = vasn_simd::ops::preamble::extract_set_indices(&preamble, {opt_count}, &mut __present_idx);"
    );
}
