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
use crate::error::TracerError;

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

    let (root_id, _) = decode_type(
        tables,
        root_type,
        MemberId::INVALID,
        None,
        &mut reader,
        &mut builder,
        &mut tape,
        &mut key_stack,
        0,
    )?;

    reader.consume_outermost_padding(&mut tape, root_id, false)?;
    tape.replay_into(&mut builder);
    let tree = builder.build(Some(root_id), total_bits)?;
    Ok(tree)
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
) -> Result<LengthChunk, TracerError> {
    reader.align_to_byte(tape, node)?;
    let start = reader.pos();
    let first_bit = reader.read_bit_raw()?;
    if !first_bit {
        let len = reader.read_bits_u64_raw(7)? as usize;
        reader.record(tape, node, start, 8, role);
        Ok(LengthChunk::Final(len))
    } else {
        let second_bit = reader.read_bit_raw()?;
        if !second_bit {
            let len = reader.read_bits_u64_raw(14)? as usize;
            reader.record(tape, node, start, 16, role);
            Ok(LengthChunk::Final(len))
        } else {
            let mult = reader.read_bits_u64_raw(6)? as usize;
            if !(1..=4).contains(&mult) {
                return Err(TracerError::decode(
                    start,
                    format!("invalid APER fragmentation multiplier m={mult} (expected 1..=4)"),
                ));
            }
            reader.record(tape, node, start, 8, SpanRole::FragmentLength);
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
) -> Result<usize, TracerError> {
    match read_unconstrained_length_chunk(reader, tape, node, role)? {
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
) -> Result<u128, TracerError> {
    let span = ub.abs_diff(lb);
    let range_opt = span.checked_add(1);
    match range_opt {
        Some(1) => Ok(0),
        Some(r @ 2..=255) => {
            let bw = u32::from(ceil_log2_u128(r));
            let start = reader.pos();
            let offset = u128::from(reader.read_bits_u64(bw, tape, node, role)?);
            if offset >= r {
                return Err(TracerError::decode(
                    start,
                    format!("constrained value offset {offset} >= range {r}"),
                ));
            }
            Ok(offset)
        }
        Some(256) => {
            reader.align_to_byte(tape, node)?;
            let v = reader.read_bits_u64(8, tape, node, role)?;
            Ok(u128::from(v))
        }
        Some(r @ 257..=65_536) => {
            reader.align_to_byte(tape, node)?;
            let start = reader.pos();
            let offset = u128::from(reader.read_bits_u64(16, tape, node, role)?);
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
            )?;
            let octet_len = (1 + len_offset) as usize;
            reader.align_to_byte(tape, node)?;
            let start = reader.pos();
            let raw = reader.read_bytes(octet_len, tape, node, role)?;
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
) -> Result<u32, TracerError> {
    let start = reader.pos();
    let is_large = reader.read_bit_raw()?;
    if !is_large {
        let v = reader.read_bits_u64_raw(6)? as u32;
        reader.record(tape, node, start, 7, role);
        Ok(v)
    } else {
        reader.record(tape, node, start, 1, role);
        let len = read_unconstrained_small_length(reader, tape, node, SpanRole::LengthDeterminant)?;
        if len == 0 {
            return Err(TracerError::decode(
                reader.pos(),
                "zero-length normally small non-negative integer",
            ));
        }
        let val_start = reader.pos();
        let octets = reader.read_bytes(len, tape, node, role)?;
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
) -> Result<Vec<bool>, TracerError> {
    let start = reader.pos();
    let is_large = reader.read_bit_raw()?;
    if !is_large {
        let n = (reader.read_bits_u64_raw(6)? as usize) + 1;
        reader.record(tape, node, start, 7, SpanRole::ExtBitmapLength);
        let bm_start = reader.pos();
        let bits = reader.read_bitmap_raw(n)?;
        reader.record(tape, node, bm_start, n as u32, SpanRole::ExtBitmap);
        Ok(bits)
    } else {
        reader.record(tape, node, start, 1, SpanRole::ExtBitmapLength);
        let mut all_bits = Vec::new();
        loop {
            match read_unconstrained_length_chunk(reader, tape, node, SpanRole::ExtBitmapLength)? {
                LengthChunk::Final(n) => {
                    if n > 0 {
                        let bm_start = reader.pos();
                        let chunk = reader.read_bitmap_raw(n)?;
                        reader.record(tape, node, bm_start, n as u32, SpanRole::ExtBitmap);
                        all_bits.extend(chunk);
                    }
                    break;
                }
                LengthChunk::Fragment(n) => {
                    let bm_start = reader.pos();
                    let chunk = reader.read_bitmap_raw(n)?;
                    reader.record(tape, node, bm_start, n as u32, SpanRole::ExtBitmap);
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

/// Reads an APER unconstrained (possibly fragmented) octet payload, recording spans on `node`.
fn read_unconstrained_octets(
    reader: &mut TracingBitReader<'_>,
    tape: &mut SpanTape,
    node: NodeId,
    len_role: SpanRole,
    val_role: SpanRole,
) -> Result<(Vec<u8>, bool), TracerError> {
    match read_unconstrained_length_chunk(reader, tape, node, len_role)? {
        LengthChunk::Final(n) => {
            let bytes = if n > 0 {
                reader.read_bytes(n, tape, node, val_role)?
            } else {
                Vec::new()
            };
            Ok((bytes, false))
        }
        LengthChunk::Fragment(first_n) => {
            let mut out = reader.read_bytes(first_n, tape, node, val_role)?;
            loop {
                match read_unconstrained_length_chunk(reader, tape, node, len_role)? {
                    LengthChunk::Final(n) => {
                        if n > 0 {
                            out.extend(reader.read_bytes(n, tape, node, val_role)?);
                        }
                        break;
                    }
                    LengthChunk::Fragment(n) => {
                        out.extend(reader.read_bytes(n, tape, node, val_role)?);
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
) -> Result<(Vec<u8>, u32, bool), TracerError> {
    match read_unconstrained_length_chunk(reader, tape, node, SpanRole::LengthDeterminant)? {
        LengthChunk::Final(n) => {
            let n_u32 = u32::try_from(n)
                .map_err(|_| TracerError::decode(reader.pos(), "bit string length exceeds u32"))?;
            let start = reader.pos();
            let bytes = reader.read_packed_bits_raw(n_u32)?;
            reader.record(tape, node, start, n_u32, SpanRole::Value);
            Ok((bytes, n_u32, false))
        }
        LengthChunk::Fragment(first_n) => {
            // Note: every fragment count is 16384 * m, an exact multiple of 8 bits!
            let first_bytes = first_n / 8;
            let mut out = reader.read_bytes(first_bytes, tape, node, SpanRole::Value)?;
            let mut total_bits = first_n as u32;
            loop {
                match read_unconstrained_length_chunk(
                    reader,
                    tape,
                    node,
                    SpanRole::LengthDeterminant,
                )? {
                    LengthChunk::Final(n) => {
                        let n_u32 = u32::try_from(n).map_err(|_| {
                            TracerError::decode(reader.pos(), "bit string tail length exceeds u32")
                        })?;
                        if n_u32 > 0 {
                            let start = reader.pos();
                            let tail = reader.read_packed_bits_raw(n_u32)?;
                            reader.record(tape, node, start, n_u32, SpanRole::Value);
                            out.extend(tail);
                            total_bits = total_bits.checked_add(n_u32).ok_or_else(|| {
                                TracerError::decode(start, "bit string total length exceeds u32")
                            })?;
                        }
                        break;
                    }
                    LengthChunk::Fragment(n) => {
                        let chunk = reader.read_bytes(n / 8, tape, node, SpanRole::Value)?;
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
    reader: &mut TracingBitReader<'_>,
    builder: &mut ValueBuilder,
    tape: &mut SpanTape,
    key_stack: &mut Vec<KeyFrame>,
    depth: usize,
) -> Result<(NodeId, Option<i64>), TracerError> {
    if depth >= MAX_NESTING_DEPTH {
        return Err(TracerError::decode(
            reader.pos(),
            format!("maximum nesting depth ({MAX_NESTING_DEPTH}) exceeded"),
        ));
    }
    let tid = resolve_alias(tables, orig_tid)?;
    let desc = *tables
        .aper_type(tid)
        .ok_or_else(|| TracerError::decode(reader.pos(), format!("invalid TypeId {tid}")))?;
    let kind = desc
        .type_kind()
        .ok_or_else(|| TracerError::decode(reader.pos(), format!("invalid TypeKind {}", desc.kind)))?;

    match kind {
        TypeKind::Boolean => Ok((decode_boolean(orig_tid, member_id, reader, builder, tape)?, None)),
        TypeKind::Null => Ok((decode_null(orig_tid, member_id, reader, builder)?, None)),
        TypeKind::Integer => decode_integer(tables, orig_tid, &desc, member_id, reader, builder, tape),
        TypeKind::Enumerated => {
            decode_enumerated(tables, orig_tid, &desc, member_id, reader, builder, tape)
        }
        TypeKind::BitString => Ok((
            decode_bit_string(
                tables,
                orig_tid,
                &desc,
                member_id,
                reader,
                builder,
                tape,
                key_stack,
                depth,
            )?,
            None,
        )),
        TypeKind::OctetString => Ok((
            decode_octet_string(
                tables,
                orig_tid,
                &desc,
                member_id,
                reader,
                builder,
                tape,
                key_stack,
                depth,
            )?,
            None,
        )),
        TypeKind::ObjectIdentifier => Ok((
            decode_oid(orig_tid, member_id, false, reader, builder, tape)?,
            None,
        )),
        TypeKind::RelativeOid => Ok((
            decode_oid(orig_tid, member_id, true, reader, builder, tape)?,
            None,
        )),
        TypeKind::Real | TypeKind::External | TypeKind::OtherString => Ok((
            decode_unconstrained_raw_octets(orig_tid, member_id, reader, builder, tape)?,
            None,
        )),
        TypeKind::Utf8String => Ok((
            decode_utf8_string(orig_tid, member_id, reader, builder, tape)?,
            None,
        )),
        k if k.is_known_multiplier_string() => Ok((
            decode_known_multiplier_string(
                tables, orig_tid, &desc, k, member_id, reader, builder, tape,
            )?,
            None,
        )),
        TypeKind::Sequence | TypeKind::Set => Ok((
            decode_sequence(
                tables, orig_tid, &desc, member_id, reader, builder, tape, key_stack, depth,
            )?,
            None,
        )),
        TypeKind::SequenceOf | TypeKind::SetOf => Ok((
            decode_sequence_of(
                tables,
                orig_tid,
                &desc,
                member_id,
                reader,
                builder,
                tape,
                key_stack,
                depth,
            )?,
            None,
        )),
        TypeKind::Choice => Ok((
            decode_choice(
                tables, orig_tid, &desc, member_id, reader, builder, tape, key_stack, depth,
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
            )?,
            None,
        )),
        TypeKind::Alias => unreachable!("resolve_alias already unwrapped Alias"),
        _ => Err(TracerError::decode(
            reader.pos(),
            format!("unsupported TypeKind {kind:?}"),
        )),
    }
}

fn decode_boolean(
    tid: TypeId,
    member_id: MemberId,
    reader: &mut TracingBitReader<'_>,
    builder: &mut ValueBuilder,
    tape: &mut SpanTape,
) -> Result<NodeId, TracerError> {
    let start = reader.pos();
    let val = reader.read_bit_raw()?;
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

fn decode_integer(
    tables: &IrTables<'_>,
    tid: TypeId,
    desc: &AperTypeDesc,
    member_id: MemberId,
    reader: &mut TracingBitReader<'_>,
    builder: &mut ValueBuilder,
    tape: &mut SpanTape,
) -> Result<(NodeId, Option<i64>), TracerError> {
    let mark = tape.mark();
    let anchor = reader.pos();

    // X.691 §13.1: Extensible INTEGER begins with 1-bit extension marker.
    let in_ext = if desc.is_extensible() {
        reader.read_bit(tape, NodeId::INVALID, SpanRole::ExtensionMarker)?
    } else {
        false
    };

    if in_ext {
        // Extension value is ALWAYS unconstrained 2's-complement (X.691 §13.1, §11.8).
        let (node_id, key) = decode_unconstrained_int_body(tid, member_id, reader, builder, tape)?;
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
            )?;
            if len == 0 {
                return Err(TracerError::decode(
                    reader.pos(),
                    "zero-length semi-constrained integer",
                ));
            }
            let octets = reader.read_bytes(len, tape, NodeId::INVALID, SpanRole::Value)?;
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
            decode_unconstrained_int_body(tid, member_id, reader, builder, tape)?
        }
        AperRegime::NormallySmall => {
            let v = read_normally_small_non_neg(reader, tape, NodeId::INVALID, SpanRole::Value)?;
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
) -> Result<(NodeId, Option<i64>), TracerError> {
    let len = read_unconstrained_small_length(
        reader,
        tape,
        NodeId::INVALID,
        SpanRole::LengthDeterminant,
    )?;
    if len == 0 {
        return Err(TracerError::decode(
            reader.pos(),
            "zero-length unconstrained integer",
        ));
    }
    let octets = reader.read_bytes(len, tape, NodeId::INVALID, SpanRole::Value)?;
    if let Some(val) = decode_twos_complement_i128(&octets) {
        Ok((builder.push_int(tid, member_id, val), i64::try_from(val).ok()))
    } else {
        Ok((builder.push_big_int(tid, member_id, &octets), None))
    }
}

fn decode_enumerated(
    tables: &IrTables<'_>,
    tid: TypeId,
    desc: &AperTypeDesc,
    member_id: MemberId,
    reader: &mut TracingBitReader<'_>,
    builder: &mut ValueBuilder,
    tape: &mut SpanTape,
) -> Result<(NodeId, Option<i64>), TracerError> {
    let mark = tape.mark();
    let anchor = reader.pos();

    let in_ext = if desc.is_extensible() {
        reader.read_bit(tape, NodeId::INVALID, SpanRole::ExtensionMarker)?
    } else {
        false
    };

    let (value, wire_index) = if in_ext {
        let ext_idx = read_normally_small_non_neg(reader, tape, NodeId::INVALID, SpanRole::Value)?;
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
) -> Result<NodeId, TracerError> {
    let mark = tape.mark();
    let anchor = reader.pos();

    let in_ext = if desc.is_extensible() {
        reader.read_bit(tape, NodeId::INVALID, SpanRole::ExtensionMarker)?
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
                tables, inner_tid, reader, builder, tape, key_stack, depth,
            )?
        } else {
            let (b, bl, _) = read_unconstrained_bits(reader, tape, NodeId::INVALID)?;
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
                    n_bits,
                    reader,
                    builder,
                    tape,
                    key_stack,
                    depth,
                )?
            }
            AperRegime::FixedAligned => {
                let n_bits = desc.range_or_ub;
                if n_bits > 0 {
                    reader.align_to_byte(tape, NodeId::INVALID)?;
                }
                decode_contiguous_bits_payload(
                    tables,
                    contained_tid,
                    n_bits,
                    reader,
                    builder,
                    tape,
                    key_stack,
                    depth,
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
                )?;
                let n_bits = (lb + off as i128) as u32;
                // X.691 §11.9.3.3 Note 2: Zero-length BIT STRING does NOT trigger alignment!
                if n_bits > 0 {
                    reader.align_to_byte(tape, NodeId::INVALID)?;
                    decode_contiguous_bits_payload(
                        tables,
                        contained_tid,
                        n_bits,
                        reader,
                        builder,
                        tape,
                        key_stack,
                        depth,
                    )?
                } else {
                    (Vec::new(), 0, None)
                }
            }
            other => {
                return Err(TracerError::decode(
                    reader.pos(),
                    format!("unexpected AperRegime {other:?} for BIT STRING"),
                ));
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
    n_bits: u32,
    reader: &mut TracingBitReader<'_>,
    builder: &mut ValueBuilder,
    tape: &mut SpanTape,
    key_stack: &mut Vec<KeyFrame>,
    depth: usize,
) -> Result<(Vec<u8>, u32, Option<NodeId>), TracerError> {
    if n_bits == 0 {
        return Ok((Vec::new(), 0, None));
    }
    let start = reader.pos();
    if let Some(inner_tid) = contained_tid {
        if reader.remaining_bits() >= n_bits {
            let raw = reader.peek_packed_bits(start, n_bits)?;
            // Trial decode first (non-recording) so malformed CONTAINING falls back cleanly.
            let mut trial_reader = reader.sub_reader(start, n_bits)?.without_recording();
            let mut trial_builder = ValueBuilder::new();
            let mut trial_tape = SpanTape::new();
            let mut trial_keys = Vec::new();
            let trial_ok = decode_type(
                tables,
                inner_tid,
                MemberId::INVALID,
                None,
                &mut trial_reader,
                &mut trial_builder,
                &mut trial_tape,
                &mut trial_keys,
                depth + 1,
            )
            .and_then(|(id, _)| trial_reader.consume_outermost_padding(&mut trial_tape, id, false))
            .is_ok();

            if trial_ok {
                let mut sub = reader.sub_reader(start, n_bits)?;
                let mut inner_keys = Vec::new();
                let (inner_id, _) = decode_type(
                    tables,
                    inner_tid,
                    MemberId::INVALID,
                    None,
                    &mut sub,
                    builder,
                    tape,
                    &mut inner_keys,
                    depth + 1,
                )?;
                // APER BIT STRING (CONTAINING T) uses §11.1.4 octet padding!
                sub.consume_outermost_padding(tape, NodeId::INVALID, false)?;
                reader.advance(n_bits)?;
                let _ = key_stack;
                return Ok((raw, n_bits, Some(inner_id)));
            }
        }
    }
    let bytes = reader.read_packed_bits_raw(n_bits)?;
    reader.record(tape, NodeId::INVALID, start, n_bits, SpanRole::Value);
    Ok((bytes, n_bits, None))
}

#[allow(clippy::too_many_arguments)]
fn decode_aper_unconstrained_bits_with_containing(
    tables: &IrTables<'_>,
    inner_tid: TypeId,
    reader: &mut TracingBitReader<'_>,
    builder: &mut ValueBuilder,
    tape: &mut SpanTape,
    key_stack: &mut Vec<KeyFrame>,
    depth: usize,
) -> Result<(Vec<u8>, u32, Option<NodeId>), TracerError> {
    match read_unconstrained_length_chunk(reader, tape, NodeId::INVALID, SpanRole::LengthDeterminant)? {
        LengthChunk::Final(n) => {
            let n_u32 = u32::try_from(n)
                .map_err(|_| TracerError::decode(reader.pos(), "bit string length exceeds u32"))?;
            decode_contiguous_bits_payload(
                tables,
                Some(inner_tid),
                n_u32,
                reader,
                builder,
                tape,
                key_stack,
                depth,
            )
        }
        LengthChunk::Fragment(first_n) => {
            let mut out = reader.read_bytes(first_n / 8, tape, NodeId::INVALID, SpanRole::Value)?;
            let mut total_bits = first_n as u32;
            loop {
                match read_unconstrained_length_chunk(
                    reader,
                    tape,
                    NodeId::INVALID,
                    SpanRole::LengthDeterminant,
                )? {
                    LengthChunk::Final(n) => {
                        let n_u32 = n as u32;
                        if n_u32 > 0 {
                            let start = reader.pos();
                            let tail = reader.read_packed_bits_raw(n_u32)?;
                            reader.record(tape, NodeId::INVALID, start, n_u32, SpanRole::Value);
                            out.extend(tail);
                            total_bits += n_u32;
                        }
                        break;
                    }
                    LengthChunk::Fragment(n) => {
                        out.extend(reader.read_bytes(n / 8, tape, NodeId::INVALID, SpanRole::Value)?);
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
    let ok = decode_type(
        tables,
        inner_tid,
        MemberId::INVALID,
        None,
        &mut trial_reader,
        &mut trial_builder,
        &mut trial_tape,
        &mut trial_keys,
        depth,
    )
    .and_then(|(id, _)| trial_reader.consume_outermost_padding(&mut trial_tape, id, false))
    .is_ok();
    if !ok {
        return None;
    }
    let mut real_reader = TracingBitReader::new_unrecorded(raw, bit_len);
    let mut dummy_tape = SpanTape::new();
    let mut real_keys = Vec::new();
    decode_type(
        tables,
        inner_tid,
        MemberId::INVALID,
        None,
        &mut real_reader,
        builder,
        &mut dummy_tape,
        &mut real_keys,
        depth,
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
) -> Result<NodeId, TracerError> {
    let mark = tape.mark();
    let anchor = reader.pos();

    let in_ext = if desc.is_extensible() {
        reader.read_bit(tape, NodeId::INVALID, SpanRole::ExtensionMarker)?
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
                tables, inner_tid, reader, builder, tape, key_stack, depth,
            )?
        } else {
            let (b, _) = read_unconstrained_octets(
                reader,
                tape,
                NodeId::INVALID,
                SpanRole::LengthDeterminant,
                SpanRole::Value,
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
                    n,
                    reader,
                    builder,
                    tape,
                    key_stack,
                    depth,
                )?
            }
            AperRegime::FixedAligned => {
                let n = desc.range_or_ub as usize;
                if n > 0 {
                    reader.align_to_byte(tape, NodeId::INVALID)?;
                }
                decode_contiguous_octets_payload(
                    tables,
                    contained_tid,
                    n,
                    reader,
                    builder,
                    tape,
                    key_stack,
                    depth,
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
                )?;
                let n = (lb + off as i128) as usize;
                // X.691 §11.9.3.3 Note 2: Zero-length OCTET STRING does NOT trigger alignment!
                if n > 0 {
                    reader.align_to_byte(tape, NodeId::INVALID)?;
                    decode_contiguous_octets_payload(
                        tables,
                        contained_tid,
                        n,
                        reader,
                        builder,
                        tape,
                        key_stack,
                        depth,
                    )?
                } else {
                    (Vec::new(), None)
                }
            }
            other => {
                return Err(TracerError::decode(
                    reader.pos(),
                    format!("unexpected AperRegime {other:?} for OCTET STRING"),
                ));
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
    n_bytes: usize,
    reader: &mut TracingBitReader<'_>,
    builder: &mut ValueBuilder,
    tape: &mut SpanTape,
    key_stack: &mut Vec<KeyFrame>,
    depth: usize,
) -> Result<(Vec<u8>, Option<NodeId>), TracerError> {
    if n_bytes == 0 {
        return Ok((Vec::new(), None));
    }
    let n_bits = u32::try_from(n_bytes.saturating_mul(8))
        .map_err(|_| TracerError::decode(reader.pos(), "octet string exceeds u32 bits"))?;
    let start = reader.pos();
    if let Some(inner_tid) = contained_tid {
        if reader.remaining_bits() >= n_bits {
            let raw = reader.peek_packed_bits(start, n_bits)?;
            let mut trial_reader = reader.sub_reader(start, n_bits)?.without_recording();
            let mut trial_builder = ValueBuilder::new();
            let mut trial_tape = SpanTape::new();
            let mut trial_keys = Vec::new();
            let trial_ok = decode_type(
                tables,
                inner_tid,
                MemberId::INVALID,
                None,
                &mut trial_reader,
                &mut trial_builder,
                &mut trial_tape,
                &mut trial_keys,
                depth + 1,
            )
            .and_then(|(id, _)| trial_reader.consume_outermost_padding(&mut trial_tape, id, false))
            .is_ok();

            if trial_ok {
                let mut sub = reader.sub_reader(start, n_bits)?;
                let mut inner_keys = Vec::new();
                let (inner_id, _) = decode_type(
                    tables,
                    inner_tid,
                    MemberId::INVALID,
                    None,
                    &mut sub,
                    builder,
                    tape,
                    &mut inner_keys,
                    depth + 1,
                )?;
                sub.consume_outermost_padding(tape, NodeId::INVALID, false)?;
                reader.advance(n_bits)?;
                let _ = key_stack;
                return Ok((raw, Some(inner_id)));
            }
        }
    }
    let bytes = reader.read_bytes(n_bytes, tape, NodeId::INVALID, SpanRole::Value)?;
    Ok((bytes, None))
}

#[allow(clippy::too_many_arguments)]
fn decode_aper_unconstrained_octets_with_containing(
    tables: &IrTables<'_>,
    inner_tid: TypeId,
    reader: &mut TracingBitReader<'_>,
    builder: &mut ValueBuilder,
    tape: &mut SpanTape,
    key_stack: &mut Vec<KeyFrame>,
    depth: usize,
) -> Result<(Vec<u8>, Option<NodeId>), TracerError> {
    match read_unconstrained_length_chunk(reader, tape, NodeId::INVALID, SpanRole::LengthDeterminant)? {
        LengthChunk::Final(n) => decode_contiguous_octets_payload(
            tables,
            Some(inner_tid),
            n,
            reader,
            builder,
            tape,
            key_stack,
            depth,
        ),
        LengthChunk::Fragment(first_n) => {
            let mut out = reader.read_bytes(first_n, tape, NodeId::INVALID, SpanRole::Value)?;
            loop {
                match read_unconstrained_length_chunk(
                    reader,
                    tape,
                    NodeId::INVALID,
                    SpanRole::LengthDeterminant,
                )? {
                    LengthChunk::Final(n) => {
                        if n > 0 {
                            out.extend(reader.read_bytes(n, tape, NodeId::INVALID, SpanRole::Value)?);
                        }
                        break;
                    }
                    LengthChunk::Fragment(n) => {
                        out.extend(reader.read_bytes(n, tape, NodeId::INVALID, SpanRole::Value)?);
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
) -> Result<NodeId, TracerError> {
    let mark = tape.mark();
    let start = reader.pos();
    let (raw, _) = read_unconstrained_octets(
        reader,
        tape,
        NodeId::INVALID,
        SpanRole::LengthDeterminant,
        SpanRole::Value,
    )?;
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
) -> Result<NodeId, TracerError> {
    let mark = tape.mark();
    let (raw, _) = read_unconstrained_octets(
        reader,
        tape,
        NodeId::INVALID,
        SpanRole::LengthDeterminant,
        SpanRole::Value,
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
) -> Result<NodeId, TracerError> {
    let mark = tape.mark();
    let start = reader.pos();
    let (raw, _) = read_unconstrained_octets(
        reader,
        tape,
        NodeId::INVALID,
        SpanRole::LengthDeterminant,
        SpanRole::Value,
    )?;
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
) -> Result<NodeId, TracerError> {
    let mark = tape.mark();
    let anchor = reader.pos();

    let in_ext = if desc.is_extensible() {
        reader.read_bit(tape, NodeId::INVALID, SpanRole::ExtensionMarker)?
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
                      out: &mut String|
     -> Result<(), TracerError> {
        if count == 0 {
            return Ok(());
        }
        let chunk_start = reader.pos();
        for _ in 0..count {
            let c_pos = reader.pos();
            let raw_val = if b_a == 0 {
                0u32
            } else {
                reader.read_bits_u64_raw(b_a)? as u32
            };
            let ch = decode_char_codepoint(tables, kind, desc.payload_start, compacted, raw_val, c_pos)?;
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
            )? {
                LengthChunk::Final(n) => {
                    read_chars(n, reader, tape, &mut out)?;
                    break;
                }
                LengthChunk::Fragment(n) => {
                    read_chars(n, reader, tape, &mut out)?;
                }
            }
        }
    } else {
        match regime {
            AperRegime::ZeroBits => {}
            AperRegime::FixedUnaligned => {
                let n = desc.range_or_ub as usize;
                read_chars(n, reader, tape, &mut out)?;
            }
            AperRegime::FixedAligned => {
                let n = desc.range_or_ub as usize;
                if n > 0 {
                    reader.align_to_byte(tape, NodeId::INVALID)?;
                }
                read_chars(n, reader, tape, &mut out)?;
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
                )?;
                let n = (lb + off as i128) as usize;
                // X.691 §30.5.7 & §11.9.3.3 Note 2: align iff n > 0 AND aub * b_A >= 16 (ALIGN_PAYLOAD).
                if n > 0 {
                    if TypeFlags::has(desc.flags, TypeFlags::ALIGN_PAYLOAD) {
                        reader.align_to_byte(tape, NodeId::INVALID)?;
                    }
                    read_chars(n, reader, tape, &mut out)?;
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
) -> Result<NodeId, TracerError> {
    let seq_node = builder.begin_sequence(tid, member_id);
    let anchor = reader.pos();
    let mark = tape.mark();

    // 1. Extension marker bit (X.691 §19.1)
    let has_ext = if desc.is_extensible() {
        reader.read_bit(tape, seq_node, SpanRole::ExtensionMarker)?
    } else {
        false
    };

    // 2. Root OPTIONAL/DEFAULT preamble bitmap (X.691 §19.2–§19.3)
    let preamble_count = count_root_preamble_bits(tables, desc);
    let preamble_bits = if preamble_count == 0 {
        Vec::new()
    } else if preamble_count < 65_536 {
        let bm_start = reader.pos();
        let bits = reader.read_bitmap_raw(preamble_count)?;
        reader.record(tape, seq_node, bm_start, preamble_count as u32, SpanRole::PreambleBitmap);
        bits
    } else {
        // Fragmented root preamble (>= 64K optional components, X.691 §19.3)
        let mut all = Vec::with_capacity(preamble_count);
        loop {
            match read_unconstrained_length_chunk(reader, tape, seq_node, SpanRole::LengthDeterminant)?
            {
                LengthChunk::Final(n) => {
                    if n > 0 {
                        let s = reader.pos();
                        all.extend(reader.read_bitmap_raw(n)?);
                        reader.record(tape, seq_node, s, n as u32, SpanRole::PreambleBitmap);
                    }
                    break;
                }
                LengthChunk::Fragment(n) => {
                    let s = reader.pos();
                    all.extend(reader.read_bitmap_raw(n)?);
                    reader.record(tape, seq_node, s, n as u32, SpanRole::PreambleBitmap);
                }
            }
        }
        all
    };

    let total_members = usize::from(desc.payload_count) + usize::from(desc.ext_count);
    key_stack.push(KeyFrame {
        member_keys: vec![None; total_members],
        unique_key: None,
    });

    // 3. Root components
    let mut children = Vec::with_capacity(usize::from(desc.payload_count));
    let mut preamble_idx = 0usize;
    let base = desc.payload_start as usize;

    for local_idx in 0..usize::from(desc.payload_count) {
        let mid = MemberId::new((base + local_idx) as u32);
        let member = *tables
            .member(mid)
            .ok_or_else(|| TracerError::decode(reader.pos(), format!("invalid {mid}")))?;
        let present = if member.has_preamble_bit() {
            let b = preamble_bits.get(preamble_idx).copied().unwrap_or(false);
            preamble_idx += 1;
            b
        } else {
            true
        };
        if present {
            let (child_id, key_opt) = decode_type(
                tables,
                member.type_id,
                mid,
                Some(local_idx),
                reader,
                builder,
                tape,
                key_stack,
                depth + 1,
            )?;
            record_member_key(key_opt, local_idx, member.flags, key_stack);
            children.push(child_id);
        }
    }

    // 4. Extension additions (X.691 §19.6–§19.9)
    let mut unknown_extensions = Vec::new();
    let mut unknown_ext_bitmap_len = 0u32;

    if has_ext {
        let ext_bitmap = read_ext_bitmap_aper(reader, tape, seq_node)?;
        let ext_slots = collect_ext_slots(tables, desc.payload_start, desc.payload_count, desc.ext_count)?;

        for (slot_idx, &is_present) in ext_bitmap.iter().enumerate() {
            if !is_present {
                continue;
            }
            if let Some(slot) = ext_slots.get(slot_idx) {
                match *slot {
                    ExtSlot::Single { member_id: ext_mid, member } => {
                        let local_idx = ext_mid.index() - base;
                        let (child_id, key_opt) = decode_aper_open_type_ext_single(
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
                        )?;
                        record_member_key(key_opt, local_idx, member.flags, key_stack);
                        children.push(child_id);
                    }
                    ExtSlot::Group { group, .. } => {
                        decode_aper_open_type_ext_group(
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
                        )?;
                    }
                }
            } else {
                // Unknown trailing extension addition: preserve Open Type octets losslessly!
                let unk_mark = tape.mark();
                let (raw, _) = read_unconstrained_octets(
                    reader,
                    tape,
                    NodeId::INVALID,
                    SpanRole::OpenTypeLength,
                    SpanRole::Value,
                )?;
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

    key_stack.pop();
    builder.finish_sequence(seq_node, &children, unknown_ext_bitmap_len, &unknown_extensions);
    if tape.mark() == mark {
        builder.record_span(seq_node, anchor, 0, SpanRole::Value);
    }
    Ok(seq_node)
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
) -> Result<(NodeId, Option<i64>), TracerError> {
    match read_unconstrained_length_chunk(reader, tape, owner_node, SpanRole::OpenTypeLength)? {
        LengthChunk::Final(n) => {
            if n == 0 {
                return Err(TracerError::decode(
                    reader.pos(),
                    "Open Type extension addition cannot have 0 octets (X.691 §11.2.1)",
                ));
            }
            let n_bits = (n * 8) as u32;
            let start = reader.pos();
            let mut sub = reader.sub_reader(start, n_bits)?;
            let res = decode_type(
                tables,
                field_tid,
                ext_mid,
                Some(local_idx),
                &mut sub,
                builder,
                tape,
                key_stack,
                depth,
            )?;
            sub.consume_outermost_padding(tape, owner_node, false)?;
            reader.advance(n_bits)?;
            Ok(res)
        }
        LengthChunk::Fragment(first_n) => {
            let mut raw = reader.read_bytes(first_n, tape, owner_node, SpanRole::Value)?;
            loop {
                match read_unconstrained_length_chunk(
                    reader,
                    tape,
                    owner_node,
                    SpanRole::OpenTypeLength,
                )? {
                    LengthChunk::Final(n) => {
                        if n > 0 {
                            raw.extend(reader.read_bytes(n, tape, owner_node, SpanRole::Value)?);
                        }
                        break;
                    }
                    LengthChunk::Fragment(n) => {
                        raw.extend(reader.read_bytes(n, tape, owner_node, SpanRole::Value)?);
                    }
                }
            }
            let mut sub = TracingBitReader::new_unrecorded(&raw, (raw.len() * 8) as u32);
            let mut dummy_tape = SpanTape::new();
            let res = decode_type(
                tables,
                field_tid,
                ext_mid,
                Some(local_idx),
                &mut sub,
                builder,
                &mut dummy_tape,
                key_stack,
                depth,
            )?;
            sub.consume_outermost_padding(&mut dummy_tape, owner_node, false)?;
            Ok(res)
        }
    }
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
) -> Result<(), TracerError> {
    let mut decode_group_body = |sub: &mut TracingBitReader<'_>,
                                 t: &mut SpanTape,
                                 b: &mut ValueBuilder,
                                 ks: &mut Vec<KeyFrame>|
     -> Result<(), TracerError> {
        let p_bits = usize::from(group.preamble_bits);
        let group_bitmap = if p_bits > 0 {
            let bm_start = sub.pos();
            let bm = sub.read_bitmap_raw(p_bits)?;
            sub.record(t, seq_node, bm_start, p_bits as u32, SpanRole::PreambleBitmap);
            bm
        } else {
            Vec::new()
        };
        let mut p_idx = 0usize;
        for offset in 0..usize::from(group.member_count) {
            let mid = MemberId::new(group.member_start + offset as u32);
            let member = *tables
                .member(mid)
                .ok_or_else(|| TracerError::decode(sub.pos(), format!("invalid {mid}")))?;
            let present = if member.has_preamble_bit() {
                let bit = group_bitmap.get(p_idx).copied().unwrap_or(false);
                p_idx += 1;
                bit
            } else {
                true
            };
            if present {
                let local_idx = mid.index() - seq_member_base;
                let (cid, key_opt) = decode_type(
                    tables,
                    member.type_id,
                    mid,
                    Some(local_idx),
                    sub,
                    b,
                    t,
                    ks,
                    depth,
                )?;
                record_member_key(key_opt, local_idx, member.flags, ks);
                children.push(cid);
            }
        }
        sub.consume_outermost_padding(t, seq_node, false)?;
        Ok(())
    };

    match read_unconstrained_length_chunk(reader, tape, seq_node, SpanRole::OpenTypeLength)? {
        LengthChunk::Final(n) => {
            if n == 0 {
                return Err(TracerError::decode(
                    reader.pos(),
                    "ExtensionAdditionGroup Open Type cannot have 0 octets (X.691 §11.2.1)",
                ));
            }
            let n_bits = (n * 8) as u32;
            let start = reader.pos();
            let mut sub = reader.sub_reader(start, n_bits)?;
            decode_group_body(&mut sub, tape, builder, key_stack)?;
            reader.advance(n_bits)?;
            Ok(())
        }
        LengthChunk::Fragment(first_n) => {
            let mut raw = reader.read_bytes(first_n, tape, seq_node, SpanRole::Value)?;
            loop {
                match read_unconstrained_length_chunk(
                    reader,
                    tape,
                    seq_node,
                    SpanRole::OpenTypeLength,
                )? {
                    LengthChunk::Final(n) => {
                        if n > 0 {
                            raw.extend(reader.read_bytes(n, tape, seq_node, SpanRole::Value)?);
                        }
                        break;
                    }
                    LengthChunk::Fragment(n) => {
                        raw.extend(reader.read_bytes(n, tape, seq_node, SpanRole::Value)?);
                    }
                }
            }
            let mut sub = TracingBitReader::new_unrecorded(&raw, (raw.len() * 8) as u32);
            let mut dummy_tape = SpanTape::new();
            decode_group_body(&mut sub, &mut dummy_tape, builder, key_stack)?;
            Ok(())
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
) -> Result<NodeId, TracerError> {
    let list_node = builder.begin_sequence_of(tid, member_id);
    let anchor = reader.pos();
    let mark = tape.mark();

    let in_ext = if desc.is_extensible() {
        reader.read_bit(tape, list_node, SpanRole::ExtensionMarker)?
    } else {
        false
    };

    let elem_tid = TypeId::new(desc.payload_start);
    let regime = desc.regime().ok_or_else(|| {
        TracerError::decode(reader.pos(), format!("invalid AperRegime {}", desc.aper_regime))
    })?;

    let mut elements = Vec::new();
    if in_ext || regime == AperRegime::VariableUnconstrained {
        loop {
            match read_unconstrained_length_chunk(
                reader,
                tape,
                list_node,
                SpanRole::LengthDeterminant,
            )? {
                LengthChunk::Final(n) => {
                    for _ in 0..n {
                        let (eid, _) = decode_type(
                            tables,
                            elem_tid,
                            MemberId::INVALID,
                            None,
                            reader,
                            builder,
                            tape,
                            key_stack,
                            depth + 1,
                        )?;
                        elements.push(eid);
                    }
                    break;
                }
                LengthChunk::Fragment(n) => {
                    for _ in 0..n {
                        let (eid, _) = decode_type(
                            tables,
                            elem_tid,
                            MemberId::INVALID,
                            None,
                            reader,
                            builder,
                            tape,
                            key_stack,
                            depth + 1,
                        )?;
                        elements.push(eid);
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
                let off = read_constrained_whole_offset(
                    reader,
                    tape,
                    list_node,
                    lb,
                    ub,
                    SpanRole::LengthDeterminant,
                )?;
                (lb + off as i128) as usize
            }
            other => {
                return Err(TracerError::decode(
                    reader.pos(),
                    format!("unexpected AperRegime {other:?} for SEQUENCE OF"),
                ));
            }
        };
        elements.reserve(count.min(4096));
        for _ in 0..count {
            let (eid, _) = decode_type(
                tables,
                elem_tid,
                MemberId::INVALID,
                None,
                reader,
                builder,
                tape,
                key_stack,
                depth + 1,
            )?;
            elements.push(eid);
        }
    }

    builder.finish_sequence_of(list_node, &elements);
    if tape.mark() == mark {
        builder.record_span(list_node, anchor, 0, SpanRole::Value);
    }
    Ok(list_node)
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
) -> Result<NodeId, TracerError> {
    let choice_node = builder.begin_choice(tid, member_id);
    let anchor = reader.pos();
    let mark = tape.mark();

    let in_ext = if desc.is_extensible() {
        reader.read_bit(tape, choice_node, SpanRole::ExtensionMarker)?
    } else {
        false
    };

    let (alt_index, child_id) = if in_ext {
        let ext_idx =
            read_normally_small_non_neg(reader, tape, choice_node, SpanRole::ChoiceIndex)?;
        if ext_idx < u32::from(desc.ext_count) {
            let alt_mid = MemberId::new(
                desc.payload_start + u32::from(desc.payload_count) + ext_idx,
            );
            let member = *tables
                .member(alt_mid)
                .ok_or_else(|| TracerError::decode(reader.pos(), format!("invalid {alt_mid}")))?;
            // X.691 §23.8: extension alternative is wrapped in an Open Type!
            let (cid, _) = decode_aper_open_type_ext_single(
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
            )?;
            (ext_idx, cid)
        } else {
            // Unknown extension alternative: preserve Open Type wrapper octets losslessly!
            let unk_mark = tape.mark();
            let (raw, _) = read_unconstrained_octets(
                reader,
                tape,
                NodeId::INVALID,
                SpanRole::OpenTypeLength,
                SpanRole::Value,
            )?;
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
            return Err(TracerError::decode(
                reader.pos(),
                "CHOICE has 0 root alternatives",
            ));
        }
        let idx = if root_count == 1 {
            0u32
        } else {
            read_constrained_whole_offset(
                reader,
                tape,
                choice_node,
                0,
                (root_count - 1) as i128,
                SpanRole::ChoiceIndex,
            )? as u32
        };
        let alt_mid = MemberId::new(desc.payload_start + idx);
        let member = *tables
            .member(alt_mid)
            .ok_or_else(|| TracerError::decode(reader.pos(), format!("invalid {alt_mid}")))?;
        let (cid, _) = decode_type(
            tables,
            member.type_id,
            alt_mid,
            None,
            reader,
            builder,
            tape,
            key_stack,
            depth + 1,
        )?;
        (idx, cid)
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
) -> Result<NodeId, TracerError> {
    let ot_node = builder.begin_open_type(tid, member_id);

    let ioc_set_id = if desc.payload_start != NO_PAYLOAD {
        IocSetId::new(desc.payload_start)
    } else {
        IocSetId::INVALID
    };
    let (target_tid_opt, _lookup_res) =
        lookup_open_type_target(tables, ioc_set_id, current_member_local_idx, key_stack);

    match read_unconstrained_length_chunk(reader, tape, ot_node, SpanRole::OpenTypeLength)? {
        LengthChunk::Final(n) => {
            if n == 0 {
                return Err(TracerError::decode(
                    reader.pos(),
                    "Open Type cannot have 0 octets (X.691 §11.2.1)",
                ));
            }
            let n_bits = (n * 8) as u32;
            let start = reader.pos();
            let raw = reader.peek_packed_bits(start, n_bits)?;

            if let Some(target_tid) = target_tid_opt {
                let mut sub = reader.sub_reader(start, n_bits)?;
                let (inner_id, _) = decode_type(
                    tables,
                    target_tid,
                    MemberId::INVALID,
                    None,
                    &mut sub,
                    builder,
                    tape,
                    key_stack,
                    depth + 1,
                )?;
                sub.consume_outermost_padding(tape, ot_node, false)?;
                reader.advance(n_bits)?;
                builder.finish_open_type(ot_node, Some(inner_id), &raw, n_bits);
            } else {
                let _ = reader.read_bytes(n, tape, ot_node, SpanRole::Value)?;
                builder.finish_open_type(ot_node, None, &raw, n_bits);
            }
        }
        LengthChunk::Fragment(first_n) => {
            let mut raw = reader.read_bytes(first_n, tape, ot_node, SpanRole::Value)?;
            loop {
                match read_unconstrained_length_chunk(
                    reader,
                    tape,
                    ot_node,
                    SpanRole::OpenTypeLength,
                )? {
                    LengthChunk::Final(n) => {
                        if n > 0 {
                            raw.extend(reader.read_bytes(n, tape, ot_node, SpanRole::Value)?);
                        }
                        break;
                    }
                    LengthChunk::Fragment(n) => {
                        raw.extend(reader.read_bytes(n, tape, ot_node, SpanRole::Value)?);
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
