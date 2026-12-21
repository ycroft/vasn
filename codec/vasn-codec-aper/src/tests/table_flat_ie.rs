//! Unit tests for the APER flat-IE table runtime (`--flatten-protocol-ie`, L1/L2/L3/PDU envelopes).

use core::mem;

use vasn_ir::{AperRegime, AperTypeDesc, IrTables, TypeId, TypeKind};
use vasn_simd::{AsnOpt, BitReader, BitWriter, BumpArena, CodecError, OpenTypeLenPredictor};

use crate::primitives::{
    encode_bool, encode_constrained_int, encode_length_constrained, encode_open_type_raw,
};
use crate::table::{
    AperFlatIeTables, AperTableSchema, ChoiceLayoutFlags, FieldLayoutEntry, FieldOptionalKind,
    FieldStorageKind, FlatChoiceExtLayout, FlatIeContainerFlags, FlatIeContainerLayout,
    FlatIeItemMeta, FlatPduEnvelopeFlags, FlatPduEnvelopeLayout, FlatSingleIeDesc,
    FlatSingleIeFlags, NO_EXT_DESC, RawExtContainer, RawProtocolIe, SeqOfTableDesc,
    SeqOfTableFlags, StructLayout, decode_flat_choice_ext, decode_flat_choice_ext_trusted,
    decode_flat_ie_container, decode_flat_ie_container_trusted, decode_flat_pdu_envelope,
    decode_flat_pdu_envelope_trusted, decode_struct, decode_struct_trusted, encode_flat_choice_ext,
    encode_flat_choice_ext_trusted, encode_flat_ie_container, encode_flat_ie_container_trusted,
    encode_flat_pdu_envelope, encode_flat_pdu_envelope_trusted, encode_struct,
    encode_struct_trusted,
};

