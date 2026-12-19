//! Comprehensive unit tests for `vasn-desktop` core backend operations,
//! built-in presets, canonical round-trips, byte diffing, IR inspection,
//! 3-tier hybrid Rust codegen, and error handling.

use std::collections::BTreeMap;

use serde_json::Value;

use crate::core::{
    AppState, CompileSourcesRequest, DecodePduRequest, EncodeAndTraceRequest, EncodingRuleDto,
    ExportRustRequest, GenerateRustRequest, InspectIrRequest, LoadLocalPathsRequest,
    LoadPresetRequest, PayloadFormatDto, SourceFileDto, UnrollTierDto, decode_pdu,
    encode_and_trace, export_rust_file, generate_rust, inspect_ir, list_presets,
};

#[test]
fn list_presets_contains_all_three_builtin_presets_with_camel_case_keys() {
    let presets = list_presets();
    let ids: Vec<&str> = presets.iter().map(|p| p.id.as_str()).collect();
    assert!(ids.contains(&"s1ap-demo"));
    assert!(ids.contains(&"nr-rrc-demo"));
    assert!(ids.contains(&"lte-rrc-mini"));

    // Verify exact camelCase JSON keys required by docs/desktop-ipc-contract.md
    let first = serde_json::to_value(&presets[0]).expect("serialize PresetSummary");
    let obj = first.as_object().expect("JSON object");
    for key in [
        "id",
        "name",
        "description",
        "defaultRule",
        "defaultRoot",
        "sampleHex",
        "sampleName",
        "defaultProfile",
        "isLocal3gpp",
    ] {
        assert!(obj.contains_key(key), "missing PresetSummary key `{key}`");
    }
}

