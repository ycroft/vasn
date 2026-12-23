//! Standalone zero-dependency microbenchmark driver for the 11 `vasn-simd` domain operators.
//!
//! Linked and executed by `benches/evolve.py` under both:
//! - Default `x86_64` (`SWAR`)
//! - `-C target-feature=+avx2,+bmi2` (`AVX2+BMI2`)
//!
//! Kept in an isolated binary (`bench_simd_{swar,avx2}`) separate from protocol codecs so
//! protocol codegen changes cannot perturb microkernel alignment or uop-cache layout.
//!
//! CLI options:
//! - `--json`                 Emit pure machine-parseable JSON to stdout.
//! - `--only <k1,k2,...>`     Run only benchmarks matching exact keys (comma-separated, repeatable).
//! - `--filter <substr>`      Run only benchmarks whose key contains `<substr>`.

use std::env;
#[cfg(target_os = "linux")]
use std::fs;
use std::hint::black_box;
use std::time::Instant;

/// Default number of timed rounds per benchmark (`median_ns` = `p50`, plus `p5`/`p25`/`p75`/`p95`).
const ROUNDS: usize = 11;

/// IQR noise threshold (`(p75 - p25) / median * 100 > 5.0` flags the benchmark as noisy).
const NOISY_IQR_PCT: f64 = 5.0;

#[derive(Clone)]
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
    preempted_rounds: usize,
    samples_ns: Vec<f64>,
}

impl TimingStats {
    fn from_samples(samples_ns: Vec<f64>, wire_bytes: f64, preempted_rounds: usize) -> Self {
        let mut sorted = samples_ns.clone();
        sorted.sort_by(|a, b| a.total_cmp(b));
        let n = sorted.len();
        let min_ns = sorted[0];
        let max_ns = sorted[n - 1];
        let median_ns = sorted[n / 2];
        let p5_ns = percentile_sorted(&sorted, 0.05);
        let p25_ns = percentile_sorted(&sorted, 0.25);
        let p75_ns = percentile_sorted(&sorted, 0.75);
        let p95_ns = percentile_sorted(&sorted, 0.95);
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
            preempted_rounds,
            samples_ns,
        }
    }
}

fn percentile_sorted(sorted: &[f64], p: f64) -> f64 {
    let pos = p * ((sorted.len() - 1) as f64);
    let lo = pos.floor() as usize;
    let hi = pos.ceil() as usize;
    if lo == hi {
        sorted[lo]
    } else {
        let frac = pos - (lo as f64);
        sorted[lo] * (1.0 - frac) + sorted[hi] * frac
    }
}

#[cfg(target_os = "linux")]
fn read_preempt_counters() -> (u64, u64) {
    let mut nonvol_cs = 0u64;
    let mut single_cpu: Option<usize> = None;
    if let Ok(status) = fs::read_to_string("/proc/self/status") {
        for line in status.lines() {
            if let Some(rest) = line.strip_prefix("nonvoluntary_ctxt_switches:") {
                if let Ok(v) = rest.trim().parse::<u64>() {
                    nonvol_cs = v;
                }
            } else if let Some(rest) = line.strip_prefix("Cpus_allowed_list:") {
                if let Ok(cpu) = rest.trim().parse::<usize>() {
                    single_cpu = Some(cpu);
                }
            }
        }
    }

    let mut steal_ticks = 0u64;
    if let Ok(stat) = fs::read_to_string("/proc/stat") {
        let want_prefix = single_cpu.map(|c| format!("cpu{c} "));
        let mut fallback = 0u64;
        let mut matched = false;
        for line in stat.lines() {
            if let Some(ref pfx) = want_prefix {
                if line.starts_with(pfx.as_str()) {
                    if let Some(tok) = line.split_whitespace().nth(8) {
                        steal_ticks = tok.parse::<u64>().unwrap_or(0);
                        matched = true;
                        break;
                    }
                }
            }
            if line.starts_with("cpu ") {
                if let Some(tok) = line.split_whitespace().nth(8) {
                    fallback = tok.parse::<u64>().unwrap_or(0);
                    if want_prefix.is_none() {
                        steal_ticks = fallback;
                        matched = true;
                        break;
                    }
                }
            }
        }
        if !matched {
            steal_ticks = fallback;
        }
    }
    (nonvol_cs, steal_ticks)
}

#[cfg(not(target_os = "linux"))]
fn read_preempt_counters() -> (u64, u64) {
    (0, 0)
}

