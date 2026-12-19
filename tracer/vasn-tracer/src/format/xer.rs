//! ITU-T X.693 BASIC-XER XML serializer and recursive-descent parser (`docs/spec-wiki/x693-xer.md`).

use std::collections::HashMap;

use vasn_ir::{IocSetId, IrTables, MemberFlags, MemberId, NO_PAYLOAD, TypeId, TypeKind};
use vasn_value::{DecodeErrorView, NodeId, NodeView, ValueBuilder, ValueKind, ValueTree};

use crate::bits::{
    DecodedReal, ParsedInt, bigint_be_to_decimal, bits_to_bin_string, bytes_to_upper_hex,
    decode_ber_real, encode_ber_real, parse_bin_string, parse_decimal_int, parse_strict_hex,
};
use crate::common::{
    KeyFrame, builtin_type_tag_name, collect_ext_slots, find_enum_by_name, lookup_enum_by_wire,
    lookup_open_type_target, resolve_alias, type_name_or_id,
};
use crate::error::TracerError;

/// Serializes a [`ValueTree`] into pretty-printed ITU-T X.693 BASIC-XER XML.
pub fn to_xer_xml(tables: &IrTables<'_>, tree: &ValueTree) -> Result<String, TracerError> {
    let root = tree
        .root()
        .ok_or_else(|| TracerError::format("XER", "cannot serialize empty ValueTree"))?;
    let meta = tables.debug.as_ref();
    let root_tag = meta
        .and_then(|m| m.type_name(root.type_id()))
        .map(sanitize_xml_tag)
        .unwrap_or_else(|| {
            let tid = resolve_alias(tables, root.type_id()).unwrap_or(root.type_id());
            tables
                .aper_type(tid)
                .and_then(|d| d.type_kind())
                .map_or("PDU", builtin_type_tag_name)
                .to_owned()
        });
    let mut out = String::new();
    write_xer_element(tables, root, &root_tag, 0, &mut out)?;
    Ok(out)
}

fn sanitize_xml_tag(name: &str) -> String {
    // Strip any module qualifier or synthetic parameterization suffixes so tag is valid XML Name.
    let base = name.rsplit('.').next().unwrap_or(name);
    let clean: String = base
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .collect();
    if clean.is_empty() {
        "Value".to_owned()
    } else {
        clean
    }
}

fn push_indent(out: &mut String, depth: usize) {
    for _ in 0..depth {
        out.push_str("  ");
    }
}

fn escape_xml_text(s: &str, out: &mut String) {
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            _ => out.push(ch),
        }
    }
}

fn write_xer_decode_error_tag(err: DecodeErrorView<'_>, out: &mut String) {
    if err.raw_bytes.is_empty() {
        out.push_str(&format!(
            "<DECODE-ERROR diagIndex=\"{}\" bitLen=\"{}\"/>",
            err.diag_index, err.bit_len
        ));
    } else {
        out.push_str(&format!(
            "<DECODE-ERROR diagIndex=\"{}\" bitLen=\"{}\" rawHex=\"{}\"/>",
            err.diag_index,
            err.bit_len,
            bytes_to_upper_hex(err.raw_bytes)
        ));
    }
}

fn write_xer_decode_error(
    err: DecodeErrorView<'_>,
    tag: &str,
    depth: usize,
    out: &mut String,
) {
    push_indent(out, depth);
    out.push_str(&format!("<{tag}>"));
    write_xer_decode_error_tag(err, out);
    out.push_str(&format!("</{tag}>\n"));
}

