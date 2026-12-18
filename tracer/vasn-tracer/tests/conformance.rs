//! End-to-end 3GPP (S1AP APER, LTE RRC UPER, NR RRC UPER) and ITU-T X.691 / VASN-JSON / XER /
//! ASN.1 Value conformance tests for `vasn-tracer`.

use std::path::{Path, PathBuf};

use serde_json::Value as JsonValue;
use vasn_tracer::{
    EncodingRule, OutputFormat, TracerSession, bytes_to_upper_hex, parse_hex_string,
};
use vasn_value::SpanRole;

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("workspace root")
        .to_path_buf()
}

/// Asserts complete contiguous bit coverage, O(log N) lookup on every bit, and bit-for-bit
/// round-trip across ALL 4 serialization formats (`Json`, `JsonSpans`, `Xml`, `Asn1`).
fn assert_full_roundtrip(
    session: &TracerSession,
    rule: EncodingRule,
    root_type: vasn_ir::TypeId,
    expected_bytes: &[u8],
) -> (vasn_value::ValueTree, JsonValue) {
    let tree = session
        .decode(rule, root_type, expected_bytes)
        .unwrap_or_else(|e| panic!("decode failed ({rule:?}): {e}"));

    assert_eq!(tree.validate_spans(), Ok(()), "span validation failed");
    assert!(
        tree.has_complete_coverage(),
        "incomplete bit coverage: total_bits={}, spans={:?}",
        tree.total_bits(),
        tree.spans()
    );

    // Every single bit in [0, total_bits) must resolve via O(log N) find_bit!
    for bit in 0..tree.total_bits() {
        let hit = tree
            .find_bit(bit)
            .unwrap_or_else(|| panic!("find_bit({bit}) returned None"));
        assert!(hit.entry().contains(bit));
    }
    assert!(tree.find_bit(tree.total_bits()).is_none());

    // Direct ValueTree re-encode must be bit-identical.
    let direct = session.encode(rule, root_type, &tree).expect("direct encode");
    assert_eq!(
        direct,
        expected_bytes,
        "direct re-encode mismatch:\n  expected: {}\n  actual:   {}",
        bytes_to_upper_hex(expected_bytes),
        bytes_to_upper_hex(&direct)
    );

    // Round-trip through all 4 formats!
    let json_str = session.to_vasn_json(&tree, false).expect("to_vasn_json");
    let json_val: JsonValue = serde_json::from_str(&json_str).expect("parse json");

    for fmt in [
        OutputFormat::Json,
        OutputFormat::JsonSpans,
        OutputFormat::Xml,
        OutputFormat::Asn1,
    ] {
        let rendered = session
            .format_tree(fmt, &tree, Some(rule), Some(expected_bytes))
            .unwrap_or_else(|e| panic!("format {fmt:?} failed: {e}"));
        let reparsed = session
            .parse_tree(fmt, root_type, &rendered)
            .unwrap_or_else(|e| panic!("parse {fmt:?} failed: {e}\nrendered:\n{rendered}"));
        let reencoded = session
            .encode(rule, root_type, &reparsed)
            .unwrap_or_else(|e| panic!("encode after {fmt:?} failed: {e}\nrendered:\n{rendered}"));
        assert_eq!(
            reencoded,
            expected_bytes,
            "round-trip mismatch via {fmt:?}:\n  expected: {}\n  actual:   {}\nrendered:\n{rendered}",
            bytes_to_upper_hex(expected_bytes),
            bytes_to_upper_hex(&reencoded),
        );
    }

    (tree, json_val)
}

// ============================================================================
// 1. REAL 3GPP S1AP, LTE RRC, AND NR RRC GOLDEN VECTORS (VERIFIED BY TSHARK 4.2.2)
// ============================================================================