#[test]
fn s1ap_demo_preset_compiles_with_ioc_and_simd_and_roundtrips_all_formats() {
    let state = AppState::new();
    let ws = state
        .load_preset(LoadPresetRequest {
            preset_id: "s1ap-demo".to_owned(),
        })
        .expect("load s1ap-demo");

    assert_eq!(ws.default_rule, EncodingRuleDto::Aper);
    assert_eq!(ws.default_root, "S1AP-PDU");
    assert!(ws.stats.ioc_kind_counts.dense_lut >= 1, "expected DenseLut IOC set");
    assert!(ws.stats.ioc_kind_counts.simd_soa_u16 >= 1, "expected SimdSoaU16 IOC set");
    assert!(
        ws.stats.simd_hint_counts.fixed_bit_window >= 1,
        "expected NasQuickMeta FixedBitWindow hint"
    );
    assert!(
        ws.stats.simd_hint_counts.restricted_string_pack >= 1,
        "expected ENBname RestrictedStringPack hint"
    );

    // Decode built-in sampleHex and assert 100% bit coverage + rich APER spans
    let traced = decode_pdu(
        &state,
        DecodePduRequest {
            workspace_id: ws.workspace_id.clone(),
            rule: EncodingRuleDto::Aper,
            root_type: ws.default_root.clone(),
            hex: ws.sample_hex.clone(),
        },
    )
    .expect("decode s1ap-demo sampleHex");

    assert!(traced.has_complete_coverage, "s1ap-demo must have complete bit coverage");
    assert_eq!(traced.hex, ws.sample_hex);
    assert!(traced.nodes.len() >= 15);
    assert!(traced.spans.iter().any(|s| s.role_label.contains("Open Type")));
    assert!(traced.spans.iter().any(|s| s.x691_clause == "X.691 §11.1.4"));
    for (idx, node) in traced.nodes.iter().enumerate() {
        assert_eq!(node.id as usize, idx, "node.id must equal array index");
    }

    // Canonical round-trip across JSON, XML, and ASN.1 Value Notation
    for (fmt, payload) in [
        (PayloadFormatDto::Json, traced.formats.json.clone()),
        (PayloadFormatDto::Xml, traced.formats.xml.clone()),
        (PayloadFormatDto::Asn1, traced.formats.asn1.clone()),
    ] {
        let rt = encode_and_trace(
            &state,
            EncodeAndTraceRequest {
                workspace_id: ws.workspace_id.clone(),
                rule: EncodingRuleDto::Aper,
                root_type: ws.default_root.clone(),
                input_format: fmt,
                payload,
                prev_hex: Some(traced.hex.clone()),
            },
        )
        .unwrap_or_else(|e| panic!("s1ap-demo round-trip failed for {fmt:?}: {e}"));
        assert_eq!(rt.hex, traced.hex, "canonical round-trip mismatch for {fmt:?}");
        assert!(rt.has_complete_coverage);
        assert!(rt.diff_byte_indices.is_empty(), "identical round-trip must have 0 diff bytes");
    }

    // Modify eNB-UE-S1AP-ID in JSON and confirm diffByteIndices detects exact changed bytes
    let mut json_val: Value = serde_json::from_str(&traced.formats.json).expect("parse json");
    json_val["initiatingMessage"]["value"]["protocolIEs"][0]["value"] = Value::from(999999);
    let edited = encode_and_trace(
        &state,
        EncodeAndTraceRequest {
            workspace_id: ws.workspace_id.clone(),
            rule: EncodingRuleDto::Aper,
            root_type: ws.default_root.clone(),
            input_format: PayloadFormatDto::Json,
            payload: serde_json::to_string(&json_val).unwrap(),
            prev_hex: Some(traced.hex.clone()),
        },
    )
    .expect("re-encode modified s1ap-demo");
    assert_ne!(edited.hex, traced.hex);
    assert!(edited.has_complete_coverage);
    assert!(!edited.diff_byte_indices.is_empty(), "modified PDU must report changed byte indices");

    // IR Inspection
    let ir = inspect_ir(
        &state,
        InspectIrRequest {
            workspace_id: ws.workspace_id.clone(),
            rule: EncodingRuleDto::Aper,
            query: Some("NasQuickMeta".to_owned()),
            limit: Some(50),
        },
    )
    .expect("inspect_ir s1ap-demo");
    let nas_meta = ir
        .types
        .iter()
        .find(|t| t.name == "NasQuickMeta")
        .expect("NasQuickMeta type present");
    assert_eq!(nas_meta.simd_hint, "FixedBitWindow");
    assert_eq!(nas_meta.fixed_bit_width, 12);
    assert!(ir.ioc_sets.iter().any(|s| s.dispatch_kind == "DenseLut"));
    assert!(ir.ioc_sets.iter().any(|s| s.dispatch_kind == "SimdSoaU16"));

    // 3-Tier Hybrid Rust Codegen with built-in profile -> Tier 0 + Tier 1 + Tier 2!
    let generated = generate_rust(
        &state,
        GenerateRustRequest {
            workspace_id: ws.workspace_id,
            rule: EncodingRuleDto::Aper,
            roots: vec!["S1AP-PDU".to_owned()],
            profile_text: ws.default_profile,
            storage_policy: Some("pool".to_owned()),
            path_caps: BTreeMap::from([("InitialUEMessage.protocolIEs".to_owned(), 16)]),
            force_tier: None,
        },
    )
    .expect("generate_rust s1ap-demo");
    assert!(generated.code.contains("#![no_std]"));
    assert!(generated.code.contains("use vasn_codec_aper::*;"));
    assert!(generated.tier2_count >= 1, "expected Tier 2 hot types");
    assert!(generated.tier0_count >= 1, "expected Tier 0 cold types (e.g. ColdAuditReport)");
    assert_eq!(
        generated.type_tiers.len(),
        generated.tier0_count + generated.tier1_count + generated.tier2_count
    );
}

