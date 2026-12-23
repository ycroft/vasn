//! Per-tier zero-dependency LTE live-traffic benchmark driver (`benches/bench_tier_driver.rs`).
//!
//! Compiled once per `(tier, isa)` against three matching-tier generated crates:
//! `--extern lte_rrc=liblte_rrc_<tier>.rlib --extern s1ap=libs1ap_<tier>.rlib --extern x2ap=libx2ap_<tier>.rlib`
//! producing isolated binaries `bench_{table,auto,guided}_{swar,avx2}` with zero cross-tier
//! `mod 32` uop-cache alignment interference.
//!
//! Zero-contamination guarantee:
//! - File loading (`corpus.tsv` / `schedules.tsv`), 64-byte trailing wire padding,
//!   16 MiB reusable decode arena, 4x64 KiB encode scratch buffers, and 256 MiB persistent
//!   pre-decoded struct arena (`PreparedMsg`) are ALL initialized strictly BEFORE timing.
//! - Inside timed rounds: ZERO file I/O, ZERO heap allocation (`malloc`/`Vec::resize`), and
//!   ZERO extra buffer copies. Arena reset between packets is O(1) (`offset = 0`).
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
use std::path::PathBuf;
use std::time::Instant;

use vasn_codec_aper::{AsnOpt, BumpArena, OpenTypeLenPredictor};

/// Number of timed rounds for canonical replay benchmarks (`median_ns` = `p50`).
const ROUNDS: usize = 11;

/// Number of timed rounds for `--drilldown` per-message profiling.
const DRILLDOWN_ROUNDS: usize = 7;

/// IQR noise threshold (`(p75 - p25) / median * 100 > 5.0` flags the benchmark as noisy).
const NOISY_IQR_PCT: f64 = 5.0;

/// Target wall-clock time per timed round for adaptive cycle calibration (25 ms for replays).
const TARGET_REPLAY_ROUND_NS: f64 = 25_000_000.0;

/// Target wall-clock time per timed round in `--drilldown` mode (4 ms per message).
const TARGET_DRILLDOWN_ROUND_NS: f64 = 4_000_000.0;

/// Reusable per-message decode arena slab (16 MiB — generously accommodates 22 KB Apple EN-DC).
const DECODE_ARENA_BYTES: usize = 16 * 1024 * 1024;

/// Persistent arena holding pre-decoded structs for all active corpus messages (256 MiB virtual).
const PREP_ARENA_BYTES: usize = 256 * 1024 * 1024;

/// Scratch encode buffer capacity per nesting level (64 KiB — handles >=16 KiB X.691 fragmentation).
const ENCODE_BUF_BYTES: usize = 65_536;

/// Trailing zero-padding bytes appended to every wire buffer (outside `len`).
const WIRE_PAD_BYTES: usize = 64;

