//! Zero-dependency release microbenchmark driver for `vasn` Phase 5 Performance Self-Evolution
//! (`AGENTS.md §8.3`).
//!
//! Linked and executed by `benches/evolve.py` (and `benches/run_phase3_baseline.sh`) under both:
//! - Default `x86_64` (`SWAR`)
//! - `-C target-feature=+avx2,+bmi2` (`AVX2+BMI2`)
//!
//! CLI options:
//! - `--json`                 Emit pure machine-parseable JSON to stdout (suppressing human tables).
//! - `--only <k1,k2,...>`     Run only benchmarks matching exact keys (comma-separated, repeatable).
//! - `--filter <substr>`      Run only benchmarks whose key contains `<substr>`.
//!
//! For every benchmark, verifies bit-for-bit round-trip identity (`decode -> encode == wire`) or
//! SWAR oracle equivalence BEFORE timing, warms up CPU caches and [`OpenTypeLenPredictor`], then
//! collects **11 timed rounds** reporting `median_ns`, `min_ns`, `max_ns`, `p5_ns`, `p95_ns`,
//! `iqr_pct` (`(p75 - p25) / median * 100`), `mpps`, `gbps`, and `noisy` (`iqr_pct > 5.0`).

use std::env;
use std::hint::black_box;
use std::time::Instant;

use vasn_codec_aper::BumpArena as AperArena;
use vasn_codec_aper::OpenTypeLenPredictor as AperPred;
use vasn_codec_uper::{
    BitReader, BitWriter, BumpArena as UperArena, OpenTypeLenPredictor as UperPred, finish_uper_pdu,
};

/// Number of timed rounds per benchmark (`median_ns` = `p50`, plus `p5`/`p25`/`p75`/`p95`).
const ROUNDS: usize = 11;

/// IQR noise threshold (`(p75 - p25) / median * 100 > 5.0` flags the benchmark as noisy).
const NOISY_IQR_PCT: f64 = 5.0;

/// 35-byte `tshark 4.2.2`-verified S1AP `S1SetupRequest` APER PDU (3 IEs, 1-byte OpenType len).
const S1AP_35B: [u8; 35] = [
    0x00, 0x11, 0x00, 0x1f, 0x00, 0x00, 0x03, 0x00, 0x3b, 0x00, 0x08, 0x00, 0x00, 0xf1, 0x10, 0x00,
    0x00, 0x01, 0x90, 0x00, 0x40, 0x00, 0x07, 0x00, 0x00, 0x00, 0x40, 0x00, 0xf1, 0x10, 0x00, 0x89,
    0x40, 0x01, 0x40,
];

/// 55-byte `tshark 4.2.2`-verified S1AP `S1SetupRequest` APER PDU (4 IEs: `eNBname` + 2 PLMNs).
const S1AP_55B: [u8; 55] = [
    0x00, 0x11, 0x00, 0x33, 0x00, 0x00, 0x04, 0x00, 0x3b, 0x00, 0x08, 0x00, 0x02, 0xf8, 0x39, 0x00,
    0x12, 0x34, 0x50, 0x00, 0x3c, 0x40, 0x0d, 0x05, 0x00, 0x76, 0x61, 0x73, 0x6e, 0x2d, 0x65, 0x4e,
    0x42, 0x2d, 0x34, 0x32, 0x00, 0x40, 0x00, 0x0a, 0x00, 0x04, 0x8d, 0x08, 0x02, 0xf8, 0x39, 0x00,
    0xf1, 0x10, 0x00, 0x89, 0x40, 0x01, 0x60,
];

/// 186-byte `tshark 4.2.2`-verified S1AP `S1SetupRequest` APER PDU (2-byte `0x80 0xb5` >=128B
/// OpenType length determinant, 78-char `eNBname`, 8 `SupportedTAs` x 2 Broadcast PLMNs).
const S1AP_186B: [u8; 186] = [
    0x00, 0x11, 0x00, 0x80, 0xb5, 0x00, 0x00, 0x04, 0x00, 0x3b, 0x00, 0x08, 0x00, 0x02, 0xf8, 0x39,
    0x00, 0x12, 0x34, 0x50, 0x00, 0x3c, 0x40, 0x50, 0x26, 0x80, 0x76, 0x61, 0x73, 0x6e, 0x2d, 0x35,
    0x67, 0x2d, 0x6d, 0x65, 0x74, 0x72, 0x6f, 0x2d, 0x63, 0x6f, 0x72, 0x65, 0x2d, 0x72, 0x61, 0x6e,
    0x2d, 0x65, 0x6e, 0x62, 0x2d, 0x73, 0x69, 0x74, 0x65, 0x2d, 0x77, 0x65, 0x73, 0x74, 0x2d, 0x30,
    0x34, 0x32, 0x2d, 0x73, 0x65, 0x63, 0x74, 0x6f, 0x72, 0x2d, 0x61, 0x6c, 0x70, 0x68, 0x61, 0x2d,
    0x63, 0x61, 0x72, 0x72, 0x69, 0x65, 0x72, 0x2d, 0x62, 0x61, 0x6e, 0x64, 0x2d, 0x6e, 0x37, 0x38,
    0x2d, 0x63, 0x65, 0x6c, 0x6c, 0x2d, 0x30, 0x31, 0x00, 0x40, 0x00, 0x49, 0x07, 0x04, 0x00, 0x48,
    0x02, 0xf8, 0x39, 0x00, 0xf1, 0x10, 0x04, 0x00, 0x88, 0x02, 0xf8, 0x39, 0x00, 0xf1, 0x11, 0x04,
    0x00, 0xc8, 0x02, 0xf8, 0x39, 0x00, 0xf1, 0x12, 0x04, 0x01, 0x08, 0x02, 0xf8, 0x39, 0x00, 0xf1,
    0x13, 0x04, 0x01, 0x48, 0x02, 0xf8, 0x39, 0x00, 0xf1, 0x14, 0x04, 0x01, 0x88, 0x02, 0xf8, 0x39,
    0x00, 0xf1, 0x15, 0x04, 0x01, 0xc8, 0x02, 0xf8, 0x39, 0x00, 0xf1, 0x16, 0x04, 0x02, 0x08, 0x02,
    0xf8, 0x39, 0x00, 0xf1, 0x17, 0x00, 0x89, 0x40, 0x01, 0x60,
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
    p5_ns: f64,
    p95_ns: f64,
    iqr_pct: f64,
    mpps: f64,
    gbps: f64,
    noisy: bool,
}

impl TimingStats {
    fn from_samples(mut samples: [f64; ROUNDS], wire_bytes: f64) -> Self {
        samples.sort_by(|a, b| a.total_cmp(b));
        let min_ns = samples[0];
        let max_ns = samples[ROUNDS - 1];
        let median_ns = samples[ROUNDS / 2]; // index 5 for ROUNDS=11
        let p5_ns = percentile_sorted(&samples, 0.05);
        let p25_ns = percentile_sorted(&samples, 0.25);
        let p75_ns = percentile_sorted(&samples, 0.75);
        let p95_ns = percentile_sorted(&samples, 0.95);
        let iqr_pct = if median_ns > 0.0 {
            ((p75_ns - p25_ns) / median_ns) * 100.0
        } else {
            0.0
        };
        let mpps = if median_ns > 0.0 {
            1_000.0 / median_ns
        } else {
            0.0
        };
        let gbps = if median_ns > 0.0 {
            (wire_bytes * 8.0) / median_ns
        } else {
            0.0
        };
        Self {
            median_ns,
            min_ns,
            max_ns,
            p5_ns,
            p95_ns,
            iqr_pct,
            mpps,
            gbps,
            noisy: iqr_pct > NOISY_IQR_PCT,
        }
    }
}

