# `vasn` Performance Self-Evolution Ledger (`docs/perf-ledger.md`)

> Authoritative optimization history for `vasn` APER/UPER codecs, SIMD kernels, and hybrid unrolling passes (see `AGENTS.md §8.3`).

## Entry Protocol

Every optimization iteration **must** be logged below before merging or reverting:

1. **Hypothesis**: Identify the concrete bottleneck (bit-unpacking latency, L1i cache misses, branch mispredicts, IE-ID dispatch, arena bump overhead, etc.) and the targeted ISA/tier.
2. **Assembly & Counter Evidence**: Capture `x86_64` (`objdump`) and `aarch64` (`aarch64-linux-gnu-objdump`) disassembly diffs plus `perf stat` hardware counters (L1i/L1d misses, IPC, branch-misses) when available.
3. **Quantitative Delta**: Record before/after latency (`ns/msg`), throughput (`Mpps` and `Gbps`), and binary footprint (`.text` + `.rodata` bytes).
4. **Conformance Gate**: Must pass **100%** of unit tests, `tshark` adversarial differential tests, and `cargo test --workspace --target aarch64-unknown-linux-gnu` (`qemu-aarch64`). Any failure forces an immediate **Revert**.
5. **Decision**: `Keep` or `Revert` with concise rationale.

---

## Optimization Ledger

| Date | Commit | Target PDU | Hypothesis | Latency (ns/msg) | Throughput (Mpps / Gbps) | `.text` + `.rodata` (bytes) | ASM / Counter Notes | Conformance Gate | Decision |
| :--- | :--- | :--- | :--- | :--- | :--- | :--- | :--- | :--- | :--- |
| 2026-12-18 | `4ba794f` (Phase 3) | S1AP `S1AP-PDU` 35B APER (AVX2+BMI2) | **Entry #0 Baseline**: Tier 0 vs Tier 1 vs Hybrid (`tier2=26, tier0=826`) vs Tier 2 | Dec `625.8` / `384.3` / **`350.6`** / `358.8`; Enc `375.4` / `219.3` / `228.9` / **`219.0`** | Dec `2.85 Mpps / 0.80 Gbps` (Hybrid); Enc `4.57 Mpps / 1.28 Gbps` (T2) | `.rlib`: T0 `1,776,400`, T1 `593,127`, Hybrid `1,482,483`, T2 `603,966` (linked `nm`: 2.82–3.63 MB) | `libvasn_simd.rlib`: 1,009 AVX2+BMI2 ops; 773 NEON ops; `perf` N/A | Bit-exact RT PASS (all 13 modules) | **Baseline (#0)** |
| 2026-12-18 | `4ba794f` (Phase 3) | S1AP `S1AP-PDU` 55B APER (AVX2+BMI2) | **Entry #0 Baseline**: 4-IE `S1SetupRequest` (`eNBname` + 2 PLMNs) | Dec `752.2` / `483.4` / **`459.6`** / `468.3`; Enc `480.6` / **`317.5`** / `327.2` / `320.4` | Dec `2.18 Mpps / 0.96 Gbps` (Hybrid); Enc `3.15 Mpps / 1.39 Gbps` (T1) | Same S1AP modules above | Hybrid beats T2 decode by 1.9% with only 3.1% types in T2 | Bit-exact RT PASS | **Baseline (#0)** |
| 2026-12-18 | `4ba794f` (Phase 3) | LTE RRC `UL-CCCH-Message` 6B UPER (SWAR / AVX2) | **Entry #0 Baseline**: T0 table vs T1 partial vs T2 `FixedBitWindow` (`S-TMSI` 40b) | SWAR Dec `305.2` / `48.3` / **`40.4`**, Enc `243.5` / **`14.2`** / `20.9`; AVX2 Dec `288.5` / `51.0` / **`41.7`**, Enc `259.6` / **`14.4`** / `21.2` | Dec `24.75 Mpps / 1.19 Gbps` (T2); Enc `70.25 Mpps / 3.37 Gbps` (T1) | `.rlib`: T0 `20,906`, T1/T2 `4,116` (`.rodata`); linked `nm`: T0 `18,804`, T1 `12,120`, T2 `1,644` | T2 decode 7.55× faster than T0; T2 encode regresses vs T1 due to `#[inline(always)]` killing `BitWriter` SROA | Bit-exact RT PASS | **Baseline (#0)** |
| 2026-12-18 | `4ba794f` (Phase 3) | NR RRC `UL-CCCH-Message` 6B UPER (SWAR / AVX2) | **Entry #0 Baseline**: T0 table vs T1 partial vs T2 `FixedBitWindow` | SWAR Dec `191.1` / `39.7` / **`31.3`**, Enc `168.5` / **`5.02`** / `12.6`; AVX2 Dec `194.1` / `38.2` / **`32.9`**, Enc `182.4` / **`5.15`** / `14.3` | Dec `31.92 Mpps / 1.53 Gbps` (T2); Enc `199.06 Mpps / 9.56 Gbps` (T1) | `.rlib`: T0 `8,430`, T1/T2 `2,244` (`.rodata`); linked `nm`: T0 `8,339`, T1 `4,783`, T2 `875` | ASM proof: T1 `encode_pdu` = 454 B zero-frame SROA vs T2 = 875 B with 4 callee-saved pushes + 56 B stack frame | Bit-exact RT PASS | **Baseline (#0)** |
| 2026-12-18 | `4ba794f` (Phase 3) | Mini-RRC `MiniMeasurementBatch` 32×10b 41B UPER (SWAR vs AVX2+BMI2) | **Entry #0 Baseline**: 32-elem 10-bit `SEQUENCE OF INTEGER (0..1023)` (`batch_int`, unaligned `off=5`) | SWAR T0/T1/T2 Dec `175.4` / `173.7` / `175.5`, Enc `184.5` / `185.5` / `183.6`; AVX2 Dec **`150.0`** / `164.6` / `161.0`, Enc **`164.3`** / `169.5` / `169.7` | AVX2 T0: Dec `6.67 Mpps / 2.19 Gbps`, Enc `6.08 Mpps / 2.00 Gbps` (vs SWAR `1.87 / 1.78 Gbps`) | `.rlib`: T0 `863`, T1/T2 `684`; linked `nm`: T0 `1,491`, T1 `1,069`, T2 `628` | `k=10, off=5` hits general bit-sliding loop (BMI2 helps +14.5%); aligned `32×16b` SIMD kernel hits `34.39 / 46.56 Gbps` (2.72× / 2.37×) | Bit-exact RT PASS | **Baseline (#0)** |

