//! Verbatim-shared compile-time Rust code emitters reused by both `rust_aper` and `rust_uper`.
//!
//! Strictly a compile-time formatting deduplication inside `vasn-compiler`: generated APER and
//! UPER `.rs` artifacts and production runtime crates remain 100% physically isolated with zero
//! cross-rule branches.

use std::fmt::Write as _;

use vasn_ir::{TypeId, TypeKind};

use crate::codegen::decide::{ChoicePlan, CodecDecisions, FusedBitField, FusedBitKind};
use crate::codegen::ir_view::{RuleIrView, bit_string_scalar, non_ext_enum_repr_bits};
use crate::codegen::lower::LoweredCodec;
use crate::codegen::model::{ChoiceModel, DataModel, EdgeStorage, FieldModel, LogicalType};
use crate::codegen::profile::CodegenRule;
use crate::codegen::rust_common::{NameRegistry, rust_type_expr, to_snake_case};

/// Rule-specific emission hooks supplied by `AperEmitter` and `UperEmitter` to shared Phase 4
/// formatting helpers.
pub trait SharedEmitHooks {
    /// Returns the bound encoding rule (`Aper` or `Uper`).
    fn rule(&self) -> CodegenRule;
    /// Returns the rule-scoped read-only IR view.
    fn ir(&self) -> &RuleIrView<'_>;
    /// Returns the frozen Phase 1 data model.
    fn model(&self) -> &DataModel;
    /// Returns the verified Phase 2 codec decisions.
    fn decisions(&self) -> &CodecDecisions;
    /// Returns the verified Phase 3 lowered representation.
    fn lowered(&self) -> &LoweredCodec;
    /// Returns the deterministic Rust identifier registry.
    fn names(&self) -> &NameRegistry;

    /// Emits an in-place decode statement initializing `dst_ptr: *mut TargetTy`.
    fn emit_decode_into_stmt(
        &self,
        tid: TypeId,
        boxed: bool,
        dst_ptr: &str,
        reader_expr: &str,
        arena_expr: &str,
    ) -> String;

    /// Emits an unboxed in-place decode statement initializing `dst_ptr: *mut TargetTy`.
    fn emit_decode_unboxed_into_stmt(
        &self,
        concrete_tid: TypeId,
        dst_ptr: &str,
        reader_expr: &str,
        arena_expr: &str,
    ) -> String;

    /// Emits a value-returning decode expression for `tid`.
    fn emit_decode_value_expr(
        &self,
        tid: TypeId,
        boxed: bool,
        reader_expr: &str,
        arena_expr: &str,
    ) -> String;

    /// Emits an encode statement for `val_expr` into `writer_expr`.
    fn emit_encode_value_stmt(
        &self,
        tid: TypeId,
        boxed: bool,
        val_expr: &str,
        writer_expr: &str,
        pred_expr: &str,
    ) -> String;

    /// Emits an in-place decode statement for a `SEQUENCE OF` body whose length determinant has
    /// already been decoded into `len_expr: usize` (UPER header+prefix bit-fusion helper).
    fn emit_decode_seq_of_body_with_len_into_stmt(
        &self,
        _concrete_tid: TypeId,
        _len_expr: &str,
        _dst_ptr: &str,
        _reader_expr: &str,
        _arena_expr: &str,
    ) -> String {
        String::new()
    }

    /// Emits an encode statement for the elements of a `SEQUENCE OF` slice `slice_expr` whose
    /// length determinant has already been validated and emitted (UPER bit-accumulator helper).
    fn emit_encode_seq_of_body_slice_stmt(
        &self,
        _concrete_tid: TypeId,
        _slice_expr: &str,
        _writer_expr: &str,
        _pred_expr: &str,
    ) -> String {
        String::new()
    }
}

/// Formats `SeqOfTableFlags` bitfield literal for generated APER/UPER Table `.rodata` descriptors.
pub fn fmt_seq_of_table_flags(flags: u8) -> String {
    let mut parts: Vec<&'static str> = Vec::new();
    if (flags & (1 << 0)) != 0 {
        parts.push("SeqOfTableFlags::EXTENSIBLE");
    }
    if (flags & (1 << 1)) != 0 {
        parts.push("SeqOfTableFlags::ELEM_RECURSIVE");
    }
    if (flags & (1 << 2)) != 0 {
        parts.push("SeqOfTableFlags::IS_CHOICE");
    }
    if (flags & (1 << 3)) != 0 {
        parts.push("SeqOfTableFlags::SINGLE_IE");
    }
    if parts.is_empty() {
        "SeqOfTableFlags::NONE".to_owned()
    } else {
        parts.join(" | ")
    }
}

/// Formats an optional `u32` constant literal (`Some(x)` / `None`).
pub fn fmt_opt_u32(v: Option<u32>) -> String {
    match v {
        Some(x) => format!("Some({x})"),
        None => "None".to_owned(),
    }
}

/// Returns the Rust integer discriminant type matching `#[repr(u8/u16/u32)]` emitted by
/// `types_emit::emit_enum_def` for a non-extensible `ENUMERATED`.
#[inline]
pub(super) const fn non_ext_enum_repr_ty(repr_bits: u8) -> &'static str {
    match repr_bits {
        8 => "u8",
        16 => "u16",
        _ => "u32",
    }
}

