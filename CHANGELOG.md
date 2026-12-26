# Changelog

All notable user-visible changes to **vasn** (Compiler, SIMD Codec Runtime, Tracer CLI, and VASN Studio) are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and this repository uses **lockstep Semantic Versioning** across all Cargo crates and VASN Studio (`vX.Y.Z`).

## [Unreleased]

<!-- Add upcoming user-visible changes below under Added / Changed / Fixed / Performance -->

## [0.8.1] - 2026-12-26

<!-- Add upcoming user-visible changes below under Added / Changed / Fixed / Performance -->

### Performance
- **UPER Two-Level `RegWindowContainer` & Layer 0 Window Continuation (`vasn-compiler`, `vasn-codec-uper`, `vasn-simd`)**:
  - Extended UPER register-window decode/encode (`2E`/`2C`) across two-level container boundaries and Layer 0 window continuation (`v2-#10`), accelerating S1AP/X2AP/All `Auto-Unroll` throughput by **-1.80%..-6.46%** on decode and **-6.49%..-11.28%** on encode (`x86_64 AVX2+BMI2`, 35/35 A/B PASS, `bench_auto_avx2` BIN `+80 B`).

### Changed
- **Compiler & Runtime Deduplication (`R1–R4`)**:
  - Unified Phase 2/4 register-window field classification and encode/decode emitters, consolidated shared table layout codegen into `rust_common/table_emit.rs`, and unified checked/trusted APER and UPER Table VM implementations via `<const TRUSTED: bool>` (`-1,886` lines net, 0-byte generated-code diff, shrinking linked benchmark binaries by **`-11.5 ~ -12.4 KB`**).

### Removed
- **Zero-Hit UPER `SROA` Pass & Workspace Dead Code**:
  - Removed the untriggered UPER `SROA` pass (`decide/sroa.rs`, `max_sroa_analysis_depth`, `max_sroa_wrapper_depth`), trimming validated `CostModel` thresholds from 22 to **20** across `vasn-compiler`, `.vasn-profile`, and VASN Studio's Cost Model tab.
  - Removed confirmed dead types, enum variants, functions, constants, and 98 unused EN/ZH i18n keys across `vasn-compiler`, `vasn-simd`, `vasn-codec-{aper,uper}`, `vasn-tracer`, and `vasn-desktop` (`-1,654` lines net, 0-byte generated-code & linked BIN diff).

## [0.8.0] - 2026-12-26

### Added
- **Unified Fail-Closed Build, Desktop & Release Gate (`scripts/gate.py`, `.githooks/pre-push`, `benches/evolve.py`, `scripts/release.py`, `.github/workflows/{ci,release}.yml`)**:
  - Added single-source-of-truth `scripts/gate.py` (`fast` 5-check compile/lint/desktop/`custom-protocol` gate and `full` 11-check test/desktop/aarch64/`tshark` gate) that fails closed whenever Linux Tauri desktop libraries or `vasn-desktop/node_modules` are missing.
  - Added versioned `.githooks/pre-push` (auto-enabled by `scripts/setup-dev-env.sh`, with `.agents/environment.json` now installing `--with-desktop` + `npm ci` by default) to block pushing broken workspace or desktop code.
  - Wired `scripts/gate.py fast` as a mandatory pre-flight check before `evolve.py ab --build-cand` / `run` / `baseline` and upgraded `evolve.py` conformance gating to `scripts/gate.py full`.
  - Hardened `scripts/release.py publish` to require `scripts/gate.py full` plus green GitHub Actions `ci.yml` on `HEAD`, added `--features custom-protocol` verification to `ci.yml`, and added a mandatory `test-gate` job in `release.yml` before packaging Linux/Windows release artifacts.

### Fixed
- **VASN Studio (`vasn-desktop`) Rust Backend Compilation**: Forwarded `arena_ref_opt_bytes` in `vasn-desktop/src-tauri/src/core/compiler.rs` (`CodegenProfile` and `ModelConfig`) after the Compact Arena ABI update so `start-desktop` and Tauri backend builds succeed cleanly.

