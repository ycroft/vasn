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
fn stage3b_uper_seq_exts_choice_ioc_and_fast_ext_enum() {
    use core::mem::MaybeUninit;

    // -------------------------------------------------------------------
    // 1. Compile-time RFC 2195 layout assertions for real `#[repr(C, u16)]` enums.
    // -------------------------------------------------------------------
    #[repr(C, u16)]
    #[derive(Copy, Clone, Debug, PartialEq, Eq)]
    enum ExtCause {
        RadioNetwork = 0,
        Transport = 1,
        Nas = 2,
        UnknownExt(u32) = 3,
    }

    #[repr(C, u16)]
    #[derive(Copy, Clone, Debug, PartialEq, Eq)]
    enum SingleRootChoice {
        Only(u16) = 0,
    }

    #[repr(C, u16)]
    #[derive(Copy, Clone, Debug, PartialEq, Eq)]
    enum DemoChoice<'a> {
        Release = 0,
        SetupU16(u16) = 1,
        ExtFlag(bool) = 2,
        ExtUnit = 3,
        UnknownExt { index: u64, raw: &'a [u8] } = 4,
    }

    #[repr(C, u16)]
    #[derive(Copy, Clone, Debug, PartialEq, Eq)]
    enum Align16Choice<'a> {
        Big(i128) = 0,
        UnknownExt { index: u64, raw: &'a [u8] } = 1,
    }

    #[repr(C, u16)]
    #[derive(Copy, Clone, Debug, PartialEq, Eq)]
    enum DemoIeValue<'a> {
        SmallU16(u16) = 0,
        Plmn3([u8; 3]) = 1,
        UnitIe = 2,
        Unknown { key: i64, raw: &'a [u8] } = 3,
    }

    #[repr(C, u16)]
    #[derive(Copy, Clone, Debug, PartialEq, Eq)]
    enum DemoI64Open<'a> {
        NegKey(u16) = 0,
        BigKey(u32) = 1,
        Unknown { key: i64, raw: &'a [u8] } = 2,
    }

    #[repr(C)]
    #[derive(Copy, Clone, Debug, PartialEq, Eq)]
    struct IeField<'a> {
        ie_id: u16,
        value: DemoIeValue<'a>,
    }

    #[repr(C)]
    #[derive(Copy, Clone, Debug, PartialEq, Eq)]
    struct I64IeField<'a> {
        key: i64,
        value: DemoI64Open<'a>,
    }

    #[repr(C)]
    #[derive(Copy, Clone, Debug, PartialEq, Eq)]
    struct ExtSeqPdu<'a> {
        root_id: u8,
        cause: ExtCause,
        nested_choice: DemoChoice<'a>,
        choice_list: &'a [DemoChoice<'a>],
        ie_u16: IeField<'a>,
        ie_i64: I64IeField<'a>,
        // Standalone extension item 0
        ext_standalone: AsnOpt<u16>,
        // Extension addition group item 1: [[ grp_mand u8, grp_opt u16 OPTIONAL ]]
        grp_mand: AsnOpt<u8>,
        grp_opt: AsnOpt<u16>,
    }

    assert_eq!(size_of::<ExtCause>(), 8);
    assert_eq!(align_of::<ExtCause>(), 4);
    assert_eq!(
        size_of::<DemoChoice<'_>>(),
        size_of::<ChoiceUnknownExtRepr<'_>>()
    );
    assert_eq!(
        align_of::<DemoChoice<'_>>(),
        align_of::<ChoiceUnknownExtRepr<'_>>()
    );
    assert_eq!(
        size_of::<DemoIeValue<'_>>(),
        size_of::<OpenTypeUnknownRepr<'_>>()
    );
    assert_eq!(
        align_of::<DemoIeValue<'_>>(),
        align_of::<OpenTypeUnknownRepr<'_>>()
    );
    assert_eq!(align_of::<Align16Choice<'_>>(), 16);

    let t_i64_uncon = UperTypeDesc::new_primitive(TypeKind::Integer, UperRegime::Unconstrained);
    let t_i128_uncon = UperTypeDesc::new_primitive(TypeKind::Integer, UperRegime::Unconstrained);
    let mut t_bytes3 = UperTypeDesc::new_primitive(TypeKind::OctetString, UperRegime::FixedSize);
    t_bytes3.lb_or_aux = 3;
    t_bytes3.range_or_ub = 3;
    let t_bool = UperTypeDesc::new_primitive(TypeKind::Boolean, UperRegime::None);
    let uper_types = [t_i64_uncon, t_i128_uncon, t_bytes3, t_bool];

    let mut fields = Vec::new();
    // Struct 0: ExtSeqPdu root fields (6 fields)
    let s0_start = fields.len() as u32;
    fields.push(FieldLayoutEntry::mandatory(
        offset_of!(ExtSeqPdu<'_>, root_id),
        TypeId::new(100), // 0..=99
        FieldStorageKind::FastConstrainedU8,
        align_of::<u8>(),
        0,
    ));
    fields.push(FieldLayoutEntry::mandatory(
        offset_of!(ExtSeqPdu<'_>, cause),
        TypeId::INVALID,
        FieldStorageKind::FastExtEnum,
        align_of::<ExtCause>(),
        3,
    ));
    fields.push(FieldLayoutEntry::mandatory(
        offset_of!(ExtSeqPdu<'_>, nested_choice),
        TypeId::INVALID,
        FieldStorageKind::Choice,
        align_of::<DemoChoice<'_>>(),
        0,
    ));
    fields.push(FieldLayoutEntry::mandatory(
        offset_of!(ExtSeqPdu<'_>, choice_list),
        TypeId::INVALID,
        FieldStorageKind::SeqOfTableStruct,
        align_of::<&[DemoChoice<'_>]>(),
        0,
    ));
    fields.push(FieldLayoutEntry::mandatory(
        offset_of!(ExtSeqPdu<'_>, ie_u16),
        TypeId::INVALID,
        FieldStorageKind::NestedStruct,
        align_of::<IeField<'_>>(),
        1,
    ));
    fields.push(FieldLayoutEntry::mandatory(
        offset_of!(ExtSeqPdu<'_>, ie_i64),
        TypeId::INVALID,
        FieldStorageKind::NestedStruct,
        align_of::<I64IeField<'_>>(),
        2,
    ));

    // Struct 1: IeField
    let s1_start = fields.len() as u32;
    fields.push(FieldLayoutEntry::mandatory(
        offset_of!(IeField<'_>, ie_id),
        TypeId::new(65536),
        FieldStorageKind::FastConstrainedU16,
        align_of::<u16>(),
        0,
    ));
    fields.push(FieldLayoutEntry::mandatory(
        offset_of!(IeField<'_>, value),
        TypeId::INVALID,
        FieldStorageKind::KeyedOpenType,
        align_of::<DemoIeValue<'_>>(),
        0,
    ));

    // Struct 2: I64IeField
    let s2_start = fields.len() as u32;
    fields.push(FieldLayoutEntry::mandatory(
        offset_of!(I64IeField<'_>, key),
        TypeId::new(0), // t_i64_uncon
        FieldStorageKind::I64,
        align_of::<i64>(),
        0,
    ));
    fields.push(FieldLayoutEntry::mandatory(
        offset_of!(I64IeField<'_>, value),
        TypeId::INVALID,
        FieldStorageKind::KeyedOpenType,
        align_of::<DemoI64Open<'_>>(),
        1,
    ));

    // Extension item 0: standalone `ext_standalone: AsnOpt<u16>` (0..=1000)
    let ext0_start = fields.len() as u32;
    fields.push(FieldLayoutEntry::optional(
        offset_of!(ExtSeqPdu<'_>, ext_standalone),
        AsnOpt::<u16>::VALUE_OFFSET,
        TypeId::new(1001),
        FieldStorageKind::FastConstrainedU16,
        align_of::<u16>(),
        0,
    ));
    // Extension item 1: group `[[ grp_mand: u8 (0..=15), grp_opt: u16 (0..=4095) OPTIONAL ]]`
    let ext1_start = fields.len() as u32;
    fields.push(FieldLayoutEntry::ext_group_mandatory(
        offset_of!(ExtSeqPdu<'_>, grp_mand),
        AsnOpt::<u8>::VALUE_OFFSET,
        TypeId::new(16),
        FieldStorageKind::FastConstrainedU8,
        align_of::<u8>(),
        0,
    ));
    fields.push(FieldLayoutEntry::optional(
        offset_of!(ExtSeqPdu<'_>, grp_opt),
        AsnOpt::<u16>::VALUE_OFFSET,
        TypeId::new(4096),
        FieldStorageKind::FastConstrainedU16,
        align_of::<u16>(),
        0,
    ));

    // Choice 0: DemoChoice
    let c0_start = fields.len() as u32;
    let c0_base = align_of::<DemoChoice<'_>>();
    fields.push(FieldLayoutEntry::mandatory(
        0,
        TypeId::INVALID,
        FieldStorageKind::Null,
        1,
        0,
    ));
    fields.push(FieldLayoutEntry::mandatory(
        c0_base,
        TypeId::new(65536),
        FieldStorageKind::FastConstrainedU16,
        align_of::<u16>(),
        0,
    ));
    fields.push(FieldLayoutEntry::mandatory(
        c0_base,
        TypeId::new(3), // t_bool
        FieldStorageKind::Bool,
        align_of::<bool>(),
        0,
    ));
    fields.push(FieldLayoutEntry::mandatory(
        0,
        TypeId::INVALID,
        FieldStorageKind::Null,
        1,
        0,
    ));

    // Choice 1: SingleRootChoice (root_count == 1 -> 0 index bits)
    let c1_start = fields.len() as u32;
    fields.push(FieldLayoutEntry::mandatory(
        align_of::<SingleRootChoice>(),
        TypeId::new(256),
        FieldStorageKind::FastConstrainedU16,
        align_of::<u16>(),
        0,
    ));

    // Choice 2: Align16Choice (align == 16!)
    let c2_start = fields.len() as u32;
    fields.push(FieldLayoutEntry::mandatory(
        align_of::<Align16Choice<'_>>(),
        TypeId::new(1), // t_i128_uncon
        FieldStorageKind::I128,
        align_of::<i128>(),
        0,
    ));

    // IOC 0 variants (sorted keys u16: [7, 59, 105])
    let ioc0_start = fields.len() as u32;
    let ioc0_base = align_of::<DemoIeValue<'_>>();
    fields.push(FieldLayoutEntry::mandatory(
        ioc0_base,
        TypeId::new(65536),
        FieldStorageKind::FastConstrainedU16,
        align_of::<u16>(),
        0,
    ));
    fields.push(FieldLayoutEntry::mandatory(
        ioc0_base,
        TypeId::new(2), // t_bytes3
        FieldStorageKind::InlineBytes,
        1,
        3,
    ));
    fields.push(FieldLayoutEntry::mandatory(
        0,
        TypeId::INVALID,
        FieldStorageKind::Null,
        1,
        0,
    ));

    // IOC 1 variants (sorted keys i64: [-500, 100_000])
    let ioc1_start = fields.len() as u32;
    let ioc1_base = align_of::<DemoI64Open<'_>>();
    fields.push(FieldLayoutEntry::mandatory(
        ioc1_base,
        TypeId::new(1000),
        FieldStorageKind::FastConstrainedU16,
        align_of::<u16>(),
        0,
    ));
    fields.push(FieldLayoutEntry::mandatory(
        ioc1_base,
        TypeId::new(1_000_000),
        FieldStorageKind::FastConstrainedU32,
        align_of::<u32>(),
        0,
    ));

    let structs = [
        StructLayout {
            type_id: TypeId::INVALID,
            fields_start: s0_start,
            root_field_count: 6,
            preamble_bits: 0,
            struct_size: size_of::<ExtSeqPdu<'_>>() as u16,
            struct_align: align_of::<ExtSeqPdu<'_>>() as u8,
            flags: StructLayoutFlags::EXTENSIBLE,
            ext_desc_idx: 0,
            _pad: 0,
        },
        StructLayout {
            type_id: TypeId::INVALID,
            fields_start: s1_start,
            root_field_count: 2,
            preamble_bits: 0,
            struct_size: size_of::<IeField<'_>>() as u16,
            struct_align: align_of::<IeField<'_>>() as u8,
            flags: StructLayoutFlags::NONE,
            ext_desc_idx: NO_EXT_DESC,
            _pad: 0,
        },
        StructLayout {
            type_id: TypeId::INVALID,
            fields_start: s2_start,
            root_field_count: 2,
            preamble_bits: 0,
            struct_size: size_of::<I64IeField<'_>>() as u16,
            struct_align: align_of::<I64IeField<'_>>() as u8,
            flags: StructLayoutFlags::NONE,
            ext_desc_idx: NO_EXT_DESC,
            _pad: 0,
        },
    ];
    let ext_items = [
        ExtItemDesc {
            fields_start: ext0_start,
            field_count: 1,
            preamble_bits: 0,
            flags: ExtItemFlags::NONE,
        },
        ExtItemDesc {
            fields_start: ext1_start,
            field_count: 2,
            preamble_bits: 1,
            flags: ExtItemFlags::IS_GROUP,
        },
    ];
    let struct_exts = [StructExtDesc {
        items_start: 0,
        item_count: 2,
        _pad: 0,
    }];
    let choices = [
        ChoiceLayout {
            variants_start: c0_start,
            root_count: 2,
            ext_count: 2,
            choice_size: size_of::<DemoChoice<'_>>() as u16,
            choice_align: align_of::<DemoChoice<'_>>() as u8,
            flags: ChoiceLayoutFlags::EXTENSIBLE,
        },
        ChoiceLayout {
            variants_start: c1_start,
            root_count: 1,
            ext_count: 0,
            choice_size: size_of::<SingleRootChoice>() as u16,
            choice_align: align_of::<SingleRootChoice>() as u8,
            flags: ChoiceLayoutFlags::NONE,
        },
        ChoiceLayout {
            variants_start: c2_start,
            root_count: 1,
            ext_count: 0,
            choice_size: size_of::<Align16Choice<'_>>() as u16,
            choice_align: align_of::<Align16Choice<'_>>() as u8,
            flags: ChoiceLayoutFlags::EXTENSIBLE,
        },
    ];
    let seq_of_tables = [SeqOfTableDesc {
        elem_struct_idx: 0, // DemoChoice
        flags: SeqOfTableFlags::IS_CHOICE,
        _pad: 0,
        lb: 0,
        ub: 8,
    }];
    let ioc_keys_u16 = [7u16, 59, 105];
    let ioc_keys_i64 = [-500i64, 100_000];
    let ioc_tables = [
        IocTableLayout {
            keys_start: 0,
            variants_start: ioc0_start,
            entry_count: 3,
            key_offset: offset_of!(IeField<'_>, ie_id) as u16,
            enum_size: size_of::<DemoIeValue<'_>>() as u16,
            key_kind: IocKeyKind::U16.as_u8(),
            flags: IocTableFlags::NONE,
        },
        IocTableLayout {
            keys_start: 0,
            variants_start: ioc1_start,
            entry_count: 2,
            key_offset: offset_of!(I64IeField<'_>, key) as u16,
            enum_size: size_of::<DemoI64Open<'_>>() as u16,
            key_kind: IocKeyKind::I64.as_u8(),
            flags: IocTableFlags::KEYS_I64,
        },
    ];

    let schema = UperTableSchema {
        ir: IrTables {
            uper_types: &uper_types,
            ..IrTables::empty()
        },
        structs: &structs,
        fields: &fields,
        custom_codecs: &[],
        custom_meta: &[],
        custom_decode_dispatch: None,
        custom_encode_dispatch: None,
        bit_window_runs: &[],
        bit_window_slots: &[],
        seq_of_tables: &seq_of_tables,
        batch_ints: &[],
        struct_exts: &struct_exts,
        ext_items: &ext_items,
        choices: &choices,
        ioc_tables: &ioc_tables,
        ioc_keys_u16: &ioc_keys_u16,
        ioc_keys_i64: &ioc_keys_i64,
    };

    let mut pred = OpenTypeLenPredictor::new();
    let choice_arr = [
        DemoChoice::Release,
        DemoChoice::SetupU16(0xBEEF),
        DemoChoice::ExtFlag(true),
        DemoChoice::ExtUnit,
        DemoChoice::UnknownExt {
            index: 5,
            raw: &[0x42, 0x99],
        },
    ];

    // 2. Round-trip checked & trusted across all Stage 3B features!
    for sample in [
        ExtSeqPdu {
            root_id: 42,
            cause: ExtCause::Transport,
            nested_choice: DemoChoice::SetupU16(1234),
            choice_list: &choice_arr,
            ie_u16: IeField {
                ie_id: 59,
                value: DemoIeValue::Plmn3([0x00, 0xF1, 0x10]),
            },
            ie_i64: I64IeField {
                key: -500,
                value: DemoI64Open::NegKey(777),
            },
            ext_standalone: AsnOpt::none(),
            grp_mand: AsnOpt::none(),
            grp_opt: AsnOpt::none(),
        },
        ExtSeqPdu {
            root_id: 99,
            cause: ExtCause::UnknownExt(7),
            nested_choice: DemoChoice::UnknownExt {
                index: 12,
                raw: &[0xAB, 0xCD, 0xEF],
            },
            choice_list: &[],
            ie_u16: IeField {
                ie_id: 999,
                value: DemoIeValue::Unknown {
                    key: 999,
                    raw: &[0xDE, 0xAD],
                },
            },
            ie_i64: I64IeField {
                key: 424_242,
                value: DemoI64Open::Unknown {
                    key: 424_242,
                    raw: &[0x11, 0x22, 0x33],
                },
            },
            ext_standalone: AsnOpt::some(888),
            grp_mand: AsnOpt::some(13),
            grp_opt: AsnOpt::some(3000),
        },
        ExtSeqPdu {
            root_id: 0,
            cause: ExtCause::Nas,
            nested_choice: DemoChoice::ExtUnit,
            choice_list: &choice_arr[..2],
            ie_u16: IeField {
                ie_id: 105,
                value: DemoIeValue::UnitIe,
            },
            ie_i64: I64IeField {
                key: 100_000,
                value: DemoI64Open::BigKey(555_555),
            },
            ext_standalone: AsnOpt::none(),
            grp_mand: AsnOpt::some(5),
            grp_opt: AsnOpt::none(),
        },
    ] {
        let mut bc = [0u8; 256];
        let mut bt = [0u8; 256];
        let mut wc = BitWriter::new(&mut bc);
        let mut wt = BitWriter::new(&mut bt);
        // SAFETY: `schema.structs[0]` matches `ExtSeqPdu<'_>` exactly.
        unsafe {
            encode_struct(&mut wc, &mut pred, &schema, 0, &sample).unwrap();
            encode_struct_trusted(&mut wt, &mut pred, &schema, 0, &sample).unwrap();
        }
        let ec = finish_uper_pdu(&mut wc).unwrap();
        let et = finish_uper_pdu(&mut wt).unwrap();
        assert_eq!(ec, et);

        let mut am1 = [0u8; 1024];
        let mut a1 = BumpArena::new(&mut am1);
        let mut am2 = [0u8; 1024];
        let mut a2 = BumpArena::new(&mut am2);
        // SAFETY: `schema.structs[0]` matches `ExtSeqPdu<'a>`.
        let dc: ExtSeqPdu<'_> =
            unsafe { decode_struct(&mut BitReader::new(ec), &mut a1, &schema, 0).unwrap() };
        // SAFETY: `schema.structs[0]` matches `ExtSeqPdu<'a>`.
        let dt: ExtSeqPdu<'_> = unsafe {
            decode_struct_trusted(&mut BitReader::new(et), &mut a2, &schema, 0).unwrap()
        };
        assert_eq!(dc, sample);
        assert_eq!(dt, sample);
    }

    // 3. Verify `ext_bit == 0` into dirty `0xDD` memory sets absent extension tags to `0u8` and
    //    leaves their payload bytes untouched!
    let no_ext_sample = ExtSeqPdu {
        root_id: 1,
        cause: ExtCause::RadioNetwork,
        nested_choice: DemoChoice::Release,
        choice_list: &[],
        ie_u16: IeField {
            ie_id: 7,
            value: DemoIeValue::SmallU16(42),
        },
        ie_i64: I64IeField {
            key: -500,
            value: DemoI64Open::NegKey(1),
        },
        ext_standalone: AsnOpt::none(),
        grp_mand: AsnOpt::none(),
        grp_opt: AsnOpt::none(),
    };
    let mut wire_buf = [0u8; 128];
    let mut w = BitWriter::new(&mut wire_buf);
    // SAFETY: `schema.structs[0]` matches `ExtSeqPdu<'_>`.
    unsafe { encode_struct_trusted(&mut w, &mut pred, &schema, 0, &no_ext_sample).unwrap() };
    let wire = finish_uper_pdu(&mut w).unwrap();

    let mut dirty = MaybeUninit::<ExtSeqPdu<'_>>::uninit();
    let dptr = dirty.as_mut_ptr().cast::<u8>();
    let mut am = [0u8; 512];
    let mut arena = BumpArena::new(&mut am);
    // SAFETY: `dirty` has exact size/align of `ExtSeqPdu`; `0xDD` tests uninit-safe tagging.
    let dec_dirty: ExtSeqPdu<'_> = unsafe {
        core::ptr::write_bytes(dptr, 0xDD, size_of::<ExtSeqPdu<'_>>());
        decode_struct_into_trusted(&mut BitReader::new(wire), &mut arena, &schema, 0, dptr, 0)
            .unwrap();
        assert_eq!(
            *dptr.add(offset_of!(ExtSeqPdu<'_>, ext_standalone) + AsnOpt::<u16>::VALUE_OFFSET),
            0xDD
        );
        assert_eq!(
            *dptr.add(offset_of!(ExtSeqPdu<'_>, grp_mand) + AsnOpt::<u8>::VALUE_OFFSET),
            0xDD
        );
        dirty.assume_init()
    };
    assert_eq!(dec_dirty, no_ext_sample);

    // 4. Mandatory-in-group `None` while optional-in-group is `Some` -> `InvalidConstraint`.
    let mut bad_grp = no_ext_sample;
    bad_grp.grp_opt = AsnOpt::some(10);
    let mut err_buf = [0u8; 128];
    // SAFETY: `schema.structs[0]` matches `ExtSeqPdu<'_>`.
    let bad_grp_res = unsafe {
        encode_struct_trusted(&mut BitWriter::new(&mut err_buf), &mut pred, &schema, 0, &bad_grp)
    };
    assert_eq!(bad_grp_res, Err(CodecError::InvalidConstraint));

    // 5. `ext_bit == 1` with unknown future extension addition (index 2) is skipped cleanly!
    let mut fut_buf = [0u8; 128];
    let mut fw = BitWriter::new(&mut fut_buf);
    encode_bool(&mut fw, true).unwrap(); // ext_bit = 1
    encode_constrained_int(&mut fw, 0, 100, 7).unwrap(); // root_id = 7
    encode_enumerated(&mut fw, 3, true, EnumIndex::Root(0)).unwrap(); // cause = RadioNetwork
    encode_bool(&mut fw, false).unwrap(); // nested_choice ext=0
    encode_constrained_int(&mut fw, 0, 2, 0).unwrap(); // Release
    encode_length_constrained(&mut fw, 0, 8, 0).unwrap(); // choice_list = []
    encode_constrained_int(&mut fw, 0, 65536, 7).unwrap(); // ie_u16.ie_id = 7
    encode_open_type_predicted(&mut fw, 0, &mut pred, |sub| {
        encode_constrained_int(sub, 0, 65536, 55)
    })
    .unwrap();
    encode_unconstrained_int_i128(&mut fw, -500).unwrap(); // ie_i64.key = -500
    encode_open_type_predicted(&mut fw, 1, &mut pred, |sub| {
        encode_constrained_int(sub, 0, 1000, 12)
    })
    .unwrap();
    let _ = encode_normally_small_length(&mut fw, 3).unwrap();
    fw.write_bits(0b101, 3).unwrap();
    encode_open_type_predicted(&mut fw, 2, &mut pred, |sub| {
        encode_constrained_int(sub, 0, 1001, 321)
    })
    .unwrap();
    encode_open_type_raw(&mut fw, &[0xCA, 0xFE]).unwrap();
    let fut_wire = finish_uper_pdu(&mut fw).unwrap();

    let mut am_f = [0u8; 512];
    let mut af = BumpArena::new(&mut am_f);
    // SAFETY: `schema.structs[0]` matches `ExtSeqPdu<'a>`.
    let dec_fut: ExtSeqPdu<'_> = unsafe {
        decode_struct_trusted(&mut BitReader::new(fut_wire), &mut af, &schema, 0).unwrap()
    };
    assert_eq!(dec_fut.root_id, 7);
    assert_eq!(dec_fut.ext_standalone, AsnOpt::some(321));
    assert_eq!(dec_fut.grp_mand, AsnOpt::none());
    assert_eq!(dec_fut.grp_opt, AsnOpt::none());

    // 6. Standalone `decode_choice_trusted` / `encode_choice_trusted`:
    //    SingleRootChoice (0 index bits) & Align16Choice (align == 16!).
    let sr = SingleRootChoice::Only(200);
    let mut sr_buf = [0u8; 8];
    let mut srw = BitWriter::new(&mut sr_buf);
    // SAFETY: `schema.choices[1]` matches `SingleRootChoice`.
    unsafe { encode_choice_trusted(&mut srw, &mut pred, &schema, 1, &sr).unwrap() };
    let sr_wire = finish_uper_pdu(&mut srw).unwrap();
    assert_eq!(sr_wire, &[200u8]);
    // SAFETY: `schema.choices[1]` matches `SingleRootChoice`.
    let sr_dec: SingleRootChoice = unsafe {
        decode_choice_trusted(&mut BitReader::new(sr_wire), &mut arena, &schema, 1).unwrap()
    };
    assert_eq!(sr_dec, sr);

    for a16 in [
        Align16Choice::Big(-123_456_789_012_345_678_901i128),
        Align16Choice::UnknownExt {
            index: 3,
            raw: &[0x99, 0x88, 0x77],
        },
    ] {
        let mut b1 = [0u8; 64];
        let mut b2 = [0u8; 64];
        let mut w1 = BitWriter::new(&mut b1);
        let mut w2 = BitWriter::new(&mut b2);
        // SAFETY: `schema.choices[2]` matches `Align16Choice<'_>`.
        unsafe {
            encode_choice(&mut w1, &mut pred, &schema, 2, &a16).unwrap();
            encode_choice_trusted(&mut w2, &mut pred, &schema, 2, &a16).unwrap();
        }
        let e1 = finish_uper_pdu(&mut w1).unwrap();
        let e2 = finish_uper_pdu(&mut w2).unwrap();
        assert_eq!(e1, e2);
        let mut am1 = [0u8; 128];
        let mut a1 = BumpArena::new(&mut am1);
        let mut am2 = [0u8; 128];
        let mut a2 = BumpArena::new(&mut am2);
        // SAFETY: `schema.choices[2]` matches `Align16Choice<'a>`.
        let d1: Align16Choice<'_> =
            unsafe { decode_choice(&mut BitReader::new(e1), &mut a1, &schema, 2).unwrap() };
        // SAFETY: `schema.choices[2]` matches `Align16Choice<'a>`.
        let d2: Align16Choice<'_> = unsafe {
            decode_choice_trusted(&mut BitReader::new(e2), &mut a2, &schema, 2).unwrap()
        };
        assert_eq!(d1, a16);
        assert_eq!(d2, a16);
    }
}
