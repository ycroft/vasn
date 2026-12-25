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
fn aper_links_ir_and_simd_in_no_std() {
    assert_eq!(APER_IR_SCHEMA_VERSION, vasn_ir::IR_SCHEMA_VERSION);
    assert_eq!(APER_SIMD_BACKEND, vasn_simd::ACTIVE_BACKEND);
    assert_eq!(MAX_NESTING_DEPTH, vasn_simd::MAX_NESTING_DEPTH);
    assert_eq!(size_of::<FieldLayoutEntry>(), 16);
    assert_eq!(size_of::<StructLayout>(), 20);
    assert_eq!(size_of::<ExtItemDesc>(), 8);
    assert_eq!(size_of::<StructExtDesc>(), 8);
    assert_eq!(size_of::<ChoiceLayout>(), 12);
    assert_eq!(size_of::<IocTableLayout>(), 16);
}

// -----------------------------------------------------------------------
// Constrained, wide, semi-constrained, unconstrained, normally-small &
// extensible integers (X.691 §11.5.7, §11.6, §11.7, §11.8, §13)
// -----------------------------------------------------------------------

#[test]
fn constrained_int_all_four_aper_regimes_and_boundaries() {
    // 1. range == 1: 0 bits, no alignment.
    let mut buf = [0u8; 32];
    let mut w = BitWriter::new(&mut buf);
    w.write_bits(0b101, 3).unwrap();
    encode_constrained_int(&mut w, 42, 42, 1).unwrap();
    assert_eq!(w.bit_pos(), 3);
    let bytes = finish_aper_pdu(&mut w).unwrap();
    let mut r = BitReader::new(bytes);
    assert_eq!(r.read_bits(3).unwrap(), 0b101);
    assert_eq!(decode_constrained_int(&mut r, 42, 1).unwrap(), 42);
    assert_eq!(r.bit_pos(), 3);

    // 2. range == 255 (0..254): 8 UNALIGNED bits (§11.5.7.1) vs range == 256 (0..255): 8 ALIGNED bits (§11.5.7.2).
    let mut buf255 = [0u8; 16];
    let mut w = BitWriter::new(&mut buf255);
    w.write_bits(0b101, 3).unwrap();
    encode_constrained_int(&mut w, 254, 0, 255).unwrap();
    assert_eq!(w.bit_pos(), 11); // unaligned: 3 + 8 = 11 bits!
    let enc255 = finish_aper_pdu(&mut w).unwrap();
    assert_eq!(enc255, &[0b101_11111, 0b110_00000]);
    let mut r = BitReader::new(enc255);
    assert_eq!(r.read_bits(3).unwrap(), 0b101);
    assert_eq!(decode_constrained_int(&mut r, 0, 255).unwrap(), 254);

    let mut buf256 = [0u8; 16];
    let mut w = BitWriter::new(&mut buf256);
    w.write_bits(0b101, 3).unwrap();
    encode_constrained_int(&mut w, 17, 0, 256).unwrap();
    assert_eq!(w.bit_pos(), 16); // aligned: 3 + 5 pad + 8 = 16 bits!
    let enc256 = finish_aper_pdu(&mut w).unwrap();
    assert_eq!(enc256, &[0b101_00000, 0x11]);
    let mut r = BitReader::new(enc256);
    assert_eq!(r.read_bits(3).unwrap(), 0b101);
    assert_eq!(decode_constrained_int(&mut r, 0, 256).unwrap(), 17);

    // 3. range == 257 (0..256) and range == 65536 (0..65535): 2 ALIGNED octets (§11.5.7.3).
    let mut buf257 = [0u8; 16];
    let mut w = BitWriter::new(&mut buf257);
    w.write_bit(true).unwrap();
    encode_constrained_int(&mut w, 256, 0, 257).unwrap();
    encode_constrained_int(&mut w, 65535, 0, 65536).unwrap();
    let enc = finish_aper_pdu(&mut w).unwrap();
    assert_eq!(enc, &[0x80, 0x01, 0x00, 0xFF, 0xFF]);
    let mut r = BitReader::new(enc);
    assert!(r.read_bit().unwrap());
    assert_eq!(decode_constrained_int(&mut r, 0, 257).unwrap(), 256);
    assert_eq!(decode_constrained_int(&mut r, 0, 65536).unwrap(), 65535);

    // 4. range == 65537 (0..65536): indefinite aligned (§11.5.7.4, §13.2.6 a)).
    // X.691 §13.2.6 a) Note worked example: foo INTEGER (256..1234567) ::= 256.
    // Starting at bit 0 -> 00_000000 00000000 (0x00, 0x00).
    let mut buf_ex = [0u8; 16];
    let mut w = BitWriter::new(&mut buf_ex);
    encode_constrained_int(&mut w, 256, 256, 1_234_567 - 256 + 1).unwrap();
    assert_eq!(finish_aper_pdu(&mut w).unwrap(), &[0x00, 0x00]);
    // Starting at bit 6 -> 0 pad bits!
    let mut w = BitWriter::new(&mut buf_ex);
    w.write_bits(0b111111, 6).unwrap();
    encode_constrained_int(&mut w, 256, 256, 1_234_567 - 256 + 1).unwrap();
    let enc = finish_aper_pdu(&mut w).unwrap();
    assert_eq!(enc, &[0b1111_1100, 0x00]);
    let mut r = BitReader::new(enc);
    assert_eq!(r.read_bits(6).unwrap(), 0b111111);
    assert_eq!(
        decode_constrained_int(&mut r, 256, 1_234_567 - 256 + 1).unwrap(),
        256
    );

    // S1AP BitRate ::= INTEGER (0..10_000_000_000) -> max_octets = 5 -> 3-bit len + aligned octets.
    let mut buf_br = [0u8; 16];
    for &val in &[0i64, 255, 256, 65535, 65536, 10_000_000_000] {
        let mut w = BitWriter::new(&mut buf_br);
        encode_constrained_int(&mut w, val, 0, 10_000_000_001).unwrap();
        let enc = finish_aper_pdu(&mut w).unwrap();
        let mut r = BitReader::new(enc);
        assert_eq!(decode_constrained_int(&mut r, 0, 10_000_000_001).unwrap(), val);
    }

    // Out-of-range value rejected on decode & encode.
    assert_eq!(
        encode_constrained_int(&mut BitWriter::new(&mut buf_br), 255, 0, 255),
        Err(CodecError::InvalidConstraint)
    );
    let mut r = BitReader::new(&[0xFF]);
    assert_eq!(
        decode_constrained_int(&mut r, 0, 255),
        Err(CodecError::InvalidConstraint)
    );
}

