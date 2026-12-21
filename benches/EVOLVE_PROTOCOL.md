# `vasn` Performance Self-Evolution Protocol (`benches/EVOLVE_PROTOCOL.md`)

> Authoritative runbook for autonomous and human-led performance optimization loops (`AGENTS.md §8.3`).
> Designed for safe, reproducible, zero-regression execution — including long-running `/goal` sessions.

---

## 1. Core Invariants

1. **Zero External Dependencies**: The entire harness (`bench_driver.rs`, `asm_profile.py`, `evolve.py`) uses only Rust `std` + workspace runtime/generated crates and Python 3 stdlib.
2. **Isolated Builds**: All benchmark builds execute under `/tmp/vasn_evolve_build/` (override via `VASN_EVOLVE_DIR` or `--build-dir`) and never collide with workspace `target/`. Temporary artifacts are automatically deleted on exit unless `--keep-tmp` is passed.
3. **Bit-Exact Verification First**: Every benchmark verifies `decode(wire) -> encode() == wire` (or SWAR oracle equivalence for `vasn-simd` microkernels) **before** timing begins.
4. **Statistical Rigor**: Every benchmark runs **11 timed rounds** after warmup (priming caches and `OpenTypeLenPredictor`), recording `median_ns`, `min_ns`, `max_ns`, `p5_ns`, `p95_ns`, `iqr_pct = (p75 - p25) / median * 100`, `mpps`, `gbps`, and `noisy = iqr_pct > 5.0`. Any noisy measurement is automatically retried once (`--only <noisy_keys>`) and the lower-IQR sample is retained.
5. **No Unverified Keeps**: Every `KEEP` decision requires passing all 4 gates below and recording the hypothesis, ASM diff, metrics delta, conformance status, and rationale in `docs/perf-ledger.md`.

---

## 2. The 4-Gate Self-Evolution Loop

### Gate 0 — Hypothesis & Target Lock
Before touching any source file:
1. Inspect `benches/snapshots/baseline.json` (and `asm_profile.py` hot-function frame profiles / `libvasn_simd.rlib` ISA counts).
2. State a single, falsifiable **Hypothesis** targeting one concrete bottleneck (e.g., `Table` `.text` closure bloat, `Unrolled` `#[inline(always)]` stack-frame spilling, unaligned `batch_int` `k=10` SIMD pre-shift, S1AP `ProtocolIE-Container` framing).
3. Lock the exact `--target` (`bench_key`, prefix, or module name) and `--goal` (`latency` or `size`).
4. Ensure git working tree is clean (commit or stash prior accepted work before starting a new iteration so `REVERT` is atomic).

### Gate 1 — Primary Gain (Tiered Pareto Judge)
Evaluated by `python3 benches/evolve.py run`:
- **`--goal latency`**:
  - Targeted benchmark(s) on `--profile` (`avx2` default, `swar`, or `both`) must improve `median_ns` by **`>= 3.0%`**, and no targeted op may regress past the noise-aware guardrail.
- **`--goal size`**:
  - Targeted module's linked `.text` (`.T`) must shrink by **`>= 15.0%`**, **AND** all matching benchmarks for that module must have median latency delta **`<= +1.0%`**.

### Gate 2 — Noise-Aware Guardrails
- **Non-target Latency Guardrail**: Across both `AVX2+BMI2` and `SWAR`, no non-target tracked benchmark (`dec` or `enc`) may regress by more than:
  ```text
  max(2.0%, 1.5 * max(baseline.iqr_pct, candidate.iqr_pct))
  ```
- **Binary Footprint Guardrail**: `s1ap_guided` linked `.text + .rodata` (`total`) must not grow by more than **`+5.0%`**.

### Gate 3 — Full Cross-Arch & Adversarial Conformance Gate
Enabled by default (`--conformance`; use `--skip-conformance` **only** for rapid local prototyping, never before keeping a change):
1. `cargo test --workspace`
2. `cargo clippy --workspace --all-targets -- -D warnings`
3. `cargo test -p vasn-simd -p vasn-codec-aper -p vasn-codec-uper --target aarch64-unknown-linux-gnu` (`qemu-aarch64` NEON)
4. `RUSTFLAGS="-C target-feature=+sve" QEMU_CPU=max cargo test -p vasn-simd --target aarch64-unknown-linux-gnu` (`qemu-aarch64` SVE)
5. `python3 tests/tshark_harness/verify_tshark.py` (Wireshark `tshark` differential oracle)

