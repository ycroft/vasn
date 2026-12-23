# `vasn` 性能优化路线与当前实测全景 (`docs/perf-roadmap.md`)

> **定位**：`vasn` 当前唯一的**活跃性能全景基线与优化路线图**（严格基于 **v2 LTE 现网真实话务基线**，先聚焦纯性能：时延与吞吐，按实测 ROI 排序）。
> **分析方法**：三步自顶向下分析流程见 [`docs/perf-analysis-methodology.md`](perf-analysis-methodology.md)（`evolve.py top` 按 APER / UPER 排 TOP 码流 → `evolve.py inspect` 单条 `callgrind`/`cachegrind`/结构统计 + 双架构 ASM/`llvm-mca` → 跨全量语料归纳结构规律）。
> **口径与翻篇说明**：
> - 主基线与门禁仅测**开箱即用两档**——**`Pure Table`（`--unroll none`）** 与 **`Auto-Unroll`（`--unroll auto`）**（S1AP/X2AP 默认开启 `--flatten-protocol-ie`）；手工 `--hot`（原 `guided`）与 `--unroll all` 不纳入默认性能基线。
> - 早期 v1 17 条手工小样本（含旧 `Hot-Guided` 数据及基于旧样本的推断）已全部翻篇，不再保留在本路线图中；历史迭代原始记录（`M1–M6`，Entries `#0–#11`）完整归档于只增不删的 [`docs/perf-ledger.md`](perf-ledger.md)。未来引入 5G NR 现网话务基线时，将按同一套实测流程独立建表与定位。

---

## 1. 当前性能全景（v2 LTE 现网真实话务，`v0.6.0` + `v2-#1` `BitReader` 快慢路径拆分）

### 1.1 规范基线回放（[`benches/snapshots/baseline.json`](../benches/snapshots/baseline.json)，`AVX2+BMI2`）

> 硬件与隔离环境：`Intel Xeon Platinum 8581C @ 2.10GHz`；分档隔离二进制（`bench_{table,auto}_{swar,avx2}` + `bench_simd_{swar,avx2}`）；**测试加固**：自动绑核至最低设备中断非 0 号核心（`taskset -c 3`）+ 关闭 ASLR（`setarch x86_64 -R`）+ 固定 64B 函数对齐（`-C llvm-args=-align-all-functions=6`，全部跟踪函数 `addr_mod64 = 0`）+ 丢弃 OS 抢占/KVM `steal` 轮次 + 每场景 `3 pass × 7 rounds = 21` 样本正反交错汇总。
> 4-ISA 审计：`AVX2+BMI2=1944, NEON=1068, SVE=666, AVX-512=1140`。语料由 [`benches/lte-live-traffic/`](../benches/lte-live-traffic/) 生成（126 条 3GPP Rel-17 码流，`1 B .. 22,041 B`，全部通过全深度往返与 `tshark 4.2.2` 零告警校验）；S1AP/X2AP/UL-DCCH 均执行**真实基站全深度递归解包与零拷贝原地编码**。

