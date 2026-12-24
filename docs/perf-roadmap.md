# `vasn` 性能优化路线与当前实测全景 (`docs/perf-roadmap.md`)

> **定位**：`vasn` 当前唯一的**活跃性能全景基线与优化路线图**（严格基于 **v2 LTE 现网真实话务基线**，先聚焦纯性能：时延与吞吐，按实测 ROI 排序）。
> **分析方法**：三步自顶向下分析流程见 [`docs/perf-analysis-methodology.md`](perf-analysis-methodology.md)（`evolve.py top` 按 APER / UPER 排 TOP 码流 → `evolve.py inspect` 单条 `callgrind`/`cachegrind`/结构统计 + 双架构 ASM/`llvm-mca` → 跨全量语料归纳结构规律）。
> **口径与翻篇说明**：
> - 主基线与门禁仅测**开箱即用两档**——**`Pure Table`（`--unroll none`）** 与 **`Auto-Unroll`（`--unroll auto`）**（S1AP/X2AP 默认开启 `--flatten-protocol-ie`）；手工 `--hot`（原 `guided`）与 `--unroll all` 不纳入默认性能基线。
> - 早期 v1 17 条手工小样本（含旧 `Hot-Guided` 数据及基于旧样本的推断）已全部翻篇，不再保留在本路线图中；历史迭代原始记录（`M1–M6`，Entries `#0–#11`）完整归档于只增不删的 [`docs/perf-ledger.md`](perf-ledger.md)。未来引入 5G NR 现网话务基线时，将按同一套实测流程独立建表与定位。

---

## 1. 当前性能全景（v2 LTE 现网真实话务，`v0.6.0` + `v2-#1..#6`）

### 1.1 规范基线回放（[`benches/snapshots/baseline.json`](../benches/snapshots/baseline.json)，`AVX2+BMI2`）

> 硬件与隔离环境：`Intel Xeon Platinum 8581C @ 2.10GHz`；分档隔离二进制（`bench_{table,auto}_{swar,avx2}` + `bench_simd_{swar,avx2}`）；**测试与不劣化验收加固**：绑核至独立非 0 号核心 + 关闭 ASLR（`setarch x86_64 -R`）+ 固定 64B 函数对齐（`-C llvm-args=-align-all-functions=6`）+ 丢弃 OS 抢占/KVM `steal` 轮次 + 每场景 `3×7=21` 正反交错汇总 + **强制 `evolve.py ab-gate` 严格单调不劣化验收（12 路 `0.00%` 噪声 `callgrind` 哨兵 + 8 路同核心正反交错 A/B + ASM 栈帧/压栈审计）**。
> 4-ISA 审计：`AVX2+BMI2=2005, NEON=1078, SVE=676, AVX-512=1179`。语料由 [`benches/lte-live-traffic/`](../benches/lte-live-traffic/) 生成（126 条 3GPP Rel-17 码流，`1 B .. 22,041 B`，全部通过全深度往返与 `tshark 4.2.2` 零告警校验）；S1AP/X2AP/UL-DCCH 均执行**真实基站全深度递归解包与零拷贝原地编码**。

