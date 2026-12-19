//! ITU-T X.680 ASN.1 Value Notation serializer and recursive-descent parser
//! (`docs/spec-wiki/x680-syntax.md §5`).

use std::collections::HashMap;

use vasn_ir::{IocSetId, IrTables, MemberFlags, MemberId, NO_PAYLOAD, TypeId, TypeKind};
use vasn_value::{DecodeErrorView, NodeId, NodeView, ValueBuilder, ValueKind, ValueTree};

use crate::bits::{
    DecodedReal, ParsedInt, bigint_be_to_decimal, bits_to_bin_string, bytes_to_upper_hex,
    decode_ber_real, encode_ber_real, parse_bin_string, parse_decimal_int, parse_strict_hex,
};
use crate::common::{
    KeyFrame, collect_ext_slots, find_enum_by_name, lookup_enum_by_wire, lookup_open_type_target,
    resolve_alias, type_name_or_id,
};
use crate::error::TracerError;

/// Serializes a [`ValueTree`] into pretty-printed ITU-T X.680 ASN.1 Value Notation.
pub fn to_asn1_value(tables: &IrTables<'_>, tree: &ValueTree) -> Result<String, TracerError> {
    let root = tree
        .root()
        .ok_or_else(|| TracerError::format("ASN.1", "cannot serialize empty ValueTree"))?;
    let mut out = String::new();
    write_asn1_node(tables, root, 0, &mut out)?;
    Ok(out)
}

fn push_indent(out: &mut String, depth: usize) {
    for _ in 0..depth {
        out.push_str("  ");
    }
}

fn write_asn1_decode_error(err: DecodeErrorView<'_>, out: &mut String) {
    if err.raw_bytes.is_empty() {
        out.push_str(&format!(
            "/* DECODE_ERROR #{} ({}b) */",
            err.diag_index, err.bit_len
        ));
    } else {
        const MAX_PREVIEW_BYTES: usize = 16;
        let preview = if err.raw_bytes.len() > MAX_PREVIEW_BYTES {
            format!(
                "{}...",
                bytes_to_upper_hex(&err.raw_bytes[..MAX_PREVIEW_BYTES])
            )
        } else {
            bytes_to_upper_hex(err.raw_bytes)
        };
        out.push_str(&format!(
            "/* DECODE_ERROR #{} ({}b, rawHex='{}'H) */",
            err.diag_index, err.bit_len, preview
        ));
    }
}