/// Emits `ENUMERATED` `decode` / `encode` (and optional `decode_pdu` / `encode_pdu`) methods.
pub fn emit_enum_codec(
    out: &mut String,
    ctx: &impl SharedEmitHooks,
    tid: TypeId,
    export_pub: bool,
) {
    let Some(LogicalType::Enum(e)) = ctx.model().logical_type(tid) else {
        return;
    };
    let Some(dec) = ctx.decisions().decision(tid) else {
        return;
    };
    let is_unit_enum = dec.enum_plan().is_some_and(|ep| ep.is_unit_enum);
    let rule = ctx.rule();
    let root_cnt_usize = usize::from(e.root_count);
    let ext_cnt_usize = usize::from(e.ext_count);
    let root_cnt = u32::from(e.root_count);
    let extensible = e.extensible;
    let name = ctx.names().type_name(tid);
    let variants = &ctx.names().enum_variants[&tid];
    let vis = if export_pub { "pub " } else { "" };
    let dec_inline_attr = dec.decode_inline.as_rust_attr();
    let enc_inline_attr = dec.encode_inline.as_rust_attr();

    if !export_pub {
        let _ = writeln!(out, "#[allow(dead_code)]");
    }
    let _ = writeln!(out, "impl {name} {{");
    if is_unit_enum {
        let vname = &variants[0];
        let _ = writeln!(out, "    {dec_inline_attr}");
        let _ = writeln!(
            out,
            "    {vis}fn decode<'a>(_reader: &mut BitReader<'a>, _arena: &mut BumpArena<'a>) -> Result<Self, CodecError> {{"
        );
        let _ = writeln!(out, "        Ok(Self::{vname})");
        let _ = writeln!(out, "    }}\n");
        let _ = writeln!(out, "    {enc_inline_attr}");
        let _ = writeln!(
            out,
            "    {vis}fn encode(&self, _writer: &mut BitWriter<'_>, _predictor: &mut OpenTypeLenPredictor) -> Result<(), CodecError> {{"
        );
        let _ = writeln!(out, "        Ok(())");
        let _ = writeln!(out, "    }}");
        let _ = writeln!(out, "}}\n");
        return;
    }
    let _ = writeln!(out, "    {dec_inline_attr}");
    let _ = writeln!(
        out,
        "    {vis}fn decode<'a>(reader: &mut BitReader<'a>, _arena: &mut BumpArena<'a>) -> Result<Self, CodecError> {{"
    );
    if e.fast_ext_enum {
        let _ = writeln!(
            out,
            "        match decode_enumerated(reader, {root_cnt}, true)? {{"
        );
        let _ = writeln!(out, "            EnumIndex::Root(__r) if __r < {root_cnt} => {{");
        let _ = writeln!(
            out,
            "                let mut __tmp = core::mem::MaybeUninit::<Self>::uninit();"
        );
        let _ = writeln!(
            out,
            "                // SAFETY: `Self` is `#[repr(C, u16)]` with unit root variants `0..{root_cnt}` at offset 0 (RFC 2195)."
        );
        let _ = writeln!(out, "                unsafe {{");
        let _ = writeln!(
            out,
            "                    __tmp.as_mut_ptr().cast::<u16>().write(__r as u16);"
        );
        let _ = writeln!(out, "                    Ok(__tmp.assume_init())");
        let _ = writeln!(out, "                }}");
        let _ = writeln!(out, "            }}");
        let _ = writeln!(
            out,
            "            EnumIndex::Extension(idx) => Ok(Self::UnknownExt(idx)),"
        );
        let _ = writeln!(out, "            _ => Err(CodecError::InvalidEnumIndex),");
        let _ = writeln!(out, "        }}");
    } else if !extensible && root_cnt >= 2 {
        let repr_ty = non_ext_enum_repr_ty(e.repr_bits);
        let _ = writeln!(
            out,
            "        const _: () = assert!(core::mem::size_of::<{name}>() == core::mem::size_of::<{repr_ty}>() && core::mem::align_of::<{name}>() == core::mem::align_of::<{repr_ty}>());"
        );
        let _ = writeln!(
            out,
            "        match decode_enumerated(reader, {root_cnt}, false)? {{"
        );
        let _ = writeln!(out, "            EnumIndex::Root(__r) if __r < {root_cnt} => {{");
        let _ = writeln!(
            out,
            "                let mut __tmp = core::mem::MaybeUninit::<Self>::uninit();"
        );
        let _ = writeln!(
            out,
            "                // SAFETY: `Self` is `#[repr({repr_ty})]` with contiguous unit variants `0..{root_cnt}` and `__r < {root_cnt}`."
        );
        let _ = writeln!(out, "                unsafe {{");
        let _ = writeln!(
            out,
            "                    __tmp.as_mut_ptr().cast::<{repr_ty}>().write(__r as {repr_ty});"
        );
        let _ = writeln!(out, "                    Ok(__tmp.assume_init())");
        let _ = writeln!(out, "                }}");
        let _ = writeln!(out, "            }}");
        let _ = writeln!(out, "            _ => Err(CodecError::InvalidEnumIndex),");
        let _ = writeln!(out, "        }}");
    } else {
        let _ = writeln!(
            out,
            "        match decode_enumerated(reader, {root_cnt}, {extensible})? {{"
        );
        for (i, vname) in variants.iter().take(root_cnt_usize).enumerate() {
            let _ = writeln!(out, "            EnumIndex::Root({i}) => Ok(Self::{vname}),");
        }
        if extensible {
            for (idx, vname) in variants
                .iter()
                .skip(root_cnt_usize)
                .take(ext_cnt_usize)
                .enumerate()
            {
                let _ = writeln!(
                    out,
                    "            EnumIndex::Extension({idx}) => Ok(Self::{vname}),"
                );
            }
            let _ = writeln!(
                out,
                "            EnumIndex::Extension(idx) => Ok(Self::UnknownExt(idx)),"
            );
        }
        let _ = writeln!(out, "            _ => Err(CodecError::InvalidEnumIndex),");
        let _ = writeln!(out, "        }}");
    }
    let _ = writeln!(out, "    }}\n");

    let _ = writeln!(out, "    {enc_inline_attr}");
    let _ = writeln!(
        out,
        "    {vis}fn encode(&self, writer: &mut BitWriter<'_>, _predictor: &mut OpenTypeLenPredictor) -> Result<(), CodecError> {{"
    );
    if !extensible {
        let _ = writeln!(out, "        let idx = EnumIndex::Root(*self as u32);");
    } else if e.fast_ext_enum {
        let _ = writeln!(out, "        let idx = match *self {{");
        let _ = writeln!(out, "            Self::UnknownExt(e) => EnumIndex::Extension(e),");
        let _ = writeln!(out, "            _ => {{");
        let _ = writeln!(
            out,
            "                // SAFETY: `Self` is `#[repr(C, u16)]` with unit root variants `0..{root_cnt}` at offset 0."
        );
        let _ = writeln!(
            out,
            "                let __tag = unsafe {{ *(self as *const Self as *const u16) }};"
        );
        let _ = writeln!(out, "                EnumIndex::Root(__tag as u32)");
        let _ = writeln!(out, "            }}");
        let _ = writeln!(out, "        }};");
    } else {
        let _ = writeln!(out, "        let idx = match *self {{");
        for (i, vname) in variants.iter().take(root_cnt_usize).enumerate() {
            let _ = writeln!(out, "            Self::{vname} => EnumIndex::Root({i}),");
        }
        for (idx, vname) in variants
            .iter()
            .skip(root_cnt_usize)
            .take(ext_cnt_usize)
            .enumerate()
        {
            let _ = writeln!(
                out,
                "            Self::{vname} => EnumIndex::Extension({idx}),"
            );
        }
        let _ = writeln!(
            out,
            "            Self::UnknownExt(e) => EnumIndex::Extension(e),"
        );
        let _ = writeln!(out, "        }};");
    }
    match rule {
        CodegenRule::Aper => {
            let _ = writeln!(
                out,
                "        encode_enumerated(writer, idx, {root_cnt}, {extensible})"
            );
        }
        CodegenRule::Uper => {
            let _ = writeln!(
                out,
                "        encode_enumerated(writer, {root_cnt}, {extensible}, idx)"
            );
        }
    }
    let _ = writeln!(out, "    }}");
    if extensible && rule == CodegenRule::Uper {
        let _ = writeln!(out, "\n    #[allow(dead_code)]");
        let _ = writeln!(out, "    #[inline(always)]");
        if e.fast_ext_enum {
            let _ = writeln!(out, "    fn __root_index(self) -> Option<u32> {{");
            let _ = writeln!(
                out,
                "        // SAFETY: `Self` is `#[repr(C, u16)]` with unit root variants `0..{root_cnt}` and `UnknownExt(u32) = {root_cnt}` at offset 0."
            );
            let _ = writeln!(
                out,
                "        let __tag = unsafe {{ *(&self as *const Self as *const u16) }};"
            );
            let _ = writeln!(
                out,
                "        if __tag < {root_cnt}u16 {{ Some(__tag as u32) }} else {{ None }}"
            );
            let _ = writeln!(out, "    }}");
        } else {
            let _ = writeln!(out, "    const fn __root_index(self) -> Option<u32> {{");
            let _ = writeln!(out, "        match self {{");
            for (i, vname) in variants.iter().take(root_cnt_usize).enumerate() {
                let _ = writeln!(out, "            Self::{vname} => Some({i}),");
            }
            let _ = writeln!(out, "            _ => None,");
            let _ = writeln!(out, "        }}");
            let _ = writeln!(out, "    }}");
        }

        let _ = writeln!(out, "\n    #[allow(dead_code)]");
        let _ = writeln!(out, "    #[cold]");
        let _ = writeln!(out, "    #[inline(never)]");
        let _ = writeln!(
            out,
            "    fn __decode_ext_cold(reader: &mut BitReader<'_>) -> Result<Self, CodecError> {{"
        );
        let _ = writeln!(
            out,
            "        let idx = u32::try_from(decode_normally_small_nonneg_int(reader)?).map_err(|_| CodecError::InvalidEnumIndex)?;"
        );
        if ext_cnt_usize == 0 {
            let _ = writeln!(out, "        Ok(Self::UnknownExt(idx))");
        } else {
            let _ = writeln!(out, "        Ok(match idx {{");
            for (idx, vname) in variants
                .iter()
                .skip(root_cnt_usize)
                .take(ext_cnt_usize)
                .enumerate()
            {
                let _ = writeln!(out, "            {idx} => Self::{vname},");
            }
            let _ = writeln!(out, "            idx => Self::UnknownExt(idx),");
            let _ = writeln!(out, "        }})");
        }
        let _ = writeln!(out, "    }}");
    }
    if export_pub {
        emit_pdu_convenience_methods(out, false, false, rule);
    }
    let _ = writeln!(out, "}}\n");
}

