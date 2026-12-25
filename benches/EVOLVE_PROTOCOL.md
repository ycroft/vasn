# `vasn` Performance Self-Evolution Protocol (`benches/EVOLVE_PROTOCOL.md`, v2)

> Authoritative runbook for autonomous and human-led performance optimization loops (`AGENTS.md §8.3`).
> Backed by the **v2 LTE Live-Traffic Baseline** (`schema_version = 2`, **35 canonical benchmarks**: 24 LTE live-traffic replays across full-channel LTE-RRC + flattened S1AP + flattened X2AP in out-of-the-box `table` & `auto` tiers + 11 `vasn-simd` microkernels).
> Top-down bottleneck discovery methodology: [`docs/perf-analysis-methodology.md`](../docs/perf-analysis-methodology.md).

---

## 1. Core Invariants

1. **Zero External Dependencies**: The entire harness (`bench_tier_driver.rs`, `bench_simd_driver.rs`, `asm_profile.py`, `evolve.py`) uses only Rust `std` + workspace crates and Python 3 stdlib.
2. **Out-of-the-Box Tiers Only (`table` & `auto`)**: Canonical baselines and acceptance gates evaluate strictly **`Pure Table` (`--unroll none`)** and **`Auto-Unroll` (`--unroll auto`)** — never hand-crafted `--hot` benchmark lists. (`--hot` remains an optional user-facing compiler feature outside the canonical baseline.)
3. **Single Authoritative Standard — Strictly Two Tables (`evolve.py ab`)**:
   - Every optimization evaluation MUST run **same-core alternating interleaved A/B** (`[base, cand]` / `[cand, base]`) between the immediately preceding accepted build (`--base-build`) and the candidate build (`--cand-build`), covering **100% of all 35 benchmarks × both `AVX2+BMI2` and `SWAR`** with **zero omitted scenes or streams**.
   - Every final report emits **strictly two tables only**:
     1. **Table 1 — Performance**: All 24 LTE live-traffic scenes/streams (`urban_macro`, `high_mobility`, `endc_anchor` × `lte_rrc`, `s1ap`, `x2ap`, `all` × `table`, `auto`) + all 11 `vasn-simd` microkernels (`Base -> Cand ns`, `Δ%`, `Gbps`, `SWAR Dec/Enc Δ%`, `PeakArena`, `Gate`).
     2. **Table 2 — BIN Footprint Impact**: All 6 generated protocol modules (`{lte_rrc,s1ap,x2ap}_{table,auto}` via `nm --print-size`) + all 4 linked benchmark binaries (`bench_{table,auto}_{avx2,swar}` via `size -A`), reporting `.text`, `.rodata`, and total byte deltas.
   - **Prohibited practices**:
     - Do NOT split reporting into multiple conflicting baseline tables (e.g., an 8-target subset gate table vs. a 24-row snapshot table vs. a separate Callgrind baseline table).
     - Do NOT diff `benches/snapshots/baseline.json` across different host CPUs or mix metrics from two separate runs into the same table row. (`baseline.json` is an archival single-host snapshot only.)
     - Valgrind `callgrind` / `cachegrind` (`evolve.py inspect`) are strictly **internal diagnostic tools** for locating hotspots or explaining a regression — never emitted as a separate baseline report table.
