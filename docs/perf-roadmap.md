# `vasn` 性能优化路线与当前实测全景 (`docs/perf-roadmap.md`)

> **定位**：`vasn` 当前唯一的**活跃性能全景基线与优化路线图**（严格基于 **v2 LTE 现网真实话务基线**，先聚焦纯性能：时延与吞吐，按实测 ROI 排序）。
> **分析方法**：三步自顶向下分析流程见 [`docs/perf-analysis-methodology.md`](perf-analysis-methodology.md)（`evolve.py top` 按 APER / UPER 排 TOP 码流 → `evolve.py inspect` 单条 `callgrind`/`cachegrind`/结构统计 + 双架构 ASM/`llvm-mca` → 跨全量语料归纳结构规律）。
> **口径与翻篇说明**：
> - 主基线与门禁仅测**开箱即用两档**——**`Pure Table`（`--unroll none`）** 与 **`Auto-Unroll`（`--unroll auto`）**（S1AP/X2AP 默认开启 `--flatten-protocol-ie`）；手工 `--hot`（原 `guided`）与 `--unroll all` 不纳入默认性能基线。
> - 早期 v1 17 条手工小样本（含旧 `Hot-Guided` 数据及基于旧样本的推断）已全部翻篇，不再保留在本路线图中；历史迭代原始记录（`M1–M6`，Entries `#0–#11`）完整归档于只增不删的 [`docs/perf-ledger.md`](perf-ledger.md)。未来引入 5G NR 现网话务基线时，将按同一套实测流程独立建表与定位。

---

## 1. 当前性能全景（v2 LTE 现网真实话务，`v0.6.0` + `v2-#1` `BitReader` + `v2-#2` `M8` + `v2-#3` `M7-C`/`M8-tune`）

### 1.1 规范基线回放（[`benches/snapshots/baseline.json`](../benches/snapshots/baseline.json)，`AVX2+BMI2`）

> 硬件与隔离环境：`Intel Xeon Platinum 8581C @ 2.10GHz`；分档隔离二进制（`bench_{table,auto}_{swar,avx2}` + `bench_simd_{swar,avx2}`）；**测试加固**：自动绑核至最低设备中断非 0 号核心（`taskset -c 3`）+ 关闭 ASLR（`setarch x86_64 -R`）+ 固定 64B 函数对齐（`-C llvm-args=-align-all-functions=6`，全部跟踪函数 `addr_mod64 = 0`）+ SIMD 基准输入/输出缓冲区 64B 对齐（消除 `argv` 长度引起的栈跨行抖动）+ 丢弃 OS 抢占/KVM `steal` 轮次 + 每场景 `3 pass × 7 rounds = 21` 样本正反交错汇总。
> 4-ISA 审计：`AVX2+BMI2=2007, NEON=1078, SVE=676, AVX-512=1179`。语料由 [`benches/lte-live-traffic/`](../benches/lte-live-traffic/) 生成（126 条 3GPP Rel-17 码流，`1 B .. 22,041 B`，全部通过全深度往返与 `tshark 4.2.2` 零告警校验）；S1AP/X2AP/UL-DCCH 均执行**真实基站全深度递归解包与零拷贝原地编码**。

