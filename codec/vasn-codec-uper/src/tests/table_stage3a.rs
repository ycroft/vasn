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
fn tier0_uper_open_type_slice_custom_dispatch_and_zst_asn_opt() {
    // Standalone 1-byte struct containing ONLY `AsnOpt<()>` (tests `val_off == struct_size == 1`).
    #[repr(C)]
    #[derive(Copy, Clone, Debug, PartialEq, Eq)]
    struct OnlyOptNull {
        opt_null: AsnOpt<()>,
    }
    assert_eq!(size_of::<OnlyOptNull>(), 1);
    assert_eq!(align_of::<OnlyOptNull>(), 1);
    assert_eq!(AsnOpt::<()>::VALUE_OFFSET, 1);

    #[repr(C)]
    #[derive(Copy, Clone, Debug, PartialEq, Eq)]
    struct DispatchUperSeq<'a> {
        flag: bool,
        raw_open: &'a [u8],
        opt_open: AsnOpt<&'a [u8]>,
        list_u16: &'a [u16],
        opt_null: AsnOpt<()>,
    }

    /// Index-dispatched custom decoder: idx 0 = `&'a [u16]` (2-bit len + 10-bit elements).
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
            0 => {
                let count = decode_length_constrained(reader, 1, 4)?;
                let slice = decode_batch_constrained_u16(reader, arena, count, 0, 1024)?;
                // SAFETY: Table engine validated `dst` for `&'a [u16]`.
                unsafe { custom_write(dst, slice) };
                Ok(())
            }
            _ => Err(CodecError::InvalidLayout),
        }
    }

    /// Index-dispatched custom encoder: idx 0 = `&[u16]`.
    ///
    /// # Safety
    /// `src` must satisfy the `(field_size, field_align)` contract in `custom_meta[idx]`.
    unsafe fn dispatch_encode(
        idx: u16,
        writer: &mut BitWriter<'_>,
        _predictor: &mut OpenTypeLenPredictor,
        src: *const u8,
    ) -> Result<(), CodecError> {
        match idx {
            0 => {
                // SAFETY: Table engine validated `src` points to an initialized `&[u16]`.
                let slice: &&[u16] = unsafe { custom_read_ref(src) };
                encode_length_constrained(writer, 1, 4, slice.len())?;
                encode_batch_constrained_u16(writer, slice, 0, 1024)
            }
            _ => Err(CodecError::InvalidLayout),
        }
    }

    let t_bool = UperTypeDesc::new_primitive(TypeKind::Boolean, UperRegime::None);
    let t_null = UperTypeDesc::new_primitive(TypeKind::Null, UperRegime::None);
    let t_seq = UperTypeDesc::new_primitive(TypeKind::Sequence, UperRegime::None);
    let uper_types = [t_bool, t_null, t_seq];

    let fields = [
        // Struct 0: OnlyOptNull
        FieldLayoutEntry::optional(
            offset_of!(OnlyOptNull, opt_null),
            AsnOpt::<()>::VALUE_OFFSET,
            TypeId::new(1),
            FieldStorageKind::Null,
            align_of::<()>(),
            0,
        ),
        // Struct 1: DispatchUperSeq
        FieldLayoutEntry::mandatory(
            offset_of!(DispatchUperSeq<'_>, flag),
            TypeId::new(0),
            FieldStorageKind::Bool,
            align_of::<bool>(),
            0,
        ),
        FieldLayoutEntry::mandatory(
            offset_of!(DispatchUperSeq<'_>, raw_open),
            TypeId::INVALID,
            FieldStorageKind::OpenTypeSlice,
            align_of::<&[u8]>(),
            0,
        ),
        FieldLayoutEntry::optional(
            offset_of!(DispatchUperSeq<'_>, opt_open),
            AsnOpt::<&[u8]>::VALUE_OFFSET,
            TypeId::INVALID,
            FieldStorageKind::OpenTypeSlice,
            align_of::<&[u8]>(),
            0,
        ),
        FieldLayoutEntry::mandatory(
            offset_of!(DispatchUperSeq<'_>, list_u16),
            TypeId::INVALID,
            FieldStorageKind::Custom,
            align_of::<&[u16]>(),
            0,
        ),
        FieldLayoutEntry::optional(
            offset_of!(DispatchUperSeq<'_>, opt_null),
            AsnOpt::<()>::VALUE_OFFSET,
            TypeId::new(1),
            FieldStorageKind::Null,
            align_of::<()>(),
            0,
        ),
    ];

    let structs = [
        StructLayout {
            type_id: TypeId::new(2),
            fields_start: 0,
            root_field_count: 1,
            preamble_bits: 1,
            struct_size: size_of::<OnlyOptNull>() as u16,
            struct_align: align_of::<OnlyOptNull>() as u8,
            flags: StructLayoutFlags::NONE,
            ext_desc_idx: NO_EXT_DESC,
            _pad: 0,
        },
        StructLayout {
            type_id: TypeId::new(2),
            fields_start: 1,
            root_field_count: 5,
            preamble_bits: 2,
            struct_size: size_of::<DispatchUperSeq<'_>>() as u16,
            struct_align: align_of::<DispatchUperSeq<'_>>() as u8,
            flags: StructLayoutFlags::NONE,
            ext_desc_idx: NO_EXT_DESC,
            _pad: 0,
        },
    ];

    let custom_meta = [CustomCodecMeta {
        field_size: size_of::<&[u16]>() as u16,
        field_align: align_of::<&[u16]>() as u16,
    }];

    let schema = UperTableSchema {
        ir: IrTables {
            uper_types: &uper_types,
            ..IrTables::empty()
        },
        structs: &structs,
        fields: &fields,
        custom_meta: &custom_meta,
        custom_decode_dispatch: Some(dispatch_decode),
        custom_encode_dispatch: Some(dispatch_encode),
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

    // 1. Standalone 1-byte `OnlyOptNull` round-trip for both `None` and `Some(())`.
    for sample in [
        OnlyOptNull {
            opt_null: AsnOpt::none(),
        },
        OnlyOptNull {
            opt_null: AsnOpt::some(()),
        },
    ] {
        let mut wire = [0u8; 8];
        let mut w = BitWriter::new(&mut wire);
        let mut pred = OpenTypeLenPredictor::new();
        // SAFETY: `schema.structs[0]` matches `OnlyOptNull` exactly.
        unsafe { encode_struct(&mut w, &mut pred, &schema, 0, &sample) }.unwrap();
        let enc = finish_uper_pdu(&mut w).unwrap();

        let mut arena_mem = [0u8; 32];
        let mut arena = BumpArena::new(&mut arena_mem);
        let mut r = BitReader::new(enc);
        // SAFETY: `schema.structs[0]` matches `OnlyOptNull` exactly.
        let dec: OnlyOptNull =
            unsafe { decode_struct(&mut r, &mut arena, &schema, 0) }.unwrap();
        assert_eq!(dec, sample);
    }

    // 2. `OpenTypeSlice` + `custom_decode_dispatch` / `custom_encode_dispatch` at unaligned offsets.
    for sample in [
        DispatchUperSeq {
            flag: true,
            raw_open: &[0xDE, 0xAD, 0xBE, 0xEF],
            opt_open: AsnOpt::some(&[0x11, 0x22, 0x33]),
            list_u16: &[7, 512, 1023],
            opt_null: AsnOpt::some(()),
        },
        DispatchUperSeq {
            flag: false,
            raw_open: &[0x99],
            opt_open: AsnOpt::none(),
            list_u16: &[42],
            opt_null: AsnOpt::none(),
        },
    ] {
        let mut wire = [0u8; 64];
        let mut w = BitWriter::new(&mut wire);
        let mut pred = OpenTypeLenPredictor::new();
        // Start at an unaligned 3-bit prefix to verify UPER OpenTypeSlice unaligned coding!
        w.write_bits(0b101, 3).unwrap();
        // SAFETY: `schema.structs[1]` matches `DispatchUperSeq<'_>` exactly.
        unsafe { encode_struct(&mut w, &mut pred, &schema, 1, &sample) }.unwrap();
        let enc = finish_uper_pdu(&mut w).unwrap();

        let mut arena_mem = [0u8; 256];
        let mut arena = BumpArena::new(&mut arena_mem);
        let mut r = BitReader::new(enc);
        assert_eq!(r.read_bits(3).unwrap(), 0b101);
        // SAFETY: `schema.structs[1]` matches `DispatchUperSeq<'a>` with `'a` from `enc`/`arena`.
        let dec: DispatchUperSeq<'_> =
            unsafe { decode_struct(&mut r, &mut arena, &schema, 1) }.unwrap();
        assert_eq!(dec, sample);
    }

    // 3. Negative check: invalid `custom_meta` rejects BEFORE calling dispatch fn.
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
    struct SmallUperHolder {
        v: u16,
    }
    let bad_fields = [FieldLayoutEntry::mandatory(
        offset_of!(SmallUperHolder, v),
        TypeId::INVALID,
        FieldStorageKind::Custom,
        align_of::<u16>(),
        0,
    )];
    let bad_structs = [StructLayout {
        type_id: TypeId::new(2),
        fields_start: 0,
        root_field_count: 1,
        preamble_bits: 0,
        struct_size: size_of::<SmallUperHolder>() as u16,
        struct_align: align_of::<SmallUperHolder>() as u8,
        flags: StructLayoutFlags::NONE,
        ext_desc_idx: NO_EXT_DESC,
        _pad: 0,
    }];
    let bad_meta = [CustomCodecMeta {
        field_size: 8, // exceeds `size_of::<SmallUperHolder>()`
        field_align: 2,
    }];
    let bad_schema = UperTableSchema {
        ir: IrTables {
            uper_types: &uper_types,
            ..IrTables::empty()
        },
        structs: &bad_structs,
        fields: &bad_fields,
        custom_meta: &bad_meta,
        custom_decode_dispatch: Some(panic_dispatch_dec),
        custom_encode_dispatch: Some(panic_dispatch_enc),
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

    let mut arena_mem = [0u8; 32];
    let mut arena = BumpArena::new(&mut arena_mem);
    // SAFETY: `validate_field_offsets` rejects `bad_meta` before calling `panic_dispatch_dec`.
    let bad_dec: Result<SmallUperHolder, CodecError> =
        unsafe { decode_struct(&mut BitReader::new(&[0u8; 4]), &mut arena, &bad_schema, 0) };
    assert_eq!(bad_dec, Err(CodecError::InvalidLayout));

    let mut out = [0u8; 8];
    let mut pred = OpenTypeLenPredictor::new();
    // SAFETY: `validate_field_offsets` rejects `bad_meta` before calling `panic_dispatch_enc`.
    let bad_enc = unsafe {
        encode_struct(
            &mut BitWriter::new(&mut out),
            &mut pred,
            &bad_schema,
            0,
            &SmallUperHolder { v: 7 },
        )
    };
    assert_eq!(bad_enc, Err(CodecError::InvalidLayout));
}

#[test]
fn stage3a_uper_trusted_fast_primitives_bit_window_seq_of_and_batch_int() {
    use core::mem::MaybeUninit;

    // 1. All fast inline primitives + dirty `0xDD` memory verification.
    #[repr(C)]
    #[derive(Copy, Clone, Debug, PartialEq, Eq)]
    struct FastPrimUperSeq {
        flag: bool,
        bytes3: [u8; 3],
        enum8: u8,
        enum16: u16,
        enum32: u32,
        bits8: u8,
        bits16: u16,
        bits32: u32,
        bits64: u64,
        cu8: u8,
        cu16: u16,
        cu32: u32,
        ci8: i8,   // -50..=50
        ci16: i16, // -140..=-44
        ci32: i32, // single value -1000..=-1000 (0 bits)
        opt_big: AsnOpt<[u8; 64]>,
    }

    // 2. `BitWindowRun`, `SeqOfTableStruct` (including ZST & extensible), and `BatchConstrainedInt`.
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
    struct BatchAndContainerSeq<'a> {
        win: WindowElem,
        items: &'a [WindowElem],
        zsts: &'a [EmptyZstElem],
        batch_u8: &'a [u8],
        batch_u16: &'a [u16],
        batch_i8: &'a [i8],
        batch_i16: &'a [i16],
        sparse: AllOptSparse,
    }

    // Note: `ir` is completely EMPTY (`IrTables::empty()`), proving ZERO IR lookups!
    let mut t_bytes3 = UperTypeDesc::new_primitive(TypeKind::OctetString, UperRegime::FixedSize);
    t_bytes3.lb_or_aux = 3;
    t_bytes3.range_or_ub = 3;
    let mut t_bytes64 =
        UperTypeDesc::new_primitive(TypeKind::OctetString, UperRegime::FixedSize);
    t_bytes64.lb_or_aux = 64;
    t_bytes64.range_or_ub = 64;
    let t_bool = UperTypeDesc::new_primitive(TypeKind::Boolean, UperRegime::None);
    let uper_types = [t_bool, t_bytes3, t_bytes64];

    let fast_fields = [
        FieldLayoutEntry::mandatory(
            offset_of!(FastPrimUperSeq, flag),
            TypeId::new(0),
            FieldStorageKind::Bool,
            align_of::<bool>(),
            0,
        ),
        FieldLayoutEntry::mandatory(
            offset_of!(FastPrimUperSeq, bytes3),
            TypeId::new(1),
            FieldStorageKind::InlineBytes,
            1,
            3,
        ),
        FieldLayoutEntry::mandatory(
            offset_of!(FastPrimUperSeq, enum8),
            TypeId::INVALID,
            FieldStorageKind::FastRootEnumU8,
            align_of::<u8>(),
            5,
        ),
        FieldLayoutEntry::mandatory(
            offset_of!(FastPrimUperSeq, enum16),
            TypeId::INVALID,
            FieldStorageKind::FastRootEnumU16,
            align_of::<u16>(),
            300,
        ),
        FieldLayoutEntry::mandatory(
            offset_of!(FastPrimUperSeq, enum32),
            TypeId::INVALID,
            FieldStorageKind::FastRootEnumU32,
            align_of::<u32>(),
            7,
        ),
        FieldLayoutEntry::mandatory(
            offset_of!(FastPrimUperSeq, bits8),
            TypeId::INVALID,
            FieldStorageKind::FastFixedBitsU8,
            align_of::<u8>(),
            5,
        ),
        FieldLayoutEntry::mandatory(
            offset_of!(FastPrimUperSeq, bits16),
            TypeId::INVALID,
            FieldStorageKind::FastFixedBitsU16,
            align_of::<u16>(),
            12,
        ),
        FieldLayoutEntry::mandatory(
            offset_of!(FastPrimUperSeq, bits32),
            TypeId::INVALID,
            FieldStorageKind::FastFixedBitsU32,
            align_of::<u32>(),
            20,
        ),
        FieldLayoutEntry::mandatory(
            offset_of!(FastPrimUperSeq, bits64),
            TypeId::INVALID,
            FieldStorageKind::FastFixedBitsU64,
            align_of::<u64>(),
            39,
        ),
        FieldLayoutEntry::mandatory(
            offset_of!(FastPrimUperSeq, cu8),
            TypeId::new(200), // 10..=209
            FieldStorageKind::FastConstrainedU8,
            align_of::<u8>(),
            10u16,
        ),
        FieldLayoutEntry::mandatory(
            offset_of!(FastPrimUperSeq, cu16),
            TypeId::new(1024), // 0..=1023 (10 bits)
            FieldStorageKind::FastConstrainedU16,
            align_of::<u16>(),
            0u16,
        ),
        FieldLayoutEntry::mandatory(
            offset_of!(FastPrimUperSeq, cu32),
            TypeId::new(1_000_001), // 0..=1_000_000 (20 bits)
            FieldStorageKind::FastConstrainedU32,
            align_of::<u32>(),
            0u16,
        ),
        FieldLayoutEntry::mandatory(
            offset_of!(FastPrimUperSeq, ci8),
            TypeId::new(101), // -50..=50
            FieldStorageKind::FastConstrainedI8,
            align_of::<i8>(),
            (-50i16) as u16,
        ),
        FieldLayoutEntry::mandatory(
            offset_of!(FastPrimUperSeq, ci16),
            TypeId::new(97), // -140..=-44
            FieldStorageKind::FastConstrainedI16,
            align_of::<i16>(),
            (-140i16) as u16,
        ),
        FieldLayoutEntry::mandatory(
            offset_of!(FastPrimUperSeq, ci32),
            TypeId::new(1), // -1000..=-1000 (0 bits)
            FieldStorageKind::FastConstrainedI32,
            align_of::<i32>(),
            (-1000i16) as u16,
        ),
        FieldLayoutEntry::optional(
            offset_of!(FastPrimUperSeq, opt_big),
            AsnOpt::<[u8; 64]>::VALUE_OFFSET,
            TypeId::new(2),
            FieldStorageKind::InlineBytes,
            1,
            64,
        ),
    ];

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
    let batch_ints = [
        // 0: SEQUENCE (SIZE(0..16)) OF INTEGER (5..68) -> u8 (6 bits)
        BatchIntDesc {
            lb: 5,
            ub: 68,
            size_lb: 0,
            size_ub: 16,
            elem_bits: 6,
            elem_kind: BatchIntElemKind::U8.as_u8(),
            flags: BatchIntFlags::NONE,
            _pad: 0,
        },
        // 1: SEQUENCE (SIZE(1..32)) OF INTEGER (0..1023) -> u16 (10 bits)
        BatchIntDesc {
            lb: 0,
            ub: 1023,
            size_lb: 1,
            size_ub: 32,
            elem_bits: 10,
            elem_kind: BatchIntElemKind::U16.as_u8(),
            flags: BatchIntFlags::NONE,
            _pad: 0,
        },
        // 2: SEQUENCE (SIZE(0..8, ...)) OF INTEGER (-50..50) -> i8 (7 bits)
        BatchIntDesc {
            lb: -50,
            ub: 50,
            size_lb: 0,
            size_ub: 8,
            elem_bits: 7,
            elem_kind: BatchIntElemKind::I8.as_u8(),
            flags: BatchIntFlags::SIZE_EXTENSIBLE,
            _pad: 0,
        },
        // 3: SEQUENCE (SIZE(0..16)) OF INTEGER (-140..-44) -> i16 (7 bits)
        BatchIntDesc {
            lb: -140,
            ub: -44,
            size_lb: 0,
            size_ub: 16,
            elem_bits: 7,
            elem_kind: BatchIntElemKind::I16.as_u8(),
            flags: BatchIntFlags::NONE,
            _pad: 0,
        },
    ];

    let mut all_fields = Vec::new();
    all_fields.extend_from_slice(&fast_fields);
    let win_start = all_fields.len() as u32;
    all_fields.push(FieldLayoutEntry::mandatory(
        0,
        TypeId::INVALID,
        FieldStorageKind::BitWindowRun,
        1,
        0,
    ));
    let zst_start = all_fields.len() as u32;
    let sparse_start = all_fields.len() as u32;
    all_fields.push(FieldLayoutEntry::optional(
        offset_of!(AllOptSparse, a),
        AsnOpt::<u8>::VALUE_OFFSET,
        TypeId::new(10),
        FieldStorageKind::FastConstrainedU8,
        align_of::<u8>(),
        0,
    ));
    all_fields.push(FieldLayoutEntry::optional(
        offset_of!(AllOptSparse, b),
        AsnOpt::<u8>::VALUE_OFFSET,
        TypeId::new(10),
        FieldStorageKind::FastConstrainedU8,
        align_of::<u8>(),
        0,
    ));
    let cont_start = all_fields.len() as u32;
    all_fields.push(FieldLayoutEntry::mandatory(
        offset_of!(BatchAndContainerSeq<'_>, win),
        TypeId::INVALID,
        FieldStorageKind::NestedStruct,
        align_of::<WindowElem>(),
        1,
    ));
    all_fields.push(FieldLayoutEntry::mandatory(
        offset_of!(BatchAndContainerSeq<'_>, items),
        TypeId::INVALID,
        FieldStorageKind::SeqOfTableStruct,
        align_of::<&[WindowElem]>(),
        0,
    ));
    all_fields.push(FieldLayoutEntry::mandatory(
        offset_of!(BatchAndContainerSeq<'_>, zsts),
        TypeId::INVALID,
        FieldStorageKind::SeqOfTableStruct,
        align_of::<&[EmptyZstElem]>(),
        1,
    ));
    all_fields.push(FieldLayoutEntry::mandatory(
        offset_of!(BatchAndContainerSeq<'_>, batch_u8),
        TypeId::INVALID,
        FieldStorageKind::BatchConstrainedInt,
        align_of::<&[u8]>(),
        0,
    ));
    all_fields.push(FieldLayoutEntry::mandatory(
        offset_of!(BatchAndContainerSeq<'_>, batch_u16),
        TypeId::INVALID,
        FieldStorageKind::BatchConstrainedInt,
        align_of::<&[u16]>(),
        1,
    ));
    all_fields.push(FieldLayoutEntry::mandatory(
        offset_of!(BatchAndContainerSeq<'_>, batch_i8),
        TypeId::INVALID,
        FieldStorageKind::BatchConstrainedInt,
        align_of::<&[i8]>(),
        2,
    ));
    all_fields.push(FieldLayoutEntry::mandatory(
        offset_of!(BatchAndContainerSeq<'_>, batch_i16),
        TypeId::INVALID,
        FieldStorageKind::BatchConstrainedInt,
        align_of::<&[i16]>(),
        3,
    ));
    all_fields.push(FieldLayoutEntry::mandatory(
        offset_of!(BatchAndContainerSeq<'_>, sparse),
        TypeId::INVALID,
        FieldStorageKind::NestedStruct,
        align_of::<AllOptSparse>(),
        3,
    ));

    let structs = [
        // 0: FastPrimUperSeq
        StructLayout {
            type_id: TypeId::INVALID,
            fields_start: 0,
            root_field_count: fast_fields.len() as u16,
            preamble_bits: 1,
            struct_size: size_of::<FastPrimUperSeq>() as u16,
            struct_align: align_of::<FastPrimUperSeq>() as u8,
            flags: StructLayoutFlags::NONE,
            ext_desc_idx: NO_EXT_DESC,
            _pad: 0,
        },
        // 1: WindowElem
        StructLayout {
            type_id: TypeId::INVALID,
            fields_start: win_start,
            root_field_count: 1,
            preamble_bits: 0,
            struct_size: size_of::<WindowElem>() as u16,
            struct_align: align_of::<WindowElem>() as u8,
            flags: StructLayoutFlags::NONE,
            ext_desc_idx: NO_EXT_DESC,
            _pad: 0,
        },
        // 2: EmptyZstElem
        StructLayout {
            type_id: TypeId::INVALID,
            fields_start: zst_start,
            root_field_count: 0,
            preamble_bits: 0,
            struct_size: size_of::<EmptyZstElem>() as u16,
            struct_align: align_of::<EmptyZstElem>() as u8,
            flags: StructLayoutFlags::NONE,
            ext_desc_idx: NO_EXT_DESC,
            _pad: 0,
        },
        // 3: AllOptSparse
        StructLayout {
            type_id: TypeId::INVALID,
            fields_start: sparse_start,
            root_field_count: 2,
            preamble_bits: 2,
            struct_size: size_of::<AllOptSparse>() as u16,
            struct_align: align_of::<AllOptSparse>() as u8,
            flags: StructLayoutFlags::NONE,
            ext_desc_idx: NO_EXT_DESC,
            _pad: 0,
        },
        // 4: BatchAndContainerSeq
        StructLayout {
            type_id: TypeId::INVALID,
            fields_start: cont_start,
            root_field_count: 8,
            preamble_bits: 0,
            struct_size: size_of::<BatchAndContainerSeq<'_>>() as u16,
            struct_align: align_of::<BatchAndContainerSeq<'_>>() as u8,
            flags: StructLayoutFlags::NONE,
            ext_desc_idx: NO_EXT_DESC,
            _pad: 0,
        },
    ];

    let schema = UperTableSchema {
        ir: IrTables {
            uper_types: &uper_types,
            ..IrTables::empty()
        },
        structs: &structs,
        fields: &all_fields,
        custom_meta: &[],
        custom_decode_dispatch: None,
        custom_encode_dispatch: None,
        bit_window_runs: &bw_runs,
        bit_window_slots: &bw_slots,
        seq_of_tables: &seq_of_tables,
        batch_ints: &batch_ints,
        struct_exts: &[],
        ext_items: &[],
        choices: &[],
        ioc_tables: &[],
        ioc_keys_u16: &[],
        ioc_keys_i64: &[],
    };

    // Test 1: FastPrimUperSeq with dirty 0xDD stack memory and absent `opt_big`.
    let fp_sample = FastPrimUperSeq {
        flag: true,
        bytes3: [0x00, 0xF1, 0x10],
        enum8: 4,
        enum16: 299,
        enum32: 6,
        bits8: 0b1_0110,
        bits16: 0xABC,
        bits32: 0xF_1234,
        bits64: 0x2A_5566_7888,
        cu8: 209,
        cu16: 1023,
        cu32: 777_777,
        ci8: -49,
        ci16: -44,
        ci32: -1000,
        opt_big: AsnOpt::none(),
    };

    let mut bc = [0u8; 128];
    let mut bt = [0u8; 128];
    let mut pred = OpenTypeLenPredictor::new();
    let mut wc = BitWriter::new(&mut bc);
    let mut wt = BitWriter::new(&mut bt);
    // SAFETY: `schema.structs[0]` matches `FastPrimUperSeq` exactly.
    unsafe {
        encode_struct(&mut wc, &mut pred, &schema, 0, &fp_sample).unwrap();
        encode_struct_trusted(&mut wt, &mut pred, &schema, 0, &fp_sample).unwrap();
    }
    let ec = finish_uper_pdu(&mut wc).unwrap();
    let et = finish_uper_pdu(&mut wt).unwrap();
    assert_eq!(ec, et);

    let mut dirty = MaybeUninit::<FastPrimUperSeq>::uninit();
    let dirty_ptr = dirty.as_mut_ptr().cast::<u8>();
    let mut arena_mem = [0u8; 1024];
    let mut arena = BumpArena::new(&mut arena_mem);
    // SAFETY: `dirty` has exact size/align of `FastPrimUperSeq`; `0xDD` simulates uninit garbage.
    let dec_dirty: FastPrimUperSeq = unsafe {
        core::ptr::write_bytes(dirty_ptr, 0xDD, size_of::<FastPrimUperSeq>());
        decode_struct_into_trusted(&mut BitReader::new(et), &mut arena, &schema, 0, dirty_ptr, 0)
            .unwrap();
        let opt_payload_first = *dirty_ptr
            .add(offset_of!(FastPrimUperSeq, opt_big) + AsnOpt::<[u8; 64]>::VALUE_OFFSET);
        assert_eq!(opt_payload_first, 0xDD);
        dirty.assume_init()
    };
    // SAFETY: `schema.structs[0]` matches `FastPrimUperSeq` exactly.
    let dec_checked: FastPrimUperSeq =
        unsafe { decode_struct(&mut BitReader::new(ec), &mut arena, &schema, 0).unwrap() };
    // SAFETY: `schema.structs[0]` matches `FastPrimUperSeq` exactly.
    let dec_trusted: FastPrimUperSeq = unsafe {
        decode_struct_trusted(&mut BitReader::new(et), &mut arena, &schema, 0).unwrap()
    };
    assert_eq!(dec_dirty, fp_sample);
    assert_eq!(dec_checked, fp_sample);
    assert_eq!(dec_trusted, fp_sample);

    // Test 2: Out-of-range rejection on fast constrained int & enum.
    let mut bad_fp = fp_sample;
    bad_fp.ci16 = -43;
    let mut err_buf = [0u8; 128];
    // SAFETY: `schema.structs[0]` matches `FastPrimUperSeq`.
    let bad_int_res = unsafe {
        encode_struct_trusted(&mut BitWriter::new(&mut err_buf), &mut pred, &schema, 0, &bad_fp)
    };
    assert_eq!(bad_int_res, Err(CodecError::InvalidConstraint));
    let mut bad_enum = fp_sample;
    bad_enum.enum8 = 5;
    // SAFETY: `schema.structs[0]` matches `FastPrimUperSeq`.
    let bad_enum_res = unsafe {
        encode_struct_trusted(
            &mut BitWriter::new(&mut err_buf),
            &mut pred,
            &schema,
            0,
            &bad_enum,
        )
    };
    assert_eq!(bad_enum_res, Err(CodecError::InvalidEnumIndex));

    // Test 3: `BitWindowRun`, `SeqOfTableStruct` (empty, root, extensible, ZST), `BatchConstrainedInt` (u8, u16, i8, i16), and sparse `AllOptSparse`.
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
    let items_3 = [w1, w2, w3];
    let zsts_3 = [EmptyZstElem {}, EmptyZstElem {}, EmptyZstElem {}];
    let bu8 = [5u8, 12, 37, 68, 5, 67];
    let bu16 = [0u16, 17, 511, 1023, 42, 999, 128, 7];
    let bi8_ext = [-50i8, -1, 0, 1, 50, -25, 25, 10, -10, 49]; // 10 elements > ub=8 (extensible!)
    let bi16 = [-140i16, -100, -77, -44];

    for sample in [
        BatchAndContainerSeq {
            win: w1,
            items: &items_3[..1],
            zsts: &[],
            batch_u8: &[],
            batch_u16: &bu16[..1],
            batch_i8: &[],
            batch_i16: &[],
            sparse: AllOptSparse {
                a: AsnOpt::none(),
                b: AsnOpt::none(),
            },
        },
        BatchAndContainerSeq {
            win: w2,
            items: &items_3,
            zsts: &zsts_3,
            batch_u8: &bu8,
            batch_u16: &bu16,
            batch_i8: &bi8_ext,
            batch_i16: &bi16,
            sparse: AllOptSparse {
                a: AsnOpt::none(),
                b: AsnOpt::some(8),
            },
        },
    ] {
        let mut b1 = [0u8; 256];
        let mut b2 = [0u8; 256];
        let mut w_c = BitWriter::new(&mut b1);
        let mut w_t = BitWriter::new(&mut b2);
        // SAFETY: `schema.structs[4]` matches `BatchAndContainerSeq<'_>` exactly.
        unsafe {
            encode_struct(&mut w_c, &mut pred, &schema, 4, &sample).unwrap();
            encode_struct_trusted(&mut w_t, &mut pred, &schema, 4, &sample).unwrap();
        }
        let e_c = finish_uper_pdu(&mut w_c).unwrap();
        let e_t = finish_uper_pdu(&mut w_t).unwrap();
        assert_eq!(e_c, e_t);

        let mut am1 = [0u8; 1024];
        let mut a1 = BumpArena::new(&mut am1);
        let mut am2 = [0u8; 1024];
        let mut a2 = BumpArena::new(&mut am2);
        // SAFETY: `schema.structs[4]` matches `BatchAndContainerSeq<'a>`.
        let d_c: BatchAndContainerSeq<'_> =
            unsafe { decode_struct(&mut BitReader::new(e_c), &mut a1, &schema, 4).unwrap() };
        // SAFETY: `schema.structs[4]` matches `BatchAndContainerSeq<'a>`.
        let d_t: BatchAndContainerSeq<'_> = unsafe {
            decode_struct_trusted(&mut BitReader::new(e_t), &mut a2, &schema, 4).unwrap()
        };
        assert_eq!(d_c, sample);
        assert_eq!(d_t, sample);
    }

    // Test 4: Bit-exact parity of table `BatchConstrainedInt` vs unrolled `encode_batch_constrained_{u8,u16}`!
    #[repr(C)]
    struct OnlyBatch<'a> {
        u8s: &'a [u8],
        u16s: &'a [u16],
    }
    let ob_fields = [
        FieldLayoutEntry::mandatory(
            offset_of!(OnlyBatch<'_>, u8s),
            TypeId::INVALID,
            FieldStorageKind::BatchConstrainedInt,
            align_of::<&[u8]>(),
            0,
        ),
        FieldLayoutEntry::mandatory(
            offset_of!(OnlyBatch<'_>, u16s),
            TypeId::INVALID,
            FieldStorageKind::BatchConstrainedInt,
            align_of::<&[u16]>(),
            1,
        ),
    ];
    let ob_structs = [StructLayout {
        type_id: TypeId::INVALID,
        fields_start: 0,
        root_field_count: 2,
        preamble_bits: 0,
        struct_size: size_of::<OnlyBatch<'_>>() as u16,
        struct_align: align_of::<OnlyBatch<'_>>() as u8,
        flags: StructLayoutFlags::NONE,
        ext_desc_idx: NO_EXT_DESC,
        _pad: 0,
    }];
    let ob_schema = UperTableSchema {
        ir: IrTables::empty(),
        structs: &ob_structs,
        fields: &ob_fields,
        custom_meta: &[],
        custom_decode_dispatch: None,
        custom_encode_dispatch: None,
        bit_window_runs: &[],
        bit_window_slots: &[],
        seq_of_tables: &[],
        batch_ints: &batch_ints,
        struct_exts: &[],
        ext_items: &[],
        choices: &[],
        ioc_tables: &[],
        ioc_keys_u16: &[],
        ioc_keys_i64: &[],
    };
    let ob_sample = OnlyBatch {
        u8s: &bu8,
        u16s: &bu16,
    };
    let mut tbl_buf = [0u8; 64];
    let mut ref_buf = [0u8; 64];
    let mut w_tbl = BitWriter::new(&mut tbl_buf);
    let mut w_ref = BitWriter::new(&mut ref_buf);
    // SAFETY: `ob_schema.structs[0]` matches `OnlyBatch<'_>`.
    unsafe { encode_struct_trusted(&mut w_tbl, &mut pred, &ob_schema, 0, &ob_sample).unwrap() };
    encode_length_constrained(&mut w_ref, 0, 16, bu8.len()).unwrap();
    encode_batch_constrained_u8(&mut w_ref, &bu8, 5, 64).unwrap();
    encode_length_constrained(&mut w_ref, 1, 32, bu16.len()).unwrap();
    encode_batch_constrained_u16(&mut w_ref, &bu16, 0, 1024).unwrap();
    assert_eq!(
        finish_uper_pdu(&mut w_tbl).unwrap(),
        finish_uper_pdu(&mut w_ref).unwrap()
    );

    // Test 5: `BitWindowRun` out-of-range rejection on decode (`small_u8 = 6 > max_raw 5`).
    let mut bad_win_buf = [0u8; 4];
    let mut bww = BitWriter::new(&mut bad_win_buf);
    bww.write_bits((1u64 << 14) | (6u64 << 11), 15).unwrap();
    let bad_win_wire = finish_uper_pdu(&mut bww).unwrap();
    // SAFETY: `schema.structs[1]` matches `WindowElem`.
    let bad_win_res: Result<WindowElem, CodecError> = unsafe {
        decode_struct_trusted(&mut BitReader::new(bad_win_wire), &mut arena, &schema, 1)
    };
    assert_eq!(bad_win_res, Err(CodecError::InvalidConstraint));

    // Test 6: `SeqOfTableStruct` ArenaOom check on tiny 4-byte arena.
    let oom_sample = BatchAndContainerSeq {
        win: w1,
        items: &items_3,
        zsts: &[],
        batch_u8: &[],
        batch_u16: &bu16[..1],
        batch_i8: &[],
        batch_i16: &[],
        sparse: AllOptSparse {
            a: AsnOpt::none(),
            b: AsnOpt::none(),
        },
    };
    let mut oom_buf = [0u8; 64];
    let mut ow = BitWriter::new(&mut oom_buf);
    // SAFETY: `schema.structs[4]` matches `BatchAndContainerSeq<'_>`.
    unsafe { encode_struct_trusted(&mut ow, &mut pred, &schema, 4, &oom_sample).unwrap() };
    let oom_wire = finish_uper_pdu(&mut ow).unwrap();
    let mut tiny_mem = [0u8; 4];
    let mut tiny_arena = BumpArena::new(&mut tiny_mem);
    // SAFETY: `schema.structs[4]` matches `BatchAndContainerSeq<'a>`.
    let oom_res: Result<BatchAndContainerSeq<'_>, CodecError> = unsafe {
        decode_struct_trusted(&mut BitReader::new(oom_wire), &mut tiny_arena, &schema, 4)
    };
    assert_eq!(oom_res, Err(CodecError::ArenaOom));
}

#[test]
fn issue15_pr1_large_preamble_all_opt_zero_bit_enum_and_seq_of_hoisting() {
    use core::mem::{MaybeUninit, align_of, offset_of, size_of};
    use crate::table::{
        FieldLayoutEntry, FieldStorageKind, NO_EXT_DESC, SeqOfTableDesc, SeqOfTableFlags,
        StructLayout, StructLayoutFlags, UperTableSchema, decode_struct,
        decode_struct_into_trusted, decode_struct_trusted, encode_struct,
        encode_struct_from_trusted, encode_struct_trusted,
    };
    use vasn_ir::{IrTables, NO_PAYLOAD, TypeId, TypeKind, UperTypeDesc};
    use vasn_simd::MAX_NESTING_DEPTH;

    // 1. All-optional struct mixing 0-bit single-variant `FastRootEnumU8(aux=1)` with multi-variant
    //    enum and constrained int — exercises Fast Path 2a (bitmap==0), 2c (all-opt bitmap!=0),
    //    inline 0-bit enum fast path, and folded single-table `decode/encode_field_trusted`.
    #[repr(C)]
    #[derive(Copy, Clone, Debug, PartialEq, Eq)]
    struct AllOptZeroBit {
        z0: AsnOpt<u8>,   // FastRootEnumU8(aux=1) -> 0 wire bits
        z1: AsnOpt<u8>,   // FastRootEnumU8(aux=1) -> 0 wire bits
        e3: AsnOpt<u8>,   // FastRootEnumU8(aux=3) -> 2 wire bits
        ci: AsnOpt<u16>,  // FastConstrainedU16(lb=1, range=32) -> 5 wire bits
    }

    // 2. Mixed mandatory + optional struct with BOTH mandatory & optional 0-bit single-variant enums.
    #[repr(C)]
    #[derive(Copy, Clone, Debug, PartialEq, Eq)]
    struct MixedZeroBit {
        mand_z: u8,        // FastRootEnumU8(aux=1) mandatory -> 0 wire bits
        opt_z: AsnOpt<u8>, // FastRootEnumU8(aux=1) optional -> 0 wire bits
        mand_v: u8,        // FastConstrainedU8(lb=0, range=16) -> 4 wire bits
    }

    // 3. Large preamble struct (70 optional fields >= 64) exercising cold large-preamble decode/encode.
    #[repr(C)]
    #[derive(Copy, Clone, Debug, PartialEq, Eq)]
    struct LargePreamble70 {
        opts: [AsnOpt<u8>; 70],
    }

    // 4. Container holding `SEQUENCE OF MixedZeroBit` to exercise hoisted `SeqOfTableStruct`
    //    layout lookup & `MAX_NESTING_DEPTH` rejection.
    #[repr(C)]
    #[derive(Copy, Clone, Debug, PartialEq, Eq)]
    struct SeqOfMixed<'a> {
        items: &'a [MixedZeroBit],
    }

    let ir_types = [
        UperTypeDesc {
            lb_or_aux: 0,
            payload_start: NO_PAYLOAD,
            range_or_ub: 0,
            fixed_bit_width: 0,
            static_cap: 0,
            payload_count: 0,
            ext_count: 0,
            kind: TypeKind::Sequence.as_u8(),
            flags: 0,
            uper_regime: 0,
            bit_width: 0,
            _reserved: [0; 2],
            storage_repr: 0,
            preamble_bits: 4,
        },
        UperTypeDesc {
            lb_or_aux: 0,
            payload_start: NO_PAYLOAD,
            range_or_ub: 0,
            fixed_bit_width: 0,
            static_cap: 0,
            payload_count: 0,
            ext_count: 0,
            kind: TypeKind::Sequence.as_u8(),
            flags: 0,
            uper_regime: 0,
            bit_width: 0,
            _reserved: [0; 2],
            storage_repr: 0,
            preamble_bits: 1,
        },
        UperTypeDesc {
            lb_or_aux: 0,
            payload_start: NO_PAYLOAD,
            range_or_ub: 0,
            fixed_bit_width: 0,
            static_cap: 0,
            payload_count: 0,
            ext_count: 0,
            kind: TypeKind::Sequence.as_u8(),
            flags: 0,
            uper_regime: 0,
            bit_width: 0,
            _reserved: [0; 2],
            storage_repr: 0,
            preamble_bits: 70,
        },
        UperTypeDesc {
            lb_or_aux: 0,
            payload_start: NO_PAYLOAD,
            range_or_ub: 0,
            fixed_bit_width: 0,
            static_cap: 0,
            payload_count: 0,
            ext_count: 0,
            kind: TypeKind::Sequence.as_u8(),
            flags: 0,
            uper_regime: 0,
            bit_width: 0,
            _reserved: [0; 2],
            storage_repr: 0,
            preamble_bits: 0,
        },
    ];

    let mut fields: Vec<FieldLayoutEntry> = Vec::new();
    // Struct 0: AllOptZeroBit (fields 0..4)
    fields.push(FieldLayoutEntry::optional(
        offset_of!(AllOptZeroBit, z0),
        AsnOpt::<u8>::VALUE_OFFSET,
        TypeId::INVALID,
        FieldStorageKind::FastRootEnumU8,
        align_of::<AsnOpt<u8>>(),
        1,
    ));
    fields.push(FieldLayoutEntry::optional(
        offset_of!(AllOptZeroBit, z1),
        AsnOpt::<u8>::VALUE_OFFSET,
        TypeId::INVALID,
        FieldStorageKind::FastRootEnumU8,
        align_of::<AsnOpt<u8>>(),
        1,
    ));
    fields.push(FieldLayoutEntry::optional(
        offset_of!(AllOptZeroBit, e3),
        AsnOpt::<u8>::VALUE_OFFSET,
        TypeId::INVALID,
        FieldStorageKind::FastRootEnumU8,
        align_of::<AsnOpt<u8>>(),
        3,
    ));
    fields.push(FieldLayoutEntry::optional(
        offset_of!(AllOptZeroBit, ci),
        AsnOpt::<u16>::VALUE_OFFSET,
        TypeId(32),
        FieldStorageKind::FastConstrainedU16,
        align_of::<AsnOpt<u16>>(),
        1u16,
    ));

    // Struct 1: MixedZeroBit (fields 4..7)
    let s1_start = fields.len() as u32;
    fields.push(FieldLayoutEntry::mandatory(
        offset_of!(MixedZeroBit, mand_z),
        TypeId::INVALID,
        FieldStorageKind::FastRootEnumU8,
        align_of::<u8>(),
        1,
    ));
    fields.push(FieldLayoutEntry::optional(
        offset_of!(MixedZeroBit, opt_z),
        AsnOpt::<u8>::VALUE_OFFSET,
        TypeId::INVALID,
        FieldStorageKind::FastRootEnumU8,
        align_of::<AsnOpt<u8>>(),
        1,
    ));
    fields.push(FieldLayoutEntry::mandatory(
        offset_of!(MixedZeroBit, mand_v),
        TypeId(16),
        FieldStorageKind::FastConstrainedU8,
        align_of::<u8>(),
        0,
    ));

    // Struct 2: LargePreamble70 (fields 7..77)
    let s2_start = fields.len() as u32;
    let elem_stride = size_of::<AsnOpt<u8>>();
    for i in 0..70usize {
        fields.push(FieldLayoutEntry::optional(
            i * elem_stride,
            AsnOpt::<u8>::VALUE_OFFSET,
            TypeId(8),
            FieldStorageKind::FastConstrainedU8,
            align_of::<AsnOpt<u8>>(),
            0,
        ));
    }

    // Struct 3: SeqOfMixed (fields 77..78)
    let s3_start = fields.len() as u32;
    fields.push(FieldLayoutEntry::mandatory(
        offset_of!(SeqOfMixed<'_>, items),
        TypeId::INVALID,
        FieldStorageKind::SeqOfTableStruct,
        align_of::<&[MixedZeroBit]>(),
        0,
    ));

    let seq_of_tables = [SeqOfTableDesc {
        elem_struct_idx: 1,
        flags: SeqOfTableFlags::NONE,
        _pad: 0,
        lb: 0,
        ub: 16,
    }];
    let structs = [
        StructLayout {
            type_id: TypeId(0),
            fields_start: 0,
            root_field_count: 4,
            preamble_bits: 4,
            struct_size: size_of::<AllOptZeroBit>() as u16,
            struct_align: align_of::<AllOptZeroBit>() as u8,
            flags: StructLayoutFlags::NONE,
            ext_desc_idx: NO_EXT_DESC,
            _pad: 0,
        },
        StructLayout {
            type_id: TypeId(1),
            fields_start: s1_start,
            root_field_count: 3,
            preamble_bits: 1,
            struct_size: size_of::<MixedZeroBit>() as u16,
            struct_align: align_of::<MixedZeroBit>() as u8,
            flags: StructLayoutFlags::NONE,
            ext_desc_idx: NO_EXT_DESC,
            _pad: 0,
        },
        StructLayout {
            type_id: TypeId(2),
            fields_start: s2_start,
            root_field_count: 70,
            preamble_bits: 70,
            struct_size: size_of::<LargePreamble70>() as u16,
            struct_align: align_of::<LargePreamble70>() as u8,
            flags: StructLayoutFlags::EXTENSIBLE,
            ext_desc_idx: NO_EXT_DESC,
            _pad: 0,
        },
        StructLayout {
            type_id: TypeId(3),
            fields_start: s3_start,
            root_field_count: 1,
            preamble_bits: 0,
            struct_size: size_of::<SeqOfMixed<'_>>() as u16,
            struct_align: align_of::<SeqOfMixed<'_>>() as u8,
            flags: StructLayoutFlags::NONE,
            ext_desc_idx: NO_EXT_DESC,
            _pad: 0,
        },
    ];

    let schema = UperTableSchema {
        ir: IrTables {
            uper_types: &ir_types,
            ..IrTables::empty()
        },
        structs: &structs,
        fields: &fields,
        custom_meta: &[],
        custom_decode_dispatch: None,
        custom_encode_dispatch: None,
        bit_window_runs: &[],
        bit_window_slots: &[],
        seq_of_tables: &seq_of_tables,
        batch_ints: &[],
        struct_exts: &[],
        ext_items: &[],
        choices: &[],
        ioc_tables: &[],
        ioc_keys_u16: &[],
        ioc_keys_i64: &[],
    };
    let mut pred = OpenTypeLenPredictor::new();
    let mut arena_mem = [0u8; 4096];

    // Check 1: AllOptZeroBit across all-absent, zero-bit-only, partial, and all-present.
    for sample in [
        AllOptZeroBit {
            z0: AsnOpt::none(),
            z1: AsnOpt::none(),
            e3: AsnOpt::none(),
            ci: AsnOpt::none(),
        },
        AllOptZeroBit {
            z0: AsnOpt::some(0),
            z1: AsnOpt::some(0),
            e3: AsnOpt::none(),
            ci: AsnOpt::none(),
        },
        AllOptZeroBit {
            z0: AsnOpt::none(),
            z1: AsnOpt::some(0),
            e3: AsnOpt::some(2),
            ci: AsnOpt::some(19),
        },
        AllOptZeroBit {
            z0: AsnOpt::some(0),
            z1: AsnOpt::some(0),
            e3: AsnOpt::some(1),
            ci: AsnOpt::some(32),
        },
    ] {
        let mut bc = [0u8; 32];
        let mut bt = [0u8; 32];
        let mut wc = BitWriter::new(&mut bc);
        let mut wt = BitWriter::new(&mut bt);
        // SAFETY: `schema.structs[0]` matches `AllOptZeroBit`.
        unsafe {
            encode_struct(&mut wc, &mut pred, &schema, 0, &sample).unwrap();
            encode_struct_trusted(&mut wt, &mut pred, &schema, 0, &sample).unwrap();
        }
        let (ec, bits_c) = wc.finish_bit_len().unwrap();
        let (et, bits_t) = wt.finish_bit_len().unwrap();
        assert_eq!((bits_c, ec), (bits_t, et));

        // Decode into dirty uninit memory to prove 0-bit enum payload byte is explicitly written 0!
        let mut dirty = MaybeUninit::<AllOptZeroBit>::uninit();
        let mut arena = BumpArena::new(&mut arena_mem);
        // SAFETY: `dirty` has exact layout of `AllOptZeroBit`.
        let dec: AllOptZeroBit = unsafe {
            let p = dirty.as_mut_ptr().cast::<u8>();
            core::ptr::write_bytes(p, 0xCC, size_of::<AllOptZeroBit>());
            decode_struct_into_trusted(&mut BitReader::new(et), &mut arena, &schema, 0, p, 0)
                .unwrap();
            dirty.assume_init()
        };
        assert_eq!(dec, sample);
        // SAFETY: `schema.structs[0]` matches `AllOptZeroBit`.
        let dec_checked: AllOptZeroBit =
            unsafe { decode_struct(&mut BitReader::new(ec), &mut arena, &schema, 0).unwrap() };
        assert_eq!(dec_checked, sample);
    }

    // Check 2: MixedZeroBit + SeqOfMixed (empty & populated) + depth-exceeded guard.
    let mixed_items = [
        MixedZeroBit {
            mand_z: 0,
            opt_z: AsnOpt::none(),
            mand_v: 5,
        },
        MixedZeroBit {
            mand_z: 0,
            opt_z: AsnOpt::some(0),
            mand_v: 15,
        },
    ];
    for slice in [&mixed_items[..0], &mixed_items[..]] {
        let sample = SeqOfMixed { items: slice };
        let mut bc = [0u8; 32];
        let mut bt = [0u8; 32];
        let mut wc = BitWriter::new(&mut bc);
        let mut wt = BitWriter::new(&mut bt);
        // SAFETY: `schema.structs[3]` matches `SeqOfMixed`.
        unsafe {
            encode_struct(&mut wc, &mut pred, &schema, 3, &sample).unwrap();
            encode_struct_trusted(&mut wt, &mut pred, &schema, 3, &sample).unwrap();
        }
        let (ec, bits_c) = wc.finish_bit_len().unwrap();
        let (et, bits_t) = wt.finish_bit_len().unwrap();
        assert_eq!((bits_c, ec), (bits_t, et));

        let mut arena = BumpArena::new(&mut arena_mem);
        // SAFETY: `schema.structs[3]` matches `SeqOfMixed`.
        let dec_t: SeqOfMixed<'_> = unsafe {
            decode_struct_trusted(&mut BitReader::new(et), &mut arena, &schema, 3).unwrap()
        };
        assert_eq!(dec_t, sample);

        if !slice.is_empty() {
            // Depth guard inside hoisted `SeqOfTableStruct` must reject `depth == MAX_NESTING_DEPTH - 1`.
            let mut slot = MaybeUninit::<SeqOfMixed<'_>>::uninit();
            // SAFETY: `slot` matches `SeqOfMixed`.
            let err_d = unsafe {
                decode_struct_into_trusted(
                    &mut BitReader::new(et),
                    &mut arena,
                    &schema,
                    3,
                    slot.as_mut_ptr().cast::<u8>(),
                    (MAX_NESTING_DEPTH as usize) - 1,
                )
            };
            assert_eq!(err_d, Err(CodecError::DepthExceeded));

            let mut eb = [0u8; 32];
            // SAFETY: `sample` is initialized `SeqOfMixed`.
            let err_e = unsafe {
                encode_struct_from_trusted(
                    &mut BitWriter::new(&mut eb),
                    &mut pred,
                    &schema,
                    3,
                    core::ptr::from_ref(&sample).cast::<u8>(),
                    (MAX_NESTING_DEPTH as usize) - 1,
                )
            };
            assert_eq!(err_e, Err(CodecError::DepthExceeded));
        }
    }

    // Check 3: LargePreamble70 (extensible, 70 >= 64 optional fields) exercises cold decode/encode.
    let mut lp = LargePreamble70 {
        opts: [AsnOpt::none(); 70],
    };
    for &idx in &[0usize, 1, 7, 8, 31, 63, 64, 69] {
        lp.opts[idx] = AsnOpt::some((idx % 8) as u8);
    }
    let mut bc = [0u8; 64];
    let mut bt = [0u8; 64];
    let mut wc = BitWriter::new(&mut bc);
    let mut wt = BitWriter::new(&mut bt);
    // SAFETY: `schema.structs[2]` matches `LargePreamble70`.
    unsafe {
        encode_struct(&mut wc, &mut pred, &schema, 2, &lp).unwrap();
        encode_struct_trusted(&mut wt, &mut pred, &schema, 2, &lp).unwrap();
    }
    let (ec, bits_c) = wc.finish_bit_len().unwrap();
    let (et, bits_t) = wt.finish_bit_len().unwrap();
    assert_eq!((bits_c, ec), (bits_t, et));
    // 1 ext bit + 70 preamble bits + 8 * 3 payload bits = 95 bits!
    assert_eq!(bits_t, 95);

    let mut arena = BumpArena::new(&mut arena_mem);
    // SAFETY: `schema.structs[2]` matches `LargePreamble70`.
    let dec_lp: LargePreamble70 =
        unsafe { decode_struct_trusted(&mut BitReader::new(et), &mut arena, &schema, 2).unwrap() };
    assert_eq!(dec_lp, lp);
}