fn write_asn1_node(
    tables: &IrTables<'_>,
    node: NodeView<'_>,
    depth: usize,
    out: &mut String,
) -> Result<(), TracerError> {
    if let Some(err) = node.as_decode_error() {
        write_asn1_decode_error(err, out);
        return Ok(());
    }

    let tid = resolve_alias(tables, node.type_id())?;
    let desc = tables
        .aper_type(tid)
        .ok_or_else(|| TracerError::format("ASN.1", format!("invalid TypeId {tid}")))?;
    let kind = desc
        .type_kind()
        .ok_or_else(|| TracerError::format("ASN.1", format!("invalid TypeKind {}", desc.kind)))?;

    match node.kind() {
        ValueKind::Bool(b) => out.push_str(if *b { "TRUE" } else { "FALSE" }),
        ValueKind::Null => out.push_str("NULL"),
        ValueKind::Int(v) => out.push_str(&v.to_string()),
        ValueKind::BigInt(_) => {
            out.push_str(&bigint_be_to_decimal(node.as_big_int_bytes().unwrap_or(&[])));
        }
        ValueKind::Enum {
            wire_index,
            is_extension,
            ..
        } => {
            if let Some((_, _, Some(name))) =
                lookup_enum_by_wire(tables, desc, *wire_index, *is_extension)
            {
                out.push_str(name);
            } else {
                out.push_str(&format!("$ext({wire_index})"));
            }
        }
        ValueKind::BitString { .. } => {
            if let Some(inner) = node.containing() {
                out.push_str("CONTAINING ");
                write_asn1_node(tables, inner, depth, out)?;
            } else {
                let (bytes, bit_len) = node.as_bits().unwrap_or((&[], 0));
                out.push('\'');
                out.push_str(&bits_to_bin_string(bytes, bit_len));
                out.push_str("'B");
            }
        }
        ValueKind::OctetString { .. } => {
            if kind == TypeKind::Real {
                let raw = node.as_bytes().unwrap_or(&[]);
                match decode_ber_real(raw)? {
                    DecodedReal::PlusZero => out.push('0'),
                    DecodedReal::MinusZero => out.push_str("-0"),
                    DecodedReal::PlusInfinity => out.push_str("PLUS-INFINITY"),
                    DecodedReal::MinusInfinity => out.push_str("MINUS-INFINITY"),
                    DecodedReal::NotANumber => out.push_str("NOT-A-NUMBER"),
                    DecodedReal::Base2(v) | DecodedReal::Base10(v) => out.push_str(&v.to_string()),
                }
                return Ok(());
            }
            if let Some(inner) = node.containing() {
                out.push_str("CONTAINING ");
                write_asn1_node(tables, inner, depth, out)?;
            } else {
                let bytes = node.as_bytes().unwrap_or(&[]);
                out.push('\'');
                out.push_str(&bytes_to_upper_hex(bytes));
                out.push_str("'H");
            }
        }
        ValueKind::CharString(_) => {
            let s = node.as_str().unwrap_or("");
            out.push('"');
            for ch in s.chars() {
                if ch == '"' {
                    out.push_str("\"\"");
                } else {
                    out.push(ch);
                }
            }
            out.push('"');
        }
        ValueKind::Oid(_) => {
            let dotted = node.as_oid().unwrap_or("");
            out.push_str("{ ");
            for (i, arc) in dotted.split('.').filter(|p| !p.is_empty()).enumerate() {
                if i > 0 {
                    out.push(' ');
                }
                out.push_str(arc);
            }
            out.push_str(" }");
        }
        ValueKind::Sequence {
            unknown_ext_bitmap_len,
            ..
        } => {
            let meta = tables.debug.as_ref();
            let unk_nodes: Vec<NodeView<'_>> = node.unknown_extensions().collect();
            let ext_slots =
                collect_ext_slots(tables, desc.payload_start, desc.payload_count, desc.ext_count)?;
            let emit_unk = !unk_nodes.is_empty()
                || (*unknown_ext_bitmap_len > 0
                    && (*unknown_ext_bitmap_len as usize) != ext_slots.len());

            if node.child_count() == 0 && !emit_unk {
                out.push_str("{}");
            } else {
                out.push_str("{\n");
                let total_items = node.child_count() + usize::from(emit_unk);
                for (i, child) in node.children().enumerate() {
                    push_indent(out, depth + 1);
                    if !child.member_id().is_valid() {
                        if let Some(err) = child.as_decode_error() {
                            write_asn1_decode_error(err, out);
                            out.push('\n');
                            continue;
                        }
                    }
                    let cname = meta
                        .and_then(|m| child.member_name(m))
                        .map(str::to_owned)
                        .unwrap_or_else(|| format!("field_{}", child.member_id().as_u32()));
                    out.push_str(&cname);
                    out.push(' ');
                    write_asn1_node(tables, child, depth + 1, out)?;
                    if i + 1 < total_items {
                        out.push(',');
                    }
                    out.push('\n');
                }
                if emit_unk {
                    push_indent(out, depth + 1);
                    out.push_str(&format!(
                        "$unknownExtensions {{ bitmapLen {unknown_ext_bitmap_len}, entries {{ "
                    ));
                    for (j, u_node) in unk_nodes.iter().enumerate() {
                        if let Some(u) = u_node.as_unknown_extension() {
                            if j > 0 {
                                out.push_str(", ");
                            }
                            out.push_str(&format!(
                                "{{ index {}, rawHex '{}'H }}",
                                u.ext_index,
                                bytes_to_upper_hex(u.raw_bytes)
                            ));
                        }
                    }
                    out.push_str(" } }\n");
                }
                push_indent(out, depth);
                out.push('}');
            }
        }
        ValueKind::SequenceOf(_) => {
            if node.child_count() == 0 {
                out.push_str("{}");
            } else {
                out.push_str("{\n");
                let n = node.child_count();
                for (i, elem) in node.children().enumerate() {
                    push_indent(out, depth + 1);
                    write_asn1_node(tables, elem, depth + 1, out)?;
                    if i + 1 < n {
                        out.push(',');
                    }
                    out.push('\n');
                }
                push_indent(out, depth);
                out.push('}');
            }
        }
        ValueKind::Choice { .. } => {
            let ch = node
                .as_choice()
                .ok_or_else(|| TracerError::format("ASN.1", "malformed Choice node"))?;
            if let Some(unk) = ch.child.as_unknown_extension() {
                out.push_str(&format!(
                    "$ext : {{ index {}, rawHex '{}'H }}",
                    ch.alt_index,
                    bytes_to_upper_hex(unk.raw_bytes)
                ));
            } else {
                let alt_name = tables
                    .debug
                    .as_ref()
                    .and_then(|m| ch.child.member_name(m))
                    .map(str::to_owned)
                    .unwrap_or_else(|| format!("alt_{}", ch.alt_index));
                out.push_str(&alt_name);
                out.push_str(" : ");
                write_asn1_node(tables, ch.child, depth, out)?;
            }
        }
        ValueKind::OpenType { .. } => {
            let ot = node
                .as_open_type()
                .ok_or_else(|| TracerError::format("ASN.1", "malformed OpenType node"))?;
            if let Some(resolved) = ot.resolved {
                if let Some(tname) = tables
                    .debug
                    .as_ref()
                    .and_then(|m| m.type_name(resolved.type_id()))
                {
                    let clean = tname.rsplit('.').next().unwrap_or(tname);
                    if clean.chars().next().is_some_and(|c| c.is_ascii_uppercase())
                        && clean
                            .chars()
                            .all(|c| c.is_ascii_alphanumeric() || c == '-')
                    {
                        out.push_str(clean);
                        out.push_str(" : ");
                    }
                }
                write_asn1_node(tables, resolved, depth, out)?;
            } else {
                out.push('\'');
                out.push_str(&bytes_to_upper_hex(ot.raw_bytes));
                out.push_str("'H");
            }
        }
        ValueKind::UnknownExtension { .. } => {
            let u = node
                .as_unknown_extension()
                .ok_or_else(|| TracerError::format("ASN.1", "malformed UnknownExtension"))?;
            out.push_str(&format!(
                "{{ index {}, rawHex '{}'H }}",
                u.ext_index,
                bytes_to_upper_hex(u.raw_bytes)
            ));
        }
        ValueKind::DecodeError { .. } => {
            let err = node
                .as_decode_error()
                .ok_or_else(|| TracerError::format("ASN.1", "malformed DecodeError"))?;
            write_asn1_decode_error(err, out);
        }
    }
    Ok(())
}

