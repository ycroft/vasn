# `vasn` Performance Self-Evolution Protocol (`benches/EVOLVE_PROTOCOL.md`, v2)

> Authoritative runbook for autonomous and human-led performance optimization loops (`AGENTS.md §8.3`).
> Backed by the **v2 LTE Live-Traffic Baseline** (`schema_version = 2`, **35 canonical benchmarks** across full-channel LTE-RRC + flattened S1AP + flattened X2AP in out-of-the-box `table` & `auto` tiers + 11 `vasn-simd` microkernels).
> Top-down bottleneck discovery methodology: [`docs/perf-analysis-methodology.md`](../docs/perf-analysis-methodology.md).

---

## 1. Core Invariants

1. **Zero External Dependencies**: The entire harness (`bench_tier_driver.rs`, `bench_simd_driver.rs`, `asm_profile.py`, `evolve.py`) uses only Rust `std` + workspace crates and Python 3 stdlib.
2. **Out-of-the-Box Tiers Only (`table` & `auto`)**: Canonical baselines and Pareto gates evaluate strictly **`Pure Table` (`--unroll none`)** and **`Auto-Unroll` (`--unroll auto`)** — never hand-crafted `--hot` benchmark lists. (`--hot` remains an optional user-facing compiler feature outside the canonical baseline.)
3. **Isolated Builds, 64B Alignment & Host Pinning**: All benchmark builds execute under `/tmp/vasn_evolve_build/` (override via `VASN_EVOLVE_DIR` or `--build-dir`), producing separate `bench_{table,auto}_{swar,avx2}` and `bench_simd_{swar,avx2}` binaries compiled on `x86_64` with `-C llvm-args=-align-all-functions=6` (`addr_mod64 = 0`, preventing 64B DSB uop-cache alignment drift). All timed runs execute with ASLR disabled (`setarch <arch> -R`) and pinned via `taskset -c <quiet_cpu>` (`--pin-cpu auto` picks the non-CPU0 core with minimum hardware device IRQs + `steal`/`softirq`).
4. **Zero-Contamination Timing**: Live-traffic corpus loading, 16 MiB decode arena, 4×64 KiB scratch encode buffers, pre-flattened schedule slices, and pre-decoded encode inputs occur strictly **outside** timed loops. Timed encode loops perform **zero `.clone()` calls** and link zero `Clone` symbols (nested container slices are patched in place via 16-byte scoped slice writes). Each replay and drilldown message starts with a fresh `OpenTypeLenPredictor`.
5. **Bit-Exact Verification First**: Every active corpus message (`1 B .. 22,041 B`) verifies `decode -> encode == wire` (and SIMD kernels verify SWAR oracle equivalence) **before** timing begins.
6. **Statistical Rigor & Interleaved Sampling**: Adaptive cycle calibration (`>= 60 ms/round` & `>= 2 cycles` for replays; `~25 ms/round` for SIMD microkernels) + warmup + Linux OS-preemption & KVM-steal round discard (`nonvoluntary_ctxt_switches` + per-CPU `/proc/stat` `steal`) + **3 alternating interleaved passes × 7 rounds = 21 pooled samples** across `(SWAR, AVX2) × (table, auto)`, recording `median_ns`, `min_ns`, `max_ns`, `p5_ns`, `p95_ns`, `iqr_pct`, `pass_medians_ns`, `pass_spread_pct`, `preempted_rounds`, `mpps`, `gbps`, and `noisy = iqr_pct > 5.0`. Any noisy benchmark group triggers one fair interleaved retry (`--only`), retaining the lower-IQR group measurement.
7. **No Unverified Keeps**: Every `KEEP` decision requires passing all 4 gates below and recording the hypothesis, ASM diff, metrics delta, conformance status, and rationale in `docs/perf-ledger.md`.

---

## 2. The 4-Gate Self-Evolution Loop

