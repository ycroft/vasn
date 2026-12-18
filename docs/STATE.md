# `vasn` Global Orchestration State Board (`docs/STATE.md`)

> Maintained exclusively by the **Lead Orchestrator**.
> Tracks Phase/Wave DAG, concurrent subagent file ownership locks, frozen cross-module contracts, owner decision gates, and verification status.

---

## 1. Executive Status

| Field | Value |
| :--- | :--- |
| **Current Phase** | **Phase 2 COMPLETE** -> Ready for **Phase 3 Design Gate** (`vasn-simd`, `vasn-codec-aper`/`uper`, Hybrid Codegen, `vasn-tracer`) |
| **Active Wave** | **Phase 2 Wave 3** (`DONE — PASS`: 3-round independent red-team audit cleared all 8 defects) |
| **Last Updated** | 2026-12-18 |
| **Repository** | `github.com/ycroft/vasn` (`main`) |
| **Blocking Owner Decisions** | Phase 3 Design Gate (`vasn-simd` operator contracts, `BumpArena`/`FixedVec` ABI, APER/UPER table interpreter vs Tier 1/2 codegen, `vasn-tracer` architecture) |

---

## 2. Phase Roadmap & DAG

| Phase | Scope | Status | Gate |
| :--- | :--- | :--- | :--- |
| **Phase 0** | Rust/ARM64/QEMU/`tshark` env, GitHub binding, `AGENTS.md` | `DONE` | Verified (`32c217e`, `05ca21f`) |
| **Phase 1** | ITU-T X.680~X.683 / X.691~X.693 LLM Wiki + Workspace Skeleton + `tshark` Harness | `DONE` | Verified (`2fbf249`, Wave 2 audit PASS) |
| **Phase 2** | Frozen `vasn-ir` / `vasn-value` contracts + custom `vasn-peg` + `vasn-compiler` frontend (X.680~X.683 + S1AP/LTE-RRC/NR-RRC) | `DONE` | Wave 1 `DONE` + Wave 2 `DONE` + Wave 3 3-Round Independent Audit `PASS` |
| **Phase 3** | `vasn-simd` + `vasn-codec-aper` / `vasn-codec-uper` + Hybrid Backend + `tracer` + `tshark` adversarial suite | `NEXT (GATED)` | Requires owner design sign-off before coding |
| **Phase 4** | `vasn-desktop` (Tauri v2 bit-level trace workbench) | `PENDING` | Requires owner UI/IPC design sign-off |
| **Phase 5** | Performance self-evolution loop (`docs/perf-ledger.md`) + future C backend | `PENDING` | Continuous Pareto optimization |

---

## 3. Completed Phase 2 Wave Schedule & Audit Log

### Wave 1 — Core Foundation & 3GPP Corpus (ALL DONE)

| Task ID | Subagent Role | Status | Exclusive File / Directory Locks | Deliverable |
| :--- | :--- | :--- | :--- | :--- |
| `P2-W1-A` | `IR Core Engineer` (`rust-builder`) | `DONE` | `core/vasn-ir/**` | `#![no_std]` 0-dep hot/cold split IR (`AperTypeDesc` 32B, `UperTypeDesc` 32B, `MemberEntry` 16B, SoA `IocDispatchTable`, `StorageRepr`/`static_cap`, `DebugMeta`, `IrTables<'a>`, `IrValidator`) — 9/9 x86_64 & aarch64/qemu |
| `P2-W1-B` | `Value Arena Engineer` (`rust-builder`) | `DONE` | `core/vasn-value/**` | Ergonomics-first `#![no_std]`+`alloc` flat arena `ValueTree` + 16B monotonic `BitSpanEntry` + `NodeView`/`ValueBuilder`/O(log N) `find_bit` — 7/7 x86_64 & aarch64/qemu, 0 `unsafe`, 0 clippy warnings |
| `P2-W1-C` | `PEG Engine Engineer` (`rust-builder`) | `DONE` | `compiler/vasn-peg/**` | 0-dep `TokenCursor`, LL(1) + `cut` + `furthest_error` combinators/macros + `SyntaxProgram` VM (16/16 x86_64 & aarch64/qemu, 0 clippy warnings) |
| `P2-W1-D` | `3GPP Corpus Engineer` (`adversarial-tester`) | `DONE` | `scripts/fetch_3gpp_asn.sh`, `.specs/3gpp/**`, `tests/fixtures/**` | 21 Wireshark `v4.2.2` S1AP/LTE-RRC/NR-RRC `.asn` files (50,896 lines, gitignored) + self-authored X.680~X.683 & negative fixtures + 7-class 3GPP quirk inventory |