fn percentile_sorted(sorted: &[f64; ROUNDS], p: f64) -> f64 {
    let pos = p * ((ROUNDS - 1) as f64);
    let lo = pos.floor() as usize;
    let hi = pos.ceil() as usize;
    if lo == hi {
        sorted[lo]
    } else {
        let frac = pos - (lo as f64);
        sorted[lo] * (1.0 - frac) + sorted[hi] * frac
    }
}

/// Measures `body` across `ROUNDS` timed rounds after `warmup_iters`, dividing elapsed time by
/// `round_iters * ops_per_iter` to compute exact per-message/per-op latency.
fn measure_ops<F: FnMut()>(
    warmup_iters: usize,
    round_iters: usize,
    ops_per_iter: usize,
    wire_bytes: f64,
    mut body: F,
) -> TimingStats {
    for _ in 0..warmup_iters {
        body();
    }

    let denom = (round_iters * ops_per_iter) as f64;
    let mut samples = [0.0f64; ROUNDS];
    for slot in &mut samples {
        let start = Instant::now();
        for _ in 0..round_iters {
            body();
        }
        let elapsed_ns = start.elapsed().as_nanos() as f64;
        *slot = elapsed_ns / denom;
    }

    TimingStats::from_samples(samples, wire_bytes)
}

fn measure<F: FnMut()>(
    warmup_iters: usize,
    round_iters: usize,
    wire_bytes: usize,
    body: F,
) -> TimingStats {
    measure_ops(warmup_iters, round_iters, 1, wire_bytes as f64, body)
}

struct BenchEntry {
    key: String,
    label: String,
    category: &'static str,
    wire_bytes: f64,
    dec_op: &'static str,
    enc_op: Option<&'static str>,
    dec: TimingStats,
    enc: Option<TimingStats>,
}

struct RunConfig {
    json_mode: bool,
    only_keys: Vec<String>,
    filter_substr: Option<String>,
    entries: Vec<BenchEntry>,
    printed_codec_hdr: bool,
    printed_simd_hdr: bool,
}

impl RunConfig {
    fn from_args() -> Self {
        let mut json_mode = false;
        let mut only_keys = Vec::new();
        let mut filter_substr = None;

        let mut args = env::args().skip(1);
        while let Some(arg) = args.next() {
            match arg.as_str() {
                "--json" => json_mode = true,
                "--only" => {
                    if let Some(val) = args.next() {
                        for part in val.split(',') {
                            let trimmed = part.trim();
                            if !trimmed.is_empty() {
                                only_keys.push(trimmed.to_owned());
                            }
                        }
                    }
                }
                "--filter" => {
                    filter_substr = args.next();
                }
                "-h" | "--help" => {
                    eprintln!("Usage: bench_driver [--json] [--only k1,k2] [--filter substr]");
                    std::process::exit(0);
                }
                other => {
                    eprintln!("Unknown argument: {other}");
                    std::process::exit(1);
                }
            }
        }

        Self {
            json_mode,
            only_keys,
            filter_substr,
            entries: Vec::new(),
            printed_codec_hdr: false,
            printed_simd_hdr: false,
        }
    }

    fn should_run(&self, key: &str) -> bool {
        if !self.only_keys.is_empty() && !self.only_keys.iter().any(|k| k == key) {
            return false;
        }
        if let Some(ref sub) = self.filter_substr {
            if !key.contains(sub.as_str()) {
                return false;
            }
        }
        true
    }

    fn record(&mut self, entry: BenchEntry) {
        if !self.json_mode {
            if entry.category == "simd" {
                if !self.printed_simd_hdr {
                    println!(
                        "\n=== Direct `vasn-simd` Kernel Microbenchmarks (backend={}) ===",
                        vasn_simd::active_backend()
                    );
                    print_header();
                    self.printed_simd_hdr = true;
                }
            } else if !self.printed_codec_hdr {
                println!(
                    "=== vasn Benchmark Suite (vasn_simd::ACTIVE_BACKEND = {}, rounds = {}) ===",
                    vasn_simd::active_backend(),
                    ROUNDS
                );
                print_header();
                self.printed_codec_hdr = true;
            }
            print_entry(&entry);
        }
        self.entries.push(entry);
    }

    fn emit_json(&self) {
        let mut out = String::with_capacity(self.entries.len() * 480 + 256);
        out.push_str("{\n");
        out.push_str(&format!(
            "  \"backend\": \"{}\",\n",
            json_escape(vasn_simd::active_backend())
        ));
        out.push_str(&format!("  \"rounds\": {},\n", ROUNDS));
        out.push_str(&format!("  \"noisy_iqr_threshold_pct\": {:.1},\n", NOISY_IQR_PCT));
        out.push_str("  \"benchmarks\": {\n");
        for (idx, e) in self.entries.iter().enumerate() {
            out.push_str(&format!("    \"{}\": {{\n", json_escape(&e.key)));
            out.push_str(&format!("      \"label\": \"{}\",\n", json_escape(&e.label)));
            out.push_str(&format!("      \"category\": \"{}\",\n", e.category));
            out.push_str(&format!("      \"wire_bytes\": {:.2},\n", e.wire_bytes));
            out.push_str(&format!("      \"dec_op\": \"{}\",\n", e.dec_op));
            match e.enc_op {
                Some(op) => out.push_str(&format!("      \"enc_op\": \"{}\",\n", op)),
                None => out.push_str("      \"enc_op\": null,\n"),
            }
            out.push_str("      \"dec\": ");
            push_stats_json(&mut out, e.dec);
            out.push_str(",\n");
            out.push_str("      \"enc\": ");
            match e.enc {
                Some(st) => push_stats_json(&mut out, st),
                None => out.push_str("null"),
            }
            out.push_str("\n    }");
            if idx + 1 < self.entries.len() {
                out.push(',');
            }
            out.push('\n');
        }
        out.push_str("  }\n}\n");
        print!("{out}");
    }
}

fn json_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c => out.push(c),
        }
    }
    out
}

fn push_stats_json(out: &mut String, s: TimingStats) {
    out.push_str(&format!(
        "{{\"median_ns\": {:.4}, \"min_ns\": {:.4}, \"max_ns\": {:.4}, \"p5_ns\": {:.4}, \"p95_ns\": {:.4}, \"iqr_pct\": {:.4}, \"mpps\": {:.4}, \"gbps\": {:.4}, \"noisy\": {}}}",
        s.median_ns,
        s.min_ns,
        s.max_ns,
        s.p5_ns,
        s.p95_ns,
        s.iqr_pct,
        s.mpps,
        s.gbps,
        if s.noisy { "true" } else { "false" }
    ));
}

fn print_header() {
    println!(
        "{:<34} {:>6} | {:>9} {:>7} {:>7} {:>6} | {:>9} {:>7} {:>7} {:>6} | {:>15}",
        "Benchmark",
        "Bytes",
        "Dec ns",
        "Dec Mpps",
        "Dec Gbps",
        "IQR%",
        "Enc ns",
        "Enc Mpps",
        "Enc Gbps",
        "IQR%",
        "Dec [p5..p95]"
    );
    println!("{}", "-".repeat(132));
}