#[test]
fn wide_semi_unconstrained_normally_small_and_extensible_ints() {
    let mut buf = [0u8; 64];

    // Wide constrained: 0..=u64::MAX and negative-to-positive i128.
    for &(lb, ub, val) in &[
        (0i128, u64::MAX as i128, 0i128),
        (0, u64::MAX as i128, u64::MAX as i128),
        (0, u64::MAX as i128, 0x0102_0304_0506_0708),
        (i128::MIN / 2, i128::MAX / 2, -1_000_000_000_000_000_000),
        (i128::MIN / 2, i128::MAX / 2, 1_000_000_000_000_000_000),
    ] {
        let mut w = BitWriter::new(&mut buf);
        w.write_bits(0b11, 2).unwrap();
        encode_wide_constrained_int(&mut w, val, lb, ub).unwrap();
        let enc = finish_aper_pdu(&mut w).unwrap();
        let mut r = BitReader::new(enc);
        assert_eq!(r.read_bits(2).unwrap(), 0b11);
        assert_eq!(decode_wide_constrained_int(&mut r, lb, ub).unwrap(), val);
    }

    // Semi-constrained (§11.7).
    for &(lb, val) in &[(-100i64, -100i64), (-100, 155), (-100, 156), (0, i64::MAX)] {
        let mut w = BitWriter::new(&mut buf);
        w.write_bit(true).unwrap();
        encode_semi_constrained_int(&mut w, val, lb).unwrap();
        let enc = finish_aper_pdu(&mut w).unwrap();
        let mut r = BitReader::new(enc);
        assert!(r.read_bit().unwrap());
        assert_eq!(decode_semi_constrained_int(&mut r, lb).unwrap(), val);
    }

    // Unconstrained 2's-complement (§11.8) exact byte checks.
    for &(val, expected) in &[
        (0i64, &[0x01u8, 0x00][..]),
        (127, &[0x01, 0x7F]),
        (128, &[0x02, 0x00, 0x80]),
        (-1, &[0x01, 0xFF]),
        (-128, &[0x01, 0x80]),
        (-129, &[0x02, 0xFF, 0x7F]),
        (32767, &[0x02, 0x7F, 0xFF]),
        (-32768, &[0x02, 0x80, 0x00]),
        (i64::MIN, &[0x08, 0x80, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00]),
        (i64::MAX, &[0x08, 0x7F, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF]),
    ] {
        let mut w = BitWriter::new(&mut buf);
        encode_unconstrained_int(&mut w, val).unwrap();
        let enc = finish_aper_pdu(&mut w).unwrap();
        assert_eq!(enc, expected, "unconstrained int {val}");
        let mut r = BitReader::new(enc);
        assert_eq!(decode_unconstrained_int(&mut r).unwrap(), val);
    }

    // Normally small non-negative whole number (§11.6):
    // n = 64 starting at bit 0 -> 80 01 40 (x691-per-common.md §4.3).
    let mut w = BitWriter::new(&mut buf);
    encode_normally_small_nonneg_int(&mut w, 64).unwrap();
    let enc64 = finish_aper_pdu(&mut w).unwrap();
    assert_eq!(enc64, &[0x80, 0x01, 0x40]);
    assert_eq!(
        decode_normally_small_nonneg_int(&mut BitReader::new(enc64)).unwrap(),
        64
    );
    for &n in &[0u64, 1, 63, 64, 255, 256, 70_000, u64::MAX] {
        let mut w = BitWriter::new(&mut buf);
        w.write_bits(0b10, 2).unwrap();
        encode_normally_small_nonneg_int(&mut w, n).unwrap();
        let enc = finish_aper_pdu(&mut w).unwrap();
        let mut r = BitReader::new(enc);
        assert_eq!(r.read_bits(2).unwrap(), 0b10);
        assert_eq!(decode_normally_small_nonneg_int(&mut r).unwrap(), n);
    }

    // Extensible integer (§13.1): root vs extension (unconstrained signed!).
    for &val in &[0i64, 50, 100, -1, 101, -50_000, 1_000_000] {
        let mut w = BitWriter::new(&mut buf);
        encode_extensible_int(&mut w, val, 0, 101).unwrap();
        let enc = finish_aper_pdu(&mut w).unwrap();
        let mut r = BitReader::new(enc);
        assert_eq!(decode_extensible_int(&mut r, 0, 101).unwrap(), val);
    }
}

