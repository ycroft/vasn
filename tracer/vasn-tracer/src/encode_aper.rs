//! Bit-exact ITU-T X.691 APER (Aligned PER) encoder over [`vasn_value::ValueTree`].
//!
//! Directly interprets [`vasn_ir::IrTables`] and encodes a [`ValueTree`] into canonical APER bytes,
//! supporting all X.691 regimes, fragmentation (`§11.9.3.8`), `[[ ... ]]` extension groups (`§19.9`),
//! IOC Open Types (`§11.2`), `CONTAINING`, and 100% lossless unknown-extension / unresolved-OpenType
//! re-encoding.

use std::collections::HashMap;

use vasn_ir::{AperRegime, AperTypeDesc, IrTables, MemberId, NO_PAYLOAD, TypeFlags, TypeId, TypeKind};
use vasn_value::{NodeView, ValueKind, ValueTree};

use crate::bits::{
    BitWriter, bigint_sub_lb_unsigned, ceil_log2_u128, encode_ber_oid, encode_min_twos_complement_i128,
    encode_min_unsigned_u128, normalize_min_twos_complement,
};
use crate::common::{
    ExtSlot, MAX_NESTING_DEPTH, collect_ext_slots, encode_char_codepoint, resolve_alias,
    resolve_constrained_int_bounds, resolve_semi_constrained_lb,
};
use crate::error::TracerError;

/// Encodes a [`ValueTree`] into a complete APER outermost PDU byte vector (`X.691 §11.1.4`).
pub fn encode_aper_pdu(
    tables: &IrTables<'_>,
    root_type: TypeId,
    tree: &ValueTree,
) -> Result<Vec<u8>, TracerError> {
    if tree
        .nodes()
        .iter()
        .any(|n| matches!(n.kind, ValueKind::DecodeError { .. }))
    {
        return Err(TracerError::encode(
            "cannot encode a partial ValueTree containing DecodeError nodes",
        ));
    }
    let root = tree
        .root()
        .ok_or_else(|| TracerError::encode("cannot encode empty ValueTree (no root node)"))?;
    let mut writer = BitWriter::with_capacity(64);
    encode_node(tables, root_type, root, &mut writer, 0)?;
    Ok(writer.finish_outermost_pdu())
}

/// Writes an APER constrained whole number in `[lb .. ub]` (`X.691 §11.5.7`).
fn write_constrained_whole(
    writer: &mut BitWriter,
    val: i128,
    lb: i128,
    ub: i128,
) -> Result<(), TracerError> {
    if val < lb || val > ub {
        return Err(TracerError::encode(format!(
            "constrained integer value {val} outside [{lb}..{ub}]"
        )));
    }
    let span = ub.abs_diff(lb);
    let offset = val.abs_diff(lb);
    match span.checked_add(1) {
        Some(1) => Ok(()),
        Some(r @ 2..=255) => {
            let bw = u32::from(ceil_log2_u128(r));
            writer.write_bits_u64(offset as u64, bw);
            Ok(())
        }
        Some(256) => {
            writer.align_to_byte();
            writer.write_bits_u64(offset as u64, 8);
            Ok(())
        }
        Some(257..=65_536) => {
            writer.align_to_byte();
            writer.write_bits_u64(offset as u64, 16);
            Ok(())
        }
        _ => {
            let bits = (128 - span.leading_zeros()) as u8;
            let max_octets = i128::from(bits.div_ceil(8).max(1));
            let octets = encode_min_unsigned_u128(offset);
            write_constrained_whole(writer, octets.len() as i128, 1, max_octets)?;
            writer.align_to_byte();
            writer.write_bytes(&octets);
            Ok(())
        }
    }
}

/// Writes a non-fragmented APER unconstrained length (`0..=16383`, `X.691 §11.9.3.6–§11.9.3.7`).
fn write_unconstrained_small_length(writer: &mut BitWriter, len: usize) -> Result<(), TracerError> {
    writer.align_to_byte();
    if len < 128 {
        writer.write_bits_u64(len as u64, 8);
        Ok(())
    } else if len < 16_384 {
        writer.write_bits_u64(0x8000 | (len as u64), 16);
        Ok(())
    } else {
        Err(TracerError::encode(format!(
            "non-fragmented length {len} exceeds 16383"
        )))
    }
}

/// Writes an APER normally small non-negative whole number (`X.691 §11.6`, `lb = 0`).
fn write_normally_small_non_neg(writer: &mut BitWriter, n: u32) -> Result<(), TracerError> {
    if n < 64 {
        writer.write_bit(false);
        writer.write_bits_u64(u64::from(n), 6);
        Ok(())
    } else {
        writer.write_bit(true);
        let octets = encode_min_unsigned_u128(u128::from(n));
        write_unconstrained_small_length(writer, octets.len())?;
        writer.write_bytes(&octets);
        Ok(())
    }
}

