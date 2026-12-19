//! Structured diagnostic model, unwind-safe partial-tree context, and X.691 error taxonomy
//! for [`crate::TracerSession::decode_diagnostic`].

use serde::{Deserialize, Serialize};
use vasn_ir::{DebugMeta, IrTables, MemberId, TypeId, TypeKind};
use vasn_value::{NodeId, SpanRole, ValueTree};

use crate::error::TracerError;

/// Error-handling policy for tracing decode.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DecodeMode {
    /// Strict ITU-T X.691 conformance (default): fail fast on the first decode error while
    /// preserving the decoded partial tree, exact call stack, and unconsumed trailing bits.
    #[default]
    Strict,
    /// Tolerant fault-isolation mode: downgrades recoverable anomalies to `Warning` —
    /// (1) isolates damaged bounded containers (`OpenType`, extension additions, `CONTAINING`)
    ///     by keeping their partial subtree and advancing to the outer container's byte boundary,
    /// (2) tolerates non-zero alignment / trailing padding bits, and
    /// (3) tolerates extra trailing bytes after a complete outermost PDU.
    Tolerant,
}

/// Options controlling [`crate::TracerSession::decode_diagnostic`].
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DecodeOptions {
    /// Strict vs. tolerant decoding mode.
    pub mode: DecodeMode,
}

impl DecodeOptions {
    /// Strict ITU-T X.691 mode (fail-fast with partial-tree preservation).
    #[inline]
    pub const fn strict() -> Self {
        Self {
            mode: DecodeMode::Strict,
        }
    }

    /// Tolerant fault-isolation mode (downgrades recoverable container/padding/trailing anomalies to warnings).
    #[inline]
    pub const fn tolerant() -> Self {
        Self {
            mode: DecodeMode::Tolerant,
        }
    }
}

/// Severity level for an individual [`DecodeDiagnostic`].
#[derive(Copy, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DiagnosticSeverity {
    /// Fatal decode error (or strict conformance violation).
    Error,
    /// Non-fatal anomaly isolated or tolerated under [`DecodeMode::Tolerant`].
    Warning,
}

/// High-level outcome of a diagnostic decode run.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DecodeStatus {
    /// PDU decoded to completion with zero `Error` diagnostics (may still carry `Warning`s in tolerant mode).
    Ok,
    /// Decoding stopped early with an `Error`, but a partial prefix tree and/or bit spans were recovered.
    Partial,
    /// Decoding failed immediately before any meaningful tree progress could be recorded.
    Failed,
}

/// Machine-readable classification of APER/UPER decoding failures and tolerant warnings.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum DecodeErrorKind {
    /// Bitstream ended before the required number of bits could be read.
    TruncatedBitstream {
        /// Number of bits required by the current ASN.1/X.691 read.
        #[serde(rename = "neededBits")]
        needed_bits: u32,
        /// Number of unread bits remaining in the active reader or bounded container.
        #[serde(rename = "remainingBits")]
        remaining_bits: u32,
    },
    /// Decoded value or constrained offset violated an ASN.1 value constraint.
    ConstraintViolation {
        /// Human-readable constraint failure detail.
        detail: String,
    },
    /// Decoded `CHOICE` alternative index fell outside schema bounds.
    InvalidChoiceIndex {
        /// Raw decoded alternative index.
        index: u64,
        /// Number of root alternatives defined in the schema.
        #[serde(rename = "rootCount")]
        root_count: u32,
        /// Whether the index was decoded from the extension branch.
        #[serde(rename = "isExtension")]
        is_extension: bool,
    },
    /// Decoded `ENUMERATED` index fell outside schema bounds.
    InvalidEnumIndex {
        /// Raw decoded enumeration wire index.
        index: u64,
        /// Number of root enumeration items defined in the schema.
        #[serde(rename = "rootCount")]
        root_count: u32,
    },
    /// Decoded length determinant violated schema `SIZE` bounds or overflowed limits.
    LengthOutOfBounds {
        /// Human-readable length error detail.
        detail: String,
    },
    /// Invalid X.691 §11.9.3.8 fragmentation multiplier (`m` outside `1..=4`).
    InvalidFragmentation {
        /// Decoded 6-bit fragmentation multiplier.
        multiplier: usize,
    },
    /// `OpenType` declared length did not match inner consumption or was zero.
    OpenTypeLengthMismatch {
        /// Total bits declared by the outer Open Type length determinant.
        #[serde(rename = "declaredBits")]
        declared_bits: u32,
        /// Bits consumed by inner decoding before failure or exit.
        #[serde(rename = "consumedBits")]
        consumed_bits: u32,
        /// Unread bits remaining inside the Open Type container.
        #[serde(rename = "remainingBits")]
        remaining_bits: u32,
    },
    /// Inner decode error isolated inside a bounded `OpenType`, extension addition, or `CONTAINING` container.
    OpenTypeInnerError {
        /// Inner failure detail.
        detail: String,
    },
    /// Non-zero APER alignment padding or trailing PDU padding bits.
    NonZeroPadding {
        /// Width of the padding field in bits (`1..=8`).
        #[serde(rename = "paddingBits")]
        padding_bits: u32,
        /// Raw non-zero bit pattern read from the wire.
        #[serde(rename = "rawValue")]
        raw_value: u64,
        /// `true` for APER octet-alignment padding (§11.1.4), `false` for trailing PDU padding (§11.1.3).
        #[serde(rename = "isAlignment")]
        is_alignment: bool,
    },
    /// Extra unread bytes/bits remained after decoding a complete outermost PDU.
    TrailingBytes {
        /// Number of unread trailing bits remaining.
        #[serde(rename = "extraBits")]
        extra_bits: u32,
        /// Expected octet-alignment pad bits (`0..=8`).
        #[serde(rename = "expectedPadBits")]
        expected_pad_bits: u32,
    },
    /// Invalid UTF-8 or restricted character-string alphabet encoding.
    InvalidCharacterEncoding {
        /// Character decoding error detail.
        detail: String,
    },
    /// Invalid BER-encoded `OBJECT IDENTIFIER`, `RELATIVE-OID`, or `REAL` payload.
    InvalidOidOrReal {
        /// OID/REAL decoding error detail.
        detail: String,
    },
    /// Nested ASN.1 decoding exceeded the safety recursion limit.
    RecursionLimitExceeded {
        /// Configured maximum nesting depth.
        #[serde(rename = "maxDepth")]
        max_depth: usize,
    },
    /// Uncategorized decoder error.
    Other {
        /// Human-readable error detail.
        detail: String,
    },
}

