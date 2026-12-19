//! End-to-end compile-and-execute tests for `vasn-compiler` 2-tier (`Table` / `Unrolled`) +
//! SIMD-first hybrid APER & UPER Rust codegen.
//!
//! Invokes [`vasn_compiler::generate_rust`], writes generated `#![no_std]` Rust modules into a
//! cleaned-up temporary directory, compiles them via `rustc --edition 2024 -D warnings` against
//! the built `vasn-codec-aper`, `vasn-codec-uper`, `vasn-simd`, and `vasn-ir` rlibs, and executes
//! compiled test binaries proving bit-for-bit decode & re-encode identity across `Table`,
//! SIMD-first / hybrid, and forced `Unrolled` on:
//! 1. Real 3GPP S1AP (`S1AP-PDU`, APER — 35B `tshark 4.2.2` + 55B `S1SetupRequest`);
//! 2. Real 3GPP LTE RRC (`UL-CCCH-Message`, UPER — `412deadbeef6`);
//! 3. Real 3GPP NR RRC (`UL-CCCH-Message`, UPER — `154aaccef108`);
//! 4. Mini-RRC (`tests/fixtures/rrc_mini.asn`, UPER — SIMD `batch_int` + nested `[[ ... ]]` groups);
//! 5. Recursive ASN.1 types (cycle-breaking arena indirection `&'a Node<'a>`) + `.vasn-profile`;
//! 6. SIMD-first cold gain gate, `ext_count > 0` free-win fusion on `Table`, and `HOT | SIMD` union.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Once;
use std::sync::atomic::{AtomicU64, Ordering};

use vasn_compiler::codegen::UnrollReason;
use vasn_compiler::{
    CodegenConfig, CodegenRule, CompilerConfig, HotProfile, compile_files, compile_sources,
    generate_rust, plan_codegen,
};
use vasn_ir::UnrollTier;

static BUILD_RLIBS_ONCE: Once = Once::new();
static TMP_COUNTER: AtomicU64 = AtomicU64::new(0);

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("workspace root")
        .to_path_buf()
}

fn ensure_runtime_rlibs() -> PathBuf {
    let root = workspace_root();
    let target_debug = root.join("target").join("debug");
    BUILD_RLIBS_ONCE.call_once(|| {
        let status = Command::new("cargo")
            .current_dir(&root)
            .args([
                "build",
                "--quiet",
                "-p",
                "vasn-codec-aper",
                "-p",
                "vasn-codec-uper",
                "-p",
                "vasn-simd",
                "-p",
                "vasn-ir",
            ])
            .status()
            .expect("failed to invoke cargo build for runtime rlibs");
        assert!(
            status.success(),
            "cargo build for codec runtime rlibs failed"
        );
    });
    target_debug
}

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(prefix: &str) -> Self {
        let id = TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let pid = std::process::id();
        let path = std::env::temp_dir().join(format!("vasn_codegen_e2e_{prefix}_{pid}_{id}"));
        fs::create_dir_all(&path).expect("create temp dir");
        Self { path }
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

/// Compiles a generated `#![no_std]` codec module with `rustc --edition 2024 -D warnings` into an
/// `.rlib` and returns its path.
fn compile_generated_lib(
    dir: &Path,
    crate_name: &str,
    source: &str,
    rule: CodegenRule,
    rlib_dir: &Path,
) -> PathBuf {
    let src_path = dir.join(format!("{crate_name}.rs"));
    let out_path = dir.join(format!("lib{crate_name}.rlib"));
    fs::write(&src_path, source).expect("write generated .rs");

    let mut cmd = Command::new("rustc");
    cmd.args([
        "--edition",
        "2024",
        "--crate-type",
        "lib",
        "--crate-name",
        crate_name,
        "-D",
        "warnings",
        "-L",
    ])
    .arg(format!("dependency={}", rlib_dir.display()))
    .arg("--extern")
    .arg(format!(
        "vasn_ir={}",
        rlib_dir.join("libvasn_ir.rlib").display()
    ))
    .arg("--extern")
    .arg(format!(
        "vasn_simd={}",
        rlib_dir.join("libvasn_simd.rlib").display()
    ));

    match rule {
        CodegenRule::Aper => {
            cmd.arg("--extern").arg(format!(
                "vasn_codec_aper={}",
                rlib_dir.join("libvasn_codec_aper.rlib").display()
            ));
        }
        CodegenRule::Uper => {
            cmd.arg("--extern").arg(format!(
                "vasn_codec_uper={}",
                rlib_dir.join("libvasn_codec_uper.rlib").display()
            ));
        }
    }

    cmd.arg(&src_path).arg("-o").arg(&out_path);

    let output = cmd.output().expect("spawn rustc for generated lib");
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        panic!(
            "rustc failed compiling generated `{crate_name}` ({rule:?}):\n{stderr}\n--- first 80 lines ---\n{}",
            source.lines().take(80).collect::<Vec<_>>().join("\n")
        );
    }
    out_path
}

