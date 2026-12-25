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
fn uper_links_ir_and_simd_in_no_std() {
    assert_eq!(UPER_IR_SCHEMA_VERSION, vasn_ir::IR_SCHEMA_VERSION);
    assert_eq!(UPER_SIMD_BACKEND, vasn_simd::ACTIVE_BACKEND);
}

// -----------------------------------------------------------------------
// 1. Constrained, Wide, Semi-Constrained, Unconstrained, Normally Small,
//    and Extensible INTEGER Primitives
// -----------------------------------------------------------------------

#[test]
fn constrained_int_unaligned_boundaries_including_over_64k_and_u64_max() {
    let mut buf = [0u8; 256];
    let mut w = BitWriter::new(&mut buf);

    // Start off-byte boundary (3 bits) to verify zero octet-alignment anywhere.
    w.write_bits(0b101, 3).unwrap();

    // Single value (range == 1): 0 bits!
    let pos_before = w.bit_pos();
    encode_constrained_int(&mut w, 42, 1, 42).unwrap();
    assert_eq!(w.bit_pos(), pos_before);

    // 0..255 (range = 256) -> 8 unaligned bits.
    encode_constrained_int(&mut w, 0, 256, 200).unwrap();
    assert_eq!(w.bit_pos(), pos_before + 8);

    // 0..256 (range = 257) -> 9 unaligned bits (APER uses 16 aligned bits!).
    encode_constrained_int(&mut w, 0, 257, 256).unwrap();
    assert_eq!(w.bit_pos(), pos_before + 8 + 9);

    // 0..65536 (range = 65537) -> 17 unaligned bits (NO 64K ceiling in UPER!).
    encode_constrained_int(&mut w, 0, 65_537, 65_536).unwrap();
    assert_eq!(w.bit_pos(), pos_before + 8 + 9 + 17);

    // Negative lower bound: (-1000..=1000, range = 2001 -> 11 bits).
    encode_constrained_int(&mut w, -1000, 2001, -1000).unwrap();
    encode_constrained_int(&mut w, -1000, 2001, 1000).unwrap();

    // S1AP BitRate ::= INTEGER (0..10_000_000_000) -> 34 unaligned bits.
    encode_constrained_int(&mut w, 0, 10_000_000_001, 9_876_543_210).unwrap();

    // Wide constrained: 0..=u64::MAX -> 64 unaligned bits!
    let pos_u64 = w.bit_pos();
    encode_wide_constrained_int(&mut w, 0, u64::MAX as i128, u64::MAX as i128).unwrap();
    assert_eq!(w.bit_pos(), pos_u64 + 64);

    // Wide constrained: negative to positive > 64-bit span (100 bits).
    let lb128: i128 = -(1i128 << 99);
    let ub128: i128 = (1i128 << 99) - 1;
    let val128: i128 = 0x1234_5678_9ABC_DEF0_1122_3344i128;
    let pos_128 = w.bit_pos();
    encode_wide_constrained_int(&mut w, lb128, ub128, val128).unwrap();
    assert_eq!(w.bit_pos(), pos_128 + 100);

    let encoded = finish_uper_pdu(&mut w).unwrap();
    let mut r = BitReader::new(encoded);
    assert_eq!(r.read_bits(3).unwrap(), 0b101);
    assert_eq!(decode_constrained_int(&mut r, 42, 1).unwrap(), 42);
    assert_eq!(decode_constrained_int(&mut r, 0, 256).unwrap(), 200);
    assert_eq!(decode_constrained_int(&mut r, 0, 257).unwrap(), 256);
    assert_eq!(decode_constrained_int(&mut r, 0, 65_537).unwrap(), 65_536);
    assert_eq!(decode_constrained_int(&mut r, -1000, 2001).unwrap(), -1000);
    assert_eq!(decode_constrained_int(&mut r, -1000, 2001).unwrap(), 1000);
    assert_eq!(
        decode_constrained_int(&mut r, 0, 10_000_000_001).unwrap(),
        9_876_543_210
    );
    assert_eq!(
        decode_wide_constrained_int(&mut r, 0, u64::MAX as i128).unwrap(),
        u64::MAX as i128
    );
    assert_eq!(
        decode_wide_constrained_int(&mut r, lb128, ub128).unwrap(),
        val128
    );

    // Out-of-range wire value must be rejected (range = 3 -> 2 bits, wire 0b11 invalid).
    let mut r_bad = BitReader::new(&[0b1100_0000]);
    assert_eq!(
        decode_constrained_int(&mut r_bad, 10, 3),
        Err(CodecError::InvalidConstraint)
    );
}

#[test]
fn semi_unconstrained_normally_small_and_extensible_ints() {
    let mut buf = [0u8; 256];
    let mut w = BitWriter::new(&mut buf);

    // Unaligned prefix bit.
    encode_bool(&mut w, true).unwrap();

    // Semi-constrained (lb = -10).
    for &v in &[-10i64, 0, 245, 246, 65_525, 65_526, i64::MAX] {
        encode_semi_constrained_int(&mut w, -10, v).unwrap();
    }

    // Unconstrained minimal 2's-complement boundaries.
    let unconstrained_vals = [
        i64::MIN,
        -32_769,
        -32_768,
        -129,
        -128,
        -1,
        0,
        1,
        127,
        128,
        32_767,
        32_768,
        i64::MAX,
    ];
    for &v in &unconstrained_vals {
        encode_unconstrained_int(&mut w, v).unwrap();
    }

    // Normally small non-negative whole number (X.691 §11.6).
    for &v in &[0u64, 1, 63, 64, 127, 255, 256, 65_535, u64::MAX] {
        encode_normally_small_nonneg_int(&mut w, v).unwrap();
    }

    // Extensible integer (0..10, ...): root vs negative/large extension.
    encode_extensible_int(&mut w, 0, 11, 0).unwrap();
    encode_extensible_int(&mut w, 0, 11, 10).unwrap();
    encode_extensible_int(&mut w, 0, 11, -1).unwrap();
    encode_extensible_int(&mut w, 0, 11, 100_000).unwrap();

    let encoded = finish_uper_pdu(&mut w).unwrap();
    let mut r = BitReader::new(encoded);
    assert!(decode_bool(&mut r).unwrap());

    for &v in &[-10i64, 0, 245, 246, 65_525, 65_526, i64::MAX] {
        assert_eq!(decode_semi_constrained_int(&mut r, -10).unwrap(), v);
    }
    for &v in &unconstrained_vals {
        assert_eq!(decode_unconstrained_int(&mut r).unwrap(), v);
    }
    for &v in &[0u64, 1, 63, 64, 127, 255, 256, 65_535, u64::MAX] {
        assert_eq!(decode_normally_small_nonneg_int(&mut r).unwrap(), v);
    }
    assert_eq!(decode_extensible_int(&mut r, 0, 11).unwrap(), 0);
    assert_eq!(decode_extensible_int(&mut r, 0, 11).unwrap(), 10);
    assert_eq!(decode_extensible_int(&mut r, 0, 11).unwrap(), -1);
    assert_eq!(decode_extensible_int(&mut r, 0, 11).unwrap(), 100_000);

    // Spec wiki worked example: normally small n = 64 in UPER = 1_00000001_01000000 (17 bits).
    let mut b64 = [0u8; 4];
    let mut w64 = BitWriter::new(&mut b64);
    encode_normally_small_nonneg_int(&mut w64, 64).unwrap();
    let (out64, bits64) = w64.finish_bit_len().unwrap();
    assert_eq!(bits64, 17);
    assert_eq!(out64, &[0b1000_0000, 0b1010_0000, 0b0000_0000]);
}

