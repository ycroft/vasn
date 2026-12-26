# `vasn` 功能架构状态与演进路线 (`docs/feature-roadmap.md`)

> **定位**：`vasn` 唯一的功能能力矩阵、功能里程碑归档（`F1–F9`）、质量验证门禁与功能演进路线图。性能优化与性能里程碑独立维护于 [`docs/perf-roadmap.md`](perf-roadmap.md)。
> **当前版本**：`v0.8.1` 已发布，`main` 持续演进；全部 10 个 Cargo crate 与 `vasn-desktop` 锁步版本管理。

---

## 1. 当前功能能力全景

| 子系统 | 核心 Crate | 当前已实现能力 | 状态 |
| :--- | :--- | :--- | :--- |
| **共享核心 IR & 值树** | `vasn-ir` / `vasn-value` | `#![no_std]` 零外部依赖静态表 IR（`IR_SCHEMA_VERSION = 3`，APER/UPER 独立编码空间）；扁平 Arena `ValueTree` + 全字段/结构开销 `BitSpan` 溯源 | `DONE` |
| **ASN.1 前端 & 编译器** | `vasn-peg` / `vasn-compiler` / `vasn-compiler-cli` | 零依赖自定义 LL(1)+回溯 PEG 引擎；ITU-T X.680~X.683 完整支持（含两阶段 `WITH SYNTAX`、IOC 对象集、表约束/组件关系约束、参数化单态化）；多模块 `IMPORTS` 求解 | `DONE` |
| **代码生成（Rust 后端）** | `vasn-compiler` (`codegen/`) | 单向 4 阶段流水线（`Model -> Decide -> Lower -> Emit`）；APER / UPER 物理隔离后端；20 项可配 `CostModel` 阈值；正交策略 `--unroll=none\|auto\|all` + `--hot` / `.vasn-profile`；`Pool` / `StaticCap(N)` + `path_caps` 容器存储；单一零拷贝入口 `decode_pdu -> Result<&'a mut Self, CodecError>` & `encode_pdu`；Compact Arena ABI（`>= 64 B` 可选/扩展复合体自动 `Option<&'a T>`、`OptSlice`/`OptStr`/`OptBitSlice`、`SmallBitString{8..64}`、`OptUnitFlag<T>`、`root_sorted ++ ext_sorted`）；自适应紧凑枚举 `#[repr(u8/u16)]`；`--api=roots\|all` 与多入口 `--root` / `roots = ...`；3GPP `--flatten-protocol-ie` 全自动 L1/L2/L3/顶层信封扁平化 | `DONE` |
| **6-ISA 向量运行时** | `vasn-simd` / `vasn-codec-aper` / `vasn-codec-uper` | `#![no_std]` 零堆分配运行时与 2 指针 `(cur, end, base)` `BumpArena`；编译期静态分派 6-ISA（`SWAR` / `SSE4.2` / `AVX2+BMI2` / `AVX-512` / `NEON` / `SVE`）× 7 大领域算子（`bit_window`/`batch_int`/`bit_bool`/`ioc_u16`/`bit_copy`/`char_str`/`preamble`）；表引擎完整支持扩展组 `[[ ... ]]`、连续扩展尾 `ext_tail_offset` 批量清零、扁平扩展扫描、`CHOICE`、`KeyedOpenType`、`FastExtEnum`、内联微操作、`BitWindowRun`、`BatchConstrainedInt`、`BatchBool`、`FlatIeOps` 按需裁剪 | `DONE` |
| **追踪器与多格式序列化** | `vasn-tracer` / `vasn-tracer-cli` | 内存直编（无需落盘 `.rs` 或调用 `rustc`）+ 比特级追踪编解码；`VASN-JSON v1`（[`docs/vasn-json-spec.md`](vasn-json-spec.md)）、XER XML、ASN.1 Value Notation 无损往返；Strict / Tolerant 错码隔离诊断 | `DONE` |
| **桌面端工作台** | `vasn-desktop` | Tauri v2 + React 19 + Vite；多模块 3GPP 工程编译管理、双向实时悬停高亮比特网格 / Hex / 协议树视图、独立对齐表格化 20 项 `CostModel` 页签、多根选择与 Build Profile 预设、中英文切换、HTTP Web Bridge（[`docs/desktop-ipc-contract.md`](desktop-ipc-contract.md)） | `DONE` |
| **工程化与性能基线体系** | `benches/` / `scripts/` / `.github/` | [`benches/evolve.py`](../benches/evolve.py) 统一两表同核交替 A/B 框架（全量 35 项 = 24 条 LTE 现网场景/码流 + 11 个 `vasn-simd` 微核 × `AVX2+BMI2`/`SWAR`，固定只输出表 1 全量性能 + 表 2 BIN 体积）；`scripts/gate.py` 统一构建/桌面端/跨架构门禁；`evolve.py top` / `inspect` / `drilldown` 诊断工具；`scripts/setup-dev-env.sh` 标准环境初始化；`scripts/release.py` 锁步发版与 GitHub Actions Linux/Windows 双平台归档 | `DONE` |