---

## Detailed Iteration Notes

### Entry #0 — 2026-12-18 — Phase 3 Baseline (`4ba794f`, Phase 3 Working Tree)

- **Reproduction Command**: `./benches/run_phase3_baseline.sh` (zero external dependencies; builds isolated artifacts in `/tmp/vasn_bench_build/` and cleans up automatically on exit).
- **Environment & Toolchain**:
  - **Host CPU**: `Intel(R) Xeon(R) CPU @ 2.30GHz` (4 vCPUs; L1d `64 KiB × 2`, L1i `64 KiB × 2`, L2 `512 KiB × 2`, L3 `45 MiB`; ISA flags include `sse4_1`, `sse4_2`, `avx`, `avx2`, `bmi1`, `bmi2`, `fma`, `popcnt`, `movbe`).
  - **Compiler**: `rustc 1.100.0 (0ef1bc386 2026-11-09)` / `cargo 1.100.0 (3acc79c0c 2026-11-05)`.
  - **Build Profiles**:
    - `SWAR`: `-C opt-level=3` (default `x86_64`, `vasn_simd::ACTIVE_BACKEND = "swar"`).
    - `AVX2+BMI2`: `-C opt-level=3 -C target-feature=+avx2,+bmi2` (`vasn_simd::ACTIVE_BACKEND = "avx2"`).
    - `aarch64 NEON` (disassembly audit): `cargo build --release --target aarch64-unknown-linux-gnu -p vasn-simd`.
  - **Timing Methodology**: [`benches/bench_driver.rs`](../benches/bench_driver.rs) verifies bit-for-bit round-trip identity (`decode -> encode == wire`) for every module before timing, runs warmup iterations (priming caches and `OpenTypeLenPredictor`), then reports the median of 7 timed rounds using `std::hint::black_box` and `std::time::Instant`. Hardware `perf stat` counters were unavailable in this container (`perf` not installed).

