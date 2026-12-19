//! Frozen `VASN-JSON v1` serializer & deserializer (`docs/vasn-json-spec.md`).

use std::collections::HashMap;

use serde::Serialize;
use serde_json::{Map, Number, Value as JsonValue};
use vasn_ir::{IocSetId, IrTables, MemberFlags, MemberId, NO_PAYLOAD, TypeId, TypeKind};
use vasn_value::{DecodeErrorView, NodeId, NodeView, ValueBuilder, ValueKind, ValueTree};

use crate::bits::{
    DecodedReal, ParsedInt, bigint_be_to_decimal, bits_to_bin_string, bytes_to_upper_hex,
    decode_ber_real, encode_ber_real, extract_pdu_bits_string, parse_bin_string, parse_decimal_int,
    parse_strict_hex, validate_packed_bit_string,
};
use crate::common::{
    KeyFrame, collect_ext_slots, compute_node_path, find_enum_by_name, lookup_enum_by_wire,
    lookup_open_type_target, resolve_alias, type_name_or_id,
};
use crate::diagnostic::{DecodeDiagnostic, DecodeMode, DecodeReport, DecodeStatus};
use crate::error::TracerError;
use crate::session::EncodingRule;

/// Maximum IEEE-754 exact safe integer (`2^53 - 1`, `docs/vasn-json-spec.md §2.3`).
pub const MAX_SAFE_INT: i128 = 9_007_199_254_740_991;
/// Minimum IEEE-754 exact safe integer (`-(2^53 - 1)`, `docs/vasn-json-spec.md §2.3`).
pub const MIN_SAFE_INT: i128 = -9_007_199_254_740_991;

#[derive(Serialize)]
struct SpanEnvelope {
    #[serde(rename = "$schema")]
    schema: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    encoding: Option<&'static str>,
    #[serde(rename = "rootType")]
    root_type: String,
    #[serde(rename = "totalBits")]
    total_bits: u32,
    #[serde(rename = "totalBytes")]
    total_bytes: u32,
    #[serde(rename = "rawHex", skip_serializing_if = "Option::is_none")]
    raw_hex: Option<String>,
    value: JsonValue,
    spans: Vec<SpanRecord>,
}

#[derive(Serialize)]
struct SpanRecord {
    path: String,
    #[serde(rename = "type")]
    type_name: String,
    #[serde(rename = "nodeId")]
    node_id: u32,
    role: &'static str,
    kind: &'static str,
    #[serde(rename = "startBit")]
    start_bit: u32,
    #[serde(rename = "bitLen")]
    bit_len: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    bits: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct DiagnosticJsonEnvelope<'a> {
    status: DecodeStatus,
    mode: DecodeMode,
    consumed_bits: u32,
    total_bits: u32,
    diagnostics: &'a [DecodeDiagnostic],
    payload: Option<JsonValue>,
}

/// Serializes a [`ValueTree`] into pretty-printed `VASN-JSON v1` (optionally with bit spans).
pub fn to_vasn_json(
    tables: &IrTables<'_>,
    tree: &ValueTree,
    with_spans: bool,
) -> Result<String, TracerError> {
    to_vasn_json_detailed(tables, tree, with_spans, None, None)
}

/// Serializes a [`ValueTree`] into `VASN-JSON v1`, optionally attaching `encoding`, `rawHex`, and
/// per-span `bits` strings inside the `vasn-json/v1+spans` provenance envelope.
pub fn to_vasn_json_detailed(
    tables: &IrTables<'_>,
    tree: &ValueTree,
    with_spans: bool,
    rule: Option<EncodingRule>,
    raw_pdu: Option<&[u8]>,
) -> Result<String, TracerError> {
    let root = tree
        .root()
        .ok_or_else(|| TracerError::format("VASN-JSON", "cannot serialize empty ValueTree"))?;
    let val_json = node_to_json(tables, root)?;

    if with_spans {
        let envelope = build_span_envelope(tables, tree, root, val_json, rule, raw_pdu);
        Ok(serde_json::to_string_pretty(&envelope)?)
    } else {
        Ok(serde_json::to_string_pretty(&val_json)?)
    }
}