fn print_entry(e: &BenchEntry) {
    let dec_flag = if e.dec.noisy { "*" } else { " " };
    let bytes_str = if (e.wire_bytes.fract()).abs() < 1e-6 {
        format!("{:>6.0}", e.wire_bytes)
    } else {
        format!("{:>6.2}", e.wire_bytes)
    };
    match e.enc {
        Some(enc) => {
            let enc_flag = if enc.noisy { "*" } else { " " };
            println!(
                "{:<34} {} | {:>9.2} {:>7.2} {:>7.2} {:>5.1}{} | {:>9.2} {:>7.2} {:>7.2} {:>5.1}{} | [{:>6.2}..{:>6.2}]",
                e.key,
                bytes_str,
                e.dec.median_ns,
                e.dec.mpps,
                e.dec.gbps,
                e.dec.iqr_pct,
                dec_flag,
                enc.median_ns,
                enc.mpps,
                enc.gbps,
                enc.iqr_pct,
                enc_flag,
                e.dec.p5_ns,
                e.dec.p95_ns,
            );
        }
        None => {
            println!(
                "{:<34} {} | {:>9.2} {:>7.2} {:>7.2} {:>5.1}{} | {:>9} {:>7} {:>7} {:>6} | [{:>6.2}..{:>6.2}]",
                e.key,
                bytes_str,
                e.dec.median_ns,
                e.dec.mpps,
                e.dec.gbps,
                e.dec.iqr_pct,
                dec_flag,
                "-",
                "-",
                "-",
                "-",
                e.dec.p5_ns,
                e.dec.p95_ns,
            );
        }
    }
}

// ============================================================================
// 1. 3GPP S1AP APER Benchmarks (35B, 55B, 186B, and Multi-Message L1i Mix)
// ============================================================================

macro_rules! bench_s1ap_tier {
    ($cfg:expr, $mod_name:ident, $key:expr, $label:expr, $payload:expr, $iters:expr) => {{
        if $cfg.should_run($key) {
            let wire: &[u8] = &$payload;
            let mut arena_mem = [0u8; 16384];
            let mut out_buf = [0u8; 512];
            let mut pred = AperPred::new();

            // Strict bit-for-bit round-trip & semantic sanity check before timing.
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

            let dec_stats = measure($iters / 10, $iters, wire.len(), || {
                let mut arena = AperArena::new(&mut arena_mem);
                let pdu = $mod_name::S1apPdu::decode_pdu(black_box(wire), &mut arena).unwrap();
                black_box(&pdu);
            });

            let mut encode_arena_mem = [0u8; 16384];
            let mut encode_arena = AperArena::new(&mut encode_arena_mem);
            let pdu = $mod_name::S1apPdu::decode_pdu(wire, &mut encode_arena).unwrap();
            let _ = pdu.encode_pdu(&mut out_buf, &mut pred).unwrap();
            let enc_stats = measure($iters / 10, $iters, wire.len(), || {
                let encoded = black_box(&pdu)
                    .encode_pdu(black_box(&mut out_buf), &mut pred)
                    .unwrap();
                black_box(encoded.len());
                black_box(encoded.as_ptr());
            });

            $cfg.record(BenchEntry {
                key: $key.to_owned(),
                label: $label.to_owned(),
                category: "s1ap",
                wire_bytes: wire.len() as f64,
                dec_op: "decode",
                enc_op: Some("encode"),
                dec: dec_stats,
                enc: Some(enc_stats),
            });
        }
    }};
}

/// Multi-Message S1AP L1i Pressure Mix: rotating batch of 35B + 55B + 186B PDUs (avg 92B/msg).
macro_rules! bench_s1ap_mix_tier {
    ($cfg:expr, $mod_name:ident, $key:expr, $label:expr, $cycles:expr) => {{
        if $cfg.should_run($key) {
            let wires: [&[u8]; 3] = [&S1AP_35B, &S1AP_55B, &S1AP_186B];
            let avg_bytes = (S1AP_35B.len() + S1AP_55B.len() + S1AP_186B.len()) as f64 / 3.0;
            let mut arena_mem = [0u8; 16384];
            let mut out_buf = [0u8; 512];
            let mut pred = AperPred::new();

            // Verify bit-exact round-trip for every PDU in the rotating mix.
            for wire in wires {
                let mut arena = AperArena::new(&mut arena_mem);
                let pdu = $mod_name::S1apPdu::decode_pdu(wire, &mut arena)
                    .expect(concat!("mix decode failed for ", $label));
                let reenc = pdu
                    .encode_pdu(&mut out_buf, &mut pred)
                    .expect(concat!("mix encode failed for ", $label));
                assert_eq!(reenc, wire, "mix round-trip mismatch for {}", $label);
            }

            let dec_stats = measure_ops($cycles / 10, $cycles, 3, avg_bytes, || {
                for &w in &wires {
                    let mut arena = AperArena::new(&mut arena_mem);
                    let pdu = $mod_name::S1apPdu::decode_pdu(black_box(w), &mut arena).unwrap();
                    black_box(&pdu);
                }
            });

            let mut enc_mem0 = [0u8; 16384];
            let mut enc_mem1 = [0u8; 16384];
            let mut enc_mem2 = [0u8; 16384];
            let mut a0 = AperArena::new(&mut enc_mem0);
            let mut a1 = AperArena::new(&mut enc_mem1);
            let mut a2 = AperArena::new(&mut enc_mem2);
            let pdu0 = $mod_name::S1apPdu::decode_pdu(wires[0], &mut a0).unwrap();
            let pdu1 = $mod_name::S1apPdu::decode_pdu(wires[1], &mut a1).unwrap();
            let pdu2 = $mod_name::S1apPdu::decode_pdu(wires[2], &mut a2).unwrap();
            let pdus = [&pdu0, &pdu1, &pdu2];

            // Prime predictor across all 3 sizes.
            for p in pdus {
                let _ = p.encode_pdu(&mut out_buf, &mut pred).unwrap();
            }

            let enc_stats = measure_ops($cycles / 10, $cycles, 3, avg_bytes, || {
                for p in pdus {
                    let encoded = black_box(p)
                        .encode_pdu(black_box(&mut out_buf), &mut pred)
                        .unwrap();
                    black_box(encoded.len());
                    black_box(encoded.as_ptr());
                }
            });

            $cfg.record(BenchEntry {
                key: $key.to_owned(),
                label: $label.to_owned(),
                category: "s1ap_mix",
                wire_bytes: avg_bytes,
                dec_op: "decode",
                enc_op: Some("encode"),
                dec: dec_stats,
                enc: Some(enc_stats),
            });
        }
    }};
}

// ============================================================================
// 2. 3GPP LTE RRC, NR RRC & Mini-RRC UPER Benchmarks + Multi-Message RRC Mix
// ============================================================================

macro_rules! bench_lte_rrc_tier {
    ($cfg:expr, $mod_name:ident, $key:expr, $label:expr, $iters:expr) => {{
        if $cfg.should_run($key) {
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

            let dec_stats = measure($iters / 10, $iters, wire.len(), || {
                let mut arena = UperArena::new(&mut arena_mem);
                let msg = $mod_name::UlCcchMessage::decode_pdu(black_box(wire), &mut arena).unwrap();
                black_box(&msg);
            });

            let mut encode_arena_mem = [0u8; 4096];
            let mut encode_arena = UperArena::new(&mut encode_arena_mem);
            let msg = $mod_name::UlCcchMessage::decode_pdu(wire, &mut encode_arena).unwrap();
            let enc_stats = measure($iters / 10, $iters, wire.len(), || {
                let encoded = black_box(&msg)
                    .encode_pdu(black_box(&mut out_buf), &mut pred)
                    .unwrap();
                black_box(encoded.len());
                black_box(encoded.as_ptr());
            });

            $cfg.record(BenchEntry {
                key: $key.to_owned(),
                label: $label.to_owned(),
                category: "lte_rrc",
                wire_bytes: wire.len() as f64,
                dec_op: "decode",
                enc_op: Some("encode"),
                dec: dec_stats,
                enc: Some(enc_stats),
            });
        }
    }};
}