#### 1. End-to-End Codec Throughput & Latency (Median of 7 Rounds)

##### `x86_64` Default (`vasn_simd::ACTIVE_BACKEND = swar`)

| Benchmark | Wire Bytes | Dec (ns/msg) | Dec Mpps | Dec Gbps | Enc (ns/msg) | Enc Mpps | Enc Gbps | Dec `[min..max]` ns |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | :--- |
| S1AP 35B (`Tier 0`) | 35 | 654.87 | 1.53 | 0.43 | 393.70 | 2.54 | 0.71 | `[621.05..764.70]` |
| S1AP 35B (`Tier 1`) | 35 | 396.23 | 2.52 | 0.71 | 227.38 | 4.40 | 1.23 | `[389.65..621.85]` |
| S1AP 35B (`Hybrid hot`) | 35 | 361.48 | 2.77 | 0.77 | 233.62 | 4.28 | 1.20 | `[359.24..393.98]` |
| S1AP 35B (`Tier 2`) | 35 | 377.19 | 2.65 | 0.74 | 243.86 | 4.10 | 1.15 | `[374.19..417.02]` |
| S1AP 55B (`Tier 0`) | 55 | 744.87 | 1.34 | 0.59 | 496.06 | 2.02 | 0.89 | `[738.41..763.19]` |
| S1AP 55B (`Tier 1`) | 55 | 498.26 | 2.01 | 0.88 | 325.52 | 3.07 | 1.35 | `[495.64..508.28]` |
| S1AP 55B (`Hybrid hot`) | 55 | 464.88 | 2.15 | 0.95 | 363.54 | 2.75 | 1.21 | `[463.26..492.24]` |
| S1AP 55B (`Tier 2`) | 55 | 488.21 | 2.05 | 0.90 | 352.57 | 2.84 | 1.25 | `[477.97..514.05]` |
| LTE RRC `UL-CCCH` 6B (`Tier 0`) | 6 | 305.17 | 3.28 | 0.16 | 243.45 | 4.11 | 0.20 | `[296.97..316.12]` |
| LTE RRC `UL-CCCH` 6B (`Tier 1`) | 6 | 48.34 | 20.69 | 0.99 | 14.24 | 70.25 | 3.37 | `[46.64..56.26]` |
| LTE RRC `UL-CCCH` 6B (`Tier 2`) | 6 | 40.40 | 24.75 | 1.19 | 20.94 | 47.75 | 2.29 | `[40.16..51.96]` |
| NR RRC `UL-CCCH` 6B (`Tier 0`) | 6 | 191.08 | 5.23 | 0.25 | 168.51 | 5.93 | 0.28 | `[186.05..243.96]` |
| NR RRC `UL-CCCH` 6B (`Tier 1`) | 6 | 39.69 | 25.19 | 1.21 | 5.02 | 199.06 | 9.56 | `[39.26..40.68]` |
| NR RRC `UL-CCCH` 6B (`Tier 2`) | 6 | 31.33 | 31.92 | 1.53 | 12.64 | 79.14 | 3.80 | `[30.37..31.99]` |
| MiniBatch 32×10b 41B (`Tier 0`) | 41 | 175.41 | 5.70 | 1.87 | 184.45 | 5.42 | 1.78 | `[174.36..176.25]` |
| MiniBatch 32×10b 41B (`Tier 1`) | 41 | 173.67 | 5.76 | 1.89 | 185.45 | 5.39 | 1.77 | `[173.34..175.64]` |
| MiniBatch 32×10b 41B (`Tier 2`) | 41 | 175.48 | 5.70 | 1.87 | 183.58 | 5.45 | 1.79 | `[174.56..176.43]` |
| MiniFastCtrlBlock 2B (`Tier 0`) | 2 | 126.34 | 7.92 | 0.13 | 116.75 | 8.57 | 0.14 | `[125.58..126.56]` |
| MiniFastCtrlBlock 2B (`Tier 1`) | 2 | 19.99 | 50.03 | 0.80 | 3.89 | 256.82 | 4.11 | `[19.55..20.45]` |
| MiniFastCtrlBlock 2B (`Tier 2`) | 2 | 13.34 | 74.97 | 1.20 | 3.91 | 255.64 | 4.09 | `[13.22..13.67]` |
| `vasn-simd` `batch_int` 32×10b (`off=5`) | 41 | 106.34 | 9.40 | 3.08 | 72.47 | 13.80 | 4.53 | `[105.41..106.74]` |
| `vasn-simd` `batch_int` 32×12b (`off=0`) | 48 | 45.04 | 22.20 | 8.53 | 57.37 | 17.43 | 6.69 | `[44.97..45.58]` |
| `vasn-simd` `batch_int` 32×16b (`off=0`) | 64 | 40.49 | 24.70 | 12.64 | 26.04 | 38.41 | 19.66 | `[40.21..40.99]` |