// ============================================================================
// Self-contained ASN.1 Value Notation Tokenizer & Recursive-Descent Parser
// ============================================================================

#[derive(Clone, Debug, PartialEq, Eq)]
enum ValTok {
    LBrace,
    RBrace,
    LParen,
    RParen,
    Comma,
    Colon,
    Ident(String),
    Number(String),
    BString(String),
    HString(String),
    CString(String),
}

fn tokenize_asn1_val(src: &str) -> Result<Vec<ValTok>, TracerError> {
    let bytes = src.as_bytes();
    let mut i = 0usize;
    let mut out = Vec::new();

    while i < bytes.len() {
        let b = bytes[i];
        if b.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        // `--` comment (X.680 §12.6.3)
        if b == b'-' && i + 1 < bytes.len() && bytes[i + 1] == b'-' {
            i += 2;
            while i < bytes.len() {
                if bytes[i] == b'\n' || bytes[i] == b'\r' {
                    i += 1;
                    break;
                }
                if bytes[i] == b'-' && i + 1 < bytes.len() && bytes[i + 1] == b'-' {
                    i += 2;
                    break;
                }
                i += 1;
            }
            continue;
        }
        // Nested `/* ... */` comment (X.680 §12.6.4)
        if b == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'*' {
            i += 2;
            let mut depth = 1usize;
            while i < bytes.len() && depth > 0 {
                if bytes[i] == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'*' {
                    depth += 1;
                    i += 2;
                } else if bytes[i] == b'*' && i + 1 < bytes.len() && bytes[i + 1] == b'/' {
                    depth -= 1;
                    i += 2;
                } else {
                    i += 1;
                }
            }
            if depth > 0 {
                return Err(TracerError::format("ASN.1", "unterminated /* comment"));
            }
            continue;
        }

        match b {
            b'{' => {
                out.push(ValTok::LBrace);
                i += 1;
            }
            b'}' => {
                out.push(ValTok::RBrace);
                i += 1;
            }
            b'(' => {
                out.push(ValTok::LParen);
                i += 1;
            }
            b')' => {
                out.push(ValTok::RParen);
                i += 1;
            }
            b',' => {
                out.push(ValTok::Comma);
                i += 1;
            }
            b':' => {
                out.push(ValTok::Colon);
                i += 1;
            }
            b'"' => {
                i += 1;
                let mut s = String::new();
                let mut closed = false;
                while i < bytes.len() {
                    if bytes[i] == b'"' {
                        if i + 1 < bytes.len() && bytes[i + 1] == b'"' {
                            s.push('"');
                            i += 2;
                        } else {
                            i += 1;
                            closed = true;
                            break;
                        }
                    } else {
                        let ch = src[i..].chars().next().ok_or_else(|| {
                            TracerError::format("ASN.1", "invalid UTF-8 in string")
                        })?;
                        s.push(ch);
                        i += ch.len_utf8();
                    }
                }
                if !closed {
                    return Err(TracerError::format("ASN.1", "unterminated \"...\" string"));
                }
                out.push(ValTok::CString(s));
            }
            b'\'' => {
                i += 1;
                let start = i;
                while i < bytes.len() && bytes[i] != b'\'' {
                    i += 1;
                }
                if i + 1 >= bytes.len() || bytes[i] != b'\'' {
                    return Err(TracerError::format(
                        "ASN.1",
                        "unterminated bit/hex string literal",
                    ));
                }
                let inner = std::str::from_utf8(&bytes[start..i])
                    .map_err(|_| TracerError::format("ASN.1", "invalid UTF-8 in bstring/hstring"))?
                    .to_owned();
                let suffix = bytes[i + 1];
                i += 2;
                match suffix {
                    b'B' | b'b' => out.push(ValTok::BString(inner)),
                    b'H' | b'h' => out.push(ValTok::HString(inner)),
                    other => {
                        return Err(TracerError::format(
                            "ASN.1",
                            format!("expected 'B' or 'H' suffix, got '{}'", other as char),
                        ));
                    }
                }
            }
            b'-' | b'0'..=b'9' => {
                let start = i;
                if bytes[i] == b'-' {
                    i += 1;
                }
                while i < bytes.len() && bytes[i].is_ascii_digit() {
                    i += 1;
                }
                if i < bytes.len() && bytes[i] == b'.' {
                    i += 1;
                    while i < bytes.len() && bytes[i].is_ascii_digit() {
                        i += 1;
                    }
                }
                if i < bytes.len() && (bytes[i] == b'e' || bytes[i] == b'E') {
                    i += 1;
                    if i < bytes.len() && (bytes[i] == b'+' || bytes[i] == b'-') {
                        i += 1;
                    }
                    while i < bytes.len() && bytes[i].is_ascii_digit() {
                        i += 1;
                    }
                }
                let lit = std::str::from_utf8(&bytes[start..i]).unwrap_or("").to_owned();
                out.push(ValTok::Number(lit));
            }
            b'a'..=b'z' | b'A'..=b'Z' | b'$' | b'_' => {
                let start = i;
                i += 1;
                while i < bytes.len() {
                    let c = bytes[i];
                    if c.is_ascii_alphanumeric()
                        || c == b'_'
                        || (c == b'-'
                            && i + 1 < bytes.len()
                            && bytes[i + 1].is_ascii_alphanumeric())
                    {
                        i += 1;
                    } else {
                        break;
                    }
                }
                let ident = std::str::from_utf8(&bytes[start..i]).unwrap_or("").to_owned();
                out.push(ValTok::Ident(ident));
            }
            other => {
                return Err(TracerError::format(
                    "ASN.1",
                    format!("unexpected character '{}' at byte {i}", other as char),
                ));
            }
        }
    }

    Ok(out)
}