---

## 2. 已完成功能里程碑一览（`F1–F9`）

| 里程碑 | 正式名称 | 版本 | Commit | 核心交付内容 |
| :--- | :--- | :--- | :--- | :--- |
| **`F1`** | 规范知识库与零依赖工程基建 | `Phase 1` | `2fbf249` | ITU-T X.680~X.693 条款级 Spec Wiki、零外部依赖 Workspace 骨架、`tshark` 对抗差分测试基建 |
| **`F2`** | 共享 IR 与 X.680–X.683 编译器前端 | `Phase 2` | `4ba794f` | 冻结 `vasn-ir`/`vasn-value`；自研零拷贝词法器与 `vasn-peg`；完整两阶段 `WITH SYNTAX` / IOC / 参数化前端，通过 S1AP / LTE-RRC / NR-RRC 校验 |
| **`F3`** | 6-ISA 编解码运行时与内存追踪器 | `Phase 3` | `be3e106` | `vasn-simd` 6-ISA 算子库、物理隔离 `vasn-codec-aper`/`uper`、混合 Rust 后端、`vasn-tracer` 3 格式无损往返 |
| **`F4`** | VASN Studio 比特级桌面工作台 | `Phase 4` | `6b4dbd5` | Tauri v2 + React 19 桌面端与 HTTP Web Bridge、协议树↔Hex↔比特网格双向悬停联动、中英双语 |
| **`F5`** | 错码诊断、容错模式与内置 3GPP 协议库 | `v0.2.0` | `cd5244f` | 比特级错码诊断与统一 Strict/Tolerant 模式、6 大内置 3GPP Rel-17 协议库与真机码流、多标签工作台、锁步发版 CI |
| **`F6`** | 混合规划器重构与内存策略体系 | `v0.3.0` | `112a663` | 2-Tier SIMD-First 规划器、`Pool`/`StaticHybrid` 内存策略与 Studio 编译器工作台重设计 |
| **`F7`** | 纯表引擎、正交命名与 3GPP ProtocolIE 扁平化 | `v0.4.0` | `fd8eec0` | 真正纯表引擎、正交 `--unroll=none\|auto\|all` + `--hot`、`--api` 导出策略、`--flatten-protocol-ie` 全自动四层扁平化 |
| **`F8`** | 单向 4 阶段流水线、`CostModel` 与零拷贝原地解码 | `v0.5.0`–`v0.7.0` | `6c7f667`..`8a0bda2` | 全链路 `__decode_into` 原地解码、IR v3、单向 `Model->Decide->Lower->Emit`、可配 `CostModel`（CLI + Profile + Studio 同步）、P4/P5/P6/2E 自动展开、LTE 现网真实话务基线 |
| **`F9`** | Compact Arena ABI、两级寄存器滑窗与统一门禁体系 | `v0.8.0`–`v0.8.1` | `8f169bc`..`859add6` | `>= 64 B` 可选/扩展复合体自动 `Option<&'a T>`、`OptSlice`/`OptStr`/`OptBitSlice`、`SmallBitString{8..64}`、`OptUnitFlag<T>`、2 指针 `BumpArena`、`root_sorted ++ ext_sorted`、UPER 两级 `RegWindowContainer`、编译器/表 VM 去重重构与 20 项精简 `CostModel`、`scripts/gate.py` 全链路门禁 |