#[test]
fn nr_rrc_demo_preset_compiles_with_18bit_fusion_simd_batches_and_roundtrips() {
    let state = AppState::new();
    let ws = state
        .load_preset(LoadPresetRequest {
            preset_id: "nr-rrc-demo".to_owned(),
        })
        .expect("load nr-rrc-demo");

    assert_eq!(ws.default_rule, EncodingRuleDto::Uper);
    assert_eq!(ws.default_root, "DL-DCCH-Message");
    assert!(ws.stats.simd_hint_counts.fixed_bit_window >= 1);
    assert!(ws.stats.simd_hint_counts.batch_constrained_int >= 2);

    let ir = inspect_ir(
        &state,
        InspectIrRequest {
            workspace_id: ws.workspace_id.clone(),
            rule: EncodingRuleDto::Uper,
            query: Some("FastPhyGrant".to_owned()),
            limit: Some(20),
        },
    )
    .expect("inspect FastPhyGrant");
    let grant = ir
        .types
        .iter()
        .find(|t| t.name == "FastPhyGrant")
        .expect("FastPhyGrant entry present");
    assert_eq!(grant.fixed_bit_width, 18);
    assert_eq!(grant.simd_hint, "FixedBitWindow");

    let traced = decode_pdu(
        &state,
        DecodePduRequest {
            workspace_id: ws.workspace_id.clone(),
            rule: EncodingRuleDto::Uper,
            root_type: ws.default_root.clone(),
            hex: ws.sample_hex.clone(),
        },
    )
    .expect("decode nr-rrc-demo sampleHex");

    assert!(traced.has_complete_coverage, "nr-rrc-demo must have complete bit coverage");
    assert_eq!(traced.hex, ws.sample_hex);
    assert!(traced.nodes.iter().any(|n| n.is_extension), "expected decoded extension group nodes");

    for (fmt, payload) in [
        (PayloadFormatDto::Json, traced.formats.json.clone()),
        (PayloadFormatDto::Xml, traced.formats.xml.clone()),
        (PayloadFormatDto::Asn1, traced.formats.asn1.clone()),
    ] {
        let rt = encode_and_trace(
            &state,
            EncodeAndTraceRequest {
                workspace_id: ws.workspace_id.clone(),
                rule: EncodingRuleDto::Uper,
                root_type: ws.default_root.clone(),
                input_format: fmt,
                payload,
                prev_hex: Some(traced.hex.clone()),
            },
        )
        .unwrap_or_else(|e| panic!("nr-rrc-demo round-trip failed for {fmt:?}: {e}"));
        assert_eq!(rt.hex, traced.hex, "nr-rrc-demo mismatch for {fmt:?}");
        assert!(rt.diff_byte_indices.is_empty());
    }

    let generated = generate_rust(
        &state,
        GenerateRustRequest {
            workspace_id: ws.workspace_id,
            rule: EncodingRuleDto::Uper,
            roots: vec!["DL-DCCH-Message".to_owned()],
            profile_text: ws.default_profile,
            storage_policy: None,
            path_caps: BTreeMap::new(),
            force_tier: None,
        },
    )
    .expect("generate_rust nr-rrc-demo");
    assert!(generated.code.contains("use vasn_codec_uper::*;"));
    assert!(generated.tier2_count >= 1);
    assert!(generated.tier0_count >= 1);
}

#[test]
fn lte_rrc_mini_preset_compiles_and_roundtrips_containing_and_batches() {
    let state = AppState::new();
    let ws = state
        .load_preset(LoadPresetRequest {
            preset_id: "lte-rrc-mini".to_owned(),
        })
        .expect("load lte-rrc-mini");

    assert_eq!(ws.default_rule, EncodingRuleDto::Uper);
    assert_eq!(ws.default_root, "Mini-DL-DCCH-Message");

    let traced = decode_pdu(
        &state,
        DecodePduRequest {
            workspace_id: ws.workspace_id.clone(),
            rule: EncodingRuleDto::Uper,
            root_type: ws.default_root.clone(),
            hex: ws.sample_hex.clone(),
        },
    )
    .expect("decode lte-rrc-mini sampleHex");

    assert!(traced.has_complete_coverage, "lte-rrc-mini must have complete bit coverage");
    assert_eq!(traced.hex, ws.sample_hex);

    for (fmt, payload) in [
        (PayloadFormatDto::Json, traced.formats.json.clone()),
        (PayloadFormatDto::Xml, traced.formats.xml.clone()),
        (PayloadFormatDto::Asn1, traced.formats.asn1.clone()),
    ] {
        let rt = encode_and_trace(
            &state,
            EncodeAndTraceRequest {
                workspace_id: ws.workspace_id.clone(),
                rule: EncodingRuleDto::Uper,
                root_type: ws.default_root.clone(),
                input_format: fmt,
                payload,
                prev_hex: Some(traced.hex.clone()),
            },
        )
        .unwrap_or_else(|e| panic!("lte-rrc-mini round-trip failed for {fmt:?}: {e}"));
        assert_eq!(rt.hex, traced.hex, "lte-rrc-mini mismatch for {fmt:?}");
    }

    // Verify force_tier override works cleanly
    let forced = generate_rust(
        &state,
        GenerateRustRequest {
            workspace_id: ws.workspace_id,
            rule: EncodingRuleDto::Uper,
            roots: vec!["Mini-DL-DCCH-Message".to_owned()],
            profile_text: String::new(),
            storage_policy: Some("static-cap=8".to_owned()),
            path_caps: BTreeMap::new(),
            force_tier: Some(UnrollTierDto::Tier0),
        },
    )
    .expect("generate_rust forced tier0");
    assert_eq!(forced.tier1_count, 0);
    assert_eq!(forced.tier2_count, 0);
    assert!(forced.tier0_count >= 1);
}

