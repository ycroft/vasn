//! Zero-dependency release microbenchmark driver for `vasn` Phase 3 baseline (`AGENTS.md §8.3`).
//!
//! Linked and executed by `benches/run_phase3_baseline.sh` under both:
//! - Default `x86_64` (`SWAR`)
//! - `-C target-feature=+avx2,+bmi2` (`AVX2+BMI2`)
//!
//! Verifies bit-for-bit round-trip identity (`decode -> encode == wire`) on every generated codec
//! tier BEFORE timing, warms up caches and [`OpenTypeLenPredictor`], then measures median
//! latency (`ns/msg`), packet rate (`Mpps`), and wire throughput (`Gbps`) across multiple rounds
//! using [`std::hint::black_box`] and [`std::time::Instant`].

use std::hint::black_box;
use std::time::Instant;

use vasn_codec_aper::BumpArena as AperArena;
use vasn_codec_aper::OpenTypeLenPredictor as AperPred;
use vasn_codec_uper::{
    BitReader, BitWriter, BumpArena as UperArena, OpenTypeLenPredictor as UperPred, finish_uper_pdu,
};

/// Number of timed rounds per benchmark (median reported; min..max spread printed for noise audit).
const ROUNDS: usize = 7;

/// 35-byte `tshark 4.2.2`-verified S1AP `S1SetupRequest` APER PDU.
const S1AP_35B: [u8; 35] = [
    0x00, 0x11, 0x00, 0x1f, 0x00, 0x00, 0x03, 0x00, 0x3b, 0x00, 0x08, 0x00, 0x00, 0xf1, 0x10, 0x00,
    0x00, 0x01, 0x90, 0x00, 0x40, 0x00, 0x07, 0x00, 0x00, 0x00, 0x40, 0x00, 0xf1, 0x10, 0x00, 0x89,
    0x40, 0x01, 0x40,
];

/// 55-byte S1AP `S1SetupRequest` APER PDU (with `eNBname` + 2 Broadcast PLMNs).
const S1AP_55B: [u8; 55] = [
    0x00, 0x11, 0x00, 0x33, 0x00, 0x00, 0x04, 0x00, 0x3b, 0x00, 0x08, 0x00, 0x02, 0xf8, 0x39, 0x00,
    0x12, 0x34, 0x50, 0x00, 0x3c, 0x40, 0x0d, 0x05, 0x00, 0x76, 0x61, 0x73, 0x6e, 0x2d, 0x65, 0x4e,
    0x42, 0x2d, 0x34, 0x32, 0x00, 0x40, 0x00, 0x0a, 0x00, 0x04, 0x8d, 0x08, 0x02, 0xf8, 0x39, 0x00,
    0xf1, 0x10, 0x00, 0x89, 0x40, 0x01, 0x60,
];

/// 6-byte LTE RRC `UL-CCCH-Message` (`RRCConnectionRequest`, S-TMSI `0x12 / 0xDEADBEEF`, UPER).
const LTE_UL_CCCH_6B: [u8; 6] = [0x41, 0x2d, 0xea, 0xdb, 0xee, 0xf6];

/// 6-byte NR RRC `UL-CCCH-Message` (`RRCSetupRequest`, `mo-Data`, UPER).
const NR_UL_CCCH_6B: [u8; 6] = [0x15, 0x4a, 0xac, 0xce, 0xf1, 0x08];

#[derive(Clone, Copy)]
struct TimingStats {
    median_ns: f64,
    min_ns: f64,
    max_ns: f64,
}

impl TimingStats {
    fn mpps(self) -> f64 {
        1_000.0 / self.median_ns
    }

    fn gbps(self, wire_bytes: usize) -> f64 {
        (wire_bytes as f64 * 8.0) / self.median_ns
    }
}

fn measure<F: FnMut()>(warmup_iters: usize, round_iters: usize, mut body: F) -> TimingStats {
    for _ in 0..warmup_iters {
        body();
    }

    let mut samples = [0.0f64; ROUNDS];
    for slot in &mut samples {
        let start = Instant::now();
        for _ in 0..round_iters {
            body();
        }
        let elapsed_ns = start.elapsed().as_nanos() as f64;
        *slot = elapsed_ns / (round_iters as f64);
    }

    samples.sort_by(|a, b| a.total_cmp(b));
    TimingStats {
        median_ns: samples[ROUNDS / 2],
        min_ns: samples[0],
        max_ns: samples[ROUNDS - 1],
    }
}

