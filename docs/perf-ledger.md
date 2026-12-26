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
| 2026-12-18 | `e7063a5` | S1AP 35B/55B/186B/Mix, LTE/NR RRC, MiniBatch, 11 SIMD Kernels | **Entry #1**: Extended Baseline: 11-round IQR anti-jitter harness, 186B >=128B OpenType S1AP, multi-msg L1i mixes, 4-ISA ASM profiler | See detailed section | See detailed section | `s1ap_t0` `.T` `3,489,699`->`3,489,699`; `s1ap_hybrid` tot `3,630,268`->`3,630,268` (`+0.0%`) | AVX2=1009, NEON=773, SVE=330, AVX512=711 | PASS | **Keep** |
| 2026-12-18 | `366cb9c` (`M1` Track A) | S1AP Tier 0 / Hybrid / Tier 1 / Tier 2 (.text & .rodata + Encode) | **Entry #2**: Replace monomorphized encode_open_type_predicted closures in non-hot arms with #[inline(never)] encode_open_type_dyn, pass &mut OpenTypeLenPredictor directly (eliminating 128B stack clones), and omit dead IR interpreter tables when tier0==0 | `s1ap_35b_hybrid.enc`: `206.15` -> `173.42` (`-15.9%`) | `5.77 Mpps / 1.61 Gbps` | `s1ap_t0` `.T` `3,489,699`->`756,648`; `s1ap_hybrid` tot `3,630,268`->`913,947` (`-74.8%`) | AVX2=1004, NEON=627, SVE=379, AVX512=711 | PASS (`test` + `clippy` + `qemu-aarch64` NEON/SVE + `tshark`) | **Keep** |
| 2026-12-18 | `1e57b06` (`M1` Track B) | NR RRC & LTE RRC UL-CCCH 6B UPER (Tier 2 Encode + RRC Mix) | **Entry #3**: Replace blanket #[inline(always)] on multi-arm Tier 2 UPER CHOICE/container encode with targeted inline + outline cold CHOICE extension/escaping arms to restore zero-frame BitWriter register SROA | `nr_ulccch_6b_t2.enc`: `12.83` -> `6.67` (`-48.0%`); `lte_ulccch_6b_t2.enc`: `17.60` -> `4.24` (`-75.9%`) | `149.93 Mpps / 7.20 Gbps` (NR); `235.85 Mpps / 11.32 Gbps` (LTE) | `s1ap_t0` `.T` `756,648`->`756,648`; `s1ap_hybrid` tot `913,947`->`911,833` (`-0.2%`) | AVX2=1004, NEON=627, SVE=379, AVX512=711 | PASS (`test` + `clippy` + `qemu-aarch64` NEON/SVE + `tshark`) | **Keep** |
| 2026-12-18 | `4f145bd` (`M1` Track C) | MiniBatch 32x10b (off=5), RRC Mix & 6-ISA batch_int Kernels | **Entry #4**: Add 6-ISA (AVX2/AVX-512/SSE4.2/NEON/SVE/SWAR) k=10 unpack/pack, unaligned SIMD pre-shift/post-splice, zero-overhang k=12 pack, MaybeUninit zero-memset decode, and u8 batch_int UPER specialization | `mini_batch_32x10b_t2.dec`: `129.89` -> `60.20` (`-53.6%`) | `16.61 Mpps / 5.45 Gbps` | `s1ap_t0` `.T` `756,648`->`756,648`; `s1ap_hybrid` tot `911,833`->`911,833` (`+0.0%`) | AVX2=1972, NEON=1067, SVE=666, AVX512=1178 | PASS (`test` + `clippy` + `qemu-aarch64` NEON/SVE + `tshark`) | **Keep** |
| 2026-12-18 | `4428a18` (`M1` Track D) | S1AP 35B/55B/186B/Mix Hybrid & Tier 2 + NR/LTE Decode | **Entry #5**: Eliminate redundant double lookup_ioc_aper before match key in decode_with_key, replace byte-by-byte refill_tail with O(1) register-returning load_refill_word, add aligned BitReader/BitWriter fast paths & inline <128B OpenType/fixed-octet specializations | `s1ap_35b_hybrid.dec`: `355.07` -> `226.98` (`-36.1%`); `enc`: `169.60` -> `82.76` (`-51.2%`) | `4.41 Mpps` Dec / `12.08 Mpps` Enc | `s1ap_t0` `.T` `756,648`->`785,858`; `s1ap_hybrid` tot `911,833`->`930,812` (`+2.1%`) | AVX2=1934, NEON=1068, SVE=666, AVX512=1140 | PASS (`test` + `clippy` + `qemu-aarch64` NEON/SVE + `tshark`) | **Keep** |
| 2026-12-20 | `487752b..0b32807` (`M3` Stage 1→3B) | 17-Stream 3GPP Corpus (`s1`/`lte_uu`/`nr_uu` Pure Table & Auto-Unroll) | **Entry #6**: True Pure Table Engine (`ext_count > 0`, `CHOICE`, `KeyedOpenType`, `FastExtEnum`, zero-Drop `AsnOpt<T>`, pruned IR, custom dispatch, inline micro-ops, `BitWindowRun`, `SeqOfTableStruct`, `BatchConstrainedInt`) + orthogonal `--unroll=none\|auto\|all` + `--hot` | Pure Table matches/beats legacy `v0.3.0` baseline across S1AP/LTE/NR while eliminating all non-table fallback bloat | `nr_reconfig_908b`: `0.94 / 1.25 Gbps`; `s1ap_1148b`: `1.34 / 1.64 Gbps` | Minimal stripped `.so` (`-O3` `no_std`): `s1` `1,452 -> 311 KiB` (-78.6%), `lte_uu` `2,690 -> 363 KiB` (-86.5%), `nr_uu` `2,718 -> 355 KiB` (-86.9%) | Zero relocations on custom dispatch; 7 monolithic files split into 46 modules (`14dc7de`) | PASS (`test` + `clippy` + `tshark`) | **Keep** |
| 2026-12-21 | `8f6dcf9` (`M4` Flat-IE / `v0.4.0`) | S1AP / X2AP / NGAP (`--flatten-protocol-ie`) | **Entry #7**: Automatic 3GPP ProtocolIE structural flattening (L1-List/ChoiceExt, L2 containers, L3 stable `Option<&'a FooExt>`, top-level PDU envelope, zero residual `ProtocolExtensionField*` & `APER_IOC_TABLES`) | `s1ap_35b_table`: `738 -> 490 ns` (**1.51×**); `s1ap_117b_table`: `1,185 -> 726 ns` (**1.63×**); `s1ap_1148b`: `6,836 -> 5,830 ns` | S1AP Flat Table up to `1.58 / 1.88 Gbps` | S1AP `.rodata` **-24.7%** (`S1apPdu` shrunk to `40 B`) | Sequential IE cursor + zero shell allocation | PASS (`test` + `clippy` + `tshark`) | **Keep** |
| 2026-12-21 | `6c7f667` (`M5` / `P0-0`) | Full 17-Stream 3GPP Corpus (UPER & APER) | **Entry #8**: Full-chain zero-`memcpy` in-place `__decode_into(dst: *mut Self)`, unified single zero-copy `decode_pdu -> Result<&'a mut Self>`, CGU `fields_fast` deduplication (`23.2 -> 7.1 KB`), and opt-in `FlatIeOps` dead-stripping | `nr_cell_group_611b`: Auto `32,776 -> 12,429` (**2.64×**), Guided `43,369 -> 11,693` (**3.71×**); `lte_reconfig_452b`: Guided `12,156 -> 6,083` (**2.00×**); `nr_ue_cap_1323b`: Guided `36,979 -> 23,343` (**1.58×**) | 100% strict monotonicity `Table >= Auto >= Guided` across all 17 streams | Stripped `.so`: `s1_table` `226.8 KiB` (**-79 KB**), `lte_uu_auto` `927.1 KiB` (**-11.3%**), `nr_uu_auto` `888.0 KiB` (**-12.3%**) | `objdump`: `0 / 1,779` decode funcs `>= 512 B` frame (max `440 B` vs `81,920 B`) | PASS (`test` + `clippy` + `no_std` + `desktop` + `tshark`) | **Keep** |
| 2026-12-21 | `2fdeb30` + `3be36d5` (`M6` / `M6-B`) | LTE/NR RRC `UE-Capability` & 17-Stream Corpus (UPER) | **Entry #9**: Unified 1-bit 6-ISA `vasn_simd::ops::bit_bool` (`SWAR`/`SSE4.2`/`AVX2`/`AVX-512`/`NEON`/`SVE`), adaptive `#[repr(u8/u16)]` non-extensible enums + 0-bit single-variant enum shortcuts, 6-ISA `BatchBool` (`M6`), and outlined 6-ISA `UnitEnumRun` (`M6-B`, later reverted in `#11`) | `lte_ue_cap_250b`: Table `23,476/21,939 -> 4,170/3,447` (**5.63×/6.36×**), Guided `5,615/4,311 -> 1,374/801` (**4.09×/5.38×**); `lte_biz_mix_table`: `10,169/8,866 -> 5,389/4,343` (**1.89×/2.04×**); `nr_ue_cap_1323b`: Table Dec `48,788 -> 46,814` (-4.0%), Guided Dec `23,343 -> 22,362` (-4.2%); `mini_sparse_opt16_table` Dec `-18.5%` | `lte_ue_cap_250b_guided`: **`1.46 / 2.50 Gbps`**, `AVX2/SWAR = 1.23×` (was `1.05×`) | `.rlib` `.rodata`: `nr_biz_table` `205.1 -> 192.9 KB` (**-12.2 KB / -6.0%**), `lte_biz_table` `187.3 -> 180.0 KB` (**-7.4 KB / -3.9%**) | `M6` (`2fdeb30`) kept; `M6-B` (`3be36d5`) superseded & reverted in Entry `#11` | PASS (`test` + `clippy` + `no_std` + `desktop` + `tshark`) | **Keep `M6` / Revert `M6-B`** |
| 2026-12-21 | `cbd56af` (`M6-B` Fix) | NR/LTE RRC Table & Unrolled Encode/Decode (6-ISA `bit_bool` + UPER Table) | **Entry #10**: Fix `UnitEnumRun` encode regressions via 6-ISA `any_opt_u8_present`, multi-width `opt_u8` lanes (AVX2 `16/8/4`, SSE4.2 `8/4`, NEON Q/D `16/8` & `8/4`), `min_run=4`, and `#[cold]` sibling tail-call dispatch | Eliminated `UnitEnumRun` table encode regressions (`nr_ue_cap_auto` Enc `-7.8%`), but `AVX2/SWAR` did not materially improve once VM SWAR jitter was accounted for, and `UnitEnumRun` covers only ~3–5% of NR runtime | `lte_ue_cap_guided`: `1.47 / 2.29 Gbps` | `.rlib` total vs P0: `nr_biz_table -11.4 KB`, `lte_biz_table -7.2 KB` | `encode_struct_from_trusted` `495` insns, `0` spills; superseded by Entry `#11` revert | PASS (`test` + `clippy` + `no_std` + `desktop` + `tshark`) | **Reverted (#11)** |
| 2026-12-21 | `20d118c` (`M6` Clean C1 `2fdeb30`) | Full 17-Stream 3GPP Corpus — Same-Minute A/B vs `M5 / P0-0` (`6c7f667`) | **Entry #11**: Revert narrow-ROI `M6-B / UnitEnumRun` (`3be36d5` + `cbd56af`) back to clean `M6` (`2fdeb30`: adaptive `#[repr(u8/u16)]` enums + 0-bit single-variant enum shortcut + 6-ISA `bit_bool` + `BatchBool`) and run same-minute back-to-back A/B vs `M5 / P0-0` | **Same-minute A/B (AVX2)**: `lte_ue_cap_250b`: Table `23,091/21,420 -> 4,293/3,564` (**5.38×/6.01×**), Auto `6,755/5,775 -> 3,413/2,780` (**1.98×/2.08×**), Guided `5,569/4,173 -> 1,371/815` (**4.06×/5.12×**); `lte_biz_mix`: Table **1.87×/2.02×**, Auto **1.20×/1.25×**, Guided **1.41×/1.42×**; SWAR NR decode `-1.5% ~ -3.1%` | `lte_ue_cap_250b_guided`: **`1.46 / 2.45 Gbps`**, `AVX2/SWAR = 1.25× / 1.18×` | `.rlib` vs P0: `nr_biz_table -2.7 KB`, `nr_biz_auto -2.3 KB`, `lte_biz_table -1.4 KB`, `lte_biz_auto -2.5 KB` | ASM proof: `decode_struct_into_trusted` (385 insns) & `decode_field_trusted` (1,197 insns) 100% instruction-identical to `P0-0`; `+11%` AVX2 swing on `nr_meas_rpt` proved to be 16B linker alignment (`0x...a10 -> 0x...ca0`, Intel Xeon 32B JCC/uop-cache effect) | PASS (`test` + `clippy` + `no_std` + `desktop` + `tshark`) | **Keep (`M6` Clean)** |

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

### Entry #1 — 2026-12-18 — Phase 5 Extended Self-Evolution Baseline (42 Benches + 4-ISA ASM) (`e7063a5`)

- **Target PDU / Corpus**: S1AP 35B/55B/186B/Mix, LTE/NR RRC, MiniBatch, 11 SIMD Kernels
- **Hypothesis**: Entry #1 Extended Baseline: 11-round IQR anti-jitter harness, 186B >=128B OpenType S1AP, multi-msg L1i mixes, 4-ISA ASM profiler
- **Conformance Gate**: PASS
- **Decision**: **Keep**
- **Notes**: Canonical snapshot saved to benches/snapshots/baseline.json; all 42 benchmarks verified bit-exact.

Baseline: e7063a5 (2026-12-18T16:18:25Z)  vs  Candidate: e7063a5 (2026-12-18T16:18:25Z)

### Benchmark Latency & Throughput Delta (`AVX2+BMI2`)
| Benchmark | Bytes | Base Dec (ns) | Cand Dec (ns) | Dec Delta | Base Enc (ns) | Cand Enc (ns) | Enc Delta | Cand IQR% |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `s1ap_35b_t0` | 35 | 600.71 | 600.71 | +0.0% | 366.15 | 366.15 | +0.0% | 2.5% |
| `s1ap_35b_t1` | 35 | 385.35 | 385.35 | +0.0% | 206.29 | 206.29 | +0.0% | 4.1% |
| `s1ap_35b_hybrid` | 35 | 329.77 | 329.77 | +0.0% | 206.15 | 206.15 | +0.0% | 5.6%* |
| `s1ap_35b_t2` | 35 | 330.38 | 330.38 | +0.0% | 203.73 | 203.73 | +0.0% | 3.8% |
| `s1ap_55b_t0` | 55 | 674.06 | 674.06 | +0.0% | 439.82 | 439.82 | +0.0% | 5.9%* |
| `s1ap_55b_t1` | 55 | 467.27 | 467.27 | +0.0% | 295.48 | 295.48 | +0.0% | 6.4%* |
| `s1ap_55b_hybrid` | 55 | 433.82 | 433.82 | +0.0% | 302.52 | 302.52 | +0.0% | 3.5% |
| `s1ap_55b_t2` | 55 | 437.64 | 437.64 | +0.0% | 284.41 | 284.41 | +0.0% | 4.7% |
| `s1ap_186b_t0` | 186 | 1523.09 | 1523.09 | +0.0% | 1198.34 | 1198.34 | +0.0% | 2.2% |
| `s1ap_186b_t1` | 186 | 856.24 | 856.24 | +0.0% | 665.44 | 665.44 | +0.0% | 4.2% |
| `s1ap_186b_hybrid` | 186 | 753.34 | 753.34 | +0.0% | 687.27 | 687.27 | +0.0% | 3.3% |
| `s1ap_186b_t2` | 186 | 785.55 | 785.55 | +0.0% | 716.66 | 716.66 | +0.0% | 4.6% |
| `s1ap_mix_t0` | 92 | 934.82 | 934.82 | +0.0% | 686.60 | 686.60 | +0.0% | 2.9% |
| `s1ap_mix_t1` | 92 | 599.73 | 599.73 | +0.0% | 415.19 | 415.19 | +0.0% | 4.6% |
| `s1ap_mix_hybrid` | 92 | 534.67 | 534.67 | +0.0% | 420.64 | 420.64 | +0.0% | 4.5% |
| `s1ap_mix_t2` | 92 | 534.26 | 534.26 | +0.0% | 399.07 | 399.07 | +0.0% | 4.4% |
| `lte_ulccch_6b_t0` | 6 | 240.91 | 240.91 | +0.0% | 207.36 | 207.36 | +0.0% | 3.4% |
| `lte_ulccch_6b_t1` | 6 | 41.53 | 41.53 | +0.0% | 13.81 | 13.81 | +0.0% | 4.5% |
| `lte_ulccch_6b_t2` | 6 | 36.66 | 36.66 | +0.0% | 17.46 | 17.46 | +0.0% | 4.2% |
| `nr_ulccch_6b_t0` | 6 | 153.07 | 153.07 | +0.0% | 140.38 | 140.38 | +0.0% | 5.3%* |
| `nr_ulccch_6b_t1` | 6 | 34.68 | 34.68 | +0.0% | 6.42 | 6.42 | +0.0% | 4.8% |
| `nr_ulccch_6b_t2` | 6 | 30.38 | 30.38 | +0.0% | 12.02 | 12.02 | +0.0% | 6.4%* |
| `mini_batch_32x10b_t0` | 41 | 137.80 | 137.80 | +0.0% | 156.57 | 156.57 | +0.0% | 5.0% |
| `mini_batch_32x10b_t1` | 41 | 138.13 | 138.13 | +0.0% | 153.02 | 153.02 | +0.0% | 4.0% |
| `mini_batch_32x10b_t2` | 41 | 136.90 | 136.90 | +0.0% | 156.93 | 156.93 | +0.0% | 4.0% |
| `mini_fast_ctrl_2b_t0` | 2 | 106.36 | 106.36 | +0.0% | 96.46 | 96.46 | +0.0% | 6.1%* |
| `mini_fast_ctrl_2b_t1` | 2 | 17.39 | 17.39 | +0.0% | 2.79 | 2.79 | +0.0% | 7.3%* |
| `mini_fast_ctrl_2b_t2` | 2 | 13.57 | 13.57 | +0.0% | 3.66 | 3.66 | +0.0% | 7.6%* |
| `rrc_mix_t0` | 13.75 | 174.72 | 174.72 | +0.0% | 163.24 | 163.24 | +0.0% | 5.4%* |
| `rrc_mix_t1` | 13.75 | 59.71 | 59.71 | +0.0% | 45.12 | 45.12 | +0.0% | 3.9% |
| `rrc_mix_t2` | 13.75 | 53.97 | 53.97 | +0.0% | 48.62 | 48.62 | +0.0% | 3.9% |
| `simd_batch_int_32x8b_off0` | 32 | 12.74 | 12.74 | +0.0% | 10.79 | 10.79 | +0.0% | 6.5%* |
| `simd_batch_int_32x8b_off5` | 33 | 86.49 | 86.49 | +0.0% | 57.09 | 57.09 | +0.0% | 3.9% |
| `simd_batch_int_32x10b_off0` | 40 | 94.05 | 94.05 | +0.0% | 56.26 | 56.26 | +0.0% | 10.2%* |
| `simd_batch_int_32x10b_off5` | 41 | 90.65 | 90.65 | +0.0% | 54.93 | 54.93 | +0.0% | 5.9%* |
| `simd_batch_int_32x12b_off0` | 48 | 12.00 | 12.00 | +0.0% | 32.41 | 32.41 | +0.0% | 4.3% |
| `simd_batch_int_32x12b_off5` | 49 | 105.94 | 105.94 | +0.0% | 60.62 | 60.62 | +0.0% | 4.3% |
| `simd_batch_int_32x16b_off0` | 64 | 12.64 | 12.64 | +0.0% | 9.17 | 9.17 | +0.0% | 4.3% |
| `simd_ioc_u16_32keys` | 64 | 2.82 | 2.82 | +0.0% | - | - | - | 3.9% |
| `simd_bit_copy_64b_unaligned` | 64 | 50.32 | 50.32 | +0.0% | - | - | - | 7.2%* |
| `simd_char_str_printable_64b` | 64 | 4.84 | 4.84 | +0.0% | - | - | - | 1.2% |
| `simd_preamble_64b` | 64 | 10.55 | 10.55 | +0.0% | 297.68 | 297.68 | +0.0% | 3.7% |

### Benchmark Latency & Throughput Delta (`SWAR`)
| Benchmark | Bytes | Base Dec (ns) | Cand Dec (ns) | Dec Delta | Base Enc (ns) | Cand Enc (ns) | Enc Delta | Cand IQR% |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `s1ap_35b_t0` | 35 | 589.83 | 589.83 | +0.0% | 382.90 | 382.90 | +0.0% | 4.5% |
| `s1ap_35b_t1` | 35 | 347.23 | 347.23 | +0.0% | 196.16 | 196.16 | +0.0% | 4.0% |
| `s1ap_35b_hybrid` | 35 | 308.79 | 308.79 | +0.0% | 231.86 | 231.86 | +0.0% | 4.7% |
| `s1ap_35b_t2` | 35 | 320.88 | 320.88 | +0.0% | 204.25 | 204.25 | +0.0% | 4.6% |
| `s1ap_55b_t0` | 55 | 680.90 | 680.90 | +0.0% | 456.94 | 456.94 | +0.0% | 4.6% |
| `s1ap_55b_t1` | 55 | 476.97 | 476.97 | +0.0% | 286.99 | 286.99 | +0.0% | 3.8% |
| `s1ap_55b_hybrid` | 55 | 421.29 | 421.29 | +0.0% | 318.09 | 318.09 | +0.0% | 3.8% |
| `s1ap_55b_t2` | 55 | 406.50 | 406.50 | +0.0% | 293.60 | 293.60 | +0.0% | 3.5% |
| `s1ap_186b_t0` | 186 | 1573.36 | 1573.36 | +0.0% | 1278.49 | 1278.49 | +0.0% | 4.0% |
| `s1ap_186b_t1` | 186 | 888.05 | 888.05 | +0.0% | 727.98 | 727.98 | +0.0% | 3.8% |
| `s1ap_186b_hybrid` | 186 | 804.43 | 804.43 | +0.0% | 752.81 | 752.81 | +0.0% | 4.2% |
| `s1ap_186b_t2` | 186 | 811.26 | 811.26 | +0.0% | 740.36 | 740.36 | +0.0% | 7.9%* |
| `s1ap_mix_t0` | 92 | 937.72 | 937.72 | +0.0% | 714.27 | 714.27 | +0.0% | 3.1% |
| `s1ap_mix_t1` | 92 | 573.66 | 573.66 | +0.0% | 424.70 | 424.70 | +0.0% | 4.3% |
| `s1ap_mix_hybrid` | 92 | 523.88 | 523.88 | +0.0% | 499.03 | 499.03 | +0.0% | 6.9%* |
| `s1ap_mix_t2` | 92 | 529.84 | 529.84 | +0.0% | 423.46 | 423.46 | +0.0% | 3.1% |
| `lte_ulccch_6b_t0` | 6 | 247.00 | 247.00 | +0.0% | 196.32 | 196.32 | +0.0% | 2.5% |
| `lte_ulccch_6b_t1` | 6 | 41.36 | 41.36 | +0.0% | 13.82 | 13.82 | +0.0% | 5.2%* |
| `lte_ulccch_6b_t2` | 6 | 37.20 | 37.20 | +0.0% | 17.17 | 17.17 | +0.0% | 6.5%* |
| `nr_ulccch_6b_t0` | 6 | 147.73 | 147.73 | +0.0% | 140.99 | 140.99 | +0.0% | 4.5% |
| `nr_ulccch_6b_t1` | 6 | 38.10 | 38.10 | +0.0% | 6.77 | 6.77 | +0.0% | 8.7%* |
| `nr_ulccch_6b_t2` | 6 | 28.92 | 28.92 | +0.0% | 12.00 | 12.00 | +0.0% | 6.3%* |
| `mini_batch_32x10b_t0` | 41 | 171.56 | 171.56 | +0.0% | 173.12 | 173.12 | +0.0% | 2.9% |
| `mini_batch_32x10b_t1` | 41 | 179.06 | 179.06 | +0.0% | 172.18 | 172.18 | +0.0% | 5.2%* |
| `mini_batch_32x10b_t2` | 41 | 174.97 | 174.97 | +0.0% | 175.15 | 175.15 | +0.0% | 7.0%* |
| `mini_fast_ctrl_2b_t0` | 2 | 100.98 | 100.98 | +0.0% | 107.51 | 107.51 | +0.0% | 2.8% |
| `mini_fast_ctrl_2b_t1` | 2 | 18.67 | 18.67 | +0.0% | 3.79 | 3.79 | +0.0% | 11.4%* |
| `mini_fast_ctrl_2b_t2` | 2 | 12.61 | 12.61 | +0.0% | 3.24 | 3.24 | +0.0% | 6.8%* |
| `rrc_mix_t0` | 13.75 | 181.64 | 181.64 | +0.0% | 163.18 | 163.18 | +0.0% | 2.6% |
| `rrc_mix_t1` | 13.75 | 68.59 | 68.59 | +0.0% | 47.73 | 47.73 | +0.0% | 4.9% |
| `rrc_mix_t2` | 13.75 | 65.96 | 65.96 | +0.0% | 51.50 | 51.50 | +0.0% | 3.9% |
| `simd_batch_int_32x8b_off0` | 32 | 9.85 | 9.85 | +0.0% | 11.62 | 11.62 | +0.0% | 6.2%* |
| `simd_batch_int_32x8b_off5` | 33 | 115.21 | 115.21 | +0.0% | 61.50 | 61.50 | +0.0% | 2.5% |
| `simd_batch_int_32x10b_off0` | 40 | 127.80 | 127.80 | +0.0% | 62.93 | 62.93 | +0.0% | 2.3% |
| `simd_batch_int_32x10b_off5` | 41 | 123.99 | 123.99 | +0.0% | 64.89 | 64.89 | +0.0% | 5.0%* |
| `simd_batch_int_32x12b_off0` | 48 | 38.57 | 38.57 | +0.0% | 52.10 | 52.10 | +0.0% | 3.3% |
| `simd_batch_int_32x12b_off5` | 49 | 140.59 | 140.59 | +0.0% | 71.22 | 71.22 | +0.0% | 4.4% |
| `simd_batch_int_32x16b_off0` | 64 | 33.89 | 33.89 | +0.0% | 21.88 | 21.88 | +0.0% | 4.2% |
| `simd_ioc_u16_32keys` | 64 | 7.99 | 7.99 | +0.0% | - | - | - | 4.7% |
| `simd_bit_copy_64b_unaligned` | 64 | 52.78 | 52.78 | +0.0% | - | - | - | 4.0% |
| `simd_char_str_printable_64b` | 64 | 57.79 | 57.79 | +0.0% | - | - | - | 4.9% |
| `simd_preamble_64b` | 64 | 13.43 | 13.43 | +0.0% | 322.99 | 322.99 | +0.0% | 3.5% |

### Linked Symbol Footprint Delta (`bench_avx2`, `nm --print-size`)
| Module | Base `.T` | Cand `.T` | Delta `.T` | Base Total | Cand Total | Delta Total |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: |
| `s1ap_t0` | 3,489,699 | 3,489,699 | +0.0% | 3,624,888 | 3,624,888 | +0.0% |
| `s1ap_t1` | 3,096,164 | 3,096,164 | +0.0% | 3,208,905 | 3,208,905 | +0.0% |
| `s1ap_hybrid` | 3,495,527 | 3,495,527 | +0.0% | 3,630,268 | 3,630,268 | +0.0% |
| `s1ap_t2` | 2,704,322 | 2,704,322 | +0.0% | 2,817,063 | 2,817,063 | +0.0% |
| `lte_t0` | 13,638 | 13,638 | +0.0% | 18,730 | 18,730 | +0.0% |
| `lte_t1` | 12,300 | 12,300 | +0.0% | 12,300 | 12,300 | +0.0% |
| `lte_t2` | 1,647 | 1,647 | +0.0% | 1,647 | 1,647 | +0.0% |
| `nr_t0` | 5,597 | 5,597 | +0.0% | 8,401 | 8,401 | +0.0% |
| `nr_t1` | 4,819 | 4,819 | +0.0% | 4,819 | 4,819 | +0.0% |
| `nr_t2` | 878 | 878 | +0.0% | 878 | 878 | +0.0% |
| `mini_t0` | 1,188 | 1,188 | +0.0% | 1,500 | 1,500 | +0.0% |
| `mini_t1` | 1,083 | 1,083 | +0.0% | 1,083 | 1,083 | +0.0% |
| `mini_t2` | 634 | 634 | +0.0% | 634 | 634 | +0.0% |

### Deep x86_64 Function Frame Profile Delta (`bench_avx2`)
| Function | Size (B) | Frame (B) | Pushes | Calls | Branches | AVX2/BMI2 |
| :--- | :--- | :--- | :--- | :--- | :--- | :--- |
| `nr_t1::UlCcchMessage::encode_pdu` | `454->454` | `0->0` | `0->0` | `0->0` | `14->14` | `0->0` |
| `nr_t1::UlCcchMessage::decode_pdu` | `inlined` | `-` | `-` | `-` | `-` | `-` |
| `nr_t2::UlCcchMessage::encode_pdu` | `878->878` | `56->56` | `4->4` | `6->6` | `33->33` | `1->1` |
| `nr_t2::UlCcchMessage::decode_pdu` | `inlined` | `-` | `-` | `-` | `-` | `-` |
| `lte_t1::UlCcchMessage::encode_pdu` | `1786->1786` | `64->64` | `5->5` | `8->8` | `66->66` | `7->7` |
| `lte_t1::UlCcchMessage::decode_pdu` | `inlined` | `-` | `-` | `-` | `-` | `-` |
| `lte_t2::UlCcchMessage::encode_pdu` | `1647->1647` | `64->64` | `5->5` | `23->23` | `67->67` | `1->1` |
| `lte_t2::UlCcchMessage::decode_pdu` | `inlined` | `-` | `-` | `-` | `-` | `-` |
| `s1ap_t0::S1apPdu::decode_pdu` | `842->842` | `56->56` | `4->4` | `7->7` | `29->29` | `4->4` |
| `s1ap_t0::S1apPdu::encode_pdu` | `886->886` | `0->0` | `3->3` | `1->1` | `34->34` | `7->7` |
| `s1ap_hybrid::S1apPdu::decode_pdu` | `inlined` | `-` | `-` | `-` | `-` | `-` |
| `s1ap_hybrid::S1apPdu::encode_pdu` | `9157->9157` | `176->176` | `3->3` | `104->104` | `108->108` | `98->98` |
| `s1ap_t2::S1apPdu::decode_pdu` | `inlined` | `-` | `-` | `-` | `-` | `-` |
| `s1ap_t2::S1apPdu::encode_pdu` | `9157->9157` | `176->176` | `3->3` | `104->104` | `108->108` | `98->98` |

### `libvasn_simd.rlib` Multi-ISA Instruction Audit Delta
| ISA Target | Base Insns | Cand Insns | Delta |
| :--- | ---: | ---: | ---: |
| x86_64 AVX2+BMI2 | 1,009 | 1,009 | +0 (+0.0%) |
| aarch64 NEON | 773 | 773 | +0 (+0.0%) |
| aarch64 SVE (+sve) | 330 | 330 | +0 (+0.0%) |
| x86_64 AVX-512 (+avx512*) | 711 | 711 | +0 (+0.0%) |

### Entry #2 — 2026-12-18 — Track A: Tier 0 OpenType Closure Elimination, Zero-Clone Predictor & Dead Table Omission (`e7063a5`)

- **Target PDU / Corpus**: S1AP Tier 0 / Hybrid / Tier 1 / Tier 2 (.text & .rodata + Encode)
- **Hypothesis**: Replace monomorphized encode_open_type_predicted closures in non-hot arms with #[inline(never)] encode_open_type_dyn, pass &mut OpenTypeLenPredictor directly (eliminating 128B stack clones), and omit dead IR interpreter tables when tier0==0
- **Conformance Gate**: PASS (`test` + `clippy` + `qemu-aarch64` NEON/SVE + `tshark`)
- **Decision**: **Keep**
- **Notes**: s1ap_t0 linked .T -78.3% (3.49 MB -> 756.6 KB), s1ap_hybrid .T -77.7% (3.50 MB -> 779.2 KB), s1ap_t1/t2 .rodata -88.7% (-100 KB), s1ap_35b_hybrid.enc -15.9% AVX2 / -25.5% SWAR, s1ap_hybrid::encode_pdu 9157B->2510B (stack 176B->56B, 98->0 vmovdqu). Paired back-to-back A/B confirmed s1ap_t0 dec/enc faster too; 5/5 Conformance Gate PASS.

Baseline: e7063a5 (2026-12-18T16:18:25Z)  vs  Candidate: e7063a5 (2026-12-18T16:40:52Z)

### Benchmark Latency & Throughput Delta (`AVX2+BMI2`)
| Benchmark | Bytes | Base Dec (ns) | Cand Dec (ns) | Dec Delta | Base Enc (ns) | Cand Enc (ns) | Enc Delta | Cand IQR% |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `s1ap_35b_t0` | 35 | 600.71 | 625.97 | +4.2% | 366.15 | 366.74 | +0.2% | 4.7% |
| `s1ap_35b_t1` | 35 | 385.35 | 386.06 | +0.2% | 206.29 | 194.18 | -5.9% | 6.4%* |
| `s1ap_35b_hybrid` | 35 | 329.77 | 354.34 | +7.5% | 206.15 | 173.42 | -15.9% | 6.1%* |
| `s1ap_35b_t2` | 35 | 330.38 | 354.45 | +7.3% | 203.73 | 169.63 | -16.7% | 3.3% |
| `s1ap_55b_t0` | 55 | 674.06 | 717.85 | +6.5% | 439.82 | 460.30 | +4.7% | 4.0% |
| `s1ap_55b_t1` | 55 | 467.27 | 492.22 | +5.3% | 295.48 | 284.81 | -3.6% | 2.9% |
| `s1ap_55b_hybrid` | 55 | 433.82 | 454.61 | +4.8% | 302.52 | 266.50 | -11.9% | 3.7% |
| `s1ap_55b_t2` | 55 | 437.64 | 460.03 | +5.1% | 284.41 | 260.97 | -8.2% | 3.2% |
| `s1ap_186b_t0` | 186 | 1523.09 | 1566.17 | +2.8% | 1198.34 | 1259.67 | +5.1% | 3.4% |
| `s1ap_186b_t1` | 186 | 856.24 | 903.98 | +5.6% | 665.44 | 709.16 | +6.6% | 3.3% |
| `s1ap_186b_hybrid` | 186 | 753.34 | 818.98 | +8.7% | 687.27 | 663.86 | -3.4% | 3.0% |
| `s1ap_186b_t2` | 186 | 785.55 | 854.09 | +8.7% | 716.66 | 685.62 | -4.3% | 2.4% |
| `s1ap_mix_t0` | 92 | 934.82 | 1003.19 | +7.3% | 686.60 | 715.20 | +4.2% | 3.7% |
| `s1ap_mix_t1` | 92 | 599.73 | 596.26 | -0.6% | 415.19 | 406.88 | -2.0% | 4.6% |
| `s1ap_mix_hybrid` | 92 | 534.67 | 562.70 | +5.2% | 420.64 | 373.09 | -11.3% | 2.9% |
| `s1ap_mix_t2` | 92 | 534.26 | 551.37 | +3.2% | 399.07 | 388.65 | -2.6% | 2.9% |
| `lte_ulccch_6b_t0` | 6 | 240.91 | 260.42 | +8.1% | 207.36 | 215.17 | +3.8% | 3.7% |
| `lte_ulccch_6b_t1` | 6 | 41.53 | 44.08 | +6.1% | 13.81 | 12.88 | -6.7% | 5.4%* |
| `lte_ulccch_6b_t2` | 6 | 36.66 | 37.91 | +3.4% | 17.46 | 17.60 | +0.8% | 4.0% |
| `nr_ulccch_6b_t0` | 6 | 153.07 | 167.44 | +9.4% | 140.38 | 157.70 | +12.3% | 4.3% |
| `nr_ulccch_6b_t1` | 6 | 34.68 | 36.78 | +6.1% | 6.42 | 6.87 | +7.0% | 5.2%* |
| `nr_ulccch_6b_t2` | 6 | 30.38 | 30.85 | +1.6% | 12.02 | 12.83 | +6.7% | 4.4% |
| `mini_batch_32x10b_t0` | 41 | 137.80 | 147.16 | +6.8% | 156.57 | 176.65 | +12.8% | 4.0% |
| `mini_batch_32x10b_t1` | 41 | 138.13 | 151.70 | +9.8% | 153.02 | 174.66 | +14.1% | 2.4% |
| `mini_batch_32x10b_t2` | 41 | 136.90 | 155.71 | +13.7% | 156.93 | 181.82 | +15.9% | 5.0%* |
| `mini_fast_ctrl_2b_t0` | 2 | 106.36 | 114.18 | +7.4% | 96.46 | 113.38 | +17.5% | 2.6% |
| `mini_fast_ctrl_2b_t1` | 2 | 17.39 | 18.07 | +3.9% | 2.79 | 3.29 | +18.0% | 3.5% |
| `mini_fast_ctrl_2b_t2` | 2 | 13.57 | 12.67 | -6.6% | 3.66 | 3.69 | +0.9% | 4.5% |
| `rrc_mix_t0` | 13.75 | 174.72 | 187.35 | +7.2% | 163.24 | 183.99 | +12.7% | 1.9% |
| `rrc_mix_t1` | 13.75 | 59.71 | 61.15 | +2.4% | 45.12 | 48.35 | +7.2% | 3.8% |
| `rrc_mix_t2` | 13.75 | 53.97 | 55.52 | +2.9% | 48.62 | 51.47 | +5.9% | 5.1%* |
| `simd_batch_int_32x8b_off0` | 32 | 12.74 | 12.42 | -2.5% | 10.79 | 8.93 | -17.3% | 5.3%* |
| `simd_batch_int_32x8b_off5` | 33 | 86.49 | 88.88 | +2.8% | 57.09 | 76.55 | +34.1% | 5.0% |
| `simd_batch_int_32x10b_off0` | 40 | 94.05 | 98.12 | +4.3% | 56.26 | 74.76 | +32.9% | 5.1%* |
| `simd_batch_int_32x10b_off5` | 41 | 90.65 | 95.98 | +5.9% | 54.93 | 79.75 | +45.2% | 4.6% |
| `simd_batch_int_32x12b_off0` | 48 | 12.00 | 13.09 | +9.1% | 32.41 | 39.67 | +22.4% | 3.1% |
| `simd_batch_int_32x12b_off5` | 49 | 105.94 | 111.00 | +4.8% | 60.62 | 82.11 | +35.5% | 4.3% |
| `simd_batch_int_32x16b_off0` | 64 | 12.64 | 13.17 | +4.2% | 9.17 | 10.53 | +14.8% | 5.7%* |
| `simd_ioc_u16_32keys` | 64 | 2.82 | 2.95 | +4.4% | - | - | - | 4.2% |
| `simd_bit_copy_64b_unaligned` | 64 | 50.32 | 47.83 | -4.9% | - | - | - | 4.2% |
| `simd_char_str_printable_64b` | 64 | 4.84 | 4.38 | -9.4% | - | - | - | 4.1% |
| `simd_preamble_64b` | 64 | 10.55 | 11.92 | +13.0% | 297.68 | 317.95 | +6.8% | 3.4% |

### Benchmark Latency & Throughput Delta (`SWAR`)
| Benchmark | Bytes | Base Dec (ns) | Cand Dec (ns) | Dec Delta | Base Enc (ns) | Cand Enc (ns) | Enc Delta | Cand IQR% |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `s1ap_35b_t0` | 35 | 589.83 | 609.33 | +3.3% | 382.90 | 356.39 | -6.9% | 4.7% |
| `s1ap_35b_t1` | 35 | 347.23 | 382.96 | +10.3% | 196.16 | 199.44 | +1.7% | 5.0% |
| `s1ap_35b_hybrid` | 35 | 308.79 | 343.22 | +11.2% | 231.86 | 172.65 | -25.5% | 5.3%* |
| `s1ap_35b_t2` | 35 | 320.88 | 343.19 | +7.0% | 204.25 | 176.29 | -13.7% | 5.8%* |
| `s1ap_55b_t0` | 55 | 680.90 | 727.53 | +6.8% | 456.94 | 462.55 | +1.2% | 5.0%* |
| `s1ap_55b_t1` | 55 | 476.97 | 489.31 | +2.6% | 286.99 | 294.41 | +2.6% | 6.3%* |
| `s1ap_55b_hybrid` | 55 | 421.29 | 485.92 | +15.3% | 318.09 | 268.34 | -15.6% | 6.6%* |
| `s1ap_55b_t2` | 55 | 406.50 | 456.67 | +12.3% | 293.60 | 264.37 | -10.0% | 4.9% |
| `s1ap_186b_t0` | 186 | 1573.36 | 1627.80 | +3.5% | 1278.49 | 1261.78 | -1.3% | 3.1% |
| `s1ap_186b_t1` | 186 | 888.05 | 993.20 | +11.8% | 727.98 | 813.06 | +11.7% | 3.8% |
| `s1ap_186b_hybrid` | 186 | 804.43 | 868.34 | +7.9% | 752.81 | 697.58 | -7.3% | 4.7% |
| `s1ap_186b_t2` | 186 | 811.26 | 882.60 | +8.8% | 740.36 | 702.20 | -5.2% | 5.4%* |
| `s1ap_mix_t0` | 92 | 937.72 | 989.12 | +5.5% | 714.27 | 717.26 | +0.4% | 3.6% |
| `s1ap_mix_t1` | 92 | 573.66 | 615.54 | +7.3% | 424.70 | 423.99 | -0.2% | 4.9% |
| `s1ap_mix_hybrid` | 92 | 523.88 | 585.06 | +11.7% | 499.03 | 408.05 | -18.2% | 4.7% |
| `s1ap_mix_t2` | 92 | 529.84 | 579.46 | +9.4% | 423.46 | 401.14 | -5.3% | 4.8% |
| `lte_ulccch_6b_t0` | 6 | 247.00 | 267.62 | +8.4% | 196.32 | 221.57 | +12.9% | 3.0% |
| `lte_ulccch_6b_t1` | 6 | 41.36 | 44.93 | +8.6% | 13.82 | 14.69 | +6.3% | 4.7% |
| `lte_ulccch_6b_t2` | 6 | 37.20 | 37.76 | +1.5% | 17.17 | 19.20 | +11.8% | 3.4% |
| `nr_ulccch_6b_t0` | 6 | 147.73 | 168.35 | +14.0% | 140.99 | 157.94 | +12.0% | 4.4% |
| `nr_ulccch_6b_t1` | 6 | 38.10 | 36.72 | -3.6% | 6.77 | 6.71 | -0.9% | 7.7%* |
| `nr_ulccch_6b_t2` | 6 | 28.92 | 28.84 | -0.3% | 12.00 | 11.61 | -3.3% | 3.8% |
| `mini_batch_32x10b_t0` | 41 | 171.56 | 185.03 | +7.8% | 173.12 | 165.66 | -4.3% | 3.8% |
| `mini_batch_32x10b_t1` | 41 | 179.06 | 184.13 | +2.8% | 172.18 | 161.43 | -6.2% | 3.4% |
| `mini_batch_32x10b_t2` | 41 | 174.97 | 185.75 | +6.2% | 175.15 | 164.99 | -5.8% | 3.9% |
| `mini_fast_ctrl_2b_t0` | 2 | 100.98 | 108.54 | +7.5% | 107.51 | 110.59 | +2.9% | 4.6% |
| `mini_fast_ctrl_2b_t1` | 2 | 18.67 | 19.55 | +4.7% | 3.79 | 4.63 | +22.2% | 6.3%* |
| `mini_fast_ctrl_2b_t2` | 2 | 12.61 | 13.50 | +7.1% | 3.24 | 3.50 | +7.9% | 9.0%* |
| `rrc_mix_t0` | 13.75 | 181.64 | 193.02 | +6.3% | 163.18 | 181.04 | +10.9% | 4.2% |
| `rrc_mix_t1` | 13.75 | 68.59 | 70.42 | +2.7% | 47.73 | 47.79 | +0.1% | 3.9% |
| `rrc_mix_t2` | 13.75 | 65.96 | 67.61 | +2.5% | 51.50 | 48.83 | -5.2% | 3.8% |
| `simd_batch_int_32x8b_off0` | 32 | 9.85 | 9.84 | -0.0% | 11.62 | 12.57 | +8.2% | 6.1%* |
| `simd_batch_int_32x8b_off5` | 33 | 115.21 | 119.36 | +3.6% | 61.50 | 60.86 | -1.0% | 3.0% |
| `simd_batch_int_32x10b_off0` | 40 | 127.80 | 132.10 | +3.4% | 62.93 | 61.05 | -3.0% | 4.8% |
| `simd_batch_int_32x10b_off5` | 41 | 123.99 | 126.49 | +2.0% | 64.89 | 62.09 | -4.3% | 4.1% |
| `simd_batch_int_32x12b_off0` | 48 | 38.57 | 40.68 | +5.5% | 52.10 | 48.18 | -7.5% | 3.3% |
| `simd_batch_int_32x12b_off5` | 49 | 140.59 | 146.00 | +3.9% | 71.22 | 69.83 | -2.0% | 3.9% |
| `simd_batch_int_32x16b_off0` | 64 | 33.89 | 37.38 | +10.3% | 21.88 | 30.55 | +39.7% | 3.5% |
| `simd_ioc_u16_32keys` | 64 | 7.99 | 7.96 | -0.5% | - | - | - | 3.9% |
| `simd_bit_copy_64b_unaligned` | 64 | 52.78 | 54.42 | +3.1% | - | - | - | 3.5% |
| `simd_char_str_printable_64b` | 64 | 57.79 | 58.88 | +1.9% | - | - | - | 2.9% |
| `simd_preamble_64b` | 64 | 13.43 | 15.05 | +12.1% | 322.99 | 341.22 | +5.6% | 4.9% |

### Linked Symbol Footprint Delta (`bench_avx2`, `nm --print-size`)
| Module | Base `.T` | Cand `.T` | Delta `.T` | Base Total | Cand Total | Delta Total |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: |
| `s1ap_t0` | 3,489,699 | 756,648 | -78.3% | 3,624,888 | 891,837 | -75.4% |
| `s1ap_t1` | 3,096,164 | 789,594 | -74.5% | 3,208,905 | 802,283 | -75.0% |
| `s1ap_hybrid` | 3,495,527 | 779,206 | -77.7% | 3,630,268 | 913,947 | -74.8% |
| `s1ap_t2` | 2,704,322 | 1,410,273 | -47.9% | 2,817,063 | 1,422,962 | -49.5% |
| `lte_t0` | 13,638 | 13,638 | +0.0% | 18,730 | 18,730 | +0.0% |
| `lte_t1` | 12,300 | 12,300 | +0.0% | 12,300 | 12,300 | +0.0% |
| `lte_t2` | 1,647 | 1,647 | +0.0% | 1,647 | 1,647 | +0.0% |
| `nr_t0` | 5,597 | 5,597 | +0.0% | 8,401 | 8,401 | +0.0% |
| `nr_t1` | 4,819 | 4,819 | +0.0% | 4,819 | 4,819 | +0.0% |
| `nr_t2` | 878 | 878 | +0.0% | 878 | 878 | +0.0% |
| `mini_t0` | 1,188 | 1,188 | +0.0% | 1,500 | 1,500 | +0.0% |
| `mini_t1` | 1,083 | 1,083 | +0.0% | 1,083 | 1,083 | +0.0% |
| `mini_t2` | 634 | 634 | +0.0% | 634 | 634 | +0.0% |

### Deep x86_64 Function Frame Profile Delta (`bench_avx2`)
| Function | Size (B) | Frame (B) | Pushes | Calls | Branches | AVX2/BMI2 |
| :--- | :--- | :--- | :--- | :--- | :--- | :--- |
| `nr_t1::UlCcchMessage::encode_pdu` | `454->454` | `0->0` | `0->0` | `0->0` | `14->14` | `0->0` |
| `nr_t1::UlCcchMessage::decode_pdu` | `inlined` | `-` | `-` | `-` | `-` | `-` |
| `nr_t2::UlCcchMessage::encode_pdu` | `878->878` | `56->56` | `4->4` | `6->6` | `33->33` | `1->1` |
| `nr_t2::UlCcchMessage::decode_pdu` | `inlined` | `-` | `-` | `-` | `-` | `-` |
| `lte_t1::UlCcchMessage::encode_pdu` | `1786->1786` | `64->64` | `5->5` | `8->8` | `66->66` | `7->7` |
| `lte_t1::UlCcchMessage::decode_pdu` | `inlined` | `-` | `-` | `-` | `-` | `-` |
| `lte_t2::UlCcchMessage::encode_pdu` | `1647->1647` | `64->64` | `5->5` | `23->23` | `67->67` | `1->1` |
| `lte_t2::UlCcchMessage::decode_pdu` | `inlined` | `-` | `-` | `-` | `-` | `-` |
| `s1ap_t0::S1apPdu::decode_pdu` | `842->842` | `56->56` | `4->4` | `7->7` | `29->29` | `4->4` |
| `s1ap_t0::S1apPdu::encode_pdu` | `886->879` | `0->0` | `3->2` | `1->1` | `34->34` | `7->7` |
| `s1ap_hybrid::S1apPdu::decode_pdu` | `inlined` | `-` | `-` | `-` | `-` | `-` |
| `s1ap_hybrid::S1apPdu::encode_pdu` | `9157->2510` | `176->56` | `3->2` | `104->14` | `108->105` | `98->0` |
| `s1ap_t2::S1apPdu::decode_pdu` | `inlined` | `-` | `-` | `-` | `-` | `-` |
| `s1ap_t2::S1apPdu::encode_pdu` | `9157->2536` | `176->40` | `3->2` | `104->84` | `108->88` | `98->0` |

### `libvasn_simd.rlib` Multi-ISA Instruction Audit Delta
| ISA Target | Base Insns | Cand Insns | Delta |
| :--- | ---: | ---: | ---: |
| x86_64 AVX2+BMI2 | 1,009 | 1,004 | -5 (-0.5%) |
| aarch64 NEON | 773 | 627 | -146 (-18.9%) |
| aarch64 SVE (+sve) | 330 | 379 | +49 (+14.8%) |
| x86_64 AVX-512 (+avx512*) | 711 | 711 | +0 (+0.0%) |

### Entry #3 — 2026-12-18 — Track B: Tier 2 UPER Encode SROA Recovery & Cold CHOICE Extension Outlining (`366cb9c`)

- **Target PDU / Corpus**: NR RRC & LTE RRC UL-CCCH 6B UPER (Tier 2 Encode + RRC Mix)
- **Hypothesis**: Replace blanket #[inline(always)] on multi-arm Tier 2 UPER CHOICE/container encode with targeted inline + outline cold CHOICE extension/escaping arms to restore zero-frame BitWriter register SROA
- **Conformance Gate**: PASS (`test` + `clippy` + `qemu-aarch64` NEON/SVE + `tshark`)
- **Decision**: **Keep**
- **Notes**: nr_t2::encode_pdu 878B->448B (-49.0%), stack 56B->0B, pushes 4->0, calls 6->0, latency 12.83->6.67ns (-48.0% AVX2) / 11.61->6.46ns (-44.3% SWAR); lte_t2::encode_pdu stack 64B->0B, pushes 5->0, latency 17.60->4.24ns (-75.9% AVX2) / 19.20->3.95ns (-79.4% SWAR, >250 Mpps); rrc_mix_t2.enc -8.7% AVX2; s1ap_hybrid footprint -0.23%. 5/5 Conformance Gate PASS.

Baseline: e7063a5 (2026-12-18T16:40:52Z)  vs  Candidate: 366cb9c (2026-12-18T17:14:04Z)

### Benchmark Latency & Throughput Delta (`AVX2+BMI2`)
| Benchmark | Bytes | Base Dec (ns) | Cand Dec (ns) | Dec Delta | Base Enc (ns) | Cand Enc (ns) | Enc Delta | Cand IQR% |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `s1ap_35b_t0` | 35 | 625.97 | 639.93 | +2.2% | 366.74 | 368.02 | +0.3% | 6.2%* |
| `s1ap_35b_t1` | 35 | 386.06 | 378.80 | -1.9% | 194.18 | 206.73 | +6.5% | 1.4% |
| `s1ap_35b_hybrid` | 35 | 354.34 | 348.14 | -1.8% | 173.42 | 172.28 | -0.7% | 5.9%* |
| `s1ap_35b_t2` | 35 | 354.45 | 348.97 | -1.5% | 169.63 | 173.52 | +2.3% | 1.7% |
| `s1ap_55b_t0` | 55 | 717.85 | 749.73 | +4.4% | 460.30 | 461.60 | +0.3% | 2.2% |
| `s1ap_55b_t1` | 55 | 492.22 | 495.93 | +0.8% | 284.81 | 299.95 | +5.3% | 4.2% |
| `s1ap_55b_hybrid` | 55 | 454.61 | 470.59 | +3.5% | 266.50 | 269.74 | +1.2% | 1.8% |
| `s1ap_55b_t2` | 55 | 460.03 | 469.14 | +2.0% | 260.97 | 266.96 | +2.3% | 2.4% |
| `s1ap_186b_t0` | 186 | 1566.17 | 1654.60 | +5.6% | 1259.67 | 1253.29 | -0.5% | 2.4% |
| `s1ap_186b_t1` | 186 | 903.98 | 955.07 | +5.7% | 709.16 | 752.92 | +6.2% | 3.1% |
| `s1ap_186b_hybrid` | 186 | 818.98 | 850.59 | +3.9% | 663.86 | 688.63 | +3.7% | 1.9% |
| `s1ap_186b_t2` | 186 | 854.09 | 828.28 | -3.0% | 685.62 | 653.28 | -4.7% | 2.6% |
| `s1ap_mix_t0` | 92 | 1003.19 | 1048.55 | +4.5% | 715.20 | 734.28 | +2.7% | 2.9% |
| `s1ap_mix_t1` | 92 | 596.26 | 594.69 | -0.3% | 406.88 | 429.87 | +5.7% | 3.0% |
| `s1ap_mix_hybrid` | 92 | 562.70 | 552.31 | -1.8% | 373.09 | 373.24 | +0.0% | 1.5% |
| `s1ap_mix_t2` | 92 | 551.37 | 575.30 | +4.3% | 388.65 | 373.47 | -3.9% | 3.2% |
| `lte_ulccch_6b_t0` | 6 | 260.42 | 271.08 | +4.1% | 215.17 | 231.20 | +7.4% | 1.8% |
| `lte_ulccch_6b_t1` | 6 | 44.08 | 43.82 | -0.6% | 12.88 | 13.15 | +2.1% | 4.2% |
| `lte_ulccch_6b_t2` | 6 | 37.91 | 38.95 | +2.7% | 17.60 | 4.24 | -75.9% | 5.7%* |
| `nr_ulccch_6b_t0` | 6 | 167.44 | 171.19 | +2.2% | 157.70 | 163.22 | +3.5% | 3.0% |
| `nr_ulccch_6b_t1` | 6 | 36.78 | 35.88 | -2.4% | 6.87 | 7.08 | +2.9% | 5.6%* |
| `nr_ulccch_6b_t2` | 6 | 30.85 | 33.56 | +8.8% | 12.83 | 6.67 | -48.0% | 4.3% |
| `mini_batch_32x10b_t0` | 41 | 147.16 | 134.70 | -8.5% | 176.65 | 172.58 | -2.3% | 3.2% |
| `mini_batch_32x10b_t1` | 41 | 151.70 | 136.30 | -10.2% | 174.66 | 172.01 | -1.5% | 4.6% |
| `mini_batch_32x10b_t2` | 41 | 155.71 | 129.89 | -16.6% | 181.82 | 174.65 | -3.9% | 3.2% |
| `mini_fast_ctrl_2b_t0` | 2 | 114.18 | 118.18 | +3.5% | 113.38 | 107.90 | -4.8% | 3.5% |
| `mini_fast_ctrl_2b_t1` | 2 | 18.07 | 19.64 | +8.7% | 3.29 | 3.23 | -1.8% | 4.6% |
| `mini_fast_ctrl_2b_t2` | 2 | 12.67 | 12.85 | +1.4% | 3.69 | 4.06 | +10.0% | 5.0% |
| `rrc_mix_t0` | 13.75 | 187.35 | 185.12 | -1.2% | 183.99 | 183.33 | -0.4% | 2.7% |
| `rrc_mix_t1` | 13.75 | 61.15 | 58.26 | -4.7% | 48.35 | 49.65 | +2.7% | 3.2% |
| `rrc_mix_t2` | 13.75 | 55.52 | 55.72 | +0.4% | 51.47 | 46.98 | -8.7% | 2.6% |
| `simd_batch_int_32x8b_off0` | 32 | 12.42 | 13.46 | +8.4% | 8.93 | 11.44 | +28.2% | 4.8% |
| `simd_batch_int_32x8b_off5` | 33 | 88.88 | 69.17 | -22.2% | 76.55 | 59.71 | -22.0% | 2.9% |
| `simd_batch_int_32x10b_off0` | 40 | 98.12 | 77.16 | -21.4% | 74.76 | 61.57 | -17.6% | 2.2% |
| `simd_batch_int_32x10b_off5` | 41 | 95.98 | 72.89 | -24.1% | 79.75 | 63.80 | -20.0% | 2.1% |
| `simd_batch_int_32x12b_off0` | 48 | 13.09 | 12.51 | -4.5% | 39.67 | 37.21 | -6.2% | 3.7% |
| `simd_batch_int_32x12b_off5` | 49 | 111.00 | 83.16 | -25.1% | 82.11 | 67.22 | -18.1% | 2.2% |
| `simd_batch_int_32x16b_off0` | 64 | 13.17 | 11.89 | -9.7% | 10.53 | 11.73 | +11.3% | 4.5% |
| `simd_ioc_u16_32keys` | 64 | 2.95 | 3.00 | +1.9% | - | - | - | 3.6% |
| `simd_bit_copy_64b_unaligned` | 64 | 47.83 | 48.53 | +1.5% | - | - | - | 3.6% |
| `simd_char_str_printable_64b` | 64 | 4.38 | 4.52 | +3.2% | - | - | - | 3.7% |
| `simd_preamble_64b` | 64 | 11.92 | 9.10 | -23.7% | 317.95 | 325.55 | +2.4% | 4.7% |

### Benchmark Latency & Throughput Delta (`SWAR`)
| Benchmark | Bytes | Base Dec (ns) | Cand Dec (ns) | Dec Delta | Base Enc (ns) | Cand Enc (ns) | Enc Delta | Cand IQR% |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `s1ap_35b_t0` | 35 | 609.33 | 614.38 | +0.8% | 356.39 | 368.96 | +3.5% | 4.8% |
| `s1ap_35b_t1` | 35 | 382.96 | 370.39 | -3.3% | 199.44 | 205.47 | +3.0% | 6.7%* |
| `s1ap_35b_hybrid` | 35 | 343.22 | 347.93 | +1.4% | 172.65 | 159.30 | -7.7% | 5.3%* |
| `s1ap_35b_t2` | 35 | 343.19 | 330.80 | -3.6% | 176.29 | 161.86 | -8.2% | 4.8% |
| `s1ap_55b_t0` | 55 | 727.53 | 712.78 | -2.0% | 462.55 | 457.91 | -1.0% | 3.6% |
| `s1ap_55b_t1` | 55 | 489.31 | 479.66 | -2.0% | 294.41 | 306.40 | +4.1% | 2.8% |
| `s1ap_55b_hybrid` | 55 | 485.92 | 469.46 | -3.4% | 268.34 | 267.04 | -0.5% | 2.9% |
| `s1ap_55b_t2` | 55 | 456.67 | 454.14 | -0.6% | 264.37 | 267.04 | +1.0% | 4.5% |
| `s1ap_186b_t0` | 186 | 1627.80 | 1676.00 | +3.0% | 1261.78 | 1336.91 | +6.0% | 2.8% |
| `s1ap_186b_t1` | 186 | 993.20 | 974.22 | -1.9% | 813.06 | 795.17 | -2.2% | 3.8% |
| `s1ap_186b_hybrid` | 186 | 868.34 | 905.14 | +4.2% | 697.58 | 719.60 | +3.2% | 2.5% |
| `s1ap_186b_t2` | 186 | 882.60 | 885.47 | +0.3% | 702.20 | 705.27 | +0.4% | 3.2% |
| `s1ap_mix_t0` | 92 | 989.12 | 1040.69 | +5.2% | 717.26 | 766.47 | +6.9% | 4.8% |
| `s1ap_mix_t1` | 92 | 615.54 | 627.30 | +1.9% | 423.99 | 445.00 | +5.0% | 3.9% |
| `s1ap_mix_hybrid` | 92 | 585.06 | 549.93 | -6.0% | 408.05 | 387.92 | -4.9% | 3.7% |
| `s1ap_mix_t2` | 92 | 579.46 | 605.64 | +4.5% | 401.14 | 416.35 | +3.8% | 1.1% |
| `lte_ulccch_6b_t0` | 6 | 267.62 | 263.62 | -1.5% | 221.57 | 220.92 | -0.3% | 3.7% |
| `lte_ulccch_6b_t1` | 6 | 44.93 | 43.91 | -2.3% | 14.69 | 14.70 | +0.1% | 3.3% |
| `lte_ulccch_6b_t2` | 6 | 37.76 | 38.81 | +2.8% | 19.20 | 3.95 | -79.4% | 5.8%* |
| `nr_ulccch_6b_t0` | 6 | 168.35 | 176.05 | +4.6% | 157.94 | 151.46 | -4.1% | 4.8% |
| `nr_ulccch_6b_t1` | 6 | 36.72 | 37.33 | +1.7% | 6.71 | 7.23 | +7.7% | 5.3%* |
| `nr_ulccch_6b_t2` | 6 | 28.84 | 34.88 | +20.9% | 11.61 | 6.46 | -44.3% | 13.1%* |
| `mini_batch_32x10b_t0` | 41 | 185.03 | 192.98 | +4.3% | 165.66 | 174.48 | +5.3% | 4.1% |
| `mini_batch_32x10b_t1` | 41 | 184.13 | 187.89 | +2.0% | 161.43 | 176.84 | +9.5% | 3.4% |
| `mini_batch_32x10b_t2` | 41 | 185.75 | 189.88 | +2.2% | 164.99 | 172.43 | +4.5% | 4.9% |
| `mini_fast_ctrl_2b_t0` | 2 | 108.54 | 109.36 | +0.8% | 110.59 | 108.13 | -2.2% | 3.0% |
| `mini_fast_ctrl_2b_t1` | 2 | 19.55 | 17.93 | -8.3% | 4.63 | 4.42 | -4.6% | 8.8%* |
| `mini_fast_ctrl_2b_t2` | 2 | 13.50 | 13.11 | -2.9% | 3.50 | 3.32 | -4.9% | 8.4%* |
| `rrc_mix_t0` | 13.75 | 193.02 | 188.07 | -2.6% | 181.04 | 178.03 | -1.7% | 6.4%* |
| `rrc_mix_t1` | 13.75 | 70.42 | 71.33 | +1.3% | 47.79 | 47.72 | -0.1% | 3.2% |
| `rrc_mix_t2` | 13.75 | 67.61 | 67.25 | -0.5% | 48.83 | 45.74 | -6.3% | 5.0% |
| `simd_batch_int_32x8b_off0` | 32 | 9.84 | 9.51 | -3.4% | 12.57 | 11.48 | -8.6% | 5.3%* |
| `simd_batch_int_32x8b_off5` | 33 | 119.36 | 119.64 | +0.2% | 60.86 | 63.07 | +3.6% | 3.4% |
| `simd_batch_int_32x10b_off0` | 40 | 132.10 | 129.78 | -1.8% | 61.05 | 66.16 | +8.4% | 2.3% |
| `simd_batch_int_32x10b_off5` | 41 | 126.49 | 126.11 | -0.3% | 62.09 | 69.43 | +11.8% | 2.9% |
| `simd_batch_int_32x12b_off0` | 48 | 40.68 | 39.67 | -2.5% | 48.18 | 46.76 | -3.0% | 4.9% |
| `simd_batch_int_32x12b_off5` | 49 | 146.00 | 141.43 | -3.1% | 69.83 | 73.09 | +4.7% | 3.0% |
| `simd_batch_int_32x16b_off0` | 64 | 37.38 | 35.38 | -5.3% | 30.55 | 29.40 | -3.8% | 3.1% |
| `simd_ioc_u16_32keys` | 64 | 7.96 | 7.79 | -2.1% | - | - | - | 3.5% |
| `simd_bit_copy_64b_unaligned` | 64 | 54.42 | 55.93 | +2.8% | - | - | - | 3.2% |
| `simd_char_str_printable_64b` | 64 | 58.88 | 58.78 | -0.2% | - | - | - | 2.2% |
| `simd_preamble_64b` | 64 | 15.05 | 14.12 | -6.2% | 341.22 | 332.79 | -2.5% | 4.0% |

### Linked Symbol Footprint Delta (`bench_avx2`, `nm --print-size`)
| Module | Base `.T` | Cand `.T` | Delta `.T` | Base Total | Cand Total | Delta Total |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: |
| `s1ap_t0` | 756,648 | 756,648 | +0.0% | 891,837 | 891,837 | +0.0% |
| `s1ap_t1` | 789,594 | 791,164 | +0.2% | 802,283 | 803,853 | +0.2% |
| `s1ap_hybrid` | 779,206 | 777,092 | -0.3% | 913,947 | 911,833 | -0.2% |
| `s1ap_t2` | 1,410,273 | 1,400,273 | -0.7% | 1,422,962 | 1,412,962 | -0.7% |
| `lte_t0` | 13,638 | 13,638 | +0.0% | 18,730 | 18,730 | +0.0% |
| `lte_t1` | 12,300 | 12,300 | +0.0% | 12,300 | 12,300 | +0.0% |
| `lte_t2` | 1,647 | 4,966 | +201.5% | 1,647 | 4,966 | +201.5% |
| `nr_t0` | 5,597 | 5,597 | +0.0% | 8,401 | 8,401 | +0.0% |
| `nr_t1` | 4,819 | 4,819 | +0.0% | 4,819 | 4,819 | +0.0% |
| `nr_t2` | 878 | 448 | -49.0% | 878 | 448 | -49.0% |
| `mini_t0` | 1,188 | 1,188 | +0.0% | 1,500 | 1,500 | +0.0% |
| `mini_t1` | 1,083 | 1,083 | +0.0% | 1,083 | 1,083 | +0.0% |
| `mini_t2` | 634 | 634 | +0.0% | 634 | 634 | +0.0% |

### Deep x86_64 Function Frame Profile Delta (`bench_avx2`)
| Function | Size (B) | Frame (B) | Pushes | Calls | Branches | AVX2/BMI2 |
| :--- | :--- | :--- | :--- | :--- | :--- | :--- |
| `nr_t1::UlCcchMessage::encode_pdu` | `454->454` | `0->0` | `0->0` | `0->0` | `14->14` | `0->0` |
| `nr_t1::UlCcchMessage::decode_pdu` | `inlined` | `-` | `-` | `-` | `-` | `-` |
| `nr_t2::UlCcchMessage::encode_pdu` | `878->448` | `56->0` | `4->0` | `6->0` | `33->14` | `1->0` |
| `nr_t2::UlCcchMessage::decode_pdu` | `inlined` | `-` | `-` | `-` | `-` | `-` |
| `lte_t1::UlCcchMessage::encode_pdu` | `1786->1786` | `64->64` | `5->5` | `8->8` | `66->66` | `7->7` |
| `lte_t1::UlCcchMessage::decode_pdu` | `inlined` | `-` | `-` | `-` | `-` | `-` |
| `lte_t2::UlCcchMessage::encode_pdu` | `1647->0` | `64->0` | `5->0` | `23->0` | `67->0` | `1->0` |
| `lte_t2::UlCcchMessage::decode_pdu` | `inlined` | `-` | `-` | `-` | `-` | `-` |
| `s1ap_t0::S1apPdu::decode_pdu` | `842->842` | `56->56` | `4->4` | `7->7` | `29->29` | `4->4` |
| `s1ap_t0::S1apPdu::encode_pdu` | `879->879` | `0->0` | `2->2` | `1->1` | `34->34` | `7->7` |
| `s1ap_hybrid::S1apPdu::decode_pdu` | `inlined` | `-` | `-` | `-` | `-` | `-` |
| `s1ap_hybrid::S1apPdu::encode_pdu` | `2510->2468` | `56->48` | `2->1` | `14->14` | `105->115` | `0->0` |
| `s1ap_t2::S1apPdu::decode_pdu` | `inlined` | `-` | `-` | `-` | `-` | `-` |
| `s1ap_t2::S1apPdu::encode_pdu` | `2536->3306` | `40->48` | `2->1` | `84->84` | `88->168` | `0->0` |

### `libvasn_simd.rlib` Multi-ISA Instruction Audit Delta
| ISA Target | Base Insns | Cand Insns | Delta |
| :--- | ---: | ---: | ---: |
| x86_64 AVX2+BMI2 | 1,004 | 1,004 | +0 (+0.0%) |
| aarch64 NEON | 627 | 627 | +0 (+0.0%) |
| aarch64 SVE (+sve) | 379 | 379 | +0 (+0.0%) |
| x86_64 AVX-512 (+avx512*) | 711 | 711 | +0 (+0.0%) |

### Entry #4 — 2026-12-18 — Track C: 6-ISA Unaligned & k=10/u8 batch_int SIMD Kernels + Zero-Overhang k=12 (`1e57b06`)

- **Target PDU / Corpus**: MiniBatch 32x10b (off=5), RRC Mix & 6-ISA batch_int Kernels
- **Hypothesis**: Add 6-ISA (AVX2/AVX-512/SSE4.2/NEON/SVE/SWAR) k=10 unpack/pack, unaligned SIMD pre-shift/post-splice, zero-overhang k=12 pack, MaybeUninit zero-memset decode, and u8 batch_int UPER specialization
- **Conformance Gate**: PASS (`test` + `clippy` + `qemu-aarch64` NEON/SVE + `tshark`)
- **Decision**: **Keep**
- **Notes**: mini_batch_32x10b_t2 Dec 129.89->60.20ns (-53.7%) / Enc 174.65->77.30-85.97ns (-50.8%..-55.7%); rrc_mix_t2 Dec -35.1% / Enc -48.0%..-52.6%; simd_batch_int_32x10b_off0 Dec -79.2%..-80.2% / Enc -76.6%..-79.7%; 32x12b_off0 Enc -59.2%..-67.5%; 32x12b_off5 Dec -64.7%..-70.5%; 32x8b_off5 Dec -65.5%..-68.5%; 4-ISA SIMD insns AVX2 1004->1972 (+96.4%), NEON 627->1067 (+70.2%), SVE 379->666 (+75.7%, verified 128b..2048b), AVX-512 711->1178 (+65.7%); generated footprint +0.0%. 5/5 Conformance Gate PASS.

Baseline: 366cb9c (2026-12-18T17:14:04Z)  vs  Candidate: 1e57b06 (2026-12-18T18:10:27Z)

### Benchmark Latency & Throughput Delta (`AVX2+BMI2`)
| Benchmark | Bytes | Base Dec (ns) | Cand Dec (ns) | Dec Delta | Base Enc (ns) | Cand Enc (ns) | Enc Delta | Cand IQR% |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `s1ap_35b_t0` | 35 | 639.93 | 634.10 | -0.9% | 368.02 | 364.43 | -1.0% | 4.4% |
| `s1ap_35b_t1` | 35 | 378.80 | 378.45 | -0.1% | 206.73 | 193.64 | -6.3% | 3.3% |
| `s1ap_35b_hybrid` | 35 | 348.14 | 355.07 | +2.0% | 172.28 | 169.60 | -1.6% | 2.5% |
| `s1ap_35b_t2` | 35 | 348.97 | 357.33 | +2.4% | 173.52 | 166.80 | -3.9% | 4.1% |
| `s1ap_55b_t0` | 55 | 749.73 | 744.15 | -0.7% | 461.60 | 468.11 | +1.4% | 1.2% |
| `s1ap_55b_t1` | 55 | 495.93 | 465.35 | -6.2% | 299.95 | 283.48 | -5.5% | 4.5% |
| `s1ap_55b_hybrid` | 55 | 470.59 | 448.87 | -4.6% | 269.74 | 264.93 | -1.8% | 4.3% |
| `s1ap_55b_t2` | 55 | 469.14 | 453.77 | -3.3% | 266.96 | 258.81 | -3.1% | 4.6% |
| `s1ap_186b_t0` | 186 | 1654.60 | 1617.22 | -2.3% | 1253.29 | 1262.82 | +0.8% | 1.6% |
| `s1ap_186b_t1` | 186 | 955.07 | 886.85 | -7.1% | 752.92 | 710.46 | -5.6% | 3.6% |
| `s1ap_186b_hybrid` | 186 | 850.59 | 868.81 | +2.1% | 688.63 | 676.66 | -1.7% | 1.9% |
| `s1ap_186b_t2` | 186 | 828.28 | 846.09 | +2.2% | 653.28 | 665.51 | +1.9% | 1.7% |
| `s1ap_mix_t0` | 92 | 1048.55 | 980.67 | -6.5% | 734.28 | 744.15 | +1.3% | 3.5% |
| `s1ap_mix_t1` | 92 | 594.69 | 617.45 | +3.8% | 429.87 | 427.13 | -0.6% | 2.5% |
| `s1ap_mix_hybrid` | 92 | 552.31 | 569.74 | +3.2% | 373.24 | 378.00 | +1.3% | 3.2% |
| `s1ap_mix_t2` | 92 | 575.30 | 567.83 | -1.3% | 373.47 | 365.79 | -2.1% | 2.9% |
| `lte_ulccch_6b_t0` | 6 | 271.08 | 277.97 | +2.5% | 231.20 | 229.79 | -0.6% | 1.9% |
| `lte_ulccch_6b_t1` | 6 | 43.82 | 44.76 | +2.2% | 13.15 | 13.03 | -0.9% | 3.6% |
| `lte_ulccch_6b_t2` | 6 | 38.95 | 35.65 | -8.5% | 4.24 | 4.14 | -2.4% | 2.7% |
| `nr_ulccch_6b_t0` | 6 | 171.19 | 177.09 | +3.4% | 163.22 | 166.06 | +1.7% | 1.5% |
| `nr_ulccch_6b_t1` | 6 | 35.88 | 37.39 | +4.2% | 7.08 | 6.98 | -1.3% | 4.7% |
| `nr_ulccch_6b_t2` | 6 | 33.56 | 31.78 | -5.3% | 6.67 | 6.36 | -4.5% | 4.2% |
| `mini_batch_32x10b_t0` | 41 | 134.70 | 62.29 | -53.8% | 172.58 | 85.79 | -50.3% | 2.3% |
| `mini_batch_32x10b_t1` | 41 | 136.30 | 60.90 | -55.3% | 172.01 | 84.70 | -50.8% | 2.9% |
| `mini_batch_32x10b_t2` | 41 | 129.89 | 60.20 | -53.7% | 174.65 | 85.97 | -50.8% | 2.3% |
| `mini_fast_ctrl_2b_t0` | 2 | 118.18 | 105.59 | -10.7% | 107.90 | 112.73 | +4.5% | 2.3% |
| `mini_fast_ctrl_2b_t1` | 2 | 19.64 | 18.75 | -4.5% | 3.23 | 3.26 | +0.9% | 5.2%* |
| `mini_fast_ctrl_2b_t2` | 2 | 12.85 | 10.94 | -14.9% | 4.06 | 4.08 | +0.6% | 5.6%* |
| `rrc_mix_t0` | 13.75 | 185.12 | 164.23 | -11.3% | 183.33 | 162.82 | -11.2% | 2.1% |
| `rrc_mix_t1` | 13.75 | 58.26 | 41.34 | -29.0% | 49.65 | 27.74 | -44.1% | 3.4% |
| `rrc_mix_t2` | 13.75 | 55.72 | 36.16 | -35.1% | 46.98 | 24.42 | -48.0% | 4.7% |
| `simd_batch_int_32x8b_off0` | 32 | 13.46 | 11.68 | -13.2% | 11.44 | 13.31 | +16.3% | 3.4% |
| `simd_batch_int_32x8b_off5` | 33 | 69.17 | 23.88 | -65.5% | 59.71 | 30.00 | -49.8% | 2.8% |
| `simd_batch_int_32x10b_off0` | 40 | 77.16 | 16.02 | -79.2% | 61.57 | 14.38 | -76.6% | 5.0% |
| `simd_batch_int_32x10b_off5` | 41 | 72.89 | 39.37 | -46.0% | 63.80 | 34.42 | -46.1% | 3.7% |
| `simd_batch_int_32x12b_off0` | 48 | 12.51 | 15.07 | +20.4% | 37.21 | 15.17 | -59.2% | 3.4% |
| `simd_batch_int_32x12b_off5` | 49 | 83.16 | 29.37 | -64.7% | 67.22 | 32.45 | -51.7% | 4.7% |
| `simd_batch_int_32x16b_off0` | 64 | 11.89 | 13.54 | +13.8% | 11.73 | 12.37 | +5.5% | 2.3% |
| `simd_ioc_u16_32keys` | 64 | 3.00 | 3.10 | +3.3% | - | - | - | 1.5% |
| `simd_bit_copy_64b_unaligned` | 64 | 48.53 | 48.72 | +0.4% | - | - | - | 1.5% |
| `simd_char_str_printable_64b` | 64 | 4.52 | 4.82 | +6.6% | - | - | - | 2.4% |
| `simd_preamble_64b` | 64 | 9.10 | 11.13 | +22.3% | 325.55 | 326.06 | +0.2% | 4.8% |

### Benchmark Latency & Throughput Delta (`SWAR`)
| Benchmark | Bytes | Base Dec (ns) | Cand Dec (ns) | Dec Delta | Base Enc (ns) | Cand Enc (ns) | Enc Delta | Cand IQR% |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `s1ap_35b_t0` | 35 | 614.38 | 606.00 | -1.4% | 368.96 | 356.56 | -3.4% | 3.8% |
| `s1ap_35b_t1` | 35 | 370.39 | 417.67 | +12.8% | 205.47 | 211.49 | +2.9% | 5.0%* |
| `s1ap_35b_hybrid` | 35 | 347.93 | 367.82 | +5.7% | 159.30 | 179.84 | +12.9% | 3.1% |
| `s1ap_35b_t2` | 35 | 330.80 | 374.14 | +13.1% | 161.86 | 178.82 | +10.5% | 4.7% |
| `s1ap_55b_t0` | 55 | 712.78 | 752.46 | +5.6% | 457.91 | 482.10 | +5.3% | 4.6% |
| `s1ap_55b_t1` | 55 | 479.66 | 523.74 | +9.2% | 306.40 | 303.33 | -1.0% | 3.1% |
| `s1ap_55b_hybrid` | 55 | 469.46 | 498.78 | +6.2% | 267.04 | 267.74 | +0.3% | 3.7% |
| `s1ap_55b_t2` | 55 | 454.14 | 480.50 | +5.8% | 267.04 | 268.32 | +0.5% | 4.4% |
| `s1ap_186b_t0` | 186 | 1676.00 | 1708.67 | +1.9% | 1336.91 | 1335.80 | -0.1% | 3.5% |
| `s1ap_186b_t1` | 186 | 974.22 | 1036.97 | +6.4% | 795.17 | 798.05 | +0.4% | 3.0% |
| `s1ap_186b_hybrid` | 186 | 905.14 | 926.37 | +2.3% | 719.60 | 749.38 | +4.1% | 2.6% |
| `s1ap_186b_t2` | 186 | 885.47 | 953.59 | +7.7% | 705.27 | 742.79 | +5.3% | 3.0% |
| `s1ap_mix_t0` | 92 | 1040.69 | 1065.12 | +2.3% | 766.47 | 758.80 | -1.0% | 3.3% |
| `s1ap_mix_t1` | 92 | 627.30 | 649.03 | +3.5% | 445.00 | 449.03 | +0.9% | 2.9% |
| `s1ap_mix_hybrid` | 92 | 549.93 | 598.60 | +8.8% | 387.92 | 417.16 | +7.5% | 2.2% |
| `s1ap_mix_t2` | 92 | 605.64 | 604.42 | -0.2% | 416.35 | 406.62 | -2.3% | 2.9% |
| `lte_ulccch_6b_t0` | 6 | 263.62 | 262.57 | -0.4% | 220.92 | 227.83 | +3.1% | 3.4% |
| `lte_ulccch_6b_t1` | 6 | 43.91 | 44.19 | +0.7% | 14.70 | 14.26 | -3.0% | 4.1% |
| `lte_ulccch_6b_t2` | 6 | 38.81 | 40.45 | +4.2% | 3.95 | 4.71 | +19.1% | 6.1%* |
| `nr_ulccch_6b_t0` | 6 | 176.05 | 167.51 | -4.9% | 151.46 | 162.25 | +7.1% | 1.9% |
| `nr_ulccch_6b_t1` | 6 | 37.33 | 37.71 | +1.0% | 7.23 | 6.90 | -4.6% | 4.8% |
| `nr_ulccch_6b_t2` | 6 | 34.88 | 29.62 | -15.1% | 6.46 | 6.48 | +0.2% | 5.3%* |
| `mini_batch_32x10b_t0` | 41 | 192.98 | 128.61 | -33.4% | 174.48 | 119.00 | -31.8% | 4.6% |
| `mini_batch_32x10b_t1` | 41 | 187.89 | 125.98 | -33.0% | 176.84 | 119.51 | -32.4% | 2.8% |
| `mini_batch_32x10b_t2` | 41 | 189.88 | 128.51 | -32.3% | 172.43 | 120.35 | -30.2% | 3.4% |
| `mini_fast_ctrl_2b_t0` | 2 | 109.36 | 114.56 | +4.8% | 108.13 | 111.29 | +2.9% | 2.0% |
| `mini_fast_ctrl_2b_t1` | 2 | 17.93 | 20.07 | +11.9% | 4.42 | 4.12 | -6.8% | 3.7% |
| `mini_fast_ctrl_2b_t2` | 2 | 13.11 | 12.20 | -7.0% | 3.32 | 3.40 | +2.3% | 5.0%* |
| `rrc_mix_t0` | 13.75 | 188.07 | 185.75 | -1.2% | 178.03 | 163.63 | -8.1% | 2.1% |
| `rrc_mix_t1` | 13.75 | 71.33 | 59.45 | -16.7% | 47.72 | 36.80 | -22.9% | 4.6% |
| `rrc_mix_t2` | 13.75 | 67.25 | 56.14 | -16.5% | 45.74 | 34.30 | -25.0% | 3.9% |
| `simd_batch_int_32x8b_off0` | 32 | 9.51 | 11.10 | +16.7% | 11.48 | 12.78 | +11.3% | 5.0% |
| `simd_batch_int_32x8b_off5` | 33 | 119.64 | 26.82 | -77.6% | 63.07 | 33.19 | -47.4% | 4.1% |
| `simd_batch_int_32x10b_off0` | 40 | 129.78 | 77.35 | -40.4% | 66.16 | 44.47 | -32.8% | 3.4% |
| `simd_batch_int_32x10b_off5` | 41 | 126.11 | 97.04 | -23.1% | 69.43 | 70.05 | +0.9% | 2.2% |
| `simd_batch_int_32x12b_off0` | 48 | 39.67 | 41.41 | +4.4% | 46.76 | 49.87 | +6.7% | 3.1% |
| `simd_batch_int_32x12b_off5` | 49 | 141.43 | 62.12 | -56.1% | 73.09 | 76.57 | +4.8% | 2.3% |
| `simd_batch_int_32x16b_off0` | 64 | 35.38 | 38.19 | +7.9% | 29.40 | 31.00 | +5.4% | 2.3% |
| `simd_ioc_u16_32keys` | 64 | 7.79 | 8.28 | +6.3% | - | - | - | 1.2% |
| `simd_bit_copy_64b_unaligned` | 64 | 55.93 | 59.54 | +6.4% | - | - | - | 4.1% |
| `simd_char_str_printable_64b` | 64 | 58.78 | 62.76 | +6.8% | - | - | - | 2.4% |
| `simd_preamble_64b` | 64 | 14.12 | 15.45 | +9.4% | 332.79 | 340.60 | +2.3% | 3.0% |

### Linked Symbol Footprint Delta (`bench_avx2`, `nm --print-size`)
| Module | Base `.T` | Cand `.T` | Delta `.T` | Base Total | Cand Total | Delta Total |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: |
| `s1ap_t0` | 756,648 | 756,648 | +0.0% | 891,837 | 891,837 | +0.0% |
| `s1ap_t1` | 791,164 | 791,164 | +0.0% | 803,853 | 803,853 | +0.0% |
| `s1ap_hybrid` | 777,092 | 777,092 | +0.0% | 911,833 | 911,833 | +0.0% |
| `s1ap_t2` | 1,400,273 | 1,400,273 | +0.0% | 1,412,962 | 1,412,962 | +0.0% |
| `lte_t0` | 13,638 | 13,638 | +0.0% | 18,730 | 18,730 | +0.0% |
| `lte_t1` | 12,300 | 12,300 | +0.0% | 12,300 | 12,300 | +0.0% |
| `lte_t2` | 4,966 | 4,966 | +0.0% | 4,966 | 4,966 | +0.0% |
| `nr_t0` | 5,597 | 5,597 | +0.0% | 8,401 | 8,401 | +0.0% |
| `nr_t1` | 4,819 | 4,819 | +0.0% | 4,819 | 4,819 | +0.0% |
| `nr_t2` | 448 | 448 | +0.0% | 448 | 448 | +0.0% |
| `mini_t0` | 1,188 | 1,188 | +0.0% | 1,500 | 1,500 | +0.0% |
| `mini_t1` | 1,083 | 1,083 | +0.0% | 1,083 | 1,083 | +0.0% |
| `mini_t2` | 634 | 634 | +0.0% | 634 | 634 | +0.0% |

### Deep x86_64 Function Frame Profile Delta (`bench_avx2`)
| Function | Size (B) | Frame (B) | Pushes | Calls | Branches | AVX2/BMI2 |
| :--- | :--- | :--- | :--- | :--- | :--- | :--- |
| `nr_t1::UlCcchMessage::encode_pdu` | `454->454` | `0->0` | `0->0` | `0->0` | `14->14` | `0->0` |
| `nr_t1::UlCcchMessage::decode_pdu` | `inlined` | `-` | `-` | `-` | `-` | `-` |
| `nr_t2::UlCcchMessage::encode_pdu` | `448->448` | `0->0` | `0->0` | `0->0` | `14->14` | `0->0` |
| `nr_t2::UlCcchMessage::decode_pdu` | `inlined` | `-` | `-` | `-` | `-` | `-` |
| `lte_t1::UlCcchMessage::encode_pdu` | `1786->1786` | `64->64` | `5->5` | `8->8` | `66->66` | `7->7` |
| `lte_t1::UlCcchMessage::decode_pdu` | `inlined` | `-` | `-` | `-` | `-` | `-` |
| `lte_t2::UlCcchMessage::encode_pdu` | `inlined` | `-` | `-` | `-` | `-` | `-` |
| `lte_t2::UlCcchMessage::decode_pdu` | `inlined` | `-` | `-` | `-` | `-` | `-` |
| `s1ap_t0::S1apPdu::decode_pdu` | `842->842` | `56->56` | `4->4` | `7->7` | `29->29` | `4->4` |
| `s1ap_t0::S1apPdu::encode_pdu` | `879->879` | `0->0` | `2->2` | `1->1` | `34->34` | `7->7` |
| `s1ap_hybrid::S1apPdu::decode_pdu` | `inlined` | `-` | `-` | `-` | `-` | `-` |
| `s1ap_hybrid::S1apPdu::encode_pdu` | `2468->2468` | `48->48` | `1->1` | `14->14` | `115->115` | `0->0` |
| `s1ap_t2::S1apPdu::decode_pdu` | `inlined` | `-` | `-` | `-` | `-` | `-` |
| `s1ap_t2::S1apPdu::encode_pdu` | `3306->3306` | `48->48` | `1->1` | `84->84` | `168->168` | `0->0` |

### `libvasn_simd.rlib` Multi-ISA Instruction Audit Delta
| ISA Target | Base Insns | Cand Insns | Delta |
| :--- | ---: | ---: | ---: |
| x86_64 AVX2+BMI2 | 1,004 | 1,972 | +968 (+96.4%) |
| aarch64 NEON | 627 | 1,067 | +440 (+70.2%) |
| aarch64 SVE (+sve) | 379 | 666 | +287 (+75.7%) |
| x86_64 AVX-512 (+avx512*) | 711 | 1,178 | +467 (+65.7%) |

### Entry #5 — 2026-12-18 — Track D: S1AP Direct IOC Dispatch, Register-Returning Short-Slice Refill & Fast Byte-Aligned APER Primitives (`4f145bd`)

- **Target PDU / Corpus**: S1AP 35B/55B/186B/Mix Hybrid & Tier 2 + NR/LTE Decode
- **Hypothesis**: Eliminate redundant double lookup_ioc_aper before match key in decode_with_key, replace byte-by-byte refill_tail with O(1) register-returning load_refill_word, add aligned BitReader/BitWriter fast paths & inline <128B OpenType/fixed-octet specializations
- **Conformance Gate**: PASS (`test` + `clippy` + `qemu-aarch64` NEON/SVE + `tshark`)
- **Decision**: **Keep**
- **Notes**: s1ap_35b_hybrid Dec 355.07->226.98ns (-36.1%, 4.41 Mpps) / Enc 169.60->82.76ns (-51.2%, 12.08 Mpps); s1ap_55b_hybrid Dec -31.4% / Enc -38.7%; s1ap_186b_hybrid Dec -42.7% / Enc -59.1%; s1ap_mix_hybrid Dec -41.0% / Enc -51.3%; nr_ulccch_6b_t2 Dec 31.78->14.24ns (-55.2%, 70.2 Mpps); mini_fast_ctrl_2b_t2 Dec -46.1% / Enc -23.9%; s1ap_hybrid footprint +2.08% (<=+5% guardrail PASS). 5/5 Conformance Gate + vasn-desktop PASS.

Baseline: 1e57b06 (2026-12-18T18:10:27Z)  vs  Candidate: 4f145bd (2026-12-18T19:01:10Z)

### Benchmark Latency & Throughput Delta (`AVX2+BMI2`)
| Benchmark | Bytes | Base Dec (ns) | Cand Dec (ns) | Dec Delta | Base Enc (ns) | Cand Enc (ns) | Enc Delta | Cand IQR% |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `s1ap_35b_t0` | 35 | 634.10 | 513.88 | -19.0% | 364.43 | 330.34 | -9.4% | 1.7% |
| `s1ap_35b_t1` | 35 | 378.45 | 242.01 | -36.1% | 193.64 | 101.48 | -47.6% | 5.2%* |
| `s1ap_35b_hybrid` | 35 | 355.07 | 226.98 | -36.1% | 169.60 | 82.76 | -51.2% | 1.2% |
| `s1ap_35b_t2` | 35 | 357.33 | 222.61 | -37.7% | 166.80 | 87.16 | -47.7% | 1.0% |
| `s1ap_55b_t0` | 55 | 744.15 | 607.58 | -18.4% | 468.11 | 417.87 | -10.7% | 0.8% |
| `s1ap_55b_t1` | 55 | 465.35 | 323.13 | -30.6% | 283.48 | 177.05 | -37.5% | 1.2% |
| `s1ap_55b_hybrid` | 55 | 448.87 | 308.04 | -31.4% | 264.93 | 162.35 | -38.7% | 1.8% |
| `s1ap_55b_t2` | 55 | 453.77 | 312.02 | -31.2% | 258.81 | 162.85 | -37.1% | 2.1% |
| `s1ap_186b_t0` | 186 | 1617.22 | 1447.59 | -10.5% | 1262.82 | 1232.13 | -2.4% | 2.1% |
| `s1ap_186b_t1` | 186 | 886.85 | 577.17 | -34.9% | 710.46 | 297.50 | -58.1% | 1.6% |
| `s1ap_186b_hybrid` | 186 | 868.81 | 498.10 | -42.7% | 676.66 | 277.01 | -59.1% | 1.2% |
| `s1ap_186b_t2` | 186 | 846.09 | 509.15 | -39.8% | 665.51 | 262.63 | -60.5% | 2.6% |
| `s1ap_mix_t0` | 92 | 980.67 | 870.87 | -11.2% | 744.15 | 677.62 | -8.9% | 5.3%* |
| `s1ap_mix_t1` | 92 | 617.45 | 391.13 | -36.7% | 427.13 | 201.37 | -52.9% | 1.4% |
| `s1ap_mix_hybrid` | 92 | 569.74 | 336.22 | -41.0% | 378.00 | 184.19 | -51.3% | 0.8% |
| `s1ap_mix_t2` | 92 | 567.83 | 346.68 | -38.9% | 365.79 | 180.17 | -50.7% | 2.3% |
| `lte_ulccch_6b_t0` | 6 | 277.97 | 278.17 | +0.1% | 229.79 | 241.24 | +5.0% | 2.2% |
| `lte_ulccch_6b_t1` | 6 | 44.76 | 39.84 | -11.0% | 13.03 | 11.97 | -8.1% | 1.6% |
| `lte_ulccch_6b_t2` | 6 | 35.65 | 26.37 | -26.0% | 4.14 | 5.42 | +30.9% | 4.0% |
| `nr_ulccch_6b_t0` | 6 | 177.09 | 163.30 | -7.8% | 166.06 | 168.88 | +1.7% | 4.0% |
| `nr_ulccch_6b_t1` | 6 | 37.39 | 30.36 | -18.8% | 6.98 | 6.45 | -7.6% | 1.7% |
| `nr_ulccch_6b_t2` | 6 | 31.78 | 14.24 | -55.2% | 6.36 | 6.27 | -1.5% | 2.0% |
| `mini_batch_32x10b_t0` | 41 | 62.29 | 70.35 | +12.9% | 85.79 | 91.02 | +6.1% | 1.2% |
| `mini_batch_32x10b_t1` | 41 | 60.90 | 69.70 | +14.5% | 84.70 | 90.57 | +6.9% | 1.1% |
| `mini_batch_32x10b_t2` | 41 | 60.20 | 68.25 | +13.4% | 85.97 | 90.73 | +5.5% | 1.1% |
| `mini_fast_ctrl_2b_t0` | 2 | 105.59 | 110.07 | +4.2% | 112.73 | 122.42 | +8.6% | 1.0% |
| `mini_fast_ctrl_2b_t1` | 2 | 18.75 | 8.79 | -53.1% | 3.26 | 4.19 | +28.4% | 3.9% |
| `mini_fast_ctrl_2b_t2` | 2 | 10.94 | 5.89 | -46.1% | 4.08 | 3.11 | -23.9% | 3.0% |
| `rrc_mix_t0` | 13.75 | 164.23 | 165.47 | +0.8% | 162.82 | 171.28 | +5.2% | 1.0% |
| `rrc_mix_t1` | 13.75 | 41.34 | 36.54 | -11.6% | 27.74 | 27.10 | -2.3% | 2.2% |
| `rrc_mix_t2` | 13.75 | 36.16 | 28.70 | -20.6% | 24.42 | 25.47 | +4.3% | 2.4% |
| `simd_batch_int_32x8b_off0` | 32 | 11.68 | 11.81 | +1.1% | 13.31 | 15.16 | +13.8% | 0.7% |
| `simd_batch_int_32x8b_off5` | 33 | 23.88 | 24.07 | +0.8% | 30.00 | 32.57 | +8.6% | 2.0% |
| `simd_batch_int_32x10b_off0` | 40 | 16.02 | 16.76 | +4.6% | 14.38 | 15.53 | +8.0% | 1.8% |
| `simd_batch_int_32x10b_off5` | 41 | 39.37 | 39.54 | +0.5% | 34.42 | 36.69 | +6.6% | 1.0% |
| `simd_batch_int_32x12b_off0` | 48 | 15.07 | 14.53 | -3.6% | 15.17 | 16.39 | +8.0% | 1.3% |
| `simd_batch_int_32x12b_off5` | 49 | 29.37 | 29.68 | +1.0% | 32.45 | 36.09 | +11.2% | 0.5% |
| `simd_batch_int_32x16b_off0` | 64 | 13.54 | 12.46 | -7.9% | 12.37 | 14.01 | +13.2% | 1.1% |
| `simd_ioc_u16_32keys` | 64 | 3.10 | 3.77 | +21.7% | - | - | - | 0.4% |
| `simd_bit_copy_64b_unaligned` | 64 | 48.72 | 50.55 | +3.8% | - | - | - | 0.3% |
| `simd_char_str_printable_64b` | 64 | 4.82 | 5.95 | +23.4% | - | - | - | 3.0% |
| `simd_preamble_64b` | 64 | 11.13 | 9.88 | -11.2% | 326.06 | 327.53 | +0.5% | 0.3% |

### Benchmark Latency & Throughput Delta (`SWAR`)
| Benchmark | Bytes | Base Dec (ns) | Cand Dec (ns) | Dec Delta | Base Enc (ns) | Cand Enc (ns) | Enc Delta | Cand IQR% |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `s1ap_35b_t0` | 35 | 606.00 | 512.23 | -15.5% | 356.56 | 345.87 | -3.0% | 5.7%* |
| `s1ap_35b_t1` | 35 | 417.67 | 244.93 | -41.4% | 211.49 | 124.98 | -40.9% | 5.4%* |
| `s1ap_35b_hybrid` | 35 | 367.82 | 229.10 | -37.7% | 179.84 | 93.40 | -48.1% | 4.1% |
| `s1ap_35b_t2` | 35 | 374.14 | 236.34 | -36.8% | 178.82 | 84.42 | -52.8% | 4.8% |
| `s1ap_55b_t0` | 55 | 752.46 | 605.51 | -19.5% | 482.10 | 429.15 | -11.0% | 4.2% |
| `s1ap_55b_t1` | 55 | 523.74 | 322.11 | -38.5% | 303.33 | 204.76 | -32.5% | 0.8% |
| `s1ap_55b_hybrid` | 55 | 498.78 | 315.12 | -36.8% | 267.74 | 170.15 | -36.4% | 0.5% |
| `s1ap_55b_t2` | 55 | 480.50 | 319.29 | -33.5% | 268.32 | 164.01 | -38.9% | 0.9% |
| `s1ap_186b_t0` | 186 | 1708.67 | 1524.83 | -10.8% | 1335.80 | 1314.66 | -1.6% | 1.6% |
| `s1ap_186b_t1` | 186 | 1036.97 | 648.47 | -37.5% | 798.05 | 419.37 | -47.5% | 1.5% |
| `s1ap_186b_hybrid` | 186 | 926.37 | 570.15 | -38.5% | 749.38 | 371.79 | -50.4% | 4.6% |
| `s1ap_186b_t2` | 186 | 953.59 | 577.01 | -39.5% | 742.79 | 361.96 | -51.3% | 1.7% |
| `s1ap_mix_t0` | 92 | 1065.12 | 888.95 | -16.5% | 758.80 | 713.41 | -6.0% | 0.4% |
| `s1ap_mix_t1` | 92 | 649.03 | 406.97 | -37.3% | 449.03 | 256.10 | -43.0% | 0.7% |
| `s1ap_mix_hybrid` | 92 | 598.60 | 364.36 | -39.1% | 417.16 | 217.83 | -47.8% | 0.9% |
| `s1ap_mix_t2` | 92 | 604.42 | 370.73 | -38.7% | 406.62 | 213.35 | -47.5% | 0.7% |
| `lte_ulccch_6b_t0` | 6 | 262.57 | 269.10 | +2.5% | 227.83 | 233.81 | +2.6% | 0.6% |
| `lte_ulccch_6b_t1` | 6 | 44.19 | 43.57 | -1.4% | 14.26 | 15.63 | +9.7% | 12.8%* |
| `lte_ulccch_6b_t2` | 6 | 40.45 | 26.30 | -35.0% | 4.71 | 5.44 | +15.6% | 3.2% |
| `nr_ulccch_6b_t0` | 6 | 167.51 | 161.36 | -3.7% | 162.25 | 166.74 | +2.8% | 3.0% |
| `nr_ulccch_6b_t1` | 6 | 37.71 | 29.86 | -20.8% | 6.90 | 6.43 | -6.8% | 3.4% |
| `nr_ulccch_6b_t2` | 6 | 29.62 | 15.31 | -48.3% | 6.48 | 6.27 | -3.3% | 5.2%* |
| `mini_batch_32x10b_t0` | 41 | 128.61 | 136.19 | +5.9% | 119.00 | 129.88 | +9.1% | 5.6%* |
| `mini_batch_32x10b_t1` | 41 | 125.98 | 130.91 | +3.9% | 119.51 | 129.32 | +8.2% | 3.6% |
| `mini_batch_32x10b_t2` | 41 | 128.51 | 132.53 | +3.1% | 120.35 | 126.49 | +5.1% | 2.5% |
| `mini_fast_ctrl_2b_t0` | 2 | 114.56 | 119.32 | +4.2% | 111.29 | 121.94 | +9.6% | 1.9% |
| `mini_fast_ctrl_2b_t1` | 2 | 20.07 | 8.57 | -57.3% | 4.12 | 3.10 | -24.8% | 2.6% |
| `mini_fast_ctrl_2b_t2` | 2 | 12.20 | 5.89 | -51.8% | 3.40 | 3.10 | -8.9% | 4.3% |
| `rrc_mix_t0` | 13.75 | 185.75 | 182.17 | -1.9% | 163.63 | 180.02 | +10.0% | 3.5% |
| `rrc_mix_t1` | 13.75 | 59.45 | 52.76 | -11.2% | 36.80 | 38.60 | +4.9% | 4.1% |
| `rrc_mix_t2` | 13.75 | 56.14 | 45.80 | -18.4% | 34.30 | 36.72 | +7.0% | 3.7% |
| `simd_batch_int_32x8b_off0` | 32 | 11.10 | 11.81 | +6.4% | 12.78 | 12.90 | +0.9% | 4.5% |
| `simd_batch_int_32x8b_off5` | 33 | 26.82 | 28.75 | +7.2% | 33.19 | 37.77 | +13.8% | 3.6% |
| `simd_batch_int_32x10b_off0` | 40 | 77.35 | 79.18 | +2.4% | 44.47 | 47.56 | +7.0% | 4.1% |
| `simd_batch_int_32x10b_off5` | 41 | 97.04 | 100.64 | +3.7% | 70.05 | 78.80 | +12.5% | 4.7% |
| `simd_batch_int_32x12b_off0` | 48 | 41.41 | 44.55 | +7.6% | 49.87 | 50.70 | +1.7% | 3.1% |
| `simd_batch_int_32x12b_off5` | 49 | 62.12 | 63.95 | +2.9% | 76.57 | 82.19 | +7.3% | 1.5% |
| `simd_batch_int_32x16b_off0` | 64 | 38.19 | 39.52 | +3.5% | 31.00 | 33.21 | +7.1% | 1.2% |
| `simd_ioc_u16_32keys` | 64 | 8.28 | 8.56 | +3.3% | - | - | - | 0.4% |
| `simd_bit_copy_64b_unaligned` | 64 | 59.54 | 59.14 | -0.7% | - | - | - | 0.5% |
| `simd_char_str_printable_64b` | 64 | 62.76 | 62.66 | -0.2% | - | - | - | 0.2% |
| `simd_preamble_64b` | 64 | 15.45 | 15.21 | -1.5% | 340.60 | 362.77 | +6.5% | 1.7% |

### Linked Symbol Footprint Delta (`bench_avx2`, `nm --print-size`)
| Module | Base `.T` | Cand `.T` | Delta `.T` | Base Total | Cand Total | Delta Total |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: |
| `s1ap_t0` | 756,648 | 785,858 | +3.9% | 891,837 | 921,047 | +3.3% |
| `s1ap_t1` | 791,164 | 800,628 | +1.2% | 803,853 | 800,628 | -0.4% |
| `s1ap_hybrid` | 777,092 | 796,071 | +2.4% | 911,833 | 930,812 | +2.1% |
| `s1ap_t2` | 1,400,273 | 1,502,830 | +7.3% | 1,412,962 | 1,502,830 | +6.4% |
| `lte_t0` | 13,638 | 12,074 | -11.5% | 18,730 | 17,166 | -8.4% |
| `lte_t1` | 12,300 | 10,093 | -17.9% | 12,300 | 10,093 | -17.9% |
| `lte_t2` | 4,966 | 4,971 | +0.1% | 4,966 | 4,971 | +0.1% |
| `nr_t0` | 5,597 | 4,755 | -15.0% | 8,401 | 7,559 | -10.0% |
| `nr_t1` | 4,819 | 3,671 | -23.8% | 4,819 | 3,671 | -23.8% |
| `nr_t2` | 448 | 452 | +0.9% | 448 | 452 | +0.9% |
| `mini_t0` | 1,188 | 713 | -40.0% | 1,500 | 1,025 | -31.7% |
| `mini_t1` | 1,083 | 883 | -18.5% | 1,083 | 883 | -18.5% |
| `mini_t2` | 634 | 598 | -5.7% | 634 | 598 | -5.7% |

### Deep x86_64 Function Frame Profile Delta (`bench_avx2`)
| Function | Size (B) | Frame (B) | Pushes | Calls | Branches | AVX2/BMI2 |
| :--- | :--- | :--- | :--- | :--- | :--- | :--- |
| `nr_t1::UlCcchMessage::encode_pdu` | `454->404` | `0->0` | `0->0` | `0->0` | `14->13` | `0->0` |
| `nr_t1::UlCcchMessage::decode_pdu` | `inlined` | `-` | `-` | `-` | `-` | `-` |
| `nr_t2::UlCcchMessage::encode_pdu` | `448->452` | `0->0` | `0->0` | `0->0` | `14->14` | `0->0` |
| `nr_t2::UlCcchMessage::decode_pdu` | `inlined` | `-` | `-` | `-` | `-` | `-` |
| `lte_t1::UlCcchMessage::encode_pdu` | `1786->1770` | `64->64` | `5->5` | `8->8` | `66->66` | `7->7` |
| `lte_t1::UlCcchMessage::decode_pdu` | `inlined` | `-` | `-` | `-` | `-` | `-` |
| `lte_t2::UlCcchMessage::encode_pdu` | `inlined` | `-` | `-` | `-` | `-` | `-` |
| `lte_t2::UlCcchMessage::decode_pdu` | `inlined` | `-` | `-` | `-` | `-` | `-` |
| `s1ap_t0::S1apPdu::decode_pdu` | `842->682` | `56->56` | `4->6` | `7->7` | `29->22` | `4->1` |
| `s1ap_t0::S1apPdu::encode_pdu` | `879->602` | `0->0` | `2->2` | `1->1` | `34->22` | `7->7` |
| `s1ap_hybrid::S1apPdu::decode_pdu` | `inlined` | `-` | `-` | `-` | `-` | `-` |
| `s1ap_hybrid::S1apPdu::encode_pdu` | `2468->6131` | `48->152` | `1->6` | `14->27` | `115->211` | `0->1` |
| `s1ap_t2::S1apPdu::decode_pdu` | `inlined` | `-` | `-` | `-` | `-` | `-` |
| `s1ap_t2::S1apPdu::encode_pdu` | `3306->65573` | `48->312` | `1->6` | `84->353` | `168->2069` | `0->378` |

### `libvasn_simd.rlib` Multi-ISA Instruction Audit Delta
| ISA Target | Base Insns | Cand Insns | Delta |
| :--- | ---: | ---: | ---: |
| x86_64 AVX2+BMI2 | 1,972 | 1,934 | -38 (-1.9%) |
| aarch64 NEON | 1,067 | 1,068 | +1 (+0.1%) |
| aarch64 SVE (+sve) | 666 | 666 | +0 (+0.0%) |
| x86_64 AVX-512 (+avx512*) | 1,178 | 1,140 | -38 (-3.2%) |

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

---

## v2 Baseline — LTE Live-Traffic (Full-Channel LTE-RRC + Flattened S1AP + Flattened X2AP + `vasn-simd`)

> Switched from v1 synthetic small-sample corpus (17 payloads, 6B..1.3KB) to 3GPP LTE live-network weighted traffic (126 payloads, 1B..22KB, Apple/Huawei/Xiaomi/Cat.4 profiles, full-depth recursive container decode/encode, `schema_version = 2`). Starting from `v0.6.0` (clean zero-`.clone()` driver), canonical v2 baselines and Pareto gates evaluate strictly out-of-the-box **`table` / `auto`** tiers (**35 benchmarks** = 24 replays + 11 SIMD microkernels); historical v1 entries `#0–#11` and initial v2 entry `v2-#0` (`table`/`auto`/`guided`) are preserved verbatim.

| Date | Commit | Target | Entry & Hypothesis | Latency Delta | Throughput | Primary Footprints (`.T+.R`) | SIMD ISA | Conformance | Decision |
| :--- | :--- | :--- | :--- | :--- | :--- | :--- | :--- | :--- | :--- |
| 2026-12-22 | `367d42d` | LTE Live-Traffic (3 scenes × 4 replays × 3 tiers) + 11 vasn-simd | **v2-#0**: Establish clean v2 live-network baseline (1B..22KB, full-depth recursive containers, per-tier isolated binaries, schema_version=2) | `urban_macro_all_guided`: dec `29296.7ns` / enc `23115.0ns` | dec `0.18` / enc `0.23` Gbps | `lte_rrc_guided` 883,560B; `s1ap_guided` 102,270B; `x2ap_guided` 95,903B | AVX2=1934, NEON=0, SVE=0, AVX512=1140 | PASS | **Baseline** |
| 2026-12-23 | `8c64603` | urban_macro_all_auto (APER + UPER, Table + Auto) | **v2-#1**: Split BitReader::read_bit(s) into #[inline(always)] register fast paths + #[cold] #[inline(never)] slow refill paths to eliminate 506-537B out-of-line copies, 6 callee-saved pushes, and sret stack round-trips | `urban_macro_all_auto.dec`: `16982.4` -> `13376.2` (`-21.2%`) | `0.075 Mpps / 0.39 Gbps` | `lte_rrc_auto` 744,054B; `s1ap_auto` 60,028B; `x2ap_auto` 74,151B | AVX2=1944, NEON=1068, SVE=666, AVX512=1140 | PASS (full 5-check) | **Keep** |
| 2026-12-23 | `81ca3fd` | urban_macro_all_auto (APER + UPER, Table + Auto) | **v2-#2**: Add P4 SeqOfLoopBody auto-unroll for small SEQUENCE OF / FlatSingleIeList element structs (<=8 root fields, depth<=2 inline children) across UPER & APER, direct SeqOfUnrolledNominalSlice TableVm->Unrolled loop, and heavy AUTO #[inline(never)] BIN dedup (+64B SIMD bench buffer alignment) | `urban_macro_all_auto.enc`: `13859.7` -> `4781.6` (`-65.5%`) | `0.209 Mpps / 1.10 Gbps` | `lte_rrc_auto` 1,059,549B; `s1ap_auto` 126,787B; `x2ap_auto` 214,913B | AVX2=1944, NEON=1068, SVE=666, AVX512=1140 | PASS (full 5-check) | **Keep** |
| 2026-12-23 | `bfddaa2` | urban_macro_all_auto (APER + UPER, Table + Auto) | **v2-#3**: Candidate 1 (runtime): add <=8B/<=64b register-accumulator fast paths for unaligned bit/octet slices, eliminate double-outlining in BitReader::read_bits_slow/read_bit_slow via inline 8B refill + sibling tail-calls, add BumpArena::alloc_uninit_bytes + 6-ISA uninit-safe copy_unaligned_bytes_uninit to remove redundant memset(0), and split UPER/APER enumerated ext==1 cold paths + one-shot read_ext_zero_then_bits; Candidate 2 (compiler): raise P4 CostModel::max_auto_seq_of_elem_fields 8->12 to cover remaining hot SeqOf structs (BandCombinationParametersR13, MeasResultWlanR13, LogMeasInfoR10, DrbToAddMod) | `urban_macro_all_auto.enc`: `4781.6` -> `3784.8` (`-20.9%`) | `0.264 Mpps / 1.39 Gbps` | `lte_rrc_auto` 1,115,153B; `s1ap_auto` 131,665B; `x2ap_auto` 224,974B | AVX2=2007, NEON=1078, SVE=676, AVX512=1179 | PASS (full 5-check) | **Keep** |
| 2026-12-23 | `ed69798` | urban_macro_all_auto (APER + UPER, Table + Auto) | **v2-#4**: Eliminate redundant hot-path bits_read updates and total_bits checks in BitReader via loaded_bits invariant maintained in refill + interior avail>=9 fast path in read_bits_slow/read_bit_slow; replace BumpArena::alloc_raw multi-branch alignment with branchless two's-complement bitmask; simplify BitWriter::write_bits with new_used + ptr::write_unaligned while keeping 8B flush inline to preserve register SROA (after A/B experiment proved cold-outlining write_bits caused +15..31% flagship encode stalls) | `urban_macro_all_auto.dec`: `4662.1` -> `4159.2` (`-10.8%`) | `0.240 Mpps / 1.27 Gbps` | `lte_rrc_auto` 1,049,259B; `s1ap_auto` 132,235B; `x2ap_auto` 214,490B | AVX2=2004, NEON=1078, SVE=676, AVX512=1179 | PASS (full 5-check) | **Keep** |
| 2026-12-23 | `b67beb9` | urban_macro_all_auto (APER + UPER, Table + Auto) | **v2-#5**: 2A branchless 0-bit optional unit-enum/NULL (AsnOpt::write_flag_at + 0-code encode) + 2B all-optional preamble&payload_mask==0 fast-skip + 2C UPER local register bit-accumulator encode (fusing header + small fields + trailing mandatory SeqOf len into 1 write_bits) + 2D UPER fused header+prefix decode (incl. BitReader::read_prefix_and_ext_zero_bits) + fast_ext_enum RFC 2195 u16 direct tag read/write eliminating LLVM indirect jump tables | `urban_macro_all_auto.enc`: `3882.1` -> `3586.9` (`-7.6%`) | `0.279 Mpps / 1.47 Gbps` | `lte_rrc_auto` 1,004,479B; `s1ap_auto` 132,203B; `x2ap_auto` 213,496B | AVX2=2008, NEON=1078, SVE=676, AVX512=1179 | PASS (full 5-check) | **Keep** |
| 2026-12-24 | `0f3c8d2` | urban_macro_all_auto (APER + UPER, Table + Auto) | **v2-#6**: Replace BitWriter bits_used with bits_free (1..=64) to eliminate v2-#4 AVX2+BMI2 register spill and shrink write_bits/align_to_octet_zero fast paths; simplify BitReader align_to_octet and read_aligned_u8/u16_be via loaded_bits invariant; enforce mandatory strict monotonic non-regression ab-gate | `urban_macro_all_auto.enc`: `3586.9` -> `2897.8` (`-19.2%`) | `0.345 Mpps / 1.82 Gbps` | `lte_rrc_auto` 998,197B; `s1ap_auto` 129,915B; `x2ap_auto` 224,056B | AVX2=2005, NEON=1078, SVE=676, AVX512=1179 | PASS (full 5-check) | **Keep** |
| 2026-12-24 | `01ec9e1` | LTE-RRC Uu + S1AP/X2AP control-plane envelopes (35-bench v2 corpus) | **v2-#7**: Eliminate high-frequency TableVm dispatch bounces on PDU root envelopes (DL/UL-DCCH/CCCH, S1AP/X2AP-PDU), compact root bodies (RadioResourceConfigDedicated, MacMainConfig), inline CHOICE fields, and APER FlatIeContainer small CHOICEs (Cause) via generic Phase 2 CostModel-bounded P5/P6 rules. | `urban_macro_all_auto`: dec `3016.1ns` / enc `2975.3ns` | dec `1.75` / enc `1.77` Gbps | `lte_rrc_auto` 1,316,138B; `s1ap_auto` 162,819B; `x2ap_auto` 273,579B | AVX2=2005, NEON=1078, SVE=676, AVX512=1179 | PASS | **Keep** |
| 2026-12-24 | `11e5c88` | LTE-RRC / S1AP / X2AP UPER heavy & mid traffic (35-bench v2 corpus) | **v2-#8**: Eliminate per-field BitReader/BitWriter memory syncs, multi-layer leaf struct calls, NonExtEnum jump tables, and non-inlined heavy-tail SeqOf loops via 2E register-window decode, depth-2 NestedLeaf 2C/2E absorption, ColdOptOutlinePlan, RegWindowStruct SeqOf slice loops, and 16-bit AsnOpt::write_zero_enum_flag_at. | `urban_macro_all_auto.dec`: `3638.5` -> `2765.5` (`-24.0%`) | `0.362 Mpps / 1.90 Gbps` | `lte_rrc_auto` 1,297,429B; `s1ap_auto` 162,819B; `x2ap_auto` 273,579B | AVX2=2015, NEON=1078, SVE=676, AVX512=1179 | PASS (full 5-check) | **Keep** |
| 2026-12-25 | `8f169bc` | Full 35-bench v2 corpus (LTE-RRC / S1AP / X2AP + 11 `vasn-simd`, `Table` & `Auto`, `AVX2+BMI2` & `SWAR`) | **v2-#9**: Compact Arena ABI (`>=64B` optional/ext `Option<&'a T>` auto-boxing, 16B niche wrappers `BitSlice`/`OptBitSlice`/`OptSlice`/`OptStr`, inline `SmallBitString{8..64}`, 1B `OptUnitFlag` SWAR run pack/unpack, 2-ptr `BumpArena`, `root_sorted++ext_sorted` + `ext_tail_offset` contiguous zero-fill, fused 18-bit APER IE header write, UPER `StructLayoutFlags::{ALL_EXT_BYTE_TAG, CONTIGUOUS_EXT_FIELDS}` extension scan) + unified 2-table `evolve.py ab`. | `urban_macro_all_auto` (Xeon 2.00GHz A/B): Dec `6277.5`->`5468.8` (`-12.88%`), Enc `5809.3`->`4588.8` (`-21.01%`); `PeakArena` `1312.6`->`477.4 KB` (`2.75x`) | `urban_macro_all_auto`: `0.96 / 1.15 Gbps`; `endc_anchor_all_auto`: `1.20 / 1.38 Gbps` | `lte_rrc_auto` 1,293,875B (`-3,554B`); `s1ap_auto` 160,151B (`-2,668B`); `x2ap_auto` 270,230B (`-3,349B`); `bench_auto_avx2` `-9,752B` | AVX2=2015, NEON=1078, SVE=676, AVX512=1179 (`+0.0%`); 35/35 A/B PASS | PASS (full 5-check) | **Keep** |
<!-- V2_LEDGER_TABLE_END -->

### v2 Detailed Iteration Notes

#### Entry v2-#0 — 2026-12-22 — LTE Live-Traffic Baseline v2 (Full-Channel LTE-RRC + Flattened S1AP + Flattened X2AP + vasn-simd) (`367d42d`)

- **Target**: LTE Live-Traffic (3 scenes × 4 replays × 3 tiers) + 11 vasn-simd
- **Hypothesis**: Establish clean v2 live-network baseline (1B..22KB, full-depth recursive containers, per-tier isolated binaries, schema_version=2)
- **Conformance Gate**: PASS
- **Decision**: **Baseline**
- **Notes**: Replaces v1 17-stream small-sample corpus. Per-message drilldown on lte_urban_macro guided/AVX2 confirms 4.8% jumbo_>8KB flagship UE-Cap messages account for ~97% of full-depth eNodeB CPU and up to 1.33 MiB BumpArena usage (outer APER framing is <0.6% of total cost).

=== vasn v2 LTE Live-Traffic Snapshot (commit=367d42d, wall=299.09s, cpu=Intel(R) Xeon(R) CPU @ 2.30GHz, benchmarks=47, noisy=8) ===

### Scene: `lte_urban_macro` (AVX2+BMI2 vs SWAR, Full-Depth Real-eNodeB Containers)
| Key | AvgB | Dec ns | Dec Gbps | Enc ns | Enc Gbps | AVX2/SWAR (Dec/Enc) | IQR% | PeakArena | AvgArena |
| :--- | ---: | ---: | ---: | ---: | ---: | :---: | ---: | ---: | ---: |
| `urban_macro_lte_rrc_table` | 85.1 | 1553.4 | 0.44 | 1248.5 | 0.55 | 1.02x / 1.01x | 6.2%* | 38.9 KB | 9.6 KB |
| `urban_macro_lte_rrc_auto` | 85.1 | 1114.3 | 0.61 | 820.1 | 0.83 | 1.00x / 1.07x | 3.4% | 38.9 KB | 9.6 KB |
| `urban_macro_lte_rrc_guided` | 85.1 | 886.9 | 0.77 | 683.1 | 1.00 | 1.01x / 1.01x | 8.1%* | 38.9 KB | 9.6 KB |
| `urban_macro_s1ap_table` | 1368.4 | 77711.0 | 0.14 | 62497.4 | 0.18 | 1.05x / 1.02x | 3.7% | 1312.6 KB | 90.2 KB |
| `urban_macro_s1ap_auto` | 1368.4 | 73893.4 | 0.15 | 56876.2 | 0.19 | 1.08x / 1.14x | 2.0% | 1312.6 KB | 90.2 KB |
| `urban_macro_s1ap_guided` | 1368.4 | 61257.6 | 0.18 | 46707.3 | 0.23 | 1.09x / 1.07x | 3.3% | 1312.6 KB | 90.2 KB |
| `urban_macro_x2ap_table` | 2471.0 | 136558.9 | 0.14 | 111387.6 | 0.18 | 1.07x / 1.03x | 2.8% | 1294.8 KB | 167.2 KB |
| `urban_macro_x2ap_auto` | 2471.0 | 133004.2 | 0.15 | 102583.0 | 0.19 | 1.10x / 1.12x | 1.0% | 1294.8 KB | 167.2 KB |
| `urban_macro_x2ap_guided` | 2471.0 | 112193.8 | 0.18 | 86998.9 | 0.23 | 1.07x / 1.01x | 3.5% | 1294.8 KB | 167.2 KB |
| `urban_macro_all_table` | 658.0 | 37197.8 | 0.14 | 33007.3 | 0.16 | 1.03x / 0.93x | 4.6% | 1312.6 KB | 47.4 KB |
| `urban_macro_all_auto` | 658.0 | 35418.4 | 0.15 | 27974.5 | 0.19 | 1.05x / 1.11x | 2.3% | 1312.6 KB | 47.4 KB |
| `urban_macro_all_guided` | 658.0 | 29296.7 | 0.18 | 23115.0 | 0.23 | 1.06x / 1.03x | 4.6% | 1312.6 KB | 47.4 KB |

### Scene: `lte_high_mobility` (AVX2+BMI2 vs SWAR, Full-Depth Real-eNodeB Containers)
| Key | AvgB | Dec ns | Dec Gbps | Enc ns | Enc Gbps | AVX2/SWAR (Dec/Enc) | IQR% | PeakArena | AvgArena |
| :--- | ---: | ---: | ---: | ---: | ---: | :---: | ---: | ---: | ---: |
| `high_mobility_lte_rrc_table` | 73.3 | 1880.3 | 0.31 | 1438.4 | 0.41 | 0.98x / 1.02x | 1.6% | 38.9 KB | 9.9 KB |
| `high_mobility_lte_rrc_auto` | 73.3 | 1312.7 | 0.45 | 992.0 | 0.59 | 1.01x / 1.05x | 3.3% | 38.9 KB | 9.9 KB |
| `high_mobility_lte_rrc_guided` | 73.3 | 1045.9 | 0.56 | 813.2 | 0.72 | 0.99x / 0.99x | 4.6% | 38.9 KB | 9.9 KB |
| `high_mobility_s1ap_table` | 1380.3 | 77958.0 | 0.14 | 65027.7 | 0.17 | 1.03x / 1.01x | 2.9% | 1312.6 KB | 91.1 KB |
| `high_mobility_s1ap_auto` | 1380.3 | 76952.3 | 0.14 | 60592.1 | 0.18 | 1.02x / 1.09x | 1.5% | 1312.6 KB | 91.1 KB |
| `high_mobility_s1ap_guided` | 1380.3 | 64172.4 | 0.17 | 50719.9 | 0.22 | 1.02x / 1.00x | 3.2% | 1312.6 KB | 91.1 KB |
| `high_mobility_x2ap_table` | 2449.7 | 137913.1 | 0.14 | 111947.3 | 0.18 | 1.04x / 1.02x | 5.3%* | 1294.8 KB | 165.8 KB |
| `high_mobility_x2ap_auto` | 2449.7 | 131900.5 | 0.15 | 102770.0 | 0.19 | 1.04x / 1.10x | 2.2% | 1294.8 KB | 165.8 KB |
| `high_mobility_x2ap_guided` | 2449.7 | 112927.0 | 0.17 | 83795.9 | 0.23 | 1.03x / 1.03x | 3.8% | 1294.8 KB | 165.8 KB |
| `high_mobility_all_table` | 751.1 | 40558.9 | 0.15 | 36408.3 | 0.17 | 1.08x / 1.00x | 1.6% | 1312.6 KB | 53.5 KB |
| `high_mobility_all_auto` | 751.1 | 40729.0 | 0.15 | 34859.6 | 0.17 | 1.04x / 1.05x | 13.2%* | 1312.6 KB | 53.5 KB |
| `high_mobility_all_guided` | 751.1 | 33486.7 | 0.18 | 27962.7 | 0.21 | 1.08x / 1.01x | 3.5% | 1312.6 KB | 53.5 KB |

### Scene: `lte_endc_anchor` (AVX2+BMI2 vs SWAR, Full-Depth Real-eNodeB Containers)
| Key | AvgB | Dec ns | Dec Gbps | Enc ns | Enc Gbps | AVX2/SWAR (Dec/Enc) | IQR% | PeakArena | AvgArena |
| :--- | ---: | ---: | ---: | ---: | ---: | :---: | ---: | ---: | ---: |
| `endc_anchor_lte_rrc_table` | 94.2 | 1614.0 | 0.47 | 1297.8 | 0.58 | 1.01x / 1.01x | 4.4% | 38.9 KB | 9.9 KB |
| `endc_anchor_lte_rrc_auto` | 94.2 | 1131.2 | 0.67 | 867.3 | 0.87 | 1.02x / 1.06x | 5.2%* | 38.9 KB | 9.9 KB |
| `endc_anchor_lte_rrc_guided` | 94.2 | 902.5 | 0.84 | 704.1 | 1.07 | 1.03x / 1.05x | 1.9% | 38.9 KB | 9.9 KB |
| `endc_anchor_s1ap_table` | 1691.9 | 78548.0 | 0.17 | 65571.3 | 0.21 | 1.08x / 1.02x | 7.2%* | 1329.2 KB | 94.3 KB |
| `endc_anchor_s1ap_auto` | 1691.9 | 78496.8 | 0.17 | 59952.8 | 0.23 | 1.03x / 1.11x | 3.3% | 1329.2 KB | 94.3 KB |
| `endc_anchor_s1ap_guided` | 1691.9 | 63414.8 | 0.21 | 47926.5 | 0.28 | 1.06x / 1.07x | 1.1% | 1329.2 KB | 94.3 KB |
| `endc_anchor_x2ap_table` | 2148.0 | 74475.4 | 0.23 | 61267.1 | 0.28 | 1.12x / 1.06x | 2.7% | 1307.8 KB | 92.7 KB |
| `endc_anchor_x2ap_auto` | 2148.0 | 73490.8 | 0.23 | 64251.9 | 0.27 | 1.05x / 0.99x | 11.4%* | 1307.8 KB | 92.7 KB |
| `endc_anchor_x2ap_guided` | 2148.0 | 60573.9 | 0.28 | 45961.1 | 0.37 | 1.06x / 1.05x | 1.5% | 1307.8 KB | 92.7 KB |
| `endc_anchor_all_table` | 798.2 | 33708.1 | 0.19 | 30337.3 | 0.21 | 1.11x / 1.07x | 4.6% | 1329.2 KB | 46.0 KB |
| `endc_anchor_all_auto` | 798.2 | 34287.9 | 0.19 | 27686.3 | 0.23 | 1.04x / 1.11x | 5.2%* | 1329.2 KB | 46.0 KB |
| `endc_anchor_all_guided` | 798.2 | 27993.5 | 0.23 | 22275.1 | 0.29 | 1.05x / 1.04x | 2.6% | 1329.2 KB | 46.0 KB |

### Direct `vasn-simd` Microkernels (AVX2+BMI2 vs SWAR)
| Kernel | Bytes | Dec ns | Dec Gbps | Enc ns | Enc Gbps | AVX2/SWAR (Dec/Enc) | IQR% |
| :--- | ---: | ---: | ---: | ---: | ---: | :---: | ---: |
| `simd_batch_int_32x8b_off0` | 32 | 12.70 | 20.16 | 13.58 | 18.86 | 0.92x / 0.94x | 1.7% |
| `simd_batch_int_32x8b_off5` | 33 | 25.62 | 10.31 | 31.26 | 8.45 | 1.28x / 1.17x | 2.1% |
| `simd_batch_int_32x10b_off0` | 40 | 17.86 | 17.91 | 13.98 | 22.89 | 4.78x / 3.46x | 1.0% |
| `simd_batch_int_32x10b_off5` | 41 | 39.73 | 8.26 | 39.64 | 8.27 | 2.57x / 1.84x | 0.3% |
| `simd_batch_int_32x12b_off0` | 48 | 15.98 | 24.02 | 15.40 | 24.94 | 2.74x / 3.34x | 1.0% |
| `simd_batch_int_32x12b_off5` | 49 | 31.40 | 12.48 | 34.69 | 11.30 | 2.09x / 2.26x | 2.0% |
| `simd_batch_int_32x16b_off0` | 64 | 13.24 | 38.68 | 12.42 | 41.22 | 2.97x / 2.78x | 1.1% |
| `simd_ioc_u16_32keys` | 64 | 3.01 | 170.34 | - | - | 2.79x | 0.5% |
| `simd_bit_copy_64b_unaligned` | 64 | 51.91 | 9.86 | - | - | 1.17x | 0.3% |
| `simd_char_str_printable_64b` | 64 | 5.43 | 94.28 | - | - | 11.81x | 0.9% |
| `simd_preamble_64b` | 64 | 9.82 | 52.13 | 326.38 | 1.57 | 1.40x / 1.11x | 2.7% |

### Linked Per-Tier Binary Footprints (`bench_{table,auto,guided}_avx2`, bytes)
| Crate | `.text` (B) | `.rodata` (B) | Total (B) | Symbols |
| :--- | ---: | ---: | ---: | ---: |
| `lte_rrc_table` | 62,781 | 198,948 | **261,729** | 66 |
| `lte_rrc_auto` | 650,072 | 142,188 | **792,260** | 1,018 |
| `lte_rrc_guided` | 750,888 | 132,672 | **883,560** | 1,108 |
| `s1ap_table` | 23,220 | 38,968 | **62,188** | 49 |
| `s1ap_auto` | 31,571 | 38,140 | **69,711** | 47 |
| `s1ap_guided` | 66,054 | 36,216 | **102,270** | 105 |
| `x2ap_table` | 14,793 | 58,379 | **73,172** | 24 |
| `x2ap_auto` | 22,170 | 57,371 | **79,541** | 22 |
| `x2ap_guided` | 39,584 | 56,319 | **95,903** | 60 |

libvasn_simd.rlib ISA ops: AVX2+BMI2=1934, NEON=0, SVE=0, AVX-512=1140 (total vec=2217)

#### Entry v2-#1 — 2026-12-23 — BitReader::read_bit(s) Fast/Slow Path Split (M7-A1) (`8c64603`)

- **Target**: urban_macro_all_auto (APER + UPER, Table + Auto)
- **Hypothesis**: Split BitReader::read_bit(s) into #[inline(always)] register fast paths + #[cold] #[inline(never)] slow refill paths to eliminate 506-537B out-of-line copies, 6 callee-saved pushes, and sret stack round-trips
- **Conformance Gate**: PASS (full 5-check)
- **Decision**: **Keep**
- **Notes**: All 24 AVX2 replays dec -11.4%..-23.2% (urban_macro_all_auto 16982->13376ns -21.2%, endc_anchor_lte_rrc_auto 1.41->1.73 Gbps); SWAR dec -12.2%..-21.5%; zero regressions across all 134 series. Deterministic callgrind Ir/msg: s1ap_init_ctx_setup_apple_flagship dec -14.7% (8.34M->7.11M), lte_meas_rpt_a3 dec -13.3% (11498->9969), pure APER outer-only -1.2%..-3.3%. ARM64 aarch64-linux-gnu-objdump confirms 100% inline fast path (0 bl calls, decode_fast_primitive stp x29/x30 only) and llvm-mca Neoverse-N2 RThroughput=2.3 cycles. All 3 auto crates shrank .text (-1.5%..-3.7%). 5/5 conformance PASS. (BitWriter::write_bits split was A/B tested and reverted because write_bits is already inlined into leaf uper::encode_fast_primitive.)

Baseline: 7ded048 (2026-12-23T10:36:30Z)  vs  Candidate: 8c64603 (2026-12-23T11:34:02Z)

### Benchmark Latency & Throughput Delta (`AVX2+BMI2`)
| Benchmark | AvgB | Base Dec (ns) | Cand Dec (ns) | Dec Δ | Base Enc (ns) | Cand Enc (ns) | Enc Δ | AVX2/SWAR | IQR% | PeakArena |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | :---: | ---: | ---: |
| `urban_macro_lte_rrc_table` | 85.1 | 716.6 | 634.5 | -11.4% | 596.8 | 582.9 | -2.3% | 1.02x / 1.03x | 5.6%* | 38.9KB |
| `urban_macro_lte_rrc_auto` | 85.1 | 521.2 | 450.6 | -13.5% | 414.8 | 393.3 | -5.2% | 1.01x / 1.07x | 7.5%* | 38.9KB |
| `urban_macro_s1ap_table` | 1368.4 | 36032.4 | 30291.1 | -15.9% | 30638.6 | 29322.0 | -4.3% | 1.04x / 1.06x | 7.2%* | 1312.6KB |
| `urban_macro_s1ap_auto` | 1368.4 | 35603.6 | 27644.2 | -22.4% | 29859.6 | 29365.5 | -1.7% | 1.08x / 1.02x | 10.3%* | 1312.6KB |
| `urban_macro_x2ap_table` | 2471.0 | 65204.9 | 51292.7 | -21.3% | 53874.1 | 48561.3 | -9.9% | 1.09x / 1.14x | 6.6%* | 1294.8KB |
| `urban_macro_x2ap_auto` | 2471.0 | 64134.3 | 53608.1 | -16.4% | 52905.8 | 51359.4 | -2.9% | 1.04x / 1.03x | 7.8%* | 1294.8KB |
| `urban_macro_all_table` | 658.0 | 17168.9 | 13592.4 | -20.8% | 15052.4 | 14935.6 | -0.8% | 1.08x / 0.99x | 9.4%* | 1312.6KB |
| `urban_macro_all_auto` | 658.0 | 16982.4 | 13376.2 | -21.2% | 14639.7 | 13859.7 | -5.3% | 1.14x / 1.08x | 7.9%* | 1312.6KB |
| `high_mobility_lte_rrc_table` | 73.3 | 843.6 | 707.0 | -16.2% | 697.3 | 652.8 | -6.4% | 1.04x / 1.08x | 5.3%* | 38.9KB |
| `high_mobility_lte_rrc_auto` | 73.3 | 630.7 | 510.5 | -19.1% | 496.5 | 474.1 | -4.5% | 1.02x / 1.02x | 7.0%* | 38.9KB |
| `high_mobility_s1ap_table` | 1380.3 | 35747.7 | 30585.3 | -14.4% | 30519.3 | 30341.4 | -0.6% | 1.04x / 1.08x | 5.0% | 1312.6KB |
| `high_mobility_s1ap_auto` | 1380.3 | 35898.5 | 30148.5 | -16.0% | 30531.3 | 30058.3 | -1.5% | 1.04x / 1.02x | 3.7% | 1312.6KB |
| `high_mobility_x2ap_table` | 2449.7 | 65331.7 | 54547.1 | -16.5% | 53707.8 | 51513.5 | -4.1% | 1.03x / 1.07x | 2.0% | 1294.8KB |
| `high_mobility_x2ap_auto` | 2449.7 | 63772.1 | 53382.9 | -16.3% | 51973.6 | 49770.5 | -4.2% | 1.04x / 1.07x | 6.5%* | 1294.8KB |
| `high_mobility_all_table` | 751.1 | 19473.3 | 16663.9 | -14.4% | 16863.0 | 16784.3 | -0.5% | 1.05x / 1.04x | 4.7% | 1312.6KB |
| `high_mobility_all_auto` | 751.1 | 19260.4 | 16357.3 | -15.1% | 16698.3 | 15928.1 | -4.6% | 0.99x / 0.99x | 8.7%* | 1312.6KB |
| `endc_anchor_lte_rrc_table` | 94.2 | 748.9 | 662.5 | -11.5% | 622.0 | 613.9 | -1.3% | 1.02x / 1.02x | 5.4%* | 38.9KB |
| `endc_anchor_lte_rrc_auto` | 94.2 | 536.2 | 436.3 | -18.6% | 430.4 | 429.2 | -0.3% | 1.06x / 0.99x | 7.6%* | 38.9KB |
| `endc_anchor_s1ap_table` | 1691.9 | 37198.6 | 28571.4 | -23.2% | 31919.4 | 30625.8 | -4.1% | 1.10x / 1.04x | 7.4%* | 1329.2KB |
| `endc_anchor_s1ap_auto` | 1691.9 | 36985.1 | 29349.0 | -20.6% | 30672.5 | 30932.7 | +0.8% | 1.05x / 0.98x | 5.3%* | 1329.2KB |
| `endc_anchor_x2ap_table` | 2148 | 36238.5 | 29999.4 | -17.2% | 29977.0 | 29694.9 | -0.9% | 1.01x / 1.01x | 5.3%* | 1307.8KB |
| `endc_anchor_x2ap_auto` | 2148 | 35657.2 | 29738.0 | -16.6% | 29185.2 | 29400.0 | +0.7% | 1.02x / 0.96x | 3.8% | 1307.8KB |
| `endc_anchor_all_table` | 798.2 | 16669.2 | 13104.0 | -21.4% | 14582.0 | 14434.2 | -1.0% | 1.06x / 1.01x | 8.5%* | 1329.2KB |
| `endc_anchor_all_auto` | 798.2 | 16391.7 | 12738.5 | -22.3% | 14220.1 | 14174.2 | -0.3% | 1.08x / 1.03x | 9.4%* | 1329.2KB |
| `simd_batch_int_32x8b_off0` | 32 | 5.1 | 5.0 | -2.0% | 5.4 | 5.3 | -1.8% | 1.26x / 1.09x | 8.6%* | — |
| `simd_batch_int_32x8b_off5` | 33 | 10.2 | 10.0 | -2.4% | 13.9 | 14.3 | +2.8% | 1.29x / 1.07x | 5.4%* | — |
| `simd_batch_int_32x10b_off0` | 40 | 8.1 | 8.0 | -0.8% | 6.8 | 6.6 | -3.9% | 3.50x / 2.70x | 4.1% | — |
| `simd_batch_int_32x10b_off5` | 41 | 24.0 | 23.8 | -1.0% | 17.7 | 17.2 | -3.0% | 1.55x / 1.70x | 3.2% | — |
| `simd_batch_int_32x12b_off0` | 48 | 6.7 | 6.5 | -4.0% | 7.0 | 7.0 | -0.4% | 3.11x / 2.67x | 4.3% | — |
| `simd_batch_int_32x12b_off5` | 49 | 16.5 | 16.5 | -0.2% | 17.8 | 17.6 | -0.8% | 1.80x / 1.84x | 5.6%* | — |
| `simd_batch_int_32x16b_off0` | 64 | 5.9 | 5.7 | -2.8% | 12.5 | 5.9 | -52.6% | 3.06x / 2.02x | 5.6%* | — |
| `simd_ioc_u16_32keys` | 64 | 1.9 | 1.8 | -1.6% | - | - | - | 3.76x | 3.8% | — |
| `simd_bit_copy_64b_unaligned` | 64 | 22.0 | 22.0 | -0.2% | - | - | - | 1.24x | 3.2% | — |
| `simd_char_str_printable_64b` | 64 | 3.1 | 3.0 | -1.0% | - | - | - | 13.79x | 6.4%* | — |
| `simd_preamble_64b` | 64 | 4.7 | 4.4 | -5.9% | 173.0 | 166.5 | -3.7% | 1.51x / 1.11x | 4.6% | — |

### Benchmark Latency & Throughput Delta (`SWAR`)
| Benchmark | AvgB | Base Dec (ns) | Cand Dec (ns) | Dec Δ | Base Enc (ns) | Cand Enc (ns) | Enc Δ | IQR% | PeakArena |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `urban_macro_lte_rrc_table` | 85.1 | 733.8 | 644.1 | -12.2% | 601.7 | 598.1 | -0.6% | 6.4%* | 38.9KB |
| `urban_macro_lte_rrc_auto` | 85.1 | 527.4 | 455.9 | -13.5% | 431.0 | 421.9 | -2.1% | 4.2% | 38.9KB |
| `urban_macro_s1ap_table` | 1368.4 | 37717.6 | 31548.4 | -16.4% | 31499.6 | 31116.7 | -1.2% | 8.3%* | 1312.6KB |
| `urban_macro_s1ap_auto` | 1368.4 | 37449.7 | 29927.0 | -20.1% | 31319.8 | 30082.5 | -4.0% | 7.5%* | 1312.6KB |
| `urban_macro_x2ap_table` | 2471.0 | 68528.2 | 56093.0 | -18.1% | 55281.5 | 55348.1 | +0.1% | 7.1%* | 1294.8KB |
| `urban_macro_x2ap_auto` | 2471.0 | 67908.4 | 55804.7 | -17.8% | 53899.6 | 52740.2 | -2.2% | 4.9% | 1294.8KB |
| `urban_macro_all_table` | 658.0 | 18003.6 | 14703.9 | -18.3% | 15381.0 | 14730.6 | -4.2% | 10.3%* | 1312.6KB |
| `urban_macro_all_auto` | 658.0 | 17795.0 | 15208.7 | -14.5% | 15092.1 | 15037.2 | -0.4% | 11.3%* | 1312.6KB |
| `high_mobility_lte_rrc_table` | 73.3 | 874.7 | 737.6 | -15.7% | 712.5 | 706.8 | -0.8% | 5.4%* | 38.9KB |
| `high_mobility_lte_rrc_auto` | 73.3 | 622.1 | 519.7 | -16.5% | 501.8 | 485.1 | -3.3% | 9.2%* | 38.9KB |
| `high_mobility_s1ap_table` | 1380.3 | 38532.4 | 31796.2 | -17.5% | 32508.5 | 32746.8 | +0.7% | 6.6%* | 1312.6KB |
| `high_mobility_s1ap_auto` | 1380.3 | 37872.7 | 31447.7 | -17.0% | 31867.7 | 30767.1 | -3.5% | 6.3%* | 1312.6KB |
| `high_mobility_x2ap_table` | 2449.7 | 67334.9 | 56101.8 | -16.7% | 54652.1 | 54904.2 | +0.5% | 5.8%* | 1294.8KB |
| `high_mobility_x2ap_auto` | 2449.7 | 66478.2 | 55524.0 | -16.5% | 53802.1 | 53441.1 | -0.7% | 7.1%* | 1294.8KB |
| `high_mobility_all_table` | 751.1 | 20843.5 | 17437.0 | -16.3% | 17649.4 | 17521.8 | -0.7% | 0.9% | 1312.6KB |
| `high_mobility_all_auto` | 751.1 | 20285.8 | 16202.7 | -20.1% | 17266.1 | 15810.0 | -8.4% | 6.1%* | 1312.6KB |
| `endc_anchor_lte_rrc_table` | 94.2 | 770.9 | 677.2 | -12.2% | 639.4 | 625.0 | -2.2% | 9.0%* | 38.9KB |
| `endc_anchor_lte_rrc_auto` | 94.2 | 546.6 | 462.6 | -15.4% | 441.8 | 426.3 | -3.5% | 7.7%* | 38.9KB |
| `endc_anchor_s1ap_table` | 1691.9 | 39328.2 | 31557.0 | -19.8% | 32964.0 | 31846.4 | -3.4% | 5.0%* | 1329.2KB |
| `endc_anchor_s1ap_auto` | 1691.9 | 38821.5 | 30704.5 | -20.9% | 32401.8 | 30239.6 | -6.7% | 6.1%* | 1329.2KB |
| `endc_anchor_x2ap_table` | 2148 | 38311.0 | 30308.9 | -20.9% | 31362.9 | 30004.4 | -4.3% | 7.5%* | 1307.8KB |
| `endc_anchor_x2ap_auto` | 2148 | 37368.6 | 30332.5 | -18.8% | 30232.7 | 28255.9 | -6.5% | 9.9%* | 1307.8KB |
| `endc_anchor_all_table` | 798.2 | 17665.8 | 13873.8 | -21.5% | 15286.5 | 14510.2 | -5.1% | 8.1%* | 1329.2KB |
| `endc_anchor_all_auto` | 798.2 | 17269.0 | 13754.3 | -20.4% | 14882.4 | 14637.5 | -1.6% | 4.4% | 1329.2KB |
| `simd_batch_int_32x8b_off0` | 32 | 6.5 | 6.4 | -1.5% | 5.8 | 5.8 | +0.3% | 2.2% | — |
| `simd_batch_int_32x8b_off5` | 33 | 13.0 | 12.9 | -0.6% | 15.5 | 15.3 | -0.9% | 3.7% | — |
| `simd_batch_int_32x10b_off0` | 40 | 28.2 | 28.2 | -0.2% | 18.4 | 17.7 | -3.7% | 8.9%* | — |
| `simd_batch_int_32x10b_off5` | 41 | 37.1 | 36.8 | -0.7% | 29.4 | 29.3 | -0.5% | 8.3%* | — |
| `simd_batch_int_32x12b_off0` | 48 | 20.1 | 20.1 | -0.1% | 18.9 | 18.7 | -1.1% | 1.0% | — |
| `simd_batch_int_32x12b_off5` | 49 | 30.0 | 29.6 | -1.2% | 32.6 | 32.5 | -0.1% | 1.4% | — |
| `simd_batch_int_32x16b_off0` | 64 | 18.4 | 17.6 | -4.5% | 12.6 | 11.9 | -5.5% | 2.3% | — |
| `simd_ioc_u16_32keys` | 64 | 7.0 | 6.9 | -1.5% | - | - | - | 6.0%* | — |
| `simd_bit_copy_64b_unaligned` | 64 | 27.4 | 27.3 | -0.5% | - | - | - | 2.3% | — |
| `simd_char_str_printable_64b` | 64 | 41.8 | 42.0 | +0.4% | - | - | - | 3.7% | — |
| `simd_preamble_64b` | 64 | 6.7 | 6.7 | -0.3% | 185.7 | 184.9 | -0.5% | 1.9% | — |

### Linked Symbol Footprint Delta (`bench_{table,auto}_avx2`, `nm --print-size`)
| Module | Base `.T` | Cand `.T` | Delta `.T` | Base Total | Cand Total | Delta Total |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: |
| `lte_rrc_table` | 28,937 | 29,122 | +0.6% | 227,885 | 228,070 | +0.1% |
| `lte_rrc_auto` | 616,228 | 601,866 | -2.3% | 758,416 | 744,054 | -1.9% |
| `s1ap_table` | 14,386 | 14,061 | -2.3% | 53,354 | 53,029 | -0.6% |
| `s1ap_auto` | 22,737 | 21,888 | -3.7% | 60,877 | 60,028 | -1.4% |
| `x2ap_table` | 9,660 | 9,705 | +0.5% | 68,039 | 68,084 | +0.1% |
| `x2ap_auto` | 17,037 | 16,780 | -1.5% | 74,408 | 74,151 | -0.3% |

### Deep x86_64 Function Frame Profile Delta (`bench_{table,auto}_avx2`)
| Function | Size (B) | Frame (B) | Pushes | Calls | Branches | AVX2/BMI2 |
| :--- | :--- | :--- | :--- | :--- | :--- | :--- |
| `aper::decode_struct_into_trusted` | `3895->3964` | `184->184` | `10->10` | `26->25` | `162->168` | `53->63` |
| `aper::encode_struct_from_trusted` | `3847->3847` | `120->120` | `6->6` | `17->17` | `155->155` | `73->73` |
| `aper::decode_flat_ie_container_into_trusted` | `3386->3087` | `536->520` | `7->6` | `16->16` | `110->115` | `25->21` |
| `aper::encode_flat_ie_container_from_trusted` | `2597->2597` | `200->200` | `7->7` | `13->13` | `89->89` | `18->18` |
| `uper::decode_struct_into_trusted` | `1632->1768` | `168->184` | `6->6` | `15->15` | `67->76` | `6->10` |
| `uper::encode_struct_from_trusted` | `2166->2166` | `56->56` | `7->7` | `7->7` | `93->93` | `22->22` |
| `uper::decode_field_trusted` | `1520->1592` | `104->104` | `6->6` | `14->14` | `56->64` | `3->5` |
| `uper::encode_field_trusted` | `1487->1487` | `24->24` | `6->6` | `7->7` | `71->71` | `11->11` |
| `uper::decode_fast_primitive` | `2358->3661` | `40->40` | `6->4` | `20->19` | `116->185` | `3->30` |
| `uper::encode_fast_primitive` | `1759->1759` | `0->0` | `1->1` | `0->0` | `84->84` | `27->27` |
| `s1ap_table::S1apPdu::decode_pdu` | `24->24` | `0->0` | `0->0` | `0->0` | `1->1` | `0->0` |
| `s1ap_table::S1apPdu::encode_pdu` | `374->374` | `48->48` | `1->1` | `3->3` | `12->12` | `0->0` |
| `s1ap_auto::S1apPdu::decode_pdu` | `24->24` | `0->0` | `0->0` | `0->0` | `1->1` | `0->0` |
| `s1ap_auto::S1apPdu::encode_pdu` | `374->374` | `48->48` | `1->1` | `3->3` | `12->12` | `0->0` |
| `x2ap_table::X2apPdu::decode_pdu` | `24->24` | `0->0` | `0->0` | `0->0` | `1->1` | `0->0` |
| `x2ap_table::X2apPdu::encode_pdu` | `374->374` | `48->48` | `1->1` | `3->3` | `12->12` | `0->0` |
| `x2ap_auto::X2apPdu::decode_pdu` | `24->24` | `0->0` | `0->0` | `0->0` | `1->1` | `0->0` |
| `x2ap_auto::X2apPdu::encode_pdu` | `374->374` | `48->48` | `1->1` | `3->3` | `12->12` | `0->0` |
| `lte_rrc_table::UlDcchMessage::decode_pdu` | `24->24` | `0->0` | `0->0` | `0->0` | `1->1` | `0->0` |
| `lte_rrc_table::UlDcchMessage::encode_pdu` | `429->429` | `56->56` | `4->4` | `4->4` | `19->19` | `1->1` |
| `lte_rrc_auto::UlDcchMessage::decode_pdu` | `24->24` | `0->0` | `0->0` | `0->0` | `1->1` | `0->0` |
| `lte_rrc_auto::UlDcchMessage::encode_pdu` | `429->429` | `56->56` | `4->4` | `4->4` | `19->19` | `1->1` |
| `lte_rrc_table::DlDcchMessage::decode_pdu` | `24->24` | `0->0` | `0->0` | `0->0` | `1->1` | `0->0` |
| `lte_rrc_table::DlDcchMessage::encode_pdu` | `33->33` | `0->0` | `0->0` | `0->0` | `1->1` | `0->0` |
| `lte_rrc_auto::DlDcchMessage::decode_pdu` | `24->24` | `0->0` | `0->0` | `0->0` | `1->1` | `0->0` |
| `lte_rrc_auto::DlDcchMessage::encode_pdu` | `33->33` | `0->0` | `0->0` | `0->0` | `1->1` | `0->0` |
| `lte_rrc_table::UeEutraCapability::decode_pdu` | `24->24` | `0->0` | `0->0` | `0->0` | `1->1` | `0->0` |
| `lte_rrc_table::UeEutraCapability::encode_pdu` | `429->429` | `56->56` | `4->4` | `4->4` | `19->19` | `1->1` |
| `lte_rrc_auto::UeEutraCapability::decode_pdu` | `24->24` | `0->0` | `0->0` | `0->0` | `1->1` | `0->0` |
| `lte_rrc_auto::UeEutraCapability::encode_pdu` | `429->429` | `56->56` | `4->4` | `4->4` | `19->19` | `1->1` |
| `lte_rrc_table::HandoverPreparationInformation::decode_pdu` | `24->24` | `0->0` | `0->0` | `0->0` | `1->1` | `0->0` |
| `lte_rrc_table::HandoverPreparationInformation::encode_pdu` | `429->429` | `56->56` | `4->4` | `4->4` | `19->19` | `1->1` |
| `lte_rrc_auto::HandoverPreparationInformation::decode_pdu` | `24->24` | `0->0` | `0->0` | `0->0` | `1->1` | `0->0` |
| `lte_rrc_auto::HandoverPreparationInformation::encode_pdu` | `429->429` | `56->56` | `4->4` | `4->4` | `19->19` | `1->1` |

### `libvasn_simd.rlib` Multi-ISA Instruction Audit Delta
| ISA Target | Base Insns | Cand Insns | Delta |
| :--- | ---: | ---: | ---: |
| x86_64 AVX2+BMI2 | 1,934 | 1,944 | +10 (+0.5%) |
| aarch64 NEON | 1,068 | 1,068 | +0 (+0.0%) |
| aarch64 SVE (+sve) | 666 | 666 | +0 (+0.0%) |
| x86_64 AVX-512 (+avx512*) | 1,140 | 1,140 | +0 (+0.0%) |

#### Entry v2-#2 — 2026-12-23 — P4 SeqOfLoopBody Auto-Unroll + Direct Slice Loop + Heavy AUTO BIN Dedup (M8) (`81ca3fd`)

- **Target**: urban_macro_all_auto (APER + UPER, Table + Auto)
- **Hypothesis**: Add P4 SeqOfLoopBody auto-unroll for small SEQUENCE OF / FlatSingleIeList element structs (<=8 root fields, depth<=2 inline children) across UPER & APER, direct SeqOfUnrolledNominalSlice TableVm->Unrolled loop, and heavy AUTO #[inline(never)] BIN dedup (+64B SIMD bench buffer alignment)
- **Conformance Gate**: PASS (full 5-check)
- **Decision**: **Keep**
- **Notes**: All 12 AVX2 auto scenes improved sharply: urban_macro_all_auto dec 13376->5785ns (-56.7%, 0.91 Gbps) / enc 13860->4782ns (-65.5%, 1.10 Gbps), urban_macro_s1ap_auto -58.0%/-68.3%, urban_macro_x2ap_auto -61.8%/-69.2%, urban_macro_lte_rrc_auto -12.7%/-10.4% (1.73/1.93 Gbps), endc_anchor_lte_rrc_auto 1.86/2.07 Gbps, endc_anchor_all_auto 1.13/1.34 Gbps; SWAR auto gains match (-8.7%..-70.0%). Table/Auto ratios jumped to 2.50x-2.70x dec / 3.02x-3.42x enc on mixed/S1AP/X2AP and 1.64x-1.71x on Uu LTE RRC. Pure APER (--outer-only): x2ap_sn_status_transfer -38.3%/-55.6% (3.10 Gbps), s1ap_init_ctx_setup_resp -23%/-36% (2.83 Gbps). Deterministic callgrind Ir on s1ap_init_ctx_setup_apple_flagship: dec -63.7% (2.76x), enc -69.8% (3.31x); lte_meas_rpt_a3 dec -54.1% / enc -57.8%. All 3 *_table.rs files are 100% byte-identical (+0.0% BIN); same-moment A/B confirms urban_macro_all_table delta is 0.0%/-0.3%. Linked auto BIN: lte_rrc_auto 744->1060 KB (+42.4%), s1ap_auto 60->127 KB (+111.2%), x2ap_auto 74->215 KB (+189.8%), explicitly approved by owner. Also fixed 64B stack buffer alignment in bench_simd_driver.rs (eliminating argv-dependent cache-line split on simd_batch_int_32x16b_off0: now rock-solid 5.7/5.9 ns, 89.4/86.5 Gbps). 5/5 conformance PASS.

Baseline: 8c64603 (2026-12-23T11:34:02Z)  vs  Candidate: 81ca3fd (2026-12-23T13:54:32Z)

### Benchmark Latency & Throughput Delta (`AVX2+BMI2`)
| Benchmark | AvgB | Base Dec (ns) | Cand Dec (ns) | Dec Δ | Base Enc (ns) | Cand Enc (ns) | Enc Δ | AVX2/SWAR | IQR% | PeakArena |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | :---: | ---: | ---: |
| `urban_macro_lte_rrc_table` | 85.1 | 634.5 | 646.7 | +1.9% | 582.9 | 587.1 | +0.7% | 1.01x / 1.02x | 3.0% | 38.9KB |
| `urban_macro_lte_rrc_auto` | 85.1 | 450.6 | 393.4 | -12.7% | 393.3 | 352.6 | -10.4% | 1.04x / 1.05x | 2.3% | 38.9KB |
| `urban_macro_s1ap_table` | 1368.4 | 30291.1 | 30394.7 | +0.3% | 29322.0 | 30295.0 | +3.3% | 1.04x / 1.04x | 6.6%* | 1312.6KB |
| `urban_macro_s1ap_auto` | 1368.4 | 27644.2 | 11612.9 | -58.0% | 29365.5 | 9299.2 | -68.3% | 1.05x / 1.08x | 2.4% | 1312.6KB |
| `urban_macro_x2ap_table` | 2471.0 | 51292.7 | 55293.9 | +7.8% | 48561.3 | 54106.5 | +11.4% | 1.05x / 1.03x | 2.7% | 1294.8KB |
| `urban_macro_x2ap_auto` | 2471.0 | 53608.1 | 20457.6 | -61.8% | 51359.4 | 15804.9 | -69.2% | 1.05x / 1.05x | 16.6%* | 1294.8KB |
| `urban_macro_all_table` | 658.0 | 13592.4 | 14582.0 | +7.3% | 14935.6 | 14822.5 | -0.8% | 1.01x / 1.05x | 6.0%* | 1312.6KB |
| `urban_macro_all_auto` | 658.0 | 13376.2 | 5785.3 | -56.7% | 13859.7 | 4781.6 | -65.5% | 1.02x / 1.04x | 5.0%* | 1312.6KB |
| `high_mobility_lte_rrc_table` | 73.3 | 707.0 | 754.0 | +6.6% | 652.8 | 693.9 | +6.3% | 1.04x / 1.03x | 18.2%* | 38.9KB |
| `high_mobility_lte_rrc_auto` | 73.3 | 510.5 | 454.1 | -11.0% | 474.1 | 405.5 | -14.5% | 1.03x / 1.03x | 1.5% | 38.9KB |
| `high_mobility_s1ap_table` | 1380.3 | 30585.3 | 30550.0 | -0.1% | 30341.4 | 31988.2 | +5.4% | 1.04x / 1.01x | 3.5% | 1312.6KB |
| `high_mobility_s1ap_auto` | 1380.3 | 30148.5 | 11963.6 | -60.3% | 30058.3 | 9331.6 | -69.0% | 1.01x / 1.08x | 17.4%* | 1312.6KB |
| `high_mobility_x2ap_table` | 2449.7 | 54547.1 | 54555.0 | +0.0% | 51513.5 | 53254.4 | +3.4% | 1.04x / 1.03x | 1.7% | 1294.8KB |
| `high_mobility_x2ap_auto` | 2449.7 | 53382.9 | 20437.3 | -61.7% | 49770.5 | 15047.0 | -69.8% | 1.02x / 1.07x | 20.2%* | 1294.8KB |
| `high_mobility_all_table` | 751.1 | 16663.9 | 17033.8 | +2.2% | 16784.3 | 17900.5 | +6.7% | 1.02x / 1.01x | 3.5% | 1312.6KB |
| `high_mobility_all_auto` | 751.1 | 16357.3 | 6557.6 | -59.9% | 15928.1 | 5354.4 | -66.4% | 1.03x / 1.08x | 19.1%* | 1312.6KB |
| `endc_anchor_lte_rrc_table` | 94.2 | 662.5 | 664.4 | +0.3% | 613.9 | 615.4 | +0.2% | 1.04x / 1.03x | 1.8% | 38.9KB |
| `endc_anchor_lte_rrc_auto` | 94.2 | 436.3 | 404.9 | -7.2% | 429.2 | 363.6 | -15.3% | 1.04x / 1.05x | 2.8% | 38.9KB |
| `endc_anchor_s1ap_table` | 1691.9 | 28571.4 | 31377.3 | +9.8% | 30625.8 | 32241.9 | +5.3% | 1.05x / 1.03x | 2.6% | 1329.2KB |
| `endc_anchor_s1ap_auto` | 1691.9 | 29349.0 | 11915.8 | -59.4% | 30932.7 | 9761.2 | -68.4% | 1.04x / 1.09x | 10.1%* | 1329.2KB |
| `endc_anchor_x2ap_table` | 2148 | 29999.4 | 30916.2 | +3.1% | 29694.9 | 30211.8 | +1.7% | 1.03x / 1.03x | 3.4% | 1307.8KB |
| `endc_anchor_x2ap_auto` | 2148 | 29738.0 | 11397.9 | -61.7% | 29400.0 | 8975.6 | -69.5% | 1.04x / 1.04x | 19.4%* | 1307.8KB |
| `endc_anchor_all_table` | 798.2 | 13104.0 | 14094.8 | +7.6% | 14434.2 | 14354.8 | -0.6% | 1.04x / 1.05x | 15.3%* | 1329.2KB |
| `endc_anchor_all_auto` | 798.2 | 12738.5 | 5647.8 | -55.7% | 14174.2 | 4758.1 | -66.4% | 1.01x / 1.06x | 5.7%* | 1329.2KB |
| `simd_batch_int_32x8b_off0` | 32 | 5.0 | 5.1 | +1.9% | 5.3 | 5.3 | -0.2% | 1.24x / 1.06x | 3.9% | — |
| `simd_batch_int_32x8b_off5` | 33 | 10.0 | 10.3 | +3.6% | 14.3 | 14.4 | +0.9% | 1.25x / 1.07x | 2.8% | — |
| `simd_batch_int_32x10b_off0` | 40 | 8.0 | 7.8 | -3.6% | 6.6 | 6.9 | +4.8% | 3.62x / 2.66x | 3.4% | — |
| `simd_batch_int_32x10b_off5` | 41 | 23.8 | 24.7 | +4.0% | 17.2 | 18.4 | +7.0% | 1.50x / 1.60x | 1.4% | — |
| `simd_batch_int_32x12b_off0` | 48 | 6.5 | 6.6 | +2.1% | 7.0 | 6.9 | -1.4% | 3.02x / 2.72x | 1.3% | — |
| `simd_batch_int_32x12b_off5` | 49 | 16.5 | 17.4 | +5.5% | 17.6 | 18.4 | +4.4% | 1.72x / 1.79x | 2.9% | — |
| `simd_batch_int_32x16b_off0` | 64 | 5.7 | 5.7 | -0.4% | 5.9 | 5.9 | +0.1% | 3.21x / 2.12x | 4.3% | — |
| `simd_ioc_u16_32keys` | 64 | 1.8 | 1.9 | +4.5% | - | - | - | 3.79x | 2.7% | — |
| `simd_bit_copy_64b_unaligned` | 64 | 22.0 | 22.0 | +0.2% | - | - | - | 1.24x | 1.9% | — |
| `simd_char_str_printable_64b` | 64 | 3.0 | 2.9 | -4.2% | - | - | - | 13.33x | 0.5% | — |
| `simd_preamble_64b` | 64 | 4.4 | 4.5 | +2.6% | 166.5 | 172.7 | +3.7% | 1.48x / 1.07x | 3.7% | — |

### Benchmark Latency & Throughput Delta (`SWAR`)
| Benchmark | AvgB | Base Dec (ns) | Cand Dec (ns) | Dec Δ | Base Enc (ns) | Cand Enc (ns) | Enc Δ | IQR% | PeakArena |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `urban_macro_lte_rrc_table` | 85.1 | 644.1 | 655.5 | +1.8% | 598.1 | 599.0 | +0.2% | 1.9% | 38.9KB |
| `urban_macro_lte_rrc_auto` | 85.1 | 455.9 | 407.3 | -10.7% | 421.9 | 368.8 | -12.6% | 17.1%* | 38.9KB |
| `urban_macro_s1ap_table` | 1368.4 | 31548.4 | 31654.3 | +0.3% | 31116.7 | 31585.3 | +1.5% | 3.6% | 1312.6KB |
| `urban_macro_s1ap_auto` | 1368.4 | 29927.0 | 12146.1 | -59.4% | 30082.5 | 10083.6 | -66.5% | 3.7% | 1312.6KB |
| `urban_macro_x2ap_table` | 2471.0 | 56093.0 | 57812.5 | +3.1% | 55348.1 | 55581.3 | +0.4% | 4.0% | 1294.8KB |
| `urban_macro_x2ap_auto` | 2471.0 | 55804.7 | 21438.5 | -61.6% | 52740.2 | 16669.9 | -68.4% | 6.2%* | 1294.8KB |
| `urban_macro_all_table` | 658.0 | 14703.9 | 14757.5 | +0.4% | 14730.6 | 15505.3 | +5.3% | 10.2%* | 1312.6KB |
| `urban_macro_all_auto` | 658.0 | 15208.7 | 5881.0 | -61.3% | 15037.2 | 4977.5 | -66.9% | 7.7%* | 1312.6KB |
| `high_mobility_lte_rrc_table` | 73.3 | 737.6 | 786.3 | +6.6% | 706.8 | 711.9 | +0.7% | 19.9%* | 38.9KB |
| `high_mobility_lte_rrc_auto` | 73.3 | 519.7 | 467.9 | -10.0% | 485.1 | 416.5 | -14.2% | 9.9%* | 38.9KB |
| `high_mobility_s1ap_table` | 1380.3 | 31796.2 | 31761.9 | -0.1% | 32746.8 | 32373.5 | -1.1% | 17.3%* | 1312.6KB |
| `high_mobility_s1ap_auto` | 1380.3 | 31447.7 | 12110.7 | -61.5% | 30767.1 | 10100.9 | -67.2% | 7.7%* | 1312.6KB |
| `high_mobility_x2ap_table` | 2449.7 | 56101.8 | 56559.8 | +0.8% | 54904.2 | 54952.7 | +0.1% | 15.3%* | 1294.8KB |
| `high_mobility_x2ap_auto` | 2449.7 | 55524.0 | 20837.0 | -62.5% | 53441.1 | 16033.3 | -70.0% | 17.7%* | 1294.8KB |
| `high_mobility_all_table` | 751.1 | 17437.0 | 17291.7 | -0.8% | 17521.8 | 18128.5 | +3.5% | 19.2%* | 1312.6KB |
| `high_mobility_all_auto` | 751.1 | 16202.7 | 6723.6 | -58.5% | 15810.0 | 5793.8 | -63.4% | 12.4%* | 1312.6KB |
| `endc_anchor_lte_rrc_table` | 94.2 | 677.2 | 692.4 | +2.2% | 625.0 | 631.3 | +1.0% | 1.3% | 38.9KB |
| `endc_anchor_lte_rrc_auto` | 94.2 | 462.6 | 422.3 | -8.7% | 426.3 | 380.8 | -10.7% | 18.3%* | 38.9KB |
| `endc_anchor_s1ap_table` | 1691.9 | 31557.0 | 32917.4 | +4.3% | 31846.4 | 33171.6 | +4.2% | 3.3% | 1329.2KB |
| `endc_anchor_s1ap_auto` | 1691.9 | 30704.5 | 12369.6 | -59.7% | 30239.6 | 10617.6 | -64.9% | 15.2%* | 1329.2KB |
| `endc_anchor_x2ap_table` | 2148 | 30308.9 | 31983.6 | +5.5% | 30004.4 | 31093.4 | +3.6% | 3.4% | 1307.8KB |
| `endc_anchor_x2ap_auto` | 2148 | 30332.5 | 11902.6 | -60.8% | 28255.9 | 9327.0 | -67.0% | 4.7% | 1307.8KB |
| `endc_anchor_all_table` | 798.2 | 13873.8 | 14701.8 | +6.0% | 14510.2 | 15087.3 | +4.0% | 20.2%* | 1329.2KB |
| `endc_anchor_all_auto` | 798.2 | 13754.3 | 5719.0 | -58.4% | 14637.5 | 5051.0 | -65.5% | 23.1%* | 1329.2KB |
| `simd_batch_int_32x8b_off0` | 32 | 6.4 | 6.4 | +0.6% | 5.8 | 5.6 | -2.8% | 3.2% | — |
| `simd_batch_int_32x8b_off5` | 33 | 12.9 | 12.9 | +0.1% | 15.3 | 15.4 | +0.4% | 10.5%* | — |
| `simd_batch_int_32x10b_off0` | 40 | 28.2 | 28.1 | -0.4% | 17.7 | 18.3 | +3.4% | 0.7% | — |
| `simd_batch_int_32x10b_off5` | 41 | 36.8 | 37.0 | +0.6% | 29.3 | 29.4 | +0.4% | 1.5% | — |
| `simd_batch_int_32x12b_off0` | 48 | 20.1 | 19.9 | -0.8% | 18.7 | 18.8 | +0.3% | 0.9% | — |
| `simd_batch_int_32x12b_off5` | 49 | 29.6 | 29.9 | +0.8% | 32.5 | 32.9 | +1.2% | 2.8% | — |
| `simd_batch_int_32x16b_off0` | 64 | 17.6 | 18.4 | +4.6% | 11.9 | 12.6 | +5.4% | 1.8% | — |
| `simd_ioc_u16_32keys` | 64 | 6.9 | 7.2 | +5.1% | - | - | - | 1.1% | — |
| `simd_bit_copy_64b_unaligned` | 64 | 27.3 | 27.4 | +0.3% | - | - | - | 1.6% | — |
| `simd_char_str_printable_64b` | 64 | 42.0 | 38.9 | -7.4% | - | - | - | 1.3% | — |
| `simd_preamble_64b` | 64 | 6.7 | 6.7 | +0.6% | 184.9 | 185.0 | +0.1% | 3.0% | — |

### Linked Symbol Footprint Delta (`bench_{table,auto}_avx2`, `nm --print-size`)
| Module | Base `.T` | Cand `.T` | Delta `.T` | Base Total | Cand Total | Delta Total |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: |
| `lte_rrc_table` | 29,122 | 29,122 | +0.0% | 228,070 | 228,070 | +0.0% |
| `lte_rrc_auto` | 601,866 | 938,581 | +55.9% | 744,054 | 1,059,549 | +42.4% |
| `s1ap_table` | 14,061 | 14,061 | +0.0% | 53,029 | 53,029 | +0.0% |
| `s1ap_auto` | 21,888 | 94,107 | +329.9% | 60,028 | 126,787 | +111.2% |
| `x2ap_table` | 9,705 | 9,705 | +0.0% | 68,084 | 68,084 | +0.0% |
| `x2ap_auto` | 16,780 | 168,698 | +905.4% | 74,151 | 214,913 | +189.8% |

### Deep x86_64 Function Frame Profile Delta (`bench_{table,auto}_avx2`)
| Function | Size (B) | Frame (B) | Pushes | Calls | Branches | AVX2/BMI2 |
| :--- | :--- | :--- | :--- | :--- | :--- | :--- |
| `aper::decode_struct_into_trusted` | `3964->3964` | `184->184` | `10->10` | `25->25` | `168->168` | `63->63` |
| `aper::encode_struct_from_trusted` | `3847->3847` | `120->120` | `6->6` | `17->17` | `155->155` | `73->73` |
| `aper::decode_flat_ie_container_into_trusted` | `3087->3087` | `520->520` | `6->6` | `16->16` | `115->115` | `21->21` |
| `aper::encode_flat_ie_container_from_trusted` | `2597->2597` | `200->200` | `7->7` | `13->13` | `89->89` | `18->18` |
| `uper::decode_struct_into_trusted` | `1768->1768` | `184->184` | `6->6` | `15->15` | `76->76` | `10->10` |
| `uper::encode_struct_from_trusted` | `2166->2166` | `56->56` | `7->7` | `7->7` | `93->93` | `22->22` |
| `uper::decode_field_trusted` | `1592->1592` | `104->104` | `6->6` | `14->14` | `64->64` | `5->5` |
| `uper::encode_field_trusted` | `1487->1487` | `24->24` | `6->6` | `7->7` | `71->71` | `11->11` |
| `uper::decode_fast_primitive` | `3661->3661` | `40->40` | `4->4` | `19->19` | `185->185` | `30->30` |
| `uper::encode_fast_primitive` | `1759->1759` | `0->0` | `1->1` | `0->0` | `84->84` | `27->27` |
| `s1ap_table::S1apPdu::decode_pdu` | `24->24` | `0->0` | `0->0` | `0->0` | `1->1` | `0->0` |
| `s1ap_table::S1apPdu::encode_pdu` | `374->374` | `48->48` | `1->1` | `3->3` | `12->12` | `0->0` |
| `s1ap_auto::S1apPdu::decode_pdu` | `24->24` | `0->0` | `0->0` | `0->0` | `1->1` | `0->0` |
| `s1ap_auto::S1apPdu::encode_pdu` | `374->374` | `48->48` | `1->1` | `3->3` | `12->12` | `0->0` |
| `x2ap_table::X2apPdu::decode_pdu` | `24->24` | `0->0` | `0->0` | `0->0` | `1->1` | `0->0` |
| `x2ap_table::X2apPdu::encode_pdu` | `374->374` | `48->48` | `1->1` | `3->3` | `12->12` | `0->0` |
| `x2ap_auto::X2apPdu::decode_pdu` | `24->24` | `0->0` | `0->0` | `0->0` | `1->1` | `0->0` |
| `x2ap_auto::X2apPdu::encode_pdu` | `374->374` | `48->48` | `1->1` | `3->3` | `12->12` | `0->0` |
| `lte_rrc_table::UlDcchMessage::decode_pdu` | `24->24` | `0->0` | `0->0` | `0->0` | `1->1` | `0->0` |
| `lte_rrc_table::UlDcchMessage::encode_pdu` | `429->429` | `56->56` | `4->4` | `4->4` | `19->19` | `1->1` |
| `lte_rrc_auto::UlDcchMessage::decode_pdu` | `24->24` | `0->0` | `0->0` | `0->0` | `1->1` | `0->0` |
| `lte_rrc_auto::UlDcchMessage::encode_pdu` | `429->429` | `56->56` | `4->4` | `4->4` | `19->19` | `1->1` |
| `lte_rrc_table::DlDcchMessage::decode_pdu` | `24->24` | `0->0` | `0->0` | `0->0` | `1->1` | `0->0` |
| `lte_rrc_table::DlDcchMessage::encode_pdu` | `33->33` | `0->0` | `0->0` | `0->0` | `1->1` | `0->0` |
| `lte_rrc_auto::DlDcchMessage::decode_pdu` | `24->24` | `0->0` | `0->0` | `0->0` | `1->1` | `0->0` |
| `lte_rrc_auto::DlDcchMessage::encode_pdu` | `33->33` | `0->0` | `0->0` | `0->0` | `1->1` | `0->0` |
| `lte_rrc_table::UeEutraCapability::decode_pdu` | `24->24` | `0->0` | `0->0` | `0->0` | `1->1` | `0->0` |
| `lte_rrc_table::UeEutraCapability::encode_pdu` | `429->429` | `56->56` | `4->4` | `4->4` | `19->19` | `1->1` |
| `lte_rrc_auto::UeEutraCapability::decode_pdu` | `24->24` | `0->0` | `0->0` | `0->0` | `1->1` | `0->0` |
| `lte_rrc_auto::UeEutraCapability::encode_pdu` | `429->429` | `56->56` | `4->4` | `4->4` | `19->19` | `1->1` |
| `lte_rrc_table::HandoverPreparationInformation::decode_pdu` | `24->24` | `0->0` | `0->0` | `0->0` | `1->1` | `0->0` |
| `lte_rrc_table::HandoverPreparationInformation::encode_pdu` | `429->429` | `56->56` | `4->4` | `4->4` | `19->19` | `1->1` |
| `lte_rrc_auto::HandoverPreparationInformation::decode_pdu` | `24->24` | `0->0` | `0->0` | `0->0` | `1->1` | `0->0` |
| `lte_rrc_auto::HandoverPreparationInformation::encode_pdu` | `429->429` | `56->56` | `4->4` | `4->4` | `19->19` | `1->1` |

### `libvasn_simd.rlib` Multi-ISA Instruction Audit Delta
| ISA Target | Base Insns | Cand Insns | Delta |
| :--- | ---: | ---: | ---: |
| x86_64 AVX2+BMI2 | 1,944 | 1,944 | +0 (+0.0%) |
| aarch64 NEON | 1,068 | 1,068 | +0 (+0.0%) |
| aarch64 SVE (+sve) | 666 | 666 | +0 (+0.0%) |
| x86_64 AVX-512 (+avx512*) | 1,140 | 1,140 | +0 (+0.0%) |

#### Entry v2-#3 — 2026-12-23 — Bitstream <=8B/<=64b Fast Path, Tail-Call read_bits_slow, Zero-Memset Arena, Enum Fast/Slow Split & P4 8->12 (M7-C + M8-tune) (`bfddaa2`)

- **Target**: urban_macro_all_auto (APER + UPER, Table + Auto)
- **Hypothesis**: Candidate 1 (runtime): add <=8B/<=64b register-accumulator fast paths for unaligned bit/octet slices, eliminate double-outlining in BitReader::read_bits_slow/read_bit_slow via inline 8B refill + sibling tail-calls, add BumpArena::alloc_uninit_bytes + 6-ISA uninit-safe copy_unaligned_bytes_uninit to remove redundant memset(0), and split UPER/APER enumerated ext==1 cold paths + one-shot read_ext_zero_then_bits; Candidate 2 (compiler): raise P4 CostModel::max_auto_seq_of_elem_fields 8->12 to cover remaining hot SeqOf structs (BandCombinationParametersR13, MeasResultWlanR13, LogMeasInfoR10, DrbToAddMod)
- **Conformance Gate**: PASS (full 5-check)
- **Decision**: **Keep**
- **Notes**: Automatic KEEP (0 regressions across all 134 AVX2+SWAR+SIMD series, 5/5 conformance PASS). AVX2 auto improvements across all 12 scenes: urban_macro_all_auto dec 5785.3->4662.1ns (-19.4%, 1.13 Gbps, T/A=3.00x) / enc 4781.6->3784.8ns (-20.8%, 1.39 Gbps, T/A=3.81x); urban_macro_lte_rrc_auto -8.3%/-7.3% (1.89/2.08 Gbps); urban_macro_s1ap_auto -18.6%/-23.0% (1.16/1.53 Gbps); urban_macro_x2ap_auto -17.8%/-25.7% (1.18/1.68 Gbps); endc_anchor_lte_rrc_auto -9.1%/-9.5% (2.05/2.29 Gbps); endc_anchor_all_auto -19.9%/-22.5% (1.41/1.73 Gbps). Pure Table also improved across all scenes (-2.5%..-6.4% dec, -1.5%..-5.2% enc). Isolated callgrind Ir attribution on s1ap_init_ctx_setup_apple_flagship: Candidate 1 alone cut -17.02% dec / -12.70% enc (59.61M->49.46M / 47.17M->41.18M), and Candidate 1+2 combined cut -25.18% dec / -23.84% enc (44.59M / 35.92M, zero table-engine symbols left in Top 6); lte_reconfig_init_drb Ir -13.33% dec / -10.62% enc (13.27M->11.50M / 11.60M->10.36M). ASM verified: read_bits_slow shrunk to 225B with 1 push %rbx (Ir -47.5%), CaBandwidthClassR10 decode/encode 100% inlined, uper::decode_fast_primitive 3661->3009B (frame 40->16B), uper::encode_fast_primitive 1759->1208B (0 pushes, zero-frame leaf). Linked auto BIN: lte_rrc_auto +55.6 KB (+5.2%), s1ap_auto +4.9 KB (+3.8%), x2ap_auto +10.1 KB (+4.7%). 4-ISA SIMD insns: AVX2+BMI2=2007 (+63), NEON=1078 (+10), SVE=676 (+10), AVX-512=1179 (+39).

Baseline: 81ca3fd (2026-12-23T13:54:32Z)  vs  Candidate: bfddaa2 (2026-12-23T15:32:35Z)

### Benchmark Latency & Throughput Delta (`AVX2+BMI2`)
| Benchmark | AvgB | Base Dec (ns) | Cand Dec (ns) | Dec Δ | Base Enc (ns) | Cand Enc (ns) | Enc Δ | AVX2/SWAR | IQR% | PeakArena |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | :---: | ---: | ---: |
| `urban_macro_lte_rrc_table` | 85.1 | 646.7 | 612.3 | -5.3% | 587.1 | 571.5 | -2.7% | 1.06x / 1.03x | 22.3%* | 38.9KB |
| `urban_macro_lte_rrc_auto` | 85.1 | 393.4 | 360.7 | -8.3% | 352.6 | 326.8 | -7.3% | 1.02x / 1.04x | 2.2% | 38.9KB |
| `urban_macro_s1ap_table` | 1368.4 | 30394.7 | 28448.7 | -6.4% | 30295.0 | 29831.2 | -1.5% | 1.08x / 1.05x | 21.9%* | 1312.6KB |
| `urban_macro_s1ap_auto` | 1368.4 | 11612.9 | 9452.6 | -18.6% | 9299.2 | 7162.4 | -23.0% | 0.90x / 0.99x | 7.4%* | 1312.6KB |
| `urban_macro_x2ap_table` | 2471.0 | 55293.9 | 52809.9 | -4.5% | 54106.5 | 51976.9 | -3.9% | 1.03x / 0.95x | 7.2%* | 1294.8KB |
| `urban_macro_x2ap_auto` | 2471.0 | 20457.6 | 16819.5 | -17.8% | 15804.9 | 11745.7 | -25.7% | 1.03x / 1.11x | 19.9%* | 1294.8KB |
| `urban_macro_all_table` | 658.0 | 14582.0 | 13993.2 | -4.0% | 14822.5 | 14424.6 | -2.7% | 1.05x / 0.91x | 6.2%* | 1312.6KB |
| `urban_macro_all_auto` | 658.0 | 5785.3 | 4662.1 | -19.4% | 4781.6 | 3784.8 | -20.8% | 1.06x / 1.10x | 14.0%* | 1312.6KB |
| `high_mobility_lte_rrc_table` | 73.3 | 754.0 | 735.5 | -2.5% | 693.9 | 681.3 | -1.8% | 1.04x / 1.02x | 22.5%* | 38.9KB |
| `high_mobility_lte_rrc_auto` | 73.3 | 454.1 | 411.6 | -9.4% | 405.5 | 367.9 | -9.3% | 1.03x / 1.05x | 7.1%* | 38.9KB |
| `high_mobility_s1ap_table` | 1380.3 | 30550.0 | 29580.0 | -3.2% | 31988.2 | 30707.8 | -4.0% | 0.90x / 0.89x | 3.6% | 1312.6KB |
| `high_mobility_s1ap_auto` | 1380.3 | 11963.6 | 9740.2 | -18.6% | 9331.6 | 7703.3 | -17.5% | 1.03x / 1.11x | 11.6%* | 1312.6KB |
| `high_mobility_x2ap_table` | 2449.7 | 54555.0 | 42869.0 | -21.4% | 53254.4 | 41644.2 | -21.8% | 1.27x / 1.30x | 12.5%* | 1294.8KB |
| `high_mobility_x2ap_auto` | 2449.7 | 20437.3 | 16921.6 | -17.2% | 15047.0 | 11683.9 | -22.4% | 1.02x / 1.08x | 4.9% | 1294.8KB |
| `high_mobility_all_table` | 751.1 | 17033.8 | 16232.2 | -4.7% | 17900.5 | 16974.9 | -5.2% | 0.86x / 0.88x | 3.1% | 1312.6KB |
| `high_mobility_all_auto` | 751.1 | 6557.6 | 5528.3 | -15.7% | 5354.4 | 4663.0 | -12.9% | 1.02x / 1.09x | 5.4%* | 1312.6KB |
| `endc_anchor_lte_rrc_table` | 94.2 | 664.4 | 642.1 | -3.4% | 615.4 | 601.0 | -2.3% | 1.05x / 1.03x | 3.5% | 38.9KB |
| `endc_anchor_lte_rrc_auto` | 94.2 | 404.9 | 367.8 | -9.1% | 363.6 | 329.0 | -9.5% | 1.05x / 1.08x | 7.0%* | 38.9KB |
| `endc_anchor_s1ap_table` | 1691.9 | 31377.3 | 30005.4 | -4.4% | 32241.9 | 31144.5 | -3.4% | 1.06x / 1.04x | 1.5% | 1329.2KB |
| `endc_anchor_s1ap_auto` | 1691.9 | 11915.8 | 9541.3 | -19.9% | 9761.2 | 7031.4 | -28.0% | 1.07x / 1.16x | 5.0% | 1329.2KB |
| `endc_anchor_x2ap_table` | 2148 | 30916.2 | 29364.7 | -5.0% | 30211.8 | 29364.6 | -2.8% | 1.04x / 1.03x | 2.0% | 1307.8KB |
| `endc_anchor_x2ap_auto` | 2148 | 11397.9 | 9402.3 | -17.5% | 8975.6 | 6655.9 | -25.8% | 1.05x / 1.06x | 4.5% | 1307.8KB |
| `endc_anchor_all_table` | 798.2 | 14094.8 | 13619.0 | -3.4% | 14354.8 | 14577.4 | +1.6% | 1.04x / 1.03x | 3.0% | 1329.2KB |
| `endc_anchor_all_auto` | 798.2 | 5647.8 | 4524.8 | -19.9% | 4758.1 | 3685.2 | -22.5% | 1.05x / 1.08x | 7.7%* | 1329.2KB |
| `simd_batch_int_32x8b_off0` | 32 | 5.1 | 5.1 | -1.4% | 5.3 | 5.3 | -0.4% | 1.22x / 1.01x | 1.4% | — |
| `simd_batch_int_32x8b_off5` | 33 | 10.3 | 10.3 | -0.3% | 14.4 | 14.4 | -0.0% | 1.22x / 1.06x | 0.5% | — |
| `simd_batch_int_32x10b_off0` | 40 | 7.8 | 7.9 | +2.3% | 6.9 | 6.9 | +0.3% | 3.33x / 2.58x | 0.5% | — |
| `simd_batch_int_32x10b_off5` | 41 | 24.7 | 24.5 | -0.8% | 18.4 | 18.3 | -0.6% | 1.50x / 1.62x | 0.6% | — |
| `simd_batch_int_32x12b_off0` | 48 | 6.6 | 6.6 | -0.5% | 6.9 | 7.0 | +1.2% | 3.02x / 2.69x | 0.7% | — |
| `simd_batch_int_32x12b_off5` | 49 | 17.4 | 17.3 | -0.3% | 18.4 | 18.4 | -0.3% | 1.72x / 1.78x | 0.8% | — |
| `simd_batch_int_32x16b_off0` | 64 | 5.7 | 5.6 | -1.6% | 5.9 | 5.9 | -0.1% | 3.26x / 2.10x | 0.9% | — |
| `simd_ioc_u16_32keys` | 64 | 1.9 | 1.9 | -0.8% | - | - | - | 3.79x | 2.0% | — |
| `simd_bit_copy_64b_unaligned` | 64 | 22.0 | 21.5 | -2.3% | - | - | - | 1.25x | 0.7% | — |
| `simd_char_str_printable_64b` | 64 | 2.9 | 2.9 | +0.4% | - | - | - | 13.31x | 1.0% | — |
| `simd_preamble_64b` | 64 | 4.5 | 4.5 | -0.3% | 172.7 | 172.4 | -0.2% | 1.48x / 1.06x | 4.7% | — |

### Benchmark Latency & Throughput Delta (`SWAR`)
| Benchmark | AvgB | Base Dec (ns) | Cand Dec (ns) | Dec Δ | Base Enc (ns) | Cand Enc (ns) | Enc Δ | IQR% | PeakArena |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `urban_macro_lte_rrc_table` | 85.1 | 655.5 | 649.5 | -0.9% | 599.0 | 589.3 | -1.6% | 3.6% | 38.9KB |
| `urban_macro_lte_rrc_auto` | 85.1 | 407.3 | 369.4 | -9.3% | 368.8 | 339.0 | -8.1% | 22.1%* | 38.9KB |
| `urban_macro_s1ap_table` | 1368.4 | 31654.3 | 30632.8 | -3.2% | 31585.3 | 31305.0 | -0.9% | 2.0% | 1312.6KB |
| `urban_macro_s1ap_auto` | 1368.4 | 12146.1 | 8505.7 | -30.0% | 10083.6 | 7109.2 | -29.5% | 23.7%* | 1312.6KB |
| `urban_macro_x2ap_table` | 2471.0 | 57812.5 | 54525.6 | -5.7% | 55581.3 | 49260.6 | -11.4% | 19.7%* | 1294.8KB |
| `urban_macro_x2ap_auto` | 2471.0 | 21438.5 | 17297.8 | -19.3% | 16669.9 | 13019.5 | -21.9% | 23.2%* | 1294.8KB |
| `urban_macro_all_table` | 658.0 | 14757.5 | 14742.7 | -0.1% | 15505.3 | 13129.6 | -15.3% | 22.0%* | 1312.6KB |
| `urban_macro_all_auto` | 658.0 | 5881.0 | 4925.4 | -16.2% | 4977.5 | 4156.5 | -16.5% | 24.6%* | 1312.6KB |
| `high_mobility_lte_rrc_table` | 73.3 | 786.3 | 763.7 | -2.9% | 711.9 | 693.5 | -2.6% | 22.6%* | 38.9KB |
| `high_mobility_lte_rrc_auto` | 73.3 | 467.9 | 421.9 | -9.8% | 416.5 | 387.5 | -7.0% | 21.8%* | 38.9KB |
| `high_mobility_s1ap_table` | 1380.3 | 31761.9 | 26580.8 | -16.3% | 32373.5 | 27462.5 | -15.2% | 21.1%* | 1312.6KB |
| `high_mobility_s1ap_auto` | 1380.3 | 12110.7 | 10004.7 | -17.4% | 10100.9 | 8548.1 | -15.4% | 22.5%* | 1312.6KB |
| `high_mobility_x2ap_table` | 2449.7 | 56559.8 | 54463.9 | -3.7% | 54952.7 | 53985.7 | -1.8% | 21.8%* | 1294.8KB |
| `high_mobility_x2ap_auto` | 2449.7 | 20837.0 | 17215.2 | -17.4% | 16033.3 | 12621.7 | -21.3% | 25.1%* | 1294.8KB |
| `high_mobility_all_table` | 751.1 | 17291.7 | 13991.6 | -19.1% | 18128.5 | 14876.7 | -17.9% | 19.9%* | 1312.6KB |
| `high_mobility_all_auto` | 751.1 | 6723.6 | 5657.1 | -15.9% | 5793.8 | 5092.3 | -12.1% | 19.2%* | 1312.6KB |
| `endc_anchor_lte_rrc_table` | 94.2 | 692.4 | 672.1 | -2.9% | 631.3 | 619.1 | -1.9% | 0.7% | 38.9KB |
| `endc_anchor_lte_rrc_auto` | 94.2 | 422.3 | 385.4 | -8.7% | 380.8 | 354.1 | -7.0% | 6.8%* | 38.9KB |
| `endc_anchor_s1ap_table` | 1691.9 | 32917.4 | 31664.2 | -3.8% | 33171.6 | 32527.8 | -1.9% | 0.8% | 1329.2KB |
| `endc_anchor_s1ap_auto` | 1691.9 | 12369.6 | 10249.4 | -17.1% | 10617.6 | 8157.6 | -23.2% | 4.4% | 1329.2KB |
| `endc_anchor_x2ap_table` | 2148 | 31983.6 | 30668.7 | -4.1% | 31093.4 | 30368.9 | -2.3% | 8.5%* | 1307.8KB |
| `endc_anchor_x2ap_auto` | 2148 | 11902.6 | 9827.4 | -17.4% | 9327.0 | 7027.7 | -24.7% | 6.1%* | 1307.8KB |
| `endc_anchor_all_table` | 798.2 | 14701.8 | 14198.0 | -3.4% | 15087.3 | 14946.1 | -0.9% | 2.2% | 1329.2KB |
| `endc_anchor_all_auto` | 798.2 | 5719.0 | 4770.7 | -16.6% | 5051.0 | 3974.1 | -21.3% | 7.3%* | 1329.2KB |
| `simd_batch_int_32x8b_off0` | 32 | 6.4 | 6.2 | -3.5% | 5.6 | 5.4 | -4.7% | 3.9% | — |
| `simd_batch_int_32x8b_off5` | 33 | 12.9 | 12.6 | -2.4% | 15.4 | 15.2 | -1.2% | 3.2% | — |
| `simd_batch_int_32x10b_off0` | 40 | 28.1 | 26.5 | -5.7% | 18.3 | 17.8 | -2.6% | 5.3%* | — |
| `simd_batch_int_32x10b_off5` | 41 | 37.0 | 36.8 | -0.7% | 29.4 | 29.7 | +1.0% | 1.6% | — |
| `simd_batch_int_32x12b_off0` | 48 | 19.9 | 19.8 | -0.6% | 18.8 | 18.8 | +0.0% | 0.5% | — |
| `simd_batch_int_32x12b_off5` | 49 | 29.9 | 29.7 | -0.5% | 32.9 | 32.7 | -0.6% | 1.2% | — |
| `simd_batch_int_32x16b_off0` | 64 | 18.4 | 18.4 | -0.1% | 12.6 | 12.4 | -1.2% | 0.3% | — |
| `simd_ioc_u16_32keys` | 64 | 7.2 | 7.2 | -0.6% | - | - | - | 0.5% | — |
| `simd_bit_copy_64b_unaligned` | 64 | 27.4 | 26.8 | -2.0% | - | - | - | 0.3% | — |
| `simd_char_str_printable_64b` | 64 | 38.9 | 39.0 | +0.2% | - | - | - | 0.7% | — |
| `simd_preamble_64b` | 64 | 6.7 | 6.7 | -0.2% | 185.0 | 183.4 | -0.8% | 0.5% | — |

### Linked Symbol Footprint Delta (`bench_{table,auto}_avx2`, `nm --print-size`)
| Module | Base `.T` | Cand `.T` | Delta `.T` | Base Total | Cand Total | Delta Total |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: |
| `lte_rrc_table` | 29,122 | 32,429 | +11.4% | 228,070 | 231,377 | +1.4% |
| `lte_rrc_auto` | 938,581 | 997,021 | +6.2% | 1,059,549 | 1,115,153 | +5.2% |
| `s1ap_table` | 14,061 | 17,661 | +25.6% | 53,029 | 56,629 | +6.8% |
| `s1ap_auto` | 94,107 | 98,985 | +5.2% | 126,787 | 131,665 | +3.8% |
| `x2ap_table` | 9,705 | 13,354 | +37.6% | 68,084 | 71,733 | +5.4% |
| `x2ap_auto` | 168,698 | 178,759 | +6.0% | 214,913 | 224,974 | +4.7% |

### Deep x86_64 Function Frame Profile Delta (`bench_{table,auto}_avx2`)
| Function | Size (B) | Frame (B) | Pushes | Calls | Branches | AVX2/BMI2 |
| :--- | :--- | :--- | :--- | :--- | :--- | :--- |
| `aper::decode_struct_into_trusted` | `3964->3964` | `184->184` | `10->10` | `25->25` | `168->167` | `63->63` |
| `aper::encode_struct_from_trusted` | `3847->3847` | `120->120` | `6->6` | `17->17` | `155->155` | `73->73` |
| `aper::decode_flat_ie_container_into_trusted` | `3087->3087` | `520->520` | `6->6` | `16->16` | `115->115` | `21->21` |
| `aper::encode_flat_ie_container_from_trusted` | `2597->2597` | `200->200` | `7->7` | `13->13` | `89->89` | `18->18` |
| `uper::decode_struct_into_trusted` | `1768->1768` | `184->184` | `6->6` | `15->15` | `76->75` | `10->10` |
| `uper::encode_struct_from_trusted` | `2166->2166` | `56->56` | `7->7` | `7->7` | `93->93` | `22->22` |
| `uper::decode_field_trusted` | `1592->1837` | `104->104` | `6->6` | `14->16` | `64->74` | `5->7` |
| `uper::encode_field_trusted` | `1487->1770` | `24->24` | `6->6` | `7->7` | `71->84` | `11->17` |
| `uper::decode_fast_primitive` | `3661->3009` | `40->16` | `4->3` | `19->16` | `185->157` | `30->28` |
| `uper::encode_fast_primitive` | `1759->1208` | `0->0` | `1->0` | `0->0` | `84->63` | `27->17` |
| `s1ap_table::S1apPdu::decode_pdu` | `24->24` | `0->0` | `0->0` | `0->0` | `1->1` | `0->0` |
| `s1ap_table::S1apPdu::encode_pdu` | `374->374` | `48->48` | `1->1` | `3->3` | `12->12` | `0->0` |
| `s1ap_auto::S1apPdu::decode_pdu` | `24->24` | `0->0` | `0->0` | `0->0` | `1->1` | `0->0` |
| `s1ap_auto::S1apPdu::encode_pdu` | `374->374` | `48->48` | `1->1` | `3->3` | `12->12` | `0->0` |
| `x2ap_table::X2apPdu::decode_pdu` | `24->24` | `0->0` | `0->0` | `0->0` | `1->1` | `0->0` |
| `x2ap_table::X2apPdu::encode_pdu` | `374->374` | `48->48` | `1->1` | `3->3` | `12->12` | `0->0` |
| `x2ap_auto::X2apPdu::decode_pdu` | `24->24` | `0->0` | `0->0` | `0->0` | `1->1` | `0->0` |
| `x2ap_auto::X2apPdu::encode_pdu` | `374->374` | `48->48` | `1->1` | `3->3` | `12->12` | `0->0` |
| `lte_rrc_table::UlDcchMessage::decode_pdu` | `24->24` | `0->0` | `0->0` | `0->0` | `1->1` | `0->0` |
| `lte_rrc_table::UlDcchMessage::encode_pdu` | `429->429` | `56->56` | `4->4` | `4->4` | `19->19` | `1->1` |
| `lte_rrc_auto::UlDcchMessage::decode_pdu` | `24->24` | `0->0` | `0->0` | `0->0` | `1->1` | `0->0` |
| `lte_rrc_auto::UlDcchMessage::encode_pdu` | `429->429` | `56->56` | `4->4` | `4->4` | `19->19` | `1->1` |
| `lte_rrc_table::DlDcchMessage::decode_pdu` | `24->24` | `0->0` | `0->0` | `0->0` | `1->1` | `0->0` |
| `lte_rrc_table::DlDcchMessage::encode_pdu` | `33->33` | `0->0` | `0->0` | `0->0` | `1->1` | `0->0` |
| `lte_rrc_auto::DlDcchMessage::decode_pdu` | `24->24` | `0->0` | `0->0` | `0->0` | `1->1` | `0->0` |
| `lte_rrc_auto::DlDcchMessage::encode_pdu` | `33->33` | `0->0` | `0->0` | `0->0` | `1->1` | `0->0` |
| `lte_rrc_table::UeEutraCapability::decode_pdu` | `24->24` | `0->0` | `0->0` | `0->0` | `1->1` | `0->0` |
| `lte_rrc_table::UeEutraCapability::encode_pdu` | `429->429` | `56->56` | `4->4` | `4->4` | `19->19` | `1->1` |
| `lte_rrc_auto::UeEutraCapability::decode_pdu` | `24->24` | `0->0` | `0->0` | `0->0` | `1->1` | `0->0` |
| `lte_rrc_auto::UeEutraCapability::encode_pdu` | `429->429` | `56->56` | `4->4` | `4->4` | `19->19` | `1->1` |
| `lte_rrc_table::HandoverPreparationInformation::decode_pdu` | `24->24` | `0->0` | `0->0` | `0->0` | `1->1` | `0->0` |
| `lte_rrc_table::HandoverPreparationInformation::encode_pdu` | `429->429` | `56->56` | `4->4` | `4->4` | `19->19` | `1->1` |
| `lte_rrc_auto::HandoverPreparationInformation::decode_pdu` | `24->24` | `0->0` | `0->0` | `0->0` | `1->1` | `0->0` |
| `lte_rrc_auto::HandoverPreparationInformation::encode_pdu` | `429->429` | `56->56` | `4->4` | `4->4` | `19->19` | `1->1` |

### `libvasn_simd.rlib` Multi-ISA Instruction Audit Delta
| ISA Target | Base Insns | Cand Insns | Delta |
| :--- | ---: | ---: | ---: |
| x86_64 AVX2+BMI2 | 1,944 | 2,007 | +63 (+3.2%) |
| aarch64 NEON | 1,068 | 1,078 | +10 (+0.9%) |
| aarch64 SVE (+sve) | 666 | 676 | +10 (+1.5%) |
| x86_64 AVX-512 (+avx512*) | 1,140 | 1,179 | +39 (+3.4%) |

#### Entry v2-#4 — 2026-12-23 — BitReader Loaded-Bits Invariant, Interior avail>=9 Refill, Branchless BumpArena & Inline BitWriter Cleanup (M7-D) (`ed69798`)

- **Target**: urban_macro_all_auto (APER + UPER, Table + Auto)
- **Hypothesis**: Eliminate redundant hot-path bits_read updates and total_bits checks in BitReader via loaded_bits invariant maintained in refill + interior avail>=9 fast path in read_bits_slow/read_bit_slow; replace BumpArena::alloc_raw multi-branch alignment with branchless two's-complement bitmask; simplify BitWriter::write_bits with new_used + ptr::write_unaligned while keeping 8B flush inline to preserve register SROA (after A/B experiment proved cold-outlining write_bits caused +15..31% flagship encode stalls)
- **Conformance Gate**: PASS (full 5-check)
- **Decision**: **Keep**
- **Notes**: Automatic KEEP (0 regressions across all 134 series, 5/5 conformance PASS). AVX2 auto decode improved across all 12 scenes: urban_macro_all_auto 4662.1->4159.2ns (-10.8%, 1.27 Gbps), urban_macro_s1ap_auto -14.4% (1.35/1.62 Gbps), urban_macro_x2ap_auto -12.5% (1.34/1.62 Gbps), urban_macro_lte_rrc_auto -6.2% (2.01/2.11 Gbps, first time >2 Gbps Uu decode!), high_mobility_all_auto -13.5%, endc_anchor_lte_rrc_auto -5.2% (2.16/2.24 Gbps), endc_anchor_all_auto -14.0% (1.64/1.75 Gbps); SWAR auto improved across all 12 scenes (-3.2%..-19.2% dec, -1.9%..-16.2% enc). Deterministic callgrind Ir on s1ap_init_ctx_setup_apple_flagship: dec 1,854,591->1,575,140 (-15.07%, branches -11.98%, memrefs -11.87%; read_bits_slow -10.2%), enc 1,291,781->1,256,583 (-2.72%, branches -4.70%, memrefs -3.88%). Linked BIN shrank substantially: auto total (gen+rt) 1764.4->1682.8 KB (-81.6 KB / -4.6%, lte_rrc_auto -65.9 KB / -5.9%, x2ap_auto -10.5 KB / -4.7%), table total 642.0->635.7 KB (-6.3 KB / -1.0%).

Baseline: bfddaa2 (2026-12-23T15:32:35Z)  vs  Candidate: ed69798 (2026-12-23T16:19:17Z)

### Benchmark Latency & Throughput Delta (`AVX2+BMI2`)
| Benchmark | AvgB | Base Dec (ns) | Cand Dec (ns) | Dec Δ | Base Enc (ns) | Cand Enc (ns) | Enc Δ | AVX2/SWAR | IQR% | PeakArena |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | :---: | ---: | ---: |
| `urban_macro_lte_rrc_table` | 85.1 | 612.3 | 615.9 | +0.6% | 571.5 | 593.0 | +3.8% | 0.99x / 0.93x | 5.5%* | 38.9KB |
| `urban_macro_lte_rrc_auto` | 85.1 | 360.7 | 338.3 | -6.2% | 326.8 | 322.2 | -1.4% | 1.06x / 1.01x | 3.4% | 38.9KB |
| `urban_macro_s1ap_table` | 1368.4 | 28448.7 | 27984.1 | -1.6% | 29831.2 | 29993.7 | +0.5% | 0.98x / 0.84x | 3.0% | 1312.6KB |
| `urban_macro_s1ap_auto` | 1368.4 | 9452.6 | 8087.2 | -14.4% | 7162.4 | 6775.0 | -5.4% | 0.99x / 1.03x | 6.3%* | 1312.6KB |
| `urban_macro_x2ap_table` | 2471.0 | 52809.9 | 50772.7 | -3.9% | 51976.9 | 53361.1 | +2.7% | 0.86x / 0.83x | 3.4% | 1294.8KB |
| `urban_macro_x2ap_auto` | 2471.0 | 16819.5 | 14715.1 | -12.5% | 11745.7 | 12238.0 | +4.2% | 0.99x / 1.04x | 2.5% | 1294.8KB |
| `urban_macro_all_table` | 658.0 | 13993.2 | 13529.1 | -3.3% | 14424.6 | 14763.6 | +2.4% | 0.83x / 0.86x | 1.5% | 1312.6KB |
| `urban_macro_all_auto` | 658.0 | 4662.1 | 4159.2 | -10.8% | 3784.8 | 3882.1 | +2.6% | 1.01x / 1.04x | 2.2% | 1312.6KB |
| `high_mobility_lte_rrc_table` | 73.3 | 735.5 | 729.0 | -0.9% | 681.3 | 698.9 | +2.6% | 0.97x / 0.93x | 19.4%* | 38.9KB |
| `high_mobility_lte_rrc_auto` | 73.3 | 411.6 | 391.5 | -4.9% | 367.9 | 373.4 | +1.5% | 1.07x / 1.01x | 18.6%* | 38.9KB |
| `high_mobility_s1ap_table` | 1380.3 | 29580.0 | 25108.5 | -15.1% | 30707.8 | 29338.3 | -4.5% | 1.14x / 1.03x | 12.6%* | 1312.6KB |
| `high_mobility_s1ap_auto` | 1380.3 | 9740.2 | 7960.7 | -18.3% | 7703.3 | 7478.8 | -2.9% | 1.06x / 0.96x | 22.3%* | 1312.6KB |
| `high_mobility_x2ap_table` | 2449.7 | 42869.0 | 50404.2 | +17.6% | 41644.2 | 53104.6 | +27.5% | 0.97x / 0.93x | 20.8%* | 1294.8KB |
| `high_mobility_x2ap_auto` | 2449.7 | 16921.6 | 14544.6 | -14.0% | 11683.9 | 12305.0 | +5.3% | 0.98x / 0.96x | 2.4% | 1294.8KB |
| `high_mobility_all_table` | 751.1 | 16232.2 | 15454.7 | -4.8% | 16974.9 | 16943.9 | -0.2% | 1.01x / 0.93x | 22.0%* | 1312.6KB |
| `high_mobility_all_auto` | 751.1 | 5528.3 | 4782.1 | -13.5% | 4663.0 | 4951.8 | +6.2% | 0.98x / 0.96x | 12.2%* | 1312.6KB |
| `endc_anchor_lte_rrc_table` | 94.2 | 642.1 | 642.9 | +0.1% | 601.0 | 601.8 | +0.1% | 1.02x / 0.99x | 3.9% | 38.9KB |
| `endc_anchor_lte_rrc_auto` | 94.2 | 367.8 | 348.5 | -5.2% | 329.0 | 335.9 | +2.1% | 1.03x / 0.98x | 3.7% | 38.9KB |
| `endc_anchor_s1ap_table` | 1691.9 | 30005.4 | 27844.1 | -7.2% | 31144.5 | 30158.2 | -3.2% | 1.04x / 1.03x | 5.3%* | 1329.2KB |
| `endc_anchor_s1ap_auto` | 1691.9 | 9541.3 | 8166.0 | -14.4% | 7031.4 | 7408.9 | +5.4% | 1.01x / 0.98x | 7.2%* | 1329.2KB |
| `endc_anchor_x2ap_table` | 2148 | 29364.7 | 28269.6 | -3.7% | 29364.6 | 28268.9 | -3.7% | 1.03x / 1.04x | 6.5%* | 1307.8KB |
| `endc_anchor_x2ap_auto` | 2148 | 9402.3 | 8150.3 | -13.3% | 6655.9 | 6881.9 | +3.4% | 0.99x / 0.99x | 3.2% | 1307.8KB |
| `endc_anchor_all_table` | 798.2 | 13619.0 | 12978.8 | -4.7% | 14577.4 | 14126.3 | -3.1% | 0.98x / 0.99x | 8.4%* | 1329.2KB |
| `endc_anchor_all_auto` | 798.2 | 4524.8 | 3891.3 | -14.0% | 3685.2 | 3641.8 | -1.2% | 1.04x / 1.02x | 9.4%* | 1329.2KB |
| `simd_batch_int_32x8b_off0` | 32 | 5.1 | 4.1 | -19.9% | 5.3 | 4.2 | -20.8% | 1.55x / 1.29x | 26.9%* | — |
| `simd_batch_int_32x8b_off5` | 33 | 10.3 | 9.0 | -12.1% | 14.4 | 11.9 | -17.7% | 1.39x / 1.25x | 26.2%* | — |
| `simd_batch_int_32x10b_off0` | 40 | 7.9 | 8.0 | +0.4% | 6.9 | 6.9 | -0.3% | 3.51x / 2.56x | 22.8%* | — |
| `simd_batch_int_32x10b_off5` | 41 | 24.5 | 19.2 | -21.7% | 18.3 | 14.3 | -22.0% | 1.85x / 1.98x | 0.6% | — |
| `simd_batch_int_32x12b_off0` | 48 | 6.6 | 5.1 | -22.0% | 7.0 | 5.4 | -22.2% | 3.64x / 3.34x | 1.2% | — |
| `simd_batch_int_32x12b_off5` | 49 | 17.3 | 13.5 | -21.9% | 18.4 | 14.4 | -21.7% | 2.07x / 2.15x | 0.5% | — |
| `simd_batch_int_32x16b_off0` | 64 | 5.6 | 4.4 | -22.4% | 5.9 | 4.6 | -21.8% | 3.96x / 2.69x | 13.7%* | — |
| `simd_ioc_u16_32keys` | 64 | 1.9 | 1.6 | -15.9% | - | - | - | 4.50x | 16.3%* | — |
| `simd_bit_copy_64b_unaligned` | 64 | 21.5 | 19.8 | -8.3% | - | - | - | 1.35x | 6.9%* | — |
| `simd_char_str_printable_64b` | 64 | 2.9 | 2.8 | -3.9% | - | - | - | 13.76x | 15.0%* | — |
| `simd_preamble_64b` | 64 | 4.5 | 4.2 | -6.8% | 172.4 | 161.7 | -6.2% | 1.58x / 1.13x | 23.0%* | — |

### Benchmark Latency & Throughput Delta (`SWAR`)
| Benchmark | AvgB | Base Dec (ns) | Cand Dec (ns) | Dec Δ | Base Enc (ns) | Cand Enc (ns) | Enc Δ | IQR% | PeakArena |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `urban_macro_lte_rrc_table` | 85.1 | 649.5 | 607.3 | -6.5% | 589.3 | 553.1 | -6.1% | 21.2%* | 38.9KB |
| `urban_macro_lte_rrc_auto` | 85.1 | 369.4 | 357.6 | -3.2% | 339.0 | 325.7 | -3.9% | 3.8% | 38.9KB |
| `urban_macro_s1ap_table` | 1368.4 | 30632.8 | 27522.3 | -10.2% | 31305.0 | 25195.9 | -19.5% | 21.5%* | 1312.6KB |
| `urban_macro_s1ap_auto` | 1368.4 | 8505.7 | 8026.9 | -5.6% | 7109.2 | 6957.4 | -2.1% | 10.8%* | 1312.6KB |
| `urban_macro_x2ap_table` | 2471.0 | 54525.6 | 43584.7 | -20.1% | 49260.6 | 44427.2 | -9.8% | 22.7%* | 1294.8KB |
| `urban_macro_x2ap_auto` | 2471.0 | 17297.8 | 14495.8 | -16.2% | 13019.5 | 12767.6 | -1.9% | 6.7%* | 1294.8KB |
| `urban_macro_all_table` | 658.0 | 14742.7 | 11259.8 | -23.6% | 13129.6 | 12692.7 | -3.3% | 19.5%* | 1312.6KB |
| `urban_macro_all_auto` | 658.0 | 4925.4 | 4218.7 | -14.3% | 4156.5 | 4037.3 | -2.9% | 10.6%* | 1312.6KB |
| `high_mobility_lte_rrc_table` | 73.3 | 763.7 | 706.9 | -7.4% | 693.5 | 650.9 | -6.2% | 23.4%* | 38.9KB |
| `high_mobility_lte_rrc_auto` | 73.3 | 421.9 | 420.6 | -0.3% | 387.5 | 377.9 | -2.5% | 3.2% | 38.9KB |
| `high_mobility_s1ap_table` | 1380.3 | 26580.8 | 28599.7 | +7.6% | 27462.5 | 30284.9 | +10.3% | 7.8%* | 1312.6KB |
| `high_mobility_s1ap_auto` | 1380.3 | 10004.7 | 8473.7 | -15.3% | 8548.1 | 7159.1 | -16.2% | 6.5%* | 1312.6KB |
| `high_mobility_x2ap_table` | 2449.7 | 54463.9 | 48923.1 | -10.2% | 53985.7 | 49419.6 | -8.5% | 18.2%* | 1294.8KB |
| `high_mobility_x2ap_auto` | 2449.7 | 17215.2 | 14272.1 | -17.1% | 12621.7 | 11836.3 | -6.2% | 13.1%* | 1294.8KB |
| `high_mobility_all_table` | 751.1 | 13991.6 | 15539.2 | +11.1% | 14876.7 | 15823.8 | +6.4% | 20.8%* | 1312.6KB |
| `high_mobility_all_auto` | 751.1 | 5657.1 | 4688.8 | -17.1% | 5092.3 | 4730.7 | -7.1% | 7.1%* | 1312.6KB |
| `endc_anchor_lte_rrc_table` | 94.2 | 672.1 | 657.3 | -2.2% | 619.1 | 593.5 | -4.1% | 5.5%* | 38.9KB |
| `endc_anchor_lte_rrc_auto` | 94.2 | 385.4 | 359.8 | -6.6% | 354.1 | 328.9 | -7.1% | 3.6% | 38.9KB |
| `endc_anchor_s1ap_table` | 1691.9 | 31664.2 | 29006.6 | -8.4% | 32527.8 | 31080.3 | -4.5% | 6.9%* | 1329.2KB |
| `endc_anchor_s1ap_auto` | 1691.9 | 10249.4 | 8281.0 | -19.2% | 8157.6 | 7273.8 | -10.8% | 7.5%* | 1329.2KB |
| `endc_anchor_x2ap_table` | 2148 | 30668.7 | 29044.7 | -5.3% | 30368.9 | 29310.5 | -3.5% | 5.7%* | 1307.8KB |
| `endc_anchor_x2ap_auto` | 2148 | 9827.4 | 8069.9 | -17.9% | 7027.7 | 6781.3 | -3.5% | 9.8%* | 1307.8KB |
| `endc_anchor_all_table` | 798.2 | 14198.0 | 12746.2 | -10.2% | 14946.1 | 13927.2 | -6.8% | 8.4%* | 1329.2KB |
| `endc_anchor_all_auto` | 798.2 | 4770.7 | 4039.3 | -15.3% | 3974.1 | 3725.4 | -6.3% | 11.7%* | 1329.2KB |
| `simd_batch_int_32x8b_off0` | 32 | 6.2 | 6.3 | +2.1% | 5.4 | 5.4 | +1.1% | 3.8% | — |
| `simd_batch_int_32x8b_off5` | 33 | 12.6 | 12.6 | +0.1% | 15.2 | 14.9 | -2.4% | 7.5%* | — |
| `simd_batch_int_32x10b_off0` | 40 | 26.5 | 27.9 | +5.6% | 17.8 | 17.6 | -1.3% | 19.3%* | — |
| `simd_batch_int_32x10b_off5` | 41 | 36.8 | 35.6 | -3.2% | 29.7 | 28.3 | -4.9% | 10.9%* | — |
| `simd_batch_int_32x12b_off0` | 48 | 19.8 | 18.6 | -5.9% | 18.8 | 18.2 | -3.2% | 7.3%* | — |
| `simd_batch_int_32x12b_off5` | 49 | 29.7 | 28.1 | -5.7% | 32.7 | 30.8 | -5.7% | 8.2%* | — |
| `simd_batch_int_32x16b_off0` | 64 | 18.4 | 17.3 | -5.8% | 12.4 | 12.4 | -0.1% | 7.2%* | — |
| `simd_ioc_u16_32keys` | 64 | 7.2 | 7.2 | -0.2% | - | - | - | 2.2% | — |
| `simd_bit_copy_64b_unaligned` | 64 | 26.8 | 26.7 | -0.5% | - | - | - | 2.3% | — |
| `simd_char_str_printable_64b` | 64 | 39.0 | 38.7 | -0.7% | - | - | - | 5.8%* | — |
| `simd_preamble_64b` | 64 | 6.7 | 6.7 | -0.4% | 183.4 | 181.9 | -0.8% | 5.9%* | — |

### Linked Symbol Footprint Delta (`bench_{table,auto}_avx2`, `nm --print-size`)
| Module | Base `.T` | Cand `.T` | Delta `.T` | Base Total | Cand Total | Delta Total |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: |
| `lte_rrc_table` | 32,429 | 32,335 | -0.3% | 231,377 | 231,283 | -0.0% |
| `lte_rrc_auto` | 997,021 | 931,127 | -6.6% | 1,115,153 | 1,049,259 | -5.9% |
| `s1ap_table` | 17,661 | 16,446 | -6.9% | 56,629 | 55,414 | -2.1% |
| `s1ap_auto` | 98,985 | 99,555 | +0.6% | 131,665 | 132,235 | +0.4% |
| `x2ap_table` | 13,354 | 12,422 | -7.0% | 71,733 | 70,801 | -1.3% |
| `x2ap_auto` | 178,759 | 168,275 | -5.9% | 224,974 | 214,490 | -4.7% |

### Deep x86_64 Function Frame Profile Delta (`bench_{table,auto}_avx2`)
| Function | Size (B) | Frame (B) | Pushes | Calls | Branches | AVX2/BMI2 |
| :--- | :--- | :--- | :--- | :--- | :--- | :--- |
| `aper::decode_struct_into_trusted` | `3964->3735` | `184->184` | `10->10` | `25->26` | `167->150` | `63->63` |
| `aper::encode_struct_from_trusted` | `3847->3706` | `120->120` | `6->6` | `17->17` | `155->153` | `73->73` |
| `aper::decode_flat_ie_container_into_trusted` | `3087->3022` | `520->536` | `6->7` | `16->16` | `115->107` | `21->21` |
| `aper::encode_flat_ie_container_from_trusted` | `2597->2575` | `200->200` | `7->6` | `13->13` | `89->86` | `18->18` |
| `uper::decode_struct_into_trusted` | `1768->1638` | `184->184` | `6->6` | `15->15` | `75->69` | `10->10` |
| `uper::encode_struct_from_trusted` | `2166->2157` | `56->72` | `7->7` | `7->7` | `93->92` | `22->22` |
| `uper::decode_field_trusted` | `1837->1776` | `104->104` | `6->6` | `16->15` | `74->69` | `7->9` |
| `uper::encode_field_trusted` | `1770->1734` | `24->24` | `6->6` | `7->7` | `84->84` | `17->17` |
| `uper::decode_fast_primitive` | `3009->2586` | `16->16` | `3->3` | `16->16` | `157->142` | `28->28` |
| `uper::encode_fast_primitive` | `1208->1061` | `0->0` | `0->0` | `0->0` | `63->60` | `17->16` |
| `s1ap_table::S1apPdu::decode_pdu` | `24->24` | `0->0` | `0->0` | `0->0` | `1->1` | `0->0` |
| `s1ap_table::S1apPdu::encode_pdu` | `374->356` | `48->48` | `1->1` | `3->3` | `12->10` | `0->0` |
| `s1ap_auto::S1apPdu::decode_pdu` | `24->24` | `0->0` | `0->0` | `0->0` | `1->1` | `0->0` |
| `s1ap_auto::S1apPdu::encode_pdu` | `374->356` | `48->48` | `1->1` | `3->3` | `12->10` | `0->0` |
| `x2ap_table::X2apPdu::decode_pdu` | `24->24` | `0->0` | `0->0` | `0->0` | `1->1` | `0->0` |
| `x2ap_table::X2apPdu::encode_pdu` | `374->356` | `48->48` | `1->1` | `3->3` | `12->10` | `0->0` |
| `x2ap_auto::X2apPdu::decode_pdu` | `24->24` | `0->0` | `0->0` | `0->0` | `1->1` | `0->0` |
| `x2ap_auto::X2apPdu::encode_pdu` | `374->356` | `48->48` | `1->1` | `3->3` | `12->10` | `0->0` |
| `lte_rrc_table::UlDcchMessage::decode_pdu` | `24->24` | `0->0` | `0->0` | `0->0` | `1->1` | `0->0` |
| `lte_rrc_table::UlDcchMessage::encode_pdu` | `429->448` | `56->56` | `4->4` | `4->4` | `19->21` | `1->1` |
| `lte_rrc_auto::UlDcchMessage::decode_pdu` | `24->24` | `0->0` | `0->0` | `0->0` | `1->1` | `0->0` |
| `lte_rrc_auto::UlDcchMessage::encode_pdu` | `429->448` | `56->56` | `4->4` | `4->4` | `19->21` | `1->1` |
| `lte_rrc_table::DlDcchMessage::decode_pdu` | `24->24` | `0->0` | `0->0` | `0->0` | `1->1` | `0->0` |
| `lte_rrc_table::DlDcchMessage::encode_pdu` | `33->33` | `0->0` | `0->0` | `0->0` | `1->1` | `0->0` |
| `lte_rrc_auto::DlDcchMessage::decode_pdu` | `24->24` | `0->0` | `0->0` | `0->0` | `1->1` | `0->0` |
| `lte_rrc_auto::DlDcchMessage::encode_pdu` | `33->33` | `0->0` | `0->0` | `0->0` | `1->1` | `0->0` |
| `lte_rrc_table::UeEutraCapability::decode_pdu` | `24->24` | `0->0` | `0->0` | `0->0` | `1->1` | `0->0` |
| `lte_rrc_table::UeEutraCapability::encode_pdu` | `429->448` | `56->56` | `4->4` | `4->4` | `19->21` | `1->1` |
| `lte_rrc_auto::UeEutraCapability::decode_pdu` | `24->24` | `0->0` | `0->0` | `0->0` | `1->1` | `0->0` |
| `lte_rrc_auto::UeEutraCapability::encode_pdu` | `429->448` | `56->56` | `4->4` | `4->4` | `19->21` | `1->1` |
| `lte_rrc_table::HandoverPreparationInformation::decode_pdu` | `24->24` | `0->0` | `0->0` | `0->0` | `1->1` | `0->0` |
| `lte_rrc_table::HandoverPreparationInformation::encode_pdu` | `429->448` | `56->56` | `4->4` | `4->4` | `19->21` | `1->1` |
| `lte_rrc_auto::HandoverPreparationInformation::decode_pdu` | `24->24` | `0->0` | `0->0` | `0->0` | `1->1` | `0->0` |
| `lte_rrc_auto::HandoverPreparationInformation::encode_pdu` | `429->448` | `56->56` | `4->4` | `4->4` | `19->21` | `1->1` |

### `libvasn_simd.rlib` Multi-ISA Instruction Audit Delta
| ISA Target | Base Insns | Cand Insns | Delta |
| :--- | ---: | ---: | ---: |
| x86_64 AVX2+BMI2 | 2,007 | 2,004 | -3 (-0.1%) |
| aarch64 NEON | 1,078 | 1,078 | +0 (+0.0%) |
| aarch64 SVE (+sve) | 676 | 676 | +0 (+0.0%) |
| x86_64 AVX-512 (+avx512*) | 1,179 | 1,179 | +0 (+0.0%) |

#### Entry v2-#5 — 2026-12-23 — Unrolled SEQUENCE 2A/2B/2C/2D Bit-Packing & Zero-Jump-Table fast_ext_enum (M8-opt) (`b67beb9`)

- **Target**: urban_macro_all_auto (APER + UPER, Table + Auto)
- **Hypothesis**: 2A branchless 0-bit optional unit-enum/NULL (AsnOpt::write_flag_at + 0-code encode) + 2B all-optional preamble&payload_mask==0 fast-skip + 2C UPER local register bit-accumulator encode (fusing header + small fields + trailing mandatory SeqOf len into 1 write_bits) + 2D UPER fused header+prefix decode (incl. BitReader::read_prefix_and_ext_zero_bits) + fast_ext_enum RFC 2195 u16 direct tag read/write eliminating LLVM indirect jump tables
- **Conformance Gate**: PASS (full 5-check)
- **Decision**: **Keep**
- **Notes**: 5/5 conformance PASS (workspace test, clippy -D warnings, qemu-aarch64 NEON/SVE, tshark 4.2.2) and 0 regressions across all 24 protocol replay series. AVX2 auto gains vs v2-#4 (b67beb9): urban_macro_all_auto 4159.2->3847.3ns Dec (-7.5%, 1.37 Gbps) / 3882.1->3586.9ns Enc (-7.6%, 1.47 Gbps), urban_macro_s1ap_auto -7.8%/-6.1% (1.47/1.72 Gbps), urban_macro_x2ap_auto -7.2%/-13.7% (1.45/1.87 Gbps, Table/Auto 5.00x enc), high_mobility_all_auto -8.4%/-21.3%, endc_anchor_lte_rrc_auto -3.8%/-6.9% (2.25/2.41 Gbps), endc_anchor_all_auto -4.4%/-6.8% (1.72/1.88 Gbps). Interleaved back-to-back A/B on CPU 2 confirmed urban_macro_all -5.3% Dec / -8.1% Enc, urban_macro_x2ap -6.6% / -17.3%, high_mobility_all -8.4% / -8.8%. Deterministic callgrind/cachegrind on s1ap_init_ctx_setup_apple_flagship: Dec Ir 1,575,140->1,486,634 (-5.62%), Enc Ir 1,256,583->1,148,212 (-8.62%), indirect branch mispredicts Bim/msg dropped 494.6->183.9 (-62.8% Dec) and 532.8->231.3 (-56.6% Enc); LLVM auto-vectorized BandParametersV1530 6x write_flag_at into XMM vmovq/vmovdqa. Linked BIN shrank again: auto total (gen+rt) 1682.8->1637.8 KB (-45.0 KB / -2.67%, lte_rrc_auto -44.8 KB / -4.8%), table total 635.7->633.0 KB (-2.7 KB / -0.43%). Note: untouched simd_batch_int microkernels showed +25..29% vs b67beb9 snapshot solely due to VM 2.7->2.1 GHz sustained-load AVX2 frequency stepdown; back-to-back A/B on CPU 2 verified r1b vs r2b identical within +-0.6% (6.55 vs 6.61 ns on 32x12b_off0).

Baseline: ed69798 (2026-12-23T16:19:17Z)  vs  Candidate: b67beb9 (2026-12-23T17:02:24Z)

### Benchmark Latency & Throughput Delta (`AVX2+BMI2`)
| Benchmark | AvgB | Base Dec (ns) | Cand Dec (ns) | Dec Δ | Base Enc (ns) | Cand Enc (ns) | Enc Δ | AVX2/SWAR | IQR% | PeakArena |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | :---: | ---: | ---: |
| `urban_macro_lte_rrc_table` | 85.1 | 615.9 | 575.5 | -6.6% | 593.0 | 555.6 | -6.3% | 1.04x / 1.05x | 21.0%* | 38.9KB |
| `urban_macro_lte_rrc_auto` | 85.1 | 338.3 | 338.7 | +0.1% | 322.2 | 317.9 | -1.3% | 1.08x / 1.03x | 3.5% | 38.9KB |
| `urban_macro_s1ap_table` | 1368.4 | 27984.1 | 27985.7 | +0.0% | 29993.7 | 29704.3 | -1.0% | 1.05x / 0.94x | 5.8%* | 1312.6KB |
| `urban_macro_s1ap_auto` | 1368.4 | 8087.2 | 7455.5 | -7.8% | 6775.0 | 6361.1 | -6.1% | 1.07x / 1.00x | 7.8%* | 1312.6KB |
| `urban_macro_x2ap_table` | 2471.0 | 50772.7 | 50841.9 | +0.1% | 53361.1 | 52809.6 | -1.0% | 1.05x / 1.01x | 4.3% | 1294.8KB |
| `urban_macro_x2ap_auto` | 2471.0 | 14715.1 | 13649.4 | -7.2% | 12238.0 | 10559.4 | -13.7% | 0.96x / 1.04x | 4.7% | 1294.8KB |
| `urban_macro_all_table` | 658.0 | 13529.1 | 13542.5 | +0.1% | 14763.6 | 14776.2 | +0.1% | 1.06x / 1.01x | 7.4%* | 1312.6KB |
| `urban_macro_all_auto` | 658.0 | 4159.2 | 3847.3 | -7.5% | 3882.1 | 3586.9 | -7.6% | 1.03x / 1.03x | 13.9%* | 1312.6KB |
| `high_mobility_lte_rrc_table` | 73.3 | 729.0 | 718.7 | -1.4% | 698.9 | 578.6 | -17.2% | 1.01x / 1.20x | 24.3%* | 38.9KB |
| `high_mobility_lte_rrc_auto` | 73.3 | 391.5 | 390.8 | -0.2% | 373.4 | 369.3 | -1.1% | 1.05x / 1.00x | 2.1% | 38.9KB |
| `high_mobility_s1ap_table` | 1380.3 | 25108.5 | 28051.8 | +11.7% | 29338.3 | 26733.3 | -8.9% | 1.05x / 1.16x | 18.7%* | 1312.6KB |
| `high_mobility_s1ap_auto` | 1380.3 | 7960.7 | 7637.8 | -4.1% | 7478.8 | 6536.9 | -12.6% | 1.01x / 1.09x | 18.1%* | 1312.6KB |
| `high_mobility_x2ap_table` | 2449.7 | 50404.2 | 50279.2 | -0.2% | 53104.6 | 52547.1 | -1.0% | 1.05x / 0.96x | 23.2%* | 1294.8KB |
| `high_mobility_x2ap_auto` | 2449.7 | 14544.6 | 13588.7 | -6.6% | 12305.0 | 10549.0 | -14.3% | 0.99x / 0.98x | 19.9%* | 1294.8KB |
| `high_mobility_all_table` | 751.1 | 15454.7 | 15595.9 | +0.9% | 16943.9 | 16824.4 | -0.7% | 1.03x / 0.98x | 7.8%* | 1312.6KB |
| `high_mobility_all_auto` | 751.1 | 4782.1 | 4380.3 | -8.4% | 4951.8 | 3897.9 | -21.3% | 1.04x / 1.18x | 21.6%* | 1312.6KB |
| `endc_anchor_lte_rrc_table` | 94.2 | 642.9 | 633.1 | -1.5% | 601.8 | 617.8 | +2.7% | 1.05x / 0.99x | 8.9%* | 38.9KB |
| `endc_anchor_lte_rrc_auto` | 94.2 | 348.5 | 335.3 | -3.8% | 335.9 | 312.7 | -6.9% | 1.11x / 1.08x | 18.3%* | 38.9KB |
| `endc_anchor_s1ap_table` | 1691.9 | 27844.1 | 29026.7 | +4.2% | 30158.2 | 31099.5 | +3.1% | 1.06x / 1.03x | 8.6%* | 1329.2KB |
| `endc_anchor_s1ap_auto` | 1691.9 | 8166.0 | 6280.8 | -23.1% | 7408.9 | 6762.5 | -8.7% | 1.34x / 1.10x | 17.1%* | 1329.2KB |
| `endc_anchor_x2ap_table` | 2148 | 28269.6 | 28495.4 | +0.8% | 28268.9 | 29660.5 | +4.9% | 1.03x / 1.00x | 2.0% | 1307.8KB |
| `endc_anchor_x2ap_auto` | 2148 | 8150.3 | 7762.3 | -4.8% | 6881.9 | 6030.3 | -12.4% | 0.98x / 1.00x | 8.6%* | 1307.8KB |
| `endc_anchor_all_table` | 798.2 | 12978.8 | 13048.8 | +0.5% | 14126.3 | 14268.1 | +1.0% | 1.05x / 1.00x | 7.5%* | 1329.2KB |
| `endc_anchor_all_auto` | 798.2 | 3891.3 | 3721.1 | -4.4% | 3641.8 | 3393.4 | -6.8% | 1.05x / 1.04x | 4.6% | 1329.2KB |
| `simd_batch_int_32x8b_off0` | 32 | 4.1 | 5.2 | +29.2% | 4.2 | 5.3 | +27.4% | 1.15x / 1.01x | 3.5% | — |
| `simd_batch_int_32x8b_off5` | 33 | 9.0 | 10.4 | +14.7% | 11.9 | 14.5 | +22.6% | 1.24x / 1.04x | 3.1% | — |
| `simd_batch_int_32x10b_off0` | 40 | 8.0 | 8.0 | -0.1% | 6.9 | 6.9 | -0.1% | 3.53x / 2.67x | 2.0% | — |
| `simd_batch_int_32x10b_off5` | 41 | 19.2 | 24.7 | +28.6% | 14.3 | 18.5 | +29.4% | 1.45x / 1.57x | 2.3% | — |
| `simd_batch_int_32x12b_off0` | 48 | 5.1 | 6.6 | +29.5% | 5.4 | 7.0 | +28.0% | 2.99x / 2.71x | 5.7%* | — |
| `simd_batch_int_32x12b_off5` | 49 | 13.5 | 16.9 | +24.8% | 14.4 | 18.4 | +27.8% | 1.76x / 1.79x | 3.0% | — |
| `simd_batch_int_32x16b_off0` | 64 | 4.4 | 5.6 | +27.7% | 4.6 | 5.8 | +25.2% | 3.29x / 2.18x | 3.4% | — |
| `simd_ioc_u16_32keys` | 64 | 1.6 | 1.9 | +19.7% | - | - | - | 3.77x | 4.0% | — |
| `simd_bit_copy_64b_unaligned` | 64 | 19.8 | 21.6 | +9.2% | - | - | - | 1.24x | 0.7% | — |
| `simd_char_str_printable_64b` | 64 | 2.8 | 2.9 | +3.9% | - | - | - | 13.36x | 1.2% | — |
| `simd_preamble_64b` | 64 | 4.2 | 4.5 | +7.6% | 161.7 | 172.5 | +6.7% | 1.48x / 1.06x | 6.6%* | — |

### Benchmark Latency & Throughput Delta (`SWAR`)
| Benchmark | AvgB | Base Dec (ns) | Cand Dec (ns) | Dec Δ | Base Enc (ns) | Cand Enc (ns) | Enc Δ | IQR% | PeakArena |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `urban_macro_lte_rrc_table` | 85.1 | 607.3 | 601.3 | -1.0% | 553.1 | 584.9 | +5.7% | 6.5%* | 38.9KB |
| `urban_macro_lte_rrc_auto` | 85.1 | 357.6 | 364.3 | +1.9% | 325.7 | 327.7 | +0.6% | 4.5% | 38.9KB |
| `urban_macro_s1ap_table` | 1368.4 | 27522.3 | 29481.0 | +7.1% | 25195.9 | 28012.7 | +11.2% | 18.3%* | 1312.6KB |
| `urban_macro_s1ap_auto` | 1368.4 | 8026.9 | 7965.6 | -0.8% | 6957.4 | 6380.6 | -8.3% | 17.4%* | 1312.6KB |
| `urban_macro_x2ap_table` | 2471.0 | 43584.7 | 53585.9 | +22.9% | 44427.2 | 53485.5 | +20.4% | 23.3%* | 1294.8KB |
| `urban_macro_x2ap_auto` | 2471.0 | 14495.8 | 13081.3 | -9.8% | 12767.6 | 10980.0 | -14.0% | 12.3%* | 1294.8KB |
| `urban_macro_all_table` | 658.0 | 11259.8 | 14418.3 | +28.1% | 12692.7 | 14969.5 | +17.9% | 9.0%* | 1312.6KB |
| `urban_macro_all_auto` | 658.0 | 4218.7 | 3949.4 | -6.4% | 4037.3 | 3711.2 | -8.1% | 9.1%* | 1312.6KB |
| `high_mobility_lte_rrc_table` | 73.3 | 706.9 | 727.3 | +2.9% | 650.9 | 693.2 | +6.5% | 22.0%* | 38.9KB |
| `high_mobility_lte_rrc_auto` | 73.3 | 420.6 | 408.7 | -2.8% | 377.9 | 371.1 | -1.8% | 3.2% | 38.9KB |
| `high_mobility_s1ap_table` | 1380.3 | 28599.7 | 29510.2 | +3.2% | 30284.9 | 31103.7 | +2.7% | 6.0%* | 1312.6KB |
| `high_mobility_s1ap_auto` | 1380.3 | 8473.7 | 7722.9 | -8.9% | 7159.1 | 7132.2 | -0.4% | 6.8%* | 1312.6KB |
| `high_mobility_x2ap_table` | 2449.7 | 48923.1 | 52699.7 | +7.7% | 49419.6 | 50552.8 | +2.3% | 10.0%* | 1294.8KB |
| `high_mobility_x2ap_auto` | 2449.7 | 14272.1 | 13482.7 | -5.5% | 11836.3 | 10384.6 | -12.3% | 4.1% | 1294.8KB |
| `high_mobility_all_table` | 751.1 | 15539.2 | 16099.3 | +3.6% | 15823.8 | 16538.6 | +4.5% | 7.5%* | 1312.6KB |
| `high_mobility_all_auto` | 751.1 | 4688.8 | 4559.7 | -2.8% | 4730.7 | 4607.5 | -2.6% | 7.2%* | 1312.6KB |
| `endc_anchor_lte_rrc_table` | 94.2 | 657.3 | 662.7 | +0.8% | 593.5 | 611.6 | +3.0% | 3.3% | 38.9KB |
| `endc_anchor_lte_rrc_auto` | 94.2 | 359.8 | 371.7 | +3.3% | 328.9 | 336.4 | +2.3% | 7.1%* | 38.9KB |
| `endc_anchor_s1ap_table` | 1691.9 | 29006.6 | 30626.1 | +5.6% | 31080.3 | 31926.6 | +2.7% | 7.3%* | 1329.2KB |
| `endc_anchor_s1ap_auto` | 1691.9 | 8281.0 | 8406.5 | +1.5% | 7273.8 | 7463.2 | +2.6% | 10.2%* | 1329.2KB |
| `endc_anchor_x2ap_table` | 2148 | 29044.7 | 29350.5 | +1.1% | 29310.5 | 29653.1 | +1.2% | 9.0%* | 1307.8KB |
| `endc_anchor_x2ap_auto` | 2148 | 8069.9 | 7574.8 | -6.1% | 6781.3 | 6023.5 | -11.2% | 4.6% | 1307.8KB |
| `endc_anchor_all_table` | 798.2 | 12746.2 | 13693.3 | +7.4% | 13927.2 | 14255.2 | +2.4% | 4.9% | 1329.2KB |
| `endc_anchor_all_auto` | 798.2 | 4039.3 | 3892.3 | -3.6% | 3725.4 | 3526.8 | -5.3% | 5.0% | 1329.2KB |
| `simd_batch_int_32x8b_off0` | 32 | 6.3 | 6.0 | -4.6% | 5.4 | 5.4 | -0.7% | 6.8%* | — |
| `simd_batch_int_32x8b_off5` | 33 | 12.6 | 12.8 | +2.0% | 14.9 | 15.1 | +1.9% | 3.7% | — |
| `simd_batch_int_32x10b_off0` | 40 | 27.9 | 28.1 | +0.6% | 17.6 | 18.4 | +4.3% | 1.6% | — |
| `simd_batch_int_32x10b_off5` | 41 | 35.6 | 35.8 | +0.6% | 28.3 | 29.0 | +2.6% | 5.0%* | — |
| `simd_batch_int_32x12b_off0` | 48 | 18.6 | 19.8 | +6.4% | 18.2 | 18.9 | +3.8% | 2.9% | — |
| `simd_batch_int_32x12b_off5` | 49 | 28.1 | 29.8 | +6.1% | 30.8 | 32.9 | +6.8% | 2.1% | — |
| `simd_batch_int_32x16b_off0` | 64 | 17.3 | 18.4 | +6.1% | 12.4 | 12.6 | +1.5% | 2.6% | — |
| `simd_ioc_u16_32keys` | 64 | 7.2 | 7.2 | +0.2% | - | - | - | 3.1% | — |
| `simd_bit_copy_64b_unaligned` | 64 | 26.7 | 26.8 | +0.2% | - | - | - | 1.2% | — |
| `simd_char_str_printable_64b` | 64 | 38.7 | 39.0 | +0.8% | - | - | - | 5.1%* | — |
| `simd_preamble_64b` | 64 | 6.7 | 6.7 | +0.9% | 181.9 | 183.4 | +0.8% | 4.8% | — |

### Linked Symbol Footprint Delta (`bench_{table,auto}_avx2`, `nm --print-size`)
| Module | Base `.T` | Cand `.T` | Delta `.T` | Base Total | Cand Total | Delta Total |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: |
| `lte_rrc_table` | 32,335 | 29,950 | -7.4% | 231,283 | 228,898 | -1.0% |
| `lte_rrc_auto` | 931,127 | 886,347 | -4.8% | 1,049,259 | 1,004,479 | -4.3% |
| `s1ap_table` | 16,446 | 16,446 | +0.0% | 55,414 | 55,414 | +0.0% |
| `s1ap_auto` | 99,555 | 99,523 | -0.0% | 132,235 | 132,203 | -0.0% |
| `x2ap_table` | 12,422 | 12,065 | -2.9% | 70,801 | 70,444 | -0.5% |
| `x2ap_auto` | 168,275 | 167,281 | -0.6% | 214,490 | 213,496 | -0.5% |

### Deep x86_64 Function Frame Profile Delta (`bench_{table,auto}_avx2`)
| Function | Size (B) | Frame (B) | Pushes | Calls | Branches | AVX2/BMI2 |
| :--- | :--- | :--- | :--- | :--- | :--- | :--- |
| `aper::decode_struct_into_trusted` | `3735->3735` | `184->184` | `10->10` | `26->26` | `150->150` | `63->63` |
| `aper::encode_struct_from_trusted` | `3706->3706` | `120->120` | `6->6` | `17->17` | `153->153` | `73->73` |
| `aper::decode_flat_ie_container_into_trusted` | `3022->3022` | `536->536` | `7->7` | `16->16` | `107->107` | `21->21` |
| `aper::encode_flat_ie_container_from_trusted` | `2575->2575` | `200->200` | `6->6` | `13->13` | `86->86` | `18->18` |
| `uper::decode_struct_into_trusted` | `1638->1638` | `184->184` | `6->6` | `15->15` | `69->69` | `10->10` |
| `uper::encode_struct_from_trusted` | `2157->2157` | `72->72` | `7->7` | `7->7` | `92->92` | `22->22` |
| `uper::decode_field_trusted` | `1776->1776` | `104->104` | `6->6` | `15->15` | `69->69` | `9->9` |
| `uper::encode_field_trusted` | `1734->1734` | `24->24` | `6->6` | `7->7` | `84->84` | `17->17` |
| `uper::decode_fast_primitive` | `2586->2586` | `16->16` | `3->3` | `16->16` | `142->142` | `28->28` |
| `uper::encode_fast_primitive` | `1061->1061` | `0->0` | `0->0` | `0->0` | `60->60` | `16->16` |
| `s1ap_table::S1apPdu::decode_pdu` | `24->24` | `0->0` | `0->0` | `0->0` | `1->1` | `0->0` |
| `s1ap_table::S1apPdu::encode_pdu` | `356->356` | `48->48` | `1->1` | `3->3` | `10->10` | `0->0` |
| `s1ap_auto::S1apPdu::decode_pdu` | `24->24` | `0->0` | `0->0` | `0->0` | `1->1` | `0->0` |
| `s1ap_auto::S1apPdu::encode_pdu` | `356->356` | `48->48` | `1->1` | `3->3` | `10->10` | `0->0` |
| `x2ap_table::X2apPdu::decode_pdu` | `24->24` | `0->0` | `0->0` | `0->0` | `1->1` | `0->0` |
| `x2ap_table::X2apPdu::encode_pdu` | `356->356` | `48->48` | `1->1` | `3->3` | `10->10` | `0->0` |
| `x2ap_auto::X2apPdu::decode_pdu` | `24->24` | `0->0` | `0->0` | `0->0` | `1->1` | `0->0` |
| `x2ap_auto::X2apPdu::encode_pdu` | `356->356` | `48->48` | `1->1` | `3->3` | `10->10` | `0->0` |
| `lte_rrc_table::UlDcchMessage::decode_pdu` | `24->24` | `0->0` | `0->0` | `0->0` | `1->1` | `0->0` |
| `lte_rrc_table::UlDcchMessage::encode_pdu` | `448->448` | `56->56` | `4->4` | `4->4` | `21->21` | `1->1` |
| `lte_rrc_auto::UlDcchMessage::decode_pdu` | `24->24` | `0->0` | `0->0` | `0->0` | `1->1` | `0->0` |
| `lte_rrc_auto::UlDcchMessage::encode_pdu` | `448->448` | `56->56` | `4->4` | `4->4` | `21->21` | `1->1` |
| `lte_rrc_table::DlDcchMessage::decode_pdu` | `24->24` | `0->0` | `0->0` | `0->0` | `1->1` | `0->0` |
| `lte_rrc_table::DlDcchMessage::encode_pdu` | `33->33` | `0->0` | `0->0` | `0->0` | `1->1` | `0->0` |
| `lte_rrc_auto::DlDcchMessage::decode_pdu` | `24->24` | `0->0` | `0->0` | `0->0` | `1->1` | `0->0` |
| `lte_rrc_auto::DlDcchMessage::encode_pdu` | `33->33` | `0->0` | `0->0` | `0->0` | `1->1` | `0->0` |
| `lte_rrc_table::UeEutraCapability::decode_pdu` | `24->24` | `0->0` | `0->0` | `0->0` | `1->1` | `0->0` |
| `lte_rrc_table::UeEutraCapability::encode_pdu` | `448->448` | `56->56` | `4->4` | `4->4` | `21->21` | `1->1` |
| `lte_rrc_auto::UeEutraCapability::decode_pdu` | `24->24` | `0->0` | `0->0` | `0->0` | `1->1` | `0->0` |
| `lte_rrc_auto::UeEutraCapability::encode_pdu` | `448->448` | `56->56` | `4->4` | `4->4` | `21->21` | `1->1` |
| `lte_rrc_table::HandoverPreparationInformation::decode_pdu` | `24->24` | `0->0` | `0->0` | `0->0` | `1->1` | `0->0` |
| `lte_rrc_table::HandoverPreparationInformation::encode_pdu` | `448->448` | `56->56` | `4->4` | `4->4` | `21->21` | `1->1` |
| `lte_rrc_auto::HandoverPreparationInformation::decode_pdu` | `24->24` | `0->0` | `0->0` | `0->0` | `1->1` | `0->0` |
| `lte_rrc_auto::HandoverPreparationInformation::encode_pdu` | `448->448` | `56->56` | `4->4` | `4->4` | `21->21` | `1->1` |

### `libvasn_simd.rlib` Multi-ISA Instruction Audit Delta
| ISA Target | Base Insns | Cand Insns | Delta |
| :--- | ---: | ---: | ---: |
| x86_64 AVX2+BMI2 | 2,004 | 2,008 | +4 (+0.2%) |
| aarch64 NEON | 1,078 | 1,078 | +0 (+0.0%) |
| aarch64 SVE (+sve) | 676 | 676 | +0 (+0.0%) |
| x86_64 AVX-512 (+avx512*) | 1,179 | 1,179 | +0 (+0.0%) |

#### Entry v2-#6 — 2026-12-24 — BitWriter bits_free (1..=64) Zero-Spill Fix, BitReader align_to_octet Cleanup & Strict ab-gate (M7-D-fix) (`0f3c8d2`)

- **Target**: urban_macro_all_auto (APER + UPER, Table + Auto)
- **Hypothesis**: Replace BitWriter bits_used with bits_free (1..=64) to eliminate v2-#4 AVX2+BMI2 register spill and shrink write_bits/align_to_octet_zero fast paths; simplify BitReader align_to_octet and read_aligned_u8/u16_be via loaded_bits invariant; enforce mandatory strict monotonic non-regression ab-gate
- **Conformance Gate**: PASS (full 5-check)
- **Decision**: **Keep**
- **Notes**: Strict monotonic non-regression ab-gate PASS 12/12 deterministic loop-only callgrind sentinels vs BOTH 0f3c8d2 (v2-#5) AND ed69798 (v2-#3): vs 0f3c8d2 flagship Auto Enc -3.37% Ir / -1.12% Mem, X2AP Auto Enc -3.33% Ir / -1.05% Mem, Pure APER list Auto Dec -4.77% Ir / -3.13% Mem, Pure APER list Enc -2.19% Ir, Pure APER short Enc -2.00% Ir / -0.96% Mem; vs ed69798 all 12/12 strictly better (-19.86% Dec / -14.11% Enc flagship Ir, -4.17%/-6.52% APER list, -6.87%/-4.24% APER short). Same-core alternating interleaved wall-clock A/B PASS 8/8 on first try (0 retries): urban_macro_all_auto -4.20% Dec / -5.56% Enc (-16.79% min), urban_macro_s1ap_auto -4.80% Enc, urban_macro_x2ap_auto -7.44% Dec / -7.21% Enc, urban_macro_lte_rrc_auto -6.43% Enc, endc_anchor_all_auto -12.44% Dec / -16.43% Enc; sole cross-snapshot SWAR endc_anchor_all_auto alert (+8.5%) disproved by 5x5 same-core interleaved A/B (-14.38% med / -10.66% min). ASM: uper::encode_struct_from_trusted frame 72->56 B, aper::encode_struct_from_trusted 120->104 B, aper::decode_flat_ie_container_into_trusted 536->520 B, MimoCaParametersPerBoBcV1430::encode 3->2 pushes, BandInfoEutra::encode 5->3 pushes, UlDcchMessage/S1apPdu/X2apPdu::encode_pdu 448->95 B (4->1 push). Linked BIN: table 633.0->629.7 KB (-3.3 KB / -0.52%), auto 1637.8->1639.4 KB (+1.5 KB / +0.09%, -125.0 KB vs ed69798). 5/5 conformance PASS.

Baseline: b67beb9 (2026-12-23T17:02:24Z)  vs  Candidate: 0f3c8d2 (2026-12-24T01:56:44Z)

### Benchmark Latency & Throughput Delta (`AVX2+BMI2`)
| Benchmark | AvgB | Base Dec (ns) | Cand Dec (ns) | Dec Δ | Base Enc (ns) | Cand Enc (ns) | Enc Δ | AVX2/SWAR | IQR% | PeakArena |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | :---: | ---: | ---: |
| `urban_macro_lte_rrc_table` | 85.1 | 575.5 | 503.7 | -12.5% | 555.6 | 450.4 | -18.9% | 1.23x / 1.22x | 22.5%* | 38.9KB |
| `urban_macro_lte_rrc_auto` | 85.1 | 338.7 | 311.7 | -8.0% | 317.9 | 266.5 | -16.2% | 1.14x / 1.23x | 15.6%* | 38.9KB |
| `urban_macro_s1ap_table` | 1368.4 | 27985.7 | 27631.4 | -1.3% | 29704.3 | 26682.9 | -10.2% | 0.92x / 1.01x | 22.5%* | 1312.6KB |
| `urban_macro_s1ap_auto` | 1368.4 | 7455.5 | 6680.5 | -10.4% | 6361.1 | 5150.6 | -19.0% | 1.00x / 1.18x | 22.5%* | 1312.6KB |
| `urban_macro_x2ap_table` | 2471.0 | 50841.9 | 51016.7 | +0.3% | 52809.6 | 53525.4 | +1.4% | 0.82x / 0.80x | 22.7%* | 1294.8KB |
| `urban_macro_x2ap_auto` | 2471.0 | 13649.4 | 11117.9 | -18.5% | 10559.4 | 9104.0 | -13.8% | 1.03x / 1.09x | 18.4%* | 1294.8KB |
| `urban_macro_all_table` | 658.0 | 13542.5 | 13410.5 | -1.0% | 14776.2 | 14924.0 | +1.0% | 0.84x / 0.83x | 21.6%* | 1312.6KB |
| `urban_macro_all_auto` | 658.0 | 3847.3 | 3086.3 | -19.8% | 3586.9 | 2897.8 | -19.2% | 1.30x / 1.28x | 12.4%* | 1312.6KB |
| `high_mobility_lte_rrc_table` | 73.3 | 718.7 | 727.2 | +1.2% | 578.6 | 676.8 | +17.0% | 1.02x / 1.01x | 1.6% | 38.9KB |
| `high_mobility_lte_rrc_auto` | 73.3 | 390.8 | 358.6 | -8.2% | 369.3 | 362.9 | -1.7% | 1.04x / 0.93x | 12.4%* | 38.9KB |
| `high_mobility_s1ap_table` | 1380.3 | 28051.8 | 27870.8 | -0.6% | 26733.3 | 30770.3 | +15.1% | 1.05x / 0.90x | 4.8% | 1312.6KB |
| `high_mobility_s1ap_auto` | 1380.3 | 7637.8 | 7642.4 | +0.1% | 6536.9 | 6938.1 | +6.1% | 0.95x / 0.96x | 22.2%* | 1312.6KB |
| `high_mobility_x2ap_table` | 2449.7 | 50279.2 | 49015.8 | -2.5% | 52547.1 | 50245.1 | -4.4% | 0.97x / 1.00x | 9.4%* | 1294.8KB |
| `high_mobility_x2ap_auto` | 2449.7 | 13588.7 | 13127.2 | -3.4% | 10549.0 | 10036.1 | -4.9% | 1.04x / 1.09x | 15.3%* | 1294.8KB |
| `high_mobility_all_table` | 751.1 | 15595.9 | 15318.3 | -1.8% | 16824.4 | 15065.5 | -10.5% | 0.95x / 1.03x | 14.4%* | 1312.6KB |
| `high_mobility_all_auto` | 751.1 | 4380.3 | 4373.9 | -0.1% | 3897.9 | 4211.1 | +8.0% | 1.06x / 1.08x | 2.4% | 1312.6KB |
| `endc_anchor_lte_rrc_table` | 94.2 | 633.1 | 634.4 | +0.2% | 617.8 | 594.6 | -3.7% | 0.94x / 0.94x | 6.1%* | 38.9KB |
| `endc_anchor_lte_rrc_auto` | 94.2 | 335.3 | 352.7 | +5.2% | 312.7 | 295.7 | -5.4% | 1.05x / 1.16x | 23.7%* | 38.9KB |
| `endc_anchor_s1ap_table` | 1691.9 | 29026.7 | 28890.7 | -0.5% | 31099.5 | 31609.9 | +1.6% | 0.94x / 0.93x | 1.0% | 1329.2KB |
| `endc_anchor_s1ap_auto` | 1691.9 | 6280.8 | 7166.8 | +14.1% | 6762.5 | 6426.2 | -5.0% | 1.16x / 1.03x | 23.8%* | 1329.2KB |
| `endc_anchor_x2ap_table` | 2148 | 28495.4 | 28181.4 | -1.1% | 29660.5 | 29607.3 | -0.2% | 0.98x / 0.90x | 1.2% | 1307.8KB |
| `endc_anchor_x2ap_auto` | 2148 | 7762.3 | 7626.8 | -1.7% | 6030.3 | 5934.4 | -1.6% | 0.92x / 0.95x | 12.3%* | 1307.8KB |
| `endc_anchor_all_table` | 798.2 | 13048.8 | 13028.5 | -0.2% | 14268.1 | 14505.8 | +1.7% | 0.98x / 0.93x | 3.9% | 1329.2KB |
| `endc_anchor_all_auto` | 798.2 | 3721.1 | 3631.9 | -2.4% | 3393.4 | 3430.9 | +1.1% | 1.09x / 1.12x | 14.7%* | 1329.2KB |
| `simd_batch_int_32x8b_off0` | 32 | 5.2 | 5.0 | -4.6% | 5.3 | 5.3 | -1.3% | 1.11x / 0.91x | 0.9% | — |
| `simd_batch_int_32x8b_off5` | 33 | 10.4 | 10.3 | -1.1% | 14.5 | 14.4 | -0.7% | 1.11x / 0.95x | 1.3% | — |
| `simd_batch_int_32x10b_off0` | 40 | 8.0 | 8.0 | -0.2% | 6.9 | 6.9 | +0.4% | 3.02x / 2.34x | 1.0% | — |
| `simd_batch_int_32x10b_off5` | 41 | 24.7 | 24.5 | -0.5% | 18.5 | 18.4 | -0.6% | 1.33x / 1.42x | 1.1% | — |
| `simd_batch_int_32x12b_off0` | 48 | 6.6 | 6.5 | -1.2% | 7.0 | 6.9 | -0.4% | 2.67x / 2.38x | 9.9%* | — |
| `simd_batch_int_32x12b_off5` | 49 | 16.9 | 17.4 | +2.8% | 18.4 | 18.4 | +0.2% | 1.52x / 1.64x | 1.3% | — |
| `simd_batch_int_32x16b_off0` | 64 | 5.6 | 5.7 | +1.8% | 5.8 | 5.9 | +2.1% | 2.94x / 1.88x | 4.4% | — |
| `simd_ioc_u16_32keys` | 64 | 1.9 | 1.9 | -1.8% | - | - | - | 3.44x | 14.5%* | — |
| `simd_bit_copy_64b_unaligned` | 64 | 21.6 | 21.6 | -0.0% | - | - | - | 1.11x | 10.8%* | — |
| `simd_char_str_printable_64b` | 64 | 2.9 | 2.9 | -0.4% | - | - | - | 12.48x | 12.2%* | — |
| `simd_preamble_64b` | 64 | 4.5 | 4.4 | -3.8% | 172.5 | 169.7 | -1.6% | 1.36x / 0.96x | 14.8%* | — |

### Benchmark Latency & Throughput Delta (`SWAR`)
| Benchmark | AvgB | Base Dec (ns) | Cand Dec (ns) | Dec Δ | Base Enc (ns) | Cand Enc (ns) | Enc Δ | IQR% | PeakArena |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `urban_macro_lte_rrc_table` | 85.1 | 601.3 | 617.7 | +2.7% | 584.9 | 550.6 | -5.9% | 11.2%* | 38.9KB |
| `urban_macro_lte_rrc_auto` | 85.1 | 364.3 | 354.8 | -2.6% | 327.7 | 328.1 | +0.1% | 2.0% | 38.9KB |
| `urban_macro_s1ap_table` | 1368.4 | 29481.0 | 25312.6 | -14.1% | 28012.7 | 26909.0 | -3.9% | 20.8%* | 1312.6KB |
| `urban_macro_s1ap_auto` | 1368.4 | 7965.6 | 6648.1 | -16.5% | 6380.6 | 6082.2 | -4.7% | 26.1%* | 1312.6KB |
| `urban_macro_x2ap_table` | 2471.0 | 53585.9 | 41823.9 | -21.9% | 53485.5 | 42998.0 | -19.6% | 12.3%* | 1294.8KB |
| `urban_macro_x2ap_auto` | 2471.0 | 13081.3 | 11450.0 | -12.5% | 10980.0 | 9886.6 | -10.0% | 14.9%* | 1294.8KB |
| `urban_macro_all_table` | 658.0 | 14418.3 | 11214.7 | -22.2% | 14969.5 | 12392.5 | -17.2% | 19.0%* | 1312.6KB |
| `urban_macro_all_auto` | 658.0 | 3949.4 | 4005.8 | +1.4% | 3711.2 | 3721.2 | +0.3% | 24.6%* | 1312.6KB |
| `high_mobility_lte_rrc_table` | 73.3 | 727.3 | 739.9 | +1.7% | 693.2 | 686.4 | -1.0% | 18.8%* | 38.9KB |
| `high_mobility_lte_rrc_auto` | 73.3 | 408.7 | 373.4 | -8.7% | 371.1 | 338.3 | -8.9% | 13.7%* | 38.9KB |
| `high_mobility_s1ap_table` | 1380.3 | 29510.2 | 29300.7 | -0.7% | 31103.7 | 27795.1 | -10.6% | 23.8%* | 1312.6KB |
| `high_mobility_s1ap_auto` | 1380.3 | 7722.9 | 7245.5 | -6.2% | 7132.2 | 6664.8 | -6.6% | 17.1%* | 1312.6KB |
| `high_mobility_x2ap_table` | 2449.7 | 52699.7 | 47365.1 | -10.1% | 50552.8 | 50020.0 | -1.1% | 13.1%* | 1294.8KB |
| `high_mobility_x2ap_auto` | 2449.7 | 13482.7 | 13651.0 | +1.2% | 10384.6 | 10894.1 | +4.9% | 13.8%* | 1294.8KB |
| `high_mobility_all_table` | 751.1 | 16099.3 | 14603.2 | -9.3% | 16538.6 | 15451.3 | -6.6% | 13.3%* | 1312.6KB |
| `high_mobility_all_auto` | 751.1 | 4559.7 | 4623.7 | +1.4% | 4607.5 | 4554.8 | -1.1% | 20.3%* | 1312.6KB |
| `endc_anchor_lte_rrc_table` | 94.2 | 662.7 | 596.6 | -10.0% | 611.6 | 556.0 | -9.1% | 9.4%* | 38.9KB |
| `endc_anchor_lte_rrc_auto` | 94.2 | 371.7 | 372.1 | +0.1% | 336.4 | 343.4 | +2.1% | 2.6% | 38.9KB |
| `endc_anchor_s1ap_table` | 1691.9 | 30626.1 | 27278.5 | -10.9% | 31926.6 | 29272.3 | -8.3% | 11.6%* | 1329.2KB |
| `endc_anchor_s1ap_auto` | 1691.9 | 8406.5 | 8301.0 | -1.3% | 7463.2 | 6605.0 | -11.5% | 12.8%* | 1329.2KB |
| `endc_anchor_x2ap_table` | 2148 | 29350.5 | 27558.8 | -6.1% | 29653.1 | 26539.0 | -10.5% | 6.5%* | 1307.8KB |
| `endc_anchor_x2ap_auto` | 2148 | 7574.8 | 7036.9 | -7.1% | 6023.5 | 5662.4 | -6.0% | 19.7%* | 1307.8KB |
| `endc_anchor_all_table` | 798.2 | 13693.3 | 12782.3 | -6.7% | 14255.2 | 13545.9 | -5.0% | 14.9%* | 1329.2KB |
| `endc_anchor_all_auto` | 798.2 | 3892.3 | 3943.8 | +1.3% | 3526.8 | 3826.7 | +8.5% | 5.9%* | 1329.2KB |
| `simd_batch_int_32x8b_off0` | 32 | 6.0 | 5.5 | -7.8% | 5.4 | 4.8 | -10.6% | 7.8%* | — |
| `simd_batch_int_32x8b_off5` | 33 | 12.8 | 11.4 | -11.5% | 15.1 | 13.7 | -9.5% | 5.9%* | — |
| `simd_batch_int_32x10b_off0` | 40 | 28.1 | 24.0 | -14.5% | 18.4 | 16.1 | -12.1% | 8.1%* | — |
| `simd_batch_int_32x10b_off5` | 41 | 35.8 | 32.6 | -8.8% | 29.0 | 26.2 | -9.7% | 12.9%* | — |
| `simd_batch_int_32x12b_off0` | 48 | 19.8 | 17.5 | -11.7% | 18.9 | 16.5 | -12.7% | 20.3%* | — |
| `simd_batch_int_32x12b_off5` | 49 | 29.8 | 26.4 | -11.2% | 32.9 | 30.1 | -8.5% | 18.5%* | — |
| `simd_batch_int_32x16b_off0` | 64 | 18.4 | 16.7 | -9.0% | 12.6 | 11.1 | -11.8% | 12.1%* | — |
| `simd_ioc_u16_32keys` | 64 | 7.2 | 6.5 | -10.2% | - | - | - | 12.3%* | — |
| `simd_bit_copy_64b_unaligned` | 64 | 26.8 | 23.9 | -10.6% | - | - | - | 12.4%* | — |
| `simd_char_str_printable_64b` | 64 | 39.0 | 36.3 | -6.9% | - | - | - | 12.3%* | — |
| `simd_preamble_64b` | 64 | 6.7 | 6.0 | -11.5% | 183.4 | 162.8 | -11.2% | 18.5%* | — |

### Linked Symbol Footprint Delta (`bench_{table,auto}_avx2`, `nm --print-size`)
| Module | Base `.T` | Cand `.T` | Delta `.T` | Base Total | Cand Total | Delta Total |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: |
| `lte_rrc_table` | 29,950 | 28,294 | -5.5% | 228,898 | 227,242 | -0.7% |
| `lte_rrc_auto` | 886,347 | 880,065 | -0.7% | 1,004,479 | 998,197 | -0.6% |
| `s1ap_table` | 16,446 | 15,420 | -6.2% | 55,414 | 54,388 | -1.9% |
| `s1ap_auto` | 99,523 | 97,235 | -2.3% | 132,203 | 129,915 | -1.7% |
| `x2ap_table` | 12,065 | 11,770 | -2.4% | 70,444 | 70,149 | -0.4% |
| `x2ap_auto` | 167,281 | 177,841 | +6.3% | 213,496 | 224,056 | +4.9% |

### Deep x86_64 Function Frame Profile Delta (`bench_{table,auto}_avx2`)
| Function | Size (B) | Frame (B) | Pushes | Calls | Branches | AVX2/BMI2 |
| :--- | :--- | :--- | :--- | :--- | :--- | :--- |
| `aper::decode_struct_into_trusted` | `3735->3735` | `184->184` | `10->10` | `26->26` | `150->150` | `63->63` |
| `aper::encode_struct_from_trusted` | `3706->3787` | `120->104` | `6->18` | `17->17` | `153->152` | `73->73` |
| `aper::decode_flat_ie_container_into_trusted` | `3022->3067` | `536->520` | `7->7` | `16->16` | `107->119` | `21->21` |
| `aper::encode_flat_ie_container_from_trusted` | `2575->2440` | `200->200` | `6->6` | `13->13` | `86->82` | `18->18` |
| `uper::decode_struct_into_trusted` | `1638->1638` | `184->184` | `6->6` | `15->15` | `69->69` | `10->10` |
| `uper::encode_struct_from_trusted` | `2157->2215` | `72->56` | `7->7` | `7->7` | `92->94` | `22->22` |
| `uper::decode_field_trusted` | `1776->1776` | `104->104` | `6->6` | `15->15` | `69->69` | `9->9` |
| `uper::encode_field_trusted` | `1734->1825` | `24->24` | `6->6` | `7->8` | `84->85` | `17->17` |
| `uper::decode_fast_primitive` | `2586->2586` | `16->16` | `3->3` | `16->16` | `142->142` | `28->28` |
| `uper::encode_fast_primitive` | `1061->1027` | `0->0` | `0->0` | `0->0` | `60->58` | `16->14` |
| `s1ap_table::S1apPdu::decode_pdu` | `24->24` | `0->0` | `0->0` | `0->0` | `1->1` | `0->0` |
| `s1ap_table::S1apPdu::encode_pdu` | `356->95` | `48->48` | `1->1` | `3->2` | `10->1` | `0->0` |
| `s1ap_auto::S1apPdu::decode_pdu` | `24->24` | `0->0` | `0->0` | `0->0` | `1->1` | `0->0` |
| `s1ap_auto::S1apPdu::encode_pdu` | `356->95` | `48->48` | `1->1` | `3->2` | `10->1` | `0->0` |
| `x2ap_table::X2apPdu::decode_pdu` | `24->24` | `0->0` | `0->0` | `0->0` | `1->1` | `0->0` |
| `x2ap_table::X2apPdu::encode_pdu` | `356->95` | `48->48` | `1->1` | `3->2` | `10->1` | `0->0` |
| `x2ap_auto::X2apPdu::decode_pdu` | `24->24` | `0->0` | `0->0` | `0->0` | `1->1` | `0->0` |
| `x2ap_auto::X2apPdu::encode_pdu` | `356->95` | `48->48` | `1->1` | `3->2` | `10->1` | `0->0` |
| `lte_rrc_table::UlDcchMessage::decode_pdu` | `24->24` | `0->0` | `0->0` | `0->0` | `1->1` | `0->0` |
| `lte_rrc_table::UlDcchMessage::encode_pdu` | `448->95` | `56->48` | `4->1` | `4->2` | `21->1` | `1->0` |
| `lte_rrc_auto::UlDcchMessage::decode_pdu` | `24->24` | `0->0` | `0->0` | `0->0` | `1->1` | `0->0` |
| `lte_rrc_auto::UlDcchMessage::encode_pdu` | `448->95` | `56->48` | `4->1` | `4->2` | `21->1` | `1->0` |
| `lte_rrc_table::DlDcchMessage::decode_pdu` | `24->24` | `0->0` | `0->0` | `0->0` | `1->1` | `0->0` |
| `lte_rrc_table::DlDcchMessage::encode_pdu` | `33->33` | `0->0` | `0->0` | `0->0` | `1->1` | `0->0` |
| `lte_rrc_auto::DlDcchMessage::decode_pdu` | `24->24` | `0->0` | `0->0` | `0->0` | `1->1` | `0->0` |
| `lte_rrc_auto::DlDcchMessage::encode_pdu` | `33->33` | `0->0` | `0->0` | `0->0` | `1->1` | `0->0` |
| `lte_rrc_table::UeEutraCapability::decode_pdu` | `24->24` | `0->0` | `0->0` | `0->0` | `1->1` | `0->0` |
| `lte_rrc_table::UeEutraCapability::encode_pdu` | `448->95` | `56->48` | `4->1` | `4->2` | `21->1` | `1->0` |
| `lte_rrc_auto::UeEutraCapability::decode_pdu` | `24->24` | `0->0` | `0->0` | `0->0` | `1->1` | `0->0` |
| `lte_rrc_auto::UeEutraCapability::encode_pdu` | `448->95` | `56->48` | `4->1` | `4->2` | `21->1` | `1->0` |
| `lte_rrc_table::HandoverPreparationInformation::decode_pdu` | `24->24` | `0->0` | `0->0` | `0->0` | `1->1` | `0->0` |
| `lte_rrc_table::HandoverPreparationInformation::encode_pdu` | `448->95` | `56->48` | `4->1` | `4->2` | `21->1` | `1->0` |
| `lte_rrc_auto::HandoverPreparationInformation::decode_pdu` | `24->24` | `0->0` | `0->0` | `0->0` | `1->1` | `0->0` |
| `lte_rrc_auto::HandoverPreparationInformation::encode_pdu` | `448->95` | `56->48` | `4->1` | `4->2` | `21->1` | `1->0` |

### `libvasn_simd.rlib` Multi-ISA Instruction Audit Delta
| ISA Target | Base Insns | Cand Insns | Delta |
| :--- | ---: | ---: | ---: |
| x86_64 AVX2+BMI2 | 2,008 | 2,005 | -3 (-0.1%) |
| aarch64 NEON | 1,078 | 1,078 | +0 (+0.0%) |
| aarch64 SVE (+sve) | 676 | 676 | +0 (+0.0%) |
| x86_64 AVX-512 (+avx512*) | 1,179 | 1,179 | +0 (+0.0%) |

#### Entry v2-#7 — 2026-12-24 — P5 AutoChoice cascade & P6 bounded PDU RootEnvelope auto-unrolling (UPER & APER) (`01ec9e1`)

- **Target**: LTE-RRC Uu + S1AP/X2AP control-plane envelopes (35-bench v2 corpus)
- **Hypothesis**: Eliminate high-frequency TableVm dispatch bounces on PDU root envelopes (DL/UL-DCCH/CCCH, S1AP/X2AP-PDU), compact root bodies (RadioResourceConfigDedicated, MacMainConfig), inline CHOICE fields, and APER FlatIeContainer small CHOICEs (Cause) via generic Phase 2 CostModel-bounded P5/P6 rules.
- **Conformance Gate**: PASS
- **Decision**: **Keep**
- **Notes**: ab-gate PASS (12/12 zero-noise callgrind sentinels strictly monotonic: lte_reconfig_init_drb -44.09%/-39.77% Ir, s1ap_ue_ctx_rel_cmd -31.23%/-38.39% Ir, Pure Table +0.00%; 8/8 same-core interleaved wall-clock PASS); 5/5 conformance PASS (workspace test, clippy -D warnings, qemu-aarch64 NEON/SVE, tshark). Linked BIN: Pure Table +0.0 KB (+0.00%), Auto generated +391.0 KB (+29.6%).

Baseline: 0f3c8d2 (2026-12-24T01:56:44Z)  vs  Candidate: 01ec9e1 (2026-12-24T05:08:32Z)

### Benchmark Latency & Throughput Delta (`AVX2+BMI2`)
| Benchmark | AvgB | Base Dec (ns) | Cand Dec (ns) | Dec Δ | Base Enc (ns) | Cand Enc (ns) | Enc Δ | AVX2/SWAR | IQR% | PeakArena |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | :---: | ---: | ---: |
| `urban_macro_lte_rrc_table` | 85.1 | 503.7 | 586.9 | +16.5% | 450.4 | 517.1 | +14.8% | 1.05x / 1.11x | 14.8%* | 38.9KB |
| `urban_macro_lte_rrc_auto` | 85.1 | 311.7 | 198.0 | -36.5% | 266.5 | 196.9 | -26.1% | 1.11x / 1.05x | 15.8%* | 38.9KB |
| `urban_macro_s1ap_table` | 1368.4 | 27631.4 | 26985.7 | -2.3% | 26682.9 | 28938.6 | +8.5% | 1.09x / 1.06x | 13.2%* | 1312.6KB |
| `urban_macro_s1ap_auto` | 1368.4 | 6680.5 | 7258.4 | +8.7% | 5150.6 | 5969.3 | +15.9% | 1.04x / 1.11x | 11.8%* | 1312.6KB |
| `urban_macro_x2ap_table` | 2471.0 | 51016.7 | 50500.2 | -1.0% | 53525.4 | 50004.0 | -6.6% | 0.99x / 1.06x | 15.3%* | 1294.8KB |
| `urban_macro_x2ap_auto` | 2471.0 | 11117.9 | 12964.9 | +16.6% | 9104.0 | 9220.0 | +1.3% | 0.98x / 1.12x | 15.5%* | 1294.8KB |
| `urban_macro_all_table` | 658.0 | 13410.5 | 12011.1 | -10.4% | 14924.0 | 13421.2 | -10.1% | 1.17x / 1.05x | 6.3%* | 1312.6KB |
| `urban_macro_all_auto` | 658.0 | 3086.3 | 3016.1 | -2.3% | 2897.8 | 2975.3 | +2.7% | 1.17x / 1.04x | 12.6%* | 1312.6KB |
| `high_mobility_lte_rrc_table` | 73.3 | 727.2 | 730.7 | +0.5% | 676.8 | 678.3 | +0.2% | 1.01x / 0.96x | 2.0% | 38.9KB |
| `high_mobility_lte_rrc_auto` | 73.3 | 358.6 | 243.4 | -32.1% | 362.9 | 237.8 | -34.5% | 1.00x / 0.98x | 1.3% | 38.9KB |
| `high_mobility_s1ap_table` | 1380.3 | 27870.8 | 28063.1 | +0.7% | 30770.3 | 29871.4 | -2.9% | 0.96x / 1.02x | 17.2%* | 1312.6KB |
| `high_mobility_s1ap_auto` | 1380.3 | 7642.4 | 7521.8 | -1.6% | 6938.1 | 6282.7 | -9.4% | 0.97x / 1.09x | 7.7%* | 1312.6KB |
| `high_mobility_x2ap_table` | 2449.7 | 49015.8 | 49106.6 | +0.2% | 50245.1 | 52674.8 | +4.8% | 1.07x / 1.02x | 9.8%* | 1294.8KB |
| `high_mobility_x2ap_auto` | 2449.7 | 13127.2 | 12350.0 | -5.9% | 10036.1 | 9778.2 | -2.6% | 1.02x / 1.02x | 9.0%* | 1294.8KB |
| `high_mobility_all_table` | 751.1 | 15318.3 | 15153.8 | -1.1% | 15065.5 | 16365.2 | +8.6% | 1.07x / 1.03x | 6.7%* | 1312.6KB |
| `high_mobility_all_auto` | 751.1 | 4373.9 | 4172.2 | -4.6% | 4211.1 | 3845.6 | -8.7% | 0.95x / 1.01x | 15.3%* | 1312.6KB |
| `endc_anchor_lte_rrc_table` | 94.2 | 634.4 | 640.8 | +1.0% | 594.6 | 599.3 | +0.8% | 0.96x / 1.02x | 17.3%* | 38.9KB |
| `endc_anchor_lte_rrc_auto` | 94.2 | 352.7 | 211.7 | -40.0% | 295.7 | 206.7 | -30.1% | 1.11x / 1.10x | 17.7%* | 38.9KB |
| `endc_anchor_s1ap_table` | 1691.9 | 28890.7 | 28514.4 | -1.3% | 31609.9 | 30889.4 | -2.3% | 1.06x / 1.02x | 17.1%* | 1329.2KB |
| `endc_anchor_s1ap_auto` | 1691.9 | 7166.8 | 7298.5 | +1.8% | 6426.2 | 5910.8 | -8.0% | 1.11x / 1.22x | 15.2%* | 1329.2KB |
| `endc_anchor_x2ap_table` | 2148 | 28181.4 | 28013.4 | -0.6% | 29607.3 | 27995.9 | -5.4% | 1.05x / 1.06x | 17.8%* | 1307.8KB |
| `endc_anchor_x2ap_auto` | 2148 | 7626.8 | 7172.8 | -6.0% | 5934.4 | 5336.0 | -10.1% | 1.04x / 1.10x | 10.6%* | 1307.8KB |
| `endc_anchor_all_table` | 798.2 | 13028.5 | 12974.2 | -0.4% | 14505.8 | 13550.1 | -6.6% | 1.05x / 1.06x | 14.2%* | 1329.2KB |
| `endc_anchor_all_auto` | 798.2 | 3631.9 | 3350.6 | -7.7% | 3430.9 | 3039.0 | -11.4% | 1.09x / 1.12x | 3.5% | 1329.2KB |
| `simd_batch_int_32x8b_off0` | 32 | 5.0 | 5.0 | -0.1% | 5.3 | 4.8 | -9.8% | 1.07x / 1.09x | 12.7%* | — |
| `simd_batch_int_32x8b_off5` | 33 | 10.3 | 8.6 | -16.7% | 14.4 | 12.9 | -10.5% | 1.47x / 1.19x | 14.8%* | — |
| `simd_batch_int_32x10b_off0` | 40 | 8.0 | 8.0 | +0.1% | 6.9 | 6.9 | -0.1% | 3.52x / 2.65x | 2.9% | — |
| `simd_batch_int_32x10b_off5` | 41 | 24.5 | 24.6 | +0.3% | 18.4 | 17.9 | -2.5% | 1.50x / 1.59x | 3.6% | — |
| `simd_batch_int_32x12b_off0` | 48 | 6.5 | 6.3 | -3.5% | 6.9 | 5.9 | -14.7% | 3.13x / 3.16x | 9.5%* | — |
| `simd_batch_int_32x12b_off5` | 49 | 17.4 | 15.4 | -11.4% | 18.4 | 16.4 | -11.0% | 1.92x / 1.98x | 8.4%* | — |
| `simd_batch_int_32x16b_off0` | 64 | 5.7 | 5.1 | -9.5% | 5.9 | 5.7 | -3.6% | 3.39x / 2.18x | 15.3%* | — |
| `simd_ioc_u16_32keys` | 64 | 1.9 | 1.9 | +0.5% | - | - | - | 3.81x | 12.9%* | — |
| `simd_bit_copy_64b_unaligned` | 64 | 21.6 | 21.5 | -0.3% | - | - | - | 1.24x | 10.2%* | — |
| `simd_char_str_printable_64b` | 64 | 2.9 | 2.9 | -1.9% | - | - | - | 13.57x | 13.9%* | — |
| `simd_preamble_64b` | 64 | 4.4 | 4.5 | +4.0% | 169.7 | 171.8 | +1.2% | 1.43x / 1.02x | 19.4%* | — |

### Benchmark Latency & Throughput Delta (`SWAR`)
| Benchmark | AvgB | Base Dec (ns) | Cand Dec (ns) | Dec Δ | Base Enc (ns) | Cand Enc (ns) | Enc Δ | IQR% | PeakArena |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `urban_macro_lte_rrc_table` | 85.1 | 617.7 | 614.5 | -0.5% | 550.6 | 575.4 | +4.5% | 5.0% | 38.9KB |
| `urban_macro_lte_rrc_auto` | 85.1 | 354.8 | 219.8 | -38.1% | 328.1 | 207.3 | -36.8% | 4.7% | 38.9KB |
| `urban_macro_s1ap_table` | 1368.4 | 25312.6 | 29547.7 | +16.7% | 26909.0 | 30534.2 | +13.5% | 4.5% | 1312.6KB |
| `urban_macro_s1ap_auto` | 1368.4 | 6648.1 | 7567.9 | +13.8% | 6082.2 | 6613.9 | +8.7% | 15.2%* | 1312.6KB |
| `urban_macro_x2ap_table` | 2471.0 | 41823.9 | 49792.9 | +19.1% | 42998.0 | 53059.0 | +23.4% | 11.5%* | 1294.8KB |
| `urban_macro_x2ap_auto` | 2471.0 | 11450.0 | 12665.5 | +10.6% | 9886.6 | 10355.4 | +4.7% | 16.8%* | 1294.8KB |
| `urban_macro_all_table` | 658.0 | 11214.7 | 14003.2 | +24.9% | 12392.5 | 14149.9 | +14.2% | 5.1%* | 1312.6KB |
| `urban_macro_all_auto` | 658.0 | 4005.8 | 3525.7 | -12.0% | 3721.2 | 3103.1 | -16.6% | 10.3%* | 1312.6KB |
| `high_mobility_lte_rrc_table` | 73.3 | 739.9 | 739.0 | -0.1% | 686.4 | 651.7 | -5.1% | 7.7%* | 38.9KB |
| `high_mobility_lte_rrc_auto` | 73.3 | 373.4 | 244.5 | -34.5% | 338.3 | 232.0 | -31.4% | 4.4% | 38.9KB |
| `high_mobility_s1ap_table` | 1380.3 | 29300.7 | 26999.9 | -7.9% | 27795.1 | 30446.2 | +9.5% | 9.6%* | 1312.6KB |
| `high_mobility_s1ap_auto` | 1380.3 | 7245.5 | 7264.3 | +0.3% | 6664.8 | 6837.6 | +2.6% | 5.1%* | 1312.6KB |
| `high_mobility_x2ap_table` | 2449.7 | 47365.1 | 52683.1 | +11.2% | 50020.0 | 53525.3 | +7.0% | 6.9%* | 1294.8KB |
| `high_mobility_x2ap_auto` | 2449.7 | 13651.0 | 12571.6 | -7.9% | 10894.1 | 9963.5 | -8.5% | 9.9%* | 1294.8KB |
| `high_mobility_all_table` | 751.1 | 14603.2 | 16150.9 | +10.6% | 15451.3 | 16877.0 | +9.2% | 6.5%* | 1312.6KB |
| `high_mobility_all_auto` | 751.1 | 4623.7 | 3982.4 | -13.9% | 4554.8 | 3870.5 | -15.0% | 6.3%* | 1312.6KB |
| `endc_anchor_lte_rrc_table` | 94.2 | 596.6 | 617.9 | +3.6% | 556.0 | 610.2 | +9.7% | 12.9%* | 38.9KB |
| `endc_anchor_lte_rrc_auto` | 94.2 | 372.1 | 234.4 | -37.0% | 343.4 | 228.1 | -33.6% | 2.7% | 38.9KB |
| `endc_anchor_s1ap_table` | 1691.9 | 27278.5 | 30331.3 | +11.2% | 29272.3 | 31571.2 | +7.9% | 3.9% | 1329.2KB |
| `endc_anchor_s1ap_auto` | 1691.9 | 8301.0 | 8074.8 | -2.7% | 6605.0 | 7188.7 | +8.8% | 10.8%* | 1329.2KB |
| `endc_anchor_x2ap_table` | 2148 | 27558.8 | 29441.4 | +6.8% | 26539.0 | 29712.7 | +12.0% | 3.1% | 1307.8KB |
| `endc_anchor_x2ap_auto` | 2148 | 7036.9 | 7474.9 | +6.2% | 5662.4 | 5857.9 | +3.5% | 12.4%* | 1307.8KB |
| `endc_anchor_all_table` | 798.2 | 12782.3 | 13627.8 | +6.6% | 13545.9 | 14359.2 | +6.0% | 7.3%* | 1329.2KB |
| `endc_anchor_all_auto` | 798.2 | 3943.8 | 3654.1 | -7.3% | 3826.7 | 3403.7 | -11.1% | 9.6%* | 1329.2KB |
| `simd_batch_int_32x8b_off0` | 32 | 5.5 | 5.3 | -3.7% | 4.8 | 5.2 | +7.9% | 17.0%* | — |
| `simd_batch_int_32x8b_off5` | 33 | 11.4 | 12.6 | +10.8% | 13.7 | 15.3 | +11.9% | 17.3%* | — |
| `simd_batch_int_32x10b_off0` | 40 | 24.0 | 28.0 | +16.5% | 16.1 | 18.3 | +13.2% | 11.0%* | — |
| `simd_batch_int_32x10b_off5` | 41 | 32.6 | 36.8 | +12.8% | 26.2 | 28.5 | +8.6% | 9.0%* | — |
| `simd_batch_int_32x12b_off0` | 48 | 17.5 | 19.8 | +13.1% | 16.5 | 18.7 | +13.4% | 16.1%* | — |
| `simd_batch_int_32x12b_off5` | 49 | 26.4 | 29.5 | +11.8% | 30.1 | 32.4 | +7.7% | 13.9%* | — |
| `simd_batch_int_32x16b_off0` | 64 | 16.7 | 17.4 | +4.2% | 11.1 | 12.4 | +11.7% | 6.0%* | — |
| `simd_ioc_u16_32keys` | 64 | 6.5 | 7.2 | +11.2% | - | - | - | 6.2%* | — |
| `simd_bit_copy_64b_unaligned` | 64 | 23.9 | 26.7 | +11.8% | - | - | - | 14.2%* | — |
| `simd_char_str_printable_64b` | 64 | 36.3 | 38.7 | +6.6% | - | - | - | 12.3%* | — |
| `simd_preamble_64b` | 64 | 6.0 | 6.5 | +8.9% | 162.8 | 175.4 | +7.8% | 11.8%* | — |

### Linked Symbol Footprint Delta (`bench_{table,auto}_avx2`, `nm --print-size`)
| Module | Base `.T` | Cand `.T` | Delta `.T` | Base Total | Cand Total | Delta Total |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: |
| `lte_rrc_table` | 28,294 | 28,294 | +0.0% | 227,242 | 227,242 | +0.0% |
| `lte_rrc_auto` | 880,065 | 1,230,662 | +39.8% | 998,197 | 1,316,138 | +31.9% |
| `s1ap_table` | 15,420 | 15,420 | +0.0% | 54,388 | 54,388 | +0.0% |
| `s1ap_auto` | 97,235 | 132,003 | +35.8% | 129,915 | 162,819 | +25.3% |
| `x2ap_table` | 11,770 | 11,770 | +0.0% | 70,149 | 70,149 | +0.0% |
| `x2ap_auto` | 177,841 | 231,964 | +30.4% | 224,056 | 273,579 | +22.1% |

### Deep x86_64 Function Frame Profile Delta (`bench_{table,auto}_avx2`)
| Function | Size (B) | Frame (B) | Pushes | Calls | Branches | AVX2/BMI2 |
| :--- | :--- | :--- | :--- | :--- | :--- | :--- |
| `aper::decode_struct_into_trusted` | `3735->3735` | `184->184` | `10->10` | `26->26` | `150->150` | `63->63` |
| `aper::encode_struct_from_trusted` | `3787->3787` | `104->104` | `18->18` | `17->17` | `152->152` | `73->73` |
| `aper::decode_flat_ie_container_into_trusted` | `3067->3067` | `520->520` | `7->7` | `16->16` | `119->119` | `21->21` |
| `aper::encode_flat_ie_container_from_trusted` | `2440->2440` | `200->200` | `6->6` | `13->13` | `82->82` | `18->18` |
| `uper::decode_struct_into_trusted` | `1638->1638` | `184->184` | `6->6` | `15->15` | `69->69` | `10->10` |
| `uper::encode_struct_from_trusted` | `2215->2215` | `56->56` | `7->7` | `7->7` | `94->94` | `22->22` |
| `uper::decode_field_trusted` | `1776->1776` | `104->104` | `6->6` | `15->15` | `69->69` | `9->9` |
| `uper::encode_field_trusted` | `1825->1825` | `24->24` | `6->6` | `8->8` | `85->85` | `17->17` |
| `uper::decode_fast_primitive` | `2586->2586` | `16->16` | `3->3` | `16->16` | `142->142` | `28->28` |
| `uper::encode_fast_primitive` | `1027->1027` | `0->0` | `0->0` | `0->0` | `58->58` | `14->14` |
| `s1ap_table::S1apPdu::decode_pdu` | `24->24` | `0->0` | `0->0` | `0->0` | `1->1` | `0->0` |
| `s1ap_table::S1apPdu::encode_pdu` | `95->95` | `48->48` | `1->1` | `2->2` | `1->1` | `0->0` |
| `s1ap_auto::S1apPdu::decode_pdu` | `24->328` | `0->16` | `0->3` | `0->5` | `1->18` | `0->0` |
| `s1ap_auto::S1apPdu::encode_pdu` | `95->95` | `48->48` | `1->1` | `2->2` | `1->1` | `0->0` |
| `x2ap_table::X2apPdu::decode_pdu` | `24->24` | `0->0` | `0->0` | `0->0` | `1->1` | `0->0` |
| `x2ap_table::X2apPdu::encode_pdu` | `95->95` | `48->48` | `1->1` | `2->2` | `1->1` | `0->0` |
| `x2ap_auto::X2apPdu::decode_pdu` | `24->328` | `0->16` | `0->3` | `0->5` | `1->18` | `0->0` |
| `x2ap_auto::X2apPdu::encode_pdu` | `95->95` | `48->48` | `1->1` | `2->2` | `1->1` | `0->0` |
| `lte_rrc_table::UlDcchMessage::decode_pdu` | `24->24` | `0->0` | `0->0` | `0->0` | `1->1` | `0->0` |
| `lte_rrc_table::UlDcchMessage::encode_pdu` | `95->95` | `48->48` | `1->1` | `2->2` | `1->1` | `0->0` |
| `lte_rrc_auto::UlDcchMessage::decode_pdu` | `24->304` | `0->16` | `0->3` | `0->5` | `1->16` | `0->0` |
| `lte_rrc_auto::UlDcchMessage::encode_pdu` | `95->95` | `48->48` | `1->1` | `2->2` | `1->1` | `0->0` |
| `lte_rrc_table::DlDcchMessage::decode_pdu` | `24->24` | `0->0` | `0->0` | `0->0` | `1->1` | `0->0` |
| `lte_rrc_table::DlDcchMessage::encode_pdu` | `33->33` | `0->0` | `0->0` | `0->0` | `1->1` | `0->0` |
| `lte_rrc_auto::DlDcchMessage::decode_pdu` | `24->172` | `0->16` | `0->3` | `0->3` | `1->9` | `0->0` |
| `lte_rrc_auto::DlDcchMessage::encode_pdu` | `33->249` | `0->0` | `0->1` | `0->0` | `1->10` | `0->2` |
| `lte_rrc_table::UeEutraCapability::decode_pdu` | `24->24` | `0->0` | `0->0` | `0->0` | `1->1` | `0->0` |
| `lte_rrc_table::UeEutraCapability::encode_pdu` | `95->95` | `48->48` | `1->1` | `2->2` | `1->1` | `0->0` |
| `lte_rrc_auto::UeEutraCapability::decode_pdu` | `24->24` | `0->0` | `0->0` | `0->0` | `1->1` | `0->0` |
| `lte_rrc_auto::UeEutraCapability::encode_pdu` | `95->95` | `48->48` | `1->1` | `2->2` | `1->1` | `0->0` |
| `lte_rrc_table::HandoverPreparationInformation::decode_pdu` | `24->24` | `0->0` | `0->0` | `0->0` | `1->1` | `0->0` |
| `lte_rrc_table::HandoverPreparationInformation::encode_pdu` | `95->95` | `48->48` | `1->1` | `2->2` | `1->1` | `0->0` |
| `lte_rrc_auto::HandoverPreparationInformation::decode_pdu` | `24->172` | `0->16` | `0->3` | `0->3` | `1->9` | `0->0` |
| `lte_rrc_auto::HandoverPreparationInformation::encode_pdu` | `95->95` | `48->48` | `1->1` | `2->2` | `1->1` | `0->0` |

### `libvasn_simd.rlib` Multi-ISA Instruction Audit Delta
| ISA Target | Base Insns | Cand Insns | Delta |
| :--- | ---: | ---: | ---: |
| x86_64 AVX2+BMI2 | 2,005 | 2,005 | +0 (+0.0%) |
| aarch64 NEON | 1,078 | 1,078 | +0 (+0.0%) |
| aarch64 SVE (+sve) | 676 | 676 | +0 (+0.0%) |
| x86_64 AVX-512 (+avx512*) | 1,179 | 1,179 | +0 (+0.0%) |

#### Entry v2-#8 — 2026-12-24 — UPER 2E single-refill window decode, depth-2 nested-leaf 2C, ColdOptOutline & RegWindowStruct SeqOf loops (`11e5c88`)

- **Target**: LTE-RRC / S1AP / X2AP UPER heavy & mid traffic (35-bench v2 corpus)
- **Hypothesis**: Eliminate per-field BitReader/BitWriter memory syncs, multi-layer leaf struct calls, NonExtEnum jump tables, and non-inlined heavy-tail SeqOf loops via 2E register-window decode, depth-2 NestedLeaf 2C/2E absorption, ColdOptOutlinePlan, RegWindowStruct SeqOf slice loops, and 16-bit AsnOpt::write_zero_enum_flag_at.
- **Conformance Gate**: PASS (full 5-check)
- **Decision**: **Keep**
- **Notes**: ab-gate PASS (12/12 zero-noise callgrind sentinels strictly monotonic: apple_flagship -14.67%/-11.11% Ir and -21.53%/-15.12% Mem with Bim -1.20%/-0.47%; x2ap_ho_req -14.51%/-10.99% Ir; lte_reconfig_init_drb -4.91%/-2.89% Ir; Pure APER & Pure Table +0.00%; 8/8 same-core interleaved wall-clock PASS: urban_macro_all auto/avx2 -21.19%/-7.86%, auto/swar -19.62%/-8.89%, 7-pass high_mobility_all Enc confirm paired -9.31% / min -11.13%); 5/5 conformance PASS (workspace test, clippy -D warnings, qemu-aarch64 NEON/SVE, tshark). Linked BIN: lte_rrc_auto -18.7 KB (-1.5% .text), all other 5 modules +0.0 KB.

Baseline: 11e5c88 (2026-12-24T10:17:33Z)  vs  Candidate: 11e5c88 (2026-12-24T12:20:42Z)

### Benchmark Latency & Throughput Delta (`AVX2+BMI2`)
| Benchmark | AvgB | Base Dec (ns) | Cand Dec (ns) | Dec Δ | Base Enc (ns) | Cand Enc (ns) | Enc Δ | AVX2/SWAR | IQR% | PeakArena |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | :---: | ---: | ---: |
| `urban_macro_lte_rrc_table` | 85.1 | 613.8 | 583.4 | -5.0% | 574.9 | 537.5 | -6.5% | 1.04x / 1.04x | 7.6%* | 38.9KB |
| `urban_macro_lte_rrc_auto` | 85.1 | 208.2 | 206.2 | -0.9% | 188.6 | 197.7 | +4.8% | 1.02x / 1.05x | 9.6%* | 38.9KB |
| `urban_macro_s1ap_table` | 1368.4 | 27771.3 | 27352.4 | -1.5% | 30370.6 | 30017.3 | -1.2% | 1.08x / 1.04x | 8.4%* | 1312.6KB |
| `urban_macro_s1ap_auto` | 1368.4 | 6790.5 | 5708.5 | -15.9% | 5856.2 | 5730.0 | -2.2% | 1.10x / 1.10x | 4.7% | 1312.6KB |
| `urban_macro_x2ap_table` | 2471.0 | 47412.6 | 50749.6 | +7.0% | 50676.2 | 49499.1 | -2.3% | 0.99x / 1.10x | 12.0%* | 1294.8KB |
| `urban_macro_x2ap_auto` | 2471.0 | 12248.2 | 9912.7 | -19.1% | 9150.7 | 7790.8 | -14.9% | 1.02x / 1.19x | 10.5%* | 1294.8KB |
| `urban_macro_all_table` | 658.0 | 12859.7 | 13518.6 | +5.1% | 14575.3 | 14983.9 | +2.8% | 1.06x / 1.02x | 8.4%* | 1312.6KB |
| `urban_macro_all_auto` | 658.0 | 3638.5 | 2765.5 | -24.0% | 3234.3 | 2735.9 | -15.4% | 1.10x / 1.23x | 6.3%* | 1312.6KB |
| `high_mobility_lte_rrc_table` | 73.3 | 739.9 | 725.9 | -1.9% | 681.1 | 682.3 | +0.2% | 1.03x / 1.01x | 4.6% | 38.9KB |
| `high_mobility_lte_rrc_auto` | 73.3 | 243.4 | 222.9 | -8.4% | 237.8 | 233.4 | -1.8% | 1.10x / 1.03x | 7.7%* | 38.9KB |
| `high_mobility_s1ap_table` | 1380.3 | 28116.3 | 28198.6 | +0.3% | 31347.9 | 32092.1 | +2.4% | 0.94x / 0.91x | 13.5%* | 1312.6KB |
| `high_mobility_s1ap_auto` | 1380.3 | 7552.5 | 6105.0 | -19.2% | 6941.5 | 6445.5 | -7.1% | 1.04x / 1.09x | 5.0% | 1312.6KB |
| `high_mobility_x2ap_table` | 2449.7 | 47696.6 | 50852.0 | +6.6% | 49993.3 | 50044.0 | +0.1% | 0.99x / 1.08x | 9.3%* | 1294.8KB |
| `high_mobility_x2ap_auto` | 2449.7 | 11989.4 | 10092.2 | -15.8% | 9970.5 | 8399.2 | -15.8% | 1.03x / 1.12x | 5.1%* | 1294.8KB |
| `high_mobility_all_table` | 751.1 | 14602.5 | 14835.0 | +1.6% | 16748.0 | 17636.1 | +5.3% | 1.12x / 1.05x | 4.9% | 1312.6KB |
| `high_mobility_all_auto` | 751.1 | 4201.6 | 3400.6 | -19.1% | 4000.5 | 3857.9 | -3.6% | 1.04x / 1.13x | 7.7%* | 1312.6KB |
| `endc_anchor_lte_rrc_table` | 94.2 | 642.6 | 645.3 | +0.4% | 617.7 | 604.6 | -2.1% | 1.02x / 1.02x | 7.8%* | 38.9KB |
| `endc_anchor_lte_rrc_auto` | 94.2 | 224.2 | 213.0 | -5.0% | 211.1 | 219.0 | +3.7% | 1.08x / 1.04x | 7.1%* | 38.9KB |
| `endc_anchor_s1ap_table` | 1691.9 | 26394.6 | 28860.6 | +9.3% | 30131.7 | 31892.2 | +5.8% | 1.06x / 1.02x | 2.5% | 1329.2KB |
| `endc_anchor_s1ap_auto` | 1691.9 | 7140.6 | 6356.1 | -11.0% | 6162.6 | 6231.8 | +1.1% | 1.06x / 1.16x | 5.1%* | 1329.2KB |
| `endc_anchor_x2ap_table` | 2148 | 25261.4 | 25296.9 | +0.1% | 29482.1 | 27823.8 | -5.6% | 1.17x / 1.06x | 7.8%* | 1307.8KB |
| `endc_anchor_x2ap_auto` | 2148 | 7437.3 | 6051.8 | -18.6% | 5693.4 | 5390.5 | -5.3% | 0.99x / 1.02x | 3.5% | 1307.8KB |
| `endc_anchor_all_table` | 798.2 | 13042.9 | 13344.3 | +2.3% | 15094.8 | 14834.4 | -1.7% | 1.03x / 1.03x | 4.1% | 1329.2KB |
| `endc_anchor_all_auto` | 798.2 | 3536.5 | 2888.4 | -18.3% | 3431.2 | 3258.8 | -5.0% | 1.04x / 1.16x | 8.9%* | 1329.2KB |
| `simd_batch_int_32x8b_off0` | 32 | 4.9 | 5.2 | +5.3% | 4.9 | 5.4 | +9.6% | 1.27x / 1.05x | 2.3% | — |
| `simd_batch_int_32x8b_off5` | 33 | 10.3 | 10.4 | +1.2% | 14.4 | 14.5 | +1.0% | 1.25x / 1.07x | 1.5% | — |
| `simd_batch_int_32x10b_off0` | 40 | 7.9 | 8.0 | +1.2% | 6.7 | 7.0 | +3.6% | 3.54x / 2.64x | 1.8% | — |
| `simd_batch_int_32x10b_off5` | 41 | 24.1 | 24.7 | +2.4% | 17.7 | 18.5 | +4.9% | 1.50x / 1.59x | 1.7% | — |
| `simd_batch_int_32x12b_off0` | 48 | 6.6 | 6.6 | +0.8% | 7.0 | 6.9 | -0.8% | 3.00x / 2.72x | 10.2%* | — |
| `simd_batch_int_32x12b_off5` | 49 | 17.3 | 17.3 | +0.0% | 18.2 | 18.3 | +0.8% | 1.72x / 1.77x | 11.1%* | — |
| `simd_batch_int_32x16b_off0` | 64 | 5.7 | 5.7 | -1.3% | 5.6 | 5.9 | +5.6% | 3.26x / 2.13x | 11.2%* | — |
| `simd_ioc_u16_32keys` | 64 | 1.9 | 1.9 | +2.1% | - | - | - | 3.73x | 1.6% | — |
| `simd_bit_copy_64b_unaligned` | 64 | 21.6 | 21.7 | +0.6% | - | - | - | 1.25x | 1.5% | — |
| `simd_char_str_printable_64b` | 64 | 2.9 | 2.9 | +0.8% | - | - | - | 13.27x | 1.1% | — |
| `simd_preamble_64b` | 64 | 4.6 | 4.6 | +0.7% | 172.6 | 172.9 | +0.2% | 1.46x / 1.06x | 2.3% | — |

### Benchmark Latency & Throughput Delta (`SWAR`)
| Benchmark | AvgB | Base Dec (ns) | Cand Dec (ns) | Dec Δ | Base Enc (ns) | Cand Enc (ns) | Enc Δ | IQR% | PeakArena |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `urban_macro_lte_rrc_table` | 85.1 | 586.6 | 608.7 | +3.8% | 585.4 | 557.3 | -4.8% | 4.6% | 38.9KB |
| `urban_macro_lte_rrc_auto` | 85.1 | 222.5 | 209.8 | -5.7% | 210.9 | 206.8 | -1.9% | 3.5% | 38.9KB |
| `urban_macro_s1ap_table` | 1368.4 | 29155.0 | 29615.6 | +1.6% | 30608.5 | 31113.4 | +1.6% | 1.2% | 1312.6KB |
| `urban_macro_s1ap_auto` | 1368.4 | 7446.1 | 6253.9 | -16.0% | 6429.9 | 6302.5 | -2.0% | 10.0%* | 1312.6KB |
| `urban_macro_x2ap_table` | 2471.0 | 52954.8 | 50054.4 | -5.5% | 50162.9 | 54615.9 | +8.9% | 4.7% | 1294.8KB |
| `urban_macro_x2ap_auto` | 2471.0 | 13052.9 | 10086.1 | -22.7% | 10499.8 | 9289.8 | -11.5% | 13.3%* | 1294.8KB |
| `urban_macro_all_table` | 658.0 | 14182.0 | 14300.3 | +0.8% | 15370.5 | 15292.4 | -0.5% | 9.6%* | 1312.6KB |
| `urban_macro_all_auto` | 658.0 | 3765.8 | 3047.1 | -19.1% | 3473.3 | 3354.6 | -3.4% | 12.3%* | 1312.6KB |
| `high_mobility_lte_rrc_table` | 73.3 | 666.1 | 746.1 | +12.0% | 700.1 | 687.0 | -1.9% | 6.9%* | 38.9KB |
| `high_mobility_lte_rrc_auto` | 73.3 | 251.8 | 245.6 | -2.4% | 244.1 | 240.2 | -1.6% | 4.7% | 38.9KB |
| `high_mobility_s1ap_table` | 1380.3 | 29953.0 | 26633.6 | -11.1% | 32639.5 | 29345.8 | -10.1% | 11.5%* | 1312.6KB |
| `high_mobility_s1ap_auto` | 1380.3 | 7771.1 | 6321.6 | -18.7% | 7441.1 | 7008.8 | -5.8% | 15.0%* | 1312.6KB |
| `high_mobility_x2ap_table` | 2449.7 | 53211.8 | 50561.7 | -5.0% | 49493.4 | 53915.2 | +8.9% | 11.7%* | 1294.8KB |
| `high_mobility_x2ap_auto` | 2449.7 | 13128.4 | 10397.2 | -20.8% | 10317.7 | 9390.6 | -9.0% | 10.3%* | 1294.8KB |
| `high_mobility_all_table` | 751.1 | 14823.5 | 16595.9 | +12.0% | 17349.0 | 18452.4 | +6.4% | 3.0% | 1312.6KB |
| `high_mobility_all_auto` | 751.1 | 4272.4 | 3526.4 | -17.5% | 4250.4 | 4367.2 | +2.7% | 17.3%* | 1312.6KB |
| `endc_anchor_lte_rrc_table` | 94.2 | 647.0 | 655.5 | +1.3% | 607.9 | 614.2 | +1.0% | 1.2% | 38.9KB |
| `endc_anchor_lte_rrc_auto` | 94.2 | 235.8 | 229.2 | -2.8% | 231.8 | 227.6 | -1.8% | 1.9% | 38.9KB |
| `endc_anchor_s1ap_table` | 1691.9 | 29220.4 | 30696.9 | +5.1% | 29585.0 | 32480.1 | +9.8% | 3.1% | 1329.2KB |
| `endc_anchor_s1ap_auto` | 1691.9 | 7625.9 | 6709.6 | -12.0% | 7538.9 | 7247.5 | -3.9% | 6.3%* | 1329.2KB |
| `endc_anchor_x2ap_table` | 2148 | 29623.8 | 29690.1 | +0.2% | 29826.9 | 29480.4 | -1.2% | 7.3%* | 1307.8KB |
| `endc_anchor_x2ap_auto` | 2148 | 7662.2 | 6019.7 | -21.4% | 6052.8 | 5505.5 | -9.0% | 8.3%* | 1307.8KB |
| `endc_anchor_all_table` | 798.2 | 13792.2 | 13697.1 | -0.7% | 15153.2 | 15310.6 | +1.0% | 1.9% | 1329.2KB |
| `endc_anchor_all_auto` | 798.2 | 3752.9 | 2996.9 | -20.1% | 3857.6 | 3788.0 | -1.8% | 5.6%* | 1329.2KB |
| `simd_batch_int_32x8b_off0` | 32 | 5.1 | 6.6 | +30.0% | 4.3 | 5.6 | +32.0% | 4.3% | — |
| `simd_batch_int_32x8b_off5` | 33 | 12.8 | 13.0 | +1.7% | 15.4 | 15.5 | +0.9% | 5.3%* | — |
| `simd_batch_int_32x10b_off0` | 40 | 28.0 | 28.2 | +0.7% | 18.3 | 18.4 | +0.6% | 0.6% | — |
| `simd_batch_int_32x10b_off5` | 41 | 36.8 | 37.0 | +0.7% | 29.4 | 29.5 | +0.4% | 9.8%* | — |
| `simd_batch_int_32x12b_off0` | 48 | 19.8 | 19.9 | +0.7% | 18.8 | 18.9 | +0.8% | 7.3%* | — |
| `simd_batch_int_32x12b_off5` | 49 | 29.7 | 29.9 | +0.8% | 32.3 | 32.4 | +0.4% | 6.6%* | — |
| `simd_batch_int_32x16b_off0` | 64 | 18.4 | 18.5 | +0.6% | 12.4 | 12.6 | +1.2% | 1.1% | — |
| `simd_ioc_u16_32keys` | 64 | 7.2 | 7.2 | -0.1% | - | - | - | 0.6% | — |
| `simd_bit_copy_64b_unaligned` | 64 | 26.7 | 27.1 | +1.3% | - | - | - | 1.8% | — |
| `simd_char_str_printable_64b` | 64 | 38.8 | 39.1 | +0.7% | - | - | - | 1.8% | — |
| `simd_preamble_64b` | 64 | 6.7 | 6.7 | -0.2% | 183.7 | 183.7 | -0.0% | 4.9% | — |

### Linked Symbol Footprint Delta (`bench_{table,auto}_avx2`, `nm --print-size`)
| Module | Base `.T` | Cand `.T` | Delta `.T` | Base Total | Cand Total | Delta Total |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: |
| `lte_rrc_table` | 28,294 | 28,294 | +0.0% | 227,242 | 227,242 | +0.0% |
| `lte_rrc_auto` | 1,230,662 | 1,211,953 | -1.5% | 1,316,138 | 1,297,429 | -1.4% |
| `s1ap_table` | 15,420 | 15,420 | +0.0% | 54,388 | 54,388 | +0.0% |
| `s1ap_auto` | 132,003 | 132,003 | +0.0% | 162,819 | 162,819 | +0.0% |
| `x2ap_table` | 11,770 | 11,770 | +0.0% | 70,149 | 70,149 | +0.0% |
| `x2ap_auto` | 231,964 | 231,964 | +0.0% | 273,579 | 273,579 | +0.0% |

### Deep x86_64 Function Frame Profile Delta (`bench_{table,auto}_avx2`)
| Function | Size (B) | Frame (B) | Pushes | Calls | Branches | AVX2/BMI2 |
| :--- | :--- | :--- | :--- | :--- | :--- | :--- |
| `aper::decode_struct_into_trusted` | `3735->3735` | `184->184` | `10->10` | `26->26` | `150->150` | `63->63` |
| `aper::encode_struct_from_trusted` | `3787->3787` | `104->104` | `18->18` | `17->17` | `152->152` | `73->73` |
| `aper::decode_flat_ie_container_into_trusted` | `3067->3067` | `520->520` | `7->7` | `16->16` | `119->119` | `21->21` |
| `aper::encode_flat_ie_container_from_trusted` | `2440->2440` | `200->200` | `6->6` | `13->13` | `82->82` | `18->18` |
| `uper::decode_struct_into_trusted` | `1638->1638` | `184->184` | `6->6` | `15->15` | `69->69` | `10->10` |
| `uper::encode_struct_from_trusted` | `2215->2215` | `56->56` | `7->7` | `7->7` | `94->94` | `22->22` |
| `uper::decode_field_trusted` | `1776->1776` | `104->104` | `6->6` | `15->15` | `69->69` | `9->9` |
| `uper::encode_field_trusted` | `1825->1825` | `24->24` | `6->6` | `8->8` | `85->85` | `17->17` |
| `uper::decode_fast_primitive` | `2586->2586` | `16->16` | `3->3` | `16->16` | `142->142` | `28->28` |
| `uper::encode_fast_primitive` | `1027->1027` | `0->0` | `0->0` | `0->0` | `58->58` | `14->14` |
| `s1ap_table::S1apPdu::decode_pdu` | `24->24` | `0->0` | `0->0` | `0->0` | `1->1` | `0->0` |
| `s1ap_table::S1apPdu::encode_pdu` | `95->95` | `48->48` | `1->1` | `2->2` | `1->1` | `0->0` |
| `s1ap_auto::S1apPdu::decode_pdu` | `328->328` | `16->16` | `3->3` | `5->5` | `18->18` | `0->0` |
| `s1ap_auto::S1apPdu::encode_pdu` | `95->95` | `48->48` | `1->1` | `2->2` | `1->1` | `0->0` |
| `x2ap_table::X2apPdu::decode_pdu` | `24->24` | `0->0` | `0->0` | `0->0` | `1->1` | `0->0` |
| `x2ap_table::X2apPdu::encode_pdu` | `95->95` | `48->48` | `1->1` | `2->2` | `1->1` | `0->0` |
| `x2ap_auto::X2apPdu::decode_pdu` | `328->328` | `16->16` | `3->3` | `5->5` | `18->18` | `0->0` |
| `x2ap_auto::X2apPdu::encode_pdu` | `95->95` | `48->48` | `1->1` | `2->2` | `1->1` | `0->0` |
| `lte_rrc_table::UlDcchMessage::decode_pdu` | `24->24` | `0->0` | `0->0` | `0->0` | `1->1` | `0->0` |
| `lte_rrc_table::UlDcchMessage::encode_pdu` | `95->95` | `48->48` | `1->1` | `2->2` | `1->1` | `0->0` |
| `lte_rrc_auto::UlDcchMessage::decode_pdu` | `304->304` | `16->16` | `3->3` | `5->5` | `16->16` | `0->0` |
| `lte_rrc_auto::UlDcchMessage::encode_pdu` | `95->95` | `48->48` | `1->1` | `2->2` | `1->1` | `0->0` |
| `lte_rrc_table::DlDcchMessage::decode_pdu` | `24->24` | `0->0` | `0->0` | `0->0` | `1->1` | `0->0` |
| `lte_rrc_table::DlDcchMessage::encode_pdu` | `33->33` | `0->0` | `0->0` | `0->0` | `1->1` | `0->0` |
| `lte_rrc_auto::DlDcchMessage::decode_pdu` | `172->172` | `16->16` | `3->3` | `3->3` | `9->9` | `0->0` |
| `lte_rrc_auto::DlDcchMessage::encode_pdu` | `249->249` | `0->0` | `1->1` | `0->0` | `10->10` | `2->2` |
| `lte_rrc_table::UeEutraCapability::decode_pdu` | `24->24` | `0->0` | `0->0` | `0->0` | `1->1` | `0->0` |
| `lte_rrc_table::UeEutraCapability::encode_pdu` | `95->95` | `48->48` | `1->1` | `2->2` | `1->1` | `0->0` |
| `lte_rrc_auto::UeEutraCapability::decode_pdu` | `24->24` | `0->0` | `0->0` | `0->0` | `1->1` | `0->0` |
| `lte_rrc_auto::UeEutraCapability::encode_pdu` | `95->95` | `48->48` | `1->1` | `2->2` | `1->1` | `0->0` |
| `lte_rrc_table::HandoverPreparationInformation::decode_pdu` | `24->24` | `0->0` | `0->0` | `0->0` | `1->1` | `0->0` |
| `lte_rrc_table::HandoverPreparationInformation::encode_pdu` | `95->95` | `48->48` | `1->1` | `2->2` | `1->1` | `0->0` |
| `lte_rrc_auto::HandoverPreparationInformation::decode_pdu` | `172->172` | `16->16` | `3->3` | `3->3` | `9->9` | `0->0` |
| `lte_rrc_auto::HandoverPreparationInformation::encode_pdu` | `95->95` | `48->48` | `1->1` | `2->2` | `1->1` | `0->0` |

### `libvasn_simd.rlib` Multi-ISA Instruction Audit Delta
| ISA Target | Base Insns | Cand Insns | Delta |
| :--- | ---: | ---: | ---: |
| x86_64 AVX2+BMI2 | 2,005 | 2,015 | +10 (+0.5%) |
| aarch64 NEON | 1,078 | 1,078 | +0 (+0.0%) |
| aarch64 SVE (+sve) | 676 | 676 | +0 (+0.0%) |
| x86_64 AVX-512 (+avx512*) | 1,179 | 1,179 | +0 (+0.0%) |

#### Entry v2-#9 — 2026-12-25 — Compact Arena ABI & Unified 2-Table `evolve.py ab` (`8f169bc`)

- **Target**: All 35 canonical v2 benchmarks (24 LTE live-traffic replays across LTE-RRC UPER + Flattened S1AP/X2AP APER, `Pure Table` & `Auto-Unroll`, plus 11 `vasn-simd` microkernels × `AVX2+BMI2` & `SWAR`).
- **Hypothesis**: Eliminate arena write amplification and cache-line thrashing from oversized inline `AsnOpt<T>` wrappers on heavy optional/extension sub-structs (`RrcConnectionReconfigurationR8Ies` 18.9 KB, `UeEutraCapability` 6.6 KB, `BandParametersV1530` 320 B) via bottom-up `Option<&'a T>` auto-boxing (`>= 64 B`), 16 B niche wrappers (`BitSlice`/`OptBitSlice`/`OptSlice`/`OptStr`), inline `SmallBitString{8..64}`/`OptSmallBitString{8..64}`, 1 B `OptUnitFlag` with SWAR `unpack/pack_flag_run_{4,6,8}`, 2-pointer `(cur, end, base)` `BumpArena`, separate `root_sorted ++ ext_sorted` layout partitioning, `ext_tail_offset` contiguous `ptr::write_bytes` zero-fill, fused 18-bit APER `ProtocolIE-ID | Criticality` header writes, and UPER `StructLayoutFlags::{ALL_EXT_BYTE_TAG, CONTIGUOUS_EXT_FIELDS}` flat extension scanning.
- **Measurement Protocol**: Single authoritative `python3 benches/evolve.py ab --base-build /tmp/vasn_perf_deep --cand-build /tmp/vasn_compact_abi --passes 3 --rounds-per-pass 5` on `Intel(R) Xeon(R) CPU @ 2.00GHz` (`pin_cpu=3`, `aslr_off=True`, `align=64B`, alternating `[base, cand]`/`[cand, base]` with automatic `5×5` isolated confirmation retry on `> +2.0%` jitter). **Result: 35/35 PASS** (strictly 2 tables below).
- **Conformance Gate**: **PASS (5/5)**: `cargo test --workspace` (212/212 passed), `cargo clippy --workspace --all-targets -- -D warnings`, `qemu-aarch64` NEON (`19 + 27 + 31 = 77/77`), `qemu-aarch64` SVE (`31/31`), `tshark` adversarial oracle (`PASS`).
- **Decision**: **Keep**
- **Key Struct `size_of::<T>()` Compression & 4-ISA Audit**:
  - `RrcConnectionReconfigurationR8Ies`: `18,896 B -> 128 B` (**147.6×**); `DlDcchMessage`: `18,976 B -> 168 B` (**113.0×**); `UeEutraCapability`: `6,568 B -> 320 B` (**20.5×**); `BandParametersV1530`: `320 B -> 16 B` (**20.0×**); `RadioResourceConfigDedicated`: `6,496 B -> 424 B` (**15.3×**); `PhysicalConfigDedicated`: `5,248 B -> 1,712 B` (**3.07×**); `BandCombinationParametersR13`: `184 B -> 88 B` (**2.09×**).
  - `libvasn_simd.rlib` Multi-ISA ops: AVX2+BMI2 `2,015`, NEON `1,078`, SVE `676`, AVX-512 `1,179` (`+0.0%` delta across all 4 ISAs).

### Table 1. Performance (All 35 Benchmarks — 0 Omissions, Same-Core Alternating A/B)
| Benchmark | AvgB | AVX2 Dec (`Base -> Cand` ns, `Δ%`, Gbps) | AVX2 Enc (`Base -> Cand` ns, `Δ%`, Gbps) | SWAR `Dec / Enc Δ%` | `PeakArena` (`Base -> Cand`) | Gate |
| :--- | ---: | ---: | ---: | ---: | ---: | :---: |
| `urban_macro_lte_rrc_table` | 85.1 | `1,373.1 -> 1,313.8` (**-4.32%**, 0.52G) | `1,262.6 -> 1,144.8` (**-9.33%**, 0.59G) | `-4.02% / -3.11%` | `38.9 -> 10.3 KB` (3.78x) | PASS |
| `urban_macro_s1ap_table` | 1368.4 | `62,330.7 -> 56,501.1` (**-9.35%**, 0.19G) | `55,744.0 -> 49,532.5` (**-11.14%**, 0.22G) | `-6.68% / -9.15%` | `1312.6 -> 477.4 KB` (2.75x) | PASS |
| `urban_macro_x2ap_table` | 2471.0 | `114,235.6 -> 104,824.1` (**-8.24%**, 0.19G) | `101,533.4 -> 90,620.0` (**-10.75%**, 0.22G) | `-2.14% / -7.42%` | `1294.8 -> 459.6 KB` (2.82x) | PASS |
| `urban_macro_all_table` | 658.0 | `30,403.1 -> 28,943.5` (**-4.80%**, 0.18G) | `27,915.8 -> 25,100.4` (**-10.09%**, 0.21G) | `-8.21% / -11.12%` | `1312.6 -> 477.4 KB` (2.75x) | PASS |
| `urban_macro_lte_rrc_auto` | 85.1 | `397.2 -> 396.5` (**-0.18%**, 1.72G) | `379.6 -> 359.2` (**-5.36%**, 1.89G) | `-0.66% / -6.28%` | `38.9 -> 10.3 KB` (3.78x) | PASS |
| `urban_macro_s1ap_auto` | 1368.4 | `12,648.6 -> 10,886.5` (**-13.93%**, 1.01G) | `11,390.9 -> 9,016.9` (**-20.84%**, 1.21G) | `-12.74% / -18.86%` | `1312.6 -> 477.4 KB` (2.75x) | PASS |
| `urban_macro_x2ap_auto` | 2471.0 | `22,304.4 -> 19,792.5` (**-11.26%**, 1.00G) | `19,175.5 -> 15,919.5` (**-16.98%**, 1.24G) | `-11.14% / -16.03%` | `1294.8 -> 459.6 KB` (2.82x) | PASS |
| `urban_macro_all_auto` | 658.0 | `6,277.5 -> 5,468.8` (**-12.88%**, 0.96G) | `5,809.3 -> 4,588.8` (**-21.01%**, 1.15G) | `-11.99% / -21.81%` | `1312.6 -> 477.4 KB` (2.75x) | PASS |
| `high_mobility_lte_rrc_table` | 73.3 | `1,653.5 -> 1,585.9` (**-4.09%**, 0.37G) | `1,442.2 -> 1,408.1` (**-2.37%**, 0.42G) | `-3.73% / -2.30%` | `38.9 -> 10.3 KB` (3.78x) | PASS |
| `high_mobility_s1ap_table` | 1380.3 | `65,438.7 -> 58,571.2` (**-10.49%**, 0.19G) | `60,504.2 -> 51,835.2` (**-14.33%**, 0.21G) | `-8.28% / -12.69%` | `1312.6 -> 477.4 KB` (2.75x) | PASS |
| `high_mobility_x2ap_table` | 2449.7 | `115,651.5 -> 108,720.4` (**-5.99%**, 0.18G) | `102,681.1 -> 92,123.1` (**-10.28%**, 0.21G) | `-7.33% / -9.89%` | `1294.8 -> 459.6 KB` (2.82x) | PASS |
| `high_mobility_all_table` | 751.1 | `36,266.6 -> 31,866.3` (**-12.13%**, 0.19G) | `34,172.7 -> 28,926.0` (**-15.35%**, 0.21G) | `-9.66% / -17.38%` | `1312.6 -> 477.4 KB` (2.75x) | PASS |
| `high_mobility_lte_rrc_auto` | 73.3 | `471.4 -> 470.9` (**-0.10%**, 1.25G) | `460.6 -> 422.0` (**-8.38%**, 1.39G) | `-0.07% / -8.68%` | `38.9 -> 10.3 KB` (3.78x) | PASS |
| `high_mobility_s1ap_auto` | 1380.3 | `12,861.3 -> 11,138.0` (**-13.40%**, 0.99G) | `11,931.0 -> 9,229.0` (**-22.65%**, 1.20G) | `-10.64% / -18.45%` | `1312.6 -> 477.4 KB` (2.75x) | PASS |
| `high_mobility_x2ap_auto` | 2449.7 | `22,392.5 -> 19,085.7` (**-14.77%**, 1.03G) | `19,129.1 -> 16,056.3` (**-16.06%**, 1.22G) | `-10.04% / -13.61%` | `1294.8 -> 459.6 KB` (2.82x) | PASS |
| `high_mobility_all_auto` | 751.1 | `7,397.8 -> 6,166.6` (**-16.64%**, 0.97G) | `7,065.5 -> 5,489.6` (**-22.30%**, 1.09G) | `-11.02% / -18.62%` | `1312.6 -> 477.4 KB` (2.75x) | PASS |
| `endc_anchor_lte_rrc_table` | 94.2 | `1,387.8 -> 1,360.4` (**-1.98%**, 0.55G) | `1,225.1 -> 1,222.4` (**-0.22%**, 0.62G) | `-5.50% / -1.24%` | `38.9 -> 10.3 KB` (3.78x) | PASS |
| `endc_anchor_s1ap_table` | 1691.9 | `64,913.4 -> 58,583.6` (**-9.75%**, 0.23G) | `58,240.0 -> 50,730.6` (**-12.89%**, 0.27G) | `-5.84% / -9.17%` | `1329.2 -> 494.0 KB` (2.69x) | PASS |
| `endc_anchor_x2ap_table` | 2148 | `63,306.7 -> 57,763.1` (**-8.76%**, 0.30G) | `57,009.3 -> 50,095.6` (**-12.13%**, 0.34G) | `-7.17% / -8.37%` | `1307.8 -> 472.6 KB` (2.77x) | PASS |
| `endc_anchor_all_table` | 798.2 | `28,959.0 -> 26,855.1` (**-7.27%**, 0.24G) | `27,251.8 -> 23,534.0` (**-13.64%**, 0.27G) | `-8.57% / -15.27%` | `1329.2 -> 494.0 KB` (2.69x) | PASS |
| `endc_anchor_lte_rrc_auto` | 94.2 | `424.1 -> 424.9` (**+0.19%**, 1.77G) | `403.6 -> 389.1` (**-3.58%**, 1.94G) | `-0.67% / -4.60%` | `38.9 -> 10.3 KB` (3.78x) | PASS |
| `endc_anchor_s1ap_auto` | 1691.9 | `13,189.1 -> 11,272.9` (**-14.53%**, 1.20G) | `12,120.6 -> 9,759.8` (**-19.48%**, 1.39G) | `-10.52% / -18.39%` | `1329.2 -> 494.0 KB` (2.69x) | PASS |
| `endc_anchor_x2ap_auto` | 2148 | `13,185.0 -> 11,274.1` (**-14.49%**, 1.52G) | `10,807.1 -> 9,208.9` (**-14.79%**, 1.87G) | `-10.64% / -11.63%` | `1307.8 -> 472.6 KB` (2.77x) | PASS |
| `endc_anchor_all_auto` | 798.2 | `6,101.9 -> 5,340.7` (**-12.47%**, 1.20G) | `6,086.3 -> 4,615.7` (**-24.16%**, 1.38G) | `-12.26% / -19.96%` | `1329.2 -> 494.0 KB` (2.69x) | PASS |
| `simd_batch_int_32x8b_off0` | 32 | `11.93 -> 11.80` (**-1.13%**, 21.70G) | `12.54 -> 12.09` (**-3.59%**, 21.17G) | `-1.15% / -0.53%` | - | PASS |
| `simd_batch_int_32x8b_off5` | 33 | `27.37 -> 24.91` (**-9.00%**, 10.60G) | `34.14 -> 30.66` (**-10.17%**, 8.61G) | `-0.04% / +1.84%` | - | PASS |
| `simd_batch_int_32x10b_off0` | 40 | `17.40 -> 16.97` (**-2.45%**, 18.85G) | `14.74 -> 14.83` (**+0.61%**, 21.58G) | `+0.45% / +0.14%` | - | PASS |
| `simd_batch_int_32x10b_off5` | 41 | `39.68 -> 39.47` (**-0.54%**, 8.31G) | `35.94 -> 36.22` (**+0.78%**, 9.05G) | `-0.16% / +0.24%` | - | PASS |
| `simd_batch_int_32x12b_off0` | 48 | `14.65 -> 14.42` (**-1.56%**, 26.62G) | `14.51 -> 14.34` (**-1.16%**, 26.78G) | `-1.91% / +0.19%` | - | PASS |
| `simd_batch_int_32x12b_off5` | 49 | `29.65 -> 29.51` (**-0.47%**, 13.28G) | `36.12 -> 36.28` (**+0.44%**, 10.81G) | `-0.60% / +0.30%` | - | PASS |
| `simd_batch_int_32x16b_off0` | 64 | `13.00 -> 12.69` (**-2.44%**, 40.36G) | `12.38 -> 12.40` (**+0.17%**, 41.28G) | `-0.05% / -0.59%` | - | PASS |
| `simd_ioc_u16_32keys` | 64 | `3.17 -> 3.18` (**+0.25%**, 160.94G) | - | `-0.46% / -` | - | PASS |
| `simd_bit_copy_64b_unaligned` | 64 | `45.30 -> 45.45` (**+0.34%**, 11.26G) | - | `+0.23% / -` | - | PASS |
| `simd_char_str_printable_64b` | 64 | `5.72 -> 5.79` (**+1.23%**, 88.37G) | - | `-0.18% / -` | - | PASS |
| `simd_preamble_64b` | 64 | `8.49 -> 8.64` (**+1.78%**, 59.26G) | `323.87 -> 328.98` (**+1.58%**, 1.56G) | `-0.60% / -0.02%` | - | PASS |

### Table 2. Linked BIN Footprint Impact (`.text` / `.rodata` / Total)
| Artifact | Base `.text` | Cand `.text` | `.text` Δ | Base `.rodata` | Cand `.rodata` | `.rodata` Δ | Total Δ |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `lte_rrc_table (nm)` | 28,294 | 28,269 | `-25` (-0.09%) | 198,948 | 198,724 | `-224` (-0.11%) | **`-249 B` (-0.11%)** |
| `lte_rrc_auto (nm)` | 1,211,953 | 1,208,399 | `-3,554` (-0.29%) | 85,476 | 85,476 | `+0` (+0.00%) | **`-3,554 B` (-0.27%)** |
| `s1ap_table (nm)` | 15,420 | 15,289 | `-131` (-0.85%) | 38,968 | 38,936 | `-32` (-0.08%) | **`-163 B` (-0.30%)** |
| `s1ap_auto (nm)` | 132,003 | 129,367 | `-2,636` (-2.00%) | 30,816 | 30,784 | `-32` (-0.10%) | **`-2,668 B` (-1.64%)** |
| `x2ap_table (nm)` | 11,770 | 11,751 | `-19` (-0.16%) | 58,379 | 58,347 | `-32` (-0.05%) | **`-51 B` (-0.07%)** |
| `x2ap_auto (nm)` | 231,964 | 228,615 | `-3,349` (-1.44%) | 41,615 | 41,615 | `+0` (+0.00%) | **`-3,349 B` (-1.22%)** |
| `bench_table_avx2 (size -A)` | 717,256 | 718,216 | `+960` (+0.13%) | 342,908 | 342,724 | `-184` (-0.05%) | **`+776 B` (+0.07%)** |
| `bench_auto_avx2 (size -A)` | 2,337,352 | 2,327,816 | `-9,536` (-0.41%) | 220,388 | 220,172 | `-216` (-0.10%) | **`-9,752 B` (-0.38%)** |
| `bench_table_swar (size -A)` | 707,000 | 708,280 | `+1,280` (+0.18%) | 341,852 | 341,636 | `-216` (-0.06%) | **`+1,064 B` (+0.10%)** |
| `bench_auto_swar (size -A)` | 2,335,544 | 2,327,160 | `-8,384` (-0.36%) | 218,628 | 218,524 | `-104` (-0.05%) | **`-8,488 B` (-0.33%)** |

#### Entry v2-#10 — 2026-12-26 — UPER Two-Level `RegWindowContainer` & Layer 0 `TableVm`/`2E` Window Continuation (vs `v0.8.0` / `02e705d`)

- **Target**: All 35 canonical v2 benchmarks (24 LTE live-traffic replays across LTE-RRC UPER + Flattened S1AP/X2AP APER, `Pure Table` & `Auto-Unroll`, plus 11 `vasn-simd` microkernels × `AVX2+BMI2` & `SWAR`).
- **Hypothesis**: Close three `v2-#8` UPER window gaps (Layer 0: `TableVm` `SeqOfUnrolledNominalSlice` missed `decode_reg_window_struct_slice` asymmetry; 2E `tail_seq_of` mid-function `commit_window`/`snapshot_window` discontinuity; non-inlined `encode_reg_window_struct_slice`) and generalize single-layer leaf windows to two-level `RegWindowContainerPlan` containers (Layer 1: 1–2 mandatory/optional `RegWindowStruct` lists + generalized trailing `ColdOptOutlinePlan`, hoisting outer `snapshot_window`/`commit_window` and `(acc_w, acc_n)` outside outer `SEQUENCE OF` loops via 16 B dual-register `RegWinDecodeState` + monomorphized `encode_reg_window_container_slice`).
- **Measurement Protocol**: Single authoritative `python3 benches/evolve.py ab --base-build /tmp/vasn_v080_base --cand-build /tmp/vasn_regwin_cand` on `Intel(R) Xeon(R) Platinum 8581C CPU @ 2.10GHz` (`pin_cpu=3`, `aslr_off=True`, `align=64B`, alternating `3×5`). **Result: 35/35 PASS (`<= +2.0%`)**.
- **Conformance Gate**: **PASS (11/11 `scripts/gate.py full`)**: `release_manifest_check`, `workspace_clippy` (`-D warnings`), `workspace_test`, `desktop_frontend_build`, `desktop_frontend_vitest`, `desktop_backend_clippy`, `desktop_backend_custom_protocol`, `desktop_backend_test`, `qemu_aarch64_neon`, `qemu_aarch64_sve`, `tshark_differential`.
- **Decision**: **Keep**
- **ASM / Counter & Zero-Regression Notes**:
  - Inlining `__decode_in_window` into `decode_reg_window_container_slice` overflowed x86-64's 6 callee-saved registers (`BandParametersR11` stack accesses `60 -> 143`); switching to `#[inline(never)] __decode_in_window -> RegWinDecodeState` (`#[repr(C)]`, 16 B `rax:rdx`/`x0:x1` direct return, zero `sret`) cut `apple_flagship` data accesses `Dr+Dw` by `-8.6%`, `Ir` by `-2.00%`, and shrank `lte_rrc_auto` `.text` delta from `+1,347 B` to `+162 B`.
  - Uu `*_lte_rrc_auto` (`+1.1%..+1.9%` AVX2, `-0.35%..-1.78%` SWAR) verified by diff + Callgrind/Cachegrind: all Uu generated functions are byte-identical (`lte_rrc_table.rs`, `s1ap_*.rs`, `x2ap_*.rs` 100% byte-identical) and execute exact same `Ir` (`MeasObjectEutra` `831,312 == 831,312`, `RadioResourceConfigDedicated` `123,994 == 123,994`, `lte_reconfig_ca_scell` `-0.015%`, `lte_reconfig_init_drb` `-0.013%`); the `<2%` AVX2 wall-clock delta is pure L1i cache-set address placement (`I1mr` shift under `+64 B` `.text`).

### Table 1. Performance (All 35 Benchmarks — 0 Omissions, Same-Core Alternating A/B)
| Benchmark | AvgB | AVX2 Dec (`Base -> Cand` ns, `Δ%`, Gbps) | AVX2 Enc (`Base -> Cand` ns, `Δ%`, Gbps) | SWAR `Dec / Enc Δ%` | `PeakArena` (`Base -> Cand`) | Gate |
| :--- | ---: | ---: | ---: | ---: | ---: | :---: |
| `urban_macro_lte_rrc_table` | 85.1 | `711.8 -> 715.6` (**+0.55%**, 0.95G) | `664.3 -> 663.8` (**-0.09%**, 1.03G) | `-0.68% / -0.36%` | `10.3 -> 10.3 KB` (1.00x) | PASS |
| `urban_macro_s1ap_table` | 1368.4 | `29,467.5 -> 29,583.1` (**+0.39%**, 0.37G) | `29,130.3 -> 29,180.8` (**+0.17%**, 0.38G) | `-0.70% / -0.41%` | `477.4 -> 477.4 KB` (1.00x) | PASS |
| `urban_macro_x2ap_table` | 2471.0 | `54,629.8 -> 54,488.5` (**-0.26%**, 0.36G) | `52,995.6 -> 52,771.8` (**-0.42%**, 0.37G) | `+0.01% / -0.50%` | `459.6 -> 459.6 KB` (1.00x) | PASS |
| `urban_macro_all_table` | 658.0 | `14,746.8 -> 14,311.5` (**-2.95%**, 0.37G) | `14,357.8 -> 14,098.4` (**-1.81%**, 0.37G) | `-0.12% / +0.21%` | `477.4 -> 477.4 KB` (1.00x) | PASS |
| `urban_macro_lte_rrc_auto` | 85.1 | `256.4 -> 259.9` (**+1.37%**, 2.62G) | `232.8 -> 234.1` (**+0.57%**, 2.91G) | `+0.00% / -0.95%` | `10.3 -> 10.3 KB` (1.00x) | PASS |
| `urban_macro_s1ap_auto` | 1368.4 | `6,182.3 -> 5,894.7` (**-4.65%**, 1.86G) | `4,547.7 -> 4,166.2` (**-8.39%**, 2.63G) | `-3.10% / -8.76%` | `477.4 -> 477.4 KB` (1.00x) | PASS |
| `urban_macro_x2ap_auto` | 2471.0 | `10,713.5 -> 10,520.7` (**-1.80%**, 1.88G) | `8,001.7 -> 7,380.3` (**-7.77%**, 2.68G) | `-4.93% / -8.57%` | `459.6 -> 459.6 KB` (1.00x) | PASS |
| `urban_macro_all_auto` | 658.0 | `3,020.7 -> 2,903.2` (**-3.89%**, 1.81G) | `2,282.4 -> 2,134.2` (**-6.49%**, 2.47G) | `-3.52% / -9.04%` | `477.4 -> 477.4 KB` (1.00x) | PASS |
| `high_mobility_lte_rrc_table` | 73.3 | `844.9 -> 854.5` (**+1.14%**, 0.69G) | `785.9 -> 787.0` (**+0.14%**, 0.75G) | `-0.22% / +0.88%` | `10.3 -> 10.3 KB` (1.00x) | PASS |
| `high_mobility_s1ap_table` | 1380.3 | `30,001.5 -> 30,087.8` (**+0.29%**, 0.37G) | `29,628.3 -> 29,633.0` (**+0.02%**, 0.37G) | `+0.31% / +0.15%` | `477.4 -> 477.4 KB` (1.00x) | PASS |
| `high_mobility_x2ap_table` | 2449.7 | `54,152.0 -> 54,127.8` (**-0.04%**, 0.36G) | `52,338.8 -> 52,410.2` (**+0.14%**, 0.37G) | `+0.79% / +0.87%` | `459.6 -> 459.6 KB` (1.00x) | PASS |
| `high_mobility_all_table` | 751.1 | `16,463.6 -> 16,493.5` (**+0.18%**, 0.36G) | `16,191.1 -> 16,235.7` (**+0.28%**, 0.37G) | `+1.15% / +0.30%` | `477.4 -> 477.4 KB` (1.00x) | PASS |
| `high_mobility_lte_rrc_auto` | 73.3 | `292.7 -> 292.2` (**-0.17%**, 2.01G) | `263.1 -> 264.5` (**+0.55%**, 2.22G) | `-0.35% / -0.16%` | `10.3 -> 10.3 KB` (1.00x) | PASS |
| `high_mobility_s1ap_auto` | 1380.3 | `6,183.8 -> 5,942.5` (**-3.90%**, 1.86G) | `4,680.7 -> 4,287.0` (**-8.41%**, 2.58G) | `-2.70% / -8.19%` | `477.4 -> 477.4 KB` (1.00x) | PASS |
| `high_mobility_x2ap_auto` | 2449.7 | `11,126.3 -> 10,622.2` (**-4.53%**, 1.84G) | `7,922.0 -> 7,341.6` (**-7.33%**, 2.67G) | `-4.13% / -8.36%` | `459.6 -> 459.6 KB` (1.00x) | PASS |
| `high_mobility_all_auto` | 751.1 | `3,484.2 -> 3,349.2` (**-3.88%**, 1.79G) | `2,629.1 -> 2,435.2` (**-7.38%**, 2.47G) | `-4.45% / -8.24%` | `477.4 -> 477.4 KB` (1.00x) | PASS |
| `endc_anchor_lte_rrc_table` | 94.2 | `747.0 -> 740.0` (**-0.94%**, 1.02G) | `693.6 -> 691.4` (**-0.31%**, 1.09G) | `-0.41% / -0.23%` | `10.3 -> 10.3 KB` (1.00x) | PASS |
| `endc_anchor_s1ap_table` | 1691.9 | `30,628.7 -> 30,687.2` (**+0.19%**, 0.44G) | `29,999.7 -> 30,061.6` (**+0.21%**, 0.45G) | `-0.49% / +0.03%` | `494.0 -> 494.0 KB` (1.00x) | PASS |
| `endc_anchor_x2ap_table` | 2148 | `30,261.5 -> 30,345.9` (**+0.28%**, 0.57G) | `29,318.0 -> 29,295.6` (**-0.08%**, 0.59G) | `-0.16% / -0.11%` | `472.6 -> 472.6 KB` (1.00x) | PASS |
| `endc_anchor_all_table` | 798.2 | `13,866.7 -> 13,818.1` (**-0.35%**, 0.46G) | `13,536.0 -> 13,561.2` (**+0.19%**, 0.47G) | `+0.82% / +0.09%` | `494.0 -> 494.0 KB` (1.00x) | PASS |
| `endc_anchor_lte_rrc_auto` | 94.2 | `277.3 -> 271.7` (**-2.02%**, 2.77G) | `244.6 -> 249.2` (**+1.84%**, 3.03G) | `-1.78% / +0.67%` | `10.3 -> 10.3 KB` (1.00x) | PASS |
| `endc_anchor_s1ap_auto` | 1691.9 | `6,416.8 -> 6,092.6` (**-5.05%**, 2.22G) | `4,739.9 -> 4,342.4` (**-8.39%**, 3.12G) | `-3.29% / -8.02%` | `494.0 -> 494.0 KB` (1.00x) | PASS |
| `endc_anchor_x2ap_auto` | 2148 | `6,331.2 -> 6,009.2` (**-5.09%**, 2.86G) | `4,737.9 -> 4,274.9` (**-9.77%**, 4.02G) | `-3.57% / -8.18%` | `472.6 -> 472.6 KB` (1.00x) | PASS |
| `endc_anchor_all_auto` | 798.2 | `3,040.7 -> 2,844.2` (**-6.46%**, 2.25G) | `2,366.5 -> 2,099.5` (**-11.28%**, 3.04G) | `-2.61% / -6.82%` | `494.0 -> 494.0 KB` (1.00x) | PASS |
| `simd_batch_int_32x8b_off0` | 32 | `6.42 -> 6.29` (**-2.13%**, 40.72G) | `6.13 -> 6.01` (**-2.04%**, 42.63G) | `+0.78% / -0.70%` | - | PASS |
| `simd_batch_int_32x8b_off5` | 33 | `11.74 -> 11.68` (**-0.49%**, 22.59G) | `16.66 -> 16.28` (**-2.30%**, 16.22G) | `-0.62% / -1.02%` | - | PASS |
| `simd_batch_int_32x10b_off0` | 40 | `8.65 -> 8.79` (**+1.52%**, 36.42G) | `7.87 -> 7.82` (**-0.71%**, 40.94G) | `-0.97% / +1.30%` | - | PASS |
| `simd_batch_int_32x10b_off5` | 41 | `28.24 -> 28.17` (**-0.22%**, 11.64G) | `20.83 -> 20.77` (**-0.30%**, 15.79G) | `+0.46% / +0.19%` | - | PASS |
| `simd_batch_int_32x12b_off0` | 48 | `7.49 -> 7.49` (**-0.01%**, 51.27G) | `8.11 -> 7.92` (**-2.36%**, 48.48G) | `-0.12% / +0.12%` | - | PASS |
| `simd_batch_int_32x12b_off5` | 49 | `20.33 -> 19.97` (**-1.76%**, 19.62G) | `20.84 -> 20.85` (**+0.06%**, 18.80G) | `-0.23% / -0.92%` | - | PASS |
| `simd_batch_int_32x16b_off0` | 64 | `7.19 -> 7.13` (**-0.78%**, 71.82G) | `6.65 -> 6.49` (**-2.39%**, 78.84G) | `-0.39% / -0.50%` | - | PASS |
| `simd_ioc_u16_32keys` | 64 | `2.24 -> 2.21` (**-1.61%**, 232.17G) | - | `+0.63% / -` | - | PASS |
| `simd_bit_copy_64b_unaligned` | 64 | `25.28 -> 25.14` (**-0.52%**, 20.36G) | - | `-1.39% / -` | - | PASS |
| `simd_char_str_printable_64b` | 64 | `3.47 -> 3.45` (**-0.65%**, 148.32G) | - | `+0.42% / -` | - | PASS |
| `simd_preamble_64b` | 64 | `4.98 -> 4.96` (**-0.31%**, 103.17G) | `203.55 -> 202.07` (**-0.73%**, 2.53G) | `+0.66% / +0.11%` | - | PASS |

### Table 2. Linked BIN Footprint Impact (`.text` / `.rodata` / Total)
| Artifact | Base `.text` | Cand `.text` | `.text` Δ | Base `.rodata` | Cand `.rodata` | `.rodata` Δ | Total Δ |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `lte_rrc_table (nm)` | 28,269 | 28,269 | `+0` (+0.00%) | 198,724 | 198,724 | `+0` (+0.00%) | **`+0 B` (+0.00%)** |
| `lte_rrc_auto (nm)` | 1,208,399 | 1,208,561 | `+162` (+0.01%) | 85,476 | 85,476 | `+0` (+0.00%) | **`+162 B` (+0.01%)** |
| `s1ap_table (nm)` | 15,289 | 15,289 | `+0` (+0.00%) | 38,936 | 38,936 | `+0` (+0.00%) | **`+0 B` (+0.00%)** |
| `s1ap_auto (nm)` | 129,367 | 129,367 | `+0` (+0.00%) | 30,784 | 30,784 | `+0` (+0.00%) | **`+0 B` (+0.00%)** |
| `x2ap_table (nm)` | 11,751 | 11,751 | `+0` (+0.00%) | 58,347 | 58,347 | `+0` (+0.00%) | **`+0 B` (+0.00%)** |
| `x2ap_auto (nm)` | 228,615 | 228,615 | `+0` (+0.00%) | 41,615 | 41,615 | `+0` (+0.00%) | **`+0 B` (+0.00%)** |
| `bench_table_avx2 (size -A)` | 718,216 | 718,216 | `+0` (+0.00%) | 342,724 | 342,724 | `+0` (+0.00%) | **`+0 B` (+0.00%)** |
| `bench_auto_avx2 (size -A)` | 2,327,816 | 2,327,880 | `+64` (+0.00%) | 220,156 | 220,172 | `+16` (+0.01%) | **`+80 B` (+0.00%)** |
| `bench_table_swar (size -A)` | 708,280 | 708,280 | `+0` (+0.00%) | 341,636 | 341,636 | `+0` (+0.00%) | **`+0 B` (+0.00%)** |
| `bench_auto_swar (size -A)` | 2,327,160 | 2,327,160 | `+0` (+0.00%) | 218,508 | 218,524 | `+16` (+0.01%) | **`+16 B` (+0.00%)** |