### Changed
- **Compact Arena ABI for Generated Codecs (`vasn-simd`, `vasn-codec-{aper,uper}`, `vasn-compiler`)**:
  - Automatically boxes optional and extension sub-structs/`CHOICE`s with bottom-up `#[repr(C)]` size `>= 64 B` into 8-byte `Option<&'a T>` allocated in `BumpArena` only when present, eliminating inline dead-space write amplification.
  - Compacted `BitSlice<'a>` to 16 B (`ptr` + `len_bits` + `bit_offset`) and introduced 16 B null-pointer niche optional wrappers (`OptSlice<'a, T>`, `OptStr<'a>`, `OptBitSlice<'a>`), inline `SmallBitString{8,16,32,64}` / `OptSmallBitString{8,16,32,64}` for non-extensible variable `BIT STRING (SIZE(lb..ub), ub <= 64)`, and 1-byte `OptUnitFlag<T>` for single-variant optional unit enums with SWAR `unpack/pack_flag_run_{4,6,8}`.
  - Partitioned generated `#[repr(C)]` struct layouts into `root_sorted ++ ext_sorted` (grouping `OptUnitFlag` contiguously) with contiguous `ext_tail_offset` `ptr::write_bytes` zero-fill, upgraded `BumpArena` to a 2-pointer `(cur, end, base)` cursor, fused 18-bit APER `ProtocolIE-ID | Criticality` header writes, and added `StructLayoutFlags::{ALL_EXT_BYTE_TAG, CONTIGUOUS_EXT_FIELDS}` in `vasn-codec-uper` for flat contiguous extension scanning.
- **Unified Full-Coverage 2-Table A/B Benchmark Standard (`benches/evolve.py ab`)**:
  - Unified `evolve.py ab` (alias `ab-gate`) into the single authoritative same-core alternating A/B evaluator covering 100% of all 35 canonical benchmarks (24 LTE live-traffic replays + 11 `vasn-simd` microkernels × `AVX2+BMI2` and `SWAR`) with automatic `5×5` isolated back-to-back jitter confirmation, emitting strictly two tables (Table 1: Performance; Table 2: Linked BIN Footprint) while restricting Valgrind Callgrind/Cachegrind to diagnostic `evolve.py inspect`.
- **VASN Studio Standalone Cost Model Tab (`vasn-desktop`)**:
  - Moved the 22 advanced `CostModel` thresholds out of the inline Optimization accordion into a dedicated **Cost Model** (`成本模型`) tab placed immediately after **Optimization** (`展开优化`), displayed as a grouped, sticky-header aligned table (`Parameter | Default | Range | Value`) with customized-row highlights and per-row reset controls.

### Performance
- **Compact Arena ABI Same-Core A/B Gains vs `v0.7.0` (`8a0bda2`, 35/35 PASS, `x86_64 AVX2+BMI2` & `SWAR`)**:
  - **All-Interface Mixes (`Auto-Unroll`)**: `urban_macro_all_auto` Dec **-12.88%** / Enc **-21.01%** (SWAR `-11.99% / -21.81%`), `high_mobility_all_auto` Dec **-16.64%** / Enc **-22.30%**, `endc_anchor_all_auto` Dec **-12.47%** / Enc **-24.16%**.
  - **All-Interface Mixes (`Pure Table`)**: `urban_macro_all_table` Dec **-4.80%** / Enc **-10.09%**, `high_mobility_all_table` Dec **-12.13%** / Enc **-15.35%**, `endc_anchor_all_table` Dec **-7.27%** / Enc **-13.64%**.
  - **Memory & Linked BIN Footprint**: `PeakArena` shrinks **2.69×–3.78×** (`lte-rrc` `38.9 -> 10.3 KB`, `s1ap`/`all` `1,312.6 -> 477.4 KB`); all 6 generated modules shrink (`lte_rrc_auto -3,554 B`, `s1ap_auto -2,668 B`, `x2ap_auto -3,349 B`), shrinking `bench_auto_avx2` by **`-9,752 B` (`-0.38%`)** and `bench_auto_swar` by **`-8,488 B` (`-0.33%`)**.

## [0.7.0] - 2026-12-24

### Added
- **Automatic Structural Unrolling Passes (`P4`, `P5`, `P6`) & UPER Register-Window Optimizations**:
  - Added **P4 `SeqOfLoopBody`** automatic unrolling for `SEQUENCE OF` and APER `FlatSingleIeList` element structs (`<= 12` root fields, bounded inline child propagation `depth <= 2`) with direct `TableVm -> Unrolled` slice loops (`SeqOfUnrolledNominalSlice`) and `#[inline(never)]` code-size deduplication on heavy `AUTO` structs.
  - Added **P5 `AutoChoice` Cascade** and **P6 Bounded PDU `RootEnvelope`** automatic unrolling across both UPER and APER, promoting compact top-level PDU envelopes and `CHOICE` arms out of the Table VM without requiring user-written `--hot` lists.
  - Added UPER **`2A–2E`** unrolled codegen optimizations (`AsnOpt::write_flag_at` / `write_zero_enum_flag_at`, `all_opt_fast_skip`, 63-bit local encode accumulator `2C`, fused mandatory prefix decode `2D`, single-refill register-window decode `2E`), depth-2 `NestedLeaf` fusion, `ColdOptOutline` cold optional-branch outlining, `RegWindowStruct` `SEQUENCE OF` slice loops, and zero-jump-table `#[repr(C, u16)]` / `#[repr(u8)]` enum read/write fast paths (`fast_ext_enum` & `NonExtEnum`).