fn write_xer_element(
    tables: &IrTables<'_>,
    node: NodeView<'_>,
    tag: &str,
    depth: usize,
    out: &mut String,
) -> Result<(), TracerError> {
    if let Some(err) = node.as_decode_error() {
        write_xer_decode_error(err, tag, depth, out);
        return Ok(());
    }

    let tid = resolve_alias(tables, node.type_id())?;
    let desc = tables
        .aper_type(tid)
        .ok_or_else(|| TracerError::format("XER", format!("invalid TypeId {tid}")))?;
    let kind = desc
        .type_kind()
        .ok_or_else(|| TracerError::format("XER", format!("invalid TypeKind {}", desc.kind)))?;

    match node.kind() {
        ValueKind::Bool(b) => {
            push_indent(out, depth);
            let inner = if *b { "<true/>" } else { "<false/>" };
            out.push_str(&format!("<{tag}>{inner}</{tag}>\n"));
        }
        ValueKind::Null => {
            push_indent(out, depth);
            out.push_str(&format!("<{tag}/>\n"));
        }
        ValueKind::Int(v) => {
            push_indent(out, depth);
            out.push_str(&format!("<{tag}>{v}</{tag}>\n"));
        }
        ValueKind::BigInt(_) => {
            let dec = bigint_be_to_decimal(node.as_big_int_bytes().unwrap_or(&[]));
            push_indent(out, depth);
            out.push_str(&format!("<{tag}>{dec}</{tag}>\n"));
        }
        ValueKind::Enum {
            wire_index,
            is_extension,
            ..
        } => {
            push_indent(out, depth);
            if let Some((_, _, Some(name))) =
                lookup_enum_by_wire(tables, desc, *wire_index, *is_extension)
            {
                out.push_str(&format!("<{tag}><{name}/></{tag}>\n"));
            } else {
                out.push_str(&format!(
                    "<{tag}><vasn-ext index=\"{wire_index}\"/></{tag}>\n"
                ));
            }
        }
        ValueKind::BitString { .. } => {
            if let Some(inner) = node.containing() {
                push_indent(out, depth);
                out.push_str(&format!("<{tag}>\n"));
                let inner_tag = element_type_tag(tables, inner.type_id());
                write_xer_element(tables, inner, &inner_tag, depth + 1, out)?;
                push_indent(out, depth);
                out.push_str(&format!("</{tag}>\n"));
            } else {
                let (bytes, bit_len) = node.as_bits().unwrap_or((&[], 0));
                push_indent(out, depth);
                if bit_len == 0 {
                    out.push_str(&format!("<{tag}/>\n"));
                } else {
                    let bin = bits_to_bin_string(bytes, bit_len);
                    out.push_str(&format!("<{tag}>{bin}</{tag}>\n"));
                }
            }
        }
        ValueKind::OctetString { .. } => {
            if kind == TypeKind::Real {
                let raw = node.as_bytes().unwrap_or(&[]);
                push_indent(out, depth);
                match decode_ber_real(raw)? {
                    DecodedReal::PlusZero => out.push_str(&format!("<{tag}>0</{tag}>\n")),
                    DecodedReal::MinusZero => out.push_str(&format!("<{tag}>-0</{tag}>\n")),
                    DecodedReal::PlusInfinity => {
                        out.push_str(&format!("<{tag}><PLUS-INFINITY/></{tag}>\n"))
                    }
                    DecodedReal::MinusInfinity => {
                        out.push_str(&format!("<{tag}><MINUS-INFINITY/></{tag}>\n"))
                    }
                    DecodedReal::NotANumber => {
                        out.push_str(&format!("<{tag}><NOT-A-NUMBER/></{tag}>\n"))
                    }
                    DecodedReal::Base2(v) | DecodedReal::Base10(v) => {
                        out.push_str(&format!("<{tag}>{v}</{tag}>\n"))
                    }
                }
                return Ok(());
            }
            if let Some(inner) = node.containing() {
                push_indent(out, depth);
                out.push_str(&format!("<{tag}>\n"));
                let inner_tag = element_type_tag(tables, inner.type_id());
                write_xer_element(tables, inner, &inner_tag, depth + 1, out)?;
                push_indent(out, depth);
                out.push_str(&format!("</{tag}>\n"));
            } else {
                let bytes = node.as_bytes().unwrap_or(&[]);
                push_indent(out, depth);
                if bytes.is_empty() {
                    out.push_str(&format!("<{tag}/>\n"));
                } else {
                    let hex = bytes_to_upper_hex(bytes);
                    out.push_str(&format!("<{tag}>{hex}</{tag}>\n"));
                }
            }
        }
        ValueKind::CharString(_) => {
            let s = node.as_str().unwrap_or("");
            push_indent(out, depth);
            if s.is_empty() {
                out.push_str(&format!("<{tag}/>\n"));
            } else {
                out.push_str(&format!("<{tag}>"));
                escape_xml_text(s, out);
                out.push_str(&format!("</{tag}>\n"));
            }
        }
        ValueKind::Oid(_) => {
            let s = node.as_oid().unwrap_or("");
            push_indent(out, depth);
            out.push_str(&format!("<{tag}>{s}</{tag}>\n"));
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
                push_indent(out, depth);
                out.push_str(&format!("<{tag}/>\n"));
            } else {
                push_indent(out, depth);
                out.push_str(&format!("<{tag}>\n"));
                for child in node.children() {
                    if !child.member_id().is_valid() {
                        if let Some(err) = child.as_decode_error() {
                            push_indent(out, depth + 1);
                            write_xer_decode_error_tag(err, out);
                            out.push('\n');
                            continue;
                        }
                    }
                    let cname = meta
                        .and_then(|m| child.member_name(m))
                        .map(str::to_owned)
                        .unwrap_or_else(|| format!("field_{}", child.member_id().as_u32()));
                    write_xer_element(tables, child, &cname, depth + 1, out)?;
                }
                if emit_unk {
                    push_indent(out, depth + 1);
                    out.push_str(&format!(
                        "<vasn-unknown-extensions bitmapLen=\"{unknown_ext_bitmap_len}\">\n"
                    ));
                    for u_node in unk_nodes {
                        if let Some(u) = u_node.as_unknown_extension() {
                            push_indent(out, depth + 2);
                            out.push_str(&format!(
                                "<ext index=\"{}\">{}</ext>\n",
                                u.ext_index,
                                bytes_to_upper_hex(u.raw_bytes)
                            ));
                        }
                    }
                    push_indent(out, depth + 1);
                    out.push_str("</vasn-unknown-extensions>\n");
                }
                push_indent(out, depth);
                out.push_str(&format!("</{tag}>\n"));
            }
        }
        ValueKind::SequenceOf(_) => {
            if node.child_count() == 0 {
                push_indent(out, depth);
                out.push_str(&format!("<{tag}/>\n"));
            } else {
                push_indent(out, depth);
                out.push_str(&format!("<{tag}>\n"));
                let elem_tid = TypeId::new(desc.payload_start);
                let resolved_elem = resolve_alias(tables, elem_tid)?;
                let elem_desc = tables.aper_type(resolved_elem);
                let elem_kind = elem_desc.and_then(|d| d.type_kind());
                let elem_tag = element_type_tag(tables, elem_tid);

                for elem in node.children() {
                    // X.693 §8.3.5 & §8.3.7: XMLValueList for unnamed BOOLEAN/ENUMERATED items.
                    if elem_kind == Some(TypeKind::Boolean) {
                        if let Some(b) = elem.as_bool() {
                            push_indent(out, depth + 1);
                            out.push_str(if b { "<true/>\n" } else { "<false/>\n" });
                            continue;
                        }
                    } else if elem_kind == Some(TypeKind::Enumerated) {
                        if let Some(ev) = elem.as_enum() {
                            if let Some(ed) = elem_desc {
                                push_indent(out, depth + 1);
                                if let Some((_, _, Some(name))) =
                                    lookup_enum_by_wire(tables, ed, ev.wire_index, ev.is_extension)
                                {
                                    out.push_str(&format!("<{name}/>\n"));
                                } else {
                                    out.push_str(&format!(
                                        "<vasn-ext index=\"{}\"/>\n",
                                        ev.wire_index
                                    ));
                                }
                                continue;
                            }
                        }
                    }
                    write_xer_element(tables, elem, &elem_tag, depth + 1, out)?;
                }
                push_indent(out, depth);
                out.push_str(&format!("</{tag}>\n"));
            }
        }
        ValueKind::Choice { .. } => {
            let ch = node
                .as_choice()
                .ok_or_else(|| TracerError::format("XER", "malformed Choice node"))?;
            push_indent(out, depth);
            out.push_str(&format!("<{tag}>\n"));
            if let Some(unk) = ch.child.as_unknown_extension() {
                push_indent(out, depth + 1);
                out.push_str(&format!(
                    "<vasn-ext index=\"{}\">{}</vasn-ext>\n",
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
                write_xer_element(tables, ch.child, &alt_name, depth + 1, out)?;
            }
            push_indent(out, depth);
            out.push_str(&format!("</{tag}>\n"));
        }
        ValueKind::OpenType { .. } => {
            let ot = node
                .as_open_type()
                .ok_or_else(|| TracerError::format("XER", "malformed OpenType node"))?;
            if let Some(resolved) = ot.resolved {
                push_indent(out, depth);
                out.push_str(&format!("<{tag}>\n"));
                let inner_tag = element_type_tag(tables, resolved.type_id());
                write_xer_element(tables, resolved, &inner_tag, depth + 1, out)?;
                push_indent(out, depth);
                out.push_str(&format!("</{tag}>\n"));
            } else {
                // X.693 §8.5 Note: raw hex fallback for unresolved Open Types.
                push_indent(out, depth);
                out.push_str(&format!(
                    "<{tag}>{}</{tag}>\n",
                    bytes_to_upper_hex(ot.raw_bytes)
                ));
            }
        }
        ValueKind::UnknownExtension { .. } => {
            let u = node
                .as_unknown_extension()
                .ok_or_else(|| TracerError::format("XER", "malformed UnknownExtension"))?;
            push_indent(out, depth);
            out.push_str(&format!(
                "<{tag} index=\"{}\">{}</{tag}>\n",
                u.ext_index,
                bytes_to_upper_hex(u.raw_bytes)
            ));
        }
        ValueKind::DecodeError { .. } => {
            let err = node
                .as_decode_error()
                .ok_or_else(|| TracerError::format("XER", "malformed DecodeError"))?;
            write_xer_decode_error(err, tag, depth, out);
        }
    }
    Ok(())
}

fn element_type_tag(tables: &IrTables<'_>, tid: TypeId) -> String {
    if let Some(name) = tables.debug.as_ref().and_then(|m| m.type_name(tid)) {
        // Prefer real ASN.1 typereference names (starting uppercase) over synthetic lowercase field labels.
        let clean = sanitize_xml_tag(name);
        if clean.chars().next().is_some_and(|c| c.is_ascii_uppercase()) {
            return clean;
        }
    }
    let resolved = resolve_alias(tables, tid).unwrap_or(tid);
    tables
        .aper_type(resolved)
        .and_then(|d| d.type_kind())
        .map_or("Item", builtin_type_tag_name)
        .to_owned()
}

// ============================================================================
// Lightweight self-contained XML parser & schema-guided XER -> ValueTree builder
// ============================================================================

#[derive(Clone, Debug)]
struct XmlElement {
    name: String,
    attrs: HashMap<String, String>,
    children: Vec<XmlElement>,
    text: String,
}

struct XmlParser<'a> {
    src: &'a [u8],
    pos: usize,
}

