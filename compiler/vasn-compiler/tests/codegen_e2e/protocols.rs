#![allow(unused_imports)]
use crate::*;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Once;
use std::sync::atomic::{AtomicU64, Ordering};

use vasn_compiler::codegen::{OptDiagnosticKind, UnrollReason};
use vasn_compiler::{
    ApiExportPolicy, CodegenConfig, CodegenError, CodegenProfile, CodegenRule, CompilerConfig,
    UnrollPolicy, compile_files, compile_sources, generate_rust, plan_codegen,
};


#[test]
fn codegen_profile_parser_and_recursive_cycle_breaking_e2e() {
    // 1. Verify `.vasn-profile` parsing for `roots`, `unroll`, `hot`, `api`, and `flatten_protocol_ie`.
    let profile = CodegenProfile::parse(
        r#"
        # Entry roots & hot paths
        roots = S1AP-PDU, InitiatingMessage
        hot = S1AP-PDU, InitiatingMessage
        hot = S1SetupRequest -- inline comment
        hot_depth = 5
        unroll = all // Pareto override
        api = all
        "#,
    )
    .expect("parse valid .vasn-profile");
    assert_eq!(profile.roots, vec!["S1AP-PDU", "InitiatingMessage"]);
    assert_eq!(
        profile.hot_types,
        vec!["S1AP-PDU", "InitiatingMessage", "S1SetupRequest"]
    );
    assert_eq!(profile.hot_depth, 5);
    assert_eq!(profile.unroll, UnrollPolicy::All);
    assert_eq!(profile.api_export, ApiExportPolicy::All);
    assert_eq!(
        CodegenProfile::default().api_export,
        ApiExportPolicy::Roots,
        "default api_export policy must be Roots"
    );
    assert_eq!(
        CodegenProfile::parse("api = all").unwrap().api_export,
        ApiExportPolicy::All
    );
    assert_eq!(
        CodegenProfile::parse("api = roots").unwrap().api_export,
        ApiExportPolicy::Roots
    );
    assert!(CodegenProfile::parse("api = ").is_err());
    assert!(CodegenProfile::parse("api = S1SetupRequest").is_err());
    assert!(CodegenProfile::parse("api = roots, S1SetupRequest").is_err());

    for (raw, expected) in [
        ("none", UnrollPolicy::None),
        ("NONE", UnrollPolicy::None),
        ("auto", UnrollPolicy::Auto),
        ("Auto", UnrollPolicy::Auto),
        ("all", UnrollPolicy::All),
        ("ALL", UnrollPolicy::All),
    ] {
        let p = CodegenProfile::parse(&format!("unroll = {raw}")).expect("parse unroll policy");
        assert_eq!(p.unroll, expected);
    }

    assert!(CodegenProfile::parse("unknown_key = 1").is_err());
    assert!(CodegenProfile::parse("tier1_budget = 64").is_err());
    assert!(CodegenProfile::parse("tier1_depth = 2").is_err());
    assert!(CodegenProfile::parse("unroll = maybe").is_err());
    assert!(CodegenProfile::parse("simd_auto_unroll = false").is_err());
    assert!(CodegenProfile::parse("unroll_all = true").is_err());
    let legacy_err = CodegenProfile::parse("force_tier = unrolled")
        .expect_err("legacy force_tier directive must be rejected");
    let legacy_msg = legacy_err.to_string();
    assert!(
        legacy_msg.contains("unknown profile directive `force_tier`")
            && legacy_msg.contains(
                "expected roots, unroll, hot, hot_depth, api, flatten_protocol_ie, or cost.<field>"
            ),
        "unexpected legacy force_tier error message: {legacy_msg}"
    );
    assert!(CodegenProfile::parse("force_tier = table").is_err());
    assert!(CodegenProfile::parse("flatten_protocol_ie = true").unwrap().flatten_protocol_ie);
    assert!(!CodegenProfile::parse("flatten_protocol_ie = false").unwrap().flatten_protocol_ie);
    assert!(CodegenProfile::parse("flatten_protocol_ie = maybe").is_err());

    // 2. Verify recursive ASN.1 types (direct & mutual recursion) compile cleanly and round-trip
    //    via arena-allocated `&'a Node<'a>` across Table and Unrolled!
    let asn = r#"
        Recursive-Test DEFINITIONS AUTOMATIC TAGS ::= BEGIN
        TreeNode ::= SEQUENCE {
            id      INTEGER (0..255),
            child   TreeNode OPTIONAL,
            branch  MutualA  OPTIONAL
        }
        MutualA ::= SEQUENCE {
            flag    BOOLEAN,
            back    TreeNode OPTIONAL
        }
        END
    "#;
    let schema = compile_sources(&[("rec.asn", asn)], &CompilerConfig::default())
        .expect("compile recursive schema");
    let rlib_dir = ensure_runtime_rlibs();
    let tmp = TempDir::new("recursive");

    let mut built = Vec::new();
    for (name, profile) in [
        ("rec_tbl", CodegenProfile::pure_table()),
        ("rec_unr", CodegenProfile::full_unroll()),
    ] {
        let cfg = CodegenConfig {
            rule: CodegenRule::Uper,
            roots: vec!["TreeNode".to_owned()],
            profile,
            no_std_header: true,
        };
        let generated = generate_rust(&schema.tables.as_view(), &cfg).expect("generate recursive");
        assert!(
            generated.source.contains("&'a TreeNode<'a>"),
            "recursive edge must become arena-allocated `&'a TreeNode<'a>`"
        );
        let rlib =
            compile_generated_lib(&tmp.path, name, &generated.source, CodegenRule::Uper, &rlib_dir);
        built.push((name, rlib));
    }

    let driver = r#"
        use vasn_codec_uper::{AsnOpt, BumpArena, OpenTypeLenPredictor};

        fn main() {
            let mut pred = OpenTypeLenPredictor::new();
            let mut buf0 = [0u8; 64];
            let mut buf1 = [0u8; 64];
            let mut arena0_mem = [0u8; 1024];
            let mut arena1_mem = [0u8; 1024];

            let leaf0 = rec_tbl::TreeNode { id: 99, child: AsnOpt::none(), branch: AsnOpt::none() };
            let root0 = rec_tbl::TreeNode {
                id: 7,
                child: AsnOpt::some(&leaf0),
                branch: AsnOpt::some(rec_tbl::MutualA { flag: true, back: AsnOpt::some(&leaf0) }),
            };
            let enc0 = root0.encode_pdu(&mut buf0, &mut pred).unwrap();
            let mut a0 = BumpArena::new(&mut arena0_mem);
            let dec0 = rec_tbl::TreeNode::decode_pdu(enc0, &mut a0).unwrap();
            assert_eq!(*dec0, root0);

            let mut a1 = BumpArena::new(&mut arena1_mem);
            let dec1 = rec_unr::TreeNode::decode_pdu(enc0, &mut a1).unwrap();
            assert_eq!(dec1.id, 7);
            assert_eq!(dec1.child.get().unwrap().id, 99);
            assert_eq!(dec1.branch.as_ref().unwrap().back.get().unwrap().id, 99);
            let enc1 = dec1.encode_pdu(&mut buf1, &mut pred).unwrap();
            assert_eq!(enc1, enc0);
        }
    "#;
    let refs: Vec<(&str, &Path)> = built.iter().map(|(n, p)| (*n, p.as_path())).collect();
    compile_and_run_driver(&tmp.path, "run_rec", driver, CodegenRule::Uper, &rlib_dir, &refs);
}

