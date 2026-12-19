//! Comprehensive integration & unit tests for `vasn-desktop` backend core:
//! `~/.vasn/` seeding, 6 built-in 3GPP protocols, custom protocol CRUD, graph-based root ranking,
//! missing-module diagnostics, `.hex`/`.bin` file loading, trace round-tripping, and codegen.

use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use crate::core::{
    AddCustomProtocolRequest, AppState, CompileSourcesRequest, DecodePduRequest,
    DeleteCustomProtocolRequest, EncodeAndTraceRequest, EncodingRuleDto, ExportRustRequest,
    GenerateRustRequest, InspectIrRequest, LoadLocalPathsRequest, LoadProtocolRequest,
    PayloadFormatDto, ProtocolSourceKindDto, SaveHexFileRequest, SourceFileDto, UnrollTierDto,
    UserConfigDto, decode_pdu, encode_and_trace, export_rust_file, generate_rust, inspect_ir,
    read_hex_file, save_hex_file,
};

static TEST_SEQ: AtomicU64 = AtomicU64::new(1);

fn temp_user_dir(tag: &str) -> PathBuf {
    let id = TEST_SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "vasn_studio_test_{tag}_{}_{}",
        std::process::id(),
        id
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create temp user dir");
    dir
}

#[test]
fn seeds_all_six_builtin_3gpp_protocols_into_user_dir() {
    let user_dir = temp_user_dir("seed_builtin");
    let state = AppState::with_user_dir(user_dir.clone(), None);
    let list = state.list_protocols().expect("list_protocols");

    assert_eq!(list.user_dir, user_dir.to_string_lossy());
    assert!(user_dir.join("config.json").is_file());
    assert!(user_dir.join("protocols/registry.json").is_file());
    assert_eq!(
        list.streams_dir,
        user_dir.join("streams").to_string_lossy()
    );
    assert_eq!(list.default_streams_dir, list.streams_dir);

    let ids: Vec<&str> = list.protocols.iter().map(|p| p.id.as_str()).collect();
    for expected in ["s1ap", "x2ap", "ngap", "xnap", "lte-rrc", "nr-rrc"] {
        assert!(
            ids.contains(&expected),
            "missing seeded built-in protocol `{expected}` in {ids:?}"
        );
        let proto_dir = user_dir.join("protocols/builtin").join(expected);
        assert!(proto_dir.is_dir(), "builtin dir `{}` must exist", proto_dir.display());
        let stream_dir = user_dir.join("streams").join(expected);
        assert!(stream_dir.is_dir(), "seeded streams dir `{}` must exist", stream_dir.display());
    }
    assert!(
        list.protocols
            .iter()
            .all(|p| p.source_kind == ProtocolSourceKindDto::Builtin && p.file_count >= 6)
    );

    let _ = fs::remove_dir_all(&user_dir);
}