| 场景与接口回放 | 均长 | `Pure Table` Dec / Enc | `Auto-Unroll` Dec / Enc | `Table/Auto` Dec / Enc | `Auto` 吞吐 Dec / Enc | `AVX2/SWAR` (`Auto`) | `v2-#1` Dec 变化 | 实测结论 |
| :--- | ---: | ---: | ---: | :---: | ---: | :---: | ---: | :--- |
| **`urban_macro` · `lte-rrc`** (12-root Uu) | 85.1 B | `634.5 / 582.9 ns` | **`450.6 / 393.3 ns`** | **`1.41× / 1.48×`** | **`1.51 / 1.73 Gbps`** | `1.01× / 1.07×` | `-13.5%` | `BitReader` 拆分后 Uu 解码破 `1.5 Gbps`；`MeasReport` 仍在表引擎 |
| **`urban_macro` · `s1ap`** (Flat-IE 深层) | 1,368.4 B | `30.29 / 29.32 µs` | **`27.64 / 29.37 µs`** | **`1.10× / 1.00×`** | `0.40 / 0.37 Gbps` | `1.08× / 1.02×` | `-22.4%` | 解码反超编码；内层 `UE-EUTRA-Cap` 仍有 92% 留在表引擎 |
| **`urban_macro` · `x2ap`** (Flat-IE 深层) | 2,471.0 B | `51.29 / 48.56 µs` | **`53.61 / 51.36 µs`** | `0.96× / 0.95×` | `0.37 / 0.38 Gbps` | `1.04× / 1.03×` | `-16.4%` | 同上：内层 `UE-EUTRA-Cap` 12/12 高频列表元素结构均未命中 `Auto-Unroll` |
| **`urban_macro` · `all`** (三接口交错) | 658.0 B | `13.59 / 14.94 µs` | **`13.38 / 13.86 µs`** | **`1.02× / 1.08×`** | `0.39 / 0.38 Gbps` | `1.14× / 1.08×` | **`-21.2%`** | `v2-#1` 解码降 21.2%（`callgrind Ir -14.7%`）；混合场景仍由内层 UPER 主导 |
| **`high_mobility` · `lte-rrc`** (Uu 切换/重建) | 73.3 B | `707.0 / 652.8 ns` | **`510.5 / 474.1 ns`** | **`1.38× / 1.38×`** | `1.15 / 1.24 Gbps` | `1.02× / 1.02×` | `-19.1%` | Uu 空口切换/测量密集，`Auto` 稳定提速 38% |
| **`high_mobility` · `all`** (高频切换混合) | 751.1 B | `16.66 / 16.78 µs` | **`16.36 / 15.93 µs`** | **`1.02× / 1.05×`** | `0.37 / 0.38 Gbps` | `0.99× / 0.99×` | `-15.1%` | `s1ap/x2ap` 同上 |
| **`endc_anchor` · `lte-rrc`** (EN-DC Uu) | 94.2 B | `662.5 / 613.9 ns` | **`436.3 / 429.2 ns`** | **`1.52× / 1.43×`** | **`1.73 / 1.76 Gbps`** | `1.06× / 0.99×` | `-18.6%` | Uu 最高吞吐场景，解/编码双破 `1.7 Gbps` |
| **`endc_anchor` · `all`** (4G EN-DC 锚点) | 798.2 B | `13.10 / 14.43 µs` | **`12.74 / 14.17 µs`** | **`1.03× / 1.02×`** | `0.50 / 0.45 Gbps` | `1.08× / 1.03×` | `-22.3%` | 混合三接口解码达 `0.50 Gbps` |

- **链接后二进制体积基线（`bench_{table,auto}_avx2`，64B 对齐，零 `Clone` 符号，`.text + .rodata` 合计）**：
  - `lte_rrc`（12-root）：`table` **228.1 KB**（`.T` **29.1 KB**） / `auto` **744.1 KB**（`.T` **601.9 KB**，较 `v0.6.0` 缩小 `14.4 KB`）
  - `s1ap`（3-root Flat-IE）：`table` **53.0 KB**（`.T` **14.1 KB**） / `auto` **60.0 KB**（`.T` **21.9 KB**，自动展开仅 `7/303` 个类型）
  - `x2ap`（1-root Flat-IE）：`table` **68.1 KB**（`.T` **9.7 KB**） / `auto` **74.2 KB**（`.T` **16.8 KB**，自动展开仅 `8/495` 个类型）
- **`vasn-simd` 11 项微基准（`AVX2+BMI2 / SWAR`）**：
  - 高收益：`10b_off0` **3.50×/2.70×**、`12b_off0` **3.11×/2.67×**、`16b_off0` **3.06×/2.02×**、`ioc_u16` **3.76×**、`char_str` **13.79×**；
  - 待补齐：`simd_bit_copy_64b_unaligned`（`1.24×`，非对齐尾部回落标量）、`simd_preamble_64b` 索引提取（`1.11×`，仍透传标量 `swar`）。

### 1.2 自顶向下实测瓶颈汇总（`lte_urban_macro`，`evolve.py top` + `inspect`）