fn print_header() {
    println!(
        "{:<34} {:>5} | {:>10} {:>7} {:>7} | {:>10} {:>7} {:>7} | {:>15}",
        "Benchmark",
        "Bytes",
        "Dec ns/msg",
        "Dec Mpps",
        "Dec Gbps",
        "Enc ns/msg",
        "Enc Mpps",
        "Enc Gbps",
        "Dec [min..max]"
    );
    println!("{}", "-".repeat(120));
}

fn print_row(name: &str, bytes: usize, dec: TimingStats, enc: TimingStats) {
    println!(
        "{:<34} {:>5} | {:>10.2} {:>7.2} {:>7.2} | {:>10.2} {:>7.2} {:>7.2} | [{:>6.2}..{:>6.2}]",
        name,
        bytes,
        dec.median_ns,
        dec.mpps(),
        dec.gbps(bytes),
        enc.median_ns,
        enc.mpps(),
        enc.gbps(bytes),
        dec.min_ns,
        dec.max_ns,
    );
}

macro_rules! bench_s1ap_tier {
    ($mod_name:ident, $label:expr, $payload:expr, $iters:expr) => {{
        let wire: &[u8] = &$payload;
        let mut arena_mem = [0u8; 16384];
        let mut out_buf = [0u8; 256];
        let mut pred = AperPred::new();

        // 1. Strict bit-for-bit round-trip & semantic sanity check before timing.
        {
            let mut arena = AperArena::new(&mut arena_mem);
            let pdu = $mod_name::S1apPdu::decode_pdu(wire, &mut arena)
                .expect(concat!("decode failed for ", $label));
            let $mod_name::S1apPdu::InitiatingMessage(ref init) = pdu else {
                panic!("expected InitiatingMessage for {}", $label);
            };
            assert_eq!(init.procedure_code, 17);
            let reenc = pdu
                .encode_pdu(&mut out_buf, &mut pred)
                .expect(concat!("encode failed for ", $label));
            assert_eq!(
                reenc, wire,
                "round-trip mismatch for {} ({}B)",
                $label,
                wire.len()
            );
        }

        // 2. Decode benchmark (zero-memset O(1) BumpArena per packet).
        let dec_stats = measure($iters / 10, $iters, || {
            let mut arena = AperArena::new(&mut arena_mem);
            let pdu = $mod_name::S1apPdu::decode_pdu(black_box(wire), &mut arena).unwrap();
            black_box(&pdu);
        });

        // 3. Encode benchmark (pre-decoded PDU, steady-state OpenTypeLenPredictor).
        let mut encode_arena_mem = [0u8; 16384];
        let mut encode_arena = AperArena::new(&mut encode_arena_mem);
        let pdu = $mod_name::S1apPdu::decode_pdu(wire, &mut encode_arena).unwrap();
        let _ = pdu.encode_pdu(&mut out_buf, &mut pred).unwrap();
        let enc_stats = measure($iters / 10, $iters, || {
            let encoded = black_box(&pdu)
                .encode_pdu(black_box(&mut out_buf), &mut pred)
                .unwrap();
            black_box(encoded.len());
            black_box(encoded.as_ptr());
        });

        print_row($label, wire.len(), dec_stats, enc_stats);
    }};
}

macro_rules! bench_lte_rrc_tier {
    ($mod_name:ident, $label:expr, $iters:expr) => {{
        let wire: &[u8] = &LTE_UL_CCCH_6B;
        let mut arena_mem = [0u8; 4096];
        let mut out_buf = [0u8; 32];
        let mut pred = UperPred::new();

        {
            let mut arena = UperArena::new(&mut arena_mem);
            let msg = $mod_name::UlCcchMessage::decode_pdu(wire, &mut arena)
                .expect(concat!("decode failed for ", $label));
            let reenc = msg
                .encode_pdu(&mut out_buf, &mut pred)
                .expect(concat!("encode failed for ", $label));
            assert_eq!(reenc, wire, "round-trip mismatch for {}", $label);
        }

        let dec_stats = measure($iters / 10, $iters, || {
            let mut arena = UperArena::new(&mut arena_mem);
            let msg = $mod_name::UlCcchMessage::decode_pdu(black_box(wire), &mut arena).unwrap();
            black_box(&msg);
        });

        let mut encode_arena_mem = [0u8; 4096];
        let mut encode_arena = UperArena::new(&mut encode_arena_mem);
        let msg = $mod_name::UlCcchMessage::decode_pdu(wire, &mut encode_arena).unwrap();
        let enc_stats = measure($iters / 10, $iters, || {
            let encoded = black_box(&msg)
                .encode_pdu(black_box(&mut out_buf), &mut pred)
                .unwrap();
            black_box(encoded.len());
            black_box(encoded.as_ptr());
        });

        print_row($label, wire.len(), dec_stats, enc_stats);
    }};
}