Any single failure forces an immediate **`REVERT`**.

---

## 3. Exact CLI Commands

### Step 1: Capture or Refresh Canonical Baseline
```bash
python3 benches/evolve.py baseline --out benches/snapshots/baseline.json
```

### Step 2: Evaluate a Candidate Optimization
```bash
# Latency-targeted iteration (full 4-gate check including conformance)
python3 benches/evolve.py run \
  --target nr_ulccch_6b_t2 \
  --goal latency \
  --op enc \
  --hypothesis "Outline cold CHOICE siblings in Unrolled UPER encode to restore 0-byte SROA stack frame" \
  --baseline benches/snapshots/baseline.json \
  --out benches/snapshots/candidate.json

# Size-targeted iteration (e.g., Table .text shrink)
python3 benches/evolve.py run \
  --target s1ap_t0 \
  --goal size \
  --hypothesis "Replace Table per-field closures with shared FieldLayout table interpreter" \
  --baseline benches/snapshots/baseline.json \
  --out benches/snapshots/candidate.json

# Fast local hypothesis probe (skip slow conformance gate while iterating; MUST re-run with --conformance before KEEP)
python3 benches/evolve.py run \
  --target simd_batch_int_32x10b \
  --goal latency \
  --hypothesis "AVX2/NEON unaligned pre-shift kernel for k=10 batch_int" \
  --skip-conformance \
  --out benches/snapshots/probe.json
```

Exit codes of `evolve.py run`:
- `0` -> **`KEEP`** (all gates passed)
- `2` -> **`REVERT`** (one or more gates failed; exact reasons printed in Verdict JSON)

### Step 3: Side-by-Side Comparison & Deep ASM Diff
```bash
# Full latency + throughput + footprint + ASM comparison
python3 benches/evolve.py compare benches/snapshots/baseline.json benches/snapshots/candidate.json --markdown

# Standalone deep ASM & ISA diff
python3 benches/asm_profile.py diff benches/snapshots/baseline.json benches/snapshots/candidate.json --markdown
```

### Step 4: Log Decision & Advance Baseline
- **On `KEEP`** (only after full `--conformance` run exits `0`):
  1. Append ledger entry:
     ```bash
     python3 benches/evolve.py append-ledger \
       --baseline benches/snapshots/baseline.json \
       --candidate benches/snapshots/candidate.json \
       --id <N> \
       --title "<Short Title>" \
       --target-pdu "<Target PDU>" \
       --hypothesis "<Hypothesis>" \
       --decision Keep \
       --notes "<Concise ASM & Pareto rationale>"
     ```
  2. Promote `candidate.json` to `benches/snapshots/baseline.json` (or archive `benches/snapshots/entry_<N>.json`) and commit.
- **On `REVERT`**:
  1. Optionally log notable failed hypotheses in `docs/perf-ledger.md` with `--decision Revert` so future agents do not repeat dead ends.
  2. Revert code changes cleanly (`git checkout -- <files>`) and remove scratch candidate snapshots.

---

## 4. Safe Agent Execution Rules (for `/goal` & Subagents)

1. **One Hypothesis Per Iteration**: Never bundle unrelated compiler + SIMD changes in a single `evolve.py run`; keep attribution crisp.
2. **Design Governance Gate (`AGENTS.md §1`)**: Before introducing new `unsafe` blocks, changing `vasn-ir` static table layouts, or altering public SIMD operator traits, confirm design approval with the repository owner / Lead Orchestrator.
3. **Never Bypass Conformance**: A `--skip-conformance` run may NEVER be used to justify a `KEEP` or ledger entry. Always run full `--conformance` before keeping.
4. **Respect Disjoint File Ownership**: When running inside a multi-agent wave, only modify crates explicitly assigned to your task; leave `benches/snapshots/baseline.json` and `docs/perf-ledger.md` updates to the designated owner or Lead Orchestrator.
5. **Preserve Noise Discipline**: Do not run heavy concurrent `cargo` builds in the background while `evolve.py` is executing `bench_swar` / `bench_avx2`. If `noisy` persists after the automatic 1× retry, re-run the measurement once idle before trusting a borderline (`< 4%`) delta.
