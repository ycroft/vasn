//! Bit-level PDU decode and encode-and-trace engine converting [`vasn_value::ValueTree`]
//! + [`vasn_ir::DebugMeta`] into [`TraceResponse`].

use vasn_ir::{DebugMeta, IrTables, MemberFlags, TypeId, TypeKind};
use vasn_tracer::{
    DecodeDiagnostic, DecodeMode, DecodeOptions, DecodeStatus, DiagnosticSeverity, EncodingRule,
    OutputFormat, TracerError, TracerSession, bytes_to_upper_hex, parse_hex_string,
};
use vasn_value::{NodeId, SpanRole, ValueKind, ValueTree};

use crate::core::dto::{
    ApiError, ApiResult, DecodePduRequest, DesktopBitSpan, DesktopTreeNode, EncodeAndTraceRequest,
    EncodingRuleDto, SpanRoleDto, SpanRoleGroupDto, TraceFormatsDto, TraceResponse,
};
use crate::core::workspace::AppState;

/// Hard cap on decoded binary PDU size (256 KiB).
const MAX_PDU_BYTES: usize = 256 * 1024;
/// Hard cap on raw hex input text length (1 MiB, allowing whitespace/separators).
const MAX_HEX_TEXT_LEN: usize = 1024 * 1024;

/// Decodes a hexadecimal APER/UPER PDU into a full bit-level [`TraceResponse`].
///
/// ASN.1 / X.691 bitstream errors return `Ok(TraceResponse)` with `status: Partial | Failed`,
/// any recovered partial tree / bit spans, and full structured `diagnostics` so the Studio UI
/// can highlight the exact fault site alongside decoded prefix and unconsumed trailing bytes.
pub fn decode_pdu(state: &AppState, req: DecodePduRequest) -> ApiResult<TraceResponse> {
    if req.hex.len() > MAX_HEX_TEXT_LEN {
        return Err(ApiError::new(
            "PAYLOAD_TOO_LARGE",
            "hex input exceeds maximum allowed length",
        ));
    }
    let bytes = parse_hex_string(&req.hex).map_err(map_tracer_err)?;
    if bytes.is_empty() {
        return Err(ApiError::new(
            "INVALID_HEX",
            "hex payload is empty — provide at least 1 octet",
        ));
    }
    if bytes.len() > MAX_PDU_BYTES {
        return Err(ApiError::new(
            "PAYLOAD_TOO_LARGE",
            format!(
                "decoded PDU length ({} bytes) exceeds 256 KiB limit",
                bytes.len()
            ),
        ));
    }

    let ws = state.get_workspace(&req.workspace_id)?;
    let rule: EncodingRule = req.rule.into();
    let root_tid = ws
        .session
        .require_type(&req.root_type)
        .map_err(map_tracer_err)?;
    let mode = if req.tolerant {
        DecodeMode::Tolerant
    } else {
        DecodeMode::Strict
    };
    let report = ws
        .session
        .decode_diagnostic(rule, root_tid, &bytes, DecodeOptions { mode });

    build_trace_response(
        &ws.id,
        req.rule,
        &req.root_type,
        &ws.session,
        &bytes,
        report.tree.as_ref(),
        report.status,
        report.mode,
        report.consumed_bits,
        report.total_bits,
        report.diagnostics,
        Vec::new(),
    )
}