#[test]
fn graph_root_ranking_picks_pdu_and_rrc_channels_without_hardcoding() {
    let user_dir = temp_user_dir("graph_roots");
    let state = AppState::with_user_dir(user_dir.clone(), None);

    // 1. S1AP loaded as raw local paths (no protocol preset hint!) -> S1AP-PDU must rank #1!
    let s1ap_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("resources/protocols/s1ap");
    let s1ap_files: Vec<String> = fs::read_dir(&s1ap_dir)
        .expect("read s1ap dir")
        .filter_map(|e| e.ok().map(|x| x.path().to_string_lossy().into_owned()))
        .filter(|p| p.ends_with(".asn"))
        .collect();
    let ws_s1ap = state
        .load_local_paths(LoadLocalPathsRequest { paths: s1ap_files })
        .expect("compile raw S1AP files");
    assert_eq!(ws_s1ap.default_rule, EncodingRuleDto::Aper);
    assert_eq!(
        ws_s1ap.recommended_roots.first().map(String::as_str),
        Some("S1AP-PDU"),
        "Graph ranking must put S1AP-PDU first: {:?}",
        ws_s1ap.recommended_roots
    );
    assert_eq!(ws_s1ap.default_root, "S1AP-PDU");

    // 2. NGAP loaded as raw local paths -> NGAP-PDU must rank #1!
    let ngap_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("resources/protocols/ngap");
    let ngap_files: Vec<String> = fs::read_dir(&ngap_dir)
        .expect("read ngap dir")
        .filter_map(|e| e.ok().map(|x| x.path().to_string_lossy().into_owned()))
        .filter(|p| p.ends_with(".asn"))
        .collect();
    let ws_ngap = state
        .load_local_paths(LoadLocalPathsRequest { paths: ngap_files })
        .expect("compile raw NGAP files");
    assert_eq!(ws_ngap.default_rule, EncodingRuleDto::Aper);
    assert_eq!(
        ws_ngap.recommended_roots.first().map(String::as_str),
        Some("NGAP-PDU"),
        "Graph ranking must put NGAP-PDU first: {:?}",
        ws_ngap.recommended_roots
    );

    // 3. NR RRC loaded as raw local paths -> top logical channels appear in recommended_roots!
    let nr_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("resources/protocols/nr-rrc");
    let nr_files: Vec<String> = fs::read_dir(&nr_dir)
        .expect("read nr-rrc dir")
        .filter_map(|e| e.ok().map(|x| x.path().to_string_lossy().into_owned()))
        .filter(|p| p.ends_with(".asn"))
        .collect();
    let ws_nr = state
        .load_local_paths(LoadLocalPathsRequest { paths: nr_files })
        .expect("compile raw NR RRC files");
    assert_eq!(ws_nr.default_rule, EncodingRuleDto::Uper);
    assert!(
        ws_nr.recommended_roots.iter().any(|r| r == "DL-DCCH-Message"),
        "NR RRC recommended roots must include DL-DCCH-Message: {:?}",
        ws_nr.recommended_roots
    );
    assert!(
        ws_nr.recommended_roots.iter().any(|r| r == "UL-DCCH-Message"),
        "NR RRC recommended roots must include UL-DCCH-Message: {:?}",
        ws_nr.recommended_roots
    );

    let _ = fs::remove_dir_all(&user_dir);
}