/// Serializes a [`DecodeReport`] into a structured JSON diagnostic envelope containing
/// `status`, `mode`, `consumedBits`, `totalBits`, `diagnostics`, and optional formatted `payload`.
pub fn diagnostic_report_to_json(
    tables: &IrTables<'_>,
    report: &DecodeReport,
    with_spans: bool,
    rule: Option<EncodingRule>,
    raw_pdu: Option<&[u8]>,
) -> Result<String, TracerError> {
    let payload = report.tree.as_ref().and_then(|tree| {
        let root = tree.root()?;
        let val_json = node_to_json(tables, root).ok()?;
        if with_spans {
            let envelope = build_span_envelope(tables, tree, root, val_json, rule, raw_pdu);
            serde_json::to_value(&envelope).ok()
        } else {
            Some(val_json)
        }
    });
    let envelope = DiagnosticJsonEnvelope {
        status: report.status,
        mode: report.mode,
        consumed_bits: report.consumed_bits,
        total_bits: report.total_bits,
        diagnostics: &report.diagnostics,
        payload,
    };
    Ok(serde_json::to_string_pretty(&envelope)?)
}

fn build_span_envelope(
    tables: &IrTables<'_>,
    tree: &ValueTree,
    root: NodeView<'_>,
    val_json: JsonValue,
    rule: Option<EncodingRule>,
    raw_pdu: Option<&[u8]>,
) -> SpanEnvelope {
    let meta = tables.debug.as_ref();
    let mut path_cache: HashMap<NodeId, String> = HashMap::new();
    let mut spans = Vec::with_capacity(tree.spans().len());
    for entry in tree.spans() {
        let path = path_cache
            .entry(entry.node_id)
            .or_insert_with(|| compute_node_path(tree, entry.node_id, meta))
            .clone();
        let type_name = tree
            .node(entry.node_id)
            .map(|n| type_name_or_id(meta, n.type_id()))
            .unwrap_or_else(|| "Unknown".to_owned());

        spans.push(SpanRecord {
            path,
            type_name,
            node_id: entry.node_id.as_u32(),
            role: entry.role.as_str(),
            kind: entry.role.vasn_json_kind(),
            start_bit: entry.start_bit,
            bit_len: entry.bit_len,
            bits: raw_pdu.map(|raw| extract_pdu_bits_string(raw, entry.start_bit, entry.bit_len)),
        });
    }
    SpanEnvelope {
        schema: "vasn-json/v1+spans",
        encoding: rule.map(EncodingRule::as_str),
        root_type: type_name_or_id(meta, root.type_id()),
        total_bits: tree.total_bits(),
        total_bytes: tree.total_bytes(),
        raw_hex: raw_pdu.map(bytes_to_upper_hex),
        value: val_json,
        spans,
    }
}

fn decode_error_to_json(err: DecodeErrorView<'_>) -> JsonValue {
    let mut inner = Map::new();
    inner.insert(
        "diagIndex".to_owned(),
        JsonValue::Number(Number::from(err.diag_index)),
    );
    inner.insert(
        "bitLen".to_owned(),
        JsonValue::Number(Number::from(err.bit_len)),
    );
    if !err.raw_bytes.is_empty() {
        inner.insert(
            "rawHex".to_owned(),
            JsonValue::String(bytes_to_upper_hex(err.raw_bytes)),
        );
    }
    let mut outer = Map::new();
    outer.insert("$decodeError".to_owned(), JsonValue::Object(inner));
    JsonValue::Object(outer)
}

