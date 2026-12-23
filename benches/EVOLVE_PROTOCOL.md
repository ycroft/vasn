# `vasn` Performance Self-Evolution Protocol (`benches/EVOLVE_PROTOCOL.md`, v2)

> Authoritative runbook for autonomous and human-led performance optimization loops (`AGENTS.md §8.3`).
> Backed by the **v2 LTE Live-Traffic Baseline** (`schema_version = 2`, 47 canonical benchmarks across full-channel LTE-RRC + flattened S1AP + flattened X2AP + 11 `vasn-simd` microkernels).

---

## 1. Core Invariants

1. **Zero External Dependencies**: The entire harness (`bench_tier_driver.rs`, `bench_simd_driver.rs`, `asm_profile.py`, `evolve.py`) uses only Rust `std` + workspace runtime/generated crates and Python 3 stdlib.
2. **Isolated Builds & Per-Tier Binaries**: All benchmark builds execute under `/tmp/vasn_evolve_build/` (override via `VASN_EVOLVE_DIR` or `--build-dir`), producing separate `bench_{table,auto,guided}_{swar,avx2}` and `bench_simd_{swar,avx2}` binaries to prevent cross-tier `mod 32` uop-cache alignment jitter.
3. **Zero-Contamination Timing**: Live-traffic corpus loading, 64-byte wire padding, 16 MiB decode arena allocation, 4×64 KiB scratch encode buffers, and pre-decoding of encode inputs occur strictly **outside** timed loops.
4. **Bit-Exact Verification First**: Every active corpus message (`1 B .. 22,041 B`) verifies `decode_deep -> encode_deep == wire` (and SIMD kernels verify SWAR oracle equivalence) **before** timing begins.
5. **Statistical Rigor**: Adaptive cycle calibration (`~25 ms/round`) + warmup + **11 timed rounds**, recording `median_ns`, `min_ns`, `max_ns`, `p5_ns`, `p95_ns`, `iqr_pct`, `mpps`, `gbps`, `noisy = iqr_pct > 5.0`, plus observational `peak_arena_bytes` & `avg_arena_bytes`. Noisy benchmarks retry once automatically (`--only`), retaining the lower-IQR measurement.
6. **No Unverified Keeps**: Every `KEEP` decision requires passing all 4 gates below and recording the hypothesis, ASM diff, metrics delta, conformance status, and rationale in `docs/perf-ledger.md`.

---

## 2. The 4-Gate Self-Evolution Loop

### Gate 0 — Hypothesis & Target Lock
Before touching any source file:
1. Inspect `benches/snapshots/baseline.json` (and run `evolve.py drilldown --tier guided --scene lte_urban_macro` to identify the exact message IDs dominating weighted CPU time, plus `asm_profile.py` hot-function frames).
2. State a single, falsifiable **Hypothesis** targeting one concrete bottleneck (e.g., `UE-EUTRA-Capability` deep UPER decoding, X.691 `>= 16,384 B` `fragment_open_type_*_cold`, `OpenTypeLenPredictor` hysteresis across `128 B`, flattened APER `ProtocolIE` dispatch, or `vasn-simd` kernel throughput).
3. Lock the exact `--target` (`bench_key`, prefix, or crate module like `s1ap_guided`, `lte_rrc_table`) and `--goal` (`latency` or `size`).
4. Ensure git working tree is clean so `REVERT` is atomic.

### Gate 1 — Primary Gain (Tiered Pareto Judge)
Evaluated by `python3 benches/evolve.py run`:
- **`--goal latency`**:
  - Targeted benchmark(s) on `--profile` (`avx2` default, `swar`, or `both`) must improve `median_ns` by **`>= 3.0%`**, and no targeted op may regress past the noise-aware guardrail.
- **`--goal size`**:
  - Targeted module's linked `.text` (`.T`) must shrink by **`>= 15.0%`**, **AND** all matching benchmarks for that module must have median latency delta **`<= +1.0%`**.