/// Parses an edited JSON/XML/ASN.1 payload, canonically encodes it into APER/UPER bytes,
/// re-decodes to build fresh bit-level provenance, and computes byte diffs vs `prev_hex`.
pub fn encode_and_trace(state: &AppState, req: EncodeAndTraceRequest) -> ApiResult<TraceResponse> {
    let ws = state.get_workspace(&req.workspace_id)?;
    let rule: EncodingRule = req.rule.into();
    let root_tid = ws
        .session
        .require_type(&req.root_type)
        .map_err(map_tracer_err)?;
    let format: OutputFormat = req.input_format.into();

    let parsed_tree = ws
        .session
        .parse_tree(format, root_tid, &req.payload)
        .map_err(map_tracer_err)?;
    let encoded_bytes = ws
        .session
        .encode(rule, root_tid, &parsed_tree)
        .map_err(map_tracer_err)?;
    if encoded_bytes.len() > MAX_PDU_BYTES {
        return Err(ApiError::new(
            "PAYLOAD_TOO_LARGE",
            format!(
                "encoded PDU length ({} bytes) exceeds 256 KiB limit",
                encoded_bytes.len()
            ),
        ));
    }

    // Re-decode the canonical encoded bytes so bit-level spans are 100% authentic.
    let traced_tree = ws
        .session
        .decode(rule, root_tid, &encoded_bytes)
        .map_err(map_tracer_err)?;

    let diff_byte_indices = match req.prev_hex.as_deref() {
        Some(prev) if !prev.trim().is_empty() => match parse_hex_string(prev) {
            Ok(prev_bytes) => compute_diff_byte_indices(&prev_bytes, &encoded_bytes),
            Err(_) => Vec::new(),
        },
        _ => Vec::new(),
    };

    let total_bits = traced_tree.total_bits();
    build_trace_response(
        &ws.id,
        req.rule,
        &req.root_type,
        &ws.session,
        &encoded_bytes,
        Some(&traced_tree),
        DecodeStatus::Ok,
        DecodeMode::Strict,
        total_bits,
        total_bits,
        Vec::new(),
        diff_byte_indices,
    )
}

fn compute_diff_byte_indices(prev: &[u8], next: &[u8]) -> Vec<usize> {
    let mut diff = Vec::new();
    for (idx, &byte) in next.iter().enumerate() {
        if prev.get(idx).copied() != Some(byte) {
            diff.push(idx);
        }
    }
    diff
}

