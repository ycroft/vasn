# `vasn` — Vectorized ASN.1 Codec Engineering & Architecture Guide (`AGENTS.md`)

> **Single Source of Truth for AI Agents and Contributors.**
> Read this entire document before proposing designs, modifying code, adding dependencies, or running optimizations.

---

## 0. 技术表达规范（Mandatory Technical Communication Standard）

与仓库所有者沟通技术方案、排查结论、性能分析和代码评审时，**必须**遵守以下 4 条规范：

1. **先结论、再背景、后细节（禁倒排查流水账）**
   - 首段用 1–3 句直接给结论（是什么 / 根因 / 改法）；进细节前先用 1 句交代涉及模块的职责与上下游，再按「数据/控制流 -> 关键分支 -> 文件与行号证据」由浅入深展开。
   - 复杂因果用编号步骤或短表，不写多层嵌套长句。

2. **大仓符号先亮身份，禁自造中文词**
   - 默认读者不记得仓内具体定义：首次提到非通用结构体、类型、宏或关键函数时，括号简注**职责与生命周期**（例：`SessionCtx`（单连接上下文，建链分配、断链释放））。
   - 保留源码真实英文符号名和路径，不把代码概念硬译成生造中文词。

3. **说清“谁对谁做了什么”，去工程黑话与 AI 腔**
   - **具体动词优先**：直接写“释放、覆盖、阻塞、漏判、提前返回”，不用“对 X 进行 Y 操作 / 存在 Z 缺失”等绕口名词化表达。
   - **禁掩盖动作的工程空话**：禁用“兜底、治理、闭环、收敛、穿透、协同”等模糊词，必须写清具体回退分支、释放动作或调用关系。
   - **去装饰句式**：禁宣布式开头（“先说清楚”“需要明确的是”“值得注意的是”）、禁“不是 A 而是 B / 不仅是 X 更是 Y”，结尾不写套话总结或强行拔高。

4. **事实与推测分离**
   - 源码证实的事实附路径/符号，未验证的推断显式标“推测/待确认”；未读到的分支或外部依赖直接说“未查到”，不脑补、不打圆场。

---

## 1. Project Mission & Non-Negotiable Principles

**`vasn`** (Vectorized ASN.1) is an ultra-high-performance ASN.1 compiler, codec, tracer, and bit-level desktop workbench written in **Rust**, engineered from the ground up to exploit **ARM `NEON` / `SVE`** and **x86 `SSE4.2` / `AVX2` / `AVX-512`** vector instructions (with a portable 64-bit `SWAR` fallback).

### Target Standards & Domain
- **ASN.1 Notation & Semantics**: ITU-T **X.680, X.681, X.682, X.683** — including full support for Information Object Classes (`CLASS`, `WITH SYNTAX`), Information Object Sets, Table Constraints & Component Relation Constraints (`({Set}{@field})`), and Parameterization (`ProtocolIE-Container { ... }`).
- **Primary Wireless Protocol Targets**: 3GPP **S1AP (TS 36.413)**, **LTE RRC (TS 36.331)**, and **NR RRC (TS 38.331)**.
- **Encoding Rules (Strict Scope)**: **APER (Aligned PER)** and **UPER (Unaligned PER)** per ITU-T **X.691**.
  - **No BER / CER / DER.**
  - Future extensibility must **never** impose runtime branches, trait-object indirection, or layout bloat on APER/UPER hot paths.

### Core Engineering Tenets
1. **Performance First (Duplication Tolerated)**: APER and UPER have fundamentally different bit-alignment semantics. Completely separate compilation spaces, table layouts, and codec engines are explicitly preferred over unified branch-heavy code.
2. **Design Governance Gate (Mandatory)**: The repository owner tightly controls architectural and performance details. **Never** start implementing a non-trivial subsystem, table layout, unrolling policy, SIMD operator API, or `unsafe` optimization without first presenting a concrete design proposal and getting explicit owner confirmation.
3. **Safe Rust First, Controlled `unsafe` Where Measurable**:
   - Prefer zero-cost safe Rust abstractions (const generics, upfront slice length validation, split slices).
   - `unsafe` is permitted on proven hot paths (SIMD intrinsics, padded-buffer unchecked bit loads, arena pointer bumps, compiler-verified unchecked table lookups) **only** when:
     1. Backed by measurable benchmark gains;
     2. Accompanied by a concise `// SAFETY:` invariant proof on every `unsafe` block;
     3. Wrapped behind a safe API boundary wherever zero-cost;
     4. Verified by unit/fuzz tests, `qemu-aarch64` cross-arch tests, and MIRI on scalar/SWAR paths.
4. **Documentation Integrity**: Preserve existing comments, spec clause citations (`X.691 §11.5`, etc.), and `// SAFETY:` notes unless directly invalidated by a change.

---

## 2. Workspace & Subsystem Architecture