- **Expanded 22-Knob `CostModel` Across `.vasn-profile`, CLI, and VASN Studio**:
  - Extended validated `CostModel` from 10 to **22** heuristic thresholds covering P4 loop-body unrolling, P5/P6 `CHOICE` and PDU root-envelope propagation, and `AUTO` `#[inline(never)]` caps, synced end-to-end across `.vasn-profile` (`cost.*`), `vasn-compiler-cli gen-rust`, and VASN Studio's Optimization panel (backend DTO, JSON/text serialization, bounds validation, and EN/ZH UI controls).
- **Strict Performance Gating & Standard Dev Environment Tooling**:
  - Added standard Linux/WSL environment setup script (`scripts/setup_dev_env.sh` + `.agents/environment.json`).
  - Added 3-step top-down bottleneck analysis subcommands (`benches/evolve.py top` / `inspect`) and strict monotonic `benches/evolve.py ab-gate` combining 12 zero-noise Callgrind sentinels with 8 same-core interleaved wall-clock A/B checks.

### Changed
- **Canonical 35-Benchmark Table/Auto Baseline & Hardened Measurement Harness (`benches/`)**:
  - Removed non-canonical user-defined `guided` (`--hot`) profiles from the default benchmark suite (evaluating strictly out-of-the-box `table` and `auto` tiers across 35 LTE live-traffic + `vasn-simd` benchmarks) with zero-clone timing, 64 B buffer alignment, quiet-core pinning, ASLR disable, KVM steal filtering, and 3×7 interleaved measurement.
- **Phase 2 / Phase 4 Codegen Pipeline Refactoring**:
  - Hoisted `2A/2B/2C/2D` sequence optimization planning from Phase 4 emitters into Phase 2 (`decide/seq_opt.rs`), consolidated scattered heuristics into `CostModel`, and decomposed `decide/` and `emit_{seq,choice}_codec` into focused helper modules.

### Performance
- **5.66×–6.79× Out-of-the-Box `Auto-Unroll` Speedup on LTE Live-Traffic Corpus (`v0.6.0` clean baseline `8c64603` -> `v0.7.0`, `x86_64 AVX2+BMI2`)**:
  - **All-Interface Mix**: `urban_macro_all_auto` Dec `16,982 -> 2,766 ns` (**6.14×**, **`1.90 Gbps`**) / Enc `14,640 -> 2,736 ns` (**5.35×**, **`1.92 Gbps`**); `endc_anchor_all_auto` Dec **5.68×** (`2.21 Gbps`) / Enc **4.36×** (`1.96 Gbps`); `high_mobility_all_auto` Dec **5.66×** (`1.77 Gbps`) / Enc **4.33×** (`1.56 Gbps`).
  - **Per-Interface Throughput**: `urban_macro_lte_rrc_auto` reaches **`3.30 / 3.44 Gbps`** (Dec **2.53×** / Enc **2.10×**); `urban_macro_s1ap_auto` reaches **`1.92 / 1.91 Gbps`** (**6.24× / 5.21×**); `urban_macro_x2ap_auto` reaches **`1.99 / 2.54 Gbps`** (**6.47× / 6.79×**); Pure Table `urban_macro_all_table` Dec improves **1.27×**.
- **Low-Level Codec Runtime & Bitstream Micro-Optimizations (`vasn-simd`, `vasn-codec-{aper,uper}`)**:
  - Split `BitReader::read_bit(s)` fast/slow paths, enforced the `loaded_bits` invariant with `avail >= 9` refills and zero-push `refill_window_slow`, switched `BitWriter` to `bits_free` (`1..=64`) eliminating AVX2 register spills, streamlined `BitReader::align_to_octet`, simplified branchless `BumpArena::alloc_raw` alignment, and added short-bitstream `<= 8 B` register fast paths plus `BumpArena::alloc_uninit_bytes` + 6-ISA `copy_unaligned_bytes_uninit`.

## [0.6.0] - 2026-12-23

