# `vasn` Performance Self-Evolution Engineering Harness (`benches/`, v2)

Zero-external-dependency performance benchmarking, Top-Down APER/UPER profiling, dual-arch ASM analysis, and automated Tiered Pareto Judge harness for `vasn` (`AGENTS.md §8.3`), powered by **3GPP LTE live-network weighted traffic** ([`lte-live-traffic/`](./lte-live-traffic/)) and the **11 `vasn-simd` microkernels**.

- Self-evolution 4-gate runbook: [`EVOLVE_PROTOCOL.md`](./EVOLVE_PROTOCOL.md)
- 3-step Top-Down analysis methodology: [`docs/perf-analysis-methodology.md`](../docs/perf-analysis-methodology.md)

---

## Files

| Path | Purpose |
| :--- | :--- |
| [`evolve.py`](./evolve.py) | Pure Python 3 stdlib orchestrator (`baseline`, `run`, `compare`, `top`, `inspect`, `drilldown`, `append-ledger`), **measurement isolation** (auto quiet-core `taskset`, `setarch -R` ASLR-off, x86_64 64B function alignment `-C llvm-args=-align-all-functions=6`, `3×7 = 21` interleaved pooled passes), and **Tiered Pareto Judge** (Primary Gain + Noise-Aware Guardrails across 35 benchmarks + 6-crate `table`/`auto` footprint guardrails + 5-check Conformance Gate). |
| [`asm_profile.py`](./asm_profile.py) | Dual-arch ASM profiler & diff tool: `.rlib` `.text`/`.rodata` (`objdump -h`), per-tier linked `nm --print-size` symbol footprints across all 6 generated crates (`table`, `auto`) and 3 runtime codec crates, deep x86_64 frame profiles (with runtime Table VM / Flat-IE hot kernels, `addr_mod32`, and `addr_mod64`), and 4-ISA `libvasn_simd.rlib` audits (`AVX2+BMI2`, `NEON`, `SVE`, `AVX-512`). |
| [`bench_tier_driver.rs`](./bench_tier_driver.rs) | Pure `std` Rust per-tier LTE live-traffic driver compiled into isolated binaries `bench_{table,auto}_{swar,avx2}`. Zero `.clone()` in timed encode loops (scoped in-place slice patching), fresh `OpenTypeLenPredictor` per benchmark, pre-flattened schedules, adaptive round calibration (`>= 60 ms` & `>= 2 cycles`), Linux OS-preemption + KVM-steal round discard (`nonvoluntary_ctxt_switches` + `/proc/stat` `steal`), `--rounds <N>`, and `--only-msg` mode for Valgrind `callgrind`/`cachegrind`. |
| [`bench_simd_driver.rs`](./bench_simd_driver.rs) | Standalone pure `std` Rust microbenchmark driver (`bench_simd_{swar,avx2}`) for the 11 `vasn-simd` domain operators using 25 ms adaptive round calibration, Linux preemption/steal round discard, and `--rounds <N>`. |
| [`profiles/`](./profiles/) | Declarative `.vasn-profile` configs for the 6 out-of-the-box generated crates (`{lte_rrc,s1ap,x2ap}_{table,auto}`; S1AP/X2AP enable `flatten_protocol_ie = true`; full 12-root LTE-RRC Uu + InterNode). No hand-written `hot` lists. |
| [`lte-live-traffic/`](./lte-live-traffic/) | Parallel 126-stream LTE live-network corpus & 3-scene weighted schedule generator (`1 B .. 22,041 B`, Apple/Huawei/Xiaomi/Cat.4 profiles, Rel-16 segmentation, X.691 `>=16 KiB` fragmentation). |
| [`snapshots/baseline.json`](./snapshots/baseline.json) | Canonical `schema_version = 2` baseline snapshot (35 benchmarks × `SWAR`/`AVX2+BMI2`, isolation metadata, `pass_medians_ns`/`pass_spread_pct`/`preempted_rounds`, `codegen_stats`, footprints, deep ASM profiles, and 4-ISA SIMD audit). |