#[test]
fn real_3gpp_s1ap_s1setup_request_aper_full_trace_and_3format_roundtrip() {
    let dir = workspace_root().join(".specs/3gpp/s1ap");
    if !dir.exists() {
        return;
    }
    let session = TracerSession::from_dir_or_files(&[&dir]).expect("compile S1AP specs");
    let tid = session.require_type("S1AP-PDU").expect("find S1AP-PDU");

    // Verified 35-byte S1AP S1SetupRequest golden vector from tests/tshark_harness/verify_tshark.py
    let hex = "0011001f000003003b00080000f11000000190004000070000004000f1100089400140";
    let bytes = parse_hex_string(hex).unwrap();
    assert_eq!(bytes.len(), 35);

    let (tree, json) = assert_full_roundtrip(&session, EncodingRule::Aper, tid, &bytes);
    assert_eq!(tree.total_bits(), 35 * 8);

    // Verify decoded S1AP structure & IOC-dispatched Open Types!
    let init = &json["initiatingMessage"];
    assert_eq!(init["procedureCode"], 17);
    assert_eq!(init["criticality"], "reject");

    let ies = init["value"]["protocolIEs"].as_array().expect("protocolIEs array");
    assert_eq!(ies.len(), 3);

    // IE 0: id = 59 (Global-ENB-ID)
    assert_eq!(ies[0]["id"], 59);
    assert_eq!(ies[0]["criticality"], "reject");
    assert_eq!(ies[0]["value"]["pLMNidentity"], "00F110");
    assert_eq!(
        ies[0]["value"]["eNB-ID"]["macroENB-ID"],
        "00000000000000011001"
    );

    // IE 1: id = 64 (SupportedTAs)
    assert_eq!(ies[1]["id"], 64);
    assert_eq!(ies[1]["criticality"], "reject");
    let tas = ies[1]["value"].as_array().expect("SupportedTAs array");
    assert_eq!(tas.len(), 1);
    assert_eq!(tas[0]["tAC"], "0001");
    assert_eq!(tas[0]["broadcastPLMNs"][0], "00F110");

    // IE 2: id = 137 (DefaultPagingDRX)
    assert_eq!(ies[2]["id"], 137);
    assert_eq!(ies[2]["criticality"], "ignore");
    assert_eq!(ies[2]["value"], "v128");

    // Verify spans JSON envelope contains expected structural roles (AlignmentPadding, OpenTypeLength, ChoiceIndex, etc.)
    let spans_json: JsonValue = serde_json::from_str(
        &session
            .to_vasn_json_detailed(&tree, true, Some(EncodingRule::Aper), Some(&bytes))
            .unwrap(),
    )
    .unwrap();
    assert_eq!(spans_json["$schema"], "vasn-json/v1+spans");
    assert_eq!(spans_json["encoding"], "APER");
    assert_eq!(spans_json["rootType"], "S1AP-PDU");
    assert_eq!(spans_json["totalBits"], 280);
    assert_eq!(spans_json["totalBytes"], 35);
    assert!(
        tree.spans()
            .iter()
            .any(|s| s.role == SpanRole::AlignmentPadding)
    );
    assert!(
        tree.spans()
            .iter()
            .any(|s| s.role == SpanRole::OpenTypeLength)
    );
    assert!(tree.spans().iter().any(|s| s.role == SpanRole::ChoiceIndex));
}

#[test]
fn real_3gpp_lte_rrc_ul_ccch_rrc_connection_request_uper_full_trace_and_roundtrip() {
    let dir = workspace_root().join(".specs/3gpp/lte-rrc");
    if !dir.exists() {
        return;
    }
    let session = TracerSession::from_dir_or_files(&[&dir]).expect("compile LTE RRC specs");
    let tid = session
        .require_type("UL-CCCH-Message")
        .expect("find UL-CCCH-Message");

    // Verified 6-byte LTE RRC RRCConnectionRequest golden vector
    let bytes = parse_hex_string("412deadbeef6").unwrap();
    assert_eq!(bytes.len(), 6);

    let (tree, json) = assert_full_roundtrip(&session, EncodingRule::Uper, tid, &bytes);
    assert_eq!(tree.total_bits(), 48);

    let req = &json["message"]["c1"]["rrcConnectionRequest"]["criticalExtensions"]["rrcConnectionRequest-r8"];
    assert_eq!(req["ue-Identity"]["s-TMSI"]["mmec"], "00010010");
    assert_eq!(
        req["ue-Identity"]["s-TMSI"]["m-TMSI"],
        "11011110101011011011111011101111"
    );
    assert_eq!(req["establishmentCause"], "mo-Signalling");
    assert_eq!(req["spare"], "0");
}

#[test]
fn real_3gpp_nr_rrc_ul_ccch_rrc_setup_request_uper_full_trace_and_roundtrip() {
    let dir = workspace_root().join(".specs/3gpp/nr-rrc");
    if !dir.exists() {
        return;
    }
    let session = TracerSession::from_dir_or_files(&[&dir]).expect("compile NR RRC specs");
    let tid = session
        .require_type("UL-CCCH-Message")
        .expect("find UL-CCCH-Message");

    // Verified 6-byte NR RRC RRCSetupRequest golden vector
    let bytes = parse_hex_string("154aaccef108").unwrap();
    assert_eq!(bytes.len(), 6);

    let (tree, json) = assert_full_roundtrip(&session, EncodingRule::Uper, tid, &bytes);
    assert_eq!(tree.total_bits(), 48);

    let req = &json["message"]["c1"]["rrcSetupRequest"]["rrcSetupRequest"];
    assert_eq!(
        req["ue-Identity"]["randomValue"],
        "010101001010101011001100111011110001000"
    );
    assert_eq!(req["establishmentCause"], "mo-Data");
    assert_eq!(req["spare"], "0");
}

// ============================================================================
// 2. WORKED SPEC-WIKI BIT-EXACT EXAMPLES (APER & UPER)
// ============================================================================

#[test]
fn spec_wiki_aper_worked_example2_exact_hex_and_spans() {
    // From docs/spec-wiki/x691-aper.md §8 Example 2: D0 01 00 AB CD 01 01 40
    let asn = r#"
        AperEx DEFINITIONS AUTOMATIC TAGS ::= BEGIN
        Demo ::= SEQUENCE {
            flag  BOOLEAN,
            big   INTEGER (0..1000000),
            tac   OCTET STRING (SIZE(2)),
            ...,
            ext1  ENUMERATED { a(0), b(1), c(2) } OPTIONAL
        }
        END
    "#;
    let session = TracerSession::from_sources(&[("aper_ex.asn", asn)]).unwrap();
    let tid = session.require_type("Demo").unwrap();

    let expected = parse_hex_string("D00100ABCD010140").unwrap();
    let (_, json) = assert_full_roundtrip(&session, EncodingRule::Aper, tid, &expected);
    assert_eq!(json["flag"], true);
    assert_eq!(json["big"], 256);
    assert_eq!(json["tac"], "ABCD");
    assert_eq!(json["ext1"], "b");
}