4. **Isolated Builds, 64B Alignment & Host Pinning**: All benchmark builds execute under isolated `/tmp/...` directories, producing separate `bench_{table,auto}_{swar,avx2}` and `bench_simd_{swar,avx2}` binaries compiled on `x86_64` with `-C llvm-args=-align-all-functions=6` (`addr_mod64 = 0`, preventing 64B DSB uop-cache alignment drift). All timed runs execute with ASLR disabled (`setarch <arch> -R`) and pinned via `taskset -c <quiet_cpu>` (`--pin-cpu auto` selects the non-CPU0 core with minimum hardware device IRQs + `steal`/`softirq`).
5. **Zero-Contamination Timing**: Live-traffic corpus loading, 16 MiB decode arena, 4×64 KiB scratch encode buffers, pre-flattened schedule slices, and pre-decoded encode inputs occur strictly **outside** timed loops. Timed encode loops perform **zero `.clone()` calls** and link zero `Clone` symbols (nested container slices are patched in place via scoped slice guards). Each replay starts with a fresh `OpenTypeLenPredictor`.
6. **Bit-Exact Verification First**: Every active corpus message (`1 B .. 22,041 B`) verifies `decode -> encode == wire` (and SIMD kernels verify SWAR oracle equivalence) **before** timing begins.
7. **No Unverified Keeps**: Every `KEEP` decision requires passing all gates below and recording the hypothesis, conformance status, and the 2-table A/B report in `docs/perf-ledger.md`.

---

## 2. The 4-Gate Self-Evolution Loop

### Gate 0 — Top-Down Evidence & Hypothesis Lock (`docs/perf-analysis-methodology.md`)
Before touching any source file:
1. Run `python3 benches/evolve.py top --scene lte_urban_macro --resume-build --keep-tmp` to rank **APER** (`--outer-only` S1AP/X2AP) and **UPER** (LTE-RRC Uu + inner UPER `full - outer`) TOP streams.
2. Run `python3 benches/evolve.py inspect --msg <key> --tier <auto|table> --op <dec|enc> [--outer-only] --resume-build --keep-tmp` to collect timing ratios, `vasn-tracer-cli` ASN.1 structure/span counts, and diagnostic `callgrind` / `cachegrind` attribution.
3. Inspect `objdump -d` / `aarch64-linux-gnu-objdump -d` and `llvm-mca` (`sapphirerapids` & `neoverse-n2`) for the top 1–3 hot functions, verify cross-corpus coverage across all 126 streams, and lock one falsifiable hypothesis.

### Gate 1 — Primary Gain
- Targeted benchmark(s) in Table 1 (`AVX2+BMI2` and/or `SWAR`) must demonstrate measurable latency improvement (`>= 3.0%` for latency goals) or BIN reduction (`>= 15.0%` `.text` shrink with `<= +1.0%` latency delta for size goals).

### Gate 2 — Full-Coverage Same-Core Alternating A/B Non-Regression (`evolve.py ab`)
Evaluated by `python3 benches/evolve.py ab --base-build <prev_dir> --cand-build <cand_dir>` (alias `ab-gate`):
- Covers **all 35/35 benchmarks** (`24` LTE live-traffic streams + `11` `vasn-simd` microkernels) × **both `AVX2+BMI2` and `SWAR`** in alternating `[base, cand]` / `[cand, base]` passes on the same pinned quiet core (`3×5` rounds by default, with OS-preemption & KVM-steal round discard).
- **Pass rule**: No benchmark op (`dec` or `enc`, `avx2` or `swar`) may regress on **both** `median_ns` and `min_ns` beyond **`+2.0%`** (any alert triggers 1 automatic 5-pass confirmation retry on that single key; if it still exceeds `+2.0%`, use `evolve.py inspect` / Callgrind to root-cause and fix before `KEEP`).
- **Table 2 BIN Footprint**: Always reported alongside Table 1 (6 generated modules + 4 linked binaries) with no hard size cap blocking latency optimizations.