/// Writes an APER normally small length (`X.691 §11.9.3.4`, `n >= 1`) + extension bitmap bits.
fn write_ext_bitmap_aper(writer: &mut BitWriter, bits: &[bool]) -> Result<(), TracerError> {
    let n = bits.len();
    if n == 0 {
        return Err(TracerError::encode("extension bitmap must have length >= 1"));
    }
    if n <= 64 {
        writer.write_bit(false);
        writer.write_bits_u64((n - 1) as u64, 6);
        for &b in bits {
            writer.write_bit(b);
        }
        Ok(())
    } else {
        writer.write_bit(true);
        let mut offset = 0usize;
        let mut rem = n;
        while rem >= 16_384 {
            let m = (rem / 16_384).min(4);
            let chunk = m * 16_384;
            writer.align_to_byte();
            writer.write_bits_u64(0xC0 | (m as u64), 8);
            for &b in &bits[offset..offset + chunk] {
                writer.write_bit(b);
            }
            offset += chunk;
            rem -= chunk;
        }
        write_unconstrained_small_length(writer, rem)?;
        for &b in &bits[offset..offset + rem] {
            writer.write_bit(b);
        }
        Ok(())
    }
}

/// Writes an APER unconstrained (possibly fragmented) octet slice (`X.691 §11.9.3.5–§11.9.3.8`).
fn write_unconstrained_octets(writer: &mut BitWriter, bytes: &[u8]) -> Result<(), TracerError> {
    let mut offset = 0usize;
    let mut rem = bytes.len();
    while rem >= 16_384 {
        let m = (rem / 16_384).min(4);
        let chunk = m * 16_384;
        writer.align_to_byte();
        writer.write_bits_u64(0xC0 | (m as u64), 8);
        writer.write_bytes(&bytes[offset..offset + chunk]);
        offset += chunk;
        rem -= chunk;
    }
    write_unconstrained_small_length(writer, rem)?;
    if rem > 0 {
        writer.write_bytes(&bytes[offset..offset + rem]);
    }
    Ok(())
}

/// Writes an APER unconstrained (possibly fragmented) bit string (`X.691 §11.9.3.5–§11.9.3.8`).
fn write_unconstrained_bits(
    writer: &mut BitWriter,
    packed: &[u8],
    bit_len: u32,
) -> Result<(), TracerError> {
    let mut bit_off = 0usize;
    let mut rem = bit_len as usize;
    while rem >= 16_384 {
        let m = (rem / 16_384).min(4);
        let chunk_bits = m * 16_384;
        let byte_start = bit_off / 8;
        let byte_len = chunk_bits / 8;
        writer.align_to_byte();
        writer.write_bits_u64(0xC0 | (m as u64), 8);
        writer.write_bytes(&packed[byte_start..byte_start + byte_len]);
        bit_off += chunk_bits;
        rem -= chunk_bits;
    }
    write_unconstrained_small_length(writer, rem)?;
    if rem > 0 {
        let byte_start = bit_off / 8;
        writer.write_packed_bits(&packed[byte_start..], rem as u32);
    }
    Ok(())
}

fn encode_node(
    tables: &IrTables<'_>,
    orig_tid: TypeId,
    node: NodeView<'_>,
    writer: &mut BitWriter,
    depth: usize,
) -> Result<(), TracerError> {
    if matches!(node.kind(), ValueKind::DecodeError { .. }) {
        return Err(TracerError::encode(
            "cannot encode a partial ValueTree containing DecodeError nodes",
        ));
    }
    if depth >= MAX_NESTING_DEPTH {
        return Err(TracerError::encode(format!(
            "maximum nesting depth ({MAX_NESTING_DEPTH}) exceeded"
        )));
    }
    let tid = resolve_alias(tables, orig_tid)?;
    let desc = *tables
        .aper_type(tid)
        .ok_or_else(|| TracerError::encode(format!("invalid TypeId {tid}")))?;
    let kind = desc
        .type_kind()
        .ok_or_else(|| TracerError::encode(format!("invalid TypeKind {}", desc.kind)))?;

    match kind {
        TypeKind::Boolean => {
            let b = node
                .as_bool()
                .ok_or_else(|| TracerError::encode("expected Bool node for BOOLEAN"))?;
            writer.write_bit(b);
            Ok(())
        }
        TypeKind::Null => {
            if !node.is_null() {
                return Err(TracerError::encode("expected Null node for NULL"));
            }
            Ok(())
        }
        TypeKind::Integer => encode_integer(tables, &desc, node, writer),
        TypeKind::Enumerated => encode_enumerated(&desc, node, writer),
        TypeKind::BitString => encode_bit_string(tables, &desc, node, writer, depth),
        TypeKind::OctetString => encode_octet_string(tables, &desc, node, writer, depth),
        TypeKind::ObjectIdentifier => {
            let dotted = node
                .as_oid()
                .ok_or_else(|| TracerError::encode("expected Oid node for OBJECT IDENTIFIER"))?;
            let raw = encode_ber_oid(dotted, false)?;
            write_unconstrained_octets(writer, &raw)
        }
        TypeKind::RelativeOid => {
            let dotted = node
                .as_oid()
                .ok_or_else(|| TracerError::encode("expected Oid node for RELATIVE-OID"))?;
            let raw = encode_ber_oid(dotted, true)?;
            write_unconstrained_octets(writer, &raw)
        }
        TypeKind::Real | TypeKind::External | TypeKind::OtherString => {
            let raw = node.as_bytes().ok_or_else(|| {
                TracerError::encode(format!("expected OctetString bytes node for {kind:?}"))
            })?;
            write_unconstrained_octets(writer, raw)
        }
        TypeKind::Utf8String => {
            let s = node
                .as_str()
                .ok_or_else(|| TracerError::encode("expected CharString node for UTF8String"))?;
            write_unconstrained_octets(writer, s.as_bytes())
        }
        k if k.is_known_multiplier_string() => {
            encode_known_multiplier_string(tables, &desc, k, node, writer)
        }
        TypeKind::Sequence | TypeKind::Set => encode_sequence(tables, &desc, node, writer, depth),
        TypeKind::SequenceOf | TypeKind::SetOf => {
            encode_sequence_of(tables, &desc, node, writer, depth)
        }
        TypeKind::Choice => encode_choice(tables, &desc, node, writer, depth),
        TypeKind::OpenType => encode_open_type(tables, node, writer, depth),
        TypeKind::Alias => unreachable!("resolve_alias already unwrapped Alias"),
        _ => Err(TracerError::encode(format!("unsupported TypeKind {kind:?}"))),
    }
}