#[allow(clippy::too_many_arguments)]
fn build_trace_response(
    workspace_id: &str,
    rule_dto: EncodingRuleDto,
    root_type: &str,
    session: &TracerSession,
    bytes: &[u8],
    tree_opt: Option<&ValueTree>,
    status: DecodeStatus,
    mode: DecodeMode,
    consumed_bits: u32,
    total_bits: u32,
    diagnostics: Vec<DecodeDiagnostic>,
    diff_byte_indices: Vec<usize>,
) -> ApiResult<TraceResponse> {
    let tables = session.tables();
    let meta = session.debug_meta().unwrap_or_else(DebugMeta::empty);
    let rule: EncodingRule = rule_dto.into();

    let Some(tree) = tree_opt else {
        return Ok(TraceResponse {
            workspace_id: workspace_id.to_owned(),
            rule: rule_dto,
            root_type: root_type.to_owned(),
            status,
            mode,
            hex: bytes_to_upper_hex(bytes),
            bytes: bytes.to_vec(),
            consumed_bits,
            total_bits,
            has_complete_coverage: false,
            root_node_id: 0,
            nodes: Vec::new(),
            spans: Vec::new(),
            formats: TraceFormatsDto {
                json: String::new(),
                json_spans: String::new(),
                xml: String::new(),
                asn1: String::new(),
            },
            diff_byte_indices,
            diagnostics,
        });
    };

    let node_count = tree.node_count();
    let mut own_spans_by_node: Vec<Vec<usize>> = vec![Vec::new(); node_count];
    for (span_idx, entry) in tree.spans().iter().enumerate() {
        if entry.node_id.is_valid() && entry.node_id.index() < node_count {
            own_spans_by_node[entry.node_id.index()].push(span_idx);
        }
    }

    // Compute node depths safely (bounded by node_count).
    let mut depths: Vec<u32> = vec![0; node_count];
    for (idx, node) in tree.nodes().iter().enumerate() {
        let mut d = 0u32;
        let mut cur = node.parent;
        while let Some(pid) = cur {
            if !pid.is_valid() || pid.index() >= node_count || d as usize >= node_count {
                break;
            }
            d += 1;
            cur = tree.nodes()[pid.index()].parent;
        }
        depths[idx] = d;
    }

    let mut nodes = Vec::with_capacity(node_count);
    for (idx, raw_node) in tree.nodes().iter().enumerate() {
        let type_name = meta
            .type_name(raw_node.type_id)
            .unwrap_or("<anonymous>")
            .to_owned();
        let field_name = resolve_field_name(tree, raw_node.id, &meta, &type_name);
        let (is_error, diag_index) = match raw_node.kind {
            ValueKind::DecodeError { diag_index, .. } => (true, Some(diag_index)),
            _ => (false, None),
        };
        let kind = match raw_node.kind {
            ValueKind::DecodeError { diag_index, .. } => {
                match diagnostics.get(diag_index as usize).map(|d| d.severity) {
                    Some(DiagnosticSeverity::Warning) => "WARNING".to_owned(),
                    _ => "ERROR".to_owned(),
                }
            }
            _ => value_kind_label(&raw_node.kind).to_owned(),
        };
        let summary = match raw_node.kind {
            ValueKind::DecodeError { diag_index, .. } => diagnostics
                .get(diag_index as usize)
                .map(|d| d.message.clone())
                .unwrap_or_else(|| format!("decode error #{diag_index}")),
            _ => format_node_summary(tree, &tables, &meta, raw_node.id),
        };
        let children = collect_child_ids(tree, &raw_node.kind);

        let member_flags = if raw_node.member_id.is_valid() {
            tables
                .member(raw_node.member_id)
                .map(|m| m.flags)
                .unwrap_or(MemberFlags::NONE)
        } else {
            MemberFlags::NONE
        };

        let parent_choice_ext = raw_node
            .parent
            .and_then(|pid| tree.node_raw(pid))
            .is_some_and(|p| matches!(p.kind, ValueKind::Choice { is_extension: true, .. }));

        let is_extension = MemberFlags::has(member_flags, MemberFlags::EXT_ADDITION)
            || matches!(
                raw_node.kind,
                ValueKind::UnknownExtension { .. } | ValueKind::Enum { is_extension: true, .. }
            )
            || parent_choice_ext;

        let is_open_type = matches!(raw_node.kind, ValueKind::OpenType { .. })
            || MemberFlags::has(member_flags, MemberFlags::OPEN_TYPE);

        nodes.push(DesktopTreeNode {
            id: idx as u32,
            parent: raw_node.parent.map(NodeId::as_u32),
            depth: depths[idx],
            field_name,
            type_name,
            kind,
            summary,
            start_bit: raw_node.total_span.start_bit,
            bit_len: raw_node.total_span.bit_len,
            children,
            own_span_indices: std::mem::take(&mut own_spans_by_node[idx]),
            is_extension,
            is_open_type,
            is_error,
            diag_index,
        });
    }

    let spans: Vec<DesktopBitSpan> = tree
        .spans()
        .iter()
        .enumerate()
        .map(|(index, entry)| {
            let owning_type_kind = tree
                .node_raw(entry.node_id)
                .and_then(|n| resolve_concrete_type_kind(&tables, n.type_id));
            let (role_group, role_label, x691_clause) =
                describe_span_role(entry.role, owning_type_kind);
            DesktopBitSpan {
                index,
                start_bit: entry.start_bit,
                bit_len: entry.bit_len,
                node_id: entry.node_id.as_u32(),
                role: SpanRoleDto::from(entry.role),
                role_group,
                role_label: role_label.to_owned(),
                x691_clause: x691_clause.to_owned(),
            }
        })
        .collect();

    let json = session
        .format_tree(OutputFormat::Json, tree, Some(rule), Some(bytes))
        .unwrap_or_default();
    let json_spans = session
        .format_tree(OutputFormat::JsonSpans, tree, Some(rule), Some(bytes))
        .unwrap_or_default();
    let xml = session
        .format_tree(OutputFormat::Xml, tree, Some(rule), Some(bytes))
        .unwrap_or_default();
    let asn1 = session
        .format_tree(OutputFormat::Asn1, tree, Some(rule), Some(bytes))
        .unwrap_or_default();

    let root_node_id = tree.root_id().map(NodeId::as_u32).unwrap_or(0);

    Ok(TraceResponse {
        workspace_id: workspace_id.to_owned(),
        rule: rule_dto,
        root_type: root_type.to_owned(),
        status,
        mode,
        hex: bytes_to_upper_hex(bytes),
        bytes: bytes.to_vec(),
        consumed_bits,
        total_bits: tree.total_bits(),
        has_complete_coverage: tree.has_complete_coverage(),
        root_node_id,
        nodes,
        spans,
        formats: TraceFormatsDto {
            json,
            json_spans,
            xml,
            asn1,
        },
        diff_byte_indices,
        diagnostics,
    })
}