`vasn` consists of **four main subsystems** built atop a thin, zero-dependency **shared core foundation (`core/`)**:

```text
vasn/
├── core/
│   ├── vasn-ir/           # no_std, 0-dep: #[repr(C)] static T/M tables, constraints, IOC dispatch IR
│   └── vasn-value/        # alloc, 0-dep: flat arena ValueTree + full BitSpan provenance
├── compiler/
│   ├── vasn-peg/          # 0-dep custom LL(1)+backtrack PEG engine (NO peg-rs / pest)
│   ├── vasn-compiler/     # Library: Lexer, X.680~X.683 AST, 2-phase WITH SYNTAX, hybrid planner, Rust/C backends
│   └── vasn-compiler-cli/ # CLI wrapper around vasn-compiler
├── codec/
│   ├── vasn-simd/         # no_std, 0-dep: compile-time SIMD dispatch & ASN.1/telecom vector operators
│   ├── vasn-codec-aper/   # no_std, 0-dep: dedicated APER runtime, table engine & BumpArena
│   └── vasn-codec-uper/   # no_std, 0-dep: dedicated UPER runtime, table engine & BumpArena
├── tracer/
│   ├── vasn-tracer/       # Library: in-memory compile + tracing decoder/encoder + VASN-JSON/XML/Value serializers
│   └── vasn-tracer-cli/   # CLI tool for rapid bitstream <-> JSON/XML/Value inspection & verification
├── vasn-desktop/          # Tauri v2 (Rust core calling compiler+tracer libs + Web bit-inspector frontend)
├── benches/               # Performance self-evolution harness & corpus benchmarks
├── tests/                 # Adversarial tshark differential tests & 3GPP S1AP/RRC conformance suites
└── docs/
    ├── spec-wiki/         # Clause-indexed ITU-T X.680~X.683 / X.691~X.693 LLM quick-reference wiki
    └── perf-ledger.md     # Hypothesis -> ASM/Metric delta -> Keep/Revert optimization log
```

### Hard Dependency Isolation Rules
- `codec/*` depends **ONLY** on `core/vasn-ir` (never `vasn-value`, never `compiler`, never `std` by default). Splitting `vasn-ir` and `vasn-value` into separate crates physically prevents Cargo feature unification from leaking `alloc`/tracing code into production `codec`.
- `compiler` produces `vasn-ir` both **in memory** (for `tracer` / `vasn-desktop`, without generating `.rs` files or invoking `rustc`) and **ahead-of-time** as generated static tables + unrolled source code (Rust backend first; C backend later).
- `tracer` and `vasn-desktop` depend on `vasn-ir`, `vasn-value`, and `vasn-compiler` (lib).

---

## 3. Compiler Architecture (`compiler/`)

### 3.1 Frontend: Zero-Copy Lexer + Custom `vasn-peg` + Two-Phase `WITH SYNTAX`
- **No third-party parser generators** (do not use `peg`, `pest`, `nom`, `lalrpop`, etc.).
- Build our own zero-dependency **`vasn-peg`** library combining:
  - **LL(1) first-set prediction fast path** (eliminates Packrat memoization overhead on deterministic productions);
  - **Cut operators & bounded backtracking** for genuinely ambiguous ASN.1 productions;
  - Declarative Rust combinators/macros that directly mirror ITU-T X.680~X.683 grammar rules for auditability.
- **Two-Phase Parsing for X.681 `WITH SYNTAX`**:
  1. **Phase 1 (Syntax -> CST/AST)**: Hand-written zero-copy Lexer + `vasn-peg` parses modules, imports/exports, type/value/class/object-set assignments. For `CLASS` object definitions whose grammar is defined by `WITH SYNTAX`, Phase 1 captures the balanced token slice (`RawSyntaxTokens`).
  2. **Phase 2 (Semantic, IOC & Parameterization Lowering)**: Resolves multi-file `IMPORTS`, monomorphizes X.683 parameterized templates (e.g., `ProtocolIE-Container { ... }`), dynamically compiles each `CLASS`'s `WITH SYNTAX` clause via `vasn-peg` to parse object/object-set definitions, resolves X.682 table & component-relation constraints, and lowers everything into flat, cache-friendly `vasn-ir` tables.

### 3.2 Backend: Separate APER/UPER Spaces & 4-Phase `Model -> Decide -> Lower -> Emit` Codegen
To balance **peak throughput** against **binary `.text` size & L1i cache hit rate**, `compiler` uses a strictly unidirectional **4-phase codegen pipeline (`Model -> Decide -> Lower -> Emit`)** across physically separate **APER** and **UPER** compilation spaces:

- **Canonical Terminology (`UnrollPolicy`, `ExecTier`, & Optional `--hot`)**:
  - **`SIMD`** refers strictly to hardware ISAs (`SWAR`, `SSE4.2`, `AVX2`, `AVX-512`, `NEON`, `SVE`) and domain vector operators (`BatchConstrainedInt`, `BatchBool`, `SimdSoaU16`, `BitWindowRun`, `UnalignedBitCopy`, `PreambleScan`, etc.) — used inside **both** the shared Table VM and `Unrolled` codecs, never as a codegen mode name.
  - **Per-type `ExecTier`**: Every reachable type lowers to **`ExecTier::TableVm`** (shared table engine + `.rodata` layout descriptors), **`ExecTier::ColdGen`** (non-table generated code without hot promotion), or **`ExecTier::Unrolled`** (specialized Rust codec with `UnrollReason::{AUTO, HOT}` bitflags).
  - **Build/CLI Policy (`--unroll=none|auto|all`, optional `--hot` / `.vasn-profile`, & configurable `CostModel`)**:
    - **Pure Table (`unroll = none`)**: 100% table-driven, minimal BIN & optimal L1i locality (still uses runtime SIMD operators inside the Table VM).
    - **Auto-Unroll (`unroll = auto`, default)**: Table-driven base + automatic heuristic unrolling (`UnrollReason::AUTO`) driven by validated `CostModel` thresholds.
    - **Optional User `--hot` (`unroll = none|auto` + `hot = ...`)**: Optional user-defined hot-path specialization (`UnrollReason::HOT`). Canonical performance baselines (`benches/`) evaluate strictly out-of-the-box **`table`** and **`auto`** tiers — never hand-written `hot` lists.
    - **Full-Unroll (`unroll = all`)**: Blanket unrolling across all reachable types (experimental / non-canonical).

- **4-Phase Codegen Pipeline (`compiler/vasn-compiler/src/codegen/`)**:
  - **Phase 1 (`model/`)**: Builds frozen Compact Arena ABI & `LogicalType` graph, bottom-up exact `#[repr(C)]` size computation with automatic `Option<&'a T>` arena boxing for optional/extension composites `>= 64 B`, separate `root_sorted ++ ext_sorted` alignment-descending layout sorting, Tarjan SCC cycle breaking, lifetime fixed-point, and opt-in APER 3GPP ProtocolIE flattening (`--flatten-protocol-ie`).
  - **Phase 2 (`decide/`)**: Runs SIMD/structural pattern recognition (`FixedBitWindow`, `BatchConstrainedInt`, `BatchBool`, `BatchStruct`, `SeqOfLoopBody`, `AutoChoice`/`RootEnvelope`, `SparsePreamble`, `SeqWindow` 2E + `SroaPlan`), optional `--hot` BFS propagation, order-independent `PromotionEdge` fixpoint over `ExecTier`, canonical disjoint `SeqRootSegment` streams, and mandatory `verify_decisions` checks, governed by 22 validated `CostModel` knobs (`decide/cost_model.rs`).
  - **Phase 3 (`lower/`)**: Lowers decisions into `TableImage` (`StructLayout`/`ChoiceLayout`/`IocTableLayout`/`BitWindowRun`/`FlatIe*`/`ext_tail_offset`), deduplicated `CustomOpTable`, `EmittedImpl` list, pruned `SCHEMA_IR` (`IR_SCHEMA_VERSION = 3`), and mandatory `verify_lowered` checks.
  - **Phase 4 (`rust_common/`, `rust_{aper,uper}/`)**: Pure renderers emitting `#![no_std]` zero-copy `__decode_into(dst: *mut Self)` / `decode_pdu -> Result<&'a mut Self, CodecError>` and `encode_pdu`.

#### Implemented Cross-Layer & Structural SIMD Passes (`codegen/decide/`)
1. **Cross-Layer `FixedBitWindow` (1..N layers, default max depth 4)**: Flattens mandatory, non-extensible, zero-preamble, non-recursive fixed-width child `SEQUENCE`/`SET`s directly into parent 64-bit `bit_window` loads/stores across APER & UPER (both Table VM `BitWindowRun` and Unrolled).
2. **2-Layer `BatchStruct` & `BatchBool` SIMD (UPER)**: Atomically unrolls `[seq_of, elem_seq]` fixed-width structs into `vasn_codec_uper::{decode,encode}_batch_fixed_struct` and accelerates `SEQUENCE OF BOOLEAN` (including single-`bool` wrapper structs) via 6-ISA `vasn_simd::ops::bit_bool`.
3. **1-Layer Sparse `PreambleScan` (APER & UPER)**: Detects contiguous `>= 8` root `OPTIONAL`/`DEFAULT` runs (strictly disjoint from `FixedBitWindow`, so both compose on the same struct) and emits `leading_zeros()` sparse jump loops (`8..=64` optional fields) or `vasn_simd::ops::preamble::extract_set_indices` (`> 64` optional fields).
4. **Loop-Body & Envelope Auto-Unroll (`P4 SeqOfLoopBody`, `P5 AutoChoice`, `P6 RootEnvelope`, & UPER `2A–2E` `SeqWindow`)**: Promotes `SEQUENCE OF` / APER `FlatSingleIeList` element structs (`<= 12` root fields, `depth <= 2`), compact PDU root envelopes, and small `CHOICE` cascades out of the Table VM, paired with direct `TableVm -> Unrolled` slice loops (`SeqOfUnrolledNominalSlice`), single-refill 2E register-window decoding, `ColdOptOutline` / `__encode_extensions_cold` cold-branch outlining, and SWAR `OptUnitFlag` run pack/unpack (`unpack_flag_run_{4,6,8}`).

