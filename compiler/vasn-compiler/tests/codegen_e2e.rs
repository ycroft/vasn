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

use vasn_compiler::codegen::{SimdPatternKind, UnrollReason};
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
    // 1. Verify `.vasn-profile` parsing for 2-Tier + SIMD-First orthogonal directives.
    let profile = HotProfile::parse(
        r#"
        # Hot paths
        hot = S1AP-PDU, InitiatingMessage
        hot = S1SetupRequest -- inline comment
        hot_depth = 5
        simd_auto_unroll = false
        unroll_all = true // Pareto override
        "#,
    )
    .expect("parse valid .vasn-profile");
    assert_eq!(
        profile.hot_types,
        vec!["S1AP-PDU", "InitiatingMessage", "S1SetupRequest"]
    );
    assert_eq!(profile.hot_depth, 5);
    assert!(!profile.simd_auto_unroll);
    assert!(profile.unroll_all);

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
        let u = HotProfile::parse(&format!("unroll_all = {raw}")).expect("parse unroll_all bool");
        assert_eq!(u.unroll_all, expected);
    }

    assert!(HotProfile::parse("unknown_key = 1").is_err());
    assert!(HotProfile::parse("tier1_budget = 64").is_err());
    assert!(HotProfile::parse("tier1_depth = 2").is_err());
    assert!(HotProfile::parse("simd_auto_unroll = maybe").is_err());
    assert!(HotProfile::parse("unroll_all = maybe").is_err());
    let legacy_err = HotProfile::parse("force_tier = unrolled")
        .expect_err("legacy force_tier directive must be rejected");
    let legacy_msg = legacy_err.to_string();
    assert!(
        legacy_msg.contains("unknown profile directive `force_tier`")
            && legacy_msg.contains("expected hot, hot_depth, simd_auto_unroll, or unroll_all"),
        "unexpected legacy force_tier error message: {legacy_msg}"
    );
    assert!(HotProfile::parse("force_tier = table").is_err());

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
        ("rec_tbl", HotProfile::pure_table()),
        ("rec_unr", HotProfile::unroll_all()),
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
        ("s1ap_tbl", HotProfile::pure_table()),
        (
            "s1ap_hyb",
            HotProfile {
                hot_types: vec!["S1AP-PDU".to_owned(), "S1SetupRequest".to_owned()],
                ..HotProfile::default()
            },
        ),
        ("s1ap_unr", HotProfile::unroll_all()),
    ];

    let mut generated_list = Vec::new();
    for (name, profile) in specs {
        let is_table = !profile.unroll_all && !profile.simd_auto_unroll && profile.hot_types.is_empty();
        let is_unroll_all = profile.unroll_all;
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
            assert!(generated.source.contains("__aper_t0_custom_decode"));
            assert!(generated.source.contains("__aper_t0_custom_encode"));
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
    for (name, profile) in [
        ("lte_tbl", HotProfile::pure_table()),
        ("lte_simd", HotProfile::default()), // Intentionally empty `hot_types` to prove SIMD-first auto-unrolling fuses S-TMSI!
        ("lte_unr", HotProfile::unroll_all()),
    ] {
        let is_table = !profile.unroll_all && !profile.simd_auto_unroll && profile.hot_types.is_empty();
        let is_default_simd = !profile.unroll_all && profile.simd_auto_unroll && profile.hot_types.is_empty();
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
    for (name, profile) in [
        ("nr_tbl", HotProfile::pure_table()),
        ("nr_simd", HotProfile::default()),
        ("nr_unr", HotProfile::unroll_all()),
    ] {
        let is_table = !profile.unroll_all && !profile.simd_auto_unroll && profile.hot_types.is_empty();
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
        ("mini_tbl", HotProfile::pure_table()),
        ("mini_simd", HotProfile::default()),
        (
            "mini_unr",
            HotProfile {
                hot_types: vec![
                    "Mini-DL-DCCH-Message".to_owned(),
                    "MiniFastControlBlock".to_owned(),
                    "MiniCellGroupConfig".to_owned(),
                ],
                unroll_all: true,
                ..HotProfile::default()
            },
        ),
    ] {
        let is_table = !profile.unroll_all && !profile.simd_auto_unroll && profile.hot_types.is_empty();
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
            ("tbl", HotProfile::pure_table()),
            ("unr", HotProfile::unroll_all()),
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
        ("wide_tbl", HotProfile::pure_table()),
        ("wide_unr", HotProfile::unroll_all()),
    ] {
        let is_unroll_all = profile.unroll_all;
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
            profile: HotProfile::pure_table(),
            no_std_header: true,
        };
        // Even in pure-Table mode (`simd_auto_unroll == false`), `CodegenPlan::simd_matches()`
        // exposes recognized SIMD opportunities without activating them!
        let tbl_plan = plan_codegen(&view, &tbl_cfg).expect("plan pure table");
        assert_eq!(tbl_plan.tier_of(mid_tid), UnrollTier::Table);
        assert!(tbl_plan.fused_runs_of(mid_tid).is_empty());
        assert!(
            tbl_plan.simd_matches().iter().any(|m| {
                m.anchor == mid_tid
                    && m.passes_cold_gain_gate
                    && matches!(m.kind, SimdPatternKind::FixedBitWindow { .. })
            }),
            "pure-table plan must still expose MidBitBlock FixedBitWindow candidate in simd_matches()"
        );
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
    // Cold-gain-gate-blocked candidates remain visible in `simd_matches()` with
    // `passes_cold_gain_gate == false` for Studio / diagnostics!
    assert!(
        cold_plan.simd_matches().iter().any(|m| {
            m.anchor == tid
                && !m.passes_cold_gain_gate
                && matches!(m.kind, SimdPatternKind::FixedBitWindow { .. })
        }),
        "cold_plan.simd_matches() must report gate-blocked FixedBitWindow candidate on LowCoverageSeq"
    );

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
        // Stage 3B: `ext_count > 0` structs are now natively handled by the Tier 0 table VM
        // (with `BitWindowRun` + `StructExtDesc`) instead of falling back to unrolled codegen!
        assert!(plan.uses_table_engine(tid));

        let generated = generate_rust(&view, &cfg).expect("generate");
        assert!(
            generated.source.contains("pub ext1: AsnOpt<u8>,"),
            "Table struct with ext_count > 0 must keep AsnOpt<T> extension fields"
        );
        assert!(
            generated.source.contains("FieldStorageKind::BitWindowRun")
                && generated.source.contains("StructExtDesc"),
            "Table struct with ext_count > 0 must use Stage 3A/3B BitWindowRun + StructExtDesc ({rule:?})"
        );

        let tbl_cfg = CodegenConfig {
            rule,
            roots: vec!["TableExtFreeWin".to_owned()],
            profile: HotProfile::pure_table(),
            no_std_header: true,
        };
        let generated_tbl = generate_rust(&view, &tbl_cfg).expect("generate baseline table");
        assert!(generated_tbl.source.contains("FieldStorageKind::BitWindowRun"));
        assert!(generated_tbl.source.contains("StructExtDesc"));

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
fn unroll_all_preserves_cold_extension_outlining_on_seq_and_choice() {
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
        // 1. Blanket `unroll_all = true`: EVERY extensible SEQUENCE & CHOICE with `ext_count > 0`
        //    MUST keep `#[cold] #[inline(never)]` extension outlining (no root-path bloat regression!).
        let forced_cfg = CodegenConfig {
            rule,
            roots: vec!["ExtSeq".to_owned(), "ExtChoice".to_owned()],
            profile: HotProfile::unroll_all(),
            no_std_header: true,
        };
        let forced_plan = plan_codegen(&view, &forced_cfg).expect("forced plan");
        assert!(forced_plan.forced_unrolled);

        let forced_gen = generate_rust(&view, &forced_cfg).expect("generate forced");
        let seq_impl = extract_impl_block(&forced_gen.source, "ExtSeq");
        assert!(
            seq_impl.contains("__decode_extensions_cold")
                && seq_impl.contains("__encode_extensions_cold"),
            "unroll_all ({rule:?}) must preserve #[cold] extension outlining on ExtSeq:\n{seq_impl}"
        );
        let choice_impl = extract_impl_block(&forced_gen.source, "ExtChoice");
        assert!(
            choice_impl.contains("__decode_ext_cold") && choice_impl.contains("__encode_ext_cold"),
            "unroll_all ({rule:?}) must preserve #[cold] extension outlining on ExtChoice:\n{choice_impl}"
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

fn compile_generated_lib_opt3(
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
        "-C",
        "opt-level=3",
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

    let output = cmd.output().expect("spawn rustc -O3 for generated lib");
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        panic!(
            "rustc -C opt-level=3 -D warnings failed compiling `{crate_name}` ({rule:?}):\n{stderr}"
        );
    }
    out_path
}

#[test]
fn e2e_cross_layer_fixed_bit_window_2_and_3_layers_aper_and_uper() {
    use vasn_compiler::codegen::rust_common::FusedBitKind;

    let asn = r#"
        Cross-Layer-Fbw-Test DEFINITIONS AUTOMATIC TAGS ::= BEGIN
        TagEnum ::= ENUMERATED { alpha, beta, gamma }

        InnerSeq ::= SEQUENCE {
            flag BOOLEAN,
            code INTEGER (-3..3)
        }

        MidSeq ::= SEQUENCE {
            inner InnerSeq,
            tag   TagEnum
        }

        Parent3 ::= SEQUENCE {
            hdr  INTEGER (0..7),
            mid  MidSeq,
            tail BIT STRING (SIZE(5))
        }

        Parent2 ::= SEQUENCE {
            child   InnerSeq,
            count   INTEGER (1..10),
            optNote OCTET STRING (SIZE(1..4)) OPTIONAL
        }

        NullChild ::= SEQUENCE {
            n NULL,
            b BOOLEAN
        }

        ParentNoFuseNull ::= SEQUENCE {
            nc  NullChild,
            hdr INTEGER (0..7)
        }
        END
    "#;

    let schema = compile_sources(&[("cross_layer.asn", asn)], &CompilerConfig::default())
        .expect("compile cross_layer schema");
    let view = schema.tables.as_view();
    let parent3_tid = find_tid_by_name(&view, "Parent3");
    let mid_tid = find_tid_by_name(&view, "MidSeq");
    let inner_tid = find_tid_by_name(&view, "InnerSeq");
    let parent2_tid = find_tid_by_name(&view, "Parent2");
    let parent_null_tid = find_tid_by_name(&view, "ParentNoFuseNull");

    let rlib_dir = ensure_runtime_rlibs();
    let tmp = TempDir::new("cross_layer_fbw");

    for rule in [CodegenRule::Uper, CodegenRule::Aper] {
        let prefix = rule.as_str();
        let roots = vec![
            "Parent3".to_owned(),
            "Parent2".to_owned(),
            "ParentNoFuseNull".to_owned(),
        ];

        // 1. Default SIMD-first (`simd_auto_unroll = true`, empty `hot_types`):
        //    Parent3 + MidSeq + InnerSeq + Parent2 must ALL be promoted to Unrolled (SIMD)!
        let simd_cfg = CodegenConfig {
            rule,
            roots: roots.clone(),
            profile: HotProfile::default(),
            no_std_header: true,
        };
        let plan = plan_codegen(&view, &simd_cfg).expect("plan cross_layer");
        for &(label, tid) in &[
            ("Parent3", parent3_tid),
            ("MidSeq", mid_tid),
            ("InnerSeq", inner_tid),
            ("Parent2", parent2_tid),
        ] {
            assert_eq!(
                plan.tier_of(tid),
                UnrollTier::Unrolled,
                "{label} ({rule:?}) must be promoted to Unrolled via cross-layer SIMD"
            );
            assert!(
                plan.is_simd_unrolled(tid) && !plan.is_hot(tid),
                "{label} ({rule:?}) must have UnrollReason::SIMD without HOT"
            );
        }

        // Parent3 must fuse all 3 root slots (hdr=3b + mid=(1+3+2)=6b + tail=5b = 14b) in 1 run.
        let p3_runs = plan.fused_runs_of(parent3_tid);
        assert_eq!(p3_runs.len(), 1);
        assert_eq!(p3_runs[0].0, 0);
        assert_eq!(p3_runs[0].1.len(), 3);
        assert_eq!(p3_runs[0].2, 14);
        assert!(matches!(p3_runs[0].1[1].kind, FusedBitKind::NestedSeq { .. }));

        // Parent2 must fuse child (4b) + count (4b) = 8b in 1 run.
        let p2_runs = plan.fused_runs_of(parent2_tid);
        assert_eq!(p2_runs.len(), 1);
        assert_eq!(p2_runs[0].0, 0);
        assert_eq!(p2_runs[0].1.len(), 2);
        assert_eq!(p2_runs[0].2, 8);
        assert!(matches!(p2_runs[0].1[0].kind, FusedBitKind::NestedSeq { .. }));

        // NullChild contains a 0-bit NULL member -> ParentNoFuseNull must NOT fuse across it!
        assert!(plan.fused_runs_of(parent_null_tid).is_empty());

        let gen_simd = generate_rust(&view, &simd_cfg).expect("generate simd");
        let p3_impl = extract_impl_block(&gen_simd.source, "Parent3");
        assert!(
            p3_impl.contains("reader.read_bits(14)?")
                && p3_impl.contains("vasn_simd::ops::bit_window::extract_field")
                && p3_impl.contains("vasn_simd::ops::bit_window::pack_field")
                && p3_impl.contains("MidSeq {")
                && p3_impl.contains("InnerSeq {"),
            "Parent3 ({rule:?}) must construct MidSeq/InnerSeq directly from 1 read_bits(14):\n{p3_impl}"
        );
        assert!(
            !p3_impl.contains("MidSeq::decode")
                && !p3_impl.contains("InnerSeq::decode")
                && !p3_impl.contains("MidSeq::encode")
                && !p3_impl.contains("InnerSeq::encode"),
            "Parent3 ({rule:?}) must NOT call MidSeq/InnerSeq decode/encode:\n{p3_impl}"
        );

        let p2_impl = extract_impl_block(&gen_simd.source, "Parent2");
        assert!(
            p2_impl.contains("reader.read_bits(8)?")
                && p2_impl.contains("InnerSeq {")
                && !p2_impl.contains("InnerSeq::decode")
                && !p2_impl.contains("InnerSeq::encode"),
            "Parent2 ({rule:?}) must construct InnerSeq directly from 1 read_bits(8):\n{p2_impl}"
        );

        // 2. Also generate Table baseline and forced Unrolled for 3-way equivalence!
        let tbl_cfg = CodegenConfig {
            rule,
            roots: roots.clone(),
            profile: HotProfile::pure_table(),
            no_std_header: true,
        };
        let unr_cfg = CodegenConfig {
            rule,
            roots,
            profile: HotProfile::unroll_all(),
            no_std_header: true,
        };
        let gen_tbl = generate_rust(&view, &tbl_cfg).expect("generate table");
        let gen_unr = generate_rust(&view, &unr_cfg).expect("generate unrolled");
        assert!(!gen_tbl.source.contains("vasn_simd::ops::bit_window"));

        let c_tbl = format!("xlayer_tbl_{prefix}");
        let c_simd = format!("xlayer_simd_{prefix}");
        let c_unr = format!("xlayer_unr_{prefix}");
        let lib_tbl = compile_generated_lib(&tmp.path, &c_tbl, &gen_tbl.source, rule, &rlib_dir);
        let lib_simd =
            compile_generated_lib(&tmp.path, &c_simd, &gen_simd.source, rule, &rlib_dir);
        let lib_unr = compile_generated_lib(&tmp.path, &c_unr, &gen_unr.source, rule, &rlib_dir);

        let codec_crate = match rule {
            CodegenRule::Aper => "vasn_codec_aper",
            CodegenRule::Uper => "vasn_codec_uper",
        };
        let driver = format!(
            r#"
            use {codec_crate}::{{AsnOpt, BumpArena, CodecError, OpenTypeLenPredictor}};

            fn main() {{
                let mut pred = OpenTypeLenPredictor::new();
                let mut b_tbl = [0u8; 64];
                let mut b_simd = [0u8; 64];
                let mut b_unr = [0u8; 64];
                let mut a0_mem = [0u8; 1024];
                let mut a1_mem = [0u8; 1024];
                let mut a2_mem = [0u8; 1024];

                // 1. 3-layer Parent3 bit-for-bit round-trip across Table / SIMD-auto / Unrolled
                let p3_cases = [
                    (0u8, false, -3i8, 0u8, 0b00000u8),
                    (5u8, true,  0i8,  1u8, 0b10101u8),
                    (7u8, true,  3i8,  2u8, 0b11111u8),
                    (3u8, false, -1i8, 2u8, 0b01010u8),
                ];
                for &(hdr, flag, code, tag_idx, tail) in &p3_cases {{
                    let mk_tag_tbl = |i| match i {{
                        0 => {c_tbl}::TagEnum::Alpha,
                        1 => {c_tbl}::TagEnum::Beta,
                        _ => {c_tbl}::TagEnum::Gamma,
                    }};
                    let mk_tag_simd = |i| match i {{
                        0 => {c_simd}::TagEnum::Alpha,
                        1 => {c_simd}::TagEnum::Beta,
                        _ => {c_simd}::TagEnum::Gamma,
                    }};
                    let mk_tag_unr = |i| match i {{
                        0 => {c_unr}::TagEnum::Alpha,
                        1 => {c_unr}::TagEnum::Beta,
                        _ => {c_unr}::TagEnum::Gamma,
                    }};

                    let v_tbl = {c_tbl}::Parent3 {{
                        hdr,
                        mid: {c_tbl}::MidSeq {{
                            inner: {c_tbl}::InnerSeq {{ flag, code }},
                            tag: mk_tag_tbl(tag_idx),
                        }},
                        tail,
                    }};
                    let v_simd = {c_simd}::Parent3 {{
                        hdr,
                        mid: {c_simd}::MidSeq {{
                            inner: {c_simd}::InnerSeq {{ flag, code }},
                            tag: mk_tag_simd(tag_idx),
                        }},
                        tail,
                    }};
                    let v_unr = {c_unr}::Parent3 {{
                        hdr,
                        mid: {c_unr}::MidSeq {{
                            inner: {c_unr}::InnerSeq {{ flag, code }},
                            tag: mk_tag_unr(tag_idx),
                        }},
                        tail,
                    }};

                    let w_tbl = v_tbl.encode_pdu(&mut b_tbl, &mut pred).unwrap();
                    let w_simd = v_simd.encode_pdu(&mut b_simd, &mut pred).unwrap();
                    let w_unr = v_unr.encode_pdu(&mut b_unr, &mut pred).unwrap();
                    assert_eq!(w_tbl, w_simd);
                    assert_eq!(w_simd, w_unr);

                    let mut a0 = BumpArena::new(&mut a0_mem);
                    let mut a1 = BumpArena::new(&mut a1_mem);
                    let mut a2 = BumpArena::new(&mut a2_mem);
                    assert_eq!({c_tbl}::Parent3::decode_pdu(w_tbl, &mut a0).unwrap(), v_tbl);
                    assert_eq!({c_simd}::Parent3::decode_pdu(w_simd, &mut a1).unwrap(), v_simd);
                    assert_eq!({c_unr}::Parent3::decode_pdu(w_unr, &mut a2).unwrap(), v_unr);
                }}

                // 2. 2-layer Parent2 (with OPTIONAL trailing field) round-trip
                for opt in [None, Some(&[0xABu8, 0xCDu8][..])] {{
                    let v_tbl = {c_tbl}::Parent2 {{
                        child: {c_tbl}::InnerSeq {{ flag: true, code: -2 }},
                        count: 10,
                        opt_note: match opt {{ Some(s) => AsnOpt::some(s), None => AsnOpt::none() }},
                    }};
                    let v_simd = {c_simd}::Parent2 {{
                        child: {c_simd}::InnerSeq {{ flag: true, code: -2 }},
                        count: 10,
                        opt_note: opt,
                    }};
                    let v_unr = {c_unr}::Parent2 {{
                        child: {c_unr}::InnerSeq {{ flag: true, code: -2 }},
                        count: 10,
                        opt_note: opt,
                    }};
                    let w_tbl = v_tbl.encode_pdu(&mut b_tbl, &mut pred).unwrap();
                    let w_simd = v_simd.encode_pdu(&mut b_simd, &mut pred).unwrap();
                    let w_unr = v_unr.encode_pdu(&mut b_unr, &mut pred).unwrap();
                    assert_eq!(w_tbl, w_simd);
                    assert_eq!(w_simd, w_unr);

                    let mut a0 = BumpArena::new(&mut a0_mem);
                    let mut a1 = BumpArena::new(&mut a1_mem);
                    let mut a2 = BumpArena::new(&mut a2_mem);
                    assert_eq!({c_tbl}::Parent2::decode_pdu(w_tbl, &mut a0).unwrap(), v_tbl);
                    assert_eq!({c_simd}::Parent2::decode_pdu(w_simd, &mut a1).unwrap(), v_simd);
                    assert_eq!({c_unr}::Parent2::decode_pdu(w_unr, &mut a2).unwrap(), v_unr);
                }}

                // 3. Nested out-of-range integer rejection on BOTH decode and encode!
                // Parent3 wire layout (14 bits MSB-first):
                //   hdr[0..3] = 0b000, flag[3] = 0, code_off[4..7] = 0b111 (7 >= range 7 -> INVALID!),
                //   tag[7..9] = 0b00, tail[9..14] = 0b00000
                let bad_int_wire: [u8; 2] = [0b0000_1110, 0b0000_0000];
                {{
                    let mut a0 = BumpArena::new(&mut a0_mem);
                    let mut a1 = BumpArena::new(&mut a1_mem);
                    let mut a2 = BumpArena::new(&mut a2_mem);
                    assert_eq!({c_tbl}::Parent3::decode_pdu(&bad_int_wire, &mut a0), Err(CodecError::InvalidConstraint));
                    assert_eq!({c_simd}::Parent3::decode_pdu(&bad_int_wire, &mut a1), Err(CodecError::InvalidConstraint));
                    assert_eq!({c_unr}::Parent3::decode_pdu(&bad_int_wire, &mut a2), Err(CodecError::InvalidConstraint));
                }}
                for bad_code in [-4i8, 4i8] {{
                    let bad_tbl = {c_tbl}::Parent3 {{
                        hdr: 1,
                        mid: {c_tbl}::MidSeq {{
                            inner: {c_tbl}::InnerSeq {{ flag: false, code: bad_code }},
                            tag: {c_tbl}::TagEnum::Alpha,
                        }},
                        tail: 0,
                    }};
                    let bad_simd = {c_simd}::Parent3 {{
                        hdr: 1,
                        mid: {c_simd}::MidSeq {{
                            inner: {c_simd}::InnerSeq {{ flag: false, code: bad_code }},
                            tag: {c_simd}::TagEnum::Alpha,
                        }},
                        tail: 0,
                    }};
                    let bad_unr = {c_unr}::Parent3 {{
                        hdr: 1,
                        mid: {c_unr}::MidSeq {{
                            inner: {c_unr}::InnerSeq {{ flag: false, code: bad_code }},
                            tag: {c_unr}::TagEnum::Alpha,
                        }},
                        tail: 0,
                    }};
                    assert_eq!(bad_tbl.encode_pdu(&mut b_tbl, &mut pred), Err(CodecError::InvalidConstraint));
                    assert_eq!(bad_simd.encode_pdu(&mut b_simd, &mut pred), Err(CodecError::InvalidConstraint));
                    assert_eq!(bad_unr.encode_pdu(&mut b_unr, &mut pred), Err(CodecError::InvalidConstraint));
                }}

                // 4. Nested invalid ENUMERATED index rejection on decode!
                //   hdr[0..3]=0, flag[3]=0, code_off[4..7]=0b000, tag[7..9]=0b11 (3 >= 3 variants -> INVALID!)
                let bad_enum_wire: [u8; 2] = [0b0000_0001, 0b1000_0000];
                {{
                    let mut a0 = BumpArena::new(&mut a0_mem);
                    let mut a1 = BumpArena::new(&mut a1_mem);
                    let mut a2 = BumpArena::new(&mut a2_mem);
                    assert!(matches!(
                        {c_tbl}::Parent3::decode_pdu(&bad_enum_wire, &mut a0),
                        Err(CodecError::InvalidEnumIndex | CodecError::InvalidConstraint)
                    ));
                    assert_eq!({c_simd}::Parent3::decode_pdu(&bad_enum_wire, &mut a1), Err(CodecError::InvalidEnumIndex));
                    assert_eq!({c_unr}::Parent3::decode_pdu(&bad_enum_wire, &mut a2), Err(CodecError::InvalidEnumIndex));
                }}
            }}
            "#
        );

        compile_and_run_driver(
            &tmp.path,
            &format!("run_xlayer_{prefix}"),
            &driver,
            rule,
            &rlib_dir,
            &[
                (c_tbl.as_str(), lib_tbl.as_path()),
                (c_simd.as_str(), lib_simd.as_path()),
                (c_unr.as_str(), lib_unr.as_path()),
            ],
        );
    }
}

#[test]
fn e2e_cross_layer_fixed_bit_window_nr_and_lte_rrc_dl_dcch_opt3_smoke() {
    use vasn_compiler::codegen::rust_common::{FusedBitField, FusedBitKind};

    fn max_depth(field: &FusedBitField) -> usize {
        match &field.kind {
            FusedBitKind::Scalar { .. } => 1,
            FusedBitKind::NestedSeq { children, .. } => {
                1 + children.iter().map(max_depth).max().unwrap_or(0)
            }
        }
    }

    let rlib_dir = ensure_runtime_rlibs();
    let tmp = TempDir::new("xlayer_rrc_opt3");

    for (subdir, crate_name) in [
        ("nr-rrc", "nr_dl_dcch_xlayer"),
        ("lte-rrc", "lte_dl_dcch_xlayer"),
    ] {
        let Some(files) = collect_asn_files(subdir) else {
            continue;
        };
        let schema = compile_files(&files, &CompilerConfig::default())
            .unwrap_or_else(|e| panic!("compile {subdir}: {e}"));
        let view = schema.tables.as_view();
        let cfg = CodegenConfig {
            rule: CodegenRule::Uper,
            roots: vec!["DL-DCCH-Message".to_owned()],
            profile: HotProfile::default(), // simd_auto_unroll = true, hot_types = []
            no_std_header: true,
        };
        let plan = plan_codegen(&view, &cfg).expect("plan DL-DCCH-Message");

        let mut total_runs = 0usize;
        let mut cross_layer_runs = 0usize;
        let mut cross_layer_structs = 0usize;
        let mut deepest = 1usize;
        for runs in plan.fused_runs.values() {
            let mut has_nested = false;
            for (_, run, _) in runs {
                total_runs += 1;
                let run_depth = run.iter().map(max_depth).max().unwrap_or(1);
                if run_depth > 1 {
                    cross_layer_runs += 1;
                    has_nested = true;
                }
                deepest = deepest.max(run_depth);
            }
            if has_nested {
                cross_layer_structs += 1;
            }
        }
        let batch_struct_count = plan.batch_structs.len();
        let batch_struct_elem_count = plan.batch_struct_elems.len();
        let batch_struct_fast_k = plan
            .batch_structs
            .values()
            .filter(|b| matches!(b.stride_bits, 4 | 8 | 10 | 12 | 16))
            .count();
        let sparse_structs = plan.sparse_preambles.len();
        let sparse_runs_total: usize = plan.sparse_preambles.values().map(Vec::len).sum();
        eprintln!(
            "[{subdir} DL-DCCH-Message] fused_runs={total_runs} (cross_layer={cross_layer_runs} in {cross_layer_structs} structs, max_depth={deepest}), batch_structs={batch_struct_count} (elem_structs={batch_struct_elem_count}, simd_4_8_10_12_16={batch_struct_fast_k}), sparse_preambles={sparse_runs_total} (structs={sparse_structs})"
        );
        assert!(
            cross_layer_runs > 0,
            "{subdir} DL-DCCH-Message should trigger cross-layer FixedBitWindow fusion"
        );
        assert!(
            batch_struct_count > 0,
            "{subdir} DL-DCCH-Message should trigger 2-layer BatchStruct SIMD"
        );
        assert!(
            sparse_structs > 0,
            "{subdir} DL-DCCH-Message should trigger 1-layer SparsePreamble SIMD"
        );

        let generated = generate_rust(&view, &cfg).expect("generate DL-DCCH-Message");
        assert!(
            generated.source.contains("decode_batch_fixed_struct::<")
                && generated.source.contains("encode_batch_fixed_struct::<"),
            "{subdir} DL-DCCH-Message must emit decode/encode_batch_fixed_struct"
        );
        assert!(
            generated.source.contains("__rem.leading_zeros()"),
            "{subdir} DL-DCCH-Message must emit sparse preamble leading_zeros() scan"
        );
        let _rlib = compile_generated_lib_opt3(
            &tmp.path,
            crate_name,
            &generated.source,
            CodegenRule::Uper,
            &rlib_dir,
        );
    }
}

#[test]
fn e2e_batch_struct_2_layer_simd_uper() {
    let asn = r#"
        Batch-Struct-Test DEFINITIONS AUTOMATIC TAGS ::= BEGIN
        MeasEntry ::= SEQUENCE {
            pci  INTEGER (0..1007),
            rsrp INTEGER (0..127),
            rsrq INTEGER (0..127)
        }
        MeasList ::= SEQUENCE (SIZE(0..32)) OF MeasEntry

        ShortTag ::= ENUMERATED {
            t0, t1, t2, t3, t4, t5, t6, t7, t8, t9, t10, t11
        }
        Inner2 ::= SEQUENCE {
            a INTEGER (0..5),
            b INTEGER (0..31)
        }
        ShortEntry ::= SEQUENCE {
            tag   ShortTag,
            inner Inner2
        }
        ShortList ::= SEQUENCE (SIZE(0..32)) OF ShortEntry
        END
    "#;

    let schema = compile_sources(&[("batch_struct.asn", asn)], &CompilerConfig::default())
        .expect("compile batch_struct schema");
    let view = schema.tables.as_view();
    let meas_list_tid = find_tid_by_name(&view, "MeasList");
    let meas_entry_tid = find_tid_by_name(&view, "MeasEntry");
    let short_list_tid = find_tid_by_name(&view, "ShortList");
    let short_entry_tid = find_tid_by_name(&view, "ShortEntry");
    let inner2_tid = find_tid_by_name(&view, "Inner2");

    let roots = vec!["MeasList".to_owned(), "ShortList".to_owned()];

    // 1. Default SIMD-first (`simd_auto_unroll = true`, empty `hot_types`):
    let simd_cfg = CodegenConfig {
        rule: CodegenRule::Uper,
        roots: roots.clone(),
        profile: HotProfile::default(),
        no_std_header: true,
    };
    let plan = plan_codegen(&view, &simd_cfg).expect("plan batch_struct");
    for &(label, tid) in &[
        ("MeasList", meas_list_tid),
        ("MeasEntry", meas_entry_tid),
        ("ShortList", short_list_tid),
        ("ShortEntry", short_entry_tid),
        ("Inner2", inner2_tid),
    ] {
        assert_eq!(
            plan.tier_of(tid),
            UnrollTier::Unrolled,
            "{label} must be promoted to Unrolled via BatchStruct SIMD"
        );
        assert!(
            plan.is_simd_unrolled(tid) && !plan.is_hot(tid),
            "{label} must have UnrollReason::SIMD without HOT"
        );
    }
    assert_eq!(
        plan.batch_struct_of(meas_list_tid).map(|b| b.stride_bits),
        Some(24)
    );
    assert_eq!(
        plan.batch_struct_of(short_list_tid).map(|b| b.stride_bits),
        Some(12)
    );

    let gen_simd = generate_rust(&view, &simd_cfg).expect("generate simd");
    assert!(
        gen_simd
            .source
            .contains("decode_batch_fixed_struct::<MeasEntry, 24, _>")
            && gen_simd
                .source
                .contains("encode_batch_fixed_struct::<MeasEntry, 24, _>")
            && gen_simd
                .source
                .contains("decode_batch_fixed_struct::<ShortEntry, 12, _>")
            && gen_simd
                .source
                .contains("encode_batch_fixed_struct::<ShortEntry, 12, _>")
            && gen_simd.source.contains("MeasEntry::__from_bit_window")
            && gen_simd.source.contains("MeasEntry::__to_bit_window")
            && gen_simd.source.contains("ShortEntry::__from_bit_window")
            && gen_simd.source.contains("ShortEntry::__to_bit_window"),
        "SIMD-auto output must emit BatchStruct decode/encode lowering and bit-window helpers"
    );

    // 2. Table baseline and forced Unrolled for 3-way equivalence!
    let tbl_cfg = CodegenConfig {
        rule: CodegenRule::Uper,
        roots: roots.clone(),
        profile: HotProfile::pure_table(),
        no_std_header: true,
    };
    let unr_cfg = CodegenConfig {
        rule: CodegenRule::Uper,
        roots,
        profile: HotProfile::unroll_all(),
        no_std_header: true,
    };
    let tbl_plan = plan_codegen(&view, &tbl_cfg).expect("plan batch_struct pure table");
    assert!(tbl_plan.batch_structs.is_empty());
    assert!(
        tbl_plan
            .simd_matches()
            .iter()
            .any(|m| m.anchor == meas_list_tid && matches!(m.kind, SimdPatternKind::BatchStruct(_))),
        "pure-table plan must still expose MeasList BatchStruct opportunity in simd_matches()"
    );
    let gen_tbl = generate_rust(&view, &tbl_cfg).expect("generate table");
    let gen_unr = generate_rust(&view, &unr_cfg).expect("generate unrolled");
    assert!(
        !gen_tbl.source.contains("decode_batch_fixed_struct")
            && !gen_tbl.source.contains("encode_batch_fixed_struct"),
        "pure table mode must NOT emit BatchStruct SIMD"
    );

    let rlib_dir = ensure_runtime_rlibs();
    let tmp = TempDir::new("batch_struct_uper");
    let lib_tbl = compile_generated_lib(
        &tmp.path,
        "bs_tbl",
        &gen_tbl.source,
        CodegenRule::Uper,
        &rlib_dir,
    );
    let lib_simd = compile_generated_lib(
        &tmp.path,
        "bs_simd",
        &gen_simd.source,
        CodegenRule::Uper,
        &rlib_dir,
    );
    let lib_unr = compile_generated_lib(
        &tmp.path,
        "bs_unr",
        &gen_unr.source,
        CodegenRule::Uper,
        &rlib_dir,
    );

    let driver = r#"
        use vasn_codec_uper::{
            BitReader, BitWriter, BumpArena, CodecError, OpenTypeLenPredictor, finish_uper_pdu,
        };

        fn main() {
            let mut pred = OpenTypeLenPredictor::new();
            let mut b_tbl = [0u8; 256];
            let mut b_simd = [0u8; 256];
            let mut b_unr = [0u8; 256];
            let mut a0_mem = [0u8; 4096];
            let mut a1_mem = [0u8; 4096];
            let mut a2_mem = [0u8; 4096];

            // 1. 24-bit stride MeasList across counts {0, 1, 7, 16, 32} and all 8 starting bit offsets 0..8
            for &count in &[0usize, 1, 7, 16, 32] {
                let mut v_tbl = Vec::with_capacity(count);
                let mut v_simd = Vec::with_capacity(count);
                let mut v_unr = Vec::with_capacity(count);
                for i in 0..count {
                    let pci = ((i * 73 + 11) % 1008) as u16;
                    let rsrp = ((i * 19 + 5) & 127) as u8;
                    let rsrq = ((i * 29 + 3) & 127) as u8;
                    v_tbl.push(bs_tbl::MeasEntry { pci, rsrp, rsrq });
                    v_simd.push(bs_simd::MeasEntry { pci, rsrp, rsrq });
                    v_unr.push(bs_unr::MeasEntry { pci, rsrp, rsrq });
                }

                for pad_bits in 0u32..8 {
                    let pad_val = if pad_bits == 0 { 0 } else { (1u64 << pad_bits) - 1 };

                    let w_tbl = {
                        let mut w = BitWriter::new(&mut b_tbl);
                        if pad_bits > 0 { w.write_bits(pad_val, pad_bits).unwrap(); }
                        bs_tbl::encode_meas_list(&v_tbl.as_slice(), &mut w, &mut pred).unwrap();
                        finish_uper_pdu(&mut w).unwrap()
                    };
                    let w_simd = {
                        let mut w = BitWriter::new(&mut b_simd);
                        if pad_bits > 0 { w.write_bits(pad_val, pad_bits).unwrap(); }
                        bs_simd::encode_meas_list(&v_simd.as_slice(), &mut w, &mut pred).unwrap();
                        finish_uper_pdu(&mut w).unwrap()
                    };
                    let w_unr = {
                        let mut w = BitWriter::new(&mut b_unr);
                        if pad_bits > 0 { w.write_bits(pad_val, pad_bits).unwrap(); }
                        bs_unr::encode_meas_list(&v_unr.as_slice(), &mut w, &mut pred).unwrap();
                        finish_uper_pdu(&mut w).unwrap()
                    };
                    assert_eq!(w_tbl, w_simd, "MeasList wire mismatch count={count} pad={pad_bits}");
                    assert_eq!(w_simd, w_unr, "MeasList unr mismatch count={count} pad={pad_bits}");

                    let mut a0 = BumpArena::new(&mut a0_mem);
                    let mut a1 = BumpArena::new(&mut a1_mem);
                    let mut a2 = BumpArena::new(&mut a2_mem);
                    let mut r0 = BitReader::new(w_tbl);
                    let mut r1 = BitReader::new(w_simd);
                    let mut r2 = BitReader::new(w_unr);
                    if pad_bits > 0 {
                        assert_eq!(r0.read_bits(pad_bits).unwrap(), pad_val);
                        assert_eq!(r1.read_bits(pad_bits).unwrap(), pad_val);
                        assert_eq!(r2.read_bits(pad_bits).unwrap(), pad_val);
                    }
                    assert_eq!(bs_tbl::decode_meas_list(&mut r0, &mut a0).unwrap(), v_tbl.as_slice());
                    assert_eq!(bs_simd::decode_meas_list(&mut r1, &mut a1).unwrap(), v_simd.as_slice());
                    assert_eq!(bs_unr::decode_meas_list(&mut r2, &mut a2).unwrap(), v_unr.as_slice());
                }
            }

            // 2. 12-bit stride ShortList (6-ISA batch_int fast path + Phase A NestedSeq Inner2!)
            //    across counts {0, 1, 7, 16, 32} and all 8 starting bit offsets 0..8
            let mk_tag_tbl = |i: usize| match i % 12 {
                0 => bs_tbl::ShortTag::T0,
                1 => bs_tbl::ShortTag::T1,
                2 => bs_tbl::ShortTag::T2,
                3 => bs_tbl::ShortTag::T3,
                4 => bs_tbl::ShortTag::T4,
                5 => bs_tbl::ShortTag::T5,
                6 => bs_tbl::ShortTag::T6,
                7 => bs_tbl::ShortTag::T7,
                8 => bs_tbl::ShortTag::T8,
                9 => bs_tbl::ShortTag::T9,
                10 => bs_tbl::ShortTag::T10,
                _ => bs_tbl::ShortTag::T11,
            };
            let mk_tag_simd = |i: usize| match i % 12 {
                0 => bs_simd::ShortTag::T0,
                1 => bs_simd::ShortTag::T1,
                2 => bs_simd::ShortTag::T2,
                3 => bs_simd::ShortTag::T3,
                4 => bs_simd::ShortTag::T4,
                5 => bs_simd::ShortTag::T5,
                6 => bs_simd::ShortTag::T6,
                7 => bs_simd::ShortTag::T7,
                8 => bs_simd::ShortTag::T8,
                9 => bs_simd::ShortTag::T9,
                10 => bs_simd::ShortTag::T10,
                _ => bs_simd::ShortTag::T11,
            };
            let mk_tag_unr = |i: usize| match i % 12 {
                0 => bs_unr::ShortTag::T0,
                1 => bs_unr::ShortTag::T1,
                2 => bs_unr::ShortTag::T2,
                3 => bs_unr::ShortTag::T3,
                4 => bs_unr::ShortTag::T4,
                5 => bs_unr::ShortTag::T5,
                6 => bs_unr::ShortTag::T6,
                7 => bs_unr::ShortTag::T7,
                8 => bs_unr::ShortTag::T8,
                9 => bs_unr::ShortTag::T9,
                10 => bs_unr::ShortTag::T10,
                _ => bs_unr::ShortTag::T11,
            };

            for &count in &[0usize, 1, 7, 16, 32] {
                let mut v_tbl = Vec::with_capacity(count);
                let mut v_simd = Vec::with_capacity(count);
                let mut v_unr = Vec::with_capacity(count);
                for i in 0..count {
                    let a = ((i * 5 + 1) % 6) as u8;
                    let b = ((i * 7 + 3) & 31) as u8;
                    v_tbl.push(bs_tbl::ShortEntry {
                        tag: mk_tag_tbl(i),
                        inner: bs_tbl::Inner2 { a, b },
                    });
                    v_simd.push(bs_simd::ShortEntry {
                        tag: mk_tag_simd(i),
                        inner: bs_simd::Inner2 { a, b },
                    });
                    v_unr.push(bs_unr::ShortEntry {
                        tag: mk_tag_unr(i),
                        inner: bs_unr::Inner2 { a, b },
                    });
                }

                for pad_bits in 0u32..8 {
                    let pad_val = if pad_bits == 0 { 0 } else { (1u64 << pad_bits) - 1 };

                    let w_tbl = {
                        let mut w = BitWriter::new(&mut b_tbl);
                        if pad_bits > 0 { w.write_bits(pad_val, pad_bits).unwrap(); }
                        bs_tbl::encode_short_list(&v_tbl.as_slice(), &mut w, &mut pred).unwrap();
                        finish_uper_pdu(&mut w).unwrap()
                    };
                    let w_simd = {
                        let mut w = BitWriter::new(&mut b_simd);
                        if pad_bits > 0 { w.write_bits(pad_val, pad_bits).unwrap(); }
                        bs_simd::encode_short_list(&v_simd.as_slice(), &mut w, &mut pred).unwrap();
                        finish_uper_pdu(&mut w).unwrap()
                    };
                    let w_unr = {
                        let mut w = BitWriter::new(&mut b_unr);
                        if pad_bits > 0 { w.write_bits(pad_val, pad_bits).unwrap(); }
                        bs_unr::encode_short_list(&v_unr.as_slice(), &mut w, &mut pred).unwrap();
                        finish_uper_pdu(&mut w).unwrap()
                    };
                    assert_eq!(w_tbl, w_simd, "ShortList wire mismatch count={count} pad={pad_bits}");
                    assert_eq!(w_simd, w_unr, "ShortList unr mismatch count={count} pad={pad_bits}");

                    let mut a0 = BumpArena::new(&mut a0_mem);
                    let mut a1 = BumpArena::new(&mut a1_mem);
                    let mut a2 = BumpArena::new(&mut a2_mem);
                    let mut r0 = BitReader::new(w_tbl);
                    let mut r1 = BitReader::new(w_simd);
                    let mut r2 = BitReader::new(w_unr);
                    if pad_bits > 0 {
                        assert_eq!(r0.read_bits(pad_bits).unwrap(), pad_val);
                        assert_eq!(r1.read_bits(pad_bits).unwrap(), pad_val);
                        assert_eq!(r2.read_bits(pad_bits).unwrap(), pad_val);
                    }
                    assert_eq!(bs_tbl::decode_short_list(&mut r0, &mut a0).unwrap(), v_tbl.as_slice());
                    assert_eq!(bs_simd::decode_short_list(&mut r1, &mut a1).unwrap(), v_simd.as_slice());
                    assert_eq!(bs_unr::decode_short_list(&mut r2, &mut a2).unwrap(), v_unr.as_slice());
                }
            }

            // 3. Out-of-range element error rejection across Table / SIMD-auto / Unrolled!
            // 3a. MeasList encode with pci = 1008 (> 1007) -> InvalidConstraint
            {
                let bad_tbl = &[bs_tbl::MeasEntry { pci: 1008, rsrp: 1, rsrq: 2 }][..];
                let bad_simd = &[bs_simd::MeasEntry { pci: 1008, rsrp: 1, rsrq: 2 }][..];
                let bad_unr = &[bs_unr::MeasEntry { pci: 1008, rsrp: 1, rsrq: 2 }][..];
                assert_eq!(
                    bs_tbl::encode_meas_list(&bad_tbl, &mut BitWriter::new(&mut b_tbl), &mut pred),
                    Err(CodecError::InvalidConstraint)
                );
                assert_eq!(
                    bs_simd::encode_meas_list(&bad_simd, &mut BitWriter::new(&mut b_simd), &mut pred),
                    Err(CodecError::InvalidConstraint)
                );
                assert_eq!(
                    bs_unr::encode_meas_list(&bad_unr, &mut BitWriter::new(&mut b_unr), &mut pred),
                    Err(CodecError::InvalidConstraint)
                );
            }

            // 3b. MeasList decode with count=2, elem[1].pci = 1023 (> 1007) -> InvalidConstraint
            {
                let mut w = BitWriter::new(&mut b_tbl);
                w.write_bits(2, 6).unwrap(); // SIZE(0..32) -> 6 bits, len=2
                w.write_bits(0, 24).unwrap(); // elem[0]: valid (0, 0, 0)
                w.write_bits(1023, 10).unwrap(); // elem[1].pci = 1023 -> INVALID!
                w.write_bits(0, 14).unwrap();
                let wire = finish_uper_pdu(&mut w).unwrap();

                let mut a0 = BumpArena::new(&mut a0_mem);
                let mut a1 = BumpArena::new(&mut a1_mem);
                let mut a2 = BumpArena::new(&mut a2_mem);
                assert_eq!(
                    bs_tbl::decode_meas_list(&mut BitReader::new(wire), &mut a0),
                    Err(CodecError::InvalidConstraint)
                );
                assert_eq!(
                    bs_simd::decode_meas_list(&mut BitReader::new(wire), &mut a1),
                    Err(CodecError::InvalidConstraint)
                );
                assert_eq!(
                    bs_unr::decode_meas_list(&mut BitReader::new(wire), &mut a2),
                    Err(CodecError::InvalidConstraint)
                );
            }

            // 3c. ShortList decode with count=3, elem[2].tag = 15 (>= 12 variants) -> InvalidEnumIndex
            {
                let mut w = BitWriter::new(&mut b_tbl);
                w.write_bits(3, 6).unwrap(); // SIZE(0..32) -> 6 bits, len=3
                w.write_bits(0, 12).unwrap(); // elem[0]: valid
                w.write_bits(0, 12).unwrap(); // elem[1]: valid
                w.write_bits(15, 4).unwrap(); // elem[2].tag = 15 -> INVALID!
                w.write_bits(0, 8).unwrap();
                let wire = finish_uper_pdu(&mut w).unwrap();

                let mut a0 = BumpArena::new(&mut a0_mem);
                let mut a1 = BumpArena::new(&mut a1_mem);
                let mut a2 = BumpArena::new(&mut a2_mem);
                assert_eq!(
                    bs_tbl::decode_short_list(&mut BitReader::new(wire), &mut a0),
                    Err(CodecError::InvalidEnumIndex)
                );
                assert_eq!(
                    bs_simd::decode_short_list(&mut BitReader::new(wire), &mut a1),
                    Err(CodecError::InvalidEnumIndex)
                );
                assert_eq!(
                    bs_unr::decode_short_list(&mut BitReader::new(wire), &mut a2),
                    Err(CodecError::InvalidEnumIndex)
                );
            }

            // 3d. ShortList decode with count=3, elem[1].inner.a = 7 (>= 6) -> InvalidConstraint
            {
                let mut w = BitWriter::new(&mut b_tbl);
                w.write_bits(3, 6).unwrap(); // len=3
                w.write_bits(0, 12).unwrap(); // elem[0]: valid
                w.write_bits(0, 4).unwrap(); // elem[1].tag = 0 (valid)
                w.write_bits(7, 3).unwrap(); // elem[1].inner.a = 7 -> INVALID!
                w.write_bits(0, 5).unwrap();
                w.write_bits(0, 12).unwrap(); // elem[2]: valid
                let wire = finish_uper_pdu(&mut w).unwrap();

                let mut a0 = BumpArena::new(&mut a0_mem);
                let mut a1 = BumpArena::new(&mut a1_mem);
                let mut a2 = BumpArena::new(&mut a2_mem);
                assert_eq!(
                    bs_tbl::decode_short_list(&mut BitReader::new(wire), &mut a0),
                    Err(CodecError::InvalidConstraint)
                );
                assert_eq!(
                    bs_simd::decode_short_list(&mut BitReader::new(wire), &mut a1),
                    Err(CodecError::InvalidConstraint)
                );
                assert_eq!(
                    bs_unr::decode_short_list(&mut BitReader::new(wire), &mut a2),
                    Err(CodecError::InvalidConstraint)
                );
            }
        }
    "#;

    compile_and_run_driver(
        &tmp.path,
        "run_batch_struct",
        driver,
        CodegenRule::Uper,
        &rlib_dir,
        &[
            ("bs_tbl", lib_tbl.as_path()),
            ("bs_simd", lib_simd.as_path()),
            ("bs_unr", lib_unr.as_path()),
        ],
    );
}

#[test]
fn e2e_sparse_preamble_and_fixed_window_composition_aper_and_uper() {
    let rlib_dir = ensure_runtime_rlibs();
    let tmp = TempDir::new("sparse_preamble");

    // -------------------------------------------------------------------------
    // Schema 1: `HybridSparseConfig` (root_cnt = 21 <= 24, extensible)
    //   3 mandatory fixed scalars (FixedBitWindow #1)
    // + 16 contiguous OPTIONAL fields (SparsePreamble via leading_zeros())
    // + 2 mandatory fixed scalars (FixedBitWindow #2)
    // + `...` extensible!
    // -------------------------------------------------------------------------
    let hybrid_asn = r#"
        Sparse-Hybrid-Test DEFINITIONS AUTOMATIC TAGS ::= BEGIN
        HybridSparseConfig ::= SEQUENCE {
            m0  BOOLEAN,
            m1  INTEGER (0..15),
            m2  INTEGER (0..7),
            o0  INTEGER (0..255) OPTIONAL,
            o1  BOOLEAN OPTIONAL,
            o2  OCTET STRING (SIZE(1..4)) OPTIONAL,
            o3  INTEGER (0..63) OPTIONAL,
            o4  NULL OPTIONAL,
            o5  INTEGER (0..255) OPTIONAL,
            o6  BOOLEAN OPTIONAL,
            o7  INTEGER (0..15) OPTIONAL,
            o8  OCTET STRING (SIZE(1..4)) OPTIONAL,
            o9  INTEGER (0..255) OPTIONAL,
            o10 BOOLEAN OPTIONAL,
            o11 INTEGER (0..31) OPTIONAL,
            o12 INTEGER (0..255) OPTIONAL,
            o13 BOOLEAN OPTIONAL,
            o14 OCTET STRING (SIZE(1..4)) OPTIONAL,
            o15 INTEGER (0..255) OPTIONAL,
            t0  BOOLEAN,
            t1  INTEGER (0..31),
            ...
        }
        END
    "#;
    let hybrid_schema = compile_sources(&[("sparse_hybrid.asn", hybrid_asn)], &CompilerConfig::default())
        .expect("compile HybridSparseConfig");
    let hview = hybrid_schema.tables.as_view();
    let htid = find_tid_by_name(&hview, "HybridSparseConfig");

    for rule in [CodegenRule::Uper, CodegenRule::Aper] {
        let prefix = rule.as_str();
        let simd_cfg = CodegenConfig {
            rule,
            roots: vec!["HybridSparseConfig".to_owned()],
            profile: HotProfile::default(), // simd_auto_unroll = true, hot_types = []
            no_std_header: true,
        };
        let plan = plan_codegen(&hview, &simd_cfg).expect("plan HybridSparseConfig");
        assert_eq!(plan.tier_of(htid), UnrollTier::Unrolled);
        assert!(plan.is_simd_unrolled(htid) && !plan.is_hot(htid));
        assert_eq!(
            plan.fused_runs_of(htid).len(),
            2,
            "HybridSparseConfig ({rule:?}) must fuse both mandatory scalar runs"
        );
        let sruns = plan.sparse_preamble_runs_of(htid);
        assert_eq!(sruns.len(), 1);
        assert_eq!(sruns[0].member_start, 3);
        assert_eq!(sruns[0].member_count, 16);
        assert_eq!(sruns[0].opt_bit_start, 0);

        let gen_simd = generate_rust(&hview, &simd_cfg).expect("generate HybridSparseConfig simd");
        let himpl = extract_impl_block(&gen_simd.source, "HybridSparseConfig");
        assert!(
            himpl.contains("vasn_simd::ops::bit_window::extract_field")
                && himpl.contains("vasn_simd::ops::bit_window::pack_field")
                && himpl.contains("__rem.leading_zeros()"),
            "HybridSparseConfig ({rule:?}) must compose FixedBitWindow + SparsePreamble:\n{himpl}"
        );

        let tbl_cfg = CodegenConfig {
            rule,
            roots: vec!["HybridSparseConfig".to_owned()],
            profile: HotProfile::pure_table(),
            no_std_header: true,
        };
        let unr_cfg = CodegenConfig {
            rule,
            roots: vec!["HybridSparseConfig".to_owned()],
            profile: HotProfile::unroll_all(),
            no_std_header: true,
        };
        let gen_tbl = generate_rust(&hview, &tbl_cfg).expect("generate table");
        let gen_unr = generate_rust(&hview, &unr_cfg).expect("generate unrolled");
        assert!(!gen_tbl.source.contains("__rem.leading_zeros()"));

        let c_tbl = format!("sp_hyb_tbl_{prefix}");
        let c_simd = format!("sp_hyb_simd_{prefix}");
        let c_unr = format!("sp_hyb_unr_{prefix}");
        let lib_tbl = compile_generated_lib(&tmp.path, &c_tbl, &gen_tbl.source, rule, &rlib_dir);
        let lib_simd =
            compile_generated_lib(&tmp.path, &c_simd, &gen_simd.source, rule, &rlib_dir);
        let lib_unr = compile_generated_lib(&tmp.path, &c_unr, &gen_unr.source, rule, &rlib_dir);

        let codec_crate = match rule {
            CodegenRule::Aper => "vasn_codec_aper",
            CodegenRule::Uper => "vasn_codec_uper",
        };
        let driver = format!(
            r#"
            use {codec_crate}::{{AsnOpt, BumpArena, OpenTypeLenPredictor}};

            macro_rules! make_cfg {{
                ($m:ident, $opt:ident, $some:expr, $none:expr, $mode:expr) => {{{{
                    match $mode {{
                        // 0 = all-None
                        0 => $m::HybridSparseConfig {{
                            m0: true, m1: 9, m2: 5,
                            o0: $none, o1: $none, o2: $none, o3: $none,
                            o4: $none, o5: $none, o6: $none, o7: $none,
                            o8: $none, o9: $none, o10: $none, o11: $none,
                            o12: $none, o13: $none, o14: $none, o15: $none,
                            t0: false, t1: 27,
                        }},
                        // 1 = sparse (3 fields: o0, o8, o15)
                        1 => $m::HybridSparseConfig {{
                            m0: false, m1: 15, m2: 0,
                            o0: $some(42), o1: $none, o2: $none, o3: $none,
                            o4: $none, o5: $none, o6: $none, o7: $none,
                            o8: $some(&[0xCA, 0xFE][..]), o9: $none, o10: $none, o11: $none,
                            o12: $none, o13: $none, o14: $none, o15: $some(199),
                            t0: true, t1: 31,
                        }},
                        // 2 = dense (all 16 fields set, including NULL o4!)
                        _ => $m::HybridSparseConfig {{
                            m0: true, m1: 3, m2: 7,
                            o0: $some(1), o1: $some(true), o2: $some(&[0x11][..]), o3: $some(63),
                            o4: $some(()), o5: $some(55), o6: $some(false), o7: $some(14),
                            o8: $some(&[0x22, 0x33][..]), o9: $some(99), o10: $some(true), o11: $some(17),
                            o12: $some(200), o13: $some(false), o14: $some(&[0x44, 0x55, 0x66][..]), o15: $some(255),
                            t0: true, t1: 12,
                        }},
                    }}
                }}}};
            }}

            fn main() {{
                let mut pred = OpenTypeLenPredictor::new();
                let mut b0 = [0u8; 128];
                let mut b1 = [0u8; 128];
                let mut b2 = [0u8; 128];
                let mut a0_mem = [0u8; 2048];
                let mut a1_mem = [0u8; 2048];
                let mut a2_mem = [0u8; 2048];

                for mode in 0..3 {{
                    let v0 = make_cfg!({c_tbl}, AsnOpt, AsnOpt::some, AsnOpt::none(), mode);
                    let v1 = make_cfg!({c_simd}, Option, Some, None, mode);
                    let v2 = make_cfg!({c_unr}, Option, Some, None, mode);

                    let w0 = v0.encode_pdu(&mut b0, &mut pred).unwrap();
                    let w1 = v1.encode_pdu(&mut b1, &mut pred).unwrap();
                    let w2 = v2.encode_pdu(&mut b2, &mut pred).unwrap();
                    assert_eq!(w0, w1, "Table vs SIMD mismatch mode={{mode}}");
                    assert_eq!(w1, w2, "SIMD vs Unrolled mismatch mode={{mode}}");

                    let mut a0 = BumpArena::new(&mut a0_mem);
                    let mut a1 = BumpArena::new(&mut a1_mem);
                    let mut a2 = BumpArena::new(&mut a2_mem);
                    assert_eq!({c_tbl}::HybridSparseConfig::decode_pdu(w0, &mut a0).unwrap(), v0);
                    assert_eq!({c_simd}::HybridSparseConfig::decode_pdu(w1, &mut a1).unwrap(), v1);
                    assert_eq!({c_unr}::HybridSparseConfig::decode_pdu(w2, &mut a2).unwrap(), v2);
                }}
            }}
            "#
        );
        compile_and_run_driver(
            &tmp.path,
            &format!("run_sp_hyb_{prefix}"),
            &driver,
            rule,
            &rlib_dir,
            &[
                (c_tbl.as_str(), lib_tbl.as_path()),
                (c_simd.as_str(), lib_simd.as_path()),
                (c_unr.as_str(), lib_unr.as_path()),
            ],
        );
    }

    // -------------------------------------------------------------------------
    // Schema 2: `WideSparseConfig` (72 contiguous OPTIONAL fields, UPER)
    //   - Cold (no `hot`): filtered out by `root_cnt <= 24` cold gain gate -> stays `Table`!
    //   - `hot = WideSparseConfig`: emits `vasn_simd::ops::preamble::extract_set_indices`
    //     on BOTH decode & encode and round-trips bit-identically against `Table` baseline!
    // -------------------------------------------------------------------------
    let mut wide_asn = String::from(
        "Wide-Sparse-Test DEFINITIONS AUTOMATIC TAGS ::= BEGIN\nWideSparseConfig ::= SEQUENCE {\n",
    );
    for idx in 0..72 {
        let comma = if idx + 1 < 72 { "," } else { "" };
        wide_asn.push_str(&format!("    f{idx} INTEGER (0..255) OPTIONAL{comma}\n"));
    }
    wide_asn.push_str("}\nEND\n");

    let wide_schema = compile_sources(&[("wide_sparse.asn", &wide_asn)], &CompilerConfig::default())
        .expect("compile WideSparseConfig");
    let wview = wide_schema.tables.as_view();
    let wtid = find_tid_by_name(&wview, "WideSparseConfig");

    // 2a. Cold default: filtered by `root_cnt <= 24` -> stays Table, no sparse_preambles.
    let cold_cfg = CodegenConfig {
        rule: CodegenRule::Uper,
        roots: vec!["WideSparseConfig".to_owned()],
        profile: HotProfile::default(),
        no_std_header: true,
    };
    let cold_plan = plan_codegen(&wview, &cold_cfg).expect("plan wide cold");
    assert_eq!(cold_plan.tier_of(wtid), UnrollTier::Table);
    assert!(cold_plan.sparse_preamble_runs_of(wtid).is_empty());
    assert!(
        cold_plan.simd_matches().iter().any(|m| {
            m.anchor == wtid
                && !m.passes_cold_gain_gate
                && matches!(m.kind, SimdPatternKind::SparsePreamble { opt_count: 72, .. })
        }),
        "cold_plan.simd_matches() must report gate-blocked SparsePreamble candidate on WideSparseConfig"
    );
    let gen_wide_tbl = generate_rust(&wview, &cold_cfg).expect("generate wide table");
    assert!(!gen_wide_tbl.source.contains("extract_set_indices"));

    // 2b. HOT: activates `extract_set_indices` on both decode and encode!
    let hot_cfg = CodegenConfig {
        rule: CodegenRule::Uper,
        roots: vec!["WideSparseConfig".to_owned()],
        profile: HotProfile {
            hot_types: vec!["WideSparseConfig".to_owned()],
            ..HotProfile::default()
        },
        no_std_header: true,
    };
    let hot_plan = plan_codegen(&wview, &hot_cfg).expect("plan wide hot");
    assert_eq!(hot_plan.tier_of(wtid), UnrollTier::Unrolled);
    assert!(hot_plan.is_hot(wtid) && hot_plan.is_simd_unrolled(wtid));
    assert_eq!(hot_plan.sparse_preamble_runs_of(wtid).len(), 1);
    assert_eq!(hot_plan.sparse_preamble_runs_of(wtid)[0].member_count, 72);

    let gen_wide_hot = generate_rust(&wview, &hot_cfg).expect("generate wide hot");
    let wimpl = extract_impl_block(&gen_wide_hot.source, "WideSparseConfig");
    assert_eq!(
        wimpl
            .matches("vasn_simd::ops::preamble::extract_set_indices")
            .count(),
        2,
        "WideSparseConfig must emit extract_set_indices on BOTH decode and encode:\n{wimpl}"
    );

    let lib_wtbl = compile_generated_lib(
        &tmp.path,
        "wide_sp_tbl",
        &gen_wide_tbl.source,
        CodegenRule::Uper,
        &rlib_dir,
    );
    let lib_whot = compile_generated_lib(
        &tmp.path,
        "wide_sp_hot",
        &gen_wide_hot.source,
        CodegenRule::Uper,
        &rlib_dir,
    );

    let mut init_none_tbl = String::new();
    let mut init_none_hot = String::new();
    let mut init_all_tbl = String::new();
    let mut init_all_hot = String::new();
    for idx in 0..72 {
        let v = ((idx * 3 + 7) & 0xFF) as u8;
        init_none_tbl.push_str(&format!("f{idx}: AsnOpt::none(), "));
        init_none_hot.push_str(&format!("f{idx}: None, "));
        init_all_tbl.push_str(&format!("f{idx}: AsnOpt::some({v}), "));
        init_all_hot.push_str(&format!("f{idx}: Some({v}), "));
    }

    let wide_driver = format!(
        r#"
        use vasn_codec_uper::{{AsnOpt, BumpArena, OpenTypeLenPredictor}};

        fn main() {{
            let mut pred = OpenTypeLenPredictor::new();
            let mut b0 = [0u8; 256];
            let mut b1 = [0u8; 256];
            let mut a0_mem = [0u8; 4096];
            let mut a1_mem = [0u8; 4096];

            // 1. All-None
            let empty_tbl = wide_sp_tbl::WideSparseConfig {{ {init_none_tbl} }};
            let empty_hot = wide_sp_hot::WideSparseConfig {{ {init_none_hot} }};

            // 2. Sparse (bits 0, 35, 71)
            let mut sparse_tbl = empty_tbl.clone();
            sparse_tbl.f0 = AsnOpt::some(11);
            sparse_tbl.f35 = AsnOpt::some(123);
            sparse_tbl.f71 = AsnOpt::some(250);
            let mut sparse_hot = empty_hot.clone();
            sparse_hot.f0 = Some(11);
            sparse_hot.f35 = Some(123);
            sparse_hot.f71 = Some(250);

            // 3. Dense (all 72 set)
            let dense_tbl = wide_sp_tbl::WideSparseConfig {{ {init_all_tbl} }};
            let dense_hot = wide_sp_hot::WideSparseConfig {{ {init_all_hot} }};

            for (label, v0, v1) in [
                ("empty", &empty_tbl, &empty_hot),
                ("sparse", &sparse_tbl, &sparse_hot),
                ("dense", &dense_tbl, &dense_hot),
            ] {{
                let w0 = v0.encode_pdu(&mut b0, &mut pred).unwrap();
                let w1 = v1.encode_pdu(&mut b1, &mut pred).unwrap();
                assert_eq!(w0, w1, "WideSparseConfig wire mismatch for {{label}}");

                let mut a0 = BumpArena::new(&mut a0_mem);
                let mut a1 = BumpArena::new(&mut a1_mem);
                assert_eq!(&wide_sp_tbl::WideSparseConfig::decode_pdu(w0, &mut a0).unwrap(), v0);
                assert_eq!(&wide_sp_hot::WideSparseConfig::decode_pdu(w1, &mut a1).unwrap(), v1);
            }}
        }}
        "#
    );

    compile_and_run_driver(
        &tmp.path,
        "run_wide_sparse",
        &wide_driver,
        CodegenRule::Uper,
        &rlib_dir,
        &[
            ("wide_sp_tbl", lib_wtbl.as_path()),
            ("wide_sp_hot", lib_whot.as_path()),
        ],
    );
}

#[test]
fn e2e_stage1b_zero_reloc_custom_dispatch_open_type_slice_and_ir_pruning() {
    let asn = r#"
        Stage1bTest DEFINITIONS AUTOMATIC TAGS ::= BEGIN
            RAW-OPEN ::= CLASS {
                &id INTEGER UNIQUE,
                &Val
            }

            SharedChoice ::= CHOICE {
                a INTEGER (0..15),
                b BOOLEAN
            }

            KnownExtEnum ::= ENUMERATED { k0, k1, ..., k2 }

            ChildWithOpen ::= SEQUENCE {
                rawPayload RAW-OPEN.&Val,
                ch SharedChoice,
                ke KnownExtEnum,
                tag INTEGER (0..255)
            }

            RootMsg ::= SEQUENCE {
                first ChildWithOpen,
                second ChildWithOpen OPTIONAL,
                ch2 SharedChoice,
                ke2 KnownExtEnum,
                extraRaw RAW-OPEN.&Val OPTIONAL
            }
        END
    "#;

    let schema = compile_sources(&[("stage1b.asn", asn)], &CompilerConfig::default())
        .expect("compile Stage1bTest");
    let rlib_dir = ensure_runtime_rlibs();
    let tmp = TempDir::new("stage1b");

    for (rule, suffix) in [(CodegenRule::Aper, "aper"), (CodegenRule::Uper, "uper")] {
        let tbl_cfg = CodegenConfig {
            rule,
            roots: vec!["RootMsg".to_owned()],
            profile: HotProfile::pure_table(),
            no_std_header: true,
        };
        let unr_cfg = CodegenConfig {
            rule,
            roots: vec!["RootMsg".to_owned()],
            profile: HotProfile::unroll_all(),
            no_std_header: true,
        };
        let tbl_gen = generate_rust(&schema.tables.as_view(), &tbl_cfg).expect("gen table");
        let unr_gen = generate_rust(&schema.tables.as_view(), &unr_cfg).expect("gen unrolled");

        // 1. Zero dead IR tables in both Table and Unrolled modes.
        for src in [&tbl_gen.source, &unr_gen.source] {
            assert!(!src.contains("IR_MEMBERS"));
            assert!(!src.contains("IR_ENUM_VALUES"));
            assert!(!src.contains("IR_EXT_GROUPS"));
            assert!(!src.contains("IR_ROOT_TYPES"));
            assert!(!src.contains("IR_IOC_SETS"));
            assert!(!src.contains("CUSTOM_CODECS"));
        }

        // 2. Unrolled mode emits zero IR_*_TYPES and zero TABLE_SCHEMA.
        assert!(!unr_gen.source.contains("IR_APER_TYPES"));
        assert!(!unr_gen.source.contains("IR_UPER_TYPES"));
        assert!(!unr_gen.source.contains("TABLE_SCHEMA"));

        // 3. Unkeyed raw OpenType uses `OpenTypeSlice`, `SharedChoice` uses Stage 3B `Choice`!
        assert!(
            tbl_gen.source.contains("FieldStorageKind::OpenTypeSlice")
                && tbl_gen.source.contains("FieldStorageKind::Choice"),
            "{suffix}: expected OpenTypeSlice and Choice in:\n{}",
            tbl_gen.source
        );

        // 4. `KnownExtEnum` is referenced twice (in `ChildWithOpen` and `RootMsg`),
        //    and MUST deduplicate to exactly 1 `CustomCodecMeta` entry!
        let meta_decl = if rule == CodegenRule::Aper {
            "static APER_CUSTOM_META: [CustomCodecMeta; 1]"
        } else {
            "static UPER_CUSTOM_META: [CustomCodecMeta; 1]"
        };
        assert!(
            tbl_gen.source.contains(meta_decl),
            "{suffix}: expected deduplicated `{meta_decl}` in:\n{}",
            tbl_gen.source
        );

        // 5. Non-root Tier 0 struct (`ChildWithOpen`) uses `#[inline]` forwarding wrappers,
        //    while root Tier 0 struct (`RootMsg`) retains `#[inline(never)]`.
        let child_impl = tbl_gen
            .source
            .find("impl<'a> ChildWithOpen<'a> {")
            .expect("ChildWithOpen impl");
        let child_slice = &tbl_gen.source[child_impl..child_impl + 220];
        assert!(
            child_slice.contains("#[inline]\n    pub fn decode"),
            "{suffix}: non-root Table struct must use #[inline] on decode:\n{child_slice}"
        );
        let root_impl = tbl_gen
            .source
            .find("impl<'a> RootMsg<'a> {")
            .expect("RootMsg impl");
        let root_slice = &tbl_gen.source[root_impl..root_impl + 220];
        assert!(
            root_slice.contains("#[inline(never)]\n    pub fn decode"),
            "{suffix}: root Table struct must keep #[inline(never)] on decode:\n{root_slice}"
        );

        let tbl_crate = format!("s1b_{suffix}_tbl");
        let unr_crate = format!("s1b_{suffix}_unr");
        let lib_tbl = compile_generated_lib(&tmp.path, &tbl_crate, &tbl_gen.source, rule, &rlib_dir);
        let lib_unr = compile_generated_lib(&tmp.path, &unr_crate, &unr_gen.source, rule, &rlib_dir);

        let codec_crate = match rule {
            CodegenRule::Aper => "vasn_codec_aper",
            CodegenRule::Uper => "vasn_codec_uper",
        };
        let driver = format!(
            r#"
            use {codec_crate}::{{AsnOpt, BumpArena, OpenTypeLenPredictor}};

            fn main() {{
                let mut pred = OpenTypeLenPredictor::new();
                let mut b0 = [0u8; 256];
                let mut b1 = [0u8; 256];
                let mut a0_mem = [0u8; 4096];
                let mut a1_mem = [0u8; 4096];

                let v0 = {tbl_crate}::RootMsg {{
                    first: {tbl_crate}::ChildWithOpen {{
                        raw_payload: &[0xDE, 0xAD, 0xBE, 0xEF],
                        ch: {tbl_crate}::SharedChoice::A(9),
                        ke: {tbl_crate}::KnownExtEnum::K2,
                        tag: 42,
                    }},
                    second: AsnOpt::some({tbl_crate}::ChildWithOpen {{
                        raw_payload: &[0x01],
                        ch: {tbl_crate}::SharedChoice::B(true),
                        ke: {tbl_crate}::KnownExtEnum::K0,
                        tag: 255,
                    }}),
                    ch2: {tbl_crate}::SharedChoice::B(false),
                    ke2: {tbl_crate}::KnownExtEnum::UnknownExt(5),
                    extra_raw: AsnOpt::some(&[0xCA, 0xFE]),
                }};
                let v1 = {unr_crate}::RootMsg {{
                    first: {unr_crate}::ChildWithOpen {{
                        raw_payload: &[0xDE, 0xAD, 0xBE, 0xEF],
                        ch: {unr_crate}::SharedChoice::A(9),
                        ke: {unr_crate}::KnownExtEnum::K2,
                        tag: 42,
                    }},
                    second: Some({unr_crate}::ChildWithOpen {{
                        raw_payload: &[0x01],
                        ch: {unr_crate}::SharedChoice::B(true),
                        ke: {unr_crate}::KnownExtEnum::K0,
                        tag: 255,
                    }}),
                    ch2: {unr_crate}::SharedChoice::B(false),
                    ke2: {unr_crate}::KnownExtEnum::UnknownExt(5),
                    extra_raw: Some(&[0xCA, 0xFE]),
                }};

                let w0 = v0.encode_pdu(&mut b0, &mut pred).unwrap();
                let w1 = v1.encode_pdu(&mut b1, &mut pred).unwrap();
                assert_eq!(w0, w1, "{suffix}: Table vs Unrolled wire mismatch");

                let mut a0 = BumpArena::new(&mut a0_mem);
                let mut a1 = BumpArena::new(&mut a1_mem);
                assert_eq!({tbl_crate}::RootMsg::decode_pdu(w0, &mut a0).unwrap(), v0);
                assert_eq!({unr_crate}::RootMsg::decode_pdu(w1, &mut a1).unwrap(), v1);
            }}
            "#
        );

        compile_and_run_driver(
            &tmp.path,
            &format!("run_s1b_{suffix}"),
            &driver,
            rule,
            &rlib_dir,
            &[
                (&tbl_crate, lib_tbl.as_path()),
                (&unr_crate, lib_unr.as_path()),
            ],
        );
    }
}

#[test]
fn e2e_stage3a_fast_table_vm_all_micro_ops_aper_and_uper() {
    let asn = r#"
        Stage3aVmTest DEFINITIONS AUTOMATIC TAGS ::= BEGIN
            ModeEnum ::= ENUMERATED { alpha, beta, gamma }

            ItemRec ::= SEQUENCE {
                flag BOOLEAN,
                negSmall INTEGER (-10..15),
                mode ModeEnum,
                bits5 BIT STRING (SIZE(5))
            }

            VmPdu ::= SEQUENCE {
                -- Consecutive mandatory unaligned scalars -> BitWindowRun (1 + 5 + 2 + 5 = 13b)
                b0 BOOLEAN,
                iRange INTEGER (-3..9),
                eMode ModeEnum,
                fBits BIT STRING (SIZE(5)),
                -- Inline fixed OCTET STRINGs (<= 2B unaligned & >= 3B aligned in APER)
                tac OCTET STRING (SIZE(2)),
                plmn OCTET STRING (SIZE(3)),
                -- Optional standalone Fast* inline primitives
                optFastU16 INTEGER (10..500) OPTIONAL,
                optFastI16 INTEGER (-200..200) OPTIONAL,
                optFastEnum ModeEnum OPTIONAL,
                optFastBits20 BIT STRING (SIZE(20)) OPTIONAL,
                -- SeqOfTableStruct (zero custom thunk!)
                items SEQUENCE (SIZE(0..8)) OF ItemRec,
                -- UPER BatchConstrainedInt (u8, u16, i8, i16; APER uses Custom cleanly)
                batchU8 SEQUENCE (SIZE(0..16)) OF INTEGER (0..12),
                batchU16 SEQUENCE (SIZE(0..16)) OF INTEGER (100..1123),
                batchI8 SEQUENCE (SIZE(0..16)) OF INTEGER (-20..20),
                batchI16 SEQUENCE (SIZE(0..16)) OF INTEGER (-500..500)
            }
        END
    "#;

    let schema = compile_sources(&[("stage3a.asn", asn)], &CompilerConfig::default())
        .expect("compile Stage3aVmTest");
    let rlib_dir = ensure_runtime_rlibs();
    let tmp = TempDir::new("stage3a_vm");

    for (rule, suffix) in [(CodegenRule::Aper, "aper"), (CodegenRule::Uper, "uper")] {
        let tbl_cfg = CodegenConfig {
            rule,
            roots: vec!["VmPdu".to_owned()],
            profile: HotProfile::pure_table(),
            no_std_header: true,
        };
        let unr_cfg = CodegenConfig {
            rule,
            roots: vec!["VmPdu".to_owned()],
            profile: HotProfile::unroll_all(),
            no_std_header: true,
        };
        let tbl_gen = generate_rust(&schema.tables.as_view(), &tbl_cfg).expect("gen table");
        let unr_gen = generate_rust(&schema.tables.as_view(), &unr_cfg).expect("gen unrolled");

        // Verify Stage 3A trusted entrypoints + compile-time layout assertions + micro-ops.
        assert!(
            tbl_gen.source.contains("decode_struct_trusted")
                && tbl_gen.source.contains("encode_struct_trusted")
                && tbl_gen.source.contains("const _: () = {"),
            "{suffix}: expected trusted entrypoints and const layout assertions"
        );
        assert!(
            tbl_gen.source.contains("FieldStorageKind::BitWindowRun")
                && tbl_gen.source.contains("BitWindowSlotFlags::CHECK_RANGE")
                && tbl_gen.source.contains("FieldStorageKind::InlineBytes")
                && tbl_gen.source.contains("FieldStorageKind::FastConstrainedU16")
                && tbl_gen.source.contains("FieldStorageKind::FastConstrainedI16")
                && tbl_gen.source.contains("FieldStorageKind::FastRootEnumU32")
                && tbl_gen.source.contains("FieldStorageKind::FastFixedBitsU32")
                && tbl_gen.source.contains("FieldStorageKind::SeqOfTableStruct"),
            "{suffix}: missing expected Stage 3A VM opcodes in:\n{}",
            tbl_gen.source
        );
        if rule == CodegenRule::Uper {
            assert!(
                tbl_gen.source.contains("FieldStorageKind::BatchConstrainedInt")
                    && tbl_gen.source.contains("UPER_BATCH_INTS")
                    && !tbl_gen.source.contains("UPER_CUSTOM_META")
                    && !tbl_gen.source.contains("IR_UPER_TYPES"),
                "uper: entire VmPdu must execute with ZERO Custom thunks and ZERO IR_UPER_TYPES!"
            );
        }

        let tbl_crate = format!("s3a_{suffix}_tbl");
        let unr_crate = format!("s3a_{suffix}_unr");
        let lib_tbl = compile_generated_lib(&tmp.path, &tbl_crate, &tbl_gen.source, rule, &rlib_dir);
        let lib_unr = compile_generated_lib(&tmp.path, &unr_crate, &unr_gen.source, rule, &rlib_dir);

        let codec_crate = match rule {
            CodegenRule::Aper => "vasn_codec_aper",
            CodegenRule::Uper => "vasn_codec_uper",
        };
        let driver = format!(
            r#"
            use {codec_crate}::{{AsnOpt, BumpArena, CodecError, OpenTypeLenPredictor}};

            fn main() {{
                let mut pred = OpenTypeLenPredictor::new();
                let mut b0 = [0u8; 512];
                let mut b1 = [0u8; 512];
                let mut a0_mem = [0u8; 8192];
                let mut a1_mem = [0u8; 8192];

                let items_tbl = [
                    {tbl_crate}::ItemRec {{
                        flag: true,
                        neg_small: -10,
                        mode: {tbl_crate}::ModeEnum::Alpha,
                        bits5: 0b10101,
                    }},
                    {tbl_crate}::ItemRec {{
                        flag: false,
                        neg_small: 15,
                        mode: {tbl_crate}::ModeEnum::Gamma,
                        bits5: 0b01110,
                    }},
                ];
                let items_unr = [
                    {unr_crate}::ItemRec {{
                        flag: true,
                        neg_small: -10,
                        mode: {unr_crate}::ModeEnum::Alpha,
                        bits5: 0b10101,
                    }},
                    {unr_crate}::ItemRec {{
                        flag: false,
                        neg_small: 15,
                        mode: {unr_crate}::ModeEnum::Gamma,
                        bits5: 0b01110,
                    }},
                ];

                // 1. Populated roundtrip + exact Table == Unrolled wire parity
                let v0 = {tbl_crate}::VmPdu {{
                    b0: true,
                    i_range: -3,
                    e_mode: {tbl_crate}::ModeEnum::Beta,
                    f_bits: 0b11001,
                    tac: [0x12, 0x34],
                    plmn: [0x00, 0xF1, 0x10],
                    opt_fast_u16: AsnOpt::some(499),
                    opt_fast_i16: AsnOpt::some(-177),
                    opt_fast_enum: AsnOpt::some({tbl_crate}::ModeEnum::Gamma),
                    opt_fast_bits20: AsnOpt::some(0xA_BCDE),
                    items: &items_tbl,
                    batch_u8: &[0, 5, 12, 1, 9, 11],
                    batch_u16: &[100, 512, 1123],
                    batch_i8: &[-20, -1, 0, 1, 20],
                    batch_i16: &[-500, 0, 123, 500],
                }};
                let v1 = {unr_crate}::VmPdu {{
                    b0: true,
                    i_range: -3,
                    e_mode: {unr_crate}::ModeEnum::Beta,
                    f_bits: 0b11001,
                    tac: [0x12, 0x34],
                    plmn: [0x00, 0xF1, 0x10],
                    opt_fast_u16: Some(499),
                    opt_fast_i16: Some(-177),
                    opt_fast_enum: Some({unr_crate}::ModeEnum::Gamma),
                    opt_fast_bits20: Some(0xA_BCDE),
                    items: &items_unr,
                    batch_u8: &[0, 5, 12, 1, 9, 11],
                    batch_u16: &[100, 512, 1123],
                    batch_i8: &[-20, -1, 0, 1, 20],
                    batch_i16: &[-500, 0, 123, 500],
                }};

                {{
                    let w0 = v0.encode_pdu(&mut b0, &mut pred).unwrap();
                    let w1 = v1.encode_pdu(&mut b1, &mut pred).unwrap();
                    assert_eq!(w0, w1, "{suffix}: populated Table vs Unrolled wire mismatch");
                    let mut a0 = BumpArena::new(&mut a0_mem);
                    let mut a1 = BumpArena::new(&mut a1_mem);
                    assert_eq!({tbl_crate}::VmPdu::decode_pdu(w0, &mut a0).unwrap(), v0);
                    assert_eq!({unr_crate}::VmPdu::decode_pdu(w1, &mut a1).unwrap(), v1);
                }}

                // 2. All-absent optionals + empty slices roundtrip
                let e0 = {tbl_crate}::VmPdu {{
                    b0: false,
                    i_range: 9,
                    e_mode: {tbl_crate}::ModeEnum::Gamma,
                    f_bits: 0,
                    tac: [0xAA, 0xBB],
                    plmn: [0x11, 0x22, 0x33],
                    opt_fast_u16: AsnOpt::none(),
                    opt_fast_i16: AsnOpt::none(),
                    opt_fast_enum: AsnOpt::none(),
                    opt_fast_bits20: AsnOpt::none(),
                    items: &[],
                    batch_u8: &[],
                    batch_u16: &[],
                    batch_i8: &[],
                    batch_i16: &[],
                }};
                let e1 = {unr_crate}::VmPdu {{
                    b0: false,
                    i_range: 9,
                    e_mode: {unr_crate}::ModeEnum::Gamma,
                    f_bits: 0,
                    tac: [0xAA, 0xBB],
                    plmn: [0x11, 0x22, 0x33],
                    opt_fast_u16: None,
                    opt_fast_i16: None,
                    opt_fast_enum: None,
                    opt_fast_bits20: None,
                    items: &[],
                    batch_u8: &[],
                    batch_u16: &[],
                    batch_i8: &[],
                    batch_i16: &[],
                }};
                let mut bad_wire = [0u8; 64];
                let bad_len;
                {{
                    let we0 = e0.encode_pdu(&mut b0, &mut pred).unwrap();
                    let we1 = e1.encode_pdu(&mut b1, &mut pred).unwrap();
                    assert_eq!(we0, we1, "{suffix}: empty Table vs Unrolled wire mismatch");
                    bad_len = we0.len();
                    bad_wire[..bad_len].copy_from_slice(we0);
                    let mut a0 = BumpArena::new(&mut a0_mem);
                    let mut a1 = BumpArena::new(&mut a1_mem);
                    assert_eq!({tbl_crate}::VmPdu::decode_pdu(we0, &mut a0).unwrap(), e0);
                    assert_eq!({unr_crate}::VmPdu::decode_pdu(we1, &mut a1).unwrap(), e1);
                }}

                // 3. Negative out-of-range checks inside BitWindowRun (encode & decode)
                let mut bad_bw = e0.clone();
                bad_bw.i_range = 10; // max is 9 (range=13 < 16)
                assert_eq!(bad_bw.encode_pdu(&mut b0, &mut pred), Err(CodecError::InvalidConstraint));
                bad_bw.i_range = -4; // min is -3
                assert_eq!(bad_bw.encode_pdu(&mut b0, &mut pred), Err(CodecError::InvalidConstraint));

                // Corrupt BitWindowRun iRange wire bits (4-bit preamble + 1-bit b0 -> next 4 bits = 0b1111 = 15 > 12)
                bad_wire[0] |= 0b0000_0111;
                bad_wire[1] |= 0b1000_0000;
                {{
                    let mut a0 = BumpArena::new(&mut a0_mem);
                    assert_eq!(
                        {tbl_crate}::VmPdu::decode_pdu(&bad_wire[..bad_len], &mut a0),
                        Err(CodecError::InvalidConstraint)
                    );
                }}

                // 4. Negative out-of-range checks inside FastConstrainedU16 & FastConstrainedI16 (encode)
                let mut bad_fast = e0.clone();
                bad_fast.opt_fast_u16 = AsnOpt::some(501); // max is 500
                assert_eq!(bad_fast.encode_pdu(&mut b0, &mut pred), Err(CodecError::InvalidConstraint));
                bad_fast.opt_fast_u16 = AsnOpt::some(9); // min is 10
                assert_eq!(bad_fast.encode_pdu(&mut b0, &mut pred), Err(CodecError::InvalidConstraint));
                bad_fast.opt_fast_u16 = AsnOpt::none();
                bad_fast.opt_fast_i16 = AsnOpt::some(-201); // min is -200
                assert_eq!(bad_fast.encode_pdu(&mut b0, &mut pred), Err(CodecError::InvalidConstraint));
            }}
            "#
        );

        compile_and_run_driver(
            &tmp.path,
            &format!("run_s3a_{suffix}"),
            &driver,
            rule,
            &rlib_dir,
            &[
                (&tbl_crate, lib_tbl.as_path()),
                (&unr_crate, lib_unr.as_path()),
            ],
        );
    }
}

#[test]
fn e2e_stage3b_pure_tier0_ext_choice_ioc_and_fast_ext_enum() {
    let asn = r#"
        Stage3bPureTier0 DEFINITIONS AUTOMATIC TAGS ::= BEGIN
            DEMO-IE ::= CLASS {
                &id   INTEGER (0..65535) UNIQUE,
                &Val
            } WITH SYNTAX {
                ID &id TYPE &Val
            }

            ValA ::= SEQUENCE {
                x INTEGER (0..255),
                y BOOLEAN
            }

            ValB ::= INTEGER (-50..50)

            DemoIEs DEMO-IE ::= {
                { ID 1 TYPE ValA } |
                { ID 17 TYPE ValB },
                ...
            }

            IeField ::= SEQUENCE {
                id    DEMO-IE.&id ({DemoIEs}),
                value DEMO-IE.&Val ({DemoIEs}{@id})
            }

            ExtEnum ::= ENUMERATED { alpha, beta, gamma, ... }

            UnitChoice ::= CHOICE {
                u0 NULL,
                u1 NULL
            }

            InnerChoice ::= CHOICE {
                num INTEGER (0..100),
                flag BOOLEAN,
                ...,
                extVal OCTET STRING (SIZE(2))
            }

            PureTier0Pdu ::= SEQUENCE {
                hdrFlag BOOLEAN,
                hdrCode INTEGER (0..15),
                extE ExtEnum,
                unitCh UnitChoice,
                nestedCh InnerChoice,
                chList SEQUENCE (SIZE(0..4)) OF InnerChoice,
                ies SEQUENCE (SIZE(0..4)) OF IeField,
                ...,
                standaloneExt INTEGER (0..255) OPTIONAL,
                [[
                    grpMand INTEGER (0..63),
                    grpOpt  BOOLEAN OPTIONAL
                ]]
            }
        END
    "#;

    let schema = compile_sources(&[("stage3b.asn", asn)], &CompilerConfig::default())
        .expect("compile Stage3bPureTier0");
    let rlib_dir = ensure_runtime_rlibs();
    let tmp = TempDir::new("stage3b_pure_tier0");

    for (rule, suffix) in [(CodegenRule::Aper, "aper"), (CodegenRule::Uper, "uper")] {
        let tbl_cfg = CodegenConfig {
            rule,
            roots: vec!["PureTier0Pdu".to_owned()],
            profile: HotProfile::pure_table(),
            no_std_header: true,
        };
        let unr_cfg = CodegenConfig {
            rule,
            roots: vec!["PureTier0Pdu".to_owned()],
            profile: HotProfile::unroll_all(),
            no_std_header: true,
        };
        let tbl_gen = generate_rust(&schema.tables.as_view(), &tbl_cfg).expect("gen table");
        let unr_gen = generate_rust(&schema.tables.as_view(), &unr_cfg).expect("gen unrolled");

        // Verify TRUE Pure Tier 0:
        // - `StructExtDesc`, `ExtItemDesc` (standalone + group), `ChoiceLayout`, `IocTableLayout`,
        //   `FastExtEnum`, `SeqOfTableFlags::IS_CHOICE`, `decode_choice_trusted`, `encode_choice_trusted`
        // - ZERO `CUSTOM_META` arms and ZERO unrolled `decode_with_key` methods!
        assert!(
            tbl_gen.source.contains("StructExtDesc")
                && tbl_gen.source.contains("ExtItemFlags::IS_GROUP")
                && tbl_gen.source.contains("ChoiceLayout")
                && tbl_gen.source.contains("decode_choice_trusted")
                && tbl_gen.source.contains("encode_choice_trusted")
                && tbl_gen.source.contains("FieldStorageKind::Choice")
                && tbl_gen.source.contains("SeqOfTableFlags::IS_CHOICE")
                && tbl_gen.source.contains("FieldStorageKind::KeyedOpenType")
                && tbl_gen.source.contains("IocTableLayout")
                && tbl_gen.source.contains("FieldStorageKind::FastExtEnum")
                && tbl_gen.source.contains("#[repr(u16)]")
                && tbl_gen.source.contains("#[repr(C, u16)]"),
            "{suffix}: missing Stage 3B Pure Tier 0 structures in:\n{}",
            tbl_gen.source
        );
        assert!(
            !tbl_gen.source.contains("CUSTOM_META")
                && !tbl_gen.source.contains("pub fn decode_with_key"),
            "{suffix}: PureTier0Pdu MUST have ZERO CustomMeta arms and ZERO unrolled OpenType decode_with_key!"
        );

        let tbl_crate = format!("s3b_{suffix}_tbl");
        let unr_crate = format!("s3b_{suffix}_unr");
        let lib_tbl = compile_generated_lib(&tmp.path, &tbl_crate, &tbl_gen.source, rule, &rlib_dir);
        let lib_unr = compile_generated_lib(&tmp.path, &unr_crate, &unr_gen.source, rule, &rlib_dir);

        let codec_crate = match rule {
            CodegenRule::Aper => "vasn_codec_aper",
            CodegenRule::Uper => "vasn_codec_uper",
        };
        let driver = format!(
            r#"
            use {codec_crate}::{{AsnOpt, BumpArena, OpenTypeLenPredictor}};

            fn main() {{
                let mut pred = OpenTypeLenPredictor::new();
                let mut b0 = [0u8; 512];
                let mut b1 = [0u8; 512];
                let mut a0_mem = [0u8; 8192];
                let mut a1_mem = [0u8; 8192];

                // Case 1: Known extensions (standalone + group), Choice ext + UnknownExt,
                //         KeyedOpenType (known + Unknown), FastExtEnum (UnknownExt)!
                let ch_list_tbl = [
                    {tbl_crate}::InnerChoice::Num(77),
                    {tbl_crate}::InnerChoice::ExtVal([0xAB, 0xCD]),
                    {tbl_crate}::InnerChoice::UnknownExt {{ index: 5, raw: &[0x11, 0x22, 0x33] }},
                ];
                let ch_list_unr = [
                    {unr_crate}::InnerChoice::Num(77),
                    {unr_crate}::InnerChoice::ExtVal([0xAB, 0xCD]),
                    {unr_crate}::InnerChoice::UnknownExt {{ index: 5, raw: &[0x11, 0x22, 0x33] }},
                ];
                let ies_tbl = [
                    {tbl_crate}::IeField {{
                        id: 1,
                        value: {tbl_crate}::IeFieldValue::ValA({tbl_crate}::ValA {{ x: 99, y: true }}),
                    }},
                    {tbl_crate}::IeField {{
                        id: 17,
                        value: {tbl_crate}::IeFieldValue::ValB(-23),
                    }},
                    {tbl_crate}::IeField {{
                        id: 4242,
                        value: {tbl_crate}::IeFieldValue::Unknown {{ key: 4242, raw: &[0xDE, 0xAD] }},
                    }},
                ];
                let ies_unr = [
                    {unr_crate}::IeField {{
                        id: 1,
                        value: {unr_crate}::IeFieldValue::ValA({unr_crate}::ValA {{ x: 99, y: true }}),
                    }},
                    {unr_crate}::IeField {{
                        id: 17,
                        value: {unr_crate}::IeFieldValue::ValB(-23),
                    }},
                    {unr_crate}::IeField {{
                        id: 4242,
                        value: {unr_crate}::IeFieldValue::Unknown {{ key: 4242, raw: &[0xDE, 0xAD] }},
                    }},
                ];

                let v0 = {tbl_crate}::PureTier0Pdu {{
                    hdr_flag: true,
                    hdr_code: 13,
                    ext_e: {tbl_crate}::ExtEnum::UnknownExt(7),
                    unit_ch: {tbl_crate}::UnitChoice::U1,
                    nested_ch: {tbl_crate}::InnerChoice::ExtVal([0x55, 0xAA]),
                    ch_list: &ch_list_tbl,
                    ies: &ies_tbl,
                    standalone_ext: AsnOpt::some(200),
                    grp_mand: AsnOpt::some(42),
                    grp_opt: AsnOpt::some(true),
                }};
                let v1 = {unr_crate}::PureTier0Pdu {{
                    hdr_flag: true,
                    hdr_code: 13,
                    ext_e: {unr_crate}::ExtEnum::UnknownExt(7),
                    unit_ch: {unr_crate}::UnitChoice::U1,
                    nested_ch: {unr_crate}::InnerChoice::ExtVal([0x55, 0xAA]),
                    ch_list: &ch_list_unr,
                    ies: &ies_unr,
                    standalone_ext: Some(200),
                    grp_mand: Some(42),
                    grp_opt: Some(true),
                }};

                {{
                    let w0 = v0.encode_pdu(&mut b0, &mut pred).unwrap();
                    let w1 = v1.encode_pdu(&mut b1, &mut pred).unwrap();
                    assert_eq!(w0, w1, "{suffix}: full Stage 3B Table vs Unrolled wire mismatch");
                    let mut a0 = BumpArena::new(&mut a0_mem);
                    let mut a1 = BumpArena::new(&mut a1_mem);
                    assert_eq!({tbl_crate}::PureTier0Pdu::decode_pdu(w0, &mut a0).unwrap(), v0);
                    assert_eq!({unr_crate}::PureTier0Pdu::decode_pdu(w1, &mut a1).unwrap(), v1);
                }}

                // Case 2: No extensions (`ext_bit == 0`), root variants, grp_opt absent vs all absent
                let r0 = {tbl_crate}::PureTier0Pdu {{
                    hdr_flag: false,
                    hdr_code: 0,
                    ext_e: {tbl_crate}::ExtEnum::Beta,
                    unit_ch: {tbl_crate}::UnitChoice::U0,
                    nested_ch: {tbl_crate}::InnerChoice::Flag(true),
                    ch_list: &[],
                    ies: &[],
                    standalone_ext: AsnOpt::none(),
                    grp_mand: AsnOpt::none(),
                    grp_opt: AsnOpt::none(),
                }};
                let r1 = {unr_crate}::PureTier0Pdu {{
                    hdr_flag: false,
                    hdr_code: 0,
                    ext_e: {unr_crate}::ExtEnum::Beta,
                    unit_ch: {unr_crate}::UnitChoice::U0,
                    nested_ch: {unr_crate}::InnerChoice::Flag(true),
                    ch_list: &[],
                    ies: &[],
                    standalone_ext: None,
                    grp_mand: None,
                    grp_opt: None,
                }};
                {{
                    let w0 = r0.encode_pdu(&mut b0, &mut pred).unwrap();
                    let w1 = r1.encode_pdu(&mut b1, &mut pred).unwrap();
                    assert_eq!(w0, w1, "{suffix}: no-ext Stage 3B Table vs Unrolled wire mismatch");
                    let mut a0 = BumpArena::new(&mut a0_mem);
                    let mut a1 = BumpArena::new(&mut a1_mem);
                    assert_eq!({tbl_crate}::PureTier0Pdu::decode_pdu(w0, &mut a0).unwrap(), r0);
                    assert_eq!({unr_crate}::PureTier0Pdu::decode_pdu(w1, &mut a1).unwrap(), r1);
                }}

                // Case 3: Group present with mandatory member present and optional member absent
                let g0 = {tbl_crate}::PureTier0Pdu {{
                    standalone_ext: AsnOpt::none(),
                    grp_mand: AsnOpt::some(19),
                    grp_opt: AsnOpt::none(),
                    ..r0.clone()
                }};
                let g1 = {unr_crate}::PureTier0Pdu {{
                    standalone_ext: None,
                    grp_mand: Some(19),
                    grp_opt: None,
                    ..r1.clone()
                }};
                {{
                    let w0 = g0.encode_pdu(&mut b0, &mut pred).unwrap();
                    let w1 = g1.encode_pdu(&mut b1, &mut pred).unwrap();
                    assert_eq!(w0, w1, "{suffix}: group-only Stage 3B Table vs Unrolled wire mismatch");
                    let mut a0 = BumpArena::new(&mut a0_mem);
                    let mut a1 = BumpArena::new(&mut a1_mem);
                    assert_eq!({tbl_crate}::PureTier0Pdu::decode_pdu(w0, &mut a0).unwrap(), g0);
                    assert_eq!({unr_crate}::PureTier0Pdu::decode_pdu(w1, &mut a1).unwrap(), g1);
                }}
            }}
            "#
        );

        compile_and_run_driver(
            &tmp.path,
            &format!("run_s3b_{suffix}"),
            &driver,
            rule,
            &rlib_dir,
            &[
                (&tbl_crate, lib_tbl.as_path()),
                (&unr_crate, lib_unr.as_path()),
            ],
        );
    }
}