macro_rules! bench_nr_rrc_tier {
    ($cfg:expr, $mod_name:ident, $key:expr, $label:expr, $iters:expr) => {{
        if $cfg.should_run($key) {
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

            let dec_stats = measure($iters / 10, $iters, wire.len(), || {
                let mut arena = UperArena::new(&mut arena_mem);
                let msg = $mod_name::UlCcchMessage::decode_pdu(black_box(wire), &mut arena).unwrap();
                black_box(&msg);
            });

            let mut encode_arena_mem = [0u8; 4096];
            let mut encode_arena = UperArena::new(&mut encode_arena_mem);
            let msg = $mod_name::UlCcchMessage::decode_pdu(wire, &mut encode_arena).unwrap();
            let enc_stats = measure($iters / 10, $iters, wire.len(), || {
                let encoded = black_box(&msg)
                    .encode_pdu(black_box(&mut out_buf), &mut pred)
                    .unwrap();
                black_box(encoded.len());
                black_box(encoded.as_ptr());
            });

            $cfg.record(BenchEntry {
                key: $key.to_owned(),
                label: $label.to_owned(),
                category: "nr_rrc",
                wire_bytes: wire.len() as f64,
                dec_op: "decode",
                enc_op: Some("encode"),
                dec: dec_stats,
                enc: Some(enc_stats),
            });
        }
    }};
}

macro_rules! bench_mini_batch_tier {
    ($cfg:expr, $mod_name:ident, $key:expr, $label:expr, $samples:expr, $iters:expr) => {{
        if $cfg.should_run($key) {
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

            let dec_stats = measure($iters / 10, $iters, wire.len(), || {
                let mut arena = UperArena::new(&mut arena_mem);
                let mut r = BitReader::new(black_box(wire));
                let dec = $mod_name::decode_mini_measurement_batch(&mut r, &mut arena).unwrap();
                black_box(dec.len());
                black_box(dec.as_ptr());
            });

            let enc_stats = measure($iters / 10, $iters, wire.len(), || {
                let mut w = BitWriter::new(black_box(&mut out_buf));
                let s = black_box(&samples);
                $mod_name::encode_mini_measurement_batch(s, &mut w, &mut pred).unwrap();
                let encoded = finish_uper_pdu(&mut w).unwrap();
                black_box(encoded.len());
                black_box(encoded.as_ptr());
            });

            $cfg.record(BenchEntry {
                key: $key.to_owned(),
                label: $label.to_owned(),
                category: "mini_rrc",
                wire_bytes: wire.len() as f64,
                dec_op: "decode",
                enc_op: Some("encode"),
                dec: dec_stats,
                enc: Some(enc_stats),
            });
        }
    }};
}

macro_rules! bench_mini_fcb_tier {
    ($cfg:expr, $mod_name:ident, $key:expr, $label:expr, $iters:expr) => {{
        if $cfg.should_run($key) {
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

            let dec_stats = measure($iters / 10, $iters, wire.len(), || {
                let mut arena = UperArena::new(&mut arena_mem);
                let dec =
                    $mod_name::MiniFastControlBlock::decode_pdu(black_box(wire), &mut arena).unwrap();
                black_box(&dec);
            });

            let enc_stats = measure($iters / 10, $iters, wire.len(), || {
                let encoded = black_box(&fcb)
                    .encode_pdu(black_box(&mut out_buf), &mut pred)
                    .unwrap();
                black_box(encoded.len());
                black_box(encoded.as_ptr());
            });

            $cfg.record(BenchEntry {
                key: $key.to_owned(),
                label: $label.to_owned(),
                category: "mini_rrc",
                wire_bytes: wire.len() as f64,
                dec_op: "decode",
                enc_op: Some("encode"),
                dec: dec_stats,
                enc: Some(enc_stats),
            });
        }
    }};
}

/// Phase A: 2-layer Cross-Layer `FixedBitWindow` (`MiniCrossLayerHeader`, 28 bits -> 4B).
macro_rules! bench_mini_xlayer_hdr_tier {
    ($cfg:expr, $mod_name:ident, $key:expr, $label:expr, $iters:expr) => {{
        if $cfg.should_run($key) {
            let hdr = $mod_name::MiniCrossLayerHeader {
                tag: $mod_name::MiniNestedCellTag {
                    cell_group_id: 11,
                    rnti: 0x0A5F,
                },
                drb_id: 23,
                qfi: 45,
                active: true,
            };
            let mut wire_buf = [0u8; 16];
            let mut pred = UperPred::new();
            let wire_len = hdr
                .encode_pdu(&mut wire_buf, &mut pred)
                .expect(concat!("encode failed for ", $label))
                .len();
            let wire = &wire_buf[..wire_len];
            assert_eq!(wire.len(), 4, "MiniCrossLayerHeader = 28 bits = 4 bytes");

            let mut arena_mem = [0u8; 1024];
            let mut out_buf = [0u8; 16];
            {
                let mut arena = UperArena::new(&mut arena_mem);
                let dec = $mod_name::MiniCrossLayerHeader::decode_pdu(wire, &mut arena)
                    .expect(concat!("decode failed for ", $label));
                assert_eq!(dec, hdr, "decoded struct mismatch for {}", $label);
                let reenc = dec
                    .encode_pdu(&mut out_buf, &mut pred)
                    .expect(concat!("re-encode failed for ", $label));
                assert_eq!(reenc, wire, "round-trip mismatch for {}", $label);
            }

            let dec_stats = measure($iters / 10, $iters, wire.len(), || {
                let mut arena = UperArena::new(&mut arena_mem);
                let dec =
                    $mod_name::MiniCrossLayerHeader::decode_pdu(black_box(wire), &mut arena)
                        .unwrap();
                black_box(&dec);
            });

            let enc_stats = measure($iters / 10, $iters, wire.len(), || {
                let encoded = black_box(&hdr)
                    .encode_pdu(black_box(&mut out_buf), &mut pred)
                    .unwrap();
                black_box(encoded.len());
                black_box(encoded.as_ptr());
            });

            $cfg.record(BenchEntry {
                key: $key.to_owned(),
                label: $label.to_owned(),
                category: "mini_rrc",
                wire_bytes: wire.len() as f64,
                dec_op: "decode",
                enc_op: Some("encode"),
                dec: dec_stats,
                enc: Some(enc_stats),
            });
        }
    }};
}

