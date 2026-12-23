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


#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(super) enum EnbId {
    MacroEnbId(u32), // BIT STRING (SIZE(20))
    HomeEnbId(u32),  // BIT STRING (SIZE(28))
}

#[repr(C)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct GlobalEnbId {
    pub(super) plmn_identity: [u8; 3],
    pub(super) enb_id: EnbId,
    pub(super) ie_extensions: AsnOpt<u8>,
}

#[repr(C)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct SupportedTaItem {
    pub(super) tac: [u8; 2],
    pub(super) broadcast_plmns: FixedVec<[u8; 3], 6>,
    pub(super) ie_extensions: AsnOpt<u8>,
}

/// Custom codec for `ENB-ID ::= CHOICE { macroENB-ID BIT STRING (SIZE(20)), homeENB-ID BIT STRING (SIZE(28)), ... }`.
///
/// # Safety
/// `dst` must point to properly aligned writable memory for `EnbId`.
pub(super) unsafe fn decode_enb_id<'a>(
    reader: &mut BitReader<'a>,
    _arena: &mut BumpArena<'a>,
    dst: *mut u8,
) -> Result<(), CodecError> {
    let ext = decode_bool(reader)?;
    if ext {
        return Err(CodecError::InvalidChoiceIndex);
    }
    let idx = decode_constrained_int(reader, 0, 2)?;
    let val = match idx {
        0 => EnbId::MacroEnbId(decode_bit_string_fixed_u64(reader, 20)? as u32),
        1 => EnbId::HomeEnbId(decode_bit_string_fixed_u64(reader, 28)? as u32),
        _ => return Err(CodecError::InvalidChoiceIndex),
    };
    // SAFETY: Caller contract guarantees `dst` is aligned and writable for `EnbId`.
    unsafe {
        dst.cast::<EnbId>().write(val);
    }
    Ok(())
}

/// # Safety
/// `src` must point to an initialized, properly aligned `EnbId`.
pub(super) unsafe fn encode_enb_id(
    writer: &mut BitWriter<'_>,
    _predictor: &mut OpenTypeLenPredictor,
    src: *const u8,
) -> Result<(), CodecError> {
    // SAFETY: Caller contract guarantees `src` is aligned and points to an initialized `EnbId`.
    let val = unsafe { &*src.cast::<EnbId>() };
    encode_bool(writer, false)?;
    match *val {
        EnbId::MacroEnbId(bits) => {
            encode_constrained_int(writer, 0, 0, 2)?;
            encode_bit_string_fixed_u64(writer, bits as u64, 20)
        }
        EnbId::HomeEnbId(bits) => {
            encode_constrained_int(writer, 1, 0, 2)?;
            encode_bit_string_fixed_u64(writer, bits as u64, 28)
        }
    }
}

/// Custom codec for `BPLMNs ::= SEQUENCE (SIZE(1..6)) OF PLMNidentity`.
///
/// # Safety
/// `dst` must point to properly aligned writable memory for `FixedVec<[u8; 3], 6>`.
pub(super) unsafe fn decode_bplmns<'a>(
    reader: &mut BitReader<'a>,
    _arena: &mut BumpArena<'a>,
    dst: *mut u8,
) -> Result<(), CodecError> {
    let count = decode_length_constrained(reader, 1, 6)? as usize;
    let mut vec: FixedVec<[u8; 3], 6> = FixedVec::new();
    for _ in 0..count {
        vec.push(decode_octet_string_fixed::<3>(reader)?)?;
    }
    // SAFETY: Caller contract guarantees `dst` is aligned and writable for `FixedVec<[u8; 3], 6>`.
    unsafe {
        dst.cast::<FixedVec<[u8; 3], 6>>().write(vec);
    }
    Ok(())
}

/// # Safety
/// `src` must point to an initialized, properly aligned `FixedVec<[u8; 3], 6>`.
pub(super) unsafe fn encode_bplmns(
    writer: &mut BitWriter<'_>,
    _predictor: &mut OpenTypeLenPredictor,
    src: *const u8,
) -> Result<(), CodecError> {
    // SAFETY: Caller contract guarantees `src` is aligned and points to an initialized `FixedVec`.
    let vec = unsafe { &*src.cast::<FixedVec<[u8; 3], 6>>() };
    encode_length_constrained(writer, vec.len() as u32, 1, 6)?;
    for plmn in vec.as_slice() {
        encode_octet_string_fixed(writer, plmn)?;
    }
    Ok(())
}