// ============================================================================
// 1. CLI & Statistics
// ============================================================================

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
    fn from_samples(samples: &mut [f64], wire_bytes: f64) -> Self {
        samples.sort_by(|a, b| a.total_cmp(b));
        let n = samples.len();
        let min_ns = samples[0];
        let max_ns = samples[n - 1];
        let median_ns = samples[n / 2];
        let p5_ns = percentile_sorted(samples, 0.05);
        let p25_ns = percentile_sorted(samples, 0.25);
        let p75_ns = percentile_sorted(samples, 0.75);
        let p95_ns = percentile_sorted(samples, 0.95);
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

/// Calibrates `round_cycles` strictly outside timing, warms up caches + `OpenTypeLenPredictor`,
/// then runs `rounds` timed rounds and returns exact per-operation statistics.
fn measure_adaptive<F: FnMut()>(
    rounds: usize,
    target_round_ns: f64,
    max_cycles: usize,
    ops_per_cycle: usize,
    wire_bytes_per_op: f64,
    mut body: F,
) -> TimingStats {
    // 1 priming call to train predictors & estimate single-cycle duration
    let t0 = Instant::now();
    body();
    let one_ns = (t0.elapsed().as_nanos() as f64).max(100.0);

    let round_cycles = ((target_round_ns / one_ns).round() as usize).clamp(1, max_cycles);
    let warmup_cycles = (round_cycles / 5).max(2).min(max_cycles);

    for _ in 0..warmup_cycles {
        body();
    }

    let denom = (round_cycles * ops_per_cycle) as f64;
    let mut samples = vec![0.0f64; rounds];
    for slot in &mut samples {
        let start = Instant::now();
        for _ in 0..round_cycles {
            body();
        }
        *slot = (start.elapsed().as_nanos() as f64) / denom;
    }

    TimingStats::from_samples(&mut samples, wire_bytes_per_op)
}

struct CliArgs {
    traffic_dir: PathBuf,
    tier: String,
    json_mode: bool,
    only_keys: Vec<String>,
    filter_substr: Option<String>,
    drilldown: bool,
    scene_filter: Option<String>,
    outer_only: bool,
}

impl CliArgs {
    fn parse() -> Self {
        let mut traffic_dir: Option<PathBuf> = None;
        let mut tier = "guided".to_owned();
        let mut json_mode = false;
        let mut only_keys = Vec::new();
        let mut filter_substr = None;
        let mut drilldown = false;
        let mut scene_filter = None;
        let mut outer_only = false;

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
                "--drilldown" => drilldown = true,
                "--scene" => scene_filter = args.next(),
                "--outer-only" => outer_only = true,
                "-h" | "--help" => {
                    eprintln!(
                        "Usage: bench_tier --traffic-dir <dir> --tier <table|auto|guided> \
                         [--json] [--only k1,k2] [--filter substr] [--drilldown] [--scene name] [--outer-only]"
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
            drilldown,
            scene_filter,
            outer_only,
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
    /// Pre-padded buffer (`wire.len() == wire_len + WIRE_PAD_BYTES`).
    padded_wire: Vec<u8>,
    wire_len: usize,
}

impl CorpusMsg {
    #[inline]
    fn wire(&self) -> &[u8] {
        &self.padded_wire[..self.wire_len]
    }
}

struct TrafficSchedule {
    scene: String,
    iface: String,
    indices: Vec<usize>,
}

fn decode_hex_padded(hex: &str) -> (Vec<u8>, usize) {
    let bytes = hex.as_bytes();
    assert!(bytes.len() % 2 == 0, "odd hex length");
    let n = bytes.len() / 2;
    let mut out = vec![0u8; n + WIRE_PAD_BYTES];
    for i in 0..n {
        let hi = hex_nibble(bytes[2 * i]);
        let lo = hex_nibble(bytes[2 * i + 1]);
        out[i] = (hi << 4) | lo;
    }
    (out, n)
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
        let (padded_wire, wire_len) = decode_hex_padded(cols[6]);
        out.push(CorpusMsg {
            key,
            protocol,
            root_type,
            size_bucket,
            ue_profile,
            kind,
            padded_wire,
            wire_len,
        });
    }
    out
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
// 3. Full-Depth Real-eNodeB Recursive Decode & Bottom-Up Encode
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

/// Decoded inner LTE-RRC container chain stored alongside its outer PDU for zero-alloc bottom-up encode.
enum InnerPayload<'a> {
    None,
    /// `UE-EUTRA-Capability` inside `UE-CapabilityRAT-ContainerList` (UL-DCCH or HandoverPrepInfo).
    EutraCap(&'a lte_rrc::UeEutraCapability<'a>),
    /// S1AP `id=74 UERadioCapability`: `UERadioAccessCapabilityInformation` -> `UECapabilityInformation` -> `UE-EUTRA-Capability`.
    S1UeRadioCap {
        radio_cap: &'a lte_rrc::UeRadioAccessCapabilityInformation<'a>,
        cap_info: &'a lte_rrc::UeCapabilityInformation<'a>,
        eutra_cap: Option<&'a lte_rrc::UeEutraCapability<'a>>,
    },
    /// S1AP `SourceeNB-ToTargeteNB-TransparentContainer` -> `HandoverPreparationInformation` -> `UE-EUTRA-Capability`.
    S1SrcToTgt {
        src_tgt: &'a s1ap::SourceeNbToTargeteNbTransparentContainer<'a>,
        ho_prep: &'a lte_rrc::HandoverPreparationInformation<'a>,
        eutra_cap: Option<&'a lte_rrc::UeEutraCapability<'a>>,
    },
    /// S1AP `TargeteNB-ToSourceeNB-TransparentContainer` -> `HandoverCommand` -> `DL-DCCH-Message`.
    S1TgtToSrc {
        tgt_src: &'a s1ap::TargeteNbToSourceeNbTransparentContainer<'a>,
        ho_cmd: &'a lte_rrc::HandoverCommand<'a>,
        dl_dcch: &'a lte_rrc::DlDcchMessage<'a>,
    },
    /// X2AP `rRC-Context` -> `HandoverPreparationInformation` -> `UE-EUTRA-Capability`.
    X2HoPrep {
        ho_prep: &'a lte_rrc::HandoverPreparationInformation<'a>,
        eutra_cap: Option<&'a lte_rrc::UeEutraCapability<'a>>,
    },
    /// X2AP `TargeteNBtoSourceeNBTransparentContainer` -> `HandoverCommand` -> `DL-DCCH-Message`.
    X2HoCmd {
        ho_cmd: &'a lte_rrc::HandoverCommand<'a>,
        dl_dcch: &'a lte_rrc::DlDcchMessage<'a>,
    },
}

enum OuterPdu<'a> {
    LteBcchBch(&'a lte_rrc::BcchBchMessage),
    LteBcchDlSch(&'a lte_rrc::BcchDlSchMessage<'a>),
    LtePcch(&'a lte_rrc::PcchMessage<'a>),
    LteUlCcch(&'a lte_rrc::UlCcchMessage<'a>),
    LteDlCcch(&'a lte_rrc::DlCcchMessage<'a>),
    LteUlDcch(&'a lte_rrc::UlDcchMessage<'a>),
    LteDlDcch(&'a lte_rrc::DlDcchMessage<'a>),
    LteUeEutraCap(&'a lte_rrc::UeEutraCapability<'a>),
    LteUeCapInfo(&'a lte_rrc::UeCapabilityInformation<'a>),
    LteUeRadioAccessCapInfo(&'a lte_rrc::UeRadioAccessCapabilityInformation<'a>),
    LteHoPrepInfo(&'a lte_rrc::HandoverPreparationInformation<'a>),
    LteHoCmd(&'a lte_rrc::HandoverCommand<'a>),
    S1ap(&'a s1ap::S1apPdu<'a>),
    X2ap(&'a x2ap::X2apPdu<'a>),
}

struct DecodedMsg<'a> {
    outer: OuterPdu<'a>,
    inner: InnerPayload<'a>,
}

#[inline]
fn decode_eutra_in_rat_list<'a>(
    list: &[lte_rrc::UeCapabilityRatContainer<'a>],
    arena: &mut BumpArena<'a>,
) -> Option<&'a lte_rrc::UeEutraCapability<'a>> {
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
) -> (&'a lte_rrc::HandoverPreparationInformation<'a>, Option<&'a lte_rrc::UeEutraCapability<'a>>) {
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
) -> (&'a lte_rrc::HandoverCommand<'a>, &'a lte_rrc::DlDcchMessage<'a>) {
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
) -> InnerPayload<'a> {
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
    InnerPayload::S1UeRadioCap { radio_cap, cap_info, eutra_cap }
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
            inner: InnerPayload::None,
        },
        MsgKind::LteBcchDlSch => DecodedMsg {
            outer: OuterPdu::LteBcchDlSch(lte_rrc::BcchDlSchMessage::decode_pdu(wire, arena).expect("decode BCCH-DL-SCH")),
            inner: InnerPayload::None,
        },
        MsgKind::LtePcch => DecodedMsg {
            outer: OuterPdu::LtePcch(lte_rrc::PcchMessage::decode_pdu(wire, arena).expect("decode PCCH")),
            inner: InnerPayload::None,
        },
        MsgKind::LteUlCcch => DecodedMsg {
            outer: OuterPdu::LteUlCcch(lte_rrc::UlCcchMessage::decode_pdu(wire, arena).expect("decode UL-CCCH")),
            inner: InnerPayload::None,
        },
        MsgKind::LteDlCcch => DecodedMsg {
            outer: OuterPdu::LteDlCcch(lte_rrc::DlCcchMessage::decode_pdu(wire, arena).expect("decode DL-CCCH")),
            inner: InnerPayload::None,
        },
        MsgKind::LteDlDcch => DecodedMsg {
            outer: OuterPdu::LteDlDcch(lte_rrc::DlDcchMessage::decode_pdu(wire, arena).expect("decode DL-DCCH")),
            inner: InnerPayload::None,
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
                                .map_or(InnerPayload::None, InnerPayload::EutraCap),
                            _ => InnerPayload::None,
                        }
                    }
                    _ => InnerPayload::None,
                }
            } else {
                InnerPayload::None
            };
            DecodedMsg { outer: OuterPdu::LteUlDcch(pdu), inner }
        }
        MsgKind::LteUeEutraCap => DecodedMsg {
            outer: OuterPdu::LteUeEutraCap(lte_rrc::UeEutraCapability::decode_pdu(wire, arena).expect("decode UE-EUTRA-Cap")),
            inner: InnerPayload::None,
        },
        MsgKind::LteUeCapInfo => DecodedMsg {
            outer: OuterPdu::LteUeCapInfo(lte_rrc::UeCapabilityInformation::decode_pdu(wire, arena).expect("decode UECapInfo")),
            inner: InnerPayload::None,
        },
        MsgKind::LteUeRadioAccessCapInfo => DecodedMsg {
            outer: OuterPdu::LteUeRadioAccessCapInfo(
                lte_rrc::UeRadioAccessCapabilityInformation::decode_pdu(wire, arena).expect("decode UERadioAccessCapInfo"),
            ),
            inner: InnerPayload::None,
        },
        MsgKind::LteHoPrepInfo => {
            let ho_prep = lte_rrc::HandoverPreparationInformation::decode_pdu(wire, arena).expect("decode HoPrepInfo");
            let inner = if deep {
                match &ho_prep.critical_extensions {
                    lte_rrc::HandoverPreparationInformationCriticalExtensions::C1(
                        lte_rrc::HandoverPreparationInformationCriticalExtensionsC1::HandoverPreparationInformationR8(r8),
                    ) => decode_eutra_in_rat_list(r8.ue_radio_access_capability_info, arena)
                        .map_or(InnerPayload::None, InnerPayload::EutraCap),
                    _ => InnerPayload::None,
                }
            } else {
                InnerPayload::None
            };
            DecodedMsg { outer: OuterPdu::LteHoPrepInfo(ho_prep), inner }
        }
        MsgKind::LteHoCmd => DecodedMsg {
            outer: OuterPdu::LteHoCmd(lte_rrc::HandoverCommand::decode_pdu(wire, arena).expect("decode HoCmd")),
            inner: InnerPayload::None,
        },
        MsgKind::S1apPdu => {
            let pdu = s1ap::S1apPdu::decode_pdu(wire, arena).expect("decode S1AP-PDU");
            let inner = if deep {
                match &*pdu {
                    s1ap::S1apPdu::InitiatingMessage(s1ap::InitiatingMessage::InitialContextSetupRequest(req)) => {
                        match req.ue_radio_capability {
                            AsnOpt::Some(cap_bytes) => decode_s1_ue_radio_cap_deep(cap_bytes, arena),
                            AsnOpt::None => InnerPayload::None,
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
                        InnerPayload::S1SrcToTgt { src_tgt, ho_prep, eutra_cap }
                    }
                    s1ap::S1apPdu::InitiatingMessage(s1ap::InitiatingMessage::HandoverRequest(req)) => {
                        let src_tgt = s1ap::SourceeNbToTargeteNbTransparentContainer::decode_pdu(
                            req.source_to_target_transparent_container,
                            arena,
                        )
                        .expect("decode S1AP SourceToTarget");
                        let (ho_prep, eutra_cap) = decode_ho_prep_deep(src_tgt.rrc_container, arena);
                        InnerPayload::S1SrcToTgt { src_tgt, ho_prep, eutra_cap }
                    }
                    s1ap::S1apPdu::SuccessfulOutcome(s1ap::SuccessfulOutcome::HandoverRequestAcknowledge(ack)) => {
                        let tgt_src = s1ap::TargeteNbToSourceeNbTransparentContainer::decode_pdu(
                            ack.target_to_source_transparent_container,
                            arena,
                        )
                        .expect("decode S1AP TargetToSource");
                        let (ho_cmd, dl_dcch) = decode_ho_cmd_deep(tgt_src.rrc_container, arena);
                        InnerPayload::S1TgtToSrc { tgt_src, ho_cmd, dl_dcch }
                    }
                    s1ap::S1apPdu::SuccessfulOutcome(s1ap::SuccessfulOutcome::HandoverCommand(cmd)) => {
                        let tgt_src = s1ap::TargeteNbToSourceeNbTransparentContainer::decode_pdu(
                            cmd.target_to_source_transparent_container,
                            arena,
                        )
                        .expect("decode S1AP TargetToSource");
                        let (ho_cmd, dl_dcch) = decode_ho_cmd_deep(tgt_src.rrc_container, arena);
                        InnerPayload::S1TgtToSrc { tgt_src, ho_cmd, dl_dcch }
                    }
                    _ => InnerPayload::None,
                }
            } else {
                InnerPayload::None
            };
            DecodedMsg { outer: OuterPdu::S1ap(pdu), inner }
        }
        MsgKind::X2apPdu => {
            let pdu = x2ap::X2apPdu::decode_pdu(wire, arena).expect("decode X2AP-PDU");
            let inner = if deep {
                match &*pdu {
                    x2ap::X2apPdu::InitiatingMessage(x2ap::InitiatingMessage::HandoverRequest(req)) => {
                        let (ho_prep, eutra_cap) = decode_ho_prep_deep(req.ue_context_information.rrc_context, arena);
                        InnerPayload::X2HoPrep { ho_prep, eutra_cap }
                    }
                    x2ap::X2apPdu::SuccessfulOutcome(x2ap::SuccessfulOutcome::HandoverRequestAcknowledge(ack)) => {
                        let (ho_cmd, dl_dcch) =
                            decode_ho_cmd_deep(ack.targete_n_bto_source_enb_transparent_container, arena);
                        InnerPayload::X2HoCmd { ho_cmd, dl_dcch }
                    }
                    _ => InnerPayload::None,
                }
            } else {
                InnerPayload::None
            };
            DecodedMsg { outer: OuterPdu::X2ap(pdu), inner }
        }
        MsgKind::UnsupportedNr => panic!("NR-RRC standalone message not supported by LTE driver"),
    }
}

