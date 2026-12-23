# `vasn` 性能优化路线与当前实测全景 (`docs/perf-roadmap.md`)

> **定位**：`vasn` 当前唯一的**活跃性能全景基线与优化路线图**（严格基于 **v2 LTE 现网真实话务基线**，先聚焦纯性能：时延与吞吐，按实测 ROI 排序）。
> **分析方法**：三步自顶向下分析流程见 [`docs/perf-analysis-methodology.md`](perf-analysis-methodology.md)（`evolve.py top` 按 APER / UPER 排 TOP 码流 → `evolve.py inspect` 单条 `callgrind`/`cachegrind`/结构统计 + 双架构 ASM/`llvm-mca` → 跨全量语料归纳结构规律）。
> **口径与翻篇说明**：
> - 主基线与门禁仅测**开箱即用两档**——**`Pure Table`（`--unroll none`）** 与 **`Auto-Unroll`（`--unroll auto`）**（S1AP/X2AP 默认开启 `--flatten-protocol-ie`）；手工 `--hot`（原 `guided`）与 `--unroll all` 不纳入默认性能基线。
> - 早期 v1 17 条手工小样本（含旧 `Hot-Guided` 数据及基于旧样本的推断）已全部翻篇，不再保留在本路线图中；历史迭代原始记录（`M1–M6`，Entries `#0–#11`）完整归档于只增不删的 [`docs/perf-ledger.md`](perf-ledger.md)。未来引入 5G NR 现网话务基线时，将按同一套实测流程独立建表与定位。

---

## 1. 当前性能全景（v2 LTE 现网真实话务，`v0.6.0` + `v2-#1` `BitReader` + `v2-#2` `M8` 循环体 `Auto-Unroll`）

### 1.1 规范基线回放（[`benches/snapshots/baseline.json`](../benches/snapshots/baseline.json)，`AVX2+BMI2`）

> 硬件与隔离环境：`Intel Xeon Platinum 8581C @ 2.10GHz`；分档隔离二进制（`bench_{table,auto}_{swar,avx2}` + `bench_simd_{swar,avx2}`）；**测试加固**：自动绑核至最低设备中断非 0 号核心（`taskset -c 3`）+ 关闭 ASLR（`setarch x86_64 -R`）+ 固定 64B 函数对齐（`-C llvm-args=-align-all-functions=6`，全部跟踪函数 `addr_mod64 = 0`）+ SIMD 基准输入/输出缓冲区 64B 对齐（消除 `argv` 长度引起的栈跨行抖动）+ 丢弃 OS 抢占/KVM `steal` 轮次 + 每场景 `3 pass × 7 rounds = 21` 样本正反交错汇总。
> 4-ISA 审计：`AVX2+BMI2=1944, NEON=1068, SVE=666, AVX-512=1140`。语料由 [`benches/lte-live-traffic/`](../benches/lte-live-traffic/) 生成（126 条 3GPP Rel-17 码流，`1 B .. 22,041 B`，全部通过全深度往返与 `tshark 4.2.2` 零告警校验）；S1AP/X2AP/UL-DCCH 均执行**真实基站全深度递归解包与零拷贝原地编码**。