// -----------------------------------------------------------------------
// Zero-length non-alignment, fixed/variable BIT & OCTET STRINGs,
// 16K/32K/64K fragmentation + exact-multiple 0x00 terminator
// -----------------------------------------------------------------------

#[test]
fn zero_length_non_alignment_and_fixed_alignment_boundaries() {
    let mut buf = [0u8; 64];
    let mut arena_mem = [0u8; 256];

    // X.691 §11.9.3.3 Note 2: OCTET STRING (SIZE(0..10)) at bit offset 3:
    // len == 0 -> 4-bit length 0000 (bit pos 7), NO alignment padding!
    let mut w = BitWriter::new(&mut buf);
    w.write_bits(0b101, 3).unwrap();
    encode_octet_string_slice(&mut w, &[], 0, Some(10), false).unwrap();
    assert_eq!(w.bit_pos(), 7);
    w.write_bit(true).unwrap(); // packs right into bit 7!
    let enc = finish_aper_pdu(&mut w).unwrap();
    assert_eq!(enc, &[0b1010_0001]);
    let mut r = BitReader::new(enc);
    let mut arena = BumpArena::new(&mut arena_mem);
    assert_eq!(r.read_bits(3).unwrap(), 0b101);
    assert_eq!(
        decode_octet_string_slice(&mut r, &mut arena, 0, Some(10), false).unwrap(),
        &[]
    );
    assert_eq!(r.bit_pos(), 7);
    assert!(r.read_bit().unwrap());

    // len == 1 -> 4-bit length 0001 (bit pos 7), pads 1 zero bit to bit 8, emits 1 octet!
    let mut w = BitWriter::new(&mut buf);
    w.write_bits(0b101, 3).unwrap();
    encode_octet_string_slice(&mut w, &[0xAB], 0, Some(10), false).unwrap();
    assert_eq!(w.bit_pos(), 16);
    let enc = finish_aper_pdu(&mut w).unwrap();
    assert_eq!(enc, &[0b1010_0010, 0xAB]);

    // OCTET STRING SIZE(2) unaligned (§17.6) vs SIZE(3) aligned (§17.7).
    let mut w = BitWriter::new(&mut buf);
    w.write_bits(0b11, 2).unwrap();
    encode_octet_string_fixed(&mut w, &[0xAB, 0xCD]).unwrap();
    assert_eq!(w.bit_pos(), 18); // unaligned: 2 + 16 = 18!
    encode_octet_string_fixed(&mut w, &[0x00, 0xF1, 0x10]).unwrap();
    assert_eq!(w.bit_pos(), 48); // aligned to bit 24, + 24 = 48!
    let enc = finish_aper_pdu(&mut w).unwrap();
    let mut r = BitReader::new(enc);
    assert_eq!(r.read_bits(2).unwrap(), 0b11);
    assert_eq!(decode_octet_string_fixed::<2>(&mut r).unwrap(), [0xAB, 0xCD]);
    assert_eq!(
        decode_octet_string_fixed::<3>(&mut r).unwrap(),
        [0x00, 0xF1, 0x10]
    );

    // BIT STRING SIZE(16) unaligned (§16.9) vs SIZE(17) aligned before, NO pad after (§16.10)!
    let mut w = BitWriter::new(&mut buf);
    w.write_bits(0b101, 3).unwrap();
    encode_bit_string_fixed_u64(&mut w, 0xBEEF, 16).unwrap();
    assert_eq!(w.bit_pos(), 19); // unaligned: 3 + 16 = 19!
    encode_bit_string_fixed_u64(&mut w, 0x1_ABCD, 17).unwrap();
    assert_eq!(w.bit_pos(), 41); // aligned to 24, + 17 = 41 (NOT 48)!
    w.write_bits(0b101_0101, 7).unwrap(); // packs immediately into bits 41..48!
    assert_eq!(w.bit_pos(), 48);
    let enc = finish_aper_pdu(&mut w).unwrap();
    let mut r = BitReader::new(enc);
    assert_eq!(r.read_bits(3).unwrap(), 0b101);
    assert_eq!(decode_bit_string_fixed_u64(&mut r, 16).unwrap(), 0xBEEF);
    assert_eq!(decode_bit_string_fixed_u64(&mut r, 17).unwrap(), 0x1_ABCD);
    assert_eq!(r.read_bits(7).unwrap(), 0b101_0101);
}