/// Single ASN.1 schema frame in the diagnostic call stack from root PDU down to the fault site.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiagnosticFrame {
    /// Arena [`NodeId`] index of this frame's node in the partial tree, if allocated.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub node_id: Option<u32>,
    /// ASN.1 member name, `SEQUENCE OF` element index (`"[0]"`), or root type name.
    pub field_name: String,
    /// Schema ASN.1 type name.
    pub type_name: String,
    /// ASN.1 type kind label (e.g. `"SEQUENCE"`, `"CHOICE"`, `"INTEGER"`).
    pub type_kind: String,
    /// Optional concise PER constraint summary (e.g. `"(0..255)"`, `"SIZE(1..256)"`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub constraint: Option<String>,
    /// Global PDU bit offset where decoding of this frame started.
    pub start_bit: u32,
}

/// Detailed diagnostic record produced during tracing decode.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DecodeDiagnostic {
    /// 0-based diagnostic sequence index matching `ValueKind::DecodeError::diag_index`.
    pub index: u32,
    /// Diagnostic severity (`error` or `warning`).
    pub severity: DiagnosticSeverity,
    /// Machine-readable error/warning classification.
    pub kind: DecodeErrorKind,
    /// Global PDU bit offset where the fault occurred.
    pub bit_offset: u32,
    /// Bit span length associated with this fault (`0` on abrupt EOF).
    pub bit_len: u32,
    /// Zero-based byte index (`bit_offset / 8`).
    pub byte_offset: usize,
    /// Bit offset within the byte (`0..=7`, MSB-first).
    pub bit_in_byte: u8,
    /// Active X.691 span role being decoded when the fault occurred.
    pub step_role: String,
    /// Relevant ITU-T X.691 specification clause (e.g. `"X.691 §11.1.4"`).
    pub x691_clause: String,
    /// Concise human-readable diagnostic summary.
    pub message: String,
    /// Description of what the schema / X.691 expected at this position.
    pub expected: String,
    /// Description of what was actually observed in the bitstream.
    pub actual: String,
    /// Optional actionable troubleshooting suggestion.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub suggestion: Option<String>,
    /// Full ASN.1 call stack from root PDU down to the fault site.
    pub path: Vec<DiagnosticFrame>,
    /// Optional `[start_bit, end_bit)` bounds of the enclosing `OpenType` / `CONTAINING` sub-reader.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub container_bounds: Option<(u32, u32)>,
    /// Arena [`NodeId`] index of the associated tree node or `DecodeError` placeholder.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub node_id: Option<u32>,
    /// True when this diagnostic occurred under strict mode on an anomaly that tolerant mode can isolate/warn.
    pub toleratable: bool,
}

/// Complete result returned by [`crate::TracerSession::decode_diagnostic`].
#[derive(Clone, Debug)]
pub struct DecodeReport {
    /// High-level decode status (`ok`, `partial`, or `failed`).
    pub status: DecodeStatus,
    /// Active decode mode (`strict` or `tolerant`) used for this run.
    pub mode: DecodeMode,
    /// Complete or partial [`ValueTree`] (present whenever at least the root or prefix decoded).
    pub tree: Option<ValueTree>,
    /// Furthest global bit position consumed during decoding.
    pub consumed_bits: u32,
    /// Total bit length of the input PDU (`bytes.len() * 8`).
    pub total_bits: u32,
    /// Ordered list of all errors and tolerant warnings recorded during decoding.
    pub diagnostics: Vec<DecodeDiagnostic>,
}