| 场景与接口回放 | 均长 | `Pure Table` Dec / Enc | `Auto-Unroll` Dec / Enc | `Table/Auto` Dec / Enc | `Auto` 吞吐 Dec / Enc | `AVX2/SWAR` (`Auto`) | `v2-#2` (`M8`) 变化 | 实测结论 |
| :--- | ---: | ---: | ---: | :---: | ---: | :---: | ---: | :--- |
| **`urban_macro` · `lte-rrc`** (12-root Uu) | 85.1 B | `646.7 / 587.1 ns` | **`393.4 / 352.6 ns`** | **`1.64× / 1.67×`** | **`1.73 / 1.93 Gbps`** | `1.04× / 1.05×` | `-12.7% / -10.4%` | `MeasReport` 与配置列表全面命中 P4，Uu 编码逼近 `2 Gbps` |
| **`urban_macro` · `s1ap`** (Flat-IE 深层) | 1,368.4 B | `30.39 / 30.30 µs` | **`11.61 / 9.30 µs`** | **`2.62× / 3.26×`** | **`0.94 / 1.18 Gbps`** | `1.05× / 1.08×` | **`-58.0% / -68.3%`** | 内层 `UE-EUTRA-Cap` 与外层 APER 列表双受益，编码破 `1.18 Gbps` |
| **`urban_macro` · `x2ap`** (Flat-IE 深层) | 2,471.0 B | `55.29 / 54.11 µs` | **`20.46 / 15.80 µs`** | **`2.70× / 3.42×`** | **`0.97 / 1.25 Gbps`** | `1.05× / 1.05×` | **`-61.8% / -69.2%`** | `Table/Auto` 从 `0.95×` 跃升至 `2.70× / 3.42×` |
| **`urban_macro` · `all`** (三接口交错) | 658.0 B | `14.58 / 14.82 µs` | **`5.79 / 4.78 µs`** | **`2.52× / 3.10×`** | **`0.91 / 1.10 Gbps`** | `1.02× / 1.04×` | **`-56.7% / -65.5%`** | 混合场景解/编码分别提速 `2.31× / 2.90×`，编码破 `1.10 Gbps` |
| **`high_mobility` · `lte-rrc`** (Uu 切换/重建) | 73.3 B | `754.0 / 693.9 ns` | **`454.1 / 405.5 ns`** | **`1.66× / 1.71×`** | **`1.29 / 1.45 Gbps`** | `1.03× / 1.03×` | `-11.0% / -14.5%` | 切换/测量列表展开生效，`Auto` 领先 `Table` 66%–71% |
| **`high_mobility` · `all`** (高频切换混合) | 751.1 B | `17.03 / 17.90 µs` | **`6.56 / 5.35 µs`** | **`2.60× / 3.34×`** | **`0.92 / 1.12 Gbps`** | `1.03× / 1.08×` | **`-59.9% / -66.4%`** | 切换混合场景编码达 `1.12 Gbps` |
| **`endc_anchor` · `lte-rrc`** (EN-DC Uu) | 94.2 B | `664.4 / 615.4 ns` | **`404.9 / 363.6 ns`** | **`1.64× / 1.69×`** | **`1.86 / 2.07 Gbps`** | `1.04× / 1.05×` | `-7.2% / -15.3%` | Uu 最高吞吐场景，编码突破 **`2.07 Gbps`** |
| **`endc_anchor` · `all`** (4G EN-DC 锚点) | 798.2 B | `14.09 / 14.35 µs` | **`5.65 / 4.76 µs`** | **`2.50× / 3.02×`** | **`1.13 / 1.34 Gbps`** | `1.01× / 1.06×` | **`-55.7% / -66.4%`** | 三接口混合解/编码双破 `1.1 / 1.3 Gbps` |

- **链接后二进制体积基线（`bench_{table,auto}_avx2`，64B 对齐，零 `Clone` 符号，`.text + .rodata` 合计，按 `1,000 B = 1 KB` 精确对齐 `nm` 字节）**：
  - `lte_rrc`（12-root）：`table` **228.1 KB**（`.T` **29.1 KB**，`+0.0%`） / `auto` **1,059.5 KB**（`.T` **938.6 KB**，`M8` 新增 ~300 个循环体小结构体，单结构约 `1.05 KB`）
  - `s1ap`（3-root Flat-IE）：`table` **53.0 KB**（`.T` **14.1 KB**，`+0.0%`） / `auto` **126.8 KB**（`.T` **94.1 KB**，新增 ~69 个循环体小结构体）
  - `x2ap`（1-root Flat-IE）：`table` **68.1 KB**（`.T` **9.7 KB**，`+0.0%`） / `auto` **214.9 KB**（`.T` **168.7 KB**，新增 ~131 个循环体小结构体）
- **`vasn-simd` 11 项微基准（`AVX2+BMI2 / SWAR`，64B 缓冲区对齐修复后）**：
  - 高收益：`10b_off0` **3.62×/2.66×**、`12b_off0` **3.02×/2.72×**、`16b_off0` **3.21×/2.12×**（稳定 `5.7 / 5.9 ns`，`89.4 / 86.5 Gbps`）、`ioc_u16` **3.79×**、`char_str` **13.33×**；
  - 待补齐：`simd_bit_copy_64b_unaligned`（`1.24×`，非对齐尾部回落标量）、`simd_preamble_64b` 索引提取（`1.07×`，仍透传标量 `swar`）。

