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
fn real_tshark_lte_rrc_connection_request_direct_and_table_engine() {
    // Real tshark 4.2.2 verified LTE RRC UL-CCCH-Message:
    // Hex: 41 2d ea db ee f6 (48 bits)
    //   UL-CCCH-Message.message = c1 (0, 1b)
    //   c1 = rrcConnectionRequest (1, 1b)
    //   criticalExtensions = rrcConnectionRequest-r8 (0, 1b)
    //   ue-Identity = s-TMSI (0, 1b) { mmec: 0x12 (8b), m-TMSI: 0xDEADBEEF (32b) }
    //   establishmentCause = mo-Signalling (3, 3b)
    //   spare = 0 (1b)
    const WIRE: [u8; 6] = [0x41, 0x2D, 0xEA, 0xDB, 0xEE, 0xF6];

    // --- A. Direct UPER Primitives Decode & Bit-for-Bit Re-Encode ---
    let mut r = BitReader::new(&WIRE);
    let msg_choice = decode_constrained_int(&mut r, 0, 2).unwrap();
    let c1_choice = decode_constrained_int(&mut r, 0, 2).unwrap();
    let crit_ext = decode_constrained_int(&mut r, 0, 2).unwrap();
    let ue_id_choice = decode_constrained_int(&mut r, 0, 2).unwrap();
    let mmec = decode_bit_string_fixed_u64(&mut r, 8).unwrap();
    let m_tmsi = decode_bit_string_fixed_u64(&mut r, 32).unwrap();
    let est_cause = decode_enumerated(&mut r, 8, false).unwrap();
    let spare = decode_bit_string_fixed_u64(&mut r, 1).unwrap();
    assert_eq!(r.remaining_bits(), 0);

    assert_eq!(msg_choice, 0); // c1
    assert_eq!(c1_choice, 1); // rrcConnectionRequest
    assert_eq!(crit_ext, 0); // rrcConnectionRequest-r8
    assert_eq!(ue_id_choice, 0); // s-TMSI
    assert_eq!(mmec, 0x12);
    assert_eq!(m_tmsi, 0xDEAD_BEEF);
    assert_eq!(est_cause, EnumIndex::Root(3)); // mo-Signalling
    assert_eq!(spare, 0);

    let mut out_direct = [0u8; 16];
    let mut wd = BitWriter::new(&mut out_direct);
    encode_constrained_int(&mut wd, 0, 2, msg_choice).unwrap();
    encode_constrained_int(&mut wd, 0, 2, c1_choice).unwrap();
    encode_constrained_int(&mut wd, 0, 2, crit_ext).unwrap();
    encode_constrained_int(&mut wd, 0, 2, ue_id_choice).unwrap();
    encode_bit_string_fixed_u64(&mut wd, 8, mmec).unwrap();
    encode_bit_string_fixed_u64(&mut wd, 32, m_tmsi).unwrap();
    encode_enumerated(&mut wd, 8, false, est_cause).unwrap();
    encode_bit_string_fixed_u64(&mut wd, 1, spare).unwrap();
    assert_eq!(finish_uper_pdu(&mut wd).unwrap(), &WIRE);

    // --- B. table-mode `#[repr(C)]` `offset_of!` Table Engine Decode & Re-Encode ---
    #[repr(C)]
    #[derive(Copy, Clone, Debug, PartialEq, Eq)]
    struct STmsi {
        mmec: u8,
        m_tmsi: u32,
    }

    #[repr(C)]
    #[derive(Copy, Clone, Debug, PartialEq, Eq)]
    struct InitialUeIdentity {
        tag: u8, // 0 = s-TMSI, 1 = randomValue
        s_tmsi: STmsi,
        random_value: u64,
    }

    #[repr(C)]
    #[derive(Copy, Clone, Debug, PartialEq, Eq)]
    struct RrcConnectionRequestR8 {
        ue_identity: InitialUeIdentity,
        establishment_cause: u8,
        spare: u8,
    }

    #[repr(C)]
    #[derive(Copy, Clone, Debug, PartialEq, Eq)]
    struct LteUlCcchRrcConnReq {
        msg_choice: u8,
        c1_choice: u8,
        crit_ext_choice: u8,
        r8: RrcConnectionRequestR8,
    }

    unsafe fn dispatch_lte_ue_id_decode<'a>(
        idx: u16,
        reader: &mut BitReader<'a>,
        _arena: &mut BumpArena<'a>,
        dst: *mut u8,
    ) -> Result<(), CodecError> {
        if idx != 0 {
            return Err(CodecError::InvalidLayout);
        }
        let tag = decode_constrained_int(reader, 0, 2)? as u8;
        let val = if tag == 0 {
            let mmec = decode_bit_string_fixed_u64(reader, 8)? as u8;
            let m_tmsi = decode_bit_string_fixed_u64(reader, 32)? as u32;
            InitialUeIdentity {
                tag: 0,
                s_tmsi: STmsi { mmec, m_tmsi },
                random_value: 0,
            }
        } else {
            let rand40 = decode_bit_string_fixed_u64(reader, 40)?;
            InitialUeIdentity {
                tag: 1,
                s_tmsi: STmsi { mmec: 0, m_tmsi: 0 },
                random_value: rand40,
            }
        };
        // SAFETY: Table engine validated `dst` for `InitialUeIdentity`.
        unsafe { custom_write(dst, val) };
        Ok(())
    }

    unsafe fn dispatch_lte_ue_id_encode(
        idx: u16,
        writer: &mut BitWriter<'_>,
        _predictor: &mut OpenTypeLenPredictor,
        src: *const u8,
    ) -> Result<(), CodecError> {
        if idx != 0 {
            return Err(CodecError::InvalidLayout);
        }
        // SAFETY: Table engine validated `src` points to an initialized `InitialUeIdentity`.
        let val: &InitialUeIdentity = unsafe { custom_read_ref(src) };
        encode_constrained_int(writer, 0, 2, val.tag as i64)?;
        if val.tag == 0 {
            encode_bit_string_fixed_u64(writer, 8, val.s_tmsi.mmec as u64)?;
            encode_bit_string_fixed_u64(writer, 32, val.s_tmsi.m_tmsi as u64)
        } else {
            encode_bit_string_fixed_u64(writer, 40, val.random_value)
        }
    }

    // Type table:
    // 0: INTEGER (0..1) [choice index, 1 bit]
    // 1: ENUMERATED (8 items, 3 bits)
    // 2: BIT STRING (SIZE(1))
    // 3: SEQUENCE (placeholder for structs)
    let mut t_bit1 = UperTypeDesc::new_primitive(TypeKind::Integer, UperRegime::ConstrainedBitField);
    t_bit1.lb_or_aux = 0;
    t_bit1.range_or_ub = 2;
    t_bit1.bit_width = 1;

    let mut t_est = UperTypeDesc::new_primitive(TypeKind::Enumerated, UperRegime::ConstrainedBitField);
    t_est.payload_count = 8;
    t_est.range_or_ub = 8;
    t_est.bit_width = 3;

    let mut t_spare = UperTypeDesc::new_primitive(TypeKind::BitString, UperRegime::FixedSize);
    t_spare.lb_or_aux = 1;
    t_spare.range_or_ub = 1;

    let t_seq = UperTypeDesc::new_primitive(TypeKind::Sequence, UperRegime::None);

    let uper_types = [t_bit1, t_est, t_spare, t_seq];
    let ir = IrTables {
        uper_types: &uper_types,
        ..IrTables::empty()
    };

    let custom_meta = [CustomCodecMeta {
        field_size: size_of::<InitialUeIdentity>() as u16,
        field_align: align_of::<InitialUeIdentity>() as u16,
    }];

    let fields = [
        // Struct 0: RrcConnectionRequestR8
        FieldLayoutEntry::mandatory(
            offset_of!(RrcConnectionRequestR8, ue_identity),
            TypeId::INVALID,
            FieldStorageKind::Custom,
            align_of::<InitialUeIdentity>(),
            0,
        ),
        FieldLayoutEntry::mandatory(
            offset_of!(RrcConnectionRequestR8, establishment_cause),
            TypeId::new(1),
            FieldStorageKind::U8,
            align_of::<u8>(),
            0,
        ),
        FieldLayoutEntry::mandatory(
            offset_of!(RrcConnectionRequestR8, spare),
            TypeId::new(2),
            FieldStorageKind::U8,
            align_of::<u8>(),
            0,
        ),
        // Struct 1: LteUlCcchRrcConnReq (nested Struct 0!)
        FieldLayoutEntry::mandatory(
            offset_of!(LteUlCcchRrcConnReq, msg_choice),
            TypeId::new(0),
            FieldStorageKind::U8,
            align_of::<u8>(),
            0,
        ),
        FieldLayoutEntry::mandatory(
            offset_of!(LteUlCcchRrcConnReq, c1_choice),
            TypeId::new(0),
            FieldStorageKind::U8,
            align_of::<u8>(),
            0,
        ),
        FieldLayoutEntry::mandatory(
            offset_of!(LteUlCcchRrcConnReq, crit_ext_choice),
            TypeId::new(0),
            FieldStorageKind::U8,
            align_of::<u8>(),
            0,
        ),
        FieldLayoutEntry::mandatory(
            offset_of!(LteUlCcchRrcConnReq, r8),
            TypeId::new(3),
            FieldStorageKind::NestedStruct,
            align_of::<RrcConnectionRequestR8>(),
            0,
        ),
    ];

    let structs = [
        StructLayout {
            type_id: TypeId::new(3),
            fields_start: 0,
            root_field_count: 3,
            preamble_bits: 0,
            struct_size: size_of::<RrcConnectionRequestR8>() as u16,
            struct_align: align_of::<RrcConnectionRequestR8>() as u8,
            flags: StructLayoutFlags::NONE,
            ext_desc_idx: NO_EXT_DESC,
            _pad: 0,
        },
        StructLayout {
            type_id: TypeId::new(3),
            fields_start: 3,
            root_field_count: 4,
            preamble_bits: 0,
            struct_size: size_of::<LteUlCcchRrcConnReq>() as u16,
            struct_align: align_of::<LteUlCcchRrcConnReq>() as u8,
            flags: StructLayoutFlags::NONE,
            ext_desc_idx: NO_EXT_DESC,
            _pad: 0,
        },
    ];

    let schema = UperTableSchema {
        ir,
        structs: &structs,
        fields: &fields,
        custom_meta: &custom_meta,
        custom_decode_dispatch: Some(dispatch_lte_ue_id_decode),
        custom_encode_dispatch: Some(dispatch_lte_ue_id_encode),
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

    let mut arena_buf = [0u8; 256];
    let mut arena = BumpArena::new(&mut arena_buf);
    let mut rt = BitReader::new(&WIRE);
    // SAFETY: `schema.structs[1]` matches `LteUlCcchRrcConnReq`'s exact `#[repr(C)]` layout.
    let decoded: LteUlCcchRrcConnReq =
        unsafe { decode_struct(&mut rt, &mut arena, &schema, 1) }.unwrap();
    assert_eq!(rt.remaining_bits(), 0);
    assert_eq!(decoded.msg_choice, 0);
    assert_eq!(decoded.c1_choice, 1);
    assert_eq!(decoded.crit_ext_choice, 0);
    assert_eq!(decoded.r8.ue_identity.tag, 0);
    assert_eq!(decoded.r8.ue_identity.s_tmsi.mmec, 0x12);
    assert_eq!(decoded.r8.ue_identity.s_tmsi.m_tmsi, 0xDEAD_BEEF);
    assert_eq!(decoded.r8.establishment_cause, 3);
    assert_eq!(decoded.r8.spare, 0);

    let mut out_table = [0u8; 16];
    let mut wt = BitWriter::new(&mut out_table);
    let mut pred = OpenTypeLenPredictor::new();
    // SAFETY: `schema.structs[1]` matches `LteUlCcchRrcConnReq`'s exact `#[repr(C)]` layout.
    unsafe { encode_struct(&mut wt, &mut pred, &schema, 1, &decoded) }.unwrap();
    assert_eq!(finish_uper_pdu(&mut wt).unwrap(), &WIRE);
}

