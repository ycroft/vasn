#![allow(unused_imports)]
use alloc::vec;
use alloc::vec::Vec;
use core::mem::{align_of, offset_of, size_of};

use vasn_ir::{
    AlphabetCompactFlags, AlphabetEntry, IocDispatchKind, IocSetEntry, NO_CRITICALITIES,
    TypeFlags, TypeKind, UperRegime, UperTypeDesc, WideRangeEntry,
};

use crate::*;


#[test]
fn table_engine_all_storage_kinds_and_layout_guards() {
    #[repr(C, u16)]
    #[derive(Copy, Clone, Debug, PartialEq, Eq)]
    #[allow(dead_code)]
    enum RichExtCause {
        V0 = 0,
        V1 = 1,
        V2 = 2,
        UnknownExt(u32) = 3,
    }

    #[repr(C)]
    #[derive(Debug, PartialEq, Eq)]
    struct RichColdSeq<'a> {
        flag: bool,
        plmn: [u8; 3],
        wide_counter: u64,
        cause: RichExtCause,
        label: &'a str,
        bits: BitSlice<'a>,
        empty_null: (),
        opt_utf8: AsnOpt<&'a str>,
    }

    let t_bool = UperTypeDesc::new_primitive(TypeKind::Boolean, UperRegime::None);

    let mut t_plmn = UperTypeDesc::new_primitive(TypeKind::OctetString, UperRegime::FixedSize);
    t_plmn.lb_or_aux = 3;
    t_plmn.range_or_ub = 3;

    let mut t_wide =
        UperTypeDesc::new_primitive(TypeKind::Integer, UperRegime::ConstrainedBitField);
    t_wide.payload_start = 0; // WideRangeId(0)
    t_wide.bit_width = 64;

    let mut t_enum =
        UperTypeDesc::new_primitive(TypeKind::Enumerated, UperRegime::ConstrainedBitField);
    t_enum.payload_count = 3;
    t_enum.flags = TypeFlags::EXTENSIBLE;

    let mut t_vis =
        UperTypeDesc::new_primitive(TypeKind::VisibleString, UperRegime::VariableConstrained);
    t_vis.lb_or_aux = 1;
    t_vis.range_or_ub = 16;

    let mut t_bits =
        UperTypeDesc::new_primitive(TypeKind::BitString, UperRegime::VariableConstrained);
    t_bits.lb_or_aux = 1;
    t_bits.range_or_ub = 32;

    let t_null = UperTypeDesc::new_primitive(TypeKind::Null, UperRegime::None);
    let t_utf8 =
        UperTypeDesc::new_primitive(TypeKind::Utf8String, UperRegime::VariableUnconstrained);
    let t_seq = UperTypeDesc::new_primitive(TypeKind::Sequence, UperRegime::None);

    let uper_types = [
        t_bool, t_plmn, t_wide, t_enum, t_vis, t_bits, t_null, t_utf8, t_seq,
    ];
    let wide_ranges = [WideRangeEntry {
        lb: 0,
        ub: u64::MAX as i128,
    }];
    let ir = IrTables {
        uper_types: &uper_types,
        wide_ranges: &wide_ranges,
        ..IrTables::empty()
    };

    let fields = [
        FieldLayoutEntry::mandatory(
            offset_of!(RichColdSeq<'_>, flag),
            TypeId::new(0),
            FieldStorageKind::Bool,
            align_of::<bool>(),
            0,
        ),
        FieldLayoutEntry::mandatory(
            offset_of!(RichColdSeq<'_>, plmn),
            TypeId::new(1),
            FieldStorageKind::InlineBytes,
            1,
            3,
        ),
        FieldLayoutEntry::mandatory(
            offset_of!(RichColdSeq<'_>, wide_counter),
            TypeId::new(2),
            FieldStorageKind::U64,
            align_of::<u64>(),
            0,
        ),
        FieldLayoutEntry::mandatory(
            offset_of!(RichColdSeq<'_>, cause),
            TypeId::new(3),
            FieldStorageKind::FastExtEnum,
            align_of::<RichExtCause>(),
            3,
        ),
        FieldLayoutEntry::mandatory(
            offset_of!(RichColdSeq<'_>, label),
            TypeId::new(4),
            FieldStorageKind::StrSlice,
            align_of::<&str>(),
            0,
        ),
        FieldLayoutEntry::mandatory(
            offset_of!(RichColdSeq<'_>, bits),
            TypeId::new(5),
            FieldStorageKind::BitSlice,
            align_of::<BitSlice<'_>>(),
            0,
        ),
        FieldLayoutEntry::mandatory(
            offset_of!(RichColdSeq<'_>, empty_null),
            TypeId::new(6),
            FieldStorageKind::Null,
            1,
            0,
        ),
        FieldLayoutEntry::optional(
            offset_of!(RichColdSeq<'_>, opt_utf8),
            AsnOpt::<&str>::VALUE_OFFSET,
            TypeId::new(7),
            FieldStorageKind::StrSlice,
            align_of::<&str>(),
            0,
        ),
    ];

    let structs = [StructLayout {
        type_id: TypeId::new(8),
        fields_start: 0,
        root_field_count: 8,
        preamble_bits: 1,
        struct_size: size_of::<RichColdSeq<'_>>() as u16,
        struct_align: align_of::<RichColdSeq<'_>>() as u8,
        flags: StructLayoutFlags::NONE,
        ext_desc_idx: NO_EXT_DESC,
        _pad: 0,
    }];

    let schema = UperTableSchema {
        ir,
        structs: &structs,
        fields: &fields,
        custom_meta: &[],
        custom_decode_dispatch: None,
        custom_encode_dispatch: None,
        bit_window_runs: &[],
        bit_window_slots: &[],
        seq_of_tables: &[],
        batch_ints: &[],
        struct_exts: &[],
        ext_items: &[],
        choices: &[],
        ioc_tables: &[],
        ioc_keys_u16: &[],
        ioc_keys_i64: &[],
    };

    let sample = RichColdSeq {
        flag: true,
        plmn: [0x00, 0xF1, 0x10],
        wide_counter: u64::MAX - 7,
        cause: RichExtCause::UnknownExt(5),
        label: "gNB-01",
        bits: BitSlice::from_bytes(&[0b1011_0100], 6),
        empty_null: (),
        opt_utf8: AsnOpt::some("5G-SA"),
    };

    let mut wire = [0u8; 128];
    let mut w = BitWriter::new(&mut wire);
    let mut pred = OpenTypeLenPredictor::new();
    // SAFETY: `schema.structs[0]` matches `RichColdSeq<'_>`'s exact `#[repr(C)]` layout.
    unsafe { encode_struct(&mut w, &mut pred, &schema, 0, &sample) }.unwrap();
    let encoded = finish_uper_pdu(&mut w).unwrap();

    let mut arena_buf = [0u8; 512];
    let mut arena = BumpArena::new(&mut arena_buf);
    let mut r = BitReader::new(encoded);
    // SAFETY: `schema.structs[0]` matches `RichColdSeq<'_>`'s exact `#[repr(C)]` layout
    // and arena/reader borrow lifetime.
    let decoded: RichColdSeq<'_> =
        unsafe { decode_struct(&mut r, &mut arena, &schema, 0) }.unwrap();
    assert_eq!(decoded, sample);

    // Wrong target type size/align MUST fail cleanly with InvalidLayout before touching memory.
    let mut r_bad = BitReader::new(encoded);
    // SAFETY: `size_of::<u64>() != schema.structs[0].struct_size`, so `decode_struct` returns
    // `Err(CodecError::InvalidLayout)` immediately before any pointer write.
    let res: Result<u64, CodecError> =
        unsafe { decode_struct(&mut r_bad, &mut arena, &schema, 0) };
    assert_eq!(res, Err(CodecError::InvalidLayout));
}

// -----------------------------------------------------------------------
// 9. Wave 4 Red-Team Regression Tests (CRITICAL-2, HIGH-1, MEDIUM-1, MEDIUM-2)
// -----------------------------------------------------------------------

#[test]
fn critical2_table_engine_rejects_overlapping_asn_opt_value_rel_offset_zero() {
    assert_eq!(MAX_NESTING_DEPTH, vasn_simd::MAX_NESTING_DEPTH);

    #[repr(C)]
    #[derive(Debug, PartialEq, Eq)]
    struct BadOptSeq {
        opt_val: AsnOpt<u8>,
    }

    let mut t_u8 =
        UperTypeDesc::new_primitive(TypeKind::Integer, UperRegime::ConstrainedBitField);
    t_u8.lb_or_aux = 0;
    t_u8.range_or_ub = 256;
    t_u8.bit_width = 8;
    let t_seq = UperTypeDesc::new_primitive(TypeKind::Sequence, UperRegime::None);
    let uper_types = [t_u8, t_seq];
    let ir = IrTables {
        uper_types: &uper_types,
        ..IrTables::empty()
    };

    // Malformed optional field entry with `value_rel_offset == 0` (would overlap `present`).
    let fields = [FieldLayoutEntry::optional(
        offset_of!(BadOptSeq, opt_val),
        0, // ILLEGAL: overlaps `AsnOpt::present`!
        TypeId::new(0),
        FieldStorageKind::U8,
        align_of::<u8>(),
        0,
    )];
    let structs = [StructLayout {
        type_id: TypeId::new(1),
        fields_start: 0,
        root_field_count: 1,
        preamble_bits: 1,
        struct_size: size_of::<BadOptSeq>() as u16,
        struct_align: align_of::<BadOptSeq>() as u8,
        flags: StructLayoutFlags::NONE,
        ext_desc_idx: NO_EXT_DESC,
        _pad: 0,
    }];
    let schema = UperTableSchema {
        ir,
        structs: &structs,
        fields: &fields,
        custom_meta: &[],
        custom_decode_dispatch: None,
        custom_encode_dispatch: None,
        bit_window_runs: &[],
        bit_window_slots: &[],
        seq_of_tables: &[],
        batch_ints: &[],
        struct_exts: &[],
        ext_items: &[],
        choices: &[],
        ioc_tables: &[],
        ioc_keys_u16: &[],
        ioc_keys_i64: &[],
    };

    let mut arena_buf = [0u8; 64];
    let mut arena = BumpArena::new(&mut arena_buf);
    let mut r = BitReader::new(&[0x80, 0x2A]);
    // SAFETY: `validate_field_offsets` rejects `value_rel_offset == 0` with `InvalidLayout`
    // before any raw pointer write occurs.
    let dec_res: Result<BadOptSeq, CodecError> =
        unsafe { decode_struct(&mut r, &mut arena, &schema, 0) };
    assert_eq!(dec_res, Err(CodecError::InvalidLayout));

    let mut out = [0u8; 8];
    let mut w = BitWriter::new(&mut out);
    let mut pred = OpenTypeLenPredictor::new();
    let sample = BadOptSeq {
        opt_val: AsnOpt::some(42),
    };
    // SAFETY: `validate_field_offsets` rejects `value_rel_offset == 0` with `InvalidLayout`
    // before any raw pointer read occurs.
    let enc_res = unsafe { encode_struct(&mut w, &mut pred, &schema, 0, &sample) };
    assert_eq!(enc_res, Err(CodecError::InvalidLayout));
}

#[test]
fn high1_table_engine_extensible_semi_constrained_unconstrained_and_wide_bounds() {
    // Repro from Wave 4 Audit:
    // SemiExtInt ::= SEQUENCE { flag BOOLEAN, v INTEGER (0..MAX, ...) }
    // { flag: true, v: 42 } MUST encode to exact canonical UPER bytes `[0x80, 0x4A, 0x80]`!
    #[repr(C)]
    #[derive(Copy, Clone, Debug, PartialEq, Eq)]
    struct SemiExtInt {
        flag: bool,
        v: i64,
    }

    let t_bool = UperTypeDesc::new_primitive(TypeKind::Boolean, UperRegime::None);
    let mut t_semi_ext =
        UperTypeDesc::new_primitive(TypeKind::Integer, UperRegime::SemiConstrained);
    t_semi_ext.lb_or_aux = 0;
    t_semi_ext.flags = TypeFlags::EXTENSIBLE;
    let t_seq = UperTypeDesc::new_primitive(TypeKind::Sequence, UperRegime::None);

    let uper_types = [t_bool, t_semi_ext, t_seq];
    let ir = IrTables {
        uper_types: &uper_types,
        ..IrTables::empty()
    };
    let fields = [
        FieldLayoutEntry::mandatory(
            offset_of!(SemiExtInt, flag),
            TypeId::new(0),
            FieldStorageKind::Bool,
            align_of::<bool>(),
            0,
        ),
        FieldLayoutEntry::mandatory(
            offset_of!(SemiExtInt, v),
            TypeId::new(1),
            FieldStorageKind::I64,
            align_of::<i64>(),
            0,
        ),
    ];
    let structs = [StructLayout {
        type_id: TypeId::new(2),
        fields_start: 0,
        root_field_count: 2,
        preamble_bits: 0,
        struct_size: size_of::<SemiExtInt>() as u16,
        struct_align: align_of::<SemiExtInt>() as u8,
        flags: StructLayoutFlags::NONE,
        ext_desc_idx: NO_EXT_DESC,
        _pad: 0,
    }];
    let schema = UperTableSchema {
        ir,
        structs: &structs,
        fields: &fields,
        custom_meta: &[],
        custom_decode_dispatch: None,
        custom_encode_dispatch: None,
        bit_window_runs: &[],
        bit_window_slots: &[],
        seq_of_tables: &[],
        batch_ints: &[],
        struct_exts: &[],
        ext_items: &[],
        choices: &[],
        ioc_tables: &[],
        ioc_keys_u16: &[],
        ioc_keys_i64: &[],
    };

    // Case 1: Root value `v = 42 >= 0` -> exact `[0x80, 0x4A, 0x80]`.
    let root_sample = SemiExtInt { flag: true, v: 42 };
    let mut buf = [0u8; 16];
    let mut w = BitWriter::new(&mut buf);
    let mut pred = OpenTypeLenPredictor::new();
    // SAFETY: `schema.structs[0]` matches `SemiExtInt`'s exact `#[repr(C)]` layout.
    unsafe { encode_struct(&mut w, &mut pred, &schema, 0, &root_sample) }.unwrap();
    let wire = finish_uper_pdu(&mut w).unwrap();
    assert_eq!(wire, &[0x80, 0x4A, 0x80]);

    let mut arena_buf = [0u8; 64];
    let mut arena = BumpArena::new(&mut arena_buf);
    let mut r = BitReader::new(wire);
    // SAFETY: `schema.structs[0]` matches `SemiExtInt`'s exact `#[repr(C)]` layout.
    let decoded: SemiExtInt = unsafe { decode_struct(&mut r, &mut arena, &schema, 0) }.unwrap();
    assert_eq!(decoded, root_sample);

    // Case 2: Extension value `v = -5 < 0` -> `flag=1, ext=1, len=0x01, val=0xFB` -> `[0xC0, 0x7E, 0xC0]`.
    let ext_sample = SemiExtInt { flag: true, v: -5 };
    let mut buf_ext = [0u8; 16];
    let mut w_ext = BitWriter::new(&mut buf_ext);
    // SAFETY: `schema.structs[0]` matches `SemiExtInt`'s exact `#[repr(C)]` layout.
    unsafe { encode_struct(&mut w_ext, &mut pred, &schema, 0, &ext_sample) }.unwrap();
    let wire_ext = finish_uper_pdu(&mut w_ext).unwrap();
    assert_eq!(wire_ext, &[0xC0, 0x7E, 0xC0]);

    let mut r_ext = BitReader::new(wire_ext);
    // SAFETY: `schema.structs[0]` matches `SemiExtInt`'s exact `#[repr(C)]` layout.
    let decoded_ext: SemiExtInt =
        unsafe { decode_struct(&mut r_ext, &mut arena, &schema, 0) }.unwrap();
    assert_eq!(decoded_ext, ext_sample);

    // Case 3: Extensible Unconstrained + Wide `i128` ZeroBits & Wide `i128` SemiConstrained!
    #[repr(C)]
    #[derive(Copy, Clone, Debug, PartialEq, Eq)]
    struct WideIntSeq {
        ext_unconstrained: i128,
        wide_zero_ext: i128,
        wide_semi_ext: i128,
    }

    let wide_lb_zero: i128 = i128::from(i64::MAX) + 500;
    let wide_lb_semi: i128 = i128::from(i64::MAX) + 1000;
    let wide_ranges = [
        WideRangeEntry {
            lb: wide_lb_zero,
            ub: wide_lb_zero,
        },
        WideRangeEntry {
            lb: wide_lb_semi,
            ub: i128::MAX,
        },
    ];

    let mut t_uncon_ext =
        UperTypeDesc::new_primitive(TypeKind::Integer, UperRegime::Unconstrained);
    t_uncon_ext.flags = TypeFlags::EXTENSIBLE;

    let mut t_zero_wide = UperTypeDesc::new_primitive(TypeKind::Integer, UperRegime::ZeroBits);
    t_zero_wide.payload_start = 0;
    t_zero_wide.flags = TypeFlags::EXTENSIBLE;

    let mut t_semi_wide =
        UperTypeDesc::new_primitive(TypeKind::Integer, UperRegime::SemiConstrained);
    t_semi_wide.payload_start = 1;
    t_semi_wide.flags = TypeFlags::EXTENSIBLE;

    let uper_types_w = [t_uncon_ext, t_zero_wide, t_semi_wide, t_seq];
    let ir_w = IrTables {
        uper_types: &uper_types_w,
        wide_ranges: &wide_ranges,
        ..IrTables::empty()
    };
    let fields_w = [
        FieldLayoutEntry::mandatory(
            offset_of!(WideIntSeq, ext_unconstrained),
            TypeId::new(0),
            FieldStorageKind::I128,
            align_of::<i128>(),
            0,
        ),
        FieldLayoutEntry::mandatory(
            offset_of!(WideIntSeq, wide_zero_ext),
            TypeId::new(1),
            FieldStorageKind::I128,
            align_of::<i128>(),
            0,
        ),
        FieldLayoutEntry::mandatory(
            offset_of!(WideIntSeq, wide_semi_ext),
            TypeId::new(2),
            FieldStorageKind::I128,
            align_of::<i128>(),
            0,
        ),
    ];
    let structs_w = [StructLayout {
        type_id: TypeId::new(3),
        fields_start: 0,
        root_field_count: 3,
        preamble_bits: 0,
        struct_size: size_of::<WideIntSeq>() as u16,
        struct_align: align_of::<WideIntSeq>() as u8,
        flags: StructLayoutFlags::NONE,
        ext_desc_idx: NO_EXT_DESC,
        _pad: 0,
    }];
    let schema_w = UperTableSchema {
        ir: ir_w,
        structs: &structs_w,
        fields: &fields_w,
        custom_meta: &[],
        custom_decode_dispatch: None,
        custom_encode_dispatch: None,
        bit_window_runs: &[],
        bit_window_slots: &[],
        seq_of_tables: &[],
        batch_ints: &[],
        struct_exts: &[],
        ext_items: &[],
        choices: &[],
        ioc_tables: &[],
        ioc_keys_u16: &[],
        ioc_keys_i64: &[],
    };

    for sample_w in [
        WideIntSeq {
            ext_unconstrained: i128::from(i64::MIN) - 9999,
            wide_zero_ext: wide_lb_zero,        // root hit (0 value bits!)
            wide_semi_ext: wide_lb_semi + 7777, // root hit (semi-constrained i128)
        },
        WideIntSeq {
            ext_unconstrained: i128::from(i64::MAX) + 123_456,
            wide_zero_ext: wide_lb_zero + 1, // ext hit (unconstrained i128)
            wide_semi_ext: wide_lb_semi - 1, // ext hit (unconstrained i128)
        },
    ] {
        let mut b = [0u8; 64];
        let mut bw = BitWriter::new(&mut b);
        // SAFETY: `schema_w.structs[0]` matches `WideIntSeq`'s exact `#[repr(C)]` layout.
        unsafe { encode_struct(&mut bw, &mut pred, &schema_w, 0, &sample_w) }.unwrap();
        let enc = finish_uper_pdu(&mut bw).unwrap();
        let mut arena_w_buf = [0u8; 64];
        let mut arena_w = BumpArena::new(&mut arena_w_buf);
        let mut br = BitReader::new(enc);
        // SAFETY: `schema_w.structs[0]` matches `WideIntSeq`'s exact `#[repr(C)]` layout.
        let dec: WideIntSeq =
            unsafe { decode_struct(&mut br, &mut arena_w, &schema_w, 0) }.unwrap();
        assert_eq!(dec, sample_w);
    }
}

#[test]
fn medium1_decode_open_type_slice_rejects_illegal_zero_byte_open_type() {
    let mut arena_buf = [0u8; 64];
    let mut arena = BumpArena::new(&mut arena_buf);

    // Octet-aligned illegal 0-byte Open Type (`0x00` length determinant) MUST fail!
    let mut r_aligned = BitReader::new(&[0x00]);
    assert_eq!(
        decode_open_type_slice(&mut r_aligned, &mut arena),
        Err(CodecError::InvalidConstraint)
    );

    // Unaligned illegal 0-byte Open Type (3 prefix bits + 8-bit `0x00`) MUST also fail!
    let mut r_unaligned = BitReader::new(&[0b1010_0000, 0b0000_0000]);
    assert_eq!(r_unaligned.read_bits(3).unwrap(), 0b101);
    assert_eq!(
        decode_open_type_slice(&mut r_unaligned, &mut arena),
        Err(CodecError::InvalidConstraint)
    );
}

#[test]
fn medium2_wide_i128_semi_constrained_and_unconstrained_int_roundtrip() {
    let semi_cases: &[(i128, i128)] = &[
        (0, 0),
        (0, u64::MAX as i128),
        (0, i128::from(u64::MAX) + 1),
        (0, i128::MAX),
        (i128::from(i64::MAX) + 1000, i128::from(i64::MAX) + 1000),
        (i128::from(i64::MAX) + 1000, i128::from(i64::MAX) + 999_999),
        (i128::from(i64::MIN) - 1000, i128::from(i64::MAX) + 1000),
        (i128::MIN, i128::MAX),
    ];

    let uncon_cases: &[i128] = &[
        i128::MIN,
        i128::from(i64::MIN) - 1000,
        i128::from(i64::MIN) - 1,
        i128::from(i64::MIN),
        -32_769,
        -129,
        -128,
        -1,
        0,
        1,
        127,
        128,
        32_768,
        i128::from(i64::MAX),
        i128::from(i64::MAX) + 1,
        i128::from(i64::MAX) + 1000,
        u64::MAX as i128,
        i128::MAX,
    ];

    let mut buf = [0u8; 1024];
    let mut w = BitWriter::new(&mut buf);

    // Start off-byte boundary (5 bits) to ensure 100% unaligned UPER encoding.
    w.write_bits(0b11010, 5).unwrap();
    for &(lb, val) in semi_cases {
        encode_semi_constrained_int_i128(&mut w, lb, val).unwrap();
    }
    for &val in uncon_cases {
        encode_unconstrained_int_i128(&mut w, val).unwrap();
    }
    let encoded = finish_uper_pdu(&mut w).unwrap();

    let mut r = BitReader::new(encoded);
    assert_eq!(r.read_bits(5).unwrap(), 0b11010);
    for &(lb, val) in semi_cases {
        assert_eq!(
            decode_semi_constrained_int_i128(&mut r, lb).unwrap(),
            val,
            "semi_i128 mismatch for lb={lb}, val={val}"
        );
    }
    for &val in uncon_cases {
        assert_eq!(
            decode_unconstrained_int_i128(&mut r).unwrap(),
            val,
            "uncon_i128 mismatch for val={val}"
        );
    }

    // Verify value < lb is rejected on encode_semi_constrained_int_i128.
    let mut err_buf = [0u8; 32];
    let mut we = BitWriter::new(&mut err_buf);
    assert_eq!(
        encode_semi_constrained_int_i128(&mut we, 100, 99),
        Err(CodecError::InvalidConstraint)
    );
}