#[test]
fn real_3gpp_protocols_and_seeded_streams_decode_and_roundtrip() {
    let user_dir = temp_user_dir("decode_streams");
    let state = AppState::with_user_dir(user_dir.clone(), None);
    let list = state.list_protocols().expect("seed protocols and streams");
    let streams_dir = PathBuf::from(&list.streams_dir);

    let cases = [
        ("s1ap", "s1ap/s1_setup_request.hex", EncodingRuleDto::Aper, "S1AP-PDU"),
        ("s1ap", "s1ap/s1_setup_response.hex", EncodingRuleDto::Aper, "S1AP-PDU"),
        ("x2ap", "x2ap/reset_request.hex", EncodingRuleDto::Aper, "X2AP-PDU"),
        ("ngap", "ngap/ng_setup_request.hex", EncodingRuleDto::Aper, "NGAP-PDU"),
        ("xnap", "xnap/xn_setup_request.hex", EncodingRuleDto::Aper, "XnAP-PDU"),
        (
            "lte-rrc",
            "lte-rrc/ul_ccch_rrc_connection_request.hex",
            EncodingRuleDto::Uper,
            "UL-CCCH-Message",
        ),
        (
            "nr-rrc",
            "nr-rrc/ul_ccch_rrc_setup_request.hex",
            EncodingRuleDto::Uper,
            "UL-CCCH-Message",
        ),
        (
            "nr-rrc",
            "nr-rrc/bcch_bch_mib.hex",
            EncodingRuleDto::Uper,
            "BCCH-BCH-Message",
        ),
    ];

    let mut loaded_ws: BTreeMap<&str, String> = BTreeMap::new();
    for (proto, rel_hex, rule, root_type) in cases {
        let ws_id = if let Some(id) = loaded_ws.get(proto) {
            id.clone()
        } else {
            let ws = state
                .load_protocol(LoadProtocolRequest {
                    protocol_id: proto.to_owned(),
                })
                .unwrap_or_else(|e| panic!("load_protocol({proto}): {e}"));
            loaded_ws.insert(proto, ws.workspace_id.clone());
            ws.workspace_id
        };

        let hex_path = streams_dir.join(rel_hex);
        let hex_file = read_hex_file(&hex_path.to_string_lossy())
            .unwrap_or_else(|e| panic!("read_hex_file({rel_hex}): {e}"));
        assert_eq!(hex_file.hint_protocol.as_deref(), Some(proto));
        assert_eq!(hex_file.hint_rule, Some(rule));
        assert_eq!(hex_file.hint_root.as_deref(), Some(root_type));
        assert!(hex_file.byte_len > 0);

        let traced = decode_pdu(
            &state,
            DecodePduRequest {
                workspace_id: ws_id.clone(),
                rule,
                root_type: root_type.to_owned(),
                hex: hex_file.hex.clone(),
                tolerant: false,
            },
        )
        .unwrap_or_else(|e| panic!("decode_pdu({rel_hex}): {e}"));
        assert_eq!(traced.status, vasn_tracer::DecodeStatus::Ok);
        assert!(traced.diagnostics.is_empty());
        assert!(
            traced.has_complete_coverage,
            "{rel_hex} must have complete bit coverage"
        );
        assert!(!traced.nodes.is_empty());
        assert!(!traced.spans.is_empty());

        // Round-trip across JSON, XML, and ASN.1
        for (fmt, payload) in [
            (PayloadFormatDto::Json, &traced.formats.json),
            (PayloadFormatDto::Xml, &traced.formats.xml),
            (PayloadFormatDto::Asn1, &traced.formats.asn1),
        ] {
            let rt = encode_and_trace(
                &state,
                EncodeAndTraceRequest {
                    workspace_id: ws_id.clone(),
                    rule,
                    root_type: root_type.to_owned(),
                    input_format: fmt,
                    payload: payload.clone(),
                    prev_hex: Some(traced.hex.clone()),
                },
            )
            .unwrap_or_else(|e| panic!("round-trip {rel_hex} ({fmt:?}): {e}"));
            assert_eq!(rt.hex, traced.hex, "hex mismatch for {rel_hex} ({fmt:?})");
            assert!(rt.diff_byte_indices.is_empty());
        }
    }

    let _ = fs::remove_dir_all(&user_dir);
}

#[test]
fn missing_import_modules_are_extracted_for_incomplete_local_asn_selection() {
    let user_dir = temp_user_dir("missing_imports");
    let state = AppState::with_user_dir(user_dir.clone(), None);
    let incomplete = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("resources/protocols/s1ap/S1AP-PDU-Descriptions.asn");

    let err = state
        .load_local_paths(LoadLocalPathsRequest {
            paths: vec![incomplete.to_string_lossy().into_owned()],
        })
        .expect_err("single S1AP-PDU-Descriptions.asn must fail with missing imports");

    assert_eq!(err.code, "COMPILE_ERROR");
    let missing = err
        .missing_modules
        .as_ref()
        .expect("missing_modules must be populated");
    assert!(
        missing.iter().any(|m| m == "S1AP-CommonDataTypes"),
        "expected S1AP-CommonDataTypes in {missing:?}"
    );
    assert!(
        missing.iter().any(|m| m == "S1AP-PDU-Contents"),
        "expected S1AP-PDU-Contents in {missing:?}"
    );

    let _ = fs::remove_dir_all(&user_dir);
}