---

## 4. Codec Runtime & SIMD Architecture (`codec/`)

### 4.1 Production Memory, Compact Arena ABI & Ownership Model (`no_std`, Zero `malloc`)
- Production `vasn-codec-aper` and `vasn-codec-uper` default to `#![no_std]` with **zero dynamic heap allocation (`Vec`/`String`/`Box` forbidden)** in generated high-performance business structs:
  - **Compact Arena ABI (`#[repr(C)]`, all-zero `None` invariant)**:
    - **Auto-Boxed Heavy Optional/Extension Composites**: Optional or extension sub-structs/choices with bottom-up `#[repr(C)]` size `>= 64 B` store an 8-byte `Option<&'a T>` allocated in `BumpArena` only when present, eliminating inline dead-space write amplification.
    - **16-Byte Null-Pointer Niche Wrappers**: Optional slices, strings, and bit strings use `OptSlice<'a, T>` (`#[repr(transparent)]` over `*const [T]`), `OptStr<'a>`, and `OptBitSlice<'a>` (16 B, sharing exact layout with 16 B compact `BitSlice<'a>`).
    - **Inline Fixed & Small Variable Bit/Octet Types**: Fixed-size `BIT STRING (SIZE(k))` (`k <= 128`) maps to `u8..u128`; small fixed `OCTET STRING (SIZE(n))` (`n <= 16`) maps to `[u8; n]`; non-extensible small variable `BIT STRING (SIZE(lb..ub), ub <= 64)` maps inline to `SmallBitString{8,16,32,64}` / `OptSmallBitString{8,16,32,64}`; single-variant optional unit enums map to 1-byte `OptUnitFlag<T>`.
    - **Partitioned Layout (`root_sorted ++ ext_sorted`)**: Root fields and extension fields are independently alignment-sorted (with `OptUnitFlag` grouped contiguously), keeping hot root fields packed in leading cache lines and extension tails contiguous for single `ptr::write_bytes` zero-fill (`ext_tail_offset`).
  - **Zero-Copy Borrowed Slices & 2-Pointer `BumpArena`**: Byte-aligned variable `OCTET STRING`, `BIT STRING`, and character strings borrow `&'a [u8]` directly from the input buffer; `BumpArena` uses a 2-pointer `(cur, end, base)` cursor for branchless O(1) bump and O(1) packet reset.
  - **Compiler-Configurable Variable Container Storage (`Pool` vs `StaticHybrid`)**: Variable-length `SEQUENCE OF` / `SET OF` / recursive IEs MUST NEVER use `Vec` and MUST NEVER blindly allocate static arrays using absurd 3GPP spec upper bounds (e.g., `maxProtocolIEs = 65535`). Instead, the compiler supports two modes recorded in `vasn-ir` via `StorageRepr` + `static_cap`:
    1. **`Pool` (`StoragePolicy::Pool`, Default)**: Every `SEQUENCE OF` / `SET OF` uses reusable `BumpArena` / fixed-block memory pool slices (`&'a [T]`, O(1) bump, O(1) reset between packets, zero `malloc`/`free`);
    2. **`StaticHybrid` (`StoragePolicy::StaticCap(max_inline_ub)` + `path_caps`)**: Combines two priority-ordered rules:
       - **Priority 1 — Manual per-path `path_caps`**: Explicitly configured type/field paths staticize to `FixedVec<T, cap>` (`len` + `[MaybeUninit<T>; cap]`) regardless of spec UB.
       - **Priority 2 — Auto-staticization threshold (`max_inline_ub`)**: Non-extensible bounded lists with `1 <= SIZE UB <= max_inline_ub` automatically staticize to `FixedVec<T, ub>` using their exact ASN.1 spec upper bound (`0` disables auto-threshold so only manual `path_caps` staticize); larger, unbounded, or extensible lists fall back cleanly to `BumpArena` pool slices.

### 4.2 SIMD ISA Dispatch Policy
- **Default: Compile-Time Static Dispatch (Zero Overhead)** via `#[cfg(target_arch)]` and `#[cfg(target_feature)]`:
  - **ARM64 (`aarch64`)**: `SVE` (compile-time feature / `core::arch::asm!`) -> `NEON` (stable default) -> `SWAR`;
  - **x86_64**: `AVX-512` (compile-time feature / `core::arch::asm!` where needed) -> `AVX2` -> `SSE4.2` (stable defaults) -> `SWAR`;
  - **Portable Fallback**: 64-bit `SWAR` (SIMD Within A Register) scalar kernels.