fn encode_integer(
    tables: &IrTables<'_>,
    desc: &AperTypeDesc,
    node: NodeView<'_>,
    writer: &mut BitWriter,
) -> Result<(), TracerError> {
    let regime = desc
        .regime()
        .ok_or_else(|| TracerError::encode(format!("invalid AperRegime {}", desc.aper_regime)))?;

    let is_ext = desc.is_extensible();

    match node.kind() {
        ValueKind::Int(val) => {
            let val = *val;
            match regime {
                AperRegime::ZeroBits
                | AperRegime::ConstrainedBitField
                | AperRegime::OneOctetAligned
                | AperRegime::TwoOctetAligned
                | AperRegime::IndefiniteAligned => {
                    let (lb, ub) = resolve_constrained_int_bounds(
                        tables,
                        desc.lb_or_aux,
                        desc.range_or_ub,
                        desc.payload_start,
                    )?;
                    let in_root = val >= lb && val <= ub;
                    if is_ext {
                        writer.write_bit(!in_root);
                    }
                    if in_root {
                        write_constrained_whole(writer, val, lb, ub)
                    } else if is_ext {
                        let octets = encode_min_twos_complement_i128(val);
                        write_unconstrained_small_length(writer, octets.len())?;
                        writer.write_bytes(&octets);
                        Ok(())
                    } else {
                        Err(TracerError::encode(format!(
                            "INTEGER value {val} outside non-extensible range [{lb}..{ub}]"
                        )))
                    }
                }
                AperRegime::SemiConstrained => {
                    let lb =
                        resolve_semi_constrained_lb(tables, desc.lb_or_aux, desc.payload_start)?;
                    let in_root = val >= lb;
                    if is_ext {
                        writer.write_bit(!in_root);
                    }
                    if in_root {
                        let octets = encode_min_unsigned_u128(val.abs_diff(lb));
                        write_unconstrained_small_length(writer, octets.len())?;
                        writer.write_bytes(&octets);
                        Ok(())
                    } else if is_ext {
                        let octets = encode_min_twos_complement_i128(val);
                        write_unconstrained_small_length(writer, octets.len())?;
                        writer.write_bytes(&octets);
                        Ok(())
                    } else {
                        Err(TracerError::encode(format!(
                            "INTEGER value {val} < semi-constrained lower bound {lb}"
                        )))
                    }
                }
                AperRegime::Unconstrained => {
                    if is_ext {
                        writer.write_bit(false);
                    }
                    let octets = encode_min_twos_complement_i128(val);
                    write_unconstrained_small_length(writer, octets.len())?;
                    writer.write_bytes(&octets);
                    Ok(())
                }
                AperRegime::NormallySmall => {
                    let n = u32::try_from(val)
                        .map_err(|_| TracerError::encode(format!("invalid normally small int {val}")))?;
                    write_normally_small_non_neg(writer, n)
                }
                other => Err(TracerError::encode(format!(
                    "unexpected AperRegime {other:?} for INTEGER"
                ))),
            }
        }
        ValueKind::BigInt(_) => {
            let raw_be = node
                .as_big_int_bytes()
                .ok_or_else(|| TracerError::encode("missing BigInt bytes"))?;
            let norm = normalize_min_twos_complement(raw_be);
            match regime {
                AperRegime::Unconstrained => {
                    if is_ext {
                        writer.write_bit(false);
                    }
                    write_unconstrained_small_length(writer, norm.len())?;
                    writer.write_bytes(&norm);
                    Ok(())
                }
                AperRegime::SemiConstrained => {
                    let lb =
                        resolve_semi_constrained_lb(tables, desc.lb_or_aux, desc.payload_start)?;
                    match bigint_sub_lb_unsigned(&norm, lb) {
                        Ok(off_octets) => {
                            if is_ext {
                                writer.write_bit(false);
                            }
                            write_unconstrained_small_length(writer, off_octets.len())?;
                            writer.write_bytes(&off_octets);
                            Ok(())
                        }
                        Err(_) if is_ext => {
                            writer.write_bit(true);
                            write_unconstrained_small_length(writer, norm.len())?;
                            writer.write_bytes(&norm);
                            Ok(())
                        }
                        Err(e) => Err(e),
                    }
                }
                _ if is_ext => {
                    writer.write_bit(true);
                    write_unconstrained_small_length(writer, norm.len())?;
                    writer.write_bytes(&norm);
                    Ok(())
                }
                _ => Err(TracerError::encode(
                    "BigInt value outside non-extensible constrained INTEGER range",
                )),
            }
        }
        _ => Err(TracerError::encode("expected Int or BigInt node for INTEGER")),
    }
}

