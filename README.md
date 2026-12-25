# VASN — Vectorized ASN.1 Compiler, SIMD Codec & Bit-Level Workbench

**VASN** (*Vectorized ASN.1*) is a performance-first **ASN.1 APER & UPER** (ITU-T X.691) compiler, SIMD-accelerated codec runtime, in-memory tracer, and desktop bit-level inspector written in Rust.

Designed for 3GPP wireless control-plane protocols (**S1AP**, **LTE RRC**, **NR RRC**), VASN covers **ITU-T X.680–X.683** (including `CLASS` / `WITH SYNTAX`, table & component-relation constraints, and parameterization) and targets extreme throughput across **ARM (`NEON` / `SVE`)** and **x86 (`SSE4.2` / `AVX2+BMI2` / `AVX-512`)** with portable 64-bit `SWAR` fallbacks.

---

## Architecture

VASN is organized into a zero-dependency shared core and four subsystems:

| Subsystem | Crates / Directory | Role | Runtime Dependencies |
| :--- | :--- | :--- | :--- |
| **Core** | `core/vasn-ir`, `core/vasn-value` | Cache-compact `#![no_std]` IR tables (`AperTypeDesc`/`UperTypeDesc` 32B, `MemberEntry` 16B, SoA `IocDispatchTable`) & flat-arena `ValueTree` with monotonic 16B `BitSpanEntry` provenance | **0 external deps** |
| **Compiler** | `compiler/vasn-peg`, `compiler/vasn-compiler`, `compiler/vasn-compiler-cli` | Custom LL(1)+cut PEG engine + dynamic `SyntaxProgram` VM for X.681 `WITH SYNTAX`, full X.680–X.683 semantic lowering, and orthogonal **`Table` / `Unrolled`** APER/UPER Rust backend (`gen-rust`) | **0 external deps** |
| **Codec** | `codec/vasn-simd`, `codec/vasn-codec-aper`, `codec/vasn-codec-uper` | `#![no_std]` zero-alloc Compact Arena ABI runtime (2-ptr `BumpArena`, `FixedVec<T, CAP>`, `AsnOpt<T>`, 16B niche `BitSlice`/`OptBitSlice`/`OptSlice`/`OptStr`, inline `SmallBitString{8..64}`, 1B `OptUnitFlag<T>`, 128B `OpenTypeLenPredictor`, 64-bit sliding `BitReader`/`BitWriter`), 7 domain SIMD ops × 6 ISAs, and physically isolated APER / UPER engines | **0 external deps** |
| **Tracer** | `tracer/vasn-tracer`, `tracer/vasn-tracer-cli` | In-memory APER/UPER tracing decoder & encoder (no AOT compilation required) with lossless bidirectional **VASN-JSON v1** (`--format json-spans`), **X.693 XER XML**, and **X.680 ASN.1 Value Notation** | `serde`, `serde_json`, `clap` |
| **Desktop** | `vasn-desktop/` *(excluded from root workspace)* | **VASN Studio** (Tauri v2 + Vite/React 19/TypeScript): synchronized virtualized Protocol Tree ↔ Hex ↔ Binary Bit-Grid with O(1) hover highlighting across 11 `SpanRole` types, bidirectional payload re-encoding, Compiler Studio, Light/Dark themes & EN/中文 UI | Isolated inside `vasn-desktop/` |

### Key Performance & Codegen Highlights

