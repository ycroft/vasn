//! Bit-exact ITU-T X.691 UPER (Unaligned PER) tracing decoder.
//!
//! Directly interprets in-memory [`vasn_ir::IrTables`] (`uper_types`) with zero internal octet
//! alignment, exact `ceil(log2(range))` constrained integers (up to 128-bit `WideRangeEntry`),
//! unaligned length fragmentation (`§11.9.4`), `[[ ... ]]` extension addition groups (`§19.9`),
//! `BIT STRING (CONTAINING T)` unpadded inner PDUs (`§11.1.3.2`), full bit-level provenance,
//! structured diagnostics, unwind-safe partial trees, and Tolerant-mode bounded container
//! fault isolation.

use vasn_ir::{
    IocSetId, IrTables, MemberFlags, MemberId, NO_PAYLOAD, TypeFlags, TypeId, TypeKind, UperRegime,
    UperTypeDesc,
};
use vasn_value::{NodeId, SpanRole, ValueBuilder, ValueTree};

use crate::bits::{
    SpanTape, TracingBitReader, ceil_log2_u128, decode_ber_oid, decode_twos_complement_i128,
    decode_unsigned_be_u128, semi_constrained_to_bigint_be,
};
use crate::common::{
    ExtSlot, KeyFrame, MAX_NESTING_DEPTH, collect_ext_slots, count_root_preamble_bits,
    decode_char_codepoint, lookup_enum_by_wire, lookup_open_type_target, resolve_alias,
    resolve_constrained_int_bounds, resolve_semi_constrained_lb,
};
use crate::diagnostic::{
    DecodeContext, DecodeErrorKind, DecodeMode, DecodeOptions, DecodeReport, DecodeStatus,
    DiagnosticSeverity, PartialUnwind,
};
use crate::error::TracerError;

/// Decodes a complete UPER outermost PDU into a validated [`ValueTree`] with 100% bit coverage.
pub fn decode_uper_pdu(
    tables: &IrTables<'_>,
    root_type: TypeId,
    bytes: &[u8],
) -> Result<ValueTree, TracerError> {
    let mut reader = TracingBitReader::new(bytes)?;
    let total_bits = reader.end_bit();
    let mut builder = ValueBuilder::with_capacity(64, 128, bytes.len(), 64);
    let mut tape = SpanTape::new();
    let mut key_stack = Vec::new();
    let mut ctx = DecodeContext::new(DecodeMode::Strict, tables);

    let (root_id, _) = decode_type(
        tables,
        root_type,
        MemberId::INVALID,
        None,
        None,
        &mut reader,
        &mut builder,
        &mut tape,
        &mut key_stack,
        0,
        &mut ctx,
    )
    .map_err(|u| u.error)?;

    reader.consume_outermost_padding_diag(&mut tape, root_id, false, &mut ctx)?;
    tape.replay_into(&mut builder);
    let tree = builder.build(Some(root_id), total_bits)?;
    Ok(tree)
}

/// Decodes a UPER outermost PDU with structured diagnostics, unwind-safe partial tree recovery,
/// and optional Tolerant-mode bounded container fault isolation.
pub fn decode_uper_pdu_diagnostic(
    tables: &IrTables<'_>,
    root_type: TypeId,
    bytes: &[u8],
    options: DecodeOptions,
) -> DecodeReport {
    let mut ctx = DecodeContext::new(options.mode, tables);

    if bytes.is_empty() {
        ctx.push_type_frame(root_type, MemberId::INVALID, None, 0);
        ctx.push_diagnostic(
            DiagnosticSeverity::Error,
            DecodeErrorKind::TruncatedBitstream {
                needed_bits: 1,
                remaining_bits: 0,
            },
            0,
            0,
            SpanRole::Value,
            "X.691 §11.1.3.1",
            "input bitstream is empty (0 bytes)",
            "at least 1 octet (even empty PDUs encode as 0x00)",
            "0 bytes (0 bits)",
            Some("Provide a non-empty hexadecimal PDU payload.".to_owned()),
            None,
            false,
        );
        return DecodeReport {
            status: DecodeStatus::Failed,
            mode: options.mode,
            tree: None,
            consumed_bits: 0,
            total_bits: 0,
            diagnostics: ctx.diagnostics,
        };
    }

    let mut reader = match TracingBitReader::new(bytes) {
        Ok(r) => r,
        Err(e) => {
            ctx.push_type_frame(root_type, MemberId::INVALID, None, 0);
            ctx.record_tracer_error(&e, bytes, 0, None);
            return DecodeReport {
                status: DecodeStatus::Failed,
                mode: options.mode,
                tree: None,
                consumed_bits: 0,
                total_bits: 0,
                diagnostics: ctx.diagnostics,
            };
        }
    };

    let total_bits = reader.end_bit();
    let mut builder = ValueBuilder::with_capacity(64, 128, bytes.len(), 64);
    let mut tape = SpanTape::new();
    let mut key_stack = Vec::new();

    let root_opt = match decode_type(
        tables,
        root_type,
        MemberId::INVALID,
        None,
        None,
        &mut reader,
        &mut builder,
        &mut tape,
        &mut key_stack,
        0,
        &mut ctx,
    ) {
        Ok((root_id, _)) => {
            ctx.update_consumed(reader.pos());
            ctx.push_type_frame(root_type, MemberId::INVALID, None, 0);
            ctx.set_top_frame_node(root_id);
            if let Err(e) =
                reader.consume_outermost_padding_diag(&mut tape, root_id, false, &mut ctx)
            {
                ctx.record_tracer_error(&e, bytes, total_bits, Some(root_id));
            }
            ctx.pop_frame();
            ctx.update_consumed(reader.pos());
            Some(root_id)
        }
        Err(unwind) => {
            ctx.update_consumed(reader.pos());
            if ctx.diagnostics.is_empty() {
                ctx.push_type_frame(root_type, MemberId::INVALID, None, reader.pos());
                ctx.record_tracer_error(&unwind.error, bytes, total_bits, unwind.partial_node);
                ctx.pop_frame();
            }
            unwind.partial_node
        }
    };

    tape.replay_into(&mut builder);
    let tree = builder.build_partial(root_opt, total_bits);
    let error_count = ctx
        .diagnostics
        .iter()
        .filter(|d| d.severity == DiagnosticSeverity::Error)
        .count();
    let has_progress =
        !tree.nodes().is_empty() || !tree.spans().is_empty() || ctx.max_consumed_bits > 0;

    let status = if error_count == 0 {
        DecodeStatus::Ok
    } else if has_progress {
        DecodeStatus::Partial
    } else {
        DecodeStatus::Failed
    };

    let tree_opt = if status == DecodeStatus::Failed && tree.nodes().is_empty() {
        None
    } else {
        Some(tree)
    };

    DecodeReport {
        status,
        mode: options.mode,
        tree: tree_opt,
        consumed_bits: ctx.max_consumed_bits,
        total_bits,
        diagnostics: ctx.diagnostics,
    }
}

/// Records a [`TracerError`] into `ctx`, pushes a [`vasn_value::ValueKind::DecodeError`] node
/// anchored at the fault bit offset, and links the diagnostic to that node.
fn push_error_node(
    orig_tid: TypeId,
    member_id: MemberId,
    err: &TracerError,
    reader: &TracingBitReader<'_>,
    builder: &mut ValueBuilder,
    ctx: &mut DecodeContext<'_>,
) -> NodeId {
    let total_bits = (reader.data().len() as u32).saturating_mul(8);
    let bit_offset = match err {
        TracerError::Decode { bit_offset, .. } => *bit_offset,
        _ => reader.pos(),
    };
    let diag_idx = ctx.record_tracer_error(err, reader.data(), total_bits, None);
    let err_node = builder.push_decode_error(orig_tid, member_id, diag_idx, &[], 0);
    builder.set_node_anchor(err_node, bit_offset);
    ctx.attach_diag_node(diag_idx, err_node);
    err_node
}

/// Records a [`TracerError`] into `ctx`, pushes an anchored [`vasn_value::ValueKind::DecodeError`]
/// node, and wraps it in a [`PartialUnwind`].
fn record_error_node(
    orig_tid: TypeId,
    member_id: MemberId,
    err: TracerError,
    reader: &TracingBitReader<'_>,
    builder: &mut ValueBuilder,
    ctx: &mut DecodeContext<'_>,
) -> PartialUnwind {
    let err_node = push_error_node(orig_tid, member_id, &err, reader, builder, ctx);
    PartialUnwind::with_node(err_node, err)
}

#[derive(Copy, Clone, Debug)]
enum LengthChunk {
    Final(usize),
    Fragment(usize),
}

enum ContainingBitsErr {
    Outer(TracerError),
    Inner {
        raw: Vec<u8>,
        bit_len: u32,
        unwind: PartialUnwind,
    },
}

enum ContainingOctetsErr {
    Outer(TracerError),
    Inner {
        raw: Vec<u8>,
        unwind: PartialUnwind,
    },
}

/// Reads an unaligned UPER unconstrained length determinant chunk (`X.691 §11.9.4.2`).
fn read_unconstrained_length_chunk(
    reader: &mut TracingBitReader<'_>,
    tape: &mut SpanTape,
    node: NodeId,
    role: SpanRole,
    ctx: &mut DecodeContext<'_>,
) -> Result<LengthChunk, TracerError> {
    ctx.active_role = role;
    let start = reader.pos();
    let first_bit = reader.read_bit_raw()?;
    if !first_bit {
        let len = reader.read_bits_u64_raw(7)? as usize;
        reader.record(tape, node, start, 8, role);
        ctx.update_consumed(reader.pos());
        Ok(LengthChunk::Final(len))
    } else {
        let second_bit = reader.read_bit_raw()?;
        if !second_bit {
            let len = reader.read_bits_u64_raw(14)? as usize;
            reader.record(tape, node, start, 16, role);
            ctx.update_consumed(reader.pos());
            Ok(LengthChunk::Final(len))
        } else {
            ctx.active_role = SpanRole::FragmentLength;
            let mult = reader.read_bits_u64_raw(6)? as usize;
            if !(1..=4).contains(&mult) {
                return Err(TracerError::decode(
                    start,
                    format!("invalid UPER fragmentation multiplier m={mult} (expected 1..=4)"),
                ));
            }
            reader.record(tape, node, start, 8, SpanRole::FragmentLength);
            ctx.update_consumed(reader.pos());
            Ok(LengthChunk::Fragment(mult * 16_384))
        }
    }
}

/// Reads a single non-fragmented UPER unconstrained length.
fn read_unconstrained_small_length(
    reader: &mut TracingBitReader<'_>,
    tape: &mut SpanTape,
    node: NodeId,
    role: SpanRole,
    ctx: &mut DecodeContext<'_>,
) -> Result<usize, TracerError> {
    match read_unconstrained_length_chunk(reader, tape, node, role, ctx)? {
        LengthChunk::Final(n) => Ok(n),
        LengthChunk::Fragment(_) => Err(TracerError::decode(
            reader.pos(),
            "unexpected fragmented length where single length expected",
        )),
    }
}

/// Reads a UPER constrained whole number in `[lb .. ub]` (`X.691 §11.5.6`), returning `val - lb`.
#[allow(clippy::too_many_arguments)]
fn read_constrained_whole_offset(
    reader: &mut TracingBitReader<'_>,
    tape: &mut SpanTape,
    node: NodeId,
    lb: i128,
    ub: i128,
    role: SpanRole,
    ctx: &mut DecodeContext<'_>,
) -> Result<u128, TracerError> {
    ctx.active_role = role;
    let span = ub.abs_diff(lb);
    if span == 0 {
        return Ok(0);
    }
    let bw = 128 - span.leading_zeros();
    let start = reader.pos();
    let offset = reader.read_bits_u128(bw, tape, node, role)?;
    ctx.update_consumed(reader.pos());
    if offset > span {
        return Err(TracerError::decode(
            start,
            format!("UPER constrained value offset {offset} >= range {}", span + 1),
        ));
    }
    Ok(offset)
}

/// Reads a UPER normally small non-negative whole number (`X.691 §11.6`, unaligned).
fn read_normally_small_non_neg(
    reader: &mut TracingBitReader<'_>,
    tape: &mut SpanTape,
    node: NodeId,
    role: SpanRole,
    ctx: &mut DecodeContext<'_>,
) -> Result<u32, TracerError> {
    ctx.active_role = role;
    let start = reader.pos();
    let is_large = reader.read_bit_raw()?;
    if !is_large {
        let v = reader.read_bits_u64_raw(6)? as u32;
        reader.record(tape, node, start, 7, role);
        ctx.update_consumed(reader.pos());
        Ok(v)
    } else {
        reader.record(tape, node, start, 1, role);
        ctx.update_consumed(reader.pos());
        let len = read_unconstrained_small_length(
            reader,
            tape,
            node,
            SpanRole::LengthDeterminant,
            ctx,
        )?;
        if len == 0 {
            return Err(TracerError::decode(
                reader.pos(),
                "zero-length normally small non-negative integer",
            ));
        }
        ctx.active_role = role;
        let val_start = reader.pos();
        let octets = reader.read_bytes(len, tape, node, role)?;
        ctx.update_consumed(reader.pos());
        let val = decode_unsigned_be_u128(&octets).ok_or_else(|| {
            TracerError::decode(val_start, "normally small non-negative integer exceeds u128")
        })?;
        u32::try_from(val).map_err(|_| {
            TracerError::decode(val_start, "normally small non-negative integer exceeds u32")
        })
    }
}

/// Reads a UPER normally small length (`X.691 §11.9.4.2`, `n >= 1`) + extension bitmap bits.
fn read_ext_bitmap_uper(
    reader: &mut TracingBitReader<'_>,
    tape: &mut SpanTape,
    node: NodeId,
    ctx: &mut DecodeContext<'_>,
) -> Result<Vec<bool>, TracerError> {
    ctx.active_role = SpanRole::ExtBitmapLength;
    let start = reader.pos();
    let is_large = reader.read_bit_raw()?;
    if !is_large {
        let n = (reader.read_bits_u64_raw(6)? as usize) + 1;
        reader.record(tape, node, start, 7, SpanRole::ExtBitmapLength);
        ctx.update_consumed(reader.pos());
        ctx.active_role = SpanRole::ExtBitmap;
        let bm_start = reader.pos();
        let bits = reader.read_bitmap_raw(n)?;
        reader.record(tape, node, bm_start, n as u32, SpanRole::ExtBitmap);
        ctx.update_consumed(reader.pos());
        Ok(bits)
    } else {
        reader.record(tape, node, start, 1, SpanRole::ExtBitmapLength);
        ctx.update_consumed(reader.pos());
        let mut all_bits = Vec::new();
        loop {
            match read_unconstrained_length_chunk(
                reader,
                tape,
                node,
                SpanRole::ExtBitmapLength,
                ctx,
            )? {
                LengthChunk::Final(n) => {
                    if n > 0 {
                        ctx.active_role = SpanRole::ExtBitmap;
                        let bm_start = reader.pos();
                        let chunk = reader.read_bitmap_raw(n)?;
                        reader.record(tape, node, bm_start, n as u32, SpanRole::ExtBitmap);
                        ctx.update_consumed(reader.pos());
                        all_bits.extend(chunk);
                    }
                    break;
                }
                LengthChunk::Fragment(n) => {
                    ctx.active_role = SpanRole::ExtBitmap;
                    let bm_start = reader.pos();
                    let chunk = reader.read_bitmap_raw(n)?;
                    reader.record(tape, node, bm_start, n as u32, SpanRole::ExtBitmap);
                    ctx.update_consumed(reader.pos());
                    all_bits.extend(chunk);
                }
            }
        }
        if all_bits.is_empty() {
            return Err(TracerError::decode(
                start,
                "normally small extension bitmap length must be >= 1 (X.691 §11.9.3.4)",
            ));
        }
        Ok(all_bits)
    }
}