---

## Quick Start

```bash
# 1. Capture canonical v2 baseline snapshot (35 benchmarks: table/auto + 11 simd)
python3 benches/evolve.py baseline --out benches/snapshots/baseline.json --keep-tmp

# 2. Step 1 — Rank APER (--outer-only) & UPER (Uu + inner full-outer) TOP streams directly
python3 benches/evolve.py top --scene lte_urban_macro --resume-build --keep-tmp

# 3. Step 2 — Deep-inspect a single stream (4-way ratios + tracer spans + callgrind + cachegrind)
python3 benches/evolve.py inspect --msg s1ap_init_ctx_setup_apple_flagship --tier auto --op dec --outer-only --resume-build --keep-tmp
python3 benches/evolve.py inspect --msg lte_rrc_ue_cap_info_apple_flagship --tier auto --op dec --resume-build --keep-tmp

# 4. Evaluate a candidate optimization against baseline (full 4-gate Tiered Pareto Judge)
python3 benches/evolve.py run \
  --target urban_macro_all_auto \
  --goal latency \
  --hypothesis "<concise isolated structural hypothesis>" \
  --baseline benches/snapshots/baseline.json \
  --out benches/snapshots/candidate.json

# 5. Compare snapshots & ASM diffs
python3 benches/evolve.py compare benches/snapshots/baseline.json benches/snapshots/candidate.json --markdown
python3 benches/asm_profile.py diff benches/snapshots/baseline.json benches/snapshots/candidate.json --markdown
```

---

## Benchmark Matrix (35 Tracked Benchmarks × `SWAR` & `AVX2+BMI2`)

*(Tiers: `table` = `Pure Table` (`unroll = none`), `auto` = `Auto-Unroll` (`unroll = auto`). Hand-tuned `guided` (`--hot`) and `full` (`--unroll all`) are excluded from canonical baselines so benchmarks measure real out-of-the-box performance.)*

- **3GPP LTE Live-Traffic Full-Depth Replays (24 benchmarks = 3 scenes × 4 replays × 2 tiers)**:
  - **Scenes**: `urban_macro` (64 procs/UE/BH, X2:S1 = 81:19), `high_mobility` (elevated HO/S1/reest), `endc_anchor` (10–22 KB EN-DC capabilities + SgNB Addition).
  - **Replays per scene**:
    - `{scene}_lte_rrc_{table,auto}` — 1,000-msg weighted LTE-RRC Uu replay (full 12-root crate)
    - `{scene}_s1ap_{table,auto}` — 1,000-msg weighted flattened S1AP replay (recursively decoding/encoding `UERadioCapability` → `UE-EUTRA-Capability`, `SourceToTarget` → `HandoverPreparationInformation`, `TargetToSource` → `HandoverCommand` → `DL-DCCH`)
    - `{scene}_x2ap_{table,auto}` — 1,000-msg weighted flattened X2AP replay (recursively decoding/encoding `rRC-Context` → `HandoverPreparationInformation` → `UE-EUTRA-Capability` & `HandoverCommand`)
    - `{scene}_all_{table,auto}` — 1,000-msg interleaved 3-interface (`lte-rrc` + `s1ap` + `x2ap`) stress replay
- **Direct `vasn-simd` Microkernels (11 benchmarks, isolated `bench_simd_{swar,avx2}`)**:
  - `simd_batch_int_32x8b_off0`, `simd_batch_int_32x8b_off5`
  - `simd_batch_int_32x10b_off0`, `simd_batch_int_32x10b_off5`
  - `simd_batch_int_32x12b_off0`, `simd_batch_int_32x12b_off5`
  - `simd_batch_int_32x16b_off0`
  - `simd_ioc_u16_32keys`
  - `simd_bit_copy_64b_unaligned`
  - `simd_char_str_printable_64b`
  - `simd_preamble_64b`