| 场景与接口回放 | 均长 | `Pure Table` Dec / Enc | `Auto-Unroll` Dec / Enc | `Table/Auto` Dec / Enc | `Auto` 吞吐 Dec / Enc | `AVX2/SWAR` (`Auto`) | 同核交错 A/B (`v2-#6`) | 实测结论 |
| :--- | ---: | ---: | ---: | :---: | ---: | :---: | ---: | :--- |
| **`urban_macro` · `lte-rrc`** (12-root Uu) | 85.1 B | `503.7 / 450.4 ns` | **`311.7 / 266.5 ns`** | **`1.62× / 1.69×`** | **`2.18 / 2.55 Gbps`** | `1.14× / 1.23×` | `+1.8% / -6.4%` | Uu 解/编码双双突破 **`2.18 / 2.55 Gbps`** |
| **`urban_macro` · `s1ap`** (Flat-IE 深层) | 1,368.4 B | `27.63 / 26.68 µs` | **`6.68 / 5.15 µs`** | **`4.14× / 5.18×`** | **`1.64 / 2.13 Gbps`** | `1.00× / 1.18×` | `+1.6% / -4.8%` | S1AP 编码首次突破 **`2.13 Gbps`**，纯 APER 列表解码 `Ir -4.77%` |
| **`urban_macro` · `x2ap`** (Flat-IE 深层) | 2,471.0 B | `51.02 / 53.53 µs` | **`11.12 / 9.10 µs`** | **`4.59× / 5.88×`** | **`1.78 / 2.17 Gbps`** | `1.03× / 1.09×` | **`-7.4% / -7.2%`** | X2AP 编码首次突破 **`2.17 Gbps`**，`Table/Auto` 达 `5.88×` |
| **`urban_macro` · `all`** (三接口交错) | 658.0 B | `13.41 / 14.92 µs` | **`3.09 / 2.90 µs`** | **`4.35× / 5.15×`** | **`1.71 / 1.82 Gbps`** | `1.30× / 1.28×` | **`-4.2% / -5.6%`** | 三接口混合解/编码达 **`1.71 / 1.82 Gbps`**（交错 `min -10.2%/-16.8%`） |
| **`high_mobility` · `lte-rrc`** (Uu 切换/重建) | 73.3 B | `727.2 / 676.8 ns` | **`358.6 / 362.9 ns`** | **`2.03× / 1.86×`** | **`1.64 / 1.62 Gbps`** | `1.04× / 0.93×` | — | 切换/测量场景 `Auto` 保持 `1.64 / 1.62 Gbps` |
| **`high_mobility` · `all`** (高频切换混合) | 751.1 B | `15.32 / 15.07 µs` | **`4.37 / 4.21 µs`** | **`3.50× / 3.58×`** | **`1.37 / 1.43 Gbps`** | `1.06× / 1.08×` | **`-9.1% / -0.4%`** | 交错 A/B 稳步正优化（`min -6.1% / -4.9%`） |
| **`endc_anchor` · `lte-rrc`** (EN-DC Uu) | 94.2 B | `634.4 / 594.6 ns` | **`352.7 / 295.7 ns`** | **`1.80× / 2.01×`** | **`2.14 / 2.55 Gbps`** | `1.05× / 1.16×` | — | EN-DC Uu 编码达 **`2.55 Gbps`** |
| **`endc_anchor` · `all`** (4G EN-DC 锚点) | 798.2 B | `13.03 / 14.51 µs` | **`3.63 / 3.43 µs`** | **`3.59× / 4.23×`** | **`1.76 / 1.86 Gbps`** | `1.09× / 1.12×` | **`-12.4% / -16.4%`** | 三接口混合解/编码达 **`1.76 / 1.86 Gbps`** |

- **链接后二进制体积基线（`bench_{table,auto}_avx2`，64B 对齐，零 `Clone` 符号，`.text + .rodata` 合计，按 `1,000 B = 1 KB` 精确对齐 `nm` 字节）**：
  - `lte_rrc`（12-root）：`table` **227.2 KB**（`.T` **28.3 KB**，`v2-#6` **`-5.5%`**） / `auto` **998.2 KB**（`.T` **880.1 KB**，`v2-#6` **`-0.7%`**）
  - `s1ap`（3-root Flat-IE）：`table` **54.4 KB**（`.T` **15.4 KB**，`v2-#6` **`-6.2%`**） / `auto` **129.9 KB**（`.T` **97.2 KB**，`v2-#6` **`-2.3%`**）
  - `x2ap`（1-root Flat-IE）：`table` **70.1 KB**（`.T` **11.8 KB**，`v2-#6` **`-2.4%`**） / `auto` **224.1 KB**（`.T` **177.8 KB**，`+6.3%`）
  - 含公共运行时整包：`table` **`629.7 KB` (`-3.3 KB` / `-0.52%`)** / `auto` **`1,639.4 KB` (`+1.5 KB` / `+0.09%`；相对 `ed69798` 累计净缩 `-125.0 KB` / `-7.1%`)**
- **`vasn-simd` 11 项微基准（`AVX2+BMI2 / SWAR`，64B 缓冲区对齐）**：
  - 高收益：`10b_off0` **3.02×/2.34×**、`12b_off0` **2.67×/2.38×**、`16b_off0` **2.94×/1.88×**、`ioc_u16` **3.44×**、`char_str` **12.48×**；
  - 待补齐：`simd_bit_copy_64b_unaligned`（`1.11×`，非对齐尾部回落标量）、`simd_preamble_64b` 索引提取（`0.96×`，仍透传标量 `swar`）。