### Gate 3 — Unified Full Build, Desktop, Cross-Arch & Adversarial Conformance Gate (`python3 scripts/gate.py full`)
Executed automatically by `evolve.py` conformance verification (and manually via `python3 scripts/gate.py full`; fail-closed on missing desktop dependencies):
1. `python3 scripts/release.py check` (lockstep version & CHANGELOG hygiene)
2. `cargo clippy --workspace --all-targets -- -D warnings`
3. `cargo test --workspace`
4. `npm --prefix vasn-desktop run build` (`tsc --noEmit && vite build`)
5. `(cd vasn-desktop && npx vitest run --no-file-parallelism)`
6. `cargo clippy --manifest-path vasn-desktop/src-tauri/Cargo.toml --all-targets -- -D warnings`
7. `cargo check --manifest-path vasn-desktop/src-tauri/Cargo.toml --features custom-protocol --bin vasn-desktop` (matches `start-desktop` release feature set)
8. `cargo test --manifest-path vasn-desktop/src-tauri/Cargo.toml`
9. `cargo test -p vasn-simd -p vasn-codec-aper -p vasn-codec-uper --target aarch64-unknown-linux-gnu` (`qemu-aarch64` NEON)
10. `RUSTFLAGS="-C target-feature=+sve" QEMU_CPU=max cargo test -p vasn-simd --target aarch64-unknown-linux-gnu` (`qemu-aarch64` SVE)
11. `python3 tests/tshark_harness/verify_tshark.py` (Wireshark `tshark` differential oracle)

Additionally, `evolve.py ab --build-cand`, `evolve.py run`, and `evolve.py baseline` automatically execute `python3 scripts/gate.py fast` as a mandatory pre-flight check before building benchmarks so broken workspace or `vasn-desktop` code fails in seconds instead of after benchmarking.

Any gate failure forces an immediate **`REVERT`**.

---

## 3. Exact CLI Commands

### Step 1: Prepare Base Build Dir (Previous Accepted Commit)
```bash
# Build current HEAD into a preserved baseline dir before editing code
python3 benches/evolve.py ab \
  --base-build /tmp/vasn_base \
  --cand-build /tmp/vasn_base \
  --build-cand --skip-wallclock
```
*(Or refresh the archival snapshot on the current host via `python3 benches/evolve.py baseline --out benches/snapshots/baseline.json --build-dir /tmp/vasn_base --keep-tmp`.)*

### Step 2: Top-Down Bottleneck Diagnosis (Internal Diagnostic Tools Only)
```bash
# Rank APER (--outer-only) & UPER TOP streams
python3 benches/evolve.py top --scene lte_urban_macro --build-dir /tmp/vasn_base --resume-build --keep-tmp

# Deep-inspect a single message (ratios + tracer spans + diagnostic callgrind/cachegrind)
python3 benches/evolve.py inspect --msg s1ap_init_ctx_setup_apple_flagship --tier auto --op dec --outer-only --build-dir /tmp/vasn_base --resume-build --keep-tmp
python3 benches/evolve.py inspect --msg lte_reconfig_init_drb --tier table --op enc --build-dir /tmp/vasn_base --resume-build --keep-tmp
```

### Step 3: Run the Single Authoritative 2-Table A/B Evaluation
```bash
# Pre-flight `scripts/gate.py fast` runs automatically before `--build-cand`,
# followed by full 35/35 same-core alternating A/B (strictly 2 tables)
python3 benches/evolve.py ab \
  --base-build /tmp/vasn_base \
  --cand-build /tmp/vasn_cand \
  --build-cand \
  --passes 3 --rounds-per-pass 5 \
  --out /tmp/vasn_cand/ab_report.json
```

Exit codes of `evolve.py ab` (alias `ab-gate`):
- `0` -> **`PASS`** (pre-flight compile gate passed and all 35/35 benchmarks non-regressing on both `AVX2+BMI2` and `SWAR`)
- `2` -> **`FAIL`** (one or more benchmark ops regressed beyond `+2.0%` on both median and min)

### Step 4: Unified Full Gate, Ledger & Archival Snapshot
1. Run `python3 scripts/gate.py full` (all 11 checks in Gate 3).
2. Record the 2-table A/B result (Table 1 Performance + Table 2 BIN Footprint) in `docs/perf-ledger.md` and update `docs/perf-roadmap.md`.
3. Optionally refresh `benches/snapshots/baseline.json` on the current host and commit atomically (`perf(...): ...`).
