#![allow(unused_imports)]
use crate::*;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Once;
use std::sync::atomic::{AtomicU64, Ordering};

use vasn_compiler::codegen::{OptPatternKind, UnrollReason};
use vasn_compiler::{
    CodegenConfig, CodegenRule, CompilerConfig, CodegenProfile, UnrollPolicy, compile_files, compile_sources,
    generate_rust, plan_codegen,
};
use vasn_ir::EmitMode;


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
            profile: CodegenProfile::pure_table(),
            no_std_header: true,
        };
        let unr_cfg = CodegenConfig {
            rule,
            roots: vec!["RootMsg".to_owned()],
            profile: CodegenProfile::full_unroll(),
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

        // 5. Under default `ApiExportPolicy::Roots`, non-root Table-mode `ChildWithOpen` omits its
        //    standalone `impl` block completely, while root `RootMsg` retains `#[inline(never)]`.
        //    Under `ApiExportPolicy::All`, non-root `ChildWithOpen` uses `#[inline]` forwarding wrappers.
        assert!(
            !tbl_gen.source.contains("impl<'a> ChildWithOpen<'a>"),
            "{suffix}: default ApiExportPolicy::Roots must omit standalone impl for non-root Table struct ChildWithOpen"
        );
        let root_impl = extract_impl_block(&tbl_gen.source, "RootMsg");
        assert!(
            root_impl.contains("#[inline(never)]\n    unsafe fn __decode_into"),
            "{suffix}: root Table struct must keep #[inline(never)] on __decode_into:\n{root_impl}"
        );
        let tbl_all_cfg = CodegenConfig {
            rule,
            roots: vec!["RootMsg".to_owned()],
            profile: CodegenProfile {
                api_export: vasn_compiler::ApiExportPolicy::All,
                ..CodegenProfile::pure_table()
            },
            no_std_header: true,
        };
        let tbl_all_gen = generate_rust(&schema.tables.as_view(), &tbl_all_cfg).expect("gen table all");
        let child_impl = extract_impl_block(&tbl_all_gen.source, "ChildWithOpen");
        assert!(
            child_impl.contains("#[inline]\n    unsafe fn __decode_into"),
            "{suffix}: non-root Table struct under ApiExportPolicy::All must use #[inline] on __decode_into:\n{child_impl}"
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
                    second: AsnOpt::some({unr_crate}::ChildWithOpen {{
                        raw_payload: &[0x01],
                        ch: {unr_crate}::SharedChoice::B(true),
                        ke: {unr_crate}::KnownExtEnum::K0,
                        tag: 255,
                    }}),
                    ch2: {unr_crate}::SharedChoice::B(false),
                    ke2: {unr_crate}::KnownExtEnum::UnknownExt(5),
                    extra_raw: AsnOpt::some(&[0xCA, 0xFE]),
                }};

                let w0 = v0.encode_pdu(&mut b0, &mut pred).unwrap();
                let w1 = v1.encode_pdu(&mut b1, &mut pred).unwrap();
                assert_eq!(w0, w1, "{suffix}: Table vs Unrolled wire mismatch");

                let mut a0 = BumpArena::new(&mut a0_mem);
                let mut a1 = BumpArena::new(&mut a1_mem);
                assert_eq!(*{tbl_crate}::RootMsg::decode_pdu(w0, &mut a0).unwrap(), v0);
                assert_eq!(*{unr_crate}::RootMsg::decode_pdu(w1, &mut a1).unwrap(), v1);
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
            profile: CodegenProfile::pure_table(),
            no_std_header: true,
        };
        let unr_cfg = CodegenConfig {
            rule,
            roots: vec!["VmPdu".to_owned()],
            profile: CodegenProfile::full_unroll(),
            no_std_header: true,
        };
        let tbl_gen = generate_rust(&schema.tables.as_view(), &tbl_cfg).expect("gen table");
        let unr_gen = generate_rust(&schema.tables.as_view(), &unr_cfg).expect("gen unrolled");

        // Verify Stage 3A trusted entrypoints + compile-time layout assertions + micro-ops.
        assert!(
            tbl_gen.source.contains("decode_struct_into_trusted")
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
                && tbl_gen.source.contains("FieldStorageKind::FastRootEnumU8")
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
                    opt_fast_u16: AsnOpt::some(499),
                    opt_fast_i16: AsnOpt::some(-177),
                    opt_fast_enum: AsnOpt::some({unr_crate}::ModeEnum::Gamma),
                    opt_fast_bits20: AsnOpt::some(0xA_BCDE),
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
                    assert_eq!(*{tbl_crate}::VmPdu::decode_pdu(w0, &mut a0).unwrap(), v0);
                    assert_eq!(*{unr_crate}::VmPdu::decode_pdu(w1, &mut a1).unwrap(), v1);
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
                    assert_eq!(*{tbl_crate}::VmPdu::decode_pdu(we0, &mut a0).unwrap(), e0);
                    assert_eq!(*{unr_crate}::VmPdu::decode_pdu(we1, &mut a1).unwrap(), e1);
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
fn e2e_stage3b_pure_table_ext_choice_ioc_and_fast_ext_enum() {
    let asn = r#"
        Stage3bPureTable DEFINITIONS AUTOMATIC TAGS ::= BEGIN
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

            PureTablePdu ::= SEQUENCE {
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
        .expect("compile Stage3bPureTable");
    let rlib_dir = ensure_runtime_rlibs();
    let tmp = TempDir::new("stage3b_pure_table");

    for (rule, suffix) in [(CodegenRule::Aper, "aper"), (CodegenRule::Uper, "uper")] {
        let tbl_cfg = CodegenConfig {
            rule,
            roots: vec!["PureTablePdu".to_owned(), "InnerChoice".to_owned()],
            profile: CodegenProfile::pure_table(),
            no_std_header: true,
        };
        let unr_cfg = CodegenConfig {
            rule,
            roots: vec!["PureTablePdu".to_owned(), "InnerChoice".to_owned()],
            profile: CodegenProfile::full_unroll(),
            no_std_header: true,
        };
        let tbl_gen = generate_rust(&schema.tables.as_view(), &tbl_cfg).expect("gen table");
        let unr_gen = generate_rust(&schema.tables.as_view(), &unr_cfg).expect("gen unrolled");

        // Verify TRUE Pure Table-mode:
        // - `StructExtDesc`, `ExtItemDesc` (standalone + group), `ChoiceLayout`, `IocTableLayout`,
        //   `FastExtEnum`, `SeqOfTableFlags::IS_CHOICE`, `decode_choice_into_trusted`, `encode_choice_trusted`
        // - ZERO `CUSTOM_META` arms and ZERO unrolled `decode_with_key` methods!
        assert!(
            tbl_gen.source.contains("StructExtDesc")
                && tbl_gen.source.contains("ExtItemFlags::IS_GROUP")
                && tbl_gen.source.contains("ChoiceLayout")
                && tbl_gen.source.contains("decode_choice_into_trusted")
                && tbl_gen.source.contains("encode_choice_trusted")
                && tbl_gen.source.contains("FieldStorageKind::Choice")
                && tbl_gen.source.contains("SeqOfTableFlags::IS_CHOICE")
                && tbl_gen.source.contains("FieldStorageKind::KeyedOpenType")
                && tbl_gen.source.contains("IocTableLayout")
                && tbl_gen.source.contains("FieldStorageKind::FastExtEnum")
                && tbl_gen.source.contains("#[repr(u16)]")
                && tbl_gen.source.contains("#[repr(C, u16)]"),
            "{suffix}: missing Stage 3B Pure Table-mode structures in:\n{}",
            tbl_gen.source
        );
        assert!(
            !tbl_gen.source.contains("CUSTOM_META")
                && !tbl_gen.source.contains("pub fn decode_with_key"),
            "{suffix}: PureTablePdu MUST have ZERO CustomMeta arms and ZERO unrolled OpenType decode_with_key!"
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

                let v0 = {tbl_crate}::PureTablePdu {{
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
                let v1 = {unr_crate}::PureTablePdu {{
                    hdr_flag: true,
                    hdr_code: 13,
                    ext_e: {unr_crate}::ExtEnum::UnknownExt(7),
                    unit_ch: {unr_crate}::UnitChoice::U1,
                    nested_ch: {unr_crate}::InnerChoice::ExtVal([0x55, 0xAA]),
                    ch_list: &ch_list_unr,
                    ies: &ies_unr,
                    standalone_ext: AsnOpt::some(200),
                    grp_mand: AsnOpt::some(42),
                    grp_opt: AsnOpt::some(true),
                }};

                {{
                    let w0 = v0.encode_pdu(&mut b0, &mut pred).unwrap();
                    let w1 = v1.encode_pdu(&mut b1, &mut pred).unwrap();
                    assert_eq!(w0, w1, "{suffix}: full Stage 3B Table vs Unrolled wire mismatch");
                    let mut a0 = BumpArena::new(&mut a0_mem);
                    let mut a1 = BumpArena::new(&mut a1_mem);
                    assert_eq!(*{tbl_crate}::PureTablePdu::decode_pdu(w0, &mut a0).unwrap(), v0);
                    assert_eq!(*{unr_crate}::PureTablePdu::decode_pdu(w1, &mut a1).unwrap(), v1);
                }}

                // Case 2: No extensions (`ext_bit == 0`), root variants, grp_opt absent vs all absent
                let r0 = {tbl_crate}::PureTablePdu {{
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
                let r1 = {unr_crate}::PureTablePdu {{
                    hdr_flag: false,
                    hdr_code: 0,
                    ext_e: {unr_crate}::ExtEnum::Beta,
                    unit_ch: {unr_crate}::UnitChoice::U0,
                    nested_ch: {unr_crate}::InnerChoice::Flag(true),
                    ch_list: &[],
                    ies: &[],
                    standalone_ext: AsnOpt::none(),
                    grp_mand: AsnOpt::none(),
                    grp_opt: AsnOpt::none(),
                }};
                {{
                    let w0 = r0.encode_pdu(&mut b0, &mut pred).unwrap();
                    let w1 = r1.encode_pdu(&mut b1, &mut pred).unwrap();
                    assert_eq!(w0, w1, "{suffix}: no-ext Stage 3B Table vs Unrolled wire mismatch");
                    let mut a0 = BumpArena::new(&mut a0_mem);
                    let mut a1 = BumpArena::new(&mut a1_mem);
                    assert_eq!(*{tbl_crate}::PureTablePdu::decode_pdu(w0, &mut a0).unwrap(), r0);
                    assert_eq!(*{unr_crate}::PureTablePdu::decode_pdu(w1, &mut a1).unwrap(), r1);
                }}

                // Case 3: Group present with mandatory member present and optional member absent
                let g0 = {tbl_crate}::PureTablePdu {{
                    standalone_ext: AsnOpt::none(),
                    grp_mand: AsnOpt::some(19),
                    grp_opt: AsnOpt::none(),
                    ..r0.clone()
                }};
                let g1 = {unr_crate}::PureTablePdu {{
                    standalone_ext: AsnOpt::none(),
                    grp_mand: AsnOpt::some(19),
                    grp_opt: AsnOpt::none(),
                    ..r1.clone()
                }};
                {{
                    let w0 = g0.encode_pdu(&mut b0, &mut pred).unwrap();
                    let w1 = g1.encode_pdu(&mut b1, &mut pred).unwrap();
                    assert_eq!(w0, w1, "{suffix}: group-only Stage 3B Table vs Unrolled wire mismatch");
                    let mut a0 = BumpArena::new(&mut a0_mem);
                    let mut a1 = BumpArena::new(&mut a1_mem);
                    assert_eq!(*{tbl_crate}::PureTablePdu::decode_pdu(w0, &mut a0).unwrap(), g0);
                    assert_eq!(*{unr_crate}::PureTablePdu::decode_pdu(w1, &mut a1).unwrap(), g1);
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