- Default stable Rust builds MUST compile cleanly on both `x86_64` and `aarch64` without requiring nightly; SVE and any unstable AVX-512 paths must be cleanly gated behind compile-time features or inline `core::arch::asm!`.
- **Optional Runtime Dispatch**: Permitted **only** at the top-level PDU entry point for general-purpose `tracer` / `vasn-desktop` binaries (never inside per-field or per-bit loops).

### 4.3 Planned Domain & ASN.1 SIMD Operator Library (`vasn-simd`)
1. **Sliding 64-bit Bit-Accumulator Kernel**: Refill-amortized bitstream reader/writer with a padded-buffer fast path that proves bounds upfront to eliminate per-field bounds checks inside inner loops.
2. **Batch $k$-bit Pack/Unpack (`SEQUENCE OF` Constrained Integers)**: Vectorized extraction/packing of 3/4/5/6/7/9/10/12/16-bit arrays (common in RRC measurement/cell/PRB lists) via NEON `vtbl`/`vshl`, SVE variable-width gather/shift, AVX2 `vpshufb`/`vpsrlvd`, and BMI2 `pext`/`pdep`.
3. **Unaligned Bit-Shift & Splice Bulk Copy**: Fast UPER non-byte-aligned `OCTET STRING` / `BIT STRING` copying across 16/32/64-byte lanes (`vextq_u8`+`vsriq_n_u8` / `vpalignr` / SVE `splice`).
4. **Preamble Bitmap Scanner**: Single-instruction `ctz` / `popcnt` / bitmask LUT dispatch for `OPTIONAL` / `DEFAULT` presence bitmaps and extension-addition bitmaps.
5. **S1AP `ProtocolIE-Container` Vectorized IE-ID Dispatch & Framing**: SIMD parallel comparison of 16-bit `ProtocolIE-ID`s + fast APER length-determinant decode & skip for unknown extensions.
6. **Restricted Character String Validator & Packer**: SIMD nibble-LUT range validation and 4-bit/7-bit packing/unpacking (`IA5String`, `PrintableString`, `NumericString`, `VisibleString`, `UTF8String`).

---

## 5. Tracer, `ValueTree` & Serialization Standards (`tracer/`)

- **Zero Impact on Production Codec & Ergonomics First**: `tracer` runs a dedicated **Tracing Decoder/Encoder** over in-memory `vasn-ir` tables compiled by `vasn-compiler`. Production `vasn-codec-*` paths use generated structs and contain zero tracing branches. Because `vasn-value` serves tracing/debugging/desktop inspection rather than line-rate business codecs, its public API prioritizes **ergonomics and clarity first** atop a clean flat arena + monotonic `BitSpanEntry` representation.
- **Full Bit-Level Provenance (`vasn-value`)**:
  - Every `ValueTree` node stores `type_id`, `member_id`, and exact `value_span: BitSpan { start_bit: u32, bit_len: u32 }`.
  - Structural overhead bits are explicitly recorded as typed span annotations: **Preamble optional bitmap bits**, **Extension marker bits**, **CHOICE index bits**, **Length determinant bits**, and **APER alignment padding bits**.
- **Supported Formats**:
  1. **`VASN-JSON v1`** (ITU-T X.697 JER-inspired + unambiguous lossless telecom extensions):
     - `SEQUENCE` -> JSON Object `{ "field": ... }`; `SEQUENCE OF` -> JSON Array `[...]`.
     - `CHOICE` -> single-key JSON Object `{ "alternativeName": value }`.
     - `OCTET STRING` -> hexadecimal string (e.g. `"0A1B2C"`).
     - `BIT STRING` -> explicit bit-length lossless representation (binary string `"010110"` for short/unaligned bitstrings, or `{ "hex": "...", "bitLen": N }` for long bitstrings; exact canonical rules documented in `docs/vasn-json-spec.md`).
     - `INTEGER` -> JSON Number when within IEEE-754 safe range `±(2^53 - 1)`; exact decimal string outside that range for lossless round-tripping.
     - `ENUMERATED` -> named identifier string for known values; `{ "$ext": N }` for unknown extension values.
     - `OPEN TYPE` -> inline decoded JSON object when resolved via IOC/Table constraint; `{ "$rawHex": "...", "$bitLen": N }` fallback for unknown IE IDs to guarantee 100% lossless re-encoding.
     - Optional `--with-spans` export attaching bit-offset provenance metadata.
  2. **XML**: ITU-T X.693 (XER) aligned.
  3. **ASN.1 Value Notation**: ITU-T X.680 aligned.

---

## 6. Desktop Client (`vasn-desktop/`)