const TARGET_ROUND_NS: f64 = 25_000_000.0;

fn measure_ops<F: FnMut()>(
    rounds: usize,
    ops_per_iter: usize,
    wire_bytes: f64,
    mut body: F,
) -> TimingStats {
    let rounds = rounds.max(1);
    // Calibrate iteration count to hit ~25 ms/round regardless of kernel latency
    let mut probe_iters: usize = 1_024;
    let mut probe_ns = 0.0f64;
    while probe_iters <= 4_194_304 {
        let t0 = Instant::now();
        for _ in 0..probe_iters {
            body();
        }
        probe_ns = t0.elapsed().as_nanos() as f64;
        if probe_ns >= 2_000_000.0 {
            break;
        }
        probe_iters *= 4;
    }
    let ns_per_iter = (probe_ns / (probe_iters as f64)).max(0.5);
    let round_iters = ((TARGET_ROUND_NS / ns_per_iter).round() as usize).clamp(1_000, 50_000_000);
    let warmup_iters = (round_iters / 5).max(500);

    for _ in 0..warmup_iters {
        body();
    }
    let denom = (round_iters * ops_per_iter) as f64;
    let max_discards = rounds.saturating_mul(2);
    let mut samples = Vec::with_capacity(rounds);
    let mut preempted_rounds = 0usize;
    while samples.len() < rounds {
        let (nv0, st0) = read_preempt_counters();
        let start = Instant::now();
        for _ in 0..round_iters {
            body();
        }
        let elapsed_ns = start.elapsed().as_nanos() as f64;
        let (nv1, st1) = read_preempt_counters();
        if (nv1 > nv0 || st1 > st0) && preempted_rounds < max_discards {
            preempted_rounds += 1;
            continue;
        }
        samples.push(elapsed_ns / denom);
    }
    TimingStats::from_samples(samples, wire_bytes, preempted_rounds)
}

fn measure<F: FnMut()>(rounds: usize, wire_bytes: usize, body: F) -> TimingStats {
    measure_ops(rounds, 1, wire_bytes as f64, body)
}

struct BenchEntry {
    key: String,
    label: String,
    wire_bytes: f64,
    dec_op: &'static str,
    enc_op: Option<&'static str>,
    dec: TimingStats,
    enc: Option<TimingStats>,
}

struct RunConfig {
    json_mode: bool,
    rounds: usize,
    only_keys: Vec<String>,
    filter_substr: Option<String>,
    entries: Vec<BenchEntry>,
    printed_hdr: bool,
}