/// Reads a UPER unconstrained (possibly fragmented) unaligned octet payload.
fn read_unconstrained_octets(
    reader: &mut TracingBitReader<'_>,
    tape: &mut SpanTape,
    node: NodeId,
    len_role: SpanRole,
    val_role: SpanRole,
    ctx: &mut DecodeContext<'_>,
) -> Result<(Vec<u8>, bool), TracerError> {
    match read_unconstrained_length_chunk(reader, tape, node, len_role, ctx)? {
        LengthChunk::Final(n) => {
            ctx.active_role = val_role;
            let bytes = if n > 0 {
                let b = reader.read_bytes(n, tape, node, val_role)?;
                ctx.update_consumed(reader.pos());
                b
            } else {
                Vec::new()
            };
            Ok((bytes, false))
        }
        LengthChunk::Fragment(first_n) => {
            ctx.active_role = val_role;
            let mut out = reader.read_bytes(first_n, tape, node, val_role)?;
            ctx.update_consumed(reader.pos());
            loop {
                match read_unconstrained_length_chunk(reader, tape, node, len_role, ctx)? {
                    LengthChunk::Final(n) => {
                        if n > 0 {
                            ctx.active_role = val_role;
                            out.extend(reader.read_bytes(n, tape, node, val_role)?);
                            ctx.update_consumed(reader.pos());
                        }
                        break;
                    }
                    LengthChunk::Fragment(n) => {
                        ctx.active_role = val_role;
                        out.extend(reader.read_bytes(n, tape, node, val_role)?);
                        ctx.update_consumed(reader.pos());
                    }
                }
            }
            Ok((out, true))
        }
    }
}