#[test]
fn compile_sources_and_error_handling_validation() {
    let state = AppState::new();

    // Custom compile_sources with storage policy
    let ws = state
        .compile_sources(CompileSourcesRequest {
            name: "TinyTest".to_owned(),
            sources: vec![SourceFileDto {
                filename: "Tiny.asn".to_owned(),
                content: "Tiny DEFINITIONS AUTOMATIC TAGS ::= BEGIN\n\
                          Msg ::= SEQUENCE { a INTEGER (0..255), items SEQUENCE (SIZE (1..8)) OF BOOLEAN }\n\
                          END\n"
                    .to_owned(),
            }],
            storage_policy: Some("static-cap=8".to_owned()),
            path_caps: BTreeMap::new(),
        })
        .expect("compile TinyTest");
    assert_eq!(ws.default_root, "Msg");

    // 1. Malformed hex
    let err = decode_pdu(
        &state,
        DecodePduRequest {
            workspace_id: ws.workspace_id.clone(),
            rule: EncodingRuleDto::Uper,
            root_type: "Msg".to_owned(),
            hex: "ZZZZ".to_owned(),
        },
    )
    .expect_err("malformed hex must fail");
    assert_eq!(err.code, "INVALID_HEX");

    // 2. Oversized hex (> 256 KiB decoded bytes)
    let huge_hex = "00".repeat(256 * 1024 + 1);
    let err = decode_pdu(
        &state,
        DecodePduRequest {
            workspace_id: ws.workspace_id.clone(),
            rule: EncodingRuleDto::Uper,
            root_type: "Msg".to_owned(),
            hex: huge_hex,
        },
    )
    .expect_err("oversized hex must fail");
    assert_eq!(err.code, "PAYLOAD_TOO_LARGE");

    // 3. Unknown workspace
    let err = decode_pdu(
        &state,
        DecodePduRequest {
            workspace_id: "ws-999999".to_owned(),
            rule: EncodingRuleDto::Uper,
            root_type: "Msg".to_owned(),
            hex: "00".to_owned(),
        },
    )
    .expect_err("missing workspace must fail");
    assert_eq!(err.code, "WORKSPACE_NOT_FOUND");

    // 4. Invalid export path (non-.rs suffix & NUL byte)
    let err = export_rust_file(ExportRustRequest {
        path: "/tmp/not_rust.txt".to_owned(),
        content: "// hi".to_owned(),
    })
    .expect_err("non-.rs export path must fail");
    assert_eq!(err.code, "INVALID_PATH");

    let err = export_rust_file(ExportRustRequest {
        path: "/tmp/bad\0.rs".to_owned(),
        content: "// hi".to_owned(),
    })
    .expect_err("NUL byte export path must fail");
    assert_eq!(err.code, "INVALID_PATH");

    // 5. Valid atomic .rs export & cleanup
    let tmp_rs = std::env::temp_dir().join(format!("vasn_desktop_test_{}.rs", std::process::id()));
    let exported = export_rust_file(ExportRustRequest {
        path: tmp_rs.display().to_string(),
        content: "// exported ok\n".to_owned(),
    })
    .expect("valid .rs export");
    assert_eq!(exported.bytes_written, "// exported ok\n".len());
    assert_eq!(std::fs::read_to_string(&tmp_rs).unwrap(), "// exported ok\n");
    let _ = std::fs::remove_file(&tmp_rs);

    // 6. load_local_paths rejects non-.asn file
    let err = state
        .load_local_paths(LoadLocalPathsRequest {
            paths: vec!["Cargo.toml".to_owned()],
        })
        .expect_err("non-.asn local path must fail");
    assert_eq!(err.code, "INVALID_PATH");

    // 7. Invalid profile syntax
    let err = generate_rust(
        &state,
        GenerateRustRequest {
            workspace_id: ws.workspace_id,
            rule: EncodingRuleDto::Uper,
            roots: vec!["Msg".to_owned()],
            profile_text: "not_a_valid_directive = 123".to_owned(),
            storage_policy: None,
            path_caps: BTreeMap::new(),
            force_tier: None,
        },
    )
    .expect_err("bad profile must fail");
    assert_eq!(err.code, "PROFILE_ERROR");
}