/// Parses an ITU-T X.680 ASN.1 Value Notation text into a [`ValueTree`].
pub fn from_asn1_value(
    tables: &IrTables<'_>,
    root_type: TypeId,
    text: &str,
) -> Result<ValueTree, TracerError> {
    let tokens = tokenize_asn1_val(text)?;
    let mut parser = ValParser {
        toks: &tokens,
        pos: 0,
    };
    let mut builder = ValueBuilder::new();
    let mut key_stack = Vec::new();
    let (root_id, _) = parser.parse_value(
        tables,
        root_type,
        MemberId::INVALID,
        None,
        &mut builder,
        &mut key_stack,
    )?;
    if parser.pos != parser.toks.len() {
        return Err(TracerError::format(
            "ASN.1",
            format!(
                "unexpected trailing token {:?}",
                parser.toks[parser.pos]
            ),
        ));
    }
    Ok(builder.build(Some(root_id), 0)?)
}

struct ValParser<'a> {
    toks: &'a [ValTok],
    pos: usize,
}

impl<'a> ValParser<'a> {
    fn peek(&self) -> Option<&'a ValTok> {
        self.toks.get(self.pos)
    }

    fn peek_at(&self, offset: usize) -> Option<&'a ValTok> {
        self.toks.get(self.pos + offset)
    }

    fn next(&mut self) -> Result<&'a ValTok, TracerError> {
        self.toks
            .get(self.pos)
            .inspect(|_| self.pos += 1)
            .ok_or_else(|| TracerError::format("ASN.1", "unexpected end of ASN.1 value"))
    }

    fn expect(&mut self, expected: &ValTok) -> Result<(), TracerError> {
        let got = self.next()?;
        if got == expected {
            Ok(())
        } else {
            Err(TracerError::format(
                "ASN.1",
                format!("expected {expected:?}, got {got:?}"),
            ))
        }
    }

    /// Captures a balanced token slice representing a single ASN.1 value (used for two-pass
    /// SEQUENCE parsing so sibling `@key` fields always resolve before `OpenType` fields).
    fn capture_value_slice(&mut self) -> Result<&'a [ValTok], TracerError> {
        let start = self.pos;
        let mut brace_depth = 0usize;
        let mut paren_depth = 0usize;

        while self.pos < self.toks.len() {
            match &self.toks[self.pos] {
                ValTok::LBrace => {
                    brace_depth += 1;
                    self.pos += 1;
                }
                ValTok::RBrace => {
                    if brace_depth == 0 {
                        break;
                    }
                    brace_depth -= 1;
                    self.pos += 1;
                }
                ValTok::LParen => {
                    paren_depth += 1;
                    self.pos += 1;
                }
                ValTok::RParen => {
                    if paren_depth == 0 {
                        break;
                    }
                    paren_depth -= 1;
                    self.pos += 1;
                }
                ValTok::Comma if brace_depth == 0 && paren_depth == 0 => {
                    break;
                }
                _ => {
                    self.pos += 1;
                }
            }
        }
        if self.pos == start {
            return Err(TracerError::format("ASN.1", "expected value expression"));
        }
        Ok(&self.toks[start..self.pos])
    }

    #[allow(clippy::too_many_arguments)]
    fn parse_value(
        &mut self,
        tables: &IrTables<'_>,
        orig_tid: TypeId,
        member_id: MemberId,
        current_member_local_idx: Option<usize>,
        builder: &mut ValueBuilder,
        key_stack: &mut Vec<KeyFrame>,
    ) -> Result<(NodeId, Option<i64>), TracerError> {
        let tid = resolve_alias(tables, orig_tid)?;
        let desc = *tables
            .aper_type(tid)
            .ok_or_else(|| TracerError::format("ASN.1", format!("invalid TypeId {tid}")))?;
        let kind = desc
            .type_kind()
            .ok_or_else(|| TracerError::format("ASN.1", format!("invalid TypeKind {}", desc.kind)))?;

        match kind {
            TypeKind::Boolean => match self.next()? {
                ValTok::Ident(s) if s == "TRUE" => Ok((builder.push_bool(orig_tid, member_id, true), None)),
                ValTok::Ident(s) if s == "FALSE" => Ok((builder.push_bool(orig_tid, member_id, false), None)),
                other => Err(TracerError::format(
                    "ASN.1",
                    format!("expected TRUE or FALSE for BOOLEAN, got {other:?}"),
                )),
            },
            TypeKind::Null => match self.next()? {
                ValTok::Ident(s) if s == "NULL" => Ok((builder.push_null(orig_tid, member_id), None)),
                other => Err(TracerError::format(
                    "ASN.1",
                    format!("expected NULL, got {other:?}"),
                )),
            },
            TypeKind::Integer => match self.next()? {
                ValTok::Number(s) => match parse_decimal_int(s)? {
                    ParsedInt::I128(v) => Ok((
                        builder.push_int(orig_tid, member_id, v),
                        i64::try_from(v).ok(),
                    )),
                    ParsedInt::Big(bytes) => {
                        Ok((builder.push_big_int(orig_tid, member_id, &bytes), None))
                    }
                },
                other => Err(TracerError::format(
                    "ASN.1",
                    format!("expected integer number, got {other:?}"),
                )),
            },
            TypeKind::Enumerated => match self.next()? {
                ValTok::Ident(name) if name == "$ext" => {
                    self.expect(&ValTok::LParen)?;
                    let ValTok::Number(num_s) = self.next()? else {
                        return Err(TracerError::format("ASN.1", "expected integer inside $ext(...)"));
                    };
                    let ext_idx = num_s.parse::<u32>().map_err(|_| {
                        TracerError::format("ASN.1", format!("invalid $ext index '{num_s}'"))
                    })?;
                    self.expect(&ValTok::RParen)?;
                    let enum_val = lookup_enum_by_wire(tables, &desc, ext_idx, true)
                        .map_or(i64::from(ext_idx), |(_, e, _)| e.value);
                    Ok((
                        builder.push_enum(orig_tid, member_id, enum_val, ext_idx, true),
                        Some(enum_val),
                    ))
                }
                ValTok::Ident(name) => {
                    let entry = find_enum_by_name(tables, &desc, name).ok_or_else(|| {
                        TracerError::format("ASN.1", format!("unknown ENUMERATED '{name}'"))
                    })?;
                    Ok((
                        builder.push_enum(
                            orig_tid,
                            member_id,
                            entry.value,
                            entry.wire_index,
                            entry.is_ext(),
                        ),
                        Some(entry.value),
                    ))
                }
                other => Err(TracerError::format(
                    "ASN.1",
                    format!("expected ENUMERATED identifier, got {other:?}"),
                )),
            },
            TypeKind::BitString => match self.next()? {
                ValTok::BString(bits) => {
                    let (bytes, bit_len) = parse_bin_string(bits, true)?;
                    Ok((
                        builder.push_bit_string(orig_tid, member_id, &bytes, bit_len, None),
                        None,
                    ))
                }
                ValTok::HString(hex) => {
                    let cleaned: String =
                        hex.chars().filter(|c| !c.is_ascii_whitespace()).collect();
                    let bit_len = (cleaned.len() * 4) as u32;
                    let padded = if cleaned.len() % 2 == 1 {
                        format!("{cleaned}0")
                    } else {
                        cleaned
                    };
                    let bytes = parse_strict_hex(&padded, false)?;
                    Ok((
                        builder.push_bit_string(orig_tid, member_id, &bytes, bit_len, None),
                        None,
                    ))
                }
                ValTok::Ident(s) if s == "CONTAINING" => {
                    if desc.payload_start == NO_PAYLOAD {
                        return Err(TracerError::format(
                            "ASN.1",
                            "CONTAINING used on BIT STRING without CONTAINING constraint",
                        ));
                    }
                    let inner_tid = TypeId::new(desc.payload_start);
                    let mut inner_keys = Vec::new();
                    let (inner_id, _) = self.parse_value(
                        tables,
                        inner_tid,
                        MemberId::INVALID,
                        None,
                        builder,
                        &mut inner_keys,
                    )?;
                    Ok((
                        builder.push_bit_string(orig_tid, member_id, &[], 0, Some(inner_id)),
                        None,
                    ))
                }
                other => Err(TracerError::format(
                    "ASN.1",
                    format!("expected '01'B, 'FF'H, or CONTAINING for BIT STRING, got {other:?}"),
                )),
            },
            TypeKind::OctetString => match self.next()? {
                ValTok::HString(hex) => {
                    let cleaned: String =
                        hex.chars().filter(|c| !c.is_ascii_whitespace()).collect();
                    let padded = if cleaned.len() % 2 == 1 {
                        format!("{cleaned}0")
                    } else {
                        cleaned
                    };
                    let bytes = parse_strict_hex(&padded, false)?;
                    Ok((
                        builder.push_octet_string(orig_tid, member_id, &bytes, None),
                        None,
                    ))
                }
                ValTok::BString(bits) => {
                    let (bytes, _) = parse_bin_string(bits, true)?;
                    Ok((
                        builder.push_octet_string(orig_tid, member_id, &bytes, None),
                        None,
                    ))
                }
                ValTok::Ident(s) if s == "CONTAINING" => {
                    if desc.payload_start == NO_PAYLOAD {
                        return Err(TracerError::format(
                            "ASN.1",
                            "CONTAINING used on OCTET STRING without CONTAINING constraint",
                        ));
                    }
                    let inner_tid = TypeId::new(desc.payload_start);
                    let mut inner_keys = Vec::new();
                    let (inner_id, _) = self.parse_value(
                        tables,
                        inner_tid,
                        MemberId::INVALID,
                        None,
                        builder,
                        &mut inner_keys,
                    )?;
                    Ok((
                        builder.push_octet_string(orig_tid, member_id, &[], Some(inner_id)),
                        None,
                    ))
                }
                other => Err(TracerError::format(
                    "ASN.1",
                    format!("expected 'HEX'H or CONTAINING for OCTET STRING, got {other:?}"),
                )),
            },
            TypeKind::Real => {
                let decoded = match self.next()? {
                    ValTok::Ident(s) if s == "PLUS-INFINITY" => DecodedReal::PlusInfinity,
                    ValTok::Ident(s) if s == "MINUS-INFINITY" => DecodedReal::MinusInfinity,
                    ValTok::Ident(s) if s == "NOT-A-NUMBER" => DecodedReal::NotANumber,
                    ValTok::Number(s) => {
                        if s == "-0" || s == "-0.0" {
                            DecodedReal::MinusZero
                        } else {
                            let f = s.parse::<f64>().map_err(|_| {
                                TracerError::format("ASN.1", format!("invalid REAL '{s}'"))
                            })?;
                            if f == 0.0 {
                                DecodedReal::PlusZero
                            } else {
                                DecodedReal::Base2(f)
                            }
                        }
                    }
                    other => {
                        return Err(TracerError::format(
                            "ASN.1",
                            format!("expected REAL value, got {other:?}"),
                        ));
                    }
                };
                let raw = encode_ber_real(decoded);
                Ok((
                    builder.push_octet_string(orig_tid, member_id, &raw, None),
                    None,
                ))
            }
            TypeKind::External | TypeKind::OtherString => match self.next()? {
                ValTok::HString(hex) => {
                    let bytes = parse_strict_hex(hex, true)?;
                    Ok((
                        builder.push_octet_string(orig_tid, member_id, &bytes, None),
                        None,
                    ))
                }
                other => Err(TracerError::format(
                    "ASN.1",
                    format!("expected 'HEX'H for {kind:?}, got {other:?}"),
                )),
            },
            TypeKind::ObjectIdentifier | TypeKind::RelativeOid => {
                self.expect(&ValTok::LBrace)?;
                let mut arcs = Vec::new();
                while self.peek() != Some(&ValTok::RBrace) {
                    match self.next()? {
                        ValTok::Number(n) => arcs.push(n.clone()),
                        ValTok::Ident(_) => {
                            if self.peek() == Some(&ValTok::LParen) {
                                self.next()?;
                                if let ValTok::Number(n) = self.next()? {
                                    arcs.push(n.clone());
                                }
                                self.expect(&ValTok::RParen)?;
                            }
                        }
                        other => {
                            return Err(TracerError::format(
                                "ASN.1",
                                format!("unexpected token {other:?} in OID"),
                            ));
                        }
                    }
                }
                self.expect(&ValTok::RBrace)?;
                let dotted = arcs.join(".");
                Ok((builder.push_oid(orig_tid, member_id, &dotted), None))
            }
            k if k.is_known_multiplier_string() || k == TypeKind::Utf8String => {
                match self.next()? {
                    ValTok::CString(s) => Ok((builder.push_str(orig_tid, member_id, s), None)),
                    other => Err(TracerError::format(
                        "ASN.1",
                        format!("expected quoted string for {k:?}, got {other:?}"),
                    )),
                }
            }
            TypeKind::Sequence | TypeKind::Set => {
                self.expect(&ValTok::LBrace)?;
                let seq_node = builder.begin_sequence(orig_tid, member_id);

                // Parse `{ field val, ... }` into (field_name -> token_slice).
                let mut field_slices: HashMap<&str, &'a [ValTok]> = HashMap::new();
                let mut unk_slice: Option<&'a [ValTok]> = None;

                if self.peek() != Some(&ValTok::RBrace) {
                    loop {
                        let ValTok::Ident(fname) = self.next()? else {
                            return Err(TracerError::format(
                                "ASN.1",
                                "expected component identifier in SEQUENCE/SET",
                            ));
                        };
                        let val_slice = self.capture_value_slice()?;
                        if fname == "$unknownExtensions" {
                            unk_slice = Some(val_slice);
                        } else {
                            field_slices.insert(fname.as_str(), val_slice);
                        }
                        if self.peek() == Some(&ValTok::Comma) {
                            self.next()?;
                        } else {
                            break;
                        }
                    }
                }
                self.expect(&ValTok::RBrace)?;

                let total_members = usize::from(desc.payload_count) + usize::from(desc.ext_count);
                let base = desc.payload_start as usize;
                let meta = tables.debug.as_ref();

                key_stack.push(KeyFrame {
                    member_keys: vec![None; total_members],
                    unique_key: None,
                });

                let mut decoded_by_local: Vec<Option<NodeId>> = vec![None; total_members];
                for pass in 0..2 {
                    for local_idx in 0..total_members {
                        let mid = MemberId::new((base + local_idx) as u32);
                        let member = *tables.member(mid).ok_or_else(|| {
                            TracerError::format("ASN.1", format!("invalid {mid}"))
                        })?;
                        let is_ot = MemberFlags::has(member.flags, MemberFlags::OPEN_TYPE);
                        if (pass == 0 && is_ot) || (pass == 1 && !is_ot) {
                            continue;
                        }
                        let Some(m_name) = meta.and_then(|d| d.member_name(mid)) else {
                            continue;
                        };
                        if let Some(&slice) = field_slices.get(m_name) {
                            let mut sub = ValParser {
                                toks: slice,
                                pos: 0,
                            };
                            let (cid, key_opt) = sub.parse_value(
                                tables,
                                member.type_id,
                                mid,
                                Some(local_idx),
                                builder,
                                key_stack,
                            )?;
                            if let Some(k) = key_opt {
                                if let Some(frame) = key_stack.last_mut() {
                                    frame.member_keys[local_idx] = Some(k);
                                    if MemberFlags::has(member.flags, MemberFlags::UNIQUE)
                                        && frame.unique_key.is_none()
                                    {
                                        frame.unique_key = Some(k);
                                    }
                                }
                            }
                            decoded_by_local[local_idx] = Some(cid);
                        }
                    }
                }
                key_stack.pop();

                let children: Vec<NodeId> = decoded_by_local.into_iter().flatten().collect();

                let mut unk_bm_len = 0u32;
                let mut unk_nodes = Vec::new();
                if let Some(uslice) = unk_slice {
                    let (bl, unks) = parse_asn1_unknown_exts(uslice, builder)?;
                    unk_bm_len = bl;
                    unk_nodes = unks;
                }

                builder.finish_sequence(seq_node, &children, unk_bm_len, &unk_nodes);
                Ok((seq_node, None))
            }
            TypeKind::SequenceOf | TypeKind::SetOf => {
                self.expect(&ValTok::LBrace)?;
                let list_node = builder.begin_sequence_of(orig_tid, member_id);
                let elem_tid = TypeId::new(desc.payload_start);
                let mut elems = Vec::new();
                if self.peek() != Some(&ValTok::RBrace) {
                    loop {
                        let (eid, _) = self.parse_value(
                            tables,
                            elem_tid,
                            MemberId::INVALID,
                            None,
                            builder,
                            key_stack,
                        )?;
                        elems.push(eid);
                        if self.peek() == Some(&ValTok::Comma) {
                            self.next()?;
                        } else {
                            break;
                        }
                    }
                }
                self.expect(&ValTok::RBrace)?;
                builder.finish_sequence_of(list_node, &elems);
                Ok((list_node, None))
            }
            TypeKind::Choice => {
                let ValTok::Ident(alt_name) = self.next()? else {
                    return Err(TracerError::format(
                        "ASN.1",
                        "expected CHOICE alternative identifier",
                    ));
                };
                self.expect(&ValTok::Colon)?;
                let choice_node = builder.begin_choice(orig_tid, member_id);

                if alt_name == "$ext" {
                    let (idx, raw) = parse_asn1_ext_entry(self)?;
                    let bit_len = (raw.len() * 8) as u32;
                    let unk_id = builder.push_unknown_extension(
                        TypeId::INVALID,
                        MemberId::INVALID,
                        idx,
                        &raw,
                        bit_len,
                    );
                    builder.finish_choice(choice_node, idx, true, unk_id);
                    return Ok((choice_node, None));
                }

                let meta = tables.debug.as_ref();
                let base = desc.payload_start as usize;
                let root_count = usize::from(desc.payload_count);
                let ext_count = usize::from(desc.ext_count);

                for offset in 0..(root_count + ext_count) {
                    let mid = MemberId::new((base + offset) as u32);
                    if meta.and_then(|m| m.member_name(mid)) == Some(alt_name.as_str()) {
                        let member = *tables.member(mid).ok_or_else(|| {
                            TracerError::format("ASN.1", format!("invalid {mid}"))
                        })?;
                        let is_ext = offset >= root_count;
                        let alt_index = if is_ext {
                            (offset - root_count) as u32
                        } else {
                            offset as u32
                        };
                        let (cid, _) = self.parse_value(
                            tables,
                            member.type_id,
                            mid,
                            None,
                            builder,
                            key_stack,
                        )?;
                        builder.finish_choice(choice_node, alt_index, is_ext, cid);
                        return Ok((choice_node, None));
                    }
                }

                Err(TracerError::format(
                    "ASN.1",
                    format!(
                        "unknown CHOICE alternative '{alt_name}' in {}",
                        type_name_or_id(meta, orig_tid)
                    ),
                ))
            }
            TypeKind::OpenType => {
                // Unresolved raw hex Open Type: `'RAWHEX'H`
                if let Some(ValTok::HString(hex)) = self.peek() {
                    let raw = parse_strict_hex(hex, true)?;
                    self.next()?;
                    let bit_len = (raw.len() * 8) as u32;
                    let id = builder.push_open_type(orig_tid, member_id, None, &raw, bit_len);
                    return Ok((id, None));
                }
                // Optional X.681 §14.6 `TypeName : Value` prefix (strip uppercase TypeName :)
                if let (Some(ValTok::Ident(tname)), Some(ValTok::Colon)) =
                    (self.peek(), self.peek_at(1))
                {
                    if tname.chars().next().is_some_and(|c| c.is_ascii_uppercase()) {
                        self.next()?;
                        self.next()?;
                    }
                }
                let ioc_set_id = if desc.payload_start != NO_PAYLOAD {
                    IocSetId::new(desc.payload_start)
                } else {
                    IocSetId::INVALID
                };
                let (target_tid_opt, _) = lookup_open_type_target(
                    tables,
                    ioc_set_id,
                    current_member_local_idx,
                    key_stack,
                );
                let target_tid = target_tid_opt.ok_or_else(|| {
                    TracerError::format(
                        "ASN.1",
                        "cannot resolve OPEN TYPE from enclosing key; supply 'HEX'H",
                    )
                })?;
                let ot_node = builder.begin_open_type(orig_tid, member_id);
                let (inner_id, _) = self.parse_value(
                    tables,
                    target_tid,
                    MemberId::INVALID,
                    None,
                    builder,
                    key_stack,
                )?;
                builder.finish_open_type(ot_node, Some(inner_id), &[], 0);
                Ok((ot_node, None))
            }
            TypeKind::Alias => unreachable!("resolve_alias already unwrapped Alias"),
            _ => Err(TracerError::format(
                "ASN.1",
                format!("unsupported TypeKind {kind:?}"),
            )),
        }
    }
}