fn resolve_field_name(
    tree: &ValueTree,
    node_id: NodeId,
    meta: &DebugMeta<'_>,
    type_name: &str,
) -> String {
    let Some(node) = tree.node_raw(node_id) else {
        return type_name.to_owned();
    };
    if let ValueKind::UnknownExtension { ext_index, .. } = node.kind {
        return format!("$ext[{ext_index}]");
    }
    if node.member_id.is_valid()
        && let Some(mname) = meta.member_name(node.member_id)
    {
        return mname.to_owned();
    }
    if let Some(parent_id) = node.parent
        && let Some(parent) = tree.node_raw(parent_id)
        && let ValueKind::SequenceOf(range) = parent.kind
        && let Some(pos) = tree.child_ids(range).iter().position(|&id| id == node_id)
    {
        return format!("[{pos}]");
    }
    if matches!(node.kind, ValueKind::DecodeError { .. }) && type_name == "<anonymous>" {
        return "$decodeError".to_owned();
    }
    type_name.to_owned()
}

fn collect_child_ids(tree: &ValueTree, kind: &ValueKind) -> Vec<u32> {
    match kind {
        ValueKind::Sequence {
            children,
            unknown_extensions,
            ..
        } => {
            let known = tree.child_ids(*children);
            let unk = tree.child_ids(*unknown_extensions);
            let mut out = Vec::with_capacity(known.len() + unk.len());
            out.extend(known.iter().map(|id| id.as_u32()));
            out.extend(unk.iter().map(|id| id.as_u32()));
            out
        }
        ValueKind::SequenceOf(children) => tree
            .child_ids(*children)
            .iter()
            .map(|id| id.as_u32())
            .collect(),
        ValueKind::Choice { child, .. } => vec![child.as_u32()],
        ValueKind::OpenType {
            resolved: Some(child),
            ..
        }
        | ValueKind::BitString {
            containing: Some(child),
            ..
        }
        | ValueKind::OctetString {
            containing: Some(child),
            ..
        } => vec![child.as_u32()],
        _ => Vec::new(),
    }
}

fn value_kind_label(kind: &ValueKind) -> &'static str {
    match kind {
        ValueKind::Bool(_) => "BOOLEAN",
        ValueKind::Int(_) => "INTEGER",
        ValueKind::BigInt(_) => "INTEGER",
        ValueKind::Enum { .. } => "ENUMERATED",
        ValueKind::Null => "NULL",
        ValueKind::BitString { .. } => "BIT STRING",
        ValueKind::OctetString { .. } => "OCTET STRING",
        ValueKind::CharString(_) => "STRING",
        ValueKind::Oid(_) => "OBJECT IDENTIFIER",
        ValueKind::Sequence { .. } => "SEQUENCE",
        ValueKind::SequenceOf(_) => "SEQUENCE OF",
        ValueKind::Choice { .. } => "CHOICE",
        ValueKind::OpenType { .. } => "OPEN TYPE",
        ValueKind::UnknownExtension { .. } => "UNKNOWN EXT",
        ValueKind::DecodeError { .. } => "ERROR",
    }
}