#[test]
fn canonical_preset_sample_hexes_match_real_encodings() {
    let state = AppState::new();

    // 1. S1AP-Demo InitialUEMessage with all 6 IEs
    let s1ap_ws = state
        .load_preset(LoadPresetRequest {
            preset_id: "s1ap-demo".to_owned(),
        })
        .expect("load s1ap-demo");
    let s1ap_json = r#"{
        "initiatingMessage": {
            "procedureCode": 12,
            "criticality": "ignore",
            "value": {
                "protocolIEs": [
                    { "id": 8, "criticality": "reject", "value": 107187 },
                    { "id": 26, "criticality": "reject", "value": "0741710809101010" },
                    { "id": 67, "criticality": "reject", "value": { "pLMNidentity": "00F110", "tAC": "012C" } },
                    { "id": 100, "criticality": "ignore", "value": { "pLMNidentity": "00F110", "cell-ID": "0001101000101011001111000100" } },
                    { "id": 134, "criticality": "ignore", "value": "mo-Signalling" },
                    { "id": 180, "criticality": "ignore", "value": { "securityHeader": 2, "epsAttachType": 1, "activeFlag": true, "tscFlag": false, "ksi": 5 } }
                ]
            }
        }
    }"#;
    let s1ap_traced = encode_and_trace(
        &state,
        EncodeAndTraceRequest {
            workspace_id: s1ap_ws.workspace_id,
            rule: EncodingRuleDto::Aper,
            root_type: "S1AP-PDU".to_owned(),
            input_format: PayloadFormatDto::Json,
            payload: s1ap_json.to_owned(),
            prev_hex: None,
        },
    )
    .expect("encode s1ap-demo sample");
    println!("S1AP_DEMO_SAMPLE_HEX = {}", s1ap_traced.hex);

    // 2. NR-RRC-Demo RRCReconfiguration exercising FastPhyGrant, RsrpMeasBatch, CellPciBatch, NAS, and [[ 2: ... ]] ext group
    let nr_ws = state
        .load_preset(LoadPresetRequest {
            preset_id: "nr-rrc-demo".to_owned(),
        })
        .expect("load nr-rrc-demo");
    let nr_json = r#"{
        "message": {
            "c1": {
                "rrcReconfiguration": {
                    "rrc-TransactionIdentifier": 2,
                    "criticalExtensions": {
                        "rrcReconfiguration": {
                            "fastPhyGrant": {
                                "slotOffset": 5,
                                "mcsIndex": 19,
                                "harqProcessId": 6,
                                "ndi": true,
                                "rvIndex": 2,
                                "tpcCommand": 3
                            },
                            "rsrpMeasBatch": [92, 88, 75, 101],
                            "cellPciBatch": [128, 341, 1004],
                            "dedicatedNasInfo": "7E0041010203",
                            "beamFailureTimer": "ms50",
                            "powerBoostDb": 6
                        }
                    }
                }
            }
        }
    }"#;
    let nr_traced = encode_and_trace(
        &state,
        EncodeAndTraceRequest {
            workspace_id: nr_ws.workspace_id,
            rule: EncodingRuleDto::Uper,
            root_type: "DL-DCCH-Message".to_owned(),
            input_format: PayloadFormatDto::Json,
            payload: nr_json.to_owned(),
            prev_hex: None,
        },
    )
    .expect("encode nr-rrc-demo sample");
    println!("NR_RRC_DEMO_SAMPLE_HEX = {}", nr_traced.hex);

    // 3. LTE-RRC-Mini MiniRRCReconfiguration exercising CONTAINING RadioBearerConfig, 10-bit MeasBatch, BIT STRING CONTAINING FastControlBlock, and v2 CONTAINING CellGroupConfig
    let lte_ws = state
        .load_preset(LoadPresetRequest {
            preset_id: "lte-rrc-mini".to_owned(),
        })
        .expect("load lte-rrc-mini");
    let lte_json = r#"{
        "message": {
            "c1": {
                "rrcReconfiguration": {
                    "rrc-TransactionIdentifier": 1,
                    "criticalExtensions": {
                        "c1": {
                            "rrcReconfiguration-r1": {
                                "radioBearerConfig": {
                                    "$containing": {
                                        "drbIdentity": 5,
                                        "reestablish": true,
                                        "discardTimer": "ms50"
                                    }
                                },
                                "measBatchSamples": [120, 480, 912, 333],
                                "bitEncodedControl": {
                                    "$containing": {
                                        "slotOffset": 11,
                                        "ackRequired": true,
                                        "mcsIndex": 22
                                    }
                                },
                                "lateNonCriticalExtension": "CAFE"
                            }
                        }
                    }
                }
            }
        }
    }"#;
    let lte_traced = encode_and_trace(
        &state,
        EncodeAndTraceRequest {
            workspace_id: lte_ws.workspace_id,
            rule: EncodingRuleDto::Uper,
            root_type: "Mini-DL-DCCH-Message".to_owned(),
            input_format: PayloadFormatDto::Json,
            payload: lte_json.to_owned(),
            prev_hex: None,
        },
    )
    .expect("encode lte-rrc-mini sample");
    println!("LTE_RRC_MINI_SAMPLE_HEX = {}", lte_traced.hex);

    assert_eq!(s1ap_ws.sample_hex, s1ap_traced.hex);
    assert_eq!(nr_ws.sample_hex, nr_traced.hex);
    assert_eq!(lte_ws.sample_hex, lte_traced.hex);
}