impl<'a> XmlParser<'a> {
    fn new(input: &'a str) -> Self {
        Self {
            src: input.as_bytes(),
            pos: 0,
        }
    }

    fn skip_ws_and_misc(&mut self) -> Result<(), TracerError> {
        loop {
            while self.pos < self.src.len() && self.src[self.pos].is_ascii_whitespace() {
                self.pos += 1;
            }
            if self.starts_with(b"<?") {
                if let Some(end) = self.find_bytes(b"?>") {
                    self.pos = end + 2;
                    continue;
                }
                return Err(TracerError::format("XER", "unterminated XML processing instruction"));
            }
            if self.starts_with(b"<!--") {
                if let Some(end) = self.find_bytes(b"-->") {
                    self.pos = end + 3;
                    continue;
                }
                return Err(TracerError::format("XER", "unterminated XML comment"));
            }
            break;
        }
        Ok(())
    }

    fn starts_with(&self, needle: &[u8]) -> bool {
        self.src[self.pos..].starts_with(needle)
    }

    fn find_bytes(&self, needle: &[u8]) -> Option<usize> {
        self.src[self.pos..]
            .windows(needle.len())
            .position(|w| w == needle)
            .map(|rel| self.pos + rel)
    }

    fn parse_name(&mut self) -> Result<String, TracerError> {
        let start = self.pos;
        while self.pos < self.src.len() {
            let b = self.src[self.pos];
            if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b':') {
                self.pos += 1;
            } else {
                break;
            }
        }
        if self.pos == start {
            return Err(TracerError::format(
                "XER",
                format!("expected XML tag name at byte {}", self.pos),
            ));
        }
        Ok(String::from_utf8_lossy(&self.src[start..self.pos]).into_owned())
    }

    fn parse_element(&mut self) -> Result<XmlElement, TracerError> {
        self.skip_ws_and_misc()?;
        if !self.starts_with(b"<") || self.starts_with(b"</") {
            return Err(TracerError::format(
                "XER",
                format!("expected '<' opening tag at byte {}", self.pos),
            ));
        }
        self.pos += 1; // '<'
        let name = self.parse_name()?;
        let mut attrs = HashMap::new();

        loop {
            while self.pos < self.src.len() && self.src[self.pos].is_ascii_whitespace() {
                self.pos += 1;
            }
            if self.starts_with(b"/>") {
                self.pos += 2;
                return Ok(XmlElement {
                    name,
                    attrs,
                    children: Vec::new(),
                    text: String::new(),
                });
            }
            if self.starts_with(b">") {
                self.pos += 1;
                break;
            }
            let attr_name = self.parse_name()?;
            while self.pos < self.src.len() && self.src[self.pos].is_ascii_whitespace() {
                self.pos += 1;
            }
            if !self.starts_with(b"=") {
                return Err(TracerError::format(
                    "XER",
                    format!("expected '=' after attribute '{attr_name}'"),
                ));
            }
            self.pos += 1;
            while self.pos < self.src.len() && self.src[self.pos].is_ascii_whitespace() {
                self.pos += 1;
            }
            if self.pos >= self.src.len()
                || (self.src[self.pos] != b'"' && self.src[self.pos] != b'\'')
            {
                return Err(TracerError::format(
                    "XER",
                    format!("expected quoted value for attribute '{attr_name}'"),
                ));
            }
            let quote = self.src[self.pos];
            self.pos += 1;
            let val_start = self.pos;
            while self.pos < self.src.len() && self.src[self.pos] != quote {
                self.pos += 1;
            }
            if self.pos >= self.src.len() {
                return Err(TracerError::format("XER", "unterminated attribute string"));
            }
            let raw_val = std::str::from_utf8(&self.src[val_start..self.pos])
                .map_err(|_| TracerError::format("XER", "invalid UTF-8 in attribute"))?;
            attrs.insert(attr_name, unescape_xml(raw_val)?);
            self.pos += 1;
        }

        let mut children = Vec::new();
        let mut text = String::new();
        loop {
            if self.pos >= self.src.len() {
                return Err(TracerError::format(
                    "XER",
                    format!("unterminated XML element <{name}>"),
                ));
            }
            if self.starts_with(b"</") {
                self.pos += 2;
                let close_name = self.parse_name()?;
                while self.pos < self.src.len() && self.src[self.pos].is_ascii_whitespace() {
                    self.pos += 1;
                }
                if !self.starts_with(b">") {
                    return Err(TracerError::format(
                        "XER",
                        format!("expected '>' closing </{close_name}>"),
                    ));
                }
                self.pos += 1;
                if close_name != name {
                    return Err(TracerError::format(
                        "XER",
                        format!("mismatched closing tag </{close_name}> for <{name}>"),
                    ));
                }
                break;
            }
            if self.starts_with(b"<!--") {
                if let Some(end) = self.find_bytes(b"-->") {
                    self.pos = end + 3;
                    continue;
                }
                return Err(TracerError::format("XER", "unterminated XML comment"));
            }
            if self.starts_with(b"<") {
                children.push(self.parse_element()?);
            } else {
                let text_start = self.pos;
                while self.pos < self.src.len() && self.src[self.pos] != b'<' {
                    self.pos += 1;
                }
                let raw_text = std::str::from_utf8(&self.src[text_start..self.pos])
                    .map_err(|_| TracerError::format("XER", "invalid UTF-8 in text content"))?;
                text.push_str(&unescape_xml(raw_text)?);
            }
        }

        Ok(XmlElement {
            name,
            attrs,
            children,
            text,
        })
    }
}