| 协议与代表码流 | 长度 / 频次 | `Auto` Dec / Enc (`ns/B`) | `Table/Auto` | `Ir/msg` (`Ir/B`) | `callgrind` 实测主要函数占比 | `cachegrind` 关键实测指标 |
| :--- | ---: | ---: | :---: | ---: | :--- | :--- |
| **UPER 重型**：`s1ap_init_ctx_setup_apple_flagship` *(全深度)* | 18,107 B / 11× *(32.6% UPER CPU)* | `v2-#1` 后 Dec `Ir -14.7%` | 92% 仍在表引擎 | Dec **`7.11M`** (`392.9`) / Enc **`6.16M`** (`340.2`) | Dec：`decode_struct_into_trusted` **40.7%** + `decode_field_trusted` **16.7%** + `decode_fast_primitive` **15.3%**；Enc：`encode_struct_from_trusted` **47.5%** + `encode_field_trusted` **18.2%** + `encode_fast_primitive` **13.0%** | `Bim` **29.4%–30.4%**（26.8K/包），`Bcm` 3.1%–3.6%；`__memset` 仅 1.2%，`LLd` 仅 0.018% |
| **UPER 高频小包**：`lte_meas_rpt_a3` | 39 B / 51× | `v2-#1` 后 Dec `Ir -13.3%` | ~1.0× | Dec **`9,969`** (`255.6`) / Enc **`8,684`** (`222.7`) | Dec：`decode_struct` **28.0%** + `decode_field` **15.8%** + `fast_prim` **15.7%** + `decode_struct_extensions`；Enc：`encode_struct` **45.2%** | `Bim` **37.9%–38.6%**（44 次/包），`Bcm` 5.2%–5.5% |
| **UPER 中包**：`lte_reconfig_init_drb` | 221 B / 45× | `1,636–1,726 ns` / `1,248–1,260 ns` *(拆分前)* | `1.59× / 1.76×` | Dec `27,744` *(拆分前)* | Dec：表引擎 5 函数仍占 **63.6%**（含 `extensions` 8.4%）；生成代码 `MeasObjectEutra`/`MeasConfig`/`ReportConfigEutra` 等占 ~12% | `Bim` **46.3%**（142 次/包），`Bcm` 6.0%，`I1mr` 58.2/包 |
| **APER TOP #1**：`s1ap_init_ctx_setup_resp` *(`--outer-only`)* | 71 B / 44× *(10.5% APER CPU)* | `v2-#1` 后 Dec `Ir -1.2%` | ~0.95× | Dec **`6,336`** (`89.2`) / Enc **`5,464`** (`77.0`) | Dec：`decode_field_trusted` **10.3%** + `decode_constrained_int` **9.6%** + `decode_struct_into_trusted` **9.0%** + `FlatIe`/`OpenType` **~25%** | `Bim` **34.3%**（Dec）/ **42.9%**（Enc），`Bcm` 0.6%–2.2% |
| **APER TOP #2**：`x2ap_sn_status_transfer` *(`--outer-only`)* | 69 B / 10× *(最高 APER `ns/B`)* | `v2-#1` 后 Dec `Ir -3.3%` | ~1.00× | Dec **`7,996`** (`115.9`) | Dec：`decode_constrained_int` **20.2%** + `decode_struct` **12.5%** + `decode_field` **12.2%** + `FlatIe`/`OpenType` **~20%** | `Bim` **39.8%**（35 次/包），`Bcm` 3.5% |
| **APER TOP #3**：`s1ap_ue_ctx_rel_cmd` *(`--outer-only`)* | 26 B / 50× *(最高 APER 频次)* | `v2-#1` 后 Dec `Ir -2.3%` | ~0.97× | Dec **`2,985`** (`114.8`) | Dec：`FlatIe` **13.3%** + `decode_constrained_int` **11.1%** + `decode_field` **8.5%** | `Bim` **25.7%**（9 次/包），`Bcm` 0.7% |

---

## 2. 活跃待实施优化路线（`M7–M10`，严格按 v2 实测 ROI 排序）

| 里程碑 | 优化主题 | 优先级 | 覆盖范围 | 核心实测问题与方案 |
| :--- | :--- | :---: | :--- | :--- |
| **`M7`** | 位流 / APER 约束整数快慢路径拆分与表引擎热路径瘦身 *(其中 **`M7-A1` `BitReader` 已落地 `v2-#1`**)* | **`P0-1`** | APER + UPER、`Table` + `Auto` 全受益 | **`M7-A1`（已完成）**：`BitReader::read_bit(s)` 快慢路径拆分，全量解码降 11.4%–23.2%（`Ir -14.7%`）。**待续**：`M7-A2` APER `decode/encode_constrained_int` 冷分支外提（x86 616–1,015 B / ARM64 684–1,108 B）；`M7-B` 合并表引擎 `decode/encode_field_trusted` + `fast_primitive` 双层 switch、优化 `encode_struct_from_trusted`（47.5% Ir）与 `has_extensions == 0` 整块零化 |
| **`M8`** | UPER `Auto-Unroll` 覆盖 `SEQUENCE OF` 小型可选结构体 + 冷展开门控 | **`P0-2`** | UPER 94% 重型 CPU + 高频 `MeasReport` | 解决 `UE-EUTRA-Capability`（12/12 高频列表元素结构）与 `MeasResultEUTRA` 0 命中 `Auto` 的错配：自动展开/特化含 `1–7` 可选位图的 `SEQUENCE OF` 元素小结构体，同时收紧冷单次结构展开控制 `I1mr` |
| **`M9`** | APER（S1AP/X2AP）`FlatIe` 热路径融合与开箱 `Auto` 展开 | **`P1-1`** | 外层 S1AP / X2AP 全量 APER 业务 | 融合扁平 IE 头读取（`id` + `criticality` + `open_type_len`）、消除冗余 `memset(0)` 与 `resolve_aper_type` IR 二次查表，并评估在 `--unroll auto` 中自动展开小型扁平 APER 容器 |
| **`M10`** | `vasn-simd` 底层矢量算子与零拷贝位窗口补齐 | **`P1-2`** | `bit_copy`、`batch_*`、`preamble` 6-ISA | 为 `bit_copy` 增加 overlapping vector tail；消除 `batch_int`/`BatchStruct`/`BatchBool` 非对齐栈清零与二次拷贝胶水；补齐 `preamble::extract_set_indices` 6-ISA SIMD 实现 |