/// Phase B: 2-layer `BatchStruct` SIMD (`MiniMeasCellList`, 32 x 24-bit cells -> 97B).
macro_rules! bench_mini_batch_struct_tier {
    ($cfg:expr, $mod_name:ident, $key:expr, $label:expr, $iters:expr) => {{
        if $cfg.should_run($key) {
            let cells: [$mod_name::MiniMeasCell; 32] =
                core::array::from_fn(|i| $mod_name::MiniMeasCell {
                    pci: ((i as u16) * 31 + 7) % 1008,
                    rsrp: ((i as u8) * 3 + 11) & 0x7F,
                    rsrq: ((i as u8) * 5 + 3) & 0x7F,
                });
            let cells_slice: &[$mod_name::MiniMeasCell] = &cells;
            let mut wire_buf = [0u8; 128];
            let mut pred = UperPred::new();
            let wire_len = {
                let mut w = BitWriter::new(&mut wire_buf);
                $mod_name::encode_mini_meas_cell_list(&cells_slice, &mut w, &mut pred)
                    .expect(concat!("encode failed for ", $label));
                finish_uper_pdu(&mut w).unwrap().len()
            };
            let wire = &wire_buf[..wire_len];
            assert_eq!(wire.len(), 97, "32x24-bit + 5-bit len = 773 bits = 97 bytes");

            let mut arena_mem = [0u8; 4096];
            let mut out_buf = [0u8; 128];
            {
                let mut arena = UperArena::new(&mut arena_mem);
                let mut r = BitReader::new(wire);
                let dec = $mod_name::decode_mini_meas_cell_list(&mut r, &mut arena)
                    .expect(concat!("decode failed for ", $label));
                assert_eq!(dec, cells_slice, "cell list mismatch for {}", $label);

                let mut w = BitWriter::new(&mut out_buf);
                $mod_name::encode_mini_meas_cell_list(&dec, &mut w, &mut pred).unwrap();
                let reenc = finish_uper_pdu(&mut w).unwrap();
                assert_eq!(reenc, wire, "round-trip mismatch for {}", $label);
            }

            let dec_stats = measure($iters / 10, $iters, wire.len(), || {
                let mut arena = UperArena::new(&mut arena_mem);
                let mut r = BitReader::new(black_box(wire));
                let dec = $mod_name::decode_mini_meas_cell_list(&mut r, &mut arena).unwrap();
                black_box(dec.len());
                black_box(dec.as_ptr());
            });

            let enc_stats = measure($iters / 10, $iters, wire.len(), || {
                let mut w = BitWriter::new(black_box(&mut out_buf));
                let sl = black_box(&cells_slice);
                $mod_name::encode_mini_meas_cell_list(sl, &mut w, &mut pred).unwrap();
                let encoded = finish_uper_pdu(&mut w).unwrap();
                black_box(encoded.len());
                black_box(encoded.as_ptr());
            });

            $cfg.record(BenchEntry {
                key: $key.to_owned(),
                label: $label.to_owned(),
                category: "mini_rrc",
                wire_bytes: wire.len() as f64,
                dec_op: "decode",
                enc_op: Some("encode"),
                dec: dec_stats,
                enc: Some(enc_stats),
            });
        }
    }};
}

/// Phase C: 1-layer `SparsePreamble` (`MiniSparseConfig`, 16 OPTIONAL fields, 2/16 present -> 4B).
macro_rules! bench_mini_sparse_opt16_tier {
    ($cfg:expr, $mod_name:ident, $key:expr, $label:expr, $wire:expr, $iters:expr) => {{
        if $cfg.should_run($key) {
            let wire: &[u8] = &$wire;
            assert_eq!(wire.len(), 4, "MiniSparseConfig 2/16 = 16b preamble + 2x8b = 4 bytes");

            let mut arena_mem = [0u8; 1024];
            let mut out_buf = [0u8; 32];
            let mut pred = UperPred::new();

            // Strict bit-for-bit round-trip check across both AsnOpt (table) and Option (simd/unrolled).
            {
                let mut arena = UperArena::new(&mut arena_mem);
                let dec = $mod_name::MiniSparseConfig::decode_pdu(wire, &mut arena)
                    .expect(concat!("decode failed for ", $label));
                let reenc = dec
                    .encode_pdu(&mut out_buf, &mut pred)
                    .expect(concat!("encode failed for ", $label));
                assert_eq!(reenc, wire, "round-trip mismatch for {}", $label);
            }

            let dec_stats = measure($iters / 10, $iters, wire.len(), || {
                let mut arena = UperArena::new(&mut arena_mem);
                let dec =
                    $mod_name::MiniSparseConfig::decode_pdu(black_box(wire), &mut arena).unwrap();
                black_box(&dec);
            });

            let mut encode_arena_mem = [0u8; 1024];
            let mut encode_arena = UperArena::new(&mut encode_arena_mem);
            let cfg_val = $mod_name::MiniSparseConfig::decode_pdu(wire, &mut encode_arena).unwrap();
            let enc_stats = measure($iters / 10, $iters, wire.len(), || {
                let encoded = black_box(&cfg_val)
                    .encode_pdu(black_box(&mut out_buf), &mut pred)
                    .unwrap();
                black_box(encoded.len());
                black_box(encoded.as_ptr());
            });

            $cfg.record(BenchEntry {
                key: $key.to_owned(),
                label: $label.to_owned(),
                category: "mini_rrc",
                wire_bytes: wire.len() as f64,
                dec_op: "decode",
                enc_op: Some("encode"),
                dec: dec_stats,
                enc: Some(enc_stats),
            });
        }
    }};
}