fn encode_enumerated(
    desc: &AperTypeDesc,
    node: NodeView<'_>,
    writer: &mut BitWriter,
) -> Result<(), TracerError> {
    let ev = node
        .as_enum()
        .ok_or_else(|| TracerError::encode("expected Enum node for ENUMERATED"))?;
    if desc.is_extensible() {
        writer.write_bit(ev.is_extension);
    } else if ev.is_extension {
        return Err(TracerError::encode(
            "extension enum value on non-extensible ENUMERATED type",
        ));
    }

    if ev.is_extension {
        write_normally_small_non_neg(writer, ev.wire_index)
    } else {
        let root_count = usize::from(desc.payload_count);
        if root_count == 0 || (ev.wire_index as usize) >= root_count {
            return Err(TracerError::encode(format!(
                "ENUMERATED root wire_index {} out of bounds (root_count={root_count})",
                ev.wire_index
            )));
        }
        if root_count == 1 {
            Ok(())
        } else {
            write_constrained_whole(
                writer,
                i128::from(ev.wire_index),
                0,
                (root_count - 1) as i128,
            )
        }
    }
}

fn encode_bit_string(
    tables: &IrTables<'_>,
    desc: &AperTypeDesc,
    node: NodeView<'_>,
    writer: &mut BitWriter,
    depth: usize,
) -> Result<(), TracerError> {
    let (owned_bytes, bit_len) = if let Some(inner) = node.containing() {
        let inner_tid = if desc.payload_start != NO_PAYLOAD {
            TypeId::new(desc.payload_start)
        } else {
            inner.type_id()
        };
        let mut inner_w = BitWriter::new();
        encode_node(tables, inner_tid, inner, &mut inner_w, depth + 1)?;
        let raw = inner_w.finish_outermost_pdu();
        let bl = (raw.len() * 8) as u32;
        (raw, bl)
    } else {
        let (b, bl) = node
            .as_bits()
            .ok_or_else(|| TracerError::encode("expected BitString node for BIT STRING"))?;
        (b.to_vec(), bl)
    };

    let regime = desc
        .regime()
        .ok_or_else(|| TracerError::encode(format!("invalid AperRegime {}", desc.aper_regime)))?;

    let is_ext = desc.is_extensible();
    let lb = desc.lb_or_aux.max(0) as u32;
    let ub = desc.range_or_ub;
    let has_size = TypeFlags::has(desc.flags, TypeFlags::HAS_SIZE_CONSTRAINT);

    let in_root = if !has_size || ub >= 65_536 {
        true
    } else {
        bit_len >= lb && bit_len <= ub
    };

    if is_ext {
        writer.write_bit(!in_root);
    } else if !in_root {
        return Err(TracerError::encode(format!(
            "BIT STRING length {bit_len} outside non-extensible SIZE({lb}..{ub})"
        )));
    }

    if !in_root || regime == AperRegime::VariableUnconstrained {
        write_unconstrained_bits(writer, &owned_bytes, bit_len)
    } else {
        match regime {
            AperRegime::ZeroBits => Ok(()),
            AperRegime::FixedUnaligned => {
                writer.write_packed_bits(&owned_bytes, bit_len);
                Ok(())
            }
            AperRegime::FixedAligned => {
                if bit_len > 0 {
                    writer.align_to_byte();
                    writer.write_packed_bits(&owned_bytes, bit_len);
                }
                Ok(())
            }
            AperRegime::VariableConstrained => {
                write_constrained_whole(writer, i128::from(bit_len), i128::from(lb), i128::from(ub))?;
                // X.691 §11.9.3.3 Note 2: Zero-length BIT STRING does NOT align!
                if bit_len > 0 {
                    writer.align_to_byte();
                    writer.write_packed_bits(&owned_bytes, bit_len);
                }
                Ok(())
            }
            other => Err(TracerError::encode(format!(
                "unexpected AperRegime {other:?} for BIT STRING"
            ))),
        }
    }
}