#[test]
fn dto_json_keys_match_ipc_contract_and_lru_evicts_oldest() {
    let state = AppState::new();
    let ws = state
        .load_preset(LoadPresetRequest {
            preset_id: "s1ap-demo".to_owned(),
        })
        .expect("load s1ap-demo");

    // Verify WorkspaceLoadedResponse camelCase keys
    let ws_json = serde_json::to_value(&ws).expect("serialize WorkspaceLoadedResponse");
    for k in [
        "workspaceId",
        "name",
        "sources",
        "defaultRule",
        "defaultRoot",
        "sampleHex",
        "defaultProfile",
        "modules",
        "rootTypes",
        "stats",
    ] {
        assert!(ws_json.get(k).is_some(), "missing WorkspaceLoadedResponse key `{k}`");
    }
    assert!(ws_json["stats"]["iocKindCounts"].get("simdSoaU16").is_some());
    assert!(ws_json["stats"]["iocKindCounts"].get("sortedI64").is_some());
    assert!(ws_json["stats"]["simdHintCounts"].get("simdIocU16").is_some());

    // Verify TraceResponse camelCase keys
    let traced = decode_pdu(
        &state,
        DecodePduRequest {
            workspace_id: ws.workspace_id.clone(),
            rule: EncodingRuleDto::Aper,
            root_type: ws.default_root.clone(),
            hex: ws.sample_hex.clone(),
        },
    )
    .expect("decode s1ap-demo");
    let tr_json = serde_json::to_value(&traced).expect("serialize TraceResponse");
    for k in [
        "workspaceId",
        "rule",
        "rootType",
        "hex",
        "bytes",
        "totalBits",
        "hasCompleteCoverage",
        "rootNodeId",
        "nodes",
        "spans",
        "formats",
        "diffByteIndices",
    ] {
        assert!(tr_json.get(k).is_some(), "missing TraceResponse key `{k}`");
    }
    assert!(tr_json["spans"][0].get("x691Clause").is_some());
    assert!(tr_json["formats"].get("jsonSpans").is_some());

    // Verify LRU eviction beyond 32 workspaces evicts ws-1 while keeping newest
    let first_id = ws.workspace_id;
    let mut last_id = first_id.clone();
    for i in 0..33 {
        let next = state
            .compile_sources(CompileSourcesRequest {
                name: format!("EvictTest-{i}"),
                sources: vec![SourceFileDto {
                    filename: "M.asn".to_owned(),
                    content: "M DEFINITIONS ::= BEGIN A ::= BOOLEAN END".to_owned(),
                }],
                storage_policy: None,
                path_caps: BTreeMap::new(),
            })
            .expect("compile tiny workspace");
        last_id = next.workspace_id;
    }
    assert!(state.get_workspace(&first_id).is_err(), "oldest workspace should be evicted");
    assert!(state.get_workspace(&last_id).is_ok(), "newest workspace should remain cached");
}