impl DecodeReport {
    /// Number of `Error`-level diagnostics.
    #[inline]
    pub fn error_count(&self) -> usize {
        self.diagnostics
            .iter()
            .filter(|d| d.severity == DiagnosticSeverity::Error)
            .count()
    }

    /// Number of `Warning`-level diagnostics.
    #[inline]
    pub fn warning_count(&self) -> usize {
        self.diagnostics
            .iter()
            .filter(|d| d.severity == DiagnosticSeverity::Warning)
            .count()
    }
}

/// Internal unwind token carrying an already-finalized partial subtree [`NodeId`] back up to
/// ancestor containers so the partial [`ValueTree`] remains completely linked.
#[derive(Debug)]
pub(crate) struct PartialUnwind {
    pub partial_node: Option<NodeId>,
    pub error: TracerError,
}

impl PartialUnwind {
    #[inline]
    pub fn raw(error: TracerError) -> Self {
        Self {
            partial_node: None,
            error,
        }
    }

    #[inline]
    pub fn with_node(node: NodeId, error: TracerError) -> Self {
        Self {
            partial_node: Some(node),
            error,
        }
    }
}

impl From<TracerError> for PartialUnwind {
    #[inline]
    fn from(error: TracerError) -> Self {
        Self::raw(error)
    }
}

/// Mutable diagnostic tracking context threaded through APER & UPER tracing decoders.
pub(crate) struct DecodeContext<'a> {
    pub mode: DecodeMode,
    pub tables: &'a IrTables<'a>,
    pub meta: DebugMeta<'a>,
    pub path_stack: Vec<DiagnosticFrame>,
    pub container_stack: Vec<(u32, u32)>,
    pub diagnostics: Vec<DecodeDiagnostic>,
    pub active_role: SpanRole,
    pub active_unwind_diag: Option<u32>,
    pub max_consumed_bits: u32,
}

impl<'a> DecodeContext<'a> {
    pub fn new(mode: DecodeMode, tables: &'a IrTables<'a>) -> Self {
        Self {
            mode,
            tables,
            meta: tables.debug.unwrap_or_else(DebugMeta::empty),
            path_stack: Vec::with_capacity(16),
            container_stack: Vec::with_capacity(8),
            diagnostics: Vec::new(),
            active_role: SpanRole::Value,
            active_unwind_diag: None,
            max_consumed_bits: 0,
        }
    }

    #[inline]
    pub fn is_tolerant(&self) -> bool {
        self.mode == DecodeMode::Tolerant
    }

    #[inline]
    pub fn update_consumed(&mut self, pos: u32) {
        if pos > self.max_consumed_bits {
            self.max_consumed_bits = pos;
        }
    }

    pub fn push_type_frame(
        &mut self,
        tid: TypeId,
        member_id: MemberId,
        seq_of_index: Option<usize>,
        start_bit: u32,
    ) {
        let type_name = self
            .meta
            .type_name(tid)
            .unwrap_or("<anonymous>")
            .to_owned();
        let field_name = if let Some(idx) = seq_of_index {
            format!("[{idx}]")
        } else if member_id.is_valid() {
            self.meta
                .member_name(member_id)
                .map(str::to_owned)
                .unwrap_or_else(|| type_name.clone())
        } else {
            type_name.clone()
        };
        let (type_kind, constraint) = describe_type_summary(self.tables, tid);
        self.path_stack.push(DiagnosticFrame {
            node_id: None,
            field_name,
            type_name,
            type_kind,
            constraint,
            start_bit,
        });
    }

    pub fn set_top_frame_node(&mut self, node_id: NodeId) {
        if let Some(top) = self.path_stack.last_mut() {
            top.node_id = Some(node_id.as_u32());
        }
    }

    #[inline]
    pub fn pop_frame(&mut self) {
        self.path_stack.pop();
    }

    #[inline]
    pub fn push_container(&mut self, start_bit: u32, end_bit: u32) {
        self.container_stack.push((start_bit, end_bit));
    }

    #[inline]
    pub fn pop_container(&mut self) {
        self.container_stack.pop();
    }

    #[inline]
    pub fn current_container(&self) -> Option<(u32, u32)> {
        self.container_stack.last().copied()
    }