/// Emits a fused `FixedBitWindow` field binding (`let <fname> = <extracted>;`).
pub fn emit_fused_field_decode(
    out: &mut String,
    ctx: &impl SharedEmitHooks,
    fname: &str,
    field: &FusedBitField,
    base_offset: u32,
) {
    let _ = write!(out, "        let {fname} = ");
    emit_fused_decode_value(out, ctx, field, base_offset, "        ");
    let _ = writeln!(out, ";");
}

/// Emits an inline expression extracting a scalar or recursively flattened `NestedSeq` from `__win`.
pub fn emit_fused_decode_value(
    out: &mut String,
    ctx: &impl SharedEmitHooks,
    field: &FusedBitField,
    base_offset: u32,
    indent: &str,
) {
    let abs_offset = base_offset + field.bit_offset;
    match &field.kind {
        FusedBitKind::Scalar { concrete_tid } => {
            let Some((kind, lb, range_raw, payload_count)) = ctx.ir().scalar_meta(*concrete_tid)
            else {
                let _ = write!(out, "()");
                return;
            };
            let width = field.width;
            let raw_expr = format!(
                "vasn_simd::ops::bit_window::extract_field(__win, {abs_offset}, {width})"
            );
            match kind {
                TypeKind::Boolean => {
                    let _ = write!(out, "{raw_expr} != 0");
                }
                TypeKind::BitString => {
                    let scalar = bit_string_scalar(width);
                    let _ = write!(out, "{raw_expr} as {scalar}");
                }
                TypeKind::Integer => {
                    let range = range_raw as u64;
                    let scalar = ctx.ir().int_scalar_for(*concrete_tid).as_str();
                    let _ = writeln!(out, "{{");
                    let _ = writeln!(out, "{indent}    let __v = {raw_expr};");
                    if (range & (range - 1)) != 0 {
                        let _ = writeln!(
                            out,
                            "{indent}    if __v >= {range} {{ return Err(CodecError::InvalidConstraint); }}"
                        );
                    }
                    let _ = writeln!(
                        out,
                        "{indent}    (({lb}i64 as i128) + (__v as i128)) as {scalar}"
                    );
                    let _ = write!(out, "{indent}}}");
                }
                TypeKind::Enumerated => {
                    let ename = ctx.names().type_name(*concrete_tid);
                    let root_cnt = usize::from(payload_count);
                    let repr_ty = non_ext_enum_repr_ty(non_ext_enum_repr_bits(root_cnt));
                    let _ = writeln!(out, "{{");
                    let _ = writeln!(
                        out,
                        "{indent}    const _: () = assert!(core::mem::size_of::<{ename}>() == core::mem::size_of::<{repr_ty}>() && core::mem::align_of::<{ename}>() == core::mem::align_of::<{repr_ty}>());"
                    );
                    let _ = writeln!(out, "{indent}    let __r = {raw_expr};");
                    let _ = writeln!(
                        out,
                        "{indent}    if __r >= {root_cnt} {{ return Err(CodecError::InvalidEnumIndex); }}"
                    );
                    let _ = writeln!(
                        out,
                        "{indent}    let mut __tmp = core::mem::MaybeUninit::<{ename}>::uninit();"
                    );
                    let _ = writeln!(
                        out,
                        "{indent}    // SAFETY: `{ename}` is `#[repr({repr_ty})]` with contiguous unit variants `0..{root_cnt}` and `__r < {root_cnt}`."
                    );
                    let _ = writeln!(
                        out,
                        "{indent}    unsafe {{ __tmp.as_mut_ptr().cast::<{repr_ty}>().write(__r as {repr_ty}); __tmp.assume_init() }}"
                    );
                    let _ = write!(out, "{indent}}}");
                }
                _ => {
                    let _ = write!(out, "()");
                }
            }
        }
        FusedBitKind::NestedSeq { seq_tid, children } => {
            let sname = ctx.names().type_name(*seq_tid);
            let child_fields = &ctx.names().field_names[seq_tid];
            let next_indent = format!("{indent}    ");
            let _ = writeln!(out, "{sname} {{");
            for child in children {
                let sub_fname = &child_fields[child.member_offset];
                let _ = write!(out, "{next_indent}{sub_fname}: ");
                emit_fused_decode_value(out, ctx, child, abs_offset, &next_indent);
                let _ = writeln!(out, ",");
            }
            let _ = write!(out, "{indent}}}");
        }
    }
}

