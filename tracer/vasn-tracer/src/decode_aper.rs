//! Bit-exact ITU-T X.691 APER (Aligned PER) tracing decoder.
//!
//! Directly interprets in-memory [`vasn_ir::IrTables`] and records every single decoded bit
//! (value payload + structural overhead: extension markers, preambles, CHOICE indices, length
//! determinants, fragmentation headers, APER alignment padding, and trailing PDU padding)
//! into a [`vasn_value::ValueTree`] with complete contiguous coverage (`[0, total_bits)`).

use vasn_ir::{
    AperRegime, AperTypeDesc, IocSetId, IrTables, MemberFlags, MemberId, NO_PAYLOAD, TypeFlags,
    TypeId, TypeKind,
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

#[inline]
fn total_pdu_bits(reader: &TracingBitReader<'_>) -> u32 {
    (reader.data().len() as u32).saturating_mul(8)
}

#[inline]
fn error_bit_offset(err: &TracerError, fallback: u32) -> u32 {
    match err {
        TracerError::Decode { bit_offset, .. } => *bit_offset,
        _ => fallback,
    }
}

/// Records `err` (deduplicated per unwind chain) and allocates a [`vasn_value::ValueKind::DecodeError`]
/// placeholder anchored at the failure bit offset.
fn make_error_node(
    tid: TypeId,
    member_id: MemberId,
    err: &TracerError,
    reader: &TracingBitReader<'_>,
    builder: &mut ValueBuilder,
    ctx: &mut DecodeContext<'_>,
) -> NodeId {
    let total_bits = total_pdu_bits(reader);
    let diag_idx = ctx.record_tracer_error(err, reader.data(), total_bits, None);
    let bit_off = error_bit_offset(err, reader.pos());
    let err_node = builder.push_decode_error(tid, member_id, diag_idx, &[], 0);
    builder.set_node_anchor(err_node, bit_off);
    ctx.attach_diag_node(diag_idx, err_node);
    err_node
}

/// Ensures at least one diagnostic exists at or after `diag_mark`, downgrades all diagnostics
/// from `diag_mark` to `Warning`, clears `ctx.active_unwind_diag`, and returns the diagnostic
/// index of the isolated error.
fn isolate_tolerant_diagnostics(
    ctx: &mut DecodeContext<'_>,
    diag_mark: usize,
    err: &TracerError,
    reader: &TracingBitReader<'_>,
) -> u32 {
    let diag_idx = if let Some(idx) = ctx
        .active_unwind_diag
        .filter(|&i| (i as usize) >= diag_mark)
    {
        idx
    } else {
        ctx.record_tracer_error(err, reader.data(), total_pdu_bits(reader), None)
    };
    ctx.downgrade_from_to_warning(diag_mark);
    diag_idx
}

/// Decodes a complete APER outermost PDU into a validated [`ValueTree`] with 100% bit coverage.
pub fn decode_aper_pdu(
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

/// Decodes an APER outermost PDU with structured diagnostics, unwind-safe partial tree recovery,
/// and optional Tolerant-mode bounded container fault isolation.
pub fn decode_aper_pdu_diagnostic(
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
            "input PDU is empty (0 bytes)",
            "at least 1 octet (X.691 outermost PDU is at least 1 octet)",
            "0 bytes (0 bits)",
            Some(
                "Provide at least 1 byte of hex payload (even an empty ASN.1 PDU encodes as 0x00 per X.691 §11.1.3.1)."
                    .to_owned(),
            ),
            None,
            false,
        );
        ctx.pop_frame();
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
            ctx.pop_frame();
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
                ctx.record_tracer_error(&e, reader.data(), total_bits, Some(root_id));
            }
            ctx.update_consumed(reader.pos());
            ctx.pop_frame();
            Some(root_id)
        }
        Err(unwind) => {
            ctx.update_consumed(reader.pos());
            if ctx.diagnostics.is_empty() {
                ctx.push_type_frame(root_type, MemberId::INVALID, None, 0);
                ctx.record_tracer_error(
                    &unwind.error,
                    reader.data(),
                    total_bits,
                    unwind.partial_node,
                );
                ctx.pop_frame();
            }
            unwind.partial_node
        }
    };

    tape.replay_into(&mut builder);

    let consumed_bits = ctx.max_consumed_bits;
    let tree = if ctx.diagnostics.is_empty() {
        match builder.build(root_opt, total_bits) {
            Ok(t) => Some(t),
            Err(span_err) => {
                ctx.push_diagnostic(
                    DiagnosticSeverity::Error,
                    DecodeErrorKind::Other {
                        detail: span_err.to_string(),
                    },
                    0,
                    0,
                    SpanRole::Value,
                    "X.691",
                    format!("span provenance validation error: {span_err}"),
                    "contiguous non-overlapping bit spans covering [0, total_bits)",
                    span_err.to_string(),
                    None,
                    root_opt,
                    false,
                );
                None
            }
        }
    } else {
        Some(builder.build_partial(root_opt, total_bits))
    };

    let error_count = ctx
        .diagnostics
        .iter()
        .filter(|d| d.severity == DiagnosticSeverity::Error)
        .count();

    let has_progress = consumed_bits > 0
        || tree
            .as_ref()
            .is_some_and(|t| !t.nodes().is_empty() || !t.spans().is_empty());

    let status = if error_count == 0 {
        DecodeStatus::Ok
    } else if has_progress {
        DecodeStatus::Partial
    } else {
        DecodeStatus::Failed
    };

    DecodeReport {
        status,
        mode: options.mode,
        tree,
        consumed_bits,
        total_bits,
        diagnostics: ctx.diagnostics,
    }
}

#[derive(Copy, Clone, Debug)]
enum LengthChunk {
    Final(usize),
    Fragment(usize),
}

/// Reads an APER unconstrained length determinant chunk (`X.691 §11.9.3.5–§11.9.3.8`).
fn read_unconstrained_length_chunk(
    reader: &mut TracingBitReader<'_>,
    tape: &mut SpanTape,
    node: NodeId,
    role: SpanRole,
    ctx: &mut DecodeContext<'_>,
) -> Result<LengthChunk, TracerError> {
    reader.align_to_byte_diag(tape, node, ctx)?;
    ctx.active_role = role;
    let start = reader.pos();
    let first_bit = reader.read_bit_raw()?;
    if !first_bit {
        let len = reader.read_bits_u64_raw(7)? as usize;
        reader.record(tape, node, start, 8, role);
        if reader.is_recording() {
            ctx.update_consumed(reader.pos());
        }
        Ok(LengthChunk::Final(len))
    } else {
        let second_bit = reader.read_bit_raw()?;
        if !second_bit {
            let len = reader.read_bits_u64_raw(14)? as usize;
            reader.record(tape, node, start, 16, role);
            if reader.is_recording() {
                ctx.update_consumed(reader.pos());
            }
            Ok(LengthChunk::Final(len))
        } else {
            ctx.active_role = SpanRole::FragmentLength;
            let mult = reader.read_bits_u64_raw(6)? as usize;
            if !(1..=4).contains(&mult) {
                return Err(TracerError::decode(
                    start,
                    format!("invalid APER fragmentation multiplier m={mult} (expected 1..=4)"),
                ));
            }
            reader.record(tape, node, start, 8, SpanRole::FragmentLength);
            if reader.is_recording() {
                ctx.update_consumed(reader.pos());
            }
            Ok(LengthChunk::Fragment(mult * 16_384))
        }
    }
}

/// Reads a single non-fragmented APER unconstrained length (used for whole-number octet counts, etc.).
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

/// Reads an APER constrained whole number in `[lb .. ub]` (`X.691 §11.5.7`), returning `val - lb`.
fn read_constrained_whole_offset(
    reader: &mut TracingBitReader<'_>,
    tape: &mut SpanTape,
    node: NodeId,
    lb: i128,
    ub: i128,
    role: SpanRole,
    ctx: &mut DecodeContext<'_>,
) -> Result<u128, TracerError> {
    let span = ub.abs_diff(lb);
    let range_opt = span.checked_add(1);
    match range_opt {
        Some(1) => Ok(0),
        Some(r @ 2..=255) => {
            ctx.active_role = role;
            let bw = u32::from(ceil_log2_u128(r));
            let start = reader.pos();
            let offset = u128::from(reader.read_bits_u64(bw, tape, node, role)?);
            if reader.is_recording() {
                ctx.update_consumed(reader.pos());
            }
            if offset >= r {
                return Err(TracerError::decode(
                    start,
                    format!("constrained value offset {offset} >= range {r}"),
                ));
            }
            Ok(offset)
        }
        Some(256) => {
            reader.align_to_byte_diag(tape, node, ctx)?;
            ctx.active_role = role;
            let v = reader.read_bits_u64(8, tape, node, role)?;
            if reader.is_recording() {
                ctx.update_consumed(reader.pos());
            }
            Ok(u128::from(v))
        }
        Some(r @ 257..=65_536) => {
            reader.align_to_byte_diag(tape, node, ctx)?;
            ctx.active_role = role;
            let start = reader.pos();
            let offset = u128::from(reader.read_bits_u64(16, tape, node, role)?);
            if reader.is_recording() {
                ctx.update_consumed(reader.pos());
            }
            if offset >= r {
                return Err(TracerError::decode(
                    start,
                    format!("2-octet constrained value offset {offset} >= range {r}"),
                ));
            }
            Ok(offset)
        }
        _ => {
            // Indefinite-length constrained whole number (X.691 §11.5.7.4, §13.2.6 a)).
            let bits = (128 - span.leading_zeros()) as u8;
            let max_octets = i128::from(bits.div_ceil(8).max(1));
            let len_offset = read_constrained_whole_offset(
                reader,
                tape,
                node,
                1,
                max_octets,
                SpanRole::LengthDeterminant,
                ctx,
            )?;
            let octet_len = (1 + len_offset) as usize;
            reader.align_to_byte_diag(tape, node, ctx)?;
            ctx.active_role = role;
            let start = reader.pos();
            let raw = reader.read_bytes(octet_len, tape, node, role)?;
            if reader.is_recording() {
                ctx.update_consumed(reader.pos());
            }
            let offset = decode_unsigned_be_u128(&raw).ok_or_else(|| {
                TracerError::decode(start, "constrained integer octets exceed u128")
            })?;
            if offset > span {
                return Err(TracerError::decode(
                    start,
                    format!("indefinite constrained offset {offset} exceeds span {span}"),
                ));
            }
            Ok(offset)
        }
    }
}

/// Reads an APER normally small non-negative whole number (`X.691 §11.6`, `lb = 0`).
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
        if reader.is_recording() {
            ctx.update_consumed(reader.pos());
        }
        Ok(v)
    } else {
        reader.record(tape, node, start, 1, role);
        if reader.is_recording() {
            ctx.update_consumed(reader.pos());
        }
        let len =
            read_unconstrained_small_length(reader, tape, node, SpanRole::LengthDeterminant, ctx)?;
        if len == 0 {
            return Err(TracerError::decode(
                reader.pos(),
                "zero-length normally small non-negative integer",
            ));
        }
        ctx.active_role = role;
        let val_start = reader.pos();
        let octets = reader.read_bytes(len, tape, node, role)?;
        if reader.is_recording() {
            ctx.update_consumed(reader.pos());
        }
        let val = decode_unsigned_be_u128(&octets).ok_or_else(|| {
            TracerError::decode(val_start, "normally small non-negative integer exceeds u128")
        })?;
        u32::try_from(val).map_err(|_| {
            TracerError::decode(val_start, "normally small non-negative integer exceeds u32")
        })
    }
}