### `M7`（`P0-1`）详细拆解：位流快慢路径拆分 + 表引擎热路径瘦身
- **实测依据**：
  1. **已完成（`v2-#1`）**：[`BitReader::read_bits`](../codec/vasn-simd/src/bitstream.rs) / `read_bit` 已拆分为 `#[inline(always)]` 寄存器快路径 + `#[cold] #[inline(never)]` 慢速 refill，全量 24 项回放解码降 **11.4%–23.2%**（`callgrind Ir -14.7%`），ARM64 `aarch64-linux-gnu-objdump` 证实 100% 内联且 Neoverse-N2 `llvm-mca` 吞吐 `2.3 cycles`。*(对照实验证实 `BitWriter::write_bits` 在 UPER 编码热函数中本已内联，强拆冷路径会破坏 `encode_fast_primitive` 叶函数属性，已回退保留叶函数实现。)*
  2. APER [`decode_constrained_int`](../codec/vasn-codec-aper/src/primitives.rs) / [`encode_constrained_int`](../codec/vasn-codec-aper/src/primitives.rs) 在 x86_64（`616–1,015 B` / `350–569 B`）与 ARM64（`684–1,108 B` / `728–804 B`）均未内联，仍占纯 APER 解码 **9.6%–20.2% `Ir`**。
  3. UPER/APER 表引擎在每个字段上经过 `decode/encode_field_trusted` → `fast_primitive` 两层大 `match kind` 跳转表，`cachegrind` 实测间接分支误预测率 **`Bim = 25.7%–46.3%`**；编码侧 `encode_struct_from_trusted` 单函数占 **`47.5% Ir`**；`lte_meas_rpt_a3` / `lte_reconfig_init_drb` 中 `decode_struct_extensions_trusted` 在 `has_extensions == 0` 路径上逐字段写零占 **`8.4%–11.9% Ir`**。
- **方案（拆分为独立小迭代，逐项过 `evolve.py run` 门禁）**：
  - `M7-A1` *(已完成 `v2-#1`)*：`BitReader::read_bit(s)` 快慢路径拆分。
  - `M7-A2`：同步拆分 APER `decode_constrained_int` / `encode_constrained_int` 的 `range > 65536` 冷分支（双架构收益 APER DEC+ENC）。
  - `M7-B`：合并表引擎双层 `match kind`、精简 `decode_struct_into_trusted` / `encode_struct_from_trusted` 循环状态，并为 `has_extensions == 0` 的连续扩展区引入整块零化。

### `M8`（`P0-2`）详细拆解：UPER `Auto-Unroll` 覆盖 `SEQUENCE OF` 小型可选结构体 + 冷展开门控
- **实测依据**：
  - `vasn-tracer` 解析 `lte_ue_eutra_cap_apple_flagship`（17,861 B）显示其包含 **`17,542` 个 `opt_bitmap`**（占总比特 **37.6%**，均值 3.06 bit）与 **`6,789` 个列表**；最高频的 12 个结构体（`BandParameters-v1430/v1530` 各 2,198 次、`IntraBandContiguousCC-Info-r12` 1,633 次、`MIMO-CA-ParametersPerBoBC-v1430` 1,526 次、`CA-MIMO-ParametersDL-r10` 1,120 次等）以及 `lte_meas_rpt_a3` 的 `MeasResultEUTRA` **全部落空现有规则（12/12 留在表引擎）**，而 `Auto` 花 `+587 KB .text` 展开的 427 个冷/单次结构体反而抬高 `I1mr +41%`。