#[test]
fn s1ap_s1_setup_request_35b_direct_and_tier0_table_roundtrip() {
    // Real 35-byte `tshark 4.2.2` S1AP S1SetupRequest vectors:
    // - Vector A (from tests/tshark_harness/README.md): tAC = 0x0001
    // - Vector B (tAC = 0x0004, verified clean with `tshark 4.2.2`)
    let vectors: [([u8; 35], [u8; 2]); 2] = [
        (
            [
                0x00, 0x11, 0x00, 0x1f, 0x00, 0x00, 0x03, 0x00, 0x3b, 0x00, 0x08, 0x00, 0x00,
                0xf1, 0x10, 0x00, 0x00, 0x01, 0x90, 0x00, 0x40, 0x00, 0x07, 0x00, 0x00, 0x00,
                0x40, 0x00, 0xf1, 0x10, 0x00, 0x89, 0x40, 0x01, 0x40,
            ],
            [0x00, 0x01],
        ),
        (
            [
                0x00, 0x11, 0x00, 0x1f, 0x00, 0x00, 0x03, 0x00, 0x3b, 0x00, 0x08, 0x00, 0x00,
                0xf1, 0x10, 0x00, 0x00, 0x01, 0x90, 0x00, 0x40, 0x00, 0x07, 0x00, 0x00, 0x01,
                0x00, 0x00, 0xf1, 0x10, 0x00, 0x89, 0x40, 0x01, 0x40,
            ],
            [0x00, 0x04],
        ),
    ];

    // Build minimal IR + table-engine StructLayouts for `GlobalEnbId` (struct 0) and `SupportedTaItem` (struct 1).
    let mut t_plmn =
        AperTypeDesc::new_primitive(TypeKind::OctetString, AperRegime::FixedAligned);
    t_plmn.lb_or_aux = 3;
    t_plmn.range_or_ub = 3;
    t_plmn.flags = TypeFlags::HAS_SIZE_CONSTRAINT;

    let mut t_tac =
        AperTypeDesc::new_primitive(TypeKind::OctetString, AperRegime::FixedUnaligned);
    t_tac.lb_or_aux = 2;
    t_tac.range_or_ub = 2;
    t_tac.flags = TypeFlags::HAS_SIZE_CONSTRAINT;

    let t_choice_placeholder = AperTypeDesc::new_primitive(TypeKind::Choice, AperRegime::None);
    let t_seqof_placeholder =
        AperTypeDesc::new_primitive(TypeKind::SequenceOf, AperRegime::VariableConstrained);
    let mut t_ext_dummy =
        AperTypeDesc::new_primitive(TypeKind::Integer, AperRegime::ConstrainedBitField);
    t_ext_dummy.lb_or_aux = 0;
    t_ext_dummy.range_or_ub = 2;

    let mut t_global_enb = AperTypeDesc::new_primitive(TypeKind::Sequence, AperRegime::None);
    t_global_enb.payload_start = 0;
    t_global_enb.payload_count = 3;
    t_global_enb.flags = TypeFlags::EXTENSIBLE;
    t_global_enb.preamble_bits = 1;

    let mut t_supported_ta = AperTypeDesc::new_primitive(TypeKind::Sequence, AperRegime::None);
    t_supported_ta.payload_start = 3;
    t_supported_ta.payload_count = 3;
    t_supported_ta.flags = TypeFlags::EXTENSIBLE;
    t_supported_ta.preamble_bits = 1;

    let aper_types = [
        t_plmn,               // 0
        t_tac,                // 1
        t_choice_placeholder, // 2
        t_seqof_placeholder,  // 3
        t_ext_dummy,          // 4
        t_global_enb,         // 5
        t_supported_ta,       // 6
    ];

    let ir = IrTables {
        aper_types: &aper_types,
        ..IrTables::empty()
    };

    let structs = [
        StructLayout {
            type_id: TypeId::new(5),
            fields_start: 0,
            field_count: 3,
            struct_align: align_of::<GlobalEnbId>() as u16,
            struct_size: size_of::<GlobalEnbId>() as u32,
            ext_desc_idx: NO_EXT_DESC,
            _pad: 0,
        },
        StructLayout {
            type_id: TypeId::new(6),
            fields_start: 3,
            field_count: 3,
            struct_align: align_of::<SupportedTaItem>() as u16,
            struct_size: size_of::<SupportedTaItem>() as u32,
            ext_desc_idx: NO_EXT_DESC,
            _pad: 0,
        },
    ];

    let fields = [
        // GlobalEnbId fields
        FieldLayoutEntry {
            offset: offset_of!(GlobalEnbId, plmn_identity) as u32,
            type_id: TypeId::new(0),
            storage_kind: FieldStorageKind::InlineBytes.as_u8(),
            is_optional: 0,
            opt_value_offset: 0,
            aux: 3,
        },
        FieldLayoutEntry {
            offset: offset_of!(GlobalEnbId, enb_id) as u32,
            type_id: TypeId::new(2),
            storage_kind: FieldStorageKind::Custom.as_u8(),
            is_optional: 0,
            opt_value_offset: 0,
            aux: 0,
        },
        FieldLayoutEntry {
            offset: offset_of!(GlobalEnbId, ie_extensions) as u32,
            type_id: TypeId::new(4),
            storage_kind: FieldStorageKind::IntU8.as_u8(),
            is_optional: 1,
            opt_value_offset: AsnOpt::<u8>::VALUE_OFFSET as u16,
            aux: 0,
        },
        // SupportedTaItem fields
        FieldLayoutEntry {
            offset: offset_of!(SupportedTaItem, tac) as u32,
            type_id: TypeId::new(1),
            storage_kind: FieldStorageKind::InlineBytes.as_u8(),
            is_optional: 0,
            opt_value_offset: 0,
            aux: 2,
        },
        FieldLayoutEntry {
            offset: offset_of!(SupportedTaItem, broadcast_plmns) as u32,
            type_id: TypeId::new(3),
            storage_kind: FieldStorageKind::Custom.as_u8(),
            is_optional: 0,
            opt_value_offset: 0,
            aux: 1,
        },
        FieldLayoutEntry {
            offset: offset_of!(SupportedTaItem, ie_extensions) as u32,
            type_id: TypeId::new(4),
            storage_kind: FieldStorageKind::IntU8.as_u8(),
            is_optional: 1,
            opt_value_offset: AsnOpt::<u8>::VALUE_OFFSET as u16,
            aux: 0,
        },
    ];

    unsafe fn dispatch_s1_decode<'a>(
        idx: u16,
        reader: &mut BitReader<'a>,
        arena: &mut BumpArena<'a>,
        dst: *mut u8,
    ) -> Result<(), CodecError> {
        match idx {
            // SAFETY: Caller validates `dst` against `custom_meta[0]` (`EnbId`).
            0 => unsafe { decode_enb_id(reader, arena, dst) },
            // SAFETY: Caller validates `dst` against `custom_meta[1]` (`FixedVec<[u8; 3], 6>`).
            1 => unsafe { decode_bplmns(reader, arena, dst) },
            _ => Err(CodecError::InvalidLayout),
        }
    }

    unsafe fn dispatch_s1_encode(
        idx: u16,
        writer: &mut BitWriter<'_>,
        predictor: &mut OpenTypeLenPredictor,
        src: *const u8,
    ) -> Result<(), CodecError> {
        match idx {
            // SAFETY: Caller validates `src` against `custom_meta[0]` (`EnbId`).
            0 => unsafe { encode_enb_id(writer, predictor, src) },
            // SAFETY: Caller validates `src` against `custom_meta[1]` (`FixedVec<[u8; 3], 6>`).
            1 => unsafe { encode_bplmns(writer, predictor, src) },
            _ => Err(CodecError::InvalidLayout),
        }
    }

    let custom_meta = [
        CustomCodecMeta {
            field_size: size_of::<EnbId>() as u16,
            field_align: align_of::<EnbId>() as u16,
        },
        CustomCodecMeta {
            field_size: size_of::<FixedVec<[u8; 3], 6>>() as u16,
            field_align: align_of::<FixedVec<[u8; 3], 6>>() as u16,
        },
    ];

    let schema = AperTableSchema {
        ir,
        structs: &structs,
        fields: &fields,
        custom_meta: &custom_meta,
        custom_decode_dispatch: Some(dispatch_s1_decode),
        custom_encode_dispatch: Some(dispatch_s1_encode),
        bit_window_runs: &[],
        bit_window_slots: &[],
        seq_of_tables: &[],
        struct_exts: &[],
        ext_items: &[],
        choices: &[],
        ioc_tables: &[],
        ioc_keys_u16: &[],
        ioc_keys_i64: &[],
        flat_ie: AperFlatIeTables::EMPTY,
    };

    for (pdu, expected_tac) in vectors {
        let mut arena_mem = [0u8; 512];
        let mut arena = BumpArena::new(&mut arena_mem);
        let mut r = BitReader::new(&pdu);

        // Outer S1AP-PDU CHOICE: initiatingMessage (0).
        assert!(!decode_bool(&mut r).unwrap()); // ext = 0
        assert_eq!(decode_constrained_int(&mut r, 0, 3).unwrap(), 0);
        let proc_code = decode_constrained_int(&mut r, 0, 256).unwrap();
        assert_eq!(proc_code, 17); // id-S1Setup
        let crit = decode_enumerated(&mut r, 3, false).unwrap();
        assert_eq!(crit, EnumIndex::Root(0)); // reject
        let init_val = decode_open_type_slice(&mut r, &mut arena).unwrap();
        assert_eq!(init_val.len(), 31);
        assert_eq!(r.remaining_bits(), 0);

        // S1SetupRequest SEQUENCE { protocolIEs SEQUENCE (SIZE(0..65535)) OF ProtocolIE-Field, ... }
        let mut sr = BitReader::new(init_val);
        assert!(!decode_bool(&mut sr).unwrap()); // ext = 0
        let ie_count = decode_length_constrained(&mut sr, 0, 65535).unwrap();
        assert_eq!(ie_count, 3);

        // IE 0: id = 59 (id-Global-ENB-ID), crit = reject(0), decoded via table-engine `decode_struct`!
        let ie0_id = decode_constrained_int(&mut sr, 0, 65536).unwrap();
        let ie0_crit = decode_enumerated(&mut sr, 3, false).unwrap();
        let ie0_val = decode_open_type_slice(&mut sr, &mut arena).unwrap();
        assert_eq!(ie0_id, 59);
        assert_eq!(ie0_crit, EnumIndex::Root(0));
        // SAFETY: `schema.structs[0]` was constructed directly from `#[repr(C)] GlobalEnbId`
        // using `offset_of!`, `size_of!`, `align_of!`, and `AsnOpt::VALUE_OFFSET`.
        let global_enb: GlobalEnbId = unsafe {
            decode_struct(&mut BitReader::new(ie0_val), &mut arena, &schema, 0).unwrap()
        };
        assert_eq!(
            global_enb,
            GlobalEnbId {
                plmn_identity: [0x00, 0xF1, 0x10],
                enb_id: EnbId::MacroEnbId(25),
                ie_extensions: AsnOpt::none(),
            }
        );

        // IE 1: id = 64 (id-SupportedTAs), crit = reject(0), item decoded via table-engine `decode_struct`!
        let ie1_id = decode_constrained_int(&mut sr, 0, 65536).unwrap();
        let ie1_crit = decode_enumerated(&mut sr, 3, false).unwrap();
        let ie1_val = decode_open_type_slice(&mut sr, &mut arena).unwrap();
        assert_eq!(ie1_id, 64);
        assert_eq!(ie1_crit, EnumIndex::Root(0));
        let mut ta_r = BitReader::new(ie1_val);
        let ta_count = decode_length_constrained(&mut ta_r, 1, 256).unwrap();
        assert_eq!(ta_count, 1);
        // SAFETY: `schema.structs[1]` matches `#[repr(C)] SupportedTaItem` exactly.
        let ta_item: SupportedTaItem =
            unsafe { decode_struct(&mut ta_r, &mut arena, &schema, 1).unwrap() };
        assert_eq!(ta_item.tac, expected_tac);
        assert_eq!(ta_item.broadcast_plmns.as_slice(), &[[0x00, 0xF1, 0x10]]);
        assert!(ta_item.ie_extensions.is_none());

        // IE 2: id = 137 (id-DefaultPagingDRX), crit = ignore(1), PagingDRX ::= ENUMERATED { v32, v64, v128, v256, ... }
        let ie2_id = decode_constrained_int(&mut sr, 0, 65536).unwrap();
        let ie2_crit = decode_enumerated(&mut sr, 3, false).unwrap();
        let ie2_val = decode_open_type_slice(&mut sr, &mut arena).unwrap();
        assert_eq!(ie2_id, 137);
        assert_eq!(ie2_crit, EnumIndex::Root(1));
        let drx = decode_enumerated(&mut BitReader::new(ie2_val), 4, true).unwrap();
        assert_eq!(drx, EnumIndex::Root(2)); // v128

        // Bit-for-bit re-encode using BOTH direct APER primitives AND table-engine `encode_struct`!
        let mut out = [0u8; 64];
        let mut pred = OpenTypeLenPredictor::new();
        let mut w = BitWriter::new(&mut out);
        encode_bool(&mut w, false).unwrap();
        encode_constrained_int(&mut w, 0, 0, 3).unwrap();
        encode_constrained_int(&mut w, proc_code, 0, 256).unwrap();
        encode_enumerated(&mut w, crit, 3, false).unwrap();
        encode_open_type_predicted(&mut w, 17, &mut pred, |sub| {
            encode_bool(sub, false)?;
            encode_length_constrained(sub, 3, 0, 65535)?;

            // IE 0 via table-engine `encode_struct`
            encode_constrained_int(sub, 59, 0, 65536)?;
            encode_enumerated(sub, EnumIndex::Root(0), 3, false)?;
            let mut inner_pred = OpenTypeLenPredictor::new();
            encode_open_type_predicted(sub, 59, &mut inner_pred, |ie_w| {
                // SAFETY: `schema.structs[0]` matches `#[repr(C)] GlobalEnbId` exactly.
                unsafe {
                    encode_struct(
                        ie_w,
                        &mut OpenTypeLenPredictor::new(),
                        &schema,
                        0,
                        &global_enb,
                    )
                }
            })?;

            // IE 1 via table-engine `encode_struct`
            encode_constrained_int(sub, 64, 0, 65536)?;
            encode_enumerated(sub, EnumIndex::Root(0), 3, false)?;
            encode_open_type_predicted(sub, 64, &mut inner_pred, |ie_w| {
                encode_length_constrained(ie_w, 1, 1, 256)?;
                // SAFETY: `schema.structs[1]` matches `#[repr(C)] SupportedTaItem` exactly.
                unsafe {
                    encode_struct(ie_w, &mut OpenTypeLenPredictor::new(), &schema, 1, &ta_item)
                }
            })?;

            // IE 2 via direct APER primitive
            encode_constrained_int(sub, 137, 0, 65536)?;
            encode_enumerated(sub, EnumIndex::Root(1), 3, false)?;
            encode_open_type_predicted(sub, 137, &mut inner_pred, |ie_w| {
                encode_enumerated(ie_w, drx, 4, true)
            })
        })
        .unwrap();

        let reencoded = finish_aper_pdu(&mut w).unwrap();
        assert_eq!(reencoded, &pdu);
    }
}