### Gate 0 — Top-Down Evidence & Hypothesis Lock (`docs/perf-analysis-methodology.md`)
Before touching any source file:
1. Run `python3 benches/evolve.py top --scene lte_urban_macro --resume-build --keep-tmp` to rank **APER** (`--outer-only` S1AP/X2AP) and **UPER** (LTE-RRC Uu + inner UPER `full - outer`) TOP streams directly.
2. Run `python3 benches/evolve.py inspect --msg <key> --tier auto --op <dec|enc> [--outer-only] --resume-build --keep-tmp` to collect 4-way timing ratios, `vasn-tracer-cli` ASN.1 structure/span counts, `valgrind --tool=callgrind` loop-only deterministic function instruction shares, and `valgrind --tool=cachegrind --cache-sim=yes --branch-sim=yes` cache/branch statistics.
3. **Dual-Track + SIMD Hotspot Attribution (Mandatory)**: Partition measured hotspots explicitly into three tracks and rank purely by real end-to-end ROI:
   - **Hot code / runtime overhead** -> optimize instructions, spills, branches, bit-stream/Arena/Table-VM primitives;
   - **Hot `TableVm` dispatch / jump overhead** -> trace exact calling ASN.1 types and eliminate hot table dispatch via targeted `Auto-Unroll` / `CostModel` / structural specialization (an optimization need not speed up both `table` and `auto`, only strictly avoid regressing either);
   - **SIMD vectorization opportunities** -> continuously evaluate whether regular batches, bitmaps, fixed bit windows, unaligned bit copies, or IE-ID scans can be vectorized on `NEON`/`SVE`/`AVX2`/`AVX-512`.
4. Inspect `objdump -d` / `aarch64-linux-gnu-objdump -d` and `llvm-mca` (`sapphirerapids` & `neoverse-n2`) for the top 1–3 hot functions, verify cross-corpus coverage across all 126 streams to filter out narrow special cases, state a single falsifiable **Hypothesis**, lock `--target` and `--goal` (`latency` or `size`), and ensure a clean git working tree.

### Gate 1 — Primary Gain (Tiered Pareto Judge)
Evaluated by `python3 benches/evolve.py run`:
- **`--goal latency`**:
  - Targeted benchmark(s) on `--profile` (`avx2` default, `swar`, or `both`) must improve `median_ns` by **`>= 3.0%`**, and no targeted op may regress past the noise-aware guardrail.
- **`--goal size`**:
  - Targeted module's linked `.text` (`.T`) must shrink by **`>= 15.0%`**, **AND** all matching benchmarks for that module must have median latency delta **`<= +1.0%`**.

### Gate 2 — Noise-Aware Latency Guardrails & Strict Monotonic Non-Regression (`ab-gate`)
- **Rule (Mandatory Acceptance Gate)**: **Every optimization iteration must never be worse than the immediately preceding accepted version** across Decode & Encode, APER & UPER, and Auto & Table.
- **Gate 2a — Snapshot Guardrail**: Across both `AVX2+BMI2` and `SWAR`, no non-target tracked benchmark (`dec` or `enc` across all 35 keys) may regress by more than:
  ```text
  max(2.0%, 1.5 * max(baseline.iqr_pct, candidate.iqr_pct))
  ```
- **Gate 2b — Strict Monotonic Non-Regression A/B Gate (`evolve.py ab-gate` / `--ab-base-build`)**: Because cloud VM turbo/base frequency stepping can both inflate cross-snapshot IQR (masking real microarchitectural regressions) and create spurious single-run swings, every `KEEP` MUST pass a direct head-to-head comparison against the previous accepted build (`--ab-base-build <prev_build_dir>` or standalone `evolve.py ab-gate`):
  1. **Deterministic Loop-Only Callgrind Sentinels (`0.00%` clock noise)**: 12 canonical sentinels covering APER & UPER, heavy & short/mid streams, `auto` & `table`, and **both `dec` & `enc`** — every sentinel MUST satisfy `Ir Δ <= +0.5%` **and** `Dr+Dw Δ <= +0.5%` (catches register spills / extra callee-saved pushes even when macro `Ir` drops).
  2. **Same-Core Alternating Interleaved Wall-Clock A/B**: Alternating `[base, cand]` / `[cand, base]` passes on the same pinned quiet core (`setarch -R` + `taskset`) — no tracked replay op (`dec` or `enc`) may regress on both `median_ns` and `min_ns` beyond `+2.0%` (with 1 automatic rapid 5-pass confirmation retry).
  3. **Tracked Runtime ASM Frame/Push Audit**: Any stack-frame (`stack_frame_bytes`) or `callee_saved_pushes` growth in tracked hot runtime functions is surfaced in the verdict and must be investigated before `KEEP`.
- *(Binary `.text`/`.rodata` footprints are always measured and printed in `compare` / `asm_profile.py diff`, with no hard percentage cap blocking latency optimizations.)*