/// Multi-Message RRC L1i Pressure Mix: alternating LTE UL-CCCH (6B), NR UL-CCCH (6B),
/// MiniMeasurementBatch (41B), and MiniFastControlBlock (2B) — avg 13.75B/msg.
macro_rules! bench_rrc_mix_tier {
    ($cfg:expr, $lte_mod:ident, $nr_mod:ident, $mini_mod:ident, $key:expr, $label:expr, $samples:expr, $cycles:expr) => {{
        if $cfg.should_run($key) {
            let lte_wire: &[u8] = &LTE_UL_CCCH_6B;
            let nr_wire: &[u8] = &NR_UL_CCCH_6B;
            let samples: &[u16] = &$samples;
            let mut pred = UperPred::new();

            let mut batch_wire_buf = [0u8; 64];
            let batch_wire_len = {
                let mut w = BitWriter::new(&mut batch_wire_buf);
                $mini_mod::encode_mini_measurement_batch(&samples, &mut w, &mut pred).unwrap();
                finish_uper_pdu(&mut w).unwrap().len()
            };
            let batch_wire = &batch_wire_buf[..batch_wire_len];

            let fcb = $mini_mod::MiniFastControlBlock {
                slot_offset: 27,
                ack_required: true,
                mcs_index: 19,
            };
            let mut fcb_wire_buf = [0u8; 16];
            let fcb_wire_len = fcb.encode_pdu(&mut fcb_wire_buf, &mut pred).unwrap().len();
            let fcb_wire = &fcb_wire_buf[..fcb_wire_len];

            let avg_bytes =
                (lte_wire.len() + nr_wire.len() + batch_wire.len() + fcb_wire.len()) as f64 / 4.0;

            let mut arena_mem = [0u8; 4096];
            let mut out_buf = [0u8; 64];

            // Verify bit-exact round-trip across all 4 PDUs.
            {
                let mut arena = UperArena::new(&mut arena_mem);
                let lte_msg = $lte_mod::UlCcchMessage::decode_pdu(lte_wire, &mut arena).unwrap();
                assert_eq!(lte_msg.encode_pdu(&mut out_buf, &mut pred).unwrap(), lte_wire);
            }
            {
                let mut arena = UperArena::new(&mut arena_mem);
                let nr_msg = $nr_mod::UlCcchMessage::decode_pdu(nr_wire, &mut arena).unwrap();
                assert_eq!(nr_msg.encode_pdu(&mut out_buf, &mut pred).unwrap(), nr_wire);
            }
            {
                let mut arena = UperArena::new(&mut arena_mem);
                let mut r = BitReader::new(batch_wire);
                let dec = $mini_mod::decode_mini_measurement_batch(&mut r, &mut arena).unwrap();
                assert_eq!(dec, samples);
            }
            {
                let mut arena = UperArena::new(&mut arena_mem);
                let dec_fcb =
                    $mini_mod::MiniFastControlBlock::decode_pdu(fcb_wire, &mut arena).unwrap();
                assert_eq!(dec_fcb, fcb);
            }

            let dec_stats = measure_ops($cycles / 10, $cycles, 4, avg_bytes, || {
                {
                    let mut arena = UperArena::new(&mut arena_mem);
                    let m = $lte_mod::UlCcchMessage::decode_pdu(black_box(lte_wire), &mut arena)
                        .unwrap();
                    black_box(&m);
                }
                {
                    let mut arena = UperArena::new(&mut arena_mem);
                    let m =
                        $nr_mod::UlCcchMessage::decode_pdu(black_box(nr_wire), &mut arena).unwrap();
                    black_box(&m);
                }
                {
                    let mut arena = UperArena::new(&mut arena_mem);
                    let mut r = BitReader::new(black_box(batch_wire));
                    let dec =
                        $mini_mod::decode_mini_measurement_batch(&mut r, &mut arena).unwrap();
                    black_box(dec.len());
                    black_box(dec.as_ptr());
                }
                {
                    let mut arena = UperArena::new(&mut arena_mem);
                    let dec =
                        $mini_mod::MiniFastControlBlock::decode_pdu(black_box(fcb_wire), &mut arena)
                            .unwrap();
                    black_box(&dec);
                }
            });

            let mut lte_mem = [0u8; 4096];
            let mut nr_mem = [0u8; 4096];
            let mut lte_arena = UperArena::new(&mut lte_mem);
            let mut nr_arena = UperArena::new(&mut nr_mem);
            let lte_msg = $lte_mod::UlCcchMessage::decode_pdu(lte_wire, &mut lte_arena).unwrap();
            let nr_msg = $nr_mod::UlCcchMessage::decode_pdu(nr_wire, &mut nr_arena).unwrap();

            let enc_stats = measure_ops($cycles / 10, $cycles, 4, avg_bytes, || {
                let e1 = black_box(&lte_msg)
                    .encode_pdu(black_box(&mut out_buf), &mut pred)
                    .unwrap();
                black_box(e1.len());

                let e2 = black_box(&nr_msg)
                    .encode_pdu(black_box(&mut out_buf), &mut pred)
                    .unwrap();
                black_box(e2.len());

                {
                    let mut w = BitWriter::new(black_box(&mut out_buf));
                    $mini_mod::encode_mini_measurement_batch(black_box(&samples), &mut w, &mut pred)
                        .unwrap();
                    let e3 = finish_uper_pdu(&mut w).unwrap();
                    black_box(e3.len());
                }

                let e4 = black_box(&fcb)
                    .encode_pdu(black_box(&mut out_buf), &mut pred)
                    .unwrap();
                black_box(e4.len());
            });

            $cfg.record(BenchEntry {
                key: $key.to_owned(),
                label: $label.to_owned(),
                category: "rrc_mix",
                wire_bytes: avg_bytes,
                dec_op: "decode",
                enc_op: Some("encode"),
                dec: dec_stats,
                enc: Some(enc_stats),
            });
        }
    }};
}

// ============================================================================
// 3. Direct `vasn-simd` Operator Microkernels
// ============================================================================

fn bench_batch_int(
    cfg: &mut RunConfig,
    key: &str,
    label: &str,
    samples: &[u16; 32],
    k: u32,
    start_bit: usize,
    wire_bytes: usize,
    iters: usize,
) {
    if !cfg.should_run(key) {
        return;
    }
    let mut packed = [0u8; 64];
    vasn_simd::ops::batch_int::pack_kbit_u16(samples, k, &mut packed, start_bit).unwrap();
    let mut out = [0u16; 32];
    vasn_simd::ops::batch_int::unpack_kbit_u16(&packed, start_bit, k, &mut out).unwrap();
    assert_eq!(&out, samples, "batch_int round-trip mismatch for {key}");

    let dec = measure(iters / 10, iters, wire_bytes, || {
        vasn_simd::ops::batch_int::unpack_kbit_u16(
            black_box(&packed),
            start_bit,
            k,
            black_box(&mut out),
        )
        .unwrap();
        black_box(out[31]);
    });
    let enc = measure(iters / 10, iters, wire_bytes, || {
        vasn_simd::ops::batch_int::pack_kbit_u16(
            black_box(samples),
            k,
            black_box(&mut packed),
            start_bit,
        )
        .unwrap();
        black_box(packed[wire_bytes - 1]);
    });

    cfg.record(BenchEntry {
        key: key.to_owned(),
        label: label.to_owned(),
        category: "simd",
        wire_bytes: wire_bytes as f64,
        dec_op: "unpack",
        enc_op: Some("pack"),
        dec,
        enc: Some(enc),
    });
}