#[test]
fn fragmentation_16k_32k_64k_and_exact_multiple_zero_terminator() {
    let mut wire = vec![0u8; 200_000];
    let mut arena_mem = vec![0u8; 200_000];

    for &(len, expected_first_hdr, expect_zero_term) in &[
        (16384usize, 0xC1u8, true),
        (32768, 0xC2, true),
        (49152, 0xC3, true),
        (65536, 0xC4, true),
        (147_457, 0xC4, false), // 144K + 1 = 64K + 64K + 16K + 1 (X.691 §11.9.3.8.1 Note 2)
    ] {
        let payload: Vec<u8> = (0..len).map(|i| ((i * 29 + 7) & 0xFF) as u8).collect();
        let mut w = BitWriter::new(&mut wire);
        encode_octet_string_slice(&mut w, &payload, 0, None, false).unwrap();
        let enc = finish_aper_pdu(&mut w).unwrap();
        assert_eq!(enc[0], expected_first_hdr);
        if expect_zero_term {
            assert_eq!(*enc.last().unwrap(), 0x00);
            assert_eq!(enc.len(), len + 2);
        } else {
            // 147457 = 64K (1B hdr) + 64K (1B hdr) + 16K (1B hdr) + 1 (1B hdr) = len + 4.
            assert_eq!(enc.len(), len + 4);
        }

        let mut arena = BumpArena::new(&mut arena_mem);
        let mut r = BitReader::new(enc);
        let decoded = decode_octet_string_slice(&mut r, &mut arena, 0, None, false).unwrap();
        assert_eq!(decoded, payload.as_slice());
        assert_eq!(r.remaining_bits(), 0);
    }

    // Fragmented BIT STRING: 16384 bits (exact multiple -> 0xC1 + 2048B + 0x00) and 16389 bits (odd tail).
    for &bit_len in &[16384u32, 16389u32] {
        let byte_len = (bit_len as usize).div_ceil(8);
        let mut raw = vec![0xA5u8; byte_len];
        let rem = bit_len & 7;
        if rem != 0 {
            raw[byte_len - 1] &= !((1u8 << (8 - rem)) - 1);
        }
        let bs = BitSlice::from_bytes(&raw, bit_len);
        let mut w = BitWriter::new(&mut wire);
        encode_bit_string_slice(&mut w, bs, 0, None, false).unwrap();
        let enc = finish_aper_pdu(&mut w).unwrap();
        assert_eq!(enc[0], 0xC1);
        if bit_len == 16384 {
            assert_eq!(*enc.last().unwrap(), 0x00);
        }
        let mut arena = BumpArena::new(&mut arena_mem);
        let mut r = BitReader::new(enc);
        let decoded = decode_bit_string_slice(&mut r, &mut arena, 0, None, false).unwrap();
        assert_eq!(decoded, bs);
    }
}

