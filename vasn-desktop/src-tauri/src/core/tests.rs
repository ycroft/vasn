//! Comprehensive integration & unit tests for `vasn-desktop` backend core:
//! `~/.vasn/` seeding, 6 built-in 3GPP protocols, custom protocol CRUD, graph-based root ranking,
//! missing-module diagnostics, `.hex`/`.bin` file loading, trace round-tripping, and codegen.

use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use crate::core::{
    AddCustomProtocolRequest, ApiExportModeDto, AppState, BuildProfileCodegenDto,
    BuildProfileCostModelDto, BuildProfileDataDto, BuildProfileMemoryDto,
    BuildProfileOptimizationDto, CompileSourcesRequest,
    DecodePduRequest, DeleteCustomProtocolRequest, DeleteProfileRequest, EncodeAndTraceRequest,
    EncodingRuleDto, ExportRustRequest, GenerateRustRequest, InspectIrRequest,
    LoadLocalPathsRequest, LoadProtocolRequest, MemoryStorageModeDto, PayloadFormatDto,
    ProtocolSourceKindDto, SaveHexFileRequest, SaveProfileRequest, SourceFileDto, UnrollTierDto,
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
    let custom_profiles = user_dir.join("my_custom_profiles");
    let updated = UserConfigDto {
        locale: "en".to_owned(),
        theme: "dark".to_owned(),
        palette: "warm".to_owned(),
        streams_dir: Some(custom_streams.to_string_lossy().into_owned()),
        profiles_dir: Some(custom_profiles.to_string_lossy().into_owned()),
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
    assert_eq!(
        state.effective_profiles_dir(),
        custom_profiles,
        "effective_profiles_dir must honor custom profiles_dir override"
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

    // 0. Empty roots: `inspect_ir` returns all schema types (unreachable) without error,
    //    while `generate_rust` strictly refuses codegen with `NO_ROOTS_CONFIGURED`.
    let empty_ir = inspect_ir(
        &state,
        InspectIrRequest {
            workspace_id: ws.workspace_id.clone(),
            rule: EncodingRuleDto::Aper,
            query: Some("S1AP-PDU".to_owned()),
            limit: Some(50),
            roots: vec![],
            profile: Some(BuildProfileDataDto::default()),
        },
    )
    .expect("inspect_ir with empty roots must succeed");
    assert!(empty_ir.configured_roots.is_empty());
    assert!(empty_ir.unknown_roots.is_empty());
    assert!(!empty_ir.flat_ie_applied);
    assert_eq!(empty_ir.plan_summary.total_nominal_types, 0);
    assert!(
        empty_ir
            .types
            .iter()
            .find(|t| t.name == "S1AP-PDU")
            .is_some_and(|t| !t.reachable && !t.is_root)
    );
    let empty_gen_err = generate_rust(
        &state,
        GenerateRustRequest {
            workspace_id: ws.workspace_id.clone(),
            rule: EncodingRuleDto::Aper,
            roots: vec![],
            profile: Some(BuildProfileDataDto::default()),
            profile_text: String::new(),
            storage_policy: None,
            path_caps: BTreeMap::new(),
        },
    )
    .expect_err("generate_rust with zero roots must error");
    assert_eq!(empty_gen_err.code, "NO_ROOTS_CONFIGURED");

    let ir = inspect_ir(
        &state,
        InspectIrRequest {
            workspace_id: ws.workspace_id.clone(),
            rule: EncodingRuleDto::Aper,
            query: Some("S1AP-PDU".to_owned()),
            limit: Some(50),
            roots: vec!["S1AP-PDU".to_owned()],
            profile: None,
        },
    )
    .expect("inspect_ir");
    assert!(ws.stats.type_count > 500);
    assert!(ir.total_types >= 1);
    assert_eq!(ir.configured_roots, vec!["S1AP-PDU".to_owned()]);
    assert!(ir.unknown_roots.is_empty());
    assert_eq!(
        ir.plan_summary.table_count + ir.plan_summary.unrolled_count,
        ir.plan_summary.total_nominal_types
    );
    assert_eq!(
        ir.plan_summary.simd_only_count
            + ir.plan_summary.hot_only_count
            + ir.plan_summary.hot_and_simd_count,
        ir.plan_summary.unrolled_count
    );
    assert_eq!(ir.plan_summary.api_exported_count, 1);

    let pdu_ir = ir
        .types
        .iter()
        .find(|t| t.name == "S1AP-PDU")
        .expect("S1AP-PDU must be present in inspect_ir");
    assert!(pdu_ir.reachable);
    assert!(pdu_ir.is_root);
    assert!(pdu_ir.is_api_exported);
    assert!(
        pdu_ir.source_file.as_deref().is_some_and(|f| f.ends_with(".asn")),
        "expected ASN.1 source_file for S1AP-PDU, got {:?}",
        pdu_ir.source_file
    );
    assert!(
        pdu_ir.source_line.is_some_and(|ln| ln > 0),
        "expected valid source_line for S1AP-PDU, got {:?}",
        pdu_ir.source_line
    );
    assert!(
        !pdu_ir.members.is_empty(),
        "S1AP-PDU CHOICE must expose member previews"
    );

    // Default profile has NO hardcoded hot types (owner decision #3)
    assert_eq!(
        ws.default_profile,
        "# VASN Codegen Profile\nunroll = auto\nhot_depth = 4\n"
    );

    // 1. Structured profile with roots = [S1AP-PDU], hot = S1AP-PDU, api_export = Roots (default)
    let hot_profile = BuildProfileDataDto {
        schema_version: 1,
        codegen: BuildProfileCodegenDto {
            roots: vec!["S1AP-PDU".to_owned()],
            api_export: ApiExportModeDto::Roots,
            flatten_protocol_ie: false,
        },
        memory: BuildProfileMemoryDto::default(),
        optimization: BuildProfileOptimizationDto {
            simd_auto_unroll: true,
            hot_enabled: true,
            hot_types: vec!["S1AP-PDU".to_owned()],
            hot_depth: 4,
            ..BuildProfileOptimizationDto::default()
        },
    };
    let hybrid = generate_rust(
        &state,
        GenerateRustRequest {
            workspace_id: ws.workspace_id.clone(),
            rule: EncodingRuleDto::Aper,
            roots: vec![],
            profile: Some(hot_profile),
            profile_text: String::new(),
            storage_policy: None,
            path_caps: BTreeMap::new(),
        },
    )
    .expect("generate_rust hybrid");
    assert!(hybrid.code.contains("pub struct") || hybrid.code.contains("pub enum"));
    assert_eq!(hybrid.configured_roots, vec!["S1AP-PDU".to_owned()]);
    assert_eq!(hybrid.api_export, ApiExportModeDto::Roots);
    assert!(!hybrid.flat_ie_applied);
    assert_eq!(
        hybrid.code.matches("pub fn decode_pdu").count(),
        1,
        "default apiExport=roots must only export root S1AP-PDU decode_pdu"
    );
    assert!(hybrid.line_count > 50);
    assert!(hybrid.table_count > 0, "expected cold types in Table tier");
    assert!(hybrid.unrolled_count > 0, "expected hot/SIMD types in Unrolled tier");
    assert!(hybrid.hot_unrolled_count > 0, "expected hot = S1AP-PDU to promote hot types");
    assert_eq!(
        hybrid.table_count + hybrid.unrolled_count,
        hybrid.type_tiers.len()
    );
    assert_eq!(hybrid.summary.total_nominal_types, hybrid.type_tiers.len());
    assert_eq!(hybrid.summary.table_count, hybrid.table_count);
    assert_eq!(hybrid.summary.unrolled_count, hybrid.unrolled_count);
    assert_eq!(
        hybrid.summary.simd_only_count
            + hybrid.summary.hot_only_count
            + hybrid.summary.hot_and_simd_count,
        hybrid.summary.unrolled_count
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
    assert!(pdu_tier.is_root);
    assert!(pdu_tier.is_api_exported);
    let pdu_line_no = pdu_tier
        .code_line
        .expect("S1AP-PDU must have exact code_line in generated Rust");
    let pdu_code_line = hybrid
        .code
        .lines()
        .nth(pdu_line_no - 1)
        .expect("code_line must be in bounds");
    assert!(
        pdu_code_line.contains("pub enum S1apPdu"),
        "expected S1AP-PDU code_line ({pdu_line_no}) to point to `pub enum S1apPdu`, got `{pdu_code_line}`"
    );

    // Verify exact JSON camelCase/lowercase wire contract
    let json_val = serde_json::to_value(&hybrid).expect("serialize GenerateRustResponse");
    assert_eq!(json_val["tableCount"], hybrid.table_count);
    assert_eq!(json_val["unrolledCount"], hybrid.unrolled_count);
    assert_eq!(json_val["simdUnrolledCount"], hybrid.simd_unrolled_count);
    assert_eq!(json_val["hotUnrolledCount"], hybrid.hot_unrolled_count);
    assert_eq!(json_val["apiExport"], "roots");
    assert_eq!(json_val["flatIeApplied"], false);
    assert_eq!(
        json_val["summary"]["totalNominalTypes"],
        hybrid.summary.total_nominal_types
    );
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
    assert_eq!(pdu_json["codeLine"], pdu_line_no);
    assert!(pdu_json["activeOps"].is_array());

    // 2. Pure-Table structured profile with `flatten_protocol_ie = true` & `api_export = All`
    let flat_profile = BuildProfileDataDto {
        schema_version: 1,
        codegen: BuildProfileCodegenDto {
            roots: vec!["S1AP-PDU".to_owned()],
            api_export: ApiExportModeDto::All,
            flatten_protocol_ie: true,
        },
        memory: BuildProfileMemoryDto::default(),
        optimization: BuildProfileOptimizationDto {
            simd_auto_unroll: false,
            hot_enabled: false,
            hot_types: vec!["S1AP-PDU".to_owned()],
            hot_depth: 4,
            ..BuildProfileOptimizationDto::default()
        },
    };
    let flat_ir = inspect_ir(
        &state,
        InspectIrRequest {
            workspace_id: ws.workspace_id.clone(),
            rule: EncodingRuleDto::Aper,
            query: None,
            limit: Some(5000),
            roots: vec![],
            profile: Some(flat_profile.clone()),
        },
    )
    .expect("inspect_ir S1AP with flatten_protocol_ie");
    assert!(flat_ir.flat_ie_applied);
    assert_eq!(flat_ir.plan_summary.flat_pdu_envelope_count, 3);
    assert!(flat_ir.plan_summary.flat_container_count > 10);
    assert!(flat_ir.plan_summary.flat_suppressed_count > 100);
    assert!(
        flat_ir
            .types
            .iter()
            .any(|t| t.flat_role.as_deref() == Some("FlatPduEnvelope"))
    );
    assert!(flat_ir.types.iter().any(|t| t.is_flat_suppressed));

    let pure_table = generate_rust(
        &state,
        GenerateRustRequest {
            workspace_id: ws.workspace_id.clone(),
            rule: EncodingRuleDto::Aper,
            roots: vec![],
            profile: Some(flat_profile),
            profile_text: String::new(),
            storage_policy: None,
            path_caps: BTreeMap::new(),
        },
    )
    .expect("generate_rust pure table + flatten");
    assert_eq!(pure_table.unrolled_count, 0);
    assert_eq!(pure_table.simd_unrolled_count, 0);
    assert_eq!(pure_table.hot_unrolled_count, 0);
    assert_eq!(pure_table.api_export, ApiExportModeDto::All);
    assert!(pure_table.flat_ie_applied);
    assert!(pure_table.code.matches("pub fn decode_pdu").count() > 50);
    assert!(!pure_table.code.contains("pub struct ProtocolExtensionField"));
    assert_eq!(
        pure_table.summary.total_nominal_types,
        pure_table.table_count + pure_table.unrolled_count
    );
    assert_eq!(
        pure_table.type_tiers.len(),
        pure_table.summary.total_nominal_types
    );
    assert!(pure_table.total_types >= pure_table.summary.total_nominal_types);
    assert!(pure_table.table_count > 0);
    assert!(
        pure_table
            .type_tiers
            .iter()
            .all(|t| t.tier == UnrollTierDto::Table && !t.is_simd && !t.is_hot)
    );

    let export_path = user_dir.join("s1ap_out.rs");
    let exported = export_rust_file(ExportRustRequest {
        path: export_path.to_string_lossy().into_owned(),
        content: pure_table.code,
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
fn build_profiles_store_crud_and_custom_profiles_dir_work() {
    let user_dir = temp_user_dir("profiles_crud");
    let state = AppState::with_user_dir(user_dir.clone(), None);

    // 1. Default listing always starts with immutable built-in "default" preset
    let initial = state.list_profiles().expect("list_profiles");
    assert_eq!(
        initial.profiles_dir,
        user_dir.join("profiles").to_string_lossy()
    );
    assert_eq!(initial.default_profiles_dir, initial.profiles_dir);
    assert_eq!(initial.profiles.len(), 1);
    let def = &initial.profiles[0];
    assert_eq!(def.id, "default");
    assert_eq!(def.name, "Default");
    assert!(def.is_builtin);
    assert!(def.file_path.is_none());
    assert_eq!(def.profile.schema_version, 1);
    assert_eq!(def.profile.memory.mode, MemoryStorageModeDto::Pool);
    assert_eq!(def.profile.memory.auto_static_threshold, 16);
    assert!(def.profile.memory.path_caps.is_empty());
    assert!(def.profile.optimization.simd_auto_unroll);
    assert!(!def.profile.optimization.hot_enabled);
    assert!(def.profile.optimization.hot_types.is_empty());
    assert_eq!(def.profile.optimization.hot_depth, 4);

    // Verify snake_case / camelCase JSON wire contract on BuildProfileDataDto
    let def_json = serde_json::to_value(def).expect("serialize default profile");
    assert_eq!(def_json["isBuiltin"], true);
    assert_eq!(def_json["profile"]["schemaVersion"], 1);
    assert_eq!(def_json["profile"]["memory"]["mode"], "pool");
    assert_eq!(def_json["profile"]["memory"]["autoStaticThreshold"], 16);
    assert_eq!(def_json["profile"]["optimization"]["simdAutoUnroll"], true);
    assert_eq!(def_json["profile"]["optimization"]["hotEnabled"], false);

    // Verify backward-compatible deserialization of legacy JSON lacking `codegen` and using `"static_cap"`
    let legacy_json = r#"{"schemaVersion":1,"memory":{"mode":"static_cap","staticCap":32,"pathCaps":{"BigList":8}},"optimization":{"simdAutoUnroll":true,"hotEnabled":false,"hotTypes":[],"hotDepth":4}}"#;
    let legacy_parsed: BuildProfileDataDto =
        serde_json::from_str(legacy_json).expect("deserialize legacy static_cap profile JSON");
    assert!(legacy_parsed.codegen.roots.is_empty());
    assert_eq!(legacy_parsed.codegen.api_export, ApiExportModeDto::Roots);
    assert!(!legacy_parsed.codegen.flatten_protocol_ie);
    assert_eq!(
        legacy_parsed.memory.mode,
        MemoryStorageModeDto::StaticHybrid
    );
    assert_eq!(legacy_parsed.memory.auto_static_threshold, 32);
    assert_eq!(legacy_parsed.memory.path_caps.get("BigList"), Some(&8));
    let reserialized = serde_json::to_value(&legacy_parsed).expect("reserialize legacy profile");
    assert_eq!(reserialized["codegen"]["roots"], serde_json::json!([]));
    assert_eq!(reserialized["codegen"]["apiExport"], "roots");
    assert_eq!(reserialized["codegen"]["flattenProtocolIe"], false);
    assert_eq!(reserialized["memory"]["mode"], "static_hybrid");
    assert_eq!(reserialized["memory"]["autoStaticThreshold"], 32);

    // 2. Reject overwriting or deleting built-in "default"
    let err_overwrite = state
        .save_profile(SaveProfileRequest {
            id: Some("default".to_owned()),
            name: "Hacked".to_owned(),
            description: String::new(),
            profile: BuildProfileDataDto::default(),
        })
        .expect_err("cannot overwrite built-in default");
    assert_eq!(err_overwrite.code, "BAD_REQUEST");

    let err_del_default = state
        .delete_profile(DeleteProfileRequest {
            id: "default".to_owned(),
        })
        .expect_err("cannot delete built-in default");
    assert_eq!(err_del_default.code, "BAD_REQUEST");

    // 3. Reject invalid profile fields and traversal IDs (auto_static_threshold == 0 is valid!)
    let mut manual_only = BuildProfileDataDto::default();
    manual_only.memory.mode = MemoryStorageModeDto::StaticHybrid;
    manual_only.memory.auto_static_threshold = 0;
    let saved_manual_only = state
        .save_profile(SaveProfileRequest {
            id: None,
            name: "Manual Caps Only".to_owned(),
            description: "Threshold disabled".to_owned(),
            profile: manual_only,
        })
        .expect("auto_static_threshold=0 must succeed");
    assert_eq!(saved_manual_only.profile.memory.auto_static_threshold, 0);
    state
        .delete_profile(DeleteProfileRequest {
            id: saved_manual_only.id,
        })
        .expect("cleanup manual-caps-only profile");

    let mut bad_path_cap = BuildProfileDataDto::default();
    bad_path_cap.memory.path_caps.insert("BigList".to_owned(), 0);
    assert_eq!(
        state
            .save_profile(SaveProfileRequest {
                id: None,
                name: "Bad Path Cap".to_owned(),
                description: String::new(),
                profile: bad_path_cap,
            })
            .expect_err("path_caps entry 0 must fail")
            .code,
        "INVALID_PROFILE"
    );

    let mut bad_depth = BuildProfileDataDto::default();
    bad_depth.optimization.hot_depth = 33;
    assert_eq!(
        state
            .save_profile(SaveProfileRequest {
                id: None,
                name: "Bad Depth".to_owned(),
                description: String::new(),
                profile: bad_depth,
            })
            .expect_err("hot_depth=33 must fail")
            .code,
        "INVALID_PROFILE"
    );

    assert_eq!(
        state
            .save_profile(SaveProfileRequest {
                id: Some("../escape".to_owned()),
                name: "Escape".to_owned(),
                description: String::new(),
                profile: BuildProfileDataDto::default(),
            })
            .expect_err("path traversal slug must fail")
            .code,
        "INVALID_PATH"
    );

    // 4. Create two user profiles and verify alphabetical sorting & file persistence
    let mut path_caps = BTreeMap::new();
    path_caps.insert("S1SetupRequest.protocolIEs".to_owned(), 16);
    let mcu_profile = BuildProfileDataDto {
        schema_version: 1,
        codegen: BuildProfileCodegenDto {
            roots: vec!["S1AP-PDU".to_owned(), " S1AP-PDU ".to_owned()],
            api_export: ApiExportModeDto::Roots,
            flatten_protocol_ie: true,
        },
        memory: BuildProfileMemoryDto {
            mode: MemoryStorageModeDto::StaticHybrid,
            auto_static_threshold: 16,
            path_caps,
        },
        optimization: BuildProfileOptimizationDto {
            simd_auto_unroll: true,
            hot_enabled: true,
            hot_types: vec!["S1AP-PDU".to_owned(), "S1SetupRequest".to_owned()],
            hot_depth: 6,
            ..BuildProfileOptimizationDto::default()
        },
    };

    let saved_z = state
        .save_profile(SaveProfileRequest {
            id: None,
            name: "Zeta Static MCU".to_owned(),
            description: "Zero-heap embedded profile".to_owned(),
            profile: mcu_profile.clone(),
        })
        .expect("save Zeta profile");
    assert_eq!(saved_z.id, "zeta-static-mcu");
    assert!(!saved_z.is_builtin);
    assert_eq!(saved_z.profile.codegen.roots, vec!["S1AP-PDU".to_owned()]);
    assert!(saved_z.profile.codegen.flatten_protocol_ie);
    assert!(
        saved_z
            .file_path
            .as_deref()
            .is_some_and(|p| p.ends_with("zeta-static-mcu.vasn-profile.json"))
    );
    let z_json = serde_json::to_value(&saved_z).expect("serialize saved profile");
    assert_eq!(z_json["profile"]["codegen"]["flattenProtocolIe"], true);
    assert_eq!(z_json["profile"]["memory"]["mode"], "static_hybrid");
    assert_eq!(z_json["profile"]["memory"]["autoStaticThreshold"], 16);

    let saved_a = state
        .save_profile(SaveProfileRequest {
            id: None,
            name: "Alpha Low-Latency".to_owned(),
            description: "Hot path tuning".to_owned(),
            profile: BuildProfileDataDto::default(),
        })
        .expect("save Alpha profile");
    assert_eq!(saved_a.id, "alpha-low-latency");

    // Malformed JSON file in profiles dir must be skipped gracefully
    fs::write(
        user_dir.join("profiles/broken.vasn-profile.json"),
        "{ not valid json",
    )
    .expect("write malformed profile");

    let listed = state.list_profiles().expect("list_profiles after saves");
    let ids: Vec<&str> = listed.profiles.iter().map(|p| p.id.as_str()).collect();
    assert_eq!(ids, vec!["default", "alpha-low-latency", "zeta-static-mcu"]);

    // Update existing profile in-place
    let updated_a = state
        .save_profile(SaveProfileRequest {
            id: Some(saved_a.id.clone()),
            name: "Alpha Tuned".to_owned(),
            description: "Updated".to_owned(),
            profile: mcu_profile,
        })
        .expect("update Alpha profile");
    assert_eq!(updated_a.id, "alpha-low-latency");
    assert_eq!(updated_a.name, "Alpha Tuned");
    assert_eq!(
        updated_a.profile.memory.mode,
        MemoryStorageModeDto::StaticHybrid
    );

    // Delete user profile
    let del_resp = state
        .delete_profile(DeleteProfileRequest {
            id: saved_z.id.clone(),
        })
        .expect("delete Zeta profile");
    assert!(del_resp.deleted);
    assert_eq!(del_resp.id, "zeta-static-mcu");
    assert!(!user_dir.join("profiles/zeta-static-mcu.vasn-profile.json").exists());

    // Custom profiles_dir via UserConfigDto isolates profile storage
    let alt_dir = user_dir.join("team_profiles");
    let mut cfg = state.get_user_config().expect("get_user_config");
    cfg.profiles_dir = Some(alt_dir.to_string_lossy().into_owned());
    state.save_user_config(cfg).expect("save_user_config");

    let alt_list = state.list_profiles().expect("list custom profiles dir");
    assert_eq!(alt_list.profiles_dir, alt_dir.to_string_lossy());
    assert_eq!(alt_list.profiles.len(), 1, "new custom dir has only built-in default");

    let _ = fs::remove_dir_all(&user_dir);
}

#[test]
fn inspect_ir_live_dry_run_surfaces_simd_ops_blocked_gate_and_suggested_cap_paths() {
    let user_dir = temp_user_dir("ir_dry_run");
    let state = AppState::with_user_dir(user_dir.clone(), None);

    // Synthetic UPER schema exercising:
    // - CrossLayerWindow (`OuterFixed` embedding `InnerFixed`)
    // - BatchStruct (`FixedSeqOf` of `InnerFixed`)
    // - BatchInt (`IntList` of constrained 4-bit integers)
    // - SparsePreamble (`SparseFlags` with 10 optional root fields)
    // - Blocked FixedBitWindow candidate (`MostlyVar` with 2 fixed + 6 variable fields -> fails cold gain gate)
    // - Inline SEQUENCE OF member (`Container.items` -> suggested_cap_path)
    let asn = r#"
DryRunMod DEFINITIONS AUTOMATIC TAGS ::=
BEGIN

InnerFixed ::= SEQUENCE {
    a INTEGER (0..15),
    b BOOLEAN,
    c INTEGER (0..7)
}

OuterFixed ::= SEQUENCE {
    hdr InnerFixed,
    tag INTEGER (0..255),
    seq INTEGER (0..15)
}

FixedSeqOf ::= SEQUENCE (SIZE(1..32)) OF InnerFixed

IntList ::= SEQUENCE (SIZE(1..64)) OF INTEGER (0..15)

SparseFlags ::= SEQUENCE {
    f0 INTEGER (0..7) OPTIONAL,
    f1 INTEGER (0..7) OPTIONAL,
    f2 INTEGER (0..7) OPTIONAL,
    f3 INTEGER (0..7) OPTIONAL,
    f4 INTEGER (0..7) OPTIONAL,
    f5 INTEGER (0..7) OPTIONAL,
    f6 INTEGER (0..7) OPTIONAL,
    f7 INTEGER (0..7) OPTIONAL,
    f8 INTEGER (0..7) OPTIONAL,
    f9 INTEGER (0..7) OPTIONAL
}

MostlyVar ::= SEQUENCE {
    x0 INTEGER (0..7),
    x1 INTEGER (0..7),
    s0 OCTET STRING,
    s1 OCTET STRING,
    s2 OCTET STRING,
    s3 OCTET STRING,
    s4 OCTET STRING,
    s5 OCTET STRING,
    s6 OCTET STRING,
    s7 OCTET STRING
}

RootMsg ::= SEQUENCE {
    outer OuterFixed,
    fixedList FixedSeqOf,
    intList IntList,
    sparse SparseFlags,
    coldMostlyVar MostlyVar,
    inlineList SEQUENCE (SIZE(1..16)) OF INTEGER (0..255)
}

END
"#;

    let ws = state
        .compile_sources(CompileSourcesRequest {
            name: "DryRunMod".to_owned(),
            sources: vec![SourceFileDto {
                filename: "DryRunMod.asn".to_owned(),
                content: asn.to_owned(),
            }],
            storage_policy: None,
            path_caps: BTreeMap::new(),
        })
        .expect("compile DryRunMod");

    // 1. Default profile (Pool, simd_auto_unroll = true, hot_enabled = false) with RootMsg
    let ir = inspect_ir(
        &state,
        InspectIrRequest {
            workspace_id: ws.workspace_id.clone(),
            rule: EncodingRuleDto::Uper,
            query: None,
            limit: Some(200),
            roots: vec!["RootMsg".to_owned()],
            profile: Some(BuildProfileDataDto::default()),
        },
    )
    .expect("inspect_ir default");

    assert_eq!(ir.configured_roots, vec!["RootMsg".to_owned()]);
    assert!(ir.unknown_roots.is_empty());
    assert!(
        ir.plan_summary.fixed_bit_window_count >= 1,
        "expected FixedBitWindow runs: {:?}",
        ir.plan_summary
    );
    assert!(
        ir.plan_summary.cross_layer_window_count >= 1,
        "expected CrossLayerWindow run on OuterFixed: {:?}",
        ir.plan_summary
    );
    assert!(
        ir.plan_summary.batch_struct_count >= 1,
        "expected BatchStruct on FixedSeqOf: {:?}",
        ir.plan_summary
    );
    assert!(
        ir.plan_summary.sparse_preamble_count >= 1,
        "expected SparsePreamble on SparseFlags: {:?}",
        ir.plan_summary
    );
    assert!(
        ir.plan_summary.batch_int_count >= 1,
        "expected BatchInt on IntList: {:?}",
        ir.plan_summary
    );
    assert!(
        ir.plan_summary.blocked_simd_count >= 1,
        "expected blocked SIMD candidate on MostlyVar: {:?}",
        ir.plan_summary
    );

    let outer = ir
        .types
        .iter()
        .find(|t| t.name == "OuterFixed")
        .expect("OuterFixed");
    assert!(outer.reachable);
    assert_eq!(outer.tier, UnrollTierDto::Unrolled);
    assert!(outer.is_simd);
    assert!(outer.active_ops.contains(&"FixedBitWindow".to_owned()));
    assert!(outer.active_ops.contains(&"CrossLayerWindow".to_owned()));
    assert_eq!(outer.source_file.as_deref(), Some("DryRunMod.asn"));
    assert!(outer.source_line.is_some());
    assert!(
        outer
            .members
            .iter()
            .any(|m| m.op_tag.as_deref() == Some("FixedBitWindow #1")),
        "expected FixedBitWindow #1 member op_tag in {:?}",
        outer.members
    );

    let sparse = ir
        .types
        .iter()
        .find(|t| t.name == "SparseFlags")
        .expect("SparseFlags");
    assert!(sparse.active_ops.contains(&"SparsePreamble".to_owned()));
    assert!(
        sparse
            .members
            .iter()
            .any(|m| m.op_tag.as_deref() == Some("SparsePreamble")),
        "expected SparsePreamble member op_tag in {:?}",
        sparse.members
    );

    let blocked = ir
        .types
        .iter()
        .find(|t| t.name == "MostlyVar")
        .expect("MostlyVar");
    assert_eq!(blocked.tier, UnrollTierDto::Table);
    assert!(
        blocked
            .blocked_reason
            .as_deref()
            .is_some_and(|r| r.contains("FixedBitWindow") && r.contains("gain gate")),
        "expected gain gate blocked_reason for MostlyVar, got {:?}",
        blocked.blocked_reason
    );

    let fixed_seq_of = ir
        .types
        .iter()
        .find(|t| t.name == "FixedSeqOf")
        .expect("FixedSeqOf");
    assert_eq!(fixed_seq_of.suggested_cap_path.as_deref(), Some("FixedSeqOf"));

    assert!(
        ir.types
            .iter()
            .any(|t| t.suggested_cap_path.as_deref() == Some("RootMsg.inlineList")),
        "expected suggested_cap_path `RootMsg.inlineList` for inline SEQUENCE OF"
    );

    // 2. Mode 1 (Pool) MUST ignore saved path_caps and auto_static_threshold!
    let mut caps = BTreeMap::new();
    caps.insert("FixedSeqOf".to_owned(), 8);
    let pool_with_caps = BuildProfileDataDto {
        schema_version: 1,
        codegen: BuildProfileCodegenDto {
            roots: vec!["RootMsg".to_owned(), "NonExistentFromOtherProto".to_owned()],
            ..BuildProfileCodegenDto::default()
        },
        memory: BuildProfileMemoryDto {
            mode: MemoryStorageModeDto::Pool,
            auto_static_threshold: 32,
            path_caps: caps.clone(),
        },
        optimization: BuildProfileOptimizationDto::default(),
    };
    let ir_pool = inspect_ir(
        &state,
        InspectIrRequest {
            workspace_id: ws.workspace_id.clone(),
            rule: EncodingRuleDto::Uper,
            query: None,
            limit: Some(200),
            roots: vec![],
            profile: Some(pool_with_caps),
        },
    )
    .expect("inspect_ir pool with saved caps");
    assert_eq!(
        ir_pool.unknown_roots,
        vec!["NonExistentFromOtherProto".to_owned()]
    );

    let fixed_seq_of_pool = ir_pool
        .types
        .iter()
        .find(|t| t.name == "FixedSeqOf")
        .expect("FixedSeqOf in Pool mode");
    assert_eq!(fixed_seq_of_pool.storage, "PooledSlice");
    assert_eq!(fixed_seq_of_pool.static_cap, 0);

    let inline_list_pool = ir_pool
        .types
        .iter()
        .find(|t| t.suggested_cap_path.as_deref() == Some("RootMsg.inlineList"))
        .expect("RootMsg.inlineList in Pool mode");
    assert_eq!(inline_list_pool.storage, "PooledSlice");
    assert_eq!(inline_list_pool.static_cap, 0);

    // 3. Mode 2 (StaticHybrid): manual path_caps > auto_static_threshold (16) > Pool fallback
    let hybrid_profile = BuildProfileDataDto {
        schema_version: 1,
        codegen: BuildProfileCodegenDto {
            roots: vec!["RootMsg".to_owned()],
            ..BuildProfileCodegenDto::default()
        },
        memory: BuildProfileMemoryDto {
            mode: MemoryStorageModeDto::StaticHybrid,
            auto_static_threshold: 16,
            path_caps: caps.clone(),
        },
        optimization: BuildProfileOptimizationDto {
            simd_auto_unroll: true,
            hot_enabled: true,
            hot_types: vec!["MostlyVar".to_owned()],
            hot_depth: 2,
            ..BuildProfileOptimizationDto::default()
        },
    };
    let ir_capped = inspect_ir(
        &state,
        InspectIrRequest {
            workspace_id: ws.workspace_id.clone(),
            rule: EncodingRuleDto::Uper,
            query: None,
            limit: Some(200),
            roots: vec![],
            profile: Some(hybrid_profile),
        },
    )
    .expect("inspect_ir hybrid+hot");

    // Priority 1: FixedSeqOf (SIZE 1..32 > 16) manually capped at 8 -> StaticCapVec(8)
    let fixed_seq_of_capped = ir_capped
        .types
        .iter()
        .find(|t| t.name == "FixedSeqOf")
        .expect("FixedSeqOf capped");
    assert_eq!(fixed_seq_of_capped.storage, "StaticCapVec");
    assert_eq!(fixed_seq_of_capped.static_cap, 8);

    // Priority 2: RootMsg.inlineList (SIZE 1..16 <= 16) auto-staticizes to exact UB 16
    let inline_list_hybrid = ir_capped
        .types
        .iter()
        .find(|t| t.suggested_cap_path.as_deref() == Some("RootMsg.inlineList"))
        .expect("RootMsg.inlineList in StaticHybrid mode");
    assert_eq!(inline_list_hybrid.storage, "StaticCapVec");
    assert_eq!(inline_list_hybrid.static_cap, 16);

    // Fallback: IntList (SIZE 1..64 > 16, no manual cap) stays PooledSlice(0)
    let int_list_hybrid = ir_capped
        .types
        .iter()
        .find(|t| t.name == "IntList")
        .expect("IntList in StaticHybrid mode");
    assert_eq!(int_list_hybrid.storage, "PooledSlice");
    assert_eq!(int_list_hybrid.static_cap, 0);

    // Promoting MostlyVar as HOT unlocks its blocked FixedBitWindow!
    let promoted = ir_capped
        .types
        .iter()
        .find(|t| t.name == "MostlyVar")
        .expect("MostlyVar promoted");
    assert_eq!(promoted.tier, UnrollTierDto::Unrolled);
    assert!(promoted.is_hot);
    assert!(promoted.blocked_reason.is_none());
    assert!(promoted.active_ops.contains(&"FixedBitWindow".to_owned()));

    // 4. StaticHybrid with auto_static_threshold == 0 disables auto threshold (manual caps only)
    let hybrid_manual_only = BuildProfileDataDto {
        schema_version: 1,
        codegen: BuildProfileCodegenDto {
            roots: vec!["RootMsg".to_owned()],
            ..BuildProfileCodegenDto::default()
        },
        memory: BuildProfileMemoryDto {
            mode: MemoryStorageModeDto::StaticHybrid,
            auto_static_threshold: 0,
            path_caps: caps,
        },
        optimization: BuildProfileOptimizationDto::default(),
    };
    let ir_manual_only = inspect_ir(
        &state,
        InspectIrRequest {
            workspace_id: ws.workspace_id.clone(),
            rule: EncodingRuleDto::Uper,
            query: None,
            limit: Some(200),
            roots: vec![],
            profile: Some(hybrid_manual_only),
        },
    )
    .expect("inspect_ir hybrid manual-only");
    let fixed_seq_of_manual = ir_manual_only
        .types
        .iter()
        .find(|t| t.name == "FixedSeqOf")
        .expect("FixedSeqOf manual-only");
    assert_eq!(fixed_seq_of_manual.storage, "StaticCapVec");
    assert_eq!(fixed_seq_of_manual.static_cap, 8);
    let inline_list_manual = ir_manual_only
        .types
        .iter()
        .find(|t| t.suggested_cap_path.as_deref() == Some("RootMsg.inlineList"))
        .expect("RootMsg.inlineList manual-only");
    assert_eq!(inline_list_manual.storage, "PooledSlice");
    assert_eq!(inline_list_manual.static_cap, 0);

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

#[test]
fn parse_storage_policy_accepts_static_hybrid_and_legacy_aliases() {
    use crate::core::workspace::parse_storage_policy;
    use vasn_compiler::StoragePolicy;

    assert_eq!(parse_storage_policy("pool").unwrap(), StoragePolicy::Pool);
    assert_eq!(parse_storage_policy("").unwrap(), StoragePolicy::Pool);
    assert_eq!(
        parse_storage_policy("static-hybrid=16").unwrap(),
        StoragePolicy::StaticCap(16)
    );
    assert_eq!(
        parse_storage_policy("static-hybrid:0").unwrap(),
        StoragePolicy::StaticCap(0)
    );
    assert_eq!(
        parse_storage_policy("static_hybrid=24").unwrap(),
        StoragePolicy::StaticCap(24)
    );
    assert_eq!(
        parse_storage_policy("static_hybrid:8").unwrap(),
        StoragePolicy::StaticCap(8)
    );
    assert_eq!(
        parse_storage_policy("static-cap=32").unwrap(),
        StoragePolicy::StaticCap(32)
    );
    assert_eq!(
        parse_storage_policy("static_cap:4").unwrap(),
        StoragePolicy::StaticCap(4)
    );
    assert_eq!(
        parse_storage_policy("bogus=1")
            .expect_err("invalid storage policy")
            .code,
        "INVALID_STORAGE_POLICY"
    );
}

#[test]
fn native_rrc_protocols_drop_synthetic_root_modules_and_support_multi_root_codegen() {
    let user_dir = temp_user_dir("rrc_native_multi_root");

    // Pre-populate stale v2 synthetic *-Root.asn files to prove seed v3 cleans them up on startup.
    let stale_nr = user_dir.join("protocols/builtin/nr-rrc/NR-RRC-Root.asn");
    let stale_lte = user_dir.join("protocols/builtin/lte-rrc/LTE-RRC-Root.asn");
    fs::create_dir_all(stale_nr.parent().unwrap()).expect("mkdir nr-rrc");
    fs::create_dir_all(stale_lte.parent().unwrap()).expect("mkdir lte-rrc");
    fs::write(&stale_nr, "-- stale v2 synthetic root").expect("write stale nr");
    fs::write(&stale_lte, "-- stale v2 synthetic root").expect("write stale lte");
    fs::write(
        user_dir.join("protocols/registry.json"),
        r#"{"builtinSeedVersion":2,"customProtocols":[]}"#,
    )
    .expect("write v2 registry");

    let state = AppState::with_user_dir(user_dir.clone(), None);

    // NR RRC: native 3GPP modules only (no NR-RRC-Root.asn), default Trace root = UL-CCCH-Message
    let ws_nr = state
        .load_protocol(LoadProtocolRequest {
            protocol_id: "nr-rrc".to_owned(),
        })
        .expect("load native built-in nr-rrc");
    assert!(!stale_nr.exists(), "seed v3 must delete stale NR-RRC-Root.asn");
    assert!(!ws_nr.sources.iter().any(|s| s.filename == "NR-RRC-Root.asn"));
    assert_eq!(ws_nr.default_root, "UL-CCCH-Message");
    assert!(ws_nr.recommended_roots.iter().any(|r| r == "DL-DCCH-Message"));
    assert!(ws_nr.recommended_roots.iter().any(|r| r == "UL-DCCH-Message"));

    let gen_nr = crate::core::compiler::generate_rust(
        &state,
        GenerateRustRequest {
            workspace_id: ws_nr.workspace_id.clone(),
            rule: EncodingRuleDto::Uper,
            roots: vec![
                "DL-DCCH-Message".to_owned(),
                "UL-CCCH-Message".to_owned(),
                "HandoverCommand".to_owned(),
                "UE-NR-Capability".to_owned(),
                "CellGroupConfig".to_owned(),
                "VarShortMAC-Input".to_owned(),
            ],
            profile: None,
            profile_text: String::new(),
            storage_policy: None,
            path_caps: BTreeMap::new(),
        },
    )
    .expect("multi-root generate NR RRC Rust");
    assert_eq!(gen_nr.code.matches("pub fn decode_pdu").count(), 6);
    for sym in [
        "pub struct DlDcchMessage",
        "pub struct UlCcchMessage",
        "pub struct HandoverCommand",
        "pub struct UeNrCapability",
        "pub struct CellGroupConfig",
        "pub struct VarShortMacInput",
    ] {
        assert!(
            gen_nr.code.contains(sym),
            "NR RRC generated code missing expected symbol `{sym}`"
        );
    }

    // LTE RRC: native 3GPP modules only (no LTE-RRC-Root.asn), default Trace root = UL-CCCH-Message
    let ws_lte = state
        .load_protocol(LoadProtocolRequest {
            protocol_id: "lte-rrc".to_owned(),
        })
        .expect("load native built-in lte-rrc");
    assert!(!stale_lte.exists(), "seed v3 must delete stale LTE-RRC-Root.asn");
    assert!(!ws_lte.sources.iter().any(|s| s.filename == "LTE-RRC-Root.asn"));
    assert_eq!(ws_lte.default_root, "UL-CCCH-Message");
    assert!(ws_lte.recommended_roots.iter().any(|r| r == "DL-DCCH-Message"));

    let gen_lte = crate::core::compiler::generate_rust(
        &state,
        GenerateRustRequest {
            workspace_id: ws_lte.workspace_id.clone(),
            rule: EncodingRuleDto::Uper,
            roots: vec![
                "DL-DCCH-Message".to_owned(),
                "DL-DCCH-Message-NB".to_owned(),
                "HandoverPreparationInformation".to_owned(),
                "UE-EUTRA-Capability".to_owned(),
                "VarShortMAC-Input".to_owned(),
            ],
            profile: None,
            profile_text: String::new(),
            storage_policy: None,
            path_caps: BTreeMap::new(),
        },
    )
    .expect("multi-root generate LTE RRC Rust");
    assert_eq!(gen_lte.code.matches("pub fn decode_pdu").count(), 5);
    for sym in [
        "pub struct DlDcchMessage",
        "pub struct DlDcchMessageNb",
        "pub struct HandoverPreparationInformation",
        "pub struct UeEutraCapability",
        "pub struct VarShortMacInput",
    ] {
        assert!(
            gen_lte.code.contains(sym),
            "LTE RRC generated code missing expected symbol `{sym}`"
        );
    }

    let _ = fs::remove_dir_all(&user_dir);
}

#[test]
fn studio_inspect_ir_surfaces_unknown_hot_types_while_generate_rust_rejects_them() {
    let user_dir = temp_user_dir("unknown_hot_studio");
    let state = AppState::with_user_dir(user_dir.clone(), None);
    let asn = r#"
HotStudioMod DEFINITIONS AUTOMATIC TAGS ::= BEGIN
    UsedLeaf ::= SEQUENCE { a INTEGER (0..15), b BOOLEAN }
    UnreachablePdu ::= SEQUENCE { x INTEGER (0..255) }
    RootPdu ::= SEQUENCE { leaf UsedLeaf }
END
"#;
    let ws = state
        .compile_sources(CompileSourcesRequest {
            name: "hot-studio".to_owned(),
            sources: vec![SourceFileDto {
                filename: "hot_studio.asn".to_owned(),
                content: asn.to_owned(),
            }],
            storage_policy: None,
            path_caps: BTreeMap::new(),
        })
        .expect("compile hot-studio");

    let profile_with_bad_hot = BuildProfileDataDto {
        schema_version: 1,
        codegen: BuildProfileCodegenDto {
            roots: vec!["RootPdu".to_owned()],
            ..BuildProfileCodegenDto::default()
        },
        memory: BuildProfileMemoryDto::default(),
        optimization: BuildProfileOptimizationDto {
            simd_auto_unroll: true,
            hot_enabled: true,
            hot_types: vec![
                "UsedLeaf".to_owned(),
                "TypoType".to_owned(),
                "UnreachablePdu".to_owned(),
            ],
            hot_depth: 4,
            ..BuildProfileOptimizationDto::default()
        },
    };

    // Live preview (`inspect_ir`) succeeds and surfaces both unknown and unreachable hot types.
    let ir = inspect_ir(
        &state,
        InspectIrRequest {
            workspace_id: ws.workspace_id.clone(),
            rule: EncodingRuleDto::Uper,
            query: None,
            limit: Some(100),
            roots: vec![],
            profile: Some(profile_with_bad_hot.clone()),
        },
    )
    .expect("inspect_ir must tolerate live-typing hot typos");
    assert_eq!(
        ir.unknown_hot_types,
        vec!["TypoType".to_owned(), "UnreachablePdu".to_owned()]
    );
    let leaf = ir
        .types
        .iter()
        .find(|t| t.name == "UsedLeaf")
        .expect("UsedLeaf present");
    assert!(leaf.is_hot, "valid hot type must still be promoted in preview");

    // Formal code generation (`generate_rust`) strictly rejects invalid hot types with HTTP 400.
    let gen_err = crate::core::compiler::generate_rust(
        &state,
        GenerateRustRequest {
            workspace_id: ws.workspace_id,
            rule: EncodingRuleDto::Uper,
            roots: vec![],
            profile: Some(profile_with_bad_hot),
            profile_text: String::new(),
            storage_policy: None,
            path_caps: BTreeMap::new(),
        },
    )
    .expect_err("generate_rust must fail on unknown hot type");
    assert_eq!(gen_err.code, "INVALID_HOT_TYPE");
    assert_eq!(gen_err.http_status(), 400);

    let _ = fs::remove_dir_all(&user_dir);
}

#[test]
fn studio_cost_model_persists_validates_and_drives_live_inspect_ir() {
    let user_dir = temp_user_dir("cost_model_studio");
    let state = AppState::with_user_dir(user_dir.clone(), None);

    // 1. Legacy saved JSON without `costModel` deserializes cleanly with defaults.
    let legacy_json = r#"{
        "schemaVersion": 1,
        "codegen": { "roots": ["MostlyVar"], "apiExport": "roots", "flattenProtocolIe": false },
        "memory": { "mode": "pool", "autoStaticThreshold": 16, "pathCaps": {} },
        "optimization": { "simdAutoUnroll": true, "hotEnabled": false, "hotTypes": [], "hotDepth": 4 }
    }"#;
    let parsed_legacy: BuildProfileDataDto =
        serde_json::from_str(legacy_json).expect("legacy profile JSON must deserialize");
    assert_eq!(
        parsed_legacy.optimization.cost_model,
        BuildProfileCostModelDto::default()
    );

    // 2. Invalid costModel thresholds are rejected with INVALID_PROFILE (HTTP 400).
    let mut bad_profile = BuildProfileDataDto::default();
    bad_profile.optimization.cost_model.min_bit_window_coverage_den = 0;
    let save_err = state
        .save_profile(SaveProfileRequest {
            id: None,
            name: "Bad Cost".to_owned(),
            description: String::new(),
            profile: bad_profile,
        })
        .expect_err("zero coverage denominator must fail save_profile");
    assert_eq!(save_err.code, "INVALID_PROFILE");
    assert_eq!(save_err.http_status(), 400);

    // 3. Valid customized costModel persists & roundtrips via user_store.
    let mut tuned_profile = BuildProfileDataDto {
        schema_version: 1,
        codegen: BuildProfileCodegenDto {
            roots: vec!["MostlyVar".to_owned()],
            ..BuildProfileCodegenDto::default()
        },
        memory: BuildProfileMemoryDto::default(),
        optimization: BuildProfileOptimizationDto {
            simd_auto_unroll: true,
            hot_enabled: false,
            hot_types: Vec::new(),
            hot_depth: 4,
            cost_model: BuildProfileCostModelDto {
                min_bit_window_saved_reads: 1,
                min_bit_window_coverage_num: 1,
                min_bit_window_coverage_den: 4,
                max_auto_seq_of_elem_fields: 10,
                max_auto_choice_arms: 20,
                max_auto_root_envelope_depth: 5,
                max_auto_inline_choice_arms: 3,
                ..BuildProfileCostModelDto::default()
            },
        },
    };
    let saved = state
        .save_profile(SaveProfileRequest {
            id: None,
            name: "Tuned Cost".to_owned(),
            description: "Aggressive bit-window unroll".to_owned(),
            profile: tuned_profile.clone(),
        })
        .expect("save tuned profile");
    assert_eq!(saved.profile.optimization.cost_model.min_bit_window_saved_reads, 1);
    assert_eq!(saved.profile.optimization.cost_model.min_bit_window_coverage_den, 4);
    assert_eq!(saved.profile.optimization.cost_model.max_auto_seq_of_elem_fields, 10);
    assert_eq!(saved.profile.optimization.cost_model.max_auto_choice_arms, 20);
    assert_eq!(saved.profile.optimization.cost_model.max_auto_root_envelope_depth, 5);
    assert_eq!(saved.profile.optimization.cost_model.max_auto_inline_choice_arms, 3);
    assert_eq!(
        BuildProfileCostModelDto::default().to_cost_model(),
        vasn_compiler::CostModel::default(),
    );

    // 4. Live `inspect_ir` reflects costModel changes in real time!
    let asn = r#"
CostStudioMod DEFINITIONS AUTOMATIC TAGS ::= BEGIN
    MostlyVar ::= SEQUENCE {
        f0 INTEGER (0..7),
        f1 BOOLEAN,
        v0 OCTET STRING,
        v1 OCTET STRING,
        v2 OCTET STRING,
        v3 OCTET STRING,
        v4 OCTET STRING
    }
END
"#;
    let ws = state
        .compile_sources(CompileSourcesRequest {
            name: "cost-studio".to_owned(),
            sources: vec![SourceFileDto {
                filename: "cost_studio.asn".to_owned(),
                content: asn.to_owned(),
            }],
            storage_policy: None,
            path_caps: BTreeMap::new(),
        })
        .expect("compile cost-studio");

    let mut default_profile = tuned_profile.clone();
    default_profile.optimization.cost_model = BuildProfileCostModelDto::default();
    let ir_default = inspect_ir(
        &state,
        InspectIrRequest {
            workspace_id: ws.workspace_id.clone(),
            rule: EncodingRuleDto::Uper,
            query: None,
            limit: Some(100),
            roots: vec![],
            profile: Some(default_profile),
        },
    )
    .expect("inspect_ir default cost");
    let mv_default = ir_default
        .types
        .iter()
        .find(|t| t.name == "MostlyVar")
        .expect("MostlyVar default");
    assert_eq!(mv_default.tier, UnrollTierDto::Table);
    assert!(mv_default.blocked_reason.is_some());

    let ir_tuned = inspect_ir(
        &state,
        InspectIrRequest {
            workspace_id: ws.workspace_id.clone(),
            rule: EncodingRuleDto::Uper,
            query: None,
            limit: Some(100),
            roots: vec![],
            profile: Some(tuned_profile.clone()),
        },
    )
    .expect("inspect_ir tuned cost");
    let mv_tuned = ir_tuned
        .types
        .iter()
        .find(|t| t.name == "MostlyVar")
        .expect("MostlyVar tuned");
    assert_eq!(mv_tuned.tier, UnrollTierDto::Unrolled);
    assert!(mv_tuned.blocked_reason.is_none());
    assert!(mv_tuned.active_ops.contains(&"FixedBitWindow".to_owned()));

    // Ensure mutated inline invalid costModel is also rejected during inspect_ir.
    tuned_profile.optimization.cost_model.max_cross_layer_fuse_depth = 0;
    let invalid_ir_err = inspect_ir(
        &state,
        InspectIrRequest {
            workspace_id: ws.workspace_id,
            rule: EncodingRuleDto::Uper,
            query: None,
            limit: Some(10),
            roots: vec![],
            profile: Some(tuned_profile),
        },
    )
    .expect_err("invalid inline costModel must fail inspect_ir");
    assert_eq!(invalid_ir_err.code, "INVALID_PROFILE");
    assert_eq!(invalid_ir_err.http_status(), 400);

    let _ = fs::remove_dir_all(&user_dir);
}