fn bench_simd_microkernels(cfg: &mut RunConfig) {
    let samples_8b: [u16; 32] = core::array::from_fn(|i| ((i as u16) * 7 + 3) & 0xFF);
    let samples_10b: [u16; 32] = core::array::from_fn(|i| ((i as u16) * 33) & 0x3FF);
    let samples_12b: [u16; 32] = core::array::from_fn(|i| ((i as u16) * 131) & 0xFFF);
    let samples_16b: [u16; 32] = core::array::from_fn(|i| ((i as u16) * 2029) ^ 0xA55A);

    // 1. Batch k-bit integer pack/unpack across aligned (off=0) & unaligned (off=5) offsets
    bench_batch_int(
        cfg,
        "simd_batch_int_32x8b_off0",
        "simd batch_int 32x8b (off=0)",
        &samples_8b,
        8,
        0,
        32,
        600_000,
    );
    bench_batch_int(
        cfg,
        "simd_batch_int_32x8b_off5",
        "simd batch_int 32x8b (off=5)",
        &samples_8b,
        8,
        5,
        33,
        400_000,
    );
    bench_batch_int(
        cfg,
        "simd_batch_int_32x10b_off0",
        "simd batch_int 32x10b (off=0)",
        &samples_10b,
        10,
        0,
        40,
        400_000,
    );
    bench_batch_int(
        cfg,
        "simd_batch_int_32x10b_off5",
        "simd batch_int 32x10b (off=5)",
        &samples_10b,
        10,
        5,
        41,
        400_000,
    );
    bench_batch_int(
        cfg,
        "simd_batch_int_32x12b_off0",
        "simd batch_int 32x12b (off=0)",
        &samples_12b,
        12,
        0,
        48,
        600_000,
    );
    bench_batch_int(
        cfg,
        "simd_batch_int_32x12b_off5",
        "simd batch_int 32x12b (off=5)",
        &samples_12b,
        12,
        5,
        49,
        400_000,
    );
    bench_batch_int(
        cfg,
        "simd_batch_int_32x16b_off0",
        "simd batch_int 32x16b (off=0)",
        &samples_16b,
        16,
        0,
        64,
        800_000,
    );

    // 2. 32-key sparse SimdSoaU16 IOC lookup (6 hits across low/mid/high lanes + 2 misses)
    if cfg.should_run("simd_ioc_u16_32keys") {
        const KEYS: [u16; 32] = [
            0, 2, 8, 9, 16, 20, 24, 26, 33, 40, 43, 52, 59, 60, 61, 64, 66, 67, 75, 80, 96, 100,
            107, 109, 114, 127, 134, 137, 145, 160, 175, 200,
        ];
        const PROBES: [u16; 8] = [0, 59, 60, 64, 137, 200, 42, 999];
        for &p in &PROBES {
            assert_eq!(
                vasn_simd::ops::ioc_u16::find_u16_sorted(&KEYS, p),
                vasn_simd::ops::ioc_u16::swar::find_u16_sorted(&KEYS, p),
                "ioc_u16 mismatch for needle={p}"
            );
        }

        let cycles = 500_000;
        let dec = measure_ops(cycles / 10, cycles, PROBES.len(), 64.0, || {
            let mut acc = 0usize;
            for &needle in &PROBES {
                if let Some(idx) =
                    vasn_simd::ops::ioc_u16::find_u16_sorted(black_box(&KEYS), black_box(needle))
                {
                    acc = acc.wrapping_add(idx);
                }
            }
            black_box(acc);
        });

        cfg.record(BenchEntry {
            key: "simd_ioc_u16_32keys".to_owned(),
            label: "simd ioc_u16 32-key lookup".to_owned(),
            category: "simd",
            wire_bytes: 64.0,
            dec_op: "find_u16_sorted",
            enc_op: None,
            dec,
            enc: None,
        });
    }

    // 3. Unaligned 64-byte (512-bit) bit copy: src_off=3 -> dst_off=5
    if cfg.should_run("simd_bit_copy_64b_unaligned") {
        let src: [u8; 72] = core::array::from_fn(|i| ((i as u8).wrapping_mul(37)) ^ 0x5A);
        let mut dst = [0xAAu8; 72];
        let mut ref_dst = [0xAAu8; 72];
        vasn_simd::ops::bit_copy::copy_bits_unaligned(&src, 3, &mut dst, 5, 512);
        vasn_simd::ops::bit_copy::swar::copy_bits_unaligned(&src, 3, &mut ref_dst, 5, 512);
        assert_eq!(dst, ref_dst, "bit_copy mismatch vs SWAR oracle");

        let iters = 600_000;
        let dec = measure(iters / 10, iters, 64, || {
            vasn_simd::ops::bit_copy::copy_bits_unaligned(
                black_box(&src),
                3,
                black_box(&mut dst),
                5,
                512,
            );
            black_box(dst[64]);
        });

        cfg.record(BenchEntry {
            key: "simd_bit_copy_64b_unaligned".to_owned(),
            label: "simd bit_copy 64B (3->5)".to_owned(),
            category: "simd",
            wire_bytes: 64.0,
            dec_op: "copy_bits_unaligned",
            enc_op: None,
            dec,
            enc: None,
        });
    }

    // 4. Restricted character string validation: 64-byte PrintableString (`eNBname`)
    if cfg.should_run("simd_char_str_printable_64b") {
        const ENB_NAME_64B: &[u8; 64] =
            b"vasn-5g-metro-core-ran-enb-site-west-042-sector-alpha-band-n78-1";
        assert!(vasn_simd::ops::char_str::validate_printable(ENB_NAME_64B));
        let mut bad = *ENB_NAME_64B;
        bad[63] = b'@'; // not in X.680 Table 10 PrintableString
        assert!(!vasn_simd::ops::char_str::validate_printable(&bad));

        let iters = 1_200_000;
        let dec = measure(iters / 10, iters, 64, || {
            let ok = vasn_simd::ops::char_str::validate_printable(black_box(ENB_NAME_64B));
            black_box(ok);
        });

        cfg.record(BenchEntry {
            key: "simd_char_str_printable_64b".to_owned(),
            label: "simd char_str printable 64B".to_owned(),
            category: "simd",
            wire_bytes: 64.0,
            dec_op: "validate_printable",
            enc_op: None,
            dec,
            enc: None,
        });
    }

    // 5. Preamble 64-byte (512-bit) bitmap popcount & set-bit index scan
    if cfg.should_run("simd_preamble_64b") {
        let bitmap: [u8; 64] = core::array::from_fn(|i| match i & 3 {
            0 => 0xA5,
            1 => 0x24,
            2 => 0x81,
            _ => 0x12,
        });
        let expected_cnt = vasn_simd::ops::preamble::swar::popcount_bitmap(&bitmap, 512);
        assert_eq!(
            vasn_simd::ops::preamble::popcount_bitmap(&bitmap, 512),
            expected_cnt
        );
        let mut indices = [0u16; 512];
        let mut ref_indices = [0u16; 512];
        let got_n = vasn_simd::ops::preamble::extract_set_indices(&bitmap, 512, &mut indices);
        let ref_n =
            vasn_simd::ops::preamble::swar::extract_set_indices(&bitmap, 512, &mut ref_indices);
        assert_eq!(got_n, ref_n);
        assert_eq!(&indices[..got_n], &ref_indices[..ref_n]);

        let iters = 1_000_000;
        let dec = measure(iters / 10, iters, 64, || {
            let c = vasn_simd::ops::preamble::popcount_bitmap(black_box(&bitmap), 512);
            black_box(c);
        });
        let enc = measure(iters / 10, iters / 5, 64, || {
            let n = vasn_simd::ops::preamble::extract_set_indices(
                black_box(&bitmap),
                512,
                black_box(&mut indices),
            );
            black_box(n);
            black_box(indices[0]);
        });

        cfg.record(BenchEntry {
            key: "simd_preamble_64b".to_owned(),
            label: "simd preamble 64B (pop/scan)".to_owned(),
            category: "simd",
            wire_bytes: 64.0,
            dec_op: "popcount_bitmap",
            enc_op: Some("extract_set_indices"),
            dec,
            enc: Some(enc),
        });
    }
}

