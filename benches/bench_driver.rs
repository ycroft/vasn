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

#![recursion_limit = "512"]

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

include!("corpus_data.rs");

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
// 1. 3GPP S1AP APER Benchmarks (35B..1148B and 6-PDU Multi-Procedure L1i Mix)
// ============================================================================

macro_rules! bench_s1ap_tier {
    ($cfg:expr, $mod_name:ident, $key:expr, $label:expr, $payload:expr, $expected_proc:expr, $iters:expr) => {{
        if $cfg.should_run($key) {
            let wire: &[u8] = &$payload;
            let mut arena_mem = vec![0u8; 65_536];
            let mut out_buf = vec![0u8; 4096];
            let mut pred = AperPred::new();

            // Strict bit-for-bit round-trip & semantic sanity check before timing.
            {
                let mut arena = AperArena::new(&mut arena_mem);
                let pdu = $mod_name::S1apPdu::decode_pdu(wire, &mut arena)
                    .expect(concat!("decode failed for ", $label));
                let $mod_name::S1apPdu::InitiatingMessage(init) = pdu else {
                    panic!("expected InitiatingMessage for {}", $label);
                };
                assert_eq!(init.procedure_code, $expected_proc);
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

            let mut encode_arena_mem = vec![0u8; 65_536];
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

/// Multi-Message S1AP L1i Pressure Mix: rotating 6 real S1AP procedures (35B..1148B).
macro_rules! bench_s1ap_mix_tier {
    ($cfg:expr, $mod_name:ident, $key:expr, $label:expr, $cycles:expr) => {{
        if $cfg.should_run($key) {
            let wires: [&[u8]; 6] = [
                &S1AP_35B,
                &S1AP_55B,
                &S1AP_INIT_UE,
                &S1AP_186B,
                &S1AP_INIT_CTX_SETUP,
                &S1AP_HANDOVER_REQ,
            ];
            let total_bytes: usize = wires.iter().map(|w| w.len()).sum();
            let avg_bytes = total_bytes as f64 / wires.len() as f64;
            let mut arena_mem = vec![0u8; 65_536];
            let mut out_buf = vec![0u8; 4096];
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

            let dec_stats = measure_ops($cycles / 10, $cycles, wires.len(), avg_bytes, || {
                for &w in &wires {
                    let mut arena = AperArena::new(&mut arena_mem);
                    let pdu = $mod_name::S1apPdu::decode_pdu(black_box(w), &mut arena).unwrap();
                    black_box(&pdu);
                }
            });

            let mut enc_mem0 = vec![0u8; 65_536];
            let mut enc_mem1 = vec![0u8; 65_536];
            let mut enc_mem2 = vec![0u8; 65_536];
            let mut enc_mem3 = vec![0u8; 65_536];
            let mut enc_mem4 = vec![0u8; 65_536];
            let mut enc_mem5 = vec![0u8; 65_536];
            let mut a0 = AperArena::new(&mut enc_mem0);
            let mut a1 = AperArena::new(&mut enc_mem1);
            let mut a2 = AperArena::new(&mut enc_mem2);
            let mut a3 = AperArena::new(&mut enc_mem3);
            let mut a4 = AperArena::new(&mut enc_mem4);
            let mut a5 = AperArena::new(&mut enc_mem5);
            let pdu0 = $mod_name::S1apPdu::decode_pdu(wires[0], &mut a0).unwrap();
            let pdu1 = $mod_name::S1apPdu::decode_pdu(wires[1], &mut a1).unwrap();
            let pdu2 = $mod_name::S1apPdu::decode_pdu(wires[2], &mut a2).unwrap();
            let pdu3 = $mod_name::S1apPdu::decode_pdu(wires[3], &mut a3).unwrap();
            let pdu4 = $mod_name::S1apPdu::decode_pdu(wires[4], &mut a4).unwrap();
            let pdu5 = $mod_name::S1apPdu::decode_pdu(wires[5], &mut a5).unwrap();
            let pdus = [&pdu0, &pdu1, &pdu2, &pdu3, &pdu4, &pdu5];

            // Prime predictor across all 6 procedures/sizes.
            for p in pdus {
                let _ = p.encode_pdu(&mut out_buf, &mut pred).unwrap();
            }

            let enc_stats = measure_ops($cycles / 10, $cycles, wires.len(), avg_bytes, || {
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

/// Generic realistic UPER PDU benchmark macro (handles medium/large 3GPP LTE/NR RRC messages).
macro_rules! bench_uper_pdu_tier {
    ($cfg:expr, $mod_name:ident, $ty_name:ident, $category:expr, $key:expr, $label:expr, $payload:expr, $iters:expr) => {{
        if $cfg.should_run($key) {
            let wire: &[u8] = &$payload;
            let mut arena_mem = vec![0u8; 262_144];
            let mut out_buf = vec![0u8; 4096];
            let mut pred = UperPred::new();

            // Strict bit-for-bit round-trip check before timing.
            {
                let mut arena = UperArena::new(&mut arena_mem);
                let msg = $mod_name::$ty_name::decode_pdu(wire, &mut arena)
                    .expect(concat!("decode failed for ", $label));
                let reenc = msg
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
                let mut arena = UperArena::new(&mut arena_mem);
                let msg = $mod_name::$ty_name::decode_pdu(black_box(wire), &mut arena).unwrap();
                black_box(&msg);
            });

            let mut encode_arena_mem = vec![0u8; 262_144];
            let mut encode_arena = UperArena::new(&mut encode_arena_mem);
            let msg = $mod_name::$ty_name::decode_pdu(wire, &mut encode_arena).unwrap();
            let _ = msg.encode_pdu(&mut out_buf, &mut pred).unwrap();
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
                category: $category,
                wire_bytes: wire.len() as f64,
                dec_op: "decode",
                enc_op: Some("encode"),
                dec: dec_stats,
                enc: Some(enc_stats),
            });
        }
    }};
}

/// Realistic LTE RRC multi-channel business mix: SIB1 (31B), MeasReport (77B), UE-Cap (250B), Reconfig (452B).
macro_rules! bench_lte_biz_mix_tier {
    ($cfg:expr, $mod_name:ident, $key:expr, $label:expr, $cycles:expr) => {{
        if $cfg.should_run($key) {
            let w0: &[u8] = &LTE_BCCH_SIB1;
            let w1: &[u8] = &LTE_ULDCCH_MEAS_RPT;
            let w2: &[u8] = &LTE_UE_CAP;
            let w3: &[u8] = &LTE_DLDCCH_RECONFIG;
            let avg_bytes = (w0.len() + w1.len() + w2.len() + w3.len()) as f64 / 4.0;
            let mut arena_mem = vec![0u8; 262_144];
            let mut out_buf = vec![0u8; 4096];
            let mut pred = UperPred::new();

            // Verify bit-exact round-trip across all 4 channels.
            {
                let mut a = UperArena::new(&mut arena_mem);
                let m = $mod_name::BcchDlSchMessage::decode_pdu(w0, &mut a).unwrap();
                assert_eq!(m.encode_pdu(&mut out_buf, &mut pred).unwrap(), w0);
            }
            {
                let mut a = UperArena::new(&mut arena_mem);
                let m = $mod_name::UlDcchMessage::decode_pdu(w1, &mut a).unwrap();
                assert_eq!(m.encode_pdu(&mut out_buf, &mut pred).unwrap(), w1);
            }
            {
                let mut a = UperArena::new(&mut arena_mem);
                let m = $mod_name::UeEutraCapability::decode_pdu(w2, &mut a).unwrap();
                assert_eq!(m.encode_pdu(&mut out_buf, &mut pred).unwrap(), w2);
            }
            {
                let mut a = UperArena::new(&mut arena_mem);
                let m = $mod_name::DlDcchMessage::decode_pdu(w3, &mut a).unwrap();
                assert_eq!(m.encode_pdu(&mut out_buf, &mut pred).unwrap(), w3);
            }

            let dec_stats = measure_ops($cycles / 10, $cycles, 4, avg_bytes, || {
                {
                    let mut a = UperArena::new(&mut arena_mem);
                    let m = $mod_name::BcchDlSchMessage::decode_pdu(black_box(w0), &mut a).unwrap();
                    black_box(&m);
                }
                {
                    let mut a = UperArena::new(&mut arena_mem);
                    let m = $mod_name::UlDcchMessage::decode_pdu(black_box(w1), &mut a).unwrap();
                    black_box(&m);
                }
                {
                    let mut a = UperArena::new(&mut arena_mem);
                    let m = $mod_name::UeEutraCapability::decode_pdu(black_box(w2), &mut a).unwrap();
                    black_box(&m);
                }
                {
                    let mut a = UperArena::new(&mut arena_mem);
                    let m = $mod_name::DlDcchMessage::decode_pdu(black_box(w3), &mut a).unwrap();
                    black_box(&m);
                }
            });

            let mut em0 = vec![0u8; 262_144];
            let mut em1 = vec![0u8; 262_144];
            let mut em2 = vec![0u8; 524_288];
            let mut em3 = vec![0u8; 524_288];
            let mut a0 = UperArena::new(&mut em0);
            let mut a1 = UperArena::new(&mut em1);
            let mut a2 = UperArena::new(&mut em2);
            let mut a3 = UperArena::new(&mut em3);
            let m0 = $mod_name::BcchDlSchMessage::decode_pdu(w0, &mut a0).unwrap();
            let m1 = $mod_name::UlDcchMessage::decode_pdu(w1, &mut a1).unwrap();
            let m2 = $mod_name::UeEutraCapability::decode_pdu(w2, &mut a2).unwrap();
            let m3 = $mod_name::DlDcchMessage::decode_pdu(w3, &mut a3).unwrap();

            let enc_stats = measure_ops($cycles / 10, $cycles, 4, avg_bytes, || {
                black_box(black_box(&m0).encode_pdu(black_box(&mut out_buf), &mut pred).unwrap().len());
                black_box(black_box(&m1).encode_pdu(black_box(&mut out_buf), &mut pred).unwrap().len());
                black_box(black_box(&m2).encode_pdu(black_box(&mut out_buf), &mut pred).unwrap().len());
                black_box(black_box(&m3).encode_pdu(black_box(&mut out_buf), &mut pred).unwrap().len());
            });

            $cfg.record(BenchEntry {
                key: $key.to_owned(),
                label: $label.to_owned(),
                category: "lte_biz_mix",
                wire_bytes: avg_bytes,
                dec_op: "decode",
                enc_op: Some("encode"),
                dec: dec_stats,
                enc: Some(enc_stats),
            });
        }
    }};
}

/// Realistic NR RRC multi-channel business mix: SIB1 (75B), MeasReport (321B), CellGroup (611B), Reconfig (908B), UE-Cap (1323B).
macro_rules! bench_nr_biz_mix_tier {
    ($cfg:expr, $mod_name:ident, $key:expr, $label:expr, $cycles:expr) => {{
        if $cfg.should_run($key) {
            let w0: &[u8] = &NR_BCCH_SIB1;
            let w1: &[u8] = &NR_ULDCCH_MEAS_RPT;
            let w2: &[u8] = &NR_CELL_GROUP_CFG;
            let w3: &[u8] = &NR_DLDCCH_RECONFIG;
            let w4: &[u8] = &NR_UE_CAP;
            let avg_bytes = (w0.len() + w1.len() + w2.len() + w3.len() + w4.len()) as f64 / 5.0;
            let mut arena_mem = vec![0u8; 524_288];
            let mut out_buf = vec![0u8; 4096];
            let mut pred = UperPred::new();

            // Verify bit-exact round-trip across all 5 channels.
            {
                let mut a = UperArena::new(&mut arena_mem);
                let m = $mod_name::BcchDlSchMessage::decode_pdu(w0, &mut a).unwrap();
                assert_eq!(m.encode_pdu(&mut out_buf, &mut pred).unwrap(), w0);
            }
            {
                let mut a = UperArena::new(&mut arena_mem);
                let m = $mod_name::UlDcchMessage::decode_pdu(w1, &mut a).unwrap();
                assert_eq!(m.encode_pdu(&mut out_buf, &mut pred).unwrap(), w1);
            }
            {
                let mut a = UperArena::new(&mut arena_mem);
                let m = $mod_name::CellGroupConfig::decode_pdu(w2, &mut a).unwrap();
                assert_eq!(m.encode_pdu(&mut out_buf, &mut pred).unwrap(), w2);
            }
            {
                let mut a = UperArena::new(&mut arena_mem);
                let m = $mod_name::DlDcchMessage::decode_pdu(w3, &mut a).unwrap();
                assert_eq!(m.encode_pdu(&mut out_buf, &mut pred).unwrap(), w3);
            }
            {
                let mut a = UperArena::new(&mut arena_mem);
                let m = $mod_name::UeNrCapability::decode_pdu(w4, &mut a).unwrap();
                assert_eq!(m.encode_pdu(&mut out_buf, &mut pred).unwrap(), w4);
            }

            let dec_stats = measure_ops($cycles / 10, $cycles, 5, avg_bytes, || {
                {
                    let mut a = UperArena::new(&mut arena_mem);
                    let m = $mod_name::BcchDlSchMessage::decode_pdu(black_box(w0), &mut a).unwrap();
                    black_box(&m);
                }
                {
                    let mut a = UperArena::new(&mut arena_mem);
                    let m = $mod_name::UlDcchMessage::decode_pdu(black_box(w1), &mut a).unwrap();
                    black_box(&m);
                }
                {
                    let mut a = UperArena::new(&mut arena_mem);
                    let m = $mod_name::CellGroupConfig::decode_pdu(black_box(w2), &mut a).unwrap();
                    black_box(&m);
                }
                {
                    let mut a = UperArena::new(&mut arena_mem);
                    let m = $mod_name::DlDcchMessage::decode_pdu(black_box(w3), &mut a).unwrap();
                    black_box(&m);
                }
                {
                    let mut a = UperArena::new(&mut arena_mem);
                    let m = $mod_name::UeNrCapability::decode_pdu(black_box(w4), &mut a).unwrap();
                    black_box(&m);
                }
            });

            let mut em0 = vec![0u8; 262_144];
            let mut em1 = vec![0u8; 262_144];
            let mut em2 = vec![0u8; 524_288];
            let mut em3 = vec![0u8; 524_288];
            let mut em4 = vec![0u8; 524_288];
            let mut a0 = UperArena::new(&mut em0);
            let mut a1 = UperArena::new(&mut em1);
            let mut a2 = UperArena::new(&mut em2);
            let mut a3 = UperArena::new(&mut em3);
            let mut a4 = UperArena::new(&mut em4);
            let m0 = $mod_name::BcchDlSchMessage::decode_pdu(w0, &mut a0).unwrap();
            let m1 = $mod_name::UlDcchMessage::decode_pdu(w1, &mut a1).unwrap();
            let m2 = $mod_name::CellGroupConfig::decode_pdu(w2, &mut a2).unwrap();
            let m3 = $mod_name::DlDcchMessage::decode_pdu(w3, &mut a3).unwrap();
            let m4 = $mod_name::UeNrCapability::decode_pdu(w4, &mut a4).unwrap();

            let enc_stats = measure_ops($cycles / 10, $cycles, 5, avg_bytes, || {
                black_box(black_box(&m0).encode_pdu(black_box(&mut out_buf), &mut pred).unwrap().len());
                black_box(black_box(&m1).encode_pdu(black_box(&mut out_buf), &mut pred).unwrap().len());
                black_box(black_box(&m2).encode_pdu(black_box(&mut out_buf), &mut pred).unwrap().len());
                black_box(black_box(&m3).encode_pdu(black_box(&mut out_buf), &mut pred).unwrap().len());
                black_box(black_box(&m4).encode_pdu(black_box(&mut out_buf), &mut pred).unwrap().len());
            });

            $cfg.record(BenchEntry {
                key: $key.to_owned(),
                label: $label.to_owned(),
                category: "nr_biz_mix",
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
                assert_eq!(*dec, fcb);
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
                assert_eq!(*dec, hdr, "decoded struct mismatch for {}", $label);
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
                assert_eq!(*dec_fcb, fcb);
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

    // 1. 3GPP S1AP `S1AP-PDU` (APER): 35B..1148B across 4 Procedures + 6-PDU Multi-Procedure L1i Mix
    bench_s1ap_tier!(cfg, s1ap_table, "s1ap_35b_table", "S1AP S1Setup 35B (Pure Table)", S1AP_35B, 17, 50_000);
    bench_s1ap_tier!(cfg, s1ap_auto, "s1ap_35b_auto", "S1AP S1Setup 35B (Auto-Unroll)", S1AP_35B, 17, 60_000);
    bench_s1ap_tier!(cfg, s1ap_guided, "s1ap_35b_guided", "S1AP S1Setup 35B (Hot-Guided)", S1AP_35B, 17, 60_000);
    bench_s1ap_tier!(cfg, s1ap_full, "s1ap_35b_full", "S1AP S1Setup 35B (Full-Unroll)", S1AP_35B, 17, 60_000);

    bench_s1ap_tier!(cfg, s1ap_table, "s1ap_55b_table", "S1AP S1Setup 55B (Pure Table)", S1AP_55B, 17, 40_000);
    bench_s1ap_tier!(cfg, s1ap_auto, "s1ap_55b_auto", "S1AP S1Setup 55B (Auto-Unroll)", S1AP_55B, 17, 50_000);
    bench_s1ap_tier!(cfg, s1ap_guided, "s1ap_55b_guided", "S1AP S1Setup 55B (Hot-Guided)", S1AP_55B, 17, 50_000);
    bench_s1ap_tier!(cfg, s1ap_full, "s1ap_55b_full", "S1AP S1Setup 55B (Full-Unroll)", S1AP_55B, 17, 50_000);

    bench_s1ap_tier!(cfg, s1ap_table, "s1ap_117b_init_ue_table", "S1AP InitialUE 117B (Pure Table)", S1AP_INIT_UE, 12, 25_000);
    bench_s1ap_tier!(cfg, s1ap_auto, "s1ap_117b_init_ue_auto", "S1AP InitialUE 117B (Auto-Unroll)", S1AP_INIT_UE, 12, 30_000);
    bench_s1ap_tier!(cfg, s1ap_guided, "s1ap_117b_init_ue_guided", "S1AP InitialUE 117B (Hot-Guided)", S1AP_INIT_UE, 12, 35_000);
    bench_s1ap_tier!(cfg, s1ap_full, "s1ap_117b_init_ue_full", "S1AP InitialUE 117B (Full-Unroll)", S1AP_INIT_UE, 12, 35_000);

    bench_s1ap_tier!(cfg, s1ap_table, "s1ap_186b_table", "S1AP S1Setup 186B (Pure Table)", S1AP_186B, 17, 20_000);
    bench_s1ap_tier!(cfg, s1ap_auto, "s1ap_186b_auto", "S1AP S1Setup 186B (Auto-Unroll)", S1AP_186B, 17, 25_000);
    bench_s1ap_tier!(cfg, s1ap_guided, "s1ap_186b_guided", "S1AP S1Setup 186B (Hot-Guided)", S1AP_186B, 17, 25_000);
    bench_s1ap_tier!(cfg, s1ap_full, "s1ap_186b_full", "S1AP S1Setup 186B (Full-Unroll)", S1AP_186B, 17, 25_000);

    bench_s1ap_tier!(cfg, s1ap_table, "s1ap_546b_init_ctx_table", "S1AP InitCtxSetup 546B (Pure Table)", S1AP_INIT_CTX_SETUP, 9, 8_000);
    bench_s1ap_tier!(cfg, s1ap_auto, "s1ap_546b_init_ctx_auto", "S1AP InitCtxSetup 546B (Auto-Unroll)", S1AP_INIT_CTX_SETUP, 9, 10_000);
    bench_s1ap_tier!(cfg, s1ap_guided, "s1ap_546b_init_ctx_guided", "S1AP InitCtxSetup 546B (Hot-Guided)", S1AP_INIT_CTX_SETUP, 9, 12_000);
    bench_s1ap_tier!(cfg, s1ap_full, "s1ap_546b_init_ctx_full", "S1AP InitCtxSetup 546B (Full-Unroll)", S1AP_INIT_CTX_SETUP, 9, 12_000);

    bench_s1ap_tier!(cfg, s1ap_table, "s1ap_1148b_ho_req_table", "S1AP HandoverReq 1148B (Pure Table)", S1AP_HANDOVER_REQ, 1, 5_000);
    bench_s1ap_tier!(cfg, s1ap_auto, "s1ap_1148b_ho_req_auto", "S1AP HandoverReq 1148B (Auto-Unroll)", S1AP_HANDOVER_REQ, 1, 6_000);
    bench_s1ap_tier!(cfg, s1ap_guided, "s1ap_1148b_ho_req_guided", "S1AP HandoverReq 1148B (Hot-Guided)", S1AP_HANDOVER_REQ, 1, 8_000);
    bench_s1ap_tier!(cfg, s1ap_full, "s1ap_1148b_ho_req_full", "S1AP HandoverReq 1148B (Full-Unroll)", S1AP_HANDOVER_REQ, 1, 8_000);

    bench_s1ap_mix_tier!(cfg, s1ap_table, "s1ap_mix_table", "S1AP Mix 6-PDU 35..1148B (Pure Table)", 2_500);
    bench_s1ap_mix_tier!(cfg, s1ap_auto, "s1ap_mix_auto", "S1AP Mix 6-PDU 35..1148B (Auto-Unroll)", 3_000);
    bench_s1ap_mix_tier!(cfg, s1ap_guided, "s1ap_mix_guided", "S1AP Mix 6-PDU 35..1148B (Hot-Guided)", 3_500);
    bench_s1ap_mix_tier!(cfg, s1ap_full, "s1ap_mix_full", "S1AP Mix 6-PDU 35..1148B (Full-Unroll)", 3_500);

    // 2. 3GPP LTE RRC (UPER): Short UL-CCCH (6B) + Full Business Channels (SIB1, MeasReport, UE-Cap, Reconfig, Mix)
    bench_lte_rrc_tier!(cfg, lte_table, "lte_ulccch_6b_table", "LTE RRC UL-CCCH 6B (Pure Table)", 120_000);
    bench_lte_rrc_tier!(cfg, lte_auto, "lte_ulccch_6b_auto", "LTE RRC UL-CCCH 6B (Auto-Unroll)", 300_000);
    bench_lte_rrc_tier!(cfg, lte_full, "lte_ulccch_6b_full", "LTE RRC UL-CCCH 6B (Full-Unroll)", 300_000);

    bench_uper_pdu_tier!(cfg, lte_biz_table, BcchDlSchMessage, "lte_biz", "lte_sib1_31b_table", "LTE SIB1 31B (Pure Table)", LTE_BCCH_SIB1, 25_000);
    bench_uper_pdu_tier!(cfg, lte_biz_auto, BcchDlSchMessage, "lte_biz", "lte_sib1_31b_auto", "LTE SIB1 31B (Auto-Unroll)", LTE_BCCH_SIB1, 30_000);
    bench_uper_pdu_tier!(cfg, lte_biz_guided, BcchDlSchMessage, "lte_biz", "lte_sib1_31b_guided", "LTE SIB1 31B (Hot-Guided)", LTE_BCCH_SIB1, 40_000);

    bench_uper_pdu_tier!(cfg, lte_biz_table, UlDcchMessage, "lte_biz", "lte_meas_rpt_77b_table", "LTE MeasReport 77B (Pure Table)", LTE_ULDCCH_MEAS_RPT, 15_000);
    bench_uper_pdu_tier!(cfg, lte_biz_auto, UlDcchMessage, "lte_biz", "lte_meas_rpt_77b_auto", "LTE MeasReport 77B (Auto-Unroll)", LTE_ULDCCH_MEAS_RPT, 20_000);
    bench_uper_pdu_tier!(cfg, lte_biz_guided, UlDcchMessage, "lte_biz", "lte_meas_rpt_77b_guided", "LTE MeasReport 77B (Hot-Guided)", LTE_ULDCCH_MEAS_RPT, 30_000);

    bench_uper_pdu_tier!(cfg, lte_biz_table, UeEutraCapability, "lte_biz", "lte_ue_cap_250b_table", "LTE UE-Cap 250B (Pure Table)", LTE_UE_CAP, 3_000);
    bench_uper_pdu_tier!(cfg, lte_biz_auto, UeEutraCapability, "lte_biz", "lte_ue_cap_250b_auto", "LTE UE-Cap 250B (Auto-Unroll)", LTE_UE_CAP, 4_000);
    bench_uper_pdu_tier!(cfg, lte_biz_guided, UeEutraCapability, "lte_biz", "lte_ue_cap_250b_guided", "LTE UE-Cap 250B (Hot-Guided)", LTE_UE_CAP, 5_000);

    bench_uper_pdu_tier!(cfg, lte_biz_table, DlDcchMessage, "lte_biz", "lte_reconfig_452b_table", "LTE Reconfig 452B (Pure Table)", LTE_DLDCCH_RECONFIG, 3_000);
    bench_uper_pdu_tier!(cfg, lte_biz_auto, DlDcchMessage, "lte_biz", "lte_reconfig_452b_auto", "LTE Reconfig 452B (Auto-Unroll)", LTE_DLDCCH_RECONFIG, 4_000);
    bench_uper_pdu_tier!(cfg, lte_biz_guided, DlDcchMessage, "lte_biz", "lte_reconfig_452b_guided", "LTE Reconfig 452B (Hot-Guided)", LTE_DLDCCH_RECONFIG, 6_000);

    bench_lte_biz_mix_tier!(cfg, lte_biz_table, "lte_biz_mix_table", "LTE Biz Mix 4-PDU 31..452B (Pure Table)", 1_500);
    bench_lte_biz_mix_tier!(cfg, lte_biz_auto, "lte_biz_mix_auto", "LTE Biz Mix 4-PDU 31..452B (Auto-Unroll)", 2_000);
    bench_lte_biz_mix_tier!(cfg, lte_biz_guided, "lte_biz_mix_guided", "LTE Biz Mix 4-PDU 31..452B (Hot-Guided)", 2_500);

    // 3. 3GPP NR RRC (UPER): Short UL-CCCH (6B) + Full Business Channels (SIB1, MeasReport, CellGroup, Reconfig, UE-Cap, Mix)
    bench_nr_rrc_tier!(cfg, nr_table, "nr_ulccch_6b_table", "NR RRC UL-CCCH 6B (Pure Table)", 150_000);
    bench_nr_rrc_tier!(cfg, nr_auto, "nr_ulccch_6b_auto", "NR RRC UL-CCCH 6B (Auto-Unroll)", 400_000);
    bench_nr_rrc_tier!(cfg, nr_full, "nr_ulccch_6b_full", "NR RRC UL-CCCH 6B (Full-Unroll)", 400_000);

    bench_uper_pdu_tier!(cfg, nr_biz_table, BcchDlSchMessage, "nr_biz", "nr_sib1_75b_table", "NR SIB1 75B (Pure Table)", NR_BCCH_SIB1, 15_000);
    bench_uper_pdu_tier!(cfg, nr_biz_auto, BcchDlSchMessage, "nr_biz", "nr_sib1_75b_auto", "NR SIB1 75B (Auto-Unroll)", NR_BCCH_SIB1, 20_000);
    bench_uper_pdu_tier!(cfg, nr_biz_guided, BcchDlSchMessage, "nr_biz", "nr_sib1_75b_guided", "NR SIB1 75B (Hot-Guided)", NR_BCCH_SIB1, 30_000);

    bench_uper_pdu_tier!(cfg, nr_biz_table, UlDcchMessage, "nr_biz", "nr_meas_rpt_321b_table", "NR MeasReport 321B (Pure Table)", NR_ULDCCH_MEAS_RPT, 4_000);
    bench_uper_pdu_tier!(cfg, nr_biz_auto, UlDcchMessage, "nr_biz", "nr_meas_rpt_321b_auto", "NR MeasReport 321B (Auto-Unroll)", NR_ULDCCH_MEAS_RPT, 6_000);
    bench_uper_pdu_tier!(cfg, nr_biz_guided, UlDcchMessage, "nr_biz", "nr_meas_rpt_321b_guided", "NR MeasReport 321B (Hot-Guided)", NR_ULDCCH_MEAS_RPT, 10_000);

    bench_uper_pdu_tier!(cfg, nr_biz_table, CellGroupConfig, "nr_biz", "nr_cell_group_611b_table", "NR CellGroupCfg 611B (Pure Table)", NR_CELL_GROUP_CFG, 2_500);
    bench_uper_pdu_tier!(cfg, nr_biz_auto, CellGroupConfig, "nr_biz", "nr_cell_group_611b_auto", "NR CellGroupCfg 611B (Auto-Unroll)", NR_CELL_GROUP_CFG, 3_500);
    bench_uper_pdu_tier!(cfg, nr_biz_guided, CellGroupConfig, "nr_biz", "nr_cell_group_611b_guided", "NR CellGroupCfg 611B (Hot-Guided)", NR_CELL_GROUP_CFG, 5_000);

    bench_uper_pdu_tier!(cfg, nr_biz_table, DlDcchMessage, "nr_biz", "nr_reconfig_908b_table", "NR Reconfig 908B (Pure Table)", NR_DLDCCH_RECONFIG, 2_500);
    bench_uper_pdu_tier!(cfg, nr_biz_auto, DlDcchMessage, "nr_biz", "nr_reconfig_908b_auto", "NR Reconfig 908B (Auto-Unroll)", NR_DLDCCH_RECONFIG, 3_500);
    bench_uper_pdu_tier!(cfg, nr_biz_guided, DlDcchMessage, "nr_biz", "nr_reconfig_908b_guided", "NR Reconfig 908B (Hot-Guided)", NR_DLDCCH_RECONFIG, 5_000);

    bench_uper_pdu_tier!(cfg, nr_biz_table, UeNrCapability, "nr_biz", "nr_ue_cap_1323b_table", "NR UE-Cap 1323B (Pure Table)", NR_UE_CAP, 1_500);
    bench_uper_pdu_tier!(cfg, nr_biz_auto, UeNrCapability, "nr_biz", "nr_ue_cap_1323b_auto", "NR UE-Cap 1323B (Auto-Unroll)", NR_UE_CAP, 2_000);
    bench_uper_pdu_tier!(cfg, nr_biz_guided, UeNrCapability, "nr_biz", "nr_ue_cap_1323b_guided", "NR UE-Cap 1323B (Hot-Guided)", NR_UE_CAP, 3_000);

    bench_nr_biz_mix_tier!(cfg, nr_biz_table, "nr_biz_mix_table", "NR Biz Mix 5-PDU 75..1323B (Pure Table)", 600);
    bench_nr_biz_mix_tier!(cfg, nr_biz_auto, "nr_biz_mix_auto", "NR Biz Mix 5-PDU 75..1323B (Auto-Unroll)", 800);
    bench_nr_biz_mix_tier!(cfg, nr_biz_guided, "nr_biz_mix_guided", "NR Biz Mix 5-PDU 75..1323B (Hot-Guided)", 1_000);

    // 4. Mini-RRC `MiniMeasurementBatch` (32x10-bit UPER, 41B) & `MiniFastControlBlock` (2B)
    let batch_samples: [u16; 32] = core::array::from_fn(|i| ((i as u16) * 33) & 0x3FF);
    bench_mini_batch_tier!(cfg, mini_table, "mini_batch_32x10b_table", "MiniBatch 32x10b 41B (Pure Table)", batch_samples, 150_000);
    bench_mini_batch_tier!(cfg, mini_auto, "mini_batch_32x10b_auto", "MiniBatch 32x10b 41B (Auto-Unroll)", batch_samples, 150_000);
    bench_mini_batch_tier!(cfg, mini_full, "mini_batch_32x10b_full", "MiniBatch 32x10b 41B (Full-Unroll)", batch_samples, 150_000);

    bench_mini_fcb_tier!(cfg, mini_table, "mini_fast_ctrl_2b_table", "MiniFastCtrlBlock 2B (Pure Table)", 180_000);
    bench_mini_fcb_tier!(cfg, mini_auto, "mini_fast_ctrl_2b_auto", "MiniFastCtrlBlock 2B (Auto-Unroll)", 400_000);
    bench_mini_fcb_tier!(cfg, mini_full, "mini_fast_ctrl_2b_full", "MiniFastCtrlBlock 2B (Full-Unroll)", 400_000);

    // 4b. Cross-Layer SIMD Benchmarks (Phases A, B, C)
    // Phase A: 2-layer Cross-Layer FixedBitWindow (`MiniCrossLayerHeader`, 28b -> 4B)
    bench_mini_xlayer_hdr_tier!(cfg, mini_table, "mini_xlayer_hdr_4b_table", "MiniXLayerHdr 28b 4B (Pure Table)", 180_000);
    bench_mini_xlayer_hdr_tier!(cfg, mini_auto, "mini_xlayer_hdr_4b_auto", "MiniXLayerHdr 28b 4B (Auto-Unroll)", 400_000);
    bench_mini_xlayer_hdr_tier!(cfg, mini_full, "mini_xlayer_hdr_4b_full", "MiniXLayerHdr 28b 4B (Full-Unroll)", 400_000);

    // Phase B: 2-layer BatchStruct SIMD (`MiniMeasCellList`, 32 x 24b -> 97B)
    bench_mini_batch_struct_tier!(cfg, mini_table, "mini_batch_struct_32x24b_table", "MiniMeasCellList 32x24b 97B (Pure Table)", 40_000);
    bench_mini_batch_struct_tier!(cfg, mini_auto, "mini_batch_struct_32x24b_auto", "MiniMeasCellList 32x24b 97B (Auto-Unroll)", 150_000);
    bench_mini_batch_struct_tier!(cfg, mini_full, "mini_batch_struct_32x24b_full", "MiniMeasCellList 32x24b 97B (Full-Unroll)", 150_000);

    // Phase C: 1-layer SparsePreamble (`MiniSparseConfig`, 16 OPTIONAL fields, 2/16 present -> 4B)
    let sparse_opt16_wire: [u8; 4] = {
        use vasn_codec_uper::AsnOpt;
        let sparse_cfg = mini_full::MiniSparseConfig {
            opt0: AsnOpt::none(),
            opt1: AsnOpt::none(),
            opt2: AsnOpt::some(0x5A),
            opt3: AsnOpt::none(),
            opt4: AsnOpt::none(),
            opt5: AsnOpt::none(),
            opt6: AsnOpt::none(),
            opt7: AsnOpt::none(),
            opt8: AsnOpt::none(),
            opt9: AsnOpt::none(),
            opt10: AsnOpt::none(),
            opt11: AsnOpt::none(),
            opt12: AsnOpt::none(),
            opt13: AsnOpt::none(),
            opt14: AsnOpt::some(0xC3),
            opt15: AsnOpt::none(),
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
    bench_mini_sparse_opt16_tier!(cfg, mini_table, "mini_sparse_opt16_table", "MiniSparseOpt16 2/16 4B (Pure Table)", sparse_opt16_wire, 120_000);
    bench_mini_sparse_opt16_tier!(cfg, mini_auto, "mini_sparse_opt16_auto", "MiniSparseOpt16 2/16 4B (Auto-Unroll)", sparse_opt16_wire, 300_000);
    bench_mini_sparse_opt16_tier!(cfg, mini_full, "mini_sparse_opt16_full", "MiniSparseOpt16 2/16 4B (Full-Unroll)", sparse_opt16_wire, 300_000);

    // 5. Multi-Message RRC L1i Pressure Mix
    bench_rrc_mix_tier!(cfg, lte_table, nr_table, mini_table, "rrc_mix_table", "RRC Mix LTE/NR/Mini (Pure Table)", batch_samples, 30_000);
    bench_rrc_mix_tier!(cfg, lte_auto, nr_auto, mini_auto, "rrc_mix_auto", "RRC Mix LTE/NR/Mini (Auto-Unroll)", batch_samples, 60_000);
    bench_rrc_mix_tier!(cfg, lte_full, nr_full, mini_full, "rrc_mix_full", "RRC Mix LTE/NR/Mini (Full-Unroll)", batch_samples, 60_000);

    // 6. Direct `vasn-simd` operator microkernels
    bench_simd_microkernels(&mut cfg);

    if cfg.json_mode {
        cfg.emit_json();
    }
}