#[test]
fn e2e_s1ap_35b_and_55b_across_table_hybrid_unrolled() {
    let Some(files) = collect_asn_files("s1ap") else {
        return;
    };
    let mut ccfg = CompilerConfig::default();
    ccfg.path_caps
        .insert("S1SetupRequest.protocolIEs".to_owned(), 16);
    let schema = compile_files(&files, &ccfg).expect("compile 3GPP S1AP");
    let rlib_dir = ensure_runtime_rlibs();
    let tmp = TempDir::new("s1ap");

    let specs = [
        ("s1ap_tbl", CodegenProfile::pure_table()),
        (
            "s1ap_hyb",
            CodegenProfile {
                hot_types: vec!["S1AP-PDU".to_owned(), "S1SetupRequest".to_owned()],
                ..CodegenProfile::default()
            },
        ),
        ("s1ap_unr", CodegenProfile::full_unroll()),
    ];

    let mut generated_list = Vec::new();
    for (name, profile) in specs {
        let is_table = profile.is_pure_table();
        let is_unroll_all = profile.unroll == UnrollPolicy::All;
        let cfg = CodegenConfig {
            rule: CodegenRule::Aper,
            roots: vec!["S1AP-PDU".to_owned()],
            profile,
            no_std_header: true,
        };
        let generated = generate_rust(&schema.tables.as_view(), &cfg).expect("generate S1AP Rust");
        assert!(
            !generated.source.contains("vasn_codec_uper"),
            "APER codegen must never reference vasn_codec_uper"
        );
        assert!(
            generated.source.contains("decode_open_type_reader")
                && !generated.source.contains("IR_IOC_SETS")
                && !generated.source.contains("IR_MEMBERS")
                && !generated.source.contains("IR_ENUM_VALUES")
                && !generated.source.contains("IR_EXT_GROUPS")
                && !generated.source.contains("IR_ROOT_TYPES")
                && !generated.source.contains("lookup_ioc_aper"),
            "S1AP codegen must dispatch directly via decode_with_key and omit dead IR_* tables"
        );
        assert!(
            generated.source.contains("encode_open_type_predicted"),
            "S1AP codegen must use encode_open_type_predicted"
        );
        assert!(
            generated
                .source
                .contains("FixedVec<ProtocolIeFieldS1SetupRequestIes<'a>, 16>"),
            "S1SetupRequest.protocolIEs cap=16 must emit FixedVec<_, 16>"
        );
        if is_table {
            assert!(generated.source.contains("APER_TABLE_SCHEMA"));
            assert!(generated.source.contains("APER_CUSTOM_META"));
            assert!(generated.source.contains("__aper_tbl_custom_decode"));
            assert!(generated.source.contains("__aper_tbl_custom_encode"));
            assert!(!generated.source.contains("APER_CUSTOM_CODECS"));
            assert!(generated.stats.table_count > 500);
            assert_eq!(generated.stats.unrolled_count, 0);
        } else if !is_unroll_all {
            assert!(generated.source.contains("APER_TABLE_SCHEMA"));
            assert!(generated.source.contains("APER_CUSTOM_META"));
            assert!(!generated.source.contains("APER_CUSTOM_CODECS"));
            assert!(generated.stats.table_count > 0);
            assert!(generated.stats.hot_unrolled_count > 0);
        } else {
            assert_eq!(generated.stats.table_count, 0);
            assert!(generated.stats.unrolled_count > 500);
            assert!(!generated.source.contains("IR_APER_TYPES"));
            assert!(!generated.source.contains("APER_TABLE_SCHEMA"));
        }
        generated_list.push((name, generated.source));
    }

    // Compile Table-mode, Tier 1, and Tier 2 S1AP crates in parallel!
    let rlibs: Vec<(&str, PathBuf)> = std::thread::scope(|s| {
        let handles: Vec<_> = generated_list
            .iter()
            .map(|(name, src)| {
                let cname: &str = name;
                let dir = &tmp.path;
                let rdir = &rlib_dir;
                s.spawn(move || {
                    let p = compile_generated_lib(dir, cname, src, CodegenRule::Aper, rdir);
                    (cname, p)
                })
            })
            .collect();
        handles.into_iter().map(|h| h.join().unwrap()).collect()
    });

    let driver = r#"
        use vasn_codec_aper::{BumpArena, OpenTypeLenPredictor};

        const S1_35B: [u8; 35] = [
            0x00, 0x11, 0x00, 0x1f, 0x00, 0x00, 0x03, 0x00, 0x3b, 0x00, 0x08, 0x00, 0x00, 0xf1,
            0x10, 0x00, 0x00, 0x01, 0x90, 0x00, 0x40, 0x00, 0x07, 0x00, 0x00, 0x00, 0x40, 0x00,
            0xf1, 0x10, 0x00, 0x89, 0x40, 0x01, 0x40,
        ];
        const S1_55B: [u8; 55] = [
            0x00, 0x11, 0x00, 0x33, 0x00, 0x00, 0x04, 0x00, 0x3b, 0x00, 0x08, 0x00, 0x02, 0xf8,
            0x39, 0x00, 0x12, 0x34, 0x50, 0x00, 0x3c, 0x40, 0x0d, 0x05, 0x00, 0x76, 0x61, 0x73,
            0x6e, 0x2d, 0x65, 0x4e, 0x42, 0x2d, 0x34, 0x32, 0x00, 0x40, 0x00, 0x0a, 0x00, 0x04,
            0x8d, 0x08, 0x02, 0xf8, 0x39, 0x00, 0xf1, 0x10, 0x00, 0x89, 0x40, 0x01, 0x60,
        ];

        macro_rules! verify_s1ap_tier {
            ($mod_name:ident) => {{
                let mut pred = OpenTypeLenPredictor::new();
                let mut arena_mem = [0u8; 16384];
                let mut out_buf = [0u8; 256];

                // 1. 35-byte tshark 4.2.2 S1SetupRequest
                {
                    let mut arena = BumpArena::new(&mut arena_mem);
                    let pdu = $mod_name::S1apPdu::decode_pdu(&S1_35B, &mut arena)
                        .expect("decode 35B S1SetupRequest");
                    let $mod_name::S1apPdu::InitiatingMessage(init) = pdu else {
                        panic!("expected InitiatingMessage");
                    };
                    assert_eq!(init.procedure_code, 17);
                    let $mod_name::InitiatingMessageValue::S1SetupRequest(ref req) = init.value else {
                        panic!("expected S1SetupRequest");
                    };
                    assert_eq!(req.protocol_ies.capacity(), 16);
                    assert_eq!(req.protocol_ies.len(), 3);
                    let ie0 = &req.protocol_ies.as_slice()[0];
                    assert_eq!(ie0.id, 59);
                    let $mod_name::S1SetupRequestProtocolIesItemValue::GlobalEnbId(ref genb) = ie0.value else {
                        panic!("expected GlobalEnbId");
                    };
                    assert_eq!(genb.plm_nidentity, [0x00, 0xF1, 0x10]);
                    assert_eq!(genb.enb_id, $mod_name::EnbId::MacroEnbId(0x00019));

                    let reencoded = pdu.encode_pdu(&mut out_buf, &mut pred).expect("encode 35B");
                    assert_eq!(reencoded, &S1_35B);
                }

                // 2. 55-byte S1SetupRequest (with eNBname + 2 Broadcast PLMNs)
                {
                    let mut arena = BumpArena::new(&mut arena_mem);
                    let pdu = $mod_name::S1apPdu::decode_pdu(&S1_55B, &mut arena)
                        .expect("decode 55B S1SetupRequest");
                    let $mod_name::S1apPdu::InitiatingMessage(init) = pdu else {
                        panic!("expected InitiatingMessage");
                    };
                    assert_eq!(init.procedure_code, 17);
                    let $mod_name::InitiatingMessageValue::S1SetupRequest(ref req) = init.value else {
                        panic!("expected S1SetupRequest");
                    };
                    assert_eq!(req.protocol_ies.capacity(), 16);
                    assert_eq!(req.protocol_ies.len(), 4);
                    let ie0 = &req.protocol_ies.as_slice()[0];
                    let $mod_name::S1SetupRequestProtocolIesItemValue::GlobalEnbId(ref genb) = ie0.value else {
                        panic!("expected GlobalEnbId");
                    };
                    assert_eq!(genb.plm_nidentity, [0x02, 0xF8, 0x39]);
                    assert_eq!(genb.enb_id, $mod_name::EnbId::MacroEnbId(0x12345));
                    let ie1 = &req.protocol_ies.as_slice()[1];
                    assert_eq!(ie1.id, 60);
                    let $mod_name::S1SetupRequestProtocolIesItemValue::EnBname(name) = ie1.value else {
                        panic!("expected EnBname");
                    };
                    assert_eq!(name, "vasn-eNB-42");

                    // Re-encode twice to exercise OpenTypeLenPredictor steady state.
                    let reenc1 = pdu.encode_pdu(&mut out_buf, &mut pred).expect("encode 55B #1");
                    assert_eq!(reenc1, &S1_55B);
                    let reenc2 = pdu.encode_pdu(&mut out_buf, &mut pred).expect("encode 55B #2");
                    assert_eq!(reenc2, &S1_55B);
                }
            }};
        }

        fn main() {
            verify_s1ap_tier!(s1ap_tbl);
            verify_s1ap_tier!(s1ap_hyb);
            verify_s1ap_tier!(s1ap_unr);
        }
    "#;

    let refs: Vec<(&str, &Path)> = rlibs.iter().map(|(n, p)| (*n, p.as_path())).collect();
    compile_and_run_driver(&tmp.path, "run_s1ap", driver, CodegenRule::Aper, &rlib_dir, &refs);
}

#[test]
fn e2e_lte_rrc_ul_ccch_across_table_simd_unrolled() {
    let Some(files) = collect_asn_files("lte-rrc") else {
        return;
    };
    let schema = compile_files(&files, &CompilerConfig::default()).expect("compile LTE RRC");
    let rlib_dir = ensure_runtime_rlibs();
    let tmp = TempDir::new("lte_rrc");

    let mut rlibs = Vec::new();
    for (name, profile) in [
        ("lte_tbl", CodegenProfile::pure_table()),
        ("lte_simd", CodegenProfile::default()), // Intentionally empty `hot_types` to prove SIMD-first auto-unrolling fuses S-TMSI!
        ("lte_unr", CodegenProfile::full_unroll()),
    ] {
        let is_table = profile.is_pure_table();
        let is_default_simd = profile.unroll == UnrollPolicy::Auto && profile.hot_types.is_empty();
        let cfg = CodegenConfig {
            rule: CodegenRule::Uper,
            roots: vec!["UL-CCCH-Message".to_owned()],
            profile,
            no_std_header: true,
        };
        let generated = generate_rust(&schema.tables.as_view(), &cfg).expect("generate LTE RRC");
        assert!(
            !generated.source.contains("vasn_codec_aper"),
            "UPER codegen must never reference vasn_codec_aper"
        );
        if is_table {
            assert!(generated.source.contains("UPER_TABLE_SCHEMA"));
            assert!(!generated.source.contains("vasn_simd::ops::bit_window"));
        } else {
            assert!(
                generated.source.contains("vasn_simd::ops::bit_window"),
                "{name} LTE RRC must fuse S-TMSI 40-bit window via vasn_simd::ops::bit_window"
            );
        }
        if is_default_simd {
            assert!(
                generated.stats.auto_unrolled_count > 0 && generated.stats.hot_unrolled_count == 0,
                "default SIMD-first mode without hot must promote SIMD types without HOT"
            );
        }
        let p =
            compile_generated_lib(&tmp.path, name, &generated.source, CodegenRule::Uper, &rlib_dir);
        rlibs.push((name, p));
    }

    let driver = r#"
        use vasn_codec_uper::{BumpArena, OpenTypeLenPredictor};

        const LTE_UL_CCCH: [u8; 6] = [0x41, 0x2d, 0xea, 0xdb, 0xee, 0xf6];

        macro_rules! verify_lte_tier {
            ($mod_name:ident) => {{
                let mut arena_mem = [0u8; 4096];
                let mut out_buf = [0u8; 32];
                let mut pred = OpenTypeLenPredictor::new();
                let mut arena = BumpArena::new(&mut arena_mem);

                let msg = $mod_name::UlCcchMessage::decode_pdu(&LTE_UL_CCCH, &mut arena)
                    .expect("decode LTE UL-CCCH-Message");
                let $mod_name::UlCcchMessageType::C1(
                    $mod_name::UlCcchMessageTypeC1::RrcConnectionRequest(ref req)
                ) = msg.message else {
                    panic!("expected RrcConnectionRequest");
                };
                let $mod_name::RrcConnectionRequestCriticalExtensions::RrcConnectionRequestR8(ref r8) =
                    req.critical_extensions else {
                    panic!("expected RrcConnectionRequestR8");
                };
                let $mod_name::InitialUeIdentity::STmsi(ref stmsi) = r8.ue_identity else {
                    panic!("expected S-TMSI");
                };
                assert_eq!(stmsi.mmec, 0x12);
                assert_eq!(stmsi.m_tmsi, 0xDEAD_BEEF);
                assert_eq!(r8.establishment_cause, $mod_name::EstablishmentCause::MoSignalling);
                assert_eq!(r8.spare, 0);

                let reencoded = msg.encode_pdu(&mut out_buf, &mut pred).expect("encode LTE");
                assert_eq!(reencoded, &LTE_UL_CCCH);
            }};
        }

        fn main() {
            verify_lte_tier!(lte_tbl);
            verify_lte_tier!(lte_simd);
            verify_lte_tier!(lte_unr);
        }
    "#;

    let refs: Vec<(&str, &Path)> = rlibs.iter().map(|(n, p)| (*n, p.as_path())).collect();
    compile_and_run_driver(&tmp.path, "run_lte", driver, CodegenRule::Uper, &rlib_dir, &refs);
}

