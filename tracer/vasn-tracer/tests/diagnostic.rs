//! End-to-end tests for structured APER/UPER diagnostic decoding, partial-tree recovery,
//! strict vs tolerant mode (OpenType isolation, non-zero padding, trailing bytes), and formatting.

use std::path::PathBuf;

use vasn_tracer::{
    DecodeErrorKind, DecodeMode, DecodeOptions, DecodeStatus, DiagnosticSeverity, EncodingRule,
    OutputFormat, TracerSession, parse_hex_string,
};
use vasn_value::ValueKind;

fn workspace_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|p| p.parent())
        .expect("workspace root")
        .to_path_buf()
}

fn real_s1ap_session() -> TracerSession {
    let dir = workspace_root().join("vasn-desktop/src-tauri/resources/protocols/s1ap");
    let mut files: Vec<PathBuf> = std::fs::read_dir(&dir)
        .expect("read real 3GPP s1ap dir")
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().and_then(|s| s.to_str()) == Some("asn"))
        .collect();
    files.sort();
    TracerSession::from_files(&files).expect("compile real 3GPP s1ap")
}

fn rrc_mini_session() -> TracerSession {
    let file = workspace_root().join("tests/fixtures/rrc_mini.asn");
    TracerSession::from_files(&[file]).expect("compile rrc_mini")
}

/// Real Wireshark-verified 3-IE S1AP S1SetupRequest:
/// - IE[0]: id=59 (0x003B) Global-ENB-ID (8 bytes)
/// - IE[1]: id=64 (0x0040) SupportedTAs (7 bytes, payload at bytes 23..30)
/// - IE[2]: id=137 (0x0089) DefaultPagingDRX (1 byte = 0x40 -> v64)
const S1_SETUP_REQ_HEX: &str = "00 11 00 1F 00 00 03 00 3B 00 08 00 00 F1 10 00 \
                                00 01 90 00 40 00 07 00 00 00 40 00 F1 10 00 89 \
                                40 01 40";

#[test]
fn aper_truncated_s1ap_preserves_partial_tree_and_call_stack() {
    let session = real_s1ap_session();
    let root = session.require_type("S1AP-PDU").unwrap();
    let full_bytes = parse_hex_string(S1_SETUP_REQ_HEX).unwrap();
    assert_eq!(full_bytes.len(), 35);

    // Truncate last 6 bytes (midway through IE[1] SupportedTAs)
    let truncated = &full_bytes[..full_bytes.len() - 6];
    let report =
        session.decode_diagnostic(EncodingRule::Aper, root, truncated, DecodeOptions::strict());

    assert_eq!(report.status, DecodeStatus::Partial);
    assert_eq!(report.mode, DecodeMode::Strict);
    assert_eq!(report.error_count(), 1);
    assert_eq!(report.warning_count(), 0);
    assert!(report.consumed_bits > 0);
    assert_eq!(report.total_bits, (truncated.len() * 8) as u32);

    let diag = &report.diagnostics[0];
    assert_eq!(diag.severity, DiagnosticSeverity::Error);
    assert!(matches!(diag.kind, DecodeErrorKind::TruncatedBitstream { .. }));
    assert!(
        diag.path.iter().any(|f| f.field_name == "initiatingMessage"),
        "call stack should contain initiatingMessage: {:?}",
        diag.path
    );
    assert!(
        diag.path.iter().any(|f| f.field_name == "protocolIEs"),
        "call stack should contain protocolIEs: {:?}",
        diag.path
    );

    let partial_tree = report.tree.as_ref().expect("partial tree must be present");
    assert!(
        partial_tree.node_count() >= 5,
        "decoded prefix nodes must be preserved"
    );
    assert!(
        partial_tree
            .nodes()
            .iter()
            .any(|n| matches!(n.kind, ValueKind::DecodeError { diag_index: 0, .. })),
        "in-place DecodeError node must be attached"
    );

    // Partial tree must serialize cleanly to JSON, XML, and ASN.1 Value Notation!
    let json_out = session
        .format_tree(
            OutputFormat::Json,
            partial_tree,
            Some(EncodingRule::Aper),
            Some(truncated),
        )
        .expect("format partial JSON");
    assert!(json_out.contains("$decodeError"));
    let xml_out = session
        .format_tree(
            OutputFormat::Xml,
            partial_tree,
            Some(EncodingRule::Aper),
            Some(truncated),
        )
        .expect("format partial XML");
    assert!(xml_out.contains("DECODE-ERROR"));
    let asn1_out = session
        .format_tree(
            OutputFormat::Asn1,
            partial_tree,
            Some(EncodingRule::Aper),
            Some(truncated),
        )
        .expect("format partial ASN.1");
    assert!(asn1_out.contains("DECODE_ERROR"));
}