### Gate 2 — Noise-Aware & 3-Stack Footprint Guardrails
- **Non-target Latency Guardrail**: Across both `AVX2+BMI2` and `SWAR`, no non-target tracked benchmark (`dec` or `enc` across all 47 keys) may regress by more than:
  ```text
  max(2.0%, 1.5 * max(baseline.iqr_pct, candidate.iqr_pct))
  ```
- **3-Stack Guided Binary Footprint Guardrail**: Linked `.text + .rodata` (`total`) of **each** production `guided` crate (`lte_rrc_guided`, `s1ap_guided`, `x2ap_guided`) must not grow by more than **`+5.0%`**.

### Gate 3 — Full Cross-Arch & Adversarial Conformance Gate
Enabled by default (`--conformance`; use `--skip-conformance` **only** for rapid local prototyping, never before keeping a change):
1. `cargo test --workspace`
2. `cargo clippy --workspace --all-targets -- -D warnings`
3. `cargo test -p vasn-simd -p vasn-codec-aper -p vasn-codec-uper --target aarch64-unknown-linux-gnu` (`qemu-aarch64` NEON)
4. `RUSTFLAGS="-C target-feature=+sve" QEMU_CPU=max cargo test -p vasn-simd --target aarch64-unknown-linux-gnu` (`qemu-aarch64` SVE)
5. `python3 tests/tshark_harness/verify_tshark.py` (Wireshark `tshark` differential oracle)

On hosts without `aarch64-unknown-linux-gnu` / `qemu-aarch64`, pass `--allow-missing-aarch64` explicitly to allow steps 3–4 to be flagged as skipped rather than blocking local runs (still required before final release/merge). Any actual test failure forces an immediate **`REVERT`**.

---

## 3. Exact CLI Commands

### Step 1: Capture or Refresh Canonical v2 Baseline
```bash
python3 benches/evolve.py baseline --out benches/snapshots/baseline.json
```

### Step 2: Message-Level Drilldown (Root-Cause & Regression Attribution)
```bash
# Ranked by weighted CPU share in lte_urban_macro (full-depth recursive containers)
python3 benches/evolve.py drilldown --tier guided --scene lte_urban_macro --out /tmp/drill_base.json

# Outer-only framing attribution (compare against full-depth to separate APER vs inner UPER cost)
python3 benches/evolve.py drilldown --tier guided --scene lte_urban_macro --outer-only

# Diff candidate vs baseline per message ID after spotting a scene regression
python3 benches/evolve.py drilldown --tier guided --scene lte_urban_macro --compare /tmp/drill_base.json
```

### Step 3: Evaluate a Candidate Optimization
```bash
# Latency-targeted iteration (full 4-gate check including conformance)
python3 benches/evolve.py run \
  --target urban_macro_s1ap_guided \
  --goal latency \
  --op enc \
  --hypothesis "Use SIMD bit_copy in fragment_open_type_unaligned_cold and single-pass >=16K framing" \
  --baseline benches/snapshots/baseline.json \
  --out benches/snapshots/candidate.json

# Size-targeted iteration (e.g., LTE-RRC Pure Table .text shrink)
python3 benches/evolve.py run \
  --target lte_rrc_table \
  --goal size \
  --hypothesis "Deduplicate TableVm monomorphized helpers in lte_rrc_table" \
  --baseline benches/snapshots/baseline.json \
  --out benches/snapshots/candidate.json

# Fast local probe (MUST re-run with --conformance before KEEP)
python3 benches/evolve.py run \
  --target simd_batch_int_32x10b \
  --goal latency \
  --hypothesis "AVX2 unaligned pre-shift fast path for k=10 batch_int" \
  --skip-conformance \
  --out benches/snapshots/probe.json
```

Exit codes of `evolve.py run`:
- `0` -> **`KEEP`** (all gates passed)
- `2` -> **`REVERT`** (one or more gates failed; exact reasons printed in Verdict JSON)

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