### Added
- **Configurable `CostModel` Across `.vasn-profile`, CLI, and VASN Studio**:
  - Centralized all 10 compiler optimization, cold-gate, inlining, and SROA thresholds into a validated `CostModel`, exposed via `.vasn-profile` (`cost.*`), `vasn-compiler-cli gen-rust`, and VASN Studio's Optimization panel with live dry-run preview.
- **Strict `--hot` Type Validation**:
  - Rejects unknown or unreachable `--hot` / `hot = ...` type names cleanly during Rust codegen across all `--unroll` policies while surfacing live warnings in VASN Studio's IR Explorer.
- **Multi-Root, API Export & ProtocolIE Flattening Workbench in VASN Studio**:
  - Removed synthetic `NR-RRC-Root.asn` and `LTE-RRC-Root.asn` modules (bumping built-in protocol seed version to 3 with automatic stale-file cleanup and excluding opaque `CONTAINING` edges from root-ranking heuristics).
  - Extended `BuildProfile` with `codegen.{roots, apiExport, flattenProtocolIe}` and upgraded Compiler Studio with a searchable multi-select `RootPickerModal`, binary API export (`roots` / `all`), and APER 3GPP ProtocolIE flattening controls.

### Changed
- **Explicit Entry Roots & Simplified `--api` Policy**:
  - Codegen now requires explicit root types (`CodegenError::EmptyRoots`), adds `.vasn-profile` `roots = ...` merged with CLI `--root`, and simplifies `ApiExportPolicy` / `--api` to `roots` (default) | `all`.
- **Unidirectional 4-Phase Codegen Pipeline (`Model -> Decide -> Lower -> Emit`) & IR Schema v3**:
  - Restructured `vasn-compiler` into four strictly unidirectional phases (`RuleIrView -> Model -> Decide -> Lower -> Emit`) with a 3-state `ExecTier::{TableVm, ColdGen, Unrolled}`, kind-typed `TypePlanKind`, canonical non-overlapping `SeqRootSegment` streams, generic order-independent `PromotionEdge` fixpoint, and mandatory Phase 2/3 verifiers (`verify_decisions` / `verify_lowered`).
  - Bumped `vasn-ir` to `IR_SCHEMA_VERSION = 3`, removing legacy `EmitMode`, `SimdOpHint`, and `ModuleId` fields, and removed obsolete Table VM `CustomCodecEntry` / `custom_codecs` scaffolding from `vasn-codec-aper` and `vasn-codec-uper`.
- **Performance Baseline v2 — LTE Live-Traffic + `vasn-simd` (`benches/`)**:
  - Replaced legacy 17-sample `benches/corpus/` with the 47-benchmark **v2 LTE Live-Traffic Baseline** (`3` busy-hour scenes × `4` replays × `3` production tiers `table`/`auto`/`guided` + `11` `vasn-simd` microkernels across `SWAR` and `AVX2+BMI2`), powered by SHA-256-cached 126-stream generation (`1 B..22,041 B`, Apple/Huawei/Xiaomi/Cat.4 profiles, full-depth recursive eNodeB containers, X.691 `>= 16 KiB` fragmentation).
  - Replaced hardcoded CLI build flags with 9 declarative `.vasn-profile` configs (`benches/profiles/{lte_rrc,s1ap,x2ap}_{table,auto,guided}.vasn-profile`, full 12-root LTE-RRC + flattened S1AP/X2AP) and split per-tier isolated benchmark binaries (`bench_tier_driver.rs` + `bench_simd_driver.rs`) to eliminate cross-tier `mod 32` uop-cache alignment interference.
  - Upgraded `benches/evolve.py` (`schema_version = 2`) and `benches/asm_profile.py` with `BumpArena` telemetry, `AVX2/SWAR` ratio reporting, 3-stack `guided` footprint guardrails (`<= +5.0%`), M5 `__decode_into` symbol profiling, `--allow-missing-aarch64`, and message-level `evolve.py drilldown` (`--outer-only`, `--compare`).

### Performance
- **Cross-Layer Table `BitWindowRun` & Branchless Table Header Fusion**:
  - Enabled cross-layer Table VM `BitWindowRun` across both APER and UPER with full APER/UPER Table parity.
  - Fused Table VM `ext_bit + preamble` header reads and writes branchlessly in both `vasn-codec-aper` and `vasn-codec-uper`.

### Fixed
- **Deterministic ProtocolIE Flattening Boxing Order**:
  - Evaluated `flatten_ie` Pass 5 boxing in bottom-up Tarjan SCC order so container boxing decisions are strictly independent of `TypeId` numbering.