// -----------------------------------------------------------------------
// Known-multiplier strings (§30.5.6 vs §30.5.7 asymmetry, NumericString 4-bit)
// & UTF8String (§30.6)
// -----------------------------------------------------------------------

#[test]
fn char_strings_alignment_asymmetry_numeric_4bit_and_utf8() {
    let mut buf = [0u8; 128];
    let mut arena_mem = [0u8; 256];

    // IA5String (SIZE(2)): aub*b_A = 16, FIXED (§30.5.6) -> UNALIGNED!
    let mut w = BitWriter::new(&mut buf);
    w.write_bits(0b101, 3).unwrap();
    encode_known_multiplier_string(&mut w, "AB", TypeKind::IA5String, 2, Some(2), false, None)
        .unwrap();
    assert_eq!(w.bit_pos(), 19); // 3 + 16 = 19 (UNALIGNED!)
    let enc = finish_aper_pdu(&mut w).unwrap();
    let mut r = BitReader::new(enc);
    let mut arena = BumpArena::new(&mut arena_mem);
    assert_eq!(r.read_bits(3).unwrap(), 0b101);
    assert_eq!(
        decode_known_multiplier_string(
            &mut r,
            &mut arena,
            TypeKind::IA5String,
            2,
            Some(2),
            false,
            None,
        )
        .unwrap(),
        "AB"
    );

    // IA5String (SIZE(1..2)): aub*b_A = 16, VARIABLE (§30.5.7) -> 1-bit len + OCTET-ALIGNED!
    let mut w = BitWriter::new(&mut buf);
    w.write_bits(0b101, 3).unwrap();
    encode_known_multiplier_string(&mut w, "AB", TypeKind::IA5String, 1, Some(2), false, None)
        .unwrap();
    assert_eq!(w.bit_pos(), 24); // 3 + 1 (len=2) + 4 pad + 16 = 24 (ALIGNED!)
    let enc = finish_aper_pdu(&mut w).unwrap();
    assert_eq!(enc, &[0b1011_0000, b'A', b'B']);
    let mut r = BitReader::new(enc);
    let mut arena = BumpArena::new(&mut arena_mem);
    assert_eq!(r.read_bits(3).unwrap(), 0b101);
    assert_eq!(
        decode_known_multiplier_string(
            &mut r,
            &mut arena,
            TypeKind::IA5String,
            1,
            Some(2),
            false,
            None,
        )
        .unwrap(),
        "AB"
    );

    // NumericString 4-bit compaction: ' '=0, '0'=1..'9'=10, both even & odd lengths.
    // Fixed SIZE(4): 4*4=16 -> UNALIGNED. Variable SIZE(1..4): 4*4=16 -> ALIGNED.
    let mut w = BitWriter::new(&mut buf);
    w.write_bits(0b11, 2).unwrap();
    encode_known_multiplier_string(
        &mut w,
        " 019",
        TypeKind::NumericString,
        4,
        Some(4),
        false,
        None,
    )
    .unwrap();
    assert_eq!(w.bit_pos(), 18); // unaligned 2 + 16 = 18!
    encode_known_multiplier_string(
        &mut w,
        "905",
        TypeKind::NumericString,
        1,
        Some(4),
        false,
        None,
    )
    .unwrap();
    // bit 18 + 2b len(3 -> off 2) = 20 -> align to 24 -> 3*4 = 12 bits -> bit 36!
    assert_eq!(w.bit_pos(), 36);
    let enc = finish_aper_pdu(&mut w).unwrap();
    let mut r = BitReader::new(enc);
    let mut arena = BumpArena::new(&mut arena_mem);
    assert_eq!(r.read_bits(2).unwrap(), 0b11);
    assert_eq!(
        decode_known_multiplier_string(
            &mut r,
            &mut arena,
            TypeKind::NumericString,
            4,
            Some(4),
            false,
            None,
        )
        .unwrap(),
        " 019"
    );
    assert_eq!(
        decode_known_multiplier_string(
            &mut r,
            &mut arena,
            TypeKind::NumericString,
            1,
            Some(4),
            false,
            None,
        )
        .unwrap(),
        "905"
    );
    assert_eq!(r.bit_pos(), 36);

    // Custom compacted alphabet (4 chars -> b_A = 2).
    let alpha_chars = [b'A' as u32, b'C' as u32, b'G' as u32, b'T' as u32];
    let alpha_entry = AlphabetEntry {
        chars_start: 0,
        char_count: 4,
        aper_bits: 2,
        uper_bits: 2,
        compacted: AlphabetCompactFlags::APER | AlphabetCompactFlags::UPER,
        _pad: 0,
        max_code: b'T' as u32,
    };
    let mut w = BitWriter::new(&mut buf);
    encode_known_multiplier_string(
        &mut w,
        "GATTACA",
        TypeKind::VisibleString,
        7,
        Some(7),
        false,
        Some((&alpha_entry, &alpha_chars)),
    )
    .unwrap();
    assert_eq!(w.bit_pos(), 14); // 7 * 2 = 14 bits (<= 16, unaligned!)
    let enc = finish_aper_pdu(&mut w).unwrap();
    let mut r = BitReader::new(enc);
    let mut arena = BumpArena::new(&mut arena_mem);
    assert_eq!(
        decode_known_multiplier_string(
            &mut r,
            &mut arena,
            TypeKind::VisibleString,
            7,
            Some(7),
            false,
            Some((&alpha_entry, &alpha_chars)),
        )
        .unwrap(),
        "GATTACA"
    );

    // UTF8String (§30.6).
    let mut w = BitWriter::new(&mut buf);
    encode_utf8_string(&mut w, "5G-NR 基站").unwrap();
    let enc = finish_aper_pdu(&mut w).unwrap();
    let mut r = BitReader::new(enc);
    let mut arena = BumpArena::new(&mut arena_mem);
    assert_eq!(decode_utf8_string(&mut r, &mut arena).unwrap(), "5G-NR 基站");
}