### 1.2 自顶向下实测瓶颈汇总（`lte_urban_macro`，`M8` 后 `evolve.py top` 实测）

| 协议与代表码流 | 长度 / 频次 | `Auto` Dec / Enc (`ns/B`) | `Table/Auto` (D/E) | `M8` 进展与当前剩余主要热点 |
| :--- | ---: | ---: | :---: | :--- |
| **UPER 重型**：`s1ap_init_ctx_setup_apple_flagship` *(`[inner-UPER]`)* | 18,107 B / 11× *(31.1% UPER CPU)* | **`144.7 µs` (`7.99`) / `93.3 µs` (`5.15`)** | **`2.87× / 4.03×`** | `M8` 使总 `callgrind Ir` 暴降 **-63.7% Dec / -69.8% Enc**；剩余开销转向：外层仍留表引擎的大容器、`CHOICE` 与含扩展区的表驱动路径 |
| **UPER 高频小包**：`lte_meas_rpt_a3` | 39 B / 51× | **`223.1 ns` (`5.72`) / `158.9 ns` (`4.08`)** | **`2.72× / 3.12×`** | `MeasResultEUTRA` 命中 P4 后 `Ir -54.1% / -57.8%`，编码已达 `1.96 Gbps` |
| **UPER 中包**：`lte_reconfig_init_drb` | 221 B / 45× | **`1,321.9 ns` (`5.98`) / `1,140.2 ns` (`5.16`)** | **`1.75× / 1.86×`** | 大型可选配置容器（`RadioResourceConfigDedicated`/`PhysicalConfigDedicated`）仍在表引擎，受 `M7-B` 表引擎瘦身直接拉动 |
| **APER TOP #1**：`s1ap_ue_ctx_rel_cmd` *(`--outer-only`)* | 26 B / 50× *(6.4% APER CPU)* | `181.7 ns` (`6.99`) / `114.3 ns` (`4.39`) | `0.94× / 1.02×` | 纯非列表扁平 IE 短包：`FlatIe` 头解码 + `decode_constrained_int` + 表驱动字段循环（`M7-A2` + `M9` 主攻目标） |
| **APER 高频列表**：`s1ap_init_ctx_setup_resp` *(`--outer-only`)* | 71 B / 44× *(9.3% APER CPU)* | **`301.8 ns` (`4.25`) / `199.9 ns` (`2.82`)** | **`1.32× / 1.67×`** | `M8` 已将单列表元素展开，编码达 `2.84 Gbps`；外层 `FlatIe` + `constrained_int` 为剩余主热点 |
| **APER 切换状态**：`x2ap_sn_status_transfer` *(`--outer-only`)* | 69 B / 10× | **`298.1 ns` (`4.32`) / `178.0 ns` (`2.58`)** | **`1.62× / 2.25×`** | `M8` Dec `-38.3%` / Enc `-55.6%`（`3.10 Gbps`）；剩余热点为 `decode_constrained_int` + `FlatIe` |

---

## 2. 活跃待实施优化路线（`M7` 续 / `M9` / `M10`，严格按 `M8` 后实测 ROI 排序）

| 里程碑 | 优化主题 | 优先级 | 覆盖范围 | 核心实测问题与方案 |
| :--- | :--- | :---: | :--- | :--- |
| **`M7` *(续)*** | APER 约束整数快慢路径拆分 (`M7-A2`) + 表引擎热路径瘦身 (`M7-B`) | **`P0-1`** | APER + UPER、`Table` + `Auto` 全受益 | **`M7-A1`（已完成 `v2-#1`）**：`BitReader::read_bit(s)` 拆分。**待续**：`M7-A2` APER `decode/encode_constrained_int` 冷分支外提（x86 616–1,015 B / ARM64 684–1,108 B）；`M7-B` 合并表引擎 `decode/encode_field_trusted` + `fast_primitive` 双层 switch、优化 `encode_struct_from_trusted` 与 `has_extensions == 0` 整块零化 |
| **`M9`** | APER（S1AP/X2AP）`FlatIe` 热路径融合与非列表容器展开评估 | **`P1-1`** | 外层 S1AP / X2AP 全量 APER 短/中包 | 融合扁平 IE 头读取（`id` + `criticality` + `open_type_len`）、消除冗余 `memset(0)` 与 `resolve_aper_type` IR 二次查表，覆盖 `s1ap_ue_ctx_rel_*` 等纯非列表扁平 IE 短包 |
| **`M10`** | `vasn-simd` 底层矢量算子与零拷贝位窗口补齐 | **`P1-2`** | `bit_copy`、`batch_*`、`preamble` 6-ISA | 为 `bit_copy` 增加 overlapping vector tail；消除 `batch_int`/`BatchStruct`/`BatchBool` 非对齐栈清零与二次拷贝胶水；补齐 `preamble::extract_set_indices` 6-ISA SIMD 实现 |

