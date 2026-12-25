# `vasn` Performance Self-Evolution Engineering Harness (`benches/`, v2)

Zero-external-dependency performance benchmarking, Top-Down APER/UPER profiling, dual-arch ASM analysis, and unified 2-table same-core A/B harness for `vasn` (`AGENTS.md §8.3`), powered by **3GPP LTE live-network weighted traffic** ([`lte-live-traffic/`](./lte-live-traffic/)) and the **11 `vasn-simd` microkernels**.

- Self-evolution protocol (strict 2-table A/B standard): [`EVOLVE_PROTOCOL.md`](./EVOLVE_PROTOCOL.md)
- 3-step Top-Down analysis methodology: [`docs/perf-analysis-methodology.md`](../docs/perf-analysis-methodology.md)

---

## Files

| Path | Purpose |
| :--- | :--- |
| [`evolve.py`](./evolve.py) | Pure Python 3 stdlib orchestrator (`ab` / `ab-gate`, `baseline`, `top`, `inspect`, `drilldown`, `append-ledger`). **`ab`** is the single authoritative evaluation command: runs same-core alternating interleaved A/B (`taskset` + `setarch -R` + 64B function alignment + preemption/steal discard) across **100% of all 35 benchmarks** on both `AVX2+BMI2` and `SWAR`, outputting **strictly 2 tables** (Table 1: Performance across every scene/stream & SIMD kernel; Table 2: Linked BIN footprint impact). |
| [`asm_profile.py`](./asm_profile.py) | Dual-arch ASM profiler & diff tool: `.rlib` `.text`/`.rodata` (`objdump -h`), per-tier linked `nm --print-size` symbol footprints across all 6 generated crates (`table`, `auto`) and 3 runtime codec crates, x86_64 frame profiles, and 4-ISA `libvasn_simd.rlib` audits (`AVX2+BMI2`, `NEON`, `SVE`, `AVX-512`). |
| [`bench_tier_driver.rs`](./bench_tier_driver.rs) | Pure `std` Rust per-tier LTE live-traffic driver compiled into isolated binaries `bench_{table,auto}_{swar,avx2}`. Zero `.clone()` in timed encode loops (scoped in-place slice patching), fresh `OpenTypeLenPredictor` per benchmark, pre-flattened schedules, adaptive round calibration (`>= 60 ms` & `>= 2 cycles`), Linux OS-preemption + KVM-steal round discard (`nonvoluntary_ctxt_switches` + `/proc/stat` `steal`), `--rounds <N>`, and `--only-msg` mode for diagnostic Valgrind `callgrind`/`cachegrind`. |
| [`bench_simd_driver.rs`](./bench_simd_driver.rs) | Standalone pure `std` Rust microbenchmark driver (`bench_simd_{swar,avx2}`) for the 11 `vasn-simd` domain operators using 25 ms adaptive round calibration, Linux preemption/steal round discard, and `--rounds <N>`. |
| [`profiles/`](./profiles/) | Declarative `.vasn-profile` configs for the 6 out-of-the-box generated crates (`{lte_rrc,s1ap,x2ap}_{table,auto}`; S1AP/X2AP enable `flatten_protocol_ie = true`; full 12-root LTE-RRC Uu + InterNode). No hand-written `hot` lists. |
| [`lte-live-traffic/`](./lte-live-traffic/) | Parallel 126-stream LTE live-network corpus & 3-scene weighted schedule generator (`1 B .. 22,041 B`, Apple/Huawei/Xiaomi/Cat.4 profiles, Rel-16 segmentation, X.691 `>=16 KiB` fragmentation). |
| [`snapshots/baseline.json`](./snapshots/baseline.json) | Single-host archival snapshot (`schema_version = 2`, 35 benchmarks × `SWAR`/`AVX2+BMI2`, host CPU model, footprints, and 4-ISA SIMD audit). Archival only — never diffed across different host CPUs. |

---

## Quick Start

```bash
# 1. Unified 2-table full-coverage same-core A/B evaluation (all 35 benchmarks + BIN impact)
python3 benches/evolve.py ab \
  --base-build /tmp/vasn_base \
  --cand-build /tmp/vasn_cand \
  --build-cand \
  --passes 3 --rounds-per-pass 5 \
  --out /tmp/vasn_cand/ab_report.json

# 2. Step 1 (Diagnostic) — Rank APER (--outer-only) & UPER (Uu + inner full-outer) TOP streams
python3 benches/evolve.py top --scene lte_urban_macro --build-dir /tmp/vasn_cand --resume-build --keep-tmp

# 3. Step 2 (Diagnostic) — Deep-inspect a single stream (ratios + tracer spans + callgrind/cachegrind)
python3 benches/evolve.py inspect --msg s1ap_init_ctx_setup_apple_flagship --tier auto --op dec --outer-only --build-dir /tmp/vasn_cand --resume-build --keep-tmp
python3 benches/evolve.py inspect --msg lte_reconfig_init_drb --tier table --op enc --build-dir /tmp/vasn_cand --resume-build --keep-tmp

# 4. Refresh archival single-host snapshot (optional)
python3 benches/evolve.py baseline --out benches/snapshots/baseline.json --build-dir /tmp/vasn_cand --resume-build --keep-tmp
```

---

## Benchmark Matrix (35 Tracked Benchmarks × `SWAR` & `AVX2+BMI2`, Zero Omissions)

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