#[test]
fn e2e_nr_rrc_ul_ccch_across_table_simd_unrolled() {
    let Some(files) = collect_asn_files("nr-rrc") else {
        return;
    };
    let schema = compile_files(&files, &CompilerConfig::default()).expect("compile NR RRC");
    let rlib_dir = ensure_runtime_rlibs();
    let tmp = TempDir::new("nr_rrc");

    let mut rlibs = Vec::new();
    for (name, profile) in [
        ("nr_tbl", CodegenProfile::pure_table()),
        ("nr_simd", CodegenProfile::default()),
        ("nr_unr", CodegenProfile::full_unroll()),
    ] {
        let is_table = profile.is_pure_table();
        let cfg = CodegenConfig {
            rule: CodegenRule::Uper,
            roots: vec!["UL-CCCH-Message".to_owned()],
            profile,
            no_std_header: true,
        };
        let generated = generate_rust(&schema.tables.as_view(), &cfg).expect("generate NR RRC");
        assert!(!generated.source.contains("vasn_codec_aper"));
        if is_table {
            assert!(generated.source.contains("UPER_TABLE_SCHEMA"));
            assert!(!generated.source.contains("vasn_simd::ops::bit_window"));
        } else {
            assert!(
                generated.source.contains("vasn_simd::ops::bit_window"),
                "{name} NR RRC must fuse fixed-width fields via vasn_simd::ops::bit_window"
            );
        }
        let p =
            compile_generated_lib(&tmp.path, name, &generated.source, CodegenRule::Uper, &rlib_dir);
        rlibs.push((name, p));
    }

    let driver = r#"
        use vasn_codec_uper::{BumpArena, OpenTypeLenPredictor};

        const NR_UL_CCCH: [u8; 6] = [0x15, 0x4a, 0xac, 0xce, 0xf1, 0x08];

        macro_rules! verify_nr_tier {
            ($mod_name:ident) => {{
                let mut arena_mem = [0u8; 4096];
                let mut out_buf = [0u8; 32];
                let mut pred = OpenTypeLenPredictor::new();
                let mut arena = BumpArena::new(&mut arena_mem);

                let msg = $mod_name::UlCcchMessage::decode_pdu(&NR_UL_CCCH, &mut arena)
                    .expect("decode NR UL-CCCH-Message");
                let $mod_name::UlCcchMessageType::C1(
                    $mod_name::UlCcchMessageTypeC1::RrcSetupRequest(ref req)
                ) = msg.message else {
                    panic!("expected RrcSetupRequest");
                };
                let ies = &req.rrc_setup_request;
                assert_eq!(ies.establishment_cause, $mod_name::EstablishmentCause::MoData);
                assert_eq!(ies.spare, 0);

                let reencoded = msg.encode_pdu(&mut out_buf, &mut pred).expect("encode NR");
                assert_eq!(reencoded, &NR_UL_CCCH);
            }};
        }

        fn main() {
            verify_nr_tier!(nr_tbl);
            verify_nr_tier!(nr_simd);
            verify_nr_tier!(nr_unr);
        }
    "#;

    let refs: Vec<(&str, &Path)> = rlibs.iter().map(|(n, p)| (*n, p.as_path())).collect();
    compile_and_run_driver(&tmp.path, "run_nr", driver, CodegenRule::Uper, &rlib_dir, &refs);
}

#[test]
fn e2e_mini_rrc_simd_batch_and_ext_groups_across_table_simd_unrolled() {
    let fixture = workspace_root().join("tests/fixtures/rrc_mini.asn");
    let schema = compile_files(&[&fixture], &CompilerConfig::default()).expect("compile rrc_mini");
    let rlib_dir = ensure_runtime_rlibs();
    let tmp = TempDir::new("mini_rrc");

    let mut rlibs = Vec::new();
    for (name, profile) in [
        ("mini_tbl", CodegenProfile::pure_table()),
        ("mini_simd", CodegenProfile::default()),
        (
            "mini_unr",
            CodegenProfile {
                hot_types: vec![
                    "Mini-DL-DCCH-Message".to_owned(),
                    "MiniFastControlBlock".to_owned(),
                    "MiniCellGroupConfig".to_owned(),
                ],
                unroll: UnrollPolicy::All,
                ..CodegenProfile::default()
            },
        ),
    ] {
        let is_table = profile.is_pure_table();
        let cfg = CodegenConfig {
            rule: CodegenRule::Uper,
            roots: vec![
                "Mini-DL-DCCH-Message".to_owned(),
                "MiniMeasurementBatch".to_owned(),
                "MiniCellGroupConfig".to_owned(),
                "MiniFastControlBlock".to_owned(),
            ],
            profile,
            no_std_header: true,
        };
        let generated = generate_rust(&schema.tables.as_view(), &cfg).expect("generate mini_rrc");
        assert!(
            generated.source.contains("decode_batch_constrained_u16")
                && generated.source.contains("encode_batch_constrained_u16"),
            "Mini-RRC must lower MiniMeasurementBatch to SIMD batch_int primitives"
        );
        if !is_table {
            assert!(
                generated.source.contains("vasn_simd::ops::bit_window"),
                "{name} MiniFastControlBlock must use FixedBitWindow fusion"
            );
        } else {
            assert!(!generated.source.contains("vasn_simd::ops::bit_window"));
        }
        let p =
            compile_generated_lib(&tmp.path, name, &generated.source, CodegenRule::Uper, &rlib_dir);
        rlibs.push((name, p));
    }

    let driver = r#"
        use vasn_codec_uper::{
            AsnOpt, BitReader, BitWriter, BumpArena, OpenTypeLenPredictor, finish_uper_pdu,
        };

        fn main() {
            let mut pred = OpenTypeLenPredictor::new();

            // 1. SIMD batch_int: MiniMeasurementBatch ::= SEQUENCE (SIZE(1..32)) OF INTEGER (0..1023)
            let samples: &[u16] = &[0, 1, 42, 511, 512, 1022, 1023, 777, 13, 999];
            let mut b0 = [0u8; 64];
            let mut b1 = [0u8; 64];
            let mut b2 = [0u8; 64];
            let mut a0_mem = [0u8; 2048];
            let mut a1_mem = [0u8; 2048];
            let mut a2_mem = [0u8; 2048];

            let enc_batch_0 = {
                let mut w = BitWriter::new(&mut b0);
                mini_tbl::encode_mini_measurement_batch(&samples, &mut w, &mut pred).unwrap();
                finish_uper_pdu(&mut w).unwrap()
            };
            let enc_batch_1 = {
                let mut w = BitWriter::new(&mut b1);
                mini_simd::encode_mini_measurement_batch(&samples, &mut w, &mut pred).unwrap();
                finish_uper_pdu(&mut w).unwrap()
            };
            let enc_batch_2 = {
                let mut w = BitWriter::new(&mut b2);
                mini_unr::encode_mini_measurement_batch(&samples, &mut w, &mut pred).unwrap();
                finish_uper_pdu(&mut w).unwrap()
            };
            assert_eq!(enc_batch_0, enc_batch_1);
            assert_eq!(enc_batch_1, enc_batch_2);

            let mut a0 = BumpArena::new(&mut a0_mem);
            let mut a1 = BumpArena::new(&mut a1_mem);
            let mut a2 = BumpArena::new(&mut a2_mem);
            assert_eq!(
                mini_tbl::decode_mini_measurement_batch(&mut BitReader::new(enc_batch_0), &mut a0).unwrap(),
                samples
            );
            assert_eq!(
                mini_simd::decode_mini_measurement_batch(&mut BitReader::new(enc_batch_1), &mut a1).unwrap(),
                samples
            );
            assert_eq!(
                mini_unr::decode_mini_measurement_batch(&mut BitReader::new(enc_batch_2), &mut a2).unwrap(),
                samples
            );

            // 2. FixedBitWindow parity across Table / SIMD-auto / Unrolled on MiniFastControlBlock
            let fcb0 = mini_tbl::MiniFastControlBlock { slot_offset: 27, ack_required: true, mcs_index: 19 };
            let fcb1 = mini_simd::MiniFastControlBlock { slot_offset: 27, ack_required: true, mcs_index: 19 };
            let fcb2 = mini_unr::MiniFastControlBlock { slot_offset: 27, ack_required: true, mcs_index: 19 };
            let mut fb0 = [0u8; 8];
            let mut fb1 = [0u8; 8];
            let mut fb2 = [0u8; 8];
            let fe0 = fcb0.encode_pdu(&mut fb0, &mut pred).unwrap();
            let fe1 = fcb1.encode_pdu(&mut fb1, &mut pred).unwrap();
            let fe2 = fcb2.encode_pdu(&mut fb2, &mut pred).unwrap();
            assert_eq!(fe0, fe1);
            assert_eq!(fe1, fe2);
            assert_eq!(*mini_tbl::MiniFastControlBlock::decode_pdu(fe0, &mut a0).unwrap(), fcb0);
            assert_eq!(*mini_simd::MiniFastControlBlock::decode_pdu(fe1, &mut a1).unwrap(), fcb1);
            assert_eq!(*mini_unr::MiniFastControlBlock::decode_pdu(fe2, &mut a2).unwrap(), fcb2);

            // 3. Nested `[[ ... ]]` extension addition groups in MiniCellGroupConfig across Table / SIMD / Unrolled!
            let sec_cells: &[u16] = &[100, 504, 1007];
            let cfg_unr = mini_unr::MiniCellGroupConfig {
                cell_group_id: 2,
                serving_cell: mini_unr::MiniCellGroupConfigServingCell {
                    phys_cell_id: 504,
                    carrier_freq: 632_256,
                    subcarrier_spacing: AsnOpt::some(mini_unr::MiniCellGroupConfigServingCellSubcarrierSpacing::KHz30),
                    bwp_config: AsnOpt::some(mini_unr::MiniCellGroupConfigServingCellBwpConfig {
                        bwp_id: 3,
                        cyclic_prefix: AsnOpt::some(mini_unr::MiniCellGroupConfigServingCellBwpConfigCyclicPrefix::Extended),
                        power_boost_db: AsnOpt::some(-6),
                    }),
                    beam_failure_timer: AsnOpt::some(mini_unr::MiniCellGroupConfigServingCellBeamFailureTimer::Ms50),
                },
                secondary_cells: AsnOpt::some(sec_cells),
            };

            let mut cg2_buf = [0u8; 128];
            let mut cg1_buf = [0u8; 128];
            let mut cg0_buf = [0u8; 128];
            let wire_unr = cfg_unr.encode_pdu(&mut cg2_buf, &mut pred).expect("encode Unrolled ext groups");

            let dec_cg0 = mini_tbl::MiniCellGroupConfig::decode_pdu(wire_unr, &mut a0)
                .expect("Table decode nested [[...]]");
            assert_eq!(dec_cg0.cell_group_id, 2);
            assert_eq!(dec_cg0.serving_cell.phys_cell_id, 504);
            assert_eq!(dec_cg0.serving_cell.carrier_freq, 632_256);
            assert_eq!(
                dec_cg0.serving_cell.subcarrier_spacing,
                AsnOpt::some(mini_tbl::MiniCellGroupConfigServingCellSubcarrierSpacing::KHz30)
            );
            assert_eq!(
                dec_cg0.serving_cell.bwp_config.as_ref().unwrap().power_boost_db,
                AsnOpt::some(-6)
            );
            assert_eq!(dec_cg0.secondary_cells, AsnOpt::some(sec_cells));
            let reenc_tbl = dec_cg0.encode_pdu(&mut cg0_buf, &mut pred).expect("Table re-encode");
            assert_eq!(reenc_tbl, wire_unr);

            let dec_cg1 = mini_simd::MiniCellGroupConfig::decode_pdu(wire_unr, &mut a1)
                .expect("SIMD-first decode nested [[...]]");
            let reenc_simd = dec_cg1.encode_pdu(&mut cg1_buf, &mut pred).expect("SIMD-first re-encode");
            assert_eq!(reenc_simd, wire_unr);

            let dec_cg2 = mini_unr::MiniCellGroupConfig::decode_pdu(wire_unr, &mut a2)
                .expect("Unrolled decode nested [[...]]");
            assert_eq!(*dec_cg2, cfg_unr);
            let mut cg2_rt_buf = [0u8; 128];
            let reenc_unr = dec_cg2.encode_pdu(&mut cg2_rt_buf, &mut pred).expect("Unrolled re-encode");
            assert_eq!(reenc_unr, wire_unr);
        }
    "#;

    let refs: Vec<(&str, &Path)> = rlibs.iter().map(|(n, p)| (*n, p.as_path())).collect();
    compile_and_run_driver(&tmp.path, "run_mini", driver, CodegenRule::Uper, &rlib_dir, &refs);
}