/// Reads an APER normally small length (`X.691 §11.9.3.4`, `n >= 1`) and returns either
/// a single final length or fragmented bitmap bits.
fn read_ext_bitmap_aper(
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
        if reader.is_recording() {
            ctx.update_consumed(reader.pos());
        }
        ctx.active_role = SpanRole::ExtBitmap;
        let bm_start = reader.pos();
        let bits = reader.read_bitmap_raw(n)?;
        reader.record(tape, node, bm_start, n as u32, SpanRole::ExtBitmap);
        if reader.is_recording() {
            ctx.update_consumed(reader.pos());
        }
        Ok(bits)
    } else {
        reader.record(tape, node, start, 1, SpanRole::ExtBitmapLength);
        if reader.is_recording() {
            ctx.update_consumed(reader.pos());
        }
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
                        if reader.is_recording() {
                            ctx.update_consumed(reader.pos());
                        }
                        all_bits.extend(chunk);
                    }
                    break;
                }
                LengthChunk::Fragment(n) => {
                    ctx.active_role = SpanRole::ExtBitmap;
                    let bm_start = reader.pos();
                    let chunk = reader.read_bitmap_raw(n)?;
                    reader.record(tape, node, bm_start, n as u32, SpanRole::ExtBitmap);
                    if reader.is_recording() {
                        ctx.update_consumed(reader.pos());
                    }
                    all_bits.extend(chunk);
                }
            }
        }
        if all_bits.is_empty() {
            ctx.active_role = SpanRole::ExtBitmapLength;
            return Err(TracerError::decode(
                start,
                "normally small extension bitmap length must be >= 1 (X.691 §11.9.3.4)",
            ));
        }
        Ok(all_bits)
    }
}

/// Reads an APER unconstrained (possibly fragmented) octet payload, recording spans on `node`.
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
            let bytes = if n > 0 {
                ctx.active_role = val_role;
                let b = reader.read_bytes(n, tape, node, val_role)?;
                if reader.is_recording() {
                    ctx.update_consumed(reader.pos());
                }
                b
            } else {
                Vec::new()
            };
            Ok((bytes, false))
        }
        LengthChunk::Fragment(first_n) => {
            ctx.active_role = val_role;
            let mut out = reader.read_bytes(first_n, tape, node, val_role)?;
            if reader.is_recording() {
                ctx.update_consumed(reader.pos());
            }
            loop {
                match read_unconstrained_length_chunk(reader, tape, node, len_role, ctx)? {
                    LengthChunk::Final(n) => {
                        if n > 0 {
                            ctx.active_role = val_role;
                            out.extend(reader.read_bytes(n, tape, node, val_role)?);
                            if reader.is_recording() {
                                ctx.update_consumed(reader.pos());
                            }
                        }
                        break;
                    }
                    LengthChunk::Fragment(n) => {
                        ctx.active_role = val_role;
                        out.extend(reader.read_bytes(n, tape, node, val_role)?);
                        if reader.is_recording() {
                            ctx.update_consumed(reader.pos());
                        }
                    }
                }
            }
            Ok((out, true))
        }
    }
}