fn unescape_xml(s: &str) -> Result<String, TracerError> {
    if !s.contains('&') {
        return Ok(s.to_owned());
    }
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        rest = &rest[amp + 1..];
        let Some(semi) = rest.find(';') else {
            return Err(TracerError::format("XER", "unterminated XML entity reference"));
        };
        let entity = &rest[..semi];
        rest = &rest[semi + 1..];
        match entity {
            "amp" => out.push('&'),
            "lt" => out.push('<'),
            "gt" => out.push('>'),
            "quot" => out.push('"'),
            "apos" => out.push('\''),
            num if num.starts_with("#x") || num.starts_with("#X") => {
                let cp = u32::from_str_radix(&num[2..], 16).map_err(|_| {
                    TracerError::format("XER", format!("invalid hex XML char ref '&{num};'"))
                })?;
                let ch = char::from_u32(cp).ok_or_else(|| {
                    TracerError::format("XER", format!("invalid Unicode char ref U+{cp:04X}"))
                })?;
                out.push(ch);
            }
            num if num.starts_with('#') => {
                let cp = num[1..].parse::<u32>().map_err(|_| {
                    TracerError::format("XER", format!("invalid dec XML char ref '&{num};'"))
                })?;
                let ch = char::from_u32(cp).ok_or_else(|| {
                    TracerError::format("XER", format!("invalid Unicode char ref U+{cp:04X}"))
                })?;
                out.push(ch);
            }
            other => {
                return Err(TracerError::format(
                    "XER",
                    format!("unknown XML entity '&{other};'"),
                ));
            }
        }
    }
    out.push_str(rest);
    Ok(out)
}