fn format_node_summary(
    tree: &ValueTree,
    tables: &IrTables<'_>,
    meta: &DebugMeta<'_>,
    node_id: NodeId,
) -> String {
    let Some(node) = tree.node_raw(node_id) else {
        return String::new();
    };
    match node.kind {
        ValueKind::Bool(v) => if v { "true" } else { "false" }.to_owned(),
        ValueKind::Int(v) => v.to_string(),
        ValueKind::BigInt(range) => {
            let slice = tree.byte_slice(range);
            format!("0x{} ({} B)", preview_hex(slice, 12), slice.len())
        }
        ValueKind::Enum {
            value,
            wire_index,
            is_extension,
        } => {
            if let Some(name) = resolve_enum_name(tables, meta, node.type_id, wire_index, is_extension) {
                format!("{name} ({value})")
            } else if is_extension {
                format!("$ext({wire_index})")
            } else {
                format!("enum({value})")
            }
        }
        ValueKind::Null => "NULL".to_owned(),
        ValueKind::BitString {
            bytes,
            bit_len,
            containing,
        } => {
            if let Some(cid) = containing {
                let inner_name = tree
                    .node_raw(cid)
                    .and_then(|n| meta.type_name(n.type_id))
                    .unwrap_or("PDU");
                format!("CONTAINING {inner_name} ({bit_len}b)")
            } else {
                let slice = tree.byte_slice(bytes);
                if bit_len <= 16 {
                    let bits = format_bits_string(slice, bit_len);
                    format!("'{bits}'B ({bit_len}b)")
                } else {
                    format!("0x{} ({bit_len}b)", preview_hex(slice, 12))
                }
            }
        }
        ValueKind::OctetString { bytes, containing } => {
            let slice = tree.byte_slice(bytes);
            if let Some(cid) = containing {
                let inner_name = tree
                    .node_raw(cid)
                    .and_then(|n| meta.type_name(n.type_id))
                    .unwrap_or("PDU");
                format!("CONTAINING {inner_name} ({} B)", slice.len())
            } else {
                format!("{} ({} B)", preview_hex(slice, 12), slice.len())
            }
        }
        ValueKind::CharString(range) => {
            let s = std::str::from_utf8(tree.byte_slice(range)).unwrap_or("<non-utf8>");
            if s.chars().count() > 32 {
                let prefix: String = s.chars().take(29).collect();
                format!("\"{prefix}...\"")
            } else {
                format!("\"{s}\"")
            }
        }
        ValueKind::Oid(range) => {
            std::str::from_utf8(tree.byte_slice(range))
                .unwrap_or("<oid>")
                .to_owned()
        }
        ValueKind::Sequence {
            children,
            unknown_extensions,
            ..
        } => {
            let n = children.len();
            let u = unknown_extensions.len();
            if u > 0 {
                format!("{n} fields (+{u} unknown ext)")
            } else if n == 1 {
                "1 field".to_owned()
            } else {
                format!("{n} fields")
            }
        }
        ValueKind::SequenceOf(children) => {
            let n = children.len();
            if n == 1 {
                "[1 item]".to_owned()
            } else {
                format!("[{n} items]")
            }
        }
        ValueKind::Choice {
            alt_index,
            is_extension,
            child,
        } => {
            let alt_name = tree
                .node_raw(child)
                .and_then(|c| {
                    if c.member_id.is_valid() {
                        meta.member_name(c.member_id)
                    } else {
                        meta.type_name(c.type_id)
                    }
                })
                .map(|s| s.to_owned())
                .unwrap_or_else(|| {
                    if is_extension {
                        format!("$ext[{alt_index}]")
                    } else {
                        format!("alt[{alt_index}]")
                    }
                });
            format!("-> {alt_name}")
        }
        ValueKind::OpenType {
            resolved,
            raw_bytes,
            bit_len,
        } => {
            if let Some(cid) = resolved {
                let target = tree
                    .node_raw(cid)
                    .and_then(|c| meta.type_name(c.type_id))
                    .unwrap_or("resolved");
                format!("{target} ({} B)", raw_bytes.len())
            } else {
                format!(
                    "raw {} ({bit_len}b)",
                    preview_hex(tree.byte_slice(raw_bytes), 12)
                )
            }
        }
        ValueKind::UnknownExtension {
            ext_index,
            raw_bytes,
            bit_len,
        } => format!(
            "ext[{ext_index}] {} ({bit_len}b)",
            preview_hex(tree.byte_slice(raw_bytes), 12)
        ),
        ValueKind::DecodeError {
            diag_index,
            bit_len,
            ..
        } => format!("decode diagnostic #{diag_index} ({bit_len}b)"),
    }
}