// -----------------------------------------------------------------------
// 2. Fragmentation (16K / 32K / 64K + 0x00 terminator) at Unaligned Offsets
// -----------------------------------------------------------------------

#[test]
fn unaligned_fragmentation_16k_32k_64k_and_exact_terminator() {
    for &len in &[0usize, 1, 127, 128, 16_383, 16_384, 32_768, 65_536, 70_000] {
        let payload: Vec<u8> = (0..len).map(|i| ((i * 29 + 7) & 0xFF) as u8).collect();
        for &lead_bits in &[0u32, 3, 7] {
            let mut wire = vec![0u8; len + 128];
            let mut w = BitWriter::new(&mut wire);
            let lead_val = if lead_bits == 0 {
                0
            } else {
                (1u64 << lead_bits) - 1
            };
            w.write_bits(lead_val, lead_bits).unwrap();
            encode_octet_string_slice(&mut w, &payload, 0, None, false).unwrap();
            w.write_bits(0b1011, 4).unwrap();
            let encoded = finish_uper_pdu(&mut w).unwrap();

            // Verify exact-multiple 16K/32K/64K emits the mandatory 0x00 terminator!
            if len == 16_384 && lead_bits == 0 {
                assert_eq!(encoded[0], 0xC1);
                assert_eq!(encoded[1 + 16_384], 0x00);
            } else if len == 32_768 && lead_bits == 0 {
                assert_eq!(encoded[0], 0xC2);
                assert_eq!(encoded[1 + 32_768], 0x00);
            } else if len == 65_536 && lead_bits == 0 {
                assert_eq!(encoded[0], 0xC4);
                assert_eq!(encoded[1 + 65_536], 0x00);
            }

            let mut arena_buf = vec![0u8; len + 64];
            let mut arena = BumpArena::new(&mut arena_buf);
            let mut r = BitReader::new(encoded);
            assert_eq!(r.read_bits(lead_bits).unwrap(), lead_val);
            let decoded = decode_octet_string_slice(&mut r, &mut arena, 0, None, false).unwrap();
            assert_eq!(decoded, payload.as_slice());
            assert_eq!(r.read_bits(4).unwrap(), 0b1011);
        }
    }

    // Also test BIT STRING unaligned fragmentation (exact 16384 bits + 0x00, and 32768 + 5 bits).
    for &bit_len in &[16_384usize, 32_773] {
        let byte_len = bit_len.div_ceil(8);
        let mut raw: Vec<u8> = (0..byte_len).map(|i| ((i * 53 + 3) & 0xFF) as u8).collect();
        let rem = bit_len & 7;
        if rem != 0 {
            raw[byte_len - 1] &= !((1u8 << (8 - rem)) - 1);
        }
        let bs = BitSlice::from_bytes(&raw, bit_len as u32);

        let mut wire = vec![0u8; byte_len + 64];
        let mut w = BitWriter::new(&mut wire);
        w.write_bits(0b101, 3).unwrap();
        encode_bit_string_slice(&mut w, bs, 0, None, false).unwrap();
        w.write_bits(0b11001, 5).unwrap();
        let encoded = finish_uper_pdu(&mut w).unwrap();

        let mut arena_buf = vec![0u8; byte_len + 64];
        let mut arena = BumpArena::new(&mut arena_buf);
        let mut r = BitReader::new(encoded);
        assert_eq!(r.read_bits(3).unwrap(), 0b101);
        let dec = decode_bit_string_slice(&mut r, &mut arena, 0, None, false).unwrap();
        assert_eq!(dec.bit_len(), bit_len as u32);
        assert_eq!(dec.as_bytes(), raw.as_slice());
        assert_eq!(r.read_bits(5).unwrap(), 0b11001);
    }
}

// -----------------------------------------------------------------------
// 3. BIT STRING (CONTAINING T) vs OCTET STRING (CONTAINING T) (§11.1.3.2 vs §11.1.3.1)
//    + Empty Outermost PDU (0x00)
// -----------------------------------------------------------------------