/// Compiles and runs a test driver binary linking one or more generated codec rlibs.
fn compile_and_run_driver(
    dir: &Path,
    driver_name: &str,
    driver_src: &str,
    rule: CodegenRule,
    rlib_dir: &Path,
    gen_libs: &[(&str, &Path)],
) {
    let src_path = dir.join(format!("{driver_name}.rs"));
    let bin_path = dir.join(driver_name);
    fs::write(&src_path, driver_src).expect("write driver .rs");

    let mut cmd = Command::new("rustc");
    cmd.args(["--edition", "2024", "-D", "warnings", "-L"])
        .arg(format!("dependency={}", rlib_dir.display()))
        .arg("-L")
        .arg(format!("dependency={}", dir.display()))
        .arg("--extern")
        .arg(format!(
            "vasn_ir={}",
            rlib_dir.join("libvasn_ir.rlib").display()
        ))
        .arg("--extern")
        .arg(format!(
            "vasn_simd={}",
            rlib_dir.join("libvasn_simd.rlib").display()
        ));

    match rule {
        CodegenRule::Aper => {
            cmd.arg("--extern").arg(format!(
                "vasn_codec_aper={}",
                rlib_dir.join("libvasn_codec_aper.rlib").display()
            ));
        }
        CodegenRule::Uper => {
            cmd.arg("--extern").arg(format!(
                "vasn_codec_uper={}",
                rlib_dir.join("libvasn_codec_uper.rlib").display()
            ));
        }
    }

    for &(cname, cpath) in gen_libs {
        cmd.arg("--extern")
            .arg(format!("{cname}={}", cpath.display()));
    }
    cmd.arg(&src_path).arg("-o").arg(&bin_path);

    let compile_out = cmd.output().expect("spawn rustc for driver");
    if !compile_out.status.success() {
        let stderr = String::from_utf8_lossy(&compile_out.stderr);
        panic!("rustc failed compiling driver `{driver_name}`:\n{stderr}");
    }

    let run_out = Command::new(&bin_path)
        .output()
        .expect("execute compiled E2E driver");
    if !run_out.status.success() {
        let stdout = String::from_utf8_lossy(&run_out.stdout);
        let stderr = String::from_utf8_lossy(&run_out.stderr);
        panic!(
            "E2E driver `{driver_name}` failed (exit={:?}):\nSTDOUT:\n{stdout}\nSTDERR:\n{stderr}",
            run_out.status.code()
        );
    }
}

fn collect_asn_files(subdir: &str) -> Option<Vec<PathBuf>> {
    let dir = workspace_root().join(".specs/3gpp").join(subdir);
    if !dir.exists() {
        return None;
    }
    let mut files = Vec::new();
    for entry in fs::read_dir(&dir).expect("read 3gpp subdir") {
        let p = entry.expect("dir entry").path();
        if p.extension().and_then(|s| s.to_str()) == Some("asn") {
            files.push(p);
        }
    }
    files.sort();
    Some(files)
}