- **Stack**: **Tauri v2** (Rust core directly embedding `vasn-compiler` + `vasn-tracer` libraries; Web frontend strictly isolated inside `vasn-desktop/`).
- **Core Capabilities**:
  - Compile & manage ASN.1 protocol workspaces (multi-module 3GPP S1AP / LTE RRC / NR RRC) directly in-app.
  - Decode/encode bitstreams to/from `VASN-JSON v1`, XML, and ASN.1 Value Notation.
  - **Bit-Level Inspector UX**:
    - Left protocol tree displays every member alongside its exact `[start_bit..end_bit]` range and bit length;
    - Synchronized virtualized **Hex + Binary Bit-Grid** view;
    - Bidirectional real-time mouse hover highlighting between Tree nodes, Bit-Grid cells, and Hex bytes, visually distinguishing **Value bits** vs **Preamble / Extension / CHOICE index / Length determinant / APER Alignment Padding** bits.

---

## 7. Third-Party Dependency Whitelist Policy

Keep the dependency tree minimal, auditable, and fast to compile:

| Scope | Policy |
| :--- | :--- |
| `vasn-ir`, `vasn-value`, `vasn-peg`, `vasn-simd`, `vasn-codec-aper`, `vasn-codec-uper`, `vasn-compiler` (core) | **Zero external runtime dependencies** (pure `core` / `alloc` / `std`). |
| `vasn-tracer`, `vasn-compiler-cli`, `vasn-tracer-cli` | Minimal, top-tier Rust ecosystem crates allowed only when justified (e.g., `clap`, `serde`, `serde_json`). |
| `dev-dependencies` (tests, fuzzers, benchmarks) | Well-known testing/benchmark crates allowed (e.g., `rand`, `criterion`). |
| `vasn-desktop` | Tauri v2 + minimal Web UI dependencies strictly isolated inside `vasn-desktop/`. |

Any crate outside these boundaries requires explicit approval from the repository owner before adding to `Cargo.toml`.

---

## 8. Standards Wiki, Adversarial Conformance Testing & Performance Self-Evolution

### 8.1 ITU-T Spec Knowledge Base (LLM Wiki)
- **Public Repository Copyright Rule**: Raw ITU-T PDFs (`X.680~X.683`, `X.691~X.693`) MUST NOT be committed to Git. Store them locally in gitignored `.specs/` via a reproducible fetch script.
- **Structured LLM Wiki (`docs/spec-wiki/`)**: Build a concise, clause-indexed Markdown reference covering exact X.680~X.683 syntax/IOC/constraint rules and X.691 APER/UPER formulas & edge cases **before** beginning `compiler` and `codec` implementation. Cite exact clause numbers in implementation comments and tests.

### 8.2 Adversarial Conformance Testing (`tshark`)
- Use `tshark` (Wireshark S1AP / LTE RRC / NR RRC dissectors) as an independent adversarial oracle:
  - **Forward differential test**: `vasn` encodes test/fuzz messages -> wrap in synthetic PCAP -> `tshark -V -T json` -> compare decoded field values and structure.
  - **Reverse differential test**: Real & synthetic 3GPP PCAPs decoded by both `tshark` and `vasn-tracer`.
  - **Canonical round-trip test**: `decode(bytes) -> encode() == bytes` (bit-for-bit identity for APER and UPER).
- **Unified Build, Desktop & Cross-Architecture Gate (`scripts/gate.py`)**:
  - `python3 scripts/gate.py fast` (enforced by `.githooks/pre-push` and as a pre-flight check before `benches/evolve.py ab --build-cand` / `run` / `baseline`): verifies lockstep manifests, workspace `clippy -D warnings`, `vasn-desktop` frontend build (`tsc --noEmit && vite build`), `vasn-desktop` backend `clippy -D warnings`, and `vasn-desktop` `--features custom-protocol` binary compilation (matching `scripts/start-desktop.sh`). Fail-closed: missing desktop system libs or `node_modules` aborts immediately instead of skipping.
  - `python3 scripts/gate.py full` (enforced by `benches/evolve.py` conformance gate and `scripts/release.py publish`): runs all `fast` checks plus `cargo test --workspace`, `vasn-desktop` Vitest + Rust backend tests, cross-compiled `aarch64-unknown-linux-gnu` tests under `qemu-aarch64` (`NEON` & `SVE`), and `tests/tshark_harness/verify_tshark.py`.
  - Disassembly inspection (`objdump` / `aarch64-linux-gnu-objdump`) for SIMD hot kernels.