> **ARM64 实测计划备忘**：后续需要 ARM64 原生实证时，直接接入 GitHub Actions 原生 `ubuntu-24.04-arm` runner 执行（不重复建设本地 QEMU 计时链路）。

### `M7`（`P0-1`）剩余拆解：APER `constrained_int` + 表引擎热路径瘦身
- **实测依据**：
  1. **已完成（`v2-#1`）**：[`BitReader::read_bits`](../codec/vasn-simd/src/bitstream.rs) / `read_bit` 已拆分为 `#[inline(always)]` 寄存器快路径 + `#[cold] #[inline(never)]` 慢速 refill，全量 24 项回放解码降 **11.4%–23.2%**（`callgrind Ir -14.7%`），ARM64 `aarch64-linux-gnu-objdump` 证实 100% 内联且 Neoverse-N2 `llvm-mca` 吞吐 `2.3 cycles`。*(对照实验证实 `BitWriter::write_bits` 在 UPER 编码热函数中本已内联，强拆冷路径会破坏 `encode_fast_primitive` 叶函数属性，已回退保留叶函数实现。)*
  2. APER [`decode_constrained_int`](../codec/vasn-codec-aper/src/primitives.rs) / [`encode_constrained_int`](../codec/vasn-codec-aper/src/primitives.rs) 在 x86_64（`616–1,015 B` / `350–569 B`）与 ARM64（`684–1,108 B` / `728–804 B`）均未内联，仍占纯 APER 解码 **9.6%–20.2% `Ir`**。
  3. UPER/APER 表引擎在每个字段上经过 `decode/encode_field_trusted` → `fast_primitive` 两层大 `match kind` 跳转表，`cachegrind` 实测间接分支误预测率 **`Bim = 25.7%–46.3%`**；`lte_reconfig_init_drb` 等中大型结构及所有 `Pure Table` 路径均直接受限于表引擎循环与 `has_extensions == 0` 逐字段零化。
- **方案（拆分为独立小迭代，逐项过 `evolve.py run` 门禁）**：
  - `M7-A1` *(已完成 `v2-#1`)*：`BitReader::read_bit(s)` 快慢路径拆分。
  - `M7-A2`：同步拆分 APER `decode_constrained_int` / `encode_constrained_int` 的 `range > 65536` 冷分支（双架构收益 APER DEC+ENC）。
  - `M7-B`：合并表引擎双层 `match kind`、精简 `decode_struct_into_trusted` / `encode_struct_from_trusted` 循环状态，并为 `has_extensions == 0` 的连续扩展区引入整块零化。

### `M9`（`P1-1`）详细拆解：APER `FlatIe` 热路径融合与短包优化
- **实测依据**：`M8` 攻克带列表的 APER 消息后，外层纯 APER TOP 榜前 4 名已变为纯非列表短包（`s1ap_ue_ctx_rel_cmd`/`req`/`comp` 与 `s1ap_paging`，`Table/Auto ≈ 0.94×–1.02×`），`FlatIe` + `OpenTypeReader` 占 **20%–31% `Ir`**。
- **方案**：融合 `FlatIe` 的 IE 头解码、消除每次整结构体 `memset(0)` 与多余 `resolve_aper_type` IR 查表，并评估在 `--unroll auto` 中自动展开小型扁平 APER 容器。

