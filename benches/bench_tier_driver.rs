//! Per-tier zero-dependency LTE live-traffic benchmark driver (`benches/bench_tier_driver.rs`).
//!
//! Compiled once per `(tier, isa)` against three matching-tier generated crates:
//! `--extern lte_rrc=liblte_rrc_<tier>.rlib --extern s1ap=libs1ap_<tier>.rlib --extern x2ap=libx2ap_<tier>.rlib`
//! producing isolated binaries `bench_{table,auto}_{swar,avx2}` with zero cross-tier
//! `mod 32` uop-cache alignment interference.
//!
//! Zero-contamination guarantee:
//! - File loading (`corpus.tsv` / `schedules.tsv`), 16 MiB reusable decode arena, 4x64 KiB
//!   encode scratch buffers, 256 MiB persistent pre-decoded struct arena, and pre-flattened
//!   schedule slices are ALL initialized strictly BEFORE timing.
//! - Inside timed encode loops: ZERO `.clone()` calls, ZERO full-struct copies, ZERO `Clone`
//!   impls linked into benchmark binaries (nested container slices are patched in place via
//!   16-byte scoped fat-pointer writes and restored immediately on scope exit).
//! - Each replay benchmark and each drilldown message starts with a fresh `OpenTypeLenPredictor`
//!   trained strictly by its own warmup iterations.
//! - Inside timed decode loops: `m.wire()` passes the exact wire length `&[u8]` (matching
//!   production APIs); arena reset between packets is O(1) (`offset = 0`, zero memset).
//!
//! Container semantics (Real eNodeB full-depth mode):
//! - S1AP `InitialContextSetupRequest` / `UECapabilityInfoIndication` -> `UERadioAccessCapabilityInformation`
//!   -> `UECapabilityInformation` -> `UE-EUTRA-Capability` (`rat-Type == eutra`)
//! - S1AP `HandoverRequired` / `HandoverRequest` -> `SourceeNB-ToTargeteNB-TransparentContainer`
//!   -> `HandoverPreparationInformation` -> `UE-EUTRA-Capability` (`rat-Type == eutra`)
//! - S1AP `HandoverRequestAcknowledge` / `HandoverCommand` -> `TargeteNB-ToSourceeNB-TransparentContainer`
//!   -> `HandoverCommand` -> `DL-DCCH-Message`
//! - X2AP `HandoverRequest` -> `HandoverPreparationInformation` -> `UE-EUTRA-Capability`
//! - X2AP `HandoverRequestAcknowledge` -> `HandoverCommand` -> `DL-DCCH-Message`
//! - LTE-RRC `UL-DCCH-Message` (`UECapabilityInformation`) / `HandoverPreparationInformation`
//!   -> `UE-EUTRA-Capability` (`rat-Type == eutra`)
//! - EN-DC `eutra-nr` / `nr` nested containers remain opaque `&[u8]` octets.

#![recursion_limit = "512"]

use std::env;
use std::fs;
use std::hint::black_box;
use std::marker::PhantomData;
use std::path::PathBuf;
use std::time::Instant;

use vasn_codec_aper::{AsnOpt, BumpArena, OpenTypeLenPredictor};

/// Number of timed rounds for canonical replay benchmarks (`median_ns` = `p50`).
const ROUNDS: usize = 11;

/// Number of timed rounds for `--drilldown` per-message profiling.
const DRILLDOWN_ROUNDS: usize = 7;

/// IQR noise threshold (`(p75 - p25) / median * 100 > 5.0` flags the benchmark as noisy).
const NOISY_IQR_PCT: f64 = 5.0;

/// Target wall-clock time per timed round for adaptive cycle calibration (60 ms for replays).
const TARGET_REPLAY_ROUND_NS: f64 = 60_000_000.0;

/// Minimum full cycles per timed round for replays (prevents single-cycle scheduler spikes on ~100 ms scenes).
const MIN_REPLAY_CYCLES: usize = 2;

/// Target wall-clock time per timed round in `--drilldown` mode (8 ms per message).
const TARGET_DRILLDOWN_ROUND_NS: f64 = 8_000_000.0;

/// Reusable per-message decode arena slab (16 MiB — generously accommodates 22 KB Apple EN-DC).
const DECODE_ARENA_BYTES: usize = 16 * 1024 * 1024;

/// Persistent arena holding pre-decoded structs for all active corpus messages (256 MiB virtual).
const PREP_ARENA_BYTES: usize = 256 * 1024 * 1024;

/// Scratch encode buffer capacity per nesting level (64 KiB — handles >=16 KiB X.691 fragmentation).
const ENCODE_BUF_BYTES: usize = 65_536;

// ============================================================================
// 1. CLI & Statistics
// ============================================================================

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
        let mpps = if median_ns > 0.0 { 1_000.0 / median_ns } else { 0.0 };
        let gbps = if median_ns > 0.0 { (wire_bytes * 8.0) / median_ns } else { 0.0 };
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

/// Reads Linux guest preemption (`nonvoluntary_ctxt_switches`) and KVM host `steal` ticks
/// strictly outside timed loops so preempted rounds can be discarded and re-measured.
/// If this process is pinned to a single CPU (`Cpus_allowed_list: N`), reads that CPU's
/// exact `cpuN` steal counter from `/proc/stat`; otherwise falls back to aggregate `cpu`.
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