#[test]
fn spec_wiki_uper_worked_example1_ext_group_exact_hex() {
    // From docs/spec-wiki/x691-uper.md §6 Example 1: 8E 83 26 71 80 80 D0 00
    let asn = r#"
        UperEx DEFINITIONS AUTOMATIC TAGS ::= BEGIN
        RRCReconfigurationComplete ::= SEQUENCE {
            rrc-TransactionIdentifier INTEGER (0..3),
            criticalExtensions CHOICE {
                rrcReconfigurationComplete SEQUENCE {
                    lateNonCriticalExtension OCTET STRING OPTIONAL,
                    nonCriticalExtension     SEQUENCE {
                        uplinkTxDirectCurrentList SEQUENCE (SIZE(1..4)) OF INTEGER (0..3299) OPTIONAL,
                        ...,
                        [[
                            needForGapsInfoNR-r16 BOOLEAN OPTIONAL,
                            otherFlag-r16         INTEGER (0..7) OPTIONAL
                        ]]
                    } OPTIONAL
                },
                criticalExtensionsFuture SEQUENCE {}
            }
        }
        END
    "#;
    let session = TracerSession::from_sources(&[("uper_ex.asn", asn)]).unwrap();
    let tid = session.require_type("RRCReconfigurationComplete").unwrap();

    let expected = parse_hex_string("8E8326718080D000").unwrap();
    let (_, json) = assert_full_roundtrip(&session, EncodingRule::Uper, tid, &expected);
    assert_eq!(json["rrc-TransactionIdentifier"], 2);
    let nce = &json["criticalExtensions"]["rrcReconfigurationComplete"]["nonCriticalExtension"];
    assert_eq!(nce["uplinkTxDirectCurrentList"][0], 100);
    assert_eq!(nce["uplinkTxDirectCurrentList"][1], 3299);
    assert_eq!(nce["needForGapsInfoNR-r16"], true);
    assert!(nce.get("otherFlag-r16").is_none());
}

#[test]
fn spec_wiki_uper_containing_bit_string_vs_octet_string_and_empty_pdu() {
    // From docs/spec-wiki/x691-uper.md §6 Example 2:
    //   BIT STRING (CONTAINING Inner)   = 03 C0 (no inner octet pad -> 3 bits!)
    //   OCTET STRING (CONTAINING Inner) = 01 C0 (inner padded to 1 octet!)
    //   Empty InnerEmpty in BIT STRING  = 01 00 (1 zero bit!)
    //   Empty InnerEmpty in OCTET STRING= 01 00 (1 zero octet!)
    let asn = r#"
        ContainEx DEFINITIONS AUTOMATIC TAGS ::= BEGIN
        Inner ::= SEQUENCE { a BOOLEAN, b INTEGER (0..3) }
        InnerEmpty ::= SEQUENCE {}
        WrapBits ::= BIT STRING (CONTAINING Inner)
        WrapOctets ::= OCTET STRING (CONTAINING Inner)
        WrapEmptyBits ::= BIT STRING (CONTAINING InnerEmpty)
        WrapEmptyOctets ::= OCTET STRING (CONTAINING InnerEmpty)
        EmptyNull ::= NULL
        SingleInt ::= INTEGER (42..42)
        END
    "#;
    let session = TracerSession::from_sources(&[("contain.asn", asn)]).unwrap();

    let tid_wb = session.require_type("WrapBits").unwrap();
    let tid_wo = session.require_type("WrapOctets").unwrap();
    let tid_web = session.require_type("WrapEmptyBits").unwrap();
    let tid_weo = session.require_type("WrapEmptyOctets").unwrap();
    let tid_null = session.require_type("EmptyNull").unwrap();
    let tid_si = session.require_type("SingleInt").unwrap();

    let (t_wb, j_wb) =
        assert_full_roundtrip(&session, EncodingRule::Uper, tid_wb, &parse_hex_string("03C0").unwrap());
    assert_eq!(j_wb["$containing"]["a"], true);
    assert_eq!(j_wb["$containing"]["b"], 2);
    assert_eq!(t_wb.root().unwrap().as_bits().unwrap().1, 3);

    let (t_wo, j_wo) =
        assert_full_roundtrip(&session, EncodingRule::Uper, tid_wo, &parse_hex_string("01C0").unwrap());
    assert_eq!(j_wo["$containing"]["a"], true);
    assert_eq!(j_wo["$containing"]["b"], 2);
    assert_eq!(t_wo.root().unwrap().as_bytes().unwrap().len(), 1);

    // Empty InnerEmpty inside BIT STRING (1 bit) vs OCTET STRING (1 byte)
    let (t_web, _) =
        assert_full_roundtrip(&session, EncodingRule::Uper, tid_web, &parse_hex_string("0100").unwrap());
    assert_eq!(t_web.root().unwrap().as_bits().unwrap().1, 1);

    let (t_weo, _) =
        assert_full_roundtrip(&session, EncodingRule::Uper, tid_weo, &parse_hex_string("0100").unwrap());
    assert_eq!(t_weo.root().unwrap().as_bytes().unwrap().len(), 1);

    // Empty outermost PDU -> 0x00 in both APER and UPER (X.691 §11.1.3.1, §11.1.4)
    for rule in [EncodingRule::Aper, EncodingRule::Uper] {
        assert_full_roundtrip(&session, rule, tid_null, &[0x00]);
        assert_full_roundtrip(&session, rule, tid_si, &[0x00]);
    }
}