#[test]
fn custom_protocol_copy_crud_and_reset_builtin_preserve_custom() {
    let user_dir = temp_user_dir("custom_crud");
    let src_dir = temp_user_dir("custom_src");
    let custom_asn = src_dir.join("MyCustomProto.asn");
    fs::write(
        &custom_asn,
        r#"
MyCustom-Definitions DEFINITIONS AUTOMATIC TAGS ::=
BEGIN
TelemetryPDU ::= SEQUENCE {
    deviceId   INTEGER (0..65535),
    active     BOOLEAN,
    payload    OCTET STRING (SIZE(1..32))
}
END
"#,
    )
    .expect("write custom asn");

    let state = AppState::with_user_dir(user_dir.clone(), None);
    let added = state
        .add_custom_protocol(AddCustomProtocolRequest {
            name: "My Telemetry".to_owned(),
            description: "Custom telemetry schema".to_owned(),
            default_rule: Some(EncodingRuleDto::Uper),
            default_root: None,
            paths: vec![custom_asn.to_string_lossy().into_owned()],
        })
        .expect("add_custom_protocol");

    assert_eq!(added.source_kind, ProtocolSourceKindDto::Custom);
    assert_eq!(added.default_rule, EncodingRuleDto::Uper);
    assert_eq!(added.default_root, "TelemetryPDU");
    assert_eq!(added.file_count, 1);

    // Delete original source file -> copy mode in ~/.vasn/protocols/custom/<id>/ MUST keep working!
    fs::remove_file(&custom_asn).expect("delete original source file");

    let ws = state
        .load_protocol(LoadProtocolRequest {
            protocol_id: added.id.clone(),
        })
        .expect("load copied custom protocol after original deleted");
    assert_eq!(ws.default_root, "TelemetryPDU");

    // Forward-encode directly on blank trace session
    let encoded = encode_and_trace(
        &state,
        EncodeAndTraceRequest {
            workspace_id: ws.workspace_id.clone(),
            rule: EncodingRuleDto::Uper,
            root_type: "TelemetryPDU".to_owned(),
            input_format: PayloadFormatDto::Json,
            payload: r#"{"deviceId": 42, "active": true, "payload": "CAFE"}"#.to_owned(),
            prev_hex: None,
        },
    )
    .expect("forward encode custom protocol");
    assert!(encoded.has_complete_coverage);
    assert!(!encoded.hex.is_empty());

    // Resetting built-in protocols MUST NOT delete custom protocols
    let after_reset = state
        .reset_builtin_protocols()
        .expect("reset_builtin_protocols");
    assert!(
        after_reset.protocols.iter().any(|p| p.id == added.id),
        "custom protocol must survive builtin reset"
    );

    // Deleting built-in protocol must be rejected
    let del_builtin_err = state
        .delete_custom_protocol(DeleteCustomProtocolRequest {
            protocol_id: "s1ap".to_owned(),
        })
        .expect_err("builtin protocol cannot be deleted");
    assert_eq!(del_builtin_err.code, "BAD_REQUEST");

    // Deleting custom protocol cleans up directory & registry
    let after_delete = state
        .delete_custom_protocol(DeleteCustomProtocolRequest {
            protocol_id: added.id.clone(),
        })
        .expect("delete_custom_protocol");
    assert!(!after_delete.protocols.iter().any(|p| p.id == added.id));
    assert!(!user_dir.join("protocols/custom").join(&added.id).exists());

    let _ = fs::remove_dir_all(&user_dir);
    let _ = fs::remove_dir_all(&src_dir);
}