    /// Records a structured diagnostic directly and returns its 0-based diagnostic index.
    #[allow(clippy::too_many_arguments)]
    pub fn push_diagnostic(
        &mut self,
        severity: DiagnosticSeverity,
        kind: DecodeErrorKind,
        bit_offset: u32,
        bit_len: u32,
        step_role: SpanRole,
        x691_clause: impl Into<String>,
        message: impl Into<String>,
        expected: impl Into<String>,
        actual: impl Into<String>,
        suggestion: Option<String>,
        node_id: Option<NodeId>,
        toleratable: bool,
    ) -> u32 {
        let index = self.diagnostics.len() as u32;
        self.diagnostics.push(DecodeDiagnostic {
            index,
            severity,
            kind,
            bit_offset,
            bit_len,
            byte_offset: (bit_offset / 8) as usize,
            bit_in_byte: (bit_offset % 8) as u8,
            step_role: role_name(step_role).to_owned(),
            x691_clause: x691_clause.into(),
            message: message.into(),
            expected: expected.into(),
            actual: actual.into(),
            suggestion,
            path: self.path_stack.clone(),
            container_bounds: self.current_container(),
            node_id: node_id.filter(|n| n.is_valid()).map(NodeId::as_u32),
            toleratable,
        });
        index
    }

    /// Records (once per unwind chain) a structured [`DecodeDiagnostic`] from a [`TracerError`],
    /// classifying message patterns, X.691 clauses, expected vs actual values, and bitstream context.
    pub fn record_tracer_error(
        &mut self,
        err: &TracerError,
        data: &[u8],
        total_bits: u32,
        node_id: Option<NodeId>,
    ) -> u32 {
        if let Some(existing) = self.active_unwind_diag {
            return existing;
        }
        let diag = classify_tracer_error(
            self.diagnostics.len() as u32,
            err,
            data,
            total_bits,
            self.active_role,
            &self.path_stack,
            self.current_container(),
            node_id,
        );
        let idx = diag.index;
        self.diagnostics.push(diag);
        self.active_unwind_diag = Some(idx);
        idx
    }

    /// Downgrades all diagnostics recorded at or after `from_index` to `Warning` when a bounded
    /// container (`OpenType`, extension addition, `CONTAINING`) is isolated in tolerant mode.
    pub fn downgrade_from_to_warning(&mut self, from_index: usize) {
        for diag in self.diagnostics.iter_mut().skip(from_index) {
            diag.severity = DiagnosticSeverity::Warning;
            diag.toleratable = true;
        }
        self.active_unwind_diag = None;
    }

    /// Updates `node_id` on an already-recorded diagnostic (e.g. after allocating its `DecodeError` node).
    pub fn attach_diag_node(&mut self, diag_index: u32, node_id: NodeId) {
        if let Some(d) = self.diagnostics.get_mut(diag_index as usize) {
            if d.node_id.is_none() && node_id.is_valid() {
                d.node_id = Some(node_id.as_u32());
            }
        }
    }
}

/// Stable string label for a [`SpanRole`].
pub fn role_name(role: SpanRole) -> &'static str {
    match role {
        SpanRole::Value => "value",
        SpanRole::PreambleBitmap => "opt_bitmap",
        SpanRole::ExtensionMarker => "ext_marker",
        SpanRole::ExtBitmapLength => "ext_bitmap_length",
        SpanRole::ExtBitmap => "ext_bitmap",
        SpanRole::ChoiceIndex => "choice_index",
        SpanRole::LengthDeterminant => "length",
        SpanRole::AlignmentPadding => "align_pad",
        SpanRole::OpenTypeLength => "open_type_length",
        SpanRole::FragmentLength => "fragment_length",
        SpanRole::TrailingPduPadding => "pdu_pad",
    }
}

/// Formats up to `max_bits` bits starting at `start_bit` as a binary string (e.g. `"01011001"`).
pub fn format_bits_window(data: &[u8], start_bit: u32, max_bits: u32) -> String {
    let total_bits = (data.len() as u32).saturating_mul(8);
    if start_bit >= total_bits || max_bits == 0 {
        return "<EOF>".to_owned();
    }
    let avail = (total_bits - start_bit).min(max_bits);
    let mut s = String::with_capacity(avail as usize + 4);
    for i in 0..avail {
        let pos = start_bit + i;
        let b = (data[(pos / 8) as usize] >> (7 - (pos % 8))) & 1;
        s.push(if b == 1 { '1' } else { '0' });
    }
    if total_bits - start_bit > max_bits {
        s.push_str("...");
    }
    s
}