### Wave 2 — Compiler Pipeline (ALL DONE)

| Task ID | Subagent Role | Status | Exclusive File / Directory Locks | Deliverable |
| :--- | :--- | :--- | :--- | :--- |
| `P2-W2-A` | `Compiler Parser Engineer` (`rust-builder`) | `DONE` | `compiler/vasn-compiler/**` (`lexer.rs`, `ast.rs`, `parser/**`, `lib.rs`) | Zero-copy ASN.1 Lexer + full X.680~X.683 `vasn-peg` parser + balanced `WITH SYNTAX` capture — **21/21 real 3GPP files (50,896 lines) parsed**, 0 warnings |
| `P2-W2-B` | `Compiler Sema & CLI Engineer` (`rust-builder`) | `DONE` | `compiler/vasn-compiler/src/{lib.rs,sema/**}`, `compiler/vasn-compiler-cli/**` | Multi-module `IMPORTS`, const eval, X.683 monomorph, X.681 `WITH SYNTAX`, X.682 `@`/`@.` & `CONTAINING`, X.691 `§10.2`/`§10.3` -> APER/UPER `vasn-ir` + CLI (`check`/`stats`/`dump-ir`) — **S1AP (2345 types, 311 IOCs) + LTE-RRC (8511 types) + NR-RRC (9043 types) all `IrValidator: PASS`** |

### Wave 3 — Independent Adversarial 3GPP Gate (ALL DONE — PASS)

| Task ID | Subagent Role | Status | Scope | Deliverable |
| :--- | :--- | :--- | :--- | :--- |
| `P2-W3-A` | `Phase 2 Adversarial Auditor` (`spec-auditor`) | `DONE (PASS)` | 3-round read-only red-team audit across `vasn-ir`, `vasn-value`, `vasn-peg`, `vasn-compiler`, `vasn-compiler-cli`, and all 3 real 3GPP suites | Round 1 caught 7 real defects (incl. NR-RRC forward `CONTAINING`); Round 2 verified 7/7 + caught `CRITICAL-2b` (`monomorph.rs` env cache key); Round 3 independently verified `CRITICAL-2b` + 4 twists + 67/67 dual-arch tests -> **PASS** |

---

## 4. Frozen Cross-Module Contracts Registry

| Contract | Location | Status | Notes |
| :--- | :--- | :--- | :--- |
| Core dependency boundary | `AGENTS.md §2, §7` | `FROZEN` | `vasn-ir`, `vasn-value`, `vasn-peg`, `vasn-simd`, `vasn-codec-*`, `vasn-compiler` core = 0 external runtime deps |
| Encoding rule separation | `AGENTS.md §1, §3.2, §4` | `FROZEN` | APER and UPER have completely separate compilation spaces & codec crates |
| Generated struct storage policy | `AGENTS.md §4.1` | `FROZEN` | Inline scalars/byte arrays for small fixed BIT/OCTET STRING; zero `Vec`; compiler-configurable `Pool` vs user-capped `StaticCap` |
| `VASN-JSON v1` schema | `docs/vasn-json-spec.md` | `FROZEN (v1.0)` | Approved in Phase 2 Design Gate |
| `vasn-ir` T/M & IOC layout | `core/vasn-ir` | `FROZEN (v1)` | `AperTypeDesc` == 32B, `UperTypeDesc` == 32B, `MemberEntry` == 16B, SoA `IocDispatchTable`, `IrValidator` verified |
| `vasn-value` BitSpan arena | `core/vasn-value` | `FROZEN (v1)` | Ergonomics-first API atop flat arena + monotonic 16B `BitSpanEntry`, 0 `unsafe`, 7/7 dual-arch verified |

---

## 5. Verification & Gate Matrix (Phase 2 — ALL PASS)

