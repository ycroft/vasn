#![allow(unused_imports)]
use crate::*;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Once;
use std::sync::atomic::{AtomicU64, Ordering};

use vasn_compiler::codegen::{SimdPatternKind, UnrollReason};
use vasn_compiler::{
    CodegenConfig, CodegenRule, CompilerConfig, CodegenProfile, UnrollPolicy, compile_files, compile_sources,
    generate_rust, plan_codegen,
};
use vasn_ir::EmitMode;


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

    // 1. Default SIMD-first (`unroll = auto`, empty `hot_types`):
    let simd_cfg = CodegenConfig {
        rule: CodegenRule::Uper,
        roots: roots.clone(),
        profile: CodegenProfile::default(),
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
            plan.emit_mode_of(tid),
            EmitMode::Unrolled,
            "{label} must be promoted to Unrolled via BatchStruct SIMD"
        );
        assert!(
            plan.is_auto_unrolled(tid) && !plan.is_hot(tid),
            "{label} must have UnrollReason::AUTO without HOT"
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
        profile: CodegenProfile::pure_table(),
        no_std_header: true,
    };
    let unr_cfg = CodegenConfig {
        rule: CodegenRule::Uper,
        roots,
        profile: CodegenProfile::full_unroll(),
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
            profile: CodegenProfile::default(), // unroll = auto, hot_types = []
            no_std_header: true,
        };
        let plan = plan_codegen(&hview, &simd_cfg).expect("plan HybridSparseConfig");
        assert_eq!(plan.emit_mode_of(htid), EmitMode::Unrolled);
        assert!(plan.is_auto_unrolled(htid) && !plan.is_hot(htid));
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
            profile: CodegenProfile::pure_table(),
            no_std_header: true,
        };
        let unr_cfg = CodegenConfig {
            rule,
            roots: vec!["HybridSparseConfig".to_owned()],
            profile: CodegenProfile::full_unroll(),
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
                    let v1 = make_cfg!({c_simd}, AsnOpt, AsnOpt::some, AsnOpt::none(), mode);
                    let v2 = make_cfg!({c_unr}, AsnOpt, AsnOpt::some, AsnOpt::none(), mode);

                    let w0 = v0.encode_pdu(&mut b0, &mut pred).unwrap();
                    let w1 = v1.encode_pdu(&mut b1, &mut pred).unwrap();
                    let w2 = v2.encode_pdu(&mut b2, &mut pred).unwrap();
                    assert_eq!(w0, w1, "Table vs SIMD mismatch mode={{mode}}");
                    assert_eq!(w1, w2, "SIMD vs Unrolled mismatch mode={{mode}}");

                    let mut a0 = BumpArena::new(&mut a0_mem);
                    let mut a1 = BumpArena::new(&mut a1_mem);
                    let mut a2 = BumpArena::new(&mut a2_mem);
                    assert_eq!(*{c_tbl}::HybridSparseConfig::decode_pdu(w0, &mut a0).unwrap(), v0);
                    assert_eq!(*{c_simd}::HybridSparseConfig::decode_pdu(w1, &mut a1).unwrap(), v1);
                    assert_eq!(*{c_unr}::HybridSparseConfig::decode_pdu(w2, &mut a2).unwrap(), v2);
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
        profile: CodegenProfile::default(),
        no_std_header: true,
    };
    let cold_plan = plan_codegen(&wview, &cold_cfg).expect("plan wide cold");
    assert_eq!(cold_plan.emit_mode_of(wtid), EmitMode::Table);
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
        profile: CodegenProfile {
            hot_types: vec!["WideSparseConfig".to_owned()],
            ..CodegenProfile::default()
        },
        no_std_header: true,
    };
    let hot_plan = plan_codegen(&wview, &hot_cfg).expect("plan wide hot");
    assert_eq!(hot_plan.emit_mode_of(wtid), EmitMode::Unrolled);
    assert!(hot_plan.is_hot(wtid) && hot_plan.is_auto_unrolled(wtid));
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
        init_none_hot.push_str(&format!("f{idx}: AsnOpt::none(), "));
        init_all_tbl.push_str(&format!("f{idx}: AsnOpt::some({v}), "));
        init_all_hot.push_str(&format!("f{idx}: AsnOpt::some({v}), "));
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
            sparse_hot.f0 = AsnOpt::some(11);
            sparse_hot.f35 = AsnOpt::some(123);
            sparse_hot.f71 = AsnOpt::some(250);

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
                assert_eq!(&*wide_sp_tbl::WideSparseConfig::decode_pdu(w0, &mut a0).unwrap(), v0);
                assert_eq!(&*wide_sp_hot::WideSparseConfig::decode_pdu(w1, &mut a1).unwrap(), v1);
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
fn e2e_uper_batch_bool_table_and_unrolled_bit_exact() {
    let asn = r#"
BatchBoolMod DEFINITIONS AUTOMATIC TAGS ::= BEGIN
    BandGap ::= SEQUENCE {
        needForGaps BOOLEAN
    }
    GapMatrix ::= SEQUENCE {
        pad INTEGER (0..7),
        rawFlags SEQUENCE (SIZE(0..128)) OF BOOLEAN,
        bandGaps SEQUENCE (SIZE(0..128)) OF BandGap
    }
END
"#;
    let schema = compile_sources(&[("bb.asn", asn)], &CompilerConfig::default()).expect("compile");
    let tbl_cfg = CodegenConfig {
        rule: CodegenRule::Uper,
        roots: vec!["GapMatrix".to_owned()],
        profile: CodegenProfile {
            unroll: UnrollPolicy::None,
            ..CodegenProfile::default()
        },
        no_std_header: true,
    };
    let unr_cfg = CodegenConfig {
        rule: CodegenRule::Uper,
        roots: vec!["GapMatrix".to_owned()],
        profile: CodegenProfile {
            unroll: UnrollPolicy::All,
            ..CodegenProfile::default()
        },
        no_std_header: true,
    };
    let tbl_gen = generate_rust(&schema.tables.as_view(), &tbl_cfg).expect("gen table");
    let unr_gen = generate_rust(&schema.tables.as_view(), &unr_cfg).expect("gen unrolled");

    assert!(
        tbl_gen.source.contains("BatchIntElemKind::Bool")
            && !tbl_gen.source.contains("UPER_CUSTOM_META"),
        "Pure Table must route both BOOLEAN & 1-field bool wrapper lists through BatchIntElemKind::Bool with zero custom thunks:\n{}",
        tbl_gen.source
    );
    assert!(
        unr_gen.source.contains("decode_batch_bool(")
            && unr_gen.source.contains("decode_batch_bool_transparent::")
            && unr_gen.source.contains("encode_batch_bool(")
            && unr_gen.source.contains("encode_batch_bool_transparent("),
        "Unrolled must emit decode/encode_batch_bool[_transparent]:\n{}",
        unr_gen.source
    );

    let tmp = TempDir::new("batch_bool_e2e");
    let rlib_dir = ensure_runtime_rlibs();
    let lib_tbl = compile_generated_lib(&tmp.path, "bb_tbl", &tbl_gen.source, CodegenRule::Uper, &rlib_dir);
    let lib_unr = compile_generated_lib(&tmp.path, "bb_unr", &unr_gen.source, CodegenRule::Uper, &rlib_dir);

    let driver = r#"
        use vasn_codec_uper::{BumpArena, OpenTypeLenPredictor};

        fn main() {
            let mut pred = OpenTypeLenPredictor::new();
            let mut b_tbl = [0u8; 512];
            let mut b_unr = [0u8; 512];
            let mut a0_mem = [0u8; 4096];
            let mut a1_mem = [0u8; 4096];

            for &n in &[0usize, 1, 7, 15, 16, 31, 32, 33, 63, 64, 65, 97, 128] {
                let raw: Vec<bool> = (0..n).map(|i| (i * 7 + 3) % 3 == 0).collect();
                let gaps_tbl: Vec<bb_tbl::BandGap> = (0..n)
                    .map(|i| bb_tbl::BandGap { need_for_gaps: (i * 5 + 1) % 2 == 0 })
                    .collect();
                let gaps_unr: Vec<bb_unr::BandGap> = (0..n)
                    .map(|i| bb_unr::BandGap { need_for_gaps: (i * 5 + 1) % 2 == 0 })
                    .collect();
                for pad in 0u8..8 {
                    let msg_tbl = bb_tbl::GapMatrix {
                        pad,
                        raw_flags: &raw,
                        band_gaps: &gaps_tbl,
                    };
                    let msg_unr = bb_unr::GapMatrix {
                        pad,
                        raw_flags: &raw,
                        band_gaps: &gaps_unr,
                    };
                    let w0 = msg_tbl.encode_pdu(&mut b_tbl, &mut pred).unwrap();
                    let w1 = msg_unr.encode_pdu(&mut b_unr, &mut pred).unwrap();
                    assert_eq!(w0, w1, "wire mismatch n={n} pad={pad}");

                    let mut a0 = BumpArena::new(&mut a0_mem);
                    let mut a1 = BumpArena::new(&mut a1_mem);
                    let d0 = bb_tbl::GapMatrix::decode_pdu(w0, &mut a0).unwrap();
                    let d1 = bb_unr::GapMatrix::decode_pdu(w1, &mut a1).unwrap();
                    assert_eq!(*d0, msg_tbl, "table roundtrip failed n={n} pad={pad}");
                    assert_eq!(*d1, msg_unr, "unrolled roundtrip failed n={n} pad={pad}");
                }
            }
        }
    "#;

    compile_and_run_driver(
        &tmp.path,
        "run_batch_bool",
        driver,
        CodegenRule::Uper,
        &rlib_dir,
        &[("bb_tbl", lib_tbl.as_path()), ("bb_unr", lib_unr.as_path())],
    );
}