/// Replaces the `RatType::Eutra` container slice in a small stack buffer (max 8 RATs per TS 36.331).
#[inline]
fn patch_rat_list<'b>(
    orig: &[lte_rrc::UeCapabilityRatContainer<'b>],
    eutra_bytes: &'b [u8],
    rat_buf: &mut [lte_rrc::UeCapabilityRatContainer<'b>; 8],
) -> usize {
    let n = orig.len();
    debug_assert!(n <= 8);
    for i in 0..n {
        let mut c = orig[i].clone();
        if c.rat_type == lte_rrc::RatType::Eutra {
            c.ue_capability_rat_container = eutra_bytes;
        }
        rat_buf[i] = c;
    }
    n
}

#[inline]
fn encode_ho_prep_with_eutra<'a, 'out>(
    ho_prep: &lte_rrc::HandoverPreparationInformation<'a>,
    eutra_cap: Option<&lte_rrc::UeEutraCapability<'a>>,
    buf_eutra: &mut [u8],
    buf_out: &'out mut [u8],
    pred: &mut OpenTypeLenPredictor,
) -> &'out [u8] {
    if let Some(cap) = eutra_cap {
        let eutra_bytes = cap.encode_pdu(buf_eutra, pred).expect("encode inner UE-EUTRA-Cap");
        let mut rat_buf = [
            lte_rrc::UeCapabilityRatContainer { rat_type: lte_rrc::RatType::Eutra, ue_capability_rat_container: &[] },
            lte_rrc::UeCapabilityRatContainer { rat_type: lte_rrc::RatType::Eutra, ue_capability_rat_container: &[] },
            lte_rrc::UeCapabilityRatContainer { rat_type: lte_rrc::RatType::Eutra, ue_capability_rat_container: &[] },
            lte_rrc::UeCapabilityRatContainer { rat_type: lte_rrc::RatType::Eutra, ue_capability_rat_container: &[] },
            lte_rrc::UeCapabilityRatContainer { rat_type: lte_rrc::RatType::Eutra, ue_capability_rat_container: &[] },
            lte_rrc::UeCapabilityRatContainer { rat_type: lte_rrc::RatType::Eutra, ue_capability_rat_container: &[] },
            lte_rrc::UeCapabilityRatContainer { rat_type: lte_rrc::RatType::Eutra, ue_capability_rat_container: &[] },
            lte_rrc::UeCapabilityRatContainer { rat_type: lte_rrc::RatType::Eutra, ue_capability_rat_container: &[] },
        ];
        if let lte_rrc::HandoverPreparationInformationCriticalExtensions::C1(
            lte_rrc::HandoverPreparationInformationCriticalExtensionsC1::HandoverPreparationInformationR8(r8),
        ) = &ho_prep.critical_extensions
        {
            let n = patch_rat_list(r8.ue_radio_access_capability_info, eutra_bytes, &mut rat_buf);
            let mut r8_c = r8.clone();
            r8_c.ue_radio_access_capability_info = &rat_buf[..n];
            let patched = lte_rrc::HandoverPreparationInformation {
                critical_extensions: lte_rrc::HandoverPreparationInformationCriticalExtensions::C1(
                    lte_rrc::HandoverPreparationInformationCriticalExtensionsC1::HandoverPreparationInformationR8(r8_c),
                ),
            };
            return patched.encode_pdu(buf_out, pred).expect("encode patched HandoverPreparationInformation");
        }
    }
    ho_prep.encode_pdu(buf_out, pred).expect("encode HandoverPreparationInformation")
}