// -----------------------------------------------------------------------
// OpenTypeLenPredictor (miss -> 0-memmove hit on >= 128B), SIMD IOC lookup,
// skip_unknown_extensions & finish_aper_pdu empty PDU
// -----------------------------------------------------------------------

#[test]
fn open_type_predictor_miss_then_hit_and_empty_pdu() {
    let mut pred = OpenTypeLenPredictor::new();
    let mut buf = [0u8; 512];
    let mut arena_mem = [0u8; 512];

    // Empty outermost APER PDU -> single zero octet 0x00 (§11.1.4).
    let mut w_empty = BitWriter::new(&mut buf);
    assert_eq!(finish_aper_pdu(&mut w_empty).unwrap(), &[0x00]);

    // First >=128B OpenType encode for id=59: predictor initially false (miss -> learns true).
    assert!(!pred.predict_two_byte(59));
    let payload = [0x5Au8; 160];
    let mut w = BitWriter::new(&mut buf);
    encode_open_type_predicted(&mut w, 59, &mut pred, |sub| {
        sub.write_aligned_bytes(&payload)
    })
    .unwrap();
    let enc1 = finish_aper_pdu(&mut w).unwrap().to_vec();
    assert!(pred.predict_two_byte(59));
    assert_eq!(&enc1[..2], &[0x80, 160]);

    // Second >=128B OpenType encode for id=59: predictor hits (2-byte header, 0 memmove)!
    let mut w = BitWriter::new(&mut buf);
    encode_open_type_predicted(&mut w, 59, &mut pred, |sub| {
        sub.write_aligned_bytes(&payload)
    })
    .unwrap();
    let enc2 = finish_aper_pdu(&mut w).unwrap();
    assert_eq!(enc1.as_slice(), enc2);

    // Decode zero-copy and skip.
    let mut r = BitReader::new(enc2);
    let mut arena = BumpArena::new(&mut arena_mem);
    let decoded = decode_open_type_slice(&mut r, &mut arena).unwrap();
    assert_eq!(decoded, &payload);
    assert_eq!(arena.used(), 0); // 100% zero-copy!

    let mut r_skip = BitReader::new(enc2);
    skip_open_type(&mut r_skip).unwrap();
    assert_eq!(r_skip.remaining_bits(), 0);
}