##### `x86_64` AVX2+BMI2 (`-C target-feature=+avx2,+bmi2`, `vasn_simd::ACTIVE_BACKEND = avx2`)

| Benchmark | Wire Bytes | Dec (ns/msg) | Dec Mpps | Dec Gbps | Enc (ns/msg) | Enc Mpps | Enc Gbps | Dec `[min..max]` ns |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | :--- |
| S1AP 35B (`Tier 0`) | 35 | 625.76 | 1.60 | 0.45 | 375.44 | 2.66 | 0.75 | `[624.78..660.38]` |
| S1AP 35B (`Tier 1`) | 35 | 384.30 | 2.60 | 0.73 | 219.32 | 4.56 | 1.28 | `[381.47..390.23]` |
| S1AP 35B (`Hybrid hot`) | 35 | 350.63 | 2.85 | 0.80 | 228.91 | 4.37 | 1.22 | `[347.50..356.35]` |
| S1AP 35B (`Tier 2`) | 35 | 358.77 | 2.79 | 0.78 | 218.96 | 4.57 | 1.28 | `[354.32..361.68]` |
| S1AP 55B (`Tier 0`) | 55 | 752.23 | 1.33 | 0.58 | 480.60 | 2.08 | 0.92 | `[739.40..754.21]` |
| S1AP 55B (`Tier 1`) | 55 | 483.42 | 2.07 | 0.91 | 317.53 | 3.15 | 1.39 | `[480.65..487.96]` |
| S1AP 55B (`Hybrid hot`) | 55 | 459.57 | 2.18 | 0.96 | 327.16 | 3.06 | 1.34 | `[458.17..462.77]` |
| S1AP 55B (`Tier 2`) | 55 | 468.28 | 2.14 | 0.94 | 320.39 | 3.12 | 1.37 | `[466.89..474.74]` |
| LTE RRC `UL-CCCH` 6B (`Tier 0`) | 6 | 288.51 | 3.47 | 0.17 | 259.59 | 3.85 | 0.18 | `[286.75..306.17]` |
| LTE RRC `UL-CCCH` 6B (`Tier 1`) | 6 | 51.03 | 19.60 | 0.94 | 14.43 | 69.30 | 3.33 | `[45.90..91.05]` |
| LTE RRC `UL-CCCH` 6B (`Tier 2`) | 6 | 41.66 | 24.00 | 1.15 | 21.15 | 47.29 | 2.27 | `[41.28..46.36]` |
| NR RRC `UL-CCCH` 6B (`Tier 0`) | 6 | 194.05 | 5.15 | 0.25 | 182.38 | 5.48 | 0.26 | `[188.07..224.80]` |
| NR RRC `UL-CCCH` 6B (`Tier 1`) | 6 | 38.21 | 26.17 | 1.26 | 5.15 | 194.24 | 9.32 | `[38.02..38.31]` |
| NR RRC `UL-CCCH` 6B (`Tier 2`) | 6 | 32.90 | 30.39 | 1.46 | 14.32 | 69.84 | 3.35 | `[31.97..33.88]` |
| MiniBatch 32×10b 41B (`Tier 0`) | 41 | 150.01 | 6.67 | 2.19 | 164.34 | 6.08 | 2.00 | `[149.14..152.29]` |
| MiniBatch 32×10b 41B (`Tier 1`) | 41 | 164.57 | 6.08 | 1.99 | 169.54 | 5.90 | 1.93 | `[154.30..270.80]` |
| MiniBatch 32×10b 41B (`Tier 2`) | 41 | 160.95 | 6.21 | 2.04 | 169.66 | 5.89 | 1.93 | `[150.32..171.73]` |
| MiniFastCtrlBlock 2B (`Tier 0`) | 2 | 124.36 | 8.04 | 0.13 | 121.50 | 8.23 | 0.13 | `[123.39..128.86]` |
| MiniFastCtrlBlock 2B (`Tier 1`) | 2 | 20.99 | 47.63 | 0.76 | 5.05 | 198.00 | 3.17 | `[20.57..21.19]` |
| MiniFastCtrlBlock 2B (`Tier 2`) | 2 | 15.88 | 62.97 | 1.01 | 5.67 | 176.49 | 2.82 | `[15.17..17.60]` |
| `vasn-simd` `batch_int` 32×10b (`off=5`) | 41 | 104.22 | 9.60 | 3.15 | 69.23 | 14.44 | 4.74 | `[101.10..120.49]` |
| `vasn-simd` `batch_int` 32×12b (`off=0`) | 48 | 54.62 | 18.31 | 7.03 | 38.53 | 25.96 | 9.97 | `[50.66..64.04]` |
| `vasn-simd` `batch_int` 32×16b (`off=0`) | 64 | 14.89 | 67.16 | 34.39 | 11.00 | 90.94 | 46.56 | `[14.14..16.48]` |