fn parse_asn1_ext_entry(parser: &mut ValParser<'_>) -> Result<(u32, Vec<u8>), TracerError> {
    parser.expect(&ValTok::LBrace)?;
    let mut idx_opt = None;
    let mut raw_opt = None;
    while parser.peek() != Some(&ValTok::RBrace) {
        let ValTok::Ident(k) = parser.next()? else {
            return Err(TracerError::format("ASN.1", "expected field name in ext entry"));
        };
        match k.as_str() {
            "index" => {
                let ValTok::Number(n) = parser.next()? else {
                    return Err(TracerError::format("ASN.1", "expected integer for index"));
                };
                idx_opt = Some(n.parse::<u32>().map_err(|_| {
                    TracerError::format("ASN.1", format!("invalid index '{n}'"))
                })?);
            }
            "rawHex" => {
                let ValTok::HString(h) = parser.next()? else {
                    return Err(TracerError::format("ASN.1", "expected 'HEX'H for rawHex"));
                };
                raw_opt = Some(parse_strict_hex(h, true)?);
            }
            other => {
                return Err(TracerError::format(
                    "ASN.1",
                    format!("unexpected field '{other}' in ext entry"),
                ));
            }
        }
        if parser.peek() == Some(&ValTok::Comma) {
            parser.next()?;
        }
    }
    parser.expect(&ValTok::RBrace)?;
    Ok((
        idx_opt.ok_or_else(|| TracerError::format("ASN.1", "ext entry missing index"))?,
        raw_opt.ok_or_else(|| TracerError::format("ASN.1", "ext entry missing rawHex"))?,
    ))
}