fn resolve_enum_name<'a>(
    tables: &IrTables<'a>,
    meta: &DebugMeta<'a>,
    type_id: TypeId,
    wire_index: u32,
    is_extension: bool,
) -> Option<&'a str> {
    let mut tid = type_id;
    for _ in 0..8 {
        let desc = tables.aper_type(tid)?;
        if desc.type_kind() == Some(TypeKind::Alias) {
            tid = TypeId::new(desc.payload_start);
            continue;
        }
        if desc.type_kind() != Some(TypeKind::Enumerated) {
            return None;
        }
        let start = desc.payload_start as usize;
        let total = usize::from(desc.payload_count) + usize::from(desc.ext_count);
        let slice = tables.enum_values.get(start..start.checked_add(total)?)?;
        let ext_flag = u8::from(is_extension);
        for (offset, item) in slice.iter().enumerate() {
            if item.is_extension == ext_flag && item.wire_index == wire_index {
                return meta.enum_name(start + offset);
            }
        }
        return None;
    }
    None
}

fn preview_hex(bytes: &[u8], max_bytes: usize) -> String {
    if bytes.is_empty() {
        return "<empty>".to_owned();
    }
    if bytes.len() <= max_bytes {
        bytes_to_upper_hex(bytes)
    } else {
        format!("{}...", bytes_to_upper_hex(&bytes[..max_bytes]))
    }
}

fn format_bits_string(bytes: &[u8], bit_len: u32) -> String {
    let mut out = String::with_capacity(bit_len as usize);
    for i in 0..bit_len as usize {
        let byte = bytes.get(i / 8).copied().unwrap_or(0);
        let bit = (byte >> (7 - (i % 8))) & 1;
        out.push(if bit == 1 { '1' } else { '0' });
    }
    out
}

fn resolve_concrete_type_kind(tables: &IrTables<'_>, mut tid: TypeId) -> Option<TypeKind> {
    for _ in 0..16 {
        let desc = tables.aper_type(tid)?;
        let kind = desc.type_kind()?;
        if kind == TypeKind::Alias {
            let next = TypeId::new(desc.payload_start);
            if !next.is_valid() || next == tid {
                return Some(TypeKind::Alias);
            }
            tid = next;
        } else {
            return Some(kind);
        }
    }
    tables.aper_type(tid).and_then(|d| d.type_kind())
}