#[inline]
fn encode_ho_cmd_with_dldcch<'a, 'out>(
    ho_cmd: &lte_rrc::HandoverCommand<'a>,
    dl_dcch: &lte_rrc::DlDcchMessage<'a>,
    buf_dl: &mut [u8],
    buf_out: &'out mut [u8],
    pred: &mut OpenTypeLenPredictor,
) -> &'out [u8] {
    let dl_bytes = dl_dcch.encode_pdu(buf_dl, pred).expect("encode inner HandoverCommand DL-DCCH");
    if let lte_rrc::HandoverCommandCriticalExtensions::C1(
        lte_rrc::HandoverCommandCriticalExtensionsC1::HandoverCommandR8(r8),
    ) = &ho_cmd.critical_extensions
    {
        let mut r8_c = r8.clone();
        r8_c.handover_command_message = dl_bytes;
        let patched = lte_rrc::HandoverCommand {
            critical_extensions: lte_rrc::HandoverCommandCriticalExtensions::C1(
                lte_rrc::HandoverCommandCriticalExtensionsC1::HandoverCommandR8(r8_c),
            ),
        };
        return patched.encode_pdu(buf_out, pred).expect("encode patched HandoverCommand");
    }
    ho_cmd.encode_pdu(buf_out, pred).expect("encode HandoverCommand")
}