#[test]
fn rfc2195_raw_protocol_ie_enum_payload_offset_matches_enum_align() {
    #[repr(C, u16)]
    #[allow(dead_code)]
    #[derive(Copy, Clone, Debug, PartialEq, Eq)]
    enum Align8Enum<'a> {
        Small(u32),
        Unknown(RawProtocolIe<'a>),
    }

    #[repr(C, u16)]
    #[allow(dead_code)]
    #[derive(Copy, Clone, Debug, PartialEq, Eq)]
    enum Align16Enum<'a> {
        Wide(u128),
        Unknown(RawProtocolIe<'a>),
    }

    let raw_bytes: &[u8] = &[0xDE, 0xAD, 0xBE, 0xEF];
    let ie = RawProtocolIe {
        id: 0x1234,
        criticality: 2,
        value: raw_bytes,
    };

    let e8 = Align8Enum::Unknown(ie);
    assert_eq!(mem::align_of::<Align8Enum<'_>>(), 8);
    let p8 = (&e8 as *const Align8Enum<'_>).cast::<u8>();
    // SAFETY: RFC 2195 `#[repr(C, u16)]` places tag at 0 and union payload at `align_of::<E>()`.
    let (tag8, read8) = unsafe {
        (
            p8.cast::<u16>().read(),
            p8.add(mem::align_of::<Align8Enum<'_>>())
                .cast::<RawProtocolIe<'_>>()
                .read(),
        )
    };
    assert_eq!(tag8, 1);
    assert_eq!(read8, ie);

    let e16 = Align16Enum::Unknown(ie);
    assert_eq!(mem::align_of::<Align16Enum<'_>>(), 16);
    let p16 = (&e16 as *const Align16Enum<'_>).cast::<u8>();
    // SAFETY: RFC 2195 `#[repr(C, u16)]` places tag at 0 and union payload at `align_of::<E>()`.
    let (tag16, read16) = unsafe {
        (
            p16.cast::<u16>().read(),
            p16.add(mem::align_of::<Align16Enum<'_>>())
                .cast::<RawProtocolIe<'_>>()
                .read(),
        )
    };
    assert_eq!(tag16, 1);
    assert_eq!(read16, ie);
}

#[test]
fn flat_ie_container_l1_l2_l3_and_pdu_envelope_end_to_end() {
    // Inner list item unwrapped by L1-List (`SEQUENCE OF ProtocolIE-SingleContainer`)
    #[repr(C)]
    #[derive(Copy, Clone, Debug, PartialEq, Eq)]
    struct BearerItem {
        bearer_id: u8, // constrained 0..15
    }

    // L3 non-empty extension container (`SIZE(1..65535)`)
    #[repr(C)]
    #[derive(Copy, Clone, Debug, PartialEq, Eq)]
    struct DemoExt<'a> {
        ext_val: AsnOpt<u16>,
        unknown_ies: &'a [RawProtocolIe<'a>],
    }

    // Normal struct with BOTH an empty L3 `Option<&'a RawExtContainer<'a>>` and a non-empty `Option<&'a DemoExt<'a>>`
    #[repr(C)]
    #[derive(Copy, Clone, Debug, PartialEq, Eq)]
    struct CarrierSeq<'a> {
        code: u8,
        empty_ext: Option<&'a RawExtContainer<'a>>,
        typed_ext: Option<&'a DemoExt<'a>>,
    }

    // L1-ChoiceExt: wire roots = [0: Alpha(u8), 1: choice-Extensions, 2: Beta(u16)]
    #[repr(C, u16)]
    #[derive(Copy, Clone, Debug, PartialEq, Eq)]
    enum FlatChoice<'a> {
        Alpha(u8),
        Beta(u16),
        PromotedGamma(u32),
        UnknownExt(RawProtocolIe<'a>),
    }

    // L2 Flattened `ProtocolIE-Container` with 10 entries (> 8 -> exercises `HAS_SORTED_INDEX` + `remap`)
    // Declaration order intentionally NOT sorted by ID (mirrors 3GPP `InitialUEMessage-IEs`: id 134 before id 96!).
    #[repr(C)]
    #[derive(Copy, Clone, Debug, PartialEq, Eq)]
    struct FlatMsg<'a> {
        ie_mand_a: u16,                         // id=134 (mandatory)
        ie_opt_b: AsnOpt<u8>,                   // id=96  (optional inline)
        ie_opt_ref_c: Option<&'a CarrierSeq<'a>>, // id=100 (optional arena ref)
        ie_list_d: &'a [BearerItem],            // id=16  (mandatory L1-List SingleIe)
        ie_choice_e: AsnOpt<FlatChoice<'a>>,    // id=200 (optional L1-ChoiceExt)
        ie_opt_f: AsnOpt<u8>,                   // id=10
        ie_opt_g: AsnOpt<u8>,                   // id=20
        ie_opt_h: AsnOpt<u8>,                   // id=30
        ie_opt_i: AsnOpt<u8>,                   // id=40
        ie_opt_j: AsnOpt<u8>,                   // id=50
        unknown_ies: &'a [RawProtocolIe<'a>],
    }

    // Top-level PDU envelope (`InitiatingMessage`) with `&'a FlatMsg<'a>` arena-boxed variant
    #[repr(C, u16)]
    #[derive(Copy, Clone, Debug, PartialEq, Eq)]
    enum FlatInitiating<'a> {
        DemoProc(&'a FlatMsg<'a>), // procedureCode = 12, criticality = 1 (ignore)
        Unknown(RawProtocolIe<'a>),
    }

    // Minimal IR descriptors:
    // TypeId(0): BearerItem SEQUENCE { 1 mandatory root, non-ext }
    // TypeId(1): CarrierSeq SEQUENCE { 1 mandatory + 2 optional root, non-ext }
    let mut seq0 = AperTypeDesc::new_primitive(TypeKind::Sequence, AperRegime::ConstrainedBitField);
    seq0.payload_count = 1;
    let mut seq1 = AperTypeDesc::new_primitive(TypeKind::Sequence, AperRegime::ConstrainedBitField);
    seq1.payload_count = 3;
    seq1.preamble_bits = 2;
    let aper_types = [seq0, seq1];

    // Schema fields layout:
    // [0]: BearerItem.bearer_id (FastConstrainedU8, lb=0, range=16)
    // [1..4]: CarrierSeq { code, empty_ext (OPT_ARENA_REF OptRawExtContainer), typed_ext (OPT_ARENA_REF FlatIeContainer(1)) }
    // [4]: SingleIe inner field (NestedSeq(0) = BearerItem)
    // [5..8]: FlatChoice variants [Alpha(u8), Beta(u16), PromotedGamma(u32)]
    // [8]: DemoExt.ext_val (OPTIONAL FastConstrainedU16)
    // [9..19]: FlatMsg 10 IE fields
    // [19]: FlatInitiating::DemoProc (MANDATORY_ARENA_REF FlatIeContainer(0))
    let fields = [
        // 0: BearerItem.bearer_id
        FieldLayoutEntry {
            offset: mem::offset_of!(BearerItem, bearer_id) as u32,
            type_id: TypeId::new(16),
            storage_kind: FieldStorageKind::FastConstrainedU8.as_u8(),
            is_optional: FieldOptionalKind::MANDATORY,
            opt_value_offset: 0,
            aux: 0,
        },
        // 1: CarrierSeq.code
        FieldLayoutEntry {
            offset: mem::offset_of!(CarrierSeq<'static>, code) as u32,
            type_id: TypeId::new(256),
            storage_kind: FieldStorageKind::FastConstrainedU8.as_u8(),
            is_optional: FieldOptionalKind::MANDATORY,
            opt_value_offset: 0,
            aux: 0,
        },
        // 2: CarrierSeq.empty_ext
        FieldLayoutEntry {
            offset: mem::offset_of!(CarrierSeq<'static>, empty_ext) as u32,
            type_id: TypeId::INVALID,
            storage_kind: FieldStorageKind::OptRawExtContainer.as_u8(),
            is_optional: FieldOptionalKind::OPT_ARENA_REF,
            opt_value_offset: 0,
            aux: 0,
        },
        // 3: CarrierSeq.typed_ext
        FieldLayoutEntry {
            offset: mem::offset_of!(CarrierSeq<'static>, typed_ext) as u32,
            type_id: TypeId::INVALID,
            storage_kind: FieldStorageKind::FlatIeContainer.as_u8(),
            is_optional: FieldOptionalKind::OPT_ARENA_REF,
            opt_value_offset: 0,
            aux: 1, // DemoExt container_idx = 1
        },
        // 4: SingleIe inner payload (BearerItem)
        FieldLayoutEntry {
            offset: 0,
            type_id: TypeId::new(0),
            storage_kind: FieldStorageKind::NestedSeq.as_u8(),
            is_optional: FieldOptionalKind::MANDATORY,
            opt_value_offset: 0,
            aux: 0,
        },
        // 5: FlatChoice::Alpha(u8)
        FieldLayoutEntry {
            offset: mem::align_of::<FlatChoice<'static>>() as u32,
            type_id: TypeId::new(256),
            storage_kind: FieldStorageKind::FastConstrainedU8.as_u8(),
            is_optional: FieldOptionalKind::MANDATORY,
            opt_value_offset: 0,
            aux: 0,
        },
        // 6: FlatChoice::Beta(u16)
        FieldLayoutEntry {
            offset: mem::align_of::<FlatChoice<'static>>() as u32,
            type_id: TypeId::new(65536),
            storage_kind: FieldStorageKind::FastConstrainedU16.as_u8(),
            is_optional: FieldOptionalKind::MANDATORY,
            opt_value_offset: 0,
            aux: 0,
        },
        // 7: FlatChoice::PromotedGamma(u32)
        FieldLayoutEntry {
            offset: mem::align_of::<FlatChoice<'static>>() as u32,
            type_id: TypeId::new(65536),
            storage_kind: FieldStorageKind::FastConstrainedU32.as_u8(),
            is_optional: FieldOptionalKind::MANDATORY,
            opt_value_offset: 0,
            aux: 0,
        },
        // 8: DemoExt.ext_val
        FieldLayoutEntry {
            offset: mem::offset_of!(DemoExt<'static>, ext_val) as u32,
            type_id: TypeId::new(65536),
            storage_kind: FieldStorageKind::FastConstrainedU16.as_u8(),
            is_optional: FieldOptionalKind::OPTIONAL,
            opt_value_offset: AsnOpt::<u16>::VALUE_OFFSET as u16,
            aux: 0,
        },
        // 9..19: FlatMsg fields (10 entries in declaration order)
        FieldLayoutEntry {
            offset: mem::offset_of!(FlatMsg<'static>, ie_mand_a) as u32,
            type_id: TypeId::new(65536),
            storage_kind: FieldStorageKind::FastConstrainedU16.as_u8(),
            is_optional: FieldOptionalKind::MANDATORY,
            opt_value_offset: 0,
            aux: 0,
        },
        FieldLayoutEntry {
            offset: mem::offset_of!(FlatMsg<'static>, ie_opt_b) as u32,
            type_id: TypeId::new(256),
            storage_kind: FieldStorageKind::FastConstrainedU8.as_u8(),
            is_optional: FieldOptionalKind::OPTIONAL,
            opt_value_offset: AsnOpt::<u8>::VALUE_OFFSET as u16,
            aux: 0,
        },
        FieldLayoutEntry {
            offset: mem::offset_of!(FlatMsg<'static>, ie_opt_ref_c) as u32,
            type_id: TypeId::new(1),
            storage_kind: FieldStorageKind::NestedSeq.as_u8(),
            is_optional: FieldOptionalKind::OPT_ARENA_REF,
            opt_value_offset: 0,
            aux: 1, // CarrierSeq
        },
        FieldLayoutEntry {
            offset: mem::offset_of!(FlatMsg<'static>, ie_list_d) as u32,
            type_id: TypeId::INVALID,
            storage_kind: FieldStorageKind::SeqOfTableStruct.as_u8(),
            is_optional: FieldOptionalKind::MANDATORY,
            opt_value_offset: 0,
            aux: 0, // seq_of_tables[0] (SINGLE_IE)
        },
        FieldLayoutEntry {
            offset: mem::offset_of!(FlatMsg<'static>, ie_choice_e) as u32,
            type_id: TypeId::INVALID,
            storage_kind: FieldStorageKind::FlatChoiceWithExt.as_u8(),
            is_optional: FieldOptionalKind::OPTIONAL,
            opt_value_offset: AsnOpt::<FlatChoice<'static>>::VALUE_OFFSET as u16,
            aux: 0, // flat_ie.choices[0]
        },
        FieldLayoutEntry {
            offset: mem::offset_of!(FlatMsg<'static>, ie_opt_f) as u32,
            type_id: TypeId::new(256),
            storage_kind: FieldStorageKind::FastConstrainedU8.as_u8(),
            is_optional: FieldOptionalKind::OPTIONAL,
            opt_value_offset: AsnOpt::<u8>::VALUE_OFFSET as u16,
            aux: 0,
        },
        FieldLayoutEntry {
            offset: mem::offset_of!(FlatMsg<'static>, ie_opt_g) as u32,
            type_id: TypeId::new(256),
            storage_kind: FieldStorageKind::FastConstrainedU8.as_u8(),
            is_optional: FieldOptionalKind::OPTIONAL,
            opt_value_offset: AsnOpt::<u8>::VALUE_OFFSET as u16,
            aux: 0,
        },
        FieldLayoutEntry {
            offset: mem::offset_of!(FlatMsg<'static>, ie_opt_h) as u32,
            type_id: TypeId::new(256),
            storage_kind: FieldStorageKind::FastConstrainedU8.as_u8(),
            is_optional: FieldOptionalKind::OPTIONAL,
            opt_value_offset: AsnOpt::<u8>::VALUE_OFFSET as u16,
            aux: 0,
        },
        FieldLayoutEntry {
            offset: mem::offset_of!(FlatMsg<'static>, ie_opt_i) as u32,
            type_id: TypeId::new(256),
            storage_kind: FieldStorageKind::FastConstrainedU8.as_u8(),
            is_optional: FieldOptionalKind::OPTIONAL,
            opt_value_offset: AsnOpt::<u8>::VALUE_OFFSET as u16,
            aux: 0,
        },
        FieldLayoutEntry {
            offset: mem::offset_of!(FlatMsg<'static>, ie_opt_j) as u32,
            type_id: TypeId::new(256),
            storage_kind: FieldStorageKind::FastConstrainedU8.as_u8(),
            is_optional: FieldOptionalKind::OPTIONAL,
            opt_value_offset: AsnOpt::<u8>::VALUE_OFFSET as u16,
            aux: 0,
        },
        // 19: FlatInitiating::DemoProc(&'a FlatMsg<'a>)
        FieldLayoutEntry {
            offset: mem::align_of::<FlatInitiating<'static>>() as u32,
            type_id: TypeId::INVALID,
            storage_kind: FieldStorageKind::FlatIeContainer.as_u8(),
            is_optional: FieldOptionalKind::MANDATORY_ARENA_REF,
            opt_value_offset: 0,
            aux: 0, // FlatMsg container_idx = 0
        },
    ];

    let structs = [
        StructLayout {
            type_id: TypeId::new(0),
            fields_start: 0,
            field_count: 1,
            struct_align: mem::align_of::<BearerItem>() as u16,
            struct_size: mem::size_of::<BearerItem>() as u32,
            ext_desc_idx: NO_EXT_DESC,
            _pad: 0,
        },
        StructLayout {
            type_id: TypeId::new(1),
            fields_start: 1,
            field_count: 3,
            struct_align: mem::align_of::<CarrierSeq<'static>>() as u16,
            struct_size: mem::size_of::<CarrierSeq<'static>>() as u32,
            ext_desc_idx: NO_EXT_DESC,
            _pad: 0,
        },
    ];

    let seq_of_tables = [SeqOfTableDesc {
        elem_struct_idx: 0, // single_ies[0]
        flags: SeqOfTableFlags::SINGLE_IE,
        _pad: 0,
        lb: 0,
        ub: 256,
    }];

    let single_ies = [FlatSingleIeDesc {
        field_idx: 4,
        ie_id: 52,
        elem_size: mem::size_of::<BearerItem>() as u16,
        criticality: 0, // reject
        elem_align: mem::align_of::<BearerItem>() as u8,
        flags: FlatSingleIeFlags::NONE,
        _pad: 0,
    }];

    // ie_items layout:
    // [0..10]: FlatMsg 10 items in declaration order (IDs: 134, 96, 100, 16, 200, 10, 20, 30, 40, 50)
    // [10..11]: DemoExt 1 item (id=501)
    // [11..12]: FlatChoice promoted ext item (id=777)
    // [12..13]: FlatInitiating item (procedureCode=12, crit=1)
    let ie_items = [
        FlatIeItemMeta { id: 134, criticality: 0, is_mandatory: 1 },
        FlatIeItemMeta { id: 96, criticality: 1, is_mandatory: 0 },
        FlatIeItemMeta { id: 100, criticality: 1, is_mandatory: 0 },
        FlatIeItemMeta { id: 16, criticality: 0, is_mandatory: 1 },
        FlatIeItemMeta { id: 200, criticality: 1, is_mandatory: 0 },
        FlatIeItemMeta { id: 10, criticality: 1, is_mandatory: 0 },
        FlatIeItemMeta { id: 20, criticality: 1, is_mandatory: 0 },
        FlatIeItemMeta { id: 30, criticality: 1, is_mandatory: 0 },
        FlatIeItemMeta { id: 40, criticality: 1, is_mandatory: 0 },
        FlatIeItemMeta { id: 50, criticality: 1, is_mandatory: 0 },
        // 10: DemoExt
        FlatIeItemMeta { id: 501, criticality: 1, is_mandatory: 0 },
        // 11: FlatChoice promoted ext
        FlatIeItemMeta { id: 777, criticality: 0, is_mandatory: 1 },
        // 12: FlatInitiating
        FlatIeItemMeta { id: 12, criticality: 1, is_mandatory: 1 },
    ];

    // Sorted u16 keys for FlatMsg (10 entries -> sorted order + decl remap):
    // 10->5, 16->3, 20->6, 30->7, 40->8, 50->9, 96->1, 100->2, 134->0, 200->4
    let ioc_keys_u16 = [10u16, 16, 20, 30, 40, 50, 96, 100, 134, 200, 12];
    let sorted_remap = [5u8, 3, 6, 7, 8, 9, 1, 2, 0, 4];

    let containers = [
        // 0: FlatMsg (HAS_OUTER_SEQ_EXT | EXTENSIBLE | HAS_SORTED_INDEX)
        FlatIeContainerLayout {
            mandatory_mask: (1u64 << 0) | (1u64 << 3),
            fields_start: 9,
            items_start: 0,
            sorted_keys_start: 0,
            remap_start: 0,
            struct_size: mem::size_of::<FlatMsg<'static>>() as u16,
            unknown_offset: mem::offset_of!(FlatMsg<'static>, unknown_ies) as u16,
            struct_align: mem::align_of::<FlatMsg<'static>>() as u8,
            entry_count: 10,
            flags: FlatIeContainerFlags::HAS_OUTER_SEQ_EXT
                | FlatIeContainerFlags::EXTENSIBLE
                | FlatIeContainerFlags::HAS_SORTED_INDEX,
            _pad: 0,
        },
        // 1: DemoExt (IS_EXT_CONTAINER | EXTENSIBLE)
        FlatIeContainerLayout {
            mandatory_mask: 0,
            fields_start: 8,
            items_start: 10,
            sorted_keys_start: 0,
            remap_start: 0,
            struct_size: mem::size_of::<DemoExt<'static>>() as u16,
            unknown_offset: mem::offset_of!(DemoExt<'static>, unknown_ies) as u16,
            struct_align: mem::align_of::<DemoExt<'static>>() as u8,
            entry_count: 1,
            flags: FlatIeContainerFlags::IS_EXT_CONTAINER | FlatIeContainerFlags::EXTENSIBLE,
            _pad: 0,
        },
    ];

    let flat_choices = [FlatChoiceExtLayout {
        variants_start: 5,
        ext_items_start: 11,
        wire_root_count: 3, // 0:Alpha, 1:choice-Extensions, 2:Beta
        ext_alt_idx: 1,
        ext_ie_count: 1,
        choice_size: mem::size_of::<FlatChoice<'static>>() as u16,
        choice_align: mem::align_of::<FlatChoice<'static>>() as u8,
        flags: ChoiceLayoutFlags::NONE,
        _pad: 0,
    }];

    let pdu_envelopes = [FlatPduEnvelopeLayout {
        variants_start: 19,
        items_start: 12,
        keys_start: 10,
        entry_count: 1,
        enum_size: mem::size_of::<FlatInitiating<'static>>() as u16,
        enum_align: mem::align_of::<FlatInitiating<'static>>() as u8,
        flags: FlatPduEnvelopeFlags::HAS_SORTED_KEYS,
        _pad: 0,
    }];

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
        struct_exts: &[],
        ext_items: &[],
        choices: &[],
        ioc_tables: &[],
        ioc_keys_u16: &ioc_keys_u16,
        ioc_keys_i64: &[],
        flat_ie: AperFlatIeTables {
            containers: &containers,
            ie_items: &ie_items,
            sorted_remap: &sorted_remap,
            single_ies: &single_ies,
            choices: &flat_choices,
            pdu_envelopes: &pdu_envelopes,
            ops: Some(&crate::table::APER_FLAT_IE_OPS),
        },
    };

    // 1. Round-trip complete PDU envelope containing L1-List, L1-ChoiceExt, L2 container, L3 empty + typed ext, and 10 unknown IEs (spill path)!
    let raw_ext_ies = [RawProtocolIe {
        id: 9001,
        criticality: 1,
        value: &[0x42, 0x99],
    }];
    let empty_ext_val = RawExtContainer {
        unknown_ies: &raw_ext_ies,
    };
    let typed_ext_val = DemoExt {
        ext_val: AsnOpt::Some(0xCAFE),
        unknown_ies: &[],
    };
    let carrier = CarrierSeq {
        code: 0x7A,
        empty_ext: Some(&empty_ext_val),
        typed_ext: Some(&typed_ext_val),
    };
    let bearers = [BearerItem { bearer_id: 5 }, BearerItem { bearer_id: 11 }];
    let spill_unknowns = [
        RawProtocolIe { id: 8001, criticality: 1, value: &[0x01] },
        RawProtocolIe { id: 8002, criticality: 1, value: &[0x02] },
        RawProtocolIe { id: 8003, criticality: 1, value: &[0x03] },
        RawProtocolIe { id: 8004, criticality: 1, value: &[0x04] },
        RawProtocolIe { id: 8005, criticality: 1, value: &[0x05] },
        RawProtocolIe { id: 8006, criticality: 1, value: &[0x06] },
        RawProtocolIe { id: 8007, criticality: 1, value: &[0x07] },
        RawProtocolIe { id: 8008, criticality: 1, value: &[0x08] },
        RawProtocolIe { id: 8009, criticality: 1, value: &[0x09] },
        RawProtocolIe { id: 8010, criticality: 2, value: &[0x0A, 0x0B] },
    ];
    let msg = FlatMsg {
        ie_mand_a: 0x1234,
        ie_opt_b: AsnOpt::None,
        ie_opt_ref_c: Some(&carrier),
        ie_list_d: &bearers,
        ie_choice_e: AsnOpt::Some(FlatChoice::PromotedGamma(0xABCD)),
        ie_opt_f: AsnOpt::None,
        ie_opt_g: AsnOpt::Some(0x55),
        ie_opt_h: AsnOpt::None,
        ie_opt_i: AsnOpt::None,
        ie_opt_j: AsnOpt::None,
        unknown_ies: &spill_unknowns,
    };
    let pdu = FlatInitiating::DemoProc(&msg);

    let mut enc_buf = [0u8; 512];
    let mut pred = OpenTypeLenPredictor::new();
    let encoded_len = {
        let mut w = BitWriter::new(&mut enc_buf);
        // SAFETY: `FlatInitiating` matches `schema.flat_ie.pdu_envelopes[0]`.
        unsafe { encode_flat_pdu_envelope(&mut w, &mut pred, &schema, 0, &pdu).unwrap() };
        w.finish_bytes().unwrap().len()
    };

    // Decode checked & trusted and verify exact equality + re-encode bit-for-bit identity!
    let mut arena_mem = [0u8; 4096];
    let mut arena = BumpArena::new(&mut arena_mem);
    let mut r = BitReader::new(&enc_buf[..encoded_len]);
    // SAFETY: `FlatInitiating` matches `schema.flat_ie.pdu_envelopes[0]`.
    let dec_checked: FlatInitiating<'_> =
        unsafe { decode_flat_pdu_envelope(&mut r, &mut arena, &schema, 0).unwrap() };
    assert_eq!(dec_checked, pdu);

    let mut arena_mem2 = [0u8; 4096];
    let mut arena2 = BumpArena::new(&mut arena_mem2);
    let mut r2 = BitReader::new(&enc_buf[..encoded_len]);
    // SAFETY: `FlatInitiating` matches `schema.flat_ie.pdu_envelopes[0]`.
    let dec_trusted: FlatInitiating<'_> =
        unsafe { decode_flat_pdu_envelope_trusted(&mut r2, &mut arena2, &schema, 0).unwrap() };
    assert_eq!(dec_trusted, pdu);

    let mut enc_buf2 = [0u8; 512];
    let encoded_len2 = {
        let mut w = BitWriter::new(&mut enc_buf2);
        // SAFETY: `FlatInitiating` matches `schema.flat_ie.pdu_envelopes[0]`.
        unsafe { encode_flat_pdu_envelope_trusted(&mut w, &mut pred, &schema, 0, &dec_trusted).unwrap() };
        w.finish_bytes().unwrap().len()
    };
    assert_eq!(&enc_buf[..encoded_len], &enc_buf2[..encoded_len2]);

    // 2. Test Unknown PDU procedure code round-trip
    let unk_pdu = FlatInitiating::Unknown(RawProtocolIe {
        id: 42,
        criticality: 0,
        value: &[0x11, 0x22, 0x33],
    });
    let unk_len = {
        let mut w = BitWriter::new(&mut enc_buf);
        // SAFETY: `FlatInitiating` matches `schema.flat_ie.pdu_envelopes[0]`.
        unsafe { encode_flat_pdu_envelope_trusted(&mut w, &mut pred, &schema, 0, &unk_pdu).unwrap() };
        w.finish_bytes().unwrap().len()
    };
    let mut arena_mem3 = [0u8; 512];
    let mut arena3 = BumpArena::new(&mut arena_mem3);
    let mut r3 = BitReader::new(&enc_buf[..unk_len]);
    // SAFETY: `FlatInitiating` matches `schema.flat_ie.pdu_envelopes[0]`.
    let dec_unk: FlatInitiating<'_> =
        unsafe { decode_flat_pdu_envelope_trusted(&mut r3, &mut arena3, &schema, 0).unwrap() };
    assert_eq!(dec_unk, unk_pdu);

    // 3. Test FlatChoiceExt all arms: Alpha (before ext_alt_idx), Beta (after ext_alt_idx), UnknownExt
    for ch in [
        FlatChoice::Alpha(7),
        FlatChoice::Beta(0x3456),
        FlatChoice::PromotedGamma(0x789A),
        FlatChoice::UnknownExt(RawProtocolIe {
            id: 999,
            criticality: 2,
            value: &[0xFE],
        }),
    ] {
        let clen = {
            let mut w = BitWriter::new(&mut enc_buf);
            // SAFETY: `FlatChoice` matches `schema.flat_ie.choices[0]`.
            unsafe { encode_flat_choice_ext(&mut w, &mut pred, &schema, 0, &ch).unwrap() };
            w.finish_bytes().unwrap().len()
        };
        let mut a = BumpArena::new(&mut arena_mem3);
        let mut rc = BitReader::new(&enc_buf[..clen]);
        // SAFETY: `FlatChoice` matches `schema.flat_ie.choices[0]`.
        let dec_c: FlatChoice<'_> =
            unsafe { decode_flat_choice_ext(&mut rc, &mut a, &schema, 0).unwrap() };
        assert_eq!(dec_c, ch);
        let mut rt = BitReader::new(&enc_buf[..clen]);
        // SAFETY: `FlatChoice` matches `schema.flat_ie.choices[0]`.
        let dec_ct: FlatChoice<'_> =
            unsafe { decode_flat_choice_ext_trusted(&mut rt, &mut a, &schema, 0).unwrap() };
        assert_eq!(dec_ct, ch);
        let clen2 = {
            let mut w = BitWriter::new(&mut enc_buf2);
            // SAFETY: `FlatChoice` matches `schema.flat_ie.choices[0]`.
            unsafe { encode_flat_choice_ext_trusted(&mut w, &mut pred, &schema, 0, &dec_ct).unwrap() };
            w.finish_bytes().unwrap().len()
        };
        assert_eq!(&enc_buf[..clen], &enc_buf2[..clen2]);
    }

    // 4. Test absent `OPT_ARENA_REF` on `CarrierSeq` uses 0 arena bytes!
    let bare_carrier = CarrierSeq {
        code: 99,
        empty_ext: None,
        typed_ext: None,
    };
    let car_len = {
        let mut w = BitWriter::new(&mut enc_buf);
        // SAFETY: `CarrierSeq` matches `schema.structs[1]`.
        unsafe { encode_struct(&mut w, &mut pred, &schema, 1, &bare_carrier).unwrap() };
        w.finish_bytes().unwrap().len()
    };
    let mut a0 = BumpArena::new(&mut arena_mem3);
    let mut rcar = BitReader::new(&enc_buf[..car_len]);
    // SAFETY: `CarrierSeq` matches `schema.structs[1]`.
    let dec_car: CarrierSeq<'_> =
        unsafe { decode_struct(&mut rcar, &mut a0, &schema, 1).unwrap() };
    assert_eq!(dec_car, bare_carrier);
    assert_eq!(a0.used(), 0, "absent OPT_ARENA_REF must allocate 0 arena bytes");
    let mut rcar2 = BitReader::new(&enc_buf[..car_len]);
    // SAFETY: `CarrierSeq` matches `schema.structs[1]`.
    let dec_car2: CarrierSeq<'_> =
        unsafe { decode_struct_trusted(&mut rcar2, &mut a0, &schema, 1).unwrap() };
    assert_eq!(dec_car2, bare_carrier);
    assert_eq!(a0.used(), 0);
    let car_len2 = {
        let mut w = BitWriter::new(&mut enc_buf2);
        // SAFETY: `CarrierSeq` matches `schema.structs[1]`.
        unsafe { encode_struct_trusted(&mut w, &mut pred, &schema, 1, &dec_car2).unwrap() };
        w.finish_bytes().unwrap().len()
    };
    assert_eq!(&enc_buf[..car_len], &enc_buf2[..car_len2]);

    // 5. Out-of-order wire decode -> canonical declaration-order encode!
    // Put id=20 (ie_opt_g), then id=16 (ie_list_d, empty), then id=134 (ie_mand_a) out of order!
    let ooo_len = {
        let mut w = BitWriter::new(&mut enc_buf);
        encode_bool(&mut w, false).unwrap(); // outer seq ext = false
        encode_length_constrained(&mut w, 3, 0, 65535).unwrap();
        // IE 1: id=20 (ie_opt_g = 0x44)
        encode_constrained_int(&mut w, 20, 0, 65536).unwrap();
        encode_constrained_int(&mut w, 1, 0, 3).unwrap();
        encode_open_type_raw(&mut w, &[0x44]).unwrap();
        // IE 2: id=16 (ie_list_d = empty list: length 0 in 0..256 -> 1 byte 0x00, Wait: ub=256 -> 9 bits? No: range=257 -> 2 bytes aligned!)
        let mut list_buf = [0u8; 8];
        let list_len = {
            let mut lw = BitWriter::new(&mut list_buf);
            encode_length_constrained(&mut lw, 0, 0, 256).unwrap();
            lw.finish_bytes().unwrap().len()
        };
        encode_constrained_int(&mut w, 16, 0, 65536).unwrap();
        encode_constrained_int(&mut w, 0, 0, 3).unwrap();
        encode_open_type_raw(&mut w, &list_buf[..list_len]).unwrap();
        // IE 3: id=134 (ie_mand_a = 0xBEEF)
        encode_constrained_int(&mut w, 134, 0, 65536).unwrap();
        encode_constrained_int(&mut w, 0, 0, 3).unwrap();
        encode_open_type_raw(&mut w, &[0xBE, 0xEF]).unwrap();
        w.finish_bytes().unwrap().len()
    };
    let mut a_ooo = BumpArena::new(&mut arena_mem3);
    let mut r_ooo = BitReader::new(&enc_buf[..ooo_len]);
    // SAFETY: `FlatMsg` matches `schema.flat_ie.containers[0]`.
    let dec_ooo: FlatMsg<'_> =
        unsafe { decode_flat_ie_container_trusted(&mut r_ooo, &mut a_ooo, &schema, 0).unwrap() };
    assert_eq!(dec_ooo.ie_mand_a, 0xBEEF);
    assert_eq!(dec_ooo.ie_list_d, &[]);
    assert_eq!(dec_ooo.ie_opt_g, AsnOpt::Some(0x44));
    assert_eq!(dec_ooo.unknown_ies, &[]);
    assert_eq!(a_ooo.used(), 0, "empty list + 0 unknowns + 0 arena refs must allocate 0 arena bytes");
    // Re-encode must emit canonical declaration order: id=134, then id=16, then id=20!
    let canon_len = {
        let mut w = BitWriter::new(&mut enc_buf2);
        // SAFETY: `FlatMsg` matches `schema.flat_ie.containers[0]`.
        unsafe { encode_flat_ie_container(&mut w, &mut pred, &schema, 0, &dec_ooo).unwrap() };
        w.finish_bytes().unwrap().len()
    };
    let mut enc_buf3 = [0u8; 512];
    let canon_len_t = {
        let mut w = BitWriter::new(&mut enc_buf3);
        // SAFETY: `FlatMsg` matches `schema.flat_ie.containers[0]`.
        unsafe {
            encode_flat_ie_container_trusted(&mut w, &mut pred, &schema, 0, &dec_ooo).unwrap()
        };
        w.finish_bytes().unwrap().len()
    };
    assert_eq!(&enc_buf2[..canon_len], &enc_buf3[..canon_len_t]);
    assert_ne!(&enc_buf[..ooo_len], &enc_buf2[..canon_len]);
    let mut r_canon = BitReader::new(&enc_buf2[..canon_len]);
    // SAFETY: `FlatMsg` matches `schema.flat_ie.containers[0]`.
    let dec_canon: FlatMsg<'_> =
        unsafe { decode_flat_ie_container(&mut r_canon, &mut a_ooo, &schema, 0).unwrap() };
    assert_eq!(dec_canon, dec_ooo);

    // 6. Error path: MissingMandatoryIe (omit id=16)
    let miss_len = {
        let mut w = BitWriter::new(&mut enc_buf);
        encode_bool(&mut w, false).unwrap();
        encode_length_constrained(&mut w, 1, 0, 65535).unwrap();
        encode_constrained_int(&mut w, 134, 0, 65536).unwrap();
        encode_constrained_int(&mut w, 0, 0, 3).unwrap();
        encode_open_type_raw(&mut w, &[0x00, 0x01]).unwrap();
        w.finish_bytes().unwrap().len()
    };
    {
        let mut a_err = BumpArena::new(&mut arena_mem3);
        let mut r_miss = BitReader::new(&enc_buf[..miss_len]);
        // SAFETY: `FlatMsg` matches `schema.flat_ie.containers[0]`.
        let err_miss = unsafe {
            decode_flat_ie_container::<FlatMsg<'_>>(&mut r_miss, &mut a_err, &schema, 0)
        };
        assert_eq!(err_miss, Err(CodecError::MissingMandatoryIe));
    }

    // 7. Error path: DuplicateIe (id=134 twice)
    let dup_len = {
        let mut w = BitWriter::new(&mut enc_buf);
        encode_bool(&mut w, false).unwrap();
        encode_length_constrained(&mut w, 2, 0, 65535).unwrap();
        for _ in 0..2 {
            encode_constrained_int(&mut w, 134, 0, 65536).unwrap();
            encode_constrained_int(&mut w, 0, 0, 3).unwrap();
            encode_open_type_raw(&mut w, &[0x00, 0x01]).unwrap();
        }
        w.finish_bytes().unwrap().len()
    };
    {
        let mut a_err = BumpArena::new(&mut arena_mem3);
        let mut r_dup = BitReader::new(&enc_buf[..dup_len]);
        // SAFETY: `FlatMsg` matches `schema.flat_ie.containers[0]`.
        let err_dup = unsafe {
            decode_flat_ie_container_trusted::<FlatMsg<'_>>(&mut r_dup, &mut a_err, &schema, 0)
        };
        assert_eq!(err_dup, Err(CodecError::DuplicateIe));
    }
}
