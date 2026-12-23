# `vasn` 性能优化路线与当前实测全景 (`docs/perf-roadmap.md`)

> **定位**：`vasn` 当前唯一的**活跃性能全景基线与优化路线图**（严格基于 **v2 LTE 现网真实话务基线**，先聚焦纯性能：时延与吞吐，按实测 ROI 排序）。
> **分析方法**：三步自顶向下分析流程见 [`docs/perf-analysis-methodology.md`](perf-analysis-methodology.md)（`evolve.py top` 按 APER / UPER 排 TOP 码流 → `evolve.py inspect` 单条 `callgrind`/`cachegrind`/结构统计 + 双架构 ASM/`llvm-mca` → 跨全量语料归纳结构规律）。
> **口径与翻篇说明**：
> - 主基线与门禁仅测**开箱即用两档**——**`Pure Table`（`--unroll none`）** 与 **`Auto-Unroll`（`--unroll auto`）**（S1AP/X2AP 默认开启 `--flatten-protocol-ie`）；手工 `--hot`（原 `guided`）与 `--unroll all` 不纳入默认性能基线。
> - 早期 v1 17 条手工小样本（含旧 `Hot-Guided` 数据及基于旧样本的推断）已全部翻篇，不再保留在本路线图中；历史迭代原始记录（`M1–M6`，Entries `#0–#11`）完整归档于只增不删的 [`docs/perf-ledger.md`](perf-ledger.md)。未来引入 5G NR 现网话务基线时，将按同一套实测流程独立建表与定位。

---

## 1. 当前性能全景（v2 LTE 现网真实话务，`v0.6.0` 加固后基线）

### 1.1 规范基线回放（[`benches/snapshots/baseline.json`](../benches/snapshots/baseline.json)，`AVX2+BMI2`，`noisy = 0/35`）

> 硬件与隔离环境：`Intel Xeon Platinum 8581C @ 2.10GHz`；分档隔离二进制（`bench_{table,auto}_{swar,avx2}` + `bench_simd_{swar,avx2}`）；**测试加固**：自动绑核至最低设备中断非 0 号核心（`taskset -c 3`）+ 关闭 ASLR（`setarch x86_64 -R`）+ 固定 64B 函数对齐（`-C llvm-args=-align-all-functions=6`，全部跟踪函数 `addr_mod64 = 0`）+ 丢弃 OS 抢占/KVM `steal` 轮次（本轮共剔除 `254` 次受扰轮次）+ 每场景 `3 pass × 7 rounds = 21` 样本正反交错汇总（全量 134 组序列中位 `IQR = 1.82%`）。
> 4-ISA 审计：`AVX2+BMI2=1934, NEON=1068, SVE=666, AVX-512=1140`。语料由 [`benches/lte-live-traffic/`](../benches/lte-live-traffic/) 生成（126 条 3GPP Rel-17 码流，`1 B .. 22,041 B`，全部通过全深度往返与 `tshark 4.2.2` 零告警校验）；S1AP/X2AP/UL-DCCH 均执行**真实基站全深度递归解包与零拷贝原地编码**。