#[test]
fn containing_bit_string_vs_containing_octet_string_and_empty_pdu() {
    // Empty outermost PDU -> 1 zero octet `0x00` per X.691 §11.1.3.1.
    let mut empty_buf = [0xFFu8; 8];
    let mut w_empty = BitWriter::new(&mut empty_buf);
    let empty_pdu = finish_uper_pdu(&mut w_empty).unwrap();
    assert_eq!(empty_pdu, &[0x00]);

    // Spec wiki Example 2 (`x691-uper.md`):
    // Inner ::= SEQUENCE { a BOOLEAN, b INTEGER (0..3) } -> { a TRUE, b 2 } = 3 bits `110`.
    let mut scratch = [0u8; 32];

    // WrapBits ::= BIT STRING (CONTAINING Inner) -> length=3 (`0x03`) + `110` + 5 pad bits = `03 C0`.
    let mut wire_bits = [0u8; 16];
    let mut wb = BitWriter::new(&mut wire_bits);
    encode_containing_bit_string(&mut wb, &mut scratch, 0, None, false, |sub| {
        encode_bool(sub, true)?;
        encode_constrained_int(sub, 0, 4, 2)
    })
    .unwrap();
    let enc_bits = finish_uper_pdu(&mut wb).unwrap();
    assert_eq!(enc_bits, &[0x03, 0xC0]);

    // WrapOctets ::= OCTET STRING (CONTAINING Inner) -> length=1 (`0x01`) + `0xC0` = `01 C0`.
    let mut wire_octets = [0u8; 16];
    let mut wo = BitWriter::new(&mut wire_octets);
    encode_containing_octet_string(&mut wo, &mut scratch, 0, None, false, |sub| {
        encode_bool(sub, true)?;
        encode_constrained_int(sub, 0, 4, 2)
    })
    .unwrap();
    let enc_octets = finish_uper_pdu(&mut wo).unwrap();
    assert_eq!(enc_octets, &[0x01, 0xC0]);

    // Decode both back and confirm identical logical fields, while raw bit lengths differ (3b vs 8b)!
    let mut arena_buf = [0u8; 128];
    let mut arena = BumpArena::new(&mut arena_buf);
    let mut rb = BitReader::new(enc_bits);
    let (a1, b1) = decode_containing_bit_string(&mut rb, &mut arena, 0, None, false, |ir, _| {
        assert_eq!(ir.remaining_bits(), 3);
        Ok((decode_bool(ir)?, decode_constrained_int(ir, 0, 4)?))
    })
    .unwrap();
    assert_eq!((a1, b1), (true, 2));

    let mut ro = BitReader::new(enc_octets);
    let (a2, b2) =
        decode_containing_octet_string(&mut ro, &mut arena, 0, None, false, |ir, _| {
            assert_eq!(ir.remaining_bits(), 8);
            Ok((decode_bool(ir)?, decode_constrained_int(ir, 0, 4)?))
        })
        .unwrap();
    assert_eq!((a2, b2), (true, 2));

    // Empty inner type `InnerEmpty ::= SEQUENCE {}` (0 bits!):
    // BIT STRING (CONTAINING InnerEmpty) -> X.691 §11.1.3.2: 1 zero bit -> length=1 (`0x01`) + `0` + 7 pad = `01 00` (1 bit!).
    let mut wire_eb = [0u8; 16];
    let mut web = BitWriter::new(&mut wire_eb);
    encode_containing_bit_string(&mut web, &mut scratch, 0, None, false, |_sub| Ok(()))
        .unwrap();
    let enc_eb = finish_uper_pdu(&mut web).unwrap();
    assert_eq!(enc_eb, &[0x01, 0x00]);

    // Verify raw BIT STRING bit_len is 1 (NOT 8!).
    let mut reb = BitReader::new(enc_eb);
    let raw_bs = decode_bit_string_slice(&mut reb, &mut arena, 0, None, false).unwrap();
    assert_eq!(raw_bs.bit_len(), 1);
    assert!(!raw_bs.get_bit(0));

    // OCTET STRING (CONTAINING InnerEmpty) -> X.691 §11.1.3.1: 1 zero octet -> `01 00` (8 bits!).
    let mut wire_eo = [0u8; 16];
    let mut weo = BitWriter::new(&mut wire_eo);
    encode_containing_octet_string(&mut weo, &mut scratch, 0, None, false, |_sub| Ok(()))
        .unwrap();
    let enc_eo = finish_uper_pdu(&mut weo).unwrap();
    assert_eq!(enc_eo, &[0x01, 0x00]);
    let mut reo = BitReader::new(enc_eo);
    let raw_os = decode_octet_string_slice(&mut reo, &mut arena, 0, None, false).unwrap();
    assert_eq!(raw_os, &[0x00]);
}

// -----------------------------------------------------------------------
// 4. Restricted Character Strings (4-bit Numeric, 7-bit IA5/Visible/Printable,
//    6-bit Custom Alphabet, UTF8String)
// -----------------------------------------------------------------------

#[test]
fn restricted_character_strings_4bit_7bit_custom_and_utf8() {
    let mut buf = [0u8; 2048];
    let mut w = BitWriter::new(&mut buf);

    // Start unaligned (5 bits).
    w.write_bits(0b10101, 5).unwrap();

    // NumericString (4-bit compacted: ' '=0, '0'=1..'9'=10), odd length 11.
    let pos_num = w.bit_pos();
    encode_known_multiplier_string(
        &mut w,
        KnownMultiplierKind::Numeric,
        " 0123456789",
        11,
        Some(11),
        false,
    )
    .unwrap();
    assert_eq!(w.bit_pos(), pos_num + 11 * 4);

    // IA5String (7-bit raw, variable 0..32 -> 6b len + 7*len bits).
    let ia5_sample = "Hello-UPER/7bit!";
    let pos_ia5 = w.bit_pos();
    encode_known_multiplier_string(
        &mut w,
        KnownMultiplierKind::Ia5,
        ia5_sample,
        0,
        Some(32),
        false,
    )
    .unwrap();
    assert_eq!(w.bit_pos(), pos_ia5 + 6 + ia5_sample.len() * 7);

    // VisibleString & PrintableString (7-bit raw).
    encode_known_multiplier_string(
        &mut w,
        KnownMultiplierKind::Visible,
        "~Visible~123!",
        1,
        Some(64),
        true,
    )
    .unwrap();
    encode_known_multiplier_string(
        &mut w,
        KnownMultiplierKind::Printable,
        "3GPP TS 38.331 (NR-RRC): OK?",
        0,
        None,
        false,
    )
    .unwrap();

    // Custom compacted 2-bit alphabet: FROM("ABCD") -> 4 chars -> b_U = 2, compacted = true.
    let custom_chars = [b'A' as u32, b'B' as u32, b'C' as u32, b'D' as u32];
    let custom_alpha = AlphabetEntry {
        chars_start: 0,
        char_count: 4,
        aper_bits: 2,
        uper_bits: 2,
        compacted: AlphabetCompactFlags::APER | AlphabetCompactFlags::UPER,
        _pad: 0,
        max_code: b'D' as u32,
    };
    let pos_custom = w.bit_pos();
    encode_custom_alphabet_string(
        &mut w,
        &custom_alpha,
        &custom_chars,
        "DCBAAD",
        6,
        Some(6),
        false,
    )
    .unwrap();
    assert_eq!(w.bit_pos(), pos_custom + 6 * 2);

    // UTF8String (unconstrained unaligned octets).
    let utf8_sample = "NR-RRC 5G 基站 🚀";
    encode_utf8_string(&mut w, utf8_sample).unwrap();

    let encoded = finish_uper_pdu(&mut w).unwrap();

    let mut arena_buf = [0u8; 2048];
    let mut arena = BumpArena::new(&mut arena_buf);
    let mut r = BitReader::new(encoded);
    assert_eq!(r.read_bits(5).unwrap(), 0b10101);
    assert_eq!(
        decode_known_multiplier_string(
            &mut r,
            &mut arena,
            KnownMultiplierKind::Numeric,
            11,
            Some(11),
            false,
        )
        .unwrap(),
        " 0123456789"
    );
    assert_eq!(
        decode_known_multiplier_string(
            &mut r,
            &mut arena,
            KnownMultiplierKind::Ia5,
            0,
            Some(32),
            false,
        )
        .unwrap(),
        ia5_sample
    );
    assert_eq!(
        decode_known_multiplier_string(
            &mut r,
            &mut arena,
            KnownMultiplierKind::Visible,
            1,
            Some(64),
            true,
        )
        .unwrap(),
        "~Visible~123!"
    );
    assert_eq!(
        decode_known_multiplier_string(
            &mut r,
            &mut arena,
            KnownMultiplierKind::Printable,
            0,
            None,
            false,
        )
        .unwrap(),
        "3GPP TS 38.331 (NR-RRC): OK?"
    );
    assert_eq!(
        decode_custom_alphabet_string(
            &mut r,
            &mut arena,
            &custom_alpha,
            &custom_chars,
            6,
            Some(6),
            false,
        )
        .unwrap(),
        "DCBAAD"
    );
    assert_eq!(decode_utf8_string(&mut r, &mut arena).unwrap(), utf8_sample);

    // Invalid character rejection.
    let mut err_buf = [0u8; 32];
    let mut we = BitWriter::new(&mut err_buf);
    assert_eq!(
        encode_known_multiplier_string(
            &mut we,
            KnownMultiplierKind::Printable,
            "bad@char",
            0,
            Some(16),
            false,
        ),
        Err(CodecError::InvalidCharacter)
    );
}