#[test]
fn user_config_persists_in_vasn_home_and_binary_hex_reader_works() {
    let user_dir = temp_user_dir("user_cfg");
    let state = AppState::with_user_dir(user_dir.clone(), None);

    let def = state.get_user_config().expect("default user config");
    assert_eq!(def.theme, "light");
    assert_eq!(def.locale, "zh");
    assert_eq!(def.palette, "nordic");

    let custom_streams = user_dir.join("my_custom_streams");
    let updated = UserConfigDto {
        locale: "en".to_owned(),
        theme: "dark".to_owned(),
        palette: "warm".to_owned(),
        streams_dir: Some(custom_streams.to_string_lossy().into_owned()),
        last_asn_dir: Some("/tmp/asn".to_owned()),
        last_hex_dir: Some("/tmp/hex".to_owned()),
        last_export_dir: Some("/tmp/out".to_owned()),
    };
    state
        .save_user_config(updated.clone())
        .expect("save user config");
    assert_eq!(state.get_user_config().expect("reload config"), updated);
    assert_eq!(
        state.effective_streams_dir(),
        custom_streams,
        "effective_streams_dir must honor custom streams_dir override"
    );

    // Save stream as .hex into custom streams dir & read back with metadata intact
    let saved_hex_path = custom_streams.join("my_s1ap_test.hex");
    let saved = save_hex_file(SaveHexFileRequest {
        path: saved_hex_path.to_string_lossy().into_owned(),
        hex: "0011001f000003".to_owned(),
        protocol: Some("S1AP".to_owned()),
        rule: Some(EncodingRuleDto::Aper),
        root_type: Some("S1AP-PDU".to_owned()),
        description: Some("User saved frame".to_owned()),
    })
    .expect("save_hex_file");
    assert_eq!(saved.hex_byte_len, 7);
    let reloaded = read_hex_file(&saved.saved_path).expect("read saved hex");
    assert_eq!(reloaded.hex, "00 11 00 1F 00 00 03");
    assert_eq!(reloaded.hint_protocol.as_deref(), Some("S1AP"));
    assert_eq!(reloaded.hint_rule, Some(EncodingRuleDto::Aper));
    assert_eq!(reloaded.hint_root.as_deref(), Some("S1AP-PDU"));

    // Raw binary .bin file reading
    let bin_path = user_dir.join("raw_frame.bin");
    fs::write(&bin_path, [0x41u8, 0x2D, 0xEA, 0xDB, 0xEE, 0xF6]).expect("write .bin");
    let parsed_bin = read_hex_file(&bin_path.to_string_lossy()).expect("read .bin");
    assert_eq!(parsed_bin.hex, "41 2D EA DB EE F6");
    assert_eq!(parsed_bin.byte_len, 6);

    let _ = fs::remove_dir_all(&user_dir);
}