#[test]
fn e2e_recursive_depth_guard_16kb_0xff_aper_and_uper_all_tiers() {
    let asn = r#"
        Depth-Guard-Test DEFINITIONS AUTOMATIC TAGS ::= BEGIN
        RecNode ::= SEQUENCE {
            child RecNode OPTIONAL
        }
        END
    "#;
    let schema =
        compile_sources(&[("rec_dos.asn", asn)], &CompilerConfig::default()).expect("compile RecNode");
    let rlib_dir = ensure_runtime_rlibs();
    let tmp = TempDir::new("depth_guard");

    for rule in [CodegenRule::Aper, CodegenRule::Uper] {
        let prefix = rule.as_str();
        let mut rlibs = Vec::new();
        for (suffix, profile) in [
            ("tbl", CodegenProfile::pure_table()),
            ("unr", CodegenProfile::full_unroll()),
        ] {
            let cname = format!("rec_{prefix}_{suffix}");
            let cfg = CodegenConfig {
                rule,
                roots: vec!["RecNode".to_owned()],
                profile,
                no_std_header: true,
            };
            let generated =
                generate_rust(&schema.tables.as_view(), &cfg).expect("generate RecNode");
            assert!(
                generated.source.contains("reader.enter_depth()?"),
                "{cname} must emit BitReader::enter_depth recursion guard"
            );
            assert!(
                generated.source.contains("reader.exit_depth();"),
                "{cname} must emit BitReader::exit_depth cleanup"
            );
            let p = compile_generated_lib(&tmp.path, &cname, &generated.source, rule, &rlib_dir);
            rlibs.push((cname, p));
        }

        let codec_crate = match rule {
            CodegenRule::Aper => "vasn_codec_aper",
            CodegenRule::Uper => "vasn_codec_uper",
        };
        let m0 = format!("rec_{prefix}_tbl");
        let m1 = format!("rec_{prefix}_unr");
        let driver = format!(
            r#"
            use {codec_crate}::{{AsnOpt, BumpArena, CodecError, OpenTypeLenPredictor}};

            fn main() {{
                let dos = [0xFFu8; 16384];
                let mut arena_mem = [0u8; 65536];

                // 16 KB of 0xFF must fail cleanly with DepthExceeded across Table and Unrolled!
                {{
                    let mut a = BumpArena::new(&mut arena_mem);
                    assert_eq!({m0}::RecNode::decode_pdu(&dos, &mut a), Err(CodecError::DepthExceeded));
                }}
                {{
                    let mut a = BumpArena::new(&mut arena_mem);
                    assert_eq!({m1}::RecNode::decode_pdu(&dos, &mut a), Err(CodecError::DepthExceeded));
                }}

                // Valid shallow nesting still round-trips bit-for-bit across both tiers.
                let mut pred = OpenTypeLenPredictor::new();
                let mut buf0 = [0u8; 16];
                let mut buf1 = [0u8; 16];
                let leaf = {m0}::RecNode {{ child: AsnOpt::none() }};
                let mid = {m0}::RecNode {{ child: AsnOpt::some(&leaf) }};
                let top = {m0}::RecNode {{ child: AsnOpt::some(&mid) }};
                let enc0 = top.encode_pdu(&mut buf0, &mut pred).unwrap();
                assert_eq!(enc0, &[0b1100_0000]);

                let mut a0 = BumpArena::new(&mut arena_mem);
                let d0 = {m0}::RecNode::decode_pdu(enc0, &mut a0).unwrap();
                assert_eq!(*d0, top);

                let mut arena_mem1 = [0u8; 4096];
                let mut a1 = BumpArena::new(&mut arena_mem1);
                let d1 = {m1}::RecNode::decode_pdu(enc0, &mut a1).unwrap();
                assert_eq!(d1.encode_pdu(&mut buf1, &mut pred).unwrap(), enc0);
            }}
            "#
        );

        let refs: Vec<(&str, &Path)> = rlibs.iter().map(|(n, p)| (n.as_str(), p.as_path())).collect();
        compile_and_run_driver(
            &tmp.path,
            &format!("run_depth_{prefix}"),
            &driver,
            rule,
            &rlib_dir,
            &refs,
        );
    }
}

#[test]
fn e2e_semi_ext_int_and_wide_i128_uper_all_tiers() {
    let asn = r#"
        Wide-Int-Test DEFINITIONS AUTOMATIC TAGS ::= BEGIN
        SemiExtInt ::= SEQUENCE {
            flag BOOLEAN,
            v    INTEGER (0..MAX, ...)
        }
        WideI128Pdu ::= SEQUENCE {
            extWide   INTEGER (0..18446744073709551615, ...),
            semiWide  INTEGER (10000000000000000000..MAX, ...),
            rangeWide INTEGER (-9223372036854777808..9223372036854776807)
        }
        END
    "#;
    let schema =
        compile_sources(&[("wide.asn", asn)], &CompilerConfig::default()).expect("compile wide");
    let rlib_dir = ensure_runtime_rlibs();
    let tmp = TempDir::new("wide_uper");

    let mut rlibs = Vec::new();
    for (name, profile) in [
        ("wide_tbl", CodegenProfile::pure_table()),
        ("wide_unr", CodegenProfile::full_unroll()),
    ] {
        let is_unroll_all = profile.unroll == UnrollPolicy::All;
        let cfg = CodegenConfig {
            rule: CodegenRule::Uper,
            roots: vec!["SemiExtInt".to_owned(), "WideI128Pdu".to_owned()],
            profile,
            no_std_header: true,
        };
        let generated = generate_rust(&schema.tables.as_view(), &cfg).expect("generate wide UPER");
        if is_unroll_all {
            assert!(
                generated.source.contains("decode_semi_constrained_int_i128")
                    && generated.source.contains("encode_semi_constrained_int_i128")
                    && generated.source.contains("decode_unconstrained_int_i128")
                    && generated.source.contains("encode_unconstrained_int_i128"),
                "{name} must use lossless i128 UPER integer primitives"
            );
        }
        let p =
            compile_generated_lib(&tmp.path, name, &generated.source, CodegenRule::Uper, &rlib_dir);
        rlibs.push((name, p));
    }

    let driver = r#"
        use vasn_codec_uper::{BumpArena, OpenTypeLenPredictor};

        macro_rules! verify_wide_tier {
            ($m:ident) => {{
                let mut pred = OpenTypeLenPredictor::new();
                let mut buf = [0u8; 128];
                let mut arena_mem = [0u8; 4096];

                // 1. SemiExtInt { flag: true, v: 42 } -> exact UPER wire bytes [0x80, 0x4A, 0x80]
                let s_root = $m::SemiExtInt { flag: true, v: 42 };
                let wire = s_root.encode_pdu(&mut buf, &mut pred).expect("encode SemiExtInt root");
                assert_eq!(wire, &[0x80, 0x4A, 0x80]);
                let mut a = BumpArena::new(&mut arena_mem);
                assert_eq!(*$m::SemiExtInt::decode_pdu(wire, &mut a).unwrap(), s_root);

                // SemiExtInt extension value (< lb = 0)
                let s_ext = $m::SemiExtInt { flag: false, v: -7 };
                let wire_ext = s_ext.encode_pdu(&mut buf, &mut pred).expect("encode SemiExtInt ext");
                let mut a = BumpArena::new(&mut arena_mem);
                assert_eq!(*$m::SemiExtInt::decode_pdu(wire_ext, &mut a).unwrap(), s_ext);

                // 2. Lossless wide i128 values beyond i64::MIN..=i64::MAX across root & extension branches
                let cases: [(i128, i128, i128); 4] = [
                    (
                        u64::MAX as i128,
                        10_000_000_000_000_000_000i128 + 12345,
                        i128::from(i64::MAX) + 1000,
                    ),
                    (
                        i128::from(i64::MAX) + 1000,
                        i128::from(i64::MIN) - 1000,
                        i128::from(i64::MIN) - 1000,
                    ),
                    (
                        i128::from(i64::MIN) - 1000,
                        (u64::MAX as i128) + 999_999,
                        0,
                    ),
                    (
                        (u64::MAX as i128) + 1_000_000,
                        10_000_000_000_000_000_000i128,
                        i128::from(i64::MAX) + 500,
                    ),
                ];

                for &(ext_wide, semi_wide, range_wide) in &cases {
                    let pdu = $m::WideI128Pdu {
                        ext_wide,
                        semi_wide,
                        range_wide,
                    };
                    let enc = pdu.encode_pdu(&mut buf, &mut pred).expect("encode WideI128Pdu");
                    let mut a = BumpArena::new(&mut arena_mem);
                    let dec = $m::WideI128Pdu::decode_pdu(enc, &mut a).expect("decode WideI128Pdu");
                    assert_eq!(*dec, pdu);
                }
            }};
        }

        fn main() {
            verify_wide_tier!(wide_tbl);
            verify_wide_tier!(wide_unr);
        }
    "#;

    let refs: Vec<(&str, &Path)> = rlibs.iter().map(|(n, p)| (*n, p.as_path())).collect();
    compile_and_run_driver(&tmp.path, "run_wide", driver, CodegenRule::Uper, &rlib_dir, &refs);
}