// -----------------------------------------------------------------------
// 5. SIMD Batch Constrained `u16` (RRC `SEQUENCE (SIZE(1..32)) OF INTEGER (0..1023)`)
// -----------------------------------------------------------------------

#[test]
fn simd_batch_constrained_u16_rrc_sequence_of_integer() {
    // RRC pattern: SEQUENCE (SIZE(1..32)) OF INTEGER (0..1023) (5-bit len + 10-bit packed elements).
    let values: Vec<u16> = (0..32).map(|i| ((i * 31 + 17) & 1023) as u16).collect();
    for lead_bits in 0..8u32 {
        let mut buf = [0u8; 256];
        let mut w = BitWriter::new(&mut buf);
        let lead_val = if lead_bits == 0 {
            0
        } else {
            (1u64 << lead_bits) - 1
        };
        w.write_bits(lead_val, lead_bits).unwrap();
        encode_length_constrained(&mut w, 1, 32, values.len()).unwrap();
        encode_batch_constrained_u16(&mut w, &values, 0, 1024).unwrap();
        w.write_bits(0b101, 3).unwrap();

        let (encoded, total_bits) = w.finish_bit_len().unwrap();
        assert_eq!(total_bits, (lead_bits as usize) + 5 + 32 * 10 + 3);

        // Verify bit-for-bit equality against scalar per-element encode!
        let mut scalar_buf = [0u8; 256];
        let mut ws = BitWriter::new(&mut scalar_buf);
        ws.write_bits(lead_val, lead_bits).unwrap();
        encode_length_constrained(&mut ws, 1, 32, values.len()).unwrap();
        for &v in &values {
            encode_constrained_int(&mut ws, 0, 1024, v as i64).unwrap();
        }
        ws.write_bits(0b101, 3).unwrap();
        let (scalar_enc, _) = ws.finish_bit_len().unwrap();
        assert_eq!(encoded, scalar_enc);

        // Decode with SIMD batch kernel into BumpArena.
        let mut arena_buf = [0u8; 512];
        let mut arena = BumpArena::new(&mut arena_buf);
        let mut r = BitReader::new(encoded);
        assert_eq!(r.read_bits(lead_bits).unwrap(), lead_val);
        let count = decode_length_constrained(&mut r, 1, 32).unwrap();
        assert_eq!(count, 32);
        let decoded = decode_batch_constrained_u16(&mut r, &mut arena, count, 0, 1024).unwrap();
        assert_eq!(decoded, values.as_slice());
        assert_eq!(r.read_bits(3).unwrap(), 0b101);
    }

    // Cross-tile (>128 elements) with non-zero lower bound & non-power-of-two range (k=4, 8, 12, 16).
    for &(lb, range, count) in &[
        (10u16, 15u32, 257usize),    // k=4, non-pow2
        (100, 200, 130),             // k=8, non-pow2
        (500, 3300, 200),            // k=12, RRC 0..3299 shifted
        (0, 65_536, 150),            // k=16, full u16
    ] {
        let vals: Vec<u16> = (0..count)
            .map(|i| lb + ((i as u32 * 37 + 5) % range) as u16)
            .collect();
        let mut buf = vec![0u8; count * 2 + 16];
        let mut w = BitWriter::new(&mut buf);
        w.write_bits(0b11, 2).unwrap();
        encode_batch_constrained_u16(&mut w, &vals, lb, range).unwrap();
        let enc = finish_uper_pdu(&mut w).unwrap();

        let mut arena_buf = vec![0u8; count * 2 + 64];
        let mut arena = BumpArena::new(&mut arena_buf);
        let mut r = BitReader::new(enc);
        assert_eq!(r.read_bits(2).unwrap(), 0b11);
        let dec = decode_batch_constrained_u16(&mut r, &mut arena, count, lb, range).unwrap();
        assert_eq!(dec, vals.as_slice());
    }
}