#[test]
fn real_tshark_nr_rrc_setup_request_direct_and_table_engine() {
    // Real tshark 4.2.2 verified NR RRC UL-CCCH-Message:
    // Hex: 15 4a ac ce f1 08 (48 bits)
    //   UL-CCCH-Message.message = c1 (0, 1b)
    //   c1 = rrcSetupRequest (0, 2b -> 4 alternatives)
    //   ue-Identity = randomValue (1, 1b) -> 39-bit value 181821405064 (0x2A55667888)
    //   establishmentCause = mo-Data (4, 4b -> 16 items)
    //   spare = 0 (1b)
    const WIRE: [u8; 6] = [0x15, 0x4A, 0xAC, 0xCE, 0xF1, 0x08];
    const EXPECTED_RAND39: u64 = 181_821_405_064; // 0x2A55667888

    // --- A. Direct UPER Primitives ---
    let mut r = BitReader::new(&WIRE);
    let msg_choice = decode_constrained_int(&mut r, 0, 2).unwrap();
    let c1_choice = decode_constrained_int(&mut r, 0, 4).unwrap();
    let ue_id_choice = decode_constrained_int(&mut r, 0, 2).unwrap();
    let rand39 = decode_bit_string_fixed_u64(&mut r, 39).unwrap();
    let est_cause = decode_enumerated(&mut r, 16, false).unwrap();
    let spare = decode_bit_string_fixed_u64(&mut r, 1).unwrap();
    assert_eq!(r.remaining_bits(), 0);

    assert_eq!(msg_choice, 0);
    assert_eq!(c1_choice, 0);
    assert_eq!(ue_id_choice, 1);
    assert_eq!(rand39, EXPECTED_RAND39);
    assert_eq!(est_cause, EnumIndex::Root(4)); // mo-Data
    assert_eq!(spare, 0);

    let mut out_direct = [0u8; 16];
    let mut wd = BitWriter::new(&mut out_direct);
    encode_constrained_int(&mut wd, 0, 2, msg_choice).unwrap();
    encode_constrained_int(&mut wd, 0, 4, c1_choice).unwrap();
    encode_constrained_int(&mut wd, 0, 2, ue_id_choice).unwrap();
    encode_bit_string_fixed_u64(&mut wd, 39, rand39).unwrap();
    encode_enumerated(&mut wd, 16, false, est_cause).unwrap();
    encode_bit_string_fixed_u64(&mut wd, 1, spare).unwrap();
    assert_eq!(finish_uper_pdu(&mut wd).unwrap(), &WIRE);

    // --- B. table-mode `#[repr(C)]` `offset_of!` Table Engine ---
    #[repr(C)]
    #[derive(Copy, Clone, Debug, PartialEq, Eq)]
    struct NrUlCcchRrcSetupReq {
        msg_choice: u8,
        c1_choice: u8,
        ue_id_choice: u8,
        ue_id_bits39: u64,
        establishment_cause: u8,
        spare: u8,
    }

    let mut t_ch2 = UperTypeDesc::new_primitive(TypeKind::Integer, UperRegime::ConstrainedBitField);
    t_ch2.range_or_ub = 2;
    t_ch2.bit_width = 1;

    let mut t_ch4 = UperTypeDesc::new_primitive(TypeKind::Integer, UperRegime::ConstrainedBitField);
    t_ch4.range_or_ub = 4;
    t_ch4.bit_width = 2;

    let mut t_bs39 = UperTypeDesc::new_primitive(TypeKind::BitString, UperRegime::FixedSize);
    t_bs39.lb_or_aux = 39;
    t_bs39.range_or_ub = 39;

    let mut t_est16 = UperTypeDesc::new_primitive(TypeKind::Enumerated, UperRegime::ConstrainedBitField);
    t_est16.payload_count = 16;
    t_est16.range_or_ub = 16;
    t_est16.bit_width = 4;

    let mut t_bs1 = UperTypeDesc::new_primitive(TypeKind::BitString, UperRegime::FixedSize);
    t_bs1.lb_or_aux = 1;
    t_bs1.range_or_ub = 1;

    let t_seq = UperTypeDesc::new_primitive(TypeKind::Sequence, UperRegime::None);

    let uper_types = [t_ch2, t_ch4, t_bs39, t_est16, t_bs1, t_seq];
    let ir = IrTables {
        uper_types: &uper_types,
        ..IrTables::empty()
    };

    let fields = [
        FieldLayoutEntry::mandatory(
            offset_of!(NrUlCcchRrcSetupReq, msg_choice),
            TypeId::new(0),
            FieldStorageKind::U8,
            align_of::<u8>(),
            0,
        ),
        FieldLayoutEntry::mandatory(
            offset_of!(NrUlCcchRrcSetupReq, c1_choice),
            TypeId::new(1),
            FieldStorageKind::U8,
            align_of::<u8>(),
            0,
        ),
        FieldLayoutEntry::mandatory(
            offset_of!(NrUlCcchRrcSetupReq, ue_id_choice),
            TypeId::new(0),
            FieldStorageKind::U8,
            align_of::<u8>(),
            0,
        ),
        FieldLayoutEntry::mandatory(
            offset_of!(NrUlCcchRrcSetupReq, ue_id_bits39),
            TypeId::new(2),
            FieldStorageKind::U64,
            align_of::<u64>(),
            0,
        ),
        FieldLayoutEntry::mandatory(
            offset_of!(NrUlCcchRrcSetupReq, establishment_cause),
            TypeId::new(3),
            FieldStorageKind::U8,
            align_of::<u8>(),
            0,
        ),
        FieldLayoutEntry::mandatory(
            offset_of!(NrUlCcchRrcSetupReq, spare),
            TypeId::new(4),
            FieldStorageKind::U8,
            align_of::<u8>(),
            0,
        ),
    ];

    let structs = [StructLayout {
        type_id: TypeId::new(5),
        fields_start: 0,
        root_field_count: 6,
        preamble_bits: 0,
        struct_size: size_of::<NrUlCcchRrcSetupReq>() as u16,
        struct_align: align_of::<NrUlCcchRrcSetupReq>() as u8,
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

    let mut arena_buf = [0u8; 256];
    let mut arena = BumpArena::new(&mut arena_buf);
    let mut rt = BitReader::new(&WIRE);
    // SAFETY: `schema.structs[0]` matches `NrUlCcchRrcSetupReq`'s exact `#[repr(C)]` layout.
    let decoded: NrUlCcchRrcSetupReq =
        unsafe { decode_struct(&mut rt, &mut arena, &schema, 0) }.unwrap();
    assert_eq!(rt.remaining_bits(), 0);
    assert_eq!(
        decoded,
        NrUlCcchRrcSetupReq {
            msg_choice: 0,
            c1_choice: 0,
            ue_id_choice: 1,
            ue_id_bits39: EXPECTED_RAND39,
            establishment_cause: 4,
            spare: 0,
        }
    );

    let mut out_table = [0u8; 16];
    let mut wt = BitWriter::new(&mut out_table);
    let mut pred = OpenTypeLenPredictor::new();
    // SAFETY: `schema.structs[0]` matches `NrUlCcchRrcSetupReq`'s exact `#[repr(C)]` layout.
    unsafe { encode_struct(&mut wt, &mut pred, &schema, 0, &decoded) }.unwrap();
    assert_eq!(finish_uper_pdu(&mut wt).unwrap(), &WIRE);
}

// -----------------------------------------------------------------------
// 8. Table Engine: `AsnOpt<T>`, Nested Structs, and Skipping Unknown
//    `[[ ... ]]` Extension Groups (`x691-uper.md` Example 1: `8E8326718080D000`)
// -----------------------------------------------------------------------

#[test]
fn table_engine_asn_opt_nested_and_skip_unknown_extensions() {
    // Worked Example 1 from `docs/spec-wiki/x691-uper.md`:
    // RRCReconfigurationComplete with `[[ needForGapsInfoNR-r16, otherFlag-r16 ]]` extension group!
    const WIRE: [u8; 8] = [0x8E, 0x83, 0x26, 0x71, 0x80, 0x80, 0xD0, 0x00];

    #[repr(C)]
    #[derive(Debug, PartialEq, Eq)]
    struct NonCriticalExtRoot<'a> {
        // SEQUENCE (SIZE(1..4)) OF INTEGER (0..3299) OPTIONAL
        uplink_tx_dc_list: AsnOpt<&'a [u16]>,
    }

    #[repr(C)]
    #[derive(Debug, PartialEq, Eq)]
    struct ReconfigCompleteIes<'a> {
        late_non_crit_ext: AsnOpt<&'a [u8]>,
        non_crit_ext: AsnOpt<NonCriticalExtRoot<'a>>,
    }

    #[repr(C)]
    #[derive(Debug, PartialEq, Eq)]
    struct ReconfigComplete<'a> {
        tx_id: u8,
        crit_ext_choice: u8,
        ies: ReconfigCompleteIes<'a>,
    }

    unsafe fn dispatch_u16_list_decode<'a>(
        idx: u16,
        reader: &mut BitReader<'a>,
        arena: &mut BumpArena<'a>,
        dst: *mut u8,
    ) -> Result<(), CodecError> {
        if idx != 0 {
            return Err(CodecError::InvalidLayout);
        }
        let count = decode_length_constrained(reader, 1, 4)?;
        let slice = decode_batch_constrained_u16(reader, arena, count, 0, 3300)?;
        // SAFETY: Table engine validated `dst` for `&'a [u16]`.
        unsafe { custom_write(dst, slice) };
        Ok(())
    }

    unsafe fn dispatch_u16_list_encode(
        idx: u16,
        writer: &mut BitWriter<'_>,
        _predictor: &mut OpenTypeLenPredictor,
        src: *const u8,
    ) -> Result<(), CodecError> {
        if idx != 0 {
            return Err(CodecError::InvalidLayout);
        }
        // SAFETY: Table engine validated `src` points to an initialized `&[u16]`.
        let slice: &&[u16] = unsafe { custom_read_ref(src) };
        encode_length_constrained(writer, 1, 4, slice.len())?;
        encode_batch_constrained_u16(writer, slice, 0, 3300)
    }

    let mut t_tx = UperTypeDesc::new_primitive(TypeKind::Integer, UperRegime::ConstrainedBitField);
    t_tx.range_or_ub = 4;
    t_tx.bit_width = 2;

    let mut t_ch2 = UperTypeDesc::new_primitive(TypeKind::Integer, UperRegime::ConstrainedBitField);
    t_ch2.range_or_ub = 2;
    t_ch2.bit_width = 1;

    let t_octets = UperTypeDesc::new_primitive(TypeKind::OctetString, UperRegime::VariableUnconstrained);
    let mut t_ext_seq = UperTypeDesc::new_primitive(TypeKind::Sequence, UperRegime::None);
    t_ext_seq.flags = TypeFlags::EXTENSIBLE;
    let t_seq = UperTypeDesc::new_primitive(TypeKind::Sequence, UperRegime::None);

    let uper_types = [t_tx, t_ch2, t_octets, t_ext_seq, t_seq];
    let ir = IrTables {
        uper_types: &uper_types,
        ..IrTables::empty()
    };

    let custom_meta = [CustomCodecMeta {
        field_size: size_of::<&[u16]>() as u16,
        field_align: align_of::<&[u16]>() as u16,
    }];

    let fields = [
        // Struct 0: NonCriticalExtRoot (extensible! skips the unknown `[[ ... ]]` group!)
        FieldLayoutEntry::optional(
            offset_of!(NonCriticalExtRoot<'_>, uplink_tx_dc_list),
            AsnOpt::<&[u16]>::VALUE_OFFSET,
            TypeId::INVALID,
            FieldStorageKind::Custom,
            align_of::<&[u16]>(),
            0,
        ),
        // Struct 1: ReconfigCompleteIes
        FieldLayoutEntry::optional(
            offset_of!(ReconfigCompleteIes<'_>, late_non_crit_ext),
            AsnOpt::<&[u8]>::VALUE_OFFSET,
            TypeId::new(2),
            FieldStorageKind::ByteSlice,
            align_of::<&[u8]>(),
            0,
        ),
        FieldLayoutEntry::optional(
            offset_of!(ReconfigCompleteIes<'_>, non_crit_ext),
            AsnOpt::<NonCriticalExtRoot<'_>>::VALUE_OFFSET,
            TypeId::new(3),
            FieldStorageKind::NestedStruct,
            align_of::<NonCriticalExtRoot<'_>>(),
            0,
        ),
        // Struct 2: ReconfigComplete
        FieldLayoutEntry::mandatory(
            offset_of!(ReconfigComplete<'_>, tx_id),
            TypeId::new(0),
            FieldStorageKind::U8,
            align_of::<u8>(),
            0,
        ),
        FieldLayoutEntry::mandatory(
            offset_of!(ReconfigComplete<'_>, crit_ext_choice),
            TypeId::new(1),
            FieldStorageKind::U8,
            align_of::<u8>(),
            0,
        ),
        FieldLayoutEntry::mandatory(
            offset_of!(ReconfigComplete<'_>, ies),
            TypeId::new(4),
            FieldStorageKind::NestedStruct,
            align_of::<ReconfigCompleteIes<'_>>(),
            1,
        ),
    ];

    let structs = [
        StructLayout {
            type_id: TypeId::new(3),
            fields_start: 0,
            root_field_count: 1,
            preamble_bits: 1,
            struct_size: size_of::<NonCriticalExtRoot<'_>>() as u16,
            struct_align: align_of::<NonCriticalExtRoot<'_>>() as u8,
            flags: StructLayoutFlags::EXTENSIBLE,
            ext_desc_idx: NO_EXT_DESC,
            _pad: 0,
        },
        StructLayout {
            type_id: TypeId::new(4),
            fields_start: 1,
            root_field_count: 2,
            preamble_bits: 2,
            struct_size: size_of::<ReconfigCompleteIes<'_>>() as u16,
            struct_align: align_of::<ReconfigCompleteIes<'_>>() as u8,
            flags: StructLayoutFlags::NONE,
            ext_desc_idx: NO_EXT_DESC,
            _pad: 0,
        },
        StructLayout {
            type_id: TypeId::new(4),
            fields_start: 3,
            root_field_count: 3,
            preamble_bits: 0,
            struct_size: size_of::<ReconfigComplete<'_>>() as u16,
            struct_align: align_of::<ReconfigComplete<'_>>() as u8,
            flags: StructLayoutFlags::NONE,
            ext_desc_idx: NO_EXT_DESC,
            _pad: 0,
        },
    ];

    let schema = UperTableSchema {
        ir,
        structs: &structs,
        fields: &fields,
        custom_meta: &custom_meta,
        custom_decode_dispatch: Some(dispatch_u16_list_decode),
        custom_encode_dispatch: Some(dispatch_u16_list_encode),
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

    let mut arena_buf = [0u8; 512];
    let mut arena = BumpArena::new(&mut arena_buf);
    let mut r = BitReader::new(&WIRE);
    // SAFETY: `schema.structs[2]` matches `ReconfigComplete<'_>`'s exact `#[repr(C)]` layout
    // and arena/reader borrow lifetime.
    let decoded: ReconfigComplete<'_> =
        unsafe { decode_struct(&mut r, &mut arena, &schema, 2) }.unwrap();

    // After skipping the unknown `[[ ... ]]` Open Type group, exactly 7 trailing PDU pad bits remain!
    assert_eq!(r.remaining_bits(), 7);
    assert_eq!(decoded.tx_id, 2);
    assert_eq!(decoded.crit_ext_choice, 0);
    assert!(decoded.ies.late_non_crit_ext.is_none());
    let nce = decoded.ies.non_crit_ext.as_ref().unwrap();
    assert_eq!(nce.uplink_tx_dc_list.as_ref().copied(), Some(&[100u16, 3299][..]));

    // Re-encode root-only and verify clean round-trip!
    let mut out_buf = [0u8; 32];
    let mut w = BitWriter::new(&mut out_buf);
    let mut pred = OpenTypeLenPredictor::new();
    // SAFETY: `schema.structs[2]` matches `ReconfigComplete<'_>`'s exact `#[repr(C)]` layout.
    unsafe { encode_struct(&mut w, &mut pred, &schema, 2, &decoded) }.unwrap();
    let reencoded = finish_uper_pdu(&mut w).unwrap();

    let mut arena_buf2 = [0u8; 512];
    let mut arena2 = BumpArena::new(&mut arena_buf2);
    let mut r2 = BitReader::new(reencoded);
    // SAFETY: `schema.structs[2]` matches `ReconfigComplete<'_>`'s exact `#[repr(C)]` layout.
    let rt: ReconfigComplete<'_> =
        unsafe { decode_struct(&mut r2, &mut arena2, &schema, 2) }.unwrap();
    assert_eq!(rt, decoded);
}