| Gate | Command / Method | Status |
| :--- | :--- | :--- |
| `x86_64` Workspace Check, Test & Clippy | `cargo test --workspace && cargo clippy --workspace --all-targets -- -D warnings` | `PASS` (67/67 unit tests, 0 warnings) |
| `aarch64` Cross-Compile & QEMU Test | `cargo test --workspace --target aarch64-unknown-linux-gnu` | `PASS` (67/67 under `qemu-aarch64`, NEON active) |
| `vasn-ir` Layout `const assert` (`32B`/`16B`) & `#![no_std]` | `cargo test -p vasn-ir --all-features` + `cargo tree -p vasn-codec-aper -p vasn-codec-uper -e features` | `PASS` (0 `alloc` leak into `codec/*`) |
| Zero External Runtime Deps | `cargo metadata --format-version 1` | `PASS` (10 workspace crates, 0 external crates) |
| Real 3GPP S1AP / LTE RRC / NR RRC Full Compile | `vasn-compiler-cli check/stats/dump-ir .specs/3gpp/{s1ap,lte-rrc,nr-rrc}/*.asn` | `PASS` (21/21 files, 19,899 lowered types, 311 IOC sets, `IrValidator: PASS`) |
| Hostile X.680~X.683 Edge-Case & `tshark` Regression | 3-round independent `P2-W3-A` audit + `verify_tshark.py` | `PASS` (8/8 audit defects fixed & independently verified) |
| Git Hygiene (`.specs/` ignored) | `git status --short --ignored` | `PASS` (all ITU PDFs & 3GPP `.asn` strictly gitignored) |

---

## 6. Owner Decision Log

| Date | Decision | Outcome |
| :--- | :--- | :--- |
| 2026-12-17 | Phase 0 scope | Full Rust/ARM64/QEMU/`tshark` env + `vasn` project + push `AGENTS.md` |
| 2026-12-17 | Core foundation split | `core/` split into `vasn-ir` (`no_std`) & `vasn-value` (`alloc`) |
| 2026-12-17 | Compiler frontend | Zero-copy Lexer + custom `vasn-peg` (LL(1) fast path + cut/backtrack) + 2-phase `WITH SYNTAX` |
| 2026-12-17 | Backend & APER/UPER | Separate APER/UPER compilation spaces + 3-tier hybrid table/unrolling |
| 2026-12-17 | Codec memory & SIMD | Zero-copy `&'a [u8]` + `BumpArena` + compile-time static SIMD dispatch |
| 2026-12-17 | Tracer & JSON | Full bit-level provenance (value + overhead spans) + `VASN-JSON v1` + XER + X.680 Value |
| 2026-12-17 | Desktop client | Tauri v2 (Rust core + Web frontend isolated in `vasn-desktop/`) |
| 2026-12-17 | Dependencies & Wiki | Local gitignored PDFs + in-repo `docs/spec-wiki/`; zero runtime deps on core crates, minimal foundation crates allowed on `tracer`/CLI |
| 2026-12-17 | Orchestration | Concurrent multi-subagent Waves + independent adversarial testing + `docs/STATE.md` |
| 2026-12-17 | Phase 2 `vasn-ir` layout | Hot/cold physical split (`AperTypeDesc`/`UperTypeDesc` 32B, `MemberEntry` 16B) + dual-strategy SoA IOC (`DenseLut` + contiguous `&[u16]` SIMD + `&[i64]`) + pre-baked `unroll_tier`/`simd_op_hint`/`fixed_bit_width`/`storage_repr`/`static_cap` |
| 2026-12-17 | Generated struct storage | Inline scalars/byte arrays for small fixed BIT/OCTET STRING; zero `Vec`; compiler-configurable `Pool` (default) vs user-capped `StaticCap` (`FixedVec<T, CAP>`) |
| 2026-12-17 | `vasn-value` priority | Flat arena + monotonic `BitSpanEntry`, with **ergonomics first** (tracing/desktop only; business codec uses generated structs) |
| 2026-12-17 | `VASN-JSON v1` & 3GPP Gate | Freeze `docs/vasn-json-spec.md` v1.0; Phase 2 exit requires compiling real Wireshark `v4.2.2` S1AP + LTE RRC + NR RRC `.asn` into `vasn-ir` |