#[test]
fn simd_batch_fixed_struct_rrc_meas_result_list() {
    // RRC pattern: SEQUENCE (SIZE(1..32)) OF SEQUENCE { pci(10b), rsrp(7b), rsrq(7b) } (stride = 24b).
    #[derive(Copy, Clone, Debug, PartialEq, Eq)]
    struct MeasCell {
        pci: u16,
        rsrp: u8,
        rsrq: u8,
    }

    let cells: Vec<MeasCell> = (0..32)
        .map(|i| MeasCell {
            pci: ((i * 31 + 17) & 1023) as u16,
            rsrp: ((i * 5 + 3) & 127) as u8,
            rsrq: ((i * 3 + 11) & 127) as u8,
        })
        .collect();

    for lead_bits in 0..8u32 {
        let lead_val = if lead_bits == 0 {
            0
        } else {
            (1u64 << lead_bits) - 1
        };

        let mut buf = [0u8; 256];
        let mut w = BitWriter::new(&mut buf);
        w.write_bits(lead_val, lead_bits).unwrap();
        encode_length_constrained(&mut w, 1, 32, cells.len()).unwrap();
        crate::encode_batch_fixed_struct::<MeasCell, 24, _>(&mut w, &cells, |c| {
            Ok(((c.pci as u64) << 14) | ((c.rsrp as u64) << 7) | (c.rsrq as u64))
        })
        .unwrap();
        w.write_bits(0b101, 3).unwrap();
        let (encoded, total_bits) = w.finish_bit_len().unwrap();
        assert_eq!(total_bits, (lead_bits as usize) + 5 + 32 * 24 + 3);

        // Compare bit-for-bit against scalar field-by-field encode.
        let mut sbuf = [0u8; 256];
        let mut ws = BitWriter::new(&mut sbuf);
        ws.write_bits(lead_val, lead_bits).unwrap();
        encode_length_constrained(&mut ws, 1, 32, cells.len()).unwrap();
        for c in &cells {
            encode_constrained_int(&mut ws, 0, 1024, c.pci as i64).unwrap();
            encode_constrained_int(&mut ws, 0, 128, c.rsrp as i64).unwrap();
            encode_constrained_int(&mut ws, 0, 128, c.rsrq as i64).unwrap();
        }
        ws.write_bits(0b101, 3).unwrap();
        let (senc, _) = ws.finish_bit_len().unwrap();
        assert_eq!(encoded, senc);

        // Decode via crate-root re-export into BumpArena.
        let mut arena_buf = [0u8; 512];
        let mut arena = BumpArena::new(&mut arena_buf);
        let mut r = BitReader::new(encoded);
        assert_eq!(r.read_bits(lead_bits).unwrap(), lead_val);
        let count = decode_length_constrained(&mut r, 1, 32).unwrap();
        let decoded =
            crate::decode_batch_fixed_struct::<MeasCell, 24, _>(&mut r, &mut arena, count, |win| {
                Ok(MeasCell {
                    pci: ((win >> 14) & 0x3FF) as u16,
                    rsrp: ((win >> 7) & 0x7F) as u8,
                    rsrq: (win & 0x7F) as u8,
                })
            })
            .unwrap();
        assert_eq!(decoded, cells.as_slice());
        assert_eq!(r.read_bits(3).unwrap(), 0b101);
    }
}

// -----------------------------------------------------------------------
// 6. ENUMERATED, Open Type & SIMD IOC Lookup
// -----------------------------------------------------------------------

#[test]
fn enumerated_open_type_and_ioc_lookup() {
    let mut buf = [0u8; 256];
    let mut w = BitWriter::new(&mut buf);
    let mut pred = OpenTypeLenPredictor::new();

    encode_enumerated(&mut w, 1, false, EnumIndex::Root(0)).unwrap(); // 0 bits!
    assert_eq!(w.bit_pos(), 0);
    encode_enumerated(&mut w, 8, false, EnumIndex::Root(5)).unwrap(); // 3 bits
    encode_enumerated(&mut w, 3, true, EnumIndex::Root(2)).unwrap(); // 1 + 2 = 3 bits
    encode_enumerated(&mut w, 3, true, EnumIndex::Extension(0)).unwrap(); // 1 + 7 = 8 bits
    encode_enumerated(&mut w, 3, true, EnumIndex::Extension(64)).unwrap(); // 1 + 17 = 18 bits

    // Unaligned Open Type containing 3-bit value (padded to 1 octet `0xA0`).
    encode_open_type_predicted(&mut w, 7, &mut pred, |sub| {
        encode_bool(sub, true)?;
        encode_constrained_int(sub, 0, 4, 1)
    })
    .unwrap();

    // Unaligned empty Open Type -> MUST emit len=1, 0x00!
    encode_open_type_predicted(&mut w, 8, &mut pred, |_sub| Ok(())).unwrap();

    let enc = finish_uper_pdu(&mut w).unwrap();
    let mut arena_buf = [0u8; 128];
    let mut arena = BumpArena::new(&mut arena_buf);
    let mut r = BitReader::new(enc);

    assert_eq!(decode_enumerated(&mut r, 1, false).unwrap(), EnumIndex::Root(0));
    assert_eq!(decode_enumerated(&mut r, 8, false).unwrap(), EnumIndex::Root(5));
    assert_eq!(decode_enumerated(&mut r, 3, true).unwrap(), EnumIndex::Root(2));
    assert_eq!(
        decode_enumerated(&mut r, 3, true).unwrap(),
        EnumIndex::Extension(0)
    );
    assert_eq!(
        decode_enumerated(&mut r, 3, true).unwrap(),
        EnumIndex::Extension(64)
    );
    let ot1 = decode_open_type_slice(&mut r, &mut arena).unwrap();
    assert_eq!(ot1, &[0b1010_0000]);
    let ot2 = decode_open_type_slice(&mut r, &mut arena).unwrap();
    assert_eq!(ot2, &[0x00]);

    // IOC lookup across DenseLut, SimdSoaU16 (using vasn-simd!), and SortedI64.
    let sets = [
        IocSetEntry {
            kind: IocDispatchKind::DenseLut.as_u8(),
            extensible: 1,
            key_member_offset: -2,
            _pad: 0,
            base_or_keys_start: 10,
            types_start: 0,
            count: 3,
            criticalities_start: NO_CRITICALITIES,
        },
        IocSetEntry {
            kind: IocDispatchKind::SimdSoaU16.as_u8(),
            extensible: 0,
            key_member_offset: -2,
            _pad: 0,
            base_or_keys_start: 0,
            types_start: 3,
            count: 4,
            criticalities_start: NO_CRITICALITIES,
        },
        IocSetEntry {
            kind: IocDispatchKind::SortedI64.as_u8(),
            extensible: 1,
            key_member_offset: -1,
            _pad: 0,
            base_or_keys_start: 0,
            types_start: 7,
            count: 2,
            criticalities_start: NO_CRITICALITIES,
        },
    ];
    let keys_u16 = [2u16, 17, 59, 105];
    let keys_i64 = [-50i64, 1_000_000];
    let types = [
        TypeId::new(10),
        TypeId::INVALID,
        TypeId::new(12),
        TypeId::new(20),
        TypeId::new(21),
        TypeId::new(22),
        TypeId::new(23),
        TypeId::new(30),
        TypeId::new(31),
    ];
    let ioc = IocTables {
        sets: &sets,
        keys_u16: &keys_u16,
        keys_i64: &keys_i64,
        types: &types,
        criticalities: &[],
        presences: &[],
        decl_ranks: &[],
    };
    assert_eq!(
        lookup_ioc_uper(&ioc, IocSetId::new(0), 10),
        IocLookupResult::Matched(TypeId::new(10))
    );
    assert_eq!(
        lookup_ioc_uper(&ioc, IocSetId::new(0), 11),
        IocLookupResult::UnknownExtensible
    );
    assert_eq!(
        lookup_ioc_uper(&ioc, IocSetId::new(1), 59),
        IocLookupResult::Matched(TypeId::new(22))
    );
    assert_eq!(
        lookup_ioc_uper(&ioc, IocSetId::new(1), 60),
        IocLookupResult::UnknownReject
    );
    assert_eq!(
        lookup_ioc_uper(&ioc, IocSetId::new(2), -50),
        IocLookupResult::Matched(TypeId::new(30))
    );
    assert_eq!(
        lookup_ioc_uper(&ioc, IocSetId::new(2), 999),
        IocLookupResult::UnknownExtensible
    );
}