/// Summarizes an IR type's kind and PER constraint for call-stack display.
fn describe_type_summary(tables: &IrTables<'_>, mut tid: TypeId) -> (String, Option<String>) {
    for _ in 0..16 {
        let Some(desc) = tables.aper_type(tid) else {
            return ("UNKNOWN".to_owned(), None);
        };
        let Some(kind) = desc.type_kind() else {
            return ("UNKNOWN".to_owned(), None);
        };
        if kind == TypeKind::Alias {
            let next = TypeId::new(desc.payload_start);
            if !next.is_valid() || next == tid {
                return ("ALIAS".to_owned(), None);
            }
            tid = next;
            continue;
        }
        let kind_str = match kind {
            TypeKind::Boolean => "BOOLEAN",
            TypeKind::Integer => "INTEGER",
            TypeKind::Enumerated => "ENUMERATED",
            TypeKind::Real => "REAL",
            TypeKind::BitString => "BIT STRING",
            TypeKind::OctetString => "OCTET STRING",
            TypeKind::Null => "NULL",
            TypeKind::Sequence => "SEQUENCE",
            TypeKind::SequenceOf => "SEQUENCE OF",
            TypeKind::Set => "SET",
            TypeKind::SetOf => "SET OF",
            TypeKind::Choice => "CHOICE",
            TypeKind::ObjectIdentifier => "OBJECT IDENTIFIER",
            TypeKind::RelativeOid => "RELATIVE-OID",
            TypeKind::OpenType => "OPEN TYPE",
            TypeKind::Utf8String => "UTF8String",
            TypeKind::PrintableString => "PrintableString",
            TypeKind::IA5String => "IA5String",
            TypeKind::VisibleString => "VisibleString",
            TypeKind::NumericString => "NumericString",
            TypeKind::BmpString => "BMPString",
            TypeKind::UniversalString => "UniversalString",
            TypeKind::External => "EXTERNAL",
            TypeKind::OtherString => "STRING",
            TypeKind::Alias => "ALIAS",
        }
        .to_owned();

        let ext = if desc.is_extensible() { ", ..." } else { "" };
        let regime = desc.regime();
        let constraint = match kind {
            TypeKind::Integer => match regime {
                Some(
                    vasn_ir::AperRegime::ZeroBits
                    | vasn_ir::AperRegime::ConstrainedBitField
                    | vasn_ir::AperRegime::OneOctetAligned
                    | vasn_ir::AperRegime::TwoOctetAligned
                    | vasn_ir::AperRegime::IndefiniteAligned,
                ) => crate::common::resolve_constrained_int_bounds(
                    tables,
                    desc.lb_or_aux,
                    desc.range_or_ub,
                    desc.payload_start,
                )
                .ok()
                .map(|(lb, ub)| format!("({lb}..{ub}{ext})")),
                Some(vasn_ir::AperRegime::SemiConstrained) => {
                    crate::common::resolve_semi_constrained_lb(
                        tables,
                        desc.lb_or_aux,
                        desc.payload_start,
                    )
                    .ok()
                    .map(|lb| format!("({lb}..MAX{ext})"))
                }
                _ => None,
            },
            TypeKind::BitString | TypeKind::OctetString | TypeKind::SequenceOf | TypeKind::SetOf => {
                match regime {
                    Some(
                        vasn_ir::AperRegime::FixedUnaligned
                        | vasn_ir::AperRegime::FixedAligned
                        | vasn_ir::AperRegime::VariableConstrained,
                    ) if desc.lb_or_aux >= 0 => {
                        let lb = desc.lb_or_aux;
                        let ub = i64::from(desc.range_or_ub);
                        if ub >= lb {
                            if lb == ub {
                                Some(format!("SIZE({lb}{ext})"))
                            } else {
                                Some(format!("SIZE({lb}..{ub}{ext})"))
                            }
                        } else {
                            None
                        }
                    }
                    Some(vasn_ir::AperRegime::SemiConstrained) if desc.lb_or_aux > 0 => {
                        Some(format!("SIZE({}..MAX{ext})", desc.lb_or_aux))
                    }
                    _ => None,
                }
            }
            TypeKind::Choice => Some(format!("{} root alts{ext}", desc.payload_count)),
            TypeKind::Enumerated => Some(format!("{} root items{ext}", desc.payload_count)),
            TypeKind::Sequence | TypeKind::Set => {
                Some(format!("{} root fields{ext}", desc.payload_count))
            }
            _ => None,
        };
        return (kind_str, constraint);
    }
    ("UNKNOWN".to_owned(), None)
}