| 场景与接口回放 | 均长 | `Pure Table` Dec / Enc | `Auto-Unroll` Dec / Enc | `Table/Auto` Dec / Enc | `Auto` 吞吐 Dec / Enc | `AVX2/SWAR` (`Auto`) | `v2-#3` 变化 (`Auto`) | 实测结论 |
| :--- | ---: | ---: | ---: | :---: | ---: | :---: | ---: | :--- |
| **`urban_macro` · `lte-rrc`** (12-root Uu) | 85.1 B | `612.3 / 571.5 ns` | **`360.7 / 326.8 ns`** | **`1.70× / 1.75×`** | **`1.89 / 2.08 Gbps`** | `1.02× / 1.04×` | **`-8.3% / -7.3%`** | Uu 编码突破 `2.08 Gbps`，`Table` 同步提速 `5.3% / 2.7%` |
| **`urban_macro` · `s1ap`** (Flat-IE 深层) | 1,368.4 B | `28.45 / 29.83 µs` | **`9.45 / 7.16 µs`** | **`3.01× / 4.16×`** | **`1.16 / 1.53 Gbps`** | `0.90×* / 0.99×*` | **`-18.6% / -23.0%`** | 解/编码双破 `1.16 / 1.53 Gbps`（`*`单次 SWAR IQR `23.7%`；低噪 `endc_anchor_s1ap` 为 `1.07×/1.16×`） |
| **`urban_macro` · `x2ap`** (Flat-IE 深层) | 2,471.0 B | `52.81 / 51.98 µs` | **`16.82 / 11.75 µs`** | **`3.14× / 4.43×`** | **`1.18 / 1.68 Gbps`** | `1.03× / 1.11×` | **`-17.8% / -25.7%`** | `Table/Auto` 跃升至 `3.14× / 4.43×`，编码达 `1.68 Gbps` |
| **`urban_macro` · `all`** (三接口交错) | 658.0 B | `13.99 / 14.42 µs` | **`4.66 / 3.78 µs`** | **`3.00× / 3.81×`** | **`1.13 / 1.39 Gbps`** | `1.06× / 1.10×` | **`-19.4% / -20.8%`** | 三接口混合解/编码双破 `1.13 / 1.39 Gbps`，`Table` 亦降 `4.0% / 2.7%` |
| **`high_mobility` · `lte-rrc`** (Uu 切换/重建) | 73.3 B | `735.5 / 681.3 ns` | **`411.6 / 367.9 ns`** | **`1.79× / 1.85×`** | **`1.42 / 1.59 Gbps`** | `1.03× / 1.05×` | **`-9.4% / -9.3%`** | 切换/测量场景 `Auto` 领先 `Table` `79%–85%` |
| **`high_mobility` · `all`** (高频切换混合) | 751.1 B | `16.23 / 16.97 µs` | **`5.53 / 4.66 µs`** | **`2.94× / 3.64×`** | **`1.09 / 1.29 Gbps`** | `1.02× / 1.09×` | **`-15.7% / -12.9%`** | 切换混合场景解/编码达 `1.09 / 1.29 Gbps` |
| **`endc_anchor` · `lte-rrc`** (EN-DC Uu) | 94.2 B | `642.1 / 601.0 ns` | **`367.8 / 329.0 ns`** | **`1.75× / 1.83×`** | **`2.05 / 2.29 Gbps`** | `1.05× / 1.08×` | **`-9.1% / -9.5%`** | Uu 解/编码双双突破 **`2.05 / 2.29 Gbps`** |
| **`endc_anchor` · `all`** (4G EN-DC 锚点) | 798.2 B | `13.62 / 14.58 µs` | **`4.52 / 3.69 µs`** | **`3.01× / 3.96×`** | **`1.41 / 1.73 Gbps`** | `1.05× / 1.08×` | **`-19.9% / -22.5%`** | 三接口混合解/编码飙至 **`1.41 / 1.73 Gbps`** |

- **链接后二进制体积基线（`bench_{table,auto}_avx2`，64B 对齐，零 `Clone` 符号，`.text + .rodata` 合计，按 `1,000 B = 1 KB` 精确对齐 `nm` 字节）**：
  - `lte_rrc`（12-root）：`table` **231.4 KB**（`.T` **32.4 KB**，`+1.4%`） / `auto` **1,115.2 KB**（`.T` **997.0 KB**，`v2-#3` `+55.6 KB` / `+5.2%`）
  - `s1ap`（3-root Flat-IE）：`table` **56.6 KB**（`.T` **17.7 KB**，`+6.8%`） / `auto` **131.7 KB**（`.T` **99.0 KB**，`v2-#3` `+4.9 KB` / `+3.8%`）
  - `x2ap`（1-root Flat-IE）：`table` **71.7 KB**（`.T` **13.4 KB**，`+5.4%`） / `auto` **225.0 KB**（`.T` **178.8 KB**，`v2-#3` `+10.1 KB` / `+4.7%`）