#### 2. Binary Footprint (`.text` & `.rodata`, `-C opt-level=3`)

> **Measurement Note**: Generated Tier 1 / Tier 2 modules annotate `decode`/`encode` with `#[inline]` / `#[inline(always)]`, so standalone `.rlib` objects defer those function bodies to `.rmeta` (hence `lte_t1`/`lte_t2`/`nr_t1`/`nr_t2` show `0 B` `.text` in `.rlib` and materialize when linked into a consumer binary). Both standalone `.rlib` (`objdump -h`) and linked consumer symbol sizes (`nm --print-size`) are reported below.

| Module (`gen-rust` tier mix) | Gen `.rs` Bytes | SWAR `.rlib` `.text` / `.rodata` | AVX2 `.rlib` `.text` / `.rodata` | Linked `bench_swar` `.T` / `.R` | Linked `bench_avx2` `.T` / `.R` |
| :--- | ---: | ---: | ---: | ---: | ---: |
| `s1ap_t0` (`tier0=852`) | 3,614,705 | 1,580,060 / 151,416 | 1,624,724 / 151,676 | 3,505,287 / 135,189 | 3,488,410 / 135,189 |
| `s1ap_t1` (`tier1=852`) | 2,978,486 | 481,069 / 113,356 | 479,771 / 113,356 | 3,085,644 / 112,741 | 3,094,874 / 112,741 |
| `s1ap_hybrid` (`tier0=826, tier2=26`) | 3,600,892 | 1,286,247 / 149,752 | 1,332,471 / 150,012 | 3,516,736 / 134,741 | 3,494,178 / 134,741 |
| `s1ap_t2` (`tier2=852`) | 2,997,920 | 490,272 / 114,340 | 489,626 / 114,340 | 2,693,076 / 112,741 | 2,702,496 / 112,741 |
| `lte_t0` (`tier0=44`) | 132,508 | 15,782 / 5,124 | 15,644 / 5,124 | 13,712 / 5,092 | 13,638 / 5,092 |
| `lte_t1` (`tier1=44`) | 113,776 | 0 / 4,116 | 0 / 4,116 | 12,120 / 0 | 12,300 / 0 |
| `lte_t2` (`tier2=44`) | 119,254 | 0 / 4,116 | 0 / 4,116 | 1,644 / 0 | 1,647 / 0 |
| `nr_t0` (`tier0=21`) | 65,348 | 5,594 / 2,836 | 5,665 / 2,836 | 5,535 / 2,804 | 5,597 / 2,804 |
| `nr_t1` (`tier1=21`) | 57,002 | 0 / 2,244 | 0 / 2,244 | 4,783 / 0 | 4,819 / 0 |
| `nr_t2` (`tier2=21`) | 61,368 | 0 / 2,244 | 0 / 2,244 | 875 / 0 | 878 / 0 |
| `mini_t0` (`tier0=1`) | 7,546 | 551 / 312 | 557 / 312 | 1,179 / 312 | 1,188 / 312 |
| `mini_t1` (`tier1=1`) | 6,700 | 436 / 248 | 442 / 248 | 1,069 / 0 | 1,083 / 0 |
| `mini_t2` (`tier2=1`) | 7,752 | 436 / 248 | 442 / 248 | 628 / 0 | 634 / 0 |
| **Runtime** `libvasn_ir.rlib` | — | 6,726 / 1,519 | 6,113 / 1,519 | — | — |
| **Runtime** `libvasn_simd.rlib` | — | 21,624 / 1,623 | 28,391 / 3,482 | — | — |
| **Runtime** `libvasn_codec_aper.rlib` | — | 52,033 / 789 | 53,936 / 1,524 | — | — |
| **Runtime** `libvasn_codec_uper.rlib` | — | 40,597 / 682 | 41,610 / 1,369 | — | — |

