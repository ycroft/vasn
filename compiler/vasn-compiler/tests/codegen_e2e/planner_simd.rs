#![allow(unused_imports)]
use crate::*;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Once;
use std::sync::atomic::{AtomicU64, Ordering};

use vasn_compiler::codegen::{
    ChoicePlan, ExecTier, FusedBitField, FusedBitKind, OptDelivery, OptDiagnosticKind,
    SeqOfDecision, StructBodyPlan, UnrollReason,
};
use vasn_compiler::{
    CodegenConfig, CodegenRule, CompilerConfig, CodegenProfile, UnrollPolicy, compile_files, compile_sources,
    generate_rust, plan_codegen,
};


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
            profile: CodegenProfile::default(), // unroll = auto, hot_types = []
            no_std_header: true,
        };
        let plan = plan_codegen(&view, &cfg).expect("plan");
        assert_eq!(plan.decisions.tier_of(outer_tid), ExecTier::TableVm);
        assert_eq!(plan.decisions.tier_of(mid_tid), ExecTier::Unrolled);
        assert!(plan.decisions.is_auto_unrolled(mid_tid));
        assert!(!plan.decisions.is_hot(mid_tid));
        assert!(
            plan.decisions
                .decision(mid_tid)
                .unwrap()
                .fused_bit_windows()
                .next()
                .is_some()
        );

        let generated = generate_rust(&view, &cfg).expect("generate");
        let mid_impl = extract_impl_block(&generated.source, "MidBitBlock");
        assert!(
            mid_impl.contains("vasn_simd::ops::bit_window::extract_field")
                && mid_impl.contains("vasn_simd::ops::bit_window::pack_field"),
            "MidBitBlock ({rule:?}) must emit FixedBitWindow automatically without hot:\n{mid_impl}"
        );
        assert!(
            mid_impl.contains("#[inline]\n    unsafe fn __decode_into")
                && mid_impl.contains("#[inline]\n    fn encode")
                && !mid_impl.contains("#[inline(always)]"),
            "Pure SIMD-triggered MidBitBlock ({rule:?}) must use gentle #[inline], NOT #[inline(always)]:\n{mid_impl}"
        );

        let tbl_cfg = CodegenConfig {
            rule,
            roots: vec!["OuterPdu".to_owned()],
            profile: CodegenProfile::pure_table(),
            no_std_header: true,
        };
        // Even in pure-Table mode (`unroll == UnrollPolicy::None`), `plan.decisions.diagnostics()`
        // exposes recognized optimization opportunities without activating CodegenOnly ones!
        let tbl_plan = plan_codegen(&view, &tbl_cfg).expect("plan pure table");
        assert_eq!(tbl_plan.decisions.tier_of(mid_tid), ExecTier::TableVm);
        assert!(
            tbl_plan
                .decisions
                .decision(mid_tid)
                .unwrap()
                .fused_bit_windows()
                .next()
                .is_none()
        );
        assert!(
            tbl_plan.decisions.diagnostics().iter().any(|m| {
                m.anchor == mid_tid
                    && m.passes_cold_gain_gate
                    && matches!(m.kind, OptDiagnosticKind::FixedBitWindow { .. })
            }),
            "pure-table plan must still expose MidBitBlock FixedBitWindow candidate in decisions.diagnostics()"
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
                        opt_note: AsnOpt::some(&[0xDE, 0xAD, 0xBE]),
                    }}),
                }};
                let wire_auto = msg_auto.encode_pdu(&mut buf_auto, &mut pred).unwrap();
                let mut a_auto = BumpArena::new(&mut a_auto_mem);
                assert_eq!(*{cname_auto}::OuterPdu::decode_pdu(wire_auto, &mut a_auto).unwrap(), msg_auto);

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

    // 1. Default `unroll = auto` without `hot`: filtered out -> stays Table, no bit_window!
    let cold_cfg = CodegenConfig {
        rule: CodegenRule::Uper,
        roots: vec!["LowCoverageSeq".to_owned()],
        profile: CodegenProfile::default(),
        no_std_header: true,
    };
    let cold_plan = plan_codegen(&view, &cold_cfg).expect("cold plan");
    assert_eq!(cold_plan.decisions.tier_of(tid), ExecTier::TableVm);
    assert!(cold_plan.decisions.reasons_of(tid).is_empty());
    assert!(
        cold_plan
            .decisions
            .decision(tid)
            .unwrap()
            .fused_bit_windows()
            .next()
            .is_none()
    );
    // Cold-gain-gate-blocked candidates remain visible in `decisions.diagnostics()` with
    // `passes_cold_gain_gate == false` for Studio / diagnostics!
    assert!(
        cold_plan.decisions.diagnostics().iter().any(|m| {
            m.anchor == tid
                && !m.passes_cold_gain_gate
                && matches!(m.kind, OptDiagnosticKind::FixedBitWindow { .. })
        }),
        "cold_plan.decisions.diagnostics() must report gate-blocked FixedBitWindow candidate on LowCoverageSeq"
    );

    let cold_gen = generate_rust(&view, &cold_cfg).expect("generate cold");
    assert!(!cold_gen.source.contains("vasn_simd::ops::bit_window"));
    assert!(cold_gen.source.contains("UPER_TABLE_SCHEMA"));

    // 2. Added to `hot`: unconditionally gets FixedBitWindow AND #[inline(always)] (root_cnt = 7 <= 8)!
    let hot_cfg = CodegenConfig {
        rule: CodegenRule::Uper,
        roots: vec!["LowCoverageSeq".to_owned()],
        profile: CodegenProfile {
            hot_types: vec!["LowCoverageSeq".to_owned()],
            ..CodegenProfile::default()
        },
        no_std_header: true,
    };
    let hot_plan = plan_codegen(&view, &hot_cfg).expect("hot plan");
    assert_eq!(hot_plan.decisions.tier_of(tid), ExecTier::Unrolled);
    assert!(hot_plan.decisions.is_hot(tid));
    assert!(hot_plan.decisions.is_auto_unrolled(tid));
    assert!(
        hot_plan
            .decisions
            .decision(tid)
            .unwrap()
            .fused_bit_windows()
            .next()
            .is_some()
    );

    let hot_gen = generate_rust(&view, &hot_cfg).expect("generate hot");
    let hot_impl = extract_impl_block(&hot_gen.source, "LowCoverageSeq");
    assert!(
        hot_impl.contains("vasn_simd::ops::bit_window::extract_field")
            && hot_impl.contains("vasn_simd::ops::bit_window::pack_field"),
        "Hot LowCoverageSeq must unconditionally activate FixedBitWindow:\n{hot_impl}"
    );
    assert!(
        hot_impl.contains("#[inline(always)]\n    unsafe fn __decode_into"),
        "Hot small LowCoverageSeq (root=7, ext=0) must get #[inline(always)] on __decode_into:\n{hot_impl}"
    );
}