## [0.5.0] - 2026-12-21

### Changed
- **Single Zero-Copy PDU Decode Entrypoint (`decode_pdu -> Result<&'a mut Self, CodecError>`)**:
  - Unified all generated UPER and APER codecs around a single high-performance `decode_pdu(bytes, arena) -> Result<&'a mut Self, CodecError>` entrypoint that decodes directly into `BumpArena` storage (allowing zero-copy read access as well as in-place mutation before `encode_pdu`), removing legacy by-value `decode` / `decode_with_key` wrappers.
- **Unified `#[repr(C)]` + `AsnOpt<T>` / `#[repr(C, u16)]` Memory Layout Across All `--unroll` Modes**:
  - Unified `Table` and `Unrolled` generated structs onto `#[repr(C)]` + `AsnOpt<T>` (retaining 8 B `Option<&'a T>` for APER `--flatten-protocol-ie` arena-ref fields) and all `CHOICE` / keyed `OpenType` enums onto `#[repr(C, u16)]` (`#[repr(u16)]` when fieldless), ensuring identical Rust field types regardless of `--unroll=none|auto|all`.

### Performance
- **Full-Chain Zero-`memcpy` In-Place Decoding (`__decode_into`)**:
  - Converted UPER and APER unrolled & table-driven codecs (`SEQUENCE`, `SparsePreamble`, cold extensions, `CHOICE`, `KeyedOpenType`, `StaticCapVec`, and arena slices via `__vasn_decode_slice_into`) to write directly into `dst: *mut Self` using new `vasn-simd` in-place primitives (`BumpArena::alloc_uninit_ptr`, `AsnOpt::{write_none_at, some_payload_ptr, mark_some_at, write_some_at}`, `FixedVec::{write_empty_at, elem_ptr_at, set_len_at}`).
  - Eliminated 100% of `>= 512 B` decode stack frames across all 1,779 NR-RRC, LTE-RRC, and S1AP decode functions in `bench_avx2` (max stack frame `81,920 B -> 440 B`), fixing all unrolled decode inversions (`NR CellGroupConfig` **3.71×**, `LTE RRCConnectionReconfiguration` **2.00×**, `NR UE-NR-Capability` **1.58×**) while shrinking `lte_uu_auto` / `nr_uu_auto` minimal stripped `.so` binaries by **-11.3% / -12.3%** (`-121 KB / -127 KB`).
- **Table Engine CGU Deduplication & On-Demand `flat_ie` Dead-Stripping**:
  - Removed cross-CGU `#[inline]` duplication on `fields_fast::{decode,encode}_field_trusted` and `{decode,encode}_fast_primitive` in `vasn-codec-uper` and `vasn-codec-aper` (`23.2 KB -> 7.1 KB` L1i footprint) and routed APER `--flatten-protocol-ie` hooks through opt-in `FlatIeOps` (`APER_FLAT_IE_OPS`), dead-stripping 100% of the `flat_ie` runtime engine (`-79 KB`) when flattening is disabled.
- **Compact `#[repr(u8/u16)]` Enums, 6-ISA `bit_bool`, and UPER `BatchBool`**:
  - Added 6-ISA (`SWAR`/`SSE4.2`/`AVX2`/`AVX-512`/`NEON`/`SVE`) `vasn_simd::ops::bit_bool` kernels (`unpack_bits_to_u8`, `pack_u8_to_bits`, `unpack_bits_to_opt_u8`, `pack_opt_u8_to_bits`) for bulk 1-bit <-> byte conversion.
  - Compacted non-extensible `ENUMERATED` codegen to adaptive `#[repr(u8)]` (`<= 256` roots) / `#[repr(u16)]` (`< 65,536`) with 0-bit single-variant enum shortcuts across both APER and UPER Table and Unrolled backends.
  - Added 6-ISA UPER **`BatchBool`** (`SEQUENCE OF BOOLEAN` and transparent 1-field `BOOLEAN` wrapper structs such as LTE `InterFreqBandInfo`/`InterRatBandInfo`) across both Table Engine and Unrolled codegen — verified via same-minute A/B against `P0-0` to accelerate `LTE UE-EUTRA-Capability` by **5.38× / 6.01×** (Pure Table), **1.98× / 2.08×** (Auto-Unroll), and **4.06× / 5.12×** (Hot-Guided, reaching `1.46 / 2.45 Gbps`), and `LTE Biz Mix` by **1.87× / 2.02×** (Pure Table) and **1.41× / 1.42×** (Hot-Guided).

## [0.4.0] - 2026-12-21