### 1.2 自顶向下实测瓶颈汇总（`lte_urban_macro`，`v2-#3..#6` `evolve.py top` 与 `callgrind` 实测）

| 协议与代表码流 | 长度 / 频次 | `Auto` Dec / Enc (`ns/B`) | `Table/Auto` (D/E) | 当前进展与剩余主要热点 |
| :--- | ---: | ---: | :---: | :--- |
| **UPER 重型**：`s1ap_init_ctx_setup_apple_flagship` *(`[inner-UPER]`)* | 18,107 B / 11× *(~92% 全局混合 CPU)* | **`86.4 µs` (`4.77`) / `56.6 µs` (`3.13`)** | **`3.53× / 5.97×`** | `v2-#6` 编码再降 **`-3.37% Ir / -1.12% Mem`**（相对 `ed69798` 累计 **`-19.86% Dec / -14.11% Enc Ir`**）；剩余热点转向未展开中层表驱动与 `__memcpy`/位切片复制 |
| **UPER 高频小包**：`lte_meas_rpt_a3` | 39 B / 51× | **`205.9 ns` (`5.28`) / `144.4 ns` (`3.70`)** | **`2.83× / 3.39×`** | 编码突破 **`2.16 Gbps`**，`Table/Auto` 扩大至 `2.83× / 3.39×` |
| **UPER 中包**：`lte_reconfig_init_drb` | 221 B / 45× | **`1,080.3 ns` (`4.89`) / `958 ns` (`4.33`)** | **`2.16× / 2.12×`** | 剩余热点为表引擎 `CHOICE` (`12.6%`) + `fields_fast`/`sequence` (`30%+`) + `extensions` (`8.5%`) + `>64b` `copy_bits_unaligned` (`5.5%–9.3%`) |
| **APER TOP #1**：`s1ap_ue_ctx_rel_cmd` *(`--outer-only`)* | 26 B / 50× *(6.2% APER CPU)* | **`164 ns` (`6.31`) / `111 ns` (`4.27`)** | `0.98× / 0.98×` | `v2-#6` 解/编码 `Ir` 再降 **`-0.96% / -2.00%`**；剩余热点：`FlatIe` 头解码 + `decode_constrained_int` + 表驱动字段循环（`M7-A2` + `M9` 主攻目标） |
| **APER 高频列表**：`s1ap_init_ctx_setup_resp` *(`--outer-only`)* | 71 B / 44× *(9.0% APER CPU)* | **`262 ns` (`3.69`) / `179 ns` (`2.52`)** | **`1.51× / 1.70×`** | `v2-#6` 纯 APER 解码 `Ir` 再降 **`-4.77%` (`Mem -3.13%`)**、编码 **`-2.19%`**；外层 `FlatIe` + `constrained_int` 为剩余主热点 |
| **APER 切换状态**：`x2ap_sn_status_transfer` *(`--outer-only`)* | 69 B / 10× | **`284.3 ns` (`4.12`) / `181.4 ns` (`2.63`)** | **`1.64× / 2.21×`** | 编码达 **`3.04 Gbps`**；剩余热点为 `decode_constrained_int` + `FlatIe` |

---

## 2. 活跃待实施优化路线（严格按 `v2-#6` 后实测 ROI 排序）

| 里程碑 | 优化主题 | 优先级 | 覆盖范围 | 核心实测问题与方案 |
| :--- | :--- | :---: | :--- | :--- |
| **`M7` *(续)*** | UPER/APER 表引擎瘦身 (`M7-B`) + APER 约束整数拆分 (`M7-A2`) | **`P0-1`** | Uu `LTE-RRC` 76% 热点、`Pure Table` 92% 热点、纯 APER | `M7-B`：`decode_choice_into_trusted` 去闭包 + 冷臂外提（占 `conn_setup` `16.6%`）、`extensions` 无扩展直清（占 `8.5%–14.5%`）、合并双层 `match kind`；`M7-A2`：APER `constrained_int` 冷分支外提 |
| **`M9`** | APER（S1AP/X2AP）`FlatIe` 热路径融合与非列表容器展开评估 | **`P1-1`** | 外层 S1AP / X2AP 全量 APER 短/中包 | 融合扁平 IE 头读取（`id` + `criticality` + `open_type_len`）、消除冗余 `memset(0)` 与 `resolve_aper_type` IR 二次查表 |
| **`M10`** | `vasn-simd` 底层矢量算子与零拷贝位窗口补齐 | **`P1-2`** | `bit_copy`、`batch_*`、`preamble` 6-ISA | 为 `bit_copy` 增加 overlapping vector tail（覆盖 `>64b` 非对齐 `BIT STRING`）；消除 `batch_int`/`BatchStruct`/`BatchBool` 栈清零与二次拷贝；补齐 `preamble::extract_set_indices` 6-ISA SIMD |