fn parse_asn1_unknown_exts(
    slice: &[ValTok],
    builder: &mut ValueBuilder,
) -> Result<(u32, Vec<NodeId>), TracerError> {
    let mut p = ValParser {
        toks: slice,
        pos: 0,
    };
    p.expect(&ValTok::LBrace)?;
    let mut bm_len = 0u32;
    let mut nodes = Vec::new();
    while p.peek() != Some(&ValTok::RBrace) {
        let ValTok::Ident(k) = p.next()? else {
            return Err(TracerError::format(
                "ASN.1",
                "expected field in $unknownExtensions",
            ));
        };
        match k.as_str() {
            "bitmapLen" => {
                let ValTok::Number(n) = p.next()? else {
                    return Err(TracerError::format("ASN.1", "expected integer for bitmapLen"));
                };
                bm_len = n.parse::<u32>().map_err(|_| {
                    TracerError::format("ASN.1", format!("invalid bitmapLen '{n}'"))
                })?;
            }
            "entries" => {
                p.expect(&ValTok::LBrace)?;
                while p.peek() != Some(&ValTok::RBrace) {
                    let (idx, raw) = parse_asn1_ext_entry(&mut p)?;
                    let bit_len = (raw.len() * 8) as u32;
                    nodes.push(builder.push_unknown_extension(
                        TypeId::INVALID,
                        MemberId::INVALID,
                        idx,
                        &raw,
                        bit_len,
                    ));
                    if p.peek() == Some(&ValTok::Comma) {
                        p.next()?;
                    }
                }
                p.expect(&ValTok::RBrace)?;
            }
            other => {
                return Err(TracerError::format(
                    "ASN.1",
                    format!("unexpected field '{other}' in $unknownExtensions"),
                ));
            }
        }
        if p.peek() == Some(&ValTok::Comma) {
            p.next()?;
        }
    }
    p.expect(&ValTok::RBrace)?;
    Ok((bm_len, nodes))
}
