#![allow(unused_imports)]
use alloc::vec;
use alloc::vec::Vec;
use core::mem::{align_of, offset_of, size_of};

use vasn_ir::{
    AlphabetCompactFlags, AlphabetEntry, AperRegime, AperTypeDesc, IocDispatchKind,
    IocLookupResult, IocSetEntry, IocSetId, IocTables, IrTables, NO_CRITICALITIES, TypeFlags,
    TypeId, TypeKind, WideRangeEntry,
};

use crate::*;


#[test]
fn stage3b_aper_seq_exts_choice_ioc_and_fast_ext_enum() {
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

    // Verify RFC 2195 layouts against runtime repr types!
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

    // Verify actual `UnknownExt` & `Unknown` field offsets on live instances.
    let probe_choice = DemoChoice::UnknownExt {
        index: 0x1122_3344_5566_7788,
        raw: &[0xAA, 0xBB],
    };
    let p_c = (&probe_choice as *const DemoChoice<'_>).cast::<u8>();
    // SAFETY: `probe_choice` is an initialized `DemoChoice::UnknownExt` (`#[repr(C, u16)]`).
    unsafe {
        assert_eq!(p_c.cast::<u16>().read(), 4);
        let base = align_of::<DemoChoice<'_>>();
        assert_eq!(
            p_c.add(base + offset_of!(ChoiceUnknownExtPayload<'_>, index))
                .cast::<u64>()
                .read(),
            0x1122_3344_5566_7788
        );
        assert_eq!(
            p_c.add(base + offset_of!(ChoiceUnknownExtPayload<'_>, raw))
                .cast::<&[u8]>()
                .read(),
            &[0xAA, 0xBB]
        );
    }

    let probe_a16 = Align16Choice::UnknownExt {
        index: 99,
        raw: &[0xDE, 0xAD],
    };
    let p_a16 = (&probe_a16 as *const Align16Choice<'_>).cast::<u8>();
    // SAFETY: `probe_a16` is an initialized `Align16Choice::UnknownExt` with align 16.
    unsafe {
        assert_eq!(p_a16.cast::<u16>().read(), 1);
        let base = align_of::<Align16Choice<'_>>();
        assert_eq!(base, 16);
        assert_eq!(
            p_a16
                .add(base + offset_of!(ChoiceUnknownExtPayload<'_>, index))
                .cast::<u64>()
                .read(),
            99
        );
        assert_eq!(
            p_a16
                .add(base + offset_of!(ChoiceUnknownExtPayload<'_>, raw))
                .cast::<&[u8]>()
                .read(),
            &[0xDE, 0xAD]
        );
    }

    // Build IR & TableSchema.
    let mut t_ext_seq = AperTypeDesc::new_primitive(TypeKind::Sequence, AperRegime::None);
    t_ext_seq.flags = TypeFlags::EXTENSIBLE;
    let t_plain_seq = AperTypeDesc::new_primitive(TypeKind::Sequence, AperRegime::None);
    let t_i64_uncon = AperTypeDesc::new_primitive(TypeKind::Integer, AperRegime::Unconstrained);
    let t_i128_uncon = AperTypeDesc::new_primitive(TypeKind::Integer, AperRegime::Unconstrained);
    let aper_types = [t_ext_seq, t_plain_seq, t_i64_uncon, t_i128_uncon];

    let mut fields = Vec::new();
    // Struct 0: ExtSeqPdu root fields (6 fields)
    let s0_start = fields.len() as u32;
    fields.push(FieldLayoutEntry {
        offset: offset_of!(ExtSeqPdu<'_>, root_id) as u32,
        type_id: TypeId::new(100), // 0..=99
        storage_kind: FieldStorageKind::FastConstrainedU8.as_u8(),
        is_optional: FieldOptionalKind::MANDATORY,
        opt_value_offset: 0,
        aux: 0,
    });
    fields.push(FieldLayoutEntry {
        offset: offset_of!(ExtSeqPdu<'_>, cause) as u32,
        type_id: TypeId::INVALID,
        storage_kind: FieldStorageKind::FastExtEnum.as_u8(),
        is_optional: FieldOptionalKind::MANDATORY,
        opt_value_offset: 0,
        aux: 3, // 3 root variants
    });
    fields.push(FieldLayoutEntry {
        offset: offset_of!(ExtSeqPdu<'_>, nested_choice) as u32,
        type_id: TypeId::INVALID,
        storage_kind: FieldStorageKind::Choice.as_u8(),
        is_optional: FieldOptionalKind::MANDATORY,
        opt_value_offset: 0,
        aux: 0, // DemoChoice
    });
    fields.push(FieldLayoutEntry {
        offset: offset_of!(ExtSeqPdu<'_>, choice_list) as u32,
        type_id: TypeId::INVALID,
        storage_kind: FieldStorageKind::SeqOfTableStruct.as_u8(),
        is_optional: FieldOptionalKind::MANDATORY,
        opt_value_offset: 0,
        aux: 0, // SeqOf DemoChoice (IS_CHOICE)
    });
    fields.push(FieldLayoutEntry {
        offset: offset_of!(ExtSeqPdu<'_>, ie_u16) as u32,
        type_id: TypeId::INVALID,
        storage_kind: FieldStorageKind::NestedSeq.as_u8(),
        is_optional: FieldOptionalKind::MANDATORY,
        opt_value_offset: 0,
        aux: 1, // IeField
    });
    fields.push(FieldLayoutEntry {
        offset: offset_of!(ExtSeqPdu<'_>, ie_i64) as u32,
        type_id: TypeId::INVALID,
        storage_kind: FieldStorageKind::NestedSeq.as_u8(),
        is_optional: FieldOptionalKind::MANDATORY,
        opt_value_offset: 0,
        aux: 2, // I64IeField
    });

    // Struct 1: IeField (2 fields: u16 key + KeyedOpenType u16)
    let s1_start = fields.len() as u32;
    fields.push(FieldLayoutEntry {
        offset: offset_of!(IeField<'_>, ie_id) as u32,
        type_id: TypeId::new(65536),
        storage_kind: FieldStorageKind::FastConstrainedU16.as_u8(),
        is_optional: FieldOptionalKind::MANDATORY,
        opt_value_offset: 0,
        aux: 0,
    });
    fields.push(FieldLayoutEntry {
        offset: offset_of!(IeField<'_>, value) as u32,
        type_id: TypeId::INVALID,
        storage_kind: FieldStorageKind::KeyedOpenType.as_u8(),
        is_optional: FieldOptionalKind::MANDATORY,
        opt_value_offset: 0,
        aux: 0,
    });

    // Struct 2: I64IeField (2 fields: i64 key + KeyedOpenType i64)
    let s2_start = fields.len() as u32;
    fields.push(FieldLayoutEntry {
        offset: offset_of!(I64IeField<'_>, key) as u32,
        type_id: TypeId::new(2), // t_i64_uncon
        storage_kind: FieldStorageKind::IntI64.as_u8(),
        is_optional: FieldOptionalKind::MANDATORY,
        opt_value_offset: 0,
        aux: 0,
    });
    fields.push(FieldLayoutEntry {
        offset: offset_of!(I64IeField<'_>, value) as u32,
        type_id: TypeId::INVALID,
        storage_kind: FieldStorageKind::KeyedOpenType.as_u8(),
        is_optional: FieldOptionalKind::MANDATORY,
        opt_value_offset: 0,
        aux: 1,
    });

    // Extension items for Struct 0:
    // Item 0: standalone `ext_standalone: AsnOpt<u16>` (0..=1000)
    let ext0_start = fields.len() as u32;
    fields.push(FieldLayoutEntry {
        offset: offset_of!(ExtSeqPdu<'_>, ext_standalone) as u32,
        type_id: TypeId::new(1001),
        storage_kind: FieldStorageKind::FastConstrainedU16.as_u8(),
        is_optional: FieldOptionalKind::OPTIONAL,
        opt_value_offset: AsnOpt::<u16>::VALUE_OFFSET as u16,
        aux: 0,
    });
    // Item 1: group `[[ grp_mand: u8 (0..=15), grp_opt: u16 (0..=4095) OPTIONAL ]]`
    let ext1_start = fields.len() as u32;
    fields.push(FieldLayoutEntry {
        offset: offset_of!(ExtSeqPdu<'_>, grp_mand) as u32,
        type_id: TypeId::new(16),
        storage_kind: FieldStorageKind::FastConstrainedU8.as_u8(),
        is_optional: FieldOptionalKind::EXT_GROUP_MANDATORY,
        opt_value_offset: AsnOpt::<u8>::VALUE_OFFSET as u16,
        aux: 0,
    });
    fields.push(FieldLayoutEntry {
        offset: offset_of!(ExtSeqPdu<'_>, grp_opt) as u32,
        type_id: TypeId::new(4096),
        storage_kind: FieldStorageKind::FastConstrainedU16.as_u8(),
        is_optional: FieldOptionalKind::OPTIONAL,
        opt_value_offset: AsnOpt::<u16>::VALUE_OFFSET as u16,
        aux: 0,
    });

    // Choice 0: DemoChoice (root: Release, SetupU16; ext: ExtFlag, ExtUnit; + UnknownExt)
    let c0_start = fields.len() as u32;
    let c0_base = align_of::<DemoChoice<'_>>() as u32;
    fields.push(FieldLayoutEntry {
        offset: 0,
        type_id: TypeId::INVALID,
        storage_kind: FieldStorageKind::Null.as_u8(),
        is_optional: 0,
        opt_value_offset: 0,
        aux: 0,
    });
    fields.push(FieldLayoutEntry {
        offset: c0_base,
        type_id: TypeId::new(65536),
        storage_kind: FieldStorageKind::FastConstrainedU16.as_u8(),
        is_optional: 0,
        opt_value_offset: 0,
        aux: 0,
    });
    fields.push(FieldLayoutEntry {
        offset: c0_base,
        type_id: TypeId::INVALID,
        storage_kind: FieldStorageKind::Bool.as_u8(),
        is_optional: 0,
        opt_value_offset: 0,
        aux: 0,
    });
    fields.push(FieldLayoutEntry {
        offset: 0,
        type_id: TypeId::INVALID,
        storage_kind: FieldStorageKind::Null.as_u8(),
        is_optional: 0,
        opt_value_offset: 0,
        aux: 0,
    });

    // Choice 1: SingleRootChoice (root_count == 1 -> 0 index bits, X.691 §23.4)
    let c1_start = fields.len() as u32;
    fields.push(FieldLayoutEntry {
        offset: align_of::<SingleRootChoice>() as u32,
        type_id: TypeId::new(256),
        storage_kind: FieldStorageKind::FastConstrainedU16.as_u8(),
        is_optional: 0,
        opt_value_offset: 0,
        aux: 0,
    });

    // Choice 2: Align16Choice (align == 16!)
    let c2_start = fields.len() as u32;
    fields.push(FieldLayoutEntry {
        offset: align_of::<Align16Choice<'_>>() as u32,
        type_id: TypeId::new(3), // t_i128_uncon
        storage_kind: FieldStorageKind::IntI128.as_u8(),
        is_optional: 0,
        opt_value_offset: 0,
        aux: 0,
    });

    // IOC 0 variants (sorted keys u16: [7, 59, 105])
    let ioc0_start = fields.len() as u32;
    let ioc0_base = align_of::<DemoIeValue<'_>>() as u32;
    fields.push(FieldLayoutEntry {
        offset: ioc0_base,
        type_id: TypeId::new(65536),
        storage_kind: FieldStorageKind::FastConstrainedU16.as_u8(),
        is_optional: 0,
        opt_value_offset: 0,
        aux: 0,
    });
    fields.push(FieldLayoutEntry {
        offset: ioc0_base,
        type_id: TypeId::INVALID,
        storage_kind: FieldStorageKind::InlineBytes.as_u8(),
        is_optional: 0,
        opt_value_offset: 0,
        aux: 3,
    });
    fields.push(FieldLayoutEntry {
        offset: 0,
        type_id: TypeId::INVALID,
        storage_kind: FieldStorageKind::Null.as_u8(),
        is_optional: 0,
        opt_value_offset: 0,
        aux: 0,
    });

    // IOC 1 variants (sorted keys i64: [-500, 100_000])
    let ioc1_start = fields.len() as u32;
    let ioc1_base = align_of::<DemoI64Open<'_>>() as u32;
    fields.push(FieldLayoutEntry {
        offset: ioc1_base,
        type_id: TypeId::new(1000),
        storage_kind: FieldStorageKind::FastConstrainedU16.as_u8(),
        is_optional: 0,
        opt_value_offset: 0,
        aux: 0,
    });
    fields.push(FieldLayoutEntry {
        offset: ioc1_base,
        type_id: TypeId::new(1_000_000),
        storage_kind: FieldStorageKind::FastConstrainedU32.as_u8(),
        is_optional: 0,
        opt_value_offset: 0,
        aux: 0,
    });

    let structs = [
        StructLayout {
            type_id: TypeId::new(0), // t_ext_seq
            fields_start: s0_start,
            field_count: 6,
            struct_align: align_of::<ExtSeqPdu<'_>>() as u16,
            struct_size: size_of::<ExtSeqPdu<'_>>() as u32,
            ext_desc_idx: 0,
            _pad: 0,
        },
        StructLayout {
            type_id: TypeId::new(1),
            fields_start: s1_start,
            field_count: 2,
            struct_align: align_of::<IeField<'_>>() as u16,
            struct_size: size_of::<IeField<'_>>() as u32,
            ext_desc_idx: NO_EXT_DESC,
            _pad: 0,
        },
        StructLayout {
            type_id: TypeId::new(1),
            fields_start: s2_start,
            field_count: 2,
            struct_align: align_of::<I64IeField<'_>>() as u16,
            struct_size: size_of::<I64IeField<'_>>() as u32,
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

    let schema = AperTableSchema {
        ir: IrTables {
            aper_types: &aper_types,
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
        struct_exts: &struct_exts,
        ext_items: &ext_items,
        choices: &choices,
        ioc_tables: &ioc_tables,
        ioc_keys_u16: &ioc_keys_u16,
        ioc_keys_i64: &ioc_keys_i64,
        flat_ie: AperFlatIeTables::EMPTY,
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

    // 2. Round-trip checked & trusted across ext_bit==0, standalone ext, group ext (with & without opt),
    //    FastExtEnum (root & ext), CHOICE (root/ext/UnknownExt), SeqOfChoice, and KeyedOpenType (u16/i64/Unknown).
    for sample in [
        // Case A: ext_bit == 0, root enum, known u16 & i64 IOCs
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
        // Case B: ext_bit == 1 (standalone + group WITH optional), ext enum, UnknownExt choice, Unknown IOCs!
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
        // Case C: ext_bit == 1 (group present WITHOUT optional, standalone absent), UnitIe IOC, ExtUnit choice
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
        let ec = finish_aper_pdu(&mut wc).unwrap();
        let et = finish_aper_pdu(&mut wt).unwrap();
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
    let wire = finish_aper_pdu(&mut w).unwrap();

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

    // 4. Verify mandatory-in-group `None` while optional-in-group is `Some` -> `InvalidConstraint`.
    let mut bad_grp = no_ext_sample;
    bad_grp.grp_opt = AsnOpt::some(10);
    let mut err_buf = [0u8; 128];
    // SAFETY: `schema.structs[0]` matches `ExtSeqPdu<'_>`.
    let bad_grp_res = unsafe {
        encode_struct_trusted(&mut BitWriter::new(&mut err_buf), &mut pred, &schema, 0, &bad_grp)
    };
    assert_eq!(bad_grp_res, Err(CodecError::InvalidConstraint));

    // 5. Verify `ext_bit == 1` with unknown future extension addition (index 2) is skipped cleanly!
    let mut fut_buf = [0u8; 128];
    let mut fw = BitWriter::new(&mut fut_buf);
    // Hand-encode ExtSeqPdu root with ext_bit = 1:
    encode_bool(&mut fw, true).unwrap(); // ext_bit = 1
    encode_constrained_int(&mut fw, 7, 0, 100).unwrap(); // root_id = 7
    encode_enumerated(&mut fw, EnumIndex::Root(0), 3, true).unwrap(); // cause = RadioNetwork
    encode_bool(&mut fw, false).unwrap(); // nested_choice ext=0
    encode_constrained_int(&mut fw, 0, 0, 2).unwrap(); // Release
    encode_length_constrained(&mut fw, 0, 0, 8).unwrap(); // choice_list = []
    encode_constrained_int(&mut fw, 7, 0, 65536).unwrap(); // ie_u16.ie_id = 7
    encode_open_type_predicted(&mut fw, 0, &mut pred, |sub| {
        encode_constrained_int(sub, 55, 0, 65536)
    })
    .unwrap();
    encode_unconstrained_int_i128(&mut fw, -500).unwrap(); // ie_i64.key = -500
    encode_open_type_predicted(&mut fw, 1, &mut pred, |sub| {
        encode_constrained_int(sub, 12, 0, 1000)
    })
    .unwrap();
    // Extensions: n = 3 (items 0, 1, + unknown item 2), bitmap = 1, 0, 1
    let _ = encode_normally_small_length(&mut fw, 3).unwrap();
    fw.write_bits(0b101, 3).unwrap();
    // Item 0 (ext_standalone = 321):
    encode_open_type_predicted(&mut fw, 2, &mut pred, |sub| {
        encode_constrained_int(sub, 321, 0, 1001)
    })
    .unwrap();
    // Unknown item 2 (future extension bytes [0xCA, 0xFE]):
    encode_open_type_raw(&mut fw, &[0xCA, 0xFE]).unwrap();
    let fut_wire = finish_aper_pdu(&mut fw).unwrap();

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
    //    SingleRootChoice (0 index bits!) & Align16Choice (align == 16!).
    let sr = SingleRootChoice::Only(200);
    let mut sr_buf = [0u8; 8];
    let mut srw = BitWriter::new(&mut sr_buf);
    // SAFETY: `schema.choices[1]` matches `SingleRootChoice`.
    unsafe { encode_choice_trusted(&mut srw, &mut pred, &schema, 1, &sr).unwrap() };
    let sr_wire = finish_aper_pdu(&mut srw).unwrap();
    assert_eq!(sr_wire, &[200u8]); // Exactly 1 byte (0 index bits + 1-octet aligned 200)!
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
        let e1 = finish_aper_pdu(&mut w1).unwrap();
        let e2 = finish_aper_pdu(&mut w2).unwrap();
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