fn describe_span_role(
    role: SpanRole,
    owning_type_kind: Option<TypeKind>,
) -> (SpanRoleGroupDto, &'static str, &'static str) {
    match role {
        SpanRole::Value => {
            let clause = match owning_type_kind {
                Some(TypeKind::Boolean) => "X.691 §12",
                Some(TypeKind::Integer) => "X.691 §13",
                Some(TypeKind::Enumerated) => "X.691 §14",
                Some(TypeKind::Real) => "X.691 §15",
                Some(TypeKind::BitString) => "X.691 §16",
                Some(TypeKind::OctetString) => "X.691 §17",
                Some(TypeKind::Null) => "X.691 §18",
                Some(TypeKind::Sequence) => "X.691 §19",
                Some(TypeKind::SequenceOf) => "X.691 §20",
                Some(TypeKind::Set) => "X.691 §21",
                Some(TypeKind::SetOf) => "X.691 §22",
                Some(TypeKind::Choice) => "X.691 §23",
                Some(TypeKind::ObjectIdentifier) => "X.691 §24",
                Some(TypeKind::RelativeOid) => "X.691 §25",
                Some(TypeKind::OpenType) => "X.691 §11.2",
                Some(k) if k.is_character_string() => "X.691 §30",
                _ => "X.691 §11",
            };
            (SpanRoleGroupDto::Value, "Value Bits", clause)
        }
        SpanRole::PreambleBitmap => (
            SpanRoleGroupDto::Preamble,
            "Optional/Default Preamble",
            "X.691 §19.2",
        ),
        SpanRole::ExtensionMarker => {
            let clause = match owning_type_kind {
                Some(TypeKind::Integer) => "X.691 §13.1",
                Some(TypeKind::Enumerated) => "X.691 §14.3",
                Some(TypeKind::BitString) => "X.691 §16.6",
                Some(TypeKind::OctetString) => "X.691 §17.3",
                Some(TypeKind::Sequence | TypeKind::Set) => "X.691 §19.1",
                Some(TypeKind::SequenceOf | TypeKind::SetOf) => "X.691 §20.4",
                Some(TypeKind::Choice) => "X.691 §23.5",
                Some(k) if k.is_character_string() => "X.691 §30.4",
                _ => "X.691 §19.1",
            };
            (SpanRoleGroupDto::Extension, "Extension Marker", clause)
        }
        SpanRole::ExtBitmapLength => (
            SpanRoleGroupDto::Extension,
            "Ext Bitmap Length",
            "X.691 §19.8",
        ),
        SpanRole::ExtBitmap => (
            SpanRoleGroupDto::Extension,
            "Extension Presence Bitmap",
            "X.691 §19.7",
        ),
        SpanRole::ChoiceIndex => (SpanRoleGroupDto::Choice, "CHOICE Index", "X.691 §23.6"),
        SpanRole::LengthDeterminant => {
            (SpanRoleGroupDto::Length, "Length Determinant", "X.691 §11.9")
        }
        SpanRole::AlignmentPadding => (
            SpanRoleGroupDto::Padding,
            "APER Alignment Padding",
            "X.691 §11.1.4",
        ),
        SpanRole::OpenTypeLength => (
            SpanRoleGroupDto::Length,
            "Open Type Octet Length",
            "X.691 §11.2.2",
        ),
        SpanRole::FragmentLength => (
            SpanRoleGroupDto::Length,
            "Fragment Length Header",
            "X.691 §11.9.3.8",
        ),
        SpanRole::TrailingPduPadding => (
            SpanRoleGroupDto::Padding,
            "Trailing PDU Padding",
            "X.691 §11.1.3.1",
        ),
    }
}

/// Converts a [`TracerError`] into a structured [`ApiError`].
pub fn map_tracer_err(err: TracerError) -> ApiError {
    match err {
        TracerError::Compile(e) => {
            ApiError::with_detail("COMPILE_ERROR", "ASN.1 compilation failed", e.to_string())
        }
        TracerError::Io { path, message } => {
            ApiError::with_detail("IO_ERROR", format!("I/O error on `{path}`"), message)
        }
        TracerError::TypeNotFound(name) => {
            ApiError::new("TYPE_NOT_FOUND", format!("ASN.1 type `{name}` not found"))
        }
        TracerError::Decode {
            bit_offset,
            message,
        } => ApiError::with_detail(
            "DECODE_ERROR",
            format!("decode failed at bit {bit_offset}"),
            message,
        ),
        TracerError::Encode { message } => {
            ApiError::with_detail("ENCODE_ERROR", "encode failed", message)
        }
        TracerError::Span(e) => {
            ApiError::with_detail("DECODE_ERROR", "bit-span validation failed", e.to_string())
        }
        TracerError::Format { format, message } => {
            ApiError::with_detail("FORMAT_ERROR", format!("{format} parse/format error"), message)
        }
        TracerError::InvalidHex(msg) => ApiError::with_detail("INVALID_HEX", "invalid hex input", msg),
    }
}
