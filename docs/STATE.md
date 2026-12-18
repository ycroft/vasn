# `vasn` Global Orchestration State Board (`docs/STATE.md`)

> Maintained exclusively by the **Lead Orchestrator**.
> Tracks Phase/Wave DAG, concurrent subagent file ownership locks, frozen cross-module contracts, owner decision gates, and verification status.

---

## 1. Executive Status

| Field | Value |
| :--- | :--- |
| **Current Phase** | **Phase 5 (Performance Self-Evolution Engineering & Tracks A–D) COMPLETE** (`PASS`) |
| **Active Wave** | **Phase 5 Wave 4** (`DONE — PASS`: 2-round independent red-team & 6-ISA ASM audit cleared 0 CRITICAL, 1 HIGH + 2 MEDIUM + 1 LOW remediated) |
| **Last Updated** | 2026-12-18 |
| **Repository** | `github.com/ycroft/vasn` (`main`) |
| **Deferred / Next Gates** | C backend intentionally paused per owner directive; continuous performance evolution available anytime via `benches/evolve.py` + reusable `vasn-perf-evolve` skill |

---

## 2. Phase Roadmap & DAG

| Phase | Scope | Status | Gate |
| :--- | :--- | :--- | :--- |
| **Phase 0** | Rust/ARM64/QEMU/`tshark` env, GitHub binding, `AGENTS.md` | `DONE` | Verified (`32c217e`, `05ca21f`) |
| **Phase 1** | ITU-T X.680~X.683 / X.691~X.693 LLM Wiki + Workspace Skeleton + `tshark` Harness | `DONE` | Verified (`2fbf249`, Wave 2 audit PASS) |
| **Phase 2** | Frozen `vasn-ir` / `vasn-value` contracts + custom `vasn-peg` + `vasn-compiler` frontend (X.680~X.683 + S1AP/LTE-RRC/NR-RRC) | `DONE` | Verified (`4ba794f`, Wave 3 3-round audit PASS) |
| **Phase 3** | `vasn-simd` + `vasn-codec-aper` / `vasn-codec-uper` + Hybrid Rust Backend + `vasn-tracer` + `tshark 4.2.2` dual-engine gate + Entry #0 baseline | `DONE` | Verified (`be3e106`, Wave 4 2-round audit PASS) |
| **Phase 4** | `vasn-desktop` (Tauri v2 + Vite/React 19 bit-level trace & compiler workbench + EN/中文 + Light default + hardened `vasn_web_bridge`) + English `README.md` | `DONE` | Verified (`6b4dbd5`, `e7063a5`, Live QA + 2-round audit PASS) |
| **Phase 5** | Performance self-evolution engineering (`benches/evolve.py` + `asm_profile.py` + `vasn-perf-evolve` skill) + Tracks A–D (`docs/perf-ledger.md` Entries #1–#5) | `DONE` | Verified (Waves 1–4 `DONE`, 2-round independent red-team & 6-ISA ASM audit `PASS`) |
| **Phase 5b (Deferred)** | Future C language codegen backend (`gen-c`) | `PAUSED` | On hold per owner instruction |

---

## 3. Completed Phase 5 Wave Schedule & Cumulative Gains

### Wave 1 — Self-Evolution Harness & Entry #1 Extended Baseline (`DONE`)
- Upgraded `benches/bench_driver.rs` to **42 bit-exact verified benchmarks** (11-round median/p5/p95/IQR anti-jitter, 186B `>=128B` OpenType S1AP, S1AP/RRC multi-message L1i mixes, 11 SIMD microkernels).
- Built zero-dep `benches/asm_profile.py` (deep x86_64 stack-frame / callee-push / size profiler + 4-ISA `libvasn_simd.rlib` instruction audit) and `benches/evolve.py` (`baseline` / `run` tiered Pareto Judge / `compare` / `append-ledger`), plus `benches/EVOLVE_PROTOCOL.md` and reusable skill `vasn-perf-evolve`.

### Waves 2–3 — Four Isolated Hypothesis-Driven Optimization Tracks (`ALL KEEP`)

| Track | Ledger | Commit | Core Change | Verified Quantitative Impact (AVX2+BMI2) |
| :--- | :--- | :--- | :--- | :--- |
| **Track A** | Entry #2 | `366cb9c` | `#[inline(never)] encode_open_type_dyn` + zero 128B `predictor.clone()` + omit dead IR tables when `tier0==0` | `s1ap_t0` `.T` **-78.3%** (`3.49 MB -> 756.6 KB`), `s1ap_hybrid` `.T` **-77.7%**, `s1ap_t1/t2` `.rodata` **-88.7%**, `s1ap_35b_hybrid.enc` **-15.9%** |
| **Track B** | Entry #3 | `1e57b06` | Targeted Tier 2 UPER encode inlining + cold `CHOICE` extension/escaping outlining -> zero-frame `BitWriter` SROA | `nr_t2::encode_pdu` `878 -> 448 B`, stack `56 -> 0 B`, **-48.0%** (`12.83 -> 6.67 ns`); `lte_t2.enc` stack `64 -> 0 B`, **-75.9%** (`17.60 -> 4.24 ns`, `>235 Mpps`) |
| **Track C** | Entry #4 | `4f145bd` | 6-ISA `k=10` + unaligned pre-shift/post-splice + zero-overhang `k=12` + `MaybeUninit` decode + `u8` `batch_int` | `mini_batch_32x10b_t2` Dec **-53.7%** (`129.9 -> 60.2 ns`) / Enc **-50.8%..-55.7%**; `rrc_mix_t2` Dec **-35.1%** / Enc **-48.0%..-52.6%**; `32x10b_off0` **-80%**; 4-ISA SIMD insns `+66%..+96%`, `+0.0%` footprint |
| **Track D** | Entry #5 | `4428a18` | Eliminate redundant double IOC lookup + O(1) register-returning `load_refill_word` + byte-aligned APER fast paths & inline `<128B` OpenType / `N<=8` fixed octets | `s1ap_35b_hybrid` Dec **-36.1%** (`227.0 ns`, `4.41 Mpps`) / Enc **-51.2%** (`82.8 ns`, `12.08 Mpps`); `s1ap_186b_hybrid` Dec **-42.7%** / Enc **-59.1%** (`5.37 Gbps`); `nr_ulccch_6b_t2` Dec **-55.2%** (`14.2 ns`, `70.2 Mpps`); `mini_fast_ctrl_2b_t2` Dec **-46.1%** (`5.89 ns`) |

### Wave 4 — Independent Red-Team & 6-ISA ASM Audit (`DONE — PASS`)
- `P5-W4-A` (`spec-auditor`, 2 rounds): Audited every new `unsafe` block across `bitstream.rs`, all 6 ISAs of `batch_int.rs`, and `vasn-codec-{aper,uper}` (`0 CRITICAL` defects); ran 14/14 cross-arch suites including SVE VL sweep `128b..2048b`; caught & verified remediation of `H1` (`BitReader::new_with_depth` across fragmented Open Types & UPER/extension sub-readers), `M1`/`M2` (`evolve.py` & `perf-ledger.md` GFM/summary fixes), and `L1` (`.gitignore`).

---

## 4. Verification & Gate Matrix (Phases 0–5 — ALL PASS)

| Gate | Command / Method | Status |
| :--- | :--- | :--- |
| Core 8-Crate Zero-Dep & `#![no_std]` Isolation | `cargo metadata` / `cargo tree` | `PASS` (0 external runtime/build deps on all 8 core crates; 0 `alloc` leak in `codec/*`) |
| 6-ISA Cross-Arch Conformance (`SWAR`/`SSE4.2`/`AVX2+BMI2`/`AVX-512`/`NEON`/`SVE 128b..2048b`) | `cargo test` + `clippy -D warnings` + `qemu-aarch64` NEON & SVE multi-VL + `AVX-512` clippy | `PASS` (134/134 x86_64 + 50/50 ARM64 NEON + SVE 5-VL sweep + 0 warnings) |
| `tshark 4.2.2` Adversarial Differential & `vasn-desktop` | `verify_tshark.py` + `vasn-desktop` Rust (`14/14`) & Vitest (`17/17`) | `PASS` |
| Self-Evolution Ledger & Independent Audit | `docs/perf-ledger.md` Entries #0–#5 + `P5-W4-A` Round 2 | `PASS` |