### 8.3 Performance Self-Evolution Engineering
- Maintain a dedicated benchmark & telemetry suite under `benches/` and an optimization ledger at `docs/perf-ledger.md`.
- **Single Authoritative Reporting Standard (Strictly 2 Tables via `benches/evolve.py ab`)**:
  - Evaluate every optimization head-to-head against the previous accepted build via **same-core alternating interleaved A/B** (`[base, cand]` / `[cand, base]`) covering **100% of all 35 canonical benchmarks** (all 24 LTE live-traffic scenes/streams + 11 `vasn-simd` microkernels × both `AVX2+BMI2` and `SWAR`) with **zero omitted scenes or streams**.
  - Every final performance report outputs **strictly two tables only**:
    1. **Table 1 — Performance**: Every scene, stream, and SIMD kernel (`Base -> Cand ns`, `Δ%`, `Gbps`, `SWAR Δ%`, `PeakArena`, `Gate`);
    2. **Table 2 — Linked BIN Footprint**: All 6 generated modules (`nm`) and 4 linked binaries (`size -A`) (`.text`, `.rodata`, total delta).
  - Never split results across multiple competing baseline tables or diff snapshots collected on different host CPUs. Valgrind `callgrind`/`cachegrind` (`evolve.py inspect`) is strictly an internal diagnostic tool, never a separate baseline table.
- Every optimization iteration must record:
  1. **Hypothesis** (target bottleneck: bit-unpacking, L1i/L1d misses, Arena write amplification, branch mispredicts, IE-ID dispatch, etc.);
  2. **2-Table Same-Core A/B Result** (Table 1 full 35-benchmark performance + Table 2 BIN footprint; pre-flight `scripts/gate.py fast` passes before benchmarking);
  3. **Unified Full Gate (`python3 scripts/gate.py full`)**: 100% pass across workspace + `vasn-desktop` (Rust + Web + `custom-protocol`) + `clippy -D warnings` + `tshark` adversarial + `qemu-aarch64` (NEON & SVE) tests;
  4. **Decision**: Keep or Revert, with rationale logged in `docs/perf-ledger.md`.

---

## 9. Multi-Agent Orchestration & Adversarial Separation

Because `vasn` spans four complex subsystems, multiple ITU-T/3GPP standards, dual ISA SIMD backends, and an adversarial test harness, execution MUST follow a **Lead Orchestrator + Specialized Subagents** model:

### 9.1 Role of the Main Agent (Lead Orchestrator)
- Owns **architecture alignment with the repository owner**, cross-subsystem interface contracts (`vasn-ir`, `vasn-value`, operator traits), task decomposition, dependency scheduling, integration, and final verification gates.
- Avoids monolithic single-context implementation of large subsystems; delegates bounded, parallelizable implementation, research, auditing, and testing tasks to specialized subagents with crisp contracts and non-overlapping file ownership.
- Enforces the **Design Governance Gate**: escalates any non-trivial design/performance trade-off surfaced by a subagent back to the owner before committing to implementation.

### 9.2 Specialized Subagent Roster
| Subagent Role | Ownership & Mandate |
| :--- | :--- |
| **Spec Librarian (`spec-wiki`)** | Fetches local ITU-T X.680~X.683 / X.691~X.693 specs, distills clause-indexed `docs/spec-wiki/`, and audits spec edge cases on demand. |
| **Compiler / PEG Engineer** | Implements `vasn-peg`, zero-copy Lexer, X.680~X.683 AST, 2-phase `WITH SYNTAX`/IOC lowering, hybrid unrolling planner, and APER/UPER codegen backends. |
| **Codec / SIMD Engineer** | Implements `vasn-ir`, `vasn-simd` (NEON/SVE/SSE4.2/AVX2/AVX-512/SWAR), `vasn-codec-aper`, `vasn-codec-uper`, and `BumpArena`. |
| **Tracer / Desktop Engineer** | Implements `vasn-value`, tracing decoder/encoder, `VASN-JSON v1`/XML/Value serializers, CLI tools, and `vasn-desktop` (Tauri v2 bit-inspector). |
| **Adversarial Tester (`red-team` / `tshark`)** | **Strictly independent from implementing subagents.** Writes hostile boundary/extension/fuzz test cases, runs `tshark` bidirectional differential tests (S1AP / LTE RRC / NR RRC), executes `qemu-aarch64` verification, and actively tries to break spec conformance and `unsafe` invariants. |
| **Performance & ASM Auditor** | Runs `benches/`, inspects x86_64/aarch64 disassembly (`objdump`/`aarch64-linux-gnu-objdump`), tracks `.text`/`.rodata` & cache/branch counters, and drives the `docs/perf-ledger.md` self-evolution loop. |

### 9.3 Independence & Integration Rules
1. **No Self-Grading**: A subagent that implements a compiler pass, codec rule, or SIMD kernel MUST NOT be the sole author of its conformance/adversarial tests. An independent **Adversarial Tester** subagent verifies every milestone directly against `docs/spec-wiki/` and `tshark`.
2. **File-Ownership Partitioning**: Parallel write subagents must be assigned disjoint crate/file scopes by the orchestrator to avoid merge conflicts.
3. **Contract-First Handoffs**: Before spawning parallel subsystem subagents, lock the shared types/traits in `vasn-ir` / `vasn-value` and pass exact acceptance criteria and verification commands in each subagent prompt.