- **`vasn-simd` 11 项微基准（`AVX2+BMI2 / SWAR`，64B 缓冲区对齐）**：
  - 高收益：`10b_off0` **3.33×/2.58×**、`12b_off0` **3.02×/2.69×**、`16b_off0` **3.26×/2.10×**（`5.6 / 5.9 ns`，`91.4 / 86.8 Gbps`）、`ioc_u16` **3.79×**、`char_str` **13.31×**；
  - 待补齐：`simd_bit_copy_64b_unaligned`（`1.25×`，非对齐尾部回落标量）、`simd_preamble_64b` 索引提取（`1.06×`，仍透传标量 `swar`）。

### 1.2 自顶向下实测瓶颈汇总（`lte_urban_macro`，`v2-#3` 后 `evolve.py top` 实测）

| 协议与代表码流 | 长度 / 频次 | `Auto` Dec / Enc (`ns/B`) | `Table/Auto` (D/E) | `v2-#3` 进展与当前剩余主要热点 |
| :--- | ---: | ---: | :---: | :--- |
| **UPER 重型**：`s1ap_init_ctx_setup_apple_flagship` *(`[inner-UPER]`)* | 18,107 B / 11× *(30.6% UPER CPU)* | **`116.1 µs` (`6.41`) / `73.8 µs` (`4.07`)** | **`3.34× / 5.06×`** | `v2-#3` 使总 `callgrind Ir` 再降 **-25.2% Dec / -23.8% Enc**（候选1贡献 `-17.0%/-12.7%`，候选2叠加 `-8.2%/-11.1%`；Top 6 热点已全部为展开结构体，零表引擎符号残留）；编码达 `1.96 Gbps` |
| **UPER 高频小包**：`lte_meas_rpt_a3` | 39 B / 51× | **`205.9 ns` (`5.28`) / `144.4 ns` (`3.70`)** | **`2.83× / 3.39×`** | 编码突破 **`2.16 Gbps`**，`Table/Auto` 扩大至 `2.83× / 3.39×` |
| **UPER 中包**：`lte_reconfig_init_drb` | 221 B / 45× | **`1,111.4 ns` (`5.03`) / `1,031.0 ns` (`4.67`)** | **`2.07× / 2.08×`** | `v2-#3` `Ir -13.3% / -10.6%`（`DrbToAddMod` 命中 P4）；剩余热点为表引擎 `CHOICE` (`12.6%`) + `fields_fast`/`sequence` (`19.8%`) + `>64b` `copy_bits_unaligned` (`5.5%–9.3%`) |
| **APER TOP #1**：`s1ap_ue_ctx_rel_cmd` *(`--outer-only`)* | 26 B / 50× *(6.2% APER CPU)* | **`169.2 ns` (`6.51`) / `111.9 ns` (`4.30`)** | `0.98× / 1.02×` | 纯非列表扁平 IE 短包，仅凭运行时优化解码已再降 `6.9%`；剩余热点：`FlatIe` 头解码 + `decode_constrained_int` + 表驱动字段循环（`M7-A2` + `M9` 主攻目标） |
| **APER 高频列表**：`s1ap_init_ctx_setup_resp` *(`--outer-only`)* | 71 B / 44× *(9.5% APER CPU)* | **`293.1 ns` (`4.13`) / `187.9 ns` (`2.65`)** | **`1.34× / 1.62×`** | 编码突破 **`3.02 Gbps`**；外层 `FlatIe` + `constrained_int` 为剩余主热点 |
| **APER 切换状态**：`x2ap_sn_status_transfer` *(`--outer-only`)* | 69 B / 10× | **`286.1 ns` (`4.15`) / `182.0 ns` (`2.64`)** | **`1.56× / 2.16×`** | 编码达 **`3.03 Gbps`**；剩余热点为 `decode_constrained_int` + `FlatIe` |

---