#[inline]
fn encode_s1_ue_radio_cap<'a, 'out>(
    radio_cap: &lte_rrc::UeRadioAccessCapabilityInformation<'a>,
    cap_info: &lte_rrc::UeCapabilityInformation<'a>,
    eutra_cap: Option<&lte_rrc::UeEutraCapability<'a>>,
    buf_l3: &mut [u8],
    buf_l2: &mut [u8],
    buf_l1: &'out mut [u8],
    pred: &mut OpenTypeLenPredictor,
) -> &'out [u8] {
    let cap_info_bytes = if let Some(cap) = eutra_cap {
        let eutra_bytes = cap.encode_pdu(buf_l3, pred).expect("encode inner UE-EUTRA-Cap");
        let mut rat_buf = [
            lte_rrc::UeCapabilityRatContainer { rat_type: lte_rrc::RatType::Eutra, ue_capability_rat_container: &[] },
            lte_rrc::UeCapabilityRatContainer { rat_type: lte_rrc::RatType::Eutra, ue_capability_rat_container: &[] },
            lte_rrc::UeCapabilityRatContainer { rat_type: lte_rrc::RatType::Eutra, ue_capability_rat_container: &[] },
            lte_rrc::UeCapabilityRatContainer { rat_type: lte_rrc::RatType::Eutra, ue_capability_rat_container: &[] },
            lte_rrc::UeCapabilityRatContainer { rat_type: lte_rrc::RatType::Eutra, ue_capability_rat_container: &[] },
            lte_rrc::UeCapabilityRatContainer { rat_type: lte_rrc::RatType::Eutra, ue_capability_rat_container: &[] },
            lte_rrc::UeCapabilityRatContainer { rat_type: lte_rrc::RatType::Eutra, ue_capability_rat_container: &[] },
            lte_rrc::UeCapabilityRatContainer { rat_type: lte_rrc::RatType::Eutra, ue_capability_rat_container: &[] },
        ];
        if let lte_rrc::UeCapabilityInformationCriticalExtensions::C1(
            lte_rrc::UeCapabilityInformationCriticalExtensionsC1::UeCapabilityInformationR8(r8),
        ) = &cap_info.critical_extensions
        {
            let n = patch_rat_list(r8.ue_capability_rat_container_list, eutra_bytes, &mut rat_buf);
            let mut r8_c = r8.clone();
            r8_c.ue_capability_rat_container_list = &rat_buf[..n];
            let patched_info = lte_rrc::UeCapabilityInformation {
                rrc_transaction_identifier: cap_info.rrc_transaction_identifier,
                critical_extensions: lte_rrc::UeCapabilityInformationCriticalExtensions::C1(
                    lte_rrc::UeCapabilityInformationCriticalExtensionsC1::UeCapabilityInformationR8(r8_c),
                ),
            };
            patched_info.encode_pdu(buf_l2, pred).expect("encode UECapabilityInformation")
        } else {
            cap_info.encode_pdu(buf_l2, pred).expect("encode UECapabilityInformation")
        }
    } else {
        cap_info.encode_pdu(buf_l2, pred).expect("encode UECapabilityInformation")
    };

    if let lte_rrc::UeRadioAccessCapabilityInformationCriticalExtensions::C1(
        lte_rrc::UeRadioAccessCapabilityInformationCriticalExtensionsC1::UeRadioAccessCapabilityInformationR8(r8),
    ) = &radio_cap.critical_extensions
    {
        let mut r8_c = r8.clone();
        r8_c.ue_radio_access_capability_info = cap_info_bytes;
        let patched_radio = lte_rrc::UeRadioAccessCapabilityInformation {
            critical_extensions: lte_rrc::UeRadioAccessCapabilityInformationCriticalExtensions::C1(
                lte_rrc::UeRadioAccessCapabilityInformationCriticalExtensionsC1::UeRadioAccessCapabilityInformationR8(r8_c),
            ),
        };
        return patched_radio.encode_pdu(buf_l1, pred).expect("encode UERadioAccessCapabilityInformation");
    }
    radio_cap.encode_pdu(buf_l1, pred).expect("encode UERadioAccessCapabilityInformation")
}