#[allow(clippy::too_many_arguments)]
fn classify_tracer_error(
    index: u32,
    err: &TracerError,
    data: &[u8],
    total_bits: u32,
    active_role: SpanRole,
    path: &[DiagnosticFrame],
    container_bounds: Option<(u32, u32)>,
    node_id: Option<NodeId>,
) -> DecodeDiagnostic {
    let (bit_offset, raw_msg) = match err {
        TracerError::Decode {
            bit_offset,
            message,
        } => (*bit_offset, message.clone()),
        other => (0, other.to_string()),
    };
    let in_bounded_container = container_bounds.is_some();

    // Parse common structured error messages emitted across bits.rs / decode_aper.rs / decode_uper.rs.
    if let Some((needed, remaining)) = parse_eof_counts(&raw_msg) {
        let bit_len = remaining.min(total_bits.saturating_sub(bit_offset));
        let raw_bits = format_bits_window(data, bit_offset, remaining.clamp(1, 24));
        return DecodeDiagnostic {
            index,
            severity: DiagnosticSeverity::Error,
            kind: DecodeErrorKind::TruncatedBitstream {
                needed_bits: needed,
                remaining_bits: remaining,
            },
            bit_offset,
            bit_len,
            byte_offset: (bit_offset / 8) as usize,
            bit_in_byte: (bit_offset % 8) as u8,
            step_role: role_name(active_role).to_owned(),
            x691_clause: clause_for_role(active_role).to_owned(),
            message: raw_msg,
            expected: format!("at least {needed} bit(s) remaining"),
            actual: format!("{remaining} bit(s) remaining (next bits: {raw_bits})"),
            suggestion: Some(if in_bounded_container {
                "Bitstream ended inside an OpenType/CONTAINING container. Verify the outer length determinant or check if an earlier field shifted the bit cursor; switch to Tolerant mode to isolate this container and inspect subsequent IEs.".to_owned()
            } else {
                "PDU appears truncated, or an earlier length/preamble bit shifted the cursor forward. Click ancestor frames in the call stack to verify preceding lengths and OPTIONAL bitmaps.".to_owned()
            }),
            path: path.to_vec(),
            container_bounds,
            node_id: node_id.filter(|n| n.is_valid()).map(NodeId::as_u32),
            toleratable: in_bounded_container,
        };
    }

    if let Some((extra, expected_pad)) = parse_trailing_counts(&raw_msg) {
        return DecodeDiagnostic {
            index,
            severity: DiagnosticSeverity::Error,
            kind: DecodeErrorKind::TrailingBytes {
                extra_bits: extra,
                expected_pad_bits: expected_pad,
            },
            bit_offset,
            bit_len: extra,
            byte_offset: (bit_offset / 8) as usize,
            bit_in_byte: (bit_offset % 8) as u8,
            step_role: role_name(SpanRole::TrailingPduPadding).to_owned(),
            x691_clause: "X.691 §11.1.3.1".to_owned(),
            message: raw_msg,
            expected: format!("{expected_pad} trailing zero pad bit(s) to reach octet boundary"),
            actual: format!(
                "{extra} unconsumed bit(s) ({} extra byte(s))",
                extra.saturating_sub(expected_pad).div_ceil(8)
            ),
            suggestion: Some(
                "The outermost PDU decoded completely, but extra trailing bytes remain (common with transport padding or FCS). Switch to Tolerant mode to accept trailing bytes as a warning, or trim the trailing bytes in the Hex bar.".to_owned(),
            ),
            path: path.to_vec(),
            container_bounds,
            node_id: node_id.filter(|n| n.is_valid()).map(NodeId::as_u32),
            toleratable: true,
        };
    }

    if raw_msg.contains("constrained value offset") || raw_msg.contains("range") {
        let raw_bits = format_bits_window(data, bit_offset, 16);
        let is_choice = active_role == SpanRole::ChoiceIndex
            || path
                .last()
                .is_some_and(|f| f.type_kind == "CHOICE");
        let is_enum = path
            .last()
            .is_some_and(|f| f.type_kind == "ENUMERATED");
        let (kind, clause, suggestion) = if is_choice {
            let (idx, root_cnt) = parse_offset_ge_range(&raw_msg).unwrap_or((0, 0));
            (
                DecodeErrorKind::InvalidChoiceIndex {
                    index: idx,
                    root_count: root_cnt as u32,
                    is_extension: false,
                },
                "X.691 §23.6",
                "Decoded CHOICE alternative index exceeds the schema's root alternative count. Check extension marker or verify schema version matches the sender.",
            )
        } else if is_enum {
            let (idx, root_cnt) = parse_offset_ge_range(&raw_msg).unwrap_or((0, 0));
            (
                DecodeErrorKind::InvalidEnumIndex {
                    index: idx,
                    root_count: root_cnt as u32,
                },
                "X.691 §14.2",
                "Decoded ENUMERATED index is outside the schema's root enumeration range. Check if the sender uses a newer 3GPP release or if prior bits shifted.",
            )
        } else {
            (
                DecodeErrorKind::ConstraintViolation {
                    detail: raw_msg.clone(),
                },
                "X.691 §11.5.7",
                "Decoded constrained whole-number offset is outside the ASN.1 value/SIZE range. Inspect preceding fields in the call stack for bit misalignment.",
            )
        };
        return DecodeDiagnostic {
            index,
            severity: DiagnosticSeverity::Error,
            kind,
            bit_offset,
            bit_len: 8.min(total_bits.saturating_sub(bit_offset)),
            byte_offset: (bit_offset / 8) as usize,
            bit_in_byte: (bit_offset % 8) as u8,
            step_role: role_name(active_role).to_owned(),
            x691_clause: clause.to_owned(),
            message: raw_msg,
            expected: path
                .last()
                .and_then(|f| f.constraint.clone())
                .unwrap_or_else(|| "value within ASN.1 constraint bounds".to_owned()),
            actual: format!("bits at offset {bit_offset}: {raw_bits}"),
            suggestion: Some(suggestion.to_owned()),
            path: path.to_vec(),
            container_bounds,
            node_id: node_id.filter(|n| n.is_valid()).map(NodeId::as_u32),
            toleratable: in_bounded_container,
        };
    }

    if raw_msg.contains("fragmentation multiplier") {
        let mult = raw_msg
            .split("m=")
            .nth(1)
            .and_then(|s| s.split_whitespace().next())
            .and_then(|s| s.parse::<usize>().ok())
            .unwrap_or(0);
        return DecodeDiagnostic {
            index,
            severity: DiagnosticSeverity::Error,
            kind: DecodeErrorKind::InvalidFragmentation { multiplier: mult },
            bit_offset,
            bit_len: 8.min(total_bits.saturating_sub(bit_offset)),
            byte_offset: (bit_offset / 8) as usize,
            bit_in_byte: (bit_offset % 8) as u8,
            step_role: role_name(SpanRole::FragmentLength).to_owned(),
            x691_clause: "X.691 §11.9.3.8".to_owned(),
            message: raw_msg,
            expected: "fragment multiplier m in 1..=4 (16K..64K chunks)".to_owned(),
            actual: format!("m={mult} (bits: {})", format_bits_window(data, bit_offset, 8)),
            suggestion: Some(
                "Length byte started with 0b11 (fragmented length), but the low 6 bits are outside 1..=4. Often caused by cursor misalignment or APER/UPER mismatch.".to_owned(),
            ),
            path: path.to_vec(),
            container_bounds,
            node_id: node_id.filter(|n| n.is_valid()).map(NodeId::as_u32),
            toleratable: in_bounded_container,
        };
    }

    if raw_msg.contains("Open Type cannot have 0 octets") {
        return DecodeDiagnostic {
            index,
            severity: DiagnosticSeverity::Error,
            kind: DecodeErrorKind::OpenTypeLengthMismatch {
                declared_bits: 0,
                consumed_bits: 0,
                remaining_bits: 0,
            },
            bit_offset,
            bit_len: 8.min(total_bits.saturating_sub(bit_offset)),
            byte_offset: (bit_offset / 8) as usize,
            bit_in_byte: (bit_offset % 8) as u8,
            step_role: role_name(SpanRole::OpenTypeLength).to_owned(),
            x691_clause: "X.691 §11.2.1".to_owned(),
            message: raw_msg,
            expected: "Open Type length >= 1 octet (even empty types encode as 1 zero octet 0x00)".to_owned(),
            actual: "declared length = 0 octets".to_owned(),
            suggestion: Some(
                "ITU-T X.691 §11.2.1 forbids zero-length Open Types. Check the sender's OpenType length encoding or verify preceding field alignment.".to_owned(),
            ),
            path: path.to_vec(),
            container_bounds,
            node_id: node_id.filter(|n| n.is_valid()).map(NodeId::as_u32),
            toleratable: in_bounded_container,
        };
    }

    if raw_msg.contains("UTF8") || raw_msg.contains("Unicode") || raw_msg.contains("character") {
        return DecodeDiagnostic {
            index,
            severity: DiagnosticSeverity::Error,
            kind: DecodeErrorKind::InvalidCharacterEncoding {
                detail: raw_msg.clone(),
            },
            bit_offset,
            bit_len: 8.min(total_bits.saturating_sub(bit_offset)),
            byte_offset: (bit_offset / 8) as usize,
            bit_in_byte: (bit_offset % 8) as u8,
            step_role: role_name(SpanRole::Value).to_owned(),
            x691_clause: "X.691 §30".to_owned(),
            message: raw_msg,
            expected: "valid character string encoding per ASN.1 alphabet".to_owned(),
            actual: format!("bits: {}", format_bits_window(data, bit_offset, 16)),
            suggestion: Some(
                "Character bytes could not be decoded under the ASN.1 string type's alphabet/UTF-8 rules.".to_owned(),
            ),
            path: path.to_vec(),
            container_bounds,
            node_id: node_id.filter(|n| n.is_valid()).map(NodeId::as_u32),
            toleratable: in_bounded_container,
        };
    }

    if raw_msg.contains("OID") || raw_msg.contains("REAL") {
        return DecodeDiagnostic {
            index,
            severity: DiagnosticSeverity::Error,
            kind: DecodeErrorKind::InvalidOidOrReal {
                detail: raw_msg.clone(),
            },
            bit_offset,
            bit_len: 8.min(total_bits.saturating_sub(bit_offset)),
            byte_offset: (bit_offset / 8) as usize,
            bit_in_byte: (bit_offset % 8) as u8,
            step_role: role_name(SpanRole::Value).to_owned(),
            x691_clause: "X.691 §24".to_owned(),
            message: raw_msg,
            expected: "valid BER-encoded OBJECT IDENTIFIER / REAL octets".to_owned(),
            actual: format!("bits: {}", format_bits_window(data, bit_offset, 16)),
            suggestion: None,
            path: path.to_vec(),
            container_bounds,
            node_id: node_id.filter(|n| n.is_valid()).map(NodeId::as_u32),
            toleratable: in_bounded_container,
        };
    }

    if raw_msg.contains("maximum nesting depth") {
        return DecodeDiagnostic {
            index,
            severity: DiagnosticSeverity::Error,
            kind: DecodeErrorKind::RecursionLimitExceeded { max_depth: 128 },
            bit_offset,
            bit_len: 0,
            byte_offset: (bit_offset / 8) as usize,
            bit_in_byte: (bit_offset % 8) as u8,
            step_role: role_name(active_role).to_owned(),
            x691_clause: "X.691".to_owned(),
            message: raw_msg,
            expected: "nesting depth < 128".to_owned(),
            actual: "exceeded recursion safety guard".to_owned(),
            suggestion: Some(
                "Check for cyclic recursive ASN.1 types or corrupted extension bits causing runaway recursion.".to_owned(),
            ),
            path: path.to_vec(),
            container_bounds,
            node_id: node_id.filter(|n| n.is_valid()).map(NodeId::as_u32),
            toleratable: in_bounded_container,
        };
    }

    if raw_msg.contains("length") || raw_msg.contains("SIZE") {
        return DecodeDiagnostic {
            index,
            severity: DiagnosticSeverity::Error,
            kind: DecodeErrorKind::LengthOutOfBounds {
                detail: raw_msg.clone(),
            },
            bit_offset,
            bit_len: 8.min(total_bits.saturating_sub(bit_offset)),
            byte_offset: (bit_offset / 8) as usize,
            bit_in_byte: (bit_offset % 8) as u8,
            step_role: role_name(SpanRole::LengthDeterminant).to_owned(),
            x691_clause: "X.691 §11.9".to_owned(),
            message: raw_msg,
            expected: "valid length determinant within schema bounds".to_owned(),
            actual: format!("bits: {}", format_bits_window(data, bit_offset, 16)),
            suggestion: None,
            path: path.to_vec(),
            container_bounds,
            node_id: node_id.filter(|n| n.is_valid()).map(NodeId::as_u32),
            toleratable: in_bounded_container,
        };
    }

    DecodeDiagnostic {
        index,
        severity: DiagnosticSeverity::Error,
        kind: DecodeErrorKind::Other {
            detail: raw_msg.clone(),
        },
        bit_offset,
        bit_len: 8.min(total_bits.saturating_sub(bit_offset)),
        byte_offset: (bit_offset / 8) as usize,
        bit_in_byte: (bit_offset % 8) as u8,
        step_role: role_name(active_role).to_owned(),
        x691_clause: clause_for_role(active_role).to_owned(),
        message: raw_msg,
        expected: "valid ITU-T X.691 encoding".to_owned(),
        actual: format!("bits at offset {bit_offset}: {}", format_bits_window(data, bit_offset, 16)),
        suggestion: None,
        path: path.to_vec(),
        container_bounds,
        node_id: node_id.filter(|n| n.is_valid()).map(NodeId::as_u32),
        toleratable: in_bounded_container,
    }
}