/// Emits statements packing a scalar or recursively flattened `NestedSeq` field into `__win`.
pub fn emit_fused_field_encode(
    out: &mut String,
    ctx: &impl SharedEmitHooks,
    val_expr: &str,
    field: &FusedBitField,
    base_offset: u32,
) {
    let abs_offset = base_offset + field.bit_offset;
    match &field.kind {
        FusedBitKind::Scalar { concrete_tid } => {
            let Some((kind, lb, range_raw, _)) = ctx.ir().scalar_meta(*concrete_tid) else {
                return;
            };
            let width = field.width;
            match kind {
                TypeKind::Boolean | TypeKind::BitString => {
                    let _ = writeln!(
                        out,
                        "        __win = vasn_simd::ops::bit_window::pack_field(__win, {val_expr} as u64, {abs_offset}, {width});"
                    );
                }
                TypeKind::Integer => {
                    let range = range_raw as u64;
                    let _ = writeln!(out, "        {{");
                    let _ = writeln!(out, "            let __v = {val_expr} as i64;");
                    let _ = writeln!(
                        out,
                        "            if __v < {lb} {{ return Err(CodecError::InvalidConstraint); }}"
                    );
                    let _ = writeln!(
                        out,
                        "            let __off = (__v as u64).wrapping_sub({lb}i64 as u64);"
                    );
                    let _ = writeln!(
                        out,
                        "            if __off >= {range} {{ return Err(CodecError::InvalidConstraint); }}"
                    );
                    let _ = writeln!(
                        out,
                        "            __win = vasn_simd::ops::bit_window::pack_field(__win, __off, {abs_offset}, {width});"
                    );
                    let _ = writeln!(out, "        }}");
                }
                TypeKind::Enumerated => {
                    let _ = writeln!(
                        out,
                        "        __win = vasn_simd::ops::bit_window::pack_field(__win, ({val_expr} as u32) as u64, {abs_offset}, {width});"
                    );
                }
                _ => {}
            }
        }
        FusedBitKind::NestedSeq { seq_tid, children } => {
            let child_fields = &ctx.names().field_names[seq_tid];
            for child in children {
                let sub_fname = &child_fields[child.member_offset];
                let sub_expr = format!("{val_expr}.{sub_fname}");
                emit_fused_field_encode(out, ctx, &sub_expr, child, abs_offset);
            }
        }
    }
}

/// Emits the Rust expression extracting an `OpenType` dispatch key (`i64`) from a sibling field.
pub fn open_type_key_expr(
    ir: &RuleIrView<'_>,
    key_fname: &str,
    key_field: &FieldModel,
    on_self: bool,
) -> String {
    let kind = ir.type_kind(key_field.concrete_tid);
    let read_field = if on_self {
        format!("self.{key_fname}")
    } else {
        // SAFETY: `key_fname` precedes the open-type field and has already been initialized at `dst`.
        format!("unsafe {{ core::ptr::addr_of!((*dst).{key_fname}).read() }}")
    };
    if key_field.has_preamble_bit {
        let extract = format!("({read_field}).get().ok_or(CodecError::InvalidConstraint)?");
        match kind {
            Some(TypeKind::Enumerated) => format!("({extract}).asn_value()"),
            _ => format!("({extract}) as i64"),
        }
    } else {
        match kind {
            Some(TypeKind::Enumerated) => format!("({read_field}).asn_value()"),
            _ => format!("({read_field}) as i64"),
        }
    }
}

/// Emits `pub fn decode_pdu` for an exported top-level PDU type.
pub fn emit_decode_pdu_methods(out: &mut String, has_lt: bool, has_decode_into: bool) {
    let dec_pdu_sig = if has_lt {
        "pub fn decode_pdu(bytes: &'a [u8], arena: &mut BumpArena<'a>) -> Result<&'a mut Self, CodecError>"
    } else {
        "pub fn decode_pdu<'a>(bytes: &'a [u8], arena: &mut BumpArena<'a>) -> Result<&'a mut Self, CodecError>"
    };

    let _ = writeln!(out, "\n    #[inline]");
    let _ = writeln!(out, "    {dec_pdu_sig} {{");
    let _ = writeln!(out, "        let mut reader = BitReader::new(bytes);");
    if has_decode_into {
        let _ = writeln!(out, "        let __ptr = arena.alloc_uninit_ptr::<Self>()?;");
        let _ = writeln!(
            out,
            "        // SAFETY: `__ptr` is aligned and writable for `Self` in `arena` for `'a`; `__decode_into` initializes it on `Ok(())`."
        );
        let _ = writeln!(out, "        unsafe {{");
        let _ = writeln!(
            out,
            "            Self::__decode_into(&mut reader, arena, __ptr)?;"
        );
        let _ = writeln!(out, "            Ok(&mut *__ptr)");
        let _ = writeln!(out, "        }}");
    } else {
        let _ = writeln!(out, "        let __v = Self::decode(&mut reader, arena)?;");
        let _ = writeln!(out, "        arena.alloc_one(__v)");
    }
    let _ = writeln!(out, "    }}");
}