---

## 3. 质量与合规验证门禁（当前全部 `PASS`）

| 门禁项 | 验证命令 / 工具 | 当前结果 |
| :--- | :--- | :--- |
| **零依赖 & `#![no_std]` 隔离** | `cargo check --no-default-features -p vasn-ir -p vasn-simd -p vasn-codec-aper -p vasn-codec-uper` | `PASS`（核心 crate 0 外部运行时依赖，`codec/*` 零 `alloc` 泄漏） |
| **静态检查 & 全量单测 / E2E** | `cargo clippy --workspace --all-targets -- -D warnings` + `cargo test --workspace` | `PASS`（0 警告，全量工作区与桌面端测试全通过） |
| **跨架构 6-ISA 验证** | `x86_64` (`SWAR`/`SSE4.2`/`AVX2`) + `aarch64` `qemu-aarch64` (`NEON` + `SVE`) | `PASS` |
| **`tshark 4.2.2` 对抗差分** | `python3 tests/tshark_harness/verify_tshark.py`（S1AP / LTE RRC / NR RRC 双向比特级校验） | `PASS`（4/4 零差异） |
| **全量构建、桌面端与合规总门禁** | `python3 scripts/gate.py full` | `PASS`（11/11 全通过） |
| **全量同核交替 A/B 两表验证** | `python3 benches/evolve.py ab --base-build <prev> --cand-build <cand>` | `PASS`（35/35 全覆盖，表 1 性能 + 表 2 BIN） |

---

## 4. 功能演进路线（按优先级）

### 近期候选
1. **基于码流与位置信息的按需信元快速读取（独立业务提效特性，详述见 [`docs/indexed-ie-access.md`](indexed-ie-access.md)）**：
   - **定位与机制**：面向基站/核心网信令路由、准入控制与透明容器透传场景的独立业务层特性（与编解码器底层热路径优化无关，零侵入现有全量 `decode_pdu`/`encode_pdu`）。第一阶段仅做轻量边界扫描并记录各信元/嵌套容器在原始码流中的位置信息，第二阶段在业务访问具体信元时基于“原始码流 + 已记录的位置信息”定点跳转局部解码，以极小代价取出信元值。
   - **核心攻坚挑战**：重点解决**原始码流缓冲区与位置信息之间的生命周期绑定与一致性校验**（防范收包缓冲池复用覆盖引发的悬垂越界读/脏包错读、不同报文码流与位置索引张冠李戴错配、延迟解码下内层畸形码流报错隔离，以及跨线程/跨 FFI 传递时的所有权安全问题）。
2. **3GPP 无线/核心网协议扩展验证与 5G NR 现网话务基线**：
   - 将 `--flatten-protocol-ie` 与真实语料回归进一步覆盖 **NGAP (TS 38.413)**、**F1AP (TS 38.473)**、**E1AP (TS 38.463)** 等 APER `ProtocolIE-Container` 协议族，并在 `tshark` 差分套件中补齐对应真实码流。
   - 引入 5G NR 现网话务基线（NR RRC + NGAP + XnAP），复用统一两表 `evolve.py ab` 标准。
3. **Tracer & `vasn-desktop` 体验增强**：
   - 支持直接导入 PCAP / Wireshark Hex 批量解码与差异对比（Diff View）；
   - 在比特网格中增强 `--flatten-protocol-ie` 视图映射与大规模 RRC 树节点搜索/过滤性能。
4. **跨架构 CI 自动化**：
   - 在 GitHub Actions 中固化 `aarch64` `qemu-aarch64`（NEON + SVE）测试与 `tshark` 差分回归门禁。

### 明确挂起 / 长期保留
5. **C 语言代码生成后端（`gen-c`）**：
   - **状态：`PAUSED`**（按仓库 owner 决策暂停，待 Rust 后端功能与架构稳定后再重启）。
6. **非 PER 编码规则（BER / CER / DER）**：
   - **明确不在范围（Out of Scope）**，严守 `AGENTS.md §1` 零运行时开销边界，确保 APER/UPER 热路径不被任何多规则抽象污染。