fn node_to_json(tables: &IrTables<'_>, node: NodeView<'_>) -> Result<JsonValue, TracerError> {
    if let Some(err) = node.as_decode_error() {
        return Ok(decode_error_to_json(err));
    }

    let tid = resolve_alias(tables, node.type_id())?;
    let desc = tables
        .aper_type(tid)
        .ok_or_else(|| TracerError::format("VASN-JSON", format!("invalid TypeId {tid}")))?;
    let kind = desc
        .type_kind()
        .ok_or_else(|| TracerError::format("VASN-JSON", format!("invalid TypeKind {}", desc.kind)))?;

    match node.kind() {
        ValueKind::Bool(b) => Ok(JsonValue::Bool(*b)),
        ValueKind::Null => Ok(JsonValue::Null),
        ValueKind::Int(v) => {
            let v = *v;
            if (MIN_SAFE_INT..=MAX_SAFE_INT).contains(&v) {
                Ok(JsonValue::Number(Number::from(v as i64)))
            } else {
                Ok(JsonValue::String(v.to_string()))
            }
        }
        ValueKind::BigInt(_) => {
            let bytes = node.as_big_int_bytes().unwrap_or(&[]);
            Ok(JsonValue::String(bigint_be_to_decimal(bytes)))
        }
        ValueKind::Enum {
            wire_index,
            is_extension,
            ..
        } => {
            if let Some((_, _, Some(name))) =
                lookup_enum_by_wire(tables, desc, *wire_index, *is_extension)
            {
                Ok(JsonValue::String(name.to_owned()))
            } else {
                let mut m = Map::new();
                m.insert("$ext".to_owned(), JsonValue::Number(Number::from(*wire_index)));
                Ok(JsonValue::Object(m))
            }
        }
        ValueKind::BitString { .. } => {
            if let Some(inner) = node.containing() {
                let mut m = Map::new();
                m.insert("$containing".to_owned(), node_to_json(tables, inner)?);
                return Ok(JsonValue::Object(m));
            }
            let (bytes, bit_len) = node.as_bits().unwrap_or((&[], 0));
            if bit_len <= 64 {
                Ok(JsonValue::String(bits_to_bin_string(bytes, bit_len)))
            } else {
                let mut m = Map::new();
                m.insert("hex".to_owned(), JsonValue::String(bytes_to_upper_hex(bytes)));
                m.insert("bitLen".to_owned(), JsonValue::Number(Number::from(bit_len)));
                Ok(JsonValue::Object(m))
            }
        }
        ValueKind::OctetString { .. } => {
            if kind == TypeKind::Real {
                let raw = node.as_bytes().unwrap_or(&[]);
                return real_octets_to_json(raw);
            }
            if let Some(inner) = node.containing() {
                let mut m = Map::new();
                m.insert("$containing".to_owned(), node_to_json(tables, inner)?);
                return Ok(JsonValue::Object(m));
            }
            let bytes = node.as_bytes().unwrap_or(&[]);
            Ok(JsonValue::String(bytes_to_upper_hex(bytes)))
        }
        ValueKind::CharString(_) => {
            let s = node.as_str().unwrap_or("");
            Ok(JsonValue::String(s.to_owned()))
        }
        ValueKind::Oid(_) => {
            let s = node.as_oid().unwrap_or("");
            Ok(JsonValue::String(s.to_owned()))
        }
        ValueKind::Sequence {
            unknown_ext_bitmap_len,
            ..
        } => {
            let meta = tables.debug.as_ref();
            let mut obj = Map::new();
            for child in node.children() {
                if !child.member_id().is_valid()
                    && let Some(err) = child.as_decode_error()
                    && let JsonValue::Object(mut err_obj) = decode_error_to_json(err)
                    && let Some(inner) = err_obj.remove("$decodeError")
                {
                    obj.insert("$decodeError".to_owned(), inner);
                    continue;
                }
                let key = meta
                    .and_then(|m| child.member_name(m))
                    .map(str::to_owned)
                    .unwrap_or_else(|| format!("field_{}", child.member_id().as_u32()));
                obj.insert(key, node_to_json(tables, child)?);
            }
            let unk_nodes: Vec<NodeView<'_>> = node.unknown_extensions().collect();
            let ext_slots =
                collect_ext_slots(tables, desc.payload_start, desc.payload_count, desc.ext_count)?;
            if !unk_nodes.is_empty()
                || (*unknown_ext_bitmap_len > 0
                    && (*unknown_ext_bitmap_len as usize) != ext_slots.len())
            {
                let mut unk_obj = Map::new();
                unk_obj.insert(
                    "bitmapLen".to_owned(),
                    JsonValue::Number(Number::from(*unknown_ext_bitmap_len)),
                );
                let mut entries = Vec::with_capacity(unk_nodes.len());
                for u_node in unk_nodes {
                    if let Some(u) = u_node.as_unknown_extension() {
                        let mut e = Map::new();
                        e.insert("index".to_owned(), JsonValue::Number(Number::from(u.ext_index)));
                        e.insert(
                            "rawHex".to_owned(),
                            JsonValue::String(bytes_to_upper_hex(u.raw_bytes)),
                        );
                        entries.push(JsonValue::Object(e));
                    }
                }
                unk_obj.insert("entries".to_owned(), JsonValue::Array(entries));
                obj.insert("$unknownExtensions".to_owned(), JsonValue::Object(unk_obj));
            }
            Ok(JsonValue::Object(obj))
        }
        ValueKind::SequenceOf(_) => {
            let mut arr = Vec::with_capacity(node.child_count());
            for elem in node.children() {
                arr.push(node_to_json(tables, elem)?);
            }
            Ok(JsonValue::Array(arr))
        }
        ValueKind::Choice { .. } => {
            let ch = node
                .as_choice()
                .ok_or_else(|| TracerError::format("VASN-JSON", "malformed Choice node"))?;
            let mut obj = Map::new();
            if let Some(unk) = ch.child.as_unknown_extension() {
                let mut ext_obj = Map::new();
                ext_obj.insert(
                    "index".to_owned(),
                    JsonValue::Number(Number::from(ch.alt_index)),
                );
                ext_obj.insert(
                    "rawHex".to_owned(),
                    JsonValue::String(bytes_to_upper_hex(unk.raw_bytes)),
                );
                obj.insert("$ext".to_owned(), JsonValue::Object(ext_obj));
            } else {
                let alt_name = tables
                    .debug
                    .as_ref()
                    .and_then(|m| ch.child.member_name(m))
                    .map(str::to_owned)
                    .unwrap_or_else(|| format!("alt_{}", ch.alt_index));
                obj.insert(alt_name, node_to_json(tables, ch.child)?);
            }
            Ok(JsonValue::Object(obj))
        }
        ValueKind::OpenType { .. } => {
            let ot = node
                .as_open_type()
                .ok_or_else(|| TracerError::format("VASN-JSON", "malformed OpenType node"))?;
            if let Some(resolved) = ot.resolved {
                node_to_json(tables, resolved)
            } else {
                let mut obj = Map::new();
                obj.insert(
                    "$rawHex".to_owned(),
                    JsonValue::String(bytes_to_upper_hex(ot.raw_bytes)),
                );
                obj.insert(
                    "$bitLen".to_owned(),
                    JsonValue::Number(Number::from(ot.bit_len)),
                );
                Ok(JsonValue::Object(obj))
            }
        }
        ValueKind::UnknownExtension { .. } => {
            let u = node
                .as_unknown_extension()
                .ok_or_else(|| TracerError::format("VASN-JSON", "malformed UnknownExtension"))?;
            let mut obj = Map::new();
            obj.insert("index".to_owned(), JsonValue::Number(Number::from(u.ext_index)));
            obj.insert(
                "rawHex".to_owned(),
                JsonValue::String(bytes_to_upper_hex(u.raw_bytes)),
            );
            Ok(JsonValue::Object(obj))
        }
        ValueKind::DecodeError { .. } => {
            let err = node
                .as_decode_error()
                .ok_or_else(|| TracerError::format("VASN-JSON", "malformed DecodeError"))?;
            Ok(decode_error_to_json(err))
        }
    }
}