#### 3. Release SIMD Disassembly Audit (`libvasn_simd.rlib`)

- **`x86_64` AVX2+BMI2 (`objdump -d`, `-C target-feature=+avx2,+bmi2`)**: **1,009** AVX2/BMI2 vector & bit-manipulation instructions emitted across `libvasn_simd.rlib`:
  - Memory / broadcast / transitions: `vmovdqu` (141), `vzeroupper` (111), `vmovdqa` (50), `vpbroadcastb` (25), `vpbroadcastq` (18), `vpbroadcastw` (10), `vpbroadcastd` (4).
  - Shuffle / permute / align / pack: `vpshufb` (90), `vpermq` (23), `vpackuswb` (17), `vpalignr` (14), `vpackusdw` (12), `vpunpcklbw` (7), `vpunpckldq` (4), `vpunpckhbw` (4), `vpermd` (4), `vpunpcklwd` (1).
  - Vector ALU / shifts / compare: `vpand` (107), `vpaddq` (85), `vpor` (61), `vpsrlw` (43), `vpxor` (34), `vpaddb` (22), `vpsrlvq` (17), `vpsllw` (17), `vpsllq` (8), `vpsllvq` (5), `vpsubusb` (4), `vpcmpeqd` (3), `vpmovmskb` (2), `vpsrlq` (2), `vpcmpeqb` (1).
  - BMI2 bit-manipulation: `shlx` (41), `shrx` (12), `pext` (3), `bzhi` (2), `pdep` (1).
- **`aarch64` NEON (`aarch64-linux-gnu-objdump -d`, `--target aarch64-unknown-linux-gnu`)**: **773** AdvSIMD vector instructions emitted across `libvasn_simd.rlib`:
  - Permute / table / deinterleave: `tbl` (58), `rev64` (32), `uzp1` (28), `rev16` (14), `xtn` (13), `trn2` (8), `uzp2` (6), `zip1` (3).
  - Vector shifts / bit-insert / select: `ushr` (49), `ushl` (34), `bit` (12), `shrn` (11), `shrn2` (9), `bif` (5), `sli` (4), `bsl` (4).
  - Popcount / horizontal reductions / compare: `cnt` (21), `uaddlp` (16), `uadalp` (8), `addp` (7), `cmhi` (6), `uqsub` (4), `uaddlv` (1), `cmeq` (1).
  - Vector loads / stores / widening ALU: `movi` (66), `add` (63), `mov` (52), `orr` (39), `uxtl` (29), `and` (27), `uaddw` (20), `uaddw2` (20), `uxtl2` (19), `ld1` (14), `dup` (13), `neg` (11), `ld2` (10), `st2` (5).

#### 4. Actionable Phase 5 Optimization Targets Surfaced by Entry #0

1. **Tier 0 `.text` Bloat on Large 3GPP Schemas (`s1ap_t0`: 3.50 MB linked `.T` vs `s1ap_t2`: 2.69 MB)**:
   - *Evidence*: Individual Tier 0 `encode_with_key` functions explode when LLVM inlines `encode_open_type_predicted` closures and per-field table callbacks across every IE match arm (e.g., `HandoverRequestProtocolIesItemValue::encode_with_key` = 77.8 KB, `InitialContextSetupRequestProtocolIesItemValue::encode_with_key` = 75.5 KB in `-C codegen-units=1` inspection). Furthermore, `IR_APER_TYPES`/`IR_MEMBERS` (112–151 KB `.rodata`) are still emitted even under `--force-tier tier1`/`tier2`.
   - *Phase 5 Target*: Replace Tier 0 per-field closures with a single shared `offset_of!` / `FieldLayout` interpreter + `#[inline(never)]` outlined IE open-type arms, and omit static interpreter tables when `tier0_count == 0`. Expected win: **>5× Tier 0 `.text` reduction** and clean L1i Pareto curve for `s1ap_hybrid`.