// -----------------------------------------------------------------------
// Table-engine NestedSeq, all scalar/wide/slice kinds, AsnOpt alignment,
// and unknown extension skipping on decode
// -----------------------------------------------------------------------

#[repr(C)]
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
struct InnerSeq {
    flag: bool,
    wide: i128,
}

#[repr(C, u16)]
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
#[allow(dead_code)]
enum OuterExtEnum {
    V0 = 0,
    V1 = 1,
    V2 = 2,
    UnknownExt(u32) = 3,
}

#[repr(C)]
#[derive(Clone, Debug, PartialEq, Eq)]
struct OuterSeq<'a> {
    inner: InnerSeq,
    opt_u64: AsnOpt<u64>,
    opt_str: AsnOpt<&'a str>,
    opt_octets: AsnOpt<&'a [u8]>,
    opt_bits: AsnOpt<BitSlice<'a>>,
    fixed_bits: u32,
    enum_val: OuterExtEnum,
}

#[test]
fn tier0_table_nested_seq_asn_opt_alignment_and_ext_skip() {
    let wide_ranges = [WideRangeEntry {
        lb: 0,
        ub: u64::MAX as i128,
    }];

    let t_bool = AperTypeDesc::new_primitive(TypeKind::Boolean, AperRegime::None);
    let mut t_wide =
        AperTypeDesc::new_primitive(TypeKind::Integer, AperRegime::IndefiniteAligned);
    t_wide.payload_start = 0; // WideRangeId(0)
    let mut t_inner = AperTypeDesc::new_primitive(TypeKind::Sequence, AperRegime::None);
    t_inner.payload_start = 0;
    t_inner.payload_count = 2;

    let mut t_u64 =
        AperTypeDesc::new_primitive(TypeKind::Integer, AperRegime::IndefiniteAligned);
    t_u64.payload_start = 0;
    let t_utf8 = AperTypeDesc::new_primitive(TypeKind::Utf8String, AperRegime::VariableUnconstrained);
    let mut t_oct =
        AperTypeDesc::new_primitive(TypeKind::OctetString, AperRegime::VariableConstrained);
    t_oct.lb_or_aux = 0;
    t_oct.range_or_ub = 32;
    t_oct.flags = TypeFlags::HAS_SIZE_CONSTRAINT;
    let mut t_bits =
        AperTypeDesc::new_primitive(TypeKind::BitString, AperRegime::VariableConstrained);
    t_bits.lb_or_aux = 0;
    t_bits.range_or_ub = 64;
    t_bits.flags = TypeFlags::HAS_SIZE_CONSTRAINT;
    let mut t_fixed_bits =
        AperTypeDesc::new_primitive(TypeKind::BitString, AperRegime::FixedAligned);
    t_fixed_bits.lb_or_aux = 20;
    t_fixed_bits.range_or_ub = 20;
    t_fixed_bits.flags = TypeFlags::HAS_SIZE_CONSTRAINT;
    let mut t_enum =
        AperTypeDesc::new_primitive(TypeKind::Enumerated, AperRegime::ConstrainedBitField);
    t_enum.payload_count = 3;
    t_enum.flags = TypeFlags::EXTENSIBLE;

    let mut t_outer = AperTypeDesc::new_primitive(TypeKind::Sequence, AperRegime::None);
    t_outer.payload_start = 2;
    t_outer.payload_count = 7;
    t_outer.flags = TypeFlags::EXTENSIBLE;
    t_outer.preamble_bits = 4;

    let aper_types = [
        t_bool,       // 0
        t_wide,       // 1
        t_inner,      // 2
        t_u64,        // 3
        t_utf8,       // 4
        t_oct,        // 5
        t_bits,       // 6
        t_fixed_bits, // 7
        t_enum,       // 8
        t_outer,      // 9
    ];

    let structs = [
        StructLayout {
            type_id: TypeId::new(2),
            fields_start: 0,
            field_count: 2,
            struct_align: align_of::<InnerSeq>() as u16,
            struct_size: size_of::<InnerSeq>() as u32,
            ext_desc_idx: NO_EXT_DESC,
            _pad: 0,
        },
        StructLayout {
            type_id: TypeId::new(9),
            fields_start: 2,
            field_count: 7,
            struct_align: align_of::<OuterSeq<'_>>() as u16,
            struct_size: size_of::<OuterSeq<'_>>() as u32,
            ext_desc_idx: NO_EXT_DESC,
            _pad: 0,
        },
    ];

    let fields = [
        FieldLayoutEntry {
            offset: offset_of!(InnerSeq, flag) as u32,
            type_id: TypeId::new(0),
            storage_kind: FieldStorageKind::Bool.as_u8(),
            is_optional: 0,
            opt_value_offset: 0,
            aux: 0,
        },
        FieldLayoutEntry {
            offset: offset_of!(InnerSeq, wide) as u32,
            type_id: TypeId::new(1),
            storage_kind: FieldStorageKind::IntI128.as_u8(),
            is_optional: 0,
            opt_value_offset: 0,
            aux: 0,
        },
        FieldLayoutEntry {
            offset: offset_of!(OuterSeq<'_>, inner) as u32,
            type_id: TypeId::new(2),
            storage_kind: FieldStorageKind::NestedSeq.as_u8(),
            is_optional: 0,
            opt_value_offset: 0,
            aux: 0,
        },
        FieldLayoutEntry {
            offset: offset_of!(OuterSeq<'_>, opt_u64) as u32,
            type_id: TypeId::new(3),
            storage_kind: FieldStorageKind::IntU64.as_u8(),
            is_optional: 1,
            opt_value_offset: AsnOpt::<u64>::VALUE_OFFSET as u16,
            aux: 0,
        },
        FieldLayoutEntry {
            offset: offset_of!(OuterSeq<'_>, opt_str) as u32,
            type_id: TypeId::new(4),
            storage_kind: FieldStorageKind::StrSlice.as_u8(),
            is_optional: 1,
            opt_value_offset: AsnOpt::<&str>::VALUE_OFFSET as u16,
            aux: 0,
        },
        FieldLayoutEntry {
            offset: offset_of!(OuterSeq<'_>, opt_octets) as u32,
            type_id: TypeId::new(5),
            storage_kind: FieldStorageKind::OctetSlice.as_u8(),
            is_optional: 1,
            opt_value_offset: AsnOpt::<&[u8]>::VALUE_OFFSET as u16,
            aux: 0,
        },
        FieldLayoutEntry {
            offset: offset_of!(OuterSeq<'_>, opt_bits) as u32,
            type_id: TypeId::new(6),
            storage_kind: FieldStorageKind::BitSlice.as_u8(),
            is_optional: 1,
            opt_value_offset: AsnOpt::<BitSlice<'_>>::VALUE_OFFSET as u16,
            aux: 0,
        },
        FieldLayoutEntry {
            offset: offset_of!(OuterSeq<'_>, fixed_bits) as u32,
            type_id: TypeId::new(7),
            storage_kind: FieldStorageKind::FastFixedBitsU32.as_u8(),
            is_optional: 0,
            opt_value_offset: 0,
            aux: 20,
        },
        FieldLayoutEntry {
            offset: offset_of!(OuterSeq<'_>, enum_val) as u32,
            type_id: TypeId::new(8),
            storage_kind: FieldStorageKind::FastExtEnum.as_u8(),
            is_optional: 0,
            opt_value_offset: 0,
            aux: 3,
        },
    ];

    let schema = AperTableSchema {
        ir: IrTables {
            aper_types: &aper_types,
            wide_ranges: &wide_ranges,
            ..IrTables::empty()
        },
        structs: &structs,
        fields: &fields,
        custom_meta: &[],
        custom_decode_dispatch: None,
        custom_encode_dispatch: None,
        bit_window_runs: &[],
        bit_window_slots: &[],
        seq_of_tables: &[],
        struct_exts: &[],
        ext_items: &[],
        choices: &[],
        ioc_tables: &[],
        ioc_keys_u16: &[],
        ioc_keys_i64: &[],
        flat_ie: AperFlatIeTables::EMPTY,
    };

    let sample = OuterSeq {
        inner: InnerSeq {
            flag: true,
            wide: 0xDEAD_BEEF_CAFE_BABEu64 as i128,
        },
        opt_u64: AsnOpt::some(u64::MAX),
        opt_str: AsnOpt::some("vasn-aper"),
        opt_octets: AsnOpt::none(),
        opt_bits: AsnOpt::some(BitSlice::from_bytes(&[0b1011_0100], 6)),
        fixed_bits: 0xABCDE,
        enum_val: OuterExtEnum::UnknownExt(2), // extension index 2 (3 root + 2)
    };

    let mut buf = [0u8; 256];
    let mut pred = OpenTypeLenPredictor::new();
    let mut w = BitWriter::new(&mut buf);
    // SAFETY: `schema.structs[1]` matches `#[repr(C)] OuterSeq<'_>` (and nested `InnerSeq`).
    unsafe {
        encode_struct(&mut w, &mut pred, &schema, 1, &sample).unwrap();
    }
    let enc = finish_aper_pdu(&mut w).unwrap();

    let mut arena_mem = [0u8; 256];
    let mut arena = BumpArena::new(&mut arena_mem);
    // SAFETY: `schema.structs[1]` matches `#[repr(C)] OuterSeq<'a>` with identical `'a`
    // borrowed lifetimes from `enc` and `arena`.
    let decoded: OuterSeq<'_> =
        unsafe { decode_struct(&mut BitReader::new(enc), &mut arena, &schema, 1).unwrap() };
    assert_eq!(decoded, sample);

    // Now flip ext_bit = 1 and append 2 unknown extension additions (bitmap `101`, 2 open types)
    // and confirm `decode_struct` skips them cleanly and returns identical root fields!
    let mut ext_buf = [0u8; 256];
    let mut w2 = BitWriter::new(&mut ext_buf);
    let mut w_root = BitWriter::new(&mut buf);
    // SAFETY: `schema.structs[1]` matches `#[repr(C)] OuterSeq<'_>`.
    unsafe {
        encode_struct(&mut w_root, &mut pred, &schema, 1, &sample).unwrap();
    }
    let (root_bytes, root_bits) = w_root.finish_bit_len().unwrap();
    let mut r_copy = BitReader::from_bit_slice(BitSlice::from_bytes(root_bytes, root_bits as u32));
    assert!(!r_copy.read_bit().unwrap()); // original ext_bit == 0
    w2.write_bit(true).unwrap(); // ext_bit = 1!
    for _ in 1..root_bits {
        w2.write_bit(r_copy.read_bit().unwrap()).unwrap();
    }
    // Append normally small length = 3 (`0_000010`), bitmap `101`, and 2 Open Types.
    encode_normally_small_length(&mut w2, 3).unwrap();
    w2.write_bits(0b101, 3).unwrap();
    encode_open_type_predicted(&mut w2, 1, &mut pred, |sub| sub.write_bits(0xAA, 8)).unwrap();
    encode_open_type_predicted(&mut w2, 2, &mut pred, |sub| sub.write_bits(0xBBCC, 16)).unwrap();
    let ext_wire = finish_aper_pdu(&mut w2).unwrap();

    let mut arena_mem2 = [0u8; 256];
    let mut arena2 = BumpArena::new(&mut arena_mem2);
    let mut r_ext = BitReader::new(ext_wire);
    // SAFETY: `schema.structs[1]` matches `#[repr(C)] OuterSeq<'a>` with `'a` from `ext_wire`/`arena2`.
    let decoded_ext: OuterSeq<'_> =
        unsafe { decode_struct(&mut r_ext, &mut arena2, &schema, 1).unwrap() };
    assert_eq!(decoded_ext, sample);
    assert_eq!(r_ext.remaining_bits(), 0);
}

#[test]
fn tier0_table_rejects_invalid_opt_overlap_and_custom_size_align() {
    #[repr(C)]
    #[derive(Clone, Debug, PartialEq, Eq)]
    struct OptOverlapSeq {
        opt: AsnOpt<u16>,
    }

    #[repr(C)]
    #[derive(Copy, Clone, Debug, PartialEq, Eq)]
    struct CustomHolder {
        val: u32,
    }

    /// Never-called dispatch proving validation rejects bad size/align before invoking `Custom`.
    ///
    /// # Safety
    /// Must never be invoked in this negative test.
    unsafe fn panic_decode<'a>(
        _idx: u16,
        _reader: &mut BitReader<'a>,
        _arena: &mut BumpArena<'a>,
        _dst: *mut u8,
    ) -> Result<(), CodecError> {
        panic!("custom decode dispatch must not run on invalid layout")
    }

    /// # Safety
    /// Must never be invoked in this negative test.
    unsafe fn panic_encode(
        _idx: u16,
        _writer: &mut BitWriter<'_>,
        _predictor: &mut OpenTypeLenPredictor,
        _src: *const u8,
    ) -> Result<(), CodecError> {
        panic!("custom encode dispatch must not run on invalid layout")
    }

    let mut t_u16 =
        AperTypeDesc::new_primitive(TypeKind::Integer, AperRegime::TwoOctetAligned);
    t_u16.lb_or_aux = 0;
    t_u16.range_or_ub = 65536;

    let mut t_seq_opt = AperTypeDesc::new_primitive(TypeKind::Sequence, AperRegime::None);
    t_seq_opt.payload_start = 0;
    t_seq_opt.payload_count = 1;
    t_seq_opt.preamble_bits = 1;

    let mut t_seq_custom = AperTypeDesc::new_primitive(TypeKind::Sequence, AperRegime::None);
    t_seq_custom.payload_start = 1;
    t_seq_custom.payload_count = 1;

    let aper_types = [t_u16, t_seq_opt, t_seq_custom];

    // 1. `is_optional != 0 && opt_value_offset == 0` must be rejected EVEN when absent (bit = 0)!
    let bad_opt_fields = [FieldLayoutEntry {
        offset: offset_of!(OptOverlapSeq, opt) as u32,
        type_id: TypeId::new(0),
        storage_kind: FieldStorageKind::IntU16.as_u8(),
        is_optional: 1,
        opt_value_offset: 0, // INVALID: overlaps `AsnOpt::present`!
        aux: 0,
    }];
    let bad_opt_structs = [StructLayout {
        type_id: TypeId::new(1),
        fields_start: 0,
        field_count: 1,
        struct_align: align_of::<OptOverlapSeq>() as u16,
        struct_size: size_of::<OptOverlapSeq>() as u32,
        ext_desc_idx: NO_EXT_DESC,
        _pad: 0,
    }];
    let bad_opt_schema = AperTableSchema {
        ir: IrTables {
            aper_types: &aper_types,
            ..IrTables::empty()
        },
        structs: &bad_opt_structs,
        fields: &bad_opt_fields,
        custom_meta: &[],
        custom_decode_dispatch: None,
        custom_encode_dispatch: None,
        bit_window_runs: &[],
        bit_window_slots: &[],
        seq_of_tables: &[],
        struct_exts: &[],
        ext_items: &[],
        choices: &[],
        ioc_tables: &[],
        ioc_keys_u16: &[],
        ioc_keys_i64: &[],
        flat_ie: AperFlatIeTables::EMPTY,
    };

    let mut arena_mem = [0u8; 64];
    let mut arena = BumpArena::new(&mut arena_mem);
    let wire_absent = [0x00u8];
    // SAFETY: Validation fails before any memory write; struct size/align match `OptOverlapSeq`.
    let res_dec: Result<OptOverlapSeq, CodecError> = unsafe {
        decode_struct(&mut BitReader::new(&wire_absent), &mut arena, &bad_opt_schema, 0)
    };
    assert_eq!(res_dec, Err(CodecError::InvalidLayout));

    let mut out_buf = [0u8; 16];
    let mut pred = OpenTypeLenPredictor::new();
    let val_absent = OptOverlapSeq { opt: AsnOpt::none() };
    // SAFETY: Validation fails before any field read; struct size/align match `OptOverlapSeq`.
    let res_enc = unsafe {
        encode_struct(
            &mut BitWriter::new(&mut out_buf),
            &mut pred,
            &bad_opt_schema,
            0,
            &val_absent,
        )
    };
    assert_eq!(res_enc, Err(CodecError::InvalidLayout));

    // 2. `CustomCodecMeta` with oversized `field_size` or invalid `field_align` must be rejected
    //    before invoking `custom_decode_dispatch` or `custom_encode_dispatch`.
    for &(bad_size, bad_align) in &[
        (8u16, 4u16), // exceeds `size_of::<CustomHolder>() == 4`
        (4, 0),       // zero align
        (4, 3),       // non-power-of-two align
    ] {
        let custom_fields = [FieldLayoutEntry {
            offset: offset_of!(CustomHolder, val) as u32,
            type_id: TypeId::new(0),
            storage_kind: FieldStorageKind::Custom.as_u8(),
            is_optional: 0,
            opt_value_offset: 0,
            aux: 0,
        }];
        let custom_structs = [StructLayout {
            type_id: TypeId::new(2),
            fields_start: 0,
            field_count: 1,
            struct_align: align_of::<CustomHolder>() as u16,
            struct_size: size_of::<CustomHolder>() as u32,
            ext_desc_idx: NO_EXT_DESC,
            _pad: 0,
        }];
        let bad_custom_meta = [CustomCodecMeta {
            field_size: bad_size,
            field_align: bad_align,
        }];
        let bad_custom_schema = AperTableSchema {
            ir: IrTables {
                aper_types: &aper_types,
                ..IrTables::empty()
            },
            structs: &custom_structs,
            fields: &custom_fields,
            custom_meta: &bad_custom_meta,
            custom_decode_dispatch: Some(panic_decode),
            custom_encode_dispatch: Some(panic_encode),
            bit_window_runs: &[],
            bit_window_slots: &[],
            seq_of_tables: &[],
            struct_exts: &[],
            ext_items: &[],
            choices: &[],
            ioc_tables: &[],
            ioc_keys_u16: &[],
            ioc_keys_i64: &[],
            flat_ie: AperFlatIeTables::EMPTY,
        };

        let mut arena2 = BumpArena::new(&mut arena_mem);
        // SAFETY: Validation rejects `bad_custom_meta` before invoking `panic_decode`.
        let dec_res: Result<CustomHolder, CodecError> = unsafe {
            decode_struct(
                &mut BitReader::new(&[0u8; 4]),
                &mut arena2,
                &bad_custom_schema,
                0,
            )
        };
        assert_eq!(dec_res, Err(CodecError::InvalidLayout));

        let holder = CustomHolder { val: 7 };
        // SAFETY: Validation rejects `bad_custom_meta` before invoking `panic_encode`.
        let enc_res = unsafe {
            encode_struct(
                &mut BitWriter::new(&mut out_buf),
                &mut pred,
                &bad_custom_schema,
                0,
                &holder,
            )
        };
        assert_eq!(enc_res, Err(CodecError::InvalidLayout));
    }
}

#[test]
fn aper_open_type_reader_and_fixed_octet_string_all_sizes() {
    let mut arena_mem = [0u8; 40960];

    // 1. `decode_open_type_reader`: 1B length (<128B), 2B length (>=128B), and 0B rejection.
    let mut wire = Vec::new();
    wire.push(0x00); // 1 bit padding prefix later
    wire.push(0x03);
    wire.extend_from_slice(&[0xDE, 0xAD, 0xBE]);
    wire.push(0x80);
    wire.push(0x82); // 130 bytes
    wire.extend((0u8..130).map(|i| i.wrapping_mul(3)));
    wire.push(0x00); // illegal 0-byte OpenType

    let mut arena = BumpArena::new(&mut arena_mem);
    let mut r = BitReader::new(&wire);
    assert!(!r.read_bit().unwrap()); // unaligned before first OpenType
    let (mut sub1, raw1) = decode_open_type_reader(&mut r, &mut arena).unwrap();
    assert_eq!(raw1, &[0xDE, 0xAD, 0xBE]);
    assert_eq!(sub1.read_bits(24).unwrap(), 0xDEADBE);

    let (mut sub2, raw2) = decode_open_type_reader(&mut r, &mut arena).unwrap();
    assert_eq!(raw2.len(), 130);
    assert_eq!(sub2.read_aligned_u8().unwrap(), 0);
    assert_eq!(sub2.read_aligned_u8().unwrap(), 3);

    assert_eq!(
        decode_open_type_reader(&mut r, &mut arena).unwrap_err(),
        CodecError::InvalidConstraint
    );

    // 2. Fragmented 16384B + 3B OpenType via `decode_open_type_reader_outlined`.
    let mut frag = Vec::with_capacity(16384 + 8);
    frag.push(0xC1); // 1 * 16384B
    frag.resize(1 + 16384, 0x5A);
    frag.push(0x03);
    frag.extend_from_slice(&[0x01, 0x02, 0x03]);
    let mut arena2 = BumpArena::new(&mut arena_mem);
    let mut rf = BitReader::new(&frag);
    rf.enter_depth().unwrap();
    rf.enter_depth().unwrap();
    rf.enter_depth().unwrap();
    let (mut subf, rawf) = decode_open_type_reader_outlined(&mut rf, &mut arena2).unwrap();
    assert_eq!(subf.depth(), 3);
    assert_eq!(subf.depth(), rf.depth());
    assert_eq!(rawf.len(), 16387);
    assert_eq!(rawf[0], 0x5A);
    assert_eq!(&rawf[16384..], &[0x01, 0x02, 0x03]);
    assert_eq!(subf.read_aligned_u8().unwrap(), 0x5A);

    // 3. `decode_octet_string_fixed` / `encode_octet_string_fixed` for N = 1, 2, 3, 4, 8, 12
    //    at every unaligned bit prefix (0..=7).
    for pre in 0..=7u32 {
        let mut buf = [0u8; 64];
        let mut w = BitWriter::new(&mut buf);
        if pre > 0 {
            w.write_bits(0x55, pre).unwrap();
        }
        let o1 = [0xABu8];
        let o2 = [0x12u8, 0x34];
        let o3 = [0x02u8, 0xF8, 0x39];
        let o4 = [0xCAu8, 0xFE, 0xBA, 0xBE];
        let o8 = [0x01, 0x23, 0x45, 0x67, 0x89, 0xAB, 0xCD, 0xEF];
        let o12 = [0u8, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11];
        encode_octet_string_fixed(&mut w, &o1).unwrap();
        encode_octet_string_fixed(&mut w, &o2).unwrap();
        encode_octet_string_fixed(&mut w, &o3).unwrap();
        encode_octet_string_fixed(&mut w, &o4).unwrap();
        encode_octet_string_fixed(&mut w, &o8).unwrap();
        encode_octet_string_fixed(&mut w, &o12).unwrap();
        let enc = finish_aper_pdu(&mut w).unwrap();

        let mut rr = BitReader::new(enc);
        if pre > 0 {
            let _ = rr.read_bits(pre).unwrap();
        }
        assert_eq!(decode_octet_string_fixed::<1>(&mut rr).unwrap(), o1);
        assert_eq!(decode_octet_string_fixed::<2>(&mut rr).unwrap(), o2);
        assert_eq!(decode_octet_string_fixed::<3>(&mut rr).unwrap(), o3);
        assert_eq!(decode_octet_string_fixed::<4>(&mut rr).unwrap(), o4);
        assert_eq!(decode_octet_string_fixed::<8>(&mut rr).unwrap(), o8);
        assert_eq!(decode_octet_string_fixed::<12>(&mut rr).unwrap(), o12);
    }
}