#[test]
fn e2e_uper_unit_enum_run_root_and_ext_group() {
    let asn = r#"
UnitEnumRunMod DEFINITIONS AUTOMATIC TAGS ::= BEGIN
    AllCaps ::= SEQUENCE {
        c0 ENUMERATED { supported } OPTIONAL,
        c1 ENUMERATED { supported } OPTIONAL,
        c2 ENUMERATED { supported } OPTIONAL,
        c3 ENUMERATED { supported } OPTIONAL,
        c4 ENUMERATED { supported } OPTIONAL,
        c5 ENUMERATED { supported } OPTIONAL,
        c6 ENUMERATED { supported } OPTIONAL,
        c7 ENUMERATED { supported } OPTIONAL,
        c8 ENUMERATED { supported } OPTIONAL,
        c9 ENUMERATED { supported } OPTIONAL,
        c10 ENUMERATED { supported } OPTIONAL,
        c11 ENUMERATED { supported } OPTIONAL,
        c12 ENUMERATED { supported } OPTIONAL,
        c13 ENUMERATED { supported } OPTIONAL,
        c14 ENUMERATED { supported } OPTIONAL,
        c15 ENUMERATED { supported } OPTIONAL,
        c16 ENUMERATED { supported } OPTIONAL,
        c17 ENUMERATED { supported } OPTIONAL
    }
    BandCaps ::= SEQUENCE {
        bandNr INTEGER (1..1024),
        r0 ENUMERATED { supported } OPTIONAL,
        r1 ENUMERATED { supported } OPTIONAL,
        r2 ENUMERATED { supported } OPTIONAL,
        r3 ENUMERATED { supported } OPTIONAL,
        r4 ENUMERATED { supported } OPTIONAL,
        r5 ENUMERATED { supported } OPTIONAL,
        r6 ENUMERATED { supported } OPTIONAL,
        r7 ENUMERATED { supported } OPTIONAL,
        r8 ENUMERATED { supported } OPTIONAL,
        r9 ENUMERATED { supported } OPTIONAL,
        r10 ENUMERATED { supported } OPTIONAL,
        r11 ENUMERATED { supported } OPTIONAL,
        r12 ENUMERATED { supported } OPTIONAL,
        r13 ENUMERATED { supported } OPTIONAL,
        r14 ENUMERATED { supported } OPTIONAL,
        r15 ENUMERATED { supported } OPTIONAL,
        powerClass INTEGER (0..7) OPTIONAL,
        ...,
        [[
            e0 ENUMERATED { supported } OPTIONAL,
            e1 ENUMERATED { supported } OPTIONAL,
            e2 ENUMERATED { supported } OPTIONAL,
            e3 ENUMERATED { supported } OPTIONAL,
            e4 ENUMERATED { supported } OPTIONAL,
            e5 ENUMERATED { supported } OPTIONAL,
            e6 ENUMERATED { supported } OPTIONAL,
            e7 ENUMERATED { supported } OPTIONAL,
            e8 ENUMERATED { supported } OPTIONAL,
            e9 ENUMERATED { supported } OPTIONAL,
            extVal INTEGER (0..15) OPTIONAL
        ]]
    }
    TopCaps ::= SEQUENCE {
        allCaps AllCaps,
        bandCaps BandCaps
    }
END
"#;
    let schema = compile_sources(&[("uer.asn", asn)], &CompilerConfig::default()).expect("compile");
    let tbl_cfg = CodegenConfig {
        rule: CodegenRule::Uper,
        roots: vec!["TopCaps".to_owned()],
        profile: CodegenProfile {
            unroll: UnrollPolicy::None,
            ..CodegenProfile::default()
        },
        no_std_header: true,
    };
    let unr_cfg = CodegenConfig {
        rule: CodegenRule::Uper,
        roots: vec!["TopCaps".to_owned()],
        profile: CodegenProfile {
            unroll: UnrollPolicy::All,
            ..CodegenProfile::default()
        },
        no_std_header: true,
    };
    let tbl_gen = generate_rust(&schema.tables.as_view(), &tbl_cfg).expect("gen table");
    let unr_gen = generate_rust(&schema.tables.as_view(), &unr_cfg).expect("gen unrolled");

    assert!(
        tbl_gen.source.contains("FieldLayoutEntry::unit_enum_run(")
            && tbl_gen.source.contains("StructLayoutFlags::HAS_UNIT_ENUM_RUN"),
        "Pure Table must emit FieldLayoutEntry::unit_enum_run and HAS_UNIT_ENUM_RUN:\n{}",
        tbl_gen.source
    );
    assert!(
        unr_gen.source.contains("vasn_simd::ops::bit_bool::unpack_bits_to_opt_u8(")
            && unr_gen.source.contains("vasn_simd::ops::bit_bool::pack_opt_u8_to_bits("),
        "Unrolled must emit 6-ISA bit_bool::{{unpack_bits_to_opt_u8, pack_opt_u8_to_bits}}:\n{}",
        unr_gen.source
    );

    let tmp = TempDir::new("unit_enum_run_e2e");
    let rlib_dir = ensure_runtime_rlibs();
    let lib_tbl = compile_generated_lib(&tmp.path, "uer_tbl", &tbl_gen.source, CodegenRule::Uper, &rlib_dir);
    let lib_unr = compile_generated_lib(&tmp.path, "uer_unr", &unr_gen.source, CodegenRule::Uper, &rlib_dir);

    let driver = r#"
        use vasn_codec_uper::{AsnOpt, BumpArena, OpenTypeLenPredictor};

        fn main() {
            let mut pred = OpenTypeLenPredictor::new();
            let mut b0 = [0u8; 256];
            let mut b1 = [0u8; 256];
            let mut a0_mem = [0u8; 4096];
            let mut a1_mem = [0u8; 4096];

            macro_rules! mk_all {
                ($m:ident, $mask:expr) => {{
                    let m: u32 = $mask;
                    $m::AllCaps {
                        c0: if (m & (1 << 0)) != 0 { AsnOpt::some($m::AllCapsC0::Supported) } else { AsnOpt::none() },
                        c1: if (m & (1 << 1)) != 0 { AsnOpt::some($m::AllCapsC1::Supported) } else { AsnOpt::none() },
                        c2: if (m & (1 << 2)) != 0 { AsnOpt::some($m::AllCapsC2::Supported) } else { AsnOpt::none() },
                        c3: if (m & (1 << 3)) != 0 { AsnOpt::some($m::AllCapsC3::Supported) } else { AsnOpt::none() },
                        c4: if (m & (1 << 4)) != 0 { AsnOpt::some($m::AllCapsC4::Supported) } else { AsnOpt::none() },
                        c5: if (m & (1 << 5)) != 0 { AsnOpt::some($m::AllCapsC5::Supported) } else { AsnOpt::none() },
                        c6: if (m & (1 << 6)) != 0 { AsnOpt::some($m::AllCapsC6::Supported) } else { AsnOpt::none() },
                        c7: if (m & (1 << 7)) != 0 { AsnOpt::some($m::AllCapsC7::Supported) } else { AsnOpt::none() },
                        c8: if (m & (1 << 8)) != 0 { AsnOpt::some($m::AllCapsC8::Supported) } else { AsnOpt::none() },
                        c9: if (m & (1 << 9)) != 0 { AsnOpt::some($m::AllCapsC9::Supported) } else { AsnOpt::none() },
                        c10: if (m & (1 << 10)) != 0 { AsnOpt::some($m::AllCapsC10::Supported) } else { AsnOpt::none() },
                        c11: if (m & (1 << 11)) != 0 { AsnOpt::some($m::AllCapsC11::Supported) } else { AsnOpt::none() },
                        c12: if (m & (1 << 12)) != 0 { AsnOpt::some($m::AllCapsC12::Supported) } else { AsnOpt::none() },
                        c13: if (m & (1 << 13)) != 0 { AsnOpt::some($m::AllCapsC13::Supported) } else { AsnOpt::none() },
                        c14: if (m & (1 << 14)) != 0 { AsnOpt::some($m::AllCapsC14::Supported) } else { AsnOpt::none() },
                        c15: if (m & (1 << 15)) != 0 { AsnOpt::some($m::AllCapsC15::Supported) } else { AsnOpt::none() },
                        c16: if (m & (1 << 16)) != 0 { AsnOpt::some($m::AllCapsC16::Supported) } else { AsnOpt::none() },
                        c17: if (m & (1 << 17)) != 0 { AsnOpt::some($m::AllCapsC17::Supported) } else { AsnOpt::none() },
                    }
                }};
            }

            macro_rules! mk_band {
                ($m:ident, $rmask:expr, $pc:expr, $emask:expr, $ev:expr) => {{
                    let rm: u32 = $rmask;
                    let em: u32 = $emask;
                    $m::BandCaps {
                        band_nr: 78,
                        r0: if (rm & (1 << 0)) != 0 { AsnOpt::some($m::BandCapsR0::Supported) } else { AsnOpt::none() },
                        r1: if (rm & (1 << 1)) != 0 { AsnOpt::some($m::BandCapsR1::Supported) } else { AsnOpt::none() },
                        r2: if (rm & (1 << 2)) != 0 { AsnOpt::some($m::BandCapsR2::Supported) } else { AsnOpt::none() },
                        r3: if (rm & (1 << 3)) != 0 { AsnOpt::some($m::BandCapsR3::Supported) } else { AsnOpt::none() },
                        r4: if (rm & (1 << 4)) != 0 { AsnOpt::some($m::BandCapsR4::Supported) } else { AsnOpt::none() },
                        r5: if (rm & (1 << 5)) != 0 { AsnOpt::some($m::BandCapsR5::Supported) } else { AsnOpt::none() },
                        r6: if (rm & (1 << 6)) != 0 { AsnOpt::some($m::BandCapsR6::Supported) } else { AsnOpt::none() },
                        r7: if (rm & (1 << 7)) != 0 { AsnOpt::some($m::BandCapsR7::Supported) } else { AsnOpt::none() },
                        r8: if (rm & (1 << 8)) != 0 { AsnOpt::some($m::BandCapsR8::Supported) } else { AsnOpt::none() },
                        r9: if (rm & (1 << 9)) != 0 { AsnOpt::some($m::BandCapsR9::Supported) } else { AsnOpt::none() },
                        r10: if (rm & (1 << 10)) != 0 { AsnOpt::some($m::BandCapsR10::Supported) } else { AsnOpt::none() },
                        r11: if (rm & (1 << 11)) != 0 { AsnOpt::some($m::BandCapsR11::Supported) } else { AsnOpt::none() },
                        r12: if (rm & (1 << 12)) != 0 { AsnOpt::some($m::BandCapsR12::Supported) } else { AsnOpt::none() },
                        r13: if (rm & (1 << 13)) != 0 { AsnOpt::some($m::BandCapsR13::Supported) } else { AsnOpt::none() },
                        r14: if (rm & (1 << 14)) != 0 { AsnOpt::some($m::BandCapsR14::Supported) } else { AsnOpt::none() },
                        r15: if (rm & (1 << 15)) != 0 { AsnOpt::some($m::BandCapsR15::Supported) } else { AsnOpt::none() },
                        power_class: $pc,
                        e0: if (em & (1 << 0)) != 0 { AsnOpt::some($m::BandCapsE0::Supported) } else { AsnOpt::none() },
                        e1: if (em & (1 << 1)) != 0 { AsnOpt::some($m::BandCapsE1::Supported) } else { AsnOpt::none() },
                        e2: if (em & (1 << 2)) != 0 { AsnOpt::some($m::BandCapsE2::Supported) } else { AsnOpt::none() },
                        e3: if (em & (1 << 3)) != 0 { AsnOpt::some($m::BandCapsE3::Supported) } else { AsnOpt::none() },
                        e4: if (em & (1 << 4)) != 0 { AsnOpt::some($m::BandCapsE4::Supported) } else { AsnOpt::none() },
                        e5: if (em & (1 << 5)) != 0 { AsnOpt::some($m::BandCapsE5::Supported) } else { AsnOpt::none() },
                        e6: if (em & (1 << 6)) != 0 { AsnOpt::some($m::BandCapsE6::Supported) } else { AsnOpt::none() },
                        e7: if (em & (1 << 7)) != 0 { AsnOpt::some($m::BandCapsE7::Supported) } else { AsnOpt::none() },
                        e8: if (em & (1 << 8)) != 0 { AsnOpt::some($m::BandCapsE8::Supported) } else { AsnOpt::none() },
                        e9: if (em & (1 << 9)) != 0 { AsnOpt::some($m::BandCapsE9::Supported) } else { AsnOpt::none() },
                        ext_val: $ev,
                    }
                }};
            }

            let cases = [
                (0u32, 0u32, AsnOpt::none(), 0u32, AsnOpt::none()),
                (0x3FFFF, 0xFFFF, AsnOpt::some(3u8), 0x3FF, AsnOpt::some(11u8)),
                (0x2A555, 0xA001, AsnOpt::none(), 0x201, AsnOpt::none()),
                (0x00001, 0x0000, AsnOpt::some(7u8), 0x000, AsnOpt::some(15u8)),
            ];
            for (idx, &(am, rm, pc, em, ev)) in cases.iter().enumerate() {
                let v0 = uer_tbl::TopCaps {
                    all_caps: mk_all!(uer_tbl, am),
                    band_caps: mk_band!(uer_tbl, rm, pc, em, ev),
                };
                let v1 = uer_unr::TopCaps {
                    all_caps: mk_all!(uer_unr, am),
                    band_caps: mk_band!(uer_unr, rm, pc, em, ev),
                };
                let w0 = v0.encode_pdu(&mut b0, &mut pred).unwrap();
                let w1 = v1.encode_pdu(&mut b1, &mut pred).unwrap();
                assert_eq!(w0, w1, "wire mismatch case {idx}");

                let mut a0 = BumpArena::new(&mut a0_mem);
                let mut a1 = BumpArena::new(&mut a1_mem);
                let d0 = uer_tbl::TopCaps::decode_pdu(w0, &mut a0).unwrap();
                let d1 = uer_unr::TopCaps::decode_pdu(w1, &mut a1).unwrap();
                assert_eq!(*d0, v0, "table roundtrip mismatch case {idx}");
                assert_eq!(*d1, v1, "unrolled roundtrip mismatch case {idx}");
            }
        }
    "#;

    compile_and_run_driver(
        &tmp.path,
        "run_unit_enum_run",
        driver,
        CodegenRule::Uper,
        &rlib_dir,
        &[("uer_tbl", lib_tbl.as_path()), ("uer_unr", lib_unr.as_path())],
    );
}