#[test]
fn batch_constrained_i8_and_i16_signed_ranges_all_offsets_and_errors() {
    // 1. Signed `i8`: full 8-bit (-128..=127), non-pow2 negative-to-positive (-50..=49),
    //    exact pow2 (-10..=5), non-negative (0..=99), and 0-bit constant (-100..=-100).
    let i8_cases: &[(i8, u16, &[usize])] = &[
        (-128, 256, &[0, 1, 15, 16, 17, 256, 300]),
        (-50, 100, &[0, 1, 7, 16, 33, 257]),
        (-10, 16, &[0, 1, 16, 65]),
        (0, 100, &[0, 1, 17, 64]),
        (-100, 1, &[0, 1, 32]),
    ];
    let mut enc_buf = [0u8; 2048];
    let mut scalar_buf = [0u8; 2048];
    let mut arena_buf = [0u8; 4096];

    for &(lb, range, counts) in i8_cases {
        for &count in counts {
            let vals: Vec<i8> = (0..count)
                .map(|i| {
                    let off = (i * 37 + 13) % (range as usize);
                    (lb as i32 + off as i32) as i8
                })
                .collect();

            for lead_bits in 0u32..8 {
                let lead_val = if lead_bits == 0 {
                    0u64
                } else {
                    (0xAAu64) & ((1u64 << lead_bits) - 1)
                };

                // Batch encode vs scalar encode bit-for-bit identity.
                let mut w = BitWriter::new(&mut enc_buf);
                w.write_bits(lead_val, lead_bits).unwrap();
                encode_batch_constrained_i8(&mut w, &vals, lb, range).unwrap();
                w.write_bits(0b101, 3).unwrap();
                let (encoded, batch_bits) = w.finish_bit_len().unwrap();

                let mut ws = BitWriter::new(&mut scalar_buf);
                ws.write_bits(lead_val, lead_bits).unwrap();
                for &v in &vals {
                    encode_constrained_int(&mut ws, lb as i64, range as u64, v as i64).unwrap();
                }
                ws.write_bits(0b101, 3).unwrap();
                let (scalar_enc, scalar_bits) = ws.finish_bit_len().unwrap();
                assert_eq!(batch_bits, scalar_bits, "i8 lb={lb} range={range} count={count}");
                assert_eq!(encoded, scalar_enc, "i8 lb={lb} range={range} count={count} lead={lead_bits}");

                // Batch decode back into BumpArena.
                let mut arena = BumpArena::new(&mut arena_buf);
                let mut r = BitReader::new(encoded);
                assert_eq!(r.read_bits(lead_bits).unwrap(), lead_val);
                let decoded = decode_batch_constrained_i8(&mut r, &mut arena, count, lb, range).unwrap();
                assert_eq!(decoded, vals.as_slice());
                assert_eq!(r.read_bits(3).unwrap(), 0b101);
            }
        }
    }

    // Signed i8 out-of-range encode and decode rejections.
    {
        let mut w = BitWriter::new(&mut enc_buf);
        assert_eq!(
            encode_batch_constrained_i8(&mut w, &[-51], -50, 100),
            Err(CodecError::InvalidConstraint)
        );
        let mut w2 = BitWriter::new(&mut enc_buf);
        assert_eq!(
            encode_batch_constrained_i8(&mut w2, &[50], -50, 100),
            Err(CodecError::InvalidConstraint)
        );
        // Invalid spec (lb + range - 1 > 127)
        let mut w3 = BitWriter::new(&mut enc_buf);
        assert_eq!(
            encode_batch_constrained_i8(&mut w3, &[100], 100, 30),
            Err(CodecError::InvalidConstraint)
        );
        // Wire raw offset 100 >= range 100 (7 bits = 0b110_0100)
        let bad_wire = [0b1100_1000u8; 4];
        let mut arena = BumpArena::new(&mut arena_buf);
        let mut r = BitReader::new(&bad_wire);
        assert_eq!(
            decode_batch_constrained_i8(&mut r, &mut arena, 1, -50, 100),
            Err(CodecError::InvalidConstraint)
        );
    }

    // 2. Signed `i16`: full 16-bit (-32768..=32767), 12-bit non-pow2 (-2000..=1000),
    //    10-bit pow2 (-512..=511), 4-bit (-12..=3), and 0-bit constant (-1234..=-1234).
    let i16_cases: &[(i16, u32, &[usize])] = &[
        (-32768, 65536, &[0, 1, 7, 8, 9, 130]),
        (-2000, 3001, &[0, 1, 7, 8, 9, 128, 150]),
        (-512, 1024, &[0, 1, 16, 133]),
        (-12, 16, &[0, 1, 17, 64]),
        (-1234, 1, &[0, 1, 16]),
    ];

    for &(lb, range, counts) in i16_cases {
        for &count in counts {
            let vals: Vec<i16> = (0..count)
                .map(|i| {
                    let off = (i * 251 + 7) % (range as usize);
                    (lb as i32 + off as i32) as i16
                })
                .collect();

            for lead_bits in 0u32..8 {
                let lead_val = if lead_bits == 0 {
                    0u64
                } else {
                    (0x55u64) & ((1u64 << lead_bits) - 1)
                };

                let mut w = BitWriter::new(&mut enc_buf);
                w.write_bits(lead_val, lead_bits).unwrap();
                encode_batch_constrained_i16(&mut w, &vals, lb, range).unwrap();
                w.write_bits(0b110, 3).unwrap();
                let (encoded, batch_bits) = w.finish_bit_len().unwrap();

                let mut ws = BitWriter::new(&mut scalar_buf);
                ws.write_bits(lead_val, lead_bits).unwrap();
                for &v in &vals {
                    encode_constrained_int(&mut ws, lb as i64, range as u64, v as i64).unwrap();
                }
                ws.write_bits(0b110, 3).unwrap();
                let (scalar_enc, scalar_bits) = ws.finish_bit_len().unwrap();
                assert_eq!(batch_bits, scalar_bits, "i16 lb={lb} range={range} count={count}");
                assert_eq!(encoded, scalar_enc, "i16 lb={lb} range={range} count={count} lead={lead_bits}");

                let mut arena = BumpArena::new(&mut arena_buf);
                let mut r = BitReader::new(encoded);
                assert_eq!(r.read_bits(lead_bits).unwrap(), lead_val);
                let decoded = decode_batch_constrained_i16(&mut r, &mut arena, count, lb, range).unwrap();
                assert_eq!(decoded, vals.as_slice());
                assert_eq!(r.read_bits(3).unwrap(), 0b110);
            }
        }
    }

    // Signed i16 out-of-range encode and decode rejections.
    {
        let mut w = BitWriter::new(&mut enc_buf);
        assert_eq!(
            encode_batch_constrained_i16(&mut w, &[-2001], -2000, 3001),
            Err(CodecError::InvalidConstraint)
        );
        let mut w2 = BitWriter::new(&mut enc_buf);
        assert_eq!(
            encode_batch_constrained_i16(&mut w2, &[1001], -2000, 3001),
            Err(CodecError::InvalidConstraint)
        );
        // Wire raw offset 3001 >= range 3001 (12 bits = 0xBB9)
        let bad_wire = [0xBBu8, 0x90, 0x00, 0x00];
        let mut arena = BumpArena::new(&mut arena_buf);
        let mut r = BitReader::new(&bad_wire);
        assert_eq!(
            decode_batch_constrained_i16(&mut r, &mut arena, 1, -2000, 3001),
            Err(CodecError::InvalidConstraint)
        );
    }
}