/// Calibrates `round_cycles` strictly outside timing, warms up caches + `OpenTypeLenPredictor`,
/// then runs `rounds` timed rounds (discarding and retrying OS-preempted / KVM-steal rounds up
/// to `rounds * 2` retries) and returns exact per-operation statistics.
fn measure_adaptive<F: FnMut()>(
    rounds: usize,
    target_round_ns: f64,
    min_cycles: usize,
    max_cycles: usize,
    ops_per_cycle: usize,
    wire_bytes_per_op: f64,
    mut body: F,
) -> TimingStats {
    let rounds = rounds.max(1);
    // 1 priming call to train predictors & estimate single-cycle duration
    let t0 = Instant::now();
    body();
    let one_ns = (t0.elapsed().as_nanos() as f64).max(100.0);

    let round_cycles = ((target_round_ns / one_ns).round() as usize).clamp(min_cycles, max_cycles);
    let warmup_cycles = (round_cycles / 5).max(2).min(max_cycles);

    for _ in 0..warmup_cycles {
        body();
    }

    let denom = (round_cycles * ops_per_cycle) as f64;
    let max_discards = rounds.saturating_mul(2);
    let mut samples = Vec::with_capacity(rounds);
    let mut preempted_rounds = 0usize;

    while samples.len() < rounds {
        let (nv0, st0) = read_preempt_counters();
        let start = Instant::now();
        for _ in 0..round_cycles {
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

    TimingStats::from_samples(samples, wire_bytes_per_op, preempted_rounds)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ProfileOp {
    Dec,
    Enc,
    Both,
}

struct CliArgs {
    traffic_dir: PathBuf,
    tier: String,
    json_mode: bool,
    only_keys: Vec<String>,
    filter_substr: Option<String>,
    rounds: Option<usize>,
    drilldown: bool,
    scene_filter: Option<String>,
    outer_only: bool,
    only_msg: Option<String>,
    profile_iters: usize,
    profile_op: ProfileOp,
}

impl CliArgs {
    fn parse() -> Self {
        let mut traffic_dir: Option<PathBuf> = None;
        let mut tier = "auto".to_owned();
        let mut json_mode = false;
        let mut only_keys = Vec::new();
        let mut filter_substr = None;
        let mut rounds = None;
        let mut drilldown = false;
        let mut scene_filter = None;
        let mut outer_only = false;
        let mut only_msg = None;
        let mut profile_iters = 0usize;
        let mut profile_op = ProfileOp::Dec;

        let mut args = env::args().skip(1);
        while let Some(arg) = args.next() {
            match arg.as_str() {
                "--traffic-dir" => {
                    traffic_dir = args.next().map(PathBuf::from);
                }
                "--tier" => {
                    if let Some(v) = args.next() {
                        tier = v;
                    }
                }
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
                "--filter" => filter_substr = args.next(),
                "--rounds" => {
                    let v = args.next().expect("--rounds requires a positive integer");
                    let n: usize = v.parse().expect("invalid --rounds");
                    rounds = Some(n.max(1));
                }
                "--drilldown" => drilldown = true,
                "--scene" => scene_filter = args.next(),
                "--outer-only" => outer_only = true,
                "--only-msg" => only_msg = args.next(),
                "--profile-iters" => {
                    let v = args.next().expect("--profile-iters requires an integer");
                    profile_iters = v.parse().expect("invalid --profile-iters");
                }
                "--op" => {
                    let v = args.next().expect("--op requires dec|enc|both");
                    profile_op = match v.as_str() {
                        "dec" => ProfileOp::Dec,
                        "enc" => ProfileOp::Enc,
                        "both" => ProfileOp::Both,
                        other => panic!("invalid --op {other:?}, expected dec|enc|both"),
                    };
                }
                "-h" | "--help" => {
                    eprintln!(
                        "Usage: bench_tier --traffic-dir <dir> --tier <table|auto> \
                         [--json] [--rounds <N>] [--only k1,k2] [--filter substr] [--drilldown] [--scene name] [--outer-only] \
                         [--only-msg <key> --profile-iters <N> --op <dec|enc|both>]"
                    );
                    std::process::exit(0);
                }
                other => {
                    eprintln!("Unknown argument: {other}");
                    std::process::exit(1);
                }
            }
        }

        let traffic_dir = traffic_dir.unwrap_or_else(|| {
            eprintln!("Error: --traffic-dir <dir> is required");
            std::process::exit(1);
        });

        Self {
            traffic_dir,
            tier,
            json_mode,
            only_keys,
            filter_substr,
            rounds,
            drilldown,
            scene_filter,
            outer_only,
            only_msg,
            profile_iters,
            profile_op,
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
}

// ============================================================================
// 2. Runtime TSV Corpus & Schedule Loader (Strictly Pre-Timing)
// ============================================================================

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum MsgKind {
    LteBcchBch,
    LteBcchDlSch,
    LtePcch,
    LteUlCcch,
    LteDlCcch,
    LteUlDcch,
    LteDlDcch,
    LteUeEutraCap,
    LteUeCapInfo,
    LteUeRadioAccessCapInfo,
    LteHoPrepInfo,
    LteHoCmd,
    S1apPdu,
    X2apPdu,
    UnsupportedNr,
}

impl MsgKind {
    fn from_proto_root(protocol: &str, root: &str) -> Self {
        match (protocol, root) {
            ("lte-rrc", "BCCH-BCH-Message") => Self::LteBcchBch,
            ("lte-rrc", "BCCH-DL-SCH-Message") => Self::LteBcchDlSch,
            ("lte-rrc", "PCCH-Message") => Self::LtePcch,
            ("lte-rrc", "UL-CCCH-Message") => Self::LteUlCcch,
            ("lte-rrc", "DL-CCCH-Message") => Self::LteDlCcch,
            ("lte-rrc", "UL-DCCH-Message") => Self::LteUlDcch,
            ("lte-rrc", "DL-DCCH-Message") => Self::LteDlDcch,
            ("lte-rrc", "UE-EUTRA-Capability") => Self::LteUeEutraCap,
            ("lte-rrc", "UECapabilityInformation") => Self::LteUeCapInfo,
            ("lte-rrc", "UERadioAccessCapabilityInformation") => Self::LteUeRadioAccessCapInfo,
            ("lte-rrc", "HandoverPreparationInformation") => Self::LteHoPrepInfo,
            ("lte-rrc", "HandoverCommand") => Self::LteHoCmd,
            ("s1ap", "S1AP-PDU") => Self::S1apPdu,
            ("x2ap", "X2AP-PDU") => Self::X2apPdu,
            ("nr-rrc", _) => Self::UnsupportedNr,
            _ => panic!("Unsupported (protocol, root_type): ({protocol}, {root})"),
        }
    }
}

struct CorpusMsg {
    key: String,
    protocol: String,
    root_type: String,
    size_bucket: String,
    ue_profile: String,
    kind: MsgKind,
    wire_bytes: Vec<u8>,
}

impl CorpusMsg {
    #[inline]
    fn wire(&self) -> &[u8] {
        &self.wire_bytes
    }
}

struct TrafficSchedule {
    scene: String,
    iface: String,
    indices: Vec<usize>,
}

fn decode_hex(hex: &str) -> Vec<u8> {
    let bytes = hex.as_bytes();
    assert!(bytes.len() % 2 == 0, "odd hex length");
    let n = bytes.len() / 2;
    let mut out = vec![0u8; n];
    for i in 0..n {
        let hi = hex_nibble(bytes[2 * i]);
        let lo = hex_nibble(bytes[2 * i + 1]);
        out[i] = (hi << 4) | lo;
    }
    out
}

#[inline]
fn hex_nibble(b: u8) -> u8 {
    match b {
        b'0'..=b'9' => b - b'0',
        b'a'..=b'f' => b - b'a' + 10,
        b'A'..=b'F' => b - b'A' + 10,
        _ => panic!("invalid hex byte: {b}"),
    }
}

fn load_corpus_tsv(path: &PathBuf) -> Vec<CorpusMsg> {
    let text = fs::read_to_string(path)
        .unwrap_or_else(|e| panic!("failed to read {}: {e}", path.display()));
    let mut out = Vec::new();
    for (line_no, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let cols: Vec<&str> = line.split('\t').collect();
        assert_eq!(cols.len(), 7, "corpus.tsv line {}: expected 7 cols", line_no + 1);
        let idx: usize = cols[0].parse().expect("corpus idx");
        assert_eq!(idx, out.len(), "corpus.tsv indices must be contiguous starting at 0");
        let key = cols[1].to_owned();
        let protocol = cols[2].to_owned();
        let root_type = cols[3].to_owned();
        let size_bucket = cols[4].to_owned();
        let ue_profile = cols[5].to_owned();
        let kind = MsgKind::from_proto_root(&protocol, &root_type);
        let wire_bytes = decode_hex(cols[6]);
        out.push(CorpusMsg {
            key,
            protocol,
            root_type,
            size_bucket,
            ue_profile,
            kind,
            wire_bytes,
        });
    }
    out
}

/// Fast single-entry corpus loader for `--only-msg` Valgrind profiling mode.
/// Avoids hex-decoding the other 125 corpus messages during process startup.
fn load_single_corpus_msg(path: &PathBuf, target_key: &str) -> CorpusMsg {
    let text = fs::read_to_string(path)
        .unwrap_or_else(|e| panic!("failed to read {}: {e}", path.display()));
    for (line_no, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut cols = line.split('\t');
        let _idx = cols.next().unwrap_or_else(|| panic!("corpus.tsv line {}: missing idx", line_no + 1));
        let key = cols.next().unwrap_or_else(|| panic!("corpus.tsv line {}: missing key", line_no + 1));
        if key != target_key {
            continue;
        }
        let protocol = cols.next().expect("protocol").to_owned();
        let root_type = cols.next().expect("root_type").to_owned();
        let size_bucket = cols.next().expect("size_bucket").to_owned();
        let ue_profile = cols.next().expect("ue_profile").to_owned();
        let hex = cols.next().expect("hex");
        let kind = MsgKind::from_proto_root(&protocol, &root_type);
        let wire_bytes = decode_hex(hex);
        return CorpusMsg {
            key: key.to_owned(),
            protocol,
            root_type,
            size_bucket,
            ue_profile,
            kind,
            wire_bytes,
        };
    }
    panic!("--only-msg {target_key:?} not found in {}", path.display());
}

fn load_schedules_tsv(path: &PathBuf) -> Vec<TrafficSchedule> {
    let text = fs::read_to_string(path)
        .unwrap_or_else(|e| panic!("failed to read {}: {e}", path.display()));
    let mut out = Vec::new();
    for (line_no, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let cols: Vec<&str> = line.split('\t').collect();
        assert_eq!(cols.len(), 4, "schedules.tsv line {}: expected 4 cols", line_no + 1);
        let scene = cols[0].to_owned();
        let iface = cols[1].to_owned();
        let indices: Vec<usize> = cols[3]
            .split(',')
            .filter(|s| !s.is_empty())
            .map(|s| s.parse::<usize>().expect("schedule index"))
            .collect();
        assert!(!indices.is_empty(), "empty schedule for {scene}/{iface}");
        out.push(TrafficSchedule { scene, iface, indices });
    }
    out
}

fn short_scene_name(scene: &str) -> &str {
    scene.strip_prefix("lte_").unwrap_or(scene)
}

fn short_iface_name(iface: &str) -> &str {
    match iface {
        "lte-rrc" => "lte_rrc",
        "all_interfaces" => "all",
        other => other,
    }
}

// ============================================================================
// 3. Zero-Clone In-Place Scoped Slice Patching & Pre-Timing Ownership Helpers
// ============================================================================

/// Bitwise-copies a zero-Drop generated struct ONCE strictly outside timed loops so that
/// boxed immutable `&'a T` variants inside flattened APER PDUs (`S1apPdu`/`X2apPdu`) can be
/// owned mutably for zero-clone in-place field patching without linking any `Clone` impls.
#[inline]
fn box_no_drop_once<T>(src: &T) -> Box<T> {
    const {
        assert!(!core::mem::needs_drop::<T>(), "generated codec types must be zero-Drop");
    }
    // SAFETY: `T` is verified `!needs_drop::<T>()` at compile time, contains only POD scalars,
    // `AsnOpt<...>` values, and arena-borrowed slices/refs valid for `'a`, and `src` is a valid,
    // properly aligned reference. Performing a single bitwise read produces an independent value
    // without invoking or instantiating `<T as Clone>::clone`.
    let val = unsafe { core::ptr::read(src as *const T) };
    Box::new(val)
}

/// Temporarily patches a `&'a [T]` field with a shorter-lived `&'s [T]` slice for the duration
/// of a single `encode_pdu` call, restoring the original `&'a [T]` unconditionally on drop.
struct ScopedSlicePatch<'a, 's, T> {
    slot: *mut &'a [T],
    orig: &'a [T],
    _pin_src: PhantomData<&'s [T]>,
}

impl<'a, 's, T> ScopedSlicePatch<'a, 's, T> {
    #[inline]
    fn new(slot: &mut &'a [T], temp: &'s [T]) -> Self {
        let orig = *slot;
        // SAFETY: `slot` is exclusively borrowed and restored in `Drop` before `'s` ends
        // (guaranteed by `_pin_src: PhantomData<&'s [T]>`). Callers only read `*slot` during the
        // guard's lifetime while `temp` remains live and immutable.
        let temp_ext: &'a [T] = unsafe { core::slice::from_raw_parts(temp.as_ptr(), temp.len()) };
        *slot = temp_ext;
        Self {
            slot: slot as *mut &'a [T],
            orig,
            _pin_src: PhantomData,
        }
    }
}

impl<'a, 's, T> Drop for ScopedSlicePatch<'a, 's, T> {
    #[inline]
    fn drop(&mut self) {
        // SAFETY: `self.slot` came from a valid `&mut &'a [T]` and is unaliased when the guard drops.
        unsafe {
            *self.slot = self.orig;
        }
    }
}

/// Same scoped patch for `AsnOpt<&'a [u8]>` fields (e.g. `InitialContextSetupRequest::ue_radio_capability`).
struct ScopedOptBytesPatch<'a, 's> {
    slot: *mut AsnOpt<&'a [u8]>,
    orig: AsnOpt<&'a [u8]>,
    _pin_src: PhantomData<&'s [u8]>,
}

impl<'a, 's> ScopedOptBytesPatch<'a, 's> {
    #[inline]
    fn new(slot: &mut AsnOpt<&'a [u8]>, temp: &'s [u8]) -> Self {
        let orig = *slot;
        // SAFETY: `slot` is exclusively borrowed and restored in `Drop` before `'s` ends.
        let temp_ext: &'a [u8] = unsafe { core::slice::from_raw_parts(temp.as_ptr(), temp.len()) };
        *slot = AsnOpt::some(temp_ext);
        Self {
            slot: slot as *mut AsnOpt<&'a [u8]>,
            orig,
            _pin_src: PhantomData,
        }
    }
}

impl<'a, 's> Drop for ScopedOptBytesPatch<'a, 's> {
    #[inline]
    fn drop(&mut self) {
        // SAFETY: `self.slot` came from a valid `&mut AsnOpt<&'a [u8]>` and is unaliased on drop.
        unsafe {
            *self.slot = self.orig;
        }
    }
}

/// Pre-allocated mutable copy of `UE-CapabilityRAT-ContainerList` (1..8 entries, built once outside timing).
struct RatListPatchBuf<'a> {
    items: Vec<lte_rrc::UeCapabilityRatContainer<'a>>,
    eutra_idx: usize,
}

impl<'a> RatListPatchBuf<'a> {
    fn from_slice(orig: &[lte_rrc::UeCapabilityRatContainer<'a>]) -> Option<Self> {
        let eutra_idx = orig.iter().position(|c| c.rat_type == lte_rrc::RatType::Eutra)?;
        let mut items = Vec::with_capacity(orig.len());
        for c in orig {
            items.push(lte_rrc::UeCapabilityRatContainer {
                rat_type: c.rat_type,
                ue_capability_rat_container: c.ue_capability_rat_container,
            });
        }
        Some(Self { items, eutra_idx })
    }
}

// ============================================================================
// 4. Full-Depth Real-eNodeB Recursive Decode & Zero-Clone Bottom-Up Encode
// ============================================================================

struct EncodeScratch {
    buf_l3: Vec<u8>,
    buf_l2: Vec<u8>,
    buf_l1: Vec<u8>,
    buf_outer: Vec<u8>,
}

impl EncodeScratch {
    fn new() -> Self {
        Self {
            buf_l3: vec![0u8; ENCODE_BUF_BYTES],
            buf_l2: vec![0u8; ENCODE_BUF_BYTES],
            buf_l1: vec![0u8; ENCODE_BUF_BYTES],
            buf_outer: vec![0u8; ENCODE_BUF_BYTES],
        }
    }
}

/// Decoded inner LTE-RRC container chain stored alongside its outer PDU (zero heap alloc during decode).
enum DecodedInner<'a> {
    None,
    EutraCap(&'a mut lte_rrc::UeEutraCapability<'a>),
    S1UeRadioCap {
        radio_cap: &'a mut lte_rrc::UeRadioAccessCapabilityInformation<'a>,
        cap_info: &'a mut lte_rrc::UeCapabilityInformation<'a>,
        eutra_cap: Option<&'a mut lte_rrc::UeEutraCapability<'a>>,
    },
    S1SrcToTgt {
        src_tgt: &'a mut s1ap::SourceeNbToTargeteNbTransparentContainer<'a>,
        ho_prep: &'a mut lte_rrc::HandoverPreparationInformation<'a>,
        eutra_cap: Option<&'a mut lte_rrc::UeEutraCapability<'a>>,
    },
    S1TgtToSrc {
        tgt_src: &'a mut s1ap::TargeteNbToSourceeNbTransparentContainer<'a>,
        ho_cmd: &'a mut lte_rrc::HandoverCommand<'a>,
        dl_dcch: &'a mut lte_rrc::DlDcchMessage<'a>,
    },
    X2HoPrep {
        ho_prep: &'a mut lte_rrc::HandoverPreparationInformation<'a>,
        eutra_cap: Option<&'a mut lte_rrc::UeEutraCapability<'a>>,
    },
    X2HoCmd {
        ho_cmd: &'a mut lte_rrc::HandoverCommand<'a>,
        dl_dcch: &'a mut lte_rrc::DlDcchMessage<'a>,
    },
}

enum OuterPdu<'a> {
    LteBcchBch(&'a mut lte_rrc::BcchBchMessage),
    LteBcchDlSch(&'a mut lte_rrc::BcchDlSchMessage<'a>),
    LtePcch(&'a mut lte_rrc::PcchMessage<'a>),
    LteUlCcch(&'a mut lte_rrc::UlCcchMessage<'a>),
    LteDlCcch(&'a mut lte_rrc::DlCcchMessage<'a>),
    LteUlDcch(&'a mut lte_rrc::UlDcchMessage<'a>),
    LteDlDcch(&'a mut lte_rrc::DlDcchMessage<'a>),
    LteUeEutraCap(&'a mut lte_rrc::UeEutraCapability<'a>),
    LteUeCapInfo(&'a mut lte_rrc::UeCapabilityInformation<'a>),
    LteUeRadioAccessCapInfo(&'a mut lte_rrc::UeRadioAccessCapabilityInformation<'a>),
    LteHoPrepInfo(&'a mut lte_rrc::HandoverPreparationInformation<'a>),
    LteHoCmd(&'a mut lte_rrc::HandoverCommand<'a>),
    S1ap(&'a mut s1ap::S1apPdu<'a>),
    X2ap(&'a mut x2ap::X2apPdu<'a>),
}

struct DecodedMsg<'a> {
    outer: OuterPdu<'a>,
    inner: DecodedInner<'a>,
}

/// Pre-prepared mutable encode handle built strictly outside timing (zero `.clone()` in timed encode).
enum PreparedOuterPatch<'a> {
    None,
    S1InitCtxSetup(Box<s1ap::InitialContextSetupRequest<'a>>),
    S1UeCapInfoInd(Box<s1ap::UeCapabilityInfoIndication<'a>>),
    S1HoRequired(Box<s1ap::HandoverRequired<'a>>),
    S1HoRequest(Box<s1ap::HandoverRequest<'a>>),
    S1HoReqAck(Box<s1ap::HandoverRequestAcknowledge<'a>>),
    S1HoCommand(Box<s1ap::HandoverCommand<'a>>),
    X2HoRequest(Box<x2ap::HandoverRequest<'a>>),
    X2HoReqAck(Box<x2ap::HandoverRequestAcknowledge<'a>>),
}

struct PreparedMsg<'a> {
    decoded: DecodedMsg<'a>,
    rat_buf: Option<RatListPatchBuf<'a>>,
    outer_patch: PreparedOuterPatch<'a>,
}

impl<'a> PreparedMsg<'a> {
    /// Builds pre-timing mutable patch buffers once per corpus message without touching `Clone`.
    fn from_decoded(decoded: DecodedMsg<'a>) -> Self {
        let rat_buf = match (&decoded.outer, &decoded.inner) {
            (OuterPdu::LteUlDcch(pdu), DecodedInner::EutraCap(_)) => {
                if let lte_rrc::UlDcchMessageType::C1(lte_rrc::UlDcchMessageTypeC1::UeCapabilityInformation(info)) =
                    &pdu.message
                {
                    if let lte_rrc::UeCapabilityInformationCriticalExtensions::C1(
                        lte_rrc::UeCapabilityInformationCriticalExtensionsC1::UeCapabilityInformationR8(r8),
                    ) = &info.critical_extensions
                    {
                        RatListPatchBuf::from_slice(r8.ue_capability_rat_container_list)
                    } else {
                        None
                    }
                } else {
                    None
                }
            }
            (OuterPdu::LteHoPrepInfo(ho_prep), DecodedInner::EutraCap(_)) => {
                if let lte_rrc::HandoverPreparationInformationCriticalExtensions::C1(
                    lte_rrc::HandoverPreparationInformationCriticalExtensionsC1::HandoverPreparationInformationR8(r8),
                ) = &ho_prep.critical_extensions
                {
                    RatListPatchBuf::from_slice(r8.ue_radio_access_capability_info)
                } else {
                    None
                }
            }
            (_, DecodedInner::S1UeRadioCap { cap_info, eutra_cap: Some(_), .. }) => {
                if let lte_rrc::UeCapabilityInformationCriticalExtensions::C1(
                    lte_rrc::UeCapabilityInformationCriticalExtensionsC1::UeCapabilityInformationR8(r8),
                ) = &cap_info.critical_extensions
                {
                    RatListPatchBuf::from_slice(r8.ue_capability_rat_container_list)
                } else {
                    None
                }
            }
            (_, DecodedInner::S1SrcToTgt { ho_prep, eutra_cap: Some(_), .. })
            | (_, DecodedInner::X2HoPrep { ho_prep, eutra_cap: Some(_), .. }) => {
                if let lte_rrc::HandoverPreparationInformationCriticalExtensions::C1(
                    lte_rrc::HandoverPreparationInformationCriticalExtensionsC1::HandoverPreparationInformationR8(r8),
                ) = &ho_prep.critical_extensions
                {
                    RatListPatchBuf::from_slice(r8.ue_radio_access_capability_info)
                } else {
                    None
                }
            }
            _ => None,
        };

        let outer_patch = match (&decoded.outer, &decoded.inner) {
            (OuterPdu::S1ap(pdu), DecodedInner::S1UeRadioCap { .. }) => match &**pdu {
                s1ap::S1apPdu::InitiatingMessage(s1ap::InitiatingMessage::InitialContextSetupRequest(req)) => {
                    PreparedOuterPatch::S1InitCtxSetup(box_no_drop_once(*req))
                }
                s1ap::S1apPdu::InitiatingMessage(s1ap::InitiatingMessage::UeCapabilityInfoIndication(ind)) => {
                    PreparedOuterPatch::S1UeCapInfoInd(box_no_drop_once(*ind))
                }
                _ => PreparedOuterPatch::None,
            },
            (OuterPdu::S1ap(pdu), DecodedInner::S1SrcToTgt { .. }) => match &**pdu {
                s1ap::S1apPdu::InitiatingMessage(s1ap::InitiatingMessage::HandoverRequired(req)) => {
                    PreparedOuterPatch::S1HoRequired(box_no_drop_once(*req))
                }
                s1ap::S1apPdu::InitiatingMessage(s1ap::InitiatingMessage::HandoverRequest(req)) => {
                    PreparedOuterPatch::S1HoRequest(box_no_drop_once(*req))
                }
                _ => PreparedOuterPatch::None,
            },
            (OuterPdu::S1ap(pdu), DecodedInner::S1TgtToSrc { .. }) => match &**pdu {
                s1ap::S1apPdu::SuccessfulOutcome(s1ap::SuccessfulOutcome::HandoverRequestAcknowledge(ack)) => {
                    PreparedOuterPatch::S1HoReqAck(box_no_drop_once(*ack))
                }
                s1ap::S1apPdu::SuccessfulOutcome(s1ap::SuccessfulOutcome::HandoverCommand(cmd)) => {
                    PreparedOuterPatch::S1HoCommand(box_no_drop_once(*cmd))
                }
                _ => PreparedOuterPatch::None,
            },
            (OuterPdu::X2ap(pdu), DecodedInner::X2HoPrep { .. }) => match &**pdu {
                x2ap::X2apPdu::InitiatingMessage(x2ap::InitiatingMessage::HandoverRequest(req)) => {
                    PreparedOuterPatch::X2HoRequest(box_no_drop_once(*req))
                }
                _ => PreparedOuterPatch::None,
            },
            (OuterPdu::X2ap(pdu), DecodedInner::X2HoCmd { .. }) => match &**pdu {
                x2ap::X2apPdu::SuccessfulOutcome(x2ap::SuccessfulOutcome::HandoverRequestAcknowledge(ack)) => {
                    PreparedOuterPatch::X2HoReqAck(box_no_drop_once(*ack))
                }
                _ => PreparedOuterPatch::None,
            },
            _ => PreparedOuterPatch::None,
        };

        Self {
            decoded,
            rat_buf,
            outer_patch,
        }
    }
}

#[inline]
fn decode_eutra_in_rat_list<'a>(
    list: &[lte_rrc::UeCapabilityRatContainer<'a>],
    arena: &mut BumpArena<'a>,
) -> Option<&'a mut lte_rrc::UeEutraCapability<'a>> {
    for item in list {
        if item.rat_type == lte_rrc::RatType::Eutra {
            let cap = lte_rrc::UeEutraCapability::decode_pdu(item.ue_capability_rat_container, arena)
                .expect("decode inner UE-EUTRA-Capability");
            return Some(cap);
        }
    }
    None
}

#[inline]
fn decode_ho_prep_deep<'a>(
    bytes: &'a [u8],
    arena: &mut BumpArena<'a>,
) -> (&'a mut lte_rrc::HandoverPreparationInformation<'a>, Option<&'a mut lte_rrc::UeEutraCapability<'a>>) {
    let ho_prep = lte_rrc::HandoverPreparationInformation::decode_pdu(bytes, arena)
        .expect("decode HandoverPreparationInformation");
    let eutra_cap = match &ho_prep.critical_extensions {
        lte_rrc::HandoverPreparationInformationCriticalExtensions::C1(
            lte_rrc::HandoverPreparationInformationCriticalExtensionsC1::HandoverPreparationInformationR8(r8),
        ) => decode_eutra_in_rat_list(r8.ue_radio_access_capability_info, arena),
        _ => None,
    };
    (ho_prep, eutra_cap)
}

#[inline]
fn decode_ho_cmd_deep<'a>(
    bytes: &'a [u8],
    arena: &mut BumpArena<'a>,
) -> (&'a mut lte_rrc::HandoverCommand<'a>, &'a mut lte_rrc::DlDcchMessage<'a>) {
    let ho_cmd = lte_rrc::HandoverCommand::decode_pdu(bytes, arena).expect("decode HandoverCommand");
    let dl_dcch = match &ho_cmd.critical_extensions {
        lte_rrc::HandoverCommandCriticalExtensions::C1(
            lte_rrc::HandoverCommandCriticalExtensionsC1::HandoverCommandR8(r8),
        ) => lte_rrc::DlDcchMessage::decode_pdu(r8.handover_command_message, arena)
            .expect("decode HandoverCommand DL-DCCH-Message"),
        _ => panic!("unexpected HandoverCommand criticalExtensions"),
    };
    (ho_cmd, dl_dcch)
}

#[inline]
fn decode_s1_ue_radio_cap_deep<'a>(
    bytes: &'a [u8],
    arena: &mut BumpArena<'a>,
) -> DecodedInner<'a> {
    let radio_cap = lte_rrc::UeRadioAccessCapabilityInformation::decode_pdu(bytes, arena)
        .expect("decode UERadioAccessCapabilityInformation");
    let cap_info_bytes = match &radio_cap.critical_extensions {
        lte_rrc::UeRadioAccessCapabilityInformationCriticalExtensions::C1(
            lte_rrc::UeRadioAccessCapabilityInformationCriticalExtensionsC1::UeRadioAccessCapabilityInformationR8(r8),
        ) => r8.ue_radio_access_capability_info,
        _ => panic!("unexpected UERadioAccessCapabilityInformation criticalExtensions"),
    };
    let cap_info = lte_rrc::UeCapabilityInformation::decode_pdu(cap_info_bytes, arena)
        .expect("decode UECapabilityInformation");
    let eutra_cap = match &cap_info.critical_extensions {
        lte_rrc::UeCapabilityInformationCriticalExtensions::C1(
            lte_rrc::UeCapabilityInformationCriticalExtensionsC1::UeCapabilityInformationR8(r8),
        ) => decode_eutra_in_rat_list(r8.ue_capability_rat_container_list, arena),
        _ => None,
    };
    DecodedInner::S1UeRadioCap { radio_cap, cap_info, eutra_cap }
}

/// Decodes a single corpus message (optionally descending recursively into all embedded LTE-RRC containers).
#[inline]
fn decode_msg<'a>(
    kind: MsgKind,
    wire: &'a [u8],
    arena: &mut BumpArena<'a>,
    deep: bool,
) -> DecodedMsg<'a> {
    match kind {
        MsgKind::LteBcchBch => DecodedMsg {
            outer: OuterPdu::LteBcchBch(lte_rrc::BcchBchMessage::decode_pdu(wire, arena).expect("decode BCCH-BCH")),
            inner: DecodedInner::None,
        },
        MsgKind::LteBcchDlSch => DecodedMsg {
            outer: OuterPdu::LteBcchDlSch(lte_rrc::BcchDlSchMessage::decode_pdu(wire, arena).expect("decode BCCH-DL-SCH")),
            inner: DecodedInner::None,
        },
        MsgKind::LtePcch => DecodedMsg {
            outer: OuterPdu::LtePcch(lte_rrc::PcchMessage::decode_pdu(wire, arena).expect("decode PCCH")),
            inner: DecodedInner::None,
        },
        MsgKind::LteUlCcch => DecodedMsg {
            outer: OuterPdu::LteUlCcch(lte_rrc::UlCcchMessage::decode_pdu(wire, arena).expect("decode UL-CCCH")),
            inner: DecodedInner::None,
        },
        MsgKind::LteDlCcch => DecodedMsg {
            outer: OuterPdu::LteDlCcch(lte_rrc::DlCcchMessage::decode_pdu(wire, arena).expect("decode DL-CCCH")),
            inner: DecodedInner::None,
        },
        MsgKind::LteDlDcch => DecodedMsg {
            outer: OuterPdu::LteDlDcch(lte_rrc::DlDcchMessage::decode_pdu(wire, arena).expect("decode DL-DCCH")),
            inner: DecodedInner::None,
        },
        MsgKind::LteUlDcch => {
            let pdu = lte_rrc::UlDcchMessage::decode_pdu(wire, arena).expect("decode UL-DCCH");
            let inner = if deep {
                match &pdu.message {
                    lte_rrc::UlDcchMessageType::C1(lte_rrc::UlDcchMessageTypeC1::UeCapabilityInformation(info)) => {
                        match &info.critical_extensions {
                            lte_rrc::UeCapabilityInformationCriticalExtensions::C1(
                                lte_rrc::UeCapabilityInformationCriticalExtensionsC1::UeCapabilityInformationR8(r8),
                            ) => decode_eutra_in_rat_list(r8.ue_capability_rat_container_list, arena)
                                .map_or(DecodedInner::None, DecodedInner::EutraCap),
                            _ => DecodedInner::None,
                        }
                    }
                    _ => DecodedInner::None,
                }
            } else {
                DecodedInner::None
            };
            DecodedMsg { outer: OuterPdu::LteUlDcch(pdu), inner }
        }
        MsgKind::LteUeEutraCap => DecodedMsg {
            outer: OuterPdu::LteUeEutraCap(lte_rrc::UeEutraCapability::decode_pdu(wire, arena).expect("decode UE-EUTRA-Cap")),
            inner: DecodedInner::None,
        },
        MsgKind::LteUeCapInfo => DecodedMsg {
            outer: OuterPdu::LteUeCapInfo(lte_rrc::UeCapabilityInformation::decode_pdu(wire, arena).expect("decode UECapInfo")),
            inner: DecodedInner::None,
        },
        MsgKind::LteUeRadioAccessCapInfo => DecodedMsg {
            outer: OuterPdu::LteUeRadioAccessCapInfo(
                lte_rrc::UeRadioAccessCapabilityInformation::decode_pdu(wire, arena).expect("decode UERadioAccessCapInfo"),
            ),
            inner: DecodedInner::None,
        },
        MsgKind::LteHoPrepInfo => {
            let ho_prep = lte_rrc::HandoverPreparationInformation::decode_pdu(wire, arena).expect("decode HoPrepInfo");
            let inner = if deep {
                match &ho_prep.critical_extensions {
                    lte_rrc::HandoverPreparationInformationCriticalExtensions::C1(
                        lte_rrc::HandoverPreparationInformationCriticalExtensionsC1::HandoverPreparationInformationR8(r8),
                    ) => decode_eutra_in_rat_list(r8.ue_radio_access_capability_info, arena)
                        .map_or(DecodedInner::None, DecodedInner::EutraCap),
                    _ => DecodedInner::None,
                }
            } else {
                DecodedInner::None
            };
            DecodedMsg { outer: OuterPdu::LteHoPrepInfo(ho_prep), inner }
        }
        MsgKind::LteHoCmd => DecodedMsg {
            outer: OuterPdu::LteHoCmd(lte_rrc::HandoverCommand::decode_pdu(wire, arena).expect("decode HoCmd")),
            inner: DecodedInner::None,
        },
        MsgKind::S1apPdu => {
            let pdu = s1ap::S1apPdu::decode_pdu(wire, arena).expect("decode S1AP-PDU");
            let inner = if deep {
                match &*pdu {
                    s1ap::S1apPdu::InitiatingMessage(s1ap::InitiatingMessage::InitialContextSetupRequest(req)) => {
                        match req.ue_radio_capability {
                            AsnOpt::Some(cap_bytes) => decode_s1_ue_radio_cap_deep(cap_bytes, arena),
                            AsnOpt::None => DecodedInner::None,
                        }
                    }
                    s1ap::S1apPdu::InitiatingMessage(s1ap::InitiatingMessage::UeCapabilityInfoIndication(ind)) => {
                        decode_s1_ue_radio_cap_deep(ind.ue_radio_capability, arena)
                    }
                    s1ap::S1apPdu::InitiatingMessage(s1ap::InitiatingMessage::HandoverRequired(req)) => {
                        let src_tgt = s1ap::SourceeNbToTargeteNbTransparentContainer::decode_pdu(
                            req.source_to_target_transparent_container,
                            arena,
                        )
                        .expect("decode S1AP SourceToTarget");
                        let (ho_prep, eutra_cap) = decode_ho_prep_deep(src_tgt.rrc_container, arena);
                        DecodedInner::S1SrcToTgt { src_tgt, ho_prep, eutra_cap }
                    }
                    s1ap::S1apPdu::InitiatingMessage(s1ap::InitiatingMessage::HandoverRequest(req)) => {
                        let src_tgt = s1ap::SourceeNbToTargeteNbTransparentContainer::decode_pdu(
                            req.source_to_target_transparent_container,
                            arena,
                        )
                        .expect("decode S1AP SourceToTarget");
                        let (ho_prep, eutra_cap) = decode_ho_prep_deep(src_tgt.rrc_container, arena);
                        DecodedInner::S1SrcToTgt { src_tgt, ho_prep, eutra_cap }
                    }
                    s1ap::S1apPdu::SuccessfulOutcome(s1ap::SuccessfulOutcome::HandoverRequestAcknowledge(ack)) => {
                        let tgt_src = s1ap::TargeteNbToSourceeNbTransparentContainer::decode_pdu(
                            ack.target_to_source_transparent_container,
                            arena,
                        )
                        .expect("decode S1AP TargetToSource");
                        let (ho_cmd, dl_dcch) = decode_ho_cmd_deep(tgt_src.rrc_container, arena);
                        DecodedInner::S1TgtToSrc { tgt_src, ho_cmd, dl_dcch }
                    }
                    s1ap::S1apPdu::SuccessfulOutcome(s1ap::SuccessfulOutcome::HandoverCommand(cmd)) => {
                        let tgt_src = s1ap::TargeteNbToSourceeNbTransparentContainer::decode_pdu(
                            cmd.target_to_source_transparent_container,
                            arena,
                        )
                        .expect("decode S1AP TargetToSource");
                        let (ho_cmd, dl_dcch) = decode_ho_cmd_deep(tgt_src.rrc_container, arena);
                        DecodedInner::S1TgtToSrc { tgt_src, ho_cmd, dl_dcch }
                    }
                    _ => DecodedInner::None,
                }
            } else {
                DecodedInner::None
            };
            DecodedMsg { outer: OuterPdu::S1ap(pdu), inner }
        }
        MsgKind::X2apPdu => {
            let pdu = x2ap::X2apPdu::decode_pdu(wire, arena).expect("decode X2AP-PDU");
            let inner = if deep {
                match &*pdu {
                    x2ap::X2apPdu::InitiatingMessage(x2ap::InitiatingMessage::HandoverRequest(req)) => {
                        let (ho_prep, eutra_cap) = decode_ho_prep_deep(req.ue_context_information.rrc_context, arena);
                        DecodedInner::X2HoPrep { ho_prep, eutra_cap }
                    }
                    x2ap::X2apPdu::SuccessfulOutcome(x2ap::SuccessfulOutcome::HandoverRequestAcknowledge(ack)) => {
                        let (ho_cmd, dl_dcch) =
                            decode_ho_cmd_deep(ack.targete_n_bto_source_enb_transparent_container, arena);
                        DecodedInner::X2HoCmd { ho_cmd, dl_dcch }
                    }
                    _ => DecodedInner::None,
                }
            } else {
                DecodedInner::None
            };
            DecodedMsg { outer: OuterPdu::X2ap(pdu), inner }
        }
        MsgKind::UnsupportedNr => panic!("NR-RRC standalone message not supported by LTE driver"),
    }
}

#[inline]
fn encode_ho_prep_with_eutra<'a, 'out>(
    ho_prep: &mut lte_rrc::HandoverPreparationInformation<'a>,
    eutra_cap: Option<&lte_rrc::UeEutraCapability<'a>>,
    rat_buf: Option<&mut RatListPatchBuf<'a>>,
    buf_eutra: &mut [u8],
    buf_out: &'out mut [u8],
    pred: &mut OpenTypeLenPredictor,
) -> &'out [u8] {
    if let (Some(cap), Some(rb)) = (eutra_cap, rat_buf) {
        let eutra_bytes = cap.encode_pdu(buf_eutra, pred).expect("encode inner UE-EUTRA-Cap");
        let _g_entry = ScopedSlicePatch::new(&mut rb.items[rb.eutra_idx].ue_capability_rat_container, eutra_bytes);
        let rat_slice: &[lte_rrc::UeCapabilityRatContainer<'a>] = &rb.items;
        let slot = match &mut ho_prep.critical_extensions {
            lte_rrc::HandoverPreparationInformationCriticalExtensions::C1(
                lte_rrc::HandoverPreparationInformationCriticalExtensionsC1::HandoverPreparationInformationR8(r8),
            ) => Some(&mut r8.ue_radio_access_capability_info),
            _ => None,
        };
        if let Some(list_slot) = slot {
            let _g_list = ScopedSlicePatch::new(list_slot, rat_slice);
            return ho_prep.encode_pdu(buf_out, pred).expect("encode patched HandoverPreparationInformation");
        }
    }
    ho_prep.encode_pdu(buf_out, pred).expect("encode HandoverPreparationInformation")
}

#[inline]
fn encode_ho_cmd_with_dldcch<'a, 'out>(
    ho_cmd: &mut lte_rrc::HandoverCommand<'a>,
    dl_dcch: &lte_rrc::DlDcchMessage<'a>,
    buf_dl: &mut [u8],
    buf_out: &'out mut [u8],
    pred: &mut OpenTypeLenPredictor,
) -> &'out [u8] {
    let dl_bytes = dl_dcch.encode_pdu(buf_dl, pred).expect("encode inner HandoverCommand DL-DCCH");
    let slot = match &mut ho_cmd.critical_extensions {
        lte_rrc::HandoverCommandCriticalExtensions::C1(
            lte_rrc::HandoverCommandCriticalExtensionsC1::HandoverCommandR8(r8),
        ) => Some(&mut r8.handover_command_message),
        _ => None,
    };
    if let Some(msg_slot) = slot {
        let _g = ScopedSlicePatch::new(msg_slot, dl_bytes);
        return ho_cmd.encode_pdu(buf_out, pred).expect("encode patched HandoverCommand");
    }
    ho_cmd.encode_pdu(buf_out, pred).expect("encode HandoverCommand")
}

#[inline]
fn encode_s1_ue_radio_cap<'a, 'out>(
    radio_cap: &mut lte_rrc::UeRadioAccessCapabilityInformation<'a>,
    cap_info: &mut lte_rrc::UeCapabilityInformation<'a>,
    eutra_cap: Option<&lte_rrc::UeEutraCapability<'a>>,
    rat_buf: Option<&mut RatListPatchBuf<'a>>,
    buf_l3: &mut [u8],
    buf_l2: &mut [u8],
    buf_l1: &'out mut [u8],
    pred: &mut OpenTypeLenPredictor,
) -> &'out [u8] {
    let cap_info_bytes = if let (Some(cap), Some(rb)) = (eutra_cap, rat_buf) {
        let eutra_bytes = cap.encode_pdu(buf_l3, pred).expect("encode inner UE-EUTRA-Cap");
        let _g_entry = ScopedSlicePatch::new(&mut rb.items[rb.eutra_idx].ue_capability_rat_container, eutra_bytes);
        let rat_slice: &[lte_rrc::UeCapabilityRatContainer<'a>] = &rb.items;
        let slot = match &mut cap_info.critical_extensions {
            lte_rrc::UeCapabilityInformationCriticalExtensions::C1(
                lte_rrc::UeCapabilityInformationCriticalExtensionsC1::UeCapabilityInformationR8(r8),
            ) => Some(&mut r8.ue_capability_rat_container_list),
            _ => None,
        };
        if let Some(list_slot) = slot {
            let _g_list = ScopedSlicePatch::new(list_slot, rat_slice);
            cap_info.encode_pdu(buf_l2, pred).expect("encode UECapabilityInformation")
        } else {
            cap_info.encode_pdu(buf_l2, pred).expect("encode UECapabilityInformation")
        }
    } else {
        cap_info.encode_pdu(buf_l2, pred).expect("encode UECapabilityInformation")
    };

    let radio_slot = match &mut radio_cap.critical_extensions {
        lte_rrc::UeRadioAccessCapabilityInformationCriticalExtensions::C1(
            lte_rrc::UeRadioAccessCapabilityInformationCriticalExtensionsC1::UeRadioAccessCapabilityInformationR8(r8),
        ) => Some(&mut r8.ue_radio_access_capability_info),
        _ => None,
    };
    if let Some(slot) = radio_slot {
        let _g = ScopedSlicePatch::new(slot, cap_info_bytes);
        return radio_cap.encode_pdu(buf_l1, pred).expect("encode UERadioAccessCapabilityInformation");
    }
    radio_cap.encode_pdu(buf_l1, pred).expect("encode UERadioAccessCapabilityInformation")
}

/// Bottom-up zero-allocation, zero-clone encoding of a pre-decoded message into `scratch.buf_outer`.
#[inline]
fn encode_prepared<'s>(
    msg: &mut PreparedMsg<'_>,
    scratch: &'s mut EncodeScratch,
    pred: &mut OpenTypeLenPredictor,
    deep: bool,
) -> &'s [u8] {
    if !deep {
        return match &msg.decoded.outer {
            OuterPdu::LteBcchBch(p) => p.encode_pdu(&mut scratch.buf_outer, pred).expect("enc"),
            OuterPdu::LteBcchDlSch(p) => p.encode_pdu(&mut scratch.buf_outer, pred).expect("enc"),
            OuterPdu::LtePcch(p) => p.encode_pdu(&mut scratch.buf_outer, pred).expect("enc"),
            OuterPdu::LteUlCcch(p) => p.encode_pdu(&mut scratch.buf_outer, pred).expect("enc"),
            OuterPdu::LteDlCcch(p) => p.encode_pdu(&mut scratch.buf_outer, pred).expect("enc"),
            OuterPdu::LteUlDcch(p) => p.encode_pdu(&mut scratch.buf_outer, pred).expect("enc"),
            OuterPdu::LteDlDcch(p) => p.encode_pdu(&mut scratch.buf_outer, pred).expect("enc"),
            OuterPdu::LteUeEutraCap(p) => p.encode_pdu(&mut scratch.buf_outer, pred).expect("enc"),
            OuterPdu::LteUeCapInfo(p) => p.encode_pdu(&mut scratch.buf_outer, pred).expect("enc"),
            OuterPdu::LteUeRadioAccessCapInfo(p) => p.encode_pdu(&mut scratch.buf_outer, pred).expect("enc"),
            OuterPdu::LteHoPrepInfo(p) => p.encode_pdu(&mut scratch.buf_outer, pred).expect("enc"),
            OuterPdu::LteHoCmd(p) => p.encode_pdu(&mut scratch.buf_outer, pred).expect("enc"),
            OuterPdu::S1ap(p) => p.encode_pdu(&mut scratch.buf_outer, pred).expect("enc"),
            OuterPdu::X2ap(p) => p.encode_pdu(&mut scratch.buf_outer, pred).expect("enc"),
        };
    }

    let rat_buf = msg.rat_buf.as_mut();
    let outer_patch = &mut msg.outer_patch;
    match (&mut msg.decoded.outer, &mut msg.decoded.inner) {
        (OuterPdu::LteUlDcch(pdu), DecodedInner::EutraCap(cap)) => {
            if let Some(rb) = rat_buf {
                let eutra_bytes = cap.encode_pdu(&mut scratch.buf_l3, pred).expect("enc UE-EUTRA-Cap");
                let _g_entry = ScopedSlicePatch::new(&mut rb.items[rb.eutra_idx].ue_capability_rat_container, eutra_bytes);
                let rat_slice: &[lte_rrc::UeCapabilityRatContainer<'_>] = &rb.items;
                let slot = match &mut pdu.message {
                    lte_rrc::UlDcchMessageType::C1(lte_rrc::UlDcchMessageTypeC1::UeCapabilityInformation(info)) => {
                        match &mut info.critical_extensions {
                            lte_rrc::UeCapabilityInformationCriticalExtensions::C1(
                                lte_rrc::UeCapabilityInformationCriticalExtensionsC1::UeCapabilityInformationR8(r8),
                            ) => Some(&mut r8.ue_capability_rat_container_list),
                            _ => None,
                        }
                    }
                    _ => None,
                };
                if let Some(list_slot) = slot {
                    let _g_list = ScopedSlicePatch::new(list_slot, rat_slice);
                    return pdu.encode_pdu(&mut scratch.buf_outer, pred).expect("enc UL-DCCH");
                }
            }
            pdu.encode_pdu(&mut scratch.buf_outer, pred).expect("enc UL-DCCH")
        }
        (OuterPdu::LteHoPrepInfo(ho_prep), DecodedInner::EutraCap(cap)) => encode_ho_prep_with_eutra(
            ho_prep,
            Some(&**cap),
            rat_buf,
            &mut scratch.buf_l3,
            &mut scratch.buf_outer,
            pred,
        ),
        (OuterPdu::S1ap(pdu), DecodedInner::S1UeRadioCap { radio_cap, cap_info, eutra_cap }) => {
            let s1_cap_bytes = encode_s1_ue_radio_cap(
                radio_cap,
                cap_info,
                eutra_cap.as_deref(),
                rat_buf,
                &mut scratch.buf_l3,
                &mut scratch.buf_l2,
                &mut scratch.buf_l1,
                pred,
            );
            match outer_patch {
                PreparedOuterPatch::S1InitCtxSetup(req_owned) => {
                    let _g = ScopedOptBytesPatch::new(&mut req_owned.ue_radio_capability, s1_cap_bytes);
                    let outer = s1ap::S1apPdu::InitiatingMessage(
                        s1ap::InitiatingMessage::InitialContextSetupRequest(&**req_owned),
                    );
                    outer.encode_pdu(&mut scratch.buf_outer, pred).expect("enc S1AP InitCtxSetup")
                }
                PreparedOuterPatch::S1UeCapInfoInd(ind_owned) => {
                    let _g = ScopedSlicePatch::new(&mut ind_owned.ue_radio_capability, s1_cap_bytes);
                    let outer = s1ap::S1apPdu::InitiatingMessage(
                        s1ap::InitiatingMessage::UeCapabilityInfoIndication(&**ind_owned),
                    );
                    outer.encode_pdu(&mut scratch.buf_outer, pred).expect("enc S1AP UECapInfoInd")
                }
                _ => pdu.encode_pdu(&mut scratch.buf_outer, pred).expect("enc S1AP"),
            }
        }
        (OuterPdu::S1ap(pdu), DecodedInner::S1SrcToTgt { src_tgt, ho_prep, eutra_cap }) => {
            let ho_prep_bytes = encode_ho_prep_with_eutra(
                ho_prep,
                eutra_cap.as_deref(),
                rat_buf,
                &mut scratch.buf_l3,
                &mut scratch.buf_l2,
                pred,
            );
            let src_tgt_bytes = {
                let _g_st = ScopedSlicePatch::new(&mut src_tgt.rrc_container, ho_prep_bytes);
                src_tgt.encode_pdu(&mut scratch.buf_l1, pred).expect("enc S1AP SourceToTarget")
            };
            match outer_patch {
                PreparedOuterPatch::S1HoRequired(req_owned) => {
                    let _g = ScopedSlicePatch::new(&mut req_owned.source_to_target_transparent_container, src_tgt_bytes);
                    let outer = s1ap::S1apPdu::InitiatingMessage(s1ap::InitiatingMessage::HandoverRequired(&**req_owned));
                    outer.encode_pdu(&mut scratch.buf_outer, pred).expect("enc S1AP HORequired")
                }
                PreparedOuterPatch::S1HoRequest(req_owned) => {
                    let _g = ScopedSlicePatch::new(&mut req_owned.source_to_target_transparent_container, src_tgt_bytes);
                    let outer = s1ap::S1apPdu::InitiatingMessage(s1ap::InitiatingMessage::HandoverRequest(&**req_owned));
                    outer.encode_pdu(&mut scratch.buf_outer, pred).expect("enc S1AP HORequest")
                }
                _ => pdu.encode_pdu(&mut scratch.buf_outer, pred).expect("enc S1AP"),
            }
        }
        (OuterPdu::S1ap(pdu), DecodedInner::S1TgtToSrc { tgt_src, ho_cmd, dl_dcch }) => {
            let ho_cmd_bytes = encode_ho_cmd_with_dldcch(ho_cmd, dl_dcch, &mut scratch.buf_l3, &mut scratch.buf_l2, pred);
            let tgt_src_bytes = {
                let _g_ts = ScopedSlicePatch::new(&mut tgt_src.rrc_container, ho_cmd_bytes);
                tgt_src.encode_pdu(&mut scratch.buf_l1, pred).expect("enc S1AP TargetToSource")
            };
            match outer_patch {
                PreparedOuterPatch::S1HoReqAck(ack_owned) => {
                    let _g = ScopedSlicePatch::new(&mut ack_owned.target_to_source_transparent_container, tgt_src_bytes);
                    let outer = s1ap::S1apPdu::SuccessfulOutcome(
                        s1ap::SuccessfulOutcome::HandoverRequestAcknowledge(&**ack_owned),
                    );
                    outer.encode_pdu(&mut scratch.buf_outer, pred).expect("enc S1AP HOReqAck")
                }
                PreparedOuterPatch::S1HoCommand(cmd_owned) => {
                    let _g = ScopedSlicePatch::new(&mut cmd_owned.target_to_source_transparent_container, tgt_src_bytes);
                    let outer = s1ap::S1apPdu::SuccessfulOutcome(s1ap::SuccessfulOutcome::HandoverCommand(&**cmd_owned));
                    outer.encode_pdu(&mut scratch.buf_outer, pred).expect("enc S1AP HOCommand")
                }
                _ => pdu.encode_pdu(&mut scratch.buf_outer, pred).expect("enc S1AP"),
            }
        }
        (OuterPdu::X2ap(pdu), DecodedInner::X2HoPrep { ho_prep, eutra_cap }) => {
            let ho_prep_bytes = encode_ho_prep_with_eutra(
                ho_prep,
                eutra_cap.as_deref(),
                rat_buf,
                &mut scratch.buf_l3,
                &mut scratch.buf_l1,
                pred,
            );
            match outer_patch {
                PreparedOuterPatch::X2HoRequest(req_owned) => {
                    let _g = ScopedSlicePatch::new(&mut req_owned.ue_context_information.rrc_context, ho_prep_bytes);
                    let outer = x2ap::X2apPdu::InitiatingMessage(x2ap::InitiatingMessage::HandoverRequest(&**req_owned));
                    outer.encode_pdu(&mut scratch.buf_outer, pred).expect("enc X2AP HOReq")
                }
                _ => pdu.encode_pdu(&mut scratch.buf_outer, pred).expect("enc X2AP"),
            }
        }
        (OuterPdu::X2ap(pdu), DecodedInner::X2HoCmd { ho_cmd, dl_dcch }) => {
            let ho_cmd_bytes = encode_ho_cmd_with_dldcch(ho_cmd, dl_dcch, &mut scratch.buf_l3, &mut scratch.buf_l1, pred);
            match outer_patch {
                PreparedOuterPatch::X2HoReqAck(ack_owned) => {
                    let _g = ScopedSlicePatch::new(
                        &mut ack_owned.targete_n_bto_source_enb_transparent_container,
                        ho_cmd_bytes,
                    );
                    let outer = x2ap::X2apPdu::SuccessfulOutcome(
                        x2ap::SuccessfulOutcome::HandoverRequestAcknowledge(&**ack_owned),
                    );
                    outer.encode_pdu(&mut scratch.buf_outer, pred).expect("enc X2AP HOReqAck")
                }
                _ => pdu.encode_pdu(&mut scratch.buf_outer, pred).expect("enc X2AP"),
            }
        }
        // Flat PDUs without nested LTE-RRC containers
        (OuterPdu::LteBcchBch(p), _) => p.encode_pdu(&mut scratch.buf_outer, pred).expect("enc"),
        (OuterPdu::LteBcchDlSch(p), _) => p.encode_pdu(&mut scratch.buf_outer, pred).expect("enc"),
        (OuterPdu::LtePcch(p), _) => p.encode_pdu(&mut scratch.buf_outer, pred).expect("enc"),
        (OuterPdu::LteUlCcch(p), _) => p.encode_pdu(&mut scratch.buf_outer, pred).expect("enc"),
        (OuterPdu::LteDlCcch(p), _) => p.encode_pdu(&mut scratch.buf_outer, pred).expect("enc"),
        (OuterPdu::LteUlDcch(p), _) => p.encode_pdu(&mut scratch.buf_outer, pred).expect("enc"),
        (OuterPdu::LteDlDcch(p), _) => p.encode_pdu(&mut scratch.buf_outer, pred).expect("enc"),
        (OuterPdu::LteUeEutraCap(p), _) => p.encode_pdu(&mut scratch.buf_outer, pred).expect("enc"),
        (OuterPdu::LteUeCapInfo(p), _) => p.encode_pdu(&mut scratch.buf_outer, pred).expect("enc"),
        (OuterPdu::LteUeRadioAccessCapInfo(p), _) => p.encode_pdu(&mut scratch.buf_outer, pred).expect("enc"),
        (OuterPdu::LteHoPrepInfo(p), _) => p.encode_pdu(&mut scratch.buf_outer, pred).expect("enc"),
        (OuterPdu::LteHoCmd(p), _) => p.encode_pdu(&mut scratch.buf_outer, pred).expect("enc"),
        (OuterPdu::S1ap(p), _) => p.encode_pdu(&mut scratch.buf_outer, pred).expect("enc"),
        (OuterPdu::X2ap(p), _) => p.encode_pdu(&mut scratch.buf_outer, pred).expect("enc"),
    }
}

// ============================================================================
// 5. JSON Output Helpers
// ============================================================================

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

struct ReplayEntry {
    key: String,
    label: String,
    category: String,
    scene: String,
    iface: String,
    tier: String,
    wire_bytes: f64,
    peak_arena_bytes: usize,
    avg_arena_bytes: f64,
    dec: TimingStats,
    enc: TimingStats,
}

struct DrilldownEntry {
    key: String,
    protocol: String,
    root_type: String,
    size_bucket: String,
    ue_profile: String,
    wire_bytes: usize,
    arena_bytes: usize,
    schedule_hits: usize,
    dec: TimingStats,
    enc: TimingStats,
}

// ============================================================================
// 6. Main Execution (Profile Mode, Replay Mode & Drilldown Mode)
// ============================================================================

#[inline(never)]
fn vasn_profile_loop_decode(
    kind: MsgKind,
    wire: &[u8],
    decode_arena_mem: &mut [u8],
    deep: bool,
    iters: usize,
) {
    for _ in 0..iters {
        let mut arena = BumpArena::new(decode_arena_mem);
        let res = decode_msg(kind, black_box(wire), &mut arena, deep);
        black_box(&res);
    }
}

#[inline(never)]
fn vasn_profile_loop_encode(
    prep: &mut PreparedMsg<'_>,
    scratch: &mut EncodeScratch,
    pred: &mut OpenTypeLenPredictor,
    deep: bool,
    iters: usize,
) {
    for _ in 0..iters {
        let out = encode_prepared(black_box(prep), scratch, pred, deep);
        black_box(out.len());
        black_box(out.as_ptr());
    }
}

fn main() {
    let args = CliArgs::parse();
    let deep = !args.outer_only;

    // Fast single-message profiling mode (for callgrind / cachegrind without full-corpus startup noise)
    if let Some(ref target_msg) = args.only_msg {
        let m = load_single_corpus_msg(&args.traffic_dir.join("corpus.tsv"), target_msg);
        assert!(m.kind != MsgKind::UnsupportedNr, "unsupported NR message {target_msg}");
        let mut decode_arena_mem = vec![0u8; DECODE_ARENA_BYTES];
        let mut prep_arena_mem = vec![0u8; DECODE_ARENA_BYTES];
        let mut scratch = EncodeScratch::new();
        let iters = args.profile_iters.max(1);
        let mut prep_arena = BumpArena::new(&mut prep_arena_mem);
        let mut prep = PreparedMsg::from_decoded(decode_msg(m.kind, m.wire(), &mut prep_arena, deep));

        // Verify bit-exact roundtrip and prime decode arena pages before profiling
        let mut verify_pred = OpenTypeLenPredictor::new();
        let reenc = encode_prepared(&mut prep, &mut scratch, &mut verify_pred, deep);
        assert_eq!(reenc, m.wire(), "bit-exact roundtrip mismatch for {}", m.key);
        {
            let mut prime_arena = BumpArena::new(&mut decode_arena_mem);
            let res = decode_msg(m.kind, black_box(m.wire()), &mut prime_arena, deep);
            black_box(&res);
        }

        if matches!(args.profile_op, ProfileOp::Dec | ProfileOp::Both) {
            vasn_profile_loop_decode(m.kind, m.wire(), &mut decode_arena_mem, deep, iters);
        }
        if matches!(args.profile_op, ProfileOp::Enc | ProfileOp::Both) {
            let mut pred = OpenTypeLenPredictor::new();
            // 2 priming passes so predictor is in steady state
            for _ in 0..2 {
                let out = encode_prepared(&mut prep, &mut scratch, &mut pred, deep);
                black_box(out.len());
            }
            vasn_profile_loop_encode(&mut prep, &mut scratch, &mut pred, deep, iters);
        }
        return;
    }

    let corpus = load_corpus_tsv(&args.traffic_dir.join("corpus.tsv"));

    // Pre-allocate all reusable slabs strictly outside timed regions
    let mut decode_arena_mem = vec![0u8; DECODE_ARENA_BYTES];
    let mut prep_arena_mem = vec![0u8; PREP_ARENA_BYTES];
    let mut scratch = EncodeScratch::new();

    let schedules = load_schedules_tsv(&args.traffic_dir.join("schedules.tsv"));

    // Determine which corpus indices are needed for this invocation
    let mut active_mask = vec![false; corpus.len()];
    if args.drilldown {
        if let Some(ref sc) = args.scene_filter {
            for sched in &schedules {
                if sched.scene == *sc && sched.iface == "all_interfaces" {
                    for &idx in &sched.indices {
                        active_mask[idx] = true;
                    }
                }
            }
        } else {
            for (idx, m) in corpus.iter().enumerate() {
                if m.kind != MsgKind::UnsupportedNr {
                    active_mask[idx] = true;
                }
            }
        }
    } else {
        for sched in &schedules {
            let key = format!(
                "{}_{}_{}",
                short_scene_name(&sched.scene),
                short_iface_name(&sched.iface),
                args.tier
            );
            if args.should_run(&key) {
                for &idx in &sched.indices {
                    active_mask[idx] = true;
                }
            }
        }
    }

    // Pre-timing verification + BumpArena measurement + dense persistent pre-decode into `prep_arena`
    let mut msg_arena_bytes = vec![0usize; corpus.len()];
    let mut corpus_to_dense = vec![usize::MAX; corpus.len()];
    let mut prepared_dense: Vec<PreparedMsg<'_>> = Vec::new();
    let mut prep_arena = BumpArena::new(&mut prep_arena_mem);

    for (idx, m) in corpus.iter().enumerate() {
        if !active_mask[idx] || m.kind == MsgKind::UnsupportedNr {
            continue;
        }
        // 1. Measure exact single-message decode arena usage & verify bit-exact roundtrip
        {
            let mut verify_arena = BumpArena::new(&mut decode_arena_mem);
            let mut verify_pred = OpenTypeLenPredictor::new();
            let dec = decode_msg(m.kind, m.wire(), &mut verify_arena, deep);
            msg_arena_bytes[idx] = verify_arena.used();
            let mut verify_prep = PreparedMsg::from_decoded(dec);
            let reenc = encode_prepared(&mut verify_prep, &mut scratch, &mut verify_pred, deep);
            assert_eq!(
                reenc,
                m.wire(),
                "bit-exact roundtrip mismatch for {} (deep={}, tier={})",
                m.key,
                deep,
                args.tier
            );
        }
        // 2. Decode into persistent `prep_arena` for zero-alloc, zero-clone encode timing
        let prep_dec = decode_msg(m.kind, m.wire(), &mut prep_arena, deep);
        corpus_to_dense[idx] = prepared_dense.len();
        prepared_dense.push(PreparedMsg::from_decoded(prep_dec));
    }

    if args.drilldown {
        run_drilldown(
            &args,
            &corpus,
            &schedules,
            &corpus_to_dense,
            &mut prepared_dense,
            &msg_arena_bytes,
            &mut decode_arena_mem,
            &mut scratch,
            deep,
        );
    } else {
        run_replays(
            &args,
            &corpus,
            &schedules,
            &corpus_to_dense,
            &mut prepared_dense,
            &msg_arena_bytes,
            &mut decode_arena_mem,
            &mut scratch,
            deep,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn run_replays(
    args: &CliArgs,
    corpus: &[CorpusMsg],
    schedules: &[TrafficSchedule],
    corpus_to_dense: &[usize],
    prepared_dense: &mut [PreparedMsg<'_>],
    msg_arena_bytes: &[usize],
    decode_arena_mem: &mut [u8],
    scratch: &mut EncodeScratch,
    deep: bool,
) {
    let rounds = args.rounds.unwrap_or(ROUNDS);
    let mut entries = Vec::new();
    if !args.json_mode {
        println!(
            "=== vasn LTE Live-Traffic Benchmark (tier={}, backend={}, deep={}, rounds={}) ===",
            args.tier,
            vasn_simd::active_backend(),
            deep,
            rounds
        );
        println!(
            "{:<34} {:>7} | {:>9} {:>7} {:>7} {:>6} | {:>9} {:>7} {:>7} {:>6} | {:>9}",
            "Benchmark", "AvgB", "Dec ns", "DecMpps", "DecGbps", "IQR%",
            "Enc ns", "EncMpps", "EncGbps", "IQR%", "PeakArena"
        );
        println!("{}", "-".repeat(126));
    }

    for sched in schedules {
        let s_short = short_scene_name(&sched.scene);
        let i_short = short_iface_name(&sched.iface);
        let key = format!("{}_{}_{}", s_short, i_short, args.tier);
        if !args.should_run(&key) {
            continue;
        }
        let n_ops = sched.indices.len();
        let total_wire_bytes: usize = sched.indices.iter().map(|&i| corpus[i].wire_bytes.len()).sum();
        let avg_wire_bytes = (total_wire_bytes as f64) / (n_ops as f64);
        let peak_arena = sched.indices.iter().map(|&i| msg_arena_bytes[i]).max().unwrap_or(0);
        let sum_arena: usize = sched.indices.iter().map(|&i| msg_arena_bytes[i]).sum();
        let avg_arena = (sum_arena as f64) / (n_ops as f64);

        // Pre-flatten schedule into contiguous slices outside timing (zero Option/expect in hot loop)
        let dec_items: Vec<(MsgKind, &[u8])> = sched
            .indices
            .iter()
            .map(|&idx| {
                let m = &corpus[idx];
                (m.kind, m.wire())
            })
            .collect();
        let enc_slots: Vec<usize> = sched
            .indices
            .iter()
            .map(|&idx| {
                let slot = corpus_to_dense[idx];
                assert!(slot < prepared_dense.len(), "missing prepared entry for corpus idx {idx}");
                slot
            })
            .collect();

        let dec_stats = measure_adaptive(
            rounds,
            TARGET_REPLAY_ROUND_NS,
            MIN_REPLAY_CYCLES,
            200,
            n_ops,
            avg_wire_bytes,
            || {
                for &(kind, wire) in &dec_items {
                    let mut arena = BumpArena::new(decode_arena_mem);
                    let res = decode_msg(kind, black_box(wire), &mut arena, deep);
                    black_box(&res);
                }
            },
        );

        // Fresh predictor per replay so prior scenes never bias OpenType length predictions
        let mut pred = OpenTypeLenPredictor::new();
        let enc_stats = measure_adaptive(
            rounds,
            TARGET_REPLAY_ROUND_NS,
            MIN_REPLAY_CYCLES,
            200,
            n_ops,
            avg_wire_bytes,
            || {
                for &slot in &enc_slots {
                    // SAFETY: every `slot` was asserted `< prepared_dense.len()` above before timing.
                    let msg = unsafe { prepared_dense.get_unchecked_mut(slot) };
                    let out = encode_prepared(black_box(msg), scratch, &mut pred, deep);
                    black_box(out.len());
                    black_box(out.as_ptr());
                }
            },
        );

        let entry = ReplayEntry {
            key,
            label: format!("{} {} ({})", sched.scene, sched.iface, args.tier),
            category: format!("lte_{}", s_short),
            scene: sched.scene.clone(),
            iface: sched.iface.clone(),
            tier: args.tier.clone(),
            wire_bytes: avg_wire_bytes,
            peak_arena_bytes: peak_arena,
            avg_arena_bytes: avg_arena,
            dec: dec_stats,
            enc: enc_stats,
        };

        if !args.json_mode {
            let df = if entry.dec.noisy { "*" } else { " " };
            let ef = if entry.enc.noisy { "*" } else { " " };
            println!(
                "{:<34} {:>7.1} | {:>9.1} {:>7.3} {:>7.2} {:>5.1}{} | {:>9.1} {:>7.3} {:>7.2} {:>5.1}{} | {:>7.1}KB",
                entry.key,
                entry.wire_bytes,
                entry.dec.median_ns,
                entry.dec.mpps,
                entry.dec.gbps,
                entry.dec.iqr_pct,
                df,
                entry.enc.median_ns,
                entry.enc.mpps,
                entry.enc.gbps,
                entry.enc.iqr_pct,
                ef,
                (entry.peak_arena_bytes as f64) / 1024.0,
            );
        }
        entries.push(entry);
    }

    if args.json_mode {
        let mut out = String::with_capacity(entries.len() * 800 + 256);
        out.push_str("{\n");
        out.push_str(&format!("  \"tier\": \"{}\",\n", json_escape(&args.tier)));
        out.push_str(&format!(
            "  \"backend\": \"{}\",\n",
            json_escape(vasn_simd::active_backend())
        ));
        out.push_str(&format!("  \"deep\": {},\n", if deep { "true" } else { "false" }));
        out.push_str(&format!("  \"rounds\": {},\n", rounds));
        out.push_str(&format!("  \"noisy_iqr_threshold_pct\": {:.1},\n", NOISY_IQR_PCT));
        out.push_str("  \"benchmarks\": {\n");
        for (idx, e) in entries.iter().enumerate() {
            out.push_str(&format!("    \"{}\": {{\n", json_escape(&e.key)));
            out.push_str(&format!("      \"label\": \"{}\",\n", json_escape(&e.label)));
            out.push_str(&format!("      \"category\": \"{}\",\n", json_escape(&e.category)));
            out.push_str(&format!("      \"scene\": \"{}\",\n", json_escape(&e.scene)));
            out.push_str(&format!("      \"iface\": \"{}\",\n", json_escape(&e.iface)));
            out.push_str(&format!("      \"tier\": \"{}\",\n", json_escape(&e.tier)));
            out.push_str(&format!("      \"wire_bytes\": {:.2},\n", e.wire_bytes));
            out.push_str(&format!("      \"peak_arena_bytes\": {},\n", e.peak_arena_bytes));
            out.push_str(&format!("      \"avg_arena_bytes\": {:.1},\n", e.avg_arena_bytes));
            out.push_str("      \"dec_op\": \"decode\",\n");
            out.push_str("      \"enc_op\": \"encode\",\n");
            out.push_str("      \"dec\": ");
            push_stats_json(&mut out, &e.dec);
            out.push_str(",\n      \"enc\": ");
            push_stats_json(&mut out, &e.enc);
            out.push_str("\n    }");
            if idx + 1 < entries.len() {
                out.push(',');
            }
            out.push('\n');
        }
        out.push_str("  }\n}\n");
        print!("{out}");
    }
}

#[allow(clippy::too_many_arguments)]
fn run_drilldown(
    args: &CliArgs,
    corpus: &[CorpusMsg],
    schedules: &[TrafficSchedule],
    corpus_to_dense: &[usize],
    prepared_dense: &mut [PreparedMsg<'_>],
    msg_arena_bytes: &[usize],
    decode_arena_mem: &mut [u8],
    scratch: &mut EncodeScratch,
    deep: bool,
) {
    let rounds = args.rounds.unwrap_or(DRILLDOWN_ROUNDS);
    let mut hits = vec![0usize; corpus.len()];
    if let Some(ref sc) = args.scene_filter {
        for sched in schedules {
            if sched.scene == *sc && sched.iface == "all_interfaces" {
                for &idx in &sched.indices {
                    hits[idx] += 1;
                }
            }
        }
    }

    let mut rows = Vec::new();
    for (idx, m) in corpus.iter().enumerate() {
        let slot = corpus_to_dense[idx];
        if slot == usize::MAX {
            continue;
        }
        if !args.should_run(&m.key) {
            continue;
        }
        let wire_len = m.wire_bytes.len();
        let dec = measure_adaptive(
            rounds,
            TARGET_DRILLDOWN_ROUND_NS,
            1,
            50_000,
            1,
            wire_len as f64,
            || {
                let mut arena = BumpArena::new(decode_arena_mem);
                let res = decode_msg(m.kind, black_box(m.wire()), &mut arena, deep);
                black_box(&res);
            },
        );
        // Fresh predictor per message for isolated measurement
        let mut pred = OpenTypeLenPredictor::new();
        let prep = &mut prepared_dense[slot];
        let enc = measure_adaptive(
            rounds,
            TARGET_DRILLDOWN_ROUND_NS,
            1,
            50_000,
            1,
            wire_len as f64,
            || {
                let out = encode_prepared(black_box(prep), scratch, &mut pred, deep);
                black_box(out.len());
                black_box(out.as_ptr());
            },
        );
        rows.push(DrilldownEntry {
            key: m.key.clone(),
            protocol: m.protocol.clone(),
            root_type: m.root_type.clone(),
            size_bucket: m.size_bucket.clone(),
            ue_profile: m.ue_profile.clone(),
            wire_bytes: wire_len,
            arena_bytes: msg_arena_bytes[idx],
            schedule_hits: hits[idx],
            dec,
            enc,
        });
    }

    if args.json_mode {
        let mut out = String::with_capacity(rows.len() * 640 + 256);
        out.push_str("{\n");
        out.push_str(&format!("  \"tier\": \"{}\",\n", json_escape(&args.tier)));
        out.push_str(&format!(
            "  \"backend\": \"{}\",\n",
            json_escape(vasn_simd::active_backend())
        ));
        out.push_str(&format!("  \"deep\": {},\n", if deep { "true" } else { "false" }));
        out.push_str(&format!("  \"rounds\": {},\n", rounds));
        match &args.scene_filter {
            Some(sc) => out.push_str(&format!("  \"scene\": \"{}\",\n", json_escape(sc))),
            None => out.push_str("  \"scene\": null,\n"),
        }
        out.push_str("  \"messages\": [\n");
        for (i, r) in rows.iter().enumerate() {
            out.push_str("    {\n");
            out.push_str(&format!("      \"key\": \"{}\",\n", json_escape(&r.key)));
            out.push_str(&format!("      \"protocol\": \"{}\",\n", json_escape(&r.protocol)));
            out.push_str(&format!("      \"root_type\": \"{}\",\n", json_escape(&r.root_type)));
            out.push_str(&format!("      \"size_bucket\": \"{}\",\n", json_escape(&r.size_bucket)));
            out.push_str(&format!("      \"ue_profile\": \"{}\",\n", json_escape(&r.ue_profile)));
            out.push_str(&format!("      \"wire_bytes\": {},\n", r.wire_bytes));
            out.push_str(&format!("      \"arena_bytes\": {},\n", r.arena_bytes));
            out.push_str(&format!("      \"schedule_hits\": {},\n", r.schedule_hits));
            out.push_str("      \"dec\": ");
            push_stats_json(&mut out, &r.dec);
            out.push_str(",\n      \"enc\": ");
            push_stats_json(&mut out, &r.enc);
            out.push_str("\n    }");
            if i + 1 < rows.len() {
                out.push(',');
            }
            out.push('\n');
        }
        out.push_str("  ]\n}\n");
        print!("{out}");
    } else {
        println!(
            "=== Message-Level Drilldown (tier={}, backend={}, deep={}, scene={:?}) ===",
            args.tier,
            vasn_simd::active_backend(),
            deep,
            args.scene_filter
        );
        println!(
            "{:<42} {:>6} {:>8} {:>5} | {:>10} {:>7} | {:>10} {:>7}",
            "Message Key", "Bytes", "ArenaKB", "Hits", "Dec ns", "DecGbps", "Enc ns", "EncGbps"
        );
        println!("{}", "-".repeat(110));
        for r in &rows {
            println!(
                "{:<42} {:>6} {:>8.1} {:>5} | {:>10.1} {:>7.2} | {:>10.1} {:>7.2}",
                r.key,
                r.wire_bytes,
                (r.arena_bytes as f64) / 1024.0,
                r.schedule_hits,
                r.dec.median_ns,
                r.dec.gbps,
                r.enc.median_ns,
                r.enc.gbps,
            );
        }
    }
}