#[test]
fn table_struct_with_ext_count_gt_zero_gets_free_win_bit_window_and_asn_opt_compiles() {
    // 7 root fields with only 2 consecutive fixed-width fields (`a`, `b`) -> fails cold gain gate
    // so it STAYS `EmitMode::Table` (with `AsnOpt<T>` for optional & extension fields!),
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
            profile: CodegenProfile::default(), // unroll = auto, hot_types = []
            no_std_header: true,
        };
        let plan = plan_codegen(&view, &cfg).expect("plan");
        assert_eq!(plan.decisions.tier_of(tid), ExecTier::TableVm);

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
            profile: CodegenProfile::pure_table(),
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
                assert_eq!(*{cname_fw}::TableExtFreeWin::decode_pdu(wire_fw, &mut a_fw).unwrap(), val);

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
        profile: CodegenProfile {
            hot_types: vec![
                "DualHit".to_owned(),
                "ParentWithSimdExt".to_owned(),
                "ParentWithColdExt".to_owned(),
            ],
            ..CodegenProfile::default()
        },
        no_std_header: true,
    };

    let plan = plan_codegen(&view, &cfg).expect("plan");
    // Monotonic union: DualHit has BOTH HOT and SIMD!
    assert_eq!(plan.decisions.tier_of(dual_tid), ExecTier::Unrolled);
    assert!(plan.decisions.is_hot(dual_tid));
    assert!(plan.decisions.is_auto_unrolled(dual_tid));
    assert_eq!(
        plan.decisions.reasons_of(dual_tid),
        UnrollReason::AUTO.union(UnrollReason::HOT)
    );
    assert_eq!(plan.decisions.tier_of(cold_leaf_tid), ExecTier::TableVm);
    assert!(plan.decisions.is_hot(p_simd_tid));
    assert!(plan.decisions.is_hot(p_cold_tid));

    let generated = generate_rust(&view, &cfg).expect("generate");
    assert!(generated.stats.auto_unrolled_count >= 1);
    assert!(generated.stats.hot_unrolled_count >= 3);
    assert!(generated.source.contains("table=1, unrolled=3 [auto=1, hot=3]"));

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
            profile: CodegenProfile::full_unroll(),
            no_std_header: true,
        };
        let forced_plan = plan_codegen(&view, &forced_cfg).expect("forced plan");
        let ext_seq_tid = find_tid_by_name(&view, "ExtSeq");
        let ext_choice_tid = find_tid_by_name(&view, "ExtChoice");
        assert!(matches!(
            forced_plan
                .decisions
                .decision(ext_seq_tid)
                .and_then(|d| d.struct_plan())
                .map(|sp| &sp.body),
            Some(StructBodyPlan::Codegen {
                outline_extensions: true,
                ..
            })
        ));
        assert!(matches!(
            forced_plan
                .decisions
                .decision(ext_choice_tid)
                .and_then(|d| d.choice_plan()),
            Some(ChoicePlan::Codegen {
                outline_extensions: true,
                ..
            })
        ));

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
            profile: CodegenProfile {
                hot_types: vec![
                    "ExtSeq".to_owned(),
                    "ExtChoice".to_owned(),
                    "ExtChild".to_owned(),
                ],
                ..CodegenProfile::default()
            },
            no_std_header: true,
        };
        let hybrid_plan = plan_codegen(&view, &hybrid_cfg).expect("hybrid plan");
        assert!(matches!(
            hybrid_plan
                .decisions
                .decision(ext_seq_tid)
                .and_then(|d| d.struct_plan())
                .map(|sp| &sp.body),
            Some(StructBodyPlan::Codegen {
                outline_extensions: false,
                ..
            })
        ));
        assert!(matches!(
            hybrid_plan
                .decisions
                .decision(ext_choice_tid)
                .and_then(|d| d.choice_plan()),
            Some(ChoicePlan::Codegen {
                outline_extensions: false,
                ..
            })
        ));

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

        // 1. Default SIMD-first (`unroll = auto`, empty `hot_types`):
        //    Parent3 + MidSeq + InnerSeq + Parent2 must ALL be promoted to Unrolled (SIMD)!
        let simd_cfg = CodegenConfig {
            rule,
            roots: roots.clone(),
            profile: CodegenProfile::default(),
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
                plan.decisions.tier_of(tid),
                ExecTier::Unrolled,
                "{label} ({rule:?}) must be promoted to Unrolled via cross-layer SIMD"
            );
            assert!(
                plan.decisions.is_auto_unrolled(tid) && !plan.decisions.is_hot(tid),
                "{label} ({rule:?}) must have UnrollReason::AUTO without HOT"
            );
        }

        // Parent3 must fuse all 3 root slots (hdr=3b + mid=(1+3+2)=6b + tail=5b = 14b) in 1 run.
        let p3_runs: Vec<_> = plan
            .decisions
            .decision(parent3_tid)
            .unwrap()
            .fused_bit_windows()
            .collect();
        assert_eq!(p3_runs.len(), 1);
        assert_eq!(p3_runs[0].member_start, 0);
        assert_eq!(p3_runs[0].fields.len(), 3);
        assert_eq!(p3_runs[0].total_bits, 14);
        assert!(matches!(p3_runs[0].fields[1].kind, FusedBitKind::NestedSeq { .. }));

        // Parent2 must fuse child (4b) + count (4b) = 8b in 1 run.
        let p2_runs: Vec<_> = plan
            .decisions
            .decision(parent2_tid)
            .unwrap()
            .fused_bit_windows()
            .collect();
        assert_eq!(p2_runs.len(), 1);
        assert_eq!(p2_runs[0].member_start, 0);
        assert_eq!(p2_runs[0].fields.len(), 2);
        assert_eq!(p2_runs[0].total_bits, 8);
        assert!(matches!(p2_runs[0].fields[0].kind, FusedBitKind::NestedSeq { .. }));

        // NullChild contains a 0-bit NULL member -> ParentNoFuseNull must NOT fuse across it!
        assert!(
            plan.decisions
                .decision(parent_null_tid)
                .unwrap()
                .fused_bit_windows()
                .next()
                .is_none()
        );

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
        let expected_p2_read = match rule {
            CodegenRule::Aper => "reader.read_bits(8)?",
            CodegenRule::Uper => "reader.read_bits(9)?",
        };
        assert!(
            p2_impl.contains(expected_p2_read)
                && p2_impl.contains("InnerSeq {")
                && !p2_impl.contains("InnerSeq::decode")
                && !p2_impl.contains("InnerSeq::encode"),
            "Parent2 ({rule:?}) must construct InnerSeq directly from 1 `{expected_p2_read}`:\n{p2_impl}"
        );

        // 2. Also generate Table baseline and forced Unrolled for 3-way equivalence!
        let tbl_cfg = CodegenConfig {
            rule,
            roots: roots.clone(),
            profile: CodegenProfile::pure_table(),
            no_std_header: true,
        };
        let unr_cfg = CodegenConfig {
            rule,
            roots,
            profile: CodegenProfile::full_unroll(),
            no_std_header: true,
        };
        let gen_tbl = generate_rust(&view, &tbl_cfg).expect("generate table");
        let gen_unr = generate_rust(&view, &unr_cfg).expect("generate unrolled");
        assert!(!gen_tbl.source.contains("vasn_simd::ops::bit_window"));
        assert!(
            gen_tbl.source.contains("core::mem::offset_of!(Parent3, mid.inner.flag)")
                && gen_tbl.source.contains("core::mem::offset_of!(Parent3, mid.inner.code)")
                && gen_tbl.source.contains("core::mem::offset_of!(Parent3, mid.tag)")
                && gen_tbl.source.contains("BitWindowSlotFlags::CHECK_RANGE | BitWindowSlotFlags::IS_ENUM"),
            "Pure Table ({rule:?}) must flatten 3-layer Parent3 into pure-.rodata BitWindowSlot nested offset_of! with IS_ENUM:\n{}",
            gen_tbl.source
        );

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
                    assert_eq!(*{c_tbl}::Parent3::decode_pdu(w_tbl, &mut a0).unwrap(), v_tbl);
                    assert_eq!(*{c_simd}::Parent3::decode_pdu(w_simd, &mut a1).unwrap(), v_simd);
                    assert_eq!(*{c_unr}::Parent3::decode_pdu(w_unr, &mut a2).unwrap(), v_unr);
                }}

                // 2. 2-layer Parent2 (with OPTIONAL trailing field) round-trip
                for opt in [AsnOpt::none(), AsnOpt::some(&[0xABu8, 0xCDu8][..])] {{
                    let v_tbl = {c_tbl}::Parent2 {{
                        child: {c_tbl}::InnerSeq {{ flag: true, code: -2 }},
                        count: 10,
                        opt_note: opt,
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
                    assert_eq!(*{c_tbl}::Parent2::decode_pdu(w_tbl, &mut a0).unwrap(), v_tbl);
                    assert_eq!(*{c_simd}::Parent2::decode_pdu(w_simd, &mut a1).unwrap(), v_simd);
                    assert_eq!(*{c_unr}::Parent2::decode_pdu(w_unr, &mut a2).unwrap(), v_unr);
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

                // 4. Nested invalid ENUMERATED index rejection on decode — exact InvalidEnumIndex parity!
                //   hdr[0..3]=0, flag[3]=0, code_off[4..7]=0b000, tag[7..9]=0b11 (3 >= 3 variants -> INVALID!)
                let bad_enum_wire: [u8; 2] = [0b0000_0001, 0b1000_0000];
                {{
                    let mut a0 = BumpArena::new(&mut a0_mem);
                    let mut a1 = BumpArena::new(&mut a1_mem);
                    let mut a2 = BumpArena::new(&mut a2_mem);
                    assert_eq!({c_tbl}::Parent3::decode_pdu(&bad_enum_wire, &mut a0), Err(CodecError::InvalidEnumIndex));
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
            profile: CodegenProfile::default(), // unroll = auto, hot_types = []
            no_std_header: true,
        };
        let plan = plan_codegen(&view, &cfg).expect("plan DL-DCCH-Message");

        let mut total_runs = 0usize;
        let mut cross_layer_runs = 0usize;
        let mut cross_layer_structs = 0usize;
        let mut deepest = 1usize;
        let mut sparse_structs = 0usize;
        let mut sparse_runs_total = 0usize;
        let mut batch_struct_elem_count = 0usize;
        for td in plan.decisions.types.values() {
            let mut has_nested = false;
            for run in td.fused_bit_windows() {
                total_runs += 1;
                let run_depth = run.fields.iter().map(max_depth).max().unwrap_or(1);
                if run_depth > 1 {
                    cross_layer_runs += 1;
                    has_nested = true;
                }
                deepest = deepest.max(run_depth);
            }
            if has_nested {
                cross_layer_structs += 1;
            }
            if td.emit_bit_window_methods().is_some() {
                batch_struct_elem_count += 1;
            }
            let sp_cnt = td.sparse_preambles().count();
            if sp_cnt > 0 {
                sparse_structs += 1;
                sparse_runs_total += sp_cnt;
            }
        }
        let batch_struct_count = plan
            .decisions
            .seq_of_decisions()
            .filter(|(_, d)| matches!(d, SeqOfDecision::BatchStruct(_)))
            .count();
        let batch_struct_fast_k = plan
            .decisions
            .seq_of_decisions()
            .filter(|(_, d)| {
                matches!(
                    d,
                    SeqOfDecision::BatchStruct(b) if matches!(b.stride_bits, 4 | 8 | 10 | 12 | 16)
                )
            })
            .count();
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
fn e2e_stage_b_architecture_invariants_and_aper_uper_parity() {
    // Generate 64 optional fields programmatically for the opt_count == 64 non-fusion boundary.
    let mut opt64_fields = String::new();
    for i in 0..64 {
        opt64_fields.push_str(&format!("            f{i} BOOLEAN OPTIONAL,\n"));
    }

    let asn = format!(
        r#"
        StageBParity DEFINITIONS AUTOMATIC TAGS ::= BEGIN
            DEMO-IE ::= CLASS {{
                &id   INTEGER (0..65535) UNIQUE,
                &Val
            }} WITH SYNTAX {{
                ID &id TYPE &Val
            }}

            PayloadStruct ::= SEQUENCE {{
                flag BOOLEAN,
                code INTEGER (-15..15),
                tag  INTEGER (0..255)
            }}

            PayloadScalar ::= INTEGER (-50..50)

            DemoIEs DEMO-IE ::= {{
                {{ ID 1 TYPE PayloadStruct }} |
                {{ ID 7 TYPE PayloadScalar }},
                ...
            }}

            IocIe ::= SEQUENCE {{
                id    DEMO-IE.&id ({{DemoIEs}}),
                value DEMO-IE.&Val ({{DemoIEs}}{{@id}})
            }}

            -- Extensible SEQUENCE with 5 optionals (fused 6-bit header in BOTH APER & UPER,
            -- Table & Unrolled) and zero CodegenOnly patterns -> must stay TableVm
            -- under unroll=auto (validates TableDriven never triggers auto-unrolling!).
            Ext5OptSeq ::= SEQUENCE {{
                a OCTET STRING (SIZE(1..4)) OPTIONAL,
                b OCTET STRING (SIZE(1..4)) OPTIONAL,
                c OCTET STRING (SIZE(1..4)) OPTIONAL,
                d OCTET STRING (SIZE(1..4)) OPTIONAL,
                e OCTET STRING (SIZE(1..4)) OPTIONAL,
                ...,
                extA INTEGER (0..255) OPTIONAL,
                extB BOOLEAN OPTIONAL
            }}

            -- Boundary check: extensible SEQUENCE with exactly 64 optionals must NOT fuse ext+preamble.
            Ext64OptSeq ::= SEQUENCE {{
{opt64_fields}            ...,
                extTail INTEGER (0..15) OPTIONAL
            }}

            -- Extensible CHOICE with 5 root arms (1 ext bit + 3 idx bits = 4 bits fused write).
            ExtChoiceParity ::= CHOICE {{
                c0 INTEGER (0..15),
                c1 BOOLEAN,
                c2 OCTET STRING (SIZE(2)),
                c3 NULL,
                c4 INTEGER (-10..10),
                ...,
                extArm OCTET STRING (SIZE(3))
            }}

            -- Signed i8/i16 SEQUENCE OF constrained integers (6-ISA batch_int in UPER Table & Unrolled)
            -- plus SEQUENCE OF BOOLEAN (6-ISA batch_bool). Zero CodegenOnly patterns -> stays Table!
            SignedBatchPdu ::= SEQUENCE {{
                i8List  SEQUENCE (SIZE(0..20)) OF INTEGER (-50..49),
                i16List SEQUENCE (SIZE(0..20)) OF INTEGER (-2000..1000),
                bList   SEQUENCE (SIZE(0..20)) OF BOOLEAN
            }}

            -- Exercises Table KeyedOpenType NestedStruct bypass + decode_open_type_reader
            -- at BOTH unaligned (3-bit) and aligned (8-bit) offsets.
            UnalignedIocPdu ::= SEQUENCE {{
                leadBits BIT STRING (SIZE(3)),
                ies      SEQUENCE (SIZE(0..4)) OF IocIe
            }}

            AlignedIocPdu ::= SEQUENCE {{
                leadByte BIT STRING (SIZE(8)),
                ies      SEQUENCE (SIZE(0..4)) OF IocIe
            }}
        END
        "#
    );

    let schema = compile_sources(&[("stage_b_parity.asn", &asn)], &CompilerConfig::default())
        .expect("compile StageBParity");
    let view = schema.tables.as_view();

    let ext5_tid = find_tid_by_name(&view, "Ext5OptSeq");
    let ext64_tid = find_tid_by_name(&view, "Ext64OptSeq");
    let ch_tid = find_tid_by_name(&view, "ExtChoiceParity");
    let batch_tid = find_tid_by_name(&view, "SignedBatchPdu");

    let roots = vec![
        "Ext5OptSeq".to_owned(),
        "Ext64OptSeq".to_owned(),
        "ExtChoiceParity".to_owned(),
        "SignedBatchPdu".to_owned(),
        "UnalignedIocPdu".to_owned(),
        "AlignedIocPdu".to_owned(),
    ];

    let rlib_dir = ensure_runtime_rlibs();
    let tmp = TempDir::new("stage_b_parity");

    for (rule, suffix) in [(CodegenRule::Aper, "aper"), (CodegenRule::Uper, "uper")] {
        // 1. Verify Phase 2 OptDelivery & CodecDecisions invariants under `unroll = auto`.
        let auto_cfg = CodegenConfig {
            rule,
            roots: roots.clone(),
            profile: CodegenProfile::default(),
            no_std_header: true,
        };
        let auto_plan = plan_codegen(&view, &auto_cfg).expect("plan auto");
        assert_eq!(auto_plan.rule, rule);

        // Fundamental invariant: NO OptDelivery::TableDriven candidate ever passes the cold gain gate!
        for cand in auto_plan.decisions.diagnostics() {
            if cand.delivery == OptDelivery::TableDriven {
                assert!(
                    !cand.passes_cold_gain_gate,
                    "{suffix}: TableDriven candidate {:?} on tid {:?} must NEVER pass cold gain gate!",
                    cand.kind, cand.anchor
                );
            }
        }
        // Types with ONLY TableDriven optimizations (SeqHeaderFusion, BatchConstrainedInt, BatchBool)
        // must remain ExecTier::TableVm under unroll = auto!
        assert_eq!(
            auto_plan.decisions.tier_of(ext5_tid),
            ExecTier::TableVm,
            "{suffix}: Ext5OptSeq must stay TableVm under unroll=auto"
        );
        assert_eq!(
            auto_plan.decisions.tier_of(batch_tid),
            ExecTier::TableVm,
            "{suffix}: SignedBatchPdu must stay TableVm under unroll=auto"
        );

        // Verify Phase 2 APER/UPER symmetric header fusion plans + 64-optional boundary.
        assert_eq!(
            auto_plan.decisions.decision(ext5_tid).and_then(|d| d.header_fusion_bits()),
            Some(6),
            "{suffix}: Ext5OptSeq must plan 6-bit fused ext+preamble"
        );
        assert_eq!(
            auto_plan.decisions.decision(ext64_tid).and_then(|d| d.header_fusion_bits()),
            None,
            "{suffix}: Ext64OptSeq (64 optionals) must NOT fuse ext+preamble"
        );
        // P6 RootEnvelope promotes exported root CHOICE `ExtChoiceParity` (5 arms <= 16) in `Auto`,
        // activating its 4-bit fused ext(0)+idx header directly without requiring `--hot` or `All`.
        assert_eq!(
            auto_plan.decisions.tier_of(ch_tid),
            ExecTier::Unrolled,
            "{suffix}: exported root CHOICE ExtChoiceParity must be auto-promoted via P6 RootEnvelope"
        );
        assert!(
            auto_plan.decisions.diagnostics().iter().any(|d| {
                d.anchor == ch_tid
                    && d.delivery == OptDelivery::CodegenOnly
                    && d.activated
                    && matches!(
                        d.kind,
                        vasn_compiler::codegen::decide::OptDiagnosticKind::ChoiceHeaderFusion {
                            total_bits: 4
                        }
                    )
            }),
            "{suffix}: ExtChoiceParity (5 root arms) must activate 4-bit ChoiceHeaderFusion under auto"
        );
        assert_eq!(
            auto_plan
                .decisions
                .decision(ch_tid)
                .and_then(|d| d.header_fusion_bits()),
            Some(4),
            "{suffix}: Auto-promoted ExtChoiceParity must activate 4-bit fused ext(0)+idx"
        );

        // 2. Generate Pure Table and Full Unroll and verify emitted idioms.
        let tbl_cfg = CodegenConfig {
            rule,
            roots: roots.clone(),
            profile: CodegenProfile::pure_table(),
            no_std_header: true,
        };
        let tbl_plan = plan_codegen(&view, &tbl_cfg).expect("plan pure table");
        assert_eq!(
            tbl_plan.decisions.tier_of(ch_tid),
            ExecTier::TableVm,
            "{suffix}: Pure Table must keep ExtChoiceParity in TableVm"
        );
        assert!(
            tbl_plan.decisions.diagnostics().iter().any(|d| {
                d.anchor == ch_tid
                    && d.delivery == OptDelivery::CodegenOnly
                    && !d.activated
                    && matches!(
                        d.kind,
                        vasn_compiler::codegen::decide::OptDiagnosticKind::ChoiceHeaderFusion {
                            total_bits: 4
                        }
                    )
            }),
            "{suffix}: Pure Table must recognize 4-bit ChoiceHeaderFusion without activating it"
        );
        let unr_cfg = CodegenConfig {
            rule,
            roots: roots.clone(),
            profile: CodegenProfile::full_unroll(),
            no_std_header: true,
        };
        let unr_plan = plan_codegen(&view, &unr_cfg).expect("plan unrolled");
        assert_eq!(
            unr_plan
                .decisions
                .decision(ch_tid)
                .and_then(|d| d.header_fusion_bits()),
            Some(4),
            "{suffix}: Unrolled ExtChoiceParity must activate 4-bit fused ext(0)+idx"
        );
        let tbl_gen = generate_rust(&view, &tbl_cfg).expect("gen table");
        let unr_gen = generate_rust(&view, &unr_cfg).expect("gen unrolled");

        // Both APER and UPER Unrolled MUST fuse ext+preamble on Ext5OptSeq (6 bits) and NOT on Ext64OptSeq.
        let ext5_impl = extract_impl_block(&unr_gen.source, "Ext5OptSeq");
        assert!(
            ext5_impl.contains("reader.read_bits(6)?")
                && ext5_impl.contains(", 6)?;"),
            "{suffix}: Unrolled Ext5OptSeq must fuse ext_bit + 5-bit preamble into 6-bit read/write:\n{ext5_impl}"
        );
        let ext64_impl = extract_impl_block(&unr_gen.source, "Ext64OptSeq");
        assert!(
            !ext64_impl.contains("reader.read_bits(65)")
                && ext64_impl.contains("let has_extensions = decode_bool(reader)?;")
                && ext64_impl.contains("let preamble: u64 = reader.read_bits(64)?;"),
            "{suffix}: Unrolled Ext64OptSeq must keep ext_bit separate from 64-bit preamble:\n{ext64_impl}"
        );

        // Both APER and UPER Unrolled MUST fuse ext_bit(0) + root_idx on ExtChoiceParity (4 bits).
        let ch_impl = extract_impl_block(&unr_gen.source, "ExtChoiceParity");
        assert!(
            ch_impl.contains("writer.write_bits(0, 4)?")
                && ch_impl.contains("writer.write_bits(4, 4)?"),
            "{suffix}: Unrolled ExtChoiceParity must fuse ext_bit(0)+root_idx into 4-bit write_bits:\n{ch_impl}"
        );

        // UPER Unrolled MUST emit signed 6-ISA batch_int calls for i8 and i16!
        if rule == CodegenRule::Uper {
            let batch_impl = extract_impl_block(&unr_gen.source, "SignedBatchPdu");
            assert!(
                batch_impl.contains("decode_batch_constrained_i8")
                    && batch_impl.contains("encode_batch_constrained_i8")
                    && batch_impl.contains("decode_batch_constrained_i16")
                    && batch_impl.contains("encode_batch_constrained_i16"),
                "uper: Unrolled SignedBatchPdu must call signed i8/i16 6-ISA batch primitives:\n{batch_impl}"
            );
            assert!(
                tbl_gen.source.contains("FieldStorageKind::KeyedOpenType")
                    && !tbl_gen.source.contains("UPER_CUSTOM_META"),
                "uper: Pure Table UnalignedIocPdu/AlignedIocPdu must use KeyedOpenType with zero CustomMeta"
            );
        }

        // 3. Compile both crates with `-D warnings` and run bit-for-bit Table == Unrolled parity driver!
        let tbl_crate = format!("sb_{suffix}_tbl");
        let unr_crate = format!("sb_{suffix}_unr");
        let lib_tbl = compile_generated_lib(&tmp.path, &tbl_crate, &tbl_gen.source, rule, &rlib_dir);
        let lib_unr = compile_generated_lib(&tmp.path, &unr_crate, &unr_gen.source, rule, &rlib_dir);

        let codec_crate = match rule {
            CodegenRule::Aper => "vasn_codec_aper",
            CodegenRule::Uper => "vasn_codec_uper",
        };
        let mut ext64_init_tbl = String::new();
        let mut ext64_init_unr = String::new();
        for i in 0..64 {
            let val = if i % 7 == 0 || i == 63 {
                format!("AsnOpt::some({})", i % 2 == 0)
            } else {
                "AsnOpt::none()".to_owned()
            };
            ext64_init_tbl.push_str(&format!("f{i}: {val}, "));
            ext64_init_unr.push_str(&format!("f{i}: {val}, "));
        }

        let driver = format!(
            r#"
            use {codec_crate}::{{AsnOpt, BumpArena, CodecError, OpenTypeLenPredictor}};

            fn main() {{
                let mut pred = OpenTypeLenPredictor::new();
                let mut b0 = [0u8; 512];
                let mut b1 = [0u8; 512];
                let mut a0_mem = [0u8; 4096];
                let mut a1_mem = [0u8; 4096];

                // 1. Ext5OptSeq (fused 6-bit header) — no ext, with ext, all-none
                for &(has_ext, has_a, has_e) in &[(false, false, false), (false, true, true), (true, true, false)] {{
                    let v0 = {tbl_crate}::Ext5OptSeq {{
                        a: if has_a {{ AsnOpt::some(&[0x11, 0x22][..]) }} else {{ AsnOpt::none() }},
                        b: AsnOpt::none(),
                        c: AsnOpt::some(&[0x33][..]),
                        d: AsnOpt::none(),
                        e: if has_e {{ AsnOpt::some(&[0x44, 0x55, 0x66][..]) }} else {{ AsnOpt::none() }},
                        ext_a: if has_ext {{ AsnOpt::some(200) }} else {{ AsnOpt::none() }},
                        ext_b: if has_ext {{ AsnOpt::some(true) }} else {{ AsnOpt::none() }},
                    }};
                    let v1 = {unr_crate}::Ext5OptSeq {{
                        a: if has_a {{ AsnOpt::some(&[0x11, 0x22][..]) }} else {{ AsnOpt::none() }},
                        b: AsnOpt::none(),
                        c: AsnOpt::some(&[0x33][..]),
                        d: AsnOpt::none(),
                        e: if has_e {{ AsnOpt::some(&[0x44, 0x55, 0x66][..]) }} else {{ AsnOpt::none() }},
                        ext_a: if has_ext {{ AsnOpt::some(200) }} else {{ AsnOpt::none() }},
                        ext_b: if has_ext {{ AsnOpt::some(true) }} else {{ AsnOpt::none() }},
                    }};
                    let w0 = v0.encode_pdu(&mut b0, &mut pred).unwrap();
                    let w1 = v1.encode_pdu(&mut b1, &mut pred).unwrap();
                    assert_eq!(w0, w1, "{suffix}: Ext5OptSeq Table vs Unrolled wire mismatch");
                    let mut a0 = BumpArena::new(&mut a0_mem);
                    let mut a1 = BumpArena::new(&mut a1_mem);
                    assert_eq!(*{tbl_crate}::Ext5OptSeq::decode_pdu(w0, &mut a0).unwrap(), v0);
                    assert_eq!(*{unr_crate}::Ext5OptSeq::decode_pdu(w1, &mut a1).unwrap(), v1);
                }}

                // 2. Ext64OptSeq (64 optionals boundary — no shift overflow!)
                for ext_tail in [AsnOpt::none(), AsnOpt::some(9u8)] {{
                    let v0 = {tbl_crate}::Ext64OptSeq {{ {ext64_init_tbl} ext_tail }};
                    let v1 = {unr_crate}::Ext64OptSeq {{ {ext64_init_unr} ext_tail }};
                    let w0 = v0.encode_pdu(&mut b0, &mut pred).unwrap();
                    let w1 = v1.encode_pdu(&mut b1, &mut pred).unwrap();
                    assert_eq!(w0, w1, "{suffix}: Ext64OptSeq Table vs Unrolled wire mismatch");
                    let mut a0 = BumpArena::new(&mut a0_mem);
                    let mut a1 = BumpArena::new(&mut a1_mem);
                    assert_eq!(*{tbl_crate}::Ext64OptSeq::decode_pdu(w0, &mut a0).unwrap(), v0);
                    assert_eq!(*{unr_crate}::Ext64OptSeq::decode_pdu(w1, &mut a1).unwrap(), v1);
                }}

                // 3. ExtChoiceParity (all 5 root arms + extension arm)
                let choice_pairs = [
                    ({tbl_crate}::ExtChoiceParity::C0(11), {unr_crate}::ExtChoiceParity::C0(11)),
                    ({tbl_crate}::ExtChoiceParity::C1(true), {unr_crate}::ExtChoiceParity::C1(true)),
                    ({tbl_crate}::ExtChoiceParity::C2([0xAA, 0x55]), {unr_crate}::ExtChoiceParity::C2([0xAA, 0x55])),
                    ({tbl_crate}::ExtChoiceParity::C3, {unr_crate}::ExtChoiceParity::C3),
                    ({tbl_crate}::ExtChoiceParity::C4(-10), {unr_crate}::ExtChoiceParity::C4(-10)),
                    ({tbl_crate}::ExtChoiceParity::ExtArm([1, 2, 3]), {unr_crate}::ExtChoiceParity::ExtArm([1, 2, 3])),
                ];
                for (c0, c1) in &choice_pairs {{
                    let w0 = c0.encode_pdu(&mut b0, &mut pred).unwrap();
                    let w1 = c1.encode_pdu(&mut b1, &mut pred).unwrap();
                    assert_eq!(w0, w1, "{suffix}: ExtChoiceParity Table vs Unrolled wire mismatch");
                    let mut a0 = BumpArena::new(&mut a0_mem);
                    let mut a1 = BumpArena::new(&mut a1_mem);
                    assert_eq!(*{tbl_crate}::ExtChoiceParity::decode_pdu(w0, &mut a0).unwrap(), *c0);
                    assert_eq!(*{unr_crate}::ExtChoiceParity::decode_pdu(w1, &mut a1).unwrap(), *c1);
                }}

                // 4. SignedBatchPdu (signed i8 & i16 + bool lists, empty and populated, plus range error)
                let i8_vals: &[i8] = &[-50, -49, -1, 0, 1, 25, 49, -30, 42, -50, 49, 0, 17, -17, 3, -3, 48];
                let i16_vals: &[i16] = &[-2000, -1999, -512, -1, 0, 1, 512, 999, 1000, -1234, 777, 0, -42];
                let b_vals: &[bool] = &[true, false, true, true, false, false, true, false, true, true, false];
                for &(s8, s16, sb) in &[(&[][..], &[][..], &[][..]), (i8_vals, i16_vals, b_vals)] {{
                    let v0 = {tbl_crate}::SignedBatchPdu {{ i8_list: s8, i16_list: s16, b_list: sb }};
                    let v1 = {unr_crate}::SignedBatchPdu {{ i8_list: s8, i16_list: s16, b_list: sb }};
                    let w0 = v0.encode_pdu(&mut b0, &mut pred).unwrap();
                    let w1 = v1.encode_pdu(&mut b1, &mut pred).unwrap();
                    assert_eq!(w0, w1, "{suffix}: SignedBatchPdu Table vs Unrolled wire mismatch");
                    let mut a0 = BumpArena::new(&mut a0_mem);
                    let mut a1 = BumpArena::new(&mut a1_mem);
                    assert_eq!(*{tbl_crate}::SignedBatchPdu::decode_pdu(w0, &mut a0).unwrap(), v0);
                    assert_eq!(*{unr_crate}::SignedBatchPdu::decode_pdu(w1, &mut a1).unwrap(), v1);
                }}
                let bad_s0 = {tbl_crate}::SignedBatchPdu {{ i8_list: &[-51], i16_list: &[], b_list: &[] }};
                let bad_s1 = {unr_crate}::SignedBatchPdu {{ i8_list: &[-51], i16_list: &[], b_list: &[] }};
                assert_eq!(bad_s0.encode_pdu(&mut b0, &mut pred), Err(CodecError::InvalidConstraint));
                assert_eq!(bad_s1.encode_pdu(&mut b1, &mut pred), Err(CodecError::InvalidConstraint));

                // 5. UnalignedIocPdu (3-bit offset) & AlignedIocPdu (8-bit offset) with NestedStruct + Scalar + Unknown IOC
                let ies_tbl = [
                    {tbl_crate}::IocIe {{
                        id: 1,
                        value: {tbl_crate}::IocIeValue::PayloadStruct({tbl_crate}::PayloadStruct {{ flag: true, code: -15, tag: 200 }}),
                    }},
                    {tbl_crate}::IocIe {{
                        id: 7,
                        value: {tbl_crate}::IocIeValue::PayloadScalar(-42),
                    }},
                    {tbl_crate}::IocIe {{
                        id: 99,
                        value: {tbl_crate}::IocIeValue::Unknown {{ key: 99, raw: &[0xDE, 0xAD] }},
                    }},
                ];
                let ies_unr = [
                    {unr_crate}::IocIe {{
                        id: 1,
                        value: {unr_crate}::IocIeValue::PayloadStruct({unr_crate}::PayloadStruct {{ flag: true, code: -15, tag: 200 }}),
                    }},
                    {unr_crate}::IocIe {{
                        id: 7,
                        value: {unr_crate}::IocIeValue::PayloadScalar(-42),
                    }},
                    {unr_crate}::IocIe {{
                        id: 99,
                        value: {unr_crate}::IocIeValue::Unknown {{ key: 99, raw: &[0xDE, 0xAD] }},
                    }},
                ];
                {{
                    let u0 = {tbl_crate}::UnalignedIocPdu {{ lead_bits: 0b101, ies: &ies_tbl }};
                    let u1 = {unr_crate}::UnalignedIocPdu {{ lead_bits: 0b101, ies: &ies_unr }};
                    let w0 = u0.encode_pdu(&mut b0, &mut pred).unwrap();
                    let w1 = u1.encode_pdu(&mut b1, &mut pred).unwrap();
                    assert_eq!(w0, w1, "{suffix}: UnalignedIocPdu Table vs Unrolled wire mismatch");
                    let mut a0 = BumpArena::new(&mut a0_mem);
                    let mut a1 = BumpArena::new(&mut a1_mem);
                    assert_eq!(*{tbl_crate}::UnalignedIocPdu::decode_pdu(w0, &mut a0).unwrap(), u0);
                    assert_eq!(*{unr_crate}::UnalignedIocPdu::decode_pdu(w1, &mut a1).unwrap(), u1);
                }}
                {{
                    let al0 = {tbl_crate}::AlignedIocPdu {{ lead_byte: 0xA5, ies: &ies_tbl }};
                    let al1 = {unr_crate}::AlignedIocPdu {{ lead_byte: 0xA5, ies: &ies_unr }};
                    let w0 = al0.encode_pdu(&mut b0, &mut pred).unwrap();
                    let w1 = al1.encode_pdu(&mut b1, &mut pred).unwrap();
                    assert_eq!(w0, w1, "{suffix}: AlignedIocPdu Table vs Unrolled wire mismatch");
                    let mut a0 = BumpArena::new(&mut a0_mem);
                    let mut a1 = BumpArena::new(&mut a1_mem);
                    assert_eq!(*{tbl_crate}::AlignedIocPdu::decode_pdu(w0, &mut a0).unwrap(), al0);
                    assert_eq!(*{unr_crate}::AlignedIocPdu::decode_pdu(w1, &mut a1).unwrap(), al1);
                }}
            }}
            "#
        );

        compile_and_run_driver(
            &tmp.path,
            &format!("run_stage_b_{suffix}"),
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
fn auto_only_unrolled_outlines_cold_extensions_and_respects_auto_ext_child() {
    let asn = r#"
        Auto-Cold-Outlining-Test DEFINITIONS AUTOMATIC TAGS ::= BEGIN
        ColdExtChild ::= SEQUENCE {
            payload OCTET STRING (SIZE(1..16))
        }
        SimdExtChild ::= SEQUENCE {
            a BOOLEAN,
            b INTEGER (0..7),
            c BIT STRING (SIZE(4))
        }
        AutoSeqColdExt ::= SEQUENCE {
            f1 BOOLEAN,
            f2 INTEGER (0..7),
            f3 BIT STRING (SIZE(5)),
            ...,
            ext ColdExtChild OPTIONAL
        }
        AutoSeqSimdExt ::= SEQUENCE {
            f1 BOOLEAN,
            f2 INTEGER (0..7),
            f3 BIT STRING (SIZE(5)),
            ...,
            ext SimdExtChild OPTIONAL
        }
        END
    "#;
    let schema = compile_sources(&[("auto_cold.asn", asn)], &CompilerConfig::default())
        .expect("compile auto_cold schema");
    let view = schema.tables.as_view();
    let cold_parent_tid = find_tid_by_name(&view, "AutoSeqColdExt");
    let simd_parent_tid = find_tid_by_name(&view, "AutoSeqSimdExt");
    let simd_child_tid = find_tid_by_name(&view, "SimdExtChild");
    let cold_child_tid = find_tid_by_name(&view, "ColdExtChild");

    let rlib_dir = ensure_runtime_rlibs();
    let tmp = TempDir::new("auto_cold_outlining");

    for rule in [CodegenRule::Aper, CodegenRule::Uper] {
        // Pure `unroll = auto` with ZERO `hot_types`.
        let cfg = CodegenConfig {
            rule,
            roots: vec!["AutoSeqColdExt".to_owned(), "AutoSeqSimdExt".to_owned()],
            profile: CodegenProfile::default(),
            no_std_header: true,
        };
        let plan = plan_codegen(&view, &cfg).expect("plan auto");
        assert!(plan.decisions.is_auto_unrolled(cold_parent_tid));
        assert!(!plan.decisions.is_hot(cold_parent_tid));
        assert!(plan.decisions.is_auto_unrolled(simd_parent_tid));
        assert!(!plan.decisions.is_hot(simd_parent_tid));
        assert!(plan.decisions.is_auto_unrolled(simd_child_tid));
        assert_eq!(plan.decisions.tier_of(cold_child_tid), ExecTier::TableVm);

        let generated = generate_rust(&view, &cfg).expect("generate auto");
        let cold_impl = extract_impl_block(&generated.source, "AutoSeqColdExt");
        assert!(
            cold_impl.contains("__decode_extensions_cold")
                && cold_impl.contains("__encode_extensions_cold"),
            "AUTO-only AutoSeqColdExt ({rule:?}) must outline cold extensions:\n{cold_impl}"
        );
        let simd_impl = extract_impl_block(&generated.source, "AutoSeqSimdExt");
        assert!(
            !simd_impl.contains("__decode_extensions_cold")
                && !simd_impl.contains("__encode_extensions_cold"),
            "AUTO-only AutoSeqSimdExt ({rule:?}) has an AUTO extension child and must NOT outline:\n{simd_impl}"
        );

        // Verify generated code compiles cleanly under `-O3 -D warnings`.
        let suffix = rule.as_str();
        compile_generated_lib_opt3(
            &tmp.path,
            &format!("auto_cold_{suffix}"),
            &generated.source,
            rule,
            &rlib_dir,
        );
    }
}

#[test]
fn open_type_enum_inline_policy_respects_hot_vs_auto() {
    let asn = r#"
        OpenType-Inline-Policy-Test DEFINITIONS AUTOMATIC TAGS ::= BEGIN
        MY-IE ::= CLASS {
            &id    INTEGER (0..255) UNIQUE,
            &Value
        } WITH SYNTAX {
            &Value IDENTIFIED BY &id
        }

        IeSet MY-IE ::= {
            { INTEGER (0..15) IDENTIFIED BY 1 } |
            { BOOLEAN         IDENTIFIED BY 2 } |
            { INTEGER (0..31) IDENTIFIED BY 3 },
            ...
        }

        HotMsg ::= SEQUENCE {
            id    MY-IE.&id({IeSet}),
            value MY-IE.&Value({IeSet}{@id})
        }

        AutoMsg ::= SEQUENCE {
            f1    BOOLEAN,
            f2    INTEGER (0..7),
            id    MY-IE.&id({IeSet}),
            value MY-IE.&Value({IeSet}{@id})
        }
        END
    "#;
    let schema = compile_sources(&[("ot_policy.asn", asn)], &CompilerConfig::default())
        .expect("compile ot_policy schema");
    let view = schema.tables.as_view();

    for rule in [CodegenRule::Aper, CodegenRule::Uper] {
        let cfg = CodegenConfig {
            rule,
            roots: vec!["HotMsg".to_owned(), "AutoMsg".to_owned()],
            profile: CodegenProfile {
                hot_types: vec!["HotMsg".to_owned()],
                hot_depth: 2,
                ..CodegenProfile::default()
            },
            no_std_header: true,
        };
        let generated = generate_rust(&view, &cfg).expect("generate ot_policy");
        let hot_impl = extract_impl_block(&generated.source, "HotMsgValue");
        let auto_impl = extract_impl_block(&generated.source, "AutoMsgValue");
        assert!(
            hot_impl.contains("#[inline(always)]"),
            "HOT OpenTypeEnum ({rule:?}) must keep #[inline(always)] for 1-to-1 caller inlining:\n{hot_impl}"
        );
        assert!(
            !auto_impl.contains("#[inline(always)]"),
            "Non-HOT OpenTypeEnum ({rule:?}) must NOT use #[inline(always)]:\n{auto_impl}"
        );
    }
}

#[test]
fn e2e_unrolled_seq_structural_opt_2a_2b_2c_2d_bit_exact() {
    let asn = r#"
        Rank2-Seq-Opt-Test DEFINITIONS AUTOMATIC TAGS ::= BEGIN

        FlagSupported ::= ENUMERATED { supported }
        MimoCap ::= ENUMERATED { twoLayers, fourLayers, eightLayers }
        CsiProc ::= ENUMERATED { n1, n3, n4 }
        CaBwClass ::= ENUMERATED { a, b, c, d, e, f, ..., g }
        CaBwClassFast ::= ENUMERATED { a, b, c, d, e, f, ... }

        FeatureSetLike ::= SEQUENCE {
            fourLayer FlagSupported OPTIONAL,
            mimo      MimoCap       OPTIONAL,
            csi       CsiProc       OPTIONAL
        }

        SparseExtLike ::= SEQUENCE {
            flagA     FlagSupported OPTIONAL,
            nullFlag  NULL          OPTIONAL,
            valA      INTEGER (0..15) OPTIONAL,
            valB      MimoCap       OPTIONAL,
            ...,
            extVal    INTEGER (0..7) OPTIONAL
        }

        CaMimoLike ::= SEQUENCE {
            bwClass   CaBwClass,
            mimo      MimoCap       OPTIONAL,
            fourLayer FlagSupported OPTIONAL,
            ccList    SEQUENCE (SIZE (1..32)) OF FeatureSetLike
        }

        CaMimoFastLike ::= SEQUENCE {
            bwClass   CaBwClassFast,
            mimo      MimoCap       OPTIONAL
        }

        BandCombLike ::= SEQUENCE {
            fallback  FlagSupported OPTIONAL,
            items     SEQUENCE (SIZE (1..64)) OF INTEGER (1..256),
            tag       BIT STRING (SIZE (5)) OPTIONAL
        }

        END
    "#;

    let schema = compile_sources(&[("rank2_opt.asn", asn)], &CompilerConfig::default())
        .expect("compile rank2_opt schema");
    let view = schema.tables.as_view();
    let rlib_dir = ensure_runtime_rlibs();
    let tmp = TempDir::new("rank2_seq_opt");

    let roots = vec![
        "FeatureSetLike".to_owned(),
        "SparseExtLike".to_owned(),
        "CaMimoLike".to_owned(),
        "CaMimoFastLike".to_owned(),
        "BandCombLike".to_owned(),
    ];

    for rule in [CodegenRule::Aper, CodegenRule::Uper] {
        let prefix = rule.as_str();
        let tbl_cfg = CodegenConfig {
            rule,
            roots: roots.clone(),
            profile: CodegenProfile::pure_table(),
            no_std_header: true,
        };
        let unr_cfg = CodegenConfig {
            rule,
            roots: roots.clone(),
            profile: CodegenProfile::full_unroll(),
            no_std_header: true,
        };
        let gen_tbl = generate_rust(&view, &tbl_cfg).expect("generate table");
        let gen_unr = generate_rust(&view, &unr_cfg).expect("generate unrolled");

        // Verify 2A & 2B fire on both APER and UPER.
        let fs_impl = extract_impl_block(&gen_unr.source, "FeatureSetLike");
        assert!(
            fs_impl.contains("AsnOpt::write_flag_at")
                && fs_impl.contains("if (preamble & 0x3u64) == 0"),
            "FeatureSetLike ({rule:?}) must use 2A write_flag_at + 2B fast-skip:\n{fs_impl}"
        );
        let sp_impl = extract_impl_block(&gen_unr.source, "SparseExtLike");
        assert!(
            sp_impl.contains("AsnOpt::write_flag_at")
                && sp_impl.contains("if (preamble & 0x3u64) == 0"),
            "SparseExtLike ({rule:?}) must use 2A write_flag_at (enum + NULL) + 2B fast-skip masking off ext bit:\n{sp_impl}"
        );

        // Verify 2C & 2D fire specifically on UPER.
        if rule == CodegenRule::Uper {
            assert!(
                fs_impl.contains("if (preamble & 0x3u64) != 0")
                    && fs_impl.contains("writer.write_bits(__w, __n)?"),
                "FeatureSetLike (Uper) must fuse 2B+2C into 1 write_bits(__w, __n):\n{fs_impl}"
            );
            let cm_impl = extract_impl_block(&gen_unr.source, "CaMimoLike");
            assert!(
                cm_impl.contains("reader.read_prefix_and_ext_zero_bits(2, 3)?")
                    && cm_impl.contains(".__root_index()")
                    && cm_impl.contains("writer.write_bits(__w, __n)?"),
                "CaMimoLike (Uper) must use 2D read_prefix_and_ext_zero_bits + 2C packed ext-enum & SeqOf len:\n{cm_impl}"
            );
            let cmf_impl = extract_impl_block(&gen_unr.source, "CaMimoFastLike");
            assert!(
                cmf_impl.contains("reader.read_prefix_and_ext_zero_bits(1, 3)?")
                    && cmf_impl.contains(".cast::<u16>().write(__r as u16)")
                    && cmf_impl.contains(".__root_index()"),
                "CaMimoFastLike (Uper) must use zero-jump-table fast_ext_enum u16 discriminant write:\n{cmf_impl}"
            );
            let bc_impl = extract_impl_block(&gen_unr.source, "BandCombLike");
            assert!(
                bc_impl.contains("reader.read_bits(8)?")
                    && bc_impl.contains("writer.write_bits(__w, 8)?"),
                "BandCombLike (Uper) must fuse 2-bit preamble + 6-bit SeqOf len across 2A field into 8 bits:\n{bc_impl}"
            );
        }

        let c_tbl = format!("r2_tbl_{prefix}");
        let c_unr = format!("r2_unr_{prefix}");
        let lib_tbl = compile_generated_lib(&tmp.path, &c_tbl, &gen_tbl.source, rule, &rlib_dir);
        let lib_unr = compile_generated_lib(&tmp.path, &c_unr, &gen_unr.source, rule, &rlib_dir);

        let codec_crate = match rule {
            CodegenRule::Aper => "vasn_codec_aper",
            CodegenRule::Uper => "vasn_codec_uper",
        };
        let harness = format!(
            r#"
use {codec_crate}::{{AsnOpt, BumpArena, CodecError, OpenTypeLenPredictor}};

fn main() {{
    let mut pred = OpenTypeLenPredictor::new();

    // 1. FeatureSetLike: all 8 presence combinations (including all-None and only-2A-present).
    for f0 in [false, true] {{
        for f1 in [None, Some({c_unr}::MimoCap::TwoLayers), Some({c_unr}::MimoCap::EightLayers)] {{
            for f2 in [None, Some({c_unr}::CsiProc::N1), Some({c_unr}::CsiProc::N4)] {{
                let msg_u = {c_unr}::FeatureSetLike {{
                    four_layer: if f0 {{ AsnOpt::Some({c_unr}::FlagSupported::Supported) }} else {{ AsnOpt::None }},
                    mimo: match f1 {{ Some(v) => AsnOpt::Some(v), None => AsnOpt::None }},
                    csi: match f2 {{ Some(v) => AsnOpt::Some(v), None => AsnOpt::None }},
                }};
                let mut b_u = [0u8; 64];
                let enc_u = msg_u.encode_pdu(&mut b_u, &mut pred).unwrap();

                let mut mem_t = [0u8; 256];
                let mut a_t = BumpArena::new(&mut mem_t);
                let dec_t = {c_tbl}::FeatureSetLike::decode_pdu(enc_u, &mut a_t).unwrap();
                let mut b_t = [0u8; 64];
                let enc_t = dec_t.encode_pdu(&mut b_t, &mut pred).unwrap();
                assert_eq!(enc_u, enc_t, "FeatureSetLike table/unrolled wire mismatch");

                let mut mem_u = [0u8; 256];
                let mut a_u = BumpArena::new(&mut mem_u);
                let dec_u = {c_unr}::FeatureSetLike::decode_pdu(enc_t, &mut a_u).unwrap();
                assert_eq!(*dec_u, msg_u, "FeatureSetLike roundtrip mismatch");
            }}
        }}
    }}

    // 2. SparseExtLike: all-None, only 2A flags + extension present, full present.
    for &(fa, nf, va, vb, ev) in &[
        (false, false, None, None, None),
        (true, false, None, None, None),
        (false, true, None, None, Some(5u8)),
        (true, true, None, None, Some(7u8)),
        (true, true, Some(15u8), Some(2u8), Some(0u8)),
        (false, false, Some(3u8), None, None),
    ] {{
        let msg_u = {c_unr}::SparseExtLike {{
            flag_a: if fa {{ AsnOpt::Some({c_unr}::FlagSupported::Supported) }} else {{ AsnOpt::None }},
            null_flag: if nf {{ AsnOpt::Some(()) }} else {{ AsnOpt::None }},
            val_a: match va {{ Some(v) => AsnOpt::Some(v), None => AsnOpt::None }},
            val_b: match vb {{
                Some(0) => AsnOpt::Some({c_unr}::MimoCap::TwoLayers),
                Some(1) => AsnOpt::Some({c_unr}::MimoCap::FourLayers),
                Some(_) => AsnOpt::Some({c_unr}::MimoCap::EightLayers),
                None => AsnOpt::None,
            }},
            ext_val: match ev {{ Some(v) => AsnOpt::Some(v), None => AsnOpt::None }},
        }};
        let mut b_u = [0u8; 64];
        let enc_u = msg_u.encode_pdu(&mut b_u, &mut pred).unwrap();

        let mut mem_t = [0u8; 256];
        let mut a_t = BumpArena::new(&mut mem_t);
        let dec_t = {c_tbl}::SparseExtLike::decode_pdu(enc_u, &mut a_t).unwrap();
        let mut b_t = [0u8; 64];
        let enc_t = dec_t.encode_pdu(&mut b_t, &mut pred).unwrap();
        assert_eq!(enc_u, enc_t, "SparseExtLike table/unrolled wire mismatch");

        let mut mem_u = [0u8; 256];
        let mut a_u = BumpArena::new(&mut mem_u);
        let dec_u = {c_unr}::SparseExtLike::decode_pdu(enc_t, &mut a_u).unwrap();
        assert_eq!(*dec_u, msg_u, "SparseExtLike roundtrip mismatch");
    }}

    // 3. CaMimoLike: root enum variants, known extension variant G, unknown extension variant UnknownExt(9).
    let cc_items = [
        {c_unr}::FeatureSetLike {{
            four_layer: AsnOpt::None,
            mimo: AsnOpt::None,
            csi: AsnOpt::None,
        }},
        {c_unr}::FeatureSetLike {{
            four_layer: AsnOpt::Some({c_unr}::FlagSupported::Supported),
            mimo: AsnOpt::Some({c_unr}::MimoCap::FourLayers),
            csi: AsnOpt::Some({c_unr}::CsiProc::N3),
        }},
    ];
    for bw in [
        {c_unr}::CaBwClass::A,
        {c_unr}::CaBwClass::F,
        {c_unr}::CaBwClass::G,
        {c_unr}::CaBwClass::UnknownExt(9),
    ] {{
        for mimo_present in [false, true] {{
            for fl_present in [false, true] {{
                let msg_u = {c_unr}::CaMimoLike {{
                    bw_class: bw,
                    mimo: if mimo_present {{ AsnOpt::Some({c_unr}::MimoCap::FourLayers) }} else {{ AsnOpt::None }},
                    four_layer: if fl_present {{ AsnOpt::Some({c_unr}::FlagSupported::Supported) }} else {{ AsnOpt::None }},
                    cc_list: &cc_items,
                }};
                let mut b_u = [0u8; 128];
                let enc_u = msg_u.encode_pdu(&mut b_u, &mut pred).unwrap();

                let mut mem_t = [0u8; 512];
                let mut a_t = BumpArena::new(&mut mem_t);
                let dec_t = {c_tbl}::CaMimoLike::decode_pdu(enc_u, &mut a_t).unwrap();
                let mut b_t = [0u8; 128];
                let enc_t = dec_t.encode_pdu(&mut b_t, &mut pred).unwrap();
                assert_eq!(enc_u, enc_t, "CaMimoLike table/unrolled wire mismatch for {{bw:?}}");

                let mut mem_u = [0u8; 512];
                let mut a_u = BumpArena::new(&mut mem_u);
                let dec_u = {c_unr}::CaMimoLike::decode_pdu(enc_t, &mut a_u).unwrap();
                assert_eq!(*dec_u, msg_u, "CaMimoLike roundtrip mismatch for {{bw:?}}");
            }}
        }}
    }}

    // 3b. CaMimoFastLike: fast_ext_enum (`#[repr(C, u16)]`, zero known ext variants) root + UnknownExt.
    for bw in [
        {c_unr}::CaBwClassFast::A,
        {c_unr}::CaBwClassFast::D,
        {c_unr}::CaBwClassFast::F,
        {c_unr}::CaBwClassFast::UnknownExt(0),
        {c_unr}::CaBwClassFast::UnknownExt(77),
    ] {{
        for mimo in [AsnOpt::None, AsnOpt::Some({c_unr}::MimoCap::EightLayers)] {{
            let msg_u = {c_unr}::CaMimoFastLike {{ bw_class: bw, mimo }};
            let mut b_u = [0u8; 64];
            let enc_u = msg_u.encode_pdu(&mut b_u, &mut pred).unwrap();

            let mut mem_t = [0u8; 256];
            let mut a_t = BumpArena::new(&mut mem_t);
            let dec_t = {c_tbl}::CaMimoFastLike::decode_pdu(enc_u, &mut a_t).unwrap();
            let mut b_t = [0u8; 64];
            let enc_t = dec_t.encode_pdu(&mut b_t, &mut pred).unwrap();
            assert_eq!(enc_u, enc_t, "CaMimoFastLike table/unrolled wire mismatch for {{bw:?}}");

            let mut mem_u = [0u8; 256];
            let mut a_u = BumpArena::new(&mut mem_u);
            let dec_u = {c_unr}::CaMimoFastLike::decode_pdu(enc_t, &mut a_u).unwrap();
            assert_eq!(*dec_u, msg_u, "CaMimoFastLike roundtrip mismatch for {{bw:?}}");
        }}
    }}

    // 4. BandCombLike: fused 2-bit preamble + 6-bit SeqOf length across 2A field, plus fixed bitstring masking.
    let items_slice = [1u16, 42, 256];
    for fb in [false, true] {{
        for tag in [AsnOpt::None, AsnOpt::Some(0b10101u8)] {{
            let msg_u = {c_unr}::BandCombLike {{
                fallback: if fb {{ AsnOpt::Some({c_unr}::FlagSupported::Supported) }} else {{ AsnOpt::None }},
                items: &items_slice,
                tag,
            }};
            let mut b_u = [0u8; 128];
            let enc_u = msg_u.encode_pdu(&mut b_u, &mut pred).unwrap();

            let mut mem_t = [0u8; 512];
            let mut a_t = BumpArena::new(&mut mem_t);
            let dec_t = {c_tbl}::BandCombLike::decode_pdu(enc_u, &mut a_t).unwrap();
            let mut b_t = [0u8; 128];
            let enc_t = dec_t.encode_pdu(&mut b_t, &mut pred).unwrap();
            assert_eq!(enc_u, enc_t, "BandCombLike table/unrolled wire mismatch");

            let mut mem_u = [0u8; 512];
            let mut a_u = BumpArena::new(&mut mem_u);
            let dec_u = {c_unr}::BandCombLike::decode_pdu(enc_t, &mut a_u).unwrap();
            assert_eq!(*dec_u, msg_u, "BandCombLike roundtrip mismatch");
        }}
    }}

    // 5. Out-of-range constraint check on empty SeqOf must return InvalidConstraint.
    let bad_bc = {c_unr}::BandCombLike {{
        fallback: AsnOpt::None,
        items: &[],
        tag: AsnOpt::None,
    }};
    let mut bad_buf = [0u8; 32];
    assert_eq!(bad_bc.encode_pdu(&mut bad_buf, &mut pred), Err(CodecError::InvalidConstraint));
}}
"#
        );

        compile_and_run_driver(
            &tmp.path,
            &format!("r2_harness_{prefix}"),
            &harness,
            rule,
            &rlib_dir,
            &[
                (c_tbl.as_str(), lib_tbl.as_path()),
                (c_unr.as_str(), lib_unr.as_path()),
            ],
        );
    }
}

#[test]
fn e2e_non_ext_enum_direct_discriminant_decode_u8_u16_aper_and_uper() {
    let make_items = |n: usize| -> String {
        (0..n)
            .map(|i| format!("v{i}"))
            .collect::<Vec<_>>()
            .join(", ")
    };
    let e65 = make_items(65);
    let e256 = make_items(256);
    let e257 = make_items(257);
    let asn = format!(
        r#"
        NonExtEnumDirectMod DEFINITIONS AUTOMATIC TAGS ::= BEGIN
        Enum2   ::= ENUMERATED {{ v0, v1 }}
        Enum3   ::= ENUMERATED {{ v0, v1, v2 }}
        Enum65  ::= ENUMERATED {{ {e65} }}
        Enum256 ::= ENUMERATED {{ {e256} }}
        Enum257 ::= ENUMERATED {{ {e257} }}

        FbwEnumBox ::= SEQUENCE {{
            e2  Enum2,
            e3  Enum3,
            e65 Enum65
        }}

        Prefix2DEnumBox ::= SEQUENCE {{
            e3  Enum3,
            opt BOOLEAN OPTIONAL
        }}

        DirectEnumBox ::= SEQUENCE {{
            e2   Enum2,
            e3   Enum3,
            e65  Enum65,
            e256 Enum256,
            e257 Enum257
        }}
        END
        "#
    );

    let schema = compile_sources(&[("non_ext_enum.asn", &asn)], &CompilerConfig::default())
        .expect("compile non_ext_enum schema");
    let view = schema.tables.as_view();
    let rlib_dir = ensure_runtime_rlibs();
    let tmp = TempDir::new("non_ext_enum_direct");

    let roots = vec![
        "Enum3".to_owned(),
        "Enum65".to_owned(),
        "Enum257".to_owned(),
        "FbwEnumBox".to_owned(),
        "Prefix2DEnumBox".to_owned(),
        "DirectEnumBox".to_owned(),
    ];

    for rule in [CodegenRule::Aper, CodegenRule::Uper] {
        let prefix = rule.as_str();
        let cfg_tbl = CodegenConfig {
            rule,
            roots: roots.clone(),
            profile: CodegenProfile {
                unroll: UnrollPolicy::None,
                ..CodegenProfile::default()
            },
            no_std_header: true,
        };
        let cfg_unr = CodegenConfig {
            rule,
            roots: roots.clone(),
            profile: CodegenProfile {
                unroll: UnrollPolicy::All,
                ..CodegenProfile::default()
            },
            no_std_header: true,
        };
        let gen_tbl = generate_rust(&view, &cfg_tbl).expect("generate table");
        let gen_unr = generate_rust(&view, &cfg_unr).expect("generate unrolled");

        let extract_enum_codec_impl = |src: &str, ename: &str| -> String {
            let needle = format!("impl {ename} {{");
            for (pos, _) in src.match_indices(&needle) {
                let tail = &src[pos..];
                let end = tail.find("\n}\n").map_or(tail.len(), |e| e + 3);
                let blk = &tail[..end];
                if blk.contains("fn decode") {
                    return blk.to_owned();
                }
            }
            panic!("missing codec impl block for {ename}");
        };

        // Verify direct discriminant decode (zero per-variant match arms) across u8 & u16 enums,
        // FixedBitWindow, and UPER 2D DecodePrefixItem::NonExtEnum.
        for ename in ["Enum2", "Enum3", "Enum65", "Enum256"] {
            let blk = extract_enum_codec_impl(&gen_unr.source, ename);
            assert!(
                blk.contains("cast::<u8>().write(__r as u8)")
                    && !blk.contains("EnumIndex::Root(0) =>"),
                "{ename} ({rule:?}) must use direct u8 discriminant write:\n{blk}"
            );
        }
        let e257_blk = extract_enum_codec_impl(&gen_unr.source, "Enum257");
        assert!(
            e257_blk.contains("cast::<u16>().write(__r as u16)")
                && !e257_blk.contains("EnumIndex::Root(0) =>"),
            "Enum257 ({rule:?}) must use direct u16 discriminant write:\n{e257_blk}"
        );
        let fbw_blk = extract_impl_block(&gen_unr.source, "FbwEnumBox");
        assert!(
            fbw_blk.contains("MaybeUninit::<Enum65>::uninit()")
                && !fbw_blk.contains("64 => Enum65::V64"),
            "FbwEnumBox ({rule:?}) must decode FixedBitWindow enums via direct discriminant write:\n{fbw_blk}"
        );
        if rule == CodegenRule::Uper {
            let p2d_blk = extract_impl_block(&gen_unr.source, "Prefix2dEnumBox");
            assert!(
                p2d_blk.contains(".cast::<u8>().write(__r as u8)")
                    && !p2d_blk.contains("2 => Enum3::V2"),
                "Prefix2dEnumBox (UPER) must decode 2D NonExtEnum via direct discriminant write:\n{p2d_blk}"
            );
        }

        let c_tbl = format!("ne_enum_{prefix}_tbl");
        let c_unr = format!("ne_enum_{prefix}_unr");
        let lib_tbl = compile_generated_lib(&tmp.path, &c_tbl, &gen_tbl.source, rule, &rlib_dir);
        let lib_unr = compile_generated_lib(&tmp.path, &c_unr, &gen_unr.source, rule, &rlib_dir);

        let codec_crate = match rule {
            CodegenRule::Aper => "vasn_codec_aper",
            CodegenRule::Uper => "vasn_codec_uper",
        };
        let is_uper = rule == CodegenRule::Uper;
        let harness = format!(
            r#"
use {codec_crate}::{{AsnOpt, BitReader, BitWriter, BumpArena, CodecError, OpenTypeLenPredictor}};

fn main() {{
    let mut pred = OpenTypeLenPredictor::new();

    // 1. DirectEnumBox: u8 (2, 3, 65, 256) + u16 (257) boundary values round-trip & Table/Unrolled parity.
    let cases = [
        ({c_unr}::Enum2::V0, {c_unr}::Enum3::V0, {c_unr}::Enum65::V0,  {c_unr}::Enum256::V0,   {c_unr}::Enum257::V0),
        ({c_unr}::Enum2::V1, {c_unr}::Enum3::V1, {c_unr}::Enum65::V31, {c_unr}::Enum256::V127, {c_unr}::Enum257::V255),
        ({c_unr}::Enum2::V1, {c_unr}::Enum3::V2, {c_unr}::Enum65::V64, {c_unr}::Enum256::V255, {c_unr}::Enum257::V256),
    ];
    for (e2, e3, e65, e256, e257) in cases {{
        let msg = {c_unr}::DirectEnumBox {{ e2, e3, e65, e256, e257 }};
        let mut b_u = [0u8; 32];
        let enc_u = msg.encode_pdu(&mut b_u, &mut pred).unwrap();

        let mut mem_t = [0u8; 128];
        let mut a_t = BumpArena::new(&mut mem_t);
        let dec_t = {c_tbl}::DirectEnumBox::decode_pdu(enc_u, &mut a_t).unwrap();
        let mut b_t = [0u8; 32];
        let enc_t = dec_t.encode_pdu(&mut b_t, &mut pred).unwrap();
        assert_eq!(enc_u, enc_t, "DirectEnumBox Table/Unrolled wire mismatch");

        let mut mem_u = [0u8; 128];
        let mut a_u = BumpArena::new(&mut mem_u);
        let dec_u = {c_unr}::DirectEnumBox::decode_pdu(enc_t, &mut a_u).unwrap();
        assert_eq!(*dec_u, msg, "DirectEnumBox roundtrip mismatch");
    }}

    // 2. FbwEnumBox (FixedBitWindow): round-trip + invalid out-of-range enum index rejection.
    for (e2, e3, e65) in [
        ({c_unr}::Enum2::V0, {c_unr}::Enum3::V0, {c_unr}::Enum65::V0),
        ({c_unr}::Enum2::V1, {c_unr}::Enum3::V2, {c_unr}::Enum65::V64),
    ] {{
        let msg = {c_unr}::FbwEnumBox {{ e2, e3, e65 }};
        let mut b_u = [0u8; 16];
        let enc_u = msg.encode_pdu(&mut b_u, &mut pred).unwrap();

        let mut mem_t = [0u8; 64];
        let mut a_t = BumpArena::new(&mut mem_t);
        let dec_t = {c_tbl}::FbwEnumBox::decode_pdu(enc_u, &mut a_t).unwrap();
        let mut b_t = [0u8; 16];
        let enc_t = dec_t.encode_pdu(&mut b_t, &mut pred).unwrap();
        assert_eq!(enc_u, enc_t, "FbwEnumBox Table/Unrolled wire mismatch");

        let mut mem_u = [0u8; 64];
        let mut a_u = BumpArena::new(&mut mem_u);
        let dec_u = {c_unr}::FbwEnumBox::decode_pdu(enc_t, &mut a_u).unwrap();
        assert_eq!(*dec_u, msg, "FbwEnumBox roundtrip mismatch");
    }}

    // Invalid e3 = 3 (0b11) in FbwEnumBox must return InvalidEnumIndex on both APER and UPER.
    {{
        let mut raw = [0u8; 4];
        let mut w = BitWriter::new(&mut raw);
        w.write_bits(0, 1).unwrap(); // e2 = 0
        w.write_bits(3, 2).unwrap(); // e3 = 3 (invalid!)
        w.write_bits(0, 7).unwrap(); // e65 = 0
        let bytes = w.finish_bytes().unwrap();
        let mut mem = [0u8; 64];
        let mut a = BumpArena::new(&mut mem);
        assert_eq!(
            {c_unr}::FbwEnumBox::decode_pdu(bytes, &mut a),
            Err(CodecError::InvalidEnumIndex)
        );
    }}

    // Invalid e65 = 65 (0b1000001) in FbwEnumBox must return InvalidEnumIndex on both APER and UPER.
    {{
        let mut raw = [0u8; 4];
        let mut w = BitWriter::new(&mut raw);
        w.write_bits(1, 1).unwrap();  // e2 = 1
        w.write_bits(2, 2).unwrap();  // e3 = 2
        w.write_bits(65, 7).unwrap(); // e65 = 65 (invalid!)
        let bytes = w.finish_bytes().unwrap();
        let mut mem = [0u8; 64];
        let mut a = BumpArena::new(&mut mem);
        assert_eq!(
            {c_unr}::FbwEnumBox::decode_pdu(bytes, &mut a),
            Err(CodecError::InvalidEnumIndex)
        );
    }}

    // 3. Prefix2dEnumBox (UPER 2D NonExtEnum + APER round-trip).
    for opt in [AsnOpt::None, AsnOpt::Some(true)] {{
        for e3 in [{c_unr}::Enum3::V0, {c_unr}::Enum3::V1, {c_unr}::Enum3::V2] {{
            let msg = {c_unr}::Prefix2dEnumBox {{ opt, e3 }};
            let mut b_u = [0u8; 16];
            let enc_u = msg.encode_pdu(&mut b_u, &mut pred).unwrap();
            let mut mem_u = [0u8; 64];
            let mut a_u = BumpArena::new(&mut mem_u);
            let dec_u = {c_unr}::Prefix2dEnumBox::decode_pdu(enc_u, &mut a_u).unwrap();
            assert_eq!(*dec_u, msg);
        }}
    }}

    // 4. Out-of-range standalone Enum3 / Enum65 / Enum257 and 2D Prefix2dEnumBox checks.
    if {is_uper} {{
        // Standalone Enum3 = 3 -> InvalidEnumIndex
        let mut mem = [0u8; 64];
        let mut a = BumpArena::new(&mut mem);
        let mut r = BitReader::new(&[0b1100_0000]);
        assert_eq!({c_unr}::Enum3::decode(&mut r, &mut a), Err(CodecError::InvalidEnumIndex));

        // Standalone Enum65 = 65 -> InvalidEnumIndex
        let mut r65 = BitReader::new(&[65u8 << 1]);
        assert_eq!({c_unr}::Enum65::decode(&mut r65, &mut a), Err(CodecError::InvalidEnumIndex));

        // Standalone Enum257 = 257 (9 bits: 0b100000001) -> InvalidEnumIndex
        let mut b257 = [0u8; 4];
        let mut w257 = BitWriter::new(&mut b257);
        w257.write_bits(257, 9).unwrap();
        let bytes257 = w257.finish_bytes().unwrap();
        let mut r257 = BitReader::new(bytes257);
        assert_eq!({c_unr}::Enum257::decode(&mut r257, &mut a), Err(CodecError::InvalidEnumIndex));

        // 2D Prefix2dEnumBox with opt=None (0) + e3=3 (11) -> InvalidEnumIndex
        let mut bp = [0u8; 4];
        let mut wp = BitWriter::new(&mut bp);
        wp.write_bits(0, 1).unwrap();
        wp.write_bits(3, 2).unwrap();
        let bytes_p = wp.finish_bytes().unwrap();
        assert_eq!(
            {c_unr}::Prefix2dEnumBox::decode_pdu(bytes_p, &mut a),
            Err(CodecError::InvalidEnumIndex)
        );
    }} else {{
        // APER standalone Enum3 = 3 / Enum65 = 65 / Enum257 = 257 rejected cleanly (matching TableVm).
        let mut mem = [0u8; 64];
        let mut a = BumpArena::new(&mut mem);
        let mut r3 = BitReader::new(&[0b1100_0000]);
        assert!({c_unr}::Enum3::decode(&mut r3, &mut a).is_err());
        let mut r65 = BitReader::new(&[65u8 << 1]);
        assert!({c_unr}::Enum65::decode(&mut r65, &mut a).is_err());
        // APER range 257 -> length-of-length 1 bit (1 => 2 octets) + aligned u16 = 257 (invalid!)
        let mut r257 = BitReader::new(&[0x80, 0x01, 0x01]);
        assert!({c_unr}::Enum257::decode(&mut r257, &mut a).is_err());
    }}
}}
"#
        );

        compile_and_run_driver(
            &tmp.path,
            &format!("ne_enum_harness_{prefix}"),
            &harness,
            rule,
            &rlib_dir,
            &[
                (c_tbl.as_str(), lib_tbl.as_path()),
                (c_unr.as_str(), lib_unr.as_path()),
            ],
        );
    }
}