> **ARM64 实测计划备忘**：后续需要 ARM64 原生实证时，直接接入 GitHub Actions 原生 `ubuntu-24.04-arm` runner 执行（不重复建设本地 QEMU 计时链路）。

---

## 3. 已完成里程碑索引（`M1–M8-opt + M7-D-fix`，原始数据归档见 [`docs/perf-ledger.md`](perf-ledger.md)）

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
| **`M7-C` + `M8-tune`** | 位流短快路径 / 零 `memset` Arena / 枚举快慢拆分 + P4 `8->12` | `v0.6.0` · `ed69798` (`v2-#3`) | `<=8B/<=64b` 寄存器位流读写、尾调用零溢出 `read_bits_slow`（`Ir -47.5%`）、`BumpArena::alloc_uninit_bytes` + 6-ISA `copy_unaligned_bytes_uninit`、UPER/APER 枚举 `ext==1` 冷路径外提 + `read_ext_zero_then_bits`、`max_auto_seq_of_elem_fields 8->12`；全量 `auto` 再降 Dec `-8.3%..-19.9%` / Enc `-7.3%..-25.7%` |
| **`M7-D`** | `BitReader` `loaded_bits` 不变量 + `avail>=9` 直填 + 无分支 `BumpArena` | `v0.6.0` · `b67beb9` (`v2-#4`) | 删除热路径 `bits_read` 与第二重 `total_bits` 判断（每 `read_bits` `17→10` 指令）、`read_bits_slow` `avail>=9` 主体直填、`BumpArena::alloc_raw` 无分支补码对齐；`auto` 解码再降 `-4.9%..-18.3%`（`apple_flagship` `Ir -15.1%`），`auto` 整包 BIN 净缩 `-81.6 KB` *(同期 `BitWriter::new_used` 的 AVX2 寄存器压力回退与 APER 对齐小回退已在 `v2-#6` 彻底修复)* |
| **`M8-opt`** | 展开结构体 `2A/2B/2C/2D` 结构优化 + `fast_ext_enum` 去间接跳表 | `v0.6.0` · `0f3c8d2` (`v2-#5`) | `2A` 0-bit 可选枚举/NULL 无分支 `AsnOpt::write_flag_at` + 编码 0 代码、`2B` 全可选 `preamble & payload_mask == 0` 快跳、`2C` UPER 局部寄存器位累加单次 `write_bits`（含尾部 `SeqOf` 长度）、`2D` UPER 头+强制前缀单次 `read_bits`/`read_prefix_and_ext_zero_bits`、`fast_ext_enum` 直接 `u16` tag 读写消除间接跳表（`Bim -62.8%/-56.6%`）；`auto` 整包 BIN 再缩 `-45.0 KB` |
| **`M7-D-fix` + `ab-gate`** | `BitWriter::bits_free` 零溢出修复 + `BitReader` APER 对齐精简 + 严格单调不劣化门禁 | `v0.6.0` · `v2-#6` | `BitWriter` 改为 `bits_free` (`1..=64`) 消除 `v2-#4` AVX2+BMI2 跨分支寄存器压栈并将 `write_bits`/`align_to_octet_zero` 压缩至 7–8 / 3 指令；`BitReader::align_to_octet` 与 `read_aligned_u8/u16_be` 去冗余 `remaining_bits()` 及内联 `refill`；新增强制 `evolve.py ab-gate` 12 路确定性 `callgrind` + 同核交错 A/B 门禁。12/12 确定性哨兵对 `0f3c8d2` 与 `ed69798` 均全绿（旗舰编码再降 `-3.37% Ir/-1.12% Mem`，纯 APER 列表解码 `-4.77% Ir/-3.13% Mem`），S1AP/X2AP 编码首次双双突破 **`2.13 / 2.17 Gbps`**，`urban_macro_all_auto` 达 **`1.71 / 1.82 Gbps`**，`table` BIN 再缩 `-3.3 KB` |