#[test]
fn ioc_dispatch_simd_u16_dense_lut_and_sorted_i64() {
    let sets = [
        IocSetEntry {
            kind: IocDispatchKind::DenseLut.as_u8(),
            extensible: 1,
            key_member_offset: -2,
            _pad: 0,
            base_or_keys_start: 17,
            types_start: 0,
            count: 2,
            criticalities_start: 0,
        },
        IocSetEntry {
            kind: IocDispatchKind::SimdSoaU16.as_u8(),
            extensible: 1,
            key_member_offset: -2,
            _pad: 0,
            base_or_keys_start: 0,
            types_start: 2,
            count: 3,
            criticalities_start: 2,
        },
        IocSetEntry {
            kind: IocDispatchKind::SortedI64.as_u8(),
            extensible: 0,
            key_member_offset: -1,
            _pad: 0,
            base_or_keys_start: 0,
            types_start: 5,
            count: 2,
            criticalities_start: NO_CRITICALITIES,
        },
    ];
    let keys_u16 = [59u16, 64, 137];
    let keys_i64 = [-5i64, 10_000_000_000];
    let types = [
        TypeId::new(10),
        TypeId::new(11),
        TypeId::new(20),
        TypeId::new(21),
        TypeId::new(22),
        TypeId::new(30),
        TypeId::new(31),
    ];
    let crits = [0u8, 1, 0, 0, 1];
    let ioc = IocTables {
        sets: &sets,
        keys_u16: &keys_u16,
        keys_i64: &keys_i64,
        types: &types,
        criticalities: &crits,
        presences: &[],
        decl_ranks: &[],
    };

    assert_eq!(
        lookup_ioc_aper(&ioc, IocSetId::new(0), 17),
        IocLookupResult::Matched(TypeId::new(10))
    );
    assert_eq!(
        lookup_ioc_aper_with_criticality(&ioc, IocSetId::new(1), 59),
        (IocLookupResult::Matched(TypeId::new(20)), Some(0))
    );
    assert_eq!(
        lookup_ioc_aper_with_criticality(&ioc, IocSetId::new(1), 137),
        (IocLookupResult::Matched(TypeId::new(22)), Some(1))
    );
    assert_eq!(
        lookup_ioc_aper(&ioc, IocSetId::new(1), 999),
        IocLookupResult::UnknownExtensible
    );
    assert_eq!(
        lookup_ioc_aper(&ioc, IocSetId::new(2), 10_000_000_000),
        IocLookupResult::Matched(TypeId::new(31))
    );
    assert_eq!(
        lookup_ioc_aper(&ioc, IocSetId::new(2), 42),
        IocLookupResult::UnknownReject
    );
}

#[test]
fn x691_aper_example2_and_skip_unknown_extensions() {
    // Exact worked Example 2 from docs/spec-wiki/x691-aper.md:
    // D0 01 00 AB CD 01 01 40
    let wire: [u8; 8] = [0xD0, 0x01, 0x00, 0xAB, 0xCD, 0x01, 0x01, 0x40];
    let mut r = BitReader::new(&wire);
    assert!(decode_bool(&mut r).unwrap()); // ext_bit = 1
    assert!(decode_bool(&mut r).unwrap()); // flag = true
    assert_eq!(decode_constrained_int(&mut r, 0, 1_000_001).unwrap(), 256);
    assert_eq!(decode_octet_string_fixed::<2>(&mut r).unwrap(), [0xAB, 0xCD]);
    skip_unknown_extensions(&mut r).unwrap();
    assert_eq!(r.remaining_bits(), 0);
}