#[test]
fn e2e_api_export_roots_and_all_s1ap_and_nr_rrc() {
    let Some(s1ap_files) = collect_asn_files("s1ap") else {
        return;
    };
    let Some(nr_files) = collect_asn_files("nr-rrc") else {
        return;
    };

    let rlib_dir = ensure_runtime_rlibs();
    let tmp = TempDir::new("api_export_policy");

    // 1. S1AP Pure Table: empty roots must error with `CodegenError::EmptyRoots`,
    //    default `ApiExportPolicy::Roots` exposes ONLY root `decode_pdu`/`encode_pdu`,
    //    and `ApiExportPolicy::All` exports all reachable nominal types.
    let s1ap_schema = compile_files(&s1ap_files, &CompilerConfig::default()).expect("compile s1ap");
    let s1ap_view = s1ap_schema.tables.as_view();

    let empty_cfg = CodegenConfig {
        rule: CodegenRule::Aper,
        roots: vec![],
        profile: CodegenProfile::default(),
        no_std_header: true,
    };
    assert!(
        matches!(generate_rust(&s1ap_view, &empty_cfg), Err(CodegenError::EmptyRoots)),
        "codegen with zero roots must return CodegenError::EmptyRoots"
    );

    // Roots declared in `.vasn-profile` work seamlessly alongside default `ApiExportPolicy::Roots`.
    let s1ap_cfg = CodegenConfig {
        rule: CodegenRule::Aper,
        roots: vec![],
        profile: CodegenProfile {
            roots: vec!["S1AP-PDU".to_owned()],
            unroll: UnrollPolicy::None,
            ..CodegenProfile::default()
        },
        no_std_header: true,
    };
    let s1ap_gen = generate_rust(&s1ap_view, &s1ap_cfg).expect("generate s1ap roots api");
    assert_eq!(
        s1ap_gen.source.matches("pub fn decode_pdu").count(),
        1,
        "only S1AP-PDU should expose pub fn decode_pdu under default --api=roots"
    );
    assert_eq!(
        s1ap_gen.source.matches("pub fn encode_pdu").count(),
        1,
        "only S1AP-PDU should expose pub fn encode_pdu under default --api=roots"
    );

    let s1ap_all_cfg = CodegenConfig {
        rule: CodegenRule::Aper,
        roots: vec!["S1AP-PDU".to_owned()],
        profile: CodegenProfile {
            unroll: UnrollPolicy::None,
            api_export: ApiExportPolicy::All,
            ..CodegenProfile::default()
        },
        no_std_header: true,
    };
    let s1ap_all_gen = generate_rust(&s1ap_view, &s1ap_all_cfg).expect("generate s1ap all api");
    assert!(
        s1ap_all_gen.source.matches("pub fn decode_pdu").count() > 100,
        "--api=all should expose decode_pdu on all reachable nominal S1AP types"
    );
    let s1ap_rlib = compile_generated_lib(
        &tmp.path,
        "s1ap_api_roots",
        &s1ap_gen.source,
        CodegenRule::Aper,
        &rlib_dir,
    );

    let s1ap_driver = r#"
        extern crate s1ap_api_roots;
        extern crate vasn_codec_aper;
        use vasn_codec_aper::{BumpArena, OpenTypeLenPredictor};

        fn main() {
            let wire: [u8; 35] = [
                0x00, 0x11, 0x00, 0x1f, 0x00, 0x00, 0x03, 0x00, 0x3b, 0x00, 0x08, 0x00, 0x00, 0xf1,
                0x10, 0x00, 0x00, 0x01, 0x90, 0x00, 0x40, 0x00, 0x07, 0x00, 0x00, 0x00, 0x40, 0x00,
                0xf1, 0x10, 0x00, 0x89, 0x40, 0x01, 0x40,
            ];
            let mut arena_mem = [0u8; 16384];
            let mut arena = BumpArena::new(&mut arena_mem);
            let pdu: &mut s1ap_api_roots::S1apPdu<'_> =
                s1ap_api_roots::S1apPdu::decode_pdu(&wire, &mut arena)
                    .expect("decode S1AP-PDU with default --api=roots");
            let mut out = [0u8; 256];
            let mut pred = OpenTypeLenPredictor::new();
            let enc = pdu.encode_pdu(&mut out, &mut pred).expect("encode S1AP-PDU");
            assert_eq!(enc, &wire[..]);
        }
    "#;
    compile_and_run_driver(
        &tmp.path,
        "run_s1ap_api_roots",
        s1ap_driver,
        CodegenRule::Aper,
        &rlib_dir,
        &[("s1ap_api_roots", s1ap_rlib.as_path())],
    );

    // 2. NR-RRC UL-CCCH under BOTH Pure Table and Auto-Unroll with default `--api=roots`
    //    (verifying UPER SROA split_encode_pdu delegation still works when child CHOICE is private).
    let nr_schema = compile_files(&nr_files, &CompilerConfig::default()).expect("compile nr");
    let nr_view = nr_schema.tables.as_view();

    let mut nr_rlibs = Vec::new();
    for (crate_name, unroll) in [
        ("nr_api_tbl", UnrollPolicy::None),
        ("nr_api_auto", UnrollPolicy::Auto),
    ] {
        let cfg = CodegenConfig {
            rule: CodegenRule::Uper,
            roots: vec!["UL-CCCH-Message".to_owned()],
            profile: CodegenProfile {
                unroll,
                api_export: ApiExportPolicy::Roots,
                ..CodegenProfile::default()
            },
            no_std_header: true,
        };
        let generated = generate_rust(&nr_view, &cfg).expect("generate nr roots api");
        assert_eq!(
            generated.source.matches("pub fn decode_pdu").count(),
            1,
            "{crate_name}: only UL-CCCH-Message should expose pub fn decode_pdu"
        );
        assert_eq!(
            generated.source.matches("pub fn encode_pdu").count(),
            1,
            "{crate_name}: only UL-CCCH-Message should expose pub fn encode_pdu"
        );
        let rlib = compile_generated_lib(
            &tmp.path,
            crate_name,
            &generated.source,
            CodegenRule::Uper,
            &rlib_dir,
        );
        nr_rlibs.push((crate_name, rlib));
    }

    let nr_driver = r#"
        extern crate nr_api_tbl;
        extern crate nr_api_auto;
        extern crate vasn_codec_uper;
        use vasn_codec_uper::{BumpArena, OpenTypeLenPredictor};

        fn main() {
            let wire: [u8; 6] = [0x15, 0x4a, 0xac, 0xce, 0xf1, 0x08];
            let mut arena_mem = [0u8; 4096];
            let mut out = [0u8; 64];
            let mut pred = OpenTypeLenPredictor::new();

            {
                let mut a = BumpArena::new(&mut arena_mem);
                let pdu = nr_api_tbl::UlCcchMessage::decode_pdu(&wire, &mut a).expect("tbl dec");
                let enc = pdu.encode_pdu(&mut out, &mut pred).expect("tbl enc");
                assert_eq!(enc, &wire[..]);
            }
            {
                let mut a = BumpArena::new(&mut arena_mem);
                let pdu = nr_api_auto::UlCcchMessage::decode_pdu(&wire, &mut a).expect("auto dec");
                let enc = pdu.encode_pdu(&mut out, &mut pred).expect("auto enc");
                assert_eq!(enc, &wire[..]);
            }
        }
    "#;
    let nr_refs: Vec<(&str, &Path)> = nr_rlibs.iter().map(|(n, p)| (*n, p.as_path())).collect();
    compile_and_run_driver(
        &tmp.path,
        "run_nr_api_roots",
        nr_driver,
        CodegenRule::Uper,
        &rlib_dir,
        &nr_refs,
    );
}