#[test]
fn compiler_inspect_ir_codegen_and_export_work_on_real_s1ap() {
    let user_dir = temp_user_dir("compiler_s1ap");
    let state = AppState::with_user_dir(user_dir.clone(), None);
    let ws = state
        .load_protocol(LoadProtocolRequest {
            protocol_id: "s1ap".to_owned(),
        })
        .expect("load s1ap");

    let ir = inspect_ir(
        &state,
        InspectIrRequest {
            workspace_id: ws.workspace_id.clone(),
            rule: EncodingRuleDto::Aper,
            query: Some("S1AP-PDU".to_owned()),
            limit: Some(50),
        },
    )
    .expect("inspect_ir");
    assert!(ws.stats.type_count > 500);
    assert!(ir.total_types >= 1);
    assert!(ir.types.iter().any(|t| t.name == "S1AP-PDU"));

    assert_eq!(
        ws.default_profile,
        "# VASN 2-Tier SIMD-First Profile\nhot = S1AP-PDU\nhot_depth = 4\nsimd_auto_unroll = true\n"
    );

    // 1. Default 2-tier hybrid profile (hot = S1AP-PDU, simd_auto_unroll = true)
    let hybrid = generate_rust(
        &state,
        GenerateRustRequest {
            workspace_id: ws.workspace_id.clone(),
            rule: EncodingRuleDto::Aper,
            roots: vec!["S1AP-PDU".to_owned()],
            profile_text: ws.default_profile.clone(),
            storage_policy: Some("pool".to_owned()),
            path_caps: BTreeMap::new(),
            force_tier: None,
        },
    )
    .expect("generate_rust hybrid");
    assert!(hybrid.code.contains("pub struct") || hybrid.code.contains("pub enum"));
    assert!(hybrid.line_count > 50);
    assert!(hybrid.table_count > 0, "expected cold types in Table tier");
    assert!(hybrid.unrolled_count > 0, "expected hot/SIMD types in Unrolled tier");
    assert!(hybrid.hot_unrolled_count > 0, "expected hot = S1AP-PDU to promote hot types");
    assert_eq!(
        hybrid.table_count + hybrid.unrolled_count,
        hybrid.type_tiers.len()
    );
    assert_eq!(
        hybrid.type_tiers.iter().filter(|t| t.is_simd).count(),
        hybrid.simd_unrolled_count
    );
    assert_eq!(
        hybrid.type_tiers.iter().filter(|t| t.is_hot).count(),
        hybrid.hot_unrolled_count
    );
    let pdu_tier = hybrid
        .type_tiers
        .iter()
        .find(|t| t.name == "S1AP-PDU")
        .expect("S1AP-PDU must appear in type_tiers");
    assert_eq!(pdu_tier.tier, UnrollTierDto::Unrolled);
    assert!(pdu_tier.is_hot);

    // Verify exact JSON camelCase/lowercase wire contract
    let json_val = serde_json::to_value(&hybrid).expect("serialize GenerateRustResponse");
    assert_eq!(json_val["tableCount"], hybrid.table_count);
    assert_eq!(json_val["unrolledCount"], hybrid.unrolled_count);
    assert_eq!(json_val["simdUnrolledCount"], hybrid.simd_unrolled_count);
    assert_eq!(json_val["hotUnrolledCount"], hybrid.hot_unrolled_count);
    assert!(json_val.get("tier0Count").is_none());
    let pdu_json = json_val["typeTiers"]
        .as_array()
        .expect("typeTiers array")
        .iter()
        .find(|v| v["name"] == "S1AP-PDU")
        .expect("S1AP-PDU json entry");
    assert_eq!(pdu_json["typeId"], pdu_tier.type_id);
    assert_eq!(pdu_json["tier"], "unrolled");
    assert_eq!(pdu_json["isHot"], true);
    assert_eq!(pdu_json["isSimd"], pdu_tier.is_simd);

    // 2. Force Table tier
    let forced_table = generate_rust(
        &state,
        GenerateRustRequest {
            workspace_id: ws.workspace_id.clone(),
            rule: EncodingRuleDto::Aper,
            roots: vec!["S1AP-PDU".to_owned()],
            profile_text: ws.default_profile.clone(),
            storage_policy: Some("pool".to_owned()),
            path_caps: BTreeMap::new(),
            force_tier: Some(UnrollTierDto::Table),
        },
    )
    .expect("generate_rust forced table");
    assert_eq!(forced_table.unrolled_count, 0);
    assert_eq!(forced_table.simd_unrolled_count, 0);
    assert_eq!(forced_table.hot_unrolled_count, 0);
    assert!(forced_table.table_count > 0);
    assert!(
        forced_table
            .type_tiers
            .iter()
            .all(|t| t.tier == UnrollTierDto::Table && !t.is_simd && !t.is_hot)
    );

    // 3. Force Unrolled tier
    let forced_unrolled = generate_rust(
        &state,
        GenerateRustRequest {
            workspace_id: ws.workspace_id.clone(),
            rule: EncodingRuleDto::Aper,
            roots: vec!["S1AP-PDU".to_owned()],
            profile_text: ws.default_profile.clone(),
            storage_policy: Some("pool".to_owned()),
            path_caps: BTreeMap::new(),
            force_tier: Some(UnrollTierDto::Unrolled),
        },
    )
    .expect("generate_rust forced unrolled");
    assert_eq!(forced_unrolled.table_count, 0);
    assert!(forced_unrolled.unrolled_count > 0);
    assert_eq!(forced_unrolled.hot_unrolled_count, forced_unrolled.unrolled_count);
    assert!(
        forced_unrolled
            .type_tiers
            .iter()
            .all(|t| t.tier == UnrollTierDto::Unrolled && t.is_hot)
    );

    let export_path = user_dir.join("s1ap_out.rs");
    let exported = export_rust_file(ExportRustRequest {
        path: export_path.to_string_lossy().into_owned(),
        content: forced_table.code,
    })
    .expect("export_rust_file");
    assert!(exported.bytes_written > 100);
    assert!(export_path.is_file());

    // In-memory compile_sources check
    let custom_ws = state
        .compile_sources(CompileSourcesRequest {
            name: "InlineTest".to_owned(),
            sources: vec![SourceFileDto {
                filename: "Inline.asn".to_owned(),
                content: "InlineMod DEFINITIONS AUTOMATIC TAGS ::= BEGIN Ping ::= SEQUENCE { seq INTEGER (0..255) } END".to_owned(),
            }],
            storage_policy: None,
            path_caps: BTreeMap::new(),
        })
        .expect("compile_sources");
    assert_eq!(custom_ws.default_root, "Ping");
    assert_eq!(custom_ws.recommended_roots, vec!["Ping".to_owned()]);

    let _ = fs::remove_dir_all(&user_dir);
}

