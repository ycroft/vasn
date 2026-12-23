# `vasn` Performance Self-Evolution Engineering Harness (`benches/`, v2)

Zero-external-dependency performance benchmarking, dual-arch deep ASM profiling, and automated Tiered Pareto Judge harness for `vasn` (`AGENTS.md §8.3`), powered by realistic **3GPP LTE live-network weighted traffic** ([`lte-live-traffic/`](./lte-live-traffic/)) and the **11 `vasn-simd` microkernels**.

See [`EVOLVE_PROTOCOL.md`](./EVOLVE_PROTOCOL.md) for the authoritative 4-gate self-evolution runbook.

---

## Files

| Path | Purpose |
| :--- | :--- |
| [`evolve.py`](./evolve.py) | Pure Python 3 stdlib self-evolution orchestrator (`baseline`, `run`, `compare`, `drilldown`, `append-ledger`) and **Tiered Pareto Judge** (Primary Gain + Noise-Aware Guardrails + 3-stack `guided` footprint guardrails + Conformance Gate). |
| [`asm_profile.py`](./asm_profile.py) | Dual-arch ASM profiler & diff tool: `.rlib` `.text`/`.rodata` (`objdump -h`), per-tier linked `nm --print-size` symbol footprints across all 9 crates, deep x86_64 hot-function frame profiles (with M5 `__decode_into` fallback), and 4-ISA `libvasn_simd.rlib` audits (`AVX2+BMI2`, `NEON`, `SVE`, `AVX-512`). |
| [`bench_tier_driver.rs`](./bench_tier_driver.rs) | Pure `std` Rust per-tier LTE live-traffic driver compiled into isolated binaries `bench_{table,auto,guided}_{swar,avx2}` (eliminating cross-tier `mod 32` uop-cache interference). Loads hash-cached TSV corpus/schedules before timing; runs full-depth real-eNodeB recursive container decode & zero-allocation bottom-up encode; reports 11-round stats, `BumpArena` peak/avg bytes, and `--drilldown` per-message attribution. |
| [`bench_simd_driver.rs`](./bench_simd_driver.rs) | Standalone pure `std` Rust microbenchmark driver (`bench_simd_{swar,avx2}`) for the 11 `vasn-simd` domain operators. |
| [`profiles/`](./profiles/) | Declarative `.vasn-profile` configs for the 9 production-realistic generated crates (`{lte_rrc,s1ap,x2ap}_{table,auto,guided}`; S1AP/X2AP use `flatten_protocol_ie = true`; full 12-root LTE-RRC Uu + InterNode). |
| [`lte-live-traffic/`](./lte-live-traffic/) | Parallel 126-stream LTE live-network corpus & 3-scene weighted schedule generator (`1 B .. 22,041 B`, Apple/Huawei/Xiaomi/Cat.4 profiles, Rel-16 segmentation, X.691 `>=16 KiB` fragmentation). |
| [`snapshots/baseline.json`](./snapshots/baseline.json) | Canonical `schema_version = 2` structured baseline snapshot (47 benchmarks × `SWAR`/`AVX2+BMI2`, `BumpArena` stats, footprints, deep ASM profiles, and multi-ISA SIMD audit). |
| [`EVOLVE_PROTOCOL.md`](./EVOLVE_PROTOCOL.md) | 4-gate self-evolution protocol, exact CLI recipes, and safe `/goal` execution rules. |

---

## Quick Start

```bash
# 1. Capture canonical v2 baseline snapshot (47 benchmarks, isolated build in /tmp/vasn_evolve_build/)
python3 benches/evolve.py baseline --out benches/snapshots/baseline.json

# 2. Evaluate a candidate optimization against baseline (full 4-gate Tiered Pareto Judge)
python3 benches/evolve.py run \
  --target urban_macro_s1ap_guided \
  --goal latency \
  --hypothesis "Fast-path >=16KB OpenType length encoding without double memmove" \
  --baseline benches/snapshots/baseline.json \
  --out benches/snapshots/candidate.json

# 3. Drill down into exact message IDs when investigating a scene regression
python3 benches/evolve.py drilldown --tier guided --scene lte_urban_macro
python3 benches/evolve.py drilldown --tier guided --scene lte_urban_macro --outer-only

# 4. Compare any two snapshots (latency, AVX2/SWAR speedup, arena, footprint, deep ASM, 4-ISA audit)
python3 benches/evolve.py compare benches/snapshots/baseline.json benches/snapshots/candidate.json --markdown

# 5. Standalone deep ASM & footprint diff
python3 benches/asm_profile.py diff benches/snapshots/baseline.json benches/snapshots/candidate.json --markdown
```