fn encode_octet_string(
    tables: &IrTables<'_>,
    desc: &AperTypeDesc,
    node: NodeView<'_>,
    writer: &mut BitWriter,
    depth: usize,
) -> Result<(), TracerError> {
    let owned_bytes: Vec<u8> = if let Some(inner) = node.containing() {
        let inner_tid = if desc.payload_start != NO_PAYLOAD {
            TypeId::new(desc.payload_start)
        } else {
            inner.type_id()
        };
        let mut inner_w = BitWriter::new();
        encode_node(tables, inner_tid, inner, &mut inner_w, depth + 1)?;
        inner_w.finish_outermost_pdu()
    } else {
        node.as_bytes()
            .ok_or_else(|| TracerError::encode("expected OctetString node for OCTET STRING"))?
            .to_vec()
    };

    let len = owned_bytes.len() as u32;
    let regime = desc
        .regime()
        .ok_or_else(|| TracerError::encode(format!("invalid AperRegime {}", desc.aper_regime)))?;
    let is_ext = desc.is_extensible();
    let lb = desc.lb_or_aux.max(0) as u32;
    let ub = desc.range_or_ub;
    let has_size = TypeFlags::has(desc.flags, TypeFlags::HAS_SIZE_CONSTRAINT);

    let in_root = if !has_size || ub >= 65_536 {
        true
    } else {
        len >= lb && len <= ub
    };

    if is_ext {
        writer.write_bit(!in_root);
    } else if !in_root {
        return Err(TracerError::encode(format!(
            "OCTET STRING length {len} outside non-extensible SIZE({lb}..{ub})"
        )));
    }

    if !in_root || regime == AperRegime::VariableUnconstrained {
        write_unconstrained_octets(writer, &owned_bytes)
    } else {
        match regime {
            AperRegime::ZeroBits => Ok(()),
            AperRegime::FixedUnaligned => {
                writer.write_bytes(&owned_bytes);
                Ok(())
            }
            AperRegime::FixedAligned => {
                if !owned_bytes.is_empty() {
                    writer.align_to_byte();
                    writer.write_bytes(&owned_bytes);
                }
                Ok(())
            }
            AperRegime::VariableConstrained => {
                write_constrained_whole(writer, i128::from(len), i128::from(lb), i128::from(ub))?;
                // X.691 §11.9.3.3 Note 2: Zero-length OCTET STRING does NOT align!
                if !owned_bytes.is_empty() {
                    writer.align_to_byte();
                    writer.write_bytes(&owned_bytes);
                }
                Ok(())
            }
            other => Err(TracerError::encode(format!(
                "unexpected AperRegime {other:?} for OCTET STRING"
            ))),
        }
    }
}

fn encode_known_multiplier_string(
    tables: &IrTables<'_>,
    desc: &AperTypeDesc,
    kind: TypeKind,
    node: NodeView<'_>,
    writer: &mut BitWriter,
) -> Result<(), TracerError> {
    let text = node
        .as_str()
        .ok_or_else(|| TracerError::encode(format!("expected CharString node for {kind:?}")))?;
    let b_a = u32::from(desc.bit_width);
    let compacted = TypeFlags::has(desc.flags, TypeFlags::COMPACT_ALPHA);

    let mut wire_chars: Vec<u32> = Vec::with_capacity(text.chars().count());
    for ch in text.chars() {
        wire_chars.push(encode_char_codepoint(
            tables,
            kind,
            desc.payload_start,
            compacted,
            ch,
        )?);
    }

    let char_len = wire_chars.len() as u32;
    let regime = desc
        .regime()
        .ok_or_else(|| TracerError::encode(format!("invalid AperRegime {}", desc.aper_regime)))?;
    let is_ext = desc.is_extensible();
    let lb = desc.lb_or_aux.max(0) as u32;
    let ub = desc.range_or_ub;
    let has_size = TypeFlags::has(desc.flags, TypeFlags::HAS_SIZE_CONSTRAINT);

    let in_root = if !has_size || ub >= 65_536 {
        true
    } else {
        char_len >= lb && char_len <= ub
    };

    if is_ext {
        writer.write_bit(!in_root);
    } else if !in_root {
        return Err(TracerError::encode(format!(
            "{kind:?} length {char_len} outside non-extensible SIZE({lb}..{ub})"
        )));
    }

    if !in_root || regime == AperRegime::VariableUnconstrained {
        let mut offset = 0usize;
        let mut rem = wire_chars.len();
        while rem >= 16_384 {
            let m = (rem / 16_384).min(4);
            let chunk = m * 16_384;
            writer.align_to_byte();
            writer.write_bits_u64(0xC0 | (m as u64), 8);
            for &v in &wire_chars[offset..offset + chunk] {
                writer.write_bits_u64(u64::from(v), b_a);
            }
            offset += chunk;
            rem -= chunk;
        }
        write_unconstrained_small_length(writer, rem)?;
        for &v in &wire_chars[offset..offset + rem] {
            writer.write_bits_u64(u64::from(v), b_a);
        }
        Ok(())
    } else {
        match regime {
            AperRegime::ZeroBits => Ok(()),
            AperRegime::FixedUnaligned => {
                for &v in &wire_chars {
                    writer.write_bits_u64(u64::from(v), b_a);
                }
                Ok(())
            }
            AperRegime::FixedAligned => {
                if !wire_chars.is_empty() {
                    writer.align_to_byte();
                    for &v in &wire_chars {
                        writer.write_bits_u64(u64::from(v), b_a);
                    }
                }
                Ok(())
            }
            AperRegime::VariableConstrained => {
                write_constrained_whole(
                    writer,
                    i128::from(char_len),
                    i128::from(lb),
                    i128::from(ub),
                )?;
                if !wire_chars.is_empty() {
                    if TypeFlags::has(desc.flags, TypeFlags::ALIGN_PAYLOAD) {
                        writer.align_to_byte();
                    }
                    for &v in &wire_chars {
                        writer.write_bits_u64(u64::from(v), b_a);
                    }
                }
                Ok(())
            }
            other => Err(TracerError::encode(format!(
                "unexpected AperRegime {other:?} for {kind:?}"
            ))),
        }
    }
}