### 9.4 Concurrent Wave Scheduling & Dual Living Roadmaps (`docs/feature-roadmap.md` & `docs/perf-roadmap.md`)
- **Maximize Safe Concurrency**: Organize large multi-crate tasks into explicit dependency **Waves** with disjoint file ownership when subagents are used. Verification/audit passes run immediately after implementation completes.
- **Two Authoritative Living Roadmaps** (avoid proliferating separate state/baseline markdown files):
  - **`docs/feature-roadmap.md`**: Functional capability matrix, verification/conformance gate status, and feature evolution roadmap;
  - **`docs/perf-roadmap.md`**: Live 4G/5G performance panorama (`ns/msg`, `ns/B`, `Gbps`, `AVX2/SWAR`, minimal `.so` BIN) and speed-ROI-ordered optimization roadmap (paired with append-only `docs/perf-ledger.md`).

---

## 10. Planned Development Roadmap (Gated on Owner Confirmation)

- **Phase 0 (Current)**: Dev environment (`rustc`/stable, `clippy`, `rustfmt`, `aarch64` cross-compile + `qemu-aarch64`, `tshark`, Linux Tauri v2 desktop libs), GitHub workspace connection, and initial `AGENTS.md`.
- **Phase 1**: ITU-T X.680~X.683 & X.691~X.693 download script + `docs/spec-wiki/` LLM Knowledge Base + Cargo Workspace skeleton.
- **Phase 2**: `core/` (`vasn-ir`, `vasn-value`) + custom `vasn-peg` + `compiler` frontend (full X.680~X.683 + 3GPP S1AP / LTE RRC / NR RRC parsing & IOC lowering).
- **Phase 3**: `codec` (`vasn-simd`, `vasn-codec-aper`, `vasn-codec-uper`) + `compiler` hybrid APER/UPER Rust backend + `tracer` (`VASN-JSON v1`/XML/Value) + `tshark` adversarial conformance suite.
- **Phase 4**: `vasn-desktop` (Tauri v2 compile & bit-level trace workbench).
- **Phase 5**: Performance self-evolution loop (hot-path unroll tuning, NEON/SVE & SSE/AVX2/AVX-512 operator specialization, L1i/binary-size Pareto optimization) + future C backend.

---

## 11. Versioning, Changelog & Release Governance (Strict Human-in-the-Loop)

`vasn` uses **unified lockstep Semantic Versioning (`vX.Y.Z`)** across all 10 Cargo workspace crates and `vasn-desktop` (4 synchronized manifests: root `Cargo.toml`, `vasn-desktop/src-tauri/Cargo.toml`, `vasn-desktop/package.json`, and `vasn-desktop/src-tauri/tauri.conf.json`). Frontend code MUST read `__APP_VERSION__` (injected by Vite from `package.json`) and NEVER hardcode version literals.

### Mandatory AI Agent Rules
1. **Strict Separation of Development vs. Release**:
   - **During normal feature/fix development**: NEVER bump version numbers, NEVER run `scripts/release.py prepare` or `publish`, NEVER create git tags (`v*`), and NEVER create GitHub Releases on your own initiative.
   - Instead, append concise bullet points for user-visible changes under `## [Unreleased]` in `CHANGELOG.md` (categorized as `Added` / `Changed` / `Fixed` / `Performance`; skip trivial internal refactors).
2. **Explicit Owner Authorization Required for Releases**:
   - Releases are **strictly owner-initiated**. Only execute the release workflow when the repository owner explicitly instructs you to release (e.g., "release v0.2.1", "cut a minor release").
   - If `[Unreleased]` accumulates substantial changes, you may gently remind the owner, but MUST wait for explicit confirmation.
3. **Single Tooling Entry Point (`scripts/release.py`)**:
   - Never hand-edit version numbers in individual manifests. Always use `python3 scripts/release.py`:
     - `python3 scripts/release.py check` — verify all 4 manifests, frontend hygiene, and `CHANGELOG.md` (enforced by CI & `scripts/gate.py`).
     - `python3 scripts/release.py prepare <X.Y.Z|patch|minor|major>` — update manifests, lockfiles, and cut `[Unreleased]` locally without committing/tagging/pushing.
     - `python3 scripts/release.py publish` — enforces `python3 scripts/gate.py full` + remote GitHub Actions `ci.yml` green on `HEAD` before dry-run preview; pass `--confirm` ONLY after owner approval to tag `vX.Y.Z` and trigger `.github/workflows/release.yml` (which also runs a mandatory `test-gate` job before archiving Linux `x86_64-unknown-linux-gnu` CLI `.tar.gz` + Studio `.deb`, Windows `x86_64-pc-windows-msvc` CLI `.zip` + Studio `.msi`, and `SHA256SUMS.txt`).