/// Emits `pub fn decode_pdu` + `pub fn encode_pdu` convenience methods for an exported PDU type.
pub fn emit_pdu_convenience_methods(
    out: &mut String,
    has_lt: bool,
    has_decode_into: bool,
    rule: CodegenRule,
) {
    emit_decode_pdu_methods(out, has_lt, has_decode_into);
    let finish_fn = match rule {
        CodegenRule::Aper => "finish_aper_pdu",
        CodegenRule::Uper => "finish_uper_pdu",
    };
    let _ = writeln!(out, "\n    #[inline]");
    let _ = writeln!(
        out,
        "    pub fn encode_pdu<'b>(&self, buf: &'b mut [u8], predictor: &mut OpenTypeLenPredictor) -> Result<&'b [u8], CodecError> {{"
    );
    let _ = writeln!(out, "        let mut writer = BitWriter::new(buf);");
    let _ = writeln!(out, "        self.encode(&mut writer, predictor)?;");
    let _ = writeln!(out, "        {finish_fn}(&mut writer)");
    let _ = writeln!(out, "    }}");
}

/// Emits top-level `decode_<alias>` / `encode_<alias>` helpers for exported `SEQUENCE OF`/`SET OF`
/// type aliases.
pub fn emit_alias_root_helpers(out: &mut String, ctx: &impl SharedEmitHooks) {
    let ir = ctx.ir();
    let model = ctx.model();
    let decisions = ctx.decisions();
    let names = ctx.names();
    for &tid in &names.type_aliases {
        if !decisions.is_api_exported(tid) || model.is_flat_suppressed(tid) {
            continue;
        }
        let concrete = ir.resolve_alias(tid);
        if !matches!(model.logical_type(concrete), Some(LogicalType::SeqOf(_))) {
            continue;
        }
        let alias_name = names.type_name(tid);
        let fn_stem = to_snake_case(alias_name);
        let ty_a = if model.has_lifetime(tid) {
            format!("{alias_name}<'a>")
        } else {
            alias_name.to_owned()
        };
        let ty_elided = if model.has_lifetime(tid) {
            format!("{alias_name}<'_>")
        } else {
            alias_name.to_owned()
        };
        let dec_expr = ctx.emit_decode_value_expr(concrete, false, "reader", "arena");
        let enc_stmt = ctx.emit_encode_value_stmt(concrete, false, "val", "writer", "predictor");
        let _ = writeln!(
            out,
            "pub fn decode_{fn_stem}<'a>(reader: &mut BitReader<'a>, arena: &mut BumpArena<'a>) -> Result<{ty_a}, CodecError> {{"
        );
        let _ = writeln!(out, "    let _ = (&reader, &arena);");
        let _ = writeln!(out, "    Ok({dec_expr})");
        let _ = writeln!(out, "}}\n");
        let _ = writeln!(
            out,
            "pub fn encode_{fn_stem}(val: &{ty_elided}, writer: &mut BitWriter<'_>, predictor: &mut OpenTypeLenPredictor) -> Result<(), CodecError> {{"
        );
        let _ = writeln!(out, "    let _ = (&writer, &predictor);");
        let _ = writeln!(out, "    {enc_stmt}");
        let _ = writeln!(out, "    Ok(())");
        let _ = writeln!(out, "}}\n");
    }
}