| 场景与接口回放 | 均长 | `Pure Table` Dec / Enc | `Auto-Unroll` Dec / Enc | `Table/Auto` Dec / Enc | `Auto` 吞吐 Dec / Enc | `AVX2/SWAR` (`Auto`) | `IQR%` | 实测结论 |
| :--- | ---: | ---: | ---: | :---: | ---: | :---: | ---: | :--- |
| **`urban_macro` · `lte-rrc`** (12-root Uu) | 85.1 B | `716.6 / 596.8 ns` | **`521.2 / 414.8 ns`** | **`1.37× / 1.44×`** | **`1.31 / 1.64 Gbps`** | `1.01× / 1.04×` | `2.9%` | `Auto` 在 `Reconfig` 提速显著，但 `MeasReport` 仍在表引擎 |
| **`urban_macro` · `s1ap`** (Flat-IE 深层) | 1,368.4 B | `36.03 / 30.64 µs` | **`35.60 / 29.86 µs`** | **`1.01× / 1.03×`** | `0.31 / 0.37 Gbps` | `1.05× / 1.05×` | `2.4%` | 对齐与扰动清零后倒挂消失；但内层 `UE-EUTRA-Cap` 92% 仍在表引擎，`Auto` 收益仅 1–3% |
| **`urban_macro` · `x2ap`** (Flat-IE 深层) | 2,471.0 B | `65.20 / 53.87 µs` | **`64.13 / 52.91 µs`** | **`1.02× / 1.02×`** | `0.31 / 0.37 Gbps` | `1.06× / 1.02×` | `2.8%` | 同上：内层 `UE-EUTRA-Cap` 12/12 高频列表元素结构均未命中 `Auto-Unroll` |
| **`urban_macro` · `all`** (三接口交错) | 658.0 B | `17.17 / 15.05 µs` | **`16.98 / 14.64 µs`** | **`1.01× / 1.03×`** | `0.31 / 0.36 Gbps` | `1.05× / 1.03×` | `2.6%` | 混合场景受内层 `UE-EUTRA-Cap` 主导（占 UPER 约 94% CPU） |
| **`high_mobility` · `lte-rrc`** (Uu 切换/重建) | 73.3 B | `843.6 / 697.3 ns` | **`630.7 / 496.5 ns`** | **`1.34× / 1.40×`** | `0.93 / 1.18 Gbps` | `0.99× / 1.01×` | `2.0%` | Uu 空口切换/测量密集，`Auto` 稳定提速 34–40% |
| **`high_mobility` · `all`** (高频切换混合) | 751.1 B | `19.47 / 16.86 µs` | **`19.26 / 16.70 µs`** | **`1.01× / 1.01×`** | `0.31 / 0.36 Gbps` | `1.05× / 1.03×` | `3.1%` | `x2ap` `1.02×/1.03×`、`s1ap` `1.00×/1.00×`（受内层表引擎主导） |
| **`endc_anchor` · `lte-rrc`** (EN-DC Uu) | 94.2 B | `748.9 / 622.0 ns` | **`536.2 / 430.4 ns`** | **`1.40× / 1.45×`** | **`1.41 / 1.75 Gbps`** | `1.02× / 1.03×` | `3.6%` | Uu 最高吞吐场景，`Auto` 稳定提速 40–45% |
| **`endc_anchor` · `all`** (4G EN-DC 锚点) | 798.2 B | `16.67 / 14.58 µs` | **`16.39 / 14.22 µs`** | **`1.02× / 1.03×`** | `0.39 / 0.45 Gbps` | `1.05× / 1.05×` | `4.2%` | `s1ap` `1.01×/1.04×`、`x2ap` `1.02×/1.03×` |

- **链接后二进制体积基线（`bench_{table,auto}_avx2`，64B 对齐，零 `Clone` 符号，`.text + .rodata` 合计）**：
  - `lte_rrc`（12-root）：`table` **227.9 KB**（`.T` **28.9 KB**） / `auto` **758.4 KB**（`.T` **616.2 KB**，自动展开 `427` 个类型）
  - `s1ap`（3-root Flat-IE）：`table` **53.4 KB**（`.T` **14.4 KB**） / `auto` **60.9 KB**（`.T` **22.7 KB**，自动展开仅 `7/303` 个类型）
  - `x2ap`（1-root Flat-IE）：`table` **68.0 KB**（`.T` **9.7 KB**） / `auto` **74.4 KB**（`.T` **17.0 KB**，自动展开仅 `8/495` 个类型）
- **`vasn-simd` 11 项微基准（`AVX2+BMI2 / SWAR`，全部 `IQR <= 4.5%`）**：
  - 高收益：`10b_off0` **3.48×/2.69×**（`39.5/46.8 Gbps`）、`12b_off0` **2.99×/2.69×**（`57.1/54.6 Gbps`）、`16b_off0` **3.12×/1.01×**（`86.6/41.0 Gbps`）、`ioc_u16` **3.76×**（`275.6 Gbps`）、`char_str` **13.60×**（`166.5 Gbps`）；
  - 待补齐：`simd_bit_copy_64b_unaligned`（`1.24×`，非对齐尾部回落标量）、`simd_preamble_64b` 索引提取（`1.07×`，仍透传标量 `swar`）。

### 1.2 自顶向下实测瓶颈汇总（`lte_urban_macro`，`evolve.py top` + `inspect`）

