//! `vasn-codec-uper`: Dedicated `#![no_std]` Unaligned PER (ITU-T X.691 UPER) runtime engine.
//!
//! Strictly isolated from APER (`vasn-codec-aper`) and heap/tracing crates (`vasn-value`,
//! `vasn-tracer`) to keep UPER hot paths branch-free and zero-allocation (see `AGENTS.md §1`, `§4`).
//!
//! Generated Rust codecs only need `use vasn_codec_uper::*;` to access all UPER primitives,
//! the Tier 0 `#[repr(C)]` `offset_of!` table engine, `BitReader`/`BitWriter`/`PaddedSlice`,
//! and runtime containers (`BumpArena`, `FixedVec`, `AsnOpt`, `BitSlice`, `OpenTypeLenPredictor`,
//! `CodecError`).

#![no_std]

#[cfg(test)]
extern crate alloc;

pub mod primitives;
pub mod table;

/// Active compile-time SIMD backend compiled into the UPER codec runtime.
pub const UPER_SIMD_BACKEND: &str = vasn_simd::ACTIVE_BACKEND;

/// `vasn-ir` schema version supported by this UPER runtime.
pub const UPER_IR_SCHEMA_VERSION: u32 = vasn_ir::IR_SCHEMA_VERSION;

pub use primitives::*;
pub use table::*;
pub use vasn_ir::{IocLookupResult, IocSetId, IocTables, IrTables, TypeId};
pub use vasn_simd::{
    AsnOpt, BitReader, BitSlice, BitWriter, BumpArena, CodecError, FixedVec, MAX_NESTING_DEPTH,
    OpenTypeLenPredictor, PaddedSlice,
};

#[cfg(test)]
mod tests {
    use alloc::vec;
    use alloc::vec::Vec;
    use core::mem::{align_of, offset_of, size_of};

    use vasn_ir::{
        AlphabetCompactFlags, AlphabetEntry, IocDispatchKind, IocSetEntry, NO_CRITICALITIES,
        TypeFlags, TypeKind, UperRegime, UperTypeDesc, WideRangeEntry,
    };

    use super::*;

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
            assert_eq!(dec.bit_len, bit_len as u32);
            assert_eq!(dec.bytes, raw.as_slice());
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
        assert_eq!(raw_bs.bit_len, 1);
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

    // -----------------------------------------------------------------------
    // 7. REAL `tshark 4.2.2` LTE RRC `RRCConnectionRequest` (`412deadbeef6`)
    //    AND NR RRC `RRCSetupRequest` (`154aaccef108`) — BOTH Direct UPER
    //    Primitives AND Tier 0 `#[repr(C)]` `offset_of!` Table Engine!
    // -----------------------------------------------------------------------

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

        // --- B. Tier 0 `#[repr(C)]` `offset_of!` Table Engine Decode & Re-Encode ---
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

        unsafe fn decode_lte_ue_id<'a>(
            reader: &mut BitReader<'a>,
            _arena: &mut BumpArena<'a>,
            dst: *mut u8,
        ) -> Result<(), CodecError> {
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

        unsafe fn encode_lte_ue_id(
            writer: &mut BitWriter<'_>,
            _predictor: &mut OpenTypeLenPredictor,
            src: *const u8,
        ) -> Result<(), CodecError> {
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

        let custom_codecs = [CustomCodecEntry {
            decode: decode_lte_ue_id,
            encode: encode_lte_ue_id,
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
            custom_codecs: &custom_codecs,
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

        // --- B. Tier 0 `#[repr(C)]` `offset_of!` Table Engine ---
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
            custom_codecs: &[],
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
    // 8. Tier 0 Engine: `AsnOpt<T>`, Nested Structs, and Skipping Unknown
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

        unsafe fn decode_u16_list<'a>(
            reader: &mut BitReader<'a>,
            arena: &mut BumpArena<'a>,
            dst: *mut u8,
        ) -> Result<(), CodecError> {
            let count = decode_length_constrained(reader, 1, 4)?;
            let slice = decode_batch_constrained_u16(reader, arena, count, 0, 3300)?;
            // SAFETY: Table engine validated `dst` for `&'a [u16]`.
            unsafe { custom_write(dst, slice) };
            Ok(())
        }

        unsafe fn encode_u16_list(
            writer: &mut BitWriter<'_>,
            _predictor: &mut OpenTypeLenPredictor,
            src: *const u8,
        ) -> Result<(), CodecError> {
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

        let custom_codecs = [CustomCodecEntry {
            decode: decode_u16_list,
            encode: encode_u16_list,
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
            custom_codecs: &custom_codecs,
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

    #[test]
    fn table_engine_all_storage_kinds_and_layout_guards() {
        #[repr(C)]
        #[derive(Debug, PartialEq, Eq)]
        struct RichColdSeq<'a> {
            flag: bool,
            plmn: [u8; 3],
            wide_counter: u64,
            cause: EnumIndex,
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
                FieldStorageKind::EnumIndex,
                align_of::<EnumIndex>(),
                0,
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
            custom_codecs: &[],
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
            cause: EnumIndex::Extension(5),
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
            custom_codecs: &[],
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
            custom_codecs: &[],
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
            custom_codecs: &[],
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
            custom_codecs: &[],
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
            custom_codecs: &[],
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
            custom_codecs: &[],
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
            custom_codecs: &[],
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
}