---

## Benchmark Matrix (47 Tracked Benchmarks × `SWAR` & `AVX2+BMI2`)

*(Tiers: `table` = `Pure Table` (`unroll = none`), `auto` = `Auto-Unroll` (`unroll = auto`), `guided` = `Hot-Guided` (`unroll = auto` + `.vasn-profile` `hot`). `full` (`--unroll all`) is permanently retired.)*

- **3GPP LTE Live-Traffic Full-Depth Replays (36 benchmarks = 3 scenes × 4 replays × 3 tiers)**:
  - **Scenes**: `urban_macro` (64 procs/UE/BH, X2:S1 = 81:19), `high_mobility` (elevated HO/S1/reest), `endc_anchor` (10–22 KB EN-DC capabilities + SgNB Addition).
  - **Replays per scene**:
    - `{scene}_lte_rrc_{table,auto,guided}` — 1,000-msg weighted LTE-RRC Uu replay (full 12-root crate)
    - `{scene}_s1ap_{table,auto,guided}` — 1,000-msg weighted flattened S1AP replay (recursively decoding/encoding `UERadioCapability` → `UE-EUTRA-Capability`, `SourceToTarget` → `HandoverPreparationInformation`, `TargetToSource` → `HandoverCommand` → `DL-DCCH`)
    - `{scene}_x2ap_{table,auto,guided}` — 1,000-msg weighted flattened X2AP replay (recursively decoding/encoding `rRC-Context` → `HandoverPreparationInformation` → `UE-EUTRA-Capability` & `HandoverCommand`)
    - `{scene}_all_{table,auto,guided}` — 1,000-msg interleaved 3-interface (`lte-rrc` + `s1ap` + `x2ap`) L1i/L2 stress replay
- **Direct `vasn-simd` Microkernels (11 benchmarks, isolated `bench_simd_{swar,avx2}`)**:
  - `simd_batch_int_32x8b_off0`, `simd_batch_int_32x8b_off5`
  - `simd_batch_int_32x10b_off0`, `simd_batch_int_32x10b_off5`
  - `simd_batch_int_32x12b_off0`, `simd_batch_int_32x12b_off5`
  - `simd_batch_int_32x16b_off0`
  - `simd_ioc_u16_32keys`
  - `simd_bit_copy_64b_unaligned`
  - `simd_char_str_printable_64b`
  - `simd_preamble_64b`

---

## Methodology Notes

- **Zero workspace pollution & cached traffic**: Temporary builds live under `/tmp/vasn_evolve_build/`; generated LTE traffic TSVs cache under `/tmp/vasn_evolve_traffic_cache/` (auto-invalidated by SHA-256 of `benches/lte-live-traffic/`).
- **Zero-contamination timing**: File I/O, 64-byte trailing wire padding, 16 MiB decode arena slab, 4×64 KiB encode scratch buffers, and pre-decoded encode structs (`prep_arena`) are initialized strictly **before** timing; inside timed loops arena reset is O(1) (`offset = 0`) with zero heap allocation.
- **Noise control**: Adaptive round-cycle calibration (`~25 ms/round`), 11 timed rounds (`p50` median, `iqr_pct = (p75 - p25) / median * 100`), automatic 1× retry on any `iqr_pct > 5.0%` benchmark, and noise-aware guardrail floor `max(2.0%, 1.5 * iqr_pct)`.
- **Recording results**: Log every accepted or instructive reverted iteration in [`docs/perf-ledger.md`](../docs/perf-ledger.md) using `evolve.py append-ledger`.