#[test]
fn aper_damaged_open_type_strict_stops_while_tolerant_isolates_and_decodes_following_ie() {
    let session = real_s1ap_session();
    let root = session.require_type("S1AP-PDU").unwrap();
    let mut bytes = parse_hex_string(S1_SETUP_REQ_HEX).unwrap();

    // Verify clean decode first
    let clean =
        session.decode_diagnostic(EncodingRule::Aper, root, &bytes, DecodeOptions::strict());
    assert_eq!(clean.status, DecodeStatus::Ok);
    assert!(clean.diagnostics.is_empty());

    // Corrupt IE[1] (SupportedTAs) inner payload at byte 23 (0x00 -> 0xFF):
    // claims huge item count inside a 7-byte OpenType (bytes 23..30, bits 184..240)!
    bytes[23] = 0xFF;

    // 1. Strict mode: stops inside IE[1], records Error (toleratable = true), does NOT decode IE[2]
    let strict_rep =
        session.decode_diagnostic(EncodingRule::Aper, root, &bytes, DecodeOptions::strict());
    assert_eq!(strict_rep.status, DecodeStatus::Partial);
    assert_eq!(strict_rep.error_count(), 1);
    assert!(
        strict_rep.diagnostics[0].toleratable,
        "error inside bounded OpenType must be marked toleratable"
    );
    assert_eq!(
        strict_rep.diagnostics[0].container_bounds,
        Some((23 * 8, 30 * 8)),
        "must report enclosing IE[1] OpenType bit bounds [184..240)"
    );

    // 2. Tolerant mode: isolates IE[1] as Warning, advances past IE[1]'s outer OpenType boundary,
    //    and decodes IE[2] (id=137, PagingDRX = v64) completely!
    let tol_rep =
        session.decode_diagnostic(EncodingRule::Aper, root, &bytes, DecodeOptions::tolerant());
    assert_eq!(tol_rep.status, DecodeStatus::Ok);
    assert_eq!(tol_rep.error_count(), 0);
    assert!(tol_rep.warning_count() >= 1);
    assert!(
        tol_rep
            .diagnostics
            .iter()
            .all(|d| d.severity == DiagnosticSeverity::Warning)
    );
    let tol_tree = tol_rep.tree.as_ref().expect("tolerant tree present");
    let tol_json = session
        .format_tree(
            OutputFormat::Json,
            tol_tree,
            Some(EncodingRule::Aper),
            Some(&bytes),
        )
        .expect("format tolerant JSON");
    assert!(
        tol_json.contains("v128") && tol_json.contains("137"),
        "Tolerant mode must skip damaged IE[1] OpenType and decode following IE[2] (id=137, v128): {tol_json}"
    );
    assert!(
        tol_json.contains("$decodeError"),
        "Damaged IE[1] should retain in-place $decodeError marker: {tol_json}"
    );
}

