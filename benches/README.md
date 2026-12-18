# `vasn` Performance & Footprint Benchmark Harness (`benches/`)

Zero-external-dependency release microbenchmark and binary-footprint harness for `vasn` (`AGENTS.md §8.3`).

## Files

- [`run_phase3_baseline.sh`](./run_phase3_baseline.sh): Self-contained, reproducible end-to-end runner that:
  1. Compiles release runtime rlibs (`vasn-ir`, `vasn-simd`, `vasn-codec-aper`, `vasn-codec-uper`, `vasn-compiler-cli`) into isolated build directories under `/tmp/vasn_bench_build/` (never colliding with workspace `target/`):
     - Default `x86_64` (`SWAR`) -> `/tmp/vasn_bench_build/target_swar`
     - `RUSTFLAGS="-C target-feature=+avx2,+bmi2"` (`AVX2+BMI2`) -> `/tmp/vasn_bench_build/target_avx2`
     - `aarch64-unknown-linux-gnu` (`NEON`, when target is installed) -> `/tmp/vasn_bench_build/target_aarch64`
  2. Invokes `vasn-compiler-cli gen-rust` to generate real 3GPP and Mini-RRC `#![no_std]` Rust codec modules:
     - **S1AP `S1AP-PDU`** (APER, `.specs/3gpp/s1ap/*.asn`): `--force-tier tier0`, `--force-tier tier1`, Hybrid hot profile (`--hot S1AP-PDU --hot S1SetupRequest --hot Global-ENB-ID --hot SupportedTAs-Item`), and `--force-tier tier2`.
     - **LTE RRC `UL-CCCH-Message`** (UPER, `.specs/3gpp/lte-rrc/*.asn`): Tier 0 / Tier 1 / Tier 2.
     - **NR RRC `UL-CCCH-Message`** (UPER, `.specs/3gpp/nr-rrc/*.asn`): Tier 0 / Tier 1 / Tier 2.
     - **Mini-RRC `MiniMeasurementBatch` + `MiniFastControlBlock`** (UPER, `tests/fixtures/rrc_mini.asn`): Tier 0 / Tier 1 / Tier 2.
  3. Compiles all 13 generated codec crates at `-C opt-level=3 -D warnings` for both `SWAR` and `AVX2+BMI2`, and reports exact `.text` and `.rodata` byte footprints via `objdump -h` (library `.rlib` objects) and `nm --print-size` (linked consumer binary symbols).
  4. Links and runs [`bench_driver.rs`](./bench_driver.rs) (`-C opt-level=3`) under `SWAR` and `AVX2+BMI2`.
  5. Audits emitted SIMD instruction families in release `libvasn_simd.rlib` via `objdump -d` (`x86_64 AVX2+BMI2`) and `aarch64-linux-gnu-objdump -d` (`aarch64 NEON`).
- [`bench_driver.rs`](./bench_driver.rs): Zero-dependency release Rust microbenchmark driver using `std::hint::black_box` and `std::time::Instant`. Verifies bit-for-bit round-trip identity (`decode -> encode == wire`) on every codec tier before timing, runs warmup iterations (priming CPU caches and `OpenTypeLenPredictor`), and reports median latency (`ns/msg`), `[min..max]` spread across 7 rounds, packet rate (`Mpps`), and wire throughput (`Gbps`).

## Usage

```bash
# Run full Phase 3 baseline suite and automatically remove /tmp/vasn_bench_build on exit
./benches/run_phase3_baseline.sh

# Keep /tmp/vasn_bench_build for follow-up objdump / nm / perf inspection
./benches/run_phase3_baseline.sh --keep-tmp

# Override temporary build directory
VASN_BENCH_DIR=/tmp/my_vasn_bench ./benches/run_phase3_baseline.sh
```

## Methodology Notes

- **Zero external dependencies**: Uses only `rustc`, `cargo`, `objdump`, `nm`, `awk`, and `std::time::Instant` + `std::hint::black_box`.
- **Zero workspace pollution**: All temporary `.rs`, `.rlib`, `.o`, and benchmark binaries live strictly under `/tmp/vasn_bench_build/` (deleted automatically on exit unless `--keep-tmp` is passed).
- **Throughput formulas**:
  - `Mpps = 1000.0 / median_ns`
  - `Gbps = (wire_bytes * 8.0) / median_ns` (equivalent to `wire_bytes * 8 bits / (median_ns * 1e-9 s) / 1e9`)
- **Recording results**: Log every optimization hypothesis, assembly diff, metric delta, conformance gate, and Keep/Revert decision in [`docs/perf-ledger.md`](../docs/perf-ledger.md).