2. **Tier 2 `#[inline(always)]` Regressing UPER Encode SROA (`nr_t1` 5.02 ns vs `nr_t2` 12.64 ns; `lte_t1` 14.24 ns vs `lte_t2` 20.94 ns)**:
   - *Evidence*: Disassembling `nr_t1::UlCcchMessage::encode_pdu` (454 B) vs `nr_t2::UlCcchMessage::encode_pdu` (875 B) shows `nr_t1` has zero stack frame and keeps `BitWriter` completely in registers (SROA), whereas `nr_t2`'s blanket `#[inline(always)]` inlines cold `CHOICE` siblings that force `BitWriter` onto a 56-byte stack frame with 4 callee-saved pushes (`push %r15/%r14/%r12/%rbx`).
   - *Phase 5 Target*: Enforce `AGENTS.md §3.2` cold-branch outlining (`#[cold] #[inline(never)]`) on non-hot `CHOICE` alternatives and rare `OPTIONAL`/extension branches inside Tier 2 functions so the hot branch preserves register-only SROA (`~5 ns` encode + `~31 ns` decode simultaneously).
3. **Unaligned & Non-Power-of-4 `batch_int` SIMD Kernels (`MiniMeasurementBatch` 32×10-bit at `off=5`)**:
   - *Evidence*: `vasn_simd::ops::batch_int` delivers **2.72× decode (34.39 Gbps)** and **2.37× encode (46.56 Gbps)** on aligned `32×16-bit`, yet `MiniMeasurementBatch` (`k=10` at unaligned `start_bit=5` after the 5-bit UPER length determinant) falls through to `unpack_general_swar` / `pack_general_swar` (`150–161 ns` AVX2 vs `175 ns` SWAR). Also, aligned `32×12-bit` AVX2 unpack (`54.62 ns`) currently trails SWAR (`45.04 ns`) on short `len=32` batches despite AVX2 pack winning (`38.53 ns` vs `57.37 ns`).
   - *Phase 5 Target*: Add unaligned-bit-offset vector pre-shift (`vpsllvq`/`vpsrlvq`/`vpalignr` on x86_64; `vext`+`vshl` on NEON) + dedicated `k=10` AVX2/NEON kernels, and tune the `k=12` AVX2 unpack loop/tail threshold for `len=32`.
4. **S1AP `ProtocolIE-Container` Open-Type & Framing Overhead (`350–460 ns` for 35–55 B)**:
   - *Evidence*: Hybrid hot S1AP decode already beats full Tier 2 (`350.6 ns` vs `358.8 ns` on 35 B; `459.6 ns` vs `468.3 ns` on 55 B) by keeping 96.9% of types out of L1i, yet 350 ns for 3 IEs leaves significant headroom in per-IE `BitReader` sub-slice framing, `lookup_ioc_aper` dispatch, and `PaddedSlice` unchecked refill adoption inside generated `decode_pdu`.
   - *Phase 5 Target*: Use `PaddedSlice` fast-path refill + specialized direct ProcedureCode/IE-ID jump tables for hot Tier 2 `ProtocolIE-Container` loops.

<!--
### YYYY-MM-DD — <Short Title> (`<commit>`)
- **Target PDU / Corpus**:
- **Hypothesis**:
- **Change Summary**:
- **x86_64 ASM Diff**:
- **aarch64 ASM Diff**:
- **Metrics Delta**:
  - Latency: `X ns/msg -> Y ns/msg` (`±Z%`)
  - Throughput: `X Mpps / A Gbps -> Y Mpps / B Gbps`
  - Footprint: `.text` `X -> Y` B, `.rodata` `X -> Y` B
  - Counters: `L1i-miss`, `branch-miss`, `IPC`
- **Conformance Gate**: `cargo test`, `qemu-aarch64`, `tshark` differential
- **Decision & Rationale**: `Keep` / `Revert`
-->