// ============================================================================
// 3. X.691 ALIGNMENT BOUNDARIES, FRAGMENTATION, STRINGS, UNKNOWN EXTENSIONS, BIGINT
// ============================================================================

#[test]
fn aper_alignment_boundaries_zero_length_bit_octet_char_and_integer_regimes() {
    let asn = r#"
        AlignEdge DEFINITIONS AUTOMATIC TAGS ::= BEGIN
        ZeroLenOct ::= SEQUENCE {
            pad BIT STRING (SIZE(3)),
            oct OCTET STRING (SIZE(0..10)),
            tail BOOLEAN
        }
        Bit16vs17 ::= SEQUENCE {
            b BOOLEAN,
            s16 BIT STRING (SIZE(16)),
            s17 BIT STRING (SIZE(17))
        }
        Oct2vs3 ::= SEQUENCE {
            b BOOLEAN,
            o2 OCTET STRING (SIZE(2)),
            o3 OCTET STRING (SIZE(3))
        }
        Ia5Boundary ::= SEQUENCE {
            b BOOLEAN,
            fixed2 IA5String (SIZE(2)),
            var12  IA5String (SIZE(1..2))
        }
        IntRegimes ::= SEQUENCE {
            b BOOLEAN,
            r255 INTEGER (0..254),
            b2 BOOLEAN,
            r256 INTEGER (0..255),
            r257 INTEGER (0..256),
            r65536 INTEGER (0..65535),
            r65537 INTEGER (0..65536),
            extRoot INTEGER (0..10, ...),
            extVal  INTEGER (0..10, ...),
            semi    INTEGER (100..MAX),
            uncon   INTEGER
        }
        END
    "#;
    let session = TracerSession::from_sources(&[("align.asn", asn)]).unwrap();

    // 1. Zero-length non-alignment (X.691 §11.9.3.3 Note 2):
    // pad = "101" (3b), oct = "" (len=0 in 4b = 0000, NO ALIGN!), tail = true (1b = 1) -> 101_0000_1 = 0xA1 (1 byte!)
    let tid_zl = session.require_type("ZeroLenOct").unwrap();
    let t_zero = session
        .from_vasn_json(tid_zl, r#"{"pad": "101", "oct": "", "tail": true}"#)
        .unwrap();
    let enc_zero = session.encode(EncodingRule::Aper, tid_zl, &t_zero).unwrap();
    assert_eq!(enc_zero, vec![0xA1], "zero-length OCTET STRING must NOT align!");
    assert_full_roundtrip(&session, EncodingRule::Aper, tid_zl, &enc_zero);

    // Same type with 1-byte oct = "FF": pad="101"(3b) + len=1(0001,4b) + align(0,1b) = 0xA2, 0xFF, tail=1(0x80)!
    let t_one = session
        .from_vasn_json(tid_zl, r#"{"pad": "101", "oct": "FF", "tail": true}"#)
        .unwrap();
    let enc_one = session.encode(EncodingRule::Aper, tid_zl, &t_one).unwrap();
    assert_eq!(enc_one, vec![0xA2, 0xFF, 0x80]);
    assert_full_roundtrip(&session, EncodingRule::Aper, tid_zl, &enc_one);

    // 2. BIT STRING (SIZE(16)) unaligned vs (SIZE(17)) aligned:
    // b=1 (1b) + s16="1010101010101010" (16b unaligned -> ends at bit 17) + align(7b) -> byte 3 + s17(17b) + pad(7b) = 6 bytes!
    let tid_b16 = session.require_type("Bit16vs17").unwrap();
    let t_b16 = session
        .from_vasn_json(
            tid_b16,
            r#"{"b": true, "s16": "1010101010101010", "s17": "11111111000000001"}"#,
        )
        .unwrap();
    let enc_b16 = session.encode(EncodingRule::Aper, tid_b16, &t_b16).unwrap();
    // bit0=1, bits1..17=0xAAAA -> B0=1_1010101=0xD5, B1=01010101=0x55, B2=0_0000000=0x00, B3=0xFF, B4=0x00, B5=0x80
    assert_eq!(enc_b16, vec![0xD5, 0x55, 0x00, 0xFF, 0x00, 0x80]);
    assert_full_roundtrip(&session, EncodingRule::Aper, tid_b16, &enc_b16);

    // 3. OCTET STRING (SIZE(2)) unaligned vs (SIZE(3)) aligned:
    let tid_o2 = session.require_type("Oct2vs3").unwrap();
    let t_o2 = session
        .from_vasn_json(tid_o2, r#"{"b": true, "o2": "ABCD", "o3": "010203"}"#)
        .unwrap();
    let enc_o2 = session.encode(EncodingRule::Aper, tid_o2, &t_o2).unwrap();
    // b=1 + 0xABCD (16b unaligned) -> 1_1010101 1_1100110 1_0000000 = D5 E6 80, then 01 02 03!
    assert_eq!(enc_o2, vec![0xD5, 0xE6, 0x80, 0x01, 0x02, 0x03]);
    assert_full_roundtrip(&session, EncodingRule::Aper, tid_o2, &enc_o2);

    // 4. IA5String (SIZE(2)) UNALIGNED vs (SIZE(1..2)) ALIGNED (X.691 §30.5.6 vs §30.5.7):
    let tid_ia5 = session.require_type("Ia5Boundary").unwrap();
    let t_ia5 = session
        .from_vasn_json(tid_ia5, r#"{"b": true, "fixed2": "AB", "var12": "C"}"#)
        .unwrap();
    let enc_ia5 = session.encode(EncodingRule::Aper, tid_ia5, &t_ia5).unwrap();
    // b=1 (bit 0) + "AB" (0x41, 0x42 unaligned, bits 1..17) + var12 len=1 (0 in 1b, bit 17)
    // + align 6 zero bits (bits 18..24) + "C" (0x43, bits 24..32)!
    // 1_0100000 1_0100001 0_0_000000 01000011 = A0 A1 00 43!
    assert_eq!(enc_ia5, vec![0xA0, 0xA1, 0x00, 0x43]);
    assert_full_roundtrip(&session, EncodingRule::Aper, tid_ia5, &enc_ia5);
    // Also verify UPER (7-bit IA5String, zero alignment!)
    let enc_ia5_u = session.encode(EncodingRule::Uper, tid_ia5, &t_ia5).unwrap();
    assert_full_roundtrip(&session, EncodingRule::Uper, tid_ia5, &enc_ia5_u);

    // 5. All APER & UPER integer boundary regimes!
    let tid_ir = session.require_type("IntRegimes").unwrap();
    let t_ir = session
        .from_vasn_json(
            tid_ir,
            r#"{
                "b": true,
                "r255": 254,
                "b2": true,
                "r256": 255,
                "r257": 256,
                "r65536": 65535,
                "r65537": 65536,
                "extRoot": 5,
                "extVal": -500,
                "semi": 100000,
                "uncon": -129
            }"#,
        )
        .unwrap();
    for rule in [EncodingRule::Aper, EncodingRule::Uper] {
        let enc = session.encode(rule, tid_ir, &t_ir).unwrap();
        assert_full_roundtrip(&session, rule, tid_ir, &enc);
    }
}

#[test]
fn fragmentation_16k_32k_64k_and_exact_multiple_terminator_aper_and_uper() {
    let asn = r#"
        FragTest DEFINITIONS AUTOMATIC TAGS ::= BEGIN
        BigOctets ::= OCTET STRING
        BigBits   ::= BIT STRING
        BigList   ::= SEQUENCE OF INTEGER (0..255)
        END
    "#;
    let session = TracerSession::from_sources(&[("frag.asn", asn)]).unwrap();
    let tid_oct = session.require_type("BigOctets").unwrap();
    let tid_bit = session.require_type("BigBits").unwrap();
    let tid_lst = session.require_type("BigList").unwrap();

    // Exact 16K (16384), 32K (32768), 64K (65536), and 64K+1 (65537) octet strings!
    for &n in &[16_384usize, 32_768, 65_536, 65_537] {
        let payload: Vec<u8> = (0..n).map(|i| (i & 0xFF) as u8).collect();
        let mut b = vasn_value::ValueBuilder::new();
        let root = b.push_octet_string(tid_oct, vasn_ir::MemberId::INVALID, &payload, None);
        let tree = b.build(Some(root), 0).unwrap();

        for rule in [EncodingRule::Aper, EncodingRule::Uper] {
            let wire = session.encode(rule, tid_oct, &tree).unwrap();
            // Verify fragmentation header + exact-multiple 0x00 terminator!
            match n {
                16_384 => {
                    assert_eq!(wire[0], 0xC1);
                    assert_eq!(wire[1 + 16_384], 0x00);
                    assert_eq!(wire.len(), 1 + 16_384 + 1);
                }
                32_768 => {
                    assert_eq!(wire[0], 0xC2);
                    assert_eq!(wire[1 + 32_768], 0x00);
                    assert_eq!(wire.len(), 1 + 32_768 + 1);
                }
                65_536 => {
                    assert_eq!(wire[0], 0xC4);
                    assert_eq!(wire[1 + 65_536], 0x00);
                    assert_eq!(wire.len(), 1 + 65_536 + 1);
                }
                65_537 => {
                    assert_eq!(wire[0], 0xC4);
                    assert_eq!(wire[1 + 65_536], 0x01);
                    assert_eq!(wire.len(), 1 + 65_536 + 1 + 1);
                }
                _ => unreachable!(),
            }
            let decoded = session.decode(rule, tid_oct, &wire).unwrap();
            assert!(decoded.has_complete_coverage());
            assert_eq!(decoded.root().unwrap().as_bytes().unwrap(), payload.as_slice());
            assert!(
                decoded
                    .spans()
                    .iter()
                    .any(|s| s.role == SpanRole::FragmentLength)
            );
        }
    }

    // Fragmented BIT STRING (exact 16384 bits = 2048 bytes -> 0xC1 + 2048B + 0x00)
    let bit_payload = vec![0xA5u8; 2048];
    let mut bb = vasn_value::ValueBuilder::new();
    let broot = bb.push_bit_string(tid_bit, vasn_ir::MemberId::INVALID, &bit_payload, 16_384, None);
    let btree = bb.build(Some(broot), 0).unwrap();
    for rule in [EncodingRule::Aper, EncodingRule::Uper] {
        let wire = session.encode(rule, tid_bit, &btree).unwrap();
        assert_eq!(wire.len(), 1 + 2048 + 1);
        assert_eq!(wire[0], 0xC1);
        assert_eq!(wire[2049], 0x00);
        let dec = session.decode(rule, tid_bit, &wire).unwrap();
        assert!(dec.has_complete_coverage());
        assert_eq!(dec.root().unwrap().as_bits().unwrap(), (bit_payload.as_slice(), 16_384));
    }

    // Fragmented SEQUENCE OF (exact 16384 elements -> 0xC1 + 16384B + 0x00)
    let elem_tid = vasn_ir::TypeId::new(session.tables().aper_type(tid_lst).unwrap().payload_start);
    let mut lb = vasn_value::ValueBuilder::new();
    let lroot = lb.begin_sequence_of(tid_lst, vasn_ir::MemberId::INVALID);
    let mut eids = Vec::with_capacity(16_384);
    for i in 0..16_384i128 {
        eids.push(lb.push_int(elem_tid, vasn_ir::MemberId::INVALID, i & 0xFF));
    }
    lb.finish_sequence_of(lroot, &eids);
    let ltree = lb.build(Some(lroot), 0).unwrap();
    for rule in [EncodingRule::Aper, EncodingRule::Uper] {
        let wire = session.encode(rule, tid_lst, &ltree).unwrap();
        assert_eq!(wire[0], 0xC1);
        assert_eq!(*wire.last().unwrap(), 0x00);
        let dec = session.decode(rule, tid_lst, &wire).unwrap();
        assert!(dec.has_complete_coverage());
        assert_eq!(dec.root().unwrap().child_count(), 16_384);
    }
}

#[test]
fn numeric_string_compaction_custom_alphabet_utf8_real_oid_and_set() {
    let asn = r#"
        RichTypes DEFINITIONS AUTOMATIC TAGS ::= BEGIN
        HexAlpha ::= VisibleString (FROM ("0".."9" | "A".."F")) (SIZE (4))
        RichPdu ::= SEQUENCE {
            num   NumericString (SIZE (4)),
            hex   HexAlpha,
            utf8  UTF8String,
            oid   OBJECT IDENTIFIER,
            roid  RELATIVE-OID,
            rZero REAL,
            rNeg0 REAL,
            rInf  REAL,
            rNInf REAL,
            rNan  REAL,
            rPi   REAL,
            longBits BIT STRING (SIZE (72)),
            mySet SET {
                b [2] INTEGER (0..7),
                a [0] BOOLEAN,
                c [1] INTEGER (0..7)
            }
        }
        END
    "#;
    let session = TracerSession::from_sources(&[("rich.asn", asn)]).unwrap();
    let tid = session.require_type("RichPdu").unwrap();

    let input_json = r#"{
        "num": "019 ",
        "hex": "A9F0",
        "utf8": "Hello 3GPP \u4e16\u754c",
        "oid": "1.2.840.113549.1.1.1",
        "roid": "840.113549.1",
        "rZero": 0,
        "rNeg0": "-0",
        "rInf": "INF",
        "rNInf": "-INF",
        "rNan": "NaN",
        "rPi": 3.125,
        "longBits": {"hex": "DEADBEEFCAFEBABE12", "bitLen": 72},
        "mySet": {"a": true, "c": 5, "b": 3}
    }"#;

    let tree = session.from_vasn_json(tid, input_json).unwrap();
    for rule in [EncodingRule::Aper, EncodingRule::Uper] {
        let wire = session.encode(rule, tid, &tree).unwrap();
        let (_, rt_json) = assert_full_roundtrip(&session, rule, tid, &wire);
        assert_eq!(rt_json["num"], "019 ");
        assert_eq!(rt_json["hex"], "A9F0");
        assert_eq!(rt_json["utf8"], "Hello 3GPP 世界");
        assert_eq!(rt_json["oid"], "1.2.840.113549.1.1.1");
        assert_eq!(rt_json["roid"], "840.113549.1");
        assert_eq!(rt_json["rZero"], 0);
        assert_eq!(rt_json["rNeg0"], "-0");
        assert_eq!(rt_json["rInf"], "INF");
        assert_eq!(rt_json["rNInf"], "-INF");
        assert_eq!(rt_json["rNan"], "NaN");
        assert_eq!(rt_json["rPi"], 3.125);
        // >64-bit BIT STRING canonical emit MUST be {"hex": ..., "bitLen": 72}
        assert_eq!(rt_json["longBits"]["hex"], "DEADBEEFCAFEBABE12");
        assert_eq!(rt_json["longBits"]["bitLen"], 72);
        assert_eq!(rt_json["mySet"]["a"], true);
        assert_eq!(rt_json["mySet"]["c"], 5);
        assert_eq!(rt_json["mySet"]["b"], 3);
    }

    // Verify NumericString 4-bit compaction directly: " 09" -> indices 0, 1, 10 -> 0000 0001 1010 (+0000 pad) = 01 A0!
    let asn_num = r#"
        NumOnly DEFINITIONS AUTOMATIC TAGS ::= BEGIN
        N ::= NumericString (SIZE (3))
        END
    "#;
    let s_num = TracerSession::from_sources(&[("num.asn", asn_num)]).unwrap();
    let tid_n = s_num.require_type("N").unwrap();
    let tn = s_num.from_vasn_json(tid_n, r#"" 09""#).unwrap();
    assert_eq!(s_num.encode(EncodingRule::Aper, tid_n, &tn).unwrap(), vec![0x01, 0xA0]);
    assert_eq!(s_num.encode(EncodingRule::Uper, tid_n, &tn).unwrap(), vec![0x01, 0xA0]);
}

#[test]
fn lossless_unknown_extensions_choice_enum_open_type_and_bigint_precision() {
    let asn = r#"
        Lossless DEFINITIONS AUTOMATIC TAGS ::= BEGIN
        MY-IE ::= CLASS {
            &id INTEGER (0..65535) UNIQUE,
            &Value
        } WITH SYNTAX { ID &id TYPE &Value }

        KnownIEs MY-IE ::= {
            { ID 1 TYPE INTEGER (0..255) },
            ...
        }

        ExtEnum ::= ENUMERATED { alpha(0), beta(1), ... }
        ExtChoice ::= CHOICE { c0 BOOLEAN, ... }
        Pdu ::= SEQUENCE {
            safeMax  INTEGER,
            overSafe INTEGER,
            hugePos  INTEGER,
            hugeNeg  INTEGER,
            wideU64  INTEGER (0..18446744073709551615),
            e        ExtEnum,
            ch       ExtChoice,
            ieId     MY-IE.&id ({KnownIEs}),
            ieVal    MY-IE.&Value ({KnownIEs}{@ieId}),
            ...,
            knownExt INTEGER (0..7) OPTIONAL
        }
        END
    "#;
    let session = TracerSession::from_sources(&[("lossless.asn", asn)]).unwrap();
    let tid = session.require_type("Pdu").unwrap();

    // Test:
    // - safeMax = 2^53 - 1 (emitted as JSON Number!)
    // - overSafe = 2^53 (emitted as JSON String!)
    // - hugePos = 2^200 + 12345 (BigInt > i128!)
    // - hugeNeg = -(2^200 + 67890) (negative BigInt < i128::MIN!)
    // - wideU64 = u64::MAX (WideRangeEntry!)
    // - e = unknown enum ext index 5
    // - ch = unknown choice ext index 3 with rawHex "A012"
    // - ieId = 9999 (unknown IE!) with rawHex "4001FF"
    // - knownExt = 6 PLUS unknown trailing sequence extension at index 2 (bitmapLen = 4, trailing 0 at index 3!)
    let input_json = r#"{
        "safeMax": 9007199254740991,
        "overSafe": "9007199254740992",
        "hugePos": "1606938044258990275541962092341162602522202993782792835301388345",
        "hugeNeg": "-1606938044258990275541962092341162602522202993782792835301443890",
        "wideU64": "18446744073709551615",
        "e": { "$ext": 5 },
        "ch": { "$ext": { "index": 3, "rawHex": "A012" } },
        "ieId": 9999,
        "ieVal": { "$rawHex": "4001FF", "$bitLen": 24 },
        "knownExt": 6,
        "$unknownExtensions": {
            "bitmapLen": 4,
            "entries": [
                { "index": 2, "rawHex": "804F" }
            ]
        }
    }"#;

    let tree = session.from_vasn_json(tid, input_json).unwrap();
    for rule in [EncodingRule::Aper, EncodingRule::Uper] {
        let wire = session.encode(rule, tid, &tree).unwrap();
        let (_, rt_json) = assert_full_roundtrip(&session, rule, tid, &wire);

        // Safe integer range boundary check (docs/vasn-json-spec.md §2.3)
        assert!(rt_json["safeMax"].is_number(), "2^53 - 1 must be JSON Number");
        assert_eq!(rt_json["safeMax"], 9_007_199_254_740_991i64);
        assert!(rt_json["overSafe"].is_string(), "2^53 must be JSON String");
        assert_eq!(rt_json["overSafe"], "9007199254740992");
        assert_eq!(
            rt_json["hugePos"],
            "1606938044258990275541962092341162602522202993782792835301388345"
        );
        assert_eq!(
            rt_json["hugeNeg"],
            "-1606938044258990275541962092341162602522202993782792835301443890"
        );
        assert_eq!(rt_json["wideU64"], "18446744073709551615");

        // Lossless unknown extensions & Open Type
        assert_eq!(rt_json["e"]["$ext"], 5);
        assert_eq!(rt_json["ch"]["$ext"]["index"], 3);
        assert_eq!(rt_json["ch"]["$ext"]["rawHex"], "A012");
        assert_eq!(rt_json["ieVal"]["$rawHex"], "4001FF");
        assert_eq!(rt_json["ieVal"]["$bitLen"], 24);
        assert_eq!(rt_json["knownExt"], 6);
        assert_eq!(rt_json["$unknownExtensions"]["bitmapLen"], 4);
        assert_eq!(rt_json["$unknownExtensions"]["entries"][0]["index"], 2);
        assert_eq!(rt_json["$unknownExtensions"]["entries"][0]["rawHex"], "804F");
    }
}

#[test]
fn outer_parent_at_dot_dot_ioc_resolution_s1ap_mini() {
    let dir = workspace_root().join("tests/fixtures/x681_x682_x683_s1ap_mini");
    if !dir.exists() {
        return;
    }
    let session = TracerSession::from_files(&[
        dir.join("Mini-Common.asn"),
        dir.join("Mini-Containers.asn"),
        dir.join("Mini-PDU.asn"),
    ])
    .expect("compile s1ap_mini");

    let tid = session
        .require_type("MiniAuditWrapper")
        .expect("find MiniAuditWrapper");
    let json_in = r#"{
        "procedureCode": 1,
        "envelope": {
            "auditTag": "CAFE",
            "payload": {
                "protocolIEs": [
                    {
                        "id": 10,
                        "criticality": "reject",
                        "value": "00010010001101000101"
                    },
                    {
                        "id": 11,
                        "criticality": "ignore",
                        "value": "gNodeB-Mini-01"
                    }
                ]
            }
        }
    }"#;
    let tree = session.from_vasn_json(tid, json_in).expect("parse MiniAuditWrapper");
    let wire = session
        .encode(EncodingRule::Aper, tid, &tree)
        .expect("encode MiniAuditWrapper");
    let (_, rt_json) = assert_full_roundtrip(&session, EncodingRule::Aper, tid, &wire);
    assert_eq!(rt_json["procedureCode"], 1);
    assert_eq!(rt_json["envelope"]["auditTag"], "CAFE");
    assert_eq!(
        rt_json["envelope"]["payload"]["protocolIEs"][0]["value"],
        "00010010001101000101"
    );
    assert_eq!(
        rt_json["envelope"]["payload"]["protocolIEs"][1]["value"],
        "gNodeB-Mini-01"
    );
}

// ============================================================================
// 4. ADVERSARIAL RED-TEAM REGRESSION TESTS (HIGH-2 & MEDIUM-3)
// ============================================================================

#[test]
fn reject_malicious_deep_recursion_without_stack_overflow() {
    let asn = r#"
        RecDos DEFINITIONS AUTOMATIC TAGS ::= BEGIN
        RecNode ::= SEQUENCE {
            child RecNode OPTIONAL
        }
        END
    "#;
    let session = TracerSession::from_sources(&[("rec_dos.asn", asn)]).unwrap();
    let tid = session.require_type("RecNode").unwrap();

    // 16 KB of 0xFF would recurse 131,072 levels deep if unbounded -> must cleanly return Err!
    let malicious = vec![0xFFu8; 16_384];
    for rule in [EncodingRule::Aper, EncodingRule::Uper] {
        let err = session
            .decode(rule, tid, &malicious)
            .expect_err(&format!("{rule:?} decode must reject 16KB 0xFF deep recursion"));
        let msg = err.to_string();
        assert!(
            msg.contains("maximum nesting depth"),
            "expected nesting depth error for {rule:?}, got: {msg}"
        );
    }

    // Also verify encoder depth guard on a synthetically constructed 70-level deep ValueTree.
    let desc = *session.tables().aper_type(tid).unwrap();
    let child_mid = vasn_ir::MemberId::new(desc.payload_start);
    let mut builder = vasn_value::ValueBuilder::new();
    let mut current = builder.begin_sequence(tid, child_mid);
    builder.finish_sequence(current, &[], 0, &[]);
    for lvl in 0..70 {
        let mid = if lvl == 69 {
            vasn_ir::MemberId::INVALID
        } else {
            child_mid
        };
        let parent = builder.begin_sequence(tid, mid);
        builder.finish_sequence(parent, &[current], 0, &[]);
        current = parent;
    }
    let deep_tree = builder.build(Some(current), 0).unwrap();
    for rule in [EncodingRule::Aper, EncodingRule::Uper] {
        let err = session
            .encode(rule, tid, &deep_tree)
            .expect_err(&format!("{rule:?} encode must reject >64-level deep ValueTree"));
        assert!(
            err.to_string().contains("maximum nesting depth"),
            "expected nesting depth encode error for {rule:?}, got: {err}"
        );
    }
}

#[test]
fn reject_large_normally_small_ext_bitmap_length_zero() {
    // X.691 §11.9.3.4 / §11.9.4.2: normally small length is strictly n >= 1.
    // Bit layout for ExtSeq with ext_bit=1, a=false(0), is_large=1, unconstrained Final(0):
    //   APER: bit0=1 (ext), bit1=0 (a), bit2=1 (is_large), bits3..7=00000 (align), byte1=0x00 (Final(0)) => [0xA0, 0x00]
    //   UPER: bit0=1 (ext), bit1=0 (a), bit2=1 (is_large), bits3..10=00000000 (Final(0)), pad=00000     => [0xA0, 0x00]
    let asn = r#"
        ExtZero DEFINITIONS AUTOMATIC TAGS ::= BEGIN
        ExtSeq ::= SEQUENCE {
            a BOOLEAN,
            ...,
            e1 INTEGER (0..7) OPTIONAL
        }
        END
    "#;
    let session = TracerSession::from_sources(&[("ext_zero.asn", asn)]).unwrap();
    let tid = session.require_type("ExtSeq").unwrap();

    let bad_bytes = [0xA0u8, 0x00u8];
    for rule in [EncodingRule::Aper, EncodingRule::Uper] {
        let err = session.decode(rule, tid, &bad_bytes).expect_err(&format!(
            "{rule:?} decode must reject is_large=1 + Final(0) extension bitmap length"
        ));
        let msg = err.to_string();
        assert!(
            msg.contains("extension bitmap length must be >= 1"),
            "expected X.691 §11.9.3.4 n>=1 error for {rule:?}, got: {msg}"
        );
    }
}