#[test]
fn e2e_aper_flatten_protocol_ie_s1ap_x2ap_ngap() {
    let Some(s1ap_files) = collect_asn_files("s1ap") else {
        eprintln!("skipping e2e_aper_flatten_protocol_ie_s1ap_x2ap_ngap: .specs/3gpp/s1ap missing");
        return;
    };
    let x2ap_files = collect_asn_files("x2ap").unwrap_or_default();
    let ngap_files = collect_asn_files("ngap").unwrap_or_default();

    let tmp = TempDir::new("flatten_ie");
    let rlib_dir = ensure_runtime_rlibs();

    // 1. S1AP under BOTH Pure Table (`unroll=none`) and Auto-Unroll (`unroll=auto`).
    let s1ap_schema =
        compile_files(&s1ap_files, &CompilerConfig::default()).expect("compile s1ap");
    let s1ap_view = s1ap_schema.tables.as_view();

    let mut s1_rlibs = Vec::new();
    for (crate_name, unroll) in [
        ("s1_flat_tbl", UnrollPolicy::None),
        ("s1_flat_auto", UnrollPolicy::Auto),
    ] {
        let cfg = CodegenConfig {
            rule: CodegenRule::Aper,
            roots: vec!["S1AP-PDU".to_owned()],
            profile: CodegenProfile {
                unroll,
                api_export: ApiExportPolicy::Roots,
                flatten_protocol_ie: true,
                ..CodegenProfile::default()
            },
            no_std_header: true,
        };
        let generated = generate_rust(&s1ap_view, &cfg).expect("generate flattened s1ap");
        // All 3 PDU envelopes + empty L3 ext containers must be flattened (0 remaining ProtocolExtensionField*).
        assert!(
            !generated.source.contains("pub struct ProtocolExtensionField"),
            "{crate_name}: all ProtocolExtensionField wrappers should be flattened"
        );
        assert!(
            generated.source.contains("pub type GlobalEnbIdExt<'a> = RawExtContainer<'a>;"),
            "{crate_name}: empty L3 ext container should emit release-stable RawExtContainer alias"
        );
        let rlib = compile_generated_lib(
            &tmp.path,
            crate_name,
            &generated.source,
            CodegenRule::Aper,
            &rlib_dir,
        );
        s1_rlibs.push((crate_name, rlib));
    }

    let s1_driver = r#"
        extern crate s1_flat_tbl;
        extern crate s1_flat_auto;
        extern crate vasn_codec_aper;
        use vasn_codec_aper::{AsnOpt, BumpArena, CodecError, OpenTypeLenPredictor, RawProtocolIe};

        // Real tshark-verified S1AP corpus vectors:
        // 1. S1SetupRequest (35B, 3 mandatory IEs)
        const S1AP_35B: [u8; 35] = [
            0x00, 0x11, 0x00, 0x1f, 0x00, 0x00, 0x03, 0x00, 0x3b, 0x00, 0x08, 0x00, 0x00, 0xf1, 0x10, 0x00,
            0x00, 0x01, 0x90, 0x00, 0x40, 0x00, 0x07, 0x00, 0x00, 0x00, 0x40, 0x00, 0xf1, 0x10, 0x00, 0x89,
            0x40, 0x01, 0x40,
        ];
        // 2. S1SetupRequest (55B, 4 IEs incl. eNBname + 2 PLMNs)
        const S1AP_55B: [u8; 55] = [
            0x00, 0x11, 0x00, 0x33, 0x00, 0x00, 0x04, 0x00, 0x3b, 0x00, 0x08, 0x00, 0x02, 0xf8, 0x39, 0x00,
            0x12, 0x34, 0x50, 0x00, 0x3c, 0x40, 0x0d, 0x05, 0x00, 0x76, 0x61, 0x73, 0x6e, 0x2d, 0x65, 0x4e,
            0x42, 0x2d, 0x34, 0x32, 0x00, 0x40, 0x00, 0x0a, 0x00, 0x04, 0x8d, 0x08, 0x02, 0xf8, 0x39, 0x00,
            0xf1, 0x10, 0x00, 0x89, 0x40, 0x01, 0x60,
        ];
        // 3. InitialUEMessage (117B, 7 IEs)
        const S1AP_INIT_UE: [u8; 117] = [
            0x00, 0x0c, 0x40, 0x71, 0x00, 0x00, 0x07, 0x00, 0x08, 0x00, 0x04, 0x80, 0x01, 0x99, 0x99, 0x00,
            0x1a, 0x00, 0x32, 0x31, 0x07, 0x41, 0x71, 0x08, 0x09, 0x10, 0x10, 0x10, 0x32, 0x54, 0x76, 0x98,
            0x02, 0xe0, 0xe0, 0x00, 0x20, 0x02, 0x03, 0xd0, 0x11, 0x27, 0x1a, 0x80, 0x80, 0x21, 0x10, 0x01,
            0x00, 0x00, 0x10, 0x81, 0x06, 0x00, 0x00, 0x00, 0x00, 0x83, 0x06, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x0d, 0x00, 0x00, 0x0a, 0x00, 0x00, 0x43, 0x00, 0x06, 0x00, 0x64, 0xf0, 0x00, 0x1a, 0x2b, 0x00,
            0x64, 0x40, 0x08, 0x00, 0x64, 0xf0, 0x00, 0x12, 0x34, 0x56, 0x70, 0x00, 0x86, 0x40, 0x01, 0x30,
            0x00, 0x60, 0x00, 0x06, 0x0e, 0x80, 0xca, 0xfe, 0xba, 0xbe, 0x00, 0x4b, 0x00, 0x07, 0x00, 0x64,
            0xf0, 0x00, 0x80, 0x01, 0x3a,
        ];
        // 4. InitialContextSetupRequest (546B, 6 E-RABs w/ L1-List + L2 + L3 + PDU envelope)
        const S1AP_INIT_CTX_SETUP: [u8; 546] = [
            0x00, 0x09, 0x00, 0x82, 0x1d, 0x00, 0x00, 0x07, 0x00, 0x00, 0x00, 0x05, 0xc0, 0x3a, 0xde, 0x68,
            0xb1, 0x00, 0x08, 0x00, 0x04, 0x80, 0x06, 0xf8, 0x55, 0x00, 0x42, 0x00, 0x0a, 0x18, 0x3b, 0x9a,
            0xca, 0x00, 0x60, 0x0b, 0xeb, 0xc2, 0x00, 0x00, 0x18, 0x00, 0x81, 0xb7, 0x05, 0x00, 0x34, 0x00,
            0x4b, 0x45, 0x40, 0x01, 0x08, 0x18, 0x02, 0xfa, 0xf0, 0x80, 0x60, 0x01, 0x31, 0x2d, 0x00, 0x40,
            0x98, 0x96, 0x80, 0x40, 0x4c, 0x4b, 0x40, 0x0f, 0x80, 0x0a, 0x14, 0x01, 0x0a, 0x10, 0x20, 0x30,
            0x01, 0x2a, 0x27, 0xa1, 0xb2, 0xc3, 0xd0, 0x00, 0xaa, 0x31, 0x38, 0x3f, 0x46, 0x4d, 0x54, 0x5b,
            0x62, 0x69, 0x70, 0x77, 0x7e, 0x85, 0x8c, 0x93, 0x9a, 0xa1, 0xa8, 0xaf, 0xb6, 0xbd, 0xc4, 0xcb,
            0xd2, 0xd9, 0xe0, 0xe7, 0xee, 0xf5, 0xfc, 0x03, 0x0a, 0x11, 0x18, 0x1f, 0x00, 0x34, 0x00, 0x57,
            0x46, 0x40, 0x05, 0x0e, 0x18, 0x03, 0x93, 0x87, 0x00, 0x60, 0x01, 0x7d, 0x78, 0x40, 0x40, 0x98,
            0x96, 0x80, 0x40, 0x4c, 0x4b, 0x40, 0x3f, 0x80, 0x20, 0x01, 0x0d, 0xb8, 0x00, 0x00, 0x00, 0x00,
            0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x02, 0x10, 0x20, 0x30, 0x02, 0x2a, 0x27, 0xa1, 0xb2,
            0xc3, 0xd1, 0x01, 0xaa, 0x3e, 0x45, 0x4c, 0x53, 0x5a, 0x61, 0x68, 0x6f, 0x76, 0x7d, 0x84, 0x8b,
            0x92, 0x99, 0xa0, 0xa7, 0xae, 0xb5, 0xbc, 0xc3, 0xca, 0xd1, 0xd8, 0xdf, 0xe6, 0xed, 0xf4, 0xfb,
            0x02, 0x09, 0x10, 0x17, 0x1e, 0x25, 0x2c, 0x00, 0x34, 0x00, 0x39, 0x47, 0x00, 0x09, 0x11, 0x0f,
            0x80, 0x0a, 0x14, 0x01, 0x0c, 0x10, 0x20, 0x30, 0x03, 0x2a, 0x27, 0xa1, 0xb2, 0xc3, 0xd2, 0x02,
            0xaa, 0x4b, 0x52, 0x59, 0x60, 0x67, 0x6e, 0x75, 0x7c, 0x83, 0x8a, 0x91, 0x98, 0x9f, 0xa6, 0xad,
            0xb4, 0xbb, 0xc2, 0xc9, 0xd0, 0xd7, 0xde, 0xe5, 0xec, 0xf3, 0xfa, 0x01, 0x08, 0x0f, 0x16, 0x1d,
            0x24, 0x2b, 0x32, 0x39, 0x00, 0x34, 0x00, 0x45, 0x48, 0x00, 0x09, 0x17, 0x3f, 0x80, 0x20, 0x01,
            0x0d, 0xb8, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x04, 0x10, 0x20,
            0x30, 0x04, 0x2a, 0x27, 0xa1, 0xb2, 0xc3, 0xd3, 0x03, 0xaa, 0x58, 0x5f, 0x66, 0x6d, 0x74, 0x7b,
            0x82, 0x89, 0x90, 0x97, 0x9e, 0xa5, 0xac, 0xb3, 0xba, 0xc1, 0xc8, 0xcf, 0xd6, 0xdd, 0xe4, 0xeb,
            0xf2, 0xf9, 0x00, 0x07, 0x0e, 0x15, 0x1c, 0x23, 0x2a, 0x31, 0x38, 0x3f, 0x46, 0x00, 0x34, 0x00,
            0x39, 0x49, 0x00, 0x09, 0x19, 0x0f, 0x80, 0x0a, 0x14, 0x01, 0x0e, 0x10, 0x20, 0x30, 0x05, 0x2a,
            0x27, 0xa1, 0xb2, 0xc3, 0xd4, 0x04, 0xaa, 0x65, 0x6c, 0x73, 0x7a, 0x81, 0x88, 0x8f, 0x96, 0x9d,
            0xa4, 0xab, 0xb2, 0xb9, 0xc0, 0xc7, 0xce, 0xd5, 0xdc, 0xe3, 0xea, 0xf1, 0xf8, 0xff, 0x06, 0x0d,
            0x14, 0x1b, 0x22, 0x29, 0x30, 0x37, 0x3e, 0x45, 0x4c, 0x53, 0x00, 0x34, 0x00, 0x45, 0x4a, 0x00,
            0x09, 0x1f, 0x3f, 0x80, 0x20, 0x01, 0x0d, 0xb8, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x00, 0x00, 0x00, 0x06, 0x10, 0x20, 0x30, 0x06, 0x2a, 0x27, 0xa1, 0xb2, 0xc3, 0xd5, 0x05, 0xaa,
            0x72, 0x79, 0x80, 0x87, 0x8e, 0x95, 0x9c, 0xa3, 0xaa, 0xb1, 0xb8, 0xbf, 0xc6, 0xcd, 0xd4, 0xdb,
            0xe2, 0xe9, 0xf0, 0xf7, 0xfe, 0x05, 0x0c, 0x13, 0x1a, 0x21, 0x28, 0x2f, 0x36, 0x3d, 0x44, 0x4b,
            0x52, 0x59, 0x60, 0x00, 0x6b, 0x00, 0x05, 0x1c, 0x00, 0x0e, 0x00, 0x00, 0x00, 0x49, 0x00, 0x20,
            0xb2, 0xb2, 0xb2, 0xb2, 0xb2, 0xb2, 0xb2, 0xb2, 0xb2, 0xb2, 0xb2, 0xb2, 0xb2, 0xb2, 0xb2, 0xb2,
            0xb2, 0xb2, 0xb2, 0xb2, 0xb2, 0xb2, 0xb2, 0xb2, 0xb2, 0xb2, 0xb2, 0xb2, 0xb2, 0xb2, 0xb2, 0xb2,
            0x00, 0x29, 0x40, 0x0e, 0x40, 0x64, 0xf0, 0x00, 0x20, 0x64, 0xf0, 0x10, 0x64, 0xf0, 0x20, 0x00,
            0xf1, 0x10,
        ];

        fn main() {
            // 1. Compact top-level PDU stack footprint!
            assert_eq!(core::mem::size_of::<s1_flat_tbl::InitiatingMessage<'_>>(), 32);
            assert_eq!(core::mem::size_of::<s1_flat_tbl::SuccessfulOutcome<'_>>(), 32);
            assert_eq!(core::mem::size_of::<s1_flat_tbl::UnsuccessfulOutcome<'_>>(), 32);
            assert_eq!(core::mem::size_of::<s1_flat_tbl::S1apPdu<'_>>(), 40);

            let mut arena_mem = [0u8; 65536];
            let mut out = [0u8; 4096];
            let mut pred = OpenTypeLenPredictor::new();

            // 2. Bit-for-bit roundtrip on all 4 real corpus messages across BOTH Pure Table & Auto-Unroll!
            let samples: [&[u8]; 4] = [&S1AP_35B, &S1AP_55B, &S1AP_INIT_UE, &S1AP_INIT_CTX_SETUP];
            for (idx, wire) in samples.iter().enumerate() {
                {
                    let mut arena = BumpArena::new(&mut arena_mem);
                    let pdu = s1_flat_tbl::S1apPdu::decode_pdu(wire, &mut arena)
                        .unwrap_or_else(|e| panic!("tbl decode sample {idx} failed: {e:?}"));
                    let enc = pdu.encode_pdu(&mut out, &mut pred)
                        .unwrap_or_else(|e| panic!("tbl encode sample {idx} failed: {e:?}"));
                    assert_eq!(enc, *wire, "tbl roundtrip mismatch on sample {idx}");
                }
                {
                    let mut arena = BumpArena::new(&mut arena_mem);
                    let pdu = s1_flat_auto::S1apPdu::decode_pdu(wire, &mut arena)
                        .unwrap_or_else(|e| panic!("auto decode sample {idx} failed: {e:?}"));
                    let enc = pdu.encode_pdu(&mut out, &mut pred)
                        .unwrap_or_else(|e| panic!("auto encode sample {idx} failed: {e:?}"));
                    assert_eq!(enc, *wire, "auto roundtrip mismatch on sample {idx}");
                }
            }

            // 3. Direct ergonomic field inspection on InitialContextSetupRequest (L1-List + L2 + L3 + Envelope)
            {
                let mut arena = BumpArena::new(&mut arena_mem);
                let pdu = s1_flat_tbl::S1apPdu::decode_pdu(&S1AP_INIT_CTX_SETUP, &mut arena).unwrap();
                match pdu {
                    s1_flat_tbl::S1apPdu::InitiatingMessage(
                        s1_flat_tbl::InitiatingMessage::InitialContextSetupRequest(req),
                    ) => {
                        assert_eq!(req.e_rab_to_be_setup_list_ctxt_su_req.len(), 6);
                        assert_eq!(req.e_rab_to_be_setup_list_ctxt_su_req[0].gtp_teid, [0x10, 0x20, 0x30, 0x01]);
                        assert!(req.e_rab_to_be_setup_list_ctxt_su_req[0].ie_extensions.is_none());
                        assert!(req.handover_restriction_list.is_some());
                        assert!(req.unknown_ies.is_empty());
                    }
                    other => panic!("unexpected variant: {other:?}"),
                }
            }

            // 4. Direct 1-layer Rust struct construction of S1SetupRequest -> matches S1AP_35B byte-for-byte!
            {
                let plmns = [[0x00, 0xf1, 0x10]];
                let tas = [s1_flat_tbl::SupportedTasItem {
                    tac: [0x00, 0x01],
                    broadcast_plmns: &plmns,
                    ie_extensions: None,
                }];
                let req = s1_flat_tbl::S1SetupRequest {
                    global_enb_id: s1_flat_tbl::GlobalEnbId {
                        plm_nidentity: [0x00, 0xf1, 0x10],
                        enb_id: s1_flat_tbl::EnbId::MacroEnbId(0x00019),
                        ie_extensions: None,
                    },
                    en_bname: AsnOpt::none(),
                    supported_tas: &tas,
                    default_paging_drx: s1_flat_tbl::PagingDrx::V128,
                    csg_id_list: AsnOpt::none(),
                    ue_retention_information: AsnOpt::none(),
                    nb_io_t_default_paging_drx: AsnOpt::none(),
                    connectedeng_nb_list: AsnOpt::none(),
                    unknown_ies: &[],
                };
                let pdu = s1_flat_tbl::S1apPdu::InitiatingMessage(
                    s1_flat_tbl::InitiatingMessage::S1SetupRequest(&req),
                );
                let enc = pdu.encode_pdu(&mut out, &mut pred).expect("encode constructed S1SetupRequest");
                assert_eq!(enc, &S1AP_35B[..]);
            }

            // 5. Out-of-order IE wire input -> decodes cleanly & re-encodes in canonical 3GPP declaration order!
            {
                // Reorder S1AP_35B's 3 IEs: [DefaultPagingDRX(137), SupportedTAs(64), Global-ENB-ID(59)]
                let mut ooo = [0u8; 35];
                ooo[0..7].copy_from_slice(&S1AP_35B[0..7]);
                ooo[7..12].copy_from_slice(&S1AP_35B[30..35]);  // id=137 (5 bytes)
                ooo[12..23].copy_from_slice(&S1AP_35B[19..30]); // id=64 (11 bytes)
                ooo[23..35].copy_from_slice(&S1AP_35B[7..19]);  // id=59 (12 bytes)
                let mut arena = BumpArena::new(&mut arena_mem);
                let pdu = s1_flat_tbl::S1apPdu::decode_pdu(&ooo, &mut arena)
                    .expect("out-of-order S1SetupRequest must decode");
                let enc = pdu.encode_pdu(&mut out, &mut pred).expect("canonical re-encode");
                assert_eq!(enc, &S1AP_35B[..], "must re-encode in canonical ASN.1 declaration order");
            }

            // 6. Unknown future IE round-trip in extensible S1SetupRequest (`unknown_ies`)
            {
                let mut with_unk = [0u8; 41];
                with_unk[0..35].copy_from_slice(&S1AP_35B);
                with_unk[3] = 0x1f + 6; // outer OpenType length +6B
                with_unk[6] = 4;        // IE count = 4
                // Append unknown IE: id=999 (0x03e7), criticality=ignore (0x40), len=2, val=[0xde, 0xad]
                with_unk[35..41].copy_from_slice(&[0x03, 0xe7, 0x40, 0x02, 0xde, 0xad]);
                let mut arena = BumpArena::new(&mut arena_mem);
                let pdu = s1_flat_tbl::S1apPdu::decode_pdu(&with_unk, &mut arena)
                    .expect("decode S1SetupRequest with unknown IE");
                match &pdu {
                    s1_flat_tbl::S1apPdu::InitiatingMessage(
                        s1_flat_tbl::InitiatingMessage::S1SetupRequest(req),
                    ) => {
                        assert_eq!(
                            req.unknown_ies,
                            &[RawProtocolIe { id: 999, criticality: 1, value: &[0xde, 0xad] }]
                        );
                    }
                    other => panic!("unexpected: {other:?}"),
                }
                let enc = pdu.encode_pdu(&mut out, &mut pred).expect("re-encode with unknown IE");
                assert_eq!(enc, &with_unk[..]);
            }

            // 7. MissingMandatoryIe & DuplicateIe rejection
            {
                // Omit Global-ENB-ID (id=59): keep only SupportedTAs + DefaultPagingDRX
                let mut missing = [0u8; 23];
                missing[0..7].copy_from_slice(&S1AP_35B[0..7]);
                missing[3] = 0x1f - 12;
                missing[6] = 2;
                missing[7..23].copy_from_slice(&S1AP_35B[19..35]);
                let mut arena = BumpArena::new(&mut arena_mem);
                assert_eq!(
                    s1_flat_tbl::S1apPdu::decode_pdu(&missing, &mut arena),
                    Err(CodecError::MissingMandatoryIe)
                );
            }
            {
                // Duplicate DefaultPagingDRX (id=137) twice
                let mut dup = [0u8; 40];
                dup[0..35].copy_from_slice(&S1AP_35B);
                dup[3] = 0x1f + 5;
                dup[6] = 4;
                dup[35..40].copy_from_slice(&S1AP_35B[30..35]);
                let mut arena = BumpArena::new(&mut arena_mem);
                assert_eq!(
                    s1_flat_tbl::S1apPdu::decode_pdu(&dup, &mut arena),
                    Err(CodecError::DuplicateIe)
                );
            }
        }
    "#;
    let s1_refs: Vec<(&str, &Path)> = s1_rlibs.iter().map(|(n, p)| (*n, p.as_path())).collect();
    compile_and_run_driver(
        &tmp.path,
        "run_s1_flat",
        s1_driver,
        CodegenRule::Aper,
        &rlib_dir,
        &s1_refs,
    );

    // 2. X2AP & NGAP compile cleanly with `--flatten-protocol-ie` (exercising NGAP's 56 L1-ChoiceExt).
    for (name, files, root) in [
        ("x2ap_flat_tbl", &x2ap_files, "X2AP-PDU"),
        ("ngap_flat_tbl", &ngap_files, "NGAP-PDU"),
    ] {
        if files.is_empty() {
            continue;
        }
        let schema = compile_files(files, &CompilerConfig::default()).expect("compile 3gpp");
        let view = schema.tables.as_view();
        let cfg = CodegenConfig {
            rule: CodegenRule::Aper,
            roots: vec![root.to_owned()],
            profile: CodegenProfile {
                unroll: UnrollPolicy::None,
                api_export: ApiExportPolicy::Roots,
                flatten_protocol_ie: true,
                ..CodegenProfile::default()
            },
            no_std_header: true,
        };
        let generated = generate_rust(&view, &cfg).expect("generate flattened 3gpp");
        assert!(
            !generated.source.contains("pub struct ProtocolExtensionField"),
            "{name}: all ProtocolExtensionField wrappers should be flattened"
        );
        let _rlib = compile_generated_lib(
            &tmp.path,
            name,
            &generated.source,
            CodegenRule::Aper,
            &rlib_dir,
        );
    }
}

#[test]
fn e2e_m9_aper_flat_ie_unroll_edge_cases_and_table_parity() {
    let asn = r#"
        M9FlatE2eMod DEFINITIONS AUTOMATIC TAGS ::= BEGIN
        ProtocolIE-ID ::= INTEGER (0..65535)
        ProcedureCode ::= INTEGER (0..255)
        Criticality ::= ENUMERATED { reject, ignore, notify }
        Presence ::= ENUMERATED { optional, conditional, mandatory }

        MINI-IES ::= CLASS {
            &id          ProtocolIE-ID UNIQUE,
            &criticality Criticality,
            &Value,
            &presence    Presence
        } WITH SYNTAX {
            ID          &id
            CRITICALITY &criticality
            TYPE        &Value
            PRESENCE    &presence
        }

        MINI-PROC ::= CLASS {
            &InitiatingMessage,
            &procedureCode ProcedureCode UNIQUE,
            &criticality   Criticality DEFAULT ignore
        } WITH SYNTAX {
            INITIATING MESSAGE &InitiatingMessage
            PROCEDURE CODE     &procedureCode
            [CRITICALITY       &criticality]
        }

        ProtocolIE-Container { MINI-IES : SetParam } ::=
            SEQUENCE (SIZE (0..65535)) OF ProtocolIE-Field {{ SetParam }}

        ProtocolIE-Field { MINI-IES : SetParam } ::= SEQUENCE {
            id          MINI-IES.&id          ({SetParam}),
            criticality MINI-IES.&criticality ({SetParam}{@id}),
            value       MINI-IES.&Value       ({SetParam}{@id})
        }

        SmallId ::= INTEGER (0..255)
        BigStruct ::= SEQUENCE {
            a INTEGER (0..65535),
            b OCTET STRING (SIZE(8)),
            c OCTET STRING (SIZE(8)),
            d BOOLEAN
        }

        ExtMsg ::= SEQUENCE {
            protocolIEs ProtocolIE-Container {{ ExtMsgIEs }},
            ...
        }
        ExtMsgIEs MINI-IES ::= {
            { ID 10 CRITICALITY reject TYPE SmallId   PRESENCE mandatory } |
            { ID 20 CRITICALITY ignore TYPE SmallId   PRESENCE optional } |
            { ID 30 CRITICALITY notify TYPE BigStruct PRESENCE optional } |
            { ID 40 CRITICALITY ignore TYPE NULL      PRESENCE optional },
            ...
        }

        StrictMsg ::= SEQUENCE {
            protocolIEs ProtocolIE-Container {{ StrictMsgIEs }}
        }
        StrictMsgIEs MINI-IES ::= {
            { ID 1 CRITICALITY reject TYPE SmallId PRESENCE mandatory }
        }

        MiniProcs MINI-PROC ::= {
            { INITIATING MESSAGE ExtMsg    PROCEDURE CODE 7  CRITICALITY reject } |
            { INITIATING MESSAGE StrictMsg PROCEDURE CODE 9  CRITICALITY ignore } |
            { INITIATING MESSAGE NULL      PROCEDURE CODE 11 CRITICALITY notify },
            ...
        }

        InitiatingMessage ::= SEQUENCE {
            procedureCode MINI-PROC.&procedureCode     ({MiniProcs}),
            criticality   MINI-PROC.&criticality       ({MiniProcs}{@procedureCode}),
            value         MINI-PROC.&InitiatingMessage ({MiniProcs}{@procedureCode})
        }

        Mini-PDU ::= CHOICE {
            initiatingMessage InitiatingMessage,
            ...
        }
        END
    "#;

    let schema = compile_sources(&[("m9_e2e.asn", asn)], &CompilerConfig::default())
        .expect("compile m9_e2e");
    let view = schema.tables.as_view();
    let rlib_dir = ensure_runtime_rlibs();
    let tmp = TempDir::new("m9_flat_e2e");

    let cfg_tbl = CodegenConfig {
        rule: CodegenRule::Aper,
        roots: vec!["Mini-PDU".to_owned()],
        profile: CodegenProfile {
            unroll: UnrollPolicy::None,
            api_export: ApiExportPolicy::Roots,
            flatten_protocol_ie: true,
            ..CodegenProfile::default()
        },
        no_std_header: true,
    };
    let cfg_auto = CodegenConfig {
        rule: CodegenRule::Aper,
        roots: vec!["Mini-PDU".to_owned()],
        profile: CodegenProfile {
            unroll: UnrollPolicy::Auto,
            api_export: ApiExportPolicy::Roots,
            flatten_protocol_ie: true,
            ..CodegenProfile::default()
        },
        no_std_header: true,
    };
    let gen_tbl = generate_rust(&view, &cfg_tbl).expect("generate table");
    let gen_auto = generate_rust(&view, &cfg_auto).expect("generate auto");

    assert!(
        gen_auto.source.contains("fn __vasn_push_unknown_ie")
            && gen_auto.source.contains("match __wire_id")
            && !gen_auto.source.contains("APER_FLAT_CONTAINERS")
            && !gen_auto.source.contains("APER_FLAT_PDU_ENVELOPES")
            && !gen_auto.source.contains("APER_FLAT_IE_OPS")
            && !gen_auto.source.contains("write_bytes"),
        "Auto M9 must emit unrolled FlatIe codecs, prune all APER_FLAT_* tables, and avoid memset"
    );

    let lib_tbl = compile_generated_lib(&tmp.path, "m9_tbl", &gen_tbl.source, CodegenRule::Aper, &rlib_dir);
    let lib_auto = compile_generated_lib(&tmp.path, "m9_auto", &gen_auto.source, CodegenRule::Aper, &rlib_dir);

    let harness = r#"
use vasn_codec_aper::{
    AsnOpt, BitWriter, BumpArena, CodecError, OpenTypeLenPredictor, RawProtocolIe,
    encode_bool, encode_constrained_int, encode_length_constrained, encode_open_type_empty,
    encode_open_type_raw, finish_aper_pdu,
};

fn build_pdu_envelope(proc_code: u8, crit: u8, payload: &[u8]) -> [u8; 256] {
    let mut out = [0u8; 256];
    let mut w = BitWriter::new(&mut out);
    // Mini-PDU CHOICE: ext=0, root_idx=0 (0 bits since 1 root arm)
    encode_bool(&mut w, false).unwrap();
    encode_constrained_int(&mut w, proc_code as i64, 0, 256).unwrap();
    encode_constrained_int(&mut w, crit as i64, 0, 3).unwrap();
    encode_open_type_raw(&mut w, payload).unwrap();
    let _ = finish_aper_pdu(&mut w).unwrap();
    out
}

fn encode_pdu_envelope_vec(proc_code: u8, crit: u8, payload: &[u8]) -> Vec<u8> {
    let mut out = [0u8; 512];
    let mut w = BitWriter::new(&mut out);
    encode_bool(&mut w, false).unwrap();
    encode_constrained_int(&mut w, proc_code as i64, 0, 256).unwrap();
    encode_constrained_int(&mut w, crit as i64, 0, 3).unwrap();
    encode_open_type_raw(&mut w, payload).unwrap();
    finish_aper_pdu(&mut w).unwrap().to_vec()
}

fn encode_ext_msg_raw(has_outer_ext: bool, ies: &[(u16, u8, &[u8])], add_outer_ext_bytes: bool) -> Vec<u8> {
    let mut out = [0u8; 512];
    let mut w = BitWriter::new(&mut out);
    encode_bool(&mut w, has_outer_ext).unwrap();
    encode_length_constrained(&mut w, ies.len() as u32, 0, 65535).unwrap();
    for &(id, crit, val) in ies {
        encode_constrained_int(&mut w, id as i64, 0, 65536).unwrap();
        encode_constrained_int(&mut w, crit as i64, 0, 3).unwrap();
        if val.is_empty() {
            encode_open_type_empty(&mut w).unwrap();
        } else {
            encode_open_type_raw(&mut w, val).unwrap();
        }
    }
    if add_outer_ext_bytes {
        // 1 extension addition present (normally small length = 1 -> 0 + 000000), bitmap = 1, open type [0xAB]
        w.write_bits(0b0_000000_1, 8).unwrap();
        encode_open_type_raw(&mut w, &[0xAB]).unwrap();
    }
    finish_aper_pdu(&mut w).unwrap().to_vec()
}

fn main() {
    let mut pred = OpenTypeLenPredictor::new();
    let _ = build_pdu_envelope;

    // 1. Out-of-order optional IEs + 5 unknown IEs (exceeds initial cap 4 -> exercises geometric spill)
    //    + NULL optional IE + outer sequence extension skip.
    let big_val = {
        // BigStruct { a: 0x1234, b: [1..9], c: [9..17], d: true }
        let mut b = [0u8; 64];
        let mut w = BitWriter::new(&mut b);
        encode_constrained_int(&mut w, 0x1234, 0, 65536).unwrap();
        for x in 1u8..=8 { w.write_bits(x as u64, 8).unwrap(); }
        for x in 9u8..=16 { w.write_bits(x as u64, 8).unwrap(); }
        encode_bool(&mut w, true).unwrap();
        finish_aper_pdu(&mut w).unwrap().to_vec()
    };
    let body_ooo = encode_ext_msg_raw(
        true,
        &[
            (901, 1, &[0x11]),
            (40, 1, &[]),        // NULL optional
            (30, 2, &big_val),   // ArenaRef optional
            (902, 2, &[0x22, 0x33]),
            (10, 0, &[42]),      // Mandatory SmallId out of order!
            (903, 0, &[0x44]),
            (904, 1, &[0x55]),
            (905, 2, &[0x66]),
        ],
        true,
    );
    let pdu_ooo = encode_pdu_envelope_vec(7, 0, &body_ooo);

    let mut mem_t = [0u8; 4096];
    let mut a_t = BumpArena::new(&mut mem_t);
    let dec_t = m9_tbl::MiniPdu::decode_pdu(&pdu_ooo, &mut a_t).unwrap();
    let mut enc_t_buf = [0u8; 512];
    let enc_t = dec_t.encode_pdu(&mut enc_t_buf, &mut pred).unwrap();

    let mut mem_a = [0u8; 4096];
    let mut a_a = BumpArena::new(&mut mem_a);
    let dec_a = m9_auto::MiniPdu::decode_pdu(&pdu_ooo, &mut a_a).unwrap();
    let mut enc_a_buf = [0u8; 512];
    let enc_a = dec_a.encode_pdu(&mut enc_a_buf, &mut pred).unwrap();

    assert_eq!(enc_t, enc_a, "Table vs Auto wire mismatch on OOO + 5 unknown IEs + outer ext");

    // Verify unknown_ies exact order preservation in Auto decoded struct.
    if let m9_auto::MiniPdu::InitiatingMessage(m9_auto::InitiatingMessage::ExtMsg(msg)) = dec_a {
        assert_eq!(msg.small_id, 42);
        assert_eq!(msg.small_id_1, AsnOpt::None);
        assert!(msg.big_struct.is_some());
        assert_eq!(msg.ext_msg_protocol_ies_item_value, AsnOpt::Some(()));
        let ids: Vec<u16> = msg.unknown_ies.iter().map(|u| u.id).collect();
        assert_eq!(ids, vec![901, 902, 903, 904, 905]);
    } else {
        panic!("expected ExtMsg variant");
    }

    // Re-decode canonical re-encoded bytes and assert bit-exact roundtrip.
    let mut mem_a2 = [0u8; 4096];
    let mut a_a2 = BumpArena::new(&mut mem_a2);
    let dec_a2 = m9_auto::MiniPdu::decode_pdu(enc_a, &mut a_a2).unwrap();
    assert_eq!(dec_a2, dec_a);

    // 2. Duplicate IE -> DuplicateIe (matching TableVm).
    let body_dup = encode_ext_msg_raw(false, &[(10, 0, &[1]), (10, 0, &[2])], false);
    let pdu_dup = encode_pdu_envelope_vec(7, 0, &body_dup);
    let mut mem = [0u8; 1024];
    assert_eq!(
        m9_auto::MiniPdu::decode_pdu(&pdu_dup, &mut BumpArena::new(&mut mem)),
        Err(CodecError::DuplicateIe)
    );
    assert_eq!(
        m9_tbl::MiniPdu::decode_pdu(&pdu_dup, &mut BumpArena::new(&mut mem)),
        Err(CodecError::DuplicateIe)
    );

    // 3. Missing mandatory IE -> MissingMandatoryIe (matching TableVm).
    let body_miss = encode_ext_msg_raw(false, &[(20, 1, &[7])], false);
    let pdu_miss = encode_pdu_envelope_vec(7, 0, &body_miss);
    assert_eq!(
        m9_auto::MiniPdu::decode_pdu(&pdu_miss, &mut BumpArena::new(&mut mem)),
        Err(CodecError::MissingMandatoryIe)
    );
    assert_eq!(
        m9_tbl::MiniPdu::decode_pdu(&pdu_miss, &mut BumpArena::new(&mut mem)),
        Err(CodecError::MissingMandatoryIe)
    );

    // 4. Invalid criticality == 3 (2-bit ENUMERATED(3) out of range) -> InvalidConstraint.
    let mut bad_crit_body = [0u8; 32];
    {
        let mut w = BitWriter::new(&mut bad_crit_body);
        encode_bool(&mut w, false).unwrap();
        encode_length_constrained(&mut w, 1, 0, 65535).unwrap();
        encode_constrained_int(&mut w, 10, 0, 65536).unwrap();
        w.write_bits(3, 2).unwrap(); // criticality == 3 (invalid!)
        encode_open_type_raw(&mut w, &[1]).unwrap();
        let bytes = finish_aper_pdu(&mut w).unwrap().to_vec();
        let pdu_bad_crit = encode_pdu_envelope_vec(7, 0, &bytes);
        assert_eq!(
            m9_auto::MiniPdu::decode_pdu(&pdu_bad_crit, &mut BumpArena::new(&mut mem)),
            Err(CodecError::InvalidConstraint)
        );
        assert_eq!(
            m9_tbl::MiniPdu::decode_pdu(&pdu_bad_crit, &mut BumpArena::new(&mut mem)),
            Err(CodecError::InvalidConstraint)
        );
    }

    // 5. Non-extensible container (StrictMsg, procCode 9) receiving unknown IE -> UnknownNonExtensibleKey.
    let mut strict_unk = [0u8; 64];
    {
        let mut w = BitWriter::new(&mut strict_unk);
        encode_length_constrained(&mut w, 2, 0, 65535).unwrap();
        encode_constrained_int(&mut w, 1, 0, 65536).unwrap();
        encode_constrained_int(&mut w, 0, 0, 3).unwrap();
        encode_open_type_raw(&mut w, &[9]).unwrap();
        encode_constrained_int(&mut w, 999, 0, 65536).unwrap();
        encode_constrained_int(&mut w, 1, 0, 3).unwrap();
        encode_open_type_raw(&mut w, &[0xFF]).unwrap();
        let bytes = finish_aper_pdu(&mut w).unwrap().to_vec();
        let pdu_unk = encode_pdu_envelope_vec(9, 1, &bytes);
        assert_eq!(
            m9_auto::MiniPdu::decode_pdu(&pdu_unk, &mut BumpArena::new(&mut mem)),
            Err(CodecError::UnknownNonExtensibleKey)
        );
        assert_eq!(
            m9_tbl::MiniPdu::decode_pdu(&pdu_unk, &mut BumpArena::new(&mut mem)),
            Err(CodecError::UnknownNonExtensibleKey)
        );
    }

    // 6. FlatPduEnvelope NULL variant (procCode 11) and Unknown(RawProtocolIe) (procCode 77) round-trip.
    let pdu_null = encode_pdu_envelope_vec(11, 2, &[]);
    let mut mem_n = [0u8; 512];
    let mut a_n = BumpArena::new(&mut mem_n);
    let dec_n = m9_auto::MiniPdu::decode_pdu(&pdu_null, &mut a_n).unwrap();
    let mut enc_n_buf = [0u8; 64];
    let enc_n = dec_n.encode_pdu(&mut enc_n_buf, &mut pred).unwrap();
    let mut mem_nt = [0u8; 512];
    let dec_nt = m9_tbl::MiniPdu::decode_pdu(&pdu_null, &mut BumpArena::new(&mut mem_nt)).unwrap();
    let mut enc_nt_buf = [0u8; 64];
    let enc_nt = dec_nt.encode_pdu(&mut enc_nt_buf, &mut pred).unwrap();
    assert_eq!(enc_n, enc_nt);

    let pdu_unk_proc = encode_pdu_envelope_vec(77, 2, &[0xDE, 0xAD, 0xBE, 0xEF]);
    let mut mem_u = [0u8; 512];
    let mut a_u = BumpArena::new(&mut mem_u);
    let dec_u = m9_auto::MiniPdu::decode_pdu(&pdu_unk_proc, &mut a_u).unwrap();
    assert_eq!(
        *dec_u,
        m9_auto::MiniPdu::InitiatingMessage(m9_auto::InitiatingMessage::Unknown(RawProtocolIe {
            id: 77,
            criticality: 2,
            value: &[0xDE, 0xAD, 0xBE, 0xEF],
        }))
    );
    let mut enc_u_buf = [0u8; 64];
    let enc_u = dec_u.encode_pdu(&mut enc_u_buf, &mut pred).unwrap();
    assert_eq!(enc_u, pdu_unk_proc.as_slice());
}
"#;

    compile_and_run_driver(
        &tmp.path,
        "m9_flat_e2e_harness",
        harness,
        CodegenRule::Aper,
        &rlib_dir,
        &[("m9_tbl", lib_tbl.as_path()), ("m9_auto", lib_auto.as_path())],
    );
}