/// Reads a UPER unconstrained (possibly fragmented) unaligned bit payload.
fn read_unconstrained_bits(
    reader: &mut TracingBitReader<'_>,
    tape: &mut SpanTape,
    node: NodeId,
    ctx: &mut DecodeContext<'_>,
) -> Result<(Vec<u8>, u32, bool), TracerError> {
    match read_unconstrained_length_chunk(reader, tape, node, SpanRole::LengthDeterminant, ctx)? {
        LengthChunk::Final(n) => {
            let n_u32 = u32::try_from(n)
                .map_err(|_| TracerError::decode(reader.pos(), "bit string length exceeds u32"))?;
            ctx.active_role = SpanRole::Value;
            let start = reader.pos();
            let bytes = reader.read_packed_bits_raw(n_u32)?;
            reader.record(tape, node, start, n_u32, SpanRole::Value);
            ctx.update_consumed(reader.pos());
            Ok((bytes, n_u32, false))
        }
        LengthChunk::Fragment(first_n) => {
            ctx.active_role = SpanRole::Value;
            let mut out = reader.read_bytes(first_n / 8, tape, node, SpanRole::Value)?;
            ctx.update_consumed(reader.pos());
            let mut total_bits = first_n as u32;
            loop {
                match read_unconstrained_length_chunk(
                    reader,
                    tape,
                    node,
                    SpanRole::LengthDeterminant,
                    ctx,
                )? {
                    LengthChunk::Final(n) => {
                        let n_u32 = u32::try_from(n).map_err(|_| {
                            TracerError::decode(reader.pos(), "bit string tail length exceeds u32")
                        })?;
                        if n_u32 > 0 {
                            ctx.active_role = SpanRole::Value;
                            let start = reader.pos();
                            let tail = reader.read_packed_bits_raw(n_u32)?;
                            reader.record(tape, node, start, n_u32, SpanRole::Value);
                            ctx.update_consumed(reader.pos());
                            out.extend(tail);
                            total_bits = total_bits.checked_add(n_u32).ok_or_else(|| {
                                TracerError::decode(start, "bit string total length exceeds u32")
                            })?;
                        }
                        break;
                    }
                    LengthChunk::Fragment(n) => {
                        ctx.active_role = SpanRole::Value;
                        out.extend(reader.read_bytes(n / 8, tape, node, SpanRole::Value)?);
                        ctx.update_consumed(reader.pos());
                        total_bits = total_bits.checked_add(n as u32).ok_or_else(|| {
                            TracerError::decode(reader.pos(), "bit string total length exceeds u32")
                        })?;
                    }
                }
            }
            Ok((out, total_bits, true))
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn decode_type(
    tables: &IrTables<'_>,
    orig_tid: TypeId,
    member_id: MemberId,
    current_member_local_idx: Option<usize>,
    seq_of_index: Option<usize>,
    reader: &mut TracingBitReader<'_>,
    builder: &mut ValueBuilder,
    tape: &mut SpanTape,
    key_stack: &mut Vec<KeyFrame>,
    depth: usize,
    ctx: &mut DecodeContext<'_>,
) -> Result<(NodeId, Option<i64>), PartialUnwind> {
    ctx.push_type_frame(orig_tid, member_id, seq_of_index, reader.pos());
    let res = decode_type_inner(
        tables,
        orig_tid,
        member_id,
        current_member_local_idx,
        reader,
        builder,
        tape,
        key_stack,
        depth,
        ctx,
    );
    ctx.update_consumed(reader.pos());
    ctx.pop_frame();
    res
}

#[allow(clippy::too_many_arguments)]
fn decode_type_inner(
    tables: &IrTables<'_>,
    orig_tid: TypeId,
    member_id: MemberId,
    current_member_local_idx: Option<usize>,
    reader: &mut TracingBitReader<'_>,
    builder: &mut ValueBuilder,
    tape: &mut SpanTape,
    key_stack: &mut Vec<KeyFrame>,
    depth: usize,
    ctx: &mut DecodeContext<'_>,
) -> Result<(NodeId, Option<i64>), PartialUnwind> {
    let tape_mark = tape.mark();

    let fail_leaf = |e: TracerError,
                     reader: &TracingBitReader<'_>,
                     builder: &mut ValueBuilder,
                     tape: &mut SpanTape,
                     ctx: &mut DecodeContext<'_>|
     -> PartialUnwind {
        ctx.update_consumed(reader.pos());
        let unwind = record_error_node(orig_tid, member_id, e, reader, builder, ctx);
        if let Some(err_node) = unwind.partial_node {
            tape.patch_from(tape_mark, err_node);
        }
        unwind
    };

    if depth >= MAX_NESTING_DEPTH {
        let e = TracerError::decode(
            reader.pos(),
            format!("maximum nesting depth ({MAX_NESTING_DEPTH}) exceeded"),
        );
        return Err(fail_leaf(e, reader, builder, tape, ctx));
    }
    let tid = match resolve_alias(tables, orig_tid) {
        Ok(t) => t,
        Err(e) => return Err(fail_leaf(e, reader, builder, tape, ctx)),
    };
    let desc = match tables.uper_type(tid) {
        Some(d) => *d,
        None => {
            let e = TracerError::decode(reader.pos(), format!("invalid TypeId {tid}"));
            return Err(fail_leaf(e, reader, builder, tape, ctx));
        }
    };
    let kind = match desc.type_kind() {
        Some(k) => k,
        None => {
            let e = TracerError::decode(reader.pos(), format!("invalid TypeKind {}", desc.kind));
            return Err(fail_leaf(e, reader, builder, tape, ctx));
        }
    };

    ctx.active_role = SpanRole::Value;

    match kind {
        TypeKind::Boolean => {
            decode_boolean(orig_tid, member_id, reader, builder, tape, ctx)
                .map(|id| (id, None))
                .map_err(|e| fail_leaf(e, reader, builder, tape, ctx))
        }
        TypeKind::Null => decode_null(orig_tid, member_id, reader, builder)
            .map(|id| (id, None))
            .map_err(|e| fail_leaf(e, reader, builder, tape, ctx)),
        TypeKind::Integer => {
            decode_integer(tables, orig_tid, &desc, member_id, reader, builder, tape, ctx)
                .map_err(|e| fail_leaf(e, reader, builder, tape, ctx))
        }
        TypeKind::Enumerated => decode_enumerated(
            tables, orig_tid, tid, &desc, member_id, reader, builder, tape, ctx,
        )
        .map_err(|e| fail_leaf(e, reader, builder, tape, ctx)),
        TypeKind::BitString => decode_bit_string(
            tables, orig_tid, &desc, member_id, reader, builder, tape, key_stack, depth, ctx,
        )
        .map(|id| (id, None)),
        TypeKind::OctetString => decode_octet_string(
            tables, orig_tid, &desc, member_id, reader, builder, tape, key_stack, depth, ctx,
        )
        .map(|id| (id, None)),
        TypeKind::ObjectIdentifier => {
            decode_oid(orig_tid, member_id, false, reader, builder, tape, ctx)
                .map(|id| (id, None))
                .map_err(|e| fail_leaf(e, reader, builder, tape, ctx))
        }
        TypeKind::RelativeOid => decode_oid(orig_tid, member_id, true, reader, builder, tape, ctx)
            .map(|id| (id, None))
            .map_err(|e| fail_leaf(e, reader, builder, tape, ctx)),
        TypeKind::Real | TypeKind::External | TypeKind::OtherString => {
            decode_unconstrained_raw_octets(orig_tid, member_id, reader, builder, tape, ctx)
                .map(|id| (id, None))
                .map_err(|e| fail_leaf(e, reader, builder, tape, ctx))
        }
        TypeKind::Utf8String => decode_utf8_string(orig_tid, member_id, reader, builder, tape, ctx)
            .map(|id| (id, None))
            .map_err(|e| fail_leaf(e, reader, builder, tape, ctx)),
        k if k.is_known_multiplier_string() => decode_known_multiplier_string(
            tables, orig_tid, &desc, k, member_id, reader, builder, tape, ctx,
        )
        .map(|id| (id, None))
        .map_err(|e| fail_leaf(e, reader, builder, tape, ctx)),
        TypeKind::Sequence | TypeKind::Set => decode_sequence(
            tables, orig_tid, tid, &desc, member_id, reader, builder, tape, key_stack, depth, ctx,
        )
        .map(|id| (id, None)),
        TypeKind::SequenceOf | TypeKind::SetOf => decode_sequence_of(
            tables, orig_tid, &desc, member_id, reader, builder, tape, key_stack, depth, ctx,
        )
        .map(|id| (id, None)),
        TypeKind::Choice => decode_choice(
            tables, orig_tid, &desc, member_id, reader, builder, tape, key_stack, depth, ctx,
        )
        .map(|id| (id, None)),
        TypeKind::OpenType => decode_open_type(
            tables,
            orig_tid,
            &desc,
            member_id,
            current_member_local_idx,
            reader,
            builder,
            tape,
            key_stack,
            depth,
            ctx,
        )
        .map(|id| (id, None)),
        TypeKind::Alias => unreachable!("resolve_alias already unwrapped Alias"),
        _ => {
            let e = TracerError::decode(reader.pos(), format!("unsupported TypeKind {kind:?}"));
            Err(fail_leaf(e, reader, builder, tape, ctx))
        }
    }
}

fn decode_boolean(
    tid: TypeId,
    member_id: MemberId,
    reader: &mut TracingBitReader<'_>,
    builder: &mut ValueBuilder,
    tape: &mut SpanTape,
    ctx: &mut DecodeContext<'_>,
) -> Result<NodeId, TracerError> {
    ctx.active_role = SpanRole::Value;
    let start = reader.pos();
    let val = reader.read_bit_raw()?;
    ctx.update_consumed(reader.pos());
    let node_id = builder.push_bool(tid, member_id, val);
    reader.record(tape, node_id, start, 1, SpanRole::Value);
    Ok(node_id)
}

fn decode_null(
    tid: TypeId,
    member_id: MemberId,
    reader: &TracingBitReader<'_>,
    builder: &mut ValueBuilder,
) -> Result<NodeId, TracerError> {
    let node_id = builder.push_null(tid, member_id);
    builder.record_span(node_id, reader.pos(), 0, SpanRole::Value);
    Ok(node_id)
}

#[allow(clippy::too_many_arguments)]
fn decode_integer(
    tables: &IrTables<'_>,
    tid: TypeId,
    desc: &UperTypeDesc,
    member_id: MemberId,
    reader: &mut TracingBitReader<'_>,
    builder: &mut ValueBuilder,
    tape: &mut SpanTape,
    ctx: &mut DecodeContext<'_>,
) -> Result<(NodeId, Option<i64>), TracerError> {
    let mark = tape.mark();
    let anchor = reader.pos();

    let in_ext = if desc.is_extensible() {
        ctx.active_role = SpanRole::ExtensionMarker;
        let bit = reader.read_bit(tape, NodeId::INVALID, SpanRole::ExtensionMarker)?;
        ctx.update_consumed(reader.pos());
        bit
    } else {
        false
    };

    if in_ext {
        let (node_id, key) =
            decode_unconstrained_int_body(tid, member_id, reader, builder, tape, ctx)?;
        tape.patch_from(mark, node_id);
        return Ok((node_id, key));
    }

    let regime = desc.regime().ok_or_else(|| {
        TracerError::decode(reader.pos(), format!("invalid UperRegime {}", desc.uper_regime))
    })?;

    let (node_id, key) = match regime {
        UperRegime::ZeroBits => {
            let (lb, _ub) = resolve_constrained_int_bounds(
                tables,
                desc.lb_or_aux,
                desc.range_or_ub,
                desc.payload_start,
            )?;
            let id = builder.push_int(tid, member_id, lb);
            if tape.mark() == mark {
                builder.record_span(id, anchor, 0, SpanRole::Value);
            }
            (id, i64::try_from(lb).ok())
        }
        UperRegime::ConstrainedBitField => {
            let (lb, ub) = resolve_constrained_int_bounds(
                tables,
                desc.lb_or_aux,
                desc.range_or_ub,
                desc.payload_start,
            )?;
            let offset = read_constrained_whole_offset(
                reader,
                tape,
                NodeId::INVALID,
                lb,
                ub,
                SpanRole::Value,
                ctx,
            )?;
            let val = lb.wrapping_add(offset as i128);
            (builder.push_int(tid, member_id, val), i64::try_from(val).ok())
        }
        UperRegime::SemiConstrained => {
            let lb = resolve_semi_constrained_lb(tables, desc.lb_or_aux, desc.payload_start)?;
            let len = read_unconstrained_small_length(
                reader,
                tape,
                NodeId::INVALID,
                SpanRole::LengthDeterminant,
                ctx,
            )?;
            if len == 0 {
                return Err(TracerError::decode(
                    reader.pos(),
                    "zero-length semi-constrained integer",
                ));
            }
            ctx.active_role = SpanRole::Value;
            let octets = reader.read_bytes(len, tape, NodeId::INVALID, SpanRole::Value)?;
            ctx.update_consumed(reader.pos());
            if let Some(off) = decode_unsigned_be_u128(&octets) {
                if let Some(val) = lb.checked_add_unsigned(off) {
                    (builder.push_int(tid, member_id, val), i64::try_from(val).ok())
                } else {
                    let big = semi_constrained_to_bigint_be(lb, &octets);
                    (builder.push_big_int(tid, member_id, &big), None)
                }
            } else {
                let big = semi_constrained_to_bigint_be(lb, &octets);
                (builder.push_big_int(tid, member_id, &big), None)
            }
        }
        UperRegime::Unconstrained => {
            decode_unconstrained_int_body(tid, member_id, reader, builder, tape, ctx)?
        }
        UperRegime::NormallySmall => {
            let v =
                read_normally_small_non_neg(reader, tape, NodeId::INVALID, SpanRole::Value, ctx)?;
            (builder.push_int(tid, member_id, i128::from(v)), Some(i64::from(v)))
        }
        other => {
            return Err(TracerError::decode(
                reader.pos(),
                format!("unexpected UperRegime {other:?} for INTEGER"),
            ));
        }
    };

    tape.patch_from(mark, node_id);
    Ok((node_id, key))
}

fn decode_unconstrained_int_body(
    tid: TypeId,
    member_id: MemberId,
    reader: &mut TracingBitReader<'_>,
    builder: &mut ValueBuilder,
    tape: &mut SpanTape,
    ctx: &mut DecodeContext<'_>,
) -> Result<(NodeId, Option<i64>), TracerError> {
    let len = read_unconstrained_small_length(
        reader,
        tape,
        NodeId::INVALID,
        SpanRole::LengthDeterminant,
        ctx,
    )?;
    if len == 0 {
        return Err(TracerError::decode(
            reader.pos(),
            "zero-length unconstrained integer",
        ));
    }
    ctx.active_role = SpanRole::Value;
    let octets = reader.read_bytes(len, tape, NodeId::INVALID, SpanRole::Value)?;
    ctx.update_consumed(reader.pos());
    if let Some(val) = decode_twos_complement_i128(&octets) {
        Ok((builder.push_int(tid, member_id, val), i64::try_from(val).ok()))
    } else {
        Ok((builder.push_big_int(tid, member_id, &octets), None))
    }
}

#[allow(clippy::too_many_arguments)]
fn decode_enumerated(
    tables: &IrTables<'_>,
    orig_tid: TypeId,
    resolved_tid: TypeId,
    desc: &UperTypeDesc,
    member_id: MemberId,
    reader: &mut TracingBitReader<'_>,
    builder: &mut ValueBuilder,
    tape: &mut SpanTape,
    ctx: &mut DecodeContext<'_>,
) -> Result<(NodeId, Option<i64>), TracerError> {
    let mark = tape.mark();
    let anchor = reader.pos();
    let aper_desc = tables
        .aper_type(resolved_tid)
        .ok_or_else(|| TracerError::decode(anchor, format!("invalid {resolved_tid}")))?;

    let in_ext = if desc.is_extensible() {
        ctx.active_role = SpanRole::ExtensionMarker;
        let bit = reader.read_bit(tape, NodeId::INVALID, SpanRole::ExtensionMarker)?;
        ctx.update_consumed(reader.pos());
        bit
    } else {
        false
    };

    let (value, wire_index) = if in_ext {
        let ext_idx =
            read_normally_small_non_neg(reader, tape, NodeId::INVALID, SpanRole::Value, ctx)?;
        let val = lookup_enum_by_wire(tables, aper_desc, ext_idx, true)
            .map_or(i64::from(ext_idx), |(_, entry, _)| entry.value);
        (val, ext_idx)
    } else {
        let root_count = usize::from(desc.payload_count);
        if root_count == 0 {
            return Err(TracerError::decode(
                reader.pos(),
                "ENUMERATED has 0 root items",
            ));
        }
        let wire_idx = if root_count == 1 {
            0u32
        } else {
            ctx.active_role = SpanRole::Value;
            let bw = u32::from(ceil_log2_u128(root_count as u128));
            let s = reader.pos();
            let v = reader.read_bits_u64(bw, tape, NodeId::INVALID, SpanRole::Value)? as u32;
            ctx.update_consumed(reader.pos());
            if (v as usize) >= root_count {
                return Err(TracerError::decode(
                    s,
                    format!("ENUMERATED constrained value offset {v} >= range {root_count}"),
                ));
            }
            v
        };
        let val = lookup_enum_by_wire(tables, aper_desc, wire_idx, false)
            .ok_or_else(|| {
                TracerError::decode(
                    anchor,
                    format!("ENUMERATED root wire index {wire_idx} out of bounds"),
                )
            })?
            .1
            .value;
        (val, wire_idx)
    };

    let node_id = builder.push_enum(orig_tid, member_id, value, wire_index, in_ext);
    if tape.mark() == mark {
        builder.record_span(node_id, anchor, 0, SpanRole::Value);
    } else {
        tape.patch_from(mark, node_id);
    }
    Ok((node_id, Some(value)))
}

#[allow(clippy::too_many_arguments)]
fn decode_bit_string(
    tables: &IrTables<'_>,
    tid: TypeId,
    desc: &UperTypeDesc,
    member_id: MemberId,
    reader: &mut TracingBitReader<'_>,
    builder: &mut ValueBuilder,
    tape: &mut SpanTape,
    key_stack: &mut Vec<KeyFrame>,
    depth: usize,
    ctx: &mut DecodeContext<'_>,
) -> Result<NodeId, PartialUnwind> {
    let mark = tape.mark();
    let anchor = reader.pos();

    let fail_outer = |e: TracerError,
                      reader: &TracingBitReader<'_>,
                      builder: &mut ValueBuilder,
                      tape: &mut SpanTape,
                      ctx: &mut DecodeContext<'_>|
     -> PartialUnwind {
        ctx.update_consumed(reader.pos());
        let unwind = record_error_node(tid, member_id, e, reader, builder, ctx);
        if let Some(err_node) = unwind.partial_node {
            tape.patch_from(mark, err_node);
        }
        unwind
    };

    let in_ext = if desc.is_extensible() {
        ctx.active_role = SpanRole::ExtensionMarker;
        let bit = match reader.read_bit(tape, NodeId::INVALID, SpanRole::ExtensionMarker) {
            Ok(b) => b,
            Err(e) => return Err(fail_outer(e, reader, builder, tape, ctx)),
        };
        ctx.update_consumed(reader.pos());
        bit
    } else {
        false
    };

    let contained_tid = if desc.payload_start != NO_PAYLOAD {
        Some(TypeId::new(desc.payload_start))
    } else {
        None
    };

    let has_size = TypeFlags::has(desc.flags, TypeFlags::HAS_SIZE_CONSTRAINT);
    let lb = desc.lb_or_aux.max(0) as u32;
    let ub = desc.range_or_ub;
    let is_fixed = has_size && lb == ub && ub < 65_536;
    let is_var_constrained = has_size && lb != ub && ub < 65_536;

    let payload_res: Result<(Vec<u8>, u32, Option<NodeId>), ContainingBitsErr> =
        if in_ext || (!is_fixed && !is_var_constrained) {
            if let Some(inner_tid) = contained_tid {
                decode_uper_unconstrained_bits_with_containing(
                    tables, inner_tid, reader, builder, tape, key_stack, depth, ctx,
                )
            } else {
                read_unconstrained_bits(reader, tape, NodeId::INVALID, ctx)
                    .map(|(b, bl, _)| (b, bl, None))
                    .map_err(ContainingBitsErr::Outer)
            }
        } else if is_fixed {
            if ub == 0 {
                Ok((Vec::new(), 0, None))
            } else {
                decode_contiguous_bits_payload_uper(
                    tables,
                    contained_tid,
                    ub,
                    reader,
                    builder,
                    tape,
                    key_stack,
                    depth,
                    ctx,
                )
            }
        } else {
            let off = match read_constrained_whole_offset(
                reader,
                tape,
                NodeId::INVALID,
                i128::from(lb),
                i128::from(ub),
                SpanRole::LengthDeterminant,
                ctx,
            ) {
                Ok(v) => v,
                Err(e) => return Err(fail_outer(e, reader, builder, tape, ctx)),
            };
            let n_bits = lb + (off as u32);
            decode_contiguous_bits_payload_uper(
                tables,
                contained_tid,
                n_bits,
                reader,
                builder,
                tape,
                key_stack,
                depth,
                ctx,
            )
        };

    match payload_res {
        Ok((raw_bytes, bit_len, containing_node)) => {
            let node_id =
                builder.push_bit_string(tid, member_id, &raw_bytes, bit_len, containing_node);
            if tape.mark() == mark {
                builder.record_span(node_id, anchor, 0, SpanRole::Value);
            } else {
                tape.patch_from(mark, node_id);
            }
            Ok(node_id)
        }
        Err(ContainingBitsErr::Outer(e)) => Err(fail_outer(e, reader, builder, tape, ctx)),
        Err(ContainingBitsErr::Inner {
            raw,
            bit_len,
            unwind,
        }) => {
            let node_id =
                builder.push_bit_string(tid, member_id, &raw, bit_len, unwind.partial_node);
            if tape.mark() == mark {
                builder.record_span(node_id, anchor, 0, SpanRole::Value);
            } else {
                tape.patch_from(mark, node_id);
            }
            if let Some(diag_idx) = ctx.active_unwind_diag {
                ctx.attach_diag_node(diag_idx, node_id);
            }
            Err(PartialUnwind::with_node(node_id, unwind.error))
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn decode_contiguous_bits_payload_uper(
    tables: &IrTables<'_>,
    contained_tid: Option<TypeId>,
    n_bits: u32,
    reader: &mut TracingBitReader<'_>,
    builder: &mut ValueBuilder,
    tape: &mut SpanTape,
    key_stack: &mut Vec<KeyFrame>,
    depth: usize,
    ctx: &mut DecodeContext<'_>,
) -> Result<(Vec<u8>, u32, Option<NodeId>), ContainingBitsErr> {
    if n_bits == 0 {
        return Ok((Vec::new(), 0, None));
    }
    let start = reader.pos();
    if let Some(inner_tid) = contained_tid {
        ctx.active_role = SpanRole::Value;
        let raw = reader
            .peek_packed_bits(start, n_bits)
            .map_err(ContainingBitsErr::Outer)?;
        let mut sub = reader
            .sub_reader(start, n_bits)
            .map_err(ContainingBitsErr::Outer)?;
        let total_bits = (reader.data().len() as u32).saturating_mul(8);
        ctx.push_container(start, start + n_bits);
        let diag_mark = ctx.diagnostics.len();
        let mut inner_keys = Vec::new();
        let _ = key_stack;

        // X.691 §11.1.3.2: UPER BIT STRING (CONTAINING T) has NO trailing octet padding.
        match decode_type(
            tables,
            inner_tid,
            MemberId::INVALID,
            None,
            None,
            &mut sub,
            builder,
            tape,
            &mut inner_keys,
            depth + 1,
            ctx,
        ) {
            Ok((inner_id, _)) => {
                match sub.consume_outermost_padding_diag(tape, NodeId::INVALID, true, ctx) {
                    Ok(()) => {
                        ctx.pop_container();
                        let _ = reader.advance(n_bits);
                        ctx.update_consumed(reader.pos());
                        return Ok((raw, n_bits, Some(inner_id)));
                    }
                    Err(e) => {
                        if ctx.diagnostics.len() == diag_mark {
                            ctx.record_tracer_error(&e, reader.data(), total_bits, Some(inner_id));
                        }
                        if ctx.is_tolerant() {
                            ctx.downgrade_from_to_warning(diag_mark);
                            ctx.pop_container();
                            let _ = reader.advance(n_bits);
                            ctx.update_consumed(reader.pos());
                            return Ok((raw, n_bits, Some(inner_id)));
                        }
                        ctx.pop_container();
                        return Err(ContainingBitsErr::Inner {
                            raw,
                            bit_len: n_bits,
                            unwind: PartialUnwind::with_node(inner_id, e),
                        });
                    }
                }
            }
            Err(unwind) => {
                if ctx.is_tolerant() {
                    let inner_node = if let Some(n) = unwind.partial_node {
                        if ctx.diagnostics.len() == diag_mark {
                            ctx.record_tracer_error(
                                &unwind.error,
                                reader.data(),
                                total_bits,
                                Some(n),
                            );
                        }
                        n
                    } else {
                        push_error_node(
                            inner_tid,
                            MemberId::INVALID,
                            &unwind.error,
                            &sub,
                            builder,
                            ctx,
                        )
                    };
                    ctx.downgrade_from_to_warning(diag_mark);
                    ctx.pop_container();
                    let _ = reader.advance(n_bits);
                    ctx.update_consumed(reader.pos());
                    return Ok((raw, n_bits, Some(inner_node)));
                }
                let unwind = if let Some(n) = unwind.partial_node {
                    if ctx.diagnostics.len() == diag_mark {
                        ctx.record_tracer_error(
                            &unwind.error,
                            reader.data(),
                            total_bits,
                            Some(n),
                        );
                    }
                    unwind
                } else {
                    record_error_node(
                        inner_tid,
                        MemberId::INVALID,
                        unwind.error,
                        &sub,
                        builder,
                        ctx,
                    )
                };
                ctx.pop_container();
                return Err(ContainingBitsErr::Inner {
                    raw,
                    bit_len: n_bits,
                    unwind,
                });
            }
        }
    }
    ctx.active_role = SpanRole::Value;
    let bytes = reader
        .read_packed_bits_raw(n_bits)
        .map_err(ContainingBitsErr::Outer)?;
    reader.record(tape, NodeId::INVALID, start, n_bits, SpanRole::Value);
    ctx.update_consumed(reader.pos());
    Ok((bytes, n_bits, None))
}

#[allow(clippy::too_many_arguments)]
fn decode_uper_unconstrained_bits_with_containing(
    tables: &IrTables<'_>,
    inner_tid: TypeId,
    reader: &mut TracingBitReader<'_>,
    builder: &mut ValueBuilder,
    tape: &mut SpanTape,
    key_stack: &mut Vec<KeyFrame>,
    depth: usize,
    ctx: &mut DecodeContext<'_>,
) -> Result<(Vec<u8>, u32, Option<NodeId>), ContainingBitsErr> {
    match read_unconstrained_length_chunk(
        reader,
        tape,
        NodeId::INVALID,
        SpanRole::LengthDeterminant,
        ctx,
    )
    .map_err(ContainingBitsErr::Outer)?
    {
        LengthChunk::Final(n) => {
            let n_u32 = u32::try_from(n).map_err(|_| {
                ContainingBitsErr::Outer(TracerError::decode(
                    reader.pos(),
                    "bit string length exceeds u32",
                ))
            })?;
            decode_contiguous_bits_payload_uper(
                tables,
                Some(inner_tid),
                n_u32,
                reader,
                builder,
                tape,
                key_stack,
                depth,
                ctx,
            )
        }
        LengthChunk::Fragment(first_n) => {
            ctx.active_role = SpanRole::Value;
            let mut out = reader
                .read_bytes(first_n / 8, tape, NodeId::INVALID, SpanRole::Value)
                .map_err(ContainingBitsErr::Outer)?;
            ctx.update_consumed(reader.pos());
            let mut total_bits = first_n as u32;
            loop {
                match read_unconstrained_length_chunk(
                    reader,
                    tape,
                    NodeId::INVALID,
                    SpanRole::LengthDeterminant,
                    ctx,
                )
                .map_err(ContainingBitsErr::Outer)?
                {
                    LengthChunk::Final(n) => {
                        let n_u32 = u32::try_from(n).map_err(|_| {
                            ContainingBitsErr::Outer(TracerError::decode(
                                reader.pos(),
                                "bit string tail length exceeds u32",
                            ))
                        })?;
                        if n_u32 > 0 {
                            ctx.active_role = SpanRole::Value;
                            let start = reader.pos();
                            let tail = reader
                                .read_packed_bits_raw(n_u32)
                                .map_err(ContainingBitsErr::Outer)?;
                            reader.record(tape, NodeId::INVALID, start, n_u32, SpanRole::Value);
                            ctx.update_consumed(reader.pos());
                            out.extend(tail);
                            total_bits = total_bits.checked_add(n_u32).ok_or_else(|| {
                                ContainingBitsErr::Outer(TracerError::decode(
                                    start,
                                    "bit string total length exceeds u32",
                                ))
                            })?;
                        }
                        break;
                    }
                    LengthChunk::Fragment(n) => {
                        ctx.active_role = SpanRole::Value;
                        out.extend(
                            reader
                                .read_bytes(n / 8, tape, NodeId::INVALID, SpanRole::Value)
                                .map_err(ContainingBitsErr::Outer)?,
                        );
                        ctx.update_consumed(reader.pos());
                        total_bits = total_bits.checked_add(n as u32).ok_or_else(|| {
                            ContainingBitsErr::Outer(TracerError::decode(
                                reader.pos(),
                                "bit string total length exceeds u32",
                            ))
                        })?;
                    }
                }
            }
            let inner = try_decode_unrecorded_inner_uper(
                tables,
                inner_tid,
                &out,
                total_bits,
                builder,
                true,
                depth + 1,
                ctx.mode,
            );
            Ok((out, total_bits, inner))
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn try_decode_unrecorded_inner_uper(
    tables: &IrTables<'_>,
    inner_tid: TypeId,
    raw: &[u8],
    bit_len: u32,
    builder: &mut ValueBuilder,
    bit_string_uper: bool,
    depth: usize,
    mode: DecodeMode,
) -> Option<NodeId> {
    let mut trial_reader = TracingBitReader::new_unrecorded(raw, bit_len);
    let mut trial_builder = ValueBuilder::new();
    let mut trial_tape = SpanTape::new();
    let mut trial_keys = Vec::new();
    let mut trial_ctx = DecodeContext::new(mode, tables);
    let ok = decode_type(
        tables,
        inner_tid,
        MemberId::INVALID,
        None,
        None,
        &mut trial_reader,
        &mut trial_builder,
        &mut trial_tape,
        &mut trial_keys,
        depth,
        &mut trial_ctx,
    )
    .ok()
    .and_then(|(id, _)| {
        trial_reader
            .consume_outermost_padding_diag(&mut trial_tape, id, bit_string_uper, &mut trial_ctx)
            .ok()
    })
    .is_some();
    if !ok {
        return None;
    }
    let mut real_reader = TracingBitReader::new_unrecorded(raw, bit_len);
    let mut dummy_tape = SpanTape::new();
    let mut real_keys = Vec::new();
    let mut real_ctx = DecodeContext::new(mode, tables);
    decode_type(
        tables,
        inner_tid,
        MemberId::INVALID,
        None,
        None,
        &mut real_reader,
        builder,
        &mut dummy_tape,
        &mut real_keys,
        depth,
        &mut real_ctx,
    )
    .ok()
    .map(|(id, _)| id)
}

#[allow(clippy::too_many_arguments)]
fn decode_octet_string(
    tables: &IrTables<'_>,
    tid: TypeId,
    desc: &UperTypeDesc,
    member_id: MemberId,
    reader: &mut TracingBitReader<'_>,
    builder: &mut ValueBuilder,
    tape: &mut SpanTape,
    key_stack: &mut Vec<KeyFrame>,
    depth: usize,
    ctx: &mut DecodeContext<'_>,
) -> Result<NodeId, PartialUnwind> {
    let mark = tape.mark();
    let anchor = reader.pos();

    let fail_outer = |e: TracerError,
                      reader: &TracingBitReader<'_>,
                      builder: &mut ValueBuilder,
                      tape: &mut SpanTape,
                      ctx: &mut DecodeContext<'_>|
     -> PartialUnwind {
        ctx.update_consumed(reader.pos());
        let unwind = record_error_node(tid, member_id, e, reader, builder, ctx);
        if let Some(err_node) = unwind.partial_node {
            tape.patch_from(mark, err_node);
        }
        unwind
    };

    let in_ext = if desc.is_extensible() {
        ctx.active_role = SpanRole::ExtensionMarker;
        let bit = match reader.read_bit(tape, NodeId::INVALID, SpanRole::ExtensionMarker) {
            Ok(b) => b,
            Err(e) => return Err(fail_outer(e, reader, builder, tape, ctx)),
        };
        ctx.update_consumed(reader.pos());
        bit
    } else {
        false
    };

    let contained_tid = if desc.payload_start != NO_PAYLOAD {
        Some(TypeId::new(desc.payload_start))
    } else {
        None
    };

    let regime = match desc.regime() {
        Some(r) => r,
        None => {
            let e = TracerError::decode(
                reader.pos(),
                format!("invalid UperRegime {}", desc.uper_regime),
            );
            return Err(fail_outer(e, reader, builder, tape, ctx));
        }
    };

    let payload_res: Result<(Vec<u8>, Option<NodeId>), ContainingOctetsErr> =
        if in_ext || regime == UperRegime::VariableUnconstrained {
            if let Some(inner_tid) = contained_tid {
                decode_uper_unconstrained_octets_with_containing(
                    tables, inner_tid, reader, builder, tape, key_stack, depth, ctx,
                )
            } else {
                read_unconstrained_octets(
                    reader,
                    tape,
                    NodeId::INVALID,
                    SpanRole::LengthDeterminant,
                    SpanRole::Value,
                    ctx,
                )
                .map(|(b, _)| (b, None))
                .map_err(ContainingOctetsErr::Outer)
            }
        } else {
            match regime {
                UperRegime::ZeroBits => Ok((Vec::new(), None)),
                UperRegime::FixedSize => {
                    let n = desc.range_or_ub as usize;
                    decode_contiguous_octets_payload_uper(
                        tables,
                        contained_tid,
                        n,
                        reader,
                        builder,
                        tape,
                        key_stack,
                        depth,
                        ctx,
                    )
                }
                UperRegime::VariableConstrained => {
                    let lb = i128::from(desc.lb_or_aux);
                    let ub = i128::from(desc.range_or_ub);
                    let off = match read_constrained_whole_offset(
                        reader,
                        tape,
                        NodeId::INVALID,
                        lb,
                        ub,
                        SpanRole::LengthDeterminant,
                        ctx,
                    ) {
                        Ok(v) => v,
                        Err(e) => return Err(fail_outer(e, reader, builder, tape, ctx)),
                    };
                    let n = (lb + off as i128) as usize;
                    decode_contiguous_octets_payload_uper(
                        tables,
                        contained_tid,
                        n,
                        reader,
                        builder,
                        tape,
                        key_stack,
                        depth,
                        ctx,
                    )
                }
                other => {
                    let e = TracerError::decode(
                        reader.pos(),
                        format!("unexpected UperRegime {other:?} for OCTET STRING"),
                    );
                    return Err(fail_outer(e, reader, builder, tape, ctx));
                }
            }
        };

    match payload_res {
        Ok((raw_bytes, containing_node)) => {
            let node_id = builder.push_octet_string(tid, member_id, &raw_bytes, containing_node);
            if tape.mark() == mark {
                builder.record_span(node_id, anchor, 0, SpanRole::Value);
            } else {
                tape.patch_from(mark, node_id);
            }
            Ok(node_id)
        }
        Err(ContainingOctetsErr::Outer(e)) => Err(fail_outer(e, reader, builder, tape, ctx)),
        Err(ContainingOctetsErr::Inner { raw, unwind }) => {
            let node_id = builder.push_octet_string(tid, member_id, &raw, unwind.partial_node);
            if tape.mark() == mark {
                builder.record_span(node_id, anchor, 0, SpanRole::Value);
            } else {
                tape.patch_from(mark, node_id);
            }
            if let Some(diag_idx) = ctx.active_unwind_diag {
                ctx.attach_diag_node(diag_idx, node_id);
            }
            Err(PartialUnwind::with_node(node_id, unwind.error))
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn decode_contiguous_octets_payload_uper(
    tables: &IrTables<'_>,
    contained_tid: Option<TypeId>,
    n_bytes: usize,
    reader: &mut TracingBitReader<'_>,
    builder: &mut ValueBuilder,
    tape: &mut SpanTape,
    key_stack: &mut Vec<KeyFrame>,
    depth: usize,
    ctx: &mut DecodeContext<'_>,
) -> Result<(Vec<u8>, Option<NodeId>), ContainingOctetsErr> {
    if n_bytes == 0 {
        return Ok((Vec::new(), None));
    }
    let n_bits = u32::try_from(n_bytes.saturating_mul(8)).map_err(|_| {
        ContainingOctetsErr::Outer(TracerError::decode(
            reader.pos(),
            "octet string exceeds u32 bits",
        ))
    })?;
    let start = reader.pos();
    if let Some(inner_tid) = contained_tid {
        ctx.active_role = SpanRole::Value;
        let raw = reader
            .peek_packed_bits(start, n_bits)
            .map_err(ContainingOctetsErr::Outer)?;
        let mut sub = reader
            .sub_reader(start, n_bits)
            .map_err(ContainingOctetsErr::Outer)?;
        let total_bits = (reader.data().len() as u32).saturating_mul(8);
        ctx.push_container(start, start + n_bits);
        let diag_mark = ctx.diagnostics.len();
        let mut inner_keys = Vec::new();
        let _ = key_stack;

        // X.691 §11.1.3.1: OCTET STRING (CONTAINING T) IS padded to octets.
        match decode_type(
            tables,
            inner_tid,
            MemberId::INVALID,
            None,
            None,
            &mut sub,
            builder,
            tape,
            &mut inner_keys,
            depth + 1,
            ctx,
        ) {
            Ok((inner_id, _)) => {
                match sub.consume_outermost_padding_diag(tape, NodeId::INVALID, false, ctx) {
                    Ok(()) => {
                        ctx.pop_container();
                        let _ = reader.advance(n_bits);
                        ctx.update_consumed(reader.pos());
                        return Ok((raw, Some(inner_id)));
                    }
                    Err(e) => {
                        if ctx.diagnostics.len() == diag_mark {
                            ctx.record_tracer_error(&e, reader.data(), total_bits, Some(inner_id));
                        }
                        if ctx.is_tolerant() {
                            ctx.downgrade_from_to_warning(diag_mark);
                            ctx.pop_container();
                            let _ = reader.advance(n_bits);
                            ctx.update_consumed(reader.pos());
                            return Ok((raw, Some(inner_id)));
                        }
                        ctx.pop_container();
                        return Err(ContainingOctetsErr::Inner {
                            raw,
                            unwind: PartialUnwind::with_node(inner_id, e),
                        });
                    }
                }
            }
            Err(unwind) => {
                if ctx.is_tolerant() {
                    let inner_node = if let Some(n) = unwind.partial_node {
                        if ctx.diagnostics.len() == diag_mark {
                            ctx.record_tracer_error(
                                &unwind.error,
                                reader.data(),
                                total_bits,
                                Some(n),
                            );
                        }
                        n
                    } else {
                        push_error_node(
                            inner_tid,
                            MemberId::INVALID,
                            &unwind.error,
                            &sub,
                            builder,
                            ctx,
                        )
                    };
                    ctx.downgrade_from_to_warning(diag_mark);
                    ctx.pop_container();
                    let _ = reader.advance(n_bits);
                    ctx.update_consumed(reader.pos());
                    return Ok((raw, Some(inner_node)));
                }
                let unwind = if let Some(n) = unwind.partial_node {
                    if ctx.diagnostics.len() == diag_mark {
                        ctx.record_tracer_error(
                            &unwind.error,
                            reader.data(),
                            total_bits,
                            Some(n),
                        );
                    }
                    unwind
                } else {
                    record_error_node(
                        inner_tid,
                        MemberId::INVALID,
                        unwind.error,
                        &sub,
                        builder,
                        ctx,
                    )
                };
                ctx.pop_container();
                return Err(ContainingOctetsErr::Inner { raw, unwind });
            }
        }
    }
    ctx.active_role = SpanRole::Value;
    let bytes = reader
        .read_bytes(n_bytes, tape, NodeId::INVALID, SpanRole::Value)
        .map_err(ContainingOctetsErr::Outer)?;
    ctx.update_consumed(reader.pos());
    Ok((bytes, None))
}

#[allow(clippy::too_many_arguments)]
fn decode_uper_unconstrained_octets_with_containing(
    tables: &IrTables<'_>,
    inner_tid: TypeId,
    reader: &mut TracingBitReader<'_>,
    builder: &mut ValueBuilder,
    tape: &mut SpanTape,
    key_stack: &mut Vec<KeyFrame>,
    depth: usize,
    ctx: &mut DecodeContext<'_>,
) -> Result<(Vec<u8>, Option<NodeId>), ContainingOctetsErr> {
    match read_unconstrained_length_chunk(
        reader,
        tape,
        NodeId::INVALID,
        SpanRole::LengthDeterminant,
        ctx,
    )
    .map_err(ContainingOctetsErr::Outer)?
    {
        LengthChunk::Final(n) => decode_contiguous_octets_payload_uper(
            tables,
            Some(inner_tid),
            n,
            reader,
            builder,
            tape,
            key_stack,
            depth,
            ctx,
        ),
        LengthChunk::Fragment(first_n) => {
            ctx.active_role = SpanRole::Value;
            let mut out = reader
                .read_bytes(first_n, tape, NodeId::INVALID, SpanRole::Value)
                .map_err(ContainingOctetsErr::Outer)?;
            ctx.update_consumed(reader.pos());
            loop {
                match read_unconstrained_length_chunk(
                    reader,
                    tape,
                    NodeId::INVALID,
                    SpanRole::LengthDeterminant,
                    ctx,
                )
                .map_err(ContainingOctetsErr::Outer)?
                {
                    LengthChunk::Final(n) => {
                        if n > 0 {
                            ctx.active_role = SpanRole::Value;
                            out.extend(
                                reader
                                    .read_bytes(n, tape, NodeId::INVALID, SpanRole::Value)
                                    .map_err(ContainingOctetsErr::Outer)?,
                            );
                            ctx.update_consumed(reader.pos());
                        }
                        break;
                    }
                    LengthChunk::Fragment(n) => {
                        ctx.active_role = SpanRole::Value;
                        out.extend(
                            reader
                                .read_bytes(n, tape, NodeId::INVALID, SpanRole::Value)
                                .map_err(ContainingOctetsErr::Outer)?,
                        );
                        ctx.update_consumed(reader.pos());
                    }
                }
            }
            let inner = try_decode_unrecorded_inner_uper(
                tables,
                inner_tid,
                &out,
                (out.len() * 8) as u32,
                builder,
                false,
                depth + 1,
                ctx.mode,
            );
            Ok((out, inner))
        }
    }
}

fn decode_oid(
    tid: TypeId,
    member_id: MemberId,
    relative: bool,
    reader: &mut TracingBitReader<'_>,
    builder: &mut ValueBuilder,
    tape: &mut SpanTape,
    ctx: &mut DecodeContext<'_>,
) -> Result<NodeId, TracerError> {
    let mark = tape.mark();
    let start = reader.pos();
    let (raw, _) = read_unconstrained_octets(
        reader,
        tape,
        NodeId::INVALID,
        SpanRole::LengthDeterminant,
        SpanRole::Value,
        ctx,
    )?;
    ctx.active_role = SpanRole::Value;
    let dotted = decode_ber_oid(&raw, relative, start)?;
    let node_id = builder.push_oid(tid, member_id, &dotted);
    tape.patch_from(mark, node_id);
    Ok(node_id)
}

fn decode_unconstrained_raw_octets(
    tid: TypeId,
    member_id: MemberId,
    reader: &mut TracingBitReader<'_>,
    builder: &mut ValueBuilder,
    tape: &mut SpanTape,
    ctx: &mut DecodeContext<'_>,
) -> Result<NodeId, TracerError> {
    let mark = tape.mark();
    let (raw, _) = read_unconstrained_octets(
        reader,
        tape,
        NodeId::INVALID,
        SpanRole::LengthDeterminant,
        SpanRole::Value,
        ctx,
    )?;
    let node_id = builder.push_octet_string(tid, member_id, &raw, None);
    tape.patch_from(mark, node_id);
    Ok(node_id)
}

fn decode_utf8_string(
    tid: TypeId,
    member_id: MemberId,
    reader: &mut TracingBitReader<'_>,
    builder: &mut ValueBuilder,
    tape: &mut SpanTape,
    ctx: &mut DecodeContext<'_>,
) -> Result<NodeId, TracerError> {
    let mark = tape.mark();
    let start = reader.pos();
    let (raw, _) = read_unconstrained_octets(
        reader,
        tape,
        NodeId::INVALID,
        SpanRole::LengthDeterminant,
        SpanRole::Value,
        ctx,
    )?;
    ctx.active_role = SpanRole::Value;
    let text = String::from_utf8(raw)
        .map_err(|e| TracerError::decode(start, format!("invalid UTF8String bytes: {e}")))?;
    let node_id = builder.push_str(tid, member_id, &text);
    tape.patch_from(mark, node_id);
    Ok(node_id)
}

#[allow(clippy::too_many_arguments)]
fn decode_known_multiplier_string(
    tables: &IrTables<'_>,
    tid: TypeId,
    desc: &UperTypeDesc,
    kind: TypeKind,
    member_id: MemberId,
    reader: &mut TracingBitReader<'_>,
    builder: &mut ValueBuilder,
    tape: &mut SpanTape,
    ctx: &mut DecodeContext<'_>,
) -> Result<NodeId, TracerError> {
    let mark = tape.mark();
    let anchor = reader.pos();

    let in_ext = if desc.is_extensible() {
        ctx.active_role = SpanRole::ExtensionMarker;
        let bit = reader.read_bit(tape, NodeId::INVALID, SpanRole::ExtensionMarker)?;
        ctx.update_consumed(reader.pos());
        bit
    } else {
        false
    };

    let b_u = u32::from(desc.bit_width);
    let compacted = TypeFlags::has(desc.flags, TypeFlags::COMPACT_ALPHA);
    let regime = desc.regime().ok_or_else(|| {
        TracerError::decode(reader.pos(), format!("invalid UperRegime {}", desc.uper_regime))
    })?;

    let mut out = String::new();
    let read_chars = |count: usize,
                      reader: &mut TracingBitReader<'_>,
                      tape: &mut SpanTape,
                      out: &mut String,
                      ctx: &mut DecodeContext<'_>|
     -> Result<(), TracerError> {
        if count == 0 {
            return Ok(());
        }
        ctx.active_role = SpanRole::Value;
        let chunk_start = reader.pos();
        for _ in 0..count {
            let c_pos = reader.pos();
            let raw_val = if b_u == 0 {
                0u32
            } else {
                reader.read_bits_u64_raw(b_u)? as u32
            };
            let ch =
                decode_char_codepoint(tables, kind, desc.payload_start, compacted, raw_val, c_pos)?;
            out.push(ch);
        }
        let bit_len = (count as u32).saturating_mul(b_u);
        reader.record(tape, NodeId::INVALID, chunk_start, bit_len, SpanRole::Value);
        ctx.update_consumed(reader.pos());
        Ok(())
    };

    if in_ext || regime == UperRegime::VariableUnconstrained {
        loop {
            match read_unconstrained_length_chunk(
                reader,
                tape,
                NodeId::INVALID,
                SpanRole::LengthDeterminant,
                ctx,
            )? {
                LengthChunk::Final(n) => {
                    read_chars(n, reader, tape, &mut out, ctx)?;
                    break;
                }
                LengthChunk::Fragment(n) => {
                    read_chars(n, reader, tape, &mut out, ctx)?;
                }
            }
        }
    } else {
        match regime {
            UperRegime::ZeroBits => {}
            UperRegime::FixedSize => {
                let n = desc.range_or_ub as usize;
                read_chars(n, reader, tape, &mut out, ctx)?;
            }
            UperRegime::VariableConstrained => {
                let lb = i128::from(desc.lb_or_aux);
                let ub = i128::from(desc.range_or_ub);
                let off = read_constrained_whole_offset(
                    reader,
                    tape,
                    NodeId::INVALID,
                    lb,
                    ub,
                    SpanRole::LengthDeterminant,
                    ctx,
                )?;
                let n = (lb + off as i128) as usize;
                read_chars(n, reader, tape, &mut out, ctx)?;
            }
            other => {
                return Err(TracerError::decode(
                    reader.pos(),
                    format!("unexpected UperRegime {other:?} for {kind:?}"),
                ));
            }
        }
    }

    let node_id = builder.push_str(tid, member_id, &out);
    if tape.mark() == mark {
        builder.record_span(node_id, anchor, 0, SpanRole::Value);
    } else {
        tape.patch_from(mark, node_id);
    }
    Ok(node_id)
}

#[allow(clippy::too_many_arguments)]
fn decode_sequence(
    tables: &IrTables<'_>,
    orig_tid: TypeId,
    resolved_tid: TypeId,
    desc: &UperTypeDesc,
    member_id: MemberId,
    reader: &mut TracingBitReader<'_>,
    builder: &mut ValueBuilder,
    tape: &mut SpanTape,
    key_stack: &mut Vec<KeyFrame>,
    depth: usize,
    ctx: &mut DecodeContext<'_>,
) -> Result<NodeId, PartialUnwind> {
    let seq_node = builder.begin_sequence(orig_tid, member_id);
    ctx.set_top_frame_node(seq_node);
    let anchor = reader.pos();
    let mark = tape.mark();

    let mut children = Vec::with_capacity(usize::from(desc.payload_count));
    let mut unknown_extensions = Vec::new();
    let mut unknown_ext_bitmap_len = 0u32;

    let finalize = |builder: &mut ValueBuilder,
                        tape: &SpanTape,
                        children: &[NodeId],
                        unknown_ext_bitmap_len: u32,
                        unknown_extensions: &[NodeId]| {
        builder.finish_sequence(
            seq_node,
            children,
            unknown_ext_bitmap_len,
            unknown_extensions,
        );
        if tape.mark() == mark {
            builder.record_span(seq_node, anchor, 0, SpanRole::Value);
        }
    };

    let aper_desc = match tables.aper_type(resolved_tid) {
        Some(d) => d,
        None => {
            let e = TracerError::decode(anchor, format!("invalid {resolved_tid}"));
            let eu = record_error_node(orig_tid, member_id, e, reader, builder, ctx);
            if let Some(en) = eu.partial_node {
                children.push(en);
            }
            finalize(builder, tape, &children, 0, &[]);
            return Err(PartialUnwind::with_node(seq_node, eu.error));
        }
    };

    // 1. Extension marker bit (X.691 §19.1)
    let has_ext = if desc.is_extensible() {
        ctx.active_role = SpanRole::ExtensionMarker;
        match reader.read_bit(tape, seq_node, SpanRole::ExtensionMarker) {
            Ok(b) => {
                ctx.update_consumed(reader.pos());
                b
            }
            Err(e) => {
                let eu = record_error_node(orig_tid, member_id, e, reader, builder, ctx);
                if let Some(en) = eu.partial_node {
                    children.push(en);
                }
                finalize(builder, tape, &children, 0, &[]);
                return Err(PartialUnwind::with_node(seq_node, eu.error));
            }
        }
    } else {
        false
    };

    // 2. Root OPTIONAL/DEFAULT preamble bitmap (X.691 §19.2–§19.3)
    let preamble_count = count_root_preamble_bits(tables, aper_desc);
    let preamble_bits_res: Result<Vec<bool>, TracerError> = if preamble_count == 0 {
        Ok(Vec::new())
    } else if preamble_count < 65_536 {
        ctx.active_role = SpanRole::PreambleBitmap;
        let bm_start = reader.pos();
        reader.read_bitmap_raw(preamble_count).inspect(|_| {
            reader.record(
                tape,
                seq_node,
                bm_start,
                preamble_count as u32,
                SpanRole::PreambleBitmap,
            );
            ctx.update_consumed(reader.pos());
        })
    } else {
        (|| {
            let mut all = Vec::with_capacity(preamble_count);
            loop {
                match read_unconstrained_length_chunk(
                    reader,
                    tape,
                    seq_node,
                    SpanRole::LengthDeterminant,
                    ctx,
                )? {
                    LengthChunk::Final(n) => {
                        if n > 0 {
                            ctx.active_role = SpanRole::PreambleBitmap;
                            let s = reader.pos();
                            all.extend(reader.read_bitmap_raw(n)?);
                            reader.record(tape, seq_node, s, n as u32, SpanRole::PreambleBitmap);
                            ctx.update_consumed(reader.pos());
                        }
                        break;
                    }
                    LengthChunk::Fragment(n) => {
                        ctx.active_role = SpanRole::PreambleBitmap;
                        let s = reader.pos();
                        all.extend(reader.read_bitmap_raw(n)?);
                        reader.record(tape, seq_node, s, n as u32, SpanRole::PreambleBitmap);
                        ctx.update_consumed(reader.pos());
                    }
                }
            }
            Ok(all)
        })()
    };

    let preamble_bits = match preamble_bits_res {
        Ok(bits) => bits,
        Err(e) => {
            let eu = record_error_node(orig_tid, member_id, e, reader, builder, ctx);
            if let Some(en) = eu.partial_node {
                children.push(en);
            }
            finalize(builder, tape, &children, 0, &[]);
            return Err(PartialUnwind::with_node(seq_node, eu.error));
        }
    };

    let total_members = usize::from(desc.payload_count) + usize::from(desc.ext_count);
    key_stack.push(KeyFrame {
        member_keys: vec![None; total_members],
        unique_key: None,
    });

    let body_res: Result<(), PartialUnwind> = (|| {
        // 3. Root components
        let mut preamble_idx = 0usize;
        let base = desc.payload_start as usize;

        for local_idx in 0..usize::from(desc.payload_count) {
            let mid = MemberId::new((base + local_idx) as u32);
            let member = match tables.member(mid) {
                Some(m) => *m,
                None => {
                    let e = TracerError::decode(reader.pos(), format!("invalid {mid}"));
                    let eu = record_error_node(orig_tid, mid, e, reader, builder, ctx);
                    if let Some(en) = eu.partial_node {
                        children.push(en);
                    }
                    return Err(PartialUnwind::raw(eu.error));
                }
            };
            let present = if member.has_preamble_bit() {
                let b = preamble_bits.get(preamble_idx).copied().unwrap_or(false);
                preamble_idx += 1;
                b
            } else {
                true
            };
            if present {
                match decode_type(
                    tables,
                    member.type_id,
                    mid,
                    Some(local_idx),
                    None,
                    reader,
                    builder,
                    tape,
                    key_stack,
                    depth + 1,
                    ctx,
                ) {
                    Ok((child_id, key_opt)) => {
                        record_member_key(key_opt, local_idx, member.flags, key_stack);
                        children.push(child_id);
                    }
                    Err(unwind) => {
                        if let Some(partial) = unwind.partial_node {
                            children.push(partial);
                        }
                        return Err(PartialUnwind::raw(unwind.error));
                    }
                }
            }
        }

        // 4. Extension additions (X.691 §19.6–§19.9)
        if has_ext {
            let ext_bitmap = match read_ext_bitmap_uper(reader, tape, seq_node, ctx) {
                Ok(bm) => bm,
                Err(e) => {
                    let eu = record_error_node(orig_tid, member_id, e, reader, builder, ctx);
                    if let Some(en) = eu.partial_node {
                        children.push(en);
                    }
                    return Err(PartialUnwind::raw(eu.error));
                }
            };
            let ext_slots = match collect_ext_slots(
                tables,
                desc.payload_start,
                desc.payload_count,
                desc.ext_count,
            ) {
                Ok(slots) => slots,
                Err(e) => {
                    let eu = record_error_node(orig_tid, member_id, e, reader, builder, ctx);
                    if let Some(en) = eu.partial_node {
                        children.push(en);
                    }
                    return Err(PartialUnwind::raw(eu.error));
                }
            };

            for (slot_idx, &is_present) in ext_bitmap.iter().enumerate() {
                if !is_present {
                    continue;
                }
                if let Some(slot) = ext_slots.get(slot_idx) {
                    match *slot {
                        ExtSlot::Single {
                            member_id: ext_mid,
                            member,
                        } => {
                            let local_idx = ext_mid.index() - base;
                            match decode_uper_open_type_ext_single(
                                tables,
                                seq_node,
                                member.type_id,
                                ext_mid,
                                local_idx,
                                reader,
                                builder,
                                tape,
                                key_stack,
                                depth + 1,
                                ctx,
                            ) {
                                Ok((child_id, key_opt)) => {
                                    record_member_key(key_opt, local_idx, member.flags, key_stack);
                                    children.push(child_id);
                                }
                                Err(unwind) => {
                                    if let Some(partial) = unwind.partial_node {
                                        children.push(partial);
                                    }
                                    return Err(PartialUnwind::raw(unwind.error));
                                }
                            }
                        }
                        ExtSlot::Group { group, .. } => {
                            if let Err(unwind) = decode_uper_open_type_ext_group(
                                tables,
                                seq_node,
                                base,
                                group,
                                reader,
                                builder,
                                tape,
                                key_stack,
                                &mut children,
                                depth + 1,
                                ctx,
                            ) {
                                if let Some(partial) = unwind.partial_node {
                                    children.push(partial);
                                }
                                return Err(PartialUnwind::raw(unwind.error));
                            }
                        }
                    }
                } else {
                    let unk_mark = tape.mark();
                    match read_unconstrained_octets(
                        reader,
                        tape,
                        NodeId::INVALID,
                        SpanRole::OpenTypeLength,
                        SpanRole::Value,
                        ctx,
                    ) {
                        Ok((raw, _)) => {
                            let bit_len = (raw.len() * 8) as u32;
                            let unk_id = builder.push_unknown_extension(
                                TypeId::INVALID,
                                MemberId::INVALID,
                                slot_idx as u32,
                                &raw,
                                bit_len,
                            );
                            tape.patch_from(unk_mark, unk_id);
                            unknown_extensions.push(unk_id);
                        }
                        Err(e) => {
                            let eu = record_error_node(
                                TypeId::INVALID,
                                MemberId::INVALID,
                                e,
                                reader,
                                builder,
                                ctx,
                            );
                            if let Some(en) = eu.partial_node {
                                tape.patch_from(unk_mark, en);
                                unknown_extensions.push(en);
                            }
                            if !unknown_extensions.is_empty() || ext_bitmap.len() != ext_slots.len()
                            {
                                unknown_ext_bitmap_len = ext_bitmap.len() as u32;
                            }
                            return Err(PartialUnwind::raw(eu.error));
                        }
                    }
                }
            }

            if !unknown_extensions.is_empty() || ext_bitmap.len() != ext_slots.len() {
                unknown_ext_bitmap_len = ext_bitmap.len() as u32;
            }
        }

        Ok(())
    })();

    key_stack.pop();
    finalize(
        builder,
        tape,
        &children,
        unknown_ext_bitmap_len,
        &unknown_extensions,
    );
    match body_res {
        Ok(()) => Ok(seq_node),
        Err(unwind) => Err(PartialUnwind::with_node(seq_node, unwind.error)),
    }
}

#[allow(clippy::too_many_arguments)]
fn decode_uper_open_type_ext_single(
    tables: &IrTables<'_>,
    owner_node: NodeId,
    field_tid: TypeId,
    ext_mid: MemberId,
    local_idx: usize,
    reader: &mut TracingBitReader<'_>,
    builder: &mut ValueBuilder,
    tape: &mut SpanTape,
    key_stack: &mut Vec<KeyFrame>,
    depth: usize,
    ctx: &mut DecodeContext<'_>,
) -> Result<(NodeId, Option<i64>), PartialUnwind> {
    let chunk = match read_unconstrained_length_chunk(
        reader,
        tape,
        owner_node,
        SpanRole::OpenTypeLength,
        ctx,
    ) {
        Ok(c) => c,
        Err(e) => return Err(record_error_node(field_tid, ext_mid, e, reader, builder, ctx)),
    };

    match chunk {
        LengthChunk::Final(n) => {
            if n == 0 {
                let e = TracerError::decode(
                    reader.pos(),
                    "extension addition Open Type cannot have 0 octets (X.691 §11.2.1)",
                );
                return Err(record_error_node(field_tid, ext_mid, e, reader, builder, ctx));
            }
            let n_bits = match u32::try_from(n.saturating_mul(8)) {
                Ok(b) => b,
                Err(_) => {
                    let e = TracerError::decode(reader.pos(), "Open Type length exceeds u32 bits");
                    return Err(record_error_node(
                        field_tid, ext_mid, e, reader, builder, ctx,
                    ));
                }
            };
            let start = reader.pos();
            let mut sub = match reader.sub_reader(start, n_bits) {
                Ok(s) => s,
                Err(e) => {
                    return Err(record_error_node(
                        field_tid, ext_mid, e, reader, builder, ctx,
                    ));
                }
            };
            let total_bits = (reader.data().len() as u32).saturating_mul(8);
            ctx.push_container(start, start + n_bits);
            let diag_mark = ctx.diagnostics.len();

            match decode_type(
                tables,
                field_tid,
                ext_mid,
                Some(local_idx),
                None,
                &mut sub,
                builder,
                tape,
                key_stack,
                depth,
                ctx,
            ) {
                Ok((node_id, key_opt)) => {
                    match sub.consume_outermost_padding_diag(tape, owner_node, false, ctx) {
                        Ok(()) => {
                            ctx.pop_container();
                            let _ = reader.advance(n_bits);
                            ctx.update_consumed(reader.pos());
                            Ok((node_id, key_opt))
                        }
                        Err(e) => {
                            if ctx.diagnostics.len() == diag_mark {
                                ctx.record_tracer_error(
                                    &e,
                                    reader.data(),
                                    total_bits,
                                    Some(node_id),
                                );
                            }
                            if ctx.is_tolerant() {
                                ctx.downgrade_from_to_warning(diag_mark);
                                ctx.pop_container();
                                let _ = reader.advance(n_bits);
                                ctx.update_consumed(reader.pos());
                                Ok((node_id, key_opt))
                            } else {
                                ctx.pop_container();
                                Err(PartialUnwind::with_node(node_id, e))
                            }
                        }
                    }
                }
                Err(unwind) => {
                    if ctx.is_tolerant() {
                        let inner_node = if let Some(n) = unwind.partial_node {
                            if ctx.diagnostics.len() == diag_mark {
                                ctx.record_tracer_error(
                                    &unwind.error,
                                    reader.data(),
                                    total_bits,
                                    Some(n),
                                );
                            }
                            n
                        } else {
                            push_error_node(
                                field_tid,
                                ext_mid,
                                &unwind.error,
                                &sub,
                                builder,
                                ctx,
                            )
                        };
                        ctx.downgrade_from_to_warning(diag_mark);
                        ctx.pop_container();
                        let _ = reader.advance(n_bits);
                        ctx.update_consumed(reader.pos());
                        Ok((inner_node, None))
                    } else {
                        let unwind = if let Some(n) = unwind.partial_node {
                            if ctx.diagnostics.len() == diag_mark {
                                ctx.record_tracer_error(
                                    &unwind.error,
                                    reader.data(),
                                    total_bits,
                                    Some(n),
                                );
                            }
                            unwind
                        } else {
                            record_error_node(
                                field_tid,
                                ext_mid,
                                unwind.error,
                                &sub,
                                builder,
                                ctx,
                            )
                        };
                        ctx.pop_container();
                        Err(unwind)
                    }
                }
            }
        }
        LengthChunk::Fragment(first_n) => {
            ctx.active_role = SpanRole::Value;
            let mut raw = match reader.read_bytes(first_n, tape, owner_node, SpanRole::Value) {
                Ok(b) => b,
                Err(e) => {
                    return Err(record_error_node(
                        field_tid, ext_mid, e, reader, builder, ctx,
                    ));
                }
            };
            ctx.update_consumed(reader.pos());
            loop {
                match read_unconstrained_length_chunk(
                    reader,
                    tape,
                    owner_node,
                    SpanRole::OpenTypeLength,
                    ctx,
                ) {
                    Ok(LengthChunk::Final(n)) => {
                        if n > 0 {
                            ctx.active_role = SpanRole::Value;
                            match reader.read_bytes(n, tape, owner_node, SpanRole::Value) {
                                Ok(chunk_bytes) => {
                                    raw.extend(chunk_bytes);
                                    ctx.update_consumed(reader.pos());
                                }
                                Err(e) => {
                                    return Err(record_error_node(
                                        field_tid, ext_mid, e, reader, builder, ctx,
                                    ));
                                }
                            }
                        }
                        break;
                    }
                    Ok(LengthChunk::Fragment(n)) => {
                        ctx.active_role = SpanRole::Value;
                        match reader.read_bytes(n, tape, owner_node, SpanRole::Value) {
                            Ok(chunk_bytes) => {
                                raw.extend(chunk_bytes);
                                ctx.update_consumed(reader.pos());
                            }
                            Err(e) => {
                                return Err(record_error_node(
                                    field_tid, ext_mid, e, reader, builder, ctx,
                                ));
                            }
                        }
                    }
                    Err(e) => {
                        return Err(record_error_node(
                            field_tid, ext_mid, e, reader, builder, ctx,
                        ));
                    }
                }
            }
            let raw_bits = (raw.len() * 8) as u32;
            let mut sub = TracingBitReader::new_unrecorded(&raw, raw_bits);
            let mut dummy_tape = SpanTape::new();
            ctx.push_container(0, raw_bits);
            let diag_mark = ctx.diagnostics.len();

            match decode_type(
                tables,
                field_tid,
                ext_mid,
                Some(local_idx),
                None,
                &mut sub,
                builder,
                &mut dummy_tape,
                key_stack,
                depth,
                ctx,
            ) {
                Ok((node_id, key_opt)) => {
                    match sub.consume_outermost_padding_diag(&mut dummy_tape, owner_node, false, ctx)
                    {
                        Ok(()) => {
                            ctx.pop_container();
                            Ok((node_id, key_opt))
                        }
                        Err(e) => {
                            if ctx.diagnostics.len() == diag_mark {
                                ctx.record_tracer_error(&e, &raw, raw_bits, Some(node_id));
                            }
                            if ctx.is_tolerant() {
                                ctx.downgrade_from_to_warning(diag_mark);
                                ctx.pop_container();
                                Ok((node_id, key_opt))
                            } else {
                                ctx.pop_container();
                                Err(PartialUnwind::with_node(node_id, e))
                            }
                        }
                    }
                }
                Err(unwind) => {
                    if ctx.is_tolerant() {
                        let inner_node = if let Some(n) = unwind.partial_node {
                            if ctx.diagnostics.len() == diag_mark {
                                ctx.record_tracer_error(&unwind.error, &raw, raw_bits, Some(n));
                            }
                            n
                        } else {
                            push_error_node(
                                field_tid,
                                ext_mid,
                                &unwind.error,
                                &sub,
                                builder,
                                ctx,
                            )
                        };
                        ctx.downgrade_from_to_warning(diag_mark);
                        ctx.pop_container();
                        Ok((inner_node, None))
                    } else {
                        let unwind = if unwind.partial_node.is_some() {
                            unwind
                        } else {
                            record_error_node(
                                field_tid,
                                ext_mid,
                                unwind.error,
                                &sub,
                                builder,
                                ctx,
                            )
                        };
                        ctx.pop_container();
                        Err(unwind)
                    }
                }
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn decode_uper_open_type_ext_group(
    tables: &IrTables<'_>,
    seq_node: NodeId,
    seq_member_base: usize,
    group: vasn_ir::ExtGroupEntry,
    reader: &mut TracingBitReader<'_>,
    builder: &mut ValueBuilder,
    tape: &mut SpanTape,
    key_stack: &mut Vec<KeyFrame>,
    children: &mut Vec<NodeId>,
    depth: usize,
    ctx: &mut DecodeContext<'_>,
) -> Result<(), PartialUnwind> {
    let mut decode_group_body = |sub: &mut TracingBitReader<'_>,
                                 t: &mut SpanTape,
                                 b: &mut ValueBuilder,
                                 ks: &mut Vec<KeyFrame>,
                                 ctx: &mut DecodeContext<'_>|
     -> Result<(), PartialUnwind> {
        let p_bits = usize::from(group.preamble_bits);
        let group_bitmap = if p_bits > 0 {
            ctx.active_role = SpanRole::PreambleBitmap;
            let bm_start = sub.pos();
            let bm = match sub.read_bitmap_raw(p_bits) {
                Ok(v) => v,
                Err(e) => {
                    let eu = record_error_node(
                        TypeId::INVALID,
                        MemberId::INVALID,
                        e,
                        sub,
                        b,
                        ctx,
                    );
                    if let Some(en) = eu.partial_node {
                        children.push(en);
                    }
                    return Err(PartialUnwind::raw(eu.error));
                }
            };
            sub.record(t, seq_node, bm_start, p_bits as u32, SpanRole::PreambleBitmap);
            ctx.update_consumed(sub.pos());
            bm
        } else {
            Vec::new()
        };
        let mut p_idx = 0usize;
        for offset in 0..usize::from(group.member_count) {
            let mid = MemberId::new(group.member_start + offset as u32);
            let member = match tables.member(mid) {
                Some(m) => *m,
                None => {
                    let e = TracerError::decode(sub.pos(), format!("invalid {mid}"));
                    let eu = record_error_node(TypeId::INVALID, mid, e, sub, b, ctx);
                    if let Some(en) = eu.partial_node {
                        children.push(en);
                    }
                    return Err(PartialUnwind::raw(eu.error));
                }
            };
            let present = if member.has_preamble_bit() {
                let bit = group_bitmap.get(p_idx).copied().unwrap_or(false);
                p_idx += 1;
                bit
            } else {
                true
            };
            if present {
                let local_idx = mid.index() - seq_member_base;
                match decode_type(
                    tables,
                    member.type_id,
                    mid,
                    Some(local_idx),
                    None,
                    sub,
                    b,
                    t,
                    ks,
                    depth,
                    ctx,
                ) {
                    Ok((cid, key_opt)) => {
                        record_member_key(key_opt, local_idx, member.flags, ks);
                        children.push(cid);
                    }
                    Err(unwind) => {
                        if let Some(partial) = unwind.partial_node {
                            children.push(partial);
                        }
                        return Err(PartialUnwind::raw(unwind.error));
                    }
                }
            }
        }
        if let Err(e) = sub.consume_outermost_padding_diag(t, seq_node, false, ctx) {
            let total_bits = (sub.data().len() as u32).saturating_mul(8);
            ctx.record_tracer_error(&e, sub.data(), total_bits, Some(seq_node));
            return Err(PartialUnwind::raw(e));
        }
        Ok(())
    };

    let chunk = match read_unconstrained_length_chunk(
        reader,
        tape,
        seq_node,
        SpanRole::OpenTypeLength,
        ctx,
    ) {
        Ok(c) => c,
        Err(e) => {
            let eu = record_error_node(
                TypeId::INVALID,
                MemberId::INVALID,
                e,
                reader,
                builder,
                ctx,
            );
            if let Some(en) = eu.partial_node {
                children.push(en);
            }
            return Err(PartialUnwind::raw(eu.error));
        }
    };

    match chunk {
        LengthChunk::Final(n) => {
            if n == 0 {
                let e = TracerError::decode(
                    reader.pos(),
                    "ExtensionAdditionGroup Open Type cannot have 0 octets (X.691 §11.2.1)",
                );
                let eu = record_error_node(
                    TypeId::INVALID,
                    MemberId::INVALID,
                    e,
                    reader,
                    builder,
                    ctx,
                );
                if let Some(en) = eu.partial_node {
                    children.push(en);
                }
                return Err(PartialUnwind::raw(eu.error));
            }
            let n_bits = match u32::try_from(n.saturating_mul(8)) {
                Ok(b) => b,
                Err(_) => {
                    let e = TracerError::decode(
                        reader.pos(),
                        "ExtensionAdditionGroup Open Type length exceeds u32 bits",
                    );
                    let eu = record_error_node(
                        TypeId::INVALID,
                        MemberId::INVALID,
                        e,
                        reader,
                        builder,
                        ctx,
                    );
                    if let Some(en) = eu.partial_node {
                        children.push(en);
                    }
                    return Err(PartialUnwind::raw(eu.error));
                }
            };
            let start = reader.pos();
            let mut sub = match reader.sub_reader(start, n_bits) {
                Ok(s) => s,
                Err(e) => {
                    let eu = record_error_node(
                        TypeId::INVALID,
                        MemberId::INVALID,
                        e,
                        reader,
                        builder,
                        ctx,
                    );
                    if let Some(en) = eu.partial_node {
                        children.push(en);
                    }
                    return Err(PartialUnwind::raw(eu.error));
                }
            };
            ctx.push_container(start, start + n_bits);
            let diag_mark = ctx.diagnostics.len();
            let res = decode_group_body(&mut sub, tape, builder, key_stack, ctx);
            match res {
                Ok(()) => {
                    ctx.pop_container();
                    let _ = reader.advance(n_bits);
                    ctx.update_consumed(reader.pos());
                    Ok(())
                }
                Err(unwind) => {
                    if ctx.is_tolerant() {
                        if ctx.diagnostics.len() == diag_mark {
                            let eu = record_error_node(
                                TypeId::INVALID,
                                MemberId::INVALID,
                                unwind.error,
                                &sub,
                                builder,
                                ctx,
                            );
                            if let Some(en) = eu.partial_node {
                                children.push(en);
                            }
                        }
                        ctx.downgrade_from_to_warning(diag_mark);
                        ctx.pop_container();
                        let _ = reader.advance(n_bits);
                        ctx.update_consumed(reader.pos());
                        Ok(())
                    } else {
                        ctx.pop_container();
                        Err(unwind)
                    }
                }
            }
        }
        LengthChunk::Fragment(first_n) => {
            ctx.active_role = SpanRole::Value;
            let mut raw = match reader.read_bytes(first_n, tape, seq_node, SpanRole::Value) {
                Ok(b) => b,
                Err(e) => {
                    let eu = record_error_node(
                        TypeId::INVALID,
                        MemberId::INVALID,
                        e,
                        reader,
                        builder,
                        ctx,
                    );
                    if let Some(en) = eu.partial_node {
                        children.push(en);
                    }
                    return Err(PartialUnwind::raw(eu.error));
                }
            };
            ctx.update_consumed(reader.pos());
            loop {
                match read_unconstrained_length_chunk(
                    reader,
                    tape,
                    seq_node,
                    SpanRole::OpenTypeLength,
                    ctx,
                ) {
                    Ok(LengthChunk::Final(n)) => {
                        if n > 0 {
                            ctx.active_role = SpanRole::Value;
                            match reader.read_bytes(n, tape, seq_node, SpanRole::Value) {
                                Ok(chunk_bytes) => {
                                    raw.extend(chunk_bytes);
                                    ctx.update_consumed(reader.pos());
                                }
                                Err(e) => {
                                    let eu = record_error_node(
                                        TypeId::INVALID,
                                        MemberId::INVALID,
                                        e,
                                        reader,
                                        builder,
                                        ctx,
                                    );
                                    if let Some(en) = eu.partial_node {
                                        children.push(en);
                                    }
                                    return Err(PartialUnwind::raw(eu.error));
                                }
                            }
                        }
                        break;
                    }
                    Ok(LengthChunk::Fragment(n)) => {
                        ctx.active_role = SpanRole::Value;
                        match reader.read_bytes(n, tape, seq_node, SpanRole::Value) {
                            Ok(chunk_bytes) => {
                                raw.extend(chunk_bytes);
                                ctx.update_consumed(reader.pos());
                            }
                            Err(e) => {
                                let eu = record_error_node(
                                    TypeId::INVALID,
                                    MemberId::INVALID,
                                    e,
                                    reader,
                                    builder,
                                    ctx,
                                );
                                if let Some(en) = eu.partial_node {
                                    children.push(en);
                                }
                                return Err(PartialUnwind::raw(eu.error));
                            }
                        }
                    }
                    Err(e) => {
                        let eu = record_error_node(
                            TypeId::INVALID,
                            MemberId::INVALID,
                            e,
                            reader,
                            builder,
                            ctx,
                        );
                        if let Some(en) = eu.partial_node {
                            children.push(en);
                        }
                        return Err(PartialUnwind::raw(eu.error));
                    }
                }
            }
            let raw_bits = (raw.len() * 8) as u32;
            let mut sub = TracingBitReader::new_unrecorded(&raw, raw_bits);
            let mut dummy_tape = SpanTape::new();
            ctx.push_container(0, raw_bits);
            let diag_mark = ctx.diagnostics.len();
            let res = decode_group_body(&mut sub, &mut dummy_tape, builder, key_stack, ctx);
            match res {
                Ok(()) => {
                    ctx.pop_container();
                    Ok(())
                }
                Err(unwind) => {
                    if ctx.is_tolerant() {
                        if ctx.diagnostics.len() == diag_mark {
                            let eu = record_error_node(
                                TypeId::INVALID,
                                MemberId::INVALID,
                                unwind.error,
                                &sub,
                                builder,
                                ctx,
                            );
                            if let Some(en) = eu.partial_node {
                                children.push(en);
                            }
                        }
                        ctx.downgrade_from_to_warning(diag_mark);
                        ctx.pop_container();
                        Ok(())
                    } else {
                        ctx.pop_container();
                        Err(unwind)
                    }
                }
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn decode_sequence_of(
    tables: &IrTables<'_>,
    tid: TypeId,
    desc: &UperTypeDesc,
    member_id: MemberId,
    reader: &mut TracingBitReader<'_>,
    builder: &mut ValueBuilder,
    tape: &mut SpanTape,
    key_stack: &mut Vec<KeyFrame>,
    depth: usize,
    ctx: &mut DecodeContext<'_>,
) -> Result<NodeId, PartialUnwind> {
    let list_node = builder.begin_sequence_of(tid, member_id);
    ctx.set_top_frame_node(list_node);
    let anchor = reader.pos();
    let mark = tape.mark();

    let mut elements = Vec::new();

    let body_res: Result<(), PartialUnwind> = (|| {
        let in_ext = if desc.is_extensible() {
            ctx.active_role = SpanRole::ExtensionMarker;
            match reader.read_bit(tape, list_node, SpanRole::ExtensionMarker) {
                Ok(b) => {
                    ctx.update_consumed(reader.pos());
                    b
                }
                Err(e) => {
                    let eu = record_error_node(tid, member_id, e, reader, builder, ctx);
                    if let Some(en) = eu.partial_node {
                        elements.push(en);
                    }
                    return Err(PartialUnwind::raw(eu.error));
                }
            }
        } else {
            false
        };

        let elem_tid = TypeId::new(desc.payload_start);
        let regime = match desc.regime() {
            Some(r) => r,
            None => {
                let e = TracerError::decode(
                    reader.pos(),
                    format!("invalid UperRegime {}", desc.uper_regime),
                );
                let eu = record_error_node(tid, member_id, e, reader, builder, ctx);
                if let Some(en) = eu.partial_node {
                    elements.push(en);
                }
                return Err(PartialUnwind::raw(eu.error));
            }
        };

        if in_ext || regime == UperRegime::VariableUnconstrained {
            let mut elem_idx = 0usize;
            loop {
                let chunk = match read_unconstrained_length_chunk(
                    reader,
                    tape,
                    list_node,
                    SpanRole::LengthDeterminant,
                    ctx,
                ) {
                    Ok(c) => c,
                    Err(e) => {
                        let eu = record_error_node(tid, member_id, e, reader, builder, ctx);
                        if let Some(en) = eu.partial_node {
                            elements.push(en);
                        }
                        return Err(PartialUnwind::raw(eu.error));
                    }
                };
                match chunk {
                    LengthChunk::Final(n) => {
                        for _ in 0..n {
                            match decode_type(
                                tables,
                                elem_tid,
                                MemberId::INVALID,
                                None,
                                Some(elem_idx),
                                reader,
                                builder,
                                tape,
                                key_stack,
                                depth + 1,
                                ctx,
                            ) {
                                Ok((eid, _)) => {
                                    elements.push(eid);
                                    elem_idx += 1;
                                }
                                Err(unwind) => {
                                    if let Some(partial) = unwind.partial_node {
                                        elements.push(partial);
                                    }
                                    return Err(PartialUnwind::raw(unwind.error));
                                }
                            }
                        }
                        break;
                    }
                    LengthChunk::Fragment(n) => {
                        for _ in 0..n {
                            match decode_type(
                                tables,
                                elem_tid,
                                MemberId::INVALID,
                                None,
                                Some(elem_idx),
                                reader,
                                builder,
                                tape,
                                key_stack,
                                depth + 1,
                                ctx,
                            ) {
                                Ok((eid, _)) => {
                                    elements.push(eid);
                                    elem_idx += 1;
                                }
                                Err(unwind) => {
                                    if let Some(partial) = unwind.partial_node {
                                        elements.push(partial);
                                    }
                                    return Err(PartialUnwind::raw(unwind.error));
                                }
                            }
                        }
                    }
                }
            }
        } else {
            let count = match regime {
                UperRegime::ZeroBits => 0usize,
                UperRegime::FixedSize => desc.range_or_ub as usize,
                UperRegime::VariableConstrained => {
                    let lb = i128::from(desc.lb_or_aux);
                    let ub = i128::from(desc.range_or_ub);
                    let off = match read_constrained_whole_offset(
                        reader,
                        tape,
                        list_node,
                        lb,
                        ub,
                        SpanRole::LengthDeterminant,
                        ctx,
                    ) {
                        Ok(v) => v,
                        Err(e) => {
                            let eu = record_error_node(tid, member_id, e, reader, builder, ctx);
                            if let Some(en) = eu.partial_node {
                                elements.push(en);
                            }
                            return Err(PartialUnwind::raw(eu.error));
                        }
                    };
                    (lb + off as i128) as usize
                }
                other => {
                    let e = TracerError::decode(
                        reader.pos(),
                        format!("unexpected UperRegime {other:?} for SEQUENCE OF"),
                    );
                    let eu = record_error_node(tid, member_id, e, reader, builder, ctx);
                    if let Some(en) = eu.partial_node {
                        elements.push(en);
                    }
                    return Err(PartialUnwind::raw(eu.error));
                }
            };
            elements.reserve(count.min(4096));
            for elem_idx in 0..count {
                match decode_type(
                    tables,
                    elem_tid,
                    MemberId::INVALID,
                    None,
                    Some(elem_idx),
                    reader,
                    builder,
                    tape,
                    key_stack,
                    depth + 1,
                    ctx,
                ) {
                    Ok((eid, _)) => elements.push(eid),
                    Err(unwind) => {
                        if let Some(partial) = unwind.partial_node {
                            elements.push(partial);
                        }
                        return Err(PartialUnwind::raw(unwind.error));
                    }
                }
            }
        }

        Ok(())
    })();

    builder.finish_sequence_of(list_node, &elements);
    if tape.mark() == mark {
        builder.record_span(list_node, anchor, 0, SpanRole::Value);
    }
    match body_res {
        Ok(()) => Ok(list_node),
        Err(unwind) => Err(PartialUnwind::with_node(list_node, unwind.error)),
    }
}

#[allow(clippy::too_many_arguments)]
fn decode_choice(
    tables: &IrTables<'_>,
    tid: TypeId,
    desc: &UperTypeDesc,
    member_id: MemberId,
    reader: &mut TracingBitReader<'_>,
    builder: &mut ValueBuilder,
    tape: &mut SpanTape,
    key_stack: &mut Vec<KeyFrame>,
    depth: usize,
    ctx: &mut DecodeContext<'_>,
) -> Result<NodeId, PartialUnwind> {
    let choice_node = builder.begin_choice(tid, member_id);
    ctx.set_top_frame_node(choice_node);
    let anchor = reader.pos();
    let mark = tape.mark();

    let mut in_ext = false;
    let mut alt_index = 0u32;
    let mut child_id = NodeId::INVALID;

    let body_res: Result<(), PartialUnwind> = (|| {
        if desc.is_extensible() {
            ctx.active_role = SpanRole::ExtensionMarker;
            in_ext = match reader.read_bit(tape, choice_node, SpanRole::ExtensionMarker) {
                Ok(b) => {
                    ctx.update_consumed(reader.pos());
                    b
                }
                Err(e) => {
                    let eu = record_error_node(tid, member_id, e, reader, builder, ctx);
                    if let Some(en) = eu.partial_node {
                        child_id = en;
                    }
                    return Err(PartialUnwind::raw(eu.error));
                }
            };
        }

        if in_ext {
            let ext_idx = match read_normally_small_non_neg(
                reader,
                tape,
                choice_node,
                SpanRole::ChoiceIndex,
                ctx,
            ) {
                Ok(v) => v,
                Err(e) => {
                    let eu = record_error_node(tid, member_id, e, reader, builder, ctx);
                    if let Some(en) = eu.partial_node {
                        child_id = en;
                    }
                    return Err(PartialUnwind::raw(eu.error));
                }
            };
            alt_index = ext_idx;
            if ext_idx < u32::from(desc.ext_count) {
                let alt_mid =
                    MemberId::new(desc.payload_start + u32::from(desc.payload_count) + ext_idx);
                let member = match tables.member(alt_mid) {
                    Some(m) => *m,
                    None => {
                        let e = TracerError::decode(reader.pos(), format!("invalid {alt_mid}"));
                        let eu = record_error_node(tid, alt_mid, e, reader, builder, ctx);
                        if let Some(en) = eu.partial_node {
                            child_id = en;
                        }
                        return Err(PartialUnwind::raw(eu.error));
                    }
                };
                match decode_uper_open_type_ext_single(
                    tables,
                    choice_node,
                    member.type_id,
                    alt_mid,
                    0,
                    reader,
                    builder,
                    tape,
                    key_stack,
                    depth + 1,
                    ctx,
                ) {
                    Ok((cid, _)) => child_id = cid,
                    Err(unwind) => {
                        if let Some(partial) = unwind.partial_node {
                            child_id = partial;
                        }
                        return Err(PartialUnwind::raw(unwind.error));
                    }
                }
            } else {
                let unk_mark = tape.mark();
                match read_unconstrained_octets(
                    reader,
                    tape,
                    NodeId::INVALID,
                    SpanRole::OpenTypeLength,
                    SpanRole::Value,
                    ctx,
                ) {
                    Ok((raw, _)) => {
                        let bit_len = (raw.len() * 8) as u32;
                        let unk_id = builder.push_unknown_extension(
                            TypeId::INVALID,
                            MemberId::INVALID,
                            ext_idx,
                            &raw,
                            bit_len,
                        );
                        tape.patch_from(unk_mark, unk_id);
                        child_id = unk_id;
                    }
                    Err(e) => {
                        let eu = record_error_node(
                            TypeId::INVALID,
                            MemberId::INVALID,
                            e,
                            reader,
                            builder,
                            ctx,
                        );
                        if let Some(en) = eu.partial_node {
                            tape.patch_from(unk_mark, en);
                            child_id = en;
                        }
                        return Err(PartialUnwind::raw(eu.error));
                    }
                }
            }
        } else {
            let root_count = usize::from(desc.payload_count);
            if root_count == 0 {
                let e = TracerError::decode(reader.pos(), "CHOICE has 0 root alternatives");
                let eu = record_error_node(tid, member_id, e, reader, builder, ctx);
                if let Some(en) = eu.partial_node {
                    child_id = en;
                }
                return Err(PartialUnwind::raw(eu.error));
            }
            let idx = if root_count == 1 {
                0u32
            } else {
                match read_constrained_whole_offset(
                    reader,
                    tape,
                    choice_node,
                    0,
                    (root_count - 1) as i128,
                    SpanRole::ChoiceIndex,
                    ctx,
                ) {
                    Ok(v) => v as u32,
                    Err(e) => {
                        let eu = record_error_node(tid, member_id, e, reader, builder, ctx);
                        if let Some(en) = eu.partial_node {
                            child_id = en;
                        }
                        return Err(PartialUnwind::raw(eu.error));
                    }
                }
            };
            alt_index = idx;
            let alt_mid = MemberId::new(desc.payload_start + idx);
            let member = match tables.member(alt_mid) {
                Some(m) => *m,
                None => {
                    let e = TracerError::decode(reader.pos(), format!("invalid {alt_mid}"));
                    let eu = record_error_node(tid, alt_mid, e, reader, builder, ctx);
                    if let Some(en) = eu.partial_node {
                        child_id = en;
                    }
                    return Err(PartialUnwind::raw(eu.error));
                }
            };
            match decode_type(
                tables,
                member.type_id,
                alt_mid,
                None,
                None,
                reader,
                builder,
                tape,
                key_stack,
                depth + 1,
                ctx,
            ) {
                Ok((cid, _)) => child_id = cid,
                Err(unwind) => {
                    if let Some(partial) = unwind.partial_node {
                        child_id = partial;
                    }
                    return Err(PartialUnwind::raw(unwind.error));
                }
            }
        }

        Ok(())
    })();

    builder.finish_choice(choice_node, alt_index, in_ext, child_id);
    if tape.mark() == mark {
        builder.record_span(choice_node, anchor, 0, SpanRole::Value);
    }
    match body_res {
        Ok(()) => Ok(choice_node),
        Err(unwind) => Err(PartialUnwind::with_node(choice_node, unwind.error)),
    }
}

#[allow(clippy::too_many_arguments)]
fn decode_open_type(
    tables: &IrTables<'_>,
    tid: TypeId,
    desc: &UperTypeDesc,
    member_id: MemberId,
    current_member_local_idx: Option<usize>,
    reader: &mut TracingBitReader<'_>,
    builder: &mut ValueBuilder,
    tape: &mut SpanTape,
    key_stack: &mut Vec<KeyFrame>,
    depth: usize,
    ctx: &mut DecodeContext<'_>,
) -> Result<NodeId, PartialUnwind> {
    let ot_node = builder.begin_open_type(tid, member_id);
    ctx.set_top_frame_node(ot_node);
    let anchor = reader.pos();
    let mark = tape.mark();

    let ioc_set_id = if desc.payload_start != NO_PAYLOAD {
        IocSetId::new(desc.payload_start)
    } else {
        IocSetId::INVALID
    };
    let (target_tid_opt, _lookup_res) =
        lookup_open_type_target(tables, ioc_set_id, current_member_local_idx, key_stack);

    let chunk = match read_unconstrained_length_chunk(
        reader,
        tape,
        ot_node,
        SpanRole::OpenTypeLength,
        ctx,
    ) {
        Ok(c) => c,
        Err(e) => {
            let eu = record_error_node(tid, member_id, e, reader, builder, ctx);
            builder.finish_open_type(ot_node, eu.partial_node, &[], 0);
            if tape.mark() == mark {
                builder.record_span(ot_node, anchor, 0, SpanRole::Value);
            }
            return Err(PartialUnwind::with_node(ot_node, eu.error));
        }
    };

    match chunk {
        LengthChunk::Final(n) => {
            if n == 0 {
                let e = TracerError::decode(
                    reader.pos(),
                    "Open Type cannot have 0 octets (X.691 §11.2.1)",
                );
                let eu = record_error_node(tid, member_id, e, reader, builder, ctx);
                builder.finish_open_type(ot_node, eu.partial_node, &[], 0);
                return Err(PartialUnwind::with_node(ot_node, eu.error));
            }
            let n_bits = match u32::try_from(n.saturating_mul(8)) {
                Ok(b) => b,
                Err(_) => {
                    let e = TracerError::decode(reader.pos(), "Open Type length exceeds u32 bits");
                    let eu = record_error_node(tid, member_id, e, reader, builder, ctx);
                    builder.finish_open_type(ot_node, eu.partial_node, &[], 0);
                    return Err(PartialUnwind::with_node(ot_node, eu.error));
                }
            };
            let start = reader.pos();
            ctx.active_role = SpanRole::Value;
            let raw = match reader.peek_packed_bits(start, n_bits) {
                Ok(r) => r,
                Err(e) => {
                    let avail_bits = reader.remaining_bits();
                    if let (Some(target_tid), true) = (target_tid_opt, avail_bits > 0)
                        && let Ok(mut sub) = reader.sub_reader(start, avail_bits)
                    {
                        let avail_raw = reader
                            .peek_packed_bits(start, avail_bits)
                            .unwrap_or_default();
                        match decode_type(
                            tables,
                            target_tid,
                            MemberId::INVALID,
                            None,
                            None,
                            &mut sub,
                            builder,
                            tape,
                            key_stack,
                            depth + 1,
                            ctx,
                        ) {
                            Ok((inner_id, _)) => {
                                let _ = ctx.record_tracer_error(
                                    &e,
                                    reader.data(),
                                    (reader.data().len() as u32).saturating_mul(8),
                                    Some(ot_node),
                                );
                                builder.finish_open_type(
                                    ot_node,
                                    Some(inner_id),
                                    &avail_raw,
                                    avail_bits,
                                );
                                return Err(PartialUnwind::with_node(ot_node, e));
                            }
                            Err(inner_unwind) => {
                                builder.finish_open_type(
                                    ot_node,
                                    inner_unwind.partial_node,
                                    &avail_raw,
                                    avail_bits,
                                );
                                return Err(PartialUnwind::with_node(ot_node, inner_unwind.error));
                            }
                        }
                    }
                    let eu = record_error_node(tid, member_id, e, reader, builder, ctx);
                    builder.finish_open_type(ot_node, eu.partial_node, &[], 0);
                    return Err(PartialUnwind::with_node(ot_node, eu.error));
                }
            };

            if let Some(target_tid) = target_tid_opt {
                let mut sub = match reader.sub_reader(start, n_bits) {
                    Ok(s) => s,
                    Err(e) => {
                        let eu = record_error_node(tid, member_id, e, reader, builder, ctx);
                        builder.finish_open_type(ot_node, eu.partial_node, &raw, n_bits);
                        return Err(PartialUnwind::with_node(ot_node, eu.error));
                    }
                };
                let total_bits = (reader.data().len() as u32).saturating_mul(8);
                ctx.push_container(start, start + n_bits);
                let diag_mark = ctx.diagnostics.len();

                match decode_type(
                    tables,
                    target_tid,
                    MemberId::INVALID,
                    None,
                    None,
                    &mut sub,
                    builder,
                    tape,
                    key_stack,
                    depth + 1,
                    ctx,
                ) {
                    Ok((inner_id, _)) => {
                        match sub.consume_outermost_padding_diag(tape, ot_node, false, ctx) {
                            Ok(()) => {
                                ctx.pop_container();
                                let _ = reader.advance(n_bits);
                                ctx.update_consumed(reader.pos());
                                builder.finish_open_type(ot_node, Some(inner_id), &raw, n_bits);
                            }
                            Err(e) => {
                                if ctx.diagnostics.len() == diag_mark {
                                    ctx.record_tracer_error(
                                        &e,
                                        reader.data(),
                                        total_bits,
                                        Some(inner_id),
                                    );
                                }
                                if ctx.is_tolerant() {
                                    ctx.downgrade_from_to_warning(diag_mark);
                                    ctx.pop_container();
                                    let _ = reader.advance(n_bits);
                                    ctx.update_consumed(reader.pos());
                                    builder.finish_open_type(ot_node, Some(inner_id), &raw, n_bits);
                                } else {
                                    ctx.pop_container();
                                    builder.finish_open_type(ot_node, Some(inner_id), &raw, n_bits);
                                    return Err(PartialUnwind::with_node(ot_node, e));
                                }
                            }
                        }
                    }
                    Err(unwind) => {
                        if ctx.is_tolerant() {
                            let inner_node = if let Some(n) = unwind.partial_node {
                                if ctx.diagnostics.len() == diag_mark {
                                    ctx.record_tracer_error(
                                        &unwind.error,
                                        reader.data(),
                                        total_bits,
                                        Some(n),
                                    );
                                }
                                n
                            } else {
                                push_error_node(
                                    target_tid,
                                    MemberId::INVALID,
                                    &unwind.error,
                                    &sub,
                                    builder,
                                    ctx,
                                )
                            };
                            ctx.downgrade_from_to_warning(diag_mark);
                            ctx.pop_container();
                            let _ = reader.advance(n_bits);
                            ctx.update_consumed(reader.pos());
                            builder.finish_open_type(ot_node, Some(inner_node), &raw, n_bits);
                        } else {
                            let unwind = if let Some(n) = unwind.partial_node {
                                if ctx.diagnostics.len() == diag_mark {
                                    ctx.record_tracer_error(
                                        &unwind.error,
                                        reader.data(),
                                        total_bits,
                                        Some(n),
                                    );
                                }
                                unwind
                            } else {
                                record_error_node(
                                    target_tid,
                                    MemberId::INVALID,
                                    unwind.error,
                                    &sub,
                                    builder,
                                    ctx,
                                )
                            };
                            ctx.pop_container();
                            builder.finish_open_type(ot_node, unwind.partial_node, &raw, n_bits);
                            return Err(PartialUnwind::with_node(ot_node, unwind.error));
                        }
                    }
                }
            } else {
                if let Err(e) = reader.read_bytes(n, tape, ot_node, SpanRole::Value) {
                    let eu = record_error_node(tid, member_id, e, reader, builder, ctx);
                    builder.finish_open_type(ot_node, eu.partial_node, &raw, n_bits);
                    return Err(PartialUnwind::with_node(ot_node, eu.error));
                }
                ctx.update_consumed(reader.pos());
                builder.finish_open_type(ot_node, None, &raw, n_bits);
            }
        }
        LengthChunk::Fragment(first_n) => {
            ctx.active_role = SpanRole::Value;
            let mut raw = match reader.read_bytes(first_n, tape, ot_node, SpanRole::Value) {
                Ok(b) => b,
                Err(e) => {
                    let eu = record_error_node(tid, member_id, e, reader, builder, ctx);
                    builder.finish_open_type(ot_node, eu.partial_node, &[], 0);
                    return Err(PartialUnwind::with_node(ot_node, eu.error));
                }
            };
            ctx.update_consumed(reader.pos());
            loop {
                match read_unconstrained_length_chunk(
                    reader,
                    tape,
                    ot_node,
                    SpanRole::OpenTypeLength,
                    ctx,
                ) {
                    Ok(LengthChunk::Final(n)) => {
                        if n > 0 {
                            ctx.active_role = SpanRole::Value;
                            match reader.read_bytes(n, tape, ot_node, SpanRole::Value) {
                                Ok(chunk_bytes) => {
                                    raw.extend(chunk_bytes);
                                    ctx.update_consumed(reader.pos());
                                }
                                Err(e) => {
                                    let bit_len = (raw.len() * 8) as u32;
                                    let eu =
                                        record_error_node(tid, member_id, e, reader, builder, ctx);
                                    builder.finish_open_type(
                                        ot_node,
                                        eu.partial_node,
                                        &raw,
                                        bit_len,
                                    );
                                    return Err(PartialUnwind::with_node(ot_node, eu.error));
                                }
                            }
                        }
                        break;
                    }
                    Ok(LengthChunk::Fragment(n)) => {
                        ctx.active_role = SpanRole::Value;
                        match reader.read_bytes(n, tape, ot_node, SpanRole::Value) {
                            Ok(chunk_bytes) => {
                                raw.extend(chunk_bytes);
                                ctx.update_consumed(reader.pos());
                            }
                            Err(e) => {
                                let bit_len = (raw.len() * 8) as u32;
                                let eu = record_error_node(tid, member_id, e, reader, builder, ctx);
                                builder.finish_open_type(ot_node, eu.partial_node, &raw, bit_len);
                                return Err(PartialUnwind::with_node(ot_node, eu.error));
                            }
                        }
                    }
                    Err(e) => {
                        let bit_len = (raw.len() * 8) as u32;
                        let eu = record_error_node(tid, member_id, e, reader, builder, ctx);
                        builder.finish_open_type(ot_node, eu.partial_node, &raw, bit_len);
                        return Err(PartialUnwind::with_node(ot_node, eu.error));
                    }
                }
            }
            let bit_len = (raw.len() * 8) as u32;
            let resolved = if let Some(target_tid) = target_tid_opt {
                try_decode_unrecorded_inner_uper(
                    tables,
                    target_tid,
                    &raw,
                    bit_len,
                    builder,
                    false,
                    depth + 1,
                    ctx.mode,
                )
            } else {
                None
            };
            builder.finish_open_type(ot_node, resolved, &raw, bit_len);
        }
    }

    Ok(ot_node)
}

fn record_member_key(
    key_opt: Option<i64>,
    local_idx: usize,
    member_flags: u16,
    key_stack: &mut [KeyFrame],
) {
    let Some(key) = key_opt else {
        return;
    };
    if let Some(frame) = key_stack.last_mut() {
        if let Some(slot) = frame.member_keys.get_mut(local_idx) {
            *slot = Some(key);
        }
        if MemberFlags::has(member_flags, MemberFlags::UNIQUE) && frame.unique_key.is_none() {
            frame.unique_key = Some(key);
        }
    }
}
