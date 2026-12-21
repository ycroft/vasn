# `vasn` Performance Self-Evolution Engineering Harness (`benches/`)

Zero-external-dependency performance benchmarking, dual-arch deep ASM profiling, and automated Tiered Pareto Judge harness for `vasn` (`AGENTS.md §8.3`).

See [`EVOLVE_PROTOCOL.md`](./EVOLVE_PROTOCOL.md) for the authoritative 4-gate self-evolution runbook.

## Files

| File | Purpose |
| :--- | :--- |
| [`evolve.py`](./evolve.py) | Pure Python 3 stdlib self-evolution orchestrator (`baseline`, `run`, `compare`, `append-ledger`) and **Tiered Pareto Judge** (Primary Gain + Noise-Aware Guardrails + Full Cross-Arch & `tshark` Conformance Gate). |
| [`asm_profile.py`](./asm_profile.py) | Pure Python 3 stdlib dual-arch ASM profiler & diff tool: `.rlib` `.text`/`.rodata` (`objdump -h`), linked `nm --print-size` symbol footprints, deep x86_64 hot-function frame profiles (`stack_frame_bytes`, `callee_saved_pushes`, `call_count`, `branch_count`, `avx2_bmi2_insns`), and 4-ISA `libvasn_simd.rlib` audits (`x86_64` AVX2+BMI2, `aarch64` NEON, `aarch64` SVE, `x86_64` AVX-512). |
| [`bench_driver.rs`](./bench_driver.rs) | Pure `std` Rust release microbenchmark driver (51 benchmarks across 3GPP S1AP APER 35B/55B/186B/Mix, LTE RRC UPER, NR RRC UPER, Mini-RRC including cross-layer SIMD families, RRC Mix, and 11 `vasn-simd` microkernels). Verifies bit-exact round-trip before timing; collects **11 timed rounds** (`median_ns`, `min_ns`, `max_ns`, `p5_ns`, `p95_ns`, `iqr_pct`, `mpps`, `gbps`, `noisy`); supports `--json`, `--only`, and `--filter`. |
| [`snapshots/baseline.json`](./snapshots/baseline.json) | Canonical structured baseline snapshot (timings, footprints, deep ASM profiles, and multi-ISA SIMD counts). |
| [`EVOLVE_PROTOCOL.md`](./EVOLVE_PROTOCOL.md) | 4-gate self-evolution loop protocol, exact CLI recipes, and safe `/goal` agent execution rules. |
| [`run_phase3_baseline.sh`](./run_phase3_baseline.sh) | Legacy Phase 3 shell runner (preserved for Entry #0 reproduction). |

## Quick Start

```bash
# 1. Capture canonical baseline snapshot (isolated build in /tmp/vasn_evolve_build/)
python3 benches/evolve.py baseline --out benches/snapshots/baseline.json

# 2. Evaluate a candidate optimization against baseline (full 4-gate Tiered Pareto Judge)
python3 benches/evolve.py run \
  --target nr_ulccch_6b_full \
  --goal latency \
  --hypothesis "Outline cold CHOICE arms in Unrolled UPER encode for zero-frame SROA" \
  --baseline benches/snapshots/baseline.json \
  --out benches/snapshots/candidate.json

# 3. Compare any two snapshots (latency, throughput, footprint, deep ASM, 4-ISA audit)
python3 benches/evolve.py compare benches/snapshots/baseline.json benches/snapshots/candidate.json --markdown

# 4. Standalone deep ASM & footprint diff
python3 benches/asm_profile.py diff benches/snapshots/baseline.json benches/snapshots/candidate.json --markdown
```

## Benchmark Corpus (51 Tracked Benchmarks)

*(Codec mode suffixes: `table` = `Pure Table` (`--unroll none`), `auto` = `Auto-Unroll` (`--unroll auto`), `guided` = `Hot-Guided` (`--unroll auto --hot ...`), `full` = `Full-Unroll` (`--unroll all`).)*

- **3GPP S1AP APER (`S1AP-PDU`, 16 benchmarks)**:
  - `s1ap_35b_{table,simd,hybrid,unrolled}` — 35B 3-IE `S1SetupRequest` (`tshark 4.2.2` verified)
  - `s1ap_55b_{table,simd,hybrid,unrolled}` — 55B 4-IE `S1SetupRequest` (`eNBname` + 2 Broadcast PLMNs)
  - `s1ap_186b_{table,simd,hybrid,unrolled}` — 186B `>=128B` 2-byte OpenType length `S1SetupRequest` (78-char `eNBname` + 8 `SupportedTAs` x 2 PLMNs, `tshark 4.2.2` verified)
  - `s1ap_mix_{table,simd,hybrid,unrolled}` — Rotating multi-message S1AP L1i pressure mix (35B + 55B + 186B, avg 92B/msg)
- **3GPP LTE / NR / Mini RRC UPER (24 benchmarks)**:
  - `lte_ulccch_6b_{table,simd,unrolled}` — 6B LTE RRC `UL-CCCH-Message` (`RRCConnectionRequest`)
  - `nr_ulccch_6b_{table,simd,unrolled}` — 6B NR RRC `UL-CCCH-Message` (`RRCSetupRequest`)
  - `mini_batch_32x10b_{table,simd,unrolled}` — 41B `MiniMeasurementBatch` (`32x10-bit` `SEQUENCE OF INTEGER`)
  - `mini_fast_ctrl_2b_{table,simd,unrolled}` — 2B `MiniFastControlBlock` (`FixedBitWindow` fusion target)
  - `mini_xlayer_hdr_4b_{table,simd,unrolled}` — 4B Mini-RRC nested fixed-width header (Cross-Layer `FixedBitWindow` fusion target)
  - `mini_batch_struct_32x24b_{table,simd,unrolled}` — `32x24-bit` Mini-RRC `SEQUENCE OF` fixed-width `SEQUENCE` (2-Layer UPER `BatchStruct` SIMD target)
  - `mini_sparse_opt16_{table,simd,unrolled}` — Mini-RRC 16-field sparse `OPTIONAL` `SEQUENCE` (1-Layer `SparsePreamble` dispatch target)
  - `rrc_mix_{table,simd,unrolled}` — Rotating multi-message RRC L1i pressure mix (LTE + NR + MiniBatch + MiniFCB, avg 13.75B/msg)
- **Direct `vasn-simd` Microkernels (11 benchmarks)**:
  - `simd_batch_int_32x8b_off0`, `simd_batch_int_32x8b_off5`
  - `simd_batch_int_32x10b_off0`, `simd_batch_int_32x10b_off5`
  - `simd_batch_int_32x12b_off0`, `simd_batch_int_32x12b_off5`
  - `simd_batch_int_32x16b_off0`
  - `simd_ioc_u16_32keys` (32-key sparse `SimdSoaU16` lookup)
  - `simd_bit_copy_64b_unaligned` (`src_off=3 -> dst_off=5`, 512 bits)
  - `simd_char_str_printable_64b` (64B `eNBname` `validate_printable`)
  - `simd_preamble_64b` (512-bit `popcount_bitmap` + `extract_set_indices`)

## Methodology Notes

- **Zero workspace pollution**: All temporary `.rs`, `.rlib`, `.o`, and benchmark binaries live strictly under `/tmp/vasn_evolve_build/` (deleted automatically on exit unless `--keep-tmp` is passed).
- **Noise control**: 11 timed rounds (`p50` median, `iqr_pct = (p75 - p25) / median * 100`), automatic 1× retry on any `iqr_pct > 5.0%` benchmark, and noise-aware guardrail floor `max(2.0%, 1.5 * iqr_pct)`.
- **Throughput formulas**:
  - `Mpps = 1000.0 / median_ns`
  - `Gbps = (wire_bytes * 8.0) / median_ns`
- **Recording results**: Log every accepted or instructive reverted iteration in [`docs/perf-ledger.md`](../docs/perf-ledger.md) using `evolve.py append-ledger`.