#[test]
fn small_bit_string_aper_parity_and_boundaries() {
    fn check_case<T: SmallBitStorage>(lb: u8, ub: u8, len: u8, val: u64) {
        let mask = if len == 0 {
            0u64
        } else if len == 64 {
            u64::MAX
        } else {
            (1u64 << len) - 1
        };
        let masked = val & mask;
        let sb = SmallBitString::<T>::new(T::from_u64(masked), len);

        let byte_len = (len as usize).div_ceil(8);
        let mut bit_bytes = [0u8; 8];
        if len > 0 {
            let shifted = masked << (64 - len as u32);
            bit_bytes.copy_from_slice(&shifted.to_be_bytes());
        }
        let ref_bs = BitSlice::from_bytes(&bit_bytes[..byte_len], len as u32);

        for lead_bits in 0u32..8 {
            let lead_val = if lead_bits == 0 {
                0
            } else {
                0xA5u64 & ((1u64 << lead_bits) - 1)
            };

            let mut buf_small = [0u8; 24];
            let mut ws = BitWriter::new(&mut buf_small);
            ws.write_bits(lead_val, lead_bits).unwrap();
            encode_small_bit_string(&mut ws, sb, lb, ub).unwrap();
            ws.write_bits(0b101, 3).unwrap();
            let (enc_small, bits_small) = ws.finish_bit_len().unwrap();

            let mut buf_ref = [0u8; 24];
            let mut wr = BitWriter::new(&mut buf_ref);
            wr.write_bits(lead_val, lead_bits).unwrap();
            encode_bit_string_slice(&mut wr, ref_bs, lb as u32, Some(ub as u32), false).unwrap();
            wr.write_bits(0b101, 3).unwrap();
            let (enc_ref, bits_ref) = wr.finish_bit_len().unwrap();

            assert_eq!(bits_small, bits_ref, "lb={lb} ub={ub} len={len} lead={lead_bits}");
            assert_eq!(enc_small, enc_ref, "lb={lb} ub={ub} len={len} lead={lead_bits}");

            let mut r = BitReader::new(enc_small);
            assert_eq!(r.read_bits(lead_bits).unwrap(), lead_val);
            let dec: SmallBitString<T> = decode_small_bit_string(&mut r, lb, ub).unwrap();
            assert_eq!(dec, sb, "APER decode lb={lb} ub={ub} len={len} lead={lead_bits}");
            assert_eq!(r.read_bits(3).unwrap(), 0b101);
            for i in 0..len as usize {
                assert_eq!(dec.get_bit(i), ref_bs.get_bit(i));
            }
        }
    }

    // X.691 §16.11: len == 0 MUST NOT align; len > 0 MUST align before bit payload!
    check_case::<u8>(0, 1, 0, 0);
    check_case::<u8>(0, 1, 1, 1);
    check_case::<u8>(1, 8, 5, 0b1_0110);
    check_case::<u16>(1, 16, 13, 0x1A5B);
    check_case::<u32>(0, 32, 0, 0);
    check_case::<u32>(1, 32, 20, 0xA_BCDE);
    check_case::<u64>(0, 64, 0, 0);
    check_case::<u64>(1, 64, 64, 0xFEDC_BA98_7654_3210);

    // Encode rejects out-of-range length
    let mut enc = [0u8; 8];
    let mut w_bad = BitWriter::new(&mut enc);
    assert_eq!(
        encode_small_bit_string(&mut w_bad, SmallBitString8::new(0, 0), 1, 8),
        Err(CodecError::InvalidConstraint)
    );
}

// -----------------------------------------------------------------------
// Real 35-byte `tshark 4.2.2` S1AP `S1SetupRequest` decode & bit-exact
// re-encode via BOTH direct APER primitives AND table-engine `table::*` structs!
// -----------------------------------------------------------------------


