//! `vasn-codec-aper`: Dedicated `#![no_std]` Aligned PER (ITU-T X.691 APER) runtime engine.
//!
//! Strictly isolated from UPER (`vasn-codec-uper`) and heap/tracing crates (`vasn-value`,
//! `vasn-tracer`) to keep APER hot paths branch-free and zero-allocation (see `AGENTS.md §1`, `§4`).
//!
//! Generated Rust codec code only needs `use vasn_codec_aper::*;` to access all APER primitives,
//! the Tier 0 `#[repr(C)]` `offset_of!` table engine, `BitReader`/`BitWriter`/`PaddedSlice`, and
//! `vasn_simd` runtime containers (`BumpArena`, `FixedVec`, `AsnOpt`, `BitSlice`,
//! `OpenTypeLenPredictor`, `CodecError`).

#![no_std]

#[cfg(test)]
extern crate alloc;

pub mod primitives;
pub mod table;

pub use primitives::*;
pub use table::*;
pub use vasn_simd::{
    AsnOpt, BitReader, BitSlice, BitWriter, BumpArena, CodecError, FixedVec, MAX_NESTING_DEPTH,
    OpenTypeLenPredictor, PaddedSlice,
};

/// Active compile-time SIMD backend compiled into the APER codec runtime.
pub const APER_SIMD_BACKEND: &str = vasn_simd::ACTIVE_BACKEND;

/// `vasn-ir` schema version supported by this APER runtime.
pub const APER_IR_SCHEMA_VERSION: u32 = vasn_ir::IR_SCHEMA_VERSION;

#[cfg(test)]
mod tests {
    use alloc::vec;
    use alloc::vec::Vec;
    use core::mem::{align_of, offset_of, size_of};

    use vasn_ir::{
        AlphabetCompactFlags, AlphabetEntry, AperRegime, AperTypeDesc, IocDispatchKind,
        IocLookupResult, IocSetEntry, IocSetId, IocTables, IrTables, NO_CRITICALITIES, TypeFlags,
        TypeId, TypeKind, WideRangeEntry,
    };

    use super::*;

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

    // -----------------------------------------------------------------------
    // Real 35-byte `tshark 4.2.2` S1AP `S1SetupRequest` decode & bit-exact
    // re-encode via BOTH direct APER primitives AND Tier 0 `table::*` structs!
    // -----------------------------------------------------------------------

    #[derive(Copy, Clone, Debug, PartialEq, Eq)]
    enum EnbId {
        MacroEnbId(u32), // BIT STRING (SIZE(20))
        HomeEnbId(u32),  // BIT STRING (SIZE(28))
    }

    #[repr(C)]
    #[derive(Clone, Debug, PartialEq, Eq)]
    struct GlobalEnbId {
        plmn_identity: [u8; 3],
        enb_id: EnbId,
        ie_extensions: AsnOpt<u8>,
    }

    #[repr(C)]
    #[derive(Clone, Debug, PartialEq, Eq)]
    struct SupportedTaItem {
        tac: [u8; 2],
        broadcast_plmns: FixedVec<[u8; 3], 6>,
        ie_extensions: AsnOpt<u8>,
    }

    /// Custom codec for `ENB-ID ::= CHOICE { macroENB-ID BIT STRING (SIZE(20)), homeENB-ID BIT STRING (SIZE(28)), ... }`.
    ///
    /// # Safety
    /// `dst` must point to properly aligned writable memory for `EnbId`.
    unsafe fn decode_enb_id<'a>(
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
    unsafe fn encode_enb_id(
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
    unsafe fn decode_bplmns<'a>(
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
    unsafe fn encode_bplmns(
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

        // Build minimal IR + Tier 0 StructLayouts for `GlobalEnbId` (struct 0) and `SupportedTaItem` (struct 1).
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
                storage_kind: FieldStorageKind::FixedBytes.as_u8(),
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
                storage_kind: FieldStorageKind::FixedBytes.as_u8(),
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

        let custom_codecs = [
            CustomCodecEntry {
                decode: decode_enb_id,
                encode: encode_enb_id,
                field_size: size_of::<EnbId>() as u16,
                field_align: align_of::<EnbId>() as u16,
            },
            CustomCodecEntry {
                decode: decode_bplmns,
                encode: encode_bplmns,
                field_size: size_of::<FixedVec<[u8; 3], 6>>() as u16,
                field_align: align_of::<FixedVec<[u8; 3], 6>>() as u16,
            },
        ];

        let schema = AperTableSchema {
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
            struct_exts: &[],
            ext_items: &[],
            choices: &[],
            ioc_tables: &[],
            ioc_keys_u16: &[],
            ioc_keys_i64: &[],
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

            // IE 0: id = 59 (id-Global-ENB-ID), crit = reject(0), decoded via Tier 0 `decode_struct`!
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

            // IE 1: id = 64 (id-SupportedTAs), crit = reject(0), item decoded via Tier 0 `decode_struct`!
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

            // Bit-for-bit re-encode using BOTH direct APER primitives AND Tier 0 `encode_struct`!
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

                // IE 0 via Tier 0 `encode_struct`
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

                // IE 1 via Tier 0 `encode_struct`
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
    // Tier 0 NestedSeq, all scalar/wide/slice kinds, AsnOpt alignment,
    // and unknown extension skipping on decode
    // -----------------------------------------------------------------------

    #[repr(C)]
    #[derive(Copy, Clone, Debug, PartialEq, Eq)]
    struct InnerSeq {
        flag: bool,
        wide: i128,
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
        enum_val: u32,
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
                storage_kind: FieldStorageKind::FixedBitsU32.as_u8(),
                is_optional: 0,
                opt_value_offset: 0,
                aux: 20,
            },
            FieldLayoutEntry {
                offset: offset_of!(OuterSeq<'_>, enum_val) as u32,
                type_id: TypeId::new(8),
                storage_kind: FieldStorageKind::EnumU32.as_u8(),
                is_optional: 0,
                opt_value_offset: 0,
                aux: 0,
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
            custom_codecs: &[],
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
            enum_val: 5, // extension index 2 (3 root + 2)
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

        /// Never-called callback proving validation rejects bad size/align before invoking `Custom`.
        ///
        /// # Safety
        /// Must never be invoked in this negative test.
        unsafe fn panic_decode<'a>(
            _reader: &mut BitReader<'a>,
            _arena: &mut BumpArena<'a>,
            _dst: *mut u8,
        ) -> Result<(), CodecError> {
            panic!("custom decode callback must not run on invalid layout")
        }

        /// # Safety
        /// Must never be invoked in this negative test.
        unsafe fn panic_encode(
            _writer: &mut BitWriter<'_>,
            _predictor: &mut OpenTypeLenPredictor,
            _src: *const u8,
        ) -> Result<(), CodecError> {
            panic!("custom encode callback must not run on invalid layout")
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
            custom_codecs: &[],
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

        // 2. `CustomCodecEntry` with oversized `field_size` or invalid `field_align` must be rejected
        //    before invoking `decode` or `encode`.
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
            let bad_custom = [CustomCodecEntry {
                decode: panic_decode,
                encode: panic_encode,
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
                custom_codecs: &bad_custom,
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
            };

            let mut arena2 = BumpArena::new(&mut arena_mem);
            // SAFETY: Validation rejects `bad_custom` before invoking `panic_decode`.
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
            // SAFETY: Validation rejects `bad_custom` before invoking `panic_encode`.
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
}