fn encode_sequence(
    tables: &IrTables<'_>,
    desc: &AperTypeDesc,
    node: NodeView<'_>,
    writer: &mut BitWriter,
    depth: usize,
) -> Result<(), TracerError> {
    if !matches!(node.kind(), ValueKind::Sequence { .. }) {
        return Err(TracerError::encode("expected Sequence node for SEQUENCE/SET"));
    }

    // Index present children by MemberId.
    let mut by_member: HashMap<MemberId, NodeView<'_>> = HashMap::new();
    for child in node.children() {
        if child.member_id().is_valid() {
            by_member.insert(child.member_id(), child);
        }
    }

    // Collect unknown extensions indexed by ext_index.
    let mut unk_by_idx: HashMap<usize, &[u8]> = HashMap::new();
    let mut max_unk_idx: Option<usize> = None;
    for unk_node in node.unknown_extensions() {
        if let Some(u) = unk_node.as_unknown_extension() {
            let idx = u.ext_index as usize;
            unk_by_idx.insert(idx, u.raw_bytes);
            max_unk_idx = Some(max_unk_idx.map_or(idx, |m| m.max(idx)));
        }
    }
    let stored_bm_len = node.unknown_ext_bitmap_len().unwrap_or(0) as usize;

    // Determine known extension slot presence.
    let ext_slots =
        collect_ext_slots(tables, desc.payload_start, desc.payload_count, desc.ext_count)?;
    let mut slot_present = vec![false; ext_slots.len()];
    for (idx, slot) in ext_slots.iter().enumerate() {
        slot_present[idx] = match *slot {
            ExtSlot::Single { member_id, .. } => by_member.contains_key(&member_id),
            ExtSlot::Group { group, .. } => {
                // X.691 §19.9: group bit is 1 iff at least one component inside the group is present.
                (0..usize::from(group.member_count)).any(|off| {
                    let mid = MemberId::new(group.member_start + off as u32);
                    by_member.contains_key(&mid)
                })
            }
        };
    }

    let any_known_ext = slot_present.iter().any(|&p| p);
    let has_ext = any_known_ext || !unk_by_idx.is_empty() || stored_bm_len > 0;

    // 1. Extension marker bit (X.691 §19.1)
    if desc.is_extensible() {
        writer.write_bit(has_ext);
    } else if has_ext {
        return Err(TracerError::encode(
            "extension additions present on non-extensible SEQUENCE/SET",
        ));
    }

    // 2. Root OPTIONAL/DEFAULT preamble bitmap (X.691 §19.2)
    let base = desc.payload_start as usize;
    let mut preamble_bits = Vec::new();
    for local_idx in 0..usize::from(desc.payload_count) {
        let mid = MemberId::new((base + local_idx) as u32);
        let member = *tables
            .member(mid)
            .ok_or_else(|| TracerError::encode(format!("invalid {mid}")))?;
        if member.has_preamble_bit() {
            preamble_bits.push(by_member.contains_key(&mid));
        }
    }
    if preamble_bits.len() < 65_536 {
        for &b in &preamble_bits {
            writer.write_bit(b);
        }
    } else {
        let mut off = 0usize;
        let mut rem = preamble_bits.len();
        while rem >= 16_384 {
            let m = (rem / 16_384).min(4);
            let chunk = m * 16_384;
            writer.align_to_byte();
            writer.write_bits_u64(0xC0 | (m as u64), 8);
            for &b in &preamble_bits[off..off + chunk] {
                writer.write_bit(b);
            }
            off += chunk;
            rem -= chunk;
        }
        write_unconstrained_small_length(writer, rem)?;
        for &b in &preamble_bits[off..off + rem] {
            writer.write_bit(b);
        }
    }

    // 3. Root components
    for local_idx in 0..usize::from(desc.payload_count) {
        let mid = MemberId::new((base + local_idx) as u32);
        let member = *tables
            .member(mid)
            .ok_or_else(|| TracerError::encode(format!("invalid {mid}")))?;
        if let Some(&child) = by_member.get(&mid) {
            encode_node(tables, member.type_id, child, writer, depth + 1)?;
        } else if !member.has_preamble_bit() {
            let mname = tables
                .debug
                .and_then(|d| d.member_name(mid))
                .unwrap_or("<unnamed>");
            return Err(TracerError::encode(format!(
                "missing mandatory SEQUENCE/SET component '{mname}'"
            )));
        }
    }

    // 4. Extension additions (X.691 §19.7–§19.9)
    if has_ext {
        let min_needed = max_unk_idx.map_or(0, |m| m + 1);
        let bm_len = if stored_bm_len > 0 {
            stored_bm_len.max(min_needed)
        } else {
            ext_slots.len().max(min_needed)
        };
        let mut ext_bm = vec![false; bm_len];
        for (i, &p) in slot_present.iter().enumerate() {
            if i < bm_len && p {
                ext_bm[i] = true;
            }
        }
        for &idx in unk_by_idx.keys() {
            ext_bm[idx] = true;
        }
        write_ext_bitmap_aper(writer, &ext_bm)?;

        for (slot_idx, &is_present) in ext_bm.iter().enumerate() {
            if !is_present {
                continue;
            }
            if let Some(slot) = ext_slots.get(slot_idx) {
                match *slot {
                    ExtSlot::Single { member_id, member } => {
                        let child = by_member.get(&member_id).copied().ok_or_else(|| {
                            TracerError::encode("missing extension component marked present")
                        })?;
                        let mut inner_w = BitWriter::new();
                        encode_node(tables, member.type_id, child, &mut inner_w, depth + 1)?;
                        let ot_bytes = inner_w.finish_outermost_pdu();
                        write_unconstrained_octets(writer, &ot_bytes)?;
                    }
                    ExtSlot::Group { group, .. } => {
                        let mut inner_w = BitWriter::new();
                        // Inner group preamble bitmap
                        for off in 0..usize::from(group.member_count) {
                            let mid = MemberId::new(group.member_start + off as u32);
                            let member = *tables
                                .member(mid)
                                .ok_or_else(|| TracerError::encode(format!("invalid {mid}")))?;
                            if member.has_preamble_bit() {
                                inner_w.write_bit(by_member.contains_key(&mid));
                            }
                        }
                        // Inner group members
                        for off in 0..usize::from(group.member_count) {
                            let mid = MemberId::new(group.member_start + off as u32);
                            let member = *tables
                                .member(mid)
                                .ok_or_else(|| TracerError::encode(format!("invalid {mid}")))?;
                            if let Some(&child) = by_member.get(&mid) {
                                encode_node(tables, member.type_id, child, &mut inner_w, depth + 1)?;
                            } else if !member.has_preamble_bit() {
                                let mname = tables
                                    .debug
                                    .and_then(|d| d.member_name(mid))
                                    .unwrap_or("<unnamed>");
                                return Err(TracerError::encode(format!(
                                    "missing mandatory member '{mname}' inside present extension group"
                                )));
                            }
                        }
                        let ot_bytes = inner_w.finish_outermost_pdu();
                        write_unconstrained_octets(writer, &ot_bytes)?;
                    }
                }
            } else if let Some(&raw) = unk_by_idx.get(&slot_idx) {
                write_unconstrained_octets(writer, raw)?;
            }
        }
    }

    Ok(())
}