macro_rules! bench_nr_rrc_tier {
    ($mod_name:ident, $label:expr, $iters:expr) => {{
        let wire: &[u8] = &NR_UL_CCCH_6B;
        let mut arena_mem = [0u8; 4096];
        let mut out_buf = [0u8; 32];
        let mut pred = UperPred::new();

        {
            let mut arena = UperArena::new(&mut arena_mem);
            let msg = $mod_name::UlCcchMessage::decode_pdu(wire, &mut arena)
                .expect(concat!("decode failed for ", $label));
            let reenc = msg
                .encode_pdu(&mut out_buf, &mut pred)
                .expect(concat!("encode failed for ", $label));
            assert_eq!(reenc, wire, "round-trip mismatch for {}", $label);
        }

        let dec_stats = measure($iters / 10, $iters, || {
            let mut arena = UperArena::new(&mut arena_mem);
            let msg = $mod_name::UlCcchMessage::decode_pdu(black_box(wire), &mut arena).unwrap();
            black_box(&msg);
        });

        let mut encode_arena_mem = [0u8; 4096];
        let mut encode_arena = UperArena::new(&mut encode_arena_mem);
        let msg = $mod_name::UlCcchMessage::decode_pdu(wire, &mut encode_arena).unwrap();
        let enc_stats = measure($iters / 10, $iters, || {
            let encoded = black_box(&msg)
                .encode_pdu(black_box(&mut out_buf), &mut pred)
                .unwrap();
            black_box(encoded.len());
            black_box(encoded.as_ptr());
        });

        print_row($label, wire.len(), dec_stats, enc_stats);
    }};
}

macro_rules! bench_mini_batch_tier {
    ($mod_name:ident, $label:expr, $samples:expr, $iters:expr) => {{
        let samples: &[u16] = &$samples;
        let mut wire_buf = [0u8; 64];
        let mut pred = UperPred::new();
        let wire_len = {
            let mut w = BitWriter::new(&mut wire_buf);
            $mod_name::encode_mini_measurement_batch(&samples, &mut w, &mut pred)
                .expect(concat!("encode failed for ", $label));
            finish_uper_pdu(&mut w).unwrap().len()
        };
        let wire = &wire_buf[..wire_len];
        assert_eq!(wire.len(), 41, "32x10-bit + 5-bit len = 325 bits = 41 bytes");

        let mut arena_mem = [0u8; 4096];
        let mut out_buf = [0u8; 64];
        {
            let mut arena = UperArena::new(&mut arena_mem);
            let mut r = BitReader::new(wire);
            let dec = $mod_name::decode_mini_measurement_batch(&mut r, &mut arena)
                .expect(concat!("decode failed for ", $label));
            assert_eq!(dec, samples, "sample mismatch for {}", $label);

            let mut w = BitWriter::new(&mut out_buf);
            $mod_name::encode_mini_measurement_batch(&dec, &mut w, &mut pred).unwrap();
            let reenc = finish_uper_pdu(&mut w).unwrap();
            assert_eq!(reenc, wire, "round-trip mismatch for {}", $label);
        }

        let dec_stats = measure($iters / 10, $iters, || {
            let mut arena = UperArena::new(&mut arena_mem);
            let mut r = BitReader::new(black_box(wire));
            let dec = $mod_name::decode_mini_measurement_batch(&mut r, &mut arena).unwrap();
            black_box(dec.len());
            black_box(dec.as_ptr());
        });

        let enc_stats = measure($iters / 10, $iters, || {
            let mut w = BitWriter::new(black_box(&mut out_buf));
            let s = black_box(&samples);
            $mod_name::encode_mini_measurement_batch(s, &mut w, &mut pred).unwrap();
            let encoded = finish_uper_pdu(&mut w).unwrap();
            black_box(encoded.len());
            black_box(encoded.as_ptr());
        });

        print_row($label, wire.len(), dec_stats, enc_stats);
    }};
}