impl RunConfig {
    fn from_args() -> Self {
        let mut json_mode = false;
        let mut rounds = ROUNDS;
        let mut only_keys = Vec::new();
        let mut filter_substr = None;
        let mut args = env::args().skip(1);
        while let Some(arg) = args.next() {
            match arg.as_str() {
                "--json" => json_mode = true,
                "--rounds" => {
                    let v = args.next().expect("--rounds requires a positive integer");
                    rounds = v.parse::<usize>().expect("invalid --rounds").max(1);
                }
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
                "--filter" => filter_substr = args.next(),
                "-h" | "--help" => {
                    eprintln!("Usage: bench_simd [--json] [--rounds <N>] [--only k1,k2] [--filter substr]");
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
            rounds,
            only_keys,
            filter_substr,
            entries: Vec::new(),
            printed_hdr: false,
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
            if !self.printed_hdr {
                println!(
                    "=== Direct `vasn-simd` Kernel Microbenchmarks (backend={}, rounds={}) ===",
                    vasn_simd::active_backend(),
                    self.rounds
                );
                println!(
                    "{:<34} {:>6} | {:>9} {:>7} {:>7} {:>6} | {:>9} {:>7} {:>7} {:>6}",
                    "Benchmark", "Bytes", "Dec ns", "Dec Mpps", "Dec Gbps", "IQR%",
                    "Enc ns", "Enc Mpps", "Enc Gbps", "IQR%"
                );
                println!("{}", "-".repeat(114));
                self.printed_hdr = true;
            }
            let df = if entry.dec.noisy { "*" } else { " " };
            match entry.enc {
                Some(ref enc) => {
                    let ef = if enc.noisy { "*" } else { " " };
                    println!(
                        "{:<34} {:>6.0} | {:>9.2} {:>7.2} {:>7.2} {:>5.1}{} | {:>9.2} {:>7.2} {:>7.2} {:>5.1}{}",
                        entry.key, entry.wire_bytes,
                        entry.dec.median_ns, entry.dec.mpps, entry.dec.gbps, entry.dec.iqr_pct, df,
                        enc.median_ns, enc.mpps, enc.gbps, enc.iqr_pct, ef,
                    );
                }
                None => {
                    println!(
                        "{:<34} {:>6.0} | {:>9.2} {:>7.2} {:>7.2} {:>5.1}{} | {:>9} {:>7} {:>7} {:>6}",
                        entry.key, entry.wire_bytes,
                        entry.dec.median_ns, entry.dec.mpps, entry.dec.gbps, entry.dec.iqr_pct, df,
                        "-", "-", "-", "-",
                    );
                }
            }
        }
        self.entries.push(entry);
    }

    fn emit_json(&self) {
        let mut out = String::with_capacity(self.entries.len() * 640 + 256);
        out.push_str("{\n");
        out.push_str(&format!(
            "  \"backend\": \"{}\",\n",
            json_escape(vasn_simd::active_backend())
        ));
        out.push_str(&format!("  \"rounds\": {},\n", self.rounds));
        out.push_str(&format!("  \"noisy_iqr_threshold_pct\": {:.1},\n", NOISY_IQR_PCT));
        out.push_str("  \"benchmarks\": {\n");
        for (idx, e) in self.entries.iter().enumerate() {
            out.push_str(&format!("    \"{}\": {{\n", json_escape(&e.key)));
            out.push_str(&format!("      \"label\": \"{}\",\n", json_escape(&e.label)));
            out.push_str("      \"category\": \"simd\",\n");
            out.push_str(&format!("      \"wire_bytes\": {:.2},\n", e.wire_bytes));
            out.push_str(&format!("      \"dec_op\": \"{}\",\n", e.dec_op));
            match e.enc_op {
                Some(op) => out.push_str(&format!("      \"enc_op\": \"{}\",\n", op)),
                None => out.push_str("      \"enc_op\": null,\n"),
            }
            out.push_str("      \"dec\": ");
            push_stats_json(&mut out, &e.dec);
            out.push_str(",\n      \"enc\": ");
            match e.enc {
                Some(ref st) => push_stats_json(&mut out, st),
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

fn push_stats_json(out: &mut String, s: &TimingStats) {
    out.push_str(&format!(
        "{{\"median_ns\": {:.4}, \"min_ns\": {:.4}, \"max_ns\": {:.4}, \"p5_ns\": {:.4}, \"p95_ns\": {:.4}, \"iqr_pct\": {:.4}, \"mpps\": {:.4}, \"gbps\": {:.4}, \"noisy\": {}, \"preempted_rounds\": {}, \"samples_ns\": [",
        s.median_ns, s.min_ns, s.max_ns, s.p5_ns, s.p95_ns, s.iqr_pct, s.mpps, s.gbps,
        if s.noisy { "true" } else { "false" },
        s.preempted_rounds
    ));
    for (i, sample) in s.samples_ns.iter().enumerate() {
        if i > 0 {
            out.push_str(", ");
        }
        out.push_str(&format!("{:.4}", sample));
    }
    out.push_str("]}");
}

/// 64-byte (cache-line) aligned wrapper so stack/static SIMD benchmark buffers never drift
/// across 64B cache-line boundaries when `argv` length changes under `setarch -R` (ASLR off).
#[repr(C, align(64))]
struct Aligned64<T>(T);

fn bench_batch_int(
    cfg: &mut RunConfig,
    key: &str,
    label: &str,
    samples: &[u16; 32],
    k: u32,
    start_bit: usize,
    wire_bytes: usize,
) {
    if !cfg.should_run(key) {
        return;
    }
    let mut packed = Aligned64([0u8; 64]);
    vasn_simd::ops::batch_int::pack_kbit_u16(samples, k, &mut packed.0, start_bit).unwrap();
    let mut out = Aligned64([0u16; 32]);
    vasn_simd::ops::batch_int::unpack_kbit_u16(&packed.0, start_bit, k, &mut out.0).unwrap();
    assert_eq!(&out.0, samples, "batch_int round-trip mismatch for {key}");

    let rounds = cfg.rounds;
    let dec = measure(rounds, wire_bytes, || {
        vasn_simd::ops::batch_int::unpack_kbit_u16(
            black_box(&packed.0),
            start_bit,
            k,
            black_box(&mut out.0),
        )
        .unwrap();
        black_box(out.0[31]);
    });
    let enc = measure(rounds, wire_bytes, || {
        vasn_simd::ops::batch_int::pack_kbit_u16(
            black_box(samples),
            k,
            black_box(&mut packed.0),
            start_bit,
        )
        .unwrap();
        black_box(packed.0[wire_bytes - 1]);
    });

    cfg.record(BenchEntry {
        key: key.to_owned(),
        label: label.to_owned(),
        wire_bytes: wire_bytes as f64,
        dec_op: "unpack",
        enc_op: Some("pack"),
        dec,
        enc: Some(enc),
    });
}

fn main() {
    let mut cfg = RunConfig::from_args();

    let samples_8b = Aligned64(core::array::from_fn(|i| ((i as u16) * 7 + 3) & 0xFF));
    let samples_10b = Aligned64(core::array::from_fn(|i| ((i as u16) * 33) & 0x3FF));
    let samples_12b = Aligned64(core::array::from_fn(|i| ((i as u16) * 131) & 0xFFF));
    let samples_16b = Aligned64(core::array::from_fn(|i| ((i as u16) * 2029) ^ 0xA55A));

    // 1. Batch k-bit integer pack/unpack across aligned (off=0) & unaligned (off=5) offsets
    bench_batch_int(&mut cfg, "simd_batch_int_32x8b_off0", "simd batch_int 32x8b (off=0)", &samples_8b.0, 8, 0, 32);
    bench_batch_int(&mut cfg, "simd_batch_int_32x8b_off5", "simd batch_int 32x8b (off=5)", &samples_8b.0, 8, 5, 33);
    bench_batch_int(&mut cfg, "simd_batch_int_32x10b_off0", "simd batch_int 32x10b (off=0)", &samples_10b.0, 10, 0, 40);
    bench_batch_int(&mut cfg, "simd_batch_int_32x10b_off5", "simd batch_int 32x10b (off=5)", &samples_10b.0, 10, 5, 41);
    bench_batch_int(&mut cfg, "simd_batch_int_32x12b_off0", "simd batch_int 32x12b (off=0)", &samples_12b.0, 12, 0, 48);
    bench_batch_int(&mut cfg, "simd_batch_int_32x12b_off5", "simd batch_int 32x12b (off=5)", &samples_12b.0, 12, 5, 49);
    bench_batch_int(&mut cfg, "simd_batch_int_32x16b_off0", "simd batch_int 32x16b (off=0)", &samples_16b.0, 16, 0, 64);

    // 2. 32-key sparse SimdSoaU16 IOC lookup (6 hits across low/mid/high lanes + 2 misses)
    if cfg.should_run("simd_ioc_u16_32keys") {
        static KEYS: Aligned64<[u16; 32]> = Aligned64([
            0, 2, 8, 9, 16, 20, 24, 26, 33, 40, 43, 52, 59, 60, 61, 64, 66, 67, 75, 80, 96, 100,
            107, 109, 114, 127, 134, 137, 145, 160, 175, 200,
        ]);
        const PROBES: [u16; 8] = [0, 59, 60, 64, 137, 200, 42, 999];
        for &p in &PROBES {
            assert_eq!(
                vasn_simd::ops::ioc_u16::find_u16_sorted(&KEYS.0, p),
                vasn_simd::ops::ioc_u16::swar::find_u16_sorted(&KEYS.0, p),
                "ioc_u16 mismatch for needle={p}"
            );
        }
        let dec = measure_ops(cfg.rounds, PROBES.len(), 64.0, || {
            let mut acc = 0usize;
            for &needle in &PROBES {
                if let Some(idx) =
                    vasn_simd::ops::ioc_u16::find_u16_sorted(black_box(&KEYS.0), black_box(needle))
                {
                    acc = acc.wrapping_add(idx);
                }
            }
            black_box(acc);
        });
        cfg.record(BenchEntry {
            key: "simd_ioc_u16_32keys".to_owned(),
            label: "simd ioc_u16 32-key lookup".to_owned(),
            wire_bytes: 64.0,
            dec_op: "find_u16_sorted",
            enc_op: None,
            dec,
            enc: None,
        });
    }

    // 3. Unaligned 64-byte (512-bit) bit copy: src_off=3 -> dst_off=5
    if cfg.should_run("simd_bit_copy_64b_unaligned") {
        let src: Aligned64<[u8; 72]> =
            Aligned64(core::array::from_fn(|i| ((i as u8).wrapping_mul(37)) ^ 0x5A));
        let mut dst = Aligned64([0xAAu8; 72]);
        let mut ref_dst = [0xAAu8; 72];
        vasn_simd::ops::bit_copy::copy_bits_unaligned(&src.0, 3, &mut dst.0, 5, 512);
        vasn_simd::ops::bit_copy::swar::copy_bits_unaligned(&src.0, 3, &mut ref_dst, 5, 512);
        assert_eq!(dst.0, ref_dst, "bit_copy mismatch vs SWAR oracle");

        let dec = measure(cfg.rounds, 64, || {
            vasn_simd::ops::bit_copy::copy_bits_unaligned(
                black_box(&src.0),
                3,
                black_box(&mut dst.0),
                5,
                512,
            );
            black_box(dst.0[64]);
        });
        cfg.record(BenchEntry {
            key: "simd_bit_copy_64b_unaligned".to_owned(),
            label: "simd bit_copy 64B (3->5)".to_owned(),
            wire_bytes: 64.0,
            dec_op: "copy_bits_unaligned",
            enc_op: None,
            dec,
            enc: None,
        });
    }

    // 4. Restricted character string validation: 64-byte PrintableString (`eNBname`)
    if cfg.should_run("simd_char_str_printable_64b") {
        static ENB_NAME_64B: Aligned64<[u8; 64]> =
            Aligned64(*b"vasn-5g-metro-core-ran-enb-site-west-042-sector-alpha-band-n78-1");
        assert!(vasn_simd::ops::char_str::validate_printable(&ENB_NAME_64B.0));
        let mut bad = ENB_NAME_64B.0;
        bad[63] = b'@';
        assert!(!vasn_simd::ops::char_str::validate_printable(&bad));

        let dec = measure(cfg.rounds, 64, || {
            let ok = vasn_simd::ops::char_str::validate_printable(black_box(&ENB_NAME_64B.0));
            black_box(ok);
        });
        cfg.record(BenchEntry {
            key: "simd_char_str_printable_64b".to_owned(),
            label: "simd char_str printable 64B".to_owned(),
            wire_bytes: 64.0,
            dec_op: "validate_printable",
            enc_op: None,
            dec,
            enc: None,
        });
    }

    // 5. Preamble 64-byte (512-bit) bitmap popcount & set-bit index scan
    if cfg.should_run("simd_preamble_64b") {
        let bitmap: Aligned64<[u8; 64]> = Aligned64(core::array::from_fn(|i| match i & 3 {
            0 => 0xA5,
            1 => 0x24,
            2 => 0x81,
            _ => 0x12,
        }));
        let expected_cnt = vasn_simd::ops::preamble::swar::popcount_bitmap(&bitmap.0, 512);
        assert_eq!(
            vasn_simd::ops::preamble::popcount_bitmap(&bitmap.0, 512),
            expected_cnt
        );
        let mut indices = Aligned64([0u16; 512]);
        let mut ref_indices = [0u16; 512];
        let got_n = vasn_simd::ops::preamble::extract_set_indices(&bitmap.0, 512, &mut indices.0);
        let ref_n =
            vasn_simd::ops::preamble::swar::extract_set_indices(&bitmap.0, 512, &mut ref_indices);
        assert_eq!(got_n, ref_n);
        assert_eq!(&indices.0[..got_n], &ref_indices[..ref_n]);

        let dec = measure(cfg.rounds, 64, || {
            let c = vasn_simd::ops::preamble::popcount_bitmap(black_box(&bitmap.0), 512);
            black_box(c);
        });
        let enc = measure(cfg.rounds, 64, || {
            let n = vasn_simd::ops::preamble::extract_set_indices(
                black_box(&bitmap.0),
                512,
                black_box(&mut indices.0),
            );
            black_box(n);
            black_box(indices.0[0]);
        });
        cfg.record(BenchEntry {
            key: "simd_preamble_64b".to_owned(),
            label: "simd preamble 64B (pop/scan)".to_owned(),
            wire_bytes: 64.0,
            dec_op: "popcount_bitmap",
            enc_op: Some("extract_set_indices"),
            dec,
            enc: Some(enc),
        });
    }

    if cfg.json_mode {
        cfg.emit_json();
    }
}