#[test]
fn decode_open_type_reader_aligned_padded_unaligned_and_fragmented() {
    let mut arena_mem = vec![0u8; 40_000];

    // 1. Short (<128B), medium (128..16383B), and fragmented (>=16384B) across aligned & unaligned offsets.
    let payloads: [Vec<u8>; 3] = [
        vec![0xDE, 0xAD, 0xBE, 0xEF, 0x5A],
        (0u32..200).map(|i| (i * 7 + 3) as u8).collect(),
        (0u32..16_387).map(|i| (i * 13 + 5) as u8).collect(),
    ];

    for payload in &payloads {
        for lead_bits in [0u32, 1, 3, 7, 8, 16] {
            let lead_val = if lead_bits == 0 {
                0
            } else {
                0xA5A5u64 & ((1u64 << lead_bits) - 1)
            };
            let mut wire = vec![0u8; payload.len() + 64];
            let mut w = BitWriter::new(&mut wire);
            w.write_bits(lead_val, lead_bits).unwrap();
            encode_open_type_raw(&mut w, payload).unwrap();
            w.write_bits(0b10101, 5).unwrap();
            let enc = finish_uper_pdu(&mut w).unwrap().to_vec();

            // Regular BitReader
            {
                let mut arena = BumpArena::new(&mut arena_mem);
                let mut r = BitReader::new(&enc);
                assert_eq!(r.read_bits(lead_bits).unwrap(), lead_val);
                let (mut sub_r, raw) = decode_open_type_reader(&mut r, &mut arena).unwrap();
                assert_eq!(raw, payload.as_slice());
                assert_eq!(sub_r.read_bits(8).unwrap(), payload[0] as u64);
                assert_eq!(r.read_bits(5).unwrap(), 0b10101);
            }

            // PaddedSlice fast path (aligned offsets inherit PaddedSlice!)
            {
                let mut padded_vec = enc.clone();
                padded_vec.resize(enc.len() + 8, 0);
                let padded = PaddedSlice::from_padded(&padded_vec, enc.len()).unwrap();
                let mut arena = BumpArena::new(&mut arena_mem);
                let mut r = BitReader::from_padded(padded);
                assert_eq!(r.read_bits(lead_bits).unwrap(), lead_val);
                let (mut sub_r, raw) = decode_open_type_reader(&mut r, &mut arena).unwrap();
                assert_eq!(raw, payload.as_slice());
                assert_eq!(sub_r.read_bits(8).unwrap(), payload[0] as u64);
                assert_eq!(r.read_bits(5).unwrap(), 0b10101);
            }
        }
    }

    // 2. Depth inheritance on both aligned and unaligned sub-readers.
    for lead_bits in [0u32, 3] {
        let mut wire = [0u8; 16];
        let mut w = BitWriter::new(&mut wire);
        w.write_bits(0, lead_bits).unwrap();
        encode_open_type_raw(&mut w, &[0x42]).unwrap();
        let enc = finish_uper_pdu(&mut w).unwrap();

        let mut arena = BumpArena::new(&mut arena_mem);
        let mut r = BitReader::new_with_depth(enc, MAX_NESTING_DEPTH);
        let _ = r.read_bits(lead_bits).unwrap();
        let (mut sub_r, raw) = decode_open_type_reader(&mut r, &mut arena).unwrap();
        assert_eq!(raw, &[0x42]);
        assert_eq!(sub_r.depth(), MAX_NESTING_DEPTH);
        assert_eq!(sub_r.enter_depth(), Err(CodecError::DepthExceeded));
    }

    // 3. Zero-byte open type rejected with InvalidConstraint (X.691 §11.2.2) at aligned & unaligned offsets.
    {
        let mut arena = BumpArena::new(&mut arena_mem);
        let mut r0 = BitReader::new(&[0x00, 0x00]);
        assert_eq!(
            decode_open_type_reader(&mut r0, &mut arena).err(),
            Some(CodecError::InvalidConstraint)
        );
        let mut r1 = BitReader::new(&[0x00, 0x00]);
        assert_eq!(r1.read_bits(3).unwrap(), 0);
        assert_eq!(
            decode_open_type_reader(&mut r1, &mut arena).err(),
            Some(CodecError::InvalidConstraint)
        );
    }
}