macro_rules! bench_mini_fcb_tier {
    ($mod_name:ident, $label:expr, $iters:expr) => {{
        let fcb = $mod_name::MiniFastControlBlock {
            slot_offset: 27,
            ack_required: true,
            mcs_index: 19,
        };
        let mut wire_buf = [0u8; 16];
        let mut pred = UperPred::new();
        let wire_len = fcb.encode_pdu(&mut wire_buf, &mut pred).unwrap().len();
        let wire = &wire_buf[..wire_len];

        let mut arena_mem = [0u8; 1024];
        let mut out_buf = [0u8; 16];
        {
            let mut arena = UperArena::new(&mut arena_mem);
            let dec = $mod_name::MiniFastControlBlock::decode_pdu(wire, &mut arena).unwrap();
            assert_eq!(dec, fcb);
            let reenc = dec.encode_pdu(&mut out_buf, &mut pred).unwrap();
            assert_eq!(reenc, wire);
        }

        let dec_stats = measure($iters / 10, $iters, || {
            let mut arena = UperArena::new(&mut arena_mem);
            let dec =
                $mod_name::MiniFastControlBlock::decode_pdu(black_box(wire), &mut arena).unwrap();
            black_box(&dec);
        });

        let enc_stats = measure($iters / 10, $iters, || {
            let encoded = black_box(&fcb)
                .encode_pdu(black_box(&mut out_buf), &mut pred)
                .unwrap();
            black_box(encoded.len());
            black_box(encoded.as_ptr());
        });

        print_row($label, wire.len(), dec_stats, enc_stats);
    }};
}

fn bench_simd_microkernels() {
    println!("\n=== Direct `vasn-simd` Kernel Microbenchmarks (backend={}) ===", vasn_simd::active_backend());
    print_header();

    let samples_10b: [u16; 32] = core::array::from_fn(|i| ((i as u16) * 33) & 0x3FF);
    let samples_12b: [u16; 32] = core::array::from_fn(|i| ((i as u16) * 131) & 0xFFF);

    // 1. 32x10-bit @ start_bit=5 (matches UPER MiniMeasurementBatch wire alignment)
    {
        let mut packed = [0u8; 48];
        vasn_simd::ops::batch_int::pack_kbit_u16(&samples_10b, 10, &mut packed, 5).unwrap();
        let mut out = [0u16; 32];
        vasn_simd::ops::batch_int::unpack_kbit_u16(&packed, 5, 10, &mut out).unwrap();
        assert_eq!(out, samples_10b);

        let iters = 500_000;
        let dec = measure(iters / 10, iters, || {
            vasn_simd::ops::batch_int::unpack_kbit_u16(black_box(&packed), 5, 10, black_box(&mut out))
                .unwrap();
            black_box(out[31]);
        });
        let enc = measure(iters / 10, iters, || {
            vasn_simd::ops::batch_int::pack_kbit_u16(
                black_box(&samples_10b),
                10,
                black_box(&mut packed),
                5,
            )
            .unwrap();
            black_box(packed[40]);
        });
        print_row("simd batch_int 32x10b (off=5)", 41, dec, enc);
    }

    // 2. 32x12-bit @ start_bit=0 (hits AVX2 vpshufb/vpsrlw SIMD kernel!)
    {
        let mut packed = [0u8; 48];
        vasn_simd::ops::batch_int::pack_kbit_u16(&samples_12b, 12, &mut packed, 0).unwrap();
        let mut out = [0u16; 32];
        vasn_simd::ops::batch_int::unpack_kbit_u16(&packed, 0, 12, &mut out).unwrap();
        assert_eq!(out, samples_12b);

        let iters = 1_000_000;
        let dec = measure(iters / 10, iters, || {
            vasn_simd::ops::batch_int::unpack_kbit_u16(black_box(&packed), 0, 12, black_box(&mut out))
                .unwrap();
            black_box(out[31]);
        });
        let enc = measure(iters / 10, iters, || {
            vasn_simd::ops::batch_int::pack_kbit_u16(
                black_box(&samples_12b),
                12,
                black_box(&mut packed),
                0,
            )
            .unwrap();
            black_box(packed[47]);
        });
        print_row("simd batch_int 32x12b (off=0)", 48, dec, enc);
    }

    // 3. 32x16-bit @ start_bit=0 (hits AVX2 vpshufb byte-swap kernel!)
    {
        let mut packed = [0u8; 64];
        vasn_simd::ops::batch_int::pack_kbit_u16(&samples_12b, 16, &mut packed, 0).unwrap();
        let mut out = [0u16; 32];
        vasn_simd::ops::batch_int::unpack_kbit_u16(&packed, 0, 16, &mut out).unwrap();
        assert_eq!(out, samples_12b);

        let iters = 1_000_000;
        let dec = measure(iters / 10, iters, || {
            vasn_simd::ops::batch_int::unpack_kbit_u16(black_box(&packed), 0, 16, black_box(&mut out))
                .unwrap();
            black_box(out[31]);
        });
        let enc = measure(iters / 10, iters, || {
            vasn_simd::ops::batch_int::pack_kbit_u16(
                black_box(&samples_12b),
                16,
                black_box(&mut packed),
                0,
            )
            .unwrap();
            black_box(packed[63]);
        });
        print_row("simd batch_int 32x16b (off=0)", 64, dec, enc);
    }
}