#[test]
fn filesystem_hardening_rejects_symlinks_and_parent_dir_traversal() {
    let state = AppState::new();

    // 1. export_rust_file rejects `..` components
    let err = export_rust_file(ExportRustRequest {
        path: "/tmp/../tmp/escape.rs".to_owned(),
        content: "// bad".to_owned(),
    })
    .expect_err("export path with .. must fail");
    assert_eq!(err.code, "INVALID_PATH");

    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;

        let base = std::env::temp_dir().join(format!(
            "vasn_fs_hardening_test_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).expect("create temp test dir");

        let real_rs = base.join("real.rs");
        std::fs::write(&real_rs, "// original").expect("write real.rs");
        let sym_rs = base.join("link.rs");
        symlink(&real_rs, &sym_rs).expect("create symlink link.rs");

        // 2. export_rust_file rejects symlink target without modifying real_rs
        let err = export_rust_file(ExportRustRequest {
            path: sym_rs.display().to_string(),
            content: "// overwritten".to_owned(),
        })
        .expect_err("export_rust_file must reject symlink target");
        assert_eq!(err.code, "INVALID_PATH");
        assert_eq!(
            std::fs::read_to_string(&real_rs).unwrap(),
            "// original",
            "symlink target must remain untouched"
        );

        // 3. load_local_paths rejects direct symlink and symlink inside a directory
        let real_asn = base.join("real.asn");
        std::fs::write(&real_asn, "M DEFINITIONS ::= BEGIN A ::= BOOLEAN END")
            .expect("write real.asn");
        let sym_asn = base.join("link.asn");
        symlink(&real_asn, &sym_asn).expect("create symlink link.asn");

        let err_direct = state
            .load_local_paths(LoadLocalPathsRequest {
                paths: vec![sym_asn.display().to_string()],
            })
            .expect_err("load_local_paths must reject direct symlink");
        assert_eq!(err_direct.code, "INVALID_PATH");

        let err_dir = state
            .load_local_paths(LoadLocalPathsRequest {
                paths: vec![base.display().to_string()],
            })
            .expect_err("load_local_paths must reject symlink inside directory");
        assert_eq!(err_dir.code, "INVALID_PATH");

        let _ = std::fs::remove_dir_all(&base);
    }
}

#[test]
fn alias_unwrapping_and_complete_x691_extension_marker_clauses() {
    let state = AppState::new();
    let schema_src = r#"
        ExtClauseTest DEFINITIONS AUTOMATIC TAGS ::= BEGIN
        AliasPrintable ::= PrintableString (SIZE (1..16, ...))
        AliasBits      ::= BIT STRING (SIZE (4..8, ...))
        AliasOctets    ::= OCTET STRING (SIZE (1..4, ...))
        AliasSeqOf     ::= SEQUENCE (SIZE (1..4, ...)) OF INTEGER (0..7)
        AliasInt       ::= INTEGER (0..15, ...)
        AliasEnum      ::= ENUMERATED { a, b, ... }
        OuterPrintable ::= AliasPrintable
        OuterBits      ::= AliasBits
        OuterOctets    ::= AliasOctets
        OuterSeqOf     ::= AliasSeqOf
        OuterInt       ::= AliasInt
        OuterEnum      ::= AliasEnum
        Holder ::= SEQUENCE {
            p   OuterPrintable,
            b   OuterBits,
            o   OuterOctets,
            s   OuterSeqOf,
            i   OuterInt,
            e   OuterEnum,
            ...
        }
        END
    "#;

    let ws = state
        .compile_sources(CompileSourcesRequest {
            name: "ExtClauseTest".to_owned(),
            sources: vec![SourceFileDto {
                filename: "ExtClauseTest.asn".to_owned(),
                content: schema_src.to_owned(),
            }],
            storage_policy: None,
            path_caps: BTreeMap::new(),
        })
        .expect("compile ExtClauseTest");

    let payload = r#"{
        "p": "ABC",
        "b": "10101",
        "o": "AABB",
        "s": [1, 2],
        "i": 5,
        "e": "b"
    }"#;
    let traced = encode_and_trace(
        &state,
        EncodeAndTraceRequest {
            workspace_id: ws.workspace_id,
            rule: EncodingRuleDto::Uper,
            root_type: "Holder".to_owned(),
            input_format: PayloadFormatDto::Json,
            payload: payload.to_owned(),
            prev_hex: None,
        },
    )
    .expect("encode_and_trace Holder");
    assert!(traced.has_complete_coverage);

    let ext_clause_for = |field: &str| -> String {
        let node = traced
            .nodes
            .iter()
            .find(|n| n.field_name == field)
            .unwrap_or_else(|| panic!("missing node `{field}`"));
        let span = traced
            .spans
            .iter()
            .find(|s| s.node_id == node.id && matches!(s.role, crate::core::SpanRoleDto::ExtMarker))
            .unwrap_or_else(|| panic!("missing ExtMarker span on `{field}`"));
        span.x691_clause.clone()
    };

    assert_eq!(ext_clause_for("Holder"), "X.691 §19.1");
    assert_eq!(ext_clause_for("p"), "X.691 §30.4");
    assert_eq!(ext_clause_for("b"), "X.691 §16.6");
    assert_eq!(ext_clause_for("o"), "X.691 §17.3");
    assert_eq!(ext_clause_for("s"), "X.691 §20.4");
    assert_eq!(ext_clause_for("i"), "X.691 §13.1");
    assert_eq!(ext_clause_for("e"), "X.691 §14.3");
}