#[test]
fn aper_nonzero_alignment_padding_and_trailing_bytes_strict_error_vs_tolerant_warning() {
    let session = real_s1ap_session();
    let root = session.require_type("S1AP-PDU").unwrap();
    let valid = parse_hex_string(S1_SETUP_REQ_HEX).unwrap();

    // A) Non-zero alignment padding in byte 0 (bits 3..8 are APER octet-alignment padding before procedureCode!)
    let mut bad_pad = valid.clone();
    bad_pad[0] |= 0x05;
    let strict_pad =
        session.decode_diagnostic(EncodingRule::Aper, root, &bad_pad, DecodeOptions::strict());
    assert_eq!(strict_pad.status, DecodeStatus::Partial);
    assert_eq!(strict_pad.error_count(), 1);
    assert!(matches!(
        strict_pad.diagnostics[0].kind,
        DecodeErrorKind::NonZeroPadding {
            is_alignment: true,
            ..
        }
    ));
    assert!(strict_pad.diagnostics[0].toleratable);

    let tol_pad =
        session.decode_diagnostic(EncodingRule::Aper, root, &bad_pad, DecodeOptions::tolerant());
    assert_eq!(tol_pad.status, DecodeStatus::Ok);
    assert_eq!(tol_pad.error_count(), 0);
    assert_eq!(tol_pad.warning_count(), 1);
    assert_eq!(tol_pad.diagnostics[0].severity, DiagnosticSeverity::Warning);

    // B) Extra trailing bytes appended after complete PDU
    let mut extra = valid.clone();
    extra.extend_from_slice(&[0xDE, 0xAD]);
    let strict_trail =
        session.decode_diagnostic(EncodingRule::Aper, root, &extra, DecodeOptions::strict());
    assert_eq!(strict_trail.status, DecodeStatus::Partial);
    assert_eq!(strict_trail.error_count(), 1);
    assert!(matches!(
        strict_trail.diagnostics[0].kind,
        DecodeErrorKind::TrailingBytes { extra_bits: 16, .. }
    ));
    assert!(strict_trail.diagnostics[0].toleratable);
    assert!(strict_trail.tree.is_some());

    let tol_trail =
        session.decode_diagnostic(EncodingRule::Aper, root, &extra, DecodeOptions::tolerant());
    assert_eq!(tol_trail.status, DecodeStatus::Ok);
    assert_eq!(tol_trail.error_count(), 0);
    assert_eq!(tol_trail.warning_count(), 1);
    assert_eq!(tol_trail.diagnostics[0].severity, DiagnosticSeverity::Warning);
}

#[test]
fn uper_trailing_nonzero_pad_and_extra_bytes_strict_vs_tolerant() {
    let session = rrc_mini_session();
    let root = session.require_type("Mini-DL-DCCH-Message").unwrap();

    // Valid UPER PDU: 00 00 (2 bytes)
    let valid = parse_hex_string("00 00").unwrap();
    let ok = session.decode_diagnostic(EncodingRule::Uper, root, &valid, DecodeOptions::strict());
    assert_eq!(ok.status, DecodeStatus::Ok);

    // Append 1 extra trailing byte
    let mut extra = valid.clone();
    extra.push(0xAA);
    let strict_rep =
        session.decode_diagnostic(EncodingRule::Uper, root, &extra, DecodeOptions::strict());
    assert_eq!(strict_rep.status, DecodeStatus::Partial);
    assert_eq!(strict_rep.error_count(), 1);
    assert!(matches!(
        strict_rep.diagnostics[0].kind,
        DecodeErrorKind::TrailingBytes { .. }
    ));

    let tol_rep =
        session.decode_diagnostic(EncodingRule::Uper, root, &extra, DecodeOptions::tolerant());
    assert_eq!(tol_rep.status, DecodeStatus::Ok);
    assert_eq!(tol_rep.error_count(), 0);
    assert_eq!(tol_rep.warning_count(), 1);
    assert_eq!(tol_rep.diagnostics[0].severity, DiagnosticSeverity::Warning);
}