fn real_octets_to_json(raw: &[u8]) -> Result<JsonValue, TracerError> {
    match decode_ber_real(raw)? {
        DecodedReal::PlusZero => Ok(JsonValue::Number(Number::from(0))),
        DecodedReal::MinusZero => Ok(JsonValue::String("-0".to_owned())),
        DecodedReal::PlusInfinity => Ok(JsonValue::String("INF".to_owned())),
        DecodedReal::MinusInfinity => Ok(JsonValue::String("-INF".to_owned())),
        DecodedReal::NotANumber => Ok(JsonValue::String("NaN".to_owned())),
        DecodedReal::Base2(v) => Number::from_f64(v)
            .map(JsonValue::Number)
            .ok_or_else(|| TracerError::format("VASN-JSON", "non-finite REAL value")),
        DecodedReal::Base10(v) => {
            let num = Number::from_f64(v)
                .ok_or_else(|| TracerError::format("VASN-JSON", "non-finite base-10 REAL"))?;
            let mut m = Map::new();
            m.insert("base10Value".to_owned(), JsonValue::Number(num));
            Ok(JsonValue::Object(m))
        }
    }
}

/// Parses a `VASN-JSON v1` string (plain value OR `vasn-json/v1+spans` envelope) into a [`ValueTree`].
pub fn from_vasn_json(
    tables: &IrTables<'_>,
    root_type: TypeId,
    json_str: &str,
) -> Result<ValueTree, TracerError> {
    let parsed: JsonValue = serde_json::from_str(json_str)?;
    let value_ref = if let Some(obj) = parsed.as_object() {
        if obj.get("$schema").and_then(JsonValue::as_str) == Some("vasn-json/v1+spans") {
            obj.get("value").ok_or_else(|| {
                TracerError::format("VASN-JSON", "vasn-json/v1+spans envelope missing 'value'")
            })?
        } else {
            &parsed
        }
    } else {
        &parsed
    };

    let mut builder = ValueBuilder::new();
    let mut key_stack = Vec::new();
    let (root_id, _) = json_to_node(
        tables,
        root_type,
        MemberId::INVALID,
        None,
        value_ref,
        &mut builder,
        &mut key_stack,
    )?;
    Ok(builder.build(Some(root_id), 0)?)
}