- **方案**：
  - 在 `codegen/decide/` 中新增面向 `SEQUENCE OF` 元素的轻量展开/半定长快路径规则（覆盖含 `1–7` 可选字段的小型列表元素结构体），并收紧非循环冷结构体的自动展开门控，使开箱 `--unroll auto` 在体积可控的前提下大幅拉开与 `Pure Table` 的差距。

### `M9`（`P1-1`）详细拆解：APER `FlatIe` 热路径融合与开箱 `Auto` 展开
- **实测依据**：外层 S1AP / X2AP 全部 TOP 码流 `Table/Auto` 均在 `0.95×–1.02×`（`Auto` 仅展开 7–8 个类型），`FlatIe` + `OpenTypeReader` 占 **20%–31% `Ir`**，表引擎 `fields`/`sequence` 占 **25%–40% `Ir`**。
- **方案**：融合 `FlatIe` 的 IE 头解码、消除每次整结构体 `memset(0)` 与多余 `resolve_aper_type` IR 查表，并评估在 `--unroll auto` 中自动展开小型扁平 APER 容器。

### `M10`（`P1-2`）详细拆解：`vasn-simd` 底层算子与零拷贝位窗口
- **方案**：为 [`vasn-simd/src/ops/bit_copy.rs`](../codec/vasn-simd/src/ops/bit_copy.rs) 增加 overlapping vector tail；为 `BitReader`/`BitWriter` 增加受控零拷贝直通窗口，消除 [`vasn-codec-uper/src/primitives.rs`](../codec/vasn-codec-uper/src/primitives.rs) 中 `batch_int`/`BatchStruct`/`BatchBool` 的栈清零与二次拷贝胶水；补齐 [`vasn-simd/src/ops/preamble.rs`](../codec/vasn-simd/src/ops/preamble.rs) `extract_set_indices` 的 6-ISA SIMD 实现。

---

## 3. 已完成历史里程碑索引（`M1–M6`，原始数据归档见 [`docs/perf-ledger.md`](perf-ledger.md)）

| 里程碑 | 名称 | 版本 / Commit | 已落地架构能力（历史 v1 数值见 `perf-ledger.md`） |
| :--- | :--- | :--- | :--- |
| **`M1`** | 自进化框架与基础热路径瘦身 | `v0.1.0` · `366cb9c..4428a18` | `evolve.py` 4-Gate 框架、`encode_open_type_dyn` 去闭包膨胀、UPER 编码冷臂外提 SROA、6-ISA `k=10/12/u8` `batch_int`、O(1) `load_refill_word` |
| **`M2`** | 跨层静态 SIMD 展开引擎 | `v0.3.0` · `2de9fbd`, `a0ce8b9` | 正交 `Table`/`Unrolled` 架构，跨层 `FixedBitWindow`（1..4 层）、2 层 UPER `BatchStruct`、1 层 `SparsePreamble` |
| **`M3`** | 零冗余纯表引擎与高速表 VM | `v0.4.0` · `487752b..19008d8` | 全类型纯表驱动覆盖（`SEQUENCE`/`ext`/`CHOICE`/`KeyedOpenType`/`FastExtEnum`）、零 `Drop` `AsnOpt`、裁剪 IR、模块化拆分与 `--api` 白名单 |
| **`M4`** | 3GPP ProtocolIE 结构扁平化 | `v0.4.0` · `8f6dcf9` | `--flatten-protocol-ie` 自动四层扁平化（L1 列表/选择扩展、L2 IE 容器、L3 稳定扩展指针 `Option<&'a FooExt>`、顶层 PDU 信封） |
| **`M5`** | 全链路零拷贝原地解码与 API 统一 | `v0.5.0` · `6c7f667` | `__decode_into(dst: *mut Self)` + 单一 `decode_pdu -> Result<&'a mut Self>`、CGU 去重与 `FlatIeOps` 按需裁剪，消除大栈帧拷贝 |
| **`M6`** | 紧凑枚举与 6-ISA `BatchBool` 批量化 | `v0.5.0` · `2fdeb30`, `20d118c` | 非可扩展 `ENUMERATED` 自适应 `#[repr(u8/u16)]`、0-bit 单值枚举快捷路径、6-ISA `bit_bool` 与 UPER `BatchBool`；同期窄特例实验 `M6-B`（`UnitEnumRun`）按 ROI 回退 |