fn encode_sequence_of(
    tables: &IrTables<'_>,
    desc: &AperTypeDesc,
    node: NodeView<'_>,
    writer: &mut BitWriter,
    depth: usize,
) -> Result<(), TracerError> {
    if !matches!(node.kind(), ValueKind::SequenceOf(_)) {
        return Err(TracerError::encode(
            "expected SequenceOf node for SEQUENCE OF / SET OF",
        ));
    }
    let elem_tid = TypeId::new(desc.payload_start);
    let elems: Vec<NodeView<'_>> = node.children().collect();
    let count = elems.len() as u32;

    let regime = desc
        .regime()
        .ok_or_else(|| TracerError::encode(format!("invalid AperRegime {}", desc.aper_regime)))?;
    let is_ext = desc.is_extensible();
    let lb = desc.lb_or_aux.max(0) as u32;
    let ub = desc.range_or_ub;
    let has_size = TypeFlags::has(desc.flags, TypeFlags::HAS_SIZE_CONSTRAINT);

    let in_root = if !has_size || ub >= 65_536 {
        true
    } else {
        count >= lb && count <= ub
    };

    if is_ext {
        writer.write_bit(!in_root);
    } else if !in_root {
        return Err(TracerError::encode(format!(
            "SEQUENCE OF count {count} outside non-extensible SIZE({lb}..{ub})"
        )));
    }

    if !in_root || regime == AperRegime::VariableUnconstrained {
        let mut offset = 0usize;
        let mut rem = elems.len();
        while rem >= 16_384 {
            let m = (rem / 16_384).min(4);
            let chunk = m * 16_384;
            writer.align_to_byte();
            writer.write_bits_u64(0xC0 | (m as u64), 8);
            for &elem in &elems[offset..offset + chunk] {
                encode_node(tables, elem_tid, elem, writer, depth + 1)?;
            }
            offset += chunk;
            rem -= chunk;
        }
        write_unconstrained_small_length(writer, rem)?;
        for &elem in &elems[offset..offset + rem] {
            encode_node(tables, elem_tid, elem, writer, depth + 1)?;
        }
        Ok(())
    } else {
        match regime {
            AperRegime::ZeroBits => Ok(()),
            AperRegime::FixedUnaligned | AperRegime::FixedAligned => {
                for &elem in &elems {
                    encode_node(tables, elem_tid, elem, writer, depth + 1)?;
                }
                Ok(())
            }
            AperRegime::VariableConstrained => {
                write_constrained_whole(writer, i128::from(count), i128::from(lb), i128::from(ub))?;
                for &elem in &elems {
                    encode_node(tables, elem_tid, elem, writer, depth + 1)?;
                }
                Ok(())
            }
            other => Err(TracerError::encode(format!(
                "unexpected AperRegime {other:?} for SEQUENCE OF"
            ))),
        }
    }
}