#[test]
fn small_bit_string_uper_parity_and_boundaries() {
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

        // Build canonical MSB-first BitSlice bytes for parity against `encode_bit_string_slice`.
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
            encode_bit_string_slice(&mut wr, ref_bs, lb as usize, Some(ub as usize), false).unwrap();
            wr.write_bits(0b101, 3).unwrap();
            let (enc_ref, bits_ref) = wr.finish_bit_len().unwrap();

            assert_eq!(bits_small, bits_ref, "lb={lb} ub={ub} len={len} lead={lead_bits}");
            assert_eq!(enc_small, enc_ref, "lb={lb} ub={ub} len={len} lead={lead_bits}");

            // Tight unpadded near-EOF decode (no trailing sentinel)
            let mut tight_buf = [0u8; 24];
            let mut wt = BitWriter::new(&mut tight_buf);
            wt.write_bits(lead_val, lead_bits).unwrap();
            encode_small_bit_string(&mut wt, sb, lb, ub).unwrap();
            let (enc_tight, _) = wt.finish_bit_len().unwrap();

            let mut rt = BitReader::new(enc_tight);
            assert_eq!(rt.read_bits(lead_bits).unwrap(), lead_val);
            let dec_tight: SmallBitString<T> = decode_small_bit_string(&mut rt, lb, ub).unwrap();
            assert_eq!(dec_tight, sb, "tight decode lb={lb} ub={ub} len={len} lead={lead_bits}");

            // Padded reader with trailing sentinel
            let mut padded_vec = enc_small.to_vec();
            padded_vec.resize(enc_small.len() + 8, 0);
            let padded = PaddedSlice::from_padded(&padded_vec, enc_small.len()).unwrap();
            let mut rp = BitReader::from_padded(padded);
            assert_eq!(rp.read_bits(lead_bits).unwrap(), lead_val);
            let dec_p: SmallBitString<T> = decode_small_bit_string(&mut rp, lb, ub).unwrap();
            assert_eq!(dec_p, sb);
            assert_eq!(rp.read_bits(3).unwrap(), 0b101);
            for i in 0..len as usize {
                assert_eq!(dec_p.get_bit(i), ref_bs.get_bit(i));
            }
        }
    }

    // u8 bucket: 0..1, 1..8, 0..8
    check_case::<u8>(0, 1, 0, 0);
    check_case::<u8>(0, 1, 1, 1);
    check_case::<u8>(1, 8, 1, 1);
    check_case::<u8>(1, 8, 5, 0b1_0110);
    check_case::<u8>(1, 8, 8, 0xA5);
    check_case::<u8>(0, 8, 0, 0);
    // u16 bucket: 1..16, 2..15
    check_case::<u16>(1, 16, 1, 1);
    check_case::<u16>(1, 16, 11, 0x5AD);
    check_case::<u16>(1, 16, 16, 0xBEEF);
    check_case::<u16>(2, 15, 7, 0x55);
    // u32 bucket: 1..32 (LTE RRC bit strings), 0..24
    check_case::<u32>(1, 32, 1, 1);
    check_case::<u32>(1, 32, 17, 0x1_ABCD);
    check_case::<u32>(1, 32, 32, 0xDEAD_BEEF);
    check_case::<u32>(0, 24, 0, 0);
    // u64 bucket: fast single-window edge (len_bits + ub <= 56) & slow path (57..=64)
    check_case::<u64>(1, 50, 50, 0x0003_ABCD_1234_5678);
    check_case::<u64>(1, 56, 33, 0x0001_55AA_33CC_00FF);
    check_case::<u64>(1, 58, 58, 0x03FF_1234_5678_9ABC);
    check_case::<u64>(0, 64, 0, 0);
    check_case::<u64>(0, 64, 64, 0xFEDC_BA98_7654_3210);
    check_case::<u64>(1, 64, 64, 0x8000_0000_0000_0001);

    // Invalid wire length (raw offset > ub - lb): for (1..=6), range=6 (3 bits), raw=6 -> invalid
    let mut r_bad = BitReader::new(&[0b1100_0000, 0x00]);
    assert_eq!(
        decode_small_bit_string::<u8>(&mut r_bad, 1, 6),
        Err(CodecError::InvalidConstraint)
    );
    // Encode rejects out-of-range length
    let mut enc = [0u8; 8];
    let mut w_bad = BitWriter::new(&mut enc);
    assert_eq!(
        encode_small_bit_string(&mut w_bad, SmallBitString8::new(0, 0), 1, 8),
        Err(CodecError::InvalidConstraint)
    );
    assert_eq!(
        encode_small_bit_string(&mut w_bad, SmallBitString8::new(0, 7), 1, 6),
        Err(CodecError::InvalidConstraint)
    );
}

// -----------------------------------------------------------------------
// 7. REAL `tshark 4.2.2` LTE RRC `RRCConnectionRequest` (`412deadbeef6`)
//    AND NR RRC `RRCSetupRequest` (`154aaccef108`) — BOTH Direct UPER
//    Primitives AND table-mode `#[repr(C)]` `offset_of!` Table Engine!
// -----------------------------------------------------------------------