## 2. 活跃待实施优化路线（`M7` 续 / `M9` / `M10`，严格按 `v2-#3` 后实测 ROI 排序）

| 里程碑 | 优化主题 | 优先级 | 覆盖范围 | 核心实测问题与方案 |
| :--- | :--- | :---: | :--- | :--- |
| **`M7` *(续)*** | APER 约束整数快慢路径拆分 (`M7-A2`) + 表引擎热路径瘦身 (`M7-B`) | **`P0-1`** | APER + UPER、`Table` + `Auto` 全受益 | **`M7-A1`（`v2-#1`）与 `M7-C`（`v2-#3`）已完成**。**待续**：`M7-A2` APER `decode/encode_constrained_int` 冷分支外提（x86 616–1,015 B / ARM64 684–1,108 B）；`M7-B` 合并表引擎 `decode/encode_field_trusted` + `fast_primitive` 双层 switch、优化 `uper::table::choice` / `encode_struct_from_trusted` 与 `has_extensions == 0` 整块零化 |
| **`M9`** | APER（S1AP/X2AP）`FlatIe` 热路径融合与非列表容器展开评估 | **`P1-1`** | 外层 S1AP / X2AP 全量 APER 短/中包 | 融合扁平 IE 头读取（`id` + `criticality` + `open_type_len`）、消除冗余 `memset(0)` 与 `resolve_aper_type` IR 二次查表，覆盖 `s1ap_ue_ctx_rel_*` 等纯非列表扁平 IE 短包 |
| **`M10`** | `vasn-simd` 底层矢量算子与零拷贝位窗口补齐 | **`P1-2`** | `bit_copy`、`batch_*`、`preamble` 6-ISA | 为 `bit_copy` 增加 overlapping vector tail（覆盖 `>64b` 非对齐 `BIT STRING`）；消除 `batch_int`/`BatchStruct`/`BatchBool` 非对齐栈清零与二次拷贝胶水；补齐 `preamble::extract_set_indices` 6-ISA SIMD 实现 |

> **ARM64 实测计划备忘**：后续需要 ARM64 原生实证时，直接接入 GitHub Actions 原生 `ubuntu-24.04-arm` runner 执行（不重复建设本地 QEMU 计时链路）。

### `M7`（`P0-1`）剩余拆解：APER `constrained_int` + 表引擎热路径瘦身
- **实测依据**：
  1. **已完成（`v2-#1` `M7-A1` + `v2-#3` `M7-C`）**：[`BitReader::read_bits`](../codec/vasn-simd/src/bitstream.rs) / `read_bit` 快慢路径拆分 + `read_bits_slow` 尾调用零溢出（`225 B`、`1 push %rbx`、`Ir -47.5%`）、`<=8B/<=64b` 寄存器位流快路径、`BumpArena::alloc_uninit_bytes` + 6-ISA `copy_unaligned_bytes_uninit` 零 `memset(0)`、UPER/APER 枚举冷路径外提与 `read_ext_zero_then_bits` 单次读取（`CaBandwidthClassR10` 100% 内联、`uper::encode_fast_primitive` 降至零 `push` 叶函数）。
  2. APER [`decode_constrained_int`](../codec/vasn-codec-aper/src/primitives.rs) / [`encode_constrained_int`](../codec/vasn-codec-aper/src/primitives.rs) 在 x86_64（`616–1,015 B` / `350–569 B`）与 ARM64（`684–1,108 B` / `728–804 B`）均未内联，仍占纯 APER 解码 **9.6%–20.2% `Ir`**。
  3. UPER/APER 表引擎在每个字段上经过 `decode/encode_field_trusted` → `fast_primitive` 两层大 `match kind` 跳转表，`cachegrind` 实测间接分支误预测率 **`Bim = 25.7%–46.3%`**；`lte_reconfig_init_drb` 中 `uper::table::{choice,fields_fast,sequence}` 合计占 **32%+ `Ir`**。