### `M10`（`P1-2`）详细拆解：`vasn-simd` 底层算子与零拷贝位窗口
- **方案**：为 [`vasn-simd/src/ops/bit_copy.rs`](../codec/vasn-simd/src/ops/bit_copy.rs) 增加 overlapping vector tail；为 `BitReader`/`BitWriter` 增加受控零拷贝直通窗口，消除 [`vasn-codec-uper/src/primitives.rs`](../codec/vasn-codec-uper/src/primitives.rs) 中 `batch_int`/`BatchStruct`/`BatchBool` 的栈清零与二次拷贝胶水；补齐 [`vasn-simd/src/ops/preamble.rs`](../codec/vasn-simd/src/ops/preamble.rs) `extract_set_indices` 的 6-ISA SIMD 实现。

---

## 3. 已完成里程碑索引（`M1–M8`，原始数据归档见 [`docs/perf-ledger.md`](perf-ledger.md)）

| 里程碑 | 名称 | 版本 / Commit | 已落地架构能力（原始数据见 `perf-ledger.md`） |
| :--- | :--- | :--- | :--- |
| **`M1`** | 自进化框架与基础热路径瘦身 | `v0.1.0` · `366cb9c..4428a18` | `evolve.py` 4-Gate 框架、`encode_open_type_dyn` 去闭包膨胀、UPER 编码冷臂外提 SROA、6-ISA `k=10/12/u8` `batch_int`、O(1) `load_refill_word` |
| **`M2`** | 跨层静态 SIMD 展开引擎 | `v0.3.0` · `2de9fbd`, `a0ce8b9` | 正交 `Table`/`Unrolled` 架构，跨层 `FixedBitWindow`（1..4 层）、2 层 UPER `BatchStruct`、1 层 `SparsePreamble` |
| **`M3`** | 零冗余纯表引擎与高速表 VM | `v0.4.0` · `487752b..19008d8` | 全类型纯表驱动覆盖（`SEQUENCE`/`ext`/`CHOICE`/`KeyedOpenType`/`FastExtEnum`）、零 `Drop` `AsnOpt`、裁剪 IR、模块化拆分与 `--api` 白名单 |
| **`M4`** | 3GPP ProtocolIE 结构扁平化 | `v0.4.0` · `8f6dcf9` | `--flatten-protocol-ie` 自动四层扁平化（L1 列表/选择扩展、L2 IE 容器、L3 稳定扩展指针 `Option<&'a FooExt>`、顶层 PDU 信封） |
| **`M5`** | 全链路零拷贝原地解码与 API 统一 | `v0.5.0` · `6c7f667` | `__decode_into(dst: *mut Self)` + 单一 `decode_pdu -> Result<&'a mut Self>`、CGU 去重与 `FlatIeOps` 按需裁剪，消除大栈帧拷贝 |
| **`M6`** | 紧凑枚举与 6-ISA `BatchBool` 批量化 | `v0.5.0` · `2fdeb30`, `20d118c` | 非可扩展 `ENUMERATED` 自适应 `#[repr(u8/u16)]`、0-bit 单值枚举快捷路径、6-ISA `bit_bool` 与 UPER `BatchBool`；同期窄特例实验 `M6-B`（`UnitEnumRun`）按 ROI 回退 |
| **`M7-A1`** | `BitReader::read_bit(s)` 快慢路径拆分 | `v0.6.0` · `81ca3fd` (`v2-#1`) | `#[inline(always)]` 寄存器快路径 + `#[cold] #[inline(never)]` 慢速 refill，全量 24 项回放解码降 `11.4%–23.2%`（`Ir -14.7%`），零回退且 `auto` `.text` 缩小 `1.5%–3.7%` |
| **`M8`** | P4 循环体小结构体 `Auto-Unroll`（APER+UPER） | `v0.6.0` · `v2-#2` | `SeqOf` / `FlatSingleIeList` 循环体小结构体自动展开（`<=8` 根字段、`depth<=2` 内联子结构）、`TableVm -> Unrolled` 切片直调 `SeqOfUnrolledNominalSlice`、重型 `AUTO` `#[inline(never)]` 去重；混合场景 `auto` Dec `-55.7%..-61.8%` / Enc `-65.5%..-69.2%`，纯 APER 列表 `-23%..-56%` |