### Gate 3 — Full Cross-Arch & Adversarial Conformance Gate
Enabled by default (`--conformance`; use `--skip-conformance` **only** for rapid local prototyping, never before keeping a change):
1. `cargo test --workspace`
2. `cargo clippy --workspace --all-targets -- -D warnings`
3. `cargo test -p vasn-simd -p vasn-codec-aper -p vasn-codec-uper --target aarch64-unknown-linux-gnu` (`qemu-aarch64` NEON)
4. `RUSTFLAGS="-C target-feature=+sve" QEMU_CPU=max cargo test -p vasn-simd --target aarch64-unknown-linux-gnu` (`qemu-aarch64` SVE)
5. `python3 tests/tshark_harness/verify_tshark.py` (Wireshark `tshark` differential oracle)

Any conformance failure forces an immediate **`REVERT`**.

---

## 3. Exact CLI Commands

### Step 1: Capture or Refresh Canonical v2 Baseline (`table` + `auto`, 35 benchmarks)
```bash
python3 benches/evolve.py baseline --out benches/snapshots/baseline.json --keep-tmp
```

### Step 2: Top-Down APER/UPER Stream Ranking & Single-Stream Deep Inspection
```bash
# 1. Rank APER (--outer-only) & UPER (Uu + inner full-outer) TOP streams directly
python3 benches/evolve.py top --scene lte_urban_macro --resume-build --keep-tmp

# 2. Deep-inspect a single APER or UPER stream (timing ratios + tracer spans + callgrind + cachegrind)
python3 benches/evolve.py inspect --msg s1ap_init_ctx_setup_apple_flagship --tier auto --op dec --outer-only --resume-build --keep-tmp
python3 benches/evolve.py inspect --msg lte_rrc_ue_cap_info_apple_flagship --tier auto --op dec --resume-build --keep-tmp

# 3. Raw drilldown & regression diff
python3 benches/evolve.py drilldown --tier auto --scene lte_urban_macro --out /tmp/drill_base.json --resume-build --keep-tmp
python3 benches/evolve.py drilldown --tier auto --scene lte_urban_macro --compare /tmp/drill_base.json --resume-build --keep-tmp
```

### Step 3: Evaluate a Candidate Optimization (with Mandatory Strict A/B Non-Regression Gate)
```bash
# Latency-targeted iteration (full 4-gate + Gate 2b strict monotonic non-regression A/B)
python3 benches/evolve.py run \
  --target urban_macro_all_auto \
  --goal latency \
  --hypothesis "<concise isolated structural hypothesis>" \
  --baseline benches/snapshots/baseline.json \
  --ab-base-build /tmp/vasn_evolve_build_prev \
  --build-dir /tmp/vasn_evolve_build_cand \
  --keep-tmp \
  --out benches/snapshots/candidate.json

# Standalone strict monotonic non-regression A/B gate between two build dirs
python3 benches/evolve.py ab-gate \
  --base-build /tmp/vasn_evolve_build_prev \
  --cand-build /tmp/vasn_evolve_build_cand

# Size-targeted iteration (e.g., LTE-RRC Pure Table .text shrink)
python3 benches/evolve.py run \
  --target lte_rrc_table \
  --goal size \
  --hypothesis "<concise size hypothesis>" \
  --baseline benches/snapshots/baseline.json \
  --ab-base-build /tmp/vasn_evolve_build_prev \
  --out benches/snapshots/candidate.json
```

Exit codes of `evolve.py run` / `evolve.py ab-gate`:
- `0` -> **`KEEP` / `PASS`** (all gates passed)
- `2` -> **`REVERT` / `FAIL`** (one or more gates failed; exact reasons printed in Verdict JSON / report)

### Step 4: Side-by-Side Comparison & Ledger Logging
```bash
python3 benches/evolve.py compare benches/snapshots/baseline.json benches/snapshots/candidate.json --markdown
python3 benches/asm_profile.py diff benches/snapshots/baseline.json benches/snapshots/candidate.json --markdown

python3 benches/evolve.py append-ledger \
  --baseline benches/snapshots/baseline.json \
  --candidate benches/snapshots/candidate.json \
  --id 1 \
  --title "<Short Title>" \
  --target-pdu "<Target Scene / Crate>" \
  --hypothesis "<Hypothesis>" \
  --decision Keep \
  --notes "<Concise ASM & Pareto rationale>"
```