- **Orthogonal `Table` / `Unrolled` Codegen (`--unroll=none|auto|all` + optional `--hot` / `.vasn-profile`)**: Balances throughput and L1 instruction-cache footprint via a 4-phase (`Model -> Decide -> Lower -> Emit`) pipeline governed by a 22-knob `CostModel`:
  - **Pure Table (`--unroll none`)**: All `SEQUENCE`, `CHOICE`, and `KeyedOpenType` types compile to compact `#[repr(C)]` + `offset_of!` `.rodata` tables driven by a single shared table engine (`#[inline(never)]`) with contiguous extension-tail zero-fill (`ext_tail_offset`), flat extension scanning, and runtime SIMD (`BatchConstrainedInt`, `BatchBool`, 6-ISA `SimdSoaU16`, `BitWindowRun`, `UnalignedBitCopy`).
  - **Auto-Unroll (`--unroll auto`, default)**: Automatic heuristic analysis (`UnrollReason::AUTO`) promotes high-ROI patterns — including **Cross-Layer `FixedBitWindow`**, **2-Layer UPER `BatchStruct`**, **UPER `BatchBool`**, **1-Layer `SparsePreamble`**, **P4 `SeqOfLoopBody`**, **P5 `AutoChoice`**, **P6 `RootEnvelope`**, and **UPER `2A–2E` `SeqWindow`** — without requiring manual tuning.
  - **Optional User `--hot` & `--unroll all`**: Explicit user-defined hot-path overlays (`--hot` / `.vasn-profile`) and blanket unrolling (`--unroll all`) remain available for custom deployments; canonical performance benchmarks evaluate strictly out-of-the-box `table` and `auto` modes.
- **Compact Arena ABI & Zero Heap Allocation in Production Codecs**: Optional/extension composites `>= 64 B` automatically box as 8-byte `Option<&'a T>` in `BumpArena`; optional slices/strings/bit strings use 16-byte null-pointer niche wrappers (`OptSlice`/`OptStr`/`OptBitSlice`); fixed `BIT STRING (<=128b)` maps to `u8..u128`, non-extensible variable `BIT STRING (ub<=64)` maps inline to `SmallBitString{8..64}`, single-variant optional enums map to 1-byte `OptUnitFlag<T>`, small fixed `OCTET STRING (<=16B)` maps to `[u8; N]`; variable collections use 2-pointer `BumpArena` slices (`&'a [T]`) by default or user-capped stack `FixedVec<T, CAP>` via `--cap`.
- **7 Domain SIMD Operators × 6 ISAs (`SVE`, `NEON`, `AVX-512`, `AVX2`, `SSE4.2`, `SWAR`)**: `bit_window`, `batch_int`, `bit_bool`, `ioc_u16`, `bit_copy`, `char_str`, and `preamble` — selected statically at compile time with zero runtime dispatch overhead.
- **Physically Isolated APER & UPER**: Separate IR descriptors, separate codec crates, and separate codegen backends — no BER/CER/DER compromises on the hot path.

---

## Prerequisites

- **Rust**: `rustc >= 1.85` (Rust 2024 edition)
- **Desktop Client (`vasn-desktop`, optional)**:
  - Node.js `>= 20` and `npm`
  - **Linux** (native Tauri v2 window): `libwebkit2gtk-4.1-dev`, `libgtk-3-dev`, `libayatana-appindicator3-dev`, `librsvg2-dev`, `patchelf`, `libssl-dev`
  - **macOS / Windows**: Uses native system WebView (Xcode Command Line Tools / WebView2)
- **Cross-Arch, Desktop, Conformance & Performance Toolchain (Linux / WSL2)**:
  - One-command setup on Ubuntu/Debian Linux & Windows WSL2 (also auto-run in cloud sandboxes via `.agents/environment.json`): `bash scripts/setup-dev-env.sh --with-desktop` (installs Linux Tauri v2 libs, `vasn-desktop` npm dependencies, and enables `.githooks/pre-push`)
  - Installs `rustup` target `aarch64-unknown-linux-gnu` + `llvm-tools`, `gcc-aarch64-linux-gnu`, `binutils-aarch64-linux-gnu`, `qemu-user` (`qemu-aarch64` NEON/SVE), `tshark` (Wireshark CLI dissector), `llvm` (`llvm-mca` / `llvm-objdump`), and `valgrind`

---

## Quick Start

### 1. Clone, Build & Verify Unified Gate

```bash
git clone https://github.com/ycroft/vasn.git
cd vasn

# Build all core crates & CLIs
cargo build --release

# Fast compile & lint gate (workspace + vasn-desktop frontend/backend/custom-protocol)
python3 scripts/gate.py fast

# Full acceptance gate (workspace + vasn-desktop tests/lint + qemu-aarch64 NEON/SVE + tshark)
python3 scripts/gate.py full
```

### 2. Compiler CLI (`vasn-compiler-cli`)

Validate ASN.1 modules, inspect compiled IR tables, or generate `#![no_std]` APER/UPER Rust codecs:

```bash
# Check syntax, X.681 CLASS/WITH SYNTAX, X.682 constraints, and X.683 parameterization
cargo run --release -p vasn-compiler-cli -- check tests/fixtures/rrc_mini.asn
cargo run --release -p vasn-compiler-cli -- stats tests/fixtures/x681_x682_x683_s1ap_mini/*.asn

# Inspect lowered APER or UPER IR tables and IOC dispatch strategies
cargo run --release -p vasn-compiler-cli -- dump-ir tests/fixtures/rrc_mini.asn --rule uper

# Generate an out-of-the-box Rust codec (`--unroll auto` default, or `--unroll none` for Pure Table; optional `--hot` / `--profile`)
cargo run --release -p vasn-compiler-cli -- gen-rust \
  tests/fixtures/rrc_mini.asn \
  --rule uper \
  --root Mini-DL-DCCH-Message \
  --unroll auto \
  --out /tmp/rrc_uper.rs
```

Supported `gen-rust` options include `--rule aper|uper`, `--root <Type>`, `--unroll none|auto|all`, `--profile <file.vasn-profile>`, `--hot <Type>`, `--api-roots-only`, `--api <Type>`, `--storage pool|static-cap=<N>`, and `--cap <Path>=<N>`.

### 3. In-Memory Tracer CLI (`vasn-tracer-cli`)

Decode and encode APER/UPER bitstreams directly from `.asn` files in memory without generating or compiling Rust code:

```bash
# Decode a UPER hex bitstream into VASN-JSON v1 with atomic bit spans
cargo run --release -p vasn-tracer-cli -- decode \
  --rule uper \
  --schema tests/fixtures/rrc_mini.asn \
  --type Mini-DL-DCCH-Message \
  --format json-spans \
  --hex 0000

# Supported formats: json | json-spans | xml | asn1
# Encode back from VASN-JSON, XER XML, or ASN.1 Value Notation:
cargo run --release -p vasn-tracer-cli -- encode --help
```

### 4. VASN Studio Desktop Workbench (`vasn-desktop`)