| 协议与代表码流 | 长度 / 频次 | `Auto` Dec / Enc (`ns/B`) | `Table/Auto` | `Ir/msg` (`Ir/B`) | `callgrind` 实测主要函数占比 | `cachegrind` 关键实测指标 |
| :--- | ---: | ---: | :---: | ---: | :--- | :--- |
| **UPER 重型**：`s1ap_init_ctx_setup_apple_flagship` *(全深度)* | 18,107 B / 11× *(32.6% UPER CPU)* | `491–516 µs` (`27.1–28.5`) / `375–388 µs` (`20.7–21.4`) | `0.93× / 1.03×` | Dec `8.34M` (`460.5`) / Enc `6.16M` (`340.2`) | Dec：`decode_struct_into_trusted` **32.5%** + `BitReader::read_bits` **20.2%** + `decode_field_trusted` **14.2%** + `decode_fast_primitive` **13.1%** + `decode_seq_of_table_struct` **8.7%**（合计 **92.1%**）；Enc：`encode_struct_from_trusted` **48.7%**（4 个表函数占 **90.4%**） | `Bim` **29.4%–30.4%**（26.8K/包），`Bcm` 3.1%–3.6%，`I1mr` `Auto` 比 `Table` 高 **+41%**（753 vs 534）；`__memset` 仅 1.2%，`LLd` 仅 0.018% |
| **UPER 高频小包**：`lte_meas_rpt_a3` | 39 B / 51× | `670–712 ns` (`17.2–18.3`) / `468–546 ns` (`12.0–14.0`) | `1.04× / 0.94×` | Dec `11,498` (`294.8`) / Enc `8,684` (`222.7`) | Dec：`decode_struct` **22.3%** + `read_bits` **21.2%** + `decode_field` **13.7%** + `fast_prim` **12.1%** + `decode_struct_extensions` **11.9%**（合计 **81.2%**）；Enc：`encode_struct` **45.7%**（合计 **76.8%**） | `Bim` **37.9%–38.6%**（44 次/包），`Bcm` 5.2%–5.5% |
| **UPER 中包**：`lte_reconfig_init_drb` | 221 B / 45× | `1,636–1,726 ns` (`7.4–7.8`) / `1,248–1,260 ns` (`5.6–5.7`) | `1.59× / 1.76×` | Dec `27,744` (`125.5`) | Dec：表引擎 5 函数仍占 **63.6%**（含 `read_bits` 15.9%、`extensions` 8.4%）；生成代码 `MeasObjectEutra`/`MeasConfig`/`ReportConfigEutra` 等占 ~12% | `Bim` **46.3%**（142 次/包），`Bcm` 6.0%，`I1mr` 58.2/包 |
| **APER TOP #1**：`s1ap_init_ctx_setup_resp` *(`--outer-only`)* | 71 B / 44× *(10.5% APER CPU)* | `415–432 ns` (`5.8–6.1`) / `318 ns` (`4.5`) | `0.96× / 0.98×` | Dec `6,412` (`90.3`) / Enc `5,464` (`77.0`) | Dec：`read_bits` **10.4%** + `decode_constrained_int` **10.2%** + `FlatIe`/`OpenType` **25.3%** + 表引擎 `fields`/`sequence` **31.5%** | `Bim` **34.3%**（Dec）/ **42.9%**（Enc），`Bcm` 0.6%–2.2% |
| **APER TOP #2**：`x2ap_sn_status_transfer` *(`--outer-only`)* | 69 B / 10× *(最高 APER `ns/B`)* | `505–520 ns` (`7.3–7.5`) / `391–395 ns` (`5.7`) | `0.97× / 1.00×` | Dec `8,273` (`119.9`) | Dec：`decode_constrained_int` **20.8%** + `read_bits` **11.0%** + 表引擎 `sequence`/`fields` **39.7%** + `FlatIe`/`OpenType` **19.6%** | `Bim` **39.8%**（35 次/包），`Bcm` 3.5% |
| **APER TOP #3**：`s1ap_ue_ctx_rel_cmd` *(`--outer-only`)* | 26 B / 50× *(最高 APER 频次)* | `179–183 ns` (`6.9–7.1`) / `114–119 ns` (`4.4–4.6`) | `0.97× / 0.98×` | Dec `3,056` (`117.5`) | Dec：`FlatIe`/`OpenType` **31.0%** + `read_bits` **12.1%** + `decode_constrained_int` **8.6%** + 表引擎 `fields`/`choice`/`sequence` **24.8%** | `Bim` **25.7%**（9 次/包），`Bcm` 0.7% |

