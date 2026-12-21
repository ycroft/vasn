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
use super::table_basic::{EnbId, decode_enb_id, encode_enb_id};


#[test]
fn tier0_aper_open_type_slice_custom_dispatch_and_zst_asn_opt() {
    #[repr(C)]
    #[derive(Copy, Clone, Debug, PartialEq, Eq)]
    struct DispatchSeq<'a> {
        flag: bool,
        raw_open: &'a [u8],
        opt_open: AsnOpt<&'a [u8]>,
        enb_id: EnbId,
        opt_null: AsnOpt<()>,
    }

    /// Index-dispatched custom decoder: idx 0 = `EnbId`, idx 1 = `()`.
    ///
    /// # Safety
    /// `dst` must satisfy the `(field_size, field_align)` contract in `custom_meta[idx]`.
    unsafe fn dispatch_decode<'a>(
        idx: u16,
        reader: &mut BitReader<'a>,
        arena: &mut BumpArena<'a>,
        dst: *mut u8,
    ) -> Result<(), CodecError> {
        match idx {
            // SAFETY: Caller verified `dst` is aligned/sized for `EnbId`.
            0 => unsafe { decode_enb_id(reader, arena, dst) },
            1 => Ok(()),
            _ => Err(CodecError::InvalidLayout),
        }
    }

    /// Index-dispatched custom encoder: idx 0 = `EnbId`, idx 1 = `()`.
    ///
    /// # Safety
    /// `src` must satisfy the `(field_size, field_align)` contract in `custom_meta[idx]`.
    unsafe fn dispatch_encode(
        idx: u16,
        writer: &mut BitWriter<'_>,
        predictor: &mut OpenTypeLenPredictor,
        src: *const u8,
    ) -> Result<(), CodecError> {
        match idx {
            // SAFETY: Caller verified `src` points to an initialized `EnbId`.
            0 => unsafe { encode_enb_id(writer, predictor, src) },
            1 => Ok(()),
            _ => Err(CodecError::InvalidLayout),
        }
    }

    let t_bool = AperTypeDesc::new_primitive(TypeKind::Boolean, AperRegime::None);
    let mut t_seq = AperTypeDesc::new_primitive(TypeKind::Sequence, AperRegime::None);
    t_seq.preamble_bits = 2;
    let aper_types = [t_bool, t_seq];

    let fields = [
        FieldLayoutEntry {
            offset: offset_of!(DispatchSeq<'_>, flag) as u32,
            type_id: TypeId::new(0),
            storage_kind: FieldStorageKind::Bool.as_u8(),
            is_optional: 0,
            opt_value_offset: 0,
            aux: 0,
        },
        FieldLayoutEntry {
            offset: offset_of!(DispatchSeq<'_>, raw_open) as u32,
            type_id: TypeId::INVALID,
            storage_kind: FieldStorageKind::OpenTypeSlice.as_u8(),
            is_optional: 0,
            opt_value_offset: 0,
            aux: 0,
        },
        FieldLayoutEntry {
            offset: offset_of!(DispatchSeq<'_>, opt_open) as u32,
            type_id: TypeId::INVALID,
            storage_kind: FieldStorageKind::OpenTypeSlice.as_u8(),
            is_optional: 1,
            opt_value_offset: AsnOpt::<&[u8]>::VALUE_OFFSET as u16,
            aux: 0,
        },
        FieldLayoutEntry {
            offset: offset_of!(DispatchSeq<'_>, enb_id) as u32,
            type_id: TypeId::INVALID,
            storage_kind: FieldStorageKind::Custom.as_u8(),
            is_optional: 0,
            opt_value_offset: 0,
            aux: 0,
        },
        FieldLayoutEntry {
            offset: offset_of!(DispatchSeq<'_>, opt_null) as u32,
            type_id: TypeId::INVALID,
            storage_kind: FieldStorageKind::Custom.as_u8(),
            is_optional: 1,
            opt_value_offset: AsnOpt::<()>::VALUE_OFFSET as u16,
            aux: 1,
        },
    ];

    let structs = [StructLayout {
        type_id: TypeId::new(1),
        fields_start: 0,
        field_count: fields.len() as u16,
        struct_align: align_of::<DispatchSeq<'_>>() as u16,
        struct_size: size_of::<DispatchSeq<'_>>() as u32,
        ext_desc_idx: NO_EXT_DESC,
        _pad: 0,
    }];

    let custom_meta = [
        CustomCodecMeta {
            field_size: size_of::<EnbId>() as u16,
            field_align: align_of::<EnbId>() as u16,
        },
        CustomCodecMeta {
            field_size: size_of::<()>() as u16,
            field_align: align_of::<()>() as u16,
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
        custom_meta: &custom_meta,
        custom_decode_dispatch: Some(dispatch_decode),
        custom_encode_dispatch: Some(dispatch_encode),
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

    for sample in [
        DispatchSeq {
            flag: true,
            raw_open: &[0xDE, 0xAD, 0xBE, 0xEF],
            opt_open: AsnOpt::some(&[0x01, 0x02, 0x03]),
            enb_id: EnbId::MacroEnbId(0x12345),
            opt_null: AsnOpt::some(()),
        },
        DispatchSeq {
            flag: false,
            raw_open: &[0x42],
            opt_open: AsnOpt::none(),
            enb_id: EnbId::HomeEnbId(0x0ABC_DEF1),
            opt_null: AsnOpt::none(),
        },
    ] {
        let mut wire = [0u8; 64];
        let mut pred = OpenTypeLenPredictor::new();
        let mut w = BitWriter::new(&mut wire);
        // SAFETY: `schema.structs[0]` matches `#[repr(C)] DispatchSeq<'_>` exactly.
        unsafe { encode_struct(&mut w, &mut pred, &schema, 0, &sample) }.unwrap();
        let enc = finish_aper_pdu(&mut w).unwrap();

        let mut arena_mem = [0u8; 128];
        let mut arena = BumpArena::new(&mut arena_mem);
        let mut r = BitReader::new(enc);
        // SAFETY: `schema.structs[0]` matches `#[repr(C)] DispatchSeq<'a>` with `'a` from `enc`.
        let decoded: DispatchSeq<'_> =
            unsafe { decode_struct(&mut r, &mut arena, &schema, 0) }.unwrap();
        assert_eq!(decoded, sample);
        assert_eq!(arena.used(), 0); // APER OpenTypeSlice is zero-copy!
    }

    // Verify bad `CustomCodecMeta` (out-of-bounds index or oversized `field_size`) is rejected
    // BEFORE invoking `dispatch_decode` / `dispatch_encode`.
    unsafe fn panic_dispatch_dec<'a>(
        _idx: u16,
        _reader: &mut BitReader<'a>,
        _arena: &mut BumpArena<'a>,
        _dst: *mut u8,
    ) -> Result<(), CodecError> {
        panic!("custom_decode_dispatch must not run on invalid custom_meta")
    }
    unsafe fn panic_dispatch_enc(
        _idx: u16,
        _writer: &mut BitWriter<'_>,
        _predictor: &mut OpenTypeLenPredictor,
        _src: *const u8,
    ) -> Result<(), CodecError> {
        panic!("custom_encode_dispatch must not run on invalid custom_meta")
    }

    #[repr(C)]
    #[derive(Debug, PartialEq, Eq)]
    struct SmallHolder {
        v: u16,
    }
    let bad_fields = [FieldLayoutEntry {
        offset: offset_of!(SmallHolder, v) as u32,
        type_id: TypeId::INVALID,
        storage_kind: FieldStorageKind::Custom.as_u8(),
        is_optional: 0,
        opt_value_offset: 0,
        aux: 0,
    }];
    let mut t_seq1 = AperTypeDesc::new_primitive(TypeKind::Sequence, AperRegime::None);
    t_seq1.preamble_bits = 0;
    let bad_types = [t_seq1];
    let bad_structs = [StructLayout {
        type_id: TypeId::new(0),
        fields_start: 0,
        field_count: 1,
        struct_align: align_of::<SmallHolder>() as u16,
        struct_size: size_of::<SmallHolder>() as u32,
        ext_desc_idx: NO_EXT_DESC,
        _pad: 0,
    }];
    let bad_meta = [CustomCodecMeta {
        field_size: 8, // > size_of::<SmallHolder>()
        field_align: 2,
    }];
    let bad_schema = AperTableSchema {
        ir: IrTables {
            aper_types: &bad_types,
            ..IrTables::empty()
        },
        structs: &bad_structs,
        fields: &bad_fields,
        custom_codecs: &[],
        custom_meta: &bad_meta,
        custom_decode_dispatch: Some(panic_dispatch_dec),
        custom_encode_dispatch: Some(panic_dispatch_enc),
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
    let mut arena_mem = [0u8; 32];
    let mut arena = BumpArena::new(&mut arena_mem);
    // SAFETY: Layout validation rejects `bad_meta` before calling `panic_dispatch_dec`.
    let bad_dec: Result<SmallHolder, CodecError> =
        unsafe { decode_struct(&mut BitReader::new(&[0u8; 4]), &mut arena, &bad_schema, 0) };
    assert_eq!(bad_dec, Err(CodecError::InvalidLayout));

    let mut out = [0u8; 8];
    let mut pred = OpenTypeLenPredictor::new();
    // SAFETY: Layout validation rejects `bad_meta` before calling `panic_dispatch_enc`.
    let bad_enc = unsafe {
        encode_struct(
            &mut BitWriter::new(&mut out),
            &mut pred,
            &bad_schema,
            0,
            &SmallHolder { v: 1 },
        )
    };
    assert_eq!(bad_enc, Err(CodecError::InvalidLayout));
}

#[test]
fn stage3a_aper_trusted_fast_primitives_bit_window_and_seq_of_table() {
    use core::mem::MaybeUninit;

    // 1. All fast inline primitives + dirty `0xDD` memory check for absent `AsnOpt::None`.
    #[repr(C)]
    #[derive(Copy, Clone, Debug, PartialEq, Eq)]
    struct FastPrimAperSeq {
        flag: bool,
        tac2: [u8; 2],  // InlineBytes N=2 (unaligned, X.691 §17.6)
        plmn3: [u8; 3], // InlineBytes N=3 (octet-aligned, X.691 §17.7)
        enum8: u8,
        enum16: u16,
        enum32: u32,
        bits8: u8,
        bits16: u16,
        bits32: u32, // N=20 (>16 -> aligned before, no pad after, §16.10)
        bits64: u64, // N=40
        cu8: u8,
        cu16: u16,
        cu32: u32,
        ci8: i8,   // negative lb: -50..50
        ci16: i16, // negative lb: -140..-44
        ci32: i32, // single value range=1 (-1000..-1000)
        opt_big: AsnOpt<[u8; 64]>,
    }

    let mut t_seq_fast = AperTypeDesc::new_primitive(TypeKind::Sequence, AperRegime::None);
    t_seq_fast.preamble_bits = 1;
    let t_seq_mand = AperTypeDesc::new_primitive(TypeKind::Sequence, AperRegime::None);
    let mut t_seq_all_opt = AperTypeDesc::new_primitive(TypeKind::Sequence, AperRegime::None);
    t_seq_all_opt.preamble_bits = 2;

    let aper_types = [t_seq_fast, t_seq_mand, t_seq_all_opt];

    let fast_fields = [
        FieldLayoutEntry {
            offset: offset_of!(FastPrimAperSeq, flag) as u32,
            type_id: TypeId::INVALID,
            storage_kind: FieldStorageKind::Bool.as_u8(),
            is_optional: 0,
            opt_value_offset: 0,
            aux: 0,
        },
        FieldLayoutEntry {
            offset: offset_of!(FastPrimAperSeq, tac2) as u32,
            type_id: TypeId::INVALID,
            storage_kind: FieldStorageKind::InlineBytes.as_u8(),
            is_optional: 0,
            opt_value_offset: 0,
            aux: 2,
        },
        FieldLayoutEntry {
            offset: offset_of!(FastPrimAperSeq, plmn3) as u32,
            type_id: TypeId::INVALID,
            storage_kind: FieldStorageKind::InlineBytes.as_u8(),
            is_optional: 0,
            opt_value_offset: 0,
            aux: 3,
        },
        FieldLayoutEntry {
            offset: offset_of!(FastPrimAperSeq, enum8) as u32,
            type_id: TypeId::INVALID,
            storage_kind: FieldStorageKind::FastRootEnumU8.as_u8(),
            is_optional: 0,
            opt_value_offset: 0,
            aux: 5,
        },
        FieldLayoutEntry {
            offset: offset_of!(FastPrimAperSeq, enum16) as u32,
            type_id: TypeId::INVALID,
            storage_kind: FieldStorageKind::FastRootEnumU16.as_u8(),
            is_optional: 0,
            opt_value_offset: 0,
            aux: 300,
        },
        FieldLayoutEntry {
            offset: offset_of!(FastPrimAperSeq, enum32) as u32,
            type_id: TypeId::INVALID,
            storage_kind: FieldStorageKind::FastRootEnumU32.as_u8(),
            is_optional: 0,
            opt_value_offset: 0,
            aux: 7,
        },
        FieldLayoutEntry {
            offset: offset_of!(FastPrimAperSeq, bits8) as u32,
            type_id: TypeId::INVALID,
            storage_kind: FieldStorageKind::FastFixedBitsU8.as_u8(),
            is_optional: 0,
            opt_value_offset: 0,
            aux: 5,
        },
        FieldLayoutEntry {
            offset: offset_of!(FastPrimAperSeq, bits16) as u32,
            type_id: TypeId::INVALID,
            storage_kind: FieldStorageKind::FastFixedBitsU16.as_u8(),
            is_optional: 0,
            opt_value_offset: 0,
            aux: 12,
        },
        FieldLayoutEntry {
            offset: offset_of!(FastPrimAperSeq, bits32) as u32,
            type_id: TypeId::INVALID,
            storage_kind: FieldStorageKind::FastFixedBitsU32.as_u8(),
            is_optional: 0,
            opt_value_offset: 0,
            aux: 20,
        },
        FieldLayoutEntry {
            offset: offset_of!(FastPrimAperSeq, bits64) as u32,
            type_id: TypeId::INVALID,
            storage_kind: FieldStorageKind::FastFixedBitsU64.as_u8(),
            is_optional: 0,
            opt_value_offset: 0,
            aux: 40,
        },
        FieldLayoutEntry {
            offset: offset_of!(FastPrimAperSeq, cu8) as u32,
            type_id: TypeId::new(200), // 10..=209
            storage_kind: FieldStorageKind::FastConstrainedU8.as_u8(),
            is_optional: 0,
            opt_value_offset: 0,
            aux: 10u32,
        },
        FieldLayoutEntry {
            offset: offset_of!(FastPrimAperSeq, cu16) as u32,
            type_id: TypeId::new(65536), // 0..=65535 (2-octet aligned)
            storage_kind: FieldStorageKind::FastConstrainedU16.as_u8(),
            is_optional: 0,
            opt_value_offset: 0,
            aux: 0u32,
        },
        FieldLayoutEntry {
            offset: offset_of!(FastPrimAperSeq, cu32) as u32,
            type_id: TypeId::new(1_000_001), // 0..=1_000_000 (indefinite aligned)
            storage_kind: FieldStorageKind::FastConstrainedU32.as_u8(),
            is_optional: 0,
            opt_value_offset: 0,
            aux: 0u32,
        },
        FieldLayoutEntry {
            offset: offset_of!(FastPrimAperSeq, ci8) as u32,
            type_id: TypeId::new(101), // -50..=50
            storage_kind: FieldStorageKind::FastConstrainedI8.as_u8(),
            is_optional: 0,
            opt_value_offset: 0,
            aux: (-50i32) as u32,
        },
        FieldLayoutEntry {
            offset: offset_of!(FastPrimAperSeq, ci16) as u32,
            type_id: TypeId::new(97), // -140..=-44
            storage_kind: FieldStorageKind::FastConstrainedI16.as_u8(),
            is_optional: 0,
            opt_value_offset: 0,
            aux: (-140i32) as u32,
        },
        FieldLayoutEntry {
            offset: offset_of!(FastPrimAperSeq, ci32) as u32,
            type_id: TypeId::new(1), // -1000..=-1000 (0 bits)
            storage_kind: FieldStorageKind::FastConstrainedI32.as_u8(),
            is_optional: 0,
            opt_value_offset: 0,
            aux: (-1000i32) as u32,
        },
        FieldLayoutEntry {
            offset: offset_of!(FastPrimAperSeq, opt_big) as u32,
            type_id: TypeId::INVALID,
            storage_kind: FieldStorageKind::InlineBytes.as_u8(),
            is_optional: 1,
            opt_value_offset: AsnOpt::<[u8; 64]>::VALUE_OFFSET as u16,
            aux: 64,
        },
    ];

    // 2. `BitWindowRun` + `SeqOfTableStruct` (including ZST element struct & extensible length).
    #[repr(C)]
    #[derive(Copy, Clone, Debug, PartialEq, Eq)]
    struct WindowElem {
        flag: bool,
        small_u8: u8, // 0..=5 (3 bits, CHECK_RANGE max_raw = 5)
        neg_i16: i16, // -140..=-44 (7 bits, CHECK_RANGE max_raw = 96)
        bits4: u8,    // 4 bits
    }

    #[repr(C)]
    #[derive(Copy, Clone, Debug, PartialEq, Eq)]
    struct EmptyZstElem {}

    #[repr(C)]
    #[derive(Copy, Clone, Debug, PartialEq, Eq)]
    struct AllOptSparse {
        a: AsnOpt<u8>,
        b: AsnOpt<u8>,
    }

    #[repr(C)]
    #[derive(Copy, Clone, Debug, PartialEq, Eq)]
    struct ContainerAperSeq<'a> {
        win: WindowElem,
        items: &'a [WindowElem],
        zsts: &'a [EmptyZstElem],
        sparse: AllOptSparse,
    }

    let bw_slots = [
        BitWindowSlot {
            byte_offset: offset_of!(WindowElem, flag) as u32,
            lb: 0,
            max_raw: 1,
            bit_shift: 14,
            bit_width: 1,
            storage_kind: BitWindowSlotKind::Bool.as_u8(),
            flags: BitWindowSlotFlags::NONE,
        },
        BitWindowSlot {
            byte_offset: offset_of!(WindowElem, small_u8) as u32,
            lb: 0,
            max_raw: 5,
            bit_shift: 11,
            bit_width: 3,
            storage_kind: BitWindowSlotKind::U8.as_u8(),
            flags: BitWindowSlotFlags::CHECK_RANGE,
        },
        BitWindowSlot {
            byte_offset: offset_of!(WindowElem, neg_i16) as u32,
            lb: -140,
            max_raw: 96,
            bit_shift: 4,
            bit_width: 7,
            storage_kind: BitWindowSlotKind::I16.as_u8(),
            flags: BitWindowSlotFlags::CHECK_RANGE,
        },
        BitWindowSlot {
            byte_offset: offset_of!(WindowElem, bits4) as u32,
            lb: 0,
            max_raw: 15,
            bit_shift: 0,
            bit_width: 4,
            storage_kind: BitWindowSlotKind::U8.as_u8(),
            flags: BitWindowSlotFlags::NONE,
        },
    ];
    let bw_runs = [BitWindowRunDesc {
        slots_start: 0,
        slot_count: 4,
        total_bits: 15,
        _pad: 0,
    }];
    let seq_of_tables = [
        // 0: extensible SIZE(1..2, ...) OF WindowElem
        SeqOfTableDesc {
            elem_struct_idx: 1,
            flags: SeqOfTableFlags::EXTENSIBLE,
            _pad: 0,
            lb: 1,
            ub: 2,
        },
        // 1: SIZE(0..4) OF EmptyZstElem
        SeqOfTableDesc {
            elem_struct_idx: 2,
            flags: SeqOfTableFlags::NONE,
            _pad: 0,
            lb: 0,
            ub: 4,
        },
    ];

    let mut all_fields = Vec::new();
    all_fields.extend_from_slice(&fast_fields); // 0..17
    let win_start = all_fields.len() as u32;
    all_fields.push(FieldLayoutEntry {
        offset: 0,
        type_id: TypeId::INVALID,
        storage_kind: FieldStorageKind::BitWindowRun.as_u8(),
        is_optional: 0,
        opt_value_offset: 0,
        aux: 0,
    });
    let zst_start = all_fields.len() as u32;
    // EmptyZstElem has 0 fields.
    let sparse_start = all_fields.len() as u32;
    all_fields.push(FieldLayoutEntry {
        offset: offset_of!(AllOptSparse, a) as u32,
        type_id: TypeId::new(10),
        storage_kind: FieldStorageKind::FastConstrainedU8.as_u8(),
        is_optional: 1,
        opt_value_offset: AsnOpt::<u8>::VALUE_OFFSET as u16,
        aux: 0,
    });
    all_fields.push(FieldLayoutEntry {
        offset: offset_of!(AllOptSparse, b) as u32,
        type_id: TypeId::new(10),
        storage_kind: FieldStorageKind::FastConstrainedU8.as_u8(),
        is_optional: 1,
        opt_value_offset: AsnOpt::<u8>::VALUE_OFFSET as u16,
        aux: 0,
    });
    let cont_start = all_fields.len() as u32;
    all_fields.push(FieldLayoutEntry {
        offset: offset_of!(ContainerAperSeq<'_>, win) as u32,
        type_id: TypeId::INVALID,
        storage_kind: FieldStorageKind::NestedSeq.as_u8(),
        is_optional: 0,
        opt_value_offset: 0,
        aux: 1,
    });
    all_fields.push(FieldLayoutEntry {
        offset: offset_of!(ContainerAperSeq<'_>, items) as u32,
        type_id: TypeId::INVALID,
        storage_kind: FieldStorageKind::SeqOfTableStruct.as_u8(),
        is_optional: 0,
        opt_value_offset: 0,
        aux: 0,
    });
    all_fields.push(FieldLayoutEntry {
        offset: offset_of!(ContainerAperSeq<'_>, zsts) as u32,
        type_id: TypeId::INVALID,
        storage_kind: FieldStorageKind::SeqOfTableStruct.as_u8(),
        is_optional: 0,
        opt_value_offset: 0,
        aux: 1,
    });
    all_fields.push(FieldLayoutEntry {
        offset: offset_of!(ContainerAperSeq<'_>, sparse) as u32,
        type_id: TypeId::INVALID,
        storage_kind: FieldStorageKind::NestedSeq.as_u8(),
        is_optional: 0,
        opt_value_offset: 0,
        aux: 3,
    });

    let structs = [
        // 0: FastPrimAperSeq
        StructLayout {
            type_id: TypeId::new(0),
            fields_start: 0,
            field_count: fast_fields.len() as u16,
            struct_align: align_of::<FastPrimAperSeq>() as u16,
            struct_size: size_of::<FastPrimAperSeq>() as u32,
            ext_desc_idx: NO_EXT_DESC,
            _pad: 0,
        },
        // 1: WindowElem
        StructLayout {
            type_id: TypeId::new(1),
            fields_start: win_start,
            field_count: 1,
            struct_align: align_of::<WindowElem>() as u16,
            struct_size: size_of::<WindowElem>() as u32,
            ext_desc_idx: NO_EXT_DESC,
            _pad: 0,
        },
        // 2: EmptyZstElem
        StructLayout {
            type_id: TypeId::new(1),
            fields_start: zst_start,
            field_count: 0,
            struct_align: align_of::<EmptyZstElem>() as u16,
            struct_size: size_of::<EmptyZstElem>() as u32,
            ext_desc_idx: NO_EXT_DESC,
            _pad: 0,
        },
        // 3: AllOptSparse
        StructLayout {
            type_id: TypeId::new(2),
            fields_start: sparse_start,
            field_count: 2,
            struct_align: align_of::<AllOptSparse>() as u16,
            struct_size: size_of::<AllOptSparse>() as u32,
            ext_desc_idx: NO_EXT_DESC,
            _pad: 0,
        },
        // 4: ContainerAperSeq
        StructLayout {
            type_id: TypeId::new(1),
            fields_start: cont_start,
            field_count: 4,
            struct_align: align_of::<ContainerAperSeq<'_>>() as u16,
            struct_size: size_of::<ContainerAperSeq<'_>>() as u32,
            ext_desc_idx: NO_EXT_DESC,
            _pad: 0,
        },
    ];

    let schema = AperTableSchema {
        ir: IrTables {
            aper_types: &aper_types,
            ..IrTables::empty()
        },
        structs: &structs,
        fields: &all_fields,
        custom_codecs: &[],
        custom_meta: &[],
        custom_decode_dispatch: None,
        custom_encode_dispatch: None,
        bit_window_runs: &bw_runs,
        bit_window_slots: &bw_slots,
        seq_of_tables: &seq_of_tables,
        struct_exts: &[],
        ext_items: &[],
        choices: &[],
        ioc_tables: &[],
        ioc_keys_u16: &[],
        ioc_keys_i64: &[],
        flat_ie: AperFlatIeTables::EMPTY,
    };

    // Test 1: FastPrimAperSeq with absent `opt_big` into dirty `0xDD` memory!
    let fp_sample = FastPrimAperSeq {
        flag: true,
        tac2: [0x12, 0x34],
        plmn3: [0x00, 0xF1, 0x10],
        enum8: 4,
        enum16: 299,
        enum32: 6,
        bits8: 0b1_0110,
        bits16: 0xABC,
        bits32: 0xF_1234,
        bits64: 0xAB_CDEF_0123,
        cu8: 209,
        cu16: 0xCAFE,
        cu32: 777_777,
        ci8: -49,
        ci16: -44,
        ci32: -1000,
        opt_big: AsnOpt::none(),
    };

    let mut wire_checked = [0u8; 128];
    let mut wire_trusted = [0u8; 128];
    let mut pred = OpenTypeLenPredictor::new();
    let mut wc = BitWriter::new(&mut wire_checked);
    let mut wt = BitWriter::new(&mut wire_trusted);
    // SAFETY: `schema.structs[0]` matches `FastPrimAperSeq` exactly.
    unsafe {
        encode_struct(&mut wc, &mut pred, &schema, 0, &fp_sample).unwrap();
        encode_struct_trusted(&mut wt, &mut pred, &schema, 0, &fp_sample).unwrap();
    }
    let enc_c = finish_aper_pdu(&mut wc).unwrap();
    let enc_t = finish_aper_pdu(&mut wt).unwrap();
    assert_eq!(enc_c, enc_t);

    // Decode into explicitly 0xDD-poisoned memory via `decode_struct_into_trusted`:
    // verify `AsnOpt::None` tag is written `0u8`, payload stays untouched `0xDD`, and value matches `decode_struct`!
    let mut dirty = MaybeUninit::<FastPrimAperSeq>::uninit();
    let dirty_ptr = dirty.as_mut_ptr().cast::<u8>();
    let mut arena_mem = [0u8; 512];
    let mut arena = BumpArena::new(&mut arena_mem);
    // SAFETY: `dirty` has exact size/align of `FastPrimAperSeq`; `0xDD` simulates uninit garbage.
    let dec_dirty: FastPrimAperSeq = unsafe {
        core::ptr::write_bytes(dirty_ptr, 0xDD, size_of::<FastPrimAperSeq>());
        decode_struct_into_trusted(&mut BitReader::new(enc_t), &mut arena, &schema, 0, dirty_ptr, 0)
            .unwrap();
        let opt_payload_first = *dirty_ptr
            .add(offset_of!(FastPrimAperSeq, opt_big) + AsnOpt::<[u8; 64]>::VALUE_OFFSET);
        assert_eq!(opt_payload_first, 0xDD);
        dirty.assume_init()
    };
    // SAFETY: `schema.structs[0]` matches `FastPrimAperSeq` exactly.
    let dec_checked: FastPrimAperSeq = unsafe {
        decode_struct(&mut BitReader::new(enc_c), &mut arena, &schema, 0).unwrap()
    };
    // SAFETY: `schema.structs[0]` matches `FastPrimAperSeq` exactly.
    let dec_trusted: FastPrimAperSeq = unsafe {
        decode_struct_trusted(&mut BitReader::new(enc_t), &mut arena, &schema, 0).unwrap()
    };
    assert_eq!(dec_dirty, fp_sample);
    assert_eq!(dec_checked, fp_sample);
    assert_eq!(dec_trusted, fp_sample);

    // Test 2: Out-of-range fast constrained int & enum rejection.
    let mut bad_fp = fp_sample;
    bad_fp.ci16 = -43; // > -44
    let mut err_buf = [0u8; 128];
    // SAFETY: `schema.structs[0]` matches `FastPrimAperSeq`.
    let bad_int_res = unsafe {
        encode_struct_trusted(&mut BitWriter::new(&mut err_buf), &mut pred, &schema, 0, &bad_fp)
    };
    assert_eq!(bad_int_res, Err(CodecError::InvalidConstraint));
    let mut bad_enum_fp = fp_sample;
    bad_enum_fp.enum8 = 5; // >= root_count(5)
    // SAFETY: `schema.structs[0]` matches `FastPrimAperSeq`.
    let bad_enum_res = unsafe {
        encode_struct_trusted(
            &mut BitWriter::new(&mut err_buf),
            &mut pred,
            &schema,
            0,
            &bad_enum_fp,
        )
    };
    assert_eq!(bad_enum_res, Err(CodecError::InvalidEnumIndex));

    // Test 3: `BitWindowRun` + `SeqOfTableStruct` (empty, root, extensible, ZST, OOM) + sparse `AllOptSparse`.
    let w1 = WindowElem {
        flag: true,
        small_u8: 5,
        neg_i16: -44,
        bits4: 0b1010,
    };
    let w2 = WindowElem {
        flag: false,
        small_u8: 0,
        neg_i16: -140,
        bits4: 0b0101,
    };
    let w3 = WindowElem {
        flag: true,
        small_u8: 3,
        neg_i16: -90,
        bits4: 0b1111,
    };
    let zst_arr = [EmptyZstElem {}, EmptyZstElem {}, EmptyZstElem {}];
    let items_3 = [w1, w2, w3];

    for sample in [
        // Root count=1, ZST count=0, all-optional absent
        ContainerAperSeq {
            win: w1,
            items: &items_3[..1],
            zsts: &[],
            sparse: AllOptSparse {
                a: AsnOpt::none(),
                b: AsnOpt::none(),
            },
        },
        // Extensible count=0 (out of 1..2 root!), ZST count=3, sparse second-only present
        ContainerAperSeq {
            win: w2,
            items: &[],
            zsts: &zst_arr,
            sparse: AllOptSparse {
                a: AsnOpt::none(),
                b: AsnOpt::some(7),
            },
        },
        // Extensible count=3 (out of 1..2 root!), ZST count=1, both optional present
        ContainerAperSeq {
            win: w3,
            items: &items_3,
            zsts: &zst_arr[..1],
            sparse: AllOptSparse {
                a: AsnOpt::some(2),
                b: AsnOpt::some(9),
            },
        },
    ] {
        let mut bc = [0u8; 128];
        let mut bt = [0u8; 128];
        let mut wc = BitWriter::new(&mut bc);
        let mut wt = BitWriter::new(&mut bt);
        // SAFETY: `schema.structs[4]` matches `ContainerAperSeq<'_>` exactly.
        unsafe {
            encode_struct(&mut wc, &mut pred, &schema, 4, &sample).unwrap();
            encode_struct_trusted(&mut wt, &mut pred, &schema, 4, &sample).unwrap();
        }
        let ec = finish_aper_pdu(&mut wc).unwrap();
        let et = finish_aper_pdu(&mut wt).unwrap();
        assert_eq!(ec, et);

        let mut am1 = [0u8; 512];
        let mut a1 = BumpArena::new(&mut am1);
        let mut am2 = [0u8; 512];
        let mut a2 = BumpArena::new(&mut am2);
        // SAFETY: `schema.structs[4]` matches `ContainerAperSeq<'a>`.
        let dc: ContainerAperSeq<'_> =
            unsafe { decode_struct(&mut BitReader::new(ec), &mut a1, &schema, 4).unwrap() };
        // SAFETY: `schema.structs[4]` matches `ContainerAperSeq<'a>`.
        let dt: ContainerAperSeq<'_> = unsafe {
            decode_struct_trusted(&mut BitReader::new(et), &mut a2, &schema, 4).unwrap()
        };
        assert_eq!(dc, sample);
        assert_eq!(dt, sample);
    }

    // Test 4: `BitWindowRun` out-of-range rejection on decode (`small_u8 = 6 > max_raw 5`).
    let mut bad_win_buf = [0u8; 4];
    let mut bww = BitWriter::new(&mut bad_win_buf);
    // flag=1 (bit14), small_u8=6 (bits 13..11 -> INVALID > 5), neg_i16 raw=0, bits4=0
    bww.write_bits((1u64 << 14) | (6u64 << 11), 15).unwrap();
    let bad_win_wire = finish_aper_pdu(&mut bww).unwrap();
    // SAFETY: `schema.structs[1]` matches `WindowElem`.
    let bad_win_res: Result<WindowElem, CodecError> = unsafe {
        decode_struct_trusted(&mut BitReader::new(bad_win_wire), &mut arena, &schema, 1)
    };
    assert_eq!(bad_win_res, Err(CodecError::InvalidConstraint));

    // Test 5: `SeqOfTableStruct` ArenaOom check on tiny 4-byte arena when decoding 3 `WindowElem`s.
    let big_sample = ContainerAperSeq {
        win: w1,
        items: &items_3,
        zsts: &[],
        sparse: AllOptSparse {
            a: AsnOpt::none(),
            b: AsnOpt::none(),
        },
    };
    let mut oom_wire_buf = [0u8; 64];
    let mut ow = BitWriter::new(&mut oom_wire_buf);
    // SAFETY: `schema.structs[4]` matches `ContainerAperSeq<'_>`.
    unsafe { encode_struct_trusted(&mut ow, &mut pred, &schema, 4, &big_sample).unwrap() };
    let oom_wire = finish_aper_pdu(&mut ow).unwrap();
    let mut tiny_arena_mem = [0u8; 4];
    let mut tiny_arena = BumpArena::new(&mut tiny_arena_mem);
    // SAFETY: `schema.structs[4]` matches `ContainerAperSeq<'a>`.
    let oom_res: Result<ContainerAperSeq<'_>, CodecError> = unsafe {
        decode_struct_trusted(&mut BitReader::new(oom_wire), &mut tiny_arena, &schema, 4)
    };
    assert_eq!(oom_res, Err(CodecError::ArenaOom));
}