fn clause_for_role(role: SpanRole) -> &'static str {
    match role {
        SpanRole::Value => "X.691 §11",
        SpanRole::PreambleBitmap => "X.691 §19.2",
        SpanRole::ExtensionMarker => "X.691 §19.1",
        SpanRole::ExtBitmapLength => "X.691 §19.8",
        SpanRole::ExtBitmap => "X.691 §19.7",
        SpanRole::ChoiceIndex => "X.691 §23.6",
        SpanRole::LengthDeterminant => "X.691 §11.9",
        SpanRole::AlignmentPadding => "X.691 §11.1.4",
        SpanRole::OpenTypeLength => "X.691 §11.2.2",
        SpanRole::FragmentLength => "X.691 §11.9.3.8",
        SpanRole::TrailingPduPadding => "X.691 §11.1.3.1",
    }
}

fn parse_eof_counts(msg: &str) -> Option<(u32, u32)> {
    // "unexpected end of bitstream: need {n} bits, only {rem} remaining"
    let after_need = msg.split("need ").nth(1)?;
    let needed = after_need.split_whitespace().next()?.parse::<u32>().ok()?;
    let after_only = msg.split("only ").nth(1)?;
    let remaining = after_only.split_whitespace().next()?.parse::<u32>().ok()?;
    Some((needed, remaining))
}

fn parse_trailing_counts(msg: &str) -> Option<(u32, u32)> {
    // "trailing unconsumed data: {rem} bits remaining after PDU end (expected {expected_pad} pad bits)"
    let after_colon = msg.split("trailing unconsumed data: ").nth(1)?;
    let rem = after_colon.split_whitespace().next()?.parse::<u32>().ok()?;
    let after_exp = msg.split("(expected ").nth(1)?;
    let exp = after_exp.split_whitespace().next()?.parse::<u32>().ok()?;
    Some((rem, exp))
}

fn parse_offset_ge_range(msg: &str) -> Option<(u64, u64)> {
    // "constrained value offset {offset} >= range {r}"
    let after_off = msg.split("offset ").nth(1)?;
    let off = after_off.split_whitespace().next()?.parse::<u64>().ok()?;
    let after_rng = msg.split("range ").nth(1)?;
    let rng = after_rng.split_whitespace().next()?.parse::<u64>().ok()?;
    Some((off, rng))
}