/// Bottom-up zero-allocation encoding of a pre-decoded message into `scratch.buf_outer`.
#[inline]
fn encode_msg<'s>(
    msg: &DecodedMsg<'_>,
    scratch: &'s mut EncodeScratch,
    pred: &mut OpenTypeLenPredictor,
    deep: bool,
) -> &'s [u8] {
    if !deep {
        return match msg.outer {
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

    match (&msg.outer, &msg.inner) {
        (OuterPdu::LteUlDcch(pdu), InnerPayload::EutraCap(cap)) => {
            let eutra_bytes = cap.encode_pdu(&mut scratch.buf_l3, pred).expect("enc UE-EUTRA-Cap");
            let mut rat_buf = [
                lte_rrc::UeCapabilityRatContainer { rat_type: lte_rrc::RatType::Eutra, ue_capability_rat_container: &[] },
                lte_rrc::UeCapabilityRatContainer { rat_type: lte_rrc::RatType::Eutra, ue_capability_rat_container: &[] },
                lte_rrc::UeCapabilityRatContainer { rat_type: lte_rrc::RatType::Eutra, ue_capability_rat_container: &[] },
                lte_rrc::UeCapabilityRatContainer { rat_type: lte_rrc::RatType::Eutra, ue_capability_rat_container: &[] },
                lte_rrc::UeCapabilityRatContainer { rat_type: lte_rrc::RatType::Eutra, ue_capability_rat_container: &[] },
                lte_rrc::UeCapabilityRatContainer { rat_type: lte_rrc::RatType::Eutra, ue_capability_rat_container: &[] },
                lte_rrc::UeCapabilityRatContainer { rat_type: lte_rrc::RatType::Eutra, ue_capability_rat_container: &[] },
                lte_rrc::UeCapabilityRatContainer { rat_type: lte_rrc::RatType::Eutra, ue_capability_rat_container: &[] },
            ];
            if let lte_rrc::UlDcchMessageType::C1(lte_rrc::UlDcchMessageTypeC1::UeCapabilityInformation(info)) = &pdu.message {
                if let lte_rrc::UeCapabilityInformationCriticalExtensions::C1(
                    lte_rrc::UeCapabilityInformationCriticalExtensionsC1::UeCapabilityInformationR8(r8),
                ) = &info.critical_extensions
                {
                    let n = patch_rat_list(r8.ue_capability_rat_container_list, eutra_bytes, &mut rat_buf);
                    let mut r8_c = r8.clone();
                    r8_c.ue_capability_rat_container_list = &rat_buf[..n];
                    let patched = lte_rrc::UlDcchMessage {
                        message: lte_rrc::UlDcchMessageType::C1(
                            lte_rrc::UlDcchMessageTypeC1::UeCapabilityInformation(
                                lte_rrc::UeCapabilityInformation {
                                    rrc_transaction_identifier: info.rrc_transaction_identifier,
                                    critical_extensions: lte_rrc::UeCapabilityInformationCriticalExtensions::C1(
                                        lte_rrc::UeCapabilityInformationCriticalExtensionsC1::UeCapabilityInformationR8(r8_c),
                                    ),
                                },
                            ),
                        ),
                    };
                    return patched.encode_pdu(&mut scratch.buf_outer, pred).expect("enc UL-DCCH");
                }
            }
            pdu.encode_pdu(&mut scratch.buf_outer, pred).expect("enc UL-DCCH")
        }
        (OuterPdu::LteHoPrepInfo(ho_prep), InnerPayload::EutraCap(cap)) => {
            encode_ho_prep_with_eutra(ho_prep, Some(cap), &mut scratch.buf_l3, &mut scratch.buf_outer, pred)
        }
        (OuterPdu::S1ap(pdu), InnerPayload::S1UeRadioCap { radio_cap, cap_info, eutra_cap }) => {
            let s1_cap_bytes = encode_s1_ue_radio_cap(
                radio_cap,
                cap_info,
                *eutra_cap,
                &mut scratch.buf_l3,
                &mut scratch.buf_l2,
                &mut scratch.buf_l1,
                pred,
            );
            match *pdu {
                s1ap::S1apPdu::InitiatingMessage(s1ap::InitiatingMessage::InitialContextSetupRequest(req)) => {
                    let mut req_c = (*req).clone();
                    req_c.ue_radio_capability = AsnOpt::some(s1_cap_bytes);
                    let outer = s1ap::S1apPdu::InitiatingMessage(
                        s1ap::InitiatingMessage::InitialContextSetupRequest(&req_c),
                    );
                    outer.encode_pdu(&mut scratch.buf_outer, pred).expect("enc S1AP InitCtxSetup")
                }
                s1ap::S1apPdu::InitiatingMessage(s1ap::InitiatingMessage::UeCapabilityInfoIndication(ind)) => {
                    let mut ind_c = (*ind).clone();
                    ind_c.ue_radio_capability = s1_cap_bytes;
                    let outer = s1ap::S1apPdu::InitiatingMessage(
                        s1ap::InitiatingMessage::UeCapabilityInfoIndication(&ind_c),
                    );
                    outer.encode_pdu(&mut scratch.buf_outer, pred).expect("enc S1AP UECapInfoInd")
                }
                _ => pdu.encode_pdu(&mut scratch.buf_outer, pred).expect("enc S1AP"),
            }
        }
        (OuterPdu::S1ap(pdu), InnerPayload::S1SrcToTgt { src_tgt, ho_prep, eutra_cap }) => {
            let ho_prep_bytes = encode_ho_prep_with_eutra(
                ho_prep,
                *eutra_cap,
                &mut scratch.buf_l3,
                &mut scratch.buf_l2,
                pred,
            );
            let mut st_c = (*src_tgt).clone();
            st_c.rrc_container = ho_prep_bytes;
            let src_tgt_bytes = st_c.encode_pdu(&mut scratch.buf_l1, pred).expect("enc S1AP SourceToTarget");
            match *pdu {
                s1ap::S1apPdu::InitiatingMessage(s1ap::InitiatingMessage::HandoverRequired(req)) => {
                    let mut req_c = (*req).clone();
                    req_c.source_to_target_transparent_container = src_tgt_bytes;
                    let outer = s1ap::S1apPdu::InitiatingMessage(s1ap::InitiatingMessage::HandoverRequired(&req_c));
                    outer.encode_pdu(&mut scratch.buf_outer, pred).expect("enc S1AP HORequired")
                }
                s1ap::S1apPdu::InitiatingMessage(s1ap::InitiatingMessage::HandoverRequest(req)) => {
                    let mut req_c = (*req).clone();
                    req_c.source_to_target_transparent_container = src_tgt_bytes;
                    let outer = s1ap::S1apPdu::InitiatingMessage(s1ap::InitiatingMessage::HandoverRequest(&req_c));
                    outer.encode_pdu(&mut scratch.buf_outer, pred).expect("enc S1AP HORequest")
                }
                _ => pdu.encode_pdu(&mut scratch.buf_outer, pred).expect("enc S1AP"),
            }
        }
        (OuterPdu::S1ap(pdu), InnerPayload::S1TgtToSrc { tgt_src, ho_cmd, dl_dcch }) => {
            let ho_cmd_bytes = encode_ho_cmd_with_dldcch(ho_cmd, dl_dcch, &mut scratch.buf_l3, &mut scratch.buf_l2, pred);
            let mut ts_c = (*tgt_src).clone();
            ts_c.rrc_container = ho_cmd_bytes;
            let tgt_src_bytes = ts_c.encode_pdu(&mut scratch.buf_l1, pred).expect("enc S1AP TargetToSource");
            match *pdu {
                s1ap::S1apPdu::SuccessfulOutcome(s1ap::SuccessfulOutcome::HandoverRequestAcknowledge(ack)) => {
                    let mut ack_c = (*ack).clone();
                    ack_c.target_to_source_transparent_container = tgt_src_bytes;
                    let outer = s1ap::S1apPdu::SuccessfulOutcome(
                        s1ap::SuccessfulOutcome::HandoverRequestAcknowledge(&ack_c),
                    );
                    outer.encode_pdu(&mut scratch.buf_outer, pred).expect("enc S1AP HOReqAck")
                }
                s1ap::S1apPdu::SuccessfulOutcome(s1ap::SuccessfulOutcome::HandoverCommand(cmd)) => {
                    let mut cmd_c = (*cmd).clone();
                    cmd_c.target_to_source_transparent_container = tgt_src_bytes;
                    let outer = s1ap::S1apPdu::SuccessfulOutcome(s1ap::SuccessfulOutcome::HandoverCommand(&cmd_c));
                    outer.encode_pdu(&mut scratch.buf_outer, pred).expect("enc S1AP HOCommand")
                }
                _ => pdu.encode_pdu(&mut scratch.buf_outer, pred).expect("enc S1AP"),
            }
        }
        (OuterPdu::X2ap(pdu), InnerPayload::X2HoPrep { ho_prep, eutra_cap }) => {
            let ho_prep_bytes = encode_ho_prep_with_eutra(
                ho_prep,
                *eutra_cap,
                &mut scratch.buf_l3,
                &mut scratch.buf_l1,
                pred,
            );
            match *pdu {
                x2ap::X2apPdu::InitiatingMessage(x2ap::InitiatingMessage::HandoverRequest(req)) => {
                    let mut req_c = (*req).clone();
                    req_c.ue_context_information.rrc_context = ho_prep_bytes;
                    let outer = x2ap::X2apPdu::InitiatingMessage(x2ap::InitiatingMessage::HandoverRequest(&req_c));
                    outer.encode_pdu(&mut scratch.buf_outer, pred).expect("enc X2AP HOReq")
                }
                _ => pdu.encode_pdu(&mut scratch.buf_outer, pred).expect("enc X2AP"),
            }
        }
        (OuterPdu::X2ap(pdu), InnerPayload::X2HoCmd { ho_cmd, dl_dcch }) => {
            let ho_cmd_bytes = encode_ho_cmd_with_dldcch(ho_cmd, dl_dcch, &mut scratch.buf_l3, &mut scratch.buf_l1, pred);
            match *pdu {
                x2ap::X2apPdu::SuccessfulOutcome(x2ap::SuccessfulOutcome::HandoverRequestAcknowledge(ack)) => {
                    let mut ack_c = (*ack).clone();
                    ack_c.targete_n_bto_source_enb_transparent_container = ho_cmd_bytes;
                    let outer = x2ap::X2apPdu::SuccessfulOutcome(
                        x2ap::SuccessfulOutcome::HandoverRequestAcknowledge(&ack_c),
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
// 4. JSON Output Helpers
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

fn push_stats_json(out: &mut String, s: TimingStats) {
    out.push_str(&format!(
        "{{\"median_ns\": {:.4}, \"min_ns\": {:.4}, \"max_ns\": {:.4}, \"p5_ns\": {:.4}, \"p95_ns\": {:.4}, \"iqr_pct\": {:.4}, \"mpps\": {:.4}, \"gbps\": {:.4}, \"noisy\": {}}}",
        s.median_ns, s.min_ns, s.max_ns, s.p5_ns, s.p95_ns, s.iqr_pct, s.mpps, s.gbps,
        if s.noisy { "true" } else { "false" }
    ));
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
// 5. Main Execution (Replay Mode & Drilldown Mode)
// ============================================================================

fn main() {
    let args = CliArgs::parse();
    let corpus = load_corpus_tsv(&args.traffic_dir.join("corpus.tsv"));
    let schedules = load_schedules_tsv(&args.traffic_dir.join("schedules.tsv"));
    let deep = !args.outer_only;

    // Pre-allocate all reusable slabs strictly outside timed regions
    let mut decode_arena_mem = vec![0u8; DECODE_ARENA_BYTES];
    let mut prep_arena_mem = vec![0u8; PREP_ARENA_BYTES];
    let mut scratch = EncodeScratch::new();
    let mut pred = OpenTypeLenPredictor::new();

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

    // Pre-timing verification + BumpArena measurement + persistent pre-decode into `prep_arena`
    let mut msg_arena_bytes = vec![0usize; corpus.len()];
    let mut prepared: Vec<Option<DecodedMsg<'_>>> = Vec::with_capacity(corpus.len());
    let mut prep_arena = BumpArena::new(&mut prep_arena_mem);

    for (idx, m) in corpus.iter().enumerate() {
        if !active_mask[idx] || m.kind == MsgKind::UnsupportedNr {
            prepared.push(None);
            continue;
        }
        // 1. Measure exact single-message decode arena usage & verify bit-exact roundtrip
        {
            let mut verify_arena = BumpArena::new(&mut decode_arena_mem);
            let dec = decode_msg(m.kind, m.wire(), &mut verify_arena, deep);
            msg_arena_bytes[idx] = verify_arena.used();
            let reenc = encode_msg(&dec, &mut scratch, &mut pred, deep);
            assert_eq!(
                reenc,
                m.wire(),
                "bit-exact roundtrip mismatch for {} (deep={}, tier={})",
                m.key,
                deep,
                args.tier
            );
        }
        // 2. Decode into persistent `prep_arena` for zero-allocation encode timing
        let prep_dec = decode_msg(m.kind, m.wire(), &mut prep_arena, deep);
        prepared.push(Some(prep_dec));
    }

    if args.drilldown {
        run_drilldown(
            &args,
            &corpus,
            &schedules,
            &prepared,
            &msg_arena_bytes,
            &mut decode_arena_mem,
            &mut scratch,
            &mut pred,
            deep,
        );
    } else {
        run_replays(
            &args,
            &corpus,
            &schedules,
            &prepared,
            &msg_arena_bytes,
            &mut decode_arena_mem,
            &mut scratch,
            &mut pred,
            deep,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn run_replays(
    args: &CliArgs,
    corpus: &[CorpusMsg],
    schedules: &[TrafficSchedule],
    prepared: &[Option<DecodedMsg<'_>>],
    msg_arena_bytes: &[usize],
    decode_arena_mem: &mut [u8],
    scratch: &mut EncodeScratch,
    pred: &mut OpenTypeLenPredictor,
    deep: bool,
) {
    let mut entries = Vec::new();
    if !args.json_mode {
        println!(
            "=== vasn LTE Live-Traffic Benchmark (tier={}, backend={}, deep={}, rounds={}) ===",
            args.tier,
            vasn_simd::active_backend(),
            deep,
            ROUNDS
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
        let total_wire_bytes: usize = sched.indices.iter().map(|&i| corpus[i].wire_len).sum();
        let avg_wire_bytes = (total_wire_bytes as f64) / (n_ops as f64);
        let peak_arena = sched.indices.iter().map(|&i| msg_arena_bytes[i]).max().unwrap_or(0);
        let sum_arena: usize = sched.indices.iter().map(|&i| msg_arena_bytes[i]).sum();
        let avg_arena = (sum_arena as f64) / (n_ops as f64);

        let dec_stats = measure_adaptive(
            ROUNDS,
            TARGET_REPLAY_ROUND_NS,
            200,
            n_ops,
            avg_wire_bytes,
            || {
                for &idx in &sched.indices {
                    let m = &corpus[idx];
                    let mut arena = BumpArena::new(decode_arena_mem);
                    let res = decode_msg(m.kind, black_box(m.wire()), &mut arena, deep);
                    black_box(&res);
                }
            },
        );

        let enc_stats = measure_adaptive(
            ROUNDS,
            TARGET_REPLAY_ROUND_NS,
            200,
            n_ops,
            avg_wire_bytes,
            || {
                for &idx in &sched.indices {
                    let msg = prepared[idx].as_ref().expect("pre-decoded msg");
                    let out = encode_msg(black_box(msg), scratch, pred, deep);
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
        let mut out = String::with_capacity(entries.len() * 640 + 256);
        out.push_str("{\n");
        out.push_str(&format!("  \"tier\": \"{}\",\n", json_escape(&args.tier)));
        out.push_str(&format!(
            "  \"backend\": \"{}\",\n",
            json_escape(vasn_simd::active_backend())
        ));
        out.push_str(&format!("  \"deep\": {},\n", if deep { "true" } else { "false" }));
        out.push_str(&format!("  \"rounds\": {},\n", ROUNDS));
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
            push_stats_json(&mut out, e.dec);
            out.push_str(",\n      \"enc\": ");
            push_stats_json(&mut out, e.enc);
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
    prepared: &[Option<DecodedMsg<'_>>],
    msg_arena_bytes: &[usize],
    decode_arena_mem: &mut [u8],
    scratch: &mut EncodeScratch,
    pred: &mut OpenTypeLenPredictor,
    deep: bool,
) {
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
        let Some(ref prep) = prepared[idx] else {
            continue;
        };
        if !args.should_run(&m.key) {
            continue;
        }
        let dec = measure_adaptive(
            DRILLDOWN_ROUNDS,
            TARGET_DRILLDOWN_ROUND_NS,
            50_000,
            1,
            m.wire_len as f64,
            || {
                let mut arena = BumpArena::new(decode_arena_mem);
                let res = decode_msg(m.kind, black_box(m.wire()), &mut arena, deep);
                black_box(&res);
            },
        );
        let enc = measure_adaptive(
            DRILLDOWN_ROUNDS,
            TARGET_DRILLDOWN_ROUND_NS,
            50_000,
            1,
            m.wire_len as f64,
            || {
                let out = encode_msg(black_box(prep), scratch, pred, deep);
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
            wire_bytes: m.wire_len,
            arena_bytes: msg_arena_bytes[idx],
            schedule_hits: hits[idx],
            dec,
            enc,
        });
    }

    if args.json_mode {
        let mut out = String::with_capacity(rows.len() * 512 + 256);
        out.push_str("{\n");
        out.push_str(&format!("  \"tier\": \"{}\",\n", json_escape(&args.tier)));
        out.push_str(&format!(
            "  \"backend\": \"{}\",\n",
            json_escape(vasn_simd::active_backend())
        ));
        out.push_str(&format!("  \"deep\": {},\n", if deep { "true" } else { "false" }));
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
            push_stats_json(&mut out, r.dec);
            out.push_str(",\n      \"enc\": ");
            push_stats_json(&mut out, r.enc);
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
