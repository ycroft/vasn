# Changelog

All notable user-visible changes to **vasn** (Compiler, SIMD Codec Runtime, Tracer CLI, and VASN Studio) are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and this repository uses **lockstep Semantic Versioning** across all Cargo crates and VASN Studio (`vX.Y.Z`).

## [Unreleased]

### Added
- **SIMD-First Auto-Unrolling & CLI Control**: Added global SIMD pattern recognition with a cold gain gate (`SimdAnalysisPass`) that automatically promotes qualifying types to `Unrolled` with gentle `#[inline]`, configurable via `.vasn-profile` (`simd_auto_unroll = true|false`) and `vasn-compiler-cli gen-rust --no-simd-auto-unroll`.
- **Cross-Layer `FixedBitWindow` (APER & UPER)**: Flattens 1..N nested mandatory, non-extensible, zero-preamble, fixed-width `SEQUENCE`/`SET` layers (up to depth 4) directly into parent 64-bit `bit_window` loads and stores.
- **2-Layer UPER `BatchStruct` SIMD**: Added `vasn_codec_uper::{decode,encode}_batch_fixed_struct` runtime primitives (reusing 6-ISA `batch_int` for `4|8|10|12|16`-bit strides and 6-ISA `bit_copy` tiled pre-shift + branchless `load_window_be` for general `1..=64`-bit strides) and 2-layer compiler lowering (`[seq_of, elem_seq]` atomic unrolling with `#[inline(always)] __from_bit_window`/`__to_bit_window`).
- **1-Layer `SparsePreamble` (APER & UPER)**: Added sparse optional-field jump dispatch (`leading_zeros()` loops for `8..=64` contiguous root `OPTIONAL`/`DEFAULT` fields and 6-ISA `vasn_simd::ops::preamble::extract_set_indices` for `> 64` fields, cold-gated at `root_cnt <= 24`), strictly disjoint from and composable with `FixedBitWindow` on the same struct.
- **Unified Built-in RRC Root Modules (`NR-RRC-Root.asn` & `LTE-RRC-Root.asn`)**: Added top-level `CHOICE` aggregation modules (`NR-RRC-Root-PDU` with 54 entries and `LTE-RRC-Root-PDU` with 74 entries) directly inside VASN Studio's built-in `nr-rrc` and `lte-rrc` protocol libraries covering all air-interface channels (Uu / MBS / NB-IoT / PC5 Sidelink / Discovery), Inter-Node transparent containers, secondary-decoded `OCTET STRING` / `CONTAINING` payloads (UE Capabilities, CellGroupConfig, SIBs, Preconf), and `*MAC-Input` security structures for one-shot `.rs` code generation; also emitted `#![recursion_limit = "256"]` in standalone generated crates to support deep 3GPP `nonCriticalExtension` chains (`UE-EUTRA-Capability`).

### Changed
- **2-Tier (`Table` / `Unrolled`) + SIMD-First Hybrid Compiler & IR v2**:
  - Replaced the legacy 3-tier (`Tier0`/`Tier1`/`Tier2`) unrolling planner with a 3-pass 2-Tier (`Table` vs `Unrolled`) + monotonic `UnrollReason` (`SIMD | HOT`) planner separating gentle `#[inline]` (pure `SIMD`) from aggressive `#[inline(always)]`, `#[cold]` extension outlining, OpenType `in_place` encoding, and UPER SROA (`HOT`).
  - Bumped `vasn-ir` binary layout contract to `IR_SCHEMA_VERSION = 2` (`UnrollTier::{Table, Unrolled}`).
  - Updated `.vasn-profile` (added `simd_auto_unroll`, removed obsolete `tier1_depth` and `tier1_budget`, updated `force_tier` to `table | unrolled`) and `vasn-compiler-cli gen-rust --force-tier table|unrolled`.
  - Updated VASN Studio's Compiler tab UI to the 2-Tier (`Table` / `Unrolled`) + SIMD Auto-Unroll configuration model.
- Simplified VASN Studio Trace & Compiler toolbars:
  - Replaced `APER` / `UPER` segmented toggles in both Trace and Compiler tabs with a unified extensible encoding-rule dropdown.
  - Removed redundant toolbar `Expand` / `Collapse` buttons from the Trace tab (kept `⊞` / `⊟` controls in the Protocol Tree pane header).
  - Renamed symmetric cross-tab actions to **Create Compile Project** (`创建编译工程`) in Trace tabs and **Open Trace** (`打开跟踪`) in Compiler tabs.
  - Unified Compiler tab **Recompile Schema** and **Generate Rust** toolbar buttons with the flat low-saturation theme button style across all 3 palettes (`Nordic`, `Warm`, `Swiss`) and removed duplicate action buttons from the ASN.1 Modules and Build Config headers.
- **Compiler Profile & CLI Simplification**:
  - Replaced `force_tier` / `--force-tier` with orthogonal `simd_auto_unroll` + `hot` + `unroll_all` / `--unroll-all` (CLI/bench blanket unroll escape hatch) and exposed `CodegenPlan::simd_matches()` metadata for tooling and inspection.
- **VASN Studio Compiler Workbench Redesign & Memory Policy Refinement**:
  - Added unified single-file `.vasn-profile.json` Build Profile presets persisted under `~/.vasn/profiles/` (directory configurable in Settings) and a 3-tab Build Profile panel (`Memory` / `Optimization` / `JSON`) with inline `(i)` guidance popovers, calm low-weight typography across all 6 themes, a 2/3 : 1/3 vertical left-column split, and 100%-height per-path capacity rules.
  - Refined memory storage policy across `vasn-compiler`, `vasn-compiler-cli` (`--storage static-hybrid=<N>`), and VASN Studio into two modes: **Full Memory Pool** (`pool`) vs **Static Hybrid** (`static_hybrid`), where manual per-path `pathCaps` take priority and non-extensible bounded lists with `1 <= SIZE UB <= autoStaticThreshold` auto-staticize to exact `FixedVec<T, UB>` while larger/unbounded/extensible lists fall back to `BumpArena` slices.
  - Added live dry-run **Type & Optimization Explorer** with reachable-type filtering, blocked-gate inspection, one-click `hot` / capacity-rule actions, pixel-exact ASN.1 source jump, and a member detail inspector.
  - Generalized the zero-dependency **Virtualized Code Viewer** (syntax highlighting, line numbers, search) to browse both **ASN.1 modules** (with on-demand `Edit Source` / `Done Editing` toggle) and **generated Rust output**, paired with a concise collapsible **Optimization Overview** strategy-count summary table.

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