fn main() {
    let mut cfg = RunConfig::from_args();

    // 1. 3GPP S1AP `S1AP-PDU` (APER): 35B, 55B, 186B, and Rotating Multi-Message Mix
    bench_s1ap_tier!(cfg, s1ap_table, "s1ap_35b_table", "S1AP 35B (Table)", S1AP_35B, 50_000);
    bench_s1ap_tier!(cfg, s1ap_simd, "s1ap_35b_simd", "S1AP 35B (SIMD-First)", S1AP_35B, 60_000);
    bench_s1ap_tier!(cfg, s1ap_hybrid, "s1ap_35b_hybrid", "S1AP 35B (Hybrid hot)", S1AP_35B, 60_000);
    bench_s1ap_tier!(cfg, s1ap_unrolled, "s1ap_35b_unrolled", "S1AP 35B (Unrolled)", S1AP_35B, 60_000);

    bench_s1ap_tier!(cfg, s1ap_table, "s1ap_55b_table", "S1AP 55B (Table)", S1AP_55B, 40_000);
    bench_s1ap_tier!(cfg, s1ap_simd, "s1ap_55b_simd", "S1AP 55B (SIMD-First)", S1AP_55B, 50_000);
    bench_s1ap_tier!(cfg, s1ap_hybrid, "s1ap_55b_hybrid", "S1AP 55B (Hybrid hot)", S1AP_55B, 50_000);
    bench_s1ap_tier!(cfg, s1ap_unrolled, "s1ap_55b_unrolled", "S1AP 55B (Unrolled)", S1AP_55B, 50_000);

    bench_s1ap_tier!(cfg, s1ap_table, "s1ap_186b_table", "S1AP 186B (Table)", S1AP_186B, 20_000);
    bench_s1ap_tier!(cfg, s1ap_simd, "s1ap_186b_simd", "S1AP 186B (SIMD-First)", S1AP_186B, 25_000);
    bench_s1ap_tier!(cfg, s1ap_hybrid, "s1ap_186b_hybrid", "S1AP 186B (Hybrid hot)", S1AP_186B, 25_000);
    bench_s1ap_tier!(cfg, s1ap_unrolled, "s1ap_186b_unrolled", "S1AP 186B (Unrolled)", S1AP_186B, 25_000);

    bench_s1ap_mix_tier!(cfg, s1ap_table, "s1ap_mix_table", "S1AP Mix 35/55/186B (Table)", 12_000);
    bench_s1ap_mix_tier!(cfg, s1ap_simd, "s1ap_mix_simd", "S1AP Mix 35/55/186B (SIMD-First)", 15_000);
    bench_s1ap_mix_tier!(cfg, s1ap_hybrid, "s1ap_mix_hybrid", "S1AP Mix 35/55/186B (Hybrid)", 15_000);
    bench_s1ap_mix_tier!(cfg, s1ap_unrolled, "s1ap_mix_unrolled", "S1AP Mix 35/55/186B (Unrolled)", 15_000);

    // 2. 3GPP LTE RRC `UL-CCCH-Message` (UPER): 6B across Table / SIMD-First / Unrolled
    bench_lte_rrc_tier!(cfg, lte_table, "lte_ulccch_6b_table", "LTE RRC UL-CCCH 6B (Table)", 120_000);
    bench_lte_rrc_tier!(cfg, lte_simd, "lte_ulccch_6b_simd", "LTE RRC UL-CCCH 6B (SIMD-First)", 300_000);
    bench_lte_rrc_tier!(cfg, lte_unrolled, "lte_ulccch_6b_unrolled", "LTE RRC UL-CCCH 6B (Unrolled)", 300_000);

    // 3. 3GPP NR RRC `UL-CCCH-Message` (UPER): 6B across Table / SIMD-First / Unrolled
    bench_nr_rrc_tier!(cfg, nr_table, "nr_ulccch_6b_table", "NR RRC UL-CCCH 6B (Table)", 150_000);
    bench_nr_rrc_tier!(cfg, nr_simd, "nr_ulccch_6b_simd", "NR RRC UL-CCCH 6B (SIMD-First)", 400_000);
    bench_nr_rrc_tier!(cfg, nr_unrolled, "nr_ulccch_6b_unrolled", "NR RRC UL-CCCH 6B (Unrolled)", 400_000);

    // 4. Mini-RRC `MiniMeasurementBatch` (32x10-bit UPER, 41B) & `MiniFastControlBlock` (2B)
    let batch_samples: [u16; 32] = core::array::from_fn(|i| ((i as u16) * 33) & 0x3FF);
    bench_mini_batch_tier!(cfg, mini_table, "mini_batch_32x10b_table", "MiniBatch 32x10b 41B (Table)", batch_samples, 150_000);
    bench_mini_batch_tier!(cfg, mini_simd, "mini_batch_32x10b_simd", "MiniBatch 32x10b 41B (SIMD-First)", batch_samples, 150_000);
    bench_mini_batch_tier!(cfg, mini_unrolled, "mini_batch_32x10b_unrolled", "MiniBatch 32x10b 41B (Unrolled)", batch_samples, 150_000);

    bench_mini_fcb_tier!(cfg, mini_table, "mini_fast_ctrl_2b_table", "MiniFastCtrlBlock 2B (Table)", 180_000);
    bench_mini_fcb_tier!(cfg, mini_simd, "mini_fast_ctrl_2b_simd", "MiniFastCtrlBlock 2B (SIMD-First)", 400_000);
    bench_mini_fcb_tier!(cfg, mini_unrolled, "mini_fast_ctrl_2b_unrolled", "MiniFastCtrlBlock 2B (Unrolled)", 400_000);

    // 4b. Cross-Layer SIMD Benchmarks (Phases A, B, C)
    // Phase A: 2-layer Cross-Layer FixedBitWindow (`MiniCrossLayerHeader`, 28b -> 4B)
    bench_mini_xlayer_hdr_tier!(cfg, mini_table, "mini_xlayer_hdr_4b_table", "MiniXLayerHdr 28b 4B (Table)", 180_000);
    bench_mini_xlayer_hdr_tier!(cfg, mini_simd, "mini_xlayer_hdr_4b_simd", "MiniXLayerHdr 28b 4B (SIMD-First)", 400_000);
    bench_mini_xlayer_hdr_tier!(cfg, mini_unrolled, "mini_xlayer_hdr_4b_unrolled", "MiniXLayerHdr 28b 4B (Unrolled)", 400_000);

    // Phase B: 2-layer BatchStruct SIMD (`MiniMeasCellList`, 32 x 24b -> 97B)
    bench_mini_batch_struct_tier!(cfg, mini_table, "mini_batch_struct_32x24b_table", "MiniMeasCellList 32x24b 97B (Table)", 40_000);
    bench_mini_batch_struct_tier!(cfg, mini_simd, "mini_batch_struct_32x24b_simd", "MiniMeasCellList 32x24b 97B (SIMD-First)", 150_000);
    bench_mini_batch_struct_tier!(cfg, mini_unrolled, "mini_batch_struct_32x24b_unrolled", "MiniMeasCellList 32x24b 97B (Unrolled)", 150_000);

    // Phase C: 1-layer SparsePreamble (`MiniSparseConfig`, 16 OPTIONAL fields, 2/16 present -> 4B)
    let sparse_opt16_wire: [u8; 4] = {
        let sparse_cfg = mini_unrolled::MiniSparseConfig {
            opt0: None,
            opt1: None,
            opt2: Some(0x5A),
            opt3: None,
            opt4: None,
            opt5: None,
            opt6: None,
            opt7: None,
            opt8: None,
            opt9: None,
            opt10: None,
            opt11: None,
            opt12: None,
            opt13: None,
            opt14: Some(0xC3),
            opt15: None,
        };
        let mut buf = [0u8; 16];
        let mut pred = UperPred::new();
        let enc = sparse_cfg
            .encode_pdu(&mut buf, &mut pred)
            .expect("canonical MiniSparseConfig encode failed");
        assert_eq!(
            enc,
            &[0x20, 0x02, 0x5A, 0xC3],
            "MiniSparseConfig 2/16 canonical wire mismatch"
        );
        [enc[0], enc[1], enc[2], enc[3]]
    };
    bench_mini_sparse_opt16_tier!(cfg, mini_table, "mini_sparse_opt16_table", "MiniSparseOpt16 2/16 4B (Table)", sparse_opt16_wire, 120_000);
    bench_mini_sparse_opt16_tier!(cfg, mini_simd, "mini_sparse_opt16_simd", "MiniSparseOpt16 2/16 4B (SIMD-First)", sparse_opt16_wire, 300_000);
    bench_mini_sparse_opt16_tier!(cfg, mini_unrolled, "mini_sparse_opt16_unrolled", "MiniSparseOpt16 2/16 4B (Unrolled)", sparse_opt16_wire, 300_000);

    // 5. Multi-Message RRC L1i Pressure Mix
    bench_rrc_mix_tier!(cfg, lte_table, nr_table, mini_table, "rrc_mix_table", "RRC Mix LTE/NR/Mini (Table)", batch_samples, 30_000);
    bench_rrc_mix_tier!(cfg, lte_simd, nr_simd, mini_simd, "rrc_mix_simd", "RRC Mix LTE/NR/Mini (SIMD-First)", batch_samples, 60_000);
    bench_rrc_mix_tier!(cfg, lte_unrolled, nr_unrolled, mini_unrolled, "rrc_mix_unrolled", "RRC Mix LTE/NR/Mini (Unrolled)", batch_samples, 60_000);

    // 6. Direct `vasn-simd` operator microkernels
    bench_simd_microkernels(&mut cfg);

    if cfg.json_mode {
        cfg.emit_json();
    }
}