#[test]
fn hot_profile_parser_and_recursive_cycle_breaking_e2e() {
    // 1. Verify `.vasn-profile` parsing for 2-Tier + SIMD-First directives.
    let profile = HotProfile::parse(
        r#"
        # Hot paths
        hot = S1AP-PDU, InitiatingMessage
        hot = S1SetupRequest -- inline comment
        hot_depth = 5
        simd_auto_unroll = false
        force_tier = unrolled // Pareto override
        "#,
    )
    .expect("parse valid .vasn-profile");
    assert_eq!(
        profile.hot_types,
        vec!["S1AP-PDU", "InitiatingMessage", "S1SetupRequest"]
    );
    assert_eq!(profile.hot_depth, 5);
    assert!(!profile.simd_auto_unroll);
    assert_eq!(profile.force_tier, Some(UnrollTier::Unrolled));

    for (raw, expected) in [
        ("true", true),
        ("1", true),
        ("on", true),
        ("false", false),
        ("0", false),
        ("off", false),
    ] {
        let p = HotProfile::parse(&format!("simd_auto_unroll = {raw}")).expect("parse bool");
        assert_eq!(p.simd_auto_unroll, expected);
    }
    assert_eq!(
        HotProfile::parse("force_tier = table").unwrap().force_tier,
        Some(UnrollTier::Table)
    );
    assert_eq!(
        HotProfile::parse("force_tier = none").unwrap().force_tier,
        None
    );

    assert!(HotProfile::parse("unknown_key = 1").is_err());
    assert!(HotProfile::parse("tier1_budget = 64").is_err());
    assert!(HotProfile::parse("tier1_depth = 2").is_err());
    assert!(HotProfile::parse("simd_auto_unroll = maybe").is_err());
    assert!(HotProfile::parse("force_tier = tier9").is_err());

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
    for (name, tier) in [
        ("rec_tbl", UnrollTier::Table),
        ("rec_unr", UnrollTier::Unrolled),
    ] {
        let cfg = CodegenConfig {
            rule: CodegenRule::Uper,
            roots: vec!["TreeNode".to_owned()],
            profile: HotProfile {
                force_tier: Some(tier),
                ..HotProfile::default()
            },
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
        ("s1ap_tbl", Some(UnrollTier::Table)),
        ("s1ap_hyb", None),
        ("s1ap_unr", Some(UnrollTier::Unrolled)),
    ];

    let mut generated_list = Vec::new();
    for (name, force_tier) in specs {
        let cfg = CodegenConfig {
            rule: CodegenRule::Aper,
            roots: vec!["S1AP-PDU".to_owned()],
            profile: HotProfile {
                hot_types: vec!["S1AP-PDU".to_owned(), "S1SetupRequest".to_owned()],
                force_tier,
                ..HotProfile::default()
            },
            no_std_header: true,
        };
        let generated = generate_rust(&schema.tables.as_view(), &cfg).expect("generate S1AP Rust");
        assert!(
            !generated.source.contains("vasn_codec_uper"),
            "APER codegen must never reference vasn_codec_uper"
        );
        assert!(
            generated.source.contains("decode_open_type_reader")
                && generated.source.contains("IR_IOC_SETS")
                && !generated.source.contains("lookup_ioc_aper"),
            "S1AP codegen must dispatch directly via decode_with_key without redundant lookup_ioc_aper while preserving IR_IOC_SETS"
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
        if force_tier == Some(UnrollTier::Table) {
            assert!(generated.source.contains("APER_TABLE_SCHEMA"));
            assert!(generated.stats.table_count > 500);
            assert_eq!(generated.stats.unrolled_count, 0);
        } else if force_tier.is_none() {
            assert!(generated.source.contains("APER_TABLE_SCHEMA"));
            assert!(generated.stats.table_count > 0);
            assert!(generated.stats.hot_unrolled_count > 0);
        } else {
            assert_eq!(generated.stats.table_count, 0);
            assert!(generated.stats.unrolled_count > 500);
        }
        generated_list.push((name, generated.source));
    }

    // Compile Tier 0, Tier 1, and Tier 2 S1AP crates in parallel!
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
    for (name, force_tier) in [
        ("lte_tbl", Some(UnrollTier::Table)),
        ("lte_simd", None),
        ("lte_unr", Some(UnrollTier::Unrolled)),
    ] {
        let cfg = CodegenConfig {
            rule: CodegenRule::Uper,
            roots: vec!["UL-CCCH-Message".to_owned()],
            profile: HotProfile {
                // Intentionally empty `hot_types` to prove SIMD-first auto-unrolling fuses S-TMSI!
                force_tier,
                ..HotProfile::default()
            },
            no_std_header: true,
        };
        let generated = generate_rust(&schema.tables.as_view(), &cfg).expect("generate LTE RRC");
        assert!(
            !generated.source.contains("vasn_codec_aper"),
            "UPER codegen must never reference vasn_codec_aper"
        );
        if force_tier == Some(UnrollTier::Table) {
            assert!(generated.source.contains("UPER_TABLE_SCHEMA"));
            assert!(!generated.source.contains("vasn_simd::ops::bit_window"));
        } else {
            assert!(
                generated.source.contains("vasn_simd::ops::bit_window"),
                "{name} LTE RRC must fuse S-TMSI 40-bit window via vasn_simd::ops::bit_window"
            );
        }
        if force_tier.is_none() {
            assert!(
                generated.stats.simd_unrolled_count > 0 && generated.stats.hot_unrolled_count == 0,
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
    for (name, force_tier) in [
        ("nr_tbl", Some(UnrollTier::Table)),
        ("nr_simd", None),
        ("nr_unr", Some(UnrollTier::Unrolled)),
    ] {
        let cfg = CodegenConfig {
            rule: CodegenRule::Uper,
            roots: vec!["UL-CCCH-Message".to_owned()],
            profile: HotProfile {
                force_tier,
                ..HotProfile::default()
            },
            no_std_header: true,
        };
        let generated = generate_rust(&schema.tables.as_view(), &cfg).expect("generate NR RRC");
        assert!(!generated.source.contains("vasn_codec_aper"));
        if force_tier == Some(UnrollTier::Table) {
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
    for (name, force_tier, hot_types) in [
        ("mini_tbl", Some(UnrollTier::Table), vec![]),
        ("mini_simd", None, vec![]),
        (
            "mini_unr",
            Some(UnrollTier::Unrolled),
            vec![
                "Mini-DL-DCCH-Message".to_owned(),
                "MiniFastControlBlock".to_owned(),
                "MiniCellGroupConfig".to_owned(),
            ],
        ),
    ] {
        let cfg = CodegenConfig {
            rule: CodegenRule::Uper,
            roots: vec![
                "Mini-DL-DCCH-Message".to_owned(),
                "MiniMeasurementBatch".to_owned(),
                "MiniCellGroupConfig".to_owned(),
                "MiniFastControlBlock".to_owned(),
            ],
            profile: HotProfile {
                hot_types,
                force_tier,
                ..HotProfile::default()
            },
            no_std_header: true,
        };
        let generated = generate_rust(&schema.tables.as_view(), &cfg).expect("generate mini_rrc");
        assert!(
            generated.source.contains("decode_batch_constrained_u16")
                && generated.source.contains("encode_batch_constrained_u16"),
            "Mini-RRC must lower MiniMeasurementBatch to SIMD batch_int primitives"
        );
        if force_tier != Some(UnrollTier::Table) {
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
        for (suffix, tier) in [
            ("tbl", UnrollTier::Table),
            ("unr", UnrollTier::Unrolled),
        ] {
            let cname = format!("rec_{prefix}_{suffix}");
            let cfg = CodegenConfig {
                rule,
                roots: vec!["RecNode".to_owned()],
                profile: HotProfile {
                    force_tier: Some(tier),
                    ..HotProfile::default()
                },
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
    for (name, tier) in [
        ("wide_tbl", UnrollTier::Table),
        ("wide_unr", UnrollTier::Unrolled),
    ] {
        let cfg = CodegenConfig {
            rule: CodegenRule::Uper,
            roots: vec!["SemiExtInt".to_owned(), "WideI128Pdu".to_owned()],
            profile: HotProfile {
                force_tier: Some(tier),
                ..HotProfile::default()
            },
            no_std_header: true,
        };
        let generated = generate_rust(&schema.tables.as_view(), &cfg).expect("generate wide UPER");
        if tier != UnrollTier::Table {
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

fn find_tid_by_name(tables: &vasn_ir::IrTables<'_>, name: &str) -> vasn_ir::TypeId {
    let debug = tables.debug.expect("debug meta enabled");
    for idx in 0..tables.aper_types.len() {
        let tid = vasn_ir::TypeId::new(idx as u32);
        if debug.type_name(tid) == Some(name) {
            return tid;
        }
    }
    panic!("type `{name}` not found");
}

fn extract_impl_block<'a>(source: &'a str, type_name: &str) -> &'a str {
    let pat_plain = format!("impl {type_name} {{");
    let pat_lt = format!("impl<'a> {type_name}<'a> {{");
    let start = source
        .find(&pat_plain)
        .or_else(|| source.find(&pat_lt))
        .unwrap_or_else(|| panic!("impl block for `{type_name}` not found"));
    let tail = &source[start..];
    let end = tail
        .find("\n}\n")
        .map(|i| i + 3)
        .unwrap_or(tail.len());
    &tail[..end]
}

#[test]
fn simd_first_auto_unrolls_mid_level_struct_with_gentle_inline_and_roundtrips() {
    // Mid-level struct reached via an OPTIONAL member (so HOT wouldn't even need to be set),
    // with consecutive fixed-width scalars + an optional field + extensibility.
    let asn = r#"
        Simd-Auto-Test DEFINITIONS AUTOMATIC TAGS ::= BEGIN
        OuterPdu ::= SEQUENCE {
            tag     INTEGER (0..15),
            payload MidBitBlock OPTIONAL
        }
        MidBitBlock ::= SEQUENCE {
            ver     INTEGER (0..7),
            flag    BOOLEAN,
            code    INTEGER (0..63),
            optNote OCTET STRING (SIZE(1..8)) OPTIONAL,
            ...
        }
        END
    "#;
    let schema =
        compile_sources(&[("simd_auto.asn", asn)], &CompilerConfig::default()).expect("compile");
    let view = schema.tables.as_view();
    let outer_tid = find_tid_by_name(&view, "OuterPdu");
    let mid_tid = find_tid_by_name(&view, "MidBitBlock");

    let rlib_dir = ensure_runtime_rlibs();
    let tmp = TempDir::new("simd_auto_mid");

    for rule in [CodegenRule::Uper, CodegenRule::Aper] {
        let cfg = CodegenConfig {
            rule,
            roots: vec!["OuterPdu".to_owned()],
            profile: HotProfile::default(), // simd_auto_unroll = true, hot_types = []
            no_std_header: true,
        };
        let plan = plan_codegen(&view, &cfg).expect("plan");
        assert_eq!(plan.tier_of(outer_tid), UnrollTier::Table);
        assert_eq!(plan.tier_of(mid_tid), UnrollTier::Unrolled);
        assert!(plan.is_simd_unrolled(mid_tid));
        assert!(!plan.is_hot(mid_tid));
        assert!(!plan.fused_runs_of(mid_tid).is_empty());

        let generated = generate_rust(&view, &cfg).expect("generate");
        let mid_impl = extract_impl_block(&generated.source, "MidBitBlock");
        assert!(
            mid_impl.contains("vasn_simd::ops::bit_window::extract_field")
                && mid_impl.contains("vasn_simd::ops::bit_window::pack_field"),
            "MidBitBlock ({rule:?}) must emit FixedBitWindow automatically without hot:\n{mid_impl}"
        );
        assert!(
            mid_impl.contains("#[inline]\n    pub fn decode")
                && !mid_impl.contains("#[inline(always)]"),
            "Pure SIMD-triggered MidBitBlock ({rule:?}) must use gentle #[inline], NOT #[inline(always)]:\n{mid_impl}"
        );

        let tbl_cfg = CodegenConfig {
            rule,
            roots: vec!["OuterPdu".to_owned()],
            profile: HotProfile {
                force_tier: Some(UnrollTier::Table),
                ..HotProfile::default()
            },
            no_std_header: true,
        };
        let generated_tbl = generate_rust(&view, &tbl_cfg).expect("generate table baseline");

        let prefix = rule.as_str();
        let cname_auto = format!("mid_auto_{prefix}");
        let cname_tbl = format!("mid_tbl_{prefix}");
        let lib_auto =
            compile_generated_lib(&tmp.path, &cname_auto, &generated.source, rule, &rlib_dir);
        let lib_tbl = compile_generated_lib(
            &tmp.path,
            &cname_tbl,
            &generated_tbl.source,
            rule,
            &rlib_dir,
        );

        let codec_crate = match rule {
            CodegenRule::Aper => "vasn_codec_aper",
            CodegenRule::Uper => "vasn_codec_uper",
        };
        let driver = format!(
            r#"
            use {codec_crate}::{{AsnOpt, BumpArena, OpenTypeLenPredictor}};

            fn main() {{
                let mut pred = OpenTypeLenPredictor::new();
                let mut buf_auto = [0u8; 64];
                let mut buf_tbl = [0u8; 64];
                let mut a_auto_mem = [0u8; 1024];
                let mut a_tbl_mem = [0u8; 1024];

                let msg_auto = {cname_auto}::OuterPdu {{
                    tag: 9,
                    payload: AsnOpt::some({cname_auto}::MidBitBlock {{
                        ver: 5,
                        flag: true,
                        code: 42,
                        opt_note: Some(&[0xDE, 0xAD, 0xBE]),
                    }}),
                }};
                let wire_auto = msg_auto.encode_pdu(&mut buf_auto, &mut pred).unwrap();
                let mut a_auto = BumpArena::new(&mut a_auto_mem);
                assert_eq!({cname_auto}::OuterPdu::decode_pdu(wire_auto, &mut a_auto).unwrap(), msg_auto);

                let mut a_tbl = BumpArena::new(&mut a_tbl_mem);
                let dec_tbl = {cname_tbl}::OuterPdu::decode_pdu(wire_auto, &mut a_tbl).unwrap();
                let wire_tbl = dec_tbl.encode_pdu(&mut buf_tbl, &mut pred).unwrap();
                assert_eq!(wire_tbl, wire_auto);
            }}
            "#
        );
        compile_and_run_driver(
            &tmp.path,
            &format!("run_mid_{prefix}"),
            &driver,
            rule,
            &rlib_dir,
            &[
                (cname_auto.as_str(), lib_auto.as_path()),
                (cname_tbl.as_str(), lib_tbl.as_path()),
            ],
        );
    }
}

#[test]
fn cold_gain_gate_filters_low_coverage_large_struct_until_marked_hot() {
    // 7 root fields, only 2 consecutive fixed-width fields (`a`, `b`):
    // fused_fields = 2, saved_reads = 1 (< 2), fused_fields * 3 = 6 < root_cnt = 7 -> blocked!
    let asn = r#"
        Cold-Gate-Test DEFINITIONS AUTOMATIC TAGS ::= BEGIN
        LowCoverageSeq ::= SEQUENCE {
            a  BOOLEAN,
            b  INTEGER (0..7),
            s1 OCTET STRING (SIZE(1..16)),
            s2 OCTET STRING (SIZE(1..16)),
            s3 OCTET STRING (SIZE(1..16)),
            s4 OCTET STRING (SIZE(1..16)),
            s5 OCTET STRING (SIZE(1..16))
        }
        END
    "#;
    let schema =
        compile_sources(&[("cold_gate.asn", asn)], &CompilerConfig::default()).expect("compile");
    let view = schema.tables.as_view();
    let tid = find_tid_by_name(&view, "LowCoverageSeq");

    // 1. Default `simd_auto_unroll = true` without `hot`: filtered out -> stays Table, no bit_window!
    let cold_cfg = CodegenConfig {
        rule: CodegenRule::Uper,
        roots: vec!["LowCoverageSeq".to_owned()],
        profile: HotProfile::default(),
        no_std_header: true,
    };
    let cold_plan = plan_codegen(&view, &cold_cfg).expect("cold plan");
    assert_eq!(cold_plan.tier_of(tid), UnrollTier::Table);
    assert!(cold_plan.reasons_of(tid).is_empty());
    assert!(cold_plan.fused_runs_of(tid).is_empty());
    assert!(cold_plan.uses_table_engine(tid));

    let cold_gen = generate_rust(&view, &cold_cfg).expect("generate cold");
    assert!(!cold_gen.source.contains("vasn_simd::ops::bit_window"));
    assert!(cold_gen.source.contains("UPER_TABLE_SCHEMA"));

    // 2. Added to `hot`: unconditionally gets FixedBitWindow AND #[inline(always)] (root_cnt = 7 <= 8)!
    let hot_cfg = CodegenConfig {
        rule: CodegenRule::Uper,
        roots: vec!["LowCoverageSeq".to_owned()],
        profile: HotProfile {
            hot_types: vec!["LowCoverageSeq".to_owned()],
            ..HotProfile::default()
        },
        no_std_header: true,
    };
    let hot_plan = plan_codegen(&view, &hot_cfg).expect("hot plan");
    assert_eq!(hot_plan.tier_of(tid), UnrollTier::Unrolled);
    assert!(hot_plan.is_hot(tid));
    assert!(hot_plan.is_simd_unrolled(tid));
    assert!(!hot_plan.fused_runs_of(tid).is_empty());

    let hot_gen = generate_rust(&view, &hot_cfg).expect("generate hot");
    let hot_impl = extract_impl_block(&hot_gen.source, "LowCoverageSeq");
    assert!(
        hot_impl.contains("vasn_simd::ops::bit_window::extract_field")
            && hot_impl.contains("vasn_simd::ops::bit_window::pack_field"),
        "Hot LowCoverageSeq must unconditionally activate FixedBitWindow:\n{hot_impl}"
    );
    assert!(
        hot_impl.contains("#[inline(always)]\n    pub fn decode"),
        "Hot small LowCoverageSeq (root=7, ext=0) must get #[inline(always)] on decode:\n{hot_impl}"
    );
}

#[test]
fn table_struct_with_ext_count_gt_zero_gets_free_win_bit_window_and_asn_opt_compiles() {
    // 7 root fields with only 2 consecutive fixed-width fields (`a`, `b`) -> fails cold gain gate
    // so it STAYS `UnrollTier::Table` (with `AsnOpt<T>` for optional & extension fields!),
    // YET because `ext_count > 0` makes it naturally non-table-eligible, it gets `FixedBitWindow`
    // as a free win!
    let asn = r#"
        Free-Win-Ext-Test DEFINITIONS AUTOMATIC TAGS ::= BEGIN
        TableExtFreeWin ::= SEQUENCE {
            a    BOOLEAN,
            b    INTEGER (0..15),
            s1   OCTET STRING (SIZE(1..8)),
            s2   OCTET STRING (SIZE(1..8)),
            s3   OCTET STRING (SIZE(1..8)),
            s4   OCTET STRING (SIZE(1..8)),
            opt1 INTEGER (0..255) OPTIONAL,
            ...,
            ext1 INTEGER (0..255) OPTIONAL
        }
        END
    "#;
    let schema =
        compile_sources(&[("free_win.asn", asn)], &CompilerConfig::default()).expect("compile");
    let view = schema.tables.as_view();
    let tid = find_tid_by_name(&view, "TableExtFreeWin");
    let rlib_dir = ensure_runtime_rlibs();
    let tmp = TempDir::new("free_win_ext");

    for rule in [CodegenRule::Uper, CodegenRule::Aper] {
        let cfg = CodegenConfig {
            rule,
            roots: vec!["TableExtFreeWin".to_owned()],
            profile: HotProfile::default(), // simd_auto_unroll = true, hot_types = []
            no_std_header: true,
        };
        let plan = plan_codegen(&view, &cfg).expect("plan");
        assert_eq!(plan.tier_of(tid), UnrollTier::Table);
        assert!(!plan.uses_table_engine(tid));
        assert!(
            !plan.fused_runs_of(tid).is_empty(),
            "Table struct with ext_count > 0 must receive FixedBitWindow free win ({rule:?})"
        );

        let generated = generate_rust(&view, &cfg).expect("generate");
        assert!(
            generated.source.contains("pub ext1: AsnOpt<u8>,"),
            "Table struct with ext_count > 0 must keep AsnOpt<T> extension fields"
        );
        assert!(
            generated.source.contains("vasn_simd::ops::bit_window::extract_field")
                && generated.source.contains("vasn_simd::ops::bit_window::pack_field"),
            "Table struct with ext_count > 0 must emit FixedBitWindow ({rule:?})"
        );

        let tbl_cfg = CodegenConfig {
            rule,
            roots: vec!["TableExtFreeWin".to_owned()],
            profile: HotProfile {
                force_tier: Some(UnrollTier::Table),
                ..HotProfile::default()
            },
            no_std_header: true,
        };
        let generated_tbl = generate_rust(&view, &tbl_cfg).expect("generate baseline table");
        assert!(!generated_tbl.source.contains("vasn_simd::ops::bit_window"));

        let prefix = rule.as_str();
        let cname_fw = format!("fw_ext_{prefix}");
        let cname_base = format!("base_ext_{prefix}");
        let lib_fw =
            compile_generated_lib(&tmp.path, &cname_fw, &generated.source, rule, &rlib_dir);
        let lib_base =
            compile_generated_lib(&tmp.path, &cname_base, &generated_tbl.source, rule, &rlib_dir);

        let codec_crate = match rule {
            CodegenRule::Aper => "vasn_codec_aper",
            CodegenRule::Uper => "vasn_codec_uper",
        };
        let driver = format!(
            r#"
            use {codec_crate}::{{AsnOpt, BumpArena, OpenTypeLenPredictor}};

            fn main() {{
                let mut pred = OpenTypeLenPredictor::new();
                let mut b_fw = [0u8; 128];
                let mut b_base = [0u8; 128];
                let mut a_fw_mem = [0u8; 2048];
                let mut a_base_mem = [0u8; 2048];

                let val = {cname_fw}::TableExtFreeWin {{
                    a: true,
                    b: 11,
                    s1: &[1],
                    s2: &[2, 3],
                    s3: &[4],
                    s4: &[5, 6],
                    opt1: AsnOpt::some(77),
                    ext1: AsnOpt::some(200),
                }};
                let wire_fw = val.encode_pdu(&mut b_fw, &mut pred).unwrap();
                let mut a_fw = BumpArena::new(&mut a_fw_mem);
                assert_eq!({cname_fw}::TableExtFreeWin::decode_pdu(wire_fw, &mut a_fw).unwrap(), val);

                let mut a_base = BumpArena::new(&mut a_base_mem);
                let dec_base = {cname_base}::TableExtFreeWin::decode_pdu(wire_fw, &mut a_base).unwrap();
                assert_eq!(dec_base.ext1, AsnOpt::some(200));
                let wire_base = dec_base.encode_pdu(&mut b_base, &mut pred).unwrap();
                assert_eq!(wire_base, wire_fw);
            }}
            "#
        );
        compile_and_run_driver(
            &tmp.path,
            &format!("run_fw_ext_{prefix}"),
            &driver,
            rule,
            &rlib_dir,
            &[
                (cname_fw.as_str(), lib_fw.as_path()),
                (cname_base.as_str(), lib_base.as_path()),
            ],
        );
    }
}

#[test]
fn hot_and_simd_monotonic_union_and_extension_outlining_invariant() {
    // `DualHit` passes the SIMD cold gain gate AND is also marked HOT.
    // `ParentWithSimdExt` is HOT and has an extension member `DualHit` (which is SIMD/HOT) ->
    //   must NOT outline extensions into `#[cold]` (future-proof invariant #2!).
    // `ParentWithColdExt` is HOT and has a cold extension member `ColdLeaf` ->
    //   MUST outline extensions into `#[cold]`.
    let asn = r#"
        Union-Invariant-Test DEFINITIONS AUTOMATIC TAGS ::= BEGIN
        DualHit ::= SEQUENCE {
            f0 BOOLEAN,
            f1 INTEGER (0..15),
            f2 INTEGER (0..31)
        }
        ColdLeaf ::= SEQUENCE {
            blob OCTET STRING (SIZE(1..16))
        }
        ParentWithSimdExt ::= SEQUENCE {
            hdr INTEGER (0..255),
            ...,
            extSimd DualHit OPTIONAL
        }
        ParentWithColdExt ::= SEQUENCE {
            hdr INTEGER (0..255),
            ...,
            extCold ColdLeaf OPTIONAL
        }
        END
    "#;
    let schema = compile_sources(&[("union.asn", asn)], &CompilerConfig::default()).expect("compile");
    let view = schema.tables.as_view();
    let dual_tid = find_tid_by_name(&view, "DualHit");
    let cold_leaf_tid = find_tid_by_name(&view, "ColdLeaf");
    let p_simd_tid = find_tid_by_name(&view, "ParentWithSimdExt");
    let p_cold_tid = find_tid_by_name(&view, "ParentWithColdExt");

    let cfg = CodegenConfig {
        rule: CodegenRule::Uper,
        roots: vec![
            "DualHit".to_owned(),
            "ParentWithSimdExt".to_owned(),
            "ParentWithColdExt".to_owned(),
        ],
        profile: HotProfile {
            hot_types: vec![
                "DualHit".to_owned(),
                "ParentWithSimdExt".to_owned(),
                "ParentWithColdExt".to_owned(),
            ],
            ..HotProfile::default()
        },
        no_std_header: true,
    };

    let plan = plan_codegen(&view, &cfg).expect("plan");
    // Monotonic union: DualHit has BOTH HOT and SIMD!
    assert_eq!(plan.tier_of(dual_tid), UnrollTier::Unrolled);
    assert!(plan.is_hot(dual_tid));
    assert!(plan.is_simd_unrolled(dual_tid));
    assert_eq!(
        plan.reasons_of(dual_tid),
        UnrollReason::SIMD.union(UnrollReason::HOT)
    );
    assert_eq!(plan.tier_of(cold_leaf_tid), UnrollTier::Table);
    assert!(plan.is_hot(p_simd_tid));
    assert!(plan.is_hot(p_cold_tid));

    let generated = generate_rust(&view, &cfg).expect("generate");
    assert!(generated.stats.simd_unrolled_count >= 1);
    assert!(generated.stats.hot_unrolled_count >= 3);
    assert!(generated.source.contains("table=1, unrolled=3 [simd=1, hot=3]"));

    let simd_ext_impl = extract_impl_block(&generated.source, "ParentWithSimdExt");
    assert!(
        !simd_ext_impl.contains("__decode_extensions_cold")
            && !simd_ext_impl.contains("__encode_extensions_cold"),
        "ParentWithSimdExt has a HOT|SIMD extension member and must NOT mark extensions #[cold]:\n{simd_ext_impl}"
    );

    let cold_ext_impl = extract_impl_block(&generated.source, "ParentWithColdExt");
    assert!(
        cold_ext_impl.contains("__decode_extensions_cold")
            && cold_ext_impl.contains("__encode_extensions_cold"),
        "ParentWithColdExt has only cold extension members and MUST outline extensions #[cold]:\n{cold_ext_impl}"
    );
}

#[test]
fn force_tier_unrolled_preserves_cold_extension_outlining_on_seq_and_choice() {
    let asn = r#"
        Forced-Cold-Outlining-Test DEFINITIONS AUTOMATIC TAGS ::= BEGIN
        ExtChild ::= SEQUENCE {
            payload OCTET STRING (SIZE(1..16))
        }
        ExtSeq ::= SEQUENCE {
            hdr INTEGER (0..255),
            ...,
            extField ExtChild OPTIONAL
        }
        ExtChoice ::= CHOICE {
            rootAlt INTEGER (0..15),
            ...,
            extAlt  ExtChild
        }
        END
    "#;
    let schema =
        compile_sources(&[("forced_cold.asn", asn)], &CompilerConfig::default()).expect("compile");
    let view = schema.tables.as_view();

    for rule in [CodegenRule::Aper, CodegenRule::Uper] {
        // 1. Blanket `force_tier = unrolled`: EVERY extensible SEQUENCE & CHOICE with `ext_count > 0`
        //    MUST keep `#[cold] #[inline(never)]` extension outlining (no root-path bloat regression!).
        let forced_cfg = CodegenConfig {
            rule,
            roots: vec!["ExtSeq".to_owned(), "ExtChoice".to_owned()],
            profile: HotProfile {
                force_tier: Some(UnrollTier::Unrolled),
                ..HotProfile::default()
            },
            no_std_header: true,
        };
        let forced_plan = plan_codegen(&view, &forced_cfg).expect("forced plan");
        assert!(forced_plan.forced_unrolled);

        let forced_gen = generate_rust(&view, &forced_cfg).expect("generate forced");
        let seq_impl = extract_impl_block(&forced_gen.source, "ExtSeq");
        assert!(
            seq_impl.contains("__decode_extensions_cold")
                && seq_impl.contains("__encode_extensions_cold"),
            "force_tier = unrolled ({rule:?}) must preserve #[cold] extension outlining on ExtSeq:\n{seq_impl}"
        );
        let choice_impl = extract_impl_block(&forced_gen.source, "ExtChoice");
        assert!(
            choice_impl.contains("__decode_ext_cold") && choice_impl.contains("__encode_ext_cold"),
            "force_tier = unrolled ({rule:?}) must preserve #[cold] extension outlining on ExtChoice:\n{choice_impl}"
        );

        // 2. Normal hybrid mode with explicit `hot = ExtChild`: Invariant #2 suppresses `#[cold]`
        //    outlining on both `ExtSeq` and `ExtChoice` because their extension child is explicitly HOT!
        let hybrid_cfg = CodegenConfig {
            rule,
            roots: vec!["ExtSeq".to_owned(), "ExtChoice".to_owned()],
            profile: HotProfile {
                hot_types: vec![
                    "ExtSeq".to_owned(),
                    "ExtChoice".to_owned(),
                    "ExtChild".to_owned(),
                ],
                ..HotProfile::default()
            },
            no_std_header: true,
        };
        let hybrid_plan = plan_codegen(&view, &hybrid_cfg).expect("hybrid plan");
        assert!(!hybrid_plan.forced_unrolled);

        let hybrid_gen = generate_rust(&view, &hybrid_cfg).expect("generate hybrid");
        let seq_hyb = extract_impl_block(&hybrid_gen.source, "ExtSeq");
        assert!(
            !seq_hyb.contains("__decode_extensions_cold")
                && !seq_hyb.contains("__encode_extensions_cold"),
            "Hybrid mode with explicit hot = ExtChild ({rule:?}) must suppress #[cold] on ExtSeq:\n{seq_hyb}"
        );
        let choice_hyb = extract_impl_block(&hybrid_gen.source, "ExtChoice");
        assert!(
            !choice_hyb.contains("__decode_ext_cold") && !choice_hyb.contains("__encode_ext_cold"),
            "Hybrid mode with explicit hot = ExtChild ({rule:?}) must suppress #[cold] on ExtChoice:\n{choice_hyb}"
        );
    }
}