VASN Studio embeds `vasn-compiler` and `vasn-tracer` directly in Rust, ships with 6 built-in **3GPP Rel-17 (V17.5.0)** protocols (**S1AP**, **X2AP**, **NGAP**, **XnAP**, **LTE RRC**, **NR RRC**) automatically seeded into `~/.vasn/protocols/builtin/` (`%USERPROFILE%\.vasn\` on Windows) plus Wireshark-verified 3GPP signaling streams seeded into `~/.vasn/streams/`, supports saving custom `.asn` protocols and `.hex` signaling streams, multi-tab Trace/Compiler workbenches with structured `~/.vasn/profiles/` Build Profile presets, a live **Type & Optimization Explorer**, a virtualized Rust code viewer, graph-ranked top-level `ROOT` selection, Light/Dark themes (Light by default), and EN/中文 UI switching.

**One-click local launch scripts** (automatically install frontend dependencies if needed, build `dist/`, and start the app):

```bash
# Linux / macOS
./scripts/start-desktop.sh          # Standalone Tauri v2 desktop app
./scripts/start-desktop.sh fast     # Launch cached release binary immediately
./scripts/start-desktop.sh web      # Loopback HTTP bridge at http://127.0.0.1:1421/
./scripts/start-desktop.sh dev      # Vite hot-reload dev server + Tauri dev window
```

```bat
:: Windows CMD (or double-click scripts\start-desktop.bat)
scripts\start-desktop.bat           &:: Standalone Tauri v2 desktop app
scripts\start-desktop.bat fast      &:: Launch cached release .exe immediately
scripts\start-desktop.bat web       &:: Loopback HTTP bridge at http://127.0.0.1:1421/
scripts\start-desktop.bat dev       &:: Vite hot-reload dev server + Tauri dev window
```

**Package native installers (`.msi` on Windows, `.deb` / `.AppImage` on Linux, `.dmg` on macOS):**

```bat
:: Windows -> vasn-desktop\src-tauri\target\release\bundle\msi\*.msi
scripts\package-desktop.bat
scripts\package-desktop.bat msi,nsis
```

```bash
# Linux / macOS -> vasn-desktop/src-tauri/target/release/bundle/
./scripts/package-desktop.sh              # deb on Linux, dmg on macOS
./scripts/package-desktop.sh deb,appimage # custom Tauri v2 bundle targets
```

<details>
<summary>Manual step-by-step build &amp; launch commands</summary>

```bash
cd vasn-desktop
npm install
npm test        # Vitest suite (including 64 KiB / 524,288-bit O(1) Bit-LUT benchmark)
npm run build   # TypeScript check + production bundle -> vasn-desktop/dist/
```

- **Option A — Native Tauri v2 Desktop App (Standalone Embedded Frontend)**
  ```bash
  cd src-tauri
  cargo run --release --features custom-protocol --bin vasn-desktop
  ```
  *(Without `--features custom-protocol`, Tauri runs in dev mode and connects to the Vite dev server at `http://127.0.0.1:1420` started via `npm run dev` in `vasn-desktop/`.)*
- **Option B — Local Loopback Web Bridge (Browser Mode)**
  ```bash
  cd src-tauri
  cargo run --release --bin vasn_web_bridge -- --port 1421 --dist ../dist
  # Pass --allow-local-fs if you also want to load local .asn paths, add custom protocols, or export .rs files over HTTP
  ```
  Open `http://127.0.0.1:1421/` in your browser.

</details>

---

## Optional: ITU-T Specifications & Benchmarks

Built-in 3GPP Rel-17 (V17.5.0) `.asn` modules for VASN Studio live in [`vasn-desktop/src-tauri/resources/protocols/`](vasn-desktop/src-tauri/resources/protocols/NOTICE.md). Official ITU-T specification PDFs and local test copies can be fetched into the gitignored `.specs/` directory via helper scripts:

```bash
# Fetch local 3GPP ASN.1 specs into .specs/3gpp/ for workspace conformance tests
./scripts/fetch_3gpp_asn.sh

# Fetch official ITU-T X.680–X.683 and X.691–X.693 specifications into .specs/
./scripts/fetch_specs.sh

# Run cross-architecture ARM64 (NEON & SVE) tests under QEMU
cargo test --workspace --target aarch64-unknown-linux-gnu
RUSTFLAGS="-C target-feature=+sve" QEMU_CPU=max \
  cargo test -p vasn-simd -p vasn-codec-aper -p vasn-codec-uper --target aarch64-unknown-linux-gnu

# Run unified 2-table full-coverage same-core A/B (35/35 benchmarks + BIN footprint; see benches/EVOLVE_PROTOCOL.md)
python3 benches/evolve.py ab --base-build /tmp/vasn_base --cand-build /tmp/vasn_cand --build-cand
```

---

## Documentation Index

- [`AGENTS.md`](AGENTS.md) — Engineering architecture, zero-dep policy, and multi-agent governance
- [`docs/feature-roadmap.md`](docs/feature-roadmap.md) — Functional capability matrix, `F1–F7` feature milestones, verification gates, and feature roadmap
- [`docs/perf-roadmap.md`](docs/perf-roadmap.md) — Real 4G/5G performance baseline, unified `M1–M12` performance milestone registry & codename legend, and speed-ROI roadmap
- [`docs/perf-analysis-methodology.md`](docs/perf-analysis-methodology.md) — 3-step Top-Down APER/UPER bottleneck discovery & profiling methodology (`evolve.py top` / `inspect`)
- [`docs/spec-wiki/README.md`](docs/spec-wiki/README.md) — Clause-indexed ITU-T X.680–X.683 & X.691–X.693 reference wiki
- [`docs/vasn-json-spec.md`](docs/vasn-json-spec.md) — Frozen `VASN-JSON v1.0` lossless JSON mapping standard
- [`docs/desktop-ipc-contract.md`](docs/desktop-ipc-contract.md) — Frozen VASN Studio v1 IPC & HTTP Bridge contract
- [`docs/perf-ledger.md`](docs/perf-ledger.md) — Performance & `.text`/`.rodata` optimization ledger

## License

Dual-licensed under **MIT** or **Apache-2.0** (`MIT OR Apache-2.0`).