/// Emits an IOC-dispatched `OpenType` enum codec (`__decode_with_key_into` + `encode_with_key`).
pub fn emit_open_type_codec(out: &mut String, ctx: &impl SharedEmitHooks, tid: TypeId) {
    let ir = ctx.ir();
    let model = ctx.model();
    let names = ctx.names();
    let rule = ctx.rule();
    let Some(LogicalType::KeyedOpenType(ot)) = model.logical_type(tid) else {
        return;
    };
    let Some(dec) = ctx.decisions().decision(tid) else {
        return;
    };
    let Some(ot_plan) = dec.open_type_plan() else {
        return;
    };
    let name = names.type_name(tid);
    let has_lt = model.has_lifetime(tid);
    let variants = &names.open_type_variants[&tid];
    let dec_inline_attr = dec.decode_inline.as_rust_attr();
    let enc_inline_attr = dec.encode_inline.as_rust_attr();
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
    let repr_c_u16 = variants.len() < usize::from(u16::MAX);
    let extensible = ot.extensible;

    let _ = writeln!(out, "{impl_hdr} {{");
    let _ = writeln!(out, "    #[allow(dead_code)]");
    let _ = writeln!(out, "    {dec_inline_attr}");
    let _ = writeln!(out, "    {dec_into_sig} {{");
    match rule {
        CodegenRule::Aper => {
            let ot_reader_fn = if ot_plan.use_inline_reader {
                "decode_open_type_reader"
            } else {
                "decode_open_type_reader_outlined"
            };
            let _ = writeln!(
                out,
                "        let (mut __sub, __raw) = {ot_reader_fn}(reader, arena)?;"
            );
        }
        CodegenRule::Uper => {
            let _ = writeln!(
                out,
                "        let __raw = decode_open_type_slice(reader, arena)?;"
            );
            let _ = writeln!(
                out,
                "        let mut __sub = BitReader::new_with_depth(__raw, reader.depth());"
            );
        }
    }
    let _ = writeln!(out, "        let _ = (&mut __sub, __raw, &arena, dst);");
    let _ = writeln!(out, "        match key {{");
    for (idx, (entry, (_, _, vname))) in ot.entries.iter().zip(variants.iter()).enumerate() {
        let key = entry.key;
        let boxed = entry.storage == EdgeStorage::BoxedRef;
        let payload_ty = rust_type_expr(ir, model, names, entry.target_tid, boxed, "'a");
        if repr_c_u16 {
            if payload_ty == "()" {
                let _ = writeln!(
                    out,
                    "            {key} => {{ unsafe {{ dst.cast::<u16>().write({idx}u16); }} Ok(()) }}"
                );
            } else {
                let into_stmt = ctx.emit_decode_into_stmt(
                    entry.target_tid,
                    boxed,
                    "__p",
                    "&mut __sub",
                    "arena",
                );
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
            let expr = ctx.emit_decode_value_expr(entry.target_tid, boxed, "&mut __sub", "arena");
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
    for (entry, (_, _, vname)) in ot.entries.iter().zip(variants.iter()) {
        let boxed = entry.storage == EdgeStorage::BoxedRef;
        let payload_ty = rust_type_expr(ir, model, names, entry.target_tid, boxed, "'_");
        let pat = if payload_ty == "()" {
            format!("Self::{vname}")
        } else {
            format!("Self::{vname}(v)")
        };
        let _ = writeln!(out, "            {pat} => {{");
        if payload_ty == "()" {
            let _ = writeln!(out, "                encode_open_type_empty(writer)");
        } else {
            let stmt = ctx.emit_encode_value_stmt(entry.target_tid, boxed, "v", "__sub", "__pred");
            if ot_plan.in_place_arms.contains(&entry.key) {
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

/// Emits the extension-alternative decode body for an unrolled extensible `CHOICE`.
fn emit_choice_ext_decode_body(
    out: &mut String,
    ctx: &impl SharedEmitHooks,
    tid: TypeId,
    c: &ChoiceModel,
    repr_c_u16: bool,
    indent: &str,
) {
    let ir = ctx.ir();
    let model = ctx.model();
    let names = ctx.names();
    let root_cnt = c.root_arms.len();
    let ext_cnt = c.ext_arms.len();
    let total = root_cnt + ext_cnt;
    let variants = &names.choice_variants[&tid];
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
        for (e, arm) in c.ext_arms.iter().enumerate() {
            let offset = arm.member_offset;
            let vname = &variants[offset];
            let boxed = arm.storage == EdgeStorage::BoxedRef;
            let payload_ty = rust_type_expr(ir, model, names, arm.type_id, boxed, "'a");
            if repr_c_u16 {
                if payload_ty == "()" {
                    let _ = writeln!(
                        out,
                        "{indent}    {e} => {{ unsafe {{ dst.cast::<u16>().write({offset}u16); }} Ok(()) }}"
                    );
                } else {
                    let into_stmt =
                        ctx.emit_decode_into_stmt(arm.type_id, boxed, "__p", "&mut __sub", "arena");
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
                let expr = ctx.emit_decode_value_expr(arm.type_id, boxed, "&mut __sub", "arena");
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

/// Emits extension-alternative match arms for encoding an unrolled extensible `CHOICE`.
fn emit_choice_ext_encode_arms(
    out: &mut String,
    ctx: &impl SharedEmitHooks,
    tid: TypeId,
    c: &ChoiceModel,
    indent: &str,
) {
    let ir = ctx.ir();
    let model = ctx.model();
    let names = ctx.names();
    let variants = &names.choice_variants[&tid];
    for (e, arm) in c.ext_arms.iter().enumerate() {
        let vname = &variants[arm.member_offset];
        let boxed = arm.storage == EdgeStorage::BoxedRef;
        let payload_ty = rust_type_expr(ir, model, names, arm.type_id, boxed, "'_");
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
            let stmt = ctx.emit_encode_value_stmt(arm.type_id, boxed, "v", "__sub", "__pred");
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

/// Emits a `CHOICE` codec (either 1-line Table-mode delegation to `{APER,UPER}_TABLE_SCHEMA`
/// or specialized unrolled decode/encode with optional cold extension outlining and UPER SROA tail).
pub fn emit_choice_codec(
    out: &mut String,
    ctx: &impl SharedEmitHooks,
    tid: TypeId,
    export_pub: bool,
    table_choice_idx: Option<u32>,
) {
    let model = ctx.model();
    let names = ctx.names();
    let rule = ctx.rule();
    let Some(LogicalType::Choice(c)) = model.logical_type(tid) else {
        return;
    };
    let Some(dec) = ctx.decisions().decision(tid) else {
        return;
    };
    let name = names.type_name(tid);
    let has_lt = model.has_lifetime(tid);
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

    if let Some(choice_idx) = table_choice_idx {
        emit_choice_table_delegation(
            out,
            rule,
            choice_idx,
            has_lt,
            export_pub,
            vis,
            &impl_hdr,
            dec_into_sig,
            dec.decode_inline.as_rust_attr(),
        );
        return;
    }

    let Some(ChoicePlan::Codegen {
        header_fusion_bits,
        outline_extensions,
        sroa_split_arms,
    }) = dec.choice_plan()
    else {
        unreachable!("ChoiceCodegen must carry ChoicePlan::Codegen")
    };
    let meta = ChoiceEmitMeta {
        tid,
        c,
        variants: &names.choice_variants[&tid],
        repr_c_u16: (c.root_arms.len() + c.ext_arms.len()) < usize::from(u16::MAX),
        is_recursive: model.is_recursive(tid),
        vis,
        dec_into_sig,
        cold_dec_sig: if has_lt {
            "unsafe fn __decode_ext_cold(reader: &mut BitReader<'a>, arena: &mut BumpArena<'a>, dst: *mut Self) -> Result<(), CodecError>"
        } else {
            "unsafe fn __decode_ext_cold<'a>(reader: &mut BitReader<'a>, arena: &mut BumpArena<'a>, dst: *mut Self) -> Result<(), CodecError>"
        },
        dec_inline_attr: dec.decode_inline.as_rust_attr(),
        enc_inline_attr: dec.encode_inline.as_rust_attr(),
        outline_ext: *outline_extensions,
        choice_hdr_fusion: *header_fusion_bits,
    };

    if !export_pub {
        let _ = writeln!(out, "#[allow(dead_code)]");
    }
    let _ = writeln!(out, "{impl_hdr} {{");
    emit_choice_unrolled_decode(out, ctx, &meta);
    emit_choice_unrolled_encode(out, ctx, &meta);
    if c.extensible && meta.outline_ext {
        emit_choice_encode_ext_cold(out, ctx, &meta);
    }

    if let Some(ref pure_arms) = *sroa_split_arms {
        emit_uper_choice_sroa_pdu_tail(
            out,
            ctx,
            tid,
            c,
            meta.choice_hdr_fusion,
            pure_arms,
            export_pub,
            has_lt,
            vis,
        );
    } else if export_pub {
        emit_pdu_convenience_methods(out, has_lt, true, rule);
    }
    let _ = writeln!(out, "}}\n");
}

struct ChoiceEmitMeta<'a> {
    tid: TypeId,
    c: &'a ChoiceModel,
    variants: &'a [String],
    repr_c_u16: bool,
    is_recursive: bool,
    vis: &'static str,
    dec_into_sig: &'static str,
    cold_dec_sig: &'static str,
    dec_inline_attr: &'static str,
    enc_inline_attr: &'static str,
    outline_ext: bool,
    choice_hdr_fusion: Option<u32>,
}

#[allow(clippy::too_many_arguments)]
fn emit_choice_table_delegation(
    out: &mut String,
    rule: CodegenRule,
    choice_idx: u32,
    has_lt: bool,
    export_pub: bool,
    vis: &str,
    impl_hdr: &str,
    dec_into_sig: &str,
    wrapper_inline_attr: &str,
) {
    let schema_name = match rule {
        CodegenRule::Aper => "APER_TABLE_SCHEMA",
        CodegenRule::Uper => "UPER_TABLE_SCHEMA",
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
        "        // SAFETY: `Self` is `#[repr(C, u16)]` and `{schema_name}.choices[{choice_idx}]` was"
    );
    let _ = writeln!(
        out,
        "        // generated in lockstep and compile-time asserted by `vasn-compiler`; caller validated `dst`."
    );
    let _ = writeln!(
        out,
        "        unsafe {{ decode_choice_into_trusted(reader, arena, &{schema_name}, {choice_idx}, dst.cast::<u8>(), 0) }}"
    );
    let _ = writeln!(out, "    }}\n");

    let _ = writeln!(out, "    {wrapper_inline_attr}");
    let _ = writeln!(
        out,
        "    {vis}fn encode(&self, writer: &mut BitWriter<'_>, predictor: &mut OpenTypeLenPredictor) -> Result<(), CodecError> {{"
    );
    let _ = writeln!(
        out,
        "        // SAFETY: `Self` is `#[repr(C, u16)]` and `{schema_name}.choices[{choice_idx}]` was"
    );
    let _ = writeln!(
        out,
        "        // generated in lockstep and compile-time asserted by `vasn-compiler`."
    );
    let _ = writeln!(
        out,
        "        unsafe {{ encode_choice_trusted(writer, predictor, &{schema_name}, {choice_idx}, self) }}"
    );
    let _ = writeln!(out, "    }}");
    if export_pub {
        emit_pdu_convenience_methods(out, has_lt, true, rule);
    }
    let _ = writeln!(out, "}}\n");
}

fn emit_choice_unrolled_decode(
    out: &mut String,
    ctx: &impl SharedEmitHooks,
    meta: &ChoiceEmitMeta<'_>,
) {
    let ir = ctx.ir();
    let model = ctx.model();
    let names = ctx.names();
    let c = meta.c;
    let root_cnt = c.root_arms.len();

    let _ = writeln!(out, "    #[allow(dead_code)]");
    let _ = writeln!(out, "    {}", meta.dec_inline_attr);
    let _ = writeln!(out, "    {} {{", meta.dec_into_sig);
    if meta.is_recursive {
        let _ = writeln!(out, "        reader.enter_depth()?;");
        let _ = writeln!(out, "        let __res: Result<(), CodecError> = (|| {{");
    }
    let _ = writeln!(out, "        let _ = (&reader, &arena, dst);");

    if c.extensible {
        if meta.outline_ext {
            let _ = writeln!(out, "        if decode_bool(reader)? {{");
            let _ = writeln!(
                out,
                "            return unsafe {{ Self::__decode_ext_cold(reader, arena, dst) }};"
            );
            let _ = writeln!(out, "        }}");
        } else {
            let _ = writeln!(out, "        if decode_bool(reader)? {{");
            emit_choice_ext_decode_body(out, ctx, meta.tid, c, meta.repr_c_u16, "            ");
            let _ = writeln!(out, "        }}");
        }
    }

    if root_cnt == 0 {
        let _ = writeln!(out, "        Err(CodecError::InvalidChoiceIndex)");
    } else if root_cnt == 1 {
        let arm = &c.root_arms[0];
        let vname = &meta.variants[0];
        let boxed = arm.storage == EdgeStorage::BoxedRef;
        let payload_ty = rust_type_expr(ir, model, names, arm.type_id, boxed, "'a");
        if meta.repr_c_u16 {
            if payload_ty == "()" {
                let _ = writeln!(out, "        unsafe {{ dst.cast::<u16>().write(0u16); }}");
                let _ = writeln!(out, "        Ok(())");
            } else {
                let into_stmt =
                    ctx.emit_decode_into_stmt(arm.type_id, boxed, "__p", "reader", "arena");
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
            let expr = ctx.emit_decode_value_expr(arm.type_id, boxed, "reader", "arena");
            let _ = writeln!(out, "        let __v = Self::{vname}({expr});");
            let _ = writeln!(out, "        unsafe {{ dst.write(__v); }}");
            let _ = writeln!(out, "        Ok(())");
        }
    } else {
        let _ = writeln!(
            out,
            "        match decode_constrained_int(reader, 0, {root_cnt})? {{"
        );
        for arm in &c.root_arms {
            let offset = arm.member_offset;
            let vname = &meta.variants[offset];
            let boxed = arm.storage == EdgeStorage::BoxedRef;
            let payload_ty = rust_type_expr(ir, model, names, arm.type_id, boxed, "'a");
            if meta.repr_c_u16 {
                if payload_ty == "()" {
                    let _ = writeln!(
                        out,
                        "            {offset} => {{ unsafe {{ dst.cast::<u16>().write({offset}u16); }} Ok(()) }}"
                    );
                } else {
                    let into_stmt =
                        ctx.emit_decode_into_stmt(arm.type_id, boxed, "__p", "reader", "arena");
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
                let expr = ctx.emit_decode_value_expr(arm.type_id, boxed, "reader", "arena");
                let _ = writeln!(
                    out,
                    "            {offset} => {{ let __v = Self::{vname}({expr}); unsafe {{ dst.write(__v); }} Ok(()) }}"
                );
            }
        }
        let _ = writeln!(out, "            _ => Err(CodecError::InvalidChoiceIndex),");
        let _ = writeln!(out, "        }}");
    }

    if meta.is_recursive {
        let _ = writeln!(out, "        }})();");
        let _ = writeln!(out, "        reader.exit_depth();");
        let _ = writeln!(out, "        __res");
    }
    let _ = writeln!(out, "    }}\n");

    if c.extensible && meta.outline_ext {
        let _ = writeln!(out, "    #[cold]");
        let _ = writeln!(out, "    #[inline(never)]");
        let _ = writeln!(out, "    {} {{", meta.cold_dec_sig);
        let _ = writeln!(out, "        let _ = (&reader, &arena, dst);");
        emit_choice_ext_decode_body(out, ctx, meta.tid, c, meta.repr_c_u16, "        ");
        let _ = writeln!(out, "    }}\n");
    }
}

fn emit_choice_unrolled_encode(
    out: &mut String,
    ctx: &impl SharedEmitHooks,
    meta: &ChoiceEmitMeta<'_>,
) {
    let ir = ctx.ir();
    let model = ctx.model();
    let names = ctx.names();
    let rule = ctx.rule();
    let c = meta.c;
    let root_cnt = c.root_arms.len();
    let ext_cnt = c.ext_arms.len();

    let _ = writeln!(out, "    {}", meta.enc_inline_attr);
    let _ = writeln!(
        out,
        "    {}fn encode(&self, writer: &mut BitWriter<'_>, predictor: &mut OpenTypeLenPredictor) -> Result<(), CodecError> {{",
        meta.vis
    );
    let _ = writeln!(out, "        let _ = (&writer, &predictor);");
    if c.extensible && meta.outline_ext && root_cnt == 0 && ext_cnt > 0 {
        let _ = writeln!(out, "        self.__encode_ext_cold(writer, predictor)");
    } else {
        let _ = writeln!(out, "        match self {{");
        for arm in &c.root_arms {
            let offset = arm.member_offset;
            let vname = &meta.variants[offset];
            let boxed = arm.storage == EdgeStorage::BoxedRef;
            let payload_ty = rust_type_expr(ir, model, names, arm.type_id, boxed, "'_");
            let pat = if payload_ty == "()" {
                format!("Self::{vname}")
            } else {
                format!("Self::{vname}(v)")
            };
            let _ = writeln!(out, "            {pat} => {{");
            if let Some(total_hdr_bits) = meta.choice_hdr_fusion {
                let _ = writeln!(
                    out,
                    "                writer.write_bits({offset}, {total_hdr_bits})?;"
                );
            } else {
                if c.extensible {
                    let _ = writeln!(out, "                encode_bool(writer, false)?;");
                }
                if root_cnt > 1 {
                    match rule {
                        CodegenRule::Aper => {
                            let _ = writeln!(
                                out,
                                "                encode_constrained_int(writer, {offset}, 0, {root_cnt})?;"
                            );
                        }
                        CodegenRule::Uper => {
                            let _ = writeln!(
                                out,
                                "                encode_constrained_int(writer, 0, {root_cnt}, {offset})?;"
                            );
                        }
                    }
                }
            }
            if payload_ty != "()" {
                let stmt =
                    ctx.emit_encode_value_stmt(arm.type_id, boxed, "v", "writer", "predictor");
                let _ = writeln!(out, "                {stmt}");
            }
            let _ = writeln!(out, "                Ok(())");
            let _ = writeln!(out, "            }}");
        }
        if c.extensible {
            if meta.outline_ext {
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
                emit_choice_ext_encode_arms(out, ctx, meta.tid, c, "            ");
            }
        }
        let _ = writeln!(out, "        }}");
    }
    let _ = writeln!(out, "    }}");
}

fn emit_choice_encode_ext_cold(
    out: &mut String,
    ctx: &impl SharedEmitHooks,
    meta: &ChoiceEmitMeta<'_>,
) {
    let c = meta.c;
    if c.ext_arms.is_empty() {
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
        emit_choice_ext_encode_arms(out, ctx, meta.tid, c, "            ");
        if !c.root_arms.is_empty() {
            let _ = writeln!(out, "            _ => Err(CodecError::InvalidChoiceIndex),");
        }
        let _ = writeln!(out, "        }}");
        let _ = writeln!(out, "    }}");
    }
}

/// Renders the UPER SROA split `encode_pdu` / `__encode_pdu_slow` tail directly from Phase 2's
/// `ChoicePlan::Codegen { sroa_split_arms, .. }` (zero SROA analysis in Phase 4).
#[allow(clippy::too_many_arguments)]
fn emit_uper_choice_sroa_pdu_tail(
    out: &mut String,
    ctx: &impl SharedEmitHooks,
    tid: TypeId,
    c: &ChoiceModel,
    header_fusion_bits: Option<u32>,
    pure_arms: &[usize],
    export_pub: bool,
    has_lt: bool,
    vis: &str,
) {
    let ir = ctx.ir();
    let model = ctx.model();
    let names = ctx.names();
    let root_cnt = c.root_arms.len();
    let extensible = c.extensible;
    let variants = &names.choice_variants[&tid];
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
    for &offset in pure_arms {
        let arm = &c.root_arms[offset];
        let vname = &variants[offset];
        let payload_ty = rust_type_expr(ir, model, names, arm.type_id, false, "'_");
        let pat = if payload_ty == "()" {
            format!("Self::{vname}")
        } else {
            format!("Self::{vname}(v)")
        };
        let _ = writeln!(out, "            {pat} => {{");
        let _ = writeln!(out, "                let mut writer = BitWriter::new(buf);");
        if let Some(total_hdr_bits) = header_fusion_bits {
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
            let stmt =
                ctx.emit_encode_value_stmt(arm.type_id, false, "v", "&mut writer", "predictor");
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
}

#[cfg(test)]
mod tests {
    use super::non_ext_enum_repr_ty;
    use crate::codegen::ir_view::non_ext_enum_repr_bits;

    #[test]
    fn non_ext_enum_repr_ty_covers_u8_u16_u32_boundaries() {
        for n in [1usize, 2, 3, 64, 65, 255, 256] {
            assert_eq!(non_ext_enum_repr_ty(non_ext_enum_repr_bits(n)), "u8");
        }
        for n in [257usize, 512, 65_535] {
            assert_eq!(non_ext_enum_repr_ty(non_ext_enum_repr_bits(n)), "u16");
        }
        for n in [65_536usize, 100_000] {
            assert_eq!(non_ext_enum_repr_ty(non_ext_enum_repr_bits(n)), "u32");
        }
    }
}