fn main() {
    println!(
        "=== vasn Phase 3 Baseline Benchmark (vasn_simd::ACTIVE_BACKEND = {}) ===",
        vasn_simd::active_backend()
    );
    print_header();

    // 1. 3GPP S1AP `S1AP-PDU` (APER): 35B & 55B across Tier 0 / Tier 1 / Hybrid / Tier 2
    bench_s1ap_tier!(s1ap_t0, "S1AP 35B (Tier 0)", S1AP_35B, 100_000);
    bench_s1ap_tier!(s1ap_t1, "S1AP 35B (Tier 1)", S1AP_35B, 100_000);
    bench_s1ap_tier!(s1ap_hybrid, "S1AP 35B (Hybrid hot)", S1AP_35B, 100_000);
    bench_s1ap_tier!(s1ap_t2, "S1AP 35B (Tier 2)", S1AP_35B, 100_000);

    bench_s1ap_tier!(s1ap_t0, "S1AP 55B (Tier 0)", S1AP_55B, 100_000);
    bench_s1ap_tier!(s1ap_t1, "S1AP 55B (Tier 1)", S1AP_55B, 100_000);
    bench_s1ap_tier!(s1ap_hybrid, "S1AP 55B (Hybrid hot)", S1AP_55B, 100_000);
    bench_s1ap_tier!(s1ap_t2, "S1AP 55B (Tier 2)", S1AP_55B, 100_000);

    // 2. 3GPP LTE RRC `UL-CCCH-Message` (UPER): 6B across Tier 0 / Tier 1 / Tier 2
    bench_lte_rrc_tier!(lte_t0, "LTE RRC UL-CCCH 6B (Tier 0)", 500_000);
    bench_lte_rrc_tier!(lte_t1, "LTE RRC UL-CCCH 6B (Tier 1)", 500_000);
    bench_lte_rrc_tier!(lte_t2, "LTE RRC UL-CCCH 6B (Tier 2)", 500_000);

    // 3. 3GPP NR RRC `UL-CCCH-Message` (UPER): 6B across Tier 0 / Tier 1 / Tier 2
    bench_nr_rrc_tier!(nr_t0, "NR RRC UL-CCCH 6B (Tier 0)", 500_000);
    bench_nr_rrc_tier!(nr_t1, "NR RRC UL-CCCH 6B (Tier 1)", 500_000);
    bench_nr_rrc_tier!(nr_t2, "NR RRC UL-CCCH 6B (Tier 2)", 500_000);

    // 4. Mini-RRC `MiniMeasurementBatch` (32x10-bit UPER, 41B) & `MiniFastControlBlock` (2B)
    let batch_samples: [u16; 32] = core::array::from_fn(|i| ((i as u16) * 33) & 0x3FF);
    bench_mini_batch_tier!(mini_t0, "MiniBatch 32x10b 41B (Tier 0)", batch_samples, 250_000);
    bench_mini_batch_tier!(mini_t1, "MiniBatch 32x10b 41B (Tier 1)", batch_samples, 250_000);
    bench_mini_batch_tier!(mini_t2, "MiniBatch 32x10b 41B (Tier 2)", batch_samples, 250_000);

    bench_mini_fcb_tier!(mini_t0, "MiniFastCtrlBlock 2B (Tier 0)", 500_000);
    bench_mini_fcb_tier!(mini_t1, "MiniFastCtrlBlock 2B (Tier 1)", 500_000);
    bench_mini_fcb_tier!(mini_t2, "MiniFastCtrlBlock 2B (Tier 2)", 500_000);

    bench_simd_microkernels();
}
