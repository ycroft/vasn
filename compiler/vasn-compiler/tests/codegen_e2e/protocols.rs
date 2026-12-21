#![allow(unused_imports)]
use crate::*;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Once;
use std::sync::atomic::{AtomicU64, Ordering};

use vasn_compiler::codegen::{SimdPatternKind, UnrollReason};
use vasn_compiler::{
    ApiExportPolicy, CodegenConfig, CodegenProfile, CodegenRule, CompilerConfig, UnrollPolicy,
    compile_files, compile_sources, generate_rust, plan_codegen,
};
use vasn_ir::EmitMode;


#[test]
fn codegen_profile_parser_and_recursive_cycle_breaking_e2e() {
    // 1. Verify `.vasn-profile` parsing for orthogonal `unroll`, `hot`, and `api` directives.
    let profile = CodegenProfile::parse(
        r#"
        # Hot paths
        hot = S1AP-PDU, InitiatingMessage
        hot = S1SetupRequest -- inline comment
        hot_depth = 5
        unroll = all // Pareto override
        api = roots, S1SetupRequest
        "#,
    )
    .expect("parse valid .vasn-profile");
    assert_eq!(
        profile.hot_types,
        vec!["S1AP-PDU", "InitiatingMessage", "S1SetupRequest"]
    );
    assert_eq!(profile.hot_depth, 5);
    assert_eq!(profile.unroll, UnrollPolicy::All);
    assert_eq!(
        profile.api_export,
        ApiExportPolicy::Allowlist {
            include_roots: true,
            types: vec!["S1SetupRequest".to_owned()],
        }
    );
    assert_eq!(
        CodegenProfile::parse("api = all").unwrap().api_export,
        ApiExportPolicy::All
    );
    assert_eq!(
        CodegenProfile::parse("api = roots").unwrap().api_export,
        ApiExportPolicy::roots_only()
    );
    assert!(CodegenProfile::parse("api = ").is_err());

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
            && legacy_msg.contains("expected unroll, hot, hot_depth, or api"),
        "unexpected legacy force_tier error message: {legacy_msg}"
    );
    assert!(CodegenProfile::parse("force_tier = table").is_err());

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
            assert_eq!(dec0, root0);

            let mut a1 = BumpArena::new(&mut arena1_mem);
            let dec1 = rec_unr::TreeNode::decode_pdu(enc0, &mut a1).unwrap();
            assert_eq!(dec1.id, 7);
            assert_eq!(dec1.child.unwrap().id, 99);
            assert_eq!(dec1.branch.as_ref().unwrap().back.unwrap().id, 99);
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
                    let $mod_name::S1apPdu::InitiatingMessage(ref init) = pdu else {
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
                    let $mod_name::S1apPdu::InitiatingMessage(ref init) = pdu else {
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
            assert_eq!(mini_tbl::MiniFastControlBlock::decode_pdu(fe0, &mut a0).unwrap(), fcb0);
            assert_eq!(mini_simd::MiniFastControlBlock::decode_pdu(fe1, &mut a1).unwrap(), fcb1);
            assert_eq!(mini_unr::MiniFastControlBlock::decode_pdu(fe2, &mut a2).unwrap(), fcb2);

            // 3. Nested `[[ ... ]]` extension addition groups in MiniCellGroupConfig across Table / SIMD / Unrolled!
            let sec_cells: &[u16] = &[100, 504, 1007];
            let cfg_unr = mini_unr::MiniCellGroupConfig {
                cell_group_id: 2,
                serving_cell: mini_unr::MiniCellGroupConfigServingCell {
                    phys_cell_id: 504,
                    carrier_freq: 632_256,
                    subcarrier_spacing: Some(mini_unr::MiniCellGroupConfigServingCellSubcarrierSpacing::KHz30),
                    bwp_config: Some(mini_unr::MiniCellGroupConfigServingCellBwpConfig {
                        bwp_id: 3,
                        cyclic_prefix: Some(mini_unr::MiniCellGroupConfigServingCellBwpConfigCyclicPrefix::Extended),
                        power_boost_db: Some(-6),
                    }),
                    beam_failure_timer: Some(mini_unr::MiniCellGroupConfigServingCellBeamFailureTimer::Ms50),
                },
                secondary_cells: Some(sec_cells),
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
            assert_eq!(dec_cg2, cfg_unr);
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
                assert_eq!(d0, top);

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
                assert_eq!($m::SemiExtInt::decode_pdu(wire, &mut a).unwrap(), s_root);

                // SemiExtInt extension value (< lb = 0)
                let s_ext = $m::SemiExtInt { flag: false, v: -7 };
                let wire_ext = s_ext.encode_pdu(&mut buf, &mut pred).expect("encode SemiExtInt ext");
                let mut a = BumpArena::new(&mut arena_mem);
                assert_eq!($m::SemiExtInt::decode_pdu(wire_ext, &mut a).unwrap(), s_ext);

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
                    assert_eq!(dec, pdu);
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
fn e2e_api_export_allowlist_s1ap_and_nr_rrc() {
    let Some(s1ap_files) = collect_asn_files("s1ap") else {
        return;
    };
    let Some(nr_files) = collect_asn_files("nr-rrc") else {
        return;
    };

    let rlib_dir = ensure_runtime_rlibs();
    let tmp = TempDir::new("api_allowlist");

    // 1. S1AP Pure Table with `--api-roots-only`: ONLY S1AP-PDU emits `pub fn decode_pdu` / `encode_pdu`.
    let s1ap_schema = compile_files(&s1ap_files, &CompilerConfig::default()).expect("compile s1ap");
    let s1ap_view = s1ap_schema.tables.as_view();

    // Unknown `--api` type name must error cleanly.
    let bad_cfg = CodegenConfig {
        rule: CodegenRule::Aper,
        roots: vec!["S1AP-PDU".to_owned()],
        profile: CodegenProfile {
            unroll: UnrollPolicy::None,
            api_export: ApiExportPolicy::only(["NonExistentType"]),
            ..CodegenProfile::default()
        },
        no_std_header: true,
    };
    assert!(generate_rust(&s1ap_view, &bad_cfg).is_err());

    let s1ap_cfg = CodegenConfig {
        rule: CodegenRule::Aper,
        roots: vec!["S1AP-PDU".to_owned()],
        profile: CodegenProfile {
            unroll: UnrollPolicy::None,
            api_export: ApiExportPolicy::roots_only(),
            ..CodegenProfile::default()
        },
        no_std_header: true,
    };
    let s1ap_gen = generate_rust(&s1ap_view, &s1ap_cfg).expect("generate s1ap allowlist");
    assert_eq!(
        s1ap_gen.source.matches("pub fn decode_pdu").count(),
        1,
        "only S1AP-PDU should expose pub fn decode_pdu under --api-roots-only"
    );
    assert_eq!(
        s1ap_gen.source.matches("pub fn encode_pdu").count(),
        1,
        "only S1AP-PDU should expose pub fn encode_pdu under --api-roots-only"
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
            let pdu = s1ap_api_roots::S1apPdu::decode_pdu(&wire, &mut arena)
                .expect("decode S1AP-PDU with --api-roots-only");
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

    // 2. NR-RRC UL-CCCH under BOTH Pure Table and Auto-Unroll with `--api-roots-only`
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
                api_export: ApiExportPolicy::roots_only(),
                ..CodegenProfile::default()
            },
            no_std_header: true,
        };
        let generated = generate_rust(&nr_view, &cfg).expect("generate nr allowlist");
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