### Added
- **Opt-In 3GPP ProtocolIE Structural Flattening (`--flatten-protocol-ie` / `flatten_protocol_ie = true`)**:
  - Added structural APER flattening across L1-List (`SEQUENCE OF ProtocolIE-SingleContainer` -> `&'a [Item<'a>]`), L1-ChoiceExt (`choice-Extensions` promoted to sibling enum variants + `UnknownExt(RawProtocolIe<'a>)`), L2 containers (`ProtocolIE-Container` + 1-field outer wrapper collapsed into 1 flat `#[repr(C)]` struct with mandatory direct fields, optional `AsnOpt<T>` / `Option<&'a T>`, and trailing `unknown_ies`), L3 release-stable `Option<&'a FooExt<'a>>` (`RawExtContainer<'a>` for empty `{ ... }` sets), and top-level PDU envelopes (`InitiatingMessage` / `SuccessfulOutcome` / `UnsuccessfulOutcome` collapsed into 32 B enums, shrinking `S1apPdu` from 48 B to 40 B).
  - Enforces 3GPP `PRESENCE mandatory` (`CodecError::MissingMandatoryIe`), rejects duplicate IE IDs (`CodecError::DuplicateIe`), decodes in `O(1)` via a declaration-order sequential cursor fast path (with linear / 6-ISA `find_u16_sorted` fallback), and encodes strictly in canonical ASN.1 declaration order (3GPP TS 36.413 §9.3.0 / TS 38.413 §9.4.0).
  - Across S1AP/X2AP/NGAP: eliminates 100% of `ProtocolExtensionField*` and legacy `APER_IOC_TABLES`, reduces S1AP `.rodata` by 24.7%, stripped `.so` by 3.5%, `rustc -O3` compile time by 40.6%, and accelerates S1AP decode by 1.19×–1.96× and encode by 1.11×–2.11×.
- **Public Encode/Decode API Allowlist (`--api-roots-only`, `--api <TypeName>`)**:
  - Added `ApiExportPolicy` (`All` / `RootsOnly` / `Explicit`) in `vasn-compiler`, `.vasn-profile` (`api = roots | all | ...`), and `vasn-compiler-cli gen-rust` to emit public `decode_pdu`/`encode_pdu` entrypoints only for chosen root/allowlisted types, trimming generated source size and compile time.

### Changed
- **Orthogonal Codegen Mode Naming (`--unroll=none|auto|all` + `--hot`)**:
  - Unified compiler, CLI, `.vasn-profile`, and documentation around orthogonal `UnrollPolicy` (`none` = Pure Table, `auto` = Auto-Unroll default, `all` = Full Unroll) composed with explicit `--hot` / `hot = ...` hot-path specialization (`EmitMode::{Table, Unrolled}`, `UnrollReason::{AUTO, HOT}`), reserving `SIMD` strictly for hardware ISAs and vectorized operators.
- **Modularized Core Codec & Compiler Submodules**:
  - Split oversized runtime and codegen files (`vasn-codec-aper`, `vasn-codec-uper`, `vasn-compiler`, and `codegen_e2e`) into focused submodules with byte-identical generated code.

### Performance
- **True Pure Table Engine & Fast Table VM (`Stage 1` + `Stage 3A` + `Stage 3B`)**:
  - Replaced legacy per-type generated fallback codecs with a unified `#[repr(C)]` Table Engine supporting `ext_count > 0` (`[[ ... ]]` extension groups), `#[repr(C, u16)]` `CHOICE`, `KeyedOpenType` (`IocTableLayout`), `FastExtEnum`, zero-`Drop` `AsnOpt`, pruned `.rodata` IR, zero-relocation custom dispatch, inline primitive micro-ops, `BitWindowRun`, `SeqOfTableStruct`, and `BatchConstrainedInt` — shrinking minimal stripped `.so` footprints by **84%–87%** while beating prior unrolled baselines.
  - Optimized APER `KeyedOpenType` hot path with zero-`dyn` in-place encoding, padded sub-readers, and direct `NestedSeq` dispatch.

## [0.3.0] - 2026-12-20