#[test]
fn decode_pdu_returns_partial_tree_and_tolerant_isolation_for_real_s1ap() {
    let user_dir = temp_user_dir("diag_s1ap");
    let state = AppState::with_user_dir(user_dir.clone(), None);
    let ws = state
        .load_protocol(LoadProtocolRequest {
            protocol_id: "s1ap".to_owned(),
        })
        .expect("load s1ap");

    // 1. Truncated S1SetupRequest returns Ok(TraceResponse) with Partial status & prefix nodes
    let trunc_hex = "00 11 00 1F 00 00 03 00 3B 00 08 00 00 F1 10 00 00 01 90 00 40 00 07 00 00 00 40";
    let trunc = decode_pdu(
        &state,
        DecodePduRequest {
            workspace_id: ws.workspace_id.clone(),
            rule: EncodingRuleDto::Aper,
            root_type: "S1AP-PDU".to_owned(),
            hex: trunc_hex.to_owned(),
            tolerant: false,
        },
    )
    .expect("truncated PDU should return structured partial TraceResponse");
    assert_eq!(trunc.status, vasn_tracer::DecodeStatus::Partial);
    assert_eq!(trunc.diagnostics.len(), 1);
    assert!(trunc.nodes.len() >= 5);
    assert!(trunc.nodes.iter().any(|n| n.is_error && n.diag_index == Some(0)));
    assert!(trunc.formats.json.contains("$decodeError"));

    // 2. Damaged IE[1] OpenType (byte 23 = FF): Strict stops vs Tolerant isolates & decodes IE[2] (v128)
    let damaged_hex = "00 11 00 1F 00 00 03 00 3B 00 08 00 00 F1 10 00 \
                       00 01 90 00 40 00 07 FF 00 00 40 00 F1 10 00 89 \
                       40 01 40";
    let strict_dmg = decode_pdu(
        &state,
        DecodePduRequest {
            workspace_id: ws.workspace_id.clone(),
            rule: EncodingRuleDto::Aper,
            root_type: "S1AP-PDU".to_owned(),
            hex: damaged_hex.to_owned(),
            tolerant: false,
        },
    )
    .expect("strict damaged");
    assert_eq!(strict_dmg.status, vasn_tracer::DecodeStatus::Partial);
    assert!(strict_dmg.diagnostics[0].toleratable);

    let tol_dmg = decode_pdu(
        &state,
        DecodePduRequest {
            workspace_id: ws.workspace_id.clone(),
            rule: EncodingRuleDto::Aper,
            root_type: "S1AP-PDU".to_owned(),
            hex: damaged_hex.to_owned(),
            tolerant: true,
        },
    )
    .expect("tolerant damaged");
    assert_eq!(tol_dmg.status, vasn_tracer::DecodeStatus::Ok);
    assert!(!tol_dmg.diagnostics.is_empty());
    assert!(
        tol_dmg
            .diagnostics
            .iter()
            .all(|d| d.severity == vasn_tracer::DiagnosticSeverity::Warning)
    );
    assert!(tol_dmg.formats.json.contains("v128"));

    let _ = fs::remove_dir_all(&user_dir);
}