/// Reads an APER unconstrained (possibly fragmented) bit payload, returning `(packed_bytes, bit_len, was_fragmented)`.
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
            if reader.is_recording() {
                ctx.update_consumed(reader.pos());
            }
            Ok((bytes, n_u32, false))
        }
        LengthChunk::Fragment(first_n) => {
            // Note: every fragment count is 16384 * m, an exact multiple of 8 bits!
            let first_bytes = first_n / 8;
            ctx.active_role = SpanRole::Value;
            let mut out = reader.read_bytes(first_bytes, tape, node, SpanRole::Value)?;
            if reader.is_recording() {
                ctx.update_consumed(reader.pos());
            }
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
                            if reader.is_recording() {
                                ctx.update_consumed(reader.pos());
                            }
                            out.extend(tail);
                            total_bits = total_bits.checked_add(n_u32).ok_or_else(|| {
                                TracerError::decode(start, "bit string total length exceeds u32")
                            })?;
                        }
                        break;
                    }
                    LengthChunk::Fragment(n) => {
                        ctx.active_role = SpanRole::Value;
                        let chunk = reader.read_bytes(n / 8, tape, node, SpanRole::Value)?;
                        if reader.is_recording() {
                            ctx.update_consumed(reader.pos());
                        }
                        out.extend(chunk);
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
    ctx.active_role = SpanRole::Value;
    let type_mark = tape.mark();
    let type_diag_mark = ctx.diagnostics.len();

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

    if reader.is_recording() {
        ctx.update_consumed(reader.pos());
    }

    let out = match res {
        Ok((node_id, key_opt)) => {
            for i in type_diag_mark..ctx.diagnostics.len() {
                ctx.attach_diag_node(i as u32, node_id);
            }
            Ok((node_id, key_opt))
        }
        Err(unwind) => {
            if unwind.partial_node.is_some() {
                Err(unwind)
            } else {
                let err_node =
                    make_error_node(orig_tid, member_id, &unwind.error, reader, builder, ctx);
                tape.patch_from(type_mark, err_node);
                for i in type_diag_mark..ctx.diagnostics.len() {
                    ctx.attach_diag_node(i as u32, err_node);
                }
                Err(PartialUnwind::with_node(err_node, unwind.error))
            }
        }
    };

    ctx.pop_frame();
    out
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
    if depth >= MAX_NESTING_DEPTH {
        return Err(PartialUnwind::raw(TracerError::decode(
            reader.pos(),
            format!("maximum nesting depth ({MAX_NESTING_DEPTH}) exceeded"),
        )));
    }
    let tid = resolve_alias(tables, orig_tid)?;
    let desc = *tables
        .aper_type(tid)
        .ok_or_else(|| TracerError::decode(reader.pos(), format!("invalid TypeId {tid}")))?;
    let kind = desc.type_kind().ok_or_else(|| {
        TracerError::decode(reader.pos(), format!("invalid TypeKind {}", desc.kind))
    })?;

    match kind {
        TypeKind::Boolean => Ok((
            decode_boolean(orig_tid, member_id, reader, builder, tape, ctx)?,
            None,
        )),
        TypeKind::Null => Ok((decode_null(orig_tid, member_id, reader, builder)?, None)),
        TypeKind::Integer => Ok(decode_integer(
            tables, orig_tid, &desc, member_id, reader, builder, tape, ctx,
        )?),
        TypeKind::Enumerated => Ok(decode_enumerated(
            tables, orig_tid, &desc, member_id, reader, builder, tape, ctx,
        )?),
        TypeKind::BitString => Ok((
            decode_bit_string(
                tables, orig_tid, &desc, member_id, reader, builder, tape, key_stack, depth, ctx,
            )?,
            None,
        )),
        TypeKind::OctetString => Ok((
            decode_octet_string(
                tables, orig_tid, &desc, member_id, reader, builder, tape, key_stack, depth, ctx,
            )?,
            None,
        )),
        TypeKind::ObjectIdentifier => Ok((
            decode_oid(orig_tid, member_id, false, reader, builder, tape, ctx)?,
            None,
        )),
        TypeKind::RelativeOid => Ok((
            decode_oid(orig_tid, member_id, true, reader, builder, tape, ctx)?,
            None,
        )),
        TypeKind::Real | TypeKind::External | TypeKind::OtherString => Ok((
            decode_unconstrained_raw_octets(orig_tid, member_id, reader, builder, tape, ctx)?,
            None,
        )),
        TypeKind::Utf8String => Ok((
            decode_utf8_string(orig_tid, member_id, reader, builder, tape, ctx)?,
            None,
        )),
        k if k.is_known_multiplier_string() => Ok((
            decode_known_multiplier_string(
                tables, orig_tid, &desc, k, member_id, reader, builder, tape, ctx,
            )?,
            None,
        )),
        TypeKind::Sequence | TypeKind::Set => Ok((
            decode_sequence(
                tables, orig_tid, &desc, member_id, reader, builder, tape, key_stack, depth, ctx,
            )?,
            None,
        )),
        TypeKind::SequenceOf | TypeKind::SetOf => Ok((
            decode_sequence_of(
                tables, orig_tid, &desc, member_id, reader, builder, tape, key_stack, depth, ctx,
            )?,
            None,
        )),
        TypeKind::Choice => Ok((
            decode_choice(
                tables, orig_tid, &desc, member_id, reader, builder, tape, key_stack, depth, ctx,
            )?,
            None,
        )),
        TypeKind::OpenType => Ok((
            decode_open_type(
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
            )?,
            None,
        )),
        TypeKind::Alias => unreachable!("resolve_alias already unwrapped Alias"),
        _ => Err(PartialUnwind::raw(TracerError::decode(
            reader.pos(),
            format!("unsupported TypeKind {kind:?}"),
        ))),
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
    let node_id = builder.push_bool(tid, member_id, val);
    reader.record(tape, node_id, start, 1, SpanRole::Value);
    if reader.is_recording() {
        ctx.update_consumed(reader.pos());
    }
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
    desc: &AperTypeDesc,
    member_id: MemberId,
    reader: &mut TracingBitReader<'_>,
    builder: &mut ValueBuilder,
    tape: &mut SpanTape,
    ctx: &mut DecodeContext<'_>,
) -> Result<(NodeId, Option<i64>), TracerError> {
    let mark = tape.mark();
    let anchor = reader.pos();

    // X.691 §13.1: Extensible INTEGER begins with 1-bit extension marker.
    let in_ext = if desc.is_extensible() {
        ctx.active_role = SpanRole::ExtensionMarker;
        let b = reader.read_bit(tape, NodeId::INVALID, SpanRole::ExtensionMarker)?;
        if reader.is_recording() {
            ctx.update_consumed(reader.pos());
        }
        b
    } else {
        false
    };

    if in_ext {
        // Extension value is ALWAYS unconstrained 2's-complement (X.691 §13.1, §11.8).
        let (node_id, key) =
            decode_unconstrained_int_body(tid, member_id, reader, builder, tape, ctx)?;
        tape.patch_from(mark, node_id);
        return Ok((node_id, key));
    }

    let regime = desc.regime().ok_or_else(|| {
        TracerError::decode(reader.pos(), format!("invalid AperRegime {}", desc.aper_regime))
    })?;

    let (node_id, key) = match regime {
        AperRegime::ZeroBits => {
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
        AperRegime::ConstrainedBitField
        | AperRegime::OneOctetAligned
        | AperRegime::TwoOctetAligned
        | AperRegime::IndefiniteAligned => {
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
        AperRegime::SemiConstrained => {
            let lb = resolve_semi_constrained_lb(tables, desc.lb_or_aux, desc.payload_start)?;
            let len = read_unconstrained_small_length(
                reader,
                tape,
                NodeId::INVALID,
                SpanRole::LengthDeterminant,
                ctx,
            )?;
            if len == 0 {
                ctx.active_role = SpanRole::LengthDeterminant;
                return Err(TracerError::decode(
                    reader.pos(),
                    "zero-length semi-constrained integer",
                ));
            }
            ctx.active_role = SpanRole::Value;
            let octets = reader.read_bytes(len, tape, NodeId::INVALID, SpanRole::Value)?;
            if reader.is_recording() {
                ctx.update_consumed(reader.pos());
            }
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
        AperRegime::Unconstrained => {
            decode_unconstrained_int_body(tid, member_id, reader, builder, tape, ctx)?
        }
        AperRegime::NormallySmall => {
            let v =
                read_normally_small_non_neg(reader, tape, NodeId::INVALID, SpanRole::Value, ctx)?;
            (builder.push_int(tid, member_id, i128::from(v)), Some(i64::from(v)))
        }
        other => {
            return Err(TracerError::decode(
                reader.pos(),
                format!("unexpected AperRegime {other:?} for INTEGER"),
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
        ctx.active_role = SpanRole::LengthDeterminant;
        return Err(TracerError::decode(
            reader.pos(),
            "zero-length unconstrained integer",
        ));
    }
    ctx.active_role = SpanRole::Value;
    let octets = reader.read_bytes(len, tape, NodeId::INVALID, SpanRole::Value)?;
    if reader.is_recording() {
        ctx.update_consumed(reader.pos());
    }
    if let Some(val) = decode_twos_complement_i128(&octets) {
        Ok((builder.push_int(tid, member_id, val), i64::try_from(val).ok()))
    } else {
        Ok((builder.push_big_int(tid, member_id, &octets), None))
    }
}

#[allow(clippy::too_many_arguments)]
fn decode_enumerated(
    tables: &IrTables<'_>,
    tid: TypeId,
    desc: &AperTypeDesc,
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
        let b = reader.read_bit(tape, NodeId::INVALID, SpanRole::ExtensionMarker)?;
        if reader.is_recording() {
            ctx.update_consumed(reader.pos());
        }
        b
    } else {
        false
    };

    let (value, wire_index) = if in_ext {
        let ext_idx =
            read_normally_small_non_neg(reader, tape, NodeId::INVALID, SpanRole::Value, ctx)?;
        let val = lookup_enum_by_wire(tables, desc, ext_idx, true)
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
            read_constrained_whole_offset(
                reader,
                tape,
                NodeId::INVALID,
                0,
                (root_count - 1) as i128,
                SpanRole::Value,
                ctx,
            )? as u32
        };
        let val = lookup_enum_by_wire(tables, desc, wire_idx, false)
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

    let node_id = builder.push_enum(tid, member_id, value, wire_index, in_ext);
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
    desc: &AperTypeDesc,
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

    let in_ext = if desc.is_extensible() {
        ctx.active_role = SpanRole::ExtensionMarker;
        let b = reader.read_bit(tape, NodeId::INVALID, SpanRole::ExtensionMarker)?;
        if reader.is_recording() {
            ctx.update_consumed(reader.pos());
        }
        b
    } else {
        false
    };

    let contained_tid = if desc.payload_start != NO_PAYLOAD {
        Some(TypeId::new(desc.payload_start))
    } else {
        None
    };

    let regime = desc.regime().ok_or_else(|| {
        TracerError::decode(reader.pos(), format!("invalid AperRegime {}", desc.aper_regime))
    })?;

    // Check if we have a single contiguous (non-fragmented) payload so CONTAINING can trace directly.
    let (raw_bytes, bit_len, containing_node) = if in_ext || regime == AperRegime::VariableUnconstrained {
        // Peek whether fragmented or single chunk if CONTAINING is active.
        if let Some(inner_tid) = contained_tid {
            decode_aper_unconstrained_bits_with_containing(
                tables, inner_tid, tid, member_id, mark, reader, builder, tape, key_stack, depth,
                ctx,
            )?
        } else {
            let (b, bl, _) = read_unconstrained_bits(reader, tape, NodeId::INVALID, ctx)?;
            (b, bl, None)
        }
    } else {
        match regime {
            AperRegime::ZeroBits => (Vec::new(), 0, None),
            AperRegime::FixedUnaligned => {
                let n_bits = desc.range_or_ub;
                decode_contiguous_bits_payload(
                    tables,
                    contained_tid,
                    tid,
                    member_id,
                    mark,
                    n_bits,
                    reader,
                    builder,
                    tape,
                    key_stack,
                    depth,
                    ctx,
                )?
            }
            AperRegime::FixedAligned => {
                let n_bits = desc.range_or_ub;
                if n_bits > 0 {
                    reader.align_to_byte_diag(tape, NodeId::INVALID, ctx)?;
                }
                decode_contiguous_bits_payload(
                    tables,
                    contained_tid,
                    tid,
                    member_id,
                    mark,
                    n_bits,
                    reader,
                    builder,
                    tape,
                    key_stack,
                    depth,
                    ctx,
                )?
            }
            AperRegime::VariableConstrained => {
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
                let n_bits = (lb + off as i128) as u32;
                // X.691 §11.9.3.3 Note 2: Zero-length BIT STRING does NOT trigger alignment!
                if n_bits > 0 {
                    reader.align_to_byte_diag(tape, NodeId::INVALID, ctx)?;
                    decode_contiguous_bits_payload(
                        tables,
                        contained_tid,
                        tid,
                        member_id,
                        mark,
                        n_bits,
                        reader,
                        builder,
                        tape,
                        key_stack,
                        depth,
                        ctx,
                    )?
                } else {
                    (Vec::new(), 0, None)
                }
            }
            other => {
                return Err(PartialUnwind::raw(TracerError::decode(
                    reader.pos(),
                    format!("unexpected AperRegime {other:?} for BIT STRING"),
                )));
            }
        }
    };

    let node_id = builder.push_bit_string(tid, member_id, &raw_bytes, bit_len, containing_node);
    if tape.mark() == mark {
        builder.record_span(node_id, anchor, 0, SpanRole::Value);
    } else {
        tape.patch_from(mark, node_id);
    }
    Ok(node_id)
}

#[allow(clippy::too_many_arguments)]
fn decode_contiguous_bits_payload(
    tables: &IrTables<'_>,
    contained_tid: Option<TypeId>,
    outer_tid: TypeId,
    outer_member_id: MemberId,
    outer_mark: usize,
    n_bits: u32,
    reader: &mut TracingBitReader<'_>,
    builder: &mut ValueBuilder,
    tape: &mut SpanTape,
    key_stack: &mut Vec<KeyFrame>,
    depth: usize,
    ctx: &mut DecodeContext<'_>,
) -> Result<(Vec<u8>, u32, Option<NodeId>), PartialUnwind> {
    if n_bits == 0 {
        return Ok((Vec::new(), 0, None));
    }
    let start = reader.pos();
    ctx.active_role = SpanRole::Value;
    reader.ensure(n_bits)?;
    if let Some(inner_tid) = contained_tid {
        let raw = reader.peek_packed_bits(start, n_bits)?;
        let mut sub = reader.sub_reader(start, n_bits)?;
        let mut inner_keys = Vec::new();
        ctx.push_container(start, start + n_bits);
        let diag_mark = ctx.diagnostics.len();

        let inner_res = decode_type(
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
        );
        let combined = match inner_res {
            Ok((inner_id, _)) => {
                // APER BIT STRING (CONTAINING T) uses §11.1.4 octet padding!
                match sub.consume_outermost_padding_diag(tape, NodeId::INVALID, false, ctx) {
                    Ok(()) => Ok(inner_id),
                    Err(e) => {
                        ctx.record_tracer_error(
                            &e,
                            reader.data(),
                            total_pdu_bits(reader),
                            Some(inner_id),
                        );
                        Err(PartialUnwind::with_node(inner_id, e))
                    }
                }
            }
            Err(unwind) => Err(unwind),
        };

        let _ = key_stack;
        match combined {
            Ok(inner_id) => {
                ctx.pop_container();
                reader.advance(n_bits)?;
                if reader.is_recording() {
                    ctx.update_consumed(reader.pos());
                }
                return Ok((raw, n_bits, Some(inner_id)));
            }
            Err(unwind) => {
                if ctx.is_tolerant() {
                    let diag_idx =
                        isolate_tolerant_diagnostics(ctx, diag_mark, &unwind.error, reader);
                    ctx.pop_container();
                    let _ = reader.advance(n_bits);
                    if reader.is_recording() {
                        ctx.update_consumed(reader.pos());
                    }
                    let inner_node = unwind.partial_node.unwrap_or_else(|| {
                        let err_node = builder.push_decode_error(
                            inner_tid,
                            MemberId::INVALID,
                            diag_idx,
                            &raw,
                            n_bits,
                        );
                        builder.set_node_anchor(err_node, start);
                        ctx.attach_diag_node(diag_idx, err_node);
                        err_node
                    });
                    return Ok((raw, n_bits, Some(inner_node)));
                } else {
                    let diag_idx = ctx.record_tracer_error(
                        &unwind.error,
                        reader.data(),
                        total_pdu_bits(reader),
                        unwind.partial_node,
                    );
                    ctx.pop_container();
                    let inner_node = unwind.partial_node.unwrap_or_else(|| {
                        let err_node = builder.push_decode_error(
                            inner_tid,
                            MemberId::INVALID,
                            diag_idx,
                            &[],
                            0,
                        );
                        builder.set_node_anchor(
                            err_node,
                            error_bit_offset(&unwind.error, sub.pos()),
                        );
                        ctx.attach_diag_node(diag_idx, err_node);
                        err_node
                    });
                    let container_node = builder.push_bit_string(
                        outer_tid,
                        outer_member_id,
                        &raw,
                        n_bits,
                        Some(inner_node),
                    );
                    tape.patch_from(outer_mark, container_node);
                    ctx.attach_diag_node(diag_idx, container_node);
                    return Err(PartialUnwind::with_node(container_node, unwind.error));
                }
            }
        }
    }
    let bytes = reader.read_packed_bits_raw(n_bits)?;
    reader.record(tape, NodeId::INVALID, start, n_bits, SpanRole::Value);
    if reader.is_recording() {
        ctx.update_consumed(reader.pos());
    }
    Ok((bytes, n_bits, None))
}

#[allow(clippy::too_many_arguments)]
fn decode_aper_unconstrained_bits_with_containing(
    tables: &IrTables<'_>,
    inner_tid: TypeId,
    outer_tid: TypeId,
    outer_member_id: MemberId,
    outer_mark: usize,
    reader: &mut TracingBitReader<'_>,
    builder: &mut ValueBuilder,
    tape: &mut SpanTape,
    key_stack: &mut Vec<KeyFrame>,
    depth: usize,
    ctx: &mut DecodeContext<'_>,
) -> Result<(Vec<u8>, u32, Option<NodeId>), PartialUnwind> {
    match read_unconstrained_length_chunk(
        reader,
        tape,
        NodeId::INVALID,
        SpanRole::LengthDeterminant,
        ctx,
    )? {
        LengthChunk::Final(n) => {
            let n_u32 = u32::try_from(n)
                .map_err(|_| TracerError::decode(reader.pos(), "bit string length exceeds u32"))?;
            decode_contiguous_bits_payload(
                tables,
                Some(inner_tid),
                outer_tid,
                outer_member_id,
                outer_mark,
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
            let mut out = reader.read_bytes(first_n / 8, tape, NodeId::INVALID, SpanRole::Value)?;
            if reader.is_recording() {
                ctx.update_consumed(reader.pos());
            }
            let mut total_bits = first_n as u32;
            loop {
                match read_unconstrained_length_chunk(
                    reader,
                    tape,
                    NodeId::INVALID,
                    SpanRole::LengthDeterminant,
                    ctx,
                )? {
                    LengthChunk::Final(n) => {
                        let n_u32 = n as u32;
                        if n_u32 > 0 {
                            ctx.active_role = SpanRole::Value;
                            let start = reader.pos();
                            let tail = reader.read_packed_bits_raw(n_u32)?;
                            reader.record(tape, NodeId::INVALID, start, n_u32, SpanRole::Value);
                            if reader.is_recording() {
                                ctx.update_consumed(reader.pos());
                            }
                            out.extend(tail);
                            total_bits += n_u32;
                        }
                        break;
                    }
                    LengthChunk::Fragment(n) => {
                        ctx.active_role = SpanRole::Value;
                        out.extend(reader.read_bytes(
                            n / 8,
                            tape,
                            NodeId::INVALID,
                            SpanRole::Value,
                        )?);
                        if reader.is_recording() {
                            ctx.update_consumed(reader.pos());
                        }
                        total_bits += n as u32;
                    }
                }
            }
            let inner = try_decode_unrecorded_inner_aper(
                tables,
                inner_tid,
                &out,
                total_bits,
                builder,
                depth + 1,
            );
            Ok((out, total_bits, inner))
        }
    }
}

fn try_decode_unrecorded_inner_aper(
    tables: &IrTables<'_>,
    inner_tid: TypeId,
    raw: &[u8],
    bit_len: u32,
    builder: &mut ValueBuilder,
    depth: usize,
) -> Option<NodeId> {
    let mut trial_reader = TracingBitReader::new_unrecorded(raw, bit_len);
    let mut trial_builder = ValueBuilder::new();
    let mut trial_tape = SpanTape::new();
    let mut trial_keys = Vec::new();
    let mut trial_ctx = DecodeContext::new(DecodeMode::Strict, tables);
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
    .and_then(|(id, _)| {
        trial_reader
            .consume_outermost_padding_diag(&mut trial_tape, id, false, &mut trial_ctx)
            .map_err(PartialUnwind::from)
    })
    .is_ok();
    if !ok {
        return None;
    }
    let mut real_reader = TracingBitReader::new_unrecorded(raw, bit_len);
    let mut dummy_tape = SpanTape::new();
    let mut real_keys = Vec::new();
    let mut real_ctx = DecodeContext::new(DecodeMode::Strict, tables);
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
    desc: &AperTypeDesc,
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

    let in_ext = if desc.is_extensible() {
        ctx.active_role = SpanRole::ExtensionMarker;
        let b = reader.read_bit(tape, NodeId::INVALID, SpanRole::ExtensionMarker)?;
        if reader.is_recording() {
            ctx.update_consumed(reader.pos());
        }
        b
    } else {
        false
    };

    let contained_tid = if desc.payload_start != NO_PAYLOAD {
        Some(TypeId::new(desc.payload_start))
    } else {
        None
    };

    let regime = desc.regime().ok_or_else(|| {
        TracerError::decode(reader.pos(), format!("invalid AperRegime {}", desc.aper_regime))
    })?;

    let (raw_bytes, containing_node) = if in_ext || regime == AperRegime::VariableUnconstrained {
        if let Some(inner_tid) = contained_tid {
            decode_aper_unconstrained_octets_with_containing(
                tables, inner_tid, tid, member_id, mark, reader, builder, tape, key_stack, depth,
                ctx,
            )?
        } else {
            let (b, _) = read_unconstrained_octets(
                reader,
                tape,
                NodeId::INVALID,
                SpanRole::LengthDeterminant,
                SpanRole::Value,
                ctx,
            )?;
            (b, None)
        }
    } else {
        match regime {
            AperRegime::ZeroBits => (Vec::new(), None),
            AperRegime::FixedUnaligned => {
                let n = desc.range_or_ub as usize;
                decode_contiguous_octets_payload(
                    tables,
                    contained_tid,
                    tid,
                    member_id,
                    mark,
                    n,
                    reader,
                    builder,
                    tape,
                    key_stack,
                    depth,
                    ctx,
                )?
            }
            AperRegime::FixedAligned => {
                let n = desc.range_or_ub as usize;
                if n > 0 {
                    reader.align_to_byte_diag(tape, NodeId::INVALID, ctx)?;
                }
                decode_contiguous_octets_payload(
                    tables,
                    contained_tid,
                    tid,
                    member_id,
                    mark,
                    n,
                    reader,
                    builder,
                    tape,
                    key_stack,
                    depth,
                    ctx,
                )?
            }
            AperRegime::VariableConstrained => {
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
                // X.691 §11.9.3.3 Note 2: Zero-length OCTET STRING does NOT trigger alignment!
                if n > 0 {
                    reader.align_to_byte_diag(tape, NodeId::INVALID, ctx)?;
                    decode_contiguous_octets_payload(
                        tables,
                        contained_tid,
                        tid,
                        member_id,
                        mark,
                        n,
                        reader,
                        builder,
                        tape,
                        key_stack,
                        depth,
                        ctx,
                    )?
                } else {
                    (Vec::new(), None)
                }
            }
            other => {
                return Err(PartialUnwind::raw(TracerError::decode(
                    reader.pos(),
                    format!("unexpected AperRegime {other:?} for OCTET STRING"),
                )));
            }
        }
    };

    let node_id = builder.push_octet_string(tid, member_id, &raw_bytes, containing_node);
    if tape.mark() == mark {
        builder.record_span(node_id, anchor, 0, SpanRole::Value);
    } else {
        tape.patch_from(mark, node_id);
    }
    Ok(node_id)
}

#[allow(clippy::too_many_arguments)]
fn decode_contiguous_octets_payload(
    tables: &IrTables<'_>,
    contained_tid: Option<TypeId>,
    outer_tid: TypeId,
    outer_member_id: MemberId,
    outer_mark: usize,
    n_bytes: usize,
    reader: &mut TracingBitReader<'_>,
    builder: &mut ValueBuilder,
    tape: &mut SpanTape,
    key_stack: &mut Vec<KeyFrame>,
    depth: usize,
    ctx: &mut DecodeContext<'_>,
) -> Result<(Vec<u8>, Option<NodeId>), PartialUnwind> {
    if n_bytes == 0 {
        return Ok((Vec::new(), None));
    }
    let n_bits = u32::try_from(n_bytes.saturating_mul(8))
        .map_err(|_| TracerError::decode(reader.pos(), "octet string exceeds u32 bits"))?;
    let start = reader.pos();
    ctx.active_role = SpanRole::Value;
    reader.ensure(n_bits)?;
    if let Some(inner_tid) = contained_tid {
        let raw = reader.peek_packed_bits(start, n_bits)?;
        let mut sub = reader.sub_reader(start, n_bits)?;
        let mut inner_keys = Vec::new();
        ctx.push_container(start, start + n_bits);
        let diag_mark = ctx.diagnostics.len();

        let inner_res = decode_type(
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
        );
        let combined = match inner_res {
            Ok((inner_id, _)) => {
                match sub.consume_outermost_padding_diag(tape, NodeId::INVALID, false, ctx) {
                    Ok(()) => Ok(inner_id),
                    Err(e) => {
                        ctx.record_tracer_error(
                            &e,
                            reader.data(),
                            total_pdu_bits(reader),
                            Some(inner_id),
                        );
                        Err(PartialUnwind::with_node(inner_id, e))
                    }
                }
            }
            Err(unwind) => Err(unwind),
        };

        let _ = key_stack;
        match combined {
            Ok(inner_id) => {
                ctx.pop_container();
                reader.advance(n_bits)?;
                if reader.is_recording() {
                    ctx.update_consumed(reader.pos());
                }
                return Ok((raw, Some(inner_id)));
            }
            Err(unwind) => {
                if ctx.is_tolerant() {
                    let diag_idx =
                        isolate_tolerant_diagnostics(ctx, diag_mark, &unwind.error, reader);
                    ctx.pop_container();
                    let _ = reader.advance(n_bits);
                    if reader.is_recording() {
                        ctx.update_consumed(reader.pos());
                    }
                    let inner_node = unwind.partial_node.unwrap_or_else(|| {
                        let err_node = builder.push_decode_error(
                            inner_tid,
                            MemberId::INVALID,
                            diag_idx,
                            &raw,
                            n_bits,
                        );
                        builder.set_node_anchor(err_node, start);
                        ctx.attach_diag_node(diag_idx, err_node);
                        err_node
                    });
                    return Ok((raw, Some(inner_node)));
                } else {
                    let diag_idx = ctx.record_tracer_error(
                        &unwind.error,
                        reader.data(),
                        total_pdu_bits(reader),
                        unwind.partial_node,
                    );
                    ctx.pop_container();
                    let inner_node = unwind.partial_node.unwrap_or_else(|| {
                        let err_node = builder.push_decode_error(
                            inner_tid,
                            MemberId::INVALID,
                            diag_idx,
                            &[],
                            0,
                        );
                        builder.set_node_anchor(
                            err_node,
                            error_bit_offset(&unwind.error, sub.pos()),
                        );
                        ctx.attach_diag_node(diag_idx, err_node);
                        err_node
                    });
                    let container_node = builder.push_octet_string(
                        outer_tid,
                        outer_member_id,
                        &raw,
                        Some(inner_node),
                    );
                    tape.patch_from(outer_mark, container_node);
                    ctx.attach_diag_node(diag_idx, container_node);
                    return Err(PartialUnwind::with_node(container_node, unwind.error));
                }
            }
        }
    }
    let bytes = reader.read_bytes(n_bytes, tape, NodeId::INVALID, SpanRole::Value)?;
    if reader.is_recording() {
        ctx.update_consumed(reader.pos());
    }
    Ok((bytes, None))
}

#[allow(clippy::too_many_arguments)]
fn decode_aper_unconstrained_octets_with_containing(
    tables: &IrTables<'_>,
    inner_tid: TypeId,
    outer_tid: TypeId,
    outer_member_id: MemberId,
    outer_mark: usize,
    reader: &mut TracingBitReader<'_>,
    builder: &mut ValueBuilder,
    tape: &mut SpanTape,
    key_stack: &mut Vec<KeyFrame>,
    depth: usize,
    ctx: &mut DecodeContext<'_>,
) -> Result<(Vec<u8>, Option<NodeId>), PartialUnwind> {
    match read_unconstrained_length_chunk(
        reader,
        tape,
        NodeId::INVALID,
        SpanRole::LengthDeterminant,
        ctx,
    )? {
        LengthChunk::Final(n) => decode_contiguous_octets_payload(
            tables,
            Some(inner_tid),
            outer_tid,
            outer_member_id,
            outer_mark,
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
            let mut out = reader.read_bytes(first_n, tape, NodeId::INVALID, SpanRole::Value)?;
            if reader.is_recording() {
                ctx.update_consumed(reader.pos());
            }
            loop {
                match read_unconstrained_length_chunk(
                    reader,
                    tape,
                    NodeId::INVALID,
                    SpanRole::LengthDeterminant,
                    ctx,
                )? {
                    LengthChunk::Final(n) => {
                        if n > 0 {
                            ctx.active_role = SpanRole::Value;
                            out.extend(reader.read_bytes(
                                n,
                                tape,
                                NodeId::INVALID,
                                SpanRole::Value,
                            )?);
                            if reader.is_recording() {
                                ctx.update_consumed(reader.pos());
                            }
                        }
                        break;
                    }
                    LengthChunk::Fragment(n) => {
                        ctx.active_role = SpanRole::Value;
                        out.extend(reader.read_bytes(n, tape, NodeId::INVALID, SpanRole::Value)?);
                        if reader.is_recording() {
                            ctx.update_consumed(reader.pos());
                        }
                    }
                }
            }
            let inner = try_decode_unrecorded_inner_aper(
                tables,
                inner_tid,
                &out,
                (out.len() * 8) as u32,
                builder,
                depth + 1,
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
    desc: &AperTypeDesc,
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
        let b = reader.read_bit(tape, NodeId::INVALID, SpanRole::ExtensionMarker)?;
        if reader.is_recording() {
            ctx.update_consumed(reader.pos());
        }
        b
    } else {
        false
    };

    let b_a = u32::from(desc.bit_width);
    let compacted = TypeFlags::has(desc.flags, TypeFlags::COMPACT_ALPHA);
    let regime = desc.regime().ok_or_else(|| {
        TracerError::decode(reader.pos(), format!("invalid AperRegime {}", desc.aper_regime))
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
            let raw_val = if b_a == 0 {
                0u32
            } else {
                reader.read_bits_u64_raw(b_a)? as u32
            };
            if reader.is_recording() {
                ctx.update_consumed(reader.pos());
            }
            let ch =
                decode_char_codepoint(tables, kind, desc.payload_start, compacted, raw_val, c_pos)?;
            out.push(ch);
        }
        let bit_len = (count as u32).saturating_mul(b_a);
        reader.record(tape, NodeId::INVALID, chunk_start, bit_len, SpanRole::Value);
        Ok(())
    };

    if in_ext || regime == AperRegime::VariableUnconstrained {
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
            AperRegime::ZeroBits => {}
            AperRegime::FixedUnaligned => {
                let n = desc.range_or_ub as usize;
                read_chars(n, reader, tape, &mut out, ctx)?;
            }
            AperRegime::FixedAligned => {
                let n = desc.range_or_ub as usize;
                if n > 0 {
                    reader.align_to_byte_diag(tape, NodeId::INVALID, ctx)?;
                }
                read_chars(n, reader, tape, &mut out, ctx)?;
            }
            AperRegime::VariableConstrained => {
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
                // X.691 §30.5.7 & §11.9.3.3 Note 2: align iff n > 0 AND aub * b_A >= 16 (ALIGN_PAYLOAD).
                if n > 0 {
                    if TypeFlags::has(desc.flags, TypeFlags::ALIGN_PAYLOAD) {
                        reader.align_to_byte_diag(tape, NodeId::INVALID, ctx)?;
                    }
                    read_chars(n, reader, tape, &mut out, ctx)?;
                }
            }
            other => {
                return Err(TracerError::decode(
                    reader.pos(),
                    format!("unexpected AperRegime {other:?} for {kind:?}"),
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
    tid: TypeId,
    desc: &AperTypeDesc,
    member_id: MemberId,
    reader: &mut TracingBitReader<'_>,
    builder: &mut ValueBuilder,
    tape: &mut SpanTape,
    key_stack: &mut Vec<KeyFrame>,
    depth: usize,
    ctx: &mut DecodeContext<'_>,
) -> Result<NodeId, PartialUnwind> {
    let seq_node = builder.begin_sequence(tid, member_id);
    ctx.set_top_frame_node(seq_node);
    let anchor = reader.pos();
    let mark = tape.mark();
    let mut children = Vec::with_capacity(usize::from(desc.payload_count));
    let mut unknown_extensions = Vec::new();
    let mut unknown_ext_bitmap_len = 0u32;

    // 1. Extension marker bit (X.691 §19.1)
    let has_ext = if desc.is_extensible() {
        ctx.active_role = SpanRole::ExtensionMarker;
        match reader.read_bit(tape, seq_node, SpanRole::ExtensionMarker) {
            Ok(b) => {
                if reader.is_recording() {
                    ctx.update_consumed(reader.pos());
                }
                b
            }
            Err(e) => {
                let err_node =
                    make_error_node(TypeId::INVALID, MemberId::INVALID, &e, reader, builder, ctx);
                children.push(err_node);
                builder.finish_sequence(seq_node, &children, 0, &unknown_extensions);
                if tape.mark() == mark {
                    builder.set_node_anchor(seq_node, anchor);
                }
                return Err(PartialUnwind::with_node(seq_node, e));
            }
        }
    } else {
        false
    };

    // 2. Root OPTIONAL/DEFAULT preamble bitmap (X.691 §19.2–§19.3)
    let preamble_count = count_root_preamble_bits(tables, desc);
    let preamble_res: Result<Vec<bool>, TracerError> = if preamble_count == 0 {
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
            if reader.is_recording() {
                ctx.update_consumed(reader.pos());
            }
        })
    } else {
        // Fragmented root preamble (>= 64K optional components, X.691 §19.3)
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
                            if reader.is_recording() {
                                ctx.update_consumed(reader.pos());
                            }
                        }
                        break;
                    }
                    LengthChunk::Fragment(n) => {
                        ctx.active_role = SpanRole::PreambleBitmap;
                        let s = reader.pos();
                        all.extend(reader.read_bitmap_raw(n)?);
                        reader.record(tape, seq_node, s, n as u32, SpanRole::PreambleBitmap);
                        if reader.is_recording() {
                            ctx.update_consumed(reader.pos());
                        }
                    }
                }
            }
            Ok(all)
        })()
    };

    let preamble_bits = match preamble_res {
        Ok(bits) => bits,
        Err(e) => {
            let err_node =
                make_error_node(TypeId::INVALID, MemberId::INVALID, &e, reader, builder, ctx);
            children.push(err_node);
            builder.finish_sequence(seq_node, &children, 0, &unknown_extensions);
            if tape.mark() == mark {
                builder.set_node_anchor(seq_node, anchor);
            }
            return Err(PartialUnwind::with_node(seq_node, e));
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
                Some(&m) => m,
                None => {
                    let e = TracerError::decode(reader.pos(), format!("invalid {mid}"));
                    let err_node = make_error_node(TypeId::INVALID, mid, &e, reader, builder, ctx);
                    children.push(err_node);
                    return Err(PartialUnwind::raw(e));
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
            let ext_bitmap = match read_ext_bitmap_aper(reader, tape, seq_node, ctx) {
                Ok(bm) => bm,
                Err(e) => {
                    let err_node = make_error_node(
                        TypeId::INVALID,
                        MemberId::INVALID,
                        &e,
                        reader,
                        builder,
                        ctx,
                    );
                    children.push(err_node);
                    return Err(PartialUnwind::raw(e));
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
                    let err_node = make_error_node(
                        TypeId::INVALID,
                        MemberId::INVALID,
                        &e,
                        reader,
                        builder,
                        ctx,
                    );
                    children.push(err_node);
                    return Err(PartialUnwind::raw(e));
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
                            match decode_aper_open_type_ext_single(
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
                            if let Err(unwind) = decode_aper_open_type_ext_group(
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
                    // Unknown trailing extension addition: preserve Open Type octets losslessly!
                    let unk_mark = tape.mark();
                    let (raw, _) = match read_unconstrained_octets(
                        reader,
                        tape,
                        NodeId::INVALID,
                        SpanRole::OpenTypeLength,
                        SpanRole::Value,
                        ctx,
                    ) {
                        Ok(r) => r,
                        Err(e) => {
                            let err_node = make_error_node(
                                TypeId::INVALID,
                                MemberId::INVALID,
                                &e,
                                reader,
                                builder,
                                ctx,
                            );
                            tape.patch_from(unk_mark, err_node);
                            children.push(err_node);
                            return Err(PartialUnwind::raw(e));
                        }
                    };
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
            }

            if !unknown_extensions.is_empty() || ext_bitmap.len() != ext_slots.len() {
                unknown_ext_bitmap_len = ext_bitmap.len() as u32;
            }
        }
        Ok(())
    })();

    key_stack.pop();
    builder.finish_sequence(
        seq_node,
        &children,
        unknown_ext_bitmap_len,
        &unknown_extensions,
    );
    if tape.mark() == mark {
        builder.record_span(seq_node, anchor, 0, SpanRole::Value);
    }
    match body_res {
        Ok(()) => Ok(seq_node),
        Err(unwind) => Err(PartialUnwind::with_node(seq_node, unwind.error)),
    }
}

#[allow(clippy::too_many_arguments)]
fn decode_aper_open_type_ext_single(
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
        Err(e) => {
            let err_node = make_error_node(field_tid, ext_mid, &e, reader, builder, ctx);
            return Err(PartialUnwind::with_node(err_node, e));
        }
    };

    match chunk {
        LengthChunk::Final(n) => {
            if n == 0 {
                ctx.active_role = SpanRole::OpenTypeLength;
                let e = TracerError::decode(
                    reader.pos(),
                    "Open Type extension addition cannot have 0 octets (X.691 §11.2.1)",
                );
                let err_node = make_error_node(field_tid, ext_mid, &e, reader, builder, ctx);
                return Err(PartialUnwind::with_node(err_node, e));
            }
            let n_bits = match u32::try_from(n.saturating_mul(8)) {
                Ok(b) => b,
                Err(_) => {
                    let e = TracerError::decode(
                        reader.pos(),
                        "Open Type extension addition length exceeds u32 bits",
                    );
                    let err_node = make_error_node(field_tid, ext_mid, &e, reader, builder, ctx);
                    return Err(PartialUnwind::with_node(err_node, e));
                }
            };
            let start = reader.pos();
            ctx.active_role = SpanRole::Value;
            if let Err(e) = reader.ensure(n_bits) {
                let err_node = make_error_node(field_tid, ext_mid, &e, reader, builder, ctx);
                return Err(PartialUnwind::with_node(err_node, e));
            }
            let mut sub = match reader.sub_reader(start, n_bits) {
                Ok(s) => s,
                Err(e) => {
                    let err_node = make_error_node(field_tid, ext_mid, &e, reader, builder, ctx);
                    return Err(PartialUnwind::with_node(err_node, e));
                }
            };

            ctx.push_container(start, start + n_bits);
            let diag_mark = ctx.diagnostics.len();
            let inner_res = decode_type(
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
            );
            let combined = match inner_res {
                Ok((inner_id, key_opt)) => {
                    match sub.consume_outermost_padding_diag(tape, owner_node, false, ctx) {
                        Ok(()) => Ok((inner_id, key_opt)),
                        Err(e) => {
                            ctx.record_tracer_error(
                                &e,
                                reader.data(),
                                total_pdu_bits(reader),
                                Some(inner_id),
                            );
                            Err(PartialUnwind::with_node(inner_id, e))
                        }
                    }
                }
                Err(unwind) => Err(unwind),
            };

            match combined {
                Ok(res) => {
                    ctx.pop_container();
                    reader.advance(n_bits)?;
                    if reader.is_recording() {
                        ctx.update_consumed(reader.pos());
                    }
                    Ok(res)
                }
                Err(unwind) => {
                    if ctx.is_tolerant() {
                        let diag_idx =
                            isolate_tolerant_diagnostics(ctx, diag_mark, &unwind.error, reader);
                        ctx.pop_container();
                        let raw = reader.peek_packed_bits(start, n_bits).unwrap_or_default();
                        let _ = reader.advance(n_bits);
                        if reader.is_recording() {
                            ctx.update_consumed(reader.pos());
                        }
                        let node = unwind.partial_node.unwrap_or_else(|| {
                            let err_node = builder.push_decode_error(
                                field_tid,
                                ext_mid,
                                diag_idx,
                                &raw,
                                n_bits,
                            );
                            builder.set_node_anchor(err_node, start);
                            ctx.attach_diag_node(diag_idx, err_node);
                            err_node
                        });
                        Ok((node, None))
                    } else {
                        let diag_idx = ctx.record_tracer_error(
                            &unwind.error,
                            reader.data(),
                            total_pdu_bits(reader),
                            unwind.partial_node,
                        );
                        ctx.pop_container();
                        let node = unwind.partial_node.unwrap_or_else(|| {
                            let err_node = builder.push_decode_error(
                                field_tid,
                                ext_mid,
                                diag_idx,
                                &[],
                                0,
                            );
                            builder.set_node_anchor(
                                err_node,
                                error_bit_offset(&unwind.error, sub.pos()),
                            );
                            ctx.attach_diag_node(diag_idx, err_node);
                            err_node
                        });
                        Err(PartialUnwind::with_node(node, unwind.error))
                    }
                }
            }
        }
        LengthChunk::Fragment(first_n) => {
            ctx.active_role = SpanRole::Value;
            let mut raw = match reader.read_bytes(first_n, tape, owner_node, SpanRole::Value) {
                Ok(b) => {
                    if reader.is_recording() {
                        ctx.update_consumed(reader.pos());
                    }
                    b
                }
                Err(e) => {
                    let err_node = make_error_node(field_tid, ext_mid, &e, reader, builder, ctx);
                    return Err(PartialUnwind::with_node(err_node, e));
                }
            };
            loop {
                let next_chunk = match read_unconstrained_length_chunk(
                    reader,
                    tape,
                    owner_node,
                    SpanRole::OpenTypeLength,
                    ctx,
                ) {
                    Ok(c) => c,
                    Err(e) => {
                        let err_node =
                            make_error_node(field_tid, ext_mid, &e, reader, builder, ctx);
                        return Err(PartialUnwind::with_node(err_node, e));
                    }
                };
                match next_chunk {
                    LengthChunk::Final(n) => {
                        if n > 0 {
                            ctx.active_role = SpanRole::Value;
                            match reader.read_bytes(n, tape, owner_node, SpanRole::Value) {
                                Ok(b) => {
                                    raw.extend(b);
                                    if reader.is_recording() {
                                        ctx.update_consumed(reader.pos());
                                    }
                                }
                                Err(e) => {
                                    let err_node = make_error_node(
                                        field_tid, ext_mid, &e, reader, builder, ctx,
                                    );
                                    return Err(PartialUnwind::with_node(err_node, e));
                                }
                            }
                        }
                        break;
                    }
                    LengthChunk::Fragment(n) => {
                        ctx.active_role = SpanRole::Value;
                        match reader.read_bytes(n, tape, owner_node, SpanRole::Value) {
                            Ok(b) => {
                                raw.extend(b);
                                if reader.is_recording() {
                                    ctx.update_consumed(reader.pos());
                                }
                            }
                            Err(e) => {
                                let err_node =
                                    make_error_node(field_tid, ext_mid, &e, reader, builder, ctx);
                                return Err(PartialUnwind::with_node(err_node, e));
                            }
                        }
                    }
                }
            }
            let raw_bits = (raw.len() * 8) as u32;
            let mut sub = TracingBitReader::new_unrecorded(&raw, raw_bits);
            let mut dummy_tape = SpanTape::new();
            ctx.push_container(0, raw_bits);
            let diag_mark = ctx.diagnostics.len();
            let inner_res = decode_type(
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
            );
            let combined = match inner_res {
                Ok((inner_id, key_opt)) => {
                    match sub.consume_outermost_padding_diag(
                        &mut dummy_tape,
                        owner_node,
                        false,
                        ctx,
                    ) {
                        Ok(()) => Ok((inner_id, key_opt)),
                        Err(e) => {
                            ctx.record_tracer_error(&e, &raw, raw_bits, Some(inner_id));
                            Err(PartialUnwind::with_node(inner_id, e))
                        }
                    }
                }
                Err(unwind) => Err(unwind),
            };
            match combined {
                Ok(res) => {
                    ctx.pop_container();
                    Ok(res)
                }
                Err(unwind) => {
                    if ctx.is_tolerant() {
                        let diag_idx =
                            isolate_tolerant_diagnostics(ctx, diag_mark, &unwind.error, &sub);
                        ctx.pop_container();
                        let node = unwind.partial_node.unwrap_or_else(|| {
                            let err_node = builder.push_decode_error(
                                field_tid,
                                ext_mid,
                                diag_idx,
                                &raw,
                                raw_bits,
                            );
                            builder.set_node_anchor(err_node, reader.pos());
                            ctx.attach_diag_node(diag_idx, err_node);
                            err_node
                        });
                        Ok((node, None))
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
fn decode_aper_ext_group_body(
    tables: &IrTables<'_>,
    seq_node: NodeId,
    seq_member_base: usize,
    group: vasn_ir::ExtGroupEntry,
    sub: &mut TracingBitReader<'_>,
    builder: &mut ValueBuilder,
    tape: &mut SpanTape,
    key_stack: &mut Vec<KeyFrame>,
    children: &mut Vec<NodeId>,
    depth: usize,
    ctx: &mut DecodeContext<'_>,
) -> Result<(), PartialUnwind> {
    let p_bits = usize::from(group.preamble_bits);
    let group_bitmap = if p_bits > 0 {
        ctx.active_role = SpanRole::PreambleBitmap;
        let bm_start = sub.pos();
        match sub.read_bitmap_raw(p_bits) {
            Ok(bm) => {
                sub.record(
                    tape,
                    seq_node,
                    bm_start,
                    p_bits as u32,
                    SpanRole::PreambleBitmap,
                );
                if sub.is_recording() {
                    ctx.update_consumed(sub.pos());
                }
                bm
            }
            Err(e) => {
                let err_node =
                    make_error_node(TypeId::INVALID, MemberId::INVALID, &e, sub, builder, ctx);
                children.push(err_node);
                return Err(PartialUnwind::raw(e));
            }
        }
    } else {
        Vec::new()
    };

    let mut p_idx = 0usize;
    for offset in 0..usize::from(group.member_count) {
        let mid = MemberId::new(group.member_start + offset as u32);
        let member = match tables.member(mid) {
            Some(&m) => m,
            None => {
                let e = TracerError::decode(sub.pos(), format!("invalid {mid}"));
                let err_node = make_error_node(TypeId::INVALID, mid, &e, sub, builder, ctx);
                children.push(err_node);
                return Err(PartialUnwind::raw(e));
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
                builder,
                tape,
                key_stack,
                depth,
                ctx,
            ) {
                Ok((cid, key_opt)) => {
                    record_member_key(key_opt, local_idx, member.flags, key_stack);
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
    if let Err(e) = sub.consume_outermost_padding_diag(tape, seq_node, false, ctx) {
        ctx.record_tracer_error(&e, sub.data(), total_pdu_bits(sub), Some(seq_node));
        return Err(PartialUnwind::raw(e));
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn decode_aper_open_type_ext_group(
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
    let chunk = match read_unconstrained_length_chunk(
        reader,
        tape,
        seq_node,
        SpanRole::OpenTypeLength,
        ctx,
    ) {
        Ok(c) => c,
        Err(e) => {
            let err_node =
                make_error_node(TypeId::INVALID, MemberId::INVALID, &e, reader, builder, ctx);
            children.push(err_node);
            return Err(PartialUnwind::raw(e));
        }
    };

    match chunk {
        LengthChunk::Final(n) => {
            if n == 0 {
                ctx.active_role = SpanRole::OpenTypeLength;
                let e = TracerError::decode(
                    reader.pos(),
                    "ExtensionAdditionGroup Open Type cannot have 0 octets (X.691 §11.2.1)",
                );
                let err_node =
                    make_error_node(TypeId::INVALID, MemberId::INVALID, &e, reader, builder, ctx);
                children.push(err_node);
                return Err(PartialUnwind::raw(e));
            }
            let n_bits = match u32::try_from(n.saturating_mul(8)) {
                Ok(b) => b,
                Err(_) => {
                    let e = TracerError::decode(
                        reader.pos(),
                        "ExtensionAdditionGroup Open Type length exceeds u32 bits",
                    );
                    let err_node = make_error_node(
                        TypeId::INVALID,
                        MemberId::INVALID,
                        &e,
                        reader,
                        builder,
                        ctx,
                    );
                    children.push(err_node);
                    return Err(PartialUnwind::raw(e));
                }
            };
            let start = reader.pos();
            ctx.active_role = SpanRole::Value;
            if let Err(e) = reader.ensure(n_bits) {
                let err_node =
                    make_error_node(TypeId::INVALID, MemberId::INVALID, &e, reader, builder, ctx);
                children.push(err_node);
                return Err(PartialUnwind::raw(e));
            }
            let mut sub = match reader.sub_reader(start, n_bits) {
                Ok(s) => s,
                Err(e) => {
                    let err_node = make_error_node(
                        TypeId::INVALID,
                        MemberId::INVALID,
                        &e,
                        reader,
                        builder,
                        ctx,
                    );
                    children.push(err_node);
                    return Err(PartialUnwind::raw(e));
                }
            };

            ctx.push_container(start, start + n_bits);
            let diag_mark = ctx.diagnostics.len();
            let children_mark = children.len();
            let res = decode_aper_ext_group_body(
                tables,
                seq_node,
                seq_member_base,
                group,
                &mut sub,
                builder,
                tape,
                key_stack,
                children,
                depth,
                ctx,
            );

            match res {
                Ok(()) => {
                    ctx.pop_container();
                    reader.advance(n_bits)?;
                    if reader.is_recording() {
                        ctx.update_consumed(reader.pos());
                    }
                    Ok(())
                }
                Err(unwind) => {
                    if ctx.is_tolerant() {
                        let diag_idx =
                            isolate_tolerant_diagnostics(ctx, diag_mark, &unwind.error, reader);
                        ctx.pop_container();
                        let raw = reader.peek_packed_bits(start, n_bits).unwrap_or_default();
                        let _ = reader.advance(n_bits);
                        if reader.is_recording() {
                            ctx.update_consumed(reader.pos());
                        }
                        if children.len() == children_mark {
                            let err_node = builder.push_decode_error(
                                TypeId::INVALID,
                                MemberId::INVALID,
                                diag_idx,
                                &raw,
                                n_bits,
                            );
                            builder.set_node_anchor(err_node, start);
                            ctx.attach_diag_node(diag_idx, err_node);
                            children.push(err_node);
                        }
                        Ok(())
                    } else {
                        ctx.record_tracer_error(
                            &unwind.error,
                            reader.data(),
                            total_pdu_bits(reader),
                            Some(seq_node),
                        );
                        ctx.pop_container();
                        Err(unwind)
                    }
                }
            }
        }
        LengthChunk::Fragment(first_n) => {
            ctx.active_role = SpanRole::Value;
            let mut raw = match reader.read_bytes(first_n, tape, seq_node, SpanRole::Value) {
                Ok(b) => {
                    if reader.is_recording() {
                        ctx.update_consumed(reader.pos());
                    }
                    b
                }
                Err(e) => {
                    let err_node = make_error_node(
                        TypeId::INVALID,
                        MemberId::INVALID,
                        &e,
                        reader,
                        builder,
                        ctx,
                    );
                    children.push(err_node);
                    return Err(PartialUnwind::raw(e));
                }
            };
            loop {
                let next_chunk = match read_unconstrained_length_chunk(
                    reader,
                    tape,
                    seq_node,
                    SpanRole::OpenTypeLength,
                    ctx,
                ) {
                    Ok(c) => c,
                    Err(e) => {
                        let err_node = make_error_node(
                            TypeId::INVALID,
                            MemberId::INVALID,
                            &e,
                            reader,
                            builder,
                            ctx,
                        );
                        children.push(err_node);
                        return Err(PartialUnwind::raw(e));
                    }
                };
                match next_chunk {
                    LengthChunk::Final(n) => {
                        if n > 0 {
                            ctx.active_role = SpanRole::Value;
                            match reader.read_bytes(n, tape, seq_node, SpanRole::Value) {
                                Ok(b) => {
                                    raw.extend(b);
                                    if reader.is_recording() {
                                        ctx.update_consumed(reader.pos());
                                    }
                                }
                                Err(e) => {
                                    let err_node = make_error_node(
                                        TypeId::INVALID,
                                        MemberId::INVALID,
                                        &e,
                                        reader,
                                        builder,
                                        ctx,
                                    );
                                    children.push(err_node);
                                    return Err(PartialUnwind::raw(e));
                                }
                            }
                        }
                        break;
                    }
                    LengthChunk::Fragment(n) => {
                        ctx.active_role = SpanRole::Value;
                        match reader.read_bytes(n, tape, seq_node, SpanRole::Value) {
                            Ok(b) => {
                                raw.extend(b);
                                if reader.is_recording() {
                                    ctx.update_consumed(reader.pos());
                                }
                            }
                            Err(e) => {
                                let err_node = make_error_node(
                                    TypeId::INVALID,
                                    MemberId::INVALID,
                                    &e,
                                    reader,
                                    builder,
                                    ctx,
                                );
                                children.push(err_node);
                                return Err(PartialUnwind::raw(e));
                            }
                        }
                    }
                }
            }
            let raw_bits = (raw.len() * 8) as u32;
            let mut sub = TracingBitReader::new_unrecorded(&raw, raw_bits);
            let mut dummy_tape = SpanTape::new();
            ctx.push_container(0, raw_bits);
            let diag_mark = ctx.diagnostics.len();
            let children_mark = children.len();
            let res = decode_aper_ext_group_body(
                tables,
                seq_node,
                seq_member_base,
                group,
                &mut sub,
                builder,
                &mut dummy_tape,
                key_stack,
                children,
                depth,
                ctx,
            );
            match res {
                Ok(()) => {
                    ctx.pop_container();
                    Ok(())
                }
                Err(unwind) => {
                    if ctx.is_tolerant() {
                        let diag_idx =
                            isolate_tolerant_diagnostics(ctx, diag_mark, &unwind.error, &sub);
                        ctx.pop_container();
                        if children.len() == children_mark {
                            let err_node = builder.push_decode_error(
                                TypeId::INVALID,
                                MemberId::INVALID,
                                diag_idx,
                                &raw,
                                raw_bits,
                            );
                            builder.set_node_anchor(err_node, reader.pos());
                            ctx.attach_diag_node(diag_idx, err_node);
                            children.push(err_node);
                        }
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
    desc: &AperTypeDesc,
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

    let in_ext = if desc.is_extensible() {
        ctx.active_role = SpanRole::ExtensionMarker;
        match reader.read_bit(tape, list_node, SpanRole::ExtensionMarker) {
            Ok(b) => {
                if reader.is_recording() {
                    ctx.update_consumed(reader.pos());
                }
                b
            }
            Err(e) => {
                let err_node =
                    make_error_node(TypeId::INVALID, MemberId::INVALID, &e, reader, builder, ctx);
                elements.push(err_node);
                builder.finish_sequence_of(list_node, &elements);
                if tape.mark() == mark {
                    builder.set_node_anchor(list_node, anchor);
                }
                return Err(PartialUnwind::with_node(list_node, e));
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
                format!("invalid AperRegime {}", desc.aper_regime),
            );
            let err_node =
                make_error_node(TypeId::INVALID, MemberId::INVALID, &e, reader, builder, ctx);
            elements.push(err_node);
            builder.finish_sequence_of(list_node, &elements);
            return Err(PartialUnwind::with_node(list_node, e));
        }
    };

    let body_res: Result<(), PartialUnwind> = (|| {
        if in_ext || regime == AperRegime::VariableUnconstrained {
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
                        let err_node = make_error_node(
                            TypeId::INVALID,
                            MemberId::INVALID,
                            &e,
                            reader,
                            builder,
                            ctx,
                        );
                        elements.push(err_node);
                        return Err(PartialUnwind::raw(e));
                    }
                };
                match chunk {
                    LengthChunk::Final(n) => {
                        for _ in 0..n {
                            let idx = elements.len();
                            match decode_type(
                                tables,
                                elem_tid,
                                MemberId::INVALID,
                                None,
                                Some(idx),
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
                        break;
                    }
                    LengthChunk::Fragment(n) => {
                        for _ in 0..n {
                            let idx = elements.len();
                            match decode_type(
                                tables,
                                elem_tid,
                                MemberId::INVALID,
                                None,
                                Some(idx),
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
                }
            }
        } else {
            let count = match regime {
                AperRegime::ZeroBits => 0usize,
                AperRegime::FixedUnaligned | AperRegime::FixedAligned => desc.range_or_ub as usize,
                AperRegime::VariableConstrained => {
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
                        Ok(o) => o,
                        Err(e) => {
                            let err_node = make_error_node(
                                TypeId::INVALID,
                                MemberId::INVALID,
                                &e,
                                reader,
                                builder,
                                ctx,
                            );
                            elements.push(err_node);
                            return Err(PartialUnwind::raw(e));
                        }
                    };
                    (lb + off as i128) as usize
                }
                other => {
                    let e = TracerError::decode(
                        reader.pos(),
                        format!("unexpected AperRegime {other:?} for SEQUENCE OF"),
                    );
                    let err_node = make_error_node(
                        TypeId::INVALID,
                        MemberId::INVALID,
                        &e,
                        reader,
                        builder,
                        ctx,
                    );
                    elements.push(err_node);
                    return Err(PartialUnwind::raw(e));
                }
            };
            elements.reserve(count.min(4096));
            for idx in 0..count {
                match decode_type(
                    tables,
                    elem_tid,
                    MemberId::INVALID,
                    None,
                    Some(idx),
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
    desc: &AperTypeDesc,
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

    let in_ext = if desc.is_extensible() {
        ctx.active_role = SpanRole::ExtensionMarker;
        match reader.read_bit(tape, choice_node, SpanRole::ExtensionMarker) {
            Ok(b) => {
                if reader.is_recording() {
                    ctx.update_consumed(reader.pos());
                }
                b
            }
            Err(e) => {
                let err_node =
                    make_error_node(TypeId::INVALID, MemberId::INVALID, &e, reader, builder, ctx);
                builder.finish_choice(choice_node, 0, false, err_node);
                if tape.mark() == mark {
                    builder.set_node_anchor(choice_node, anchor);
                }
                return Err(PartialUnwind::with_node(choice_node, e));
            }
        }
    } else {
        false
    };

    let (alt_index, child_id) = if in_ext {
        let ext_idx = match read_normally_small_non_neg(
            reader,
            tape,
            choice_node,
            SpanRole::ChoiceIndex,
            ctx,
        ) {
            Ok(i) => i,
            Err(e) => {
                let err_node =
                    make_error_node(TypeId::INVALID, MemberId::INVALID, &e, reader, builder, ctx);
                builder.finish_choice(choice_node, 0, true, err_node);
                return Err(PartialUnwind::with_node(choice_node, e));
            }
        };
        if ext_idx < u32::from(desc.ext_count) {
            let alt_mid = MemberId::new(
                desc.payload_start + u32::from(desc.payload_count) + ext_idx,
            );
            let member = match tables.member(alt_mid) {
                Some(&m) => m,
                None => {
                    let e = TracerError::decode(reader.pos(), format!("invalid {alt_mid}"));
                    let err_node =
                        make_error_node(TypeId::INVALID, alt_mid, &e, reader, builder, ctx);
                    builder.finish_choice(choice_node, ext_idx, true, err_node);
                    return Err(PartialUnwind::with_node(choice_node, e));
                }
            };
            // X.691 §23.8: extension alternative is wrapped in an Open Type!
            match decode_aper_open_type_ext_single(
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
                Ok((cid, _)) => (ext_idx, cid),
                Err(unwind) => {
                    let child = unwind.partial_node.unwrap_or_else(|| {
                        make_error_node(
                            member.type_id,
                            alt_mid,
                            &unwind.error,
                            reader,
                            builder,
                            ctx,
                        )
                    });
                    builder.finish_choice(choice_node, ext_idx, true, child);
                    return Err(PartialUnwind::with_node(choice_node, unwind.error));
                }
            }
        } else {
            // Unknown extension alternative: preserve Open Type wrapper octets losslessly!
            let unk_mark = tape.mark();
            let (raw, _) = match read_unconstrained_octets(
                reader,
                tape,
                NodeId::INVALID,
                SpanRole::OpenTypeLength,
                SpanRole::Value,
                ctx,
            ) {
                Ok(r) => r,
                Err(e) => {
                    let err_node = make_error_node(
                        TypeId::INVALID,
                        MemberId::INVALID,
                        &e,
                        reader,
                        builder,
                        ctx,
                    );
                    tape.patch_from(unk_mark, err_node);
                    builder.finish_choice(choice_node, ext_idx, true, err_node);
                    return Err(PartialUnwind::with_node(choice_node, e));
                }
            };
            let bit_len = (raw.len() * 8) as u32;
            let unk_id = builder.push_unknown_extension(
                TypeId::INVALID,
                MemberId::INVALID,
                ext_idx,
                &raw,
                bit_len,
            );
            tape.patch_from(unk_mark, unk_id);
            (ext_idx, unk_id)
        }
    } else {
        let root_count = usize::from(desc.payload_count);
        if root_count == 0 {
            let e = TracerError::decode(reader.pos(), "CHOICE has 0 root alternatives");
            let err_node =
                make_error_node(TypeId::INVALID, MemberId::INVALID, &e, reader, builder, ctx);
            builder.finish_choice(choice_node, 0, false, err_node);
            return Err(PartialUnwind::with_node(choice_node, e));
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
                Ok(off) => off as u32,
                Err(e) => {
                    let err_node = make_error_node(
                        TypeId::INVALID,
                        MemberId::INVALID,
                        &e,
                        reader,
                        builder,
                        ctx,
                    );
                    builder.finish_choice(choice_node, 0, false, err_node);
                    return Err(PartialUnwind::with_node(choice_node, e));
                }
            }
        };
        let alt_mid = MemberId::new(desc.payload_start + idx);
        let member = match tables.member(alt_mid) {
            Some(&m) => m,
            None => {
                let e = TracerError::decode(reader.pos(), format!("invalid {alt_mid}"));
                let err_node = make_error_node(TypeId::INVALID, alt_mid, &e, reader, builder, ctx);
                builder.finish_choice(choice_node, idx, false, err_node);
                return Err(PartialUnwind::with_node(choice_node, e));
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
            Ok((cid, _)) => (idx, cid),
            Err(unwind) => {
                let child = unwind.partial_node.unwrap_or_else(|| {
                    make_error_node(
                        member.type_id,
                        alt_mid,
                        &unwind.error,
                        reader,
                        builder,
                        ctx,
                    )
                });
                builder.finish_choice(choice_node, idx, false, child);
                return Err(PartialUnwind::with_node(choice_node, unwind.error));
            }
        }
    };

    builder.finish_choice(choice_node, alt_index, in_ext, child_id);
    if tape.mark() == mark {
        builder.record_span(choice_node, anchor, 0, SpanRole::Value);
    }
    Ok(choice_node)
}

#[allow(clippy::too_many_arguments)]
fn decode_open_type(
    tables: &IrTables<'_>,
    tid: TypeId,
    desc: &AperTypeDesc,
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
            let err_node =
                make_error_node(TypeId::INVALID, MemberId::INVALID, &e, reader, builder, ctx);
            builder.finish_open_type(ot_node, Some(err_node), &[], 0);
            builder.set_node_anchor(ot_node, anchor);
            return Err(PartialUnwind::with_node(ot_node, e));
        }
    };

    match chunk {
        LengthChunk::Final(n) => {
            if n == 0 {
                ctx.active_role = SpanRole::OpenTypeLength;
                let e = TracerError::decode(
                    reader.pos(),
                    "Open Type cannot have 0 octets (X.691 §11.2.1)",
                );
                let err_node = make_error_node(
                    TypeId::INVALID,
                    MemberId::INVALID,
                    &e,
                    reader,
                    builder,
                    ctx,
                );
                builder.finish_open_type(ot_node, Some(err_node), &[], 0);
                return Err(PartialUnwind::with_node(ot_node, e));
            }
            let n_bits = match u32::try_from(n.saturating_mul(8)) {
                Ok(b) => b,
                Err(_) => {
                    let e =
                        TracerError::decode(reader.pos(), "Open Type length exceeds u32 bits");
                    let err_node = make_error_node(
                        TypeId::INVALID,
                        MemberId::INVALID,
                        &e,
                        reader,
                        builder,
                        ctx,
                    );
                    builder.finish_open_type(ot_node, Some(err_node), &[], 0);
                    return Err(PartialUnwind::with_node(ot_node, e));
                }
            };
            let start = reader.pos();
            ctx.active_role = SpanRole::Value;
            if let Err(e) = reader.ensure(n_bits) {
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
                            let child = inner_unwind.partial_node.or_else(|| {
                                Some(make_error_node(
                                    target_tid,
                                    MemberId::INVALID,
                                    &inner_unwind.error,
                                    &sub,
                                    builder,
                                    ctx,
                                ))
                            });
                            builder.finish_open_type(ot_node, child, &avail_raw, avail_bits);
                            return Err(PartialUnwind::with_node(ot_node, inner_unwind.error));
                        }
                    }
                }
                let err_node = make_error_node(
                    TypeId::INVALID,
                    MemberId::INVALID,
                    &e,
                    reader,
                    builder,
                    ctx,
                );
                builder.finish_open_type(ot_node, Some(err_node), &[], 0);
                return Err(PartialUnwind::with_node(ot_node, e));
            }
            let raw = match reader.peek_packed_bits(start, n_bits) {
                Ok(r) => r,
                Err(e) => {
                    let err_node = make_error_node(
                        TypeId::INVALID,
                        MemberId::INVALID,
                        &e,
                        reader,
                        builder,
                        ctx,
                    );
                    builder.finish_open_type(ot_node, Some(err_node), &[], 0);
                    return Err(PartialUnwind::with_node(ot_node, e));
                }
            };

            if let Some(target_tid) = target_tid_opt {
                let mut sub = match reader.sub_reader(start, n_bits) {
                    Ok(s) => s,
                    Err(e) => {
                        let err_node = make_error_node(
                            target_tid,
                            MemberId::INVALID,
                            &e,
                            reader,
                            builder,
                            ctx,
                        );
                        builder.finish_open_type(ot_node, Some(err_node), &raw, n_bits);
                        return Err(PartialUnwind::with_node(ot_node, e));
                    }
                };
                ctx.push_container(start, start + n_bits);
                let diag_mark = ctx.diagnostics.len();

                let inner_res = decode_type(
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
                );
                let combined = match inner_res {
                    Ok((inner_id, _)) => {
                        match sub.consume_outermost_padding_diag(tape, ot_node, false, ctx) {
                            Ok(()) => Ok(inner_id),
                            Err(e) => {
                                ctx.record_tracer_error(
                                    &e,
                                    reader.data(),
                                    total_pdu_bits(reader),
                                    Some(inner_id),
                                );
                                Err(PartialUnwind::with_node(inner_id, e))
                            }
                        }
                    }
                    Err(unwind) => Err(unwind),
                };

                match combined {
                    Ok(inner_id) => {
                        ctx.pop_container();
                        reader.advance(n_bits)?;
                        if reader.is_recording() {
                            ctx.update_consumed(reader.pos());
                        }
                        builder.finish_open_type(ot_node, Some(inner_id), &raw, n_bits);
                    }
                    Err(unwind) => {
                        if ctx.is_tolerant() {
                            let diag_idx =
                                isolate_tolerant_diagnostics(ctx, diag_mark, &unwind.error, reader);
                            ctx.pop_container();
                            let _ = reader.advance(n_bits);
                            if reader.is_recording() {
                                ctx.update_consumed(reader.pos());
                            }
                            let resolved_node = unwind.partial_node.unwrap_or_else(|| {
                                let err_node = builder.push_decode_error(
                                    target_tid,
                                    MemberId::INVALID,
                                    diag_idx,
                                    &raw,
                                    n_bits,
                                );
                                builder.set_node_anchor(err_node, start);
                                ctx.attach_diag_node(diag_idx, err_node);
                                err_node
                            });
                            builder.finish_open_type(ot_node, Some(resolved_node), &raw, n_bits);
                        } else {
                            let diag_idx = ctx.record_tracer_error(
                                &unwind.error,
                                reader.data(),
                                total_pdu_bits(reader),
                                unwind.partial_node,
                            );
                            ctx.pop_container();
                            let resolved_node = unwind.partial_node.unwrap_or_else(|| {
                                let err_node = builder.push_decode_error(
                                    target_tid,
                                    MemberId::INVALID,
                                    diag_idx,
                                    &[],
                                    0,
                                );
                                builder.set_node_anchor(
                                    err_node,
                                    error_bit_offset(&unwind.error, sub.pos()),
                                );
                                ctx.attach_diag_node(diag_idx, err_node);
                                err_node
                            });
                            builder.finish_open_type(ot_node, Some(resolved_node), &raw, n_bits);
                            return Err(PartialUnwind::with_node(ot_node, unwind.error));
                        }
                    }
                }
            } else {
                match reader.read_bytes(n, tape, ot_node, SpanRole::Value) {
                    Ok(_) => {
                        if reader.is_recording() {
                            ctx.update_consumed(reader.pos());
                        }
                        builder.finish_open_type(ot_node, None, &raw, n_bits);
                    }
                    Err(e) => {
                        let err_node = make_error_node(
                            TypeId::INVALID,
                            MemberId::INVALID,
                            &e,
                            reader,
                            builder,
                            ctx,
                        );
                        builder.finish_open_type(ot_node, Some(err_node), &raw, n_bits);
                        return Err(PartialUnwind::with_node(ot_node, e));
                    }
                }
            }
        }
        LengthChunk::Fragment(first_n) => {
            ctx.active_role = SpanRole::Value;
            let mut raw = match reader.read_bytes(first_n, tape, ot_node, SpanRole::Value) {
                Ok(b) => {
                    if reader.is_recording() {
                        ctx.update_consumed(reader.pos());
                    }
                    b
                }
                Err(e) => {
                    let err_node = make_error_node(
                        TypeId::INVALID,
                        MemberId::INVALID,
                        &e,
                        reader,
                        builder,
                        ctx,
                    );
                    builder.finish_open_type(ot_node, Some(err_node), &[], 0);
                    return Err(PartialUnwind::with_node(ot_node, e));
                }
            };
            loop {
                let next_chunk = match read_unconstrained_length_chunk(
                    reader,
                    tape,
                    ot_node,
                    SpanRole::OpenTypeLength,
                    ctx,
                ) {
                    Ok(c) => c,
                    Err(e) => {
                        let bit_len = (raw.len() * 8) as u32;
                        let err_node = make_error_node(
                            TypeId::INVALID,
                            MemberId::INVALID,
                            &e,
                            reader,
                            builder,
                            ctx,
                        );
                        builder.finish_open_type(ot_node, Some(err_node), &raw, bit_len);
                        return Err(PartialUnwind::with_node(ot_node, e));
                    }
                };
                match next_chunk {
                    LengthChunk::Final(n) => {
                        if n > 0 {
                            ctx.active_role = SpanRole::Value;
                            match reader.read_bytes(n, tape, ot_node, SpanRole::Value) {
                                Ok(b) => {
                                    raw.extend(b);
                                    if reader.is_recording() {
                                        ctx.update_consumed(reader.pos());
                                    }
                                }
                                Err(e) => {
                                    let bit_len = (raw.len() * 8) as u32;
                                    let err_node = make_error_node(
                                        TypeId::INVALID,
                                        MemberId::INVALID,
                                        &e,
                                        reader,
                                        builder,
                                        ctx,
                                    );
                                    builder.finish_open_type(ot_node, Some(err_node), &raw, bit_len);
                                    return Err(PartialUnwind::with_node(ot_node, e));
                                }
                            }
                        }
                        break;
                    }
                    LengthChunk::Fragment(n) => {
                        ctx.active_role = SpanRole::Value;
                        match reader.read_bytes(n, tape, ot_node, SpanRole::Value) {
                            Ok(b) => {
                                raw.extend(b);
                                if reader.is_recording() {
                                    ctx.update_consumed(reader.pos());
                                }
                            }
                            Err(e) => {
                                let bit_len = (raw.len() * 8) as u32;
                                let err_node = make_error_node(
                                    TypeId::INVALID,
                                    MemberId::INVALID,
                                    &e,
                                    reader,
                                    builder,
                                    ctx,
                                );
                                builder.finish_open_type(ot_node, Some(err_node), &raw, bit_len);
                                return Err(PartialUnwind::with_node(ot_node, e));
                            }
                        }
                    }
                }
            }
            let bit_len = (raw.len() * 8) as u32;
            let resolved = if let Some(target_tid) = target_tid_opt {
                try_decode_unrecorded_inner_aper(
                    tables,
                    target_tid,
                    &raw,
                    bit_len,
                    builder,
                    depth + 1,
                )
            } else {
                None
            };
            builder.finish_open_type(ot_node, resolved, &raw, bit_len);
        }
    }

    Ok(ot_node)
}

/// Records an integer/enum member's key value into the top [`KeyFrame`] for sibling `@key` lookup.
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