### Added
- **SIMD-First Auto-Unrolling & Cross-Layer Vectorized Passes**:
  - Added global SIMD pattern recognition with a cold gain gate (`SimdAnalysisPass`) that automatically promotes qualifying types to `Unrolled` with gentle `#[inline]`, configurable via `.vasn-profile` (`simd_auto_unroll = true|false`) and `vasn-compiler-cli gen-rust --no-simd-auto-unroll`.
  - **Cross-Layer `FixedBitWindow` (APER & UPER)**: Flattens 1..N nested mandatory, non-extensible, zero-preamble, fixed-width `SEQUENCE`/`SET` layers (up to depth 4) directly into parent 64-bit `bit_window` loads and stores.
  - **2-Layer UPER `BatchStruct` SIMD**: Added `vasn_codec_uper::{decode,encode}_batch_fixed_struct` runtime primitives (reusing 6-ISA `batch_int` for `4|8|10|12|16`-bit strides and 6-ISA `bit_copy` tiled pre-shift + branchless `load_window_be` for general `1..=64`-bit strides) and 2-layer compiler lowering (`[seq_of, elem_seq]` atomic unrolling with `#[inline(always)] __from_bit_window`/`__to_bit_window`).
  - **1-Layer `SparsePreamble` (APER & UPER)**: Added sparse optional-field jump dispatch (`leading_zeros()` loops for `8..=64` contiguous root `OPTIONAL`/`DEFAULT` fields and 6-ISA `vasn_simd::ops::preamble::extract_set_indices` for `> 64` fields, cold-gated at `root_cnt <= 24`), strictly disjoint from and composable with `FixedBitWindow` on the same struct.
- **Unified Built-in RRC Root Modules (`NR-RRC-Root.asn` & `LTE-RRC-Root.asn`)**:
  - Added top-level `CHOICE` aggregation modules (`NR-RRC-Root-PDU` with 54 branches and `LTE-RRC-Root-PDU` with 74 branches) inside VASN Studio's built-in `nr-rrc` and `lte-rrc` protocol libraries covering all air-interface channels (Uu / MBS / NB-IoT / PC5 Sidelink / Discovery), Inter-Node transparent containers, secondary-decoded `OCTET STRING` / `CONTAINING` payloads (UE Capabilities, `CellGroupConfig`, SIBs, Sidelink Preconfiguration), and `*MAC-Input` security structures for one-shot `.rs` code generation.
  - Automatically emitted `#![recursion_limit = "256"]` in standalone generated crates to support deep 3GPP `nonCriticalExtension` chains (`UE-EUTRA-Capability`).

### Changed
- **2-Tier (`Table` / `Unrolled`) + SIMD-First Hybrid Compiler, IR v2 & Orthogonal Profiles**:
  - Replaced the legacy 3-tier (`Tier0`/`Tier1`/`Tier2`) unrolling planner with a 3-pass 2-Tier (`Table` vs `Unrolled`) + monotonic `UnrollReason` (`SIMD | HOT`) planner separating gentle `#[inline]` (pure `SIMD`) from aggressive `#[inline(always)]`, `#[cold]` extension outlining, OpenType `in_place` encoding, and UPER SROA (`HOT`).
  - Bumped `vasn-ir` binary layout contract to `IR_SCHEMA_VERSION = 2` (`UnrollTier::{Table, Unrolled}`) and exposed `CodegenPlan::simd_matches()` metadata for tooling and inspection.
  - Simplified `.vasn-profile` and `vasn-compiler-cli gen-rust` by replacing legacy `tier1_*` / `force_tier` options with orthogonal `simd_auto_unroll`, `hot` / `hot_depth`, and `--unroll-all` (CLI/bench blanket unroll escape hatch).
- **Refined Two-Mode Memory Storage Policy (`Pool` vs `StaticHybrid`)**:
  - Refined variable-length container storage across `vasn-compiler`, `vasn-compiler-cli` (`--storage static-hybrid=<N>`), and VASN Studio into **Full Memory Pool** (`pool`) vs **Static Hybrid** (`static_hybrid`), where explicit per-path `pathCaps` take highest priority, non-extensible bounded lists with `1 <= SIZE UB <= autoStaticThreshold` auto-staticize to exact `FixedVec<T, UB>`, and larger/unbounded/extensible lists fall back to `BumpArena` slices.
- **VASN Studio Compiler Workbench Redesign & Toolbar Simplification**:
  - Added unified single-file `.vasn-profile.json` Build Profile presets persisted under `~/.vasn/profiles/` (directory configurable in Settings) and a 3-tab Build Profile panel (`Memory` / `Optimization` / `JSON`) with inline `(i)` guidance popovers, calm low-weight typography across all 6 themes, a 2/3 : 1/3 vertical left-column split, and 100%-height per-path capacity rules.
  - Added live dry-run **Type & Optimization Explorer** with reachable-type filtering, blocked-gate inspection, one-click `hot` / capacity-rule actions, pixel-exact ASN.1 source jump, and a member detail inspector.
  - Generalized the zero-dependency **Virtualized Code Viewer** (syntax highlighting, line numbers, search) to browse both **ASN.1 modules** (with on-demand `Edit Source` / `Done Editing` toggle) and **generated Rust output**, paired with a concise collapsible **Optimization Overview** strategy-count summary table.
  - Simplified Trace & Compiler toolbars with a unified encoding-rule dropdown, symmetric cross-tab actions (`Create Compile Project` / `Open Trace`), unified low-saturation button styling across all 3 palettes (`Nordic`, `Warm`, `Swiss`), and removal of duplicate header controls.