/// Parses an ITU-T X.693 BASIC-XER XML document into a [`ValueTree`].
pub fn from_xer_xml(
    tables: &IrTables<'_>,
    root_type: TypeId,
    xml_str: &str,
) -> Result<ValueTree, TracerError> {
    let mut parser = XmlParser::new(xml_str);
    let root_elem = parser.parse_element()?;
    let mut builder = ValueBuilder::new();
    let mut key_stack = Vec::new();
    let (root_id, _) = xml_to_node(
        tables,
        root_type,
        MemberId::INVALID,
        None,
        &root_elem,
        &mut builder,
        &mut key_stack,
    )?;
    Ok(builder.build(Some(root_id), 0)?)
}

#[allow(clippy::too_many_arguments)]
fn xml_to_node(
    tables: &IrTables<'_>,
    orig_tid: TypeId,
    member_id: MemberId,
    current_member_local_idx: Option<usize>,
    elem: &XmlElement,
    builder: &mut ValueBuilder,
    key_stack: &mut Vec<KeyFrame>,
) -> Result<(NodeId, Option<i64>), TracerError> {
    let tid = resolve_alias(tables, orig_tid)?;
    let desc = *tables
        .aper_type(tid)
        .ok_or_else(|| TracerError::format("XER", format!("invalid TypeId {tid}")))?;
    let kind = desc
        .type_kind()
        .ok_or_else(|| TracerError::format("XER", format!("invalid TypeKind {}", desc.kind)))?;

    match kind {
        TypeKind::Boolean => {
            if let Some(child) = elem.children.first() {
                match child.name.as_str() {
                    "true" => Ok((builder.push_bool(orig_tid, member_id, true), None)),
                    "false" => Ok((builder.push_bool(orig_tid, member_id, false), None)),
                    other => Err(TracerError::format(
                        "XER",
                        format!("expected <true/> or <false/> for BOOLEAN, got <{other}/>"),
                    )),
                }
            } else {
                match elem.text.trim() {
                    "true" | "TRUE" => Ok((builder.push_bool(orig_tid, member_id, true), None)),
                    "false" | "FALSE" => Ok((builder.push_bool(orig_tid, member_id, false), None)),
                    other => Err(TracerError::format(
                        "XER",
                        format!("expected <true/> or <false/> for BOOLEAN, got '{other}'"),
                    )),
                }
            }
        }
        TypeKind::Null => Ok((builder.push_null(orig_tid, member_id), None)),
        TypeKind::Integer => match parse_decimal_int(&elem.text)? {
            ParsedInt::I128(v) => Ok((
                builder.push_int(orig_tid, member_id, v),
                i64::try_from(v).ok(),
            )),
            ParsedInt::Big(bytes) => Ok((builder.push_big_int(orig_tid, member_id, &bytes), None)),
        },
        TypeKind::Enumerated => {
            if let Some(child) = elem.children.first() {
                parse_xer_enum_tag(tables, orig_tid, &desc, member_id, child, builder)
            } else {
                let trimmed = elem.text.trim();
                let entry = find_enum_by_name(tables, &desc, trimmed).ok_or_else(|| {
                    TracerError::format("XER", format!("unknown ENUMERATED '{trimmed}'"))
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
        }
        TypeKind::BitString => {
            if let Some(inner_elem) = elem.children.first() {
                if desc.payload_start == NO_PAYLOAD {
                    return Err(TracerError::format(
                        "XER",
                        "nested XML element inside BIT STRING without CONTAINING constraint",
                    ));
                }
                let inner_tid = TypeId::new(desc.payload_start);
                let mut inner_keys = Vec::new();
                let (inner_id, _) = xml_to_node(
                    tables,
                    inner_tid,
                    MemberId::INVALID,
                    None,
                    inner_elem,
                    builder,
                    &mut inner_keys,
                )?;
                Ok((
                    builder.push_bit_string(orig_tid, member_id, &[], 0, Some(inner_id)),
                    None,
                ))
            } else {
                let (bytes, bit_len) = parse_bin_string(&elem.text, true)?;
                Ok((
                    builder.push_bit_string(orig_tid, member_id, &bytes, bit_len, None),
                    None,
                ))
            }
        }
        TypeKind::OctetString => {
            if let Some(inner_elem) = elem.children.first() {
                if desc.payload_start == NO_PAYLOAD {
                    return Err(TracerError::format(
                        "XER",
                        "nested XML element inside OCTET STRING without CONTAINING constraint",
                    ));
                }
                let inner_tid = TypeId::new(desc.payload_start);
                let mut inner_keys = Vec::new();
                let (inner_id, _) = xml_to_node(
                    tables,
                    inner_tid,
                    MemberId::INVALID,
                    None,
                    inner_elem,
                    builder,
                    &mut inner_keys,
                )?;
                Ok((
                    builder.push_octet_string(orig_tid, member_id, &[], Some(inner_id)),
                    None,
                ))
            } else {
                let bytes = parse_strict_hex(&elem.text, true)?;
                Ok((
                    builder.push_octet_string(orig_tid, member_id, &bytes, None),
                    None,
                ))
            }
        }
        TypeKind::Real => {
            let decoded = if let Some(child) = elem.children.first() {
                match child.name.as_str() {
                    "PLUS-INFINITY" => DecodedReal::PlusInfinity,
                    "MINUS-INFINITY" => DecodedReal::MinusInfinity,
                    "NOT-A-NUMBER" => DecodedReal::NotANumber,
                    other => {
                        return Err(TracerError::format(
                            "XER",
                            format!("unknown REAL element <{other}/>"),
                        ));
                    }
                }
            } else {
                let t = elem.text.trim();
                if t == "-0" || t == "-0.0" {
                    DecodedReal::MinusZero
                } else {
                    let f = t.parse::<f64>().map_err(|_| {
                        TracerError::format("XER", format!("invalid REAL text '{t}'"))
                    })?;
                    if f == 0.0 {
                        DecodedReal::PlusZero
                    } else {
                        DecodedReal::Base2(f)
                    }
                }
            };
            let raw = encode_ber_real(decoded);
            Ok((builder.push_octet_string(orig_tid, member_id, &raw, None), None))
        }
        TypeKind::External | TypeKind::OtherString => {
            let bytes = parse_strict_hex(&elem.text, true)?;
            Ok((builder.push_octet_string(orig_tid, member_id, &bytes, None), None))
        }
        TypeKind::ObjectIdentifier | TypeKind::RelativeOid => {
            Ok((builder.push_oid(orig_tid, member_id, elem.text.trim()), None))
        }
        k if k.is_known_multiplier_string() || k == TypeKind::Utf8String => {
            Ok((builder.push_str(orig_tid, member_id, &elem.text), None))
        }
        TypeKind::Sequence | TypeKind::Set => {
            let seq_node = builder.begin_sequence(orig_tid, member_id);
            let total_members = usize::from(desc.payload_count) + usize::from(desc.ext_count);
            let base = desc.payload_start as usize;
            let meta = tables.debug.as_ref();

            let mut by_name: HashMap<&str, &XmlElement> = HashMap::new();
            let mut unk_elem: Option<&XmlElement> = None;
            for child in &elem.children {
                if child.name == "vasn-unknown-extensions" {
                    unk_elem = Some(child);
                } else {
                    by_name.insert(child.name.as_str(), child);
                }
            }

            key_stack.push(KeyFrame {
                member_keys: vec![None; total_members],
                unique_key: None,
            });

            let mut decoded_by_local: Vec<Option<NodeId>> = vec![None; total_members];
            for pass in 0..2 {
                for local_idx in 0..total_members {
                    let mid = MemberId::new((base + local_idx) as u32);
                    let member = *tables
                        .member(mid)
                        .ok_or_else(|| TracerError::format("XER", format!("invalid {mid}")))?;
                    let is_ot = MemberFlags::has(member.flags, MemberFlags::OPEN_TYPE);
                    if (pass == 0 && is_ot) || (pass == 1 && !is_ot) {
                        continue;
                    }
                    let Some(m_name) = meta.and_then(|d| d.member_name(mid)) else {
                        continue;
                    };
                    if let Some(&child_xml) = by_name.get(m_name) {
                        let (cid, key_opt) = xml_to_node(
                            tables,
                            member.type_id,
                            mid,
                            Some(local_idx),
                            child_xml,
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
            if let Some(ue) = unk_elem {
                if let Some(bl) = ue.attrs.get("bitmapLen") {
                    unk_bm_len = bl.parse::<u32>().map_err(|_| {
                        TracerError::format("XER", format!("invalid bitmapLen '{bl}'"))
                    })?;
                }
                for entry in &ue.children {
                    let idx_s = entry.attrs.get("index").ok_or_else(|| {
                        TracerError::format("XER", "unknown extension <ext> missing index attr")
                    })?;
                    let idx = idx_s.parse::<u32>().map_err(|_| {
                        TracerError::format("XER", format!("invalid ext index '{idx_s}'"))
                    })?;
                    let raw = parse_strict_hex(&entry.text, true)?;
                    let bit_len = (raw.len() * 8) as u32;
                    unk_nodes.push(builder.push_unknown_extension(
                        TypeId::INVALID,
                        MemberId::INVALID,
                        idx,
                        &raw,
                        bit_len,
                    ));
                }
            }

            builder.finish_sequence(seq_node, &children, unk_bm_len, &unk_nodes);
            Ok((seq_node, None))
        }
        TypeKind::SequenceOf | TypeKind::SetOf => {
            let list_node = builder.begin_sequence_of(orig_tid, member_id);
            let elem_tid = TypeId::new(desc.payload_start);
            let resolved_elem = resolve_alias(tables, elem_tid)?;
            let elem_desc = *tables
                .aper_type(resolved_elem)
                .ok_or_else(|| TracerError::format("XER", format!("invalid {resolved_elem}")))?;
            let elem_kind = elem_desc.type_kind();

            let mut elems = Vec::with_capacity(elem.children.len());
            for child in &elem.children {
                if elem_kind == Some(TypeKind::Boolean)
                    && (child.name == "true" || child.name == "false")
                    && child.children.is_empty()
                {
                    elems.push(builder.push_bool(
                        elem_tid,
                        MemberId::INVALID,
                        child.name == "true",
                    ));
                    continue;
                }
                if elem_kind == Some(TypeKind::Enumerated) && child.children.is_empty() && child.text.trim().is_empty() {
                    let (eid, _) = parse_xer_enum_tag(
                        tables,
                        elem_tid,
                        &elem_desc,
                        MemberId::INVALID,
                        child,
                        builder,
                    )?;
                    elems.push(eid);
                    continue;
                }
                let (eid, _) = xml_to_node(
                    tables,
                    elem_tid,
                    MemberId::INVALID,
                    None,
                    child,
                    builder,
                    key_stack,
                )?;
                elems.push(eid);
            }
            builder.finish_sequence_of(list_node, &elems);
            Ok((list_node, None))
        }
        TypeKind::Choice => {
            if elem.children.len() != 1 {
                return Err(TracerError::format(
                    "XER",
                    format!(
                        "CHOICE <{}> must have exactly 1 child element, got {}",
                        elem.name,
                        elem.children.len()
                    ),
                ));
            }
            let alt_elem = &elem.children[0];
            let choice_node = builder.begin_choice(orig_tid, member_id);

            if alt_elem.name == "vasn-ext" {
                let idx = alt_elem
                    .attrs
                    .get("index")
                    .and_then(|s| s.parse::<u32>().ok())
                    .ok_or_else(|| {
                        TracerError::format("XER", "CHOICE <vasn-ext> missing integer index attr")
                    })?;
                let raw = parse_strict_hex(&alt_elem.text, true)?;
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
                if meta.and_then(|m| m.member_name(mid)) == Some(alt_elem.name.as_str()) {
                    let member = *tables
                        .member(mid)
                        .ok_or_else(|| TracerError::format("XER", format!("invalid {mid}")))?;
                    let is_ext = offset >= root_count;
                    let alt_index = if is_ext {
                        (offset - root_count) as u32
                    } else {
                        offset as u32
                    };
                    let (cid, _) = xml_to_node(
                        tables,
                        member.type_id,
                        mid,
                        None,
                        alt_elem,
                        builder,
                        key_stack,
                    )?;
                    builder.finish_choice(choice_node, alt_index, is_ext, cid);
                    return Ok((choice_node, None));
                }
            }

            Err(TracerError::format(
                "XER",
                format!(
                    "unknown CHOICE alternative <{}> in {}",
                    alt_elem.name,
                    type_name_or_id(meta, orig_tid)
                ),
            ))
        }
        TypeKind::OpenType => {
            if elem.children.is_empty() && !elem.text.trim().is_empty() {
                let raw = parse_strict_hex(&elem.text, true)?;
                let bit_len = (raw.len() * 8) as u32;
                let id = builder.push_open_type(orig_tid, member_id, None, &raw, bit_len);
                return Ok((id, None));
            }
            let inner_elem = elem.children.first().ok_or_else(|| {
                TracerError::format("XER", "empty OPEN TYPE element")
            })?;
            let ioc_set_id = if desc.payload_start != NO_PAYLOAD {
                IocSetId::new(desc.payload_start)
            } else {
                IocSetId::INVALID
            };
            let (target_tid_opt, _) =
                lookup_open_type_target(tables, ioc_set_id, current_member_local_idx, key_stack);
            let target_tid = target_tid_opt.ok_or_else(|| {
                TracerError::format(
                    "XER",
                    format!(
                        "cannot resolve OPEN TYPE <{}> from enclosing key",
                        inner_elem.name
                    ),
                )
            })?;
            let ot_node = builder.begin_open_type(orig_tid, member_id);
            let (inner_id, _) = xml_to_node(
                tables,
                target_tid,
                MemberId::INVALID,
                None,
                inner_elem,
                builder,
                key_stack,
            )?;
            builder.finish_open_type(ot_node, Some(inner_id), &[], 0);
            Ok((ot_node, None))
        }
        TypeKind::Alias => unreachable!("resolve_alias already unwrapped Alias"),
        _ => Err(TracerError::format(
            "XER",
            format!("unsupported TypeKind {kind:?}"),
        )),
    }
}

fn parse_xer_enum_tag(
    tables: &IrTables<'_>,
    orig_tid: TypeId,
    desc: &vasn_ir::AperTypeDesc,
    member_id: MemberId,
    tag_elem: &XmlElement,
    builder: &mut ValueBuilder,
) -> Result<(NodeId, Option<i64>), TracerError> {
    if tag_elem.name == "vasn-ext" {
        let ext_idx = tag_elem
            .attrs
            .get("index")
            .and_then(|s| s.parse::<u32>().ok())
            .ok_or_else(|| {
                TracerError::format("XER", "<vasn-ext/> missing integer index attribute")
            })?;
        let enum_val = lookup_enum_by_wire(tables, desc, ext_idx, true)
            .map_or(i64::from(ext_idx), |(_, e, _)| e.value);
        return Ok((
            builder.push_enum(orig_tid, member_id, enum_val, ext_idx, true),
            Some(enum_val),
        ));
    }
    let entry = find_enum_by_name(tables, desc, &tag_elem.name).ok_or_else(|| {
        TracerError::format("XER", format!("unknown ENUMERATED <{}/>", tag_elem.name))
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