#[test]
fn physical_examples_directory_discovery_and_companion_sample_loading() {
    let defaults = crate::core::get_default_paths();
    let examples_dir = defaults
        .examples_dir
        .as_deref()
        .expect("repo physical examples/ directory must be discovered");
    assert!(
        std::path::Path::new(examples_dir).is_dir(),
        "examples_dir must point to a real directory: {examples_dir}"
    );
    assert!(
        defaults.examples.len() >= 3,
        "expected at least 3 physical example dirs, got {}",
        defaults.examples.len()
    );

    let s1ap = defaults
        .examples
        .iter()
        .find(|e| e.id == "s1ap-demo")
        .expect("s1ap-demo example must exist on disk");

    let state = AppState::new();
    let ws = state
        .load_local_paths(LoadLocalPathsRequest {
            paths: vec![s1ap.path.clone()],
        })
        .expect("load examples/s1ap-demo via load_local_paths");
    assert_eq!(ws.name, "s1ap-demo");
    assert_eq!(ws.default_rule, EncodingRuleDto::Aper);
    assert_eq!(ws.default_root, "S1AP-PDU");
    assert!(
        !ws.sample_hex.is_empty(),
        "companion sample.hex must be auto-loaded from examples/s1ap-demo"
    );
    assert!(
        ws.default_profile.contains("S1AP-PDU"),
        "companion hot.vasn-profile must be auto-loaded"
    );
}