#[allow(clippy::too_many_arguments)]
fn json_to_node(
    tables: &IrTables<'_>,
    orig_tid: TypeId,
    member_id: MemberId,
    current_member_local_idx: Option<usize>,
    val: &JsonValue,
    builder: &mut ValueBuilder,
    key_stack: &mut Vec<KeyFrame>,
) -> Result<(NodeId, Option<i64>), TracerError> {
    let tid = resolve_alias(tables, orig_tid)?;
    let desc = *tables
        .aper_type(tid)
        .ok_or_else(|| TracerError::format("VASN-JSON", format!("invalid TypeId {tid}")))?;
    let kind = desc
        .type_kind()
        .ok_or_else(|| TracerError::format("VASN-JSON", format!("invalid TypeKind {}", desc.kind)))?;

    match kind {
        TypeKind::Boolean => {
            let b = val
                .as_bool()
                .ok_or_else(|| TracerError::format("VASN-JSON", "expected JSON boolean for BOOLEAN"))?;
            Ok((builder.push_bool(orig_tid, member_id, b), None))
        }
        TypeKind::Null => {
            if !val.is_null() {
                return Err(TracerError::format(
                    "VASN-JSON",
                    "expected JSON null for NULL",
                ));
            }
            Ok((builder.push_null(orig_tid, member_id), None))
        }
        TypeKind::Integer => match val {
            JsonValue::Number(num) => {
                if let Some(i) = num.as_i64() {
                    Ok((builder.push_int(orig_tid, member_id, i128::from(i)), Some(i)))
                } else if let Some(u) = num.as_u64() {
                    Ok((
                        builder.push_int(orig_tid, member_id, i128::from(u)),
                        i64::try_from(u).ok(),
                    ))
                } else {
                    Err(TracerError::format(
                        "VASN-JSON",
                        format!("non-integer JSON number '{num}' for INTEGER"),
                    ))
                }
            }
            JsonValue::String(s) => match parse_decimal_int(s)? {
                ParsedInt::I128(v) => Ok((
                    builder.push_int(orig_tid, member_id, v),
                    i64::try_from(v).ok(),
                )),
                ParsedInt::Big(bytes) => Ok((builder.push_big_int(orig_tid, member_id, &bytes), None)),
            },
            _ => Err(TracerError::format(
                "VASN-JSON",
                "expected JSON number or decimal string for INTEGER",
            )),
        },
        TypeKind::Enumerated => match val {
            JsonValue::String(name) => {
                let entry = find_enum_by_name(tables, &desc, name).ok_or_else(|| {
                    TracerError::format(
                        "VASN-JSON",
                        format!("unknown ENUMERATED identifier '{name}'"),
                    )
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
            JsonValue::Object(obj) if obj.len() == 1 && obj.contains_key("$ext") => {
                let ext_idx = obj
                    .get("$ext")
                    .and_then(JsonValue::as_u64)
                    .and_then(|v| u32::try_from(v).ok())
                    .ok_or_else(|| {
                        TracerError::format("VASN-JSON", "expected non-negative integer for $ext")
                    })?;
                if !desc.is_extensible() {
                    return Err(TracerError::format(
                        "VASN-JSON",
                        "$ext used on non-extensible ENUMERATED",
                    ));
                }
                let enum_val = lookup_enum_by_wire(tables, &desc, ext_idx, true)
                    .map_or(i64::from(ext_idx), |(_, e, _)| e.value);
                Ok((
                    builder.push_enum(orig_tid, member_id, enum_val, ext_idx, true),
                    Some(enum_val),
                ))
            }
            _ => Err(TracerError::format(
                "VASN-JSON",
                "expected enum identifier string or {\"$ext\": N} for ENUMERATED",
            )),
        },
        TypeKind::BitString => match val {
            JsonValue::String(s) => {
                let (bytes, bit_len) = parse_bin_string(s, false)?;
                Ok((
                    builder.push_bit_string(orig_tid, member_id, &bytes, bit_len, None),
                    None,
                ))
            }
            JsonValue::Object(obj) => {
                if let Some(inner_val) = obj.get("$containing") {
                    if desc.payload_start == NO_PAYLOAD {
                        return Err(TracerError::format(
                            "VASN-JSON",
                            "$containing used on BIT STRING without CONTAINING constraint",
                        ));
                    }
                    let inner_tid = TypeId::new(desc.payload_start);
                    let mut inner_keys = Vec::new();
                    let (inner_id, _) = json_to_node(
                        tables,
                        inner_tid,
                        MemberId::INVALID,
                        None,
                        inner_val,
                        builder,
                        &mut inner_keys,
                    )?;
                    Ok((
                        builder.push_bit_string(orig_tid, member_id, &[], 0, Some(inner_id)),
                        None,
                    ))
                } else {
                    let hex_str = obj
                        .get("hex")
                        .and_then(JsonValue::as_str)
                        .ok_or_else(|| {
                            TracerError::format(
                                "VASN-JSON",
                                "BIT STRING object requires 'hex' and 'bitLen' (or '$containing')",
                            )
                        })?;
                    let bit_len = obj
                        .get("bitLen")
                        .and_then(JsonValue::as_u64)
                        .and_then(|v| u32::try_from(v).ok())
                        .ok_or_else(|| {
                            TracerError::format(
                                "VASN-JSON",
                                "BIT STRING object requires non-negative integer 'bitLen'",
                            )
                        })?;
                    let bytes = parse_strict_hex(hex_str, false)?;
                    validate_packed_bit_string(&bytes, bit_len)?;
                    Ok((
                        builder.push_bit_string(orig_tid, member_id, &bytes, bit_len, None),
                        None,
                    ))
                }
            }
            _ => Err(TracerError::format(
                "VASN-JSON",
                "expected binary string or {\"hex\", \"bitLen\"} object for BIT STRING",
            )),
        },
        TypeKind::OctetString => match val {
            JsonValue::String(s) => {
                let bytes = parse_strict_hex(s, false)?;
                Ok((
                    builder.push_octet_string(orig_tid, member_id, &bytes, None),
                    None,
                ))
            }
            JsonValue::Object(obj) if obj.contains_key("$containing") => {
                if desc.payload_start == NO_PAYLOAD {
                    return Err(TracerError::format(
                        "VASN-JSON",
                        "$containing used on OCTET STRING without CONTAINING constraint",
                    ));
                }
                let inner_tid = TypeId::new(desc.payload_start);
                let inner_val = &obj["$containing"];
                let mut inner_keys = Vec::new();
                let (inner_id, _) = json_to_node(
                    tables,
                    inner_tid,
                    MemberId::INVALID,
                    None,
                    inner_val,
                    builder,
                    &mut inner_keys,
                )?;
                Ok((
                    builder.push_octet_string(orig_tid, member_id, &[], Some(inner_id)),
                    None,
                ))
            }
            _ => Err(TracerError::format(
                "VASN-JSON",
                "expected hex string or {\"$containing\": ...} for OCTET STRING",
            )),
        },
        TypeKind::Real => {
            let decoded = match val {
                JsonValue::Number(n) => {
                    let f = n.as_f64().ok_or_else(|| {
                        TracerError::format("VASN-JSON", "invalid REAL number")
                    })?;
                    if f == 0.0 {
                        DecodedReal::PlusZero
                    } else {
                        DecodedReal::Base2(f)
                    }
                }
                JsonValue::String(s) => match s.as_str() {
                    "-0" => DecodedReal::MinusZero,
                    "INF" | "+INF" | "PLUS-INFINITY" => DecodedReal::PlusInfinity,
                    "-INF" | "MINUS-INFINITY" => DecodedReal::MinusInfinity,
                    "NaN" | "NOT-A-NUMBER" => DecodedReal::NotANumber,
                    other => {
                        return Err(TracerError::format(
                            "VASN-JSON",
                            format!("invalid REAL string '{other}'"),
                        ));
                    }
                },
                JsonValue::Object(obj) if obj.contains_key("base10Value") => {
                    let f = obj
                        .get("base10Value")
                        .and_then(JsonValue::as_f64)
                        .ok_or_else(|| {
                            TracerError::format("VASN-JSON", "base10Value must be a JSON number")
                        })?;
                    DecodedReal::Base10(f)
                }
                _ => {
                    return Err(TracerError::format(
                        "VASN-JSON",
                        "expected JSON number, special string, or base10Value for REAL",
                    ));
                }
            };
            let raw = encode_ber_real(decoded);
            Ok((builder.push_octet_string(orig_tid, member_id, &raw, None), None))
        }
        TypeKind::External | TypeKind::OtherString => {
            let s = val.as_str().ok_or_else(|| {
                TracerError::format("VASN-JSON", format!("expected hex string for {kind:?}"))
            })?;
            let bytes = parse_strict_hex(s, false)?;
            Ok((builder.push_octet_string(orig_tid, member_id, &bytes, None), None))
        }
        TypeKind::ObjectIdentifier | TypeKind::RelativeOid => {
            let s = val.as_str().ok_or_else(|| {
                TracerError::format("VASN-JSON", "expected dot-separated string for OID")
            })?;
            Ok((builder.push_oid(orig_tid, member_id, s), None))
        }
        k if k.is_known_multiplier_string() || k == TypeKind::Utf8String => {
            let s = val.as_str().ok_or_else(|| {
                TracerError::format("VASN-JSON", format!("expected JSON string for {k:?}"))
            })?;
            Ok((builder.push_str(orig_tid, member_id, s), None))
        }
        TypeKind::Sequence | TypeKind::Set => {
            let obj = val.as_object().ok_or_else(|| {
                TracerError::format("VASN-JSON", "expected JSON object for SEQUENCE/SET")
            })?;
            let seq_node = builder.begin_sequence(orig_tid, member_id);

            let total_members = usize::from(desc.payload_count) + usize::from(desc.ext_count);
            let base = desc.payload_start as usize;

            // Map member name -> (local_idx, MemberId, MemberEntry).
            let meta = tables.debug.as_ref();
            let mut name_to_member: HashMap<&str, (usize, MemberId, vasn_ir::MemberEntry)> =
                HashMap::with_capacity(total_members);
            for local_idx in 0..total_members {
                let mid = MemberId::new((base + local_idx) as u32);
                if let (Some(m_entry), Some(m_name)) =
                    (tables.member(mid), meta.and_then(|d| d.member_name(mid)))
                {
                    name_to_member.insert(m_name, (local_idx, mid, *m_entry));
                }
            }

            // Validate no unknown keys (other than $unknownExtensions).
            for k in obj.keys() {
                if k == "$unknownExtensions" {
                    continue;
                }
                if !name_to_member.contains_key(k.as_str()) {
                    return Err(TracerError::format(
                        "VASN-JSON",
                        format!(
                            "unknown field '{k}' in SEQUENCE/SET {}",
                            type_name_or_id(meta, orig_tid)
                        ),
                    ));
                }
            }

            key_stack.push(KeyFrame {
                member_keys: vec![None; total_members],
                unique_key: None,
            });

            // Two-pass over schema members: non-OpenType first so sibling @key is ALWAYS populated
            // before any OpenType sibling (regardless of JSON key ordering!).
            let mut decoded_by_local: Vec<Option<NodeId>> = vec![None; total_members];

            for pass in 0..2 {
                for local_idx in 0..total_members {
                    let mid = MemberId::new((base + local_idx) as u32);
                    let member = *tables
                        .member(mid)
                        .ok_or_else(|| TracerError::format("VASN-JSON", format!("invalid {mid}")))?;
                    let is_ot = MemberFlags::has(member.flags, MemberFlags::OPEN_TYPE);
                    if (pass == 0 && is_ot) || (pass == 1 && !is_ot) {
                        continue;
                    }
                    let Some(m_name) = meta.and_then(|d| d.member_name(mid)) else {
                        continue;
                    };
                    if let Some(field_val) = obj.get(m_name) {
                        let (cid, key_opt) = json_to_node(
                            tables,
                            member.type_id,
                            mid,
                            Some(local_idx),
                            field_val,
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

            // Parse optional $unknownExtensions
            let mut unk_bm_len = 0u32;
            let mut unk_nodes = Vec::new();
            if let Some(unk_val) = obj.get("$unknownExtensions") {
                let unk_obj = unk_val.as_object().ok_or_else(|| {
                    TracerError::format("VASN-JSON", "$unknownExtensions must be an object")
                })?;
                unk_bm_len = unk_obj
                    .get("bitmapLen")
                    .and_then(JsonValue::as_u64)
                    .and_then(|v| u32::try_from(v).ok())
                    .ok_or_else(|| {
                        TracerError::format("VASN-JSON", "$unknownExtensions requires bitmapLen")
                    })?;
                if let Some(entries) = unk_obj.get("entries").and_then(JsonValue::as_array) {
                    for e in entries {
                        let eo = e.as_object().ok_or_else(|| {
                            TracerError::format(
                                "VASN-JSON",
                                "$unknownExtensions.entries elements must be objects",
                            )
                        })?;
                        let idx = eo
                            .get("index")
                            .and_then(JsonValue::as_u64)
                            .and_then(|v| u32::try_from(v).ok())
                            .ok_or_else(|| {
                                TracerError::format("VASN-JSON", "unknown extension entry missing index")
                            })?;
                        let hex = eo
                            .get("rawHex")
                            .and_then(JsonValue::as_str)
                            .ok_or_else(|| {
                                TracerError::format("VASN-JSON", "unknown extension entry missing rawHex")
                            })?;
                        let raw = parse_strict_hex(hex, false)?;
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
            }

            builder.finish_sequence(seq_node, &children, unk_bm_len, &unk_nodes);
            Ok((seq_node, None))
        }
        TypeKind::SequenceOf | TypeKind::SetOf => {
            let arr = val.as_array().ok_or_else(|| {
                TracerError::format("VASN-JSON", "expected JSON array for SEQUENCE OF / SET OF")
            })?;
            let list_node = builder.begin_sequence_of(orig_tid, member_id);
            let elem_tid = TypeId::new(desc.payload_start);
            let mut elems = Vec::with_capacity(arr.len());
            for item in arr {
                let (eid, _) = json_to_node(
                    tables,
                    elem_tid,
                    MemberId::INVALID,
                    None,
                    item,
                    builder,
                    key_stack,
                )?;
                elems.push(eid);
            }
            builder.finish_sequence_of(list_node, &elems);
            Ok((list_node, None))
        }
        TypeKind::Choice => {
            let obj = val.as_object().ok_or_else(|| {
                TracerError::format("VASN-JSON", "expected single-key JSON object for CHOICE")
            })?;
            if obj.len() != 1 {
                return Err(TracerError::format(
                    "VASN-JSON",
                    format!("CHOICE JSON object must have exactly 1 key, got {}", obj.len()),
                ));
            }
            let (alt_key, alt_val) = obj.iter().next().expect("len == 1");
            let choice_node = builder.begin_choice(orig_tid, member_id);

            if alt_key == "$ext" {
                let ext_obj = alt_val.as_object().ok_or_else(|| {
                    TracerError::format("VASN-JSON", "CHOICE $ext must be {\"index\", \"rawHex\"}")
                })?;
                let idx = ext_obj
                    .get("index")
                    .and_then(JsonValue::as_u64)
                    .and_then(|v| u32::try_from(v).ok())
                    .ok_or_else(|| {
                        TracerError::format("VASN-JSON", "CHOICE $ext missing integer 'index'")
                    })?;
                let hex = ext_obj
                    .get("rawHex")
                    .and_then(JsonValue::as_str)
                    .ok_or_else(|| {
                        TracerError::format("VASN-JSON", "CHOICE $ext missing string 'rawHex'")
                    })?;
                let raw = parse_strict_hex(hex, false)?;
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
                if meta.and_then(|m| m.member_name(mid)) == Some(alt_key.as_str()) {
                    let member = *tables.member(mid).ok_or_else(|| {
                        TracerError::format("VASN-JSON", format!("invalid {mid}"))
                    })?;
                    let is_ext = offset >= root_count;
                    let alt_index = if is_ext {
                        (offset - root_count) as u32
                    } else {
                        offset as u32
                    };
                    let (cid, _) = json_to_node(
                        tables,
                        member.type_id,
                        mid,
                        None,
                        alt_val,
                        builder,
                        key_stack,
                    )?;
                    builder.finish_choice(choice_node, alt_index, is_ext, cid);
                    return Ok((choice_node, None));
                }
            }

            Err(TracerError::format(
                "VASN-JSON",
                format!(
                    "unknown CHOICE alternative '{alt_key}' in {}",
                    type_name_or_id(meta, orig_tid)
                ),
            ))
        }
        TypeKind::OpenType => {
            if let Some(obj) = val.as_object() {
                if let Some(raw_hex) = obj.get("$rawHex").and_then(JsonValue::as_str) {
                    let raw = parse_strict_hex(raw_hex, false)?;
                    let bit_len = obj
                        .get("$bitLen")
                        .and_then(JsonValue::as_u64)
                        .and_then(|v| u32::try_from(v).ok())
                        .unwrap_or((raw.len() * 8) as u32);
                    let id = builder.push_open_type(orig_tid, member_id, None, &raw, bit_len);
                    return Ok((id, None));
                }
            }
            let ioc_set_id = if desc.payload_start != NO_PAYLOAD {
                IocSetId::new(desc.payload_start)
            } else {
                IocSetId::INVALID
            };
            let (target_tid_opt, _) =
                lookup_open_type_target(tables, ioc_set_id, current_member_local_idx, key_stack);
            let target_tid = target_tid_opt.ok_or_else(|| {
                TracerError::format(
                    "VASN-JSON",
                    "cannot resolve OPEN TYPE target from enclosing key; supply {\"$rawHex\": \"...\", \"$bitLen\": N}",
                )
            })?;
            let ot_node = builder.begin_open_type(orig_tid, member_id);
            let (inner_id, _) = json_to_node(
                tables,
                target_tid,
                MemberId::INVALID,
                None,
                val,
                builder,
                key_stack,
            )?;
            builder.finish_open_type(ot_node, Some(inner_id), &[], 0);
            Ok((ot_node, None))
        }
        TypeKind::Alias => unreachable!("resolve_alias already unwrapped Alias"),
        _ => Err(TracerError::format(
            "VASN-JSON",
            format!("unsupported TypeKind {kind:?}"),
        )),
    }
}
