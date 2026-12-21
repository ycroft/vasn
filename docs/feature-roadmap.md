# `vasn` 功能架构状态与演进路线 (`docs/feature-roadmap.md`)

> **定位**：`vasn` 唯一的功能能力矩阵、质量验证门禁与功能演进路线图（合并原 `docs/STATE.md`）。性能优化与基准基线独立维护于 [`docs/perf-roadmap.md`](perf-roadmap.md)。
> **当前版本**：`v0.4.0` 已发布，`main`（`v0.5.0-dev`）持续演进；全部 10 个 Cargo crate 与 `vasn-desktop` 锁步版本管理。

---

## 1. 当前功能能力全景

| 子系统 | 核心 Crate | 当前已实现能力 | 状态 |
| :--- | :--- | :--- | :--- |
| **共享核心 IR & 值树** | `vasn-ir` / `vasn-value` | `#![no_std]` 零外部依赖静态表 IR（APER/UPER 独立编码空间）；扁平 Arena `ValueTree` + 全字段/结构开销 `BitSpan` 溯源 | `DONE` |
| **ASN.1 前端 & 编译器** | `vasn-peg` / `vasn-compiler` / `vasn-compiler-cli` | 零依赖自定义 LL(1)+回溯 PEG 引擎；ITU-T X.680~X.683 完整支持（含两阶段 `WITH SYNTAX`、IOC 对象集、表约束/组件关系约束、参数化单态化）；多模块 `IMPORTS` 求解 | `DONE` |
| **代码生成（Rust 后端）** | `vasn-compiler` (`codegen/`) | APER / UPER 完全隔离后端；正交策略 `--unroll=none\|auto\|all` + `--hot` / `.vasn-profile`；`Pool` / `StaticCap(N)` + `path_caps` 容器存储；单一零拷贝入口 `decode_pdu -> Result<&'a mut Self, CodecError>` & `encode_pdu`；`--api-roots-only` / `--api` 公开接口白名单；**3GPP `--flatten-protocol-ie` 全自动 L1/L2/L3/顶层信封扁平化** | `DONE` |
| **6-ISA 向量运行时** | `vasn-simd` / `vasn-codec-aper` / `vasn-codec-uper` | `#![no_std]` 零堆分配运行时与 `BumpArena`；编译期静态分派 6-ISA（`SWAR` / `SSE4.2` / `AVX2+BMI2` / `AVX-512` / `NEON` / `SVE`）；表引擎完整支持扩展组 `[[ ... ]]`、`CHOICE`、`KeyedOpenType`、`FastExtEnum`、内联微操作、`BitWindowRun`、`BatchConstrainedInt`、`FlatIeOps` 按需裁剪 | `DONE` |
| **追踪器与多格式序列化** | `vasn-tracer` / `vasn-tracer-cli` | 内存直编（无需落盘 `.rs` 或调用 `rustc`）+ 比特级追踪编解码；`VASN-JSON v1`（[`docs/vasn-json-spec.md`](vasn-json-spec.md)）、XER XML、ASN.1 Value Notation 无损往返 | `DONE` |
| **桌面端工作台** | `vasn-desktop` | Tauri v2 + React 19 + Vite；多模块 3GPP 工程编译管理、双向实时悬停高亮比特网格 / Hex / 协议树视图、中英文切换、HTTP Web Bridge（[`docs/desktop-ipc-contract.md`](desktop-ipc-contract.md)） | `DONE` |
| **工程化与发布体系** | `benches/` / `scripts/` / `.github/` | `benches/evolve.py` + `asm_profile.py` 性能自进化框架；17 条真实 3GPP 业务语料；`scripts/release.py` 锁步发版与 GitHub Actions Linux/Windows 双平台二进制归档 | `DONE` |

---

## 2. 质量与合规验证门禁（当前全部 `PASS`）

| 门禁项 | 验证命令 / 工具 | 当前结果 |
| :--- | :--- | :--- |
| **零依赖 & `#![no_std]` 隔离** | `cargo check --no-default-features -p vasn-ir -p vasn-simd -p vasn-codec-aper -p vasn-codec-uper` | `PASS`（8 个核心 crate 0 外部运行时依赖，`codec/*` 零 `alloc` 泄漏） |
| **静态检查 & 全量单测 / E2E** | `cargo clippy --workspace --all-targets -- -D warnings` + `cargo test --workspace` | `PASS`（0 警告，21/21 `codegen_e2e` 全通过） |
| **跨架构 6-ISA 验证** | `x86_64` (`SWAR`/`SSE4.2`/`AVX2`) + `aarch64` `qemu-aarch64` (`NEON` + `SVE` 128b–2048b) | `PASS` |
| **`tshark 4.2.2` 对抗差分** | `python3 tests/tshark_harness/verify_tshark.py`（S1AP / LTE RRC / NR RRC 双向比特级校验） | `PASS`（4/4 零差异） |
| **桌面端测试** | `cargo test --manifest-path vasn-desktop/src-tauri/Cargo.toml` + Vitest | `PASS`（18/18 Rust + 17/17 前端） |

---

## 3. 功能演进路线（按优先级）

### 近期候选（`v0.5.0` — 围绕 3GPP 真实业务易用性与覆盖度）
1. **3GPP 无线/核心网协议扩展验证与扁平化覆盖**：
   - 将 `--flatten-protocol-ie` 与真实语料回归进一步覆盖 **NGAP (TS 38.413)**、**X2AP (TS 36.423)**、**F1AP (TS 38.473)**、**E1AP (TS 38.463)** 等 APER `ProtocolIE-Container` 协议族，并在 `tshark` 差分套件中补齐对应真实码流。
2. **UPER 大稀疏扩展块 / 子结构可选间接化（Opt-in）**：
   - 提供可配置的编译策略（如阈值或扩展块独立开关），允许将 NR `BandNr` / `CellGroupConfig` 等超大稀疏扩展区或可选子结构映射为 `Option<&'a FooExt<'a>>` / `Option<&'a T>`（与 APER L3 扁平化保持一致风格），兼顾超低 Arena 内存占用、扩展前向兼容与性能（与 [`docs/perf-roadmap.md`](perf-roadmap.md) P0-1B 联动，默认不改变既有类型签名）。
3. **公共 API 与 Profile 工程化增强**：
   - 完善 `.vasn-profile` 声明式配置能力（统一管理 `unroll`、`hot`、`api_roots`、`flatten_protocol_ie`、`storage`、`path_caps`），支持大型协议库单配置文件零命令行参数复现构建。

### 中期规划（按业务需求排期）
4. **Tracer & `vasn-desktop` 体验增强**：
   - 支持直接导入 PCAP / Wireshark Hex 批量解码与差异对比（Diff View）；
   - 在比特网格中增强 `--flatten-protocol-ie` 视图映射与大规模 RRC 树节点搜索/过滤性能。
5. **跨架构 CI 自动化**：
   - 在 GitHub Actions 中固化 `aarch64` `qemu-aarch64`（NEON + SVE）测试与 `tshark` 差分回归门禁。

### 明确挂起 / 长期保留
6. **C 语言代码生成后端（`gen-c`）**：
   - **状态：`PAUSED`**（按仓库 owner 决策暂停，待 Rust 后端功能与性能优化稳定后再重启）。
7. **非 PER 编码规则（BER / CER / DER）**：
   - **明确不在范围（Out of Scope）**，严守 `AGENTS.md §1` 零运行时开销边界，确保 APER/UPER 热路径不被任何多规则抽象污染。