---

## 2. 活跃待实施优化路线（`M7–M10`，严格按 v2 实测 ROI 排序）

| 里程碑 | 优化主题 | 优先级 | 覆盖范围 | 核心实测问题与方案 |
| :--- | :--- | :---: | :--- | :--- |
| **`M7`** | `BitReader::read_bits`（+ APER `decode_constrained_int`）快慢路径拆分与表引擎热路径瘦身 | **`P0-1`** | APER + UPER、`Table` + `Auto` 全受益 | 消除 `read_bits`（523–537 B × 18 份）与 `decode_constrained_int`（616–1,015 B × 4 份）拒内联/6 寄存器压栈；合并表引擎 `decode_field_trusted` + `decode_fast_primitive` 双层 switch；优化 `encode_struct_from_trusted`（48.7% Ir）与 `has_extensions == 0` 整块零化 |
| **`M8`** | UPER `Auto-Unroll` 覆盖 `SEQUENCE OF` 小型可选结构体 + 冷展开门控 | **`P0-2`** | UPER 94% 重型 CPU + 高频 `MeasReport` | 解决 `UE-EUTRA-Capability`（12/12 高频列表元素结构）与 `MeasResultEUTRA` 0 命中 `Auto` 的错配：自动展开/特化含 `1–7` 可选位图的 `SEQUENCE OF` 元素小结构体，同时收紧冷单次结构展开控制 `I1mr` |
| **`M9`** | APER（S1AP/X2AP）`FlatIe` 热路径融合与开箱 `Auto` 展开 | **`P1-1`** | 外层 S1AP / X2AP 全量 APER 业务 | 融合扁平 IE 头读取（`id` + `criticality` + `open_type_len`）、消除冗余 `memset(0)` 与 `resolve_aper_type` IR 二次查表，并评估在 `--unroll auto` 中自动展开小型扁平 APER 容器 |
| **`M10`** | `vasn-simd` 底层矢量算子与零拷贝位窗口补齐 | **`P1-2`** | `bit_copy`、`batch_*`、`preamble` 6-ISA | 为 `bit_copy` 增加 overlapping vector tail；消除 `batch_int`/`BatchStruct`/`BatchBool` 非对齐栈清零与二次拷贝胶水；补齐 `preamble::extract_set_indices` 6-ISA SIMD 实现 |

### `M7`（`P0-1`）详细拆解：位流快慢路径拆分 + 表引擎热路径瘦身
- **实测依据**：
  1. [`BitReader::read_bits`](../codec/vasn-simd/src/bitstream.rs) 因内联了 `refill()` 与 `n > 56` 双次 refill 膨胀至 **`523–537 B`**（在 `bench_auto_avx2` 中跨 CGU 复制 **18 份**），LLVM 拒绝内联，导致每次读 1–16 bit 都发生跨函数调用、6 个 callee-saved 寄存器压栈与隐式栈指针写回 `Result<u64, CodecError>`，占 UPER 全链路 **15.9%–21.2% `Ir`**、APER 全链路 **10.4%–12.1% `Ir`**。
  2. APER [`decode_constrained_int`](../codec/vasn-codec-aper/src/primitives.rs) 同样存在 4 份 **`616–1,015 B`** 副本，占 APER TOP 码流 **8.6%–20.8% `Ir`**。
  3. UPER/APER 表引擎在每个字段上经过 `decode_field_trusted` → `decode_fast_primitive` 两层大 `match kind` 跳转表，`cachegrind` 实测间接分支误预测率 **`Bim = 25.7%–46.3%`**；编码侧 `encode_struct_from_trusted` 单函数占 **`45.7%–48.7% Ir`**；`lte_meas_rpt_a3` / `lte_reconfig_init_drb` 中 `decode_struct_extensions_trusted` 在 `has_extensions == 0` 路径上逐字段写零占 **`8.4%–11.9% Ir`**。
- **方案（拆分为独立小迭代，逐项过 `evolve.py run` 门禁）**：
  - `M7-A`：将 `BitReader::read_bits`（及 `read_bits_le56`）拆为极短 `#[inline(always)]` 寄存器快路径（`bits_left >= n && n <= 56`）+ `#[cold] #[inline(never)]` 慢速 refill，并同步拆分 APER `decode_constrained_int` 快慢路径。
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