- **方案（拆分为独立小迭代，逐项过 `evolve.py run` 门禁）**：
  - `M7-A1` *(已完成 `v2-#1`)*：`BitReader::read_bit(s)` 快慢路径拆分。
  - `M7-C` *(已完成 `v2-#3`)*：`<=8B/<=64b` 寄存器快路径 + 尾调用 `read_bits_slow` + 零 `memset` Arena + 枚举快慢拆分。
  - `M7-A2`：同步拆分 APER `decode_constrained_int` / `encode_constrained_int` 的 `range > 65536` 冷分支（双架构收益 APER DEC+ENC）。
  - `M7-B`：合并表引擎双层 `match kind`、精简 `decode_struct_into_trusted` / `encode_struct_from_trusted` / `table::choice` 循环状态，并为 `has_extensions == 0` 的连续扩展区引入整块零化。

### `M9`（`P1-1`）详细拆解：APER `FlatIe` 热路径融合与短包优化
- **实测依据**：`M8` 攻克带列表的 APER 消息后，外层纯 APER TOP 榜前 4 名已变为纯非列表短包（`s1ap_ue_ctx_rel_cmd`/`req`/`comp` 与 `s1ap_paging`，`Table/Auto ≈ 0.98×–1.02×`），`FlatIe` + `OpenTypeReader` 占 **20%–31% `Ir`**。
- **方案**：融合 `FlatIe` 的 IE 头解码、消除每次整结构体 `memset(0)` 与多余 `resolve_aper_type` IR 查表，并评估在 `--unroll auto` 中自动展开小型扁平 APER 容器。

### `M10`（`P1-2`）详细拆解：`vasn-simd` 底层算子与零拷贝位窗口
- **方案**：为 [`vasn-simd/src/ops/bit_copy.rs`](../codec/vasn-simd/src/ops/bit_copy.rs) 增加 overlapping vector tail（同步受益 `>64b` 非对齐 `BIT STRING`，如 `lte_reconfig_init_drb` 中占 `5.5%–9.3%` 的 `copy_bits_unaligned`）；为 `BitReader`/`BitWriter` 增加受控零拷贝直通窗口，消除 [`vasn-codec-uper/src/primitives.rs`](../codec/vasn-codec-uper/src/primitives.rs) 中 `batch_int`/`BatchStruct`/`BatchBool` 的栈清零与二次拷贝胶水；补齐 [`vasn-simd/src/ops/preamble.rs`](../codec/vasn-simd/src/ops/preamble.rs) `extract_set_indices` 的 6-ISA SIMD 实现。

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
| **`M8`** | P4 循环体小结构体 `Auto-Unroll`（APER+UPER） | `v0.6.0` · `bfddaa2` (`v2-#2`) | `SeqOf` / `FlatSingleIeList` 循环体小结构体自动展开（`<=8` 根字段、`depth<=2` 内联子结构）、`TableVm -> Unrolled` 切片直调 `SeqOfUnrolledNominalSlice`、重型 `AUTO` `#[inline(never)]` 去重；混合场景 `auto` Dec `-55.7%..-61.8%` / Enc `-65.5%..-69.2%`，纯 APER 列表 `-23%..-56%` |
| **`M7-C` + `M8-tune`** | 位流短快路径 / 零 `memset` Arena / 枚举快慢拆分 + P4 `8->12` | `v0.6.0` · `v2-#3` | `<=8B/<=64b` 寄存器位流读写、尾调用零溢出 `read_bits_slow`（`Ir -47.5%`）、`BumpArena::alloc_uninit_bytes` + 6-ISA `copy_unaligned_bytes_uninit`、UPER/APER 枚举 `ext==1` 冷路径外提 + `read_ext_zero_then_bits`、`max_auto_seq_of_elem_fields 8->12`；全量 `auto` 再降 Dec `-8.3%..-19.9%` / Enc `-7.3%..-25.7%`（`endc_anchor_all` 达 `1.41/1.73 Gbps`，`endc_anchor_lte_rrc` 达 `2.05/2.29 Gbps`），`Table` 同步提速 `2.5%–6.4%`，`auto` BIN 仅 `+3.8%..+5.2%` |