fn encode_choice(
    tables: &IrTables<'_>,
    desc: &AperTypeDesc,
    node: NodeView<'_>,
    writer: &mut BitWriter,
    depth: usize,
) -> Result<(), TracerError> {
    let ch = node
        .as_choice()
        .ok_or_else(|| TracerError::encode("expected Choice node for CHOICE"))?;
    if desc.is_extensible() {
        writer.write_bit(ch.is_extension);
    } else if ch.is_extension {
        return Err(TracerError::encode(
            "extension alternative on non-extensible CHOICE",
        ));
    }

    if ch.is_extension {
        write_normally_small_non_neg(writer, ch.alt_index)?;
        if let Some(unk) = ch.child.as_unknown_extension() {
            write_unconstrained_octets(writer, unk.raw_bytes)
        } else {
            if ch.alt_index >= u32::from(desc.ext_count) {
                return Err(TracerError::encode(format!(
                    "CHOICE extension index {} out of bounds",
                    ch.alt_index
                )));
            }
            let alt_mid = MemberId::new(
                desc.payload_start + u32::from(desc.payload_count) + ch.alt_index,
            );
            let member = *tables
                .member(alt_mid)
                .ok_or_else(|| TracerError::encode(format!("invalid {alt_mid}")))?;
            let mut inner_w = BitWriter::new();
            encode_node(tables, member.type_id, ch.child, &mut inner_w, depth + 1)?;
            let ot_bytes = inner_w.finish_outermost_pdu();
            write_unconstrained_octets(writer, &ot_bytes)
        }
    } else {
        let root_count = usize::from(desc.payload_count);
        if root_count == 0 || (ch.alt_index as usize) >= root_count {
            return Err(TracerError::encode(format!(
                "CHOICE root index {} out of bounds (root_count={root_count})",
                ch.alt_index
            )));
        }
        if root_count > 1 {
            write_constrained_whole(
                writer,
                i128::from(ch.alt_index),
                0,
                (root_count - 1) as i128,
            )?;
        }
        let alt_mid = MemberId::new(desc.payload_start + ch.alt_index);
        let member = *tables
            .member(alt_mid)
            .ok_or_else(|| TracerError::encode(format!("invalid {alt_mid}")))?;
        encode_node(tables, member.type_id, ch.child, writer, depth + 1)
    }
}

fn encode_open_type(
    tables: &IrTables<'_>,
    node: NodeView<'_>,
    writer: &mut BitWriter,
    depth: usize,
) -> Result<(), TracerError> {
    let ot = node
        .as_open_type()
        .ok_or_else(|| TracerError::encode("expected OpenType node for OPEN TYPE"))?;
    if let Some(resolved) = ot.resolved {
        let mut inner_w = BitWriter::new();
        encode_node(tables, resolved.type_id(), resolved, &mut inner_w, depth + 1)?;
        let raw = inner_w.finish_outermost_pdu();
        write_unconstrained_octets(writer, &raw)
    } else {
        write_unconstrained_octets(writer, ot.raw_bytes)
    }
}