## [0.2.0] - 2026-12-19

### Added
- **Bit-Level Failed-Bitstream Diagnostics & Unified Strict / Tolerant Mode** across `vasn-value`, `vasn-tracer`, `vasn-tracer-cli` (`--tolerant`, `--diagnose`), and VASN Studio:
  - Preserves partial decoded trees, in-place `ERR` / `WARN` nodes, exact ASN.1 call stacks, ITU-T X.691 clause citations, Expected vs. Actual diagnostics, clickable Bit Context Microscope, and unconsumed trailing bytes on decode failure.
  - Unified `Strict` (default) vs. `Tolerant` switch that isolates damaged bounded containers (`OpenType`, extension additions, `CONTAINING`), non-zero alignment/trailing padding, and extra trailing bytes uniformly as `Warning`s, with one-click tolerant retry.
- **VASN Studio Multi-Tab Workbench & Protocol Library**:
  - Tabbed Trace & Compiler workbench with resizable split panes, cold-start Welcome guide, and persisted `~/.vasn/` user store (`protocols/builtin`, `protocols/custom`, `streams/`, `config.json`).
  - Pre-seeded 3GPP Rel-17 (V17.5.0) built-in protocols (`S1AP`, `NGAP`, `X2AP`, `XnAP`, `LTE RRC`, `NR RRC`) and Wireshark-verified `.hex` signaling streams, plus custom protocol management and `Save Stream…` (`Ctrl+S`).
  - Three flat low-saturation color palettes (**Nordic Slate**, **Warm Graphite**, **Monochrome Swiss**) × Light/Dark modes, EN/ZH language switching, and flat geometric A1 VASN application icons.
- **Unified Lockstep Versioning & Automated GitHub Releases**:
  - Added `scripts/release.py` (`check`, `prepare`, `publish`, `notes`), GitHub Actions CI & tag-triggered binary release workflows archiving Linux `x86_64-unknown-linux-gnu` (CLI `.tar.gz` + Studio `.deb`) and Windows `x86_64-pc-windows-msvc` (CLI `.zip` + Studio `.msi`) with `SHA256SUMS.txt`.

### Changed
- Replaced bit/byte selection background fills and contrast filters in VASN Studio's Bitstream Grid with a clean, high-contrast continuous dashed selection frame (`is-selected-bit` / `is-selected-byte`) so all 6 X.691 semantic role colors remain crisp and unobstructed across all 6 themes.
- Eliminated hardcoded frontend version literals in VASN Studio by injecting `package.json` version at build time via `__APP_VERSION__`.

## [0.1.0] - 2026-12-18

### Added
- Initial `vasn` monorepo architecture:
  - `core/`: zero-dependency `#![no_std]` `vasn-ir` static T/M & IOC tables and `vasn-value` flat arena `ValueTree` with atomic bit-span provenance.
  - `compiler/`: custom LL(1)+backtracking `vasn-peg` engine, ITU-T X.680–X.683 parser with 2-phase `WITH SYNTAX` & IOC lowering, and 3-tier hybrid APER/UPER Rust code generator (`vasn-compiler`, `vasn-compiler-cli`).
  - `codec/`: 6-ISA vectorized operators (`SWAR`, `SSE4.2`, `AVX2`, `AVX-512`, `NEON`, `SVE` in `vasn-simd`) and dedicated `#![no_std]` zero-`malloc` `vasn-codec-aper` & `vasn-codec-uper` runtimes.
  - `tracer/`: in-memory APER/UPER tracing codec with `VASN-JSON v1`, XER XML, and ASN.1 Value serializers (`vasn-tracer`, `vasn-tracer-cli`).
  - `vasn-desktop/`: Tauri v2 VASN Studio workbench with synchronized Protocol Tree, Hex + Bit-Grid, and X.691 Bit Provenance Inspector.
  - Conformance suite verified against Wireshark (`tshark`) and `benches/evolve.py` performance self-evolution harness.
